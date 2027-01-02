//! 封面进度、暂停遮罩、默认悬停与无媒体音符纯绘制辅助（零 Win32）。

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use af_render::{
    Blend, Color, Effect, EffectSource, Frame, Gradient, Image, Layer, Paint, Rect, Shape,
};
use af_skin::Skin;

use crate::spectrum_view::sanitize_unit;
use crate::{blend_rgb, with_alpha};

const WAVE_SAMPLES: usize = 28;
const WATER_PHASE_BASE: f32 = 0.6;
const WATER_BACK_PHASE_OFFSET: f32 = PI * 0.78;
const WATER_SPEED_HZ: f32 = 0.75;
const PLAY_TRIANGLE_ROWS: usize = 28;

/// 封面进度呈现方式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum CoverProgressKind {
    #[default]
    None,
    Line,
    Fill,
}

/// 封面悬停交互反馈样式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum CoverHoverKind {
    #[default]
    None,
    Off,
    Zoom,
    Preview,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ArcSegment {
    bounds: Rect,
    start: f32,
    sweep: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct PerimeterSegments {
    straights: Vec<Rect>,
    arcs: Vec<ArcSegment>,
}

fn rect_is_valid(rect: Rect) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
}

/// 圆角蒙版内自下而上双层错相位正弦水面 + 水位线（暂停或进度 0 时冻结）。
pub fn draw_cover_progress_fill(
    frame: &mut Frame<'_>,
    cover_rect: Rect,
    radius: f32,
    progress: f32,
    playing: bool,
    phase: f32,
    skin: &Skin,
) {
    draw_cover_progress_fill_adaptive(
        frame, cover_rect, radius, progress, playing, phase, None, skin,
    );
}

