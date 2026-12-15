//! 时间窗口：内部一律 UTC，左闭右开；本地时区只在 UI 层出现。

use chrono::{DateTime, Datelike, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// 窗口粒度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Granularity {
    /// 日。
    Day,
    /// 周。
    Week,
    /// 月（统一按 4 周固定长度，保证窗口等长可比较）。
    Month,
    /// 自定义窗口，必须显式给出起止时间。
    Custom,
}

impl Granularity {
    /// 标称小时数；`Custom` 无固定长度。
    pub const fn nominal_hours(self) -> Option<i64> {
        match self {
            Self::Day => Some(24),
            Self::Week => Some(24 * 7),
            Self::Month => Some(24 * 28),
            Self::Custom => None,
        }
    }

    /// 稳定的字符串键，用于配置、快照与文件名。
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Custom => "custom",
        }
    }

    /// 把时刻向下对齐到该粒度的窗口边界（UTC）。
    ///
    /// `Day` 对齐到 UTC 零点，`Week` 对齐到周一零点，`Month` 对齐到 1970-01-01
    /// 起的 28 天等长块；`Custom` 没有固定边界，返回 `None`。
    pub fn floor(self, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let seconds: i64 = match self {
            Self::Day => 24 * 60 * 60,
            Self::Week => 7 * 24 * 60 * 60,
            Self::Month => 28 * 24 * 60 * 60,
            Self::Custom => return None,
        };
        let aligned = match self {
            Self::Day => at.timestamp().div_euclid(seconds) * seconds,
            Self::Week => {
                let midnight = at.timestamp().div_euclid(24 * 60 * 60) * 24 * 60 * 60;
                let weekday = at.date_naive().weekday().num_days_from_monday() as i64;
                midnight - weekday * 24 * 60 * 60
            }
            Self::Month => at.timestamp().div_euclid(seconds) * seconds,
            Self::Custom => unreachable!("Custom 已在上面返回 None"),
        };
        DateTime::from_timestamp(aligned, 0)
    }
}

/// 时间窗口：`[start_utc, end_utc)`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// 起始时刻（含）。
    pub start_utc: DateTime<Utc>,
    /// 结束时刻（不含）。
    pub end_utc: DateTime<Utc>,
    /// 窗口粒度。
    pub granularity: Granularity,
}

impl Window {
    /// 校验并构造。
    pub fn new(
        start_utc: DateTime<Utc>,
        end_utc: DateTime<Utc>,
        granularity: Granularity,
    ) -> Result<Self> {
        if start_utc >= end_utc {
            return Err(Error::InvalidWindow {
                start: start_utc,
                end: end_utc,
            });
        }
        Ok(Self {
            start_utc,
            end_utc,
            granularity,
        })
    }

    /// 窗口长度。
    pub fn duration(&self) -> Duration {
        self.end_utc - self.start_utc
    }

    /// 是否落在窗口内（左闭右开）。
    pub fn contains(&self, at: DateTime<Utc>) -> bool {
        at >= self.start_utc && at < self.end_utc
    }

    /// 紧邻的上一个等长窗口，用于基线对比。
    pub fn previous(&self) -> Self {
        let span = self.duration();
        Self {
            start_utc: self.start_utc - span,
            end_utc: self.start_utc,
            granularity: self.granularity,
        }
    }

    /// 以 `end_utc` 为右边界、按粒度回推起始时刻。
    pub fn ending_at(end_utc: DateTime<Utc>, granularity: Granularity) -> Result<Self> {
        let hours = granularity.nominal_hours().ok_or_else(|| {
            Error::InvalidConfig("Custom 粒度必须显式给出 start/end，不能由结束时刻回推".to_owned())
        })?;
        Self::new(end_utc - Duration::hours(hours), end_utc, granularity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(hour: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻合法")
            + Duration::hours(hour)
    }

    #[test]
    fn rejects_empty_or_inverted_window() {
        assert!(Window::new(at(0), at(0), Granularity::Day).is_err());
        assert!(Window::new(at(1), at(0), Granularity::Day).is_err());
        assert!(Window::new(at(0), at(24), Granularity::Day).is_ok());
    }

    #[test]
    fn previous_window_is_adjacent_and_equal_length() {
        let window = Window::ending_at(at(24), Granularity::Day).expect("合法窗口");
        let previous = window.previous();
        assert_eq!(previous.end_utc, window.start_utc);
        assert_eq!(previous.duration(), window.duration());
        assert_eq!(previous.granularity, Granularity::Day);
    }

    #[test]
    fn contains_is_half_open() {
        let window = Window::ending_at(at(24), Granularity::Week).expect("合法窗口");
        assert!(window.contains(window.start_utc));
        assert!(!window.contains(window.end_utc));
        assert!(!window.contains(window.start_utc - Duration::seconds(1)));
    }

    #[test]
    fn custom_granularity_requires_explicit_bounds() {
        assert!(Window::ending_at(at(24), Granularity::Custom).is_err());
    }

    #[test]
    fn floor_aligns_to_closed_window_boundaries() {
        let at = |y, m, d, h, min| {
            Utc.with_ymd_and_hms(y, m, d, h, min, 0)
                .single()
                .expect("固定时刻合法")
        };
        assert_eq!(
            Granularity::Day.floor(at(2026, 12, 11, 13, 45)),
            Some(at(2026, 12, 11, 0, 0))
        );
        // 2026-12-11 是周五，周窗口对齐到周一 12-07。
        assert_eq!(
            Granularity::Week.floor(at(2026, 12, 11, 13, 45)),
            Some(at(2026, 12, 7, 0, 0))
        );
        assert_eq!(
            Granularity::Month.floor(at(2026, 12, 11, 0, 0)),
            Some(DateTime::from_timestamp(1_795_046_400, 0).expect("合法")) // 2026-11-19T00:00:00Z
        );
        assert_eq!(Granularity::Custom.floor(at(2026, 12, 11, 0, 0)), None);
        assert_eq!(
            Granularity::Day.floor(at(2026, 12, 11, 0, 0)),
            Some(at(2026, 12, 11, 0, 0))
        );
    }
}
