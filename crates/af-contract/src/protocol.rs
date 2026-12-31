use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Schema, audio, diagnostics, input, lyrics, media, metrics, notifications, plugins, queue,
    settings, spectrum, taskbar, timer, update,
};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_MEDIA_EVENTS: usize = 8;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupState {
    Disabled,
    Enabled,
    Blocked,
    DifferentCommand,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum ErrorCode {
    #[serde(rename = "AF-IPC-001")]
    WireVersion,
    #[serde(rename = "AF-IPC-002")]
    InvalidRequest,
    #[serde(rename = "AF-IPC-003")]
    Timeout,
    #[serde(rename = "AF-IPC-004")]
    Unavailable,
    #[serde(rename = "AF-IPC-005")]
    Rejected,
    #[serde(rename = "AF-IPC-006")]
    ResponseMismatch,
    #[serde(rename = "AF-SETTINGS-001")]
    SettingsReadOnly,
    #[serde(rename = "AF-SETTINGS-002")]
    SettingsInitialize,
    #[serde(rename = "AF-SETTINGS-003")]
    SettingsInvalid,
    #[serde(rename = "AF-SETTINGS-004")]
    SettingsWrite,
    #[serde(rename = "AF-SETTINGS-005")]
    SettingsConflict,
    #[serde(rename = "AF-TIMER-001")]
    TimerInvalid,
    #[serde(rename = "AF-TIMER-002")]
    TimerConflict,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WireVersion => "AF-IPC-001",
            Self::InvalidRequest => "AF-IPC-002",
            Self::Timeout => "AF-IPC-003",
            Self::Unavailable => "AF-IPC-004",
            Self::Rejected => "AF-IPC-005",
            Self::ResponseMismatch => "AF-IPC-006",
            Self::SettingsReadOnly => "AF-SETTINGS-001",
            Self::SettingsInitialize => "AF-SETTINGS-002",
            Self::SettingsInvalid => "AF-SETTINGS-003",
            Self::SettingsWrite => "AF-SETTINGS-004",
            Self::SettingsConflict => "AF-SETTINGS-005",
            Self::TimerInvalid => "AF-TIMER-001",
            Self::TimerConflict => "AF-TIMER-002",
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(
    tag = "kind",
    content = "problem",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Failure {
    Contract(Problem),
    Unavailable(Problem),
    Rejected(Problem),
}

impl Failure {
    pub fn problem(&self) -> &Problem {
        match self {
            Self::Contract(problem) | Self::Unavailable(problem) | Self::Rejected(problem) => {
                problem
            }
        }
    }

    pub fn code(&self) -> ErrorCode {
        self.problem().code.unwrap_or(match self {
            Self::Contract(_) => ErrorCode::InvalidRequest,
            Self::Unavailable(_) => ErrorCode::Unavailable,
            Self::Rejected(_) => ErrorCode::Rejected,
        })
    }

    pub fn correlated(&mut self, request_id: Option<Uuid>) {
        let code = self.code();
        let problem = match self {
            Self::Contract(problem) | Self::Unavailable(problem) | Self::Rejected(problem) => {
                problem
            }
        };
        problem.code = Some(code);
        problem.request_id = request_id;
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Problem {
    pub message: String,
    pub code: Option<ErrorCode>,
    pub request_id: Option<Uuid>,
}

impl Problem {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: Some(code),
            request_id: None,
        }
    }
}

impl From<String> for Problem {
    fn from(message: String) -> Self {
        Self {
            message,
            code: None,
            request_id: None,
        }
    }
}

impl From<&str> for Problem {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(code) = self.code {
            write!(f, "{} ", code.as_str())?;
        }
        f.write_str(&self.message)?;
        if let Some(id) = self.request_id {
            write!(f, " ({id})")?;
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol_version: u32,
    pub protocol_schema: Schema,
    pub request_id: Uuid,
    pub command: Command,
}

impl Request {
    pub fn new(request_id: Uuid, command: Command) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            protocol_schema: Schema::Schema1,
            request_id,
            command,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub protocol_version: u32,
    pub protocol_schema: Schema,
    pub request_id: Uuid,
    pub after: Option<media::Cursor>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Response<T = Reply> {
    pub protocol_version: u32,
    pub protocol_schema: Schema,
    pub request_id: Option<Uuid>,
    pub result: Result<T, Failure>,
}

impl<T> Response<T> {
    pub fn new(request_id: Option<Uuid>, mut result: Result<T, Failure>) -> Self {
        if let Err(failure) = &mut result {
            failure.correlated(request_id);
        }
        Self {
            protocol_version: PROTOCOL_VERSION,
            protocol_schema: Schema::Schema1,
            request_id,
            result,
        }
    }
}

/// 先核对无业务内容的信封，再按确切格式解码完整请求。
pub fn decode_request<T: serde::de::DeserializeOwned>(
    payload: &[u8],
) -> Result<(Uuid, T), (Option<Uuid>, Failure)> {
    #[derive(Deserialize)]
    struct Header {
        protocol_version: u32,
        protocol_schema: Option<String>,
        request_id: Option<Uuid>,
    }
    let header: Header = serde_json::from_slice(payload).map_err(|_| {
        (
            None,
            Failure::Contract(Problem::new(
                ErrorCode::InvalidRequest,
                "Invalid request envelope",
            )),
        )
    })?;
    if header.protocol_version != PROTOCOL_VERSION
        || header.protocol_schema.as_deref() != Some("schema1")
    {
        return Err((
            header.request_id,
            Failure::Contract(Problem::new(
                ErrorCode::WireVersion,
                crate::identity::PROTOCOL_MISMATCH_MESSAGE,
            )),
        ));
    }
    let id = header.request_id.filter(|id| !id.is_nil()).ok_or((
        None,
        Failure::Contract(Problem::new(
            ErrorCode::InvalidRequest,
            "Request ID is required",
        )),
    ))?;
    serde_json::from_slice(payload)
        .map(|request| (id, request))
        .map_err(|_| {
            (
                Some(id),
                Failure::Contract(Problem::new(
                    ErrorCode::InvalidRequest,
                    "Invalid request body",
                )),
            )
        })
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct LifecycleStatus {
    pub locked: bool,
    pub suspended: bool,
    pub session_notifications: bool,
    pub generation: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub ending: bool,
}

impl LifecycleStatus {
    pub fn active(self) -> bool {
        !self.locked && !self.suspended && !self.ending
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Status,
    Stop,
    StartupGet,
    StartupSet {
        instance_id: String,
        enabled: bool,
    },
    DiagnosticsInspect,
    UpdateStatus,
    UpdateCheck,
    UpdateDownload {
        instance_id: String,
        version: String,
    },
    UpdateInstall {
        instance_id: String,
        package: update::ReadyPackage,
    },
    UpdateCancel {
        instance_id: String,
    },
    DiagnosticsMemory {
        instance_id: String,
        level: diagnostics::MemoryLevel,
    },
    HomeInspect {
        refresh: bool,
    },
    DiagnosticsPrune {
        instance_id: String,
    },
    MediaList,
    AudioDevices,
    AudioSessions,
    AudioApplications,
    AudioBluetoothDevices,
    AudioBluetoothBattery {
        instance_id: String,
        device_id: String,
    },
    AudioSpatial {
        instance_id: String,
        endpoint_id: String,
    },
    AudioOpenSoundSettings,
    SpectrumInspect {
        target: spectrum::Target,
        band_count: usize,
    },
    MetricsInspect {
        gpu: bool,
    },
    InputInspect,
    TaskbarInspect,
    TaskbarPublish {
        snapshot: taskbar::Snapshot,
    },
    NotificationsInspect,
    DisplaysList,
    SettingsGet,
    SettingsApply {
        instance_id: String,
        revision: u64,
        mutation: settings::Mutation,
    },
    AudioApplicationRoute {
        instance_id: String,
        application_id: String,
        direction: af_audio::device::Direction,
        choice: Option<af_audio::device::Choice>,
    },
    AudioApplicationControl {
        instance_id: String,
        application_id: String,
        change: af_audio::volume::Change,
    },
    AudioSetDefault {
        instance_id: String,
        endpoint_id: String,
        direction: af_audio::device::Direction,
        communications: bool,
    },
    LyricsInspect,
    LyricsDocument,
    LyricsTestSource {
        source_id: String,
        use_proxy: Option<bool>,
    },
    MediaSelect {
        target: media::MediaTarget,
    },
    MediaArtwork {
        target: media::MediaTarget,
    },
    MediaControl {
        target: media::MediaTarget,
        operation: media::MediaAction,
        position_ms: Option<i64>,
    },
    TimerStatus,
    TimerControl {
        instance_id: String,
        expected_generation: Option<u64>,
        #[serde(rename = "operation")]
        action: timer::Action,
    },
    QueueInspect,
    QueueControl {
        instance_id: String,
        command: queue::QueueCommand,
    },
    MediaActivate {
        target: media::MediaTarget,
    },
    PluginsList,
    PluginSetState {
        instance_id: String,
        plugin_id: String,
        installed: bool,
        enabled: bool,
    },
    LayoutEditGet,
    LayoutEditSet {
        instance_id: String,
        active: bool,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Status {
        instance_id: String,
        runtime_version: String,
        protocol_version: u32,
        protocol_schema: Schema,
        build_version: String,
        #[serde(default)]
        lifecycle: LifecycleStatus,
    },
    Stopping,
    Startup {
        instance_id: String,
        state: StartupState,
    },
    Diagnostics {
        instance_id: String,
        log: diagnostics::LogStatus,
        #[serde(default)]
        memory: diagnostics::MemoryStatus,
    },
    Update {
        instance_id: String,
        snapshot: update::Snapshot,
    },
    MemoryRequested {
        instance_id: String,
        level: diagnostics::MemoryLevel,
    },
    Home {
        instance_id: String,
        snapshot: diagnostics::home::Snapshot,
    },
    DiagnosticsPruned {
        instance_id: String,
        result: diagnostics::PruneResult,
    },
    MediaList {
        instance_id: String,
        snapshot: media::MediaSnapshot,
    },
    AudioDevices {
        instance_id: String,
        snapshot: audio::Snapshot<audio::Device>,
    },
    AudioSessions {
        instance_id: String,
        snapshot: audio::Snapshot<audio::ApplicationVolume>,
    },
    AudioApplications {
        instance_id: String,
        snapshot: audio::Snapshot<audio::RoutableApplication>,
    },
    AudioBluetoothDevices {
        instance_id: String,
        devices: Vec<audio::BluetoothDevice>,
    },
    AudioBluetoothBattery {
        device: audio::BluetoothDevice,
        level: audio::BatteryLevel,
    },
    AudioSpatial {
        state: audio::SpatialState,
    },
    AudioSoundSettingsOpened,
    SpectrumInspected {
        instance_id: String,
        snapshot: spectrum::Snapshot,
    },
    MetricsInspected {
        instance_id: String,
        gpu_requested: bool,
        samples: Vec<metrics::Snapshot>,
    },
    InputInspected {
        instance_id: String,
        diagnostic: input::Diagnostic,
        bindings: input::Bindings,
    },
    TaskbarInspected {
        instance_id: String,
        snapshot: taskbar::Snapshot,
    },
    TaskbarPublished,
    SettingsSnapshot {
        instance_id: String,
        snapshot: settings::Snapshot,
    },
    SettingsApplied {
        instance_id: String,
        result: settings::ApplyResult,
    },
    NotificationsInspected {
        instance_id: String,
        status: notifications::Status,
    },
    Displays {
        instance_id: String,
        display_ids: Vec<String>,
    },
    AudioApplicationRouted {
        result: audio::RouteResult,
    },
    AudioApplicationControlled {
        result: audio::ControlResult,
    },
    AudioDefaultChanged {
        result: audio::DefaultResult,
    },
    LyricsInspected {
        instance_id: String,
        snapshot: lyrics::Snapshot,
    },
    LyricsDocument {
        instance_id: String,
        snapshot: lyrics::Snapshot,
        document: Option<af_lyrics::Document>,
    },
    LyricsSourceTested {
        result: lyrics::SourceTestResult,
    },
    MediaSelected {
        selection: af_media::Selection,
    },
    MediaArtwork {
        artwork: Option<media::Artwork>,
    },
    MediaControlled {
        operation: media::MediaAction,
    },
    Timer {
        instance_id: String,
        snapshot: timer::Snapshot,
    },
    Queue {
        instance_id: String,
        snapshot: queue::QueueSnapshot,
    },
    MediaActivated {
        activated: bool,
    },
    Plugins {
        instance_id: String,
        entries: Vec<plugins::PluginEntry>,
    },
    LayoutEdit {
        instance_id: String,
        active: bool,
    },
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Stop => "stop",
            Self::StartupGet => "startup_get",
            Self::StartupSet { .. } => "startup_set",
            Self::DiagnosticsInspect => "diagnostics_inspect",
            Self::UpdateStatus => "update_status",
            Self::UpdateCheck => "update_check",
            Self::UpdateDownload { .. } => "update_download",
            Self::UpdateInstall { .. } => "update_install",
            Self::UpdateCancel { .. } => "update_cancel",
            Self::DiagnosticsMemory { .. } => "diagnostics_memory",
            Self::HomeInspect { .. } => "home_inspect",
            Self::DiagnosticsPrune { .. } => "diagnostics_prune",
            Self::MediaList => "media_list",
            Self::AudioDevices => "audio_devices",
            Self::AudioSessions => "audio_sessions",
            Self::AudioApplications => "audio_applications",
            Self::AudioBluetoothDevices => "audio_bluetooth_devices",
            Self::AudioBluetoothBattery { .. } => "audio_bluetooth_battery",
            Self::AudioSpatial { .. } => "audio_spatial",
            Self::AudioOpenSoundSettings => "audio_open_sound_settings",
            Self::SpectrumInspect { .. } => "spectrum_inspect",
            Self::MetricsInspect { .. } => "metrics_inspect",
            Self::InputInspect => "input_inspect",
            Self::TaskbarInspect => "taskbar_inspect",
            Self::TaskbarPublish { .. } => "taskbar_publish",
            Self::NotificationsInspect => "notifications_inspect",
            Self::DisplaysList => "displays_list",
            Self::SettingsGet => "settings_get",
            Self::SettingsApply { .. } => "settings_apply",
            Self::AudioApplicationRoute { .. } => "audio_application_route",
            Self::AudioApplicationControl { .. } => "audio_application_control",
            Self::AudioSetDefault { .. } => "audio_set_default",
            Self::LyricsInspect => "lyrics_inspect",
            Self::LyricsDocument => "lyrics_document",
            Self::LyricsTestSource { .. } => "lyrics_test_source",
            Self::MediaSelect { .. } => "media_select",
            Self::MediaArtwork { .. } => "media_artwork",
            Self::MediaControl { .. } => "media_control",
            Self::TimerStatus => "timer_status",
            Self::TimerControl { .. } => "timer_control",
            Self::QueueInspect => "queue_inspect",
            Self::QueueControl { .. } => "queue_control",
            Self::MediaActivate { .. } => "media_activate",
            Self::PluginsList => "plugins_list",
            Self::PluginSetState { .. } => "plugin_set_state",
            Self::LayoutEditGet => "layout_edit_get",
            Self::LayoutEditSet { .. } => "layout_edit_set",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Mode, Mutation};

    #[test]
    fn exact_schema1_request_rejects_prototypes_newer_versions_and_unknown_fields() {
        let id = Uuid::from_u128(1);
        let request = Request::new(
            id,
            Command::SettingsApply {
                instance_id: "instance".into(),
                revision: 4,
                mutation: Mutation::SetMode {
                    mode: Mode::DesktopCard,
                    enabled: true,
                },
            },
        );
        let mut value = serde_json::to_value(request).unwrap();
        let bytes = serde_json::to_vec(&value).unwrap();
        let (decoded_id, decoded) = decode_request::<Request>(&bytes).unwrap();
        assert_eq!(decoded_id, id);
        assert_eq!(decoded.command.name(), "settings_apply");
        assert_eq!(value["protocol_schema"], "schema1");
        value["extra"] = true.into();
        let error = decode_request::<Request>(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert_eq!(
            (error.0, error.1.code()),
            (Some(id), ErrorCode::InvalidRequest)
        );
        for payload in [
            br#"{"protocol_version":1,"command":{"action":"status"}}"#.as_slice(),
            br#"{"protocol_version":2,"protocol_schema":"schema2","command":{"action":"status"}}"#
                .as_slice(),
        ] {
            let error = decode_request::<Request>(payload).unwrap_err();
            assert_eq!(error.1.code(), ErrorCode::WireVersion);
        }
        let response =
            Response::<Reply>::new(Some(id), Err(Failure::Contract("Bad request".into())));
        let problem = response.result.unwrap_err();
        assert_eq!(
            (problem.code(), problem.problem().request_id),
            (ErrorCode::InvalidRequest, Some(id))
        );
    }

    #[test]
    fn timer_commands_reply_and_error_codes_round_trip() {
        assert_eq!(ErrorCode::TimerInvalid.as_str(), "AF-TIMER-001");
        assert_eq!(ErrorCode::TimerConflict.as_str(), "AF-TIMER-002");
        assert_eq!(
            serde_json::to_value(ErrorCode::TimerInvalid).unwrap(),
            "AF-TIMER-001"
        );
        assert_eq!(
            serde_json::from_str::<ErrorCode>("\"AF-TIMER-002\"").unwrap(),
            ErrorCode::TimerConflict
        );

        assert_eq!(Command::TimerStatus.name(), "timer_status");

        let id = Uuid::from_u128(9);
        let request = Request::new(
            id,
            Command::TimerControl {
                instance_id: "inst-9".into(),
                expected_generation: Some(3),
                action: timer::Action::Start {
                    mode: timer::Mode::Countdown {
                        duration_ms: 90_000,
                    },
                },
            },
        );
        let mut value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["command"]["action"], "timer_control");
        let bytes = serde_json::to_vec(&value).unwrap();
        let (decoded_id, decoded) = decode_request::<Request>(&bytes).unwrap();
        assert_eq!(decoded_id, id);
        assert_eq!(decoded.command.name(), "timer_control");
        match decoded.command {
            Command::TimerControl {
                instance_id,
                expected_generation,
                action,
            } => {
                assert_eq!(instance_id, "inst-9");
                assert_eq!(expected_generation, Some(3));
                assert_eq!(
                    action,
                    timer::Action::Start {
                        mode: timer::Mode::Countdown {
                            duration_ms: 90_000
                        },
                    }
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        value["command"]["extra"] = true.into();
        let error = decode_request::<Request>(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert_eq!(
            (error.0, error.1.code()),
            (Some(id), ErrorCode::InvalidRequest)
        );

        let reply = Reply::Timer {
            instance_id: "inst-9".into(),
            snapshot: timer::Snapshot::default(),
        };
        let reply_value = serde_json::to_value(&reply).unwrap();
        assert_eq!(reply_value["kind"], "timer");
        let decoded_reply: Reply = serde_json::from_value(reply_value).unwrap();
        match decoded_reply {
            Reply::Timer {
                instance_id,
                snapshot,
            } => {
                assert_eq!(instance_id, "inst-9");
                assert_eq!(snapshot, timer::Snapshot::default());
            }
            other => panic!("unexpected reply: {other:?}"),
        }
    }

    #[test]
    fn queue_media_activate_and_plugin_commands_replies_round_trip() {
        assert_eq!(Command::QueueInspect.name(), "queue_inspect");
        assert_eq!(Command::PluginsList.name(), "plugins_list");

        let id = Uuid::from_u128(42);
        let commands = [
            (Command::QueueInspect, "queue_inspect"),
            (
                Command::QueueControl {
                    instance_id: "inst-42".into(),
                    command: queue::QueueCommand::Jump {
                        queue_revision: 7,
                        track_id: "track-9".into(),
                    },
                },
                "queue_control",
            ),
            (
                Command::MediaActivate {
                    target: media::MediaTarget {
                        instance_id: "inst-42".into(),
                        key: "smtc:1".into(),
                        generation: 2,
                    },
                },
                "media_activate",
            ),
            (Command::PluginsList, "plugins_list"),
            (
                Command::PluginSetState {
                    instance_id: "inst-42".into(),
                    plugin_id: "timer".into(),
                    installed: true,
                    enabled: true,
                },
                "plugin_set_state",
            ),
        ];

        for (command, expected_name) in commands {
            let request = Request::new(id, command);
            let mut value = serde_json::to_value(&request).unwrap();
            assert_eq!(value["command"]["action"], expected_name);
            let bytes = serde_json::to_vec(&value).unwrap();
            let (decoded_id, decoded) = decode_request::<Request>(&bytes).unwrap();
            assert_eq!(decoded_id, id);
            assert_eq!(decoded.command.name(), expected_name);

            if !matches!(expected_name, "queue_inspect" | "plugins_list") {
                value["command"]["extra"] = true.into();
                let err =
                    decode_request::<Request>(&serde_json::to_vec(&value).unwrap()).unwrap_err();
                assert_eq!((err.0, err.1.code()), (Some(id), ErrorCode::InvalidRequest));
            } else {
                value["extra"] = true.into();
                let err =
                    decode_request::<Request>(&serde_json::to_vec(&value).unwrap()).unwrap_err();
                assert_eq!((err.0, err.1.code()), (Some(id), ErrorCode::InvalidRequest));
            }
        }

        let queue_reply = Reply::Queue {
            instance_id: "inst-42".into(),
            snapshot: queue::QueueSnapshot::default(),
        };
        let queue_value = serde_json::to_value(&queue_reply).unwrap();
        assert_eq!(queue_value["kind"], "queue");
        match serde_json::from_value::<Reply>(queue_value).unwrap() {
            Reply::Queue {
                instance_id,
                snapshot,
            } => {
                assert_eq!(instance_id, "inst-42");
                assert_eq!(snapshot, queue::QueueSnapshot::default());
            }
            other => panic!("unexpected reply: {other:?}"),
        }

        let activated_reply = Reply::MediaActivated { activated: true };
        let activated_value = serde_json::to_value(&activated_reply).unwrap();
        assert_eq!(activated_value["kind"], "media_activated");
        match serde_json::from_value::<Reply>(activated_value).unwrap() {
            Reply::MediaActivated { activated } => assert!(activated),
            other => panic!("unexpected reply: {other:?}"),
        }

        let plugins_reply = Reply::Plugins {
            instance_id: "inst-42".into(),
            entries: vec![plugins::PluginEntry {
                manifest: plugins::builtin_catalog().remove(0),
                state: plugins::PluginInstallState::BuiltinEnabled,
            }],
        };
        let mut plugins_value = serde_json::to_value(&plugins_reply).unwrap();
        assert_eq!(plugins_value["kind"], "plugins");
        match serde_json::from_value::<Reply>(plugins_value.clone()).unwrap() {
            Reply::Plugins {
                instance_id,
                entries,
            } => {
                assert_eq!(instance_id, "inst-42");
                assert_eq!(entries.len(), 1);
                assert_eq!(
                    entries[0].state,
                    plugins::PluginInstallState::BuiltinEnabled
                );
            }
            other => panic!("unexpected reply: {other:?}"),
        }
        plugins_value["extra"] = true.into();
        assert!(serde_json::from_value::<Reply>(plugins_value).is_err());
    }

    #[test]
    fn layout_edit_commands_and_reply_round_trip() {
        assert_eq!(Command::LayoutEditGet.name(), "layout_edit_get");
        assert_eq!(
            Command::LayoutEditSet {
                instance_id: "inst-1".into(),
                active: true,
            }
            .name(),
            "layout_edit_set"
        );

        let id = Uuid::from_u128(77);
        let get_req = Request::new(id, Command::LayoutEditGet);
        let mut get_val = serde_json::to_value(&get_req).unwrap();
        assert_eq!(get_val["command"]["action"], "layout_edit_get");
        let (decoded_id, decoded_get) =
            decode_request::<Request>(&serde_json::to_vec(&get_val).unwrap()).unwrap();
        assert_eq!(decoded_id, id);
        assert_eq!(decoded_get.command.name(), "layout_edit_get");
        get_val["extra"] = true.into();
        assert_eq!(
            decode_request::<Request>(&serde_json::to_vec(&get_val).unwrap())
                .unwrap_err()
                .1
                .code(),
            ErrorCode::InvalidRequest
        );

        let set_req = Request::new(
            id,
            Command::LayoutEditSet {
                instance_id: "inst-77".into(),
                active: true,
            },
        );
        let mut set_val = serde_json::to_value(&set_req).unwrap();
        assert_eq!(set_val["command"]["action"], "layout_edit_set");
        let (_, decoded_set) =
            decode_request::<Request>(&serde_json::to_vec(&set_val).unwrap()).unwrap();
        match decoded_set.command {
            Command::LayoutEditSet {
                instance_id,
                active,
            } => {
                assert_eq!(instance_id, "inst-77");
                assert!(active);
            }
            other => panic!("unexpected command: {other:?}"),
        }
        set_val["command"]["extra"] = true.into();
        assert_eq!(
            decode_request::<Request>(&serde_json::to_vec(&set_val).unwrap())
                .unwrap_err()
                .1
                .code(),
            ErrorCode::InvalidRequest
        );

        let reply = Reply::LayoutEdit {
            instance_id: "inst-77".into(),
            active: false,
        };
        let mut reply_val = serde_json::to_value(&reply).unwrap();
        assert_eq!(reply_val["kind"], "layout_edit");
        match serde_json::from_value::<Reply>(reply_val.clone()).unwrap() {
            Reply::LayoutEdit {
                instance_id,
                active,
            } => {
                assert_eq!(instance_id, "inst-77");
                assert!(!active);
            }
            other => panic!("unexpected reply: {other:?}"),
        }
        reply_val["extra"] = true.into();
        assert!(serde_json::from_value::<Reply>(reply_val).is_err());
    }
}
