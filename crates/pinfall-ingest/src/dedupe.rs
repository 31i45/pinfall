//! 去重契约的兼容导出：实现由 `pinfall-types` 提供，供 Collector 与 Pipeline 共用。
//!
//! URL 全局唯一，标题指纹按来源内部去重。跨来源保留同题通稿，以保留独立来源扩散信号。

pub use pinfall_types::{Deduper, title_fingerprint};

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use pinfall_types::{DocId, Lang, NormalizedDocument, SourceId};

    fn doc(source: &str, url: &str, title: &str) -> NormalizedDocument {
        NormalizedDocument {
            id: DocId::from_url(url),
            source: SourceId::new(source).expect("合法"),
            canonical_url: url.to_owned(),
            title: title.to_owned(),
            summary: None,
            published_at: None,
            fetched_at: Utc::now(),
            lang: Lang::Unknown,
            geo_hints: Vec::new(),
        }
    }

    #[test]
    fn same_url_is_dropped() {
        let mut deduper = Deduper::new();
        assert!(deduper.accept(&doc("a.feed", "https://example.com/1", "标题")));
        assert!(!deduper.accept(&doc("b.feed", "https://example.com/1", "另一标题")));
        assert_eq!(deduper.accepted(), 1);
    }

    #[test]
    fn same_title_within_source_is_dropped() {
        let mut deduper = Deduper::new();
        assert!(deduper.accept(&doc("a.feed", "https://example.com/1", "央行降息")));
        assert!(!deduper.accept(&doc("a.feed", "https://example.com/2", "央行降息")));
    }

    #[test]
    fn same_title_across_sources_is_kept() {
        let mut deduper = Deduper::new();
        assert!(deduper.accept(&doc("a.feed", "https://a.example/1", "央行降息")));
        assert!(deduper.accept(&doc("b.feed", "https://b.example/1", "央行降息")));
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
