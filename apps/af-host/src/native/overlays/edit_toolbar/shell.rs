//! 任务栏编辑微工具条共享浮窗壳层：锚定、开合动效、滑块捕获拖动、碎步滚轮、数值脉冲与 HUD。

use std::time::{Duration, Instant};

use af_render::{DpiScale, FontSystem, Frame, Rect as DipRect};
use af_skin::{ACCENT_SWATCH_HEXES, FontWeight, LYRIC_HIGHLIGHT_SWATCH_HEXES, Skin, TextSize};
use af_widgets::ui::{
    CompactSlider, CyclePart, HitEvent, HitMap, LayoutBounds, LayoutScene, PointerInput,
    TOOLBAR_CONTROL_HEIGHT_DIP, ValuePulse, WheelAccumulator, div, text,
};
use windows::{
    Win32::{Foundation::RECT, UI::Input::KeyboardAndMouse::VK_ESCAPE},
    core::w,
};

use super::{
    EditModulesScope, EditTarget, EditToolbarAction, EditToolbarGroup, EditToolbarHit,
    EditToolbarState, ToolbarPulses, build_edit_toolbar_scene_with_pulses,
    media_bar::{clamp_slider, slider_action, slider_spec, slider_value},
    media_bar_tabs_ext::{apply_preview, cycle_step_action},
};
use crate::native::overlays::surface::{
    AnchorAlign, OverlayGpuShared, OverlayInputEvent, OverlayWindow, OverlayWindowOptions,
    PopupAnchor, PopupMotion, PopupPlacement, PresentOutcome, TaskbarEdge, compute_popup_rect,
    draw_overlay_surface_padded, draw_with_popup_opacity, offset_rect, popup_motion_policy,
    slide_offset_for_placement,
};

const TOOLBAR_EDGE_GAP_DIP: f32 = 6.0;
const TOOLBAR_VIEWPORT_MARGIN_DIP: f32 = 8.0;
const HUD_MIN_EXTRA_HEIGHT_DIP: f32 = 4.0;

