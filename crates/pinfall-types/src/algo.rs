//! 算法版本留痕：每份 HeatField 必须能追溯到产生它的四层算法版本。

use std::fmt;

use crate::error::{Error, Result};

/// 热度引擎版本。
pub const HEAT_VERSION: &str = "0.4.0";
/// 地理锚定版本。
pub const GEO_VERSION: &str = "0.2.0";
/// 关键词抽取版本。
pub const KEYWORD_VERSION: &str = "0.2.0";
/// 采集与规范化（含发布者身份与时间质量）版本。
pub const SOURCE_VERSION: &str = "0.1.0";

/// 四层算法版本组合。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AlgoVersion {
    /// 热度引擎版本。
    pub heat: String,
    /// 地理锚定版本。
    pub geo: String,
    /// 关键词抽取版本。
    pub keywords: String,
    /// 采集与规范化版本。
    pub source: String,
}

impl AlgoVersion {
    /// 当前代码对应的版本组合。
    pub fn current() -> Self {
        Self {
            heat: HEAT_VERSION.to_owned(),
            geo: GEO_VERSION.to_owned(),
            keywords: KEYWORD_VERSION.to_owned(),
            source: SOURCE_VERSION.to_owned(),
        }
    }

    /// 解析 `heat-<v>+geo-<v>+kw-<v>+src-<v>` 形式；只接受四段。
    pub fn parse(raw: &str) -> Result<Self> {
        let invalid = || Error::InvalidConfig(format!("算法版本格式非法：{raw:?}"));
        let mut parts = raw.split('+');
        let heat = parse_part(parts.next(), "heat").ok_or_else(invalid)?;
        let geo = parse_part(parts.next(), "geo").ok_or_else(invalid)?;
        let keywords = parse_part(parts.next(), "kw").ok_or_else(invalid)?;
        let source = parse_part(parts.next(), "src").ok_or_else(invalid)?;
        if parts.next().is_some() {
            return Err(invalid());
        }
        Ok(Self {
            heat,
            geo,
            keywords,
            source,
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
            "heat-{}+geo-{}+kw-{}+src-{}",
            self.heat, self.geo, self.keywords, self.source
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
        assert_eq!(text, "heat-0.4.0+geo-0.2.0+kw-0.2.0+src-0.1.0");
        assert_eq!(AlgoVersion::parse(&text).expect("可解析"), version);
    }

    #[test]
    fn rejects_malformed_text() {
        // 旧三段版本必须显式拒绝：v2 快照不能再被当作当前版本。
        assert!(AlgoVersion::parse("heat-0.3.0+geo-0.2.0+kw-0.2.0").is_err());
        assert!(AlgoVersion::parse("heat-0.2.0+geo-0.2.0").is_err());
        assert!(
            AlgoVersion::parse("heat-0.4.0+geo-0.2.0+kw-0.2.0+src-0.1.0+extra-1").is_err()
        );
        assert!(AlgoVersion::parse("heat-0.4.0+kw-0.2.0+geo-0.2.0+src-0.1.0").is_err());
        assert!(AlgoVersion::parse("heat-+geo-0.2.0+kw-0.2.0+src-0.1.0").is_err());
        assert!(AlgoVersion::parse("heat-0.4.0+geo-0.2.0+kw-0.2.0+source-0.1.0").is_err());
    }
}
