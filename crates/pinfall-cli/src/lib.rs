//! Pinfall 命令行入口：collect/build/export/replay/diff/bench（Session S8）。
//!
//! 设计约定：
//!
//! - 日志写入文件，stderr 默认只报警告，`--verbose` 才显示 INFO；
//! - `build`/`bench`/`replay` 默认使用编译期嵌入的离线夹具；`--live` 会把 S1–S4
//!   的真实实现注入流水线（来源配置见 `docs/sources.md`），不伪造数据；
//! - 退出码：0 成功、1 运行错误、2 参数错误、3 验证失败（回放摘要不一致）。

pub mod export;
pub mod live;
pub mod logging;
pub mod source_report;
pub mod window;

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDateTime, Utc};
use clap::{Args, Parser, Subcommand, ValueEnum};
use pinfall_pipeline::{Cassette, baseline_from_store};
use pinfall_store::{
    DocumentInput, Store, StoreError, clear_read_only_copies, default_snapshot_dir,
};
use pinfall_types::{Baseline, Granularity, HeatConfig, Window, to_canonical_json_pretty};

/// CLI 错误。
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("流水线错误：{0}")]
    Pipeline(#[from] pinfall_pipeline::PipelineError),

    #[error("存储错误：{0}")]
    Store(#[from] pinfall_store::StoreError),

    #[error("契约错误：{0}")]
    Contract(#[from] pinfall_types::Error),

    #[error("采集错误：{0}")]
    Ingest(#[from] pinfall_ingest::IngestError),

    #[error("地理错误：{0}")]
    Geo(#[from] pinfall_geo::GeoError),

    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),

    #[error("JSON 错误：{0}")]
    Json(#[from] serde_json::Error),

    #[error("时间解析错误：{0}")]
    Time(#[from] chrono::ParseError),

    #[error("窗口解析错误：{0}")]
    Window(#[from] window::WindowParseError),

    #[error("CSV 错误：{0}")]
    Csv(#[from] csv::Error),

    #[error("PNG 错误：{0}")]
    Png(#[from] png::EncodingError),

    #[error("离线夹具错误：{0}")]
    Cassette(#[from] pinfall_pipeline::CassetteError),

    #[error("导出错误：{0}")]
    Export(String),

    #[error("参数错误：{0}")]
    Usage(String),

    #[error("数据清除未完成：{0}")]
    Clear(String),

    #[error("尚未链接的阶段实现：{0}")]
    StageUnavailable(&'static str),

    #[error("验证失败：{0}")]
    Verification(String),
}

/// 命令行参数。
#[derive(Debug, Parser)]
#[command(
    name = "pinfall",
    bin_name = "pinfall",
    version,
    about = "Pinfall 离线新闻热度流水线：采集→快照→查询→导出"
)]
pub struct Cli {
    /// SQLite 数据库路径。
    #[arg(long, global = true, default_value = "data/pinfall.sqlite")]
    pub db: PathBuf,

    /// 日志目录；默认 `data/logs`。
    #[arg(long, global = true)]
    pub log_dir: Option<PathBuf>,

    /// 同时把 INFO 日志输出到 stderr。
    #[arg(long, global = true)]
    pub verbose: bool,

    #[command(subcommand)]
    pub command: Command,
}

/// 子命令。
#[derive(Debug, Subcommand)]
pub enum Command {
    /// 只执行采集：读取离线夹具并写入 documents 表。
    Collect(CollectArgs),
    /// 全量构建并保存快照。
    Build(BuildArgs),
    /// 从已保存快照导出。
    Export(ExportArgs),
    /// 用离线夹具回放指定窗口并校验摘要。
    Replay(ReplayArgs),
    /// 比较两个窗口。
    Diff(DiffArgs),
    /// 基准测试：重复构建并校验字节一致性。
    Bench(BenchArgs),
    /// 清除当前数据库、生成的快照镜像与 CLI 日志；保留导出和桌面设置。
    Clear(ClearArgs),
}

/// `--live` 的采集清单预设。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SourcePreset {
    /// 完整内置清单：42 个 RSS + GDELT GKG（共 43 个），10 秒超时、8 路并发、
    /// `deadline_secs=600`、不重试、单源失败不中止；按日窗口会下载当天全部批次。
    Full,
    /// 桌面默认：20 个 RSS，5 秒超时、4 路并发、45 秒采集截止、不重试、不含 GDELT。
    /// （桌面父进程另有 60 秒 kill 兜底，见 `pinfall-app` 的 `refresh::BUDGET`。）
    App,
}

/// 离线/线上模式开关。
#[derive(Debug, Args)]
pub struct OfflineArgs {
    /// 使用编译期嵌入的离线夹具。
    #[arg(long)]
    pub offline: bool,

    /// 从指定 JSON 文件加载离线夹具。
    #[arg(long)]
    pub cassette: Option<PathBuf>,

    /// 要求线上实现：把 S1–S4 注入流水线，直接访问配置中的公开来源。
    #[arg(long)]
    pub live: bool,

    /// 采集配置（JSON）；仅 `--live` 使用，省略时取 `PINFALL_SOURCES` 或预设。
    #[arg(long)]
    pub sources: Option<PathBuf>,

    /// 采集清单预设；`--sources` 或 `PINFALL_SOURCES` 优先。
    #[arg(long, value_enum, default_value = "full")]
    pub sources_preset: SourcePreset,
}

/// 构建参数。
#[derive(Debug, Args)]
pub struct BuildArgs {
    /// 窗口粒度。
    #[arg(long, value_enum)]
    pub window: GranularityArg,

    /// 窗口右边界（RFC3339）；离线模式必须与夹具窗口一致。
    #[arg(long)]
    pub end: Option<String>,

    /// 单次最多采集条数。
    #[arg(long)]
    pub limit: Option<usize>,

    #[command(flatten)]
    pub offline: OfflineArgs,
}

/// 采集参数。
#[derive(Debug, Args)]
pub struct CollectArgs {
    /// 起始时刻（RFC3339）；默认取夹具窗口起点。
    #[arg(long)]
    pub since: Option<String>,

    /// 单次最多采集条数。
    #[arg(long, default_value_t = 500)]
    pub limit: usize,

    #[command(flatten)]
    pub offline: OfflineArgs,
}

/// 导出参数。
#[derive(Debug, Args)]
pub struct ExportArgs {
    /// 窗口表达式；省略时导出最新快照。
    #[arg(long)]
    pub window: Option<String>,

    /// 导出格式。
    #[arg(long, value_enum)]
    pub format: export::ExportFormat,

    /// 输出路径或目录；省略时写入当前目录。
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// PNG 使用的地图资产；省略时使用编译期内嵌的默认资产。
    #[arg(long)]
    pub grid: Option<PathBuf>,
}

/// 回放参数。
#[derive(Debug, Args)]
pub struct ReplayArgs {
    /// 回放范围起点（窗口表达式）。
    #[arg(long)]
    pub from: String,

    /// 回放范围终点（窗口表达式）。
    #[arg(long)]
    pub to: String,

    /// 单次最多采集条数。
    #[arg(long)]
    pub limit: Option<usize>,

    #[command(flatten)]
    pub offline: OfflineArgs,
}

/// 差异参数。
#[derive(Debug, Args)]
pub struct DiffArgs {
    /// 前窗口表达式。
    pub w1: String,

    /// 后窗口表达式。
    pub w2: String,

    /// 每个列表保留的条数。
    #[arg(long, default_value_t = 10)]
    pub top: usize,

    /// 输出 canonical JSON 而不是表格。
    #[arg(long)]
    pub json: bool,
}

/// 基准参数。
#[derive(Debug, Args)]
pub struct BenchArgs {
    /// 重复次数。
    #[arg(long, default_value_t = 10)]
    pub iterations: usize,

    #[command(flatten)]
    pub offline: OfflineArgs,
}

/// 本地数据清除参数。
#[derive(Debug, Args)]
pub struct ClearArgs {
    /// 确认永久删除；不提供时不修改任何文件。
    #[arg(long)]
    pub yes: bool,
}

/// 窗口粒度参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum GranularityArg {
    /// 日。
    Day,
    /// 周。
    Week,
    /// 月。
    Month,
}

impl GranularityArg {
    const fn types(self) -> Granularity {
        match self {
            Self::Day => Granularity::Day,
            Self::Week => Granularity::Week,
            Self::Month => Granularity::Month,
        }
    }
}

/// 进程入口：解析、初始化日志、分发，返回退出码。
pub fn main_entry<I, T>(args: I) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            let _ = err.print();
            return u8::try_from(err.exit_code()).unwrap_or(2);
        }
    };
    // clear 必须能删除日志自身，因此它不初始化全局日志 writer。
    let _guard = if matches!(&cli.command, Command::Clear(_)) {
        None
    } else {
        match logging::init(cli.log_dir.as_deref(), cli.verbose) {
            Ok(guard) => Some(guard),
            Err(error) => {
                eprintln!("错误：日志初始化失败：{error}");
                return 1;
            }
        }
    };
    match dispatch(cli) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("错误：{err}");
            tracing::error!(error = %err, "命令失败");
            match err {
                CliError::Verification(_) => 3,
                _ => 1,
            }
        }
    }
}

/// 供测试与嵌入调用的解析 + 分发入口（不初始化日志）。
pub fn run_args<I, T>(args: I) -> Result<(), CliError>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = Cli::try_parse_from(args).map_err(|err| CliError::Usage(err.to_string()))?;
    dispatch(cli)
}

