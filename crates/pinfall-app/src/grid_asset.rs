//! 点阵地图资产加载。
//!
//! 默认使用内嵌正式资产；`PINFALL_GRID` 可显式指定覆盖文件。
//! 指定路径读取或解码失败时直接报错，不退回样例。
//!
//! 同时绑定 `world.grid.v1.meta.json` 的 `countries` 国家表：拾取需要把格里的
//! 国家下标还原成国家码，缺表时 `PickTarget::Cell.country` 只能是 `None`。

use std::path::{Path, PathBuf};

use pinfall_render::DotMap;
use pinfall_types::GridAsset;

use crate::error::AppError;

const EMBEDDED_GRID: &[u8] = include_bytes!("../../../assets/world.grid.v1.bin");
const EMBEDDED_META: &str = include_str!("../../../assets/world.grid.v1.meta.json");

/// 资产来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridSource {
    /// 从指定文件读取。
    File(PathBuf),
    /// 内嵌正式地图。
    Embedded,
}

/// 已加载的网格、点阵与国家表。
#[derive(Debug, Clone)]
pub struct LoadedGrid {
    /// 解析后的资产（档位选择、尺寸断言与缩略图使用）。
    pub asset: GridAsset,
    /// 已选档位并铺好的点阵，渲染与拾取的唯一数据源。
    pub map: DotMap,
    /// 来源。
    pub source: GridSource,
}

/// 加载网格资产。
pub fn load() -> Result<LoadedGrid, AppError> {
    if let Some(raw) = std::env::var_os("PINFALL_GRID") {
        let path = PathBuf::from(raw);
        let (asset, map) = read_asset(&path)?;
        return Ok(LoadedGrid {
            asset,
            map,
            source: GridSource::File(path),
        });
    }

    let asset = GridAsset::decode(EMBEDDED_GRID)?;
    let map = build_map(asset.clone(), &embedded_countries()?)?;
    Ok(LoadedGrid {
        asset,
        map,
        source: GridSource::Embedded,
    })
}

fn read_asset(path: &Path) -> Result<(GridAsset, DotMap), AppError> {
    let bytes = std::fs::read(path)?;
    let asset = GridAsset::decode(&bytes)?;
    let map = build_map(asset.clone(), &embedded_countries()?)?;
    Ok((asset, map))
}

fn build_map(asset: GridAsset, countries: &[String]) -> Result<DotMap, AppError> {
    let map = DotMap::from_asset(asset)?;
    Ok(map.with_countries(countries.iter().cloned())?)
}

/// 读取内嵌 meta 的 `countries`：下标与 `country_idx` 一一对应。
fn embedded_countries() -> Result<Vec<String>, AppError> {
    #[derive(serde::Deserialize)]
    struct Meta {
        countries: Vec<String>,
    }
    let meta: Meta = serde_json::from_str(EMBEDDED_META)?;
    Ok(meta.countries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_asset_is_two_level_pfgrid() {
        let loaded = load().expect("默认加载内嵌正式网格");
        assert_eq!(loaded.source, GridSource::Embedded);
        let asset = loaded.asset;
        asset.validate().expect("内嵌正式网格结构合法");
        assert_eq!(asset.levels.len(), 2);
        assert_eq!(asset.levels[0].cell_deg_milli, 1_000);
        assert_eq!(asset.levels[0].width, 360);
        assert_eq!(asset.levels[1].cell_deg_milli, 500);
        assert_eq!(asset.levels[1].width, 720);
        assert_eq!(asset.level_for_width(360.0).cell_deg_milli, 1_000);
        assert_eq!(asset.level_for_width(720.0).cell_deg_milli, 500);
    }

    #[test]
    fn embedded_map_has_country_table_bound() {
        let mut loaded = load().expect("默认加载内嵌正式网格");
        assert!(loaded.map.level().width > 0);
        loaded.map.select_level(720.0).expect("切档");
        let mut found = false;
        for y in 0..loaded.map.level().height {
            for x in 0..loaded.map.level().width {
                if loaded.map.country_of_cell(x, y).ok().flatten().is_some() {
                    found = true;
                    break;
                }
            }
            if found {
                break;
            }
        }
        assert!(found, "国家表必须能还原至少一个格的国家码");
    }

    #[test]
    fn corrupt_file_is_rejected_instead_of_falling_back() {
        let dir = std::env::temp_dir().join(format!("pinfall-grid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join("corrupt.grid.bin");
        std::fs::write(&path, b"not a pfgrid asset").expect("写入损坏文件");
        assert!(read_asset(&path).is_err(), "损坏资产必须显式报错");
        std::fs::remove_file(&path).expect("清理临时文件");
        std::fs::remove_dir(&dir).expect("清理临时目录");
    }
}
