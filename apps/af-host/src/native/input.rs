use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use af_audio::device::Direction;
use af_components::{
    Block, Layout as ComponentLayout, Mode, PresetId, STEP_DIP, Surface as LayoutSurface, Unit,
};
use af_contract::{
    input::{ClickAction, Modifier, WheelAction},
    media::MediaAction,
    settings::{HoverControlsMode, TaskbarPlacementMode},
};
use af_taskbar::{
    Acceptance, Anchor, EdgeAlign, Span,
    edit::{Change, Edit},
};
use windows::Win32::{
    Foundation::POINT,
    Graphics::Gdi::{ClientToScreen, ScreenToClient},
    UI::{
        Input::KeyboardAndMouse::{GetCapture, GetDoubleClickTime, SetCapture},
        WindowsAndMessaging::{
            GetCursorPos, GetSystemMetrics, HCURSOR, IDC_ARROW, IDC_SIZEALL, IDC_SIZENS,
            IDC_SIZEWE, LoadCursorW, SM_CXDRAG, SM_CYDRAG, SetCursor, WindowFromPoint,
        },
    },
};

use super::{
    controls,
    host::{Drag, Host, LiveHost, TaskbarEditScope},
    media, menu, preferences, quick_launch, render, tray,
    win32::{Event, axis},
};

use af_widgets::ui::WHEEL_NOTCH;
const VOLUME_STEP_PERCENT: i32 = 2;
const TRACK_SKIP_QUIET_PERIOD: Duration = Duration::from_millis(500);
const CHORD_SUPPRESS_WINDOW: Duration = Duration::from_millis(750);

/// 切歌滚轮静默防抖期（500ms）+ 单飞门禁，合并连续快滚为单次切歌。
#[derive(Default)]
pub(super) struct TrackSkipWheelGate {
    last_event_at: Option<Instant>,
    in_flight: Arc<AtomicBool>,
}

impl TrackSkipWheelGate {
    pub(super) fn try_acquire(&mut self, now: Instant) -> Option<media::SkipGateGuard> {
        let prev = self.last_event_at.replace(now);
        if prev.is_some_and(|t| now.saturating_duration_since(t) < TRACK_SKIP_QUIET_PERIOD) {
            return None;
        }
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            Some(media::SkipGateGuard::new(Arc::clone(&self.in_flight)))
        } else {
            None
        }
    }

    pub(super) fn note_sub_notch_in_quiet(&mut self, now: Instant) -> bool {
        if self
            .last_event_at
            .is_some_and(|t| now.saturating_duration_since(t) < TRACK_SKIP_QUIET_PERIOD)
        {
            self.last_event_at = Some(now);
            true
        } else {
            false
        }
    }
}

/// 组合滚轮松键后 750ms 一次性点击/右键菜单抑制窗口，同时跟踪当前滚轮余量对应的动作键。
#[derive(Default)]
pub(super) struct ChordSuppressor {
    left_until: Option<Instant>,
    right_until: Option<Instant>,
    wheel_accum_action: Option<(bool, WheelAction)>,
}

impl ChordSuppressor {
    pub(super) fn arm_left(&mut self, now: Instant) {
        self.left_until = Some(now + CHORD_SUPPRESS_WINDOW);
    }

    pub(super) fn arm_right(&mut self, now: Instant) {
        self.right_until = Some(now + CHORD_SUPPRESS_WINDOW);
    }

    pub(super) fn consume_left(&mut self, now: Instant) -> bool {
        self.left_until.take().is_some_and(|until| now <= until)
    }

    pub(super) fn consume_right(&mut self, now: Instant) -> bool {
        self.right_until.take().is_some_and(|until| now <= until)
    }

    pub(super) fn clear_left(&mut self) {
        self.left_until = None;
    }

    pub(super) fn clear_right(&mut self) {
        self.right_until = None;
    }

    pub(super) fn clear(&mut self) {
        self.left_until = None;
        self.right_until = None;
        self.wheel_accum_action = None;
    }

    pub(super) fn clear_wheel_action(&mut self) {
        self.wheel_accum_action = None;
    }

    /// 累计滚轮增量并在主滚轮/组合键动作切换时清零余量，避免触控板高精度余量跨动作串扰。
    pub(super) fn accumulate_wheel(
        &mut self,
        accum: &mut i32,
        chord: bool,
        action: WheelAction,
        delta: i16,
    ) -> i32 {
        let key = (chord, action);
        if self.wheel_accum_action != Some(key) {
            *accum = 0;
            self.wheel_accum_action = Some(key);
        }
        *accum += i32::from(delta);
        let steps = *accum / WHEEL_NOTCH;
        *accum %= WHEEL_NOTCH;
        steps
    }
}

fn is_quick_launch_hit(visible: Option<&controls::Visible>, point: POINT) -> bool {
    let Some(view) = visible else {
        return false;
    };
    matches!(
        view.frame.hit_zone(point),
        controls::HitZone::Button(idx)
            if view
                .frame
                .buttons
                .get(idx)
                .is_some_and(|button| button.icon == controls::Icon::QuickLaunch)
    )
}

