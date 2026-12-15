//! 生成夹具：`fixtures/heatfield.v3.sample.json` 与 `fixtures/world.grid.sample.bin`。
//!
//! 运行：`cargo run -p pinfall-types --example gen_fixtures`
//!
//! 夹具是确定性产物：同一份代码重复运行必须产出字节一致的文件。
//! `fixtures/heatfield.sample.json` 是冻结的 v2 金样，只作为「旧快照必须被拒绝」的
//! 用例保留，本示例不再写入它。

use chrono::{DateTime, TimeZone, Utc};
use pinfall_types::{
    AlgoVersion, Breakdown, COUNTRY_BASE, CellBaseline, CityId, CountryCode, GRID_VERSION,
    GridAsset, GridLevel, HeatCell, HeatField, HotState, KeywordSummary, Lang, Normalization,
    PlaceId, Projection, Provenance, StateBasis, TimeQualityDistribution, Trend, Window,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::create_dir_all(root.join("fixtures"))?;

    let heat = sample_heatfield()?;
    let heat_text = pinfall_types::to_canonical_json_pretty(&heat)? + "\n";
    std::fs::write(root.join("fixtures/heatfield.v3.sample.json"), &heat_text)?;

    let grid = sample_grid()?;
    let grid_bytes = grid.encode()?;
    std::fs::write(root.join("fixtures/world.grid.sample.bin"), &grid_bytes)?;

    println!("heatfield.v3.sample.json  {} 字节", heat_text.len());
    println!("world.grid.sample.bin  {} 字节", grid_bytes.len());
    Ok(())
}

fn at_utc(day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, day, 0, 0, 0)
        .single()
        .expect("固定时刻合法")
}

fn sample_heatfield() -> Result<HeatField, Box<dyn std::error::Error>> {
    let window = Window::ending_at(at_utc(11), pinfall_types::Granularity::Day)?;
    let tokyo = PlaceId::City(CityId::new(1850147)?);
    let london = PlaceId::City(CityId::new(2643743)?);
    let ukraine = PlaceId::Country(CountryCode::new("UA")?);

    let keywords = vec![
        KeywordSummary {
            term: "earthquake".to_owned(),
            lang: Lang::En,
            tf: 210,
            df: 168,
            tf_idf: 0.82,
            burst: 3.9,
            places: vec![tokyo.clone()],
        },
        KeywordSummary {
            term: "地震".to_owned(),
            lang: Lang::Zh,
            tf: 156,
            df: 141,
            tf_idf: 0.78,
            burst: 3.4,
            places: vec![tokyo.clone()],
        },
        KeywordSummary {
            term: "tsunami".to_owned(),
            lang: Lang::En,
            tf: 88,
            df: 74,
            tf_idf: 0.61,
            burst: 2.1,
            places: vec![tokyo.clone()],
        },
        KeywordSummary {
            term: "ceasefire".to_owned(),
            lang: Lang::En,
            tf: 64,
            df: 51,
            tf_idf: 0.52,
            burst: 1.4,
            places: vec![ukraine.clone()],
        },
        KeywordSummary {
            term: "停火".to_owned(),
            lang: Lang::Zh,
            tf: 42,
            df: 38,
            tf_idf: 0.47,
            burst: 1.1,
            places: vec![ukraine.clone()],
        },
    ];

    let cells = vec![
        HeatCell {
            place: tokyo,
            name_en: "Tokyo".to_owned(),
            name_zh: "东京".to_owned(),
            lat: 35.6895,
            lon: 139.6917,
            heat: 0.92,
            raw_score: 184.0,
            breakdown: Breakdown {
                coverage: 0.88,
                sources: 0.74,
                velocity: 0.96,
                recency: 0.91,
                concentration: 0.63,
                coverage_raw: 184,
                sources_raw: 37,
                velocity_z: 4.21,
                concentration_raw: 0.42,
            },
            baseline: CellBaseline {
                windows: 28,
                zero_windows: 2,
                mean_coverage: 118.0,
                std_coverage: 26.0,
                state_basis: StateBasis::Statistical,
                z_saturated: false,
            },
            degenerate_components: Vec::new(),
            top_keywords: vec![0, 1, 2],
            state: HotState::Erupting,
            trend: Trend::Up,
            doc_count: 184,
            independent_sources: 37,
        },
        HeatCell {
            place: ukraine,
            name_en: "Ukraine".to_owned(),
            name_zh: "乌克兰".to_owned(),
            lat: 49.0,
            lon: 32.0,
            heat: 0.74,
            raw_score: 96.0,
            breakdown: Breakdown {
                coverage: 0.69,
                sources: 0.58,
                velocity: 0.66,
                recency: 0.84,
                concentration: 0.51,
                coverage_raw: 96,
                sources_raw: 22,
                velocity_z: 1.83,
                concentration_raw: 0.33,
            },
            baseline: CellBaseline {
                windows: 28,
                zero_windows: 6,
                mean_coverage: 70.0,
                std_coverage: 12.0,
                state_basis: StateBasis::Statistical,
                z_saturated: false,
            },
            degenerate_components: Vec::new(),
            top_keywords: vec![3, 4],
            state: HotState::Heating,
            trend: Trend::Up,
            doc_count: 96,
            independent_sources: 22,
        },
        HeatCell {
            place: london,
            name_en: "London".to_owned(),
            name_zh: "伦敦".to_owned(),
            lat: 51.5074,
            lon: -0.1278,
            heat: 0.61,
            raw_score: 71.0,
            breakdown: Breakdown {
                coverage: 0.55,
                sources: 0.47,
                velocity: 0.32,
                recency: 0.71,
                concentration: 0.44,
                coverage_raw: 71,
                sources_raw: 18,
                velocity_z: -1.24,
                concentration_raw: 0.29,
            },
            baseline: CellBaseline {
                windows: 28,
                zero_windows: 0,
                mean_coverage: 62.0,
                std_coverage: 9.0,
                state_basis: StateBasis::Statistical,
                z_saturated: false,
            },
            degenerate_components: Vec::new(),
            top_keywords: vec![0],
            state: HotState::Cooling,
            trend: Trend::Down,
            doc_count: 71,
            independent_sources: 18,
        },
    ];

    let field = HeatField {
        schema: HeatField::SCHEMA,
        algo_version: AlgoVersion::current().to_string(),
        window,
        generated_at: at_utc(11),
        provenance: Provenance {
            input_documents: 401,
            publishers: 96,
            unanchored_documents: 12,
            deduplicated_documents: 7,
            gdelt_batches_observed: 92,
            gdelt_batches_expected: Some(96),
            normalization: Normalization::MinMax,
            time_quality: TimeQualityDistribution {
                precisely_published: 300,
                day_only: 80,
                batch_only: 21,
            },
            baseline_windows: 28,
            min_history_windows: 14,
            sustained_windows_reachable: true,
        },
        cells,
        keywords,
    };
    field.validate()?;
    Ok(field)
}

