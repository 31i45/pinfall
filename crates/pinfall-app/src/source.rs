//! 数据源：演示源、文件源与本地库源。
//!
//! 三者都实现 [`HeatFieldSource`]（窗口快照）；只有本地库源额外实现
//! [`LibrarySource`]（两窗口对比，直接复用 `pinfall_store::WindowDiff` 的结果结构）。
//! 演示源只对样例窗口返回真实数据；其他窗口返回合法空场，并在界面明确提示，
//! 不伪造热度。

use std::path::{Path, PathBuf};

use chrono::{Duration, Utc};
use pinfall_export::ExportFormat;
use pinfall_store::{Store, WindowDiff};
use pinfall_types::{Granularity, GridAsset, HeatField, HeatFieldSource, Window, WindowCoverage};

use crate::error::AppError;

const SAMPLE_JSON: &str = include_str!("../../../fixtures/heatfield.v3.sample.json");

/// 本地库能力：两窗口对比与导出。
///
/// 只有本地库能回答「两个已保存窗口之间谁新增、谁消失、谁升温」，也只有本地库能给出
/// 快照摘要、来源贡献与点阵资产；演示源与单文件快照没有历史窗口与库内元信息，
/// 因此不实现它，界面据此显式禁用对比与导出入口。
pub trait LibrarySource: Send + Sync {
    /// 两个已保存窗口之间的差异，每类最多 `top_k` 条。
    fn window_diff(
        &self,
        before: &Window,
        after: &Window,
        top_k: usize,
    ) -> Result<WindowDiff, AppError>;

    /// 按 `format` 导出 `window` 到 `path`，返回实际写入路径。
    ///
    /// 导出算法全部在 `pinfall-export`，这里只负责用私有只读副本打开库并把
    /// 点阵资产传进去；UI 不复制统计或渲染逻辑。
    fn export(
        &self,
        window: &Window,
        format: ExportFormat,
        path: &Path,
        grid: Option<&GridAsset>,
    ) -> Result<PathBuf, AppError>;
}

/// 嵌入的样例热度场。
pub fn sample_field() -> Result<HeatField, AppError> {
    let field: HeatField = serde_json::from_str(SAMPLE_JSON)?;
    field.validate()?;
    Ok(field)
}

/// 演示源：样例窗口 + 前后若干空窗口，便于走查时间轴与动效。
#[derive(Debug, Clone)]
pub struct DemoSource {
    field: HeatField,
    windows: Vec<Window>,
}

impl DemoSource {
    /// 构造演示源。
    pub fn new() -> Result<Self, AppError> {
        let field = sample_field()?;
        let windows = demo_windows(&field.window);
        Ok(Self { field, windows })
    }

    /// 样例数据所属窗口。
    pub fn sample_window(&self) -> &Window {
        &self.field.window
    }
}

impl HeatFieldSource for DemoSource {
    fn load(&self, window: &Window) -> pinfall_types::Result<HeatField> {
        if window == &self.field.window {
            return Ok(self.field.clone());
        }
        if self.windows.iter().any(|candidate| candidate == window) {
            return Ok(HeatField::empty(
                window.clone(),
                self.field.algo_version.clone(),
                Utc::now(),
            ));
        }
        Err(pinfall_types::Error::InvalidConfig(format!(
            "demo source has no window starting at {}",
            window.start_utc
        )))
    }

    fn available_windows(&self) -> pinfall_types::Result<Vec<Window>> {
        Ok(self.windows.clone())
    }
}

/// 由样例窗口派生演示用的历史窗口：8 个日窗口、4 个周窗口、3 个月窗口。
fn demo_windows(sample: &Window) -> Vec<Window> {
    let end = sample.end_utc;
    let mut windows = Vec::new();
    for day in 0..8 {
        if let Ok(window) = Window::ending_at(end - Duration::days(day), Granularity::Day) {
            windows.push(window);
        }
    }
    for week in 0..4 {
        if let Ok(window) = Window::ending_at(end - Duration::weeks(week), Granularity::Week) {
            windows.push(window);
        }
    }
    for month in 0..3 {
        if let Ok(window) = Window::ending_at(end - Duration::weeks(4 * month), Granularity::Month)
        {
            windows.push(window);
        }
    }
    windows.sort_by(|a, b| {
        a.start_utc
            .cmp(&b.start_utc)
            .then_with(|| a.end_utc.cmp(&b.end_utc))
    });
    windows.dedup();
    windows
}

