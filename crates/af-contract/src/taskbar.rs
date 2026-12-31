//! 原型发布实际呈现的布局和命中区。窗口句柄只作为同一登录会话的身份令牌。

use af_taskbar::{Identity, Layout};
use serde::{Deserialize, Serialize};

use crate::input::Rect;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub captured_tick_ms: u64,
    #[serde(default)]
    pub input_enabled: bool,
    pub hosts: Vec<Host>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub hwnd: u64,
    pub taskbar: Identity,
    pub display_id: String,
    pub moving: bool,
    pub visible: bool,
    pub editing: bool,
    pub presented_frames: u64,
    pub layout: Option<Layout>,
    pub regions_px: Vec<Rect>,
    pub media_regions_px: Vec<Rect>,
}