/// 同 `draw_cover_progress_fill`，结合封面自身亮度自适应水体强调色与反色护边水位线，
/// 确保在纯白与纯黑专辑封面上均清晰锐利。
#[allow(clippy::too_many_arguments)]
pub fn draw_cover_progress_fill_adaptive(
    frame: &mut Frame<'_>,
    cover_rect: Rect,
    radius: f32,
    progress: f32,
    playing: bool,
    phase: f32,
    cover_luminance: Option<f64>,
    skin: &Skin,
) {
    let p = sanitize_unit(progress);
    if p <= 0.001 || !rect_is_valid(cover_rect) || cover_rect.w <= 2.0 || cover_rect.h <= 2.0 {
        return;
    }

    let r = clamp_radius(cover_rect, radius);
    let colors = &skin.colors;
    let pal = skin.accent_palette_on_bg(cover_luminance);
    let accent = if skin.high_contrast {
        colors.accent
    } else {
        pal.analogous_warm
    };
    let primary = pal.primary;
    let (back_pts, front_pts) = sample_wave_points(cover_rect, p, playing, phase, WAVE_SAMPLES);
    let bottom = cover_rect.y + cover_rect.h;
    let mask_color = with_alpha(colors.foreground, 255);

    let back_alpha = if skin.high_contrast {
        colors.progress_track[3]
    } else {
        colors.selection[3]
            .max(colors.border[3].saturating_mul(2))
            .max(64)
    };
    let front_top_alpha = if skin.high_contrast {
        colors.ring[3]
    } else {
        (colors.ring[3] / 2).max(112)
    };
    let front_bot_alpha = if skin.high_contrast {
        colors.ring[3]
    } else {
        colors.ring[3].saturating_sub(colors.border[3]).max(156)
    };
    let waterline_w = (skin.radius.border_width_dip * 1.5).max(1.2);
    let waterline_color = if skin.high_contrast {
        colors.foreground
    } else if cover_luminance.is_some_and(|lum| lum > 0.55) {
        with_alpha(accent, 245)
    } else {
        with_alpha(blend_rgb(accent, colors.foreground, 0.45), 240)
    };
    let waterline_halo = skin.adaptive_contrast_halo(waterline_color);

    let mut wave_layer = Frame::new(frame.dpi, frame.time);
    emit_wave_fill(
        &mut wave_layer,
        cover_rect,
        &back_pts,
        bottom,
        mask_color,
        Paint::Solid(with_alpha(accent, back_alpha)),
    );
    emit_wave_fill(
        &mut wave_layer,
        cover_rect,
        &front_pts,
        bottom,
        mask_color,
        Paint::Linear {
            from: [0.0, 0.0],
            to: [0.0, 1.0],
            stops: Gradient {
                colors: [
                    with_alpha(accent, front_top_alpha),
                    with_alpha(
                        blend_rgb(accent, primary, 0.5),
                        ((u16::from(front_top_alpha) + u16::from(front_bot_alpha)) / 2) as u8,
                    ),
                    with_alpha(primary, front_bot_alpha),
                ],
                middle: 0.5,
            },
        },
    );

    // 反色对比护边水位线 + 主水位线（单次遮罩填充，避免连接处 alpha 叠加）。
    if !skin.high_contrast {
        let halo_w = waterline_w + 1.4;
        let halo_r = halo_w * 0.5;
        let mut halo_mask = Frame::new(frame.dpi, frame.time);
        for seg in front_pts.windows(2) {
            let [x0, y0] = seg[0];
            let [x1, y1] = seg[1];
            let dist = (x1 - x0).hypot(y1 - y0);
            let steps = ((dist / (halo_w * 0.45).max(0.5)).ceil() as usize).clamp(1, 10);
            for s in 0..=steps {
                let t = s as f32 / steps as f32;
                let px = x0 + (x1 - x0) * t;
                let py = y0 + (y1 - y0) * t;
                halo_mask.ellipse(
                    Rect::new(px - halo_r, py - halo_r, halo_w, halo_w),
                    Paint::Solid(mask_color),
                );
            }
        }
        let mut halo_fill = Frame::new(frame.dpi, frame.time);
        halo_fill.quad(cover_rect, 0.0, Paint::Solid(waterline_halo));
        wave_layer.layer(Layer::new(cover_rect), halo_fill, Some(halo_mask));
    }

    let mut line_mask = Frame::new(frame.dpi, frame.time);
    let dot_r = waterline_w * 0.5;
    for seg in front_pts.windows(2) {
        let [x0, y0] = seg[0];
        let [x1, y1] = seg[1];
        let dist = (x1 - x0).hypot(y1 - y0);
        let steps = ((dist / (waterline_w * 0.45).max(0.5)).ceil() as usize).clamp(1, 10);
        for s in 0..=steps {
            let t = s as f32 / steps as f32;
            let px = x0 + (x1 - x0) * t;
            let py = y0 + (y1 - y0) * t;
            line_mask.ellipse(
                Rect::new(px - dot_r, py - dot_r, waterline_w, waterline_w),
                Paint::Solid(mask_color),
            );
        }
    }
    let mut line_fill = Frame::new(frame.dpi, frame.time);
    line_fill.quad(cover_rect, 0.0, Paint::Solid(waterline_color));
    wave_layer.layer(Layer::new(cover_rect), line_fill, Some(line_mask));

    let mut mask = Frame::new(frame.dpi, frame.time);
    mask.quad(cover_rect, r, Paint::Solid(colors.foreground));
    frame.layer(Layer::new(cover_rect), wave_layer, Some(mask));
}

/// 沿圆角轮廓自顶部中点顺时针描绘强调色细线与细外晕（无底轨）。
pub fn draw_cover_progress_line(
    frame: &mut Frame<'_>,
    cover_rect: Rect,
    radius: f32,
    progress: f32,
    compact: bool,
    skin: &Skin,
) {
    draw_cover_progress_line_adaptive(frame, cover_rect, radius, progress, compact, None, skin);
}