/// 库源：直接读取 `pinfall-cli` 写出的本地 SQLite 库。
///
/// 这是桌面端接入真实数据的正式路径：窗口列表来自库内已保存的快照，
/// 时间轴因此可以回放真实多窗口，而不是演示占位。
#[derive(Debug, Clone)]
pub struct StoreSource {
    windows: Vec<Window>,
    path: PathBuf,
}

impl StoreSource {
    /// 打开库并读取全部已保存窗口；空库是显式错误，不静默回退演示数据。
    pub fn open(path: &Path) -> Result<Self, AppError> {
        // 先区分路径不存在；私有只读副本随后保证失败路径也不会顺手建库。
        if !path.exists() {
            return Err(AppError::MissingStore(path.display().to_string()));
        }
        let store = Store::open_read_only(path)?;
        let windows = store.windows()?;
        if windows.is_empty() {
            return Err(AppError::EmptyStore(path.display().to_string()));
        }
        Ok(Self {
            windows,
            path: path.to_path_buf(),
        })
    }

    /// 来源路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn open_private_copy(&self) -> pinfall_types::Result<Store> {
        let store = Store::open_read_only(&self.path).map_err(|err| {
            pinfall_types::Error::InvalidConfig(format!("{}: {err}", self.path.display()))
        })?;
        #[cfg(all(test, debug_assertions))]
        BATCH_COPY_DIRS.with(|dirs| {
            dirs.borrow_mut().push(
                store
                    .read_only_copy_dir_for_test()
                    .expect("库源必须有私有副本")
                    .to_path_buf(),
            );
        });
        Ok(store)
    }
}

