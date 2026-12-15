//! 观看窗口选择。
//!
//! 产品面只观看一个窗口：最新日窗口。没有日窗口的库（例如只用周粒度构建）依次
//! 回退到周、月、自定义，避免把「没有日窗口」当成「没有数据」。切窗、回放与粒度
//! 切换已从界面移除，CLI 仍保留按窗口回放与对比的能力。

use pinfall_types::{Granularity, Window};

/// 从全部可用窗口中选定唯一观看窗口。
///
/// 同一粒度内取 `end_utc` 最大者，`end_utc` 相同时取 `start_utc` 更大者，
/// 因此结果只由库内容决定，与窗口在输入里的顺序无关。
pub fn latest_window(windows: &[Window]) -> Option<Window> {
    [
        Granularity::Day,
        Granularity::Week,
        Granularity::Month,
        Granularity::Custom,
    ]
    .into_iter()
    .find_map(|granularity| latest_window_of(granularity, windows))
}

/// 指定粒度里最新的窗口。
pub fn latest_window_of(granularity: Granularity, windows: &[Window]) -> Option<Window> {
    windows
        .iter()
        .filter(|window| window.granularity == granularity)
        .max_by(|a, b| {
            a.end_utc
                .cmp(&b.end_utc)
                .then_with(|| a.start_utc.cmp(&b.start_utc))
        })
        .cloned()
}

/// 按记住的粒度恢复观看窗口：该粒度没有数据时退回 [`latest_window`] 的优先级。
///
/// 恢复的是粒度而不是具体的 `end_utc`：常驻应用必须跟着新数据走，不能被上次的
/// 结束时刻钉死在旧窗口上。
pub fn select_window(saved: Option<Granularity>, windows: &[Window]) -> Option<Window> {
    saved
        .and_then(|granularity| latest_window_of(granularity, windows))
        .or_else(|| latest_window(windows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration as ChronoDuration, TimeZone, Utc};

    fn end() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("时刻合法")
    }

    fn day(offset: i64) -> Window {
        Window::ending_at(end() - ChronoDuration::days(offset), Granularity::Day).expect("日窗口")
    }

    #[test]
    fn picks_the_latest_day_window() {
        let earliest = day(2);
        let latest = day(0);
        let middle = day(1);
        // 输入顺序打乱也必须选到最新日窗口。
        let windows = vec![middle.clone(), earliest, latest.clone()];
        assert_eq!(latest_window(&windows), Some(latest));
    }

    #[test]
    fn falls_back_to_week_then_month_without_day_windows() {
        let week = Window::ending_at(end(), Granularity::Week).expect("周窗口");
        let older_week =
            Window::ending_at(end() - ChronoDuration::weeks(1), Granularity::Week).expect("周窗口");
        let windows = vec![older_week, week.clone()];
        assert_eq!(latest_window(&windows), Some(week));

        let month = Window::ending_at(end(), Granularity::Month).expect("月窗口");
        assert_eq!(latest_window(std::slice::from_ref(&month)), Some(month));
    }

    #[test]
    fn prefers_a_day_window_over_a_newer_week_window() {
        let day_window = day(3);
        let week_window = Window::ending_at(end(), Granularity::Week).expect("周窗口");
        assert_eq!(
            latest_window(&[week_window, day_window.clone()]),
            Some(day_window)
        );
    }

    #[test]
    fn empty_input_has_no_window() {
        assert_eq!(latest_window(&[]), None);
        assert_eq!(select_window(Some(Granularity::Day), &[]), None);
    }

    #[test]
    fn saved_granularity_wins_over_the_default_priority() {
        let day = day(0);
        let week = Window::ending_at(end(), Granularity::Week).expect("周窗口");
        let windows = vec![day.clone(), week.clone()];

        // 默认优先级仍然先日窗口。
        assert_eq!(latest_window(&windows), Some(day.clone()));
        // 记住的粒度是周时恢复周窗口。
        assert_eq!(select_window(Some(Granularity::Week), &windows), Some(week));
        // 记住的粒度没有数据时退回默认优先级。
        assert_eq!(
            select_window(Some(Granularity::Month), &windows),
            Some(day.clone())
        );
        assert_eq!(select_window(None, &windows), Some(day));
    }
}
