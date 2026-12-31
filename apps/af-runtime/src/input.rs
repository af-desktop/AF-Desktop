//! 共享鼠标手势仲裁。平台线程传入命中和时间，路由只输出意图。

#[cfg(windows)]
pub(crate) mod live;
mod presses;
#[cfg(windows)]
pub(crate) mod raw;

use af_contract::input::{
    Bindings, Button, ClickAction, Event, Input, Intent, MenuAnchor, Modifier, Modifiers, Point,
    Rect, Surface, WheelAction,
};
use presses::Presses;

pub struct Router {
    bindings: Bindings,
    generation: Option<u64>,
    active: bool,
    left: Presses,
    right: Presses,
    last_skip_wheel_ms: Option<u64>,
    in_flight_skip: Option<u64>,
    next_ticket: u64,
}

impl Router {
    pub fn new(bindings: Bindings) -> Self {
        Self {
            bindings,
            generation: None,
            active: false,
            left: Presses::default(),
            right: Presses::default(),
            last_skip_wheel_ms: None,
            in_flight_skip: None,
            next_ticket: 1,
        }
    }

    /// 在当前注册代际内处理鼠标事件。目标已变或未注册时丢弃事件。
    pub fn apply(&mut self, input: Input) -> Option<Intent> {
        if matches!(input.event, Event::Start) {
            if self
                .generation
                .is_none_or(|generation| generation < input.generation)
            {
                self.reset();
                self.generation = Some(input.generation);
                self.active = true;
            }
            return None;
        }
        if !self.active || self.generation != Some(input.generation) {
            return None;
        }
        match input.event {
            Event::Start => None,
            Event::Stop => {
                self.active = false;
                self.reset();
                None
            }
            Event::Button { button, down, tick } => {
                self.presses(button).transition(down, tick);
                None
            }
            Event::DragCompleted { button, tick } => {
                self.presses(button).mark_gesture(tick);
                None
            }
            Event::Wheel {
                tick,
                at_ms,
                delta,
                hit,
                current_hit,
                modifiers,
            } if Some(hit) == current_hit => self.wheel(hit.surface, tick, at_ms, delta, modifiers),
            Event::Click {
                button,
                tick,
                press_start,
                hit,
                current_hit,
                cursor,
                bounds,
            } if Some(hit) == current_hit => {
                if self.presses(button).consume(tick, press_start) {
                    Some(Intent::ConsumeClick)
                } else {
                    self.click(hit.surface, button, cursor, bounds)
                }
            }
            Event::SkipCompleted { ticket } => {
                if self.in_flight_skip == Some(ticket) {
                    self.in_flight_skip = None;
                }
                None
            }
            Event::MenuOutsidePress { bounds, pointer }
                if bounds.valid() && !bounds.contains(pointer) =>
            {
                Some(Intent::DismissMenu {
                    restore_focus: false,
                })
            }
            Event::MenuDeactivated => Some(Intent::DismissMenu {
                restore_focus: false,
            }),
            Event::MenuEscape => Some(Intent::DismissMenu {
                restore_focus: true,
            }),
            _ => None,
        }
    }

    fn reset(&mut self) {
        self.left = Presses::default();
        self.right = Presses::default();
        self.last_skip_wheel_ms = None;
        self.in_flight_skip = None;
    }

    fn presses(&mut self, button: Button) -> &mut Presses {
        match button {
            Button::Left => &mut self.left,
            Button::Right => &mut self.right,
        }
    }

    fn wheel(
        &mut self,
        surface: Surface,
        tick: u32,
        at_ms: u64,
        delta: i32,
        modifiers: Modifiers,
    ) -> Option<Intent> {
        use WheelAction::*;
        use af_audio::device::Direction;
        if delta == 0 {
            return None;
        }
        let shared = match surface {
            Surface::Artwork | Surface::Text => Some(self.bindings.media),
            Surface::Tray => Some(self.bindings.tray),
            _ => None,
        };
        let (chord, button) = match self.bindings.modifier {
            Modifier::Shift => (modifiers.shift, None),
            Modifier::LeftMouseButton => (modifiers.left, Some(Button::Left)),
            Modifier::RightMouseButton => (modifiers.right, Some(Button::Right)),
        };
        let action = shared.map_or_else(
            || match surface {
                Surface::ApplicationVolume => CurrentApplicationVolume,
                Surface::InputDevice => InputDevice,
                Surface::OutputDevice => OutputDevice,
                _ => Disabled,
            },
            |bindings| {
                if chord {
                    bindings.chord
                } else {
                    bindings.primary
                }
            },
        );
        if shared.is_some()
            && chord
            && !matches!(action, Disabled)
            && let Some(button) = button
        {
            self.presses(button).mark_gesture(tick);
        }
        let steps = delta.unsigned_abs().div_ceil(120) as i32 * delta.signum();
        match action {
            Disabled => None,
            PreviousNext => self.skip(at_ms, steps > 0),
            SwitchMediaSource => Some(Intent::CycleSource { steps: -steps }),
            CurrentApplicationVolume => Some(Intent::AdjustVolume { steps }),
            InputDevice => Some(Intent::CycleDevice {
                direction: Direction::Input,
                steps: -steps,
            }),
            OutputDevice => Some(Intent::CycleDevice {
                direction: Direction::Output,
                steps: -steps,
            }),
        }
    }

    fn skip(&mut self, at_ms: u64, previous: bool) -> Option<Intent> {
        let quiet = self
            .last_skip_wheel_ms
            .is_none_or(|last| at_ms.saturating_sub(last) >= 500);
        self.last_skip_wheel_ms = Some(
            self.last_skip_wheel_ms
                .map_or(at_ms, |last| last.max(at_ms)),
        );
        if !quiet || self.in_flight_skip.is_some() {
            return None;
        }
        let ticket = self.next_ticket;
        self.next_ticket = self.next_ticket.checked_add(1)?;
        self.in_flight_skip = Some(ticket);
        Some(Intent::Skip { previous, ticket })
    }

    fn click(
        &self,
        surface: Surface,
        button: Button,
        cursor: Point,
        bounds: Option<Rect>,
    ) -> Option<Intent> {
        use ClickAction::*;
        let action = match (button, surface) {
            (_, Surface::Passive) => Disabled,
            (Button::Right, _) => ContextMenu,
            (Button::Left, Surface::Artwork) => self.bindings.artwork_click,
            (Button::Left, Surface::Text) => self.bindings.text_click,
            (Button::Left, Surface::Tray) => self.bindings.tray_click,
            (Button::Left, Surface::ApplicationVolume) => ApplicationVolume,
            (Button::Left, Surface::InputDevice) => InputDevice,
            (Button::Left, Surface::OutputDevice) => OutputDevice,
            (Button::Left, Surface::QuickLaunch) => QuickLaunch,
        };
        match action {
            Disabled => None,
            AudioControl | ContextMenu | ApplicationVolume | InputDevice | OutputDevice => {
                let use_bounds = surface == Surface::Tray || matches!(button, Button::Left);
                let anchor = match bounds.filter(|rect| use_bounds && rect.valid()) {
                    Some(rect) => MenuAnchor::Bounds { rect },
                    None => MenuAnchor::Pointer { point: cursor },
                };
                Some(Intent::OpenMenu { action, anchor })
            }
            _ => Some(Intent::Activate { action }),
        }
    }
}
