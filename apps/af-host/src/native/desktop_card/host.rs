//! M2 正式可嵌入桌面媒体卡宿主（零自建消息循环，由 `desktop_loop` 每帧驱动）。
//!
//! 窗口生命周期、8 向缩放与多卡磁吸、多屏 DPI 夹取、全遮挡暂停/瞬时唤醒及 GPU 退避恢复
//! 统一复用 [`DesktopCardShell`]；本模块仅保留媒体播放、歌词跳转、快捷操作与封面同步逻辑。

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use af_contract::{
    lyrics::State as LyricsState,
    media::MediaAction,
    settings::{
        BackdropPreference, DesktopCardPlacement, LyricWordEffect, MediaBarVisualSettings,
        PluginAccentOverride,
    },
};
use af_lyrics::Content as LyricsContent;
use af_motion::{FrameRequest, MotionPolicy, PlaybackClock};
use af_render::{Color, FontFamily, FontSystem, Rect as DipRect};
use af_skin::{BuiltinSkinId, IconId, Skin, parse_hex_rgba};
use af_widgets::{
    ButtonMotion, HoverTip, LyricStyle, LyricView, LyricWordEffectKind, WheelRoute, route_wheel,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos},
    },
    core::w,
};

use super::{
    layout::{
        CARD_ID, COMPACT_HEIGHT_DIP, COMPACT_WIDTH_DIP, CONTROL_COUNT, CardControlId, ControlSlot,
        LYRICS_HEIGHT_DIP, LYRICS_WIDTH_DIP, MEDIA_CARD_RESIZE_BOUNDS, PEER_CARD_GAP_DIP,
        PixelRect, QUICK_ACTION_MAX_COUNT, QuickSlot, avoid_peer_overlap_rect,
        build_media_action_controls, build_quick_action_controls, clamp_rect_to_work_area,
        compute_layout_with_cover, hit_control, hit_cover, hit_quick_action, hit_resize_edge,
        quick_action_rects, resolve_initial_rect,
    },
    lyrics_status_label, read_motion_policy,
    render::{CardContent, CardEditVisuals, CardSurfaceRenderer, ControlVisuals},
};
use crate::native::{
    desktop_card_shell::{
        CardInputHooks, DesktopCardShell, DoubleClickOutcome, FramePrep, LeftDownOutcome,
        MAX_FAILURE_WARNINGS, OcclusionState, PresentFinish, ShellWindowEvents, SyncGate,
        apply_pinned_zorder, dip_rect_to_screen_rect, dispatch_card_wndproc,
        monitor_info_for_window, window_rect_of,
    },
    gpu_context::SharedGpuContext,
    media::{self, Activation, DecodedCover, LyricsPayload, Song},
    overlays::audio_shared::WHEEL_NOTCH,
    preferences::Preferences,
};

/// 桌面媒体卡当前悬停控件的双级提示与锚点矩形（供外层统一路由 ToolTip）。
#[derive(Clone, Debug, PartialEq)]
pub(in crate::native) struct CardHoverTip {
    pub control_id: CardControlId,
    pub tip: af_widgets::HoverTip,
    pub anchor_rect: RECT,
    pub work_area: RECT,
    pub dpi: u32,
}

/// 单次 `DesktopMediaCard::sync` 返回的帧调度与外层交互请求。
#[derive(Clone, Debug, Default)]
pub(in crate::native) struct CardTickResult {
    pub wants_frame: bool,
    pub next_wake_delay_ms: Option<u32>,
    pub context_menu: Option<POINT>,
    pub open_audio_control: bool,
    pub system_appearance_changed: bool,
    #[allow(dead_code)]
    pub placement_changed: bool,
    pub hovered_control_tip: Option<CardHoverTip>,
    pub wheel_feedback_anchor: Option<(RECT, RECT, u32)>,
}

struct MediaCardExtra {
    edit_mode: bool,
    control_rects: [DipRect; CONTROL_COUNT],
    quick_rects: Vec<(QuickSlot, DipRect)>,
    cover_rect: DipRect,
    lyrics_rect: Option<DipRect>,
    hovered_slot: Option<ControlSlot>,
    hovered_quick: Option<QuickSlot>,
    hover_lyric_seekable: bool,
    pressed_control: Option<ControlSlot>,
    clicked_control: Option<ControlSlot>,
    pressed_quick: Option<QuickSlot>,
    clicked_quick: Option<QuickSlot>,
    clicked_lyric_point: Option<[f32; 2]>,
    lyric_drag_candidate: bool,
}

impl MediaCardExtra {
    fn new(edit_mode: bool) -> Self {
        Self {
            edit_mode,
            control_rects: [DipRect::new(0.0, 0.0, 0.0, 0.0); CONTROL_COUNT],
            quick_rects: Vec::new(),
            cover_rect: DipRect::new(0.0, 0.0, 0.0, 0.0),
            lyrics_rect: None,
            hovered_slot: None,
            hovered_quick: None,
            hover_lyric_seekable: false,
            pressed_control: None,
            clicked_control: None,
            pressed_quick: None,
            clicked_quick: None,
            clicked_lyric_point: None,
            lyric_drag_candidate: false,
        }
    }
}

struct MediaCardHooks;

impl CardInputHooks<MediaCardExtra> for MediaCardHooks {
    fn is_over_control(extra: &MediaCardExtra, shell: &ShellWindowEvents, dip: [f32; 2]) -> bool {
        let quick_shown = extra.edit_mode || shell.pointer_dip.is_some();
        (quick_shown && hit_quick_action(&extra.quick_rects, dip).is_some())
            || hit_control(&extra.control_rects, dip).is_some()
    }

    fn wants_hand_cursor(extra: &MediaCardExtra, dip: Option<[f32; 2]>) -> bool {
        extra.hover_lyric_seekable
            && dip.is_some_and(|d| extra.lyrics_rect.is_some_and(|r| point_in_rect(r, d)))
    }

    fn on_hover_move(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
        was_outside: bool,
    ) -> bool {
        if was_outside && !extra.edit_mode {
            shell.paint = true;
        }
        let next_quick = hit_quick_action(&extra.quick_rects, dip);
        if next_quick != extra.hovered_quick {
            extra.hovered_quick = next_quick;
            shell.paint = true;
        }
        let next_hover = if next_quick.is_some() {
            None
        } else {
            hit_control(&extra.control_rects, dip)
        };
        if next_hover != extra.hovered_slot {
            extra.hovered_slot = next_hover;
            shell.paint = true;
        }
        next_quick.is_some() || next_hover.is_some()
    }

    fn on_mouse_leave(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        had_pointer: bool,
    ) {
        let had_lyric_hover = std::mem::take(&mut extra.hover_lyric_seekable);
        let had_hover = extra.hovered_slot.take().is_some() || extra.hovered_quick.take().is_some();
        if had_hover || had_lyric_hover || (had_pointer && !extra.edit_mode) {
            shell.paint = true;
        }
    }

    fn on_left_down(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
    ) -> LeftDownOutcome {
        let quick_shown = extra.edit_mode || shell.pointer_dip.is_some();
        extra.lyric_drag_candidate = false;
        let quick_hit = if quick_shown {
            hit_quick_action(&extra.quick_rects, dip)
        } else {
            None
        };
        if quick_hit.is_some() {
            extra.hovered_quick = quick_hit;
            extra.pressed_quick = quick_hit;
            extra.hovered_slot = None;
            shell.paint = true;
            return LeftDownOutcome::ControlCaptured;
        }
        let hit = hit_control(&extra.control_rects, dip);
        extra.hovered_slot = hit;
        if hit.is_some() {
            extra.pressed_control = hit;
            shell.paint = true;
            LeftDownOutcome::ControlCaptured
        } else {
            LeftDownOutcome::FallbackToShell
        }
    }

