//! 任务栏编辑微工具条共享浮窗壳层：锚定、开合动效、拖拽数值 HUD 与通用按钮积木。

use std::time::{Duration, Instant};

use af_render::{FontSystem, Frame, Rect as DipRect};
use af_skin::{FontWeight, Skin, TextSize};
use af_widgets::ui::{
    Element, HitEvent, HitMap, LayoutBounds, LayoutScene, PointerInput, div, text, v_divider,
};
use windows::{
    Win32::{Foundation::RECT, UI::Input::KeyboardAndMouse::VK_ESCAPE},
    core::w,
};

use super::{
    EditModulesScope, EditTarget, EditToolbarAction, EditToolbarGroup, EditToolbarHit,
    EditToolbarState, build_edit_toolbar_scene,
};
use crate::native::overlays::surface::{
    AnchorAlign, OverlayGpuShared, OverlayInputEvent, OverlayWindow, OverlayWindowOptions,
    PopupAnchor, PopupMotion, PopupPlacement, PresentOutcome, TaskbarEdge, compute_popup_rect,
    draw_overlay_surface_padded, draw_with_popup_opacity, offset_rect, popup_motion_policy,
    slide_offset_for_placement,
};

pub(super) const TOOLBAR_EDGE_GAP_DIP: f32 = 6.0;
pub(super) const TOOLBAR_VIEWPORT_MARGIN_DIP: f32 = 8.0;
pub(super) const TOOLBAR_BUTTON_HEIGHT_DIP: f32 = 24.0;
pub(super) const TOOLBAR_CHIP_PADDING_X_DIP: f32 = 8.0;
pub(super) const TOOLBAR_SEGMENT_PADDING_X_DIP: f32 = 6.0;
pub(super) const BORDER_WIDTH_DIP: f32 = 1.0;

#[derive(Clone, Copy)]
pub(super) struct ChipStyle {
    pub active: bool,
    pub disabled: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub padding_x_dip: f32,
}

pub(super) fn build_chip(
    label: &'static str,
    hit: EditToolbarHit,
    style: ChipStyle,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let colors =
        skin.toolbar_chip_colors(style.active, style.disabled, style.hovered, style.pressed);
    let mut node = div()
        .flex_row()
        .h(TOOLBAR_BUTTON_HEIGHT_DIP)
        .px(style.padding_x_dip)
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .border(BORDER_WIDTH_DIP, colors.border)
        .bg(colors.bg)
        .shrink_0();
    if !style.disabled {
        node = node.hit_id(hit);
    }
    node.child(
        text(label)
            .text_role(TextSize::PopoverCaption)
            .weight(if style.active {
                FontWeight::Medium
            } else {
                FontWeight::Regular
            })
            .color(colors.fg),
    )
}

pub(super) fn toolbar_v_divider(skin: &Skin, gap: f32) -> Element<EditToolbarHit> {
    div()
        .h(TOOLBAR_BUTTON_HEIGHT_DIP - gap)
        .px(skin.spacing.xxs_dip)
        .py(skin.spacing.xxs_dip)
        .shrink_0()
        .child(v_divider(skin))
}

pub(super) fn build_group_label(label: &'static str, skin: &Skin) -> Element<EditToolbarHit> {
    text(label)
        .text_role(TextSize::PopoverCaption)
        .weight(FontWeight::Medium)
        .color(skin.colors.foreground)
}

pub(super) fn build_subtle_text_button(
    label: &'static str,
    hit: EditToolbarHit,
    hovered: bool,
    pressed: bool,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let colors = skin.toolbar_chip_colors(false, false, hovered, pressed);
    div()
        .flex_row()
        .h(TOOLBAR_BUTTON_HEIGHT_DIP)
        .px(TOOLBAR_CHIP_PADDING_X_DIP)
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .border(BORDER_WIDTH_DIP, colors.border)
        .bg(colors.bg)
        .shrink_0()
        .hit_id(hit)
        .child(
            text(label)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Regular)
                .color(colors.fg),
        )
}

pub(super) fn build_action_button(
    label: &'static str,
    hit: EditToolbarHit,
    hovered: bool,
    pressed: bool,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let colors = skin.toolbar_primary_action_colors(hovered, pressed);
    div()
        .flex_row()
        .h(TOOLBAR_BUTTON_HEIGHT_DIP)
        .px(TOOLBAR_CHIP_PADDING_X_DIP + 2.0)
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .border(BORDER_WIDTH_DIP, colors.border)
        .bg(colors.bg)
        .shrink_0()
        .hit_id(hit)
        .child(
            text(label)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Semibold)
                .color(colors.fg),
        )
}

