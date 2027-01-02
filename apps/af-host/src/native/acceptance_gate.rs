//! `--acceptance-export --verify` 确定性、单因子防假开关与无障碍像素门禁。

use std::{sync::Arc, time::Duration};

use af_components::{Block, PresetId, Unit};
use af_contract::{
    media::{MediaAction, MediaSession, Playback, Timeline, Track},
    settings::{
        AccentSource, BackdropPreference, BlurredCoverStyle, CoverHoverMode, CoverProgressMode,
        DesktopCardPlacement, FrostTint, HoverControlsMode, LyricWordEffect, MetricKind,
        MetricsLayoutMode, MetricsVisualStyle, SpectrumStyle, SurfaceMode, TaskbarPlacementMode,
        TextAlignMode, TextLayoutMode,
    },
};
use af_lyrics::{Content as LyricsContent, Document as LyricsDocument, Format, Line, Word};
use af_motion::MotionPolicy;
use af_render::{Color, FontFamily, FontSystem, Frame, Rect as DipRect, Renderer, offscreen};
use af_skin::{
    BuiltinSkinId, IconId, IconPackId, Skin, SurfaceMaterial, contrast_ratio, parse_hex_rgba,
    resolve_icon_svg,
};
use af_widgets::{
    ButtonMotion, IconButton, LyricView, LyricWordEffectKind, MarqueeState, MetricItemKind,
    MetricSample, TaskbarLyricTune,
};

use crate::native::{
    controls::{Composition, Frame as ControlFrame, FrameOptions, HitZone},
    design_lab::{
        BrandCoverTheme, COVER_PX, FROZEN_EXPORT_PLAYBACK_MS, MockDataPreset,
        mock_brand_cover_rgba, mock_track,
    },
    desktop_card::{
        CONTROL_COUNT, CardContent, ControlVisuals, LYRICS_HEIGHT_DIP, LYRICS_WIDTH_DIP,
        SnappedEdges, compute_layout_at, desktop_lyric_style, draw_card_into,
        rasterize_control_icons, rasterize_placeholder_icon,
    },
    hover_bar::{
        HoverCapabilities, TaskbarEdge, build_hover_bar_scene, draw_cover_preview_card,
        hover_actions, preview_card_size_dip, rasterize_hover_icon_pairs,
        resolve_adaptive_hover_skin,
    },
    media::{DecodedCover, Song},
    overlays::edit_toolbar::{
        EditToolbarGroup, EditToolbarState, build_edit_toolbar_scene, draw_edit_toolbar_into,
    },
    preferences::Preferences,
    render::{EditEdge, EditVisualState, MediaDraw, MediaRenderState, map_text_align},
    timer_card::{
        ACTION_COUNT as TIMER_ACTION_COUNT, DEFAULT_HEIGHT_DIP as TIMER_DEFAULT_HEIGHT_DIP,
        DEFAULT_WIDTH_DIP as TIMER_DEFAULT_WIDTH_DIP, QUICK_COUNT as TIMER_QUICK_COUNT,
        TAB_COUNT as TIMER_TAB_COUNT, TimerCardContent, TimerCardModeTab, TimerControlVisuals,
        compute_timer_layout_at, draw_timer_card_into, format_timer_caption,
        rasterize_timer_control_icons,
    },
};
use crate::presentation::Rect;

const EXPORT_DPI: u32 = 144;
const EXPORT_SCALE: f32 = EXPORT_DPI as f32 / 96.0;
const BAR_HEIGHT_DIP: f32 = 44.0;
const BAR_WIDTH_MEDIA_DIP: f32 = 480.0;
const BAR_WIDTH_LYRICS_DIP: f32 = 480.0;
const BAR_WIDTH_SPECTRUM_DIP: f32 = 320.0;
const BAR_WIDTH_METRICS_DIP: f32 = 320.0;
const BAR_WIDTH_OVERLAY_DIP: f32 = 420.0;
const BAR_WIDTH_NO_MEDIA_DIP: f32 = 48.0;
const TOOLBAR_CANVAS_DIP: [f32; 2] = [520.0, 620.0];
const TOOLBAR_ORIGIN_DIP: [f32; 2] = [8.0, 8.0];
const CUSTOM_ACCENT_HEX: &str = "#E85D75";
const FROZEN_PROGRESS: f32 = 0.62;
const FROZEN_PHASE: f32 = 0.4;
const CHANNEL_TOL: u8 = 1;
const MIN_ICON_A11Y_CONTRAST: f64 = 3.0;
const MIN_HC_CONTRAST: f64 = 7.0;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub(in crate::native) struct GateSummary {
    pub deterministic_checks: usize,
    pub determinism_failures: Vec<String>,
    pub toggle_checks: usize,
    pub dead_toggles: Vec<String>,
    pub a11y_checks: usize,
    pub a11y_failures: Vec<String>,
}

impl GateSummary {
    pub(in crate::native) fn is_ok(&self) -> bool {
        self.determinism_failures.is_empty()
            && self.dead_toggles.is_empty()
            && self.a11y_failures.is_empty()
    }
}

struct RenderedImage {
    size_px: [u32; 2],
    pixels: Vec<u8>,
}

#[derive(Clone)]
struct BarSpec {
    width_dip: f32,
    pad_dip: f32,
    units: &'static [Unit],
    has_media: bool,
    title: &'static str,
    artist: &'static str,
    progress: Option<f32>,
    spectrum_bands: usize,
    hovered_cover: bool,
    cover_hover_zoom_t: f32,
    inline_blur_t: f32,
    edit_mode: bool,
    edit_visual: Option<EditVisualState>,
    timer_snapshot: Option<af_contract::timer::Snapshot>,
}

impl BarSpec {
    fn media() -> Self {
        Self {
            width_dip: BAR_WIDTH_MEDIA_DIP,
            pad_dip: 0.0,
            units: &[Unit::Cover, Unit::TrackText, Unit::Playback, Unit::Spectrum],
            has_media: true,
            title: "夜航星辰",
            artist: "林澈 · 午夜漫游 EP",
            progress: Some(FROZEN_PROGRESS),
            spectrum_bands: 18,
            hovered_cover: false,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            timer_snapshot: None,
        }
    }

    fn lyrics() -> Self {
        Self {
            width_dip: BAR_WIDTH_LYRICS_DIP,
            pad_dip: 0.0,
            units: &[Unit::Cover, Unit::Lyrics, Unit::Playback],
            has_media: true,
            title: "夜航星辰",
            artist: "林澈 · 午夜漫游 EP",
            progress: Some(FROZEN_PROGRESS),
            spectrum_bands: 0,
            hovered_cover: false,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            timer_snapshot: None,
        }
    }

    fn spectrum() -> Self {
        Self {
            width_dip: BAR_WIDTH_SPECTRUM_DIP,
            pad_dip: 0.0,
            units: &[Unit::Cover, Unit::Spectrum],
            has_media: true,
            title: "夜航星辰",
            artist: "林澈",
            progress: Some(FROZEN_PROGRESS),
            spectrum_bands: 18,
            hovered_cover: false,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            timer_snapshot: None,
        }
    }

    fn metrics() -> Self {
        Self {
            width_dip: BAR_WIDTH_METRICS_DIP,
            pad_dip: 0.0,
            units: &[Unit::Metrics],
            has_media: true,
            title: "夜航星辰",
            artist: "林澈",
            progress: Some(FROZEN_PROGRESS),
            spectrum_bands: 0,
            hovered_cover: false,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            timer_snapshot: None,
        }
    }

    fn timer(snapshot: af_contract::timer::Snapshot) -> Self {
        Self {
            width_dip: BAR_WIDTH_METRICS_DIP,
            pad_dip: 0.0,
            units: &[Unit::Cover, Unit::TrackText, Unit::Timer],
            has_media: true,
            title: "夜航星辰",
            artist: "林澈",
            progress: Some(FROZEN_PROGRESS),
            spectrum_bands: 0,
            hovered_cover: false,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            timer_snapshot: Some(snapshot),
        }
    }

    fn overlay() -> Self {
        Self {
            width_dip: BAR_WIDTH_OVERLAY_DIP,
            pad_dip: 0.0,
            units: &[Unit::Cover, Unit::TrackText, Unit::Playback],
            has_media: true,
            title: "夜航星辰",
            artist: "林澈 · 午夜漫游 EP",
            progress: Some(FROZEN_PROGRESS),
            spectrum_bands: 0,
            hovered_cover: false,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            timer_snapshot: None,
        }
    }

    fn no_media() -> Self {
        Self {
            width_dip: BAR_WIDTH_NO_MEDIA_DIP,
            pad_dip: 0.0,
            units: &[Unit::QuickLaunch],
            has_media: false,
            title: "",
            artist: "",
            progress: None,
            spectrum_bands: 0,
            hovered_cover: false,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            edit_mode: false,
            edit_visual: None,
            timer_snapshot: None,
        }
    }
}

#[derive(Clone, Copy)]
struct CardSpec {
    show_lyrics: bool,
    overlay_opacity: f32,
    backdrop_active: bool,
    snapped_edges: SnappedEdges,
    volume_active: bool,
    height_dip: Option<f32>,
    use_long_lyrics: bool,
    blank_lyrics: bool,
}

impl Default for CardSpec {
    fn default() -> Self {
        Self {
            show_lyrics: true,
            overlay_opacity: 0.0,
            backdrop_active: false,
            snapped_edges: SnappedEdges::default(),
            volume_active: false,
            height_dip: None,
            use_long_lyrics: false,
            blank_lyrics: false,
        }
    }
}

struct GateFixtures {
    dark_cover: DecodedCover,
    dark_cover_bytes: Arc<[u8]>,
    light_cover: DecodedCover,
    light_cover_bytes: Arc<[u8]>,
    traditional_lyrics: LyricsDocument,
    long_lyrics: LyricsDocument,
    metrics: Vec<MetricSample>,
    marquee: MarqueeState,
}

impl GateFixtures {
    fn new() -> Result<Self, String> {
        let dark_cover_bytes: Arc<[u8]> = Arc::from(mock_brand_cover_rgba(BrandCoverTheme::Dark));
        let light_cover_bytes: Arc<[u8]> = Arc::from(mock_brand_cover_rgba(BrandCoverTheme::Light));
        let dark_cover = DecodedCover::from_square(COVER_PX, Arc::clone(&dark_cover_bytes));
        let light_cover = DecodedCover::from_square(COVER_PX, Arc::clone(&light_cover_bytes));
        Ok(Self {
            dark_cover,
            dark_cover_bytes,
            light_cover,
            light_cover_bytes,
            traditional_lyrics: traditional_lyrics_fixture(),
            long_lyrics: long_lyrics_fixture(),
            metrics: metrics_fixture(),
            marquee: MarqueeState::new(),
        })
    }
}

struct GateCtx<'a> {
    renderer: &'a mut Renderer,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    fonts: &'a mut FontSystem,
    fixtures: &'a GateFixtures,
    summary: &'a mut GateSummary,
}

