struct AfEffect {
    size_px: vec2f,
    dpi: f32,
    time: f32,
    params: vec4f,
    layer_px: vec4f,
    extra: array<vec4f, 6>,
}

@group(0) @binding(0) var af_texture: texture_2d<f32>;
@group(0) @binding(1) var af_sampler: sampler;
@group(0) @binding(2) var<uniform> af: AfEffect;

@vertex fn fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0);
}

@fragment fn apply_effect(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let uv = position.xy / af.size_px;
    let value = effect(uv, textureSampleLevel(af_texture, af_sampler, uv, 0.0));
    let alpha = clamp(value.a, 0.0, 1.0);
    return vec4f(clamp(value.rgb, vec3f(0.0), vec3f(alpha)), alpha);
}
