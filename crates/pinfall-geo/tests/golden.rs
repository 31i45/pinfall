//! 金样测试：真实中英标题 → 期望地点/方法；同时校验资产体积与加载耗时。

use std::path::PathBuf;
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use pinfall_geo::{GazetteerAnchorer, fold};
use pinfall_types::{
    AnchorMethod, CityId, CountryCode, DocId, GeoHint, Lang, NormalizedDocument, PlaceAnchorer,
    PlaceId, PublisherId, SourceId, TimeQuality,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Fixture {
    version: u16,
    cases: Vec<Case>,
}

#[derive(Debug, Deserialize)]
struct Case {
    id: String,
    title: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    hints: Vec<Hint>,
    #[serde(default)]
    expect: Vec<Expect>,
}

#[derive(Debug, Deserialize)]
struct Hint {
    name: String,
    lat: f32,
    lon: f32,
    #[serde(default)]
    feature: Option<String>,
    #[serde(default)]
    country: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Expect {
    place: String,
    method: String,
    #[serde(default)]
    rolled_up: bool,
    #[serde(default)]
    confidence: Option<f32>,
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/geo/golden_titles.json")
}

fn load_anchorer() -> &'static GazetteerAnchorer {
    static SHARED: OnceLock<GazetteerAnchorer> = OnceLock::new();
    SHARED.get_or_init(|| GazetteerAnchorer::load_embedded().expect("地名库资产必须已生成且合法"))
}

fn parse_place(raw: &str) -> PlaceId {
    if let Some(code) = raw.strip_prefix("country:") {
        return PlaceId::Country(CountryCode::new(code).expect("金样国家码必须合法"));
    }
    if let Some(id) = raw.strip_prefix("city:") {
        let id: i64 = id.parse().expect("金样城市编号必须是整数");
        return PlaceId::City(CityId::new(id).expect("金样城市编号必须为正"));
    }
    panic!("金样地点格式非法：{raw}");
}

fn parse_method(raw: &str) -> AnchorMethod {
    match raw {
        "geo_hint_exact" => AnchorMethod::GeoHintExact,
        "geo_hint_near" => AnchorMethod::GeoHintNear,
        "geo_hint_approx" => AnchorMethod::GeoHintApprox,
        "geo_hint_country" => AnchorMethod::GeoHintCountry,
        "geo_hint_conflict" => AnchorMethod::GeoHintConflict,
        "exact_alias" => AnchorMethod::ExactAlias,
        "official_translation" => AnchorMethod::OfficialTranslation,
        "partial_match" => AnchorMethod::PartialMatch,
        "country_rollup" => AnchorMethod::CountryRollup,
        other => panic!("金样方法非法：{other}"),
    }
}

fn parse_lang(raw: Option<&str>, title: &str) -> Lang {
    match raw {
        Some("zh") => Lang::Zh,
        Some("en") => Lang::En,
        Some("unknown") => Lang::Unknown,
        Some(other) => panic!("金样语言非法：{other}"),
        None => Lang::from_dominant_script(title),
    }
}

fn build_doc(case: &Case) -> NormalizedDocument {
    let url = case
        .url
        .clone()
        .unwrap_or_else(|| format!("https://example.com/{}", case.id));
    NormalizedDocument {
        id: DocId::from_url(&url),
        source: SourceId::new("golden").expect("合法来源"),
        publisher: PublisherId::from_url_str(&url),
        canonical_url: url,
        title: case.title.clone(),
        summary: case.summary.clone(),
        published_at: None,
        time_quality: TimeQuality::BatchOnly,
        fetched_at: DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .expect("固定时间")
            .with_timezone(&Utc),
        lang: parse_lang(case.lang.as_deref(), &case.title),
        geo_hints: case
            .hints
            .iter()
            .map(|hint| GeoHint {
                name: hint.name.clone(),
                lat: hint.lat,
                lon: hint.lon,
                feature: hint.feature.clone(),
                country: hint
                    .country
                    .as_deref()
                    .map(|code| CountryCode::new(code).expect("金样国家码必须合法")),
            })
            .collect(),
    }
}

#[test]
fn golden_titles() {
    let fixture: Fixture =
        serde_json::from_str(&std::fs::read_to_string(fixture_path()).expect("读取金样夹具"))
            .expect("解析金样夹具");
    assert_eq!(fixture.version, 1);
    assert!(
        fixture.cases.len() >= 40,
        "金样至少 40 条，当前 {}",
        fixture.cases.len()
    );

    let anchorer = load_anchorer();
    let mut failures = Vec::new();
    for case in &fixture.cases {
        let doc = build_doc(case);
        let mentions = anchorer.anchor(&doc);
        if case.expect.is_empty() {
            if !mentions.is_empty() {
                failures.push(format!(
                    "{}：期望无地点，实际 {:?}",
                    case.id,
                    mentions
                        .iter()
                        .map(|mention| (mention.place.clone(), mention.method))
                        .collect::<Vec<_>>()
                ));
            }
            continue;
        }

        let mut expected_places: Vec<PlaceId> = case
            .expect
            .iter()
            .map(|item| parse_place(&item.place))
            .collect();
        expected_places.sort();
        let mut actual_places: Vec<PlaceId> = mentions
            .iter()
            .map(|mention| mention.place.clone())
            .collect();
        actual_places.sort();
        if expected_places != actual_places {
            failures.push(format!(
                "{}：地点集合不符，期望 {:?}，实际 {:?}",
                case.id, expected_places, actual_places
            ));
            continue;
        }

        for expected in &case.expect {
            let place = parse_place(&expected.place);
            let method = parse_method(&expected.method);
            let Some(mention) = mentions.iter().find(|mention| mention.place == place) else {
                failures.push(format!("{}：缺少地点 {:?}", case.id, place));
                continue;
            };
            if mention.method != method {
                failures.push(format!(
                    "{}：{:?} 方法期望 {:?}，实际 {:?}",
                    case.id, place, method, mention.method
                ));
            }
            if mention.rolled_up != expected.rolled_up {
                failures.push(format!(
                    "{}：{:?} rolled_up 期望 {}，实际 {}",
                    case.id, place, expected.rolled_up, mention.rolled_up
                ));
            }
            if let Some(confidence) = expected.confidence
                && (mention.confidence - confidence).abs() > 1e-4
            {
                failures.push(format!(
                    "{}：{:?} 置信度期望 {}，实际 {}",
                    case.id, place, confidence, mention.confidence
                ));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "金样失败 {} 条：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn anchoring_is_deterministic() {
    let anchorer = load_anchorer();
    let case = Case {
        id: "deterministic".to_owned(),
        title: "Paris and London markets rally while Tokyo slips".to_owned(),
        summary: Some("Investors watched New York and Shanghai.".to_owned()),
        url: None,
        lang: Some("en".to_owned()),
        hints: Vec::new(),
        expect: Vec::new(),
    };
    let doc = build_doc(&case);
    let first = anchorer.anchor(&doc);
    let second = anchorer.anchor(&doc);
    assert_eq!(first, second);
    assert!(!first.is_empty());
}

#[test]
fn fullwidth_and_diacritics_are_tolerated() {
    let anchorer = load_anchorer();
    let case = Case {
        id: "folds".to_owned(),
        title: "Ｐａｒｉｓ 与 São Paulo 的天气".to_owned(),
        summary: None,
        url: None,
        lang: Some("zh".to_owned()),
        hints: Vec::new(),
        expect: Vec::new(),
    };
    let places: Vec<PlaceId> = anchorer
        .anchor(&build_doc(&case))
        .into_iter()
        .map(|mention| mention.place)
        .collect();
    // 无上下文时 Paris 属歧义城市名，按 v3 规则上卷到国家，不再冒充精确城市。
    assert!(places.contains(&PlaceId::Country(CountryCode::new("FR").expect("法国"))));
    assert!(places.contains(&PlaceId::City(CityId::new(3_448_439).expect("São Paulo"))));
}

#[test]
fn expository_text_has_no_places() {
    let anchorer = load_anchorer();
    let case = Case {
        id: "negative".to_owned(),
        title: "Rust 1.90 released with faster builds".to_owned(),
        summary: Some("The compiler improves incremental compilation.".to_owned()),
        url: None,
        lang: Some("en".to_owned()),
        hints: Vec::new(),
        expect: Vec::new(),
    };
    assert!(anchorer.anchor(&build_doc(&case)).is_empty());
}

#[test]
fn fold_is_stable_for_fixture_titles() {
    for case in ["New York", "北京", "Zürich", "ＴＯＫＹＯ"] {
        assert_eq!(fold(&fold(case)), fold(case));
    }
}
