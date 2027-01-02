//! M2 正式可嵌入桌面计时器卡片宿主（弹簧缩放变形 + 预设胶囊 + 自定义任务标签 + 计次列表 + 完成态呼吸）。

use std::time::{Duration, Instant};

use af_contract::{
    settings::DesktopCardPlacement,
    timer::{
        Action as TimerAction, Mode as TimerMode, Snapshot as TimerSnapshot, State as TimerState,
    },
};
use af_motion::{FrameRequest, MotionPolicy};
use af_render::{FontSystem, Rect as DipRect};
use af_widgets::{
    ButtonMotion, HoverTip, WheelRoute, next_timer_tick_delay_ms, resolve_timer_display,
    route_wheel,
};
use windows::{
    Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    core::w,
};

use super::{
    laps::{LapRecorder, QUICK_PRESET_COUNT, QUICK_PRESET_MINUTES, next_task_label},
    layout::{
        ACTION_COUNT, DEFAULT_HEIGHT_DIP, DEFAULT_WIDTH_DIP, MAX_HEIGHT_DIP, MAX_WIDTH_DIP,
        MIN_HEIGHT_DIP, MIN_WIDTH_DIP, QUICK_COUNT, TAB_COUNT, TIMER_CARD_ID, TimerCardControlId,
        TimerCardModeTab, TimerControlSlot, TimerQuickSlot, build_timer_card_controls,
        clamp_timer_rect_size, compute_timer_layout_for_mode, hit_rect_opt, hit_timer_action,
        hit_timer_preset, hit_timer_quick, hit_timer_tab, resolve_initial_timer_rect,
        resolve_initial_timer_rect_avoiding_peers, timer_mode_tab_for_mode,
    },
    motion::TimerCardMotion,
    render::{TimerCardContent, TimerCardRenderer, format_next_phase_preview},
};
use crate::native::{
    desktop_card::{PixelRect, ResizeSizeBoundsDip, read_motion_policy},
    desktop_card_shell::{
        CardInputHooks, DesktopCardShell, FramePrep, LeftDownOutcome, OcclusionState,
        PresentFinish, ShellWindowEvents, SyncGate, apply_pinned_zorder, dip_rect_to_screen_rect,
        dispatch_card_wndproc, monitor_info_for_window,
    },
    gpu_context::SharedGpuContext,
    overlays::audio_shared::WHEEL_NOTCH,
    preferences::Preferences,
};

const WHEEL_DURATION_STEP_MS: i64 = 60_000;
const LAP_ROW_SCROLL_STEP_DIP: f32 = 22.0;
const TIMER_CARD_RESIZE_BOUNDS: ResizeSizeBoundsDip = ResizeSizeBoundsDip {
    min_width_dip: MIN_WIDTH_DIP,
    min_height_dip: MIN_HEIGHT_DIP,
    max_width_dip: Some(MAX_WIDTH_DIP),
    max_height_dip: Some(MAX_HEIGHT_DIP),
};

#[derive(Clone, Debug, PartialEq)]
pub(in crate::native) struct TimerCardHoverTip {
    pub control_id: TimerCardControlId,
    pub tip: HoverTip,
    pub anchor_rect: RECT,
    pub work_area: RECT,
    pub dpi: u32,
}

#[derive(Clone, Debug, Default)]
pub(in crate::native) struct TimerCardTickResult {
    pub wants_frame: bool,
    pub next_wake_delay_ms: Option<u32>,
    pub timer_actions: Vec<TimerAction>,
    pub task_label_to_save: Option<String>,
    pub context_menu: Option<POINT>,
    pub placement_to_save: Option<DesktopCardPlacement>,
    pub disable_card: bool,
    pub placement_changed: bool,
    pub system_appearance_changed: bool,
    pub hovered_control_tip: Option<TimerCardHoverTip>,
}

struct TimerCardExtra {
    tab_rects: [DipRect; TAB_COUNT],
    quick_rects: [DipRect; QUICK_COUNT],
    action_rects: [DipRect; ACTION_COUNT],
    preset_rects: [DipRect; QUICK_PRESET_COUNT],
    task_label_rect: Option<DipRect>,
    clear_laps_rect: Option<DipRect>,
    extra_rect: Option<DipRect>,
    hovered_id: Option<TimerCardControlId>,
    pressed_id: Option<TimerCardControlId>,
    clicked_id: Option<TimerCardControlId>,
}

