//! 媒体目录的选择策略。时间、会话和系统焦点由调用方提供。
#![forbid(unsafe_code)]

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

pub mod activation;
pub mod kugou;
pub mod kugou_sig;
pub mod netease;
pub mod replay;
pub mod smtc_recovery;

const BROWSER_GRACE_MS: u64 = 3_000;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Candidate {
    pub key: String,
    pub source_id: String,
    pub playing: bool,
    #[serde(default)]
    pub recovering: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SelectionMode {
    #[default]
    Automatic,
    LatestSession,
    PreferredApplication {
        source_id: String,
    },
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Policy {
    #[serde(default)]
    pub selection: SelectionMode,
    /// `None` 关闭过滤，空列表禁止所有来源。
    #[serde(default)]
    pub allowed_sources: Option<Vec<String>>,
}

pub fn source_id(value: &str) -> String {
    let normalized = value.trim().to_ascii_lowercase();
    let normalized = normalized
        .strip_suffix(".exe")
        .filter(|stem| !stem.is_empty())
        .unwrap_or(&normalized);
    match normalized {
        "top.izuna.foliamajor" | "folia" => "folia".into(),
        alias if netease::matches_normalized(alias) => netease::SOURCE_ID.into(),
        alias if kugou::matches_normalized(alias) => kugou::SOURCE_ID.into(),
        canonical => canonical.into(),
    }
}

impl Policy {
    pub fn allows(&self, id: &str) -> bool {
        self.allowed_sources.as_ref().is_none_or(|allowed| {
            let canonical = source_id(id);
            allowed.iter().any(|id| source_id(id) == canonical)
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct Observation {
    pub sequence: u64,
    pub now_ms: u64,
    pub focused_key: Option<String>,
    pub candidates: Vec<Candidate>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Selection {
    pub key: Option<String>,
    #[serde(default)]
    pub manual: bool,
    #[serde(default)]
    pub recovering: bool,
}

#[derive(Default)]
pub struct Directory {
    last_observation: Option<(u64, u64)>,
    policy: Policy,
    candidates: Vec<Candidate>,
    history: HashMap<String, History>,
    selected: Option<String>,
    manual: bool,
}

struct History {
    source_id: String,
    added: Option<u64>,
    playback: u64,
    was_playing: bool,
    missing_at_ms: Option<u64>,
}

impl Directory {
    /// 接受完整目录。返回 `false` 表示重复或过期事件，输入有误时不改变状态。
    pub fn observe(
        &mut self,
        mut observation: Observation,
        policy: Policy,
    ) -> Result<bool, &'static str> {
        if let Some((last_sequence, last_ms)) = self.last_observation {
            if observation.sequence <= last_sequence {
                return Ok(false);
            }
            if observation.now_ms < last_ms {
                return Err("observation clock moved backwards");
            }
        }
        let mut keys = HashSet::new();
        if observation.candidates.iter().any(|item| {
            item.key.trim().is_empty()
                || item.source_id.trim().is_empty()
                || !keys.insert(&item.key)
        }) {
            return Err("candidate keys and source IDs must be nonempty, and keys must be unique");
        }
        observation.candidates.retain_mut(|item| {
            item.source_id = source_id(&item.source_id);
            policy.allows(&item.source_id)
        });
        if self.policy != policy {
            self.manual = false;
        }
        self.policy = policy;
        let (added, playback) = self.update_history(&observation);
        let activity = added || (self.policy.selection != SelectionMode::LatestSession && playback);
        self.manual &= !activity;
        self.candidates = observation.candidates;
        self.last_observation = Some((observation.sequence, observation.now_ms));

        let current = self.current();
        let keep_current =
            current.is_some_and(|item| self.manual || (item.recovering && !activity));
        let wait_for_browser = current.is_none()
            && !activity
            && self.selected.as_ref().is_some_and(|key| {
                self.history
                    .get(key)
                    .is_some_and(|entry| entry.missing_at_ms.is_some())
            });
        if !keep_current && !wait_for_browser {
            self.manual = false;
            self.selected = self
                .automatic(observation.focused_key.as_deref())
                .map(|item| item.key.clone());
        }
        Ok(true)
    }

    /// 在当前允许的候选中手选。候选已离开目录时保持原选择。
    pub fn select(&mut self, key: &str) -> bool {
        if !self.candidates.iter().any(|item| item.key == key) {
            return false;
        }
        self.selected = Some(key.to_owned());
        self.manual = true;
        true
    }

    pub fn selection(&self) -> Selection {
        Selection {
            key: self.current().map(|item| item.key.clone()),
            manual: self.manual,
            recovering: self
                .current()
                .map_or(self.selected.is_some(), |item| item.recovering),
        }
    }

    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    fn current(&self) -> Option<&Candidate> {
        let key = self.selected.as_ref()?;
        self.candidates.iter().find(|item| &item.key == key)
    }

    fn update_history(&mut self, observation: &Observation) -> (bool, bool) {
        let present: HashMap<_, _> = observation
            .candidates
            .iter()
            .map(|item| (item.key.as_str(), item.source_id.as_str()))
            .collect();
        self.history.retain(|key, entry| {
            if !self.policy.allows(&entry.source_id)
                || entry
                    .missing_at_ms
                    .is_some_and(|since| observation.now_ms - since >= BROWSER_GRACE_MS)
            {
                return false;
            }
            if let Some(id) = present.get(key.as_str()) {
                return *id == entry.source_id;
            }
            entry.missing_at_ms.get_or_insert(observation.now_ms);
            is_browser(&entry.source_id)
        });

        let mut added = false;
        let mut playback = false;
        for item in &observation.candidates {
            if !self.history.contains_key(&item.key) {
                self.restore_browser(item, &observation.candidates);
            }
            let entry = self
                .history
                .entry(item.key.clone())
                .or_insert_with(|| History {
                    source_id: item.source_id.clone(),
                    added: None,
                    playback: 0,
                    was_playing: false,
                    missing_at_ms: None,
                });
            let restored = entry.missing_at_ms.take().is_some();
            if item.recovering {
                continue;
            }
            let other = self.selected.as_deref() != Some(&item.key);
            if entry.added.is_none() {
                entry.added = Some(observation.sequence);
                added |= self.last_observation.is_some() && other;
            }
            if item.playing && !entry.was_playing && !restored {
                entry.playback = observation.sequence;
                playback |= other;
            }
            entry.was_playing = item.playing;
        }
        (added, playback)
    }

    fn restore_browser(&mut self, item: &Candidate, candidates: &[Candidate]) {
        if !is_browser(&item.source_id)
            || candidates
                .iter()
                .filter(|other| other.source_id == item.source_id)
                .count()
                != 1
        {
            return;
        }
        let mut matching = self
            .history
            .iter()
            .filter(|(_, entry)| entry.source_id == item.source_id);
        if let Some((old_key, entry)) = matching.next()
            && entry.missing_at_ms.is_some()
            && matching.next().is_none()
        {
            let old_key = old_key.clone();
            if let Some(entry) = self.history.remove(&old_key) {
                if self.selected.as_ref() == Some(&old_key) {
                    self.selected = Some(item.key.clone());
                }
                self.history.insert(item.key.clone(), entry);
            }
        }
    }

    fn automatic(&self, focus: Option<&str>) -> Option<&Candidate> {
        let current = self
            .current()
            .filter(|item| self.history[&item.key].added.is_some());
        let available = self.candidates.iter().filter(|item| !item.recovering);
        if let SelectionMode::PreferredApplication {
            source_id: preferred,
        } = &self.policy.selection
        {
            let preferred = source_id(preferred);
            let matches = |item: &&Candidate| {
                item.source_id == preferred && self.history[&item.key].added.is_some()
            };
            if let Some(candidate) = current.filter(matches).or_else(|| {
                self.best(self.candidates.iter().filter(matches), focus, |entry| {
                    entry.added.unwrap_or_default()
                })
            }) {
                return Some(candidate);
            }
        }
        if self.policy.selection == SelectionMode::LatestSession {
            return self
                .best(available, focus, |entry| entry.added.unwrap_or_default())
                .or(current);
        }
        self.best(
            available.clone().filter(|item| item.playing),
            focus,
            |entry| entry.playback,
        )
        .or(current)
        .or_else(|| self.best(available, focus, |_| 0))
    }

    fn best<'a>(
        &self,
        items: impl Iterator<Item = &'a Candidate>,
        focus: Option<&str>,
        sequence: fn(&History) -> u64,
    ) -> Option<&'a Candidate> {
        items.min_by_key(|&item| {
            let key = item.key.as_str();
            (
                Reverse(sequence(&self.history[key])),
                Reverse(Some(key) == self.selected.as_deref()),
                Reverse(Some(key) == focus),
                key,
            )
        })
    }
}

fn is_browser(id: &str) -> bool {
    ["chrome", "msedge", "microsoftedge", "firefox"]
        .iter()
        .any(|name| id.contains(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_id_strips_exe_suffix_and_normalizes_known_aliases() {
        assert_eq!(source_id("Spotify.exe"), "spotify");
        assert_eq!(source_id(" spotify "), "spotify");
        assert_eq!(source_id("SPOTIFY.EXE"), "spotify");
        assert_eq!(source_id("Folia.exe"), "folia");
        assert_eq!(source_id("folia"), "folia");
        assert_eq!(source_id("top.izuna.foliamajor"), "folia");
        assert_eq!(source_id("CloudMusic.exe"), netease::SOURCE_ID);
        assert_eq!(source_id("NetEaseCloudMusic.exe"), netease::SOURCE_ID);
        assert_eq!(source_id("KuGou.exe"), kugou::SOURCE_ID);
        assert_eq!(source_id("KGMusic.exe"), kugou::SOURCE_ID);
        assert_eq!(source_id(".exe"), ".exe");

        let policy = Policy {
            selection: SelectionMode::PreferredApplication {
                source_id: "Spotify.exe".into(),
            },
            allowed_sources: Some(vec!["spotify".into(), "other.exe".into()]),
        };
        assert!(policy.allows("SPOTIFY.EXE"));
        assert!(policy.allows("other"));

        let mut directory = Directory::default();
        assert!(
            directory
                .observe(
                    Observation {
                        sequence: 1,
                        now_ms: 100,
                        focused_key: None,
                        candidates: vec![
                            Candidate {
                                key: "other".into(),
                                source_id: "other.exe".into(),
                                playing: true,
                                recovering: false,
                            },
                            Candidate {
                                key: "sp".into(),
                                source_id: "spotify".into(),
                                playing: false,
                                recovering: false,
                            },
                        ],
                    },
                    policy,
                )
                .unwrap()
        );
        assert_eq!(directory.selection().key.as_deref(), Some("sp"));
    }

    #[test]
    fn kugou_caption_parses_artists_and_rejects_idle_titles() {
        assert_eq!(
            kugou::parse_caption("周杰伦、费玉清 - 千里之外 - 酷狗音乐"),
            Some(("千里之外", "周杰伦,费玉清".into()))
        );
        assert_eq!(
            kugou::parse_caption("  晴天 - 酷狗音乐  "),
            Some(("晴天", String::new()))
        );
        assert_eq!(kugou::parse_caption("酷狗音乐"), None);
        assert_eq!(kugou::parse_caption(" - 酷狗音乐"), None);
        assert_eq!(kugou::parse_caption("Other Window"), None);
    }

    #[test]
    fn embedded_replay_and_netease_fixtures_pass() {
        for raw in [
            include_str!("../fixtures/selection.json"),
            include_str!("../fixtures/modes.json"),
            include_str!("../fixtures/browser-recovery.json"),
        ] {
            let fixture: replay::Fixture = serde_json::from_str(raw).unwrap();
            let mismatches = replay::run(fixture).unwrap();
            assert!(
                mismatches.is_empty(),
                "unexpected replay mismatch: {}",
                serde_json::to_string(&mismatches).unwrap()
            );
        }

        #[derive(Deserialize)]
        struct NeteaseFixture {
            metadata_checks: Vec<MetadataCheck>,
        }

        #[derive(Deserialize)]
        struct MetadataCheck {
            identity: String,
            playing_list: Option<String>,
            fm_queue: Option<String>,
            expected_title: Option<String>,
            expected: Option<netease::TrackMetadata>,
        }

        let netease_fixture: NeteaseFixture =
            serde_json::from_str(include_str!("../fixtures/netease-metadata.json")).unwrap();
        for check in netease_fixture.metadata_checks {
            let actual = netease::resolve_track(
                check.playing_list.as_deref().map(str::as_bytes),
                check.fm_queue.as_deref().map(str::as_bytes),
                &check.identity,
                check.expected_title.as_deref(),
            );
            assert_eq!(actual, check.expected, "identity {}", check.identity);
        }
    }
}
