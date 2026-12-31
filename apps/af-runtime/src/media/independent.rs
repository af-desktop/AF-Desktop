//! 独立来源共用的 SMTC 路由、短暂失败缓冲、SMTC 优先合并和诊断限频。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use af_contract::media::{MediaAction, MediaSession, Playback, Timeline, Track};
use af_media::netease::MetadataOrigin;

pub(crate) const MAX_READING_AGE_MS: u64 = 500;
pub(crate) const SMTC_HOLD_MS: u64 = 1_500;
const DIAGNOSTIC_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub created_at_100ns: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackingSession {
    pub key: String,
    pub generation: u64,
}

impl From<&MediaSession> for BackingSession {
    fn from(session: &MediaSession) -> Self {
        Self {
            key: session.key.clone(),
            generation: session.generation,
        }
    }
}

pub struct Projection {
    pub view: MediaSession,
    pub backing: Option<BackingSession>,
    pub recovering: bool,
    pub memory_identity: Option<(ProcessIdentity, String)>,
}

pub(crate) fn recovering(session: &MediaSession) -> bool {
    session.track.is_none() || matches!(session.playback, Playback::Unknown | Playback::Closed)
}

pub(crate) fn backing_smtc<'a>(
    sessions: &'a [MediaSession],
    source: &str,
) -> Option<&'a MediaSession> {
    sessions
        .iter()
        .filter(|session| af_media::source_id(&session.source_id) == source)
        .min_by_key(|session| (recovering(session), session.playback != Playback::Playing))
}

pub(crate) fn project_smtc(smtc: &MediaSession, source_id: &str, key: &str) -> Projection {
    let mut view = smtc.clone();
    view.key = key.into();
    view.source_id = source_id.into();
    view.generation = 0;
    let has_duration = view
        .timeline
        .is_some_and(|timeline| timeline.end_ms > timeline.start_ms);
    if !has_duration {
        view.commands.retain(|action| *action != MediaAction::Seek);
    }
    let recovering = recovering(smtc);
    Projection {
        view,
        backing: (!recovering).then(|| BackingSession::from(smtc)),
        recovering,
        memory_identity: None,
    }
}

/// 内存读取临时失败时有界冻结最后快照；进程退出时立即清空。
pub(crate) struct Continuity<S> {
    grace_ms: u64,
    process: Option<ProcessIdentity>,
    last: Option<S>,
    missing_since_ms: Option<u64>,
    last_read_ms: Option<u64>,
}

impl<S> Continuity<S> {
    pub fn new(grace_ms: u64) -> Self {
        Self {
            grace_ms,
            process: None,
            last: None,
            missing_since_ms: None,
            last_read_ms: None,
        }
    }

    pub fn clear(&mut self) {
        self.process = None;
        self.last = None;
        self.missing_since_ms = None;
        self.last_read_ms = None;
    }

    pub fn observe_present(&mut self, process: ProcessIdentity, sample: Option<S>, now_ms: u64) {
        if self.process != Some(process) {
            self.clear();
            self.process = Some(process);
        }
        self.last_read_ms = Some(now_ms);
        if let Some(sample) = sample {
            self.last = Some(sample);
            self.missing_since_ms = None;
        } else {
            self.missing_since_ms.get_or_insert(now_ms);
        }
    }

    pub fn current(&mut self, now_ms: u64) -> Option<(&S, bool, Option<ProcessIdentity>)> {
        let missing_since = self.missing_since_ms.or_else(|| {
            self.last_read_ms
                .map(|read_at| read_at.saturating_add(MAX_READING_AGE_MS))
                .filter(|&since| now_ms >= since)
        });
        let stale = missing_since.is_some();
        if missing_since.is_some_and(|since| now_ms.saturating_sub(since) >= self.grace_ms) {
            self.last = None;
        }
        self.last
            .as_ref()
            .map(|sample| (sample, stale, self.process))
    }
}

pub(crate) struct MemorySample<'a> {
    pub process: ProcessIdentity,
    pub memory_id: String,
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub playing: bool,
    pub timeline: Timeline,
    pub source_track_id: Option<String>,
    pub netease_metadata_origin: Option<MetadataOrigin>,
    pub stale: bool,
    pub can_publish_without_smtc: bool,
    pub bound_backing: Option<&'a BackingSession>,
    pub mismatch_title: &'a str,
}

type MismatchKey = (String, String, String, String);

/// 酷狗、网易云共用的 SMTC 优先合并状态：SMTC 提供元数据、封面、播放状态和控制，内存仅补时间轴；换歌不一致时等待 1.5s。
#[derive(Default)]
pub(crate) struct SmtcFirstMerge {
    mismatch: Option<(MismatchKey, u64)>,
}

