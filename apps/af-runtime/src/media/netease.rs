//! 网易云独立读数与 SMTC 快照的合并。状态机只接收调用方提交的读数和单调时间。

use af_contract::media::{MediaSession, Timeline, Track};
use af_media::netease::{SELECTION_KEY, SOURCE_ID, TrackMetadata, titles_match};

use super::independent::{
    Continuity, MemorySample, ProcessIdentity, Projection, SmtcFirstMerge, backing_smtc, recovering,
};

const STALE_GRACE_MS: u64 = 3_000;

/// 独立适配器提交的播放读数。专区漫游缺失元数据时 `metadata` 可为 `None`，由合并层的 SMTC 通道补齐。
#[derive(Debug)]
pub struct Sample {
    pub track_id: String,
    pub metadata: Option<TrackMetadata>,
    pub playing: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub sampled_at_unix_ms: i64,
}

/// 内存元数据缺失时必须至少存在可显示的 SMTC 曲名，否则拒绝发布仅含空标题的进度条。
pub(crate) fn can_publish_timeline_only(
    has_metadata_title: bool,
    smtc_title: Option<&str>,
) -> bool {
    has_metadata_title || smtc_title.is_some_and(|title| !title.trim().is_empty())
}

#[derive(Debug)]
pub enum Reading {
    Absent,
    Present {
        process: ProcessIdentity,
        sample: Option<Sample>,
    },
}

/// 网易云独立来源状态机：维护 3s 短暂失败缓冲与 SMTC 优先的 1.5s 换歌合并窗口。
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
    /// 进程退出或替换立即撤销旧读数。暂时未读到曲目时冻结最后一份读数。
    pub fn observe(&mut self, reading: Reading, now_ms: u64) {
        let Reading::Present { process, sample } = reading else {
            self.continuity.clear();
            return;
        };
        self.continuity.observe_present(process, sample, now_ms);
    }

    /// 合并一个逻辑来源。其它 SMTC 会话由调用方原样发布。
    pub fn project(&mut self, sessions: &[MediaSession], now_ms: u64) -> Option<Projection> {
        let baseline_track = backing_smtc(sessions, SOURCE_ID)
            .filter(|session| !recovering(session))
            .and_then(|session| session.track.as_ref());
        let memory = self
            .continuity
            .current(now_ms)
            .and_then(|(sample, stale, process)| {
                let process = process?;
                if let Some(meta) = &sample.metadata
                    && meta.resolved_by_index
                    && baseline_track.is_none_or(|track| !titles_match(&track.title, &meta.title))
                {
                    return None;
                }
                let (title, artist, album, origin, can_publish_without_smtc, mismatch_title) =
                    match &sample.metadata {
                        Some(meta) => (
                            meta.title.as_str(),
                            meta.artists.as_str(),
                            meta.album.as_str(),
                            Some(meta.origin),
                            !meta.title.trim().is_empty(),
                            meta.title.as_str(),
                        ),
                        None => ("", "", "", None, false, sample.track_id.as_str()),
                    };
                Some((
                    MemorySample {
                        process,
                        memory_id: sample.track_id.clone(),
                        title,
                        artist,
                        album,
                        playing: sample.playing,
                        timeline: Timeline {
                            start_ms: 0,
                            end_ms: sample.duration_ms,
                            position_ms: sample.position_ms,
                            updated_at_unix_ms: Some(sample.sampled_at_unix_ms),
                        },
                        source_track_id: Some(sample.track_id.clone()),
                        netease_metadata_origin: origin,
                        stale,
                        can_publish_without_smtc,
                        bound_backing: None,
                        mismatch_title,
                    },
                    sample.metadata.as_ref(),
                ))
            });
        let (memory_sample, metadata) = match memory {
            Some((sample, metadata)) => (Some(sample), metadata),
            None => (None, None),
        };
        self.merge.merge(
            sessions,
            SOURCE_ID,
            SELECTION_KEY,
            now_ms,
            memory_sample,
            |smtc| metadata.is_some_and(|meta| same_track_metadata(meta, smtc)),
        )
    }

    /// 当内存侧仍有读数但合并结果不含网易云会话时，返回具体丢弃原因。
    pub fn diagnose_empty(
        &mut self,
        sessions: &[MediaSession],
        now_ms: u64,
    ) -> Option<&'static str> {
        let (sample, _, _) = self.continuity.current(now_ms)?;
        let baseline_track = backing_smtc(sessions, SOURCE_ID)
            .filter(|session| !recovering(session))
            .and_then(|session| session.track.as_ref());
        if let Some(meta) = &sample.metadata
            && meta.resolved_by_index
            && baseline_track.is_none_or(|track| !titles_match(&track.title, &meta.title))
        {
            return Some("resolved_by_index_without_smtc");
        }
        let has_metadata_title = sample
            .metadata
            .as_ref()
            .is_some_and(|meta| !meta.title.trim().is_empty());
        let has_baseline_title = baseline_track.is_some_and(|track| !track.title.trim().is_empty());
        if !has_metadata_title && !has_baseline_title {
            return Some("timeline_only_without_smtc");
        }
        Some("projection_dropped_without_smtc")
    }
}

fn same_track_metadata(metadata: &TrackMetadata, smtc: &Track) -> bool {
    let title = metadata.title.trim();
    let artists = metadata.artists.trim();
    let artist = smtc.artist.trim();
    !title.is_empty()
        && title.to_lowercase() == smtc.title.trim().to_lowercase()
        && af_media::netease::artists_overlap(artists, artist)
}

#[cfg(test)]
mod tests;
