//! 统一实时事件总线订阅与事件契约。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Schema, lyrics, metrics, spectrum, timer};

pub const MAX_BUS_EVENTS: usize = 8;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Timer,
    Settings,
    Spectrum,
    Metrics,
    Lyrics,
    LayoutEdit,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SubscriptionOptions {
    pub spectrum_target: Option<spectrum::Target>,
    pub spectrum_bands: Option<usize>,
    pub spectrum_fps: Option<u8>,
    pub metrics_gpu: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub instance_id: String,
    pub sequence: u64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub protocol_version: u32,
    pub protocol_schema: Schema,
    pub request_id: Uuid,
    pub topics: BTreeSet<Topic>,
    pub after: Option<Cursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<SubscriptionOptions>,
}

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "topic", rename_all = "snake_case", deny_unknown_fields)]
pub enum Payload {
    Timer {
        kind: timer::EventKind,
        snapshot: timer::Snapshot,
    },
    Settings {
        revision: u64,
        theme: String,
        plugins_enabled: bool,
    },
    Spectrum {
        snapshot: spectrum::Snapshot,
    },
    Metrics {
        snapshot: metrics::Snapshot,
    },
    Lyrics {
        snapshot: lyrics::Snapshot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        document: Option<af_lyrics::Document>,
    },
    LayoutEdit {
        active: bool,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub cursor: Cursor,
    pub reset: bool,
    pub payload: Payload,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ErrorCode, PROTOCOL_VERSION, decode_request};

