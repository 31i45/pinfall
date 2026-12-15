//! 相机控制状态机：滚轮锚定、拖拽惯性、点击/双击判定（M3.1）。
//!
//! 只做「输入事件 → 相机状态」的确定性映射，不读取时钟、不访问窗口：
//! 所有时间都来自调用方传入的毫秒数，因此同一串事件必然得到同一台相机。

use crate::camera::{Camera, Viewport};
use crate::error::{RenderError, Result};

/// 控制器缩放下限：桌面地图只允许 100%–400%。
pub const MIN_CONTROL_ZOOM: f32 = 1.0;
/// 控制器缩放上限。
pub const MAX_CONTROL_ZOOM: f32 = 4.0;
/// 滚轮灵敏度：`factor = exp(delta_y * 0.0015)`。
pub const WHEEL_ZOOM_RATE: f32 = 0.0015;
/// 点击判定的最大位移（逻辑点）。
pub const CLICK_MAX_MOVE_PT: f32 = 4.0;
/// 点击判定的最大时长（毫秒）。
pub const CLICK_MAX_DURATION_MS: f64 = 250.0;
/// 双击判定窗口（毫秒），取 Windows 默认双击时间。
pub const DOUBLE_CLICK_MS: f64 = 500.0;

/// 一次指针交互的语义结果。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ControlEvent {
    /// 左键点击（未超过位移与时长阈值）。
    Click {
        /// 抬起位置（物理像素）。
        screen: [f32; 2],
    },
    /// 双击：相机已复位到默认视角。
    DoubleClick,
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    start: [f32; 2],
    last: [f32; 2],
    start_ms: f64,
    last_ms: f64,
    travel_px: f32,
}

/// 桌面地图的相机控制器。
#[derive(Debug, Clone)]
pub struct CameraController {
    camera: Camera,
    drag: Option<DragState>,
    last_click: Option<([f32; 2], f64)>,
    /// 拖拽松手后是否继续滑动；减少动画时由上层关闭。
    inertia_enabled: bool,
}

impl CameraController {
    /// 以给定相机为初始状态创建控制器。
    pub fn new(camera: Camera) -> Self {
        Self {
            camera,
            drag: None,
            last_click: None,
            inertia_enabled: true,
        }
    }

    /// 开关拖拽惯性。关闭时立即清掉当前速度，松手即停。
    ///
    /// 这是「减少动画」在相机侧的入口：上层不必知道速度细节，只声明要不要惯性。
    pub fn set_inertia_enabled(&mut self, enabled: bool) {
        self.inertia_enabled = enabled;
        if !enabled {
            self.camera.stop_inertia();
        }
    }

    /// 当前是否允许拖拽惯性。
    pub fn inertia_enabled(&self) -> bool {
        self.inertia_enabled
    }

    /// 当前相机。
    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    /// 可变相机（换视口、复位等由调用方显式操作）。
    pub fn camera_mut(&mut self) -> &mut Camera {
        &mut self.camera
    }

    /// 更新视口；正在进行的拖拽会作废，避免坐标系跳变。
    pub fn set_viewport(&mut self, viewport: Viewport) {
        self.camera.set_viewport(viewport);
        self.drag = None;
        self.last_click = None;
    }

    /// 是否处于拖拽中。
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// 当前缩放倍率。
    pub fn zoom(&self) -> f32 {
        self.camera.zoom()
    }

    /// 滚轮缩放：保持指针下的世界点不动，倍率限制在 100%–400%。
    pub fn on_wheel(&mut self, screen: [f32; 2], delta_y: f32) -> Result<()> {
        if !delta_y.is_finite() {
            return Err(RenderError::InvalidViewport(format!(
                "滚轮增量必须为有限值，实际 {delta_y}"
            )));
        }
        if delta_y == 0.0 {
            return Ok(());
        }
        let factor = (delta_y * WHEEL_ZOOM_RATE).exp();
        let current = self.camera.zoom();
        let target = (current * factor).clamp(MIN_CONTROL_ZOOM, MAX_CONTROL_ZOOM);
        if (target - current).abs() <= f32::EPSILON {
            return Ok(());
        }
        self.camera.zoom_at(screen, target / current)?;
        if target <= MIN_CONTROL_ZOOM || target >= MAX_CONTROL_ZOOM {
            // 贴边时消除浮点误差，保证倍率精确停在 100% / 400%。
            self.camera.set_zoom(target)?;
        }
        Ok(())
    }

