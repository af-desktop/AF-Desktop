//! Step 3 桌面媒体卡进度条、封面流光底纹、迷你频谱与沉浸模式的结构/像素门禁探针。

use std::time::Duration;

use af_motion::MotionPolicy;
use af_render::{FontFamily, Frame, Rect as DipRect, offscreen};
use af_skin::{BuiltinSkinId, IconId};
use af_widgets::{ButtonMotion, LyricView, SpectrumColorMode, SpectrumKind};

use super::{
    EXPORT_DPI, EXPORT_SCALE, GateCtx, RenderedImage, dark_prefs, dark_prefs_with,
    lit_scanline_rows_in_roi,
};
use crate::native::{
    design_lab::{COVER_PX, FROZEN_EXPORT_PLAYBACK_MS, MockDataPreset, mock_track},
    desktop_card::{
        AmbientCoverGlowVisuals, CONTROL_COUNT, CardContent, ControlVisuals, LYRICS_HEIGHT_DIP,
        LYRICS_WIDTH_DIP, MiniSpectrumVisuals, ProgressBarVisuals, ProgressDisplayMode,
        SnappedEdges, compute_layout_at, desktop_lyric_style, draw_card_into,
        rasterize_control_icons, rasterize_placeholder_icon,
    },
    preferences::Preferences,
};

fn rect_to_px_roi(r: DipRect) -> [u32; 4] {
    [
        (r.x.max(0.0) * EXPORT_SCALE).floor() as u32,
        (r.y.max(0.0) * EXPORT_SCALE).floor() as u32,
        (r.w.max(0.0) * EXPORT_SCALE).ceil() as u32,
        (r.h.max(0.0) * EXPORT_SCALE).ceil() as u32,
    ]
}

fn diff_in_roi(a: &RenderedImage, b: &RenderedImage, roi: [u32; 4], ch_threshold: u8) -> usize {
    let [rx, ry, rw, rh] = roi;
    let [w, h] = a.size_px;
    let x1 = (rx + rw).min(w);
    let y1 = (ry + rh).min(h);
    let mut changed = 0_usize;
    for y in ry.min(h)..y1 {
        for x in rx.min(w)..x1 {
            let idx = (y * w + x) as usize * 4;
            let diff = (0..4).any(|c| a.pixels[idx + c].abs_diff(b.pixels[idx + c]) > ch_threshold);
            if diff {
                changed += 1;
            }
        }
    }
    changed
}

fn count_spectrum_peaks_in_roi(img: &RenderedImage, bg: &RenderedImage, roi: [u32; 4]) -> usize {
    let [rx, ry, rw, rh] = roi;
    let [w, h] = img.size_px;
    let row = (ry + (rh * 3) / 4).min(h.saturating_sub(1)) as usize;
    let x0 = rx.min(w) as usize;
    let x1 = (rx + rw).min(w) as usize;
    let mut peaks = 0_usize;
    let mut in_peak = false;
    for x in x0..x1 {
        let idx = (row * w as usize + x) * 4;
        let lit = (0..3).any(|c| img.pixels[idx + c].abs_diff(bg.pixels[idx + c]) > 18);
        if lit && !in_peak {
            peaks += 1;
        }
        in_peak = lit;
    }
    peaks
}

#[derive(Clone)]
struct Step3RenderOpts {
    light: bool,
    high_contrast: bool,
    system_transparency: bool,
    ambient_enabled: bool,
    crossfade_t: f32,
    use_second_cover: bool,
    progress: ProgressBarVisuals,
    mini_spectrum: bool,
    spectrum_playing: bool,
    chrome_alpha: f32,
    text_scale_pct: u8,
}

impl Default for Step3RenderOpts {
    fn default() -> Self {
        Self {
            light: false,
            high_contrast: false,
            system_transparency: true,
            ambient_enabled: false,
            crossfade_t: 1.0,
            use_second_cover: false,
            progress: ProgressBarVisuals {
                mode: ProgressDisplayMode::Seekable {
                    position_ms: 84_000,
                    duration_ms: 225_000,
                },
                ..Default::default()
            },
            mini_spectrum: false,
            spectrum_playing: true,
            chrome_alpha: 1.0,
            text_scale_pct: 100,
        }
    }
}

