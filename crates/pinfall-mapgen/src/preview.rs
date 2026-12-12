//! PNG 预览：把某一档渲染成点阵图，便于人工比对 index-0 的视觉密度。
//!
//! 预览只用于开发核对，不入库、不参与产品渲染。

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use pinfall_types::grid::{GridLevel, LAND_NO_COUNTRY, SEA};

use crate::error::{Error, Result};

const BACKGROUND: [u8; 3] = [10, 14, 22];
const NO_COUNTRY_COLOR: [u8; 3] = [168, 176, 190];
/// 单格内点的直径占比。
const DOT_SCALE: f64 = 0.46;

/// 渲染预览 PNG；`px_per_cell` 为每格像素边长。
pub fn render_preview(
    level: &GridLevel,
    countries: &[String],
    path: &Path,
    px_per_cell: u32,
) -> Result<()> {
    if px_per_cell == 0 {
        return Err(Error::InvalidArgument("每格像素数不能为 0".to_owned()));
    }
    let width = u32::from(level.width) * px_per_cell;
    let height = u32::from(level.height) * px_per_cell;
    let mut buffer = vec![0u8; (width * height * 3) as usize];
    for pixel in buffer.as_chunks_mut::<3>().0 {
        pixel.copy_from_slice(&BACKGROUND);
    }
    let radius = f64::from(px_per_cell) * DOT_SCALE;
    for y in 0..level.height {
        for x in 0..level.width {
            if !level.is_land(x, y)? {
                continue;
            }
            let color = match level.country_index(x, y)? {
                SEA => continue,
                LAND_NO_COUNTRY => NO_COUNTRY_COLOR,
                value => countries
                    .get(usize::from(value - pinfall_types::grid::COUNTRY_BASE))
                    .map_or(NO_COUNTRY_COLOR, |code| country_color(code)),
            };
            let center_x = f64::from(u32::from(x) * px_per_cell) + f64::from(px_per_cell) / 2.0;
            let center_y = f64::from(u32::from(y) * px_per_cell) + f64::from(px_per_cell) / 2.0;
            draw_dot(
                &mut buffer,
                width,
                height,
                center_x,
                center_y,
                radius,
                color,
            );
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(path)?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&buffer)?;
    // 显式收尾：Drop 里吞掉的 IEND / flush 错误必须暴露出来。
    writer.finish()?;
    Ok(())
}

fn draw_dot(
    buffer: &mut [u8],
    width: u32,
    height: u32,
    center_x: f64,
    center_y: f64,
    radius: f64,
    color: [u8; 3],
) {
    let reach = radius + 0.5;
    let first_x = (center_x - reach).floor().max(0.0) as u32;
    let last_x = ((center_x + reach).ceil() as i64).clamp(0, i64::from(width) - 1) as u32;
    let first_y = (center_y - reach).floor().max(0.0) as u32;
    let last_y = ((center_y + reach).ceil() as i64).clamp(0, i64::from(height) - 1) as u32;
    for py in first_y..=last_y {
        for px in first_x..=last_x {
            let dx = f64::from(px) + 0.5 - center_x;
            let dy = f64::from(py) + 0.5 - center_y;
            let coverage = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            if coverage <= 0.0 {
                continue;
            }
            let offset = ((py * width + px) * 3) as usize;
            for channel in 0..3 {
                let base = f64::from(buffer[offset + channel]);
                let mixed = base * (1.0 - coverage) + f64::from(color[channel]) * coverage;
                buffer[offset + channel] = mixed.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// 国家配色：由 ISO2 稳定散列到色相，保证同一国家跨档同色。
fn country_color(code: &str) -> [u8; 3] {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in code.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let hue = (hash % 360) as f64 / 360.0;
    hsl_to_rgb(hue, 0.42, 0.70)
}

fn hsl_to_rgb(hue: f64, saturation: f64, lightness: f64) -> [u8; 3] {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let section = hue * 6.0;
    let x = chroma * (1.0 - (section % 2.0 - 1.0).abs());
    let (red, green, blue) = match section as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = lightness - chroma / 2.0;
    [
        ((red + m) * 255.0).round() as u8,
        ((green + m) * 255.0).round() as u8,
        ((blue + m) * 255.0).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_stable_and_distinct() {
        let cn = country_color("CN");
        assert_eq!(cn, country_color("CN"));
        assert_ne!(cn, country_color("US"));
        assert!(cn.iter().any(|channel| *channel > 100));
    }

    #[test]
    fn renders_png_signature() {
        let mut level = GridLevel::blank(8, 4, 5_000).expect("空白网格");
        level
            .set_country(2, 1, pinfall_types::grid::COUNTRY_BASE)
            .expect("合法坐标");
        let path = std::env::temp_dir().join("pinfall-mapgen-preview-test.png");
        render_preview(&level, &["CN".to_owned()], &path, 3).expect("渲染");
        let bytes = std::fs::read(&path).expect("读回");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        std::fs::remove_file(&path).expect("清理临时文件");
    }

    #[test]
    fn rejects_zero_scale() {
        let level = GridLevel::blank(4, 2, 5_000).expect("空白网格");
        let path = std::env::temp_dir().join("pinfall-mapgen-preview-zero.png");
        assert!(render_preview(&level, &[], &path, 0).is_err());
    }
}
