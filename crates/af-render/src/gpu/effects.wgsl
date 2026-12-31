struct Params {
    style: vec4f,
    geometry: vec4f,
    tint: vec4f,
}

@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var auxiliary: texture_2d<f32>;
@group(0) @binding(2) var filtered: sampler;
@group(0) @binding(3) var<uniform> data: Params;

@vertex fn fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
}

@fragment fn apply_filter(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let pixel = vec2i(position.xy);
    let c = textureLoad(image, pixel, 0);
    switch u32(data.style.x) {
        case 0u: {
            let dimensions = vec2f(textureDimensions(image));
            let uv = position.xy / dimensions;
            let step = data.style.yz / (dimensions * 8.0);
            var total = vec4f(0.0);
            var weight = 0.0;
            for (var i = -8; i <= 8; i += 1) {
                let k = exp(-0.03875 * f32(i * i));
                total += textureSampleLevel(image, filtered, uv + step * f32(i), 0.0) * k;
                weight += k;
            }
            let blurred = total / weight;
            if data.style.w > 0.0 {
                if blurred.a <= 1e-6 {
                    return blurred;
                }
                let straight = blurred.rgb / max(blurred.a, 1e-6);
                let luma = dot(straight, vec3f(0.2126, 0.7152, 0.0722));
                let adjusted = clamp(mix(vec3f(luma), straight, data.style.w), vec3f(0.0), vec3f(1.0));
                return vec4f(adjusted * blurred.a, blurred.a);
            }
            return blurred;
        }
        case 1u: {
            let straight = c.rgb / max(c.a, 1e-7);
            let value = max(straight.r, max(straight.g, straight.b));
            let gain = clamp((value - data.style.w) / max(1.0 - data.style.w, 1e-7), 0.0, 1.0);
            return c * gain;
        }
        case 2u: {
            let glow = textureLoad(auxiliary, pixel, 0) * data.style.w;
            let alpha = c.a + min(glow.a, 1.0) * (1.0 - c.a);
            return vec4f(min(c.rgb + glow.rgb, vec3f(alpha)), alpha);
        }
        default: {
            let half_size = data.geometry.zw * 0.5;
            let r = clamp(data.style.w, 0.0, min(half_size.x, half_size.y));
            let p = abs(position.xy - data.geometry.xy - half_size) - half_size + r;
            let d = length(max(p, vec2f(0.0))) + min(max(p.x, p.y), 0.0) - r;
            let coverage = 1.0 - smoothstep(-0.65, 0.65, d);
            let lower = textureLoad(auxiliary, pixel, 0);
            return mix(lower, data.tint + c * (1.0 - data.tint.a), coverage);
        }
    }
}
