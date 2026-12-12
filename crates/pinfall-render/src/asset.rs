//! PFGRID v1 资产加载：严格校验后铺成可渲染的点阵，并按显示宽度选择档位。
//!
//! 资产本身只读共享契约，任何损坏、版本不符或长度异常都必须显式报错。

use std::path::Path;

use pinfall_types::{
    COUNTRY_BASE, CellKind, CountryCode, GRID_VERSION, GridAsset, GridLevel, MAGIC, Projection,
};

use crate::error::{RenderError, Result, io_error};

/// 单个陆地点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dot {
    /// 网格横坐标。
    pub x: u16,
    /// 网格纵坐标。
    pub y: u16,
    /// 世界坐标（度）：`x = lon + 180`，`y = 90 - lat`。
    pub center: [f32; 2],
}

/// 已选档位并铺好的点阵地图。
#[derive(Debug, Clone)]
pub struct DotMap {
    asset: GridAsset,
    countries: Option<Vec<CountryCode>>,
    level_index: usize,
    dots: Vec<Dot>,
    cell_dot: Vec<u32>,
    signature: u64,
}

/// 陆地格查不到点索引时的哨兵。
const NO_DOT: u32 = u32::MAX;

/// 国家表最多容纳的国家数（`country_idx` 值域为 2..=251）。
const MAX_COUNTRIES: usize = 250;

impl DotMap {
    /// 从 PFGRID v1 字节流加载；魔数、版本、档位表与载荷长度都会被严格校验。
    pub fn load_pfgrid(bytes: &[u8]) -> Result<Self> {
        let asset = GridAsset::decode(bytes)
            .map_err(|error| RenderError::GridAsset(format!("PFGRID 解码失败：{error}")))?;
        validate_layout(bytes, &asset)?;
        Self::from_asset(asset)
    }

