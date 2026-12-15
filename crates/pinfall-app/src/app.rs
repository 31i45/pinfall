//! Pinfall 应用外壳：主地图窗、时间轴、悬停浮现、检查器、托盘联动与桌面浮窗。

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use eframe::egui::{
    self, Align, Align2, CentralPanel, Color32, CornerRadius, Frame, Layout, Margin, Panel, Pos2,
    RichText, Sense, Stroke, StrokeKind, Ui, ViewportBuilder, ViewportCommand, WindowLevel, pos2,
    vec2,
};
use pinfall_export::ExportFormat;
use pinfall_platform::{DesktopCapabilities, Tray, TrayCommand, TrayLabels, WindowEffects};
use pinfall_render::{
    BaseLayer, Camera, CameraController, DotPitch, HeatScene, PickConfig, PickHit, PickTarget,
    Rgba8, SceneFrame, Theme, Viewport, pick_with_config, sample_step,
};
use pinfall_store::WindowDiff;
use pinfall_types::{
    Granularity, HeatCell, HeatField, HeatFieldSource, PlaceId, Window, WindowCoverage,
};

use crate::error::AppError;
use crate::grid_asset::{self, LoadedGrid};
use crate::i18n::{I18n, Labels, Language, fill};
use crate::map_gpu::MapSurface;
use crate::settings::{LanguageSetting, Settings};
use crate::source::{DemoSource, FileSource, LibrarySource, StoreSource};
use crate::windows::{Playback, WindowSet};

const OUTER_MARGIN: i8 = 24;
const INSPECTOR_WIDTH: f32 = 320.0;
/// 启动时的主窗逻辑尺寸；用户后续自行缩放，不再提供尺寸预设。
const DEFAULT_WINDOW_SIZE: [f32; 2] = [1280.0, 800.0];
/// 检查器关键词只展示 Top 5，其余以数量提示收口。
const INSPECTOR_KEYWORDS: usize = 5;
/// 热度曲线固定跨度（天）。
const HISTORY_DAYS: i64 = 28;
const FLOAT_SIZE: [f32; 2] = [280.0, 168.0];
/// 对比每组最多取回的地点条数：叠加标记只需要窗口内最显著的少数几个，
/// 摘要计数则要尽量完整，因此取值远大于历史面板的 10。
const DIFF_TOP_K: usize = 1024;

/// 地图长宽比（360° × 180°）。
const MAP_ASPECT: f32 = 2.0;

/// 主题令牌 → egui 颜色；渲染层只给 sRGB 字节，不在 `pinfall-render` 引入 egui。
fn color(value: Rgba8) -> Color32 {
    Color32::from_rgba_unmultiplied(value.r, value.g, value.b, value.a)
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

/// 经纬度 → 面板坐标（相机投影，物理像素除以 dpr 后贴回面板矩形）。
fn camera_project(camera: &Camera, map_rect: egui::Rect, dpr: f32, lat: f32, lon: f32) -> Pos2 {
    let screen = camera.latlon_to_screen(lat, lon);
    pos2(
        map_rect.min.x + screen[0] / dpr,
        map_rect.min.y + screen[1] / dpr,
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
    /// 本地库的对比能力；演示源与单文件快照为 `None`。
    library: Option<Arc<dyn LibrarySource>>,
    grid: LoadedGrid,
    windows: WindowSet,
    field: HeatField,
    /// 当前窗口的采集覆盖摘要；`None` 表示未知，绝不当成完整。
    coverage: Option<WindowCoverage>,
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
        let library = loaded.library;
        let demo = loaded.demo;
        let origin = loaded.origin;
        let source_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();

        let grid = grid_asset::load()?;
        tracing::debug!(source = ?grid.source, "grid asset loaded");
        let grid_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();
        let windows = WindowSet::new(source.available_windows()?);
        let window = windows.current().cloned().ok_or(AppError::NoWindows)?;
        let windows_ms = last.elapsed().as_secs_f64() * 1000.0;
        last = Instant::now();
        // 快照与覆盖摘要一起取：首屏就不得把「读不到覆盖」显示成完整窗口。
        let (field, coverage) = load_with_coverage(source.as_ref(), &window)?;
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
            library,
            grid,
            windows,
            field,
            coverage,
            capabilities,
            demo,
            origin,
        })
    }
}

/// 启动时选定的数据源：实现、对比能力、是否为演示数据、界面标注的来源名。
struct LoadedSource {
    source: Arc<dyn HeatFieldSource>,
    /// 只有本地库文件同时提供对比能力。
    library: Option<Arc<dyn LibrarySource>>,
    demo: bool,
    origin: Option<String>,
}

fn load_source(options: RunOptions, data_path: Option<PathBuf>) -> Result<LoadedSource, AppError> {
    if let Some(source) = options.source {
        return Ok(LoadedSource {
            source,
            library: None,
            demo: options.demo,
            origin: None,
        });
    }
    if options.demo {
        return Ok(LoadedSource {
            source: Arc::new(DemoSource::new()?),
            library: None,
            demo: true,
            origin: None,
        });
    }
    let explicit = options.db.or(options.fixture).or(data_path);
    match explicit {
        Some(path) => open_data_source(&path),
        None => Ok(LoadedSource {
            source: Arc::new(DemoSource::new()?),
            library: None,
            demo: true,
            origin: None,
        }),
    }
}

/// 按扩展名选择数据源：`.json` 单快照，`.sqlite`/`.sqlite3`/`.db` 本地库。
///
/// 本地库同时承担两个角色：快照读取（[`HeatFieldSource`]）与窗口对比
/// （[`LibrarySource`]）；两个角色共用同一个 [`StoreSource`]，不额外打开库。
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
            library: None,
            demo: false,
            origin: Some(origin),
        }),
        Some("sqlite") | Some("sqlite3") | Some("db") => {
            let store = Arc::new(StoreSource::open(path)?);
            let source: Arc<dyn HeatFieldSource> = store.clone();
            let library: Arc<dyn LibrarySource> = store;
            Ok(LoadedSource {
                source,
                library: Some(library),
                demo: false,
                origin: Some(origin),
            })
        }
        _ => Err(AppError::UnsupportedDataPath(path.display().to_string())),
    }
}

/// 顶栏三段宽度：保证 `left + middle + right + 2 * spacing <= width`。
///
/// `ui.horizontal` 会在三段之间各加一次 item spacing；若不先扣除，窄窗（实测 1084 px）
/// 右侧按钮簇会被推出可视区并裁切。这里把宽度计算抽成纯函数以便直接断言不溢出。
fn top_bar_widths(width: f32, spacing: f32) -> (f32, f32, f32) {
    let usable = (width - spacing * 2.0).max(0.0);
    let left = (usable * 0.24).clamp(180.0, 300.0);
    // 右侧簇只剩「上一 / 播放 / 下一 / 溢出菜单」四个图标位：实测约 136 px 即可容纳，
    // 留出余量后取 160–200 px。`right_to_left` 布局超宽会向时间轴方向溢出。
    let right = (usable * 0.16).clamp(160.0, 200.0);
    let middle = (usable - left - right).max(0.0);
    (left, middle, right)
}

fn should_hide_on_close(has_tray: bool, allow_exit: bool) -> bool {
    has_tray && !allow_exit
}

impl DiffState {
    /// 开启对比：固定窗口对，旧结果与在途计算一并作废。
    fn open(&mut self, before: Window, after: Window) {
        self.mode = true;
        self.before = Some(before);
        self.after = Some(after);
        self.report = DiffReport::default();
        self.load = None;
    }

    /// 关闭对比：标记、窗口对、结果与在途计算全部清空，地图恢复纯热度着色。
    fn close(&mut self) {
        *self = Self::default();
    }
}

/// 对比入口的门槛：必须有本地库，且当前粒度下至少两个窗口。
fn diff_gate(has_library: bool, window_count: usize) -> DiffGate {
    if !has_library {
        DiffGate::NoLibrary
    } else if window_count < 2 {
        DiffGate::TooFewWindows
    } else {
        DiffGate::Ready
    }
}

/// 对比不可用的原因文案；可用时为 `None`。
fn diff_unavailable_reason(labels: &Labels, gate: DiffGate) -> Option<&str> {
    match gate {
        DiffGate::Ready => None,
        DiffGate::NoLibrary => Some(labels.diff.unavailable.as_str()),
        DiffGate::TooFewWindows => Some(labels.diff.too_few_windows.as_str()),
    }
}

/// 导出入口的门槛：只有本地库能给出快照摘要、来源贡献与点阵资产。
fn export_gate(has_library: bool) -> ExportGate {
    if has_library {
        ExportGate::Ready
    } else {
        ExportGate::NoLibrary
    }
}

/// 保存对话框的结果到导出动作：取消不写文件、不提示错误。
fn plan_export(choice: Result<Option<PathBuf>, String>) -> ExportPlan {
    match choice {
        Ok(Some(path)) => ExportPlan::Ready(path),
        Ok(None) => ExportPlan::Cancelled,
        Err(detail) => ExportPlan::Failed(detail),
    }
}

/// 导出完成后的提示：成功显示写入路径，失败显示原因。
fn export_notice(labels: &Labels, result: Result<PathBuf, String>) -> String {
    match result {
        Ok(path) => fill(
            &labels.export.saved,
            &[("path", &path.display().to_string())],
        ),
        Err(detail) => fill(&labels.export.error, &[("detail", &detail)]),
    }
}

/// 对比摘要一行：窗口对在前，四个计数在后；计算中只显示状态文案。
///
/// 计数直接取 `WindowDiff` 四个分组的长度，与地图上的叠加标记同源。
fn compare_summary(
    labels: &Labels,
    before: &Window,
    after: &Window,
    diff: Option<&WindowDiff>,
    computing: bool,
) -> String {
    let Some(diff) = diff.filter(|_| !computing) else {
        return labels.diff.computing.clone();
    };
    fill(
        &labels.diff.summary,
        &[
            ("before", &format_window(labels, before)),
            ("after", &format_window(labels, after)),
            ("added", &diff.added.len().to_string()),
            ("removed", &diff.removed.len().to_string()),
            ("heated", &diff.heated.len().to_string()),
            ("cooled", &diff.cooled.len().to_string()),
        ],
    )
}

