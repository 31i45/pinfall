//! 「N/M 源可用」的视图模型：把 CLI 写出的 `<db>.sources.json` 映射成界面状态。
//!
//! 这里是纯映射：不读文件、不碰 egui。数据来源是 [`pinfall_cli::source_report`]，
//! 桌面壳从不解析子进程 stdout 或自然语言日志。
//!
//! 显示规则（避免伪造）：
//! - 演示数据、没有本地库、没有旁车文件、文件与当前快照对不上 → [`SourceHealth::Hidden`]，
//!   界面上不出现任何 N/M 数字；
//! - 全部成功 → [`SourceHealth::AllOk`]，用与新鲜度徽标同级的弱化样式，不抢注意力；
//! - 有失败/超时/未启动 → [`SourceHealth::Degraded`]，逐源列出，可悬浮查看。

use chrono::{DateTime, Utc};
use pinfall_cli::source_report::{SourceReport, SourceState};

use crate::i18n::{Labels, fill};

/// 一个非成功来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceProblem {
    /// 来源标识，例如 `bbc.world`。
    pub source: String,
    /// 结局。
    pub state: SourceState,
    /// 失败原因；超时与未启动没有。
    pub detail: Option<String>,
}

/// 顶栏要显示的来源健康度。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceHealth {
    /// 不显示：演示数据、无库、无报告或报告与当前快照不匹配。
    Hidden,
    /// 全部来源成功。
    AllOk {
        /// 来源总数。
        total: usize,
    },
    /// 有部分来源不可用。
    Degraded {
        /// 可用数。
        ok: usize,
        /// 总数。
        total: usize,
        /// 非成功来源，按采集注入顺序。
        problems: Vec<SourceProblem>,
    },
}

impl SourceHealth {
    /// 顶栏徽标文本；[`SourceHealth::Hidden`] 返回 `None`。
    ///
    /// 部分失败时前缀 `⚠`：颜色之外再给一个不依赖颜色的线索。
    pub fn badge(&self, labels: &Labels) -> Option<String> {
        match self {
            Self::Hidden => None,
            Self::AllOk { total } => Some(counts_text(labels, *total, *total)),
            Self::Degraded { ok, total, .. } => {
                Some(format!("⚠ {}", counts_text(labels, *ok, *total)))
            }
        }
    }

    /// 悬浮说明：第一行声明数字的出处，之后逐条列出非成功来源。
    ///
    /// 成功时也给出处，用户才知道这个数字描述的是哪一次刷新而不是永久承诺。
    pub fn tooltip(&self, labels: &Labels) -> Option<String> {
        let mut lines = vec![labels.status.sources_detail.clone()];
        if let Self::Degraded { problems, .. } = self {
            lines.extend(problems.iter().map(|problem| {
                let state = match problem.state {
                    SourceState::Succeeded => String::new(),
                    SourceState::Failed => fill(
                        &labels.status.source_failed,
                        &[("detail", problem.detail.as_deref().unwrap_or(""))],
                    ),
                    SourceState::Timeout => labels.status.source_timeout.clone(),
                    SourceState::Cancelled => labels.status.source_cancelled.clone(),
                };
                format!("{} · {state}", problem.source)
            }));
        }
        if matches!(self, Self::Hidden) {
            return None;
        }
        Some(lines.join("\n"))
    }
}

fn counts_text(labels: &Labels, ok: usize, total: usize) -> String {
    fill(
        &labels.status.sources_available,
        &[("ok", &ok.to_string()), ("total", &total.to_string())],
    )
}