/// 同 `draw_cover_progress_line`，结合封面亮度自适应 HCT 强调色并叠轻柔反色对比护边，
/// 确保在纯白、纯黑及明暗拼接封面上均清晰锐利。
pub fn draw_cover_progress_line_adaptive(
    frame: &mut Frame<'_>,
    cover_rect: Rect,
    radius: f32,
    progress: f32,
    compact: bool,
    cover_luminance: Option<f64>,
    skin: &Skin,
) {
    let p = sanitize_unit(progress);
    if p <= 0.001 || !rect_is_valid(cover_rect) || cover_rect.w <= 1.0 || cover_rect.h <= 1.0 {
        return;
    }

    let line_w = (if compact {
        skin.radius.border_width_dip * 1.75
    } else {
        skin.radius.focus_border_width_dip
    })
    .min(cover_rect.w.min(cover_rect.h) * 0.5)
    .max(1.0);
    let accent = skin.adaptive_indicator_accent(cover_luminance, 3.5);

    if !skin.high_contrast {
        let glow_w = (line_w * 2.2).min(cover_rect.w.min(cover_rect.h) * 0.5);
        let glow_segments = decompose_rounded_rect_progress(cover_rect, radius, p, glow_w);
        let glow_alpha = skin.bloom.hover_glow_alpha.max(skin.colors.ring[3] / 2);
        if glow_alpha > 0 {
            let blur = skin.spacing.xs_dip;
            let pad = blur * 2.0;
            let bounds = Rect::new(
                cover_rect.x - pad,
                cover_rect.y - pad,
                cover_rect.w + pad * 2.0,
                cover_rect.h + pad * 2.0,
            );
            let mut glow_frame = Frame::new(frame.dpi, frame.time);
            emit_perimeter_segments(
                &mut glow_frame,
                &glow_segments,
                glow_w,
                with_alpha(accent, 255),
            );
            frame.effect(
                Layer {
                    bounds,
                    opacity: f32::from(glow_alpha) / 255.0,
                    blend: Blend::Over,
                },
                glow_frame,
                None,
                Effect::Blur {
                    source: EffectSource::Layer,
                    radius_dip: blur,
                },
            );
        }

        // 轻柔反色对比护边，保障纯白/纯黑或明暗拼接封面上边缘进度线锐利清晰。
        let halo_w = (line_w + 1.4).min(cover_rect.w.min(cover_rect.h) * 0.5);
        let halo_color = skin.adaptive_contrast_halo(accent);
        let halo_segments = decompose_rounded_rect_progress(cover_rect, radius, p, halo_w);
        let mut halo_frame = Frame::new(frame.dpi, frame.time);
        emit_perimeter_segments(
            &mut halo_frame,
            &halo_segments,
            halo_w,
            with_alpha(halo_color, 255),
        );
        frame.layer(
            Layer {
                bounds: cover_rect,
                opacity: f32::from(halo_color[3]) / 255.0,
                blend: Blend::Over,
            },
            halo_frame,
            None,
        );
    }

    let segments = decompose_rounded_rect_progress(cover_rect, radius, p, line_w);
    if accent[3] < 255 {
        let mut line_frame = Frame::new(frame.dpi, frame.time);
        emit_perimeter_segments(&mut line_frame, &segments, line_w, with_alpha(accent, 255));
        frame.layer(
            Layer {
                bounds: cover_rect,
                opacity: f32::from(accent[3]) / 255.0,
                blend: Blend::Over,
            },
            line_frame,
            None,
        );
    } else {
        emit_perimeter_segments(frame, &segments, line_w, accent);
    }
}

fn scrim_colors(skin: &Skin) -> (Color, Color) {
    if skin.high_contrast {
        (skin.colors.background, skin.colors.foreground)
    } else if skin.is_dark {
        (
            with_alpha(skin.colors.background, 128),
            skin.colors.foreground,
        )
    } else {
        // 浅色皮肤下也保持克制半透暗罩 + 亮图标，避免罩成乳白灰雾。
        (
            with_alpha(skin.colors.foreground, 128),
            skin.colors.background,
        )
    }
}

/// 暂停遮罩：克制半透暗罩 + 居中播放三角形（提示点击继续播放）。
pub fn draw_pause_scrim(frame: &mut Frame<'_>, cover_rect: Rect, radius: f32, skin: &Skin) {
    if !rect_is_valid(cover_rect) {
        return;
    }
    let r = clamp_radius(cover_rect, radius);
    let (scrim, icon_color) = scrim_colors(skin);
    frame.quad(cover_rect, r, Paint::Solid(scrim));
    draw_play_triangle(frame, cover_rect, icon_color, skin);
}