impl GateCtx<'_> {
    fn check_determinism(&mut self, name: &str, a: &RenderedImage, b: &RenderedImage) {
        self.summary.deterministic_checks += 1;
        if a.size_px != b.size_px {
            self.summary.determinism_failures.push(format!(
                "determinism:{name}:size_mismatch:{:?}!={:?}",
                a.size_px, b.size_px
            ));
            return;
        }
        let diff = pixel_diff_count(&a.pixels, &b.pixels, a.size_px, None, 0);
        if diff != 0 {
            self.summary
                .determinism_failures
                .push(format!("determinism:{name}:diff={diff}"));
        }
    }

    fn check_toggle(&mut self, name: &str, a: &RenderedImage, b: &RenderedImage, min_px: usize) {
        self.summary.toggle_checks += 1;
        if a.size_px != b.size_px {
            self.summary.dead_toggles.push(format!(
                "dead_toggle:{name}:size_mismatch:{:?}!={:?}",
                a.size_px, b.size_px
            ));
            return;
        }
        let diff = pixel_diff_count(&a.pixels, &b.pixels, a.size_px, None, CHANNEL_TOL);
        if diff < min_px {
            self.summary
                .dead_toggles
                .push(format!("dead_toggle:{name}:diff={diff}<{min_px}"));
        }
    }

    fn render_bar(&mut self, prefs: &Preferences, spec: &BarSpec) -> Result<RenderedImage, String> {
        let cover_opt = spec.has_media.then(|| {
            if prefs.resolve_skin(None).is_dark {
                &self.fixtures.dark_cover
            } else {
                &self.fixtures.light_cover
            }
        });
        let skin = prefs.resolve_skin(cover_opt.map(|c| c.pixels.as_ref()));
        let pad_px = (spec.pad_dip.max(0.0) * EXPORT_SCALE).round() as i32;
        let w_px = (spec.width_dip * EXPORT_SCALE).round().max(1.0) as u32;
        let h_px = (BAR_HEIGHT_DIP * EXPORT_SCALE).round().max(1.0) as u32;
        let target_w = w_px + (pad_px as u32) * 2;
        let target_h = h_px + (pad_px as u32) * 2;
        let slot = Rect {
            x: pad_px,
            y: pad_px,
            w: w_px as i32,
            h: h_px as i32,
        };
        let song = spec
            .has_media
            .then(|| build_song(spec.title, spec.artist, true));
        let blocks: Vec<Block> = spec
            .units
            .iter()
            .copied()
            .map(|unit| Block {
                unit,
                visible: true,
                steps: 1,
            })
            .collect();
        let composition = Composition::new(&blocks, spec.has_media);
        let active_metrics: Vec<MetricSample> = prefs
            .metrics
            .enabled_metrics
            .iter()
            .filter_map(|&kind| {
                let item_kind = map_metric_kind(kind);
                self.fixtures
                    .metrics
                    .iter()
                    .find(|m| m.kind == item_kind)
                    .cloned()
            })
            .collect();
        let options = FrameOptions::from_prefs(
            prefs,
            &skin,
            spec.has_media,
            spec.edit_mode,
            None,
            active_metrics.len(),
        );
        let frame = ControlFrame::new_with_options(
            slot,
            false,
            EXPORT_DPI,
            song.as_deref(),
            &composition,
            options,
        )
        .ok_or_else(|| format!("taskbar layout failed for {}x{}", w_px, h_px))?;
        let lyrics_rect = frame.lyrics;
        let visible =
            crate::native::controls::Visible::new(frame, composition, song, cover_opt.cloned(), 1);

        let lyric_view = if let Some(lr) = lyrics_rect
            && prefs.media_bar.lyrics_lines > 0
        {
            let mb = &prefs.media_bar;
            let tune = TaskbarLyricTune {
                max_visible_lines: mb.lyrics_lines,
                show_translation: mb.lyrics_translation,
                show_romanization: mb.lyrics_romanization,
                word_by_word: mb.lyrics_word_by_word,
                simplified: mb.lyrics_simplified,
                align: map_text_align(mb.text_align),
                weight: prefs.appearance.font_weight,
                word_effect: map_lyric_word_effect(mb.lyrics_word_effect),
                effect: Some(crate::native::host::map_lyric_effect_config(mb)),
                glow_radius_dip: f32::from(mb.lyrics_glow_radius_px),
                glow_strength: f32::from(mb.lyrics_glow_strength) / 100.0,
                inactive_blur_dip: f32::from(mb.lyrics_inactive_blur_tenths_px) / 10.0,
                auto_color: mb.lyrics_auto_color,
                custom_highlight: parse_optional_hex_color(
                    mb.lyrics_custom_highlight_hex.as_deref(),
                ),
                custom_base: parse_optional_hex_color(mb.lyrics_custom_base_hex.as_deref()),
                ..TaskbarLyricTune::default()
            };
            let mut view = LyricView::new_taskbar(tune);
            view.set_policy(if skin.high_contrast {
                MotionPolicy::Reduced
            } else {
                MotionPolicy::Standard
            });
            view.set_document(Some(self.fixtures.traditional_lyrics.clone()), "");
            let rect_dip = af_render::Rect::new(
                lr.x as f32 / EXPORT_SCALE,
                lr.y as f32 / EXPORT_SCALE,
                lr.w as f32 / EXPORT_SCALE,
                lr.h as f32 / EXPORT_SCALE,
            );
            view.update(
                self.fonts,
                &skin,
                rect_dip,
                FROZEN_EXPORT_PLAYBACK_MS,
                true,
                0.0,
                FontFamily::Named(&skin.typography.sans_family),
            );
            Some(view)
        } else {
            None
        };

        let spectrum = (spec.spectrum_bands > 0)
            .then(|| deterministic_spectrum(spec.spectrum_bands, FROZEN_PHASE));
        let peaks = spectrum.as_ref().map(|bands| {
            bands
                .iter()
                .map(|v| (v + 0.14).min(1.0))
                .collect::<Vec<_>>()
        });
        let state = MediaRenderState {
            skin: &skin,
            metrics_skin: None,
            timer_skin: None,
            bg_luminance: None,
            prefs,
            lyric_view: lyric_view.as_ref(),
            quick_launch: None,
            spectrum: spectrum.as_deref(),
            spectrum_peaks: peaks.as_deref(),
            spectrum_wave_phase: FROZEN_PHASE,
            spectrum_onset_flux: 0.35,
            metrics: &active_metrics,
            metric_cycle_index: 0,
            timer_snapshot: spec.timer_snapshot.as_ref(),
            timer_now_unix_ms: 0,
            marquee: &self.fixtures.marquee,
            measured_title_width_dip: None,
            progress: spec.progress,
            phase: FROZEN_PHASE,
            hovered_cover: spec.hovered_cover,
            hovered_zone: HitZone::None,
            hover_zone_t: 0.0,
            media_presence_t: if spec.has_media { 1.0 } else { 0.0 },
            cover_hover_zoom_t: spec.cover_hover_zoom_t,
            inline_blur_t: spec.inline_blur_t,
            hovered_inline_button: None,
            pressed_inline_button: None,
            hovered_button: None,
            pressed_button: None,
            edit_mode: spec.edit_mode,
            edit_visual: spec.edit_visual.as_ref(),
        };

        let target = offscreen::try_target(self.device, [target_w, target_h])?;
        let mut draw = MediaDraw::new();
        let encoder = draw.encode_offscreen(
            self.renderer,
            self.device,
            self.queue,
            &target,
            &visible,
            &state,
            self.fonts,
        )?;
        let mut pixels = offscreen::read(self.device, self.queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);
        Ok(RenderedImage {
            size_px: [target_w, target_h],
            pixels,
        })
    }

    fn render_timer_card(
        &mut self,
        prefs: &Preferences,
        snapshot: &af_contract::timer::Snapshot,
        pinned: bool,
    ) -> Result<RenderedImage, String> {
        let skin = prefs.resolve_independent_surface_skin(None);
        let w_px = (TIMER_DEFAULT_WIDTH_DIP * EXPORT_SCALE).round() as u32;
        let h_px = (TIMER_DEFAULT_HEIGHT_DIP * EXPORT_SCALE).round() as u32;
        let layout = compute_timer_layout_at(
            [0.0, 0.0],
            [TIMER_DEFAULT_WIDTH_DIP, TIMER_DEFAULT_HEIGHT_DIP],
            &skin,
        );
        let display = af_widgets::resolve_timer_display(snapshot, 0);
        let caption = format_timer_caption(&display);
        let (quick_images, action_images) = rasterize_timer_control_icons(
            self.renderer,
            self.device,
            self.queue,
            EXPORT_DPI,
            &layout,
            &skin,
            display.is_running,
            display.is_pomodoro,
            pinned,
        );
        let visuals = TimerControlVisuals {
            tab_motions: [ButtonMotion::new(MotionPolicy::Reduced); TIMER_TAB_COUNT],
            quick_motions: [ButtonMotion::new(MotionPolicy::Reduced); TIMER_QUICK_COUNT],
            action_motions: [ButtonMotion::new(MotionPolicy::Reduced); TIMER_ACTION_COUNT],
            action_disabled: [false, false, !display.is_pomodoro, false],
            quick_active: [pinned, false],
            quick_images,
            action_images,
        };
        let content = TimerCardContent {
            display: &display,
            active_tab: TimerCardModeTab::from_mode(snapshot.mode),
            pinned,
            snapped: SnappedEdges::default(),
        };
        let target = offscreen::try_target(self.device, [w_px, h_px])?;
        let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
        draw_timer_card_into(
            &mut frame,
            &layout,
            &skin,
            &content,
            caption.as_ref(),
            &visuals,
            !skin.high_contrast && skin.surface_card.is_glass(),
            f32::from(prefs.appearance.card_overlay_opacity) / 100.0,
        );
        let encoder = self
            .renderer
            .encode(self.device, self.queue, &target, &frame, self.fonts)?;
        let mut pixels = offscreen::read(self.device, self.queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);
        Ok(RenderedImage {
            size_px: [w_px, h_px],
            pixels,
        })
    }

    fn render_card(
        &mut self,
        prefs: &Preferences,
        spec: CardSpec,
    ) -> Result<RenderedImage, String> {
        let cover_bytes = if prefs
            .resolve_desktop_card_skin("media_card", "primary", None)
            .is_dark
        {
            &self.fixtures.dark_cover_bytes
        } else {
            &self.fixtures.light_cover_bytes
        };
        let skin =
            prefs.resolve_desktop_card_skin("media_card", "primary", Some(cover_bytes.as_ref()));
        let card_h_dip = spec.height_dip.unwrap_or(LYRICS_HEIGHT_DIP);
        let w_px = (LYRICS_WIDTH_DIP * EXPORT_SCALE).round() as u32;
        let h_px = (card_h_dip * EXPORT_SCALE).round() as u32;
        let layout = compute_layout_at(
            [0.0, 0.0],
            [LYRICS_WIDTH_DIP, card_h_dip],
            spec.show_lyrics,
            &skin,
        );
        let cover_image =
            self.renderer
                .image(self.device, self.queue, [COVER_PX, COVER_PX], cover_bytes)?;
        let mut lyrics = LyricView::new(desktop_lyric_style(&skin, &prefs.media_bar));
        lyrics.set_policy(if skin.high_contrast {
            MotionPolicy::Reduced
        } else {
            MotionPolicy::Standard
        });
        if spec.show_lyrics {
            let doc_opt = (!spec.blank_lyrics).then(|| {
                if spec.use_long_lyrics {
                    self.fixtures.long_lyrics.clone()
                } else {
                    self.fixtures.traditional_lyrics.clone()
                }
            });
            lyrics.set_document(doc_opt, "");
            if let Some(lyrics_rect) = layout.lyrics_rect {
                lyrics.update(
                    self.fonts,
                    &skin,
                    lyrics_rect,
                    FROZEN_EXPORT_PLAYBACK_MS,
                    true,
                    0.0,
                    FontFamily::Named(&skin.typography.sans_family),
                );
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
            active: [false, false, false, spec.volume_active],
            motions: [ButtonMotion::new(MotionPolicy::Reduced); CONTROL_COUNT],
        };
        let icon_images = rasterize_control_icons(
            self.renderer,
            self.device,
            self.queue,
            EXPORT_DPI,
            layout.icon_size_dip,
            &skin,
            &controls,
        );
        let placeholder_icon = rasterize_placeholder_icon(
            self.renderer,
            self.device,
            self.queue,
            EXPORT_DPI,
            layout.cover_rect,
            &skin,
        );
        let track = mock_track(MockDataPreset::Standard);
        let backdrop_active =
            spec.backdrop_active && skin.surface_card.is_glass() && !skin.high_contrast;
        let params = CardContent {
            title: track.title,
            artist: track.artist,
            caption: None,
            overlay_opacity: spec.overlay_opacity,
            show_lyrics: spec.show_lyrics,
            backdrop_active,
            snapped_edges: spec.snapped_edges,
            hovered_lyric_rect: None,
            controls: &controls,
        };
        let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
        draw_card_into(
            &mut frame,
            &layout,
            &skin,
            &params,
            Some(&cover_image),
            &icon_images,
            &lyrics,
            placeholder_icon.as_ref(),
        );
        let target = offscreen::try_target(self.device, [w_px, h_px])?;
        let encoder = self
            .renderer
            .encode(self.device, self.queue, &target, &frame, self.fonts)?;
        let mut pixels = offscreen::read(self.device, self.queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);
        Ok(RenderedImage {
            size_px: [w_px, h_px],
            pixels,
        })
    }

    fn render_toolbar(
        &mut self,
        skin: &Skin,
        state: &EditToolbarState,
    ) -> Result<RenderedImage, String> {
        self.render_toolbar_with_backdrop(skin, state, false, 0.0)
    }

    fn render_toolbar_with_backdrop(
        &mut self,
        skin: &Skin,
        state: &EditToolbarState,
        backdrop_active: bool,
        overlay_opacity: f32,
    ) -> Result<RenderedImage, String> {
        let w_px = (TOOLBAR_CANVAS_DIP[0] * EXPORT_SCALE).round() as u32;
        let h_px = (TOOLBAR_CANVAS_DIP[1] * EXPORT_SCALE).round() as u32;
        let (bounds, scene) =
            build_edit_toolbar_scene(TOOLBAR_ORIGIN_DIP, state, None, None, skin, self.fonts);
        if bounds.w > 640.0 + 0.5
            || bounds.x + bounds.w > TOOLBAR_CANVAS_DIP[0]
            || bounds.y + bounds.h > TOOLBAR_CANVAS_DIP[1]
        {
            return Err(format!(
                "edit_toolbar_bounds_overflow:w={:.1},h={:.1}",
                bounds.w, bounds.h
            ));
        }
        let entries = scene.hit_map().entries();
        for (i, (id_a, a)) in entries.iter().enumerate() {
            for (id_b, b) in &entries[i + 1..] {
                let ox = a.x < b.x + b.w && a.x + a.w > b.x;
                let oy = a.y < b.y + b.h && a.y + a.h > b.y;
                if ox && oy {
                    return Err(format!("edit_toolbar_hit_overlap:{id_a:?}_vs_{id_b:?}"));
                }
            }
        }
        let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
        draw_edit_toolbar_into(
            &mut frame,
            bounds,
            &scene,
            skin,
            backdrop_active,
            overlay_opacity,
        );
        let target = offscreen::try_target(self.device, [w_px, h_px])?;
        let encoder = self
            .renderer
            .encode(self.device, self.queue, &target, &frame, self.fonts)?;
        let mut pixels = offscreen::read(self.device, self.queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);
        Ok(RenderedImage {
            size_px: [w_px, h_px],
            pixels,
        })
    }

    fn render_hover_bar(
        &mut self,
        skin: &Skin,
        caps: HoverCapabilities,
    ) -> Result<RenderedImage, String> {
        let actions = hover_actions(caps.show_queue);
        let icons = rasterize_hover_icon_pairs(
            self.renderer,
            self.device,
            self.queue,
            EXPORT_DPI,
            &actions,
            caps,
            skin,
        );
        let scene = build_hover_bar_scene(
            [0.0, 0.0],
            TaskbarEdge::Bottom,
            &actions,
            caps,
            None,
            None,
            &icons,
            skin,
            self.fonts,
        );
        let [w_dip, h_dip] = scene.size();
        let w_px = (w_dip * EXPORT_SCALE).round().max(1.0) as u32;
        let h_px = (h_dip * EXPORT_SCALE).round().max(1.0) as u32;
        let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
        scene.paint(&mut frame, skin);
        let target = offscreen::try_target(self.device, [w_px, h_px])?;
        let encoder = self
            .renderer
            .encode(self.device, self.queue, &target, &frame, self.fonts)?;
        let mut pixels = offscreen::read(self.device, self.queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);
        Ok(RenderedImage {
            size_px: [w_px, h_px],
            pixels,
        })
    }

    fn render_cover_preview(
        &mut self,
        skin: &Skin,
        with_cover: bool,
        pad_dip: f32,
    ) -> Result<(RenderedImage, [f32; 2]), String> {
        const TITLE: &str = "夜航星辰";
        const ARTIST: &str = "林澈 · 午夜漫游";
        const ALBUM: &str = "专辑：午夜漫游 EP";
        let (w_dip, h_dip) = preview_card_size_dip(
            with_cover.then_some([COVER_PX, COVER_PX]),
            TITLE,
            ARTIST,
            ALBUM,
            skin,
        );
        let safe_pad = pad_dip.max(0.0);
        let target_w = ((w_dip + safe_pad * 2.0) * EXPORT_SCALE).round().max(1.0) as u32;
        let target_h = ((h_dip + safe_pad * 2.0) * EXPORT_SCALE).round().max(1.0) as u32;
        let cover_bytes = if skin.is_dark {
            &self.fixtures.dark_cover_bytes
        } else {
            &self.fixtures.light_cover_bytes
        };
        let cover_image = with_cover
            .then(|| {
                self.renderer
                    .image(self.device, self.queue, [COVER_PX, COVER_PX], cover_bytes)
            })
            .transpose()?;
        let placeholder = (!with_cover)
            .then(|| {
                let icon_px = (72.0 * EXPORT_SCALE).round() as u32;
                let svg = resolve_icon_svg(skin.icon_pack, IconId::MusicNote, None);
                self.renderer
                    .svg_tinted(
                        self.device,
                        self.queue,
                        [icon_px, icon_px],
                        svg.as_bytes(),
                        skin.colors.muted_foreground,
                    )
                    .ok()
            })
            .flatten();
        let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
        draw_cover_preview_card(
            &mut frame,
            DipRect::new(safe_pad, safe_pad, w_dip, h_dip),
            cover_image.as_ref().map(|img| (img, [COVER_PX, COVER_PX])),
            placeholder.as_ref(),
            TITLE,
            ARTIST,
            ALBUM,
            0.0,
            skin,
            false,
        );
        let target = offscreen::try_target(self.device, [target_w, target_h])?;
        let encoder = self
            .renderer
            .encode(self.device, self.queue, &target, &frame, self.fonts)?;
        let mut pixels = offscreen::read(self.device, self.queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);
        Ok((
            RenderedImage {
                size_px: [target_w, target_h],
                pixels,
            },
            [w_dip, h_dip],
        ))
    }

    fn render_icon_only(
        &mut self,
        skin: &Skin,
        icon: IconId,
        icon_px: u32,
        color: [u8; 4],
    ) -> Result<RenderedImage, String> {
        let svg = resolve_icon_svg(skin.icon_pack, icon, None);
        let img = self.renderer.svg_tinted(
            self.device,
            self.queue,
            [icon_px, icon_px],
            svg.as_bytes(),
            color,
        )?;
        let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
        let side_dip = icon_px as f32 / EXPORT_SCALE;
        frame.quad(
            af_render::Rect::new(0.0, 0.0, side_dip, side_dip),
            0.0,
            af_render::Paint::Image(&img),
        );
        let target = offscreen::try_target(self.device, [icon_px, icon_px])?;
        let encoder = self
            .renderer
            .encode(self.device, self.queue, &target, &frame, self.fonts)?;
        let mut pixels = offscreen::read(self.device, self.queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);
        Ok(RenderedImage {
            size_px: [icon_px, icon_px],
            pixels,
        })
    }
}