fn quick_launch_node(visible: &controls::Visible) -> Option<accesskit::NodeId> {
    visible.note().and_then(|rect| {
        visible.hit(POINT {
            x: rect.x,
            y: rect.y,
        })
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum QuickLaunchUpOutcome {
    None,
    ScheduleSingle(accesskit::NodeId),
    DirectLaunch,
}

fn inline_overlay_active(live: &LiveHost, hover_mode: HoverControlsMode, edit_mode: bool) -> bool {
    !edit_mode
        && preferences::effective_hover_controls_mode(hover_mode) == HoverControlsMode::InlineBlur
        && live.inline_blur_t > 0.5
}

fn wheel_button_icon(
    view: &controls::Visible,
    point: POINT,
    inline_active: bool,
) -> Option<controls::Icon> {
    let dpi = view.frame.dpi.max(96);
    let scale = dpi as f32 / 96.0;
    let point_dip = [point.x as f32 / scale, point.y as f32 / scale];
    let is_playing = view.song.as_ref().is_some_and(|song| song.playing);

    if inline_active && view.frame.in_inline_zone(point) {
        let inline_controls = controls::build_button_action_controls(
            &view.frame.inline_buttons,
            dpi,
            is_playing,
            "",
            "",
            "",
            "",
            "",
            true,
        );
        if let af_widgets::WheelRoute::Control(controls::TaskbarControlId::Inline(idx)) =
            af_widgets::route_wheel(&inline_controls, point_dip)
        {
            return view.frame.inline_buttons.get(idx).map(|button| button.icon);
        }
    }

    let perm_controls = controls::build_button_action_controls(
        &view.frame.buttons,
        dpi,
        is_playing,
        "",
        "",
        "",
        "",
        "",
        false,
    );
    match af_widgets::route_wheel(&perm_controls, point_dip) {
        af_widgets::WheelRoute::Control(controls::TaskbarControlId::Permanent(idx)) => {
            view.frame.buttons.get(idx).map(|button| button.icon)
        }
        af_widgets::WheelRoute::Control(controls::TaskbarControlId::QuickLaunch) => {
            Some(controls::Icon::QuickLaunch)
        }
        _ => None,
    }
}

fn handle_left_down(
    live: &mut LiveHost,
    point: POINT,
    is_double: bool,
    has_selected_ql: bool,
    inline_active: bool,
) {
    live.left_down = true;
    live.chord_consumed_left = false;
    live.chord_suppress.clear_left();
    let in_inline_zone = live
        .visible
        .as_ref()
        .is_some_and(|view| view.frame.in_inline_zone(point));
    if inline_active && in_inline_zone {
        // 内联虚化控制层可见且点击落在歌词/标题区时，未命中按钮的左键按下也必须吸收吞掉，防止穿透误触底层热区。
        live.pressed_inline_button = live
            .visible
            .as_ref()
            .and_then(|view| view.frame.hit_inline_button(point));
        live.pressed = None;
        live.pressed_button = None;
        live.pressed_zone = controls::HitZone::None;
        live.double_note = false;
        return;
    }
    live.pressed_inline_button = None;
    let zone = live
        .visible
        .as_ref()
        .map_or(controls::HitZone::None, |view| view.frame.hit_zone(point));
    if live.pressed.is_none() && live.pressed_zone == controls::HitZone::None {
        live.pressed = live.visible.as_ref().and_then(|view| view.hit(point));
        live.pressed_button = match zone {
            controls::HitZone::Button(idx) => Some(idx),
            _ => None,
        };
        live.pressed_zone = zone;
        if is_double
            && has_selected_ql
            && !live.chord_consumed_left
            && is_quick_launch_hit(live.visible.as_ref(), point)
        {
            live.double_note = true;
            live.pending_note = None;
        } else {
            live.double_note = false;
        }
    }
}

fn resolve_quick_launch_up(
    live: &mut LiveHost,
    point: POINT,
    pressed_node: Option<accesskit::NodeId>,
    pressed_zone: controls::HitZone,
    has_selected_ql: bool,
    now: Instant,
    dblclk_interval: Duration,
) -> QuickLaunchUpOutcome {
    let was_double = std::mem::take(&mut live.double_note);
    if !has_selected_ql || !is_quick_launch_hit(live.visible.as_ref(), point) {
        return QuickLaunchUpOutcome::None;
    }
    let current_zone = live
        .visible
        .as_ref()
        .map_or(controls::HitZone::None, |view| view.frame.hit_zone(point));
    if was_double {
        if pressed_node.is_some() || matches!(pressed_zone, controls::HitZone::Button(_)) {
            live.pending_note = None;
            return QuickLaunchUpOutcome::DirectLaunch;
        }
        return QuickLaunchUpOutcome::None;
    }
    let current_node = live.visible.as_ref().and_then(|view| view.hit(point));
    if let Some(node) = current_node
        && (pressed_node == Some(node) || pressed_zone == current_zone)
    {
        live.pending_note = Some(quick_launch::Pending {
            node,
            deadline: now + dblclk_interval,
        });
        return QuickLaunchUpOutcome::ScheduleSingle(node);
    }
    QuickLaunchUpOutcome::None
}

fn take_expired_quick_launch_node(
    live: &mut LiveHost,
    now: Instant,
    no_song: bool,
) -> Option<accesskit::NodeId> {
    if !live
        .pending_note
        .as_ref()
        .is_some_and(|pending| now >= pending.deadline)
    {
        return None;
    }
    let pending = live.pending_note.take()?;
    if !no_song {
        return None;
    }
    let view = live.visible.as_ref()?;
    if view
        .button(pending.node)
        .is_some_and(|button| button.icon == controls::Icon::QuickLaunch)
    {
        Some(pending.node)
    } else {
        quick_launch_node(view)
    }
}

fn handle_cancel(live: &mut LiveHost, now: Instant) {
    if std::mem::take(&mut live.chord_consumed_left) {
        live.chord_suppress.arm_left(now);
    }
    if std::mem::take(&mut live.chord_consumed_right) {
        live.chord_suppress.arm_right(now);
    }
    live.left_down = false;
    live.right_down = false;
    live.pressed = None;
    live.pressed_button = None;
    live.pressed_inline_button = None;
    live.pressed_zone = controls::HitZone::None;
    live.pending_note = None;
    live.double_note = false;
    live.wheel_accum = 0;
    live.chord_suppress.clear_wheel_action();
}

fn handle_right_down(live: &mut LiveHost, zone: controls::HitZone) -> bool {
    live.chord_consumed_right = false;
    live.chord_suppress.clear_right();
    live.hovered_zone = zone;
    live.hovered_bar = zone != controls::HitZone::None;
    live.hovered_button = match zone {
        controls::HitZone::Button(idx) => Some(idx),
        _ => None,
    };
    live.right_down = zone != controls::HitZone::None;
    live.right_down
}

/// 处理右键抬起，返回 `(was_right_down, should_open_context_menu)`。
fn handle_right_up(live: &mut LiveHost, zone: controls::HitZone, now: Instant) -> (bool, bool) {
    let was_right_down = std::mem::replace(&mut live.right_down, false);
    let chord_consumed = std::mem::take(&mut live.chord_consumed_right);
    let suppressed = if chord_consumed {
        live.chord_suppress.arm_right(now);
        true
    } else {
        live.chord_suppress.consume_right(now)
    };
    let open_menu = was_right_down && !suppressed && zone != controls::HitZone::None;
    if open_menu {
        live.pending_note = None;
    }
    (was_right_down, open_menu)
}

fn body_edge_zone(
    body: crate::presentation::Rect,
    pos: i32,
    cross_pos: i32,
    vertical: bool,
    dpi: u32,
) -> Option<render::EditEdge> {
    let (body_start, body_end, cross_start, cross_end) = if vertical {
        (body.y, body.y + body.h, body.x, body.x + body.w)
    } else {
        (body.x, body.x + body.w, body.y, body.y + body.h)
    };
    let main_len = body_end - body_start;
    if main_len <= 0 || cross_pos < cross_start || cross_pos >= cross_end {
        return None;
    }
    if pos < body_start || pos >= body_end {
        return None;
    }
    let edge_px = ((8.0 * f64::from(dpi.max(96)) / 96.0).round() as i32)
        .max(4)
        .min((main_len / 4).max(1));
    if pos < body_start + edge_px {
        Some(render::EditEdge::Left)
    } else if pos >= body_end - edge_px {
        Some(render::EditEdge::Right)
    } else {
        None
    }
}

fn build_resize_change(
    id: &str,
    original: Span,
    drag_island: Option<&af_taskbar::Island>,
    resize_edge: Option<render::EditEdge>,
    delta_px: i32,
    scale: f64,
    probe: &af_taskbar::Probe,
) -> (Change, f64) {
    let min_px = drag_island
        .map_or(1, |i| (i.min_dip / scale).round() as i32)
        .max(1);
    let anchor = drag_island.map_or(Anchor::Start, |i| i.anchor);
    let edge_align = drag_island.map_or(EdgeAlign::Start, |i| i.edge_align);
    match resize_edge.unwrap_or(render::EditEdge::Right) {
        render::EditEdge::Right => {
            let actual_len_px = (original.len() + delta_px).max(min_px);
            let actual_len_dip = f64::from(actual_len_px) * scale;
            let change = match edge_align {
                EdgeAlign::End => Change::MoveAndResize {
                    id: id.to_owned(),
                    anchor,
                    offset_dip: f64::from(original.start + actual_len_px - probe.anchor(anchor))
                        * scale,
                    length_dip: actual_len_dip,
                },
                EdgeAlign::Center => {
                    let new_edge_px = (original.start + original.start + actual_len_px) / 2;
                    Change::MoveAndResize {
                        id: id.to_owned(),
                        anchor,
                        offset_dip: f64::from(new_edge_px - probe.anchor(anchor)) * scale,
                        length_dip: actual_len_dip,
                    }
                }
                EdgeAlign::Start => Change::Resize {
                    id: id.to_owned(),
                    length_dip: actual_len_dip,
                },
            };
            (change, actual_len_dip)
        }
        render::EditEdge::Left => {
            let actual_len_px = (original.len() - delta_px).max(min_px);
            let actual_new_start = original.end - actual_len_px;
            let actual_len_dip = f64::from(actual_len_px) * scale;
            let change = match edge_align {
                EdgeAlign::End => Change::Resize {
                    id: id.to_owned(),
                    length_dip: actual_len_dip,
                },
                EdgeAlign::Center => {
                    let new_edge_px = (actual_new_start + original.end) / 2;
                    Change::MoveAndResize {
                        id: id.to_owned(),
                        anchor,
                        offset_dip: f64::from(new_edge_px - probe.anchor(anchor)) * scale,
                        length_dip: actual_len_dip,
                    }
                }
                EdgeAlign::Start => Change::MoveAndResize {
                    id: id.to_owned(),
                    anchor,
                    offset_dip: f64::from(actual_new_start - probe.anchor(anchor)) * scale,
                    length_dip: actual_len_dip,
                },
            };
            (change, actual_len_dip)
        }
    }
}

impl Host {
    pub(super) fn build_layout(&self, prefs: &preferences::Preferences) -> Option<ComponentLayout> {
        convert_islands_to_layout_with_side(
            &self.islands,
            prefs,
            &self.display,
            self.probe.as_ref(),
            self.center_adjacent_side,
        )
    }

    pub(super) fn persist_taskbar_layout(
        &self,
        client: &media::Client,
        prefs: &preferences::Preferences,
    ) -> Option<ComponentLayout> {
        let layout = self.build_layout(prefs)?;
        client.save_taskbar_layout(self.display.clone(), layout.clone());
        Some(layout)
    }

    pub(super) fn media_input(
        &mut self,
        client: &media::Client,
        mut tray: Option<&mut tray::Tray>,
        prefs: &preferences::Preferences,
        selection: &mut quick_launch::Selection,
        ql_icons: &mut quick_launch::IconCache,
    ) {
        let Some(live) = &mut self.live else {
            return;
        };
        {
            let mut inbox = self.inbox.borrow_mut();
            if inbox.cursor != HCURSOR::default() {
                inbox.cursor = HCURSOR::default();
            }
        }
        let live_lifetime = live.live_lifetime();
        let hwnd = self.hwnd;
        let screen = self.screen;
        let host_id = self.identity.hwnd;
        let host_gen = self.identity.generation;
        let settings = &prefs.quick_launch;
        let bindings = &prefs.interaction.bindings;
        let hover_mode = prefs.media_bar.hover_controls_mode;
        let edit_mode = self.edit_mode;
        let origin = |control, note| menu::Origin {
            hwnd: host_id,
            generation: host_gen,
            control,
            note,
        };
        let to_screen = |point: POINT| {
            let mut screen_pt = point;
            // SAFETY: 只将自有窗口客户区坐标转换为屏幕坐标，不修改窗口状态。
            if unsafe { ClientToScreen(hwnd, &mut screen_pt).as_bool() } {
                screen_pt
            } else {
                POINT {
                    x: screen.left + point.x,
                    y: screen.top + point.y,
                }
            }
        };
        let activate = |view: &controls::Visible,
                        node,
                        tray: Option<&mut tray::Tray>,
                        selected: Option<&str>,
                        direct: bool| {
            if let Some(intent) = view.activate(node) {
                client.activate(intent);
            } else if let Some(tray) = tray
                && let Some(button) = view.button(node)
                && let Some(controls::Control::Menu(panel)) = button.action
            {
                let note = (panel == menu::Panel::QuickLaunch).then(|| quick_launch::Note {
                    selected: selected.map(str::to_owned),
                    visible: live_lifetime.clone(),
                });
                if direct && let Some(note) = &note {
                    if let Some(path) = &note.selected {
                        let _ = client.menu_job(menu::Job::Execute(menu::Choice::Launch(
                            quick_launch::Launch {
                                path: path.clone(),
                                note: Some(note.visible.clone()),
                            },
                        )));
                    }
                    return;
                }
                let point = POINT {
                    x: screen.left + button.rect.x,
                    y: screen.top + button.rect.y,
                };
                tray.request(client, panel, point, Some(origin(Some(node), note)));
            }
        };
        let dispatch_click = |action: ClickAction,
                              point: POINT,
                              view: &controls::Visible,
                              tray: Option<&mut tray::Tray>,
                              selected: Option<&str>| {
            let song = client.song();
            let screen_pt = to_screen(point);
            match action {
                ClickAction::Disabled => {}
                ClickAction::TogglePlayback => {
                    if let Some(track) = song.as_ref()
                        && let Some(media_action) = track.play_button()
                    {
                        client.activate(media::Activation {
                            visible: view.lifetime(),
                            song: Arc::clone(track),
                            action: media_action,
                            _guard: None,
                        });
                    }
                }
                ClickAction::ActivateSource => {
                    if let Some(track) = song.as_ref() {
                        client.activate_source(track);
                    }
                }
                ClickAction::OpenFullPanel => {}
                ClickAction::ContextMenu => {
                    if let Some(tray) = tray {
                        tray.request(
                            client,
                            menu::Panel::Context,
                            screen_pt,
                            Some(origin(None, None)),
                        );
                    }
                }
                ClickAction::OpenSettings => {
                    let _ = client.menu_job(menu::Job::Execute(menu::Choice::Settings));
                }
                ClickAction::AudioControl => {
                    if let Some(tray) = tray {
                        tray.request(
                            client,
                            menu::Panel::Audio(None),
                            screen_pt,
                            Some(origin(None, None)),
                        );
                    }
                }
                ClickAction::ApplicationVolume => {
                    if let Some(tray) = tray {
                        tray.request(
                            client,
                            menu::Panel::Applications,
                            screen_pt,
                            Some(origin(None, None)),
                        );
                    }
                }
                ClickAction::InputDevice => {
                    if let Some(tray) = tray {
                        tray.request(
                            client,
                            menu::Panel::Audio(Some(Direction::Input)),
                            screen_pt,
                            Some(origin(None, None)),
                        );
                    }
                }
                ClickAction::OutputDevice => {
                    if let Some(tray) = tray {
                        tray.request(
                            client,
                            menu::Panel::Audio(Some(Direction::Output)),
                            screen_pt,
                            Some(origin(None, None)),
                        );
                    }
                }
                ClickAction::QuickLaunch => {
                    if let Some(tray) = tray {
                        let note = song.is_none().then(|| quick_launch::Note {
                            selected: selected.map(str::to_owned),
                            visible: live_lifetime.clone(),
                        });
                        tray.request(
                            client,
                            menu::Panel::QuickLaunch,
                            screen_pt,
                            Some(origin(None, note)),
                        );
                    }
                }
            }
        };
        let hit_island = |live: &LiveHost, point: POINT| -> Option<(String, controls::HitZone)> {
            if let Some(view) = live.visible.as_ref() {
                let zone = view.frame.hit_zone(point);
                if zone != controls::HitZone::None {
                    return Some(("main".to_owned(), zone));
                }
            }
            for (id, view) in &live.detached_visibles {
                let zone = view.frame.hit_zone(point);
                if zone != controls::HitZone::None {
                    return Some((id.clone(), zone));
                }
            }
            None
        };
        fn visible_by_id<'a>(
            live: &'a LiveHost,
            island_id: Option<&str>,
        ) -> Option<&'a controls::Visible> {
            match island_id {
                Some("main") | None => live.visible.as_ref(),
                Some(id) => live
                    .detached_visibles
                    .iter()
                    .find(|(vid, _)| vid == id)
                    .map(|(_, v)| v),
            }
        }
        let hit =
            |visible: Option<&controls::Visible>, point| visible.and_then(|view| view.hit(point));
        let hit_zone = |visible: Option<&controls::Visible>, point| {
            visible.map_or(controls::HitZone::None, |view| view.frame.hit_zone(point))
        };
        let mut external_hidden = false;
        loop {
            let event = self.inbox.borrow_mut().events.pop_front();
            let Some(event) = event else {
                break;
            };
            match event {
                Event::Move(point) => {
                    let (island_id, zone) = hit_island(live, point)
                        .map_or((None, controls::HitZone::None), |(id, z)| (Some(id), z));
                    let on_main = island_id.as_deref().unwrap_or("main") == "main";
                    let in_inline_zone = on_main
                        && live
                            .visible
                            .as_ref()
                            .is_some_and(|view| view.frame.in_inline_zone(point));
                    live.hovered_island_id = island_id;
                    live.hovered_zone = zone;
                    live.hovered_bar = on_main && zone != controls::HitZone::None;
                    live.hovered_inline_zone = in_inline_zone;
                    live.hovered_button = match zone {
                        controls::HitZone::Button(idx) => Some(idx),
                        _ => None,
                    };
                    live.hovered_inline_button =
                        if inline_overlay_active(live, hover_mode, edit_mode) && in_inline_zone {
                            live.visible
                                .as_ref()
                                .and_then(|view| view.frame.hit_inline_button(point))
                        } else {
                            None
                        };
                }
                Event::Leave => {
                    live.hovered_island_id = None;
                    live.hovered_zone = controls::HitZone::None;
                    live.hovered_bar = false;
                    live.hovered_inline_zone = false;
                    live.hovered_button = None;
                    live.hovered_inline_button = None;
                }
                Event::Down(point, _) | Event::DoubleDown(point) => {
                    let (island_id, zone) = hit_island(live, point)
                        .map_or((None, controls::HitZone::None), |(id, z)| (Some(id), z));
                    live.hovered_island_id = island_id.clone();
                    let on_main = island_id.as_deref().unwrap_or("main") == "main";
                    if !on_main {
                        live.left_down = true;
                        live.chord_consumed_left = false;
                        live.chord_suppress.clear_left();
                        live.pressed_inline_button = None;
                        live.pressed =
                            visible_by_id(live, island_id.as_deref()).and_then(|v| v.hit(point));
                        live.pressed_button = match zone {
                            controls::HitZone::Button(idx) => Some(idx),
                            _ => None,
                        };
                        live.pressed_zone = zone;
                        live.double_note = false;
                    } else {
                        let selected = selection.current(settings);
                        let inline_active = inline_overlay_active(live, hover_mode, edit_mode);
                        handle_left_down(
                            live,
                            point,
                            matches!(event, Event::DoubleDown(_)),
                            selected.is_some(),
                            inline_active,
                        );
                    }
                    // SAFETY: 捕获只用于当前自有窗口的按下、组合滚轮和释放。
                    unsafe {
                        SetCapture(hwnd);
                    }
                }
                Event::Up(point) => {
                    let now = Instant::now();
                    let was_left_down = std::mem::replace(&mut live.left_down, false);
                    let chord_consumed = std::mem::take(&mut live.chord_consumed_left);
                    let suppressed = if chord_consumed {
                        live.chord_suppress.arm_left(now);
                        true
                    } else {
                        live.chord_suppress.consume_left(now)
                    };
                    let pressed_inline = live.pressed_inline_button.take();
                    let pressed_node = live.pressed.take();
                    live.pressed_button = None;
                    let pressed_zone =
                        std::mem::replace(&mut live.pressed_zone, controls::HitZone::None);
                    if was_left_down && !live.right_down {
                        super::win32::release_capture_self(hwnd, &self.inbox);
                    }
                    if suppressed {
                        live.pending_note = None;
                        live.double_note = false;
                        continue;
                    }
                    if let Some(pressed_idx) = pressed_inline {
                        if inline_overlay_active(live, hover_mode, edit_mode)
                            && let Some(view) = live.visible.as_ref()
                            && view.frame.hit_inline_button(point) == Some(pressed_idx)
                        {
                            if let Some(intent) = view.activate_inline(pressed_idx) {
                                client.activate(intent);
                            } else if let Some(tray) = tray.as_deref_mut()
                                && let Some(button) = view.frame.inline_buttons.get(pressed_idx)
                                && let Some(controls::Control::Menu(panel)) = button.action
                            {
                                let pt = POINT {
                                    x: screen.left + button.rect.x,
                                    y: screen.top + button.rect.y,
                                };
                                tray.request(client, panel, pt, Some(origin(None, None)));
                            }
                        }
                        continue;
                    }
                    let in_inline_zone = live
                        .visible
                        .as_ref()
                        .is_some_and(|view| view.frame.in_inline_zone(point));
                    if inline_overlay_active(live, hover_mode, edit_mode) && in_inline_zone {
                        live.pending_note = None;
                        live.double_note = false;
                        continue;
                    }
                    let selected = selection.current(settings);
                    // SAFETY: 读取 Windows 配置的双击间隔，无指针参数。
                    let dblclk_interval =
                        Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }));
                    match resolve_quick_launch_up(
                        live,
                        point,
                        pressed_node,
                        pressed_zone,
                        selected.is_some(),
                        now,
                        dblclk_interval,
                    ) {
                        QuickLaunchUpOutcome::DirectLaunch => {
                            if let Some(path) = selected {
                                let _ = client.menu_job(menu::Job::Execute(menu::Choice::Launch(
                                    quick_launch::Launch {
                                        path: path.to_owned(),
                                        note: Some(live_lifetime.clone()),
                                    },
                                )));
                            }
                            continue;
                        }
                        QuickLaunchUpOutcome::ScheduleSingle(_) => {
                            continue;
                        }
                        QuickLaunchUpOutcome::None => {}
                    }
                    let (hit_id, current_zone) = hit_island(live, point)
                        .map_or((None, controls::HitZone::None), |(id, z)| (Some(id), z));
                    let active_view = visible_by_id(live, hit_id.as_deref());
                    if let Some(node) = pressed_node {
                        if hit(active_view, point) == Some(node)
                            && let Some(view) = active_view
                        {
                            activate(view, node, tray.as_deref_mut(), selected, false);
                        }
                    } else if pressed_zone != controls::HitZone::None
                        && current_zone == pressed_zone
                        && let Some(view) = active_view
                    {
                        match pressed_zone {
                            controls::HitZone::Cover => dispatch_click(
                                bindings.artwork_click,
                                point,
                                view,
                                tray.as_deref_mut(),
                                selected,
                            ),
                            controls::HitZone::Text | controls::HitZone::Lyrics => dispatch_click(
                                bindings.text_click,
                                point,
                                view,
                                tray.as_deref_mut(),
                                selected,
                            ),
                            controls::HitZone::Metrics
                                if std::process::Command::new("taskmgr.exe").spawn().is_err() =>
                            {
                                af_diagnostics::warning("AF-HOST-012", "taskmgr_launch_failed");
                            }
                            controls::HitZone::Timer => {
                                let snap = client.timer_snapshot();
                                let action = match snap.state {
                                    af_contract::timer::State::Running => {
                                        af_contract::timer::Action::Pause
                                    }
                                    af_contract::timer::State::Paused => {
                                        af_contract::timer::Action::Resume
                                    }
                                    af_contract::timer::State::Completed
                                        if matches!(
                                            snap.mode,
                                            af_contract::timer::Mode::Pomodoro(_)
                                        ) =>
                                    {
                                        af_contract::timer::Action::Resume
                                    }
                                    af_contract::timer::State::Idle
                                    | af_contract::timer::State::Completed => {
                                        af_contract::timer::Action::Start { mode: snap.mode }
                                    }
                                };
                                client.send_timer_action(action);
                            }
                            _ => {}
                        }
                    }
                }
                Event::RightDown(point) => {
                    let (island_id, zone) = hit_island(live, point)
                        .map_or((None, controls::HitZone::None), |(id, z)| (Some(id), z));
                    live.hovered_island_id = island_id;
                    if handle_right_down(live, zone) {
                        // SAFETY: 右键按住捕获用于完整配对右键组合滚轮与释放事件。
                        unsafe {
                            SetCapture(hwnd);
                        }
                    }
                }
                Event::RightUp(point) => {
                    let (island_id, zone) = hit_island(live, point)
                        .map_or((None, controls::HitZone::None), |(id, z)| (Some(id), z));
                    let (was_right_down, open_menu) = handle_right_up(live, zone, Instant::now());
                    if was_right_down && !live.left_down {
                        super::win32::release_capture_self(hwnd, &self.inbox);
                    }
                    if open_menu
                        && let Some(tray) = tray.as_deref_mut()
                        && (live.visible.is_some() || !live.detached_visibles.is_empty())
                    {
                        let (panel, edit_target) =
                            resolve_taskbar_context_target(island_id.as_deref(), zone);
                        tray.request_anchored_for_target(
                            client,
                            panel,
                            to_screen(point),
                            None,
                            Some(origin(None, None)),
                            edit_target,
                            edit_mode,
                        );
                    }
                }
                Event::Cancel => {
                    handle_cancel(live, Instant::now());
                }
                Event::Wheel {
                    point,
                    delta,
                    shift,
                    left,
                    right,
                } => {
                    let timer_hit = live
                        .visible
                        .as_ref()
                        .and_then(|v| v.frame.timer.map(|r| (v.frame.dpi, r)))
                        .or_else(|| {
                            live.detached_visibles
                                .iter()
                                .find_map(|(_, v)| v.frame.timer.map(|r| (v.frame.dpi, r)))
                        });
                    if let Some((timer_dpi, timer_rect)) = timer_hit {
                        let snap = client.timer_snapshot();
                        let now_unix_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .ok()
                            .and_then(|d| i64::try_from(d.as_millis()).ok())
                            .unwrap_or(0);
                        let display = af_widgets::resolve_timer_display(&snap, now_unix_ms);
                        let scale = timer_dpi.max(96) as f32 / 96.0;
                        let timer_ctrl = af_widgets::build_taskbar_timer_control(
                            (),
                            af_render::Rect::new(
                                timer_rect.x as f32 / scale,
                                timer_rect.y as f32 / scale,
                                timer_rect.w as f32 / scale,
                                timer_rect.h as f32 / scale,
                            ),
                            &display,
                            af_skin::ControlState::Hover,
                        );
                        let point_dip = [point.x as f32 / scale, point.y as f32 / scale];
                        if let af_widgets::WheelRoute::Control(()) =
                            af_widgets::route_wheel(&[timer_ctrl], point_dip)
                        {
                            let steps = live.chord_suppress.accumulate_wheel(
                                &mut live.wheel_accum,
                                false,
                                WheelAction::CurrentApplicationVolume,
                                delta,
                            );
                            if steps != 0 {
                                client.send_timer_action(
                                    af_contract::timer::Action::AdjustDuration {
                                        delta_ms: i64::from(steps) * 60_000,
                                    },
                                );
                            }
                            continue;
                        }
                    }
                    let song = client.song();
                    let inline_active = inline_overlay_active(live, hover_mode, edit_mode);
                    let button_wheel = live
                        .visible
                        .as_ref()
                        .and_then(|view| wheel_button_icon(view, point, inline_active));
                    match button_wheel {
                        Some(controls::Icon::OutputDevice) => {
                            let steps = live.chord_suppress.accumulate_wheel(
                                &mut live.wheel_accum,
                                false,
                                WheelAction::OutputDevice,
                                delta,
                            );
                            if steps != 0 {
                                client.preview_audio_device(Direction::Output, -steps);
                            }
                            continue;
                        }
                        Some(controls::Icon::InputDevice) => {
                            let steps = live.chord_suppress.accumulate_wheel(
                                &mut live.wheel_accum,
                                false,
                                WheelAction::InputDevice,
                                delta,
                            );
                            if steps != 0 {
                                client.preview_audio_device(Direction::Input, -steps);
                            }
                            continue;
                        }
                        Some(controls::Icon::ApplicationVolume) => {
                            let steps = live.chord_suppress.accumulate_wheel(
                                &mut live.wheel_accum,
                                false,
                                WheelAction::CurrentApplicationVolume,
                                delta,
                            );
                            if steps != 0 {
                                let delta_pct = (steps.saturating_mul(VOLUME_STEP_PERCENT))
                                    .clamp(-100, 100)
                                    as i16;
                                client.adjust_app_volume(delta_pct);
                            }
                            continue;
                        }
                        Some(controls::Icon::QuickLaunch) if song.is_none() => {
                            live.wheel_accum = 0;
                            live.chord_suppress.clear_wheel_action();
                            let _ = preferences::effective_quick_launch_mode(settings.mode);
                            let prev_selected = selection.current(settings).map(str::to_owned);
                            if selection.scroll(settings, delta) {
                                let next_selected = selection.current(settings).map(str::to_owned);
                                let dir = if delta >= 0 { -1.0 } else { 1.0 };
                                live.ql_visual.trigger_roll(
                                    prev_selected,
                                    next_selected.clone(),
                                    dir,
                                );
                                if let Some(path) = next_selected.as_deref() {
                                    let _ = ql_icons.lookup(path);
                                }
                                live.ql_selected_path = next_selected;
                                live.pending_note = None;
                                live.double_note = false;
                            }
                            continue;
                        }
                        _ => {}
                    }
                    if song.is_none() {
                        live.wheel_accum = 0;
                        live.chord_suppress.clear_wheel_action();
                        continue;
                    }
                    let zone = hit_zone(live.visible.as_ref(), point);
                    if !matches!(
                        zone,
                        controls::HitZone::Cover
                            | controls::HitZone::Text
                            | controls::HitZone::Lyrics
                    ) {
                        continue;
                    }
                    let left_active = left || live.left_down;
                    let right_active = right || live.right_down;
                    let chord = match bindings.modifier {
                        Modifier::Shift => shift,
                        Modifier::LeftMouseButton => left_active,
                        Modifier::RightMouseButton => right_active,
                    };
                    let action = if chord {
                        bindings.media.chord
                    } else {
                        bindings.media.primary
                    };
                    if action == WheelAction::Disabled {
                        live.wheel_accum = 0;
                        live.chord_suppress.clear_wheel_action();
                        continue;
                    }
                    if chord {
                        match bindings.modifier {
                            Modifier::LeftMouseButton if left_active => {
                                live.chord_consumed_left = true;
                            }
                            Modifier::RightMouseButton if right_active => {
                                live.chord_consumed_right = true;
                            }
                            _ => {}
                        }
                    }
                    let now = Instant::now();
                    let steps = live.chord_suppress.accumulate_wheel(
                        &mut live.wheel_accum,
                        chord,
                        action,
                        delta,
                    );
                    if steps == 0 {
                        if action == WheelAction::PreviousNext
                            && live.track_skip_gate.note_sub_notch_in_quiet(now)
                        {
                            live.wheel_accum = 0;
                        }
                        continue;
                    }
                    match action {
                        WheelAction::PreviousNext => {
                            if let (Some(view), Some(track)) =
                                (live.visible.as_ref(), song.as_ref())
                            {
                                let media_action = if steps > 0 {
                                    MediaAction::Previous
                                } else {
                                    MediaAction::Next
                                };
                                if let Some(guard) = live.track_skip_gate.try_acquire(now)
                                    && track.supports(media_action)
                                {
                                    client.activate(media::Activation {
                                        visible: view.lifetime(),
                                        song: Arc::clone(track),
                                        action: media_action,
                                        _guard: Some(guard),
                                    });
                                }
                            }
                        }
                        WheelAction::CurrentApplicationVolume => {
                            let delta_pct =
                                (steps.saturating_mul(VOLUME_STEP_PERCENT)).clamp(-100, 100) as i16;
                            client.adjust_app_volume(delta_pct);
                        }
                        WheelAction::OutputDevice => {
                            client.preview_audio_device(Direction::Output, -steps);
                        }
                        WheelAction::InputDevice => {
                            client.preview_audio_device(Direction::Input, -steps);
                        }
                        WheelAction::SwitchMediaSource => {
                            client.cycle_media_source(-steps);
                        }
                        WheelAction::Disabled => {}
                    }
                }
                Event::Context(point) => {
                    let from_keyboard = point.x == -1 && point.y == -1;
                    if !from_keyboard && live.chord_suppress.consume_right(Instant::now()) {
                        continue;
                    }
                    if let Some(tray) = tray.as_deref_mut()
                        && let Some(fallback_view) = live
                            .visible
                            .as_ref()
                            .or_else(|| live.detached_visibles.first().map(|(_, v)| v))
                    {
                        let point = if from_keyboard {
                            POINT {
                                x: screen.left + fallback_view.frame.body.x,
                                y: screen.top + fallback_view.frame.body.y,
                            }
                        } else {
                            point
                        };
                        let local_pt = POINT {
                            x: point.x - screen.left,
                            y: point.y - screen.top,
                        };
                        let (hit_id, hit_z) = if from_keyboard {
                            (None, controls::HitZone::None)
                        } else {
                            hit_island(live, local_pt)
                                .map_or((None, controls::HitZone::None), |(id, z)| (Some(id), z))
                        };
                        let (panel, edit_target) = if from_keyboard && live.visible.is_none() {
                            let first_id =
                                live.detached_visibles.first().map(|(id, _)| id.as_str());
                            resolve_taskbar_context_target(first_id, controls::HitZone::None)
                        } else {
                            resolve_taskbar_context_target(hit_id.as_deref(), hit_z)
                        };
                        live.pending_note = None;
                        tray.request_anchored_for_target(
                            client,
                            panel,
                            point,
                            None,
                            Some(origin(None, None)),
                            edit_target,
                            edit_mode,
                        );
                    }
                }
                Event::Paint => self.dirty = true,
                Event::ExternalHidden => {
                    external_hidden = true;
                }
            }
        }
        let selected = selection.current(settings);
        if let Some(node) =
            take_expired_quick_launch_node(live, Instant::now(), client.song().is_none())
            && let Some(view) = &live.visible
        {
            activate(view, node, tray.as_deref_mut(), selected, false);
        }
        if let Some(adapter) = &self.inbox.borrow().accessible {
            while let Ok(node) = adapter.actions.try_recv() {
                if let Some(view) = live.visible.as_ref() {
                    activate(view, node, tray.as_deref_mut(), selected, false);
                }
            }
        }
        if external_hidden && self.enabled && !self.moving {
            self.ensure_above_explorer_siblings();
            self.dirty = true;
        }
    }

    fn is_island_editable_in_scope(&self, island_id: &str) -> bool {
        match self.edit_scope {
            TaskbarEditScope::MediaBar => true,
            TaskbarEditScope::Timer => {
                island_id == "timer"
                    || island_id == "detached-timer"
                    || self.islands.iter().any(|i| {
                        i.id == island_id
                            && (i.id == "timer"
                                || i.id == "detached-timer"
                                || i.members.iter().any(|m| m == "timer"))
                    })
            }
            TaskbarEditScope::Metrics => {
                island_id == "metrics"
                    || island_id == "detached-metrics"
                    || self.islands.iter().any(|i| {
                        i.id == island_id
                            && (i.id == "metrics"
                                || i.id == "detached-metrics"
                                || i.members.iter().any(|m| m == "metrics"))
                    })
            }
        }
    }

    /// 任务栏岛双物种尺寸宪法：物种 B（独立性能监控/计时器岛）禁止无极拉宽，仅物种 A 可拉宽。
    fn is_island_resizable(&self, id: &str) -> bool {
        self.islands
            .iter()
            .find(|island| island.id == id)
            .is_none_or(|island| !af_components::is_fixed_structure_members(&island.members))
    }

    fn update_hover(&mut self, point: POINT) {
        let next = if self.edit_mode && self.enabled {
            self.drag.as_ref().map(|d| d.id.clone()).or_else(|| {
                self.views
                    .iter()
                    .find(|v| {
                        self.is_island_editable_in_scope(&v.id) && v.contains(point.x, point.y)
                    })
                    .map(|v| v.id.clone())
            })
        } else {
            None
        };
        if self.hovered != next {
            self.hovered = next;
            self.hover_since = Instant::now();
            self.dirty = true;
        }
        let view = self
            .views
            .iter()
            .find(|v| v.id == self.hovered.as_deref().unwrap_or(""));
        let pos = axis(point, self.identity.vertical);
        let cross_pos = if self.identity.vertical {
            point.x
        } else {
            point.y
        };
        let next_edge = if self.edit_mode && self.enabled {
            if let Some(drag) = self.drag.as_ref() {
                drag.resize_edge
            } else if let Some(v) = view
                && self.is_island_resizable(&v.id)
            {
                body_edge_zone(
                    v.body,
                    pos,
                    cross_pos,
                    self.identity.vertical,
                    self.identity.dpi,
                )
                .or_else(|| {
                    v.resize_handle
                        .is_some_and(|r| r.contains(point.x, point.y))
                        .then_some(render::EditEdge::Right)
                })
            } else {
                None
            }
        } else {
            None
        };
        if self.hover_edit_edge != next_edge {
            self.hover_edit_edge = next_edge;
            self.dirty = true;
        }
        let resize_cursor = if self.identity.vertical {
            IDC_SIZENS
        } else {
            IDC_SIZEWE
        };
        let cursor = if next_edge.is_some() || self.drag.as_ref().is_some_and(|d| d.resize) {
            resize_cursor
        } else if self.drag.is_some()
            || view.is_some_and(|v| {
                v.body.contains(point.x, point.y)
                    || v.move_handle.is_some_and(|r| r.contains(point.x, point.y))
            })
        {
            IDC_SIZEALL
        } else {
            IDC_ARROW
        };
        // SAFETY: 系统共享光标不归 AF 释放；所有访问保持在窗口线程。
        unsafe {
            let handle = LoadCursorW(None, cursor).unwrap_or_default();
            self.inbox.borrow_mut().cursor = handle;
            if !handle.is_invalid()
                && (self.drag.is_some() || self.views.iter().any(|v| v.contains(point.x, point.y)))
            {
                SetCursor(Some(handle));
            }
        }
    }

    pub(super) fn poll_hover(&mut self) {
        // SAFETY: 只读取全局鼠标并转为自有客户区坐标，不注入输入或抢占捕获。
        unsafe {
            let mut point = POINT::default();
            if GetCursorPos(&mut point).is_ok()
                && (WindowFromPoint(point) == self.hwnd || GetCapture() == self.hwnd)
            {
                if ScreenToClient(self.hwnd, &mut point).as_bool() {
                    self.update_hover(point);
                }
            } else {
                self.update_hover(POINT { x: -1, y: -1 });
            }
        }
    }

    pub(super) fn input(&mut self, edit_mode: bool) -> bool {
        self.input_with_menu(edit_mode).0
    }

    pub(super) fn input_with_menu(&mut self, edit_mode: bool) -> (bool, Option<POINT>) {
        let mut committed = false;
        let mut context_menu = None;
        loop {
            let event = self.inbox.borrow_mut().events.pop_front();
            let Some(event) = event else { break };
            match event {
                Event::Paint => self.dirty = true,
                Event::ExternalHidden => {
                    if self.enabled && !self.moving {
                        self.ensure_above_explorer_siblings();
                        self.dirty = true;
                    }
                }
                Event::Leave => {
                    if self.drag.is_none() {
                        let hovered_changed = self.hovered.take().is_some();
                        let edge_changed = self.hover_edit_edge.take().is_some();
                        if hovered_changed || edge_changed {
                            self.hover_since = Instant::now();
                            self.dirty = true;
                        }
                    }
                }
                Event::Cancel => {
                    self.drag = None;
                    self.preview = None;
                    self.insertion_px = None;
                    self.hover_edit_edge = None;
                    self.dirty = true;
                }
                Event::RightUp(point) | Event::Context(point)
                    if edit_mode && self.enabled && !self.moving && self.drag.is_none() =>
                {
                    let mut screen_pt = point;
                    // SAFETY: 将自有窗口客户区坐标转为屏幕坐标以定位编辑态右键菜单。
                    if unsafe { ClientToScreen(self.hwnd, &mut screen_pt).as_bool() } {
                        context_menu = Some(screen_pt);
                    } else {
                        context_menu = Some(POINT {
                            x: self.screen.left + point.x,
                            y: self.screen.top + point.y,
                        });
                    }
                }
                Event::Down(point, split) if edit_mode && self.enabled && !self.moving => {
                    if self.drag.is_some() {
                        continue;
                    }
                    let Some(layout) = &self.layout else { continue };
                    let Some(view) = self.views.iter().find(|v| {
                        self.is_island_editable_in_scope(&v.id) && v.contains(point.x, point.y)
                    }) else {
                        continue;
                    };
                    let Some(hit) = layout.islands.iter().find(|i| i.id == view.id) else {
                        continue;
                    };
                    let Some(island) = self.islands.iter().find(|i| i.id == hit.id) else {
                        continue;
                    };
                    let member = if split && island.main && island.members.len() > 1 {
                        let hit = hit_real_main_member(self.live.as_ref(), point, &island.members)
                            .or_else(|| {
                                view.components
                                    .iter()
                                    .find(|c| c.rect.contains(point.x, point.y))
                                    .map(|c| c.member.clone())
                            });
                        match self.edit_scope {
                            TaskbarEditScope::MediaBar => hit,
                            TaskbarEditScope::Timer => hit.filter(|m| m == "timer"),
                            TaskbarEditScope::Metrics => hit.filter(|m| m == "metrics"),
                        }
                    } else {
                        None
                    };
                    let pos = axis(point, self.identity.vertical);
                    let cross_pos = if self.identity.vertical {
                        point.x
                    } else {
                        point.y
                    };
                    let resize_edge = if member.is_some() || !self.is_island_resizable(&view.id) {
                        None
                    } else {
                        body_edge_zone(
                            view.body,
                            pos,
                            cross_pos,
                            self.identity.vertical,
                            self.identity.dpi,
                        )
                        .or_else(|| {
                            view.resize_handle
                                .is_some_and(|r| r.contains(point.x, point.y))
                                .then_some(render::EditEdge::Right)
                        })
                    };
                    let resize = resize_edge.is_some();
                    let in_body = view.body.contains(point.x, point.y);
                    let move_handle = view
                        .move_handle
                        .is_some_and(|r| r.contains(point.x, point.y));
                    if !resize && !in_body && !move_handle && member.is_none() {
                        continue;
                    }
                    self.hover_edit_edge = resize_edge;
                    self.drag = Some(Drag {
                        edit: Edit::new(self.identity.clone(), &self.islands),
                        id: hit.id.clone(),
                        origin: point,
                        original: hit.span,
                        resize,
                        resize_edge,
                        split: member,
                        reorder_index: None,
                        started: false,
                        valid: false,
                        hud_text: None,
                    });
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                }
                Event::Move(point) | Event::Up(point) => {
                    let release = matches!(event, Event::Up(_));
                    let Some(mut drag) = self.drag.take() else {
                        self.update_hover(point);
                        continue;
                    };
                    let position = axis(point, self.identity.vertical);
                    let origin = axis(drag.origin, self.identity.vertical);
                    let threshold = unsafe {
                        GetSystemMetrics(if self.identity.vertical {
                            SM_CYDRAG
                        } else {
                            SM_CXDRAG
                        })
                    };
                    drag.started |= (position - origin).abs() > threshold;
                    if drag.started
                        && let Some(probe) = self.probe.clone()
                    {
                        self.insertion_px = None;
                        drag.reorder_index = None;
                        self.dirty = true;
                        let scale = 96.0 / f64::from(self.identity.dpi);
                        let main = self
                            .layout
                            .as_ref()
                            .and_then(|l| l.islands.iter().find(|i| i.id == "main"));
                        let cross = if self.identity.vertical {
                            point.x
                        } else {
                            point.y
                        };
                        let main_frame = self
                            .live
                            .as_ref()
                            .and_then(|l| l.visible.as_ref())
                            .map(|v| &v.frame);
                        let is_split = drag.split.is_some();
                        // Shift+拖拽组件块仍在主岛内部时，执行块内排序并绘制 2px 强调色插入线。
                        if is_split
                            && let Some(main) = main
                            && main.span.start <= position
                            && position < main.span.end
                            && cross >= 0
                            && cross < self.identity.thickness_px
                            && let Some(members) =
                                self.islands.iter().find(|i| i.main).map(|i| &i.members)
                            && members.len() > 1
                        {
                            let (index, line_px) = resolve_main_insertion(
                                main_frame,
                                members,
                                main.span,
                                position,
                                self.identity.vertical,
                            );
                            self.insertion_px = line_px;
                            self.preview = self.layout.clone();
                            drag.reorder_index = Some(index);
                            drag.valid = true;
                            drag.hud_text = Some("松开调整顺序".into());
                        } else {
                            let detached_id = drag.split.as_deref().map(|member| {
                                if member == "timer"
                                    && !self.islands.iter().any(|i| i.id == "timer")
                                {
                                    "timer".to_owned()
                                } else {
                                    format!("detached-{member}")
                                }
                            });
                            drag.valid = if is_split {
                                cross >= -self.identity.thickness_px
                                    && cross < self.identity.thickness_px * 2
                            } else {
                                drag.resize
                                    || (cross >= -self.identity.thickness_px * 2
                                        && cross < self.identity.thickness_px * 3)
                            };
                            let mut is_merge = false;
                            let change = if let (Some(member), Some(target_id)) =
                                (&drag.split, &detached_id)
                            {
                                Change::Detach {
                                    member: member.clone(),
                                    id: target_id.clone(),
                                    offset_dip: f64::from(position - probe.anchor(Anchor::Start))
                                        * scale,
                                }
                            } else if drag.resize {
                                let drag_island = self.islands.iter().find(|i| i.id == drag.id);
                                let (change, _raw_len_dip) = build_resize_change(
                                    &drag.id,
                                    drag.original,
                                    drag_island,
                                    drag.resize_edge,
                                    position - origin,
                                    scale,
                                    &probe,
                                );
                                change
                            } else if drag.id != "main"
                                && let Some(main) = main
                                && main.span.start <= position
                                && position < main.span.end
                                && let Some(members) =
                                    self.islands.iter().find(|i| i.main).map(|i| &i.members)
                            {
                                let (index, line_px) = resolve_main_insertion(
                                    main_frame,
                                    members,
                                    main.span,
                                    position,
                                    self.identity.vertical,
                                );
                                self.insertion_px = line_px;
                                is_merge = true;
                                Change::Merge {
                                    id: drag.id.clone(),
                                    index,
                                }
                            } else if drag.id == "main"
                                && self.placement_mode != TaskbarPlacementMode::Auto
                                && let Some(drag_island) =
                                    self.islands.iter().find(|i| i.id == drag.id)
                            {
                                let anchor = drag_island.anchor;
                                let edge_px = match drag_island.edge_align {
                                    EdgeAlign::Start => drag.original.start,
                                    EdgeAlign::Center => {
                                        (drag.original.start + drag.original.end) / 2
                                    }
                                    EdgeAlign::End => drag.original.end,
                                };
                                let offset_dip =
                                    f64::from(edge_px + position - origin - probe.anchor(anchor))
                                        * scale;
                                Change::Move {
                                    id: drag.id.clone(),
                                    anchor,
                                    offset_dip,
                                }
                            } else {
                                let anchor = [
                                    Anchor::Start,
                                    Anchor::Widgets,
                                    Anchor::Buttons,
                                    Anchor::Tray,
                                ]
                                .into_iter()
                                .min_by_key(|a| (probe.anchor(*a) - position).abs())
                                .unwrap_or(Anchor::Start);
                                let offset_dip = f64::from(
                                    drag.original.start + position - origin - probe.anchor(anchor),
                                ) * scale;
                                Change::Move {
                                    id: drag.id.clone(),
                                    anchor,
                                    offset_dip,
                                }
                            };
                            let base_offset_dip = if drag.id == "main"
                                && self.placement_mode != TaskbarPlacementMode::Auto
                            {
                                let mut side = self.center_adjacent_side;
                                let min_dip = self
                                    .islands
                                    .iter()
                                    .find(|i| i.id == "main")
                                    .map_or(104.0, |i| i.min_dip);
                                preferences::resolve_taskbar_placement_with_side(
                                    self.placement_mode,
                                    Some(&probe),
                                    min_dip,
                                    &mut side,
                                )
                                .base_offset_dip
                            } else {
                                0.0
                            };
                            if let Some(clamped) = compute_clamped_hud_and_change(
                                &mut drag.edit,
                                &probe,
                                &drag.id,
                                change,
                                drag.split.as_deref(),
                                detached_id.as_deref(),
                                drag.resize,
                                is_merge,
                                self.placement_mode,
                                base_offset_dip,
                                scale,
                            ) {
                                if drag.valid {
                                    self.preview = Some(clamped.layout);
                                    if release && let Some(clamped_change) = clamped.clamped_change
                                    {
                                        let _ = drag.edit.preview(clamped_change);
                                    }
                                }
                                drag.hud_text = if drag.valid {
                                    Some(clamped.hud_text)
                                } else {
                                    Some("不可放置".into())
                                };
                            } else {
                                drag.valid = false;
                                drag.hud_text = Some("不可放置".into());
                            }
                        }
                    }
                    if release {
                        let preview_before_clear = self.preview.clone();
                        self.preview = None;
                        self.insertion_px = None;
                        self.hover_edit_edge = None;
                        if drag.started && drag.valid {
                            if let (Some(member), Some(target_idx)) =
                                (&drag.split, drag.reorder_index)
                            {
                                let slots = self
                                    .islands
                                    .iter()
                                    .find(|i| i.main)
                                    .zip(
                                        self.live
                                            .as_ref()
                                            .and_then(|l| l.visible.as_ref())
                                            .map(|v| &v.frame),
                                    )
                                    .map(|(main, frame)| {
                                        collect_physical_slots(
                                            frame,
                                            &main.members,
                                            self.identity.vertical,
                                        )
                                    })
                                    .unwrap_or_default();
                                self.capture_main_block_positions();
                                if let Some(main) = self.islands.iter_mut().find(|i| i.main)
                                    && apply_member_reorder(
                                        &mut main.members,
                                        member,
                                        target_idx,
                                        &slots,
                                    )
                                {
                                    self.dirty_persisted = true;
                                    committed = true;
                                }
                            } else if self.probe.is_some() {
                                self.capture_main_block_positions();
                                self.seed_post_commit_layout_transition(preview_before_clear);
                                if let Some(probe) = &self.probe
                                    && let Ok(islands) = drag.edit.commit(probe)
                                {
                                    let resized_main = drag.resize
                                        && (drag.id == "main"
                                            || self
                                                .islands
                                                .iter()
                                                .any(|i| i.main && i.id == drag.id));
                                    self.islands = islands;
                                    self.gate = Acceptance::default();
                                    self.dirty_persisted = true;
                                    if resized_main {
                                        self.auto_width_disable_pending = true;
                                        self.base_main_preferred_dip = None;
                                        self.edit_entry_width_dip = None;
                                        if let Some(live) = &mut self.live {
                                            live.auto_width_damper.reset();
                                            live.auto_width_dip = None;
                                            live.auto_width_active = false;
                                            live.auto_width_wake_at = None;
                                        }
                                    }
                                    committed = true;
                                }
                            }
                        }
                        self.dirty = true;
                        super::win32::release_capture_self(self.hwnd, &self.inbox);
                    } else {
                        self.drag = Some(drag);
                    }
                }
                _ => {}
            }
        }
        (committed, context_menu)
    }
}