    /// 左键按下：开始记录拖拽，并立即停止惯性。
    pub fn on_pointer_down(&mut self, screen: [f32; 2], t_ms: f64) -> Result<()> {
        check_time(t_ms)?;
        if !screen[0].is_finite() || !screen[1].is_finite() {
            return Err(RenderError::InvalidViewport(format!(
                "指针位置必须为有限值，实际 {screen:?}"
            )));
        }
        self.camera.stop_inertia();
        self.drag = Some(DragState {
            start: screen,
            last: screen,
            start_ms: t_ms,
            last_ms: t_ms,
            travel_px: 0.0,
        });
        Ok(())
    }

    /// 指针移动：拖拽中按位移平移并记录惯性速度；未拖拽时无副作用。
    pub fn on_pointer_move(&mut self, screen: [f32; 2], t_ms: f64) -> Result<()> {
        check_time(t_ms)?;
        if !screen[0].is_finite() || !screen[1].is_finite() {
            return Err(RenderError::InvalidViewport(format!(
                "指针位置必须为有限值，实际 {screen:?}"
            )));
        }
        let Some(drag) = self.drag.as_mut() else {
            return Ok(());
        };
        let dx = screen[0] - drag.last[0];
        let dy = screen[1] - drag.last[1];
        let dt_s = ((t_ms - drag.last_ms) / 1_000.0).max(0.001) as f32;
        drag.last = screen;
        drag.last_ms = t_ms;
        drag.travel_px = drag.travel_px.max(distance(drag.start, screen));
        self.camera.drag(dx, dy, dt_s)
    }

    /// 左键抬起：满足「位移 < 4pt 且时长 < 250ms」才算点击；连续两次点击判双击并复位。
    pub fn on_pointer_up(&mut self, screen: [f32; 2], t_ms: f64) -> Result<Option<ControlEvent>> {
        check_time(t_ms)?;
        let Some(drag) = self.drag.take() else {
            return Ok(None);
        };
        let duration_ms = t_ms - drag.start_ms;
        let travel_px = drag.travel_px.max(distance(drag.start, screen));
        let click_limit_px = CLICK_MAX_MOVE_PT * self.camera.viewport().dpr;
        if duration_ms < 0.0 || duration_ms >= CLICK_MAX_DURATION_MS || travel_px >= click_limit_px
        {
            self.last_click = None;
            return Ok(None);
        }
        let double_click = self.last_click.is_some_and(|(previous, previous_ms)| {
            t_ms - previous_ms <= DOUBLE_CLICK_MS && distance(previous, screen) < click_limit_px
        });
        if double_click {
            self.last_click = None;
            self.reset();
            return Ok(Some(ControlEvent::DoubleClick));
        }
        self.last_click = Some((screen, t_ms));
        Ok(Some(ControlEvent::Click { screen }))
    }

    /// 推进惯性；拖拽中或关闭惯性时不推进。返回是否仍在移动。
    pub fn tick(&mut self, dt_s: f32) -> Result<bool> {
        if self.drag.is_some() {
            return Ok(false);
        }
        if !self.inertia_enabled {
            self.camera.stop_inertia();
            // 速度已清零：这次调用只承担参数校验，必然返回「没有移动」。
            return self.camera.tick_inertia(dt_s);
        }
        self.camera.tick_inertia(dt_s)
    }

    /// 复位到默认视角：世界中心、100% 缩放、停止惯性。
    pub fn reset(&mut self) {
        self.camera = Camera::new(self.camera.viewport());
        self.drag = None;
        self.last_click = None;
    }
}

