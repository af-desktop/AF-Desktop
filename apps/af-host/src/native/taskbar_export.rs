//! `--taskbar-export <dir>` 同管线离屏 PNG 导出（任务栏媒体条 + 栏外悬停控制条 + ToolTip）。

use std::{
    collections::{HashMap, hash_map::Entry},
    io::Write as _,
    path::Path,
    sync::Arc,
    time::Duration,
};

use af_components::{Block, Mode, Unit};
use af_contract::{
    media::{MediaAction, MediaSession, Playback, Timeline, Track},
    settings::HoverControlsMode,
};
use af_lyrics::{Content as LyricsContent, Document as LyricsDocument, Format, Line, Word};
use af_motion::MotionPolicy;
use af_render::{
    Effect, FontFamily, FontSystem, Frame, Image, Layer, Paint, Rect as DipRect, Renderer,
    TextAlign, TextSpec, offscreen,
};
use af_skin::{BuiltinSkinId, Skin, SurfaceMaterial};
use af_widgets::{ButtonMotion, LyricView, MarqueeState, TaskbarLyricTune, ui::LayoutBounds};

use super::{
    controls::{Composition, Frame as ControlFrame, FrameOptions, HitZone, Visible},
    design_lab::{
        BrandCoverTheme, COVER_PX, MockDataPreset, mock_cover_rgba_for_theme, mock_lyrics,
    },
    export_report::DebugReport,
    export_wallpaper::{self, WallpaperTheme},
    hover_bar::{
        HoverAction, HoverCapabilities, HoverLayout, TaskbarEdge, build_hover_bar_scene,
        build_tooltip_element, compute_hover_layout, draw_hover_controls_into, draw_tooltip_into,
        draw_tooltip_lines_into, hover_actions, measure_tooltip_dip, measure_tooltip_lines_dip,
        paint_tooltip_scene, rasterize_hover_icon_pairs, rasterize_hover_icons,
        resolve_adaptive_hover_skin,
    },
    media::{DecodedCover, Song},
    preferences::{Preferences, effective_hover_controls_mode},
    quick_launch::{ExtractedIcon, QUICK_LAUNCH_TOOLTIP_HINT, QuickLaunchVisualFrame},
    render::{MediaDraw, MediaRenderState, QuickLaunchRender, map_text_align},
    visual::export::offscreen_device,
};
use crate::presentation::Rect;

const EXPORT_DPI: u32 = 144;
const SHEET_W_DIP: f32 = 720.0;
const SHEET_H_DIP: f32 = 360.0;
const SHEET1B_W_DIP: f32 = 820.0;
const SHEET1B_H_DIP: f32 = 400.0;
const OOB_SHEET_W_DIP: f32 = 928.0;
const OOB_SHEET_H_DIP: f32 = 286.0;
const LYRIC_BAR_W_DIP: f32 = 340.0;
const BAR_H_DIP: f32 = 44.0;
const NOTE_BAR_W_DIP: f32 = 44.0;
const STRIP_H_DIP: f32 = 48.0;
const NO_COVER_BAR_W_DIP: f32 = 240.0;
const GAP_ABOVE_BAR_DIP: f32 = 8.0;
const TOOLTIP_SAMPLE: &str = "扬声器 (Realtek(R) Audio)";
const QL_TOOLTIP_APP: &str = "网易云音乐";

pub(in crate::native) fn parse_export_args(args: &[String]) -> Result<&str, String> {
    const USAGE: &str = "Usage: --taskbar-export <directory>";
    match args {
        [directory] if !directory.is_empty() && !directory.starts_with("--") => {
            Ok(directory.as_str())
        }
        _ => Err(USAGE.into()),
    }
}

fn default_taskbar_block(unit: Unit) -> Result<Block, String> {
    let bounds = unit
        .spec()
        .bounds(Mode::Taskbar)
        .ok_or_else(|| format!("taskbar bounds unavailable for unit {unit:?}"))?;
    Ok(Block {
        unit,
        visible: true,
        steps: bounds.default,
    })
}

fn default_taskbar_blocks(units: &[Unit]) -> Result<Vec<Block>, String> {
    units.iter().copied().map(default_taskbar_block).collect()
}

fn frame_options_from_prefs(prefs: &Preferences, has_song: bool) -> FrameOptions {
    FrameOptions {
        hide_playback_buttons: effective_hover_controls_mode(prefs.media_bar.hover_controls_mode)
            == HoverControlsMode::External
            && has_song,
        bottom_progress: prefs.media_bar.bottom_progress_bar,
        ..FrameOptions::default()
    }
}

fn taskbar_lyric_tune_from_prefs(prefs: &Preferences) -> TaskbarLyricTune {
    let weight = prefs.appearance.font_weight.clamp(100, 900);
    TaskbarLyricTune {
        max_visible_lines: prefs.media_bar.lyrics_lines.clamp(1, 2),
        show_translation: prefs.media_bar.lyrics_translation,
        show_romanization: prefs.media_bar.lyrics_romanization,
        word_by_word: prefs.media_bar.lyrics_word_by_word,
        simplified: prefs.media_bar.lyrics_simplified,
        align: map_text_align(prefs.media_bar.text_align),
        weight,
        translation_weight: weight.saturating_sub(200).max(400),
        ..TaskbarLyricTune::default()
    }
}

struct RenderedBar {
    image: af_render::Image,
    layout: ControlFrame,
    width_dip: f32,
}

fn bar_rect_to_sheet_dip(origin_dip: [f32; 2], body: Rect, rect: Rect, scale: f32) -> DipRect {
    DipRect::new(
        origin_dip[0] + (rect.x - body.x) as f32 / scale,
        origin_dip[1] + (rect.y - body.y) as f32 / scale,
        rect.w as f32 / scale,
        rect.h as f32 / scale,
    )
}

fn icon_slug(icon: super::controls::Icon) -> &'static str {
    use super::controls::Icon;
    match icon {
        Icon::Previous => "previous",
        Icon::Play => "play",
        Icon::Pause => "pause",
        Icon::Next => "next",
        Icon::OutputDevice => "output_device",
        Icon::InputDevice => "input_device",
        Icon::ApplicationVolume => "app_volume",
        Icon::Queue => "queue",
        Icon::QuickLaunch => "quick_launch",
    }
}

fn hover_action_slug(action: HoverAction) -> &'static str {
    match action {
        HoverAction::Previous => "previous",
        HoverAction::PlayPause => "play_pause",
        HoverAction::Next => "next",
        HoverAction::OutputDevice => "output_device",
        HoverAction::InputDevice => "input_device",
        HoverAction::AppVolume => "app_volume",
        HoverAction::Queue => "queue",
    }
}

fn push_control_frame_regions(
    report: &mut DebugReport,
    parent_id: &str,
    bar_origin_dip: [f32; 2],
    scale: f32,
    ctrl_frame: &ControlFrame,
    showing_lyrics: bool,
) {
    let body = ctrl_frame.body;
    if let Some(cover) = ctrl_frame.cover {
        report.push_region(
            format!("{parent_id}.cover"),
            Some(parent_id),
            "image",
            bar_rect_to_sheet_dip(bar_origin_dip, body, cover, scale),
        );
    }
    if ctrl_frame.lyrics.is_some() && ctrl_frame.lyrics == ctrl_frame.text {
        if let Some(shared) = ctrl_frame.lyrics {
            let suffix = if showing_lyrics {
                "lyrics_slot"
            } else {
                "text"
            };
            report.push_region(
                format!("{parent_id}.{suffix}"),
                Some(parent_id),
                if showing_lyrics { "lyrics" } else { "text" },
                bar_rect_to_sheet_dip(bar_origin_dip, body, shared, scale),
            );
        }
    } else {
        if let Some(text) = ctrl_frame.text {
            report.push_region(
                format!("{parent_id}.text"),
                Some(parent_id),
                "text",
                bar_rect_to_sheet_dip(bar_origin_dip, body, text, scale),
            );
        }
        if let Some(lyrics) = ctrl_frame.lyrics {
            report.push_region(
                format!("{parent_id}.lyrics"),
                Some(parent_id),
                "lyrics",
                bar_rect_to_sheet_dip(bar_origin_dip, body, lyrics, scale),
            );
        }
    }
    if let Some(spectrum) = ctrl_frame.spectrum {
        report.push_region(
            format!("{parent_id}.spectrum"),
            Some(parent_id),
            "spectrum",
            bar_rect_to_sheet_dip(bar_origin_dip, body, spectrum, scale),
        );
    }
    if let Some(metrics) = ctrl_frame.metrics {
        report.push_region(
            format!("{parent_id}.metrics"),
            Some(parent_id),
            "metrics",
            bar_rect_to_sheet_dip(bar_origin_dip, body, metrics, scale),
        );
    }
    if let Some(bp) = ctrl_frame.bottom_progress {
        // 底部进度条为底边贴边叠加层，不占用主行布局高度。
        report.push_region_allow_overlap(
            format!("{parent_id}.bottom_progress"),
            Some(parent_id),
            "progress",
            bar_rect_to_sheet_dip(bar_origin_dip, body, bp, scale),
        );
    }
    for (idx, btn) in ctrl_frame.buttons.iter().enumerate() {
        report.push_region(
            format!("{parent_id}.btn.{idx}.{}", icon_slug(btn.icon)),
            Some(parent_id),
            "control",
            bar_rect_to_sheet_dip(bar_origin_dip, body, btn.rect, scale),
        );
    }
}

fn push_hover_layout_regions(
    report: &mut DebugReport,
    parent_id: &str,
    origin_dip: [f32; 2],
    layout: &HoverLayout,
) {
    if layout.divider.w > 0.0 && layout.divider.h > 0.0 {
        report.push_region(
            format!("{parent_id}.divider"),
            Some(parent_id),
            "divider",
            DipRect::new(
                origin_dip[0] + layout.divider.x,
                origin_dip[1] + layout.divider.y,
                layout.divider.w,
                layout.divider.h,
            ),
        );
    }
    for (idx, btn) in layout.buttons.iter().enumerate() {
        let name = layout
            .actions
            .get(idx)
            .copied()
            .map_or("btn", hover_action_slug);
        report.push_region(
            format!("{parent_id}.btn.{idx}.{name}"),
            Some(parent_id),
            "control",
            DipRect::new(origin_dip[0] + btn.x, origin_dip[1] + btn.y, btn.w, btn.h),
        );
    }
}

