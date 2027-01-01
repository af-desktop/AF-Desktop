//! M2 插件清单、内置目录与安装启用状态契约。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCategory {
    Media,
    Productivity,
    Desktop,
    Entertainment,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginInstallState {
    BuiltinEnabled,
    NotInstalled,
    InstalledDisabled,
    Enabled,
    Quarantined,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub id: String,
    pub name_zh: String,
    pub description_zh: String,
    pub version: String,
    pub protocol_version: u32,
    pub category: PluginCategory,
    pub builtin_default: bool,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginEntry {
    pub manifest: PluginManifest,
    pub state: PluginInstallState,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PluginSettings {
    pub installed: BTreeSet<String>,
    pub enabled: BTreeSet<String>,
    pub disabled_builtins: BTreeSet<String>,
}

impl PluginSettings {
    pub fn resolve_state(&self, manifest: &PluginManifest) -> PluginInstallState {
        if manifest.builtin_default {
            if self.disabled_builtins.contains(&manifest.id) {
                PluginInstallState::InstalledDisabled
            } else {
                PluginInstallState::BuiltinEnabled
            }
        } else if !self.installed.contains(&manifest.id) {
            PluginInstallState::NotInstalled
        } else if self.enabled.contains(&manifest.id) {
            PluginInstallState::Enabled
        } else {
            PluginInstallState::InstalledDisabled
        }
    }

    pub fn set_state(&mut self, manifest: &PluginManifest, installed: bool, enabled: bool) {
        if manifest.builtin_default {
            self.installed.remove(&manifest.id);
            self.enabled.remove(&manifest.id);
            if enabled {
                self.disabled_builtins.remove(&manifest.id);
            } else {
                self.disabled_builtins.insert(manifest.id.clone());
            }
        } else if !installed {
            self.installed.remove(&manifest.id);
            self.enabled.remove(&manifest.id);
        } else {
            self.installed.insert(manifest.id.clone());
            if enabled {
                self.enabled.insert(manifest.id.clone());
            } else {
                self.enabled.remove(&manifest.id);
            }
        }
    }
}

pub fn builtin_catalog() -> Vec<PluginManifest> {
    vec![
        PluginManifest {
            id: "media_bar".into(),
            name_zh: "任务栏媒体栏".into(),
            description_zh: "在任务栏展示当前播放信息、歌词、频谱与快捷控制。".into(),
            version: "2.0.0".into(),
            protocol_version: 1,
            category: PluginCategory::Media,
            builtin_default: true,
            entry: None,
            permissions: Vec::new(),
        },
        PluginManifest {
            id: "media_card".into(),
            name_zh: "桌面媒体卡片".into(),
            description_zh: "在桌面层展示可自由摆放的媒体卡片与歌词预览。".into(),
            version: "2.0.0".into(),
            protocol_version: 1,
            category: PluginCategory::Media,
            builtin_default: true,
            entry: None,
            permissions: Vec::new(),
        },
        PluginManifest {
            id: "timer".into(),
            name_zh: "计时器与番茄钟".into(),
            description_zh: "提供倒计时、正计时与番茄专注节奏提醒。".into(),
            version: "2.0.0".into(),
            protocol_version: 1,
            category: PluginCategory::Productivity,
            builtin_default: false,
            entry: None,
            permissions: Vec::new(),
        },
        PluginManifest {
            id: "metrics".into(),
            name_zh: "性能监控".into(),
            description_zh: "在任务栏独立展示 CPU、内存、GPU、进程内存与网络实时状态。".into(),
            version: "2.0.0".into(),
            protocol_version: 1,
            category: PluginCategory::Productivity,
            builtin_default: false,
            entry: None,
            permissions: Vec::new(),
        },
        PluginManifest {
            id: "floating_bar".into(),
            name_zh: "桌面悬浮媒体条".into(),
            description_zh: "支持贴边吸附与横竖排切换的独立悬浮媒体条。".into(),
            version: "2.0.0".into(),
            protocol_version: 1,
            category: PluginCategory::Media,
            builtin_default: false,
            entry: None,
            permissions: Vec::new(),
        },
        PluginManifest {
            id: "desktop_icons".into(),
            name_zh: "桌面图标收纳盒".into(),
            description_zh: "按分区收纳与折叠桌面图标的独立扩展插件。".into(),
            version: "2.0.0".into(),
            protocol_version: 1,
            category: PluginCategory::Desktop,
            builtin_default: false,
            entry: None,
            permissions: Vec::new(),
        },
        PluginManifest {
            id: "window_manager".into(),
            name_zh: "轻分屏窗口管理".into(),
            description_zh: "提供快捷键分屏与窗口停靠布局管理。".into(),
            version: "2.0.0".into(),
            protocol_version: 1,
            category: PluginCategory::Desktop,
            builtin_default: false,
            entry: None,
            permissions: Vec::new(),
        },
        PluginManifest {
            id: "desktop_pet".into(),
            name_zh: "桌面宠物".into(),
            description_zh: "独立进程运行的桌面陪伴角色插件。".into(),
            version: "2.0.0".into(),
            protocol_version: 1,
            category: PluginCategory::Entertainment,
            builtin_default: false,
            entry: None,
            permissions: Vec::new(),
        },
        PluginManifest {
            id: "idle_farm".into(),
            name_zh: "挂机农场".into(),
            description_zh: "独立进程运行的桌面轻量化挂机种植插件。".into(),
            version: "2.0.0".into(),
            protocol_version: 1,
            category: PluginCategory::Entertainment,
            builtin_default: false,
            entry: None,
            permissions: Vec::new(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_catalog_resolves_builtin_media_enabled_and_others_not_installed() {
        let settings = PluginSettings::default();
        let catalog = builtin_catalog();
        assert_eq!(catalog.len(), 9);

        for manifest in &catalog {
            assert_eq!(manifest.protocol_version, 1);
            assert_eq!(manifest.version, "2.0.0");
            let state = settings.resolve_state(manifest);
            if matches!(manifest.id.as_str(), "media_bar" | "media_card") {
                assert!(manifest.builtin_default);
                assert_eq!(state, PluginInstallState::BuiltinEnabled);
            } else {
                assert!(!manifest.builtin_default);
                assert_eq!(state, PluginInstallState::NotInstalled);
            }
        }
    }

    #[test]
    fn builtin_disable_and_reenable_clears_redundant_records() {
        let catalog = builtin_catalog();
        let media_bar = catalog
            .iter()
            .find(|item| item.id == "media_bar")
            .expect("media_bar manifest");

        let mut settings = PluginSettings {
            installed: BTreeSet::from(["media_bar".into()]),
            enabled: BTreeSet::from(["media_bar".into()]),
            disabled_builtins: BTreeSet::new(),
        };

        settings.set_state(media_bar, true, false);
        assert_eq!(
            settings.resolve_state(media_bar),
            PluginInstallState::InstalledDisabled
        );
        assert!(!settings.installed.contains("media_bar"));
        assert!(!settings.enabled.contains("media_bar"));
        assert!(settings.disabled_builtins.contains("media_bar"));

        settings.set_state(media_bar, false, true);
        assert_eq!(
            settings.resolve_state(media_bar),
            PluginInstallState::BuiltinEnabled
        );
        assert!(settings.disabled_builtins.is_empty());
        assert!(settings.installed.is_empty());
        assert!(settings.enabled.is_empty());
    }

    #[test]
    fn optional_plugin_lifecycle_round_trip_and_serde() {
        let catalog = builtin_catalog();
        let timer = catalog
            .iter()
            .find(|item| item.id == "timer")
            .expect("timer manifest");

        let mut settings = PluginSettings::default();
        assert_eq!(
            settings.resolve_state(timer),
            PluginInstallState::NotInstalled
        );

        // Install disabled
        settings.set_state(timer, true, false);
        assert_eq!(
            settings.resolve_state(timer),
            PluginInstallState::InstalledDisabled
        );
        assert!(settings.installed.contains("timer"));
        assert!(!settings.enabled.contains("timer"));

        // Enable
        settings.set_state(timer, true, true);
        assert_eq!(settings.resolve_state(timer), PluginInstallState::Enabled);
        assert!(settings.installed.contains("timer"));
        assert!(settings.enabled.contains("timer"));

        // Disable
        settings.set_state(timer, true, false);
        assert_eq!(
            settings.resolve_state(timer),
            PluginInstallState::InstalledDisabled
        );

        // Uninstall
        settings.set_state(timer, false, true);
        assert_eq!(
            settings.resolve_state(timer),
            PluginInstallState::NotInstalled
        );
        assert!(!settings.installed.contains("timer"));
        assert!(!settings.enabled.contains("timer"));

        let entry = PluginEntry {
            manifest: timer.clone(),
            state: PluginInstallState::Quarantined,
        };
        let encoded = serde_json::to_value(&entry).unwrap();
        assert_eq!(encoded["state"], "quarantined");
        assert_eq!(encoded["manifest"]["category"], "productivity");
        let decoded: PluginEntry = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, entry);

        assert!(serde_json::from_str::<PluginSettings>(r#"{"extra":true}"#).is_err());

        let metrics = catalog
            .iter()
            .find(|item| item.id == "metrics")
            .expect("metrics manifest");
        assert!(!metrics.builtin_default);
        assert_eq!(metrics.category, PluginCategory::Productivity);
        assert_eq!(metrics.entry, None);
        assert_eq!(
            settings.resolve_state(metrics),
            PluginInstallState::NotInstalled
        );
        settings.set_state(metrics, true, true);
        assert_eq!(settings.resolve_state(metrics), PluginInstallState::Enabled);
        settings.set_state(metrics, true, false);
        assert_eq!(
            settings.resolve_state(metrics),
            PluginInstallState::InstalledDisabled
        );
        settings.set_state(metrics, false, false);
        assert_eq!(
            settings.resolve_state(metrics),
            PluginInstallState::NotInstalled
        );
    }
}
