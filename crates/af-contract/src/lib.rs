//! 跨进程请求、响应和设置文件的 schema1 契约。
#![forbid(unsafe_code)]

pub mod audio;
pub use af_lyrics::base64;
pub mod bus;
pub mod diagnostics;
pub mod identity;
pub mod input;
pub mod lyrics;
pub mod media;
pub mod metrics;
pub mod notifications;
pub mod plugins;
pub mod queue;
pub mod settings;
pub mod spectrum;
pub mod taskbar;
pub mod timer;
pub mod update;

mod protocol;
pub use protocol::*;

use serde::{Deserialize, Serialize};

/// 区分正式 schema1 与曾使用相同数字的预发布原型。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Schema {
    #[serde(rename = "schema1")]
    Schema1,
}