pub(in crate::native) fn export(directory: &Path) -> Result<(), String> {
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let (adapter, device, queue) = offscreen_device()?;
    let mut sheet_renderer = Renderer::new(&device, &queue, offscreen::FORMAT)?;
    let mut bar_draw = MediaDraw::new();
    let mut fonts = af_render::new_font_system();
    let scale = EXPORT_DPI as f32 / 96.0;
    let dark_cover_rgba: Option<DecodedCover> =
        mock_cover_rgba_for_theme(MockDataPreset::Standard, BrandCoverTheme::Dark)
            .map(|pixels| DecodedCover::from_square(COVER_PX, pixels.into()));
    let light_cover_rgba: Option<DecodedCover> =
        mock_cover_rgba_for_theme(MockDataPreset::Standard, BrandCoverTheme::Light)
            .map(|pixels| DecodedCover::from_square(COVER_PX, pixels.into()));
    let expected_cover_bytes = (COVER_PX * COVER_PX * 4) as usize;
    if dark_cover_rgba.as_ref().map(|p| p.pixels.len()) != Some(expected_cover_bytes) {
        return Err(format!(
            "dark brand cover RGBA length mismatch: expected {expected_cover_bytes}, got {:?}",
            dark_cover_rgba.as_ref().map(|p| p.pixels.len())
        ));
    }
    if light_cover_rgba.as_ref().map(|p| p.pixels.len()) != Some(expected_cover_bytes) {
        return Err(format!(
            "light brand cover RGBA length mismatch: expected {expected_cover_bytes}, got {:?}",
            light_cover_rgba.as_ref().map(|p| p.pixels.len())
        ));
    }

    let playing_song = Arc::new(Song::new(
        "export",
        1,
        &MediaSession {
            key: "playing".into(),
            source_id: "cloudmusic.exe".into(),
            generation: 1,
            playback: Playback::Playing,
            track: Some(Track {
                title: "夜航星辰".into(),
                artist: "林澈 · 午夜漫游".into(),
                album: "午夜漫游 EP".into(),
                artwork_available: true,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: None,
            commands: vec![MediaAction::Pause, MediaAction::Next],
        },
    ));
    let paused_cover_song = Arc::new(Song::new(
        "export",
        1,
        &MediaSession {
            key: "paused-cover".into(),
            source_id: "cloudmusic.exe".into(),
            generation: 1,
            playback: Playback::Paused,
            track: Some(Track {
                title: "暂停态（有封面）".into(),
                artist: "林澈".into(),
                album: String::new(),
                artwork_available: true,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: None,
            commands: vec![MediaAction::Play, MediaAction::Next],
        },
    ));
    let paused_nocover_song = Arc::new(Song::new(
        "export",
        1,
        &MediaSession {
            key: "paused-nocover".into(),
            source_id: "cloudmusic.exe".into(),
            generation: 1,
            playback: Playback::Paused,
            track: Some(Track {
                title: "暂停态（无封面）".into(),
                artist: "无遮罩校验".into(),
                album: String::new(),
                artwork_available: false,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: None,
            commands: vec![MediaAction::Play, MediaAction::Next],
        },
    ));

    let default_prefs = Preferences::default();
    let full_composition = Composition::new(default_prefs.blocks("primary"), true);
    let blocks = default_taskbar_blocks(&[Unit::Cover, Unit::TrackText, Unit::Playback])?;
    let composition = Composition::new(&blocks, true);
    let options = frame_options_from_prefs(&default_prefs, true);
    let sample_spectrum = [
        0.48_f32, 0.72, 0.99, 0.86, 0.62, 0.96, 0.78, 0.46, 0.68, 0.92, 0.70, 0.44, 0.80, 0.98,
        0.64, 0.45, 0.76, 0.58, 0.42, 0.66, 0.48, 0.36,
    ];
    let sample_metrics = [af_widgets::MetricSample {
        kind: af_widgets::MetricItemKind::Cpu,
        label: "CPU",
        value_text: "28%".into(),
        ratio: 0.28,
        history: vec![0.18, 0.24, 0.31, 0.26, 0.28],
    }];
    let default_bar_w_dip = default_prefs.main_island("primary").preferred_dip as f32;
    let two_line_doc = mock_lyrics();

    let mut images = Vec::with_capacity(BuiltinSkinId::ALL.len() * 2 + 3);
    let mut reports = Vec::with_capacity(BuiltinSkinId::ALL.len() * 2 + 3);
    let mut wallpaper_cache = WallpaperCache::new();
    let (oob_filename, oob_report) = export_default_oob(
        directory,
        &mut bar_draw,
        &mut sheet_renderer,
        &device,
        &queue,
        &mut fonts,
        &mut wallpaper_cache,
        &playing_song,
        dark_cover_rgba.clone(),
        light_cover_rgba.clone(),
    )?;
    images.push(oob_filename);
    reports.push(oob_report);
    let (refine_filename, refine_report) = export_visual_refine_sheet(
        directory,
        &mut bar_draw,
        &mut sheet_renderer,
        &device,
        &queue,
        &mut fonts,
    )?;
    images.push(refine_filename);
    reports.push(refine_report);
    let (spectrum_filename, spectrum_report) = export_spectrum_styles_sheet(
        directory,
        &mut bar_draw,
        &mut sheet_renderer,
        &device,
        &queue,
        &mut fonts,
        &playing_song,
        dark_cover_rgba.clone(),
        light_cover_rgba.clone(),
        &full_composition,
        options,
        Some(&two_line_doc),
        &sample_spectrum,
        &sample_metrics,
        default_bar_w_dip,
    )?;
    images.push(spectrum_filename);
    reports.push(spectrum_report);
    let (v_spectrum_filename, v_spectrum_report) = export_vertical_spectrum_sheet(
        directory,
        &mut bar_draw,
        &mut sheet_renderer,
        &device,
        &queue,
        &mut fonts,
        &playing_song,
        dark_cover_rgba.clone(),
        light_cover_rgba.clone(),
        &sample_spectrum,
    )?;
    images.push(v_spectrum_filename);
    reports.push(v_spectrum_report);

    for skin_id in BuiltinSkinId::ALL {
        let skin = Skin::builtin(skin_id);
        let backdrop_active = !skin.high_contrast && skin.surface_taskbar.is_glass();
        let skin_cover = if skin.is_dark {
            &dark_cover_rgba
        } else {
            &light_cover_rgba
        };

        let mut prefs = Preferences::default();
        prefs.appearance.theme = skin_id.as_str().to_owned();
        prefs.appearance.taskbar_background = true;
        prefs.system_light = !skin.is_dark;
        prefs.system_transparency = !skin.high_contrast;
        prefs.system_contrast = skin.high_contrast.then_some(([255, 255, 255], [0, 0, 0]));

        let playing_img = render_full_bar_image(
            &mut bar_draw,
            &mut sheet_renderer,
            &device,
            &queue,
            &mut fonts,
            &skin,
            &prefs,
            &playing_song,
            skin_cover.clone(),
            &full_composition,
            options,
            Some(&two_line_doc),
            5550.0,
            Some(&sample_spectrum),
            &sample_metrics,
            default_bar_w_dip,
            BAR_H_DIP,
        )?;
        let paused_cover_img = render_bar_image(
            &mut bar_draw,
            &mut sheet_renderer,
            &device,
            &queue,
            &mut fonts,
            &skin,
            &prefs,
            &paused_cover_song,
            skin_cover.clone(),
            &composition,
            options,
            NO_COVER_BAR_W_DIP,
            BAR_H_DIP,
        )?;
        let paused_nocover_img = render_bar_image(
            &mut bar_draw,
            &mut sheet_renderer,
            &device,
            &queue,
            &mut fonts,
            &skin,
            &prefs,
            &paused_nocover_song,
            None,
            &composition,
            options,
            NO_COVER_BAR_W_DIP,
            BAR_H_DIP,
        )?;

        let caps_8 = HoverCapabilities {
            playing: true,
            can_previous: false,
            can_play_pause: true,
            can_next: true,
            show_queue: true,
            pending_output: true,
            pending_input: false,
            pending_volume: false,
        };
        let caps_7 = HoverCapabilities {
            playing: false,
            can_previous: true,
            can_play_pause: true,
            can_next: false,
            show_queue: false,
            pending_output: false,
            pending_input: false,
            pending_volume: false,
        };
        let hover_skin = resolve_adaptive_hover_skin(&skin, Some(!skin.is_dark));
        let layout_8 = compute_hover_layout(TaskbarEdge::Bottom, true, &hover_skin);
        let layout_7 = compute_hover_layout(TaskbarEdge::Bottom, false, &hover_skin);
        let icons_8 = rasterize_hover_icons(
            &sheet_renderer,
            &device,
            &queue,
            EXPORT_DPI,
            &layout_8,
            caps_8,
            &hover_skin,
        );
        let icons_7 = rasterize_hover_icons(
            &sheet_renderer,
            &device,
            &queue,
            EXPORT_DPI,
            &layout_7,
            caps_7,
            &hover_skin,
        );
        let mut motions_8 = [ButtonMotion::new(MotionPolicy::Reduced); 7];
        motions_8[3].step(true, false, 0.0); // OutputDevice hovered + active
        let motions_7 = [ButtonMotion::new(MotionPolicy::Reduced); 7];

        let (tip_w, tip_h, tip_pad_x, tip_text_h, tip_font_dip) =
            measure_tooltip_dip(TOOLTIP_SAMPLE, &skin, &mut fonts);

        let w_px = (SHEET_W_DIP * scale).round() as u32;
        let h_px = (SHEET_H_DIP * scale).round() as u32;
        let bg_image = cached_wallpaper(
            &mut wallpaper_cache,
            &sheet_renderer,
            &device,
            &queue,
            [w_px, h_px],
            &skin,
        )?;
        let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
        draw_sheet_background(&mut frame, &skin, bg_image);

        let label_color = if skin.high_contrast {
            skin.colors.foreground
        } else {
            skin.colors.muted_foreground
        };
        let label_family = FontFamily::Named(&skin.typography.sans_family);
        let title_text = format!(
            "Slice 1D · {}  |  默认={:.0}DIP(48px栏) 圆角 Bars 频谱 + 极简 C/M/G + 14.5/12.0 逐字",
            skin.name_zh, default_bar_w_dip,
        );
        frame.text_spec(TextSpec {
            text: &title_text,
            bounds: DipRect::new(24.0, 12.0, SHEET_W_DIP - 48.0, 18.0),
            size_dip: 12.0,
            line_height_dip: Some(18.0),
            color: skin.colors.foreground,
            weight: 600,
            family: label_family,
            align: TextAlign::Left,
        });

        // Row 1: 播放态 + 7 钮栏外悬停控制条（含 Queue、Previous 禁用、OutputDevice 激活）+ ToolTip
        let row1_strip_y = 128.0;
        draw_taskbar_strip(
            &mut frame,
            DipRect::new(24.0, row1_strip_y, SHEET_W_DIP - 48.0, STRIP_H_DIP),
            &skin,
        );
        let row1_bar_x = 40.0;
        let row1_bar_y = row1_strip_y + (STRIP_H_DIP - BAR_H_DIP) * 0.5;
        frame.quad(
            DipRect::new(row1_bar_x, row1_bar_y, default_bar_w_dip, BAR_H_DIP),
            0.0,
            Paint::Image(&playing_img.image),
        );

        let hover8_x = row1_bar_x + (default_bar_w_dip - layout_8.width_dip) * 0.5;
        let hover8_x = hover8_x.max(36.0);
        let hover8_y = row1_bar_y - GAP_ABOVE_BAR_DIP - layout_8.height_dip;
        draw_hover_controls_into(
            &mut frame,
            [hover8_x, hover8_y],
            &layout_8,
            caps_8,
            &motions_8,
            &icons_8,
            &hover_skin,
            backdrop_active,
        );

        // ToolTip 锚定在 OutputDevice（第 4 格，index 3）上方
        let out_btn = layout_8.buttons[3];
        let out_cx = hover8_x + out_btn.x + out_btn.w * 0.5;
        let tip_x = (out_cx - tip_w * 0.5).clamp(24.0, SHEET_W_DIP - 24.0 - tip_w);
        let tip_y = hover8_y - GAP_ABOVE_BAR_DIP - tip_h;
        let tip_rect = DipRect::new(tip_x, tip_y, tip_w, tip_h);
        draw_glass_backing(
            &mut frame,
            tip_rect,
            skin.radius.card_dip.min(tip_h * 0.5),
            &skin,
            backdrop_active,
        );
        draw_tooltip_into(
            &mut frame,
            tip_rect,
            TOOLTIP_SAMPLE,
            tip_pad_x,
            tip_text_h,
            tip_font_dip,
            &skin,
            backdrop_active,
        );
        frame.text_spec(TextSpec {
            text: "默认全量 · 透明 7 钮悬停条（风格统一）",
            bounds: DipRect::new(456.0, row1_strip_y - 26.0, 240.0, 16.0),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: label_color,
            weight: 400,
            family: label_family,
            align: TextAlign::Left,
        });

        // Row 2: 暂停（有封面有遮罩） vs 暂停（无封面清空遮罩） + 6 钮栏外悬停控制条（无 Queue）
        let row2_strip_y = 264.0;
        draw_taskbar_strip(
            &mut frame,
            DipRect::new(24.0, row2_strip_y, SHEET_W_DIP - 48.0, STRIP_H_DIP),
            &skin,
        );
        let row2_bar_y = row2_strip_y + (STRIP_H_DIP - BAR_H_DIP) * 0.5;
        frame.quad(
            DipRect::new(40.0, row2_bar_y, NO_COVER_BAR_W_DIP, BAR_H_DIP),
            0.0,
            Paint::Image(&paused_cover_img.image),
        );
        frame.quad(
            DipRect::new(300.0, row2_bar_y, NO_COVER_BAR_W_DIP, BAR_H_DIP),
            0.0,
            Paint::Image(&paused_nocover_img.image),
        );

        let hover7_x = 300.0 + (NO_COVER_BAR_W_DIP - layout_7.width_dip) * 0.5;
        let hover7_y = row2_bar_y - GAP_ABOVE_BAR_DIP - layout_7.height_dip;
        draw_hover_controls_into(
            &mut frame,
            [hover7_x, hover7_y],
            &layout_7,
            caps_7,
            &motions_7,
            &icons_7,
            &hover_skin,
            backdrop_active,
        );

        frame.text_spec(TextSpec {
            text: "暂停有封面（克制暗罩 + ▶ 播放三角）",
            bounds: DipRect::new(
                40.0,
                row2_strip_y + STRIP_H_DIP + 6.0,
                NO_COVER_BAR_W_DIP,
                16.0,
            ),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: label_color,
            weight: 400,
            family: label_family,
            align: TextAlign::Left,
        });
        frame.text_spec(TextSpec {
            text: "暂停无封面（已清空暂停遮罩）",
            bounds: DipRect::new(
                300.0,
                row2_strip_y + STRIP_H_DIP + 6.0,
                NO_COVER_BAR_W_DIP,
                16.0,
            ),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: label_color,
            weight: 400,
            family: label_family,
            align: TextAlign::Left,
        });
        frame.text_spec(TextSpec {
            text: "6 钮悬停条（无 companion Queue）",
            bounds: DipRect::new(hover7_x, hover7_y - 18.0, layout_7.width_dip, 16.0),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: label_color,
            weight: 400,
            family: label_family,
            align: TextAlign::Left,
        });

        let target = offscreen::try_target(&device, [w_px, h_px])?;
        let encoder = sheet_renderer.encode(&device, &queue, &target, &frame, &mut fonts)?;
        let mut pixels = offscreen::read(&device, &queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);

        let filename = format!("taskbar-{}.png", skin_id.as_str());
        image::save_buffer(
            directory.join(&filename),
            &pixels,
            w_px,
            h_px,
            image::ColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;

        let mut report = DebugReport::new(
            "taskbar-export",
            &filename,
            EXPORT_DPI,
            [SHEET_W_DIP, SHEET_H_DIP],
            [w_px, h_px],
        );
        report.push_region(
            "title",
            None,
            "text",
            DipRect::new(24.0, 12.0, SHEET_W_DIP - 48.0, 18.0),
        );
        let row1_strip = DipRect::new(24.0, row1_strip_y, SHEET_W_DIP - 48.0, STRIP_H_DIP);
        report.push_region("row1.strip", None, "strip", row1_strip);
        report.push_region(
            "row1.playing_bar",
            Some("row1.strip"),
            "taskbar_bar",
            DipRect::new(row1_bar_x, row1_bar_y, default_bar_w_dip, BAR_H_DIP),
        );
        push_control_frame_regions(
            &mut report,
            "row1.playing_bar",
            [row1_bar_x, row1_bar_y],
            scale,
            &playing_img.layout,
            prefs.media_bar.lyrics_lines > 0,
        );
        report.push_region(
            "row1.hover8",
            None,
            "hover_bar",
            DipRect::new(hover8_x, hover8_y, layout_8.width_dip, layout_8.height_dip),
        );
        push_hover_layout_regions(&mut report, "row1.hover8", [hover8_x, hover8_y], &layout_8);
        report.push_region("row1.tooltip", None, "tooltip", tip_rect);
        report.push_region(
            "row1.caption",
            None,
            "text",
            DipRect::new(456.0, row1_strip_y - 26.0, 240.0, 16.0),
        );

        let row2_strip = DipRect::new(24.0, row2_strip_y, SHEET_W_DIP - 48.0, STRIP_H_DIP);
        report.push_region("row2.strip", None, "strip", row2_strip);
        report.push_region(
            "row2.paused_cover",
            Some("row2.strip"),
            "taskbar_bar",
            DipRect::new(40.0, row2_bar_y, NO_COVER_BAR_W_DIP, BAR_H_DIP),
        );
        push_control_frame_regions(
            &mut report,
            "row2.paused_cover",
            [40.0, row2_bar_y],
            scale,
            &paused_cover_img.layout,
            false,
        );
        report.push_region(
            "row2.paused_nocover",
            Some("row2.strip"),
            "taskbar_bar",
            DipRect::new(300.0, row2_bar_y, NO_COVER_BAR_W_DIP, BAR_H_DIP),
        );
        push_control_frame_regions(
            &mut report,
            "row2.paused_nocover",
            [300.0, row2_bar_y],
            scale,
            &paused_nocover_img.layout,
            false,
        );
        report.push_region(
            "row2.hover7",
            None,
            "hover_bar",
            DipRect::new(hover7_x, hover7_y, layout_7.width_dip, layout_7.height_dip),
        );
        push_hover_layout_regions(&mut report, "row2.hover7", [hover7_x, hover7_y], &layout_7);
        report.push_region(
            "row2.caption.paused_cover",
            None,
            "text",
            DipRect::new(
                40.0,
                row2_strip_y + STRIP_H_DIP + 6.0,
                NO_COVER_BAR_W_DIP,
                16.0,
            ),
        );
        report.push_region(
            "row2.caption.paused_nocover",
            None,
            "text",
            DipRect::new(
                300.0,
                row2_strip_y + STRIP_H_DIP + 6.0,
                NO_COVER_BAR_W_DIP,
                16.0,
            ),
        );
        report.push_region(
            "row2.caption.hover7",
            None,
            "text",
            DipRect::new(hover7_x, hover7_y - 18.0, layout_7.width_dip, 16.0),
        );
        reports.push(report.write_alongside_png(directory, &filename)?);
        images.push(filename);
        let (filename_1b, report_1b) = export_slice1b_skin(
            directory,
            &mut bar_draw,
            &mut sheet_renderer,
            &device,
            &queue,
            &mut fonts,
            &mut wallpaper_cache,
            skin_id,
            &skin,
            &prefs,
            skin_cover.clone(),
            backdrop_active,
            default_bar_w_dip,
        )?;
        images.push(filename_1b);
        reports.push(report_1b);
    }

    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "case_id": "taskbar-export",
            "dpi": EXPORT_DPI,
            "adapter": adapter.name,
            "images": images,
            "reports": reports,
        })
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn export_default_oob(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    wallpaper_cache: &mut WallpaperCache,
    song: &Arc<Song>,
    dark_cover_rgba: Option<DecodedCover>,
    light_cover_rgba: Option<DecodedCover>,
) -> Result<(String, String), String> {
    let scale = EXPORT_DPI as f32 / 96.0;
    let two_line_doc = mock_lyrics();
    let plain_long_doc = plain_long_lrc_lyrics();
    let sample_spectrum = [
        0.48_f32, 0.72, 0.99, 0.86, 0.62, 0.96, 0.78, 0.46, 0.68, 0.92, 0.70, 0.44, 0.80, 0.98,
        0.64, 0.45, 0.76, 0.58, 0.42, 0.66, 0.48, 0.36,
    ];
    let sample_peaks = [
        0.58_f32, 0.82, 1.00, 0.94, 0.74, 1.00, 0.86, 0.58, 0.78, 0.98, 0.80, 0.56, 0.88, 1.00,
        0.74, 0.56, 0.84, 0.68, 0.54, 0.76, 0.58, 0.48,
    ];
    let metric_cpu = [af_widgets::MetricSample {
        kind: af_widgets::MetricItemKind::Cpu,
        label: "CPU",
        value_text: "22%".into(),
        ratio: 0.22,
        history: vec![0.18, 0.20, 0.25, 0.22],
    }];
    let metric_mem = [af_widgets::MetricSample {
        kind: af_widgets::MetricItemKind::Memory,
        label: "MEM",
        value_text: "71%".into(),
        ratio: 0.71,
        history: vec![0.68, 0.70, 0.72, 0.71],
    }];
    let note_visual = QuickLaunchVisualFrame {
        hover_t: 0.0,
        press_scale: 1.0,
        roll_t: 1.0,
        roll_dir: 1.0,
        current_path: None,
        outgoing_path: None,
    };

    struct OobRow {
        wbw: RenderedBar,
        plain: RenderedBar,
        note: RenderedBar,
        bar_w_dip: f32,
        skin: Skin,
    }

    let mut render_env_row = |bar_draw: &mut MediaDraw,
                              fonts: &mut FontSystem,
                              system_light: bool|
     -> Result<OobRow, String> {
        // 严格直接由真实 `Preferences::default()` 推导全套块、FrameOptions、主岛宽与皮肤。
        let mut prefs = Preferences::default();
        prefs.system_light = system_light;
        let blocks = prefs.blocks("primary");
        let playing_comp = Composition::new(blocks, true);
        let idle_comp = Composition::new(blocks, false);
        let playing_opts = frame_options_from_prefs(&prefs, true);
        let idle_opts = frame_options_from_prefs(&prefs, false);
        let bar_w_dip = prefs.main_island("primary").preferred_dip as f32;
        let cover_rgba = if system_light {
            light_cover_rgba.as_ref()
        } else {
            dark_cover_rgba.as_ref()
        };
        let skin = prefs.resolve_skin(cover_rgba.map(|c| c.pixels.as_ref()));
        let idle_skin = prefs.resolve_skin(None);

        let img_wbw = render_full_bar_image_with_peaks(
            bar_draw,
            sheet_renderer,
            device,
            queue,
            fonts,
            &skin,
            &prefs,
            song,
            cover_rgba.cloned(),
            &playing_comp,
            playing_opts,
            Some(&two_line_doc),
            5550.0,
            Some(&sample_spectrum),
            Some(&sample_peaks),
            &metric_cpu,
            bar_w_dip,
            BAR_H_DIP,
        )?;
        let img_plain_pan = render_full_bar_image_with_peaks(
            bar_draw,
            sheet_renderer,
            device,
            queue,
            fonts,
            &skin,
            &prefs,
            song,
            cover_rgba.cloned(),
            &playing_comp,
            playing_opts,
            Some(&plain_long_doc),
            2600.0,
            Some(&sample_spectrum),
            Some(&sample_peaks),
            &metric_mem,
            bar_w_dip,
            BAR_H_DIP,
        )?;
        let img_note = render_note_bar_image(
            bar_draw,
            sheet_renderer,
            device,
            queue,
            fonts,
            &idle_skin,
            &prefs,
            &idle_comp,
            idle_opts,
            &note_visual,
            None,
            None,
        )?;
        Ok(OobRow {
            wbw: img_wbw,
            plain: img_plain_pan,
            note: img_note,
            bar_w_dip,
            skin,
        })
    };

    let OobRow {
        wbw: dark_wbw,
        plain: dark_plain,
        note: dark_note,
        bar_w_dip,
        skin: dark_skin,
    } = render_env_row(bar_draw, fonts, false)?;
    let OobRow {
        wbw: light_wbw,
        plain: light_plain,
        note: light_note,
        skin: light_skin,
        ..
    } = render_env_row(bar_draw, fonts, true)?;

    let w_px = (OOB_SHEET_W_DIP * scale).round() as u32;
    let h_px = (OOB_SHEET_H_DIP * scale).round() as u32;
    let bg_image = cached_wallpaper(
        wallpaper_cache,
        sheet_renderer,
        device,
        queue,
        [w_px, h_px],
        &dark_skin,
    )?;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    draw_sheet_background_sized(
        &mut frame,
        &dark_skin,
        OOB_SHEET_W_DIP,
        OOB_SHEET_H_DIP,
        bg_image,
    );
    let label_family = FontFamily::Named(&dark_skin.typography.sans_family);
    let title = format!(
        "Default::default() 开箱默认 1:1 渲染（144 DPI · 48 DIP 任务栏 · 主岛 {:.0} DIP）",
        bar_w_dip
    );
    frame.text_spec(TextSpec {
        text: &title,
        bounds: DipRect::new(20.0, 12.0, OOB_SHEET_W_DIP - 40.0, 18.0),
        size_dip: 12.5,
        line_height_dip: Some(18.0),
        color: dark_skin.colors.foreground,
        weight: 600,
        family: label_family,
        align: TextAlign::Left,
    });

    let rows = [
        (
            "dark",
            52.0,
            "深色任务栏（默认透明无底框 · Bars 圆角柱 · C 22% / M 71% 无灰框无圆点）",
            &dark_skin,
            &dark_wbw,
            &dark_plain,
            &dark_note,
        ),
        (
            "light",
            174.0,
            "浅色任务栏（默认透明无底框 · Bars 圆角柱 · C 22% / M 71% 无灰框无圆点）",
            &light_skin,
            &light_wbw,
            &light_plain,
            &light_note,
        ),
    ];

    let filename = "taskbar-default-oob.png".to_owned();
    let mut report = DebugReport::new(
        "taskbar-default-oob",
        &filename,
        EXPORT_DPI,
        [OOB_SHEET_W_DIP, OOB_SHEET_H_DIP],
        [w_px, h_px],
    );
    report.push_region(
        "title",
        None,
        "text",
        DipRect::new(20.0, 12.0, OOB_SHEET_W_DIP - 40.0, 18.0),
    );

    for (row_key, strip_y, heading, strip_skin, img_wbw, img_plain, img_note) in rows {
        let heading_rect = DipRect::new(20.0, strip_y - 18.0, OOB_SHEET_W_DIP - 40.0, 15.0);
        frame.text_spec(TextSpec {
            text: heading,
            bounds: heading_rect,
            size_dip: 10.5,
            line_height_dip: Some(15.0),
            color: dark_skin.colors.muted_foreground,
            weight: 400,
            family: label_family,
            align: TextAlign::Left,
        });
        let strip_rect = DipRect::new(16.0, strip_y, OOB_SHEET_W_DIP - 32.0, STRIP_H_DIP);
        draw_taskbar_strip(&mut frame, strip_rect, strip_skin);
        let bar_y = strip_y + (STRIP_H_DIP - BAR_H_DIP) * 0.5;
        let x1 = 24.0;
        let x2 = x1 + bar_w_dip + 14.0;
        let x3 = x2 + bar_w_dip + 14.0;
        let note_draw_w = img_note.width_dip.max(24.0);
        frame.quad(
            DipRect::new(x1, bar_y, bar_w_dip, BAR_H_DIP),
            0.0,
            Paint::Image(&img_wbw.image),
        );
        frame.quad(
            DipRect::new(x2, bar_y, bar_w_dip, BAR_H_DIP),
            0.0,
            Paint::Image(&img_plain.image),
        );
        frame.quad(
            DipRect::new(x3, bar_y, note_draw_w, BAR_H_DIP),
            0.0,
            Paint::Image(&img_note.image),
        );

        let strip_id = format!("{row_key}.strip");
        report.push_region(format!("{row_key}.heading"), None, "text", heading_rect);
        report.push_region(&strip_id, None, "strip", strip_rect);
        let wbw_id = format!("{row_key}.wbw_bar");
        report.push_region(
            &wbw_id,
            Some(&strip_id),
            "taskbar_bar",
            DipRect::new(x1, bar_y, bar_w_dip, BAR_H_DIP),
        );
        push_control_frame_regions(
            &mut report,
            &wbw_id,
            [x1, bar_y],
            scale,
            &img_wbw.layout,
            true,
        );
        let plain_id = format!("{row_key}.plain_bar");
        report.push_region(
            &plain_id,
            Some(&strip_id),
            "taskbar_bar",
            DipRect::new(x2, bar_y, bar_w_dip, BAR_H_DIP),
        );
        push_control_frame_regions(
            &mut report,
            &plain_id,
            [x2, bar_y],
            scale,
            &img_plain.layout,
            true,
        );
        let note_id = format!("{row_key}.note_bar");
        report.push_region(
            &note_id,
            Some(&strip_id),
            "taskbar_bar",
            DipRect::new(x3, bar_y, note_draw_w, BAR_H_DIP),
        );
        push_control_frame_regions(
            &mut report,
            &note_id,
            [x3, bar_y],
            scale,
            &img_note.layout,
            false,
        );

        for (cap_key, cx, w, cap) in [
            ("wbw", x1, bar_w_dip, "双行逐字 + 圆角 Bars 频谱 + C 22%"),
            ("plain", x2, bar_w_dip, "普通 LRC 超长行中段慢滚 + M 71%"),
            ("note", x3 - 10.0, 62.0, "36DIP 音符"),
        ] {
            let cap_rect = DipRect::new(cx, strip_y + STRIP_H_DIP + 6.0, w, 15.0);
            frame.text_spec(TextSpec {
                text: cap,
                bounds: cap_rect,
                size_dip: 10.0,
                line_height_dip: Some(15.0),
                color: dark_skin.colors.muted_foreground,
                weight: 400,
                family: label_family,
                align: TextAlign::Left,
            });
            report.push_region(
                format!("{row_key}.caption.{cap_key}"),
                None,
                "text",
                cap_rect,
            );
        }
    }

    let target = offscreen::try_target(device, [w_px, h_px])?;
    let encoder = sheet_renderer.encode(device, queue, &target, &frame, fonts)?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);

    image::save_buffer(
        directory.join(&filename),
        &pixels,
        w_px,
        h_px,
        image::ColorType::Rgba8,
    )
    .map_err(|e| e.to_string())?;
    let report_name = report.write_alongside_png(directory, &filename)?;
    Ok((filename, report_name))
}

#[allow(clippy::too_many_arguments)]
fn export_slice1b_skin(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    wallpaper_cache: &mut WallpaperCache,
    skin_id: BuiltinSkinId,
    skin: &Skin,
    prefs: &Preferences,
    cover_rgba: Option<DecodedCover>,
    backdrop_active: bool,
    default_bar_w_dip: f32,
) -> Result<(String, String), String> {
    let scale = EXPORT_DPI as f32 / 96.0;
    let label_color = if skin.high_contrast {
        skin.colors.foreground
    } else {
        skin.colors.muted_foreground
    };
    let label_family = FontFamily::Named(&skin.typography.sans_family);

    let lyric_song = Arc::new(Song::new(
        "export-1b",
        1,
        &MediaSession {
            key: "lyric-demo".into(),
            source_id: "cloudmusic.exe".into(),
            generation: 1,
            playback: Playback::Playing,
            track: Some(Track {
                title: "星光沿着边缘".into(),
                artist: "林澈".into(),
                album: String::new(),
                artwork_available: true,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: Some(Timeline {
                start_ms: 0,
                end_ms: 240_000,
                position_ms: 5600,
                updated_at_unix_ms: None,
            }),
            commands: vec![MediaAction::Pause, MediaAction::Next],
        },
    ));
    let two_line_doc = mock_lyrics();
    let long_doc = long_word_lyrics();
    let single_doc = single_line_lyrics();

    let lyric_blocks = default_taskbar_blocks(&[Unit::Cover, Unit::Lyrics])?;
    let lyric_comp = Composition::new(&lyric_blocks, true);
    let lyric_opts = frame_options_from_prefs(prefs, true);

    // 1) 双行逐字歌词（主行逐字高亮+微抬+辉光，译文超长省略号）
    let img_two_line = render_lyric_bar_image(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        skin,
        prefs,
        &lyric_song,
        cover_rgba.clone(),
        &lyric_comp,
        lyric_opts,
        &two_line_doc,
        5550.0,
        TaskbarLyricTune::default(),
        LYRIC_BAR_W_DIP,
        BAR_H_DIP,
    )?;

    // 2) 超长逐字主行横向 65% 唱头平滑跟滚
    let img_long_scroll = render_lyric_bar_image(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        skin,
        prefs,
        &lyric_song,
        cover_rgba.clone(),
        &lyric_comp,
        lyric_opts,
        &long_doc,
        5400.0,
        TaskbarLyricTune::default(),
        LYRIC_BAR_W_DIP,
        BAR_H_DIP,
    )?;

    // 3) 单行无副行垂直居中（保留逐字高亮）
    let img_single_line = render_lyric_bar_image(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        skin,
        prefs,
        &lyric_song,
        cover_rgba.clone(),
        &lyric_comp,
        lyric_opts,
        &single_doc,
        2450.0,
        TaskbarLyricTune {
            max_visible_lines: 1,
            ..TaskbarLyricTune::default()
        },
        LYRIC_BAR_W_DIP,
        BAR_H_DIP,
    )?;

    // 4) 无媒体小音符四种状态（静置 / 悬停图标 / 滚轮切换中 / 图标缺失回退）
    let note_blocks = default_taskbar_blocks(&[Unit::QuickLaunch])?;
    let note_comp = Composition::new(&note_blocks, false);
    let note_opts = frame_options_from_prefs(prefs, false);
    let app_icon_a = mock_app_icon([228, 56, 68], [255, 132, 118]);
    let app_icon_b = mock_app_icon([30, 215, 96], [22, 128, 62]);

    let idle_visual = QuickLaunchVisualFrame {
        hover_t: 0.0,
        press_scale: 1.0,
        roll_t: 1.0,
        roll_dir: 1.0,
        current_path: Some(r"C:\CloudMusic.exe".into()),
        outgoing_path: None,
    };
    let hover_visual = QuickLaunchVisualFrame {
        hover_t: 1.0,
        press_scale: 1.0,
        roll_t: 1.0,
        roll_dir: 1.0,
        current_path: Some(r"C:\CloudMusic.exe".into()),
        outgoing_path: None,
    };
    let roll_visual = QuickLaunchVisualFrame {
        hover_t: 1.0,
        press_scale: 0.97,
        roll_t: 0.45,
        roll_dir: 1.0,
        current_path: Some(r"C:\Spotify.exe".into()),
        outgoing_path: Some(r"C:\CloudMusic.exe".into()),
    };
    let fallback_visual = QuickLaunchVisualFrame {
        hover_t: 1.0,
        press_scale: 1.0,
        roll_t: 1.0,
        roll_dir: 1.0,
        current_path: Some(r"C:\MissingApp.exe".into()),
        outgoing_path: None,
    };

    let img_note_idle = render_note_bar_image(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        skin,
        prefs,
        &note_comp,
        note_opts,
        &idle_visual,
        None,
        None,
    )?;
    let img_note_hover = render_note_bar_image(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        skin,
        prefs,
        &note_comp,
        note_opts,
        &hover_visual,
        Some(&app_icon_a),
        None,
    )?;
    let img_note_roll = render_note_bar_image(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        skin,
        prefs,
        &note_comp,
        note_opts,
        &roll_visual,
        Some(&app_icon_b),
        Some(&app_icon_a),
    )?;
    let img_note_fallback = render_note_bar_image(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        skin,
        prefs,
        &note_comp,
        note_opts,
        &fallback_visual,
        None,
        None,
    )?;
    let note_w_dip = img_note_idle.width_dip;

    let tip_metrics =
        measure_tooltip_lines_dip(QL_TOOLTIP_APP, Some(QUICK_LAUNCH_TOOLTIP_HINT), skin, fonts);

    let w_px = (SHEET1B_W_DIP * scale).round() as u32;
    let h_px = (SHEET1B_H_DIP * scale).round() as u32;
    let bg_image = cached_wallpaper(
        wallpaper_cache,
        sheet_renderer,
        device,
        queue,
        [w_px, h_px],
        skin,
    )?;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    draw_sheet_background_sized(&mut frame, skin, SHEET1B_W_DIP, SHEET1B_H_DIP, bg_image);

    let title_text = format!(
        "Slice 1D · {}  |  14.5/12.0 逐字/普通 LRC 慢滚 · 歌名回退同槽 · 36DIP 精修音符",
        skin.name_zh
    );
    frame.text_spec(TextSpec {
        text: &title_text,
        bounds: DipRect::new(24.0, 12.0, SHEET1B_W_DIP - 48.0, 18.0),
        size_dip: 12.0,
        line_height_dip: Some(18.0),
        color: skin.colors.foreground,
        weight: 600,
        family: label_family,
        align: TextAlign::Left,
    });

    // Row 1: 双行逐字歌词 + 单行垂直居中歌词
    let row1_strip_y = 58.0;
    draw_taskbar_strip(
        &mut frame,
        DipRect::new(24.0, row1_strip_y, SHEET1B_W_DIP - 48.0, STRIP_H_DIP),
        skin,
    );
    let row1_bar_y = row1_strip_y + (STRIP_H_DIP - BAR_H_DIP) * 0.5;
    frame.quad(
        DipRect::new(36.0, row1_bar_y, LYRIC_BAR_W_DIP, BAR_H_DIP),
        0.0,
        Paint::Image(&img_two_line.image),
    );
    frame.quad(
        DipRect::new(392.0, row1_bar_y, LYRIC_BAR_W_DIP, BAR_H_DIP),
        0.0,
        Paint::Image(&img_single_line.image),
    );
    frame.text_spec(TextSpec {
        text: "双行逐字 14.5/12.0（紧致行距无裁切）",
        bounds: DipRect::new(
            36.0,
            row1_strip_y + STRIP_H_DIP + 6.0,
            LYRIC_BAR_W_DIP,
            16.0,
        ),
        size_dip: 10.5,
        line_height_dip: Some(16.0),
        color: label_color,
        weight: 400,
        family: label_family,
        align: TextAlign::Left,
    });
    frame.text_spec(TextSpec {
        text: "单行无副行（自动垂直居中，零裁切）",
        bounds: DipRect::new(
            392.0,
            row1_strip_y + STRIP_H_DIP + 6.0,
            LYRIC_BAR_W_DIP,
            16.0,
        ),
        size_dip: 10.5,
        line_height_dip: Some(16.0),
        color: label_color,
        weight: 400,
        family: label_family,
        align: TextAlign::Left,
    });

    // Row 2: 超长逐字行 65% 唱头平滑跟滚 + 同槽回退歌名（无歌词）
    let row2_strip_y = 152.0;
    draw_taskbar_strip(
        &mut frame,
        DipRect::new(24.0, row2_strip_y, SHEET1B_W_DIP - 48.0, STRIP_H_DIP),
        skin,
    );
    let row2_bar_y = row2_strip_y + (STRIP_H_DIP - BAR_H_DIP) * 0.5;
    let fallback_blocks = default_taskbar_blocks(&[
        Unit::Cover,
        Unit::TrackText,
        Unit::Lyrics,
        Unit::Spectrum,
        Unit::Metrics,
    ])?;
    let fallback_comp = Composition::new(&fallback_blocks, true);
    let sample_spectrum = [
        0.48_f32, 0.72, 0.99, 0.86, 0.62, 0.96, 0.78, 0.46, 0.68, 0.92, 0.70, 0.44, 0.80, 0.98,
        0.64, 0.45, 0.76, 0.58, 0.42, 0.66, 0.48, 0.36,
    ];
    let sample_metrics = [af_widgets::MetricSample {
        kind: af_widgets::MetricItemKind::Cpu,
        label: "CPU",
        value_text: "28%".into(),
        ratio: 0.28,
        history: vec![0.18, 0.24, 0.31, 0.26, 0.28],
    }];
    let img_track_fallback = render_full_bar_image(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        skin,
        prefs,
        &lyric_song,
        cover_rgba,
        &fallback_comp,
        lyric_opts,
        None,
        0.0,
        Some(&sample_spectrum),
        &sample_metrics,
        default_bar_w_dip,
        BAR_H_DIP,
    )?;
    frame.quad(
        DipRect::new(36.0, row2_bar_y, LYRIC_BAR_W_DIP, BAR_H_DIP),
        0.0,
        Paint::Image(&img_long_scroll.image),
    );
    frame.quad(
        DipRect::new(384.0, row2_bar_y, default_bar_w_dip, BAR_H_DIP),
        0.0,
        Paint::Image(&img_track_fallback.image),
    );
    frame.text_spec(TextSpec {
        text: "超长逐字主行 · 过 65% 唱头平滑左滚",
        bounds: DipRect::new(
            36.0,
            row2_strip_y + STRIP_H_DIP + 6.0,
            LYRIC_BAR_W_DIP,
            16.0,
        ),
        size_dip: 10.5,
        line_height_dip: Some(16.0),
        color: label_color,
        weight: 400,
        family: label_family,
        align: TextAlign::Left,
    });
    frame.text_spec(TextSpec {
        text: "同槽无缝回退歌名（无歌词 + Bars 频谱 + C 28%）",
        bounds: DipRect::new(384.0, row2_strip_y + STRIP_H_DIP + 6.0, 360.0, 16.0),
        size_dip: 10.5,
        line_height_dip: Some(16.0),
        color: label_color,
        weight: 400,
        family: label_family,
        align: TextAlign::Left,
    });

    // Row 3: 无媒体快启 4 态 + 双行穿透 ToolTip
    let row3_strip_y = 296.0;
    draw_taskbar_strip(
        &mut frame,
        DipRect::new(24.0, row3_strip_y, SHEET1B_W_DIP - 48.0, STRIP_H_DIP),
        skin,
    );
    let row3_bar_y = row3_strip_y + (STRIP_H_DIP - BAR_H_DIP) * 0.5;
    let draw_w = note_w_dip.max(24.0);
    let note_xs = [72.0, 236.0, 428.0, 608.0];
    let note_imgs = [
        (&img_note_idle, "无底框高清音符(36DIP)"),
        (&img_note_hover, "悬停 64px 应用图标"),
        (&img_note_roll, "滚轮翻滚+0.97按压"),
        (&img_note_fallback, "缺失回退锐利 SVG"),
    ];
    for (&nx, (bar, caption)) in note_xs.iter().zip(note_imgs.iter()) {
        frame.quad(
            DipRect::new(nx, row3_bar_y, draw_w, BAR_H_DIP),
            0.0,
            Paint::Image(&bar.image),
        );
        frame.text_spec(TextSpec {
            text: caption,
            bounds: DipRect::new(
                nx - 42.0,
                row3_strip_y + STRIP_H_DIP + 8.0,
                draw_w + 84.0,
                16.0,
            ),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: label_color,
            weight: 400,
            family: label_family,
            align: TextAlign::Center,
        });
    }

    // 双行（提示开）与单行（提示关）统一规范 GPU ToolTip 并列对照
    let tip_off_metrics = measure_tooltip_lines_dip(QL_TOOLTIP_APP, None, skin, fonts);
    let hover_cx = note_xs[1] + draw_w * 0.5;
    let tip_x = (hover_cx - tip_metrics.width_dip * 0.5)
        .clamp(24.0, SHEET1B_W_DIP - 24.0 - tip_metrics.width_dip);
    let tip_y = row3_bar_y - GAP_ABOVE_BAR_DIP - tip_metrics.height_dip;
    let tip_rect = DipRect::new(tip_x, tip_y, tip_metrics.width_dip, tip_metrics.height_dip);
    draw_glass_backing(
        &mut frame,
        tip_rect,
        skin.radius.card_dip.min(tip_rect.h * 0.5),
        skin,
        backdrop_active,
    );
    draw_tooltip_lines_into(
        &mut frame,
        tip_rect,
        QL_TOOLTIP_APP,
        Some(QUICK_LAUNCH_TOOLTIP_HINT),
        tip_metrics,
        skin,
        backdrop_active,
    );
    let off_cx = note_xs[2] + draw_w * 0.5;
    let tip_off_x = (off_cx - tip_off_metrics.width_dip * 0.5)
        .max(tip_rect.x + tip_rect.w + 16.0)
        .clamp(24.0, SHEET1B_W_DIP - 24.0 - tip_off_metrics.width_dip);
    let tip_off_y = row3_bar_y - GAP_ABOVE_BAR_DIP - tip_off_metrics.height_dip;
    let tip_off_rect = DipRect::new(
        tip_off_x,
        tip_off_y,
        tip_off_metrics.width_dip,
        tip_off_metrics.height_dip,
    );
    draw_glass_backing(
        &mut frame,
        tip_off_rect,
        skin.radius.card_dip.min(tip_off_rect.h * 0.5),
        skin,
        backdrop_active,
    );
    draw_tooltip_lines_into(
        &mut frame,
        tip_off_rect,
        QL_TOOLTIP_APP,
        None,
        tip_off_metrics,
        skin,
        backdrop_active,
    );
    frame.text_spec(TextSpec {
        text: "提示开（双行）",
        bounds: DipRect::new(tip_rect.x, tip_rect.y - 18.0, tip_rect.w.max(120.0), 16.0),
        size_dip: 10.5,
        line_height_dip: Some(16.0),
        color: label_color,
        weight: 400,
        family: label_family,
        align: TextAlign::Left,
    });
    frame.text_spec(TextSpec {
        text: "提示关（仅核心）",
        bounds: DipRect::new(
            tip_off_rect.x,
            tip_off_rect.y - 18.0,
            tip_off_rect.w.max(120.0),
            16.0,
        ),
        size_dip: 10.5,
        line_height_dip: Some(16.0),
        color: label_color,
        weight: 400,
        family: label_family,
        align: TextAlign::Left,
    });

    let target = offscreen::try_target(device, [w_px, h_px])?;
    let encoder = sheet_renderer.encode(device, queue, &target, &frame, fonts)?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);

    let filename = format!("taskbar-slice1b-{}.png", skin_id.as_str());
    image::save_buffer(
        directory.join(&filename),
        &pixels,
        w_px,
        h_px,
        image::ColorType::Rgba8,
    )
    .map_err(|e| e.to_string())?;

    let mut report = DebugReport::new(
        "taskbar-slice1b-export",
        &filename,
        EXPORT_DPI,
        [SHEET1B_W_DIP, SHEET1B_H_DIP],
        [w_px, h_px],
    );
    report.push_region(
        "title",
        None,
        "text",
        DipRect::new(24.0, 12.0, SHEET1B_W_DIP - 48.0, 18.0),
    );
    report.push_region(
        "row1.strip",
        None,
        "strip",
        DipRect::new(24.0, row1_strip_y, SHEET1B_W_DIP - 48.0, STRIP_H_DIP),
    );
    report.push_region(
        "row1.two_line",
        Some("row1.strip"),
        "taskbar_bar",
        DipRect::new(36.0, row1_bar_y, LYRIC_BAR_W_DIP, BAR_H_DIP),
    );
    push_control_frame_regions(
        &mut report,
        "row1.two_line",
        [36.0, row1_bar_y],
        scale,
        &img_two_line.layout,
        true,
    );
    report.push_region(
        "row1.single_line",
        Some("row1.strip"),
        "taskbar_bar",
        DipRect::new(392.0, row1_bar_y, LYRIC_BAR_W_DIP, BAR_H_DIP),
    );
    push_control_frame_regions(
        &mut report,
        "row1.single_line",
        [392.0, row1_bar_y],
        scale,
        &img_single_line.layout,
        true,
    );
    report.push_region(
        "row1.caption.two_line",
        None,
        "text",
        DipRect::new(
            36.0,
            row1_strip_y + STRIP_H_DIP + 6.0,
            LYRIC_BAR_W_DIP,
            16.0,
        ),
    );
    report.push_region(
        "row1.caption.single_line",
        None,
        "text",
        DipRect::new(
            392.0,
            row1_strip_y + STRIP_H_DIP + 6.0,
            LYRIC_BAR_W_DIP,
            16.0,
        ),
    );

    report.push_region(
        "row2.strip",
        None,
        "strip",
        DipRect::new(24.0, row2_strip_y, SHEET1B_W_DIP - 48.0, STRIP_H_DIP),
    );
    report.push_region(
        "row2.long_scroll",
        Some("row2.strip"),
        "taskbar_bar",
        DipRect::new(36.0, row2_bar_y, LYRIC_BAR_W_DIP, BAR_H_DIP),
    );
    push_control_frame_regions(
        &mut report,
        "row2.long_scroll",
        [36.0, row2_bar_y],
        scale,
        &img_long_scroll.layout,
        true,
    );
    report.push_region(
        "row2.track_fallback",
        Some("row2.strip"),
        "taskbar_bar",
        DipRect::new(384.0, row2_bar_y, default_bar_w_dip, BAR_H_DIP),
    );
    push_control_frame_regions(
        &mut report,
        "row2.track_fallback",
        [384.0, row2_bar_y],
        scale,
        &img_track_fallback.layout,
        false,
    );
    report.push_region(
        "row2.caption.long_scroll",
        None,
        "text",
        DipRect::new(
            36.0,
            row2_strip_y + STRIP_H_DIP + 6.0,
            LYRIC_BAR_W_DIP,
            16.0,
        ),
    );
    report.push_region(
        "row2.caption.track_fallback",
        None,
        "text",
        DipRect::new(384.0, row2_strip_y + STRIP_H_DIP + 6.0, 360.0, 16.0),
    );

    report.push_region(
        "row3.strip",
        None,
        "strip",
        DipRect::new(24.0, row3_strip_y, SHEET1B_W_DIP - 48.0, STRIP_H_DIP),
    );
    for (idx, (&nx, (bar, _))) in note_xs.iter().zip(note_imgs.iter()).enumerate() {
        let id = format!("row3.note.{idx}");
        report.push_region(
            &id,
            Some("row3.strip"),
            "taskbar_bar",
            DipRect::new(nx, row3_bar_y, draw_w, BAR_H_DIP),
        );
        push_control_frame_regions(
            &mut report,
            &id,
            [nx, row3_bar_y],
            scale,
            &bar.layout,
            false,
        );
        report.push_region(
            format!("row3.caption.{idx}"),
            None,
            "text",
            DipRect::new(
                nx - 42.0,
                row3_strip_y + STRIP_H_DIP + 8.0,
                draw_w + 84.0,
                16.0,
            ),
        );
    }
    report.push_region("row3.tooltip_on", None, "tooltip", tip_rect);
    report.push_region("row3.tooltip_off", None, "tooltip", tip_off_rect);
    report.push_region(
        "row3.caption.tooltip_on",
        None,
        "text",
        DipRect::new(tip_rect.x, tip_rect.y - 18.0, tip_rect.w.max(120.0), 16.0),
    );
    report.push_region(
        "row3.caption.tooltip_off",
        None,
        "text",
        DipRect::new(
            tip_off_rect.x,
            tip_off_rect.y - 18.0,
            tip_off_rect.w.max(120.0),
            16.0,
        ),
    );
    let report_name = report.write_alongside_png(directory, &filename)?;
    Ok((filename, report_name))
}

#[allow(clippy::too_many_arguments)]
fn render_lyric_bar_image(
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    skin: &Skin,
    prefs: &Preferences,
    song: &Arc<Song>,
    cover: Option<DecodedCover>,
    composition: &Composition,
    options: FrameOptions,
    doc: &LyricsDocument,
    playback_ms: f64,
    tune: TaskbarLyricTune,
    w_dip: f32,
    h_dip: f32,
) -> Result<RenderedBar, String> {
    let scale = EXPORT_DPI as f32 / 96.0;
    let w_px = (w_dip * scale).round() as u32;
    let h_px = (h_dip * scale).round() as u32;
    let slot = Rect {
        x: 0,
        y: 0,
        w: w_px as i32,
        h: h_px as i32,
    };
    let ctrl_frame =
        ControlFrame::new_with_options(slot, false, EXPORT_DPI, Some(song), composition, options)
            .ok_or("failed to build export lyric taskbar frame")?;
    let lyrics_rect = ctrl_frame
        .lyrics
        .ok_or("export lyric frame missing lyrics slot")?;
    let lyrics_dip = DipRect::new(
        lyrics_rect.x as f32 / scale,
        lyrics_rect.y as f32 / scale,
        lyrics_rect.w as f32 / scale,
        lyrics_rect.h as f32 / scale,
    );
    let mut lyric_view = LyricView::new_taskbar(tune);
    lyric_view.set_policy(MotionPolicy::Standard);
    lyric_view.set_document(Some(doc.clone()), "");
    let _ = lyric_view.update(
        fonts,
        skin,
        lyrics_dip,
        playback_ms,
        true,
        0.016,
        FontFamily::Named(&skin.typography.sans_family),
    );

    let visible = Visible::new(
        ctrl_frame,
        Composition::new(&[], true),
        Some(Arc::clone(song)),
        cover,
        1,
    );
    let marquee = MarqueeState::new();
    let state = MediaRenderState {
        skin,
        metrics_skin: None,
        timer_skin: None,
        bg_luminance: None,
        prefs,
        lyric_view: Some(&lyric_view),
        quick_launch: None,
        spectrum: None,
        spectrum_peaks: None,
        spectrum_wave_phase: 0.0,
        spectrum_onset_flux: 0.0,
        metrics: &[],
        metric_cycle_index: 0,
        timer_snapshot: None,
        timer_now_unix_ms: 0,
        marquee: &marquee,
        measured_title_width_dip: None,
        progress: Some(0.42),
        phase: 0.0,
        hovered_cover: false,
        hovered_zone: HitZone::None,
        hover_zone_t: 0.0,
        media_presence_t: 1.0,
        cover_hover_zoom_t: 0.0,
        inline_blur_t: 0.0,
        hovered_inline_button: None,
        pressed_inline_button: None,
        hovered_button: None,
        pressed_button: None,
        edit_mode: false,
        edit_visual: None,
    };
    let target = offscreen::try_target(device, [w_px, h_px])?;
    let encoder = bar_draw.encode_offscreen(
        sheet_renderer,
        device,
        queue,
        &target,
        &visible,
        &state,
        fonts,
    )?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    let image = sheet_renderer.image(device, queue, [w_px, h_px], &pixels)?;
    let layout = visible.frame;
    Ok(RenderedBar {
        image,
        layout,
        width_dip: w_dip,
    })
}

#[allow(clippy::too_many_arguments)]
fn render_note_bar_image(
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    skin: &Skin,
    prefs: &Preferences,
    composition: &Composition,
    options: FrameOptions,
    visual: &QuickLaunchVisualFrame,
    current_icon: Option<&ExtractedIcon>,
    outgoing_icon: Option<&ExtractedIcon>,
) -> Result<RenderedBar, String> {
    let scale = EXPORT_DPI as f32 / 96.0;
    let slot_w_px = (NOTE_BAR_W_DIP * scale).round() as u32;
    let h_px = (BAR_H_DIP * scale).round() as u32;
    let slot = Rect {
        x: 0,
        y: 0,
        w: slot_w_px as i32,
        h: h_px as i32,
    };
    let ctrl_frame =
        ControlFrame::new_with_options(slot, false, EXPORT_DPI, None, composition, options)
            .ok_or("failed to build export note taskbar frame")?;
    let w_px = (ctrl_frame.body.w as u32).max(1);
    let visible = Visible::new(ctrl_frame, Composition::new(&[], false), None, None, 1);
    let marquee = MarqueeState::new();
    let state = MediaRenderState {
        skin,
        metrics_skin: None,
        timer_skin: None,
        bg_luminance: None,
        prefs,
        lyric_view: None,
        quick_launch: Some(QuickLaunchRender {
            visual,
            current_icon,
            outgoing_icon,
        }),
        spectrum: None,
        spectrum_peaks: None,
        spectrum_wave_phase: 0.0,
        spectrum_onset_flux: 0.0,
        metrics: &[],
        metric_cycle_index: 0,
        timer_snapshot: None,
        timer_now_unix_ms: 0,
        marquee: &marquee,
        measured_title_width_dip: None,
        progress: None,
        phase: 0.0,
        hovered_cover: false,
        hovered_zone: HitZone::None,
        hover_zone_t: 0.0,
        media_presence_t: 0.0,
        cover_hover_zoom_t: 0.0,
        inline_blur_t: 0.0,
        hovered_inline_button: None,
        pressed_inline_button: None,
        hovered_button: None,
        pressed_button: None,
        edit_mode: false,
        edit_visual: None,
    };
    let target = offscreen::try_target(device, [w_px, h_px])?;
    let encoder = bar_draw.encode_offscreen(
        sheet_renderer,
        device,
        queue,
        &target,
        &visible,
        &state,
        fonts,
    )?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    let image = sheet_renderer.image(device, queue, [w_px, h_px], &pixels)?;
    let layout = visible.frame;
    Ok(RenderedBar {
        image,
        layout,
        width_dip: w_px as f32 / scale,
    })
}

fn long_word_lyrics() -> LyricsDocument {
    let words = vec![
        Word {
            start_ms: 0,
            end_ms: 600,
            text: "风穿过".into(),
        },
        Word {
            start_ms: 600,
            end_ms: 1400,
            text: "城市高架".into(),
        },
        Word {
            start_ms: 1400,
            end_ms: 2300,
            text: "桥下闪烁".into(),
        },
        Word {
            start_ms: 2300,
            end_ms: 3300,
            text: "不息的霓虹".into(),
        },
        Word {
            start_ms: 3300,
            end_ms: 4200,
            text: "与潮湿晚风".into(),
        },
        Word {
            start_ms: 4200,
            end_ms: 5200,
            text: "一路向远方".into(),
        },
        Word {
            start_ms: 5200,
            end_ms: 6000,
            text: "轻轻奔跑".into(),
        },
        Word {
            start_ms: 6000,
            end_ms: 7000,
            text: "直到天亮".into(),
        },
    ];
    LyricsDocument {
        format: Format::Yrc,
        content: LyricsContent::Lyrics,
        lines: vec![Line {
            start_ms: 0,
            end_ms: 7000,
            text: "风穿过城市高架桥下闪烁不息的霓虹与潮湿晚风一路向远方轻轻奔跑直到天亮".into(),
            translation: Some(
                "Wind drifts past glowing neon lights beneath the city overpass until dawn breaks"
                    .into(),
            ),
            romanization: None,
            words,
            is_background: false,
        }],
    }
}

fn plain_long_lrc_lyrics() -> LyricsDocument {
    LyricsDocument {
        format: Format::Lrc,
        content: LyricsContent::Lyrics,
        lines: vec![Line {
            start_ms: 0,
            end_ms: 5000,
            text: "这是一条没有逐字时间戳的普通超长歌词用来展示平滑慢滚效果而非省略号截断".into(),
            translation: Some("A plain LRC line smoothly panning across the taskbar slot".into()),
            romanization: None,
            words: Vec::new(),
            is_background: false,
        }],
    }
}

fn single_line_lyrics() -> LyricsDocument {
    LyricsDocument {
        format: Format::Yrc,
        content: LyricsContent::Lyrics,
        lines: vec![Line {
            start_ms: 0,
            end_ms: 5000,
            text: "每一帧都保持克制与通透".into(),
            translation: None,
            romanization: None,
            words: vec![
                Word {
                    start_ms: 0,
                    end_ms: 1200,
                    text: "每一帧".into(),
                },
                Word {
                    start_ms: 1200,
                    end_ms: 2200,
                    text: "都保持".into(),
                },
                Word {
                    start_ms: 2200,
                    end_ms: 3600,
                    text: "克制与".into(),
                },
                Word {
                    start_ms: 3600,
                    end_ms: 5000,
                    text: "通透".into(),
                },
            ],
            is_background: false,
        }],
    }
}

fn mock_app_icon(c0: [u8; 3], c1: [u8; 3]) -> ExtractedIcon {
    let side = 64_u32;
    let mut pixels = vec![0_u8; (side * side * 4) as usize];
    let center = (side as f32 - 1.0) * 0.5;
    for y in 0..side {
        for x in 0..side {
            let u = x as f32 / (side - 1) as f32;
            let v = y as f32 / (side - 1) as f32;
            let t = (u * 0.6 + v * 0.4).clamp(0.0, 1.0);
            let mut r = f32::from(c0[0]) * (1.0 - t) + f32::from(c1[0]) * t;
            let mut g = f32::from(c0[1]) * (1.0 - t) + f32::from(c1[1]) * t;
            let mut b = f32::from(c0[2]) * (1.0 - t) + f32::from(c1[2]) * t;
            let dist = (x as f32 - center).hypot(y as f32 - center) / (side as f32 * 0.5);
            if (0.34..0.52).contains(&dist) || dist < 0.16 {
                r = r * 0.2 + 255.0 * 0.8;
                g = g * 0.2 + 255.0 * 0.8;
                b = b * 0.2 + 255.0 * 0.8;
            }
            let idx = ((y * side + x) * 4) as usize;
            pixels[idx] = r.round() as u8;
            pixels[idx + 1] = g.round() as u8;
            pixels[idx + 2] = b.round() as u8;
            pixels[idx + 3] = 255;
        }
    }
    ExtractedIcon {
        pixels: Arc::from(pixels),
        size: [side, side],
    }
}

#[allow(clippy::too_many_arguments)]
fn render_full_bar_image(
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    skin: &Skin,
    prefs: &Preferences,
    song: &Arc<Song>,
    cover: Option<DecodedCover>,
    composition: &Composition,
    options: FrameOptions,
    doc: Option<&LyricsDocument>,
    playback_ms: f64,
    spectrum: Option<&[f32]>,
    metrics: &[af_widgets::MetricSample],
    w_dip: f32,
    h_dip: f32,
) -> Result<RenderedBar, String> {
    render_full_bar_image_with_peaks(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        skin,
        prefs,
        song,
        cover,
        composition,
        options,
        doc,
        playback_ms,
        spectrum,
        spectrum,
        metrics,
        w_dip,
        h_dip,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_full_bar_image_with_peaks(
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    skin: &Skin,
    prefs: &Preferences,
    song: &Arc<Song>,
    cover: Option<DecodedCover>,
    composition: &Composition,
    options: FrameOptions,
    doc: Option<&LyricsDocument>,
    playback_ms: f64,
    spectrum: Option<&[f32]>,
    spectrum_peaks: Option<&[f32]>,
    metrics: &[af_widgets::MetricSample],
    w_dip: f32,
    h_dip: f32,
) -> Result<RenderedBar, String> {
    let scale = EXPORT_DPI as f32 / 96.0;
    let w_px = (w_dip * scale).round() as u32;
    let h_px = (h_dip * scale).round() as u32;
    let slot = Rect {
        x: 0,
        y: 0,
        w: w_px as i32,
        h: h_px as i32,
    };
    let ctrl_frame =
        ControlFrame::new_with_options(slot, false, EXPORT_DPI, Some(song), composition, options)
            .ok_or("failed to build export full taskbar frame")?;
    let mut lyric_view = None;
    if prefs.media_bar.lyrics_lines > 0
        && let (Some(lyrics_rect), Some(doc)) = (ctrl_frame.lyrics, doc)
    {
        let lyrics_dip = DipRect::new(
            lyrics_rect.x as f32 / scale,
            lyrics_rect.y as f32 / scale,
            lyrics_rect.w as f32 / scale,
            lyrics_rect.h as f32 / scale,
        );
        let mut lv = LyricView::new_taskbar(taskbar_lyric_tune_from_prefs(prefs));
        lv.set_policy(MotionPolicy::Standard);
        lv.set_document(Some(doc.clone()), "");
        let _ = lv.update(
            fonts,
            skin,
            lyrics_dip,
            playback_ms,
            true,
            0.016,
            FontFamily::Named(&skin.typography.sans_family),
        );
        lyric_view = Some(lv);
    }

    let visible = Visible::new(
        ctrl_frame,
        Composition::new(&[], true),
        Some(Arc::clone(song)),
        cover,
        1,
    );
    let marquee = MarqueeState::new();
    let state = MediaRenderState {
        skin,
        metrics_skin: None,
        timer_skin: None,
        bg_luminance: None,
        prefs,
        lyric_view: lyric_view.as_ref(),
        quick_launch: None,
        spectrum,
        spectrum_peaks,
        spectrum_wave_phase: 2.6,
        spectrum_onset_flux: 0.65,
        metrics,
        metric_cycle_index: 0,
        timer_snapshot: None,
        timer_now_unix_ms: 0,
        marquee: &marquee,
        measured_title_width_dip: None,
        progress: Some(0.42),
        phase: 0.62,
        hovered_cover: false,
        hovered_zone: HitZone::None,
        hover_zone_t: 0.0,
        media_presence_t: 1.0,
        cover_hover_zoom_t: 0.0,
        inline_blur_t: 0.0,
        hovered_inline_button: None,
        pressed_inline_button: None,
        hovered_button: None,
        pressed_button: None,
        edit_mode: false,
        edit_visual: None,
    };
    let target = offscreen::try_target(device, [w_px, h_px])?;
    let encoder = bar_draw.encode_offscreen(
        sheet_renderer,
        device,
        queue,
        &target,
        &visible,
        &state,
        fonts,
    )?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    let image = sheet_renderer.image(device, queue, [w_px, h_px], &pixels)?;
    let layout = visible.frame;
    Ok(RenderedBar {
        image,
        layout,
        width_dip: w_dip,
    })
}

#[allow(clippy::too_many_arguments)]
fn render_bar_image(
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    skin: &Skin,
    prefs: &Preferences,
    song: &Arc<Song>,
    cover: Option<DecodedCover>,
    composition: &Composition,
    options: FrameOptions,
    w_dip: f32,
    h_dip: f32,
) -> Result<RenderedBar, String> {
    let scale = EXPORT_DPI as f32 / 96.0;
    let w_px = (w_dip * scale).round() as u32;
    let h_px = (h_dip * scale).round() as u32;
    let slot = Rect {
        x: 0,
        y: 0,
        w: w_px as i32,
        h: h_px as i32,
    };
    let ctrl_frame =
        ControlFrame::new_with_options(slot, false, EXPORT_DPI, Some(song), composition, options)
            .ok_or("failed to build export taskbar frame")?;
    let visible = Visible::new(
        ctrl_frame,
        Composition::new(&[], true),
        Some(Arc::clone(song)),
        cover,
        1,
    );
    let marquee = MarqueeState::new();
    let state = MediaRenderState {
        skin,
        metrics_skin: None,
        timer_skin: None,
        bg_luminance: None,
        prefs,
        lyric_view: None,
        quick_launch: None,
        spectrum: None,
        spectrum_peaks: None,
        spectrum_wave_phase: 0.0,
        spectrum_onset_flux: 0.0,
        metrics: &[],
        metric_cycle_index: 0,
        timer_snapshot: None,
        timer_now_unix_ms: 0,
        marquee: &marquee,
        measured_title_width_dip: None,
        progress: Some(0.42),
        phase: 0.0,
        hovered_cover: false,
        hovered_zone: HitZone::None,
        hover_zone_t: 0.0,
        media_presence_t: 1.0,
        cover_hover_zoom_t: 0.0,
        inline_blur_t: 0.0,
        hovered_inline_button: None,
        pressed_inline_button: None,
        hovered_button: None,
        pressed_button: None,
        edit_mode: false,
        edit_visual: None,
    };
    let target = offscreen::try_target(device, [w_px, h_px])?;
    let encoder = bar_draw.encode_offscreen(
        sheet_renderer,
        device,
        queue,
        &target,
        &visible,
        &state,
        fonts,
    )?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    let image = sheet_renderer.image(device, queue, [w_px, h_px], &pixels)?;
    let layout = visible.frame;
    Ok(RenderedBar {
        image,
        layout,
        width_dip: w_dip,
    })
}

type WallpaperCache = HashMap<([u32; 2], WallpaperTheme), Image>;

fn cached_wallpaper<'c>(
    cache: &'c mut WallpaperCache,
    renderer: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size_px: [u32; 2],
    skin: &Skin,
) -> Result<Option<&'c Image>, String> {
    let theme = WallpaperTheme::from_skin(skin);
    if theme == WallpaperTheme::HighContrast {
        return Ok(None);
    }
    let key = (size_px, theme);
    let image = match cache.entry(key) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            let built =
                export_wallpaper::build_wallpaper_image(renderer, device, queue, size_px, theme)?;
            entry.insert(built)
        }
    };
    Ok(Some(image))
}

fn draw_sheet_background<'a>(frame: &mut Frame<'a>, skin: &Skin, bg_image: Option<&'a Image>) {
    draw_sheet_background_sized(frame, skin, SHEET_W_DIP, SHEET_H_DIP, bg_image);
}

fn draw_sheet_background_sized<'a>(
    frame: &mut Frame<'a>,
    skin: &Skin,
    w: f32,
    h: f32,
    bg_image: Option<&'a Image>,
) {
    export_wallpaper::draw_wallpaper(frame, DipRect::new(0.0, 0.0, w, h), bg_image, skin);
}

fn draw_taskbar_strip(frame: &mut Frame<'_>, rect: DipRect, skin: &Skin) {
    export_wallpaper::draw_taskbar_dock_strip(frame, rect, skin);
}

fn draw_glass_backing(
    frame: &mut Frame<'_>,
    rect: DipRect,
    radius: f32,
    skin: &Skin,
    backdrop_active: bool,
) {
    if !backdrop_active {
        return;
    }
    let tint = match skin.surface_taskbar {
        SurfaceMaterial::NativeGlass { tint, .. } => tint,
        _ => skin.colors.card,
    };
    frame.effect(
        Layer::new(rect),
        Frame::new(frame.dpi, frame.time),
        None,
        Effect::Glass {
            radius_dip: 14.0,
            corner_dip: radius,
            tint,
        },
    );
}

fn mock_wide_cover_16_9() -> DecodedCover {
    let w = 320_u32;
    let h = 180_u32;
    let mut pixels = vec![0_u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            let stripe = ((x / 20) + (y / 20)) % 2 == 0;
            let border = x < 6 || x >= w - 6 || y < 6 || y >= h - 6;
            let center_band = (fy - 0.5).abs() < 0.14 && (fx - 0.5).abs() < 0.36;
            let (r, g, b) = if border {
                (250, 210, 90)
            } else if center_band {
                (240, 245, 255)
            } else if stripe {
                (
                    (36.0 + fx * 120.0) as u8,
                    (78.0 + fy * 110.0) as u8,
                    (165.0 + (1.0 - fx) * 70.0) as u8,
                )
            } else {
                (
                    (24.0 + fx * 90.0) as u8,
                    (54.0 + fy * 95.0) as u8,
                    (130.0 + (1.0 - fx) * 65.0) as u8,
                )
            };
            pixels[idx] = r;
            pixels[idx + 1] = g;
            pixels[idx + 2] = b;
            pixels[idx + 3] = 255;
        }
    }
    let dominant_seed = crate::native::preferences::Preferences::dominant_cover_seed(&pixels);
    let average_luminance = af_skin::average_luminance(&pixels);
    let edge_luminance = af_skin::edge_luminance(&pixels, w, h);
    let edge_color = af_skin::edge_color(&pixels, w, h);
    DecodedCover {
        size: [w, h],
        pixels: pixels.into(),
        dominant_seed,
        average_luminance,
        edge_luminance,
        edge_color,
    }
}

fn quest_english_lyric_doc() -> LyricsDocument {
    let words = vec![
        Word {
            start_ms: 0,
            end_ms: 400,
            text: "Do ".into(),
        },
        Word {
            start_ms: 400,
            end_ms: 800,
            text: "not ".into(),
        },
        Word {
            start_ms: 800,
            end_ms: 1400,
            text: "abandon ".into(),
        },
        Word {
            start_ms: 1400,
            end_ms: 1900,
            text: "your ".into(),
        },
        Word {
            start_ms: 1900,
            end_ms: 2500,
            text: "quest".into(),
        },
    ];
    LyricsDocument {
        format: Format::Qrc,
        content: LyricsContent::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3500,
                text: "Do not abandon your quest".into(),
                translation: Some("不要放弃追寻".into()),
                romanization: None,
                words,
                is_background: false,
            },
            Line {
                start_ms: 3500,
                end_ms: 7000,
                text: "Keep moving past the cloudy height".into(),
                translation: Some("穿过云层继续前行".into()),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    }
}

fn export_visual_refine_sheet(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<(String, String), String> {
    const W: f32 = 960.0;
    const H: f32 = 430.0;
    let scale = EXPORT_DPI as f32 / 96.0;
    let wide_cover = mock_wide_cover_16_9();
    let quest_doc = quest_english_lyric_doc();
    let quest_song = Arc::new(Song::new(
        "export-refine",
        1,
        &MediaSession {
            key: "quest-wide".into(),
            source_id: "chrome.exe".into(),
            generation: 1,
            playback: Playback::Playing,
            track: Some(Track {
                title: "Do not abandon your quest".into(),
                artist: "不要放弃追寻".into(),
                album: String::new(),
                artwork_available: true,
                is_video: true,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: None,
            commands: vec![MediaAction::Pause, MediaAction::Previous, MediaAction::Next],
        },
    ));
    let spectrum = [
        0.48_f32, 0.72, 0.99, 0.86, 0.62, 0.96, 0.78, 0.46, 0.68, 0.92, 0.70, 0.44, 0.80, 0.98,
        0.64, 0.45, 0.76, 0.58, 0.42, 0.66, 0.48, 0.36,
    ];
    let peaks = [
        0.58_f32, 0.82, 1.00, 0.94, 0.74, 1.00, 0.86, 0.58, 0.78, 0.98, 0.80, 0.56, 0.88, 1.00,
        0.74, 0.56, 0.84, 0.68, 0.54, 0.76, 0.58, 0.48,
    ];
    let metrics_cpu = [af_widgets::MetricSample {
        kind: af_widgets::MetricItemKind::Cpu,
        label: "CPU",
        value_text: "7%".into(),
        ratio: 0.07,
        history: vec![0.05, 0.07],
    }];

    let dark_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let light_skin = Skin::builtin(BuiltinSkinId::LightMinimal);
    let mut dark_prefs = Preferences::default();
    dark_prefs.appearance.theme = BuiltinSkinId::DarkFrosted.as_str().to_owned();
    dark_prefs.system_light = false;
    let mut light_prefs = Preferences::default();
    light_prefs.appearance.theme = BuiltinSkinId::LightMinimal.as_str().to_owned();
    light_prefs.system_light = true;

    let comp = Composition::new(dark_prefs.blocks("primary"), true);
    let mut wide_opts = frame_options_from_prefs(&dark_prefs, true);
    wide_opts.cover_aspect = Some(wide_cover.aspect_ratio());
    let wide_bar_w_dip = 460.0_f32;
    let bar_dark_wide = render_full_bar_image_with_peaks(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        &dark_skin,
        &dark_prefs,
        &quest_song,
        Some(wide_cover.clone()),
        &comp,
        wide_opts,
        Some(&quest_doc),
        1050.0,
        Some(&spectrum),
        Some(&peaks),
        &metrics_cpu,
        wide_bar_w_dip,
        BAR_H_DIP,
    )?;
    let bar_light_wide = render_full_bar_image_with_peaks(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        &light_skin,
        &light_prefs,
        &quest_song,
        Some(wide_cover),
        &comp,
        wide_opts,
        Some(&quest_doc),
        1050.0,
        Some(&spectrum),
        Some(&peaks),
        &metrics_cpu,
        wide_bar_w_dip,
        BAR_H_DIP,
    )?;

    // 静止态普通歌名（无逐字）校验顶部升部与清晰度
    let mut static_prefs = Preferences::default();
    static_prefs.appearance.theme = BuiltinSkinId::DarkFrosted.as_str().to_owned();
    static_prefs.system_light = false;
    static_prefs.media_bar.lyrics_lines = 0;
    let bar_dark_static = render_full_bar_image_with_peaks(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        &dark_skin,
        &static_prefs,
        &quest_song,
        None,
        &comp,
        frame_options_from_prefs(&static_prefs, true),
        None,
        0.0,
        Some(&spectrum),
        Some(&peaks),
        &metrics_cpu,
        400.0,
        BAR_H_DIP,
    )?;

    let caps = HoverCapabilities {
        playing: true,
        can_previous: true,
        can_play_pause: true,
        can_next: true,
        show_queue: true,
        pending_output: false,
        pending_input: false,
        pending_volume: false,
    };
    let actions = hover_actions(true);
    // 交叉传入相反极性的基座皮肤，展示无底壳悬停条在深/浅背景上的自适应翻转对比度。
    let dark_hover_skin = resolve_adaptive_hover_skin(&light_skin, Some(false));
    let light_hover_skin = resolve_adaptive_hover_skin(&dark_skin, Some(true));
    let dark_icons = rasterize_hover_icon_pairs(
        sheet_renderer,
        device,
        queue,
        EXPORT_DPI,
        &actions,
        caps,
        &dark_hover_skin,
    );
    let light_icons = rasterize_hover_icon_pairs(
        sheet_renderer,
        device,
        queue,
        EXPORT_DPI,
        &actions,
        caps,
        &light_hover_skin,
    );

    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    // 上半区深色背景，下半区浅色背景（检验透明控制条在浅/深双背景的可读性）
    frame.quad(
        DipRect::new(0.0, 0.0, W, H * 0.52),
        0.0,
        Paint::Solid([18, 22, 32, 255]),
    );
    frame.quad(
        DipRect::new(0.0, H * 0.52, W, H * 0.48),
        0.0,
        Paint::Solid([238, 241, 247, 255]),
    );

    let fam = FontFamily::Named(&dark_skin.typography.sans_family);
    frame.text_spec(TextSpec {
        text: "深色任务栏 · 16:9 非方形封面全高对称圆角 + 透明控制条(无蓝底) + 正常字重 ToolTip + 放大频谱与监控",
        bounds: DipRect::new(24.0, 10.0, W - 48.0, 18.0),
        size_dip: 12.0,
        line_height_dip: Some(18.0),
        color: dark_skin.colors.foreground,
        weight: dark_skin.typography.weights.regular,
        family: fam,
        align: TextAlign::Left,
    });

    // 深色任务栏条带 + 16:9 封面宽条 + 右侧静止歌名对照
    let dark_strip_y = 148.0;
    draw_taskbar_strip(
        &mut frame,
        DipRect::new(24.0, dark_strip_y, W - 48.0, STRIP_H_DIP),
        &dark_skin,
    );
    let dark_bar_y = dark_strip_y + (STRIP_H_DIP - BAR_H_DIP) * 0.5;
    frame.quad(
        DipRect::new(36.0, dark_bar_y, wide_bar_w_dip, BAR_H_DIP),
        0.0,
        Paint::Image(&bar_dark_wide.image),
    );
    frame.quad(
        DipRect::new(520.0, dark_bar_y, 400.0, BAR_H_DIP),
        0.0,
        Paint::Image(&bar_dark_static.image),
    );

    // 透明控制条（深色背景，悬停在 PlayPause 校验无蓝底与统一高亮）
    let dark_hover_scene = build_hover_bar_scene(
        [
            108.0,
            dark_bar_y
                - GAP_ABOVE_BAR_DIP
                - dark_hover_skin.controls.toolbar_button_dip
                - dark_hover_skin.controls.toolbar_padding_y_dip * 2.0,
        ],
        TaskbarEdge::Bottom,
        &actions,
        caps,
        Some(HoverAction::PlayPause),
        None,
        &dark_icons,
        &dark_hover_skin,
        fonts,
    );
    let dark_tip_scene = build_tooltip_element("音频控制", None, &dark_skin, false).layout(
        fonts,
        &dark_skin,
        LayoutBounds::auto().at(310.0, 52.0),
    );
    dark_hover_scene.paint(&mut frame, &dark_hover_skin);
    paint_tooltip_scene(&mut frame, &dark_tip_scene, &dark_skin, false, 0.0);

    frame.text_spec(TextSpec {
        text: "浅色任务栏 · 16:9 封面全高对称圆角 + 透明控制条(对比背影高可读性) + 双行 ToolTip",
        bounds: DipRect::new(24.0, H * 0.52 + 10.0, W - 48.0, 18.0),
        size_dip: 12.0,
        line_height_dip: Some(18.0),
        color: light_skin.colors.foreground,
        weight: light_skin.typography.weights.regular,
        family: fam,
        align: TextAlign::Left,
    });

    // 浅色任务栏条带 + 16:9 封面宽条
    let light_strip_y = H - 24.0 - STRIP_H_DIP;
    draw_taskbar_strip(
        &mut frame,
        DipRect::new(24.0, light_strip_y, W - 48.0, STRIP_H_DIP),
        &light_skin,
    );
    let light_bar_y = light_strip_y + (STRIP_H_DIP - BAR_H_DIP) * 0.5;
    frame.quad(
        DipRect::new(36.0, light_bar_y, wide_bar_w_dip, BAR_H_DIP),
        0.0,
        Paint::Image(&bar_light_wide.image),
    );
    let light_hover_scene = build_hover_bar_scene(
        [
            108.0,
            light_bar_y
                - GAP_ABOVE_BAR_DIP
                - light_hover_skin.controls.toolbar_button_dip
                - light_hover_skin.controls.toolbar_padding_y_dip * 2.0,
        ],
        TaskbarEdge::Bottom,
        &actions,
        caps,
        Some(HoverAction::OutputDevice),
        None,
        &light_icons,
        &light_hover_skin,
        fonts,
    );
    let light_tip_scene =
        build_tooltip_element("音频控制", Some("点击展开歌词与队列"), &light_skin, false).layout(
            fonts,
            &light_skin,
            LayoutBounds::auto().at(540.0, light_bar_y - 68.0),
        );
    light_hover_scene.paint(&mut frame, &light_hover_skin);
    paint_tooltip_scene(&mut frame, &light_tip_scene, &light_skin, false, 0.0);

    let out_w = (W * scale).round() as u32;
    let out_h = (H * scale).round() as u32;
    let target = offscreen::try_target(device, [out_w, out_h])?;
    let encoder = sheet_renderer.encode(device, queue, &target, &frame, fonts)?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    let filename = "taskbar-visual-refine.png".to_owned();
    let img = image::RgbaImage::from_raw(out_w, out_h, pixels)
        .ok_or("failed to assemble visual refine image")?;
    img.save(directory.join(&filename))
        .map_err(|e| e.to_string())?;

    let mut report = DebugReport::new(
        "taskbar-visual-refine",
        &filename,
        EXPORT_DPI,
        [W, H],
        [out_w, out_h],
    );
    push_control_frame_regions(
        &mut report,
        "dark.wide_bar",
        [36.0, dark_bar_y],
        scale,
        &bar_dark_wide.layout,
        true,
    );
    push_control_frame_regions(
        &mut report,
        "light.wide_bar",
        [36.0, light_bar_y],
        scale,
        &bar_light_wide.layout,
        true,
    );
    let report_name = report.write_alongside_png(directory, &filename)?;
    Ok((filename, report_name))
}

#[allow(clippy::too_many_arguments)]
fn export_spectrum_styles_sheet(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    playing_song: &Arc<Song>,
    dark_cover_rgba: Option<DecodedCover>,
    light_cover_rgba: Option<DecodedCover>,
    composition: &Composition,
    options: FrameOptions,
    doc: Option<&LyricsDocument>,
    sample_spectrum: &[f32],
    sample_metrics: &[af_widgets::MetricSample],
    bar_w_dip: f32,
) -> Result<(String, String), String> {
    use af_contract::settings::SpectrumStyle;

    const STYLES: [(SpectrumStyle, &str); 9] = [
        (SpectrumStyle::Bars, "Bars · 默认纤细条形"),
        (SpectrumStyle::Area, "Area · 真多边形面积"),
        (SpectrumStyle::Waveform, "Waveform · 中心波形"),
        (SpectrumStyle::MirroredBars, "MirroredBars · 镜像无球柱"),
        (SpectrumStyle::Dots, "Dots · 等大圆珠尾迹"),
        (SpectrumStyle::SiriWave, "SiriWave · 单 Pass WGSL 丝绸"),
        (SpectrumStyle::SegmentShadow, "SegmentShadow · TE 暗影段码"),
        (SpectrumStyle::MatrixLed, "MatrixLed · Nothing 点阵 LED"),
        (SpectrumStyle::VfdMeter, "VfdMeter · VFD 横向三段荧光"),
    ];
    let scale = EXPORT_DPI as f32 / 96.0;
    let left_margin = 24.0;
    let col_gap = 20.0;
    let col_w = bar_w_dip + 24.0;
    let cols = 2usize;
    let rows_per_skin = STYLES.len().div_ceil(cols);
    let header_h = 46.0;
    let section_gap = 12.0;
    let row_h = STRIP_H_DIP + 22.0;
    let skin_block_h = 26.0 + rows_per_skin as f32 * row_h + section_gap;
    let sheet_w = left_margin * 2.0 + cols as f32 * col_w + (cols - 1) as f32 * col_gap;
    let sheet_h = header_h + BuiltinSkinId::ALL.len() as f32 * skin_block_h + 12.0;
    let peaks: Vec<f32> = sample_spectrum
        .iter()
        .map(|&v| (v + 0.14).min(1.0))
        .collect();

    let skins: Vec<Skin> = BuiltinSkinId::ALL.into_iter().map(Skin::builtin).collect();
    let section_titles: Vec<String> = skins
        .iter()
        .map(|s| format!("{}（{}）", s.name_zh, s.id))
        .collect();
    let mut frame = Frame::new(EXPORT_DPI, Duration::from_millis(620));
    let mut rendered_rows: Vec<(String, DipRect, &ControlFrame)> = Vec::new();
    let mut y_cursor = 0.0_f32;

    let mut bars: Vec<(BuiltinSkinId, SpectrumStyle, &'static str, RenderedBar)> = Vec::new();
    for (skin_id, skin) in BuiltinSkinId::ALL.into_iter().zip(&skins) {
        let mut prefs = Preferences::default();
        prefs.appearance.theme = skin_id.as_str().to_owned();
        prefs.appearance.taskbar_background = true;
        prefs.system_light = !skin.is_dark;
        prefs.system_transparency = !skin.high_contrast;
        prefs.system_contrast = skin.high_contrast.then_some(([255, 255, 255], [0, 0, 0]));
        let cover_rgba = if skin.is_dark {
            &dark_cover_rgba
        } else {
            &light_cover_rgba
        };
        for &(style, label) in &STYLES {
            prefs.media_bar.spectrum_style = style;
            let bar = render_full_bar_image_with_peaks(
                bar_draw,
                sheet_renderer,
                device,
                queue,
                fonts,
                skin,
                &prefs,
                playing_song,
                cover_rgba.clone(),
                composition,
                options,
                doc,
                5550.0,
                Some(sample_spectrum),
                Some(&peaks),
                sample_metrics,
                bar_w_dip,
                BAR_H_DIP,
            )?;
            bars.push((skin_id, style, label, bar));
        }
    }

    let dark_skin = &skins[0];
    let fam = FontFamily::Named(&dark_skin.typography.sans_family);
    frame.quad(
        DipRect::new(0.0, 0.0, sheet_w, header_h),
        0.0,
        Paint::Solid(dark_skin.colors.background),
    );
    frame.text_spec(TextSpec {
        text: "AFD 全部 9 款频谱精修 · 真实 48px 任务栏（满高 37 DIP / 满宽 112 DIP / 144 DPI）",
        bounds: DipRect::new(left_margin, 14.0, sheet_w - left_margin * 2.0, 20.0),
        size_dip: 12.5,
        line_height_dip: Some(20.0),
        color: dark_skin.colors.foreground,
        weight: dark_skin.typography.weights.semibold,
        family: fam,
        align: TextAlign::Left,
    });
    y_cursor += header_h;

    for (skin_idx, (skin, section_title)) in skins.iter().zip(&section_titles).enumerate() {
        frame.quad(
            DipRect::new(0.0, y_cursor, sheet_w, skin_block_h),
            0.0,
            Paint::Solid(skin.colors.background),
        );
        frame.text_spec(TextSpec {
            text: section_title,
            bounds: DipRect::new(
                left_margin,
                y_cursor + 5.0,
                sheet_w - left_margin * 2.0,
                18.0,
            ),
            size_dip: 11.5,
            line_height_dip: Some(18.0),
            color: skin.colors.foreground,
            weight: skin.typography.weights.semibold,
            family: FontFamily::Named(&skin.typography.sans_family),
            align: TextAlign::Left,
        });
        for (style_idx, &(_, _, label, ref bar)) in bars
            .iter()
            .skip(skin_idx * STYLES.len())
            .take(STYLES.len())
            .enumerate()
        {
            let col = style_idx % cols;
            let row = style_idx / cols;
            let rx = left_margin + col as f32 * (col_w + col_gap);
            let ry = y_cursor + 26.0 + row as f32 * row_h;
            frame.text_spec(TextSpec {
                text: label,
                bounds: DipRect::new(rx, ry, col_w, 16.0),
                size_dip: 10.5,
                line_height_dip: Some(16.0),
                color: if skin.high_contrast {
                    skin.colors.foreground
                } else {
                    skin.colors.muted_foreground
                },
                weight: skin.typography.weights.regular,
                family: FontFamily::Named(&skin.typography.sans_family),
                align: TextAlign::Left,
            });
            let strip_y = ry + 18.0;
            draw_taskbar_strip(
                &mut frame,
                DipRect::new(rx, strip_y, col_w, STRIP_H_DIP),
                skin,
            );
            let bar_x = rx + 12.0;
            let bar_y = strip_y + (STRIP_H_DIP - BAR_H_DIP) * 0.5;
            frame.quad(
                DipRect::new(bar_x, bar_y, bar_w_dip, BAR_H_DIP),
                0.0,
                Paint::Image(&bar.image),
            );
            rendered_rows.push((
                format!("{}.{}", skin.id, style_idx),
                DipRect::new(bar_x, bar_y, bar_w_dip, BAR_H_DIP),
                &bar.layout,
            ));
        }
        y_cursor += skin_block_h;
    }

    let out_w = (sheet_w * scale).round() as u32;
    let out_h = (sheet_h * scale).round() as u32;
    let target = offscreen::try_target(device, [out_w, out_h])?;
    let encoder = sheet_renderer.encode(device, queue, &target, &frame, fonts)?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    let filename = "taskbar-spectrum-styles.png".to_owned();
    let img = image::RgbaImage::from_raw(out_w, out_h, pixels)
        .ok_or("failed to assemble spectrum styles image")?;
    img.save(directory.join(&filename))
        .map_err(|e| e.to_string())?;

    let mut report = DebugReport::new(
        "taskbar-spectrum-styles",
        &filename,
        EXPORT_DPI,
        [sheet_w, sheet_h],
        [out_w, out_h],
    );
    for (id, rect, layout) in rendered_rows {
        push_control_frame_regions(&mut report, &id, [rect.x, rect.y], scale, layout, true);
    }
    let report_name = report.write_alongside_png(directory, &filename)?;
    Ok((filename, report_name))
}

#[allow(clippy::too_many_arguments)]
fn export_vertical_spectrum_sheet(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    playing_song: &Arc<Song>,
    dark_cover_rgba: Option<DecodedCover>,
    light_cover_rgba: Option<DecodedCover>,
    sample_spectrum: &[f32],
) -> Result<(String, String), String> {
    use af_contract::settings::SpectrumStyle;

    const STYLES: [(SpectrumStyle, &str); 9] = [
        (SpectrumStyle::Bars, "Bars"),
        (SpectrumStyle::Area, "Area"),
        (SpectrumStyle::Waveform, "Wave"),
        (SpectrumStyle::MirroredBars, "Mirror"),
        (SpectrumStyle::Dots, "Dots"),
        (SpectrumStyle::SiriWave, "Siri"),
        (SpectrumStyle::SegmentShadow, "Seg"),
        (SpectrumStyle::MatrixLed, "Matrix"),
        (SpectrumStyle::VfdMeter, "VFD"),
    ];
    let scale = EXPORT_DPI as f32 / 96.0;
    let bar_w_dip = BAR_H_DIP;
    let bar_h_dip = 176.0_f32;
    let strip_w_dip = STRIP_H_DIP;
    let strip_h_dip = bar_h_dip + 16.0;
    let col_w = 72.0_f32;
    let left_margin = 24.0;
    let header_h = 46.0;
    let skin_block_h = 26.0 + strip_h_dip + 28.0;
    let sheet_w = left_margin * 2.0 + STYLES.len() as f32 * col_w;
    let sheet_h = header_h + BuiltinSkinId::ALL.len() as f32 * skin_block_h + 12.0;

    let peaks: Vec<f32> = sample_spectrum
        .iter()
        .map(|&v| (v + 0.14).min(1.0))
        .collect();
    let v_blocks = default_taskbar_blocks(&[Unit::Cover, Unit::Spectrum])?;
    let v_comp = Composition::new(&v_blocks, true);
    let skins: Vec<Skin> = BuiltinSkinId::ALL.into_iter().map(Skin::builtin).collect();
    let mut bars: Vec<RenderedBar> = Vec::with_capacity(skins.len() * STYLES.len());

    for (skin_id, skin) in BuiltinSkinId::ALL.into_iter().zip(&skins) {
        let mut prefs = Preferences::default();
        prefs.appearance.theme = skin_id.as_str().to_owned();
        prefs.appearance.taskbar_background = true;
        prefs.system_light = !skin.is_dark;
        prefs.system_transparency = !skin.high_contrast;
        prefs.system_contrast = skin.high_contrast.then_some(([255, 255, 255], [0, 0, 0]));
        let opts = frame_options_from_prefs(&prefs, true);
        let w_px = (bar_w_dip * scale).round() as u32;
        let h_px = (bar_h_dip * scale).round() as u32;
        let slot = Rect {
            x: 0,
            y: 0,
            w: w_px as i32,
            h: h_px as i32,
        };
        let cover_rgba = if skin.is_dark {
            &dark_cover_rgba
        } else {
            &light_cover_rgba
        };
        for &(style, _) in &STYLES {
            prefs.media_bar.spectrum_style = style;
            let ctrl_frame = ControlFrame::new_with_options(
                slot,
                true,
                EXPORT_DPI,
                Some(playing_song),
                &v_comp,
                opts,
            )
            .ok_or("failed to build vertical taskbar frame")?;
            let visible = Visible::new(
                ctrl_frame,
                Composition::new(&[], true),
                Some(Arc::clone(playing_song)),
                cover_rgba.clone(),
                1,
            );
            let marquee = MarqueeState::new();
            let state = MediaRenderState {
                skin,
                metrics_skin: None,
                timer_skin: None,
                bg_luminance: None,
                prefs: &prefs,
                lyric_view: None,
                quick_launch: None,
                spectrum: Some(sample_spectrum),
                spectrum_peaks: Some(&peaks),
                spectrum_wave_phase: 2.6,
                spectrum_onset_flux: 0.65,
                metrics: &[],
                metric_cycle_index: 0,
                timer_snapshot: None,
                timer_now_unix_ms: 0,
                marquee: &marquee,
                measured_title_width_dip: None,
                progress: Some(0.42),
                phase: 0.62,
                hovered_cover: false,
                hovered_zone: HitZone::None,
                hover_zone_t: 0.0,
                media_presence_t: 1.0,
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                hovered_inline_button: None,
                pressed_inline_button: None,
                hovered_button: None,
                pressed_button: None,
                edit_mode: false,
                edit_visual: None,
            };
            let target = offscreen::try_target(device, [w_px, h_px])?;
            let encoder = bar_draw.encode_offscreen(
                sheet_renderer,
                device,
                queue,
                &target,
                &visible,
                &state,
                fonts,
            )?;
            let mut pixels = offscreen::read(device, queue, &target, encoder)?;
            offscreen::unpremultiply(&mut pixels);
            let image = sheet_renderer.image(device, queue, [w_px, h_px], &pixels)?;
            bars.push(RenderedBar {
                image,
                layout: visible.frame,
                width_dip: bar_w_dip,
            });
        }
    }

    let mut frame = Frame::new(EXPORT_DPI, Duration::from_millis(620));
    let dark_skin = &skins[0];
    frame.quad(
        DipRect::new(0.0, 0.0, sheet_w, header_h),
        0.0,
        Paint::Solid(dark_skin.colors.background),
    );
    frame.text_spec(TextSpec {
        text: "AFD 竖向 48px 任务栏全部 9 款频谱对照（纵向排频段 / 横向伸幅值 / 144 DPI）",
        bounds: DipRect::new(left_margin, 14.0, sheet_w - left_margin * 2.0, 20.0),
        size_dip: 12.5,
        line_height_dip: Some(20.0),
        color: dark_skin.colors.foreground,
        weight: dark_skin.typography.weights.semibold,
        family: FontFamily::Named(&dark_skin.typography.sans_family),
        align: TextAlign::Left,
    });

    let mut report = DebugReport::new(
        "taskbar-spectrum-vertical",
        "taskbar-spectrum-vertical.png",
        EXPORT_DPI,
        [sheet_w, sheet_h],
        [
            (sheet_w * scale).round() as u32,
            (sheet_h * scale).round() as u32,
        ],
    );
    let section_titles: Vec<String> = skins
        .iter()
        .map(|s| format!("{}（{}）", s.name_zh, s.id))
        .collect();
    let mut y_cursor = header_h;
    for (skin_idx, (skin, section_title)) in skins.iter().zip(&section_titles).enumerate() {
        frame.quad(
            DipRect::new(0.0, y_cursor, sheet_w, skin_block_h),
            0.0,
            Paint::Solid(skin.colors.background),
        );
        frame.text_spec(TextSpec {
            text: section_title,
            bounds: DipRect::new(
                left_margin,
                y_cursor + 5.0,
                sheet_w - left_margin * 2.0,
                18.0,
            ),
            size_dip: 11.5,
            line_height_dip: Some(18.0),
            color: skin.colors.foreground,
            weight: skin.typography.weights.semibold,
            family: FontFamily::Named(&skin.typography.sans_family),
            align: TextAlign::Left,
        });
        for (style_idx, &(_, label)) in STYLES.iter().enumerate() {
            let cx = left_margin + style_idx as f32 * col_w;
            let sx = cx + (col_w - strip_w_dip) * 0.5;
            let sy = y_cursor + 26.0;
            let fill = if skin.high_contrast {
                skin.colors.background
            } else if skin.is_dark {
                [20, 24, 34, 220]
            } else {
                [242, 245, 250, 228]
            };
            frame.quad(
                DipRect::new(sx, sy, strip_w_dip, strip_h_dip),
                0.0,
                Paint::Solid(fill),
            );
            let bx = sx + (strip_w_dip - bar_w_dip) * 0.5;
            let by = sy + (strip_h_dip - bar_h_dip) * 0.5;
            let bar = &bars[skin_idx * STYLES.len() + style_idx];
            frame.quad(
                DipRect::new(bx, by, bar_w_dip, bar_h_dip),
                0.0,
                Paint::Image(&bar.image),
            );
            frame.text_spec(TextSpec {
                text: label,
                bounds: DipRect::new(cx, sy + strip_h_dip + 4.0, col_w, 16.0),
                size_dip: 10.0,
                line_height_dip: Some(16.0),
                color: if skin.high_contrast {
                    skin.colors.foreground
                } else {
                    skin.colors.muted_foreground
                },
                weight: skin.typography.weights.regular,
                family: FontFamily::Named(&skin.typography.sans_family),
                align: TextAlign::Center,
            });
            push_control_frame_regions(
                &mut report,
                &format!("{}.{style_idx}", skin.id),
                [bx, by],
                scale,
                &bar.layout,
                false,
            );
        }
        y_cursor += skin_block_h;
    }

    let out_w = (sheet_w * scale).round() as u32;
    let out_h = (sheet_h * scale).round() as u32;
    let target = offscreen::try_target(device, [out_w, out_h])?;
    let encoder = sheet_renderer.encode(device, queue, &target, &frame, fonts)?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    let filename = "taskbar-spectrum-vertical.png".to_owned();
    let img = image::RgbaImage::from_raw(out_w, out_h, pixels)
        .ok_or("failed to assemble vertical spectrum image")?;
    img.save(directory.join(&filename))
        .map_err(|e| e.to_string())?;
    let report_name = report.write_alongside_png(directory, &filename)?;
    Ok((filename, report_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_oob_helpers_derive_from_real_preferences_without_panicking() {
        let prefs = Preferences::default();
        let playing_opts = frame_options_from_prefs(&prefs, true);
        let idle_opts = frame_options_from_prefs(&prefs, false);
        assert_eq!(
            playing_opts.hide_playback_buttons,
            effective_hover_controls_mode(prefs.media_bar.hover_controls_mode)
                == HoverControlsMode::External
        );
        assert!(!idle_opts.hide_playback_buttons);
        assert_eq!(
            playing_opts.bottom_progress,
            prefs.media_bar.bottom_progress_bar
        );

        let tune = taskbar_lyric_tune_from_prefs(&prefs);
        assert_eq!(
            tune.max_visible_lines,
            prefs.media_bar.lyrics_lines.clamp(1, 2)
        );
        assert_eq!(tune.word_by_word, prefs.media_bar.lyrics_word_by_word);

        let blocks = default_taskbar_blocks(&[Unit::Cover, Unit::TrackText, Unit::QuickLaunch])
            .expect("taskbar units have valid bounds");
        assert_eq!(blocks.len(), 3);
        assert!(blocks.iter().all(|b| {
            b.visible
                && b.unit
                    .spec()
                    .bounds(Mode::Taskbar)
                    .is_some_and(|bounds| bounds.contains(b.steps))
        }));
    }
}
