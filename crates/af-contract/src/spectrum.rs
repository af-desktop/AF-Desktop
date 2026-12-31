//! 频谱实机请求的目标与读数。

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    SystemDefault,
    AllApplications,
    FollowMedia,
    MediaApplication,
    Endpoint {
        instance_id: String,
        endpoint_id: String,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Endpoint,
    AllApplications,
    MediaApplication,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Snapshot {
    pub scope: Scope,
    pub endpoint_id: Option<String>,
    pub sample_rate_hz: u32,
    pub captured_frames: u64,
    pub muted: Option<bool>,
    pub levels: Vec<f32>,
}