/// 默认悬停反馈叠加层：语义遮罩 + 播放/暂停状态图标。
pub fn draw_hover_off_overlay(
    frame: &mut Frame<'_>,
    cover_rect: Rect,
    radius: f32,
    playing: bool,
    skin: &Skin,
) {
    if !rect_is_valid(cover_rect) {
        return;
    }
    let r = clamp_radius(cover_rect, radius);
    let (scrim, icon_color) = scrim_colors(skin);
    frame.quad(cover_rect, r, Paint::Solid(scrim));
    if playing {
        draw_pause_bars(frame, cover_rect, icon_color, skin);
    } else {
        draw_play_triangle(frame, cover_rect, icon_color, skin);
    }
}

fn no_media_note_rect(rect: Rect, icon_dip: f32) -> Option<Rect> {
    if !rect_is_valid(rect) {
        return None;
    }
    let max_side = rect.w.min(rect.h);
    let min_side = 1.0_f32.min(max_side);
    let raw = if icon_dip.is_finite() { icon_dip } else { 20.0 };
    let side = raw.clamp(min_side, max_side);
    Some(Rect::new(
        rect.x + (rect.w - side) * 0.5,
        rect.y + (rect.h - side) * 0.5,
        side,
        side,
    ))
}

/// 无媒体音符占位：无底框、无模糊，居中绘制高 DPI 锐利矢量音符图标。
pub fn draw_no_media_note<'a>(
    frame: &mut Frame<'a>,
    rect: Rect,
    icon: Option<&'a Image>,
    icon_dip: f32,
) {
    let Some(icon_rect) = no_media_note_rect(rect, icon_dip) else {
        return;
    };
    let Some(img) = icon else {
        return;
    };
    frame.quad(icon_rect, 0.0, Paint::Image(img));
}

fn clamp_radius(rect: Rect, radius: f32) -> f32 {
    if !radius.is_finite() {
        return 0.0;
    }
    radius.clamp(0.0, rect.w.min(rect.h) * 0.5)
}

fn emit_wave_fill<'a>(
    frame: &mut Frame<'a>,
    cover_rect: Rect,
    points: &[[f32; 2]],
    bottom: f32,
    mask_color: Color,
    paint: Paint<'a>,
) {
    let mut mask = Frame::new(frame.dpi, frame.time);
    let seg_count = points.len().saturating_sub(1);
    for (i, seg) in points.windows(2).enumerate() {
        let [x0, y0] = seg[0];
        let [x1, y1] = seg[1];
        let w = (x1 - x0) + if i + 1 == seg_count { 0.0 } else { 0.6 };
        let y = (y0 + y1) * 0.5;
        let h = (bottom - y).max(0.0);
        if h > 0.0 && w > 0.0 {
            mask.quad(Rect::new(x0, y, w, h), 0.0, Paint::Solid(mask_color));
        }
    }
    let mut fill = Frame::new(frame.dpi, frame.time);
    fill.quad(cover_rect, 0.0, paint);
    frame.layer(Layer::new(cover_rect), fill, Some(mask));
}

fn sample_wave_points(
    rect: Rect,
    progress: f32,
    playing: bool,
    phase: f32,
    samples: usize,
) -> (Vec<[f32; 2]>, Vec<[f32; 2]>) {
    let p = sanitize_unit(progress);
    let n = samples.max(2);
    let base_y = rect.y + rect.h * (1.0 - p);
    let amp = (rect.h * 0.055).clamp(1.2, 4.5);
    let active_phase = if playing && phase.is_finite() && p > 0.001 {
        phase * TAU * WATER_SPEED_HZ + WATER_PHASE_BASE
    } else {
        WATER_PHASE_BASE
    };
    let back_phase = active_phase + WATER_BACK_PHASE_OFFSET;

    let build = |calc_y: &dyn Fn(f32) -> f32| -> Vec<[f32; 2]> {
        (0..=n)
            .map(|i| {
                let u = i as f32 / n as f32;
                let x = rect.x + rect.w * u;
                [x, calc_y(u).clamp(rect.y, rect.y + rect.h)]
            })
            .collect()
    };

    let back = build(&|u| base_y - amp * 0.35 + amp * 0.85 * (u * TAU * 1.35 + back_phase).sin());
    let front = build(&|u| base_y + amp * (u * TAU * 1.15 + active_phase).sin());
    (back, front)
}

