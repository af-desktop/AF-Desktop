//! `--acceptance-export <dir> [--verify]` 四合一离屏验收总览图与门禁入口。
//!
//! 严格仅向目标目录输出 4 张 144 DPI 验收 PNG 与 4 份同名 `DebugReport` JSON：
//! 1. `01-oob-and-appearance.png` / `.json`
//! 2. `02-taskbar-widgets-matrix.png` / `.json`
//! 3. `03-desktop-card-matrix.png` / `.json`
//! 4. `04-overlays-and-edit-ui.png` / `.json`
//!
//! `--verify` 模式下同时执行 4 份布局门禁与 `acceptance_gate::run_pixel_gate`，
//! 结果以 JSON 写入 stdout，任一失败返回 `Err` 令进程非零退出。

use std::{io::Write as _, path::Path, sync::Arc, time::Duration};

use af_audio::device::Direction;
use af_components::{Block, Mode, Unit};
use af_contract::{
    media::{MediaAction, MediaSession, Playback, Track},
    settings::{
        AccentSource, BackdropPreference, BlurredCoverStyle, CoverHoverMode, CoverProgressMode,
        FrostTint, HoverControlsMode, LyricWordEffect, MetricsLayoutMode, MetricsVisualStyle,
        SpectrumColorMode, SpectrumStyle, SurfaceMode, TaskbarPlacementMode, TextAlignMode,
        TextLayoutMode,
    },
    timer::{
        Mode as TimerMode, PomodoroConfig, PomodoroPhase, Snapshot as TimerSnapshot,
        State as TimerState,
    },
};
use af_lyrics::{Content as LyricsContent, Document as LyricsDocument, Format, Line, Word};
use af_motion::MotionPolicy;
use af_render::{
    Color, Effect, FontFamily, FontSystem, Frame, Image, Layer, Paint, Rect as DipRect, Renderer,
    TextAlign, TextSpec, offscreen,
};
use af_skin::{BuiltinSkinId, IconId, IconPackId, Skin, parse_hex_rgba, resolve_icon_svg};
use af_widgets::{
    ButtonMotion, LyricView, LyricWordEffectKind, MarqueeState, MetricItemKind, MetricSample,
    SurfaceFrame, TaskbarLyricTune, TrackText, measure_text_width_dip, resolve_timer_display,
};

use super::{
    acceptance_gate,
    controls::{self, Composition, Frame as ControlFrame, FrameOptions, Visible},
    design_lab::{
        BrandCoverTheme, COVER_PX, FROZEN_EXPORT_PLAYBACK_MS, MockDataPreset,
        mock_cover_rgba_for_theme, mock_track,
    },
    desktop_card::{
        COMPACT_HEIGHT_DIP, COMPACT_WIDTH_DIP, CONTROL_COUNT, CardContent, ControlVisuals,
        LYRICS_HEIGHT_DIP, LYRICS_WIDTH_DIP, SnappedEdges, compute_layout_at, desktop_lyric_style,
        draw_card_contents_into, draw_card_into, rasterize_control_icons,
        rasterize_placeholder_icon,
    },
    export_report::DebugReport,
    export_wallpaper::{
        WallpaperTheme, build_wallpaper_image, draw_taskbar_dock_strip, draw_wallpaper,
    },
    hover_bar::{
        HoverCapabilities, TaskbarEdge, compute_hover_layout, draw_cover_preview_card,
        draw_hover_controls_into, draw_tooltip_lines_into, measure_tooltip_lines_dip,
        preview_card_size_dip, rasterize_hover_icons, resolve_adaptive_hover_skin,
    },
    media::{DecodedCover, Song},
    overlays::{
        audio_control::{
            AudioControlDrawState, DropdownTarget, paint_audio_control_scenes,
            paint_dropdown_scenes, rasterize_audio_control_icons, solve_audio_control_layout,
            solve_dropdown_layout,
        },
        audio_shared::{
            AppMixerItem, AudioControlSnapshot, AudioDeviceItem, BatteryBadge, SpatialDisplayState,
        },
        compact_audio::{
            CompactAudioMode, CompactDrawState, paint_compact_scenes, solve_compact_layout_at,
        },
        edit_toolbar::{
            EditToolbarGroup, EditToolbarHit, EditToolbarState, EditUnitToggle, apply_unit_toggle,
            build_edit_toolbar_scene, draw_edit_toolbar_into,
        },
        menu_popup::{
            MenuItemModel, MenuLayout, build_menu_scene, draw_menu_into, rasterize_menu_icons,
        },
        surface::with_alpha,
        track_toast::{TrackToastContent, TrackToastLayout, draw_track_toast_into},
    },
    preferences::Preferences,
    quick_launch::QuickLaunchVisualFrame,
    render::{
        EditEdge, EditVisualState, MediaDraw, MediaRenderState, QuickLaunchRender, map_text_align,
    },
    timer_card::{
        ACTION_COUNT as TIMER_ACTION_COUNT, DEFAULT_HEIGHT_DIP as TIMER_DEFAULT_HEIGHT_DIP,
        DEFAULT_WIDTH_DIP as TIMER_DEFAULT_WIDTH_DIP, QUICK_COUNT as TIMER_QUICK_COUNT,
        TAB_COUNT as TIMER_TAB_COUNT, TimerCardContent, TimerCardModeTab, TimerControlVisuals,
        compute_timer_layout_at, draw_timer_card_into, format_timer_caption,
        rasterize_timer_control_icons,
    },
    visual::export::offscreen_device,
};
use crate::presentation::Rect;

pub(super) const EXPORT_DPI: u32 = 144;
const SCALE: f32 = EXPORT_DPI as f32 / 96.0;
const STRIP_H_DIP: f32 = 48.0;
pub(super) const BAR_H_DIP: f32 = 44.0;
const BAR_PAD_Y_DIP: f32 = (STRIP_H_DIP - BAR_H_DIP) * 0.5;
pub(super) const MARGIN_DIP: f32 = 24.0;
const CUSTOM_ACCENT_HEX: &str = "#E85D75";
const SYSTEM_ACCENT_RGBA: [u8; 4] = [0, 120, 212, 255];
const FROZEN_LYRIC_MS: f64 = 2350.0;
const LONG_CHINESE_MIC_NAME: &str = "麦克风阵列 (适用于数字麦克风的英特尔® 智音技术)";

const SAMPLE_SPECTRUM: [f32; 22] = [
    0.48, 0.72, 0.99, 0.86, 0.62, 0.96, 0.78, 0.46, 0.68, 0.92, 0.70, 0.44, 0.80, 0.98, 0.64, 0.45,
    0.76, 0.58, 0.42, 0.66, 0.48, 0.36,
];
const SAMPLE_PEAKS: [f32; 22] = [
    0.58, 0.82, 1.00, 0.94, 0.74, 1.00, 0.86, 0.58, 0.78, 0.98, 0.80, 0.56, 0.88, 1.00, 0.74, 0.56,
    0.84, 0.68, 0.54, 0.76, 0.58, 0.48,
];

const SHEET_1_NAME: &str = "01-oob-and-appearance.png";
const SHEET_2_NAME: &str = "02-taskbar-widgets-matrix.png";
const SHEET_3_NAME: &str = "03-desktop-card-matrix.png";
const SHEET_4_NAME: &str = "04-overlays-and-edit-ui.png";

pub(super) struct RenderedBar {
    pub(super) image: Image,
    layout: ControlFrame,
    pub(super) width_dip: f32,
    pub(super) pad_dip: f32,
}

#[derive(Clone, Copy)]
pub(super) struct BarRenderParams<'a> {
    pub(super) skin: &'a Skin,
    pub(super) prefs: &'a Preferences,
    pub(super) song: Option<&'a Arc<Song>>,
    pub(super) cover: Option<&'a DecodedCover>,
    pub(super) composition: &'a Composition,
    pub(super) options: FrameOptions,
    pub(super) lyrics_doc: Option<&'a LyricsDocument>,
    pub(super) playback_ms: f64,
    pub(super) spectrum: Option<&'a [f32]>,
    pub(super) peaks: Option<&'a [f32]>,
    pub(super) metrics: &'a [MetricSample],
    pub(super) quick_launch: Option<&'a QuickLaunchRender<'a>>,
    pub(super) progress: Option<f32>,
    pub(super) cover_hover_zoom_t: f32,
    pub(super) inline_blur_t: f32,
    pub(super) edit_mode: bool,
    pub(super) edit_visual: Option<&'a EditVisualState>,
    pub(super) width_dip: f32,
    pub(super) height_dip: f32,
}

pub(super) struct SheetOutput {
    pub(super) image: String,
    pub(super) report_name: String,
    pub(super) violations: Vec<String>,
}

pub(in crate::native) fn parse_export_args(
    args: &[String],
) -> Result<(&str, super::acceptance_export_sections::ExportSection, bool), String> {
    use super::acceptance_export_sections::ExportSection;
    const USAGE: &str = "Usage: --acceptance-export <directory> [--section all|oob|taskbar|desktop-card|overlays|spectrum|lyrics|timer] [--verify]";
    let mut dir: Option<&str> = None;
    let mut section = ExportSection::All;
    let mut verify = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--verify" {
            verify = true;
        } else if arg == "--section" {
            let next = args.get(i + 1).ok_or_else(|| USAGE.to_owned())?;
            section = ExportSection::parse(next)
                .ok_or_else(|| format!("Unknown --section '{next}'. {USAGE}"))?;
            i += 1;
        } else if let Some(val) = arg.strip_prefix("--section=") {
            section = ExportSection::parse(val)
                .ok_or_else(|| format!("Unknown --section '{val}'. {USAGE}"))?;
        } else if !arg.is_empty() && !arg.starts_with("--") && dir.is_none() {
            dir = Some(arg);
        } else {
            return Err(USAGE.into());
        }
        i += 1;
    }
    let directory = dir.ok_or_else(|| USAGE.to_owned())?;
    Ok((directory, section, verify))
}

pub(in crate::native) fn export(
    directory: &Path,
    section: super::acceptance_export_sections::ExportSection,
    verify: bool,
) -> Result<(), String> {
    use super::acceptance_export_sections::{
        ExportSection, export_section_lyrics, export_section_spectrum, export_section_timer,
    };
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let (adapter, device, queue) = offscreen_device()?;
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT)?;
    let mut bar_draw = MediaDraw::new();
    let mut fonts = af_render::new_font_system();

    let dark_cover_rgba =
        mock_cover_rgba_for_theme(MockDataPreset::Standard, BrandCoverTheme::Dark)
            .map(|px| DecodedCover::from_square(COVER_PX, px.into()));
    let light_cover_rgba =
        mock_cover_rgba_for_theme(MockDataPreset::Standard, BrandCoverTheme::Light)
            .map(|px| DecodedCover::from_square(COVER_PX, px.into()));
    let dark_cover_image = dark_cover_rgba
        .as_ref()
        .map(|c| renderer.image(&device, &queue, c.size, &c.pixels))
        .transpose()?;
    let light_cover_image = light_cover_rgba
        .as_ref()
        .map(|c| renderer.image(&device, &queue, c.size, &c.pixels))
        .transpose()?;
    let playing_song = make_playing_song("夜航星辰", "林澈 · 午夜漫游");
    let short_song = make_playing_song("晴空", "林澈");
    let long_song = make_playing_song(
        "Midnight Echoes 午夜回声 (Extended Acoustic Live Mix 2026)",
        "Sora Takahashi × 晚风电台",
    );
    let lyric_doc = traditional_lyrics_doc();
    let metrics = sample_metrics();

    let sheets: Vec<SheetOutput> = match section {
        ExportSection::All => vec![
            export_sheet_01_oob_and_appearance(
                directory,
                &mut bar_draw,
                &mut renderer,
                &device,
                &queue,
                &mut fonts,
                &playing_song,
                dark_cover_rgba.as_ref(),
                light_cover_rgba.as_ref(),
                &lyric_doc,
                &metrics,
            )?,
            export_sheet_02_taskbar_widgets(
                directory,
                &mut bar_draw,
                &mut renderer,
                &device,
                &queue,
                &mut fonts,
                &playing_song,
                &short_song,
                &long_song,
                dark_cover_rgba.as_ref(),
                &lyric_doc,
                &metrics,
            )?,
            export_sheet_03_desktop_cards(
                directory,
                &mut renderer,
                &device,
                &queue,
                &mut fonts,
                dark_cover_rgba.as_ref(),
                dark_cover_image.as_ref(),
                &lyric_doc,
            )?,
            export_sheet_04_overlays_and_edit(
                directory,
                &mut renderer,
                &device,
                &queue,
                &mut fonts,
                dark_cover_image.as_ref(),
                light_cover_image.as_ref(),
            )?,
        ],
        ExportSection::Oob => vec![export_sheet_01_oob_and_appearance(
            directory,
            &mut bar_draw,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
            &playing_song,
            dark_cover_rgba.as_ref(),
            light_cover_rgba.as_ref(),
            &lyric_doc,
            &metrics,
        )?],
        ExportSection::Taskbar => vec![export_sheet_02_taskbar_widgets(
            directory,
            &mut bar_draw,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
            &playing_song,
            &short_song,
            &long_song,
            dark_cover_rgba.as_ref(),
            &lyric_doc,
            &metrics,
        )?],
        ExportSection::DesktopCard => vec![export_sheet_03_desktop_cards(
            directory,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
            dark_cover_rgba.as_ref(),
            dark_cover_image.as_ref(),
            &lyric_doc,
        )?],
        ExportSection::Overlays => vec![export_sheet_04_overlays_and_edit(
            directory,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
            dark_cover_image.as_ref(),
            light_cover_image.as_ref(),
        )?],
        ExportSection::Spectrum => vec![export_section_spectrum(
            directory,
            &mut bar_draw,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
            &playing_song,
            dark_cover_rgba.as_ref(),
            light_cover_rgba.as_ref(),
            &metrics,
        )?],
        ExportSection::Lyrics => vec![export_section_lyrics(
            directory,
            &mut bar_draw,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
            &playing_song,
            dark_cover_rgba.as_ref(),
            dark_cover_image.as_ref(),
            &lyric_doc,
            &metrics,
        )?],
        ExportSection::Timer => vec![export_section_timer(
            directory,
            &mut bar_draw,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
            dark_cover_rgba.as_ref(),
            &metrics,
        )?],
    };

    let images: Vec<String> = sheets.iter().map(|s| s.image.clone()).collect();
    let reports: Vec<String> = sheets.iter().map(|s| s.report_name.clone()).collect();
    let mut layout_violations = Vec::new();
    for s in &sheets {
        for v in &s.violations {
            layout_violations.push(format!("{}: {v}", s.image));
        }
    }

    if verify {
        let pixel_gate =
            acceptance_gate::run_pixel_gate(&mut renderer, &device, &queue, &mut fonts)?;
        let layout_ok = layout_violations.is_empty();
        let pixel_ok = pixel_gate.is_ok();
        let ok = layout_ok && pixel_ok;
        let _ = writeln!(
            std::io::stdout(),
            "{}",
            serde_json::json!({
                "case_id": "acceptance-export",
                "section": section.as_str(),
                "verify": true,
                "ok": ok,
                "dpi": EXPORT_DPI,
                "adapter": adapter.name,
                "images": images,
                "reports": reports,
                "layout_ok": layout_ok,
                "layout_violations": layout_violations,
                "pixel_gate": pixel_gate,
            })
        );
        if !ok {
            return Err(format!(
                "acceptance gate failed: {} layout violation(s), {} determinism failure(s), {} dead toggle(s), {} a11y failure(s)",
                layout_violations.len(),
                pixel_gate.determinism_failures.len(),
                pixel_gate.dead_toggles.len(),
                pixel_gate.a11y_failures.len(),
            ));
        }
        return Ok(());
    }

    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "case_id": "acceptance-export",
            "section": section.as_str(),
            "verify": false,
            "dpi": EXPORT_DPI,
            "adapter": adapter.name,
            "images": images,
            "reports": reports,
        })
    );
    Ok(())
}

