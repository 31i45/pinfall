//! Pinfall 应用外壳：单一观看窗口的地图主窗、悬停浮现、检查器、托盘联动与桌面浮窗。
//!
//! 产品面只观看一个窗口（最新日窗口），不提供回放、对比、历史曲线与导出入口；
//! 这些能力保留在 CLI 与 `pinfall-store`/`pinfall-export`。

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use eframe::egui::{
    self, Align, Align2, CentralPanel, Color32, CornerRadius, Frame, Layout, Margin, Panel, Pos2,
    RichText, Sense, Stroke, StrokeKind, Ui, ViewportBuilder, ViewportCommand, WindowLevel, pos2,
    vec2,
};
use pinfall_platform::{DesktopCapabilities, Tray, TrayCommand, TrayLabels, WindowEffects};
use pinfall_render::{
    BaseLayer, Camera, CameraController, DotPitch, HeatScene, PickConfig, PickHit, PickTarget,
    Rgba8, SceneFrame, Theme, Viewport, pick_with_config, sample_step,
};
use pinfall_types::{HeatCell, HeatField, HeatFieldSource, PlaceId, Window};

use crate::error::AppError;
use crate::grid_asset::{self, LoadedGrid};
use crate::i18n::{I18n, Labels, Language, fill};
use crate::map_gpu::MapSurface;
use crate::settings::{LanguageSetting, Settings};
use crate::source::{DemoSource, FileSource, StoreSource};
use crate::windows::latest_window;

const OUTER_MARGIN: i8 = 24;
const INSPECTOR_WIDTH: f32 = 320.0;
/// 启动时的主窗逻辑尺寸；用户后续自行缩放，不再提供尺寸预设。
const DEFAULT_WINDOW_SIZE: [f32; 2] = [1280.0, 800.0];
/// 检查器关键词只展示 Top 5，其余以数量提示收口。
const INSPECTOR_KEYWORDS: usize = 5;
/// 浮窗尺寸（逻辑点）：只放四行最小观看信息。
const FLOAT_SIZE: [f32; 2] = [360.0, 240.0];
/// 地图长宽比（360° × 180°）。
const MAP_ASPECT: f32 = 2.0;
/// 数据新鲜度的临时口径：窗口结束超过该小时数即视为陈旧，M4.2 换成真实刷新模型。
const STALE_AFTER_HOURS: i64 = 36;
/// 浮窗缩略图的不透明度（约 55%）。
const FLOAT_THUMBNAIL_ALPHA: u8 = 140;

/// 主题令牌 → egui 颜色；渲染层只给 sRGB 字节，不在 `pinfall-render` 引入 egui。
fn color(value: Rgba8) -> Color32 {
    Color32::from_rgba_unmultiplied(value.r, value.g, value.b, value.a)
}

/// 主题令牌 → 指定不透明度的 egui 颜色；浮窗缩略图用半透明前景压在面板底色上。
fn faded(value: Rgba8, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(value.r, value.g, value.b, alpha)
}

fn legend_font(theme: &Theme) -> egui::FontId {
    egui::FontId::proportional(theme.typography.legend_size_px)
}

fn caption_font(theme: &Theme) -> egui::FontId {
    egui::FontId::proportional(theme.typography.caption_size_px)
}

fn title_font(theme: &Theme) -> egui::FontId {
    egui::FontId::proportional(theme.typography.title_size_px)
}

/// 在给定面板内按 2:1 居中拟合地图矩形。
fn map_rect(panel: egui::Rect, margin: f32) -> egui::Rect {
    let available = egui::Rect::from_min_max(
        panel.min + vec2(margin, margin),
        panel.max - vec2(margin, margin),
    );
    if available.width() <= 0.0 || available.height() <= 0.0 {
        return available;
    }
    let mut width = available.width();
    let mut height = width / MAP_ASPECT;
    if height > available.height() {
        height = available.height();
        width = height * MAP_ASPECT;
    }
    egui::Rect::from_center_size(available.center(), vec2(width, height))
}

/// 经纬度 → 面板坐标（无相机；浮窗缩略图与静态叠层使用）。
fn flat_project(lat: f32, lon: f32, rect: egui::Rect) -> Pos2 {
    pos2(
        rect.min.x + (lon + 180.0) / 360.0 * rect.width(),
        rect.min.y + (90.0 - lat) / 180.0 * rect.height(),
    )
}

/// 面板逻辑点 → 地图纹理物理像素。
fn to_texture_px(map_rect: egui::Rect, dpr: f32, point: Pos2) -> [f32; 2] {
    [
        (point.x - map_rect.min.x) * dpr,
        (point.y - map_rect.min.y) * dpr,
    ]
}

/// 启动选项。
#[derive(Default)]
pub struct RunOptions {
    /// 强制使用内嵌样例数据与空历史窗口走查。
    pub demo: bool,
    /// 先调用同目录 `pinfall-cli.exe` 采集当前日窗口，再打开本地库。
    pub live: bool,
    /// 实时模式的本地库路径；省略时使用 `%LOCALAPPDATA%\Pinfall\pinfall-live.sqlite`。
    pub live_db: Option<PathBuf>,
    /// 读取指定的 HeatField JSON 路径或本地库路径。
    pub fixture: Option<PathBuf>,
    /// 读取 `pinfall-cli` 写出的本地库（真实快照与多窗口）。
    pub db: Option<PathBuf>,
    /// 直接注入的数据源（优先于 `demo` / `fixture`）。
    pub source: Option<Arc<dyn HeatFieldSource>>,
}

/// 运行应用。
pub fn run(options: RunOptions) -> Result<(), Box<dyn std::error::Error>> {
    let (prepared, live_boot) = if options.live {
        let db = options
            .live_db
            .clone()
            .or_else(|| options.db.clone())
            .unwrap_or_else(crate::live_boot::default_live_db_path);
        let prepared = Prepared::placeholder()?;
        let boot = LiveBoot {
            db: db.clone(),
            receiver: crate::live_boot::spawn_live_build(db),
        };
        (prepared, Some(boot))
    } else {
        (Prepared::load(options)?, None)
    };
    let title = prepared.i18n.labels().app.title.clone();
    let viewport = ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(DEFAULT_WINDOW_SIZE)
        .with_min_inner_size([760.0, 480.0])
        .with_app_id("pinfall");
    let native = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        "pinfall",
        native,
        Box::new(move |cc| {
            let app = PinfallApp::new(cc, prepared, live_boot)?;
            Ok(Box::new(app) as Box<dyn eframe::App>)
        }),
    )?;
    Ok(())
}

/// 在途的实时构建：GUI 先显示加载层，完成后由主线程打开同一个库。
struct LiveBoot {
    db: PathBuf,
    receiver: mpsc::Receiver<Result<(), String>>,
}

/// 启动前已完成的组装。
struct Prepared {
    theme: Theme,
    i18n: I18n,
    settings: Settings,
    settings_path: Option<PathBuf>,
    settings_warning: Option<String>,
    source: Arc<dyn HeatFieldSource>,
    grid: LoadedGrid,
    /// 启动时选定的唯一观看窗口（最新日窗口）的快照。
    field: HeatField,
    capabilities: DesktopCapabilities,
    demo: bool,
    origin: Option<String>,
}

impl Prepared {
    /// 实时模式的占位状态：复用演示源的主题、网格与能力探测，界面立即出加载层；
    /// 真实数据到达后由 [`PinfallApp::adopt`] 整体替换。占位数据不出现在屏幕上。
    fn placeholder() -> Result<Self, AppError> {
        let mut prepared = Self::load(RunOptions {
            demo: true,
            ..RunOptions::default()
        })?;
        prepared.demo = false;
        prepared.origin = None;
        Ok(prepared)
    }

    fn load(options: RunOptions) -> Result<Self, AppError> {
        let timing = std::env::var_os("PINFALL_TIMING").is_some();
        let total = Instant::now();
        let mut last = Instant::now();
        let theme = Theme::embedded()?;
        let theme_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();
        let locale = pinfall_platform::system_locale();
        let settings_path = Settings::default_path();
        let (settings, settings_warning) = match &settings_path {
            Some(path) => {
                let loaded = Settings::load(path);
                (
                    loaded.settings,
                    loaded.warning.map(|warning| warning.to_string()),
                )
            }
            None => (Settings::default(), None),
        };
        let settings_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();
        let language = settings.language.resolve(locale.as_deref());
        let i18n = I18n::embedded(language)?;
        let i18n_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();

        let data_path = std::env::var_os("PINFALL_DATA").map(PathBuf::from);
        let loaded = load_source(options, data_path)?;
        let source = loaded.source;
        let demo = loaded.demo;
        let origin = loaded.origin;
        let source_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();

        let grid = grid_asset::load()?;
        tracing::debug!(source = ?grid.source, "grid asset loaded");
        let grid_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();
        let window = latest_window(&source.available_windows()?).ok_or(AppError::NoWindows)?;
        let windows_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();
        let field = source.load(&window)?;
        let field_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();
        let capabilities = DesktopCapabilities::probe();
        let capabilities_ms = last.elapsed().as_secs_f64() * 1000.0;

        if timing {
            let total_ms = total.elapsed().as_secs_f64() * 1000.0;
            eprintln!(
                "pinfall timing: theme={theme_ms:.1} settings={settings_ms:.1} i18n={i18n_ms:.1} \
                 source={source_ms:.1} grid={grid_ms:.1} windows={windows_ms:.1} \
                 field={field_ms:.1} capabilities={capabilities_ms:.1} total={total_ms:.1}"
            );
        }

        Ok(Self {
            theme,
            i18n,
            settings,
            settings_path,
            settings_warning,
            source,
            grid,
            field,
            capabilities,
            demo,
            origin,
        })
    }
}

/// 启动时选定的数据源：实现、是否为演示数据、界面标注的来源名。
struct LoadedSource {
    source: Arc<dyn HeatFieldSource>,
    demo: bool,
    origin: Option<String>,
}

fn load_source(options: RunOptions, data_path: Option<PathBuf>) -> Result<LoadedSource, AppError> {
    if let Some(source) = options.source {
        return Ok(LoadedSource {
            source,
            demo: options.demo,
            origin: None,
        });
    }
    if options.demo {
        return Ok(LoadedSource {
            source: Arc::new(DemoSource::new()?),
            demo: true,
            origin: None,
        });
    }
    let explicit = options.db.or(options.fixture).or(data_path);
    match explicit {
        Some(path) => open_data_source(&path),
        None => Ok(LoadedSource {
            source: Arc::new(DemoSource::new()?),
            demo: true,
            origin: None,
        }),
    }
}

