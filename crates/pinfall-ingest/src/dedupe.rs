//! 去重契约的兼容导出：实现由 `pinfall-types` 提供，供 Collector 与 Pipeline 共用。
//!
//! URL 全局唯一，标题指纹按发布者域名去重。跨发布者保留同题通稿，以保留独立来源扩散信号。

pub use pinfall_types::{Deduper, title_fingerprint};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use pinfall_types::{DocId, Lang, NormalizedDocument, PublisherId, SourceId, TimeQuality};

    fn doc(source: &str, publisher: Option<&str>, url: &str, title: &str) -> NormalizedDocument {
        NormalizedDocument {
            id: DocId::from_url(url),
            source: SourceId::new(source).expect("合法"),
            publisher: publisher.map(|host| PublisherId::new(host).expect("合法域名")),
            canonical_url: url.to_owned(),
            title: title.to_owned(),
            summary: None,
            published_at: None,
            time_quality: TimeQuality::BatchOnly,
            fetched_at: Utc::now(),
            lang: Lang::Unknown,
            geo_hints: Vec::new(),
        }
    }

    #[test]
    fn same_url_is_dropped() {
        let mut deduper = Deduper::new();
        assert!(deduper.accept(&doc(
            "a.feed",
            Some("example.com"),
            "https://example.com/1",
            "标题"
        )));
        assert!(!deduper.accept(&doc(
            "b.feed",
            Some("other.example"),
            "https://example.com/1",
            "另一标题"
        )));
        assert_eq!(deduper.accepted(), 1);
    }

    #[test]
    fn same_title_within_publisher_is_dropped_across_channels() {
        let mut deduper = Deduper::new();
        assert!(deduper.accept(&doc(
            "a.feed",
            Some("example.com"),
            "https://example.com/1",
            "央行降息"
        )));
        // 不同采集通道、同一发布者：仍视为重复。
        assert!(!deduper.accept(&doc(
            "b.feed",
            Some("example.com"),
            "https://news.example.com/2",
            "央行降息"
        )));
    }

    #[test]
    fn same_title_across_publishers_is_kept() {
        let mut deduper = Deduper::new();
        assert!(deduper.accept(&doc(
            "a.feed",
            Some("a.example"),
            "https://a.example/1",
            "央行降息"
        )));
        assert!(deduper.accept(&doc(
            "b.feed",
            Some("b.example"),
            "https://b.example/1",
            "央行降息"
        )));
    }

    #[test]
    fn missing_publisher_falls_back_to_url_host() {
        let mut deduper = Deduper::new();
        assert!(deduper.accept(&doc(
            "a.feed",
            None,
            "https://www.example.com/1",
            "央行降息"
        )));
        assert!(!deduper.accept(&doc("b.feed", None, "https://example.com/2", "央行降息")));
    }

    #[test]
    fn fingerprint_ignores_case() {
        assert_eq!(
            title_fingerprint("Central Bank Cuts"),
            title_fingerprint("central bank cuts")
        );
        assert_ne!(title_fingerprint("央行降息"), title_fingerprint("央行加息"));
    }
}
