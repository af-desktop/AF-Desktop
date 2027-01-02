//! 任务栏音频轻弹窗（输出设备 / 输入设备 / 竖向应用音量），复刻视频 2：
//! - 100% 基于 `af_widgets::ui`（`taffy` Flexbox）与 `af_skin` 语义 Token，零硬编码视觉值；
//! - 使用 `PopupAnchor::TaskbarEdge` 紧贴任务栏外沿，彻底消除悬停条大空隙；
//! - 实机与 `--overlay-export` 共享同一套声明式布局求解与场景绘制函数。

use std::time::{Duration, Instant};

use af_audio::device::Direction;
use af_render::{DpiScale, FontSystem, Frame, Layer, Rect as DipRect, TextAlign};
use af_skin::{FontWeight, Skin, TextSize};
use af_widgets::ui::{Element, LayoutBounds, LayoutScene, div, text};
use windows::{
    Win32::{
        Foundation::{POINT, RECT},
        UI::Input::KeyboardAndMouse::VK_ESCAPE,
    },
    core::w,
};

use super::{
    audio_shared::{
        AudioAction, AudioControlSnapshot, AudioDeviceItem, SLIDER_DEBOUNCE, VOLUME_SETTLE_PROTECT,
        VOLUME_WHEEL_STEP, device_option_row, draw_scrollbar, percent_str, pick_primary_app_index,
        rect_contains, slider_percent_vertical, wheel_notches, win11_slider,
    },
    panel_spring::{PanelHeightSpring, anchored_height_rect},
    surface::{
        OverlayGpuShared, OverlayInputEvent, OverlayWindow, OverlayWindowOptions, PopupAnchor,
        PopupMotion, PopupPlacement, PresentOutcome, compute_popup_rect, draw_overlay_surface,
        draw_with_popup_opacity, monitor_work_area_and_dpi, offset_rect, popup_motion_policy,
        slide_offset_for_placement,
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum CompactAudioMode {
    OutputDevice,
    InputDevice,
    AppVolume,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum CompactHit {
    Device(usize),
    VolumeSlider,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::native) struct CompactDrawState {
    pub hovered_device: Option<usize>,
    pub slider_hovered: bool,
    pub slider_dragging: bool,
    pub scroll_dip: f32,
}

pub(in crate::native) struct CompactScenes {
    pub total_size_dip: [f32; 2],
    pub header_scene: LayoutScene<CompactHit>,
    pub list_viewport: Option<DipRect>,
    pub list_content_h_dip: f32,
    pub list_scene: Option<LayoutScene<CompactHit>>,
    pub slider_hit_rect: Option<DipRect>,
    pub max_scroll_dip: f32,
}

fn sanitize_non_neg(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn build_device_list_el(
    devices: &[AudioDeviceItem],
    hovered_device: Option<usize>,
    inner_w: f32,
    skin: &Skin,
) -> Element<CompactHit> {
    let mut col = div()
        .w(inner_w)
        .flex_col()
        .items_stretch()
        .gap(skin.controls.popover_row_gap_dip);
    for (idx, dev) in devices.iter().enumerate() {
        col = col.child(
            device_option_row(
                &dev.name,
                dev.is_default,
                hovered_device == Some(idx),
                dev.bluetooth_battery,
                2,
                skin,
            )
            .hit_id(CompactHit::Device(idx)),
        );
    }
    col
}

/// 求解任务栏轻弹窗声明式布局（原点 `[0.0, 0.0]`），供实机与离屏测试共用。
pub(in crate::native) fn solve_compact_layout(
    mode: CompactAudioMode,
    snapshot: &AudioControlSnapshot,
    state: &CompactDrawState,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> CompactScenes {
    solve_compact_layout_at([0.0, 0.0], mode, snapshot, state, skin, fonts)
}

/// 求解指定画布原点偏移的任务栏轻弹窗声明式布局（供多图画廊导出复用）。
pub(in crate::native) fn solve_compact_layout_at(
    origin_dip: [f32; 2],
    mode: CompactAudioMode,
    snapshot: &AudioControlSnapshot,
    state: &CompactDrawState,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> CompactScenes {
    let [ox, oy] = origin_dip;
    let pad = skin.controls.popover_padding_dip;

    match mode {
        CompactAudioMode::OutputDevice | CompactAudioMode::InputDevice => {
            let total_w = skin.controls.popover_compact_width_dip;
            let inner_w = (total_w - pad * 2.0).max(1.0);
            let (heading, devices) = match mode {
                CompactAudioMode::OutputDevice => ("输出设备", snapshot.output_devices.as_slice()),
                CompactAudioMode::InputDevice => ("输入设备", snapshot.input_devices.as_slice()),
                CompactAudioMode::AppVolume => unreachable!(),
            };
            let current_name = devices
                .iter()
                .find(|d| d.is_default)
                .map(|d| d.name.as_str())
                .filter(|s| !s.is_empty());

            let header_el = div()
                .w(total_w)
                .pt(pad)
                .px(pad)
                .pb(skin.controls.popover_section_gap_dip)
                .flex_row()
                .items_center()
                .justify_between()
                .gap(skin.spacing.sm_dip)
                .child(
                    text(heading)
                        .text_role(TextSize::PopoverHeading)
                        .weight(FontWeight::Medium)
                        .color(skin.colors.popover_foreground)
                        .shrink_0(),
                )
                .child_opt(current_name.map(|name| {
                    text(name)
                        .flex_1()
                        .text_role(TextSize::PopoverCaption)
                        .weight(FontWeight::Regular)
                        .color(skin.colors.muted_foreground)
                        .text_align(TextAlign::Right)
                        .wrap()
                        .max_lines(2)
                }));
            let header_scene = header_el.layout(
                fonts,
                skin,
                LayoutBounds::width_auto_height(total_w).at(ox, oy),
            );
            let header_h = header_scene.root_rect().h;
            let max_list_h = skin
                .controls
                .popover_compact_list_max_height_dip
                .max(skin.controls.popover_item_height_dip);

            let (list_scene, content_h, viewport_h, max_scroll_dip) = if devices.is_empty() {
                let empty_el = div()
                    .w(inner_w)
                    .min_h(skin.controls.popover_item_height_dip)
                    .py(skin.spacing.md_dip)
                    .items_center()
                    .justify_center()
                    .child(
                        text("暂无可用音频设备")
                            .text_role(TextSize::PopoverBody)
                            .weight(FontWeight::Regular)
                            .color(skin.colors.muted_foreground)
                            .text_align(TextAlign::Center),
                    );
                let scene = empty_el.layout(
                    fonts,
                    skin,
                    LayoutBounds::width_auto_height(inner_w).at(ox + pad, oy + header_h),
                );
                let ch = scene.root_rect().h;
                (scene, ch, ch.min(max_list_h), 0.0)
            } else {
                let requested_scroll = sanitize_non_neg(state.scroll_dip);
                let mut scene = build_device_list_el(devices, state.hovered_device, inner_w, skin)
                    .layout(
                        fonts,
                        skin,
                        LayoutBounds::width_auto_height(inner_w)
                            .at(ox + pad, oy + header_h - requested_scroll),
                    );
                let ch = scene.root_rect().h;
                let vh = ch.min(max_list_h);
                let max_scroll = (ch - vh).max(0.0);
                let clamped_scroll = requested_scroll.clamp(0.0, max_scroll);
                if (clamped_scroll - requested_scroll).abs() > f32::EPSILON {
                    scene = build_device_list_el(devices, state.hovered_device, inner_w, skin)
                        .layout(
                            fonts,
                            skin,
                            LayoutBounds::width_auto_height(inner_w)
                                .at(ox + pad, oy + header_h - clamped_scroll),
                        );
                }
                (scene, ch, vh, max_scroll)
            };

            let list_viewport = Some(DipRect::new(ox + pad, oy + header_h, inner_w, viewport_h));
            CompactScenes {
                total_size_dip: [total_w, header_h + viewport_h + pad],
                header_scene,
                list_viewport,
                list_content_h_dip: content_h,
                list_scene: Some(list_scene),
                slider_hit_rect: None,
                max_scroll_dip,
            }
        }
        CompactAudioMode::AppVolume => {
            let total_w = skin.controls.popover_volume_width_dip;
            let primary_app = pick_primary_app_index(&snapshot.applications)
                .and_then(|idx| snapshot.applications.get(idx));

            let (title, title_color, value_label, slider_wrap) = match primary_app {
                Some(app) => {
                    let label = if app.muted {
                        "静音"
                    } else {
                        percent_str(app.volume_percent)
                    };
                    let active = state.slider_hovered || state.slider_dragging;
                    let wrap = div()
                        .px(skin.spacing.sm_dip)
                        .items_center()
                        .justify_center()
                        .shrink_0()
                        .hit_id(CompactHit::VolumeSlider)
                        .child(win11_slider(
                            app.volume_percent,
                            true,
                            app.muted,
                            false,
                            active,
                            skin,
                        ));
                    (
                        app.name.as_str(),
                        skin.colors.popover_foreground,
                        label,
                        wrap,
                    )
                }
                None => {
                    let wrap = div()
                        .px(skin.spacing.sm_dip)
                        .items_center()
                        .justify_center()
                        .shrink_0()
                        .child(win11_slider(0, true, true, true, false, skin));
                    ("暂无播放应用", skin.colors.muted_foreground, "--", wrap)
                }
            };

            let root = div()
                .w(total_w)
                .p(pad)
                .flex_col()
                .items_center()
                .gap(skin.controls.popover_section_gap_dip)
                .child(
                    div()
                        .w_full()
                        .flex_col()
                        .items_center()
                        .gap(skin.controls.popover_row_gap_dip)
                        .child(
                            text(title)
                                .w_full()
                                .text_role(TextSize::PopoverBody)
                                .weight(FontWeight::Medium)
                                .color(title_color)
                                .text_align(TextAlign::Center)
                                .wrap()
                                .max_lines(2),
                        )
                        .child(
                            text(value_label)
                                .w_full()
                                .text_role(TextSize::PopoverCaption)
                                .weight(FontWeight::Regular)
                                .mono()
                                .color(skin.colors.muted_foreground)
                                .text_align(TextAlign::Center),
                        ),
                )
                .child(slider_wrap);

            let header_scene = root.layout(
                fonts,
                skin,
                LayoutBounds::width_auto_height(total_w).at(ox, oy),
            );
            let slider_hit_rect = header_scene.hit_map().rect_of(&CompactHit::VolumeSlider);
            CompactScenes {
                total_size_dip: [total_w, header_scene.root_rect().h],
                header_scene,
                list_viewport: None,
                list_content_h_dip: 0.0,
                list_scene: None,
                slider_hit_rect,
                max_scroll_dip: 0.0,
            }
        }
    }
}

/// 将已求解的轻弹窗场景绘制到 `Frame`。调用方须保证 `scenes` 以同一 `origin_dip` 求解。
pub(in crate::native) fn paint_compact_scenes<'a>(
    frame: &mut Frame<'a>,
    origin_dip: [f32; 2],
    scenes: &'a CompactScenes,
    scroll_dip: f32,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    let outer = DipRect::new(
        origin_dip[0],
        origin_dip[1],
        scenes.total_size_dip[0],
        scenes.total_size_dip[1],
    );
    draw_overlay_surface(
        frame,
        outer,
        skin.radius.card_dip,
        skin,
        backdrop_active,
        overlay_opacity,
    );
    scenes.header_scene.paint(frame, skin);
    if let (Some(list_scene), Some(viewport)) = (&scenes.list_scene, scenes.list_viewport) {
        if scenes.max_scroll_dip > 0.0 {
            // `LayoutScene::paint` 内部会重置 `frame.clip(None)`，因此溢出滚动时用隔离图层做硬裁剪。
            let mut list_frame = Frame::new(frame.dpi, frame.time);
            list_scene.paint(&mut list_frame, skin);
            frame.layer(Layer::new(viewport), list_frame, None);
        } else {
            list_scene.paint(frame, skin);
        }
        frame.clip(Some(viewport));
        draw_scrollbar(frame, viewport, scenes.list_content_h_dip, scroll_dip, skin);
        frame.clip(None);
    }
}

struct PendingSliderCommit {
    application_id: String,
    percent: u8,
    unmute: bool,
    due: Instant,
}

struct LastCommittedVolume {
    instance_id: String,
    application_id: String,
    percent: u8,
    muted_override: Option<bool>,
    at: Instant,
}

/// 任务栏轻弹窗非阻塞控制器（输出设备 / 输入设备 / 竖向应用音量）。
pub(super) struct CompactAudioOverlay {
    window: OverlayWindow,
    open: bool,
    motion: PopupMotion,
    height_spring: PanelHeightSpring,
    base_rect: RECT,
    mode: CompactAudioMode,
    placement: Option<PopupPlacement>,
    work_area: RECT,
    snapshot: AudioControlSnapshot,
    scroll_dip: f32,
    max_scroll_dip: f32,
    last_size_dip: [f32; 2],
    list_viewport: Option<DipRect>,
    slider_hit_rect: Option<DipRect>,
    device_hit_rects: Vec<(usize, DipRect)>,
    hovered_device: Option<usize>,
    pressed_device: Option<usize>,
    slider_hovered: bool,
    dragging_slider: bool,
    pointer_dip: Option<[f32; 2]>,
    pending_slider: Option<PendingSliderCommit>,
    last_committed_volume: Option<LastCommittedVolume>,
    deferred_actions: Vec<AudioAction>,
    last_skin: Option<Skin>,
    last_opacity: f32,
    needs_relayout: bool,
    dirty: bool,
    system_appearance_changed: bool,
    event_buf: Vec<OverlayInputEvent>,
}

impl CompactAudioOverlay {
    pub(super) fn new() -> Self {
        Self {
            window: OverlayWindow::new(),
            open: false,
            motion: PopupMotion::default(),
            height_spring: PanelHeightSpring::new(popup_motion_policy()),
            base_rect: RECT::default(),
            mode: CompactAudioMode::OutputDevice,
            placement: None,
            work_area: RECT::default(),
            snapshot: AudioControlSnapshot::default(),
            scroll_dip: 0.0,
            max_scroll_dip: 0.0,
            last_size_dip: [0.0, 0.0],
            list_viewport: None,
            slider_hit_rect: None,
            device_hit_rects: Vec::new(),
            hovered_device: None,
            pressed_device: None,
            slider_hovered: false,
            dragging_slider: false,
            pointer_dip: None,
            pending_slider: None,
            last_committed_volume: None,
            deferred_actions: Vec::new(),
            last_skin: None,
            last_opacity: 0.0,
            needs_relayout: false,
            dirty: false,
            system_appearance_changed: false,
            event_buf: Vec::with_capacity(32),
        }
    }

    pub(super) fn take_system_appearance_changed(&mut self) -> bool {
        std::mem::take(&mut self.system_appearance_changed)
    }

    pub(super) const fn is_open(&self) -> bool {
        self.open && !self.motion.is_closing()
    }

    pub(super) fn wants_tick(&self) -> bool {
        !self.deferred_actions.is_empty()
            || (self.open
                && (self.dirty
                    || self.needs_relayout
                    || self.pending_slider.is_some()
                    || self.dragging_slider
                    || self.motion.is_animating()
                    || self.height_spring.is_animating()))
    }

    pub(super) fn active_rects(&self, out: &mut Vec<RECT>) {
        if self.is_open() && self.window.is_visible() {
            out.push(self.window.rect());
        }
    }

    pub(super) fn destroy(&mut self) {
        self.close();
        self.window.destroy();
    }

    pub(super) fn trim_hidden(&mut self, now: Instant, max_idle: Duration) {
        if !self.open {
            self.window.maybe_destroy_if_hidden(now, max_idle);
        }
    }

    pub(super) fn close(&mut self) {
        self.window.hide();
        self.open = false;
        self.motion.reset_hidden();
        self.height_spring.reset();
        self.placement = None;
        self.scroll_dip = 0.0;
        self.max_scroll_dip = 0.0;
        self.last_size_dip = [0.0, 0.0];
        self.list_viewport = None;
        self.slider_hit_rect = None;
        self.device_hit_rects.clear();
        self.hovered_device = None;
        self.pressed_device = None;
        self.slider_hovered = false;
        self.dragging_slider = false;
        self.pointer_dip = None;
        self.pending_slider = None;
        self.needs_relayout = false;
        self.dirty = false;
    }

    fn begin_close(&mut self) {
        if !self.open || self.motion.is_closing() {
            return;
        }
        self.window.release_capture();
        self.dragging_slider = false;
        self.pressed_device = None;
        self.motion.set_policy(popup_motion_policy());
        self.motion.close();
        if self.motion.is_hidden() {
            self.close();
            return;
        }
        self.dirty = true;
    }

    fn animated_rect(&self, dpi: u32) -> RECT {
        let scale = DpiScale::from_dpi(dpi);
        let anchor_bottom = self
            .placement
            .is_some_and(|p| p.edge == super::surface::TaskbarEdge::Bottom);
        let h_base = if self.height_spring.is_animating() {
            let h_px = scale.dip_to_px_size(self.height_spring.current_height_dip());
            anchored_height_rect(self.base_rect, h_px, anchor_bottom, self.work_area)
        } else {
            self.base_rect
        };
        let offset = self
            .motion
            .slide_offset_px(self.motion.current_slide_dip(), scale.factor());
        let anchor_y = self
            .placement
            .map_or(h_base.bottom, |p| rect_center(p.trigger_rect).y);
        let (dx, dy) = slide_offset_for_placement(self.placement, h_base, anchor_y, offset);
        offset_rect(h_base, dx, dy)
    }

    pub(super) fn dismiss_from_outside_click(&mut self) {
        if !self.is_open() {
            return;
        }
        self.flush_pending_to_deferred(Instant::now());
        self.begin_close();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open(
        &mut self,
        gpu: &mut OverlayGpuShared,
        placement: PopupPlacement,
        mode: CompactAudioMode,
        snapshot: AudioControlSnapshot,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> bool {
        if self.open {
            self.flush_pending_to_deferred(Instant::now());
        }
        self.close();
        let options = OverlayWindowOptions {
            activatable: true,
            click_through: false,
            topmost: true,
        };
        if !self
            .window
            .ensure_ready(gpu, options, w!("AFD Compact Audio"))
        {
            return false;
        }
        let anchor_pt = rect_center(placement.trigger_rect);
        let (_mon, work_area, dpi) = monitor_work_area_and_dpi(anchor_pt);
        self.mode = mode;
        self.placement = Some(placement);
        self.work_area = work_area;
        self.snapshot = snapshot;
        self.motion = PopupMotion::new(popup_motion_policy());
        self.motion.open();
        self.height_spring = PanelHeightSpring::new(popup_motion_policy());
        self.window
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        self.last_skin = Some(skin.clone());
        self.last_opacity = overlay_opacity;
        self.open = true;
        self.needs_relayout = true;
        self.dirty = true;
        if self
            .render_and_sync(gpu, skin, overlay_opacity, dpi, fonts)
            .is_err()
        {
            self.close();
            return false;
        }
        true
    }

    /// 合并后台异步刷新到的音频快照；拖拽或刚提交 600ms 内保留本地乐观音量防回弹。
    pub(super) fn update_snapshot(
        &mut self,
        _gpu: &OverlayGpuShared,
        mut next: AudioControlSnapshot,
    ) {
        if !self.open {
            return;
        }
        let now = Instant::now();
        if !next.instance_id.is_empty() && next.instance_id == self.snapshot.instance_id {
            let protected = if let Some(pending) = self.pending_slider.as_ref() {
                Some((
                    pending.application_id.as_str(),
                    pending.percent,
                    pending.unmute.then_some(false),
                ))
            } else if self.dragging_slider {
                pick_primary_app_index(&self.snapshot.applications)
                    .and_then(|idx| self.snapshot.applications.get(idx))
                    .map(|app| (app.id.as_str(), app.volume_percent, Some(app.muted)))
            } else {
                self.last_committed_volume
                    .as_ref()
                    .filter(|last| {
                        last.instance_id == next.instance_id
                            && now.saturating_duration_since(last.at) < VOLUME_SETTLE_PROTECT
                    })
                    .map(|last| {
                        (
                            last.application_id.as_str(),
                            last.percent,
                            last.muted_override,
                        )
                    })
            };
            if let Some((app_id, pct, muted_override)) = protected
                && let Some(app) = next.applications.iter_mut().find(|a| a.id == app_id)
            {
                app.volume_percent = pct;
                if let Some(muted) = muted_override {
                    app.muted = muted;
                }
            }
        }
        self.snapshot = next;
        self.needs_relayout = true;
        self.dirty = true;
    }

    pub(super) fn tick(
        &mut self,
        gpu: &mut OverlayGpuShared,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Vec<AudioAction> {
        let mut actions = std::mem::take(&mut self.deferred_actions);
        if !self.open {
            return actions;
        }
        let now = Instant::now();
        if !self.window.is_alive() {
            self.flush_pending_slider(&mut actions, now);
            self.close();
            return actions;
        }
        let mut active_dpi = self.window.dpi().max(96);
        if self.motion.is_animating() {
            let _ = self.motion.step(now);
            if self.motion.is_hidden() {
                self.close();
                return actions;
            }
            self.window.apply_bounds(self.animated_rect(active_dpi));
            self.dirty = true;
        }
        if self.height_spring.is_animating() {
            self.height_spring.set_policy(popup_motion_policy());
            let _ = self.height_spring.step(now);
            self.window
                .place(gpu, self.animated_rect(active_dpi), active_dpi);
            self.dirty = true;
        }
        if self.motion.is_closing() {
            let mut scratch = std::mem::take(&mut self.event_buf);
            self.window.drain_events(&mut scratch);
            scratch.clear();
            self.event_buf = scratch;
            if self.dirty {
                let _ = self.render_and_sync(gpu, skin, overlay_opacity, active_dpi, fonts);
            }
            return actions;
        }
        if self.last_skin.as_ref() != Some(skin)
            || (self.last_opacity - overlay_opacity).abs() > f32::EPSILON
        {
            self.last_skin = Some(skin.clone());
            self.last_opacity = overlay_opacity;
            self.window
                .sync_backdrop(&skin.surface_card, skin.is_dark, true);
            self.needs_relayout = true;
            self.dirty = true;
        }

        let mut events = std::mem::take(&mut self.event_buf);
        self.window.drain_events(&mut events);
        let mut dismiss = false;

        for ev in events.drain(..) {
            match ev {
                OverlayInputEvent::Deactivated(_)
                | OverlayInputEvent::CloseRequested
                | OverlayInputEvent::Destroyed => {
                    dismiss = true;
                }
                OverlayInputEvent::Paint => {
                    self.dirty = true;
                }
                OverlayInputEvent::DpiChanged(new_dpi) => {
                    active_dpi = new_dpi.max(96);
                    if let Some(placement) = self.placement {
                        let (_mon, work_area, _) =
                            monitor_work_area_and_dpi(rect_center(placement.trigger_rect));
                        self.work_area = work_area;
                    }
                    self.window
                        .sync_backdrop(&skin.surface_card, skin.is_dark, true);
                    self.needs_relayout = true;
                    self.dirty = true;
                }
                OverlayInputEvent::KeyDown(vk) => {
                    if vk == VK_ESCAPE.0 {
                        dismiss = true;
                    }
                }
                OverlayInputEvent::PointerMove(pt) => {
                    self.pointer_dip = Some(pt);
                    if self.dragging_slider {
                        self.apply_slider_drag(pt[1], skin, now);
                    } else if self.refresh_hover(pt) {
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::PointerLeave => {
                    if !self.dragging_slider {
                        self.pointer_dip = None;
                        if self.hovered_device.take().is_some() || self.slider_hovered {
                            self.slider_hovered = false;
                            self.dirty = true;
                        }
                    }
                }
                OverlayInputEvent::MouseDown(pt) => {
                    self.pointer_dip = Some(pt);
                    match self.mode {
                        CompactAudioMode::AppVolume => {
                            if self.slider_hit_rect.is_some_and(|r| rect_contains(r, pt))
                                && pick_primary_app_index(&self.snapshot.applications).is_some()
                            {
                                self.dragging_slider = true;
                                self.slider_hovered = true;
                                self.window.set_capture();
                                self.apply_slider_drag(pt[1], skin, now);
                            }
                        }
                        CompactAudioMode::OutputDevice | CompactAudioMode::InputDevice => {
                            self.pressed_device = self.device_hit_at(pt);
                        }
                    }
                }
                OverlayInputEvent::MouseUp(pt) => {
                    self.pointer_dip = Some(pt);
                    if self.dragging_slider {
                        self.dragging_slider = false;
                        self.window.release_capture();
                        self.apply_slider_drag(pt[1], skin, now);
                        self.flush_pending_slider(&mut actions, now);
                        let _ = self.refresh_hover(pt);
                        self.dirty = true;
                        continue;
                    }
                    if matches!(
                        self.mode,
                        CompactAudioMode::OutputDevice | CompactAudioMode::InputDevice
                    ) && let Some(pressed_idx) = self.pressed_device.take()
                        && self.device_hit_at(pt) == Some(pressed_idx)
                    {
                        self.select_device(pressed_idx, &mut actions);
                        dismiss = true;
                    }
                }
                OverlayInputEvent::CaptureLost => {
                    self.pressed_device = None;
                    if self.dragging_slider {
                        self.dragging_slider = false;
                        self.flush_pending_slider(&mut actions, now);
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::Wheel {
                    point_dip: _,
                    delta,
                } => {
                    let notches = wheel_notches(delta);
                    if notches == 0 {
                        continue;
                    }
                    match self.mode {
                        CompactAudioMode::AppVolume => {
                            if let Some(idx) = pick_primary_app_index(&self.snapshot.applications)
                                && let Some(app) = self.snapshot.applications.get(idx)
                            {
                                let next = (i32::from(app.volume_percent)
                                    + notches * VOLUME_WHEEL_STEP)
                                    .clamp(0, 100) as u8;
                                self.apply_primary_volume_change(next, now);
                            }
                        }
                        CompactAudioMode::OutputDevice | CompactAudioMode::InputDevice => {
                            if self.max_scroll_dip > 0.0 {
                                let step = skin.controls.popover_item_height_dip
                                    + skin.controls.popover_row_gap_dip;
                                let next_scroll = (self.scroll_dip - notches as f32 * step)
                                    .clamp(0.0, self.max_scroll_dip);
                                if (next_scroll - self.scroll_dip).abs() > 0.5 {
                                    self.scroll_dip = next_scroll;
                                    self.dirty = true;
                                }
                            }
                        }
                    }
                }
                OverlayInputEvent::SettingsChanged => {
                    self.window.invalidate_backdrop();
                    self.window
                        .sync_backdrop(&skin.surface_card, skin.is_dark, true);
                    self.needs_relayout = true;
                    self.dirty = true;
                    self.system_appearance_changed = true;
                }
                OverlayInputEvent::RightUp(_) => {}
            }
        }
        self.event_buf = events;

        if dismiss {
            self.flush_pending_slider(&mut actions, now);
            self.begin_close();
            return actions;
        }

        if self
            .pending_slider
            .as_ref()
            .is_some_and(|pending| now >= pending.due)
        {
            self.flush_pending_slider(&mut actions, now);
        }

        if (self.dirty || self.needs_relayout)
            && self
                .render_and_sync(gpu, skin, overlay_opacity, active_dpi, fonts)
                .is_err()
            && !self.window.is_visible()
        {
            self.close();
        }
        actions
    }

    fn build_draw_state(&self) -> CompactDrawState {
        CompactDrawState {
            hovered_device: self.hovered_device,
            slider_hovered: self.slider_hovered,
            slider_dragging: self.dragging_slider,
            scroll_dip: self.scroll_dip,
        }
    }

    fn refresh_hover(&mut self, pt: [f32; 2]) -> bool {
        match self.mode {
            CompactAudioMode::OutputDevice | CompactAudioMode::InputDevice => {
                let next = self.device_hit_at(pt);
                let changed = next != self.hovered_device;
                self.hovered_device = next;
                self.slider_hovered = false;
                changed
            }
            CompactAudioMode::AppVolume => {
                let next = self.slider_hit_rect.is_some_and(|r| rect_contains(r, pt))
                    && pick_primary_app_index(&self.snapshot.applications).is_some();
                let changed = next != self.slider_hovered;
                self.slider_hovered = next;
                self.hovered_device = None;
                changed
            }
        }
    }

    fn device_hit_at(&self, pt: [f32; 2]) -> Option<usize> {
        let viewport = self.list_viewport?;
        if !rect_contains(viewport, pt) {
            return None;
        }
        self.device_hit_rects
            .iter()
            .rev()
            .find(|(_, rect)| rect_contains(*rect, pt))
            .map(|(idx, _)| *idx)
    }

    fn select_device(&mut self, index: usize, actions: &mut Vec<AudioAction>) {
        let (list, direction) = match self.mode {
            CompactAudioMode::OutputDevice => {
                (&mut self.snapshot.output_devices, Direction::Output)
            }
            CompactAudioMode::InputDevice => (&mut self.snapshot.input_devices, Direction::Input),
            CompactAudioMode::AppVolume => return,
        };
        let Some(target) = list.get(index) else {
            return;
        };
        let endpoint_id = target.id.clone();
        for (i, dev) in list.iter_mut().enumerate() {
            dev.is_default = i == index;
        }
        if !self.snapshot.instance_id.is_empty() {
            actions.push(AudioAction::SetDefaultDevice {
                instance_id: self.snapshot.instance_id.clone(),
                endpoint_id,
                direction,
            });
        }
        self.dirty = true;
    }

    fn apply_slider_drag(&mut self, y_dip: f32, skin: &Skin, now: Instant) {
        let Some(rect) = self.slider_hit_rect else {
            return;
        };
        let next_pct = slider_percent_vertical(rect, y_dip, skin);
        self.apply_primary_volume_change(next_pct, now);
    }

    fn apply_primary_volume_change(&mut self, next_pct: u8, now: Instant) {
        let Some(idx) = pick_primary_app_index(&self.snapshot.applications) else {
            return;
        };
        let Some(app) = self.snapshot.applications.get_mut(idx) else {
            return;
        };
        let clamped = next_pct.min(100);
        let unmute_now = app.muted && clamped > 0;
        if app.volume_percent == clamped && !unmute_now {
            return;
        }
        app.volume_percent = clamped;
        if unmute_now {
            app.muted = false;
        }
        let prev_unmute = self
            .pending_slider
            .as_ref()
            .is_some_and(|p| p.application_id == app.id && p.unmute);
        self.pending_slider = Some(PendingSliderCommit {
            application_id: app.id.clone(),
            percent: clamped,
            unmute: prev_unmute || unmute_now,
            due: now + SLIDER_DEBOUNCE,
        });
        self.dirty = true;
    }

    fn flush_pending_to_deferred(&mut self, now: Instant) {
        let mut flushed = Vec::new();
        self.flush_pending_slider(&mut flushed, now);
        self.deferred_actions.extend(flushed);
    }

    fn flush_pending_slider(&mut self, actions: &mut Vec<AudioAction>, now: Instant) {
        let Some(pending) = self.pending_slider.take() else {
            return;
        };
        if self.snapshot.instance_id.is_empty() {
            return;
        }
        let unchanged_volume = self.last_committed_volume.as_ref().is_some_and(|last| {
            last.instance_id == self.snapshot.instance_id
                && last.application_id == pending.application_id
                && last.percent == pending.percent
        });
        if pending.unmute {
            actions.push(AudioAction::SetAppMute {
                instance_id: self.snapshot.instance_id.clone(),
                application_id: pending.application_id.clone(),
                muted: false,
            });
        }
        if !unchanged_volume {
            actions.push(AudioAction::SetAppVolume {
                instance_id: self.snapshot.instance_id.clone(),
                application_id: pending.application_id.clone(),
                percent: pending.percent,
            });
        }
        if pending.unmute || !unchanged_volume {
            self.last_committed_volume = Some(LastCommittedVolume {
                instance_id: self.snapshot.instance_id.clone(),
                application_id: pending.application_id,
                percent: pending.percent,
                muted_override: pending.unmute.then_some(false),
                at: now,
            });
        }
    }

    fn place_for_size(
        &mut self,
        gpu: &OverlayGpuShared,
        size_dip: [f32; 2],
        skin: &Skin,
        dpi: u32,
    ) {
        let Some(placement) = self.placement else {
            return;
        };
        let scale = DpiScale::from_dpi(dpi);
        let w_px = scale.dip_to_px_size(size_dip[0]);
        let h_px = scale.dip_to_px_size(size_dip[1]);
        let gap_px = scale.dip_to_px(skin.controls.popover_anchor_gap_dip);
        let margin_px = scale.dip_to_px(skin.controls.popover_screen_margin_dip);
        let target = compute_popup_rect(
            PopupAnchor::TaskbarEdge { placement, gap_px },
            w_px,
            h_px,
            self.work_area,
            margin_px,
        );
        self.base_rect = target;
        self.height_spring.set_policy(popup_motion_policy());
        self.height_spring
            .retarget(size_dip[1], false, Instant::now());
        let placed = self.animated_rect(dpi);
        self.window.place(gpu, placed, dpi);
    }

    fn render_and_sync(
        &mut self,
        gpu: &mut OverlayGpuShared,
        skin: &Skin,
        overlay_opacity: f32,
        dpi: u32,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, ()> {
        let draw_state = self.build_draw_state();
        let scenes = solve_compact_layout(self.mode, &self.snapshot, &draw_state, skin, fonts);

        self.max_scroll_dip = scenes.max_scroll_dip;
        self.scroll_dip = self.scroll_dip.clamp(0.0, scenes.max_scroll_dip);
        self.list_viewport = scenes.list_viewport;
        self.slider_hit_rect = scenes.slider_hit_rect;
        self.device_hit_rects.clear();
        if let Some(list_scene) = &scenes.list_scene {
            for (id, rect) in list_scene.hit_map().entries() {
                if let CompactHit::Device(idx) = *id {
                    self.device_hit_rects.push((idx, *rect));
                }
            }
        }

        let size_changed = (scenes.total_size_dip[0] - self.last_size_dip[0]).abs() > 0.5
            || (scenes.total_size_dip[1] - self.last_size_dip[1]).abs() > 0.5;
        if self.needs_relayout || size_changed {
            self.place_for_size(gpu, scenes.total_size_dip, skin, dpi);
            self.last_size_dip = scenes.total_size_dip;
            self.needs_relayout = false;
        }

        let hover_changed = if !self.dragging_slider
            && !self.motion.is_closing()
            && let Some(pt) = self.pointer_dip
        {
            self.refresh_hover(pt)
        } else {
            false
        };

        let backdrop_active = self.window.backdrop_active();
        let alpha = self.motion.progress();
        let anim_h_dip = if self.height_spring.is_animating() {
            self.height_spring.current_height_dip().max(1.0)
        } else {
            scenes.total_size_dip[1]
        };
        let outer = DipRect::new(0.0, 0.0, scenes.total_size_dip[0], anim_h_dip);
        let mut frame = Frame::new(dpi.max(96), Duration::ZERO);
        draw_with_popup_opacity(&mut frame, outer, alpha, |target_frame| {
            if self.height_spring.is_animating() {
                let mut inner = Frame::new(dpi.max(96), Duration::ZERO);
                paint_compact_scenes(
                    &mut inner,
                    [0.0, 0.0],
                    &scenes,
                    self.scroll_dip,
                    skin,
                    backdrop_active,
                    overlay_opacity,
                );
                target_frame.layer(Layer::new(outer), inner, None);
                target_frame.quad(
                    outer,
                    skin.radius.card_dip,
                    af_render::Paint::Outline {
                        color: skin.colors.border,
                        width_dip: skin.radius.border_width_dip,
                    },
                );
            } else {
                paint_compact_scenes(
                    target_frame,
                    [0.0, 0.0],
                    &scenes,
                    self.scroll_dip,
                    skin,
                    backdrop_active,
                    overlay_opacity,
                );
            }
        });
        match self.window.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.dirty = hover_changed;
                if !self.window.is_visible() && !self.motion.is_closing() {
                    self.window.show_activated();
                }
                Ok(PresentOutcome::Presented)
            }
            Ok(outcome @ (PresentOutcome::RetryLater | PresentOutcome::Occluded)) => {
                self.dirty = true;
                Ok(outcome)
            }
            Err(_) => Err(()),
        }
    }
}

fn rect_center(rect: RECT) -> POINT {
    POINT {
        x: rect
            .left
            .saturating_add(rect.right.saturating_sub(rect.left) / 2),
        y: rect
            .top
            .saturating_add(rect.bottom.saturating_sub(rect.top) / 2),
    }
}

#[cfg(test)]
mod tests {
    use af_skin::BuiltinSkinId;

    use super::*;
    use crate::native::overlays::audio_shared::{AppMixerItem, BatteryBadge};

    fn dark_skin() -> Skin {
        Skin::builtin(BuiltinSkinId::DarkFrosted)
    }

    fn make_device(idx: usize, direction: Direction, is_default: bool) -> AudioDeviceItem {
        AudioDeviceItem {
            id: format!("ep-{idx}"),
            name: format!("扬声器设备 {idx}（高保真 USB-C 音频输出端口测试长名称）"),
            direction,
            is_default,
            bluetooth_battery: (idx == 1).then_some(BatteryBadge {
                percent: 82,
                charging: Some(false),
            }),
        }
    }

    fn make_app(id: &str, name: &str, volume_percent: u8, is_current_media: bool) -> AppMixerItem {
        AppMixerItem {
            id: id.to_owned(),
            name: name.to_owned(),
            icon: None,
            volume_percent,
            muted: false,
            is_current_media,
            routable_output: true,
            routable_input: false,
            routed_output_id: None,
            routed_input_id: None,
            route_status: None,
        }
    }

    #[test]
    fn output_device_scene_respects_width_caps_list_height_and_clamps_scroll() {
        let skin = dark_skin();
        let mut fonts = af_render::new_font_system();
        let snapshot = AudioControlSnapshot {
            instance_id: "inst-1".to_owned(),
            output_devices: (0..12)
                .map(|i| make_device(i, Direction::Output, i == 1))
                .collect(),
            ..Default::default()
        };

        let at_top = solve_compact_layout(
            CompactAudioMode::OutputDevice,
            &snapshot,
            &CompactDrawState::default(),
            &skin,
            &mut fonts,
        );
        assert_eq!(
            at_top.total_size_dip[0],
            skin.controls.popover_compact_width_dip
        );
        assert!(at_top.slider_hit_rect.is_none());
        let viewport = at_top.list_viewport.expect("device list viewport");
        assert!(at_top.list_content_h_dip > skin.controls.popover_compact_list_max_height_dip);
        assert_eq!(
            viewport.h,
            skin.controls.popover_compact_list_max_height_dip
        );
        assert!(at_top.max_scroll_dip > 0.0);
        assert_eq!(
            at_top
                .list_scene
                .as_ref()
                .expect("list scene")
                .hit_map()
                .len(),
            12
        );

        let clamped = solve_compact_layout(
            CompactAudioMode::OutputDevice,
            &snapshot,
            &CompactDrawState {
                scroll_dip: at_top.max_scroll_dip,
                ..Default::default()
            },
            &skin,
            &mut fonts,
        );
        let overflowed = solve_compact_layout(
            CompactAudioMode::OutputDevice,
            &snapshot,
            &CompactDrawState {
                scroll_dip: 9999.0,
                ..Default::default()
            },
            &skin,
            &mut fonts,
        );
        assert_eq!(overflowed.max_scroll_dip, clamped.max_scroll_dip);
        let clamped_list = clamped.list_scene.as_ref().expect("clamped list");
        let overflowed_list = overflowed.list_scene.as_ref().expect("overflowed list");
        assert_eq!(overflowed_list.root_rect(), clamped_list.root_rect());
        assert_eq!(
            overflowed_list.hit_map().rect_of(&CompactHit::Device(11)),
            clamped_list.hit_map().rect_of(&CompactHit::Device(11))
        );
    }

    #[test]
    fn input_device_scene_handles_short_and_empty_lists() {
        let skin = dark_skin();
        let mut fonts = af_render::new_font_system();

        let short_snapshot = AudioControlSnapshot {
            instance_id: "inst-1".to_owned(),
            input_devices: vec![
                make_device(0, Direction::Input, true),
                make_device(1, Direction::Input, false),
            ],
            ..Default::default()
        };
        let short = solve_compact_layout(
            CompactAudioMode::InputDevice,
            &short_snapshot,
            &CompactDrawState::default(),
            &skin,
            &mut fonts,
        );
        assert_eq!(
            short.total_size_dip[0],
            skin.controls.popover_compact_width_dip
        );
        assert_eq!(short.max_scroll_dip, 0.0);
        let short_list = short.list_scene.as_ref().expect("short list");
        assert!(
            short_list
                .hit_map()
                .rect_of(&CompactHit::Device(0))
                .is_some()
        );
        assert!(
            short_list
                .hit_map()
                .rect_of(&CompactHit::Device(1))
                .is_some()
        );

        let empty = solve_compact_layout(
            CompactAudioMode::InputDevice,
            &AudioControlSnapshot::default(),
            &CompactDrawState::default(),
            &skin,
            &mut fonts,
        );
        assert_eq!(
            empty.total_size_dip[0],
            skin.controls.popover_compact_width_dip
        );
        assert_eq!(empty.max_scroll_dip, 0.0);
        assert!(
            empty
                .list_scene
                .as_ref()
                .expect("empty list")
                .hit_map()
                .is_empty()
        );
        assert!(empty.total_size_dip[1] > 0.0);
    }

    #[test]
    fn app_volume_scene_exposes_vertical_slider_hit_rect() {
        let skin = dark_skin();
        let mut fonts = af_render::new_font_system();
        let snapshot = AudioControlSnapshot {
            instance_id: "inst-1".to_owned(),
            applications: vec![
                make_app("system-sounds", "系统声音", 100, false),
                make_app("exe:a", "浏览器", 30, false),
                make_app("exe:b", "网易云音乐", 64, true),
            ],
            ..Default::default()
        };

        let scenes = solve_compact_layout(
            CompactAudioMode::AppVolume,
            &snapshot,
            &CompactDrawState {
                slider_hovered: true,
                ..Default::default()
            },
            &skin,
            &mut fonts,
        );
        assert_eq!(
            scenes.total_size_dip[0],
            skin.controls.popover_volume_width_dip
        );
        assert!(scenes.list_scene.is_none());
        assert!(scenes.list_viewport.is_none());
        assert_eq!(scenes.max_scroll_dip, 0.0);

        let rect = scenes.slider_hit_rect.expect("vertical slider hit rect");
        assert_eq!(rect.h, skin.controls.popover_volume_slider_height_dip);
        assert!(rect.w >= skin.controls.slider_thumb_lg_dip);

        let pad = skin.controls.slider_thumb_lg_dip * 0.5;
        assert_eq!(slider_percent_vertical(rect, rect.y + pad, &skin), 100);
        assert_eq!(
            slider_percent_vertical(rect, rect.y + rect.h * 0.5, &skin),
            50
        );
        assert_eq!(
            slider_percent_vertical(rect, rect.y + rect.h - pad, &skin),
            0
        );
    }

    #[test]
    fn app_volume_empty_and_system_sounds_only_disable_slider() {
        let skin = dark_skin();
        let mut fonts = af_render::new_font_system();

        for snapshot in [
            AudioControlSnapshot::default(),
            AudioControlSnapshot {
                instance_id: "inst-1".to_owned(),
                applications: vec![make_app("system-sounds", "系统声音", 100, false)],
                ..Default::default()
            },
        ] {
            let scenes = solve_compact_layout(
                CompactAudioMode::AppVolume,
                &snapshot,
                &CompactDrawState::default(),
                &skin,
                &mut fonts,
            );
            assert_eq!(
                scenes.total_size_dip[0],
                skin.controls.popover_volume_width_dip
            );
            assert!(scenes.total_size_dip[1] > 0.0);
            assert!(scenes.slider_hit_rect.is_none());
            assert!(scenes.header_scene.hit_map().is_empty());
        }
    }

    #[test]
    fn solve_compact_layout_at_shifts_all_geometry() {
        let skin = dark_skin();
        let mut fonts = af_render::new_font_system();
        let snapshot = AudioControlSnapshot {
            instance_id: "inst-1".to_owned(),
            output_devices: vec![make_device(0, Direction::Output, true)],
            applications: vec![make_app("exe:player", "Player", 45, true)],
            ..Default::default()
        };

        let base = solve_compact_layout(
            CompactAudioMode::OutputDevice,
            &snapshot,
            &CompactDrawState::default(),
            &skin,
            &mut fonts,
        );
        let shifted = solve_compact_layout_at(
            [40.0, 24.0],
            CompactAudioMode::OutputDevice,
            &snapshot,
            &CompactDrawState::default(),
            &skin,
            &mut fonts,
        );
        assert_eq!(
            shifted.header_scene.root_rect().x,
            base.header_scene.root_rect().x + 40.0
        );
        assert_eq!(
            shifted.header_scene.root_rect().y,
            base.header_scene.root_rect().y + 24.0
        );
        let bvp = base.list_viewport.expect("base viewport");
        let svp = shifted.list_viewport.expect("shifted viewport");
        assert_eq!(svp.x, bvp.x + 40.0);
        assert_eq!(svp.y, bvp.y + 24.0);
        assert_eq!(svp.w, bvp.w);
        assert_eq!(svp.h, bvp.h);
        assert_eq!(
            shifted
                .list_scene
                .as_ref()
                .expect("shifted list")
                .root_rect()
                .y,
            base.list_scene.as_ref().expect("base list").root_rect().y + 24.0
        );

        let base_vol = solve_compact_layout(
            CompactAudioMode::AppVolume,
            &snapshot,
            &CompactDrawState::default(),
            &skin,
            &mut fonts,
        );
        let shifted_vol = solve_compact_layout_at(
            [40.0, 24.0],
            CompactAudioMode::AppVolume,
            &snapshot,
            &CompactDrawState::default(),
            &skin,
            &mut fonts,
        );
        let bs = base_vol.slider_hit_rect.expect("base slider");
        let ss = shifted_vol.slider_hit_rect.expect("shifted slider");
        assert_eq!(ss.x, bs.x + 40.0);
        assert_eq!(ss.y, bs.y + 24.0);
    }
}
