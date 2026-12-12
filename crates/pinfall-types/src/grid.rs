//! 点阵地图资产 PFGRID v1：陆地掩码 + 每格国家索引，多分辨率同文件共存。
//!
//! 二进制布局（全部小端）：
//!
//! ```text
//! magic(8) "PFGRID\0\0" | u16 version | u8 level_count | u8 reserved(=0)
//! level_count × { u16 width | u16 height | u16 cell_deg_milli | u16 reserved(=0)
//!                 | u32 offset | u32 len }
//! payload(level) = land_bitset(ceil(w*h/8)) ++ country_idx(w*h)
//! ```
//!
//! `country_idx`：0 = 海洋，1 = 陆地但无国家归属，2..=251 = 国家表下标 + 2。

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// 资产魔数。
pub const MAGIC: [u8; 8] = *b"PFGRID\0\0";
/// 资产结构版本。
pub const GRID_VERSION: u16 = 1;
/// 海洋格子的国家索引。
pub const SEA: u8 = 0;
/// 陆地但不属于任何国家的格子索引。
pub const LAND_NO_COUNTRY: u8 = 1;
/// 国家索引起点，实际国家表下标 = 值 - [`COUNTRY_BASE`]。
pub const COUNTRY_BASE: u8 = 2;
/// 头部固定长度。
const HEADER_LEN: usize = 12;
/// 单档表项长度。
const ENTRY_LEN: usize = 16;

/// 投影方式；MVP 只支持等距圆柱，保证点阵方格等宽。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    /// 等距圆柱投影。
    Equirectangular,
}

/// 单格类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CellKind {
    /// 海洋。
    Sea,
    /// 陆地但没有国家归属。
    LandNoCountry,
    /// 属于某个国家，参数为国家表下标。
    Country(u8),
}

/// 单分辨率档位的网格数据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridLevel {
    /// 单格边长（千分之一度），1° 记为 1000。
    pub cell_deg_milli: u16,
    /// 横向格数。
    pub width: u16,
    /// 纵向格数。
    pub height: u16,
    /// 陆地掩码，长度必须为 `ceil(width * height / 8)`。
    pub land: Vec<u8>,
    /// 国家索引，长度必须为 `width * height`。
    pub country_idx: Vec<u8>,
}

impl GridLevel {
    /// 构造并校验各字段长度。
    pub fn new(
        width: u16,
        height: u16,
        cell_deg_milli: u16,
        land: Vec<u8>,
        country_idx: Vec<u8>,
    ) -> Result<Self> {
        let level = Self {
            cell_deg_milli,
            width,
            height,
            land,
            country_idx,
        };
        level.validate()?;
        Ok(level)
    }

    /// 全空白的网格，供资产生成器填充。
    pub fn blank(width: u16, height: u16, cell_deg_milli: u16) -> Result<Self> {
        let cells = usize::from(width) * usize::from(height);
        Self::new(
            width,
            height,
            cell_deg_milli,
            vec![0u8; cells.div_ceil(8)],
            vec![SEA; cells],
        )
    }

    /// 总格数。
    pub fn cell_count(&self) -> usize {
        usize::from(self.width) * usize::from(self.height)
    }

    /// 单格边长（度）。
    pub fn cell_deg(&self) -> f32 {
        f32::from(self.cell_deg_milli) / 1000.0
    }

    fn index(&self, x: u16, y: u16) -> Result<usize> {
        if x >= self.width || y >= self.height {
            return Err(Error::IndexOutOfRange("GridLevel 坐标越界"));
        }
        Ok(usize::from(y) * usize::from(self.width) + usize::from(x))
    }

    /// 该格是否为陆地。
    pub fn is_land(&self, x: u16, y: u16) -> Result<bool> {
        let index = self.index(x, y)?;
        let byte = self.land[index / 8];
        Ok(byte & (1 << (index % 8)) != 0)
    }

    /// 该格的国家索引原值。
    pub fn country_index(&self, x: u16, y: u16) -> Result<u8> {
        let index = self.index(x, y)?;
        Ok(self.country_idx[index])
    }