impl SmtcFirstMerge {
    pub fn merge(
        &mut self,
        sessions: &[MediaSession],
        source_id: &str,
        selection_key: &str,
        now_ms: u64,
        memory: Option<MemorySample<'_>>,
        same_track_fn: impl FnOnce(&Track) -> bool,
    ) -> Option<Projection> {
        let smtc = backing_smtc(sessions, source_id);
        let baseline = smtc.filter(|session| !recovering(session));

        let Some(mem) = memory else {
            self.mismatch = None;
            return smtc.map(|session| project_smtc(session, source_id, selection_key));
        };

        let Some(smtc_session) = baseline else {
            self.mismatch = None;
            if !mem.can_publish_without_smtc {
                return smtc.map(|session| project_smtc(session, source_id, selection_key));
            }
            return Some(Projection {
                view: MediaSession {
                    key: selection_key.into(),
                    source_id: source_id.into(),
                    generation: 0,
                    playback: if mem.playing && !mem.stale {
                        Playback::Playing
                    } else {
                        Playback::Paused
                    },
                    track: Some(Track {
                        title: mem.title.to_owned(),
                        artist: mem.artist.to_owned(),
                        album: mem.album.to_owned(),
                        artwork_available: false,
                        is_video: false,
                        source_track_id: mem.source_track_id,
                        netease_metadata_origin: mem.netease_metadata_origin,
                    }),
                    timeline: Some(mem.timeline),
                    commands: Vec::new(),
                },
                backing: None,
                recovering: mem.stale,
                memory_identity: Some((mem.process, mem.memory_id)),
            });
        };

        if mem.stale {
            self.mismatch = None;
            return Some(project_smtc(smtc_session, source_id, selection_key));
        }

        let backing = BackingSession::from(smtc_session);
        if let Some(origin) = mem.bound_backing {
            self.mismatch = None;
            let mut projection = project_smtc(smtc_session, source_id, selection_key);
            if *origin == backing {
                projection.view.timeline = Some(mem.timeline);
                projection
                    .view
                    .commands
                    .retain(|action| *action != MediaAction::Seek || mem.timeline.end_ms > 0);
                projection.memory_identity = Some((mem.process, mem.memory_id));
            }
            return Some(projection);
        }

        let smtc_track = smtc_session
            .track
            .as_ref()
            .expect("non-recovering baseline has track");
        if mem.title.trim().is_empty() && smtc_track.title.trim().is_empty() {
            self.mismatch = None;
            return Some(project_smtc(smtc_session, source_id, selection_key));
        }

        // SMTC 既无曲名也无歌手时无法比较身份，直接允许内存补字段而不进入换歌缓冲。
        let smtc_identifiable =
            !smtc_track.title.trim().is_empty() || !smtc_track.artist.trim().is_empty();
        let same_track = !smtc_identifiable || same_track_fn(smtc_track);
        let overlay = if same_track {
            self.mismatch = None;
            true
        } else {
            let key: MismatchKey = (
                mem.mismatch_title.trim().to_uppercase(),
                mem.artist.trim().to_uppercase(),
                smtc_track.title.trim().to_uppercase(),
                smtc_track.artist.trim().to_uppercase(),
            );
            let hold_until = match &self.mismatch {
                Some((prev_key, until)) if *prev_key == key => *until,
                _ => {
                    let until = now_ms.saturating_add(SMTC_HOLD_MS);
                    self.mismatch = Some((key, until));
                    until
                }
            };
            now_ms >= hold_until
        };

        if !overlay {
            return Some(project_smtc(smtc_session, source_id, selection_key));
        }

        let smtc_duration_ms = smtc_session.timeline.map_or(0, |timeline| {
            timeline.end_ms.saturating_sub(timeline.start_ms).max(0)
        });
        let duration_ms = if mem.timeline.end_ms > 0 {
            mem.timeline.end_ms
        } else {
            smtc_duration_ms
        };
        let position_ms = if duration_ms > 0 {
            mem.timeline.position_ms.clamp(0, duration_ms)
        } else {
            mem.timeline.position_ms.max(0)
        };
        let title = if smtc_track.title.trim().is_empty() {
            mem.title.to_owned()
        } else {
            smtc_track.title.clone()
        };
        let artist = if smtc_track.artist.trim().is_empty() {
            mem.artist.to_owned()
        } else {
            smtc_track.artist.clone()
        };
        let album = if smtc_track.album.trim().is_empty() {
            mem.album.to_owned()
        } else {
            smtc_track.album.clone()
        };
        let commands = smtc_session
            .commands
            .iter()
            .copied()
            .filter(|action| *action != MediaAction::Seek || duration_ms > 0)
            .collect();

        Some(Projection {
            view: MediaSession {
                key: selection_key.into(),
                source_id: source_id.into(),
                generation: 0,
                playback: smtc_session.playback,
                track: Some(Track {
                    title,
                    artist,
                    album,
                    artwork_available: smtc_track.artwork_available,
                    is_video: smtc_track.is_video,
                    source_track_id: mem.source_track_id,
                    netease_metadata_origin: mem.netease_metadata_origin,
                }),
                timeline: Some(Timeline {
                    start_ms: 0,
                    end_ms: duration_ms,
                    position_ms,
                    updated_at_unix_ms: mem.timeline.updated_at_unix_ms,
                }),
                commands,
            },
            backing: Some(backing),
            recovering: false,
            memory_identity: Some((mem.process, mem.memory_id)),
        })
    }
}

/// 按阶段限频的读取失败门控；同阶段 60 秒内仅上报一次，恢复时补一条记录。
#[derive(Default)]
pub(crate) struct DiagnosticGate {
    reported_at: HashMap<&'static str, Instant>,
}

impl DiagnosticGate {
    pub fn should_report(&mut self, stage: &'static str, now: Instant) -> bool {
        if let Some(&last) = self.reported_at.get(stage)
            && now.saturating_duration_since(last) < DIAGNOSTIC_COOLDOWN
        {
            return false;
        }
        self.reported_at.insert(stage, now);
        true
    }

    pub fn take_recovery(&mut self, stage: &'static str) -> bool {
        self.reported_at.remove(stage).is_some()
    }
}
