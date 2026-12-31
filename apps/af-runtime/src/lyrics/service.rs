use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use af_contract::{
    lyrics::{Snapshot, State, Target},
    media::{MediaSnapshot, Playback},
    settings::LyricsSettings,
};
use af_lyrics::arbitration::{LocalMode, SourceSettings};
use af_lyrics::retrieval::{Decision, Resolution, Retrieval, Ticket, TrackKey};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::OnlineSources;
use super::apple_music::AppleMusicResolver;
use super::coordinator::{Coordinator, Provider, ProvisionalSink, Request};
use super::http::{SourceProxyPolicy, SourceTester};
use super::kugou::Kugou;
use super::lrclib::Lrclib;
use super::netease::{NetEase, NetEaseSearch};
use super::qqmusic::QqMusic;
use super::soda::SodaMusic;

const DURATION_GATE_MAX_WAIT_MS: u64 = 1_000;
const DURATION_GATE_STABLE_MS: u64 = 200;
const DURATION_GATE_PREVIOUS_CONFIRM_MS: u64 = 500;
const DURATION_GATE_TOLERANCE_MS: u64 = 50;
const MAX_BUS_LYRIC_LINES: usize = 2_000;

pub(crate) struct Service {
    coordinator: Arc<Coordinator>,
    proxy_policy: SourceProxyPolicy,
    tester: SourceTester,
    duration_gate: DurationGate,
    last_attempt_without_duration: Option<TrackKey>,
    started: Instant,
    retrieval: Retrieval,
    selected: Option<Target>,
    worker: Option<Worker>,
    startup_roots: Vec<PathBuf>,
    configured: Option<(LyricsSettings, bool)>,
    prefer_word_by_word: bool,
    wake: Arc<Notify>,
    waiting_duration_gate: Option<Instant>,
}

struct Worker {
    request: Ticket,
    updates: mpsc::Receiver<Resolution>,
    done: oneshot::Receiver<Option<Resolution>>,
    job: JoinHandle<()>,
}

#[derive(Default)]
struct DurationGate {
    track_key: Option<TrackKey>,
    last_duration_ms: Option<u64>,
    last_positive_duration_ms: Option<u64>,
    previous_track_duration_ms: Option<u64>,
    started_at_ms: u64,
    stable_since_ms: u64,
    matches_previous_track: bool,
    released: bool,
}

impl DurationGate {
    fn observe(
        &mut self,
        track_key: &TrackKey,
        duration_ms: Option<u64>,
        now_ms: u64,
        memory_verified: bool,
    ) -> bool {
        let positive = duration_ms.filter(|&duration| duration > 0);
        if self.track_key.as_ref() != Some(track_key) {
            if self.track_key.is_some() {
                self.previous_track_duration_ms = if self.released {
                    self.last_positive_duration_ms
                } else {
                    None
                };
            }
            self.track_key = Some(track_key.clone());
            self.started_at_ms = now_ms;
            self.last_duration_ms = positive;
            self.last_positive_duration_ms = positive;
            self.stable_since_ms = now_ms;
            self.matches_previous_track =
                matches_previous(self.previous_track_duration_ms, positive);
            if memory_verified && positive.is_some() {
                self.released = true;
                return true;
            }
            self.released = false;
            return false;
        }

        if self.released {
            return true;
        }
        if now_ms.saturating_sub(self.started_at_ms) >= DURATION_GATE_MAX_WAIT_MS {
            self.released = true;
            return true;
        }
        if memory_verified && positive.is_some() {
            self.last_duration_ms = positive;
            self.last_positive_duration_ms = positive;
            self.released = true;
            return true;
        }

        if let Some(duration) = positive {
            let previous = self.last_duration_ms;
            let was_unavailable = previous.is_none_or(|value| value == 0);
            if was_unavailable
                || duration.abs_diff(previous.unwrap_or(0)) > DURATION_GATE_TOLERANCE_MS
            {
                self.last_duration_ms = Some(duration);
                self.last_positive_duration_ms = Some(duration);
                self.stable_since_ms = now_ms;
                self.matches_previous_track =
                    matches_previous(self.previous_track_duration_ms, Some(duration));
                // 0 -> 非上一首正数说明可用时长已就绪，可直接放行。
                if was_unavailable && !self.matches_previous_track {
                    self.released = true;
                    return true;
                }
            }
            let required = if self.matches_previous_track {
                DURATION_GATE_PREVIOUS_CONFIRM_MS
            } else {
                DURATION_GATE_STABLE_MS
            };
            if now_ms.saturating_sub(self.stable_since_ms) >= required {
                self.released = true;
                return true;
            }
        } else {
            // 时长不可用时不作为稳态依据，等待后续更新或总等待上限兜底。
            self.last_duration_ms = None;
            self.stable_since_ms = now_ms;
            self.matches_previous_track = false;
        }

        false
    }

