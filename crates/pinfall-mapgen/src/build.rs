//! 资产装配与读写：PFGRID v1 主文件 + sidecar 元数据。

use std::fs;
use std::path::{Path, PathBuf};

use pinfall_types::grid::{
    COUNTRY_BASE, GRID_VERSION, GridAsset, GridLevel, GridLevelMeta, GridMeta, Projection,
};

use crate::dataset::{Country, Dataset, Point};
use crate::error::{Error, Result};
use crate::raster::{downsample, rasterize_master};
use crate::source::{
    LAKES_NAME, LAKES_SHA256, LAKES_URL, LAKES_VERSION, LICENSE, SOURCE_NAME, SOURCE_SHA256,
    SOURCE_URL, SOURCE_VERSION,
};
use crate::water::WaterBodies;

/// 资产主文件（相对工作区根目录）。
pub const ASSET_FILE: &str = "assets/world.grid.v1.bin";
/// 元数据 sidecar（相对工作区根目录）。
pub const META_FILE: &str = "assets/world.grid.v1.meta.json";
/// 输出档位：1°（index-0 点阵默认）与 0.5°（高 DPI）。
pub const LEVEL_CELL_DEG_MILLI: [u16; 2] = [1_000, 500];

/// 主文件与 sidecar 的绝对路径。
pub fn assets_paths(root: &Path) -> (PathBuf, PathBuf) {
    (root.join(ASSET_FILE), root.join(META_FILE))
}

/// 由数据集与湖泊图层生成资产与元数据。
pub fn build_assets(dataset: &Dataset, lakes: &WaterBodies) -> Result<(GridAsset, GridMeta)> {
    let master = rasterize_master(dataset, lakes)?;
    let mut levels = Vec::with_capacity(LEVEL_CELL_DEG_MILLI.len());
    for cell_deg_milli in LEVEL_CELL_DEG_MILLI {
        let mut level = downsample(&master, cell_deg_milli)?;
        // 25% 阈值与盐/椒清理会把国土不足一格的微型国家整国抹掉；
        // 补齐最小可见格发生在清理之后，不改变任何已有的阈值判定结果。
        ensure_minimum_visibility(&mut level, dataset)?;
        levels.push(level);
    }
    let asset = GridAsset {
        version: GRID_VERSION,
        projection: Projection::Equirectangular,
        levels,
    };
    // 组装阶段再次走契约校验，避免把坏资产写盘。
    pinfall_types::grid::GridAsset::validate(&asset)?;
    let meta = GridMeta {
        version: asset.version,
        projection: asset.projection,
        source: format!(
            "{SOURCE_NAME} {SOURCE_VERSION} · {SOURCE_URL} · sha256:{SOURCE_SHA256} \
             · {LAKES_NAME} {LAKES_VERSION} · {LAKES_URL} · sha256:{LAKES_SHA256}"
        ),
        license: LICENSE.to_owned(),
        levels: asset
            .levels
            .iter()
            .map(|level| GridLevelMeta {
                cell_deg_milli: level.cell_deg_milli,
                width: level.width,
                height: level.height,
            })
            .collect(),
        countries: dataset.countries().to_vec(),
    };
    Ok((asset, meta))
}

/// 最小可见格向外搜索的环数（格）：0.5° 档为 1°，1° 档为 2°。
const VISIBILITY_SEARCH_RING: i32 = 2;