fn check_time(t_ms: f64) -> Result<()> {
    if t_ms.is_finite() {
        Ok(())
    } else {
        Err(RenderError::InvalidViewport(format!(
            "事件时间必须为有限毫秒，实际 {t_ms}"
        )))
    }
}

fn distance(from: [f32; 2], to: [f32; 2]) -> f32 {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    (dx * dx + dy * dy).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> Viewport {
        Viewport::new(1280.0, 720.0, 1.0).expect("合法视口")
    }

    fn make_controller() -> CameraController {
        CameraController::new(Camera::new(viewport()))
    }

    #[test]
    fn wheel_anchors_cursor_and_clamps_to_controller_range() {
        let mut controller = make_controller();
        let cursor = [900.0, 260.0];
        let before = controller.camera().screen_to_world(cursor);
        controller.on_wheel(cursor, 300.0).expect("缩放");
        let after = controller.camera().screen_to_world(cursor);
        assert!(
            (before - after).length() < 1e-3,
            "锚点漂移 {}",
            before - after
        );
        assert!((controller.zoom() - (300.0f32 * WHEEL_ZOOM_RATE).exp()).abs() < 1e-4);

        controller.on_wheel(cursor, 10_000.0).expect("超上限");
        assert_eq!(controller.zoom(), MAX_CONTROL_ZOOM);
        controller.on_wheel(cursor, -10_000.0).expect("超下限");
        assert_eq!(controller.zoom(), MIN_CONTROL_ZOOM);
        assert!(controller.on_wheel(cursor, f32::NAN).is_err());
    }

    #[test]
    fn wheel_is_multiplicative_and_reversible() {
        let mut controller = make_controller();
        controller.on_wheel([640.0, 360.0], 200.0).expect("放大");
        let zoomed = controller.zoom();
        controller.on_wheel([640.0, 360.0], -200.0).expect("缩小");
        assert!((controller.zoom() - 1.0).abs() < 1e-4);
        assert!(zoomed > 1.0);
    }

    #[test]
    fn short_still_press_is_click_and_long_or_moving_press_is_not() {
        let mut controller = make_controller();
        controller
            .on_pointer_down([100.0, 100.0], 0.0)
            .expect("按下");
        let event = controller
            .on_pointer_up([101.0, 100.5], 120.0)
            .expect("抬起");
        assert_eq!(
            event,
            Some(ControlEvent::Click {
                screen: [101.0, 100.5]
            })
        );

        let mut controller = make_controller();
        controller
            .on_pointer_down([100.0, 100.0], 0.0)
            .expect("按下");
        assert_eq!(
            controller
                .on_pointer_up([100.0, 100.0], 300.0)
                .expect("抬起"),
            None,
            "超过 250ms 不算点击"
        );

        let mut controller = make_controller();
        controller
            .on_pointer_down([100.0, 100.0], 0.0)
            .expect("按下");
        controller
            .on_pointer_move([110.0, 100.0], 40.0)
            .expect("拖动");
        assert_eq!(
            controller
                .on_pointer_up([110.0, 100.0], 60.0)
                .expect("抬起"),
            None,
            "位移达到 4pt 不算点击"
        );
    }

    #[test]
    fn click_threshold_scales_with_device_pixel_ratio() {
        let mut controller = CameraController::new(Camera::new(
            Viewport::new(2560.0, 1440.0, 2.0).expect("合法视口"),
        ));
        controller
            .on_pointer_down([100.0, 100.0], 0.0)
            .expect("按下");
        assert_eq!(
            controller
                .on_pointer_up([107.0, 100.0], 50.0)
                .expect("抬起"),
            Some(ControlEvent::Click {
                screen: [107.0, 100.0]
            }),
            "dpr=2 时 4pt 等于 8 物理像素"
        );
    }

    #[test]
    fn double_click_resets_zoom_and_center() {
        let mut controller = make_controller();
        controller.camera_mut().set_zoom(3.0).expect("放大");
        controller.camera_mut().center_on(10.0, 20.0);
        controller
            .on_pointer_down([400.0, 300.0], 0.0)
            .expect("按下");
        assert_eq!(
            controller
                .on_pointer_up([400.0, 300.0], 80.0)
                .expect("抬起"),
            Some(ControlEvent::Click {
                screen: [400.0, 300.0]
            })
        );
        controller
            .on_pointer_down([401.0, 300.0], 300.0)
            .expect("按下");
        assert_eq!(
            controller
                .on_pointer_up([401.0, 300.0], 380.0)
                .expect("抬起"),
            Some(ControlEvent::DoubleClick)
        );
        assert_eq!(controller.zoom(), 1.0);
        assert_eq!(controller.camera().center_latlon(), (0.0, 0.0));
    }

    #[test]
    fn slow_second_click_is_not_a_double_click() {
        let mut controller = make_controller();
        controller
            .on_pointer_down([400.0, 300.0], 0.0)
            .expect("按下");
        controller
            .on_pointer_up([400.0, 300.0], 80.0)
            .expect("抬起");
        controller
            .on_pointer_down([400.0, 300.0], 900.0)
            .expect("按下");
        assert_eq!(
            controller
                .on_pointer_up([400.0, 300.0], 960.0)
                .expect("抬起"),
            Some(ControlEvent::Click {
                screen: [400.0, 300.0]
            })
        );
        assert_eq!(controller.zoom(), 1.0);
    }

    #[test]
    fn disabled_inertia_stops_movement_on_release() {
        let mut controller = make_controller();
        assert!(controller.inertia_enabled());
        controller.set_inertia_enabled(false);
        assert!(!controller.inertia_enabled());
        controller.camera_mut().set_zoom(2.0).expect("放大");
        controller
            .on_pointer_down([500.0, 300.0], 0.0)
            .expect("按下");
        controller
            .on_pointer_move([460.0, 320.0], 16.0)
            .expect("拖动");
        controller
            .on_pointer_up([460.0, 320.0], 20.0)
            .expect("抬起");
        let stopped_at = controller.camera().center_latlon();
        for _ in 0..60 {
            assert!(
                !controller.tick(0.016).expect("关闭惯性后不再移动"),
                "关闭惯性后不得继续滑动"
            );
        }
        assert_eq!(controller.camera().center_latlon(), stopped_at);
        // 参数校验不受开关影响。
        assert!(controller.tick(f32::NAN).is_err());
    }

    #[test]
    fn drag_moves_camera_and_inertia_decays_without_overshooting() {
        let mut controller = make_controller();
        controller.camera_mut().set_zoom(2.0).expect("放大");
        controller
            .on_pointer_down([500.0, 300.0], 0.0)
            .expect("按下");
        controller
            .on_pointer_move([460.0, 320.0], 16.0)
            .expect("拖动");
        let (lat, lon) = controller.camera().center_latlon();
        assert!(lon > 0.0, "向左拖应使中心东移");
        assert!(lat > 0.0, "向下拖应使中心北移");
        assert!(!controller.tick(0.016).expect("拖拽中不推进"));
        controller
            .on_pointer_up([460.0, 320.0], 20.0)
            .expect("抬起");

        let mut moved = false;
        for _ in 0..600 {
            if controller.tick(0.016).expect("惯性") {
                moved = true;
            }
        }
        assert!(moved);
        assert!(!controller.tick(0.016).expect("惯性已停止"));
    }

    #[test]
    fn invalid_events_are_rejected() {
        let mut controller = make_controller();
        assert!(controller.on_pointer_down([0.0, 0.0], f64::NAN).is_err());
        assert!(
            controller
                .on_pointer_move([f32::INFINITY, 0.0], 0.0)
                .is_err()
        );
        assert!(controller.on_pointer_up([0.0, 0.0], f64::NAN).is_err());
        assert!(controller.tick(f32::NAN).is_err());
        assert!(
            controller
                .on_pointer_up([0.0, 0.0], 0.0)
                .expect("未按下")
                .is_none()
        );
    }
}