/// 按扩展名选择数据源：`.json` 单快照，`.sqlite`/`.sqlite3`/`.db` 本地库。
///
/// 本地库只承担快照读取（[`HeatFieldSource`]）一个角色；对比与导出已从 app 移除，
/// 留在 CLI 与 `pinfall-store`/`pinfall-export`。
fn open_data_source(path: &Path) -> Result<LoadedSource, AppError> {
    let origin = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("json") => Ok(LoadedSource {
            source: Arc::new(FileSource::load_from(path)?),
            demo: false,
            origin: Some(origin),
        }),
        Some("sqlite") | Some("sqlite3") | Some("db") => Ok(LoadedSource {
            source: Arc::new(StoreSource::open(path)?),
            demo: false,
            origin: Some(origin),
        }),
        _ => Err(AppError::UnsupportedDataPath(path.display().to_string())),
    }
}

/// 顶栏三段宽度：保证 `left + middle + right + 2 * spacing <= width`。
///
/// `ui.horizontal` 会在三段之间各加一次 item spacing；若不先扣除，窄窗下右侧
/// 溢出菜单会被推出可视区并裁切。这里把宽度计算抽成纯函数以便直接断言不溢出。
fn top_bar_widths(width: f32, spacing: f32) -> (f32, f32, f32) {
    let usable = (width - spacing * 2.0).max(0.0);
    let left = (usable * 0.24).clamp(180.0, 300.0);
    // 右侧只剩一个「更多」菜单位：实测约 40 px 即可容纳，留出余量取 72 px。
    let right = 72.0_f32.min(usable.max(0.0));
    let middle = (usable - left - right).max(0.0);
    (left, middle, right)
}

fn should_hide_on_close(has_tray: bool, allow_exit: bool) -> bool {
    has_tray && !allow_exit
}

/// 数据新鲜度（M4.1 临时口径）。
///
/// 只有两个可观察事实：实时更新是否失败、窗口是否已经结束太久。真正的刷新模型
/// （上次成功刷新时刻、刷新失败原因、源可用数）留在 M4.2，不在这里伪造。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freshness {
    /// 数据仍可视为当前。
    Fresh,
    /// 显示的是旧数据。
    Stale,
}

fn freshness(now: DateTime<Utc>, window: &Window, live_stale: bool) -> Freshness {
    if live_stale {
        return Freshness::Stale;
    }
    if (now - window.end_utc).num_hours() > STALE_AFTER_HOURS {
        Freshness::Stale
    } else {
        Freshness::Fresh
    }
}

/// 顶栏与浮窗第一行：数据覆盖到哪个窗口结束时刻。
fn as_of_end_text(labels: &Labels, window: &Window) -> String {
    let end = window.end_utc.format("%m-%d %H:%M UTC").to_string();
    fill(&labels.stats.as_of_end, &[("end", &end)])
}

/// 真实数据的来源与生成时间标注：用户必须能直接判断这份数据从哪来、何时生成。
fn source_note_text(labels: &Labels, generated_at: DateTime<Utc>, origin: &str) -> String {
    let time = generated_at.format("%Y-%m-%d %H:%M UTC").to_string();
    fill(
        &labels.stats.source_note,
        &[("time", &time), ("origin", origin)],
    )
}

/// 底图与定位口径说明：优先完整版，一行放不下时退回短版，窄窗也不遮挡图例。
fn note_galley(
    painter: &egui::Painter,
    font: &egui::FontId,
    color: Color32,
    labels: &Labels,
    wrap_width: f32,
) -> Arc<egui::Galley> {
    let full = painter.layout(
        labels.legend.basemap_note.clone(),
        font.clone(),
        color,
        wrap_width,
    );
    if full.rows.len() <= 1 {
        return full;
    }
    painter.layout(
        labels.legend.basemap_note_short.clone(),
        font.clone(),
        color,
        wrap_width,
    )
}

/// 一次交互产生的动作，在绘制结束后统一应用。
enum Action {
    SetLanguage(Language),
    /// 打开或关闭浮窗。
    SetFloatOpen(bool),
    /// 切换浮窗点击穿透（默认可交互）。
    ToggleFloatClickThrough,
    Select(Option<PlaceId>),
    DismissNotice,
}

/// 拾取结果与对应地点；陆格没有地点标识，不参与选中。
struct HoverHit {
    hit: PickHit,
    place: PlaceId,
}

/// 应用状态。
pub struct PinfallApp {
    theme: Theme,
    i18n: I18n,
    cjk_installed: bool,
    source: Arc<dyn HeatFieldSource>,
    grid: LoadedGrid,
    capabilities: DesktopCapabilities,
    field: HeatField,
    /// 实时更新失败、当前显示的是上次成功数据；只影响新鲜度徽标。
    live_stale: bool,
    field_generation: u64,
    /// 渲染时钟：动效时间轴都是相对这个起点的毫秒数。
    clock: Instant,
    /// 上一帧时间，用于推进相机惯性。
    last_frame: Instant,
    heat_scene: Option<HeatScene>,
    /// 构建 `heat_scene` 时的字段版本与地图档位；两者不变就不重建。
    scene_generation: u64,
    scene_level: u16,
    /// 上一帧的基础陆地点；键一致时不再重扫全图。
    base_layer: Option<BaseLayer>,
    camera: CameraController,
    surface: MapSurface,
    selected: Option<PlaceId>,
    settings: Settings,
    settings_path: Option<PathBuf>,
    effects_requested: WindowEffects,
    effects: WindowEffects,
    tray: Option<Tray>,
    visible: bool,
    allow_exit: bool,
    float_open: bool,
    /// 浮窗是否点击穿透；默认关闭，保证双击能回到主窗。
    float_click_through: bool,
    /// 浮窗左上角的最近已知逻辑点坐标；用于关闭保存与下次打开恢复。
    float_position: Option<Pos2>,
    /// 下一次绘制浮窗时是否用 `float_position` 设定窗口位置；只在刚打开时为真。
    float_position_pending: bool,
    /// 浮窗位置刚变化、等待防抖落盘的时间点；`None` 表示没有待写位置。
    float_position_dirty_at: Option<Instant>,
    main_outer: Option<egui::Rect>,
    notice: Option<String>,
    demo: bool,
    origin: Option<String>,
    /// 在途的默认实时构建；`Some` 时界面只显示加载层。
    live_loading: Option<LiveBoot>,
    /// 实时库路径；加载失败后重试仍写同一个库。
    live_db: Option<PathBuf>,
    /// 实时构建失败且没有可用的上次真实数据时的显式错误。
    live_error: Option<String>,
    fitted_to_screen: bool,
}

/// 顶栏上下文：把顶栏布局与 `PinfallApp` 解耦，离屏 egui 可直接渲染并断言不溢出。
struct TopBarContext<'a> {
    theme: &'a Theme,
    labels: &'a Labels,
    window: &'a Window,
    freshness: Freshness,
    language: Language,
    float_open: bool,
    float_click_through: bool,
}

