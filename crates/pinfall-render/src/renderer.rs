//! wgpu 渲染器：基础点阵 → 分离高斯光晕（加法）→ 叠加层。
//!
//! 渲染器不创建窗口、不持有输入状态，只把 `DotMap`、`HeatScene`、`Camera`
//! 与时间轴映射为一次帧提交，便于嵌入 eframe 或 headless 测试。

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt as _;

use crate::anim::HeatScene;
use crate::asset::DotMap;
use crate::camera::Camera;
use crate::error::{RenderError, Result};
use crate::picking::Hover;
use crate::scene::{BaseKey, SceneFrame};
use crate::theme::Theme;

/// 热点实例字节数。
const HOT_STRIDE: u64 = 40;
/// 光晕强度纹理格式。
const GLOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    viewport: [f32; 4],
    camera: [f32; 4],
    limits: [f32; 4],
    base_color: [f32; 4],
    glow_color: [f32; 4],
    hot_limits: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct HotInstance {
    world: [f32; 2],
    color: [f32; 4],
    size_scale: f32,
    lift: f32,
    glow: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RingVertex {
    center: [f32; 2],
    radius: f32,
    _pad: f32,
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurParams {
    direction: [f32; 4],
}

const BASE_ATTRIBUTES: [wgpu::VertexAttribute; 1] = [wgpu::VertexAttribute {
    format: wgpu::VertexFormat::Float32x2,
    offset: 0,
    shader_location: 0,
}];

const HOT_ATTRIBUTES: [wgpu::VertexAttribute; 5] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 8,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32,
        offset: 24,
        shader_location: 2,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32,
        offset: 28,
        shader_location: 3,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32,
        offset: 32,
        shader_location: 4,
    },
];

const RING_ATTRIBUTES: [wgpu::VertexAttribute; 3] = [
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x2,
        offset: 0,
        shader_location: 0,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32,
        offset: 8,
        shader_location: 1,
    },
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset: 16,
        shader_location: 2,
    },
];

struct GlowTargets {
    size: (u32, u32),
    _texture_a: wgpu::Texture,
    view_a: wgpu::TextureView,
    _texture_b: wgpu::Texture,
    view_b: wgpu::TextureView,
    bind_a: wgpu::BindGroup,
    bind_b: wgpu::BindGroup,
}

/// 可嵌入 eframe 的地图渲染器。
pub struct MapRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    theme: Theme,

    globals_buffer: wgpu::Buffer,
    globals_bind_group: wgpu::BindGroup,
    texture_layout: wgpu::BindGroupLayout,

    base_pipeline: wgpu::RenderPipeline,
    hot_pipeline: wgpu::RenderPipeline,
    ring_pipeline: wgpu::RenderPipeline,
    glow_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    composite_pipeline: wgpu::RenderPipeline,

    base_buffer: wgpu::Buffer,
    base_count: u32,
    base_signature: Option<u64>,
    base_key: Option<BaseKey>,
    ring_active: bool,

    hot_buffer: wgpu::Buffer,
    hot_capacity: usize,
    hot_count: u32,

    ring_buffer: wgpu::Buffer,

    blur_h_buffer: wgpu::Buffer,
    blur_v_buffer: wgpu::Buffer,
    blur_bind_h: wgpu::BindGroup,
    blur_bind_v: wgpu::BindGroup,

    sampler: wgpu::Sampler,
    glow: Option<GlowTargets>,
}

