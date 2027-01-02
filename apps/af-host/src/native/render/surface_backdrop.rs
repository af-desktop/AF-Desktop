//! 任务栏表面材质底板（`CoverBackdrop` / `Frosted`）与高可读底部进度条绘制辅助。

use af_contract::settings::{BlurredCoverStyle, PluginSurfaceOverride, SurfaceMode};
use af_render::{
    Blend, Color, Effect, EffectSource, Frame, Gradient, Image, Layer, Paint, Rect as DipRect,
    with_alpha,
};
use af_skin::{Skin, SurfaceMaterial};

use crate::native::preferences::Preferences;

pub(super) fn scale_centered(rect: DipRect, factor: f32) -> DipRect {
    let w = rect.w * factor;
    let h = rect.h * factor;
    DipRect::new(
        rect.x + (rect.w - w) * 0.5,
        rect.y + (rect.h - h) * 0.5,
        w,
        h,
    )
}

fn aspect_fill_rect(bounds: DipRect, natural: [u32; 2], expand: f32) -> DipRect {
    let target = DipRect::new(
        bounds.x - expand,
        bounds.y - expand,
        bounds.w + expand * 2.0,
        bounds.h + expand * 2.0,
    );
    if target.w <= 0.0 || target.h <= 0.0 || natural[0] == 0 || natural[1] == 0 {
        return target;
    }
    let nw = natural[0] as f32;
    let nh = natural[1] as f32;
    let scale = (target.w / nw).max(target.h / nh);
    let w = nw * scale;
    let h = nh * scale;
    DipRect::new(
        target.x + (target.w - w) * 0.5,
        target.y + (target.h - h) * 0.5,
        w,
        h,
    )
}

fn draw_top_highlight_line(
    canvas: &mut Frame<'_>,
    body: DipRect,
    radius: f32,
    hi_color: Color,
    border_width_dip: f32,
) {
    let inset = radius.min(body.w * 0.25);
    let hi_w = (body.w - inset * 2.0).max(0.0);
    if hi_w <= 0.0 || hi_color[3] == 0 {
        return;
    }
    let clear = with_alpha(hi_color, 0);
    canvas.quad(
        DipRect::new(
            body.x + inset,
            body.y + border_width_dip,
            hi_w,
            border_width_dip,
        ),
        0.0,
        Paint::Linear {
            from: [0.0, 0.0],
            to: [1.0, 0.0],
            stops: Gradient {
                colors: [clear, hi_color, clear],
                middle: 0.5,
            },
        },
    );
}