impl PinfallApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        prepared: Prepared,
        live_boot: Option<LiveBoot>,
    ) -> Result<Self, AppError> {
        let cjk_installed = crate::fonts::install(&cc.egui_ctx);
        let mut i18n = prepared.i18n;
        let mut notices = Vec::new();
        if !cjk_installed && i18n.language() == Language::Zh {
            i18n.set_language(Language::En);
            notices.push(i18n.labels().status.cjk_font_missing.clone());
        }
        if let Some(detail) = &prepared.settings_warning {
            notices.push(fill(
                &i18n.labels().status.settings_load_failed,
                &[("detail", detail)],
            ));
        }

        apply_style(&cc.egui_ctx, &prepared.theme);
        let render_state = cc.wgpu_render_state.as_ref().ok_or(AppError::NoWgpu)?;
        let surface = MapSurface::new(render_state, prepared.theme.clone())?;

        let labels = i18n.labels();
        let tray_labels = build_tray_labels(labels);
        let wake_ctx = cc.egui_ctx.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || wake_ctx.request_repaint());
        let tray = match Tray::new(
            &tray_labels,
            WindowEffects::default(),
            color(prepared.theme.palette.accent).to_array(),
            wake,
        ) {
            Ok(tray) => Some(tray),
            Err(error) => {
                notices.push(fill(
                    &labels.status.tray_unavailable,
                    &[("detail", &error.to_string())],
                ));
                None
            }
        };

        let now = Instant::now();
        let camera = CameraController::new(Camera::new(
            Viewport::new(1.0, 1.0, 1.0).expect("占位视口合法"),
        ));
        let float_position = prepared.settings.float_position.map(|[x, y]| pos2(x, y));
        let float_open = prepared.settings.float_open;
        let float_click_through = prepared.settings.float_click_through;
        Ok(Self {
            theme: prepared.theme,
            i18n,
            cjk_installed,
            source: prepared.source,
            grid: prepared.grid,
            capabilities: prepared.capabilities,
            field: prepared.field,
            live_stale: false,
            field_generation: 1,
            clock: now,
            last_frame: now,
            heat_scene: None,
            scene_generation: 0,
            scene_level: 0,
            base_layer: None,
            camera,
            surface,
            selected: None,
            settings: prepared.settings,
            settings_path: prepared.settings_path,
            effects_requested: WindowEffects::default(),
            effects: WindowEffects::default(),
            tray,
            visible: true,
            allow_exit: false,
            float_open,
            float_click_through,
            float_position,
            // 恢复出来的浮窗要在第一帧重新下发一次位置。
            float_position_pending: float_open,
            float_position_dirty_at: None,
            main_outer: None,
            notice: (!notices.is_empty()).then(|| notices.join(" · ")),
            demo: prepared.demo,
            origin: prepared.origin,
            live_db: live_boot.as_ref().map(|boot| boot.db.clone()),
            live_loading: live_boot,
            live_error: None,
            fitted_to_screen: false,
        })
    }

    fn labels(&self) -> &Labels {
        self.i18n.labels()
    }

    /// 渲染时钟毫秒数：所有动效时间都相对应用启动计时。
    fn now_ms(&self) -> f64 {
        self.clock.elapsed().as_secs_f64() * 1000.0
    }

    fn anim_is_active(&self) -> bool {
        self.heat_scene
            .as_ref()
            .is_some_and(|scene| scene.is_active(self.now_ms()))
    }

    fn tray_labels(&self) -> TrayLabels {
        build_tray_labels(self.labels())
    }

    /// 当前数据的新鲜度（M4.1 临时口径，见 [`freshness`]）。
    fn freshness(&self) -> Freshness {
        freshness(Utc::now(), &self.field.window, self.live_stale)
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.poll_live_boot(ctx);
        let animating = self.anim_is_active();
        if animating {
            ctx.request_repaint();
        }
        let dt = now.saturating_duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        if self.camera.tick(dt).unwrap_or(false) {
            ctx.request_repaint();
        }
    }

    /// 轮询后台实时构建；成功后主线程打开库并整体接管真实数据。
    fn poll_live_boot(&mut self, ctx: &egui::Context) {
        let Some(boot) = self.live_loading.take() else {
            return;
        };
        match boot.receiver.try_recv() {
            Ok(result) => self.finish_live_boot(result),
            Err(mpsc::TryRecvError::Empty) => {
                self.live_loading = Some(boot);
                ctx.request_repaint_after(Duration::from_millis(120));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.finish_live_boot(Err("实时构建线程意外结束".to_owned()));
            }
        }
    }

    /// 实时构建结束：无论成功还是失败，都尝试打开同一个本地库。
    ///
    /// 构建失败但库里有上次成功的数据时，显示上次真实数据并给出明确提示；
    /// 库也不可用时才进入错误层。绝不退回演示数据。
    fn finish_live_boot(&mut self, result: Result<(), String>) {
        let Some(db) = self.live_db.clone() else {
            self.live_error = Some("实时库路径丢失".to_owned());
            return;
        };
        let loaded = Prepared::load(RunOptions {
            db: Some(db),
            ..RunOptions::default()
        });
        match loaded {
            Ok(prepared) => {
                // 实时更新失败时显示的是上次成功数据：新鲜度徽标必须标成陈旧。
                self.live_stale = result.is_err();
                self.adopt(prepared);
                if let Err(detail) = result {
                    let message = fill(&self.labels().status.live_stale, &[("detail", &detail)]);
                    self.notice = Some(message);
                }
            }
            Err(error) => {
                let detail = match result {
                    Err(detail) => detail,
                    Ok(()) => error.to_string(),
                };
                self.live_error = Some(fill(
                    &self.labels().status.live_failed,
                    &[("detail", &detail)],
                ));
            }
        }
    }

    /// 用真实数据替换占位状态，并清掉依赖旧数据的选中项与场景缓存。
    fn adopt(&mut self, prepared: Prepared) {
        self.source = prepared.source;
        self.field = prepared.field;
        self.demo = prepared.demo;
        self.origin = prepared.origin;
        self.selected = None;
        self.heat_scene = None;
        self.scene_generation = 0;
        self.base_layer = None;
        self.field_generation = self.field_generation.saturating_add(1);
        self.live_error = None;
    }

    fn retry_live(&mut self) {
        let Some(db) = self.live_db.clone() else {
            return;
        };
        self.live_error = None;
        self.live_loading = Some(LiveBoot {
            db: db.clone(),
            receiver: crate::live_boot::spawn_live_build(db),
        });
    }

    /// 实时模式的整窗加载/错误层；占位地图被完全不透明的画布覆盖。
    fn live_overlay(&mut self, ui: &mut Ui) {
        let labels = self.labels().clone();
        let mut retry = false;
        let mut exit = false;
        CentralPanel::default()
            .frame(Frame::new().fill(color(self.theme.palette.canvas)))
            .show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.vertical_centered(|ui| {
                        if self.live_loading.is_some() {
                            ui.spinner();
                            ui.heading(&labels.status.live_loading);
                            ui.label(&labels.status.live_loading_hint);
                        } else if let Some(error) = &self.live_error {
                            ui.heading(&labels.status.live_failed_title);
                            ui.label(error);
                            if ui.button(&labels.status.live_retry).clicked() {
                                retry = true;
                            }
                            if ui.button(&labels.status.live_exit).clicked() {
                                exit = true;
                            }
                        }
                    });
                });
            });
        if retry {
            self.retry_live();
        }
        if exit {
            self.allow_exit = true;
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// 首次拿到显示器尺寸后把窗口收进可见区域，避免高 DPI 下超出屏幕。
    fn fit_to_screen(&mut self, ctx: &egui::Context) {
        if self.fitted_to_screen {
            return;
        }
        let Some(monitor) = ctx.input(|input| input.viewport().monitor_size) else {
            return;
        };
        let Some(inner) = ctx.input(|input| input.viewport().inner_rect.map(|rect| rect.size()))
        else {
            return;
        };
        self.fitted_to_screen = true;
        // egui-winit 已把 monitor_size 转成逻辑点，不能再除以 pixels_per_point。
        if inner.x <= monitor.x && inner.y <= monitor.y {
            return;
        }
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(fit_to_monitor(
            inner,
            Some(monitor),
        )));
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(24.0, 24.0)));
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) && self.float_open {
            self.save_float_position();
            self.float_position_dirty_at = None;
        }
        if ctx.input(|input| input.viewport().close_requested())
            && should_hide_on_close(self.tray.is_some(), self.allow_exit)
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.visible = false;
            if let Some(tray) = &self.tray {
                tray.set_visible_state(false, &self.tray_labels());
            }
        }
    }

    fn process_tray(&mut self, ctx: &egui::Context) {
        let commands = self.tray.as_ref().map(Tray::drain).unwrap_or_default();
        for command in commands {
            self.apply_tray(ctx, command);
        }
    }

    fn apply_tray(&mut self, ctx: &egui::Context, command: TrayCommand) {
        match command {
            TrayCommand::ShowWindow => self.set_visible(ctx, true),
            TrayCommand::ToggleVisibility => {
                let visible = !self.visible;
                self.set_visible(ctx, visible);
            }
            TrayCommand::ToggleAlwaysOnTop => {
                self.effects_requested.always_on_top = !self.effects_requested.always_on_top;
                self.apply_effects(ctx);
            }
            TrayCommand::ToggleClickThrough => {
                self.effects_requested.click_through = !self.effects_requested.click_through;
                self.apply_effects(ctx);
            }
            TrayCommand::Exit => {
                self.allow_exit = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn set_visible(&mut self, ctx: &egui::Context, visible: bool) {
        self.visible = visible;
        ctx.send_viewport_cmd(ViewportCommand::Visible(visible));
        if visible {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        if let Some(tray) = &self.tray {
            tray.set_visible_state(visible, &self.tray_labels());
        }
    }

    fn apply_effects(&mut self, ctx: &egui::Context) {
        let plan = self.effects_requested.resolve(&self.capabilities);
        self.effects = plan.applied;
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(
            if self.effects.always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            },
        ));
        ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(
            self.effects.click_through,
        ));
        if let Some(tray) = &self.tray {
            tray.set_effects(self.effects);
        }
        if let Some(downgrade) = plan.downgrades.first() {
            let labels = self.labels();
            let message = fill(
                &labels.status.effect_downgraded,
                &[
                    ("effect", labels.effect_name(downgrade.effect)),
                    ("reason", labels.capability_reason(downgrade.reason)),
                ],
            );
            self.notice = Some(message);
        }
        ctx.request_repaint();
    }

    fn switch_language(&mut self, ctx: &egui::Context, language: Language) {
        if language == Language::Zh && !self.cjk_installed {
            self.cjk_installed = crate::fonts::install(ctx);
            if !self.cjk_installed {
                self.notice = Some(self.labels().status.cjk_font_missing.clone());
                return;
            }
        }
        if self.i18n.language() == language {
            return;
        }
        self.i18n.set_language(language);
        self.settings.language = LanguageSetting::from_language(language);
        self.notice = None;
        self.persist_settings();
        ctx.send_viewport_cmd(ViewportCommand::Title(self.labels().app.title.clone()));
        if let Some(tray) = &self.tray {
            tray.set_labels(&self.tray_labels());
        }
    }

    fn persist_settings(&mut self) {
        let Some(path) = &self.settings_path else {
            return;
        };
        if let Err(error) = self.settings.save(path) {
            let message = fill(
                &self.labels().status.settings_save_failed,
                &[("detail", &error.to_string())],
            );
            self.notice = Some(message);
        }
    }

    /// 打开或关闭浮窗，并立即持久化；打开时重新下发一次初始位置。
    fn set_float_open(&mut self, open: bool) {
        if self.float_open == open {
            return;
        }
        self.float_open = open;
        self.settings.float_open = open;
        if open {
            self.float_position_pending = true;
        }
        self.persist_settings();
    }

    /// 切换浮窗点击穿透；默认关闭，保证双击能回到主窗。
    fn toggle_float_click_through(&mut self) {
        self.float_click_through = !self.float_click_through;
        self.settings.float_click_through = self.float_click_through;
        self.persist_settings();
    }

    /// 记录浮窗当前位置并落盘；写盘失败由 [`Self::persist_settings`] 提示，不静默丢弃。
    fn save_float_position(&mut self) {
        let Some(position) = self.float_position else {
            return;
        };
        self.settings.float_position = Some([position.x, position.y]);
        self.persist_settings();
    }

    fn select(&mut self, place: Option<PlaceId>) {
        self.selected = place;
    }

    fn apply_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::SetLanguage(language) => self.switch_language(ctx, language),
            Action::SetFloatOpen(open) => self.set_float_open(open),
            Action::ToggleFloatClickThrough => self.toggle_float_click_through(),
            Action::Select(place) => self.select(place),
            Action::DismissNotice => self.notice = None,
        }
        ctx.request_repaint();
    }

    /// 重建热度场景：只在字段版本或地图档位变化时做一次。
    ///
    /// 基础陆地点不在这里产生，交给 [`SceneFrame::build_with_base`] 按
    /// `(签名, 档位, 步长)` 复用；本方法只负责热点。观看面不换窗，因此没有上一窗口
    /// 可供升温插值与迁移配对，`prev` 恒为 `None`。
    fn ensure_scene(&mut self, now_ms: f64) {
        let level = self.grid.map.cell_deg_milli();
        if self.heat_scene.is_some()
            && self.scene_generation == self.field_generation
            && self.scene_level == level
        {
            return;
        }
        // 场景只认能锚到陆地的热点：真实数据里个别岛国小于单格，锚不到时
        // 若整帧报错会让整张地图变空，这里先按渲染层同样的 4 格容差筛掉。
        let current = self.anchored(&self.field);
        match HeatScene::new(&self.grid.map, None, &current, self.theme.motion, now_ms) {
            Ok(scene) => {
                self.heat_scene = Some(scene);
            }
            Err(error) => {
                // 其余错误（字段非法、档位不符）仍然显式提示，不静默。
                self.heat_scene = None;
                let detail = error.to_string();
                if self.notice.as_deref() != Some(detail.as_str()) {
                    self.notice = Some(detail);
                }
            }
        }
        self.scene_generation = self.field_generation;
        self.scene_level = level;
    }

    /// 只保留能锚到陆地点阵的热点；容差与 `pinfall-render` 的锚定一致（4 格）。
    fn anchored(&self, field: &HeatField) -> HeatField {
        const NEAREST_LAND_RING: u16 = 4;
        let mut anchored = field.clone();
        anchored.cells.retain(|cell| {
            self.grid
                .map
                .nearest_land_dot(cell.lat, cell.lon, NEAREST_LAND_RING)
                .is_some()
        });
        let dropped = field.cells.len() - anchored.cells.len();
        if dropped > 0 {
            tracing::warn!(dropped, "部分热点锚不到网格陆地，已在场景中省略");
        }
        anchored
    }

    // ------------------------------------------------------------------
    // 绘制
    // ------------------------------------------------------------------

    fn top_bar(&self, ui: &mut Ui) -> Option<Action> {
        Self::top_bar_ui(
            ui,
            &TopBarContext {
                theme: &self.theme,
                labels: self.labels(),
                window: &self.field.window,
                freshness: self.freshness(),
                language: self.i18n.language(),
                float_open: self.float_open,
                float_click_through: self.float_click_through,
            },
        )
    }

    fn top_bar_ui(ui: &mut Ui, bar: &TopBarContext<'_>) -> Option<Action> {
        let theme = bar.theme;
        let labels = bar.labels;
        let mut action = None;
        let (left, middle, right) =
            top_bar_widths(ui.available_width(), ui.spacing().item_spacing.x);
        let height = 30.0;

        ui.horizontal(|ui| {
            ui.set_height(height);
            ui.allocate_ui_with_layout(
                vec2(left, height),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
                    ui.painter()
                        .circle_filled(rect.center(), 4.0, color(theme.palette.accent));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&labels.app.title)
                            .font(title_font(theme))
                            .color(color(theme.palette.text_primary)),
                    );
                },
            );

            // 中间只回答两件事：数据覆盖到哪个时刻、这份数据是否还新鲜。
            ui.allocate_ui_with_layout(
                vec2(middle, height),
                Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(as_of_end_text(labels, bar.window))
                                .font(caption_font(theme))
                                .color(color(theme.palette.text_secondary)),
                        );
                        ui.add_space(4.0);
                        freshness_badge(ui, bar.freshness, theme, labels);
                    });
                },
            );

            ui.allocate_ui_with_layout(
                vec2(right, height),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if let Some(value) = Self::top_bar_right(ui, bar) {
                        action = Some(value);
                    }
                },
            );
        });
        action
    }

    /// 顶栏右侧只剩溢出菜单：语言、浮窗开关与浮窗点击穿透。
    ///
    /// 抽成独立函数是为了直接断言「内容宽度不超过分配宽度」：`right_to_left` 布局在
    /// 内容超宽时会向左侧溢出，仅看顶栏右边界发现不了。
    fn top_bar_right(ui: &mut Ui, bar: &TopBarContext<'_>) -> Option<Action> {
        let theme = bar.theme;
        let labels = bar.labels;
        let mut action = None;

        let mut menu_action = None;
        ui.menu_button(
            RichText::new("⋯")
                .font(caption_font(theme))
                .color(color(theme.palette.text_secondary)),
            |ui| {
                ui.set_min_width(180.0);
                ui.menu_button(&labels.menu.language, |ui| {
                    for language in [Language::Zh, Language::En] {
                        let active = bar.language == language;
                        if ui
                            .selectable_label(active, labels.language_name(language))
                            .clicked()
                        {
                            menu_action = Some(Action::SetLanguage(language));
                            ui.close();
                        }
                    }
                });
                ui.separator();
                let float_text = if bar.float_open {
                    &labels.float.close
                } else {
                    &labels.float.toggle
                };
                if ui.button(float_text).clicked() {
                    menu_action = Some(Action::SetFloatOpen(!bar.float_open));
                    ui.close();
                }
                if ui
                    .selectable_label(bar.float_click_through, &labels.menu.click_through)
                    .clicked()
                {
                    menu_action = Some(Action::ToggleFloatClickThrough);
                    ui.close();
                }
            },
        )
        .response
        .on_hover_text(labels.menu.more.as_str());
        if let Some(value) = menu_action {
            action = Some(value);
        }
        action
    }

    fn notice_bar(&self, ui: &mut Ui) -> Option<Action> {
        let labels = self.labels();
        let theme = &self.theme;
        let notice = self.notice.as_ref()?;
        let mut action = None;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(notice)
                    .font(caption_font(theme))
                    .color(color(theme.palette.text_muted)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, "×", &labels.inspector.close, theme, false, true).clicked() {
                    action = Some(Action::DismissNotice);
                }
            });
        });
        action
    }

    fn map_panel(&mut self, ui: &mut Ui) -> Option<Action> {
        let theme = self.theme.clone();
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let corner = CornerRadius::same(theme.map.panel_radius_px as u8);
        painter.rect_filled(rect, corner, color(theme.palette.panel));
        painter.rect_stroke(
            rect,
            corner,
            Stroke::new(1.0, color(theme.palette.panel_border)),
            StrokeKind::Inside,
        );

        let inner = rect.shrink(theme.map.panel_padding_px + 8.0);
        let map = map_rect(inner, 8.0);
        let dpr = ui.ctx().pixels_per_point();
        let now_ms = self.now_ms();
        let target_px = [
            (map.width() * dpr).round().max(1.0) as u32,
            (map.height() * dpr).round().max(1.0) as u32,
        ];

        // 相机视口与离屏纹理同尺寸，保证世界坐标铺满 map 矩形。
        let viewport = Viewport::new(target_px[0] as f32, target_px[1] as f32, dpr)
            .expect("目标尺寸已保证为正");
        if self.camera.camera().viewport() != viewport {
            self.camera.set_viewport(viewport);
        }

        self.grid
            .map
            .select_level(target_px[0] as f32)
            .expect("目标宽度已保证为正");
        self.ensure_scene(now_ms);

        let labels = self.i18n.labels();
        let pointer = ui.ctx().pointer_latest_pos();
        let pointer_px = pointer.map(|point| to_texture_px(map, dpr, point));
        let mut click_action = None;

        // 滚轮缩放锚定指针；按下/拖拽/抬起交给控制器，点击与双击由它判定。
        if response.hovered()
            && let Some(px) = pointer_px
        {
            let scroll = ui.ctx().input(|input| input.smooth_scroll_delta.y);
            if scroll != 0.0 {
                let _ = self.camera.on_wheel(px, scroll);
            }
        }
        let event_time = ui.ctx().input(|input| input.time) * 1_000.0;
        let pressed = ui.ctx().input(|input| input.pointer.any_pressed());
        let released = ui.ctx().input(|input| input.pointer.any_released());
        if pressed
            && response.hovered()
            && let Some(px) = pointer_px
        {
            let _ = self.camera.on_pointer_down(px, event_time);
        }
        if response.dragged()
            && let Some(px) = pointer_px
        {
            let _ = self.camera.on_pointer_move(px, event_time);
        }
        if released
            && let Some(px) = pointer_px
            && let Ok(Some(event)) = self.camera.on_pointer_up(px, event_time)
        {
            match event {
                pinfall_render::ControlEvent::Click { screen } => {
                    let place = self.pick_at(screen, now_ms).map(|hit| hit.place);
                    click_action = Some(Action::Select(place));
                }
                pinfall_render::ControlEvent::DoubleClick => {
                    ui.ctx().request_repaint();
                }
            }
        }

        let hit = pointer
            .filter(|point| map.contains(*point))
            .and_then(|point| self.pick_at(to_texture_px(map, dpr, point), now_ms));
        let hovered_place = hit.as_ref().map(|hit| hit.place.clone());
        let hover = hit
            .as_ref()
            .map(|hit| hit.hit.hover(&self.theme, self.camera.camera()));

        let frame = SceneFrame::build_with_base(
            &self.grid.map,
            self.heat_scene.as_ref(),
            self.camera.camera(),
            &self.theme,
            now_ms,
            hover,
            self.theme.palette.accent,
            self.base_layer.as_ref(),
        );
        match frame {
            Ok(frame) => {
                self.base_layer = Some(frame.base.clone());
                match self.surface.render(&frame, self.camera.camera(), target_px) {
                    Ok(texture) => {
                        painter.image(
                            texture,
                            map,
                            egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    Err(error) => {
                        self.notice = Some(error.to_string());
                    }
                }
            }
            Err(error) => {
                self.notice = Some(error.to_string());
            }
        }

        // 图例与说明压在点阵之上：既看得见读数，又不遮挡地图主体。
        self.paint_legend(&painter, inner, labels);
        self.paint_map_notes(&painter, inner, labels);

        if self.field.cells.is_empty() {
            painter.text(
                map.center(),
                Align2::CENTER_CENTER,
                &labels.stats.empty_window,
                caption_font(&theme),
                color(theme.palette.text_muted),
            );
        }

        if let (Some(point), Some(place)) = (pointer, hovered_place) {
            self.draw_hover_card(ui, map, point, &place, labels);
        }

        click_action
    }

    /// 拾取：热点优先，其次陆格；热点直接给出地点标识。
    fn pick_at(&self, screen_px: [f32; 2], now_ms: f64) -> Option<HoverHit> {
        let hit = pick_with_config(
            &self.grid.map,
            self.heat_scene.as_ref(),
            self.camera.camera(),
            screen_px,
            now_ms,
            &self.theme,
            PickConfig::default(),
        )?;
        let place = match &hit.target {
            PickTarget::Hotspot { index } => self
                .heat_scene
                .as_ref()
                .and_then(|scene| scene.hotspot(*index))
                .map(|hotspot| hotspot.place.clone()),
            PickTarget::Cell { .. } => None,
        }?;
        Some(HoverHit { hit, place })
    }

    /// 浮窗背景：抽稀底图 + 热点圆点，整体以约 55% 不透明度压在面板底色上。
    ///
    /// 不走相机，固定贴合矩形；它只是同一张地图的缩略图，不承担精确读数。
    fn paint_thumbnail(&self, painter: &egui::Painter, map: egui::Rect, dpr: f32, theme: &Theme) {
        let level = self.grid.map.level();
        let step = DotPitch::new(theme.map.dot_size_px, theme.map.dot_gap_px)
            .ok()
            .and_then(|pitch| {
                sample_step(level, 1.0, [map.width() * dpr, map.height() * dpr], pitch).ok()
            })
            .map_or(1, |sample| sample.stride.max(1));
        let radius = (theme.map.min_dot_size_px / 2.0).max(0.6);
        let idle = faded(theme.palette.dot_idle, FLOAT_THUMBNAIL_ALPHA);
        for dot in self.grid.map.dots() {
            if u32::from(dot.x) % u32::from(step) == 0 && u32::from(dot.y) % u32::from(step) == 0 {
                painter.circle_filled(
                    flat_project(90.0 - dot.center[1], dot.center[0] - 180.0, map),
                    radius,
                    idle,
                );
            }
        }
        for cell in &self.field.cells {
            if cell.heat <= 0.0 {
                continue;
            }
            painter.circle_filled(
                flat_project(cell.lat, cell.lon, map),
                1.2 + cell.heat,
                faded(theme.hotspot_color(cell.heat), FLOAT_THUMBNAIL_ALPHA),
            );
        }
    }

    fn paint_legend(&self, painter: &egui::Painter, inner: egui::Rect, labels: &Labels) {
        let theme = &self.theme;
        let items = [
            (labels.legend.none.as_str(), 0.0_f32),
            (labels.legend.low.as_str(), 0.2),
            (labels.legend.stable.as_str(), 0.5),
            (labels.legend.hot.as_str(), 0.9),
        ];
        let font = legend_font(theme);
        let y = inner.bottom() - 4.0;
        // 先排好整行再垫一层底色：图例直接压在南极洲点阵上会难以辨认。
        let mut x = inner.left() + 4.0;
        let mut entries = Vec::with_capacity(items.len());
        for (text, heat) in items {
            let galley = painter.layout_no_wrap(
                text.to_owned(),
                font.clone(),
                color(theme.palette.text_muted),
            );
            entries.push((x, heat, galley.clone()));
            x += 12.0 + galley.size().x + 18.0;
        }
        let scrim = egui::Rect::from_min_max(pos2(inner.left(), y - 16.0), pos2(x - 14.0, y + 6.0));
        let canvas = color(theme.palette.canvas);
        painter.rect_filled(
            scrim,
            theme.map.panel_radius_px / 3.0,
            Color32::from_rgba_unmultiplied(canvas.r(), canvas.g(), canvas.b(), 210),
        );
        for (x, heat, galley) in entries {
            painter.circle_filled(
                pos2(x + 3.0, y - 4.0),
                3.0,
                color(theme.hotspot_color(heat)),
            );
            painter.galley(
                pos2(x + 12.0, y - 12.0),
                galley.clone(),
                color(theme.palette.text_muted),
            );
        }
    }

    fn paint_map_notes(&self, painter: &egui::Painter, inner: egui::Rect, labels: &Labels) {
        let theme = &self.theme;
        let y = inner.top() + 4.0;
        if self.demo {
            painter.text(
                pos2(inner.left() + 4.0, y),
                Align2::LEFT_TOP,
                &labels.stats.demo_notice,
                legend_font(theme),
                color(theme.palette.text_muted),
            );
        } else if let Some(origin) = &self.origin {
            painter.text(
                pos2(inner.left() + 4.0, y),
                Align2::LEFT_TOP,
                source_note_text(labels, self.field.generated_at, origin),
                legend_font(theme),
                color(theme.palette.text_muted),
            );
        }

        // 图例行上方（也就是视觉上的图例下方说明区）放底图与定位口径：
        // 底图只表达国家轮廓，热点位置来自锚点坐标，不从底图量化。
        let note = note_galley(
            painter,
            &legend_font(theme),
            color(theme.palette.text_muted),
            labels,
            (inner.width() * 0.66).max(160.0),
        );
        let note_y = (inner.bottom() - 26.0 - note.size().y).max(inner.top() + 4.0);
        // 与图例/统计一致：说明文字同样压在点阵上，先垫底衬再写字。
        let note_scrim = egui::Rect::from_min_max(
            pos2(inner.left() + 2.0, note_y - 2.0),
            pos2(
                inner.left() + 4.0 + note.size().x,
                note_y + note.size().y + 2.0,
            ),
        );
        let canvas = color(theme.palette.canvas);
        painter.rect_filled(
            note_scrim,
            theme.map.panel_radius_px / 3.0,
            Color32::from_rgba_unmultiplied(canvas.r(), canvas.g(), canvas.b(), 210),
        );
        painter.galley(
            pos2(inner.left() + 4.0, note_y),
            note,
            color(theme.palette.text_muted),
        );
    }

    fn draw_hover_card(
        &self,
        ui: &Ui,
        map: egui::Rect,
        pointer: Pos2,
        place: &PlaceId,
        labels: &Labels,
    ) {
        let Some(cell) = self.field.cell(place) else {
            return;
        };
        let theme = &self.theme;
        let language = self.i18n.language();
        let width = 248.0;
        let x = (pointer.x + 16.0)
            .min(map.right() - width - 8.0)
            .max(map.left() + 8.0);
        let y = (pointer.y + 16.0)
            .min(map.bottom() - 110.0)
            .max(map.top() + 8.0);
        let keywords = self.top_terms(cell, 3);

        egui::Area::new(ui.make_persistent_id("pinfall_hover"))
            .order(egui::Order::Foreground)
            .interactable(false)
            .fixed_pos(pos2(x, y))
            .show(ui.ctx(), |ui| {
                Frame::new()
                    .fill(color(theme.palette.panel))
                    .stroke(Stroke::new(1.0, color(theme.palette.panel_border)))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        ui.label(
                            RichText::new(primary_name(cell, language))
                                .font(title_font(theme))
                                .color(color(theme.palette.text_primary)),
                        );
                        let secondary = secondary_name(cell, language);
                        if !secondary.is_empty() {
                            ui.label(
                                RichText::new(secondary)
                                    .font(legend_font(theme))
                                    .color(color(theme.palette.text_muted)),
                            );
                        }
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(fill(
                                &labels.inspector.sources,
                                &[
                                    ("sources", &cell.independent_sources.to_string()),
                                    ("docs", &cell.doc_count.to_string()),
                                ],
                            ))
                            .font(caption_font(theme))
                            .color(color(theme.palette.text_muted)),
                        );
                        ui.label(
                            RichText::new(fill(
                                &labels.inspector.window,
                                &[("range", &format_window(labels, &self.field.window))],
                            ))
                            .font(caption_font(theme))
                            .color(color(theme.palette.text_muted)),
                        );
                        if !keywords.is_empty() {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(&labels.hover.keywords)
                                    .font(legend_font(theme))
                                    .color(color(theme.palette.text_muted)),
                            );
                            ui.horizontal_wrapped(|ui| {
                                for term in keywords {
                                    chip(ui, &term, theme);
                                }
                            });
                        }
                    });
            });
    }

    fn inspector(&self, ui: &mut Ui) -> Option<Action> {
        let labels = self.labels();
        let theme = &self.theme;
        let mut action = None;
        let place = self.selected.as_ref()?;
        let cell = self.field.cell(place)?;
        let language = self.i18n.language();

        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(primary_name(cell, language))
                        .font(title_font(theme))
                        .color(color(theme.palette.text_primary)),
                );
                let secondary = secondary_name(cell, language);
                if !secondary.is_empty() {
                    ui.label(
                        RichText::new(secondary)
                            .font(legend_font(theme))
                            .color(color(theme.palette.text_muted)),
                    );
                }
            });
            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                if icon_button(ui, "×", &labels.inspector.close, theme, false, true).clicked() {
                    action = Some(Action::Select(None));
                }
            });
        });
        ui.add_space(10.0);

        ui.label(
            RichText::new(fill(
                &labels.inspector.sources,
                &[
                    ("sources", &cell.independent_sources.to_string()),
                    ("docs", &cell.doc_count.to_string()),
                ],
            ))
            .font(caption_font(theme))
            .color(color(theme.palette.text_muted)),
        );
        ui.label(
            RichText::new(fill(
                &labels.inspector.window,
                &[("range", &format_window(labels, &self.field.window))],
            ))
            .font(caption_font(theme))
            .color(color(theme.palette.text_muted)),
        );
        ui.add_space(16.0);

        ui.label(
            RichText::new(&labels.inspector.keywords)
                .font(caption_font(theme))
                .color(color(theme.palette.text_secondary)),
        );
        ui.add_space(4.0);
        let terms = self.top_terms(cell, usize::MAX);
        if terms.is_empty() {
            ui.label(
                RichText::new(&labels.inspector.no_keywords)
                    .font(caption_font(theme))
                    .color(color(theme.palette.text_muted)),
            );
        } else {
            let hidden = terms.len().saturating_sub(INSPECTOR_KEYWORDS);
            ui.horizontal_wrapped(|ui| {
                for term in terms.iter().take(INSPECTOR_KEYWORDS) {
                    chip(ui, term, theme);
                }
                if hidden > 0 {
                    ui.label(
                        RichText::new(fill(&labels.inspector.more, &[("n", &hidden.to_string())]))
                            .font(legend_font(theme))
                            .color(color(theme.palette.text_muted)),
                    );
                }
            });
        }

        action
    }

    fn top_terms(&self, cell: &HeatCell, limit: usize) -> Vec<String> {
        cell.top_keywords
            .iter()
            .filter_map(|index| {
                usize::try_from(*index)
                    .ok()
                    .and_then(|slot| self.field.keywords.get(slot))
                    .map(|keyword| keyword.term.clone())
            })
            .take(limit)
            .collect()
    }

    /// 浮窗：最小观看面。
    ///
    /// 360×240，背景是同一张地图的缩略图（约 55% 不透明度），上面四行：数据截至与
    /// 新鲜度、最高热点名称、热度条与源/篇数、Top 关键词。没有趋势、状态词与热度百分比；
    /// 无数据写「本窗口无信号」，陈旧时加「陈旧」徽标。默认可交互，点击穿透是可选项。
    fn draw_float(&mut self, ctx: &egui::Context) {
        if !self.float_open {
            return;
        }
        let theme = self.theme.clone();
        let labels = self.labels().clone();
        let main_outer = self.main_outer;
        let click_through = self.float_click_through;
        let language = self.i18n.language();
        let window = self.field.window.clone();
        let top = self
            .field
            .cells
            .iter()
            .max_by(|a, b| a.heat.total_cmp(&b.heat));
        let view = FloatView {
            as_of: as_of_end_text(&labels, &window),
            freshness: self.freshness(),
            headline: top.map(|cell| primary_name(cell, language).to_owned()),
            heat: top.map_or(0.0, |cell| cell.heat),
            counts: top.map_or_else(String::new, |cell| {
                fill(
                    &labels.float.counts,
                    &[
                        ("sources", &cell.independent_sources.to_string()),
                        ("docs", &cell.doc_count.to_string()),
                    ],
                )
            }),
            keywords: top
                .map(|cell| self.top_terms(cell, 3).join(" · "))
                .unwrap_or_default(),
        };
        // 只在刚打开这一帧下发初始位置；之后位置由系统拖动维护，每帧下发会与拖动打架。
        let initial_position = if self.float_position_pending {
            self.float_position_pending = false;
            initial_float_position(self.float_position, main_outer, ctx.pixels_per_point())
        } else {
            None
        };
        let mut close = false;
        let mut save = false;
        // 本帧浮窗真实左上角（逻辑点）；闭包外统一写回 `self`，避免借用冲突。
        let mut observed = None;
        let builder = ViewportBuilder::default()
            .with_title(labels.float.title.clone())
            .with_inner_size(FLOAT_SIZE)
            .with_decorations(false)
            .with_resizable(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false);
        let builder = match initial_position {
            Some(position) => builder.with_position(position),
            None => builder,
        };
        let viewport = egui::ViewportId::from_hash_of("pinfall_float");

        ctx.show_viewport_immediate(viewport, builder, |ui, _class| {
            // 点击穿透只作用于浮窗自身；默认可交互，双击才能回到主窗。
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::MousePassthrough(click_through));
            if ui.ctx().input(|input| input.viewport().close_requested()) {
                close = true;
                save = true;
            }
            // 每帧读取实际外框位置：只用于关闭与拖动结束时保存，不每帧写盘。
            if let Some(outer) = ui.ctx().input(|input| input.viewport().outer_rect) {
                observed = Some(outer.min);
            }
            let root = ui.max_rect();
            let response = ui.allocate_rect(root, Sense::click_and_drag());
            let painter = ui.painter();
            let corner = CornerRadius::same(theme.map.panel_radius_px as u8);
            painter.rect_filled(root, corner, color(theme.palette.panel));
            self.paint_thumbnail(painter, root, ui.ctx().pixels_per_point(), &theme);
            paint_float(painter, root, &theme, &labels, &view);
            painter.rect_stroke(
                root,
                corner,
                Stroke::new(1.0, color(theme.palette.panel_border)),
                StrokeKind::Inside,
            );

            let close_rect = egui::Rect::from_min_size(
                pos2(root.right() - 26.0, root.top() + 6.0),
                vec2(20.0, 20.0),
            );
            let close_response = ui.interact(
                close_rect,
                ui.make_persistent_id("pinfall_float_close"),
                Sense::click(),
            );
            let close_color = if close_response.hovered() {
                color(theme.palette.text_primary)
            } else {
                color(theme.palette.text_muted)
            };
            painter.text(
                close_rect.center(),
                Align2::CENTER_CENTER,
                "×",
                caption_font(&theme),
                close_color,
            );
            if close_response.clicked() {
                close = true;
                save = true;
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }

            if response.drag_started() {
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
            if response.drag_stopped() {
                save = true;
            }
            if response.double_clicked()
                && let Some(outer) = main_outer
            {
                let snapped = snap_to_main(outer);
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::OuterPosition(snapped));
                observed = Some(snapped);
                save = true;
            }
        });

        if let Some(position) = observed {
            let changed = self
                .float_position
                .is_none_or(|old| (old - position).length() > 0.5);
            if changed {
                self.float_position = Some(position);
                self.float_position_dirty_at = Some(Instant::now());
            }
        }
        if save {
            self.save_float_position();
            self.float_position_dirty_at = None;
        } else if let Some(since) = self.float_position_dirty_at
            && since.elapsed() >= std::time::Duration::from_millis(600)
        {
            // 拖动结束后系统未必把 mouse-up 回传给浮窗视口，因此用防抖兜底落盘。
            self.save_float_position();
            self.float_position_dirty_at = None;
        }
        if close {
            self.set_float_open(false);
        }
    }
}

