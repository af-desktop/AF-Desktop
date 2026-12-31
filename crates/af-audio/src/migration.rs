//! 音频设备物理容器标识过滤与端点重插偏好/黑名单迁移策略。

use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::device::Direction;

pub const ZERO_GUID: &str = "00000000-0000-0000-0000-000000000000";
pub const SOFTWARE_CONTAINER_GUID: &str = "00000000-0000-0000-ffff-ffffffffffff";

/// 校验并规范化设备物理容器 GUID，过滤空值、全零、软件占位与非法格式。
pub fn physical_container_guid(guid: Option<&str>) -> Option<String> {
    let trimmed = guid?.trim();
    let unwrapped = trimmed
        .strip_prefix('{')
        .and_then(|value| value.strip_suffix('}'))
        .unwrap_or(trimmed);
    let bytes = unwrapped.as_bytes();
    if bytes.len() != 36 {
        return None;
    }
    for (idx, &byte) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return None;
            }
        } else if !byte.is_ascii_hexdigit() {
            return None;
        }
    }
    let normalized = unwrapped.to_ascii_lowercase();
    if normalized == ZERO_GUID || normalized == SOFTWARE_CONTAINER_GUID {
        return None;
    }
    Some(normalized)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSnapshot {
    pub endpoint_id: String,
    pub system_name: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceExclusion {
    pub endpoint_id: String,
    pub display_name: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevicePreference {
    pub direction: Direction,
    pub endpoint_id: String,
    #[serde(default)]
    pub last_known_name: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceSettings {
    pub preferences: Vec<DevicePreference>,
    pub output_blacklist: Vec<DeviceExclusion>,
    pub input_blacklist: Vec<DeviceExclusion>,
}

impl DeviceSettings {
    /// 规范化字段空白、移除空端点并按大小写不敏感去重（保留首个）。
    pub fn normalize(&self) -> Self {
        let mut seen_prefs = BTreeSet::new();
        let mut preferences = Vec::with_capacity(self.preferences.len());
        for pref in &self.preferences {
            let endpoint_id = pref.endpoint_id.trim();
            if endpoint_id.is_empty() {
                continue;
            }
            if !seen_prefs.insert((pref.direction, endpoint_id.to_ascii_lowercase())) {
                continue;
            }
            preferences.push(DevicePreference {
                direction: pref.direction,
                endpoint_id: endpoint_id.to_string(),
                last_known_name: pref.last_known_name.trim().to_string(),
                alias: pref.alias.trim().to_string(),
                pinned: pref.pinned,
            });
        }

        Self {
            preferences,
            output_blacklist: normalize_blacklist(&self.output_blacklist),
            input_blacklist: normalize_blacklist(&self.input_blacklist),
        }
    }
}

fn normalize_blacklist(items: &[DeviceExclusion]) -> Vec<DeviceExclusion> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::with_capacity(items.len());
    for item in items {
        let endpoint_id = item.endpoint_id.trim();
        if endpoint_id.is_empty() {
            continue;
        }
        if !seen.insert(endpoint_id.to_ascii_lowercase()) {
            continue;
        }
        normalized.push(DeviceExclusion {
            endpoint_id: endpoint_id.to_string(),
            display_name: item.display_name.trim().to_string(),
        });
    }
    normalized
}

/// 按唯一同名 OS 端点对失效偏好与黑名单执行迁移对账，返回更新后配置及是否变更。
pub fn reconcile(
    current: &DeviceSettings,
    direction: Direction,
    all_os_devices: &[DeviceSnapshot],
) -> (DeviceSettings, bool) {
    let normalized = current.normalize();

    let mut all_os_ids = HashSet::new();
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    let mut candidates = Vec::new();
    for device in all_os_devices {
        let endpoint_id = device.endpoint_id.trim();
        if endpoint_id.is_empty() {
            continue;
        }
        all_os_ids.insert(endpoint_id.to_ascii_lowercase());

        let system_name = device.system_name.trim();
        if system_name.is_empty() {
            continue;
        }
        let name_key = system_name.to_ascii_lowercase();
        *name_counts.entry(name_key.clone()).or_insert(0) += 1;
        candidates.push((endpoint_id.to_string(), system_name.to_string(), name_key));
    }

    let unique_devices: Vec<(String, String)> = candidates
        .into_iter()
        .filter(|(_, _, name_key)| name_counts.get(name_key).copied() == Some(1))
        .map(|(endpoint_id, system_name, _)| (endpoint_id, system_name))
        .collect();

    let mut preferences = normalized.preferences.clone();
    let mut blacklist = match direction {
        Direction::Output => normalized.output_blacklist.clone(),
        Direction::Input => normalized.input_blacklist.clone(),
    };
    let mut changed = false;

    for (target_id, target_name) in &unique_devices {
        let has_new_pref = preferences.iter().any(|pref| {
            pref.direction == direction && pref.endpoint_id.eq_ignore_ascii_case(target_id)
        });
        let has_new_blacklist = blacklist
            .iter()
            .any(|item| item.endpoint_id.eq_ignore_ascii_case(target_id));

        let defunct_pref_indices: Vec<usize> = preferences
            .iter()
            .enumerate()
            .filter(|(_, pref)| {
                pref.direction == direction
                    && !all_os_ids.contains(&pref.endpoint_id.to_ascii_lowercase())
                    && pref
                        .last_known_name
                        .trim()
                        .eq_ignore_ascii_case(target_name)
            })
            .map(|(idx, _)| idx)
            .collect();

        let defunct_blacklist_indices: Vec<usize> = blacklist
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                !all_os_ids.contains(&item.endpoint_id.to_ascii_lowercase())
                    && item.display_name.trim().eq_ignore_ascii_case(target_name)
            })
            .map(|(idx, _)| idx)
            .collect();

        if defunct_pref_indices.is_empty() && defunct_blacklist_indices.is_empty() {
            continue;
        }

        let inherited_alias = defunct_pref_indices
            .iter()
            .rev()
            .map(|&idx| preferences[idx].alias.trim())
            .find(|alias| !alias.is_empty())
            .unwrap_or("")
            .to_string();

        if !has_new_pref && !has_new_blacklist {
            // 场景 A：新端点无既有记录，原位替换首个失效项并清理其余失效项。
            if let Some(&first) = defunct_blacklist_indices.first() {
                blacklist[first] = DeviceExclusion {
                    endpoint_id: target_id.clone(),
                    display_name: target_name.clone(),
                };
                for &idx in defunct_blacklist_indices[1..].iter().rev() {
                    blacklist.remove(idx);
                }
                changed = true;
            }
            if let Some(&first) = defunct_pref_indices.first() {
                let pinned = defunct_pref_indices
                    .iter()
                    .any(|&idx| preferences[idx].pinned);
                preferences[first] = DevicePreference {
                    direction,
                    endpoint_id: target_id.clone(),
                    last_known_name: target_name.clone(),
                    alias: inherited_alias,
                    pinned,
                };
                for &idx in defunct_pref_indices[1..].iter().rev() {
                    preferences.remove(idx);
                }
                changed = true;
            }
        } else if has_new_blacklist {
            // 场景 B：新端点已在黑名单，清理失效黑名单并合并失效偏好。
            if !defunct_blacklist_indices.is_empty() {
                for &idx in defunct_blacklist_indices.iter().rev() {
                    blacklist.remove(idx);
                }
                changed = true;
            }
            if !defunct_pref_indices.is_empty() {
                merge_preferences_into_existing(
                    &mut preferences,
                    direction,
                    target_id,
                    target_name,
                    &defunct_pref_indices,
                    &inherited_alias,
                    &mut changed,
                );
            }
        } else if !defunct_pref_indices.is_empty() {
            // 场景 C：新端点已有偏好且不在黑名单，不自动拉黑，仅合并失效偏好。
            merge_preferences_into_existing(
                &mut preferences,
                direction,
                target_id,
                target_name,
                &defunct_pref_indices,
                &inherited_alias,
                &mut changed,
            );
        }
    }

    if !changed {
        return (normalized, false);
    }

    let mut updated = normalized;
    updated.preferences = preferences;
    match direction {
        Direction::Output => updated.output_blacklist = blacklist,
        Direction::Input => updated.input_blacklist = blacklist,
    }
    (updated.normalize(), true)
}

