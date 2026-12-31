//! Core Audio 的本地诊断快照。

use af_audio::{
    device::{Direction, Status},
    routing::Role,
    volume::{self, Application},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadState {
    Complete,
    Partial,
    Stale,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot<T> {
    pub state: ReadState,
    pub items: Vec<T>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Device {
    pub id: String,
    pub direction: Direction,
    pub name: Option<String>,
    pub default_roles: Vec<Role>,
    pub volume_percent: Option<u8>,
    pub muted: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ApplicationVolume {
    pub id: String,
    pub application: Application,
    pub volume_percent: u8,
    pub muted: bool,
    pub session_count: usize,
}

impl From<volume::Snapshot> for ApplicationVolume {
    fn from(volume: volume::Snapshot) -> Self {
        Self {
            id: application_id(&volume.application),
            application: volume.application,
            volume_percent: volume.volume_percent,
            muted: volume.muted,
            session_count: volume.session_count,
        }
    }
}

pub fn application_id(application: &Application) -> String {
    match application {
        Application::SystemSounds => "system-sounds".into(),
        Application::Package { id } => format!("package:{id}"),
        Application::Executable { path } => format!("exe:{path}"),
        Application::Process {
            pid,
            started_at_100ns,
        } => format!("process:{pid}:{started_at_100ns}"),
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ControlResult {
    pub status: Status,
    pub readback: Option<ApplicationVolume>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DefaultResult {
    pub status: Status,
    pub readback: Option<Device>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RoutableApplication {
    pub id: String,
    pub application: Application,
    pub output: bool,
    pub input: bool,
    pub process_count: usize,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct RouteResult {
    pub status: Status,
    pub route: Option<af_audio::routing::Route>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SpatialState {
    Unsupported,
    Off,
    Active {
        format_id: String,
        name: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BluetoothDevice {
    pub id: String,
    pub name: String,
    pub connected: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum BatteryLevel {
    Available {
        percent: u8,
        source: BatterySource,
        #[serde(default)]
        charging: Option<bool>,
    },
    Unavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatterySource {
    WindowsProperty,
    BleGatt,
    Hid,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceExclusion {
    pub endpoint_id: String,
    pub display_name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DevicePreference {
    pub direction: Direction,
    pub endpoint_id: String,
    pub last_known_name: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceSettings {
    pub preferences: Vec<DevicePreference>,
    pub output_blacklist: Vec<DeviceExclusion>,
    pub input_blacklist: Vec<DeviceExclusion>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_level_supports_hid_and_optional_charging() {
        let legacy: BatteryLevel =
            serde_json::from_str(r#"{"status":"available","percent":85,"source":"ble_gatt"}"#)
                .unwrap();
        assert_eq!(
            legacy,
            BatteryLevel::Available {
                percent: 85,
                source: BatterySource::BleGatt,
                charging: None,
            }
        );

        let hid = BatteryLevel::Available {
            percent: 62,
            source: BatterySource::Hid,
            charging: Some(true),
        };
        let encoded = serde_json::to_value(hid).unwrap();
        assert_eq!(encoded["source"], "hid");
        assert_eq!(encoded["charging"], true);
        assert_eq!(
            serde_json::from_value::<BatteryLevel>(encoded).unwrap(),
            hid
        );
    }

    #[test]
    fn device_settings_round_trip_and_reject_unknown_fields() {
        let empty: DeviceSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, DeviceSettings::default());

        let pref_minimal: DevicePreference = serde_json::from_str(
            r#"{"direction":"output","endpoint_id":"ep-1","last_known_name":"Speakers"}"#,
        )
        .unwrap();
        assert!(pref_minimal.alias.is_empty());
        assert!(!pref_minimal.pinned);

        let settings = DeviceSettings {
            preferences: vec![DevicePreference {
                direction: Direction::Output,
                endpoint_id: "ep-1".into(),
                last_known_name: "Speakers".into(),
                alias: "Desk".into(),
                pinned: true,
            }],
            output_blacklist: vec![DeviceExclusion {
                endpoint_id: "ep-2".into(),
                display_name: "Monitor Audio".into(),
            }],
            input_blacklist: vec![DeviceExclusion {
                endpoint_id: "ep-3".into(),
                display_name: "Virtual Mic".into(),
            }],
        };
        let encoded = serde_json::to_value(&settings).unwrap();
        let decoded: DeviceSettings = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, settings);

        assert!(serde_json::from_str::<DeviceSettings>(r#"{"extra":true}"#).is_err());
        assert!(serde_json::from_str::<DeviceExclusion>(r#"{"extra":true}"#).is_err());
        assert!(
            serde_json::from_str::<DevicePreference>(
                r#"{"direction":"input","endpoint_id":"ep","last_known_name":"Mic","extra":1}"#,
            )
            .is_err()
        );
    }
}
