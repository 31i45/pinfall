//! 确定性合成场景：爆发 / 平缓 / 迁移。
//!
//! 供金样生成、回放测试与基准复用；所有时间戳、URL、词频都是固定值，
//! 因此同一版本代码在任何机器上生成同一份 `HeatField`。

use chrono::{Duration, TimeZone, Utc};
use pinfall_types::{
    AnchorMethod, AnchoredDocument, Baseline, CityId, DocId, Granularity, HeatConfig, HeatInput,
    KeywordSet, KeywordSummary, Lang, NormalizedDocument, PlaceBaseline, PlaceId, PlaceMention,
    ProvenanceInput, SourceId, Window,
};

/// 内嵌默认配置；契约保证 `assets/heat.config.v1.json` 合法。
pub fn config() -> HeatConfig {
    HeatConfig::load_embedded().expect("内嵌 heat.config.v1.json 由契约保证合法")
}

fn window() -> Window {
    let end = Utc
        .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
        .single()
        .expect("固定时刻合法");
    Window::ending_at(end, Granularity::Day).expect("固定窗口合法")
}

struct PlaceSpec {
    index: usize,
    id: i64,
    name_en: String,
    name_zh: String,
    lat: f32,
    lon: f32,
}

impl PlaceSpec {
    fn new(index: usize, id: i64, name_en: &str, name_zh: &str, lat: f32, lon: f32) -> Self {
        Self {
            index,
            id,
            name_en: name_en.to_owned(),
            name_zh: name_zh.to_owned(),
            lat,
            lon,
        }
    }

    fn place(&self) -> PlaceId {
        PlaceId::City(CityId::new(self.id).expect("场景城市编号必须为正"))
    }
}

fn mention(spec: &PlaceSpec, confidence: f32) -> PlaceMention {
    PlaceMention {
        place: spec.place(),
        name_en: spec.name_en.clone(),
        name_zh: spec.name_zh.clone(),
        lat: spec.lat,
        lon: spec.lon,
        confidence,
        method: AnchorMethod::ExactAlias,
        rolled_up: false,
        country_conflict: false,
    }
}

/// 生成 `count` 篇报道，域名按 `domains` 轮转，发布时间按 0..24 小时轮转。
fn docs_for(
    spec: &PlaceSpec,
    count: usize,
    domains: usize,
    window: &Window,
) -> Vec<AnchoredDocument> {
    (0..count)
        .map(|index| {
            let domain = index % domains;
            let url = format!(
                "https://p{}d{}.example.com/item/{index}",
                spec.index, domain
            );
            let published_at = window.start_utc + Duration::hours((index % 24) as i64);
            AnchoredDocument {
                doc: NormalizedDocument {
                    id: DocId::from_url(&url),
                    source: SourceId::new("fixture").expect("固定来源标识合法"),
                    publisher: pinfall_types::PublisherId::from_url_str(&url),
                    canonical_url: url,
                    title: format!("{} report {index}", spec.name_en),
                    summary: None,
                    published_at: Some(published_at),
                    time_quality: pinfall_types::TimeQuality::PreciselyPublished,
                    fetched_at: window.end_utc,
                    lang: Lang::En,
                    geo_hints: Vec::new(),
                },
                places: vec![mention(spec, 0.9)],
            }
        })
        .collect()
}

fn keyword(
    term: &str,
    lang: Lang,
    tf: u32,
    df: u32,
    tf_idf: f32,
    burst: f32,
    places: Vec<PlaceId>,
) -> KeywordSummary {
    KeywordSummary {
        term: term.to_owned(),
        lang,
        tf,
        df,
        tf_idf,
        burst,
        places,
    }
}

fn keyword_set(window: &Window, keywords: Vec<KeywordSummary>) -> KeywordSet {
    // 合成场景显式给出局部计数；生产数据由关键词层按文档逐地点统计。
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
    KeywordSet {
        window: window.clone(),
        keywords,
        place_tf,
    }
}

fn baseline(entries: Vec<(PlaceId, PlaceBaseline)>) -> Baseline {
    let previous_ranking = entries.iter().map(|(place, _)| place.clone()).collect();
    Baseline {
        requested_windows: 28,
        window_samples: 28,
        previous_ranking,
        per_place: entries,
    }
}

fn flat_baseline(place: PlaceId, mean: f32, std: f32) -> (PlaceId, PlaceBaseline) {
    (
        place,
        PlaceBaseline {
            mean_coverage: mean,
            std_coverage: std,
            samples: 28,
            zero_windows: 0,
        },
    )
}

