//! 扫描线栅格化与多分辨率降采样。
//!
//! 第一步：把多边形栅格化到 0.125° 母网格。每一行取格中心纬度，与各环求交，
//! 按奇偶规则配对得到横向填充区间；区间端点按「包含」处理，覆盖格中心即填充。
//! 同一子格被多个要素覆盖时，国家索引值更小者胜（`LAND_NO_COUNTRY` 优先）。
//! 国家填完之后再扣湖泊：湖泊多边形的填充值固定为 `SEA`，因此水体必然覆盖陆地。
//!
//! 第二步：按 4×4 或 8×8 子格聚合出目标档位。陆地覆盖率 ≥ 25% 记为陆地，
//! 国家取子格中出现次数最多者（并列取索引值更小者）。
//!
//! 第三步：盐/椒清理——去掉八邻域全海水的孤立陆地格，填补八邻域全陆地的
//! 孤立海格，保证点阵没有单格噪声。

use pinfall_types::grid::{GridLevel, LAND_NO_COUNTRY, SEA};

use crate::dataset::{Dataset, Polygon};
use crate::error::{Error, Result};
use crate::water::WaterBodies;

/// 母网格单格边长（千分之一度），即 0.125°。
pub const MASTER_CELL_DEG_MILLI: u16 = 125;
/// 降采样时判定陆地的覆盖率阈值（百分比）。
pub const COVERAGE_PERCENT: u32 = 25;
/// 几何简化容差 = 母网格边长 / 该除数（远小于半格）。
const SIMPLIFY_TOLERANCE_DIVISOR: f64 = 16.0;
/// 跨端点包含判定的浮点容差。
const SPAN_EPSILON: f64 = 1e-9;

/// 母网格：每格一个 PFGRID 国家索引原值（0 为海）。
#[derive(Debug, Clone)]
pub struct MasterGrid {
    /// 横向子格数。
    pub width: u16,
    /// 纵向子格数。
    pub height: u16,
    /// 子格边长（千分之一度）。
    pub cell_deg_milli: u16,
    /// 每格国家索引原值。
    pub country: Vec<u8>,
}

impl MasterGrid {
    /// 新建全海母网格。
    pub fn new(width: u16, height: u16, cell_deg_milli: u16) -> Result<Self> {
        if width == 0 || height == 0 || cell_deg_milli == 0 {
            return Err(Error::InvalidArgument("母网格尺寸不能为零".to_owned()));
        }
        let cells = usize::from(width) * usize::from(height);
        Ok(Self {
            width,
            height,
            cell_deg_milli,
            country: vec![SEA; cells],
        })
    }

    /// 单格边长（度）。
    fn cell_deg(&self) -> f64 {
        f64::from(self.cell_deg_milli) / 1000.0
    }

    /// 格子索引（测试辅助）。
    #[cfg(test)]
    fn index(&self, x: usize, y: usize) -> usize {
        y * usize::from(self.width) + x
    }
}

/// 把整个数据集栅格化到母网格，再扣掉水体（湖泊）。
///
/// 顺序固定：国家/陆地先填，湖泊后覆盖为 `SEA`——同一子格被国家与湖泊同时覆盖时
/// 以水体为准。这样「陆地」的定义就是「国家多边形覆盖且不是水体」，与数据源的
/// 陆地/国家属性无关，也不依赖要素遍历顺序。
pub fn rasterize_master(dataset: &Dataset, lakes: &WaterBodies) -> Result<MasterGrid> {
    let cell_deg = f64::from(MASTER_CELL_DEG_MILLI) / 1000.0;
    let width = (360.0 / cell_deg).round() as u16;
    let height = (180.0 / cell_deg).round() as u16;
    let mut grid = MasterGrid::new(width, height, MASTER_CELL_DEG_MILLI)?;
    let tolerance = cell_deg / SIMPLIFY_TOLERANCE_DIVISOR;
    let simplified = dataset.simplified(tolerance);
    for shape in simplified.shapes() {
        let value = match &shape.iso2 {
            Some(code) => simplified.value_for(code).ok_or_else(|| {
                Error::Source(format!("国家表缺少要素 ISO2 {code}，数据内部不一致"))
            })?,
            None => LAND_NO_COUNTRY,
        };
        for polygon in &shape.polygons {
            fill_polygon(&mut grid, polygon, value);
        }
    }
    // 湖泊与陆地走同一套扫描线（含孔、格中心包含判定），只是写入值为 `SEA`。
    for polygon in lakes.simplified(tolerance).polygons() {
        fill_polygon(&mut grid, polygon, SEA);
    }
    Ok(grid)
}

