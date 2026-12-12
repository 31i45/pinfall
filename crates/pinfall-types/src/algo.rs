//! 算法版本留痕：每份 HeatField 必须能追溯到产生它的三层算法版本。

use std::fmt;

use crate::error::{Error, Result};

/// 热度引擎版本。
pub const HEAT_VERSION: &str = "0.3.0";
/// 地理锚定版本。
pub const GEO_VERSION: &str = "0.2.0";
/// 关键词抽取版本。
pub const KEYWORD_VERSION: &str = "0.2.0";

/// 三层算法版本组合。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AlgoVersion {
    /// 热度引擎版本。
    pub heat: String,
    /// 地理锚定版本。
    pub geo: String,
    /// 关键词抽取版本。
    pub keywords: String,
}

impl AlgoVersion {
    /// 当前代码对应的版本组合。
    pub fn current() -> Self {
        Self {
            heat: HEAT_VERSION.to_owned(),
            geo: GEO_VERSION.to_owned(),
            keywords: KEYWORD_VERSION.to_owned(),
        }
    }

    /// 解析 `heat-<v>+geo-<v>+kw-<v>` 形式。
    pub fn parse(raw: &str) -> Result<Self> {
        let invalid = || Error::InvalidConfig(format!("算法版本格式非法：{raw:?}"));
        let mut parts = raw.split('+');
        let heat = parse_part(parts.next(), "heat").ok_or_else(invalid)?;
        let geo = parse_part(parts.next(), "geo").ok_or_else(invalid)?;
        let keywords = parse_part(parts.next(), "kw").ok_or_else(invalid)?;
        if parts.next().is_some() {
            return Err(invalid());
        }
        Ok(Self {
            heat,
            geo,
            keywords,
        })
    }
}

fn parse_part(part: Option<&str>, expected: &str) -> Option<String> {
    let (prefix, value) = part?.split_once('-')?;
    if prefix != expected || value.is_empty() {
        return None;
    }
    Some(value.to_owned())
}

impl fmt::Display for AlgoVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "heat-{}+geo-{}+kw-{}",
            self.heat, self.geo, self.keywords
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_roundtrips_through_text() {
        let version = AlgoVersion::current();
        let text = version.to_string();
        assert_eq!(text, "heat-0.3.0+geo-0.2.0+kw-0.2.0");
        assert_eq!(AlgoVersion::parse(&text).expect("可解析"), version);
    }

    #[test]
    fn rejects_malformed_text() {
        assert!(AlgoVersion::parse("heat-0.2.0+geo-0.2.0").is_err());
        assert!(AlgoVersion::parse("heat-0.3.0+geo-0.2.0+kw-0.2.0+extra-1").is_err());
        assert!(AlgoVersion::parse("heat-0.2.0+kw-0.2.0+geo-0.2.0").is_err());
        assert!(AlgoVersion::parse("heat-+geo-0.2.0+kw-0.2.0").is_err());
    }
}