/// 爆发场景：东京报道量远超 28 天基线（z = 17.5），大阪持平，京都回落。
pub fn erupting() -> HeatInput {
    let window = window();
    let tokyo = PlaceSpec::new(0, 1_850_147, "Tokyo", "东京", 35.6895, 139.6917);
    let osaka = PlaceSpec::new(1, 1_853_909, "Osaka", "大阪", 34.6937, 135.5023);
    let kyoto = PlaceSpec::new(2, 1_857_910, "Kyoto", "京都", 35.0116, 135.7681);

    let mut docs = Vec::new();
    docs.extend(docs_for(&tokyo, 40, 5, &window));
    docs.extend(docs_for(&osaka, 6, 2, &window));
    docs.extend(docs_for(&kyoto, 2, 1, &window));

    let keywords = keyword_set(
        &window,
        vec![
            keyword(
                "earthquake",
                Lang::En,
                60,
                40,
                0.9,
                4.0,
                vec![tokyo.place()],
            ),
            keyword("地震", Lang::Zh, 40, 24, 0.8, 3.0, vec![tokyo.place()]),
            keyword(
                "aftershock",
                Lang::En,
                12,
                8,
                0.45,
                0.8,
                vec![osaka.place(), kyoto.place()],
            ),
        ],
    );

    HeatInput {
        window,
        docs,
        keywords,
        baseline: baseline(vec![
            flat_baseline(tokyo.place(), 5.0, 2.0),
            flat_baseline(osaka.place(), 5.0, 2.0),
            flat_baseline(kyoto.place(), 5.0, 2.0),
        ]),
        provenance: ProvenanceInput::default(),
    }
}

/// 平缓场景：三城报道量都贴近基线（|z| ≤ 0.5），全部判为持续。
pub fn steady() -> HeatInput {
    let window = window();
    let berlin = PlaceSpec::new(0, 2_950_159, "Berlin", "柏林", 52.52, 13.405);
    let paris = PlaceSpec::new(1, 2_988_507, "Paris", "巴黎", 48.8566, 2.3522);
    let madrid = PlaceSpec::new(2, 3_117_735, "Madrid", "马德里", 40.4168, -3.7038);

    let mut docs = Vec::new();
    docs.extend(docs_for(&berlin, 10, 3, &window));
    docs.extend(docs_for(&paris, 11, 2, &window));
    docs.extend(docs_for(&madrid, 9, 4, &window));

    let keywords = keyword_set(
        &window,
        vec![
            keyword(
                "election",
                Lang::En,
                24,
                18,
                0.62,
                1.2,
                vec![berlin.place(), paris.place(), madrid.place()],
            ),
            keyword(
                "政策",
                Lang::Zh,
                12,
                9,
                0.55,
                0.9,
                vec![berlin.place(), paris.place()],
            ),
            keyword(
                "economy",
                Lang::En,
                9,
                7,
                0.41,
                0.6,
                vec![paris.place(), madrid.place()],
            ),
        ],
    );

    HeatInput {
        window,
        docs,
        keywords,
        baseline: baseline(vec![
            flat_baseline(berlin.place(), 10.0, 2.0),
            flat_baseline(paris.place(), 10.0, 2.0),
            flat_baseline(madrid.place(), 10.0, 2.0),
        ]),
        provenance: ProvenanceInput::default(),
    }
}

/// 迁移场景：12 个城市，前 10 名成员整体换血；旧热点掉出、新地点进入。
///
/// 上一窗口排名显式为 `Place00..Place11`，前 10 为 `Place00..Place09`；
/// 当前报道量让 `Place10`、`Place11` 跃进前 10，把 `Place08`、`Place09` 挤出，
/// 四个地点因此判为 `Migrated`，其余保持 `Sustained`。
pub fn migration() -> HeatInput {
    let window = window();
    let places: Vec<PlaceSpec> = (0..12)
        .map(|index| {
            let id = 1_000_000 + index as i64;
            let name_en = format!("Place{index:02}");
            let name_zh = format!("地点{index:02}");
            PlaceSpec::new(
                index,
                id,
                &name_en,
                &name_zh,
                10.0 + index as f32,
                20.0 + index as f32,
            )
        })
        .collect();

    let mut docs = Vec::new();
    for spec in &places {
        let count = match spec.index {
            0..=9 => 8,
            10 => 10,
            _ => 9,
        };
        docs.extend(docs_for(spec, count, 1, &window));
    }

    let keywords = keyword_set(
        &window,
        vec![keyword(
            "development",
            Lang::En,
            99,
            99,
            0.5,
            1.0,
            places.iter().map(PlaceSpec::place).collect(),
        )],
    );

    let baseline = baseline(
        places
            .iter()
            .map(|spec| {
                let mean = match spec.index {
                    0..=9 => 10.0,
                    10 => 8.0,
                    _ => 7.0,
                };
                flat_baseline(spec.place(), mean, 3.0)
            })
            .collect(),
    );

    HeatInput {
        window,
        docs,
        keywords,
        baseline,
        provenance: ProvenanceInput::default(),
    }
}
