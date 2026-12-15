//! 金样逐字节一致性与输入顺序无关性。

use std::fs;
use std::path::PathBuf;

use chrono::{TimeZone, Utc};
use pinfall_heat::{compute, scenarios};
use pinfall_types::{
    Baseline, ComponentKey, Granularity, HeatInput, HotState, KeywordSet, Normalization,
    StateBasis, Trend, Window, to_canonical_json, to_canonical_json_pretty,
};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/heat")
        .join(format!("{name}.json"))
}

fn render(input: &HeatInput) -> String {
    let config = scenarios::config();
    let field = compute(input, &config).expect("场景必须可计算");
    let json = to_canonical_json_pretty(&field).expect("序列化必须成功");
    format!("{json}\n")
}

fn golden(name: &str) -> String {
    fs::read_to_string(fixture_path(name)).unwrap_or_else(|err| {
        panic!(
            "读取金样 {} 失败：{err}；请先运行 cargo run -p pinfall-heat --example gen_heat_fixtures",
            fixture_path(name).display()
        )
    })
}

#[test]
fn scenarios_match_golden_bytes() {
    let cases = [
        ("erupt", scenarios::erupting()),
        ("steady", scenarios::steady()),
        ("migration", scenarios::migration()),
    ];
    for (name, input) in cases {
        assert_eq!(
            render(&input),
            golden(name),
            "场景 {name} 与金样不一致，请审阅算法改动后重新生成金样"
        );
    }
}

#[test]
fn repeated_runs_are_byte_identical() {
    let config = scenarios::config();
    for input in [
        scenarios::erupting(),
        scenarios::steady(),
        scenarios::migration(),
    ] {
        let first = compute(&input, &config).expect("首次计算");
        let second = compute(&input, &config).expect("重复计算");
        assert_eq!(
            to_canonical_json(&first).expect("序列化"),
            to_canonical_json(&second).expect("序列化")
        );
    }
}

#[test]
fn document_order_does_not_affect_output() {
    let config = scenarios::config();
    for mut input in [
        scenarios::erupting(),
        scenarios::steady(),
        scenarios::migration(),
    ] {
        let reference = compute(&input, &config).expect("正序计算");
        input.docs.reverse();
        let reversed = compute(&input, &config).expect("倒序计算");
        assert_eq!(
            to_canonical_json(&reference).expect("序列化"),
            to_canonical_json(&reversed).expect("序列化")
        );
    }
}

#[test]
fn zero_variance_increase_is_an_upward_eruption() {
    let mut input = scenarios::erupting();
    input.baseline.per_place[0].1.std_coverage = 0.0;
    let config = scenarios::config();
    let field = compute(&input, &config).expect("零方差场景可计算");
    let tokyo = field
        .cells
        .iter()
        .find(|cell| cell.name_en == "Tokyo")
        .expect("东京在场");
    assert_eq!(tokyo.breakdown.velocity_z, config.state.erupt_z);
    assert_eq!(tokyo.state, HotState::Erupting);
    assert_eq!(tokyo.trend, Trend::Up);
}

#[test]
fn migration_uses_the_exact_previous_window_ranking() {
    let field = compute(&scenarios::migration(), &scenarios::config()).expect("迁移场景可计算");
    let mut migrated = field
        .cells
        .iter()
        .filter(|cell| cell.state == HotState::Migrated)
        .map(|cell| cell.name_en.as_str())
        .collect::<Vec<_>>();
    migrated.sort_unstable();
    assert_eq!(migrated, vec!["Place08", "Place09", "Place10", "Place11"]);
}

#[test]
fn empty_input_returns_valid_empty_field() {
    let end = Utc
        .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
        .single()
        .expect("固定时刻");
    let window = Window::ending_at(end, Granularity::Day).expect("固定窗口");
    let input = HeatInput {
        window: window.clone(),
        docs: Vec::new(),
        keywords: KeywordSet::empty(window),
        baseline: Baseline::default(),
        provenance: pinfall_types::ProvenanceInput::default(),
    };
    let field = compute(&input, &scenarios::config()).expect("空输入不是错误");
    field.validate().expect("空场必须合法");
    assert!(field.cells.is_empty());
    assert!(field.keywords.is_empty());
}

#[test]
fn concentration_uses_place_local_keyword_frequencies() {
    let mut input = scenarios::steady();
    input.keywords.keywords.truncate(2);
    let berlin = input.keywords.keywords[0].places[0].clone();
    let paris = input.keywords.keywords[0].places[1].clone();
    input.keywords.place_tf = vec![
        vec![(berlin.clone(), 7), (paris.clone(), 1)],
        vec![(berlin.clone(), 1), (paris.clone(), 3)],
    ];

    let field = compute(&input, &scenarios::config()).expect("地点局部词频场景可计算");
    let concentration = |name: &str| {
        field
            .cells
            .iter()
            .find(|cell| cell.name_en == name)
            .unwrap_or_else(|| panic!("{name} 必须在场"))
            .breakdown
            .concentration_raw
    };
    assert_eq!(concentration("Berlin"), 0.875);
    assert_eq!(concentration("Paris"), 0.75);
}

#[test]
fn missing_local_counts_fall_back_to_sources_not_global_tf() {
    let mut input = scenarios::steady();
    input.keywords.place_tf.clear();

    let field = compute(&input, &scenarios::config()).expect("无局部统计场景可计算");
    let berlin = field
        .cells
        .iter()
        .find(|cell| cell.name_en == "Berlin")
        .expect("柏林在场");
    assert_eq!(berlin.breakdown.concentration_raw, 0.4);
}