/// 在固定 DPI、固定数据与冻结时间下执行确定性、单因子防假开关与无障碍像素门禁。
pub(in crate::native) fn run_pixel_gate(
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<GateSummary, String> {
    let fixtures = GateFixtures::new()?;
    let mut summary = GateSummary::default();
    let mut ctx = GateCtx {
        renderer,
        device,
        queue,
        fonts,
        fixtures: &fixtures,
        summary: &mut summary,
    };

    run_determinism_checks(&mut ctx)?;
    run_taskbar_appearance_toggles(&mut ctx)?;
    run_taskbar_widget_toggles(&mut ctx)?;
    run_spectrum_toggles(&mut ctx)?;
    run_metrics_toggles(&mut ctx)?;
    run_overlay_and_edit_toggles(&mut ctx)?;
    run_desktop_card_toggles(&mut ctx)?;
    run_edit_toolbar_toggles(&mut ctx)?;
    run_timer_and_accent_gates(&mut ctx)?;
    run_a11y_checks(&mut ctx)?;

    Ok(summary)
}

fn dark_prefs() -> Preferences {
    let mut prefs = Preferences::default();
    prefs.appearance.theme = BuiltinSkinId::DarkFrosted.as_str().into();
    prefs
}

fn dark_prefs_with(configure: impl FnOnce(&mut Preferences)) -> Preferences {
    let mut prefs = dark_prefs();
    configure(&mut prefs);
    prefs
}

fn light_prefs_with(configure: impl FnOnce(&mut Preferences)) -> Preferences {
    let mut prefs = Preferences::default();
    prefs.appearance.theme = BuiltinSkinId::LightMinimal.as_str().into();
    prefs.system_light = true;
    configure(&mut prefs);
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

fn run_determinism_checks(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    let default_prefs = Preferences::default();
    let bar_spec = BarSpec::media();
    let bar_a = ctx.render_bar(&default_prefs, &bar_spec)?;
    let bar_b = ctx.render_bar(&default_prefs, &bar_spec)?;
    ctx.check_determinism("taskbar_default_determinism", &bar_a, &bar_b);

    let card_prefs = dark_prefs();
    let card_spec = CardSpec::default();
    let card_a = ctx.render_card(&card_prefs, card_spec)?;
    let card_b = ctx.render_card(&card_prefs, card_spec)?;
    ctx.check_determinism("desktop_card_determinism", &card_a, &card_b);

    let skin = card_prefs.resolve_skin(None);
    let layout = PresetId::MediaBar.materialize();
    let toolbar_state = EditToolbarState::from_layout_and_prefs(
        &layout,
        TaskbarPlacementMode::Auto,
        false,
        SurfaceMode::Transparent,
        HoverControlsMode::External,
        None,
    );
    let tb_a = ctx.render_toolbar(&skin, &toolbar_state)?;
    let tb_b = ctx.render_toolbar(&skin, &toolbar_state)?;
    ctx.check_determinism("edit_toolbar_determinism", &tb_a, &tb_b);
    Ok(())
}

fn run_taskbar_appearance_toggles(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    let spec = BarSpec::media();
    let transparent_base = dark_prefs();
    let base_img = ctx.render_bar(&transparent_base, &spec)?;

    let bg_on = dark_prefs_with(|p| p.appearance.taskbar_background = true);
    let bg_img = ctx.render_bar(&bg_on, &spec)?;
    ctx.check_toggle("taskbar_background", &base_img, &bg_img, 256);

    let frosted = dark_prefs_with(|p| p.appearance.surface_mode = SurfaceMode::Frosted);
    let frosted_img = ctx.render_bar(&frosted, &spec)?;
    ctx.check_toggle("surface_mode_frosted", &base_img, &frosted_img, 256);

    let border_on = dark_prefs_with(|p| p.appearance.taskbar_border = true);
    let border_img = ctx.render_bar(&border_on, &spec)?;
    ctx.check_toggle("taskbar_border", &base_img, &border_img, 64);

    let frost_low = dark_prefs_with(|p| {
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.frost_strength = 20;
    });
    let frost_high = dark_prefs_with(|p| {
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.frost_strength = 95;
    });
    let frost_low_img = ctx.render_bar(&frost_low, &spec)?;
    let frost_high_img = ctx.render_bar(&frost_high, &spec)?;
    ctx.check_toggle("frost_strength", &frost_low_img, &frost_high_img, 256);

    let tint_neutral = dark_prefs_with(|p| {
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.frost_strength = 90;
        p.appearance.frost_tint = FrostTint::Neutral;
    });
    let tint_warm = dark_prefs_with(|p| {
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.frost_strength = 90;
        p.appearance.frost_tint = FrostTint::Warm;
    });
    let tint_neutral_img = ctx.render_bar(&tint_neutral, &spec)?;
    let tint_warm_img = ctx.render_bar(&tint_warm, &spec)?;
    ctx.check_toggle("frost_tint_warm", &tint_neutral_img, &tint_warm_img, 256);

    let blur_off = dark_prefs_with(|p| {
        p.appearance.set_surface_mode(SurfaceMode::Frosted);
        p.appearance.frost_strength = 60;
    });
    let blur_on = dark_prefs_with(|p| {
        p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
        p.appearance.frost_strength = 60;
    });
    let blur_off_img = ctx.render_bar(&blur_off, &spec)?;
    let blur_on_img = ctx.render_bar(&blur_on, &spec)?;
    ctx.check_toggle(
        "surface_mode_cover_backdrop",
        &blur_off_img,
        &blur_on_img,
        256,
    );

    let blur_crisp_dark = dark_prefs_with(|p| {
        p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
        p.appearance.frost_strength = 60;
        p.appearance.blurred_cover_style = BlurredCoverStyle::CrispEdge;
    });
    let blur_crisp_dark_img = ctx.render_bar(&blur_crisp_dark, &spec)?;
    ctx.check_toggle(
        "blurred_cover_style_crisp_edge_dark",
        &blur_on_img,
        &blur_crisp_dark_img,
        256,
    );

    let blur_mesh_light = light_prefs_with(|p| {
        p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
        p.appearance.frost_strength = 60;
        p.appearance.blurred_cover_style = BlurredCoverStyle::AmbientMesh;
    });
    let blur_crisp_light = light_prefs_with(|p| {
        p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
        p.appearance.frost_strength = 60;
        p.appearance.blurred_cover_style = BlurredCoverStyle::CrispEdge;
    });
    let blur_mesh_light_img = ctx.render_bar(&blur_mesh_light, &spec)?;
    let blur_crisp_light_img = ctx.render_bar(&blur_crisp_light, &spec)?;
    ctx.check_toggle(
        "blurred_cover_style_crisp_edge_light",
        &blur_mesh_light_img,
        &blur_crisp_light_img,
        256,
    );

    let accent_base = dark_prefs_with(|p| {
        p.media_bar.bottom_progress_bar = true;
        p.media_bar.cover_progress = CoverProgressMode::Line;
        p.appearance.accent_source = AccentSource::System;
    });
    let accent_custom = dark_prefs_with(|p| {
        p.media_bar.bottom_progress_bar = true;
        p.media_bar.cover_progress = CoverProgressMode::Line;
        p.appearance.accent_source = AccentSource::Custom;
        p.appearance.custom_accent_hex = Some(CUSTOM_ACCENT_HEX.into());
    });
    let accent_from_cover = dark_prefs_with(|p| {
        p.media_bar.bottom_progress_bar = true;
        p.media_bar.cover_progress = CoverProgressMode::Line;
        p.appearance.accent_source = AccentSource::FromCover;
    });
    let accent_base_img = ctx.render_bar(&accent_base, &spec)?;
    let accent_custom_img = ctx.render_bar(&accent_custom, &spec)?;
    let accent_from_cover_img = ctx.render_bar(&accent_from_cover, &spec)?;
    ctx.check_toggle(
        "accent_source_custom",
        &accent_base_img,
        &accent_custom_img,
        64,
    );
    ctx.check_toggle(
        "accent_from_cover",
        &accent_base_img,
        &accent_from_cover_img,
        64,
    );

    let no_media_spec = BarSpec::no_media();
    let no_media_bg_off = dark_prefs_with(|p| {
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.frost_strength = 75;
        p.appearance.no_media_background = false;
    });
    let no_media_bg_on = dark_prefs_with(|p| {
        p.appearance.surface_mode = SurfaceMode::Frosted;
        p.appearance.frost_strength = 75;
        p.appearance.no_media_background = true;
    });
    let no_media_bg_off_img = ctx.render_bar(&no_media_bg_off, &no_media_spec)?;
    let no_media_bg_on_img = ctx.render_bar(&no_media_bg_on, &no_media_spec)?;
    ctx.check_toggle(
        "no_media_background",
        &no_media_bg_off_img,
        &no_media_bg_on_img,
        256,
    );

    let pack_fluent =
        dark_prefs_with(|p| p.appearance.icon_pack = IconPackId::FluentRegular.as_str().into());
    let pack_filled =
        dark_prefs_with(|p| p.appearance.icon_pack = IconPackId::FluentFilled.as_str().into());
    let pack_lucide =
        dark_prefs_with(|p| p.appearance.icon_pack = IconPackId::Lucide.as_str().into());
    let fluent_img = ctx.render_bar(&pack_fluent, &no_media_spec)?;
    let filled_img = ctx.render_bar(&pack_filled, &no_media_spec)?;
    let lucide_img = ctx.render_bar(&pack_lucide, &no_media_spec)?;
    ctx.check_toggle("icon_pack_music_note_lucide", &fluent_img, &lucide_img, 24);
    ctx.check_toggle("icon_pack_fluent_filled", &fluent_img, &filled_img, 24);

    let weight_light = dark_prefs_with(|p| p.appearance.font_weight = 300);
    let weight_bold = dark_prefs_with(|p| p.appearance.font_weight = 700);
    let weight_light_img = ctx.render_bar(&weight_light, &spec)?;
    let weight_bold_img = ctx.render_bar(&weight_bold, &spec)?;
    ctx.check_toggle("font_weight", &weight_light_img, &weight_bold_img, 32);

    let scale_small = dark_prefs_with(|p| p.appearance.text_scale_percent = 85);
    let scale_large = dark_prefs_with(|p| p.appearance.text_scale_percent = 130);
    let scale_small_img = ctx.render_bar(&scale_small, &spec)?;
    let scale_large_img = ctx.render_bar(&scale_large, &spec)?;
    ctx.check_toggle("text_scale_percent", &scale_small_img, &scale_large_img, 64);

    Ok(())
}

fn run_taskbar_widget_toggles(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    let media_spec = BarSpec::media();
    let base = dark_prefs();
    let base_img = ctx.render_bar(&base, &media_spec)?;

    let cover_line = dark_prefs_with(|p| p.media_bar.cover_progress = CoverProgressMode::Line);
    let cover_line_img = ctx.render_bar(&cover_line, &media_spec)?;
    ctx.check_toggle("cover_progress_line", &base_img, &cover_line_img, 24);

    let cover_fill = dark_prefs_with(|p| p.media_bar.cover_progress = CoverProgressMode::Fill);
    let cover_fill_img = ctx.render_bar(&cover_fill, &media_spec)?;
    ctx.check_toggle("cover_progress_fill", &base_img, &cover_fill_img, 64);

    let cover_compact = dark_prefs_with(|p| p.media_bar.cover_compact = true);
    let cover_compact_img = ctx.render_bar(&cover_compact, &media_spec)?;
    ctx.check_toggle("cover_compact", &base_img, &cover_compact_img, 64);

    let mut cover_hover_spec = BarSpec::media();
    cover_hover_spec.hovered_cover = true;
    cover_hover_spec.cover_hover_zoom_t = 1.0;
    let cover_hover_none = dark_prefs_with(|p| p.media_bar.cover_hover = CoverHoverMode::None);
    let cover_hover_zoom = dark_prefs_with(|p| p.media_bar.cover_hover = CoverHoverMode::Zoom);
    let cover_hover_none_img = ctx.render_bar(&cover_hover_none, &cover_hover_spec)?;
    let cover_hover_zoom_img = ctx.render_bar(&cover_hover_zoom, &cover_hover_spec)?;
    ctx.check_toggle(
        "cover_hover",
        &cover_hover_none_img,
        &cover_hover_zoom_img,
        64,
    );

    // 封面悬停 Zoom 原地整框弹出：在含顶部留白的离屏帧中验证整框放大且突破原槽上边界。
    const ZOOM_PAD_DIP: f32 = 24.0;
    let mut zoom_pop_off = BarSpec::media();
    zoom_pop_off.pad_dip = ZOOM_PAD_DIP;
    zoom_pop_off.hovered_cover = true;
    zoom_pop_off.cover_hover_zoom_t = 0.0;
    let mut zoom_pop_on = zoom_pop_off.clone();
    zoom_pop_on.cover_hover_zoom_t = 1.0;
    let zoom_pop_off_img = ctx.render_bar(&cover_hover_zoom, &zoom_pop_off)?;
    let zoom_pop_on_img = ctx.render_bar(&cover_hover_zoom, &zoom_pop_on)?;
    let zoom_pad_px = (ZOOM_PAD_DIP * EXPORT_SCALE).round() as u32;
    let zoom_overall_diff = pixel_diff_count(
        &zoom_pop_off_img.pixels,
        &zoom_pop_on_img.pixels,
        zoom_pop_off_img.size_px,
        None,
        CHANNEL_TOL,
    );
    let zoom_top_overflow_diff = pixel_diff_count(
        &zoom_pop_off_img.pixels,
        &zoom_pop_on_img.pixels,
        zoom_pop_off_img.size_px,
        Some([0, 0, zoom_pop_off_img.size_px[0], zoom_pad_px]),
        CHANNEL_TOL,
    );
    ctx.summary.toggle_checks += 1;
    if zoom_overall_diff < 256 || zoom_top_overflow_diff < 64 {
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:cover_hover_zoom_popout:diff={zoom_overall_diff},top_overflow={zoom_top_overflow_diff}"
        ));
    }

    // 40 DIP 栏内 TwoLineAdaptive 与 TwoLineCenter 均可容纳双行；对比 SingleLine -> TwoLineCenter 检验中心双行排版。
    let layout_single = dark_prefs_with(|p| p.media_bar.text_layout = TextLayoutMode::SingleLine);
    let layout_center =
        dark_prefs_with(|p| p.media_bar.text_layout = TextLayoutMode::TwoLineCenter);
    let layout_single_img = ctx.render_bar(&layout_single, &media_spec)?;
    let layout_center_img = ctx.render_bar(&layout_center, &media_spec)?;
    ctx.check_toggle(
        "text_layout_center",
        &layout_single_img,
        &layout_center_img,
        64,
    );

    let align_left = dark_prefs_with(|p| p.media_bar.text_align = TextAlignMode::Left);
    let align_right = dark_prefs_with(|p| p.media_bar.text_align = TextAlignMode::Right);
    let align_left_img = ctx.render_bar(&align_left, &media_spec)?;
    let align_right_img = ctx.render_bar(&align_right, &media_spec)?;
    ctx.check_toggle("text_align_right", &align_left_img, &align_right_img, 64);

    let bottom_bar = dark_prefs_with(|p| p.media_bar.bottom_progress_bar = true);
    let bottom_bar_img = ctx.render_bar(&bottom_bar, &media_spec)?;
    ctx.check_toggle("bottom_progress_bar", &base_img, &bottom_bar_img, 64);

    let lyrics_spec = BarSpec::lyrics();
    let l_one = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 1;
        p.media_bar.lyrics_translation = true;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_simplified = false;
    });
    let l_two = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 2;
        p.media_bar.lyrics_translation = true;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_simplified = false;
    });
    let l_one_img = ctx.render_bar(&l_one, &lyrics_spec)?;
    let l_two_img = ctx.render_bar(&l_two, &lyrics_spec)?;
    ctx.check_toggle("lyrics_lines_2", &l_one_img, &l_two_img, 64);

    // `secondary_line_text` 优先展示译文，因此 translation 与 romanization 均以双关为基线。
    let l_no_sec = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 2;
        p.media_bar.lyrics_translation = false;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_simplified = false;
    });
    let l_no_sec_img = ctx.render_bar(&l_no_sec, &lyrics_spec)?;

    let l_trans = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 2;
        p.media_bar.lyrics_translation = true;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_simplified = false;
    });
    let l_trans_img = ctx.render_bar(&l_trans, &lyrics_spec)?;
    ctx.check_toggle("lyrics_translation", &l_no_sec_img, &l_trans_img, 64);

    let l_roman = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 2;
        p.media_bar.lyrics_translation = false;
        p.media_bar.lyrics_romanization = true;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_simplified = false;
    });
    let l_roman_img = ctx.render_bar(&l_roman, &lyrics_spec)?;
    ctx.check_toggle("lyrics_romanization", &l_no_sec_img, &l_roman_img, 64);

    let l_wbw_off = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 1;
        p.media_bar.lyrics_translation = false;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = false;
        p.media_bar.lyrics_simplified = false;
    });
    let l_wbw_on = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 1;
        p.media_bar.lyrics_translation = false;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_simplified = false;
    });
    let l_wbw_off_img = ctx.render_bar(&l_wbw_off, &lyrics_spec)?;
    let l_wbw_on_img = ctx.render_bar(&l_wbw_on, &lyrics_spec)?;
    ctx.check_toggle("lyrics_word_by_word", &l_wbw_off_img, &l_wbw_on_img, 32);

    let l_simp_on = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 1;
        p.media_bar.lyrics_translation = false;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = false;
        p.media_bar.lyrics_simplified = true;
    });
    let l_simp_on_img = ctx.render_bar(&l_simp_on, &lyrics_spec)?;
    ctx.check_toggle("lyrics_simplified", &l_wbw_off_img, &l_simp_on_img, 32);

    // Wave 6C: 4 款新增逐字特效相对 Sweep 的单因子像素差异（词中冻结时刻 FROZEN_EXPORT_PLAYBACK_MS）。
    let l_effect_sweep = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 1;
        p.media_bar.lyrics_translation = false;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_word_effect = LyricWordEffect::Sweep;
    });
    let l_effect_sweep_img = ctx.render_bar(&l_effect_sweep, &lyrics_spec)?;
    for (name, effect, min_px) in [
        ("lyrics_word_effect_feather", LyricWordEffect::Feather, 32),
        (
            "lyrics_word_effect_spring_lift",
            LyricWordEffect::SpringLift,
            32,
        ),
        (
            "lyrics_word_effect_luminous_glow",
            LyricWordEffect::LuminousGlow,
            64,
        ),
        (
            "lyrics_word_effect_focus_depth",
            LyricWordEffect::FocusDepth,
            64,
        ),
    ] {
        let alt = dark_prefs_with(|p| {
            p.media_bar.lyrics_lines = 1;
            p.media_bar.lyrics_translation = false;
            p.media_bar.lyrics_romanization = false;
            p.media_bar.lyrics_word_by_word = true;
            p.media_bar.lyrics_word_effect = effect;
        });
        let alt_img = ctx.render_bar(&alt, &lyrics_spec)?;
        ctx.check_toggle(name, &l_effect_sweep_img, &alt_img, min_px);
    }

    // Wave 6C: LuminousGlow 辉光半径（0 vs 23）。
    let l_glow_zero = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 1;
        p.media_bar.lyrics_translation = false;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_word_effect = LyricWordEffect::LuminousGlow;
        p.media_bar.lyrics_glow_radius_px = 0;
    });
    let l_glow_full = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 1;
        p.media_bar.lyrics_translation = false;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_word_effect = LyricWordEffect::LuminousGlow;
        p.media_bar.lyrics_glow_radius_px = 23;
    });
    let l_glow_zero_img = ctx.render_bar(&l_glow_zero, &lyrics_spec)?;
    let l_glow_full_img = ctx.render_bar(&l_glow_full, &lyrics_spec)?;
    ctx.check_toggle(
        "lyrics_glow_radius_px",
        &l_glow_zero_img,
        &l_glow_full_img,
        64,
    );

    // Wave 6C: 自定义双色槽（lyrics_auto_color = true vs false + #7CC0FF / #9AA6BC）。
    let l_custom_color = dark_prefs_with(|p| {
        p.media_bar.lyrics_lines = 1;
        p.media_bar.lyrics_translation = false;
        p.media_bar.lyrics_romanization = false;
        p.media_bar.lyrics_word_by_word = true;
        p.media_bar.lyrics_word_effect = LyricWordEffect::Sweep;
        p.media_bar.lyrics_auto_color = false;
        p.media_bar.lyrics_custom_highlight_hex = Some("#7CC0FF".into());
        p.media_bar.lyrics_custom_base_hex = Some("#9AA6BC".into());
    });
    let l_custom_color_img = ctx.render_bar(&l_custom_color, &lyrics_spec)?;
    ctx.check_toggle(
        "lyrics_auto_color_custom",
        &l_effect_sweep_img,
        &l_custom_color_img,
        64,
    );

    Ok(())
}