// ============================================================================
// Sheet 01: OOB Default & Appearance Matrix
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn export_sheet_01_oob_and_appearance(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    playing_song: &Arc<Song>,
    cover_rgba: Option<&DecodedCover>,
    light_cover_rgba: Option<&DecodedCover>,
    lyric_doc: &LyricsDocument,
    metrics: &[MetricSample],
) -> Result<SheetOutput, String> {
    const W: f32 = 1480.0;
    const H: f32 = 1392.0;
    const INNER_W: f32 = W - MARGIN_DIP * 2.0;

    let dark_skin = base_dark_skin();
    let light_skin_base = base_light_skin();
    let wp_dark = build_wallpaper_image(
        renderer,
        device,
        queue,
        dip_size_px(W, H),
        WallpaperTheme::Dark,
    )?;
    let light_card_rect = DipRect::new(MARGIN_DIP, 162.0, INNER_W, 92.0);
    let wp_light = build_wallpaper_image(
        renderer,
        device,
        queue,
        dip_size_px(light_card_rect.w, light_card_rect.h),
        WallpaperTheme::Light,
    )?;
    let light_blur_panel = DipRect::new(MARGIN_DIP, 714.0, INNER_W, 76.0);
    let wp_light_blur = build_wallpaper_image(
        renderer,
        device,
        queue,
        dip_size_px(light_blur_panel.w, light_blur_panel.h),
        WallpaperTheme::Light,
    )?;

    let cover_bytes = cover_rgba.map(|c| c.pixels.as_ref());
    let default_prefs = Preferences::default();
    let default_w_dip = default_prefs.main_island("primary").preferred_dip as f32;
    let default_playing_comp = Composition::new(default_prefs.blocks("primary"), true);
    let default_idle_comp = Composition::new(default_prefs.blocks("primary"), false);
    let idle_ql_visual = QuickLaunchVisualFrame {
        hover_t: 0.0,
        press_scale: 1.0,
        roll_t: 1.0,
        roll_dir: 1.0,
        current_path: None,
        outgoing_path: None,
    };
    let idle_ql = QuickLaunchRender {
        visual: &idle_ql_visual,
        current_icon: None,
        outgoing_icon: None,
    };

    // Band A: 真实 Preferences::default()（深色 + 浅色）
    let mut oob_dark_prefs = Preferences::default();
    oob_dark_prefs.system_light = false;
    oob_dark_prefs.system_accent = Some(SYSTEM_ACCENT_RGBA);
    let oob_dark_skin = oob_dark_prefs.resolve_skin(cover_bytes);
    let oob_dark_idle_skin = oob_dark_prefs.resolve_skin(None);
    let oob_dark_bar = render_bar_image(
        bar_draw,
        renderer,
        device,
        queue,
        fonts,
        BarRenderParams {
            skin: &oob_dark_skin,
            prefs: &oob_dark_prefs,
            song: Some(playing_song),
            cover: cover_rgba,
            composition: &default_playing_comp,
            options: FrameOptions::from_prefs(
                &oob_dark_prefs,
                &oob_dark_skin,
                true,
                false,
                None,
                1,
            ),
            lyrics_doc: Some(lyric_doc),
            playback_ms: FROZEN_LYRIC_MS,
            spectrum: Some(&SAMPLE_SPECTRUM),
            peaks: Some(&SAMPLE_PEAKS),
            metrics: &metrics[..1],
            quick_launch: None,
            progress: Some(0.46),
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            width_dip: default_w_dip,
            height_dip: BAR_H_DIP,
        },
    )?;
    let oob_dark_note = render_bar_image(
        bar_draw,
        renderer,
        device,
        queue,
        fonts,
        BarRenderParams {
            skin: &oob_dark_idle_skin,
            prefs: &oob_dark_prefs,
            song: None,
            cover: None,
            composition: &default_idle_comp,
            options: FrameOptions::from_prefs(
                &oob_dark_prefs,
                &oob_dark_idle_skin,
                false,
                false,
                None,
                0,
            ),
            lyrics_doc: None,
            playback_ms: 0.0,
            spectrum: None,
            peaks: None,
            metrics: &[],
            quick_launch: Some(&idle_ql),
            progress: None,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            width_dip: 44.0,
            height_dip: BAR_H_DIP,
        },
    )?;

    let light_cover_bytes = light_cover_rgba.map(|c| c.pixels.as_ref());
    let mut oob_light_prefs = Preferences::default();
    oob_light_prefs.system_light = true;
    oob_light_prefs.system_accent = Some(SYSTEM_ACCENT_RGBA);
    let oob_light_skin = oob_light_prefs.resolve_skin(light_cover_bytes);
    let oob_light_idle_skin = oob_light_prefs.resolve_skin(None);
    let oob_light_bar = render_bar_image(
        bar_draw,
        renderer,
        device,
        queue,
        fonts,
        BarRenderParams {
            skin: &oob_light_skin,
            prefs: &oob_light_prefs,
            song: Some(playing_song),
            cover: light_cover_rgba,
            composition: &default_playing_comp,
            options: FrameOptions::from_prefs(
                &oob_light_prefs,
                &oob_light_skin,
                true,
                false,
                None,
                1,
            ),
            lyrics_doc: Some(lyric_doc),
            playback_ms: FROZEN_LYRIC_MS,
            spectrum: Some(&SAMPLE_SPECTRUM),
            peaks: Some(&SAMPLE_PEAKS),
            metrics: &metrics[..1],
            quick_launch: None,
            progress: Some(0.46),
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            width_dip: default_w_dip,
            height_dip: BAR_H_DIP,
        },
    )?;
    let oob_light_note = render_bar_image(
        bar_draw,
        renderer,
        device,
        queue,
        fonts,
        BarRenderParams {
            skin: &oob_light_idle_skin,
            prefs: &oob_light_prefs,
            song: None,
            cover: None,
            composition: &default_idle_comp,
            options: FrameOptions::from_prefs(
                &oob_light_prefs,
                &oob_light_idle_skin,
                false,
                false,
                None,
                0,
            ),
            lyrics_doc: None,
            playback_ms: 0.0,
            spectrum: None,
            peaks: None,
            metrics: &[],
            quick_launch: Some(&idle_ql),
            progress: None,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            width_dip: 44.0,
            height_dip: BAR_H_DIP,
        },
    )?;

    // Band B: 材质与磨砂对比（2 cols × 5 rows = 10）
    let mat_blocks = default_taskbar_blocks(&[Unit::Cover, Unit::TrackText, Unit::Spectrum])?;
    let mat_comp = Composition::new(&mat_blocks, true);
    let mat_w = 380.0_f32;
    type PrefMutSpec = (&'static str, fn(&mut Preferences));
    let mat_specs: [PrefMutSpec; 10] = [
        ("Transparent · 无底框透明", |p| {
            p.appearance.surface_mode = SurfaceMode::Transparent;
            p.appearance.taskbar_background = false;
        }),
        ("Frosted + Acrylic · 低磨砂 (20)", |p| {
            p.appearance.surface_mode = SurfaceMode::Frosted;
            p.appearance.taskbar_background = true;
            p.appearance.native_backdrop = BackdropPreference::Acrylic;
            p.appearance.frost_strength = 20;
        }),
        ("Frosted + Acrylic · 高磨砂 (95)", |p| {
            p.appearance.surface_mode = SurfaceMode::Frosted;
            p.appearance.taskbar_background = true;
            p.appearance.native_backdrop = BackdropPreference::Acrylic;
            p.appearance.frost_strength = 95;
        }),
        ("Mica · 云母材质", |p| {
            p.appearance.surface_mode = SurfaceMode::Frosted;
            p.appearance.taskbar_background = true;
            p.appearance.native_backdrop = BackdropPreference::Mica;
            p.appearance.frost_strength = 75;
        }),
        ("Solid · 实色底板", |p| {
            p.appearance.surface_mode = SurfaceMode::Frosted;
            p.appearance.taskbar_background = true;
            p.appearance.native_backdrop = BackdropPreference::Solid;
        }),
        ("blurred_cover: AmbientMesh (Dark)", |p| {
            p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
            p.appearance.blurred_cover_style = BlurredCoverStyle::AmbientMesh;
            p.appearance.frost_strength = 65;
        }),
        ("frost_tint = Neutral (frost=75)", |p| {
            p.appearance.surface_mode = SurfaceMode::Frosted;
            p.appearance.taskbar_background = true;
            p.appearance.frost_tint = FrostTint::Neutral;
            p.appearance.frost_strength = 75;
        }),
        ("frost_tint = Cool (frost=75)", |p| {
            p.appearance.surface_mode = SurfaceMode::Frosted;
            p.appearance.taskbar_background = true;
            p.appearance.frost_tint = FrostTint::Cool;
            p.appearance.frost_strength = 75;
        }),
        ("frost_tint = Warm (frost=75)", |p| {
            p.appearance.surface_mode = SurfaceMode::Frosted;
            p.appearance.taskbar_background = true;
            p.appearance.frost_tint = FrostTint::Warm;
            p.appearance.frost_strength = 75;
        }),
        ("taskbar_border = true (frost=55)", |p| {
            p.appearance.surface_mode = SurfaceMode::Frosted;
            p.appearance.taskbar_background = true;
            p.appearance.taskbar_border = true;
            p.appearance.frost_strength = 55;
        }),
    ];
    let mut mat_bars = Vec::with_capacity(mat_specs.len());
    for (_, mutate) in &mat_specs {
        let mut p = make_dark_prefs();
        p.media_bar.lyrics_lines = 0;
        mutate(&mut p);
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        mat_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &mat_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: Some(&SAMPLE_SPECTRUM),
                peaks: Some(&SAMPLE_PEAKS),
                metrics: &[],
                quick_launch: None,
                progress: Some(0.55),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: mat_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    // Band B2: Wave 6C 双流派模糊封面背景（AmbientMesh / CrispEdge × Dark / Light）
    let blur_style_specs: [(&str, bool, BlurredCoverStyle); 4] = [
        (
            "AmbientMesh · Dark（弥散柔光）",
            false,
            BlurredCoverStyle::AmbientMesh,
        ),
        (
            "CrispEdge · Dark（晶透轮廓）",
            false,
            BlurredCoverStyle::CrispEdge,
        ),
        (
            "AmbientMesh · Light（弥散柔光）",
            true,
            BlurredCoverStyle::AmbientMesh,
        ),
        (
            "CrispEdge · Light（晶透轮廓）",
            true,
            BlurredCoverStyle::CrispEdge,
        ),
    ];
    let mut blur_style_bars = Vec::with_capacity(blur_style_specs.len());
    for (_, is_light, style) in blur_style_specs {
        let mut p = if is_light {
            make_light_prefs()
        } else {
            make_dark_prefs()
        };
        p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
        p.appearance.blurred_cover_style = style;
        p.appearance.frost_strength = 65;
        p.media_bar.lyrics_lines = 0;
        let (cov_opt, cov_bytes) = if is_light {
            (light_cover_rgba, light_cover_bytes)
        } else {
            (cover_rgba, cover_bytes)
        };
        let s = p.resolve_skin(cov_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        blur_style_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cov_opt,
                composition: &mat_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: Some(&SAMPLE_SPECTRUM),
                peaks: Some(&SAMPLE_PEAKS),
                metrics: &[],
                quick_launch: None,
                progress: Some(0.55),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: mat_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    // Band C/D/E: 强调色 3 源 + 字重 3 档 + 字号缩放 3 档
    let trio_w = 432.0_f32;
    let accent_specs: [(&str, AccentSource, Option<&str>); 3] = [
        ("System 系统强调色", AccentSource::System, None),
        ("FromCover 封面 HCT", AccentSource::FromCover, None),
        (
            "Custom 自定义 #E85D75",
            AccentSource::Custom,
            Some(CUSTOM_ACCENT_HEX),
        ),
    ];
    let mut accent_bars = Vec::with_capacity(3);
    for (_, source, hex) in accent_specs {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.appearance.accent_source = source;
        p.appearance.custom_accent_hex = hex.map(str::to_owned);
        p.media_bar.lyrics_lines = 0;
        p.media_bar.cover_progress = CoverProgressMode::Fill;
        p.media_bar.bottom_progress_bar = true;
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        accent_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &mat_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: Some(&SAMPLE_SPECTRUM),
                peaks: Some(&SAMPLE_PEAKS),
                metrics: &[],
                quick_launch: None,
                progress: Some(0.62),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: trio_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    let weight_specs: [(&str, u16); 3] = [
        ("font_weight = 300 (Light)", 300),
        ("font_weight = 500 (Medium)", 500),
        ("font_weight = 700 (Bold)", 700),
    ];
    let text_only_blocks = default_taskbar_blocks(&[Unit::Cover, Unit::TrackText, Unit::Playback])?;
    let text_only_comp = Composition::new(&text_only_blocks, true);
    let mut weight_bars = Vec::with_capacity(3);
    for (_, w) in weight_specs {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.appearance.font_weight = w;
        p.media_bar.lyrics_lines = 0;
        p.media_bar.hover_controls_mode = HoverControlsMode::Off;
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        weight_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &text_only_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: trio_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    let scale_specs: [(&str, u8); 3] = [
        ("text_scale_percent = 85%", 85),
        ("text_scale_percent = 100%", 100),
        ("text_scale_percent = 125%", 125),
    ];
    let mut scale_bars = Vec::with_capacity(3);
    for (_, pct) in scale_specs {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.appearance.text_scale_percent = pct;
        p.media_bar.lyrics_lines = 0;
        p.media_bar.hover_controls_mode = HoverControlsMode::Off;
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        scale_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &text_only_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: trio_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    // Band F: 3 套图标包（真实空态 MusicNote 任务栏条 + 12 枚控制图标矩阵）
    const MATRIX_ICONS: [(IconId, &str); 12] = [
        (IconId::MusicNote, "空态"),
        (IconId::Previous, "上曲"),
        (IconId::Play, "播放"),
        (IconId::Pause, "暂停"),
        (IconId::Next, "下曲"),
        (IconId::Lyrics, "歌词"),
        (IconId::OutputDevice, "输出"),
        (IconId::InputDevice, "输入"),
        (IconId::AppVolume, "音量"),
        (IconId::Queue, "队列"),
        (IconId::Settings, "设置"),
        (IconId::Refresh, "刷新"),
    ];
    let icon_px = (22.0 * SCALE).round() as u32;
    let mut pack_entries = Vec::with_capacity(IconPackId::ALL.len());
    for pack in IconPackId::ALL {
        let mut p = make_dark_prefs();
        p.appearance.icon_pack = pack.as_str().to_owned();
        let s = p.resolve_skin(None);
        let note_bar = render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: None,
                cover: None,
                composition: &default_idle_comp,
                options: FrameOptions::from_prefs(&p, &s, false, false, None, 0),
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: Some(&idle_ql),
                progress: None,
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: 44.0,
                height_dip: BAR_H_DIP,
            },
        )?;
        let icons: Vec<Option<Image>> = MATRIX_ICONS
            .iter()
            .map(|(id, _)| {
                let svg = resolve_icon_svg(pack, *id, None);
                renderer
                    .svg_tinted(
                        device,
                        queue,
                        [icon_px, icon_px],
                        svg.as_bytes(),
                        s.colors.foreground,
                    )
                    .ok()
            })
            .collect();
        pack_entries.push((pack, note_bar, icons));
    }

    let oob_spec_line = format!(
        "默认宽度 {:.0} DIP · 图标包 {} · 频谱 {:?} · 材质 {:?} · 字重 {} · 字号 {}%",
        default_w_dip,
        default_prefs.appearance.icon_pack,
        default_prefs.media_bar.spectrum_style,
        default_prefs.appearance.surface_mode,
        default_prefs.appearance.font_weight,
        default_prefs.appearance.text_scale_percent,
    );
    let pack_heads: Vec<String> = pack_entries
        .iter()
        .map(|(pack, _, _)| format!("{} ({})", pack.label_zh(), pack.as_str()))
        .collect();

    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    let mut report = DebugReport::new(
        "acceptance-01-oob-and-appearance",
        SHEET_1_NAME,
        EXPORT_DPI,
        [W, H],
        dip_size_px(W, H),
    );
    draw_wallpaper(
        &mut frame,
        DipRect::new(0.0, 0.0, W, H),
        Some(&wp_dark),
        &dark_skin,
    );

    // Header
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "header.title",
        None,
        "01 · 开箱默认与外观矩阵（144 DPI · 48 DIP Win11 任务栏物理比例）",
        DipRect::new(MARGIN_DIP, 16.0, INNER_W, 24.0),
        16.0,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "header.subtitle",
        None,
        &oob_spec_line,
        DipRect::new(MARGIN_DIP, 42.0, INNER_W, 16.0),
        11.0,
        dark_skin.typography.weights.regular,
        dark_skin.colors.muted_foreground,
        &dark_skin,
    );

    // Band A
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "band_a.title",
        None,
        "A. 真实 Preferences::default() 开箱默认（深色 / 浅色 Mesh Gradient 对照，含无媒体空态音符）",
        DipRect::new(MARGIN_DIP, 70.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    let dark_strip_r = DipRect::new(MARGIN_DIP, 98.0, INNER_W, STRIP_H_DIP);
    draw_taskbar_dock_strip(&mut frame, dark_strip_r, &oob_dark_skin);
    report.push_region("band_a.dark_strip", None, "strip", dark_strip_r);
    let oob_bar_x = MARGIN_DIP + 16.0;
    let oob_note_x = oob_bar_x + default_w_dip + 28.0;
    place_bar_with_report(
        &mut frame,
        &mut report,
        "band_a.dark_default",
        Some("band_a.dark_strip"),
        oob_bar_x,
        dark_strip_r.y + BAR_PAD_Y_DIP,
        &oob_dark_bar,
        true,
    );
    place_bar_with_report(
        &mut frame,
        &mut report,
        "band_a.dark_idle_note",
        Some("band_a.dark_strip"),
        oob_note_x,
        dark_strip_r.y + BAR_PAD_Y_DIP,
        &oob_dark_note,
        false,
    );
    let spec_x = oob_note_x + 76.0;
    let spec_w = (dark_strip_r.x + dark_strip_r.w - spec_x - 16.0).max(120.0);
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "band_a.dark_spec",
        Some("band_a.dark_strip"),
        "深色系统任务栏 · Transparent 无底框 · 48 DIP 物理比例",
        DipRect::new(spec_x, dark_strip_r.y + 15.0, spec_w, 18.0),
        11.0,
        dark_skin.typography.weights.regular,
        dark_skin.colors.muted_foreground,
        &dark_skin,
    );

    // Light sub-card
    draw_wallpaper(
        &mut frame,
        light_card_rect,
        Some(&wp_light),
        &light_skin_base,
    );
    frame.quad(
        light_card_rect,
        0.0,
        Paint::Outline {
            color: with_alpha(dark_skin.colors.border, 90),
            width_dip: 1.0,
        },
    );
    report.push_region("band_a.light_bg", None, "panel", light_card_rect);
    let light_strip_r = DipRect::new(
        light_card_rect.x + 12.0,
        light_card_rect.y + 22.0,
        light_card_rect.w - 24.0,
        STRIP_H_DIP,
    );
    draw_taskbar_dock_strip(&mut frame, light_strip_r, &oob_light_skin);
    report.push_region(
        "band_a.light_strip",
        Some("band_a.light_bg"),
        "strip",
        light_strip_r,
    );
    let loob_bar_x = light_strip_r.x + 12.0;
    let loob_note_x = loob_bar_x + default_w_dip + 28.0;
    place_bar_with_report(
        &mut frame,
        &mut report,
        "band_a.light_default",
        Some("band_a.light_strip"),
        loob_bar_x,
        light_strip_r.y + BAR_PAD_Y_DIP,
        &oob_light_bar,
        true,
    );
    place_bar_with_report(
        &mut frame,
        &mut report,
        "band_a.light_idle_note",
        Some("band_a.light_strip"),
        loob_note_x,
        light_strip_r.y + BAR_PAD_Y_DIP,
        &oob_light_note,
        false,
    );
    let lspec_x = loob_note_x + 76.0;
    let lspec_w = (light_strip_r.x + light_strip_r.w - lspec_x - 16.0).max(120.0);
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "band_a.light_spec",
        Some("band_a.light_strip"),
        "浅色系统任务栏 · Transparent 无底框 · 48 DIP 物理比例",
        DipRect::new(lspec_x, light_strip_r.y + 15.0, lspec_w, 18.0),
        11.0,
        light_skin_base.typography.weights.regular,
        light_skin_base.colors.muted_foreground,
        &light_skin_base,
    );

    // Band B: 材质与磨砂对比
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "band_b.title",
        None,
        "B. 材质、磨砂强度、色偏、封面模糊底与语义描边（统一 48 DIP 任务栏底托）",
        DipRect::new(MARGIN_DIP, 274.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    let b_col_w = 700.0_f32;
    let b_col_gap = 32.0_f32;
    let b_start_y = 302.0_f32;
    let b_pitch = 64.0_f32;
    for (idx, ((label, _), bar)) in mat_specs.iter().zip(&mat_bars).enumerate() {
        let col = idx / 5;
        let row = idx % 5;
        let strip_x = MARGIN_DIP + col as f32 * (b_col_w + b_col_gap);
        let strip_y = b_start_y + row as f32 * b_pitch;
        let strip_r = DipRect::new(strip_x, strip_y, b_col_w, STRIP_H_DIP);
        let strip_id = format!("band_b.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("band_b.bar.{idx}"),
            Some(&strip_id),
            strip_x + 12.0,
            strip_y + BAR_PAD_Y_DIP,
            bar,
            false,
        );
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("band_b.label.{idx}"),
            Some(&strip_id),
            label,
            DipRect::new(strip_x + 408.0, strip_y + 15.0, 280.0, 18.0),
            11.0,
            dark_skin.typography.weights.medium,
            dark_skin.colors.foreground,
            &dark_skin,
        );
    }

    // Band B2: Wave 6C 双流派模糊封面背景（Dark / Light）
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "band_b2.title",
        None,
        "B2. Wave 6C · 双流派模糊封面背景（AmbientMesh 弥散柔光 vs CrispEdge 晶透轮廓 · Dark / Light）",
        DipRect::new(MARGIN_DIP, 626.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    for col in 0..2 {
        let strip_x = MARGIN_DIP + col as f32 * (b_col_w + b_col_gap);
        let strip_y = 654.0_f32;
        let strip_r = DipRect::new(strip_x, strip_y, b_col_w, STRIP_H_DIP);
        let strip_id = format!("band_b2.dark_strip.{col}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("band_b2.dark_bar.{col}"),
            Some(&strip_id),
            strip_x + 12.0,
            strip_y + BAR_PAD_Y_DIP,
            &blur_style_bars[col],
            false,
        );
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("band_b2.dark_label.{col}"),
            Some(&strip_id),
            blur_style_specs[col].0,
            DipRect::new(strip_x + 408.0, strip_y + 15.0, 280.0, 18.0),
            11.0,
            dark_skin.typography.weights.medium,
            dark_skin.colors.foreground,
            &dark_skin,
        );
    }
    draw_wallpaper(
        &mut frame,
        light_blur_panel,
        Some(&wp_light_blur),
        &light_skin_base,
    );
    frame.quad(
        light_blur_panel,
        0.0,
        Paint::Outline {
            color: with_alpha(dark_skin.colors.border, 90),
            width_dip: 1.0,
        },
    );
    report.push_region("band_b2.light_bg", None, "panel", light_blur_panel);
    let b2_light_col_w = 692.0_f32;
    let b2_light_col_gap = 24.0_f32;
    for col in 0..2 {
        let idx = 2 + col;
        let strip_x = light_blur_panel.x + 12.0 + col as f32 * (b2_light_col_w + b2_light_col_gap);
        let strip_y = light_blur_panel.y + 14.0;
        let strip_r = DipRect::new(strip_x, strip_y, b2_light_col_w, STRIP_H_DIP);
        let strip_id = format!("band_b2.light_strip.{col}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &light_skin_base);
        report.push_region(&strip_id, Some("band_b2.light_bg"), "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("band_b2.light_bar.{col}"),
            Some(&strip_id),
            strip_x + 12.0,
            strip_y + BAR_PAD_Y_DIP,
            &blur_style_bars[idx],
            false,
        );
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("band_b2.light_label.{col}"),
            Some(&strip_id),
            blur_style_specs[idx].0,
            DipRect::new(strip_x + 404.0, strip_y + 15.0, 276.0, 18.0),
            11.0,
            light_skin_base.typography.weights.medium,
            light_skin_base.colors.foreground,
            &light_skin_base,
        );
    }

    // Band C/D/E: 3 columns × 3 rows
    let c_col_w = 460.0_f32;
    let c_col_gap = 26.0_f32;
    let c_head_y = 810.0_f32;
    let c_start_y = 838.0_f32;
    let c_pitch = 78.0_f32;
    let trio_headers = [
        "C. 强调色 3 源（System / FromCover / Custom）",
        "D. 字重 3 档（300 / 500 / 700）",
        "E. 字号缩放 3 档（85% / 100% / 125%）",
    ];
    for (col_idx, head) in trio_headers.iter().enumerate() {
        let col_x = MARGIN_DIP + col_idx as f32 * (c_col_w + c_col_gap);
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("band_cde.head.{col_idx}"),
            None,
            head,
            DipRect::new(col_x, c_head_y, c_col_w, 18.0),
            12.0,
            dark_skin.typography.weights.semibold,
            dark_skin.colors.foreground,
            &dark_skin,
        );
    }
    let trio_cols: [Vec<(&str, &RenderedBar)>; 3] = [
        accent_specs
            .iter()
            .zip(&accent_bars)
            .map(|((l, _, _), b)| (*l, b))
            .collect(),
        weight_specs
            .iter()
            .zip(&weight_bars)
            .map(|((l, _), b)| (*l, b))
            .collect(),
        scale_specs
            .iter()
            .zip(&scale_bars)
            .map(|((l, _), b)| (*l, b))
            .collect(),
    ];
    for (col_idx, items) in trio_cols.iter().enumerate() {
        let col_x = MARGIN_DIP + col_idx as f32 * (c_col_w + c_col_gap);
        for (row_idx, (label, bar)) in items.iter().enumerate() {
            let row_y = c_start_y + row_idx as f32 * c_pitch;
            draw_report_text(
                &mut frame,
                &mut report,
                fonts,
                format!("band_cde.label.{col_idx}.{row_idx}"),
                None,
                label,
                DipRect::new(col_x, row_y, c_col_w, 16.0),
                10.5,
                dark_skin.typography.weights.regular,
                dark_skin.colors.muted_foreground,
                &dark_skin,
            );
            let strip_r = DipRect::new(col_x, row_y + 20.0, c_col_w, STRIP_H_DIP);
            let strip_id = format!("band_cde.strip.{col_idx}.{row_idx}");
            draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
            report.push_region(&strip_id, None, "strip", strip_r);
            place_bar_with_report(
                &mut frame,
                &mut report,
                &format!("band_cde.bar.{col_idx}.{row_idx}"),
                Some(&strip_id),
                col_x + (c_col_w - trio_w) * 0.5,
                strip_r.y + BAR_PAD_Y_DIP,
                bar,
                false,
            );
        }
    }

    // Band F: 3 套图标包卡片
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "band_f.title",
        None,
        "F. 3 套图标包（FluentRegular / FluentFilled / Lucide）：无媒体空态音符 MusicNote + 播放控制矩阵",
        DipRect::new(MARGIN_DIP, 1094.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    let f_y = 1122.0_f32;
    let f_h = 240.0_f32;
    for (idx, ((_, note_bar, icons), head)) in pack_entries.iter().zip(&pack_heads).enumerate() {
        let card_x = MARGIN_DIP + idx as f32 * (c_col_w + c_col_gap);
        let card_r = DipRect::new(card_x, f_y, c_col_w, f_h);
        let card_id = format!("band_f.pack.{idx}");
        frame.quad(
            card_r,
            dark_skin.radius.card_dip,
            Paint::Solid(with_alpha(dark_skin.colors.card, 185)),
        );
        frame.quad(
            card_r,
            dark_skin.radius.card_dip,
            Paint::Outline {
                color: with_alpha(dark_skin.colors.border, 96),
                width_dip: 1.0,
            },
        );
        report.push_region(&card_id, None, "panel", card_r);
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{card_id}.head"),
            Some(&card_id),
            head,
            DipRect::new(card_x + 14.0, f_y + 12.0, c_col_w - 28.0, 18.0),
            12.0,
            dark_skin.typography.weights.semibold,
            dark_skin.colors.foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(card_x + 14.0, f_y + 38.0, c_col_w - 28.0, STRIP_H_DIP);
        let strip_id = format!("{card_id}.strip");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, Some(&card_id), "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("{card_id}.note_bar"),
            Some(&strip_id),
            strip_r.x + 12.0,
            strip_r.y + BAR_PAD_Y_DIP,
            note_bar,
            false,
        );
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{card_id}.note_label"),
            Some(&strip_id),
            "空态 IconId::MusicNote（真实任务栏条）",
            DipRect::new(strip_r.x + 70.0, strip_r.y + 15.0, strip_r.w - 84.0, 18.0),
            11.0,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );

        // 6 × 2 icon grid
        let grid_x = card_x + 18.0;
        let grid_y = f_y + 102.0;
        let cell_w = (c_col_w - 36.0) / 6.0;
        let cell_h = 62.0_f32;
        for (i, ((_, label), icon_img)) in MATRIX_ICONS.iter().zip(icons).enumerate() {
            let cx = grid_x + (i % 6) as f32 * cell_w;
            let cy = grid_y + (i / 6) as f32 * cell_h;
            let cell_r = DipRect::new(cx + 2.0, cy, cell_w - 4.0, cell_h - 6.0);
            frame.quad(
                cell_r,
                dark_skin.radius.md_dip,
                Paint::Solid(with_alpha(dark_skin.colors.surface, 128)),
            );
            let icon_r = DipRect::new(cx + (cell_w - 22.0) * 0.5, cy + 8.0, 22.0, 22.0);
            if let Some(img) = icon_img {
                frame.quad(icon_r, 0.0, Paint::Image(img));
            }
            frame.text_spec(TextSpec {
                text: label,
                bounds: DipRect::new(cx + 2.0, cy + 34.0, cell_w - 4.0, 16.0),
                size_dip: 10.0,
                line_height_dip: Some(16.0),
                color: dark_skin.colors.muted_foreground,
                weight: dark_skin.typography.weights.regular,
                family: FontFamily::Named(&dark_skin.typography.sans_family),
                align: TextAlign::Center,
            });
            report.push_region(
                format!("{card_id}.icon.{i}"),
                Some(&card_id),
                "icon_cell",
                cell_r,
            );
        }
    }

    save_sheet(
        directory,
        SHEET_1_NAME,
        W,
        H,
        &frame,
        report,
        renderer,
        device,
        queue,
        fonts,
    )
}

// ============================================================================
// Sheet 02: Taskbar Widgets Matrix
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn export_sheet_02_taskbar_widgets(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    playing_song: &Arc<Song>,
    short_song: &Arc<Song>,
    long_song: &Arc<Song>,
    cover_rgba: Option<&DecodedCover>,
    lyric_doc: &LyricsDocument,
    metrics: &[MetricSample],
) -> Result<SheetOutput, String> {
    const W: f32 = 1600.0;
    const H: f32 = 1460.0;
    const INNER_W: f32 = W - MARGIN_DIP * 2.0;

    let dark_skin = base_dark_skin();
    let wp_dark = build_wallpaper_image(
        renderer,
        device,
        queue,
        dip_size_px(W, H),
        WallpaperTheme::Dark,
    )?;
    let cover_bytes = cover_rgba.map(|c| c.pixels.as_ref());

    // Row A: 封面进度 / 紧凑封面 / 排版 / 对齐 / 底部进度条
    let a_blocks = default_taskbar_blocks(&[Unit::Cover, Unit::TrackText, Unit::Playback])?;
    let a_comp = Composition::new(&a_blocks, true);
    let a_w = 350.0_f32;
    type ProgressSpec = (&'static str, fn(&mut Preferences), f32);
    let a_specs: [ProgressSpec; 8] = [
        (
            "cover_progress = None",
            |p| {
                p.media_bar.cover_progress = CoverProgressMode::None;
                p.media_bar.hover_controls_mode = HoverControlsMode::Off;
            },
            0.58,
        ),
        (
            "cover_progress = Line",
            |p| {
                p.media_bar.cover_progress = CoverProgressMode::Line;
                p.media_bar.hover_controls_mode = HoverControlsMode::Off;
            },
            0.58,
        ),
        (
            "cover_progress = Fill",
            |p| {
                p.media_bar.cover_progress = CoverProgressMode::Fill;
                p.media_bar.hover_controls_mode = HoverControlsMode::Off;
            },
            0.58,
        ),
        (
            "cover_compact + bottom_progress",
            |p| {
                p.media_bar.cover_compact = true;
                p.media_bar.bottom_progress_bar = true;
                p.media_bar.hover_controls_mode = HoverControlsMode::Off;
            },
            0.66,
        ),
        (
            "SingleLine · Left",
            |p| {
                p.media_bar.text_layout = TextLayoutMode::SingleLine;
                p.media_bar.text_align = TextAlignMode::Left;
                p.media_bar.hover_controls_mode = HoverControlsMode::Off;
            },
            0.5,
        ),
        (
            "TwoLineAdaptive · Center",
            |p| {
                p.media_bar.text_layout = TextLayoutMode::TwoLineAdaptive;
                p.media_bar.text_align = TextAlignMode::Center;
                p.media_bar.hover_controls_mode = HoverControlsMode::Off;
            },
            0.5,
        ),
        (
            "TwoLineCenter · Center",
            |p| {
                p.media_bar.text_layout = TextLayoutMode::TwoLineCenter;
                p.media_bar.text_align = TextAlignMode::Center;
                p.media_bar.hover_controls_mode = HoverControlsMode::Off;
            },
            0.5,
        ),
        (
            "TwoLineAdaptive · Right",
            |p| {
                p.media_bar.text_layout = TextLayoutMode::TwoLineAdaptive;
                p.media_bar.text_align = TextAlignMode::Right;
                p.media_bar.hover_controls_mode = HoverControlsMode::Off;
            },
            0.5,
        ),
    ];
    let mut a_bars = Vec::with_capacity(a_specs.len());
    for (_, mutate, prog) in a_specs {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.media_bar.lyrics_lines = 0;
        mutate(&mut p);
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        a_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &a_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: None,
                progress: Some(prog),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: a_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    // Row B1: 歌词变体（1行 / 2行译文逐字 / 音译 / 繁转简）
    let b1_blocks = default_taskbar_blocks(&[Unit::Cover, Unit::TrackText, Unit::Lyrics])?;
    let b1_comp = Composition::new(&b1_blocks, true);
    type LyricSpec = (&'static str, fn(&mut Preferences));
    let b1_specs: [LyricSpec; 4] = [
        ("歌词 1 行（仅原文）", |p| {
            p.media_bar.lyrics_lines = 1;
            p.media_bar.lyrics_translation = false;
            p.media_bar.lyrics_romanization = false;
            p.media_bar.lyrics_word_by_word = false;
            p.media_bar.lyrics_simplified = false;
        }),
        ("歌词 2 行（译文 + 逐字高亮）", |p| {
            p.media_bar.lyrics_lines = 2;
            p.media_bar.lyrics_translation = true;
            p.media_bar.lyrics_romanization = false;
            p.media_bar.lyrics_word_by_word = true;
            p.media_bar.lyrics_simplified = false;
        }),
        ("歌词 2 行（音译 romanization）", |p| {
            p.media_bar.lyrics_lines = 2;
            p.media_bar.lyrics_translation = false;
            p.media_bar.lyrics_romanization = true;
            p.media_bar.lyrics_word_by_word = true;
            p.media_bar.lyrics_simplified = false;
        }),
        ("歌词 2 行（繁转简 simplified）", |p| {
            p.media_bar.lyrics_lines = 2;
            p.media_bar.lyrics_translation = true;
            p.media_bar.lyrics_romanization = false;
            p.media_bar.lyrics_word_by_word = true;
            p.media_bar.lyrics_simplified = true;
        }),
    ];
    let mut b1_bars = Vec::with_capacity(b1_specs.len());
    for (_, mutate) in b1_specs {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        mutate(&mut p);
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        b1_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &b1_comp,
                options: opts,
                lyrics_doc: Some(lyric_doc),
                playback_ms: FROZEN_LYRIC_MS,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: a_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    // Row B1.5: Wave 6C · 5 款逐字特效 + 自定义双色槽 + 封面悬停 Zoom 原地整框弹出放大
    let b15_top_specs: [(&str, LyricWordEffect); 4] = [
        ("逐字特效 · Sweep 精准扫字", LyricWordEffect::Sweep),
        ("逐字特效 · Feather 丝滑羽化", LyricWordEffect::Feather),
        (
            "逐字特效 · SpringLift 弹性浮跃",
            LyricWordEffect::SpringLift,
        ),
        (
            "逐字特效 · LuminousGlow 霓虹流光",
            LyricWordEffect::LuminousGlow,
        ),
    ];
    let mut b15_top_bars = Vec::with_capacity(b15_top_specs.len());
    for (_, effect) in b15_top_specs {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.media_bar.lyrics_lines = 2;
        p.media_bar.lyrics_translation = true;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_word_effect = effect;
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        b15_top_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &b1_comp,
                options: opts,
                lyrics_doc: Some(lyric_doc),
                playback_ms: FROZEN_LYRIC_MS,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: a_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    let b15_bot_w = 440.0_f32;
    let b15_bot_labels = [
        "逐字特效 · FocusDepth 景深聚焦",
        "自定义双色槽（#7CC0FF / #9AA6BC）",
        "封面悬停 Zoom 原地整框弹出 (1.38x · lift -3)",
    ];
    let mut b15_bot_bars = Vec::with_capacity(3);
    // 1) FocusDepth
    {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.media_bar.lyrics_lines = 2;
        p.media_bar.lyrics_translation = true;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_word_effect = LyricWordEffect::FocusDepth;
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        b15_bot_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &b1_comp,
                options: opts,
                lyrics_doc: Some(lyric_doc),
                playback_ms: FROZEN_LYRIC_MS,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: b15_bot_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }
    // 2) 自定义双色槽
    {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.media_bar.lyrics_lines = 2;
        p.media_bar.lyrics_translation = true;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_word_effect = LyricWordEffect::LuminousGlow;
        p.media_bar.lyrics_auto_color = false;
        p.media_bar.lyrics_custom_highlight_hex = Some("#7CC0FF".into());
        p.media_bar.lyrics_custom_base_hex = Some("#9AA6BC".into());
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        b15_bot_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &b1_comp,
                options: opts,
                lyrics_doc: Some(lyric_doc),
                playback_ms: FROZEN_LYRIC_MS,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: b15_bot_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }
    // 3) 封面悬停 Zoom 原地整框弹出放大态 (cover_hover_zoom_t = 1.0)
    {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.media_bar.lyrics_lines = 0;
        p.media_bar.hover_controls_mode = HoverControlsMode::Off;
        p.media_bar.cover_hover = CoverHoverMode::Zoom;
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        b15_bot_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &a_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 1.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: b15_bot_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    // Row B2: 动态宽（短/长标题） + InlineBlur + EditVisualState 3 态
    let b2_edit_idle = EditVisualState {
        dragging: false,
        valid: true,
        active_edge: None,
        insertion_px: None,
        hud_text: None,
    };
    let b2_edit_invalid = EditVisualState {
        dragging: true,
        valid: false,
        active_edge: Some(EditEdge::Right),
        insertion_px: None,
        hud_text: None,
    };
    let b2_edit_insert = EditVisualState {
        dragging: true,
        valid: true,
        active_edge: None,
        insertion_px: Some((216.0 * 0.5 * SCALE).round() as i32),
        hud_text: None,
    };
    type B2Spec<'a> = (
        &'static str,
        f32,
        &'a Arc<Song>,
        bool,
        f32,
        bool,
        Option<&'a EditVisualState>,
    );
    let b2_defs: [B2Spec<'_>; 6] = [
        (
            "动态宽 · 短标题",
            206.0,
            short_song,
            false,
            0.0,
            false,
            None,
        ),
        ("动态宽 · 长标题", 296.0, long_song, false, 0.0, false, None),
        (
            "InlineBlur 虚化控制层",
            224.0,
            playing_song,
            true,
            1.0,
            false,
            None,
        ),
        (
            "Edit · 静置（左右胶囊把手）",
            216.0,
            playing_song,
            false,
            0.0,
            true,
            Some(&b2_edit_idle),
        ),
        (
            "Edit · 非法落点红框",
            216.0,
            playing_song,
            false,
            0.0,
            true,
            Some(&b2_edit_invalid),
        ),
        (
            "Edit · 拖拽 2px 插入线",
            216.0,
            playing_song,
            false,
            0.0,
            true,
            Some(&b2_edit_insert),
        ),
    ];
    let mut b2_bars = Vec::with_capacity(b2_defs.len());
    for (_, bar_w, song_ref, inline_blur, blur_t, edit_mode, edit_vis) in &b2_defs {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.media_bar.lyrics_lines = 0;
        if *inline_blur {
            p.media_bar.hover_controls_mode = HoverControlsMode::InlineBlur;
        } else {
            p.media_bar.hover_controls_mode = HoverControlsMode::Off;
        }
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, *edit_mode, None, 0);
        b2_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(song_ref),
                cover: cover_rgba,
                composition: &a_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: None,
                peaks: None,
                metrics: &[],
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: *blur_t,
                edit_mode: *edit_mode,
                edit_visual: *edit_vis,
                width_dip: *bar_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    // Row C: 9 款频谱（真实 48 DIP 底托）
    const SPECTRUM_SPECS: [(SpectrumStyle, &str); 9] = [
        (SpectrumStyle::Bars, "Bars 圆角柱"),
        (SpectrumStyle::Area, "Area 面积"),
        (SpectrumStyle::Waveform, "Waveform 波形"),
        (SpectrumStyle::MirroredBars, "MirroredBars 镜像"),
        (SpectrumStyle::Dots, "Dots 圆点"),
        (SpectrumStyle::SiriWave, "SiriWave 流体着色器"),
        (SpectrumStyle::SegmentShadow, "SegmentShadow 分段阴影"),
        (SpectrumStyle::MatrixLed, "MatrixLed 点阵"),
        (SpectrumStyle::VfdMeter, "VfdMeter 荧光电平"),
    ];
    let spec_blocks = default_taskbar_blocks(&[Unit::Cover, Unit::Spectrum])?;
    let spec_comp = Composition::new(&spec_blocks, true);
    let mut spec_bars = Vec::with_capacity(SPECTRUM_SPECS.len());
    for (idx, (style, _)) in SPECTRUM_SPECS.iter().enumerate() {
        let bar_w: f32 = if idx < 5 { 286.0 } else { 350.0 };
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.media_bar.spectrum_style = *style;
        let s = p.resolve_skin(cover_bytes);
        let mut opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        opts.spectrum_pref_dip = (bar_w - 52.0).max(120.0);
        opts.spectrum_min_dip = 80.0;
        spec_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &spec_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: Some(&SAMPLE_SPECTRUM),
                peaks: Some(&SAMPLE_PEAKS),
                metrics: &[],
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: bar_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    // Row D: 6 款并列指标（Split × CPU/MEM/GPU）
    const METRIC_SPECS: [(MetricsVisualStyle, &str); 6] = [
        (MetricsVisualStyle::Compact, "Compact · Split 并列"),
        (MetricsVisualStyle::Full, "Full · Split 并列"),
        (MetricsVisualStyle::Bar, "Bar · Split 并列"),
        (MetricsVisualStyle::Ring, "Ring · Split 并列"),
        (MetricsVisualStyle::Line, "Line · Split 并列"),
        (MetricsVisualStyle::Area, "Area · Split 并列"),
    ];
    let metric_blocks = default_taskbar_blocks(&[Unit::Cover, Unit::Metrics])?;
    let metric_comp = Composition::new(&metric_blocks, true);
    let metric_bar_w = 472.0_f32;
    let mut metric_bars = Vec::with_capacity(METRIC_SPECS.len());
    for (style, _) in METRIC_SPECS {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.metrics.enabled = true;
        p.metrics.mode = MetricsLayoutMode::Split;
        p.metrics.style = style;
        let s = p.resolve_skin(cover_bytes);
        let mut opts = FrameOptions::from_prefs(&p, &s, true, false, None, metrics.len());
        opts.metrics_pref_dip = opts.metrics_pref_dip.max(340.0).min(metric_bar_w - 56.0);
        opts.metrics_min_dip = opts.metrics_min_dip.min(opts.metrics_pref_dip);
        metric_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &metric_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: None,
                peaks: None,
                metrics,
                quick_launch: None,
                progress: Some(0.5),
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: metric_bar_w,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    let mut report = DebugReport::new(
        "acceptance-02-taskbar-widgets",
        SHEET_2_NAME,
        EXPORT_DPI,
        [W, H],
        dip_size_px(W, H),
    );
    draw_wallpaper(
        &mut frame,
        DipRect::new(0.0, 0.0, W, H),
        Some(&wp_dark),
        &dark_skin,
    );

    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "header.title",
        None,
        "02 · 任务栏组件与交互态矩阵（144 DPI · 48 DIP Win11 任务栏物理比例）",
        DipRect::new(MARGIN_DIP, 16.0, INNER_W, 24.0),
        16.0,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "header.subtitle",
        None,
        "覆盖封面进度 / 紧凑封面 / 排版对齐 / 歌词选项 / Wave 6C 5款逐字特效与双色槽 / Zoom 原地弹出 / 动态宽 / InlineBlur / 编辑态 / 9款频谱 / 6款指标 / 计时器与强调色对比",
        DipRect::new(MARGIN_DIP, 42.0, INNER_W, 16.0),
        11.0,
        dark_skin.typography.weights.regular,
        dark_skin.colors.muted_foreground,
        &dark_skin,
    );

    // Row A
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "row_a.title",
        None,
        "A. 封面进度（None / Line / Fill）· 紧凑封面 · 底部进度条 · 排版与对齐（lyrics_lines=0）",
        DipRect::new(MARGIN_DIP, 68.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    let a_xs = [40.0_f32, 414.0, 788.0, 1162.0];
    for (idx, ((label, _, _), bar)) in a_specs.iter().zip(&a_bars).enumerate() {
        let row = idx / 4;
        let col = idx % 4;
        let x = a_xs[col];
        let y = 96.0 + row as f32 * 86.0;
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_a.label.{idx}"),
            None,
            label,
            DipRect::new(x, y, a_w, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(x, y + 20.0, a_w + 16.0, STRIP_H_DIP);
        let strip_id = format!("row_a.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("row_a.bar.{idx}"),
            Some(&strip_id),
            x + 8.0,
            strip_r.y + BAR_PAD_Y_DIP,
            bar,
            false,
        );
    }

    // Row B
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "row_b.title",
        None,
        "B. 歌词选项（繁体源 → 1行/2行译文/音译/繁转简）· 动态宽对比 · InlineBlur · EditVisualState 3 态",
        DipRect::new(MARGIN_DIP, 276.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    for (idx, ((label, _), bar)) in b1_specs.iter().zip(&b1_bars).enumerate() {
        let x = a_xs[idx];
        let y = 304.0;
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_b1.label.{idx}"),
            None,
            label,
            DipRect::new(x, y, a_w + 16.0, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(x, y + 20.0, a_w + 16.0, STRIP_H_DIP);
        let strip_id = format!("row_b1.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("row_b1.bar.{idx}"),
            Some(&strip_id),
            x + 8.0,
            strip_r.y + BAR_PAD_Y_DIP,
            bar,
            true,
        );
    }

    // Row B1.5: Wave 6C 逐字特效 + 自定义双色槽 + 封面悬停 Zoom 原地整框弹出
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "row_b15.title",
        None,
        "B2. Wave 6C · 5 款逐字歌词特效 · 自定义双色槽（#7CC0FF / #9AA6BC）· 封面悬停 Zoom 原地弹出 (1.38x)",
        DipRect::new(MARGIN_DIP, 392.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    for (idx, ((label, _), bar)) in b15_top_specs.iter().zip(&b15_top_bars).enumerate() {
        let x = a_xs[idx];
        let y = 420.0;
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_b15_top.label.{idx}"),
            None,
            label,
            DipRect::new(x, y, a_w + 16.0, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(x, y + 20.0, a_w + 16.0, STRIP_H_DIP);
        let strip_id = format!("row_b15_top.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("row_b15_top.bar.{idx}"),
            Some(&strip_id),
            x + 8.0,
            strip_r.y + BAR_PAD_Y_DIP,
            bar,
            true,
        );
    }
    let b15_bot_xs = [40.0_f32, 552.0, 1064.0];
    let b15_bot_strip_w = b15_bot_w + 16.0;
    for (idx, (label, bar)) in b15_bot_labels.iter().zip(&b15_bot_bars).enumerate() {
        let x = b15_bot_xs[idx];
        let label_y = 508.0;
        let strip_y = 538.0;
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_b15_bot.label.{idx}"),
            None,
            label,
            DipRect::new(x, label_y, b15_bot_strip_w, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(x, strip_y, b15_bot_strip_w, STRIP_H_DIP);
        let strip_id = format!("row_b15_bot.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("row_b15_bot.bar.{idx}"),
            Some(&strip_id),
            x + 8.0,
            strip_r.y + BAR_PAD_Y_DIP,
            bar,
            idx < 2,
        );
    }

    let mut b2_x = MARGIN_DIP;
    let b2_y = 616.0;
    for (idx, ((label, bar_w, _, _, _, _, _), bar)) in b2_defs.iter().zip(&b2_bars).enumerate() {
        let strip_w = *bar_w + 16.0;
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_b2.label.{idx}"),
            None,
            label,
            DipRect::new(b2_x, b2_y, strip_w, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(b2_x, b2_y + 20.0, strip_w, STRIP_H_DIP);
        let strip_id = format!("row_b2.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("row_b2.bar.{idx}"),
            Some(&strip_id),
            b2_x + 8.0,
            strip_r.y + BAR_PAD_Y_DIP,
            bar,
            false,
        );
        b2_x += strip_w + 10.0;
    }

    // Row C: 9 款频谱
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "row_c.title",
        None,
        "C. 全部 9 款频谱（真实 48 DIP 底托 · 同一冻结 FFT 频段与峰值）",
        DipRect::new(MARGIN_DIP, 710.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    let c1_xs = [32.0_f32, 340.0, 648.0, 956.0, 1264.0];
    let c2_xs = [40.0_f32, 414.0, 788.0, 1162.0];
    for (idx, ((_, label), bar)) in SPECTRUM_SPECS.iter().zip(&spec_bars).enumerate() {
        let (x, y, strip_w) = if idx < 5 {
            (c1_xs[idx], 740.0, 298.0)
        } else {
            (c2_xs[idx - 5], 832.0, 366.0)
        };
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_c.label.{idx}"),
            None,
            label,
            DipRect::new(x, y, strip_w, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(x, y + 20.0, strip_w, STRIP_H_DIP);
        let strip_id = format!("row_c.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("row_c.bar.{idx}"),
            Some(&strip_id),
            x + (strip_w - bar.width_dip) * 0.5,
            strip_r.y + BAR_PAD_Y_DIP,
            bar,
            false,
        );
    }

    // Row D: 6 款并列指标
    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "row_d.title",
        None,
        "D. 6 款性能指标（MetricsLayoutMode::Split 并列 CPU / MEM / GPU · 真实 48 DIP 底托）",
        DipRect::new(MARGIN_DIP, 936.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    let d_xs = [44.0_f32, 554.0, 1064.0];
    let d_strip_w = 492.0_f32;
    for (idx, ((_, label), bar)) in METRIC_SPECS.iter().zip(&metric_bars).enumerate() {
        let x = d_xs[idx % 3];
        let y = 968.0 + (idx / 3) as f32 * 96.0;
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_d.label.{idx}"),
            None,
            label,
            DipRect::new(x, y, d_strip_w, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(x, y + 20.0, d_strip_w, STRIP_H_DIP);
        let strip_id = format!("row_d.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("row_d.bar.{idx}"),
            Some(&strip_id),
            x + (d_strip_w - bar.width_dip) * 0.5,
            strip_r.y + BAR_PAD_Y_DIP,
            bar,
            false,
        );
    }

    // Row E: Unit::Timer 任务栏计时器模块 + 频谱 Accent / Monochrome 对比
    let pomo_snap = TimerSnapshot {
        sequence: 1,
        generation: 1,
        mode: TimerMode::Pomodoro(PomodoroConfig::default()),
        state: TimerState::Running,
        phase: Some(PomodoroPhase::Focus),
        completed_focus_count: 1,
        elapsed_ms: 6 * 60 * 1000,
        target_ms: Some(25 * 60 * 1000),
        remaining_ms: Some(19 * 60 * 1000),
        anchor_unix_ms: Some(0),
        ..Default::default()
    };
    let countdown_paused_snap = TimerSnapshot {
        sequence: 2,
        generation: 1,
        mode: TimerMode::Countdown {
            duration_ms: 15 * 60 * 1000,
        },
        state: TimerState::Paused,
        phase: None,
        completed_focus_count: 0,
        elapsed_ms: 4 * 60 * 1000 + 22 * 1000,
        target_ms: Some(15 * 60 * 1000),
        remaining_ms: Some(10 * 60 * 1000 + 38 * 1000),
        anchor_unix_ms: None,
        ..Default::default()
    };
    let timer_only_blocks = default_taskbar_blocks(&[Unit::Timer])?;
    let timer_only_comp = Composition::new(&timer_only_blocks, false);
    let timer_media_blocks =
        default_taskbar_blocks(&[Unit::Cover, Unit::TrackText, Unit::Playback, Unit::Timer])?;
    let timer_media_comp = Composition::new(&timer_media_blocks, true);
    let mut e_timer_bars = Vec::with_capacity(4);
    let e_timer_specs: [(&str, BuiltinSkinId, bool, &TimerSnapshot, f32); 4] = [
        (
            "Unit::Timer 独立运行 · 番茄钟专注 (Dark)",
            BuiltinSkinId::DarkFrosted,
            false,
            &pomo_snap,
            132.0,
        ),
        (
            "Unit::Timer 与媒体栏并存 · 倒计时暂停 (Dark)",
            BuiltinSkinId::DarkFrosted,
            true,
            &countdown_paused_snap,
            344.0,
        ),
        (
            "Unit::Timer 独立运行 · 番茄钟专注 (Light)",
            BuiltinSkinId::LightMinimal,
            false,
            &pomo_snap,
            132.0,
        ),
        (
            "Unit::Timer 独立运行 · 高对比 (HighContrast)",
            BuiltinSkinId::HighContrast,
            false,
            &pomo_snap,
            132.0,
        ),
    ];
    for (_, skin_id, with_media, snap, bar_w) in e_timer_specs {
        let mut p = make_dark_prefs();
        p.appearance.theme = skin_id.as_str().to_owned();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, with_media, false, None, 0);
        let comp = if with_media {
            &timer_media_comp
        } else {
            &timer_only_comp
        };
        e_timer_bars.push((
            s.clone(),
            render_bar_image_with_timer(
                bar_draw,
                renderer,
                device,
                queue,
                fonts,
                BarRenderParams {
                    skin: &s,
                    prefs: &p,
                    song: with_media.then_some(playing_song),
                    cover: with_media.then_some(cover_rgba).flatten(),
                    composition: comp,
                    options: opts,
                    lyrics_doc: None,
                    playback_ms: 0.0,
                    spectrum: None,
                    peaks: None,
                    metrics: &[],
                    quick_launch: None,
                    progress: with_media.then_some(0.62),
                    cover_hover_zoom_t: 0.0,
                    inline_blur_t: 0.0,
                    edit_mode: false,
                    edit_visual: None,
                    width_dip: bar_w,
                    height_dip: BAR_H_DIP,
                },
                Some(snap),
                0,
            )?,
        ));
    }

    let spec_cmp_blocks = default_taskbar_blocks(&[Unit::Spectrum])?;
    let spec_cmp_comp = Composition::new(&spec_cmp_blocks, true);
    let spec_cmp_specs: [(
        &str,
        SpectrumStyle,
        SpectrumColorMode,
        AccentSource,
        Option<&str>,
    ); 3] = [
        (
            "频谱 Bars · Accent (HCT FromCover)",
            SpectrumStyle::Bars,
            SpectrumColorMode::Accent,
            AccentSource::FromCover,
            None,
        ),
        (
            "频谱 Bars · Monochrome (中性单色)",
            SpectrumStyle::Bars,
            SpectrumColorMode::Monochrome,
            AccentSource::FromCover,
            None,
        ),
        (
            "频谱 Area · Accent (Custom #E85D75)",
            SpectrumStyle::Area,
            SpectrumColorMode::Accent,
            AccentSource::Custom,
            Some(CUSTOM_ACCENT_HEX),
        ),
    ];
    let mut e_spec_bars = Vec::with_capacity(spec_cmp_specs.len());
    for (_, style, color_mode, accent_src, hex) in spec_cmp_specs {
        let mut p = make_dark_prefs();
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.taskbar_background = true;
        p.appearance.frost_strength = 60;
        p.appearance.accent_source = accent_src;
        if let Some(h) = hex {
            p.appearance.custom_accent_hex = Some(h.into());
        }
        p.media_bar.spectrum_style = style;
        p.media_bar.spectrum_color_mode = color_mode;
        let s = p.resolve_skin(cover_bytes);
        let opts = FrameOptions::from_prefs(&p, &s, true, false, None, 0);
        e_spec_bars.push(render_bar_image(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            BarRenderParams {
                skin: &s,
                prefs: &p,
                song: Some(playing_song),
                cover: cover_rgba,
                composition: &spec_cmp_comp,
                options: opts,
                lyrics_doc: None,
                playback_ms: 0.0,
                spectrum: Some(&SAMPLE_SPECTRUM),
                peaks: Some(&SAMPLE_PEAKS),
                metrics: &[],
                quick_launch: None,
                progress: None,
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                edit_mode: false,
                edit_visual: None,
                width_dip: 260.0,
                height_dip: BAR_H_DIP,
            },
        )?);
    }

    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "row_e.title",
        None,
        "E. 计时器任务栏模块 (Unit::Timer) 与频谱 HCT 强调色 / 中性单色对比",
        DipRect::new(MARGIN_DIP, 1162.0, INNER_W, 18.0),
        12.5,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );
    let e1_xs = [44.0_f32, 424.0, 804.0, 1184.0];
    let e1_strip_w = 372.0_f32;
    for (idx, ((label, _, _, _, _), (strip_skin, bar))) in
        e_timer_specs.iter().zip(&e_timer_bars).enumerate()
    {
        let x = e1_xs[idx];
        let y = 1192.0;
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_e_timer.label.{idx}"),
            None,
            label,
            DipRect::new(x, y, e1_strip_w, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(x, y + 20.0, e1_strip_w, STRIP_H_DIP);
        let strip_id = format!("row_e_timer.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, strip_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("row_e_timer.bar.{idx}"),
            Some(&strip_id),
            x + (e1_strip_w - bar.width_dip) * 0.5,
            strip_r.y + BAR_PAD_Y_DIP,
            bar,
            false,
        );
    }
    let e2_xs = [44.0_f32, 554.0, 1064.0];
    let e2_strip_w = 492.0_f32;
    for (idx, ((label, _, _, _, _), bar)) in spec_cmp_specs.iter().zip(&e_spec_bars).enumerate() {
        let x = e2_xs[idx];
        let y = 1280.0;
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_e_spec.label.{idx}"),
            None,
            label,
            DipRect::new(x, y, e2_strip_w, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let strip_r = DipRect::new(x, y + 20.0, e2_strip_w, STRIP_H_DIP);
        let strip_id = format!("row_e_spec.strip.{idx}");
        draw_taskbar_dock_strip(&mut frame, strip_r, &dark_skin);
        report.push_region(&strip_id, None, "strip", strip_r);
        place_bar_with_report(
            &mut frame,
            &mut report,
            &format!("row_e_spec.bar.{idx}"),
            Some(&strip_id),
            x + (e2_strip_w - bar.width_dip) * 0.5,
            strip_r.y + BAR_PAD_Y_DIP,
            bar,
            false,
        );
    }

    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "footer.note",
        None,
        "注：全部组件均置于真实 48 DIP Win11 任务栏底托（上下各 4 DIP），同帧输出同名布局 JSON 供自动门禁校验。",
        DipRect::new(MARGIN_DIP, H - 40.0, INNER_W, 18.0),
        10.5,
        dark_skin.typography.weights.regular,
        dark_skin.colors.muted_foreground,
        &dark_skin,
    );

    save_sheet(
        directory,
        SHEET_2_NAME,
        W,
        H,
        &frame,
        report,
        renderer,
        device,
        queue,
        fonts,
    )
}

// ============================================================================
// Sheet 03: Desktop Card Matrix (1:1 DIP)
// ============================================================================

struct CardCaseSpec {
    id: &'static str,
    label: &'static str,
    show_lyrics: bool,
    backdrop: BackdropPreference,
    accent: AccentSource,
    custom_hex: Option<&'static str>,
    text_scale_pct: u8,
    font_weight: u16,
    has_cover: bool,
    snapped: SnappedEdges,
    translation: bool,
    romanization: bool,
    simplified: bool,
    word_by_word: bool,
    word_effect: LyricWordEffect,
    auto_color: bool,
    custom_hi: Option<&'static str>,
    custom_base: Option<&'static str>,
    inactive_blur_tenths_px: u8,
    card_height_override: Option<f32>,
    hovered_lyric_preview: bool,
}

impl Default for CardCaseSpec {
    fn default() -> Self {
        Self {
            id: "",
            label: "",
            show_lyrics: false,
            backdrop: BackdropPreference::Acrylic,
            accent: AccentSource::System,
            custom_hex: None,
            text_scale_pct: 100,
            font_weight: 500,
            has_cover: true,
            snapped: SnappedEdges::default(),
            translation: true,
            romanization: false,
            simplified: false,
            word_by_word: true,
            word_effect: LyricWordEffect::Sweep,
            auto_color: true,
            custom_hi: None,
            custom_base: None,
            inactive_blur_tenths_px: 19,
            card_height_override: None,
            hovered_lyric_preview: false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn export_sheet_03_desktop_cards(
    directory: &Path,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    cover_rgba: Option<&DecodedCover>,
    cover_image: Option<&Image>,
    lyric_doc: &LyricsDocument,
) -> Result<SheetOutput, String> {
    const W: f32 = 1980.0;
    const H: f32 = 2592.0;
    const PAD: f32 = 28.0;
    const COL_W: f32 = LYRICS_WIDTH_DIP; // 460.0
    const COL_GAP: f32 = 28.0;
    const INNER_W: f32 = W - PAD * 2.0;

    let dark_skin = base_dark_skin();
    let wp_dark = build_wallpaper_image(
        renderer,
        device,
        queue,
        dip_size_px(W, H),
        WallpaperTheme::Dark,
    )?;
    let cover_bytes = cover_rgba.map(|c| c.pixels.as_ref());
    let track = mock_track(MockDataPreset::Standard);
    let tall_doc = tall_lyrics_doc();

    let cases: [CardCaseSpec; 20] = [
        // Row 1: Compact 4 材质 (+ 吸附高光边)
        CardCaseSpec {
            id: "r1_acrylic",
            label: "Acrylic + 左上吸附高光",
            backdrop: BackdropPreference::Acrylic,
            snapped: SnappedEdges {
                left: true,
                top: true,
                ..Default::default()
            },
            ..Default::default()
        },
        CardCaseSpec {
            id: "r1_mica",
            label: "Mica 云母材质",
            backdrop: BackdropPreference::Mica,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r1_mica_alt",
            label: "MicaAlt 深层云母",
            backdrop: BackdropPreference::MicaAlt,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r1_solid",
            label: "Solid + 右下吸附高光",
            backdrop: BackdropPreference::Solid,
            snapped: SnappedEdges {
                right: true,
                bottom: true,
                ..Default::default()
            },
            ..Default::default()
        },
        // Row 2: Compact 3 强调色 + 无封面占位态
        CardCaseSpec {
            id: "r2_sys",
            label: "AccentSource::System",
            accent: AccentSource::System,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r2_hct",
            label: "AccentSource::FromCover (HCT)",
            accent: AccentSource::FromCover,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r2_custom",
            label: "AccentSource::Custom (#E85D75)",
            accent: AccentSource::Custom,
            custom_hex: Some(CUSTOM_ACCENT_HEX),
            ..Default::default()
        },
        CardCaseSpec {
            id: "r2_nocover",
            label: "无封面占位态 (IconId::MusicNote)",
            has_cover: false,
            ..Default::default()
        },
        // Row 3: Lyrics 4 歌词选项对比
        CardCaseSpec {
            id: "r3_no_trans",
            label: "歌词：translation = false",
            show_lyrics: true,
            translation: false,
            romanization: false,
            simplified: false,
            word_by_word: false,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r3_rom",
            label: "歌词：romanization = true",
            show_lyrics: true,
            translation: false,
            romanization: true,
            simplified: false,
            word_by_word: true,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r3_simp",
            label: "歌词：simplified = true (繁转简)",
            show_lyrics: true,
            translation: true,
            romanization: false,
            simplified: true,
            word_by_word: true,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r3_wbw",
            label: "歌词：word_by_word = true + 译文",
            show_lyrics: true,
            translation: true,
            romanization: false,
            simplified: false,
            word_by_word: true,
            ..Default::default()
        },
        // Row 4: Lyrics 大字粗体 + HCT/Custom + 吸附边 + 无封面
        CardCaseSpec {
            id: "r4_big_bold",
            label: "text_scale = 125% + font_weight = 700",
            show_lyrics: true,
            text_scale_pct: 125,
            font_weight: 700,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r4_hct_snap",
            label: "FromCover (HCT) + 左上吸附边",
            show_lyrics: true,
            accent: AccentSource::FromCover,
            snapped: SnappedEdges {
                left: true,
                top: true,
                ..Default::default()
            },
            ..Default::default()
        },
        CardCaseSpec {
            id: "r4_custom_snap",
            label: "Custom #E85D75 + 右下吸附边",
            show_lyrics: true,
            accent: AccentSource::Custom,
            custom_hex: Some(CUSTOM_ACCENT_HEX),
            snapped: SnappedEdges {
                right: true,
                bottom: true,
                ..Default::default()
            },
            ..Default::default()
        },
        CardCaseSpec {
            id: "r4_nocover_lyrics",
            label: "无封面占位态 (歌词形态)",
            show_lyrics: true,
            has_cover: false,
            ..Default::default()
        },
        // Row 5: Wave 6C 逐字特效 + 自定义双色槽 + 高卡自适应多行 + 悬停可跳转行底板
        CardCaseSpec {
            id: "r5_feather",
            label: "Wave 6C · Feather 丝滑羽化光波",
            show_lyrics: true,
            word_effect: LyricWordEffect::Feather,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r5_spring_lift",
            label: "Wave 6C · SpringLift 弹性浮跃",
            show_lyrics: true,
            word_effect: LyricWordEffect::SpringLift,
            ..Default::default()
        },
        CardCaseSpec {
            id: "r5_luminous_custom",
            label: "Wave 6C · LuminousGlow + 自定义双色 (#7CC0FF / #9AA6BC)",
            show_lyrics: true,
            word_effect: LyricWordEffect::LuminousGlow,
            auto_color: false,
            custom_hi: Some("#7CC0FF"),
            custom_base: Some("#9AA6BC"),
            ..Default::default()
        },
        CardCaseSpec {
            id: "r5_focus_tall_hover",
            label: "Wave 6C · FocusDepth 高卡 540 DIP + 悬停可跳转行",
            show_lyrics: true,
            word_effect: LyricWordEffect::FocusDepth,
            card_height_override: Some(540.0),
            hovered_lyric_preview: true,
            ..Default::default()
        },
    ];

    struct PreparedCard {
        spec_idx: usize,
        skin: Skin,
        origin: [f32; 2],
        size: [f32; 2],
        lyrics: LyricView,
        hovered_lyric_rect: Option<DipRect>,
        icon_images: [Option<Image>; CONTROL_COUNT],
        placeholder: Option<Image>,
        backdrop_active: bool,
        glass_radius: f32,
        glass_alpha: u8,
    }

    let row_card_y = [112.0_f32, 398.0, 684.0, 1182.0, 1680.0];
    let mut prepared = Vec::with_capacity(cases.len());
    for (idx, c) in cases.iter().enumerate() {
        let mut p = make_dark_prefs();
        p.appearance.native_backdrop = c.backdrop;
        p.appearance.accent_source = c.accent;
        p.appearance.custom_accent_hex = c.custom_hex.map(str::to_owned);
        p.appearance.text_scale_percent = c.text_scale_pct;
        p.appearance.font_weight = c.font_weight;
        p.media_bar.lyrics_translation = c.translation;
        p.media_bar.lyrics_romanization = c.romanization;
        p.media_bar.lyrics_word_by_word = c.word_by_word;
        p.media_bar.lyrics_simplified = c.simplified;
        p.media_bar.lyrics_word_effect = c.word_effect;
        p.media_bar.lyrics_auto_color = c.auto_color;
        p.media_bar.lyrics_custom_highlight_hex = c.custom_hi.map(str::to_owned);
        p.media_bar.lyrics_custom_base_hex = c.custom_base.map(str::to_owned);
        p.media_bar.lyrics_inactive_blur_tenths_px = c.inactive_blur_tenths_px;
        let skin = p.resolve_skin(c.has_cover.then_some(cover_bytes).flatten());

        let (cw, default_ch) = if c.show_lyrics {
            (LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP)
        } else {
            (COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP)
        };
        let ch = c.card_height_override.unwrap_or(default_ch);
        let row = idx / 4;
        let col = idx % 4;
        let slot_x = PAD + col as f32 * (COL_W + COL_GAP);
        let card_x = slot_x + (COL_W - cw) * 0.5;
        let card_y = row_card_y[row];
        let layout = compute_layout_at([card_x, card_y], [cw, ch], c.show_lyrics, &skin);

        let mut lyrics = LyricView::new(desktop_lyric_style(&skin, &p.media_bar));
        lyrics.set_policy(if c.word_by_word {
            MotionPolicy::Standard
        } else {
            MotionPolicy::Reduced
        });
        let mut hovered_lyric_rect = None;
        if c.show_lyrics {
            let doc_ref = if c.card_height_override.is_some() || c.hovered_lyric_preview {
                &tall_doc
            } else {
                lyric_doc
            };
            lyrics.set_document(Some(doc_ref.clone()), "");
            if c.hovered_lyric_preview {
                // 高亮活跃行下一行作为可点击跳转行悬停预览。
                lyrics.set_hovered_line(Some(3));
            }
            if let Some(lr) = layout.lyrics_rect {
                lyrics.update(
                    fonts,
                    &skin,
                    lr,
                    FROZEN_LYRIC_MS.max(FROZEN_EXPORT_PLAYBACK_MS * 0.42),
                    true,
                    0.0,
                    FontFamily::Named(&skin.typography.sans_family),
                );
            }
            if c.hovered_lyric_preview {
                hovered_lyric_rect = lyrics.hovered_line_rect();
            }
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
            renderer,
            device,
            queue,
            EXPORT_DPI,
            layout.icon_size_dip,
            &skin,
            &controls,
        );
        let placeholder = rasterize_placeholder_icon(
            renderer,
            device,
            queue,
            EXPORT_DPI,
            layout.cover_rect,
            &skin,
        );
        let backdrop_active = !skin.high_contrast && skin.surface_card.is_glass();
        let (glass_radius, glass_alpha) = match c.backdrop {
            BackdropPreference::Acrylic => (18.0, 148),
            BackdropPreference::Mica => (30.0, 198),
            BackdropPreference::MicaAlt => (36.0, 224),
            BackdropPreference::Solid => (0.0, 255),
        };
        prepared.push(PreparedCard {
            spec_idx: idx,
            skin,
            origin: [card_x, card_y],
            size: [cw, ch],
            lyrics,
            hovered_lyric_rect,
            icon_images,
            placeholder,
            backdrop_active,
            glass_radius,
            glass_alpha,
        });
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

    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    let mut report = DebugReport::new(
        "acceptance-03-desktop-cards",
        SHEET_3_NAME,
        EXPORT_DPI,
        [W, H],
        dip_size_px(W, H),
    );
    draw_wallpaper(
        &mut frame,
        DipRect::new(0.0, 0.0, W, H),
        Some(&wp_dark),
        &dark_skin,
    );

    draw_report_text(
        &mut frame,
        &mut report,
        fonts,
        "header.title",
        None,
        "03 · 桌面媒体卡矩阵（144 DPI · 1:1 真实 DIP：Compact 420×216 / Lyrics 460×428 / 高卡 460×540）",
        DipRect::new(PAD, 16.0, INNER_W, 24.0),
        16.0,
        dark_skin.typography.weights.semibold,
        dark_skin.colors.foreground,
        &dark_skin,
    );

    let row_headings = [
        (
            66.0,
            "Row 1 · Compact 四材质（Acrylic / Mica / MicaAlt / Solid）与吸附高光边",
        ),
        (
            352.0,
            "Row 2 · Compact 强调色 3 源（System / FromCover / Custom）与无封面占位态",
        ),
        (
            638.0,
            "Row 3 · Lyrics 四种歌词显示选项（translation / romanization / simplified / word_by_word）",
        ),
        (
            1136.0,
            "Row 4 · Lyrics 大字粗体（125% / 700）· 强调色 + 吸附边 · 无封面占位态",
        ),
        (
            1634.0,
            "Row 5 · Wave 6C 逐字特效（Feather / SpringLift / LuminousGlow 自定义双色 / FocusDepth 高卡自适应多行 + 悬停跳转行）",
        ),
        (
            2256.0,
            "Row 6 · 桌面计时器卡片 (Desktop Timer Card · 深色 / 浅色 / 高对比 · 番茄钟 / 倒计时 / 正计时)",
        ),
    ];
    for (r_idx, (y, heading)) in row_headings.iter().enumerate() {
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("row_head.{r_idx}"),
            None,
            heading,
            DipRect::new(PAD, *y, INNER_W, 18.0),
            12.5,
            dark_skin.typography.weights.semibold,
            dark_skin.colors.foreground,
            &dark_skin,
        );
    }

    for pc in &prepared {
        let c = &cases[pc.spec_idx];
        let layout = compute_layout_at(pc.origin, pc.size, c.show_lyrics, &pc.skin);
        let row = pc.spec_idx / 4;
        let col = pc.spec_idx % 4;
        let slot_x = PAD + col as f32 * (COL_W + COL_GAP);
        let label_y = row_card_y[row] - 22.0;
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{}.label", c.id),
            None,
            c.label,
            DipRect::new(slot_x, label_y, COL_W, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );

        let params = CardContent {
            title: track.title,
            artist: track.artist,
            caption: (!c.has_cover).then_some("无封面占位态"),
            overlay_opacity: 0.0,
            show_lyrics: c.show_lyrics,
            backdrop_active: pc.backdrop_active,
            snapped_edges: c.snapped,
            hovered_lyric_rect: pc.hovered_lyric_rect,
            controls: &controls,
        };
        let cov = c.has_cover.then_some(cover_image).flatten();
        if pc.backdrop_active {
            let tint = with_alpha(pc.skin.colors.card, pc.glass_alpha);
            let mut surface_overlay = Frame::new(EXPORT_DPI, Duration::ZERO);
            SurfaceFrame::new(layout.outer)
                .native_backdrop(true)
                .overlay_opacity(0.0)
                .corner_radius(layout.outer_radius_dip)
                .padding(pc.skin.spacing.lg_dip)
                .draw(&mut surface_overlay, &pc.skin);
            frame.effect(
                Layer::new(layout.outer),
                surface_overlay,
                None,
                Effect::Glass {
                    radius_dip: pc.glass_radius,
                    corner_dip: layout.outer_radius_dip,
                    tint,
                },
            );
            draw_card_contents_into(
                &mut frame,
                &layout,
                &pc.skin,
                &params,
                cov,
                &pc.icon_images,
                &pc.lyrics,
                pc.placeholder.as_ref(),
            );
        } else {
            draw_card_into(
                &mut frame,
                &layout,
                &pc.skin,
                &params,
                cov,
                &pc.icon_images,
                &pc.lyrics,
                pc.placeholder.as_ref(),
            );
        }

        // Report regions
        report.push_region(c.id, None, "surface", layout.outer);
        let content_id = format!("{}.content", c.id);
        report.push_region(&content_id, Some(c.id), "container", layout.content);
        report.push_region(
            format!("{}.cover", c.id),
            Some(&content_id),
            "image",
            layout.cover_rect,
        );
        let text_id = format!("{}.text", c.id);
        report.push_region(&text_id, Some(&content_id), "container", layout.text_rect);
        let text_layout = TrackText::new(layout.text_rect, params.title, params.artist)
            .caption(params.caption)
            .title_size(layout.title_size_dip)
            .artist_size(layout.artist_size_dip)
            .layout(&pc.skin);
        let family = FontFamily::Named(&pc.skin.typography.sans_family);
        report.push_text_region(
            format!("{}.title", c.id),
            Some(&text_id),
            "text",
            text_layout.title_rect,
            params.title,
            layout.title_size_dip,
            pc.skin.typography.weights.semibold,
            family,
            text_layout.title_rect.w,
            fonts,
        );
        report.push_text_region(
            format!("{}.artist", c.id),
            Some(&text_id),
            "text",
            text_layout.artist_rect,
            params.artist,
            layout.artist_size_dip,
            pc.skin.typography.weights.regular,
            family,
            text_layout.artist_rect.w,
            fonts,
        );
        if let (Some(cr), Some(cap)) = (text_layout.caption_rect, params.caption) {
            report.push_text_region(
                format!("{}.caption", c.id),
                Some(&text_id),
                "text",
                cr,
                cap,
                pc.skin.typography.caption_dip,
                pc.skin.typography.weights.regular,
                family,
                cr.w,
                fonts,
            );
        }
        if let Some(div_y) = layout.divider_y {
            report.push_region(
                format!("{}.divider", c.id),
                Some(&content_id),
                "divider",
                DipRect::new(layout.content.x, div_y, layout.content.w, 1.0),
            );
        }
        if let Some(lr) = layout.lyrics_rect {
            report.push_region(format!("{}.lyrics", c.id), Some(&content_id), "lyrics", lr);
        }
        for (i, r) in layout.control_rects.iter().enumerate() {
            report.push_region(
                format!("{}.ctrl.{i}", c.id),
                Some(&content_id),
                "control",
                *r,
            );
        }
    }

    // Row 6: Desktop Timer Cards (Dark / Light / HC × Pomodoro / Countdown / Stopwatch)
    struct PreparedTimerCard {
        id: &'static str,
        label: &'static str,
        skin: Skin,
        origin: [f32; 2],
        display: af_widgets::TimerDisplayData,
        caption: String,
        active_tab: TimerCardModeTab,
        pinned: bool,
        snapped: SnappedEdges,
        backdrop_active: bool,
        quick_images: [Option<Image>; TIMER_QUICK_COUNT],
        action_images: [Option<Image>; TIMER_ACTION_COUNT],
        action_disabled: [bool; TIMER_ACTION_COUNT],
        quick_active: [bool; TIMER_QUICK_COUNT],
    }

    type TimerExportSpec = (
        &'static str,
        &'static str,
        BuiltinSkinId,
        AccentSource,
        TimerSnapshot,
        TimerCardModeTab,
        bool,
        SnappedEdges,
    );
    let timer_specs: [TimerExportSpec; 4] = [
        (
            "r6_timer_pomo_dark",
            "番茄钟专注 · 深色磨砂 · 已置顶",
            BuiltinSkinId::DarkFrosted,
            AccentSource::System,
            TimerSnapshot {
                sequence: 1,
                generation: 1,
                mode: TimerMode::Pomodoro(PomodoroConfig::default()),
                state: TimerState::Running,
                phase: Some(PomodoroPhase::Focus),
                completed_focus_count: 1,
                elapsed_ms: 8 * 60 * 1000,
                target_ms: Some(25 * 60 * 1000),
                remaining_ms: Some(17 * 60 * 1000),
                anchor_unix_ms: Some(0),
                ..Default::default()
            },
            TimerCardModeTab::Pomodoro,
            true,
            SnappedEdges::default(),
        ),
        (
            "r6_timer_countdown_light",
            "倒计时暂停 · 浅色磨砂",
            BuiltinSkinId::LightMinimal,
            AccentSource::System,
            TimerSnapshot {
                sequence: 2,
                generation: 1,
                mode: TimerMode::Countdown {
                    duration_ms: 15 * 60 * 1000,
                },
                state: TimerState::Paused,
                phase: None,
                completed_focus_count: 0,
                elapsed_ms: 4 * 60 * 1000 + 22 * 1000,
                target_ms: Some(15 * 60 * 1000),
                remaining_ms: Some(10 * 60 * 1000 + 38 * 1000),
                anchor_unix_ms: None,
                ..Default::default()
            },
            TimerCardModeTab::Countdown,
            false,
            SnappedEdges::default(),
        ),
        (
            "r6_timer_stopwatch_dark",
            "正计时运行 · HCT 封面强调色 + 右下吸附",
            BuiltinSkinId::DarkFrosted,
            AccentSource::FromCover,
            TimerSnapshot {
                sequence: 3,
                generation: 1,
                mode: TimerMode::Stopwatch,
                state: TimerState::Running,
                phase: None,
                completed_focus_count: 0,
                elapsed_ms: 3 * 60 * 1000 + 47 * 1000,
                target_ms: None,
                remaining_ms: None,
                anchor_unix_ms: Some(0),
                ..Default::default()
            },
            TimerCardModeTab::Stopwatch,
            false,
            SnappedEdges {
                right: true,
                bottom: true,
                ..Default::default()
            },
        ),
        (
            "r6_timer_pomo_hc",
            "番茄钟专注 · 高对比",
            BuiltinSkinId::HighContrast,
            AccentSource::System,
            TimerSnapshot {
                sequence: 4,
                generation: 1,
                mode: TimerMode::Pomodoro(PomodoroConfig::default()),
                state: TimerState::Running,
                phase: Some(PomodoroPhase::Focus),
                completed_focus_count: 0,
                elapsed_ms: 5 * 60 * 1000,
                target_ms: Some(25 * 60 * 1000),
                remaining_ms: Some(20 * 60 * 1000),
                anchor_unix_ms: Some(0),
                ..Default::default()
            },
            TimerCardModeTab::Pomodoro,
            false,
            SnappedEdges::default(),
        ),
    ];

    let mut prepared_timers = Vec::with_capacity(timer_specs.len());
    for (col, (id, label, skin_id, accent_src, snap, tab, pinned, snapped)) in
        timer_specs.into_iter().enumerate()
    {
        let mut p = make_dark_prefs();
        p.appearance.theme = skin_id.as_str().to_owned();
        p.appearance.accent_source = accent_src;
        let skin = p.resolve_skin(cover_bytes);
        let origin = [
            PAD + col as f32 * (COL_W + COL_GAP) + (COL_W - TIMER_DEFAULT_WIDTH_DIP) * 0.5,
            2310.0,
        ];
        let size = [TIMER_DEFAULT_WIDTH_DIP, TIMER_DEFAULT_HEIGHT_DIP];
        let layout = compute_timer_layout_at(origin, size, &skin);
        let display = resolve_timer_display(&snap, 0);
        let caption = format_timer_caption(&display).into_owned();
        let is_running = display.is_running;
        let is_pomo = display.is_pomodoro;
        let is_sw = display.is_stopwatch;
        let (quick_images, action_images) = rasterize_timer_control_icons(
            renderer, device, queue, EXPORT_DPI, &layout, &skin, is_running, is_pomo, is_sw, pinned,
        );
        let action_disabled = [
            false,
            false,
            if is_sw { !is_running } else { !is_pomo },
            false,
        ];
        let quick_active = [pinned, false];
        let backdrop_active = !skin.high_contrast && skin.surface_card.is_glass();
        prepared_timers.push(PreparedTimerCard {
            id,
            label,
            skin,
            origin,
            display,
            caption,
            active_tab: tab,
            pinned,
            snapped,
            backdrop_active,
            quick_images,
            action_images,
            action_disabled,
            quick_active,
        });
    }

    let timer_contents: Vec<TimerCardContent<'_>> = prepared_timers
        .iter()
        .map(|pt| {
            let layout = compute_timer_layout_at(
                pt.origin,
                [TIMER_DEFAULT_WIDTH_DIP, TIMER_DEFAULT_HEIGHT_DIP],
                &pt.skin,
            );
            TimerCardContent {
                display: &pt.display,
                active_tab: pt.active_tab,
                pinned: pt.pinned,
                snapped: pt.snapped,
                task_label: "",
                next_phase_preview: None,
                laps: &[],
                laps_scroll_dip: 0.0,
                motion: crate::native::timer_card::TimerMotionSnapshot {
                    digits_y: layout.digits_rect.y,
                    digits_size: layout.digits_font_dip,
                    ..Default::default()
                },
                hovered_preset: None,
                hovered_task_label: false,
                hovered_clear_laps: false,
            }
        })
        .collect();
    let timer_visuals: Vec<TimerControlVisuals> = prepared_timers
        .iter()
        .map(|pt| TimerControlVisuals {
            tab_motions: [ButtonMotion::new(MotionPolicy::Reduced); TIMER_TAB_COUNT],
            quick_motions: [ButtonMotion::new(MotionPolicy::Reduced); TIMER_QUICK_COUNT],
            action_motions: [ButtonMotion::new(MotionPolicy::Reduced); TIMER_ACTION_COUNT],
            action_disabled: pt.action_disabled,
            quick_active: pt.quick_active,
            quick_images: pt.quick_images.clone(),
            action_images: pt.action_images.clone(),
        })
        .collect();

    for (col, pt) in prepared_timers.iter().enumerate() {
        let slot_x = PAD + col as f32 * (COL_W + COL_GAP);
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{}.label", pt.id),
            None,
            pt.label,
            DipRect::new(slot_x, 2288.0, COL_W, 16.0),
            10.5,
            dark_skin.typography.weights.regular,
            dark_skin.colors.muted_foreground,
            &dark_skin,
        );
        let size = [TIMER_DEFAULT_WIDTH_DIP, TIMER_DEFAULT_HEIGHT_DIP];
        let layout = compute_timer_layout_at(pt.origin, size, &pt.skin);
        draw_timer_card_into(
            &mut frame,
            &layout,
            &pt.skin,
            &timer_contents[col],
            &pt.caption,
            &timer_visuals[col],
            pt.backdrop_active,
            0.0,
        );
        report.push_region(pt.id, None, "surface", layout.outer);
        for (i, r) in layout.action_rects.iter().enumerate() {
            report.push_region(format!("{}.action.{i}", pt.id), Some(pt.id), "control", *r);
        }
    }

    save_sheet(
        directory,
        SHEET_3_NAME,
        W,
        H,
        &frame,
        report,
        renderer,
        device,
        queue,
        fonts,
    )
}

// ============================================================================
// Sheet 04: Overlays & Edit Micro-Toolbar (3 Skins × Horizontal Bands)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn export_sheet_04_overlays_and_edit(
    directory: &Path,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    dark_cover_image: Option<&Image>,
    light_cover_image: Option<&Image>,
) -> Result<SheetOutput, String> {
    const W: f32 = 1960.0;
    const BAND_PAD_X: f32 = 24.0;
    const INNER_W: f32 = W - BAND_PAD_X * 2.0;
    const PREVIEW_TITLE: &str = "夜航星辰";
    const PREVIEW_ARTIST: &str = "林澈 · 午夜漫游";
    const PREVIEW_ALBUM: &str = "专辑：午夜漫游 EP (Deluxe)";
    const PREVIEW_GAP_X: f32 = 24.0;

    let snapshot = sample_audio_snapshot();
    let menu_items = sample_menu_items();
    let toast_content = TrackToastContent {
        title: "夜航星辰".into(),
        artist: "林澈 · 午夜漫游 EP".into(),
        source_label: "网易云音乐".into(),
        icon_override: None,
        timer_actions: None,
    };
    let timer_toast_content = TrackToastContent {
        title: "专注时间结束".into(),
        artist: "已完成 1 轮番茄钟 · 休息一下".into(),
        source_label: "计时器".into(),
        icon_override: Some(IconId::Timer),
        timer_actions: Some(crate::native::overlays::timer_toast::TimerToastMeta {
            phase: Some(af_contract::timer::PomodoroPhase::Focus),
            completed_focus_count: 1,
        }),
    };
    let hover_caps = HoverCapabilities {
        playing: true,
        can_previous: false,
        can_play_pause: true,
        can_next: true,
        show_queue: true,
        pending_output: true,
        pending_input: false,
        pending_volume: false,
    };
    let motions = [ButtonMotion::new(MotionPolicy::Reduced); 7];

    let mut base_layout = af_components::PresetId::MediaBar.materialize();
    if !EditToolbarState::from_layout(&base_layout).is_visible(EditUnitToggle::Lyrics) {
        let _ = apply_unit_toggle(&mut base_layout, EditUnitToggle::Lyrics);
    }
    let tb_state_1 = EditToolbarState::from_layout_and_prefs(
        &base_layout,
        TaskbarPlacementMode::Auto,
        false,
        SurfaceMode::Transparent,
        HoverControlsMode::External,
        None,
    );
    let tb_state_2 = EditToolbarState::from_layout_and_prefs(
        &base_layout,
        TaskbarPlacementMode::CenterAdjacent,
        true,
        SurfaceMode::Frosted,
        HoverControlsMode::InlineBlur,
        None,
    )
    .with_active_group(Some(EditToolbarGroup::Layout));
    let tb_state_3 = EditToolbarState::from_layout_and_prefs(
        &base_layout,
        TaskbarPlacementMode::Auto,
        false,
        SurfaceMode::Transparent,
        HoverControlsMode::External,
        Some("380 DIP".into()),
    );

    // Pre-solve per-skin heights so bands never clip or overlap.
    struct BandPlan {
        skin: Skin,
        skin_id: BuiltinSkinId,
        wallpaper: Option<Image>,
        band_y: f32,
        band_h: f32,
        upper_y: f32,
        lower_y: f32,
        hover_skin: Skin,
        hover_layout: super::hover_bar::HoverLayout,
        hover_icons: Vec<Option<Image>>,
        tip_metrics: super::hover_bar::TooltipMetrics,
        toast_layout: TrackToastLayout,
        timer_toast_layout: TrackToastLayout,
        toast_placeholder: Option<Image>,
        timer_toast_icon: Option<Image>,
        preview_size: [f32; 2],
        preview_label_y: f32,
        preview_placeholder: Option<Image>,
        audio_icons: super::overlays::audio_control::AudioControlIcons,
        menu_layout: MenuLayout,
        menu_icons: Vec<Option<Image>>,
        tb1_size: [f32; 2],
        tb2_size: [f32; 2],
        compact_out_h: f32,
        control_h: f32,
    }

    let mut plans = Vec::with_capacity(BuiltinSkinId::ALL.len());
    let mut y_cursor = 0.0_f32;
    for skin_id in BuiltinSkinId::ALL {
        let skin = Skin::builtin(skin_id);
        let hover_skin = resolve_adaptive_hover_skin(&skin, Some(!skin.is_dark));
        let hover_layout = compute_hover_layout(TaskbarEdge::Bottom, true, &hover_skin);
        let hover_icons = rasterize_hover_icons(
            renderer,
            device,
            queue,
            EXPORT_DPI,
            &hover_layout,
            hover_caps,
            &hover_skin,
        );
        let tip_metrics = measure_tooltip_lines_dip(
            "扬声器 (Realtek(R) Audio)",
            Some("滚轮切换设备 · 点击打开列表"),
            &skin,
            fonts,
        );
        let toast_layout = TrackToastLayout::compute_for_skin(&skin);
        let timer_toast_layout = TrackToastLayout::compute_for_skin_with_options(&skin, None, true);
        let toast_placeholder = rasterize_placeholder_icon(
            renderer,
            device,
            queue,
            EXPORT_DPI,
            toast_layout.cover_rect,
            &skin,
        );
        let timer_icon_px =
            (toast_layout.cover_rect.w.min(toast_layout.cover_rect.h) * 0.52 * SCALE)
                .round()
                .clamp(16.0, 96.0) as u32;
        let timer_toast_icon = renderer
            .svg_tinted(
                device,
                queue,
                [timer_icon_px, timer_icon_px],
                resolve_icon_svg(skin.icon_pack, IconId::Timer, None).as_bytes(),
                skin.colors.primary,
            )
            .ok();
        let (preview_w, preview_h) = preview_card_size_dip(
            Some([COVER_PX, COVER_PX]),
            PREVIEW_TITLE,
            PREVIEW_ARTIST,
            PREVIEW_ALBUM,
            &skin,
        );
        let preview_pad = skin.spacing.md_dip.max(10.0);
        let preview_cover_side = (preview_w - preview_pad * 2.0).max(1.0);
        let preview_icon_px = (preview_cover_side * 0.48 * SCALE)
            .round()
            .clamp(16.0, 96.0) as u32;
        let preview_placeholder = renderer
            .svg_tinted(
                device,
                queue,
                [preview_icon_px, preview_icon_px],
                resolve_icon_svg(skin.icon_pack, IconId::MusicNote, None).as_bytes(),
                skin.colors.muted_foreground,
            )
            .ok();
        let audio_icons = rasterize_audio_control_icons(&skin, EXPORT_DPI, |id, px, color| {
            let svg = resolve_icon_svg(skin.icon_pack, id, None);
            renderer
                .svg_tinted(device, queue, [px, px], svg.as_bytes(), color)
                .ok()
        });
        let menu_layout = MenuLayout::compute(&menu_items, &skin, fonts);
        let menu_icons =
            rasterize_menu_icons(&menu_items, Some(1), &skin, EXPORT_DPI, |id, px, color| {
                let svg = resolve_icon_svg(skin.icon_pack, id, None);
                renderer
                    .svg_tinted(device, queue, [px, px], svg.as_bytes(), color)
                    .ok()
            });

        let c_out = solve_compact_layout_at(
            [0.0, 0.0],
            CompactAudioMode::OutputDevice,
            &snapshot,
            &CompactDrawState {
                hovered_device: Some(1),
                ..Default::default()
            },
            &skin,
            fonts,
        );
        let c_in = solve_compact_layout_at(
            [0.0, 0.0],
            CompactAudioMode::InputDevice,
            &snapshot,
            &CompactDrawState::default(),
            &skin,
            fonts,
        );
        let ctrl_measure = solve_audio_control_layout(
            [0.0, 0.0],
            &snapshot,
            &AudioControlDrawState {
                open_dropdown: Some(DropdownTarget::OutputDefault),
                hovered: Some(super::overlays::audio_control::ControlHit::OutputCombo),
                ..Default::default()
            },
            &audio_icons,
            &[],
            &skin,
            fonts,
        );
        let (r1, _) = build_edit_toolbar_scene([0.0, 0.0], &tb_state_1, None, None, &skin, fonts);
        let (r2, _) = build_edit_toolbar_scene(
            [0.0, 0.0],
            &tb_state_2,
            Some(EditToolbarHit::Placement(
                TaskbarPlacementMode::CenterAdjacent,
            )),
            None,
            &skin,
            fonts,
        );
        let (r3, _) = build_edit_toolbar_scene([0.0, 0.0], &tb_state_3, None, None, &skin, fonts);

        let col1_base_h = (22.0 + hover_layout.height_dip)
            + 26.0
            + (22.0 + tip_metrics.height_dip)
            + 26.0
            + (22.0 + toast_layout.height_dip)
            + 26.0
            + (22.0 + timer_toast_layout.height_dip);
        let col2_h = (22.0 + c_out.total_size_dip[1]) + 28.0 + (22.0 + c_in.total_size_dip[1]);
        let preview_row_offset = col1_base_h.max(col2_h) + 26.0;
        let left_block_h = preview_row_offset + 22.0 + preview_h;
        let col4_h = 22.0 + ctrl_measure.total_size_dip[1];
        let col6_h = 22.0 + menu_layout.height_dip;
        let upper_h = left_block_h.max(col4_h).max(col6_h).ceil();
        let lower_h = (22.0 + r1.h.max(r2.h).max(r3.h)).ceil();
        let band_h = 44.0 + upper_h + 24.0 + lower_h + 26.0;

        let wp_theme = WallpaperTheme::from_skin(&skin);
        let wallpaper = if wp_theme == WallpaperTheme::HighContrast {
            None
        } else {
            Some(build_wallpaper_image(
                renderer,
                device,
                queue,
                dip_size_px(W, band_h),
                wp_theme,
            )?)
        };

        plans.push(BandPlan {
            skin,
            skin_id,
            wallpaper,
            band_y: y_cursor,
            band_h,
            upper_y: y_cursor + 44.0,
            lower_y: y_cursor + 44.0 + upper_h + 24.0,
            hover_skin,
            hover_layout,
            hover_icons,
            tip_metrics,
            toast_layout,
            timer_toast_layout,
            toast_placeholder,
            timer_toast_icon,
            preview_size: [preview_w, preview_h],
            preview_label_y: y_cursor + 44.0 + preview_row_offset,
            preview_placeholder,
            audio_icons,
            menu_layout,
            menu_icons,
            tb1_size: [r1.w, r1.h],
            tb2_size: [r2.w, r2.h],
            compact_out_h: c_out.total_size_dip[1],
            control_h: ctrl_measure.total_size_dip[1],
        });
        y_cursor += band_h;
    }

    let total_h = y_cursor;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    let mut report = DebugReport::new(
        "acceptance-04-overlays-and-edit-ui",
        SHEET_4_NAME,
        EXPORT_DPI,
        [W, total_h],
        dip_size_px(W, total_h),
    );

    // Pre-solve owned scenes so references outlive `paint_*` calls inside the single Frame.
    let mut band_compact_out = Vec::with_capacity(plans.len());
    let mut band_compact_in = Vec::with_capacity(plans.len());
    let mut band_compact_vol = Vec::with_capacity(plans.len());
    let mut band_control = Vec::with_capacity(plans.len());
    let mut band_dropdown = Vec::with_capacity(plans.len());
    let mut band_menu = Vec::with_capacity(plans.len());
    let mut band_tb1 = Vec::with_capacity(plans.len());
    let mut band_tb2 = Vec::with_capacity(plans.len());
    let mut band_tb3 = Vec::with_capacity(plans.len());

    const COL1_X: f32 = BAND_PAD_X;
    const COL2_X: f32 = 368.0;
    const COL3_X: f32 = 712.0;
    const COL4_X: f32 = 868.0;
    const COL5_X: f32 = 1212.0;
    const COL6_X: f32 = 1504.0;

    let band_titles: Vec<String> = plans
        .iter()
        .map(|plan| {
            format!(
                "04 · 浮层与编辑微工具条 · {} ({})",
                plan.skin.name_zh,
                plan.skin_id.as_str()
            )
        })
        .collect();

    for plan in &plans {
        let skin = &plan.skin;
        let out_pos = [COL2_X, plan.upper_y + 22.0];
        let in_pos = [COL2_X, out_pos[1] + plan.compact_out_h + 48.0];
        let vol_pos = [COL3_X, plan.upper_y + 22.0];
        let ctrl_pos = [COL4_X, plan.upper_y + 22.0];
        let dd_pos = [COL5_X, plan.upper_y + 22.0];
        let menu_pos = [COL6_X, plan.upper_y + 22.0];

        band_compact_out.push((
            out_pos,
            solve_compact_layout_at(
                out_pos,
                CompactAudioMode::OutputDevice,
                &snapshot,
                &CompactDrawState {
                    hovered_device: Some(1),
                    ..Default::default()
                },
                skin,
                fonts,
            ),
        ));
        band_compact_in.push((
            in_pos,
            solve_compact_layout_at(
                in_pos,
                CompactAudioMode::InputDevice,
                &snapshot,
                &CompactDrawState::default(),
                skin,
                fonts,
            ),
        ));
        band_compact_vol.push((
            vol_pos,
            solve_compact_layout_at(
                vol_pos,
                CompactAudioMode::AppVolume,
                &snapshot,
                &CompactDrawState {
                    slider_hovered: true,
                    ..Default::default()
                },
                skin,
                fonts,
            ),
        ));
        band_control.push((
            ctrl_pos,
            solve_audio_control_layout(
                ctrl_pos,
                &snapshot,
                &AudioControlDrawState {
                    open_dropdown: Some(DropdownTarget::OutputDefault),
                    hovered: Some(super::overlays::audio_control::ControlHit::OutputCombo),
                    ..Default::default()
                },
                &plan.audio_icons,
                &[],
                skin,
                fonts,
            ),
        ));
        band_dropdown.push((
            dd_pos,
            solve_dropdown_layout(
                dd_pos,
                268.0,
                DropdownTarget::OutputDefault,
                &snapshot,
                &AudioControlDrawState {
                    dropdown_hovered: Some(1),
                    ..Default::default()
                },
                skin,
                fonts,
            ),
        ));
        band_menu.push(build_menu_scene(
            menu_pos,
            &menu_items,
            &plan.menu_icons,
            Some(1),
            Some(5),
            plan.menu_layout.width_dip,
            skin,
            fonts,
        ));

        let tb1_pos = [BAND_PAD_X, plan.lower_y + 22.0];
        let tb2_pos = [tb1_pos[0] + plan.tb1_size[0] + 28.0, plan.lower_y + 22.0];
        let tb3_pos = [tb2_pos[0] + plan.tb2_size[0] + 28.0, plan.lower_y + 22.0];
        band_tb1.push(build_edit_toolbar_scene(
            tb1_pos,
            &tb_state_1,
            None,
            None,
            skin,
            fonts,
        ));
        band_tb2.push(build_edit_toolbar_scene(
            tb2_pos,
            &tb_state_2,
            Some(EditToolbarHit::Placement(
                TaskbarPlacementMode::CenterAdjacent,
            )),
            None,
            skin,
            fonts,
        ));
        band_tb3.push(build_edit_toolbar_scene(
            tb3_pos,
            &tb_state_3,
            None,
            None,
            skin,
            fonts,
        ));
    }

    // Paint all 3 bands; every floating overlay has `parent: None` so zero false sibling overlaps.
    for (idx, plan) in plans.iter().enumerate() {
        let skin = &plan.skin;
        let pfx = plan.skin_id.as_str();
        let backdrop_active = !skin.high_contrast && skin.surface_card.is_glass();
        let band_rect = DipRect::new(0.0, plan.band_y, W, plan.band_h);
        draw_wallpaper(&mut frame, band_rect, plan.wallpaper.as_ref(), skin);
        if idx > 0 {
            frame.quad(
                DipRect::new(0.0, plan.band_y, W, 1.0),
                0.0,
                Paint::Solid(skin.colors.border),
            );
        }

        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.band_title"),
            None,
            &band_titles[idx],
            DipRect::new(BAND_PAD_X, plan.band_y + 12.0, INNER_W, 20.0),
            13.5,
            skin.typography.weights.semibold,
            skin.colors.foreground,
            skin,
        );

        // Col 1: Hover bar + Dual-line ToolTip + Track Toast
        let hover_pos = [COL1_X, plan.upper_y + 22.0];
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.hover.label"),
            None,
            "栏外悬停控制条 (7 钮 · 透明无壳)",
            DipRect::new(COL1_X, plan.upper_y, 320.0, 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        draw_hover_controls_into(
            &mut frame,
            hover_pos,
            &plan.hover_layout,
            hover_caps,
            &motions,
            &plan.hover_icons,
            &plan.hover_skin,
            backdrop_active,
        );
        let hover_id = format!("{pfx}.hover");
        report.push_region(
            &hover_id,
            None,
            "hover_bar",
            DipRect::new(
                hover_pos[0],
                hover_pos[1],
                plan.hover_layout.width_dip,
                plan.hover_layout.height_dip,
            ),
        );
        for (bi, br) in plan.hover_layout.buttons.iter().enumerate() {
            report.push_region(
                format!("{hover_id}.btn.{bi}"),
                Some(&hover_id),
                "control",
                DipRect::new(hover_pos[0] + br.x, hover_pos[1] + br.y, br.w, br.h),
            );
        }

        let tip_label_y = hover_pos[1] + plan.hover_layout.height_dip + 26.0;
        let tip_rect = DipRect::new(
            COL1_X,
            tip_label_y + 22.0,
            plan.tip_metrics.width_dip,
            plan.tip_metrics.height_dip,
        );
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.tooltip.label"),
            None,
            "ToolTip（常规字重 + 操作副行）",
            DipRect::new(COL1_X, tip_label_y, 320.0, 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        draw_glass_backing(
            &mut frame,
            tip_rect,
            skin.radius.md_dip.min(tip_rect.h * 0.5),
            skin,
            backdrop_active,
        );
        draw_tooltip_lines_into(
            &mut frame,
            tip_rect,
            "扬声器 (Realtek(R) Audio)",
            Some("滚轮切换设备 · 点击打开列表"),
            plan.tip_metrics,
            skin,
            backdrop_active,
        );
        report.push_region(format!("{pfx}.tooltip"), None, "tooltip", tip_rect);

        let toast_label_y = tip_rect.y + tip_rect.h + 26.0;
        let toast_pos = [COL1_X, toast_label_y + 22.0];
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.toast.label"),
            None,
            "切歌灵动通知 (track_toast)",
            DipRect::new(COL1_X, toast_label_y, 320.0, 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        let toast_r = DipRect::new(
            toast_pos[0],
            toast_pos[1],
            plan.toast_layout.width_dip,
            plan.toast_layout.height_dip,
        );
        draw_glass_backing(
            &mut frame,
            toast_r,
            skin.radius.card_dip,
            skin,
            backdrop_active,
        );
        let band_cover = if skin.is_dark {
            dark_cover_image
        } else {
            light_cover_image
        };
        draw_track_toast_into(
            &mut frame,
            toast_pos,
            &plan.toast_layout,
            &toast_content,
            band_cover,
            plan.toast_placeholder.as_ref(),
            true,
            skin,
            backdrop_active,
            0.0,
        );
        let toast_id = format!("{pfx}.toast");
        report.push_region(&toast_id, None, "toast", toast_r);
        report.push_region(
            format!("{toast_id}.cover"),
            Some(&toast_id),
            "image",
            shift_rect(toast_pos, plan.toast_layout.cover_rect),
        );
        report.push_region(
            format!("{toast_id}.badge"),
            Some(&toast_id),
            "text",
            shift_rect(toast_pos, plan.toast_layout.badge_rect),
        );
        report.push_region(
            format!("{toast_id}.title"),
            Some(&toast_id),
            "text",
            shift_rect(toast_pos, plan.toast_layout.title_rect),
        );
        report.push_region(
            format!("{toast_id}.artist"),
            Some(&toast_id),
            "text",
            shift_rect(toast_pos, plan.toast_layout.artist_rect),
        );

        let timer_toast_label_y = toast_r.y + toast_r.h + 26.0;
        let timer_toast_pos = [COL1_X, timer_toast_label_y + 22.0];
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.timer_toast.label"),
            None,
            "计时到期提醒 (timer_toast)",
            DipRect::new(COL1_X, timer_toast_label_y, 320.0, 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        let timer_toast_r = DipRect::new(
            timer_toast_pos[0],
            timer_toast_pos[1],
            plan.timer_toast_layout.width_dip,
            plan.timer_toast_layout.height_dip,
        );
        draw_glass_backing(
            &mut frame,
            timer_toast_r,
            skin.radius.card_dip,
            skin,
            backdrop_active,
        );
        draw_track_toast_into(
            &mut frame,
            timer_toast_pos,
            &plan.timer_toast_layout,
            &timer_toast_content,
            None,
            plan.timer_toast_icon.as_ref(),
            false,
            skin,
            backdrop_active,
            0.0,
        );
        report.push_region(format!("{pfx}.timer_toast"), None, "toast", timer_toast_r);

        // Left lower whitespace: Cover Preview Cards (with cover + empty placeholder), reusing hover_bar production path
        let [preview_w, preview_h] = plan.preview_size;
        let preview_radius = skin.radius.lg_dip.min(preview_w.min(preview_h) * 0.5);
        let preview_card_y = plan.preview_label_y + 22.0;
        let preview_r = DipRect::new(COL1_X, preview_card_y, preview_w, preview_h);
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.cover_preview.label"),
            None,
            "FloatingHalo 浮光预览 · 含封面",
            DipRect::new(COL1_X, plan.preview_label_y, preview_w, 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        draw_glass_backing(&mut frame, preview_r, preview_radius, skin, backdrop_active);
        draw_cover_preview_card(
            &mut frame,
            preview_r,
            band_cover.map(|img| (img, [COVER_PX, COVER_PX])),
            None,
            PREVIEW_TITLE,
            PREVIEW_ARTIST,
            PREVIEW_ALBUM,
            0.0,
            skin,
            backdrop_active,
        );
        report.push_region(
            format!("{pfx}.cover_preview"),
            None,
            "cover_preview",
            preview_r,
        );

        let preview_empty_x = COL1_X + preview_w + PREVIEW_GAP_X;
        let preview_empty_r = DipRect::new(preview_empty_x, preview_card_y, preview_w, preview_h);
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.cover_preview_empty.label"),
            None,
            "FloatingHalo 浮光预览 · 无封面",
            DipRect::new(preview_empty_x, plan.preview_label_y, preview_w, 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        draw_glass_backing(
            &mut frame,
            preview_empty_r,
            preview_radius,
            skin,
            backdrop_active,
        );
        draw_cover_preview_card(
            &mut frame,
            preview_empty_r,
            None,
            plan.preview_placeholder.as_ref(),
            PREVIEW_TITLE,
            PREVIEW_ARTIST,
            PREVIEW_ALBUM,
            0.0,
            skin,
            backdrop_active,
        );
        report.push_region(
            format!("{pfx}.cover_preview_empty"),
            None,
            "cover_preview",
            preview_empty_r,
        );

        // Col 2: Compact Output + Compact Input
        let (out_pos, out_scene) = &band_compact_out[idx];
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.compact_out.label"),
            None,
            "音频轻弹窗 · 输出（蓝牙电量）",
            DipRect::new(
                out_pos[0],
                out_pos[1] - 22.0,
                out_scene.total_size_dip[0],
                16.0,
            ),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        let out_r = DipRect::new(
            out_pos[0],
            out_pos[1],
            out_scene.total_size_dip[0],
            out_scene.total_size_dip[1],
        );
        draw_glass_backing(
            &mut frame,
            out_r,
            skin.radius.card_dip,
            skin,
            backdrop_active,
        );
        paint_compact_scenes(
            &mut frame,
            *out_pos,
            out_scene,
            0.0,
            skin,
            backdrop_active,
            0.0,
        );
        report.push_region(format!("{pfx}.compact_out"), None, "popover", out_r);

        let (in_pos, in_scene) = &band_compact_in[idx];
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.compact_in.label"),
            None,
            "音频轻弹窗 · 输入（长中文换行）",
            DipRect::new(
                in_pos[0],
                in_pos[1] - 22.0,
                in_scene.total_size_dip[0],
                16.0,
            ),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        let in_r = DipRect::new(
            in_pos[0],
            in_pos[1],
            in_scene.total_size_dip[0],
            in_scene.total_size_dip[1],
        );
        draw_glass_backing(
            &mut frame,
            in_r,
            skin.radius.card_dip,
            skin,
            backdrop_active,
        );
        paint_compact_scenes(
            &mut frame,
            *in_pos,
            in_scene,
            0.0,
            skin,
            backdrop_active,
            0.0,
        );
        report.push_region(format!("{pfx}.compact_in"), None, "popover", in_r);

        // Col 3: Vertical App Volume
        let (vol_pos, vol_scene) = &band_compact_vol[idx];
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.compact_vol.label"),
            None,
            "竖向音量",
            DipRect::new(
                vol_pos[0],
                vol_pos[1] - 22.0,
                vol_scene.total_size_dip[0].max(96.0),
                16.0,
            ),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        let vol_r = DipRect::new(
            vol_pos[0],
            vol_pos[1],
            vol_scene.total_size_dip[0],
            vol_scene.total_size_dip[1],
        );
        draw_glass_backing(
            &mut frame,
            vol_r,
            skin.radius.card_dip,
            skin,
            backdrop_active,
        );
        paint_compact_scenes(
            &mut frame,
            *vol_pos,
            vol_scene,
            0.0,
            skin,
            backdrop_active,
            0.0,
        );
        report.push_region(format!("{pfx}.compact_vol"), None, "popover", vol_r);

        // Col 4: Tray AudioControl aggregate popup
        let (ctrl_pos, ctrl_scene) = &band_control[idx];
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.audio_control.label"),
            None,
            "托盘「音频控制」聚合弹窗",
            DipRect::new(
                ctrl_pos[0],
                ctrl_pos[1] - 22.0,
                ctrl_scene.total_size_dip[0],
                16.0,
            ),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        let ctrl_r = DipRect::new(
            ctrl_pos[0],
            ctrl_pos[1],
            ctrl_scene.total_size_dip[0],
            ctrl_scene.total_size_dip[1],
        );
        draw_glass_backing(
            &mut frame,
            ctrl_r,
            skin.radius.card_dip,
            skin,
            backdrop_active,
        );
        paint_audio_control_scenes(
            &mut frame,
            *ctrl_pos,
            ctrl_scene,
            0.0,
            skin,
            backdrop_active,
            0.0,
        );
        let ctrl_id = format!("{pfx}.audio_control");
        report.push_region(&ctrl_id, None, "popover", ctrl_r);
        report.push_region(
            format!("{ctrl_id}.apps_viewport"),
            Some(&ctrl_id),
            "viewport",
            ctrl_scene.apps_viewport,
        );

        // Col 5: Detached Acrylic Dropdown child
        let (dd_pos, dd_scene) = &band_dropdown[idx];
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.dropdown.label"),
            None,
            "独立 Acrylic 下拉子层",
            DipRect::new(
                dd_pos[0],
                dd_pos[1] - 22.0,
                dd_scene.total_size_dip[0],
                16.0,
            ),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        let dd_r = DipRect::new(
            dd_pos[0],
            dd_pos[1],
            dd_scene.total_size_dip[0],
            dd_scene.total_size_dip[1],
        );
        draw_glass_backing(
            &mut frame,
            dd_r,
            skin.radius.card_dip,
            skin,
            backdrop_active,
        );
        paint_dropdown_scenes(
            &mut frame,
            *dd_pos,
            dd_scene,
            0.0,
            skin,
            backdrop_active,
            0.0,
        );
        report.push_region(format!("{pfx}.dropdown"), None, "popover", dd_r);

        // Col 6: Menu popup
        let menu_scene = &band_menu[idx];
        let menu_r = menu_scene.root_rect();
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.menu.label"),
            None,
            "自绘右键菜单（勾选/子菜单/禁用/分隔）",
            DipRect::new(menu_r.x, menu_r.y - 22.0, 290.0, 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        draw_glass_backing(
            &mut frame,
            menu_r,
            skin.radius.card_dip,
            skin,
            backdrop_active,
        );
        draw_menu_into(&mut frame, menu_scene, skin, backdrop_active, 0.0);
        report.push_region(format!("{pfx}.menu"), None, "menu", menu_r);

        // Lower tier: 3 states of Edit Micro-Toolbar
        let (r1, s1) = &band_tb1[idx];
        let (r2, s2) = &band_tb2[idx];
        let (r3, s3) = &band_tb3[idx];
        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.tb1.label"),
            None,
            "编辑微工具条 · 有媒体态（双态 + 对齐 + 自动宽 + 快捷开关）",
            DipRect::new(r1.x, plan.lower_y, r1.w, 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        draw_glass_backing(&mut frame, *r1, skin.radius.card_dip, skin, backdrop_active);
        draw_edit_toolbar_into(&mut frame, *r1, s1, skin, backdrop_active, 0.0);
        report.push_region(format!("{pfx}.tb1"), None, "edit_toolbar", *r1);

        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.tb2.label"),
            None,
            "编辑微工具条 · 无媒体态（磨砂 + 栏内 + 3 单元）",
            DipRect::new(r2.x, plan.lower_y, r2.w, 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        draw_glass_backing(&mut frame, *r2, skin.radius.card_dip, skin, backdrop_active);
        draw_edit_toolbar_into(&mut frame, *r2, s2, skin, backdrop_active, 0.0);
        report.push_region(format!("{pfx}.tb2"), None, "edit_toolbar", *r2);

        draw_report_text(
            &mut frame,
            &mut report,
            fonts,
            format!("{pfx}.tb3.label"),
            None,
            "拖拽调宽 HUD 胶囊",
            DipRect::new(r3.x, plan.lower_y, r3.w.max(120.0), 16.0),
            10.5,
            skin.typography.weights.regular,
            skin.colors.muted_foreground,
            skin,
        );
        draw_glass_backing(&mut frame, *r3, skin.radius.card_dip, skin, backdrop_active);
        draw_edit_toolbar_into(&mut frame, *r3, s3, skin, backdrop_active, 0.0);
        report.push_region(format!("{pfx}.tb3"), None, "edit_toolbar_hud", *r3);
        let _ = plan.control_h;
    }

    save_sheet(
        directory,
        SHEET_4_NAME,
        W,
        total_h,
        &frame,
        report,
        renderer,
        device,
        queue,
        fonts,
    )
}

// ============================================================================
// Shared Helpers & Frozen Fixtures
// ============================================================================

pub(super) fn dip_size_px(w_dip: f32, h_dip: f32) -> [u32; 2] {
    [
        (w_dip * SCALE).round().max(1.0) as u32,
        (h_dip * SCALE).round().max(1.0) as u32,
    ]
}

fn shift_rect(origin: [f32; 2], r: DipRect) -> DipRect {
    DipRect::new(origin[0] + r.x, origin[1] + r.y, r.w, r.h)
}

fn make_dark_prefs() -> Preferences {
    let mut prefs = Preferences::default();
    prefs.appearance.theme = BuiltinSkinId::DarkFrosted.as_str().to_owned();
    prefs.system_light = false;
    prefs.system_transparency = true;
    prefs.system_contrast = None;
    prefs.system_accent = Some(SYSTEM_ACCENT_RGBA);
    prefs
}

fn make_light_prefs() -> Preferences {
    let mut prefs = Preferences::default();
    prefs.appearance.theme = BuiltinSkinId::LightMinimal.as_str().to_owned();
    prefs.system_light = true;
    prefs.system_transparency = true;
    prefs.system_contrast = None;
    prefs.system_accent = Some(SYSTEM_ACCENT_RGBA);
    prefs
}

fn parse_optional_hex_color(hex: Option<&str>) -> Option<Color> {
    hex.map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| parse_hex_rgba(s).ok())
}

const fn map_lyric_word_effect(effect: LyricWordEffect) -> LyricWordEffectKind {
    match effect {
        LyricWordEffect::Sweep => LyricWordEffectKind::Sweep,
        LyricWordEffect::Feather => LyricWordEffectKind::Feather,
        LyricWordEffect::SpringLift => LyricWordEffectKind::SpringLift,
        LyricWordEffect::LuminousGlow => LyricWordEffectKind::LuminousGlow,
        LyricWordEffect::FocusDepth => LyricWordEffectKind::FocusDepth,
    }
}

fn base_dark_skin() -> Skin {
    let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    skin.apply_accent_seed(SYSTEM_ACCENT_RGBA);
    skin
}

fn base_light_skin() -> Skin {
    let mut skin = Skin::builtin(BuiltinSkinId::LightMinimal);
    skin.apply_accent_seed(SYSTEM_ACCENT_RGBA);
    skin
}

fn default_taskbar_blocks(units: &[Unit]) -> Result<Vec<Block>, String> {
    units
        .iter()
        .copied()
        .map(|unit| {
            let bounds = unit
                .spec()
                .bounds(Mode::Taskbar)
                .ok_or_else(|| format!("taskbar bounds unavailable for unit {unit:?}"))?;
            Ok(Block {
                unit,
                visible: true,
                steps: bounds.default,
            })
        })
        .collect()
}

fn taskbar_lyric_tune_from_prefs(prefs: &Preferences) -> TaskbarLyricTune {
    let weight = prefs.appearance.font_weight.clamp(100, 900);
    let mb = &prefs.media_bar;
    TaskbarLyricTune {
        max_visible_lines: mb.lyrics_lines.clamp(1, 2),
        show_translation: mb.lyrics_translation,
        show_romanization: mb.lyrics_romanization,
        word_by_word: mb.lyrics_word_by_word,
        simplified: mb.lyrics_simplified,
        align: map_text_align(mb.text_align),
        weight,
        translation_weight: weight.saturating_sub(200).max(400),
        word_effect: map_lyric_word_effect(mb.lyrics_word_effect),
        effect: Some(crate::native::host::map_lyric_effect_config(mb)),
        glow_radius_dip: f32::from(mb.lyrics_glow_radius_px),
        glow_strength: f32::from(mb.lyrics_glow_strength) / 100.0,
        inactive_blur_dip: f32::from(mb.lyrics_inactive_blur_tenths_px) / 10.0,
        auto_color: mb.lyrics_auto_color,
        custom_highlight: parse_optional_hex_color(mb.lyrics_custom_highlight_hex.as_deref()),
        custom_base: parse_optional_hex_color(mb.lyrics_custom_base_hex.as_deref()),
        ..TaskbarLyricTune::default()
    }
}

fn make_playing_song(title: &str, artist: &str) -> Arc<Song> {
    Arc::new(Song::new(
        "acceptance",
        1,
        &MediaSession {
            key: format!("acc-{title}"),
            source_id: "cloudmusic.exe".into(),
            generation: 1,
            playback: Playback::Playing,
            track: Some(Track {
                title: title.into(),
                artist: artist.into(),
                album: "午夜漫游 EP".into(),
                artwork_available: true,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: None,
            commands: vec![MediaAction::Previous, MediaAction::Pause, MediaAction::Next],
        },
    ))
}

fn traditional_lyrics_doc() -> LyricsDocument {
    LyricsDocument {
        format: Format::Yrc,
        content: LyricsContent::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 4200,
                text: "繁星閃爍半透明的夜空".into(),
                translation: Some("Stars flicker across the translucent night sky".into()),
                romanization: Some("Fán xīng shǎn shuò bàn tòu míng de yè kōng".into()),
                words: vec![
                    Word {
                        start_ms: 0,
                        end_ms: 900,
                        text: "繁星".into(),
                    },
                    Word {
                        start_ms: 900,
                        end_ms: 1800,
                        text: "閃爍".into(),
                    },
                    Word {
                        start_ms: 1800,
                        end_ms: 2800,
                        text: "半透明的".into(),
                    },
                    Word {
                        start_ms: 2800,
                        end_ms: 3600,
                        text: "夜空".into(),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 4200,
                end_ms: 8400,
                text: "微風輕拂著遠方的燈火".into(),
                translation: Some("A gentle breeze brushes distant city lights".into()),
                romanization: Some("Wēi fēng qīng fú zhe yuǎn fāng de dēng huǒ".into()),
                words: Vec::new(),
                is_background: false,
            },
        ],
    }
}

fn tall_lyrics_doc() -> LyricsDocument {
    LyricsDocument {
        format: Format::Yrc,
        content: LyricsContent::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 600,
                text: "夜色慢慢覆蓋這座海岸".into(),
                translation: Some("Night slowly covers the quiet shoreline".into()),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 600,
                end_ms: 1200,
                text: "潮聲在窗邊輕聲迴盪".into(),
                translation: Some("Tidal echoes whisper beside the window".into()),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 1200,
                end_ms: 4200,
                text: "繁星閃爍半透明的夜空".into(),
                translation: Some("Stars flicker across the translucent night sky".into()),
                romanization: Some("Fán xīng shǎn shuò bàn tòu míng de yè kōng".into()),
                words: vec![
                    Word {
                        start_ms: 1200,
                        end_ms: 1650,
                        text: "繁星".into(),
                    },
                    Word {
                        start_ms: 1650,
                        end_ms: 1950,
                        text: "閃爍".into(),
                    },
                    Word {
                        start_ms: 1950,
                        end_ms: 2800,
                        text: "半透明的".into(),
                    },
                    Word {
                        start_ms: 2800,
                        end_ms: 3600,
                        text: "夜空".into(),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 4200,
                end_ms: 6400,
                text: "微風輕拂著遠方的燈火".into(),
                translation: Some("A gentle breeze brushes distant city lights".into()),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 6400,
                end_ms: 8600,
                text: "時間在旋律裡緩緩展開".into(),
                translation: Some("Time gently unfolds inside the melody".into()),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 8600,
                end_ms: 10800,
                text: "我們沿著星軌繼續航行".into(),
                translation: Some("We keep sailing along the starlight trail".into()),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 10800,
                end_ms: 13200,
                text: "直到天邊透出第一道晨光".into(),
                translation: Some("Until dawn breaks across the far horizon".into()),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    }
}

fn sample_metrics() -> [MetricSample; 3] {
    [
        MetricSample {
            kind: MetricItemKind::Cpu,
            label: "CPU",
            value_text: "28%".into(),
            ratio: 0.28,
            history: vec![0.18, 0.24, 0.31, 0.26, 0.28, 0.34, 0.28],
        },
        MetricSample {
            kind: MetricItemKind::Memory,
            label: "MEM",
            value_text: "64%".into(),
            ratio: 0.64,
            history: vec![0.58, 0.60, 0.62, 0.63, 0.61, 0.65, 0.64],
        },
        MetricSample {
            kind: MetricItemKind::Gpu,
            label: "GPU",
            value_text: "41%".into(),
            ratio: 0.41,
            history: vec![0.22, 0.35, 0.48, 0.39, 0.44, 0.40, 0.41],
        },
    ]
}

fn sample_audio_snapshot() -> AudioControlSnapshot {
    AudioControlSnapshot {
        instance_id: "acceptance-audio".into(),
        output_devices: vec![
            AudioDeviceItem {
                id: "ep-spk".into(),
                name: "扬声器 (Realtek(R) Audio)".into(),
                direction: Direction::Output,
                is_default: true,
                bluetooth_battery: None,
            },
            AudioDeviceItem {
                id: "ep-bt".into(),
                name: "耳机 (WH-1000XM5 Stereo)".into(),
                direction: Direction::Output,
                is_default: false,
                bluetooth_battery: Some(BatteryBadge {
                    percent: 84,
                    charging: Some(false),
                }),
            },
            AudioDeviceItem {
                id: "ep-low".into(),
                name: "AirPods Pro 2".into(),
                direction: Direction::Output,
                is_default: false,
                bluetooth_battery: Some(BatteryBadge {
                    percent: 16,
                    charging: Some(true),
                }),
            },
        ],
        input_devices: vec![
            AudioDeviceItem {
                id: "ep-mic-intel".into(),
                name: LONG_CHINESE_MIC_NAME.into(),
                direction: Direction::Input,
                is_default: true,
                bluetooth_battery: None,
            },
            AudioDeviceItem {
                id: "ep-mic-usb".into(),
                name: "USB 电容麦克风".into(),
                direction: Direction::Input,
                is_default: false,
                bluetooth_battery: None,
            },
        ],
        spatial: SpatialDisplayState::Off,
        applications: vec![
            AppMixerItem {
                id: "exe:cloudmusic.exe".into(),
                name: "网易云音乐".into(),
                icon: None,
                volume_percent: 68,
                muted: false,
                is_current_media: true,
                routable_output: true,
                routable_input: true,
                routed_output_id: None,
                routed_input_id: None,
                route_status: None,
            },
            AppMixerItem {
                id: "exe:msedge.exe".into(),
                name: "Microsoft Edge".into(),
                icon: None,
                volume_percent: 38,
                muted: true,
                is_current_media: false,
                routable_output: true,
                routable_input: false,
                routed_output_id: None,
                routed_input_id: None,
                route_status: None,
            },
            AppMixerItem {
                id: "system-sounds".into(),
                name: "系统声音".into(),
                icon: None,
                volume_percent: 45,
                muted: false,
                is_current_media: false,
                routable_output: false,
                routable_input: false,
                routed_output_id: None,
                routed_input_id: None,
                route_status: None,
            },
        ],
    }
}

fn sample_menu_items() -> Vec<MenuItemModel> {
    vec![
        MenuItemModel::Command {
            label: "打开设置中心".into(),
            icon: Some(IconId::Settings),
            checked: false,
        },
        MenuItemModel::Command {
            label: "编辑任务栏布局".into(),
            icon: Some(IconId::Layers),
            checked: true,
        },
        MenuItemModel::Command {
            label: "刷新媒体与歌词".into(),
            icon: Some(IconId::Refresh),
            checked: false,
        },
        MenuItemModel::Separator,
        MenuItemModel::Command {
            label: "桌面歌词卡".into(),
            icon: Some(IconId::Lyrics),
            checked: true,
        },
        MenuItemModel::Submenu {
            label: "音频输出设备".into(),
            icon: Some(IconId::OutputDevice),
        },
        MenuItemModel::Disabled {
            label: "高级诊断（原型期禁用）".into(),
            icon: None,
        },
        MenuItemModel::Separator,
        MenuItemModel::Command {
            label: "退出 AF-Desktop".into(),
            icon: Some(IconId::Close),
            checked: false,
        },
    ]
}

pub(super) fn render_bar_image(
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    params: BarRenderParams<'_>,
) -> Result<RenderedBar, String> {
    render_bar_image_with_timer(
        bar_draw,
        sheet_renderer,
        device,
        queue,
        fonts,
        params,
        None,
        0,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_bar_image_with_timer(
    bar_draw: &mut MediaDraw,
    sheet_renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    params: BarRenderParams<'_>,
    timer_snapshot: Option<&TimerSnapshot>,
    timer_now_unix_ms: i64,
) -> Result<RenderedBar, String> {
    let pad_dip = if params.cover_hover_zoom_t > 0.001 {
        24.0_f32
    } else {
        0.0
    };
    let pad_px = (pad_dip * SCALE).round() as i32;
    let [w_px, h_px] = dip_size_px(params.width_dip, params.height_dip);
    let target_w = w_px + (pad_px as u32) * 2;
    let target_h = h_px + (pad_px as u32) * 2;
    let slot = Rect {
        x: pad_px,
        y: pad_px,
        w: w_px as i32,
        h: h_px as i32,
    };
    let song_ref = params.song.map(Arc::as_ref);
    let ctrl_frame = ControlFrame::new_with_options(
        slot,
        false,
        EXPORT_DPI,
        song_ref,
        params.composition,
        params.options,
    )
    .ok_or_else(|| {
        format!(
            "failed to build ControlFrame ({}x{})",
            params.width_dip, params.height_dip
        )
    })?;

    let mut lyric_view = None;
    if params.prefs.media_bar.lyrics_lines > 0
        && let (Some(lyrics_rect), Some(doc)) = (ctrl_frame.lyrics, params.lyrics_doc)
    {
        let lyrics_dip = DipRect::new(
            lyrics_rect.x as f32 / SCALE,
            lyrics_rect.y as f32 / SCALE,
            lyrics_rect.w as f32 / SCALE,
            lyrics_rect.h as f32 / SCALE,
        );
        let mut lv = LyricView::new_taskbar(taskbar_lyric_tune_from_prefs(params.prefs));
        lv.set_policy(if params.prefs.media_bar.lyrics_word_by_word {
            MotionPolicy::Standard
        } else {
            MotionPolicy::Reduced
        });
        lv.set_document(Some(doc.clone()), "");
        let _ = lv.update(
            fonts,
            params.skin,
            lyrics_dip,
            params.playback_ms,
            true,
            0.016,
            FontFamily::Named(&params.skin.typography.sans_family),
        );
        lyric_view = Some(lv);
    }

    let visible = Visible::new(
        ctrl_frame,
        Composition::new(&[], params.song.is_some()),
        params.song.cloned(),
        params.cover.cloned(),
        1,
    );
    let marquee = MarqueeState::new();
    let state = MediaRenderState {
        skin: params.skin,
        metrics_skin: None,
        timer_skin: None,
        bg_luminance: None,
        prefs: params.prefs,
        lyric_view: lyric_view.as_ref(),
        quick_launch: params.quick_launch.map(|ql| QuickLaunchRender {
            visual: ql.visual,
            current_icon: ql.current_icon,
            outgoing_icon: ql.outgoing_icon,
        }),
        spectrum: params.spectrum,
        spectrum_peaks: params.peaks,
        spectrum_wave_phase: 2.6,
        spectrum_onset_flux: 0.65,
        metrics: params.metrics,
        metric_cycle_index: 0,
        timer_snapshot,
        timer_now_unix_ms,
        marquee: &marquee,
        measured_title_width_dip: None,
        progress: params.progress,
        phase: 0.62,
        hovered_cover: params.cover_hover_zoom_t > 0.001,
        hovered_zone: controls::HitZone::None,
        hover_zone_t: 0.0,
        media_presence_t: if params.song.is_some() { 1.0 } else { 0.0 },
        cover_hover_zoom_t: params.cover_hover_zoom_t,
        inline_blur_t: params.inline_blur_t,
        hovered_inline_button: None,
        pressed_inline_button: None,
        hovered_button: None,
        pressed_button: None,
        edit_mode: params.edit_mode,
        edit_visual: params.edit_visual,
    };

    let target = offscreen::try_target(device, [target_w, target_h])?;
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
    let image = sheet_renderer.image(device, queue, [target_w, target_h], &pixels)?;
    let layout = visible.frame;
    Ok(RenderedBar {
        image,
        layout,
        width_dip: params.width_dip,
        pad_dip,
    })
}

fn bar_rect_to_sheet_dip(origin_dip: [f32; 2], body: Rect, rect: Rect) -> DipRect {
    DipRect::new(
        origin_dip[0] + (rect.x - body.x) as f32 / SCALE,
        origin_dip[1] + (rect.y - body.y) as f32 / SCALE,
        rect.w as f32 / SCALE,
        rect.h as f32 / SCALE,
    )
}

#[allow(clippy::too_many_arguments)]
fn place_bar_with_report<'a>(
    frame: &mut Frame<'a>,
    report: &mut DebugReport,
    bar_id: &str,
    parent_strip: Option<&str>,
    bar_x: f32,
    bar_y: f32,
    bar: &'a RenderedBar,
    showing_lyrics: bool,
) {
    let body = bar.layout.body;
    let body_w_dip = (body.w as f32 / SCALE).max(1.0);
    let body_h_dip = (body.h as f32 / SCALE).max(1.0);
    let pad = bar.pad_dip;
    frame.quad(
        DipRect::new(
            bar_x - pad,
            bar_y - pad,
            bar.width_dip + pad * 2.0,
            BAR_H_DIP + pad * 2.0,
        ),
        0.0,
        Paint::Image(&bar.image),
    );
    report.push_region(
        bar_id,
        parent_strip,
        "taskbar_bar",
        DipRect::new(bar_x, bar_y, body_w_dip, body_h_dip),
    );
    let origin = [bar_x, bar_y];
    if let Some(cover) = bar.layout.cover {
        report.push_region(
            format!("{bar_id}.cover"),
            Some(bar_id),
            "image",
            bar_rect_to_sheet_dip(origin, body, cover),
        );
    }
    if bar.layout.lyrics.is_some() && bar.layout.lyrics == bar.layout.text {
        if let Some(shared) = bar.layout.lyrics {
            report.push_region(
                format!(
                    "{bar_id}.{}",
                    if showing_lyrics { "lyrics" } else { "text" }
                ),
                Some(bar_id),
                if showing_lyrics { "lyrics" } else { "text" },
                bar_rect_to_sheet_dip(origin, body, shared),
            );
        }
    } else {
        if let Some(text) = bar.layout.text {
            report.push_region(
                format!("{bar_id}.text"),
                Some(bar_id),
                "text",
                bar_rect_to_sheet_dip(origin, body, text),
            );
        }
        if let Some(lyrics) = bar.layout.lyrics {
            report.push_region(
                format!("{bar_id}.lyrics"),
                Some(bar_id),
                "lyrics",
                bar_rect_to_sheet_dip(origin, body, lyrics),
            );
        }
    }
    if let Some(spectrum) = bar.layout.spectrum {
        report.push_region(
            format!("{bar_id}.spectrum"),
            Some(bar_id),
            "spectrum",
            bar_rect_to_sheet_dip(origin, body, spectrum),
        );
    }
    if let Some(metrics) = bar.layout.metrics {
        report.push_region(
            format!("{bar_id}.metrics"),
            Some(bar_id),
            "metrics",
            bar_rect_to_sheet_dip(origin, body, metrics),
        );
    }
    if let Some(bp) = bar.layout.bottom_progress {
        // 底部进度条为底边贴边叠加层，不占用主行布局高度。
        report.push_region_allow_overlap(
            format!("{bar_id}.bottom_progress"),
            Some(bar_id),
            "progress",
            bar_rect_to_sheet_dip(origin, body, bp),
        );
    }
    for (idx, btn) in bar.layout.buttons.iter().enumerate() {
        report.push_region(
            format!("{bar_id}.btn.{idx}.{}", icon_slug(btn.icon)),
            Some(bar_id),
            "control",
            bar_rect_to_sheet_dip(origin, body, btn.rect),
        );
    }
}

fn icon_slug(icon: controls::Icon) -> &'static str {
    use controls::Icon;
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

fn draw_glass_backing(
    frame: &mut Frame<'_>,
    rect: DipRect,
    radius: f32,
    skin: &Skin,
    backdrop_active: bool,
) {
    if !backdrop_active || skin.high_contrast {
        return;
    }
    let tint = with_alpha(skin.colors.popover, if skin.is_dark { 196 } else { 212 });
    frame.effect(
        Layer::new(rect),
        Frame::new(frame.dpi, frame.time),
        None,
        Effect::Glass {
            radius_dip: 18.0,
            corner_dip: radius,
            tint,
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_report_text<'a>(
    frame: &mut Frame<'a>,
    report: &mut DebugReport,
    fonts: &mut FontSystem,
    id: impl Into<String>,
    parent: Option<&str>,
    text: &'a str,
    bounds: DipRect,
    size_dip: f32,
    weight: u16,
    color: [u8; 4],
    skin: &'a Skin,
) {
    let family = FontFamily::Named(&skin.typography.sans_family);
    frame.text_spec(TextSpec {
        text,
        bounds,
        size_dip,
        line_height_dip: Some(bounds.h),
        color,
        weight,
        family,
        align: TextAlign::Left,
    });
    let measured = measure_text_width_dip(fonts, text, size_dip, weight, family);
    if measured <= bounds.w + 1.0 {
        report.push_text_region(
            id, parent, "text", bounds, text, size_dip, weight, family, bounds.w, fonts,
        );
    } else {
        // 仅记录不越界诊断区域，避免因系统字体度量差异误报标签截断。
        report.push_text_region_truncatable(
            id, parent, "text", bounds, text, size_dip, weight, family, bounds.w, fonts,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn save_sheet(
    directory: &Path,
    filename: &str,
    width_dip: f32,
    height_dip: f32,
    frame: &Frame<'_>,
    mut report: DebugReport,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<SheetOutput, String> {
    let [w_px, h_px] = dip_size_px(width_dip, height_dip);
    let target = offscreen::try_target(device, [w_px, h_px])?;
    let encoder = renderer.encode(device, queue, &target, frame, fonts)?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    image::save_buffer(
        directory.join(filename),
        &pixels,
        w_px,
        h_px,
        image::ColorType::Rgba8,
    )
    .map_err(|e| e.to_string())?;
    report.canvas_px = [w_px, h_px];
    let violations = report.validate_gate().err().unwrap_or_default();
    let report_name = report.write_alongside_png(directory, filename)?;
    Ok(SheetOutput {
        image: filename.to_owned(),
        report_name,
        violations,
    })
}
