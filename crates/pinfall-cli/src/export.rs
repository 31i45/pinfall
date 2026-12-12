//! CLI 导出参数与地图资产加载。
//!
//! 导出实现已在 `pinfall-export`，与桌面端共用；这里只保留 clap 参数枚举、`--grid`
//! 资产加载与错误映射，避免 CLI 与 UI 各写一套统计/渲染算法。

use std::path::{Path, PathBuf};

use pinfall_store::Store;
use pinfall_types::{GridAsset, Window};

use crate::CliError;

/// 导出格式（clap 参数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ExportFormat {
    /// 纯 HeatField v2 canonical JSON（缩进版）。
    Heatfield,
    /// 包含快照元信息、来源贡献的 JSON 包（紧凑 canonical）。
    Json,
    /// 地点×关键词长表 CSV。
    Csv,
    /// 地图 PNG 预览。
    Png,
}

impl ExportFormat {
    /// 映射到共用导出库的格式。
    pub const fn shared(self) -> pinfall_export::ExportFormat {
        match self {
            Self::Heatfield => pinfall_export::ExportFormat::Heatfield,
            Self::Json => pinfall_export::ExportFormat::Json,
            Self::Csv => pinfall_export::ExportFormat::Csv,
            Self::Png => pinfall_export::ExportFormat::Png,
        }
    }
}

/// 执行导出并返回写入路径。
pub fn export(
    store: &Store,
    window: &Window,
    format: ExportFormat,
    out: Option<&Path>,
    grid_path: Option<&Path>,
) -> Result<PathBuf, CliError> {
    let grid = load_grid(grid_path)?;
    // 省略 `--out` 时写入当前目录下的默认文件名，与历史行为逐字一致。
    let out = out.map_or_else(
        || PathBuf::from(pinfall_export::default_file_name(window, format.shared())),
        Path::to_path_buf,
    );
    pinfall_export::export_store(store, window, format.shared(), &out, grid.as_ref())
        .map_err(shared_error)
}

/// 保留原有错误粒度：库/契约/IO/JSON/PNG 各自成类，其余作为导出错误字符串。
fn shared_error(error: pinfall_export::ExportError) -> CliError {
    use pinfall_export::ExportError;
    match error {
        ExportError::Store(error) => CliError::Store(error),
        ExportError::Contract(error) => CliError::Contract(error),
        ExportError::Io(error) => CliError::Io(error),
        ExportError::Json(error) => CliError::Json(error),
        ExportError::Png(error) => CliError::Png(error),
        other => CliError::Export(other.to_string()),
    }
}

const DEFAULT_GRID: &[u8] = include_bytes!("../../../assets/world.grid.v1.bin");

fn load_grid(explicit: Option<&Path>) -> Result<Option<GridAsset>, CliError> {
    if let Some(path) = explicit {
        let bytes = std::fs::read(path)?;
        return Ok(Some(GridAsset::decode(&bytes)?));
    }
    Ok(Some(GridAsset::decode(DEFAULT_GRID)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_default_grid_decodes() {
        let asset = load_grid(None)
            .expect("内嵌默认地图必须可解码")
            .expect("默认地图必须存在");
        assert_eq!(asset.version, pinfall_types::GRID_VERSION);
        assert!(
            asset
                .levels
                .iter()
                .any(|level| level.land.iter().any(|bits| *bits != 0)),
            "正式默认地图必须包含陆地"
        );
    }

    #[test]
    fn every_cli_format_maps_to_the_shared_export() {
        let pairs = [
            (
                ExportFormat::Heatfield,
                pinfall_export::ExportFormat::Heatfield,
            ),
            (ExportFormat::Json, pinfall_export::ExportFormat::Json),
            (ExportFormat::Csv, pinfall_export::ExportFormat::Csv),
            (ExportFormat::Png, pinfall_export::ExportFormat::Png),
        ];
        for (cli, shared) in pairs {
            assert_eq!(cli.shared(), shared);
        }
    }
}
