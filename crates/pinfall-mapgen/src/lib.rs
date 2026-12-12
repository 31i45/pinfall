//! Pinfall 地图资产生成器：Natural Earth 1:50m → PFGRID v1（Session S5）。
//!
//! 契约见 `docs/contracts.md` 第 6 节；本 crate 只做一件事：把 Natural Earth 的
//! `admin_0_countries` 多边形按等距圆柱投影栅格化为陆地位图与每格国家索引，
//! 再扣掉 `lakes` 图层的水体，输出可字节级复现的 [`pinfall_types::grid::GridAsset`]
//! 与 sidecar 元数据。
//!
//! 生成流程：
//!
//! ```text
//! GeoJSON(国家，锁定 SHA256) → 几何归一化 → Douglas–Peucker 简化 → 0.125° 母网格
//!   （扫描线 + 格中心包含判定）
//! GeoJSON(湖泊，锁定 SHA256) → 同一套扫描线覆盖为 SEA
//!   → 按覆盖率阈值降采样 → 盐/椒孤点清理
//!   → GridLevel(1° + 0.5°) → PFGRID v1 字节流 + meta.json
//! ```
//!
//! 数据文件不入库：`data/cache/` 已在 `.gitignore` 中，仓库只保存生成产物与
//! 数据源指纹（URL、版本、SHA256），任何重新生成都必须先通过指纹校验。

mod build;
mod dataset;
mod error;
mod preview;
mod raster;
mod simplify;
mod source;
mod verify;
mod water;

pub use build::{
    ASSET_FILE, LEVEL_CELL_DEG_MILLI, META_FILE, assets_paths, build_assets,
    ensure_minimum_visibility, read_assets, write_assets,
};
pub use dataset::{Country, Dataset, Point, Polygon};
pub use error::{Error, Result};
pub use preview::render_preview;
pub use raster::{
    COVERAGE_PERCENT, MASTER_CELL_DEG_MILLI, MasterGrid, downsample, rasterize_master,
};
pub use source::{
    CACHE_FILE, LAKES_BYTES, LAKES_CACHE_FILE, LAKES_NAME, LAKES_SHA256, LAKES_URL, LAKES_VERSION,
    LICENSE, SOURCE_BYTES, SOURCE_NAME, SOURCE_SHA256, SOURCE_URL, SOURCE_VERSION, cache_path,
    lakes_cache_path, load_dataset, load_dataset_from, load_lakes, load_lakes_from, sha256_hex,
};
pub use verify::{
    CITIES, CityCheck, ISLANDS, LAND_FRACTION_MAX, LAND_FRACTION_MIN, LevelReport, MAX_ASSET_BYTES,
    REQUIRED_LEVELS, VerifyReport, is_iso2, value_label, verify_assets,
};
pub use water::WaterBodies;
