use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Modifier {
    Shift,
    LeftMouseButton,
    RightMouseButton,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Modifiers {
    pub shift: bool,
    pub left: bool,
    pub right: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Artwork,
    Text,
    Tray,
    ApplicationVolume,
    InputDevice,
    OutputDevice,
    QuickLaunch,
    Passive,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Hit {
    pub owner: u64,
    pub generation: u64,
    pub surface: Surface,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WheelAction {
    Disabled,
    PreviousNext,
    CurrentApplicationVolume,
    OutputDevice,
    InputDevice,
    SwitchMediaSource,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickAction {
    Disabled,
    TogglePlayback,
    ActivateSource,
    OpenFullPanel,
    OpenSettings,
    AudioControl,
    ContextMenu,
    ApplicationVolume,
    InputDevice,
    OutputDevice,
    QuickLaunch,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WheelBindings {
    pub primary: WheelAction,
    pub chord: WheelAction,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bindings {
    pub modifier: Modifier,
    pub media: WheelBindings,
    pub tray: WheelBindings,
    pub artwork_click: ClickAction,
    pub text_click: ClickAction,
    pub tray_click: ClickAction,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            modifier: Modifier::Shift,
            media: WheelBindings {
                primary: WheelAction::PreviousNext,
                chord: WheelAction::SwitchMediaSource,
            },
            tray: WheelBindings {
                primary: WheelAction::OutputDevice,
                chord: WheelAction::CurrentApplicationVolume,
            },
            artwork_click: ClickAction::TogglePlayback,
            text_click: ClickAction::ActivateSource,
            tray_click: ClickAction::AudioControl,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x_px: i32,
    pub y_px: i32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rect {
    pub left_px: i32,
    pub top_px: i32,
    pub right_px: i32,
    pub bottom_px: i32,
}

impl Rect {
    pub fn valid(self) -> bool {
        self.left_px < self.right_px && self.top_px < self.bottom_px
    }

    pub fn contains(self, point: Point) -> bool {
        (self.left_px..self.right_px).contains(&point.x_px)
            && (self.top_px..self.bottom_px).contains(&point.y_px)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MenuAnchor {
    Bounds { rect: Rect },
    Pointer { point: Point },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub generation: u64,
    pub event: Event,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Start,
    Stop,
    Button {
        button: Button,
        down: bool,
        tick: u32,
    },
    DragCompleted {
        button: Button,
        tick: u32,
    },
    Wheel {
        tick: u32,
        at_ms: u64,
        delta: i32,
        hit: Hit,
        current_hit: Option<Hit>,
        #[serde(default)]
        modifiers: Modifiers,
    },
    Click {
        button: Button,
        tick: u32,
        press_start: Option<u32>,
        hit: Hit,
        current_hit: Option<Hit>,
        cursor: Point,
        bounds: Option<Rect>,
    },
    SkipCompleted {
        ticket: u64,
    },
    MenuOutsidePress {
        bounds: Rect,
        pointer: Point,
    },
    MenuDeactivated,
    MenuEscape,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Intent {
    ConsumeClick,
    Skip {
        previous: bool,
        ticket: u64,
    },
    CycleSource {
        steps: i32,
    },
    AdjustVolume {
        steps: i32,
    },
    CycleDevice {
        direction: af_audio::device::Direction,
        steps: i32,
    },
    Activate {
        action: ClickAction,
    },
    OpenMenu {
        action: ClickAction,
        anchor: MenuAnchor,
    },
    DismissMenu {
        restore_focus: bool,
    },
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Diagnostic {
    pub generation: u64,
    pub registered: bool,
    pub unregistered: bool,
    pub button_transitions: u64,
    pub wheel_packets: u64,
    pub devices_removed: u64,
    pub dropped_packets: u64,
    pub packet_errors: u64,
    pub hotkeys_registered: usize,
    pub hotkeys_unavailable: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceHotkey {
    pub direction: af_audio::device::Direction,
    pub key: u16,
    pub modifiers: u8,
}