fn click_action(st: &EditToolbarState, hit: EditToolbarHit) -> Option<EditToolbarAction> {
    use EditToolbarAction as A;
    use EditToolbarHit as H;
    Some(match hit {
        H::Placement(v) => A::SetPlacement(v),
        H::AutoWidth => A::ToggleAutoWidth,
        H::TextLayout(v) => A::SetTextLayout(v),
        H::TextAlign(v) => A::SetTextAlign(v),
        H::MarqueeEnabled => A::ToggleMarqueeEnabled,
        H::CoverProgress(v) => A::SetCoverProgress(v),
        H::CoverCompact => A::ToggleCoverCompact,
        H::Toggle(v) => A::ToggleUnit(v),
        H::NoMediaToggle(v) => A::ToggleNoMediaUnit(v),
        H::ThemePreset(p) => A::SetTheme(p.theme_id()),
        H::SurfaceMode(v) => A::SetSurfaceMode(v),
        H::FrostTint(v) => A::SetFrostTint(v),
        H::BlurredCoverStyle(v) => A::SetBlurredCoverStyle(v),
        H::TaskbarBorder => A::ToggleTaskbarBorder,
        H::BottomProgressBar => A::ToggleBottomProgressBar,
        H::MediaBarAccentMode(m) => A::SetMediaBarAccentMode(m),
        H::AccentSwatch(i) => A::SetMediaBarAccentHex(ACCENT_SWATCH_HEXES.get(i as usize)?),
        H::IconPack(p) => A::SetIconPack(p.pack_id()),
        H::LyricsLines(v) => A::SetLyricsLines(v),
        H::LyricsWordByWord => A::ToggleLyricsWordByWord,
        H::LyricsTranslation => A::ToggleLyricsTranslation,
        H::LyricsRomanization => A::ToggleLyricsRomanization,
        H::LyricsSimplified => A::ToggleLyricsSimplified,
        H::LyricsAutoColor => A::ToggleLyricsAutoColor,
        H::LyricsHighlightSwatch(i) => {
            A::SetLyricsCustomHighlightHex(LYRIC_HIGHLIGHT_SWATCH_HEXES.get(i as usize)?)
        }
        H::LyricsGranularity(v) => A::SetLyricsGranularity(v),
        H::LyricsFill(v) => A::SetLyricsFill(v),
        H::LyricsMotion(v) => A::SetLyricsMotion(v),
        H::LyricsWordGlow => A::ToggleLyricsWordGlow,
        H::LyricsUnsungDefocus => A::ToggleLyricsUnsungDefocus,
        H::SpectrumColorMode(v) => A::SetSpectrumColorMode(v),
        H::SpectrumSourceMode(v) => A::SetSpectrumSourceMode(v),
        H::SpectrumIgnoreMute => A::ToggleSpectrumIgnoreEndpointMute,
        H::HoverMode(v) => A::SetHoverControlsMode(v),
        H::CoverHover(v) => A::SetCoverHoverMode(v),
        H::TooltipEnabled => A::ToggleTooltipEnabled,
        H::TrackToastEnabled => A::ToggleTrackToastEnabled,
        H::QuickControl(v) => A::ToggleQuickControlButton(v),
        H::MetricKind(v) => A::ToggleMetricKind(v),
        H::MetricsMode(v) => A::SetMetricsMode(v),
        H::MetricsAccentMode(m) => A::SetMetricsAccentMode(m),
        H::MetricsAccentSwatch(i) => A::SetMetricsAccentHex(ACCENT_SWATCH_HEXES.get(i as usize)?),
        H::TimerSizeTier(t) => A::SetTimerSizeTier(t),
        H::TimerAutoAdvance => A::ToggleTimerAutoAdvance,
        H::TimerNotifyOnComplete => A::ToggleTimerNotifyOnComplete,
        H::TimerShowDesktopCard => A::ToggleTimerShowDesktopCard,
        H::TimerAccentMode(m) => A::SetTimerAccentMode(m),
        H::TimerAccentSwatch(i) => A::SetTimerAccentHex(ACCENT_SWATCH_HEXES.get(i as usize)?),
        H::ResetDefault => A::ResetDefault,
        H::MoreSettings => A::OpenMoreSettings,
        H::Done => A::Done,
        c if c.is_cycle() => cycle_step_action(
            st,
            c,
            if c.cycle_part() == Some(CyclePart::Prev) {
                -1
            } else {
                1
            },
        )?,
        _ => return None,
    })
}

pub(super) fn build_drag_hud_scene(
    origin: [f32; 2],
    hud: &str,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    let color = if hud.contains("不可") {
        skin.colors.danger
    } else {
        skin.colors.foreground
    };
    let root = div()
        .flex_row()
        .items_center()
        .justify_center()
        .min_h(TOOLBAR_CONTROL_HEIGHT_DIP + HUD_MIN_EXTRA_HEIGHT_DIP)
        .px(skin.spacing.md_dip)
        .py(skin.spacing.xs_dip)
        .child(
            text(hud)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Semibold)
                .color(color),
        );
    let scene = root.layout(fonts, skin, LayoutBounds::auto().at(origin[0], origin[1]));
    let rect = scene.root_rect();
    (rect, scene)
}

/// 贴任务栏边定位计算：水平任务栏居中对齐触发岛，竖向任务栏顶边对齐触发岛顶边（保证切标签 0 像素漂移）。
pub(super) fn compute_edit_toolbar_popup_rect(
    trigger_rect: RECT,
    taskbar_rect: RECT,
    work_area: RECT,
    edge: TaskbarEdge,
    dpi: u32,
    scene_rect: DipRect,
) -> RECT {
    let dpi_scale = DpiScale::from_dpi(dpi);
    let align = match edge {
        TaskbarEdge::Bottom | TaskbarEdge::Top => AnchorAlign::Center,
        TaskbarEdge::Left | TaskbarEdge::Right => AnchorAlign::Cursor,
    };
    let placement = PopupPlacement {
        trigger_rect,
        taskbar_rect,
        edge,
        align,
    };
    compute_popup_rect(
        PopupAnchor::TaskbarEdge {
            placement,
            gap_px: dpi_scale.dip_to_px(TOOLBAR_EDGE_GAP_DIP),
        },
        dpi_scale.dip_to_px_size(scene_rect.w),
        dpi_scale.dip_to_px_size(scene_rect.h),
        work_area,
        dpi_scale.dip_to_px(TOOLBAR_VIEWPORT_MARGIN_DIP),
    )
}

