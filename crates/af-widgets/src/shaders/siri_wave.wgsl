// 单 Pass 解析 SDF Siri 色散丝绸波纹片元着色器（真音频能量 + 瞬态相位驱动，0 锯齿，预乘 sRGB 输出）。
//
// Uniform 约定（由 `af_widgets::SpectrumView` 通过 `Effect::WgslWithData` 写入）：
// - `af.layer_px`: 图层矩形 [x, y, w, h]（物理像素）
// - `af.params`:   [b0, b1, b2, b3]（8 段空间能量包络低半区）
// - `af.extra[0]`: [b4, b5, b6, b7]（8 段空间能量包络高半区）
// - `af.extra[1]`: [cyan.rgb, wave_phase]（音频能量/通量累积相位）
// - `af.extra[2]`: [core.rgb, onset_flux]（实时瞬态冲击 0..=1）
// - `af.extra[3]`: [magenta.rgb, max_level]
// - `af.extra[4]`: [spine.rgb, flags_bitmask]（bit0=vertical, bit1=dark, bit2=hc, bit3=playing）
// - `af.extra[5]`: [ribbon_half_dip, dispersion_dip, glow_intensity, env_tightness]

const PI: f32 = 3.14159265359;

fn siri_envelope(nx: f32, tightness: f32) -> f32 {
    let edge = max(0.0, 1.0 - nx * nx);
    return exp(-tightness * nx * nx) * edge * sqrt(edge);
}

fn sample_envelope_band(u: f32) -> f32 {
    let pos = clamp(u, 0.0, 1.0) * 7.0;
    let b0 = clamp(af.params.x, 0.0, 1.0);
    let b1 = clamp(af.params.y, 0.0, 1.0);
    let b2 = clamp(af.params.z, 0.0, 1.0);
    let b3 = clamp(af.params.w, 0.0, 1.0);
    let b4 = clamp(af.extra[0].x, 0.0, 1.0);
    let b5 = clamp(af.extra[0].y, 0.0, 1.0);
    let b6 = clamp(af.extra[0].z, 0.0, 1.0);
    let b7 = clamp(af.extra[0].w, 0.0, 1.0);
    if pos < 1.0 { return mix(b0, b1, pos); }
    if pos < 2.0 { return mix(b1, b2, pos - 1.0); }
    if pos < 3.0 { return mix(b2, b3, pos - 2.0); }
    if pos < 4.0 { return mix(b3, b4, pos - 3.0); }
    if pos < 5.0 { return mix(b4, b5, pos - 4.0); }
    if pos < 6.0 { return mix(b5, b6, pos - 5.0); }
    return mix(b6, b7, pos - 6.0);
}

fn siri_wave_y(
    u: f32,
    half_cross: f32,
    freq: f32,
    phase: f32,
    amp_norm: f32,
    tightness: f32,
) -> f32 {
    let nx = 2.0 * u - 1.0;
    let env = siri_envelope(nx, tightness);
    let local_e = sample_envelope_band(u);
    let shaped = clamp(amp_norm * 0.48 + local_e * 0.52, 0.0, 1.0);
    let carrier = sin(nx * PI * freq + phase);
    let harmonic = 0.24 * sin(nx * PI * (freq * 1.62) - phase * 0.72);
    // 无虚高常数底：弱音/停顿真实收拢贴近中心细丝，强拍直冲 90% 满幅。
    let amp = half_cross * 0.90 * shaped * env;
    return (carrier + harmonic) * amp;
}

fn siri_ribbon_coverage(
    u: f32,
    y_px: f32,
    main_px: f32,
    half_cross: f32,
    freq: f32,
    phase: f32,
    amp_norm: f32,
    tightness: f32,
    half_w_px: f32,
) -> f32 {
    let du = 1.0 / max(main_px, 1.0);
    let wy = siri_wave_y(u, half_cross, freq, phase, amp_norm, tightness);
    let wy_l = siri_wave_y(u - du, half_cross, freq, phase, amp_norm, tightness);
    let wy_r = siri_wave_y(u + du, half_cross, freq, phase, amp_norm, tightness);
    let slope = (wy_r - wy_l) * 0.5;
    let perp = abs(y_px - wy) * inverseSqrt(1.0 + slope * slope);
    return 1.0 - smoothstep(max(0.0, half_w_px - 0.65), half_w_px + 0.65, perp);
}

