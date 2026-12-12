//! 窗口参数解析：`day:YYYY-MM-DD`、`week:...`、`month:...` 或 `START..END`（RFC3339）。

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use pinfall_types::{Granularity, Window};

/// 窗口解析错误。
#[derive(Debug, thiserror::Error)]
pub enum WindowParseError {
    #[error(
        "窗口格式非法：{0}（支持 day:YYYY-MM-DD、week:YYYY-MM-DD、month:YYYY-MM-DD 或 START..END RFC3339）"
    )]
    Format(String),

    #[error("时间解析错误：{0}")]
    Time(#[from] chrono::ParseError),

    #[error("窗口无效：{0}")]
    Invalid(#[from] pinfall_types::Error),
}

/// 解析一个窗口表达式。
pub fn parse_window(raw: &str) -> Result<Window, WindowParseError> {
    let raw = raw.trim();
    if let Some((start, end)) = raw.split_once("..") {
        let start = DateTime::parse_from_rfc3339(start.trim())?.with_timezone(&Utc);
        let end = DateTime::parse_from_rfc3339(end.trim())?.with_timezone(&Utc);
        return Ok(Window::new(start, end, Granularity::Custom)?);
    }

    let (kind, date) = raw
        .split_once(':')
        .ok_or_else(|| WindowParseError::Format(raw.to_owned()))?;
    let granularity =
        granularity_named(kind).ok_or_else(|| WindowParseError::Format(raw.to_owned()))?;
    let date = NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d")?;
    let end = Utc.from_utc_datetime(
        &date
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| WindowParseError::Format(raw.to_owned()))?,
    );
    Ok(Window::ending_at(end, granularity)?)
}

/// `day|week|month` → 粒度。
pub fn granularity_named(raw: &str) -> Option<Granularity> {
    match raw {
        "day" => Some(Granularity::Day),
        "week" => Some(Granularity::Week),
        "month" => Some(Granularity::Month),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_day_window() {
        let window = parse_window("day:2026-12-11").expect("合法窗口");
        assert_eq!(window.granularity, Granularity::Day);
        assert_eq!(window.start_utc.to_rfc3339(), "2026-12-10T00:00:00+00:00");
        assert_eq!(window.end_utc.to_rfc3339(), "2026-12-11T00:00:00+00:00");
    }

    #[test]
    fn parses_explicit_range() {
        let window = parse_window("2026-12-10T00:00:00Z..2026-12-11T00:00:00Z").expect("合法窗口");
        assert_eq!(window.granularity, Granularity::Custom);
        assert_eq!(window.duration().num_hours(), 24);
    }

    #[test]
    fn parses_week_and_month_windows() {
        let week = parse_window("week:2026-12-11").expect("合法周窗口");
        assert_eq!(week.granularity, Granularity::Week);
        assert_eq!(week.duration().num_hours(), 168);

        let month = parse_window("month:2026-12-11").expect("合法月窗口");
        assert_eq!(month.granularity, Granularity::Month);
        assert_eq!(month.duration().num_hours(), 672);
    }

    #[test]
    fn rejects_malformed_input() {
        assert!(parse_window("day").is_err());
        assert!(parse_window("year:2026-12-11").is_err());
        assert!(parse_window("2026-12-11").is_err());
        assert!(parse_window("day:2026-13-11").is_err());
    }
}