/// 单 exe 分派的内部标记：GUI 壳用 `--internal-cli` 重新执行自身来采集。
///
/// 它只用于「这组参数属于 CLI」的判定，交给 clap 之前一定会被剥掉，
/// 因此不属于任何子命令语义，也不会出现在 `--help` 里。
pub const INTERNAL_CLI_FLAG: &str = "--internal-cli";

/// 全部子命令名，与 [`Command`] 的 clap 命名保持一致。
///
/// 单 exe 分派靠它判断「首个参数是不是子命令」；新增子命令时必须同步这里，
/// 否则 `pinfall-app.exe <新子命令>` 会被当成 GUI 启动。
pub const SUBCOMMANDS: [&str; 7] = [
    "collect", "build", "export", "replay", "diff", "bench", "clear",
];

/// 这组进程参数（含 argv[0]）是否应交给 CLI 而不是 GUI。
///
/// 两条路径：
///
/// - 参数里出现 [`INTERNAL_CLI_FLAG`]：GUI 自 spawn 的采集子进程；
/// - 首个非程序参数就是已知子命令：终端里的 `pinfall-app.exe build ...`。
///
/// GUI 的 `--demo`/`--db`/`--live` 与 `--help` 都不满足这两条，仍然走桌面壳。
pub fn wants_cli(args: &[OsString]) -> bool {
    if args
        .iter()
        .skip(1)
        .any(|arg| is_internal_cli(arg.as_os_str()))
    {
        return true;
    }
    args.get(1).is_some_and(|first| {
        SUBCOMMANDS
            .iter()
            .any(|name| first.as_os_str() == OsStr::new(name))
    })
}