    fn next_wake_at_ms(&self) -> Option<u64> {
        if self.released || self.track_key.is_none() {
            return None;
        }
        let max_wake = self.started_at_ms.saturating_add(DURATION_GATE_MAX_WAIT_MS);
        if self.last_duration_ms.is_some() {
            let required = if self.matches_previous_track {
                DURATION_GATE_PREVIOUS_CONFIRM_MS
            } else {
                DURATION_GATE_STABLE_MS
            };
            let stable_wake = self.stable_since_ms.saturating_add(required);
            Some(max_wake.min(stable_wake))
        } else {
            Some(max_wake)
        }
    }

    fn clear_active(&mut self) {
        if self.released
            && let Some(duration) = self.last_positive_duration_ms
        {
            self.previous_track_duration_ms = Some(duration);
        }
        self.track_key = None;
        self.last_duration_ms = None;
        self.last_positive_duration_ms = None;
        self.started_at_ms = 0;
        self.stable_since_ms = 0;
        self.matches_previous_track = false;
        self.released = false;
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

fn matches_previous(previous: Option<u64>, current: Option<u64>) -> bool {
    match (previous, current) {
        (Some(prev), Some(curr)) if prev > 0 && curr > 0 => {
            curr.abs_diff(prev) <= DURATION_GATE_TOLERANCE_MS
        }
        _ => false,
    }
}

impl Service {
    pub(crate) fn new(roots: Vec<PathBuf>, sources: OnlineSources) -> io::Result<Self> {
        let settings = SourceSettings {
            local_mode: LocalMode::First,
            ..SourceSettings::default()
        };
        let proxy_policy = SourceProxyPolicy::default();
        let tester = SourceTester::new(proxy_policy.clone()).map_err(io::Error::other)?;
        let mut providers = Vec::<Box<dyn Provider>>::new();
        if sources.netease || sources.netease_search {
            let client = NetEase::new(proxy_policy.clone()).map_err(io::Error::other)?;
            if sources.netease {
                providers.push(Box::new(client.clone()));
            }
            if sources.netease_search {
                providers.push(Box::new(NetEaseSearch(client)));
            }
        }
        if sources.lrclib {
            providers.push(Box::new(
                Lrclib::new(proxy_policy.clone()).map_err(io::Error::other)?,
            ));
        }
        if sources.qqmusic {
            providers.push(Box::new(
                QqMusic::new(proxy_policy.clone()).map_err(io::Error::other)?,
            ));
        }
        if sources.kugou {
            providers.push(Box::new(
                Kugou::new(proxy_policy.clone()).map_err(io::Error::other)?,
            ));
        }
        if sources.soda {
            providers.push(Box::new(
                SodaMusic::new(proxy_policy.clone()).map_err(io::Error::other)?,
            ));
        }
        let apple_music = sources
            .any_enabled()
            .then(|| AppleMusicResolver::new(proxy_policy.clone()))
            .transpose()
            .map_err(io::Error::other)?
            .map(Arc::new);
        Ok(Self {
            coordinator: Arc::new(Coordinator::new(
                roots.clone(),
                settings,
                providers,
                apple_music,
                true,
                true,
            )),
            proxy_policy,
            tester,
            duration_gate: DurationGate::default(),
            last_attempt_without_duration: None,
            started: Instant::now(),
            retrieval: Retrieval::default(),
            selected: None,
            worker: None,
            startup_roots: roots,
            configured: None,
            prefer_word_by_word: true,
            wake: Arc::new(Notify::new()),
            waiting_duration_gate: None,
        })
    }

    pub(crate) async fn ready(&self) {
        if self.worker.is_some() {
            self.wake.notified().await;
        } else {
            std::future::pending::<()>().await;
        }
    }

    pub(crate) fn duration_gate_wake_at(&self) -> Option<Instant> {
        self.worker
            .is_none()
            .then_some(self.waiting_duration_gate)
            .flatten()
    }

    pub(crate) async fn poll_active_update(&mut self) -> Option<Snapshot> {
        self.worker.as_ref()?;
        self.finish_worker(self.elapsed_ms()).await;
        self.selected.clone().map(|target| Snapshot {
            track: Some(target),
            state: self.retrieval.cached().map_or(State::Pending, resolved),
        })
    }

    pub(crate) fn enabled(&self) -> bool {
        self.coordinator.enabled()
    }

    pub(crate) fn tester(&self) -> SourceTester {
        self.tester.clone()
    }

    pub(crate) fn cached_document(&mut self) -> Option<af_lyrics::Document> {
        self.cached_document_arc()
            .map(|document| (*document).clone())
    }

    pub(crate) fn cached_document_arc(&mut self) -> Option<Arc<af_lyrics::Document>> {
        match self.retrieval.cached()? {
            Resolution::Available(document) => Some(document),
            Resolution::ConfirmedNoLyrics => None,
        }
    }

    pub(crate) fn current_publication(
        &mut self,
        snapshot: &Snapshot,
    ) -> (Snapshot, Option<Arc<af_lyrics::Document>>) {
        let document = matches!(snapshot.state, State::Available { .. })
            .then(|| self.cached_document_arc())
            .flatten()
            .filter(|doc| doc.lines.len() <= MAX_BUS_LYRIC_LINES);
        (snapshot.clone(), document)
    }

    pub(crate) fn prune_history(&mut self) -> usize {
        self.retrieval.prune_history()
    }

    pub(crate) fn configure(&mut self, settings: &LyricsSettings, prefer_word_by_word: bool) {
        if self
            .configured
            .as_ref()
            .is_some_and(|(prev, prev_word)| prev == settings && *prev_word == prefer_word_by_word)
        {
            return;
        }
        self.proxy_policy.update(&settings.source_proxy);
        let mut roots = self.startup_roots.clone();
        for folder in &settings.folders {
            let path = PathBuf::from(folder);
            if !roots.contains(&path) {
                roots.push(path);
            }
        }
        self.clear_selection();
        self.duration_gate.reset();
        self.retrieval.settings_changed();
        self.prefer_word_by_word = prefer_word_by_word;
        self.coordinator = Arc::new(self.coordinator.configured(
            roots,
            settings.sources.clone(),
            settings.apple_music_original_name,
            prefer_word_by_word,
        ));
        self.configured = Some((settings.clone(), prefer_word_by_word));
    }

    pub(crate) fn clear_selection(&mut self) {
        self.retrieval.select(None);
        self.selected = None;
        self.last_attempt_without_duration = None;
        self.waiting_duration_gate = None;
        self.duration_gate.clear_active();
        if let Some(worker) = &self.worker {
            worker.job.abort();
        }
    }

    pub(crate) async fn stop(&mut self) {
        self.clear_selection();
        if let Some(worker) = self.worker.take() {
            let _ = worker.job.await;
        }
    }

    pub(crate) fn select_session(&mut self, key: Option<&str>) {
        if self
            .selected
            .as_ref()
            .map(|target| target.session_key.as_str())
            != key
        {
            self.clear_selection();
        }
    }

    pub(crate) async fn observe(&mut self, snapshot: &MediaSnapshot) -> Snapshot {
        if !self.enabled() {
            return Snapshot {
                track: None,
                state: State::Disabled,
            };
        }
        let Some((session, track)) = snapshot
            .selection
            .key
            .as_deref()
            .filter(|_| !snapshot.selection.recovering)
            .and_then(|key| snapshot.sessions.iter().find(|session| session.key == key))
            .and_then(|session| session.track.as_ref().map(|track| (session, track)))
            .filter(|(session, track)| {
                !track.is_video
                    && !track.title.trim().is_empty()
                    && allows_lyrics(&session.source_id)
            })
        else {
            self.clear_selection();
            self.finish_worker(self.elapsed_ms()).await;
            return Snapshot {
                track: None,
                state: State::Idle,
            };
        };
        let target = Target {
            session_key: session.key.clone(),
            generation: session.generation,
        };
        let track_key = TrackKey::new(
            &session.key,
            &session.source_id,
            &track.title,
            &track.artist,
            &track.album,
        )
        .with_source_track_id(track.source_track_id.as_deref());
        if self.selected.as_ref() != Some(&target) {
            // 媒体代际改变时撤销在途任务。缓存仍按曲目元数据复用。
            self.retrieval.select(None);
        }
        self.retrieval.select(Some(track_key.clone()));
        self.selected = Some(target.clone());
        if self
            .last_attempt_without_duration
            .as_ref()
            .is_some_and(|previous| previous != &track_key)
        {
            self.last_attempt_without_duration = None;
        }

        let now = self.elapsed_ms();
        self.waiting_duration_gate = None;
        self.finish_worker(now).await;

        let duration_ms = session
            .timeline
            .and_then(|timeline| timeline.end_ms.checked_sub(timeline.start_ms))
            .filter(|&duration| duration > 0)
            .map(|duration| duration as u64);
        let memory_verified = track.source_track_id.is_some() && duration_ms.is_some();

        let state = if self.worker.is_none() && self.coordinator.local_only_busy() {
            // 文件调用可能尚未退出。保持一个后台工作槽，避免切曲时累积阻塞线程。
            self.retrieval.cached().map_or(State::WorkerBusy, resolved)
        } else if let Some(cached) = self.retrieval.cached() {
            // 已有歌词/无歌词确定结论后，不再因后续时间轴补齐重取。
            self.last_attempt_without_duration = None;
            resolved(cached)
        } else {
            // 上一轮在无时长下失败，时间轴补齐后允许立即重新评估兜底一次。
            if self.worker.is_none()
                && self.last_attempt_without_duration.as_ref() == Some(&track_key)
                && duration_ms.is_some()
            {
                self.last_attempt_without_duration = None;
                self.retrieval.clear_failure(&track_key);
            }

            if self.worker.is_none()
                && !self
                    .duration_gate
                    .observe(&track_key, duration_ms, now, memory_verified)
            {
                self.waiting_duration_gate = self
                    .duration_gate
                    .next_wake_at_ms()
                    .map(|ms| self.started + Duration::from_millis(ms));
                State::Pending
            } else {
                match self
                    .retrieval
                    .poll(now, session.playback == Playback::Playing)
                {
                    Decision::Idle => State::Idle,
                    Decision::Start(ticket) => {
                        self.last_attempt_without_duration =
                            duration_ms.is_none().then_some(track_key);
                        let request = Request {
                            title: track.title.clone(),
                            artist: track.artist.clone(),
                            album: track.album.clone(),
                            duration_ms,
                            playback_source: session.source_id.clone(),
                            netease_track_id: track
                                .source_track_id
                                .as_ref()
                                .filter(|id| {
                                    af_media::source_id(&session.source_id)
                                        == af_media::netease::SOURCE_ID
                                        && (track.netease_metadata_origin.is_some()
                                            || (!id.is_empty()
                                                && id.bytes().all(|byte| byte.is_ascii_digit())))
                                })
                                .cloned(),
                            deadline: None,
                            ticket: None,
                        };
                        let coordinator = Arc::clone(&self.coordinator);
                        let cancellation = ticket.clone();
                        let (tx, rx) = mpsc::channel(4);
                        let (done_tx, done_rx) = oneshot::channel();
                        let sink = ProvisionalSink::new(tx, Arc::clone(&self.wake));
                        let wake = Arc::clone(&self.wake);
                        let job = tokio::spawn(async move {
                            let res = coordinator
                                .fetch_progressive(request, cancellation, Some(sink))
                                .await;
                            let _ = done_tx.send(res);
                            wake.notify_one();
                        });
                        self.worker = Some(Worker {
                            request: ticket,
                            updates: rx,
                            done: done_rx,
                            job,
                        });
                        State::Pending
                    }
                    Decision::Pending => State::Pending,
                    Decision::Paused => State::Paused,
                    Decision::CoolingDown { remaining_ms } => State::CoolingDown { remaining_ms },
                    Decision::Exhausted => State::Exhausted,
                    Decision::Cached(result) => resolved(result),
                }
            }
        };
        Snapshot {
            track: Some(target),
            state,
        }
    }

    async fn finish_worker(&mut self, now: u64) {
        let Some(worker) = self.worker.as_mut() else {
            return;
        };
        if worker.request.is_cancelled() {
            let worker = self.worker.take().unwrap();
            worker.job.abort();
            let _ = worker.job.await;
            return;
        }
        while let Ok(provisional) = worker.updates.try_recv() {
            if self
                .retrieval
                .update_provisional(&worker.request, provisional)
            {
                self.last_attempt_without_duration = None;
            }
        }
        let completed = match worker.done.try_recv() {
            Ok(result) => Some(result),
            Err(oneshot::error::TryRecvError::Closed) => Some(None),
            Err(oneshot::error::TryRecvError::Empty) if worker.job.is_finished() => Some(None),
            Err(oneshot::error::TryRecvError::Empty) => None,
        };
        if let Some(result) = completed {
            let mut worker = self.worker.take().unwrap();
            let _ = worker.job.await;
            while let Ok(provisional) = worker.updates.try_recv() {
                if self
                    .retrieval
                    .update_provisional(&worker.request, provisional)
                {
                    self.last_attempt_without_duration = None;
                }
            }
            let accepted = self
                .retrieval
                .complete(&worker.request, result.clone(), now);
            if accepted && result.is_some() {
                self.last_attempt_without_duration = None;
            }
        }
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

fn allows_lyrics(source_id: &str) -> bool {
    // 沿用 WPF 默认自动取词范围。显式的浏览器/视频设置随设置服务接入。
    const EXCLUDED_SOURCES: &[&str] = &[
        "chrome",
        "msedge",
        "microsoftedge",
        "firefox",
        "brave",
        "opera",
        "vivaldi",
        "chromium",
        "arc.exe",
        "thebrowser",
        "qqbrowser",
        "360se",
        "sogouexplorer",
        "ucbrowser",
        "maxthon",
        "liebao",
        "bilibili",
        "哔哩哔哩",
        "嗶哩嗶哩",
        "douyin",
        "抖音",
        "tiktok",
        "youtube",
        "iqiyi",
        "爱奇艺",
        "愛奇藝",
        "qqlive",
        "腾讯视频",
        "騰訊視頻",
        "youku",
        "优酷",
        "優酷",
        "mangotv",
        "mgtv",
        "netflix",
        "potplayer",
        "vlc",
        "mpv.exe",
        "mpc-hc",
        "mpc-be",
    ];
    let source_id = source_id.to_lowercase();
    !EXCLUDED_SOURCES
        .iter()
        .any(|marker| source_id.contains(marker))
}

impl Drop for Service {
    fn drop(&mut self) {
        self.clear_selection();
    }
}

fn resolved(result: Resolution) -> State {
    match result {
        Resolution::Available(document) => State::Available {
            format: document.format,
            content: document.content,
            line_count: document.lines.len(),
        },
        Resolution::ConfirmedNoLyrics => State::ConfirmedNoLyrics,
    }
}

#[cfg(test)]
mod tests;
