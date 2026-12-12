//! 相机：等距圆柱投影下的经纬度 ↔ 屏幕映射，滚轮缩放锚定鼠标，拖拽平移带惯性。
//!
//! 所有屏幕坐标都是**物理像素**（已乘设备像素比），保证点径按设备像素取整。

use glam::DVec2;

use crate::error::{RenderError, Result};

/// 最小缩放倍率。
pub const MIN_ZOOM: f32 = 0.5;
/// 最大缩放倍率。
pub const MAX_ZOOM: f32 = 8.0;
/// 世界横向跨度（度）。
pub const WORLD_WIDTH_DEG: f64 = 360.0;
/// 世界纵向跨度（度）。
pub const WORLD_HEIGHT_DEG: f64 = 180.0;
/// 惯性停止阈值（度/秒）。
const INERTIA_EPSILON: f64 = 2.0;
/// 惯性衰减系数（每秒）。
const INERTIA_DECAY: f64 = 5.0;

/// 视口尺寸（物理像素）与设备像素比。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// 物理像素宽度。
    pub width_px: f32,
    /// 物理像素高度。
    pub height_px: f32,
    /// 设备像素比。
    pub dpr: f32,
}

impl Viewport {
    /// 构造并校验视口。
    pub fn new(width_px: f32, height_px: f32, dpr: f32) -> Result<Self> {
        if !width_px.is_finite()
            || !height_px.is_finite()
            || !dpr.is_finite()
            || width_px <= 0.0
            || height_px <= 0.0
            || dpr <= 0.0
        {
            return Err(RenderError::InvalidViewport(format!(
                "宽度 {width_px}、高度 {height_px}、dpr {dpr} 必须为正的有限值"
            )));
        }
        Ok(Self {
            width_px,
            height_px,
            dpr,
        })
    }

    /// 由逻辑尺寸与 dpr 构造。
    pub fn from_logical(width: f32, height: f32, dpr: f32) -> Result<Self> {
        Self::new(width * dpr, height * dpr, dpr)
    }

    /// 宽高比。
    pub fn aspect(&self) -> f32 {
        self.width_px / self.height_px
    }
}

/// 地图相机。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    viewport: Viewport,
    center: DVec2,
    zoom: f32,
    velocity: DVec2,
}

impl Camera {
    /// 默认视角：世界中心、100% 缩放。
    pub fn new(viewport: Viewport) -> Self {
        Self {
            viewport,
            center: DVec2::new(WORLD_WIDTH_DEG / 2.0, WORLD_HEIGHT_DEG / 2.0),
            zoom: 1.0,
            velocity: DVec2::ZERO,
        }
    }

