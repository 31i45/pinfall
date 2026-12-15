// 圆点：基础点阵与热点叠加共用同一套顶点/片元逻辑。
// 所有尺寸与位置均为物理像素；中心点按设备像素对齐，避免缩放时摩尔纹。

struct Globals {
    viewport: vec4<f32>,   // 宽, 高, dpr, 每度像素
    camera: vec4<f32>,     // 中心世界 x, 中心世界 y, 点径, 光晕半径
    limits: vec4<f32>,     // 最小点径, 最大点径, 光晕强度, 时间毫秒
    base_color: vec4<f32>, // 无热度点位颜色（线性空间）
    glow_color: vec4<f32>, // 光晕叠加色（线性空间）
    hot_limits: vec4<f32>, // 热点最小/最大点径（允许比基础点阵更大）
};

@group(0) @binding(0) var<uniform> globals: Globals;

struct DotOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) half_size: f32,
    @location(2) color: vec4<f32>,
};

struct HotIn {
    @location(0) world: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) size_scale: f32,
    @location(3) lift: f32,
    @location(4) glow: f32,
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

fn dot_vertex(index: u32, world: vec2<f32>, color: vec4<f32>, size_scale: f32, lift: f32, max_diameter: f32) -> DotOut {
    var center = (world - globals.camera.xy) * globals.viewport.w + globals.viewport.xy * 0.5;
    center = round(center);
    center.y = center.y + lift * globals.viewport.z;
    let diameter = clamp(globals.camera.z * size_scale, globals.limits.x, max_diameter);
    let padded = diameter * 0.5 + 1.0;
    let offset = corner(index) * padded;
    let pixel = center + offset;
    var out: DotOut;
    out.position = vec4<f32>(
        pixel.x / globals.viewport.x * 2.0 - 1.0,
        1.0 - pixel.y / globals.viewport.y * 2.0,
        0.0,
        1.0,
    );
    out.local = offset;
    out.half_size = diameter * 0.5;
    out.color = color;
    return out;
}

@vertex
fn vs_base(@builtin(vertex_index) index: u32, @location(0) world: vec2<f32>) -> DotOut {
    return dot_vertex(index, world, globals.base_color, 1.0, 0.0, globals.limits.y);
}

@vertex
fn vs_hot(@builtin(vertex_index) index: u32, hot: HotIn) -> DotOut {
    return dot_vertex(index, hot.world, hot.color, hot.size_scale, hot.lift, globals.hot_limits.y);
}

@fragment
fn fs_dot(input: DotOut) -> @location(0) vec4<f32> {
    // 圆点：用屏幕空间导数做 1 px 羽化，任何缩放下都保持圆形而不是方块。
    let distance = length(input.local);
    let feather = max(fwidth(distance) * 1.2, 0.75);
    let coverage = 1.0 - smoothstep(input.half_size - feather, input.half_size + feather, distance);
    if (coverage <= 0.0) {
        discard;
    }
    return vec4<f32>(input.color.rgb, input.color.a * coverage);
}