fn siri_ribbon_veil(
    u: f32,
    y_px: f32,
    half_cross: f32,
    freq: f32,
    phase: f32,
    amp_norm: f32,
    tightness: f32,
) -> f32 {
    let wy = siri_wave_y(u, half_cross, freq, phase, amp_norm, tightness);
    let span = abs(wy);
    if span <= 0.5 {
        return 0.0;
    }
    let ay = abs(y_px);
    if ay > span + 1.0 {
        return 0.0;
    }
    let body = 1.0 - smoothstep(0.0, span + 0.8, ay);
    return body * body;
}

fn blend_over(dst: vec4f, src_rgb: vec3f, src_a: f32) -> vec4f {
    let a = clamp(src_a, 0.0, 1.0);
    let p = src_rgb * a;
    return vec4f(p + dst.rgb * (1.0 - a), a + dst.a * (1.0 - a));
}

fn blend_silk(dst: vec4f, src_rgb: vec3f, src_a: f32, is_dark: bool) -> vec4f {
    let a = clamp(src_a, 0.0, 1.0);
    if is_dark {
        let out_a = dst.a + a * (1.0 - dst.a);
        let out_rgb = min(dst.rgb + src_rgb * a, vec3f(out_a));
        return vec4f(out_rgb, out_a);
    }
    return blend_over(dst, src_rgb, a);
}

