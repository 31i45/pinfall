//! Pinfall 应用外壳：单一观看窗口的地图主窗、悬停浮现、检查器、托盘联动与桌面浮窗。
//!
//! 产品面只观看一个窗口（最新日窗口），不提供回放、对比、历史曲线与导出入口；
//! 这些能力保留在 CLI 与 `pinfall-store`/`pinfall-export`。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use eframe::egui::{
    self, Align, Align2, CentralPanel, Color32, CornerRadius, Frame, Layout, Margin, Panel, Pos2,
    RichText, Sense, Stroke, StrokeKind, Ui, ViewportBuilder, ViewportCommand, WindowLevel, pos2,
    vec2,
};
use pinfall_platform::instance::WINDOW_TITLE;
use pinfall_platform::{
    Capability, DesktopCapabilities, Instance, Tray, TrayCommand, TrayLabels, UnavailableReason,
    WindowEffects, acquire_instance, open_file, reduced_motion,
};
use pinfall_render::{
    BaseLayer, Camera, CameraController, DotPitch, HeatScene, Motion, PickConfig, PickHit,
    PickTarget, Rgba8, SceneFrame, Theme, Viewport, pick_with_config, sample_step,
};
use pinfall_types::{HeatCell, HeatField, HeatFieldSource, PlaceId, Window};

use crate::error::AppError;
use crate::freshness::{self, Freshness, FreshnessState};
use crate::grid_asset::{self, LoadedGrid};
use crate::i18n::{I18n, Labels, Language, fill};
use crate::live_boot::{LiveBoot, LiveFailure};
use crate::map_gpu::MapSurface;
use crate::refresh::{RefreshScheduler, Trigger};
use crate::settings::{LanguageSetting, MotionChoice, Settings};
use crate::source::{DemoSource, FileSource, StoreSource};
use crate::source_status::{self, SourceHealth};
use crate::windows::select_window;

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
/// 浮窗缩略图的不透明度（约 55%）。
const FLOAT_THUMBNAIL_ALPHA: u8 = 140;
/// 设置写盘的防抖间隔：改动先攒着，停手 600ms 才落盘。
const SETTINGS_DEBOUNCE: Duration = Duration::from_millis(600);
/// 刷新在途时的轮询间隔：只用来刷新「已用时间」，不驱动任何状态机。
const REFRESH_POLL: Duration = Duration::from_millis(200);
/// 相机写入设置的浮点容差，避免像素级抖动反复标脏。
const CAMERA_EPSILON_DEG: f32 = 0.01;
const CAMERA_EPSILON_ZOOM: f32 = 0.0001;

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
    /// 用 `--internal-cli` 重新执行自身采集当前日窗口，再打开本地库。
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
///
/// 实时模式分两种启动：本地库已有快照时先加载出图，再让后台采集刷新（启动等的是磁盘
/// 而不是网络）；库里没有可用快照时才退到加载层。两种情况下采集子进程都在启动时立刻
/// 开始，区别只是界面先显示地图还是先显示进度。
pub fn run(options: RunOptions) -> Result<(), Box<dyn std::error::Error>> {
    // 单实例必须在加载数据、启动采集子进程和建窗之前判定：第二个实例不建窗、不采集，
    // 只负责把已有主窗还原到前台，然后以成功码退出。
    //
    // 取舍：即使第二个实例带的是**不同的 `--db`**，也先激活已有实例并退出，不会另开
    // 一个窗口去看第二个库。常驻应用同时只能有一份状态写盘，静默开第二个实例会带来
    // 两份托盘图标与两条采集进程；换库请用主窗溢出菜单的「选择本地库」。
    let instance = acquire_instance(WINDOW_TITLE);
    if let Some(warning) = instance.warning() {
        tracing::warn!(%warning, "单实例互斥量不可用，按主实例继续启动");
    }
    if matches!(&instance, Instance::Secondary) {
        tracing::info!("已有 Pinfall 实例，已请求激活主窗并退出");
        return Ok(());
    }

    let live_db = if options.live {
        Some(
            options
                .live_db
                .clone()
                .or_else(|| options.db.clone())
                .unwrap_or_else(crate::live_boot::default_live_db_path),
        )
    } else {
        None
    };
    let (prepared, live_boot) = match &live_db {
        Some(db) => {
            let prepared = match Prepared::load(RunOptions {
                db: Some(db.clone()),
                ..RunOptions::default()
            }) {
                Ok(prepared) => prepared,
                Err(error) => {
                    tracing::info!(%error, "本地库暂不可用，先显示加载层");
                    Prepared::placeholder()?
                }
            };
            (prepared, Some(LiveBoot::spawn(db.clone())))
        }
        None => (Prepared::load(options)?, None),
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
            let app = PinfallApp::new(cc, prepared, live_boot, live_db)?;
            Ok(Box::new(app) as Box<dyn eframe::App>)
        }),
    )?;
    Ok(())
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
    /// 该窗口最后一次成功写入快照的时刻；`None` 表示只能退回窗口结束时刻。
    stored_at: Option<DateTime<Utc>>,
    capabilities: DesktopCapabilities,
    demo: bool,
    origin: Option<String>,
    /// 占位状态（没有可用快照）为假；真实快照或演示数据为真。
    has_data: bool,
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
        prepared.stored_at = None;
        prepared.has_data = false;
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
        let LoadedSource {
            source,
            demo,
            origin,
            store,
        } = loaded;
        let source_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();

        let grid = grid_asset::load()?;
        tracing::debug!(source = ?grid.source, "grid asset loaded");
        let grid_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();
        let windows = source.available_windows()?;
        let window = select_window(Some(settings.window.granularity), &windows)
            .ok_or(AppError::NoWindows)?;
        let windows_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();
        let field = source.load(&window)?;
        let stored_at = match &store {
            Some(store) => store.stored_at(&window).unwrap_or_else(|error| {
                // 读不到写入时刻时必须显式记录：界面会退回「数据截至」，但不能假装读过。
                tracing::warn!(%error, "snapshot stored_at unavailable");
                None
            }),
            None => None,
        };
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
            stored_at,
            capabilities,
            demo,
            origin,
            has_data: true,
        })
    }
}

/// 启动时选定的数据源：实现、是否为演示数据、界面标注的来源名。
///
/// `store` 只在本地库来源时存在：`stored_at` 不是 [`HeatFieldSource`] 契约的一部分，
/// 这里保留具体实现，避免为桌面端的新鲜度在契约层加方法。
struct LoadedSource {
    source: Arc<dyn HeatFieldSource>,
    demo: bool,
    origin: Option<String>,
    store: Option<StoreSource>,
}

