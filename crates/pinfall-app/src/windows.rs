//! 时间窗口导航与回放状态。
//!
//! 纯状态机，不碰 IO；所有窗口来自 [`pinfall_types::HeatFieldSource`]，切换粒度时
//! 尽量保持「窗口结束时刻」不变，避免时间轴跳跃。

use std::time::{Duration, Instant};

use pinfall_types::{Granularity, Window};

/// 回放时每步停留时长。
pub const PLAYBACK_PERIOD: Duration = Duration::from_secs(4);

/// 某一粒度下的窗口集合与当前位置。
#[derive(Debug, Clone)]
pub struct WindowSet {
    all: Vec<Window>,
    granularity: Granularity,
    active: Vec<Window>,
    index: usize,
}

impl WindowSet {
    /// 由全部可用窗口构造；优先日粒度，无日窗口时依次回退到周、月、自定义，并选中最新窗口。
    pub fn new(mut all: Vec<Window>) -> Self {
        all.sort_by(|a, b| {
            a.start_utc
                .cmp(&b.start_utc)
                .then_with(|| a.end_utc.cmp(&b.end_utc))
        });
        all.dedup();
        let granularity = [
            Granularity::Day,
            Granularity::Week,
            Granularity::Month,
            Granularity::Custom,
        ]
        .into_iter()
        .find(|granularity| all.iter().any(|window| window.granularity == *granularity))
        .unwrap_or(Granularity::Day);
        let active = filter(&all, granularity);
        let index = active.len().saturating_sub(1);
        Self {
            all,
            granularity,
            active,
            index,
        }
    }

    /// 当前粒度。
    pub fn granularity(&self) -> Granularity {
        self.granularity
    }

    /// 当前窗口。
    pub fn current(&self) -> Option<&Window> {
        self.active.get(self.index)
    }

    /// 指定粒度是否有可用窗口。
    pub fn has_windows(&self, granularity: Granularity) -> bool {
        self.all
            .iter()
            .any(|window| window.granularity == granularity)
    }

    /// 当前粒度是否至少有两个窗口，可以开始回放。
    pub fn can_play(&self) -> bool {
        self.active.len() >= 2
    }

    /// 切换粒度，尽量保持相同的结束时刻；无窗口或无需切换时返回 `false`。
    pub fn set_granularity(&mut self, granularity: Granularity) -> bool {
        if self.granularity == granularity {
            return false;
        }
        let anchor_end = self.current().map(|window| window.end_utc);
        let active = filter(&self.all, granularity);
        if active.is_empty() {
            return false;
        }
        self.granularity = granularity;
        self.active = active;
        self.index = anchor_end
            .and_then(|end| self.active.iter().position(|window| window.end_utc == end))
            .unwrap_or_else(|| self.active.len().saturating_sub(1));
        true
    }

    /// 步进窗口；越界时环绕。返回窗口是否发生变化。
    pub fn step(&mut self, delta: isize) -> bool {
        let len = self.active.len();
        if len == 0 {
            return false;
        }
        let len_i = len as isize;
        let next = (self.index as isize + delta).rem_euclid(len_i) as usize;
        let changed = next != self.index;
        self.index = next;
        changed
    }

    /// 日窗口列表（供检查器历史曲线使用）。
    pub fn day_windows(&self) -> Vec<Window> {
        filter(&self.all, Granularity::Day)
    }

    /// 当前粒度下的窗口列表（时间升序）。
    pub fn active_windows(&self) -> &[Window] {
        &self.active
    }
}

fn filter(all: &[Window], granularity: Granularity) -> Vec<Window> {
    all.iter()
        .filter(|window| window.granularity == granularity)
        .cloned()
        .collect()
}

/// 回放状态：只在播放时安排下一次重绘。
#[derive(Debug, Clone)]
pub struct Playback {
    playing: bool,
    next_at: Option<Instant>,
}

impl Playback {
    /// 新建暂停状态。
    pub fn new() -> Self {
        Self {
            playing: false,
            next_at: None,
        }
    }

    /// 是否正在回放。
    pub fn playing(&self) -> bool {
        self.playing
    }

    /// 切换播放/暂停；窗口不足时不能开始播放，但始终可以暂停。返回新的状态。
    pub fn toggle(&mut self, now: Instant, can_play: bool) -> bool {
        if !self.playing && !can_play {
            return false;
        }
        self.playing = !self.playing;
        self.next_at = self.playing.then_some(now + PLAYBACK_PERIOD);
        self.playing
    }

    /// 暂停并清除待执行步进；读取失败时防止每个周期重复撞同一坏窗口。
    pub fn pause(&mut self) {
        self.playing = false;
        self.next_at = None;
    }

    /// 重新对齐下一次步进时刻（手动步进后调用）。
    pub fn rearm(&mut self, now: Instant) {
        if self.playing {
            self.next_at = Some(now + PLAYBACK_PERIOD);
        }
    }

