//! 场景构建：投影、点阵采样、热度着色、动画插值与拾取。
//!
//! 这一层是纯函数式视觉映射：输入全部来自 `HeatField` 与 `GridAsset`，不重新计算
//! 热度，也不依赖任何 IO。

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use egui::{Color32, Pos2, Rect, pos2};
use pinfall_types::{GridLevel, HeatCell, HeatField};

use crate::theme::{Motion, Palette, Theme, ease_out_cubic};

/// 地图长宽比（360° × 180°）。
pub const MAP_ASPECT: f32 = 2.0;

/// GPU 实例：一个圆点。
#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Dot {
    /// 点中心（相对回调矩形，单位：点）。
    pub center: [f32; 2],
    /// 核心半径（点）。
    pub radius: f32,
    /// 光晕半径（点），0 表示无光晕。
    pub glow_radius: f32,
    /// 颜色（线性分量 0..1，含透明度）。
    pub color: [f32; 4],
}

/// 在给定面板内按 2:1 居中拟合地图矩形。
pub fn map_rect(panel: Rect, margin: f32) -> Rect {
    let available = Rect::from_min_max(
        panel.min + egui::vec2(margin, margin),
        panel.max - egui::vec2(margin, margin),
    );
    if available.width() <= 0.0 || available.height() <= 0.0 {
        return available;
    }
    let mut width = available.width();
    let mut height = width / MAP_ASPECT;
    if height > available.height() {
        height = available.height();
        width = height * MAP_ASPECT;
    }
    Rect::from_center_size(available.center(), egui::vec2(width, height))
}

/// 经纬度 → 面板坐标。
pub fn project(lat: f32, lon: f32, rect: Rect) -> Pos2 {
    let x = rect.min.x + (lon + 180.0) / 360.0 * rect.width();
    let y = rect.min.y + (90.0 - lat) / 180.0 * rect.height();
    pos2(x, y)
}

/// 面板坐标 → 经纬度（用于测试与未来的反向交互）。
#[cfg(test)]
pub fn unproject(point: Pos2, rect: Rect) -> (f32, f32) {
    let lon = (point.x - rect.min.x) / rect.width() * 360.0 - 180.0;
    let lat = 90.0 - (point.y - rect.min.y) / rect.height() * 180.0;
    (lat, lon)
}

/// 采样步长：保证点间物理间距不小于设计基准。
pub fn sample_step(level: &GridLevel, rect: Rect, theme: &Theme) -> u16 {
    let cell_width = rect.width() / f32::from(level.width);
    if cell_width <= 0.0 {
        return 1;
    }
    let pitch = theme.map.dot_size_px + theme.map.dot_gap_px;
    let step = (pitch / cell_width).ceil().max(1.0) as u16;
    step.min(level.width.max(1))
}

/// 视觉感知压缩：真实单窗口的热度分布长尾极重（实测 536 格中只有 1 格达到 0.5，
/// 230 格在 0.1–0.2 之间），线性映射会让整张地图只剩一个亮点。
/// 这里只压缩**显示强度**，统计值、排序与悬停百分比仍使用原始 heat；
/// 图例与地图共用同一曲线，保证“图上更亮”和“图例位置”一致。
pub fn visual_heat(heat: f32) -> f32 {
    heat.clamp(0.0, 1.0).powf(0.45)
}

/// 热度颜色：青 → 棕 → 橙 → 提亮橙的连续插值（输入为原始热度，内部做感知压缩）。
pub fn heat_color(heat: f32, palette: &Palette) -> Color32 {
    let heat = visual_heat(heat);
    if heat <= 0.35 {
        lerp_color(palette.dot_idle, palette.dot_low, heat / 0.35)
    } else if heat <= 0.7 {
        lerp_color(palette.dot_low, palette.heat_mid, (heat - 0.35) / 0.35)
    } else {
        lerp_color(palette.heat_mid, palette.heat_high, (heat - 0.7) / 0.3)
    }
}

