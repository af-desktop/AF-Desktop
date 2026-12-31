//! 媒体播放队列快照与控制指令契约。

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueSource {
    #[default]
    None,
    Nons,
    SmtcSessions,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QueueTrack {
    pub track_id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: i64,
    pub source: String,
    #[serde(default)]
    pub cover_url: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueueCapabilities {
    pub can_jump: bool,
    pub can_shuffle: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueueSnapshot {
    pub source: QueueSource,
    pub connected: bool,
    pub player_name: String,
    pub revision: i64,
    pub queue_revision: i64,
    pub current_index: Option<usize>,
    pub shuffle: bool,
    pub items: Vec<QueueTrack>,
    pub shuffle_order: Vec<usize>,
    pub capabilities: QueueCapabilities,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum QueueCommand {
    Jump {
        queue_revision: i64,
        track_id: String,
    },
    SetShuffle {
        queue_revision: i64,
        shuffle: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_snapshot_and_commands_round_trip() {
        let default_snapshot: QueueSnapshot = serde_json::from_str("{}").unwrap();
        assert_eq!(default_snapshot, QueueSnapshot::default());
        assert_eq!(default_snapshot.source, QueueSource::None);

        let snapshot = QueueSnapshot {
            source: QueueSource::Nons,
            connected: true,
            player_name: "Nons".into(),
            revision: 12,
            queue_revision: 5,
            current_index: Some(1),
            shuffle: true,
            items: vec![
                QueueTrack {
                    track_id: "t-1".into(),
                    title: "Track One".into(),
                    artists: vec!["Artist A".into(), "Artist B".into()],
                    album: "Album X".into(),
                    duration_ms: 215_000,
                    source: "netease".into(),
                    cover_url: Some("https://example.invalid/cover.jpg".into()),
                },
                QueueTrack {
                    track_id: "t-2".into(),
                    title: "Track Two".into(),
                    artists: vec!["Artist C".into()],
                    album: "Album Y".into(),
                    duration_ms: 180_000,
                    source: "local".into(),
                    cover_url: None,
                },
            ],
            shuffle_order: vec![1, 0],
            capabilities: QueueCapabilities {
                can_jump: true,
                can_shuffle: true,
            },
        };

        let encoded = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(encoded["source"], "nons");
        let decoded: QueueSnapshot = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, snapshot);

        let track_without_cover: QueueTrack = serde_json::from_str(
            r#"{"track_id":"t-3","title":"Minimal","artists":[],"album":"","duration_ms":0,"source":"smtc"}"#,
        )
        .unwrap();
        assert_eq!(track_without_cover.cover_url, None);

        let jump = QueueCommand::Jump {
            queue_revision: 5,
            track_id: "t-2".into(),
        };
        let jump_value = serde_json::to_value(&jump).unwrap();
        assert_eq!(jump_value["op"], "jump");
        assert_eq!(
            serde_json::from_value::<QueueCommand>(jump_value).unwrap(),
            jump
        );

        let set_shuffle = QueueCommand::SetShuffle {
            queue_revision: 6,
            shuffle: false,
        };
        let shuffle_value = serde_json::to_value(&set_shuffle).unwrap();
        assert_eq!(shuffle_value["op"], "set_shuffle");
        assert_eq!(
            serde_json::from_value::<QueueCommand>(shuffle_value).unwrap(),
            set_shuffle
        );
    }

    #[test]
    fn queue_types_reject_unknown_fields() {
        assert!(serde_json::from_str::<QueueSnapshot>(r#"{"extra":true}"#).is_err());
        assert!(serde_json::from_str::<QueueCapabilities>(r#"{"extra":true}"#).is_err());
        assert!(
            serde_json::from_str::<QueueTrack>(
                r#"{"track_id":"t","title":"T","artists":[],"album":"","duration_ms":1,"source":"s","extra":1}"#,
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<QueueCommand>(
                r#"{"op":"jump","queue_revision":1,"track_id":"t","extra":1}"#,
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<QueueCommand>(
                r#"{"op":"set_shuffle","queue_revision":1,"shuffle":true,"extra":1}"#,
            )
            .is_err()
        );
    }
}