impl Default for TimerCardExtra {
    fn default() -> Self {
        let empty = DipRect::new(0.0, 0.0, 0.0, 0.0);
        Self {
            tab_rects: [empty; TAB_COUNT],
            quick_rects: [empty; QUICK_COUNT],
            action_rects: [empty; ACTION_COUNT],
            preset_rects: [empty; QUICK_PRESET_COUNT],
            task_label_rect: None,
            clear_laps_rect: None,
            extra_rect: None,
            hovered_id: None,
            pressed_id: None,
            clicked_id: None,
        }
    }
}

impl TimerCardExtra {
    fn hit_any(&self, dip: [f32; 2]) -> Option<TimerCardControlId> {
        if let Some(q) = hit_timer_quick(&self.quick_rects, dip) {
            return Some(TimerCardControlId::Quick(q));
        }
        if let Some(t) = hit_timer_tab(&self.tab_rects, dip) {
            return Some(TimerCardControlId::Tab(t));
        }
        if hit_rect_opt(self.task_label_rect, dip) {
            return Some(TimerCardControlId::TaskLabel);
        }
        if let Some(a) = hit_timer_action(&self.action_rects, dip) {
            return Some(TimerCardControlId::Action(a));
        }
        if let Some(idx) = hit_timer_preset(&self.preset_rects, dip) {
            return Some(TimerCardControlId::Preset(idx));
        }
        if hit_rect_opt(self.clear_laps_rect, dip) {
            return Some(TimerCardControlId::ClearLaps);
        }
        None
    }
}

struct TimerCardHooks;

impl CardInputHooks<TimerCardExtra> for TimerCardHooks {
    fn is_over_control(extra: &TimerCardExtra, _shell: &ShellWindowEvents, dip: [f32; 2]) -> bool {
        extra.hit_any(dip).is_some()
    }

    fn on_hover_move(
        extra: &mut TimerCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
        _was_outside: bool,
    ) -> bool {
        let next = extra.hit_any(dip);
        if next != extra.hovered_id {
            extra.hovered_id = next;
            shell.paint = true;
        }
        next.is_some()
    }

    fn on_mouse_leave(
        extra: &mut TimerCardExtra,
        shell: &mut ShellWindowEvents,
        _had_pointer: bool,
    ) {
        if extra.hovered_id.take().is_some() {
            shell.paint = true;
        }
    }

    fn on_left_down(
        extra: &mut TimerCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
    ) -> LeftDownOutcome {
        if let Some(id) = extra.hit_any(dip) {
            extra.hovered_id = Some(id);
            extra.pressed_id = Some(id);
            shell.paint = true;
            LeftDownOutcome::ControlCaptured
        } else {
            LeftDownOutcome::FallbackToShell
        }
    }

    fn on_left_up(
        extra: &mut TimerCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
        _drag_moved: Option<bool>,
    ) {
        if let Some(pressed) = extra.pressed_id.take() {
            if Some(pressed) == extra.hit_any(dip) {
                extra.clicked_id = Some(pressed);
            }
            shell.paint = true;
        }
    }

    fn on_cancel_interaction(extra: &mut TimerCardExtra, shell: &mut ShellWindowEvents) {
        if extra.pressed_id.take().is_some() {
            shell.paint = true;
        }
    }
}

/// 嵌入 `desktop_loop` 的正式桌面计时器卡片宿主。
pub(in crate::native) struct DesktopTimerCard {
    shell: DesktopCardShell<TimerCardExtra, TimerCardRenderer>,
    last_snapshot: Option<TimerSnapshot>,
    last_rendered_digits: String,
    last_rendered_progress_bits: Option<u32>,
    tick_wake_at: Option<Instant>,
    card_motion: TimerCardMotion,
    laps: LapRecorder,
    tab_motions: [ButtonMotion; TAB_COUNT],
    quick_motions: [ButtonMotion; QUICK_COUNT],
    action_motions: [ButtonMotion; ACTION_COUNT],
}

