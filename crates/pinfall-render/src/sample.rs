//! 点阵抽样：把「档位 + 缩放 + 面板像素 + 点径/间距」映射为跨格步长（M3.1）。
//!
//! 这是从 `pinfall-app` 的 `sample_step` 迁入的纯函数语义：不含 wgpu、egui 与 IO，
//! 只回答一个问题——在给定缩放下每隔几格画一个点，点与点之间仍留有暗缝。
//!
//! 与渲染同源：步长按**物理像素**计算，和 `dot.wgsl` 里 `viewport.w` 的每度像素一致。

use pinfall_types::GridLevel;

use crate::error::{RenderError, Result};

/// 点径与点间暗缝（逻辑像素，来自主题令牌）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DotPitch {
    /// 100% 缩放时的点径。
    pub dot_size_px: f32,
    /// 点间暗缝。
    pub dot_gap_px: f32,
}

impl DotPitch {
    /// 构造并校验点径/间距。
    pub fn new(dot_size_px: f32, dot_gap_px: f32) -> Result<Self> {
        let pitch = Self {
            dot_size_px,
            dot_gap_px,
        };
        if !dot_size_px.is_finite() || dot_size_px <= 0.0 {
            return Err(RenderError::InvalidViewport(format!(
                "点径必须为正的有限值，实际 {dot_size_px}"
            )));
        }
        if !dot_gap_px.is_finite() || dot_gap_px < 0.0 {
            return Err(RenderError::InvalidViewport(format!(
                "点间距必须为非负有限值，实际 {dot_gap_px}"
            )));
        }
        Ok(pitch)
    }

    /// 相邻点心的设计间距（逻辑像素）。
    pub fn pitch_px(&self) -> f32 {
        self.dot_size_px + self.dot_gap_px
    }
}

/// 一次抽样的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleStep {
    /// 档位单格边长（千分之一度）；与地图签名一起标识基础层。
    pub cell_deg_milli: u16,
    /// 横纵跨过的格数；1 表示逐格绘制。
    pub stride: u16,
}

/// 计算抽样步长。
///
/// `panel_px` 为面板物理像素宽高，`zoom` 为相机缩放倍率。步长保证相邻点心的
/// 物理间距不小于 `dot_size_px + dot_gap_px`，因此任何缩放下都不会把点阵涂成实心；
/// 缩放增大时步长单调不增，且只会逐级下降。
pub fn sample_step(
    level: &GridLevel,
    zoom: f32,
    panel_px: [f32; 2],
    pitch: DotPitch,
) -> Result<SampleStep> {
    if !zoom.is_finite() || zoom <= 0.0 {
        return Err(RenderError::InvalidViewport(format!(
            "缩放倍率必须为正的有限值，实际 {zoom}"
        )));
    }
    if !panel_px[0].is_finite() || !panel_px[1].is_finite() || panel_px[0] <= 0.0 {
        return Err(RenderError::InvalidViewport(format!(
            "面板宽度必须为正的有限值，实际 {}×{}",
            panel_px[0], panel_px[1]
        )));
    }
    let level_width = level.width.max(1);
    let cell_width_px = panel_px[0] / f32::from(level_width) * zoom;
    if !cell_width_px.is_finite() || cell_width_px <= 0.0 {
        return Err(RenderError::InvalidViewport(format!(
            "单格像素宽度非法：{cell_width_px}"
        )));
    }
    let raw = (pitch.pitch_px() / cell_width_px).ceil().max(1.0);
    let stride = raw.min(f32::from(level_width)).max(1.0) as u16;
    Ok(SampleStep {
        cell_deg_milli: level.cell_deg_milli,
        stride,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(width: u16, height: u16, cell_deg_milli: u16) -> GridLevel {
        let mut level = GridLevel::blank(width, height, cell_deg_milli).expect("合法网格");
        level.set_land(width / 2, height / 2).expect("合法坐标");
        level
    }

    fn pitch() -> DotPitch {
        DotPitch::new(3.0, 1.0).expect("合法点径")
    }

    #[test]
    fn half_degree_level_keeps_gaps_at_fit_zoom() {
        // 0.5° 档为 720×360；面板 1440×720 时每格 2 px，适配缩放即 zoom = 1。
        let level = level(720, 360, 500);
        let panel = [1440.0, 720.0];
        let sample = sample_step(&level, 1.0, panel, pitch()).expect("抽样");
        assert_eq!(sample.cell_deg_milli, 500);
        let cell_px = panel[0] / 720.0;
        assert!(
            f32::from(sample.stride) * cell_px >= pitch().pitch_px() - 1e-3,
            "步长 {} × 格宽 {cell_px} 小于设计间距",
            sample.stride
        );
        assert!(sample.stride >= 2, "0.5° 档在适配缩放下不能被抽成实心");
    }

    #[test]
    fn stride_is_monotone_and_steps_by_one_while_zooming_in() {
        let level = level(720, 360, 500);
        let panel = [1440.0, 720.0];
        let mut previous = u16::MAX;
        let mut zoom = 1.0f32;
        while zoom <= 4.0 {
            let sample = sample_step(&level, zoom, panel, pitch()).expect("抽样");
            assert!(
                sample.stride <= previous,
                "zoom={zoom} 时步长反增：{} > {previous}",
                sample.stride
            );
            assert!(
                previous == u16::MAX || previous - sample.stride <= 1,
                "zoom={zoom} 步长跳变超过 1 格：{previous} -> {}",
                sample.stride
            );
            previous = sample.stride;
            zoom *= 1.02;
        }
        assert_eq!(previous, 1, "放大到 4 倍后应逐格绘制");
    }

    #[test]
    fn stride_never_exceeds_level_width() {
        let level = level(36, 18, 10_000);
        let sample = sample_step(&level, 1.0, [10.0, 10.0], pitch()).expect("抽样");
        assert!(sample.stride <= 36);
        assert!(sample.stride >= 1);
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        let level = level(36, 18, 10_000);
        assert!(sample_step(&level, f32::NAN, [720.0, 360.0], pitch()).is_err());
        assert!(sample_step(&level, 0.0, [720.0, 360.0], pitch()).is_err());
        assert!(sample_step(&level, 1.0, [0.0, 360.0], pitch()).is_err());
        assert!(sample_step(&level, 1.0, [f32::INFINITY, 360.0], pitch()).is_err());
        assert!(DotPitch::new(0.0, 1.0).is_err());
        assert!(DotPitch::new(3.0, -1.0).is_err());
    }
}
