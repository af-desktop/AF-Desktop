//! 酷狗独立读数与同源 SMTC 的合并。

use af_contract::media::{MediaSession, Timeline};
use af_media::kugou::{SELECTION_KEY, SOURCE_ID};

use super::independent::{
    BackingSession, Continuity, MemorySample, ProcessIdentity, Projection, SmtcFirstMerge,
};

const STALE_GRACE_MS: u64 = 1_500;

#[derive(Debug)]
pub enum Metadata {
    Caption {
        title: String,
        artist: String,
        playing: bool,
    },
    /// 当窗口暂时没有曲名时，内存时间轴只能补充当时的 SMTC 曲目。
    Smtc(BackingSession),
}

#[derive(Debug)]
pub struct Sample {
    pub process: ProcessIdentity,
    pub metadata: Metadata,
    pub timeline: Timeline,
}

impl Sample {
    pub(crate) fn identity(&self) -> String {
        match &self.metadata {
            Metadata::Smtc(origin) => format!("{}:{}", origin.key, origin.generation),
            // 原始时长可区分同名同歌手的不同录音。
            Metadata::Caption { title, artist, .. } => format!(
                "{}\u{1f}{}\u{1f}{}",
                title.trim().to_uppercase(),
                artist.trim().to_uppercase(),
                self.timeline.end_ms,
            ),
        }
    }
}

#[derive(Debug)]
pub enum Reading {
    Absent,
    Present {
        process: ProcessIdentity,
        sample: Option<Sample>,
    },
}

/// 酷狗独立来源状态机：维护 1.5s 短暂失败缓冲与 SMTC 优先的 1.5s 换歌合并窗口。
pub struct Source {
    continuity: Continuity<Sample>,
    merge: SmtcFirstMerge,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            continuity: Continuity::new(STALE_GRACE_MS),
            merge: SmtcFirstMerge::default(),
        }
    }
}

impl Source {
    /// 进程退出或替换立即撤销旧读数；进程仍在但暂时读空时保留最多 1.5 秒。
    pub fn observe(&mut self, reading: Reading, now_ms: u64) {
        let Reading::Present { process, sample } = reading else {
            self.continuity.clear();
            return;
        };
        self.continuity.observe_present(process, sample, now_ms);
    }

    pub fn project(&mut self, sessions: &[MediaSession], now_ms: u64) -> Option<Projection> {
        let current = self.continuity.current(now_ms);
        let (memory, caption_identity) = match current {
            Some((sample, stale, _)) => {
                let identity = sample.identity();
                let (
                    title,
                    artist,
                    playing,
                    can_publish_without_smtc,
                    bound_backing,
                    source_track_id,
                    caption_pair,
                ) = match &sample.metadata {
                    Metadata::Caption {
                        title,
                        artist,
                        playing,
                    } => (
                        title.as_str(),
                        artist.as_str(),
                        *playing,
                        true,
                        None,
                        Some(identity.clone()),
                        Some((title.as_str(), artist.as_str())),
                    ),
                    Metadata::Smtc(origin) => ("", "", false, false, Some(origin), None, None),
                };
                (
                    Some(MemorySample {
                        process: sample.process,
                        memory_id: identity,
                        title,
                        artist,
                        album: "",
                        playing,
                        timeline: sample.timeline,
                        source_track_id,
                        netease_metadata_origin: None,
                        stale,
                        can_publish_without_smtc,
                        bound_backing,
                        mismatch_title: title,
                    }),
                    caption_pair,
                )
            }
            None => (None, None),
        };
        self.merge.merge(
            sessions,
            SOURCE_ID,
            SELECTION_KEY,
            now_ms,
            memory,
            |track| {
                caption_identity.is_some_and(|(title, artist)| {
                    !title.trim().is_empty()
                        && title.trim().to_lowercase() == track.title.trim().to_lowercase()
                        && artists_match(artist, &track.artist)
                })
            },
        )
    }
}

pub(crate) fn artists_match(expected: &str, actual: &str) -> bool {
    let split = |value: &str| {
        value
            .split([',', '、'])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    let expected = split(expected);
    let actual = split(actual);
    !expected.is_empty() && (actual == expected || (actual.len() == 1 && actual[0] == expected[0]))
}

#[cfg(test)]
mod tests;