/// 浮窗一帧要展示的四行内容；绘制前一次算好，绘制函数只做排版。
struct FloatView {
    /// 数据截至（窗口结束）。
    as_of: String,
    freshness: Freshness,
    /// 最高热点名称；`None` 表示本窗口没有任何信号。
    headline: Option<String>,
    /// 最高热点热度，只用于热度条长度与颜色。
    heat: f32,
    /// `N 源 · M 篇`。
    counts: String,
    /// Top 关键词，` · ` 连接。
    keywords: String,
}

/// 绘制浮窗四行：数据截至与新鲜度、最高热点名称、热度条与源/篇数、Top 关键词。
///
/// 字号、间距与颜色沿用主题令牌；不写热度百分比、趋势或状态词。
fn paint_float(
    painter: &egui::Painter,
    root: egui::Rect,
    theme: &Theme,
    labels: &Labels,
    view: &FloatView,
) {
    let content = root.shrink(14.0);
    let muted = color(theme.palette.text_muted);
    let secondary = color(theme.palette.text_secondary);
    let primary = color(theme.palette.text_primary);
    let font_legend = legend_font(theme);

    let as_of = painter.layout_no_wrap(view.as_of.clone(), font_legend.clone(), secondary);
    let (badge_text, badge_color) = match view.freshness {
        Freshness::Fresh => (labels.freshness.fresh.clone(), muted),
        Freshness::Stale => (
            labels.freshness.stale.clone(),
            color(theme.palette.heat_high),
        ),
    };
    let badge = painter.layout_no_wrap(badge_text, font_legend.clone(), badge_color);
    let headline = painter.layout_no_wrap(
        view.headline
            .clone()
            .unwrap_or_else(|| labels.stats.empty_window.clone()),
        title_font(theme),
        primary,
    );
    let counts = view
        .headline
        .as_ref()
        .map(|_| painter.layout_no_wrap(view.counts.clone(), font_legend.clone(), secondary));
    let keywords = (!view.keywords.is_empty())
        .then(|| painter.layout_no_wrap(view.keywords.clone(), font_legend.clone(), muted));

    const GAP: f32 = 8.0;
    const BAR_WIDTH: f32 = 96.0;
    const BAR_HEIGHT: f32 = 6.0;
    let as_of_height = as_of.size().y;
    let headline_height = headline.size().y;
    let counts_height = counts
        .as_ref()
        .map_or(0.0, |galley| galley.size().y.max(BAR_HEIGHT));
    let keywords_height = keywords.as_ref().map_or(0.0, |galley| galley.size().y);
    let mut height = as_of_height + GAP + headline_height;
    if counts.is_some() {
        height += GAP + counts_height;
    }
    if keywords.is_some() {
        height += GAP + keywords_height;
    }

    // 四行整体贴底：上方留出缩略图，符合「背景是地图、文字是读数」的层次。
    let left = content.left();
    let mut y = (content.bottom() - height).max(content.top());
    // 文字压在缩略图上，先垫一层半透明画布色，保证可读。
    let canvas = color(theme.palette.canvas);
    painter.rect_filled(
        egui::Rect::from_min_max(
            pos2(left - 8.0, y - 8.0),
            pos2(content.right() + 4.0, content.bottom() + 4.0),
        ),
        theme.map.panel_radius_px / 2.0,
        Color32::from_rgba_unmultiplied(canvas.r(), canvas.g(), canvas.b(), 200),
    );

    painter.galley(pos2(left, y), as_of.clone(), secondary);
    let badge_pos = pos2(left + as_of.size().x + 8.0, y + 1.0);
    painter.rect_filled(
        egui::Rect::from_min_size(badge_pos, badge.size()).expand(3.0),
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(badge_color.r(), badge_color.g(), badge_color.b(), 48),
    );
    painter.galley(badge_pos, badge, badge_color);

    y += as_of_height + GAP;
    painter.galley(pos2(left, y), headline, primary);
    y += headline_height + GAP;

    if let Some(counts) = counts {
        let track = egui::Rect::from_min_size(
            pos2(left, y + (counts_height - BAR_HEIGHT) / 2.0),
            vec2(BAR_WIDTH, BAR_HEIGHT),
        );
        painter.rect_filled(
            track,
            CornerRadius::same(3),
            color(theme.palette.panel_border),
        );
        let filled = BAR_WIDTH * view.heat.clamp(0.0, 1.0);
        if filled > 0.5 {
            painter.rect_filled(
                egui::Rect::from_min_size(track.min, vec2(filled, BAR_HEIGHT)),
                CornerRadius::same(3),
                color(theme.hotspot_color(view.heat)),
            );
        }
        painter.galley(pos2(left + BAR_WIDTH + 8.0, y), counts, secondary);
        y += counts_height + GAP;
    }
    if let Some(keywords) = keywords {
        painter.galley(pos2(left, y), keywords, muted);
    }
}