fn decompose_rounded_rect_progress(
    rect: Rect,
    radius: f32,
    progress: f32,
    line_w: f32,
) -> PerimeterSegments {
    let mut out = PerimeterSegments::default();
    let p = sanitize_unit(progress);
    if p <= 0.001 || !rect_is_valid(rect) {
        return out;
    }

    let half_w = line_w * 0.5;
    let x0 = rect.x + half_w;
    let y0 = rect.y + half_w;
    let inner_w = (rect.w - line_w).max(0.0);
    let inner_h = (rect.h - line_w).max(0.0);
    let x1 = x0 + inner_w;
    let y1 = y0 + inner_h;
    let cx = x0 + inner_w * 0.5;
    let outer_r = clamp_radius(rect, radius);
    let r = (outer_r - half_w).max(0.0).min(inner_w.min(inner_h) * 0.5);
    let arc_box_d = (r + half_w) * 2.0;

    let top_half = (inner_w * 0.5 - r).max(0.0);
    let horiz = (inner_w - 2.0 * r).max(0.0);
    let vert = (inner_h - 2.0 * r).max(0.0);
    let arc_len = FRAC_PI_2 * r;
    let perimeter = top_half * 2.0 + horiz + vert * 2.0 + arc_len * 4.0;
    if perimeter <= 1e-4 {
        return out;
    }

    let mut remaining = perimeter * p;
    let push_h = |remaining: &mut f32, out: &mut PerimeterSegments, ax: f32, bx: f32, y: f32| {
        let len = (bx - ax).abs();
        if *remaining <= 1e-4 || len <= 1e-4 {
            return;
        }
        let draw_len = remaining.min(len);
        let (left, w) = if bx >= ax {
            (ax - half_w, draw_len + line_w)
        } else {
            (ax - draw_len - half_w, draw_len + line_w)
        };
        out.straights.push(Rect::new(left, y - half_w, w, line_w));
        *remaining = (*remaining - len).max(0.0);
    };
    let push_v = |remaining: &mut f32, out: &mut PerimeterSegments, x: f32, ay: f32, by: f32| {
        let len = (by - ay).abs();
        if *remaining <= 1e-4 || len <= 1e-4 {
            return;
        }
        let draw_len = remaining.min(len);
        let (top, h) = if by >= ay {
            (ay - half_w, draw_len + line_w)
        } else {
            (ay - draw_len - half_w, draw_len + line_w)
        };
        out.straights.push(Rect::new(x - half_w, top, line_w, h));
        *remaining = (*remaining - len).max(0.0);
    };
    let push_arc =
        |remaining: &mut f32, out: &mut PerimeterSegments, acx: f32, acy: f32, start: f32| {
            if *remaining <= 1e-4 || arc_len <= 1e-4 {
                return;
            }
            let frac = (*remaining / arc_len).min(1.0);
            out.arcs.push(ArcSegment {
                bounds: Rect::new(acx - (r + half_w), acy - (r + half_w), arc_box_d, arc_box_d),
                start,
                sweep: frac * FRAC_PI_2,
            });
            *remaining = (*remaining - arc_len).max(0.0);
        };

    // 自顶部中点顺时针遍历 4 条直边与 4 个圆角弧。
    push_h(&mut remaining, &mut out, cx, x1 - r, y0);
    push_arc(&mut remaining, &mut out, x1 - r, y0 + r, -FRAC_PI_2);
    push_v(&mut remaining, &mut out, x1, y0 + r, y1 - r);
    push_arc(&mut remaining, &mut out, x1 - r, y1 - r, 0.0);
    push_h(&mut remaining, &mut out, x1 - r, x0 + r, y1);
    push_arc(&mut remaining, &mut out, x0 + r, y1 - r, FRAC_PI_2);
    push_v(&mut remaining, &mut out, x0, y1 - r, y0 + r);
    push_arc(&mut remaining, &mut out, x0 + r, y0 + r, PI);
    push_h(&mut remaining, &mut out, x0 + r, cx, y0);

    out
}

