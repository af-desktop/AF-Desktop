// 可变换字形精灵：支持亚像素平移、缩放、旋转、清晰图集与模糊图集数组采样，输出预乘 sRGB。

struct Screen {
    // xy = 目标物理尺寸 (px), z = 1.0 表示启用感知覆盖率微调, w = 保留
    size: vec4<f32>,
}

@group(0) @binding(0) var<uniform> screen: Screen;
@group(0) @binding(1) var sharp_atlas: texture_2d<f32>;
@group(0) @binding(2) var atlas_sampler: sampler;
@group(0) @binding(3) var blurred_atlas: texture_2d_array<f32>;

struct SpriteIn {
    // 局部边界 (x, y, w, h)（物理像素）
    @location(0) rect: vec4<f32>,
    // 2x2 线性变换矩阵列 (ax, ay, cx, cy)
    @location(1) axes: vec4<f32>,
    // xy = 锚点 (px), z = >0.5 走模糊图集, w = 模糊图集层索引
    @location(2) anchor_blur: vec4<f32>,
    // 直通 sRGB 颜色 (r, g, b, a)
    @location(3) color: vec4<f32>,
    // UV 矩形 (u0, v0, u1, v1)
    @location(4) uv: vec4<f32>,
    // 水平扫字参数 (progress, feather, world_edge_right_px, world_band_width_px)
    @location(5) sweep: vec4<f32>,
}

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) blur: vec2<f32>,
    @location(3) @interpolate(flat) uv_bounds: vec4<f32>,
    @location(4) local_x: f32,
    @location(5) @interpolate(flat) sweep: vec4<f32>,
}

@vertex
fn vs(@builtin(vertex_index) index: u32, sprite: SpriteIn) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
    );
    let corner = corners[index];
    let local = sprite.rect.xy + corner * sprite.rect.zw;
    let p = sprite.anchor_blur.xy + sprite.axes.xy * local.x + sprite.axes.zw * local.y;

    var out: VsOut;
    out.pos = vec4<f32>(
        p.x / screen.size.x * 2.0 - 1.0,
        1.0 - p.y / screen.size.y * 2.0,
        0.0,
        1.0,
    );
    out.uv = mix(sprite.uv.xy, sprite.uv.zw, corner);
    out.color = sprite.color;
    out.blur = sprite.anchor_blur.zw;
    out.uv_bounds = sprite.uv;
    out.local_x = corner.x;
    out.sweep = sprite.sweep;
    return out;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    var coverage = 0.0;
    if in.blur.x > 0.5 {
        let dims = vec2<f32>(textureDimensions(blurred_atlas));
        let inset = vec2<f32>(0.5) / dims;
        let uv = clamp(in.uv, in.uv_bounds.xy + inset, in.uv_bounds.zw - inset);
        coverage = textureSampleLevel(blurred_atlas, atlas_sampler, uv, i32(in.blur.y), 0.0).r;
    } else {
        let dims = vec2<f32>(textureDimensions(sharp_atlas));
        let inset = vec2<f32>(0.5) / dims;
        let uv = clamp(in.uv, in.uv_bounds.xy + inset, in.uv_bounds.zw - inset);
        coverage = textureSampleLevel(sharp_atlas, atlas_sampler, uv, 0.0).r;
        if screen.size.z > 0.5 {
            let luminance = dot(in.color.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            coverage = pow(coverage, mix(1.18, 0.88, smoothstep(0.1, 0.9, luminance)));
        }
    }
    var sweep_mask = 1.0;
    if in.sweep.w > 0.001 {
        let edge_r = in.sweep.z;
        let band = in.sweep.w;
        sweep_mask = 1.0 - smoothstep(edge_r - band, edge_r, in.pos.x);
    } else if in.sweep.x < 0.999 || in.sweep.y > 0.001 {
        let p = clamp(in.sweep.x, 0.0, 1.0);
        let f = clamp(in.sweep.y, 0.0, 1.0);
        if f <= 0.001 {
            sweep_mask = 1.0 - smoothstep(p - 0.04, p + 0.04, in.local_x);
        } else {
            let edge = p * (1.0 + f);
            sweep_mask = 1.0 - smoothstep(edge - f, edge, in.local_x);
        }
        if p <= 0.001 {
            sweep_mask = 0.0;
        } else if p >= 0.999 && f <= 0.001 {
            sweep_mask = 1.0;
        }
    }
    let alpha = clamp(in.color.a * coverage * sweep_mask, 0.0, 1.0);
    return vec4<f32>(in.color.rgb * alpha, alpha);
}
