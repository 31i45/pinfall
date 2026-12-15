//! SQLite 存储：文档、快照、查询与运行记录。
//!
//! 边界：本层只做持久化与查询，**不实现任何热度/关键词统计**；统计结果由流水线写入。
//! 快照同时落 SQLite 与磁盘 canonical JSON 文件，磁盘写入使用临时文件 + rename。

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, SecondsFormat, Timelike, Utc};
use pinfall_types::{
    AlgoVersion, Error as ContractError, GDELT_BATCH_MINUTES, GDELT_SOURCE_PREFIX, HeatCell,
    HeatConfig, HeatField, HeatFieldSource, Lang, PlaceId, Result as ContractResult, SourceId,
    TimeQuality, Window, WindowCoverage, canonical_digest, round4, to_canonical_json,
};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::atomic;
use crate::error::{StoreError, StoreResult};
use crate::migrations;
use crate::model::{
    DocumentInput, PlaceDelta, PlaceHistoryPoint, RunCounts, RunKind, RunRecord, RunStatus,
    SnapshotMeta, SourceContribution, StoredDocument, StoredSnapshot, WindowDiff,
};

/// 打开存储时使用的算法版本与配置指纹；读取快照时用于显式校验。
#[derive(Debug, Clone)]
pub struct StoreSettings {
    /// 期望的算法版本组合，例如 `heat-0.4.0+geo-0.2.0+kw-0.2.0+src-0.1.0`。
    pub algo_version: String,
    /// 期望的热度配置 canonical 摘要。
    pub config_hash: String,
    /// 快照 JSON 文件的镜像目录；`None` 表示只写 SQLite。
    pub snapshot_dir: Option<PathBuf>,
}

impl StoreSettings {
    /// 使用当前代码的内嵌配置构造默认设置。
    pub fn current() -> StoreResult<Self> {
        let config = HeatConfig::load_embedded()?;
        Ok(Self {
            algo_version: AlgoVersion::current().to_string(),
            config_hash: canonical_digest(&config)?,
            snapshot_dir: None,
        })
    }
}

/// Pinfall 存储句柄。
///
/// `rusqlite::Connection` 不是 `Sync`，用互斥锁包一层以满足 `HeatFieldSource: Send + Sync`。
pub struct Store {
    conn: Mutex<Connection>,
    settings: StoreSettings,
    // 字段按声明顺序释放：必须先关闭副本连接，再删除其临时目录。
    _read_only_copy: Option<ReadOnlyCopy>,
}

static NEXT_READ_ONLY_COPY_ID: AtomicU64 = AtomicU64::new(0);
const READ_ONLY_COPY_PREFIX: &str = "pinfall-read-only-v1-";

/// 源库的私有临时副本。SHM 不复制，由 SQLite 在副本目录内重建。
struct ReadOnlyCopy {
    dir: PathBuf,
}

impl ReadOnlyCopy {
    fn create(source: &Path) -> StoreResult<(Self, PathBuf)> {
        let file_name = source
            .file_name()
            .ok_or_else(|| StoreError::InvalidDatabasePath(source.display().to_string()))?;
        let copy = Self::create_dir(source)?;
        let cloned = copy.dir.join(file_name);
        copy_file(source, &cloned)?;
        for suffix in ["-wal", "-journal"] {
            copy_file_if_exists(
                &sidecar_path(source, suffix),
                &sidecar_path(&cloned, suffix),
            )?;
        }
        Ok((copy, cloned))
    }

    fn create_dir(source: &Path) -> StoreResult<Self> {
        let prefix = read_only_copy_prefix(source);
        for _ in 0..32 {
            let id = NEXT_READ_ONLY_COPY_ID.fetch_add(1, AtomicOrdering::Relaxed);
            let timestamp = Utc::now()
                .timestamp_nanos_opt()
                .and_then(|value| u64::try_from(value).ok())
                .unwrap_or_default();
            let dir = std::env::temp_dir()
                .join(format!("{prefix}{}-{timestamp}-{id}", std::process::id()));
            match create_private_dir(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "无法分配只读数据库临时目录",
        )
        .into())
    }
}

fn read_only_copy_prefix(canonical_source: &Path) -> String {
    let owner = Sha256::digest(canonical_source.as_os_str().as_encoded_bytes());
    let mut owner_hex = String::with_capacity(64);
    for byte in owner {
        write!(owner_hex, "{byte:02x}").expect("向 String 写入不会失败");
    }
    format!("{READ_ONLY_COPY_PREFIX}{owner_hex}-")
}

fn is_generated_read_only_copy_name(name: &str, prefix: &str) -> bool {
    let Some(suffix) = name.strip_prefix(prefix) else {
        return false;
    };
    let mut parts = suffix.split('-');
    let pid = parts.next().unwrap_or_default();
    let timestamp = parts.next().unwrap_or_default();
    let sequence = parts.next().unwrap_or_default();
    [pid, timestamp, sequence]
        .into_iter()
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && parts.next().is_none()
}

impl Drop for ReadOnlyCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir(path)
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    PathBuf::from(path)
}

fn copy_file(source: &Path, destination: &Path) -> StoreResult<()> {
    let mut input = std::fs::File::open(source)?;
    copy_contents(&mut input, destination)
}

