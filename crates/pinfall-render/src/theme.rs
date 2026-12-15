//! 设计令牌：只读 `assets/theme.v1.json`，任何色值与尺寸都不得在渲染代码里硬编码。
//!
//! 同时提供热度 → 视觉的确定性映射（颜色、透明度、半径、光晕），
//! 该映射只依赖主题令牌与 `heat`，不参与任何统计计算。

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::error::{RenderError, Result, io_error};

/// 内嵌主题，保证 headless 渲染与打包后的可执行文件行为一致。
pub const EMBEDDED_THEME_JSON: &str = include_str!("../../../assets/theme.v1.json");

/// 8 位 sRGB 颜色（含 alpha）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba8 {
    /// 红。
    pub r: u8,
    /// 绿。
    pub g: u8,
    /// 蓝。
    pub b: u8,
    /// 透明度。
    pub a: u8,
}

impl Rgba8 {
    /// 构造不透明颜色。
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// 解析 `#RRGGBB` 或 `#RRGGBBAA`。
    pub fn from_hex(text: &str) -> std::result::Result<Self, String> {
        let bytes = text.as_bytes();
        if bytes.first() != Some(&b'#') || !matches!(bytes.len(), 7 | 9) {
            return Err(format!("颜色必须是 #RRGGBB 或 #RRGGBBAA：{text}"));
        }
        let mut channels = [255u8; 4];
        for (slot, chunk) in bytes[1..].chunks(2).enumerate() {
            let pair = std::str::from_utf8(chunk).map_err(|_| format!("颜色含非 ASCII：{text}"))?;
            channels[slot] =
                u8::from_str_radix(pair, 16).map_err(|_| format!("颜色含非法十六进制：{text}"))?;
        }
        Ok(Self {
            r: channels[0],
            g: channels[1],
            b: channels[2],
            a: channels[3],
        })
    }

    /// 规范化为 `#RRGGBB` / `#RRGGBBAA`。
    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }

    /// 转换为线性空间 RGBA，供 sRGB 渲染目标直接写入。
    pub fn to_linear(self) -> [f32; 4] {
        [
            srgb_to_linear(f32::from(self.r) / 255.0),
            srgb_to_linear(f32::from(self.g) / 255.0),
            srgb_to_linear(f32::from(self.b) / 255.0),
            f32::from(self.a) / 255.0,
        ]
    }

    /// 在 sRGB 空间按比例混合，保留设计令牌给定的中间色相。
    pub fn lerp_srgb(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| -> u8 {
            let value = f32::from(a) + (f32::from(b) - f32::from(a)) * t;
            value.round().clamp(0.0, 255.0) as u8
        };
        Self {
            r: mix(self.r, other.r),
            g: mix(self.g, other.g),
            b: mix(self.b, other.b),
            a: mix(self.a, other.a),
        }
    }

    /// sRGB 相对亮度（0..=1），用于测试与排序断言。
    pub fn luminance(self) -> f32 {
        (0.2126 * f32::from(self.r) + 0.7152 * f32::from(self.g) + 0.0722 * f32::from(self.b))
            / 255.0
    }
}

fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

impl fmt::Display for Rgba8 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_hex())
    }
}

impl TryFrom<String> for Rgba8 {
    type Error = String;

    fn try_from(raw: String) -> std::result::Result<Self, Self::Error> {
        Self::from_hex(&raw)
    }
}

impl From<Rgba8> for String {
    fn from(value: Rgba8) -> Self {
        value.to_hex()
    }
}

impl<'de> Deserialize<'de> for Rgba8 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_hex(&raw).map_err(de::Error::custom)
    }
}

impl Serialize for Rgba8 {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

/// 调色板令牌。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Palette {
    /// 应用底色。
    pub canvas: Rgba8,
    /// 面板底色（渲染层只用于身份校验式读取，不直接绘制面板）。
    pub panel: Rgba8,
    /// 面板描边。
    pub panel_border: Rgba8,
    /// 主要文字。
    pub text_primary: Rgba8,
    /// 次级文字。
    pub text_secondary: Rgba8,
    /// 辅助文字。
    pub text_muted: Rgba8,
    /// 无热度陆地点位。
    pub dot_idle: Rgba8,
    /// 低热度过渡色。
    pub dot_low: Rgba8,
    /// 常规热点主橙。
    pub heat_mid: Rgba8,
    /// 高热点提亮。
    pub heat_high: Rgba8,
    /// 光晕叠加色。
    pub glow: Rgba8,
    /// 交互反馈色。
    pub accent: Rgba8,
    /// 迁移动效残影。
    pub migration_trail: Rgba8,
}

/// 地图几何与光晕令牌。
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapTokens {
    /// 100% 缩放时的点径（逻辑像素）。
    pub dot_size_px: f32,
    /// 点间暗缝。
    pub dot_gap_px: f32,
    /// 点径下限。
    pub min_dot_size_px: f32,
    /// 点径上限，超过后改为间距扩张。
    pub max_dot_size_px: f32,
    /// 光晕模糊半径（逻辑像素）。
    pub glow_radius_px: f32,
    /// 光晕最大强度。
    pub glow_intensity: f32,
    /// 面板圆角（渲染层不绘制面板）。
    pub panel_radius_px: f32,
    /// 面板内边距（渲染层不绘制面板）。
    pub panel_padding_px: f32,
}

