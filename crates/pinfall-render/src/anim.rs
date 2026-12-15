//! 动效状态机：把 `HeatField` 的七种状态映射为纯时间函数。
//!
//! 给定起点时间与任意时刻 `t`，输出的点集完全确定；不读系统时钟、不使用随机数，
//! 因此离屏渲染可以逐帧复现同一画面。

use std::collections::{BTreeMap, BTreeSet};

use pinfall_types::{HeatCell, HeatField, HotState, PlaceId, Trend};

use crate::asset::DotMap;
use crate::error::{RenderError, Result};
use crate::theme::Motion;

/// 城市/国家坐标偏离海岸时允许搜索的格数。
const NEAREST_LAND_RING: u16 = 4;

/// 一个热点在场景中的稳定描述。
#[derive(Debug, Clone, PartialEq)]
pub struct Hotspot {
    /// 地点标识。
    pub place: PlaceId,
    /// 英文名。
    pub name_en: String,
    /// 中文名。
    pub name_zh: String,
    /// 本窗口热度。
    pub heat: f32,
    /// 上一窗口热度（无历史为 0）。
    pub prev_heat: f32,
    /// 状态。
    pub state: HotState,
    /// 趋势。
    pub trend: Trend,
    /// 当前所在陆格的点索引。
    pub dot: u32,
    /// 迁移前的点索引；仅 `Migrated` 状态且能配对旧热点时存在。
    pub prev_dot: Option<u32>,
}

/// 单帧中的一个可见点（迁移会产生旧点与新点两项）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DotSample {
    /// 陆格点索引。
    pub dot: u32,
    /// 透明度倍率。
    pub alpha: f32,
    /// 点径倍率。
    pub scale: f32,
    /// 屏幕纵向偏移（逻辑像素，正值向下）。
    pub lift_px: f32,
    /// 用于取色的热度（升温动画期间会插值）。
    pub heat: f32,
    /// 是否为迁移残影。
    pub trail: bool,
}

/// 由一份热度场构建的动效场景。
#[derive(Debug, Clone)]
pub struct HeatScene {
    hotspots: Vec<Hotspot>,
    start_ms: f64,
    motion: Motion,
    map_signature: u64,
    cell_deg_milli: u16,
}

impl HeatScene {
    /// 构建场景；`prev` 用于判定升温插值与迁移动画的旧位置。
    pub fn new(
        map: &DotMap,
        prev: Option<&HeatField>,
        field: &HeatField,
        motion: Motion,
        start_ms: f64,
    ) -> Result<Self> {
        field
            .validate()
            .map_err(|error| RenderError::HeatField(error.to_string()))?;
        if let Some(prev) = prev {
            prev.validate()
                .map_err(|error| RenderError::HeatField(format!("上一窗口：{error}")))?;
        }

        let mut prev_by_place: BTreeMap<PlaceId, &HeatCell> = BTreeMap::new();
        let mut orphan_prev: Vec<&HeatCell> = Vec::new();
        let next_places: BTreeSet<PlaceId> =
            field.cells.iter().map(|cell| cell.place.clone()).collect();
        if let Some(prev) = prev {
            for cell in &prev.cells {
                prev_by_place.insert(cell.place.clone(), cell);
                if !next_places.contains(&cell.place) {
                    orphan_prev.push(cell);
                }
            }
            orphan_prev.sort_by(|a, b| pinfall_types::cmp_cells(a, b));
        }
        let mut orphan_iter = orphan_prev.into_iter();

        let mut hotspots = Vec::with_capacity(field.cells.len());
        for cell in &field.cells {
            let dot = dot_for(map, cell.lat, cell.lon, &cell.place)?;
            let prev_cell = if cell.state == HotState::Migrated {
                orphan_iter.next()
            } else {
                prev_by_place.get(&cell.place).copied()
            };
            let prev_dot = prev_cell
                .map(|old| dot_for(map, old.lat, old.lon, &old.place))
                .transpose()?;
            let prev_heat = prev_by_place.get(&cell.place).map_or(0.0, |old| old.heat);
            hotspots.push(Hotspot {
                place: cell.place.clone(),
                name_en: cell.name_en.clone(),
                name_zh: cell.name_zh.clone(),
                heat: cell.heat,
                prev_heat,
                state: cell.state,
                trend: cell.trend,
                dot,
                prev_dot,
            });
        }

        Ok(Self {
            hotspots,
            start_ms,
            motion,
            map_signature: map.signature(),
            cell_deg_milli: map.cell_deg_milli(),
        })
    }

