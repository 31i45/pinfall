//! PNG 预览：等距圆柱栅格化 + 主题令牌。
//!
//! 只依赖 `HeatField` 与调用方传入的点阵资产，不读工作区路径，也不碰 GPU 上下文。

use pinfall_types::{GridAsset, HeatField};
use serde::Deserialize;

use crate::ExportError;

const PNG_WIDTH: u32 = 720;
const PNG_HEIGHT: u32 = 360;
const THEME_JSON: &str = include_str!("../../../assets/theme.v1.json");

#[derive(Deserialize)]
struct Theme {
    palette: Palette,
    map: MapTokens,
}

#[derive(Deserialize)]
struct Palette {
    canvas: String,
    dot_idle: String,
    dot_low: String,
    heat_mid: String,
    heat_high: String,
    glow: String,
}

#[derive(Deserialize)]
struct MapTokens {
    dot_size_px: f32,
    min_dot_size_px: f32,
    max_dot_size_px: f32,
}

fn theme() -> Result<Theme, ExportError> {
    Ok(serde_json::from_str(THEME_JSON)?)
}

fn hex_color(raw: &str) -> Result<[u8; 3], ExportError> {
    let raw = raw.strip_prefix('#').unwrap_or(raw);
    if raw.len() != 6 {
        return Err(ExportError::Export(format!("主题色值非法：{raw}")));
    }
    let parse = |slot: usize| {
        u8::from_str_radix(&raw[slot..slot + 2], 16)
            .map_err(|_| ExportError::Export(format!("主题色值非法：{raw}")))
    };
    Ok([parse(0)?, parse(2)?, parse(4)?])
}

struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32, background: [u8; 3]) -> Self {
        let mut pixels = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..width * height {
            pixels.extend_from_slice(&background);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    fn blend(&mut self, x: i64, y: i64, color: [u8; 3], alpha: f32) {
        if x < 0 || y < 0 || x >= i64::from(self.width) || y >= i64::from(self.height) {
            return;
        }
        let index = ((y as u32 * self.width + x as u32) * 3) as usize;
        let alpha = alpha.clamp(0.0, 1.0);
        for (channel, value) in color.iter().enumerate() {
            let destination = f32::from(self.pixels[index + channel]);
            let blended = destination.mul_add(1.0 - alpha, f32::from(*value) * alpha);
            self.pixels[index + channel] = blended.round().clamp(0.0, 255.0) as u8;
        }
    }

    fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: [u8; 3], alpha: f32) {
        let radius = radius.max(0.5);
        let min_x = (cx - radius).floor() as i64;
        let max_x = (cx + radius).ceil() as i64;
        let min_y = (cy - radius).floor() as i64;
        let max_y = (cy + radius).ceil() as i64;
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                if dx.mul_add(dx, dy * dy) <= radius * radius {
                    self.blend(x, y, color, alpha);
                }
            }
        }
    }
}

/// 渲染 720×360 的确定性 PNG。
pub(crate) fn render(field: &HeatField, grid: Option<&GridAsset>) -> Result<Vec<u8>, ExportError> {
    let theme = theme()?;
    let mut canvas = Canvas::new(PNG_WIDTH, PNG_HEIGHT, hex_color(&theme.palette.canvas)?);

    if let Some(asset) = grid {
        let level = asset.level_for_width(PNG_WIDTH as f32);
        let idle = hex_color(&theme.palette.dot_idle)?;
        let radius = theme.map.min_dot_size_px.max(0.5) * 0.5;
        for y in 0..level.height {
            for x in 0..level.width {
                if level.is_land(x, y).map_err(ExportError::Contract)? {
                    let px = (f32::from(x) + 0.5) / f32::from(level.width) * PNG_WIDTH as f32;
                    let py = (f32::from(y) + 0.5) / f32::from(level.height) * PNG_HEIGHT as f32;
                    canvas.fill_circle(px, py, radius, idle, 1.0);
                }
            }
        }
    }

    let glow = hex_color(&theme.palette.glow)?;
    let low = hex_color(&theme.palette.dot_low)?;
    let mid = hex_color(&theme.palette.heat_mid)?;
    let high = hex_color(&theme.palette.heat_high)?;
    let base = theme
        .map
        .dot_size_px
        .clamp(theme.map.min_dot_size_px, theme.map.max_dot_size_px);

    for cell in &field.cells {
        let px = (f64::from(cell.lon.clamp(-180.0, 180.0)) + 180.0) / 360.0 * f64::from(PNG_WIDTH);
        let py = (90.0 - f64::from(cell.lat.clamp(-90.0, 90.0))) / 180.0 * f64::from(PNG_HEIGHT);
        let radius = base * (0.8 + cell.heat * 2.2);
        canvas.fill_circle(px as f32, py as f32, radius * 2.2, glow, 0.10);
        canvas.fill_circle(
            px as f32,
            py as f32,
            radius,
            heat_color(cell.heat, low, mid, high),
            0.92,
        );
    }

    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, PNG_WIDTH, PNG_HEIGHT);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&canvas.pixels)?;
    }
    Ok(bytes)
}

fn heat_color(heat: f32, low: [u8; 3], mid: [u8; 3], high: [u8; 3]) -> [u8; 3] {
    if heat <= 0.6 {
        lerp_color(low, mid, heat / 0.6)
    } else {
        lerp_color(mid, high, (heat - 0.6) / 0.4)
    }
}

fn lerp_color(from: [u8; 3], to: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| {
        (f32::from(a) + (f32::from(b) - f32::from(a)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [
        mix(from[0], to[0]),
        mix(from[1], to[1]),
        mix(from[2], to[2]),
    ]
}