    /// 该格类型。
    pub fn cell_kind(&self, x: u16, y: u16) -> Result<CellKind> {
        if !self.is_land(x, y)? {
            return Ok(CellKind::Sea);
        }
        match self.country_index(x, y)? {
            LAND_NO_COUNTRY => Ok(CellKind::LandNoCountry),
            value if value >= COUNTRY_BASE => Ok(CellKind::Country(value - COUNTRY_BASE)),
            _ => Err(Error::GridCorrupt("陆地格缺少国家索引")),
        }
    }

    /// 标记为陆地（无国家归属）。
    pub fn set_land(&mut self, x: u16, y: u16) -> Result<()> {
        let index = self.index(x, y)?;
        self.land[index / 8] |= 1 << (index % 8);
        self.country_idx[index] = LAND_NO_COUNTRY;
        Ok(())
    }

    /// 标记为海洋（同时清除国家索引）。
    pub fn set_sea(&mut self, x: u16, y: u16) -> Result<()> {
        let index = self.index(x, y)?;
        self.land[index / 8] &= !(1 << (index % 8));
        self.country_idx[index] = SEA;
        Ok(())
    }

    /// 设置国家索引；值必须与陆地掩码一致。
    pub fn set_country(&mut self, x: u16, y: u16, country: u8) -> Result<()> {
        if country < COUNTRY_BASE {
            return Err(Error::InvalidConfig(
                "国家索引原值必须 >= 2，海洋与无国陆地用 set_sea / set_land".to_owned(),
            ));
        }
        let index = self.index(x, y)?;
        self.country_idx[index] = country;
        self.land[index / 8] |= 1 << (index % 8);
        Ok(())
    }

    /// 经纬度 → 网格坐标；越界返回 `None`。
    pub fn cell_at(&self, lat: f32, lon: f32) -> Option<(u16, u16)> {
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return None;
        }
        let cell_deg = f64::from(self.cell_deg());
        let x = ((f64::from(lon) + 180.0) / cell_deg).floor();
        let y = ((90.0 - f64::from(lat)) / cell_deg).floor();
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let x = u16::try_from(x as u32).ok()?;
        let y = u16::try_from(y as u32).ok()?;
        (x < self.width && y < self.height).then_some((x, y))
    }

    /// 网格坐标 → 格中心经纬度。
    pub fn cell_center(&self, x: u16, y: u16) -> Result<(f32, f32)> {
        self.index(x, y)?;
        let cell_deg = f64::from(self.cell_deg());
        let lon = -180.0 + (f64::from(x) + 0.5) * cell_deg;
        let lat = 90.0 - (f64::from(y) + 0.5) * cell_deg;
        Ok((lat as f32, lon as f32))
    }

    /// 结构校验：尺寸、长度、位图尾部补零、国家索引与陆地一致。
    pub fn validate(&self) -> Result<()> {
        if self.width == 0 || self.height == 0 || self.cell_deg_milli == 0 {
            return Err(Error::GridCorrupt("网格尺寸不能为零"));
        }
        let cells = self.cell_count();
        if self.land.len() != cells.div_ceil(8) {
            return Err(Error::GridCorrupt("陆地掩码长度不匹配"));
        }
        if self.country_idx.len() != cells {
            return Err(Error::GridCorrupt("国家索引长度不匹配"));
        }
        let spare_bits = self.land.len() * 8 - cells;
        if spare_bits > 0 {
            let last = self.land[self.land.len() - 1];
            let mask = u8::MAX << (8 - spare_bits);
            if last & mask != 0 {
                return Err(Error::GridCorrupt("陆地掩码尾部残留位非零"));
            }
        }
        for (index, country) in self.country_idx.iter().enumerate() {
            let byte = self.land[index / 8];
            let is_land = byte & (1 << (index % 8)) != 0;
            if is_land && *country == SEA {
                return Err(Error::GridCorrupt("陆地格的国家索引为海洋值"));
            }
            if !is_land && *country != SEA {
                return Err(Error::GridCorrupt("海洋格仍带有国家索引"));
            }
        }
        Ok(())
    }
}

/// 多分辨率网格资产。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridAsset {
    /// 结构版本。
    pub version: u16,
    /// 投影方式。
    pub projection: Projection,
    /// 各分辨率档位。
    pub levels: Vec<GridLevel>,
}

