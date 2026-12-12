//! 稳定标识：文档、数据源、国家与城市。
//!
//! 所有标识都必须在跨进程、跨版本时保持稳定，并参与确定性排序。

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::error::{Error, Result};

/// 文档稳定标识：`SHA256(规范化 URL)` 的前 16 字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DocId([u8; 16]);

impl DocId {
    /// 标识字节数。
    pub const LEN: usize = 16;

    /// 由已规范化的 URL 计算标识。URL 规范化由采集层负责，此处只做哈希。
    pub fn from_url(canonical_url: &str) -> Self {
        use sha2::{Digest, Sha256};

        let digest = Sha256::digest(canonical_url.as_bytes());
        let mut bytes = [0u8; Self::LEN];
        bytes.copy_from_slice(&digest[..Self::LEN]);
        Self(bytes)
    }

    /// 由原始字节构造。
    pub fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    /// 以小写十六进制表示。
    pub fn to_hex(self) -> String {
        use fmt::Write as _;

        let mut out = String::with_capacity(Self::LEN * 2);
        for byte in self.0 {
            write!(out, "{byte:02x}").expect("向 String 写入不会失败");
        }
        out
    }
}

impl fmt::Display for DocId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl FromStr for DocId {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        let invalid = || Error::InvalidId {
            kind: "DocId",
            value: raw.to_owned(),
        };
        if raw.len() != Self::LEN * 2 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let mut bytes = [0u8; Self::LEN];
        let text_bytes = raw.as_bytes();
        for (slot, byte) in bytes.iter_mut().enumerate() {
            let start = slot * 2;
            let text = std::str::from_utf8(&text_bytes[start..start + 2]).map_err(|_| invalid())?;
            *byte = u8::from_str_radix(text, 16).map_err(|_| invalid())?;
        }
        Ok(Self(bytes))
    }
}

impl Serialize for DocId {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for DocId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(de::Error::custom)
    }
}

/// 数据源标识：小写 slug，允许 `[a-z0-9._-]`，长度 1..=64。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SourceId(String);

impl SourceId {
    /// 允许的最大长度。
    pub const MAX_LEN: usize = 64;

    /// 校验并构造。
    pub fn new(raw: &str) -> Result<Self> {
        let allowed = raw.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        });
        if raw.is_empty() || raw.len() > Self::MAX_LEN || !allowed {
            return Err(Error::InvalidId {
                kind: "SourceId",
                value: raw.to_owned(),
            });
        }
        Ok(Self(raw.to_owned()))
    }

    /// 原始字符串。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for SourceId {
    type Error = Error;

    fn try_from(raw: String) -> Result<Self> {
        Self::new(&raw)
    }
}

impl From<SourceId> for String {
    fn from(value: SourceId) -> Self {
        value.0
    }
}

/// ISO 3166-1 alpha-2 国家码（大写 ASCII）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CountryCode([u8; 2]);

impl CountryCode {
    /// 校验并构造。
    pub fn new(raw: &str) -> Result<Self> {
        let bytes = raw.as_bytes();
        if bytes.len() != 2 || !bytes.iter().all(u8::is_ascii_uppercase) {
            return Err(Error::InvalidId {
                kind: "CountryCode",
                value: raw.to_owned(),
            });
        }
        Ok(Self([bytes[0], bytes[1]]))
    }

    /// 两个字母的国家码。
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("国家码已校验为 ASCII")
    }
}

impl TryFrom<String> for CountryCode {
    type Error = Error;

    fn try_from(raw: String) -> Result<Self> {
        Self::new(&raw)
    }
}

impl From<CountryCode> for String {
    fn from(value: CountryCode) -> Self {
        value.as_str().to_owned()
    }
}

/// GeoNames 城市主键（必须为正整数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "i64", into = "i64")]
pub struct CityId(i64);

impl CityId {
    /// 校验并构造。
    pub fn new(raw: i64) -> Result<Self> {
        if raw <= 0 {
            return Err(Error::InvalidId {
                kind: "CityId",
                value: raw.to_string(),
            });
        }
        Ok(Self(raw))
    }

    /// 原始 GeoNames 编号。
    pub fn get(self) -> i64 {
        self.0
    }
}

impl TryFrom<i64> for CityId {
    type Error = Error;

    fn try_from(raw: i64) -> Result<Self> {
        Self::new(raw)
    }
}

impl From<CityId> for i64 {
    fn from(value: CityId) -> Self {
        value.0
    }
}

/// 地点标识：国家或城市二选一，城市必须来自地名库。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum PlaceId {
    /// 国家级地点（ISO 3166-1 alpha-2）。
    Country(CountryCode),
    /// 城市级地点（GeoNames 编号）。
    City(CityId),
}

impl PlaceId {
    /// 是否为国家层级。
    pub fn is_country(&self) -> bool {
        matches!(self, Self::Country(_))
    }

    /// 国家层级的地点返回国家码，城市返回 `None`（城市归属由地理层给出）。
    pub fn as_country(&self) -> Option<CountryCode> {
        match self {
            Self::Country(code) => Some(*code),
            Self::City(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_id_is_deterministic_hex() {
        let first = DocId::from_url("https://example.com/a?b=1");
        let second = DocId::from_url("https://example.com/a?b=1");
        assert_eq!(first, second);
        assert_eq!(first.to_hex().len(), 32);
        assert_eq!(first.to_string().parse::<DocId>().expect("hex 往返"), first);

        let other = DocId::from_url("https://example.com/a?b=2");
        assert_ne!(first, other);
    }

    #[test]
    fn doc_id_rejects_bad_hex() {
        assert!("xyz".parse::<DocId>().is_err());
        assert!("gg".repeat(16).parse::<DocId>().is_err());
    }

    #[test]
    fn source_id_is_slug() {
        assert!(SourceId::new("bbc.world").is_ok());
        assert!(SourceId::new("BBC").is_err());
        assert!(SourceId::new("").is_err());
        assert!(SourceId::new(&"a".repeat(65)).is_err());
    }

    #[test]
    fn country_code_is_alpha2() {
        assert_eq!(CountryCode::new("JP").expect("合法").as_str(), "JP");
        assert!(CountryCode::new("jp").is_err());
        assert!(CountryCode::new("JPN").is_err());
    }

    #[test]
    fn city_id_must_be_positive() {
        assert!(CityId::new(1850147).is_ok());
        assert!(CityId::new(0).is_err());
        assert!(CityId::new(-1).is_err());
    }

    #[test]
    fn place_id_roundtrip() {
        let place = PlaceId::City(CityId::new(1850147).expect("合法"));
        let json = serde_json::to_string(&place).expect("序列化");
        assert_eq!(json, r#"{"kind":"city","id":1850147}"#);
        let back: PlaceId = serde_json::from_str(&json).expect("反序列化");
        assert_eq!(back, place);
        assert!(back.as_country().is_none());
    }
}