fn run_spectrum_toggles(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    let spec = BarSpec::spectrum();
    let base = dark_prefs_with(|p| p.media_bar.spectrum_style = SpectrumStyle::Bars);
    let base_img = ctx.render_bar(&base, &spec)?;

    let variants = [
        ("spectrum_style_area", SpectrumStyle::Area),
        ("spectrum_style_waveform", SpectrumStyle::Waveform),
        ("spectrum_style_mirrored_bars", SpectrumStyle::MirroredBars),
        ("spectrum_style_dots", SpectrumStyle::Dots),
        ("spectrum_style_siri_wave", SpectrumStyle::SiriWave),
        (
            "spectrum_style_segment_shadow",
            SpectrumStyle::SegmentShadow,
        ),
        ("spectrum_style_matrix_led", SpectrumStyle::MatrixLed),
        ("spectrum_style_vfd_meter", SpectrumStyle::VfdMeter),
    ];
    for (name, style) in variants {
        let alt = dark_prefs_with(|p| p.media_bar.spectrum_style = style);
        let alt_img = ctx.render_bar(&alt, &spec)?;
        ctx.check_toggle(name, &base_img, &alt_img, 64);
    }

    let mut bands_10 = spec.clone();
    bands_10.spectrum_bands = 10;
    let mut bands_28 = spec.clone();
    bands_28.spectrum_bands = 28;
    let mut bands_48 = spec.clone();
    bands_48.spectrum_bands = 48;
    let prefs_10 = dark_prefs_with(|p| p.media_bar.spectrum_bands = 10);
    let prefs_28 = dark_prefs_with(|p| p.media_bar.spectrum_bands = 28);
    let prefs_48 = dark_prefs_with(|p| p.media_bar.spectrum_bands = 48);
    let bands_10_img = ctx.render_bar(&prefs_10, &bands_10)?;
    let bands_28_img = ctx.render_bar(&prefs_28, &bands_28)?;
    ctx.check_toggle("spectrum_bands_10_vs_28", &bands_10_img, &bands_28_img, 128);

    // 结构断言：真实柱数与水平亮度波峰递增（10 < 28 < 48），彻底杜绝 Pixel Diff 假绿灯。
    super::acceptance_export_sections::check_spectrum_column_counts(&mut ctx.summary.dead_toggles);
    bands_10.width_dip =
        af_widgets::SpectrumView::preferred_width_dip(af_widgets::SpectrumKind::Bars, 10) + 20.0;
    bands_28.width_dip =
        af_widgets::SpectrumView::preferred_width_dip(af_widgets::SpectrumKind::Bars, 28) + 20.0;
    bands_48.width_dip =
        af_widgets::SpectrumView::preferred_width_dip(af_widgets::SpectrumKind::Bars, 48) + 20.0;
    let p10_img = ctx.render_bar(&prefs_10, &bands_10)?;
    let p28_img = ctx.render_bar(&prefs_28, &bands_28)?;
    let p48_img = ctx.render_bar(&prefs_48, &bands_48)?;
    let p10 =
        super::acceptance_export_sections::count_horizontal_peaks(p10_img.size_px, &p10_img.pixels);
    let p28 =
        super::acceptance_export_sections::count_horizontal_peaks(p28_img.size_px, &p28_img.pixels);
    let p48 =
        super::acceptance_export_sections::count_horizontal_peaks(p48_img.size_px, &p48_img.pixels);
    if !(p10 < p28 && p28 < p48) {
        ctx.summary
            .dead_toggles
            .push(format!("spectrum_rendered_peaks:{p10},{p28},{p48}"));
    }

    let sens_low = dark_prefs_with(|p| {
        p.media_bar.spectrum_style = SpectrumStyle::Bars;
        p.media_bar.spectrum_sensitivity = 50;
    });
    let sens_high = dark_prefs_with(|p| {
        p.media_bar.spectrum_style = SpectrumStyle::Bars;
        p.media_bar.spectrum_sensitivity = 220;
    });
    let sens_low_img = ctx.render_bar(&sens_low, &spec)?;
    let sens_high_img = ctx.render_bar(&sens_high, &spec)?;
    ctx.check_toggle("spectrum_sensitivity", &sens_low_img, &sens_high_img, 128);

    Ok(())
}