fn lerp_color(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| {
        (f32::from(a) + (f32::from(b) - f32::from(a)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
        mix(from.a(), to.a()),
    )
}

/// 动画中的单个地点。
#[derive(Debug, Clone)]
pub struct AnimCell {
    /// 纬度。
    pub lat: f32,
    /// 经度。
    pub lon: f32,
    from: f32,
    to: f32,
    duration: Duration,
    enter: bool,
    exit: bool,
}

impl AnimCell {
    /// 当前热度的插值结果。
    pub fn heat_at(&self, now: Instant, started: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(started);
        let total = self.duration.as_secs_f32().max(f32::EPSILON);
        let t = (elapsed.as_secs_f32() / total).clamp(0.0, 1.0);
        let eased = ease_out_cubic(t);
        self.from + (self.to - self.from) * eased
    }

    /// 当前透明度（进入/退出时淡入淡出）。
    pub fn alpha_at(&self, now: Instant, started: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(started);
        let total = self.duration.as_secs_f32().max(f32::EPSILON);
        let t = (elapsed.as_secs_f32() / total).clamp(0.0, 1.0);
        let eased = ease_out_cubic(t);
        if self.enter {
            eased
        } else if self.exit {
            1.0 - eased
        } else {
            1.0
        }
    }

    /// 动画是否仍在进行。
    pub fn is_animating(&self, now: Instant, started: Instant) -> bool {
        now.saturating_duration_since(started) < self.duration
    }
}

/// 一个窗口的动画状态。
#[derive(Debug, Clone)]
pub struct AnimatedField {
    /// 全部地点（按上一窗口顺序 + 新地点）。
    pub cells: Vec<AnimCell>,
    /// 动画起点。
    pub started: Instant,
}

impl AnimatedField {
    /// 在旧场与新场之间建立过渡；`previous` 为 `None` 时全部视为新进入。
    pub fn between(
        previous: Option<&HeatField>,
        next: &HeatField,
        motion: &Motion,
        started: Instant,
    ) -> Self {
        let mut previous_by_place = BTreeMap::new();
        if let Some(field) = previous {
            for cell in &field.cells {
                previous_by_place.insert(cell.place.clone(), cell);
            }
        }

        let erupt = Duration::from_millis(motion.erupt_ms);
        let heat = Duration::from_millis(motion.heat_ms);
        let fade = Duration::from_millis(motion.fade_ms);

        let mut cells = Vec::with_capacity(next.cells.len());
        let mut seen = BTreeMap::new();
        for cell in &next.cells {
            seen.insert(cell.place.clone(), ());
            let (from, enter, duration) = match previous_by_place.get(&cell.place) {
                Some(old) => (old.heat, false, heat),
                None => (0.0, true, erupt),
            };
            cells.push(AnimCell {
                lat: cell.lat,
                lon: cell.lon,
                from,
                to: cell.heat,
                duration,
                enter,
                exit: false,
            });
        }

        if let Some(old_field) = previous {
            for cell in &old_field.cells {
                if seen.contains_key(&cell.place) {
                    continue;
                }
                cells.push(AnimCell {
                    lat: cell.lat,
                    lon: cell.lon,
                    from: cell.heat,
                    to: 0.0,
                    duration: fade,
                    enter: false,
                    exit: true,
                });
            }
        }

        Self { cells, started }
    }

    /// 是否仍有动画在进行。
    pub fn is_active(&self, now: Instant) -> bool {
        self.cells
            .iter()
            .any(|cell| cell.is_animating(now, self.started))
    }
}

/// 构建 GPU 实例列表：底层陆地点 + 热度点。
pub fn build_scene(
    level: &GridLevel,
    rect: Rect,
    ppp: f32,
    theme: &Theme,
    anim: &AnimatedField,
    now: Instant,
) -> Vec<Dot> {
    let step = sample_step(level, rect, theme);
    let land_radius = theme.map.dot_size_px / 2.0;
    let idle = theme.palette.dot_idle;
    let mut dots = Vec::new();

    let mut y = 0;
    while y < level.height {
        let mut x = 0;
        while x < level.width {
            if level.is_land(x, y).expect("网格资产在加载时已校验") {
                let (lat, lon) = level.cell_center(x, y).expect("坐标在网格内");
                let center = project(lat, lon, rect);
                dots.push(Dot {
                    center: snap_point(center, rect, ppp),
                    radius: snap_radius(land_radius, ppp),
                    glow_radius: 0.0,
                    color: rgba(idle, 1.0),
                });
            }
            x = x.saturating_add(step.max(1));
        }
        y = y.saturating_add(step.max(1));
    }

    for cell in &anim.cells {
        let raw_heat = cell.heat_at(now, anim.started);
        let heat = visual_heat(raw_heat);
        let alpha = cell.alpha_at(now, anim.started);
        if raw_heat <= 0.002 || alpha <= 0.01 {
            continue;
        }
        let center = project(cell.lat, cell.lon, rect);
        let diameter =
            theme.map.dot_size_px + (theme.map.max_dot_size_px - theme.map.dot_size_px) * heat;
        let radius = (diameter / 2.0).max(theme.map.min_dot_size_px / 2.0);
        let glow_radius = if heat >= 0.5 {
            theme.map.glow_radius_px * (0.4 + 0.6 * heat)
        } else {
            0.0
        };
        dots.push(Dot {
            center: snap_point(center, rect, ppp),
            radius: snap_radius(radius, ppp),
            glow_radius,
            color: rgba(heat_color(raw_heat, &theme.palette), alpha),
        });
    }

    dots
}

fn snap_point(point: Pos2, rect: Rect, ppp: f32) -> [f32; 2] {
    let snap = |value: f32| (value * ppp).round() / ppp;
    [snap(point.x - rect.min.x), snap(point.y - rect.min.y)]
}

fn snap_radius(radius: f32, ppp: f32) -> f32 {
    ((radius * ppp).round().max(1.0)) / ppp
}

fn rgba(color: Color32, alpha: f32) -> [f32; 4] {
    [
        f32::from(color.r()) / 255.0,
        f32::from(color.g()) / 255.0,
        f32::from(color.b()) / 255.0,
        f32::from(color.a()) / 255.0 * alpha,
    ]
}

/// 拾取：返回距离指针最近、且在阈值内的热度地点。
pub fn pick(field: &HeatField, rect: Rect, pointer: Pos2, threshold: f32) -> Option<&HeatCell> {
    let mut best: Option<(&HeatCell, f32)> = None;
    for cell in &field.cells {
        let center = project(cell.lat, cell.lon, rect);
        let distance = center.distance(pointer);
        if distance <= threshold && best.is_none_or(|(_, current)| distance < current) {
            best = Some((cell, distance));
        }
    }
    best.map(|(cell, _)| cell)
}

/// 浮窗缩略图：按可用像素预算抽样，返回 (位置, 半径, 颜色)。
pub fn thumbnail_points(
    level: &GridLevel,
    rect: Rect,
    theme: &Theme,
    field: &HeatField,
) -> Vec<(Pos2, f32, Color32)> {
    let step = sample_step(level, rect, theme).max(1);
    let mut points = Vec::new();
    let mut y = 0;
    while y < level.height {
        let mut x = 0;
        while x < level.width {
            if level.is_land(x, y).expect("网格资产在加载时已校验") {
                let (lat, lon) = level.cell_center(x, y).expect("坐标在网格内");
                points.push((
                    project(lat, lon, rect),
                    (theme.map.min_dot_size_px / 2.0).max(0.6),
                    theme.palette.dot_idle,
                ));
            }
            x = x.saturating_add(step);
        }
        y = y.saturating_add(step);
    }
    for cell in &field.cells {
        if cell.heat <= 0.0 {
            continue;
        }
        points.push((
            project(cell.lat, cell.lon, rect),
            1.2 + 1.0 * cell.heat,
            heat_color(cell.heat, &theme.palette),
        ));
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use pinfall_types::GridAsset;

    fn theme() -> Theme {
        Theme::embedded().expect("主题")
    }

    fn sample_field() -> HeatField {
        crate::source::sample_field().expect("样例热度场")
    }

    fn level() -> GridLevel {
        let bytes = include_bytes!("../../../fixtures/world.grid.sample.bin");
        GridAsset::decode(bytes).expect("样例网格").levels[0].clone()
    }

    #[test]
    fn projection_corners_match_equirectangular() {
        let rect = Rect::from_min_size(pos2(10.0, 20.0), egui::vec2(720.0, 360.0));
        assert_eq!(project(90.0, -180.0, rect), pos2(10.0, 20.0));
        assert_eq!(project(-90.0, 180.0, rect), pos2(730.0, 380.0));
        let (lat, lon) = unproject(project(35.6895, 139.6917, rect), rect);
        assert!((lat - 35.6895).abs() < 0.01);
        assert!((lon - 139.6917).abs() < 0.01);
    }

    #[test]
    fn sample_step_limits_density() {
        let theme = theme();
        let level = level();
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(720.0, 360.0));
        let step = sample_step(&level, rect, &theme);
        assert!(step >= 1);
        assert!(step <= level.width);
    }

    #[test]
    fn visual_heat_keeps_endpoints_and_lifts_long_tail() {
        assert_eq!(visual_heat(0.0), 0.0);
        assert!((visual_heat(1.0) - 1.0).abs() < 1e-6);
        // 单调：更热的位置在图上不能更暗。
        let samples = [0.0, 0.05, 0.1, 0.2, 0.3, 0.5, 0.7, 0.9, 1.0];
        assert!(
            samples
                .windows(2)
                .all(|pair| visual_heat(pair[0]) < visual_heat(pair[1]))
        );
        // 真实单窗口里大量城市落在 0.1–0.2，必须被抬高到可见区间。
        assert!(visual_heat(0.1) > 0.3, "{}", visual_heat(0.1));
        assert!(visual_heat(0.2) > 0.45, "{}", visual_heat(0.2));
    }

    #[test]
    fn heat_colors_hit_palette_endpoints() {
        let theme = theme();
        assert_eq!(heat_color(0.0, &theme.palette), theme.palette.dot_idle);
        assert_eq!(heat_color(1.0, &theme.palette), theme.palette.heat_high);
        assert_ne!(
            heat_color(0.5, &theme.palette),
            heat_color(0.9, &theme.palette)
        );
    }

    #[test]
    fn pick_finds_tokyo() {
        let field = sample_field();
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(1000.0, 500.0));
        let tokyo = field
            .cells
            .iter()
            .find(|cell| cell.name_en == "Tokyo")
            .expect("样例含东京");
        let point = project(tokyo.lat, tokyo.lon, rect);
        let picked = pick(&field, rect, point, 12.0).expect("应命中东京");
        assert_eq!(picked.place, tokyo.place);
        assert!(pick(&field, rect, pos2(-100.0, -100.0), 12.0).is_none());
    }

    #[test]
    fn animation_interpolates_endpoints() {
        let motion = theme().motion;
        let field = sample_field();
        let start = Instant::now();
        let anim = AnimatedField::between(None, &field, &motion, start);
        let cell = &anim.cells[0];
        assert!((cell.heat_at(start, start)).abs() < f32::EPSILON);
        let end = start + Duration::from_millis(motion.erupt_ms) + Duration::from_millis(1);
        assert!((cell.heat_at(end, start) - field.cells[0].heat).abs() < 1e-4);
        assert!(!anim.is_active(end));
    }

    #[test]
    fn scene_contains_land_and_heat_dots() {
        let theme = theme();
        let field = sample_field();
        let start = Instant::now();
        let anim = AnimatedField::between(None, &field, &theme.motion, start);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(720.0, 360.0));
        let scene = build_scene(
            &level(),
            rect,
            1.0,
            &theme,
            &anim,
            start + Duration::from_secs(1),
        );
        assert!(!scene.is_empty());
        assert!(scene.iter().all(|dot| dot.radius >= 0.5));
        let heat_dots = scene.iter().filter(|dot| dot.glow_radius > 0.0).count();
        assert!(heat_dots > 0);
    }

    #[test]
    fn real_asset_builds_dense_land_dots() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/world.grid.v1.bin"
        );
        let bytes = std::fs::read(path).expect("真实资产必须存在");
        let asset = GridAsset::decode(&bytes).expect("真实资产必须可解码");
        let theme = theme();
        let field = HeatField::empty(
            GeometryWindow::sample(),
            "heat-0.4.0+geo-0.2.0+kw-0.2.0+src-0.1.0",
            Utc::now(),
        );
        let start = Instant::now();
        let anim = AnimatedField::between(None, &field, &theme.motion, start);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(1_000.0, 500.0));

        let coarse_level = asset.level_for_width(360.0);
        let fine_level = asset.level_for_width(1_000.0);
        assert_eq!(coarse_level.cell_deg_milli, 1_000);
        assert_eq!(fine_level.cell_deg_milli, 500);

        let coarse = build_scene(coarse_level, rect, 1.0, &theme, &anim, start);
        let fine = build_scene(fine_level, rect, 1.0, &theme, &anim, start);
        assert!(coarse.len() > 4_000, "1° 档陆地点过少：{}", coarse.len());
        assert!(
            fine.len() > coarse.len(),
            "0.5° 档应比 1° 档更密：{} vs {}",
            fine.len(),
            coarse.len()
        );
        for dot in coarse.iter().chain(&fine) {
            assert!((0.0..=1_000.0).contains(&dot.center[0]));
            assert!((0.0..=500.0).contains(&dot.center[1]));
            assert!(dot.radius >= 0.5);
        }
    }

    #[test]
    fn empty_field_is_valid_and_has_no_heat_dots() {
        let field = HeatField::empty(
            GeometryWindow::sample(),
            "heat-0.4.0+geo-0.2.0+kw-0.2.0+src-0.1.0",
            Utc::now(),
        );
        let theme = theme();
        let anim = AnimatedField::between(None, &field, &theme.motion, Instant::now());
        assert!(anim.cells.is_empty());
    }

    struct GeometryWindow;

    impl GeometryWindow {
        fn sample() -> pinfall_types::Window {
            use chrono::TimeZone;

            let end = Utc
                .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
                .single()
                .expect("时刻合法");
            pinfall_types::Window::ending_at(end, pinfall_types::Granularity::Day)
                .expect("窗口合法")
        }
    }
}