pub(in crate::native) fn draw_edit_toolbar_into<'a>(
    frame: &mut Frame<'a>,
    bounds: DipRect,
    scene: &'a LayoutScene<EditToolbarHit>,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    // Win11 控制中心级柔雾基底：浅色模式默认叠约 75% 亮白磨砂纱、深色模式叠约 78% 深炭纱，
    // 防止 card_overlay_opacity == 0 在深色或花哨壁纸下串色发灰发脏。
    let effective_opacity = skin.panel_glass_veil_opacity(overlay_opacity);
    let _ = draw_overlay_surface_padded(
        frame,
        bounds,
        skin.radius.card_dip,
        0.0,
        skin,
        backdrop_active,
        effective_opacity,
    );
    scene.paint(frame, skin);
}

pub(in crate::native) struct EditToolbarOverlay {
    window: OverlayWindow,
    motion: PopupMotion,
    last_target: EditTarget,
    active_group: Option<EditToolbarGroup>,
    modules_scope: EditModulesScope,
    base_rect: RECT,
    last_motion_opacity: f32,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    dragging_slider: Option<(EditToolbarHit, DipRect)>,
    wheel: WheelAccumulator<EditToolbarHit>,
    pulses: ValuePulse<EditToolbarHit>,
    pulse_was_active: bool,
    hits: HitMap<EditToolbarHit>,
    events: Vec<OverlayInputEvent>,
    dirty: bool,
    present_retry_after: Option<Instant>,
    last_state: Option<EditToolbarState>,
    last_anchor_rect: RECT,
    last_taskbar_rect: RECT,
    last_work_area: RECT,
    last_edge: Option<TaskbarEdge>,
    last_dpi: u32,
    last_skin: Option<Skin>,
    last_opacity: f32,
    system_appearance_changed: bool,
}

impl Default for EditToolbarOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl EditToolbarOverlay {
    pub(in crate::native) fn new() -> Self {
        Self {
            window: OverlayWindow::new(),
            motion: PopupMotion::new(popup_motion_policy()),
            last_target: EditTarget::MediaBar,
            active_group: Some(EditToolbarGroup::Appearance),
            modules_scope: EditModulesScope::HasMedia,
            base_rect: RECT::default(),
            last_motion_opacity: 0.0,
            hovered: None,
            pressed: None,
            dragging_slider: None,
            wheel: WheelAccumulator::new(),
            pulses: ValuePulse::default(),
            pulse_was_active: false,
            hits: HitMap::default(),
            events: Vec::new(),
            dirty: false,
            present_retry_after: None,
            last_state: None,
            last_anchor_rect: RECT::default(),
            last_taskbar_rect: RECT::default(),
            last_work_area: RECT::default(),
            last_edge: None,
            last_dpi: 0,
            last_skin: None,
            last_opacity: -1.0,
            system_appearance_changed: false,
        }
    }

    fn reset_interaction(&mut self) {
        if self.dragging_slider.take().is_some() {
            self.window.release_capture();
        }
        self.hovered = None;
        self.pressed = None;
        self.wheel.reset();
        self.pulses.clear();
        self.pulse_was_active = false;
        self.hits = HitMap::default();
    }

    fn reset_hidden_state(&mut self) {
        self.motion.reset_hidden();
        self.active_group = Some(EditToolbarGroup::Appearance);
        self.modules_scope = EditModulesScope::HasMedia;
        self.base_rect = RECT::default();
        self.last_motion_opacity = 0.0;
        self.reset_interaction();
        self.dirty = false;
        self.present_retry_after = None;
        self.last_state = None;
        self.last_edge = None;
    }

    pub(in crate::native) fn wants_tick(&self) -> bool {
        let now = Instant::now();
        self.present_retry_after.is_none_or(|until| now >= until)
            && (self.dirty
                || self.motion.is_animating()
                || self.pulses.is_active(now)
                || self.pulse_was_active)
            && (self.window.is_visible() || self.window.hwnd().is_some())
    }

