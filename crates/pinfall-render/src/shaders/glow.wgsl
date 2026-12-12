// 热度光晕：把每个热点的径向强度写入独立纹理，随后做分离高斯模糊。

struct Globals {
    viewport: vec4<f32>,
    camera: vec4<f32>,
    limits: vec4<f32>,
    base_color: vec4<f32>,
    glow_color: vec4<f32>,
    hot_limits: vec4<f32>, // 热点最小/最大点径（允许比基础点阵更大）
};

@group(0) @binding(0) var<uniform> globals: Globals;

struct HotIn {
    @location(0) world: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) size_scale: f32,
    @location(3) lift: f32,
    @location(4) glow: f32,
};

struct GlowOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) radius: f32,
    @location(2) strength: f32,
};

fn corner(index: u32) -> vec2<f32> {
    var table = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(-1.0, 1.0),
        vec2<f32>(-1.0, 1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
    );
    return table[index];
}

@vertex
fn vs_glow(@builtin(vertex_index) index: u32, hot: HotIn) -> GlowOut {
    var center = (hot.world - globals.camera.xy) * globals.viewport.w + globals.viewport.xy * 0.5;
    center = round(center);
    center.y = center.y + hot.lift * globals.viewport.z;
    let radius = globals.camera.w * hot.size_scale + globals.camera.z * 0.5;
    let offset = corner(index) * (radius + 1.0);
    let pixel = center + offset;
    var out: GlowOut;
    out.position = vec4<f32>(
        pixel.x / globals.viewport.x * 2.0 - 1.0,
        1.0 - pixel.y / globals.viewport.y * 2.0,
        0.0,
        1.0,
    );
    out.local = offset;
    out.radius = radius;
    out.strength = hot.glow;
    return out;
}

@fragment
fn fs_glow(input: GlowOut) -> @location(0) vec4<f32> {
    let ratio = length(input.local) / max(input.radius, 0.001);
    let falloff = pow(max(1.0 - ratio, 0.0), 2.4) * input.strength;
    return vec4<f32>(falloff, falloff, falloff, falloff);
}