impl eframe::App for PinfallApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let [red, green, blue, _] = color(self.theme.palette.canvas).to_normalized_gamma_f32();
        [red, green, blue, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_close(ctx);
        self.process_tray(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_close(&ctx);
        self.process_tray(&ctx);
        self.fit_to_screen(&ctx);
        if let Some(outer) = ctx.input(|input| input.viewport().outer_rect) {
            self.main_outer = Some(outer);
        }
        self.tick(&ctx);
        if self.live_loading.is_some() || self.live_error.is_some() {
            self.live_overlay(ui);
            return;
        }

        let canvas = Frame::new().fill(Color32::TRANSPARENT);
        let mut action = None;

        Panel::top("pinfall_top_bar")
            .frame(
                Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin::symmetric(OUTER_MARGIN, 14)),
            )
            .show(ui, |ui| {
                action = self.top_bar(ui);
            });

        if self.notice.is_some() {
            Panel::top("pinfall_notice")
                .frame(
                    Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(Margin {
                            left: OUTER_MARGIN,
                            right: OUTER_MARGIN,
                            top: 0,
                            bottom: 8,
                        }),
                )
                .show(ui, |ui| {
                    if let Some(value) = self.notice_bar(ui) {
                        action = Some(value);
                    }
                });
        }

        if self.selected.is_some() {
            Panel::right("pinfall_inspector")
                .resizable(false)
                .exact_size(INSPECTOR_WIDTH)
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(color(self.theme.palette.panel))
                        .stroke(Stroke::new(1.0, color(self.theme.palette.panel_border)))
                        .inner_margin(Margin::same(18)),
                )
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if let Some(value) = self.inspector(ui) {
                                action = Some(value);
                            }
                        });
                });
        }

        CentralPanel::default()
            .frame(canvas.inner_margin(Margin::same(OUTER_MARGIN)))
            .show(ui, |ui| {
                if let Some(value) = self.map_panel(ui) {
                    action = Some(value);
                }
            });

        if let Some(value) = action {
            self.apply_action(&ctx, value);
        }
        self.draw_float(&ctx);
    }
}

