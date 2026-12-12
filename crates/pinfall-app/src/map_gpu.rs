//! egui_wgpu 自定义回调：把一个窗口的点阵场景画进地图面板。
//!
//! 实例数据只包含圆心、半径、光晕与颜色；所有视觉参数来自主题令牌。回调每帧只在
//! 场景 revision 变化时上传实例缓冲，静止状态没有额外 GPU 工作。

use std::sync::Arc;

use egui::Rect;
use egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};
use wgpu::util::DeviceExt as _;

use crate::scene::Dot;

/// 实例步长（字节）：圆心 2 + 半径 + 光晕 + 颜色 4。
const INSTANCE_STRIDE: u64 = (2 + 1 + 1 + 4) * 4;

/// 回调持有的 GPU 资源。
pub struct MapGpu {
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    capacity: usize,
    count: u32,
    revision: u64,
    glow_intensity: f32,
}

impl MapGpu {
    /// 创建管线并写入 egui 的回调资源表。
    pub fn install(render_state: &egui_wgpu::RenderState, glow_intensity: f32) {
        let gpu = Self::new(
            &render_state.device,
            render_state.target_format,
            glow_intensity,
        );
        render_state.renderer.write().callback_resources.insert(gpu);
    }

    fn new(device: &wgpu::Device, format: wgpu::TextureFormat, glow_intensity: f32) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pinfall_map_shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });

        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pinfall_map_bind_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: core::num::NonZeroU64::new(16),
                },
                count: None,
            }],
        });

        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pinfall_map_uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pinfall_map_bind_group"),
            layout: &bind_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pinfall_map_pipeline_layout"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pinfall_map_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: INSTANCE_STRIDE,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x2,
                        1 => Float32,
                        2 => Float32,
                        3 => Float32x4
                    ],
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            multiview_mask: None,
            cache: None,
        });

        let initial = Dot {
            center: [0.0, 0.0],
            radius: 0.0,
            glow_radius: 0.0,
            color: [0.0; 4],
        };
        let instances = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("pinfall_map_instances"),
            contents: bytemuck::bytes_of(&initial),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });

        Self {
            pipeline,
            uniform,
            bind_group,
            instances,
            capacity: 1,
            count: 0,
            revision: u64::MAX,
            glow_intensity,
        }
    }
}

/// 每帧提交的地图回调。
pub struct MapCallback {
    /// 回调矩形（视口坐标，点）。
    pub rect_size: [f32; 2],
    /// 点阵实例。
    pub dots: Arc<Vec<Dot>>,
    /// 实例版本号；变化时才上传。
    pub revision: u64,
}

impl CallbackTrait for MapCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(gpu) = resources.get_mut::<MapGpu>() else {
            return Vec::new();
        };

        let uniform = [
            self.rect_size[0].max(1.0),
            self.rect_size[1].max(1.0),
            gpu.glow_intensity,
            0.0,
        ];
        queue.write_buffer(&gpu.uniform, 0, bytemuck::cast_slice(&uniform));

        if gpu.revision != self.revision {
            gpu.revision = self.revision;
            gpu.count = u32::try_from(self.dots.len()).unwrap_or(u32::MAX);
            if self.dots.len() > gpu.capacity {
                gpu.capacity = self.dots.len();
                gpu.instances = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("pinfall_map_instances"),
                    contents: bytemuck::cast_slice(self.dots.as_slice()),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                });
            } else if !self.dots.is_empty() {
                queue.write_buffer(
                    &gpu.instances,
                    0,
                    bytemuck::cast_slice(self.dots.as_slice()),
                );
            }
        }

        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::epaint::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(gpu) = resources.get::<MapGpu>() else {
            return;
        };
        if gpu.count == 0 {
            return;
        }
        render_pass.set_pipeline(&gpu.pipeline);
        render_pass.set_bind_group(0, &gpu.bind_group, &[]);
        render_pass.set_vertex_buffer(0, gpu.instances.slice(..));
        render_pass.draw(0..6, 0..gpu.count);
    }
}

/// 构造一个可加入 `Ui::painter()` 的地图回调。
pub fn paint_callback(rect: Rect, dots: Arc<Vec<Dot>>, revision: u64) -> egui::PaintCallback {
    egui_wgpu::Callback::new_paint_callback(
        rect,
        MapCallback {
            rect_size: [rect.width(), rect.height()],
            dots,
            revision,
        },
    )
}

const SHADER: &str = r"
struct Uniform {
    rect_size: vec2<f32>,
    glow_intensity: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> u: Uniform;

struct Instance {
    @location(0) center: vec2<f32>,
    @location(1) radius: f32,
    @location(2) glow_radius: f32,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) radius: f32,
    @location(2) glow_radius: f32,
    @location(3) color: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32, instance: Instance) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 1.0, -1.0),
        vec2<f32>( 1.0,  1.0),
    );
    let corner = corners[index];
    let extent = max(instance.radius, instance.glow_radius);
    let offset = corner * extent;
    let point = instance.center + offset;

    var out: VsOut;
    out.position = vec4<f32>(
        point.x / u.rect_size.x * 2.0 - 1.0,
        1.0 - point.y / u.rect_size.y * 2.0,
        0.0,
        1.0,
    );
    out.local = offset;
    out.radius = instance.radius;
    out.glow_radius = instance.glow_radius;
    out.color = instance.color;
    return out;
}

@fragment
fn fs_main(input: VsOut) -> @location(0) vec4<f32> {
    let distance = length(input.local);
    let feather = max(fwidth(distance) * 1.2, 0.75);
    let core = 1.0 - smoothstep(input.radius - feather, input.radius + feather, distance);
    var alpha = core;
    if (input.glow_radius > 0.0) {
        let glow = 1.0 - smoothstep(input.radius * 0.5, input.glow_radius, distance);
        alpha = clamp(core + glow * u.glow_intensity, 0.0, 1.0);
    }
    return vec4<f32>(input.color.rgb, input.color.a * alpha);
}
";