/// 把进程参数直接交给 CLI：剥掉内部标记，保留 argv[0] 作为 clap 的程序名。
pub fn main_entry_from_process(args: Vec<OsString>) -> u8 {
    main_entry(cli_args_from_process(args))
}

/// 进程参数 → CLI 参数：argv[0] 原样保留，其余参数里的内部标记全部剥掉。
fn cli_args_from_process(args: Vec<OsString>) -> Vec<OsString> {
    let mut program = OsString::from("pinfall");
    let mut rest = Vec::with_capacity(args.len());
    for (index, arg) in args.into_iter().enumerate() {
        if index == 0 {
            program = arg;
        } else if !is_internal_cli(arg.as_os_str()) {
            rest.push(arg);
        }
    }
    std::iter::once(program).chain(rest).collect()
}

/// 参数是否为内部 CLI 标记。
fn is_internal_cli(arg: &OsStr) -> bool {
    arg == OsStr::new(INTERNAL_CLI_FLAG)
}

/// 分发子命令。
pub fn dispatch(cli: Cli) -> Result<(), CliError> {
    let Cli {
        db,
        log_dir,
        verbose: _,
        command,
    } = cli;
    match command {
        Command::Collect(args) => run_collect(&db, args),
        Command::Build(args) => run_build(&db, args),
        Command::Export(args) => run_export(&db, args),
        Command::Replay(args) => run_replay(&db, args),
        Command::Diff(args) => run_diff(&db, args),
        Command::Bench(args) => run_bench(args),
        Command::Clear(args) => run_clear(&db, log_dir.as_deref(), args),
    }
}

fn resolve_cassette(offline: &OfflineArgs, default_offline: bool) -> Result<Cassette, CliError> {
    if offline.live {
        return Err(CliError::StageUnavailable(
            "replay/bench 只做离线回放；请在 collect/build 上使用 --live",
        ));
    }
    if let Some(path) = &offline.cassette {
        let text = std::fs::read_to_string(path)?;
        return Ok(Cassette::from_json(&text)?);
    }
    if offline.offline || default_offline {
        return Ok(Cassette::embedded()?);
    }
    Err(CliError::StageUnavailable(
        "该命令需要 --offline、--cassette <file> 或 --live",
    ))
}