/// 默认窗口对：后窗口 = 当前窗口，前窗口 = 时间上紧邻的前一个可用窗口。
///
/// 当前已是最早窗口时没有“上一窗口”，返回 `None`，由调用方关闭对比并说明原因。
/// 不允许退到后一个窗口，否则摘要会出现“12-11 → 12-10”这种方向错误。
fn default_diff_pair(available: &[Window], current: Option<&Window>) -> Option<(Window, Window)> {
    if available.len() < 2 {
        return None;
    }
    let index = current
        .and_then(|current| available.iter().position(|window| window == current))
        .unwrap_or(available.len() - 1);
    let before_index = index.checked_sub(1)?;
    Some((available[before_index].clone(), available[index].clone()))
}

/// 真实数据的来源与生成时间标注：用户必须能直接判断这份数据有多旧。
fn as_of_text(labels: &Labels, generated_at: DateTime<Utc>, origin: &str) -> String {
    let time = generated_at.format("%Y-%m-%d %H:%M UTC").to_string();
    fill(
        &labels.stats.data_as_of,
        &[("time", &time), ("origin", origin)],
    )
}

/// 覆盖摘要的三态：完整、部分、未知。
///
/// 「未知」必须单独存在：没有覆盖信息（文件源、演示源、旧库没有 GDELT 文档）时
/// 不得退回「完整」，否则界面会把单批次数据冒充整窗。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoverageState {
    /// GDELT 批次数达到应有值。
    Complete { observed: u32, expected: u32 },
    /// 已采批次少于应有批次。
    Partial { observed: u32, expected: u32 },
    /// 无法判定。
    Unknown,
}

fn coverage_state(coverage: Option<&WindowCoverage>) -> CoverageState {
    let Some(coverage) = coverage else {
        return CoverageState::Unknown;
    };
    let Some(expected) = coverage.gdelt_batches_expected else {
        return CoverageState::Unknown;
    };
    let observed = coverage.gdelt_batches_observed;
    if observed >= expected {
        CoverageState::Complete { observed, expected }
    } else {
        CoverageState::Partial { observed, expected }
    }
}

/// 右下角覆盖摘要文案。
fn coverage_text(labels: &Labels, coverage: Option<&WindowCoverage>) -> String {
    match coverage_state(coverage) {
        CoverageState::Complete { observed, expected } => fill(
            &labels.stats.coverage_complete,
            &[
                ("observed", &observed.to_string()),
                ("expected", &expected.to_string()),
            ],
        ),
        CoverageState::Partial { observed, expected } => fill(
            &labels.stats.coverage_partial,
            &[
                ("observed", &observed.to_string()),
                ("expected", &expected.to_string()),
            ],
        ),
        CoverageState::Unknown => labels.stats.coverage_unknown.clone(),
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
    SetGranularity(Granularity),
    Step(isize),
    TogglePlayback,
    SetLanguage(Language),
    ToggleFloat,
    Select(Option<PlaceId>),
    DismissNotice,
    /// 开启或关闭地图对比模式。
    ToggleCompare,
    /// 导出当前窗口快照（先弹原生保存对话框）。
    Export,
}

/// 对比入口是否可用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffGate {
    /// 可对比。
    Ready,
    /// 数据源没有历史库（演示数据或单文件快照）。
    NoLibrary,
    /// 库内可用窗口少于两个。
    TooFewWindows,
}

/// 当前窗口对的对比结果；模式关闭即不渲染，因此无需保留上一次的结果。
#[derive(Debug, Clone, Default)]
struct DiffReport {
    diff: Option<WindowDiff>,
}

struct DiffLoad {
    receiver: mpsc::Receiver<Result<WindowDiff, String>>,
}

/// 对比模式状态：窗口对、结果与在途计算。
#[derive(Default)]
struct DiffState {
    mode: bool,
    before: Option<Window>,
    after: Option<Window>,
    report: DiffReport,
    load: Option<DiffLoad>,
}

/// 导出入口是否可用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportGate {
    /// 可导出。
    Ready,
    /// 数据源没有本地库（演示数据或单文件快照）。
    NoLibrary,
}

/// 保存对话框结果落成的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ExportPlan {
    /// 用户取消：不写文件、不显示错误。
    Cancelled,
    /// 已选好目标路径。
    Ready(PathBuf),
    /// 对话框本身失败（COM 初始化、创建或读取结果）。
    Failed(String),
}

/// 在途导出。
struct ExportLoad {
    receiver: mpsc::Receiver<Result<PathBuf, String>>,
}

#[derive(Debug, Clone)]
struct HistoryError {
    moment: DateTime<Utc>,
    message: String,
}

#[derive(Debug, Clone)]
struct History {
    points: Vec<(DateTime<Utc>, Option<f32>)>,
    errors: Vec<HistoryError>,
    end: DateTime<Utc>,
}

struct FieldLoad {
    next: WindowSet,
    receiver: mpsc::Receiver<WindowLoadResult>,
}

/// 一次窗口加载的结果：快照与同一窗口的覆盖摘要必须一起返回。
///
/// 覆盖摘要单独读取（读取失败降级为 `None`），因此界面不会把旧窗口的覆盖率贴到
/// 新加载的数据上。
type WindowLoadResult = pinfall_types::Result<(HeatField, Option<WindowCoverage>)>;