    fn on_drag_started(extra: &mut MediaCardExtra, _shell: &ShellWindowEvents, dip: [f32; 2]) {
        extra.lyric_drag_candidate =
            !extra.edit_mode && extra.lyrics_rect.is_some_and(|r| point_in_rect(r, dip));
    }

    fn on_left_double_click(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
    ) -> DoubleClickOutcome {
        extra.lyric_drag_candidate = false;
        let quick_shown = extra.edit_mode || shell.pointer_dip.is_some();
        let quick_hit = if quick_shown {
            hit_quick_action(&extra.quick_rects, dip)
        } else {
            None
        };
        if quick_hit.is_some() {
            extra.hovered_quick = quick_hit;
            extra.pressed_quick = quick_hit;
            shell.paint = true;
            return DoubleClickOutcome::ControlCaptured;
        }
        let hit = hit_control(&extra.control_rects, dip);
        if hit.is_some() {
            extra.hovered_slot = hit;
            extra.pressed_control = hit;
            shell.paint = true;
            DoubleClickOutcome::ControlCaptured
        } else if hit_cover(extra.cover_rect, dip) {
            DoubleClickOutcome::CancelDragAndRelease
        } else {
            DoubleClickOutcome::Ignore
        }
    }

    fn on_left_up(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
        drag_moved: Option<bool>,
    ) {
        if let Some(pressed) = extra.pressed_quick.take() {
            if Some(pressed) == hit_quick_action(&extra.quick_rects, dip) {
                extra.clicked_quick = Some(pressed);
            }
            shell.paint = true;
        }
        if let Some(pressed) = extra.pressed_control.take() {
            if Some(pressed) == hit_control(&extra.control_rects, dip) {
                extra.clicked_control = Some(pressed);
            }
            shell.paint = true;
        }
        if drag_moved == Some(false)
            && extra.lyric_drag_candidate
            && extra.lyrics_rect.is_some_and(|r| point_in_rect(r, dip))
        {
            extra.clicked_lyric_point = Some(dip);
        }
        extra.lyric_drag_candidate = false;
    }

    fn on_cancel_interaction(extra: &mut MediaCardExtra, shell: &mut ShellWindowEvents) {
        extra.lyric_drag_candidate = false;
        if extra.pressed_control.take().is_some() || extra.pressed_quick.take().is_some() {
            shell.paint = true;
        }
    }
}

/// 嵌入 `desktop_loop` 的正式桌面媒体卡宿主。
pub(in crate::native) struct DesktopMediaCard {
    shell: DesktopCardShell<MediaCardExtra, CardSurfaceRenderer>,
    host_alive: Arc<()>,
    show_lyrics: bool,
    edit_mode: bool,
    backend_connected: bool,
    current_song: Option<Arc<Song>>,
    current_cover: Option<DecodedCover>,
    last_lyrics_state: LyricsState,
    last_lyrics_doc: Option<Arc<af_lyrics::Document>>,
    last_lyric_style: Option<LyricStyle>,
    lyric_view: LyricView,
    hovered_lyric_line: Option<usize>,
    button_motions: [ButtonMotion; CONTROL_COUNT],
    quick_button_motions: [ButtonMotion; QUICK_ACTION_MAX_COUNT],
    playback_clock: PlaybackClock,
    last_playback_tick: Option<Instant>,
    lyric_wake_at: Option<Instant>,
}