/// 扫描线填充单个多边形（含孔，奇偶规则）。
fn fill_polygon(grid: &mut MasterGrid, polygon: &Polygon, value: u8) {
    let cell_deg = grid.cell_deg();
    let height = usize::from(grid.height);
    let mut lat_min = f64::INFINITY;
    let mut lat_max = f64::NEG_INFINITY;
    for ring in &polygon.rings {
        for point in ring {
            lat_min = lat_min.min(point.lat);
            lat_max = lat_max.max(point.lat);
        }
    }
    if !lat_min.is_finite() || !lat_max.is_finite() {
        return;
    }
    let first_row = ((90.0 - lat_max) / cell_deg).floor().max(0.0) as usize;
    let last_row = (((90.0 - lat_min) / cell_deg).floor()).min((height - 1) as f64) as usize;
    if first_row > last_row {
        return;
    }
    let mut crossings: Vec<Vec<f64>> = vec![Vec::new(); last_row - first_row + 1];
    for ring in &polygon.rings {
        for pair in ring.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            if start.lat == end.lat {
                continue;
            }
            let (low, high) = if start.lat < end.lat {
                (start.lat, end.lat)
            } else {
                (end.lat, start.lat)
            };
            let edge_first = ((90.0 - high) / cell_deg).floor().max(0.0) as usize;
            let edge_last = (((90.0 - low) / cell_deg).floor()).min((height - 1) as f64) as usize;
            for row in edge_first.max(first_row)..=edge_last.min(last_row) {
                let lat = 90.0 - (row as f64 + 0.5) * cell_deg;
                if (start.lat > lat) != (end.lat > lat) {
                    let lon = start.lon
                        + (lat - start.lat) * (end.lon - start.lon) / (end.lat - start.lat);
                    crossings[row - first_row].push(lon);
                }
            }
        }
    }
    for (offset, lons) in crossings.iter_mut().enumerate() {
        if lons.len() < 2 {
            continue;
        }
        lons.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let row = first_row + offset;
        for pair in lons.as_chunks::<2>().0 {
            fill_span(grid, row, pair[0], pair[1], value);
        }
    }
}

/// 填充 `[start_lon, end_lon]` 与格中心相交的横向区间（端点包含）。
fn fill_span(grid: &mut MasterGrid, row: usize, start_lon: f64, end_lon: f64, value: u8) {
    let cell_deg = grid.cell_deg();
    let width = usize::from(grid.width);
    let start = ((start_lon + 180.0) / cell_deg - 0.5 - SPAN_EPSILON).ceil();
    let end = ((end_lon + 180.0) / cell_deg - 0.5 + SPAN_EPSILON).floor();
    if !start.is_finite() || !end.is_finite() {
        return;
    }
    let first = start.max(0.0) as usize;
    let last = end.min((width - 1) as f64) as usize;
    if first > last || start > end {
        return;
    }
    let base = row * width;
    for x in first..=last {
        let slot = &mut grid.country[base + x];
        if *slot == SEA || value < *slot {
            *slot = value;
        }
    }
}

/// 把母网格聚合为目标档位。
pub fn downsample(master: &MasterGrid, cell_deg_milli: u16) -> Result<GridLevel> {
    if cell_deg_milli == 0 || !cell_deg_milli.is_multiple_of(master.cell_deg_milli) {
        return Err(Error::InvalidArgument(format!(
            "目标格边长 {cell_deg_milli}‰ 必须是母网格 {}‰ 的整数倍",
            master.cell_deg_milli
        )));
    }
    let factor = usize::from(cell_deg_milli / master.cell_deg_milli);
    let width_u16 = master.width / u16::try_from(factor).expect("因子不超过 u16");
    let height_u16 = master.height / u16::try_from(factor).expect("因子不超过 u16");
    if usize::from(width_u16) * factor != usize::from(master.width)
        || usize::from(height_u16) * factor != usize::from(master.height)
    {
        return Err(Error::InvalidArgument(
            "母网格尺寸不能被目标档位整除".to_owned(),
        ));
    }
    let width = usize::from(width_u16);
    let height = usize::from(height_u16);
    let total = (factor * factor) as u32;
    let mut country = vec![SEA; width * height];
    let mut counts: Vec<(u8, u32)> = Vec::with_capacity(8);
    for y in 0..height {
        for x in 0..width {
            counts.clear();
            for sub_y in 0..factor {
                let row = (y * factor + sub_y) * usize::from(master.width) + x * factor;
                for sub_x in 0..factor {
                    let value = master.country[row + sub_x];
                    if value == SEA {
                        continue;
                    }
                    match counts.iter_mut().find(|(seen, _)| *seen == value) {
                        Some((_, count)) => *count += 1,
                        None => counts.push((value, 1)),
                    }
                }
            }
            let land: u32 = counts.iter().map(|(_, count)| count).sum();
            if land * 100 < total * COVERAGE_PERCENT || counts.is_empty() {
                continue;
            }
            let mut best = counts[0];
            for &(value, count) in &counts[1..] {
                if count > best.1 || (count == best.1 && value < best.0) {
                    best = (value, count);
                }
            }
            country[y * width + x] = best.0;
        }
    }
    clean_noise(&mut country, width, height);
    let mut land = vec![0u8; (width * height).div_ceil(8)];
    for (index, value) in country.iter().enumerate() {
        if *value != SEA {
            land[index / 8] |= 1 << (index % 8);
        }
    }
    GridLevel::new(width_u16, height_u16, cell_deg_milli, land, country).map_err(Error::from)
}

