// 悬停描边：用强调色画一圈细环，属于叠加层的一部分。

struct Globals {
    viewport: vec4<f32>,
    camera: vec4<f32>,
    limits: vec4<f32>,
    base_color: vec4<f32>,
    glow_color: vec4<f32>,
    hot_limits: vec4<f32>, // 热点最小/最大点径（允许比基础点阵更大）
};

@group(0) @binding(0) var<uniform> globals: Globals;

struct RingIn {
    @location(0) center: vec2<f32>,
    @location(1) radius: f32,
    @location(2) color: vec4<f32>,
};

struct RingOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) radius: f32,
    @location(2) color: vec4<f32>,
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
fn vs_ring(@builtin(vertex_index) index: u32, ring: RingIn) -> RingOut {
    let padded = ring.radius + 2.0;
    let offset = corner(index) * padded;
    let pixel = ring.center + offset;
    var out: RingOut;
    out.position = vec4<f32>(
        pixel.x / globals.viewport.x * 2.0 - 1.0,
        1.0 - pixel.y / globals.viewport.y * 2.0,
        0.0,
        1.0,
    );
    out.local = offset;
    out.radius = ring.radius;
    out.color = ring.color;
    return out;
}

@fragment
fn fs_ring(input: RingOut) -> @location(0) vec4<f32> {
    let distance = abs(length(input.local) - input.radius);
    let coverage = 1.0 - smoothstep(0.5, 1.5, distance);
    if (coverage <= 0.0) {
        discard;
    }
    return vec4<f32>(input.color.rgb, input.color.a * coverage);
}