impl Default for DesktopTimerCard {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopTimerCard {
    pub(in crate::native) fn new() -> Self {
        let policy = MotionPolicy::Standard;
        Self {
            shell: DesktopCardShell::new(
                TIMER_CARD_ID,
                "AF-HOST-014",
                TIMER_CARD_RESIZE_BOUNDS,
                [DEFAULT_WIDTH_DIP, DEFAULT_HEIGHT_DIP],
            ),
            last_snapshot: None,
            last_rendered_digits: String::new(),
            last_rendered_progress_bits: None,
            tick_wake_at: None,
            card_motion: TimerCardMotion::new(policy),
            laps: LapRecorder::default(),
            tab_motions: [ButtonMotion::new(policy); TAB_COUNT],
            quick_motions: [ButtonMotion::new(policy); QUICK_COUNT],
            action_motions: [ButtonMotion::new(policy); ACTION_COUNT],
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

    pub(in crate::native) fn is_dragging(&self) -> bool {
        self.shell.is_dragging()
    }

    pub(in crate::native) fn window_rect(&self) -> Option<RECT> {
        self.shell.window_rect()
    }

    pub(in crate::native) fn cancel_drag(&mut self) -> bool {
        self.shell.cancel_drag(|extra| {
            extra.pressed_id = None;
            false
        })
    }

    pub(in crate::native) fn monitor_rect(&self) -> Option<RECT> {
        self.shell.monitor_rect()
    }

    pub(in crate::native) fn release_scratch(&mut self) {
        self.shell.release_scratch();
    }

    pub(in crate::native) fn release_targets(&mut self) {
        self.shell.release_targets();
    }

    pub(in crate::native) fn release_gpu_surface(&mut self) {
        self.shell.release_gpu_surface();
    }

    pub(in crate::native) fn destroy(&mut self) {
        self.shell.destroy();
        self.clear_timer_state();
    }

    fn clear_timer_state(&mut self) {
        self.last_snapshot = None;
        self.last_rendered_digits.clear();
        self.last_rendered_progress_bits = None;
        self.tick_wake_at = None;
        self.card_motion.reset();
    }

    fn apply_motion_policy(&mut self, policy: MotionPolicy) {
        self.card_motion.set_policy(policy);
        for bm in &mut self.tab_motions {
            bm.set_policy(policy);
        }
        for bm in &mut self.quick_motions {
            bm.set_policy(policy);
        }
        for bm in &mut self.action_motions {
            bm.set_policy(policy);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn sync(
        &mut self,
        gpu: &mut SharedGpuContext,
        enabled: bool,
        snapshot: &TimerSnapshot,
        now_unix_ms: i64,
        prefs: &Preferences,
        cover_pixels: Option<&[u8]>,
        fonts: &mut FontSystem,
        occluded: bool,
        allow_animation_present: bool,
    ) -> TimerCardTickResult {
        let mut result = TimerCardTickResult::default();
        let now = Instant::now();
        let hwnd = match self.shell.prepare_sync_gate(gpu, enabled, now) {
            SyncGate::Disabled => {
                self.clear_timer_state();
                return result;
            }
            SyncGate::Skip(delay_ms) => {
                result.next_wake_delay_ms = delay_ms;
                return result;
            }
            SyncGate::NeedCreate => {
                if self
                    .shell
                    .create_window(
                        gpu,
                        prefs,
                        w!("AFDesktop.TimerCard"),
                        w!("AFD Desktop Timer Card"),
                        timer_card_wndproc,
                        TimerCardExtra::default(),
                        resolve_initial_timer_rect_avoiding_peers,
                        |_shell, _saved| {},
                    )
                    .is_err()
                {
                    let delay_ms =
                        self.shell
                            .record_init_failure(gpu, now, "timer_card_init_failed");
                    self.clear_timer_state();
                    result.next_wake_delay_ms = Some(delay_ms);
                    return result;
                }
                self.shell.mark_init_succeeded(gpu);
                self.apply_motion_policy(read_motion_policy());
                let Some(hwnd) = self.shell.hwnd() else {
                    return result;
                };
                hwnd
            }
            SyncGate::Ready(hwnd) => hwnd,
        };

        let ev = self.shell.drain_events(gpu);
        if let Some(pt) = ev.context_menu {
            self.card_motion.acknowledge_completion();
            result.context_menu = Some(pt);
        }
        let (clicked_id, pressed_id) = self.shell.state.as_ref().map_or((None, None), |state| {
            let mut extra = state.extra.borrow_mut();
            (extra.clicked_id.take(), extra.pressed_id)
        });
        if ev.destroyed {
            let delay_ms = self.shell.handle_destroyed(now);
            self.clear_timer_state();
            result.next_wake_delay_ms = Some(delay_ms);
            return result;
        }
        if ev.close_hidden {
            self.shell.handle_close_hidden();
            self.clear_timer_state();
            result.disable_card = true;
            return result;
        }
        self.shell.close_hidden = false;

        match self.shell.update_visibility_and_occlusion(hwnd, occluded) {
            OcclusionState::Hidden | OcclusionState::Occluded => {
                self.tick_wake_at = None;
                return result;
            }
            OcclusionState::Visible {
                woke_from_occlusion,
            } => {
                if woke_from_occlusion {
                    self.tick_wake_at = None;
                }
            }
        }

        let mut force_backdrop = false;
        if ev.reapply_system || ev.display_changed {
            if ev.reapply_system {
                result.system_appearance_changed = true;
                self.apply_motion_policy(read_motion_policy());
                self.shell.backdrop.invalidate();
                force_backdrop = true;
            }
            self.shell.clear_surface_backoff();
            self.shell.dirty = true;
        }

        // 同步完成态柔和呼吸提示（任意点击/拖动/滚轮立即确认停止）
        self.card_motion
            .sync_completed(snapshot.state == TimerState::Completed);
        if clicked_id.is_some() || ev.is_dragging || ev.is_resizing || !ev.wheel_events.is_empty() {
            self.card_motion.acknowledge_completion();
        }

        let active_tab = timer_mode_tab_for_mode(snapshot.mode);
        let display = resolve_timer_display(snapshot, now_unix_ms);

        // 处理控件点击
        if let Some(id) = clicked_id {
            match id {
                TimerCardControlId::Quick(TimerQuickSlot::Pin) => {
                    self.shell.pinned = !self.shell.pinned;
                    apply_pinned_zorder(hwnd, self.shell.pinned);
                    if let Some(placement) = self.shell.build_current_placement(hwnd, false) {
                        result.placement_to_save = Some(placement);
                        result.placement_changed = true;
                    }
                }
                TimerCardControlId::Quick(TimerQuickSlot::Close) => {
                    self.shell.handle_close_hidden();
                    self.clear_timer_state();
                    result.disable_card = true;
                    return result;
                }
                TimerCardControlId::Tab(tab) => {
                    if tab != active_tab {
                        let mode = match tab {
                            TimerCardModeTab::Pomodoro => {
                                TimerMode::Pomodoro(prefs.timer_pomodoro_config())
                            }
                            other => other.default_mode(),
                        };
                        result.timer_actions.push(TimerAction::SetMode { mode });
                    }
                }
                TimerCardControlId::TaskLabel => {
                    let next = next_task_label(&prefs.timer.task_label);
                    result.task_label_to_save = Some(next.to_owned());
                }
                TimerCardControlId::Action(TimerControlSlot::Reset) => {
                    if display.is_stopwatch {
                        self.laps.clear();
                    }
                    result.timer_actions.push(TimerAction::Reset);
                }
                TimerCardControlId::Action(TimerControlSlot::ToggleRun) => {
                    let action = match snapshot.state {
                        TimerState::Running => TimerAction::Pause,
                        TimerState::Paused => TimerAction::Resume,
                        TimerState::Idle | TimerState::Completed => TimerAction::Start {
                            mode: snapshot.mode,
                        },
                    };
                    result.timer_actions.push(action);
                }
                TimerCardControlId::Action(TimerControlSlot::SkipOrLap) => {
                    if display.is_stopwatch && display.is_running {
                        let (live_elapsed, _) = snapshot.interpolate(now_unix_ms);
                        self.laps.record(live_elapsed);
                    } else if display.is_pomodoro {
                        result.timer_actions.push(TimerAction::SkipPhase);
                    }
                }
                TimerCardControlId::Action(TimerControlSlot::Presets) => {
                    if let Some(anchor) = self
                        .shell
                        .state
                        .as_ref()
                        .and_then(|s| {
                            let rect =
                                s.extra.borrow().action_rects[TimerControlSlot::Presets.index()];
                            dip_rect_to_screen_rect(hwnd, rect, self.shell.dpi)
                        })
                        .map(|r| POINT {
                            x: r.left,
                            y: r.bottom,
                        })
                    {
                        result.context_menu = Some(anchor);
                    }
                }
                TimerCardControlId::Preset(idx) => {
                    if let Some(&mins) = QUICK_PRESET_MINUTES.get(idx) {
                        result.timer_actions.push(TimerAction::Start {
                            mode: TimerMode::Countdown {
                                duration_ms: u64::from(mins) * 60 * 1_000,
                            },
                        });
                    }
                }
                TimerCardControlId::ClearLaps => {
                    self.laps.clear();
                }
            }
            self.shell.dirty = true;
        }

        if ev.persist_placement {
            if let Some(placement) = self.shell.clamp_after_interaction_and_build_placement(
                gpu,
                hwnd,
                false,
                |rect, work, dpi| clamp_timer_rect_size(rect, work, dpi, None),
            ) {
                result.placement_to_save = Some(placement);
                result.placement_changed = true;
            }
        } else if !ev.is_dragging && !ev.is_resizing {
            self.shell.sync_external_placement(
                gpu,
                hwnd,
                prefs,
                |saved, work_area, dpi| resolve_initial_timer_rect(Some(saved), work_area, dpi),
                |display_id| {
                    prefs.resolve_desktop_card_skin(TIMER_CARD_ID, display_id, cover_pixels)
                },
                |_saved| {},
            );
        }

        let overlay_opacity =
            (f32::from(prefs.appearance.card_overlay_opacity) / 100.0).clamp(0.0, 1.0);
        let next_skin =
            prefs.resolve_desktop_card_skin(TIMER_CARD_ID, &self.shell.display_id, cover_pixels);
        self.shell
            .sync_backdrop_and_skin(hwnd, next_skin, overlay_opacity, force_backdrop);

        let progress_bits = display.progress.map(f32::to_bits);
        if self.last_snapshot.as_ref() != Some(snapshot)
            || self.last_rendered_digits != display.digits
            || self.last_rendered_progress_bits != progress_bits
        {
            self.last_snapshot = Some(snapshot.clone());
            self.shell.dirty = true;
        }
        if snapshot.state == TimerState::Running {
            if self.tick_wake_at.is_some_and(|at| now >= at) {
                self.shell.dirty = true;
            }
        } else {
            self.tick_wake_at = None;
        }

        // 滚轮路由（计次列表优先独占滚动，防止误改时长）与双级 HoverTip
        let card_size_px = self.shell.card_size_px();
        if !ev.is_dragging
            && !ev.is_resizing
            && (ev.pointer_dip.is_some() || !ev.wheel_events.is_empty())
            && let (Some(skin), Some([w_px, h_px])) = (self.shell.skin.as_ref(), card_size_px)
        {
            let scale = self.shell.dpi.max(96) as f32 / 96.0;
            let card_size_dip = [w_px as f32 / scale, h_px as f32 / scale];
            let layout = compute_timer_layout_for_mode([0.0, 0.0], card_size_dip, active_tab, skin);
            let controls =
                build_timer_card_controls(&layout, active_tab, self.shell.pinned, &display);

            if !ev.wheel_events.is_empty() {
                let mut notches: i32 = 0;
                for &(pt_dip, delta) in &ev.wheel_events {
                    if display.is_stopwatch && hit_rect_opt(layout.extra_rect, pt_dip) {
                        let step =
                            -(f32::from(delta) / WHEEL_NOTCH as f32) * LAP_ROW_SCROLL_STEP_DIP;
                        if self.laps.scroll_by(step) {
                            self.shell.dirty = true;
                        }
                        continue;
                    }
                    let route = route_wheel(&controls, pt_dip);
                    let accepts_adjust = matches!(
                        route,
                        WheelRoute::Control(TimerCardControlId::Action(
                            TimerControlSlot::ToggleRun
                        )) | WheelRoute::Container
                    );
                    if accepts_adjust && !display.is_stopwatch {
                        self.shell.wheel_accum =
                            self.shell.wheel_accum.saturating_add(i32::from(delta));
                        let steps = self.shell.wheel_accum / WHEEL_NOTCH;
                        if steps != 0 {
                            self.shell.wheel_accum -= steps * WHEEL_NOTCH;
                            notches = notches.saturating_add(steps);
                        }
                    }
                }
                if notches != 0 {
                    result.timer_actions.push(TimerAction::AdjustDuration {
                        delta_ms: i64::from(notches).saturating_mul(WHEEL_DURATION_STEP_MS),
                    });
                    self.shell.dirty = true;
                }
            }

            if let Some(pt_dip) = ev.pointer_dip
                && let Some(ctrl) = controls.iter().find(|c| c.hit_test(pt_dip))
            {
                let (_, work_area) = monitor_info_for_window(hwnd);
                if let Some(anchor_rect) =
                    dip_rect_to_screen_rect(hwnd, ctrl.bounds, self.shell.dpi)
                {
                    result.hovered_control_tip = Some(TimerCardHoverTip {
                        control_id: ctrl.id,
                        tip: ctrl.tip.clone(),
                        anchor_rect,
                        work_area: work_area.into(),
                        dpi: self.shell.dpi,
                    });
                }
            }
        }

        if !self.shell.dirty && self.shell.animating && !allow_animation_present {
            result.wants_frame = true;
            return result;
        }

        let tick_delay_ms = next_timer_tick_delay_ms(snapshot, now_unix_ms);
        self.tick_wake_at = tick_delay_ms.map(|ms| now + Duration::from_millis(u64::from(ms)));

        let next_phase_preview = format_next_phase_preview(snapshot);
        let (wants_frame, retry_delay_ms) = self.render_current_frame(
            gpu,
            hwnd,
            now,
            active_tab,
            &display,
            &prefs.timer.task_label,
            next_phase_preview.as_deref(),
            fonts,
            ev.pointer_dip,
            pressed_id,
            ev.is_dragging,
            ev.is_resizing,
        );
        result.wants_frame = wants_frame;
        result.next_wake_delay_ms = if wants_frame {
            None
        } else {
            retry_delay_ms.or(tick_delay_ms)
        };
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn render_current_frame(
        &mut self,
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        now: Instant,
        active_tab: TimerCardModeTab,
        display: &af_widgets::TimerDisplayData,
        task_label: &str,
        next_phase_preview: Option<&str>,
        fonts: &mut FontSystem,
        pointer_dip: Option<[f32; 2]>,
        pressed_id: Option<TimerCardControlId>,
        is_dragging: bool,
        is_resizing: bool,
    ) -> (bool, Option<u32>) {
        let ([w_px, h_px], dt) =
            match self
                .shell
                .prepare_render(gpu, hwnd, now, false, None, |_, _| {})
            {
                FramePrep::Ready { size_px, dt } => (size_px, dt),
                FramePrep::Skip { next_wake_delay_ms } => return (false, next_wake_delay_ms),
            };
        let (Some(state), Some(skin)) = (self.shell.state.as_ref(), self.shell.skin.as_ref())
        else {
            return (false, None);
        };

        let scale = self.shell.dpi.max(96) as f32 / 96.0;
        let card_size_dip = [w_px as f32 / scale, h_px as f32 / scale];
        let layout = compute_timer_layout_for_mode([0.0, 0.0], card_size_dip, active_tab, skin);

        if let Some(extra_rect) = layout.extra_rect {
            let content_h = self.laps.entries().len() as f32 * 22.0;
            let vp_h = (extra_rect.h - 28.0).max(0.0);
            self.laps.set_max_scroll_dip((content_h - vp_h).max(0.0));
        }
        {
            state.shell.borrow_mut().card_size_dip = card_size_dip;
            let mut extra = state.extra.borrow_mut();
            extra.tab_rects = layout.tab_rects;
            extra.quick_rects = layout.quick_rects;
            extra.action_rects = layout.action_rects;
            extra.preset_rects = layout.preset_rects;
            extra.task_label_rect = layout.task_label_rect;
            extra.clear_laps_rect = layout.clear_laps_rect;
            extra.extra_rect = layout.extra_rect;
        }

        let hovered_id = if is_dragging || is_resizing {
            None
        } else {
            pointer_dip.and_then(|pt| state.extra.borrow().hit_any(pt))
        };

        let motion_dt = if self.shell.animating {
            dt
        } else {
            dt.min(1.0 / 60.0)
        };
        let mut animating = false;
        for tab in TimerCardModeTab::ALL {
            let req = self.tab_motions[tab.index()].step(
                hovered_id == Some(TimerCardControlId::Tab(tab)),
                pressed_id == Some(TimerCardControlId::Tab(tab)),
                motion_dt,
            );
            if req == FrameRequest::Continue {
                animating = true;
            }
        }
        for slot in TimerQuickSlot::ALL {
            let req = self.quick_motions[slot.index()].step(
                hovered_id == Some(TimerCardControlId::Quick(slot)),
                pressed_id == Some(TimerCardControlId::Quick(slot)),
                motion_dt,
            );
            if req == FrameRequest::Continue {
                animating = true;
            }
        }
        for slot in TimerControlSlot::ALL {
            let disabled = match slot {
                TimerControlSlot::SkipOrLap => {
                    if display.is_stopwatch {
                        !display.is_running
                    } else {
                        !display.is_pomodoro
                    }
                }
                _ => false,
            };
            let req = self.action_motions[slot.index()].step(
                !disabled && hovered_id == Some(TimerCardControlId::Action(slot)),
                !disabled && pressed_id == Some(TimerCardControlId::Action(slot)),
                motion_dt,
            );
            if req == FrameRequest::Continue {
                animating = true;
            }
        }

        let has_extra =
            active_tab == TimerCardModeTab::Pomodoro || active_tab == TimerCardModeTab::Stopwatch;
        self.card_motion
            .set_targets(layout.motion_targets(has_extra));
        let (motion_snap, card_animating) = self.card_motion.step(motion_dt);
        animating |= card_animating;
        self.shell.animating = animating;

        let hovered_preset = match hovered_id {
            Some(TimerCardControlId::Preset(idx)) => Some(idx),
            _ => None,
        };
        let content = TimerCardContent {
            display,
            active_tab,
            pinned: self.shell.pinned,
            snapped: self.shell.snapped_edges,
            task_label,
            next_phase_preview,
            laps: self.laps.entries(),
            laps_scroll_dip: self.laps.scroll_dip(),
            motion: motion_snap,
            hovered_preset,
            hovered_task_label: hovered_id == Some(TimerCardControlId::TaskLabel),
            hovered_clear_laps: hovered_id == Some(TimerCardControlId::ClearLaps),
        };
        let draw_res = {
            let mut renderer_guard = state.renderer.borrow_mut();
            let Some(renderer) = renderer_guard.as_mut() else {
                return (false, None);
            };
            renderer.present_timer_card(
                gpu,
                self.shell.dpi,
                skin,
                &layout,
                &content,
                self.tab_motions,
                self.quick_motions,
                self.action_motions,
                self.shell.backdrop.is_active(),
                self.shell.overlay_opacity,
                fonts,
            )
        };

        match self.shell.finish_present(
            gpu,
            hwnd,
            now,
            draw_res,
            "timer_card_present_failed",
            |_, _| {},
        ) {
            PresentFinish::Presented => {
                self.last_rendered_digits.clone_from(&display.digits);
                self.last_rendered_progress_bits = display.progress.map(f32::to_bits);
            }
            PresentFinish::Deferred { next_wake_delay_ms } => {
                return (false, next_wake_delay_ms);
            }
        }

        if !self.shell.animating && !self.shell.dirty {
            self.shell.motion_clock.reset();
        }
        (self.shell.dirty || self.shell.animating, None)
    }
}

impl Drop for DesktopTimerCard {
    fn drop(&mut self) {
        self.destroy();
    }
}

unsafe extern "system" fn timer_card_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `AFDesktop.TimerCard` 窗口仅挂载 `SharedCardWindowState<TimerCardExtra, TimerCardRenderer>`。
    unsafe {
        dispatch_card_wndproc::<TimerCardExtra, TimerCardRenderer, TimerCardHooks>(
            hwnd,
            message,
            wparam,
            lparam,
            "AF-HOST-014",
            "timer_card_wndproc_panic",
        )
    }
}
