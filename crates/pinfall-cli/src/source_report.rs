//! 采集结果的机读旁车文件：`<db>.sources.json`。
//!
//! 桌面壳**不解析**子进程的 stdout：`sources=… ok=…` 这类汇总行是给人看的，字段一改
//! 就静默失效，而且是自然语言日志的一部分。`--live build` 成功后把
//! [`pinfall_pipeline::BuildOutput::source_statuses`] 写成这份结构化文件，CLI 写、app 读，
//! 双方共用本模块的 schema 与路径规则。
//!
//! 边界：
//! - 只是**状态旁车**，不进 SQLite schema、不参与快照摘要，删掉不影响数据；
//! - `stored_at_unix` 必须与库里当前快照的写入时刻一致，否则 app 视为「对不上」
//!   并隐藏「N/M 源可用」，避免拿旧报告描述新数据；
//! - 失败/超时的 `detail` 原样保留（可能含 URL 与错误文本），不做本地化。

use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use pinfall_pipeline::{SourceOutcome, SourceStatus};
use pinfall_types::Window;
use serde::{Deserialize, Serialize};

/// 文件格式版本；字段语义变更必须加一。
pub const SCHEMA: u32 = 1;

/// 单个来源的结局，与 [`pinfall_pipeline::SourceOutcome`] 一一对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    /// 抓到数据。
    Succeeded,
    /// 抓取失败。
    Failed,
    /// 全局截止时仍未返回。
    Timeout,
    /// 截止到点后被跳过，未启动。
    Cancelled,
}

/// 一个来源的状态行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceEntry {
    /// 来源标识（与 `source_counts` 用的是同一套 id）。
    pub id: String,
    /// 结局。
    pub state: SourceState,
    /// 失败原因；成功时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// 一轮实时采集的完整来源状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceReport {
    /// 格式版本，必须等于 [`SCHEMA`]。
    pub schema: u32,
    /// 写出时刻（RFC 3339，UTC）。
    pub written_at: String,
    /// 构建窗口，仅用于人工排查。
    pub window: String,
    /// 被描述的那份快照的写入时刻（Unix 秒）；app 用它判断报告是否还对得上当前快照。
    pub stored_at_unix: Option<i64>,
    /// 来源总数。
    pub total: usize,
    /// 成功数。
    pub ok: usize,
    /// 失败数。
    pub failed: usize,
    /// 截止时未返回数。
    pub timeout: usize,
    /// 截止后被跳过数。
    pub cancelled: usize,
    /// 逐源状态，顺序与采集注入顺序一致（确定性输出，不受哈希顺序影响）。
    pub sources: Vec<SourceEntry>,
}

impl SourceReport {
    /// 由一次构建的逐源状态与窗口生成报告。
    pub fn from_statuses(
        statuses: &[SourceStatus],
        window: &Window,
        stored_at: Option<DateTime<Utc>>,
        written_at: DateTime<Utc>,
    ) -> Self {
        let mut ok = 0;
        let mut failed = 0;
        let mut timeout = 0;
        let mut cancelled = 0;
        let sources = statuses
            .iter()
            .map(|status| {
                let (state, detail) = match &status.outcome {
                    SourceOutcome::Succeeded { .. } => {
                        ok += 1;
                        (SourceState::Succeeded, None)
                    }
                    SourceOutcome::Failed { error } => {
                        failed += 1;
                        (SourceState::Failed, Some(error.clone()))
                    }
                    SourceOutcome::TimedOut => {
                        timeout += 1;
                        (SourceState::Timeout, None)
                    }
                    SourceOutcome::Cancelled => {
                        cancelled += 1;
                        (SourceState::Cancelled, None)
                    }
                };
                SourceEntry {
                    id: status.source.to_string(),
                    state,
                    detail,
                }
            })
            .collect();
        Self {
            schema: SCHEMA,
            written_at: written_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            window: format!(
                "{}..{}",
                window.start_utc.to_rfc3339(),
                window.end_utc.to_rfc3339()
            ),
            stored_at_unix: stored_at.map(|at| at.timestamp()),
            total: statuses.len(),
            ok,
            failed,
            timeout,
            cancelled,
            sources,
        }
    }

    /// 报告文件路径：数据库文件**旁边**，不改扩展名，避免和 `.sqlite-wal` 之类混淆。
    ///
    /// `data/pinfall-live.sqlite` → `data/pinfall-live.sqlite.sources.json`。
    pub fn path_for(db: &Path) -> PathBuf {
        let mut name = db
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_else(|| "pinfall.sqlite".into());
        name.push(".sources.json");
        db.with_file_name(name)
    }

