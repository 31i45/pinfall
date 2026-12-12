//! URL 规范化：`DocId` 的唯一输入，必须字节级确定。
//!
//! 规则（其余保持不变，避免误合并不同页面）：
//! 1. 只接受 `http` / `https`；
//! 2. 主机名统一小写、去掉默认端口（由 `url` crate 完成）；
//! 3. 去掉片段（`#...`）；
//! 4. 去掉跟踪参数（见 [`TRACKING_PARAMS`]），其余参数保持原有顺序；
//! 5. 保留路径末尾斜杠，不做会改变语义的折叠。

use crate::error::{IngestError, Result};

/// 需要剥离的跟踪参数前缀。
const TRACKING_PREFIXES: &[&str] = &["utm_"];

/// 需要剥离的跟踪参数（精确匹配，键名比较时忽略大小写）。
///
/// 只收录跨站通用、纯用于投放/分享归因的参数；语义性参数（如 `id`、`page`）
/// 一律保留，避免不同页面被合并成同一 `DocId`。
pub const TRACKING_PARAMS: &[&str] = &[
    "_ga",
    "_gl",
    "campaign",
    "cid",
    "cmp",
    "cmpid",
    "dclid",
    "fbclid",
    "from",
    "gbraid",
    "gclid",
    "igshid",
    "mc_cid",
    "mc_eid",
    "mkt_tok",
    "msclkid",
    "ocid",
    "ref",
    "ref_src",
    "ref_url",
    "referrer",
    "scm",
    "share_source",
    "share_token",
    "source",
    "spm",
    "srsltid",
    "sr_share",
    "trk",
    "wbraid",
    "yclid",
];

fn is_tracking(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    TRACKING_PREFIXES.iter().any(|p| lower.starts_with(p))
        || TRACKING_PARAMS.iter().any(|p| *p == lower)
}

/// 规范化 URL。
///
/// `base` 用于解析相对链接（Atom/RSS 中常见）；顶层入口传 `None`。
pub fn canonicalize(raw: &str, base: Option<&url::Url>) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IngestError::InvalidUrl {
            raw: raw.to_owned(),
            reason: "空字符串",
        });
    }

    let invalid = |reason: &'static str| IngestError::InvalidUrl {
        raw: raw.to_owned(),
        reason,
    };

    let parsed = match base {
        Some(base) => base.join(trimmed).map_err(|_| invalid("无法相对解析"))?,
        None => url::Url::parse(trimmed).map_err(|_| invalid("无法绝对解析"))?,
    };

    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid("只接受 http/https"));
    }
    if parsed.host_str().is_none() {
        return Err(invalid("缺少主机名"));
    }

    let mut out = parsed;
    out.set_fragment(None);

    if let Some(query) = out.query() {
        let kept: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
            .filter(|(key, _)| !is_tracking(key))
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        if kept.is_empty() {
            out.set_query(None);
        } else {
            let mut serializer = url::form_urlencoded::Serializer::new(String::new());
            serializer.extend_pairs(&kept);
            let encoded = serializer.finish();
            out.set_query(Some(&encoded));
        }
    }

    Ok(out.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_fragment_and_tracking_params() {
        let raw = "https://Example.COM/News/a?id=7&utm_source=rss&fbclid=xyz#section";
        assert_eq!(
            canonicalize(raw, None).expect("合法"),
            "https://example.com/News/a?id=7"
        );
    }

    #[test]
    fn removes_all_default_ports_and_lowercases_host() {
        assert_eq!(
            canonicalize("HTTP://News.Example.COM:80/a", None).expect("合法"),
            "http://news.example.com/a"
        );
    }

    #[test]
    fn drops_query_entirely_when_only_tracking() {
        assert_eq!(
            canonicalize("https://example.com/a?utm_medium=x&spm=1", None).expect("合法"),
            "https://example.com/a"
        );
    }

    #[test]
    fn keeps_semantic_query_order() {
        assert_eq!(
            canonicalize("https://example.com/s?q=a&page=2", None).expect("合法"),
            "https://example.com/s?q=a&page=2"
        );
    }

    #[test]
    fn resolves_relative_urls_against_base() {
        let base = url::Url::parse("https://example.com/blog/index.html").expect("合法");
        assert_eq!(
            canonicalize("../post/1.html?utm_source=feed", Some(&base)).expect("合法"),
            "https://example.com/post/1.html"
        );
    }

    #[test]
    fn rejects_non_http_and_empty() {
        assert!(canonicalize("ftp://example.com/a", None).is_err());
        assert!(canonicalize("   ", None).is_err());
        assert!(canonicalize("javascript:void(0)", None).is_err());
    }

    #[test]
    fn is_idempotent() {
        let once = canonicalize("https://example.com/a/?utm_campaign=q#x", None).expect("合法");
        let twice = canonicalize(&once, None).expect("合法");
        assert_eq!(once, twice);
    }
}