fn cell_named<'a>(field: &'a pinfall_types::HeatField, name: &str) -> &'a pinfall_types::HeatCell {
    field
        .cells
        .iter()
        .find(|cell| cell.name_en == name)
        .unwrap_or_else(|| panic!("{name} 必须在场"))
}

#[test]
fn first_appearance_is_new_not_erupting() {
    let mut input = scenarios::erupting();
    let tokyo = cell_named(
        &compute(&input, &scenarios::config()).expect("基准"),
        "Tokyo",
    )
    .place
    .clone();
    input
        .baseline
        .per_place
        .retain(|(place, _)| place != &tokyo);
    input
        .baseline
        .previous_ranking
        .retain(|place| place != &tokyo);

    let field = compute(&input, &scenarios::config()).expect("首次出现场景可计算");
    let cell = cell_named(&field, "Tokyo");
    assert_eq!(cell.state, HotState::New);
    assert_eq!(cell.baseline.state_basis, StateBasis::NoHistory);
    assert_eq!(cell.baseline.history_windows(), 0);
    assert!(cell.baseline.z_saturated);
    assert_ne!(cell.state, HotState::Erupting);
}

#[test]
fn zero_variance_history_is_event_only() {
    let mut input = scenarios::erupting();
    input.baseline.per_place[0].1.std_coverage = 0.0;
    input.baseline.per_place[0].1.zero_windows = 0;
    let field = compute(&input, &scenarios::config()).expect("零方差场景可计算");
    let tokyo = cell_named(&field, "Tokyo");
    assert_eq!(tokyo.baseline.state_basis, StateBasis::EventOnly);
    assert!(tokyo.baseline.z_saturated);
}

#[test]
fn month_window_with_thin_history_cannot_be_significant() {
    let window = Window::ending_at(
        Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0)
            .single()
            .expect("固定时刻"),
        Granularity::Month,
    )
    .expect("合法月窗口");
    let mut input = scenarios::erupting();
    input.window = window;
    input.baseline = Baseline {
        requested_windows: 8,
        window_samples: 2,
        previous_ranking: input.baseline.previous_ranking.clone(),
        per_place: input
            .baseline
            .per_place
            .iter()
            .map(|(place, stats)| {
                (
                    place.clone(),
                    pinfall_types::PlaceBaseline {
                        mean_coverage: stats.mean_coverage,
                        std_coverage: stats.std_coverage,
                        samples: 2,
                        zero_windows: 0,
                    },
                )
            })
            .collect(),
    };

    let field = compute(&input, &scenarios::config()).expect("月窗口场景可计算");
    let tokyo = cell_named(&field, "Tokyo");
    assert_eq!(tokyo.baseline.state_basis, StateBasis::ThinHistory);
    assert_ne!(tokyo.state, HotState::Erupting);
    assert_eq!(field.provenance.baseline_windows, 2);
    assert_eq!(field.provenance.min_history_windows, 6);
    assert!(!field.provenance.sustained_windows_reachable);
}

#[test]
fn all_three_normalizations_are_supported_and_recorded() {
    let input = scenarios::steady();
    for kind in [
        Normalization::MinMax,
        Normalization::Rank,
        Normalization::Log,
    ] {
        let mut config = scenarios::config();
        config.normalization.kind = kind;
        let field = compute(&input, &config).expect("归一化模式必须可计算");
        assert_eq!(field.provenance.normalization, kind);
        assert!(
            field
                .cells
                .iter()
                .all(|cell| (0.0..=1.0).contains(&cell.heat))
        );
        // 报道数最多的巴黎在各模式下热度都不低于最少者。
        let paris = cell_named(&field, "Paris").heat;
        let madrid = cell_named(&field, "Madrid").heat;
        assert!(paris >= madrid, "{kind:?}: Paris {paris} < Madrid {madrid}");
    }
}

#[test]
fn raw_score_is_comparable_across_windows_while_heat_is_not() {
    let config = scenarios::config();
    let base = compute(&scenarios::erupting(), &config).expect("基准场景");
    let tokyo_raw = cell_named(&base, "Tokyo").raw_score;

    let mut louder = scenarios::erupting();
    for doc in &mut louder.docs {
        doc.doc.title.push('!');
    }
    // 给大阪追加 200 篇报道：东京的窗口内热度被压缩，但绝对强度不变。
    for index in 0..200 {
        let mut extra = louder.docs[0].clone();
        let url = format!("https://tokyo-extra.example/{index}");
        extra.doc.id = pinfall_types::DocId::from_url(&url);
        extra.doc.canonical_url = url;
        extra.places[0].place = cell_named(&base, "Osaka").place.clone();
        extra.places[0].name_en = "Osaka".to_owned();
        louder.docs.push(extra);
    }

    let field = compute(&louder, &config).expect("加压场景可计算");
    assert_eq!(cell_named(&field, "Tokyo").raw_score, tokyo_raw);
    assert!(
        cell_named(&field, "Tokyo").heat < 1.0,
        "heat 仍是窗口内展示量，会被更多报道的地点压下去"
    );
    assert!(
        cell_named(&field, "Osaka").raw_score > cell_named(&field, "Tokyo").raw_score,
        "绝对强度按报道数落地"
    );
}

#[test]
fn constant_recency_is_marked_degenerate() {
    let mut input = scenarios::erupting();
    let start = input.window.start_utc;
    for doc in &mut input.docs {
        doc.doc.published_at = Some(start);
    }
    let field = compute(&input, &scenarios::config()).expect("批次时间场景可计算");
    for cell in &field.cells {
        assert!(
            cell.degenerate_components.contains(&ComponentKey::Recency),
            "{} 的 recency 在批次时间下恒定，必须被标注",
            cell.name_en
        );
    }
}
