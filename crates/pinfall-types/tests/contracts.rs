//! S0 契约门禁：夹具必须可解析、可校验，且重新序列化后字节一致。

use pinfall_types::{
    AlgoVersion, COUNTRY_BASE, CityId, CountryCode, Error, GRID_VERSION, GridAsset, GridLevel,
    HeatConfig, HeatField, HotState, LAND_NO_COUNTRY, PlaceId,
};

#[test]
fn heatfield_fixture_is_canonical_and_valid() {
    let raw = include_str!("../../../fixtures/heatfield.sample.json");
    let field: HeatField = serde_json::from_str(raw).expect("夹具必须可解析为 HeatField v2");
    field.validate().expect("夹具必须通过全量校验");

    let reserialized = pinfall_types::to_canonical_json_pretty(&field).expect("重新序列化");
    assert_eq!(
        reserialized.trim_end(),
        raw.trim_end(),
        "夹具必须是 canonical JSON：字段顺序与 4 位小数不得漂移"
    );
    assert_eq!(field.algo_version, AlgoVersion::current().to_string());
    assert_eq!(field.schema, HeatField::SCHEMA);
    assert_eq!(HeatField::SCHEMA, 2);
}

#[test]
fn unknown_state_roundtrips_through_canonical_json() {
    let raw = include_str!("../../../fixtures/heatfield.sample.json");
    let mut field: HeatField = serde_json::from_str(raw).expect("夹具可解析");
    field.cells[0].state = HotState::Unknown;

    let json = pinfall_types::to_canonical_json(&field).expect("序列化 unknown");
    assert!(json.contains("\"state\":\"unknown\""), "{json}");
    let decoded: HeatField = serde_json::from_str(&json).expect("反序列化 unknown");
    assert_eq!(decoded, field);
    decoded.validate().expect("unknown 快照必须合法");
}

#[test]
fn schema_v1_snapshot_is_explicitly_rejected() {
    let raw = include_str!("../../../fixtures/heatfield.sample.json");
    let mut value: serde_json::Value = serde_json::from_str(raw).expect("夹具可解析");
    value["schema"] = serde_json::Value::from(1);
    let field: HeatField = serde_json::from_value(value).expect("v1 的已知枚举仍可解析");

    assert!(matches!(
        field.validate(),
        Err(Error::UnsupportedSchema {
            found: 1,
            supported: 2
        })
    ));
}

#[test]
fn excessive_json_precision_is_rejected_before_narrowing() {
    let raw = include_str!("../../../fixtures/heatfield.sample.json");
    for invalid in [0.423_456, 0.420_000_001] {
        let mut value: serde_json::Value = serde_json::from_str(raw).expect("夹具可解析");
        value["cells"][0]["breakdown"]["concentration_raw"] = serde_json::Value::from(invalid);
        let error = serde_json::from_value::<HeatField>(value)
            .expect_err("任何超出四位小数的 JSON 数值都必须在收窄前拒绝");
        assert!(error.to_string().contains("NotQuantized"), "{error}");
    }
}

#[test]
fn grid_fixture_roundtrips_and_marks_known_places() {
    let bytes = include_bytes!("../../../fixtures/world.grid.sample.bin");
    let asset = GridAsset::decode(bytes).expect("夹具必须可解码");
    asset.validate().expect("夹具必须通过结构校验");
    assert_eq!(asset.version, GRID_VERSION);
    assert_eq!(
        asset.encode().expect("重新编码").as_slice(),
        bytes,
        "解码再编码必须字节一致"
    );

    let level: &GridLevel = asset.level_with_cell_deg(10_000).expect("样例含 10° 档");
    let (x, y) = level.cell_at(35.6895, 139.6917).expect("东京在网格内");
    assert!(level.is_land(x, y).expect("合法坐标"));
    assert_eq!(
        level.country_index(x, y).expect("合法坐标"),
        COUNTRY_BASE,
        "东京格必须标注为国家表首项"
    );

    let (x, y) = level.cell_at(-33.8688, 151.2093).expect("悉尼在网格内");
    assert_eq!(
        level.country_index(x, y).expect("合法坐标"),
        COUNTRY_BASE + 3
    );

    let (x, y) = level.cell_at(0.0, -140.0).expect("太平洋在网格内");
    assert!(!level.is_land(x, y).expect("合法坐标"));
}

#[test]
fn landing_without_country_stays_neutral() {
    let bytes = include_bytes!("../../../fixtures/world.grid.sample.bin");
    let asset = GridAsset::decode(bytes).expect("夹具必须可解码");
    let level = asset.level_with_cell_deg(10_000).expect("样例含 10° 档");
    let (x, y) = level.cell_at(52.0, 20.0).expect("东欧在网格内");
    assert_eq!(
        level.country_index(x, y).expect("合法坐标"),
        LAND_NO_COUNTRY,
        "未标注国家的陆地必须是 LAND_NO_COUNTRY"
    );
}

#[test]
fn embedded_heat_config_is_valid() {
    let config = HeatConfig::load_embedded().expect("内嵌配置必须合法");
    assert_eq!(config.baseline_days, 28);
    assert_eq!(config.state.top_k, 10);
}

#[test]
fn sample_places_are_stable_ids() {
    let tokyo = PlaceId::City(CityId::new(1850147).expect("合法城市"));
    let japan = PlaceId::Country(CountryCode::new("JP").expect("合法国家"));
    assert_ne!(tokyo, japan);
    assert_eq!(tokyo.display_token(), "city:1850147");
    assert_eq!(japan.display_token(), "country:JP");
}

#[test]
fn digest_is_reproducible() {
    let raw = include_str!("../../../fixtures/heatfield.sample.json");
    let field: HeatField = serde_json::from_str(raw).expect("夹具可解析");
    let first = pinfall_types::canonical_digest(&field).expect("摘要");
    let second = pinfall_types::canonical_digest(&field).expect("摘要");
    assert_eq!(first, second);
    assert_eq!(first.len(), 64);
}
