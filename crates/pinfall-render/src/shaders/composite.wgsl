// 光晕合成：把模糊后的强度纹理以加法混合叠回主目标。

struct Globals {
    viewport: vec4<f32>,
    camera: vec4<f32>,
    limits: vec4<f32>,
    base_color: vec4<f32>,
    glow_color: vec4<f32>,
    hot_limits: vec4<f32>, // 热点最小/最大点径（允许比基础点阵更大）
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var glow_texture: texture_2d<f32>;
@group(1) @binding(1) var glow_sampler: sampler;

struct FullscreenOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) index: u32) -> FullscreenOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let position = positions[index];
    var out: FullscreenOut;
    out.position = vec4<f32>(position, 0.0, 1.0);
    out.uv = vec2<f32>((position.x + 1.0) * 0.5, (1.0 - position.y) * 0.5);
    return out;
}

@fragment
fn fs_composite(input: FullscreenOut) -> @location(0) vec4<f32> {
    let intensity = textureSample(glow_texture, glow_sampler, input.uv).r;
    return vec4<f32>(globals.glow_color.rgb * intensity, 0.0);
}