fn emit_perimeter_segments(
    frame: &mut Frame<'_>,
    segments: &PerimeterSegments,
    line_w: f32,
    color: Color,
) {
    let cap_r = line_w * 0.5;
    for &seg in &segments.straights {
        frame.quad(seg, cap_r, Paint::Solid(color));
    }
    for arc in &segments.arcs {
        frame.shape(
            arc.bounds,
            Shape::Arc {
                width_dip: line_w,
                start: arc.start,
                sweep: arc.sweep,
                round: true,
            },
            Paint::Solid(color),
        );
    }
}

fn pause_bar_rects(rect: Rect, skin: &Skin) -> ([Rect; 2], f32) {
    let side = rect.w.min(rect.h);
    let max_bar_h = (skin.spacing.xl_dip + skin.spacing.sm_dip).min(side);
    let min_bar_h = skin.spacing.sm_dip.min(max_bar_h);
    let bar_h = (side * 0.36).clamp(min_bar_h, max_bar_h);
    let min_bar_w = (skin.spacing.xxs_dip + skin.radius.border_width_dip).min(side * 0.3);
    let bar_w = (bar_h * 0.26).max(min_bar_w);
    let gap = bar_w * 1.1;
    let bar_r = (bar_w * 0.45).min(skin.radius.sm_dip);
    let cx = rect.x + rect.w * 0.5;
    let top = rect.y + (rect.h - bar_h) * 0.5;
    (
        [
            Rect::new(cx - gap * 0.5 - bar_w, top, bar_w, bar_h),
            Rect::new(cx + gap * 0.5, top, bar_w, bar_h),
        ],
        bar_r,
    )
}

fn draw_pause_bars(frame: &mut Frame<'_>, rect: Rect, color: Color, skin: &Skin) {
    let (bars, bar_r) = pause_bar_rects(rect, skin);
    for bar in bars {
        frame.quad(bar, bar_r, Paint::Solid(color));
    }
}

fn play_triangle_strip_rects(rect: Rect, skin: &Skin) -> (Vec<Rect>, f32) {
    let side = rect.w.min(rect.h);
    let max_tri_h = (skin.spacing.xl_dip + skin.spacing.sm_dip).min(side);
    let min_tri_h = skin.spacing.sm_dip.min(max_tri_h);
    let tri_h = (side * 0.38).clamp(min_tri_h, max_tri_h);
    let tri_w = tri_h * 0.86;
    let cx = rect.x + rect.w * 0.5 + tri_w * 0.08;
    let cy = rect.y + rect.h * 0.5;
    let left = cx - tri_w * 0.5;
    let top = cy - tri_h * 0.5;
    let row_h = tri_h / PLAY_TRIANGLE_ROWS as f32;
    let cap_r = (row_h * 0.5).min(skin.radius.sm_dip);
    let mut strips = Vec::with_capacity(PLAY_TRIANGLE_ROWS);
    for i in 0..PLAY_TRIANGLE_ROWS {
        let mid_u = (i as f32 + 0.5) / PLAY_TRIANGLE_ROWS as f32;
        let taper = 1.0 - (mid_u - 0.5).abs() * 2.0;
        let w = (tri_w * taper).max(row_h * 0.75);
        let y = top + row_h * i as f32;
        let h = if i + 1 == PLAY_TRIANGLE_ROWS {
            row_h
        } else {
            row_h + 0.5
        };
        strips.push(Rect::new(left, y, w, h));
    }
    (strips, cap_r)
}