    pub(in crate::native) fn window_rect(&self) -> Option<RECT> {
        (self.window.is_visible() && !self.motion.is_closing()).then(|| self.window.rect())
    }

    pub(in crate::native) fn take_system_appearance_changed(&mut self) -> bool {
        std::mem::take(&mut self.system_appearance_changed)
    }

    pub(in crate::native) fn hide(&mut self) {
        self.reset_hidden_state();
        self.window.hide();
    }

    pub(in crate::native) fn destroy(&mut self) {
        self.reset_hidden_state();
        self.window.destroy();
    }

    pub(in crate::native) fn trim_hidden(&mut self, now: Instant, max_idle: Duration) {
        self.window.maybe_destroy_if_hidden(now, max_idle);
    }

    fn emit_slider_at(
        &mut self,
        hit: EditToolbarHit,
        rect: DipRect,
        x_dip: f32,
        now: Instant,
        actions: &mut Vec<EditToolbarAction>,
    ) {
        let Some((min, max, step)) = slider_spec(hit) else {
            return;
        };
        let mapped = CompactSlider::<EditToolbarHit>::value_from_x(rect, x_dip, min, max, step);
        let value = self
            .last_state
            .as_ref()
            .map_or(mapped, |st| clamp_slider(st, hit, mapped));
        let changed = self
            .last_state
            .as_ref()
            .and_then(|st| slider_value(st, hit))
            .is_none_or(|prev| prev != value);
        if changed && let Some(action) = slider_action(hit, value) {
            if let Some(st) = self.last_state.as_mut() {
                apply_preview(st, action);
            }
            actions.push(action);
        }
        self.pulses.trigger(hit.canonical_key(), now);
        self.dirty = true;
    }

    pub(super) fn handle_input_event(
        &mut self,
        ev: OverlayInputEvent,
        now: Instant,
        actions: &mut Vec<EditToolbarAction>,
    ) -> bool {
        match ev {
            OverlayInputEvent::PointerMove(pt) => {
                if let Some((hit, rect)) = self.dragging_slider {
                    self.emit_slider_at(hit, rect, pt[0], now, actions);
                } else {
                    let next = match self.hits.dispatch(PointerInput::Move(pt)) {
                        Some(HitEvent::Hover { id, .. }) => Some(id),
                        _ => None,
                    };
                    if self.hovered != next {
                        self.hovered = next;
                        self.dirty = true;
                    }
                }
            }
            OverlayInputEvent::PointerLeave if self.dragging_slider.is_none() => {
                self.wheel.reset();
                self.dirty |= self.hovered.take().is_some();
            }
            OverlayInputEvent::MouseDown(pt) => {
                if let Some(HitEvent::Press { id, .. }) =
                    self.hits.dispatch(PointerInput::LeftDown(pt))
                {
                    if slider_spec(id).is_some()
                        && let Some(rect) = self.hits.rect_of(&id)
                    {
                        self.window.set_capture();
                        self.dragging_slider = Some((id, rect));
                        self.pressed = Some(id);
                        self.hovered = Some(id);
                        self.emit_slider_at(id, rect, pt[0], now, actions);
                    } else {
                        self.pressed = Some(id);
                        self.dirty = true;
                    }
                }
            }
            OverlayInputEvent::MouseUp(pt) => {
                if let Some((hit, rect)) = self.dragging_slider.take() {
                    self.emit_slider_at(hit, rect, pt[0], now, actions);
                    self.pressed = None;
                    self.window.release_capture();
                    actions.push(EditToolbarAction::FlushPending);
                    self.dirty = true;
                } else {
                    let was_pressed = self.pressed.take();
                    self.dirty |= was_pressed.is_some();
                    if let Some(HitEvent::Click { id, .. }) =
                        self.hits.dispatch(PointerInput::LeftUp(pt))
                        && Some(id) == was_pressed
                    {
                        self.handle_click(id, now, actions);
                    }
                }
            }
            OverlayInputEvent::Wheel { point_dip, delta } => {
                self.handle_wheel(point_dip, delta, now, actions);
            }
            OverlayInputEvent::KeyDown(vk) if vk == VK_ESCAPE.0 => {
                actions.push(EditToolbarAction::Done)
            }
            OverlayInputEvent::CaptureLost => {
                if self.dragging_slider.take().is_some() {
                    actions.push(EditToolbarAction::FlushPending);
                    self.dirty = true;
                }
                self.dirty |= self.pressed.take().is_some();
            }
            OverlayInputEvent::SettingsChanged => {
                self.window.invalidate_backdrop();
                self.system_appearance_changed = true;
                self.dirty = true;
            }
            OverlayInputEvent::DpiChanged(_) | OverlayInputEvent::Paint => self.dirty = true,
            OverlayInputEvent::CloseRequested | OverlayInputEvent::Destroyed => {
                self.hide();
                actions.push(EditToolbarAction::Done);
                return true;
            }
            _ => {}
        }
        false
    }

