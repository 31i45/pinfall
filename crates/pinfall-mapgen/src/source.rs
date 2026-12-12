//! Natural Earth 数据源指纹与缓存加载。
//!
//! 数据本体（国家约 3 MiB、湖泊约 0.9 MiB）不入库：仓库只锁定 URL、版本与
//! SHA256，生成前必须校验缓存文件的摘要，任何漂移都显式失败。

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::dataset::Dataset;
use crate::error::{Error, Result};
use crate::water::WaterBodies;

/// 数据源名称。
pub const SOURCE_NAME: &str = "Natural Earth 1:50m admin_0_countries";
/// 数据源版本（`nvkelso/natural-earth-vector` 发布标签）。
pub const SOURCE_VERSION: &str = "v5.1.2";
/// 数据源 URL：锁定标签的 GeoJSON 导出（与官方 Shapefile 同源同许可）。
pub const SOURCE_URL: &str = "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_50m_admin_0_countries.geojson";
/// 数据文件 SHA256（小写 hex），生成器强校验。
pub const SOURCE_SHA256: &str = "3e458fc036ad0a66411f2c1e6cac49c5d7bfb81cb1123bc513b22511a2b7fdeb";
/// 数据文件字节数（SHA256 之外的快速前置校验）。
pub const SOURCE_BYTES: u64 = 3_083_490;
/// 缓存相对路径（不入库）。
pub const CACHE_FILE: &str = "data/cache/ne_50m_admin_0_countries.geojson";
/// 数据许可。
pub const LICENSE: &str = "Public Domain（Natural Earth Terms of Use）";

/// 湖泊数据源名称。
pub const LAKES_NAME: &str = "Natural Earth 1:50m lakes";
/// 湖泊数据源版本（与国家数据同一发布标签）。
pub const LAKES_VERSION: &str = SOURCE_VERSION;
/// 湖泊数据源 URL：同一标签下的 GeoJSON 导出。
pub const LAKES_URL: &str = "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_50m_lakes.geojson";
/// 湖泊数据文件 SHA256（小写 hex），生成器强校验。
pub const LAKES_SHA256: &str = "d350b75978b26fe839b797c2c529b2fb8f47fb3983c03f4964e36d5df9378a52";
/// 湖泊数据文件字节数。
pub const LAKES_BYTES: u64 = 876_018;
/// 湖泊缓存相对路径（不入库；`--build` 必需）。
pub const LAKES_CACHE_FILE: &str = "data/cache/ne_50m_lakes.geojson";

/// 缓存文件的绝对路径。
pub fn cache_path(root: &Path) -> PathBuf {
    root.join(CACHE_FILE)
}

/// 湖泊缓存文件的绝对路径。
pub fn lakes_cache_path(root: &Path) -> PathBuf {
    root.join(LAKES_CACHE_FILE)
}

/// 计算字节流的 SHA256 小写 hex。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// 从工作区根目录读取并校验缓存数据，再解析为 [`Dataset`]。
pub fn load_dataset(root: &Path) -> Result<Dataset> {
    load_dataset_from(&cache_path(root))
}

/// 从指定路径读取并校验数据，再解析为 [`Dataset`]。
pub fn load_dataset_from(path: &Path) -> Result<Dataset> {
    let text = read_pinned(
        path,
        SOURCE_BYTES,
        SOURCE_SHA256,
        "请先运行 crates/pinfall-mapgen/scripts/fetch-natural-earth.ps1",
    )?;
    Dataset::parse(&text)
}

/// 从工作区根目录读取并校验湖泊数据，再解析为 [`WaterBodies`]。
pub fn load_lakes(root: &Path) -> Result<WaterBodies> {
    load_lakes_from(&lakes_cache_path(root))
}

/// 从指定路径读取并校验湖泊数据，再解析为 [`WaterBodies`]。
///
/// 湖泊文件是 `--build` 的必需输入：缺失或摘要漂移都必须显式失败，
/// 不允许在「没有湖泊」的情况下悄悄产出资产。
pub fn load_lakes_from(path: &Path) -> Result<WaterBodies> {
    let text = read_pinned(
        path,
        LAKES_BYTES,
        LAKES_SHA256,
        "湖泊数据是 --build 的必需输入，请先运行 crates/pinfall-mapgen/scripts/fetch-natural-earth.ps1",
    )?;
    WaterBodies::parse(&text)
}

/// 读取并按锁定体积 + SHA256 校验数据文件，返回 UTF-8 文本。
fn read_pinned(path: &Path, bytes: u64, sha256: &str, hint: &str) -> Result<String> {
    let raw = fs::read(path).map_err(|error| {
        Error::Source(format!(
            "无法读取数据缓存 {}：{error}；{hint}",
            path.display()
        ))
    })?;
    if raw.len() as u64 != bytes {
        return Err(Error::Source(format!(
            "{} 体积为 {} B，与锁定值 {bytes} B 不符",
            path.display(),
            raw.len()
        )));
    }
    let digest = sha256_hex(&raw);
    if digest != sha256 {
        return Err(Error::Source(format!(
            "{} 的 SHA256 为 {digest}，与锁定值 {sha256} 不符",
            path.display()
        )));
    }
    String::from_utf8(raw)
        .map_err(|error| Error::Source(format!("{} 不是合法 UTF-8：{error}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn cache_path_is_workspace_relative() {
        assert_eq!(
            cache_path(Path::new("D:/VSCode/Pinfall")),
            Path::new("D:/VSCode/Pinfall").join(CACHE_FILE)
        );
    }
}
