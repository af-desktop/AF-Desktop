//! 通过独立 `--smtc-worker` 子进程与命名管道隔离 WinRT SMTC，异常退出时退避重启并熔断。

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use af_contract::{
    Failure,
    media::{
        Artwork, IndependentStatus, MediaAction, MediaSnapshot, MediaTarget, Playback, Timeline,
        Track,
    },
};
use af_media::{Candidate, Directory, Observation, Policy, smtc_recovery::RecoveryPolicy};
use af_wire::security::{check_peer, create_bounded_server, current_logon_sid};
use tokio::sync::{Notify, mpsc, oneshot};
use uuid::Uuid;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::CoCreateGuid;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::core::PCWSTR;

use crate::kugou::{self as kugou_reader, Baseline as KugouBaseline};
use crate::media::independent::{
    BackingSession, DiagnosticGate, MAX_READING_AGE_MS, ProcessIdentity, Projection, backing_smtc,
    recovering,
};
use crate::media::kugou::{Reading as KugouReading, Source as Kugou};
use crate::media::netease::{Reading as NetEaseReading, Source as NetEase};
use crate::netease::{
    self as netease_reader, Baseline as NetEaseBaseline, Worker as NetEaseWorker,
};
use crate::smtc_protocol::{
    FrameKind, MAX_ARTWORK_BYTES, PARENT_PID_ARG, PIPE_ARG, WORKER_ARG, WorkerEvent, WorkerRequest,
    WorkerResponse, decode_event, decode_response, encode_request, read_frame, write_frame,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const COLD_START_TIMEOUT: Duration = Duration::from_millis(2_500);
const REFRESH_TIMEOUT: Duration = Duration::from_millis(950);
const ARTWORK_TIMEOUT: Duration = Duration::from_millis(1_100);
const COMMAND_TIMEOUT: Duration = Duration::from_millis(1_500);
const PIPE_WRITE_TIMEOUT: Duration = Duration::from_millis(500);
const STOP_TIMEOUT: Duration = Duration::from_millis(600);
const REJECTED_PREFIX: &str = "rejected: ";

type WorkerReply = Result<(WorkerResponse, Option<Vec<u8>>), WorkerError>;

enum WorkerError {
    Disconnected(String),
    Timeout,
    Protocol(String),
}

enum ClientCommand {
    Request {
        request: WorkerRequest,
        reply: oneshot::Sender<WorkerReply>,
    },
    Shutdown {
        done: oneshot::Sender<()>,
    },
}

struct JobObject(OwnedHandle);

impl JobObject {
    fn create_kill_on_close() -> io::Result<Self> {
        // SAFETY: 创建匿名 Job 对象；成功句柄交由 OwnedHandle 独占管理。
        let handle = unsafe {
            let raw = CreateJobObjectW(None, PCWSTR::null())
                .map_err(|err| io::Error::other(format!("CreateJobObjectW failed: {err}")))?;
            OwnedHandle::from_raw_handle(raw.0)
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: info 在调用期间有效且长度与结构精确匹配，句柄由本对象持有。
        unsafe {
            SetInformationJobObject(
                HANDLE(handle.as_raw_handle()),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(|err| io::Error::other(format!("SetInformationJobObject failed: {err}")))?;
        Ok(Self(handle))
    }

    fn assign(&self, child: &Child) -> io::Result<()> {
        // SAFETY: self.0 与 child 进程句柄在调用期间均有效。
        unsafe {
            AssignProcessToJobObject(
                HANDLE(self.0.as_raw_handle()),
                HANDLE(child.as_raw_handle()),
            )
        }
        .map_err(|err| io::Error::other(format!("AssignProcessToJobObject failed: {err}")))
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct WorkerHandle {
    epoch: u64,
    commands: mpsc::Sender<ClientCommand>,
    exited: Arc<AtomicBool>,
    dirty: Arc<AtomicBool>,
    thread_stop: Option<(Arc<AtomicBool>, Arc<Notify>)>,
    ready: bool,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.exited.store(true, Ordering::Release);
        if let Some((stop_flag, stop_notify)) = &self.thread_stop {
            stop_flag.store(true, Ordering::Release);
            stop_notify.notify_waiters();
        }
        self.task.abort();
    }
}

enum WorkerBackend {
    Process {
        child: Child,
        _job: JobObject,
    },
    Thread {
        handle: Option<std::thread::JoinHandle<i32>>,
        stop_flag: Arc<AtomicBool>,
        stop_notify: Arc<Notify>,
    },
}

impl Drop for WorkerBackend {
    fn drop(&mut self) {
        if let Self::Thread {
            stop_flag,
            stop_notify,
            ..
        } = self
        {
            stop_flag.store(true, Ordering::Release);
            stop_notify.notify_waiters();
        }
    }
}

impl WorkerBackend {
    fn try_exited(&mut self) -> Option<Option<i32>> {
        match self {
            Self::Process { child, .. } => match child.try_wait() {
                Ok(Some(status)) => Some(status.code()),
                _ => None,
            },
            Self::Thread { handle, .. } => {
                if handle
                    .as_ref()
                    .is_some_and(std::thread::JoinHandle::is_finished)
                {
                    let code = handle.take().and_then(|join| join.join().ok());
                    Some(code)
                } else {
                    None
                }
            }
        }
    }
}

impl WorkerHandle {
    fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire) || self.task.is_finished()
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Release);
    }

    fn mark_ready(&mut self) {
        self.ready = true;
    }

    fn request_timeout(&self, steady_timeout: Duration) -> Duration {
        effective_request_timeout(self.ready, steady_timeout)
    }

    async fn request(&self, request: WorkerRequest, timeout: Duration) -> WorkerReply {
        if self.is_exited() {
            return Err(WorkerError::Disconnected(
                "SMTC worker is not running".into(),
            ));
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        let outcome = tokio::time::timeout(timeout, async {
            self.commands
                .send(ClientCommand::Request {
                    request,
                    reply: reply_tx,
                })
                .await
                .map_err(|_| WorkerError::Disconnected("SMTC worker disconnected".into()))?;
            reply_rx
                .await
                .map_err(|_| WorkerError::Disconnected("SMTC worker dropped request".into()))?
        })
        .await;
        match outcome {
            Ok(result) => result,
            Err(_) => Err(WorkerError::Timeout),
        }
    }

    async fn stop(mut self) {
        let (done_tx, done_rx) = oneshot::channel();
        let graceful = tokio::time::timeout(STOP_TIMEOUT, async {
            if self
                .commands
                .send(ClientCommand::Shutdown { done: done_tx })
                .await
                .is_err()
            {
                return false;
            }
            done_rx.await.is_ok()
        })
        .await
        .unwrap_or(false);
        if graceful {
            let _ = tokio::time::timeout(Duration::from_millis(50), &mut self.task).await;
        } else {
            self.task.abort();
        }
    }
}

struct PublishedSession {
    key: String,
    worker_epoch: u64,
    worker_generation: u64,
    generation: u64,
    commands: Vec<MediaAction>,
    artwork_available: bool,
    has_track: bool,
    playback: Playback,
}

struct IndependentPublication {
    generation: u64,
    track: Option<Track>,
    backing: Option<BackingSession>,
    memory_identity: Option<(ProcessIdentity, String)>,
    recovering: bool,
    commands: Vec<MediaAction>,
}

pub struct Smtc {
    sid: String,
    in_thread_worker: bool,
    worker: Option<WorkerHandle>,
    worker_epoch: u64,
    recovery: RecoveryPolicy,
    next_restart_at: Option<Instant>,
    sessions: Vec<PublishedSession>,
    directory: Directory,
    policy: Policy,
    netease: NetEase,
    netease_worker: Option<NetEaseWorker>,
    netease_status: Option<(IndependentStatus, u64)>,
    netease_empty_gate: DiagnosticGate,
    kugou: Kugou,
    kugou_worker: Option<kugou_reader::Worker>,
    kugou_status: Option<(IndependentStatus, u64)>,
    published_independent: HashMap<&'static str, IndependentPublication>,
    started: Instant,
    sequence: u64,
}

impl Smtc {
    pub async fn start(
        netease_enabled: bool,
        kugou_enabled: bool,
        sequence: u64,
    ) -> io::Result<Self> {
        Self::start_with_mode(netease_enabled, kugou_enabled, sequence, false).await
    }

    pub async fn start_with_mode(
        netease_enabled: bool,
        kugou_enabled: bool,
        sequence: u64,
        in_thread_worker: bool,
    ) -> io::Result<Self> {
        let sid = current_logon_sid()?;
        let mut smtc = Self {
            sid,
            in_thread_worker,
            worker: None,
            worker_epoch: 0,
            recovery: RecoveryPolicy::new(),
            next_restart_at: None,
            sessions: Vec::new(),
            directory: Directory::default(),
            policy: Policy::default(),
            netease: NetEase::default(),
            netease_worker: netease_enabled.then(netease_reader::start),
            netease_status: None,
            netease_empty_gate: DiagnosticGate::default(),
            kugou: Kugou::default(),
            kugou_worker: kugou_enabled.then(kugou_reader::start),
            kugou_status: None,
            published_independent: HashMap::new(),
            started: Instant::now(),
            sequence,
        };
        smtc.try_spawn_worker(0);
        Ok(smtc)
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub async fn stop(mut self) {
        let worker = self.worker.take();
        let netease = self.netease_worker.take();
        let kugou = self.kugou_worker.take();
        drop(self);
        tokio::join!(
            async {
                if let Some(worker) = worker {
                    worker.stop().await;
                }
            },
            async {
                if let Some(worker) = netease {
                    worker.stop().await;
                }
            },
            async {
                if let Some(worker) = kugou {
                    worker.stop().await;
                }
            },
        );
    }

    pub fn configure(&mut self, policy: &Policy, netease: bool, kugou: bool) {
        self.policy.clone_from(policy);
        if self.netease_worker.is_some() != netease {
            self.netease_worker = netease.then(netease_reader::start);
            self.netease = NetEase::default();
            self.netease_status = None;
            self.published_independent
                .remove(af_media::netease::SELECTION_KEY);
        }
        if self.kugou_worker.is_some() != kugou {
            self.kugou_worker = kugou.then(kugou_reader::start);
            self.kugou = Kugou::default();
            self.kugou_status = None;
            self.published_independent
                .remove(af_media::kugou::SELECTION_KEY);
        }
    }

    pub async fn snapshot(&mut self) -> io::Result<MediaSnapshot> {
        let now_ms = self.started.elapsed().as_millis() as u64;
        self.reconcile_worker(now_ms);

        let (mut views, mut focused_key) = self.fetch_smtc_sessions(now_ms).await;
        self.sequence += 1;

        let active_epoch = self.worker.as_ref().map_or(self.worker_epoch, |w| w.epoch);
        let mut next_sessions = Vec::with_capacity(views.len());
        for view in &mut views {
            let worker_generation = view.generation;
            let generation = self
                .sessions
                .iter()
                .find(|prev| {
                    prev.key == view.key
                        && prev.worker_epoch == active_epoch
                        && prev.worker_generation == worker_generation
                })
                .map_or(self.sequence, |prev| prev.generation);
            view.generation = generation;
            next_sessions.push(PublishedSession {
                key: view.key.clone(),
                worker_epoch: active_epoch,
                worker_generation,
                generation,
                commands: view.commands.clone(),
                artwork_available: view
                    .track
                    .as_ref()
                    .is_some_and(|track| track.artwork_available),
                has_track: view.track.is_some(),
                playback: view.playback,
            });
        }
        self.sessions = next_sessions;

        let netease_status = self.observe_netease(&views, now_ms);
        let kugou_status = self.observe_kugou(&views, now_ms);
        let netease = self.netease.project(&views, now_ms);
        self.publish_independent(
            &mut views,
            &mut focused_key,
            af_media::netease::SOURCE_ID,
            af_media::netease::SELECTION_KEY,
            netease,
        );
        let kugou = self.kugou.project(&views, now_ms);
        self.publish_independent(
            &mut views,
            &mut focused_key,
            af_media::kugou::SOURCE_ID,
            af_media::kugou::SELECTION_KEY,
            kugou,
        );
        for view in &mut views {
            if !view
                .timeline
                .is_some_and(|timeline| timeline.end_ms > timeline.start_ms)
            {
                view.commands.retain(|action| *action != MediaAction::Seek);
            }
        }
        self.directory
            .observe(
                Observation {
                    sequence: self.sequence,
                    now_ms,
                    focused_key,
                    candidates: views
                        .iter()
                        .map(|view| Candidate {
                            key: view.key.clone(),
                            source_id: view.source_id.clone(),
                            playing: view.playback == Playback::Playing,
                            recovering: view.track.is_none()
                                || self
                                    .published_independent
                                    .get(view.key.as_str())
                                    .is_some_and(|published| published.recovering)
                                || matches!(view.playback, Playback::Unknown | Playback::Closed),
                        })
                        .collect(),
                },
                self.policy.clone(),
            )
            .map_err(io::Error::other)?;
        let selection = self.directory.selection();
        let has_netease_before_policy = views
            .iter()
            .any(|session| session.source_id == af_media::netease::SOURCE_ID);
        let has_netease_after_policy = views.iter().any(|session| {
            session.source_id == af_media::netease::SOURCE_ID
                && self.policy.allows(&session.source_id)
        });
        if has_netease_after_policy {
            if self.netease_empty_gate.take_recovery("netease_empty") {
                tracing::info!(event = "AF-MEDIA-106", result = "recovered");
            }
        } else if netease_status == Some(IndependentStatus::Available) {
            let reason = if has_netease_before_policy {
                "filtered_by_policy"
            } else if self.recovery.is_circuit_open() {
                "smtc_circuit_open"
            } else {
                self.netease
                    .diagnose_empty(&views, now_ms)
                    .unwrap_or("projection_dropped_without_smtc")
            };
            if self
                .netease_empty_gate
                .should_report("netease_empty", Instant::now())
            {
                tracing::warn!(event = "AF-MEDIA-106", error_code = "AF-MEDIA-106", reason);
            }
        }
        let filtered: Vec<_> = views
            .into_iter()
            .filter(|session| self.policy.allows(&session.source_id))
            .collect();
        Ok(MediaSnapshot {
            sequence: self.sequence,
            selection,
            sessions: filtered,
            netease: netease_status,
            kugou: kugou_status,
        })
    }

    pub fn select(&mut self, target: &MediaTarget) -> Result<af_media::Selection, Failure> {
        let _ = self.target(target)?;
        if !self.directory.select(&target.key) {
            return Err(stale_target());
        }
        Ok(self.directory.selection())
    }

    pub async fn artwork(&self, target: &MediaTarget) -> Result<Option<Artwork>, Failure> {
        let Some((entry, _)) = self.target(target)? else {
            return Ok(None);
        };
        if self
            .published_independent
            .get(target.key.as_str())
            .is_some_and(|published| {
                published
                    .track
                    .as_ref()
                    .is_none_or(|track| !track.artwork_available)
            })
        {
            return Ok(None);
        }
        if !entry.has_track {
            return Err(Failure::Unavailable("SMTC track is unavailable".into()));
        }
        if !entry.artwork_available {
            return Ok(None);
        }
        let worker = self
            .worker
            .as_ref()
            .filter(|worker| !worker.is_exited() && worker.epoch == entry.worker_epoch)
            .ok_or_else(|| Failure::Unavailable("SMTC worker is unavailable".into()))?;
        let (response, binary) = worker
            .request(
                WorkerRequest::Artwork {
                    key: entry.key.clone(),
                },
                worker.request_timeout(ARTWORK_TIMEOUT),
            )
            .await
            .map_err(map_worker_error)?;
        if !response.ok {
            return Err(worker_failure(response.error));
        }
        self.check_independent_identity(target)?;
        if worker.is_exited() || worker.epoch != entry.worker_epoch {
            return Err(stale_target());
        }
        let content_type = response
            .artwork_content_type
            .ok_or_else(|| Failure::Unavailable("SMTC artwork content type missing".into()))?;
        let bytes = binary
            .filter(|data| !data.is_empty())
            .ok_or_else(|| Failure::Unavailable("SMTC artwork bytes missing".into()))?;
        if bytes.len() > MAX_ARTWORK_BYTES {
            return Err(Failure::Unavailable(
                "SMTC artwork exceeds 512 KiB IPC limit".into(),
            ));
        }
        Ok(Some(Artwork {
            content_type,
            bytes_base64: af_contract::base64::encode(&bytes),
        }))
    }

    pub async fn control(
        &self,
        target: &MediaTarget,
        action: MediaAction,
        position_ms: Option<i64>,
    ) -> Result<(), Failure> {
        if (action == MediaAction::Seek) != position_ms.is_some() {
            return Err(Failure::Contract(
                "Seek requires a position and other actions do not accept one".into(),
            ));
        }
        let (entry, _) = self
            .target(target)?
            .ok_or_else(|| Failure::Rejected("The source has no current SMTC controls".into()))?;
        if self
            .published_independent
            .get(target.key.as_str())
            .is_some_and(|published| !published.commands.contains(&action))
        {
            return Err(Failure::Rejected(
                "The source does not support this action".into(),
            ));
        }
        if matches!(entry.playback, Playback::Unknown | Playback::Closed)
            || !entry.commands.contains(&action)
        {
            return Err(Failure::Rejected(
                "The session does not support this action".into(),
            ));
        }
        let worker = self
            .worker
            .as_ref()
            .filter(|worker| !worker.is_exited() && worker.epoch == entry.worker_epoch)
            .ok_or_else(|| Failure::Unavailable("SMTC worker is unavailable".into()))?;
        self.check_independent_identity(target)?;
        let (response, _) = worker
            .request(
                WorkerRequest::Control {
                    key: entry.key.clone(),
                    operation: action,
                    position_ms,
                },
                worker.request_timeout(COMMAND_TIMEOUT),
            )
            .await
            .map_err(map_worker_error)?;
        if !response.ok {
            return Err(worker_failure(response.error));
        }
        Ok(())
    }

    fn reconcile_worker(&mut self, now_ms: u64) {
        if self.worker.as_ref().is_some_and(WorkerHandle::is_exited) {
            self.worker = None;
            self.sessions.clear();
            self.record_unexpected_exit(now_ms, "worker_exited");
        }
        if self.worker.is_none()
            && self.recovery.can_probe_restart(now_ms)
            && self.next_restart_at.is_none_or(|at| Instant::now() >= at)
        {
            self.next_restart_at = None;
            self.try_spawn_worker(now_ms);
        }
    }

    fn try_spawn_worker(&mut self, now_ms: u64) {
        let next_epoch = self.worker_epoch.saturating_add(1);
        match spawn_worker(&self.sid, next_epoch, self.in_thread_worker) {
            Ok(handle) => {
                self.worker_epoch = next_epoch;
                self.worker = Some(handle);
            }
            Err(error) => {
                tracing::warn!(
                    event = "AF-MEDIA-104",
                    result = "worker_spawn_failed",
                    error = %error
                );
                self.record_unexpected_exit(now_ms, "worker_spawn_failed");
            }
        }
    }

    fn record_unexpected_exit(&mut self, now_ms: u64, reason: &'static str) {
        let decision = self.recovery.record_unexpected_exit(now_ms);
        if decision.circuit_opened {
            self.next_restart_at = None;
            tracing::warn!(
                event = "AF-MEDIA-105",
                error_code = "AF-MEDIA-105",
                result = "circuit_open",
                reason,
                failures_in_window = decision.failures_in_window
            );
        } else if decision.should_restart {
            self.next_restart_at = Some(Instant::now() + Duration::from_millis(decision.delay_ms));
            tracing::warn!(
                event = "AF-MEDIA-104",
                error_code = "AF-MEDIA-104",
                result = "scheduled_restart",
                reason,
                delay_ms = decision.delay_ms,
                failures_in_window = decision.failures_in_window
            );
        }
    }

    fn reset_unhealthy_worker(&mut self, now_ms: u64, reason: &'static str) {
        let _ = self.worker.take();
        self.sessions.clear();
        self.record_unexpected_exit(now_ms, reason);
    }

    async fn fetch_smtc_sessions(
        &mut self,
        now_ms: u64,
    ) -> (Vec<af_contract::media::MediaSession>, Option<String>) {
        let Some(worker) = self.worker.as_ref() else {
            return (Vec::new(), None);
        };
        worker.clear_dirty();
        let timeout = worker.request_timeout(REFRESH_TIMEOUT);
        match worker.request(WorkerRequest::GetSessions, timeout).await {
            Ok((response, _)) if response.ok => {
                if let Some(worker) = self.worker.as_mut() {
                    worker.mark_ready();
                }
                self.recovery.mark_healthy(now_ms);
                (response.sessions, response.focused_key)
            }
            Ok((response, _)) => {
                if let Some(worker) = self.worker.as_mut() {
                    worker.mark_ready();
                }
                tracing::warn!(
                    event = "AF-MEDIA-104",
                    result = "worker_sessions_error",
                    error = response.error.as_deref().unwrap_or("unknown")
                );
                (Vec::new(), None)
            }
            Err(WorkerError::Disconnected(error)) => {
                tracing::warn!(
                    event = "AF-MEDIA-104",
                    result = "worker_disconnected",
                    error = %error
                );
                self.reconcile_worker(now_ms);
                (Vec::new(), None)
            }
            Err(WorkerError::Timeout) => {
                tracing::warn!(event = "AF-MEDIA-104", result = "worker_sessions_timeout");
                self.reset_unhealthy_worker(now_ms, "worker_sessions_timeout");
                (Vec::new(), None)
            }
            Err(WorkerError::Protocol(error)) => {
                tracing::warn!(
                    event = "AF-MEDIA-104",
                    result = "worker_protocol_error",
                    error = %error
                );
                self.reset_unhealthy_worker(now_ms, "worker_protocol_error");
                (Vec::new(), None)
            }
        }
    }

    fn target(&self, target: &MediaTarget) -> Result<Option<(&PublishedSession, u64)>, Failure> {
        if !self
            .directory
            .candidates()
            .iter()
            .any(|item| item.key == target.key && self.policy.allows(&item.source_id))
        {
            return Err(stale_target());
        }
        let (key, generation) =
            if let Some(published) = self.published_independent.get(target.key.as_str()) {
                if published.generation != target.generation {
                    return Err(stale_target());
                }
                self.check_independent_identity(target)?;
                let Some(backing) = &published.backing else {
                    return Ok(None);
                };
                (backing.key.as_str(), backing.generation)
            } else {
                (target.key.as_str(), target.generation)
            };
        let entry = self
            .sessions
            .iter()
            .find(|entry| entry.key == key)
            .ok_or_else(stale_target)?;
        if entry.generation != generation || entry.playback == Playback::Closed {
            return Err(stale_target());
        }
        Ok(Some((entry, generation)))
    }

    fn check_independent_identity(&self, target: &MediaTarget) -> Result<(), Failure> {
        let Some((process, id)) = self
            .published_independent
            .get(target.key.as_str())
            .and_then(|published| published.memory_identity.as_ref())
        else {
            return Ok(());
        };
        let current = match target.key.as_str() {
            af_media::netease::SELECTION_KEY => self.netease_worker.as_ref().is_none_or(|worker| {
                !worker.stopped()
                    && worker.with_latest(|update| {
                        update.is_none_or(|update| {
                            matches!(
                                &update.reading,
                                NetEaseReading::Present { process: current, sample: Some(sample) }
                                    if current == process && sample.track_id == *id
                            )
                        })
                    })
            }),
            af_media::kugou::SELECTION_KEY => self.kugou_worker.as_ref().is_none_or(|worker| {
                !worker.stopped()
                    && worker.with_latest(|update| {
                        update.is_none_or(|update| {
                            matches!(
                                &update.reading,
                                KugouReading::Present { process: current, sample: Some(sample) }
                                    if current == process && sample.identity() == *id
                            )
                        })
                    })
            }),
            _ => true,
        };
        if !current {
            return Err(stale_target());
        }
        Ok(())
    }

    fn observe_netease(
        &mut self,
        views: &[af_contract::media::MediaSession],
        now_ms: u64,
    ) -> Option<IndependentStatus> {
        let worker = self.netease_worker.as_ref()?;
        if worker.stopped() {
            self.netease.observe(NetEaseReading::Absent, now_ms);
            return Some(IndependentStatus::Unavailable);
        }
        let baseline = backing_smtc(views, af_media::netease::SOURCE_ID)
            .filter(|session| !recovering(session))
            .and_then(|session| {
                let track = session.track.as_ref()?;
                let duration_ms = session
                    .timeline
                    .map(|timeline| timeline.end_ms.saturating_sub(timeline.start_ms))
                    .filter(|&duration| duration > 0);
                Some(NetEaseBaseline {
                    title: (!track.title.trim().is_empty()).then(|| track.title.clone()),
                    artist: (!track.artist.trim().is_empty()).then(|| track.artist.clone()),
                    duration_ms,
                })
            });
        if let Some(update) = worker.take_latest(baseline) {
            let age = update.completed_at.elapsed().as_millis() as u64;
            let sampled_ms = now_ms.saturating_sub(age);
            self.netease.observe(update.reading, sampled_ms);
            self.netease_status = Some((update.status, sampled_ms));
        }
        Some(
            self.netease_status
                .map_or(IndependentStatus::Pending, |(status, observed_at)| {
                    if now_ms.saturating_sub(observed_at) >= MAX_READING_AGE_MS {
                        IndependentStatus::Unavailable
                    } else {
                        status
                    }
                }),
        )
    }

    fn observe_kugou(
        &mut self,
        views: &[af_contract::media::MediaSession],
        now_ms: u64,
    ) -> Option<IndependentStatus> {
        let worker = self.kugou_worker.as_ref()?;
        if worker.stopped() {
            self.kugou.observe(KugouReading::Absent, now_ms);
            return Some(IndependentStatus::Unavailable);
        }
        let baseline = backing_smtc(views, af_media::kugou::SOURCE_ID)
            .filter(|session| !recovering(session))
            .and_then(|session| {
                let track = session.track.as_ref()?;
                Some(KugouBaseline {
                    backing: BackingSession::from(session),
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                })
            });
        if let Some(update) = worker.take_latest(baseline) {
            let age = update.completed_at.elapsed().as_millis() as u64;
            let sampled_ms = now_ms.saturating_sub(age);
            self.kugou.observe(update.reading, sampled_ms);
            self.kugou_status = Some((update.status, sampled_ms));
        }
        Some(
            self.kugou_status
                .map_or(IndependentStatus::Pending, |(status, observed_at)| {
                    if now_ms.saturating_sub(observed_at) >= MAX_READING_AGE_MS {
                        IndependentStatus::Unavailable
                    } else {
                        status
                    }
                }),
        )
    }

    fn publish_independent(
        &mut self,
        views: &mut Vec<af_contract::media::MediaSession>,
        focused_key: &mut Option<String>,
        source: &str,
        key: &'static str,
        projection: Option<Projection>,
    ) {
        let Some(mut projection) = projection else {
            self.published_independent.remove(key);
            return;
        };
        if views
            .iter()
            .any(|view| view.source_id == source && focused_key.as_deref() == Some(&view.key))
        {
            *focused_key = Some(key.into());
        }
        views.retain(|view| view.source_id != source);
        let previous = self.published_independent.get(key).filter(|previous| {
            previous.track == projection.view.track
                && previous.backing == projection.backing
                && previous.memory_identity == projection.memory_identity
                && previous.recovering == projection.recovering
        });
        projection.view.generation =
            previous.map_or(self.sequence, |published| published.generation);
        self.published_independent.insert(
            key,
            IndependentPublication {
                generation: projection.view.generation,
                track: projection.view.track.clone(),
                backing: projection.backing,
                memory_identity: projection.memory_identity,
                recovering: projection.recovering,
                commands: projection.view.commands.clone(),
            },
        );
        views.push(projection.view);
    }
}

fn spawn_worker(sid: &str, epoch: u64, in_thread_worker: bool) -> io::Result<WorkerHandle> {
    let pipe_name = new_pipe_name();
    let server = create_bounded_server(&pipe_name, sid, true, 2)?;
    let (backend, expected_peer_pid, thread_stop) = if in_thread_worker {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_notify = Arc::new(Notify::new());
        let worker_pipe = pipe_name.clone();
        let worker_stop_flag = Arc::clone(&stop_flag);
        let worker_stop_notify = Arc::clone(&stop_notify);
        let handle = std::thread::Builder::new()
            .name("af-smtc-worker".into())
            .spawn(move || {
                crate::smtc_worker::run_worker_in_thread(
                    &worker_pipe,
                    worker_stop_flag,
                    worker_stop_notify,
                )
            })?;
        (
            WorkerBackend::Thread {
                handle: Some(handle),
                stop_flag: Arc::clone(&stop_flag),
                stop_notify: Arc::clone(&stop_notify),
            },
            std::process::id(),
            Some((stop_flag, stop_notify)),
        )
    } else {
        let job = JobObject::create_kill_on_close()?;
        let exe = std::env::current_exe()?;
        let mut child = Command::new(exe)
            .arg(WORKER_ARG)
            .arg(PIPE_ARG)
            .arg(&pipe_name)
            .arg(PARENT_PID_ARG)
            .arg(std::process::id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        if let Err(error) = job.assign(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        let child_pid = child.id();
        (WorkerBackend::Process { child, _job: job }, child_pid, None)
    };

    let sid = sid.to_owned();
    let (commands, cmd_rx) = mpsc::channel(16);
    let exited = Arc::new(AtomicBool::new(false));
    let dirty = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(run_worker_client(
        server,
        backend,
        expected_peer_pid,
        sid,
        cmd_rx,
        Arc::clone(&exited),
        Arc::clone(&dirty),
    ));

    Ok(WorkerHandle {
        epoch,
        commands,
        exited,
        dirty,
        thread_stop,
        ready: false,
        task,
    })
}

async fn run_worker_client(
    server: tokio::net::windows::named_pipe::NamedPipeServer,
    mut backend: WorkerBackend,
    expected_peer_pid: u32,
    sid: String,
    mut cmd_rx: mpsc::Receiver<ClientCommand>,
    exited: Arc<AtomicBool>,
    dirty: Arc<AtomicBool>,
) {
    let mut queued = VecDeque::new();
    let connected = {
        let connect = server.connect();
        tokio::pin!(connect);
        let mut poll = tokio::time::interval(Duration::from_millis(50));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let deadline = tokio::time::sleep(CONNECT_TIMEOUT);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                res = &mut connect => {
                    break match res {
                        Ok(()) => true,
                        Err(error) => {
                            tracing::warn!(
                                event = "AF-MEDIA-104",
                                result = "worker_connect_error",
                                error = %error
                            );
                            false
                        }
                    };
                }
                _ = poll.tick() => {
                    if let Some(code) = backend.try_exited() {
                        tracing::warn!(
                            event = "AF-MEDIA-104",
                            result = "worker_exited_before_connect",
                            code = ?code
                        );
                        break false;
                    }
                }
                _ = &mut deadline => {
                    tracing::warn!(
                        event = "AF-MEDIA-104",
                        result = "worker_connect_timeout"
                    );
                    break false;
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(ClientCommand::Request { request, reply }) => {
                            queued.push_back((request, reply));
                        }
                        Some(ClientCommand::Shutdown { done }) => {
                            exited.store(true, Ordering::Release);
                            shutdown_backend(backend, false).await;
                            let _ = done.send(());
                            return;
                        }
                        None => {
                            exited.store(true, Ordering::Release);
                            shutdown_backend(backend, false).await;
                            return;
                        }
                    }
                }
            }
        }
    };

    if !connected {
        fail_and_cleanup(
            exited,
            queued,
            cmd_rx,
            backend,
            "SMTC worker failed to connect",
        )
        .await;
        return;
    }

    match check_peer(&server, &sid, false) {
        Ok(peer_pid) if peer_pid == expected_peer_pid => {}
        Ok(peer_pid) => {
            drop(server);
            tracing::warn!(
                event = "AF-MEDIA-104",
                result = "worker_peer_pid_mismatch",
                expected_pid = expected_peer_pid,
                peer_pid
            );
            fail_and_cleanup(
                exited,
                queued,
                cmd_rx,
                backend,
                "SMTC worker identity mismatch",
            )
            .await;
            return;
        }
        Err(error) => {
            drop(server);
            tracing::warn!(
                event = "AF-MEDIA-104",
                result = "worker_peer_check_failed",
                error = %error
            );
            fail_and_cleanup(
                exited,
                queued,
                cmd_rx,
                backend,
                "SMTC worker peer check failed",
            )
            .await;
            return;
        }
    }

    let (mut reader, mut writer) = tokio::io::split(server);
    let (frame_tx, mut frame_rx) = mpsc::channel::<io::Result<crate::smtc_protocol::Frame>>(32);
    // 独立读任务顺序消费完整帧，避免 select! 中途取消损坏流状态。
    let _reader_task = AbortOnDrop(tokio::spawn(async move {
        loop {
            match read_frame(&mut reader).await {
                Ok(Some(frame)) => {
                    if frame_tx.send(Ok(frame)).await.is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = frame_tx.send(Err(error)).await;
                    break;
                }
            }
        }
    }));

    let mut pending: HashMap<u32, oneshot::Sender<WorkerReply>> = HashMap::new();
    let mut next_request_id: u32 = 1;
    let mut shutdown_done: Option<oneshot::Sender<()>> = None;
    let mut disconnected = false;

    while let Some((request, reply)) = queued.pop_front() {
        if reply.is_closed() {
            continue;
        }
        let req_id = next_id(&mut next_request_id);
        match encode_request(req_id, &request) {
            Ok(frame) => {
                if !tokio::time::timeout(PIPE_WRITE_TIMEOUT, write_frame(&mut writer, &frame))
                    .await
                    .is_ok_and(|res| res.is_ok())
                {
                    let _ = reply.send(Err(WorkerError::Disconnected(
                        "SMTC worker pipe write failed or timed out".into(),
                    )));
                    disconnected = true;
                    break;
                }
                pending.insert(req_id, reply);
            }
            Err(error) => {
                let _ = reply.send(Err(WorkerError::Protocol(error.to_string())));
            }
        }
    }

    if !disconnected {
        loop {
            pending.retain(|_, tx| !tx.is_closed());
            tokio::select! {
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(ClientCommand::Request { request, reply }) => {
                            if reply.is_closed() {
                                continue;
                            }
                            let req_id = next_id(&mut next_request_id);
                            match encode_request(req_id, &request) {
                                Ok(frame) => {
                                    if !tokio::time::timeout(
                                        PIPE_WRITE_TIMEOUT,
                                        write_frame(&mut writer, &frame),
                                    )
                                    .await
                                    .is_ok_and(|res| res.is_ok())
                                    {
                                        let _ = reply.send(Err(WorkerError::Disconnected(
                                            "SMTC worker pipe write failed or timed out".into(),
                                        )));
                                        break;
                                    }
                                    pending.insert(req_id, reply);
                                }
                                Err(error) => {
                                    let _ = reply.send(Err(WorkerError::Protocol(error.to_string())));
                                }
                            }
                        }
                        Some(ClientCommand::Shutdown { done }) => {
                            shutdown_done = Some(done);
                            break;
                        }
                        None => break,
                    }
                }
                incoming = frame_rx.recv() => {
                    match incoming {
                        Some(Ok(frame)) => match frame.kind {
                            FrameKind::Event => {
                                if let Ok(WorkerEvent::SessionsDirty) = decode_event(&frame) {
                                    dirty.store(true, Ordering::Release);
                                }
                            }
                            FrameKind::Response => {
                                if let Some(tx) = pending.remove(&frame.request_id) {
                                    let result = decode_response(&frame)
                                        .map(|resp| (resp, frame.binary))
                                        .map_err(|error| WorkerError::Protocol(error.to_string()));
                                    let _ = tx.send(result);
                                }
                            }
                            FrameKind::Request => {
                                tracing::warn!(
                                    event = "AF-MEDIA-104",
                                    result = "worker_unexpected_request_frame"
                                );
                            }
                        },
                        Some(Err(error)) => {
                            tracing::warn!(
                                event = "AF-MEDIA-104",
                                result = "worker_pipe_read_error",
                                error = %error
                            );
                            break;
                        }
                        None => break,
                    }
                }
            }
        }
    }

    let graceful = shutdown_done.is_some();
    if graceful {
        let stop_id = next_id(&mut next_request_id);
        if let Ok(frame) = encode_request(stop_id, &WorkerRequest::Stop)
            && tokio::time::timeout(Duration::from_millis(200), write_frame(&mut writer, &frame))
                .await
                .is_ok_and(|res| res.is_ok())
        {
            let _ = tokio::time::timeout(Duration::from_millis(200), async {
                while let Some(Ok(frame)) = frame_rx.recv().await {
                    if frame.kind == FrameKind::Response && frame.request_id == stop_id {
                        break;
                    }
                }
            })
            .await;
        }
    }

    drop(_reader_task);
    drop(writer);
    // 先置位 exited，再通知所有在途请求失败，保证调用方立即观测到退出状态。
    exited.store(true, Ordering::Release);
    for (_, reply) in queued {
        let _ = reply.send(Err(WorkerError::Disconnected(
            "SMTC worker disconnected".into(),
        )));
    }
    for (_, tx) in pending {
        let _ = tx.send(Err(WorkerError::Disconnected(
            "SMTC worker disconnected".into(),
        )));
    }
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let ClientCommand::Request { reply, .. } = cmd {
            let _ = reply.send(Err(WorkerError::Disconnected(
                "SMTC worker disconnected".into(),
            )));
        }
    }

    shutdown_backend(backend, graceful).await;
    if let Some(done) = shutdown_done {
        let _ = done.send(());
    }
}

