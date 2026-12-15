//! 性能门禁：10 万文档 × 200 地点 × 3 关键词，单窗口计算必须 < 200ms。

use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use pinfall_heat::{compute, scenarios};
use pinfall_types::{
    AnchorMethod, AnchoredDocument, Baseline, CityId, DocId, Granularity, HeatInput, KeywordSet,
    KeywordSummary, Lang, NormalizedDocument, PlaceBaseline, PlaceId, PlaceMention, SourceId,
    Window,
};

const DOCS: usize = 100_000;
const PLACES: usize = 200;
const KEYWORDS: usize = 3;

fn synthetic_input() -> HeatInput {
    let end = Utc
        .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
        .single()
        .expect("固定时刻");
    let window = Window::ending_at(end, Granularity::Day).expect("固定窗口");
    let places: Vec<PlaceId> = (0..PLACES)
        .map(|index| PlaceId::City(CityId::new(1_000_000 + index as i64).expect("合法城市")))
        .collect();

    let mut docs = Vec::with_capacity(DOCS);
    for index in 0..DOCS {
        let place_index = index % PLACES;
        let url = format!(
            "https://n{}d{}.example.com/item/{index}",
            place_index,
            index % 500
        );
        let published_at = window.start_utc + ChronoDuration::minutes((index % 1440) as i64);
        let lat = (place_index as f32) * 0.1 - 10.0;
        let lon = (place_index as f32) * 0.2 - 20.0;
        docs.push(AnchoredDocument {
            doc: NormalizedDocument {
                id: DocId::from_url(&url),
                source: SourceId::new("bench").expect("固定来源标识合法"),
                publisher: pinfall_types::PublisherId::from_url_str(&url),
                canonical_url: url,
                title: format!("bench report {index}"),
                summary: None,
                published_at: Some(published_at),
                time_quality: pinfall_types::TimeQuality::PreciselyPublished,
                fetched_at: window.end_utc,
                lang: Lang::En,
                geo_hints: Vec::new(),
            },
            places: vec![PlaceMention {
                place: places[place_index].clone(),
                name_en: format!("Place{place_index}"),
                name_zh: format!("地点{place_index}"),
                lat,
                lon,
                confidence: 0.9,
                method: AnchorMethod::ExactAlias,
                rolled_up: false,
                country_conflict: false,
            }],
        });
    }

    let tf_idf = [0.6, 0.5, 0.4];
    let burst = [1.0, 0.9, 0.8];
    let keywords = (0..KEYWORDS)
        .map(|index| KeywordSummary {
            term: format!("term{index}"),
            lang: Lang::En,
            tf: DOCS as u32,
            df: DOCS as u32,
            tf_idf: tf_idf[index],
            burst: burst[index],
            places: places.clone(),
        })
        .collect::<Vec<_>>();
    let place_tf = keywords
        .iter()
        .map(|keyword| {
            keyword
                .places
                .iter()
                .cloned()
                .map(|place| (place, keyword.tf))
                .collect()
        })
        .collect();

    let baseline = Baseline {
        requested_windows: 28,
        window_samples: 28,
        previous_ranking: places.clone(),
        per_place: places
            .iter()
            .map(|place| {
                (
                    place.clone(),
                    PlaceBaseline {
                        mean_coverage: 50.0,
                        std_coverage: 10.0,
                        samples: 28,
                        zero_windows: 0,
                    },
                )
            })
            .collect(),
    };

    HeatInput {
        window: window.clone(),
        docs,
        keywords: KeywordSet {
            window,
            keywords,
            place_tf,
        },
        baseline,
        provenance: pinfall_types::ProvenanceInput::default(),
    }
}

#[test]
fn hundred_thousand_docs_under_budget() {
    let input = synthetic_input();
    let config = scenarios::config();

    let started = Instant::now();
    let field = compute(&input, &config).expect("合成输入必须可计算");
    let elapsed = started.elapsed();

    assert_eq!(field.cells.len(), PLACES);
    assert_eq!(field.keywords.len(), KEYWORDS);
    println!("单窗口计算耗时 {elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(200),
        "单窗口计算耗时 {elapsed:?}，超过 200ms 门禁"
    );
}