    /// 当前视口。
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// 更新视口；中心点按新视野重新夹取。
    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
        self.center = self.clamped(self.center);
    }

    /// 当前缩放倍率。
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// 设置缩放倍率（不锚定鼠标），并按新视野夹取中心。
    pub fn set_zoom(&mut self, zoom: f32) -> Result<()> {
        if !zoom.is_finite() || zoom <= 0.0 {
            return Err(RenderError::InvalidViewport(format!(
                "缩放倍率必须为正的有限值，实际 {zoom}"
            )));
        }
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.center = self.clamped(self.center);
        Ok(())
    }

    /// 世界中心（度）：`x = lon + 180`，`y = 90 - lat`。
    pub fn center_world(&self) -> [f32; 2] {
        [self.center.x as f32, self.center.y as f32]
    }

    /// 中心经纬度。
    pub fn center_latlon(&self) -> (f32, f32) {
        (
            (90.0 - self.center.y) as f32,
            (self.center.x - 180.0) as f32,
        )
    }

    /// 以屏幕点为锚设置中心（拾取测试与定位用），不改变缩放。
    pub fn center_on(&mut self, lat: f32, lon: f32) {
        self.center = self.clamped(DVec2::new(f64::from(lon) + 180.0, 90.0 - f64::from(lat)));
    }

    /// 物理像素/度；横向纵向一致，保证点阵方格不变形。
    pub fn scale_px_per_deg(&self) -> f32 {
        let base = (self.viewport.width_px / 360.0).min(self.viewport.height_px / 180.0);
        base * self.zoom
    }

    /// 世界坐标 → 屏幕物理像素。
    pub fn world_to_screen(&self, world: DVec2) -> [f32; 2] {
        let scale = f64::from(self.scale_px_per_deg());
        let delta = (world - self.center) * scale;
        [
            (delta.x + f64::from(self.viewport.width_px) * 0.5) as f32,
            (delta.y + f64::from(self.viewport.height_px) * 0.5) as f32,
        ]
    }

    /// 经纬度 → 屏幕物理像素。
    pub fn latlon_to_screen(&self, lat: f32, lon: f32) -> [f32; 2] {
        self.world_to_screen(DVec2::new(f64::from(lon) + 180.0, 90.0 - f64::from(lat)))
    }

    /// 屏幕物理像素 → 世界坐标（可能落在世界之外）。
    pub fn screen_to_world(&self, screen: [f32; 2]) -> DVec2 {
        let scale = f64::from(self.scale_px_per_deg());
        let dx = f64::from(screen[0]) - f64::from(self.viewport.width_px) * 0.5;
        let dy = f64::from(screen[1]) - f64::from(self.viewport.height_px) * 0.5;
        self.center + DVec2::new(dx, dy) / scale
    }

    /// 屏幕物理像素 → 经纬度（夹在世界范围内）。
    pub fn screen_to_latlon(&self, screen: [f32; 2]) -> (f32, f32) {
        let world = self.screen_to_world(screen);
        let x = world.x.clamp(0.0, WORLD_WIDTH_DEG);
        let y = world.y.clamp(0.0, WORLD_HEIGHT_DEG);
        ((90.0 - y) as f32, (x - 180.0) as f32)
    }

    /// 拖拽平移（物理像素位移），并记录惯性速度；`dt_s` 必须为正。
    pub fn drag(&mut self, dx: f32, dy: f32, dt_s: f32) -> Result<()> {
        if !dt_s.is_finite() || dt_s <= 0.0 {
            return Err(RenderError::InvalidViewport(format!(
                "拖拽时间片必须为正，实际 {dt_s}"
            )));
        }
        let scale = f64::from(self.scale_px_per_deg());
        let delta = DVec2::new(-f64::from(dx), -f64::from(dy)) / scale;
        self.center = self.clamped(self.center + delta);
        self.velocity = delta / f64::from(dt_s);
        Ok(())
    }

    /// 滚轮缩放：保持鼠标下的世界点不动。
    pub fn zoom_at(&mut self, screen: [f32; 2], factor: f32) -> Result<()> {
        if !factor.is_finite() || factor <= 0.0 {
            return Err(RenderError::InvalidViewport(format!(
                "缩放因子必须为正的有限值，实际 {factor}"
            )));
        }
        let anchor = self.screen_to_world(screen);
        let next = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if (next - self.zoom).abs() <= f32::EPSILON {
            return Ok(());
        }
        self.zoom = next;
        let scale = f64::from(self.scale_px_per_deg());
        let offset = DVec2::new(
            f64::from(screen[0]) - f64::from(self.viewport.width_px) * 0.5,
            f64::from(screen[1]) - f64::from(self.viewport.height_px) * 0.5,
        );
        self.center = self.clamped(anchor - offset / scale);
        Ok(())
    }

    /// 推进惯性；返回是否仍在移动。
    pub fn tick_inertia(&mut self, dt_s: f32) -> Result<bool> {
        if !dt_s.is_finite() || dt_s < 0.0 {
            return Err(RenderError::InvalidViewport(format!(
                "惯性时间片必须为非负有限值，实际 {dt_s}"
            )));
        }
        if self.velocity.length_squared() < INERTIA_EPSILON * INERTIA_EPSILON {
            self.velocity = DVec2::ZERO;
            return Ok(false);
        }
        self.center = self.clamped(self.center + self.velocity * f64::from(dt_s));
        let decay = (-INERTIA_DECAY * f64::from(dt_s)).exp();
        self.velocity *= decay;
        if self.velocity.length_squared() < INERTIA_EPSILON * INERTIA_EPSILON {
            self.velocity = DVec2::ZERO;
        }
        Ok(true)
    }

    /// 立即停止惯性。
    pub fn stop_inertia(&mut self) {
        self.velocity = DVec2::ZERO;
    }

    fn clamp_axis(value: f64, viewport: f64, scale: f64, span: f64) -> f64 {
        let half = viewport * 0.5 / scale;
        if half * 2.0 >= span {
            span * 0.5
        } else {
            value.clamp(half, span - half)
        }
    }

    fn clamped(&self, center: DVec2) -> DVec2 {
        let scale = f64::from(self.scale_px_per_deg());
        DVec2::new(
            Self::clamp_axis(
                center.x,
                f64::from(self.viewport.width_px),
                scale,
                WORLD_WIDTH_DEG,
            ),
            Self::clamp_axis(
                center.y,
                f64::from(self.viewport.height_px),
                scale,
                WORLD_HEIGHT_DEG,
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> Viewport {
        Viewport::new(1280.0, 720.0, 1.0).expect("合法视口")
    }

    #[test]
    fn cells_stay_square_and_mapping_roundtrips() {
        let camera = Camera::new(viewport());
        let scale = camera.scale_px_per_deg();
        let a = camera.latlon_to_screen(0.0, 0.0);
        let b = camera.latlon_to_screen(1.0, 1.0);
        assert!((b[0] - a[0] - scale).abs() < 1e-3);
        assert!((a[1] - b[1] - scale).abs() < 1e-3);

        let (lat, lon) = camera.screen_to_latlon(a);
        assert!((lat - 0.0).abs() < 1e-3);
        assert!((lon - 0.0).abs() < 1e-3);
    }

    #[test]
    fn zoom_anchors_the_point_under_cursor() {
        let mut camera = Camera::new(viewport());
        let cursor = [900.0, 260.0];
        let before = camera.screen_to_world(cursor);
        camera.zoom_at(cursor, 1.7).expect("缩放");
        let after = camera.screen_to_world(cursor);
        assert!(
            (before - after).length() < 1e-3,
            "锚点漂移 {}",
            before - after
        );
        camera.zoom_at(cursor, 100.0).expect("超上限缩放");
        assert_eq!(camera.zoom(), MAX_ZOOM);
        camera.zoom_at(cursor, 0.001).expect("超下限缩放");
        assert_eq!(camera.zoom(), MIN_ZOOM);
        assert!(camera.zoom_at(cursor, f32::NAN).is_err());
    }

    #[test]
    fn center_is_clamped_to_world_bounds() {
        let mut camera = Camera::new(viewport());
        camera.center_on(0.0, -180.0);
        let center = camera.center_world();
        assert!(center[0] >= 0.0 && center[0] <= 360.0);
        camera.set_zoom(0.5).expect("缩小");
        let center = camera.center_world();
        assert!((center[0] - 180.0).abs() < 1e-3);
        assert!((center[1] - 90.0).abs() < 1e-3);
    }

    #[test]
    fn drag_moves_map_with_pointer_and_inertia_decays() {
        let mut camera = Camera::new(viewport());
        camera.set_zoom(2.0).expect("放大");
        camera.drag(-40.0, 20.0, 0.016).expect("拖拽");
        let (lat, lon) = camera.center_latlon();
        assert!(lon > 0.0, "向左拖应使中心东移");
        assert!(lat > 0.0, "向下拖应使中心北移");
        let mut moved = false;
        for _ in 0..600 {
            if camera.tick_inertia(0.016).expect("惯性") {
                moved = true;
            }
        }
        assert!(moved);
        assert!(!camera.tick_inertia(0.016).expect("惯性已停止"));
        assert!(camera.drag(1.0, 1.0, 0.0).is_err());
    }
}