/// 去掉孤立陆地格，补上被陆地完全包围的孤立海格。
fn clean_noise(country: &mut [u8], width: usize, height: usize) {
    let mut salt = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let index = y * width + x;
            if country[index] == SEA {
                continue;
            }
            let mut enclosed = true;
            for_each_neighbor(x, y, width, height, |nx, ny| {
                if country[ny * width + nx] != SEA {
                    enclosed = false;
                }
            });
            if enclosed {
                salt.push(index);
            }
        }
    }
    for index in salt {
        country[index] = SEA;
    }

    let mut pepper = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let index = y * width + x;
            if country[index] != SEA {
                continue;
            }
            let mut enclosed = true;
            let mut counts: Vec<(u8, u32)> = Vec::with_capacity(8);
            for_each_neighbor(x, y, width, height, |nx, ny| {
                let value = country[ny * width + nx];
                if value == SEA {
                    enclosed = false;
                    return;
                }
                match counts.iter_mut().find(|(seen, _)| *seen == value) {
                    Some((_, count)) => *count += 1,
                    None => counts.push((value, 1)),
                }
            });
            if !enclosed || counts.is_empty() {
                continue;
            }
            let mut best = counts[0];
            for &(value, count) in &counts[1..] {
                if count > best.1 || (count == best.1 && value < best.0) {
                    best = (value, count);
                }
            }
            pepper.push((index, best.0));
        }
    }
    for (index, value) in pepper {
        country[index] = value;
    }
}

