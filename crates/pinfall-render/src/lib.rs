//! Pinfall 渲染层：暗色点阵地图、热度视觉、相机拾取与动效状态机（Session S6）。
//!
//! 契约见 `docs/contracts.md`：
//!
//! - 只读 [`pinfall_types::HeatField`] 与 PFGRID 资产，不做任何统计；
//! - 所有颜色/尺寸来自 `assets/theme.v1.json`，渲染代码不硬编码色值；
//! - 动效完全由时间轴驱动，给定 `t` 输出确定帧；
//! - 不创建窗口、托盘或 egui 控件，只把帧渲染到调用方提供的 `wgpu::TextureView`。
//!
//! # feature 边界
//!
//! `gpu`（默认开启）只覆盖真正接触 wgpu 的 [`renderer`] 与 [`snapshot`]；
//! `camera` / `scene` / `sample` / `picking` / `theme` / `anim` / `asset` 是纯模块，
//! `default-features = false` 时仍可编译，供不依赖 GPU 的导出层复用同一份视觉模型。

pub mod anim;
pub mod asset;
pub mod camera;
pub mod controller;
pub mod error;
pub mod picking;
pub mod sample;
pub mod scene;
pub mod theme;

#[cfg(feature = "gpu")]
pub mod renderer;
#[cfg(feature = "gpu")]
pub mod snapshot;

pub use anim::{DotSample, HeatScene, Hotspot};
pub use asset::{Dot, DotMap};
pub use camera::{Camera, MAX_ZOOM, MIN_ZOOM, Viewport};
pub use controller::{
    CLICK_MAX_DURATION_MS, CLICK_MAX_MOVE_PT, CameraController, ControlEvent, DOUBLE_CLICK_MS,
    MAX_CONTROL_ZOOM, MIN_CONTROL_ZOOM, WHEEL_ZOOM_RATE,
};
pub use error::{RenderError, Result};
pub use picking::{
    DEFAULT_HOTSPOT_RADIUS_PX, DEFAULT_PICK_SLOP_PX, Hover, PickConfig, PickHit, PickTarget, pick,
    pick_with_config, ring_radius_px,
};
#[cfg(feature = "gpu")]
pub use renderer::MapRenderer;
pub use sample::{DotPitch, SampleStep, sample_step};
pub use scene::{BaseKey, BaseLayer, RingInstance, SceneFrame, SpotInstance};
#[cfg(feature = "gpu")]
pub use snapshot::{Frame, HeadlessRenderer, SNAPSHOT_FORMAT};
pub use theme::{Easing, MapTokens, Motion, Palette, Rgba8, Theme, Typography};
