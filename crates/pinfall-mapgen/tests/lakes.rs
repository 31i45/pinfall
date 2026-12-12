//! 湖泊扣除的回归断言。
//!
//! 三件事必须同时成立：
//! 1. 大面积湖泊在 1° 与 0.5° 档都是水域——湖格不再被算成国家陆地；
//! 2. 扣湖只减少陆地格，不会凭空造出陆地（与扣湖前的实测值比较）；
//! 3. 扣湖没有破坏既有契约：237/237 国家仍至少一格、陆地占比仍在
//!    `[0.28, 0.31]`、资产仍低于 400 KiB、6 城 + 3 岛金样仍通过（`verify_assets`）。

use std::path::PathBuf;

use pinfall_mapgen::{LAND_FRACTION_MAX, LAND_FRACTION_MIN, MAX_ASSET_BYTES, read_assets};
use pinfall_types::grid::{COUNTRY_BASE, GridLevel, SEA};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 扣湖前的陆地格数（档位、格数）。本次改动前的实测值，用来断言扣湖「只减不增」。
const LAND_CELLS_BEFORE_LAKES: [(u16, u32); 2] = [(1_000, 22_611), (500, 88_905)];

/// 必须为水域的坐标（纬度、经度、名称）。
///
/// 五大湖取的是 1° 与 0.5° 两档陆地覆盖率都低于 25% 的格子：
/// 苏必利尔湖北部、密歇根湖北部、休伦湖（乔治亚湾一带）。紧邻的 (-84, 45)
/// 格在 1° 档有 61% 陆地（密歇根半岛下半岛），按 25% 阈值仍判为陆地，
/// 因此不作为水域断言点。里海在 1:50m `admin_0_countries` 里本就不是国家多边形
/// 的一部分，两档都是水域，保留它是为了锁住「大面积内海不回到陆地」。
const WATER_POINTS: [(f32, f32, &str); 5] = [
    (48.5, -87.5, "苏必利尔湖"),
    (45.5, -86.5, "密歇根湖北部"),
    (44.5, -82.5, "休伦湖"),
    (-0.5, 32.5, "维多利亚湖"),
    (42.0, 51.0, "里海"),
];

fn levels() -> (Vec<GridLevel>, usize) {
    let (asset, meta) = read_assets(&workspace_root()).expect("读取已提交资产");
    (asset.levels, meta.countries.len())
}

#[test]
fn major_lakes_are_water_in_both_levels() {
    let (levels, _) = levels();
    assert_eq!(levels.len(), 2, "资产必须仍是两档");
    for level in &levels {
        for (lat, lon, name) in WATER_POINTS {
            let (x, y) = level.cell_at(lat, lon).expect("坐标在网格内");
            assert!(
                !level.is_land(x, y).expect("合法坐标"),
                "{}‰ 档 {} ({lat}, {lon}) 应为水域，实际格 ({x}, {y}) 是陆地",
                level.cell_deg_milli,
                name
            );
            assert_eq!(
                level.country_index(x, y).expect("合法坐标"),
                SEA,
                "{}‰ 档 {} ({lat}, {lon}) 的 country_idx 必须是海洋值",
                level.cell_deg_milli,
                name
            );
        }
    }
}

#[test]
fn lake_carving_only_removes_land_cells() {
    let (levels, _) = levels();
    for level in &levels {
        let before = LAND_CELLS_BEFORE_LAKES
            .iter()
            .find(|(cell_deg_milli, _)| *cell_deg_milli == level.cell_deg_milli)
            .map(|(_, land)| *land)
            .expect("档位必须有扣湖前的基线");
        let land = level
            .country_idx
            .iter()
            .filter(|value| **value != SEA)
            .count() as u32;
        assert!(
            land < before,
            "{}‰ 档陆地 {land} 格，扣湖前为 {before} 格：湖泊必须真的扣掉了陆地",
            level.cell_deg_milli
        );
        // 扣湖幅度必须有意义（不是只掉一两格），且不能把陆地整体抹掉。
        assert!(
            before - land >= 10 && land * 100 > before * 99,
            "{}‰ 档扣湖幅度异常：{before} → {land}",
            level.cell_deg_milli
        );
    }
}

#[test]
fn every_country_still_visible_after_lakes() {
    let (levels, country_count) = levels();
    assert_eq!(country_count, 237, "国家表项数");
    for level in &levels {
        let mut cells = vec![0u32; country_count];
        for value in &level.country_idx {
            if *value < COUNTRY_BASE {
                continue;
            }
            let index = usize::from(*value - COUNTRY_BASE);
            assert!(
                index < country_count,
                "{}‰ 档 country_idx={value} 超出国家表 {country_count} 项",
                level.cell_deg_milli
            );
            cells[index] += 1;
        }
        let invisible: Vec<usize> = cells
            .iter()
            .enumerate()
            .filter(|(_, count)| **count == 0)
            .map(|(index, _)| index)
            .collect();
        assert!(
            invisible.is_empty(),
            "{}‰ 档有 {}/{} 个国家整国不可见（国家表下标 {:?}）：扣湖后最小可见性必须仍然补齐每一国",
            level.cell_deg_milli,
            invisible.len(),
            country_count,
            invisible
        );
    }
}

#[test]
fn contract_thresholds_survive_lake_carving() {
    let (asset, meta) = read_assets(&workspace_root()).expect("读取已提交资产");
    let report = pinfall_mapgen::verify_assets(&asset, &meta)
        .expect("扣湖后的资产必须仍通过全部资产校验（含 6 城 + 3 岛金样）");
    assert!(report.asset_bytes <= MAX_ASSET_BYTES);
    for level in &report.levels {
        assert!(
            (LAND_FRACTION_MIN..=LAND_FRACTION_MAX).contains(&level.area_fraction),
            "{}‰ 档面积加权陆地占比 {:.4} 越界",
            level.cell_deg_milli,
            level.area_fraction
        );
        assert_eq!(
            level.isolated_land, 0,
            "{}‰ 档孤立陆地格",
            level.cell_deg_milli
        );
        assert_eq!(
            level.isolated_sea, 0,
            "{}‰ 档孤立海格",
            level.cell_deg_milli
        );
    }
}
