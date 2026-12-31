struct Sample {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) extent: vec4f,
    @location(2) @interpolate(flat) style: vec4f,
    @location(3) @interpolate(flat) params: vec4f,
    @location(4) @interpolate(flat) first: vec4f,
    @location(5) @interpolate(flat) middle: vec4f,
    @location(6) @interpolate(flat) last: vec4f,
    @location(7) @interpolate(flat) shape: vec4f,
}

@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var filtered: sampler;
@group(1) @binding(0) var<uniform> redraw: vec4u;

@vertex fn vertex(@location(0) position: vec2f, @location(1) uv: vec2f,
    @location(2) extent: vec4f, @location(3) style: vec4f,
    @location(4) params: vec4f, @location(5) first: vec4f,
    @location(6) middle: vec4f, @location(7) last: vec4f, @location(8) shape: vec4f) -> Sample {
    return Sample(vec4f(position, 0.0, 1.0), uv, extent, style, params, first, middle, last, shape);
}

fn gradient(v: Sample, factor: f32) -> vec4f {
    let t = clamp(factor, 0.0, 1.0);
    let m = clamp(v.style.z, 0.0001, 0.9999);
    if t < m { return mix(v.first, v.middle, t / m); }
    return mix(v.middle, v.last, (t - m) / (1.0 - m));
}

fn linear_factor(v: Sample) -> f32 {
    let line = v.params.zw - v.params.xy;
    return dot(v.uv - v.params.xy, line) / max(dot(line, line), 0.000001);
}

fn radial_factor(v: Sample) -> f32 {
    return length((v.uv - v.params.xy) / max(abs(v.params.zw), vec2f(0.0001)));
}

fn gradient_ramp(v: Sample, factor: f32) -> vec4f {
    let width = f32(textureDimensions(image).x);
    let x = (clamp(factor, 0.0, 1.0) * (width - 1.0) + 0.5) / width;
    let color = textureSampleLevel(image, filtered, vec2f(x, 0.5), 0.0);
    let noise = fract(52.9829189 * fract(dot(floor(v.position.xy), vec2f(0.06711056, 0.00583715)))) - 0.5;
    let dithered = clamp(color.rgb + color.a * noise / 255.0, vec3f(0.0), vec3f(color.a));
    return vec4f(select(color.rgb, dithered, v.style.z != 0.0), color.a);
}

fn shape_distance(v: Sample) -> f32 {
    let half_size = v.extent.xy * 0.5;
    let radius = min(half_size.x, half_size.y);
    let p = (v.uv - 0.5) * v.extent.xy;
    switch u32(v.shape.x) {
        case 1u, 5u: {
            let exponent = select(2.0, v.shape.y, v.shape.x == 5.0);
            let axes = pow(abs(2.0 * v.uv - 1.0), vec2f(exponent));
            return (pow(axes.x + axes.y, 1.0 / exponent) - 1.0) * radius;
        }
        case 2u, 3u, 4u: {
            let thickness = min(v.shape.y, radius) * 0.5;
            let center_radius = radius - thickness;
            let circle = abs(length(p) - center_radius) - thickness;
            let tau = 6.28318530718;
            if v.shape.x == 2.0 || v.shape.w >= tau { return circle; }
            if v.shape.w <= 0.0 { return 1.0; }
            let relative = (atan2(p.y, p.x) - v.shape.z) / tau;
            let angle = fract(relative) * tau;
            let sweep = v.shape.w;
            let angular = select(min(angle - sweep, tau - angle), -min(angle, sweep - angle), angle <= sweep);
            let cut = max(circle, angular * center_radius);
            if v.shape.x == 3.0 { return cut; }
            let start = vec2f(cos(v.shape.z), sin(v.shape.z)) * center_radius;
            let end = vec2f(cos(v.shape.z + sweep), sin(v.shape.z + sweep)) * center_radius;
            return min(cut, min(length(p - start), length(p - end)) - thickness);
        }
        default: {
            let r = min(v.shape.y, radius);
            let q = abs(p) - half_size + r;
            return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
        }
    }
}

@fragment fn paint(v: Sample) -> @location(0) vec4f {
    var color = v.first;
    switch u32(v.style.y) {
        case 1u: {
            color = gradient(v, linear_factor(v));
        }
        case 2u: {
            color = gradient(v, radial_factor(v));
        }
        case 6u: { color = gradient_ramp(v, linear_factor(v)); }
        case 7u: { color = gradient_ramp(v, radial_factor(v)); }
        case 3u: {
            color = textureSampleLevel(image, filtered, v.uv, 0.0);
        }
        case 4u: {
            let uv = v.position.xy / v.extent.zw;
            let delta = max(0.0, v.style.w) / v.extent.zw;
            var blurred = textureSampleLevel(image, filtered, uv, 0.0) * 4.0;
            for (var y = -1; y <= 1; y += 1) {
                for (var x = -1; x <= 1; x += 1) {
                    if x != 0 || y != 0 {
                        blurred += textureSampleLevel(image, filtered, uv + vec2f(f32(x), f32(y)) * delta, 0.0);
                    }
                }
            }
            color = blurred * ((1.0 - v.first.a) / 12.0) + v.first;
        }
        default: {}
    }
    if v.extent.x == 0.0 { return color; }
    if v.shape.x == 0.0 && v.shape.y == 0.0 && v.style.y != 5.0 { return color; }
    let d = shape_distance(v);
    let coverage = 1.0 - smoothstep(-0.65, 0.65, d);
    if v.style.y == 5.0 {
        return color * (coverage - (1.0 - smoothstep(-0.65, 0.65, d + v.style.w)));
    }
    return color * coverage;
}

@vertex fn fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
}

fn associated_srgb(position: vec4f) -> vec4f {
    var c = textureLoad(image, vec2i(position.xy), 0);
    let p = vec2u(position.xy);
    if all(p >= redraw.xy) && all(p < redraw.xy + redraw.zw) {
        let a = p - redraw.xy;
        let b = redraw.zw - vec2u(1u) - a;
        if min(min(a.x, a.y), min(b.x, b.y)) < 2u {
            let ink = vec4f(0.12, 0.7, 0.66, 0.8);
            c = ink + c * (1.0 - ink.a);
        }
    }
    let a = clamp(c.a, 0.0, 1.0);
    return vec4f(clamp(c.rgb, vec3f(0.0), vec3f(a)), a);
}

@fragment fn resolve_unorm(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return associated_srgb(position);
}

@fragment fn resolve_srgb(@builtin(position) position: vec4f) -> @location(0) vec4f {
    // 硬件随后编码 sRGB，输出字节仍是合成器约定的预乘值。
    let c = associated_srgb(position);
    let linear = select(c.rgb / 12.92, pow((c.rgb + 0.055) / 1.055, vec3f(2.4)), c.rgb > vec3f(0.04045));
    return vec4f(linear, c.a);
}