fn resolve_build_window(
    cassette: &Cassette,
    granularity: Granularity,
    end: Option<&str>,
) -> Result<Window, CliError> {
    let fixture = cassette.window().clone();
    if fixture.granularity != granularity {
        return Err(CliError::Usage(format!(
            "离线夹具窗口为 {}（{}），与 --window {} 不符",
            fixture.granularity.slug(),
            window_label(&fixture),
            granularity.slug()
        )));
    }
    match end {
        None => Ok(fixture),
        Some(raw) => {
            let end = DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc);
            let requested = Window::ending_at(end, granularity)?;
            if requested != fixture {
                return Err(CliError::Usage(format!(
                    "离线夹具窗口为 {}，与 --end 推导的 {} 不符",
                    window_label(&fixture),
                    window_label(&requested)
                )));
            }
            Ok(requested)
        }
    }
}

fn run_build(db: &Path, args: BuildArgs) -> Result<(), CliError> {
    let config = HeatConfig::load_embedded()?;
    let store = Store::open(db)?;
    let (pipeline, window) = if args.offline.live {
        let pipeline =
            live::pipeline(args.offline.sources.as_deref(), args.offline.sources_preset)?;
        let window = live_window(args.end.as_deref(), args.window.types())?;
        (pipeline, window)
    } else {
        let cassette = resolve_cassette(&args.offline, true)?;
        let window = resolve_build_window(&cassette, args.window.types(), args.end.as_deref())?;
        (cassette.pipeline(), window)
    };
    let baseline = baseline_from_store(&store, &window, &config)?;
    let output = pipeline.build_and_store(
        &store,
        &window,
        &config,
        baseline,
        args.limit.unwrap_or(usize::MAX),
    )?;
    let snapshot = store.snapshot(&window)?;
    println!(
        "window={} docs={} cells={} keywords={} digest={}",
        window_label(&window),
        output.documents.len(),
        output.field.cells.len(),
        output.field.keywords.len(),
        snapshot.digest
    );
    print_source_summary(&output.source_statuses);
    // 桌面壳不解析上面的文本输出：把同一份逐源状态写成 `<db>.sources.json` 旁车文件。
    // 只有线上构建才写——离线夹具的来源状态描述不了桌面正在看的那个库。
    if args.offline.live {
        write_source_report(&store, db, &output)?;
    }
    Ok(())
}

/// 把本轮逐源状态写进机读旁车文件（`<db>.sources.json`）。
///
/// 写失败只告警：快照已经落库，不能因为一个给界面看的旁车文件把成功构建变成失败。
/// 桌面壳读不到文件时显示「未知」而不是猜一个数字。
fn write_source_report(
    store: &Store,
    db: &Path,
    output: &pinfall_pipeline::BuildOutput,
) -> Result<(), CliError> {
    let stored_at = store.stored_at(&output.window)?;
    let report = source_report::SourceReport::from_statuses(
        &output.source_statuses,
        &output.window,
        stored_at,
        Utc::now(),
    );
    match report.write_to(db) {
        Ok(path) => tracing::info!(path = %path.display(), "来源状态已写出"),
        Err(error) => tracing::warn!(
            error = %error,
            path = %source_report::SourceReport::path_for(db).display(),
            "来源状态旁车文件写出失败，界面将显示未知"
        ),
    }
    Ok(())
}

/// 采集汇总：一次性说清「多少源可用、多少失败/超时/取消」，并逐条列出非成功来源。
///
/// partial 语义下快照仍会产出，因此这条汇总就是判断本次数据到底有多可信的唯一
/// 可见证据；失败来源逐条列出，不做静默截断。
fn print_source_summary(statuses: &[pinfall_pipeline::SourceStatus]) {
    let summary = format_source_summary(statuses);
    if !summary.is_empty() {
        print!("{summary}");
    }
}

