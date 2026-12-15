//! 稳定标识：文档、数据源、国家与城市。
//!
//! 所有标识都必须在跨进程、跨版本时保持稳定，并参与确定性排序。

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use unicode_normalization::UnicodeNormalization;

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

/// 发布者稳定标识：小写域名（IDN 走 punycode），去掉 `www.` 前缀。
///
/// 与 [`SourceId`] 分工明确：`SourceId` 是采集通道（`bbc.rss`、`gdelt.gkg`），
/// `PublisherId` 是内容发布者（`bbc.com`）。同一通道可以发布多个域名的内容，
/// 跨通道转载同一发布者的同题报道也应合并。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PublisherId(String);

impl PublisherId {
    /// 域名最大长度（DNS 文本形式上限）。
    pub const MAX_LEN: usize = 253;

    /// 校验并构造；IDN 自动转 punycode，统一小写并去掉 `www.`。
    pub fn new(raw: &str) -> Result<Self> {
        let invalid = || Error::InvalidId {
            kind: "PublisherId",
            value: raw.to_owned(),
        };
        let trimmed = raw
            .trim()
            .trim_end_matches('.')
            .replace(['\u{3002}', '\u{ff0e}', '\u{ff61}'], ".");
        if trimmed.is_empty()
            || trimmed
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
            || trimmed.contains(['/', '?', '#', '@', '\\', ':'])
            || !trimmed.contains('.')
        {
            return Err(invalid());
        }

        let mut host = String::with_capacity(trimmed.len());
        for label in trimmed.split('.') {
            if label.is_empty() {
                return Err(invalid());
            }
            let lowered: String = label.nfc().flat_map(char::to_lowercase).collect::<String>();
            let ascii = if lowered.is_ascii() {
                lowered
            } else {
                format!(
                    "xn--{}",
                    punycode_encode(&lowered).ok_or_else(|| Error::InvalidId {
                        kind: "PublisherId",
                        value: raw.to_owned(),
                    })?
                )
            };
            if ascii.len() > 63
                || ascii.starts_with('-')
                || ascii.ends_with('-')
                || !ascii
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            {
                return Err(invalid());
            }
            if !host.is_empty() {
                host.push('.');
            }
            host.push_str(&ascii);
        }
        let host = host.strip_prefix("www.").unwrap_or(&host);
        // 纯数字标签是 IPv4 字面量，不是发布者域名。
        if host.is_empty()
            || host.len() > Self::MAX_LEN
            || !host.is_ascii()
            || host
                .split('.')
                .all(|label| label.bytes().all(|byte| byte.is_ascii_digit()))
        {
            return Err(invalid());
        }
        Ok(Self(host.to_owned()))
    }

    /// 从 URL 文本取宿主域名；解析失败、带端口或非域名返回 `None`。
    pub fn from_url_str(url: &str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        let authority = rest
            .split(['/', '?', '#'])
            .next()
            .filter(|authority| !authority.is_empty())?;
        let host = authority.rsplit('@').next()?;
        if host.starts_with('[') {
            // 发布者必须是域名，不接受 IPv6 字面量。
            return None;
        }
        let host = match host.split_once(':') {
            Some((host, port)) => {
                if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                host
            }
            None => host,
        };
        Self::new(host).ok()
    }

    /// 原始域名。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PublisherId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for PublisherId {
    type Error = Error;

    fn try_from(raw: String) -> Result<Self> {
        Self::new(&raw)
    }
}

impl From<PublisherId> for String {
    fn from(value: PublisherId) -> Self {
        value.0
    }
}

/// RFC 3492 Punycode 编码（输出不带 `xn--` 前缀）。
fn punycode_encode(input: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const INITIAL_BIAS: u32 = 72;
    const INITIAL_N: u32 = 128;

    let code_points: Vec<u32> = input.chars().map(u32::from).collect();
    let mut output = String::new();
    for code_point in code_points.iter().filter(|code_point| **code_point < 128) {
        output.push(char::from_u32(*code_point)?);
    }
    let basic = output.len() as u32;
    let mut handled = basic;
    if basic > 0 {
        output.push('-');
    }

    let mut n = INITIAL_N;
    let mut delta: u32 = 0;
    let mut bias = INITIAL_BIAS;
    while (handled as usize) < code_points.len() {
        let next = *code_points
            .iter()
            .filter(|code_point| **code_point >= n)
            .min()?;
        delta = delta.checked_add((next - n).checked_mul(handled + 1)?)?;
        n = next;
        for &code_point in &code_points {
            if code_point < n {
                delta = delta.checked_add(1)?;
            }
            if code_point == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias {
                        TMIN
                    } else if k >= bias + TMAX {
                        TMAX
                    } else {
                        k - bias
                    };
                    if q < t {
                        break;
                    }
                    output.push(encode_digit(t + (q - t) % (BASE - t))?);
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                output.push(encode_digit(q)?);
                bias = adapt_bias(delta, handled + 1, handled == basic);
                delta = 0;
                handled += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(output)
}

fn adapt_bias(mut delta: u32, points: u32, first: bool) -> u32 {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;

    delta = if first { delta / DAMP } else { delta / 2 };
    delta += delta / points;
    let mut k = 0;
    while delta > ((BASE - TMIN) * TMAX) / 2 {
        delta /= BASE - TMIN;
        k += BASE;
    }
    k + (BASE - TMIN + 1) * delta / (delta + SKEW)
}

fn encode_digit(digit: u32) -> Option<char> {
    match digit {
        0..=25 => char::from_u32(u32::from(b'a') + digit),
        26..=35 => char::from_u32(u32::from(b'0') + digit - 26),
        _ => None,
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

    #[test]
    fn publisher_id_is_lowercase_ascii_domain() {
        let publisher = PublisherId::new("WWW.News.Example.COM.").expect("合法");
        assert_eq!(publisher.as_str(), "news.example.com");
        assert_eq!(
            PublisherId::new("例子.测试").expect("IDN 合法").as_str(),
            "xn--fsqu00a.xn--0zwm56d"
        );
        assert_eq!(
            PublisherId::from_url_str("https://www.example.com:8443/a")
                .expect("URL 合法")
                .as_str(),
            "example.com"
        );
        assert_eq!(
            serde_json::to_string(&publisher).expect("序列化"),
            r#""news.example.com""#
        );
    }

    #[test]
    fn publisher_id_rejects_non_domains() {
        for raw in [
            "",
            "example",
            "http://example.com/a",
            "user@example.com",
            "example.com:8080",
            "exa mple.com",
            &"a".repeat(254),
        ] {
            assert!(PublisherId::new(raw).is_err(), "{raw}");
        }
        assert!(PublisherId::from_url_str("https://127.0.0.1/a").is_none());
        assert!(PublisherId::from_url_str("mailto:user@example.com").is_none());
    }
}