fn run_metrics_toggles(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    let three_metrics = vec![MetricKind::Cpu, MetricKind::Memory, MetricKind::Gpu];
    let five_metrics = vec![
        MetricKind::Cpu,
        MetricKind::Memory,
        MetricKind::Gpu,
        MetricKind::ProcessMemory,
        MetricKind::Network,
    ];
    let spec = BarSpec::metrics();
    let base = dark_prefs_with(|p| {
        p.metrics.enabled = true;
        p.metrics.mode = MetricsLayoutMode::Split;
        p.metrics.style = MetricsVisualStyle::Compact;
        p.metrics.enabled_metrics = three_metrics.clone();
    });
    let base_img = ctx.render_bar(&base, &spec)?;

    let variants = [
        ("metrics_style_full", MetricsVisualStyle::Full),
        ("metrics_style_bar", MetricsVisualStyle::Bar),
        ("metrics_style_ring", MetricsVisualStyle::Ring),
        ("metrics_style_line", MetricsVisualStyle::Line),
        ("metrics_style_area", MetricsVisualStyle::Area),
    ];
    for (name, style) in variants {
        let alt = dark_prefs_with(|p| {
            p.metrics.enabled = true;
            p.metrics.mode = MetricsLayoutMode::Split;
            p.metrics.style = style;
            p.metrics.enabled_metrics = three_metrics.clone();
        });
        let alt_img = ctx.render_bar(&alt, &spec)?;
        ctx.check_toggle(name, &base_img, &alt_img, 64);
    }

    let cycle = dark_prefs_with(|p| {
        p.metrics.enabled = true;
        p.metrics.mode = MetricsLayoutMode::Cycle;
        p.metrics.style = MetricsVisualStyle::Compact;
        p.metrics.enabled_metrics = three_metrics;
    });
    let cycle_img = ctx.render_bar(&cycle, &spec)?;
    ctx.check_toggle("metrics_mode_split", &cycle_img, &base_img, 64);

    let split_five = dark_prefs_with(|p| {
        p.metrics.enabled = true;
        p.metrics.mode = MetricsLayoutMode::Split;
        p.metrics.style = MetricsVisualStyle::Compact;
        p.metrics.enabled_metrics = five_metrics;
    });
    let split_five_img = ctx.render_bar(&split_five, &spec)?;
    let drawn_three = non_transparent_px(&base_img);
    let drawn_five = non_transparent_px(&split_five_img);
    if drawn_five <= drawn_three {
        ctx.summary.toggle_checks += 1;
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:metrics_split_4_or_5_items:drawn={drawn_five}<={drawn_three}"
        ));
    } else {
        ctx.check_toggle(
            "metrics_split_4_or_5_items",
            &base_img,
            &split_five_img,
            128,
        );
    }

    Ok(())
}

fn run_overlay_and_edit_toggles(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    let prefs = dark_prefs();
    let inline_prefs =
        dark_prefs_with(|p| p.media_bar.hover_controls_mode = HoverControlsMode::InlineBlur);
    let mut blur_off = BarSpec::overlay();
    blur_off.inline_blur_t = 0.0;
    let mut blur_on = blur_off.clone();
    blur_on.inline_blur_t = 1.0;
    let blur_off_img = ctx.render_bar(&inline_prefs, &blur_off)?;
    let blur_on_img = ctx.render_bar(&inline_prefs, &blur_on)?;
    ctx.check_toggle("inline_blur_t", &blur_off_img, &blur_on_img, 256);

    let mut edit_base = BarSpec::overlay();
    edit_base.edit_mode = true;
    edit_base.edit_visual = Some(EditVisualState {
        dragging: true,
        valid: true,
        active_edge: None,
        insertion_px: None,
        hud_text: None,
    });
    let edit_base_img = ctx.render_bar(&prefs, &edit_base)?;

    let mut edit_invalid = edit_base.clone();
    edit_invalid.edit_visual = Some(EditVisualState {
        dragging: true,
        valid: false,
        active_edge: None,
        insertion_px: None,
        hud_text: None,
    });
    let edit_invalid_img = ctx.render_bar(&prefs, &edit_invalid)?;
    ctx.check_toggle(
        "edit_visual_invalid",
        &edit_base_img,
        &edit_invalid_img,
        256,
    );

    let mut edit_insert = edit_base.clone();
    edit_insert.edit_visual = Some(EditVisualState {
        dragging: true,
        valid: true,
        active_edge: None,
        insertion_px: Some(240),
        hud_text: None,
    });
    let edit_insert_img = ctx.render_bar(&prefs, &edit_insert)?;
    ctx.check_toggle(
        "edit_visual_insertion",
        &edit_base_img,
        &edit_insert_img,
        32,
    );

    let mut edit_edge = edit_base.clone();
    edit_edge.edit_visual = Some(EditVisualState {
        dragging: true,
        valid: true,
        active_edge: Some(EditEdge::Left),
        insertion_px: None,
        hud_text: None,
    });
    let edit_edge_img = ctx.render_bar(&prefs, &edit_edge)?;
    ctx.check_toggle(
        "edit_visual_active_edge",
        &edit_base_img,
        &edit_edge_img,
        32,
    );

    // Wave 6C: FloatingHalo 悬浮封面预览卡（有封面 vs 无封面差异 + 宽度 220 DIP + 圆角处光晕零溢界）。
    const HALO_PAD_DIP: f32 = 12.0;
    let preview_skin = prefs.resolve_skin(Some(ctx.fixtures.dark_cover_bytes.as_ref()));
    let (halo_cover_img, halo_size_dip) =
        ctx.render_cover_preview(&preview_skin, true, HALO_PAD_DIP)?;
    let (halo_empty_img, _) = ctx.render_cover_preview(&preview_skin, false, HALO_PAD_DIP)?;
    let halo_diff = pixel_diff_count(
        &halo_cover_img.pixels,
        &halo_empty_img.pixels,
        halo_cover_img.size_px,
        None,
        CHANNEL_TOL,
    );
    let pad_px = (HALO_PAD_DIP * EXPORT_SCALE).round() as u32;
    let card_w_px = (halo_size_dip[0] * EXPORT_SCALE).round() as u32;
    let card_h_px = (halo_size_dip[1] * EXPORT_SCALE).round() as u32;
    let [tw, th] = halo_cover_img.size_px;
    let alpha_at = |x: u32, y: u32| -> u8 {
        if x >= tw || y >= th {
            return 0;
        }
        halo_cover_img
            .pixels
            .get(((y * tw + x) as usize) * 4 + 3)
            .copied()
            .unwrap_or(0)
    };
    let leak_probes = [
        // 4 个外接矩形角点（位于 12 DIP 圆角弧外侧，光晕与投影均不得溢界）
        alpha_at(pad_px, pad_px),
        alpha_at(pad_px.saturating_add(card_w_px).saturating_sub(1), pad_px),
        alpha_at(pad_px, pad_px.saturating_add(card_h_px).saturating_sub(1)),
        alpha_at(
            pad_px.saturating_add(card_w_px).saturating_sub(1),
            pad_px.saturating_add(card_h_px).saturating_sub(1),
        ),
        // 卡片外部安全留白区四角
        alpha_at(2, 2),
        alpha_at(tw.saturating_sub(3), 2),
        alpha_at(2, th.saturating_sub(3)),
        alpha_at(tw.saturating_sub(3), th.saturating_sub(3)),
    ];
    let max_leak_alpha = leak_probes.into_iter().max().unwrap_or(0);
    let width_ok = (halo_size_dip[0] - 220.0).abs() <= 0.01;
    ctx.summary.toggle_checks += 1;
    if !width_ok || halo_diff < 512 || max_leak_alpha > 2 {
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:cover_preview_floating_halo:width={:.1},diff={halo_diff},max_leak_alpha={max_leak_alpha}",
            halo_size_dip[0]
        ));
    }

    Ok(())
}

fn run_desktop_card_toggles(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    let base_prefs = dark_prefs();

    let compact_spec = CardSpec {
        show_lyrics: false,
        ..CardSpec::default()
    };
    let lyrics_spec = CardSpec {
        show_lyrics: true,
        ..CardSpec::default()
    };
    let compact_img = ctx.render_card(&base_prefs, compact_spec)?;
    let lyrics_img = ctx.render_card(&base_prefs, lyrics_spec)?;
    ctx.check_toggle("card_show_lyrics", &compact_img, &lyrics_img, 256);

    let op_zero = CardSpec {
        backdrop_active: true,
        overlay_opacity: 0.0,
        ..CardSpec::default()
    };
    let op_high = CardSpec {
        backdrop_active: true,
        overlay_opacity: 0.30,
        ..CardSpec::default()
    };
    let op_zero_img = ctx.render_card(&base_prefs, op_zero)?;
    let op_high_img = ctx.render_card(&base_prefs, op_high)?;
    ctx.check_toggle("card_overlay_opacity", &op_zero_img, &op_high_img, 256);

    let snapped_spec = CardSpec {
        snapped_edges: SnappedEdges {
            left: true,
            top: true,
            right: false,
            bottom: false,
        },
        ..CardSpec::default()
    };
    let snapped_img = ctx.render_card(&base_prefs, snapped_spec)?;
    ctx.check_toggle("card_snapped_edges", &lyrics_img, &snapped_img, 64);

    let accent_spec = CardSpec {
        volume_active: true,
        snapped_edges: SnappedEdges {
            left: true,
            top: true,
            right: false,
            bottom: false,
        },
        ..CardSpec::default()
    };
    let accent_custom = dark_prefs_with(|p| {
        p.appearance.accent_source = AccentSource::Custom;
        p.appearance.custom_accent_hex = Some(CUSTOM_ACCENT_HEX.into());
    });
    let accent_sys_img = ctx.render_card(&base_prefs, accent_spec)?;
    let accent_custom_img = ctx.render_card(&accent_custom, accent_spec)?;
    ctx.check_toggle(
        "card_accent_custom",
        &accent_sys_img,
        &accent_custom_img,
        64,
    );

    let simp_prefs = dark_prefs_with(|p| p.media_bar.lyrics_simplified = true);
    let simp_img = ctx.render_card(&simp_prefs, lyrics_spec)?;
    ctx.check_toggle("card_lyrics_simplified", &lyrics_img, &simp_img, 32);

    let scale_small = dark_prefs_with(|p| p.appearance.text_scale_percent = 85);
    let scale_large = dark_prefs_with(|p| p.appearance.text_scale_percent = 125);
    let scale_small_img = ctx.render_card(&scale_small, lyrics_spec)?;
    let scale_large_img = ctx.render_card(&scale_large, lyrics_spec)?;
    ctx.check_toggle("card_text_scale", &scale_small_img, &scale_large_img, 64);

    let weight_light = dark_prefs_with(|p| p.appearance.font_weight = 300);
    let weight_bold = dark_prefs_with(|p| p.appearance.font_weight = 700);
    let weight_light_img = ctx.render_card(&weight_light, lyrics_spec)?;
    let weight_bold_img = ctx.render_card(&weight_bold, lyrics_spec)?;
    ctx.check_toggle("card_font_weight", &weight_light_img, &weight_bold_img, 32);

    let override_spec = CardSpec {
        backdrop_active: true,
        ..lyrics_spec
    };
    let override_prefs = dark_prefs_with(|p| {
        p.desktop_cards.push(DesktopCardPlacement {
            card_id: "media_card".into(),
            display_id: "primary".into(),
            theme_override: Some(BuiltinSkinId::LightMinimal.as_str().into()),
            backdrop_override: Some(BackdropPreference::Solid),
            ..DesktopCardPlacement::default()
        });
    });
    let follow_global_img = ctx.render_card(&base_prefs, override_spec)?;
    let override_img = ctx.render_card(&override_prefs, override_spec)?;
    ctx.check_toggle(
        "desktop_card_override",
        &follow_global_img,
        &override_img,
        256,
    );

    // Wave 6C: 桌面卡片非活跃行景深模糊（0 vs 19 -> 0.0 vs 1.9 dip）。
    let blur_zero_prefs = dark_prefs_with(|p| p.media_bar.lyrics_inactive_blur_tenths_px = 0);
    let blur_full_prefs = dark_prefs_with(|p| p.media_bar.lyrics_inactive_blur_tenths_px = 19);
    let blur_zero_img = ctx.render_card(&blur_zero_prefs, lyrics_spec)?;
    let blur_full_img = ctx.render_card(&blur_full_prefs, lyrics_spec)?;
    ctx.check_toggle(
        "lyrics_inactive_blur_tenths_px",
        &blur_zero_img,
        &blur_full_img,
        64,
    );

    // Wave 6C: 高桌面卡自适应多行歌词（620 dip vs 标准 428 dip 歌词区域像素行数显著增加）。
    let card_skin = base_prefs.resolve_desktop_card_skin(
        "media_card",
        "primary",
        Some(ctx.fixtures.dark_cover_bytes.as_ref()),
    );
    let layout_std = compute_layout_at([0.0, 0.0], [LYRICS_WIDTH_DIP, 428.0], true, &card_skin);
    let layout_tall = compute_layout_at([0.0, 0.0], [LYRICS_WIDTH_DIP, 620.0], true, &card_skin);
    let std_long_spec = CardSpec {
        show_lyrics: true,
        height_dip: Some(428.0),
        use_long_lyrics: true,
        blank_lyrics: false,
        ..CardSpec::default()
    };
    let std_blank_spec = CardSpec {
        blank_lyrics: true,
        ..std_long_spec
    };
    let tall_long_spec = CardSpec {
        show_lyrics: true,
        height_dip: Some(620.0),
        use_long_lyrics: true,
        blank_lyrics: false,
        ..CardSpec::default()
    };
    let tall_blank_spec = CardSpec {
        blank_lyrics: true,
        ..tall_long_spec
    };
    let std_long_img = ctx.render_card(&base_prefs, std_long_spec)?;
    let std_blank_img = ctx.render_card(&base_prefs, std_blank_spec)?;
    let tall_long_img = ctx.render_card(&base_prefs, tall_long_spec)?;
    let tall_blank_img = ctx.render_card(&base_prefs, tall_blank_spec)?;
    let rect_to_px_roi = |r: DipRect| -> [u32; 4] {
        [
            (r.x.max(0.0) * EXPORT_SCALE).floor() as u32,
            (r.y.max(0.0) * EXPORT_SCALE).floor() as u32,
            (r.w.max(0.0) * EXPORT_SCALE).ceil() as u32,
            (r.h.max(0.0) * EXPORT_SCALE).ceil() as u32,
        ]
    };
    let lit_rows_std = layout_std.lyrics_rect.map_or(0, |r| {
        lit_scanline_rows_in_roi(&std_long_img, &std_blank_img, rect_to_px_roi(r), 4)
    });
    let lit_rows_tall = layout_tall.lyrics_rect.map_or(0, |r| {
        lit_scanline_rows_in_roi(&tall_long_img, &tall_blank_img, rect_to_px_roi(r), 4)
    });
    ctx.summary.toggle_checks += 1;
    if lit_rows_std < 40 || lit_rows_tall < lit_rows_std + 60 {
        ctx.summary.dead_toggles.push(format!(
            "dead_toggle:desktop_card_adaptive_lines:rows_428={lit_rows_std},rows_620={lit_rows_tall}"
        ));
    }

    Ok(())
}

