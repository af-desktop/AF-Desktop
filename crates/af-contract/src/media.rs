//! 媒体 IPC 快照只传输数据，平台对象由常驻进程持有。

use af_media::Selection;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MediaSnapshot {
    pub sequence: u64,
    pub selection: Selection,
    pub sessions: Vec<MediaSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netease: Option<IndependentStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kugou: Option<IndependentStatus>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub instance_id: String,
    pub sequence: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Event {
    pub cursor: Cursor,
    pub reset: bool,
    pub snapshot: Option<MediaSnapshot>,
}

impl MediaSnapshot {
    /// 仅返回当前可用的选中会话，恢复中的旧会话不参与业务动作。
    pub fn selected(&self) -> Option<&MediaSession> {
        let key = self
            .selection
            .key
            .as_deref()
            .filter(|_| !self.selection.recovering)?;
        self.sessions.iter().find(|session| session.key == key)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndependentStatus {
    Pending,
    NoProcess,
    Waiting,
    Unavailable,
    Available,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MediaSession {
    pub key: String,
    pub source_id: String,
    pub generation: u64,
    pub playback: Playback,
    pub track: Option<Track>,
    pub timeline: Option<Timeline>,
    pub commands: Vec<MediaAction>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MediaTarget {
    pub instance_id: String,
    pub key: String,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Playback {
    Unknown,
    Closed,
    Opened,
    Changing,
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_available: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_video: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub netease_metadata_origin: Option<af_media::netease::MetadataOrigin>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Artwork {
    pub content_type: String,
    pub bytes_base64: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Timeline {
    pub start_ms: i64,
    pub end_ms: i64,
    /// 播放器报告的最后位置。消费者可按播放状态及更新时间推进显示。
    pub position_ms: i64,
    pub updated_at_unix_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaAction {
    Play,
    Pause,
    Toggle,
    Stop,
    Next,
    Previous,
    Seek,
    CycleRepeat,
}
