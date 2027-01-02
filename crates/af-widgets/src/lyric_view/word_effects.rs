//! 歌词 4 轴正交逐字特效发射器（扫字 / 跨字世界坐标柔光羽化 / 弹性浮跃 / 双层辉光 / 余辉渐隐）。

use std::f32::consts::PI;

use af_motion::MotionPolicy;
use af_render::{Color, GlyphSprite};

use super::{
    AFTERGLOW_MS, LyricEffectConfig, LyricFillStyle, LyricHighlightGranularity, LyricMotionStyle,
    MAX_GLYPH_SCALE, WordSpan,
};
use crate::{blend_rgb, scale_alpha};

#[derive(Clone, Copy)]
pub(super) struct WordEffectEmitParams {
    pub(super) effect: LyricEffectConfig,
    pub(super) is_taskbar: bool,
    pub(super) taskbar_two_row: bool,
    pub(super) is_dark: bool,
    pub(super) high_contrast: bool,
    pub(super) glow_allowed: bool,
    pub(super) policy: MotionPolicy,
    pub(super) highlight_rgb: Color,
    pub(super) base_rgb: Color,
    pub(super) glow_rgb: Color,
    pub(super) core_rgb: Color,
    pub(super) base_alpha_factor: f32,
    pub(super) body_max_scale: f32,
}

/// 唱完当前行最后词段后 200ms 内的线性余辉衰减系数（`1.0 -> 0.0`）。
pub(super) fn word_afterglow_factor(spans: &[WordSpan], playback_ms: f64) -> f32 {
    if !playback_ms.is_finite() || spans.is_empty() {
        return 1.0;
    }
    let Some(first) = spans.first() else {
        return 1.0;
    };
    let max_end_ms = spans
        .iter()
        .fold(first.end_ms, |acc, span| acc.max(span.end_ms));
    if playback_ms <= max_end_ms {
        1.0
    } else {
        (1.0 - ((playback_ms - max_end_ms) / AFTERGLOW_MS)).clamp(0.0, 1.0) as f32
    }
}

