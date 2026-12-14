//! 离屏渲染与 PNG 快照：headless wgpu 设备 + 回读，用于视觉回归与人工预览。

use std::path::Path;

use crate::anim::HeatScene;
use crate::asset::DotMap;
use crate::camera::{Camera, Viewport};
use crate::error::{RenderError, Result, io_error};
use crate::renderer::MapRenderer;
use crate::theme::Theme;

/// headless 渲染目标格式；必须为 sRGB。
pub const SNAPSHOT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// 一帧 RGBA8 像素。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Frame {
    /// 宽度。
    pub fn width(&self) -> u32 {
        self.width
    }

    /// 高度。
    pub fn height(&self) -> u32 {
        self.height
    }

    /// 紧凑 RGBA 字节。
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// 读取单个像素。
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        assert!(x < self.width && y < self.height, "像素坐标越界");
        let offset = ((y * self.width + x) * 4) as usize;
        [
            self.rgba[offset],
            self.rgba[offset + 1],
            self.rgba[offset + 2],
            self.rgba[offset + 3],
        ]
    }

    /// 全帧平均亮度（sRGB 加权）。
    pub fn mean_luminance(&self) -> f64 {
        if self.rgba.is_empty() {
            return 0.0;
        }
        let mut sum = 0.0f64;
        for pixel in self.rgba.as_chunks::<4>().0 {
            sum += 0.2126 * f64::from(pixel[0])
                + 0.7152 * f64::from(pixel[1])
                + 0.0722 * f64::from(pixel[2]);
        }
        sum / (255.0 * (self.rgba.len() / 4) as f64)
    }

    /// 编码为 PNG。
    pub fn png(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|error| RenderError::Png(error.to_string()))?;
            writer
                .write_image_data(&self.rgba)
                .map_err(|error| RenderError::Png(error.to_string()))?;
            writer
                .finish()
                .map_err(|error| RenderError::Png(error.to_string()))?;
        }
        Ok(out)
    }

    /// 写入 PNG 文件。
    pub fn write_png(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let bytes = self.png()?;
        std::fs::write(path, bytes).map_err(|error| io_error(path, error))
    }
}

/// headless 渲染器：自建设备与目标纹理，渲染后可按需回读。
pub struct HeadlessRenderer {
    _instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: MapRenderer,
    target: wgpu::Texture,
    target_view: wgpu::TextureView,
    width: u32,
    height: u32,
    dpr: f32,
}

impl HeadlessRenderer {
    /// 创建指定像素尺寸的 headless 渲染器。
    pub fn new(width: u32, height: u32, dpr: f32) -> Result<Self> {
        Self::with_theme(width, height, dpr, Theme::embedded()?)
    }

    /// 使用指定主题创建 headless 渲染器。
    pub fn with_theme(width: u32, height: u32, dpr: f32, theme: Theme) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidViewport(format!(
                "目标尺寸不能为零：{width}×{height}"
            )));
        }
        Viewport::new(width as f32, height as f32, dpr)?;

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|error| RenderError::NoAdapter(error.to_string()))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("pinfall_render.headless"),
            ..Default::default()
        }))
        .map_err(|error| RenderError::Device(error.to_string()))?;

        let renderer = MapRenderer::with_theme(&device, &queue, SNAPSHOT_FORMAT, theme)?;
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pinfall_render.headless_target"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SNAPSHOT_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(Self {
            _instance: instance,
            adapter,
            device,
            queue,
            renderer,
            target,
            target_view,
            width,
            height,
            dpr,
        })
    }

    /// 当前 headless 设备使用的适配器信息。
    pub fn adapter_info(&self) -> wgpu::AdapterInfo {
        self.adapter.get_info()
    }

    /// 相机应使用的视口（物理像素）。
    pub fn viewport(&self) -> Viewport {
        Viewport::new(self.width as f32, self.height as f32, self.dpr).expect("创建时已校验")
    }

    /// 默认相机。
    pub fn camera(&self) -> Camera {
        Camera::new(self.viewport())
    }

    /// 渲染一帧到内部目标（不等待 GPU 完成，快照时会同步）。
    pub fn render(
        &mut self,
        map: &DotMap,
        scene: Option<&HeatScene>,
        camera: &Camera,
        t_ms: f64,
    ) -> Result<()> {
        let viewport = camera.viewport();
        if (viewport.width_px.round() as u32) != self.width
            || (viewport.height_px.round() as u32) != self.height
        {
            return Err(RenderError::InvalidViewport(format!(
                "相机视口 {:.0}×{:.0} 与目标 {}×{} 不一致",
                viewport.width_px, viewport.height_px, self.width, self.height
            )));
        }
        self.renderer
            .render(&self.target_view, map, scene, camera, t_ms, None)
    }

    /// 渲染并回读为 [`Frame`]。
    pub fn snapshot(
        &mut self,
        map: &DotMap,
        scene: Option<&HeatScene>,
        camera: &Camera,
        t_ms: f64,
    ) -> Result<Frame> {
        self.render(map, scene, camera, t_ms)?;
        self.readback()
    }

    /// 等待 GPU 完成已提交的工作（性能测量与稳定快照使用）。
    pub fn wait_idle(&self) -> Result<()> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|error| RenderError::Readback(error.to_string()))?;
        Ok(())
    }

    /// 回读当前目标纹理。
    pub fn readback(&mut self) -> Result<Frame> {
        let bytes_per_pixel = 4u32;
        let unpadded = self.width * bytes_per_pixel;
        let padded = wgpu::util::align_to(unpadded, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pinfall_render.readback"),
            size: u64::from(padded) * u64::from(self.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pinfall_render.readback_encoder"),
            });
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = buffer.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|error| RenderError::Readback(error.to_string()))?;
        receiver
            .recv()
            .map_err(|error| RenderError::Readback(error.to_string()))?
            .map_err(|error| RenderError::Readback(error.to_string()))?;

        let data = slice
            .get_mapped_range()
            .map_err(|error| RenderError::Readback(error.to_string()))?;
        let mut rgba = Vec::with_capacity((self.width * self.height * 4) as usize);
        for row in data.chunks_exact(padded as usize) {
            rgba.extend_from_slice(&row[..unpadded as usize]);
        }
        drop(data);
        buffer.unmap();
        Ok(Frame {
            width: self.width,
            height: self.height,
            rgba,
        })
    }
}