fn draw_play_triangle(frame: &mut Frame<'_>, rect: Rect, color: Color, skin: &Skin) {
    let (strips, cap_r) = play_triangle_strip_rects(rect, skin);
    // 不透明水平条带遮罩 + 单次填充，避免半透明前景色在接缝处重影。
    let mask_color = with_alpha(skin.colors.foreground, 255);
    let mut mask = Frame::new(frame.dpi, frame.time);
    for strip in strips {
        mask.quad(strip, cap_r, Paint::Solid(mask_color));
    }
    let mut fill = Frame::new(frame.dpi, frame.time);
    fill.quad(rect, 0.0, Paint::Solid(color));
    frame.layer(Layer::new(rect), fill, Some(mask));
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use af_skin::BuiltinSkinId;

    use super::*;

    #[test]
    fn wave_points_freeze_when_paused_and_stay_inside_rect() {
        let rect = Rect::new(10.0, 20.0, 64.0, 64.0);
        let (back_a, front_a) = sample_wave_points(rect, 0.5, false, 0.2, 24);
        let (back_b, front_b) = sample_wave_points(rect, 0.5, false, 3.7, 24);
        assert_eq!(back_a, back_b);
        assert_eq!(front_a, front_b);

        let (_, front_play_a) = sample_wave_points(rect, 0.5, true, 0.2, 24);
        let (_, front_play_b) = sample_wave_points(rect, 0.5, true, 0.7, 24);
        assert_ne!(front_play_a, front_play_b);

        for &[x, y] in front_play_b.iter().chain(back_a.iter()) {
            assert!(x >= rect.x - 1e-4 && x <= rect.x + rect.w + 1e-4);
            assert!(y >= rect.y - 1e-4 && y <= rect.y + rect.h + 1e-4);
        }
    }

    #[test]
    fn rounded_rect_progress_decomposes_clockwise_from_top_mid() {
        let rect = Rect::new(0.0, 0.0, 80.0, 80.0);
        assert!(
            decompose_rounded_rect_progress(rect, 12.0, 0.0, 2.0)
                .straights
                .is_empty()
        );

        let quarter = decompose_rounded_rect_progress(rect, 12.0, 0.25, 2.0);
        assert!(!quarter.straights.is_empty());
        assert!(!quarter.arcs.is_empty());
        // 首段从顶部中点向右延伸。
        let first = quarter.straights[0];
        assert!(first.x >= 38.0 && first.x <= 40.0);
        assert!(first.y.abs() < 0.01);

        let full = decompose_rounded_rect_progress(rect, 12.0, 1.0, 2.0);
        assert_eq!(full.arcs.len(), 4);
        assert_eq!(full.straights.len(), 5);

        let zero_radius = decompose_rounded_rect_progress(rect, 0.0, 1.0, 2.0);
        assert!(zero_radius.arcs.is_empty());
        assert_eq!(zero_radius.straights.len(), 5);

        let pill = decompose_rounded_rect_progress(rect, 40.0, 1.0, 2.0);
        assert_eq!(pill.arcs.len(), 4);
        assert!(pill.straights.is_empty());
    }

    fn assert_rect_inside(child: Rect, parent: Rect) {
        assert!(
            [child.x, child.y, child.w, child.h]
                .into_iter()
                .all(f32::is_finite),
            "non-finite child rect: {child:?}"
        );
        assert!(
            child.w > 0.0 && child.h > 0.0,
            "empty child rect: {child:?}"
        );
        assert!(
            child.x >= parent.x - 1e-3 && child.x + child.w <= parent.x + parent.w + 1e-3,
            "child {child:?} exceeds horizontal bounds of {parent:?}"
        );
        assert!(
            child.y >= parent.y - 1e-3 && child.y + child.h <= parent.y + parent.h + 1e-3,
            "child {child:?} exceeds vertical bounds of {parent:?}"
        );
    }

    #[test]
    fn cover_helpers_preserve_geometry_invariants_across_skins_and_degenerate_rects() {
        let skins = [
            Skin::builtin(BuiltinSkinId::DarkFrosted),
            Skin::builtin(BuiltinSkinId::LightMinimal),
            Skin::builtin(BuiltinSkinId::HighContrast),
        ];
        let rect = Rect::new(12.0, 12.0, 60.0, 60.0);
        let empty = Rect::new(0.0, 0.0, 0.0, 0.0);

        for skin in &skins {
            let (scrim, icon_color) = scrim_colors(skin);
            if skin.high_contrast {
                assert_eq!(scrim, skin.colors.background);
                assert_eq!(icon_color, skin.colors.foreground);
            } else {
                assert_eq!(scrim[3], 128);
                assert_ne!(&scrim[..3], &icon_color[..3]);
            }

            let line_w = skin.radius.focus_border_width_dip.max(1.0);
            let segs = decompose_rounded_rect_progress(rect, 10.0, 0.65, line_w);
            assert!(!segs.straights.is_empty() && !segs.arcs.is_empty());
            for &seg in &segs.straights {
                assert_rect_inside(seg, rect);
            }
            for arc in &segs.arcs {
                assert_rect_inside(arc.bounds, rect);
                assert!(arc.sweep.is_finite() && arc.sweep > 0.0);
            }

            let empty_segs = decompose_rounded_rect_progress(empty, 10.0, 0.65, line_w);
            assert!(empty_segs.straights.is_empty() && empty_segs.arcs.is_empty());

            let (bars, bar_r) = pause_bar_rects(rect, skin);
            assert!(bar_r.is_finite() && bar_r >= 0.0);
            assert_rect_inside(bars[0], rect);
            assert_rect_inside(bars[1], rect);
            assert!(bars[0].x + bars[0].w < bars[1].x);

            let (strips, cap_r) = play_triangle_strip_rects(rect, skin);
            assert_eq!(strips.len(), PLAY_TRIANGLE_ROWS);
            assert!(cap_r.is_finite() && cap_r >= 0.0);
            for strip in strips {
                assert_rect_inside(strip, rect);
            }

            let note = no_media_note_rect(rect, 22.0).expect("valid note rect");
            assert_rect_inside(note, rect);
            assert_eq!(note.w, 22.0);
            assert_eq!(note.h, 22.0);
            assert!(no_media_note_rect(empty, 22.0).is_none());

            let mut frame = Frame::new(96, Duration::ZERO);
            draw_cover_progress_fill(&mut frame, rect, 10.0, 0.42, true, 1.2, skin);
            draw_cover_progress_fill(&mut frame, rect, 10.0, 0.0, false, 1.2, skin);
            draw_cover_progress_line(&mut frame, rect, 10.0, 0.65, false, skin);
            draw_cover_progress_line(&mut frame, rect, 8.0, 0.65, true, skin);
            draw_pause_scrim(&mut frame, rect, 10.0, skin);
            draw_hover_off_overlay(&mut frame, rect, 10.0, true, skin);
            draw_hover_off_overlay(&mut frame, rect, 10.0, false, skin);
            draw_no_media_note(&mut frame, rect, None, 22.0);

            draw_cover_progress_fill(&mut frame, empty, 10.0, 0.5, true, 0.0, skin);
            draw_cover_progress_line(&mut frame, empty, 10.0, 0.5, true, skin);
            draw_pause_scrim(&mut frame, empty, 10.0, skin);
            draw_hover_off_overlay(&mut frame, empty, 10.0, false, skin);
            draw_no_media_note(&mut frame, empty, None, 22.0);
        }
    }

    #[test]
    fn no_media_note_handles_subpixel_and_nan_dimensions_without_panic() {
        let mut frame = Frame::new(96, Duration::ZERO);
        let subpixel = Rect::new(4.0, 8.0, 0.5, 0.5);
        let sub_rect = no_media_note_rect(subpixel, 22.0).expect("subpixel note rect");
        assert_rect_inside(sub_rect, subpixel);
        assert_eq!(sub_rect.w, 0.5);
        assert_eq!(sub_rect.h, 0.5);
        draw_no_media_note(&mut frame, subpixel, None, 22.0);
        draw_no_media_note(&mut frame, subpixel, None, 0.25);

        let nan_rect = Rect::new(0.0, 0.0, f32::NAN, f32::NAN);
        assert!(no_media_note_rect(nan_rect, 20.0).is_none());
        draw_no_media_note(&mut frame, nan_rect, None, 20.0);

        let valid = Rect::new(10.0, 10.0, 40.0, 40.0);
        let fallback = no_media_note_rect(valid, f32::NAN).expect("nan icon_dip falls back");
        assert_rect_inside(fallback, valid);
        assert_eq!(fallback.w, 20.0);
        draw_no_media_note(&mut frame, valid, None, f32::NAN);
    }
}