fn merge_preferences_into_existing(
    preferences: &mut Vec<DevicePreference>,
    direction: Direction,
    target_id: &str,
    target_name: &str,
    defunct_pref_indices: &[usize],
    inherited_alias: &str,
    changed: &mut bool,
) {
    let existing_new_idx = preferences.iter().position(|pref| {
        pref.direction == direction && pref.endpoint_id.eq_ignore_ascii_case(target_id)
    });

    if let Some(existing_idx) = existing_new_idx {
        if preferences[existing_idx].alias.trim().is_empty() && !inherited_alias.is_empty() {
            preferences[existing_idx].last_known_name = target_name.to_string();
            preferences[existing_idx].alias = inherited_alias.to_string();
            *changed = true;
        }
        for &idx in defunct_pref_indices.iter().rev() {
            preferences.remove(idx);
        }
        *changed = true;
    } else if let Some(&first) = defunct_pref_indices.first() {
        let pinned = defunct_pref_indices
            .iter()
            .any(|&idx| preferences[idx].pinned);
        preferences[first] = DevicePreference {
            direction,
            endpoint_id: target_id.to_string(),
            last_known_name: target_name.to_string(),
            alias: inherited_alias.to_string(),
            pinned,
        };
        for &idx in defunct_pref_indices[1..].iter().rev() {
            preferences.remove(idx);
        }
        *changed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(endpoint_id: &str, system_name: &str) -> DeviceSnapshot {
        DeviceSnapshot {
            endpoint_id: endpoint_id.into(),
            system_name: system_name.into(),
        }
    }

    fn pref(
        direction: Direction,
        endpoint_id: &str,
        last_known_name: &str,
        alias: &str,
        pinned: bool,
    ) -> DevicePreference {
        DevicePreference {
            direction,
            endpoint_id: endpoint_id.into(),
            last_known_name: last_known_name.into(),
            alias: alias.into(),
            pinned,
        }
    }

    fn excl(endpoint_id: &str, display_name: &str) -> DeviceExclusion {
        DeviceExclusion {
            endpoint_id: endpoint_id.into(),
            display_name: display_name.into(),
        }
    }

    #[test]
    fn physical_container_guid_filters_and_normalizes() {
        assert_eq!(
            physical_container_guid(Some("AABBCCDD-1122-3344-5566-77889900AABB")),
            Some("aabbccdd-1122-3344-5566-77889900aabb".into())
        );
        assert_eq!(
            physical_container_guid(Some("  {A1B2C3D4-E5F6-0123-4567-89ABCDEF0123}  ")),
            Some("a1b2c3d4-e5f6-0123-4567-89abcdef0123".into())
        );

        assert_eq!(physical_container_guid(None), None);
        assert_eq!(physical_container_guid(Some("")), None);
        assert_eq!(physical_container_guid(Some("   ")), None);
        assert_eq!(physical_container_guid(Some(ZERO_GUID)), None);
        assert_eq!(
            physical_container_guid(Some("{00000000-0000-0000-0000-000000000000}")),
            None
        );
        assert_eq!(
            physical_container_guid(Some("{00000000-0000-0000-FFFF-FFFFFFFFFFFF}")),
            None
        );
        assert_eq!(physical_container_guid(Some(SOFTWARE_CONTAINER_GUID)), None);
        assert_eq!(
            physical_container_guid(Some("{aabbccdd-1122-3344-5566-77889900aabb")),
            None
        );
        assert_eq!(
            physical_container_guid(Some("aabbccdd-1122-3344-5566-77889900aabg")),
            None
        );
        assert_eq!(
            physical_container_guid(Some("aabbccdd11223344556677889900aabb")),
            None
        );
        assert_eq!(
            physical_container_guid(Some("aabbccdd-1122-3344-5566-77889900aa-b")),
            None
        );
    }

    #[test]
    fn normalize_trims_drops_empty_and_dedups_case_insensitively() {
        let settings = DeviceSettings {
            preferences: vec![
                pref(Direction::Output, "  ", "Empty", "", false),
                pref(Direction::Output, " {EP-1} ", " Speakers ", " 音箱 ", true),
                pref(Direction::Output, "{ep-1}", "Dup", "不应覆盖", false),
                pref(Direction::Input, "{ep-1}", "Mic", "麦克风", false),
            ],
            output_blacklist: vec![
                excl("", "Empty"),
                excl(" {OUT-1} ", " Monitor "),
                excl("{out-1}", "Monitor Dup"),
            ],
            input_blacklist: vec![excl(" {IN-1} ", " Virtual Mic "), excl("{in-1}", "Dup")],
        };

        let normalized = settings.normalize();
        assert_eq!(
            normalized.preferences,
            vec![
                pref(Direction::Output, "{EP-1}", "Speakers", "音箱", true),
                pref(Direction::Input, "{ep-1}", "Mic", "麦克风", false),
            ]
        );
        assert_eq!(
            normalized.output_blacklist,
            vec![excl("{OUT-1}", "Monitor")]
        );
        assert_eq!(
            normalized.input_blacklist,
            vec![excl("{IN-1}", "Virtual Mic")]
        );
    }

    #[test]
    fn scenario_a_migrates_defunct_preferences_and_blacklist_in_place() {
        let current = DeviceSettings {
            preferences: vec![
                pref(Direction::Output, "{keep}", "Other", "保留", false),
                pref(Direction::Output, "{old-1}", "USB DAC", "旧别名", true),
                pref(Direction::Output, "{old-2}", "usb dac", "新别名", false),
                pref(Direction::Output, "{old-3}", "USB DAC", "   ", false),
                pref(Direction::Input, "{in-old}", "USB DAC", "输入不混", false),
            ],
            output_blacklist: vec![
                excl("{old-1}", "USB DAC"),
                excl("{old-2}", "usb dac"),
                excl("{keep-bl}", "Other"),
            ],
            input_blacklist: vec![excl("{in-old}", "USB DAC")],
        };

        let os = vec![snap("{keep}", "Other"), snap("{new-1}", "USB DAC")];
        let (updated, changed) = reconcile(&current, Direction::Output, &os);

        assert!(changed);
        assert_eq!(
            updated.preferences,
            vec![
                pref(Direction::Output, "{keep}", "Other", "保留", false),
                pref(Direction::Output, "{new-1}", "USB DAC", "新别名", true),
                pref(Direction::Input, "{in-old}", "USB DAC", "输入不混", false),
            ]
        );
        assert_eq!(
            updated.output_blacklist,
            vec![excl("{new-1}", "USB DAC"), excl("{keep-bl}", "Other")]
        );
        assert_eq!(updated.input_blacklist, vec![excl("{in-old}", "USB DAC")]);
    }

    #[test]
    fn scenario_b_cleans_defunct_blacklist_and_merges_or_replaces_preferences() {
        // 情况 B1：新端点已在黑名单，且尚无新偏好 -> 原位替换失效偏好，删除失效黑名单。
        let current = DeviceSettings {
            preferences: vec![
                pref(Direction::Output, "{old-1}", "Headset", "耳机", true),
                pref(Direction::Output, "{old-2}", "headset", "", false),
            ],
            output_blacklist: vec![excl("{old-1}", "Headset"), excl("{new-1}", "Headset")],
            input_blacklist: vec![],
        };
        let os = vec![snap("{NEW-1}", "Headset")];
        let (updated, changed) = reconcile(&current, Direction::Output, &os);

        assert!(changed);
        assert_eq!(updated.output_blacklist, vec![excl("{new-1}", "Headset")]);
        assert_eq!(
            updated.preferences,
            vec![pref(Direction::Output, "{NEW-1}", "Headset", "耳机", true)]
        );

        // 情况 B2：新端点已在黑名单且已有空别名偏好 -> 继承失效偏好别名并清理失效项。
        let current_with_pref = DeviceSettings {
            preferences: vec![
                pref(Direction::Output, "{old-1}", "Headset", "游戏耳机", false),
                pref(Direction::Output, "{new-1}", "Old Name", "", false),
            ],
            output_blacklist: vec![excl("{old-1}", "Headset"), excl("{new-1}", "Headset")],
            input_blacklist: vec![],
        };
        let (updated_b2, changed_b2) = reconcile(&current_with_pref, Direction::Output, &os);

        assert!(changed_b2);
        assert_eq!(
            updated_b2.output_blacklist,
            vec![excl("{new-1}", "Headset")]
        );
        assert_eq!(
            updated_b2.preferences,
            vec![pref(
                Direction::Output,
                "{new-1}",
                "Headset",
                "游戏耳机",
                false
            )]
        );
    }

    #[test]
    fn scenario_c_never_auto_blacklists_and_merges_only_when_defunct_prefs_exist() {
        // 仅有失效黑名单而无失效偏好：不自动拉黑，无变化。
        let only_blacklist = DeviceSettings {
            preferences: vec![pref(Direction::Output, "{new-1}", "Desk", "桌面", false)],
            output_blacklist: vec![excl("{old-1}", "Desk")],
            input_blacklist: vec![],
        };
        let os = vec![snap("{NEW-1}", "Desk")];
        let (res_no_change, changed_no_change) = reconcile(&only_blacklist, Direction::Output, &os);

        assert!(!changed_no_change);
        assert_eq!(
            res_no_change.output_blacklist,
            vec![excl("{old-1}", "Desk")]
        );

        // 同时有失效偏好与失效黑名单：保留失效黑名单，仅合并偏好且不覆盖已有非空别名。
        let with_existing_alias = DeviceSettings {
            preferences: vec![
                pref(Direction::Output, "{old-1}", "Desk", "旧别名", false),
                pref(Direction::Output, "{new-1}", "Desk", "现有别名", true),
            ],
            output_blacklist: vec![excl("{old-1}", "Desk")],
            input_blacklist: vec![],
        };
        let (res_merged, changed_merged) = reconcile(&with_existing_alias, Direction::Output, &os);

        assert!(changed_merged);
        assert_eq!(res_merged.output_blacklist, vec![excl("{old-1}", "Desk")]);
        assert_eq!(
            res_merged.preferences,
            vec![pref(Direction::Output, "{new-1}", "Desk", "现有别名", true)]
        );
    }

    #[test]
    fn duplicate_os_device_names_do_not_migrate() {
        let current = DeviceSettings {
            preferences: vec![pref(
                Direction::Output,
                "{old-1}",
                "USB Audio",
                "外置声卡",
                true,
            )],
            output_blacklist: vec![excl("{old-1}", "USB Audio")],
            input_blacklist: vec![],
        };
        let os = vec![snap("{new-1}", "USB Audio"), snap("{new-2}", "usb audio")];

        let (updated, changed) = reconcile(&current, Direction::Output, &os);
        assert!(!changed);
        assert_eq!(updated, current);
    }

    #[test]
    fn case_insensitive_os_id_prevents_false_defunct_and_returns_false_when_unchanged() {
        let current = DeviceSettings {
            preferences: vec![pref(
                Direction::Input,
                "{MIC-1}",
                "Studio Mic",
                "主麦",
                true,
            )],
            output_blacklist: vec![],
            input_blacklist: vec![excl("{mic-1}", "Studio Mic")],
        };
        let os = vec![snap("{mic-1}", "studio mic")];

        let (updated, changed) = reconcile(&current, Direction::Input, &os);
        assert!(!changed);
        assert_eq!(updated, current);
    }
}