fn run_edit_toolbar_toggles(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    let skin = dark_prefs().resolve_skin(None);
    let layout = PresetId::MediaBar.materialize();

    let base_state = EditToolbarState::from_layout_and_prefs(
        &layout,
        TaskbarPlacementMode::Auto,
        false,
        SurfaceMode::Transparent,
        HoverControlsMode::External,
        None,
    )
    .with_active_group(None);
    let base_img = ctx.render_toolbar(&skin, &base_state)?;

    let layout_group_base = base_state
        .clone()
        .with_active_group(Some(EditToolbarGroup::Layout));
    let layout_group_base_img = ctx.render_toolbar(&skin, &layout_group_base)?;
    ctx.check_toggle(
        "toolbar_group_expand_layout",
        &base_img,
        &layout_group_base_img,
        128,
    );

    let place_state = EditToolbarState::from_layout_and_prefs(
        &layout,
        TaskbarPlacementMode::Right,
        false,
        SurfaceMode::Transparent,
        HoverControlsMode::External,
        None,
    )
    .with_active_group(Some(EditToolbarGroup::Layout));
    let place_img = ctx.render_toolbar(&skin, &place_state)?;
    ctx.check_toggle("toolbar_placement", &layout_group_base_img, &place_img, 32);

    let auto_state = EditToolbarState::from_layout_and_prefs(
        &layout,
        TaskbarPlacementMode::Auto,
        true,
        SurfaceMode::Transparent,
        HoverControlsMode::External,
        None,
    )
    .with_active_group(Some(EditToolbarGroup::Layout));
    let auto_img = ctx.render_toolbar(&skin, &auto_state)?;
    ctx.check_toggle("toolbar_auto_width", &layout_group_base_img, &auto_img, 32);

    let modules_group_base = base_state
        .clone()
        .with_active_group(Some(EditToolbarGroup::Modules));
    let modules_group_base_img = ctx.render_toolbar(&skin, &modules_group_base)?;
    let mut toggled_layout = layout.clone();
    let _ = crate::native::overlays::edit_toolbar::apply_unit_toggle(
        &mut toggled_layout,
        crate::native::overlays::edit_toolbar::EditUnitToggle::Playback,
    );
    let toggled_state = EditToolbarState::from_layout_and_prefs(
        &toggled_layout,
        TaskbarPlacementMode::Auto,
        false,
        SurfaceMode::Transparent,
        HoverControlsMode::External,
        None,
    )
    .with_active_group(Some(EditToolbarGroup::Modules));
    let toggled_img = ctx.render_toolbar(&skin, &toggled_state)?;
    ctx.check_toggle(
        "toolbar_module_toggle_playback",
        &modules_group_base_img,
        &toggled_img,
        32,
    );

    let surface_group_base = base_state
        .clone()
        .with_active_group(Some(EditToolbarGroup::Appearance));
    let surface_group_base_img = ctx.render_toolbar(&skin, &surface_group_base)?;
    let surface_state = EditToolbarState::from_layout_and_prefs(
        &layout,
        TaskbarPlacementMode::Auto,
        false,
        SurfaceMode::Frosted,
        HoverControlsMode::External,
        None,
    )
    .with_active_group(Some(EditToolbarGroup::Appearance));
    let surface_img = ctx.render_toolbar(&skin, &surface_state)?;
    ctx.check_toggle(
        "toolbar_surface_mode_frosted",
        &surface_group_base_img,
        &surface_img,
        32,
    );
    let cover_backdrop_state = EditToolbarState::from_layout_and_prefs(
        &layout,
        TaskbarPlacementMode::Auto,
        false,
        SurfaceMode::CoverBackdrop,
        HoverControlsMode::External,
        None,
    )
    .with_active_group(Some(EditToolbarGroup::Appearance));
    let cover_backdrop_img = ctx.render_toolbar(&skin, &cover_backdrop_state)?;
    ctx.check_toggle(
        "toolbar_surface_mode_cover_backdrop",
        &surface_img,
        &cover_backdrop_img,
        32,
    );

    // 浅色编辑浮卡保留高对比标签/控件文字（与桌面卡片共享同一原生玻璃底座及 0%..=100% card_overlay_opacity）。
    let light_skin = light_prefs_with(|_| {}).resolve_skin(None);
    let light_label_fg = light_skin.toolbar_label_foreground();
    let worst_glass_bg = [191, 191, 191, 255];
    ctx.summary.a11y_checks += 1;
    let label_contrast = contrast_ratio(light_label_fg, worst_glass_bg);
    if label_contrast < 4.5 {
        ctx.summary.a11y_failures.push(format!(
            "a11y:light_edit_card_label_contrast:ratio={label_contrast:.2}<4.5"
        ));
    }
    let light_toolbar_img = ctx.render_toolbar(&light_skin, &cover_backdrop_state)?;
    ctx.check_toggle(
        "toolbar_light_vs_dark_appearance",
        &cover_backdrop_img,
        &light_toolbar_img,
        512,
    );
    let tb_glass_zero =
        ctx.render_toolbar_with_backdrop(&light_skin, &cover_backdrop_state, true, 0.0)?;
    let tb_glass_tinted =
        ctx.render_toolbar_with_backdrop(&light_skin, &cover_backdrop_state, true, 0.35)?;
    ctx.check_toggle(
        "toolbar_card_overlay_opacity",
        &tb_glass_zero,
        &tb_glass_tinted,
        256,
    );

    let hover_group_base = base_state
        .clone()
        .with_active_group(Some(EditToolbarGroup::Interaction));
    let hover_group_base_img = ctx.render_toolbar(&skin, &hover_group_base)?;
    let hover_state = EditToolbarState::from_layout_and_prefs(
        &layout,
        TaskbarPlacementMode::Auto,
        false,
        SurfaceMode::Transparent,
        HoverControlsMode::InlineBlur,
        None,
    )
    .with_active_group(Some(EditToolbarGroup::Interaction));
    let hover_img = ctx.render_toolbar(&skin, &hover_state)?;
    ctx.check_toggle("toolbar_hover_mode", &hover_group_base_img, &hover_img, 32);

    let hud_state = EditToolbarState::from_layout_and_prefs(
        &layout,
        TaskbarPlacementMode::Auto,
        false,
        SurfaceMode::Transparent,
        HoverControlsMode::External,
        Some("380 DIP".to_owned()),
    );
    let hud_img = ctx.render_toolbar(&skin, &hud_state)?;
    ctx.check_toggle("toolbar_drag_hud", &base_img, &hud_img, 128);

    // 插件专属编辑目标：Timer 与 Metrics 各自独立渲染，互不杂糅。
    use crate::native::overlays::edit_toolbar::EditTarget;
    let timer_state = base_state.clone().with_target(EditTarget::Timer);
    let timer_img = ctx.render_toolbar(&skin, &timer_state)?;
    ctx.check_toggle("toolbar_target_timer", &base_img, &timer_img, 128);

    let metrics_base = af_contract::settings::MetricsSettings {
        enabled: true,
        show_in_taskbar: true,
        mode: MetricsLayoutMode::Cycle,
        style: MetricsVisualStyle::Compact,
        cycle_interval_secs: 8,
        enabled_metrics: vec![MetricKind::Cpu, MetricKind::Memory],
        ..Default::default()
    };
    let metrics_state = base_state
        .clone()
        .with_metrics(&metrics_base)
        .with_target(EditTarget::Metrics);
    let metrics_img = ctx.render_toolbar(&skin, &metrics_state)?;
    ctx.check_toggle("toolbar_target_metrics", &base_img, &metrics_img, 128);

    let metrics_split_state = base_state
        .clone()
        .with_metrics(&af_contract::settings::MetricsSettings {
            mode: MetricsLayoutMode::Split,
            ..metrics_base.clone()
        })
        .with_target(EditTarget::Metrics);
    let metrics_split_img = ctx.render_toolbar(&skin, &metrics_split_state)?;
    ctx.check_toggle(
        "toolbar_metrics_mode_split",
        &metrics_img,
        &metrics_split_img,
        32,
    );

    let metrics_gpu_state = base_state
        .clone()
        .with_metrics(&af_contract::settings::MetricsSettings {
            enabled_metrics: vec![MetricKind::Cpu, MetricKind::Memory, MetricKind::Gpu],
            ..metrics_base.clone()
        })
        .with_target(EditTarget::Metrics);
    let metrics_gpu_img = ctx.render_toolbar(&skin, &metrics_gpu_state)?;
    ctx.check_toggle(
        "toolbar_metrics_toggle_gpu",
        &metrics_img,
        &metrics_gpu_img,
        32,
    );

    // 新标签与共享微控件单因子像素探针：外观独立配色自定义色点/磨砂滑块、歌词预设/高亮色点/4 轴滑块、
    // 频谱样式循环选/柱数滑块、交互切歌通知/快捷按钮、性能样式/间隔、计时器 S/M 挡位与滑块/开关。
    let mut appearance_custom = surface_state.clone();
    appearance_custom.media_bar_accent = af_contract::settings::PluginAccentOverride::Custom {
        hex: af_skin::ACCENT_SWATCH_HEXES[2].into(),
    };
    appearance_custom.frost_strength = 85;
    let appearance_custom_img = ctx.render_toolbar(&skin, &appearance_custom)?;
    ctx.check_toggle(
        "toolbar_appearance_custom_accent_swatches",
        &surface_img,
        &appearance_custom_img,
        32,
    );

    let mut timer_compact = timer_state.clone();
    timer_compact.timer_size_tier = af_contract::settings::TimerSizeTier::Compact;
    let timer_compact_img = ctx.render_toolbar(&skin, &timer_compact)?;
    ctx.check_toggle(
        "toolbar_timer_tier_compact",
        &timer_img,
        &timer_compact_img,
        32,
    );

    let dock_top_state = surface_state
        .clone()
        .with_dock_edge(crate::native::overlays::edit_toolbar::DockEdge::Top);
    let dock_top_img = ctx.render_toolbar(&skin, &dock_top_state)?;
    ctx.check_toggle(
        "toolbar_dock_edge_top_vs_bottom",
        &surface_img,
        &dock_top_img,
        128,
    );

    let lyrics_base = base_state
        .clone()
        .with_active_group(Some(EditToolbarGroup::Lyrics));
    let lyrics_base_img = ctx.render_toolbar(&skin, &lyrics_base)?;
    ctx.check_toggle(
        "toolbar_group_expand_lyrics",
        &base_img,
        &lyrics_base_img,
        128,
    );
    let mut lyrics_toggled = lyrics_base;
    lyrics_toggled.lyrics_auto_color = false;
    lyrics_toggled.lyrics_custom_highlight_hex =
        Some(af_skin::LYRIC_HIGHLIGHT_SWATCH_HEXES[3].into());
    lyrics_toggled.lyrics_effect_customized = true;
    lyrics_toggled.lyrics_word_glow = true;
    lyrics_toggled.lyrics_glow_strength = 95;
    let lyrics_toggled_img = ctx.render_toolbar(&skin, &lyrics_toggled)?;
    ctx.check_toggle(
        "toolbar_lyrics_swatches_and_glow_slider",
        &lyrics_base_img,
        &lyrics_toggled_img,
        32,
    );

    let spectrum_base = base_state
        .clone()
        .with_active_group(Some(EditToolbarGroup::Spectrum));
    let spectrum_base_img = ctx.render_toolbar(&skin, &spectrum_base)?;
    ctx.check_toggle(
        "toolbar_group_expand_spectrum",
        &base_img,
        &spectrum_base_img,
        128,
    );
    let mut spectrum_toggled = spectrum_base;
    spectrum_toggled.spectrum_style = SpectrumStyle::SiriWave;
    spectrum_toggled.spectrum_bands = 30;
    let spectrum_toggled_img = ctx.render_toolbar(&skin, &spectrum_toggled)?;
    ctx.check_toggle(
        "toolbar_spectrum_cycle_and_bands_slider",
        &spectrum_base_img,
        &spectrum_toggled_img,
        32,
    );

    let mut interaction_toggled = hover_group_base;
    interaction_toggled.track_toast_enabled = true;
    interaction_toggled.track_toast_anchor = af_contract::notifications::Anchor::BottomRight;
    interaction_toggled.quick_control_buttons.pop();
    let interaction_toggled_img = ctx.render_toolbar(&skin, &interaction_toggled)?;
    ctx.check_toggle(
        "toolbar_interaction_toast_and_quick_controls",
        &hover_group_base_img,
        &interaction_toggled_img,
        32,
    );

    let metrics_style_state = base_state
        .clone()
        .with_metrics(&af_contract::settings::MetricsSettings {
            style: MetricsVisualStyle::Ring,
            cycle_interval_secs: 20,
            ..metrics_base
        })
        .with_target(EditTarget::Metrics);
    let metrics_style_img = ctx.render_toolbar(&skin, &metrics_style_state)?;
    ctx.check_toggle(
        "toolbar_metrics_style_cycle_and_interval_slider",
        &metrics_img,
        &metrics_style_img,
        32,
    );

    let timer_tuned_state = base_state
        .with_timer(&af_contract::settings::TimerSettings {
            focus_minutes: 45,
            auto_advance: true,
            show_desktop_card: false,
            ..Default::default()
        })
        .with_target(EditTarget::Timer);
    let timer_tuned_img = ctx.render_toolbar(&skin, &timer_tuned_state)?;
    ctx.check_toggle(
        "toolbar_timer_sliders_and_toggles",
        &timer_img,
        &timer_tuned_img,
        32,
    );

    Ok(())
}