/// 浮窗吸附到主窗右下角，保留 24pt 边距。
fn snap_to_main(outer: egui::Rect) -> Pos2 {
    pos2(
        (outer.right() - FLOAT_SIZE[0] - 24.0).max(outer.left() + 8.0),
        (outer.bottom() - FLOAT_SIZE[1] - 24.0).max(outer.top() + 8.0),
    )
}

/// 打开浮窗时的初始位置：优先恢复上次位置，没有才吸附主窗。
///
/// 能取到最近显示器工作区时统一夹进可见区域，因此显示器被移除或分辨率变小后
/// 恢复出来的位置仍落在屏幕内。
fn initial_float_position(
    saved: Option<Pos2>,
    main_outer: Option<egui::Rect>,
    pixels_per_point: f32,
) -> Option<Pos2> {
    let position = saved.or_else(|| main_outer.map(snap_to_main))?;
    let work_area = pinfall_platform::work_area_for_point(
        pixels(position.x, pixels_per_point),
        pixels(position.y, pixels_per_point),
    );
    Some(match work_area {
        Some(work_area) => {
            clamp_float_to_work_area(position, FLOAT_SIZE, pixels_per_point, work_area)
        }
        // 拿不到工作区（非 Windows 或查询失败）时保持原位置。
        None => position,
    })
}

