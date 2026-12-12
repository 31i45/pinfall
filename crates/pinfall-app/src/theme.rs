//! 设计令牌：只读 `assets/theme.v1.json`，代码中不出现任何硬编码色值。
//!
//! 令牌文件是共享契约，加载时做结构校验：版本、颜色语法、正尺寸都必须合法，
//! 否则直接报错，避免 UI 在错误的视觉参数下继续运行。

use egui::{Color32, FontId};
use serde::Deserialize;

const THEME_JSON: &str = include_str!("../../../assets/theme.v1.json");

/// 主题解析错误。
#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    /// JSON 结构错误。
    #[error("theme json error: {0}")]
    Json(#[from] serde_json::Error),
    /// 颜色语法错误。
    #[error("invalid color {token}: {value}")]
    Color {
        /// 令牌名。
        token: &'static str,
        /// 原始值。
        value: String,
    },
    /// 结构版本不支持。
    #[error("unsupported theme schema {found}")]
    Schema {
        /// 实际版本。
        found: u16,
    },
    /// 数值不合法。
    #[error("invalid theme metric {field}: {value}")]
    Metric {
        /// 字段名。
        field: &'static str,
        /// 原始值。
        value: f32,
    },
}

/// 解析后的主题。
#[derive(Debug, Clone)]
pub struct Theme {
    /// 颜色。
    pub palette: Palette,
    /// 地图几何。
    pub map: MapTokens,
    /// 字号。
    pub typography: Typography,
    /// 动效。
    pub motion: Motion,
}

/// 调色板。
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// 应用底色。
    pub canvas: Color32,
    /// 面板底色。
    pub panel: Color32,
    /// 面板描边。
    pub panel_border: Color32,
    /// 主要文字。
    pub text_primary: Color32,
    /// 次级文字。
    pub text_secondary: Color32,
    /// 辅助文字。
    pub text_muted: Color32,
    /// 无数据点位。
    pub dot_idle: Color32,
    /// 低热点位。
    pub dot_low: Color32,
    /// 常规热点。
    pub heat_mid: Color32,
    /// 高热点。
    pub heat_high: Color32,
    /// 光晕。
    pub glow: Color32,
    /// 强调色。
    pub accent: Color32,
    /// 迁移残影。
    pub migration_trail: Color32,
}

/// 地图几何令牌。
#[derive(Debug, Clone, Copy)]
pub struct MapTokens {
    /// 基准点径。
    pub dot_size_px: f32,
    /// 点间暗缝。
    pub dot_gap_px: f32,
    /// 最小点径。
    pub min_dot_size_px: f32,
    /// 最大点径。
    pub max_dot_size_px: f32,
    /// 光晕半径。
    pub glow_radius_px: f32,
    /// 光晕强度。
    pub glow_intensity: f32,
    /// 面板圆角。
    pub panel_radius_px: u8,
    /// 面板内边距。
    pub panel_padding_px: u8,
}

/// 字号令牌。
#[derive(Debug, Clone, Copy)]
pub struct Typography {
    /// 图例字号。
    pub legend_size_px: f32,
    /// 说明字号。
    pub caption_size_px: f32,
    /// 标题字号。
    pub title_size_px: f32,
}

impl Typography {
    /// 图例字体。
    pub fn legend(&self) -> FontId {
        FontId::proportional(self.legend_size_px)
    }

    /// 说明字体。
    pub fn caption(&self) -> FontId {
        FontId::proportional(self.caption_size_px)
    }

    /// 标题字体。
    pub fn title(&self) -> FontId {
        FontId::proportional(self.title_size_px)
    }
}

/// 动效令牌。
#[derive(Debug, Clone, Copy)]
pub struct Motion {
    /// 新热点落下。
    pub erupt_ms: u64,
    /// 升温。
    pub heat_ms: u64,
    /// 降温/消退。
    pub fade_ms: u64,
    /// 迁移。
    pub migrate_ms: u64,
    /// 空闲脉冲（0 = 关闭）。
    pub idle_pulse_ms: u64,
}

