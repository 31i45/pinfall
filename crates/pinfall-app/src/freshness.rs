//! 数据新鲜度：用最后一次成功写入快照的时刻判断「这份数据有多旧」。
//!
//! 参考时刻优先取 `snapshots.stored_at`（最后一次成功写入快照的时间），缺失时才退回
//! 窗口结束时刻并在界面上明确写成「数据截至」，绝不拿 `generated_at` 冒充采集时间。
//!
//! 阈值按窗口粒度换算：`age ≤ 1.5 × 粒度` 新鲜、`≤ 3 × 粒度` 陈旧、更久过期；
//! 演示数据恒为「演示数据」，不参与陈旧/过期判断。

use chrono::{DateTime, Duration, Utc};
use pinfall_types::Window;

use crate::i18n::{Labels, fill};

/// 新鲜度状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// 距上次成功写入不超过 1.5 个粒度。
    Fresh,
    /// 距上次成功写入超过 1.5 个粒度，但不超过 3 个。
    Stale,
    /// 距上次成功写入超过 3 个粒度。
    Expired,
    /// 演示数据；只标注来源，不标陈旧。
    Demo,
}

/// 参考时刻的来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// 有 `stored_at`：界面写「更新于 X 前」。
    Stored,
    /// 没有 `stored_at`：界面写「数据截至 <窗口结束>」。
    WindowEnd,
}

/// 计算出的新鲜度与依据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreshnessState {
    /// 三态 + 演示。
    pub freshness: Freshness,
    /// 参考时刻来源。
    pub basis: Basis,
    /// 距参考时刻的时长（负值按 0 处理）。
    pub age: Duration,
}

/// 新鲜的上限系数（粒度倍数）。
pub const FRESH_FACTOR: f64 = 1.5;
/// 陈旧的上限系数（粒度倍数），超过即过期。
pub const STALE_FACTOR: f64 = 3.0;

/// 判定新鲜度。
///
/// `stored_at` 是最后一次成功写入该窗口快照的时刻；`demo` 为真时直接返回
/// [`Freshness::Demo`]，因为演示数据没有采集时间可言。
pub fn classify(
    now: DateTime<Utc>,
    window: &Window,
    stored_at: Option<DateTime<Utc>>,
    demo: bool,
) -> FreshnessState {
    let basis = match stored_at {
        Some(_) => Basis::Stored,
        None => Basis::WindowEnd,
    };
    let reference = stored_at.unwrap_or(window.end_utc);
    let age = (now - reference).max(Duration::zero());
    if demo {
        return FreshnessState {
            freshness: Freshness::Demo,
            basis,
            age,
        };
    }
    let span = match window.granularity.nominal_hours() {
        Some(hours) => Duration::hours(hours),
        // 自定义窗口没有标称粒度，用它自己的长度做基准。
        None => window.duration(),
    };
    let span_seconds = span.num_seconds().max(1) as f64;
    let fresh_limit = Duration::seconds((span_seconds * FRESH_FACTOR) as i64);
    let stale_limit = Duration::seconds((span_seconds * STALE_FACTOR) as i64);
    let freshness = if age <= fresh_limit {
        Freshness::Fresh
    } else if age <= stale_limit {
        Freshness::Stale
    } else {
        Freshness::Expired
    };
    FreshnessState {
        freshness,
        basis,
        age,
    }
}

/// 徽标文案。
pub fn badge_text(labels: &Labels, freshness: Freshness) -> &str {
    match freshness {
        Freshness::Fresh => &labels.freshness.fresh,
        Freshness::Stale => &labels.freshness.stale,
        Freshness::Expired => &labels.freshness.expired,
        Freshness::Demo => &labels.freshness.demo,
    }
}

/// 第一行文案：有 `stored_at` 报「更新于 X 前」，否则报「数据截至 <窗口结束>」。
pub fn reference_text(labels: &Labels, window: &Window, state: FreshnessState) -> String {
    match state.basis {
        Basis::Stored => age_text(labels, state.age),
        Basis::WindowEnd => as_of_end_text(labels, window),
    }
}

/// 「更新于 X 前」：不足 1 小时报分钟，不足 48 小时报小时，其余报天。
pub fn age_text(labels: &Labels, age: Duration) -> String {
    let minutes = age.num_minutes().max(0);
    if minutes < 60 {
        return fill(
            &labels.freshness.updated_minutes,
            &[("n", &minutes.to_string())],
        );
    }
    let hours = age.num_hours().max(0);
    if hours < 48 {
        return fill(
            &labels.freshness.updated_hours,
            &[("n", &hours.to_string())],
        );
    }
    fill(
        &labels.freshness.updated_days,
        &[("n", &age.num_days().max(0).to_string())],
    )
}