    /// 场景中的热点（与热度场顺序一致，按热度降序）。
    pub fn hotspots(&self) -> &[Hotspot] {
        &self.hotspots
    }

    /// 按键取热点。
    pub fn hotspot(&self, index: usize) -> Option<&Hotspot> {
        self.hotspots.get(index)
    }

    /// 是否没有热点。
    pub fn is_empty(&self) -> bool {
        self.hotspots.is_empty()
    }

    /// 构建时的点阵签名，用于检测地图档位变化。
    pub fn map_signature(&self) -> u64 {
        self.map_signature
    }

    /// 构建时的单格边长（千分之一度）。
    pub fn cell_deg_milli(&self) -> u16 {
        self.cell_deg_milli
    }

    /// 时间轴起点（毫秒）。
    pub fn start_ms(&self) -> f64 {
        self.start_ms
    }

    /// 动效令牌。
    pub fn motion(&self) -> Motion {
        self.motion
    }

    /// 在时刻 `t_ms` 采样全部可见点；同一输入必然得到同一输出。
    pub fn sample(&self, t_ms: f64) -> Vec<DotSample> {
        let elapsed = (t_ms - self.start_ms).max(0.0) as f32;
        let mut samples = Vec::with_capacity(self.hotspots.len() + 4);
        for hotspot in &self.hotspots {
            match hotspot.state {
                HotState::Migrated => sample_migrated(hotspot, self.motion, elapsed, &mut samples),
                _ => samples.push(sample_simple(hotspot, self.motion, elapsed)),
            }
        }
        samples
    }

    /// 采样单个热点在时刻 `t_ms` 的可见点；迁移换位间隙可能为空。
    pub fn sample_hotspot(&self, index: usize, t_ms: f64) -> Vec<DotSample> {
        let Some(hotspot) = self.hotspots.get(index) else {
            return Vec::new();
        };
        let elapsed = (t_ms - self.start_ms).max(0.0) as f32;
        let mut samples = Vec::with_capacity(2);
        match hotspot.state {
            HotState::Migrated => sample_migrated(hotspot, self.motion, elapsed, &mut samples),
            _ => samples.push(sample_simple(hotspot, self.motion, elapsed)),
        }
        samples
    }

    /// 时刻 `t_ms` 是否仍在动效中；用于上层决定是否继续请求重绘。
    pub fn is_active(&self, t_ms: f64) -> bool {
        let longest = self
            .motion
            .erupt_ms
            .max(self.motion.heat_ms)
            .max(self.motion.fade_ms)
            .max(self.motion.migrate_ms);
        longest > 0 && (t_ms - self.start_ms) < f64::from(longest)
    }
}

fn dot_for(map: &DotMap, lat: f32, lon: f32, place: &PlaceId) -> Result<u32> {
    map.nearest_land_dot(lat, lon, NEAREST_LAND_RING)
        .ok_or_else(|| RenderError::HeatNotOnLand {
            place: place.display_token(),
        })
}

fn progress(elapsed: f32, duration_ms: u32) -> f32 {
    if duration_ms == 0 {
        1.0
    } else {
        (elapsed / duration_ms as f32).clamp(0.0, 1.0)
    }
}

/// 静止状态下的透明度、点径倍率与下沉量。
fn steady(state: HotState) -> (f32, f32, f32) {
    match state {
        HotState::Cooling => (0.55, 1.0, 2.0),
        HotState::Fading => (0.30, 1.0, 4.0),
        _ => (1.0, 1.0, 0.0),
    }
}

