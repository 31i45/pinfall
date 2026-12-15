//! 纯场景帧：把地图、动效场景、相机与悬停状态折叠成「基础陆地点 + 热点实例 + 悬停环」。
//!
//! 本模块不含 wgpu、egui 与 IO，也不做任何颜色选择：颜色仍由渲染器按主题 ramp 决定，
//! 悬停环的颜色由调用方显式传入。这样 headless 断言只依赖几何与控制，不依赖 GPU。
//!
//! 基础层只随 `(地图签名, 档位, 步长)` 变化，渲染器据此决定是否重传顶点缓冲。

use crate::anim::HeatScene;
use crate::asset::DotMap;
use crate::camera::Camera;
use crate::error::{RenderError, Result};
use crate::picking::Hover;
use crate::sample::{DotPitch, SampleStep, sample_step};
use crate::theme::{Rgba8, Theme};

/// 基础层标识：地图签名 + 档位 + 抽样步长。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseKey {
    /// 点阵签名（档位或任一陆格变化都会更换）。
    pub map_signature: u64,
    /// 档位单格边长（千分之一度）。
    pub cell_deg_milli: u16,
    /// 抽样步长（格）。
    pub stride: u16,
}

/// 当前档位按步长抽出的陆地点（世界坐标，`x = lon + 180`、`y = 90 - lat`）。
#[derive(Debug, Clone, PartialEq)]
pub struct BaseLayer {
    key: BaseKey,
    points: Vec<[f32; 2]>,
}

impl BaseLayer {
    /// 基础层标识。
    pub fn key(&self) -> BaseKey {
        self.key
    }

    /// 抽样后的陆地点世界坐标。
    pub fn points(&self) -> &[[f32; 2]] {
        &self.points
    }

    /// 点数。
    pub fn len(&self) -> usize {
        self.points.len()
    }

    /// 是否没有陆地点。
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
}

/// 单个热点实例：只描述几何与强度，颜色由渲染器按主题决定。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpotInstance {
    /// 世界坐标（度）。
    pub world: [f32; 2],
    /// 用于取色的热度（升温动画期间为插值结果）。
    pub heat: f32,
    /// 动画透明度倍率。
    pub alpha: f32,
    /// 点径倍率（已含热度放大与动效缩放）。
    pub size_scale: f32,
    /// 屏幕纵向偏移（逻辑像素，正值向下）。
    pub lift_px: f32,
    /// 光晕强度（已含主题曲线与透明度）。
    pub glow: f32,
    /// 是否为迁移残影；渲染器用它选择残影色。
    pub trail: bool,
}

/// 悬停/选中环（物理像素）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RingInstance {
    /// 屏幕中心。
    pub center_px: [f32; 2],
    /// 半径。
    pub radius_px: f32,
    /// 环颜色（由调用方给定，场景层不查主题）。
    pub color: Rgba8,
}

/// 一帧纯场景数据。
#[derive(Debug, Clone, PartialEq)]
pub struct SceneFrame {
    /// 基础陆地点。
    pub base: BaseLayer,
    /// 热点实例（顺序与 [`HeatScene::sample`] 一致）。
    pub spots: Vec<SpotInstance>,
    /// 悬停/选中环。
    pub ring: Option<RingInstance>,
}

impl SceneFrame {
    /// 按相机与主题抽样并构建一帧。
    ///
    /// `t_ms` 是动效时间轴上的绝对时刻；`ring_color` 是调用方选定的悬停环颜色。
    pub fn build(
        map: &DotMap,
        scene: Option<&HeatScene>,
        camera: &Camera,
        theme: &Theme,
        t_ms: f64,
        hover: Option<Hover>,
        ring_color: Rgba8,
    ) -> Result<Self> {
        Self::build_with_base(map, scene, camera, theme, t_ms, hover, ring_color, None)
    }