    /// 从磁盘加载 PFGRID 资产。
    pub fn load_path(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|error| io_error(path, error))?;
        Self::load_pfgrid(&bytes)
    }

    /// 由已构造的资产加载（编码器与测试使用）。
    pub fn from_asset(asset: GridAsset) -> Result<Self> {
        asset
            .validate()
            .map_err(|error| RenderError::GridAsset(format!("资产校验失败：{error}")))?;
        if asset.projection != Projection::Equirectangular {
            return Err(RenderError::GridGeometry(format!(
                "仅支持等距圆柱投影，实际 {:?}",
                asset.projection
            )));
        }
        for level in &asset.levels {
            validate_geometry(level)?;
        }
        let level_index = finest_level(&asset.levels);
        let mut map = Self {
            asset,
            countries: None,
            level_index,
            dots: Vec::new(),
            cell_dot: Vec::new(),
            signature: 0,
        };
        map.rebuild()?;
        Ok(map)
    }

    /// 绑定国家表（来自 `assets/world.grid.v1.meta.json` 的 `countries`）。
    pub fn with_countries(mut self, table: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut countries = Vec::new();
        for raw in table {
            if countries.len() >= MAX_COUNTRIES {
                return Err(RenderError::CountryTable(format!(
                    "国家表最多 {MAX_COUNTRIES} 项"
                )));
            }
            let code = CountryCode::new(&raw)
                .map_err(|error| RenderError::CountryTable(format!("{raw}: {error}")))?;
            countries.push(code);
        }
        for level in &self.asset.levels {
            for (cell, value) in level.country_idx.iter().enumerate() {
                if *value >= COUNTRY_BASE {
                    let slot = usize::from(*value - COUNTRY_BASE);
                    if slot >= countries.len() {
                        return Err(RenderError::CountryTable(format!(
                            "档位 {} 的格 {cell} 引用国家下标 {slot}，国家表只有 {} 项",
                            level.cell_deg_milli,
                            countries.len()
                        )));
                    }
                }
            }
        }
        self.countries = Some(countries);
        Ok(self)
    }

    /// 当前档位。
    pub fn level(&self) -> &GridLevel {
        &self.asset.levels[self.level_index]
    }

    /// 当前档位在文件中的序号。
    pub fn level_index(&self) -> usize {
        self.level_index
    }

    /// 档位数量。
    pub fn level_count(&self) -> usize {
        self.asset.levels.len()
    }

    /// 当前档位下的陆地点集合。
    pub fn dots(&self) -> &[Dot] {
        &self.dots
    }

    /// 点阵签名：档位或任一陆格变化都会更换，渲染器据此决定是否重传 GPU 缓冲。
    pub fn signature(&self) -> u64 {
        self.signature
    }

    /// 当前档位单格边长（千分之一度）。
    pub fn cell_deg_milli(&self) -> u16 {
        self.level().cell_deg_milli
    }

    /// 按显示像素宽度选档：横向格数不超过宽度的最细档；都不满足时取最粗档。
    ///
    /// 返回档位是否发生变化。
    pub fn select_level(&mut self, pixel_width: f32) -> Result<bool> {
        if !pixel_width.is_finite() || pixel_width <= 0.0 {
            return Err(RenderError::InvalidViewport(format!(
                "选档宽度必须为正的有限值，实际 {pixel_width}"
            )));
        }
        let mut finest: Option<usize> = None;
        for (index, level) in self.asset.levels.iter().enumerate() {
            if f32::from(level.width) <= pixel_width
                && finest.is_none_or(|current| {
                    level.cell_deg_milli < self.asset.levels[current].cell_deg_milli
                })
            {
                finest = Some(index);
            }
        }
        let next = finest.unwrap_or_else(|| coarsest_level(&self.asset.levels));
        if next == self.level_index {
            return Ok(false);
        }
        self.level_index = next;
        self.rebuild()?;
        Ok(true)
    }

    /// 经纬度 → 网格坐标（按当前档位）；超出世界范围返回 `None`。
    pub fn cell_at(&self, lat: f32, lon: f32) -> Option<(u16, u16)> {
        self.level().cell_at(lat, lon)
    }

    /// 网格坐标 → 点索引；海洋格返回 `None`。
    pub fn dot_of_cell(&self, x: u16, y: u16) -> Option<u32> {
        let level = self.level();
        if x >= level.width || y >= level.height {
            return None;
        }
        let index = usize::from(y) * usize::from(level.width) + usize::from(x);
        match self.cell_dot.get(index).copied() {
            Some(value) if value != NO_DOT => Some(value),
            _ => None,
        }
    }

    /// 经纬度 → 点索引；海洋格返回 `None`。
    pub fn dot_at(&self, lat: f32, lon: f32) -> Option<u32> {
        let (x, y) = self.cell_at(lat, lon)?;
        self.dot_of_cell(x, y)
    }

    /// 在半径 `max_ring` 格内寻找最近陆格点；用于城市坐标落在海岸外一格的容差。
    pub fn nearest_land_dot(&self, lat: f32, lon: f32, max_ring: u16) -> Option<u32> {
        if let Some(dot) = self.dot_at(lat, lon) {
            return Some(dot);
        }
        let level = self.level();
        let cell_deg = f64::from(level.cell_deg());
        let x0 = ((f64::from(lon) + 180.0) / cell_deg).floor();
        let y0 = ((90.0 - f64::from(lat)) / cell_deg).floor();
        if !x0.is_finite() || !y0.is_finite() {
            return None;
        }
        let origin_x = x0 as i64;
        let origin_y = y0 as i64;
        let ring = i64::from(max_ring);
        let min_x = (origin_x - ring).max(0);
        let max_x = (origin_x + ring).min(i64::from(level.width) - 1);
        let min_y = (origin_y - ring).max(0);
        let max_y = (origin_y + ring).min(i64::from(level.height) - 1);
        if min_x > max_x || min_y > max_y {
            return None;
        }
        let mut best: Option<(f32, u32)> = None;
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let Ok(x_u16) = u16::try_from(x) else {
                    continue;
                };
                let Ok(y_u16) = u16::try_from(y) else {
                    continue;
                };
                let Some(dot) = self.dot_of_cell(x_u16, y_u16) else {
                    continue;
                };
                let Ok((cell_lat, cell_lon)) = level.cell_center(x_u16, y_u16) else {
                    continue;
                };
                let dlat = cell_lat - lat;
                let dlon = cell_lon - lon;
                let distance = dlat * dlat + dlon * dlon;
                if best.is_none_or(|(current, _)| distance < current) {
                    best = Some((distance, dot));
                }
            }
        }
        best.map(|(_, dot)| dot)
    }

    /// 网格坐标反查国家；海洋、无国陆地或未绑定国家表时返回 `None`。
    pub fn country_of_cell(&self, x: u16, y: u16) -> Result<Option<CountryCode>> {
        let kind = self
            .level()
            .cell_kind(x, y)
            .map_err(|error| RenderError::GridAsset(error.to_string()))?;
        let Some(slot) = (match kind {
            CellKind::Country(slot) => Some(usize::from(slot)),
            CellKind::Sea | CellKind::LandNoCountry => None,
        }) else {
            return Ok(None);
        };
        let Some(countries) = &self.countries else {
            return Ok(None);
        };
        countries.get(slot).copied().map(Some).ok_or_else(|| {
            RenderError::CountryTable(format!(
                "国家下标 {slot} 超出国家表长度 {}",
                countries.len()
            ))
        })
    }

    /// 点索引反查国家。
    pub fn country_of_dot(&self, dot: u32) -> Result<Option<CountryCode>> {
        let Some(entry) = self.dots.get(dot as usize) else {
            return Err(RenderError::GridAsset(format!("点索引 {dot} 越界")));
        };
        self.country_of_cell(entry.x, entry.y)
    }

    /// 已绑定的国家表。
    pub fn countries(&self) -> Option<&[CountryCode]> {
        self.countries.as_deref()
    }

    /// 网格坐标的格类型（供拾取回调展示）。
    pub fn cell_kind(&self, x: u16, y: u16) -> Result<CellKind> {
        self.level()
            .cell_kind(x, y)
            .map_err(|error| RenderError::GridAsset(error.to_string()))
    }

    fn rebuild(&mut self) -> Result<()> {
        let level = &self.asset.levels[self.level_index];
        let capacity = level.cell_count();
        let mut dots = Vec::with_capacity(capacity / 3);
        let mut cell_dot = vec![NO_DOT; capacity];
        for y in 0..level.height {
            for x in 0..level.width {
                if !level
                    .is_land(x, y)
                    .map_err(|error| RenderError::GridAsset(error.to_string()))?
                {
                    continue;
                }
                let (lat, lon) = level
                    .cell_center(x, y)
                    .map_err(|error| RenderError::GridAsset(error.to_string()))?;
                let index = u32::try_from(dots.len())
                    .map_err(|_| RenderError::GridAsset("陆地点数量超出 u32".to_owned()))?;
                dots.push(Dot {
                    x,
                    y,
                    center: [lon + 180.0, 90.0 - lat],
                });
                let slot = usize::from(y) * usize::from(level.width) + usize::from(x);
                cell_dot[slot] = index;
            }
        }
        self.signature = signature(level, &dots);
        self.dots = dots;
        self.cell_dot = cell_dot;
        Ok(())
    }
}