/// 把每源状态渲染成可断言的文本（`print_source_summary` 只负责输出）。
fn format_source_summary(statuses: &[pinfall_pipeline::SourceStatus]) -> String {
    use pinfall_pipeline::SourceOutcome;

    if statuses.is_empty() {
        return String::new();
    }
    let mut ok = 0usize;
    let mut failed = 0usize;
    let mut timed_out = 0usize;
    let mut cancelled = 0usize;
    for status in statuses {
        match status.outcome {
            SourceOutcome::Succeeded { .. } => ok += 1,
            SourceOutcome::Failed { .. } => failed += 1,
            SourceOutcome::TimedOut => timed_out += 1,
            SourceOutcome::Cancelled => cancelled += 1,
        }
    }
    let mut out = format!(
        "sources={} ok={ok} failed={failed} timeout={timed_out} cancelled={cancelled}\n",
        statuses.len()
    );
    for status in statuses {
        match &status.outcome {
            SourceOutcome::Succeeded { .. } => {}
            SourceOutcome::Failed { error } => {
                out.push_str(&format!(
                    "  source={} status=failed detail={error}\n",
                    status.source
                ));
            }
            SourceOutcome::TimedOut => {
                out.push_str(&format!("  source={} status=timeout\n", status.source));
            }
            SourceOutcome::Cancelled => {
                out.push_str(&format!("  source={} status=cancelled\n", status.source));
            }
        }
    }
    out
}

/// 线上模式的窗口：只构建已闭合窗口。
///
/// 未显式给 `--end` 时取 `floor(now, granularity)`；显式给出但未对齐到窗口边界
/// （或对应窗口尚未闭合）时硬失败，并给出可直接使用的对齐值，绝不静默下取整。
fn live_window(end: Option<&str>, granularity: Granularity) -> Result<Window, CliError> {
    let now = Utc::now();
    let end = match end {
        Some(raw) => {
            let parsed = DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc);
            let aligned = granularity
                .floor(parsed)
                .ok_or_else(|| CliError::Usage("--live 只支持 day/week/month 粒度".to_owned()))?;
            if aligned != parsed {
                return Err(CliError::Usage(format!(
                    "--end {raw} 未对齐到 {} 窗口边界；请改用 {}",
                    granularity.slug(),
                    aligned.to_rfc3339()
                )));
            }
            if parsed > now {
                return Err(CliError::Usage(format!(
                    "--end {raw} 对应的窗口尚未闭合，只构建已闭合窗口"
                )));
            }
            parsed
        }
        None => granularity
            .floor(now)
            .ok_or_else(|| CliError::Usage("--live 只支持 day/week/month 粒度".to_owned()))?,
    };
    Ok(Window::ending_at(end, granularity)?)
}

fn run_collect(db: &Path, args: CollectArgs) -> Result<(), CliError> {
    let store = Store::open(db)?;
    let (pipeline, since) = if args.offline.live {
        let pipeline =
            live::pipeline(args.offline.sources.as_deref(), args.offline.sources_preset)?;
        let since = match &args.since {
            Some(raw) => DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc),
            None => Utc::now() - chrono::Duration::hours(24),
        };
        (pipeline, since)
    } else {
        let cassette = resolve_cassette(&args.offline, false)?;
        let since = match &args.since {
            Some(raw) => DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc),
            None => cassette.window().start_utc,
        };
        (cassette.pipeline(), since)
    };
    let raw = pipeline.collect(since, args.limit)?;
    let pairs = pipeline.normalize_with_raw(&raw)?;
    let normalized: Vec<_> = pairs.iter().map(|(_, document)| document.clone()).collect();
    let anchored = pipeline.anchor(&normalized)?;
    let inputs: Vec<DocumentInput<'_>> = anchored
        .iter()
        .enumerate()
        .map(|(index, document)| DocumentInput {
            raw: &pairs[index].0,
            normalized: &pairs[index].1,
            anchored: document,
        })
        .collect();
    let saved = store.save_documents(&inputs)?;
    println!("collected={} saved={}", raw.len(), saved);
    Ok(())
}

fn run_export(db: &Path, args: ExportArgs) -> Result<(), CliError> {
    let store = Store::open(db)?;
    let window =
        match &args.window {
            Some(raw) => window::parse_window(raw)?,
            None => store.windows()?.last().cloned().ok_or_else(|| {
                CliError::Usage("数据库中没有快照，先运行 pinfall build".to_owned())
            })?,
        };
    let path = export::export(
        &store,
        &window,
        args.format,
        args.out.as_deref(),
        args.grid.as_deref(),
    )?;
    println!("{}", path.display());
    Ok(())
}

