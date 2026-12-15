//! 拾取：把屏幕点解析为热点或陆格，并反查国家/城市；本模块只返回结果，不绘制任何 UI。
//!
//! 屏幕坐标一律为物理像素；上层按需除以设备像素比后再展示。

use pinfall_types::{CellKind, CountryCode};

use crate::anim::{DotSample, HeatScene};
use crate::asset::DotMap;
use crate::camera::Camera;
use crate::theme::Theme;

/// 热点命中半径（物理像素）。
pub const DEFAULT_HOTSPOT_RADIUS_PX: f32 = 12.0;

/// 命中对象。
#[derive(Debug, Clone, PartialEq)]
pub enum PickTarget {
    /// 命中热点，索引指向 [`HeatScene::hotspots`]。
    Hotspot {
        /// 热点下标。
        index: usize,
    },
    /// 命中陆格。
    Cell {
        /// 网格横坐标。
        x: u16,
        /// 网格纵坐标。
        y: u16,
        /// 格类型。
        kind: CellKind,
        /// 国家码；未绑定国家表时为 `None`。
        country: Option<CountryCode>,
    },
}

/// 一次拾取结果。
#[derive(Debug, Clone, PartialEq)]
pub struct PickHit {
    /// 命中的对象。
    pub target: PickTarget,
    /// 命中位置的纬度。
    pub lat: f32,
    /// 命中位置的经度。
    pub lon: f32,
    /// 命中对象在屏幕上的物理像素位置（已计入动画落点偏移）。
    pub screen: [f32; 2],
    /// 命中热点当前热度；陆格与迁移残影为 `None`。
    pub heat: Option<f32>,
    /// 命中点当前点径倍率（已含动效缩放，未含热度放大）。
    pub scale: f32,
}

impl PickHit {
    /// 生成与实际点径一致的悬停描边几何参数。
    pub fn hover(&self, theme: &Theme, camera: &Camera) -> Hover {
        let dpr = camera.viewport().dpr;
        let base = (theme.map.dot_size_px * camera.zoom())
            .clamp(theme.map.min_dot_size_px, theme.map.max_dot_size_px);
        let mut diameter = base * self.scale;
        if let Some(heat) = self.heat {
            let ceiling = theme.map.max_dot_size_px * theme.hotspot_size_scale(1.0);
            diameter = (diameter * theme.hotspot_size_scale(heat)).min(ceiling);
        }
        let radius = (diameter * 0.5 + 4.0) * dpr;
        Hover {
            screen_px: self.screen,
            radius_px: radius.max(3.0 * dpr),
        }
    }
}

/// 悬停描边参数（物理像素）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hover {
    /// 中心位置。
    pub screen_px: [f32; 2],
    /// 半径。
    pub radius_px: f32,
}