impl Default for DesktopMediaCard {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopMediaCard {
    /// 惰性构造：不创建窗口，不申请 GPU 资源。
    pub(in crate::native) fn new() -> Self {
        let policy = MotionPolicy::Standard;
        Self {
            shell: DesktopCardShell::new(
                CARD_ID,
                "AF-HOST-010",
                MEDIA_CARD_RESIZE_BOUNDS,
                [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
            ),
            host_alive: Arc::new(()),
            show_lyrics: true,
            edit_mode: false,
            backend_connected: false,
            current_song: None,
            current_cover: None,
            last_lyrics_state: LyricsState::Idle,
            last_lyrics_doc: None,
            last_lyric_style: None,
            lyric_view: LyricView::new(LyricStyle::default()),
            hovered_lyric_line: None,
            button_motions: [ButtonMotion::new(policy); CONTROL_COUNT],
            quick_button_motions: [ButtonMotion::new(policy); QUICK_ACTION_MAX_COUNT],
            playback_clock: PlaybackClock::new(),
            last_playback_tick: None,
            lyric_wake_at: None,
        }
    }

    pub(in crate::native) const fn is_pinned(&self) -> bool {
        self.shell.is_pinned()
    }

    pub(in crate::native) const fn hwnd(&self) -> Option<HWND> {
        self.shell.hwnd()
    }

    pub(in crate::native) fn set_peer_rects(&mut self, peers: Vec<PixelRect>) {
        self.shell.set_peer_rects(peers);
    }

    #[allow(dead_code)]
    pub(in crate::native) fn set_edit_mode(&mut self, edit_mode: bool) {
        if self.edit_mode == edit_mode {
            return;
        }
        self.edit_mode = edit_mode;
        if let Some(state) = self.shell.state.as_ref() {
            {
                let mut extra = state.extra.borrow_mut();
                extra.edit_mode = edit_mode;
                if !edit_mode {
                    extra.hovered_quick = None;
                    extra.pressed_quick = None;
                } else {
                    extra.lyric_drag_candidate = false;
                    extra.clicked_lyric_point = None;
                    extra.hover_lyric_seekable = false;
                }
            }
            state.shell.borrow_mut().paint = true;
        }
        self.shell.dirty = true;
    }

    pub(in crate::native) fn is_dragging(&self) -> bool {
        self.shell.is_dragging()
    }

    pub(in crate::native) fn window_rect(&self) -> Option<RECT> {
        self.shell.window_rect()
    }

    /// 取消进行中的桌面卡片拖动或缩放并回滚至起点位置（供 `desktop_loop` 全局 Esc 保底调用）。
    pub(in crate::native) fn cancel_drag(&mut self) -> bool {
        self.shell.cancel_drag(|extra| {
            extra.pressed_control = None;
            extra.pressed_quick = None;
            extra.lyric_drag_candidate = false;
        })
    }

    pub(in crate::native) fn monitor_rect(&self) -> Option<RECT> {
        self.shell.monitor_rect()
    }

    /// 供 `desktop_loop` 单点仲裁歌词租约：仅当窗口可见、未被全遮挡且展开歌词时请求。
    pub(in crate::native) fn wants_lyrics(&self) -> bool {
        self.shell.hwnd().is_some()
            && !self.shell.close_hidden
            && !self.shell.window_hidden
            && !self.shell.occluded
            && self.show_lyrics
    }

    fn clear_media_state(&mut self) {
        self.current_song = None;
        self.current_cover = None;
        self.last_lyrics_state = LyricsState::Idle;
        self.last_lyrics_doc = None;
        self.last_lyric_style = None;
        self.hovered_lyric_line = None;
        self.playback_clock.reset();
        self.last_playback_tick = None;
        self.lyric_wake_at = None;
        self.host_alive = Arc::new(());
    }

    /// 严格 RAII 销毁：先释放 `wgpu::Surface` / 渲染器，再清零 `GWLP_USERDATA` 并 `DestroyWindow`。
    pub(in crate::native) fn destroy(&mut self) {
        self.shell.destroy();
        self.clear_media_state();
    }

    /// 仅释放桌面媒体卡的中间 `scratch` 纹理池（保留留存目标与脏区历史）。
    pub(in crate::native) fn release_scratch(&mut self) {
        self.shell.release_scratch();
    }

    /// 释放桌面媒体卡的离屏留存渲染目标与 `scratch` 纹理池（深度空闲释放时由外层调用）。
    #[allow(dead_code)]
    pub(in crate::native) fn release_targets(&mut self) {
        self.shell.release_targets();
    }

    /// 仅释放 GPU 表面与封面图像缓存（保留 HWND 与布局，供 `device_lost` 广播后按需重建）。
    pub(in crate::native) fn release_gpu_surface(&mut self) {
        self.shell.release_gpu_surface();
        self.current_cover = None;
    }

    /// 由外层 `desktop_loop` 每轮调用：同步媒体/偏好/歌词并按需绘制单帧。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn sync(
        &mut self,
        gpu: &mut SharedGpuContext,
        enabled: bool,
        song: Option<&Arc<Song>>,
        cover: Option<&DecodedCover>,
        lyrics: &LyricsPayload,
        prefs: &Preferences,
        fonts: &mut FontSystem,
        client: &media::Client,
        occluded: bool,
        allow_animation_present: bool,
    ) -> CardTickResult {
        let mut result = CardTickResult::default();
        let now = Instant::now();
        let hwnd = match self.shell.prepare_sync_gate(gpu, enabled, now) {
            SyncGate::Disabled => {
                self.clear_media_state();
                return result;
            }
            SyncGate::Skip(delay_ms) => {
                result.next_wake_delay_ms = delay_ms;
                return result;
            }
            SyncGate::NeedCreate => {
                if self.ensure_created(gpu, prefs).is_err() {
                    let delay_ms =
                        self.shell
                            .record_init_failure(gpu, now, "desktop_card_init_failed");
                    self.clear_media_state();
                    result.next_wake_delay_ms = Some(delay_ms);
                    return result;
                }
                self.shell.mark_init_succeeded(gpu);
                let Some(hwnd) = self.shell.hwnd() else {
                    return result;
                };
                hwnd
            }
            SyncGate::Ready(hwnd) => hwnd,
        };

        let ev = self.shell.drain_events(gpu);
        result.context_menu = ev.context_menu;
        let (clicked_control, clicked_quick, clicked_lyric_point, pressed_control, pressed_quick) =
            self.shell
                .state
                .as_ref()
                .map_or((None, None, None, None, None), |s| {
                    let mut extra = s.extra.borrow_mut();
                    (
                        extra.clicked_control.take(),
                        extra.clicked_quick.take(),
                        extra.clicked_lyric_point.take(),
                        extra.pressed_control,
                        extra.pressed_quick,
                    )
                });

        if ev.destroyed {
            self.clear_media_state();
            result.next_wake_delay_ms = Some(self.shell.handle_destroyed(now));
            return result;
        }
        if ev.close_hidden {
            self.clear_media_state();
            self.shell.handle_close_hidden();
            client.disable_desktop_card();
            return result;
        }
        self.shell.close_hidden = false;

        match self.shell.update_visibility_and_occlusion(hwnd, occluded) {
            OcclusionState::Hidden | OcclusionState::Occluded => {
                self.lyric_wake_at = None;
                return result;
            }
            OcclusionState::Visible {
                woke_from_occlusion: true,
            } => {
                if let Some(track) = song {
                    if let Some((pos, dur)) = track.live_position_ms() {
                        self.playback_clock.sync(pos, track.playing, dur);
                    } else {
                        self.playback_clock.sync(0, track.playing, None);
                    }
                    self.last_playback_tick = Some(now);
                } else {
                    self.playback_clock.reset();
                    self.last_playback_tick = None;
                }
                self.lyric_wake_at = None;
            }
            OcclusionState::Visible {
                woke_from_occlusion: false,
            } => {}
        }

        let mut force_backdrop = false;
        if ev.reapply_system || ev.display_changed {
            if ev.reapply_system {
                result.system_appearance_changed = true;
                let policy = read_motion_policy();
                self.lyric_view.set_policy(policy);
                for bm in &mut self.button_motions {
                    bm.set_policy(policy);
                }
                for bm in &mut self.quick_button_motions {
                    bm.set_policy(policy);
                }
                self.shell.backdrop.invalidate();
                force_backdrop = true;
            }
            self.shell.clear_surface_backoff();
            self.shell.dirty = true;
        }

        let mut toggled_lyrics = false;
        if let Some(slot) = clicked_quick {
            match slot {
                QuickSlot::Pin => {
                    self.shell.pinned = !self.shell.pinned;
                    apply_pinned_zorder(hwnd, self.shell.pinned);
                    self.persist_current_placement(hwnd, client);
                    result.placement_changed = true;
                }
                QuickSlot::ToggleLyrics => toggled_lyrics = true,
                QuickSlot::CycleTheme => {
                    self.shell.theme_override =
                        next_theme_override(self.shell.theme_override.as_deref());
                    force_backdrop = true;
                    self.persist_current_placement(hwnd, client);
                    result.placement_changed = true;
                }
                QuickSlot::CycleBackdrop => {
                    self.shell.backdrop_override = next_backdrop_override(
                        self.shell.backdrop_override,
                        prefs.appearance.native_backdrop,
                    );
                    force_backdrop = true;
                    self.persist_current_placement(hwnd, client);
                    result.placement_changed = true;
                }
                QuickSlot::ResetSize => {
                    self.resize_and_clamp(gpu, hwnd, true);
                    self.persist_current_placement(hwnd, client);
                    result.placement_changed = true;
                }
            }
            self.shell.dirty = true;
        }

        if let Some(slot) = clicked_control {
            match slot {
                ControlSlot::Previous => {
                    if let Some(track) = song.filter(|s| s.supports(MediaAction::Previous)) {
                        client.activate(Activation {
                            visible: Arc::downgrade(&self.host_alive),
                            song: Arc::clone(track),
                            action: MediaAction::Previous,
                            _guard: None,
                        });
                    }
                }
                ControlSlot::PlayPause => {
                    if let Some(track) = song
                        && let Some(action) = track.play_button()
                    {
                        client.activate(Activation {
                            visible: Arc::downgrade(&self.host_alive),
                            song: Arc::clone(track),
                            action,
                            _guard: None,
                        });
                    }
                }
                ControlSlot::Next => {
                    if let Some(track) = song.filter(|s| s.supports(MediaAction::Next)) {
                        client.activate(Activation {
                            visible: Arc::downgrade(&self.host_alive),
                            song: Arc::clone(track),
                            action: MediaAction::Next,
                            _guard: None,
                        });
                    }
                }
                ControlSlot::AppVolume => result.open_audio_control = true,
            }
            self.shell.dirty = true;
        }

        if toggled_lyrics {
            self.show_lyrics = !self.show_lyrics;
            self.resize_and_clamp(gpu, hwnd, true);
            self.persist_current_placement(hwnd, client);
            result.placement_changed = true;
            self.shell.dirty = true;
        } else if ev.persist_placement {
            if let Some(placement) = self.shell.clamp_after_interaction_and_build_placement(
                gpu,
                hwnd,
                self.show_lyrics,
                |rect, work_area, _dpi| clamp_rect_to_work_area(rect, work_area),
            ) {
                client.save_desktop_card_placement(placement);
                result.placement_changed = true;
            }
        } else if !ev.is_dragging && !ev.is_resizing {
            let cover_pixels = self.current_cover.as_ref().map(|c| c.pixels.as_ref());
            let show_lyrics = &mut self.show_lyrics;
            self.shell.sync_external_placement(
                gpu,
                hwnd,
                prefs,
                |saved, work_area, cur_dpi| {
                    let (target_rect, _, pinned) =
                        resolve_initial_rect(Some(saved), work_area, cur_dpi);
                    (target_rect, pinned)
                },
                |display_id| prefs.resolve_desktop_card_skin(CARD_ID, display_id, cover_pixels),
                |saved| {
                    *show_lyrics = saved.show_lyrics;
                },
            );
        }

        let latest_connected = client.is_connected();
        if latest_connected != self.backend_connected {
            self.backend_connected = latest_connected;
            self.shell.dirty = true;
        }

        self.sync_media_and_skin(gpu, hwnd, now, song, cover, lyrics, prefs, force_backdrop);
        let can_seek = song.is_some_and(|s| s.supports(MediaAction::Seek));
        if let Some(click_pt) = clicked_lyric_point
            && can_seek
            && self.show_lyrics
            && !self.edit_mode
            && let Some(track) = song
            && let Some(hit) = self.lyric_view.hit_test_line(click_pt)
        {
            client.seek_media(track, hit.start_ms.min(i64::MAX as u64) as i64);
            self.playback_clock.sync(
                hit.start_ms,
                track.playing,
                track.live_position_ms().and_then(|(_, d)| d),
            );
            self.last_playback_tick = Some(now);
            self.lyric_wake_at = None;
            if !self.shell.animating {
                self.shell.motion_clock.reset();
            }
            self.lyric_view.reset_browse();
            self.shell.dirty = true;
        }

        let mut next_hovered_lyric = None;
        let card_size_px = self.shell.card_size_px();
        if !ev.is_dragging
            && !ev.is_resizing
            && (ev.pointer_dip.is_some() || !ev.wheel_events.is_empty())
            && let (Some(skin), Some([w_px, h_px])) = (self.shell.skin.as_ref(), card_size_px)
        {
            let scale = self.shell.dpi.max(96) as f32 / 96.0;
            let card_size_dip = [w_px as f32 / scale, h_px as f32 / scale];
            let cover_size = self.current_cover.as_ref().map(|c| c.size);
            let layout =
                compute_layout_with_cover(card_size_dip, self.show_lyrics, skin, cover_size);
            let show_quick_actions = self.edit_mode || ev.pointer_dip.is_some();
            let quick_rects = if show_quick_actions {
                quick_action_rects(layout.outer, self.edit_mode, skin)
            } else {
                Vec::new()
            };
            let is_playing = song.is_some_and(|s| s.playing);
            let can_prev = song.is_some_and(|s| s.supports(MediaAction::Previous));
            let can_play = song.is_some_and(|s| s.play_button().is_some());
            let can_next = song.is_some_and(|s| s.supports(MediaAction::Next));
            let volume_label = client
                .audio_preview()
                .volume_tooltip(song.map(|s| s.source_id()));
            let mut controls = build_quick_action_controls(
                &quick_rects,
                self.shell.pinned,
                self.show_lyrics,
                self.shell.theme_override.is_some(),
                self.shell.backdrop_override.is_some(),
            );
            controls.extend(build_media_action_controls(
                &layout.control_rects,
                is_playing,
                can_prev,
                can_play,
                can_next,
                volume_label,
            ));

            if !ev.wheel_events.is_empty() {
                let mut volume_steps: i32 = 0;
                for &(pt_dip, delta) in &ev.wheel_events {
                    match route_wheel(&controls, pt_dip) {
                        WheelRoute::Control(CardControlId::Media(ControlSlot::AppVolume)) => {
                            self.shell.wheel_accum =
                                self.shell.wheel_accum.saturating_add(i32::from(delta));
                            let steps = self.shell.wheel_accum / WHEEL_NOTCH;
                            if steps != 0 {
                                self.shell.wheel_accum -= steps * WHEEL_NOTCH;
                                volume_steps = volume_steps.saturating_add(steps);
                            }
                        }
                        WheelRoute::Container => {
                            if self.show_lyrics
                                && self.lyric_view.has_lines()
                                && layout.lyrics_rect.is_some_and(|r| point_in_rect(r, pt_dip))
                            {
                                if !self.shell.animating {
                                    self.shell.motion_clock.reset();
                                }
                                let delta_dip = (f32::from(delta) / WHEEL_NOTCH as f32) * 48.0;
                                self.lyric_view.scroll_desktop(delta_dip);
                                self.lyric_wake_at = None;
                                self.shell.dirty = true;
                            }
                        }
                        WheelRoute::Control(_) => {}
                    }
                }
                if volume_steps != 0 {
                    let delta_pct = volume_steps.saturating_mul(2).clamp(-100, 100) as i16;
                    client.adjust_app_volume(delta_pct);
                    let (_, work_area) = monitor_info_for_window(hwnd);
                    if let Some(btn_rect) = dip_rect_to_screen_rect(
                        hwnd,
                        layout.control_rects[ControlSlot::AppVolume as usize],
                        self.shell.dpi,
                    ) {
                        result.wheel_feedback_anchor =
                            Some((btn_rect, work_area.into(), self.shell.dpi));
                    }
                }
            }

            if let Some(pt_dip) = ev.pointer_dip {
                if let Some(ctrl) = controls.iter().find(|c| c.hit_test(pt_dip)) {
                    let (_, work_area) = monitor_info_for_window(hwnd);
                    if let Some(anchor_rect) =
                        dip_rect_to_screen_rect(hwnd, ctrl.bounds, self.shell.dpi)
                    {
                        result.hovered_control_tip = Some(CardHoverTip {
                            control_id: ctrl.id,
                            tip: ctrl.tip.clone(),
                            anchor_rect,
                            work_area: work_area.into(),
                            dpi: self.shell.dpi,
                        });
                    }
                } else if !self.edit_mode
                    && self.show_lyrics
                    && can_seek
                    && hit_resize_edge(card_size_dip, pt_dip).is_none()
                    && let Some(hit) = self.lyric_view.hit_test_line(pt_dip)
                {
                    next_hovered_lyric = Some(hit);
                    let (_, work_area) = monitor_info_for_window(hwnd);
                    if let Some(anchor_rect) =
                        dip_rect_to_screen_rect(hwnd, hit.rect, self.shell.dpi)
                    {
                        result.hovered_control_tip = Some(CardHoverTip {
                            control_id: CardControlId::LyricLine(hit.index),
                            tip: HoverTip::new(
                                format!("跳转到 {}", format_seek_timestamp_ms(hit.start_ms)),
                                "左键点击跳转播放进度 · 滚轮浏览歌词",
                            ),
                            anchor_rect,
                            work_area: work_area.into(),
                            dpi: self.shell.dpi,
                        });
                    }
                }
            }
        }
        let next_hovered_idx = next_hovered_lyric.map(|h| h.index);
        if next_hovered_idx != self.hovered_lyric_line {
            self.hovered_lyric_line = next_hovered_idx;
            self.shell.dirty = true;
        }
        self.lyric_view.set_hovered_line(next_hovered_idx);
        if let Some(state) = self.shell.state.as_ref() {
            state.extra.borrow_mut().hover_lyric_seekable = next_hovered_idx.is_some();
        }
        if !self.shell.dirty && self.shell.animating && !allow_animation_present {
            result.wants_frame = true;
            return result;
        }
        let (wants_frame, next_wake_delay_ms) = self.render_current_frame(
            gpu,
            hwnd,
            now,
            song,
            fonts,
            ev.pointer_dip,
            pressed_control,
            pressed_quick,
            ev.is_dragging,
            ev.is_resizing,
            true,
        );
        result.wants_frame = wants_frame;
        result.next_wake_delay_ms = next_wake_delay_ms;
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_media_and_skin(
        &mut self,
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        now: Instant,
        song: Option<&Arc<Song>>,
        cover: Option<&DecodedCover>,
        lyrics: &LyricsPayload,
        prefs: &Preferences,
        force_backdrop: bool,
    ) {
        let song_changed = match (&self.current_song, song) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a.as_ref() != b.as_ref(),
            (None, None) => false,
            _ => true,
        };
        if song_changed {
            let track_switched = match (&self.current_song, song) {
                (Some(a), Some(b)) => !a.same_track(b),
                (None, None) => false,
                _ => true,
            };
            if track_switched {
                self.playback_clock.reset();
                self.last_playback_tick = None;
                self.lyric_wake_at = None;
            } else if let Some(prev) = self.last_playback_tick {
                let elapsed = now.saturating_duration_since(prev).as_secs_f64();
                self.playback_clock.advance_elapsed(elapsed);
            }
            if let Some(track) = song {
                if let Some((pos, dur)) = track.live_position_ms() {
                    self.playback_clock.sync(pos, track.playing, dur);
                } else {
                    self.playback_clock.sync(0, track.playing, None);
                }
                self.last_playback_tick = Some(now);
            } else {
                self.playback_clock.reset();
                self.last_playback_tick = None;
                self.lyric_wake_at = None;
                self.lyric_view.set_document(
                    None,
                    if self.backend_connected {
                        "等待播放音乐…"
                    } else {
                        "未连接 af-runtime 后端"
                    },
                );
            }
            self.current_song = song.cloned();
            self.shell.dirty = true;
        }

        let lyrics_doc_changed = match (&self.last_lyrics_doc, &lyrics.document) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if lyrics.state != self.last_lyrics_state || lyrics_doc_changed {
            let status = lyrics_status_label(&lyrics.state, lyrics.document.as_deref());
            let doc = lyrics
                .document
                .as_deref()
                .filter(|d| d.content == LyricsContent::Lyrics && !d.lines.is_empty())
                .cloned();
            self.lyric_view.set_document(doc, status);
            self.last_lyrics_state = lyrics.state.clone();
            self.last_lyrics_doc = lyrics.document.clone();
            self.shell.dirty = true;
        }

        let cover_changed = match (&self.current_cover, cover) {
            (Some(a), Some(b)) => !a.ptr_eq(b),
            (None, None) => false,
            _ => true,
        };
        if cover_changed {
            if let Some(state) = self.shell.state.as_ref()
                && let Some(renderer) = state.renderer.borrow_mut().as_mut()
                && !gpu.is_device_lost()
                && renderer.device_generation() == gpu.generation()
                && renderer.sync_cover(gpu, cover).is_err()
                && self.shell.present_failures < MAX_FAILURE_WARNINGS
            {
                self.shell.present_failures += 1;
                af_diagnostics::warning("AF-HOST-011", "desktop_card_present_failed");
            }
            self.current_cover = cover.cloned();
            self.shell.surface_occluded = false;
            self.shell.dirty = true;
        }

        // 直接复用 Preferences::resolve_desktop_card_skin 作为唯一真相源（本地快捷切换即时生效，不等待 IPC 回环）。
        let overlay_opacity =
            (f32::from(prefs.appearance.card_overlay_opacity) / 100.0).clamp(0.0, 1.0);
        let next_skin = resolve_card_skin_with_overrides(
            prefs,
            &self.shell.display_id,
            self.shell.theme_override.as_deref(),
            self.shell.backdrop_override,
            &self.shell.accent_override,
            cover.map(|c| c.pixels.as_ref()),
        );
        let next_lyric_style = desktop_lyric_style(&next_skin, &prefs.media_bar);
        self.shell
            .sync_backdrop_and_skin(hwnd, next_skin, overlay_opacity, force_backdrop);
        if self.last_lyric_style.as_ref() != Some(&next_lyric_style) {
            self.lyric_view.set_style(next_lyric_style);
            self.last_lyric_style = Some(next_lyric_style);
            self.shell.surface_occluded = false;
            self.shell.dirty = true;
        }

        let is_playing = song.is_some_and(|s| s.playing);
        if !self.show_lyrics || (!is_playing && !self.lyric_view.is_browsing()) {
            self.lyric_wake_at = None;
        } else if let Some(wake_at) = self.lyric_wake_at
            && now >= wake_at
        {
            self.lyric_wake_at = None;
            self.shell.dirty = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_current_frame(
        &mut self,
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        now: Instant,
        song: Option<&Arc<Song>>,
        fonts: &mut FontSystem,
        pointer_dip: Option<[f32; 2]>,
        pressed_control: Option<ControlSlot>,
        pressed_quick: Option<QuickSlot>,
        is_dragging: bool,
        is_resizing: bool,
        update_hit_rects: bool,
    ) -> (bool, Option<u32>) {
        let is_playing = song.is_some_and(|s| s.playing);
        let idle_wake_delay_ms = self.lyric_wake_at.map(|wake_at| {
            (wake_at
                .saturating_duration_since(now)
                .as_millis()
                .min(u128::from(u32::MAX)) as u32)
                .max(1)
        });
        let current_cover = self.current_cover.as_ref();
        let (size_px, dt) = match self.shell.prepare_render(
            gpu,
            hwnd,
            now,
            self.lyric_view.is_browsing(),
            idle_wake_delay_ms,
            |gpu, renderer| {
                if let Some(cover) = current_cover {
                    let _ = renderer.sync_cover(gpu, Some(cover));
                }
            },
        ) {
            FramePrep::Ready { size_px, dt } => (size_px, dt),
            FramePrep::Skip { next_wake_delay_ms } => return (false, next_wake_delay_ms),
        };
        let (Some(state), Some(skin)) = (self.shell.state.as_ref(), self.shell.skin.as_ref())
        else {
            return (false, None);
        };
        let [w_px, h_px] = size_px;

        let playback_dt = self.last_playback_tick.replace(now).map_or(0.0, |prev| {
            now.saturating_duration_since(prev).as_secs_f64()
        });
        let playback_ms = self.playback_clock.advance_elapsed(playback_dt);
        let scale = self.shell.dpi.max(96) as f32 / 96.0;
        let card_size_dip = [w_px as f32 / scale, h_px as f32 / scale];
        let cover_size = self.current_cover.as_ref().map(|c| c.size);
        let layout = compute_layout_with_cover(card_size_dip, self.show_lyrics, skin, cover_size);
        let quick_rects = quick_action_rects(layout.outer, self.edit_mode, skin);
        if update_hit_rects {
            state.shell.borrow_mut().card_size_dip = card_size_dip;
            let mut extra = state.extra.borrow_mut();
            extra.control_rects = layout.control_rects;
            extra.quick_rects = quick_rects.clone();
            extra.cover_rect = layout.cover_rect;
            extra.lyrics_rect = layout.lyrics_rect;
        }

        let show_quick_actions =
            self.edit_mode || (!is_dragging && !is_resizing && pointer_dip.is_some());
        let hovered_quick = if show_quick_actions && !is_dragging && !is_resizing {
            pointer_dip.and_then(|pt| hit_quick_action(&quick_rects, pt))
        } else {
            None
        };
        let hovered_slot = if is_dragging || is_resizing || hovered_quick.is_some() {
            None
        } else {
            pointer_dip.and_then(|pt| hit_control(&layout.control_rects, pt))
        };
        let button_dt = if self.shell.animating {
            dt
        } else {
            dt.min(1.0 / 60.0)
        };
        let mut buttons_animating = false;
        for slot in ControlSlot::ALL {
            let idx = slot as usize;
            let req = self.button_motions[idx].step(
                hovered_slot == Some(slot),
                pressed_control == Some(slot),
                button_dt,
            );
            if req == FrameRequest::Continue {
                buttons_animating = true;
            }
        }
        for slot in QuickSlot::ALL {
            let idx = slot.index();
            let is_hovered = show_quick_actions && hovered_quick == Some(slot);
            let is_pressed = show_quick_actions && pressed_quick == Some(slot);
            let req = self.quick_button_motions[idx].step(is_hovered, is_pressed, button_dt);
            if show_quick_actions && req == FrameRequest::Continue {
                buttons_animating = true;
            }
        }

        let lyrics_animating = if let Some(lyrics_rect) = layout.lyrics_rect {
            let req = self.lyric_view.update(
                fonts,
                skin,
                lyrics_rect,
                playback_ms,
                is_playing,
                dt,
                FontFamily::Named(&skin.typography.sans_family),
            );
            req == FrameRequest::Continue
        } else {
            false
        };
        let wake_delay_ms = if self.show_lyrics
            && (is_playing || self.lyric_view.is_browsing())
            && !lyrics_animating
        {
            self.lyric_view.next_wake_delay_ms()
        } else {
            None
        };
        self.lyric_wake_at = wake_delay_ms.map(|ms| now + Duration::from_millis(u64::from(ms)));
        self.shell.animating = lyrics_animating || buttons_animating;

        let can_seek = song.is_some_and(|s| s.supports(MediaAction::Seek));
        let hovered_lyric_rect = if self.show_lyrics && !self.edit_mode && can_seek {
            self.lyric_view.hovered_line_rect()
        } else {
            None
        };

        let can_prev = song.is_some_and(|s| s.supports(MediaAction::Previous));
        let can_play = song.is_some_and(|s| s.play_button().is_some());
        let can_next = song.is_some_and(|s| s.supports(MediaAction::Next));
        let controls = ControlVisuals {
            icons: [
                IconId::Previous,
                if is_playing {
                    IconId::Pause
                } else {
                    IconId::Play
                },
                IconId::Next,
                IconId::AppVolume,
            ],
            disabled: [!can_prev, !can_play, !can_next, false],
            active: [false; CONTROL_COUNT],
            motions: self.button_motions,
        };

        let (default_title, default_artist) = if self.backend_connected {
            ("暂无媒体播放", "播放任意音乐即可实时同步")
        } else {
            ("未连接 af-runtime 后端", "等待后端服务就绪")
        };
        let title = song
            .map(|s| s.title.as_str())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(default_title);
        let artist = song
            .map(|s| s.artist.as_str())
            .filter(|a| !a.trim().is_empty())
            .unwrap_or(default_artist);
        let caption = (!self.backend_connected).then_some("离线状态");

        let edit_visuals = (self.edit_mode || show_quick_actions).then(|| {
            let mut quick_active = [false; QUICK_ACTION_MAX_COUNT];
            quick_active[QuickSlot::Pin.index()] = self.shell.pinned;
            quick_active[QuickSlot::ToggleLyrics.index()] = self.show_lyrics;
            quick_active[QuickSlot::CycleTheme.index()] = self.shell.theme_override.is_some();
            quick_active[QuickSlot::CycleBackdrop.index()] = self.shell.backdrop_override.is_some();
            CardEditVisuals {
                edit_mode: self.edit_mode,
                show_quick_actions,
                quick_rects,
                quick_active,
                quick_motions: self.quick_button_motions,
            }
        });

        let draw_res = {
            let mut renderer_guard = state.renderer.borrow_mut();
            let Some(renderer) = renderer_guard.as_mut() else {
                return (false, None);
            };
            if let Err(err) = renderer.sync_cover(gpu, self.current_cover.as_ref()) {
                Err(err)
            } else {
                renderer.present_card_with_edit(
                    gpu,
                    self.shell.dpi,
                    skin,
                    &layout,
                    &CardContent {
                        title,
                        artist,
                        caption,
                        overlay_opacity: self.shell.overlay_opacity,
                        show_lyrics: self.show_lyrics,
                        backdrop_active: self.shell.backdrop.is_active(),
                        snapped_edges: self.shell.snapped_edges,
                        hovered_lyric_rect,
                        controls: &controls,
                    },
                    &self.lyric_view,
                    edit_visuals.as_ref(),
                    fonts,
                )
            }
        };

        if let PresentFinish::Deferred { next_wake_delay_ms } = self.shell.finish_present(
            gpu,
            hwnd,
            now,
            draw_res,
            "desktop_card_present_failed",
            |gpu, renderer| {
                if let Some(cover) = current_cover {
                    let _ = renderer.sync_cover(gpu, Some(cover));
                }
            },
        ) {
            return (false, next_wake_delay_ms);
        }

        if !self.shell.animating && !self.shell.dirty && !self.lyric_view.is_browsing() {
            self.shell.motion_clock.reset();
        }
        let wants_frame = self.shell.dirty || self.shell.animating;
        let next_wake_delay_ms = if wants_frame { None } else { wake_delay_ms };
        (wants_frame, next_wake_delay_ms)
    }

    fn ensure_created(
        &mut self,
        gpu: &mut SharedGpuContext,
        prefs: &Preferences,
    ) -> Result<(), String> {
        let mut resolved_show_lyrics = self.show_lyrics;
        self.shell.create_window(
            gpu,
            prefs,
            w!("AFD.DesktopMediaCard"),
            w!("AFD Desktop Media Card"),
            card_wndproc,
            MediaCardExtra::new(self.edit_mode),
            |saved, work_area, dpi, peer_rects| {
                let (initial, show_lyrics, pinned) = resolve_initial_rect(saved, work_area, dpi);
                resolved_show_lyrics = show_lyrics;
                let rect = if !peer_rects.is_empty() {
                    let peer_gap_px =
                        (PEER_CARD_GAP_DIP * dpi.max(96) as f32 / 96.0).round() as i32;
                    let overlap_threshold = if saved.is_some() { 0.85 } else { 0.15 };
                    clamp_rect_to_work_area(
                        avoid_peer_overlap_rect(
                            initial,
                            peer_rects,
                            work_area,
                            peer_gap_px,
                            overlap_threshold,
                        ),
                        work_area,
                    )
                } else {
                    initial
                };
                (rect, pinned)
            },
            |_, _| {},
        )?;

        self.show_lyrics = resolved_show_lyrics;
        let policy = read_motion_policy();
        self.lyric_view.set_policy(policy);
        for bm in &mut self.button_motions {
            bm.set_policy(policy);
        }
        for bm in &mut self.quick_button_motions {
            bm.set_policy(policy);
        }
        if let Some(initial_skin) = self.shell.skin.as_ref() {
            let initial_lyric_style = desktop_lyric_style(initial_skin, &prefs.media_bar);
            self.lyric_view.set_style(initial_lyric_style);
            self.last_lyric_style = Some(initial_lyric_style);
        }
        Ok(())
    }

    fn resize_and_clamp(&mut self, gpu: &SharedGpuContext, hwnd: HWND, keep_origin: bool) {
        let (display_id, work_area) = monitor_info_for_window(hwnd);
        self.shell.display_id = display_id;
        let scale = self.shell.dpi.max(96) as f32 / 96.0;
        let (tw, th) = if self.show_lyrics {
            (LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP)
        } else {
            (COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP)
        };
        let current = window_rect_of(hwnd).unwrap_or(work_area);
        let left = if keep_origin {
            current.left
        } else {
            work_area.left
        };
        let top = if keep_origin {
            current.top
        } else {
            work_area.top
        };
        let target = PixelRect {
            left,
            top,
            right: left.saturating_add((tw * scale).round() as i32),
            bottom: top.saturating_add((th * scale).round() as i32),
        };
        let clamped = clamp_rect_to_work_area(target, work_area);
        // SAFETY: 同步窗口尺寸到展开/收起状态并夹取越界，不抢焦点。
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                clamped.left,
                clamped.top,
                (clamped.right - clamped.left).max(1),
                (clamped.bottom - clamped.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        self.shell.consume_pending_resize(gpu);
    }

    fn persist_current_placement(&mut self, hwnd: HWND, client: &media::Client) {
        if let Some(placement) = self.shell.build_current_placement(hwnd, self.show_lyrics) {
            client.save_desktop_card_placement(placement);
        }
    }
}

impl Drop for DesktopMediaCard {
    fn drop(&mut self) {
        self.destroy();
    }
}

unsafe extern "system" fn card_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 仅注册于 `SharedCardWindowState<MediaCardExtra, CardSurfaceRenderer>` 窗口。
    unsafe {
        dispatch_card_wndproc::<MediaCardExtra, CardSurfaceRenderer, MediaCardHooks>(
            hwnd,
            message,
            wparam,
            lparam,
            "AF-HOST-012",
            "card_wndproc_panic",
        )
    }
}

fn next_theme_override(current: Option<&str>) -> Option<String> {
    match current.and_then(BuiltinSkinId::from_id_or_alias) {
        None => Some(BuiltinSkinId::DarkFrosted.as_str().to_owned()),
        Some(BuiltinSkinId::DarkFrosted) => Some(BuiltinSkinId::LightMinimal.as_str().to_owned()),
        Some(BuiltinSkinId::LightMinimal | BuiltinSkinId::HighContrast) => None,
    }
}

fn next_backdrop_override(
    current: Option<BackdropPreference>,
    global_default: BackdropPreference,
) -> Option<BackdropPreference> {
    let effective = current.unwrap_or(global_default);
    let next = match effective {
        BackdropPreference::Acrylic => BackdropPreference::Mica,
        BackdropPreference::Mica | BackdropPreference::MicaAlt => BackdropPreference::Solid,
        BackdropPreference::Solid => BackdropPreference::Acrylic,
    };
    (next != global_default).then_some(next)
}

fn resolve_card_skin_with_overrides(
    prefs: &Preferences,
    display_id: &str,
    theme_override: Option<&str>,
    backdrop_override: Option<BackdropPreference>,
    accent_override: &PluginAccentOverride,
    cover_pixels: Option<&[u8]>,
) -> Skin {
    let prefs_placement = prefs
        .desktop_card_placement(CARD_ID, display_id)
        .or_else(|| prefs.desktop_card_placement(CARD_ID, "primary"));
    let matches_prefs = match prefs_placement {
        Some(p) => {
            p.theme_override.as_deref() == theme_override
                && p.backdrop_override == backdrop_override
                && &p.accent_override == accent_override
        }
        None => {
            theme_override.is_none()
                && backdrop_override.is_none()
                && accent_override.is_follow_global()
        }
    };
    if matches_prefs {
        return prefs.resolve_desktop_card_skin(CARD_ID, display_id, cover_pixels);
    }
    let mut local = Preferences::default();
    local.appearance = prefs.appearance.clone();
    local.system_light = prefs.system_light;
    local.system_transparency = prefs.system_transparency;
    local.system_contrast = prefs.system_contrast;
    local.system_accent = prefs.system_accent;
    local.desktop_cards = vec![DesktopCardPlacement {
        card_id: CARD_ID.into(),
        display_id: display_id.to_owned(),
        theme_override: theme_override.map(ToOwned::to_owned),
        backdrop_override,
        accent_override: accent_override.clone(),
        ..Default::default()
    }];
    local.resolve_desktop_card_skin(CARD_ID, display_id, cover_pixels)
}

fn point_in_rect(rect: DipRect, point: [f32; 2]) -> bool {
    let [px, py] = point;
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && px.is_finite()
        && py.is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
        && px >= rect.x
        && px <= rect.x + rect.w
        && py >= rect.y
        && py <= rect.y + rect.h
}

fn format_seek_timestamp_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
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

/// 构建桌面媒体卡歌词排版样式；直接透传 `skin.typography.lyric_desktop_dip`，
/// 由 `LyricView` 内部 `resolve_desktop_font_size_dip` 识别透传并避免与 `text_scale_percent` 产生二次缩放叠加。
pub(in crate::native) fn desktop_lyric_style(
    skin: &Skin,
    media_bar: &MediaBarVisualSettings,
) -> LyricStyle {
    LyricStyle {
        font_size_dip: skin.typography.lyric_desktop_dip,
        weight: skin.typography.weights.semibold,
        translation_weight: skin.typography.weights.regular,
        show_translation: media_bar.lyrics_translation,
        show_romanization: media_bar.lyrics_romanization,
        word_by_word: media_bar.lyrics_word_by_word,
        simplified: media_bar.lyrics_simplified,
        word_effect: map_lyric_word_effect(media_bar.lyrics_word_effect),
        effect: Some(crate::native::host::map_lyric_effect_config(media_bar)),
        glow_radius_dip: f32::from(media_bar.lyrics_glow_radius_px),
        glow_strength: f32::from(media_bar.lyrics_glow_strength) / 100.0,
        spring_lift_dip: f32::from(media_bar.lyrics_spring_lift_tenths_px) / 10.0,
        inactive_blur_dip: f32::from(media_bar.lyrics_inactive_blur_tenths_px) / 10.0,
        auto_color: media_bar.lyrics_auto_color,
        custom_highlight: parse_optional_hex_color(
            media_bar.lyrics_custom_highlight_hex.as_deref(),
        ),
        custom_base: parse_optional_hex_color(media_bar.lyrics_custom_base_hex.as_deref()),
        ..LyricStyle::default()
    }
}

#[cfg(test)]
mod tests {
    use af_skin::{BuiltinSkinId, FontWeightTokens, Skin};

    use super::*;

    #[test]
    fn desktop_lyric_style_syncs_skin_typography_and_media_bar_flags() {
        let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        skin.typography.lyric_desktop_dip = 22.5;
        skin.typography.weights = FontWeightTokens {
            regular: 500,
            medium: 600,
            semibold: 700,
            bold: 800,
        };
        let media_bar = MediaBarVisualSettings {
            lyrics_translation: false,
            lyrics_romanization: true,
            lyrics_word_by_word: false,
            lyrics_simplified: true,
            ..Default::default()
        };

        let style = desktop_lyric_style(&skin, &media_bar);
        assert!((style.font_size_dip - 22.5).abs() < f32::EPSILON);
        assert_eq!(style.weight, 700);
        assert_eq!(style.translation_weight, 500);
        assert!(!style.show_translation);
        assert!(style.show_romanization);
        assert!(!style.word_by_word);
        assert!(style.simplified);

        let defaults = LyricStyle::default();
        assert!((style.translation_scale - defaults.translation_scale).abs() < f32::EPSILON);
        assert!((style.line_gap_dip - defaults.line_gap_dip).abs() < f32::EPSILON);
        assert!((style.translation_gap_dip - defaults.translation_gap_dip).abs() < f32::EPSILON);
        assert!(
            (style.horizontal_padding_dip - defaults.horizontal_padding_dip).abs() < f32::EPSILON
        );
    }

    #[test]
    fn quick_theme_and_backdrop_cycles_return_to_follow_system_and_global_default() {
        let t1 = next_theme_override(None);
        assert_eq!(t1.as_deref(), Some("dark_frosted"));
        let t2 = next_theme_override(t1.as_deref());
        assert_eq!(t2.as_deref(), Some("light_minimal"));
        let t3 = next_theme_override(t2.as_deref());
        assert_eq!(t3, None);

        let b1 = next_backdrop_override(None, BackdropPreference::Acrylic);
        assert_eq!(b1, Some(BackdropPreference::Mica));
        let b2 = next_backdrop_override(b1, BackdropPreference::Acrylic);
        assert_eq!(b2, Some(BackdropPreference::Solid));
        let b3 = next_backdrop_override(b2, BackdropPreference::Acrylic);
        assert_eq!(b3, None);
    }

    #[test]
    fn format_seek_timestamp_ms_formats_mm_ss_and_h_mm_ss() {
        assert_eq!(format_seek_timestamp_ms(0), "00:00");
        assert_eq!(format_seek_timestamp_ms(999), "00:00");
        assert_eq!(format_seek_timestamp_ms(1_000), "00:01");
        assert_eq!(format_seek_timestamp_ms(65_432), "01:05");
        assert_eq!(format_seek_timestamp_ms(3_599_999), "59:59");
        assert_eq!(format_seek_timestamp_ms(3_600_000), "1:00:00");
        assert_eq!(format_seek_timestamp_ms(3_661_000), "1:01:01");
        assert_eq!(format_seek_timestamp_ms(36_005_000), "10:00:05");
    }

    #[test]
    fn parse_optional_hex_color_handles_valid_whitespace_and_invalid_inputs() {
        assert_eq!(parse_optional_hex_color(None), None);
        assert_eq!(parse_optional_hex_color(Some("")), None);
        assert_eq!(parse_optional_hex_color(Some("   ")), None);
        assert_eq!(parse_optional_hex_color(Some("FF00AA")), None);
        assert_eq!(parse_optional_hex_color(Some("#12345")), None);
        assert_eq!(parse_optional_hex_color(Some("#GGGGGG")), None);
        assert_eq!(
            parse_optional_hex_color(Some("#12ABef")),
            Some([0x12, 0xAB, 0xEF, 255])
        );
        assert_eq!(
            parse_optional_hex_color(Some("  #12ABef80 ")),
            Some([0x12, 0xAB, 0xEF, 0x80])
        );
    }

    #[test]
    fn point_in_rect_handles_edges_outside_zero_and_non_finite_values() {
        let rect = DipRect::new(10.0, 20.0, 100.0, 40.0);
        assert!(point_in_rect(rect, [10.0, 20.0]));
        assert!(point_in_rect(rect, [110.0, 60.0]));
        assert!(point_in_rect(rect, [60.0, 40.0]));

        assert!(!point_in_rect(rect, [9.99, 20.0]));
        assert!(!point_in_rect(rect, [110.01, 20.0]));
        assert!(!point_in_rect(rect, [10.0, 19.99]));
        assert!(!point_in_rect(rect, [10.0, 60.01]));

        assert!(!point_in_rect(
            DipRect::new(10.0, 20.0, 0.0, 40.0),
            [10.0, 20.0]
        ));
        assert!(!point_in_rect(
            DipRect::new(10.0, 20.0, 100.0, -1.0),
            [50.0, 20.0]
        ));
        assert!(!point_in_rect(rect, [f32::NAN, 30.0]));
        assert!(!point_in_rect(rect, [50.0, f32::INFINITY]));
        assert!(!point_in_rect(
            DipRect::new(f32::NAN, 0.0, 50.0, 50.0),
            [10.0, 10.0]
        ));
    }

    #[test]
    fn desktop_lyric_style_maps_word_effects_glow_blur_and_custom_colors() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let pairs = [
            (LyricWordEffect::Sweep, LyricWordEffectKind::Sweep),
            (LyricWordEffect::Feather, LyricWordEffectKind::Feather),
            (LyricWordEffect::SpringLift, LyricWordEffectKind::SpringLift),
            (
                LyricWordEffect::LuminousGlow,
                LyricWordEffectKind::LuminousGlow,
            ),
            (LyricWordEffect::FocusDepth, LyricWordEffectKind::FocusDepth),
        ];
        for (contract_effect, widget_effect) in pairs {
            let media_bar = MediaBarVisualSettings {
                lyrics_word_effect: contract_effect,
                lyrics_glow_radius_px: 18,
                lyrics_glow_strength: 125,
                lyrics_inactive_blur_tenths_px: 24,
                lyrics_auto_color: false,
                lyrics_custom_highlight_hex: Some("#FF6B6B".into()),
                lyrics_custom_base_hex: Some("#A0B0C0CC".into()),
                ..Default::default()
            };
            let style = desktop_lyric_style(&skin, &media_bar);
            assert_eq!(style.word_effect, widget_effect);
            assert!((style.glow_radius_dip - 18.0).abs() < f32::EPSILON);
            assert!((style.glow_strength - 1.25).abs() < f32::EPSILON);
            assert!((style.inactive_blur_dip - 2.4).abs() < 1e-6);
            assert!(!style.auto_color);
            assert_eq!(style.custom_highlight, Some([0xFF, 0x6B, 0x6B, 255]));
            assert_eq!(style.custom_base, Some([0xA0, 0xB0, 0xC0, 0xCC]));
        }

        let invalid_colors = MediaBarVisualSettings {
            lyrics_auto_color: false,
            lyrics_custom_highlight_hex: Some("not-a-color".into()),
            lyrics_custom_base_hex: Some("   ".into()),
            ..Default::default()
        };
        let fallback_style = desktop_lyric_style(&skin, &invalid_colors);
        assert_eq!(fallback_style.custom_highlight, None);
        assert_eq!(fallback_style.custom_base, None);
    }
}