    /// 同 [`Self::build`]，但可传入上一帧的基础层。
    ///
    /// 基础层只随 `(地图签名, 档位, 步长)` 变化：键一致时直接复用缓存顶点，
    /// 仅重建热点；键不一致才重新抽样。上层据此避免每帧重扫全部陆格。
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_base(
        map: &DotMap,
        scene: Option<&HeatScene>,
        camera: &Camera,
        theme: &Theme,
        t_ms: f64,
        hover: Option<Hover>,
        ring_color: Rgba8,
        cached_base: Option<&BaseLayer>,
    ) -> Result<Self> {
        if let Some(scene) = scene
            && scene.map_signature() != map.signature()
        {
            return Err(RenderError::SceneMapMismatch {
                scene_deg_milli: scene.cell_deg_milli(),
                map_deg_milli: map.cell_deg_milli(),
            });
        }

        let viewport = camera.viewport();
        let pitch = DotPitch::new(theme.map.dot_size_px, theme.map.dot_gap_px)?;
        let step = sample_step(
            map.level(),
            camera.zoom(),
            [viewport.width_px, viewport.height_px],
            pitch,
        )?;

        let key = BaseKey {
            map_signature: map.signature(),
            cell_deg_milli: step.cell_deg_milli,
            stride: step.stride,
        };
        let base = match cached_base {
            Some(cached) if cached.key == key => cached.clone(),
            _ => BaseLayer {
                key,
                points: sample_base(map, step),
            },
        };

        let mut spots = Vec::new();
        if let Some(scene) = scene.filter(|scene| !scene.is_empty()) {
            for sample in scene.sample(t_ms) {
                let entry = map.dots().get(sample.dot as usize).ok_or_else(|| {
                    RenderError::GridAsset(format!("热点引用的点索引 {} 越界", sample.dot))
                })?;
                spots.push(SpotInstance {
                    world: entry.center,
                    heat: sample.heat,
                    alpha: sample.alpha,
                    size_scale: if sample.trail {
                        sample.scale
                    } else {
                        sample.scale * theme.hotspot_size_scale(sample.heat)
                    },
                    lift_px: sample.lift_px,
                    glow: if sample.trail {
                        0.0
                    } else {
                        theme.hotspot_glow(sample.heat) * sample.alpha
                    },
                    trail: sample.trail,
                });
            }
        }

        Ok(Self {
            base,
            spots,
            ring: hover.map(|hover| RingInstance {
                center_px: hover.screen_px,
                radius_px: hover.radius_px,
                color: ring_color,
            }),
        })
    }
}

