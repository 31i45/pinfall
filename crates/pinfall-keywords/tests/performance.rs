//! 性能门禁：单文档 500 词处理 < 2ms（debug 测试构建，不因未优化而放宽）。

use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use pinfall_keywords::Extractor;
use pinfall_types::{
    AnchoredDocument, DocId, Granularity, KeywordConfig, KeywordExtractor, Lang,
    NormalizedDocument, SourceId, Window,
};

fn extractor() -> Extractor {
    Extractor::new(KeywordConfig {
        min_df: 1,
        max_terms: 200,
        ngram_max: 3,
        burst_baseline_days: 28,
    })
}

fn window() -> Window {
    Window::new(
        Utc.with_ymd_and_hms(2026, 12, 10, 0, 0, 0)
            .single()
            .expect("固定时刻合法"),
        Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻合法"),
        Granularity::Day,
    )
    .expect("合法窗口")
}

fn document(index: usize, title: &str) -> AnchoredDocument {
    let canonical_url = format!("https://example.com/perf/{index}");
    AnchoredDocument {
        doc: NormalizedDocument {
            id: DocId::from_url(&canonical_url),
            source: SourceId::new("perf.feed").expect("合法来源"),
            canonical_url,
            title: title.to_owned(),
            summary: None,
            published_at: Some(
                Utc.with_ymd_and_hms(2026, 12, 10, 12, 0, 0)
                    .single()
                    .expect("固定时刻合法"),
            ),
            fetched_at: Utc::now(),
            lang: Lang::Unknown,
            geo_hints: Vec::new(),
        },
        places: Vec::new(),
    }
}

/// 预热 jieba 词典、whatlang 与 Snowball 词干器，避免首次构建摊入计时。
fn warm_up(extractor: &Extractor) {
    let docs = vec![document(0, "预热文本 warm up 东京 earthquake")];
    let set = extractor.extract(&docs, &window()).expect("预热抽取成功");
    assert!(!set.keywords.is_empty());
}

fn best_of_five(extractor: &Extractor, docs: &[AnchoredDocument]) -> Duration {
    let mut best = Duration::MAX;
    for _ in 0..5 {
        let started = Instant::now();
        let set = extractor.extract(docs, &window()).expect("抽取成功");
        best = best.min(started.elapsed());
        assert!(!set.keywords.is_empty());
    }
    best
}

#[test]
fn chinese_500_word_document_is_under_two_milliseconds() {
    let extractor = extractor();
    warm_up(&extractor);
    // 20 字 × 50 = 1000 字，jieba 约切出 500 个双字词。
    let title = "东京地震海啸预警沿海地区发布紧急疏散通知".repeat(50);
    let docs = vec![document(1, &title)];
    let best = best_of_five(&extractor, &docs);
    assert!(
        best < Duration::from_millis(2),
        "中文 500 词单文档耗时 {best:?}，超过 2ms 门禁"
    );
}

#[test]
fn english_500_word_document_is_under_two_milliseconds() {
    let extractor = extractor();
    warm_up(&extractor);
    // 10 词 × 50 = 500 词。
    let title =
        "powerful earthquake strikes tokyo tsunami warning issued coastal japan ".repeat(50);
    let docs = vec![document(2, title.trim())];
    let best = best_of_five(&extractor, &docs);
    assert!(
        best < Duration::from_millis(2),
        "英文 500 词单文档耗时 {best:?}，超过 2ms 门禁"
    );
}