    fn handle_click(
        &mut self,
        id: EditToolbarHit,
        now: Instant,
        actions: &mut Vec<EditToolbarAction>,
    ) {
        match id {
            EditToolbarHit::Group(group) => {
                self.active_group = (self.active_group != Some(group)).then_some(group);
                self.wheel.reset();
                self.dirty = true;
            }
            EditToolbarHit::ModulesScope(scope) => {
                if self.modules_scope != scope {
                    self.modules_scope = scope;
                    self.dirty = true;
                }
            }
            other => {
                let action_opt = self
                    .last_state
                    .as_ref()
                    .and_then(|st| click_action(st, other))
                    .or_else(|| {
                        (!other.is_cycle())
                            .then(|| {
                                let fallback = EditToolbarState::from_layout(
                                    &af_components::PresetId::MediaBar.materialize(),
                                );
                                click_action(&fallback, other)
                            })
                            .flatten()
                    });
                if let Some(action) = action_opt {
                    if other.is_cycle() {
                        self.pulses.trigger(other.canonical_key(), now);
                        if let Some(st) = self.last_state.as_mut() {
                            apply_preview(st, action);
                        }
                        self.dirty = true;
                    }
                    actions.push(action);
                }
            }
        }
    }

    fn handle_wheel(
        &mut self,
        point_dip: [f32; 2],
        delta: i16,
        now: Instant,
        actions: &mut Vec<EditToolbarAction>,
    ) {
        let Some(hit) = self.hits.hit_test(point_dip) else {
            self.wheel.reset();
            return;
        };
        if let Some((min, max, step)) = slider_spec(hit) {
            let key = hit.canonical_key();
            let steps = self.wheel.push(key, delta);
            if steps != 0
                && let Some(st) = self.last_state.as_mut()
                && let Some(cur) = slider_value(st, hit)
            {
                let stepped =
                    CompactSlider::<EditToolbarHit>::step_value(cur, steps, min, max, step);
                let value = clamp_slider(st, hit, stepped);
                if value != cur
                    && let Some(action) = slider_action(hit, value)
                {
                    apply_preview(st, action);
                    actions.push(action);
                }
                self.pulses.trigger(key, now);
                self.dirty = true;
            }
        } else if hit.is_cycle() {
            let key = hit.canonical_key();
            let steps = self.wheel.push(key, delta);
            if steps != 0
                && let Some(st) = self.last_state.as_mut()
                && let Some(action) = cycle_step_action(st, key, steps)
            {
                apply_preview(st, action);
                actions.push(action);
                self.pulses.trigger(key, now);
                self.dirty = true;
            }
        } else {
            self.wheel.reset();
        }
    }

    /// 消费微工具条窗口输入、悬停/按压/拖动/滚轮状态与系统外观变化事件，返回本帧动作列表。
    pub(in crate::native) fn poll_actions(&mut self) -> Vec<EditToolbarAction> {
        let mut actions = Vec::new();
        let mut events = std::mem::take(&mut self.events);
        self.window.drain_events(&mut events);
        let now = Instant::now();
        for ev in events.drain(..) {
            if self.handle_input_event(ev, now, &mut actions) {
                break;
            }
        }
        self.events = events;
        actions
    }