fn finest_level(levels: &[GridLevel]) -> usize {
    levels
        .iter()
        .enumerate()
        .min_by_key(|(_, level)| level.cell_deg_milli)
        .map_or(0, |(index, _)| index)
}

fn coarsest_level(levels: &[GridLevel]) -> usize {
    levels
        .iter()
        .enumerate()
        .max_by_key(|(_, level)| level.cell_deg_milli)
        .map_or(0, |(index, _)| index)
}

fn signature(level: &GridLevel, dots: &[Dot]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    let mut merge = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(FNV_PRIME);
    };
    merge(u64::from(level.cell_deg_milli));
    merge(u64::from(level.width));
    merge(u64::from(level.height));
    for dot in dots {
        merge(u64::from(dot.x) | (u64::from(dot.y) << 16));
    }
    hash
}

fn validate_geometry(level: &GridLevel) -> Result<()> {
    let cell = u64::from(level.cell_deg_milli);
    let width = u64::from(level.width) * cell;
    let height = u64::from(level.height) * cell;
    if width != 360_000 || height != 180_000 {
        return Err(RenderError::GridGeometry(format!(
            "档位 {}‰ 的 {}×{} 格覆盖 {}‰×{}‰ 度，必须精确等于 360000‰×180000‰",
            level.cell_deg_milli, level.width, level.height, width, height
        )));
    }
    Ok(())
}

