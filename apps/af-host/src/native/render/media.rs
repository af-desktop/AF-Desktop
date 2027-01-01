use std::{sync::Arc, time::Duration};

use af_contract::settings::{
    BlurredCoverStyle, CoverHoverMode, CoverProgressMode, MetricsLayoutMode, MetricsVisualStyle,
    SpectrumColorMode as SettingSpectrumColorMode, SpectrumStyle, SurfaceMode, TextAlignMode,
    TextLayoutMode,
};
use af_motion::MotionPolicy;
use af_render::{
    Blend, Color, Effect, EffectSource, FontFamily, FontSystem, Frame, Gradient, Image, Layer,
    Paint, Rect as DipRect, ShaderEffect, with_alpha,
};
use af_skin::{IconId, Skin, SurfaceMaterial};
use af_widgets::{
    ButtonMotion, CoverBox, CoverFit, IconButton, LyricView, MarqueeState, MarqueeTrackText,
    MetricDisplayStyle, MetricLayout, MetricSample, MetricsView, SpectrumColorMode, SpectrumKind,
    SpectrumOrientation, SpectrumView, TaskbarTimerView, TrackAlign, TrackLayoutMode,
    draw_cover_progress_fill_adaptive, draw_cover_progress_line_adaptive, draw_hover_off_overlay,
    draw_no_media_note, draw_pause_scrim, measure_text_width_dip, resolve_timer_display,
    timer_status_color,
};

use super::Visible;
use crate::native::{
    controls::{HitZone, Icon},
    gpu_context::{LayeredSurface, PresentOutcome, SharedGpuContext},
    media::{COVER_SIZE, DecodedCover, Song},
    preferences::{Preferences, effective_cover_hover_mode},
    quick_launch,
};
use crate::presentation::Rect;

use af_audio::spectrum::MAX_BANDS as MAX_SPECTRUM_BANDS;

const COMPACT_COVER_SCALE: f32 = 0.8;
const HOVER_OFF_COVER_SCALE: f32 = 1.1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum EditEdge {
    Left,
    Right,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct EditVisualState {
    pub dragging: bool,
    pub valid: bool,
    pub active_edge: Option<EditEdge>,
    pub insertion_px: Option<i32>,
    pub hud_text: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::native) struct BlockVisualOffsets {
    pub cover: (i32, i32),
    pub text: (i32, i32),
    pub spectrum: (i32, i32),
    pub metrics: (i32, i32),
    pub timer: (i32, i32),
    pub playback: (i32, i32),
    pub quick_launch: (i32, i32),
    pub lyrics: (i32, i32),
}

impl BlockVisualOffsets {
    #[allow(dead_code)]
    pub(in crate::native) const fn is_zero(self) -> bool {
        self.cover.0 == 0
            && self.cover.1 == 0
            && self.text.0 == 0
            && self.text.1 == 0
            && self.spectrum.0 == 0
            && self.spectrum.1 == 0
            && self.metrics.0 == 0
            && self.metrics.1 == 0
            && self.timer.0 == 0
            && self.timer.1 == 0
            && self.playback.0 == 0
            && self.playback.1 == 0
            && self.quick_launch.0 == 0
            && self.quick_launch.1 == 0
            && self.lyrics.0 == 0
            && self.lyrics.1 == 0
    }
}

const fn offset_rect(rect: Rect, off: (i32, i32)) -> Rect {
    Rect {
        x: rect.x.saturating_add(off.0),
        y: rect.y.saturating_add(off.1),
        w: rect.w,
        h: rect.h,
    }
}

pub(in crate::native) struct QuickLaunchRender<'a> {
    pub visual: &'a quick_launch::QuickLaunchVisualFrame,
    pub current_icon: Option<&'a quick_launch::ExtractedIcon>,
    pub outgoing_icon: Option<&'a quick_launch::ExtractedIcon>,
}

pub(in crate::native) struct MediaRenderState<'a> {
    pub skin: &'a Skin,
    pub metrics_skin: Option<&'a Skin>,
    pub timer_skin: Option<&'a Skin>,
    pub bg_luminance: Option<f64>,
    pub prefs: &'a Preferences,
    pub lyric_view: Option<&'a LyricView>,
    pub quick_launch: Option<QuickLaunchRender<'a>>,
    pub spectrum: Option<&'a [f32]>,
    pub spectrum_peaks: Option<&'a [f32]>,
    pub spectrum_wave_phase: f32,
    pub spectrum_onset_flux: f32,
    pub metrics: &'a [MetricSample],
    pub metric_cycle_index: usize,
    pub timer_snapshot: Option<&'a af_contract::timer::Snapshot>,
    pub timer_now_unix_ms: i64,
    pub marquee: &'a MarqueeState,
    pub measured_title_width_dip: Option<f32>,
    pub progress: Option<f32>,
    pub phase: f32,
    pub hovered_cover: bool,
    pub hovered_zone: HitZone,
    pub hover_zone_t: f32,
    pub media_presence_t: f32,
    pub cover_hover_zoom_t: f32,
    pub inline_blur_t: f32,
    pub hovered_inline_button: Option<usize>,
    pub pressed_inline_button: Option<usize>,
    pub hovered_button: Option<usize>,
    pub pressed_button: Option<usize>,
    pub edit_mode: bool,
    pub edit_visual: Option<&'a EditVisualState>,
}

fn icon_id(icon: Icon) -> IconId {
    match icon {
        Icon::Previous => IconId::Previous,
        Icon::Play => IconId::Play,
        Icon::Pause => IconId::Pause,
        Icon::Next => IconId::Next,
        Icon::OutputDevice => IconId::OutputDevice,
        Icon::InputDevice => IconId::InputDevice,
        Icon::ApplicationVolume => IconId::AppVolume,
        Icon::Queue => IconId::Queue,
        Icon::QuickLaunch => IconId::QuickLaunch,
    }
}

pub(in crate::native) struct Draw {
    cover: Option<(DecodedCover, u64, Image)>,
    ql_current: Option<(Arc<[u8]>, u64, Image)>,
    ql_outgoing: Option<(Arc<[u8]>, u64, Image)>,
    siri_shader: Option<(u64, ShaderEffect)>,
}

struct IslandResources {
    button_icons: Vec<(Option<Image>, f32, ButtonMotion, bool)>,
    cover_placeholder_img: Option<Image>,
    inline_icons: Vec<(Option<Image>, f32, ButtonMotion)>,
}

#[derive(Clone, Copy)]
struct IslandDrawOptions<'a> {
    standalone_widget: bool,
    is_hovered_island: bool,
    draw_edit_outline: bool,
    show_resize_handles: bool,
    edit_visual: Option<&'a EditVisualState>,
    block_offsets: BlockVisualOffsets,
}

const NO_MEDIA_HERO_NOTE_ICON_DIP: f32 = 21.0;

fn resolve_no_media_quick_launch_icon_dip(rect: DipRect, base_icon_dip: f32) -> f32 {
    let slot_short = rect.w.min(rect.h).max(1.0);
    let max_fit = (slot_short - 4.0).max(16.0).min(slot_short);
    NO_MEDIA_HERO_NOTE_ICON_DIP
        .max(base_icon_dip)
        .min(max_fit)
        .max(1.0)
}

fn rasterize_island_resources(
    gpu: &mut SharedGpuContext,
    visible: &Visible,
    state: &MediaRenderState<'_>,
    is_hovered_island: bool,
) -> IslandResources {
    let dpi = visible.frame.dpi.max(96);
    let scale = dpi as f32 / 96.0;
    let skin = state.skin;
    let mut button_icons: Vec<(Option<Image>, f32, ButtonMotion, bool)> =
        Vec::with_capacity(visible.frame.buttons.len());
    for (idx, button) in visible.frame.buttons.iter().enumerate() {
        let rect = DipRect::new(
            button.rect.x as f32 / scale,
            button.rect.y as f32 / scale,
            button.rect.w as f32 / scale,
            button.rect.h as f32 / scale,
        );
        let hovered = !state.edit_mode && is_hovered_island && state.hovered_button == Some(idx);
        let pressed = !state.edit_mode && is_hovered_island && state.pressed_button == Some(idx);
        let mut motion = ButtonMotion::new(MotionPolicy::Reduced);
        motion.step(hovered, pressed, 0.0);
        let primary = false;
        let base_icon_dip = skin
            .controls
            .button_icon_dip()
            .min(rect.w.min(rect.h))
            .max(1.0);
        let is_no_media_quick_launch = visible.song.is_none() && button.icon == Icon::QuickLaunch;
        let icon_dip = if is_no_media_quick_launch {
            resolve_no_media_quick_launch_icon_dip(rect, base_icon_dip)
        } else {
            base_icon_dip
        };
        let img = if is_no_media_quick_launch {
            let color = IconButton::icon_color(skin, false, false, false);
            let px = (icon_dip * scale).round().max(16.0) as u32;
            gpu.rasterize_icon(skin.icon_pack, IconId::MusicNote, px, color)
        } else {
            let color = IconButton::icon_color(skin, primary, false, button.action.is_none());
            let px = (icon_dip * scale).round().max(skin.spacing.md_dip) as u32;
            gpu.rasterize_icon(skin.icon_pack, icon_id(button.icon), px, color)
        };
        button_icons.push((img, icon_dip, motion, primary));
    }
    let cover_placeholder_img = visible.frame.cover.and_then(|cover_px| {
        let short_dip = (cover_px.w.min(cover_px.h) as f32 / scale).max(1.0);
        let px = (short_dip * 0.48 * scale).round().clamp(16.0, 96.0) as u32;
        gpu.rasterize_icon(
            skin.icon_pack,
            IconId::MusicNote,
            px,
            skin.colors.muted_foreground,
        )
    });
    let inline_icons: Vec<(Option<Image>, f32, ButtonMotion)> =
        if state.inline_blur_t > 0.001 && !visible.frame.inline_buttons.is_empty() {
            visible
                .frame
                .inline_buttons
                .iter()
                .enumerate()
                .map(|(idx, button)| {
                    let rect = DipRect::new(
                        button.rect.x as f32 / scale,
                        button.rect.y as f32 / scale,
                        button.rect.w as f32 / scale,
                        button.rect.h as f32 / scale,
                    );
                    let hovered = !state.edit_mode
                        && is_hovered_island
                        && state.hovered_inline_button == Some(idx);
                    let pressed = !state.edit_mode
                        && is_hovered_island
                        && state.pressed_inline_button == Some(idx);
                    let mut motion = ButtonMotion::new(MotionPolicy::Reduced);
                    motion.step(hovered, pressed, 0.0);
                    let icon_dip = skin
                        .controls
                        .button_icon_dip()
                        .min(rect.w.min(rect.h))
                        .max(1.0);
                    let color = IconButton::icon_color(skin, false, false, button.action.is_none());
                    let px = (icon_dip * scale).round().max(skin.spacing.md_dip) as u32;
                    let img = gpu.rasterize_icon(skin.icon_pack, icon_id(button.icon), px, color);
                    (img, icon_dip, motion)
                })
                .collect()
        } else {
            Vec::new()
        };
    IslandResources {
        button_icons,
        cover_placeholder_img,
        inline_icons,
    }
}