fn run_timer_and_accent_gates(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    use af_contract::{
        settings::SpectrumColorMode,
        timer::{
            Mode as TimerMode, PomodoroConfig, PomodoroPhase, Snapshot as TimerSnapshot,
            State as TimerState,
        },
    };

    // 1) 频谱配色：Accent vs Monochrome（使用自定义强调色保证显著色差）。
    let spec_accent_prefs = dark_prefs_with(|p| {
        p.appearance.accent_source = AccentSource::Custom;
        p.appearance.custom_accent_hex = Some(CUSTOM_ACCENT_HEX.into());
        p.media_bar.spectrum_style = SpectrumStyle::Bars;
        p.media_bar.spectrum_color_mode = SpectrumColorMode::Accent;
    });
    let spec_mono_prefs = dark_prefs_with(|p| {
        p.appearance.accent_source = AccentSource::Custom;
        p.appearance.custom_accent_hex = Some(CUSTOM_ACCENT_HEX.into());
        p.media_bar.spectrum_style = SpectrumStyle::Bars;
        p.media_bar.spectrum_color_mode = SpectrumColorMode::Monochrome;
    });
    let spec_accent = ctx.render_bar(&spec_accent_prefs, &BarSpec::spectrum())?;
    let spec_mono = ctx.render_bar(&spec_mono_prefs, &BarSpec::spectrum())?;
    ctx.check_toggle(
        "spectrum_color_mode_accent_vs_mono",
        &spec_accent,
        &spec_mono,
        64,
    );

    // 2) 性能进度条常规负载跟随 HCT 强调色（Custom vs System）。
    let metric_custom_prefs = dark_prefs_with(|p| {
        p.appearance.accent_source = AccentSource::Custom;
        p.appearance.custom_accent_hex = Some(CUSTOM_ACCENT_HEX.into());
        p.metrics.enabled = true;
        p.metrics.style = MetricsVisualStyle::Bar;
        p.metrics.mode = MetricsLayoutMode::Cycle;
        p.metrics.enabled_metrics = vec![MetricKind::Cpu];
    });
    let metric_sys_prefs = dark_prefs_with(|p| {
        p.appearance.accent_source = AccentSource::System;
        p.metrics.enabled = true;
        p.metrics.style = MetricsVisualStyle::Bar;
        p.metrics.mode = MetricsLayoutMode::Cycle;
        p.metrics.enabled_metrics = vec![MetricKind::Cpu];
    });
    let metric_custom = ctx.render_bar(&metric_custom_prefs, &BarSpec::metrics())?;
    let metric_sys = ctx.render_bar(&metric_sys_prefs, &BarSpec::metrics())?;
    ctx.check_toggle(
        "metrics_normal_load_hct_accent",
        &metric_custom,
        &metric_sys,
        32,
    );

    // 3) 任务栏计时器单元：运行番茄钟 vs 已暂停倒计时。
    let running_pomo = TimerSnapshot {
        sequence: 1,
        generation: 1,
        mode: TimerMode::Pomodoro(PomodoroConfig::default()),
        state: TimerState::Running,
        phase: Some(PomodoroPhase::Focus),
        completed_focus_count: 1,
        elapsed_ms: 9 * 60 * 1_000,
        target_ms: Some(25 * 60 * 1_000),
        remaining_ms: Some(16 * 60 * 1_000),
        anchor_unix_ms: Some(0),
        ..Default::default()
    };
    let paused_countdown = TimerSnapshot {
        sequence: 2,
        generation: 2,
        mode: TimerMode::Countdown {
            duration_ms: 15 * 60 * 1_000,
        },
        state: TimerState::Paused,
        phase: None,
        completed_focus_count: 0,
        elapsed_ms: 3 * 60 * 1_000,
        target_ms: Some(15 * 60 * 1_000),
        remaining_ms: Some(12 * 60 * 1_000),
        anchor_unix_ms: None,
        ..Default::default()
    };
    let stopwatch_running = TimerSnapshot {
        sequence: 3,
        generation: 3,
        mode: TimerMode::Stopwatch,
        state: TimerState::Running,
        phase: None,
        completed_focus_count: 0,
        elapsed_ms: 4 * 60 * 1_000 + 28 * 1_000,
        target_ms: None,
        remaining_ms: None,
        anchor_unix_ms: Some(0),
        ..Default::default()
    };
    let dark = dark_prefs();
    let light = light_prefs_with(|_| {});
    let mut hc = Preferences::default();
    hc.appearance.theme = BuiltinSkinId::HighContrast.as_str().into();

    let tb_pomo = ctx.render_bar(&dark, &BarSpec::timer(running_pomo.clone()))?;
    let tb_cd = ctx.render_bar(&dark, &BarSpec::timer(paused_countdown.clone()))?;
    // 独立岛 3 选 1 表面覆写：全局 CoverBackdrop 时 FollowGlobal 自动回退 Frosted，必须与 Transparent 有明显差异。
    let mut standalone_timer = BarSpec::timer(running_pomo.clone());
    standalone_timer.units = &[Unit::Timer];
    standalone_timer.has_media = false;
    let timer_follow = dark_prefs_with(|p| {
        p.timer.enabled = true;
        p.timer.show_in_taskbar = true;
        p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
        p.timer.surface_override = af_contract::settings::PluginSurfaceOverride::FollowGlobal;
    });
    let timer_trans = dark_prefs_with(|p| {
        p.timer.enabled = true;
        p.timer.show_in_taskbar = true;
        p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
        p.timer.surface_override = af_contract::settings::PluginSurfaceOverride::Transparent;
    });
    let tb_follow = ctx.render_bar(&timer_follow, &standalone_timer)?;
    let tb_trans = ctx.render_bar(&timer_trans, &standalone_timer)?;
    ctx.check_toggle(
        "timer_surface_follow_vs_transparent",
        &tb_follow,
        &tb_trans,
        128,
    );
    ctx.check_toggle("taskbar_timer_pomo_vs_countdown", &tb_pomo, &tb_cd, 64);

    // 4) 桌面计时器卡片：确定性 + 模式切换 + 三皮肤 + 置顶态。
    let tc_a = ctx.render_timer_card(&dark, &running_pomo, false)?;
    let tc_b = ctx.render_timer_card(&dark, &running_pomo, false)?;
    ctx.check_determinism("desktop_timer_card_determinism", &tc_a, &tc_b);

    let tc_cd = ctx.render_timer_card(&dark, &paused_countdown, false)?;
    let tc_sw = ctx.render_timer_card(&dark, &stopwatch_running, false)?;
    let tc_pinned = ctx.render_timer_card(&dark, &running_pomo, true)?;
    let tc_light = ctx.render_timer_card(&light, &running_pomo, false)?;
    let tc_hc = ctx.render_timer_card(&hc, &running_pomo, false)?;

    ctx.check_toggle("timer_card_pomo_vs_countdown", &tc_a, &tc_cd, 128);
    ctx.check_toggle("timer_card_pomo_vs_stopwatch", &tc_a, &tc_sw, 128);
    ctx.check_toggle("timer_card_pinned_toggle", &tc_a, &tc_pinned, 24);
    ctx.check_toggle("timer_card_dark_vs_light", &tc_a, &tc_light, 500);
    ctx.check_toggle("timer_card_dark_vs_hc", &tc_a, &tc_hc, 500);

    Ok(())
}

fn run_a11y_checks(ctx: &mut GateCtx<'_>) -> Result<(), String> {
    // 1) 高对比皮肤：Solid + 无 Bloom + 前背景 WCAG 对比度 >= 7.0。
    ctx.summary.a11y_checks += 1;
    let mut hc_prefs = Preferences::default();
    hc_prefs.appearance.theme = BuiltinSkinId::HighContrast.as_str().into();
    let hc_skin = hc_prefs.resolve_skin(None);
    let mut hc_errors = Vec::new();
    if !hc_skin.high_contrast {
        hc_errors.push("high_contrast_flag_false".to_owned());
    }
    if !matches!(hc_skin.surface_taskbar, SurfaceMaterial::Solid { .. }) {
        hc_errors.push("taskbar_not_solid".to_owned());
    }
    if !matches!(hc_skin.surface_card, SurfaceMaterial::Solid { .. }) {
        hc_errors.push("card_not_solid".to_owned());
    }
    if hc_skin.bloom.enabled {
        hc_errors.push("bloom_enabled".to_owned());
    }
    let fg_bg = contrast_ratio(hc_skin.colors.foreground, hc_skin.colors.background);
    let fg_surface = contrast_ratio(hc_skin.colors.foreground, hc_skin.colors.surface);
    let fg_card = contrast_ratio(hc_skin.colors.foreground, hc_skin.colors.card);
    let muted_surface = contrast_ratio(hc_skin.colors.muted_foreground, hc_skin.colors.surface);
    for (label, ratio) in [
        ("fg_bg", fg_bg),
        ("fg_surface", fg_surface),
        ("fg_card", fg_card),
        ("muted_surface", muted_surface),
    ] {
        if ratio < MIN_HC_CONTRAST {
            hc_errors.push(format!("{label}={ratio:.2}<{MIN_HC_CONTRAST:.1}"));
        }
    }
    if !hc_errors.is_empty() {
        ctx.summary.a11y_failures.push(format!(
            "high_contrast_solid_and_no_bloom:{}",
            hc_errors.join(",")
        ));
    }

    // 2) 关闭系统透明：Solid + alpha == 255 + 渲染中心背景像素不透明。
    ctx.summary.a11y_checks += 1;
    let mut opaque_errors = Vec::new();
    for theme in [BuiltinSkinId::DarkFrosted, BuiltinSkinId::LightMinimal] {
        let mut prefs = Preferences::default();
        prefs.appearance.theme = theme.as_str().into();
        prefs.system_transparency = false;
        let skin = prefs.resolve_skin(None);
        if !matches!(skin.surface_taskbar, SurfaceMaterial::Solid { color } if color[3] == 255) {
            opaque_errors.push(format!("{}:taskbar_not_opaque_solid", theme.as_str()));
        }
        if !matches!(skin.surface_card, SurfaceMaterial::Solid { color } if color[3] == 255) {
            opaque_errors.push(format!("{}:card_not_opaque_solid", theme.as_str()));
        }
        if skin.colors.surface[3] != 255
            || skin.colors.card[3] != 255
            || skin.colors.popover[3] != 255
        {
            opaque_errors.push(format!("{}:color_alpha_not_255", theme.as_str()));
        }
        if skin.bloom.enabled {
            opaque_errors.push(format!("{}:bloom_enabled", theme.as_str()));
        }
        let bar = ctx.render_bar(&prefs, &BarSpec::no_media())?;
        let center_idx = ((bar.size_px[1] / 2) * bar.size_px[0] + bar.size_px[0] / 2) as usize * 4;
        if let Some(&alpha) = bar.pixels.get(center_idx + 3)
            && alpha != 255
        {
            opaque_errors.push(format!("{}:rendered_alpha={alpha}!=255", theme.as_str()));
        }
    }
    if !opaque_errors.is_empty() {
        ctx.summary.a11y_failures.push(format!(
            "transparency_off_solid_alpha_255:{}",
            opaque_errors.join(",")
        ));
    }

    // 3) 无媒体空态 MusicNote 图标在三套内置皮肤下均可栅格化且与底色对比可辨。
    ctx.summary.a11y_checks += 1;
    let mut note_errors = Vec::new();
    for theme in BuiltinSkinId::ALL {
        let skin = Skin::builtin(theme);
        let icon_color = IconButton::icon_color(&skin, false, false, false);
        let icon_img = ctx.render_icon_only(&skin, IconId::MusicNote, 36, icon_color)?;
        let opaque_fg_px = icon_img
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 32)
            .count();
        if opaque_fg_px == 0 {
            note_errors.push(format!("{}:zero_foreground_pixels", theme.as_str()));
        }
        let bg = composite_over(skin.colors.surface, skin.colors.background);
        let ratio = contrast_ratio(icon_color, bg);
        if ratio < MIN_ICON_A11Y_CONTRAST {
            note_errors.push(format!(
                "{}:contrast={ratio:.2}<{MIN_ICON_A11Y_CONTRAST:.1}",
                theme.as_str()
            ));
        }
    }
    if !note_errors.is_empty() {
        ctx.summary.a11y_failures.push(format!(
            "no_media_music_note_visible:{}",
            note_errors.join(",")
        ));
    }

    // 4) 栏外悬停控制条：普通皮肤透明无底壳（外边距透明）且自适应墨色对壁纸对比度 >= 3.0；
    //    高对比度皮肤原样透传并保留不透明外壳。
    ctx.summary.a11y_checks += 1;
    let mut hover_errors = Vec::new();
    let dark_bg = Skin::builtin(BuiltinSkinId::DarkFrosted).colors.background;
    let light_bg = Skin::builtin(BuiltinSkinId::LightMinimal).colors.popover;
    let hover_caps = HoverCapabilities {
        playing: true,
        can_previous: true,
        can_play_pause: true,
        can_next: true,
        show_queue: true,
        pending_output: false,
        pending_input: false,
        pending_volume: false,
    };
    for theme in [BuiltinSkinId::DarkFrosted, BuiltinSkinId::LightMinimal] {
        let base_skin = Skin::builtin(theme);
        for (sampled_is_light, bg) in [(false, dark_bg), (true, light_bg)] {
            let adapted = resolve_adaptive_hover_skin(&base_skin, Some(sampled_is_light));
            let ratio = contrast_ratio(adapted.colors.foreground, bg);
            if ratio < MIN_ICON_A11Y_CONTRAST {
                hover_errors.push(format!(
                    "{}:light={sampled_is_light}:contrast={ratio:.2}<{MIN_ICON_A11Y_CONTRAST:.1}",
                    theme.as_str()
                ));
            }
            let rendered = ctx.render_hover_bar(&adapted, hover_caps)?;
            if non_transparent_px(&rendered) == 0 {
                hover_errors.push(format!(
                    "{}:light={sampled_is_light}:zero_icon_pixels",
                    theme.as_str()
                ));
            }
            // 采样首按钮水平中心正上方 2 DIP（外边距区域，避开圆角、图标与分隔线）。
            let probe_x = ((adapted.controls.toolbar_padding_x_dip
                + adapted.controls.toolbar_button_dip * 0.5)
                * EXPORT_SCALE)
                .round() as usize;
            let probe_y = (2.0 * EXPORT_SCALE).round() as usize;
            let alpha = rendered
                .pixels
                .get((probe_y * rendered.size_px[0] as usize + probe_x) * 4 + 3)
                .copied()
                .unwrap_or(u8::MAX);
            if alpha != 0 {
                hover_errors.push(format!(
                    "{}:light={sampled_is_light}:shell_not_transparent:alpha={alpha}",
                    theme.as_str()
                ));
            }
        }
    }
    let hc_adapted = resolve_adaptive_hover_skin(&hc_skin, Some(true));
    if hc_adapted != hc_skin {
        hover_errors.push("high_contrast_mutated".to_owned());
    }
    let hc_rendered = ctx.render_hover_bar(&hc_adapted, hover_caps)?;
    let hc_probe_x = ((hc_adapted.controls.toolbar_padding_x_dip
        + hc_adapted.controls.toolbar_button_dip * 0.5)
        * EXPORT_SCALE)
        .round() as usize;
    let hc_probe_y = (2.0 * EXPORT_SCALE).round() as usize;
    let hc_alpha = hc_rendered
        .pixels
        .get((hc_probe_y * hc_rendered.size_px[0] as usize + hc_probe_x) * 4 + 3)
        .copied()
        .unwrap_or(0);
    if hc_alpha != 255 {
        hover_errors.push(format!("high_contrast_shell_not_opaque:alpha={hc_alpha}"));
    }
    if !hover_errors.is_empty() {
        ctx.summary.a11y_failures.push(format!(
            "hover_bar_transparent_adaptive_contrast:{}",
            hover_errors.join(",")
        ));
    }

    Ok(())
}