/// 让国家表里的每个 ISO2 在该档至少有一个属于本国的陆地格，返回补齐的国家数。
///
/// 优先使用数据源标注点（`LABEL_X` / `LABEL_Y`，Natural Earth 保证落在该国境内或
/// 紧邻处）；标注点缺失时回退到该要素最大多边形的首顶点，两者都由几何本身唯一决定。
///
/// 约束：
/// - 只处理「本档整国零格」的国家，不改变任何国家的既有格数与 25% 阈值判定；
/// - 通过 [`GridLevel::set_country`] 写入，`land` 位图与 `country_idx` 同步更新；
/// - 遍历顺序是国家表 ISO2 严格升序；标注点命中同一格时后写入者覆盖，因此结果确定；
/// - 唯一的例外是「被覆盖方本来就只有 1 格」：把它们抹掉等于用一个国家换另一个国家，
///   所以此时按固定邻域顺序（环 1、环 2 的 `(dy, dx)` 升序）另取一格，
///   该顺序不含随机与浮点比较，仍然完全可复现。
pub fn ensure_minimum_visibility(level: &mut GridLevel, dataset: &Dataset) -> Result<usize> {
    let mut cells = vec![0u32; dataset.countries().len()];
    for value in &level.country_idx {
        if *value < COUNTRY_BASE {
            continue;
        }
        let index = usize::from(*value - COUNTRY_BASE);
        if let Some(slot) = cells.get_mut(index) {
            *slot += 1;
        }
    }

    let mut patched = 0usize;
    for (index, code) in dataset.countries().iter().enumerate() {
        if cells[index] > 0 {
            continue;
        }
        let Some(point) = anchor_for(dataset, code) else {
            return Err(Error::Source(format!(
                "国家 {code} 没有任何几何与标注点，无法补齐最小可见格"
            )));
        };
        let value = dataset
            .value_for(code)
            .ok_or_else(|| Error::Source(format!("国家表缺少要素 ISO2 {code}，数据内部不一致")))?;
        if assign_visibility_cell(level, &mut cells, index, value, point).is_none() {
            return Err(Error::Source(format!(
                "国家 {code} 的标注点附近 {VISIBILITY_SEARCH_RING} 格内找不到可用格，无法补齐最小可见格"
            )));
        }
        patched += 1;
    }
    Ok(patched)
}

/// 为完全不可见的国家写入一格：优先标注点所在格，冲突时按固定邻域顺序取下一格。
fn assign_visibility_cell(
    level: &mut GridLevel,
    cells: &mut [u32],
    index: usize,
    value: u8,
    anchor: Point,
) -> Option<(u16, u16)> {
    let (x0, y0) = cell_of(level, anchor);
    let width = i32::from(level.width);
    let height = i32::from(level.height);
    for ring in 0..=VISIBILITY_SEARCH_RING {
        for dy in -ring..=ring {
            for dx in -ring..=ring {
                if ring > 0 && dx.abs() != ring && dy.abs() != ring {
                    continue;
                }
                let nx = (i32::from(x0) + dx).rem_euclid(width);
                let ny = i32::from(y0) + dy;
                if ny < 0 || ny >= height {
                    continue;
                }
                let (nx, ny) = (nx as u16, ny as u16);
                let current = level.country_index(nx, ny).ok()?;
                if current >= COUNTRY_BASE {
                    let other = usize::from(current - COUNTRY_BASE);
                    // 不能用一个国家的可见性换掉另一个国家的唯一一格。
                    if other != index && cells.get(other) == Some(&1) {
                        continue;
                    }
                    if let Some(slot) = cells.get_mut(other) {
                        *slot = slot.saturating_sub(1);
                    }
                }
                level.set_country(nx, ny, value).ok()?;
                cells[index] = 1;
                return Some((nx, ny));
            }
        }
    }
    None
}

/// 该 ISO2 的代表点：按要素出现顺序取第一个可用标注点/最大多边形首顶点。
fn anchor_for(dataset: &Dataset, code: &str) -> Option<Point> {
    dataset
        .shapes()
        .iter()
        .filter(|shape: &&Country| shape.iso2.as_deref() == Some(code))
        .find_map(Country::anchor)
}

/// 经纬度 → 网格坐标；跨端点（lon=180 / lat=-90）夹取到最后一格。
fn cell_of(level: &GridLevel, point: Point) -> (u16, u16) {
    let cell_deg = f64::from(level.cell_deg());
    let x = ((point.lon + 180.0) / cell_deg).floor();
    let y = ((90.0 - point.lat) / cell_deg).floor();
    let max_x = f64::from(level.width - 1);
    let max_y = f64::from(level.height - 1);
    (x.clamp(0.0, max_x) as u16, y.clamp(0.0, max_y) as u16)
}