fn effect(uv: vec2f, _color: vec4f) -> vec4f {
    let px = uv * af.size_px;
    let rel_px = px - af.layer_px.xy;
    let sz_px = max(af.layer_px.zw, vec2f(1.0));
    if rel_px.x < 0.0 || rel_px.y < 0.0 || rel_px.x > sz_px.x || rel_px.y > sz_px.y {
        return vec4f(0.0);
    }

    let scale = max(af.dpi / 96.0, 0.5);
    let flags_f = af.extra[4].w + 0.5;
    let is_vertical = (floor(flags_f) % 2.0) >= 1.0;
    let is_dark = (floor(flags_f / 2.0) % 2.0) >= 1.0;
    let high_contrast = (floor(flags_f / 4.0) % 2.0) >= 1.0;
    let playing = (floor(flags_f / 8.0) % 2.0) >= 1.0;

    let ribbon_half_dip = af.extra[5].x;
    let dispersion_dip = af.extra[5].y;
    let glow_intensity = af.extra[5].z;
    let tightness = af.extra[5].w;

    let u = select(rel_px.x / sz_px.x, rel_px.y / sz_px.y, is_vertical);
    let v_px = select(rel_px.y, rel_px.x, is_vertical);
    let main_px = select(sz_px.x, sz_px.y, is_vertical);
    let cross_px = select(sz_px.y, sz_px.x, is_vertical);
    let half_cross = cross_px * 0.5;
    let y_px = v_px - half_cross;
    let nx = 2.0 * u - 1.0;
    let env = siri_envelope(nx, tightness);
    if env <= 0.002 {
        return vec4f(0.0);
    }

    let cyan = af.extra[1].rgb;
    let wave_phase = af.extra[1].w;
    let core = af.extra[2].rgb;
    let onset_flux = clamp(af.extra[2].w, 0.0, 1.0);
    let magenta = af.extra[3].rgb;
    let max_level = clamp(af.extra[3].w, 0.0, 1.0);
    let spine = af.extra[4].rgb;

    let b0 = clamp(af.params.x, 0.0, 1.0);
    let b1 = clamp(af.params.y, 0.0, 1.0);
    let b2 = clamp(af.params.z, 0.0, 1.0);
    let b3 = clamp(af.params.w, 0.0, 1.0);
    let b4 = clamp(af.extra[0].x, 0.0, 1.0);
    let b5 = clamp(af.extra[0].y, 0.0, 1.0);
    let b6 = clamp(af.extra[0].z, 0.0, 1.0);
    let b7 = clamp(af.extra[0].w, 0.0, 1.0);
    let low_e = (b0 + b1 + b2) / 3.0;
    let mid_e = (b2 + b3 + b4 + b5) * 0.25;
    let high_e = (b5 + b6 + b7) / 3.0;
    let active_audio = playing && max_level > 0.01;

    // 静音或暂停时：干净收拢为一条柔和渐收中心细丝（无虚假屏保起伏）。
    if !active_audio {
        let base_half = max(0.45, 0.72 * scale * (0.30 + 0.70 * env));
        let cov = 1.0 - smoothstep(max(0.0, base_half - 0.65), base_half + 0.65, abs(y_px));
        if cov <= 0.001 {
            return vec4f(0.0);
        }
        var rest_a = select(0.56, 0.42, is_dark);
        if high_contrast {
            if playing {
                rest_a = 1.0;
            } else {
                rest_a = 0.75;
            }
        } else if playing {
            rest_a = select(0.68, 0.52, is_dark);
        }
        let a = cov * rest_a * (0.25 + 0.75 * env);
        return vec4f(spine * a, a);
    }

    // 真音频驱动振幅：低/中/高频能量 + 瞬态 onset_flux 冲击（无 0.24-0.28 虚高常数底）。
    let kick_boost = onset_flux * 0.30;
    let a0 = clamp(low_e * 0.72 + mid_e * 0.28 + kick_boost * 0.90, 0.0, 1.0);
    let a1 = clamp(mid_e * 0.55 + max_level * 0.45 + kick_boost * 1.15, 0.0, 1.0);
    let a2 = clamp(high_e * 0.65 + mid_e * 0.35 + kick_boost * 0.80, 0.0, 1.0);

    // 相位完全源自宿主/状态机累积的音频能量积分 `wave_phase`。
    let p0 = wave_phase * 1.05;
    let p1 = 1.42 - wave_phase * 0.82;
    let p2 = 2.84 + wave_phase * 1.32;

    let f0 = 2.05;
    let f1 = 2.95;
    let f2 = 3.85;

    var out = vec4f(0.0);

    // 1) 克制的丝绸柔雾填充（随实时振幅与瞬态起伏，高对比跳过）。
    if !high_contrast && glow_intensity > 0.01 {
        let energy_veil = clamp(max_level * 0.85 + onset_flux * 0.35, 0.0, 1.0);
        let veil_scale = select(0.10, 0.21, is_dark) * glow_intensity * energy_veil * env;
        let v0 = siri_ribbon_veil(u, y_px, half_cross, f0, p0, a0, tightness);
        let v1 = siri_ribbon_veil(u, y_px, half_cross, f1, p1, a1, tightness);
        let v2 = siri_ribbon_veil(u, y_px, half_cross, f2, p2, a2, tightness);
        out = blend_silk(out, cyan, v0 * veil_scale * 0.90, is_dark);
        out = blend_silk(out, core, v1 * veil_scale * 1.00, is_dark);
        out = blend_silk(out, magenta, v2 * veil_scale * 0.85, is_dark);
    }

    // 2) 三条抗锯齿丝带波峰 + 随强度呼吸的光学 RGB 色散。
    let energy_scale = clamp(0.42 + max_level * 0.58 + onset_flux * 0.18, 0.42, 1.15);
    let rib_half_px = max(0.55, ribbon_half_dip * scale * energy_scale * (0.42 + 0.58 * env));
    let disp_px = select(
        dispersion_dip * scale * clamp(max_level + onset_flux * 0.4, 0.15, 1.15) * (0.35 + 0.65 * env),
        0.0,
        high_contrast,
    );
    let alpha_boost = select(1.16, 1.0, is_dark);
    let crest_base = select(0.86 * alpha_boost, 1.0, high_contrast);
    let disp_mix = select(0.28, 0.55, is_dark);
    let core_disp_mix = select(0.24, 0.50, is_dark);

    // Ribbon 0 (Cyan / Low-Mid)
    let c0_r = siri_ribbon_coverage(u, y_px + disp_px, main_px, half_cross, f0, p0, a0, tightness, rib_half_px);
    let c0_g = siri_ribbon_coverage(u, y_px, main_px, half_cross, f0, p0, a0, tightness, rib_half_px);
    let c0_b = siri_ribbon_coverage(u, y_px - disp_px, main_px, half_cross, f0, p0, a0, tightness, rib_half_px);
    let m0 = max(c0_r, max(c0_g, c0_b));
    let c0_a = m0 * crest_base * (0.38 + 0.62 * env);
    if c0_a > 0.002 {
        let col0 = select(vec3f(c0_r, c0_g, c0_b) / max(m0, 1e-4) * cyan, cyan, high_contrast);
        out = blend_silk(out, mix(cyan, col0, disp_mix), c0_a * 0.92, is_dark);
    }

    // Ribbon 1 (Core Accent / Mid-Peak)
    let c1_r = siri_ribbon_coverage(u, y_px + disp_px * 0.85, main_px, half_cross, f1, p1, a1, tightness, rib_half_px * 1.08);
    let c1_g = siri_ribbon_coverage(u, y_px, main_px, half_cross, f1, p1, a1, tightness, rib_half_px * 1.08);
    let c1_b = siri_ribbon_coverage(u, y_px - disp_px * 0.85, main_px, half_cross, f1, p1, a1, tightness, rib_half_px * 1.08);
    let m1 = max(c1_r, max(c1_g, c1_b));
    let c1_a = m1 * crest_base * (0.40 + 0.60 * env);
    if c1_a > 0.002 {
        let col1 = select(vec3f(c1_r, c1_g, c1_b) / max(m1, 1e-4) * core, core, high_contrast);
        out = blend_silk(out, mix(core, col1, core_disp_mix), c1_a, is_dark);
    }

    // Ribbon 2 (Magenta / High)
    let c2_r = siri_ribbon_coverage(u, y_px - disp_px, main_px, half_cross, f2, p2, a2, tightness, rib_half_px * 0.92);
    let c2_g = siri_ribbon_coverage(u, y_px, main_px, half_cross, f2, p2, a2, tightness, rib_half_px * 0.92);
    let c2_b = siri_ribbon_coverage(u, y_px + disp_px, main_px, half_cross, f2, p2, a2, tightness, rib_half_px * 0.92);
    let m2 = max(c2_r, max(c2_g, c2_b));
    let c2_a = m2 * crest_base * (0.38 + 0.62 * env);
    if c2_a > 0.002 {
        let col2 = select(vec3f(c2_r, c2_g, c2_b) / max(m2, 1e-4) * magenta, magenta, high_contrast);
        out = blend_silk(out, mix(magenta, col2, disp_mix), c2_a * 0.88, is_dark);
    }

    // 3) 中心亮丝脊（仅标准主题叠加，随瞬态略微增亮）。
    if !high_contrast {
        let spine_half_px = max(0.45, (0.62 + 0.35 * onset_flux) * scale * (0.32 + 0.68 * env));
        let spine_cov = 1.0 - smoothstep(max(0.0, spine_half_px - 0.60), spine_half_px + 0.60, abs(y_px));
        let spine_base = select(0.74, 0.62, is_dark);
        let spine_cap = select(0.96, 0.92, is_dark);
        let spine_a = spine_cov * clamp(spine_base + 0.28 * max_level, 0.0, spine_cap) * (0.28 + 0.72 * env);
        if spine_a > 0.002 {
            out = blend_silk(out, spine, spine_a, is_dark);
        }
    }

    return vec4f(clamp(out.rgb, vec3f(0.0), vec3f(out.a)), clamp(out.a, 0.0, 1.0));
}