fn sample_simple(hotspot: &Hotspot, motion: Motion, elapsed: f32) -> DotSample {
    let (steady_alpha, steady_scale, steady_lift) = steady(hotspot.state);
    match hotspot.state {
        HotState::Erupting => {
            let eased = motion.ease(progress(elapsed, motion.erupt_ms));
            DotSample {
                dot: hotspot.dot,
                alpha: eased,
                scale: 0.6 + 0.4 * eased,
                lift_px: -10.0 * (1.0 - eased),
                heat: hotspot.heat,
                trail: false,
            }
        }
        HotState::Heating => {
            let eased = motion.ease(progress(elapsed, motion.heat_ms));
            DotSample {
                dot: hotspot.dot,
                alpha: steady_alpha,
                scale: steady_scale,
                lift_px: steady_lift,
                heat: hotspot.prev_heat + (hotspot.heat - hotspot.prev_heat) * eased,
                trail: false,
            }
        }
        HotState::Cooling | HotState::Fading => {
            let eased = motion.ease(progress(elapsed, motion.fade_ms));
            DotSample {
                dot: hotspot.dot,
                alpha: 1.0 + (steady_alpha - 1.0) * eased,
                scale: steady_scale,
                lift_px: steady_lift * eased,
                heat: hotspot.heat,
                trail: false,
            }
        }
        HotState::Unknown | HotState::New | HotState::Sustained | HotState::Migrated => DotSample {
            dot: hotspot.dot,
            alpha: steady_alpha,
            scale: steady_scale,
            lift_px: steady_lift,
            heat: hotspot.heat,
            trail: false,
        },
    }
}