fn run_replay(db: &Path, args: ReplayArgs) -> Result<(), CliError> {
    let cassette = resolve_cassette(&args.offline, true)?;
    let from = window::parse_window(&args.from)?;
    let to = window::parse_window(&args.to)?;
    let fixture = cassette.window().clone();
    if fixture.start_utc < from.start_utc || fixture.end_utc > to.end_utc {
        return Err(CliError::Usage(format!(
            "离线夹具窗口 {} 不在回放范围 {}..{} 内",
            window_label(&fixture),
            window_label(&from),
            window_label(&to)
        )));
    }

    let store = Store::open(db)?;
    let previous = match store.snapshot(&fixture) {
        Ok(snapshot) => Some(snapshot.digest),
        Err(StoreError::SnapshotMissing(_)) => None,
        Err(err) => return Err(err.into()),
    };
    let config = HeatConfig::load_embedded()?;
    let pipeline = cassette.pipeline();
    let baseline = baseline_from_store(&store, &fixture, &config)?;
    let output = pipeline.build_and_store(
        &store,
        &fixture,
        &config,
        baseline,
        args.limit.unwrap_or(usize::MAX),
    )?;
    let digest = store.snapshot(&fixture)?.digest;
    if let Some(previous) = previous
        && previous != digest
    {
        return Err(CliError::Verification(format!(
            "窗口 {} 回放摘要不一致：原 {previous}，新 {digest}",
            window_label(&fixture)
        )));
    }
    println!(
        "replayed={} docs={} digest={}",
        window_label(&fixture),
        output.documents.len(),
        digest
    );
    Ok(())
}

fn run_diff(db: &Path, args: DiffArgs) -> Result<(), CliError> {
    let before = window::parse_window(&args.w1)?;
    let after = window::parse_window(&args.w2)?;
    let store = Store::open(db)?;
    let diff = store.window_diff(&before, &after, args.top)?;
    if args.json {
        println!("{}", to_canonical_json_pretty(&diff)?);
    } else {
        print_diff(&diff);
    }
    Ok(())
}

fn print_diff(diff: &pinfall_store::WindowDiff) {
    println!(
        "窗口差异：{} → {}（top {}）",
        window_label(&diff.before),
        window_label(&diff.after),
        diff.top_k
    );
    let sections: [(&str, &[pinfall_store::PlaceDelta]); 4] = [
        ("新增", &diff.added),
        ("消失", &diff.removed),
        ("升温", &diff.heated),
        ("降温", &diff.cooled),
    ];
    for (title, items) in sections {
        println!("{title}：");
        if items.is_empty() {
            println!("  -");
        }
        for item in items {
            let before = item
                .heat_before
                .map_or_else(|| "-".to_owned(), |heat| format!("{heat:.4}"));
            let after = item
                .heat_after
                .map_or_else(|| "-".to_owned(), |heat| format!("{heat:.4}"));
            println!(
                "  {} {} ({}) heat {} → {}  Δz {:+.4}",
                item.name_en,
                item.name_zh,
                item.place.display_token(),
                before,
                after,
                item.velocity_z_delta
            );
        }
    }
}

fn run_bench(args: BenchArgs) -> Result<(), CliError> {
    let cassette = resolve_cassette(&args.offline, true)?;
    let config = HeatConfig::load_embedded()?;
    let store = Store::open_in_memory()?;
    let iterations = args.iterations.max(1);
    let mut durations: Vec<Duration> = Vec::with_capacity(iterations);
    let mut digests = BTreeSet::new();

    for _ in 0..iterations {
        let pipeline = cassette.pipeline();
        let started = Instant::now();
        pipeline.build_and_store(
            &store,
            cassette.window(),
            &config,
            Baseline::default(),
            usize::MAX,
        )?;
        durations.push(started.elapsed());
        digests.insert(store.snapshot(cassette.window())?.digest);
    }

    if digests.len() != 1 {
        return Err(CliError::Verification(format!(
            "基准运行产生了 {} 个不同摘要，确定性被破坏",
            digests.len()
        )));
    }

    let total: Duration = durations.iter().sum();
    let mean = total / u32::try_from(durations.len()).unwrap_or(1);
    let min = durations.iter().min().copied().unwrap_or_default();
    let max = durations.iter().max().copied().unwrap_or_default();
    let digest = digests.iter().next().cloned().unwrap_or_default();
    println!(
        "iterations={} min_ms={:.3} mean_ms={:.3} max_ms={:.3} digest={}",
        durations.len(),
        min.as_secs_f64() * 1000.0,
        mean.as_secs_f64() * 1000.0,
        max.as_secs_f64() * 1000.0,
        digest
    );
    Ok(())
}