fn render_step3_card(
    ctx: &mut GateCtx<'_>,
    opts: &Step3RenderOpts,
) -> Result<RenderedImage, String> {
    let mut prefs: Preferences = if opts.light {
        let mut p = dark_prefs();
        p.appearance.theme = "af-light".into();
        p.system_light = true;
        p
    } else if opts.high_contrast {
        dark_prefs_with(|p| {
            p.appearance.theme = BuiltinSkinId::HighContrast.as_str().into();
            p.system_contrast = Some(([0, 0, 0], [255, 255, 255]));
        })
    } else {
        dark_prefs()
    };
    prefs.system_transparency = opts.system_transparency;
    prefs.appearance.text_scale_percent = opts.text_scale_pct;
    let skin = prefs.resolve_desktop_card_skin("media_card", "primary", None);

    let w_px = (LYRICS_WIDTH_DIP * EXPORT_SCALE).round() as u32;
    let h_px = (LYRICS_HEIGHT_DIP * EXPORT_SCALE).round() as u32;
    let layout = compute_layout_at(
        [0.0, 0.0],
        [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
        true,
        &skin,
    );

    let dark_bytes = &ctx.fixtures.dark_cover_bytes;
    let light_bytes = &ctx.fixtures.light_cover_bytes;
    let cur_bytes = if opts.use_second_cover {
        light_bytes
    } else {
        dark_bytes
    };
    let prev_bytes = if opts.use_second_cover {
        dark_bytes
    } else {
        light_bytes
    };
    let cur_img = ctx
        .renderer
        .image(ctx.device, ctx.queue, [COVER_PX, COVER_PX], cur_bytes)?;
    let prev_img = ctx
        .renderer
        .image(ctx.device, ctx.queue, [COVER_PX, COVER_PX], prev_bytes)?;
    let cover_seed = Preferences::dominant_cover_seed(cur_bytes);
    let cover_lum = af_skin::average_luminance(cur_bytes);

    let mut lyrics = LyricView::new(desktop_lyric_style(&skin, &prefs.media_bar));
    lyrics.set_policy(if skin.high_contrast {
        MotionPolicy::Reduced
    } else {
        MotionPolicy::Standard
    });
    lyrics.set_document(Some(ctx.fixtures.traditional_lyrics.clone()), "");
    if let Some(lr) = layout.lyrics_rect {
        lyrics.update(
            ctx.fonts,
            &skin,
            lr,
            FROZEN_EXPORT_PLAYBACK_MS,
            true,
            0.0,
            FontFamily::Named(&skin.typography.sans_family),
        );
    }

    let controls = ControlVisuals {
        icons: [
            IconId::Previous,
            IconId::Pause,
            IconId::Next,
            IconId::AppVolume,
        ],
        disabled: [false; CONTROL_COUNT],
        active: [false; CONTROL_COUNT],
        motions: [ButtonMotion::new(MotionPolicy::Reduced); CONTROL_COUNT],
    };
    let icon_images = rasterize_control_icons(
        ctx.renderer,
        ctx.device,
        ctx.queue,
        EXPORT_DPI,
        layout.icon_size_dip,
        &skin,
        &controls,
    );
    let placeholder = rasterize_placeholder_icon(
        ctx.renderer,
        ctx.device,
        ctx.queue,
        EXPORT_DPI,
        layout.cover_rect,
        &skin,
    );
    let levels: [f32; 22] = std::array::from_fn(|i| {
        if opts.spectrum_playing {
            let u = i as f32 / 22.0;
            (0.32 + 0.62 * (u * std::f32::consts::PI * 2.5).sin().abs()).clamp(0.2, 0.96)
        } else {
            0.0
        }
    });
    let track = mock_track(MockDataPreset::Standard);
    let params = CardContent {
        title: track.title,
        artist: track.artist,
        caption: None,
        overlay_opacity: 0.0,
        show_lyrics: true,
        backdrop_active: false,
        snapped_edges: SnappedEdges::default(),
        hovered_lyric_rect: None,
        progress: opts.progress,
        ambient: AmbientCoverGlowVisuals {
            enabled: opts.ambient_enabled,
            system_transparency: opts.system_transparency,
            current_cover: Some((&cur_img, [COVER_PX, COVER_PX])),
            prev_cover: (opts.crossfade_t < 0.999).then_some((&prev_img, [COVER_PX, COVER_PX])),
            crossfade_t: opts.crossfade_t,
            cover_seed,
            cover_luminance: cover_lum,
        },
        mini_spectrum: opts.mini_spectrum.then_some(MiniSpectrumVisuals {
            kind: SpectrumKind::Bars,
            color_mode: SpectrumColorMode::Accent,
            levels: &levels,
            peaks: None,
            playing: opts.spectrum_playing,
            wave_phase: 0.0,
            onset_flux: 0.0,
            siri_shader: None,
        }),
        chrome_alpha: opts.chrome_alpha,
        chrome_offset_y: if opts.chrome_alpha < 0.01 { 4.0 } else { 0.0 },
        controls: &controls,
    };

    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    draw_card_into(
        &mut frame,
        &layout,
        &skin,
        &params,
        Some(&cur_img),
        &icon_images,
        &lyrics,
        placeholder.as_ref(),
    );
    let target = offscreen::try_target(ctx.device, [w_px, h_px])?;
    let encoder = ctx
        .renderer
        .encode(ctx.device, ctx.queue, &target, &frame, ctx.fonts)?;
    let mut pixels = offscreen::read(ctx.device, ctx.queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    Ok(RenderedImage {
        size_px: [w_px, h_px],
        pixels,
    })
}

pub(super) fn run_desktop_card_step3_gates(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    let dark_skin = dark_prefs().resolve_desktop_card_skin("media_card", "primary", None);
    let layout = compute_layout_at(
        [0.0, 0.0],
        [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
        true,
        &dark_skin,
    );

    // 1) Progress bar visible (Hidden vs Seekable) + structural non-overlap assertion.
    let prog_hidden = render_step3_card(
        ctx,
        &Step3RenderOpts {
            progress: ProgressBarVisuals::default(),
            ..Default::default()
        },
    )?;
    let prog_rest = render_step3_card(ctx, &Step3RenderOpts::default())?;
    let prog_roi = rect_to_px_roi(layout.progress_row_rect);
    let prog_diff = diff_in_roi(&prog_hidden, &prog_rest, prog_roi, 6);
    ctx.summary.toggle_checks += 1;
    let lrc = layout.lyrics_rect.expect("lyrics rect");
    if prog_diff < 80
        || lrc.y + lrc.h > layout.progress_row_rect.y
        || layout.progress_row_rect.y + layout.progress_row_rect.h > layout.control_bar_rect.y
    {
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:card_progress_bar_visible:diff={prog_diff}"
        ));
    }

    // 2) Progress bar hover expansion (2.5 -> 4.5 DIP + thumb + hover preview pill).
    let prog_hover = render_step3_card(
        ctx,
        &Step3RenderOpts {
            progress: ProgressBarVisuals {
                mode: ProgressDisplayMode::Seekable {
                    position_ms: 84_000,
                    duration_ms: 225_000,
                },
                hover_t: 1.0,
                hover_ratio: Some(0.55),
                ..Default::default()
            },
            ..Default::default()
        },
    )?;
    let expand_roi = rect_to_px_roi(DipRect::new(
        layout.content.x,
        layout.progress_row_rect.y - 26.0,
        layout.content.w,
        layout.progress_row_rect.h + 26.0,
    ));
    let lit_rest = lit_scanline_rows_in_roi(&prog_rest, &prog_hidden, expand_roi, 6);
    let lit_hover = lit_scanline_rows_in_roi(&prog_hover, &prog_hidden, expand_roi, 6);
    ctx.summary.toggle_checks += 1;
    if lit_hover <= lit_rest + 12 {
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:card_progress_bar_hover_expand:rest_rows={lit_rest},hover_rows={lit_hover}"
        ));
    }

    // 3) Ambient cover glow (dark & light) + safe degradation (high_contrast & no transparency).
    let amb_dark_off = render_step3_card(ctx, &Step3RenderOpts::default())?;
    let amb_dark_on = render_step3_card(
        ctx,
        &Step3RenderOpts {
            ambient_enabled: true,
            ..Default::default()
        },
    )?;
    ctx.check_toggle(
        "card_ambient_cover_glow_dark",
        &amb_dark_off,
        &amb_dark_on,
        200,
    );

    let amb_light_off = render_step3_card(
        ctx,
        &Step3RenderOpts {
            light: true,
            ..Default::default()
        },
    )?;
    let amb_light_on = render_step3_card(
        ctx,
        &Step3RenderOpts {
            light: true,
            ambient_enabled: true,
            ..Default::default()
        },
    )?;
    ctx.check_toggle(
        "card_ambient_cover_glow_light",
        &amb_light_off,
        &amb_light_on,
        200,
    );

    let hc_off = render_step3_card(
        ctx,
        &Step3RenderOpts {
            high_contrast: true,
            ambient_enabled: false,
            ..Default::default()
        },
    )?;
    let hc_on = render_step3_card(
        ctx,
        &Step3RenderOpts {
            high_contrast: true,
            ambient_enabled: true,
            ..Default::default()
        },
    )?;
    let notrans_off = render_step3_card(
        ctx,
        &Step3RenderOpts {
            system_transparency: false,
            ambient_enabled: false,
            ..Default::default()
        },
    )?;
    let notrans_on = render_step3_card(
        ctx,
        &Step3RenderOpts {
            system_transparency: false,
            ambient_enabled: true,
            ..Default::default()
        },
    )?;
    let hc_diff = diff_in_roi(
        &hc_off,
        &hc_on,
        [0, 0, hc_off.size_px[0], hc_off.size_px[1]],
        0,
    );
    let nt_diff = diff_in_roi(
        &notrans_off,
        &notrans_on,
        [0, 0, notrans_off.size_px[0], notrans_off.size_px[1]],
        0,
    );
    ctx.summary.toggle_checks += 1;
    if hc_diff != 0 || nt_diff != 0 {
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:card_ambient_safe_degradation:hc_diff={hc_diff},nt_diff={nt_diff}"
        ));
    }

    // 4) Ambient crossfade midpoint differs from both endpoints.
    let xf_0 = render_step3_card(
        ctx,
        &Step3RenderOpts {
            ambient_enabled: true,
            crossfade_t: 0.0,
            use_second_cover: true,
            ..Default::default()
        },
    )?;
    let xf_mid = render_step3_card(
        ctx,
        &Step3RenderOpts {
            ambient_enabled: true,
            crossfade_t: 0.5,
            use_second_cover: true,
            ..Default::default()
        },
    )?;
    let xf_1 = render_step3_card(
        ctx,
        &Step3RenderOpts {
            ambient_enabled: true,
            crossfade_t: 1.0,
            use_second_cover: true,
            ..Default::default()
        },
    )?;
    let full_roi = [0, 0, xf_0.size_px[0], xf_0.size_px[1]];
    let d0 = diff_in_roi(&xf_0, &xf_mid, full_roi, 3);
    let d1 = diff_in_roi(&xf_mid, &xf_1, full_roi, 3);
    ctx.summary.toggle_checks += 1;
    if d0 < 120 || d1 < 120 {
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:card_ambient_crossfade:d0={d0},d1={d1}"
        ));
    }

    // 5) Mini spectrum structural peak count + 130% zero-overlap check.
    let spec_rect = layout.mini_spectrum_rect.expect("mini spectrum fits");
    let spec_roi = rect_to_px_roi(spec_rect);
    let spec_off = render_step3_card(ctx, &Step3RenderOpts::default())?;
    let spec_on = render_step3_card(
        ctx,
        &Step3RenderOpts {
            mini_spectrum: true,
            spectrum_playing: true,
            ..Default::default()
        },
    )?;
    let spec_paused = render_step3_card(
        ctx,
        &Step3RenderOpts {
            mini_spectrum: true,
            spectrum_playing: false,
            ..Default::default()
        },
    )?;
    let peaks_on = count_spectrum_peaks_in_roi(&spec_on, &spec_off, spec_roi);
    let peaks_paused = count_spectrum_peaks_in_roi(&spec_paused, &spec_off, spec_roi);
    let spec_130 = {
        let mut s = dark_skin.clone();
        s.typography.caption_dip *= 1.3;
        compute_layout_at([0.0, 0.0], [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &s)
    };
    let overlap_130 = spec_130.mini_spectrum_rect.is_some_and(|sr| {
        let last_ctrl = spec_130.control_rects[CONTROL_COUNT - 1];
        sr.x <= last_ctrl.x + last_ctrl.w
            || sr.y < spec_130.control_bar_rect.y
            || sr.y + sr.h > spec_130.control_bar_rect.y + spec_130.control_bar_rect.h
    });
    ctx.summary.toggle_checks += 1;
    if peaks_on < 3 || peaks_paused != 0 || overlap_130 {
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:card_mini_spectrum:peaks_on={peaks_on},peaks_paused={peaks_paused},overlap_130={overlap_130}"
        ));
    }

    // 6) Immersive mode fade: strong diff in bottom chrome, ZERO diff in header/cover.
    let imm_shown = render_step3_card(
        ctx,
        &Step3RenderOpts {
            chrome_alpha: 1.0,
            ..Default::default()
        },
    )?;
    let imm_hidden = render_step3_card(
        ctx,
        &Step3RenderOpts {
            chrome_alpha: 0.0,
            ..Default::default()
        },
    )?;
    let bottom_roi = rect_to_px_roi(DipRect::new(
        layout.content.x,
        layout.progress_row_rect.y,
        layout.content.w,
        layout.control_bar_rect.y + layout.control_bar_rect.h - layout.progress_row_rect.y,
    ));
    let header_roi = rect_to_px_roi(DipRect::new(
        layout.cover_rect.x,
        layout.cover_rect.y,
        layout.cover_rect.w,
        layout.cover_rect.h,
    ));
    let bottom_diff = diff_in_roi(&imm_shown, &imm_hidden, bottom_roi, 8);
    let header_diff = diff_in_roi(&imm_shown, &imm_hidden, header_roi, 0);
    ctx.summary.toggle_checks += 1;
    if bottom_diff < 180 || header_diff != 0 {
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:card_immersive_mode_fade:bottom_diff={bottom_diff},header_diff={header_diff}"
        ));
    }

    Ok(())
}