struct HistoryLoad {
    receiver: mpsc::Receiver<History>,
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
    /// 本地库的对比能力；演示源与单文件快照为 `None`。
    library: Option<Arc<dyn LibrarySource>>,
    grid: LoadedGrid,
    capabilities: DesktopCapabilities,
    windows: WindowSet,
    field: HeatField,
    /// 当前窗口的采集覆盖摘要；`None` 表示未知，绝不当成完整。
    coverage: Option<WindowCoverage>,
    field_generation: u64,
    /// 渲染时钟：动效时间轴都是相对这个起点的毫秒数。
    clock: Instant,
    /// 上一帧时间，用于推进相机惯性。
    last_frame: Instant,
    heat_scene: Option<HeatScene>,
    /// 构建 `heat_scene` 时的字段版本与地图档位；两者不变就不重建。
    scene_generation: u64,
    scene_level: u16,
    /// 换窗时保留上一窗口，供升温插值与迁移配对。
    prev_field: Option<HeatField>,
    /// 上一帧的基础陆地点；键一致时不再重扫全图。
    base_layer: Option<BaseLayer>,
    camera: CameraController,
    surface: MapSurface,
    playback: Playback,
    selected: Option<PlaceId>,
    history: Option<History>,
    field_load: Option<FieldLoad>,
    history_load: Option<HistoryLoad>,
    /// 对比模式（窗口对、结果、在途计算）。
    diff: DiffState,
    /// 在途导出；完成后由 [`Self::poll_export_load`] 提交提示。
    export_load: Option<ExportLoad>,
    settings: Settings,
    settings_path: Option<PathBuf>,
    effects_requested: WindowEffects,
    effects: WindowEffects,
    tray: Option<Tray>,
    visible: bool,
    allow_exit: bool,
    float_open: bool,
    /// 浮窗左上角的最近已知逻辑点坐标；用于关闭保存与下次打开恢复。
    float_position: Option<Pos2>,
    /// 下一次绘制浮窗时是否用 `float_position` 设定窗口位置；只在刚打开时为真。
    float_position_pending: bool,
    /// 浮窗位置刚变化、等待防抖落盘的时间点；`None` 表示没有待写位置。
    float_position_dirty_at: Option<Instant>,
    main_outer: Option<egui::Rect>,
    /// 主窗原生句柄，原生保存对话框需要它作为父窗口。
    main_hwnd: Option<isize>,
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
    windows: &'a WindowSet,
    language: Language,
    playing: bool,
    /// 对比模式是否已开启。
    diff_mode: bool,
    /// 对比入口是否可用。
    diff_gate: DiffGate,
    /// 导出入口是否可用。
    export_gate: ExportGate,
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
        Ok(Self {
            theme: prepared.theme,
            i18n,
            cjk_installed,
            source: prepared.source,
            library: prepared.library,
            grid: prepared.grid,
            capabilities: prepared.capabilities,
            windows: prepared.windows,
            field: prepared.field,
            coverage: prepared.coverage,
            field_generation: 1,
            clock: now,
            last_frame: now,
            heat_scene: None,
            scene_generation: 0,
            scene_level: 0,
            prev_field: None,
            base_layer: None,
            camera,
            surface,
            playback: Playback::new(),
            selected: None,
            history: None,
            field_load: None,
            history_load: None,
            diff: DiffState::default(),
            export_load: None,
            settings: prepared.settings,
            settings_path: prepared.settings_path,
            effects_requested: WindowEffects::default(),
            effects: WindowEffects::default(),
            tray,
            visible: true,
            allow_exit: false,
            float_open: false,
            float_position,
            float_position_pending: false,
            float_position_dirty_at: None,
            main_outer: None,
            main_hwnd: None,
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

    fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.poll_live_boot(ctx);
        self.poll_field_load(now);
        self.poll_history_load();
        self.poll_diff_load();
        self.poll_export_load();
        let animating = self.anim_is_active();
        if animating {
            ctx.request_repaint();
        }
        let dt = now.saturating_duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        if self.camera.tick(dt).unwrap_or(false) {
            ctx.request_repaint();
        }
        if self.field_load.is_none() && self.playback.playing() {
            if self.playback.tick(now) {
                self.navigate(now, |windows| windows.step(1));
                ctx.request_repaint();
            }
            if let Some(remaining) = self.playback.time_until_next(now) {
                ctx.request_repaint_after(remaining);
            }
        }
        if self.field_load.is_some() || self.history_load.is_some() {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        if self.diff.load.is_some() {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        if self.export_load.is_some() {
            ctx.request_repaint_after(Duration::from_millis(33));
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

    /// 用真实数据替换占位状态，并清掉所有依赖旧数据的在途操作与选中项。
    fn adopt(&mut self, prepared: Prepared) {
        self.source = prepared.source;
        self.library = prepared.library;
        self.windows = prepared.windows;
        self.field = prepared.field;
        self.coverage = prepared.coverage;
        self.demo = prepared.demo;
        self.origin = prepared.origin;
        self.selected = None;
        self.history = None;
        self.field_load = None;
        self.history_load = None;
        self.diff = DiffState::default();
        self.export_load = None;
        self.playback = Playback::new();
        self.prev_field = None;
        self.heat_scene = None;
        self.scene_generation = 0;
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

    /// 记录主窗原生句柄，原生保存对话框以它为父窗口。
    fn remember_window_handle(&mut self, frame: &eframe::Frame) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        self.main_hwnd = frame
            .window_handle()
            .ok()
            .and_then(|handle| match handle.as_raw() {
                RawWindowHandle::Win32(window) => Some(window.hwnd.get()),
                _ => None,
            });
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

    /// 开关浮窗；每次打开都重新下发一次初始位置（可能是恢复的上次位置）。
    fn toggle_float(&mut self) {
        self.float_open = !self.float_open;
        if self.float_open {
            self.float_position_pending = true;
        }
    }

    /// 记录浮窗当前位置并落盘；写盘失败由 [`Self::persist_settings`] 提示，不静默丢弃。
    fn save_float_position(&mut self) {
        let Some(position) = self.float_position else {
            return;
        };
        self.settings.float_position = Some([position.x, position.y]);
        self.persist_settings();
    }

    fn navigate(&mut self, now: Instant, change: impl FnOnce(&mut WindowSet) -> bool) {
        if self.field_load.is_some() {
            return;
        }
        let Some((next, window)) = prepare_window_load(&self.windows, change) else {
            return;
        };
        let source = Arc::clone(&self.source);
        let receiver = spawn_load(move || load_with_coverage(source.as_ref(), &window));
        self.field_load = Some(FieldLoad { next, receiver });
        self.playback.rearm(now);
    }

    fn poll_field_load(&mut self, now: Instant) {
        let result = match self.field_load.as_ref() {
            Some(load) => match load.receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err(pinfall_types::Error::InvalidConfig(
                        "snapshot loader stopped before returning a result".to_owned(),
                    )))
                }
            },
            None => None,
        };
        let Some(result) = result else {
            return;
        };
        let succeeded = result.is_ok();
        let pending = self.field_load.take().expect("轮询时加载状态必须存在");
        finish_navigation(&mut self.playback, now, succeeded);
        match apply_window_load(&mut self.windows, &mut self.coverage, pending.next, result) {
            Ok(field) => self.replace_field(field),
            Err(detail) => {
                let message = fill(&self.labels().status.window_error, &[("detail", &detail)]);
                self.notice = Some(message);
            }
        }
    }

    fn poll_history_load(&mut self) {
        let result = match self.history_load.as_ref() {
            Some(load) => match load.receiver.try_recv() {
                Ok(history) => Some(Ok(history)),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("history loader stopped before returning a result"))
                }
            },
            None => None,
        };
        let Some(result) = result else {
            return;
        };
        self.history_load = None;
        match result {
            Ok(history) => self.history = Some(history),
            Err(detail) => {
                self.history = None;
                self.notice = Some(fill(
                    &self.labels().status.window_error,
                    &[("detail", detail)],
                ));
            }
        }
    }

    /// 轮询后台对比：成功提交结果；失败关闭对比模式并把原因写进提示行。
    fn poll_diff_load(&mut self) {
        let Some(load) = self.diff.load.as_ref() else {
            return;
        };
        let outcome = match load.receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("diff loader stopped before returning a result".to_owned())
            }
        };
        self.diff.load = None;
        match outcome {
            Ok(diff) => self.diff.report = DiffReport { diff: Some(diff) },
            Err(detail) => {
                // 模式关闭后不再渲染任何标记，因此不需要保留半成品结果。
                self.diff.close();
                let message = fill(&self.labels().diff.error, &[("detail", &detail)]);
                self.notice = Some(message);
            }
        }
    }

    /// 轮询后台导出：成功提示写入路径，失败提示原因。
    fn poll_export_load(&mut self) {
        let Some(load) = self.export_load.as_ref() else {
            return;
        };
        let outcome = match load.receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("export loader stopped before returning a result".to_owned())
            }
        };
        self.export_load = None;
        let message = export_notice(self.labels(), outcome);
        self.notice = Some(message);
    }

    fn replace_field(&mut self, field: HeatField) {
        let previous = std::mem::replace(&mut self.field, field);
        self.prev_field = Some(previous);
        self.heat_scene = None;
        self.scene_generation = 0;
        self.field_generation = self.field_generation.wrapping_add(1);
        if self
            .selected
            .as_ref()
            .is_some_and(|place| self.field.cell(place).is_none())
        {
            self.selected = None;
            self.history = None;
        }
        self.refresh_history();
        // 换窗后对比模式必须跟着走：始终对比「新当前窗口」与其上一窗口。
        self.refresh_compare();
    }

    fn select(&mut self, place: Option<PlaceId>) {
        self.selected = place;
        self.history = None;
        self.refresh_history();
    }

    fn refresh_history(&mut self) {
        self.history = None;
        self.history_load = None;
        let Some(place) = self.selected.clone() else {
            return;
        };
        let windows = self.windows.day_windows();
        let end = self.field.window.end_utc;
        let source = Arc::clone(&self.source);
        let receiver = spawn_load(move || build_history(source.as_ref(), &windows, &place, end));
        self.history_load = Some(HistoryLoad { receiver });
    }

    fn apply_action(&mut self, ctx: &egui::Context, action: Action) {
        let now = Instant::now();
        match action {
            Action::SetGranularity(granularity) => {
                self.navigate(now, |windows| windows.set_granularity(granularity));
            }
            Action::Step(delta) => {
                self.navigate(now, |windows| windows.step(delta));
            }
            Action::TogglePlayback => {
                self.playback.toggle(now, self.windows.can_play());
            }
            Action::SetLanguage(language) => self.switch_language(ctx, language),
            Action::ToggleFloat => self.toggle_float(),
            Action::Select(place) => self.select(place),
            Action::DismissNotice => self.notice = None,
            Action::ToggleCompare => self.toggle_compare(),
            Action::Export => self.start_export(),
        }
        ctx.request_repaint();
    }

    /// 选路径并在后台导出：保存对话框同步弹（模态很短），真正写文件不占 UI 线程。
    ///
    /// 桌面端只有一个导出动作：canonical HeatField JSON。
    fn start_export(&mut self) {
        if self.export_load.is_some() {
            return;
        }
        let (Some(library), Some(window)) = (
            self.library.as_ref().map(Arc::clone),
            self.windows.current().cloned(),
        ) else {
            return;
        };
        let format = ExportFormat::Heatfield;
        let filter_name = self.labels().export.title.clone();
        let default_name = pinfall_export::default_file_name(&window, format);
        let choice = pinfall_platform::save_file(
            self.main_hwnd,
            &default_name,
            &filter_name,
            format.extension(),
        )
        .map_err(|error| error.to_string());
        match plan_export(choice) {
            ExportPlan::Cancelled => {}
            ExportPlan::Failed(detail) => {
                let message = fill(&self.labels().export.error, &[("detail", &detail)]);
                self.notice = Some(message);
            }
            ExportPlan::Ready(path) => {
                let grid = self.grid.asset.clone();
                let receiver = spawn_load(move || {
                    library
                        .export(&window, format, &path, Some(&grid))
                        .map_err(|error| error.to_string())
                });
                self.export_load = Some(ExportLoad { receiver });
            }
        }
    }

    /// 开启或关闭地图对比模式：开启时用「当前窗口 + 上一可用窗口」直接计算。
    fn toggle_compare(&mut self) {
        if self.diff.mode {
            self.diff.close();
            return;
        }
        let gate = diff_gate(self.library.is_some(), self.windows.active_windows().len());
        let reason = diff_unavailable_reason(self.labels(), gate).map(str::to_owned);
        if let Some(reason) = reason {
            self.notice = Some(reason);
            return;
        }
        let pair = default_diff_pair(self.windows.active_windows(), self.windows.current());
        let Some((before, after)) = pair else {
            let message = self.labels().diff.no_previous.clone();
            self.notice = Some(message);
            return;
        };
        self.diff.open(before, after);
        self.compute_diff();
    }

    /// 后台计算两窗口差异：不阻塞 UI，结果由 [`Self::poll_diff_load`] 提交。
    fn compute_diff(&mut self) {
        let (Some(library), Some(before), Some(after)) = (
            self.library.as_ref().map(Arc::clone),
            self.diff.before.clone(),
            self.diff.after.clone(),
        ) else {
            return;
        };
        if before == after {
            return;
        }
        let (load_before, load_after) = (before, after);
        let receiver = spawn_load(move || {
            library
                .window_diff(&load_before, &load_after, DIFF_TOP_K)
                .map_err(|error| error.to_string())
        });
        self.diff.load = Some(DiffLoad { receiver });
    }

    /// 换窗后重算对比：始终以当前窗口为后窗口、其上一可用窗口为前窗口。
    ///
    /// 没有上一窗口时关闭模式并说明原因，而不是留着一个与新窗口对不上的旧叠加。
    fn refresh_compare(&mut self) {
        if !self.diff.mode {
            return;
        }
        let pair = default_diff_pair(self.windows.active_windows(), self.windows.current());
        let Some((before, after)) = pair else {
            self.diff.close();
            let message = self.labels().diff.no_previous.clone();
            self.notice = Some(message);
            return;
        };
        if self.diff.before.as_ref() == Some(&before) && self.diff.after.as_ref() == Some(&after) {
            return;
        }
        self.diff.open(before, after);
        self.compute_diff();
    }

    /// 全局快捷键：←/→ 步进窗口，空格暂停或恢复回放。
    fn key_action(&self, ctx: &egui::Context) -> Option<Action> {
        let (prev, next, space) = ctx.input(|input| {
            (
                input.key_pressed(egui::Key::ArrowLeft),
                input.key_pressed(egui::Key::ArrowRight),
                input.key_pressed(egui::Key::Space),
            )
        });
        if space {
            Some(Action::TogglePlayback)
        } else if next {
            Some(Action::Step(1))
        } else if prev {
            Some(Action::Step(-1))
        } else {
            None
        }
    }

    /// 重建热度场景：只在字段版本或地图档位变化时做一次。
    ///
    /// 基础陆地点不在这里产生，交给 [`SceneFrame::build_with_base`] 按
    /// `(签名, 档位, 步长)` 复用；本方法只负责热点与动画配对。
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
        let previous = self.prev_field.take().map(|field| self.anchored(&field));
        let current = self.anchored(&self.field);
        match HeatScene::new(
            &self.grid.map,
            previous.as_ref(),
            &current,
            self.theme.motion,
            now_ms,
        ) {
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
                windows: &self.windows,
                language: self.i18n.language(),
                playing: self.playback.playing(),
                diff_mode: self.diff.mode,
                diff_gate: diff_gate(self.library.is_some(), self.windows.active_windows().len()),
                export_gate: export_gate(self.library.is_some()),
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

            ui.allocate_ui_with_layout(
                vec2(middle, height),
                Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    ui.horizontal(|ui| {
                        for (granularity, text) in [
                            (Granularity::Day, labels.time.day.as_str()),
                            (Granularity::Week, labels.time.week.as_str()),
                            (Granularity::Month, labels.time.month.as_str()),
                        ] {
                            let active = bar.windows.granularity() == granularity;
                            ui.add_enabled_ui(bar.windows.has_windows(granularity), |ui| {
                                if pill(ui, text, active, theme, true).clicked() {
                                    action = Some(Action::SetGranularity(granularity));
                                }
                            });
                        }
                        // 日期标签放在中间区：右侧簇只留按钮，
                        // 否则窄窗时内容（约 460 px）会超出分配宽度并被挤出窗口。
                        if middle >= 420.0
                            && let Some(window) = bar.windows.current()
                        {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format_window(labels, window))
                                    .font(caption_font(theme))
                                    .color(color(theme.palette.text_secondary)),
                            );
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

    /// 顶栏右侧簇：回放步进、播放/暂停与溢出菜单。
    ///
    /// 抽成独立函数是为了直接断言「内容宽度不超过分配宽度」：`right_to_left` 布局在
    /// 内容超宽时会向左侧（时间轴方向）溢出，仅看顶栏右边界发现不了。
    /// 布局从右到左依次是「更多、下一、播放、上一」，视觉顺序为「上一、播放、下一、更多」。
    fn top_bar_right(ui: &mut Ui, bar: &TopBarContext<'_>) -> Option<Action> {
        let theme = bar.theme;
        let labels = bar.labels;
        let mut action = None;

        // 溢出菜单：语言、浮窗、对比模式与导出全部收在这里。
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
                if ui.button(&labels.float.toggle).clicked() {
                    menu_action = Some(Action::ToggleFloat);
                    ui.close();
                }
                ui.separator();
                let compare_text = if bar.diff_mode {
                    &labels.menu.compare_off
                } else {
                    &labels.menu.compare
                };
                let compare_reason = diff_unavailable_reason(labels, bar.diff_gate);
                let compare = ui.add_enabled(
                    compare_reason.is_none(),
                    egui::Button::new(compare_text.as_str()),
                );
                if compare.clicked() {
                    menu_action = Some(Action::ToggleCompare);
                    ui.close();
                }
                if let Some(reason) = compare_reason {
                    compare.on_disabled_hover_text(reason);
                }
                let export_reason = match bar.export_gate {
                    ExportGate::Ready => None,
                    ExportGate::NoLibrary => Some(labels.export.unavailable.as_str()),
                };
                let export = ui.add_enabled(
                    export_reason.is_none(),
                    egui::Button::new(labels.export.open.as_str()),
                );
                if export.clicked() {
                    menu_action = Some(Action::Export);
                    ui.close();
                }
                if let Some(reason) = export_reason {
                    export.on_disabled_hover_text(reason);
                }
            },
        )
        .response
        .on_hover_text(labels.menu.more.as_str());
        if let Some(value) = menu_action {
            action = Some(value);
        }

        let playing = bar.playing;
        let tooltip = if playing {
            labels.time.pause.as_str()
        } else {
            labels.time.play.as_str()
        };
        if icon_button(ui, "›", &labels.time.next, theme, false, true).clicked() {
            action = Some(Action::Step(1));
        }
        let response = ui
            .add_enabled_ui(playing || bar.windows.can_play(), |ui| {
                play_button(ui, playing, tooltip, theme, true)
            })
            .inner;
        if response.clicked() {
            action = Some(Action::TogglePlayback);
        }
        if icon_button(ui, "‹", &labels.time.prev, theme, false, true).clicked() {
            action = Some(Action::Step(-1));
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

    /// 顶栏下方的一行对比摘要：只在对比模式下出现，右侧可关闭。
    fn compare_bar(&self, ui: &mut Ui) -> Option<Action> {
        if !self.diff.mode {
            return None;
        }
        let labels = self.labels();
        let theme = &self.theme;
        let mut action = None;
        let text = match (&self.diff.before, &self.diff.after) {
            (Some(before), Some(after)) => compare_summary(
                labels,
                before,
                after,
                self.diff.report.diff.as_ref(),
                self.diff.load.is_some(),
            ),
            _ => labels.diff.computing.clone(),
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(text)
                    .font(caption_font(theme))
                    .color(color(theme.palette.text_secondary)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, "×", &labels.inspector.close, theme, false, true).clicked() {
                    action = Some(Action::ToggleCompare);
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

        // 对比标记压在点阵之上、图例与统计之下：既看得见，又不遮挡读数。
        self.paint_compare_overlay(&painter, map, dpr);
        self.paint_legend(&painter, inner, labels);
        let stats_top = self.paint_stats(&painter, inner, labels);
        self.paint_map_notes(&painter, inner, labels, stats_top);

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

    /// 对比模式的叠加标记：新增画空心圆 + 十字，升温画上三角，降温画下三角。
    ///
    /// 只画当前热度场里存在的地点；消失的地点不在当前窗口，仅由摘要计数表达。
    /// 标记刻意画得很小，避免压住悬停卡与图例，也不进入 GPU 点阵管线。
    fn paint_compare_overlay(&self, painter: &egui::Painter, map: egui::Rect, dpr: f32) {
        if !self.diff.mode {
            return;
        }
        let Some(diff) = self.diff.report.diff.as_ref() else {
            return;
        };
        // 结果必须对应当前窗口：换窗后到重算完成之间不得画旧标记。
        if diff.after != self.field.window {
            return;
        }
        let palette = &self.theme.palette;
        for delta in &diff.added {
            let Some(cell) = self.field.cell(&delta.place) else {
                continue;
            };
            let center = camera_project(self.camera.camera(), map, dpr, cell.lat, cell.lon);
            let stroke = Stroke::new(1.0, color(palette.accent));
            painter.circle_stroke(center, 4.5, stroke);
            painter.line_segment(
                [
                    pos2(center.x - 3.0, center.y),
                    pos2(center.x + 3.0, center.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    pos2(center.x, center.y - 3.0),
                    pos2(center.x, center.y + 3.0),
                ],
                stroke,
            );
        }
        for (deltas, upward, color) in [
            (&diff.heated, true, color(palette.heat_high)),
            (&diff.cooled, false, color(palette.dot_low)),
        ] {
            for delta in deltas {
                let Some(cell) = self.field.cell(&delta.place) else {
                    continue;
                };
                let center = camera_project(self.camera.camera(), map, dpr, cell.lat, cell.lon);
                let points = if upward {
                    vec![
                        pos2(center.x, center.y - 3.5),
                        pos2(center.x - 3.0, center.y + 2.5),
                        pos2(center.x + 3.0, center.y + 2.5),
                    ]
                } else {
                    vec![
                        pos2(center.x, center.y + 3.5),
                        pos2(center.x - 3.0, center.y - 2.5),
                        pos2(center.x + 3.0, center.y - 2.5),
                    ]
                };
                painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
            }
        }
    }

    /// 浮窗缩略图：抽稀底图 + 热点圆点；不走相机，固定贴合矩形。
    fn paint_thumbnail(&self, painter: &egui::Painter, map: egui::Rect, dpr: f32, theme: &Theme) {
        let level = self.grid.map.level();
        let step = DotPitch::new(theme.map.dot_size_px, theme.map.dot_gap_px)
            .ok()
            .and_then(|pitch| {
                sample_step(level, 1.0, [map.width() * dpr, map.height() * dpr], pitch).ok()
            })
            .map_or(1, |sample| sample.stride.max(1));
        let radius = (theme.map.min_dot_size_px / 2.0).max(0.6);
        let idle = color(theme.palette.dot_idle);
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
                color(theme.hotspot_color(cell.heat)),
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

    /// 右下角只保留数据覆盖摘要一行。
    fn paint_stats(&self, painter: &egui::Painter, inner: egui::Rect, labels: &Labels) -> f32 {
        let theme = &self.theme;
        let text_color = color(theme.palette.text_muted);
        // 窄窗下按比例收窄排版宽度：换行总比画到面板外更容易读。
        let wrap = (inner.width() * 0.55).max(140.0);
        let galley = painter.layout(
            coverage_text(labels, self.coverage.as_ref()),
            caption_font(theme),
            text_color,
            wrap,
        );
        let height = galley.size().y;
        let width = galley.size().x;

        // 与图例同样的做法：先排版，再垫一层半透明底衬，避免压在南极洲点阵上不可读。
        let anchor = pos2(inner.right() - 4.0, inner.bottom() - 4.0);
        let scrim = egui::Rect::from_min_max(
            pos2(
                (anchor.x - width - 6.0).max(inner.left()),
                anchor.y - height - 4.0,
            ),
            pos2(anchor.x + 2.0, anchor.y + 4.0),
        );
        let canvas = color(theme.palette.canvas);
        painter.rect_filled(
            scrim,
            theme.map.panel_radius_px / 3.0,
            Color32::from_rgba_unmultiplied(canvas.r(), canvas.g(), canvas.b(), 210),
        );
        painter.galley(
            pos2(anchor.x - width, anchor.y - height),
            galley,
            text_color,
        );
        scrim.top()
    }

    fn paint_map_notes(
        &self,
        painter: &egui::Painter,
        inner: egui::Rect,
        labels: &Labels,
        stats_top: f32,
    ) {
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
                as_of_text(labels, self.field.generated_at, origin),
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
        let note_y = (stats_top - 6.0 - note.size().y).max(inner.top() + 4.0);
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
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(labels.state(cell.state))
                                    .font(caption_font(theme))
                                    .color(color(theme.palette.accent)),
                            );
                            ui.label(
                                RichText::new(labels.trend(cell.trend))
                                    .font(caption_font(theme))
                                    .color(color(theme.palette.text_secondary)),
                            );
                            ui.label(
                                RichText::new(fill(
                                    &labels.hover.heat,
                                    &[("percent", &percent(cell.heat))],
                                ))
                                .font(caption_font(theme))
                                .color(color(theme.palette.text_muted)),
                            );
                        });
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

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(labels.state(cell.state))
                    .font(caption_font(theme))
                    .color(color(theme.palette.accent)),
            );
            ui.label(
                RichText::new(labels.trend(cell.trend))
                    .font(caption_font(theme))
                    .color(color(theme.palette.text_secondary)),
            );
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(fill(
                &labels.inspector.heat_value,
                &[("percent", &percent(cell.heat))],
            ))
            .font(caption_font(theme))
            .color(color(theme.palette.text_muted)),
        );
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
        ui.add_space(16.0);

        ui.label(
            RichText::new(&labels.inspector.heat_curve)
                .font(caption_font(theme))
                .color(color(theme.palette.text_secondary)),
        );
        ui.add_space(4.0);
        self.paint_history(ui, labels);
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

    fn paint_history(&self, ui: &mut Ui, labels: &Labels) {
        let theme = &self.theme;
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 76.0), Sense::hover());
        let painter = ui.painter_at(rect);
        for index in 0..=2 {
            let y = rect.top() + rect.height() * index as f32 / 2.0;
            painter.line_segment(
                [pos2(rect.left(), y), pos2(rect.right(), y)],
                Stroke::new(1.0, color(theme.palette.panel_border)),
            );
        }
        let Some(history) = &self.history else {
            let text = if self.history_load.is_some() {
                &labels.inspector.history_loading
            } else {
                &labels.inspector.history_unavailable
            };
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                text,
                legend_font(theme),
                color(theme.palette.text_muted),
            );
            return;
        };
        let visible_end = history.end;
        let visible_start = visible_end - ChronoDuration::days(HISTORY_DAYS);
        let points: Vec<(DateTime<Utc>, Option<f32>)> = history
            .points
            .iter()
            .filter(|(moment, _)| *moment > visible_start && *moment <= visible_end)
            .copied()
            .collect();
        let x_at = |moment: DateTime<Utc>| time_axis_x(rect, visible_start, visible_end, moment);
        let y_at = |heat: f32| rect.bottom() - heat.clamp(0.0, 1.0) * (rect.height() - 6.0) - 3.0;
        let mut segment: Vec<Pos2> = Vec::new();
        let mut available = 0;
        let mut last_point = None;
        for (moment, heat) in points {
            match heat {
                Some(heat) => {
                    available += 1;
                    let point = pos2(x_at(moment), y_at(heat));
                    last_point = Some(point);
                    segment.push(point);
                }
                None => flush_segment(&painter, &mut segment, color(theme.palette.accent)),
            }
        }
        flush_segment(&painter, &mut segment, color(theme.palette.accent));
        if let Some(point) = last_point {
            painter.circle_filled(point, 2.0, color(theme.palette.accent));
        }
        if available == 0 {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                &labels.stats.empty_window,
                legend_font(theme),
                color(theme.palette.text_muted),
            );
        } else if available < 2 {
            painter.text(
                pos2(rect.left(), rect.top()),
                Align2::LEFT_TOP,
                &labels.inspector.history_insufficient,
                legend_font(theme),
                color(theme.palette.text_muted),
            );
        }
        let visible_errors: Vec<&HistoryError> = history
            .errors
            .iter()
            .filter(|error| error.moment > visible_start && error.moment <= visible_end)
            .collect();
        for error in &visible_errors {
            let x = x_at(error.moment);
            painter.line_segment(
                [pos2(x, rect.top() + 4.0), pos2(x, rect.bottom() - 4.0)],
                Stroke::new(1.0, color(theme.palette.text_muted)),
            );
        }
        if !visible_errors.is_empty() {
            painter.text(
                pos2(rect.right(), rect.top()),
                Align2::RIGHT_TOP,
                format!(
                    "{} ({})",
                    labels.inspector.history_unavailable,
                    visible_errors.len()
                ),
                legend_font(theme),
                color(theme.palette.text_muted),
            );
            let details = visible_errors
                .iter()
                .map(|error| {
                    format!(
                        "{}\n{}",
                        error.moment.format("%Y-%m-%d %H:%M UTC"),
                        error.message
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let _ = response.on_hover_text(details);
        }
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

    fn draw_float(&mut self, ctx: &egui::Context) {
        if !self.float_open {
            return;
        }
        let theme = self.theme.clone();
        let float_labels = self.labels().float.clone();
        let main_outer = self.main_outer;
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
            .with_title(float_labels.title.clone())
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
            painter.rect_stroke(
                root,
                corner,
                Stroke::new(1.0, color(theme.palette.panel_border)),
                StrokeKind::Inside,
            );

            let map = map_rect(root.shrink(12.0), 4.0);
            self.paint_thumbnail(painter, map, ui.ctx().pixels_per_point(), &theme);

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
            self.float_open = false;
        }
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

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.remember_window_handle(frame);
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
        let key_action = self.key_action(&ctx);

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

        if self.diff.mode {
            Panel::top("pinfall_compare")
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
                    if let Some(value) = self.compare_bar(ui) {
                        action = Some(value);
                    }
                });
        }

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

        if let Some(value) = action.or(key_action) {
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

/// 历史横轴使用真实时间戳，缺窗和失败窗口都不会压缩相邻点间距。
fn time_axis_x(
    rect: egui::Rect,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    moment: DateTime<Utc>,
) -> f32 {
    let total = (end - start).num_milliseconds() as f32;
    let offset = (moment - start).num_milliseconds() as f32;
    rect.left() + rect.width() * offset / total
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

/// 顶栏文本按钮；禁用态保留悬停提示（说明为什么不可用）但不接受点击。
fn pill(ui: &mut Ui, text: &str, active: bool, theme: &Theme, enabled: bool) -> egui::Response {
    let font = caption_font(theme);
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        font.clone(),
        color(theme.palette.text_primary),
    );
    let size = vec2(galley.size().x + 24.0, 24.0);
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
        .text(rect.center(), Align2::CENTER_CENTER, text, font, color);
    response
}

/// 播放/暂停按钮：用绘制的三角形与双竖条替代字体字形，避免缺字方块。
fn play_button(
    ui: &mut Ui,
    playing: bool,
    tooltip: &str,
    theme: &Theme,
    enabled: bool,
) -> egui::Response {
    let size = vec2(28.0, 24.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let fill = if !enabled {
        Color32::TRANSPARENT
    } else if playing {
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
    } else if playing {
        color(theme.palette.accent)
    } else if response.hovered() {
        color(theme.palette.text_primary)
    } else {
        color(theme.palette.text_secondary)
    };
    let center = rect.center();
    if playing {
        let bar = vec2(3.0, 9.0);
        for dx in [-3.5_f32, 3.5] {
            ui.painter().rect_filled(
                egui::Rect::from_center_size(center + vec2(dx, 0.0), bar),
                CornerRadius::same(1),
                color,
            );
        }
    } else {
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                center + vec2(-3.5, -5.5),
                center + vec2(-3.5, 5.5),
                center + vec2(4.5, 0.0),
            ],
            color,
            egui::Stroke::NONE,
        ));
    }
    response.on_hover_text(tooltip)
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

fn percent(heat: f32) -> String {
    format!("{:.0}%", heat.clamp(0.0, 1.0) * 100.0)
}

fn format_window(labels: &Labels, window: &Window) -> String {
    let start = window.start_utc.format("%m-%d %H:%M").to_string();
    let end = window.end_utc.format("%m-%d %H:%M").to_string();
    fill(&labels.time.range, &[("start", &start), ("end", &end)])
}

fn flush_segment(painter: &egui::Painter, segment: &mut Vec<Pos2>, color: Color32) {
    if segment.len() > 1 {
        painter.add(egui::Shape::line(
            std::mem::take(segment),
            Stroke::new(1.5, color),
        ));
    } else if let Some(point) = segment.pop() {
        painter.circle_filled(point, 1.5, color);
    }
}

fn finish_navigation(playback: &mut Playback, now: Instant, succeeded: bool) {
    if succeeded {
        playback.rearm(now);
    } else {
        playback.pause();
    }
}

fn spawn_load<T: Send + 'static>(load: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let (sender, receiver) = mpsc::channel();
    let _worker = std::thread::spawn(move || {
        let _ = sender.send(load());
    });
    receiver
}

fn prepare_window_load(
    windows: &WindowSet,
    change: impl FnOnce(&mut WindowSet) -> bool,
) -> Option<(WindowSet, Window)> {
    let mut next = windows.clone();
    if !change(&mut next) {
        return None;
    }
    let window = next.current().cloned()?;
    Some((next, window))
}

/// 读取一个窗口的快照与其覆盖摘要。
///
/// 覆盖摘要读取失败会降级为 `None`（未知），而不是让整个窗口不可用；
/// 但绝不把它当成完整覆盖。摘要始终来自与快照同一个窗口。
fn load_with_coverage(source: &dyn HeatFieldSource, window: &Window) -> WindowLoadResult {
    source.load_with_coverage(window)
}

/// 提交一次窗口加载结果：成功时窗口与覆盖摘要一起更新，失败时两者都保留旧值。
///
/// 只更新其中一个会让界面把新窗口的覆盖摘要贴到旧数据上，或反之。
fn apply_window_load(
    windows: &mut WindowSet,
    coverage: &mut Option<WindowCoverage>,
    pending: WindowSet,
    result: WindowLoadResult,
) -> Result<HeatField, String> {
    match result {
        Ok((field, window_coverage)) => {
            *windows = pending;
            *coverage = window_coverage;
            Ok(field)
        }
        Err(error) => Err(error.to_string()),
    }
}

fn build_history(
    source: &dyn HeatFieldSource,
    windows: &[Window],
    place: &PlaceId,
    end: DateTime<Utc>,
) -> History {
    let start = end - ChronoDuration::days(HISTORY_DAYS);
    let eligible: Vec<Window> = windows
        .iter()
        .filter(|window| window.end_utc > start && window.end_utc <= end)
        .cloned()
        .collect();
    let loaded = source.load_many(&eligible);
    let mut points = Vec::new();
    let mut errors = Vec::new();
    for (window, result) in eligible.iter().zip(loaded) {
        match result {
            Ok(field) => {
                let heat = field.cell(place).map(|cell| cell.heat);
                points.push((window.end_utc, heat));
            }
            Err(err) => {
                points.push((window.end_utc, None));
                errors.push(HistoryError {
                    moment: window.end_utc,
                    message: err.to_string(),
                });
            }
        }
    }
    points.sort_by_key(|(moment, _)| *moment);
    errors.sort_by_key(|error| error.moment);
    History {
        points,
        errors,
        end,
    }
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
    use pinfall_store::PlaceDelta;

    #[test]
    fn export_gate_requires_a_local_library() {
        assert_eq!(export_gate(true), ExportGate::Ready);
        assert_eq!(export_gate(false), ExportGate::NoLibrary);

        // 演示/单文件源没有库：入口禁用，提示必须说明原因而不是空白。
        let i18n = I18n::embedded(Language::Zh).expect("文案");
        let labels = i18n.labels();
        assert!(!labels.export.unavailable.is_empty());
        assert!(labels.export.unavailable.contains("本地库"));
    }

    #[test]
    fn export_default_name_is_canonical_heatfield() {
        // 桌面端只有一个导出动作：canonical HeatField JSON。
        let field = source::sample_field().expect("内嵌样例");
        assert_eq!(
            pinfall_export::default_file_name(&field.window, ExportFormat::Heatfield),
            "pinfall-day-20261210-heatfield.json"
        );
    }

    #[test]
    fn export_plan_keeps_cancel_silent_and_creates_no_file() {
        let dir = std::env::temp_dir().join(format!("pinfall-app-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("临时目录");
        let target = dir.join("cancelled.json");

        assert_eq!(plan_export(Ok(None)), ExportPlan::Cancelled);
        assert!(!target.exists(), "取消导出不得创建文件");
        assert_eq!(
            plan_export(Err("dialog failed".to_owned())),
            ExportPlan::Failed("dialog failed".to_owned())
        );
        assert_eq!(
            plan_export(Ok(Some(target.clone()))),
            ExportPlan::Ready(target.clone())
        );
        assert!(!target.exists(), "仅选定路径时也不得写文件");

        std::fs::remove_dir_all(dir).expect("清理临时目录");
    }

    #[test]
    fn export_notice_reports_path_on_success_and_detail_on_failure() {
        let i18n = I18n::embedded(Language::Zh).expect("文案");
        let labels = i18n.labels();
        let success = export_notice(labels, Ok(PathBuf::from("D:/out/pinfall.png")));
        assert!(success.contains("已导出"), "{success}");
        assert!(success.contains("pinfall.png"), "{success}");
        assert!(!success.contains('{'), "模板占位必须全部替换：{success}");

        let failure = export_notice(labels, Err("disk full".to_owned()));
        assert!(failure.contains("导出失败"), "{failure}");
        assert!(failure.contains("disk full"), "{failure}");
    }

    #[test]
    fn menu_labels_cover_the_four_items() {
        for language in [Language::Zh, Language::En] {
            let i18n = I18n::embedded(language).expect("文案");
            let labels = i18n.labels();
            for text in [
                &labels.menu.more,
                &labels.menu.language,
                &labels.menu.compare,
                &labels.menu.compare_off,
                &labels.float.toggle,
                &labels.export.open,
            ] {
                assert!(!text.is_empty(), "{language:?} 菜单文案不可为空");
            }
            // 语言子菜单的两项来自 language.*，切换后必须仍有文案。
            for item in [Language::Zh, Language::En] {
                assert!(!labels.language_name(item).is_empty());
            }
        }
    }

    #[test]
    fn compare_summary_reports_window_pair_and_counts() {
        let i18n = I18n::embedded(Language::Zh).expect("文案");
        let labels = i18n.labels();
        let sample = source::sample_field().expect("样例");
        let after = sample.window.clone();
        let before = Window::ending_at(after.end_utc - ChronoDuration::days(1), Granularity::Day)
            .expect("前窗口");
        let delta = delta_fixture(&sample.cells[0], None, Some(0.5), 0.3);
        let diff = diff_fixture(&before, &after, delta);

        let text = compare_summary(labels, &before, &after, Some(&diff), false);
        assert!(text.contains("新增 1"), "{text}");
        assert!(text.contains("消失 0"), "{text}");
        assert!(text.contains("升温 1"), "{text}");
        assert!(text.contains("降温 0"), "{text}");
        assert!(text.contains(&format_window(labels, &before)), "{text}");
        assert!(text.contains(&format_window(labels, &after)), "{text}");
        assert!(!text.contains('{'), "模板占位必须全部替换：{text}");

        // 计算中不显示旧计数，避免把上一窗口对的数字贴到新选择上。
        assert_eq!(
            compare_summary(labels, &before, &after, Some(&diff), true),
            labels.diff.computing
        );
        assert_eq!(
            compare_summary(labels, &before, &after, None, false),
            labels.diff.computing
        );
    }

    #[test]
    fn compare_mode_toggles_and_clears_results() {
        let sample = source::sample_field().expect("样例");
        let after = sample.window.clone();
        let before = Window::ending_at(after.end_utc - ChronoDuration::days(1), Granularity::Day)
            .expect("前窗口");
        let mut state = DiffState::default();
        assert!(!state.mode, "默认不进入对比模式");

        state.open(before.clone(), after.clone());
        assert!(state.mode);
        assert_eq!(state.before.as_ref(), Some(&before));
        assert_eq!(state.after.as_ref(), Some(&after));
        state.report = DiffReport {
            diff: Some(diff_fixture(
                &before,
                &after,
                delta_fixture(&sample.cells[0], None, Some(0.5), 0.3),
            )),
        };

        // 关闭后不得残留标记（结果清空）与窗口对。
        state.close();
        assert!(!state.mode);
        assert!(state.before.is_none());
        assert!(state.after.is_none());
        assert!(state.report.diff.is_none());
        assert!(state.load.is_none());
    }

    fn delta_fixture(
        cell: &HeatCell,
        heat_before: Option<f32>,
        heat_after: Option<f32>,
        velocity_z_delta: f32,
    ) -> PlaceDelta {
        PlaceDelta {
            place: cell.place.clone(),
            name_en: cell.name_en.clone(),
            name_zh: cell.name_zh.clone(),
            heat_before,
            heat_after,
            velocity_z_before: None,
            velocity_z_after: None,
            heat_delta: heat_after.unwrap_or(0.0) - heat_before.unwrap_or(0.0),
            velocity_z_delta,
        }
    }

    fn diff_fixture(before: &Window, after: &Window, delta: PlaceDelta) -> WindowDiff {
        WindowDiff {
            before: before.clone(),
            after: after.clone(),
            top_k: DIFF_TOP_K,
            added: vec![delta.clone()],
            removed: Vec::new(),
            heated: vec![delta.clone()],
            cooled: Vec::new(),
        }
    }

    /// 演示源的日窗口，按时间升序；首尾两端足够断言「前一个可用窗口」。
    fn demo_windows() -> (DemoSource, WindowSet, Vec<Window>) {
        let source = DemoSource::new().expect("演示源");
        let windows = WindowSet::new(source.available_windows().expect("窗口列表"));
        let available = windows.active_windows().to_vec();
        (source, windows, available)
    }

    fn step_to(windows: &mut WindowSet, target: &Window) {
        while windows.current() != Some(target) {
            assert!(windows.step(-1), "必须先找到目标窗口");
        }
    }

    #[test]
    fn diff_gate_requires_library_and_two_windows() {
        assert_eq!(
            diff_gate(false, 8),
            DiffGate::NoLibrary,
            "演示源与单文件快照没有历史库"
        );
        assert_eq!(diff_gate(true, 0), DiffGate::TooFewWindows);
        assert_eq!(diff_gate(true, 1), DiffGate::TooFewWindows);
        assert_eq!(diff_gate(true, 2), DiffGate::Ready);
    }

    #[test]
    fn diff_default_pair_uses_previous_window() {
        let (_source, mut windows, available) = demo_windows();
        assert!(available.len() >= 2);

        let (before, after) =
            default_diff_pair(&available, windows.current()).expect("至少两个窗口可对比");
        assert_eq!(Some(&after), windows.current(), "后窗口默认是当前窗口");
        assert_eq!(
            Some(&before),
            available.iter().rev().nth(1),
            "前窗口默认是前一个可用窗口"
        );

        // 最早窗口没有上一窗口：不得退到后一个窗口，必须返回 None。
        let earliest = available.first().expect("窗口").clone();
        step_to(&mut windows, &earliest);
        assert_eq!(default_diff_pair(&available, windows.current()), None);

        // 中间窗口：前窗口是时间上的前一个，后窗口是当前窗口。
        let middle = available[1].clone();
        step_to(&mut windows, &middle);
        let (before, after) = default_diff_pair(&available, windows.current()).expect("可对比");
        assert_eq!(after, middle);
        assert_eq!(before, earliest);

        assert_eq!(
            default_diff_pair(&available[..1], Some(&available[0])),
            None
        );
    }

    #[test]
    fn top_bar_right_cluster_fits_allocated_width() {
        let theme = Theme::embedded().expect("主题资源");
        let sample = source::sample_field().expect("内嵌样例");
        let windows = WindowSet::new(vec![sample.window.clone()]);

        for language in [Language::En, Language::Zh] {
            let i18n = I18n::embedded(language).expect("文案资源");
            let labels = i18n.labels();
            for width in [760.0_f32, 864.0, 1084.0, 1440.0] {
                let ctx = egui::Context::default();
                if language == Language::Zh && !crate::fonts::install(&ctx) {
                    continue;
                }
                let (_, _, right) = top_bar_widths(width - f32::from(OUTER_MARGIN) * 2.0, 8.0);
                let mut measured = egui::Rect::NOTHING;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 600.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        ui.allocate_ui_with_layout(
                            vec2(right, 30.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                let bar = TopBarContext {
                                    theme: &theme,
                                    labels,
                                    windows: &windows,
                                    language,
                                    playing: false,
                                    diff_mode: false,
                                    diff_gate: DiffGate::Ready,
                                    export_gate: ExportGate::Ready,
                                };
                                let _ = PinfallApp::top_bar_right(ui, &bar);
                                measured = ui.min_rect();
                            },
                        );
                    },
                );
                output.textures_delta.clear();
                assert!(
                    measured.width() <= right + 0.5,
                    "language={language:?} width={width} 右侧簇需要 {:.1} px，只分配了 {right:.1} px",
                    measured.width()
                );
            }
        }
    }

    #[test]
    fn live_placeholder_is_not_marked_as_demo() {
        let prepared = Prepared::placeholder().expect("占位状态");
        assert!(!prepared.demo);
        assert!(prepared.origin.is_none());
        assert!(prepared.windows.current().is_some());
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

    /// 离屏渲染顶栏，断言真实控件在窄窗下不会画到窗口之外。
    ///
    /// 之前的缺陷正是「内容宽度 > 分配宽度」，纯宽度函数测不出来，
    /// 只能用 egui 实际布局后的占用矩形来判定。
    #[test]
    fn top_bar_renders_inside_narrow_width() {
        let theme = Theme::embedded().expect("主题资源");
        let sample = source::sample_field().expect("内嵌样例");
        let windows = WindowSet::new(vec![sample.window.clone()]);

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
                                    windows: &windows,
                                    language,
                                    playing: false,
                                    diff_mode: false,
                                    diff_gate: DiffGate::Ready,
                                    export_gate: ExportGate::Ready,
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
            assert!(middle > 0.0, "width={width} 中间时间轴没有宽度");
            // 右簇只剩四个图标位：给足 160–200 px，超过上限就会挤压时间轴。
            assert!(
                (160.0..=200.0).contains(&right),
                "width={width} 右侧簇宽度越界：{right}"
            );
        }
    }

    #[test]
    fn as_of_note_states_source_and_time() {
        let i18n = I18n::embedded(Language::Zh).expect("文案");
        let at = DateTime::parse_from_rfc3339("2026-12-11T13:00:00Z")
            .expect("时间")
            .with_timezone(&Utc);
        let text = as_of_text(i18n.labels(), at, "live.sqlite");
        assert!(text.contains("2026-12-11 13:00 UTC"), "{text}");
        assert!(text.contains("live.sqlite"), "{text}");
        assert!(!text.contains('{'), "模板占位必须全部替换：{text}");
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

    #[test]
    fn playback_pauses_and_clears_timer_after_navigation_failure() {
        let now = Instant::now();
        let mut playback = Playback::new();
        assert!(playback.toggle(now, true));
        finish_navigation(&mut playback, now + crate::windows::PLAYBACK_PERIOD, false);
        assert!(!playback.playing());
        assert_eq!(playback.time_until_next(now), None);
        assert!(!playback.tick(now + crate::windows::PLAYBACK_PERIOD * 2));
    }

    #[test]
    fn background_load_does_not_block_polling_while_source_is_busy() {
        let (release_sender, release_receiver) = mpsc::channel();
        let receiver = spawn_load(move || {
            release_receiver.recv().expect("释放测试加载");
            42
        });
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        release_sender.send(()).expect("释放后台线程");
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(2))
                .expect("后台结果"),
            42
        );
    }

    #[test]
    fn failed_window_load_rolls_back_selection() {
        struct MissingWindowSource {
            field: HeatField,
            missing: Window,
        }

        impl HeatFieldSource for MissingWindowSource {
            fn load(&self, window: &Window) -> pinfall_types::Result<HeatField> {
                if window == &self.field.window {
                    Ok(self.field.clone())
                } else {
                    Err(pinfall_types::Error::InvalidConfig(
                        "injected snapshot read failure".to_owned(),
                    ))
                }
            }

            fn available_windows(&self) -> pinfall_types::Result<Vec<Window>> {
                Ok(vec![self.missing.clone(), self.field.window.clone()])
            }
        }

        let field = source::sample_field().expect("样例");
        let original = field.window.clone();
        let missing =
            Window::ending_at(original.end_utc - ChronoDuration::days(1), Granularity::Day)
                .expect("前一天窗口");
        let source = MissingWindowSource { field, missing };
        let windows = WindowSet::new(source.available_windows().expect("窗口列表"));

        let (next, window) =
            prepare_window_load(&windows, |windows| windows.step(1)).expect("应尝试加载目标窗口");
        let result = source.load(&window);

        assert!(result.is_err(), "故障必须显式传给界面");
        assert_ne!(next.current(), Some(&original));
        assert_eq!(windows.current(), Some(&original), "失败前不得提交目标窗口");
    }

    #[test]
    fn successful_window_load_commits_selection() {
        let source = DemoSource::new().expect("演示源");
        let mut windows = WindowSet::new(source.available_windows().expect("窗口列表"));
        let original = windows.current().cloned().expect("当前窗口");

        let (next, window) =
            prepare_window_load(&windows, |windows| windows.step(1)).expect("应尝试加载目标窗口");
        let field = source.load(&window).expect("演示窗口可加载");
        windows = next;

        assert_ne!(windows.current(), Some(&original));
        assert_eq!(Some(&field.window), windows.current());
    }

    fn coverage_fixture(observed: u32, expected: Option<u32>) -> WindowCoverage {
        let mut coverage = WindowCoverage::empty(
            Window::ending_at(
                DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
                    .expect("时刻")
                    .with_timezone(&Utc),
                Granularity::Day,
            )
            .expect("合法窗口"),
        );
        coverage.documents = observed;
        coverage.gdelt_batches_observed = observed;
        coverage.gdelt_batches_expected = expected;
        coverage
    }

    #[test]
    fn coverage_text_distinguishes_complete_partial_and_unknown() {
        let zh = I18n::embedded(Language::Zh).expect("中文文案");
        let en = I18n::embedded(Language::En).expect("英文文案");
        let (zh, en) = (zh.labels(), en.labels());

        let complete = coverage_fixture(96, Some(96));
        assert_eq!(
            coverage_state(Some(&complete)),
            CoverageState::Complete {
                observed: 96,
                expected: 96
            }
        );
        assert_eq!(
            coverage_text(zh, Some(&complete)),
            "覆盖完整 · GDELT 批次 96/96"
        );
        assert!(coverage_text(en, Some(&complete)).starts_with("Coverage complete"));

        let partial = coverage_fixture(2, Some(96));
        assert_eq!(
            coverage_state(Some(&partial)),
            CoverageState::Partial {
                observed: 2,
                expected: 96
            }
        );
        let text = coverage_text(zh, Some(&partial));
        assert_eq!(text, "部分覆盖 · GDELT 批次 2/96");
        assert!(!text.contains('{'), "模板占位必须全部替换：{text}");
        assert!(coverage_text(en, Some(&partial)).starts_with("Partial coverage"));

        // 无 GDELT 文档（旧库/文件源）与真正的「没有覆盖信息」都必须落到未知。
        let unknown = coverage_fixture(0, None);
        assert_eq!(coverage_state(Some(&unknown)), CoverageState::Unknown);
        assert_eq!(coverage_text(zh, Some(&unknown)), zh.stats.coverage_unknown);
        assert_eq!(coverage_text(zh, None), zh.stats.coverage_unknown);
        assert!(coverage_text(en, None).starts_with("Coverage unknown"));
        assert_ne!(
            coverage_text(zh, None),
            coverage_text(zh, Some(&complete)),
            "未知不得显示成完整"
        );
    }

    #[test]
    fn successful_window_load_commits_coverage_with_the_window() {
        let source = DemoSource::new().expect("演示源");
        let mut windows = WindowSet::new(source.available_windows().expect("窗口列表"));
        let original = windows.current().cloned().expect("当前窗口");
        let previous = Some(coverage_fixture(2, Some(96)));
        let mut coverage = previous.clone();

        let (next, window) =
            prepare_window_load(&windows, |windows| windows.step(1)).expect("应尝试加载目标窗口");
        let field = source.load(&window).expect("演示窗口可加载");
        let fresh = coverage_fixture(96, Some(96));
        let committed = apply_window_load(
            &mut windows,
            &mut coverage,
            next,
            Ok((field, Some(fresh.clone()))),
        )
        .expect("加载成功必须提交");

        assert_ne!(windows.current(), Some(&original));
        assert_eq!(Some(&committed.window), windows.current());
        assert_eq!(coverage, Some(fresh), "覆盖摘要必须随窗口一起更新");
        assert_ne!(coverage, previous);
    }

    #[test]
    fn failed_window_load_keeps_the_previous_coverage() {
        let source = DemoSource::new().expect("演示源");
        let mut windows = WindowSet::new(source.available_windows().expect("窗口列表"));
        let original = windows.current().cloned().expect("当前窗口");
        let previous = coverage_fixture(2, Some(96));
        let mut coverage = Some(previous.clone());

        let (next, _) =
            prepare_window_load(&windows, |windows| windows.step(1)).expect("应尝试加载目标窗口");
        assert_ne!(next.current(), Some(&original));
        let detail = apply_window_load(
            &mut windows,
            &mut coverage,
            next,
            Err(pinfall_types::Error::InvalidConfig(
                "injected snapshot read failure".to_owned(),
            )),
        )
        .expect_err("加载失败必须回滚");

        assert!(
            detail.contains("injected snapshot read failure"),
            "{detail}"
        );
        assert_eq!(windows.current(), Some(&original), "失败不得提交目标窗口");
        assert_eq!(coverage, Some(previous), "失败必须保留旧覆盖摘要");
    }

    #[test]
    fn load_with_coverage_reports_unknown_for_sources_without_documents() {
        let source = DemoSource::new().expect("演示源");
        let window = source.sample_window().clone();
        let (field, coverage) = load_with_coverage(&source, &window).expect("演示窗口可加载");

        assert_eq!(field.window, window);
        assert_eq!(coverage, None, "没有文档库的来源不得声称覆盖可判定");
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
        // 右下越界：贴住右下内边，浮窗整体仍可见。
        assert_eq!(
            clamp_float_to_work_area(pos2(9000.0, 9000.0), size, 1.0, work),
            pos2(1640.0, 912.0)
        );
        // 完全在内部：位置不变。
        assert_eq!(
            clamp_float_to_work_area(pos2(640.0, 480.0), size, 1.0, work),
            pos2(640.0, 480.0)
        );
        // 150% 缩放：逻辑点与物理像素按比例换算后再夹取。
        assert_eq!(
            clamp_float_to_work_area(pos2(2000.0, 50.0), size, 2.0, [0, 0, 3840, 2160]),
            pos2(1640.0, 50.0)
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
    fn history_x_uses_elapsed_time_instead_of_point_index() {
        let rect = egui::Rect::from_min_size(pos2(10.0, 20.0), vec2(700.0, 76.0));
        let start = Utc::now();
        let end = start + ChronoDuration::days(7);
        assert_eq!(time_axis_x(rect, start, end, start), rect.left());
        assert_eq!(
            time_axis_x(rect, start, end, start + ChronoDuration::hours(84)),
            rect.center().x
        );
        assert_eq!(time_axis_x(rect, start, end, end), rect.right());
    }

    #[test]
    fn history_preserves_failed_window_as_a_gap() {
        struct GapSource {
            fields: Vec<HeatField>,
            missing: Window,
        }

        impl HeatFieldSource for GapSource {
            fn load(&self, window: &Window) -> pinfall_types::Result<HeatField> {
                if window == &self.missing {
                    return Err(pinfall_types::Error::InvalidConfig(
                        "injected digest mismatch".to_owned(),
                    ));
                }
                self.fields
                    .iter()
                    .find(|field| &field.window == window)
                    .cloned()
                    .ok_or_else(|| {
                        pinfall_types::Error::InvalidConfig("unexpected window".to_owned())
                    })
            }

            fn available_windows(&self) -> pinfall_types::Result<Vec<Window>> {
                Ok(self
                    .fields
                    .iter()
                    .map(|field| field.window.clone())
                    .chain(std::iter::once(self.missing.clone()))
                    .collect())
            }
        }

        let sample = source::sample_field().expect("样例");
        let place = sample.cells[0].place.clone();
        let latest = sample.window.clone();
        let middle = Window::ending_at(latest.end_utc - ChronoDuration::days(1), Granularity::Day)
            .expect("中间窗口");
        let earliest =
            Window::ending_at(latest.end_utc - ChronoDuration::days(2), Granularity::Day)
                .expect("最早窗口");
        let mut first_field = sample.clone();
        first_field.window = earliest.clone();
        let source = GapSource {
            fields: vec![first_field, sample],
            missing: middle.clone(),
        };
        let windows = vec![earliest.clone(), middle.clone(), latest.clone()];

        let history = build_history(&source, &windows, &place, latest.end_utc);
        assert_eq!(history.points.len(), 3, "失败窗口不得从时间轴删除");
        assert_eq!(history.points[0].0, earliest.end_utc);
        assert_eq!(history.points[1], (middle.end_utc, None));
        assert_eq!(history.points[2].0, latest.end_utc);
        assert_eq!(history.errors.len(), 1);
        assert_eq!(history.errors[0].moment, middle.end_utc);
        assert!(history.errors[0].message.contains("digest mismatch"));
    }

    #[test]
    fn history_filters_then_uses_one_ordered_batch() {
        struct BatchSource {
            fields: Vec<HeatField>,
            missing: Window,
            batches: std::sync::atomic::AtomicUsize,
            loads: std::sync::atomic::AtomicUsize,
            requested: std::sync::Mutex<Vec<Window>>,
        }

        impl HeatFieldSource for BatchSource {
            fn load(&self, _window: &Window) -> pinfall_types::Result<HeatField> {
                self.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(pinfall_types::Error::InvalidConfig(
                    "history bypassed load_many".to_owned(),
                ))
            }

            fn load_many(&self, windows: &[Window]) -> Vec<pinfall_types::Result<HeatField>> {
                self.batches
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.requested
                    .lock()
                    .expect("记录批量窗口")
                    .extend_from_slice(windows);
                windows
                    .iter()
                    .map(|window| {
                        if window == &self.missing {
                            return Err(pinfall_types::Error::InvalidConfig(
                                "injected batch failure".to_owned(),
                            ));
                        }
                        self.fields
                            .iter()
                            .find(|field| &field.window == window)
                            .cloned()
                            .ok_or_else(|| {
                                pinfall_types::Error::InvalidConfig(
                                    "unexpected batch window".to_owned(),
                                )
                            })
                    })
                    .collect()
            }

            fn available_windows(&self) -> pinfall_types::Result<Vec<Window>> {
                Ok(self
                    .fields
                    .iter()
                    .map(|field| field.window.clone())
                    .chain(std::iter::once(self.missing.clone()))
                    .collect())
            }
        }

        let sample = source::sample_field().expect("样例");
        let place = sample.cells[0].place.clone();
        let latest = sample.window.clone();
        let middle = Window::ending_at(latest.end_utc - ChronoDuration::days(1), Granularity::Day)
            .expect("中间窗口");
        let earliest =
            Window::ending_at(latest.end_utc - ChronoDuration::days(2), Granularity::Day)
                .expect("最早窗口");
        let outside =
            Window::ending_at(latest.end_utc - ChronoDuration::days(29), Granularity::Day)
                .expect("范围外窗口");
        let future = Window::ending_at(latest.end_utc + ChronoDuration::days(1), Granularity::Day)
            .expect("未来窗口");
        let mut first_field = sample.clone();
        first_field.window = earliest.clone();
        let source = BatchSource {
            fields: vec![first_field, sample],
            missing: middle.clone(),
            batches: std::sync::atomic::AtomicUsize::new(0),
            loads: std::sync::atomic::AtomicUsize::new(0),
            requested: std::sync::Mutex::new(Vec::new()),
        };
        let windows = vec![
            latest.clone(),
            outside,
            earliest.clone(),
            future,
            middle.clone(),
        ];

        let history = build_history(&source, &windows, &place, latest.end_utc);
        assert_eq!(
            source.batches.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "历史必须只调用一次批量读取"
        );
        assert_eq!(
            source.loads.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "历史不得退回逐窗口读取"
        );
        assert_eq!(
            *source.requested.lock().expect("读取批量窗口"),
            vec![latest.clone(), earliest.clone(), middle.clone()],
            "过滤后必须保持请求顺序"
        );
        assert_eq!(history.points.len(), 3);
        assert_eq!(history.points[0].0, earliest.end_utc);
        assert_eq!(history.points[1], (middle.end_utc, None));
        assert_eq!(history.points[2].0, latest.end_utc);
        assert_eq!(history.errors.len(), 1);
        assert_eq!(history.errors[0].moment, middle.end_utc);
        assert!(history.errors[0].message.contains("batch failure"));
    }

    #[test]
    fn history_only_reads_available_windows() {
        let source = DemoSource::new().expect("演示源");
        let place = source::sample_field()
            .expect("样例")
            .cells
            .first()
            .expect("至少一个地点")
            .place
            .clone();
        let windows = source.available_windows().expect("窗口");
        let day_windows: Vec<Window> = windows
            .into_iter()
            .filter(|window| window.granularity == Granularity::Day)
            .collect();
        let end = day_windows.last().expect("日窗口").end_utc;
        let history = build_history(&source, &day_windows, &place, end);
        assert!(!history.points.is_empty());
        assert!(history.errors.is_empty());
        assert!(history.points.iter().any(|(_, heat)| heat.is_some()));
    }
}