/// 把浮窗左上角的逻辑点夹进显示器工作区（物理像素 `[left, top, right, bottom]`）。
///
/// 先换成物理像素，夹到 `[left, right - width] × [top, bottom - height]`，再换回逻辑点；
/// 工作区比浮窗还小时只贴左上角，不会出现负的夹取区间。
fn clamp_float_to_work_area(
    position: Pos2,
    size: [f32; 2],
    pixels_per_point: f32,
    work_area: [i32; 4],
) -> Pos2 {
    // 非法缩放按 1.0 处理，避免除零把位置变成 NaN。
    let scale = if pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let [left, top, right, bottom] = work_area;
    let max_x = (right - pixels(size[0], scale)).max(left);
    let max_y = (bottom - pixels(size[1], scale)).max(top);
    pos2(
        points(pixels(position.x, scale).clamp(left, max_x), scale),
        points(pixels(position.y, scale).clamp(top, max_y), scale),
    )
}

/// 逻辑点换算成物理像素。
fn pixels(value: f32, scale: f32) -> i32 {
    (value * scale).round() as i32
}

/// 物理像素换算回逻辑点。
fn points(value: i32, scale: f32) -> f32 {
    value as f32 / scale
}

/// `ViewportInfo::monitor_size` 已是 egui 逻辑点；所有尺寸入口都只 clamp 一次。
fn fit_to_monitor(requested: egui::Vec2, monitor: Option<egui::Vec2>) -> egui::Vec2 {
    monitor.map_or(requested, |monitor| clamp_to_monitor(requested, monitor))
}

/// 把窗口尺寸限制在显示器可见范围内，避免高 DPI 下超出屏幕。
fn clamp_to_monitor(requested: egui::Vec2, monitor: egui::Vec2) -> egui::Vec2 {
    vec2(
        requested.x.min(monitor.x * 0.94),
        requested.y.min(monitor.y * 0.94),
    )
}

fn apply_style(ctx: &egui::Context, theme: &Theme) {
    ctx.all_styles_mut(|style| {
        style.visuals.window_fill = color(theme.palette.panel);
        style.visuals.panel_fill = color(theme.palette.canvas);
        style.visuals.extreme_bg_color = color(theme.palette.canvas);
        style.visuals.override_text_color = Some(color(theme.palette.text_primary));
        style.visuals.window_stroke = Stroke::new(1.0, color(theme.palette.panel_border));
        style.visuals.hyperlink_color = color(theme.palette.accent);
        style.visuals.selection.bg_fill = color(theme.palette.accent).gamma_multiply(0.3);
        style.visuals.selection.stroke = Stroke::new(1.0, color(theme.palette.text_primary));
        style.visuals.widgets.noninteractive.bg_stroke =
            Stroke::new(1.0, color(theme.palette.panel_border));
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(10.0, 6.0);
    });
}

fn icon_button(
    ui: &mut Ui,
    glyph: &str,
    tooltip: &str,
    theme: &Theme,
    active: bool,
    enabled: bool,
) -> egui::Response {
    let font = caption_font(theme);
    let galley = ui.painter().layout_no_wrap(
        glyph.to_owned(),
        font.clone(),
        color(theme.palette.text_primary),
    );
    let size = vec2((galley.size().x + 16.0).max(28.0), 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let fill = if !enabled {
        Color32::TRANSPARENT
    } else if active {
        color(theme.palette.accent).gamma_multiply(0.18)
    } else if response.hovered() {
        color(theme.palette.panel)
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    }
    let color = if !enabled {
        color(theme.palette.text_muted).gamma_multiply(0.5)
    } else if active {
        color(theme.palette.accent)
    } else if response.hovered() {
        color(theme.palette.text_primary)
    } else {
        color(theme.palette.text_secondary)
    };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, glyph, font, color);
    response.on_hover_text(tooltip)
}

fn chip(ui: &mut Ui, text: &str, theme: &Theme) {
    Frame::new()
        .fill(color(theme.palette.panel_border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(legend_font(theme))
                    .color(color(theme.palette.text_secondary)),
            );
        });
}

/// 中英双语名的主次规则：当前语言非空者为主名，另一种语言非空且不同者作副名。
fn localized_names<'a>(
    name_zh: &'a str,
    name_en: &'a str,
    language: Language,
) -> (&'a str, &'a str) {
    let primary = match language {
        Language::Zh if !name_zh.is_empty() => name_zh,
        _ if !name_en.is_empty() => name_en,
        _ => name_zh,
    };
    let secondary = match language {
        Language::Zh if name_en != name_zh => name_en,
        Language::En if name_zh != name_en => name_zh,
        _ => "",
    };
    (primary, secondary)
}

fn primary_name(cell: &HeatCell, language: Language) -> &str {
    localized_names(&cell.name_zh, &cell.name_en, language).0
}

fn secondary_name(cell: &HeatCell, language: Language) -> &str {
    localized_names(&cell.name_zh, &cell.name_en, language).1
}

fn format_window(labels: &Labels, window: &Window) -> String {
    let start = window.start_utc.format("%m-%d %H:%M").to_string();
    let end = window.end_utc.format("%m-%d %H:%M").to_string();
    fill(&labels.time.range, &[("start", &start), ("end", &end)])
}

/// 新鲜度徽标：小圆角底衬 + 文案；顶栏与浮窗共用同一组颜色语义。
fn freshness_badge(
    ui: &mut Ui,
    freshness: Freshness,
    theme: &Theme,
    labels: &Labels,
) -> egui::Response {
    let (text, tone) = match freshness {
        Freshness::Fresh => (&labels.freshness.fresh, color(theme.palette.text_muted)),
        Freshness::Stale => (&labels.freshness.stale, color(theme.palette.heat_high)),
    };
    Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            tone.r(),
            tone.g(),
            tone.b(),
            40,
        ))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(legend_font(theme)).color(tone));
        })
        .response
}