async fn fail_and_cleanup(
    exited: Arc<AtomicBool>,
    queued: VecDeque<(WorkerRequest, oneshot::Sender<WorkerReply>)>,
    mut cmd_rx: mpsc::Receiver<ClientCommand>,
    backend: WorkerBackend,
    message: &str,
) {
    exited.store(true, Ordering::Release);
    for (_, reply) in queued {
        let _ = reply.send(Err(WorkerError::Disconnected(message.to_owned())));
    }
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let ClientCommand::Request { reply, .. } = cmd {
            let _ = reply.send(Err(WorkerError::Disconnected(message.to_owned())));
        }
    }
    shutdown_backend(backend, false).await;
}

async fn shutdown_backend(mut backend: WorkerBackend, graceful: bool) {
    let _ = tokio::task::spawn_blocking(move || match &mut backend {
        WorkerBackend::Process { child, .. } => {
            if graceful {
                let deadline = Instant::now() + Duration::from_millis(100);
                while Instant::now() < deadline {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        WorkerBackend::Thread {
            handle,
            stop_flag,
            stop_notify,
        } => {
            stop_flag.store(true, Ordering::Release);
            stop_notify.notify_waiters();
            if let Some(join_handle) = handle.take() {
                let wait_budget = if graceful {
                    Duration::from_millis(150)
                } else {
                    Duration::from_millis(50)
                };
                let deadline = Instant::now() + wait_budget;
                while Instant::now() < deadline {
                    if join_handle.is_finished() {
                        let _ = join_handle.join();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                if join_handle.is_finished() {
                    let _ = join_handle.join();
                }
            }
        }
    })
    .await;
}

fn next_id(counter: &mut u32) -> u32 {
    let current = *counter;
    *counter = counter.wrapping_add(1).max(1);
    current
}

fn new_pipe_name() -> String {
    // SAFETY: CoCreateGuid 按值返回新的 128 位 GUID，不借用外部缓冲区。
    let id = unsafe { CoCreateGuid() }
        .map(|guid| Uuid::from_fields(guid.data1, guid.data2, guid.data3, &guid.data4))
        .unwrap_or_else(|_| {
            static FALLBACK: AtomicU64 = AtomicU64::new(1);
            let seq = FALLBACK.fetch_add(1, Ordering::Relaxed);
            Uuid::from_u128(u128::from(seq))
        });
    format!(r"\\.\pipe\AF-Desktop.Smtc.{}.{}", std::process::id(), id)
}

fn effective_request_timeout(ready: bool, steady_timeout: Duration) -> Duration {
    if ready {
        steady_timeout
    } else {
        steady_timeout.max(COLD_START_TIMEOUT)
    }
}

fn map_worker_error(error: WorkerError) -> Failure {
    match error {
        WorkerError::Disconnected(msg) | WorkerError::Protocol(msg) => {
            Failure::Unavailable(msg.into())
        }
        WorkerError::Timeout => Failure::Unavailable("SMTC worker request timed out".into()),
    }
}

fn worker_failure(error: Option<String>) -> Failure {
    let message = error.unwrap_or_else(|| "SMTC worker request failed".into());
    if let Some(reason) = message.strip_prefix(REJECTED_PREFIX) {
        Failure::Rejected(reason.to_owned().into())
    } else {
        Failure::Unavailable(message.into())
    }
}

fn stale_target() -> Failure {
    Failure::Rejected("The session changed. Read the current media list again".into())
}

pub(crate) fn normalize_timeline(
    start_ms: i64,
    end_ms: i64,
    position_ms: i64,
    updated_at_unix_ms: Option<i64>,
) -> Timeline {
    let duration_ms = end_ms.saturating_sub(start_ms).max(0);
    let offset_ms = position_ms.saturating_sub(start_ms);
    let clamped = if duration_ms > 0 {
        offset_ms.clamp(0, duration_ms)
    } else {
        offset_ms.max(0)
    };
    Timeline {
        start_ms: 0,
        end_ms: duration_ms,
        position_ms: clamped,
        updated_at_unix_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_timeline_clamps_offset_and_negative_spans() {
        assert_eq!(
            normalize_timeline(1_000, 11_000, 15_000, Some(500)),
            Timeline {
                start_ms: 0,
                end_ms: 10_000,
                position_ms: 10_000,
                updated_at_unix_ms: Some(500),
            }
        );
        assert_eq!(
            normalize_timeline(5_000, 3_000, 1_000, None),
            Timeline {
                start_ms: 0,
                end_ms: 0,
                position_ms: 0,
                updated_at_unix_ms: None,
            }
        );
    }

    #[test]
    fn cold_start_timeout_relaxes_first_request_and_restores_steady_timeout() {
        assert_eq!(
            effective_request_timeout(false, REFRESH_TIMEOUT),
            COLD_START_TIMEOUT
        );
        assert_eq!(
            effective_request_timeout(false, ARTWORK_TIMEOUT),
            COLD_START_TIMEOUT
        );
        assert_eq!(
            effective_request_timeout(false, COMMAND_TIMEOUT),
            COLD_START_TIMEOUT
        );
        assert_eq!(
            effective_request_timeout(false, Duration::from_secs(5)),
            Duration::from_secs(5)
        );

        assert_eq!(
            effective_request_timeout(true, REFRESH_TIMEOUT),
            REFRESH_TIMEOUT
        );
        assert_eq!(
            effective_request_timeout(true, ARTWORK_TIMEOUT),
            ARTWORK_TIMEOUT
        );
        assert_eq!(
            effective_request_timeout(true, COMMAND_TIMEOUT),
            COMMAND_TIMEOUT
        );
    }

    #[tokio::test(start_paused = true)]
    async fn worker_handle_first_frame_tolerates_cold_start_then_enforces_steady_timeout() {
        let (commands, mut cmd_rx) = mpsc::channel(4);
        let exited = Arc::new(AtomicBool::new(false));
        let dirty = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    ClientCommand::Request { reply, .. } => {
                        // 1_200ms 超过稳态 REFRESH_TIMEOUT(950ms)，但在冷启动 2_500ms 内。
                        tokio::time::sleep(Duration::from_millis(1_200)).await;
                        let _ = reply.send(Ok((
                            WorkerResponse {
                                ok: true,
                                ..Default::default()
                            },
                            None,
                        )));
                    }
                    ClientCommand::Shutdown { done } => {
                        let _ = done.send(());
                        break;
                    }
                }
            }
        });

        let mut handle = WorkerHandle {
            epoch: 1,
            commands,
            exited,
            dirty,
            thread_stop: None,
            ready: false,
            task,
        };
        assert!(!handle.ready);
        assert_eq!(handle.request_timeout(REFRESH_TIMEOUT), COLD_START_TIMEOUT);

        let first = handle
            .request(
                WorkerRequest::GetSessions,
                handle.request_timeout(REFRESH_TIMEOUT),
            )
            .await;
        assert!(matches!(first, Ok((ref resp, None)) if resp.ok));

        handle.mark_ready();
        assert!(handle.ready);
        assert_eq!(handle.request_timeout(REFRESH_TIMEOUT), REFRESH_TIMEOUT);

        let steady = handle
            .request(
                WorkerRequest::GetSessions,
                handle.request_timeout(REFRESH_TIMEOUT),
            )
            .await;
        assert!(matches!(steady, Err(WorkerError::Timeout)));

        handle.stop().await;
    }

    #[tokio::test]
    async fn worker_handle_drop_signals_in_thread_stop_flag_and_notify() {
        let (commands, _cmd_rx) = mpsc::channel(4);
        let exited = Arc::new(AtomicBool::new(false));
        let dirty = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_notify = Arc::new(Notify::new());
        let notified = stop_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let task = tokio::spawn(std::future::pending::<()>());
        let handle = WorkerHandle {
            epoch: 1,
            commands,
            exited: Arc::clone(&exited),
            dirty,
            thread_stop: Some((Arc::clone(&stop_flag), Arc::clone(&stop_notify))),
            ready: false,
            task,
        };
        drop(handle);

        assert!(exited.load(Ordering::Acquire));
        assert!(stop_flag.load(Ordering::Acquire));
        tokio::time::timeout(Duration::from_millis(100), notified)
            .await
            .expect("drop should wake in-thread worker notify");
    }
}