fn run_clear(db: &Path, log_dir: Option<&Path>, args: ClearArgs) -> Result<(), CliError> {
    if !args.yes {
        return Err(CliError::Usage(
            "clear 会永久删除当前数据库、SQLite sidecar、只读临时副本、该库独立 snapshots 子目录中 Pinfall 生成的镜像与 CLI 日志；确认后请加 --yes"
                .to_owned(),
        ));
    }
    let snapshot_dir = default_snapshot_dir(db)?;

    // 先按规范源路径清理崩溃遗留的只读副本；失败时主库与其他数据保持不动。
    clear_read_only_copies(db).map_err(|error| {
        CliError::Clear(format!(
            "无法删除数据库 {} 的只读临时副本：{error}；请关闭正在查看它的应用后重试",
            db.display()
        ))
    })?;

    // 主库仍被桌面应用或其他进程占用时，先停止，避免继续删 sidecar 和镜像。
    let mut removed = match std::fs::remove_file(db) {
        Ok(()) => 1,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => {
            return Err(CliError::Clear(format!(
                "无法删除数据库 {}：{error}；请关闭正在使用它的应用后重试",
                db.display()
            )));
        }
    };
    let mut failures = Vec::new();
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = db.as_os_str().to_owned();
        sidecar.push(suffix);
        remove_clear_file(&PathBuf::from(sidecar), &mut removed, &mut failures);
    }

    match std::fs::read_dir(&snapshot_dir) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let name = entry.file_name();
                        let name = name.to_string_lossy();
                        if is_generated_snapshot_name(&name) {
                            remove_clear_file(&entry.path(), &mut removed, &mut failures);
                        }
                    }
                    Err(error) => failures.push(format!("{}：{error}", snapshot_dir.display())),
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => failures.push(format!("{}：{error}", snapshot_dir.display())),
    }

    let log_dir = log_dir.unwrap_or_else(|| Path::new("data/logs"));
    remove_clear_file(&log_dir.join("pinfall.log"), &mut removed, &mut failures);
    remove_clear_file(&log_dir.join("pinfall.log.1"), &mut removed, &mut failures);

    if !failures.is_empty() {
        return Err(CliError::Clear(format!(
            "已删除 {removed} 个文件，但以下项目失败：{}。请关闭占用程序后重试；重试不会重建数据库",
            failures.join("；")
        )));
    }
    println!("removed={removed}");
    Ok(())
}

fn is_generated_snapshot_name(name: &str) -> bool {
    if name == ".mirror-intent" || is_snapshot_mirror_name(name) {
        return true;
    }
    if let Some(suffix) = name.strip_prefix("..mirror-intent.") {
        return is_snapshot_temp_suffix(suffix);
    }
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let Some(json_end) = rest.find(".json.") else {
        return false;
    };
    is_snapshot_mirror_name(&rest[..json_end + 5]) && is_snapshot_temp_suffix(&rest[json_end + 6..])
}

fn is_snapshot_mirror_name(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix("snapshot-")
        .and_then(|name| name.strip_suffix(".json"))
    else {
        return false;
    };
    let mut parts = rest.split('-');
    let granularity = parts.next().unwrap_or_default();
    let start = parts.next().unwrap_or_default();
    let end = parts.next().unwrap_or_default();
    matches!(granularity, "day" | "week" | "month" | "custom")
        && is_compact_timestamp(start)
        && is_compact_timestamp(end)
        && parts.next().is_none()
}

fn is_compact_timestamp(value: &str) -> bool {
    if value.len() == 16 {
        return NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%SZ").is_ok();
    }
    value.len() == 26
        && value
            .bytes()
            .skip(16)
            .take(9)
            .all(|byte| byte.is_ascii_digit())
        && NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S%.9fZ").is_ok()
}

fn is_snapshot_temp_suffix(value: &str) -> bool {
    let mut parts = value.split('.');
    let pid = parts.next().unwrap_or_default();
    let sequence = parts.next().unwrap_or_default();
    !pid.is_empty()
        && pid.bytes().all(|byte| byte.is_ascii_digit())
        && !sequence.is_empty()
        && sequence.bytes().all(|byte| byte.is_ascii_digit())
        && parts.next() == Some("tmp")
        && parts.next().is_none()
}

fn remove_clear_file(path: &Path, removed: &mut usize, failures: &mut Vec<String>) {
    match std::fs::remove_file(path) {
        Ok(()) => *removed += 1,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => failures.push(format!("{}：{error}", path.display())),
    }
}

fn window_label(window: &Window) -> String {
    format!(
        "{}..{}",
        window.start_utc.to_rfc3339(),
        window.end_utc.to_rfc3339()
    )
}