fn composite_over(fg: [u8; 4], bg: [u8; 4]) -> [u8; 4] {
    let a = f32::from(fg[3]) / 255.0;
    let inv = 1.0 - a;
    let blend = |f: u8, b: u8| {
        (f32::from(f) * a + f32::from(b) * inv)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [
        blend(fg[0], bg[0]),
        blend(fg[1], bg[1]),
        blend(fg[2], bg[2]),
        255,
    ]
}

fn build_song(title: &str, artist: &str, has_cover: bool) -> Arc<Song> {
    let session = MediaSession {
        key: "acceptance-gate".into(),
        source_id: "acceptance".into(),
        generation: 1,
        playback: Playback::Playing,
        track: Some(Track {
            title: title.into(),
            artist: artist.into(),
            album: "Acceptance Fixture".into(),
            artwork_available: has_cover,
            is_video: false,
            source_track_id: None,
            netease_metadata_origin: None,
        }),
        timeline: Some(Timeline {
            start_ms: 0,
            end_ms: 180_000,
            position_ms: FROZEN_EXPORT_PLAYBACK_MS as i64,
            updated_at_unix_ms: None,
        }),
        commands: vec![
            MediaAction::Previous,
            MediaAction::Play,
            MediaAction::Pause,
            MediaAction::Next,
        ],
    };
    Arc::new(Song::new("acceptance", 1, &session))
}

fn traditional_lyrics_fixture() -> LyricsDocument {
    LyricsDocument {
        format: Format::Yrc,
        content: LyricsContent::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3800,
                text: "霧隱細線與陽".into(),
                translation: Some("Mist hides the fine lines and sunlight".into()),
                romanization: Some("Wu yin xi xian yu yang".into()),
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 3800,
                end_ms: 8800,
                text: "無風飛過溫柔邊際".into(),
                translation: Some("Weightless wind drifts across the gentle edge".into()),
                romanization: Some("Wu feng fei guo wen rou bian ji".into()),
                words: vec![
                    Word {
                        start_ms: 3800,
                        end_ms: 5200,
                        text: "無風".into(),
                    },
                    Word {
                        start_ms: 5200,
                        end_ms: 6600,
                        text: "飛過".into(),
                    },
                    Word {
                        start_ms: 6600,
                        end_ms: 7600,
                        text: "溫柔".into(),
                    },
                    Word {
                        start_ms: 7600,
                        end_ms: 8800,
                        text: "邊際".into(),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 8800,
                end_ms: 13800,
                text: "愛會擁抱遙葉".into(),
                translation: Some("Love embraces the distant leaves".into()),
                romanization: Some("Ai hui yong bao yao ye".into()),
                words: vec![],
                is_background: false,
            },
        ],
    }
}

fn long_lyrics_fixture() -> LyricsDocument {
    LyricsDocument {
        format: Format::Yrc,
        content: LyricsContent::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 1200,
                text: "夜色漸漸覆蓋靜謐海岸".into(),
                translation: Some("Night slowly covers the quiet coastline".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 1200,
                end_ms: 2400,
                text: "潮聲在窗沿輕聲迴盪".into(),
                translation: Some("Tidal echoes whisper along the window".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 2400,
                end_ms: 3600,
                text: "燈火在遠處連成星河".into(),
                translation: Some("Distant lights connect into a river of stars".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 3600,
                end_ms: 4800,
                text: "霧隱細線與陽".into(),
                translation: Some("Mist hides the fine lines and sunlight".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 4800,
                end_ms: 6400,
                text: "無風飛過溫柔邊際".into(),
                translation: Some("Weightless wind drifts across the gentle edge".into()),
                romanization: None,
                words: vec![
                    Word {
                        start_ms: 4800,
                        end_ms: 5300,
                        text: "無風".into(),
                    },
                    Word {
                        start_ms: 5300,
                        end_ms: 5900,
                        text: "飛過".into(),
                    },
                    Word {
                        start_ms: 5900,
                        end_ms: 6400,
                        text: "溫柔邊際".into(),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 6400,
                end_ms: 7800,
                text: "愛會擁抱遙葉".into(),
                translation: Some("Love embraces the distant leaves".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 7800,
                end_ms: 9200,
                text: "時間在旋律裡緩緩展開".into(),
                translation: Some("Time gently unfolds inside the melody".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 9200,
                end_ms: 10600,
                text: "我們沿著星軌繼續航行".into(),
                translation: Some("We keep sailing along the starlight trail".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 10600,
                end_ms: 12000,
                text: "直到天邊透出第一道晨光".into(),
                translation: Some("Until dawn breaks across the far horizon".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
        ],
    }
}

fn metrics_fixture() -> Vec<MetricSample> {
    vec![
        MetricSample {
            kind: MetricItemKind::Cpu,
            label: "CPU",
            value_text: "42%".into(),
            ratio: 0.42,
            history: vec![0.24, 0.30, 0.38, 0.35, 0.48, 0.44, 0.42],
        },
        MetricSample {
            kind: MetricItemKind::Memory,
            label: "MEM",
            value_text: "64%".into(),
            ratio: 0.64,
            history: vec![0.58, 0.60, 0.62, 0.61, 0.63, 0.65, 0.64],
        },
        MetricSample {
            kind: MetricItemKind::Gpu,
            label: "GPU",
            value_text: "28%".into(),
            ratio: 0.28,
            history: vec![0.18, 0.22, 0.31, 0.26, 0.34, 0.29, 0.28],
        },
        MetricSample {
            kind: MetricItemKind::ProcessMemory,
            label: "APP",
            value_text: "1.2G".into(),
            ratio: 0.36,
            history: vec![0.31, 0.33, 0.34, 0.35, 0.35, 0.36, 0.36],
        },
        MetricSample {
            kind: MetricItemKind::Network,
            label: "NET",
            value_text: "4.8M".into(),
            ratio: 0.52,
            history: vec![0.15, 0.42, 0.68, 0.39, 0.55, 0.48, 0.52],
        },
    ]
}

const fn map_metric_kind(kind: MetricKind) -> MetricItemKind {
    match kind {
        MetricKind::Cpu => MetricItemKind::Cpu,
        MetricKind::Memory => MetricItemKind::Memory,
        MetricKind::Gpu => MetricItemKind::Gpu,
        MetricKind::ProcessMemory => MetricItemKind::ProcessMemory,
        MetricKind::Network => MetricItemKind::Network,
    }
}

fn non_transparent_px(img: &RenderedImage) -> usize {
    img.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] > 8)
        .count()
}

/// 统计指定像素 ROI 内存在有效差异（至少 `min_px_per_row` 像素差值超过 `CHANNEL_TOL`）的水平扫描行数。
fn lit_scanline_rows_in_roi(
    a: &RenderedImage,
    b: &RenderedImage,
    roi: [u32; 4],
    min_px_per_row: usize,
) -> usize {
    if a.size_px != b.size_px {
        return 0;
    }
    let [w, h] = a.size_px;
    let Some(expected_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return 0;
    };
    if a.pixels.len() != expected_len || b.pixels.len() != expected_len {
        return 0;
    }
    let x0 = roi[0].min(w);
    let y0 = roi[1].min(h);
    let x1 = x0.saturating_add(roi[2]).min(w);
    let y1 = y0.saturating_add(roi[3]).min(h);
    let row_bytes = w as usize * 4;
    let mut lit_rows = 0usize;
    for y in y0..y1 {
        let row_start = y as usize * row_bytes;
        let mut row_diff = 0usize;
        for x in x0..x1 {
            let idx = row_start + x as usize * 4;
            let pa = &a.pixels[idx..idx + 4];
            let pb = &b.pixels[idx..idx + 4];
            if pa[0].abs_diff(pb[0]) > CHANNEL_TOL
                || pa[1].abs_diff(pb[1]) > CHANNEL_TOL
                || pa[2].abs_diff(pb[2]) > CHANNEL_TOL
                || pa[3].abs_diff(pb[3]) > CHANNEL_TOL
            {
                row_diff += 1;
                if row_diff >= min_px_per_row {
                    lit_rows += 1;
                    break;
                }
            }
        }
    }
    lit_rows
}

fn deterministic_spectrum(bands: usize, phase: f32) -> Vec<f32> {
    (0..bands)
        .map(|i| {
            let u = i as f32 / bands.max(1) as f32;
            (0.16
                + 0.72
                    * (u * std::f32::consts::PI).sin()
                    * (0.58 + 0.42 * (i as f32 * 0.85 + phase).sin()))
            .clamp(0.08, 0.96)
        })
        .collect()
}

/// 统计直通 RGBA8 缓冲区在指定 ROI（`[x, y, w, h]`）内任一通道差值超过 `channel_tol` 的像素数量。
fn pixel_diff_count(
    a: &[u8],
    b: &[u8],
    size_px: [u32; 2],
    roi: Option<[u32; 4]>,
    channel_tol: u8,
) -> usize {
    let [w, h] = size_px;
    let Some(expected_len) = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return usize::MAX;
    };
    if a.len() != expected_len || b.len() != expected_len {
        return usize::MAX;
    }

    let (x0, y0, x1, y1) = match roi {
        None => (0, 0, w, h),
        Some([rx, ry, rw, rh]) => {
            let x0 = rx.min(w);
            let y0 = ry.min(h);
            let x1 = x0.saturating_add(rw).min(w);
            let y1 = y0.saturating_add(rh).min(h);
            (x0, y0, x1, y1)
        }
    };

    let row_bytes = w as usize * 4;
    let mut diff = 0usize;
    for y in y0..y1 {
        let row_start = y as usize * row_bytes;
        for x in x0..x1 {
            let idx = row_start + x as usize * 4;
            let pa = &a[idx..idx + 4];
            let pb = &b[idx..idx + 4];
            if pa[0].abs_diff(pb[0]) > channel_tol
                || pa[1].abs_diff(pb[1]) > channel_tol
                || pa[2].abs_diff(pb[2]) > channel_tol
                || pa[3].abs_diff(pb[3]) > channel_tol
            {
                diff += 1;
            }
        }
    }
    diff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_diff_count_respects_roi_tolerance_and_mismatch() {
        let size = [4, 3];
        let mut a = vec![10u8; 4 * 3 * 4];
        let mut b = a.clone();

        // 相同缓冲区：差值为 0。
        assert_eq!(pixel_diff_count(&a, &b, size, None, 0), 0);

        // 位于 (1, 1) 处 R 通道相差 2；位于 (3, 2) 处 A 通道相差 5。
        let p1 = (4 + 1) * 4;
        b[p1] = 12;
        let p2 = (2 * 4 + 3) * 4 + 3;
        b[p2] = 15;

        assert_eq!(pixel_diff_count(&a, &b, size, None, 0), 2);
        assert_eq!(pixel_diff_count(&a, &b, size, None, 1), 2);
        assert_eq!(pixel_diff_count(&a, &b, size, None, 2), 1);
        assert_eq!(pixel_diff_count(&a, &b, size, None, 5), 0);

        // ROI 仅覆盖 (1, 1) 及其右侧一格：应仅捕获 p1。
        assert_eq!(pixel_diff_count(&a, &b, size, Some([1, 1, 2, 1]), 1), 1);
        // ROI 越界应安全夹取而不 panic。
        assert_eq!(pixel_diff_count(&a, &b, size, Some([3, 2, 10, 10]), 2), 1);
        assert_eq!(pixel_diff_count(&a, &b, size, Some([10, 10, 2, 2]), 0), 0);

        // 长度不匹配返回 usize::MAX 防止静默通过。
        a.pop();
        assert_eq!(pixel_diff_count(&a, &b, size, None, 0), usize::MAX);
    }

    #[test]
    fn wcag_contrast_ratio_matches_reference_bounds() {
        let black = [0, 0, 0, 255];
        let white = [255, 255, 255, 255];
        let max_ratio = contrast_ratio(black, white);
        assert!(
            (max_ratio - 21.0).abs() < 0.01,
            "expected 21.0, got {max_ratio}"
        );
        assert!((contrast_ratio(white, black) - max_ratio).abs() < f64::EPSILON);
        assert!((contrast_ratio(black, black) - 1.0).abs() < f64::EPSILON);
        assert!((contrast_ratio([12, 34, 56, 255], [12, 34, 56, 0]) - 1.0).abs() < f64::EPSILON);
        assert!(contrast_ratio([230, 230, 230, 255], black) >= MIN_HC_CONTRAST);
    }

    #[test]
    fn gate_summary_is_ok_only_when_all_failure_lists_are_empty() {
        let mut s = GateSummary::default();
        assert!(s.is_ok());

        s.dead_toggles.push("dead_toggle:x".into());
        assert!(!s.is_ok());
        s.dead_toggles.clear();

        s.determinism_failures.push("determinism:y".into());
        assert!(!s.is_ok());
        s.determinism_failures.clear();

        s.a11y_failures.push("a11y:z".into());
        assert!(!s.is_ok());
    }
}
