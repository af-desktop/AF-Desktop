struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex fn fullscreen(@builtin(vertex_index) i: u32) -> Vertex {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Vertex(vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0), uv);
}

fn to_srgb(rgb: vec3f) -> vec3f {
    let c = clamp(rgb, vec3f(0.0), vec3f(1.0));
    return select(c * 12.92, 1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c > vec3f(0.0031308));
}

@fragment fn wallpaper(v: Vertex) -> @location(0) vec4f {
    let uv = v.uv;
    let p = (uv - vec2f(0.61, 0.49)) * vec2f(1.7, 1.0);
    let wave = p.y + 0.13 * sin(p.x * 4.9) + 0.24 * p.x;
    let ribbon = exp(-abs(wave) * 23.0) * exp(-dot(p, p) * 2.3);
    let ribbon2 = exp(-abs(wave + 0.16) * 41.0) * exp(-dot(p, p) * 4.6);
    let aurora = exp(-dot(p - vec2f(0.21, -0.04), p - vec2f(0.21, -0.04)) * 7.0);
    let grid = smoothstep(0.468, 0.495, max(abs(fract(uv.x * 34.0) - 0.5), abs(fract(uv.y * 20.0) - 0.5)));
    var rgb = vec3f(0.006, 0.009, 0.027)
        + vec3f(0.018, 0.019, 0.10) * aurora
        + vec3f(0.044, 0.084, 0.29) * ribbon
        + vec3f(0.005, 0.21, 0.25) * ribbon2
        + vec3f(0.012, 0.016, 0.032) * grid * (0.20 + 0.80 * aurora);
    if uv.y > 0.876 {
        let edge = 1.0 - smoothstep(0.876, 0.880, uv.y);
        rgb = mix(vec3f(0.013, 0.019, 0.043), rgb, 0.32) + edge * vec3f(0.045, 0.057, 0.093);
    }
    return vec4f(to_srgb(rgb), 1.0);
}

@fragment fn record(v: Vertex) -> @location(0) vec4f {
    let uv = v.uv;
    let disc = length(uv - vec2f(0.51, 0.50));
    let waves = 0.5 + 0.5 * sin(uv.x * 17.0 - uv.y * 21.0 + 3.0 * sin(uv.x * 5.0));
    let cobalt = vec3f(0.041, 0.047, 0.23);
    var color = mix(cobalt, vec3f(0.05, 0.29, 0.54), waves * 0.85);
    let grooves = 0.5 + 0.5 * cos(disc * 185.0);
    let vinyl = mix(vec3f(0.010, 0.018, 0.045), cobalt, grooves * 0.34 + uv.x * 0.16);
    color = mix(color, vinyl, 1.0 - smoothstep(0.374, 0.386, disc));
    color = mix(color, vec3f(0.18, 0.92, 0.79), 1.0 - smoothstep(0.102, 0.113, disc));
    color = mix(color, vec3f(0.009, 0.013, 0.041), 1.0 - smoothstep(0.023, 0.031, disc));
    return vec4f(to_srgb(color), 1.0);
}