impl Draw {
    pub(in crate::native) fn new() -> Self {
        Self {
            cover: None,
            ql_current: None,
            ql_outgoing: None,
            siri_shader: None,
        }
    }

    #[allow(dead_code)]
    pub(in crate::native) fn present(
        &mut self,
        gpu: &mut SharedGpuContext,
        surface: &mut LayeredSurface,
        visible: &Visible,
        state: &MediaRenderState<'_>,
        hit_rects: &[Rect],
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, String> {
        self.present_multi(
            gpu,
            surface,
            Some(visible),
            &[],
            state,
            hit_rects,
            Some("main"),
            None,
            crate::native::host::TaskbarEditScope::MediaBar,
            fonts,
        )
    }

    #[allow(dead_code, clippy::too_many_arguments)]
    pub(in crate::native) fn present_multi(
        &mut self,
        gpu: &mut SharedGpuContext,
        surface: &mut LayeredSurface,
        main: Option<&Visible>,
        detached: &[(String, Visible)],
        state: &MediaRenderState<'_>,
        hit_rects: &[Rect],
        hovered_island_id: Option<&str>,
        active_edit_island: Option<&str>,
        edit_scope: crate::native::host::TaskbarEditScope,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, String> {
        self.present_multi_with_offsets(
            gpu,
            surface,
            main,
            detached,
            state,
            BlockVisualOffsets::default(),
            hit_rects,
            hovered_island_id,
            active_edit_island,
            edit_scope,
            fonts,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn present_multi_with_offsets(
        &mut self,
        gpu: &mut SharedGpuContext,
        surface: &mut LayeredSurface,
        main: Option<&Visible>,
        detached: &[(String, Visible)],
        state: &MediaRenderState<'_>,
        block_offsets: BlockVisualOffsets,
        hit_rects: &[Rect],
        hovered_island_id: Option<&str>,
        active_edit_island: Option<&str>,
        edit_scope: crate::native::host::TaskbarEditScope,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, String> {
        if main.is_none() && detached.is_empty() {
            let empty = Frame::new(96, Duration::ZERO);
            return gpu.present_layered(surface, &empty, &[], fonts);
        }
        let gpu_gen = gpu.generation();
        self.cover = None;
        let cover_source = main
            .and_then(|v| v.cover.as_ref())
            .or_else(|| detached.iter().find_map(|(_, v)| v.cover.as_ref()));
        let cover_image = cover_source
            .map(|cover| gpu.cover_image(cover))
            .transpose()?;
        sync_ql_icon_slot(
            &mut self.ql_current,
            gpu,
            state.quick_launch.as_ref().and_then(|ql| ql.current_icon),
        );
        sync_ql_icon_slot(
            &mut self.ql_outgoing,
            gpu,
            state.quick_launch.as_ref().and_then(|ql| ql.outgoing_icon),
        );

        let dpi = main
            .or_else(|| detached.first().map(|(_, v)| v))
            .map_or(96, |v| v.frame.dpi.max(96));
        let scale = dpi as f32 / 96.0;
        let skin = state.skin;

        let main_res = main.map(|visible| {
            rasterize_island_resources(gpu, visible, state, hovered_island_id == Some("main"))
        });
        let detached_res: Vec<IslandResources> = detached
            .iter()
            .map(|(id, visible)| {
                rasterize_island_resources(
                    gpu,
                    visible,
                    state,
                    hovered_island_id == Some(id.as_str()),
                )
            })
            .collect();

        if state.prefs.media_bar.spectrum_style == SpectrumStyle::SiriWave
            && self.siri_shader.as_ref().is_none_or(|(g, _)| *g != gpu_gen)
            && let Ok(shader) = gpu.siri_wave_shader()
        {
            self.siri_shader = Some((gpu_gen, shader));
        }

        let ql_current = self
            .ql_current
            .as_ref()
            .filter(|(_, g, _)| *g == gpu_gen)
            .map(|(_, _, img)| img);
        let ql_outgoing = self
            .ql_outgoing
            .as_ref()
            .filter(|(_, g, _)| *g == gpu_gen)
            .map(|(_, _, img)| img);
        let siri_shader = self
            .siri_shader
            .as_ref()
            .filter(|(g, _)| *g == gpu_gen)
            .map(|(_, shader)| shader);
        let any_timer = main.is_some_and(|v| v.frame.timer.is_some())
            || detached.iter().any(|(_, v)| v.frame.timer.is_some());
        let timer_display = any_timer
            .then(|| {
                state
                    .timer_snapshot
                    .map(|snapshot| resolve_timer_display(snapshot, state.timer_now_unix_ms))
            })
            .flatten();
        let timer_skin = state.timer_skin.unwrap_or(skin);
        let timer_icon_img = timer_display.as_ref().and_then(|display| {
            let px = (timer_skin.controls.secondary_icon_dip() * scale)
                .round()
                .clamp(12.0, 64.0) as u32;
            gpu.rasterize_icon(
                timer_skin.icon_pack,
                display.icon,
                px,
                timer_status_color(display, timer_skin),
            )
        });

        let phase_secs = if state.phase.is_finite() && state.phase > 0.0 {
            state.phase
        } else {
            0.0
        };
        let mut canvas = Frame::new(dpi, Duration::from_secs_f32(phase_secs));

        let edit_opts_for = |island_id: &str, visible: &Visible| {
            use crate::native::host::TaskbarEditScope;
            if !state.edit_mode {
                (false, None)
            } else {
                match edit_scope {
                    TaskbarEditScope::Timer => {
                        let is_timer = island_id == "timer"
                            || island_id == "detached-timer"
                            || visible.frame.timer.is_some();
                        if is_timer {
                            let visual = if active_edit_island.is_none()
                                || active_edit_island == Some(island_id)
                            {
                                state.edit_visual
                            } else {
                                None
                            };
                            (true, visual)
                        } else {
                            (false, None)
                        }
                    }
                    TaskbarEditScope::Metrics => {
                        let is_metrics = island_id == "metrics"
                            || island_id == "detached-metrics"
                            || visible.frame.metrics.is_some();
                        if is_metrics {
                            let visual = if active_edit_island.is_none()
                                || active_edit_island == Some(island_id)
                            {
                                state.edit_visual
                            } else {
                                None
                            };
                            (true, visual)
                        } else {
                            (false, None)
                        }
                    }
                    TaskbarEditScope::MediaBar => {
                        let is_active = active_edit_island == Some(island_id)
                            || (active_edit_island.is_none() && island_id == "main");
                        (true, is_active.then_some(state.edit_visual).flatten())
                    }
                }
            }
        };

        if let (Some(visible), Some(res)) = (main, main_res.as_ref()) {
            let (draw_edit_outline, edit_visual) = edit_opts_for("main", visible);
            let main_is_fixed_only = visible.frame.cover.is_none()
                && visible.frame.text.is_none()
                && visible.frame.lyrics.is_none()
                && visible.frame.spectrum.is_none()
                && visible.frame.buttons.is_empty()
                && (visible.frame.metrics.is_some() || visible.frame.timer.is_some());
            draw_island_into_frame(
                &mut canvas,
                visible,
                state,
                IslandDrawOptions {
                    standalone_widget: main_is_fixed_only,
                    is_hovered_island: hovered_island_id == Some("main"),
                    draw_edit_outline,
                    show_resize_handles: !main_is_fixed_only,
                    edit_visual,
                    block_offsets,
                },
                cover_image.as_ref(),
                res.cover_placeholder_img.as_ref(),
                timer_display.as_ref(),
                timer_icon_img.as_ref(),
                ql_current,
                ql_outgoing,
                siri_shader,
                &res.button_icons,
                &res.inline_icons,
                fonts,
            );
        }

        for ((id, visible), res) in detached.iter().zip(detached_res.iter()) {
            let is_media_detached = visible.frame.cover.is_some()
                || visible.frame.text.is_some()
                || visible.frame.lyrics.is_some()
                || visible.frame.spectrum.is_some()
                || visible
                    .frame
                    .buttons
                    .iter()
                    .any(|b| b.icon == Icon::QuickLaunch);
            let is_fixed_species = !is_media_detached
                && (visible.frame.metrics.is_some() || visible.frame.timer.is_some());
            let (draw_edit_outline, edit_visual) = edit_opts_for(id.as_str(), visible);
            draw_island_into_frame(
                &mut canvas,
                visible,
                state,
                IslandDrawOptions {
                    standalone_widget: !is_media_detached,
                    is_hovered_island: hovered_island_id == Some(id.as_str()),
                    draw_edit_outline,
                    show_resize_handles: !is_fixed_species,
                    edit_visual,
                    block_offsets: BlockVisualOffsets::default(),
                },
                cover_image.as_ref(),
                res.cover_placeholder_img.as_ref(),
                timer_display.as_ref(),
                timer_icon_img.as_ref(),
                ql_current,
                ql_outgoing,
                siri_shader,
                &res.button_icons,
                &res.inline_icons,
                fonts,
            );
        }

        gpu.present_layered(surface, &canvas, hit_rects, fonts)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn encode_offscreen(
        &mut self,
        renderer: &mut af_render::Renderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        visible: &Visible,
        state: &MediaRenderState<'_>,
        fonts: &mut FontSystem,
    ) -> Result<wgpu::CommandEncoder, String> {
        if let Some(cover) = &visible.cover {
            let needs_upload = self
                .cover
                .as_ref()
                .is_none_or(|(cached, cached_gen, _)| *cached_gen != 0 || !cached.ptr_eq(cover));
            if needs_upload {
                let image = renderer.image(device, queue, cover.size, &cover.pixels)?;
                self.cover = Some((cover.clone(), 0, image));
            }
        } else {
            self.cover = None;
        }
        sync_ql_icon_slot_offscreen(
            &mut self.ql_current,
            renderer,
            device,
            queue,
            state.quick_launch.as_ref().and_then(|ql| ql.current_icon),
        );
        sync_ql_icon_slot_offscreen(
            &mut self.ql_outgoing,
            renderer,
            device,
            queue,
            state.quick_launch.as_ref().and_then(|ql| ql.outgoing_icon),
        );

        let dpi = visible.frame.dpi.max(96);
        let scale = dpi as f32 / 96.0;
        let skin = state.skin;
        let mut button_icons: Vec<(Option<Image>, f32, ButtonMotion, bool)> =
            Vec::with_capacity(visible.frame.buttons.len());
        for (idx, button) in visible.frame.buttons.iter().enumerate() {
            let rect = DipRect::new(
                button.rect.x as f32 / scale,
                button.rect.y as f32 / scale,
                button.rect.w as f32 / scale,
                button.rect.h as f32 / scale,
            );
            let hovered = !state.edit_mode && state.hovered_button == Some(idx);
            let pressed = !state.edit_mode && state.pressed_button == Some(idx);
            let mut motion = ButtonMotion::new(MotionPolicy::Reduced);
            motion.step(hovered, pressed, 0.0);
            let primary = false;
            let base_icon_dip = skin
                .controls
                .button_icon_dip()
                .min(rect.w.min(rect.h))
                .max(1.0);
            let is_no_media_quick_launch =
                visible.song.is_none() && button.icon == Icon::QuickLaunch;
            let icon_dip = if is_no_media_quick_launch {
                resolve_no_media_quick_launch_icon_dip(rect, base_icon_dip)
            } else {
                base_icon_dip
            };
            let (id, color, px) = if is_no_media_quick_launch {
                (
                    IconId::MusicNote,
                    IconButton::icon_color(skin, false, false, false),
                    (icon_dip * scale).round().max(16.0) as u32,
                )
            } else {
                (
                    icon_id(button.icon),
                    IconButton::icon_color(skin, primary, false, button.action.is_none()),
                    (icon_dip * scale).round().max(skin.spacing.md_dip) as u32,
                )
            };
            let svg = af_skin::resolve_icon_svg(skin.icon_pack, id, None);
            let img = renderer
                .svg_tinted(device, queue, [px, px], svg.as_bytes(), color)
                .ok();
            button_icons.push((img, icon_dip, motion, primary));
        }
        let cover_placeholder_img = visible.frame.cover.and_then(|cover_px| {
            let short_dip = (cover_px.w.min(cover_px.h) as f32 / scale).max(1.0);
            let px = (short_dip * 0.48 * scale).round().clamp(16.0, 96.0) as u32;
            let svg = af_skin::resolve_icon_svg(skin.icon_pack, IconId::MusicNote, None);
            renderer
                .svg_tinted(
                    device,
                    queue,
                    [px, px],
                    svg.as_bytes(),
                    skin.colors.muted_foreground,
                )
                .ok()
        });
        let timer_display = visible.frame.timer.and_then(|_| {
            state
                .timer_snapshot
                .map(|snapshot| resolve_timer_display(snapshot, state.timer_now_unix_ms))
        });
        let timer_icon_img = timer_display.as_ref().and_then(|display| {
            let px = (skin.controls.secondary_icon_dip() * scale)
                .round()
                .clamp(12.0, 64.0) as u32;
            let svg = af_skin::resolve_icon_svg(skin.icon_pack, display.icon, None);
            renderer
                .svg_tinted(
                    device,
                    queue,
                    [px, px],
                    svg.as_bytes(),
                    timer_status_color(display, skin),
                )
                .ok()
        });
        let inline_icons: Vec<(Option<Image>, f32, ButtonMotion)> = if state.inline_blur_t > 0.001
            && !visible.frame.inline_buttons.is_empty()
        {
            visible
                .frame
                .inline_buttons
                .iter()
                .enumerate()
                .map(|(idx, button)| {
                    let rect = DipRect::new(
                        button.rect.x as f32 / scale,
                        button.rect.y as f32 / scale,
                        button.rect.w as f32 / scale,
                        button.rect.h as f32 / scale,
                    );
                    let hovered = !state.edit_mode && state.hovered_inline_button == Some(idx);
                    let pressed = !state.edit_mode && state.pressed_inline_button == Some(idx);
                    let mut motion = ButtonMotion::new(MotionPolicy::Reduced);
                    motion.step(hovered, pressed, 0.0);
                    let icon_dip = skin
                        .controls
                        .button_icon_dip()
                        .min(rect.w.min(rect.h))
                        .max(1.0);
                    let color = IconButton::icon_color(skin, false, false, button.action.is_none());
                    let px = (icon_dip * scale).round().max(skin.spacing.md_dip) as u32;
                    let svg = af_skin::resolve_icon_svg(skin.icon_pack, icon_id(button.icon), None);
                    let img = renderer
                        .svg_tinted(device, queue, [px, px], svg.as_bytes(), color)
                        .ok();
                    (img, icon_dip, motion)
                })
                .collect()
        } else {
            Vec::new()
        };

        if state.prefs.media_bar.spectrum_style == SpectrumStyle::SiriWave
            && self.siri_shader.as_ref().is_none_or(|(g, _)| *g != 0)
            && let Ok(shader) =
                af_render::block_on(ShaderEffect::compile(device, af_widgets::SIRI_WAVE_WGSL))
        {
            self.siri_shader = Some((0, shader));
        }

        let cover_image = self.cover.as_ref().map(|(_, _, image)| image);
        let ql_current = self.ql_current.as_ref().map(|(_, _, img)| img);
        let ql_outgoing = self.ql_outgoing.as_ref().map(|(_, _, img)| img);
        let siri_shader = self
            .siri_shader
            .as_ref()
            .filter(|(g, _)| *g == 0)
            .map(|(_, shader)| shader);
        let canvas = build_media_frame(
            visible,
            state,
            cover_image,
            cover_placeholder_img.as_ref(),
            timer_display.as_ref(),
            timer_icon_img.as_ref(),
            ql_current,
            ql_outgoing,
            siri_shader,
            &button_icons,
            &inline_icons,
            fonts,
        );
        renderer.encode(device, queue, target, &canvas, fonts)
    }
}

fn sync_ql_icon_slot_offscreen(
    slot: &mut Option<(Arc<[u8]>, u64, Image)>,
    renderer: &af_render::Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    incoming: Option<&quick_launch::ExtractedIcon>,
) {
    let Some(icon) = incoming else {
        *slot = None;
        return;
    };
    if slot
        .as_ref()
        .is_some_and(|(cached, g, _)| *g == 0 && Arc::ptr_eq(cached, &icon.pixels))
    {
        return;
    }
    *slot = renderer
        .image(device, queue, icon.size, &icon.pixels)
        .ok()
        .map(|image| (Arc::clone(&icon.pixels), 0, image));
}

#[allow(clippy::too_many_arguments)]
fn build_media_frame<'a>(
    visible: &'a Visible,
    state: &'a MediaRenderState<'a>,
    cover_image: Option<&'a Image>,
    cover_placeholder: Option<&'a Image>,
    timer_display: Option<&'a af_widgets::TimerDisplayData>,
    timer_icon: Option<&'a Image>,
    ql_current: Option<&'a Image>,
    ql_outgoing: Option<&'a Image>,
    siri_shader: Option<&'a ShaderEffect>,
    button_icons: &'a [(Option<Image>, f32, ButtonMotion, bool)],
    inline_icons: &'a [(Option<Image>, f32, ButtonMotion)],
    fonts: &mut FontSystem,
) -> Frame<'a> {
    let dpi = visible.frame.dpi.max(96);
    let phase_secs = if state.phase.is_finite() && state.phase > 0.0 {
        state.phase
    } else {
        0.0
    };
    let mut canvas = Frame::new(dpi, Duration::from_secs_f32(phase_secs));
    draw_island_into_frame(
        &mut canvas,
        visible,
        state,
        IslandDrawOptions {
            standalone_widget: false,
            is_hovered_island: true,
            draw_edit_outline: state.edit_mode,
            show_resize_handles: true,
            edit_visual: state.edit_visual,
            block_offsets: BlockVisualOffsets::default(),
        },
        cover_image,
        cover_placeholder,
        timer_display,
        timer_icon,
        ql_current,
        ql_outgoing,
        siri_shader,
        button_icons,
        inline_icons,
        fonts,
    );
    canvas
}

#[allow(clippy::too_many_arguments)]
fn draw_island_into_frame<'a>(
    canvas: &mut Frame<'a>,
    visible: &'a Visible,
    state: &'a MediaRenderState<'a>,
    opts: IslandDrawOptions<'a>,
    cover_image: Option<&'a Image>,
    cover_placeholder: Option<&'a Image>,
    timer_display: Option<&'a af_widgets::TimerDisplayData>,
    timer_icon: Option<&'a Image>,
    ql_current: Option<&'a Image>,
    ql_outgoing: Option<&'a Image>,
    siri_shader: Option<&'a ShaderEffect>,
    button_icons: &'a [(Option<Image>, f32, ButtonMotion, bool)],
    inline_icons: &'a [(Option<Image>, f32, ButtonMotion)],
    fonts: &mut FontSystem,
) {
    let skin = state.skin;
    let prefs = state.prefs;
    let dpi = visible.frame.dpi.max(96);
    let scale = dpi as f32 / 96.0;
    let to_dip = |rect: Rect| {
        DipRect::new(
            rect.x as f32 / scale,
            rect.y as f32 / scale,
            rect.w as f32 / scale,
            rect.h as f32 / scale,
        )
    };
    let body = to_dip(visible.frame.body);
    let body_radius = skin.radius.taskbar_dip.min(body.w.min(body.h) * 0.5);
    let cover_size = visible
        .cover
        .as_ref()
        .map_or([COVER_SIZE, COVER_SIZE], |c| c.size);

    let sans_family = FontFamily::Named(&skin.typography.sans_family);
    let text_weight = prefs.appearance.font_weight.clamp(100, 900);
    // `Preferences::resolve_skin` 已按 `text_scale_percent` 缩放 `skin.typography`，此处传 100 避免二次缩放。
    let measured_title_w = if prefs.media_bar.marquee_enabled
        && let Some(song) = &visible.song
    {
        if let Some(width) = state
            .measured_title_width_dip
            .filter(|w| w.is_finite() && *w > 0.0)
        {
            Some(width)
        } else {
            let title = song.title.lines().next().unwrap_or("");
            (!title.is_empty()).then(|| {
                measure_text_width_dip(
                    fonts,
                    title,
                    skin.typography.taskbar_primary_dip,
                    text_weight,
                    sans_family,
                )
            })
        }
    } else {
        None
    };

    let phase_secs = if state.phase.is_finite() && state.phase > 0.0 {
        state.phase
    } else {
        0.0
    };
    canvas.clip(None);
    let cover_seed = visible.cover.as_ref().and_then(|c| c.dominant_seed);
    let cover_luminance = visible.cover.as_ref().and_then(|c| c.average_luminance);
    let has_outer_frame = draw_material_stack(
        canvas,
        body,
        body_radius,
        skin,
        prefs,
        visible.song.is_some(),
        opts.standalone_widget,
        if opts.standalone_widget {
            None
        } else {
            cover_image
        },
        cover_size,
        cover_seed,
    );

    let presence = if opts.standalone_widget {
        1.0
    } else if state.media_presence_t.is_finite() {
        state.media_presence_t.clamp(0.0, 1.0)
    } else if visible.song.is_some() {
        1.0
    } else {
        0.0
    };
    let presence_transitioning = !opts.standalone_widget && presence > 0.001 && presence < 0.999;
    let (fg_opacity, fg_offset_y_dip) = if !presence_transitioning {
        (1.0_f32, 0.0_f32)
    } else if visible.song.is_some() {
        let ease = 1.0 - (1.0 - presence).powi(3);
        (ease, (1.0 - ease) * 3.0)
    } else {
        let idle_t = 1.0 - presence;
        let ease = 1.0 - (1.0 - idle_t).powi(3);
        (ease, -(1.0 - ease) * 3.0)
    };
    let to_fg_dip = |rect: Rect| {
        DipRect::new(
            rect.x as f32 / scale,
            rect.y as f32 / scale + fg_offset_y_dip,
            rect.w as f32 / scale,
            rect.h as f32 / scale,
        )
    };
    let eff_hovered_zone = if opts.is_hovered_island {
        state.hovered_zone
    } else {
        HitZone::None
    };
    let eff_hovered_cover = opts.is_hovered_island && state.hovered_cover;
    let eff_hovered_button = opts
        .is_hovered_island
        .then_some(state.hovered_button)
        .flatten();
    let eff_pressed_button = opts
        .is_hovered_island
        .then_some(state.pressed_button)
        .flatten();
    let hover_t = if state.edit_mode || !opts.is_hovered_island || !state.hover_zone_t.is_finite() {
        0.0
    } else {
        state.hover_zone_t.clamp(0.0, 1.0)
    };
    let mut sub_frame =
        presence_transitioning.then(|| Frame::new(dpi, Duration::from_secs_f32(phase_secs)));
    let mut deferred_cover_zoom: Option<(DipRect, f32)> = None;

    {
        let fg: &mut Frame<'a> = sub_frame.as_mut().unwrap_or(canvas);
        fg.clip(Some(body));

        if let Some(cover_px) = visible.frame.cover {
            let cover_dip = to_fg_dip(offset_rect(cover_px, opts.block_offsets.cover));
            let cover_zone_hovered = hover_t > 0.001 && eff_hovered_zone == HitZone::Cover;
            if cover_zone_hovered {
                draw_hover_block_plate(fg, cover_dip, skin.radius.md_dip, hover_t, false, skin);
            }
            deferred_cover_zoom = draw_cover(
                fg,
                body,
                body_radius,
                cover_dip,
                cover_image,
                cover_placeholder,
                cover_size,
                cover_luminance,
                visible.song.as_deref(),
                eff_hovered_cover,
                state,
                skin,
                prefs,
            );
            if cover_zone_hovered && skin.high_contrast {
                let r = skin.radius.md_dip.min(cover_dip.w.min(cover_dip.h) * 0.5);
                let border_alpha = (f32::from(skin.colors.border_focused[3]) * hover_t)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                fg.quad(
                    cover_dip,
                    r,
                    Paint::Outline {
                        color: with_alpha(skin.colors.border_focused, border_alpha),
                        width_dip: skin.radius.focus_border_width_dip,
                    },
                );
            }
            fg.clip(Some(body));
        }

        let shared_slot =
            visible.frame.text.is_some() && visible.frame.text == visible.frame.lyrics;
        if hover_t > 0.001
            && state.inline_blur_t <= 0.5
            && matches!(eff_hovered_zone, HitZone::Text | HitZone::Lyrics)
        {
            let plate_px = if eff_hovered_zone == HitZone::Lyrics {
                visible
                    .frame
                    .lyrics
                    .map(|r| {
                        let off = if shared_slot && opts.block_offsets.lyrics == (0, 0) {
                            opts.block_offsets.text
                        } else {
                            opts.block_offsets.lyrics
                        };
                        offset_rect(r, off)
                    })
                    .or_else(|| {
                        visible
                            .frame
                            .text
                            .map(|r| offset_rect(r, opts.block_offsets.text))
                    })
            } else {
                visible
                    .frame
                    .text
                    .map(|r| {
                        let off = if shared_slot && opts.block_offsets.text == (0, 0) {
                            opts.block_offsets.lyrics
                        } else {
                            opts.block_offsets.text
                        };
                        offset_rect(r, off)
                    })
                    .or_else(|| {
                        visible
                            .frame
                            .lyrics
                            .map(|r| offset_rect(r, opts.block_offsets.lyrics))
                    })
            };
            if let Some(r) = plate_px {
                draw_hover_block_plate(fg, to_fg_dip(r), skin.radius.md_dip, hover_t, false, skin);
            }
        }
        let text_v_pad = skin.spacing.xs_dip;
        let text_body_clip = DipRect::new(
            body.x,
            body.y - text_v_pad,
            body.w,
            body.h + text_v_pad * 2.0,
        );
        let drew_lyrics = if visible.frame.lyrics.is_some()
            && prefs.media_bar.lyrics_lines > 0
            && let Some(lyric_view) = state.lyric_view
        {
            fg.clip(Some(text_body_clip));
            lyric_view.paint(fg);
            true
        } else {
            false
        };

        if (!shared_slot || !drew_lyrics)
            && let (Some(text_px), Some(song)) = (visible.frame.text, &visible.song)
        {
            fg.clip(Some(text_body_clip));
            let rect = to_fg_dip(offset_rect(text_px, opts.block_offsets.text));
            let inset = skin.spacing.xxs_dip.min(rect.w * 0.08);
            let inner = DipRect::new(
                rect.x + inset,
                rect.y,
                (rect.w - inset * 2.0).max(0.0),
                rect.h,
            );
            let title = song.title.lines().next().unwrap_or("");
            let artist = song.artist.lines().next().unwrap_or("");
            let mut widget = MarqueeTrackText::new(inner, title, artist)
                .layout_mode(map_text_layout(prefs.media_bar.text_layout))
                .align(map_text_align(prefs.media_bar.text_align))
                .weight(text_weight)
                .scale_percent(100)
                .compact(true);
            if let Some(width) = measured_title_w {
                widget = widget.title_width(width);
            }
            widget.draw(fg, skin, state.marquee);
        }
        fg.clip(Some(body));

        if let (Some(spec_px), Some(bands)) = (visible.frame.spectrum, state.spectrum)
            && !bands.is_empty()
        {
            let rect = to_fg_dip(offset_rect(spec_px, opts.block_offsets.spectrum));
            // 垂直方向撑满整个任务栏可用高度（40 DIP 栏内达 37 DIP），仅留 1.5 DIP 抗锯齿护边。
            let (orientation, spec_rect) = if visible.frame.vertical {
                let pad_cross = 1.5_f32.min(rect.w * 0.06);
                (
                    SpectrumOrientation::Vertical,
                    DipRect::new(
                        rect.x + pad_cross,
                        rect.y,
                        (rect.w - pad_cross * 2.0).max(1.0),
                        rect.h,
                    ),
                )
            } else {
                let pad_cross = 1.5_f32.min(rect.h * 0.06);
                (
                    SpectrumOrientation::Horizontal,
                    DipRect::new(
                        rect.x,
                        rect.y + pad_cross,
                        rect.w,
                        (rect.h - pad_cross * 2.0).max(1.0),
                    ),
                )
            };
            let mut level_buf = [0.0_f32; MAX_SPECTRUM_BANDS];
            let count = scale_levels(bands, prefs.media_bar.spectrum_sensitivity, &mut level_buf);
            let mut peak_buf = [0.0_f32; MAX_SPECTRUM_BANDS];
            let peaks = state.spectrum_peaks.and_then(|raw| {
                let p_count =
                    scale_levels(raw, prefs.media_bar.spectrum_sensitivity, &mut peak_buf);
                (p_count > 0).then_some(&peak_buf[..p_count])
            });
            let playing = visible.song.as_ref().is_some_and(|song| song.playing);
            if hover_t > 0.001 && eff_hovered_zone == HitZone::Spectrum {
                draw_hover_block_plate(fg, rect, skin.radius.md_dip, hover_t, false, skin);
            }
            fg.clip(Some(spec_rect));
            SpectrumView::new(
                spec_rect,
                map_spectrum_style(prefs.media_bar.spectrum_style),
                &level_buf[..count],
                playing,
            )
            .color_mode(map_spectrum_color_mode(prefs.media_bar.spectrum_color_mode))
            .orientation(orientation)
            .peaks(peaks)
            .wave_phase(state.spectrum_wave_phase)
            .onset_flux(state.spectrum_onset_flux)
            .siri_shader(siri_shader)
            .draw(fg, skin);
            fg.clip(Some(body));
        }

        if let Some(metrics_px) = visible.frame.metrics
            && !state.metrics.is_empty()
        {
            let m_skin = state.metrics_skin.unwrap_or(skin);
            let rect = to_fg_dip(offset_rect(metrics_px, opts.block_offsets.metrics));
            if hover_t > 0.001 && eff_hovered_zone == HitZone::Metrics {
                draw_hover_block_plate(fg, rect, m_skin.radius.md_dip, hover_t, false, m_skin);
            }
            let outer_framed =
                opts.standalone_widget || has_outer_frame || prefs.appearance.taskbar_border;
            MetricsView::new(rect, state.metrics)
                .layout_mode(map_metrics_layout(prefs.metrics.mode))
                .style(map_metrics_style(prefs.metrics.style))
                .active_index(state.metric_cycle_index)
                .outer_framed(outer_framed)
                .bg_luminance(state.bg_luminance)
                .draw(fg, m_skin);
            fg.clip(Some(body));
        }

        if let Some(timer_px) = visible.frame.timer
            && let Some(display) = timer_display
        {
            let t_skin = state.timer_skin.unwrap_or(skin);
            let rect = to_fg_dip(offset_rect(timer_px, opts.block_offsets.timer));
            let ctrl_state = if !state.edit_mode && eff_hovered_zone == HitZone::Timer {
                af_skin::ControlState::Hover
            } else {
                af_skin::ControlState::Rest
            };
            TaskbarTimerView::new(rect, display)
                .state(ctrl_state)
                .tier(prefs.timer.size_tier)
                .icon_image(timer_icon)
                .vertical(visible.frame.vertical)
                .bg_luminance(state.bg_luminance)
                .draw(fg, t_skin);
            fg.clip(Some(body));
        }

        for (idx, (button, (icon_img, icon_dip, _motion, primary))) in visible
            .frame
            .buttons
            .iter()
            .zip(button_icons.iter())
            .enumerate()
        {
            let btn_off = if button.icon == Icon::QuickLaunch {
                opts.block_offsets.quick_launch
            } else {
                opts.block_offsets.playback
            };
            let rect = to_fg_dip(offset_rect(button.rect, btn_off));
            let btn_pressed = !state.edit_mode && eff_pressed_button == Some(idx);
            let btn_hover_t = if !state.edit_mode && eff_hovered_zone == HitZone::Button(idx) {
                hover_t
            } else if !state.edit_mode && eff_hovered_button == Some(idx) {
                1.0
            } else {
                0.0
            };
            if btn_hover_t > 0.001 {
                draw_hover_block_plate(
                    fg,
                    rect,
                    skin.radius.md_dip,
                    btn_hover_t,
                    btn_pressed,
                    skin,
                );
            }
            if visible.song.is_none() && button.icon == Icon::QuickLaunch {
                draw_quick_launch_slot(
                    fg,
                    body,
                    rect,
                    state.quick_launch.as_ref(),
                    ql_current,
                    ql_outgoing,
                    icon_img.as_ref(),
                    *icon_dip,
                    skin,
                );
            } else {
                let mut neutral_motion = ButtonMotion::new(MotionPolicy::Reduced);
                neutral_motion.step(false, btn_pressed, 0.0);
                IconButton::new(rect)
                    .icon(icon_img.as_ref(), *icon_dip)
                    .primary(*primary)
                    .disabled(button.action.is_none())
                    .motion(neutral_motion)
                    .draw(fg, skin);
            }
        }

        if state.inline_blur_t > 0.001
            && !visible.frame.inline_buttons.is_empty()
            && let Some(zone_px) = visible.frame.inline_zone
        {
            draw_inline_blur_overlay(
                fg,
                body,
                to_fg_dip(zone_px),
                scale,
                visible.frame.inline_buttons.as_slice(),
                inline_icons,
                state.inline_blur_t,
                skin,
                prefs,
            );
        }

        if prefs.media_bar.bottom_progress_bar
            && let Some(bp_px) = visible.frame.bottom_progress
        {
            draw_bottom_progress(
                fg,
                to_fg_dip(bp_px),
                state.progress,
                state.bg_luminance,
                skin,
            );
        }
    }

    if let Some(sub) = sub_frame {
        canvas.clip(Some(body));
        canvas.layer(
            Layer {
                bounds: body,
                opacity: fg_opacity,
                blend: Blend::Over,
            },
            sub,
            None,
        );
    }

    if let Some((popout_base_rect, popout_zoom_t)) = deferred_cover_zoom {
        canvas.clip(None);
        if presence_transitioning {
            let mut popout_frame = Frame::new(dpi, Duration::from_secs_f32(phase_secs));
            crate::native::hover_bar::draw_cover_zoom_popout(
                &mut popout_frame,
                popout_base_rect,
                cover_image,
                cover_placeholder,
                cover_size,
                popout_zoom_t,
                crate::native::hover_bar::TaskbarEdge::Bottom,
                skin,
            );
            let popout_bounds = DipRect::new(
                popout_base_rect.x - popout_base_rect.w,
                popout_base_rect.y - popout_base_rect.h * 2.0,
                popout_base_rect.w * 3.0,
                popout_base_rect.h * 3.0,
            );
            canvas.layer(
                Layer {
                    bounds: popout_bounds,
                    opacity: fg_opacity,
                    blend: Blend::Over,
                },
                popout_frame,
                None,
            );
        } else {
            crate::native::hover_bar::draw_cover_zoom_popout(
                canvas,
                popout_base_rect,
                cover_image,
                cover_placeholder,
                cover_size,
                popout_zoom_t,
                crate::native::hover_bar::TaskbarEdge::Bottom,
                skin,
            );
        }
        canvas.clip(Some(body));
    }

    if opts.draw_edit_outline {
        let outline_skin = if opts.standalone_widget && visible.frame.metrics.is_some() {
            state.metrics_skin.unwrap_or(skin)
        } else if opts.standalone_widget && visible.frame.timer.is_some() {
            state.timer_skin.unwrap_or(skin)
        } else {
            skin
        };
        canvas.clip(None);
        draw_edit_indicator(
            canvas,
            body,
            body_radius,
            scale,
            opts.show_resize_handles,
            opts.edit_visual,
            outline_skin,
        );
    }

    canvas.clip(None);
}

/// 任务栏全部可交互区域（封面、歌词/曲目、监控、按钮/快启音符）统一的克制语义悬停底板。
fn draw_hover_block_plate(
    canvas: &mut Frame<'_>,
    rect: DipRect,
    radius: f32,
    hover_t: f32,
    pressed: bool,
    skin: &Skin,
) {
    let t = hover_t.clamp(0.0, 1.0);
    if t <= 0.001 || rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    let r = radius.min(rect.w.min(rect.h) * 0.5).max(0.0);
    let style = skin.control_state_style(if pressed {
        af_skin::ControlState::Pressed
    } else {
        af_skin::ControlState::Hover
    });
    if let Some(fill) = style.fill {
        let fill_alpha = (f32::from(fill[3]) * t).round().clamp(0.0, 255.0) as u8;
        if fill_alpha > 0 {
            canvas.quad(rect, r, Paint::Solid(with_alpha(fill, fill_alpha)));
        }
    }
    if let Some(border) = style.border
        && style.border_width_dip > 0.0
    {
        let border_alpha = (f32::from(border[3]) * t).round().clamp(0.0, 255.0) as u8;
        if border_alpha > 0 {
            canvas.quad(
                rect,
                r,
                Paint::Outline {
                    color: with_alpha(border, border_alpha),
                    width_dip: style.border_width_dip,
                },
            );
        }
    }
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

#[allow(clippy::too_many_arguments)]
fn draw_material_stack<'a>(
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

    let mode = prefs.appearance.effective_surface_mode();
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
        let strength_factor =
            0.72 + (f32::from(prefs.appearance.frost_strength.min(100)) / 100.0) * 0.56;
        match prefs.appearance.blurred_cover_style {
            BlurredCoverStyle::AmbientMesh => {
                let blur_dip = 22.0_f32;
                let saturation = 1.55_f32;
                let opacity = (0.54 * 0.92 * strength_factor).clamp(0.20, 0.96);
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

                // 护眼可读蒙版：确保深浅 Win11 任务栏前景文字均高对比清晰可读。
                let scrim_color = if skin.is_dark {
                    let scrim_alpha = (0.34_f32 * 255.0).round().clamp(0.0, 255.0) as u8;
                    with_alpha(skin.colors.background, scrim_alpha)
                } else {
                    let scrim_alpha = ((0.34_f32 * 1.15).clamp(0.0, 0.85) * 255.0)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    with_alpha(skin.colors.card, scrim_alpha)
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
                let base_opacity = if skin.is_dark { 0.24_f32 } else { 0.16_f32 };
                let opacity = (base_opacity * strength_factor).clamp(0.08, 0.45);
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

                // 左侧封面主色微光晕。
                canvas.quad(
                    body,
                    radius,
                    Paint::Radial {
                        center: [0.08, 0.50],
                        radii: [0.38, 1.35],
                        stops: Gradient {
                            colors: [
                                with_alpha(accent_rgb, if skin.is_dark { 105 } else { 68 }),
                                with_alpha(accent_rgb, if skin.is_dark { 36 } else { 22 }),
                                with_alpha(accent_rgb, 0),
                            ],
                            middle: 0.48,
                        },
                    },
                );

                // 轻透玻璃纱层。
                let glass_veil = if skin.is_dark {
                    with_alpha(skin.colors.foreground, 9)
                } else {
                    with_alpha(skin.colors.card, 122)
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

#[allow(clippy::too_many_arguments)]
fn draw_cover<'a>(
    canvas: &mut Frame<'a>,
    body: DipRect,
    body_radius: f32,
    slot_rect: DipRect,
    cover_image: Option<&'a Image>,
    cover_placeholder: Option<&'a Image>,
    cover_size: [u32; 2],
    cover_luminance: Option<f64>,
    song: Option<&Song>,
    hovered_cover: bool,
    state: &MediaRenderState<'_>,
    skin: &Skin,
    prefs: &Preferences,
) -> Option<(DipRect, f32)> {
    let base_rect = if prefs.media_bar.cover_compact {
        scale_centered(slot_rect, COMPACT_COVER_SCALE)
    } else {
        slot_rect
    };
    let effective_hover = effective_cover_hover_mode(prefs.media_bar.cover_hover);
    let hover_off_active = hovered_cover
        && effective_hover == CoverHoverMode::Off
        && !state.edit_mode
        && song.is_some();
    let zoom_t = if effective_hover == CoverHoverMode::Zoom
        && !state.edit_mode
        && song.is_some()
        && state.cover_hover_zoom_t.is_finite()
    {
        state.cover_hover_zoom_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let hover_zoom_active = zoom_t > 0.001;
    // 同心圆角协调：依据封面距岛体边缘内距推导 `r_cover = (r_body - pad).max(4.0)`，避免左缘重影与割裂。
    let pad = (base_rect.x - body.x).max(base_rect.y - body.y).max(0.0);
    let radius = (body_radius - pad)
        .max(4.0)
        .min(skin.radius.md_dip)
        .min(base_rect.w.min(base_rect.h) * 0.5);
    let has_line_progress =
        state.progress.is_some() && prefs.media_bar.cover_progress == CoverProgressMode::Line;

    if hover_zoom_active {
        // 交由 `build_media_frame` 在合入 `sub_frame` 后解除 `body` 裁剪原地整框弹出放大。
        return Some((base_rect, zoom_t));
    }

    if hover_off_active {
        let zoomed_rect = scale_centered(base_rect, HOVER_OFF_COVER_SCALE);
        let mut content = Frame::new(canvas.dpi, canvas.time);
        CoverBox::new(zoomed_rect)
            .image(cover_image)
            .placeholder_icon(cover_placeholder)
            .source_size(cover_size)
            .fit(CoverFit::Contain)
            .radius(0.0)
            .show_border(false)
            .draw(&mut content, skin);
        let mut mask = Frame::new(canvas.dpi, canvas.time);
        mask.quad(
            base_rect,
            radius,
            Paint::Solid(with_alpha(skin.colors.foreground, 255)),
        );
        canvas.clip(Some(base_rect));
        canvas.layer(Layer::new(base_rect), content, Some(mask));
        if !has_line_progress {
            let border = if skin.high_contrast {
                skin.colors.border
            } else {
                with_alpha(skin.colors.border, skin.colors.border[3].max(32))
            };
            if border[3] > 0 && skin.radius.border_width_dip > 0.0 {
                canvas.quad(
                    base_rect,
                    radius,
                    Paint::Outline {
                        color: border,
                        width_dip: skin.radius.border_width_dip,
                    },
                );
            }
        }
        canvas.clip(Some(body));
    } else {
        CoverBox::new(base_rect)
            .image(cover_image)
            .placeholder_icon(cover_placeholder)
            .source_size(cover_size)
            .fit(CoverFit::Contain)
            .radius(radius)
            .show_border(!has_line_progress)
            .draw(canvas, skin);
    }

    let playing = song.is_some_and(|s| s.playing);
    if let Some(progress) = state.progress
        && prefs.media_bar.cover_progress == CoverProgressMode::Fill
    {
        draw_cover_progress_fill_adaptive(
            canvas,
            base_rect,
            radius,
            progress,
            playing,
            state.phase,
            cover_luminance,
            skin,
        );
    }

    if hover_off_active {
        draw_hover_off_overlay(canvas, base_rect, radius, playing, skin);
    } else if song.is_some() && cover_image.is_some() && !playing {
        draw_pause_scrim(canvas, base_rect, radius, skin);
    }

    if let Some(progress) = state.progress
        && prefs.media_bar.cover_progress == CoverProgressMode::Line
    {
        draw_cover_progress_line_adaptive(
            canvas,
            base_rect,
            radius,
            progress,
            prefs.media_bar.cover_compact,
            cover_luminance,
            skin,
        );
    }

    None
}

fn sync_ql_icon_slot(
    slot: &mut Option<(Arc<[u8]>, u64, Image)>,
    gpu: &SharedGpuContext,
    incoming: Option<&quick_launch::ExtractedIcon>,
) {
    let Some(icon) = incoming else {
        *slot = None;
        return;
    };
    let gpu_gen = gpu.generation();
    let same = slot.as_ref().is_some_and(|(cached, cached_gen, _)| {
        *cached_gen == gpu_gen && Arc::ptr_eq(cached, &icon.pixels)
    });
    if same {
        return;
    }
    *slot = gpu
        .upload_rgba(icon.size, &icon.pixels)
        .ok()
        .map(|image| (Arc::clone(&icon.pixels), gpu_gen, image));
}

#[allow(clippy::too_many_arguments)]
fn draw_quick_launch_slot<'a>(
    canvas: &mut Frame<'a>,
    body: DipRect,
    slot_rect: DipRect,
    ql: Option<&QuickLaunchRender<'a>>,
    current_img: Option<&'a Image>,
    outgoing_img: Option<&'a Image>,
    fallback_svg: Option<&'a Image>,
    fallback_dip: f32,
    skin: &Skin,
) {
    let Some(ql) = ql else {
        draw_no_media_note(canvas, slot_rect, fallback_svg, fallback_dip);
        return;
    };
    let visual = ql.visual;
    let scaled = scale_centered(slot_rect, visual.press_scale.clamp(0.9, 1.0));
    let hover_t = visual.hover_t.clamp(0.0, 1.0);

    // 尚未配置快启应用条目时，悬停底板已由统一 `draw_hover_block_plate` 绘制，此处仅绘锐利矢量音符。
    if visual.current_path.is_none() && visual.outgoing_path.is_none() {
        draw_no_media_note(canvas, scaled, fallback_svg, fallback_dip);
        return;
    }

    let note_alpha = 1.0 - hover_t;
    let icon_alpha = hover_t;

    canvas.clip(Some(slot_rect));

    if note_alpha >= 0.99 {
        draw_no_media_note(canvas, scaled, fallback_svg, fallback_dip);
    } else if note_alpha > 0.01 {
        let mut note_layer = Frame::new(canvas.dpi, canvas.time);
        draw_no_media_note(&mut note_layer, scaled, fallback_svg, fallback_dip);
        canvas.layer(
            Layer {
                bounds: slot_rect,
                opacity: note_alpha,
                blend: Blend::Over,
            },
            note_layer,
            None,
        );
    }

    if icon_alpha > 0.01 {
        let inset = skin.spacing.xs_dip.min(scaled.w.min(scaled.h) * 0.14);
        let icon_rect = DipRect::new(
            scaled.x + inset,
            scaled.y + inset,
            (scaled.w - inset * 2.0).max(1.0),
            (scaled.h - inset * 2.0).max(1.0),
        );
        let roll_t = visual.roll_t.clamp(0.0, 1.0);
        let rolling = visual.outgoing_path.is_some() && roll_t < 0.999;
        if rolling {
            let dir = if visual.roll_dir >= 0.0 { 1.0 } else { -1.0 };
            let shift = scaled.h * roll_t * dir;
            let out_rect = DipRect::new(icon_rect.x, icon_rect.y - shift, icon_rect.w, icon_rect.h);
            let in_rect = DipRect::new(
                icon_rect.x,
                icon_rect.y + scaled.h * dir - shift,
                icon_rect.w,
                icon_rect.h,
            );
            draw_ql_app_icon_item(
                canvas,
                slot_rect,
                out_rect,
                outgoing_img,
                fallback_svg,
                fallback_dip,
                icon_alpha * (1.0 - roll_t),
                skin,
            );
            draw_ql_app_icon_item(
                canvas,
                slot_rect,
                in_rect,
                current_img,
                fallback_svg,
                fallback_dip,
                icon_alpha * roll_t,
                skin,
            );
        } else {
            draw_ql_app_icon_item(
                canvas,
                slot_rect,
                icon_rect,
                current_img,
                fallback_svg,
                fallback_dip,
                icon_alpha,
                skin,
            );
        }
    }

    canvas.clip(Some(body));
}

#[allow(clippy::too_many_arguments)]
fn draw_ql_app_icon_item<'a>(
    canvas: &mut Frame<'a>,
    clip_bounds: DipRect,
    rect: DipRect,
    app_img: Option<&'a Image>,
    fallback_svg: Option<&'a Image>,
    fallback_dip: f32,
    opacity: f32,
    skin: &Skin,
) {
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha <= 0.01 {
        return;
    }
    let radius = skin.radius.md_dip.min(rect.w.min(rect.h) * 0.5);
    let mut item = Frame::new(canvas.dpi, canvas.time);
    if let Some(img) = app_img {
        let mut mask = Frame::new(canvas.dpi, canvas.time);
        mask.quad(
            rect,
            radius,
            Paint::Solid(with_alpha(skin.colors.foreground, 255)),
        );
        let mut content = Frame::new(canvas.dpi, canvas.time);
        content.quad(rect, 0.0, Paint::Image(img));
        item.layer(Layer::new(rect), content, Some(mask));
        if skin.high_contrast {
            item.quad(
                rect,
                radius,
                Paint::Outline {
                    color: skin.colors.border,
                    width_dip: skin.radius.border_width_dip,
                },
            );
        }
    } else {
        draw_no_media_note(&mut item, rect, fallback_svg, fallback_dip);
    }
    if alpha >= 0.99 {
        canvas.layer(Layer::new(clip_bounds), item, None);
    } else {
        canvas.layer(
            Layer {
                bounds: clip_bounds,
                opacity: alpha,
                blend: Blend::Over,
            },
            item,
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_inline_blur_overlay<'a>(
    canvas: &mut Frame<'a>,
    body: DipRect,
    inline_zone: DipRect,
    scale: f32,
    inline_buttons: &'a [crate::native::controls::Button],
    inline_icons: &'a [(Option<Image>, f32, ButtonMotion)],
    inline_blur_t: f32,
    skin: &'a Skin,
    prefs: &Preferences,
) {
    let t = inline_blur_t.clamp(0.0, 1.0);
    if t <= 0.001 || inline_buttons.is_empty() || inline_zone.w <= 0.0 || inline_zone.h <= 0.0 {
        return;
    }

    let zone_radius = skin
        .radius
        .md_dip
        .min(inline_zone.w.min(inline_zone.h) * 0.5);
    canvas.clip(Some(inline_zone));

    if skin.high_contrast || !prefs.system_transparency {
        let alpha = (235.0 * t).round().clamp(0.0, 255.0) as u8;
        canvas.quad(
            inline_zone,
            zone_radius,
            Paint::Solid(with_alpha(skin.colors.surface, alpha)),
        );
        let border_alpha = (f32::from(skin.colors.border[3]) * t)
            .round()
            .clamp(0.0, 255.0) as u8;
        canvas.quad(
            inline_zone,
            zone_radius,
            Paint::Outline {
                color: with_alpha(skin.colors.border, border_alpha),
                width_dip: skin.radius.border_width_dip,
            },
        );
    } else {
        let mut mask = Frame::new(canvas.dpi, canvas.time);
        mask.quad(
            inline_zone,
            zone_radius,
            Paint::Solid(with_alpha(skin.colors.foreground, 255)),
        );
        let blur_frame = Frame::new(canvas.dpi, canvas.time);
        canvas.effect(
            Layer {
                bounds: inline_zone,
                opacity: t,
                blend: Blend::Over,
            },
            blur_frame,
            Some(mask),
            Effect::Blur {
                source: EffectSource::Backdrop,
                radius_dip: (5.5 * t).max(1.0),
            },
        );
        let tint_max = if skin.is_dark { 108.0 } else { 136.0 };
        let tint_alpha = (tint_max * t).round().clamp(0.0, 255.0) as u8;
        canvas.quad(
            inline_zone,
            zone_radius,
            Paint::Solid(with_alpha(skin.colors.surface, tint_alpha)),
        );
        let border_alpha = (f32::from(skin.colors.border[3].max(36)) * t)
            .round()
            .clamp(0.0, 255.0) as u8;
        canvas.quad(
            inline_zone,
            zone_radius,
            Paint::Outline {
                color: with_alpha(skin.colors.border, border_alpha),
                width_dip: skin.radius.border_width_dip,
            },
        );
    }

    let mut controls_layer = Frame::new(canvas.dpi, canvas.time);
    for (button, (icon_img, icon_dip, motion)) in inline_buttons.iter().zip(inline_icons.iter()) {
        let rect = DipRect::new(
            button.rect.x as f32 / scale,
            button.rect.y as f32 / scale,
            button.rect.w as f32 / scale,
            button.rect.h as f32 / scale,
        );
        IconButton::new(rect)
            .icon(icon_img.as_ref(), *icon_dip)
            .primary(false)
            .disabled(button.action.is_none())
            .motion(*motion)
            .draw(&mut controls_layer, skin);
    }
    canvas.layer(
        Layer {
            bounds: inline_zone,
            opacity: t,
            blend: Blend::Over,
        },
        controls_layer,
        None,
    );

    canvas.clip(Some(body));
}

fn draw_bottom_progress(
    canvas: &mut Frame<'_>,
    rect: DipRect,
    progress: Option<f32>,
    bg_luminance: Option<f64>,
    skin: &Skin,
) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    let radius = (rect.w.min(rect.h) * 0.5).min(skin.radius.sm_dip);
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
            let fill_rect = if rect.h > rect.w {
                let fill_h = (rect.h * p).clamp(rect.w.min(rect.h), rect.h);
                DipRect::new(rect.x, rect.y + rect.h - fill_h, rect.w, fill_h)
            } else {
                let fill_w = (rect.w * p).clamp(rect.h.min(rect.w), rect.w);
                DipRect::new(rect.x, rect.y, fill_w, rect.h)
            };
            canvas.quad(
                fill_rect,
                radius,
                Paint::Solid(skin.adaptive_indicator_accent(bg_luminance, 3.2)),
            );
        }
    }
}

fn draw_edit_indicator(
    canvas: &mut Frame<'_>,
    body: DipRect,
    body_radius: f32,
    scale: f32,
    show_resize_handles: bool,
    edit_visual: Option<&EditVisualState>,
    skin: &Skin,
) {
    if body.w <= 0.0 || body.h <= 0.0 {
        return;
    }
    let dragging = edit_visual.is_some_and(|v| v.dragging);
    let invalid = edit_visual.is_some_and(|v| v.dragging && !v.valid);
    let active_edge = edit_visual.and_then(|v| v.active_edge);
    let stroke_width = skin.radius.focus_border_width_dip;

    // 外框描边（非法拖拽叠加极淡红色底洗）。
    if invalid {
        canvas.quad(
            body,
            body_radius,
            Paint::Solid(with_alpha(
                skin.colors.danger,
                if skin.is_dark { 36 } else { 28 },
            )),
        );
        canvas.quad(
            body,
            body_radius,
            Paint::Outline {
                color: skin.colors.danger,
                width_dip: stroke_width,
            },
        );
    } else {
        let outline_color = if dragging {
            skin.colors.accent
        } else {
            with_alpha(
                skin.colors.accent,
                if skin.high_contrast { 255 } else { 196 },
            )
        };
        canvas.quad(
            body,
            body_radius,
            Paint::Outline {
                color: outline_color,
                width_dip: stroke_width,
            },
        );
    }

    // 两侧胶囊调宽把手（仅物种 A 可拉宽岛绘制；物种 B 固定结构岛隐藏左右无极拉宽把手）。
    let vertical = body.h > body.w;
    if show_resize_handles {
        let (start_rect, end_rect, pill_radius) = if vertical {
            let pill_h = 3.0_f32.min(body.h * 0.08);
            let pill_w = (body.w * 0.48).clamp(8.0, 22.0).min(body.w);
            let pill_x = body.x + (body.w - pill_w) * 0.5;
            (
                DipRect::new(pill_x, body.y + 2.5, pill_w, pill_h),
                DipRect::new(pill_x, body.y + body.h - pill_h - 2.5, pill_w, pill_h),
                pill_h * 0.5,
            )
        } else {
            let pill_w = 3.0_f32.min(body.w * 0.08);
            let pill_h = (body.h * 0.48).clamp(8.0, 22.0).min(body.h);
            let pill_y = body.y + (body.h - pill_h) * 0.5;
            (
                DipRect::new(body.x + 2.5, pill_y, pill_w, pill_h),
                DipRect::new(body.x + body.w - pill_w - 2.5, pill_y, pill_w, pill_h),
                pill_w * 0.5,
            )
        };
        for (edge, rect) in [(EditEdge::Left, start_rect), (EditEdge::Right, end_rect)] {
            if rect.w <= 0.0 || rect.h <= 0.0 {
                continue;
            }
            if !skin.high_contrast {
                let halo = DipRect::new(rect.x - 0.5, rect.y - 0.5, rect.w + 1.0, rect.h + 1.0);
                canvas.quad(
                    halo,
                    pill_radius + 0.5,
                    Paint::Solid(with_alpha(skin.colors.background, 96)),
                );
            }
            let color = if active_edge == Some(edge) {
                if invalid {
                    skin.colors.danger
                } else {
                    skin.colors.accent
                }
            } else {
                with_alpha(
                    skin.colors.foreground,
                    if skin.high_contrast { 255 } else { 170 },
                )
            };
            canvas.quad(rect, pill_radius, Paint::Solid(color));
        }
    }

    // 组件重排插入指示线与两端端帽（HUD 文案由 edit_toolbar/ 承担，此处不画气泡）。
    if let Some(pos_px) = edit_visual.and_then(|v| v.insertion_px) {
        let safe_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let line_w = skin.radius.focus_border_width_dip;
        let line_r = line_w * 0.5;
        let inset = skin.spacing.xxs_dip;
        let edge_pad = skin.radius.border_width_dip;
        let cap_len = (line_w * 3.0).min(if vertical { body.h } else { body.w });
        let cap_thick = line_w;
        let cap_r = cap_thick * 0.5;
        if vertical {
            let y = (pos_px as f32 / safe_scale).clamp(
                body.y + edge_pad,
                (body.y + body.h - line_w - edge_pad).max(body.y + edge_pad),
            );
            let w = (body.w - inset * 2.0).max(0.0);
            if w > 0.0 {
                canvas.quad(
                    DipRect::new(body.x + inset, y, w, line_w),
                    line_r,
                    Paint::Solid(skin.colors.accent),
                );
                let cap_y = (y + (line_w - cap_len) * 0.5)
                    .clamp(body.y, (body.y + body.h - cap_len).max(body.y));
                let left_cap = DipRect::new(body.x + inset, cap_y, cap_thick, cap_len);
                let right_cap = DipRect::new(
                    (body.x + body.w - inset - cap_thick).max(body.x + inset),
                    cap_y,
                    cap_thick,
                    cap_len,
                );
                canvas.quad(left_cap, cap_r, Paint::Solid(skin.colors.accent));
                canvas.quad(right_cap, cap_r, Paint::Solid(skin.colors.accent));
            }
        } else {
            let x = (pos_px as f32 / safe_scale).clamp(
                body.x + edge_pad,
                (body.x + body.w - line_w - edge_pad).max(body.x + edge_pad),
            );
            let h = (body.h - inset * 2.0).max(0.0);
            if h > 0.0 {
                canvas.quad(
                    DipRect::new(x, body.y + inset, line_w, h),
                    line_r,
                    Paint::Solid(skin.colors.accent),
                );
                let cap_x = (x + (line_w - cap_len) * 0.5)
                    .clamp(body.x, (body.x + body.w - cap_len).max(body.x));
                let top_cap = DipRect::new(cap_x, body.y + inset, cap_len, cap_thick);
                let bottom_cap = DipRect::new(
                    cap_x,
                    (body.y + body.h - inset - cap_thick).max(body.y + inset),
                    cap_len,
                    cap_thick,
                );
                canvas.quad(top_cap, cap_r, Paint::Solid(skin.colors.accent));
                canvas.quad(bottom_cap, cap_r, Paint::Solid(skin.colors.accent));
            }
        }
    }
}

fn scale_centered(rect: DipRect, factor: f32) -> DipRect {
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

fn scale_levels(src: &[f32], sensitivity: u16, dst: &mut [f32; MAX_SPECTRUM_BANDS]) -> usize {
    let count = src.len().min(MAX_SPECTRUM_BANDS);
    for (out, &v) in dst[..count].iter_mut().zip(&src[..count]) {
        *out = af_widgets::shape_spectrum_level(v, sensitivity);
    }
    count
}

const fn map_text_layout(mode: TextLayoutMode) -> TrackLayoutMode {
    match mode {
        TextLayoutMode::SingleLine => TrackLayoutMode::SingleLine,
        TextLayoutMode::TwoLineAdaptive => TrackLayoutMode::TwoLineAdaptive,
        TextLayoutMode::TwoLineCenter => TrackLayoutMode::TwoLineCenter,
    }
}

pub(in crate::native) const fn map_text_align(mode: TextAlignMode) -> TrackAlign {
    match mode {
        TextAlignMode::Left => TrackAlign::Left,
        TextAlignMode::Center => TrackAlign::Center,
        TextAlignMode::Right => TrackAlign::Right,
    }
}

pub(in crate::native) const fn map_spectrum_color_mode(
    mode: SettingSpectrumColorMode,
) -> SpectrumColorMode {
    match mode {
        SettingSpectrumColorMode::Accent => SpectrumColorMode::Accent,
        SettingSpectrumColorMode::Monochrome => SpectrumColorMode::Monochrome,
    }
}

pub(in crate::native) const fn map_spectrum_style(style: SpectrumStyle) -> SpectrumKind {
    match style {
        SpectrumStyle::Area => SpectrumKind::Area,
        SpectrumStyle::Bars => SpectrumKind::Bars,
        SpectrumStyle::Waveform => SpectrumKind::Waveform,
        SpectrumStyle::MirroredBars => SpectrumKind::MirroredBars,
        SpectrumStyle::Dots => SpectrumKind::Dots,
        SpectrumStyle::SiriWave => SpectrumKind::SiriWave,
        SpectrumStyle::SegmentShadow => SpectrumKind::SegmentShadow,
        SpectrumStyle::MatrixLed => SpectrumKind::MatrixLed,
        SpectrumStyle::VfdMeter => SpectrumKind::VfdMeter,
    }
}

pub(in crate::native) const fn map_metrics_layout(mode: MetricsLayoutMode) -> MetricLayout {
    match mode {
        MetricsLayoutMode::Cycle => MetricLayout::Cycle,
        MetricsLayoutMode::Split => MetricLayout::Split,
    }
}

pub(in crate::native) const fn map_metrics_style(style: MetricsVisualStyle) -> MetricDisplayStyle {
    match style {
        MetricsVisualStyle::Compact => MetricDisplayStyle::Compact,
        MetricsVisualStyle::Full => MetricDisplayStyle::Full,
        MetricsVisualStyle::Bar => MetricDisplayStyle::Bar,
        MetricsVisualStyle::Ring => MetricDisplayStyle::Ring,
        MetricsVisualStyle::Line => MetricDisplayStyle::Line,
        MetricsVisualStyle::Area => MetricDisplayStyle::Area,
    }
}