impl Motion {
    /// 按秒计的时长。
    pub fn seconds(ms: u64) -> f32 {
        ms as f32 / 1000.0
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTheme {
    schema: u16,
    palette: RawPalette,
    map: RawMap,
    typography: RawTypography,
    motion: RawMotion,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPalette {
    canvas: String,
    panel: String,
    panel_border: String,
    text_primary: String,
    text_secondary: String,
    text_muted: String,
    dot_idle: String,
    dot_low: String,
    heat_mid: String,
    heat_high: String,
    glow: String,
    accent: String,
    migration_trail: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMap {
    dot_size_px: f32,
    dot_gap_px: f32,
    min_dot_size_px: f32,
    max_dot_size_px: f32,
    glow_radius_px: f32,
    glow_intensity: f32,
    panel_radius_px: u8,
    panel_padding_px: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTypography {
    legend_size_px: f32,
    caption_size_px: f32,
    title_size_px: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMotion {
    erupt_ms: u64,
    heat_ms: u64,
    fade_ms: u64,
    migrate_ms: u64,
    easing: String,
    idle_pulse_ms: u64,
}

impl Theme {
    /// 解析内嵌令牌文件。
    pub fn embedded() -> Result<Self, ThemeError> {
        let raw: RawTheme = serde_json::from_str(THEME_JSON)?;
        if raw.schema != 1 {
            return Err(ThemeError::Schema { found: raw.schema });
        }
        for (field, value) in [
            ("map.dot_size_px", raw.map.dot_size_px),
            ("map.dot_gap_px", raw.map.dot_gap_px),
            ("map.min_dot_size_px", raw.map.min_dot_size_px),
            ("map.max_dot_size_px", raw.map.max_dot_size_px),
            ("map.glow_radius_px", raw.map.glow_radius_px),
            ("map.glow_intensity", raw.map.glow_intensity),
            ("typography.legend_size_px", raw.typography.legend_size_px),
            ("typography.caption_size_px", raw.typography.caption_size_px),
            ("typography.title_size_px", raw.typography.title_size_px),
        ] {
            if !value.is_finite() || value <= 0.0 {
                return Err(ThemeError::Metric { field, value });
            }
        }
        if raw.map.min_dot_size_px > raw.map.max_dot_size_px {
            return Err(ThemeError::Metric {
                field: "map.min_dot_size_px",
                value: raw.map.min_dot_size_px,
            });
        }
        if raw.map.dot_gap_px >= raw.map.dot_size_px {
            return Err(ThemeError::Metric {
                field: "map.dot_gap_px",
                value: raw.map.dot_gap_px,
            });
        }
        if raw.motion.easing != "ease_out_cubic" {
            return Err(ThemeError::Metric {
                field: "motion.easing",
                value: f32::NAN,
            });
        }

        let palette = Palette {
            canvas: color("palette.canvas", &raw.palette.canvas)?,
            panel: color("palette.panel", &raw.palette.panel)?,
            panel_border: color("palette.panel_border", &raw.palette.panel_border)?,
            text_primary: color("palette.text_primary", &raw.palette.text_primary)?,
            text_secondary: color("palette.text_secondary", &raw.palette.text_secondary)?,
            text_muted: color("palette.text_muted", &raw.palette.text_muted)?,
            dot_idle: color("palette.dot_idle", &raw.palette.dot_idle)?,
            dot_low: color("palette.dot_low", &raw.palette.dot_low)?,
            heat_mid: color("palette.heat_mid", &raw.palette.heat_mid)?,
            heat_high: color("palette.heat_high", &raw.palette.heat_high)?,
            glow: color("palette.glow", &raw.palette.glow)?,
            accent: color("palette.accent", &raw.palette.accent)?,
            migration_trail: color("palette.migration_trail", &raw.palette.migration_trail)?,
        };

        Ok(Self {
            palette,
            map: MapTokens {
                dot_size_px: raw.map.dot_size_px,
                dot_gap_px: raw.map.dot_gap_px,
                min_dot_size_px: raw.map.min_dot_size_px,
                max_dot_size_px: raw.map.max_dot_size_px,
                glow_radius_px: raw.map.glow_radius_px,
                glow_intensity: raw.map.glow_intensity,
                panel_radius_px: raw.map.panel_radius_px,
                panel_padding_px: raw.map.panel_padding_px,
            },
            typography: Typography {
                legend_size_px: raw.typography.legend_size_px,
                caption_size_px: raw.typography.caption_size_px,
                title_size_px: raw.typography.title_size_px,
            },
            motion: Motion {
                erupt_ms: raw.motion.erupt_ms,
                heat_ms: raw.motion.heat_ms,
                fade_ms: raw.motion.fade_ms,
                migrate_ms: raw.motion.migrate_ms,
                idle_pulse_ms: raw.motion.idle_pulse_ms,
            },
        })
    }
}

fn color(token: &'static str, value: &str) -> Result<Color32, ThemeError> {
    Color32::from_hex(value).map_err(|_| ThemeError::Color {
        token,
        value: value.to_owned(),
    })
}

/// 统一缓动：`ease_out_cubic`。
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let inverse = 1.0 - t;
    1.0 - inverse * inverse * inverse
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_theme_is_valid() {
        let theme = Theme::embedded().expect("主题必须合法");
        assert!(theme.map.dot_size_px >= theme.map.min_dot_size_px);
        assert!(theme.map.dot_size_px <= theme.map.max_dot_size_px);
        assert!(theme.map.glow_intensity > 0.0 && theme.map.glow_intensity <= 1.0);
        assert_eq!(theme.motion.idle_pulse_ms, 0);
        for color in [
            theme.palette.canvas,
            theme.palette.panel,
            theme.palette.accent,
            theme.palette.heat_high,
        ] {
            assert_eq!(color.a(), 255);
        }
    }

    #[test]
    fn easing_is_monotonic() {
        let mut previous = ease_out_cubic(0.0);
        for step in 1..=20 {
            let value = ease_out_cubic(step as f32 / 20.0);
            assert!(value >= previous);
            previous = value;
        }
        assert!((ease_out_cubic(1.0) - 1.0).abs() < f32::EPSILON);
    }
}