/// 把报告映射成界面状态。
///
/// `stored_at` 必须是当前屏幕上那份快照的写入时刻：报告只描述它被写出时的那次构建，
/// 对不上就当作未知，宁可不显示也不给过期数字。
pub fn classify(
    report: Option<&SourceReport>,
    demo: bool,
    stored_at: Option<DateTime<Utc>>,
) -> SourceHealth {
    if demo {
        return SourceHealth::Hidden;
    }
    let Some(report) = report else {
        return SourceHealth::Hidden;
    };
    if report.total == 0 || !report.matches_snapshot(stored_at) {
        return SourceHealth::Hidden;
    }
    let problems = report
        .problems()
        .map(|entry| SourceProblem {
            source: entry.id.clone(),
            state: entry.state,
            detail: entry.detail.clone(),
        })
        .collect::<Vec<_>>();
    if problems.is_empty() {
        SourceHealth::AllOk {
            total: report.total,
        }
    } else {
        // 可用数按逐源状态重新数一遍，不直接用文件里的 `ok` 字段：
        // 两个来源的计数不一致时，界面上的数字必须和逐条列表自洽。
        SourceHealth::Degraded {
            ok: report.total.saturating_sub(problems.len()),
            total: report.total,
            problems,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{I18n, Language};
    use pinfall_cli::source_report::{SCHEMA, SourceEntry};
    use pinfall_types::{Granularity, Window};

    fn window() -> Window {
        let end = DateTime::parse_from_rfc3339("2026-12-15T00:00:00Z")
            .expect("时间")
            .with_timezone(&Utc);
        Window::ending_at(end, Granularity::Day).expect("窗口")
    }

    fn report(
        sources: Vec<(&str, SourceState, Option<&str>)>,
        stored_at: DateTime<Utc>,
    ) -> SourceReport {
        let entries = sources
            .into_iter()
            .map(|(id, state, detail)| SourceEntry {
                id: id.to_owned(),
                state,
                detail: detail.map(str::to_owned),
            })
            .collect::<Vec<_>>();
        let total = entries.len();
        let ok = entries
            .iter()
            .filter(|entry| entry.state == SourceState::Succeeded)
            .count();
        SourceReport {
            schema: SCHEMA,
            written_at: stored_at.to_rfc3339(),
            window: "2026-12-14T00:00:00+00:00..2026-12-15T00:00:00+00:00".to_owned(),
            stored_at_unix: Some(stored_at.timestamp()),
            total,
            ok,
            failed: entries
                .iter()
                .filter(|entry| entry.state == SourceState::Failed)
                .count(),
            timeout: entries
                .iter()
                .filter(|entry| entry.state == SourceState::Timeout)
                .count(),
            cancelled: entries
                .iter()
                .filter(|entry| entry.state == SourceState::Cancelled)
                .count(),
            sources: entries,
        }
    }

    #[test]
    fn demo_never_shows_a_source_count() {
        let stored_at = Utc::now();
        let report = report(
            vec![("people.world", SourceState::Succeeded, None)],
            stored_at,
        );
        assert_eq!(
            classify(Some(&report), true, Some(stored_at)),
            SourceHealth::Hidden,
            "演示数据没有采集过程，不能显示 N/M"
        );
        assert_eq!(
            classify(
                Some(&report),
                false,
                Some(stored_at + chrono::Duration::seconds(1))
            ),
            SourceHealth::Hidden,
            "报告对不上当前快照时按未知处理"
        );
    }

    #[test]
    fn missing_report_or_missing_snapshot_is_hidden() {
        assert_eq!(
            classify(None, false, Some(Utc::now())),
            SourceHealth::Hidden
        );
        let stored_at = Utc::now();
        let one = report(vec![("npr.world", SourceState::Succeeded, None)], stored_at);
        assert_eq!(
            classify(Some(&one), false, None),
            SourceHealth::Hidden,
            "没有 stored_at（旧库/无快照写入时刻）时不能伪造 N/M"
        );
        let empty = report(Vec::new(), stored_at);
        assert_eq!(
            classify(Some(&empty), false, Some(stored_at)),
            SourceHealth::Hidden,
            "空报告没有可用的分母"
        );
    }

    #[test]
    fn all_sources_ok_stays_quiet() {
        let stored_at = Utc::now();
        let report = report(
            vec![
                ("people.world", SourceState::Succeeded, None),
                ("npr.world", SourceState::Succeeded, None),
            ],
            stored_at,
        );
        let health = classify(Some(&report), false, Some(stored_at));
        assert_eq!(health, SourceHealth::AllOk { total: 2 });
        let zh = I18n::embedded(Language::Zh).expect("文案");
        assert_eq!(health.badge(zh.labels()).as_deref(), Some("2/2 源可用"));
        assert!(
            !health.badge(zh.labels()).expect("文本").starts_with('⚠'),
            "全部成功时不能挂警告标记"
        );
        let tooltip = health.tooltip(zh.labels()).expect("悬浮说明");
        assert_eq!(tooltip, "最近一次刷新的来源状态");
    }

    #[test]
    fn partial_failure_lists_every_problem_source() {
        let stored_at = Utc::now();
        let report = report(
            vec![
                ("people.world", SourceState::Succeeded, None),
                ("bbc.world", SourceState::Failed, Some("connect timeout")),
                ("guardian.world", SourceState::Timeout, None),
                ("nyt.world", SourceState::Cancelled, None),
            ],
            stored_at,
        );
        let health = classify(Some(&report), false, Some(stored_at));
        let SourceHealth::Degraded {
            ok,
            total,
            problems,
        } = &health
        else {
            panic!("部分失败必须是 Degraded：{health:?}");
        };
        assert_eq!((*ok, *total), (1, 4));
        assert_eq!(problems.len(), 3);
        assert_eq!(problems[0].source, "bbc.world");
        assert_eq!(problems[0].detail.as_deref(), Some("connect timeout"));

        let zh = I18n::embedded(Language::Zh).expect("文案");
        let badge = health.badge(zh.labels()).expect("徽标");
        assert!(badge.contains("1/4 源可用"), "{badge}");
        assert!(badge.starts_with('⚠'), "{badge}");
        let tooltip = health.tooltip(zh.labels()).expect("悬浮说明");
        assert!(tooltip.starts_with("最近一次刷新的来源状态"), "{tooltip}");
        assert!(
            tooltip.contains("bbc.world · 失败：connect timeout"),
            "{tooltip}"
        );
        assert!(tooltip.contains("guardian.world · 超时未完成"), "{tooltip}");
        assert!(tooltip.contains("nyt.world · 截止前未启动"), "{tooltip}");
        assert!(!tooltip.contains("people.world"), "成功的来源不进悬浮列表");

        let en = I18n::embedded(Language::En).expect("文案");
        let badge = health.badge(en.labels()).expect("徽标");
        assert!(badge.contains("1/4 sources available"), "{badge}");
        let tooltip = health.tooltip(en.labels()).expect("悬浮说明");
        assert!(
            tooltip.contains("bbc.world · failed: connect timeout"),
            "{tooltip}"
        );
        assert!(tooltip.contains("guardian.world · timed out"), "{tooltip}");
    }

    #[test]
    fn report_window_matches_the_window_under_test() {
        // 报告里的窗口串只用于人工排查，但格式必须稳定，不能被本地时区改变。
        let report = report(Vec::new(), Utc::now());
        assert_eq!(
            report.window,
            format!(
                "{}..{}",
                window().start_utc.to_rfc3339(),
                window().end_utc.to_rfc3339()
            )
        );
    }
}
