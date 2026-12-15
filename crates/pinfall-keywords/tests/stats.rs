//! 统计语义：DF 阈值、相对 28 天基线的突增与地点集合。

use chrono::{DateTime, TimeZone, Utc};
use pinfall_keywords::Extractor;
use pinfall_types::{
    AnchorMethod, AnchoredDocument, CountryCode, DocId, Granularity, KeywordConfig,
    KeywordExtractor, Lang, NormalizedDocument, PlaceId, PlaceMention, SourceId, Window,
};

fn at(day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, day, 12, 0, 0)
        .single()
        .expect("固定时刻合法")
}

fn window() -> Window {
    Window::new(at(10), at(11), Granularity::Day).expect("合法窗口")
}

fn doc_at(index: usize, title: &str, published: DateTime<Utc>) -> AnchoredDocument {
    let canonical_url = format!("https://example.com/stats/{index}");
    AnchoredDocument {
        doc: NormalizedDocument {
            id: DocId::from_url(&canonical_url),
            source: SourceId::new("stats.feed").expect("合法来源"),
            publisher: None,
            canonical_url,
            title: title.to_owned(),
            summary: None,
            published_at: Some(published),
            time_quality: pinfall_types::TimeQuality::PreciselyPublished,
            fetched_at: at(11),
            lang: Lang::Unknown,
            geo_hints: Vec::new(),
        },
        places: Vec::new(),
    }
}

fn config(min_df: u32) -> KeywordConfig {
    KeywordConfig {
        min_df,
        max_terms: 200,
        ngram_max: 3,
        burst_baseline_days: 28,
    }
}

#[test]
fn min_df_filters_rare_terms() {
    let extractor = Extractor::new(config(2));
    let docs = vec![
        doc_at(0, "东京地震", at(10)),
        doc_at(1, "日本地震", at(10)),
        doc_at(2, "海啸预警", at(10)),
    ];
    let set = extractor.extract(&docs, &window()).expect("抽取成功");
    let terms: Vec<&str> = set.keywords.iter().map(|k| k.term.as_str()).collect();
    assert!(terms.contains(&"地震"), "{terms:?}");
    assert!(!terms.contains(&"海啸"), "df=1 必须被过滤：{terms:?}");
    assert!(!terms.contains(&"预警"), "df=1 必须被过滤：{terms:?}");
    assert!(set.keywords.iter().all(|k| k.df >= 2));
}

#[test]
fn english_keywords_display_surface_forms_not_stems() {
    let extractor = Extractor::new(config(2));
    let docs = vec![
        doc_at(
            0,
            "Companies announce business results after warnings",
            at(10),
        ),
        doc_at(1, "Company announce business results warnings", at(10)),
        doc_at(2, "Business warnings company results", at(10)),
    ];
    let set = extractor.extract(&docs, &window()).expect("抽取成功");
    let terms: Vec<&str> = set.keywords.iter().map(|k| k.term.as_str()).collect();

    for stem in ["busi", "compani", "announc", "warn", "result"] {
        assert!(
            !terms.contains(&stem),
            "输出不得再出现词干「{stem}」：{terms:?}"
        );
    }
    let business = set
        .keywords
        .iter()
        .find(|k| k.term == "business")
        .expect("展示词形应为 business");
    assert_eq!(business.df, 3, "单复数与大小写必须合并统计");
    assert!(terms.contains(&"warnings"), "{terms:?}");
}

#[test]
fn burst_compares_against_baseline_window() {
    let extractor = Extractor::new(config(1));
    let docs = vec![
        doc_at(0, "地震海啸", at(1)),
        doc_at(1, "地震海啸", at(1)),
        doc_at(2, "地震地震预警", at(10)),
        doc_at(3, "地震地震预警", at(10)),
    ];
    let set = extractor.extract(&docs, &window()).expect("抽取成功");
    let earthquake = set
        .keywords
        .iter()
        .find(|k| k.term == "地震")
        .expect("地震必须在当前窗口出现");
    assert_eq!(earthquake.df, 2, "基线文档不得计入当前 df");
    assert!(
        earthquake.burst > 0.5,
        "当前词频翻倍必须表现为突增：{}",
        earthquake.burst
    );
    assert!(
        !set.keywords.iter().any(|k| k.term == "海啸"),
        "只出现在基线的词项不得进入当前结果"
    );
}

#[test]
fn keyword_places_are_sorted_and_deduplicated() {
    let japan = PlaceId::Country(CountryCode::new("JP").expect("合法国家"));
    let china = PlaceId::Country(CountryCode::new("CN").expect("合法国家"));
    let mention = |place: PlaceId, name_en: &str, name_zh: &str| PlaceMention {
        place,
        name_en: name_en.to_owned(),
        name_zh: name_zh.to_owned(),
        lat: 0.0,
        lon: 0.0,
        confidence: 0.9,
        method: AnchorMethod::ExactAlias,
        rolled_up: false,
        country_conflict: false,
    };

    let mut first = doc_at(0, "东京地震", at(10));
    first.places = vec![mention(japan.clone(), "Japan", "日本")];
    let mut second = doc_at(1, "东京地震", at(10));
    second.places = vec![
        mention(china.clone(), "China", "中国"),
        mention(japan.clone(), "Japan", "日本"),
    ];

    let extractor = Extractor::new(config(1));
    let set = extractor
        .extract(&[first, second], &window())
        .expect("抽取成功");
    let earthquake = set
        .keywords
        .iter()
        .find(|k| k.term == "地震")
        .expect("地震必须存在");
    assert_eq!(earthquake.places, vec![china.clone(), japan.clone()]);
    assert!(earthquake.places.is_sorted());
    let index = u32::try_from(
        set.keywords
            .iter()
            .position(|keyword| keyword.term == "地震")
            .expect("地震下标"),
    )
    .expect("下标可表示");
    assert_eq!(set.local_tf(index, &japan), Some(2));
    assert_eq!(set.local_tf(index, &china), Some(1));
}
