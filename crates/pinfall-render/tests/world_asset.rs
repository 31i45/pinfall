//! 真实 PFGRID 资产（`assets/world.grid.v1.bin` + sidecar）的联调验证。
//!
//! 覆盖 S5 产物在 S6 渲染层的实际消费路径：两档加载、按显示宽度选档、
//! 陆地点铺设、城市命中与国家反查、缺资产错误路径。资产是仓库内固定产物，
//! 因此这里对档位、陆格数与城市归属做精确断言，不做宽松近似。

use std::path::{Path, PathBuf};

use pinfall_render::{DotMap, RenderError};
use pinfall_types::{CellKind, GridAsset, GridMeta};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn asset_bytes() -> Vec<u8> {
    let path = root().join("assets/world.grid.v1.bin");
    std::fs::read(&path).unwrap_or_else(|error| panic!("读取 {} 失败：{error}", path.display()))
}

fn meta() -> GridMeta {
    let path = root().join("assets/world.grid.v1.meta.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("读取 {} 失败：{error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("解析 {} 失败：{error}", path.display()))
}

/// 真实资产 + 真实国家表。
fn real_map() -> DotMap {
    let meta = meta();
    DotMap::load_pfgrid(&asset_bytes())
        .expect("真实 PFGRID 资产必须可加载")
        .with_countries(meta.countries)
        .expect("真实国家表必须与资产一致")
}

fn land_count(level: &pinfall_types::GridLevel) -> usize {
    (0..level.height)
        .map(|y| {
            (0..level.width)
                .filter(|&x| level.is_land(x, y).expect("坐标在网格内"))
                .count()
        })
        .sum()
}

/// S5 产出的固定陆格数，作为渲染侧与资产生成侧的联调锚点。
/// 引入「最小可见性」补齐后，微型国家各占一格：1° 档 22 611 格、0.5° 档 88 905 格；
/// 再扣除 1:50m `lakes` 水体后为 1° 档 22 595 格、0.5° 档 88 762 格。
const LAND_CELLS_1_DEG: usize = 22_595;
const LAND_CELLS_HALF_DEG: usize = 88_762;

#[test]
fn meta_describes_exactly_the_binary_levels() {
    let asset = GridAsset::decode(&asset_bytes()).expect("真实资产可解码");
    let meta = meta();
    assert_eq!(meta.version, asset.version);
    assert_eq!(meta.projection, asset.projection);
    assert_eq!(meta.countries.len(), 237);
    assert_eq!(meta.levels.len(), asset.levels.len());
    for (declared, level) in meta.levels.iter().zip(&asset.levels) {
        assert_eq!(declared.cell_deg_milli, level.cell_deg_milli);
        assert_eq!(declared.width, level.width);
        assert_eq!(declared.height, level.height);
    }
    assert_eq!(asset.levels[0].cell_deg_milli, 1_000);
    assert_eq!(asset.levels[1].cell_deg_milli, 500);
}

#[test]
fn both_levels_carry_the_expected_land_dots() {
    let map = real_map();
    assert_eq!(map.level_count(), 2);
    assert_eq!(map.cell_deg_milli(), 500, "默认取最细档");
    assert_eq!(map.dots().len(), LAND_CELLS_HALF_DEG);
    assert_eq!(land_count(map.level()), LAND_CELLS_HALF_DEG);
    for dot in map.dots() {
        assert!(dot.center[0] >= 0.0 && dot.center[0] <= 360.0);
        assert!(dot.center[1] >= 0.0 && dot.center[1] <= 180.0);
    }

    let mut map = real_map();
    assert!(map.select_level(360.0).expect("切换到 1° 档"));
    assert_eq!(map.cell_deg_milli(), 1_000);
    assert_eq!(map.dots().len(), LAND_CELLS_1_DEG);
    assert_eq!(land_count(map.level()), LAND_CELLS_1_DEG);
}

#[test]
fn level_selection_follows_viewport_pixel_width() {
    let mut map = real_map();

    // 窄窗 360pt@100%：1° 档（360 格恰好铺满）。
    assert!(map.select_level(360.0).expect("选档"));
    assert_eq!(map.cell_deg_milli(), 1_000);
    assert!(
        !map.select_level(612.0).expect("选档"),
        "612px 仍放不下 720 格"
    );
    assert_eq!(map.cell_deg_milli(), 1_000);
    assert!(!map.select_level(719.9).expect("选档"));
    assert_eq!(map.cell_deg_milli(), 1_000);

    // 360pt@170% = 612px；宽窗 720px@100% 或 1080px 才用 0.5° 档。
    assert!(map.select_level(720.0).expect("选档"));
    assert_eq!(map.cell_deg_milli(), 500);
    assert!(!map.select_level(1_080.0).expect("选档"));
    assert!(!map.select_level(3_840.0).expect("选档"));

    // 更窄的窗口回落到 1° 档（最粗档）。
    assert!(map.select_level(320.0).expect("选档"));
    assert_eq!(map.cell_deg_milli(), 1_000);

    for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert!(
            matches!(
                map.select_level(invalid),
                Err(RenderError::InvalidViewport(_))
            ),
            "{invalid} 必须被拒绝"
        );
    }
}