/// 按 4 轴正交歌词特效配置发射单字形的一个或多个 `GlyphSprite`（过渡态双层扫字，纯未唱/已唱零多余 draw）。
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_word_effect_glyph(
    sprites: &mut Vec<GlyphSprite>,
    glyph: af_render::ShapedGlyph,
    size_dip: f32,
    anchor_dip: [f32; 2],
    base_pen_dip: [f32; 2],
    line_scale: f32,
    line_opacity: f32,
    line_blur: f32,
    glyph_p: f32,
    word_p: f32,
    world_sweep: Option<(f32, f32, f32, f32)>,
    afterglow_factor: f32,
    params: WordEffectEmitParams,
) {
    let effect = params.effect;
    let raw_glow_radius = if effect.glow_radius_dip.is_finite() {
        effect.glow_radius_dip.max(0.0)
    } else {
        23.0
    };
    let em_scale = (size_dip / 20.0).clamp(0.45, 1.0);
    let glow_radius = if params.is_taskbar {
        (raw_glow_radius * em_scale).max(2.0)
    } else {
        raw_glow_radius
    };
    let glow_strength = if effect.glow_strength.is_finite() {
        effect.glow_strength.clamp(0.0, 2.0)
    } else {
        0.75
    };
    let spring_lift = if effect.spring_lift_dip.is_finite() {
        effect.spring_lift_dip
    } else {
        5.0
    };
    let can_glow = params.policy != MotionPolicy::Reduced
        && !params.high_contrast
        && params.glow_allowed
        && glow_strength > 0.01
        && glow_radius > 0.5
        && line_blur < 0.2;

    // 轴 1：高亮推进粒度（Char / Word / Line）。
    let p = match effect.granularity {
        LyricHighlightGranularity::Char => glyph_p.clamp(0.0, 1.0),
        LyricHighlightGranularity::Word => word_p.clamp(0.0, 1.0),
        LyricHighlightGranularity::Line => 1.0,
    };

    // 轴 3：动态形变（None / SpringLift / GentleScale）。
    let (dy, word_scale) = if params.policy == MotionPolicy::Reduced {
        (0.0, 1.0)
    } else {
        match effect.motion {
            LyricMotionStyle::None => (0.0, 1.0),
            LyricMotionStyle::SpringLift => {
                let arch = (p * PI).sin();
                let hold = if p >= 0.999 {
                    if params.is_taskbar { 0.18 } else { 0.22 }
                } else {
                    0.0
                };
                let lift = if params.is_taskbar {
                    let max_tb_lift = if params.taskbar_two_row { 2.5 } else { 3.2 };
                    (spring_lift * em_scale * 1.15).clamp(1.0, max_tb_lift)
                } else {
                    spring_lift.clamp(1.0, 9.0)
                };
                let dy = -(arch * lift + hold * lift);
                let scale = if params.is_taskbar {
                    1.0 + arch * 0.07
                } else {
                    1.0 + arch * 0.09
                };
                (dy, scale)
            }
            LyricMotionStyle::GentleScale => {
                let scale = if p <= 0.001 {
                    0.94
                } else if p < 0.999 {
                    if params.is_taskbar { 1.06 } else { 1.11 }
                } else {
                    1.0
                };
                (0.0, scale)
            }
        }
    };

    // 轴 4：未唱失焦（独立开关，可与任意扫字/形变/辉光自由混搭）。
    let (defocus_blur, defocus_opacity) =
        if effect.unsung_defocus && params.policy != MotionPolicy::Reduced {
            if p <= 0.001 {
                (if params.is_taskbar { 1.4 } else { 2.1 }, 0.52)
            } else if p < 0.999 {
                (0.0, 1.0)
            } else {
                (if params.is_taskbar { 0.2 } else { 0.35 }, 0.90)
            }
        } else {
            (0.0, 1.0)
        };

    let pen = [base_pen_dip[0], base_pen_dip[1] + dy];
    let final_scale = (line_scale * word_scale).min(MAX_GLYPH_SCALE);
    let axes = [final_scale, 0.0, 0.0, final_scale];
    let effective_blur = line_blur.max(defocus_blur);
    let body_max_scale = if effective_blur > 0.15 {
        MAX_GLYPH_SCALE
    } else {
        params.body_max_scale
    };

    let emit_glow = |sprites: &mut Vec<GlyphSprite>, sweep: [f32; 4]| {
        if !(effect.word_glow && can_glow && defocus_blur <= 0.01) {
            return;
        }
        let active = p > 0.001 && p < 0.999;
        let glow_weight = if active {
            0.85 + 0.35 * (p * PI).sin()
        } else if p >= 0.999 {
            0.72 * afterglow_factor.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if glow_weight <= 0.02 {
            return;
        }
        let outer_min = if params.is_taskbar { 1.8 } else { 3.0 };
        let inner_min = if params.is_taskbar { 0.8 } else { 1.2 };
        let outer_sigma = (glow_radius * (0.48 + 0.22 * (p * PI).sin())).clamp(outer_min, 16.0);
        let outer_factor = if params.is_dark { 0.95 } else { 0.72 };
        let outer_color = scale_alpha(
            params.glow_rgb,
            (line_opacity * defocus_opacity * glow_weight * glow_strength * outer_factor)
                .clamp(0.0, 1.0),
        );
        if outer_color[3] > 2 {
            sprites.push(GlyphSprite {
                glyph,
                size_dip,
                max_scale: MAX_GLYPH_SCALE,
                blur_sigma_dip: outer_sigma,
                anchor_dip,
                pen_dip: pen,
                axes,
                color: outer_color,
                sweep,
            });
        }
        let inner_sigma = (glow_radius * 0.16).clamp(inner_min, 4.5);
        let inner_factor = if params.is_dark { 1.0 } else { 0.88 };
        let inner_color = scale_alpha(
            params.core_rgb,
            (line_opacity * defocus_opacity * glow_weight * glow_strength * inner_factor)
                .clamp(0.0, 1.0),
        );
        if inner_color[3] > 2 {
            sprites.push(GlyphSprite {
                glyph,
                size_dip,
                max_scale: MAX_GLYPH_SCALE,
                blur_sigma_dip: inner_sigma,
                anchor_dip,
                pen_dip: pen,
                axes,
                color: inner_color,
                sweep,
            });
        }
    };

    // 轴 2：扫字填充方式（SharpSweep / SoftFeather / WordFade）。
    if effect.fill == LyricFillStyle::WordFade {
        let rgb = if p <= 0.001 {
            params.base_rgb
        } else if p >= 0.999 {
            params.highlight_rgb
        } else {
            blend_rgb(params.base_rgb, params.highlight_rgb, p)
        };
        let fade_alpha = if effect.unsung_defocus && params.policy != MotionPolicy::Reduced {
            defocus_opacity
        } else if p <= 0.001 {
            params.base_alpha_factor
        } else {
            1.0
        };
        emit_glow(sprites, [1.0, 0.0, 0.0, 0.0]);
        sprites.push(GlyphSprite {
            glyph,
            size_dip,
            max_scale: body_max_scale,
            blur_sigma_dip: effective_blur,
            anchor_dip,
            pen_dip: pen,
            axes,
            color: scale_alpha(rgb, line_opacity * fade_alpha),
            sweep: [1.0, 0.0, 0.0, 0.0],
        });
        return;
    }

    // 跨字连续世界坐标柔光羽化（仅 Char + SoftFeather；英文 Word 保留原样整词羽化语义）。
    if let Some((edge_r_dip, band_dip, gx0_dip, gx1_dip)) = world_sweep {
        let fully_lit = gx1_dip + 4.0 <= edge_r_dip - band_dip;
        let fully_unlit = gx0_dip - 4.0 >= edge_r_dip;
        let sweep = if fully_lit {
            [1.0, 0.0, 0.0, 0.0]
        } else {
            [p, 0.45, edge_r_dip, band_dip]
        };
        if !fully_lit {
            sprites.push(GlyphSprite {
                glyph,
                size_dip,
                max_scale: body_max_scale,
                blur_sigma_dip: effective_blur,
                anchor_dip,
                pen_dip: pen,
                axes,
                color: scale_alpha(
                    params.base_rgb,
                    line_opacity * params.base_alpha_factor * defocus_opacity,
                ),
                sweep: [1.0, 0.0, 0.0, 0.0],
            });
        }
        emit_glow(sprites, sweep);
        if !fully_unlit {
            sprites.push(GlyphSprite {
                glyph,
                size_dip,
                max_scale: body_max_scale,
                blur_sigma_dip: line_blur,
                anchor_dip,
                pen_dip: pen,
                axes,
                color: scale_alpha(params.highlight_rgb, line_opacity * defocus_opacity),
                sweep,
            });
        }
        return;
    }

    let feather = if effect.fill == LyricFillStyle::SoftFeather {
        0.45
    } else {
        0.0
    };
    let sweep = if p >= 0.999 {
        [1.0, 0.0, 0.0, 0.0]
    } else {
        [p, feather, 0.0, 0.0]
    };

    if p < 0.999 {
        sprites.push(GlyphSprite {
            glyph,
            size_dip,
            max_scale: body_max_scale,
            blur_sigma_dip: effective_blur,
            anchor_dip,
            pen_dip: pen,
            axes,
            color: scale_alpha(
                params.base_rgb,
                line_opacity * params.base_alpha_factor * defocus_opacity,
            ),
            sweep: [1.0, 0.0, 0.0, 0.0],
        });
    }

    emit_glow(sprites, sweep);

    if p > 0.001 {
        sprites.push(GlyphSprite {
            glyph,
            size_dip,
            max_scale: body_max_scale,
            blur_sigma_dip: line_blur,
            anchor_dip,
            pen_dip: pen,
            axes,
            color: scale_alpha(params.highlight_rgb, line_opacity * defocus_opacity),
            sweep,
        });
    }
}
