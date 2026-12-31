// 字形覆盖率可分离高斯模糊（先水平写 scratch，再垂直写 blurred_atlas 对应层）。

@group(0) @binding(0) var<uniform> view: vec4<f32>;
@group(0) @binding(1) var source_tex: texture_2d<f32>;
@group(0) @binding(2) var source_sampler: sampler;
@group(0) @binding(3) var<storage, read> taps: array<vec2<f32>>;

struct Job {
    // 源图集中的矩形 (x, y, w, h)
    @location(0) source: vec4<f32>,
    // 水平 scratch 纹理中的矩形 (x, y, w, h)
    @location(1) scratch: vec4<f32>,
    // 目标模糊层中的矩形 (x, y, w, h)
    @location(2) destination: vec4<f32>,
    // x = tap 数量, y = padding (源像素), z = step (降采样步长), w = taps 起始下标
    @location(3) values: vec4<f32>,
}

struct Pixel {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) source: vec4<f32>,
    @location(1) @interpolate(flat) scratch: vec4<f32>,
    @location(2) @interpolate(flat) destination: vec4<f32>,
    @location(3) @interpolate(flat) values: vec4<f32>,
}

@vertex
fn vs(job: Job, @builtin(vertex_index) index: u32) -> Pixel {
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    );
    let corner = corners[index];
    let rect = select(job.scratch, job.destination, view.z > 0.5);
    let point = rect.xy + corner * rect.zw;
    return Pixel(
        vec4<f32>(point.x / view.x * 2.0 - 1.0, 1.0 - point.y / view.y * 2.0, 0.0, 1.0),
        job.source,
        job.scratch,
        job.destination,
        job.values,
    );
}

fn sample_coverage(point: vec2<f32>, bounds: vec4<f32>) -> f32 {
    if any(point < bounds.xy) || any(point >= bounds.xy + bounds.zw) {
        return 0.0;
    }
    let texel = clamp(point, bounds.xy + vec2<f32>(0.5), bounds.xy + bounds.zw - vec2<f32>(0.5));
    let dims = vec2<f32>(textureDimensions(source_tex));
    return textureSampleLevel(source_tex, source_sampler, texel / dims, 0.0).r;
}

@fragment
fn fs(input: Pixel) -> @location(0) vec4<f32> {
    let vertical = view.z > 0.5;
    let local = input.position.xy - select(input.scratch.xy, input.destination.xy, vertical);
    let step = input.values.z;
    let pad = input.values.y;
    let point = select(
        input.source.xy + vec2<f32>(local.x * step - pad, local.y),
        input.scratch.xy + vec2<f32>(local.x, local.y * step - pad),
        vertical,
    );
    let bounds = select(input.source, input.scratch, vertical);
    let axis = select(vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0), vertical);
    if (!vertical && (point.y < bounds.y || point.y >= bounds.y + bounds.w))
        || (vertical && (point.x < bounds.x || point.x >= bounds.x + bounds.z)) {
        return vec4<f32>(0.0);
    }
    let first = u32(input.values.w);
    let count = u32(input.values.x);
    var sum = sample_coverage(point, bounds) * taps[first].y;
    for (var i = 1u; i < count; i += 1u) {
        let tap = taps[first + i];
        sum += (sample_coverage(point + axis * tap.x, bounds)
            + sample_coverage(point - axis * tap.x, bounds)) * tap.y;
    }
    return vec4<f32>(sum, 0.0, 0.0, 1.0);
}