    /// 若到达步进时刻，返回 `true` 并安排下一次。
    pub fn tick(&mut self, now: Instant) -> bool {
        if !self.playing {
            return false;
        }
        match self.next_at {
            Some(next) if now >= next => {
                self.next_at = Some(now + PLAYBACK_PERIOD);
                true
            }
            Some(_) => false,
            None => {
                self.next_at = Some(now + PLAYBACK_PERIOD);
                false
            }
        }
    }

    /// 距离下一次步进的剩余时间，用于按需安排重绘。
    pub fn time_until_next(&self, now: Instant) -> Option<Duration> {
        self.next_at.map(|next| next.saturating_duration_since(now))
    }
}

impl Default for Playback {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration as ChronoDuration, TimeZone, Utc};

    fn windows() -> Vec<Window> {
        let end = Utc
            .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("时刻合法");
        let mut list = Vec::new();
        for day in 0..3 {
            list.push(
                Window::ending_at(end - ChronoDuration::days(day), Granularity::Day)
                    .expect("日窗口"),
            );
        }
        for week in 0..2 {
            list.push(
                Window::ending_at(end - ChronoDuration::weeks(week), Granularity::Week)
                    .expect("周窗口"),
            );
        }
        list
    }

    #[test]
    fn defaults_to_first_available_granularity_when_days_are_absent() {
        let only_weeks: Vec<Window> = windows()
            .into_iter()
            .filter(|window| window.granularity == Granularity::Week)
            .collect();
        let latest = only_weeks
            .iter()
            .max_by_key(|window| window.end_utc)
            .cloned()
            .expect("周窗口");
        let set = WindowSet::new(only_weeks);
        assert_eq!(set.granularity(), Granularity::Week);
        assert_eq!(set.current(), Some(&latest));
        assert!(set.can_play());

        let only_month = Window::ending_at(latest.end_utc, Granularity::Month).expect("月窗口");
        let set = WindowSet::new(vec![only_month.clone()]);
        assert_eq!(set.granularity(), Granularity::Month);
        assert_eq!(set.current(), Some(&only_month));
    }

    #[test]
    fn defaults_to_latest_day_window() {
        let set = WindowSet::new(windows());
        assert_eq!(set.granularity(), Granularity::Day);
        let latest = windows()
            .into_iter()
            .filter(|window| window.granularity == Granularity::Day)
            .max_by_key(|window| window.end_utc)
            .expect("至少一个日窗口");
        assert_eq!(set.current().expect("当前窗口").end_utc, latest.end_utc);
    }

    #[test]
    fn granularity_switch_preserves_end_when_possible() {
        let mut set = WindowSet::new(windows());
        let end = set.current().expect("当前窗口").end_utc;
        assert!(set.set_granularity(Granularity::Week));
        assert_eq!(set.current().expect("周窗口").end_utc, end);
        assert!(set.set_granularity(Granularity::Day));
        assert_eq!(set.current().expect("日窗口").end_utc, end);
    }

    #[test]
    fn empty_granularity_switch_preserves_current_window() {
        let mut set = WindowSet::new(windows());
        let current = set.current().expect("当前窗口").clone();
        assert!(!set.has_windows(Granularity::Month));
        assert!(!set.set_granularity(Granularity::Month));
        assert_eq!(set.granularity(), Granularity::Day);
        assert_eq!(set.current(), Some(&current));
    }

    #[test]
    fn stepping_wraps() {
        let mut set = WindowSet::new(windows());
        let latest = set.current().expect("当前窗口").end_utc;
        assert!(set.step(1));
        let earliest = windows()
            .into_iter()
            .filter(|window| window.granularity == Granularity::Day)
            .min_by_key(|window| window.end_utc)
            .expect("至少一个日窗口")
            .end_utc;
        assert_eq!(set.current().expect("最早窗口").end_utc, earliest);
        assert!(set.step(-1));
        assert_eq!(set.current().expect("回到最新").end_utc, latest);
    }

    #[test]
    fn empty_and_singleton_sets_cannot_start_playback() {
        let empty = WindowSet::new(Vec::new());
        let singleton = WindowSet::new(vec![
            windows()
                .into_iter()
                .find(|window| window.granularity == Granularity::Day)
                .expect("日窗口"),
        ]);
        assert!(!empty.can_play());
        assert!(!singleton.can_play());

        let start = Instant::now();
        for set in [&empty, &singleton] {
            let mut playback = Playback::new();
            assert!(!playback.toggle(start, set.can_play()));
            assert!(!playback.playing());
            assert!(playback.time_until_next(start).is_none());
        }
    }

    #[test]
    fn playback_ticks_periodically() {
        let mut playback = Playback::new();
        let start = Instant::now();
        assert!(!playback.tick(start));
        assert!(playback.toggle(start, true));
        assert!(!playback.tick(start + Duration::from_secs(1)));
        assert!(playback.tick(start + PLAYBACK_PERIOD));
        assert!(playback.time_until_next(start).is_some());
        assert!(!playback.toggle(start, false));
        assert!(playback.time_until_next(start).is_none());
    }
}
