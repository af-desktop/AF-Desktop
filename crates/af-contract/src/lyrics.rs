use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Snapshot {
    pub track: Option<Target>,
    pub state: State,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Target {
    pub session_key: String,
    pub generation: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum State {
    Disabled,
    Idle,
    Pending,
    WorkerBusy,
    Paused,
    CoolingDown {
        remaining_ms: u64,
    },
    Exhausted,
    Available {
        format: af_lyrics::Format,
        content: af_lyrics::Content,
        line_count: usize,
    },
    ConfirmedNoLyrics,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SourceTestResult {
    pub source_id: String,
    pub reachable: bool,
    pub used_proxy: bool,
    pub latency_ms: u64,
    pub detail: Option<String>,
}