fn sample_migrated(hotspot: &Hotspot, motion: Motion, elapsed: f32, samples: &mut Vec<DotSample>) {
    let p = progress(elapsed, motion.migrate_ms);
    if p >= 1.0 {
        samples.push(DotSample {
            dot: hotspot.dot,
            alpha: 1.0,
            scale: 1.0,
            lift_px: 0.0,
            heat: hotspot.heat,
            trail: false,
        });
        return;
    }
    const OLD_END: f32 = 0.45;
    const NEW_START: f32 = 0.55;
    if p < OLD_END {
        if let Some(prev) = hotspot.prev_dot {
            let eased = motion.ease(p / OLD_END);
            samples.push(DotSample {
                dot: prev,
                alpha: 1.0 - eased,
                scale: 1.0 - 0.2 * eased,
                lift_px: 0.0,
                heat: hotspot.prev_heat,
                trail: true,
            });
        }
    } else if p > NEW_START {
        let eased = motion.ease((p - NEW_START) / (1.0 - NEW_START));
        samples.push(DotSample {
            dot: hotspot.dot,
            alpha: eased,
            scale: 0.7 + 0.3 * eased,
            lift_px: -8.0 * (1.0 - eased),
            heat: hotspot.heat,
            trail: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use pinfall_types::{
        Breakdown, CellBaseline, CityId, GRID_VERSION, Granularity, GridAsset, GridLevel,
        Normalization, Projection, Provenance, StateBasis, TimeQualityDistribution, Window,
    };

    fn window() -> Window {
        let end = Utc
            .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻");
        Window::ending_at(end, Granularity::Day).expect("合法窗口")
    }

    fn map() -> DotMap {
        let mut level = GridLevel::blank(36, 18, 10_000).expect("合法网格");
        for y in 0..18 {
            for x in 0..36 {
                level.set_land(x, y).expect("合法坐标");
            }
        }
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level],
        };
        DotMap::from_asset(asset).expect("合法资产")
    }

    fn breakdown() -> Breakdown {
        Breakdown {
            coverage: 0.5,
            sources: 0.5,
            velocity: 0.5,
            recency: 0.5,
            concentration: 0.5,
            coverage_raw: 10,
            sources_raw: 3,
            velocity_z: 1.0,
            concentration_raw: 0.3,
        }
    }

    fn cell(id: i64, lat: f32, lon: f32, heat: f32, state: HotState) -> HeatCell {
        HeatCell {
            place: PlaceId::City(CityId::new(id).expect("合法城市")),
            name_en: format!("City{id}"),
            name_zh: format!("城{id}"),
            lat,
            lon,
            heat,
            raw_score: 10.0,
            breakdown: breakdown(),
            baseline: CellBaseline {
                windows: 28,
                zero_windows: 0,
                mean_coverage: 10.0,
                std_coverage: 1.0,
                state_basis: StateBasis::Statistical,
                z_saturated: false,
            },
            degenerate_components: Vec::new(),
            top_keywords: Vec::new(),
            state,
            trend: Trend::Up,
            doc_count: 10,
            independent_sources: 3,
        }
    }

    fn provenance() -> Provenance {
        Provenance {
            input_documents: 10,
            publishers: 3,
            unanchored_documents: 0,
            deduplicated_documents: 0,
            gdelt_batches_observed: 0,
            gdelt_batches_expected: None,
            normalization: Normalization::MinMax,
            time_quality: TimeQualityDistribution {
                precisely_published: 10,
                day_only: 0,
                batch_only: 0,
            },
            baseline_windows: 28,
            min_history_windows: 14,
            sustained_windows_reachable: true,
        }
    }

    fn field(cells: Vec<HeatCell>) -> HeatField {
        let mut field = HeatField {
            schema: HeatField::SCHEMA,
            algo_version: "heat-0.4.0+geo-0.3.0+kw-0.3.0+src-0.1.0".to_owned(),
            window: window(),
            generated_at: Utc::now(),
            provenance: provenance(),
            cells,
            keywords: Vec::new(),
        };
        pinfall_types::sort_cells(&mut field.cells);
        field.validate().expect("测试热度场必须合法");
        field
    }

    fn center(map: &DotMap, x: u16, y: u16) -> (f32, f32) {
        map.level().cell_center(x, y).expect("合法坐标")
    }

    #[test]
    fn empty_field_produces_empty_scene() {
        let map = map();
        let field = field(Vec::new());
        let scene = HeatScene::new(&map, None, &field, Motion::instant(), 0.0).expect("场景");
        assert!(scene.is_empty());
        assert!(scene.sample(0.0).is_empty());
    }

    #[test]
    fn scene_reports_active_only_inside_the_longest_transition() {
        let map = map();
        let (lat, lon) = center(&map, 18, 9);
        let field = field(vec![cell(1, lat, lon, 0.5, HotState::Erupting)]);
        let motion = Motion {
            erupt_ms: 260,
            heat_ms: 180,
            fade_ms: 120,
            migrate_ms: 300,
            ..Motion::instant()
        };
        let scene = HeatScene::new(&map, None, &field, motion, 1_000.0).expect("场景");
        assert!(scene.is_active(1_000.0));
        assert!(scene.is_active(1_299.0));
        assert!(!scene.is_active(1_300.0));

        let instant = HeatScene::new(&map, None, &field, Motion::instant(), 0.0).expect("零时长");
        assert!(!instant.is_active(0.0));
    }

    #[test]
    fn erupting_scales_up_and_drops_in() {
        let map = map();
        let (lat, lon) = center(&map, 18, 9);
        let field = field(vec![cell(1, lat, lon, 0.9, HotState::Erupting)]);
        let scene = HeatScene::new(&map, None, &field, Motion::instant(), 0.0).expect("场景");
        let samples = scene.sample(0.0);
        assert_eq!(samples.len(), 1);
        assert!((samples[0].alpha - 1.0).abs() < 1e-6);
        assert!((samples[0].scale - 1.0).abs() < 1e-6);
        assert!((samples[0].lift_px - 0.0).abs() < 1e-6);

        let motion = Motion {
            erupt_ms: 260,
            ..Motion::instant()
        };
        let scene = HeatScene::new(&map, None, &field, motion, 1_000.0).expect("场景");
        let start = scene.sample(1_000.0);
        assert!(start[0].alpha.abs() < 1e-6);
        assert!((start[0].scale - 0.6).abs() < 1e-6);
        assert!((start[0].lift_px + 10.0).abs() < 1e-6);
        let mid = scene.sample(1_130.0);
        assert!(mid[0].alpha > 0.0 && mid[0].alpha < 1.0);
        assert!(mid[0].lift_px < 0.0 && mid[0].lift_px > -10.0);
        let done = scene.sample(1_400.0);
        assert!((done[0].alpha - 1.0).abs() < 1e-6);
        assert!((done[0].scale - 1.0).abs() < 1e-6);
        assert!((done[0].lift_px).abs() < 1e-6);
    }

    #[test]
    fn heating_interpolates_heat_and_cooling_sinks() {
        let map = map();
        let (lat, lon) = center(&map, 18, 9);
        let prev = field(vec![cell(1, lat, lon, 0.2, HotState::Sustained)]);
        let heating = field(vec![cell(1, lat, lon, 0.8, HotState::Heating)]);
        let motion = Motion {
            heat_ms: 420,
            fade_ms: 900,
            ..Motion::instant()
        };
        let scene = HeatScene::new(&map, Some(&prev), &heating, motion, 0.0).expect("场景");
        assert!((scene.sample(0.0)[0].heat - 0.2).abs() < 1e-6);
        let mid = scene.sample(210.0)[0].heat;
        assert!(mid > 0.2 && mid < 0.8);
        assert!((scene.sample(500.0)[0].heat - 0.8).abs() < 1e-6);

        let cooling = field(vec![cell(1, lat, lon, 0.5, HotState::Cooling)]);
        let scene = HeatScene::new(&map, None, &cooling, motion, 0.0).expect("场景");
        let settled = scene.sample(900.0)[0];
        assert!((settled.alpha - 0.55).abs() < 1e-5);
        assert!((settled.lift_px - 2.0).abs() < 1e-5);
        let fading = field(vec![cell(1, lat, lon, 0.5, HotState::Fading)]);
        let scene = HeatScene::new(&map, None, &fading, motion, 0.0).expect("场景");
        let settled = scene.sample(900.0)[0];
        assert!((settled.alpha - 0.30).abs() < 1e-5);
        assert!((settled.lift_px - 4.0).abs() < 1e-5);
    }

    #[test]
    fn migrates_old_dot_out_before_new_dot_drops() {
        let map = map();
        let (old_lat, old_lon) = center(&map, 8, 5);
        let (new_lat, new_lon) = center(&map, 26, 12);
        let prev = field(vec![cell(1, old_lat, old_lon, 0.9, HotState::Sustained)]);
        let next = field(vec![cell(2, new_lat, new_lon, 0.8, HotState::Migrated)]);
        let motion = Motion {
            migrate_ms: 700,
            ..Motion::instant()
        };
        let scene = HeatScene::new(&map, Some(&prev), &next, motion, 0.0).expect("场景");
        let hotspot = &scene.hotspots()[0];
        assert!(hotspot.prev_dot.is_some());
        assert_ne!(hotspot.dot, hotspot.prev_dot.expect("旧点"));

        let old = scene.sample(0.0);
        assert_eq!(old.len(), 1);
        assert!(old[0].trail);
        assert!((old[0].alpha - 1.0).abs() < 1e-6);
        assert!(scene.sample(350.0).is_empty(), "换位间隙不应出现新点");
        let new = scene.sample(600.0);
        assert_eq!(new.len(), 1);
        assert!(!new[0].trail);
        assert!(new[0].alpha > 0.0);
        let done = scene.sample(800.0);
        assert_eq!(done.len(), 1);
        assert!((done[0].alpha - 1.0).abs() < 1e-6);
        assert_eq!(done[0].dot, hotspot.dot);
    }

    #[test]
    fn unknown_is_static_and_does_not_erupt() {
        let map = map();
        let (lat, lon) = center(&map, 18, 9);
        let prev = field(vec![cell(1, lat, lon, 0.2, HotState::Sustained)]);
        let unknown = field(vec![cell(1, lat, lon, 0.8, HotState::Unknown)]);
        let motion = Motion {
            erupt_ms: 260,
            heat_ms: 420,
            fade_ms: 900,
            ..Motion::instant()
        };
        let scene = HeatScene::new(&map, Some(&prev), &unknown, motion, 1_000.0).expect("场景");
        let expected = DotSample {
            dot: scene.hotspots()[0].dot,
            alpha: 1.0,
            scale: 1.0,
            lift_px: 0.0,
            heat: 0.8,
            trail: false,
        };
        for at in [1_000.0, 1_130.0, 2_000.0] {
            assert_eq!(scene.sample(at), vec![expected]);
        }
    }

    #[test]
    fn sampling_is_deterministic() {
        let map = map();
        let (lat, lon) = center(&map, 18, 9);
        let field = field(vec![
            cell(1, lat, lon, 0.9, HotState::Erupting),
            cell(2, lat, lon, 0.7, HotState::Heating),
        ]);
        let motion = Motion {
            erupt_ms: 260,
            heat_ms: 420,
            ..Motion::instant()
        };
        let scene = HeatScene::new(&map, None, &field, motion, 12.5).expect("场景");
        assert_eq!(scene.sample(64.25), scene.sample(64.25));
    }

    #[test]
    fn heat_cell_off_land_is_reported() {
        let mut level = GridLevel::blank(36, 18, 10_000).expect("合法");
        level.set_land(18, 9).expect("合法");
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level],
        };
        let map = DotMap::from_asset(asset).expect("合法资产");
        let field = field(vec![cell(1, -40.0, 150.0, 0.5, HotState::Heating)]);
        let error =
            HeatScene::new(&map, None, &field, Motion::instant(), 0.0).expect_err("必须显式报错");
        assert!(matches!(error, RenderError::HeatNotOnLand { .. }));
    }
}
