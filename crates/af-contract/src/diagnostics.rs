use serde::{Deserialize, Serialize};

pub mod home;

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LogStatus {
    pub queued: usize,
    pub dropped: u64,
    pub written: u64,
    pub write_failures: u64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct PruneResult {
    pub audio_snapshots: usize,
    pub lyric_history: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLevel {
    Standard,
    Deep,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum MemoryStatus {
    Completed = 0,
    Failed = 1,
    Rejected = 2,
    PermissionDenied = 3,
    Unsupported = 4,
    Partial = 5,
    TimedOut = 6,
    Cancelled = 7,
    Pending = 8,
    #[default]
    Idle = 9,
}