/// 写出资产与元数据；返回两者字节数。
pub fn write_assets(root: &Path, asset: &GridAsset, meta: &GridMeta) -> Result<(usize, usize)> {
    let (asset_path, meta_path) = assets_paths(root);
    let encoded = asset.encode()?;
    let meta_text = serde_json::to_string_pretty(meta)?;
    if let Some(parent) = asset_path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            Error::Io(std::io::Error::other(format!(
                "{}: {error}",
                parent.display()
            )))
        })?;
    }
    fs::write(&asset_path, &encoded)?;
    fs::write(&meta_path, format!("{meta_text}\n"))?;
    Ok((encoded.len(), meta_text.len() + 1))
}

/// 读回资产与元数据（不做语义校验，校验由 [`crate::verify_assets`] 负责）。
pub fn read_assets(root: &Path) -> Result<(GridAsset, GridMeta)> {
    let (asset_path, meta_path) = assets_paths(root);
    let bytes = fs::read(&asset_path).map_err(|error| {
        Error::Source(format!(
            "无法读取资产 {}：{error}；先运行 pinfall-mapgen --build",
            asset_path.display()
        ))
    })?;
    let asset = GridAsset::decode(&bytes)?;
    let meta_text = fs::read_to_string(&meta_path).map_err(|error| {
        Error::Source(format!("无法读取元数据 {}：{error}", meta_path.display()))
    })?;
    let meta: GridMeta = serde_json::from_str(&meta_text)?;
    Ok((asset, meta))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinfall_types::grid::CellKind;

    #[test]
    fn level_specs_match_contract() {
        assert_eq!(LEVEL_CELL_DEG_MILLI, [1_000, 500]);
        assert_eq!(ASSET_FILE, "assets/world.grid.v1.bin");
        assert_eq!(META_FILE, "assets/world.grid.v1.meta.json");
    }

    fn two_tiny_countries() -> Dataset {
        // AA、BB 都是 0.1° 见方的小岛：0.125° 母网格 + 25% 阈值下根本留不下格子，
        // 正是最小可见性要补的对象。LABEL 点落在各自岛上。
        let text = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"ISO_A2_EH":"AA","LABEL_X":1.05,"LABEL_Y":1.05},
             "geometry":{"type":"Polygon","coordinates":[[[1.0,1.0],[1.1,1.0],[1.1,1.1],[1.0,1.1],[1.0,1.0]]]}},
            {"type":"Feature","properties":{"ISO_A2_EH":"BB"},
             "geometry":{"type":"Polygon","coordinates":[[[-1.0,-1.0],[-0.9,-1.0],[-0.9,-0.9],[-1.0,-0.9],[-1.0,-1.0]]]}}
        ]}"#;
        Dataset::parse(text).expect("合法 GeoJSON")
    }

    #[test]
    fn minimum_visibility_patches_invisible_countries() {
        let dataset = two_tiny_countries();
        let mut level = GridLevel::blank(360, 180, 1_000).expect("空白网格");
        let patched = ensure_minimum_visibility(&mut level, &dataset).expect("补齐最小可见格");
        assert_eq!(patched, 2);

        let aa = dataset.value_for("AA").expect("AA 在国家表内");
        let bb = dataset.value_for("BB").expect("BB 在国家表内");
        // AA 用 LABEL 点，BB 用最大多边形首顶点——两者都必须成为陆地格。
        let (x, y) = cell_of(
            &level,
            Point {
                lon: 1.05,
                lat: 1.05,
            },
        );
        assert!(level.is_land(x, y).expect("合法坐标"));
        assert_eq!(
            level.cell_kind(x, y).expect("合法坐标"),
            CellKind::Country(aa - COUNTRY_BASE)
        );
        let (x, y) = cell_of(
            &level,
            Point {
                lon: -1.0,
                lat: -1.0,
            },
        );
        assert_eq!(
            level.cell_kind(x, y).expect("合法坐标"),
            CellKind::Country(bb - COUNTRY_BASE)
        );
        level.validate().expect("补齐后网格必须仍合法");
    }

    #[test]
    fn minimum_visibility_is_idempotent_and_skips_covering_countries() {
        let dataset = two_tiny_countries();
        let mut level = GridLevel::blank(360, 180, 1_000).expect("空白网格");
        ensure_minimum_visibility(&mut level, &dataset).expect("第一次补齐");
        let snapshot = level.clone();
        let patched = ensure_minimum_visibility(&mut level, &dataset).expect("第二次补齐");
        assert_eq!(patched, 0, "已经可见的国家不能被重复补齐");
        assert_eq!(level, snapshot, "补齐必须幂等");
    }

    fn counts_per_country(level: &GridLevel, countries: usize) -> Vec<u32> {
        let mut counts = vec![0_u32; countries];
        for value in &level.country_idx {
            if *value >= COUNTRY_BASE {
                counts[usize::from(*value - COUNTRY_BASE)] += 1;
            }
        }
        counts
    }

    #[test]
    fn colliding_labels_still_leave_every_country_visible() {
        // AA、BB 的标注点落在同一格：AA 先占用标注点格，BB 必须按固定邻域顺序另取一格，
        // 不能因为「后写入者覆盖」把 AA 变成零格。
        let text = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"ISO_A2_EH":"AA","LABEL_X":1.05,"LABEL_Y":1.05},
             "geometry":{"type":"Polygon","coordinates":[[[1.0,1.0],[1.1,1.0],[1.1,1.1],[1.0,1.1],[1.0,1.0]]]}},
            {"type":"Feature","properties":{"ISO_A2_EH":"BB","LABEL_X":1.06,"LABEL_Y":1.06},
             "geometry":{"type":"Polygon","coordinates":[[[1.0,1.0],[1.1,1.0],[1.1,1.1],[1.0,1.1],[1.0,1.0]]]}}
        ]}"#;
        let dataset = Dataset::parse(text).expect("合法 GeoJSON");
        let mut level = GridLevel::blank(360, 180, 1_000).expect("空白网格");
        ensure_minimum_visibility(&mut level, &dataset).expect("补齐最小可见格");
        assert_eq!(
            counts_per_country(&level, dataset.countries().len()),
            vec![1, 1],
            "两个国家都必须各自可见"
        );
        level.validate().expect("补齐后网格必须仍合法");
    }

    #[test]
    fn minimum_visibility_keeps_single_cell_neighbour() {
        // 先把 BB 变成「只有 1 格」的国家，再用同一格给 AA 补最小可见性：
        // 必须让位，不能把 BB 的唯一一格抢走。
        let dataset = two_tiny_countries();
        let bb = dataset.value_for("BB").expect("BB 在国家表内");
        let mut level = GridLevel::blank(360, 180, 1_000).expect("空白网格");
        let (x, y) = cell_of(
            &level,
            Point {
                lon: 1.05,
                lat: 1.05,
            },
        );
        level.set_country(x, y, bb).expect("写入 BB");

        let mut cells = counts_per_country(&level, dataset.countries().len());
        let aa_index = 0_usize;
        let aa = dataset.value_for("AA").expect("AA 在国家表内");
        cells[aa_index] = 0;
        let placed = assign_visibility_cell(
            &mut level,
            &mut cells,
            aa_index,
            aa,
            Point {
                lon: 1.05,
                lat: 1.05,
            },
        )
        .expect("必须能找到替代格");
        assert_ne!(placed, (x, y), "不能覆盖另一国的唯一一格");
        assert_eq!(
            cells[usize::from(bb - COUNTRY_BASE)],
            1,
            "BB 必须保留自己的格"
        );
        level.validate().expect("网格必须仍合法");
    }
}