impl MapRenderer {
    /// 使用内嵌主题创建渲染器。
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
    ) -> Result<Self> {
        Self::with_theme(device, queue, format, Theme::embedded()?)
    }

    /// 使用指定主题创建渲染器。
    pub fn with_theme(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        theme: Theme,
    ) -> Result<Self> {
        ensure_srgb(format)?;

        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pinfall_render.globals_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(core::mem::size_of::<Globals>() as u64),
                    ty: wgpu::BufferBindingType::Uniform,
                },
                count: None,
            }],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pinfall_render.texture_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pinfall_render.blur_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(
                        core::mem::size_of::<BlurParams>() as u64
                    ),
                    ty: wgpu::BufferBindingType::Uniform,
                },
                count: None,
            }],
        });

        let globals_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pinfall_render.globals"),
            contents: bytemuck::bytes_of(&Globals::zeroed()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let globals_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pinfall_render.globals_bind"),
            layout: &globals_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals_buffer.as_entire_binding(),
            }],
        });

        let dot_module = device.create_shader_module(wgpu::include_wgsl!("shaders/dot.wgsl"));
        let glow_module = device.create_shader_module(wgpu::include_wgsl!("shaders/glow.wgsl"));
        let blur_module = device.create_shader_module(wgpu::include_wgsl!("shaders/blur.wgsl"));
        let composite_module =
            device.create_shader_module(wgpu::include_wgsl!("shaders/composite.wgsl"));
        let ring_module = device.create_shader_module(wgpu::include_wgsl!("shaders/ring.wgsl"));

        let globals_only_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pinfall_render.globals_only"),
            bind_group_layouts: &[Some(&globals_layout)],
            immediate_size: 0,
        });
        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pinfall_render.blur_pipeline"),
            bind_group_layouts: &[Some(&texture_layout), Some(&blur_layout)],
            immediate_size: 0,
        });
        let composite_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("pinfall_render.composite_pipeline"),
                bind_group_layouts: &[Some(&globals_layout), Some(&texture_layout)],
                immediate_size: 0,
            });

        let base_buffer_layout = wgpu::VertexBufferLayout {
            array_stride: 8,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &BASE_ATTRIBUTES,
        };
        let base_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pinfall_render.base"),
            layout: Some(&globals_only_layout),
            vertex: wgpu::VertexState {
                module: &dot_module,
                entry_point: Some("vs_base"),
                compilation_options: Default::default(),
                buffers: &[Some(base_buffer_layout.clone())],
            },
            fragment: Some(wgpu::FragmentState {
                module: &dot_module,
                entry_point: Some("fs_dot"),
                compilation_options: Default::default(),
                targets: &[Some(alpha_target(format))],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let hot_buffer_layout = wgpu::VertexBufferLayout {
            array_stride: HOT_STRIDE,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &HOT_ATTRIBUTES,
        };
        let hot_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pinfall_render.hot"),
            layout: Some(&globals_only_layout),
            vertex: wgpu::VertexState {
                module: &dot_module,
                entry_point: Some("vs_hot"),
                compilation_options: Default::default(),
                buffers: &[Some(hot_buffer_layout.clone())],
            },
            fragment: Some(wgpu::FragmentState {
                module: &dot_module,
                entry_point: Some("fs_dot"),
                compilation_options: Default::default(),
                targets: &[Some(alpha_target(format))],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let ring_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pinfall_render.ring"),
            layout: Some(&globals_only_layout),
            vertex: wgpu::VertexState {
                module: &ring_module,
                entry_point: Some("vs_ring"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 32,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &RING_ATTRIBUTES,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &ring_module,
                entry_point: Some("fs_ring"),
                compilation_options: Default::default(),
                targets: &[Some(alpha_target(format))],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let glow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pinfall_render.glow"),
            layout: Some(&globals_only_layout),
            vertex: wgpu::VertexState {
                module: &glow_module,
                entry_point: Some("vs_glow"),
                compilation_options: Default::default(),
                buffers: &[Some(hot_buffer_layout)],
            },
            fragment: Some(wgpu::FragmentState {
                module: &glow_module,
                entry_point: Some("fs_glow"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: GLOW_FORMAT,
                    blend: Some(wgpu::BlendState::ADDITIVE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let blur_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pinfall_render.blur"),
            layout: Some(&blur_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blur_module,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &blur_module,
                entry_point: Some("fs_blur"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: GLOW_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let composite_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pinfall_render.composite"),
            layout: Some(&composite_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &composite_module,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &composite_module,
                entry_point: Some("fs_composite"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::Zero,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let base_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pinfall_render.base_buffer"),
            size: 8,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let hot_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pinfall_render.hot_buffer"),
            size: HOT_STRIDE * 64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ring_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pinfall_render.ring_buffer"),
            size: core::mem::size_of::<RingVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blur_h_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pinfall_render.blur_h"),
            contents: bytemuck::bytes_of(&BlurParams {
                direction: [0.0; 4],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let blur_v_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pinfall_render.blur_v"),
            contents: bytemuck::bytes_of(&BlurParams {
                direction: [0.0; 4],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let blur_bind_h = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pinfall_render.blur_h_bind"),
            layout: &blur_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: blur_h_buffer.as_entire_binding(),
            }],
        });
        let blur_bind_v = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pinfall_render.blur_v_bind"),
            layout: &blur_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: blur_v_buffer.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pinfall_render.glow_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            theme,
            texture_layout,
            base_pipeline,
            hot_pipeline,
            ring_pipeline,
            glow_pipeline,
            blur_pipeline,
            composite_pipeline,
            globals_buffer,
            globals_bind_group,
            base_buffer,
            base_count: 0,
            base_signature: None,
            base_key: None,
            ring_active: false,
            hot_buffer,
            hot_capacity: 64,
            hot_count: 0,
            ring_buffer,
            blur_h_buffer,
            blur_v_buffer,
            blur_bind_h,
            blur_bind_v,
            sampler,
            glow: None,
        })
    }

    /// 当前主题。
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// 渲染一帧到目标视图。
    ///
    /// `t_ms` 是动效时间轴上的绝对时刻；同一组输入会得到同一帧。
    pub fn render(
        &mut self,
        target: &wgpu::TextureView,
        map: &DotMap,
        scene: Option<&HeatScene>,
        camera: &Camera,
        t_ms: f64,
        hover: Option<Hover>,
    ) -> Result<()> {
        if let Some(scene) = scene
            && scene.map_signature() != map.signature()
        {
            return Err(RenderError::SceneMapMismatch {
                scene_deg_milli: scene.cell_deg_milli(),
                map_deg_milli: map.cell_deg_milli(),
            });
        }
        let active = scene.filter(|scene| !scene.is_empty());
        self.ensure_base(map)?;

        self.write_globals(camera, t_ms);

        let instances = active
            .map(|scene| self.build_hot_instances(map, scene, t_ms))
            .unwrap_or_default();
        self.ensure_hot_capacity(instances.len());
        if !instances.is_empty() {
            self.queue
                .write_buffer(&self.hot_buffer, 0, bytemuck::cast_slice(&instances));
        }
        self.hot_count = u32::try_from(instances.len())
            .map_err(|_| RenderError::HeatField("热点实例数量超过 u32".to_owned()))?;

        self.ring_active = hover.is_some();
        if let Some(hover) = hover {
            let ring = RingVertex {
                center: hover.screen_px,
                radius: hover.radius_px,
                _pad: 0.0,
                color: self.theme.palette.accent.to_linear(),
            };
            self.queue
                .write_buffer(&self.ring_buffer, 0, bytemuck::bytes_of(&ring));
        }

        if self.hot_count > 0 {
            let viewport = camera.viewport();
            self.ensure_glow(
                viewport.dpr,
                viewport.width_px.ceil().max(1.0) as u32,
                viewport.height_px.ceil().max(1.0) as u32,
            )?;
        }

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pinfall_render.encoder"),
            });
        self.paint(target, &mut encoder);
        self.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    /// 把纯场景帧装进 GPU 资源：基础层、热点实例、悬停环与光晕目标。
    ///
    /// 不创建命令缓冲、不提交，便于调用方把绘制并入自己的编码器。
    /// 光晕目标取相机视口尺寸；离屏目标尺寸不同时请用
    /// [`Self::render_to_texture`]，它按目标纹理尺寸分配光晕。
    pub fn prepare(&mut self, frame: &SceneFrame, camera: &Camera) -> Result<()> {
        let viewport = camera.viewport();
        let size = (
            viewport.width_px.ceil().max(1.0) as u32,
            viewport.height_px.ceil().max(1.0) as u32,
        );
        self.prepare_with_glow(frame, camera, size)
    }

    fn prepare_with_glow(
        &mut self,
        frame: &SceneFrame,
        camera: &Camera,
        glow_px: (u32, u32),
    ) -> Result<()> {
        self.ensure_frame_base(frame)?;
        self.write_globals(camera, 0.0);

        let instances = self.frame_hot_instances(frame);
        self.ensure_hot_capacity(instances.len());
        if !instances.is_empty() {
            self.queue
                .write_buffer(&self.hot_buffer, 0, bytemuck::cast_slice(&instances));
        }
        self.hot_count = u32::try_from(instances.len())
            .map_err(|_| RenderError::HeatField("热点实例数量超过 u32".to_owned()))?;

        self.ring_active = frame.ring.is_some();
        if let Some(ring) = frame.ring {
            let vertex = RingVertex {
                center: ring.center_px,
                radius: ring.radius_px,
                _pad: 0.0,
                color: ring.color.to_linear(),
            };
            self.queue
                .write_buffer(&self.ring_buffer, 0, bytemuck::bytes_of(&vertex));
        }

        if self.hot_count > 0 {
            self.ensure_glow(camera.viewport().dpr, glow_px.0, glow_px.1)?;
        }
        Ok(())
    }

    /// 把已准备好的状态画进给定编码器（不提交）。
    pub fn paint(&mut self, target: &wgpu::TextureView, encoder: &mut wgpu::CommandEncoder) {
        let clear = {
            let canvas = self.theme.palette.canvas.to_linear();
            wgpu::Color {
                r: f64::from(canvas[0]),
                g: f64::from(canvas[1]),
                b: f64::from(canvas[2]),
                a: 1.0,
            }
        };

        {
            let mut pass = begin_pass(
                encoder,
                "pinfall_render.base_pass",
                target,
                wgpu::LoadOp::Clear(clear),
            );
            pass.set_pipeline(&self.base_pipeline);
            pass.set_bind_group(0, &self.globals_bind_group, &[]);
            pass.set_vertex_buffer(0, self.base_buffer.slice(..));
            pass.draw(0..6, 0..self.base_count);
        }

        if self.hot_count > 0 {
            let glow = self.glow.as_ref().expect("光晕目标已创建");
            {
                let mut pass = begin_pass(
                    encoder,
                    "pinfall_render.glow_intensity",
                    &glow.view_a,
                    wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                );
                pass.set_pipeline(&self.glow_pipeline);
                pass.set_bind_group(0, &self.globals_bind_group, &[]);
                pass.set_vertex_buffer(0, self.hot_buffer.slice(..));
                pass.draw(0..6, 0..self.hot_count);
            }
            {
                let mut pass = begin_pass(
                    encoder,
                    "pinfall_render.blur_h",
                    &glow.view_b,
                    wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                );
                pass.set_pipeline(&self.blur_pipeline);
                pass.set_bind_group(0, &glow.bind_a, &[]);
                pass.set_bind_group(1, &self.blur_bind_h, &[]);
                pass.draw(0..3, 0..1);
            }
            {
                let mut pass = begin_pass(
                    encoder,
                    "pinfall_render.blur_v",
                    &glow.view_a,
                    wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                );
                pass.set_pipeline(&self.blur_pipeline);
                pass.set_bind_group(0, &glow.bind_b, &[]);
                pass.set_bind_group(1, &self.blur_bind_v, &[]);
                pass.draw(0..3, 0..1);
            }
            {
                let mut pass = begin_pass(
                    encoder,
                    "pinfall_render.composite",
                    target,
                    wgpu::LoadOp::Load,
                );
                pass.set_pipeline(&self.composite_pipeline);
                pass.set_bind_group(0, &self.globals_bind_group, &[]);
                pass.set_bind_group(1, &glow.bind_a, &[]);
                pass.draw(0..3, 0..1);
            }
        }

        if self.hot_count > 0 || self.ring_active {
            let mut pass = begin_pass(
                encoder,
                "pinfall_render.overlay",
                target,
                wgpu::LoadOp::Load,
            );
            if self.hot_count > 0 {
                pass.set_pipeline(&self.hot_pipeline);
                pass.set_bind_group(0, &self.globals_bind_group, &[]);
                pass.set_vertex_buffer(0, self.hot_buffer.slice(..));
                pass.draw(0..6, 0..self.hot_count);
            }
            if self.ring_active {
                pass.set_pipeline(&self.ring_pipeline);
                pass.set_bind_group(0, &self.globals_bind_group, &[]);
                pass.set_vertex_buffer(0, self.ring_buffer.slice(..));
                pass.draw(0..6, 0..1);
            }
        }
    }

    /// 新路径：把纯场景帧渲染到调用方提供的纹理视图，命令写入调用方的编码器。
    ///
    /// `target_px` 是目标纹理的物理像素尺寸；光晕中间目标按它分配，而不是按相机
    /// 视口，离屏纹理与视口尺寸不一致时也不会错位。调用方负责提交编码器。
    pub fn render_to_texture(
        &mut self,
        frame: &SceneFrame,
        camera: &Camera,
        target_px: [u32; 2],
        target: &wgpu::TextureView,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<()> {
        self.prepare_with_glow(frame, camera, (target_px[0].max(1), target_px[1].max(1)))?;
        self.paint(target, encoder);
        Ok(())
    }

    /// 写入相机/主题派生的 uniform。
    fn write_globals(&self, camera: &Camera, t_ms: f64) {
        let viewport = camera.viewport();
        let dot_diameter = (self.theme.map.dot_size_px * camera.zoom()).clamp(
            self.theme.map.min_dot_size_px,
            self.theme.map.max_dot_size_px,
        ) * viewport.dpr;
        let diameter_px = dot_diameter.round().max(1.0);
        let center = camera.center_world();
        let globals = Globals {
            viewport: [
                viewport.width_px,
                viewport.height_px,
                viewport.dpr,
                camera.scale_px_per_deg(),
            ],
            camera: [
                center[0],
                center[1],
                diameter_px,
                self.theme.map.glow_radius_px * viewport.dpr,
            ],
            limits: [
                self.theme.map.min_dot_size_px * viewport.dpr,
                self.theme.map.max_dot_size_px * viewport.dpr,
                self.theme.map.glow_intensity,
                t_ms as f32,
            ],
            base_color: self.theme.palette.dot_idle.to_linear(),
            glow_color: self.theme.palette.glow.to_linear(),
            hot_limits: [
                self.theme.map.min_dot_size_px * viewport.dpr,
                self.theme.map.max_dot_size_px * self.theme.hotspot_size_scale(1.0) * viewport.dpr,
                0.0,
                0.0,
            ],
        };
        self.queue
            .write_buffer(&self.globals_buffer, 0, bytemuck::bytes_of(&globals));
    }

    /// 纯场景实例 → GPU 实例：这里只做颜色选择，几何与强度已在场景层定好。
    fn frame_hot_instances(&self, frame: &SceneFrame) -> Vec<HotInstance> {
        let mut instances = Vec::with_capacity(frame.spots.len());
        for spot in &frame.spots {
            let srgb = if spot.trail {
                self.theme.palette.migration_trail
            } else {
                self.theme.hotspot_color(spot.heat)
            };
            let mut color = srgb.to_linear();
            color[3] = if spot.trail {
                spot.alpha
            } else {
                self.theme.hotspot_alpha(spot.heat) * spot.alpha
            };
            instances.push(HotInstance {
                world: spot.world,
                color,
                size_scale: spot.size_scale,
                lift: spot.lift_px,
                glow: spot.glow,
                _pad: 0.0,
            });
        }
        instances
    }

    fn build_hot_instances(&self, map: &DotMap, scene: &HeatScene, t_ms: f64) -> Vec<HotInstance> {
        let mut instances = Vec::with_capacity(scene.hotspots().len());
        for sample in scene.sample(t_ms) {
            // 场景签名与地图一致时，点索引必然有效（构建阶段已校验）。
            let entry = &map.dots()[sample.dot as usize];
            let srgb = if sample.trail {
                self.theme.palette.migration_trail
            } else {
                self.theme.hotspot_color(sample.heat)
            };
            let mut color = srgb.to_linear();
            color[3] = if sample.trail {
                sample.alpha
            } else {
                self.theme.hotspot_alpha(sample.heat) * sample.alpha
            };
            let size_scale = if sample.trail {
                sample.scale
            } else {
                sample.scale * self.theme.hotspot_size_scale(sample.heat)
            };
            let glow = if sample.trail {
                0.0
            } else {
                self.theme.hotspot_glow(sample.heat) * sample.alpha
            };
            instances.push(HotInstance {
                world: entry.center,
                color,
                size_scale,
                lift: sample.lift_px,
                glow,
                _pad: 0.0,
            });
        }
        instances
    }

    fn ensure_base(&mut self, map: &DotMap) -> Result<()> {
        if self.base_signature == Some(map.signature()) {
            return Ok(());
        }
        let mut positions: Vec<[f32; 2]> = Vec::with_capacity(map.dots().len());
        for dot in map.dots() {
            positions.push(dot.center);
        }
        self.base_count = u32::try_from(positions.len())
            .map_err(|_| RenderError::GridAsset("陆地点数量超过 u32".to_owned()))?;
        if positions.is_empty() {
            self.base_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pinfall_render.base_buffer_empty"),
                size: 8,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        } else {
            self.base_buffer = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("pinfall_render.base_buffer"),
                    contents: bytemuck::cast_slice(&positions),
                    usage: wgpu::BufferUsages::VERTEX,
                });
        }
        self.base_signature = Some(map.signature());
        self.base_key = None;
        Ok(())
    }

    /// 新路径基础层：只随 (地图签名, 档位, 步长) 变化，避免每帧重传顶点。
    fn ensure_frame_base(&mut self, frame: &SceneFrame) -> Result<()> {
        let key = frame.base.key();
        if self.base_key == Some(key) {
            return Ok(());
        }
        let points = frame.base.points();
        self.base_count = u32::try_from(points.len())
            .map_err(|_| RenderError::GridAsset("陆地点数量超过 u32".to_owned()))?;
        if points.is_empty() {
            self.base_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pinfall_render.base_buffer_empty"),
                size: 8,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        } else {
            self.base_buffer = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("pinfall_render.base_buffer_frame"),
                    contents: bytemuck::cast_slice(points),
                    usage: wgpu::BufferUsages::VERTEX,
                });
        }
        self.base_key = Some(key);
        self.base_signature = None;
        Ok(())
    }

    fn ensure_hot_capacity(&mut self, needed: usize) {
        if needed <= self.hot_capacity {
            return;
        }
        let capacity = needed.next_power_of_two().max(64);
        self.hot_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pinfall_render.hot_buffer"),
            size: HOT_STRIDE * capacity as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.hot_capacity = capacity;
    }

    /// 光晕中间目标按**目标纹理**尺寸分配；`dpr` 只用于模糊核换算。
    fn ensure_glow(&mut self, dpr: f32, width: u32, height: u32) -> Result<()> {
        let width = width.max(1);
        let height = height.max(1);
        if self
            .glow
            .as_ref()
            .is_some_and(|glow| glow.size == (width, height))
        {
            return Ok(());
        }
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let make_texture = |label: &str| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: GLOW_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let texture_a = make_texture("pinfall_render.glow_a");
        let texture_b = make_texture("pinfall_render.glow_b");
        let view_a = texture_a.create_view(&wgpu::TextureViewDescriptor::default());
        let view_b = texture_b.create_view(&wgpu::TextureViewDescriptor::default());
        let make_bind = |view: &wgpu::TextureView| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pinfall_render.glow_bind"),
                layout: &self.texture_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            })
        };
        let bind_a = make_bind(&view_a);
        let bind_b = make_bind(&view_b);

        let sigma = self.theme.map.glow_radius_px * dpr * 0.35;
        let horizontal = BlurParams {
            direction: [1.0 / width as f32, 0.0, sigma, 0.0],
        };
        let vertical = BlurParams {
            direction: [0.0, 1.0 / height as f32, sigma, 0.0],
        };
        self.queue
            .write_buffer(&self.blur_h_buffer, 0, bytemuck::bytes_of(&horizontal));
        self.queue
            .write_buffer(&self.blur_v_buffer, 0, bytemuck::bytes_of(&vertical));

        self.glow = Some(GlowTargets {
            size: (width, height),
            _texture_a: texture_a,
            view_a,
            _texture_b: texture_b,
            view_b,
            bind_a,
            bind_b,
        });
        Ok(())
    }
}

fn alpha_target(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState {
        format,
        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    }
}

fn begin_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    label: &str,
    view: &'a wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

fn ensure_srgb(format: wgpu::TextureFormat) -> Result<()> {
    match format {
        wgpu::TextureFormat::Rgba8UnormSrgb | wgpu::TextureFormat::Bgra8UnormSrgb => Ok(()),
        other => Err(RenderError::UnsupportedTargetFormat(other)),
    }
}