fn copy_file_if_exists(source: &Path, destination: &Path) -> StoreResult<()> {
    let mut input = match std::fs::File::open(source) {
        Ok(input) => input,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    copy_contents(&mut input, destination)
}

fn copy_contents(input: &mut std::fs::File, destination: &Path) -> StoreResult<()> {
    // 流式复制而不是 fs::copy，避免把源文件的只读权限带到需要恢复的副本。
    let mut output = std::fs::File::create(destination)?;
    std::io::copy(input, &mut output)?;
    Ok(())
}

#[cfg(debug_assertions)]
std::thread_local! {
    static AFTER_MIRROR_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(debug_assertions)]
fn after_mirror_rename() {
    let hook = AFTER_MIRROR_HOOK.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(not(debug_assertions))]
fn after_mirror_rename() {}

/// 测试专用：在下一次镜像 rename 后执行一次性故障注入；发布构建不包含此入口。
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn set_after_mirror_hook_for_test(hook: Option<Box<dyn FnOnce()>>) {
    AFTER_MIRROR_HOOK.with(|slot| *slot.borrow_mut() = hook);
}

/// 默认镜像目录：数据库父目录下的 `snapshots/<完整数据库文件名>/`。
///
/// 使用完整文件名而不是扩展名前的主名，避免 `a.db` 与 `a.sqlite` 再次共享目录。
pub fn default_snapshot_dir(path: impl AsRef<Path>) -> StoreResult<PathBuf> {
    let path = path.as_ref();
    let file_name = path
        .file_name()
        .ok_or_else(|| StoreError::InvalidDatabasePath(path.display().to_string()))?;
    Ok(path
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join("snapshots")
        .join(file_name))
}

/// 删除指定数据库生成的全部只读临时副本，包括进程强制退出后遗留的副本。
///
/// 只识别当前版本、完整规范路径摘要和严格数字后缀；其他数据库、旧命名和用户相似命名
/// 均保留。主库已被前一次 clear 删除时，通过仍存在的规范父目录恢复同一身份。
pub fn clear_read_only_copies(path: impl AsRef<Path>) -> StoreResult<()> {
    let path = path.as_ref();
    let canonical = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let file_name = path
                .file_name()
                .ok_or_else(|| StoreError::InvalidDatabasePath(path.display().to_string()))?;
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            std::fs::canonicalize(parent)?.join(file_name)
        }
        Err(error) => return Err(error.into()),
    };
    let prefix = read_only_copy_prefix(&canonical);
    for entry in std::fs::read_dir(std::env::temp_dir())? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_generated_read_only_copy_name(name, &prefix) {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if !file_type.is_dir() {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

impl Store {
    /// 打开（或创建）数据库，使用当前算法版本与内嵌配置指纹。
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        Self::open_with(path, StoreSettings::current()?)
    }

    /// 打开数据库并指定期望版本；未指定快照目录时使用 `snapshots/<数据库文件名>/`，
    /// 防止同目录不同数据库互相覆盖或清除镜像。
    pub fn open_with(path: impl AsRef<Path>, mut settings: StoreSettings) -> StoreResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        migrations::migrate(&mut conn)?;
        if settings.snapshot_dir.is_none() {
            settings.snapshot_dir = Some(default_snapshot_dir(path)?);
        }
        recover_on_open(&mut conn, settings.snapshot_dir.as_deref())?;
        Ok(Self {
            conn: Mutex::new(conn),
            settings,
            _read_only_copy: None,
        })
    }

    /// 以逻辑只读方式打开现有数据库：不建库、不迁移，也不写源库或快照镜像。
    ///
    /// 主库、WAL 与回滚日志先流式复制到私有临时目录，SQLite 只在副本上恢复并重建 SHM；
    /// 因而源库及其 sidecar 的字节和修改时间不会因只读查看而变化。副本连接使用
    /// `query_only` 拒绝写入，正常关闭句柄后删除副本，强制退出遗留由 `clear` 按源库清理。
    /// 复制期间不支持外部并发写库；外部构建完成后的下一次重开会重新读取并校验全部快照。
    pub fn open_read_only(path: impl AsRef<Path>) -> StoreResult<Self> {
        let mut settings = StoreSettings::current()?;
        settings.snapshot_dir = None;
        let canonical = std::fs::canonicalize(path)?;
        let (read_only_copy, cloned) = ReadOnlyCopy::create(&canonical)?;
        // 副本必须可写以执行 WAL/回滚日志恢复；逻辑写入由 query_only 禁止。
        let conn = Connection::open_with_flags(
            &cloned,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;\n\
             PRAGMA query_only = ON;\n\
             PRAGMA busy_timeout = 5000;",
        )?;
        migrations::check_current(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            settings,
            _read_only_copy: Some(read_only_copy),
        })
    }

    /// 打开内存数据库，用于测试与基准；不写快照文件。
    pub fn open_in_memory() -> StoreResult<Self> {
        let mut settings = StoreSettings::current()?;
        settings.snapshot_dir = None;
        let mut conn = Connection::open_in_memory()?;
        migrations::migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            settings,
            _read_only_copy: None,
        })
    }

    /// 当前设置。
    pub fn settings(&self) -> &StoreSettings {
        &self.settings
    }

    /// 测试专用：返回该句柄拥有的只读副本目录；发布构建不包含此入口。
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn read_only_copy_dir_for_test(&self) -> Option<&Path> {
        self._read_only_copy.as_ref().map(|copy| copy.dir.as_path())
    }

    fn connection(&self) -> StoreResult<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| StoreError::Poisoned("Store::connection"))
    }

    /// 写入文档的原始、规范化与锚定三阶段；同一 `DocId` 覆盖旧记录。
    pub fn save_documents(&self, docs: &[DocumentInput<'_>]) -> StoreResult<usize> {
        let mut conn = self.connection()?;
        let tx = conn.transaction()?;
        write_documents(&tx, docs)?;
        tx.commit()?;
        Ok(docs.len())
    }

    /// 按稳定 ID 读取一条文档。
    pub fn document(&self, id: &pinfall_types::DocId) -> StoreResult<Option<StoredDocument>> {
        let conn = self.connection()?;
        let row = conn
            .query_row(
                "SELECT raw_json, normalized_json, anchored_json FROM documents WHERE doc_id = ?1",
                params![id.to_hex()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(raw, normalized, anchored)| decode_document(&raw, &normalized, &anchored))
            .transpose()
    }

    /// 读取发布时间落在窗口内的全部新身份文档，按 `DocId` 稳定升序。
    ///
    /// `publisher_id` 为空的是迁移前的 legacy 行（旧 DocId/来源去重规则），不参与构建
    /// 与基线，必须按新规则重建；旧行不会被删除，按 ID 仍可用 [`Store::document`] 读取。
    pub fn documents_in_window(&self, window: &Window) -> StoreResult<Vec<StoredDocument>> {
        let conn = self.connection()?;
        // 旧行的整秒形式以 Z 结尾，不能直接与九位小数边界做精确文本比较。
        // 索引粗筛多包含起止所在的最多两秒，随后用 normalized_json 保留的原始发布时间
        // 执行准确的 [start, end) 判断；这也能恢复旧索引被截断前的实际小数秒语义。
        let coarse_start = window
            .start_utc
            .with_nanosecond(0)
            .expect("纳秒归零总是合法");
        let coarse_end = window.end_utc.with_nanosecond(0).expect("纳秒归零总是合法");
        let mut stmt = conn.prepare(
            "SELECT raw_json, normalized_json, anchored_json FROM documents\n\
             WHERE publisher_id IS NOT NULL\n\
               AND published_at IS NOT NULL AND published_at >= ?1 AND published_at <= ?2\n\
             ORDER BY doc_id ASC",
        )?;
        let rows = stmt.query_map(
            params![precise_timestamp(coarse_start), timestamp(coarse_end)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )?;
        let mut out = Vec::new();
        for row in rows {
            let (raw, normalized, anchored) = row?;
            let document = decode_document(&raw, &normalized, &anchored)?;
            let published_at = document.normalized.published_at.ok_or_else(|| {
                StoreError::DocumentCorrupt(format!(
                    "文档 {} 的索引有发布时间，但 normalized_json 缺失该值",
                    document.normalized.id.to_hex()
                ))
            })?;
            if published_at < window.start_utc || published_at >= window.end_utc {
                continue;
            }
            out.push(document);
        }
        Ok(out)
    }

    /// 从 `documents` 表实时计算窗口覆盖摘要；不读写快照，只读打开的旧库同样可用。
    ///
    /// 时间筛选与 [`Store::documents_in_window`] 同一套规则：SQL 用九位小数 RFC3339
    /// 边界做索引粗筛，再用 `normalized_json` 保留的原始发布时间执行精确的 `[start, end)`
    /// 判断，既不猜测时区，也不把旧整秒索引当作真实值。
    ///
    /// GDELT 批次以窗口起点对齐的 15 分钟桶去重计数；窗口内没有 GDELT 文档，或窗口
    /// 本身不足 15 分钟时，应有批次数不可判定（`None`）。
    pub fn coverage(&self, window: &Window) -> StoreResult<WindowCoverage> {
        let conn = self.connection()?;
        let coarse_start = window
            .start_utc
            .with_nanosecond(0)
            .expect("纳秒归零总是合法");
        let coarse_end = window.end_utc.with_nanosecond(0).expect("纳秒归零总是合法");
        let mut stmt = conn.prepare(
            "SELECT source_id, normalized_json FROM documents\n\
             WHERE published_at IS NOT NULL AND published_at >= ?1 AND published_at <= ?2\n\
             ORDER BY doc_id ASC",
        )?;
        let rows = stmt.query_map(
            params![precise_timestamp(coarse_start), timestamp(coarse_end)],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;

        let mut coverage = WindowCoverage::empty(window.clone());
        let mut sources: BTreeSet<String> = BTreeSet::new();
        let mut gdelt_buckets: BTreeSet<i64> = BTreeSet::new();
        let mut documents: usize = 0;
        for row in rows {
            let (source, normalized) = row?;
            let published_at = indexed_published_at(&normalized)?.ok_or_else(|| {
                StoreError::DocumentCorrupt(format!(
                    "来源 {source} 的文档索引有发布时间，但 normalized_json 缺失该值"
                ))
            })?;
            if !window.contains(published_at) {
                continue;
            }
            documents += 1;
            coverage.earliest_published_at = Some(
                coverage
                    .earliest_published_at
                    .map_or(published_at, |earliest| earliest.min(published_at)),
            );
            coverage.latest_published_at = Some(
                coverage
                    .latest_published_at
                    .map_or(published_at, |latest| latest.max(published_at)),
            );
            if source.starts_with(GDELT_SOURCE_PREFIX) {
                gdelt_buckets.insert(gdelt_bucket(window, published_at));
            }
            sources.insert(source);
        }

        coverage.documents = count_to_u32(documents, "窗口文档数")?;
        coverage.distinct_sources = count_to_u32(sources.len(), "窗口来源数")?;
        coverage.gdelt_batches_observed = count_to_u32(gdelt_buckets.len(), "GDELT 批次数")?;
        coverage.gdelt_batches_expected = if gdelt_buckets.is_empty() {
            None
        } else {
            expected_gdelt_batches(window)
        };
        Ok(coverage)
    }

    /// 保存快照：磁盘 canonical JSON 原子写入 + SQLite 事务写入。
    ///
    /// 返回的摘要由 canonical JSON 计算；同内容重复保存得到相同摘要。
    pub fn save_snapshot(
        &self,
        field: &HeatField,
        meta: &SnapshotMeta,
    ) -> StoreResult<StoredSnapshot> {
        self.commit_snapshot(&[], None, field, meta)
    }

    /// 原子提交一次构建的文档、快照、镜像与成功运行记录。
    ///
    /// 镜像 rename 前持久化恢复意图；普通失败显式回滚并恢复旧镜像，
    /// 进程中断后的下一次可写打开按 SQLite canonical 状态对账镜像。
    pub fn save_build(
        &self,
        run_id: i64,
        docs: &[DocumentInput<'_>],
        field: &HeatField,
        meta: &SnapshotMeta,
        counts: RunCounts,
    ) -> StoreResult<StoredSnapshot> {
        self.commit_snapshot(docs, Some((run_id, counts)), field, meta)
    }

    fn commit_snapshot(
        &self,
        docs: &[DocumentInput<'_>],
        run: Option<(i64, RunCounts)>,
        field: &HeatField,
        meta: &SnapshotMeta,
    ) -> StoreResult<StoredSnapshot> {
        field.validate()?;
        let canonical = to_canonical_json(field)?;
        let digest = canonical_digest(field)?;
        let stored_at = Utc::now();
        let file_path = self
            .settings
            .snapshot_dir
            .as_ref()
            .map(|dir| dir.join(snapshot_file_name(field)));

        // BEGIN IMMEDIATE 把镜像读取、意图写入、rename 与 SQLite 提交串行化，
        // 也覆盖来自其他 Store 实例或进程的写入。
        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prepared = (|| -> StoreResult<PreparedMirror> {
            let recovered_run_ids =
                recover_mirror_intent(&tx, self.settings.snapshot_dir.as_deref())?;
            let previous_mirror = file_path.as_deref().map(read_mirror).transpose()?.flatten();
            let staged = match &file_path {
                Some(path) => {
                    let mut bytes = canonical.clone().into_bytes();
                    bytes.push(b'\n');
                    Some(atomic::stage(path, &bytes)?)
                }
                None => None,
            };
            if let Some(dir) = self.settings.snapshot_dir.as_deref() {
                let intent = MirrorIntent::new(
                    field,
                    run.as_ref().map(|(run_id, _)| *run_id),
                    recovered_run_ids,
                );
                write_mirror_intent(dir, &intent)?;
            }
            Ok(PreparedMirror {
                previous_mirror,
                staged,
            })
        })();
        let PreparedMirror {
            previous_mirror,
            staged,
        } = match prepared {
            Ok(prepared) => prepared,
            Err(commit_error) => return Err(rollback_without_mirror(tx, commit_error)),
        };

        let mirror_committed = staged.is_some();
        if let Some(staged) = staged
            && let Err(commit_error) = staged.commit()
        {
            return Err(rollback_and_restore(
                tx,
                StoreError::Io(commit_error),
                file_path.as_deref(),
                previous_mirror.as_deref(),
            ));
        }
        if mirror_committed {
            after_mirror_rename();
        }

        let database = (|| -> StoreResult<()> {
            write_documents(&tx, docs)?;
            Self::write_snapshot_rows(&tx, field, meta, &canonical, &digest, stored_at)?;
            if let Some((run_id, counts)) = run {
                write_run_success(&tx, run_id, counts)?;
            }
            Ok(())
        })();
        if let Err(commit_error) = database {
            return Err(rollback_and_restore(
                tx,
                commit_error,
                file_path.as_deref().filter(|_| mirror_committed),
                previous_mirror.as_deref(),
            ));
        }
        if let Err(commit_error) = tx.commit() {
            let recovery = if mirror_committed {
                restore_mirror(
                    file_path.as_deref().expect("已提交镜像必有路径"),
                    previous_mirror.as_deref(),
                )
                .err()
            } else {
                None
            };
            return Err(combine_commit_errors(
                StoreError::Sqlite(commit_error),
                None,
                recovery,
            ));
        }

        Ok(StoredSnapshot {
            field: field.clone(),
            algo_version: field.algo_version.clone(),
            config_hash: meta.config_hash.clone(),
            digest,
            stored_at,
        })
    }

    fn write_snapshot_rows(
        tx: &Transaction<'_>,
        field: &HeatField,
        meta: &SnapshotMeta,
        canonical: &str,
        digest: &str,
        stored_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        tx.execute(
            "INSERT INTO snapshots (\
                 window_start, window_end, granularity, algo_version, config_hash, \
                 heatfield_schema, generated_at, digest, canonical_json, stored_at\
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)\n\
             ON CONFLICT(window_start, window_end, granularity) DO UPDATE SET\n\
                 algo_version = excluded.algo_version,\n\
                 config_hash = excluded.config_hash,\n\
                 heatfield_schema = excluded.heatfield_schema,\n\
                 generated_at = excluded.generated_at,\n\
                 digest = excluded.digest,\n\
                 canonical_json = excluded.canonical_json,\n\
                 stored_at = excluded.stored_at",
            params![
                timestamp(field.window.start_utc),
                timestamp(field.window.end_utc),
                field.window.granularity.slug(),
                field.algo_version,
                meta.config_hash,
                i64::from(field.schema),
                timestamp(field.generated_at),
                digest,
                canonical,
                timestamp(stored_at),
            ],
        )?;

        tx.execute(
            "DELETE FROM keywords WHERE window_start = ?1 AND window_end = ?2 AND granularity = ?3",
            params![
                timestamp(field.window.start_utc),
                timestamp(field.window.end_utc),
                field.window.granularity.slug()
            ],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO keywords (\
                     window_start, window_end, granularity, term, lang, tf, df, tf_idf, burst, places_json\
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for keyword in &field.keywords {
                stmt.execute(params![
                    timestamp(field.window.start_utc),
                    timestamp(field.window.end_utc),
                    field.window.granularity.slug(),
                    keyword.term,
                    lang_slug(keyword.lang),
                    i64::from(keyword.tf),
                    i64::from(keyword.df),
                    f64::from(keyword.tf_idf),
                    f64::from(keyword.burst),
                    to_canonical_json(&keyword.places)?,
                ])?;
            }
        }

        tx.execute(
            "DELETE FROM snapshot_sources WHERE window_start = ?1 AND window_end = ?2 AND granularity = ?3",
            params![
                timestamp(field.window.start_utc),
                timestamp(field.window.end_utc),
                field.window.granularity.slug()
            ],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO snapshot_sources (\
                     window_start, window_end, granularity, source_id, doc_count\
                 ) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for source in &meta.sources {
                stmt.execute(params![
                    timestamp(field.window.start_utc),
                    timestamp(field.window.end_utc),
                    field.window.granularity.slug(),
                    source.source.as_str(),
                    i64::from(source.doc_count),
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO places (place_token, kind, country, city_id, name_en, name_zh, lat, lon)\n\
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)\n\
                 ON CONFLICT(place_token) DO UPDATE SET\n\
                     name_en = excluded.name_en,\n\
                     name_zh = excluded.name_zh,\n\
                     lat = excluded.lat,\n\
                     lon = excluded.lon",
            )?;
            for cell in &field.cells {
                let (kind, country, city_id) = match &cell.place {
                    PlaceId::Country(code) => ("country", Some(code.as_str()), None),
                    PlaceId::City(id) => ("city", None, Some(id.get())),
                };
                stmt.execute(params![
                    cell.place.display_token(),
                    kind,
                    country,
                    city_id,
                    cell.name_en,
                    cell.name_zh,
                    f64::from(cell.lat),
                    f64::from(cell.lon),
                ])?;
            }
        }

        Ok(())
    }

    /// 读取快照并做字节级校验：canonical JSON 重新序列化必须与库内文本一致，摘要必须匹配。
    ///
    /// 同时校验快照的算法版本与配置指纹：过期快照一律显式报错，任何调用方都拿不到未校验数据。
    pub fn snapshot(&self, window: &Window) -> StoreResult<StoredSnapshot> {
        let snapshot = self.snapshot_unchecked(window)?;
        self.ensure_current(&snapshot)?;
        Ok(snapshot)
    }

    /// 只按窗口读取快照内容，不校验版本/指纹；仅供本层组合查询内部使用。
    ///
    /// `heatfield_schema` 与 `generated_at` 两列此前只写不读，现在与 JSON 断言一致：
    /// 不一致说明库内索引与 canonical 内容已经分叉，必须显式失败而不是相信任意一侧。
    fn snapshot_unchecked(&self, window: &Window) -> StoreResult<StoredSnapshot> {
        let conn = self.connection()?;
        let row = conn
            .query_row(
                "SELECT algo_version, config_hash, heatfield_schema, generated_at, digest, \
                 canonical_json, stored_at\n\
                 FROM snapshots WHERE window_start = ?1 AND window_end = ?2 AND granularity = ?3",
                params![
                    timestamp(window.start_utc),
                    timestamp(window.end_utc),
                    window.granularity.slug()
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()?;

        let Some((
            algo_version,
            config_hash,
            heatfield_schema,
            generated_at,
            digest,
            canonical,
            stored_at,
        )) = row
        else {
            return Err(StoreError::SnapshotMissing(window_token(window)));
        };

        let field: HeatField = serde_json::from_str(&canonical)?;
        field.validate()?;
        if i64::from(field.schema) != heatfield_schema {
            return Err(StoreError::SnapshotColumnMismatch {
                window: window_token(window),
                column: "heatfield_schema",
                stored: heatfield_schema.to_string(),
                embedded: field.schema.to_string(),
            });
        }
        let embedded_generated_at = timestamp(field.generated_at);
        if embedded_generated_at != generated_at {
            return Err(StoreError::SnapshotColumnMismatch {
                window: window_token(window),
                column: "generated_at",
                stored: generated_at,
                embedded: embedded_generated_at,
            });
        }
        let recomputed = to_canonical_json(&field)?;
        if recomputed != canonical {
            return Err(StoreError::SnapshotCorrupt(format!(
                "{} 的 canonical JSON 无法字节级复现",
                window_token(window)
            )));
        }
        if canonical_digest(&field)? != digest {
            return Err(StoreError::SnapshotCorrupt(format!(
                "{} 的摘要与内容不一致",
                window_token(window)
            )));
        }

        Ok(StoredSnapshot {
            field,
            algo_version,
            config_hash,
            digest,
            stored_at: parse_timestamp(&stored_at)?,
        })
    }

    /// 某窗口最后一次成功写入快照的时刻；该窗口没有快照时返回 `None`。
    ///
    /// 只读 `snapshots.stored_at` 一列，不加载也不校验快照内容：桌面端用它回答
    /// 「这份数据多久没更新了」，读取失败必须显式上报，不能拿窗口结束时刻冒充。
    pub fn stored_at(&self, window: &Window) -> StoreResult<Option<DateTime<Utc>>> {
        let conn = self.connection()?;
        let row = conn
            .query_row(
                "SELECT stored_at FROM snapshots\n\
                 WHERE window_start = ?1 AND window_end = ?2 AND granularity = ?3",
                params![
                    timestamp(window.start_utc),
                    timestamp(window.end_utc),
                    window.granularity.slug()
                ],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        row.map(|raw| parse_timestamp(&raw)).transpose()
    }

    /// 已保存的全部快照，按窗口开始时间升序；逐窗执行与 [`Store::snapshot`] 相同的校验。
    pub fn snapshots(&self) -> StoreResult<Vec<StoredSnapshot>> {
        let windows = self.windows()?;
        windows.iter().map(|window| self.snapshot(window)).collect()
    }

    /// 已保存的全部窗口，按开始时间升序。
    pub fn windows(&self) -> StoreResult<Vec<Window>> {
        let conn = self.connection()?;
        let mut stmt =
            conn.prepare("SELECT window_start, window_end, granularity FROM snapshots")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (start, end, granularity) = row?;
            out.push(make_window(&start, &end, &granularity)?);
        }
        out.sort_by(|a, b| {
            a.start_utc
                .cmp(&b.start_utc)
                .then_with(|| a.end_utc.cmp(&b.end_utc))
                .then_with(|| a.granularity.slug().cmp(b.granularity.slug()))
        });
        Ok(out)
    }

    /// 快照的算法版本与配置指纹必须与打开存储时的期望一致。
    fn ensure_current(&self, snapshot: &StoredSnapshot) -> StoreResult<()> {
        if snapshot.algo_version != self.settings.algo_version {
            return Err(StoreError::AlgoVersionMismatch {
                stored: snapshot.algo_version.clone(),
                expected: self.settings.algo_version.clone(),
            });
        }
        if snapshot.config_hash != self.settings.config_hash {
            return Err(StoreError::ConfigHashMismatch {
                stored: snapshot.config_hash.clone(),
                expected: self.settings.config_hash.clone(),
            });
        }
        Ok(())
    }

    /// 两窗口差异：新增/消失按热度降序，升温/降温按 `velocity_z` 差排序。
    ///
    /// 契约规定 `heat` 只在窗口内归一化、不可跨窗口比较，因此升温/降温以
    /// `breakdown.velocity_z` 的差值为准；`heat_delta` 仅随结构返回，供展示参考。
    pub fn window_diff(
        &self,
        before: &Window,
        after: &Window,
        top_k: usize,
    ) -> StoreResult<WindowDiff> {
        let before_snapshot = self.snapshot(before)?;
        let after_snapshot = self.snapshot(after)?;
        let before_cells: BTreeMap<PlaceId, &HeatCell> = before_snapshot
            .field
            .cells
            .iter()
            .map(|cell| (cell.place.clone(), cell))
            .collect();
        let after_cells: BTreeMap<PlaceId, &HeatCell> = after_snapshot
            .field
            .cells
            .iter()
            .map(|cell| (cell.place.clone(), cell))
            .collect();

        let mut added = Vec::new();
        for (place, cell) in &after_cells {
            if !before_cells.contains_key(place) {
                added.push(place_delta(place.clone(), None, Some(cell)));
            }
        }
        sort_by_heat(&mut added);

        let mut removed = Vec::new();
        for (place, cell) in &before_cells {
            if !after_cells.contains_key(place) {
                removed.push(place_delta(place.clone(), Some(cell), None));
            }
        }
        sort_by_heat(&mut removed);

        let mut heated = Vec::new();
        let mut cooled = Vec::new();
        for (place, before_cell) in &before_cells {
            if let Some(after_cell) = after_cells.get(place) {
                let delta = place_delta(place.clone(), Some(before_cell), Some(after_cell));
                if delta.velocity_z_delta > 0.0 {
                    heated.push(delta);
                } else if delta.velocity_z_delta < 0.0 {
                    cooled.push(delta);
                }
            }
        }
        heated.sort_by(|a, b| {
            b.velocity_z_delta
                .partial_cmp(&a.velocity_z_delta)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.place.cmp(&b.place))
        });
        cooled.sort_by(|a, b| {
            a.velocity_z_delta
                .partial_cmp(&b.velocity_z_delta)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.place.cmp(&b.place))
        });

        added.truncate(top_k);
        removed.truncate(top_k);
        heated.truncate(top_k);
        cooled.truncate(top_k);

        Ok(WindowDiff {
            before: before.clone(),
            after: after.clone(),
            top_k,
            added,
            removed,
            heated,
            cooled,
        })
    }

    /// 单个地点的历史曲线，按窗口开始时间升序；缺失窗口不补点。
    pub fn place_history(&self, place: &PlaceId) -> StoreResult<Vec<PlaceHistoryPoint>> {
        let mut out = Vec::new();
        for snapshot in self.snapshots()? {
            if let Some(cell) = snapshot.field.cell(place) {
                out.push(PlaceHistoryPoint {
                    window: snapshot.field.window.clone(),
                    heat: cell.heat,
                    velocity_z: cell.breakdown.velocity_z,
                    doc_count: cell.doc_count,
                    state: cell.state,
                    trend: cell.trend,
                });
            }
        }
        Ok(out)
    }

    /// 某窗口的来源贡献明细：文档数降序、来源标识升序。
    pub fn source_contributions(&self, window: &Window) -> StoreResult<Vec<SourceContribution>> {
        // 先走一次校验版本/指纹的快照读取，过期数据不得进入来源统计。
        self.snapshot(window)?;
        let conn = self.connection()?;
        let mut stmt = conn.prepare(
            "SELECT source_id, doc_count FROM snapshot_sources\n\
             WHERE window_start = ?1 AND window_end = ?2 AND granularity = ?3\n\
             ORDER BY doc_count DESC, source_id ASC",
        )?;
        let rows = stmt.query_map(
            params![
                timestamp(window.start_utc),
                timestamp(window.end_utc),
                window.granularity.slug()
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?;

        let mut raw = Vec::new();
        let mut total: u64 = 0;
        for row in rows {
            let (source, doc_count) = row?;
            let doc_count = u32::try_from(doc_count)
                .map_err(|_| StoreError::SnapshotCorrupt("来源文档数为负或溢出".to_owned()))?;
            total += u64::from(doc_count);
            raw.push((source, doc_count));
        }

        raw.into_iter()
            .map(|(source, doc_count)| {
                let share = if total == 0 {
                    0.0
                } else {
                    round4(doc_count as f32 / total as f32)
                };
                Ok(SourceContribution {
                    source: SourceId::new(&source)?,
                    doc_count,
                    share,
                })
            })
            .collect::<StoreResult<Vec<_>>>()
    }

    /// 开始一次运行记录。
    pub fn start_run(&self, kind: RunKind, window: Option<&Window>) -> StoreResult<i64> {
        let started_at = Utc::now();
        let (start, end, granularity) = match window {
            Some(window) => (
                Some(timestamp(window.start_utc)),
                Some(timestamp(window.end_utc)),
                Some(window.granularity.slug()),
            ),
            None => (None, None, None),
        };
        let conn = self.connection()?;
        conn.execute(
            "INSERT INTO runs (\
                 kind, status, window_start, window_end, granularity, algo_version, config_hash, started_at\
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                kind.slug(),
                RunStatus::Running.slug(),
                start,
                end,
                granularity,
                self.settings.algo_version,
                self.settings.config_hash,
                timestamp(started_at),
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// 标记运行成功并写入计数。
    pub fn finish_run(&self, run_id: i64, counts: RunCounts) -> StoreResult<()> {
        let conn = self.connection()?;
        let changed = conn.execute(
            "UPDATE runs SET status = ?1, finished_at = ?2, documents = ?3, places = ?4, keywords = ?5\n\
             WHERE run_id = ?6",
            params![
                RunStatus::Succeeded.slug(),
                timestamp(Utc::now()),
                i64::from(counts.documents),
                i64::from(counts.places),
                i64::from(counts.keywords),
                run_id,
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::SnapshotMissing(format!("运行记录 {run_id}")));
        }
        Ok(())
    }

    /// 标记运行失败并记录错误；已结束的成功/失败运行保持不变。
    pub fn fail_run(&self, run_id: i64, error: &str) -> StoreResult<()> {
        let conn = self.connection()?;
        let changed = conn.execute(
            "UPDATE runs SET status = ?1, finished_at = ?2, error = ?3\n\
             WHERE run_id = ?4 AND status = ?5",
            params![
                RunStatus::Failed.slug(),
                timestamp(Utc::now()),
                error,
                run_id,
                RunStatus::Running.slug()
            ],
        )?;
        if changed == 0 {
            let exists = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE run_id = ?1)",
                params![run_id],
                |row| row.get::<_, bool>(0),
            )?;
            if !exists {
                return Err(StoreError::SnapshotMissing(format!("运行记录 {run_id}")));
            }
        }
        Ok(())
    }

    /// 读取运行记录。
    pub fn run(&self, run_id: i64) -> StoreResult<Option<RunRecord>> {
        let conn = self.connection()?;
        let row = conn
            .query_row(
                "SELECT run_id, kind, status, window_start, window_end, granularity, algo_version, \
                     config_hash, started_at, finished_at, documents, places, keywords, error\n\
                 FROM runs WHERE run_id = ?1",
                params![run_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, i64>(10)?,
                        row.get::<_, i64>(11)?,
                        row.get::<_, i64>(12)?,
                        row.get::<_, Option<String>>(13)?,
                    ))
                },
            )
            .optional()?;

        let Some(row) = row else {
            return Ok(None);
        };
        let kind = RunKind::parse(&row.1)
            .ok_or_else(|| StoreError::SnapshotCorrupt(format!("未知运行类型 {}", row.1)))?;
        let status = RunStatus::parse(&row.2)
            .ok_or_else(|| StoreError::SnapshotCorrupt(format!("未知运行状态 {}", row.2)))?;
        let window = match (row.3.as_deref(), row.4.as_deref(), row.5.as_deref()) {
            (Some(start), Some(end), Some(granularity)) => {
                Some(make_window(start, end, granularity)?)
            }
            (None, None, None) => None,
            _ => {
                return Err(StoreError::SnapshotCorrupt(
                    "运行记录的窗口字段不完整".to_owned(),
                ));
            }
        };
        let counts = |value: i64| -> StoreResult<u32> {
            u32::try_from(value)
                .map_err(|_| StoreError::SnapshotCorrupt("运行计数为负或溢出".to_owned()))
        };

        Ok(Some(RunRecord {
            id: row.0,
            kind,
            status,
            window,
            algo_version: row.6,
            config_hash: row.7,
            started_at: parse_timestamp(&row.8)?,
            finished_at: row.9.as_deref().map(parse_timestamp).transpose()?,
            documents: counts(row.10)?,
            places: counts(row.11)?,
            keywords: counts(row.12)?,
            error: row.13,
        }))
    }
}

impl HeatFieldSource for Store {
    fn load(&self, window: &Window) -> ContractResult<HeatField> {
        let snapshot = self.snapshot(window).map_err(contract_error)?;
        Ok(snapshot.field)
    }

    fn available_windows(&self) -> ContractResult<Vec<Window>> {
        self.windows().map_err(contract_error)
    }

    fn coverage(&self, window: &Window) -> ContractResult<Option<WindowCoverage>> {
        Store::coverage(self, window)
            .map(Some)
            .map_err(contract_error)
    }
}

fn contract_error(err: StoreError) -> ContractError {
    ContractError::InvalidConfig(format!("存储层：{err}"))
}

/// `documents` 行只保留发布时间索引，避免覆盖统计重复解析整份文档。
#[derive(Deserialize)]
struct PublishedAtIndex {
    #[serde(default)]
    published_at: Option<DateTime<Utc>>,
}

fn indexed_published_at(normalized_json: &str) -> StoreResult<Option<DateTime<Utc>>> {
    let index: PublishedAtIndex = serde_json::from_str(normalized_json)?;
    Ok(index.published_at)
}

/// 以窗口起点对齐的 15 分钟桶序号；窗口内时刻的偏移非负。
fn gdelt_bucket(window: &Window, at: DateTime<Utc>) -> i64 {
    (at - window.start_utc)
        .num_seconds()
        .div_euclid(GDELT_BATCH_MINUTES * 60)
}

/// 窗口应覆盖的批次数 = ceil(窗口秒数 / 批间隔)；不足一个批次时不可判定。
fn expected_gdelt_batches(window: &Window) -> Option<u32> {
    let batch = GDELT_BATCH_MINUTES * 60;
    let span = window.duration().num_seconds();
    if span < batch {
        return None;
    }
    let batches = (span / batch) + i64::from(span % batch != 0);
    u32::try_from(batches).ok()
}

fn count_to_u32(count: usize, label: &str) -> StoreResult<u32> {
    u32::try_from(count).map_err(|_| StoreError::DocumentCorrupt(format!("{label}超过 u32 上限")))
}

fn write_documents(tx: &Transaction<'_>, docs: &[DocumentInput<'_>]) -> StoreResult<()> {
    let mut stmt = tx.prepare(
        "INSERT INTO documents (\
             doc_id, source_id, publisher_id, canonical_url, title, summary, published_at, \
             time_quality, fetched_at, lang, geo_hints_json, raw_json, normalized_json, anchored_json\
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)\n\
         ON CONFLICT(doc_id) DO UPDATE SET\n\
             source_id = excluded.source_id,\n\
             publisher_id = COALESCE(documents.publisher_id, excluded.publisher_id),\n\
             canonical_url = excluded.canonical_url,\n\
             title = excluded.title,\n\
             summary = excluded.summary,\n\
             published_at = documents.published_at,\n\
             time_quality = COALESCE(documents.time_quality, excluded.time_quality),\n\
             fetched_at = excluded.fetched_at,\n\
             lang = excluded.lang,\n\
             geo_hints_json = excluded.geo_hints_json,\n\
             raw_json = excluded.raw_json,\n\
             normalized_json = excluded.normalized_json,\n\
             anchored_json = excluded.anchored_json",
    )?;
    let mut existing =
        tx.prepare("SELECT published_at, time_quality FROM documents WHERE doc_id = ?1")?;
    for doc in docs {
        let mut normalized = doc.normalized.clone();
        let mut anchored = doc.anchored.clone();
        // 首见冻结：已存在行的发布时间与时间质量不随重抓改变，JSON 镜像也保持一致。
        let prior: Option<(Option<String>, Option<String>)> = existing
            .query_row(params![normalized.id.to_hex()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        if let Some((prior_published, prior_quality)) = prior {
            normalized.published_at = prior_published.as_deref().and_then(parse_indexed_time);
            normalized.time_quality = prior_quality
                .as_deref()
                .and_then(parse_time_quality)
                .unwrap_or(normalized.time_quality);
            anchored.doc.published_at = normalized.published_at;
            anchored.doc.time_quality = normalized.time_quality;
        }

        stmt.execute(params![
            normalized.id.to_hex(),
            normalized.source.as_str(),
            normalized
                .publisher
                .as_ref()
                .map(pinfall_types::PublisherId::as_str),
            normalized.canonical_url,
            normalized.title,
            normalized.summary,
            normalized.published_at.map(precise_timestamp),
            time_quality_slug(normalized.time_quality),
            precise_timestamp(normalized.fetched_at),
            lang_slug(normalized.lang),
            to_canonical_json(&normalized.geo_hints)?,
            to_canonical_json(doc.raw)?,
            to_canonical_json(&normalized)?,
            to_canonical_json(&anchored)?,
        ])?;
    }
    Ok(())
}

/// 读取既有行的时间必需值：新格式是 RFC3339，schema v1 旧行是整秒文本。
fn parse_indexed_time(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|at| at.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            raw.parse::<i64>()
                .ok()
                .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        })
}

/// 稳定的时间质量字符串键。
fn time_quality_slug(quality: TimeQuality) -> &'static str {
    match quality {
        TimeQuality::PreciselyPublished => "precisely_published",
        TimeQuality::DayOnly => "day_only",
        TimeQuality::BatchOnly => "batch_only",
    }
}

fn parse_time_quality(raw: &str) -> Option<TimeQuality> {
    match raw {
        "precisely_published" => Some(TimeQuality::PreciselyPublished),
        "day_only" => Some(TimeQuality::DayOnly),
        "batch_only" => Some(TimeQuality::BatchOnly),
        _ => None,
    }
}

fn write_run_success(tx: &Transaction<'_>, run_id: i64, counts: RunCounts) -> StoreResult<()> {
    let changed = tx.execute(
        "UPDATE runs SET status = ?1, finished_at = ?2, documents = ?3, places = ?4, keywords = ?5\n\
         WHERE run_id = ?6",
        params![
            RunStatus::Succeeded.slug(),
            timestamp(Utc::now()),
            i64::from(counts.documents),
            i64::from(counts.places),
            i64::from(counts.keywords),
            run_id,
        ],
    )?;
    if changed == 0 {
        return Err(StoreError::SnapshotMissing(format!("运行记录 {run_id}")));
    }
    Ok(())
}

const MIRROR_INTENT_VERSION: u32 = 1;
const MIRROR_INTENT_FILE: &str = ".mirror-intent";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MirrorIntent {
    version: u32,
    file_name: String,
    window_start: String,
    window_end: String,
    granularity: String,
    run_id: Option<i64>,
    #[serde(default)]
    recovery_run_ids: Vec<i64>,
}

impl MirrorIntent {
    fn new(field: &HeatField, run_id: Option<i64>, recovery_run_ids: Vec<i64>) -> Self {
        Self {
            version: MIRROR_INTENT_VERSION,
            file_name: snapshot_file_name(field),
            window_start: timestamp(field.window.start_utc),
            window_end: timestamp(field.window.end_utc),
            granularity: field.window.granularity.slug().to_owned(),
            run_id,
            recovery_run_ids,
        }
    }

    fn window(&self) -> StoreResult<Window> {
        if self.version != MIRROR_INTENT_VERSION {
            return Err(StoreError::SnapshotCorrupt(format!(
                "未知镜像意图版本 {}",
                self.version
            )));
        }
        let window = make_window(&self.window_start, &self.window_end, &self.granularity)?;
        if self.file_name != snapshot_file_name_for_window(&window) {
            return Err(StoreError::SnapshotCorrupt(
                "镜像意图的文件名与窗口不一致".to_owned(),
            ));
        }
        Ok(window)
    }
}

struct PreparedMirror {
    previous_mirror: Option<Vec<u8>>,
    staged: Option<atomic::StagedWrite>,
}

fn write_mirror_intent(dir: &Path, intent: &MirrorIntent) -> StoreResult<()> {
    let mut bytes = to_canonical_json(intent)?.into_bytes();
    bytes.push(b'\n');
    atomic::stage(&dir.join(MIRROR_INTENT_FILE), &bytes)?.commit()?;
    Ok(())
}

fn recover_on_open(conn: &mut Connection, snapshot_dir: Option<&Path>) -> StoreResult<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Err(recovery_error) = recover_mirror_intent(&tx, snapshot_dir) {
        return Err(rollback_without_mirror(tx, recovery_error));
    }
    tx.commit()?;
    Ok(())
}

fn recover_mirror_intent(
    tx: &Transaction<'_>,
    snapshot_dir: Option<&Path>,
) -> StoreResult<Vec<i64>> {
    let Some(dir) = snapshot_dir else {
        return Ok(Vec::new());
    };
    let Some(bytes) = read_mirror(&dir.join(MIRROR_INTENT_FILE))? else {
        return Ok(Vec::new());
    };
    let intent: MirrorIntent = serde_json::from_slice(&bytes)?;
    let window = intent.window()?;
    let mirror = dir.join(&intent.file_name);
    let canonical = tx
        .query_row(
            "SELECT canonical_json FROM snapshots\n\
             WHERE window_start = ?1 AND window_end = ?2 AND granularity = ?3",
            params![
                timestamp(window.start_utc),
                timestamp(window.end_utc),
                window.granularity.slug()
            ],
            |row| row.get::<_, String>(0),
        )
        .optional()?;

    if let Some(canonical) = canonical {
        let mut expected = canonical.into_bytes();
        expected.push(b'\n');
        if read_mirror(&mirror)?.as_deref() != Some(expected.as_slice()) {
            atomic::stage(&mirror, &expected)?.commit()?;
        }
    } else {
        restore_mirror(&mirror, None)?;
    }

    let mut recovered_run_ids = Vec::new();
    for run_id in intent.run_id.into_iter().chain(intent.recovery_run_ids) {
        let changed = tx.execute(
            "UPDATE runs SET status = ?1, finished_at = ?2, error = ?3\n\
             WHERE run_id = ?4 AND status = ?5",
            params![
                RunStatus::Failed.slug(),
                timestamp(Utc::now()),
                "构建在镜像提交后、数据库成功记录前中断；已按 SQLite canonical 状态对账镜像",
                run_id,
                RunStatus::Running.slug()
            ],
        )?;
        if changed == 1 {
            recovered_run_ids.push(run_id);
        }
    }
    Ok(recovered_run_ids)
}

fn rollback_without_mirror(tx: Transaction<'_>, commit_error: StoreError) -> StoreError {
    match tx.rollback() {
        Ok(()) => commit_error,
        Err(rollback_error) => StoreError::Rollback {
            commit: commit_error.to_string(),
            rollback: rollback_error.to_string(),
        },
    }
}

fn rollback_and_restore(
    tx: Transaction<'_>,
    commit_error: StoreError,
    mirror: Option<&Path>,
    previous_mirror: Option<&[u8]>,
) -> StoreError {
    let rollback = tx.rollback().err();
    let recovery = mirror.and_then(|path| restore_mirror(path, previous_mirror).err());
    combine_commit_errors(commit_error, rollback, recovery)
}

fn combine_commit_errors(
    commit_error: StoreError,
    rollback: Option<rusqlite::Error>,
    recovery: Option<std::io::Error>,
) -> StoreError {
    match (rollback, recovery) {
        (None, None) => commit_error,
        (Some(rollback), None) => StoreError::Rollback {
            commit: commit_error.to_string(),
            rollback: rollback.to_string(),
        },
        (None, Some(recovery)) => StoreError::MirrorRecovery {
            commit: commit_error.to_string(),
            recovery: recovery.to_string(),
        },
        (Some(rollback), Some(recovery)) => StoreError::CommitRecovery {
            commit: commit_error.to_string(),
            rollback: rollback.to_string(),
            recovery: recovery.to_string(),
        },
    }
}

fn read_mirror(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn restore_mirror(path: &Path, previous: Option<&[u8]>) -> std::io::Result<()> {
    match previous {
        Some(bytes) => atomic::stage(path, bytes)?.commit(),
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        },
    }
}

fn decode_document(raw: &str, normalized: &str, anchored: &str) -> StoreResult<StoredDocument> {
    Ok(StoredDocument {
        raw: serde_json::from_str(raw)?,
        normalized: serde_json::from_str(normalized)?,
        anchored: serde_json::from_str(anchored)?,
    })
}

fn snapshot_file_name(field: &HeatField) -> String {
    snapshot_file_name_for_window(&field.window)
}

fn snapshot_file_name_for_window(window: &Window) -> String {
    format!(
        "snapshot-{}-{}-{}.json",
        window.granularity.slug(),
        compact_timestamp(window.start_utc),
        compact_timestamp(window.end_utc)
    )
}

fn window_token(window: &Window) -> String {
    format!(
        "{}/{}/{}",
        window.granularity.slug(),
        timestamp(window.start_utc),
        timestamp(window.end_utc)
    )
}

fn place_delta(place: PlaceId, before: Option<&HeatCell>, after: Option<&HeatCell>) -> PlaceDelta {
    let (name_en, name_zh) = after
        .or(before)
        .map(|cell| (cell.name_en.clone(), cell.name_zh.clone()))
        .unwrap_or_default();
    let heat_before = before.map(|cell| cell.heat);
    let heat_after = after.map(|cell| cell.heat);
    let velocity_z_before = before.map(|cell| cell.breakdown.velocity_z);
    let velocity_z_after = after.map(|cell| cell.breakdown.velocity_z);
    PlaceDelta {
        place,
        name_en,
        name_zh,
        heat_before,
        heat_after,
        velocity_z_before,
        velocity_z_after,
        heat_delta: round4(heat_after.unwrap_or(0.0) - heat_before.unwrap_or(0.0)),
        velocity_z_delta: round4(
            velocity_z_after.unwrap_or(0.0) - velocity_z_before.unwrap_or(0.0),
        ),
    }
}

fn sort_by_heat(items: &mut [PlaceDelta]) {
    items.sort_by(|a, b| {
        b.heat_after
            .unwrap_or(0.0)
            .partial_cmp(&a.heat_after.unwrap_or(0.0))
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.place.cmp(&b.place))
    });
}

fn timestamp(at: DateTime<Utc>) -> String {
    let precision = if at.timestamp_subsec_nanos() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Nanos
    };
    at.to_rfc3339_opts(precision, true)
}

/// 文档时间索引使用固定九位小数，保证新旧整秒记录与小数秒记录可按文本比较。
fn precise_timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn compact_timestamp(at: DateTime<Utc>) -> String {
    let whole = at.format("%Y%m%dT%H%M%S");
    let nanos = at.timestamp_subsec_nanos();
    if nanos == 0 {
        format!("{whole}Z")
    } else {
        format!("{whole}.{nanos:09}Z")
    }
}

fn parse_timestamp(raw: &str) -> StoreResult<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc))
}

fn make_window(start: &str, end: &str, granularity: &str) -> StoreResult<Window> {
    let granularity = match granularity {
        "day" => pinfall_types::Granularity::Day,
        "week" => pinfall_types::Granularity::Week,
        "month" => pinfall_types::Granularity::Month,
        "custom" => pinfall_types::Granularity::Custom,
        other => {
            return Err(StoreError::SnapshotCorrupt(format!("未知窗口粒度 {other}")));
        }
    };
    let window = Window::new(parse_timestamp(start)?, parse_timestamp(end)?, granularity)?;
    Ok(window)
}

fn lang_slug(lang: Lang) -> &'static str {
    match lang {
        Lang::Zh => "zh",
        Lang::En => "en",
        Lang::Fr => "fr",
        Lang::De => "de",
        Lang::Es => "es",
        Lang::Unknown => "unknown",
    }
}
