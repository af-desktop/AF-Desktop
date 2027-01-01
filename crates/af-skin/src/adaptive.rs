//! 纯无状态前景指示器对比度适配与浮卡柔雾纱计算（零运行时状态，仅依赖 `hct` 数学原语）。

use crate::{
    Rgba8, Skin,
    hct::{Hct, contrast_ratio, lstar_from_y, relative_luminance},
};

/// 快速均匀采样 RGBA8 像素并计算平均 WCAG 相对亮度（`0.0..=1.0`，忽略半透明像素）。
pub fn average_luminance(rgba: &[u8]) -> Option<f64> {
    let (pixels, _) = rgba.as_chunks::<4>();
    if pixels.is_empty() {
        return None;
    }
    let step = (pixels.len() / 256).max(1);
    let mut sum = 0.0_f64;
    let mut weight = 0.0_f64;
    for &[r, g, b, a] in pixels.iter().step_by(step) {
        if a < 64 {
            continue;
        }
        let w = f64::from(a) / 255.0;
        sum += relative_luminance([r, g, b, 255]) * w;
        weight += w;
    }
    (weight > 0.0).then_some((sum / weight).clamp(0.0, 1.0))
}

fn blend_towards(a: Rgba8, b: Rgba8, t: f32) -> Rgba8 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        (f32::from(x) + (f32::from(y) - f32::from(x)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2]), a[3]]
}

/// 纯无状态 HCT 前景指示器对比度适配：按目标底面相对亮度 `bg_luminance` 调整色相不变的 `Tone`，
/// 暗底提亮至 `Tone >= 68`、亮底加深至 `Tone <= 48` 且满足 `min_contrast`，保留原始 alpha。
pub(crate) fn adaptive_indicator_accent(
    base: Rgba8,
    bg_luminance: f64,
    min_contrast: f64,
) -> Rgba8 {
    let target_contrast = if min_contrast.is_finite() {
        min_contrast.clamp(1.5, 7.0)
    } else {
        3.0
    };
    let bg_lum = if bg_luminance.is_finite() {
        bg_luminance.clamp(0.0, 1.0)
    } else {
        0.04
    };
    let bg_tone = lstar_from_y(bg_lum * 100.0);
    let bg_rgba = Hct::new(0.0, 0.0, bg_tone).to_rgba(255);
    let opaque_base = [base[0], base[1], base[2], 255];
    let hct = Hct::from_rgba(opaque_base);
    let push_light = bg_lum <= 0.1791;
    let preferred_tone = if push_light {
        (bg_tone + 52.0).clamp(68.0, 92.0)
    } else {
        (bg_tone - 48.0).clamp(18.0, 48.0)
    };
    let tone_ok = if push_light {
        hct.tone >= preferred_tone
    } else {
        hct.tone <= preferred_tone
    };
    if tone_ok && contrast_ratio(opaque_base, bg_rgba) >= target_contrast {
        return base;
    }

    let chroma = if hct.chroma < 6.0 {
        hct.chroma
    } else {
        hct.chroma.max(36.0)
    };
    let mut tone = if push_light {
        hct.tone.max(preferred_tone)
    } else {
        hct.tone.min(preferred_tone)
    };
    let mut candidate = Hct::new(hct.hue, chroma, tone).to_rgba(255);
    while contrast_ratio(candidate, bg_rgba) < target_contrast {
        if push_light {
            if tone >= 100.0 {
                candidate = [255, 255, 255, 255];
                break;
            }
            tone = (tone + 1.5).min(100.0);
        } else {
            if tone <= 0.0 {
                candidate = [0, 0, 0, 255];
                break;
            }
            tone = (tone - 1.5).max(0.0);
        }
        candidate = Hct::new(hct.hue, chroma, tone).to_rgba(255);
    }

    if contrast_ratio(candidate, bg_rgba) < target_contrast {
        let white = [255, 255, 255, 255];
        let black = [0, 0, 0, 255];
        let best_bw = if contrast_ratio(white, bg_rgba) >= contrast_ratio(black, bg_rgba) {
            white
        } else {
            black
        };
        if contrast_ratio(best_bw, bg_rgba) > contrast_ratio(candidate, bg_rgba) {
            candidate = best_bw;
        }
    }
    [candidate[0], candidate[1], candidate[2], base[3]]
}

/// 纯无状态进度轨道适配：暗底提供柔白轨道，亮底提供深炭轨道。
pub(crate) fn adaptive_progress_track(
    bg_luminance: f64,
    high_contrast: bool,
    skin_track: Rgba8,
    skin_fg: Rgba8,
) -> Rgba8 {
    if high_contrast {
        return skin_track;
    }
    let bg_lum = if bg_luminance.is_finite() {
        bg_luminance.clamp(0.0, 1.0)
    } else {
        0.04
    };
    if bg_lum <= 0.1791 {
        let alpha = if bg_lum < 0.04 { 68 } else { 78 };
        [255, 255, 255, alpha.max(skin_track[3])]
    } else {
        let alpha = if bg_lum > 0.70 { 58 } else { 72 };
        let dark = if relative_luminance(skin_fg) < 0.25 {
            skin_fg
        } else {
            [24, 28, 36, 255]
        };
        [dark[0], dark[1], dark[2], alpha.max(skin_track[3])]
    }
}

/// 为封面前景进度线/水位线生成轻柔反色对比护边。
pub(crate) fn adaptive_contrast_halo(fg: Rgba8, high_contrast: bool, bg: Rgba8) -> Rgba8 {
    if high_contrast {
        bg
    } else if relative_luminance(fg) >= 0.35 {
        [14, 18, 26, 140]
    } else {
        [255, 255, 255, 168]
    }
}

/// 浮卡/控制面板在 Win11 原生玻璃下的最小柔雾纱不透明度（浅色 `75%` / 深色 `78%`），抗壁纸串色。
pub(crate) fn panel_glass_veil_opacity(skin: &Skin, user_opacity: f32) -> f32 {
    let user = if user_opacity.is_finite() {
        user_opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if skin.high_contrast {
        1.0
    } else {
        user.max(if skin.is_dark { 0.78 } else { 0.75 })
    }
}

/// 浮卡表单标签、未选中分段/芯片与幽灵按钮的高可读次级文字色。
pub(crate) fn toolbar_label_foreground(skin: &Skin) -> Rgba8 {
    if skin.high_contrast {
        return skin.colors.foreground;
    }
    if skin.is_dark {
        return blend_towards(skin.colors.muted_foreground, skin.colors.foreground, 0.28);
    }
    let candidate = blend_towards(skin.colors.muted_foreground, skin.colors.foreground, 0.60);
    let worst_light_glass_bg = [191, 191, 191, 255];
    if contrast_ratio(candidate, worst_light_glass_bg) < 4.5 {
        adaptive_indicator_accent(candidate, relative_luminance(worst_light_glass_bg), 4.6)
    } else {
        candidate
    }
}