/// 字号令牌。
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Typography {
    /// 图例字号。
    pub legend_size_px: f32,
    /// 说明文字字号。
    pub caption_size_px: f32,
    /// 标题字号。
    pub title_size_px: f32,
}

/// 统一缓动。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Easing {
    /// `1 - (1 - t)^3`。
    EaseOutCubic,
}

impl Easing {
    /// 对归一化进度应用缓动，输入输出都在 0..=1。
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::EaseOutCubic => 1.0 - (1.0 - t).powi(3),
        }
    }
}

/// 动效时长与缓动。
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Motion {
    /// 爆发入场时长。
    pub erupt_ms: u32,
    /// 升温时长。
    pub heat_ms: u32,
    /// 降温/消退时长。
    pub fade_ms: u32,
    /// 迁移时长。
    pub migrate_ms: u32,
    /// 统一缓动。
    pub easing: Easing,
    /// 空闲呼吸时长；0 表示关闭。
    pub idle_pulse_ms: u32,
}

impl Motion {
    /// 减少动画：全部时长按 0 处理。
    pub const fn instant() -> Self {
        Self {
            erupt_ms: 0,
            heat_ms: 0,
            fade_ms: 0,
            migrate_ms: 0,
            easing: Easing::EaseOutCubic,
            idle_pulse_ms: 0,
        }
    }

    /// 对归一化进度应用主题缓动。
    pub fn ease(self, t: f32) -> f32 {
        self.easing.apply(t)
    }
}

/// 主题令牌全集。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    /// 结构版本。
    pub schema: u16,
    /// 调色板。
    pub palette: Palette,
    /// 地图令牌。
    pub map: MapTokens,
    /// 字号令牌。
    pub typography: Typography,
    /// 动效令牌。
    pub motion: Motion,
}

impl Theme {
    /// 解析并校验主题 JSON。
    pub fn parse(json: &str) -> Result<Self> {
        let theme: Self =
            serde_json::from_str(json).map_err(|error| RenderError::Theme(error.to_string()))?;
        theme.validated()
    }

    /// 读取主题文件。
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|error| io_error(path, error))?;
        Self::parse(&text)
    }

    /// 内嵌主题（与 `assets/theme.v1.json` 同步）。
    pub fn embedded() -> Result<Self> {
        Self::parse(EMBEDDED_THEME_JSON)
    }

    fn validated(self) -> Result<Self> {
        if self.schema != 1 {
            return Err(RenderError::Theme(format!(
                "schema 必须为 1，实际 {}",
                self.schema
            )));
        }
        check_positive("map.dot_size_px", self.map.dot_size_px)?;
        check_positive("map.min_dot_size_px", self.map.min_dot_size_px)?;
        check_positive("map.max_dot_size_px", self.map.max_dot_size_px)?;
        check_positive("map.glow_radius_px", self.map.glow_radius_px)?;
        check_positive("typography.legend_size_px", self.typography.legend_size_px)?;
        check_positive(
            "typography.caption_size_px",
            self.typography.caption_size_px,
        )?;
        check_positive("typography.title_size_px", self.typography.title_size_px)?;
        if self.map.min_dot_size_px > self.map.dot_size_px
            || self.map.dot_size_px > self.map.max_dot_size_px
        {
            return Err(RenderError::Theme(format!(
                "点径必须满足 min <= base <= max，实际 {} <= {} <= {}",
                self.map.min_dot_size_px, self.map.dot_size_px, self.map.max_dot_size_px
            )));
        }
        if !self.map.dot_gap_px.is_finite() || self.map.dot_gap_px < 0.0 {
            return Err(RenderError::Theme(format!(
                "map.dot_gap_px 必须为非负有限值，实际 {}",
                self.map.dot_gap_px
            )));
        }
        if !(0.0..=1.0).contains(&self.map.glow_intensity) {
            return Err(RenderError::Theme(format!(
                "map.glow_intensity 必须落在 [0,1]，实际 {}",
                self.map.glow_intensity
            )));
        }
        Ok(self)
    }

    /// heat → 点位颜色：青 → 低热过渡 → 主橙 → 提亮橙。
    ///
    /// 输入是原始热度，内部先做感知压缩（[`visual_heat`]）；图例、地图与导出共用
    /// 这一条曲线，保证「图上更亮」和「图例位置」始终一致。
    pub fn hotspot_color(&self, heat: f32) -> Rgba8 {
        let heat = visual_heat(heat);
        let palette = &self.palette;
        if heat <= 0.35 {
            palette.dot_idle.lerp_srgb(palette.dot_low, heat / 0.35)
        } else if heat <= 0.7 {
            palette
                .dot_low
                .lerp_srgb(palette.heat_mid, (heat - 0.35) / 0.35)
        } else {
            palette
                .heat_mid
                .lerp_srgb(palette.heat_high, (heat - 0.7) / 0.3)
        }
    }

    /// heat → 点位透明度：低热不抢注意力，高热接近实心。
    pub fn hotspot_alpha(&self, heat: f32) -> f32 {
        0.68 + 0.32 * heat.clamp(0.0, 1.0)
    }

    /// heat → 点径倍率。
    pub fn hotspot_size_scale(&self, heat: f32) -> f32 {
        1.0 + 0.9 * heat.clamp(0.0, 1.0)
    }

    /// heat → 光晕强度（已乘以主题上限）。
    pub fn hotspot_glow(&self, heat: f32) -> f32 {
        self.map.glow_intensity * heat.clamp(0.0, 1.0).powf(1.5)
    }
}