fn sample_grid() -> Result<GridAsset, Box<dyn std::error::Error>> {
    // 36×18、单格 10°，只用于 S6 早期开发；真实资产由 S5 从 Natural Earth 生成。
    let mut level = GridLevel::blank(36, 18, 10_000)?;
    let cell_deg = f64::from(level.cell_deg());

    for y in 0..level.height {
        for x in 0..level.width {
            let lat = 90.0 - (f64::from(y) + 0.5) * cell_deg;
            let lon = -180.0 + (f64::from(x) + 0.5) * cell_deg;
            if is_rough_land(lat, lon) {
                level.set_land(x, y)?;
            }
        }
    }

    // 四个已知城市格标注国家，供渲染与拾取测试使用。
    let marks = [
        (35.6895_f32, 139.6917_f32, COUNTRY_BASE), // 东京 → JP
        (51.5074, -0.1278, COUNTRY_BASE + 1),      // 伦敦 → GB
        (40.7128, -74.0060, COUNTRY_BASE + 2),     // 纽约 → US
        (-33.8688, 151.2093, COUNTRY_BASE + 3),    // 悉尼 → AU
    ];
    for (lat, lon, country) in marks {
        let (x, y) = level.cell_at(lat, lon).expect("城市坐标在网格内");
        level.set_country(x, y, country)?;
    }
    level.validate()?;

    let asset = GridAsset {
        version: GRID_VERSION,
        projection: Projection::Equirectangular,
        levels: vec![level],
    };
    asset.validate()?;
    Ok(asset)
}

fn is_rough_land(lat: f64, lon: f64) -> bool {
    const RECTS: [(f64, f64, f64, f64); 9] = [
        (-168.0, -52.0, 25.0, 72.0),   // 北美
        (-82.0, -35.0, -56.0, 12.0),   // 南美
        (-10.0, 40.0, 36.0, 71.0),     // 欧洲
        (-18.0, 52.0, -35.0, 37.0),    // 非洲
        (40.0, 180.0, 5.0, 75.0),      // 亚洲
        (68.0, 140.0, -10.0, 25.0),    // 南亚与东南亚
        (113.0, 154.0, -39.0, -11.0),  // 澳洲
        (-55.0, -20.0, 60.0, 84.0),    // 格陵兰
        (-180.0, 180.0, -90.0, -62.0), // 南极
    ];
    RECTS.iter().any(|(lon_min, lon_max, lat_min, lat_max)| {
        lon >= *lon_min && lon <= *lon_max && lat >= *lat_min && lat <= *lat_max
    })
}
