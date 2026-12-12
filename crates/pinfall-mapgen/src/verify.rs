//! 资产自检：几何占比、关键城市、岛屿、孤点噪声与元数据一致性。
//!
//! 校验全部为硬失败，只使用契约给定的阈值，不做任何放宽。

use pinfall_types::grid::{
    COUNTRY_BASE, CellKind, GRID_VERSION, GridAsset, GridLevel, GridMeta, LAND_NO_COUNTRY,
    Projection, SEA,
};

use crate::error::{Error, Result};
use crate::source::{LAKES_SHA256, LAKES_URL, SOURCE_SHA256, SOURCE_URL};

/// 面积加权陆地占比下限（契约：地球陆地 28%–31%）。
pub const LAND_FRACTION_MIN: f64 = 0.28;
/// 面积加权陆地占比上限。
pub const LAND_FRACTION_MAX: f64 = 0.31;
/// 资产体积门禁：400 KiB（zstd 之前）。
pub const MAX_ASSET_BYTES: usize = 400 * 1024;
/// 资产必须包含的档位（千分之一度）。
pub const REQUIRED_LEVELS: [u16; 2] = [1_000, 500];
/// 必须非空的岛屿国家。
pub const ISLANDS: [(&str, &str); 3] = [("IS", "冰岛"), ("NZ", "新西兰"), ("JP", "日本")];

/// 关键城市：坐标处必须是陆地且国家索引正确。
#[derive(Debug, Clone, Copy)]
pub struct CityCheck {
    /// 中文名（报告用）。
    pub name: &'static str,
    /// 期望 ISO2。
    pub iso2: &'static str,
    /// 纬度（度，WGS84）。
    pub lat: f32,
    /// 经度（度，WGS84）。
    pub lon: f32,
}

/// 契约要求覆盖的六个城市。
pub const CITIES: [CityCheck; 6] = [
    CityCheck {
        name: "北京",
        iso2: "CN",
        lat: 39.9042,
        lon: 116.4074,
    },
    CityCheck {
        name: "纽约",
        iso2: "US",
        lat: 40.7128,
        lon: -74.0060,
    },
    CityCheck {
        name: "伦敦",
        iso2: "GB",
        lat: 51.5074,
        lon: -0.1278,
    },
    CityCheck {
        name: "东京",
        iso2: "JP",
        lat: 35.6895,
        lon: 139.6917,
    },
    CityCheck {
        name: "悉尼",
        iso2: "AU",
        lat: -33.8688,
        lon: 151.2093,
    },
    CityCheck {
        name: "开罗",
        iso2: "EG",
        lat: 30.0444,
        lon: 31.2357,
    },
];

/// 单城市检查结果。
#[derive(Debug, Clone)]
pub struct CityReport {
    /// 城市名。
    pub name: &'static str,
    /// 期望 ISO2。
    pub expected: &'static str,
    /// 实际命中的 ISO2；`None` 为海，`Some("<无国家>")` 为陆地无国家。
    pub found: Option<String>,
    /// 该格是否为陆地。
    pub land: bool,
    /// 是否通过。
    pub ok: bool,
    /// 命中的网格坐标。
    pub cell: Option<(u16, u16)>,
}

/// 单档校验结果。
#[derive(Debug, Clone)]
pub struct LevelReport {
    /// 单格边长（千分之一度）。
    pub cell_deg_milli: u16,
    /// 横向格数。
    pub width: u16,
    /// 纵向格数。
    pub height: u16,
    /// 陆地格数。
    pub land_cells: u32,
    /// 陆地格占比（未做面积加权，仅诊断）。
    pub cell_fraction: f64,
    /// 面积加权陆地占比（等距圆柱的格面积按 cos φ 修正）。
    pub area_fraction: f64,
    /// 关键城市结果。
    pub cities: Vec<CityReport>,
    /// 岛屿陆地格数。
    pub islands: Vec<(&'static str, &'static str, u32)>,
    /// 孤立陆地格数量（必须为 0；单格国家的最小可见格不计入）。
    pub isolated_land: u32,
    /// 孤立海格数量（必须为 0）。
    pub isolated_sea: u32,
    /// 本档只有 1 个陆地格的国家数（最小可见性补齐的微型国家）。
    pub single_cell_countries: u32,
}

/// 整体校验结果。
#[derive(Debug, Clone)]
pub struct VerifyReport {
    /// 各档结果（顺序同资产）。
    pub levels: Vec<LevelReport>,
    /// 资产字节数。
    pub asset_bytes: usize,
    /// 国家表容量。
    pub country_count: usize,
}