impl GridAsset {
    /// 序列化为 PFGRID v1 字节流。
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut out = Vec::with_capacity(HEADER_LEN + ENTRY_LEN * self.levels.len() + 1024);
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.push(u8::try_from(self.levels.len()).map_err(|_| {
            Error::InvalidConfig("网格档位数量超过 255，PFGRID v1 不支持".to_owned())
        })?);
        out.push(0);
        let table_len = ENTRY_LEN * self.levels.len();
        let mut offset = HEADER_LEN + table_len;
        let payloads: Vec<Vec<u8>> = self
            .levels
            .iter()
            .map(|level| {
                let mut payload = Vec::with_capacity(level.land.len() + level.country_idx.len());
                payload.extend_from_slice(&level.land);
                payload.extend_from_slice(&level.country_idx);
                payload
            })
            .collect();
        for (level, payload) in self.levels.iter().zip(&payloads) {
            out.extend_from_slice(&level.width.to_le_bytes());
            out.extend_from_slice(&level.height.to_le_bytes());
            out.extend_from_slice(&level.cell_deg_milli.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            let offset_u32 = u32::try_from(offset)
                .map_err(|_| Error::InvalidConfig("网格资产超过 4GiB".to_owned()))?;
            let len_u32 = u32::try_from(payload.len())
                .map_err(|_| Error::InvalidConfig("单档数据超过 4GiB".to_owned()))?;
            out.extend_from_slice(&offset_u32.to_le_bytes());
            out.extend_from_slice(&len_u32.to_le_bytes());
            offset += payload.len();
        }
        for payload in &payloads {
            out.extend_from_slice(payload);
        }
        Ok(out)
    }

    /// 从 PFGRID v1 字节流解码。
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < HEADER_LEN {
            return Err(Error::GridCorrupt("文件长度不足头部"));
        }
        if bytes[..8] != MAGIC {
            return Err(Error::GridCorrupt("魔数不匹配，不是 PFGRID 资产"));
        }
        let version = u16::from_le_bytes([bytes[8], bytes[9]]);
        if version != GRID_VERSION {
            return Err(Error::UnsupportedAssetVersion {
                found: version,
                supported: GRID_VERSION,
            });
        }
        let level_count = usize::from(bytes[10]);
        if level_count == 0 {
            return Err(Error::GridCorrupt("网格档位数量为零"));
        }
        let table_end = HEADER_LEN + ENTRY_LEN * level_count;
        if bytes.len() < table_end {
            return Err(Error::GridCorrupt("档位表不完整"));
        }
        let mut levels = Vec::with_capacity(level_count);
        for slot in 0..level_count {
            let start = HEADER_LEN + slot * ENTRY_LEN;
            let entry = &bytes[start..start + ENTRY_LEN];
            let width = u16::from_le_bytes([entry[0], entry[1]]);
            let height = u16::from_le_bytes([entry[2], entry[3]]);
            let cell_deg_milli = u16::from_le_bytes([entry[4], entry[5]]);
            let offset = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
            let len = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
            let cells = usize::from(width) * usize::from(height);
            let expected = cells.div_ceil(8) + cells;
            if len != expected {
                return Err(Error::GridCorrupt("档位数据长度与网格尺寸不匹配"));
            }
            if offset < table_end || offset + len > bytes.len() {
                return Err(Error::GridCorrupt("档位数据越界"));
            }
            let payload = &bytes[offset..offset + len];
            let (land, country_idx) = payload.split_at(cells.div_ceil(8));
            levels.push(GridLevel::new(
                width,
                height,
                cell_deg_milli,
                land.to_vec(),
                country_idx.to_vec(),
            )?);
        }
        let asset = Self {
            version,
            projection: Projection::Equirectangular,
            levels,
        };
        asset.validate()?;
        Ok(asset)
    }

    /// 结构校验：版本、档位非空、分辨率唯一。
    pub fn validate(&self) -> Result<()> {
        if self.version != GRID_VERSION {
            return Err(Error::UnsupportedAssetVersion {
                found: self.version,
                supported: GRID_VERSION,
            });
        }
        if self.levels.is_empty() {
            return Err(Error::GridCorrupt("网格档位为空"));
        }
        for (slot, level) in self.levels.iter().enumerate() {
            level.validate()?;
            if self.levels[..slot]
                .iter()
                .any(|other| other.cell_deg_milli == level.cell_deg_milli)
            {
                return Err(Error::GridCorrupt("存在重复分辨率档位"));
            }
        }
        Ok(())
    }

    /// 按单格边长（千分之一度）精确取档。
    pub fn level_with_cell_deg(&self, cell_deg_milli: u16) -> Option<&GridLevel> {
        self.levels
            .iter()
            .find(|level| level.cell_deg_milli == cell_deg_milli)
    }

    /// 依据显示像素宽度选择档位：取横向格数不超过像素宽度的最细档，否则取最粗档。
    pub fn level_for_width(&self, pixel_width: f32) -> &GridLevel {
        let mut chosen = &self.levels[0];
        for level in &self.levels {
            if f32::from(level.width) <= pixel_width && level.cell_deg_milli < chosen.cell_deg_milli
            {
                chosen = level;
            }
        }
        chosen
    }
}