/// 顶栏与浮窗的兜底口径：数据覆盖到哪个窗口结束时刻。
pub fn as_of_end_text(labels: &Labels, window: &Window) -> String {
    let end = window.end_utc.format("%m-%d %H:%M UTC").to_string();
    fill(&labels.stats.as_of_end, &[("end", &end)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{I18n, Language};
    use chrono::TimeZone;
    use pinfall_types::Granularity;

    fn end() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("时刻合法")
    }

    fn window(granularity: Granularity) -> Window {
        Window::ending_at(end(), granularity).expect("窗口合法")
    }

    #[test]
    fn day_window_has_three_states_at_1_5_and_3_spans() {
        let window = window(Granularity::Day);
        let at = |hours: i64| end() + Duration::hours(hours);

        // 1.5 × 24h = 36h 仍是新鲜（含边界）。
        assert_eq!(
            classify(at(36), &window, Some(end()), false).freshness,
            Freshness::Fresh
        );
        assert_eq!(
            classify(at(36) + Duration::minutes(1), &window, Some(end()), false).freshness,
            Freshness::Stale
        );
        // 3 × 24h = 72h 仍是陈旧（含边界）。
        assert_eq!(
            classify(at(72), &window, Some(end()), false).freshness,
            Freshness::Stale
        );
        assert_eq!(
            classify(at(72) + Duration::minutes(1), &window, Some(end()), false).freshness,
            Freshness::Expired
        );
    }

    #[test]
    fn week_window_scales_the_thresholds() {
        let window = window(Granularity::Week);
        // 1.5 × 168h = 252h。
        assert_eq!(
            classify(end() + Duration::hours(252), &window, Some(end()), false).freshness,
            Freshness::Fresh
        );
        assert_eq!(
            classify(end() + Duration::hours(253), &window, Some(end()), false).freshness,
            Freshness::Stale
        );
    }

    #[test]
    fn stored_at_is_preferred_over_window_end() {
        let window = window(Granularity::Day);
        let stored = end() + Duration::hours(30);
        let state = classify(end() + Duration::hours(31), &window, Some(stored), false);
        assert_eq!(state.basis, Basis::Stored);
        assert_eq!(state.freshness, Freshness::Fresh, "写入时刻更新");
        assert_eq!(state.age, Duration::hours(1));
    }

    #[test]
    fn missing_stored_at_falls_back_to_window_end() {
        let window = window(Granularity::Day);
        let state = classify(end() + Duration::hours(10), &window, None, false);
        assert_eq!(state.basis, Basis::WindowEnd);
        assert_eq!(state.age, Duration::hours(10));
        assert_eq!(state.freshness, Freshness::Fresh);
    }

    #[test]
    fn future_reference_never_yields_negative_age() {
        let window = window(Granularity::Day);
        let state = classify(end(), &window, Some(end() + Duration::hours(5)), false);
        assert_eq!(state.age, Duration::zero());
        assert_eq!(state.freshness, Freshness::Fresh);
    }

    #[test]
    fn demo_data_is_never_stale_or_expired() {
        let window = window(Granularity::Day);
        let state = classify(end() + Duration::days(400), &window, None, true);
        assert_eq!(state.freshness, Freshness::Demo);
        // 演示数据即使很旧也不能被标成陈旧/过期。
        assert_ne!(state.freshness, Freshness::Stale);
        assert_ne!(state.freshness, Freshness::Expired);
    }

    #[test]
    fn age_text_switches_units() {
        let i18n = I18n::embedded(Language::Zh).expect("文案");
        let labels = i18n.labels();
        assert_eq!(age_text(labels, Duration::minutes(3)), "更新于 3 分钟前");
        assert_eq!(age_text(labels, Duration::minutes(59)), "更新于 59 分钟前");
        assert_eq!(age_text(labels, Duration::hours(1)), "更新于 1 小时前");
        assert_eq!(age_text(labels, Duration::hours(47)), "更新于 47 小时前");
        assert_eq!(age_text(labels, Duration::days(3)), "更新于 3 天前");
    }

    #[test]
    fn reference_text_matches_the_basis() {
        let i18n = I18n::embedded(Language::Zh).expect("文案");
        let labels = i18n.labels();
        let window = window(Granularity::Day);

        let stored = classify(end() + Duration::minutes(5), &window, Some(end()), false);
        assert_eq!(reference_text(labels, &window, stored), "更新于 5 分钟前");

        let fallback = classify(end() + Duration::hours(2), &window, None, false);
        let text = reference_text(labels, &window, fallback);
        assert_eq!(text, "数据截至 12-11 00:00 UTC");
        assert!(!text.contains('{'), "模板占位必须全部替换：{text}");
        assert!(!text.contains("覆盖"), "不再把覆盖摘要混进新鲜度：{text}");
    }

    #[test]
    fn badges_are_localized_and_never_empty() {
        for language in [Language::Zh, Language::En] {
            let i18n = I18n::embedded(language).expect("文案");
            let labels = i18n.labels();
            for freshness in [
                Freshness::Fresh,
                Freshness::Stale,
                Freshness::Expired,
                Freshness::Demo,
            ] {
                assert!(!badge_text(labels, freshness).is_empty(), "{language:?}");
            }
        }
        let zh = I18n::embedded(Language::Zh).expect("文案");
        assert_eq!(badge_text(zh.labels(), Freshness::Demo), "演示数据");
        assert_eq!(badge_text(zh.labels(), Freshness::Expired), "过期");
    }
}