pub(super) fn build_drag_hud_scene(
    origin: [f32; 2],
    hud: &str,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    let bounds = LayoutBounds::auto().at(origin[0], origin[1]);
    let color = if hud.contains("不可") {
        skin.colors.danger
    } else {
        skin.colors.foreground
    };
    let root = div()
        .flex_row()
        .items_center()
        .justify_center()
        .min_h(TOOLBAR_BUTTON_HEIGHT_DIP + skin.spacing.xs_dip)
        .px(skin.spacing.md_dip)
        .py(skin.spacing.xs_dip)
        .child(
            text(hud)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Semibold)
                .color(color),
        );
    let scene = root.layout(fonts, skin, bounds);
    let rect = scene.root_rect();
    (rect, scene)
}

pub(in crate::native) fn draw_edit_toolbar_into<'a>(
    frame: &mut Frame<'a>,
    bounds: DipRect,
    scene: &'a LayoutScene<EditToolbarHit>,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    let _ = draw_overlay_surface_padded(
        frame,
        bounds,
        skin.radius.card_dip,
        0.0,
        skin,
        backdrop_active,
        overlay_opacity,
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
            active_group: None,
            modules_scope: EditModulesScope::HasMedia,
            base_rect: RECT::default(),
            last_motion_opacity: 0.0,
            hovered: None,
            pressed: None,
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

    #[cfg(test)]
    pub(super) fn set_motion_for_test(&mut self, motion: PopupMotion, now: Instant) {
        self.motion = motion;
        self.motion.open_at(now);
    }

    #[cfg(test)]
    pub(super) fn step_motion_for_test(&mut self, now: Instant) -> (f32, bool) {
        self.motion.step(now)
    }

    pub(in crate::native) fn wants_tick(&self) -> bool {
        self.present_retry_after
            .is_none_or(|until| Instant::now() >= until)
            && (self.dirty || self.motion.is_animating())
            && (self.window.is_visible() || self.window.hwnd().is_some())
    }

    pub(in crate::native) fn window_rect(&self) -> Option<RECT> {
        (self.window.is_visible() && !self.motion.is_closing()).then(|| self.window.rect())
    }

    pub(in crate::native) fn take_system_appearance_changed(&mut self) -> bool {
        std::mem::take(&mut self.system_appearance_changed)
    }

    pub(in crate::native) fn hide(&mut self) {
        self.motion.reset_hidden();
        self.active_group = None;
        self.modules_scope = EditModulesScope::HasMedia;
        self.base_rect = RECT::default();
        self.last_motion_opacity = 0.0;
        self.hovered = None;
        self.pressed = None;
        self.hits = HitMap::default();
        self.dirty = false;
        self.present_retry_after = None;
        self.last_state = None;
        self.last_edge = None;
        self.window.hide();
    }

    pub(in crate::native) fn destroy(&mut self) {
        self.motion.reset_hidden();
        self.active_group = None;
        self.modules_scope = EditModulesScope::HasMedia;
        self.base_rect = RECT::default();
        self.last_motion_opacity = 0.0;
        self.hovered = None;
        self.pressed = None;
        self.hits = HitMap::default();
        self.dirty = false;
        self.present_retry_after = None;
        self.last_state = None;
        self.last_edge = None;
        self.window.destroy();
    }

    pub(in crate::native) fn trim_hidden(&mut self, now: Instant, max_idle: Duration) {
        self.window.maybe_destroy_if_hidden(now, max_idle);
    }

    /// 消费微工具条窗口输入、悬停/按压状态与系统外观变化事件，返回本帧产生的动作列表（不做渲染提交）。
    pub(in crate::native) fn poll_actions(&mut self) -> Vec<EditToolbarAction> {
        let mut actions = Vec::new();
        let mut events = std::mem::take(&mut self.events);
        self.window.drain_events(&mut events);
        for ev in events.drain(..) {
            match ev {
                OverlayInputEvent::PointerMove(pt) => {
                    let next_hover = match self.hits.dispatch(PointerInput::Move(pt)) {
                        Some(HitEvent::Hover { id, .. }) => Some(id),
                        _ => None,
                    };
                    if self.hovered != next_hover {
                        self.hovered = next_hover;
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::PointerLeave => {
                    if self.hovered.take().is_some() {
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::MouseDown(pt) => {
                    if let Some(HitEvent::Press { id, .. }) =
                        self.hits.dispatch(PointerInput::LeftDown(pt))
                    {
                        self.pressed = Some(id);
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::MouseUp(pt) => {
                    let was_pressed = self.pressed.take();
                    if was_pressed.is_some() {
                        self.dirty = true;
                    }
                    if let Some(HitEvent::Click { id, .. }) =
                        self.hits.dispatch(PointerInput::LeftUp(pt))
                        && Some(id) == was_pressed
                    {
                        match id {
                            EditToolbarHit::Group(group) => {
                                self.active_group = if self.active_group == Some(group) {
                                    None
                                } else {
                                    Some(group)
                                };
                                self.dirty = true;
                            }
                            EditToolbarHit::ModulesScope(scope) => {
                                if self.modules_scope != scope {
                                    self.modules_scope = scope;
                                    self.dirty = true;
                                }
                            }
                            EditToolbarHit::Placement(mode) => {
                                actions.push(EditToolbarAction::SetPlacement(mode));
                            }
                            EditToolbarHit::AutoWidth => {
                                actions.push(EditToolbarAction::ToggleAutoWidth);
                            }
                            EditToolbarHit::Toggle(toggle) => {
                                actions.push(EditToolbarAction::ToggleUnit(toggle));
                            }
                            EditToolbarHit::NoMediaToggle(toggle) => {
                                actions.push(EditToolbarAction::ToggleNoMediaUnit(toggle));
                            }
                            EditToolbarHit::SurfaceMode(mode) => {
                                actions.push(EditToolbarAction::SetSurfaceMode(mode));
                            }
                            EditToolbarHit::BlurredCoverBackdrop => {
                                actions.push(EditToolbarAction::ToggleBlurredCoverBackdrop);
                            }
                            EditToolbarHit::TaskbarBorder => {
                                actions.push(EditToolbarAction::ToggleTaskbarBorder);
                            }
                            EditToolbarHit::BottomProgressBar => {
                                actions.push(EditToolbarAction::ToggleBottomProgressBar);
                            }
                            EditToolbarHit::HoverMode(mode) => {
                                actions.push(EditToolbarAction::SetHoverControlsMode(mode));
                            }
                            EditToolbarHit::CoverHover(mode) => {
                                actions.push(EditToolbarAction::SetCoverHoverMode(mode));
                            }
                            EditToolbarHit::TooltipEnabled => {
                                actions.push(EditToolbarAction::ToggleTooltipEnabled);
                            }
                            EditToolbarHit::MetricKind(kind) => {
                                actions.push(EditToolbarAction::ToggleMetricKind(kind));
                            }
                            EditToolbarHit::MetricsMode(mode) => {
                                actions.push(EditToolbarAction::SetMetricsMode(mode));
                            }
                            EditToolbarHit::ResetDefault => {
                                actions.push(EditToolbarAction::ResetDefault);
                            }
                            EditToolbarHit::MoreSettings => {
                                actions.push(EditToolbarAction::OpenMoreSettings);
                            }
                            EditToolbarHit::Done => {
                                actions.push(EditToolbarAction::Done);
                            }
                        }
                    }
                }
                OverlayInputEvent::KeyDown(vk) => {
                    if vk == VK_ESCAPE.0 {
                        actions.push(EditToolbarAction::Done);
                    }
                }
                OverlayInputEvent::CaptureLost => {
                    if self.pressed.take().is_some() {
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::SettingsChanged => {
                    self.window.invalidate_backdrop();
                    self.system_appearance_changed = true;
                    self.dirty = true;
                }
                OverlayInputEvent::DpiChanged(_) | OverlayInputEvent::Paint => {
                    self.dirty = true;
                }
                OverlayInputEvent::CloseRequested | OverlayInputEvent::Destroyed => {
                    self.hide();
                    actions.push(EditToolbarAction::Done);
                    break;
                }
                OverlayInputEvent::RightUp(_)
                | OverlayInputEvent::Wheel { .. }
                | OverlayInputEvent::Deactivated(_) => {}
            }
        }
        self.events = events;
        actions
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
            self.hovered = None;
            self.pressed = None;
            self.hits = HitMap::default();
            self.motion.close_at(now);
        }
        let (motion_opacity, animating) = self.motion.step(now);
        if self.motion.is_hidden() || motion_opacity <= 0.001 {
            self.hide();
            return;
        }
        let (Some(closing_state), Some(closing_skin), Some(closing_edge)) = (
            self.last_state.clone(),
            self.last_skin.clone(),
            self.last_edge,
        ) else {
            self.hide();
            return;
        };
        let effective_dpi = self.last_dpi.max(96);
        let scale = effective_dpi as f32 / 96.0;
        let (rect, scene) =
            build_edit_toolbar_scene([0.0, 0.0], &closing_state, None, None, &closing_skin, fonts);
        let w_px = (rect.w * scale).round().max(1.0) as i32;
        let h_px = (rect.h * scale).round().max(1.0) as i32;
        let placement = PopupPlacement {
            trigger_rect: self.last_anchor_rect,
            taskbar_rect: self.last_taskbar_rect,
            edge: closing_edge,
            align: AnchorAlign::Center,
        };
        let offset_px = self
            .motion
            .slide_offset_px(self.motion.current_slide_dip(), scale);
        let (dx, dy) = slide_offset_for_placement(
            Some(placement),
            self.base_rect,
            self.last_anchor_rect.top,
            offset_px,
        );
        let draw_rect = offset_rect(self.base_rect, dx, dy);
        self.window.prepare_surface(gpu, w_px, h_px, effective_dpi);
        let backdrop_active = self.window.backdrop_active();
        let mut frame = Frame::new(effective_dpi, Duration::ZERO);
        draw_with_popup_opacity(&mut frame, rect, motion_opacity, |f| {
            draw_edit_toolbar_into(
                f,
                rect,
                &scene,
                &closing_skin,
                backdrop_active,
                self.last_opacity.max(0.0),
            );
        });
        match self.window.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.present_retry_after = None;
                self.window.apply_bounds(draw_rect);
                self.last_motion_opacity = motion_opacity;
                self.dirty = animating;
            }
            Ok(PresentOutcome::Occluded | PresentOutcome::RetryLater) | Err(_) => {
                self.present_retry_after = Some(now + Duration::from_millis(120));
                self.dirty = true;
            }
        }
    }

    /// 仅做微工具条布局锚定、开合微动效推进、脏检与渲染呈现
    /// （先重配表面与提交新帧，再同步窗口几何与显隐防拉伸闪烁）。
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
            self.active_group = None;
            self.hovered = None;
            self.pressed = None;
            self.hits = HitMap::default();
            self.dirty = true;
        }
        state.active_group = if state.target == EditTarget::MediaBar {
            self.active_group
        } else {
            None
        };
        state.modules_scope = self.modules_scope;
        let now = Instant::now();
        if self.present_retry_after.is_some_and(|until| now < until) {
            return;
        }
        self.motion.set_policy(popup_motion_policy());

        let options = OverlayWindowOptions {
            activatable: false,
            click_through: false,
            topmost: true,
        };
        if !self
            .window
            .ensure_ready(gpu, options, w!("AFD Edit Toolbar"))
        {
            return;
        }

        if self.motion.is_hidden() || self.motion.is_closing() {
            self.motion.open_at(now);
        }
        let (motion_opacity, animating) = self.motion.step(now);

        let effective_dpi = dpi.max(96);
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

        let (rect, scene) =
            build_edit_toolbar_scene([0.0, 0.0], &state, self.hovered, self.pressed, skin, fonts);
        let scale = effective_dpi as f32 / 96.0;
        let w_px = (rect.w * scale).round().max(1.0) as i32;
        let h_px = (rect.h * scale).round().max(1.0) as i32;
        let gap_px = (TOOLBAR_EDGE_GAP_DIP * scale).round() as i32;
        let margin_px = (TOOLBAR_VIEWPORT_MARGIN_DIP * scale).round() as i32;
        let placement = PopupPlacement {
            trigger_rect,
            taskbar_rect,
            edge,
            align: AnchorAlign::Center,
        };
        let popup_rect = compute_popup_rect(
            PopupAnchor::TaskbarEdge { placement, gap_px },
            w_px,
            h_px,
            work_area,
            margin_px,
        );
        let offset_px = self
            .motion
            .slide_offset_px(self.motion.current_slide_dip(), scale);
        let (dx, dy) =
            slide_offset_for_placement(Some(placement), popup_rect, trigger_rect.top, offset_px);
        let draw_rect = offset_rect(popup_rect, dx, dy);

        self.window.prepare_surface(gpu, w_px, h_px, effective_dpi);

        let backdrop_active = self.window.backdrop_active();
        let mut frame = Frame::new(effective_dpi, Duration::ZERO);
        draw_with_popup_opacity(&mut frame, rect, motion_opacity, |f| {
            draw_edit_toolbar_into(f, rect, &scene, skin, backdrop_active, overlay_opacity);
        });
        match self.window.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.present_retry_after = None;
                self.window.apply_bounds(draw_rect);
                self.window.show_no_activate();
                self.hits = scene.into_hit_map();
                self.base_rect = popup_rect;
                self.last_motion_opacity = motion_opacity;
                self.dirty = animating;
                self.last_state = Some(state);
                self.last_anchor_rect = trigger_rect;
                self.last_taskbar_rect = taskbar_rect;
                self.last_work_area = work_area;
                self.last_edge = Some(edge);
                self.last_dpi = effective_dpi;
                self.last_skin = Some(skin.clone());
                self.last_opacity = overlay_opacity;
            }
            Ok(PresentOutcome::Occluded | PresentOutcome::RetryLater) | Err(_) => {
                self.present_retry_after = Some(now + Duration::from_millis(120));
                self.dirty = true;
            }
        }
    }
}
