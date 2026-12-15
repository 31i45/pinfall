//! 金样：22 条中英标题的候选词项与窗口统计断言。

use std::cmp::Ordering;
use std::collections::BTreeSet;

use chrono::{DateTime, TimeZone, Utc};
use pinfall_keywords::{DocLang, Extractor};
use pinfall_types::{
    AnchoredDocument, DocId, Granularity, KeywordConfig, KeywordExtractor, Lang,
    NormalizedDocument, SourceId, Window, cmp_keywords, is_quantized,
};
use serde::Deserialize;

const GOLDEN: &str = include_str!("../../../fixtures/keywords/golden_headlines.json");

#[derive(Deserialize)]
struct Golden {
    version: u32,
    min_df: u32,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    title: String,
    lang: String,
    expect: Vec<String>,
    reject: Vec<String>,
}

fn at(day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, day, 12, 0, 0)
        .single()
        .expect("固定时刻合法")
}

fn window() -> Window {
    Window::new(at(10), at(11), Granularity::Day).expect("合法窗口")
}

/// 展示词形回算词干：英文按下词干化再拼接，中文原样返回。
fn stem_of(term: &str) -> String {
    let stemmer = rust_stemmers::Stemmer::create(rust_stemmers::Algorithm::English);
    term.split(' ')
        .map(|word| stemmer.stem(word).into_owned())
        .collect::<Vec<String>>()
        .join(" ")
}

fn doc(index: usize, title: &str) -> AnchoredDocument {
    let canonical_url = format!("https://example.com/golden/{index}");
    AnchoredDocument {
        doc: NormalizedDocument {
            id: DocId::from_url(&canonical_url),
            source: SourceId::new("golden.feed").expect("合法来源"),
            publisher: None,
            canonical_url,
            title: title.to_owned(),
            summary: None,
            published_at: Some(at(10)),
            time_quality: pinfall_types::TimeQuality::PreciselyPublished,
            fetched_at: at(10),
            lang: Lang::Unknown,
            geo_hints: Vec::new(),
        },
        places: Vec::new(),
    }
}

fn golden() -> Golden {
    let golden: Golden = serde_json::from_str(GOLDEN).expect("金样夹具必须可解析");
    assert_eq!(golden.version, 1);
    assert_eq!(golden.cases.len(), 22, "金样必须覆盖 22 条标题");
    golden
}

fn expected_lang(raw: &str) -> DocLang {
    match raw {
        "zh" => DocLang::Zh,
        "en" => DocLang::En,
        other => panic!("未知语言标记：{other}"),
    }
}

#[test]
fn golden_headlines_extract_expected_terms() {
    let golden = golden();
    let extractor = Extractor::with_embedded_config().expect("内嵌配置合法");
    for (index, case) in golden.cases.iter().enumerate() {
        let terms = extractor.document_terms(&doc(index, &case.title).doc);
        assert_eq!(
            terms.lang,
            expected_lang(&case.lang),
            "语言判定不符：{}",
            case.title
        );
        let extracted: BTreeSet<&str> = terms.terms.iter().map(|term| term.term.as_str()).collect();
        for expect in &case.expect {
            assert!(
                extracted.contains(expect.as_str()),
                "「{}」缺少词项「{expect}」",
                case.title
            );
        }
        for reject in &case.reject {
            assert!(
                !extracted.contains(reject.as_str()),
                "「{}」不应包含「{reject}」",
                case.title
            );
        }
    }
}

#[test]
fn golden_corpus_statistics_are_canonical() {
    let golden = golden();
    let config = KeywordConfig {
        min_df: golden.min_df,
        max_terms: 10_000,
        ngram_max: 3,
        burst_baseline_days: 28,
    };
    let extractor = Extractor::new(config.clone());
    let docs: Vec<AnchoredDocument> = golden
        .cases
        .iter()
        .enumerate()
        .map(|(index, case)| doc(index, &case.title))
        .collect();
    let window = window();
    let set = extractor.extract(&docs, &window).expect("抽取成功");
    assert_eq!(set.window, window);
    assert!(!set.keywords.is_empty(), "非空语料必须产出词项");

    for pair in set.keywords.windows(2) {
        assert_ne!(
            cmp_keywords(&pair[0], &pair[1]),
            Ordering::Greater,
            "关键词必须按 cmp_keywords 升序"
        );
    }
    for keyword in &set.keywords {
        assert!(!keyword.term.is_empty());
        assert!(keyword.df >= 1 && keyword.tf >= keyword.df);
        assert!(keyword.tf_idf >= 0.0 && is_quantized(keyword.tf_idf));
        assert!(keyword.burst >= 0.0 && is_quantized(keyword.burst));
        assert!(keyword.places.is_sorted());
    }

    let terms: BTreeSet<&str> = set
        .keywords
        .iter()
        .map(|keyword| keyword.term.as_str())
        .collect();
    // 金样的 expect 记录的是统计词项（英文词干）；输出的是展示词形，
    // 因此这里回算词干，验证「展示形式没有改变统计身份」。
    for case in &golden.cases {
        for expect in &case.expect {
            assert!(
                terms
                    .iter()
                    .any(|term| *term == expect || stem_of(term) == *expect),
                "语料关键词缺少「{expect}」及其展示形式（来自「{}」）：{terms:?}",
                case.title
            );
        }
    }

    let repeated = extractor.extract(&docs, &window).expect("重复抽取成功");
    assert_eq!(set, repeated, "同一输入必须输出完全一致的 KeywordSet");

    let capped = Extractor::new(KeywordConfig {
        max_terms: 50,
        ..config
    })
    .extract(&docs, &window)
    .expect("截断抽取成功");
    assert!(capped.keywords.len() <= 50, "max_terms 必须生效");
    for pair in capped.keywords.windows(2) {
        assert_ne!(cmp_keywords(&pair[0], &pair[1]), Ordering::Greater);
    }
}