/// 计算 `CoverBackdrop` 模式下自适应模糊强度、可读压底蒙版 alpha 与近似合成底面相对亮度。
pub(in crate::native) fn cover_backdrop_scrim_and_luminance(
    skin: &Skin,
    prefs: &Preferences,
    cover_luminance: Option<f64>,
) -> Option<(f32, f32, f64)> {
    if prefs.appearance.effective_surface_mode() != SurfaceMode::CoverBackdrop {
        return None;
    }
    let lum = cover_luminance.unwrap_or(0.30).clamp(0.0, 1.0);
    let strength_factor =
        0.72 + (f32::from(prefs.appearance.frost_strength.min(100)) / 100.0) * 0.56;
    let (blur_op, scrim_alpha) = match prefs.appearance.blurred_cover_style {
        BlurredCoverStyle::AmbientMesh => {
            let raw_op = (0.54 * 0.92 * strength_factor).clamp(0.20, 0.96);
            if skin.is_dark {
                let b_op = raw_op * (1.0 - ((lum as f32 - 0.50).max(0.0) * 0.30));
                let s_a = (0.34 + ((lum as f32 - 0.25).max(0.0) / 0.75) * 0.26).clamp(0.34, 0.60);
                (b_op, s_a)
            } else {
                let s_a = (0.39 + ((0.35 - lum as f32).max(0.0) / 0.35) * 0.20).clamp(0.39, 0.59);
                (raw_op, s_a)
            }
        }
        BlurredCoverStyle::CrispEdge => {
            if skin.is_dark {
                let b_op = (0.24 * strength_factor).clamp(0.08, 0.45)
                    * (1.0 - ((lum as f32 - 0.50).max(0.0) * 0.28));
                let s_a = (0.14 + ((lum as f32 - 0.20).max(0.0) / 0.80) * 0.42).clamp(0.14, 0.56);
                (b_op, s_a)
            } else {
                let b_op = (0.16 * strength_factor).clamp(0.08, 0.45);
                let s_a = (0.48 + ((0.40 - lum as f32).max(0.0) / 0.40) * 0.22).clamp(0.48, 0.70);
                (b_op, s_a)
            }
        }
    };
    let base_lum = af_skin::relative_luminance(skin.colors.background);
    let scrim_lum = af_skin::relative_luminance(if skin.is_dark {
        skin.colors.background
    } else {
        skin.colors.card
    });
    let after_cover = base_lum * (1.0 - f64::from(blur_op)) + lum * f64::from(blur_op);
    let composite_lum = (after_cover * (1.0 - f64::from(scrim_alpha))
        + scrim_lum * f64::from(scrim_alpha))
    .clamp(0.0, 1.0);
    Some((blur_op, scrim_alpha, composite_lum))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_material_stack<'a>(
    canvas: &mut Frame<'a>,
    body: DipRect,
    radius: f32,
    skin: &Skin,
    prefs: &Preferences,
    has_media: bool,
    standalone_widget: bool,
    cover_image: Option<&'a Image>,
    cover_size: [u32; 2],
    cover_seed: Option<Color>,
    cover_luminance: Option<f64>,
    standalone_surface_override: Option<PluginSurfaceOverride>,
) -> bool {
    let degraded = skin.high_contrast || !prefs.system_transparency;
    if degraded {
        canvas.quad(
            body,
            radius,
            Paint::Solid(with_alpha(skin.colors.surface, 255)),
        );
        canvas.quad(
            body,
            radius,
            Paint::Outline {
                color: skin.colors.border,
                width_dip: if skin.high_contrast {
                    skin.radius.focus_border_width_dip
                } else {
                    skin.radius.border_width_dip
                },
            },
        );
        return true;
    }

    let global_mode = prefs.appearance.effective_surface_mode();
    let mode = if standalone_widget {
        standalone_surface_override.map_or(global_mode, |ov| ov.resolve_for_standalone(global_mode))
    } else {
        global_mode
    };
    let wants_backdrop = match mode {
        SurfaceMode::Transparent => false,
        SurfaceMode::Frosted => true,
        SurfaceMode::CoverBackdrop => !standalone_widget && has_media,
    };
    if !wants_backdrop
        || (!standalone_widget && !has_media && !prefs.appearance.no_media_background)
    {
        if prefs.appearance.taskbar_border {
            canvas.quad(
                body,
                radius,
                Paint::Outline {
                    color: skin.colors.border,
                    width_dip: skin.radius.border_width_dip,
                },
            );
            return true;
        }
        return false;
    }

    // 1) 互斥「封面底纹」模式（双流派饱和高斯模糊 + 圆角蒙版，与磨砂模式彻底互斥无短路假开关）。
    if mode == SurfaceMode::CoverBackdrop
        && has_media
        && let Some(image) = cover_image
    {
        let (opacity, scrim_alpha, _) =
            cover_backdrop_scrim_and_luminance(skin, prefs, cover_luminance)
                .unwrap_or((0.35, 0.34, 0.12));
        let lum = cover_luminance.unwrap_or(0.30).clamp(0.0, 1.0) as f32;
        match prefs.appearance.blurred_cover_style {
            BlurredCoverStyle::AmbientMesh => {
                let blur_dip = 22.0_f32;
                let saturation = 1.55_f32;
                let layer_bounds = DipRect::new(
                    body.x - blur_dip,
                    body.y - blur_dip,
                    body.w + blur_dip * 2.0,
                    body.h + blur_dip * 2.0,
                );
                let fill_rect = scale_centered(aspect_fill_rect(body, cover_size, blur_dip), 1.25);
                let mut content = Frame::new(canvas.dpi, canvas.time);
                content.quad(fill_rect, 0.0, Paint::Image(image));
                let mut mask = Frame::new(canvas.dpi, canvas.time);
                mask.quad(
                    body,
                    radius,
                    Paint::Solid(with_alpha(skin.colors.foreground, 255)),
                );
                canvas.effect(
                    Layer {
                        bounds: layer_bounds,
                        opacity,
                        blend: Blend::Over,
                    },
                    content,
                    Some(mask),
                    Effect::BlurSaturated {
                        source: EffectSource::Layer,
                        radius_dip: blur_dip,
                        saturation,
                    },
                );

                // 亮度自适应护眼可读蒙版：浅白封面自动加强暗纱，深暗封面自动加强浅纱。
                let scrim_u8 = (scrim_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                let scrim_color = if skin.is_dark {
                    with_alpha(skin.colors.background, scrim_u8)
                } else {
                    with_alpha(skin.colors.card, scrim_u8)
                };
                canvas.quad(body, radius, Paint::Solid(scrim_color));

                // 细 1px 语义内描边 + 顶部微高光线。
                let border_alpha = skin.colors.border[3].max(if skin.is_dark { 32 } else { 24 });
                canvas.quad(
                    body,
                    radius,
                    Paint::Outline {
                        color: with_alpha(skin.colors.border, border_alpha),
                        width_dip: skin.radius.border_width_dip,
                    },
                );
                let hi_color = if skin.is_dark {
                    with_alpha(
                        skin.colors.foreground,
                        skin.colors.border[3].saturating_mul(2),
                    )
                } else {
                    with_alpha(skin.colors.card, skin.colors.ring[3])
                };
                draw_top_highlight_line(
                    canvas,
                    body,
                    radius,
                    hi_color,
                    skin.radius.border_width_dip,
                );
                return true;
            }
            BlurredCoverStyle::CrispEdge => {
                let accent_rgb = cover_seed.unwrap_or(skin.colors.accent);
                let blur_dip = 16.0_f32;
                let saturation = 1.35_f32;
                let glow_scale = (1.0 - ((lum - 0.40).max(0.0) * 0.75)).clamp(0.45, 1.0);
                let layer_bounds = DipRect::new(
                    body.x - blur_dip,
                    body.y - blur_dip,
                    body.w + blur_dip * 2.0,
                    body.h + blur_dip * 2.0,
                );
                let fill_rect = scale_centered(aspect_fill_rect(body, cover_size, blur_dip), 1.25);
                let mut content = Frame::new(canvas.dpi, canvas.time);
                content.quad(fill_rect, 0.0, Paint::Image(image));
                let mut mask = Frame::new(canvas.dpi, canvas.time);
                mask.quad(
                    body,
                    radius,
                    Paint::Solid(with_alpha(skin.colors.foreground, 255)),
                );
                canvas.effect(
                    Layer {
                        bounds: layer_bounds,
                        opacity,
                        blend: Blend::Over,
                    },
                    content,
                    Some(mask),
                    Effect::BlurSaturated {
                        source: EffectSource::Layer,
                        radius_dip: blur_dip,
                        saturation,
                    },
                );

                // 左侧封面主色微光晕（浅白封面适度收敛避免进一步提亮冲白）。
                let glow_hi = (if skin.is_dark { 105.0_f32 } else { 68.0_f32 } * glow_scale)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let glow_mid = (if skin.is_dark { 36.0_f32 } else { 22.0_f32 } * glow_scale)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                canvas.quad(
                    body,
                    radius,
                    Paint::Radial {
                        center: [0.08, 0.50],
                        radii: [0.38, 1.35],
                        stops: Gradient {
                            colors: [
                                with_alpha(accent_rgb, glow_hi),
                                with_alpha(accent_rgb, glow_mid),
                                with_alpha(accent_rgb, 0),
                            ],
                            middle: 0.48,
                        },
                    },
                );

                // 亮度自适应可读纱层（深色模式不再在浅白封面上叠加白色纱层）。
                let scrim_u8 = (scrim_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                let glass_veil = if skin.is_dark {
                    with_alpha(skin.colors.background, scrim_u8)
                } else {
                    with_alpha(skin.colors.card, scrim_u8)
                };
                canvas.quad(body, radius, Paint::Solid(glass_veil));

                // 封面主色玻璃柔光内描边（内侧 2dip 柔和晕线 + 外层 1px 清晰描边）。
                let inner_glow_rect = DipRect::new(
                    body.x + 1.0,
                    body.y + 1.0,
                    (body.w - 2.0).max(0.0),
                    (body.h - 2.0).max(0.0),
                );
                if inner_glow_rect.w > 0.0 && inner_glow_rect.h > 0.0 {
                    let inner_radius = (radius - 1.0)
                        .max(0.0)
                        .min(inner_glow_rect.w.min(inner_glow_rect.h) * 0.5);
                    canvas.quad(
                        inner_glow_rect,
                        inner_radius,
                        Paint::Outline {
                            color: with_alpha(accent_rgb, if skin.is_dark { 48 } else { 32 }),
                            width_dip: 2.0,
                        },
                    );
                }
                canvas.quad(
                    body,
                    radius,
                    Paint::Outline {
                        color: with_alpha(accent_rgb, if skin.is_dark { 140 } else { 108 }),
                        width_dip: skin.radius.border_width_dip,
                    },
                );

                // 顶部 1px 亮微高光线。
                let hi_color = if skin.is_dark {
                    with_alpha(skin.colors.foreground, 56)
                } else {
                    with_alpha(skin.colors.card, 178)
                };
                draw_top_highlight_line(
                    canvas,
                    body,
                    radius,
                    hi_color,
                    skin.radius.border_width_dip,
                );
                return true;
            }
        }
    }

    // 2) 磨砂底板（含「封面底纹」暂缺封面时的温和磨砂兜底；`Neutral`/`Cool`/`Warm` 色偏已写入 `surface_taskbar`）。
    let base_tint = match skin.surface_taskbar {
        SurfaceMaterial::NativeGlass { tint, .. } => tint,
        SurfaceMaterial::Solid { color } => color,
        _ => skin.colors.surface,
    };
    let fill = if matches!(skin.surface_taskbar, SurfaceMaterial::Solid { .. }) {
        base_tint
    } else {
        let strength = f32::from(prefs.appearance.frost_strength.min(100)) / 100.0;
        let min_a = f32::from(skin.colors.border[3]);
        let max_a = f32::from(skin.colors.card[3].max(base_tint[3]));
        let alpha = (min_a + (max_a - min_a) * strength)
            .round()
            .clamp(0.0, 255.0) as u8;
        with_alpha(base_tint, alpha)
    };
    canvas.quad(body, radius, Paint::Solid(fill));

    // 3) 可选语义描边 + 顶部微高光线。
    if prefs.appearance.taskbar_border {
        canvas.quad(
            body,
            radius,
            Paint::Outline {
                color: skin.colors.border,
                width_dip: skin.radius.border_width_dip,
            },
        );
    }
    let hi_color = if skin.is_dark {
        with_alpha(
            skin.colors.foreground,
            skin.colors.border[3].saturating_mul(2),
        )
    } else {
        with_alpha(skin.colors.card, skin.colors.ring[3])
    };
    draw_top_highlight_line(canvas, body, radius, hi_color, skin.radius.border_width_dip);
    true
}

pub(super) fn draw_bottom_progress(
    canvas: &mut Frame<'_>,
    rect: DipRect,
    progress: Option<f32>,
    bg_luminance: Option<f64>,
    skin: &Skin,
) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    let thick = rect.w.min(rect.h);
    let radius = (thick * 0.5).min(skin.radius.sm_dip);
    if !skin.high_contrast {
        let bed = skin.adaptive_progress_bed(bg_luminance);
        if bed[3] > 0 {
            let pad = 0.75_f32;
            canvas.quad(
                DipRect::new(
                    rect.x - pad,
                    rect.y - pad,
                    rect.w + pad * 2.0,
                    rect.h + pad * 2.0,
                ),
                radius + pad,
                Paint::Solid(bed),
            );
        }
    }
    canvas.quad(
        rect,
        radius,
        Paint::Solid(skin.adaptive_progress_track(bg_luminance)),
    );
    if let Some(raw) = progress
        && raw.is_finite()
    {
        let p = raw.clamp(0.0, 1.0);
        if p > 0.0 {
            let vertical = rect.h > rect.w;
            let fill_rect = if vertical {
                let fill_h = (rect.h * p).clamp(thick, rect.h);
                DipRect::new(rect.x, rect.y + rect.h - fill_h, rect.w, fill_h)
            } else {
                let fill_w = (rect.w * p).clamp(thick, rect.w);
                DipRect::new(rect.x, rect.y, fill_w, rect.h)
            };
            canvas.quad(
                fill_rect,
                radius,
                Paint::Solid(skin.adaptive_vivid_indicator_accent(bg_luminance, 3.8)),
            );
            if !skin.high_contrast && p > 0.02 && p < 0.99 {
                let cap_len = 3.0_f32.min(thick);
                let cap_rect = if vertical {
                    DipRect::new(fill_rect.x, fill_rect.y, fill_rect.w, cap_len)
                } else {
                    DipRect::new(
                        fill_rect.x + fill_rect.w - cap_len,
                        fill_rect.y,
                        cap_len,
                        fill_rect.h,
                    )
                };
                let pal = skin.accent_palette_on_bg(bg_luminance);
                canvas.quad(cap_rect, radius, Paint::Solid(with_alpha(pal.bright, 235)));
            }
        }
    }
}