/// 严格校验 PFGRID 文件布局：头部保留位、档位表保留位、载荷连续且无尾随字节。
fn validate_layout(bytes: &[u8], asset: &GridAsset) -> Result<()> {
    const HEADER_LEN: usize = 12;
    const ENTRY_LEN: usize = 16;
    if bytes.len() < HEADER_LEN {
        return Err(RenderError::GridLayout(
            "文件长度不足 12 字节头部".to_owned(),
        ));
    }
    if bytes[..8] != MAGIC {
        return Err(RenderError::GridLayout("魔数不是 PFGRID".to_owned()));
    }
    let version = u16::from_le_bytes([bytes[8], bytes[9]]);
    if version != GRID_VERSION {
        return Err(RenderError::GridAsset(format!(
            "版本 {version} 不受支持（支持 {GRID_VERSION}）"
        )));
    }
    if bytes[11] != 0 {
        return Err(RenderError::GridLayout(format!(
            "头部保留字节必须为 0，实际 {}",
            bytes[11]
        )));
    }
    let level_count = usize::from(bytes[10]);
    if level_count != asset.levels.len() {
        return Err(RenderError::GridLayout(format!(
            "头部声明 {level_count} 个档位，解码得到 {}",
            asset.levels.len()
        )));
    }
    let table_end = HEADER_LEN + ENTRY_LEN * level_count;
    if bytes.len() < table_end {
        return Err(RenderError::GridLayout("档位表不完整".to_owned()));
    }
    let mut expected = table_end;
    for slot in 0..level_count {
        let entry = &bytes[HEADER_LEN + slot * ENTRY_LEN..HEADER_LEN + (slot + 1) * ENTRY_LEN];
        let reserved = u16::from_le_bytes([entry[6], entry[7]]);
        if reserved != 0 {
            return Err(RenderError::GridLayout(format!(
                "档位 {slot} 的保留字段必须为 0，实际 {reserved}"
            )));
        }
        let offset = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let len = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        if offset != expected {
            return Err(RenderError::GridLayout(format!(
                "档位 {slot} 的数据偏移 {offset} 与连续排布期望 {expected} 不符"
            )));
        }
        let end = offset
            .checked_add(len)
            .ok_or_else(|| RenderError::GridLayout("档位数据长度溢出".to_owned()))?;
        if end > bytes.len() {
            return Err(RenderError::GridLayout(format!(
                "档位 {slot} 的数据越过文件末尾（{end} > {}）",
                bytes.len()
            )));
        }
        expected = end;
    }
    if expected != bytes.len() {
        return Err(RenderError::GridLayout(format!(
            "文件尾部存在 {} 字节多余内容",
            bytes.len() - expected
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_bytes() -> Vec<u8> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/world.grid.sample.bin"
        );
        std::fs::read(path).expect("示例 PFGRID 必须存在")
    }

    fn synthetic_asset(width: u16, height: u16, cell_deg_milli: u16) -> GridAsset {
        let mut level = GridLevel::blank(width, height, cell_deg_milli).expect("合法空白网格");
        for y in 0..height {
            for x in 0..width {
                level.set_land(x, y).expect("合法坐标");
            }
        }
        GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level],
        }
    }

    #[test]
    fn loads_fixture_and_reports_land_dots() {
        let map = DotMap::load_pfgrid(&fixture_bytes()).expect("示例资产必须可加载");
        assert_eq!(map.level_count(), 1);
        assert_eq!(map.level().width, 36);
        assert_eq!(map.level().height, 18);
        assert_eq!(map.dots().len(), 409);
        assert!(map.dot_at(35.6895, 139.6917).is_some());
    }

    #[test]
    fn rejects_corrupt_header_and_trailing_bytes() {
        let bytes = fixture_bytes();
        let mut wrong_magic = bytes.clone();
        wrong_magic[0] = b'X';
        assert!(matches!(
            DotMap::load_pfgrid(&wrong_magic),
            Err(RenderError::GridAsset(_))
        ));

        let mut wrong_version = bytes.clone();
        wrong_version[8] = 9;
        assert!(matches!(
            DotMap::load_pfgrid(&wrong_version),
            Err(RenderError::GridAsset(_))
        ));

        let mut reserved = bytes.clone();
        reserved[11] = 1;
        assert!(matches!(
            DotMap::load_pfgrid(&reserved),
            Err(RenderError::GridLayout(_))
        ));

        let mut trailing = bytes;
        trailing.push(0);
        assert!(matches!(
            DotMap::load_pfgrid(&trailing),
            Err(RenderError::GridLayout(_))
        ));
    }

    #[test]
    fn rejects_truncated_and_broken_offsets() {
        let bytes = fixture_bytes();
        let truncated = &bytes[..bytes.len() - 1];
        assert!(DotMap::load_pfgrid(truncated).is_err());
        let mut broken = bytes;
        broken[20] = broken[20].wrapping_add(1);
        assert!(DotMap::load_pfgrid(&broken).is_err());
    }

    #[test]
    fn selects_finest_level_that_fits_and_falls_back_to_coarsest() {
        let coarse = GridLevel::blank(36, 18, 10_000).expect("合法");
        let fine = GridLevel::blank(360, 180, 1_000).expect("合法");
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![coarse, fine],
        };
        let mut map = DotMap::from_asset(asset).expect("合法资产");
        assert_eq!(map.cell_deg_milli(), 1_000);
        assert!(map.select_level(100.0).expect("选档"));
        assert_eq!(map.cell_deg_milli(), 10_000);
        assert!(!map.select_level(100.0).expect("选档"));
        assert!(map.select_level(500.0).expect("选档"));
        assert_eq!(map.cell_deg_milli(), 1_000);
        assert!(map.select_level(f32::INFINITY).is_err());
    }

    #[test]
    fn rejects_geometry_that_does_not_cover_the_world() {
        let level = GridLevel::blank(35, 18, 10_000).expect("合法");
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level],
        };
        assert!(matches!(
            DotMap::from_asset(asset),
            Err(RenderError::GridGeometry(_))
        ));
    }

    #[test]
    fn country_table_binds_and_validates_indices() {
        let asset = synthetic_asset(36, 18, 10_000);
        let mut map = DotMap::from_asset(asset).expect("合法资产");
        assert_eq!(map.country_of_cell(0, 0).expect("陆地无国家"), None);
        let mut level = map.level().clone();
        level.set_country(18, 9, COUNTRY_BASE).expect("合法国家格");
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level],
        };
        map = DotMap::from_asset(asset).expect("合法资产");
        assert_eq!(map.country_of_cell(18, 9).expect("无表"), None);
        let map = map
            .with_countries(["JP".to_owned()])
            .expect("国家表必须匹配");
        assert_eq!(
            map.country_of_cell(18, 9)
                .expect("国家反查")
                .map(|code| code.as_str().to_owned()),
            Some(String::from("JP"))
        );
        assert!(matches!(
            map.clone().with_countries(Vec::new()),
            Err(RenderError::CountryTable(_))
        ));
    }

    #[test]
    fn nearest_land_search_tolerates_one_offshore_cell() {
        let mut level = GridLevel::blank(36, 18, 10_000).expect("合法");
        level.set_land(18, 9).expect("合法");
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level],
        };
        let map = DotMap::from_asset(asset).expect("合法资产");
        assert!(map.dot_at(20.0, -40.0).is_none());
        let dot = map
            .nearest_land_dot(20.0, -40.0, 4)
            .expect("应找到邻近陆格");
        assert_eq!(map.dots()[dot as usize].x, 18);
        assert!(map.nearest_land_dot(0.0, 179.0, 1).is_none());
    }

    #[test]
    fn signature_changes_when_geometry_changes() {
        let first = DotMap::from_asset(synthetic_asset(36, 18, 10_000)).expect("合法");
        let second = DotMap::from_asset(synthetic_asset(360, 180, 1_000)).expect("合法");
        assert_ne!(first.signature(), second.signature());
        let repeat = DotMap::from_asset(synthetic_asset(36, 18, 10_000)).expect("合法");
        assert_eq!(first.signature(), repeat.signature());
    }
}