/// 遍历八邻域：经度方向环绕（跨 ±180°），纬度方向夹取。
fn for_each_neighbor(
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    mut visit: impl FnMut(usize, usize),
) {
    let west = (x + width - 1) % width;
    let east = (x + 1) % width;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinfall_types::grid::COUNTRY_BASE;

    const SQUARE: &str = r#"{
        "type": "FeatureCollection",
        "features": [{
            "type": "Feature",
            "properties": {"ISO_A2_EH": "AA"},
            "geometry": {
                "type": "Polygon",
                "coordinates": [[[0,0],[10,0],[10,10],[0,10],[0,0]]]
            }
        }]
    }"#;

    #[test]
    fn master_rasterizes_square_interior_only() {
        let dataset = Dataset::parse(SQUARE).expect("合法 GeoJSON");
        let master = rasterize_master(&dataset, &WaterBodies::empty()).expect("栅格化");
        assert_eq!((master.width, master.height), (2880, 1440));

        let cell_deg = master.cell_deg();
        let at = |lon: f64, lat: f64| -> u8 {
            let x = ((lon + 180.0) / cell_deg).floor() as usize;
            let y = ((90.0 - lat) / cell_deg).floor() as usize;
            master.country[master.index(x, y)]
        };
        assert_eq!(at(5.0, 5.0), COUNTRY_BASE);
        assert_eq!(at(0.2, 0.2), COUNTRY_BASE, "格中心落在内部即为陆地");
        assert_eq!(at(-1.0, 5.0), SEA);
        assert_eq!(at(5.0, 11.0), SEA);
        assert_eq!(at(10.5, 5.0), SEA);
    }

    #[test]
    fn span_endpoints_are_inclusive() {
        let mut grid = MasterGrid::new(8, 4, MASTER_CELL_DEG_MILLI).expect("母网格");
        let cell_deg = grid.cell_deg();
        let center = -180.0 + 0.5 * cell_deg;
        fill_span(&mut grid, 0, center, center + 2.0 * cell_deg, COUNTRY_BASE);
        assert_eq!(grid.country[0], COUNTRY_BASE, "起点恰为格中心时必须包含");
        assert_eq!(grid.country[1], COUNTRY_BASE);
        assert_eq!(grid.country[2], COUNTRY_BASE);
        assert_eq!(grid.country[3], SEA);
    }

    #[test]
    fn holes_subtract_interior() {
        let text = r#"{
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "properties": {"ISO_A2_EH": "AA"},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [
                        [[0,0],[10,0],[10,10],[0,10],[0,0]],
                        [[4,4],[6,4],[6,6],[4,6],[4,4]]
                    ]
                }
            }]
        }"#;
        let dataset = Dataset::parse(text).expect("合法 GeoJSON");
        let master = rasterize_master(&dataset, &WaterBodies::empty()).expect("栅格化");
        let cell_deg = master.cell_deg();
        let at = |lon: f64, lat: f64| -> u8 {
            let x = ((lon + 180.0) / cell_deg).floor() as usize;
            let y = ((90.0 - lat) / cell_deg).floor() as usize;
            master.country[master.index(x, y)]
        };
        assert_eq!(at(5.0, 5.0), SEA, "孔内必须为空");
        assert_eq!(at(2.0, 5.0), COUNTRY_BASE);
    }

    #[test]
    fn lakes_overwrite_land_and_survive_downsample() {
        // 4°×4° 的国家方块里挖一个 2°×2° 的湖：母网格里湖内必须是海，
        // 0.5° 档聚合后湖心格也必须变成海格，且不残留国家索引。
        let text = r#"{
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "properties": {"ISO_A2_EH": "AA"},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[0,0],[4,0],[4,4],[0,4],[0,0]]]
                }
            }]
        }"#;
        let lakes = r#"{
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "properties": {"name": "Lake A"},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[1,1],[3,1],[3,3],[1,3],[1,1]]]
                }
            }]
        }"#;
        let dataset = Dataset::parse(text).expect("合法 GeoJSON");
        let lakes = WaterBodies::parse(lakes).expect("合法湖泊 GeoJSON");
        let master = rasterize_master(&dataset, &lakes).expect("栅格化");
        let cell_deg = master.cell_deg();
        let at = |lon: f64, lat: f64| -> u8 {
            let x = ((lon + 180.0) / cell_deg).floor() as usize;
            let y = ((90.0 - lat) / cell_deg).floor() as usize;
            master.country[master.index(x, y)]
        };
        assert_eq!(at(2.0, 2.0), SEA, "湖心必须是水");
        assert_eq!(at(2.5, 2.5), SEA, "湖内任意格中心都必须是水");
        assert_eq!(at(0.5, 0.5), COUNTRY_BASE, "湖外必须仍是该国的陆地");
        assert_eq!(at(3.5, 3.5), COUNTRY_BASE);

        let level = downsample(&master, 500).expect("降采样");
        let (x, y) = level.cell_at(2.0, 2.0).expect("坐标在网格内");
        assert!(
            !level.is_land(x, y).expect("合法坐标"),
            "0.5° 档湖心必须是海"
        );
        assert_eq!(level.country_index(x, y).expect("合法坐标"), SEA);
        let (x, y) = level.cell_at(0.25, 0.25).expect("坐标在网格内");
        assert!(
            level.is_land(x, y).expect("合法坐标"),
            "0.5° 档湖外仍是陆地"
        );
    }

    #[test]
    fn downsample_threshold_and_majority() {
        let mut master = MasterGrid::new(4, 4, MASTER_CELL_DEG_MILLI).expect("母网格");
        // 4 个子格为 AA，1 个为 BB → 覆盖率 5/16 ≥ 25%，AA 多数。
        for index in [0usize, 1, 2, 3] {
            master.country[index] = COUNTRY_BASE;
        }
        master.country[4] = COUNTRY_BASE + 1;
        let level = downsample(&master, 500).expect("降采样");
        assert_eq!((level.width, level.height), (1, 1));
        assert_eq!(level.country_index(0, 0).expect("合法坐标"), COUNTRY_BASE);
        assert!(level.is_land(0, 0).expect("合法坐标"));

        let mut sparse = MasterGrid::new(4, 4, MASTER_CELL_DEG_MILLI).expect("母网格");
        for index in [0usize, 1, 2] {
            sparse.country[index] = COUNTRY_BASE;
        }
        let level = downsample(&sparse, 500).expect("降采样");
        assert!(
            !level.is_land(0, 0).expect("合法坐标"),
            "3/16 < 25% 必须为海"
        );
    }

    #[test]
    fn noise_is_cleaned_both_ways() {
        let mut country = vec![SEA; 25];
        // 外圈 5×5 全陆地，中心 3×3 全陆地，只有一个孤立海格。
        for y in 0..5 {
            for x in 0..5 {
                country[y * 5 + x] = COUNTRY_BASE;
            }
        }
        country[12] = SEA;
        country[0] = COUNTRY_BASE;
        clean_noise(&mut country, 5, 5);
        assert_eq!(country[12], COUNTRY_BASE, "孤立海格必须被陆地填补");

        let mut country = vec![SEA; 25];
        country[12] = COUNTRY_BASE;
        clean_noise(&mut country, 5, 5);
        assert_eq!(country[12], SEA, "孤立陆地格必须被清除");
    }
}