    /// 原子写出：先写临时文件再 rename，app 不会读到半个 JSON。
    pub fn write_to(&self, db: &Path) -> std::io::Result<PathBuf> {
        let path = Self::path_for(db);
        let mut tmp = path.clone();
        tmp.set_extension("json.tmp");
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(&tmp, text.as_bytes())?;
        if let Err(error) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(error);
        }
        Ok(path)
    }

    /// 读取报告；文件缺失、JSON 损坏或版本不符都返回 `None`。
    ///
    /// 调用方（桌面壳）据此显示「未知」而不是猜一个数字，因此这里只记日志。
    pub fn load(db: &Path) -> Option<Self> {
        let path = Self::path_for(db);
        let text = std::fs::read_to_string(&path).ok()?;
        let report: Self = match serde_json::from_str(&text) {
            Ok(report) => report,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "来源状态文件无法解析，按未知处理");
                return None;
            }
        };
        if report.schema != SCHEMA {
            tracing::warn!(
                schema = report.schema,
                expected = SCHEMA,
                "来源状态文件版本不符，按未知处理"
            );
            return None;
        }
        Some(report)
    }

    /// 非成功来源（失败/超时/未启动），按注入顺序。
    pub fn problems(&self) -> impl Iterator<Item = &SourceEntry> {
        self.sources
            .iter()
            .filter(|entry| entry.state != SourceState::Succeeded)
    }

    /// 报告是否描述的正是「写入时刻为 `stored_at` 的那份快照」。
    pub fn matches_snapshot(&self, stored_at: Option<DateTime<Utc>>) -> bool {
        match (self.stored_at_unix, stored_at) {
            (Some(report), Some(store)) => report == store.timestamp(),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinfall_types::{Granularity, SourceId};

    fn window() -> Window {
        let end = DateTime::parse_from_rfc3339("2026-12-15T00:00:00Z")
            .expect("时间")
            .with_timezone(&Utc);
        Window::ending_at(end, Granularity::Day).expect("窗口")
    }

    fn status(source: &str, outcome: SourceOutcome) -> SourceStatus {
        SourceStatus {
            source: SourceId::new(source).expect("id"),
            outcome,
        }
    }

    #[test]
    fn report_counts_every_outcome_and_keeps_order() {
        let statuses = vec![
            status("bbc.world", SourceOutcome::Succeeded { items: 12 }),
            status(
                "guardian.world",
                SourceOutcome::Failed {
                    error: "connect timeout".to_owned(),
                },
            ),
            status("npr.world", SourceOutcome::TimedOut),
            status("sbs.news", SourceOutcome::Cancelled),
        ];
        let stored_at = Utc::now();
        let report = SourceReport::from_statuses(&statuses, &window(), Some(stored_at), Utc::now());
        assert_eq!(report.schema, SCHEMA);
        assert_eq!(report.total, 4);
        assert_eq!(report.ok, 1);
        assert_eq!(report.failed, 1);
        assert_eq!(report.timeout, 1);
        assert_eq!(report.cancelled, 1);
        assert_eq!(
            report
                .sources
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["bbc.world", "guardian.world", "npr.world", "sbs.news"]
        );
        assert_eq!(report.sources[1].detail.as_deref(), Some("connect timeout"));
        assert_eq!(report.sources[0].detail, None);
        assert_eq!(
            report
                .problems()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            ["guardian.world", "npr.world", "sbs.news"]
        );
        assert!(report.matches_snapshot(Some(stored_at)));
        assert!(!report.matches_snapshot(Some(stored_at + chrono::Duration::seconds(1))));
        assert!(!report.matches_snapshot(None), "没有快照写入时刻时不认报告");
    }

    #[test]
    fn path_is_next_to_the_database() {
        assert_eq!(
            SourceReport::path_for(Path::new("/data/pinfall-live.sqlite")),
            PathBuf::from("/data/pinfall-live.sqlite.sources.json")
        );
    }

    #[test]
    fn write_then_load_round_trips_and_is_atomic() {
        let dir = std::env::temp_dir().join(format!(
            "pinfall-source-report-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).expect("临时目录");
        let db = dir.join("pinfall-live.sqlite");
        let report = SourceReport::from_statuses(&[], &window(), None, Utc::now());
        let path = report.write_to(&db).expect("写出报告");
        assert_eq!(path, SourceReport::path_for(&db));
        assert!(
            !path.with_extension("json.tmp").exists(),
            "临时文件必须被 rename 掉"
        );
        let loaded = SourceReport::load(&db).expect("读回报告");
        assert_eq!(loaded, report);
        // 损坏的文件不能让桌面壳崩溃或猜数字。
        std::fs::write(&path, b"{").expect("写坏文件");
        assert_eq!(SourceReport::load(&db), None);
        // 缺文件同样是 `None`。
        std::fs::remove_file(&path).expect("删除");
        assert_eq!(SourceReport::load(&db), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