/// 托盘菜单文案：只覆盖「显示/隐藏、置顶、点击穿透、退出」四项。
fn build_tray_labels(labels: &Labels) -> TrayLabels {
    TrayLabels {
        tooltip: labels.tray.tooltip.clone(),
        show: labels.tray.show.clone(),
        hide: labels.tray.hide.clone(),
        always_on_top: labels.tray.always_on_top.clone(),
        click_through: labels.tray.click_through.clone(),
        exit: labels.tray.exit.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source;
    use chrono::{Duration as ChronoDuration, TimeZone};

    #[test]
    fn freshness_marks_old_windows_and_failed_live_updates_as_stale() {
        let end = Utc
            .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("时刻合法");
        let window = Window::ending_at(end, pinfall_types::Granularity::Day).expect("日窗口");

        // 窗口刚结束：新鲜。
        assert_eq!(
            freshness(end + ChronoDuration::hours(2), &window, false),
            Freshness::Fresh
        );
        // 超过 STALE_AFTER_HOURS：陈旧。
        assert_eq!(
            freshness(
                end + ChronoDuration::hours(STALE_AFTER_HOURS + 1),
                &window,
                false
            ),
            Freshness::Stale
        );
        // 实时更新失败时一律标陈旧，即使窗口还很新。
        assert_eq!(
            freshness(end + ChronoDuration::hours(1), &window, true),
            Freshness::Stale
        );
    }

    #[test]
    fn as_of_end_states_the_window_end_only() {
        let i18n = I18n::embedded(Language::Zh).expect("文案");
        let field = source::sample_field().expect("样例");
        let text = as_of_end_text(i18n.labels(), &field.window);
        assert!(text.contains("数据截至"), "{text}");
        assert!(text.contains("12-11 00:00 UTC"), "{text}");
        assert!(!text.contains('{'), "模板占位必须全部替换：{text}");
        // 顶栏只报窗口结束，不再把「覆盖未知」之类的摘要混进来。
        assert!(!text.contains("覆盖"), "{text}");
    }

    #[test]
    fn source_note_states_source_and_generation_time() {
        let i18n = I18n::embedded(Language::Zh).expect("文案");
        let at = DateTime::parse_from_rfc3339("2026-12-11T13:00:00Z")
            .expect("时间")
            .with_timezone(&Utc);
        let text = source_note_text(i18n.labels(), at, "live.sqlite");
        assert!(text.contains("live.sqlite"), "{text}");
        assert!(text.contains("2026-12-11 13:00 UTC"), "{text}");
        assert!(!text.contains('{'), "模板占位必须全部替换：{text}");
    }

    #[test]
    fn float_counts_use_sources_and_reports_wording() {
        let zh = I18n::embedded(Language::Zh).expect("文案");
        let text = fill(
            &zh.labels().float.counts,
            &[("sources", "22"), ("docs", "96")],
        );
        assert_eq!(text, "22 源 · 96 篇");
        assert_eq!(
            zh.labels().stats.empty_window,
            "本窗口无信号",
            "浮窗无数据时的文案"
        );
        assert_eq!(zh.labels().freshness.stale, "陈旧");
    }

    #[test]
    fn overflow_menu_labels_are_all_present() {
        for language in [Language::Zh, Language::En] {
            let i18n = I18n::embedded(language).expect("文案");
            let labels = i18n.labels();
            for text in [
                &labels.menu.more,
                &labels.menu.language,
                &labels.menu.click_through,
                &labels.float.toggle,
                &labels.float.close,
            ] {
                assert!(!text.is_empty(), "{language:?} 菜单文案不可为空");
            }
            for item in [Language::Zh, Language::En] {
                assert!(!labels.language_name(item).is_empty());
            }
        }
    }

    /// 离屏渲染顶栏，断言真实控件在窄窗下不会画到窗口之外。
    ///
    /// 之前的缺陷正是「内容宽度 > 分配宽度」，纯宽度函数测不出来，
    /// 只能用 egui 实际布局后的占用矩形来判定。
    #[test]
    fn top_bar_renders_inside_narrow_width() {
        let theme = Theme::embedded().expect("主题资源");
        let sample = source::sample_field().expect("内嵌样例");

        for language in [Language::En, Language::Zh] {
            let i18n = I18n::embedded(language).expect("文案资源");
            let labels = i18n.labels();
            for width in [760.0_f32, 900.0, 1084.0, 1440.0] {
                let ctx = egui::Context::default();
                // 生产默认是中文；没有中文字体时跳过中文用例，避免用豆腐块宽度充当证据。
                if language == Language::Zh && !crate::fonts::install(&ctx) {
                    continue;
                }
                let mut painted = egui::Rect::NOTHING;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 600.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        // 与生产代码同一层结构：顶栏放在 top panel 里，只让宽度随窗口变化。
                        Panel::top("pinfall_top_bar")
                            .frame(
                                Frame::new()
                                    .fill(Color32::TRANSPARENT)
                                    .inner_margin(Margin::symmetric(OUTER_MARGIN, 14)),
                            )
                            .show(ui, |ui| {
                                let bar = TopBarContext {
                                    theme: &theme,
                                    labels,
                                    window: &sample.window,
                                    freshness: Freshness::Fresh,
                                    language,
                                    float_open: false,
                                    float_click_through: false,
                                };
                                let _ = PinfallApp::top_bar_ui(ui, &bar);
                                painted = ui.min_rect();
                            });
                    },
                );
                // 离屏测试没有渲染后端，纹理增量必须显式丢弃。
                output.textures_delta.clear();
                assert!(
                    painted.right() <= width + 1.0,
                    "language={language:?} width={width} 顶栏画到 {:.1} px，超出窗口",
                    painted.right()
                );
            }
        }
    }

    #[test]
    fn top_bar_widths_never_overflow() {
        for width in [760.0, 900.0, 1084.0, 1295.0, 1700.0] {
            let spacing = 8.0;
            let (left, middle, right) = top_bar_widths(width, spacing);
            let total = left + middle + right + spacing * 2.0;
            assert!(
                total <= width + 0.01,
                "width={width} 溢出：left={left} middle={middle} right={right} total={total}"
            );
            assert!(middle > 0.0, "width={width} 中间区没有宽度");
            assert_eq!(right, 72.0, "width={width} 右侧只剩溢出菜单");
        }
    }

    #[test]
    fn live_placeholder_is_not_marked_as_demo() {
        let prepared = Prepared::placeholder().expect("占位状态");
        assert!(!prepared.demo);
        assert!(prepared.origin.is_none());
        assert!(!prepared.field.cells.is_empty(), "占位窗口必须可加载");
    }

    #[test]
    fn default_source_is_embedded_demo() {
        let loaded = load_source(RunOptions::default(), None).expect("默认数据源");
        assert!(loaded.demo, "默认内嵌数据必须显示样例提示");
        assert!(loaded.origin.is_none(), "演示数据没有外部来源");
        let source = loaded.source;
        let sample = source::sample_field().expect("内嵌样例");
        let windows = source.available_windows().expect("演示窗口");
        assert!(windows.len() > 1);
        assert!(windows.contains(&sample.window));
        assert_eq!(
            latest_window(&windows),
            Some(sample.window.clone()),
            "演示源也必须选中最新日窗口"
        );
        assert_eq!(
            source.load(&sample.window).expect("样例窗口").cells,
            sample.cells
        );
    }

    #[test]
    fn configured_paths_use_file_source() {
        let field = source::sample_field().expect("样例");
        let dir = std::env::temp_dir().join(format!("pinfall-app-source-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join("heatfield.json");
        std::fs::write(&path, serde_json::to_string(&field).expect("序列化样例"))
            .expect("写入临时数据");

        for (options, data_path) in [
            (
                RunOptions {
                    fixture: Some(path.clone()),
                    ..RunOptions::default()
                },
                None,
            ),
            (RunOptions::default(), Some(path.clone())),
        ] {
            let loaded = load_source(options, data_path).expect("文件数据源");
            assert!(!loaded.demo);
            assert_eq!(loaded.origin.as_deref(), Some("heatfield.json"));
            let source = loaded.source;
            assert_eq!(
                source.available_windows().expect("文件窗口"),
                vec![field.window.clone()]
            );
        }

        std::fs::remove_file(&path).expect("清理临时数据");
        std::fs::remove_dir(&dir).expect("清理临时目录");
    }

    #[test]
    fn close_without_tray_is_not_cancelled() {
        assert!(!should_hide_on_close(false, false));
        assert!(!should_hide_on_close(false, true));
        assert!(should_hide_on_close(true, false));
        assert!(!should_hide_on_close(true, true));
    }

    #[test]
    fn tray_labels_cover_the_four_menu_items() {
        for language in [Language::Zh, Language::En] {
            let i18n = I18n::embedded(language).expect("文案");
            let labels = build_tray_labels(i18n.labels());
            for text in [
                &labels.tooltip,
                &labels.show,
                &labels.hide,
                &labels.always_on_top,
                &labels.click_through,
                &labels.exit,
            ] {
                assert!(!text.is_empty(), "{language:?} 托盘文案不可为空");
            }
        }
    }

    #[test]
    fn window_title_range_is_localized() {
        let i18n = I18n::embedded(Language::En).expect("文案");
        let field = source::sample_field().expect("样例");
        let text = format_window(i18n.labels(), &field.window);
        assert!(text.contains("UTC"));
        assert!(text.contains("→"));
    }

    #[test]
    fn name_fallbacks_are_defined() {
        let field = source::sample_field().expect("样例");
        let cell = &field.cells[0];
        assert!(!primary_name(cell, Language::En).is_empty());
        assert!(!primary_name(cell, Language::Zh).is_empty());
    }

    /// 底图说明在窄窗下必须退回短版（否则会挤成多行并压到图例上），宽窗保留完整口径。
    #[test]
    fn basemap_note_falls_back_to_short_copy_when_narrow() {
        let theme = Theme::embedded().expect("主题资源");
        let i18n = I18n::embedded(Language::En).expect("文案");
        let labels = i18n.labels();

        for (width, expect_full) in [(420.0_f32, false), (1600.0, true)] {
            let ctx = egui::Context::default();
            let mut painted = String::new();
            let mut rows = 0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width, 400.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let galley = note_galley(
                        ui.painter(),
                        &legend_font(&theme),
                        color(theme.palette.text_muted),
                        labels,
                        width,
                    );
                    rows = galley.rows.len();
                    painted = galley.text().to_owned();
                },
            );
            output.textures_delta.clear();

            assert_eq!(
                painted == labels.legend.basemap_note,
                expect_full,
                "width={width} 说明版本选择错误：{painted}"
            );
            assert_eq!(rows, 1, "width={width} 说明必须保持一行");
        }
    }

    #[test]
    fn logical_monitor_points_are_not_scaled_twice() {
        // 1707×960 物理像素、150% 缩放时，egui-winit 已提供约 1138×640 逻辑点。
        let monitor = vec2(1138.0, 640.0);
        let requested = vec2(1280.0, 800.0);
        let fitted = fit_to_monitor(requested, Some(monitor));
        assert!((fitted.x - 1069.72).abs() < 0.01, "fitted={fitted:?}");
        assert!((fitted.y - 601.6).abs() < 0.01, "fitted={fitted:?}");
        assert_eq!(fit_to_monitor(requested, None), requested);

        let startup = vec2(DEFAULT_WINDOW_SIZE[0], DEFAULT_WINDOW_SIZE[1]);
        assert_eq!(
            fit_to_monitor(startup, Some(monitor)),
            clamp_to_monitor(startup, monitor),
            "启动尺寸必须走同一逻辑点路径"
        );
    }

    #[test]
    fn float_position_is_clamped_into_the_work_area() {
        let size = FLOAT_SIZE;
        let work = [0, 0, 1920, 1080];

        // 左上越界：贴住工作区左上角。
        assert_eq!(
            clamp_float_to_work_area(pos2(-400.0, -250.0), size, 1.0, work),
            pos2(0.0, 0.0)
        );
        // 右下越界：贴住右下内边，360×240 浮窗整体仍可见。
        assert_eq!(
            clamp_float_to_work_area(pos2(9000.0, 9000.0), size, 1.0, work),
            pos2(1560.0, 840.0)
        );
        // 完全在内部：位置不变。
        assert_eq!(
            clamp_float_to_work_area(pos2(640.0, 480.0), size, 1.0, work),
            pos2(640.0, 480.0)
        );
        // 150% 缩放：逻辑点与物理像素按比例换算后再夹取。
        assert_eq!(
            clamp_float_to_work_area(pos2(2000.0, 50.0), size, 2.0, [0, 0, 3840, 2160]),
            pos2(1560.0, 50.0)
        );
    }

    #[test]
    fn float_position_pins_top_left_when_work_area_is_smaller() {
        let clamped =
            clamp_float_to_work_area(pos2(120.0, 120.0), FLOAT_SIZE, 1.0, [10, 20, 100, 60]);
        assert_eq!(clamped, pos2(10.0, 20.0), "工作区过小时只贴左上角");
    }

    #[test]
    fn float_position_without_any_reference_is_none() {
        // 既没有保存位置也没有主窗外框时不猜位置，交给系统默认放置。
        assert_eq!(initial_float_position(None, None, 1.0), None);
    }

    #[test]
    fn float_size_is_the_minimal_watch_surface() {
        assert_eq!(FLOAT_SIZE, [360.0, 240.0]);
    }
}