/// 校验资产与元数据；任何一项不满足都返回 [`Error::Verify`]。
pub fn verify_assets(asset: &GridAsset, meta: &GridMeta) -> Result<VerifyReport> {
    let mut failures: Vec<String> = Vec::new();

    if meta.version != asset.version || meta.version != GRID_VERSION {
        failures.push(format!(
            "meta.version={} 与 asset.version={} / 契约 {} 不一致",
            meta.version, asset.version, GRID_VERSION
        ));
    }
    if meta.projection != Projection::Equirectangular {
        failures.push("meta.projection 必须为 equirectangular".to_owned());
    }
    if meta.source.trim().is_empty() {
        failures.push("meta.source 为空".to_owned());
    }
    if !meta.source.contains(SOURCE_URL) {
        failures.push("meta.source 未记录数据源 URL".to_owned());
    }
    if !meta.source.contains(SOURCE_SHA256) {
        failures.push("meta.source 未记录数据源 SHA256".to_owned());
    }
    // 湖泊是资产的一部分（水体格不是陆地），来源必须随资产一起记录；
    // 这里只校验 sidecar 文本，不要求本地存在湖泊数据文件。
    if !meta.source.contains(LAKES_URL) || !meta.source.contains(LAKES_SHA256) {
        failures.push("meta.source 未记录湖泊数据源 URL 与 SHA256".to_owned());
    }
    if meta.license.trim().is_empty() {
        failures.push("meta.license 为空".to_owned());
    }

    // 国家表：ISO2、严格升序、容量上限。
    if meta.countries.is_empty() {
        failures.push("meta.countries 为空".to_owned());
    }
    if meta.countries.len() > 250 {
        failures.push(format!(
            "国家表 {} 项，超过 PFGRID v1 的 250 项上限",
            meta.countries.len()
        ));
    }
    for (index, code) in meta.countries.iter().enumerate() {
        if !is_iso2(code) {
            failures.push(format!("国家表第 {index} 项不是 ISO2：{code:?}"));
        }
        if index > 0 && meta.countries[index - 1] >= *code {
            failures.push(format!("国家表未严格升序：{code:?}"));
        }
    }

    // 档位：数量、顺序、尺寸、元数据一致。
    if asset.levels.len() != REQUIRED_LEVELS.len() {
        failures.push(format!(
            "资产包含 {} 个档位，契约要求 {} 个",
            asset.levels.len(),
            REQUIRED_LEVELS.len()
        ));
    }
    for (slot, level) in asset.levels.iter().enumerate() {
        match REQUIRED_LEVELS.get(slot) {
            Some(expected) if *expected == level.cell_deg_milli => {}
            Some(expected) => failures.push(format!(
                "第 {slot} 档单格边长 {}‰，契约要求 {expected}‰",
                level.cell_deg_milli
            )),
            None => failures.push(format!("多余档位 {}‰", level.cell_deg_milli)),
        }
        if meta.levels.get(slot).is_none_or(|entry| {
            entry.cell_deg_milli != level.cell_deg_milli
                || entry.width != level.width
                || entry.height != level.height
        }) {
            failures.push(format!(
                "第 {slot} 档 meta.levels 与资产不一致（{}‰ {}×{}）",
                level.cell_deg_milli, level.width, level.height
            ));
        }
        let expected_width = 360_000u32 / u32::from(level.cell_deg_milli);
        let expected_height = 180_000u32 / u32::from(level.cell_deg_milli);
        if u32::from(level.width) != expected_width || u32::from(level.height) != expected_height {
            failures.push(format!(
                "{}‰ 档尺寸 {}×{}，契约要求 {expected_width}×{expected_height}",
                level.cell_deg_milli, level.width, level.height
            ));
        }
    }
    if meta.levels.len() != asset.levels.len() {
        failures.push(format!(
            "meta.levels 有 {} 项，资产有 {} 档",
            meta.levels.len(),
            asset.levels.len()
        ));
    }

    // 编码往返必须字节稳定。
    let encoded = asset.encode()?;
    match GridAsset::decode(&encoded) {
        Ok(decoded) if decoded == *asset => {}
        Ok(_) => failures.push("PFGRID 编解码往返后资产不等".to_owned()),
        Err(error) => failures.push(format!("PFGRID 编解码往返失败：{error}")),
    }
    if encoded.len() > MAX_ASSET_BYTES {
        failures.push(format!(
            "资产 {} B 超过 {} B 门禁",
            encoded.len(),
            MAX_ASSET_BYTES
        ));
    }

    let mut levels = Vec::with_capacity(asset.levels.len());
    for level in &asset.levels {
        levels.push(check_level(level, meta, &mut failures)?);
    }

    if failures.is_empty() {
        Ok(VerifyReport {
            levels,
            asset_bytes: encoded.len(),
            country_count: meta.countries.len(),
        })
    } else {
        Err(Error::Verify(failures))
    }
}