/// 单档元数据（随资产一起提交，便于人工核对与 UI 标注）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridLevelMeta {
    /// 单格边长（千分之一度）。
    pub cell_deg_milli: u16,
    /// 横向格数。
    pub width: u16,
    /// 纵向格数。
    pub height: u16,
}

/// 资产元数据 sidecar。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridMeta {
    /// 结构版本。
    pub version: u16,
    /// 投影方式。
    pub projection: Projection,
    /// 数据来源说明。
    pub source: String,
    /// 数据许可。
    pub license: String,
    /// 档位列表。
    pub levels: Vec<GridLevelMeta>,
    /// 国家表；`country_idx = 下标 + 2`。
    pub countries: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> GridLevel {
        let mut level = GridLevel::blank(36, 18, 10_000).expect("空白网格合法");
        level.set_land(20, 5).expect("合法坐标");
        level.set_country(20, 6, COUNTRY_BASE).expect("合法坐标");
        level
    }

    #[test]
    fn blank_grid_is_valid() {
        sample().validate().expect("空白网格必须合法");
    }

    #[test]
    fn land_bitset_and_country_index() {
        let level = sample();
        assert!(level.is_land(20, 5).expect("合法坐标"));
        assert!(!level.is_land(20, 7).expect("合法坐标"));
        assert_eq!(
            level.cell_kind(20, 5).expect("合法坐标"),
            CellKind::LandNoCountry
        );
        assert_eq!(
            level.cell_kind(20, 6).expect("合法坐标"),
            CellKind::Country(0)
        );
        assert_eq!(level.cell_kind(0, 0).expect("合法坐标"), CellKind::Sea);
        assert!(level.is_land(99, 0).is_err());
    }

    #[test]
    fn coordinate_roundtrip() {
        let level = sample();
        let (x, y) = level.cell_at(35.6895, 139.6917).expect("东京在网格内");
        let (lat, lon) = level.cell_center(x, y).expect("合法坐标");
        assert!((lat - 35.0).abs() < 5.0, "lat={lat}");
        assert!((lon - 135.0).abs() < 5.0, "lon={lon}");
        assert!(level.cell_at(91.0, 0.0).is_none());
        assert!(level.cell_at(0.0, 181.0).is_none());
    }

    #[test]
    fn encode_decode_roundtrip() {
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![sample()],
        };
        let bytes = asset.encode().expect("编码");
        let decoded = GridAsset::decode(&bytes).expect("解码");
        assert_eq!(decoded, asset);
        assert_eq!(decoded.encode().expect("再编码"), bytes);
    }

    #[test]
    fn decode_rejects_corruption() {
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![sample()],
        };
        let bytes = asset.encode().expect("编码");
        let mut wrong_magic = bytes.clone();
        wrong_magic[0] = b'X';
        assert!(matches!(
            GridAsset::decode(&wrong_magic),
            Err(Error::GridCorrupt(_))
        ));
        let mut wrong_version = bytes.clone();
        wrong_version[8] = 9;
        assert!(matches!(
            GridAsset::decode(&wrong_version),
            Err(Error::UnsupportedAssetVersion { .. })
        ));
        assert!(matches!(
            GridAsset::decode(&bytes[..8]),
            Err(Error::GridCorrupt(_))
        ));
    }

    #[test]
    fn level_for_width_picks_finest_that_fits() {
        let coarse = GridLevel::blank(36, 18, 10_000).expect("合法");
        let fine = GridLevel::blank(360, 180, 1_000).expect("合法");
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![coarse, fine],
        };
        assert_eq!(asset.level_for_width(500.0).cell_deg_milli, 1_000);
        assert_eq!(asset.level_for_width(100.0).cell_deg_milli, 10_000);
    }
}
