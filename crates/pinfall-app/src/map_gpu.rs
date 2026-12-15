//! 离屏地图纹理：app 自持 sRGB 纹理，`pinfall-render` 渲染后注册给 egui 采样。
//!
//! 不再走 egui 的自定义 paint callback：渲染与 UI 线程解耦，纹理只在面板尺寸变化时
//! 重建，`MapRenderer` 自己负责基础层与热点缓冲的复用。

use egui_wgpu::RenderState;
use pinfall_render::{Camera, MapRenderer, Result, SceneFrame, Theme};

/// 目标纹理格式；`MapRenderer` 只接受 sRGB 目标。
pub const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// 应用持有的地图纹理与渲染器。
pub struct MapSurface {
    state: RenderState,
    renderer: MapRenderer,
    target: Option<Target>,
}

struct Target {
    /// 纹理本身必须比视图活得久。
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    id: egui::TextureId,
    size: [u32; 2],
}

impl MapSurface {
    /// 在 eframe 的 wgpu 设备上创建渲染器（尚未分配纹理）。
    pub fn new(state: &RenderState, theme: Theme) -> Result<Self> {
        let renderer = MapRenderer::with_theme(&state.device, &state.queue, TARGET_FORMAT, theme)?;
        Ok(Self {
            state: state.clone(),
            renderer,
            target: None,
        })
    }

    /// 渲染一帧并返回可交给 egui 的纹理句柄。
    ///
    /// `size` 是目标纹理的物理像素尺寸；相机视口必须与之一致。
    pub fn render(
        &mut self,
        frame: &SceneFrame,
        camera: &Camera,
        size: [u32; 2],
    ) -> Result<egui::TextureId> {
        let size = [size[0].max(1), size[1].max(1)];
        self.ensure_target(size);
        let target = self.target.as_ref().expect("目标纹理已创建");

        let mut encoder =
            self.state
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("pinfall_app.map_encoder"),
                });
        self.renderer
            .render_to_texture(frame, camera, size, &target.view, &mut encoder)?;
        self.state.queue.submit(Some(encoder.finish()));
        Ok(target.id)
    }

    fn ensure_target(&mut self, size: [u32; 2]) {
        if self
            .target
            .as_ref()
            .is_some_and(|target| target.size == size)
        {
            return;
        }
        if let Some(old) = self.target.take() {
            self.state.renderer.write().free_texture(&old.id);
        }

        let texture = self.state.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pinfall_app.map_texture"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TARGET_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let id = self.state.renderer.write().register_native_texture(
            &self.state.device,
            &view,
            wgpu::FilterMode::Linear,
        );
        self.target = Some(Target {
            _texture: texture,
            view,
            id,
            size,
        });
    }
}