fn check_level(
    level: &GridLevel,
    meta: &GridMeta,
    failures: &mut Vec<String>,
) -> Result<LevelReport> {
    let width = usize::from(level.width);
    let height = usize::from(level.height);
    let tag = format!("{}‰", level.cell_deg_milli);
    let cell_deg = f64::from(level.cell_deg());
    let mut land_cells: u32 = 0;
    let mut weight_total = 0.0;
    let mut weight_land = 0.0;
    let mut island_counts = vec![0u32; ISLANDS.len()];
    let mut isolated_land: u32 = 0;
    let mut isolated_sea: u32 = 0;
    let mut bad_index = false;

    // 每国陆地格数：只有 1 格的国家允许出现孤立格——那是「最小可见性」补齐的结果，
    // 用来保留面积不足一格的国家，不能按盐点清掉。
    let mut country_cells = vec![0u32; meta.countries.len()];
    for value in &level.country_idx {
        if *value < COUNTRY_BASE {
            continue;
        }
        let index = usize::from(*value - COUNTRY_BASE);
        if index < country_cells.len() {
            country_cells[index] += 1;
        }
    }
    let single_cell_countries = country_cells.iter().filter(|count| **count == 1).count() as u32;

    for y in 0..height {
        let weight = (90.0 - (y as f64 + 0.5) * cell_deg).to_radians().cos();
        weight_total += weight * width as f64;
        for x in 0..width {
            let value = level
                .country_index(
                    u16::try_from(x).expect("x 在 u16 范围内"),
                    u16::try_from(y).expect("y 在 u16 范围内"),
                )
                .expect("坐标已限定在网格内");
            let land = level
                .is_land(
                    u16::try_from(x).expect("x 在 u16 范围内"),
                    u16::try_from(y).expect("y 在 u16 范围内"),
                )
                .expect("坐标已限定在网格内");
            if land {
                land_cells += 1;
                weight_land += weight;
                if value >= COUNTRY_BASE {
                    let index = usize::from(value - COUNTRY_BASE);
                    if index >= meta.countries.len() {
                        bad_index = true;
                    } else if let Some(slot) = ISLANDS
                        .iter()
                        .position(|(code, _)| *code == meta.countries[index])
                    {
                        island_counts[slot] += 1;
                    }
                } else if value != LAND_NO_COUNTRY {
                    bad_index = true;
                }
            }
            let land_neighbors = count_land_neighbors(level, x, y);
            if land && land_neighbors == 0 {
                // 「一国之单格」是刻意保留的最小可见格，不算盐点。
                if !is_single_cell_country(value, &country_cells) {
                    isolated_land += 1;
                }
            } else if !land && land_neighbors == 8 {
                isolated_sea += 1;
            }
        }
    }

    if bad_index {
        failures.push(format!(
            "{tag} 档存在超出国家表范围的 country_idx 或非法陆地索引"
        ));
    }
    if isolated_land > 0 {
        failures.push(format!("{tag} 档有 {isolated_land} 个孤立陆地格"));
    }
    if isolated_sea > 0 {
        failures.push(format!("{tag} 档有 {isolated_sea} 个孤立海格"));
    }
    let area_fraction = if weight_total > 0.0 {
        weight_land / weight_total
    } else {
        0.0
    };
    if !(LAND_FRACTION_MIN..=LAND_FRACTION_MAX).contains(&area_fraction) {
        failures.push(format!(
            "{tag} 档面积加权陆地占比 {:.4} 不在 [{LAND_FRACTION_MIN}, {LAND_FRACTION_MAX}]",
            area_fraction
        ));
    }

    let mut cities = Vec::with_capacity(CITIES.len());
    for city in CITIES {
        let cell = level.cell_at(city.lat, city.lon);
        let (found, land, ok) = match cell {
            None => (None, false, false),
            Some((x, y)) => {
                let kind = level.cell_kind(x, y)?;
                match kind {
                    CellKind::Sea => (None, false, false),
                    CellKind::LandNoCountry => (Some("<无国家>".to_owned()), true, false),
                    CellKind::Country(index) => {
                        let found = meta.countries.get(usize::from(index)).cloned();
                        let ok = found.as_deref() == Some(city.iso2);
                        (found, true, ok)
                    }
                }
            }
        };
        if !ok {
            failures.push(format!(
                "{tag} 档 {} 期望 {} 陆地，实际 land={land} 国家={found:?}",
                city.name, city.iso2
            ));
        }
        cities.push(CityReport {
            name: city.name,
            expected: city.iso2,
            found,
            land,
            ok,
            cell,
        });
    }

    let mut islands = Vec::with_capacity(ISLANDS.len());
    for ((code, name), count) in ISLANDS.iter().zip(island_counts) {
        if count == 0 {
            failures.push(format!("{tag} 档岛屿 {name}({code}) 为空"));
        }
        islands.push((*code, *name, count));
    }

    Ok(LevelReport {
        cell_deg_milli: level.cell_deg_milli,
        width: level.width,
        height: level.height,
        land_cells,
        cell_fraction: f64::from(land_cells) / (width * height) as f64,
        area_fraction,
        cities,
        islands,
        isolated_land,
        isolated_sea,
        single_cell_countries,
    })
}