/// 按步长过滤陆地点；与渲染循环「x、y 各跨 stride 格」完全等价。
fn sample_base(map: &DotMap, step: SampleStep) -> Vec<[f32; 2]> {
    let stride = u32::from(step.stride.max(1));
    map.dots()
        .iter()
        .filter(|dot| u32::from(dot.x) % stride == 0 && u32::from(dot.y) % stride == 0)
        .map(|dot| dot.center)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use pinfall_types::{
        Breakdown, COUNTRY_BASE, CellBaseline, CityId, GRID_VERSION, Granularity, GridAsset,
        GridLevel, HeatCell, HeatField, HotState, Normalization, PlaceId, Projection, Provenance,
        StateBasis, TimeQualityDistribution, Trend, Window,
    };

    fn fine_map() -> DotMap {
        let mut level = GridLevel::blank(720, 360, 500).expect("合法网格");
        for y in 0..360 {
            for x in 0..720 {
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

    fn map() -> DotMap {
        let mut level = GridLevel::blank(36, 18, 10_000).expect("合法网格");
        for y in 0..18 {
            for x in 0..36 {
                level.set_land(x, y).expect("合法坐标");
            }
        }
        level.set_country(18, 9, COUNTRY_BASE).expect("国家格");
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level],
        };
        DotMap::from_asset(asset).expect("合法资产")
    }

    fn field(map: &DotMap, heat: f32) -> HeatField {
        let (lat, lon) = map.level().cell_center(18, 9).expect("合法坐标");
        let end = Utc
            .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻");
        HeatField {
            schema: HeatField::SCHEMA,
            algo_version: "heat-0.4.0+geo-0.3.0+kw-0.2.0+src-0.1.0".to_owned(),
            window: Window::ending_at(end, Granularity::Day).expect("合法窗口"),
            generated_at: Utc::now(),
            provenance: Provenance {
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
            },
            cells: vec![HeatCell {
                place: PlaceId::City(CityId::new(1).expect("合法城市")),
                name_en: String::from("Tokyo"),
                name_zh: String::from("东京"),
                lat,
                lon,
                heat,
                raw_score: 10.0,
                breakdown: Breakdown {
                    coverage: 0.5,
                    sources: 0.5,
                    velocity: 0.5,
                    recency: 0.5,
                    concentration: 0.5,
                    coverage_raw: 10,
                    sources_raw: 3,
                    velocity_z: 1.0,
                    concentration_raw: 0.3,
                },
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
                state: HotState::Sustained,
                trend: Trend::Up,
                doc_count: 10,
                independent_sources: 3,
            }],
            keywords: Vec::new(),
        }
    }

    fn camera(zoom: f32) -> Camera {
        let viewport = crate::camera::Viewport::new(1280.0, 720.0, 1.0).expect("合法视口");
        let mut camera = Camera::new(viewport);
        camera.set_zoom(zoom).expect("合法缩放");
        camera
    }

    fn theme() -> Theme {
        Theme::embedded().expect("主题")
    }

    #[test]
    fn base_layer_only_depends_on_signature_level_and_stride() {
        let map = fine_map();
        let theme = theme();
        let first = SceneFrame::build(
            &map,
            None,
            &camera(1.0),
            &theme,
            0.0,
            None,
            theme.palette.accent,
        )
        .expect("构建");
        let repeat = SceneFrame::build(
            &map,
            None,
            &camera(1.0),
            &theme,
            0.0,
            None,
            theme.palette.accent,
        )
        .expect("构建");
        assert_eq!(first.base, repeat.base);

        let zoomed = SceneFrame::build(
            &map,
            None,
            &camera(4.0),
            &theme,
            0.0,
            None,
            theme.palette.accent,
        )
        .expect("构建");
        assert_eq!(first.base.key().map_signature, map.signature());
        assert!(
            zoomed.base.key().stride < first.base.key().stride,
            "放大后步长应变小：{} -> {}",
            first.base.key().stride,
            zoomed.base.key().stride
        );
        assert!(zoomed.base.len() > first.base.len());
    }

    #[test]
    fn sampled_base_matches_manual_stride_walk() {
        let map = map();
        let theme = theme();
        let frame = SceneFrame::build(
            &map,
            None,
            &camera(2.0),
            &theme,
            0.0,
            None,
            theme.palette.accent,
        )
        .expect("构建");
        let stride = frame.base.key().stride;
        let expected = map
            .dots()
            .iter()
            .filter(|dot| dot.x % stride == 0 && dot.y % stride == 0)
            .count();
        assert_eq!(frame.base.len(), expected);
    }

    #[test]
    fn spots_follow_animation_samples_without_changing_color() {
        let map = map();
        let theme = theme();
        let field = field(&map, 0.8);
        let scene = HeatScene::new(&map, None, &field, theme.motion, 0.0).expect("场景");
        let frame = SceneFrame::build(
            &map,
            Some(&scene),
            &camera(1.0),
            &theme,
            0.0,
            None,
            theme.palette.accent,
        )
        .expect("构建");
        let samples = scene.sample(0.0);
        assert_eq!(frame.spots.len(), samples.len());
        let spot = frame.spots[0];
        assert_eq!(spot.heat, samples[0].heat);
        assert_eq!(spot.alpha, samples[0].alpha);
        assert_eq!(spot.lift_px, samples[0].lift_px);
        assert!(!spot.trail);
        assert!((spot.size_scale - samples[0].scale * theme.hotspot_size_scale(0.8)).abs() < 1e-6);
        assert!((spot.glow - theme.hotspot_glow(0.8) * samples[0].alpha).abs() < 1e-6);
    }

    #[test]
    fn empty_scene_has_no_spots_and_ring_mirrors_hover() {
        let map = map();
        let theme = theme();
        let empty = HeatField::empty(
            field(&map, 0.1).window,
            "heat-0.4.0+geo-0.3.0+kw-0.2.0+src-0.1.0",
            Utc::now(),
        );
        let scene = HeatScene::new(&map, None, &empty, theme.motion, 0.0).expect("空场景");
        let hover = Hover {
            screen_px: [640.0, 360.0],
            radius_px: 9.5,
        };
        let frame = SceneFrame::build(
            &map,
            Some(&scene),
            &camera(1.0),
            &theme,
            0.0,
            Some(hover),
            theme.palette.accent,
        )
        .expect("构建");
        assert!(frame.spots.is_empty());
        let ring = frame.ring.expect("环必须保留");
        assert_eq!(ring.center_px, hover.screen_px);
        assert_eq!(ring.radius_px, hover.radius_px);
        assert_eq!(ring.color, theme.palette.accent);
    }

    #[test]
    fn cached_base_is_reused_only_while_the_key_matches() {
        let map = fine_map();
        let theme = theme();
        let first = SceneFrame::build(
            &map,
            None,
            &camera(2.0),
            &theme,
            0.0,
            None,
            theme.palette.accent,
        )
        .expect("构建");
        let reused = SceneFrame::build_with_base(
            &map,
            None,
            &camera(2.0),
            &theme,
            0.0,
            None,
            theme.palette.accent,
            Some(&first.base),
        )
        .expect("复用缓存");
        assert_eq!(first.base, reused.base);

        let resampled = SceneFrame::build_with_base(
            &map,
            None,
            &camera(4.0),
            &theme,
            0.0,
            None,
            theme.palette.accent,
            Some(&first.base),
        )
        .expect("重新抽样");
        assert_ne!(first.base.key(), resampled.base.key());
        assert!(resampled.base.len() > first.base.len());
    }

    #[test]
    fn scene_from_other_level_is_rejected() {
        let mut level = GridLevel::blank(36, 18, 10_000).expect("合法网格");
        for y in 0..18 {
            for x in 0..36 {
                level.set_land(x, y).expect("合法坐标");
            }
        }
        let mut fine_land = GridLevel::blank(360, 180, 1_000).expect("合法网格");
        for y in 0..180 {
            for x in 0..360 {
                fine_land.set_land(x, y).expect("合法坐标");
            }
        }
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level, fine_land],
        };
        let mut map = DotMap::from_asset(asset).expect("合法资产");
        let theme = theme();
        let scene = HeatScene::new(&map, None, &field(&map, 0.5), theme.motion, 0.0).expect("场景");
        assert!(map.select_level(1.0).expect("切换档位"));
        let error = SceneFrame::build(
            &map,
            Some(&scene),
            &camera(1.0),
            &theme,
            0.0,
            None,
            theme.palette.accent,
        )
        .expect_err("档位变化必须被拒绝");
        assert!(matches!(error, RenderError::SceneMapMismatch { .. }));
    }
}