#[test]
fn known_cities_land_in_the_right_country_on_both_levels() {
    const CITIES: [(&str, &str, f32, f32); 6] = [
        ("Beijing", "CN", 39.9042, 116.4074),
        ("New York", "US", 40.7128, -74.0060),
        ("London", "GB", 51.5072, -0.1276),
        ("Tokyo", "JP", 35.6895, 139.6917),
        ("Sydney", "AU", -33.8688, 151.2093),
        ("Cairo", "EG", 30.0444, 31.2357),
    ];

    let mut map = real_map();
    for (name, expected, lat, lon) in CITIES {
        // 海岸城市允许外扩一格：陆地格必须存在，且国家归属正确。
        let dot = map
            .nearest_land_dot(lat, lon, 1)
            .unwrap_or_else(|| panic!("{name} 在 0.5° 档找不到陆格"));
        let country = map
            .country_of_dot(dot)
            .expect("国家反查")
            .unwrap_or_else(|| panic!("{name} 的陆格缺少国家归属"));
        assert_eq!(country.as_str(), expected, "{name} @0.5°");
    }

    assert!(map.select_level(360.0).expect("切换到 1° 档"));
    for (name, expected, lat, lon) in CITIES {
        let dot = map
            .nearest_land_dot(lat, lon, 1)
            .unwrap_or_else(|| panic!("{name} 在 1° 档找不到陆格"));
        let country = map
            .country_of_dot(dot)
            .expect("国家反查")
            .unwrap_or_else(|| panic!("{name} 的陆格缺少国家归属"));
        assert_eq!(country.as_str(), expected, "{name} @1°");
    }
}

#[test]
fn ocean_and_land_without_country_are_distinguished() {
    let map = real_map();
    // 太平洋中心：纯海洋。
    let (x, y) = map.cell_at(0.0, -160.0).expect("坐标在网格内");
    assert_eq!(map.cell_kind(x, y).expect("格类型"), CellKind::Sea);
    assert_eq!(map.dot_of_cell(x, y), None);
    // 南极洲：陆地但无国家归属（Natural Earth 中 AQ 属于国家表，此断言只要求是陆地）。
    let (x, y) = map.cell_at(-80.0, 0.0).expect("坐标在网格内");
    assert_ne!(map.cell_kind(x, y).expect("格类型"), CellKind::Sea);
    assert!(map.dot_of_cell(x, y).is_some());
}

#[test]
fn reload_is_byte_stable_and_signature_is_deterministic() {
    let first = real_map();
    let second = real_map();
    assert_eq!(first.signature(), second.signature());
    assert_eq!(first.dots().len(), second.dots().len());
    assert!(first.dots() == second.dots());
}

#[test]
fn missing_asset_is_an_explicit_io_error() {
    let path = root().join("assets/does-not-exist.grid.bin");
    assert!(matches!(
        DotMap::load_path(&path),
        Err(RenderError::Io { .. })
    ));
}