/// 视觉感知压缩：真实单窗口的热度分布长尾极重，线性映射会让整张地图只剩一个亮点。
///
/// 只压缩**显示强度**，统计值、排序与悬停百分比仍使用原始 heat；地图、图例与
/// PNG 导出共用这一条曲线。
pub fn visual_heat(heat: f32) -> f32 {
    heat.clamp(0.0, 1.0).powf(0.45)
}

fn check_positive(name: &str, value: f32) -> Result<()> {
    if value.is_finite() && value > 0.0 {
        Ok(())
    } else {
        Err(RenderError::Theme(format!(
            "{name} 必须为正的有限值，实际 {value}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_theme_is_valid_and_matches_tokens() {
        let theme = Theme::embedded().expect("内嵌主题必须合法");
        assert_eq!(theme.palette.canvas, Rgba8::rgb(0x0B, 0x0C, 0x0E));
        assert_eq!(theme.palette.heat_high, Rgba8::rgb(0xFF, 0x8A, 0x4C));
        assert_eq!(theme.map.dot_size_px, 3.0);
        assert_eq!(theme.motion.erupt_ms, 260);
        assert_eq!(theme.motion.easing, Easing::EaseOutCubic);
    }

    #[test]
    fn hex_roundtrip_and_errors() {
        assert_eq!(
            Rgba8::from_hex("#FF8A4C").expect("合法"),
            Rgba8::rgb(255, 138, 76)
        );
        assert_eq!(
            Rgba8::from_hex("#FF8A4C80").expect("合法"),
            Rgba8 {
                r: 255,
                g: 138,
                b: 76,
                a: 128
            }
        );
        assert!(Rgba8::from_hex("FF8A4C").is_err());
        assert!(Rgba8::from_hex("#GG8A4C").is_err());
        assert_eq!(Rgba8::rgb(255, 138, 76).to_hex(), String::from("#FF8A4C"));
    }

    #[test]
    fn heat_ramp_preserves_endpoints_and_brightens_monotonically() {
        let theme = Theme::embedded().expect("合法");
        assert_eq!(theme.hotspot_color(0.0), theme.palette.dot_idle);
        assert_eq!(theme.hotspot_color(1.0), theme.palette.heat_high);
        // 感知压缩把长尾抬到可见区间：0.1、0.2 不再贴地。
        assert!(visual_heat(0.1) > 0.3, "{}", visual_heat(0.1));
        assert!(visual_heat(0.2) > 0.45, "{}", visual_heat(0.2));
        let stops = [0.0, 0.1, 0.2, 0.35, 0.5, 0.7, 0.9, 1.0];
        let mut previous = f32::MIN;
        for heat in stops {
            let luminance = theme.hotspot_color(heat).luminance();
            assert!(
                luminance >= previous - 0.01,
                "heat={heat} 亮度明显下降：{luminance} < {previous}"
            );
            previous = luminance;
        }
        assert!(theme.hotspot_color(0.7).luminance() > theme.hotspot_color(0.35).luminance());
        assert!(theme.hotspot_color(1.0).luminance() > theme.hotspot_color(0.7).luminance());
        assert!(theme.hotspot_size_scale(1.0) > theme.hotspot_size_scale(0.0));
        assert!(theme.hotspot_glow(1.0) > theme.hotspot_glow(0.5));
        assert_eq!(theme.hotspot_glow(0.0), 0.0);
    }

    #[test]
    fn invalid_theme_is_rejected_with_reason() {
        let broken =
            EMBEDDED_THEME_JSON.replace("\"glow_intensity\": 0.35", "\"glow_intensity\": 1.5");
        let error = Theme::parse(&broken).expect_err("必须拒绝越界光晕");
        assert!(matches!(error, RenderError::Theme(_)));
        let unknown = EMBEDDED_THEME_JSON.replace("\"canvas\"", "\"canvass\"");
        assert!(Theme::parse(&unknown).is_err());
    }

    #[test]
    fn linear_conversion_matches_reference_values() {
        let black = Rgba8::rgb(0, 0, 0).to_linear();
        assert_eq!(&black[..3], &[0.0, 0.0, 0.0]);
        let white = Rgba8::rgb(255, 255, 255).to_linear();
        assert!((white[0] - 1.0).abs() < 1e-6);
        let mid = Rgba8::rgb(128, 128, 128).to_linear();
        assert!((mid[0] - 0.215_86).abs() < 1e-4);
    }
}
