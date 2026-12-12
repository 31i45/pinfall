//! 点阵地图资产加载。
//!
//! 默认使用内嵌正式资产；`PINFALL_GRID` 可显式指定覆盖文件。
//! 指定路径读取或解码失败时直接报错，不退回样例。

use std::path::{Path, PathBuf};

use pinfall_types::GridAsset;

use crate::error::AppError;

const EMBEDDED_GRID: &[u8] = include_bytes!("../../../assets/world.grid.v1.bin");

/// 资产来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridSource {
    /// 从指定文件读取。
    File(PathBuf),
    /// 内嵌正式地图。
    Embedded,
}

/// 已加载的网格与来源标记。
#[derive(Debug, Clone)]
pub struct LoadedGrid {
    /// 解析后的资产。
    pub asset: GridAsset,
    /// 来源。
    pub source: GridSource,
}

/// 加载网格资产。
pub fn load() -> Result<LoadedGrid, AppError> {
    if let Some(raw) = std::env::var_os("PINFALL_GRID") {
        let path = PathBuf::from(raw);
        let asset = read_asset(&path)?;
        return Ok(LoadedGrid {
            asset,
            source: GridSource::File(path),
        });
    }

    Ok(LoadedGrid {
        asset: GridAsset::decode(EMBEDDED_GRID)?,
        source: GridSource::Embedded,
    })
}

fn read_asset(path: &Path) -> Result<GridAsset, AppError> {
    let bytes = std::fs::read(path)?;
    Ok(GridAsset::decode(&bytes)?)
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