#[cfg(all(test, debug_assertions))]
thread_local! {
    static BATCH_COPY_DIRS: std::cell::RefCell<Vec<PathBuf>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl HeatFieldSource for StoreSource {
    fn load(&self, window: &Window) -> pinfall_types::Result<HeatField> {
        // 每次复制源库/WAL 并以 query_only 私有副本重开，源 DB/WAL/SHM 不交给 SQLite。
        // 外部构建完成后的修改会重新经过 canonical、摘要、版本与配置校验；文件被删除时
        // 只报错，不会重建数据库。单次复制期间不得并发写库；正常关闭删除副本，clear 补清异常遗留。
        let store = self.open_private_copy()?;
        store.load(window).map_err(|err| {
            pinfall_types::Error::InvalidConfig(format!("{}: {err}", self.path.display()))
        })
    }

    fn load_many(&self, windows: &[Window]) -> Vec<pinfall_types::Result<HeatField>> {
        if windows.is_empty() {
            return Vec::new();
        }
        // 一个历史批次只刷新一次私有副本；单次 load 仍保留逐次刷新语义。
        let store = match self.open_private_copy() {
            Ok(store) => store,
            Err(err) => {
                let message = err.to_string();
                return windows
                    .iter()
                    .map(|_| Err(pinfall_types::Error::InvalidConfig(message.clone())))
                    .collect();
            }
        };
        windows
            .iter()
            .map(|window| {
                store.load(window).map_err(|err| {
                    pinfall_types::Error::InvalidConfig(format!("{}: {err}", self.path.display()))
                })
            })
            .collect()
    }

    fn available_windows(&self) -> pinfall_types::Result<Vec<Window>> {
        Ok(self.windows.clone())
    }

    fn coverage(&self, window: &Window) -> pinfall_types::Result<Option<WindowCoverage>> {
        // 覆盖摘要按库内文档现算：同样走私有只读副本，失败必须带路径显式上报，
        // 让界面显示「未知」，而不是把读不到当成完整。
        let store = self.open_private_copy()?;
        store.coverage(window).map(Some).map_err(|err| {
            pinfall_types::Error::InvalidConfig(format!("{}: {err}", self.path.display()))
        })
    }

    fn load_with_coverage(
        &self,
        window: &Window,
    ) -> pinfall_types::Result<(HeatField, Option<WindowCoverage>)> {
        // 快照与覆盖摘要共用同一个私有只读副本：切窗只复制一次数据库，
        // 覆盖读取失败降级为「未知」，不把已读到的快照一起丢弃。
        let store = self.open_private_copy()?;
        let field = store.load(window).map_err(|err| {
            pinfall_types::Error::InvalidConfig(format!("{}: {err}", self.path.display()))
        })?;
        let coverage = match store.coverage(window) {
            Ok(coverage) => Some(coverage),
            Err(error) => {
                tracing::warn!(
                    window = %window.start_utc,
                    error = %error,
                    "window coverage unavailable; showing unknown"
                );
                None
            }
        };
        Ok((field, coverage))
    }
}

impl LibrarySource for StoreSource {
    fn window_diff(
        &self,
        before: &Window,
        after: &Window,
        top_k: usize,
    ) -> Result<WindowDiff, AppError> {
        // 与快照读取同样走私有只读副本：不把源库/WAL 交给 SQLite，失败也不会重建库文件。
        let store = self.open_private_copy()?;
        store.window_diff(before, after, top_k).map_err(|error| {
            AppError::Types(pinfall_types::Error::InvalidConfig(format!(
                "{}: {error}",
                self.path.display()
            )))
        })
    }

    fn export(
        &self,
        window: &Window,
        format: ExportFormat,
        path: &Path,
        grid: Option<&GridAsset>,
    ) -> Result<PathBuf, AppError> {
        // 同样走私有只读副本：导出期间外部构建不会把源库/WAL 交给 SQLite。
        let store = self.open_private_copy()?;
        pinfall_export::export_store(&store, window, format, path, grid).map_err(|error| {
            AppError::Export {
                store: self.path.display().to_string(),
                detail: error.to_string(),
            }
        })
    }
}

/// 文件源：读取单个 HeatField JSON（例如 fixtures/heatfield.sample.json）。
#[derive(Debug, Clone)]
pub struct FileSource {
    field: HeatField,
    path: PathBuf,
}

impl FileSource {
    /// 从磁盘读取并校验。
    pub fn load_from(path: &Path) -> Result<Self, AppError> {
        let text = std::fs::read_to_string(path)?;
        let field: HeatField = serde_json::from_str(&text)?;
        field.validate()?;
        Ok(Self {
            field,
            path: path.to_path_buf(),
        })
    }

    /// 来源路径。
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl HeatFieldSource for FileSource {
    fn load(&self, window: &Window) -> pinfall_types::Result<HeatField> {
        if window == &self.field.window {
            Ok(self.field.clone())
        } else {
            Err(pinfall_types::Error::InvalidConfig(format!(
                "{} has no snapshot for the requested window",
                self.path.display()
            )))
        }
    }

    fn available_windows(&self) -> pinfall_types::Result<Vec<Window>> {
        Ok(vec![self.field.window.clone()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_sample_is_valid_and_loadable() {
        let source = DemoSource::new().expect("演示源");
        let field = source.load(source.sample_window()).expect("样例窗口可加载");
        field.validate().expect("样例数据合法");
        assert!(!field.cells.is_empty());
    }

    #[test]
    fn demo_windows_are_sorted_and_non_sample_is_empty() {
        let source = DemoSource::new().expect("演示源");
        let windows = source.available_windows().expect("窗口列表");
        assert!(
            windows
                .windows(2)
                .all(|pair| pair[0].start_utc <= pair[1].start_utc)
        );
        assert!(windows.contains(source.sample_window()));

        let other = windows
            .iter()
            .find(|window| *window != source.sample_window())
            .expect("存在非样例窗口");
        let field = source.load(other).expect("空窗口可加载");
        field.validate().expect("空场合法");
        assert!(field.cells.is_empty());
    }

    #[test]
    fn unknown_window_is_an_error() {
        let source = DemoSource::new().expect("演示源");
        let window = Window::ending_at(
            source.sample_window().end_utc - Duration::days(40),
            Granularity::Day,
        )
        .expect("合法窗口");
        assert!(source.load(&window).is_err());
    }

    #[test]
    fn demo_and_file_sources_report_unknown_coverage() {
        let demo = DemoSource::new().expect("演示源");
        assert_eq!(
            demo.coverage(demo.sample_window()).expect("演示源覆盖摘要"),
            None,
            "演示数据没有文档库，覆盖必须未知"
        );

        let field = sample_field().expect("样例");
        let dir = std::env::temp_dir().join(format!("pinfall-app-coverage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("临时目录");
        let path = dir.join("heatfield.json");
        std::fs::write(&path, serde_json::to_string(&field).expect("序列化样例"))
            .expect("写入临时数据");
        let source = FileSource::load_from(&path).expect("文件源");
        assert_eq!(
            source.coverage(&field.window).expect("文件源覆盖摘要"),
            None,
            "单文件快照没有文档库，覆盖必须未知"
        );
        cleanup(&path);
    }

    fn temp_db(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "pinfall-store-source-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("临时目录");
        dir.join("pinfall.sqlite")
    }

    fn current_config_hash() -> String {
        pinfall_store::StoreSettings::current()
            .expect("当前存储设置")
            .config_hash
    }

    fn write_snapshot(path: &Path, field: &HeatField, config_hash: String) {
        let store = pinfall_store::Store::open(path).expect("打开库");
        store
            .save_snapshot(
                field,
                &pinfall_store::SnapshotMeta::new(config_hash, Vec::new()),
            )
            .expect("保存快照");
    }

    fn cleanup(path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::remove_dir_all(parent);
        }
    }

    #[cfg(debug_assertions)]
    fn take_batch_copy_dirs() -> Vec<PathBuf> {
        BATCH_COPY_DIRS.with(|dirs| std::mem::take(&mut *dirs.borrow_mut()))
    }

    #[test]
    fn store_source_serves_saved_snapshot_and_windows() {
        let path = temp_db("snapshot");
        let _ = std::fs::remove_file(&path);
        let field = sample_field().expect("样例数据");
        write_snapshot(&path, &field, current_config_hash());

        let source = StoreSource::open(&path).expect("库源");
        assert_eq!(source.path(), path.as_path());
        let windows = source.available_windows().expect("窗口列表");
        assert_eq!(windows, vec![field.window.clone()]);

        let loaded = source.load(&field.window).expect("库内窗口可加载");
        loaded.validate().expect("加载结果合法");
        assert_eq!(loaded.cells.len(), field.cells.len());
        assert_eq!(loaded.window, field.window);

        let missing = Window::ending_at(field.window.end_utc - Duration::days(1), Granularity::Day)
            .expect("合法窗口");
        assert!(source.load(&missing).is_err(), "缺失窗口必须显式报错");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn store_source_coverage_is_unknown_without_gdelt_documents() {
        let path = temp_db("coverage-unknown");
        let field = sample_field().expect("样例数据");
        write_snapshot(&path, &field, current_config_hash());
        let source = StoreSource::open(&path).expect("库源");

        let coverage = source
            .coverage(&field.window)
            .expect("覆盖摘要可读")
            .expect("库源必须给出覆盖摘要");
        assert_eq!(coverage.documents, 0);
        assert_eq!(coverage.gdelt_batches_observed, 0);
        assert_eq!(
            coverage.gdelt_batches_expected, None,
            "没有 GDELT 文档时批次数必须不可判定"
        );
        assert!(!coverage.is_partial(), "未知覆盖不得据此宣称完整");
        cleanup(&path);
    }

    #[test]
    fn store_source_coverage_failure_reports_path() {
        let path = temp_db("coverage-missing");
        let field = sample_field().expect("样例数据");
        write_snapshot(&path, &field, current_config_hash());
        let source = StoreSource::open(&path).expect("库源");
        std::fs::remove_file(&path).expect("删除来源数据库");

        let error = source
            .coverage(&field.window)
            .expect_err("删库后覆盖摘要必须显式报错");
        assert!(error.to_string().contains(&path.display().to_string()));
        assert!(!path.exists(), "覆盖摘要读取不得重建数据库");
        cleanup(&path);
    }

    #[test]
    fn store_source_three_window_batch_uses_one_private_copy() {
        let path = temp_db("three-window-batch");
        let sample = sample_field().expect("样例数据");
        let config_hash = current_config_hash();
        let mut windows = Vec::new();
        for days in [2, 1, 0] {
            let mut field = sample.clone();
            field.window = Window::ending_at(
                sample.window.end_utc - Duration::days(days),
                Granularity::Day,
            )
            .expect("合法历史窗口");
            write_snapshot(&path, &field, config_hash.clone());
            windows.push(field.window);
        }
        let source = StoreSource::open(&path).expect("库源");
        assert_eq!(source.available_windows().expect("窗口列表"), windows);

        #[cfg(debug_assertions)]
        let _ = take_batch_copy_dirs();
        let loaded = source.load_many(&windows);
        assert_eq!(loaded.len(), 3);
        for (result, window) in loaded.into_iter().zip(&windows) {
            assert_eq!(&result.expect("批量窗口可加载").window, window);
        }

        #[cfg(debug_assertions)]
        {
            let copies = take_batch_copy_dirs();
            assert_eq!(copies.len(), 1, "三个窗口只能创建一个私有副本");
            assert!(!copies[0].exists(), "批处理后必须清理私有副本");
        }
        cleanup(&path);
    }

    #[test]
    fn store_source_batch_open_failure_returns_one_error_per_window() {
        let path = temp_db("batch-open-failure");
        let field = sample_field().expect("样例数据");
        write_snapshot(&path, &field, current_config_hash());
        let source = StoreSource::open(&path).expect("库源");
        std::fs::remove_file(&path).expect("删除来源数据库");
        let windows = vec![
            Window::ending_at(field.window.end_utc - Duration::days(2), Granularity::Day)
                .expect("第一窗口"),
            Window::ending_at(field.window.end_utc - Duration::days(1), Granularity::Day)
                .expect("第二窗口"),
            field.window.clone(),
        ];

        let loaded = source.load_many(&windows);
        assert_eq!(loaded.len(), windows.len());
        for result in loaded {
            let error = result.expect_err("批量打开失败必须逐窗口报错");
            assert!(error.to_string().contains(&path.display().to_string()));
        }
        assert!(!path.exists(), "失败的批量打开不得重建数据库");
        cleanup(&path);
    }

    #[test]
    fn store_source_rejects_stale_algo_version() {
        let path = temp_db("stale-algo");
        let mut field = sample_field().expect("样例数据");
        field.algo_version = "heat-0.0.1+geo-0.0.1+kw-0.0.1+src-0.0.1".to_owned();
        write_snapshot(&path, &field, current_config_hash());
        let source = StoreSource::open(&path).expect("库源");

        let err = source
            .load(&field.window)
            .expect_err("旧算法版本不得进入桌面 UI");
        assert!(err.to_string().contains("算法版本不符"), "{err}");
        cleanup(&path);
    }

    #[test]
    fn store_source_rejects_stale_config_hash() {
        let path = temp_db("stale-config");
        let field = sample_field().expect("样例数据");
        write_snapshot(&path, &field, "obsolete-config".to_owned());
        let source = StoreSource::open(&path).expect("库源");

        let err = source
            .load(&field.window)
            .expect_err("旧配置指纹不得进入桌面 UI");
        assert!(err.to_string().contains("配置指纹不符"), "{err}");
        cleanup(&path);
    }

    #[test]
    fn store_source_does_not_recreate_a_deleted_database() {
        let path = temp_db("deleted-after-open");
        let field = sample_field().expect("样例数据");
        write_snapshot(&path, &field, current_config_hash());
        let source = StoreSource::open(&path).expect("库源");
        std::fs::remove_file(&path).expect("删除已打开来源的数据库");

        assert!(source.load(&field.window).is_err());
        assert!(!path.exists(), "切窗读取不得重建被删除的数据库");
        cleanup(&path);
    }

    #[test]
    fn store_source_window_diff_reports_removed_places() {
        let path = temp_db("window-diff");
        let sample = sample_field().expect("样例数据");
        let config_hash = current_config_hash();
        let mut before_field = sample.clone();
        before_field.window =
            Window::ending_at(sample.window.end_utc - Duration::days(1), Granularity::Day)
                .expect("合法前窗口");
        write_snapshot(&path, &before_field, config_hash.clone());
        let mut after_field = sample.clone();
        after_field.cells.truncate(1);
        write_snapshot(&path, &after_field, config_hash);
        let source = StoreSource::open(&path).expect("库源");

        let diff = source
            .window_diff(&before_field.window, &after_field.window, 10)
            .expect("两窗口差异可读");
        assert_eq!(diff.before, before_field.window);
        assert_eq!(diff.after, after_field.window);
        assert_eq!(diff.top_k, 10);
        assert!(diff.added.is_empty(), "后窗口是前窗口的子集，没有新增");
        assert!(!diff.removed.is_empty(), "被截掉的地点必须出现在消失列表");
        assert!(diff.removed.len() <= 10);
        assert!(
            diff.removed
                .iter()
                .all(|delta| delta.heat_before.is_some() && delta.heat_after.is_none())
        );
        cleanup(&path);
    }

    #[test]
    fn store_source_window_diff_failure_reports_path() {
        let path = temp_db("window-diff-missing");
        let field = sample_field().expect("样例数据");
        write_snapshot(&path, &field, current_config_hash());
        let source = StoreSource::open(&path).expect("库源");
        std::fs::remove_file(&path).expect("删除来源数据库");

        let error = source
            .window_diff(&field.window, &field.window, 10)
            .expect_err("删库后对比必须显式报错");
        assert!(error.to_string().contains(&path.display().to_string()));
        assert!(!path.exists(), "对比读取不得重建被删除的数据库");
        cleanup(&path);
    }

    #[test]
    fn missing_store_does_not_create_a_file() {
        let path = temp_db("missing");
        let _ = std::fs::remove_file(&path);

        match StoreSource::open(&path) {
            Err(crate::error::AppError::MissingStore(reported)) => {
                assert!(reported.contains("missing"), "报错要带路径：{reported}");
            }
            other => panic!("不存在的库必须显式失败，实际为 {other:?}"),
        }
        assert!(!path.exists(), "路径打错时不应顺手建出空库文件");
    }

    #[test]
    fn empty_store_is_an_explicit_error() {
        let path = temp_db("empty");
        let _ = std::fs::remove_file(&path);
        pinfall_store::Store::open(&path).expect("建库");

        match StoreSource::open(&path) {
            Err(crate::error::AppError::EmptyStore(_)) => {}
            other => panic!("空库必须显式失败，实际为 {other:?}"),
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn store_source_exports_a_saved_snapshot() {
        let path = temp_db("export");
        let field = sample_field().expect("样例数据");
        write_snapshot(&path, &field, current_config_hash());
        let source = StoreSource::open(&path).expect("库源");
        let target = path.parent().expect("库目录").join("pinfall-export.csv");

        let written = source
            .export(&field.window, ExportFormat::Csv, &target, None)
            .expect("导出 CSV");
        assert_eq!(written, target);
        let text = std::fs::read_to_string(&target).expect("读取导出文件");
        assert!(text.starts_with("place_kind,place_id,name_en"), "{text}");
        cleanup(&path);
    }

    #[test]
    fn store_source_export_failure_reports_path_and_writes_nothing() {
        let path = temp_db("export-missing");
        let field = sample_field().expect("样例数据");
        write_snapshot(&path, &field, current_config_hash());
        let source = StoreSource::open(&path).expect("库源");
        let target = path.parent().expect("库目录").join("should-not-exist.json");
        std::fs::remove_file(&path).expect("删除来源数据库");

        let error = source
            .export(&field.window, ExportFormat::Heatfield, &target, None)
            .expect_err("删库后导出必须显式报错");
        assert!(
            error.to_string().contains(&path.display().to_string()),
            "导出错误必须带库路径：{error}"
        );
        assert!(!target.exists(), "导出失败不得留下文件");
        assert!(!path.exists(), "导出失败不得重建被删除的数据库");
        cleanup(&path);
    }
}