/// 拾取屏幕点：热点优先，其次陆格；海洋或空白区域返回 `None`。
///
/// 热点按 `t_ms` 时刻的实际可见点判定，因此迁移过程中旧点淡出阶段仍可悬停，
/// 换位间隙不会命中热点。
pub fn pick(
    map: &DotMap,
    scene: Option<&HeatScene>,
    camera: &Camera,
    screen: [f32; 2],
    t_ms: f64,
    hotspot_radius_px: f32,
) -> Option<PickHit> {
    if let Some(scene) = scene {
        let dpr = camera.viewport().dpr;
        let mut best: Option<(f32, usize, DotSample)> = None;
        for (index, _) in scene.hotspots().iter().enumerate() {
            for sample in scene.sample_hotspot(index, t_ms) {
                let Some(entry) = map.dots().get(sample.dot as usize) else {
                    continue;
                };
                let mut position = camera.world_to_screen(glam::dvec2(
                    f64::from(entry.center[0]),
                    f64::from(entry.center[1]),
                ));
                position[1] += sample.lift_px * dpr;
                let dx = position[0] - screen[0];
                let dy = position[1] - screen[1];
                let distance = (dx * dx + dy * dy).sqrt();
                if distance <= hotspot_radius_px
                    && best.is_none_or(|(current, _, _)| distance < current)
                {
                    best = Some((distance, index, sample));
                }
            }
        }
        if let Some((_, index, sample)) = best {
            let entry = map.dots().get(sample.dot as usize)?;
            let mut position = camera.world_to_screen(glam::dvec2(
                f64::from(entry.center[0]),
                f64::from(entry.center[1]),
            ));
            position[1] += sample.lift_px * dpr;
            return Some(PickHit {
                target: PickTarget::Hotspot { index },
                lat: 90.0 - entry.center[1],
                lon: entry.center[0] - 180.0,
                screen: position,
                heat: if sample.trail {
                    None
                } else {
                    Some(sample.heat)
                },
                scale: sample.scale,
            });
        }
    }

    let (lat, lon) = camera.screen_to_latlon(screen);
    let (x, y) = map.cell_at(lat, lon)?;
    let dot = map.dot_of_cell(x, y)?;
    let kind = map.cell_kind(x, y).ok()?;
    let country = map.country_of_cell(x, y).ok().flatten();
    let entry = map.dots().get(dot as usize)?;
    Some(PickHit {
        target: PickTarget::Cell {
            x,
            y,
            kind,
            country,
        },
        lat: 90.0 - entry.center[1],
        lon: entry.center[0] - 180.0,
        screen: camera.world_to_screen(glam::dvec2(
            f64::from(entry.center[0]),
            f64::from(entry.center[1]),
        )),
        heat: None,
        scale: 1.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::HeatScene;
    use crate::camera::Viewport;
    use crate::theme::Motion;
    use chrono::{TimeZone, Utc};
    use pinfall_types::{
        Breakdown, COUNTRY_BASE, CityId, GRID_VERSION, Granularity, GridAsset, GridLevel, HeatCell,
        HeatField, HotState, PlaceId, Projection, Trend, Window,
    };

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
        DotMap::from_asset(asset)
            .expect("合法资产")
            .with_countries(["JP".to_owned()])
            .expect("国家表")
    }

    fn field_at(map: &DotMap, x: u16, y: u16, id: i64, heat: f32, state: HotState) -> HeatField {
        let (lat, lon) = map.level().cell_center(x, y).expect("合法坐标");
        let end = Utc
            .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("固定时刻");
        HeatField {
            schema: HeatField::SCHEMA,
            algo_version: "heat-0.4.0+geo-0.2.0+kw-0.2.0+src-0.1.0".to_owned(),
            window: Window::ending_at(end, Granularity::Day).expect("合法窗口"),
            generated_at: Utc::now(),
            provenance: pinfall_types::Provenance {
                input_documents: 10,
                publishers: 3,
                unanchored_documents: 0,
                deduplicated_documents: 0,
                gdelt_batches_observed: 0,
                gdelt_batches_expected: None,
                normalization: pinfall_types::Normalization::MinMax,
                time_quality: pinfall_types::TimeQualityDistribution {
                    precisely_published: 10,
                    day_only: 0,
                    batch_only: 0,
                },
                baseline_windows: 28,
                min_history_windows: 14,
                sustained_windows_reachable: true,
            },
            cells: vec![HeatCell {
                place: PlaceId::City(CityId::new(id).expect("合法城市")),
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
                baseline: pinfall_types::CellBaseline {
                    windows: 28,
                    zero_windows: 0,
                    mean_coverage: 10.0,
                    std_coverage: 1.0,
                    state_basis: pinfall_types::StateBasis::Statistical,
                    z_saturated: false,
                },
                degenerate_components: Vec::new(),
                top_keywords: Vec::new(),
                state,
                trend: Trend::Up,
                doc_count: 10,
                independent_sources: 3,
            }],
            keywords: Vec::new(),
        }
    }

    fn field(map: &DotMap, x: u16, y: u16) -> HeatField {
        field_at(map, x, y, 1, 0.9, HotState::Sustained)
    }

    #[test]
    fn picks_hotspot_first_then_cell_and_reports_country() {
        let map = map();
        let viewport = Viewport::new(1280.0, 720.0, 1.0).expect("合法视口");
        let mut camera = Camera::new(viewport);
        let (lat, lon) = map.level().cell_center(18, 9).expect("合法坐标");
        camera.center_on(lat, lon);
        let center = camera.latlon_to_screen(lat, lon);

        let heat = field(&map, 18, 9);
        let scene = HeatScene::new(&map, None, &heat, Motion::instant(), 0.0).expect("场景");
        let hit = pick(
            &map,
            Some(&scene),
            &camera,
            center,
            0.0,
            DEFAULT_HOTSPOT_RADIUS_PX,
        )
        .expect("应命中热点");
        assert!(matches!(hit.target, PickTarget::Hotspot { index: 0 }));

        let empty_scene = HeatScene::new(
            &map,
            Some(&heat),
            &field_empty(&heat),
            Motion::instant(),
            0.0,
        )
        .expect("空场景");
        let cell_hit = pick(
            &map,
            Some(&empty_scene),
            &camera,
            center,
            0.0,
            DEFAULT_HOTSPOT_RADIUS_PX,
        )
        .expect("应命中陆格");
        match cell_hit.target {
            PickTarget::Cell {
                x,
                y,
                kind,
                country,
            } => {
                assert_eq!((x, y), (18, 9));
                assert_eq!(kind, CellKind::Country(0));
                assert_eq!(
                    country.map(|code| code.as_str().to_owned()),
                    Some(String::from("JP"))
                );
            }
            other => panic!("期望陆格，实际 {other:?}"),
        }

        let hover = cell_hit.hover(&Theme::embedded().expect("主题"), &camera);
        assert!(hover.radius_px > 0.0);
    }

    fn field_empty(source: &HeatField) -> HeatField {
        let mut empty = source.clone();
        empty.cells.clear();
        empty
    }

    #[test]
    fn ocean_and_outside_scale_return_none() {
        let mut level = GridLevel::blank(36, 18, 10_000).expect("合法网格");
        level.set_land(18, 9).expect("合法");
        let asset = GridAsset {
            version: GRID_VERSION,
            projection: Projection::Equirectangular,
            levels: vec![level],
        };
        let map = DotMap::from_asset(asset).expect("合法资产");
        let viewport = Viewport::new(1280.0, 720.0, 1.0).expect("合法视口");
        let camera = Camera::new(viewport);
        let ocean = camera.latlon_to_screen(0.0, -120.0);
        assert!(pick(&map, None, &camera, ocean, 0.0, DEFAULT_HOTSPOT_RADIUS_PX).is_none());
        assert!(
            pick(
                &map,
                None,
                &camera,
                [-10.0, -10.0],
                0.0,
                DEFAULT_HOTSPOT_RADIUS_PX
            )
            .is_none()
        );
    }

    #[test]
    fn picks_migrating_dots_at_their_visible_position() {
        let map = map();
        let viewport = Viewport::new(1280.0, 720.0, 1.0).expect("合法视口");
        let camera = Camera::new(viewport);
        let prev = field_at(&map, 8, 5, 1, 0.9, HotState::Sustained);
        let next = field_at(&map, 26, 12, 2, 0.8, HotState::Migrated);
        let motion = Motion {
            migrate_ms: 700,
            ..Motion::instant()
        };
        let scene = HeatScene::new(&map, Some(&prev), &next, motion, 0.0).expect("场景");

        let (old_lat, old_lon) = map.level().cell_center(8, 5).expect("合法坐标");
        let old_screen = camera.latlon_to_screen(old_lat, old_lon);
        let hit = pick(
            &map,
            Some(&scene),
            &camera,
            old_screen,
            0.0,
            DEFAULT_HOTSPOT_RADIUS_PX,
        )
        .expect("旧点淡出阶段必须可拾取");
        assert!(matches!(hit.target, PickTarget::Hotspot { index: 0 }));
        assert!(hit.heat.is_none(), "迁移残影不按热度放大");
        assert!(hit.scale > 0.0);

        let in_gap = pick(
            &map,
            Some(&scene),
            &camera,
            old_screen,
            350.0,
            DEFAULT_HOTSPOT_RADIUS_PX,
        )
        .expect("间隙落到陆格");
        assert!(matches!(in_gap.target, PickTarget::Cell { .. }));

        let (new_lat, new_lon) = map.level().cell_center(26, 12).expect("合法坐标");
        let new_screen = camera.latlon_to_screen(new_lat, new_lon);
        let hit = pick(
            &map,
            Some(&scene),
            &camera,
            new_screen,
            600.0,
            DEFAULT_HOTSPOT_RADIUS_PX,
        )
        .expect("新点落下后必须可拾取");
        assert!(matches!(hit.target, PickTarget::Hotspot { index: 0 }));
        assert!(hit.heat.is_some());
    }

    #[test]
    fn hover_ring_matches_rendered_dot_at_high_zoom() {
        let map = map();
        let viewport = Viewport::new(1280.0, 720.0, 1.0).expect("合法视口");
        let mut camera = Camera::new(viewport);
        let (lat, lon) = map.level().cell_center(18, 9).expect("合法坐标");
        camera.set_zoom(8.0).expect("放大");
        camera.center_on(lat, lon);
        let screen = camera.latlon_to_screen(lat, lon);
        let theme = Theme::embedded().expect("主题");

        let heat = field_at(&map, 18, 9, 3, 1.0, HotState::Sustained);
        let scene = HeatScene::new(&map, None, &heat, Motion::instant(), 0.0).expect("场景");
        let hotspot = pick(
            &map,
            Some(&scene),
            &camera,
            screen,
            0.0,
            DEFAULT_HOTSPOT_RADIUS_PX,
        )
        .expect("热点");
        let hotspot_radius = hotspot.hover(&theme, &camera).radius_px;
        let expected =
            (theme.map.max_dot_size_px * theme.hotspot_size_scale(1.0) * 0.5 + 4.0) * viewport.dpr;
        assert!(
            (hotspot_radius - expected).abs() < 1e-3,
            "悬停半径 {hotspot_radius} 应贴合点径 {expected}"
        );

        let cell = pick(&map, None, &camera, screen, 0.0, DEFAULT_HOTSPOT_RADIUS_PX).expect("陆格");
        let cell_radius = cell.hover(&theme, &camera).radius_px;
        let cell_expected = (theme.map.max_dot_size_px * 0.5 + 4.0) * viewport.dpr;
        assert!((cell_radius - cell_expected).abs() < 1e-3);
        assert!(cell_radius < hotspot_radius);
    }
}