#[cfg(test)]
mod live_window_tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn unaligned_end_is_rejected_with_the_aligned_value() {
        let error = live_window(Some("2026-12-11T13:45:00Z"), Granularity::Day)
            .expect_err("未对齐必须失败");
        let text = error.to_string();
        assert!(text.contains("2026-12-11T00:00:00+00:00"), "{text}");
        assert!(text.contains("未对齐"), "{text}");
    }

    #[test]
    fn aligned_past_end_builds_the_closed_window() {
        let window =
            live_window(Some("2026-12-10T00:00:00Z"), Granularity::Day).expect("已闭合窗口");
        assert_eq!(window.end_utc.to_rfc3339(), "2026-12-10T00:00:00+00:00");
        assert_eq!(window.duration(), Duration::hours(24));
    }

    #[test]
    fn future_end_is_rejected_as_not_closed() {
        let future = Granularity::Day.floor(Utc::now()).expect("日粒度") + Duration::days(2);
        let raw = future.to_rfc3339();
        let error = live_window(Some(&raw), Granularity::Day).expect_err("未来窗口必须失败");
        assert!(error.to_string().contains("尚未闭合"), "{error}");
    }

    #[test]
    fn missing_end_floors_now_to_the_granularity() {
        let window = live_window(None, Granularity::Day).expect("默认窗口");
        assert_eq!(
            Granularity::Day.floor(window.end_utc),
            Some(window.end_utc),
            "默认窗口必须对齐"
        );
        assert!(window.end_utc <= Utc::now());
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn internal_flag_routes_to_cli_from_any_position() {
        assert!(wants_cli(&args(&[
            "pinfall-app",
            "--internal-cli",
            "--db",
            "x.sqlite",
            "build"
        ])));
        assert!(wants_cli(&args(&[
            "pinfall-app",
            "build",
            "--internal-cli"
        ])));
        assert!(!wants_cli(&args(&["pinfall-app"])));
    }

    #[test]
    fn known_subcommand_first_routes_to_cli() {
        for name in SUBCOMMANDS {
            assert!(
                wants_cli(&args(&["pinfall-app", name])),
                "{name} 必须交给 CLI"
            );
        }
        // GUI 自己的参数不满足分派条件。
        for flag in ["--demo", "--live", "--db", "--help", "--internal"] {
            assert!(!wants_cli(&args(&["pinfall-app", flag])), "{flag}");
        }
        // 子命令不在首位时按 GUI 处理：GUI 的 --db 与 CLI 的 --db 语义不同。
        assert!(!wants_cli(&args(&[
            "pinfall-app",
            "--db",
            "x.sqlite",
            "build"
        ])));
    }

    #[test]
    fn internal_flag_is_stripped_and_argv0_kept() {
        let argv = args(&["pinfall-app.exe", "--internal-cli", "build", "--window"]);
        let cli = cli_args_from_process(argv);
        assert_eq!(
            cli.iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            vec![
                "pinfall-app.exe".to_owned(),
                "build".to_owned(),
                "--window".to_owned()
            ]
        );
        // 没有 argv[0] 时给 clap 一个稳定的程序名，而不是 panic。
        assert_eq!(cli_args_from_process(Vec::new()).len(), 1);
    }

    #[test]
    fn source_summary_reports_every_non_successful_source() {
        use pinfall_pipeline::{SourceOutcome, SourceStatus};
        use pinfall_types::SourceId;

        let statuses = vec![
            SourceStatus {
                source: SourceId::new("a.feed").expect("合法来源"),
                outcome: SourceOutcome::Succeeded { items: 12 },
            },
            SourceStatus {
                source: SourceId::new("b.feed").expect("合法来源"),
                outcome: SourceOutcome::Failed {
                    error: "超时".to_owned(),
                },
            },
            SourceStatus {
                source: SourceId::new("c.feed").expect("合法来源"),
                outcome: SourceOutcome::TimedOut,
            },
            SourceStatus {
                source: SourceId::new("d.feed").expect("合法来源"),
                outcome: SourceOutcome::Cancelled,
            },
        ];
        let text = format_source_summary(&statuses);
        assert!(
            text.starts_with("sources=4 ok=1 failed=1 timeout=1 cancelled=1\n"),
            "{text}"
        );
        assert!(
            text.contains("source=b.feed status=failed detail=超时"),
            "{text}"
        );
        assert!(text.contains("source=c.feed status=timeout"), "{text}");
        assert!(text.contains("source=d.feed status=cancelled"), "{text}");
        assert!(
            !text.contains("source=a.feed"),
            "成功来源不逐条刷屏：{text}"
        );
        assert_eq!(format_source_summary(&[]), "");
    }
}
