//! M2 正式可嵌入桌面计时器卡片宿主（零自建消息循环，复用 `DesktopCardShell` 并由 `desktop_loop` 每帧驱动）。
//!
//! - 惰性创建：未启用时不注册/创建 HWND，也不申请 DX12 / `wgpu` 资源。
//! - 严格 RAII：`destroy()` 与 `Drop` 均经 `DesktopCardShell` 先释放 `wgpu::Surface` / 渲染器，再清零 `GWLP_USERDATA` 并 `DestroyWindow`。
//! - 按需渲染：静止、暂停、隐藏或全遮挡时返回 `wants_frame = false`，零后台重绘与计时器唤醒。

use std::time::{Duration, Instant};

use af_contract::{
    settings::DesktopCardPlacement,
    timer::{Action as TimerAction, Snapshot as TimerSnapshot, State as TimerState},
};
use af_motion::{FrameRequest, MotionPolicy};
use af_render::FontSystem;
use af_widgets::{
    ButtonMotion, HoverTip, WheelRoute, next_timer_tick_delay_ms, resolve_timer_display,
    route_wheel,
};
use windows::{
    Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    core::w,
};

use super::{
    layout::{
        ACTION_COUNT, DEFAULT_HEIGHT_DIP, DEFAULT_WIDTH_DIP, MAX_HEIGHT_DIP, MAX_WIDTH_DIP,
        MIN_HEIGHT_DIP, MIN_WIDTH_DIP, QUICK_COUNT, TAB_COUNT, TIMER_CARD_ID, TimerCardControlId,
        TimerCardModeTab, TimerControlSlot, TimerQuickSlot, build_timer_card_controls,
        clamp_timer_rect_size, compute_timer_layout, hit_timer_action, hit_timer_quick,
        hit_timer_tab, resolve_initial_timer_rect, resolve_initial_timer_rect_avoiding_peers,
        timer_mode_tab_for_mode,
    },
    render::{TimerCardContent, TimerCardRenderer},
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
const TIMER_CARD_RESIZE_BOUNDS: ResizeSizeBoundsDip = ResizeSizeBoundsDip {
    min_width_dip: MIN_WIDTH_DIP,
    min_height_dip: MIN_HEIGHT_DIP,
    max_width_dip: Some(MAX_WIDTH_DIP),
    max_height_dip: Some(MAX_HEIGHT_DIP),
};

/// 桌面计时器卡片当前悬停控件的双级提示与锚点矩形（供外层统一路由 ToolTip）。
#[derive(Clone, Debug, PartialEq)]
pub(in crate::native) struct TimerCardHoverTip {
    pub control_id: TimerCardControlId,
    pub tip: HoverTip,
    pub anchor_rect: RECT,
    pub work_area: RECT,
    pub dpi: u32,
}

/// 单次 `DesktopTimerCard::sync` 返回的帧调度与外层动作请求。
#[derive(Clone, Debug, Default)]
pub(in crate::native) struct TimerCardTickResult {
    pub wants_frame: bool,
    pub next_wake_delay_ms: Option<u32>,
    pub timer_actions: Vec<TimerAction>,
    pub context_menu: Option<POINT>,
    pub placement_to_save: Option<DesktopCardPlacement>,
    pub disable_card: bool,
    pub placement_changed: bool,
    pub system_appearance_changed: bool,
    pub hovered_control_tip: Option<TimerCardHoverTip>,
}

struct TimerCardExtra {
    tab_rects: [af_render::Rect; TAB_COUNT],
    quick_rects: [af_render::Rect; QUICK_COUNT],
    action_rects: [af_render::Rect; ACTION_COUNT],
    hovered_tab: Option<TimerCardModeTab>,
    hovered_quick: Option<TimerQuickSlot>,
    hovered_action: Option<TimerControlSlot>,
    pressed_tab: Option<TimerCardModeTab>,
    clicked_tab: Option<TimerCardModeTab>,
    pressed_quick: Option<TimerQuickSlot>,
    clicked_quick: Option<TimerQuickSlot>,
    pressed_action: Option<TimerControlSlot>,
    clicked_action: Option<TimerControlSlot>,
}

impl Default for TimerCardExtra {
    fn default() -> Self {
        let empty = af_render::Rect::new(0.0, 0.0, 0.0, 0.0);
        Self {
            tab_rects: [empty; TAB_COUNT],
            quick_rects: [empty; QUICK_COUNT],
            action_rects: [empty; ACTION_COUNT],
            hovered_tab: None,
            hovered_quick: None,
            hovered_action: None,
            pressed_tab: None,
            clicked_tab: None,
            pressed_quick: None,
            clicked_quick: None,
            pressed_action: None,
            clicked_action: None,
        }
    }
}

struct TimerCardHooks;

impl CardInputHooks<TimerCardExtra> for TimerCardHooks {
    fn is_over_control(extra: &TimerCardExtra, _shell: &ShellWindowEvents, dip: [f32; 2]) -> bool {
        hit_timer_quick(&extra.quick_rects, dip).is_some()
            || hit_timer_tab(&extra.tab_rects, dip).is_some()
            || hit_timer_action(&extra.action_rects, dip).is_some()
    }

    fn on_hover_move(
        extra: &mut TimerCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
        _was_outside: bool,
    ) -> bool {
        let next_quick = hit_timer_quick(&extra.quick_rects, dip);
        let next_tab = if next_quick.is_some() {
            None
        } else {
            hit_timer_tab(&extra.tab_rects, dip)
        };
        let next_action = if next_quick.is_some() || next_tab.is_some() {
            None
        } else {
            hit_timer_action(&extra.action_rects, dip)
        };
        if next_quick != extra.hovered_quick
            || next_tab != extra.hovered_tab
            || next_action != extra.hovered_action
        {
            extra.hovered_quick = next_quick;
            extra.hovered_tab = next_tab;
            extra.hovered_action = next_action;
            shell.paint = true;
        }
        next_quick.is_some() || next_tab.is_some() || next_action.is_some()
    }

    fn on_mouse_leave(
        extra: &mut TimerCardExtra,
        shell: &mut ShellWindowEvents,
        _had_pointer: bool,
    ) {
        let cleared_tab = extra.hovered_tab.take().is_some();
        let cleared_quick = extra.hovered_quick.take().is_some();
        let cleared_action = extra.hovered_action.take().is_some();
        if cleared_tab || cleared_quick || cleared_action {
            shell.paint = true;
        }
    }

    fn on_left_down(
        extra: &mut TimerCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
    ) -> LeftDownOutcome {
        if let Some(quick) = hit_timer_quick(&extra.quick_rects, dip) {
            extra.hovered_quick = Some(quick);
            extra.pressed_quick = Some(quick);
            shell.paint = true;
            LeftDownOutcome::ControlCaptured
        } else if let Some(tab) = hit_timer_tab(&extra.tab_rects, dip) {
            extra.hovered_tab = Some(tab);
            extra.pressed_tab = Some(tab);
            shell.paint = true;
            LeftDownOutcome::ControlCaptured
        } else if let Some(action) = hit_timer_action(&extra.action_rects, dip) {
            extra.hovered_action = Some(action);
            extra.pressed_action = Some(action);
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
        if let Some(pressed) = extra.pressed_quick.take() {
            if Some(pressed) == hit_timer_quick(&extra.quick_rects, dip) {
                extra.clicked_quick = Some(pressed);
            }
            shell.paint = true;
        }
        if let Some(pressed) = extra.pressed_tab.take() {
            if Some(pressed) == hit_timer_tab(&extra.tab_rects, dip) {
                extra.clicked_tab = Some(pressed);
            }
            shell.paint = true;
        }
        if let Some(pressed) = extra.pressed_action.take() {
            if Some(pressed) == hit_timer_action(&extra.action_rects, dip) {
                extra.clicked_action = Some(pressed);
            }
            shell.paint = true;
        }
    }

    fn on_cancel_interaction(extra: &mut TimerCardExtra, shell: &mut ShellWindowEvents) {
        let cleared_tab = extra.pressed_tab.take().is_some();
        let cleared_quick = extra.pressed_quick.take().is_some();
        let cleared_action = extra.pressed_action.take().is_some();
        if cleared_tab || cleared_quick || cleared_action {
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
    /// 惰性构造：不创建窗口，不申请 GPU 资源。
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

    /// 取消进行中的拖动或缩放并回滚至起点矩形（供全局 `Esc` 保底调用）。
    pub(in crate::native) fn cancel_drag(&mut self) -> bool {
        self.shell.cancel_drag(|extra| {
            extra.pressed_tab = None;
            extra.pressed_quick = None;
            extra.pressed_action = None;
        })
    }

    pub(in crate::native) fn monitor_rect(&self) -> Option<RECT> {
        self.shell.monitor_rect()
    }

    /// 仅释放中间 `scratch` 纹理池。
    pub(in crate::native) fn release_scratch(&mut self) {
        self.shell.release_scratch();
    }

    /// 释放离屏留存渲染目标与 `scratch` 纹理池。
    pub(in crate::native) fn release_targets(&mut self) {
        self.shell.release_targets();
    }

    /// 仅释放 GPU 表面与缓存（保留 HWND 与布局，供 `device_lost` 广播后重建）。
    pub(in crate::native) fn release_gpu_surface(&mut self) {
        self.shell.release_gpu_surface();
    }

    /// 严格 RAII 销毁：先释放 `wgpu::Surface` / 渲染器，再清零 `GWLP_USERDATA` 并 `DestroyWindow`。
    pub(in crate::native) fn destroy(&mut self) {
        self.shell.destroy();
        self.clear_timer_state();
    }

    fn clear_timer_state(&mut self) {
        self.last_snapshot = None;
        self.last_rendered_digits.clear();
        self.last_rendered_progress_bits = None;
        self.tick_wake_at = None;
    }

    fn apply_motion_policy(&mut self, policy: MotionPolicy) {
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

    /// 由外层 `desktop_loop` 每轮调用：同步计时器快照/偏好并按需绘制单帧。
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
            result.context_menu = Some(pt);
        }
        let (
            clicked_tab,
            clicked_quick,
            clicked_action,
            pressed_tab,
            pressed_quick,
            pressed_action,
        ) = self
            .shell
            .state
            .as_ref()
            .map_or((None, None, None, None, None, None), |state| {
                let mut extra = state.extra.borrow_mut();
                (
                    extra.clicked_tab.take(),
                    extra.clicked_quick.take(),
                    extra.clicked_action.take(),
                    extra.pressed_tab,
                    extra.pressed_quick,
                    extra.pressed_action,
                )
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

        // 处理顶部快捷按钮点击。
        if let Some(quick) = clicked_quick {
            match quick {
                TimerQuickSlot::Pin => {
                    self.shell.pinned = !self.shell.pinned;
                    apply_pinned_zorder(hwnd, self.shell.pinned);
                    if let Some(placement) = self.shell.build_current_placement(hwnd, false) {
                        result.placement_to_save = Some(placement);
                        result.placement_changed = true;
                    }
                    self.shell.dirty = true;
                }
                TimerQuickSlot::Close => {
                    self.shell.handle_close_hidden();
                    self.clear_timer_state();
                    result.disable_card = true;
                    return result;
                }
            }
        }

        // 处理顶部模式标签点击。
        let active_tab = timer_mode_tab_for_mode(snapshot.mode);
        if let Some(tab) = clicked_tab
            && tab != active_tab
        {
            let mode = match tab {
                TimerCardModeTab::Pomodoro => {
                    af_contract::timer::Mode::Pomodoro(prefs.timer_pomodoro_config())
                }
                other => other.default_mode(),
            };
            result.timer_actions.push(TimerAction::SetMode { mode });
            self.shell.dirty = true;
        }

        // 处理底部 4 键控制栏点击。
        let display = resolve_timer_display(snapshot, now_unix_ms);
        if let Some(slot) = clicked_action {
            match slot {
                TimerControlSlot::Reset => result.timer_actions.push(TimerAction::Reset),
                TimerControlSlot::ToggleRun => {
                    let action = match snapshot.state {
                        TimerState::Running => TimerAction::Pause,
                        TimerState::Paused => TimerAction::Resume,
                        TimerState::Idle | TimerState::Completed => TimerAction::Start {
                            mode: snapshot.mode,
                        },
                    };
                    result.timer_actions.push(action);
                }
                TimerControlSlot::SkipPhase => {
                    if display.is_pomodoro {
                        result.timer_actions.push(TimerAction::SkipPhase);
                    }
                }
                TimerControlSlot::Presets => {
                    let anchor = self
                        .shell
                        .state
                        .as_ref()
                        .and_then(|s| {
                            let rect = s.extra.borrow().action_rects[slot.index()];
                            dip_rect_to_screen_rect(hwnd, rect, self.shell.dpi)
                        })
                        .map(|r| POINT {
                            x: r.left,
                            y: r.bottom,
                        });
                    if let Some(pt) = anchor {
                        result.context_menu = Some(pt);
                    }
                }
            }
            self.shell.dirty = true;
        }

        // 处理拖动/缩放完成后的位置落盘与夹取。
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

        // 同步皮肤与 DWM 材质（严格走独立表面深浅色唯一真相源）。
        let overlay_opacity =
            (f32::from(prefs.appearance.card_overlay_opacity) / 100.0).clamp(0.0, 1.0);
        let next_skin =
            prefs.resolve_desktop_card_skin(TIMER_CARD_ID, &self.shell.display_id, cover_pixels);
        self.shell
            .sync_backdrop_and_skin(hwnd, next_skin, overlay_opacity, force_backdrop);

        // 检测快照或实时插值读数变化。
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

        // 滚轮路由与双级 HoverTip 收集。
        let card_size_px = self.shell.card_size_px();
        if !ev.is_dragging
            && !ev.is_resizing
            && (ev.pointer_dip.is_some() || !ev.wheel_events.is_empty())
            && let (Some(skin), Some([w_px, h_px])) = (self.shell.skin.as_ref(), card_size_px)
        {
            let scale = self.shell.dpi.max(96) as f32 / 96.0;
            let card_size_dip = [w_px as f32 / scale, h_px as f32 / scale];
            let layout = compute_timer_layout(card_size_dip, skin);
            let controls =
                build_timer_card_controls(&layout, active_tab, self.shell.pinned, &display);

            if !ev.wheel_events.is_empty() {
                let mut notches: i32 = 0;
                for &(pt_dip, delta) in &ev.wheel_events {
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

        let (wants_frame, retry_delay_ms) = self.render_current_frame(
            gpu,
            hwnd,
            now,
            active_tab,
            &display,
            fonts,
            ev.pointer_dip,
            pressed_tab,
            pressed_quick,
            pressed_action,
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
        fonts: &mut FontSystem,
        pointer_dip: Option<[f32; 2]>,
        pressed_tab: Option<TimerCardModeTab>,
        pressed_quick: Option<TimerQuickSlot>,
        pressed_action: Option<TimerControlSlot>,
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
        let layout = compute_timer_layout(card_size_dip, skin);
        {
            state.shell.borrow_mut().card_size_dip = card_size_dip;
            let mut extra = state.extra.borrow_mut();
            extra.tab_rects = layout.tab_rects;
            extra.quick_rects = layout.quick_rects;
            extra.action_rects = layout.action_rects;
        }

        let hovered_quick = if is_dragging || is_resizing {
            None
        } else {
            pointer_dip.and_then(|pt| hit_timer_quick(&layout.quick_rects, pt))
        };
        let hovered_tab = if is_dragging || is_resizing || hovered_quick.is_some() {
            None
        } else {
            pointer_dip.and_then(|pt| hit_timer_tab(&layout.tab_rects, pt))
        };
        let hovered_action =
            if is_dragging || is_resizing || hovered_quick.is_some() || hovered_tab.is_some() {
                None
            } else {
                pointer_dip.and_then(|pt| hit_timer_action(&layout.action_rects, pt))
            };

        let button_dt = if self.shell.animating {
            dt
        } else {
            dt.min(1.0 / 60.0)
        };
        let mut animating = false;
        for tab in TimerCardModeTab::ALL {
            let req = self.tab_motions[tab.index()].step(
                hovered_tab == Some(tab),
                pressed_tab == Some(tab),
                button_dt,
            );
            if req == FrameRequest::Continue {
                animating = true;
            }
        }
        for slot in TimerQuickSlot::ALL {
            let req = self.quick_motions[slot.index()].step(
                hovered_quick == Some(slot),
                pressed_quick == Some(slot),
                button_dt,
            );
            if req == FrameRequest::Continue {
                animating = true;
            }
        }
        for slot in TimerControlSlot::ALL {
            let disabled = slot == TimerControlSlot::SkipPhase && !display.is_pomodoro;
            let req = self.action_motions[slot.index()].step(
                !disabled && hovered_action == Some(slot),
                !disabled && pressed_action == Some(slot),
                button_dt,
            );
            if req == FrameRequest::Continue {
                animating = true;
            }
        }
        self.shell.animating = animating;

        let content = TimerCardContent {
            display,
            active_tab,
            pinned: self.shell.pinned,
            snapped: self.shell.snapped_edges,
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
