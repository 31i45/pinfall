//! 已提交资产的回归测试：契约样例、校验门槛与体积门禁。

use std::path::PathBuf;

use pinfall_mapgen::{
    CITIES, LAND_FRACTION_MAX, LAND_FRACTION_MIN, MAX_ASSET_BYTES, read_assets, verify_assets,
};
use pinfall_types::grid::{GRID_VERSION, GridAsset};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn fixture_sample_decodes_under_contract() {
    let bytes = std::fs::read(workspace_root().join("fixtures/world.grid.sample.bin"))
        .expect("读取契约样例");
    let asset = GridAsset::decode(&bytes).expect("解码契约样例");
    assert_eq!(asset.version, GRID_VERSION);
    assert_eq!(asset.levels.len(), 1);
    assert_eq!((asset.levels[0].width, asset.levels[0].height), (36, 18));
    assert_eq!(asset.levels[0].cell_deg_milli, 10_000);
    // 契约要求 encode(decode(x)) == x。
    assert_eq!(asset.encode().expect("重编码"), bytes);
}

#[test]
fn committed_asset_passes_full_verification() {
    let (asset, meta) = read_assets(&workspace_root()).expect("读取已提交资产");
    assert_eq!(asset.levels.len(), 2);
    assert_eq!(asset.levels[0].cell_deg_milli, 1_000);
    assert_eq!(asset.levels[1].cell_deg_milli, 500);

    let report = verify_assets(&asset, &meta).expect("已提交资产必须通过全部校验");
    assert_eq!(report.levels.len(), 2);
    assert_eq!(report.country_count, meta.countries.len());
    for level in &report.levels {
        assert!(
            (LAND_FRACTION_MIN..=LAND_FRACTION_MAX).contains(&level.area_fraction),
            "{}‰ 档面积加权陆地占比 {:.4} 越界",
            level.cell_deg_milli,
            level.area_fraction
        );
        assert_eq!(
            level.isolated_land, 0,
            "{}‰ 档存在孤立陆地格",
            level.cell_deg_milli
        );
        assert_eq!(
            level.isolated_sea, 0,
            "{}‰ 档存在孤立海格",
            level.cell_deg_milli
        );
        assert_eq!(level.cities.len(), CITIES.len());
        assert!(
            level.cities.iter().all(|city| city.ok),
            "{}‰ 档存在城市未命中",
            level.cell_deg_milli
        );
        assert!(
            level.islands.iter().all(|(_, _, count)| *count > 0),
            "{}‰ 档存在空岛屿",
            level.cell_deg_milli
        );
    }
}

#[test]
fn committed_asset_is_compact_and_well_formed() {
    let (asset, meta) = read_assets(&workspace_root()).expect("读取已提交资产");
    let bytes = asset.encode().expect("编码资产");
    assert!(
        bytes.len() <= MAX_ASSET_BYTES,
        "资产 {} B 超过 {} B 门禁",
        bytes.len(),
        MAX_ASSET_BYTES
    );
    // 1° 档（默认点阵）自身远小于门禁，给未来扩展留出空间。
    let coarse_payload = asset.levels[0].land.len() + asset.levels[0].country_idx.len();
    assert!(
        coarse_payload * 4 <= MAX_ASSET_BYTES,
        "1° 档载荷 {coarse_payload} B"
    );

    assert!(
        meta.countries.len() < 250,
        "国家表 {} 项",
        meta.countries.len()
    );
    assert!(meta.countries.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(
        meta.countries
            .iter()
            .all(|code| { code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_uppercase()) })
    );
    for level in &asset.levels {
        let expected = (
            360_000 / u32::from(level.cell_deg_milli),
            180_000 / u32::from(level.cell_deg_milli),
        );
        assert_eq!(
            (u32::from(level.width), u32::from(level.height)),
            expected,
            "{}‰ 档尺寸不符",
            level.cell_deg_milli
        );
    }
    // 显示宽度选档：窄屏用 1°，宽屏用 0.5°。
    assert_eq!(asset.level_for_width(360.0).cell_deg_milli, 1_000);
    assert_eq!(asset.level_for_width(1_440.0).cell_deg_milli, 500);
}

#[test]
fn meta_records_source_provenance_and_license() {
    let (_, meta) = read_assets(&workspace_root()).expect("读取已提交资产");
    assert_eq!(meta.version, GRID_VERSION);
    assert!(meta.source.contains(pinfall_mapgen::SOURCE_URL));
    assert!(meta.source.contains(pinfall_mapgen::SOURCE_SHA256));
    assert!(meta.source.contains(pinfall_mapgen::SOURCE_VERSION));
    assert!(meta.license.contains("Public Domain"));
    assert_eq!(
        meta.levels
            .iter()
            .map(|level| level.cell_deg_milli)
            .collect::<Vec<_>>(),
        vec![1_000, 500]
    );
}