    #[allow(clippy::too_many_arguments)]
    fn present_scene(
        &mut self,
        gpu: &mut OverlayGpuShared,
        rect: DipRect,
        scene: &LayoutScene<EditToolbarHit>,
        target_rect: RECT,
        dpi_scale: DpiScale,
        skin: &Skin,
        overlay_opacity: f32,
        motion_opacity: f32,
        show_window: bool,
        fonts: &mut FontSystem,
        now: Instant,
    ) -> bool {
        self.window.prepare_surface(
            gpu,
            dpi_scale.dip_to_px_size(rect.w),
            dpi_scale.dip_to_px_size(rect.h),
            dpi_scale.dpi(),
        );
        let backdrop_active = self.window.backdrop_active();
        let mut frame = Frame::new(dpi_scale.dpi(), Duration::ZERO);
        draw_with_popup_opacity(&mut frame, rect, motion_opacity, |f| {
            draw_edit_toolbar_into(f, rect, scene, skin, backdrop_active, overlay_opacity);
        });
        match self.window.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.present_retry_after = None;
                self.window.apply_bounds(target_rect);
                if show_window {
                    self.window.show_no_activate();
                }
                self.last_motion_opacity = motion_opacity;
                true
            }
            Ok(PresentOutcome::Occluded | PresentOutcome::RetryLater) | Err(_) => {
                self.present_retry_after = Some(now + Duration::from_millis(120));
                self.dirty = true;
                false
            }
        }
    }

    /// 推进微工具条退场动画并在完成后隐藏窗口。
    pub(in crate::native) fn close_step(
        &mut self,
        gpu: &mut OverlayGpuShared,
        fonts: &mut FontSystem,
    ) {
        if !self.window.is_visible() {
            if self.dirty || !self.motion.is_hidden() {
                self.hide();
            }
            return;
        }
        let now = Instant::now();
        if self.present_retry_after.is_some_and(|until| now < until) {
            return;
        }
        self.motion.set_policy(popup_motion_policy());
        if !self.motion.is_closing() {
            self.reset_interaction();
            self.motion.close_at(now);
        }
        let (motion_opacity, animating) = self.motion.step(now);
        if self.motion.is_hidden() || motion_opacity <= 0.001 {
            self.hide();
            return;
        }
        let (Some(st), Some(skin), Some(edge)) = (
            self.last_state.clone(),
            self.last_skin.clone(),
            self.last_edge,
        ) else {
            self.hide();
            return;
        };
        let dpi_scale = DpiScale::from_dpi(self.last_dpi);
        let (rect, scene) =
            build_edit_toolbar_scene_with_pulses([0.0, 0.0], &st, None, None, None, &skin, fonts);
        let placement = PopupPlacement {
            trigger_rect: self.last_anchor_rect,
            taskbar_rect: self.last_taskbar_rect,
            edge,
            align: AnchorAlign::Center,
        };
        let offset_px = self
            .motion
            .slide_offset_px(self.motion.current_slide_dip(), dpi_scale.factor());
        let (dx, dy) = slide_offset_for_placement(
            Some(placement),
            self.base_rect,
            self.last_anchor_rect.top,
            offset_px,
        );
        let opacity = self.last_opacity.max(0.0);
        if self.present_scene(
            gpu,
            rect,
            &scene,
            offset_rect(self.base_rect, dx, dy),
            dpi_scale,
            &skin,
            opacity,
            motion_opacity,
            false,
            fonts,
            now,
        ) {
            self.dirty = animating;
        }
    }

    /// 仅做微工具条布局锚定、开合微动效与脉冲动画推进、脏检与渲染呈现。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn sync_present(
        &mut self,
        gpu: &mut OverlayGpuShared,
        mut state: EditToolbarState,
        trigger_rect: RECT,
        taskbar_rect: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        dpi: u32,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) {
        if self.last_target != state.target {
            self.last_target = state.target;
            self.active_group = Some(EditToolbarGroup::Appearance);
            self.reset_interaction();
            self.dirty = true;
        }
        state.dock_edge = super::DockEdge::from_taskbar_edge(edge);
        state.active_group = (state.target == EditTarget::MediaBar)
            .then_some(self.active_group)
            .flatten();
        state.modules_scope = self.modules_scope;
        let now = Instant::now();
        if self.present_retry_after.is_some_and(|until| now < until) {
            return;
        }
        self.motion.set_policy(popup_motion_policy());
        let opts = OverlayWindowOptions {
            activatable: false,
            click_through: false,
            topmost: true,
        };
        if !self.window.ensure_ready(gpu, opts, w!("AFD Edit Toolbar")) {
            return;
        }
        if self.motion.is_hidden() || self.motion.is_closing() {
            self.motion.open_at(now);
        }
        let (motion_opacity, animating) = self.motion.step(now);
        let pulse_animating = self.pulses.prune(now);
        let dpi_scale = DpiScale::from_dpi(dpi);
        let effective_dpi = dpi_scale.dpi();
        let prev_backdrop = self.window.backdrop_active();
        let next_backdrop = self
            .window
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        let backdrop_changed = next_backdrop != prev_backdrop;
        let motion_changed = animating || (self.last_motion_opacity - motion_opacity).abs() > 1e-4;
        let needs_redraw = self.dirty
            || !self.window.is_visible()
            || backdrop_changed
            || motion_changed
            || pulse_animating
            || self.pulse_was_active
            || self.last_state.as_ref() != Some(&state)
            || self.last_anchor_rect != trigger_rect
            || self.last_taskbar_rect != taskbar_rect
            || self.last_work_area != work_area
            || self.last_edge != Some(edge)
            || self.last_dpi != effective_dpi
            || self.last_skin.as_ref() != Some(skin)
            || (self.last_opacity - overlay_opacity).abs() > f32::EPSILON;
        if !needs_redraw {
            return;
        }
        let pulse_view = pulse_animating.then(|| ToolbarPulses::new(&self.pulses, now));
        let (rect, scene) = build_edit_toolbar_scene_with_pulses(
            [0.0, 0.0],
            &state,
            self.hovered,
            self.pressed,
            pulse_view,
            skin,
            fonts,
        );
        let align = match edge {
            TaskbarEdge::Bottom | TaskbarEdge::Top => AnchorAlign::Center,
            TaskbarEdge::Left | TaskbarEdge::Right => AnchorAlign::Cursor,
        };
        let placement = PopupPlacement {
            trigger_rect,
            taskbar_rect,
            edge,
            align,
        };
        let popup_rect = compute_edit_toolbar_popup_rect(
            trigger_rect,
            taskbar_rect,
            work_area,
            edge,
            effective_dpi,
            rect,
        );
        let offset_px = self
            .motion
            .slide_offset_px(self.motion.current_slide_dip(), dpi_scale.factor());
        let (dx, dy) =
            slide_offset_for_placement(Some(placement), popup_rect, trigger_rect.top, offset_px);
        if self.present_scene(
            gpu,
            rect,
            &scene,
            offset_rect(popup_rect, dx, dy),
            dpi_scale,
            skin,
            overlay_opacity,
            motion_opacity,
            true,
            fonts,
            now,
        ) {
            self.hits = scene.into_hit_map();
            self.base_rect = popup_rect;
            self.pulse_was_active = pulse_animating;
            self.dirty = animating || pulse_animating;
            self.last_state = Some(state);
            self.last_anchor_rect = trigger_rect;
            self.last_taskbar_rect = taskbar_rect;
            self.last_work_area = work_area;
            self.last_edge = Some(edge);
            self.last_dpi = effective_dpi;
            self.last_skin = Some(skin.clone());
            self.last_opacity = overlay_opacity;
        }
    }
}

#[cfg(test)]
impl EditToolbarOverlay {
    pub(super) fn set_motion_for_test(&mut self, motion: PopupMotion, now: Instant) {
        self.motion = motion;
        self.motion.open_at(now);
    }

    pub(super) fn step_motion_for_test(&mut self, now: Instant) -> (f32, bool) {
        self.motion.step(now)
    }

    pub(super) fn seed_interaction_for_test(
        &mut self,
        state: EditToolbarState,
        hits: HitMap<EditToolbarHit>,
    ) {
        self.reset_interaction();
        self.last_state = Some(state);
        self.hits = hits;
    }

    pub(super) fn pulse_active_at_for_test(&self, now: Instant) -> bool {
        self.pulses.is_active(now)
    }
}
