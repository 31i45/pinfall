//! PNG 预览：固定 720×360 相机 + 纯场景帧的 CPU 光栅化。
//!
//! 与桌面渲染共用同一份视觉模型：几何来自 `pinfall_render::SceneFrame`
//! （`frame.base` / `frame.spots`），颜色与点径只来自 `pinfall_render::Theme`。
//! 本模块不碰 wgpu：`pinfall-render` 以 `default-features = false` 引入，导出进程
//! 不需要任何 GPU 上下文，也不启动动效（固定 `t_ms = 0` + `Motion::instant()`）。

use pinfall_render::{Camera, DotMap, HeatScene, Motion, Rgba8, SceneFrame, Theme, Viewport};
use pinfall_types::{GridAsset, HeatField};

use crate::ExportError;

const PNG_WIDTH: u32 = 720;
const PNG_HEIGHT: u32 = 360;

struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32, background: Rgba8) -> Self {
        let background = rgb(background);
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

fn rgb(color: Rgba8) -> [u8; 3] {
    [color.r, color.g, color.b]
}

/// 渲染 720×360 的确定性 PNG。
pub(crate) fn render(field: &HeatField, grid: Option<&GridAsset>) -> Result<Vec<u8>, ExportError> {
    let theme = Theme::embedded()?;
    let grid = grid.ok_or_else(|| {
        ExportError::Export("PNG 导出需要地图资产（点阵来自 SceneFrame.base）".to_owned())
    })?;
    let mut map = DotMap::from_asset(grid.clone())?;
    map.select_level(PNG_WIDTH as f32)?;
    let camera = Camera::new(Viewport::new(PNG_WIDTH as f32, PNG_HEIGHT as f32, 1.0)?);
    let scene = HeatScene::new(&map, None, field, Motion::instant(), 0.0)?;
    let frame = SceneFrame::build(
        &map,
        Some(&scene),
        &camera,
        &theme,
        0.0,
        None,
        theme.palette.accent,
    )?;

    let mut canvas = Canvas::new(PNG_WIDTH, PNG_HEIGHT, theme.palette.canvas);
    let base_diameter = (theme.map.dot_size_px * camera.zoom())
        .clamp(theme.map.min_dot_size_px, theme.map.max_dot_size_px);
    let base_radius = base_diameter * 0.5;
    let idle = rgb(theme.palette.dot_idle);
    for point in frame.base.points() {
        let screen = camera.latlon_to_screen(90.0 - point[1], point[0] - 180.0);
        canvas.fill_circle(screen[0], screen[1], base_radius, idle, 1.0);
    }

    let glow = rgb(theme.palette.glow);
    let hot_ceiling = theme.map.max_dot_size_px * theme.hotspot_size_scale(1.0);
    for spot in &frame.spots {
        let screen = camera.latlon_to_screen(90.0 - spot.world[1], spot.world[0] - 180.0);
        let center_y = screen[1] + spot.lift_px;
        let diameter =
            (base_diameter * spot.size_scale).clamp(theme.map.min_dot_size_px, hot_ceiling);
        let radius = diameter * 0.5;
        // 光晕半径与强度都来自 SceneFrame：半径同 glow.wgsl，强度为主题 glow_intensity × heat^1.5。
        let glow_radius = theme.map.glow_radius_px * spot.size_scale + radius;
        canvas.fill_circle(screen[0], center_y, glow_radius, glow, spot.glow);
        let color = if spot.trail {
            theme.palette.migration_trail
        } else {
            theme.hotspot_color(spot.heat)
        };
        // CPU 预览用状态透明度铺实心点：中心像素等于主题 ramp，可直接断言（±2/255）。
        canvas.fill_circle(screen[0], center_y, radius, rgb(color), spot.alpha);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        Theme::embedded().expect("内嵌主题合法")
    }

    fn sample_field() -> HeatField {
        let field: HeatField =
            serde_json::from_str(include_str!("../../../fixtures/heatfield.v3.sample.json"))
                .expect("内嵌样例合法");
        field.validate().expect("样例通过契约校验");
        field
    }

    fn grid() -> GridAsset {
        GridAsset::decode(include_bytes!("../../../assets/world.grid.v1.bin"))
            .expect("内嵌地图可解码")
    }

    fn decode_rgb(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().expect("PNG 头");
        let mut buffer = vec![0; reader.output_buffer_size().expect("输出缓冲大小")];
        let info = reader.next_frame(&mut buffer).expect("PNG 数据");
        assert_eq!(info.color_type, png::ColorType::Rgb);
        buffer.truncate(info.buffer_size());
        (info.width, info.height, buffer)
    }

    #[test]
    fn png_is_720x360_and_byte_deterministic() {
        let field = sample_field();
        let first = render(&field, Some(&grid())).expect("导出 PNG");
        let second = render(&field, Some(&grid())).expect("二次导出 PNG");
        assert_eq!(first, second, "同一输入必须产出字节一致的 PNG");
        let (width, height, _) = decode_rgb(&first);
        assert_eq!((width, height), (PNG_WIDTH, PNG_HEIGHT));
    }

    #[test]
    fn hotspot_center_pixel_matches_theme_ramp() {
        let field = sample_field();
        let bytes = render(&field, Some(&grid())).expect("导出 PNG");
        let (_, _, pixels) = decode_rgb(&bytes);
        let theme = theme();
        let camera =
            Camera::new(Viewport::new(PNG_WIDTH as f32, PNG_HEIGHT as f32, 1.0).expect("合法视口"));
        let cell = field
            .cells
            .iter()
            .max_by(|left, right| left.heat.total_cmp(&right.heat))
            .expect("样例含热点");
        let screen = camera.latlon_to_screen(cell.lat, cell.lon);
        let x = screen[0].floor().clamp(0.0, (PNG_WIDTH - 1) as f32) as usize;
        let y = screen[1].floor().clamp(0.0, (PNG_HEIGHT - 1) as f32) as usize;
        let index = (y * PNG_WIDTH as usize + x) * 3;
        let expected = theme.hotspot_color(cell.heat);
        let actual = [pixels[index], pixels[index + 1], pixels[index + 2]];
        for (channel, (got, want)) in [expected.r, expected.g, expected.b]
            .iter()
            .zip(actual.iter())
            .enumerate()
        {
            assert!(
                got.abs_diff(*want) <= 2,
                "通道 {channel} 偏差超过 2/255：实际 {want}，主题 ramp {got}"
            );
        }
    }

    #[test]
    fn missing_grid_is_an_explicit_error() {
        let error = render(&sample_field(), None).expect_err("缺地图资产必须显式失败");
        assert!(error.to_string().contains("需要地图资产"), "{error}");
    }
}
