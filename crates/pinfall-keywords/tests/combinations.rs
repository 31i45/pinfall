//! 相邻元素组合：中英混排、标点夹词、数字/单位、URL 残留与 AB/BA 对称性。

use std::collections::BTreeSet;

use chrono::Utc;
use pinfall_keywords::{DocLang, Extractor};
use pinfall_types::{DocId, Lang, NormalizedDocument, SourceId};
use serde::Deserialize;

const COMBINATIONS: &str = include_str!("../../../fixtures/keywords/combinations.json");

#[derive(Deserialize)]
struct Combinations {
    version: u32,
    cases: Vec<Case>,
    symmetric_pairs: Vec<SymmetricPair>,
}

#[derive(Deserialize)]
struct Case {
    title: String,
    lang: String,
    expect: Vec<String>,
    reject: Vec<String>,
}

#[derive(Deserialize)]
struct SymmetricPair {
    a: String,
    b: String,
    expect: Vec<String>,
}

fn document(title: &str) -> NormalizedDocument {
    NormalizedDocument {
        id: DocId::from_url(title),
        source: SourceId::new("combo.feed").expect("合法来源"),
        publisher: None,
        canonical_url: title.to_owned(),
        title: title.to_owned(),
        summary: None,
        published_at: None,
        time_quality: pinfall_types::TimeQuality::BatchOnly,
        fetched_at: Utc::now(),
        lang: Lang::Unknown,
        geo_hints: Vec::new(),
    }
}

fn terms_of(extractor: &Extractor, title: &str) -> BTreeSet<String> {
    extractor
        .document_terms(&document(title))
        .terms
        .into_iter()
        .map(|term| term.term)
        .collect()
}

fn expected_lang(raw: &str) -> DocLang {
    match raw {
        "zh" => DocLang::Zh,
        "en" => DocLang::En,
        "mixed" => DocLang::Mixed,
        "unknown" => DocLang::Unknown,
        other => panic!("未知语言标记：{other}"),
    }
}

#[test]
fn combinations_match_fixture_expectations() {
    let fixture: Combinations = serde_json::from_str(COMBINATIONS).expect("组合夹具必须可解析");
    assert_eq!(fixture.version, 1);
    let extractor = Extractor::with_embedded_config().expect("内嵌配置合法");

    for case in &fixture.cases {
        let extracted = terms_of(&extractor, &case.title);
        let detected = extractor.document_terms(&document(&case.title)).lang;
        assert_eq!(
            detected,
            expected_lang(&case.lang),
            "语言判定不符：{}",
            case.title
        );
        for expect in &case.expect {
            assert!(
                extracted.contains(expect),
                "「{}」缺少「{expect}」：{extracted:?}",
                case.title
            );
        }
        for reject in &case.reject {
            assert!(
                !extracted.contains(reject),
                "「{}」不应包含「{reject}」",
                case.title
            );
        }
        if case.expect.is_empty() {
            assert!(
                extracted.is_empty(),
                "纯数字标点不应产出词项：{extracted:?}"
            );
        }
    }
}

#[test]
fn adjacent_element_order_does_not_change_terms() {
    let fixture: Combinations = serde_json::from_str(COMBINATIONS).expect("组合夹具必须可解析");
    let extractor = Extractor::with_embedded_config().expect("内嵌配置合法");

    for pair in &fixture.symmetric_pairs {
        let forward = terms_of(&extractor, &pair.a);
        let reversed = terms_of(&extractor, &pair.b);
        for expect in &pair.expect {
            assert!(forward.contains(expect), "「{}」缺少「{expect}」", pair.a);
            assert!(reversed.contains(expect), "「{}」缺少「{expect}」", pair.b);
        }
        assert_eq!(
            extractor.document_terms(&document(&pair.a)).lang,
            extractor.document_terms(&document(&pair.b)).lang,
            "AB/BA 的语言判定必须一致"
        );
    }
}