    #[test]
    fn bus_subscription_enforces_schema1_and_rejects_unknown_fields() {
        let id = Uuid::from_u128(42);
        let sub = Subscription {
            protocol_version: PROTOCOL_VERSION,
            protocol_schema: Schema::Schema1,
            request_id: id,
            topics: BTreeSet::from([Topic::Timer, Topic::Settings]),
            after: Some(Cursor {
                instance_id: "inst-1".into(),
                sequence: 7,
            }),
            options: None,
        };
        let mut value = serde_json::to_value(&sub).unwrap();
        assert_eq!(value["protocol_schema"], "schema1");
        assert!(value.get("options").is_none());

        let bytes = serde_json::to_vec(&value).unwrap();
        let (decoded_id, decoded) = decode_request::<Subscription>(&bytes).unwrap();
        assert_eq!(decoded_id, id);
        assert_eq!(decoded.topics, sub.topics);
        assert_eq!(decoded.after, sub.after);
        assert!(decoded.options.is_none());

        value["extra"] = true.into();
        let error =
            decode_request::<Subscription>(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert_eq!(
            (error.0, error.1.code()),
            (Some(id), ErrorCode::InvalidRequest)
        );

        let with_options = Subscription {
            protocol_version: PROTOCOL_VERSION,
            protocol_schema: Schema::Schema1,
            request_id: id,
            topics: BTreeSet::from([Topic::Spectrum, Topic::Metrics, Topic::Lyrics]),
            after: None,
            options: Some(SubscriptionOptions {
                spectrum_target: Some(spectrum::Target::FollowMedia),
                spectrum_bands: Some(14),
                spectrum_fps: Some(24),
                metrics_gpu: Some(true),
            }),
        };
        let mut opt_value = serde_json::to_value(&with_options).unwrap();
        let (_, opt_decoded) =
            decode_request::<Subscription>(&serde_json::to_vec(&opt_value).unwrap()).unwrap();
        assert_eq!(opt_decoded.options, with_options.options);

        opt_value["options"]["unknown"] = 1.into();
        let err =
            decode_request::<Subscription>(&serde_json::to_vec(&opt_value).unwrap()).unwrap_err();
        assert_eq!((err.0, err.1.code()), (Some(id), ErrorCode::InvalidRequest));

        let legacy_no_options = br#"{"protocol_version":1,"protocol_schema":"schema1","request_id":"00000000-0000-0000-0000-00000000002a","topics":["timer"],"after":null}"#;
        let (_, legacy_decoded) = decode_request::<Subscription>(legacy_no_options).unwrap();
        assert!(legacy_decoded.options.is_none());

        let missing_schema =
            br#"{"protocol_version":1,"request_id":"00000000-0000-0000-0000-00000000002a","topics":["timer"],"after":null}"#;
        let error = decode_request::<Subscription>(missing_schema).unwrap_err();
        assert_eq!(error.1.code(), ErrorCode::WireVersion);

        let layout_edit_sub = Subscription {
            protocol_version: PROTOCOL_VERSION,
            protocol_schema: Schema::Schema1,
            request_id: id,
            topics: BTreeSet::from([Topic::LayoutEdit]),
            after: None,
            options: None,
        };
        let layout_val = serde_json::to_value(&layout_edit_sub).unwrap();
        assert_eq!(layout_val["topics"], serde_json::json!(["layout_edit"]));
        let (_, layout_decoded) =
            decode_request::<Subscription>(&serde_json::to_vec(&layout_val).unwrap()).unwrap();
        assert_eq!(layout_decoded.topics, layout_edit_sub.topics);
    }

    #[test]
    fn bus_events_round_trip_and_reject_unknown_fields() {
        let timer_event = Event {
            cursor: Cursor {
                instance_id: "inst-1".into(),
                sequence: 1,
            },
            reset: true,
            payload: Payload::Timer {
                kind: timer::EventKind::Started,
                snapshot: timer::Snapshot::default(),
            },
        };
        let settings_event = Event {
            cursor: Cursor {
                instance_id: "inst-1".into(),
                sequence: 2,
            },
            reset: false,
            payload: Payload::Settings {
                revision: 5,
                theme: "af-dark".into(),
                plugins_enabled: false,
            },
        };
        let spectrum_event = Event {
            cursor: Cursor {
                instance_id: "inst-1".into(),
                sequence: 3,
            },
            reset: false,
            payload: Payload::Spectrum {
                snapshot: spectrum::Snapshot {
                    scope: spectrum::Scope::Endpoint,
                    endpoint_id: Some("ep-1".into()),
                    sample_rate_hz: 48_000,
                    captured_frames: 1024,
                    muted: Some(false),
                    levels: vec![0.25, 0.5, 0.75],
                },
            },
        };
        let metrics_event = Event {
            cursor: Cursor {
                instance_id: "inst-1".into(),
                sequence: 4,
            },
            reset: false,
            payload: Payload::Metrics {
                snapshot: metrics::Snapshot {
                    at_ms: 1_000,
                    cpu_percent: Some(12),
                    memory_percent: Some(45),
                    process_working_set_bytes: Some(10_240),
                    upload_bytes_per_second: Some(1.5),
                    download_bytes_per_second: Some(2.5),
                    gpu_percent: Some(8),
                },
            },
        };
        let lyrics_event = Event {
            cursor: Cursor {
                instance_id: "inst-1".into(),
                sequence: 5,
            },
            reset: true,
            payload: Payload::Lyrics {
                snapshot: lyrics::Snapshot {
                    track: None,
                    state: lyrics::State::Idle,
                },
                document: None,
            },
        };
        let layout_edit_event = Event {
            cursor: Cursor {
                instance_id: "inst-1".into(),
                sequence: 6,
            },
            reset: false,
            payload: Payload::LayoutEdit { active: true },
        };

        for (event, expected_topic) in [
            (timer_event, "timer"),
            (settings_event, "settings"),
            (spectrum_event, "spectrum"),
            (metrics_event, "metrics"),
            (lyrics_event, "lyrics"),
            (layout_edit_event, "layout_edit"),
        ] {
            let mut value = serde_json::to_value(&event).unwrap();
            assert_eq!(value["payload"]["topic"], expected_topic);
            let decoded: Event = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(decoded, event);

            let mut bad_payload = value.clone();
            bad_payload["payload"]["extra"] = 1.into();
            assert!(serde_json::from_value::<Event>(bad_payload).is_err());

            value["extra"] = true.into();
            assert!(serde_json::from_value::<Event>(value).is_err());
        }
    }
}
