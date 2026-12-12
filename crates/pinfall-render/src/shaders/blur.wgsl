// 分离高斯模糊：一次水平、一次垂直，9 抽头足够覆盖主题光晕半径。

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;

struct BlurParams {
    // xy = 单方向纹素步长，z = sigma（像素），w 未使用
    direction: vec4<f32>,
};

@group(1) @binding(0) var<uniform> params: BlurParams;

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
fn fs_blur(input: FullscreenOut) -> @location(0) vec4<f32> {
    let sigma = max(params.direction.z, 0.001);
    let variance = 2.0 * sigma * sigma;
    var accumulated = vec4<f32>(0.0);
    var total = 0.0;
    for (var tap = -6; tap <= 6; tap = tap + 1) {
        let offset = f32(tap);
        let weight = exp(-offset * offset / variance);
        accumulated = accumulated
            + textureSample(source, source_sampler, input.uv + params.direction.xy * offset) * weight;
        total = total + weight;
    }
    return accumulated / total;
}