struct ClampedDragResult {
    layout: af_taskbar::Layout,
    hud_text: String,
    clamped_change: Option<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PhysicalSlot {
    /// 主轴物理起止像素（水平为 [x, x+w]，竖直为 [y, y+h]）。
    start: i32,
    end: i32,
    /// 对应 `main.members` 中所有落在该物理槽位的成员名（按 `main.members` 原序；共享槽位如 `["track_text", "lyrics"]` 会含多项）。
    members: Vec<String>,
    /// 该槽位在 `main.members` 中的最小/最大原始下标（左闭右开 `[first_idx, last_idx + 1)`）。
    first_member_idx: usize,
    last_member_idx: usize,
}

fn collect_physical_slots(
    frame: &controls::Frame,
    members: &[String],
    vertical: bool,
) -> Vec<PhysicalSlot> {
    let mut slots: Vec<PhysicalSlot> = Vec::new();
    for (idx, member) in members.iter().enumerate() {
        let Some(rect) = frame.member_rect(member) else {
            continue;
        };
        if rect.w <= 0 || rect.h <= 0 {
            continue;
        }
        let (start, end) = if vertical {
            (rect.y, rect.y.saturating_add(rect.h))
        } else {
            (rect.x, rect.x.saturating_add(rect.w))
        };
        if let Some(existing) = slots.iter_mut().find(|s| s.start == start && s.end == end) {
            existing.members.push(member.clone());
            existing.last_member_idx = existing.last_member_idx.max(idx);
        } else {
            slots.push(PhysicalSlot {
                start,
                end,
                members: vec![member.clone()],
                first_member_idx: idx,
                last_member_idx: idx,
            });
        }
    }
    slots.sort_by_key(|s| (s.start, s.end, s.first_member_idx));
    slots
}

fn compute_slot_insertion(
    slots: &[PhysicalSlot],
    main_span: Span,
    position: i32,
    members_len: usize,
) -> (usize, i32) {
    let (Some(first), Some(last)) = (slots.first(), slots.last()) else {
        return (0, main_span.start);
    };
    if main_span.len() < 2 {
        return (0, main_span.start);
    }
    let center = |slot: &PhysicalSlot| (i64::from(slot.start) + i64::from(slot.end)) / 2;
    let pos = i64::from(position);
    let (target_idx, raw_line) = if pos < center(first) {
        (first.first_member_idx, first.start)
    } else if let Some(pair) = slots
        .windows(2)
        .find(|pair| center(&pair[0]) <= pos && pos < center(&pair[1]))
    {
        let gap_mid = ((i64::from(pair[0].end) + i64::from(pair[1].start)) / 2) as i32;
        (pair[1].first_member_idx, gap_mid)
    } else {
        ((last.last_member_idx + 1).min(members_len), last.end)
    };
    let line_px = raw_line.clamp(main_span.start, (main_span.end - 2).max(main_span.start));
    (target_idx.min(members_len), line_px)
}

fn resolve_main_insertion(
    main_frame: Option<&controls::Frame>,
    members: &[String],
    main_span: Span,
    position: i32,
    vertical: bool,
) -> (usize, Option<i32>) {
    if let Some(frame) = main_frame {
        let slots = collect_physical_slots(frame, members, vertical);
        if !slots.is_empty() {
            let (index, line_px) =
                compute_slot_insertion(&slots, main_span, position, members.len());
            return (index, (main_span.len() >= 2).then_some(line_px));
        }
        return (0, None);
    }
    // 仅在主岛 Frame 不可用（如合成演示模式）时退回首尾兜底。
    if members.is_empty() || main_span.len() <= 0 {
        return (0, None);
    }
    let mid = (i64::from(main_span.start) + i64::from(main_span.end)) / 2;
    if i64::from(position) < mid {
        (0, (main_span.len() >= 2).then_some(main_span.start))
    } else {
        (
            members.len(),
            (main_span.len() >= 2).then_some((main_span.end - 2).max(main_span.start)),
        )
    }
}

fn apply_member_reorder(
    members: &mut Vec<String>,
    dragged_member: &str,
    target_idx: usize,
    slots: &[PhysicalSlot],
) -> bool {
    if !members.iter().any(|m| m == dragged_member) {
        return false;
    }
    let moving_names: Vec<String> = if let Some(slot) = slots
        .iter()
        .find(|s| s.members.len() > 1 && s.members.iter().any(|m| m == dragged_member))
    {
        slot.members.clone()
    } else {
        vec![dragged_member.to_owned()]
    };
    let original = members.clone();
    let mut removed_before = 0usize;
    let mut extracted = Vec::with_capacity(moving_names.len());
    let mut remaining = Vec::with_capacity(members.len());
    for (idx, item) in members.drain(..).enumerate() {
        if moving_names.contains(&item) {
            if idx < target_idx {
                removed_before += 1;
            }
            extracted.push(item);
        } else {
            remaining.push(item);
        }
    }
    if extracted.is_empty() {
        *members = original;
        return false;
    }
    let insert_at = target_idx
        .saturating_sub(removed_before)
        .min(remaining.len());
    for (offset, item) in extracted.into_iter().enumerate() {
        remaining.insert(insert_at + offset, item);
    }
    let changed = remaining != original;
    *members = remaining;
    changed
}

fn hit_real_main_member(
    live: Option<&LiveHost>,
    point: POINT,
    members: &[String],
) -> Option<String> {
    let frame = &live?.visible.as_ref()?.frame;
    const ORDER: [&str; 8] = [
        "timer",
        "metrics",
        "spectrum",
        "lyrics",
        "track_text",
        "cover",
        "playback",
        "quick_launch",
    ];
    ORDER.into_iter().find_map(|name| {
        let rect = frame.member_rect(name)?;
        (rect.contains(point.x, point.y) && members.iter().any(|m| m == name))
            .then(|| name.to_owned())
    })
}

#[allow(clippy::too_many_arguments)]
fn compute_clamped_hud_and_change(
    edit: &mut Edit,
    probe: &af_taskbar::Probe,
    id: &str,
    change: Change,
    split_member: Option<&str>,
    split_target_id: Option<&str>,
    is_resize: bool,
    is_merge: bool,
    placement_mode: TaskbarPlacementMode,
    base_offset_dip: f64,
    scale: f64,
) -> Option<ClampedDragResult> {
    edit.preview(change).ok()?;
    let layout = edit.layout(probe).ok()?;
    if let (Some(member), Some(detached_id)) = (split_member, split_target_id) {
        let placed = layout.islands.iter().find(|i| i.id == detached_id)?;
        let raw_offset_dip = f64::from(placed.span.start - probe.anchor(Anchor::Start)) * scale;
        return Some(ClampedDragResult {
            layout,
            hud_text: "松开拆分为独立岛".into(),
            clamped_change: Some(Change::Detach {
                member: member.to_owned(),
                id: detached_id.to_owned(),
                offset_dip: raw_offset_dip,
            }),
        });
    }
    if is_merge {
        return Some(ClampedDragResult {
            layout,
            hud_text: "松开插入此处".into(),
            clamped_change: None,
        });
    }
    let placed = layout.islands.iter().find(|i| i.id == id)?;
    let draft_island = edit.islands().iter().find(|i| i.id == id)?;
    let edge_align = draft_island.edge_align;
    let anchor = draft_island.anchor;
    let edge_px = match edge_align {
        EdgeAlign::Start => placed.span.start,
        EdgeAlign::Center => (placed.span.start + placed.span.end) / 2,
        EdgeAlign::End => placed.span.end,
    };
    let raw_offset_dip = f64::from(edge_px - probe.anchor(anchor)) * scale;
    if is_resize {
        let clamped_len_dip = f64::from(placed.span.len()) * scale;
        Some(ClampedDragResult {
            layout,
            hud_text: format!("{} DIP", clamped_len_dip.round() as i32),
            clamped_change: Some(Change::MoveAndResize {
                id: id.to_owned(),
                anchor,
                offset_dip: raw_offset_dip,
                length_dip: clamped_len_dip,
            }),
        })
    } else {
        let display_offset_dip = if id == "main" && placement_mode != TaskbarPlacementMode::Auto {
            raw_offset_dip - base_offset_dip
        } else {
            raw_offset_dip
        };
        Some(ClampedDragResult {
            layout,
            hud_text: format!("偏移 {:+} DIP", display_offset_dip.round() as i32),
            clamped_change: Some(Change::Move {
                id: id.to_owned(),
                anchor,
                offset_dip: raw_offset_dip,
            }),
        })
    }
}

#[cfg(test)]
fn convert_islands_to_layout(
    islands: &[af_taskbar::Island],
    prefs: &preferences::Preferences,
    display: &str,
    probe: Option<&af_taskbar::Probe>,
) -> Option<ComponentLayout> {
    convert_islands_to_layout_with_side(islands, prefs, display, probe, None)
}

fn convert_islands_to_layout_with_side(
    islands: &[af_taskbar::Island],
    prefs: &preferences::Preferences,
    display: &str,
    probe: Option<&af_taskbar::Probe>,
    center_adjacent_side: Option<preferences::CenterAdjacentSide>,
) -> Option<ComponentLayout> {
    let layout_obj = prefs.effective_taskbar_layout(display);
    let LayoutSurface::Taskbar {
        islands: orig_islands,
    } = &layout_obj.surface
    else {
        return None;
    };
    let orig_main = orig_islands
        .iter()
        .find(|i| i.id == "main")
        .or_else(|| orig_islands.first())?;
    let orig_detached_count = orig_islands.iter().filter(|i| i.id != "main").count();

    let mut block_pool: Vec<Block> = Vec::new();
    for island in orig_islands {
        for block in &island.blocks {
            if !block_pool.iter().any(|b| b.unit == block.unit) {
                block_pool.push(*block);
            }
        }
    }

    let main_spec_opt = islands.iter().find(|island| island.id == "main");
    let mut detached = Vec::new();
    let mut used_ids = BTreeSet::from(["main".to_owned()]);

    for island in islands {
        if island.id == "main" {
            continue;
        }
        let Some(member) = island.members.first() else {
            continue;
        };
        let Some(unit) = member_to_unit(member) else {
            continue;
        };
        if unit.spec().bounds(Mode::Taskbar).is_none() {
            continue;
        }
        let Some(block_pos) = block_pool.iter().position(|b| b.unit == unit) else {
            continue;
        };
        let mut block = block_pool.remove(block_pos);
        block.visible = true;
        let mut detached_blocks = vec![block];
        if let Some(target_steps) = target_steps_from_dip(island.preferred_dip) {
            fit_blocks_to_steps(&mut detached_blocks, target_steps);
        }
        let id = unique_island_id(&island.id, &mut used_ids);
        detached.push(af_components::Island {
            id,
            anchor: island.anchor,
            offset_dip: clamp_offset_dip(island.offset_dip),
            priority: island.priority,
            width: island.width,
            blocks: detached_blocks,
        });
    }

    let mut main_blocks = block_pool;
    let (main_anchor, main_offset_raw, main_priority, main_width) = if let Some(main_spec) =
        main_spec_opt
    {
        let has_explicit_member_order = main_spec.members.len() > 1
            || (main_spec.members.len() == 1 && main_spec.members[0] != "media");
        if has_explicit_member_order {
            let mut ordered = Vec::with_capacity(main_blocks.len());
            let mut remaining = main_blocks;
            for member in &main_spec.members {
                if let Some(unit) = member_to_unit(member)
                    && let Some(pos) = remaining.iter().position(|b| b.unit == unit)
                {
                    ordered.push(remaining.remove(pos));
                }
            }
            ordered.extend(remaining);
            main_blocks = ordered;
        }
        // 若本次发生拆岛（独立岛增多），保留剩余块自然宽度，不用未缩减的旧主岛 preferred_dip 强行拉宽。
        if detached.len() <= orig_detached_count
            && let Some(target_steps) = target_steps_from_dip(main_spec.preferred_dip)
        {
            fit_blocks_to_steps(&mut main_blocks, target_steps);
        }
        let main_offset_dip = if prefs.media_bar.taskbar_placement != TaskbarPlacementMode::Auto {
            let mut side = center_adjacent_side.or_else(|| {
                (prefs.media_bar.taskbar_placement == TaskbarPlacementMode::CenterAdjacent
                    && main_spec.anchor == Anchor::Buttons)
                    .then_some(match main_spec.edge_align {
                        EdgeAlign::Start => preferences::CenterAdjacentSide::Right,
                        EdgeAlign::End | EdgeAlign::Center => preferences::CenterAdjacentSide::Left,
                    })
            });
            let spec = preferences::resolve_taskbar_placement_with_side(
                prefs.media_bar.taskbar_placement,
                probe,
                104.0_f64.min(main_spec.preferred_dip),
                &mut side,
            );
            main_spec.offset_dip - spec.base_offset_dip
        } else {
            main_spec.offset_dip
        };
        (
            main_spec.anchor,
            main_offset_dip,
            main_spec.priority,
            main_spec.width,
        )
    } else {
        // 无主岛（如仅计时器岛启用时），保留原 main 壳并将剩余块留在其中。
        (
            orig_main.anchor,
            f64::from(orig_main.offset_dip),
            orig_main.priority,
            orig_main.width,
        )
    };

    let mut out_islands = Vec::with_capacity(1 + detached.len());
    out_islands.push(af_components::Island {
        id: "main".into(),
        anchor: main_anchor,
        offset_dip: clamp_offset_dip(main_offset_raw),
        priority: main_priority,
        width: main_width,
        blocks: main_blocks,
    });
    out_islands.extend(detached);

    let layout = ComponentLayout {
        preset: PresetId::MediaBar,
        edited: true,
        surface: LayoutSurface::Taskbar {
            islands: out_islands,
        },
    };
    layout.validate(None).ok().map(|()| layout)
}

fn target_steps_from_dip(preferred_dip: f64) -> Option<u32> {
    if !preferred_dip.is_finite() || preferred_dip <= 0.0 {
        return None;
    }
    let step = f64::from(STEP_DIP);
    Some((preferred_dip / step).round().max(1.0) as u32)
}

fn block_resize_priority(unit: Unit) -> u8 {
    match unit {
        Unit::Lyrics | Unit::TrackText => 0,
        Unit::Spectrum => 1,
        Unit::Metrics => 2,
        Unit::Progress => 3,
        Unit::Clock => 4,
        Unit::Playback => 5,
        Unit::Cover => 6,
        Unit::OutputDevice | Unit::InputDevice | Unit::AppVolume | Unit::Queue => 7,
        Unit::QuickLaunch => 8,
        Unit::Timer => 9,
    }
}

fn taskbar_visible_steps(blocks: &[Block]) -> u32 {
    let mut media_width = 0u32;
    let mut shared_text_lyrics = 0u32;
    let mut quick_launch_width = 0u32;
    for block in blocks.iter().filter(|block| block.visible) {
        let steps = u32::from(block.steps);
        match block.unit {
            Unit::TrackText | Unit::Lyrics => {
                shared_text_lyrics = shared_text_lyrics.max(steps);
            }
            Unit::QuickLaunch => {
                quick_launch_width = quick_launch_width.max(steps);
            }
            _ => {
                media_width += steps;
            }
        }
    }
    (media_width + shared_text_lyrics).max(quick_launch_width)
}

/// 按新目标挡位回写任务栏各块 `steps`，严格遵守每个 `Unit` 的 `bounds(Mode::Taskbar)` 区间。
fn fit_blocks_to_steps(blocks: &mut [Block], target_steps: u32) {
    for block in blocks.iter_mut() {
        if let Some(bounds) = block.unit.spec().bounds(Mode::Taskbar) {
            block.steps = block.steps.clamp(bounds.min, bounds.max);
        }
    }

    let has_non_ql = blocks
        .iter()
        .any(|b| b.visible && b.unit != Unit::QuickLaunch);
    if !has_non_ql {
        for block in blocks.iter_mut().filter(|b| b.visible) {
            if let Some(bounds) = block.unit.spec().bounds(Mode::Taskbar) {
                block.steps =
                    (target_steps.min(u32::from(u8::MAX)) as u8).clamp(bounds.min, bounds.max);
            }
        }
        return;
    }

    let current = taskbar_visible_steps(blocks);
    if current == target_steps {
        return;
    }

    enum Slot {
        SharedTextLyrics,
        Single(usize),
    }

    let mut slots: Vec<(u8, Slot)> = Vec::new();
    if blocks
        .iter()
        .any(|b| b.visible && matches!(b.unit, Unit::TrackText | Unit::Lyrics))
    {
        slots.push((0, Slot::SharedTextLyrics));
    }
    for (idx, block) in blocks.iter().enumerate() {
        if block.visible
            && !matches!(
                block.unit,
                Unit::TrackText | Unit::Lyrics | Unit::QuickLaunch
            )
        {
            slots.push((block_resize_priority(block.unit), Slot::Single(idx)));
        }
    }
    slots.sort_by_key(|(prio, _)| *prio);

    if target_steps > current {
        let mut remaining = target_steps - current;
        for (_, slot) in &slots {
            if remaining == 0 {
                break;
            }
            match *slot {
                Slot::SharedTextLyrics => {
                    let cur_shared = blocks
                        .iter()
                        .filter(|b| b.visible && matches!(b.unit, Unit::TrackText | Unit::Lyrics))
                        .map(|b| b.steps)
                        .max()
                        .unwrap_or(0);
                    let max_shared = blocks
                        .iter()
                        .filter(|b| b.visible && matches!(b.unit, Unit::TrackText | Unit::Lyrics))
                        .filter_map(|b| b.unit.spec().bounds(Mode::Taskbar).map(|bd| bd.max))
                        .max()
                        .unwrap_or(cur_shared);
                    let add = u32::from(max_shared.saturating_sub(cur_shared)).min(remaining);
                    if add > 0 {
                        let next_shared = cur_shared + add as u8;
                        for b in blocks.iter_mut().filter(|b| {
                            b.visible && matches!(b.unit, Unit::TrackText | Unit::Lyrics)
                        }) {
                            if let Some(bounds) = b.unit.spec().bounds(Mode::Taskbar) {
                                b.steps = next_shared.clamp(bounds.min, bounds.max);
                            }
                        }
                        remaining -= add;
                    }
                }
                Slot::Single(idx) => {
                    if let Some(bounds) = blocks[idx].unit.spec().bounds(Mode::Taskbar) {
                        let room = u32::from(bounds.max.saturating_sub(blocks[idx].steps));
                        let add = room.min(remaining);
                        blocks[idx].steps += add as u8;
                        remaining -= add;
                    }
                }
            }
        }
    } else {
        let mut remaining = current - target_steps;
        for (_, slot) in &slots {
            if remaining == 0 {
                break;
            }
            match *slot {
                Slot::SharedTextLyrics => {
                    let cur_shared = blocks
                        .iter()
                        .filter(|b| b.visible && matches!(b.unit, Unit::TrackText | Unit::Lyrics))
                        .map(|b| b.steps)
                        .max()
                        .unwrap_or(0);
                    let min_shared = blocks
                        .iter()
                        .filter(|b| b.visible && matches!(b.unit, Unit::TrackText | Unit::Lyrics))
                        .filter_map(|b| b.unit.spec().bounds(Mode::Taskbar).map(|bd| bd.min))
                        .max()
                        .unwrap_or(cur_shared);
                    let sub = u32::from(cur_shared.saturating_sub(min_shared)).min(remaining);
                    if sub > 0 {
                        let next_shared = cur_shared - sub as u8;
                        for b in blocks.iter_mut().filter(|b| {
                            b.visible && matches!(b.unit, Unit::TrackText | Unit::Lyrics)
                        }) {
                            if let Some(bounds) = b.unit.spec().bounds(Mode::Taskbar) {
                                b.steps = b.steps.min(next_shared).clamp(bounds.min, bounds.max);
                            }
                        }
                        remaining -= sub;
                    }
                }
                Slot::Single(idx) => {
                    if let Some(bounds) = blocks[idx].unit.spec().bounds(Mode::Taskbar) {
                        let room = u32::from(blocks[idx].steps.saturating_sub(bounds.min));
                        let sub = room.min(remaining);
                        blocks[idx].steps -= sub as u8;
                        remaining -= sub;
                    }
                }
            }
        }
    }
}

fn clamp_offset_dip(offset: f64) -> i32 {
    if offset.is_finite() {
        offset.round().clamp(-32768.0, 32768.0) as i32
    } else {
        0
    }
}

fn unique_island_id(raw: &str, used: &mut BTreeSet<String>) -> String {
    let mut base: String = raw
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
        .take(56)
        .map(char::from)
        .collect();
    if base.is_empty() || base == "main" {
        base = "detached".into();
    }
    if used.insert(base.clone()) {
        return base;
    }
    for index in 1..1000 {
        let candidate = format!("{base}-{index}");
        if candidate.len() <= 64 && used.insert(candidate.clone()) {
            return candidate;
        }
    }
    let fallback = format!("island-{}", used.len());
    used.insert(fallback.clone());
    fallback
}

fn member_to_unit(member: &str) -> Option<Unit> {
    match member {
        "cover" => Some(Unit::Cover),
        "track_text" | "media" => Some(Unit::TrackText),
        "progress" => Some(Unit::Progress),
        "playback" => Some(Unit::Playback),
        "lyrics" => Some(Unit::Lyrics),
        "clock" => Some(Unit::Clock),
        "metrics" => Some(Unit::Metrics),
        "spectrum" => Some(Unit::Spectrum),
        "output_device" => Some(Unit::OutputDevice),
        "input_device" => Some(Unit::InputDevice),
        "app_volume" => Some(Unit::AppVolume),
        "quick_launch" => Some(Unit::QuickLaunch),
        "timer" => Some(Unit::Timer),
        "queue" => Some(Unit::Queue),
        _ => None,
    }
}

/// 按命中区域优先、岛 ID 兜底，将任务栏右键路由至插件专属菜单与 `EditTarget`。
pub(super) fn resolve_taskbar_context_target(
    island_id: Option<&str>,
    zone: controls::HitZone,
) -> (menu::Panel, menu::EditTarget) {
    match zone {
        controls::HitZone::Timer => (menu::Panel::Timer, menu::EditTarget::TaskbarTimer),
        controls::HitZone::Metrics => (menu::Panel::Metrics, menu::EditTarget::TaskbarMetrics),
        controls::HitZone::Spectrum => (menu::Panel::MediaSpectrum, menu::EditTarget::Taskbar),
        controls::HitZone::Lyrics => (menu::Panel::MediaLyrics, menu::EditTarget::Taskbar),
        _ => match island_id {
            Some("timer" | "detached-timer") => {
                (menu::Panel::Timer, menu::EditTarget::TaskbarTimer)
            }
            Some("metrics" | "detached-metrics") => {
                (menu::Panel::Metrics, menu::EditTarget::TaskbarMetrics)
            }
            _ => (menu::Panel::MediaGeneral, menu::EditTarget::Taskbar),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_skip_gate_enforces_quiet_period_and_single_flight() {
        let now = Instant::now();
        let mut gate = TrackSkipWheelGate::default();

        let guard = gate.try_acquire(now).expect("first skip allowed");
        // 在途单飞阻断（即使超过静默期也需等待在途完成）。
        assert!(gate.try_acquire(now + Duration::from_millis(600)).is_none());
        drop(guard);

        // 静默期 500ms 内连续滚动被合并并刷新计时。
        assert!(gate.try_acquire(now + Duration::from_millis(700)).is_none());
        assert!(
            gate.try_acquire(now + Duration::from_millis(1199))
                .is_none()
        );
        // 自最后一次滚轮事件满 500ms 后允许下一次切歌。
        assert!(
            gate.try_acquire(now + Duration::from_millis(1699))
                .is_some()
        );
    }

    #[test]
    fn chord_suppressor_consumes_once_within_750ms_window() {
        let now = Instant::now();
        let mut sup = ChordSuppressor::default();

        sup.arm_left(now);
        assert!(sup.consume_left(now + Duration::from_millis(750)));
        assert!(!sup.consume_left(now + Duration::from_millis(10)));

        sup.arm_right(now);
        assert!(!sup.consume_right(now + Duration::from_millis(751)));

        sup.arm_left(now);
        sup.clear_left();
        assert!(!sup.consume_left(now));
    }

    #[test]
    fn cancel_unconditionally_clears_pending_note_and_wheel_state() {
        let now = Instant::now();
        let mut live = LiveHost::default();
        live.pressed = None;
        live.pending_note = Some(quick_launch::Pending {
            node: accesskit::NodeId(42),
            deadline: now + Duration::from_millis(500),
        });
        live.double_note = true;
        live.right_down = true;
        live.wheel_accum = 80;
        let _ = live.chord_suppress.accumulate_wheel(
            &mut live.wheel_accum,
            false,
            WheelAction::CurrentApplicationVolume,
            10,
        );

        handle_cancel(&mut live, now);

        assert!(live.pending_note.is_none());
        assert!(!live.double_note);
        assert!(!live.right_down);
        assert_eq!(live.wheel_accum, 0);
        assert_eq!(
            live.chord_suppress.accumulate_wheel(
                &mut live.wheel_accum,
                false,
                WheelAction::CurrentApplicationVolume,
                60,
            ),
            0
        );
        assert_eq!(live.wheel_accum, 60);
    }

    #[test]
    fn wheel_accum_resets_when_switching_primary_and_chord_actions() {
        let mut sup = ChordSuppressor::default();
        let mut accum = 0;

        assert_eq!(
            sup.accumulate_wheel(&mut accum, false, WheelAction::CurrentApplicationVolume, 80),
            0
        );
        assert_eq!(accum, 80);

        // 切到组合键动作时清零旧余量，避免 80 + 60 误触发一次切歌。
        assert_eq!(
            sup.accumulate_wheel(&mut accum, true, WheelAction::PreviousNext, 60),
            0
        );
        assert_eq!(accum, 60);

        // 同动作继续滚动正常累加触发。
        assert_eq!(
            sup.accumulate_wheel(&mut accum, true, WheelAction::PreviousNext, 60),
            1
        );
        assert_eq!(accum, 0);

        // 即使动作枚举相同，主滚轮与组合键切换也会清零余量。
        assert_eq!(
            sup.accumulate_wheel(&mut accum, false, WheelAction::OutputDevice, 90),
            0
        );
        assert_eq!(
            sup.accumulate_wheel(&mut accum, true, WheelAction::OutputDevice, 50),
            0
        );
        assert_eq!(accum, 50);
    }

    #[test]
    fn right_up_requires_right_down_and_active_hit_zone() {
        let now = Instant::now();
        let mut live = LiveHost::default();

        // 外部按下右键拖入抬起：缺少本窗口按下态，不弹菜单。
        assert_eq!(
            handle_right_up(&mut live, controls::HitZone::Text, now),
            (false, false)
        );

        // 命中空区按下后拖入热区抬起：不进入按下态，不弹菜单。
        assert!(!handle_right_down(&mut live, controls::HitZone::None));
        assert_eq!(
            handle_right_up(&mut live, controls::HitZone::Text, now),
            (false, false)
        );

        // 热区按下后拖离热区抬起：释放捕获但不弹菜单。
        assert!(handle_right_down(&mut live, controls::HitZone::Cover));
        assert_eq!(
            handle_right_up(&mut live, controls::HitZone::None, now),
            (true, false)
        );

        // 热区按下后中途 Cancel 再抬起：不弹菜单。
        assert!(handle_right_down(&mut live, controls::HitZone::Text));
        handle_cancel(&mut live, now);
        assert_eq!(
            handle_right_up(&mut live, controls::HitZone::Text, now),
            (false, false)
        );

        // 热区按下并在热区抬起：触发右键菜单并清理 pending_note。
        live.pending_note = Some(quick_launch::Pending {
            node: accesskit::NodeId(7),
            deadline: now + Duration::from_secs(1),
        });
        assert!(handle_right_down(&mut live, controls::HitZone::Text));
        assert_eq!(
            handle_right_up(&mut live, controls::HitZone::Text, now),
            (true, true)
        );
        assert!(live.pending_note.is_none());
    }

    #[test]
    fn resize_commit_updates_block_steps_within_taskbar_bounds() {
        let prefs = preferences::Preferences::default();
        let mut main = prefs.main_island("primary");
        assert_eq!(main.preferred_dip, 320.0);

        // 拖宽至 520 DIP（13 挡）：回写块 steps 后总宽保持 520 DIP 且通过校验。
        main.preferred_dip = 520.0;
        let wider = convert_islands_to_layout(&[main.clone()], &prefs, "primary", None)
            .expect("valid wider layout");
        assert_eq!(wider.validate(None), Ok(()));
        let LayoutSurface::Taskbar { islands } = &wider.surface else {
            unreachable!()
        };
        assert_eq!(islands[0].width_dip(), 520);
        for block in &islands[0].blocks {
            let bounds = block
                .unit
                .spec()
                .bounds(Mode::Taskbar)
                .expect("taskbar bounds");
            assert!(bounds.contains(block.steps));
        }

        // 拖窄至 280 DIP（7 挡）：共享歌词/曲目槽收窄且保持合法。
        main.preferred_dip = 280.0;
        let narrower = convert_islands_to_layout(&[main.clone()], &prefs, "primary", None)
            .expect("valid narrower layout");
        assert_eq!(narrower.validate(None), Ok(()));
        let LayoutSurface::Taskbar { islands } = &narrower.surface else {
            unreachable!()
        };
        assert_eq!(islands[0].width_dip(), 280);
        for block in &islands[0].blocks {
            let bounds = block
                .unit
                .spec()
                .bounds(Mode::Taskbar)
                .expect("taskbar bounds");
            assert!(bounds.contains(block.steps));
        }

        // 超出极值时严格夹取在各 Unit 合法区间内，不破坏布局校验。
        for extreme_dip in [80.0, 1600.0] {
            main.preferred_dip = extreme_dip;
            let clamped = convert_islands_to_layout(&[main.clone()], &prefs, "primary", None)
                .expect("clamped layout remains valid");
            assert_eq!(clamped.validate(None), Ok(()));
            let LayoutSurface::Taskbar { islands } = &clamped.surface else {
                unreachable!()
            };
            for block in &islands[0].blocks {
                let bounds = block
                    .unit
                    .spec()
                    .bounds(Mode::Taskbar)
                    .expect("taskbar bounds");
                assert!(bounds.contains(block.steps));
            }
        }
    }

    fn idle_quick_launch_visible(first_button: u64) -> (controls::Visible, POINT) {
        let blocks = [Block {
            unit: Unit::QuickLaunch,
            visible: true,
            steps: Unit::QuickLaunch
                .spec()
                .bounds(Mode::Taskbar)
                .unwrap()
                .default,
        }];
        let comp = controls::Composition::new(&blocks, false);
        let slot = crate::presentation::Rect {
            x: 0,
            y: 4,
            w: 120,
            h: 40,
        };
        let frame = controls::Frame::new(slot, false, 96, None, &comp).unwrap();
        let visible = controls::Visible::new(frame, comp, None, None, first_button);
        let rect = visible.note().unwrap();
        let pt = POINT {
            x: rect.x + rect.w / 2,
            y: rect.y + rect.h / 2,
        };
        (visible, pt)
    }

    #[test]
    fn quick_launch_double_click_survives_visible_rebuild_and_single_timeout_or_cancel() {
        let now = Instant::now();
        let dblclk = Duration::from_millis(500);
        let mut live = LiveHost::default();
        let (v1, pt) = idle_quick_launch_visible(3);
        live.visible = Some(v1);

        // Down -> Up：挂起单击打开列表计时。
        handle_left_down(&mut live, pt, false, true, false);
        let p_node = live.pressed.take();
        let p_zone = std::mem::replace(&mut live.pressed_zone, controls::HitZone::None);
        assert_eq!(
            resolve_quick_launch_up(&mut live, pt, p_node, p_zone, true, now, dblclk),
            QuickLaunchUpOutcome::ScheduleSingle(accesskit::NodeId(3))
        );
        assert!(live.pending_note.is_some());

        // 中途 Visible 重建导致 NodeId 变更（3 -> 10），随后 DoubleDown -> 再重建（10 -> 20）-> Up 仍能直启。
        let (v2, _) = idle_quick_launch_visible(10);
        live.visible = Some(v2);
        handle_left_down(&mut live, pt, true, true, false);
        assert!(live.double_note);
        assert!(live.pending_note.is_none());

        let (v3, _) = idle_quick_launch_visible(20);
        live.visible = Some(v3);
        let p_node = live.pressed.take();
        let p_zone = std::mem::replace(&mut live.pressed_zone, controls::HitZone::None);
        assert_eq!(
            resolve_quick_launch_up(
                &mut live,
                pt,
                p_node,
                p_zone,
                true,
                now + Duration::from_millis(120),
                dblclk,
            ),
            QuickLaunchUpOutcome::DirectLaunch
        );
        assert!(!live.double_note);
        assert!(live.pending_note.is_none());

        // 单击超期前 Visible 重建（20 -> 30），超期后仍解析到最新 QuickLaunch 节点。
        handle_left_down(&mut live, pt, false, true, false);
        let p_node = live.pressed.take();
        let p_zone = std::mem::replace(&mut live.pressed_zone, controls::HitZone::None);
        assert_eq!(
            resolve_quick_launch_up(&mut live, pt, p_node, p_zone, true, now, dblclk),
            QuickLaunchUpOutcome::ScheduleSingle(accesskit::NodeId(20))
        );
        let (v4, _) = idle_quick_launch_visible(30);
        live.visible = Some(v4);
        assert_eq!(
            take_expired_quick_launch_node(&mut live, now + Duration::from_millis(499), true),
            None
        );
        assert_eq!(
            take_expired_quick_launch_node(&mut live, now + Duration::from_millis(500), true),
            Some(accesskit::NodeId(30))
        );

        // 右键菜单或外部 Cancel 会清空 pending_note。
        handle_left_down(&mut live, pt, false, true, false);
        let p_node = live.pressed.take();
        let p_zone = std::mem::replace(&mut live.pressed_zone, controls::HitZone::None);
        let _ = resolve_quick_launch_up(&mut live, pt, p_node, p_zone, true, now, dblclk);
        assert!(live.pending_note.is_some());
        let zone = live.visible.as_ref().unwrap().frame.hit_zone(pt);
        assert!(handle_right_down(&mut live, zone));
        assert_eq!(handle_right_up(&mut live, zone, now), (true, true));
        assert!(live.pending_note.is_none());
    }

    #[test]
    fn inline_blur_threshold_gates_left_click_priority() {
        let mut live = LiveHost::default();
        let song = Arc::new(media::Song::new(
            "inst",
            1,
            &af_contract::media::MediaSession {
                key: "k1".into(),
                source_id: "cloudmusic.exe".into(),
                generation: 1,
                playback: af_contract::media::Playback::Playing,
                track: Some(af_contract::media::Track {
                    title: "Song".into(),
                    artist: "Artist".into(),
                    album: String::new(),
                    artwork_available: false,
                    is_video: false,
                    source_track_id: None,
                    netease_metadata_origin: None,
                }),
                timeline: None,
                commands: vec![MediaAction::Previous, MediaAction::Pause, MediaAction::Next],
            },
        ));
        let comp = controls::Composition::new(
            &[
                Block {
                    unit: Unit::Cover,
                    visible: true,
                    steps: 1,
                },
                Block {
                    unit: Unit::TrackText,
                    visible: true,
                    steps: 3,
                },
            ],
            true,
        );
        let frame = controls::Frame::new_with_options(
            crate::presentation::Rect {
                x: 0,
                y: 0,
                w: 240,
                h: 40,
            },
            false,
            96,
            Some(&song),
            &comp,
            controls::FrameOptions {
                inline_controls: true,
                ..Default::default()
            },
        )
        .expect("inline frame");
        let center_btn = frame.inline_buttons[1].rect;
        let pt = POINT {
            x: center_btn.x + center_btn.w / 2,
            y: center_btn.y + center_btn.h / 2,
        };
        live.visible = Some(controls::Visible::new(frame, comp, Some(song), None, 10));

        // inline_blur_t <= 0.5 时不拦截常规点击。
        live.inline_blur_t = 0.5;
        assert!(!inline_overlay_active(
            &live,
            HoverControlsMode::InlineBlur,
            false
        ));
        handle_left_down(&mut live, pt, false, false, false);
        assert_eq!(live.pressed_inline_button, None);
        assert_ne!(live.pressed_zone, controls::HitZone::None);
        handle_cancel(&mut live, Instant::now());

        // inline_blur_t > 0.5 时左键优先命中 inline_buttons。
        live.inline_blur_t = 0.6;
        assert!(inline_overlay_active(
            &live,
            HoverControlsMode::InlineBlur,
            false
        ));
        handle_left_down(&mut live, pt, false, false, true);
        assert_eq!(live.pressed_inline_button, Some(1));
        assert_eq!(live.pressed_zone, controls::HitZone::None);

        // 编辑态强制禁用内联拦截。
        assert!(!inline_overlay_active(
            &live,
            HoverControlsMode::InlineBlur,
            true
        ));
    }

    #[test]
    fn inline_blur_absorbs_miss_clicks_without_metrics_fallthrough() {
        let mut live = LiveHost::default();
        let song = Arc::new(media::Song::new(
            "inst",
            1,
            &af_contract::media::MediaSession {
                key: "k2".into(),
                source_id: "cloudmusic.exe".into(),
                generation: 1,
                playback: af_contract::media::Playback::Playing,
                track: Some(af_contract::media::Track {
                    title: "Song".into(),
                    artist: "Artist".into(),
                    album: String::new(),
                    artwork_available: false,
                    is_video: false,
                    source_track_id: None,
                    netease_metadata_origin: None,
                }),
                timeline: None,
                commands: vec![MediaAction::Previous, MediaAction::Pause, MediaAction::Next],
            },
        ));
        let comp = controls::Composition::new(
            &[
                Block {
                    unit: Unit::Cover,
                    visible: true,
                    steps: 1,
                },
                Block {
                    unit: Unit::TrackText,
                    visible: true,
                    steps: 3,
                },
                Block {
                    unit: Unit::Metrics,
                    visible: true,
                    steps: 2,
                },
            ],
            true,
        );
        let frame = controls::Frame::new_with_options(
            crate::presentation::Rect {
                x: 0,
                y: 0,
                w: 320,
                h: 40,
            },
            false,
            96,
            Some(&song),
            &comp,
            controls::FrameOptions {
                hide_playback_buttons: true,
                inline_controls: true,
                ..Default::default()
            },
        )
        .expect("inline frame with metrics");
        let inline_zone = frame.inline_zone.expect("inline zone");
        let inline_miss_pt = POINT {
            x: inline_zone.x + 1,
            y: inline_zone.y + inline_zone.h / 2,
        };
        assert!(frame.in_inline_zone(inline_miss_pt));
        assert_eq!(frame.hit_inline_button(inline_miss_pt), None);
        let metrics_rect = frame.metrics.expect("metrics rect");
        let metrics_pt = POINT {
            x: metrics_rect.x + metrics_rect.w - 2,
            y: metrics_rect.y + metrics_rect.h / 2,
        };
        assert!(!frame.in_inline_zone(metrics_pt));
        assert_eq!(frame.hit_inline_button(metrics_pt), None);
        assert_eq!(frame.hit_zone(metrics_pt), controls::HitZone::Metrics);
        live.visible = Some(controls::Visible::new(frame, comp, Some(song), None, 10));

        // 内联虚化激活时点击 inline_zone 内未命中按钮的空白处：完全吸收不穿透。
        live.inline_blur_t = 0.8;
        handle_left_down(&mut live, inline_miss_pt, false, false, true);
        assert_eq!(live.pressed_inline_button, None);
        assert_eq!(live.pressed, None);
        assert_eq!(live.pressed_button, None);
        assert_eq!(live.pressed_zone, controls::HitZone::None);
        handle_cancel(&mut live, Instant::now());

        // 点击 inline_zone 外的 Metrics 区：正常穿透命中 Metrics。
        handle_left_down(&mut live, metrics_pt, false, false, true);
        assert_eq!(live.pressed_inline_button, None);
        assert_eq!(live.pressed_zone, controls::HitZone::Metrics);
    }

    #[test]
    fn clamped_hud_and_change_report_solved_bounds_instead_of_raw_cursor() {
        use af_taskbar::{Alignment, Identity, Probe, Span};

        let probe = Probe {
            identity: Identity {
                hwnd: 1,
                generation: 1,
                dpi: 96,
                length_px: 1920,
                thickness_px: 48,
                vertical: false,
            },
            at_ms: 0,
            occupied: vec![
                Span {
                    start: 696,
                    end: 1224,
                },
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            anchors: [
                (Anchor::Start, 700),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ]
            .into(),
            anchor_spans: Default::default(),
            alignment: Some(Alignment::Centered),
        };
        let mut prefs = preferences::Preferences::default();
        prefs.media_bar.taskbar_placement = TaskbarPlacementMode::Left;
        let island = prefs.main_island_with_probe("primary", Some(&probe));
        assert_eq!(island.offset_dip, -700.0);

        // 拖过左边界：原始 offset 为 -950，钳位后实际 span.start == 0，HUD 显示 "偏移 +0 DIP"。
        let mut move_edit = Edit::new(probe.identity.clone(), std::slice::from_ref(&island));
        let move_res = compute_clamped_hud_and_change(
            &mut move_edit,
            &probe,
            "main",
            Change::Move {
                id: "main".into(),
                anchor: Anchor::Start,
                offset_dip: -950.0,
            },
            None,
            None,
            false,
            false,
            TaskbarPlacementMode::Left,
            -700.0,
            1.0,
        )
        .expect("clamped move result");
        assert_eq!(move_res.layout.islands[0].span.start, 0);
        assert_eq!(move_res.hud_text, "偏移 +0 DIP");
        assert!(matches!(
            move_res.clamped_change,
            Some(Change::Move { offset_dip, .. }) if offset_dip == -700.0
        ));

        // 调宽超出安全段 [0, 696]：原始 length 为 900，钳位后显示真实宽度 "696 DIP"。
        let mut resize_edit = Edit::new(probe.identity.clone(), std::slice::from_ref(&island));
        let resize_res = compute_clamped_hud_and_change(
            &mut resize_edit,
            &probe,
            "main",
            Change::Resize {
                id: "main".into(),
                length_dip: 900.0,
            },
            None,
            None,
            true,
            false,
            TaskbarPlacementMode::Left,
            -700.0,
            1.0,
        )
        .expect("clamped resize result");
        assert_eq!(resize_res.layout.islands[0].span.len(), 696);
        assert_eq!(resize_res.hud_text, "696 DIP");
        assert!(matches!(
            resize_res.clamped_change,
            Some(Change::MoveAndResize { length_dip, offset_dip, .. })
                if length_dip == 696.0 && offset_dip == -700.0
        ));
    }

    #[test]
    fn offset_dip_round_trips_for_right_and_center_adjacent_modes() {
        use af_taskbar::{Alignment, Identity, Probe, Span, solve};

        // Right 模式：保存用户相对 Tray 偏移后重载 solve() 位置完全一致。
        let right_probe = Probe {
            identity: Identity {
                hwnd: 1,
                generation: 1,
                dpi: 96,
                length_px: 1920,
                thickness_px: 48,
                vertical: false,
            },
            at_ms: 0,
            occupied: vec![
                Span { start: 0, end: 160 },
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            anchors: [(Anchor::Widgets, 160), (Anchor::Tray, 1700)].into(),
            anchor_spans: Default::default(),
            alignment: Some(Alignment::Centered),
        };
        let mut right_prefs = preferences::Preferences::default();
        right_prefs.media_bar.taskbar_placement = TaskbarPlacementMode::Right;
        let mut right_island = right_prefs.main_island_with_probe("primary", Some(&right_probe));
        right_island.offset_dip = -24.0;
        let expected_right = solve(&right_probe, &[right_island.clone()]).unwrap();
        let saved_right =
            convert_islands_to_layout(&[right_island], &right_prefs, "primary", Some(&right_probe))
                .expect("valid right layout");
        let LayoutSurface::Taskbar { islands } = &saved_right.surface else {
            unreachable!()
        };
        assert_eq!(islands[0].offset_dip, -24);
        let reloaded_right = right_prefs
            .with_taskbar_layout("primary", Some(saved_right))
            .taskbar_islands_with_probe("primary", Some(&right_probe));
        assert_eq!(
            solve(&right_probe, &reloaded_right).unwrap().islands[0].span,
            expected_right.islands[0].span
        );

        // CenterAdjacent 右侧模式（144 DPI 分数 base_offset_dip）：扣除 base 后持久化再叠加零漂移。
        let buttons_span = Span {
            start: 1200,
            end: 1681,
        };
        let ca_probe = Probe {
            identity: Identity {
                hwnd: 1,
                generation: 1,
                dpi: 144,
                length_px: 2880,
                thickness_px: 72,
                vertical: false,
            },
            at_ms: 0,
            occupied: vec![
                Span { start: 0, end: 900 },
                buttons_span,
                Span {
                    start: 2600,
                    end: 2880,
                },
            ],
            anchors: [
                (Anchor::Widgets, 240),
                (Anchor::Buttons, 1440),
                (Anchor::Tray, 2600),
            ]
            .into(),
            anchor_spans: [(Anchor::Buttons, buttons_span)].into(),
            alignment: Some(Alignment::Centered),
        };
        let mut ca_prefs = preferences::Preferences::default();
        ca_prefs.media_bar.taskbar_placement = TaskbarPlacementMode::CenterAdjacent;
        let spec = preferences::resolve_taskbar_placement(
            TaskbarPlacementMode::CenterAdjacent,
            Some(&ca_probe),
            104.0,
        );
        assert_eq!(spec.edge_align, EdgeAlign::Start);
        let mut ca_island = ca_prefs.main_island_with_probe("primary", Some(&ca_probe));
        ca_island.offset_dip = spec.base_offset_dip + 18.0;
        let expected_ca = solve(&ca_probe, &[ca_island.clone()]).unwrap();
        let saved_ca =
            convert_islands_to_layout(&[ca_island], &ca_prefs, "primary", Some(&ca_probe))
                .expect("valid center adjacent layout");
        let LayoutSurface::Taskbar { islands } = &saved_ca.surface else {
            unreachable!()
        };
        assert_eq!(islands[0].offset_dip, 18);
        let reloaded_ca = ca_prefs
            .with_taskbar_layout("primary", Some(saved_ca))
            .taskbar_islands_with_probe("primary", Some(&ca_probe));
        assert_eq!(
            solve(&ca_probe, &reloaded_ca).unwrap().islands[0].span,
            expected_ca.islands[0].span
        );
    }

    #[test]
    fn body_edge_zone_hits_edges_and_preserves_narrow_middle() {
        let body = crate::presentation::Rect {
            x: 100,
            y: 4,
            w: 200,
            h: 40,
        };
        assert_eq!(body_edge_zone(body, 99, 20, false, 96), None);
        assert_eq!(
            body_edge_zone(body, 100, 20, false, 96),
            Some(render::EditEdge::Left)
        );
        assert_eq!(
            body_edge_zone(body, 107, 20, false, 96),
            Some(render::EditEdge::Left)
        );
        assert_eq!(body_edge_zone(body, 108, 20, false, 96), None);
        assert_eq!(body_edge_zone(body, 291, 20, false, 96), None);
        assert_eq!(
            body_edge_zone(body, 292, 20, false, 96),
            Some(render::EditEdge::Right)
        );
        assert_eq!(
            body_edge_zone(body, 299, 20, false, 96),
            Some(render::EditEdge::Right)
        );
        assert_eq!(body_edge_zone(body, 300, 20, false, 96), None);
        assert_eq!(body_edge_zone(body, 100, 3, false, 96), None);
        assert_eq!(body_edge_zone(body, 100, 44, false, 96), None);

        // 144 DPI 下边缘区按 8 DIP 缩放为 12 px。
        let hi_dpi = crate::presentation::Rect {
            x: 0,
            y: 0,
            w: 200,
            h: 40,
        };
        assert_eq!(
            body_edge_zone(hi_dpi, 11, 20, false, 144),
            Some(render::EditEdge::Left)
        );
        assert_eq!(body_edge_zone(hi_dpi, 12, 20, false, 144), None);
        assert_eq!(body_edge_zone(hi_dpi, 187, 20, false, 144), None);
        assert_eq!(
            body_edge_zone(hi_dpi, 188, 20, false, 144),
            Some(render::EditEdge::Right)
        );

        // 竖向栏命中主轴两端边缘。
        let vertical = crate::presentation::Rect {
            x: 4,
            y: 50,
            w: 40,
            h: 120,
        };
        assert_eq!(
            body_edge_zone(vertical, 57, 20, true, 96),
            Some(render::EditEdge::Left)
        );
        assert_eq!(body_edge_zone(vertical, 58, 20, true, 96), None);
        assert_eq!(body_edge_zone(vertical, 161, 20, true, 96), None);
        assert_eq!(
            body_edge_zone(vertical, 162, 20, true, 96),
            Some(render::EditEdge::Right)
        );
        assert_eq!(body_edge_zone(vertical, 50, 3, true, 96), None);

        // 极窄栏收敛边缘区，不吞掉整个中部拖拽区。
        let narrow = crate::presentation::Rect {
            x: 0,
            y: 0,
            w: 12,
            h: 40,
        };
        assert_eq!(
            body_edge_zone(narrow, 2, 20, false, 96),
            Some(render::EditEdge::Left)
        );
        assert_eq!(body_edge_zone(narrow, 3, 20, false, 96), None);
        assert_eq!(body_edge_zone(narrow, 8, 20, false, 96), None);
        assert_eq!(
            body_edge_zone(narrow, 9, 20, false, 96),
            Some(render::EditEdge::Right)
        );
    }

    #[test]
    fn bidirectional_resize_anchors_opposite_edge_across_alignments() {
        use af_taskbar::{Alignment, Identity, Probe, solve};

        let probe = Probe {
            identity: Identity {
                hwnd: 1,
                generation: 1,
                dpi: 96,
                length_px: 1920,
                thickness_px: 48,
                vertical: false,
            },
            at_ms: 0,
            occupied: vec![
                Span { start: 0, end: 160 },
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            anchors: [
                (Anchor::Widgets, 160),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ]
            .into(),
            anchor_spans: Default::default(),
            alignment: Some(Alignment::Centered),
        };
        let prefs = preferences::Preferences::default();

        // Start 对齐：左边缘拖拽使用 MoveAndResize 锁定右边缘。
        let mut start_island = prefs.main_island_with_probe("primary", Some(&probe));
        start_island.anchor = Anchor::Widgets;
        start_island.edge_align = EdgeAlign::Start;
        start_island.offset_dip = 140.0;
        start_island.preferred_dip = 400.0;
        start_island.min_dip = 104.0;
        let start_orig = Span {
            start: 300,
            end: 700,
        };
        let (change, len_dip) = build_resize_change(
            "main",
            start_orig,
            Some(&start_island),
            Some(render::EditEdge::Left),
            100,
            1.0,
            &probe,
        );
        assert_eq!(len_dip, 300.0);
        assert!(matches!(
            change,
            Change::MoveAndResize {
                anchor: Anchor::Widgets,
                offset_dip,
                length_dip,
                ..
            } if offset_dip == 240.0 && length_dip == 300.0
        ));
        let mut edit = Edit::new(probe.identity.clone(), std::slice::from_ref(&start_island));
        edit.preview(change).expect("preview left resize");
        let committed = edit.layout(&probe).expect("valid left resize").islands[0].span;
        assert_eq!(
            committed,
            Span {
                start: 400,
                end: 700
            }
        );

        // 超过最小宽度时夹取并保持右边缘锁定。
        let (clamped_change, clamped_len) = build_resize_change(
            "main",
            start_orig,
            Some(&start_island),
            Some(render::EditEdge::Left),
            350,
            1.0,
            &probe,
        );
        assert_eq!(clamped_len, 104.0);
        let mut clamped_edit =
            Edit::new(probe.identity.clone(), std::slice::from_ref(&start_island));
        clamped_edit
            .preview(clamped_change)
            .expect("preview clamped left resize");
        let clamped_span = clamped_edit
            .layout(&probe)
            .expect("valid clamped left resize")
            .islands[0]
            .span;
        assert_eq!(
            clamped_span,
            Span {
                start: 596,
                end: 700
            }
        );
        let committed_islands = clamped_edit.commit(&probe).expect("commit clamped");
        let saved = convert_islands_to_layout(&committed_islands, &prefs, "primary", Some(&probe))
            .expect("saved layout");
        assert_eq!(saved.validate(None), Ok(()));
        let LayoutSurface::Taskbar { islands } = &saved.surface else {
            unreachable!()
        };
        assert_eq!(islands[0].offset_dip, 436);

        // End 对齐：右边缘拖拽使用 MoveAndResize 锁定左边缘；左边缘拖拽使用 Resize 锁定右边缘。
        let mut end_island = start_island.clone();
        end_island.anchor = Anchor::Tray;
        end_island.edge_align = EdgeAlign::End;
        end_island.offset_dip = 0.0;
        let end_orig = Span {
            start: 1300,
            end: 1700,
        };
        let (end_right_change, _) = build_resize_change(
            "main",
            end_orig,
            Some(&end_island),
            Some(render::EditEdge::Right),
            -100,
            1.0,
            &probe,
        );
        let mut end_edit = Edit::new(probe.identity.clone(), std::slice::from_ref(&end_island));
        end_edit.preview(end_right_change).expect("preview");
        assert_eq!(
            solve(&probe, end_edit.islands()).unwrap().islands[0].span,
            Span {
                start: 1300,
                end: 1600
            }
        );
        let (end_left_change, _) = build_resize_change(
            "main",
            end_orig,
            Some(&end_island),
            Some(render::EditEdge::Left),
            100,
            1.0,
            &probe,
        );
        assert!(matches!(
            end_left_change,
            Change::Resize {
                length_dip: 300.0,
                ..
            }
        ));
        let mut end_left_edit =
            Edit::new(probe.identity.clone(), std::slice::from_ref(&end_island));
        end_left_edit.preview(end_left_change).expect("preview");
        assert_eq!(
            solve(&probe, end_left_edit.islands()).unwrap().islands[0].span,
            Span {
                start: 1400,
                end: 1700
            }
        );

        // Center 对齐：左右调宽均使用 MoveAndResize 保持对侧边缘不变。
        let mut center_island = start_island;
        center_island.anchor = Anchor::Buttons;
        center_island.edge_align = EdgeAlign::Center;
        center_island.offset_dip = 0.0;
        let center_orig = Span {
            start: 760,
            end: 1160,
        };
        let (center_left, _) = build_resize_change(
            "main",
            center_orig,
            Some(&center_island),
            Some(render::EditEdge::Left),
            100,
            1.0,
            &probe,
        );
        let mut center_edit =
            Edit::new(probe.identity.clone(), std::slice::from_ref(&center_island));
        center_edit.preview(center_left).expect("preview");
        assert_eq!(
            solve(&probe, center_edit.islands()).unwrap().islands[0].span,
            Span {
                start: 860,
                end: 1160
            }
        );
        let (center_right, _) = build_resize_change(
            "main",
            center_orig,
            Some(&center_island),
            Some(render::EditEdge::Right),
            -100,
            1.0,
            &probe,
        );
        let mut center_right_edit = Edit::new(probe.identity.clone(), &[center_island]);
        center_right_edit.preview(center_right).expect("preview");
        assert_eq!(
            solve(&probe, center_right_edit.islands()).unwrap().islands[0].span,
            Span {
                start: 760,
                end: 1060
            }
        );
    }

    #[test]
    fn convert_islands_persists_member_reorder_and_idle_state_independently() {
        let mut prefs = preferences::Preferences::default();
        let mut layout = prefs.effective_taskbar_layout("primary");
        let LayoutSurface::Taskbar { islands } = &mut layout.surface else {
            unreachable!()
        };
        if let Some(m) = islands[0]
            .blocks
            .iter_mut()
            .find(|b| b.unit == Unit::Metrics)
        {
            m.visible = true;
        }
        prefs = prefs.with_taskbar_layout("primary", Some(layout));

        let mut side = None;
        let mut unified_islands =
            prefs.taskbar_islands_with_probe_stateful("primary", None, &mut side);
        // 交换成员顺序，验证落盘到统一布局后顺序生效。
        unified_islands[0].members.reverse();
        let saved =
            convert_islands_to_layout_with_side(&unified_islands, &prefs, "primary", None, None)
                .expect("valid reordered layout");
        assert_eq!(saved.validate(None), Ok(()));
        let LayoutSurface::Taskbar { islands } = &saved.surface else {
            unreachable!()
        };
        let visible_units: Vec<Unit> = islands[0]
            .blocks
            .iter()
            .filter(|b| b.visible)
            .map(|b| b.unit)
            .collect();
        assert_eq!(visible_units.first().copied(), Some(Unit::QuickLaunch));
    }

    #[test]
    fn detach_round_trip_persists_independent_island_without_snapping_back() {
        let mut prefs = preferences::Preferences::default();
        prefs.metrics.enabled = true;
        prefs.metrics.show_in_taskbar = true;
        let mut merged = prefs.taskbar_layout("primary");
        if let LayoutSurface::Taskbar { islands } = &mut merged.surface {
            islands[0].blocks.push(test_block(Unit::Metrics));
        }
        prefs = prefs.with_taskbar_layout("primary", Some(merged));
        let probe = af_taskbar::Probe {
            identity: af_taskbar::Identity {
                hwnd: 1,
                generation: 1,
                dpi: 96,
                length_px: 1920,
                thickness_px: 48,
                vertical: false,
            },
            at_ms: 0,
            occupied: vec![
                Span { start: 0, end: 48 },
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            anchors: std::collections::BTreeMap::from([
                (Anchor::Start, 0),
                (Anchor::Widgets, 48),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ]),
            anchor_spans: std::collections::BTreeMap::new(),
            alignment: Some(af_taskbar::Alignment::Centered),
        };
        let mut side = None;
        let initial = prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side);
        assert_eq!(initial.len(), 1);
        assert!(initial[0].members.iter().any(|m| m == "metrics"));

        let mut edit = Edit::new(probe.identity.clone(), &initial);
        let clamped = compute_clamped_hud_and_change(
            &mut edit,
            &probe,
            "main",
            Change::Detach {
                member: "metrics".into(),
                id: "detached-metrics".into(),
                offset_dip: 1400.0,
            },
            Some("metrics"),
            Some("detached-metrics"),
            false,
            false,
            TaskbarPlacementMode::Auto,
            0.0,
            1.0,
        )
        .expect("clamped detach preview");
        assert_eq!(clamped.hud_text, "松开拆分为独立岛");
        let clamped_change = clamped.clamped_change.expect("clamped detach change");
        edit.preview(clamped_change).expect("apply clamped detach");
        let committed = edit.commit(&probe).expect("commit detach");
        assert_eq!(committed.len(), 2);

        let saved_layout =
            convert_islands_to_layout_with_side(&committed, &prefs, "primary", Some(&probe), side)
                .expect("convert detached layout");
        assert_eq!(saved_layout.validate(None), Ok(()));
        let json = serde_json::to_string(&saved_layout).expect("serialize layout");
        let reloaded_layout: ComponentLayout =
            serde_json::from_str(&json).expect("deserialize layout");
        prefs = prefs.with_taskbar_layout("primary", Some(reloaded_layout));

        let mut side_reload = None;
        let reloaded_islands =
            prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side_reload);
        assert_eq!(reloaded_islands.len(), 2);
        let main = reloaded_islands.iter().find(|i| i.id == "main").unwrap();
        let detached = reloaded_islands
            .iter()
            .find(|i| i.id == "detached-metrics")
            .expect("detached island persisted");
        assert!(!main.members.iter().any(|m| m == "metrics"));
        assert_eq!(detached.members, vec!["metrics".to_owned()]);
        assert_eq!(detached.edge_align, EdgeAlign::Start);

        let solved = af_taskbar::solve(&probe, &reloaded_islands).expect("solve reloaded islands");
        assert!(solved.hidden.is_empty());
        assert_eq!(solved.islands.len(), 2);
        let placed = solved
            .islands
            .iter()
            .find(|i| i.id == "detached-metrics")
            .unwrap();
        assert!(placed.span.start >= 1300 && placed.span.end <= 1700);
    }

    #[test]
    fn manual_merge_timer_into_main_is_respected_after_reload() {
        let mut prefs = preferences::Preferences::default();
        prefs.timer.enabled = true;
        prefs.timer.show_in_taskbar = true;
        let probe = af_taskbar::Probe {
            identity: af_taskbar::Identity {
                hwnd: 1,
                generation: 1,
                dpi: 96,
                length_px: 1920,
                thickness_px: 48,
                vertical: false,
            },
            at_ms: 0,
            occupied: vec![
                Span { start: 0, end: 48 },
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            anchors: std::collections::BTreeMap::from([
                (Anchor::Start, 0),
                (Anchor::Widgets, 48),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ]),
            anchor_spans: std::collections::BTreeMap::new(),
            alignment: Some(af_taskbar::Alignment::Centered),
        };
        let mut side = None;
        let initial = prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side);
        assert_eq!(initial.len(), 2);
        assert!(initial.iter().any(|i| i.id == "timer"));

        let mut edit = Edit::new(probe.identity.clone(), &initial);
        edit.preview(Change::Merge {
            id: "timer".into(),
            index: 1,
        })
        .expect("merge timer");
        let merged = edit.commit(&probe).expect("commit merge");
        assert_eq!(merged.len(), 1);
        assert!(merged[0].members.iter().any(|m| m == "timer"));

        let saved_layout =
            convert_islands_to_layout_with_side(&merged, &prefs, "primary", Some(&probe), side)
                .expect("convert merged layout");
        let json = serde_json::to_string(&saved_layout).expect("serialize merged layout");
        let reloaded_layout: ComponentLayout =
            serde_json::from_str(&json).expect("deserialize merged layout");
        prefs = prefs.with_taskbar_layout("primary", Some(reloaded_layout));

        let mut side_reload = None;
        let reloaded_islands =
            prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side_reload);
        assert_eq!(reloaded_islands.len(), 1);
        assert_eq!(reloaded_islands[0].id, "main");
        assert!(reloaded_islands[0].members.iter().any(|m| m == "timer"));
    }

    fn test_song() -> media::Song {
        media::Song::new(
            "inst",
            1,
            &af_contract::media::MediaSession {
                key: "k-reorder".into(),
                source_id: "cloudmusic.exe".into(),
                generation: 1,
                playback: af_contract::media::Playback::Playing,
                track: Some(af_contract::media::Track {
                    title: "Song Title".into(),
                    artist: "Artist Name".into(),
                    album: String::new(),
                    artwork_available: false,
                    is_video: false,
                    source_track_id: None,
                    netease_metadata_origin: None,
                }),
                timeline: None,
                commands: vec![MediaAction::Previous, MediaAction::Pause, MediaAction::Next],
            },
        )
    }

    fn test_block(unit: Unit) -> Block {
        Block {
            unit,
            visible: true,
            steps: unit.spec().bounds(Mode::Taskbar).unwrap().default,
        }
    }

    fn member_names(units: &[Unit]) -> Vec<String> {
        units
            .iter()
            .map(|u| match u {
                Unit::Cover => "cover",
                Unit::TrackText => "track_text",
                Unit::Lyrics => "lyrics",
                Unit::Spectrum => "spectrum",
                Unit::Metrics => "metrics",
                Unit::Timer => "timer",
                Unit::Playback => "playback",
                Unit::QuickLaunch => "quick_launch",
                _ => "unknown",
            })
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn physical_slot_insertion_uses_real_bounds_and_centers_not_equal_width() {
        let song = test_song();
        let units = [Unit::Cover, Unit::TrackText, Unit::Spectrum, Unit::Metrics];
        let blocks: Vec<Block> = units.iter().copied().map(test_block).collect();
        let comp = controls::Composition::new(&blocks, true);
        let main_slot = crate::presentation::Rect {
            x: 100,
            y: 0,
            w: 420,
            h: 40,
        };
        let options = controls::FrameOptions {
            spectrum_pref_dip: 80.0,
            spectrum_min_dip: 44.0,
            metrics_pref_dip: 60.0,
            metrics_min_dip: 40.0,
            ..Default::default()
        };
        let frame =
            controls::Frame::new_with_options(main_slot, false, 96, Some(&song), &comp, options)
                .expect("non-equal-width frame");
        let cover = frame.cover.expect("cover");
        let text = frame.text.expect("text");
        let spectrum = frame.spectrum.expect("spectrum");
        let metrics = frame.metrics.expect("metrics");
        assert_eq!(cover.w, 40);
        assert!(text.w > 160);
        assert_eq!(spectrum.w, 80);
        assert_eq!(metrics.w, 60);

        let members = member_names(&units);
        let slots = collect_physical_slots(&frame, &members, false);
        assert_eq!(slots.len(), 4);
        let main_span = Span {
            start: main_slot.x,
            end: main_slot.x + main_slot.w,
        };

        // Cover 左半区 -> 首槽左边缘
        assert_eq!(
            compute_slot_insertion(&slots, main_span, cover.x + 4, members.len()),
            (0, cover.x)
        );
        // Cover 右半区 -> Cover 与 Text 间隙正中（旧均分公式会错判为 index 0 / 100px）
        let cover_right_pos = cover.x + cover.w / 2 + 4;
        let cover_text_gap = (cover.x + cover.w + text.x) / 2;
        let equal_width_idx = ((cover_right_pos - main_span.start) as usize * members.len()
            / main_span.len() as usize)
            .min(members.len());
        let equal_width_px =
            main_span.start + main_span.len() * equal_width_idx as i32 / members.len() as i32;
        let (idx, line_px) =
            compute_slot_insertion(&slots, main_span, cover_right_pos, members.len());
        assert_eq!((idx, line_px), (1, cover_text_gap));
        assert_ne!(line_px, equal_width_px);

        // Text 右半区 -> Text 与 Spectrum 间隙正中（旧均分公式会大幅左偏）
        let text_right_pos = text.x + text.w - 16;
        let text_spec_gap = (text.x + text.w + spectrum.x) / 2;
        let eq_text_idx = ((text_right_pos - main_span.start) as usize * members.len()
            / main_span.len() as usize)
            .min(members.len());
        let eq_text_px =
            main_span.start + main_span.len() * eq_text_idx as i32 / members.len() as i32;
        let (idx, line_px) =
            compute_slot_insertion(&slots, main_span, text_right_pos, members.len());
        assert_eq!((idx, line_px), (2, text_spec_gap));
        assert_ne!(line_px, eq_text_px);

        // Spectrum 左半区 -> Text/Spectrum 间隙正中；右半区 -> Spectrum/Metrics 间隙正中
        assert_eq!(
            compute_slot_insertion(&slots, main_span, spectrum.x + 8, members.len()),
            (2, text_spec_gap)
        );
        let spec_metrics_gap = (spectrum.x + spectrum.w + metrics.x) / 2;
        assert_eq!(
            compute_slot_insertion(
                &slots,
                main_span,
                spectrum.x + spectrum.w - 8,
                members.len()
            ),
            (3, spec_metrics_gap)
        );

        // Metrics 右半区 -> 末槽右边缘（钳制于 main_span.end - 2）
        let clamped_end = (metrics.x + metrics.w).clamp(main_span.start, main_span.end - 2);
        assert_eq!(
            compute_slot_insertion(&slots, main_span, metrics.x + metrics.w - 4, members.len()),
            (4, clamped_end)
        );
    }

    #[test]
    fn shared_text_lyrics_slot_merges_and_reorders_together_without_tearing() {
        let song = test_song();
        let units = [Unit::Cover, Unit::TrackText, Unit::Lyrics, Unit::Spectrum];
        let blocks: Vec<Block> = units.iter().copied().map(test_block).collect();
        let comp = controls::Composition::new(&blocks, true);
        let main_slot = crate::presentation::Rect {
            x: 0,
            y: 0,
            w: 360,
            h: 40,
        };
        let frame = controls::Frame::new_with_options(
            main_slot,
            false,
            96,
            Some(&song),
            &comp,
            controls::FrameOptions::default(),
        )
        .expect("shared text/lyrics frame");
        assert_eq!(frame.text, frame.lyrics);

        let base_members = member_names(&units);
        let slots = collect_physical_slots(&frame, &base_members, false);
        assert_eq!(slots.len(), 3);
        assert_eq!(slots[0].members, vec!["cover".to_owned()]);
        assert_eq!(slots[0].first_member_idx, 0);
        assert_eq!(slots[0].last_member_idx, 0);
        assert_eq!(
            slots[1].members,
            vec!["track_text".to_owned(), "lyrics".to_owned()]
        );
        assert_eq!(slots[1].first_member_idx, 1);
        assert_eq!(slots[1].last_member_idx, 2);
        assert_eq!(slots[2].members, vec!["spectrum".to_owned()]);
        assert_eq!(slots[2].first_member_idx, 3);
        assert_eq!(slots[2].last_member_idx, 3);

        // 拖 track_text 到 spectrum 之后：整个共享组协同后移
        let mut moved_by_text = base_members.clone();
        assert!(apply_member_reorder(
            &mut moved_by_text,
            "track_text",
            4,
            &slots
        ));
        assert_eq!(
            moved_by_text,
            vec!["cover", "spectrum", "track_text", "lyrics"]
        );

        // 拖 lyrics 到 spectrum 之后：结果与拖 track_text 完全一致，无撕裂
        let mut moved_by_lyrics = base_members.clone();
        assert!(apply_member_reorder(
            &mut moved_by_lyrics,
            "lyrics",
            4,
            &slots
        ));
        assert_eq!(moved_by_lyrics, moved_by_text);

        // 拖 lyrics 到 cover 之前：共享组整体前置
        let mut moved_front = base_members.clone();
        assert!(apply_member_reorder(&mut moved_front, "lyrics", 0, &slots));
        assert_eq!(
            moved_front,
            vec!["track_text", "lyrics", "cover", "spectrum"]
        );

        // 拖 spectrum 到 cover 之前
        let mut spectrum_front = base_members.clone();
        assert!(apply_member_reorder(
            &mut spectrum_front,
            "spectrum",
            0,
            &slots
        ));
        assert_eq!(
            spectrum_front,
            vec!["spectrum", "cover", "track_text", "lyrics"]
        );

        // 拖到共享槽位自身左右边缘均不产生无效变更或回弹
        let mut noop_left = base_members.clone();
        assert!(!apply_member_reorder(
            &mut noop_left,
            "track_text",
            1,
            &slots
        ));
        assert_eq!(noop_left, base_members);
        let mut noop_right = base_members.clone();
        assert!(!apply_member_reorder(&mut noop_right, "lyrics", 3, &slots));
        assert_eq!(noop_right, base_members);

        // 重建 Frame 验证 spectrum 位于共享槽位之前且 text/lyrics 仍重合
        let reordered_blocks = vec![
            test_block(Unit::Cover),
            test_block(Unit::Spectrum),
            test_block(Unit::TrackText),
            test_block(Unit::Lyrics),
        ];
        let rebuilt_comp = controls::Composition::new(&reordered_blocks, true);
        let rebuilt = controls::Frame::new_with_options(
            main_slot,
            false,
            96,
            Some(&song),
            &rebuilt_comp,
            controls::FrameOptions::default(),
        )
        .expect("rebuilt shared frame");
        assert_eq!(rebuilt.text, rebuilt.lyrics);
        assert!(rebuilt.spectrum.unwrap().x < rebuilt.text.unwrap().x);
    }

    #[test]
    fn hidden_playback_block_does_not_shift_physical_insertion_lines() {
        let song = test_song();
        let units = [Unit::Cover, Unit::Playback, Unit::TrackText, Unit::Spectrum];
        let blocks: Vec<Block> = units.iter().copied().map(test_block).collect();
        let comp = controls::Composition::new(&blocks, true);
        let main_slot = crate::presentation::Rect {
            x: 50,
            y: 0,
            w: 360,
            h: 40,
        };
        let hidden_opts = controls::FrameOptions {
            hide_playback_buttons: true,
            ..Default::default()
        };
        let frame = controls::Frame::new_with_options(
            main_slot,
            false,
            96,
            Some(&song),
            &comp,
            hidden_opts,
        )
        .expect("frame with hidden playback");
        assert!(frame.member_rect("playback").is_none());

        let cover = frame.cover.expect("cover");
        let text = frame.text.expect("text");
        let spectrum = frame.spectrum.expect("spectrum");
        let members = member_names(&units);
        let slots = collect_physical_slots(&frame, &members, false);
        assert_eq!(slots.len(), 3);
        assert_eq!(slots[0].first_member_idx, 0);
        assert_eq!(slots[1].first_member_idx, 2);
        assert_eq!(slots[2].first_member_idx, 3);

        let main_span = Span {
            start: main_slot.x,
            end: main_slot.x + main_slot.w,
        };
        assert_eq!(
            compute_slot_insertion(&slots, main_span, cover.x + 4, members.len()),
            (0, cover.x)
        );
        let cover_text_gap = (cover.x + cover.w + text.x) / 2;
        assert_eq!(
            compute_slot_insertion(&slots, main_span, cover.x + cover.w - 4, members.len()),
            (2, cover_text_gap)
        );
        let text_spec_gap = (text.x + text.w + spectrum.x) / 2;
        assert_eq!(
            compute_slot_insertion(&slots, main_span, spectrum.x + 4, members.len()),
            (3, text_spec_gap)
        );
        let clamped_end = (spectrum.x + spectrum.w).clamp(main_span.start, main_span.end - 2);
        assert_eq!(
            compute_slot_insertion(
                &slots,
                main_span,
                spectrum.x + spectrum.w - 4,
                members.len()
            ),
            (4, clamped_end)
        );

        let mut reordered = members.clone();
        assert!(apply_member_reorder(&mut reordered, "spectrum", 2, &slots));
        assert_eq!(
            reordered,
            vec!["cover", "playback", "spectrum", "track_text"]
        );

        // hit_real_main_member 对隐藏 playback 返回 None，对可见 playback / quick_launch 正常命中
        let mut live = LiveHost::default();
        live.visible = Some(controls::Visible::new(
            frame,
            comp,
            Some(Arc::new(song.clone())),
            None,
            1,
        ));
        assert_eq!(
            hit_real_main_member(
                Some(&live),
                POINT {
                    x: cover.x + 2,
                    y: cover.y + 2
                },
                &members,
            ),
            Some("cover".to_owned())
        );
        assert_eq!(
            hit_real_main_member(
                Some(&live),
                POINT {
                    x: text.x + 4,
                    y: text.y + 4,
                },
                &["playback".to_owned()],
            ),
            None
        );

        let vis_comp = controls::Composition::new(&blocks, true);
        let vis_frame = controls::Frame::new_with_options(
            main_slot,
            false,
            96,
            Some(&song),
            &vis_comp,
            controls::FrameOptions::default(),
        )
        .expect("frame with visible playback");
        let pb_rect = vis_frame.member_rect("playback").expect("visible playback");
        live.visible = Some(controls::Visible::new(
            vis_frame,
            vis_comp,
            Some(Arc::new(song)),
            None,
            1,
        ));
        assert_eq!(
            hit_real_main_member(
                Some(&live),
                POINT {
                    x: pb_rect.x + pb_rect.w / 2,
                    y: pb_rect.y + pb_rect.h / 2,
                },
                &members,
            ),
            Some("playback".to_owned())
        );

        let ql_blocks = vec![test_block(Unit::QuickLaunch)];
        let ql_comp = controls::Composition::new(&ql_blocks, false);
        let ql_frame = controls::Frame::new_with_options(
            main_slot,
            false,
            96,
            None,
            &ql_comp,
            controls::FrameOptions::default(),
        )
        .expect("frame with quick launch");
        let ql_rect = ql_frame
            .member_rect("quick_launch")
            .expect("visible quick launch");
        live.visible = Some(controls::Visible::new(ql_frame, ql_comp, None, None, 1));
        assert_eq!(
            hit_real_main_member(
                Some(&live),
                POINT {
                    x: ql_rect.x + ql_rect.w / 2,
                    y: ql_rect.y + ql_rect.h / 2,
                },
                &["quick_launch".to_owned()],
            ),
            Some("quick_launch".to_owned())
        );
    }

    #[test]
    fn reorder_persists_and_rebuilds_frame_in_exact_order_horizontal_and_vertical() {
        let song = test_song();
        let initial_units = [Unit::Cover, Unit::TrackText, Unit::Spectrum, Unit::Metrics];
        let cases = [
            (
                false,
                96_u32,
                1920_i32,
                48_i32,
                crate::presentation::Rect {
                    x: 200,
                    y: 0,
                    w: 460,
                    h: 48,
                },
            ),
            (
                true,
                144_u32,
                1620_i32,
                72_i32,
                crate::presentation::Rect {
                    x: 0,
                    y: 120,
                    w: 72,
                    h: 720,
                },
            ),
        ];
        for (vertical, dpi, length_px, thickness_px, slot) in cases {
            let layout = ComponentLayout {
                preset: PresetId::MediaBar,
                edited: true,
                surface: LayoutSurface::Taskbar {
                    islands: vec![af_components::Island {
                        id: "main".into(),
                        anchor: Anchor::Widgets,
                        offset_dip: 0,
                        priority: 0,
                        width: af_taskbar::Width::Fixed,
                        blocks: initial_units.iter().copied().map(test_block).collect(),
                    }],
                },
            };
            assert_eq!(layout.validate(None), Ok(()));
            let mut prefs =
                preferences::Preferences::default().with_taskbar_layout("primary", Some(layout));
            prefs.metrics.enabled = true;
            prefs.metrics.show_in_taskbar = true;
            let probe = af_taskbar::Probe {
                identity: af_taskbar::Identity {
                    hwnd: 1,
                    generation: 1,
                    dpi,
                    length_px,
                    thickness_px,
                    vertical,
                },
                at_ms: 0,
                occupied: vec![
                    Span { start: 0, end: 64 },
                    Span {
                        start: length_px - 160,
                        end: length_px,
                    },
                ],
                anchors: [
                    (Anchor::Start, 0),
                    (Anchor::Widgets, 64),
                    (Anchor::Buttons, length_px / 2),
                    (Anchor::Tray, length_px - 160),
                ]
                .into(),
                anchor_spans: Default::default(),
                alignment: Some(af_taskbar::Alignment::Centered),
            };
            let mut islands = prefs.taskbar_islands_with_probe("primary", Some(&probe));
            assert_eq!(islands.len(), 1);
            assert_eq!(islands[0].members, member_names(&initial_units));

            let init_blocks: Vec<Block> = initial_units.iter().copied().map(test_block).collect();
            let init_comp = controls::Composition::new(&init_blocks, true);
            let options = controls::FrameOptions {
                spectrum_pref_dip: 80.0,
                spectrum_min_dip: 44.0,
                metrics_pref_dip: 60.0,
                metrics_min_dip: 40.0,
                ..Default::default()
            };
            let init_frame = controls::Frame::new_with_options(
                slot,
                vertical,
                dpi,
                Some(&song),
                &init_comp,
                options,
            )
            .expect("initial frame");
            let slots = collect_physical_slots(&init_frame, &islands[0].members, vertical);
            assert_eq!(slots.len(), 4);

            let main_span = if vertical {
                Span {
                    start: slot.y,
                    end: slot.y + slot.h,
                }
            } else {
                Span {
                    start: slot.x,
                    end: slot.x + slot.w,
                }
            };
            let (target_idx, line_px) = compute_slot_insertion(
                &slots,
                main_span,
                slots[0].start + 1,
                islands[0].members.len(),
            );
            assert_eq!(target_idx, 0);
            assert_eq!(line_px, slots[0].start);
            assert!(apply_member_reorder(
                &mut islands[0].members,
                "metrics",
                target_idx,
                &slots
            ));
            assert_eq!(
                islands[0].members,
                vec!["metrics", "cover", "track_text", "spectrum"]
            );

            let saved = convert_islands_to_layout(&islands, &prefs, "primary", Some(&probe))
                .expect("persisted layout");
            assert_eq!(saved.validate(None), Ok(()));
            let LayoutSurface::Taskbar {
                islands: saved_islands,
            } = &saved.surface
            else {
                unreachable!()
            };
            let persisted_blocks: Vec<Block> = saved_islands[0]
                .blocks
                .iter()
                .filter(|b| b.visible)
                .copied()
                .collect();
            let persisted_units: Vec<Unit> = persisted_blocks.iter().map(|b| b.unit).collect();
            assert_eq!(
                persisted_units,
                vec![Unit::Metrics, Unit::Cover, Unit::TrackText, Unit::Spectrum]
            );

            let rebuilt_comp = controls::Composition::new(&persisted_blocks, true);
            let rebuilt = controls::Frame::new_with_options(
                slot,
                vertical,
                dpi,
                Some(&song),
                &rebuilt_comp,
                options,
            )
            .expect("rebuilt frame");
            let axis_start = |r: crate::presentation::Rect| if vertical { r.y } else { r.x };
            let m = axis_start(rebuilt.metrics.expect("metrics"));
            let c = axis_start(rebuilt.cover.expect("cover"));
            let t = axis_start(rebuilt.text.expect("text"));
            let s = axis_start(rebuilt.spectrum.expect("spectrum"));
            assert!(
                m < c && c < t && t < s,
                "expected metrics < cover < track_text < spectrum (vertical={vertical}): m={m}, c={c}, t={t}, s={s}"
            );
        }
    }

    #[test]
    fn right_click_routes_merged_and_detached_islands_to_plugin_specific_menus() {
        // 即使手动合并入 "main" 岛，命中区域仍优先直达对应区域/插件菜单与编辑目标。
        assert_eq!(
            resolve_taskbar_context_target(Some("main"), controls::HitZone::Metrics),
            (menu::Panel::Metrics, menu::EditTarget::TaskbarMetrics)
        );
        assert_eq!(
            resolve_taskbar_context_target(Some("main"), controls::HitZone::Timer),
            (menu::Panel::Timer, menu::EditTarget::TaskbarTimer)
        );
        assert_eq!(
            resolve_taskbar_context_target(Some("main"), controls::HitZone::Spectrum),
            (menu::Panel::MediaSpectrum, menu::EditTarget::Taskbar)
        );
        assert_eq!(
            resolve_taskbar_context_target(Some("main"), controls::HitZone::Lyrics),
            (menu::Panel::MediaLyrics, menu::EditTarget::Taskbar)
        );
        assert_eq!(
            resolve_taskbar_context_target(Some("main"), controls::HitZone::Text),
            (menu::Panel::MediaGeneral, menu::EditTarget::Taskbar)
        );
        assert_eq!(
            resolve_taskbar_context_target(Some("main"), controls::HitZone::Cover),
            (menu::Panel::MediaGeneral, menu::EditTarget::Taskbar)
        );
        // 独立岛上命中空白区时按岛 ID 路由。
        assert_eq!(
            resolve_taskbar_context_target(Some("metrics"), controls::HitZone::Body),
            (menu::Panel::Metrics, menu::EditTarget::TaskbarMetrics)
        );
        assert_eq!(
            resolve_taskbar_context_target(Some("detached-metrics"), controls::HitZone::None),
            (menu::Panel::Metrics, menu::EditTarget::TaskbarMetrics)
        );
        assert_eq!(
            resolve_taskbar_context_target(Some("timer"), controls::HitZone::Body),
            (menu::Panel::Timer, menu::EditTarget::TaskbarTimer)
        );
        assert_eq!(
            resolve_taskbar_context_target(Some("detached-timer"), controls::HitZone::None),
            (menu::Panel::Timer, menu::EditTarget::TaskbarTimer)
        );
    }
}
