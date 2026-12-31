// 输入与输出都使用线性预乘 RGBA。af.params.x 是预览强度。
fn effect(uv: vec2f, color: vec4f) -> vec4f {
    let shift = vec2f(sin(uv.y * 126.0 + af.time * 2.0), cos(uv.x * 91.0)) * af.params.x * 0.028;
    let moved = textureSampleLevel(af_texture, af_sampler, uv + shift, 0.0);
    let tint = vec3f(0.83, 1.0, 1.27);
    return mix(color, vec4f(moved.rgb * tint, moved.a), af.params.x);
}