/// 该格是否属于「在本档只有 1 个陆地格」的国家。
///
/// 这类孤立格是 [`crate::ensure_minimum_visibility`] 刻意补齐的最小可见格，
/// 用来保留面积不足一格的国家，因此不算盐点。
fn is_single_cell_country(value: u8, country_cells: &[u32]) -> bool {
    value >= COUNTRY_BASE
        && country_cells
            .get(usize::from(value - COUNTRY_BASE))
            .is_some_and(|count| *count == 1)
}

fn count_land_neighbors(level: &GridLevel, x: usize, y: usize) -> u8 {
    let width = usize::from(level.width);
    let height = usize::from(level.height);
    let west = (x + width - 1) % width;
    let east = (x + 1) % width;
    let mut count = 0u8;
    let mut visit = |nx: usize, ny: usize| {
        if level
            .is_land(
                u16::try_from(nx).expect("x 在 u16 范围内"),
                u16::try_from(ny).expect("y 在 u16 范围内"),
            )
            .expect("坐标已限定在网格内")
        {
            count += 1;
        }
    };
    if y > 0 {
        visit(west, y - 1);
        visit(x, y - 1);
        visit(east, y - 1);
    }
    visit(west, y);
    visit(east, y);
    if y + 1 < height {
        visit(west, y + 1);
        visit(x, y + 1);
        visit(east, y + 1);
    }
    count
}

/// 是否为两位大写 ASCII 字母的 ISO2。
pub fn is_iso2(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// 网格中该值的语义（诊断输出用）。
pub fn value_label(value: u8, countries: &[String]) -> String {
    match value {
        SEA => "海洋".to_owned(),
        LAND_NO_COUNTRY => "陆地无国家".to_owned(),
        _ => countries
            .get(usize::from(value - COUNTRY_BASE))
            .cloned()
            .unwrap_or_else(|| format!("未知索引 {value}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinfall_types::grid::{GridLevel, GridLevelMeta};

    fn empty_asset() -> (GridAsset, GridMeta) {
        let level = GridLevel::blank(360, 180, 1_000).expect("空白网格");
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level],
        };
        let meta = GridMeta {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            source: format!("test · {SOURCE_URL} · sha256:{SOURCE_SHA256}"),
            license: "Public Domain".to_owned(),
            levels: vec![GridLevelMeta {
                cell_deg_milli: 1_000,
                width: 360,
                height: 180,
            }],
            countries: vec!["CN".to_owned()],
        };
        (asset, meta)
    }

    #[test]
    fn all_sea_asset_fails_land_fraction() {
        let (asset, meta) = empty_asset();
        let error = verify_assets(&asset, &meta).expect_err("全海资产必须失败");
        let message = error.to_string();
        assert!(message.contains("陆地占比"), "{message}");
        assert!(message.contains("档位"), "{message}");
    }

    #[test]
    fn iso2_helper() {
        assert!(is_iso2("CN"));
        assert!(is_iso2("XK"));
        assert!(!is_iso2("c1"));
        assert!(!is_iso2("-99"));
        assert!(!is_iso2("CHN"));
    }

    #[test]
    fn single_cell_country_exempts_isolated_land() {
        // 3 个国家：CN 有 5 格、US 有 2 格、VA 只有 1 格（最小可见格）。
        let country_cells = vec![5_u32, 2, 1];
        assert!(is_single_cell_country(COUNTRY_BASE + 2, &country_cells));
        assert!(!is_single_cell_country(COUNTRY_BASE, &country_cells));
        assert!(!is_single_cell_country(COUNTRY_BASE + 1, &country_cells));
        assert!(!is_single_cell_country(SEA, &country_cells));
        assert!(
            !is_single_cell_country(LAND_NO_COUNTRY, &[1_u32, 1, 1]),
            "无国家陆地格不享受单格豁免"
        );
    }

    #[test]
    fn value_label_maps_country_index() {
        let countries = vec!["CN".to_owned(), "US".to_owned()];
        assert_eq!(value_label(SEA, &countries), "海洋");
        assert_eq!(value_label(LAND_NO_COUNTRY, &countries), "陆地无国家");
        assert_eq!(value_label(COUNTRY_BASE, &countries), "CN");
        assert_eq!(value_label(COUNTRY_BASE + 1, &countries), "US");
        assert!(value_label(COUNTRY_BASE + 9, &countries).starts_with("未知索引"));
    }
}