fn load_source(options: RunOptions, data_path: Option<PathBuf>) -> Result<LoadedSource, AppError> {
    if let Some(source) = options.source {
        return Ok(LoadedSource {
            source,
            demo: options.demo,
            origin: None,
            store: None,
        });
    }
    if options.demo {
        return Ok(LoadedSource {
            source: Arc::new(DemoSource::new()?),
            demo: true,
            origin: None,
            store: None,
        });
    }
    let explicit = options.db.or(options.fixture).or(data_path);
    match explicit {
        Some(path) => open_data_source(&path),
        None => Ok(LoadedSource {
            source: Arc::new(DemoSource::new()?),
            demo: true,
            origin: None,
            store: None,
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
            store: None,
        }),
        Some("sqlite") | Some("sqlite3") | Some("db") => {
            let store = StoreSource::open(path)?;
            Ok(LoadedSource {
                source: Arc::new(store.clone()),
                demo: false,
                origin: Some(origin),
                store: Some(store),
            })
        }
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

/// 关闭请求是否该被托盘拦截成「隐藏」。
///
/// 三条规则：没有托盘时关闭即退出；`allow_exit`（菜单/托盘退出）时不拦截；
/// 已经隐藏时不再拦截——否则隐藏状态会永远关不掉。
fn should_hide_on_close(has_tray: bool, allow_exit: bool, visible: bool) -> bool {
    has_tray && !allow_exit && visible
}

/// 关闭被托盘拦截成「隐藏」时是否需要给出一次性提示。
fn should_show_tray_hint(
    has_tray: bool,
    already_shown: bool,
    allow_exit: bool,
    visible: bool,
) -> bool {
    should_hide_on_close(has_tray, allow_exit, visible) && !already_shown
}

/// 徽标颜色：新鲜用静默灰、陈旧/过期用热度高色、演示数据用强调色。
fn freshness_tone(theme: &Theme, freshness: Freshness) -> Color32 {
    match freshness {
        Freshness::Fresh => color(theme.palette.text_muted),
        Freshness::Stale | Freshness::Expired => color(theme.palette.heat_high),
        Freshness::Demo => color(theme.palette.accent),
    }
}

/// 真实数据的来源与生成时间标注：用户必须能直接判断这份数据从哪来、何时生成。
fn source_note_text(labels: &Labels, generated_at: DateTime<Utc>, origin: &str) -> String {
    let time = generated_at.format("%Y-%m-%d %H:%M UTC").to_string();
    fill(
        &labels.stats.source_note,
        &[("time", &time), ("origin", origin)],
    )
}

/// 采集结果 → 用户可见的失败原因；成功返回 `None`。
///
/// 取消、超时、线程中断都有各自的固定文案，只有真正的失败才透出子进程细节。
fn failure_detail(result: &Result<(), LiveFailure>, labels: &Labels) -> Option<String> {
    match result {
        Ok(()) => None,
        Err(LiveFailure::Cancelled) => Some(labels.status.refresh_cancelled.clone()),
        Err(LiveFailure::Timeout) => Some(labels.status.live_timeout.clone()),
        Err(LiveFailure::Interrupted) => Some(labels.status.live_interrupted.clone()),
        Err(LiveFailure::Failed(detail)) => Some(detail.clone()),
    }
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
    /// 切换动效策略。
    SetMotion(MotionChoice),
    /// 选择本地库并接管。
    OpenLibrary,
    /// 重建托盘图标。
    RetryTray,
    Select(Option<PlaceId>),
    DismissNotice,
    /// 溢出菜单里的「立即刷新」。
    RefreshNow,
    /// 刷新失败提示条上的「重试」。
    RetryRefresh,
    /// 取消在途采集。
    CancelRefresh,
    /// 溢出菜单里的「退出 Pinfall」。
    Exit,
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
    /// 当前窗口最后一次成功写入快照的时刻；没有时为 `None`，界面改口写「数据截至」。
    stored_at: Option<DateTime<Utc>>,
    /// 当前是否有可观看的数据；占位状态（加载层）为假。
    has_data: bool,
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
    /// 启动时待恢复的相机视角，在拿到真实视口后的第一帧应用一次。
    camera_restore: Option<(f32, f32, f32)>,
    surface: MapSurface,
    selected: Option<PlaceId>,
    settings: Settings,
    settings_path: Option<PathBuf>,
    /// 设置改动待落盘；`Some` 表示从该时刻起算的防抖计时。
    settings_dirty_since: Option<Instant>,
    /// 最近一次设置写盘失败的原因；成功写盘后清空，界面据此显示持久标记。
    settings_error: Option<String>,
    effects_requested: WindowEffects,
    effects: WindowEffects,
    tray: Option<Tray>,
    /// 托盘最近一次创建失败的原因；`Some` 时顶栏常驻一个警告标记，直到重建成功。
    tray_error: Option<String>,
    /// 本轮是否减少动画（系统偏好与用户策略合成后的结果）。
    reduced_motion: bool,
    visible: bool,
    allow_exit: bool,
    float_open: bool,
    /// 浮窗是否点击穿透；默认关闭，保证双击能回到主窗。
    float_click_through: bool,
    /// 浮窗左上角的最近已知逻辑点坐标；用于关闭保存与下次打开恢复。
    float_position: Option<Pos2>,
    /// 下一次绘制浮窗时是否用 `float_position` 设定窗口位置；只在刚打开时为真。
    float_position_pending: bool,
    main_outer: Option<egui::Rect>,
    notice: Option<String>,
    demo: bool,
    origin: Option<String>,
    /// 首次启动的采集；`Some` 且没有数据时界面只显示加载层。
    live_loading: Option<LiveBoot>,
    /// 加载层开始计时的时刻，用于「已用 X 秒」。
    live_started: Instant,
    /// 实时库路径；刷新与重试始终写同一个库。
    live_db: Option<PathBuf>,
    /// CLI 为当前快照写出的逐源状态（`<db>.sources.json`）。
    ///
    /// 桌面壳不解析子进程 stdout；文件缺失、损坏或对不上快照时保持 `None`，
    /// 界面显示「未知」而不是猜一个数字。
    source_report: Option<pinfall_cli::source_report::SourceReport>,
    /// 没有可用数据时的显式错误（加载层）。
    live_error: Option<String>,
    /// 刷新调度状态机；只有实时模式才有。
    scheduler: Option<RefreshScheduler>,
    /// 在途的后台刷新；与加载层互斥。
    refresh: Option<RefreshRun>,
    fitted_to_screen: bool,
}

/// 一次在途的后台刷新。
struct RefreshRun {
    boot: LiveBoot,
    trigger: Trigger,
    started: Instant,
}

/// 顶栏上下文：把顶栏布局与 `PinfallApp` 解耦，离屏 egui 可直接渲染并断言不溢出。
struct TopBarContext<'a> {
    theme: &'a Theme,
    labels: &'a Labels,
    window: &'a Window,
    freshness: FreshnessState,
    language: Language,
    float_open: bool,
    float_click_through: bool,
    /// 是否提供「立即刷新」。
    can_refresh: bool,
    /// 托盘是否真的建起来了；没有时菜单给出重建入口。
    has_tray: bool,
    /// 当前动效策略（菜单勾选状态）。
    motion: MotionChoice,
    /// 设置写盘失败时的持久标记文案（已填充原因），`None` 表示没有未保存状态。
    settings_unsaved: Option<String>,
    /// 托盘不可用的持久标记文案（已填充原因），`None` 表示托盘正常。
    tray_problem: Option<String>,
    /// 来源健康度：`Hidden` 表示不显示（演示数据/无报告/报告与快照不匹配）。
    source_health: SourceHealth,
}

impl PinfallApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        prepared: Prepared,
        live_boot: Option<LiveBoot>,
        live_db: Option<PathBuf>,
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
        // 托盘能力以**真实创建结果**为准：探测阶段只能报「未探测」，这里回填。
        let mut capabilities = prepared.capabilities;
        let (tray, tray_error) = match create_tray(
            &cc.egui_ctx,
            &prepared.theme,
            labels,
            WindowEffects::default(),
        ) {
            Ok(tray) => {
                capabilities.tray = Capability::Supported;
                (Some(tray), None)
            }
            Err(detail) => {
                capabilities.tray = Capability::Unavailable(UnavailableReason::TrayCreationFailed);
                let message = fill(&labels.status.tray_unavailable, &[("detail", &detail)]);
                notices.push(message.clone());
                (None, Some(message))
            }
        };
        let system_reduced = reduced_motion();
        let reduced = prepared.settings.motion.reduced.effective(system_reduced);
        tracing::info!(
            reduced,
            system_reduced,
            choice = ?prepared.settings.motion.reduced,
            "motion policy resolved"
        );

        let now = Instant::now();
        let mut camera = CameraController::new(Camera::new(
            Viewport::new(1.0, 1.0, 1.0).expect("占位视口合法"),
        ));
        // 减少动画时拖拽不起惯性：松手即停，避免长距离滑动。
        camera.set_inertia_enabled(!reduced);
        // 相机中心会被视口夹取，而首帧之前只有占位视口；恢复动作留到拿到真实视口后。
        let saved_camera = prepared.settings.camera;
        let camera_restore = Some((saved_camera.lat, saved_camera.lon, saved_camera.zoom));
        if let Err(error) = camera.camera_mut().set_zoom(saved_camera.zoom) {
            tracing::warn!(%error, "设置里的缩放倍率无效，改用默认值");
        }
        let float_position = prepared.settings.float.position.map(|[x, y]| pos2(x, y));
        let float_open = prepared.settings.float.open;
        let float_click_through = prepared.settings.float.passthrough;
        let effects_requested = WindowEffects {
            always_on_top: prepared.settings.effects.always_on_top,
            click_through: prepared.settings.effects.click_through,
        };
        let has_data = prepared.has_data;

        // 有数据时启动采集就是「后台刷新」，先出图；没有数据才进加载层。
        let mut scheduler = None;
        let mut refresh = None;
        let mut live_loading = None;
        // 只认与当前快照对得上的旁车文件：旧库、演示数据、首次启动都可能没有。
        let source_report = live_db
            .as_deref()
            .and_then(pinfall_cli::source_report::SourceReport::load);
        if let Some(boot) = live_boot {
            scheduler = Some(RefreshScheduler::new(Utc::now()));
            if has_data {
                refresh = Some(RefreshRun {
                    boot,
                    trigger: Trigger::Startup,
                    started: now,
                });
            } else {
                live_loading = Some(boot);
            }
        }

        Ok(Self {
            theme: prepared.theme,
            i18n,
            cjk_installed,
            source: prepared.source,
            grid: prepared.grid,
            capabilities,
            field: prepared.field,
            stored_at: prepared.stored_at,
            has_data,
            field_generation: 1,
            clock: now,
            last_frame: now,
            heat_scene: None,
            scene_generation: 0,
            scene_level: 0,
            base_layer: None,
            camera,
            camera_restore,
            surface,
            selected: None,
            settings: prepared.settings,
            settings_path: prepared.settings_path,
            settings_dirty_since: None,
            settings_error: None,
            effects_requested,
            effects: WindowEffects::default(),
            tray,
            tray_error,
            reduced_motion: reduced,
            visible: true,
            allow_exit: false,
            float_open,
            float_click_through,
            float_position,
            // 恢复出来的浮窗要在第一帧重新下发一次位置。
            float_position_pending: float_open,
            main_outer: None,
            notice: (!notices.is_empty()).then(|| notices.join(" · ")),
            demo: prepared.demo,
            origin: prepared.origin,
            live_loading,
            live_started: now,
            live_db,
            source_report,
            live_error: None,
            scheduler,
            refresh,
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

    /// 当前数据的新鲜度：`stored_at` 优先，缺失时退回窗口结束（见 [`freshness`]）。
    fn freshness_state(&self) -> FreshnessState {
        freshness::classify(Utc::now(), &self.field.window, self.stored_at, self.demo)
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.poll_live_boot(ctx);
        self.poll_refresh(ctx);
        self.maybe_start_refresh();
        self.sync_camera_setting();
        self.flush_settings_if_due(now);
        self.schedule_wakeups(ctx);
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

    /// 没有用户操作时也要按计划醒来：设置防抖写盘与下一次定时刷新。
    ///
    /// egui 只在有事件时重绘，不主动安排唤醒的话 60 分钟周期永远不会触发。
    fn schedule_wakeups(&self, ctx: &egui::Context) {
        if self.settings_dirty_since.is_some() {
            ctx.request_repaint_after(SETTINGS_DEBOUNCE);
        }
        if !self.has_data || self.refresh.is_some() || self.live_loading.is_some() {
            return;
        }
        let Some(due) = self.scheduler.as_ref().and_then(|s| s.next_due()) else {
            return;
        };
        // 最长一分钟唤醒一次：既不会错过到点，也不会让定时器精度成为负担。
        let wait_ms = (due - Utc::now()).num_milliseconds().max(0) as u64;
        ctx.request_repaint_after(Duration::from_millis(wait_ms.min(60_000)));
    }

    /// 轮询首次采集；成功后主线程打开库并整体接管真实数据。
    fn poll_live_boot(&mut self, ctx: &egui::Context) {
        let Some(boot) = self.live_loading.take() else {
            return;
        };
        match boot.try_result() {
            Some(result) => self.finish_live_boot(result),
            None => {
                self.live_loading = Some(boot);
                // 加载层的阶段文案与已用时间需要持续刷新。
                ctx.request_repaint_after(REFRESH_POLL);
            }
        }
    }

    /// 首次采集结束：无论成功还是失败，都尝试打开同一个本地库。
    ///
    /// 构建失败但库里已有上次成功的数据时，显示上次真实数据并保留失败提示；
    /// 库也不可用时才进入错误层。绝不退回演示数据。
    fn finish_live_boot(&mut self, result: Result<(), LiveFailure>) {
        let now = Utc::now();
        self.record_outcome(&result, now);
        let loaded = self
            .live_db
            .clone()
            .ok_or(AppError::MissingLiveStore)
            .and_then(|db| {
                Prepared::load(RunOptions {
                    db: Some(db),
                    ..RunOptions::default()
                })
            });
        match loaded {
            Ok(prepared) => {
                self.adopt(prepared);
                self.reload_source_report();
            }
            Err(error) => {
                let template = self.labels().status.live_failed.clone();
                let detail =
                    failure_detail(&result, self.labels()).unwrap_or_else(|| error.to_string());
                self.live_error = Some(fill(&template, &[("detail", &detail)]));
            }
        }
    }

    /// 轮询后台刷新；失败时只更新提示条，地图保持上一张。
    fn poll_refresh(&mut self, ctx: &egui::Context) {
        let Some(run) = self.refresh.take() else {
            return;
        };
        match run.boot.try_result() {
            Some(result) => self.finish_refresh(run, result),
            None => {
                self.refresh = Some(run);
                // 「已用 X 秒」与取消按钮需要持续重绘。
                ctx.request_repaint_after(REFRESH_POLL);
            }
        }
    }

    /// 刷新结束：成功则重读本地库并接管，失败保留上一张地图。
    fn finish_refresh(&mut self, run: RefreshRun, result: Result<(), LiveFailure>) {
        let now = Utc::now();
        tracing::info!(
            trigger = ?run.trigger,
            elapsed_s = run.started.elapsed().as_secs(),
            ok = result.is_ok(),
            "refresh finished"
        );
        if result.is_ok() {
            match self.reload_from_store() {
                Ok(()) => self.record_outcome(&Ok(()), now),
                Err(error) => {
                    let failure = LiveFailure::Failed(error.to_string());
                    self.record_outcome(&Err(failure), now);
                }
            }
        } else {
            // 失败不重读快照：屏幕上必须是上一次成功的那一帧。
            self.record_outcome(&result, now);
            if matches!(result, Err(LiveFailure::Cancelled)) {
                self.notice = Some(self.labels().status.refresh_cancelled.clone());
            }
        }
    }

    /// 重读本地库并接管当前观看窗口。
    fn reload_from_store(&mut self) -> Result<(), AppError> {
        let db = self.live_db.clone().ok_or(AppError::MissingLiveStore)?;
        let prepared = Prepared::load(RunOptions {
            db: Some(db),
            ..RunOptions::default()
        })?;
        self.adopt(prepared);
        self.reload_source_report();
        Ok(())
    }

    /// 重新读取逐源状态旁车文件；没有库、文件缺失或损坏时清空。
    ///
    /// 报告与快照是否对得上由 [`source_status::classify`] 判定，这里只负责读。
    fn reload_source_report(&mut self) {
        self.source_report = self
            .live_db
            .as_deref()
            .and_then(pinfall_cli::source_report::SourceReport::load);
    }

    /// 把一次采集结果写进调度状态机；没有调度器（演示/单库模式）时什么也不做。
    fn record_outcome(&mut self, result: &Result<(), LiveFailure>, now: DateTime<Utc>) {
        let detail = failure_detail(result, self.i18n.labels());
        let Some(scheduler) = self.scheduler.as_mut() else {
            return;
        };
        match detail {
            None => scheduler.on_success(now),
            Some(detail) if matches!(result, Err(LiveFailure::Cancelled)) => {
                scheduler.on_cancelled(now);
                tracing::info!(%detail, "refresh cancelled by user");
            }
            Some(detail) => scheduler.on_failure(now, detail),
        }
    }

    /// 定时器到点时启动一次后台刷新。
    fn maybe_start_refresh(&mut self) {
        if !self.has_data || self.refresh.is_some() || self.live_loading.is_some() {
            return;
        }
        let now = Utc::now();
        let Some(trigger) = self
            .scheduler
            .as_mut()
            .and_then(|scheduler| scheduler.tick(now))
        else {
            return;
        };
        self.start_refresh(trigger);
    }

    /// 启动采集子进程；同一时间只允许一个。
    fn start_refresh(&mut self, trigger: Trigger) {
        if self.refresh.is_some() || self.live_loading.is_some() {
            return;
        }
        let Some(db) = self.live_db.clone() else {
            return;
        };
        self.refresh = Some(RefreshRun {
            boot: LiveBoot::spawn(db),
            trigger,
            started: Instant::now(),
        });
    }

    /// 溢出菜单的「立即刷新」：受 30 分钟最短间隔约束。
    fn manual_refresh(&mut self) {
        if self.refresh.is_some() || self.live_loading.is_some() {
            return;
        }
        let now = Utc::now();
        let outcome = match self.scheduler.as_mut() {
            Some(scheduler) => scheduler.manual(now),
            None => return,
        };
        match outcome {
            Ok(trigger) => self.start_refresh(trigger),
            Err(remaining) => {
                let template = self.labels().status.refresh_too_soon.clone();
                let minutes = remaining.num_minutes().max(1).to_string();
                self.notice = Some(fill(&template, &[("n", &minutes)]));
            }
        }
    }

    /// 失败提示条上的「重试」：失败后不受手动间隔约束。
    fn retry_refresh(&mut self) {
        if self.refresh.is_some() || self.live_loading.is_some() {
            return;
        }
        let now = Utc::now();
        if let Some(trigger) = self
            .scheduler
            .as_mut()
            .and_then(|scheduler| scheduler.retry(now))
        {
            self.start_refresh(trigger);
        }
    }

    /// 取消在途刷新：只置取消位，结果仍由 [`Self::poll_refresh`] 统一处理。
    fn cancel_refresh(&mut self) {
        if let Some(run) = &self.refresh {
            run.boot.cancel();
        }
        if let Some(boot) = &self.live_loading {
            boot.cancel();
        }
    }

    /// 用给定数据整体替换当前状态，并清掉依赖旧数据的场景缓存。
    ///
    /// 相机不被重置；选中的地点在新数据里仍存在时保留，否则清除。
    fn adopt(&mut self, prepared: Prepared) {
        let keep = self
            .selected
            .clone()
            .filter(|place| prepared.field.cell(place).is_some());
        self.source = prepared.source;
        self.field = prepared.field;
        self.stored_at = prepared.stored_at;
        self.demo = prepared.demo;
        self.origin = prepared.origin;
        self.has_data = prepared.has_data;
        self.selected = keep;
        self.heat_scene = None;
        self.scene_generation = 0;
        self.base_layer = None;
        self.field_generation = self.field_generation.saturating_add(1);
        self.live_error = None;
        self.sync_window_setting();
    }

    /// 记住当前观看窗口的粒度与结束时刻；变化才标脏。
    fn sync_window_setting(&mut self) {
        let window = &self.field.window;
        if self.settings.window.granularity != window.granularity
            || self.settings.window.end_utc != Some(window.end_utc)
        {
            self.settings.window.granularity = window.granularity;
            self.settings.window.end_utc = Some(window.end_utc);
            self.mark_settings_dirty();
        }
    }

    /// 相机视角变化时写入设置；像素级抖动由容差吸收。
    ///
    /// 待恢复的视角还没应用时不写回，否则会用占位视口夹出来的中心覆盖真实设置。
    fn sync_camera_setting(&mut self) {
        if self.camera_restore.is_some() {
            return;
        }
        let (lat, lon) = self.camera.camera().center_latlon();
        let zoom = self.camera.camera().zoom();
        let saved = &mut self.settings.camera;
        let changed = (saved.lat - lat).abs() > CAMERA_EPSILON_DEG
            || (saved.lon - lon).abs() > CAMERA_EPSILON_DEG
            || (saved.zoom - zoom).abs() > CAMERA_EPSILON_ZOOM;
        if changed {
            saved.lat = lat;
            saved.lon = lon;
            saved.zoom = zoom;
            self.mark_settings_dirty();
        }
    }

    /// 标记设置待落盘：只置位，由 600ms 防抖统一写盘。
    fn mark_settings_dirty(&mut self) {
        self.settings_dirty_since = Some(Instant::now());
    }

    /// 立即写盘；失败变成持久可见状态，而不是闪一次提示。
    fn flush_settings(&mut self) {
        self.settings_dirty_since = None;
        let Some(path) = self.settings_path.clone() else {
            return;
        };
        match self.settings.save(&path) {
            Ok(()) => self.settings_error = None,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "设置写盘失败");
                self.settings_error = Some(error.to_string());
            }
        }
    }

    /// 防抖到点才写盘；写失败也停止重试，避免每 600ms 打一次盘。
    fn flush_settings_if_due(&mut self, now: Instant) {
        let Some(since) = self.settings_dirty_since else {
            return;
        };
        if now.saturating_duration_since(since) >= SETTINGS_DEBOUNCE {
            self.flush_settings();
        }
    }

    /// 首次采集失败后的重试。
    fn retry_live(&mut self) {
        if self.live_loading.is_some() {
            return;
        }
        let Some(db) = self.live_db.clone() else {
            return;
        };
        self.live_error = None;
        self.live_started = Instant::now();
        self.live_loading = Some(LiveBoot::spawn(db));
    }

    /// 加载层里的「先用演示数据看看」：明确标注 demo，不自动切换。
    fn use_demo(&mut self) {
        self.cancel_refresh();
        self.refresh = None;
        self.live_loading = None;
        self.scheduler = None;
        self.live_error = None;
        match Prepared::load(RunOptions {
            demo: true,
            ..RunOptions::default()
        }) {
            Ok(prepared) => {
                self.adopt(prepared);
                // 演示数据没有采集过程：清掉上一次实时采集留下的状态，避免显示别人的 N/M。
                self.source_report = None;
            }
            Err(error) => {
                let template = self.labels().status.live_failed.clone();
                let detail = error.to_string();
                self.live_error = Some(fill(&template, &[("detail", &detail)]));
            }
        }
    }

    /// 实时模式的加载/错误层；占位地图被完全不透明的画布覆盖。
    ///
    /// 不做骨架帧：要么是纯文字进度（阶段、已用时间、取消），要么是显式错误与下一步。
    fn live_overlay(&mut self, ui: &mut Ui) {
        let labels = self.labels().clone();
        let mut retry = false;
        let mut exit = false;
        let mut demo = false;
        let mut cancel = false;
        let mut open_library = false;
        let elapsed = self.live_started.elapsed().as_secs();
        let first_run = !self.settings.first_run_done;
        CentralPanel::default()
            .frame(Frame::new().fill(color(self.theme.palette.canvas)))
            .show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.vertical_centered(|ui| {
                        if self.live_loading.is_some() {
                            ui.spinner();
                            ui.heading(&labels.status.live_loading);
                            ui.label(&labels.status.live_phase);
                            ui.label(fill(
                                &labels.status.live_elapsed,
                                &[("n", &elapsed.to_string())],
                            ));
                            if first_run {
                                ui.add_space(8.0);
                                ui.label(&labels.status.first_run_note);
                            }
                            ui.add_space(8.0);
                            if ui.button(&labels.status.live_cancel).clicked() {
                                cancel = true;
                            }
                        } else if let Some(error) = &self.live_error {
                            ui.heading(&labels.status.live_failed_title);
                            ui.label(error);
                            ui.add_space(8.0);
                            if ui.button(&labels.status.live_retry).clicked() {
                                retry = true;
                            }
                            // 演示数据必须由用户显式选择，失败时不自动切换。
                            if ui.button(&labels.status.live_demo).clicked() {
                                demo = true;
                            }
                            // 采集失败但用户本地已有库时，直接选库比等网络更靠谱。
                            if ui.button(&labels.menu.open_library).clicked() {
                                open_library = true;
                            }
                            if ui.button(&labels.status.live_exit).clicked() {
                                exit = true;
                            }
                        }
                    });
                });
            });
        if first_run {
            // 首跑说明只出现一次，只要展示过就落盘。
            self.settings.first_run_done = true;
            self.mark_settings_dirty();
        }
        if cancel {
            self.cancel_live();
        }
        if retry {
            self.retry_live();
        }
        if demo {
            self.use_demo();
        }
        if open_library {
            self.open_library();
        }
        if exit {
            self.allow_exit = true;
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// 取消首次采集：只置取消位，结果由轮询统一收尾。
    fn cancel_live(&mut self) {
        if let Some(boot) = &self.live_loading {
            boot.cancel();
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

    /// 关闭请求：托盘可用时隐藏到托盘（首次提示一次），否则真正退出。
    ///
    /// 退出前一定会 flush 设置并结束在途采集，避免留下孤儿进程和丢失的改动。
    fn handle_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        self.flush_settings();
        if should_hide_on_close(self.tray.is_some(), self.allow_exit, self.visible) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.visible = false;
            if let Some(tray) = &self.tray {
                tray.set_visible_state(false, &self.tray_labels());
            }
            if should_show_tray_hint(
                self.tray.is_some(),
                self.settings.tray_hint_shown,
                self.allow_exit,
                true,
            ) {
                self.settings.tray_hint_shown = true;
                self.mark_settings_dirty();
                self.notice = Some(self.labels().status.tray_hint.clone());
            }
        } else {
            // 真正退出（含已隐藏时的关闭请求）：结束在途采集，不留孤儿进程。
            self.cancel_refresh();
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
                self.settings.effects.always_on_top = self.effects_requested.always_on_top;
                self.mark_settings_dirty();
                self.apply_effects(ctx);
            }
            TrayCommand::ToggleClickThrough => {
                self.effects_requested.click_through = !self.effects_requested.click_through;
                self.settings.effects.click_through = self.effects_requested.click_through;
                self.mark_settings_dirty();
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
        self.mark_settings_dirty();
        ctx.send_viewport_cmd(ViewportCommand::Title(self.labels().app.title.clone()));
        if let Some(tray) = &self.tray {
            tray.set_labels(&self.tray_labels());
        }
    }

    /// 打开或关闭浮窗；打开时重新下发一次初始位置。
    fn set_float_open(&mut self, open: bool) {
        if self.float_open == open {
            return;
        }
        self.float_open = open;
        self.settings.float.open = open;
        if open {
            self.float_position_pending = true;
        }
        self.mark_settings_dirty();
    }

    /// 切换浮窗点击穿透；默认关闭，保证双击能回到主窗。
    fn toggle_float_click_through(&mut self) {
        self.float_click_through = !self.float_click_through;
        self.settings.float.passthrough = self.float_click_through;
        self.mark_settings_dirty();
    }

    /// 切换动效策略：立即重算 effective 结果并重建场景，同时同步相机惯性。
    ///
    /// 不重算就不会生效——`HeatScene` 在构建时固化 `Motion`，光改设置只会在下次换窗口
    /// 时生效，属于「UI 宣称了一个没发生的状态」。
    fn set_motion(&mut self, ctx: &egui::Context, choice: MotionChoice) {
        if self.settings.motion.reduced == choice {
            return;
        }
        self.settings.motion.reduced = choice;
        self.mark_settings_dirty();
        let reduced = choice.effective(reduced_motion());
        self.reduced_motion = reduced;
        self.camera.set_inertia_enabled(!reduced);
        // 强制重建场景：同一份数据也要按新动效重新采样。
        self.scene_generation = 0;
        self.heat_scene = None;
        ctx.request_repaint();
    }

    /// 选择本地库：对话框只负责给路径，真正的接手走 [`Self::adopt_path`]。
    fn open_library(&mut self) {
        let labels = self.labels().clone();
        match open_file(
            None,
            &labels.library.open_title,
            &labels.library.filter_name,
            &["sqlite", "sqlite3", "db", "json"],
        ) {
            Ok(Some(path)) => self.adopt_path(path),
            Ok(None) => {}
            Err(error) => self.report_library_error(&error.to_string()),
        }
    }

    /// 读取用户选中的本地库并接管。
    ///
    /// 取舍：用户显式选库就退出自动刷新——库已经由用户决定，再让后台采集覆盖它
    /// 等于无视用户选择；要恢复自动刷新请重启（默认实时模式）。
    fn adopt_path(&mut self, path: PathBuf) {
        match Prepared::load(RunOptions {
            db: Some(path.clone()),
            ..RunOptions::default()
        }) {
            Ok(prepared) => {
                self.cancel_refresh();
                self.refresh = None;
                self.live_loading = None;
                self.scheduler = None;
                self.live_db = Some(path);
                self.adopt(prepared);
                self.reload_source_report();
            }
            Err(error) => self.report_library_error(&error.to_string()),
        }
    }

    /// 本地库读取失败：有图时只加一条可关闭提示，没图时进错误层（那里还有重试与退出）。
    fn report_library_error(&mut self, detail: &str) {
        let template = self.labels().status.library_open_failed.clone();
        let message = fill(&template, &[("detail", detail)]);
        if self.has_data {
            self.notice = Some(message);
        } else {
            self.live_error = Some(message);
        }
    }

    /// 重建托盘图标：成功则恢复 `has_tray`，失败则留下持久警告并保持关闭即退出。
    fn retry_tray(&mut self, ctx: &egui::Context) {
        if self.tray.is_some() {
            return;
        }
        match create_tray(ctx, &self.theme, self.labels(), self.effects) {
            Ok(tray) => {
                self.tray = Some(tray);
                self.tray_error = None;
                self.capabilities.tray = Capability::Supported;
                self.notice = Some(self.labels().status.tray_restored.clone());
            }
            Err(detail) => {
                self.capabilities.tray =
                    Capability::Unavailable(UnavailableReason::TrayCreationFailed);
                let template = self.labels().status.tray_restore_failed.clone();
                self.tray_error = Some(fill(&template, &[("detail", &detail)]));
            }
        }
        ctx.request_repaint();
    }

    /// 记录浮窗当前位置；落盘交给统一的 600ms 防抖，写失败由持久标记提示。
    fn save_float_position(&mut self) {
        let Some(position) = self.float_position else {
            return;
        };
        if self.settings.float.position == Some([position.x, position.y]) {
            return;
        }
        self.settings.float.position = Some([position.x, position.y]);
        self.mark_settings_dirty();
    }

    fn select(&mut self, place: Option<PlaceId>) {
        self.selected = place;
    }

    fn apply_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::SetLanguage(language) => self.switch_language(ctx, language),
            Action::SetFloatOpen(open) => self.set_float_open(open),
            Action::ToggleFloatClickThrough => self.toggle_float_click_through(),
            Action::SetMotion(choice) => self.set_motion(ctx, choice),
            Action::OpenLibrary => self.open_library(),
            Action::RetryTray => self.retry_tray(ctx),
            Action::Select(place) => self.select(place),
            Action::DismissNotice => self.notice = None,
            Action::RefreshNow => self.manual_refresh(),
            Action::RetryRefresh => self.retry_refresh(),
            Action::CancelRefresh => self.cancel_refresh(),
            Action::Exit => {
                self.allow_exit = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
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
        let motion = if self.reduced_motion {
            Motion::instant()
        } else {
            self.theme.motion
        };
        match HeatScene::new(&self.grid.map, None, &current, motion, now_ms) {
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
        let labels = self.labels();
        let settings_unsaved = self.settings_error.as_ref().map(|detail| {
            fill(
                &labels.status.settings_unsaved,
                &[("detail", detail.as_str())],
            )
        });
        Self::top_bar_ui(
            ui,
            &TopBarContext {
                theme: &self.theme,
                labels,
                window: &self.field.window,
                freshness: self.freshness_state(),
                language: self.i18n.language(),
                float_open: self.float_open,
                float_click_through: self.float_click_through,
                can_refresh: self.scheduler.is_some() && self.has_data,
                has_tray: self.tray.is_some(),
                motion: self.settings.motion.reduced,
                settings_unsaved,
                tray_problem: self.tray_error.clone(),
                source_health: source_status::classify(
                    self.source_report.as_ref(),
                    self.demo,
                    self.stored_at,
                ),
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

            // 中间只回答两件事：这份数据有多旧、它还新不新鲜。
            ui.allocate_ui_with_layout(
                vec2(middle, height),
                Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(freshness::reference_text(
                                labels,
                                bar.window,
                                bar.freshness,
                            ))
                            .font(caption_font(theme))
                            .color(color(theme.palette.text_secondary)),
                        );
                        ui.add_space(4.0);
                        freshness_badge(ui, bar.freshness.freshness, theme, labels);
                        // 「N/M 源可用」：来源不是全成功才用警示色，全部成功时和新鲜度
                        // 同一个弱化层级，不喧宾夺主；非成功来源的名字与原因在悬浮里。
                        if let Some(text) = bar.source_health.badge(labels) {
                            ui.add_space(6.0);
                            let tone = match bar.source_health {
                                SourceHealth::Degraded { .. } => color(theme.palette.heat_high),
                                _ => color(theme.palette.text_muted),
                            };
                            let response =
                                ui.label(RichText::new(text).font(caption_font(theme)).color(tone));
                            if let Some(detail) = bar.source_health.tooltip(labels) {
                                response.on_hover_text(detail);
                            }
                        }
                        // 设置写盘失败、托盘不可用都必须是持久可见的状态，而不是闪一次提示。
                        let warnings: Vec<&str> = [&bar.settings_unsaved, &bar.tray_problem]
                            .into_iter()
                            .filter_map(|warning| warning.as_deref())
                            .collect();
                        if !warnings.is_empty() {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("⚠")
                                    .font(caption_font(theme))
                                    .color(color(theme.palette.heat_high)),
                            )
                            .on_hover_text(warnings.join("\n"));
                        }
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

    /// 顶栏右侧只剩溢出菜单：语言、动效、选择本地库、浮窗开关、浮窗点击穿透、
    /// 托盘重建（仅托盘不可用时）、立即刷新与退出。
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
                ui.menu_button(&labels.menu.motion, |ui| {
                    for choice in [MotionChoice::Auto, MotionChoice::On, MotionChoice::Off] {
                        let active = bar.motion == choice;
                        if ui
                            .selectable_label(active, labels.motion_name(choice))
                            .clicked()
                        {
                            menu_action = Some(Action::SetMotion(choice));
                            ui.close();
                        }
                    }
                });
                ui.separator();
                // 打开本地库：用户显式换库后由主窗接管，不再跟着自动刷新跑。
                if ui.button(&labels.menu.open_library).clicked() {
                    menu_action = Some(Action::OpenLibrary);
                    ui.close();
                }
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
                // 托盘没建起来时给一条明确的恢复路径，而不是让用户去重启应用。
                if !bar.has_tray && ui.button(&labels.menu.restore_tray).clicked() {
                    menu_action = Some(Action::RetryTray);
                    ui.close();
                }
                if bar.can_refresh {
                    ui.separator();
                    if ui.button(&labels.menu.refresh).clicked() {
                        menu_action = Some(Action::RefreshNow);
                        ui.close();
                    }
                }
                ui.separator();
                // 退出必须永远可达：隐藏到托盘后这里是唯一的图形入口。
                if ui.button(&labels.menu.exit).clicked() {
                    menu_action = Some(Action::Exit);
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

    /// 刷新状态条：在途时给已用时间与取消，失败时给原因与重试。
    ///
    /// 与一次性的 notice 不同，失败原因会一直留在这里，直到下一次刷新成功。
    fn refresh_bar(&self, ui: &mut Ui) -> Option<Action> {
        let labels = self.labels();
        let theme = &self.theme;
        let mut action = None;
        let running = self.refresh.as_ref();
        let failure = self
            .scheduler
            .as_ref()
            .and_then(|scheduler| scheduler.last_error());
        if running.is_none() && failure.is_none() {
            return None;
        }
        ui.horizontal(|ui| {
            let (text, tone) = match (running, failure) {
                (Some(run), _) => (
                    fill(
                        &labels.status.refresh_running,
                        &[("n", &run.started.elapsed().as_secs().to_string())],
                    ),
                    color(theme.palette.text_muted),
                ),
                (None, Some(detail)) => (
                    fill(&labels.status.refresh_failed, &[("detail", detail)]),
                    color(theme.palette.heat_high),
                ),
                (None, None) => return,
            };
            ui.label(RichText::new(text).font(caption_font(theme)).color(tone));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if running.is_some() {
                    if ui.button(&labels.status.live_cancel).clicked() {
                        action = Some(Action::CancelRefresh);
                    }
                } else if ui.button(&labels.status.live_retry).clicked() {
                    action = Some(Action::RetryRefresh);
                }
            });
        });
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
        // 真实视口就绪后才恢复上次的视角：中心点必须按真实视口夹取。
        if let Some((lat, lon, zoom)) = self.camera_restore.take() {
            let camera = self.camera.camera_mut();
            if let Err(error) = camera.set_zoom(zoom) {
                tracing::warn!(%error, "恢复缩放失败，沿用默认值");
            }
            camera.center_on(lat, lon);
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
        let freshness = self.freshness_state();
        let top = self
            .field
            .cells
            .iter()
            .max_by(|a, b| a.heat.total_cmp(&b.heat));
        let view = FloatView {
            reference: freshness::reference_text(&labels, &window, freshness),
            freshness: freshness.freshness,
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
                self.save_float_position();
            }
        }
        if save {
            self.save_float_position();
        }
        if close {
            self.set_float_open(false);
        }
    }
}

/// 浮窗一帧要展示的四行内容；绘制前一次算好，绘制函数只做排版。
struct FloatView {
    /// 更新于 X 前，或没有写入时刻时的「数据截至」。
    reference: String,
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

    let as_of = painter.layout_no_wrap(view.reference.clone(), font_legend.clone(), secondary);
    let badge_color = freshness_tone(theme, view.freshness);
    let badge_text = freshness::badge_text(labels, view.freshness).to_owned();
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

        // 刷新状态条与一次性 notice 分开：失败原因必须一直可见，直到下次成功。
        let has_refresh_bar = self.refresh.is_some()
            || self
                .scheduler
                .as_ref()
                .is_some_and(|s| s.last_error().is_some());
        if has_refresh_bar {
            Panel::top("pinfall_refresh")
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
                    if let Some(value) = self.refresh_bar(ui) {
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
    let tone = freshness_tone(theme, freshness);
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
            ui.label(
                RichText::new(freshness::badge_text(labels, freshness))
                    .font(legend_font(theme))
                    .color(tone),
            );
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

/// 创建托盘；启动与「重新显示托盘图标」共用同一条路径，避免两处行为不一致。
///
/// 失败原因直接返回给调用方：能力状态与提示文案都由调用方按真实结果决定。
///
/// explorer 重启（`TaskbarCreated`）不需要我们额外处理：`tray-icon` 0.28 在
/// `platform_impl/windows/mod.rs` 里自己注册了该消息并在收到后重新 `Shell_NotifyIcon`
/// （`S_U_TASKBAR_RESTART` 分支），这里只负责创建失败时的重建入口。
fn create_tray(
    ctx: &egui::Context,
    theme: &Theme,
    labels: &Labels,
    effects: WindowEffects,
) -> std::result::Result<Tray, String> {
    let wake_ctx = ctx.clone();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || wake_ctx.request_repaint());
    Tray::new(
        &build_tray_labels(labels),
        effects,
        color(theme.palette.accent).to_array(),
        wake,
    )
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source;

    #[test]
    fn failure_details_are_typed_and_localized() {
        let i18n = I18n::embedded(Language::Zh).expect("文案");
        let labels = i18n.labels();
        assert_eq!(failure_detail(&Ok(()), labels), None);
        assert_eq!(
            failure_detail(&Err(LiveFailure::Timeout), labels).as_deref(),
            Some(labels.status.live_timeout.as_str())
        );
        assert_eq!(
            failure_detail(&Err(LiveFailure::Interrupted), labels).as_deref(),
            Some(labels.status.live_interrupted.as_str())
        );
        assert_eq!(
            failure_detail(&Err(LiveFailure::Cancelled), labels).as_deref(),
            Some(labels.status.refresh_cancelled.as_str())
        );
        assert_eq!(
            failure_detail(&Err(LiveFailure::Failed("退出码 1".to_owned())), labels).as_deref(),
            Some("退出码 1")
        );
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
                &labels.menu.motion,
                &labels.menu.click_through,
                &labels.menu.refresh,
                &labels.menu.open_library,
                &labels.menu.restore_tray,
                &labels.menu.exit,
                &labels.float.toggle,
                &labels.float.close,
                &labels.library.open_title,
                &labels.library.filter_name,
            ] {
                assert!(!text.is_empty(), "{language:?} 菜单文案不可为空");
            }
            for choice in [MotionChoice::Auto, MotionChoice::On, MotionChoice::Off] {
                assert!(!labels.motion_name(choice).is_empty());
            }
            for reason in [
                UnavailableReason::PlatformNotImplemented,
                UnavailableReason::NotProbed,
                UnavailableReason::TrayCreationFailed,
            ] {
                assert!(!labels.capability_reason(reason).is_empty());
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

        // 三种来源健康度都要画得下：隐藏、全成功、部分失败（带 ⚠ 前缀）。
        let healths = [
            SourceHealth::Hidden,
            SourceHealth::AllOk { total: 20 },
            SourceHealth::Degraded {
                ok: 17,
                total: 20,
                problems: vec![crate::source_status::SourceProblem {
                    source: "bbc.world".to_owned(),
                    state: pinfall_cli::source_report::SourceState::Failed,
                    detail: Some("connect timeout".to_owned()),
                }],
            },
        ];
        for language in [Language::En, Language::Zh] {
            let i18n = I18n::embedded(language).expect("文案资源");
            let labels = i18n.labels();
            for width in [760.0_f32, 900.0, 1084.0, 1440.0] {
                for health in &healths {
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
                                        freshness: freshness::classify(
                                            Utc::now(),
                                            &sample.window,
                                            None,
                                            false,
                                        ),
                                        language,
                                        float_open: false,
                                        float_click_through: false,
                                        can_refresh: true,
                                        has_tray: true,
                                        motion: MotionChoice::Auto,
                                        settings_unsaved: None,
                                        tray_problem: None,
                                        source_health: health.clone(),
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
                        "language={language:?} width={width} health={health:?} 顶栏画到 {:.1} px，超出窗口",
                        painted.right()
                    );
                }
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
        assert!(!prepared.has_data, "占位状态不得被当作可观看数据");
        assert!(prepared.stored_at.is_none(), "占位状态没有写入时刻");
        assert!(!prepared.field.cells.is_empty(), "占位窗口必须可加载");
    }

    /// 有快照的本地库：启动即可出图，并且新鲜度用 `stored_at` 而不是窗口结束。
    #[test]
    fn live_prepared_reports_stored_at_from_the_store() {
        let dir = std::env::temp_dir().join(format!("pinfall-app-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("临时目录");
        let path = dir.join("pinfall.sqlite");
        let field = source::sample_field().expect("样例数据");
        let config_hash = pinfall_store::StoreSettings::current()
            .expect("当前存储设置")
            .config_hash;
        let store = pinfall_store::Store::open(&path).expect("打开库");
        store
            .save_snapshot(
                &field,
                &pinfall_store::SnapshotMeta::new(config_hash, Vec::new()),
            )
            .expect("保存快照");
        drop(store);

        let prepared = Prepared::load(RunOptions {
            db: Some(path),
            ..RunOptions::default()
        })
        .expect("有快照的库必须能直接加载");
        assert!(prepared.has_data);
        assert!(!prepared.demo);
        let stored_at = prepared.stored_at.expect("库源必须给出写入时刻");
        let state = freshness::classify(Utc::now(), &prepared.field.window, Some(stored_at), false);
        assert_eq!(
            state.basis,
            freshness::Basis::Stored,
            "有 stored_at 时不能退回窗口结束"
        );

        std::fs::remove_dir_all(&dir).expect("清理临时目录");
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
            select_window(None, &windows),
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
        assert!(!should_hide_on_close(false, false, true));
        assert!(!should_hide_on_close(false, true, true));
        assert!(should_hide_on_close(true, false, true));
        assert!(!should_hide_on_close(true, true, true));
        // 已经隐藏时关闭请求必须真正退出，否则隐藏状态永远关不掉。
        assert!(!should_hide_on_close(true, false, false));
    }

    #[test]
    fn tray_hint_is_shown_once_and_only_when_close_hides() {
        assert!(
            !should_show_tray_hint(false, false, false, true),
            "没有托盘时关闭就是退出，不需要提示"
        );
        assert!(should_show_tray_hint(true, false, false, true));
        assert!(
            !should_show_tray_hint(true, true, false, true),
            "提示只出现一次"
        );
        assert!(
            !should_show_tray_hint(true, false, true, true),
            "正在退出时不提示"
        );
        assert!(
            !should_show_tray_hint(true, false, false, false),
            "隐藏时关闭是退出，不是隐藏"
        );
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
    fn window_title_matches_the_single_instance_lookup_key() {
        // `FindWindowW(None, WINDOW_TITLE)` 是第二实例找主窗的唯一线索：
        // 两种语言的窗口标题都必须等于这个常量，否则激活会静默失效。
        for language in [Language::Zh, Language::En] {
            let i18n = I18n::embedded(language).expect("文案");
            assert_eq!(i18n.labels().app.title, WINDOW_TITLE, "{language:?}");
        }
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
