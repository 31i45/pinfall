//! 窗口覆盖摘要：回答「这个窗口采了多少、缺多少」。
//!
//! 覆盖摘要从 `documents` 表实时计算，不进入 [`crate::HeatField`] schema，
//! 也不写入快照：读取旧库时摘要按其数据现算，缺少 GDELT 文档时显式标记为不可判定，
//! 不会被误认为「完整窗口」。

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::time::Window;

/// GDELT 批次的标称间隔（分钟）。
pub const GDELT_BATCH_MINUTES: i64 = 15;

/// GDELT 来源标识前缀；`source_id` 以此开头的文档参与批次覆盖统计。
pub const GDELT_SOURCE_PREFIX: &str = "gdelt";

/// 一个窗口的采集覆盖摘要。
///
/// 术语：
///
/// - `documents`：窗口内已入库文档数；
/// - `distinct_sources`：这些文档覆盖的不同来源数；
/// - `earliest/latest_published_at`：窗口内文档的最早/最晚发布时间；
/// - `gdelt_batches_observed`：GDELT 文档按 15 分钟桶去重后的批次数；
/// - `gdelt_batches_expected`：按窗口长度推算应有批次数；`None` 表示不可判定。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowCoverage {
    /// 摘要所属窗口。
    pub window: Window,
    /// 窗口内文档数。
    #[serde(default)]
    pub documents: u32,
    /// 窗口内不同来源数。
    #[serde(default)]
    pub distinct_sources: u32,
    /// 窗口内最早的发布时间。
    #[serde(default)]
    pub earliest_published_at: Option<DateTime<Utc>>,
    /// 窗口内最晚的发布时间。
    #[serde(default)]
    pub latest_published_at: Option<DateTime<Utc>>,
    /// 已观察到的 GDELT 批次数（按 15 分钟桶去重）。
    #[serde(default)]
    pub gdelt_batches_observed: u32,
    /// 窗口应覆盖的 GDELT 批次数；`None` 表示不可判定（没有 GDELT 文档或窗口不足 15 分钟）。
    #[serde(default)]
    pub gdelt_batches_expected: Option<u32>,
}

impl WindowCoverage {
    /// 空窗口摘要：没有文档，也无法判定 GDELT 覆盖。
    pub fn empty(window: Window) -> Self {
        Self {
            window,
            documents: 0,
            distinct_sources: 0,
            earliest_published_at: None,
            latest_published_at: None,
            gdelt_batches_observed: 0,
            gdelt_batches_expected: None,
        }
    }

    /// 覆盖是否不完整。
    ///
    /// `gdelt_batches_expected` 为 `None` 时无法比较，本方法返回 `false`；
    /// 调用方必须把 `None` 当作「未知」单独展示，不得据此宣称完整。
    pub fn is_partial(&self) -> bool {
        self.gdelt_batches_expected
            .is_some_and(|expected| self.gdelt_batches_observed < expected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Granularity;

    fn window() -> Window {
        use chrono::TimeZone;

        let end = Utc
            .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻合法");
        Window::ending_at(end, Granularity::Day).expect("合法窗口")
    }

    #[test]
    fn empty_coverage_is_unknown_not_complete() {
        let coverage = WindowCoverage::empty(window());
        assert_eq!(coverage.documents, 0);
        assert_eq!(coverage.gdelt_batches_expected, None);
        assert!(
            !coverage.is_partial(),
            "未知覆盖不能通过 is_partial 断言完整"
        );
    }

    #[test]
    fn partial_requires_both_counts() {
        let mut coverage = WindowCoverage::empty(window());
        coverage.gdelt_batches_observed = 2;
        coverage.gdelt_batches_expected = Some(96);
        assert!(coverage.is_partial());

        coverage.gdelt_batches_observed = 96;
        assert!(!coverage.is_partial());
    }

    #[test]
    fn serde_defaults_keep_old_documents_readable() {
        let json = format!(
            r#"{{"window":{}}}"#,
            serde_json::to_string(&window()).expect("窗口序列化")
        );
        let coverage: WindowCoverage = serde_json::from_str(&json).expect("缺字段必须可解析");
        assert_eq!(coverage.documents, 0);
        assert_eq!(coverage.distinct_sources, 0);
        assert_eq!(coverage.gdelt_batches_observed, 0);
        assert_eq!(coverage.gdelt_batches_expected, None);
    }
}
