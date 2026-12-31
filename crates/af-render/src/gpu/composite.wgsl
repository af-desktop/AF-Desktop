struct Composite {
    opacity: f32,
    blend: u32,
    masked: u32,
    backdrop: u32,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var lower: texture_2d<f32>;
@group(0) @binding(2) var mask: texture_2d<f32>;
@group(0) @binding(3) var<uniform> settings: Composite;
@group(0) @binding(4) var backdrop: texture_2d<f32>;

@vertex fn fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
}

@fragment fn composite(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let pixel = vec2i(position.xy);
    var dst = textureLoad(lower, pixel, 0);
    let color = textureLoad(source, pixel, 0);
    var coverage = settings.opacity;
    if settings.masked != 0u {
        coverage *= textureLoad(mask, pixel, 0).a;
    }
    if settings.backdrop != 0u {
        dst = mix(dst, textureLoad(backdrop, pixel, 0), coverage);
    }
    let src = color * coverage;
    if settings.blend == 0u { return src + dst * (1.0 - src.a); }
    if settings.blend == 1u { return mix(dst, color, coverage); }
    if settings.blend == 2u { return min(src + dst, vec4f(1.0)); }
    if settings.blend == 3u { return vec4f(max(vec3f(0.0), dst.rgb - src.rgb), dst.a); }
    let dst_straight = dst.rgb / max(dst.a, 1e-7);
    if settings.blend >= 5u {
        var alpha = dst.a * src.a;
        switch settings.blend {
            case 5u: { alpha = src.a + dst.a * (1.0 - src.a); }
            case 6u: { alpha = max(0.0, dst.a - src.a); }
            default: {}
        }
        return vec4f(min(dst_straight, vec3f(1.0)) * alpha, alpha);
    }
    let alpha = src.a + dst.a * (1.0 - src.a);
    let rgb = src.rgb * (1.0 - dst.a) + dst.rgb * (1.0 - src.a) + src.rgb * dst.rgb;
    return vec4f(clamp(rgb, vec3f(0.0), vec3f(alpha)), alpha);
}
