//! 独立 SMTC 工作子进程：独占 WinRT apartment 与系统会话句柄，经命名管道响应主进程。

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use af_contract::media::{MediaAction, MediaSession, Playback, Timeline, Track};
use af_media::source_id;
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::sync::{Notify, mpsc};
use windows::Foundation::{IClosable, TypedEventHandler};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    MediaPropertiesChangedEventArgs, SessionsChangedEventArgs,
};
use windows::Media::{MediaPlaybackAutoRepeatMode as RepeatMode, MediaPlaybackType};
use windows::Storage::Streams::DataReader;
use windows::Win32::Foundation::{ERROR_PIPE_BUSY, HANDLE};
use windows::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows::core::Interface;

use crate::smtc::normalize_timeline;
use crate::smtc_protocol::{
    Frame, FrameKind, MAX_ARTWORK_BYTES, MAX_BINARY_BYTES, WorkerEvent, WorkerRequest,
    WorkerResponse, decode_request, encode_event, encode_response, read_frame, write_frame,
};
use crate::winrt::{Apartment, wait};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_RETRY_DELAY: Duration = Duration::from_millis(20);
const MAX_SESSIONS: u32 = 64;
const METADATA_TIMEOUT: Duration = Duration::from_millis(500);
const MANAGER_TIMEOUT: Duration = Duration::from_millis(750);
const STREAM_TIMEOUT: Duration = Duration::from_millis(400);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_CAPTURE_RETRIES: usize = 3;
const MAX_ARTWORK_DIM: u32 = 512;
const MAX_ARTWORK_DECODE_DIM: u32 = 4096;
const MAX_ARTWORK_DECODE_ALLOC: u64 = 64 * 1024 * 1024;
const ARTWORK_ALPHA_BG: [u8; 3] = [0x18, 0x18, 0x18];
const ARTWORK_JPEG_QUALITIES: [u8; 3] = [85, 72, 55];
const UNIX_EPOCH_FROM_1601_MS: i64 = 11_644_473_600_000;
const REJECTED_PREFIX: &str = "rejected: ";

pub fn run_worker(pipe_name: &str, parent_pid: u32) -> i32 {
    if pipe_name.is_empty() || parent_pid == 0 {
        return 2;
    }

    let parent_exited = Arc::new(AtomicBool::new(false));
    let exit_notify = Arc::new(Notify::new());
    spawn_parent_watcher(
        parent_pid,
        Arc::clone(&parent_exited),
        Arc::clone(&exit_notify),
    );

    run_worker_in_thread(pipe_name, parent_exited, exit_notify)
}

/// 在独立 OS 线程中运行 SMTC 工作器（同进程隔离模式，不派生父进程监控线程）。
pub fn run_worker_in_thread(
    pipe_name: &str,
    stop_flag: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
) -> i32 {
    if pipe_name.is_empty() {
        return 2;
    }

    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return 3;
    };

    let code = runtime.block_on(worker_main(pipe_name, stop_flag, stop_notify));
    runtime.shutdown_timeout(Duration::from_millis(100));
    code
}

fn spawn_parent_watcher(parent_pid: u32, exited: Arc<AtomicBool>, notify: Arc<Notify>) {
    let _ = std::thread::Builder::new()
        .name("smtc-parent-watch".into())
        .spawn(move || {
            // SAFETY: 仅请求 PROCESS_SYNCHRONIZE 权限监听父进程退出；成功句柄由 OwnedHandle 独占管理。
            let handle = unsafe {
                OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid)
                    .map(|raw| OwnedHandle::from_raw_handle(raw.0))
            };
            if let Ok(handle) = handle {
                // SAFETY: handle 在本次等待期间保持有效，父进程退出后返回。
                let _ = unsafe { WaitForSingleObject(HANDLE(handle.as_raw_handle()), INFINITE) };
            }
            exited.store(true, Ordering::Release);
            notify.notify_waiters();
        });
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn worker_main(
    pipe_name: &str,
    parent_exited: Arc<AtomicBool>,
    exit_notify: Arc<Notify>,
) -> i32 {
    let Ok(pipe) = connect_pipe(pipe_name, &parent_exited, &exit_notify).await else {
        return if parent_exited.load(Ordering::Acquire) {
            0
        } else {
            4
        };
    };

    if parent_exited.load(Ordering::Acquire) {
        return 0;
    }

    let Ok(_apartment) = Apartment::start() else {
        tracing::warn!(event = "AF-MEDIA-104", result = "worker_apartment_failed");
        return 5;
    };

    let dirty_flag = Arc::new(AtomicBool::new(false));
    let dirty_notify = Arc::new(Notify::new());
    let Ok(mut state) =
        WorkerState::start(Arc::clone(&dirty_flag), Arc::clone(&dirty_notify)).await
    else {
        tracing::warn!(event = "AF-MEDIA-104", result = "worker_manager_failed");
        return 6;
    };

    let (mut reader, mut writer) = tokio::io::split(pipe);
    let (frame_tx, mut frame_rx) = mpsc::channel::<io::Result<Frame>>(16);
    // 独立任务顺序读帧，避免 select! 取消 read_frame 破坏帧边界。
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

    let mut exit_code = 0;
    loop {
        tokio::select! {
            incoming = frame_rx.recv() => {
                match incoming {
                    Some(Ok(frame)) => {
                        let (should_stop, reply) = state.handle_frame(&frame).await;
                        if let Some(reply_frame) = reply
                            && write_frame(&mut writer, &reply_frame).await.is_err()
                        {
                            break;
                        }
                        if should_stop {
                            break;
                        }
                    }
                    Some(Err(error)) => {
                        tracing::warn!(
                            event = "AF-MEDIA-104",
                            result = "worker_read_failed",
                            error = %error
                        );
                        exit_code = 7;
                        break;
                    }
                    None => break,
                }
            }
            _ = wait_flag(&dirty_flag, &dirty_notify) => {
                dirty_flag.store(false, Ordering::Release);
                if let Ok(event) = encode_event(&WorkerEvent::SessionsDirty)
                    && write_frame(&mut writer, &event).await.is_err()
                {
                    break;
                }
            }
            _ = wait_flag(&parent_exited, &exit_notify) => {
                break;
            }
        }
    }

    drop(_reader_task);
    // 显式先释放 SMTC 会话和 Manager 事件订阅，再让 _apartment 执行 RoUninitialize。
    drop(state);
    exit_code
}

async fn connect_pipe(
    pipe_name: &str,
    parent_exited: &AtomicBool,
    exit_notify: &Notify,
) -> io::Result<NamedPipeClient> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        if parent_exited.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "parent exited"));
        }
        match ClientOptions::new().open(pipe_name) {
            Ok(client) => return Ok(client),
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32)
                    || error.kind() == io::ErrorKind::NotFound =>
            {
                if Instant::now() >= deadline {
                    return Err(error);
                }
                tokio::select! {
                    _ = tokio::time::sleep(CONNECT_RETRY_DELAY) => {}
                    _ = wait_flag(parent_exited, exit_notify) => {
                        return Err(io::Error::new(io::ErrorKind::BrokenPipe, "parent exited"));
                    }
                }
            }
            Err(error) => return Err(error),
        }
    }
}

async fn wait_flag(flag: &AtomicBool, notify: &Notify) {
    loop {
        let notified = notify.notified();
        if flag.load(Ordering::Acquire) {
            return;
        }
        notified.await;
    }
}

struct Catalog {
    manager: Manager,
    revision: Arc<AtomicU64>,
    subscription: i64,
}

impl Drop for Catalog {
    fn drop(&mut self) {
        let _ = self.manager.RemoveSessionsChanged(self.subscription);
    }
}

struct SessionEntry {
    session: Session,
    key: String,
    source_id: String,
    revision: Arc<AtomicU64>,
    subscription: i64,
    track: Option<(u64, Track)>,
    published: Option<Published>,
}

#[derive(Clone, Copy)]
struct Published {
    generation: u64,
    catalog_revision: u64,
    track_revision: u64,
}

impl SessionEntry {
    fn new(
        session: Session,
        key: String,
        dirty_flag: Arc<AtomicBool>,
        dirty_notify: Arc<Notify>,
    ) -> io::Result<Self> {
        let id = source_id(&session.SourceAppUserModelId()?.to_string_lossy());
        if id.is_empty() {
            return Err(io::Error::other("SMTC source has no identity"));
        }
        let revision = Arc::new(AtomicU64::new(0));
        let changed = Arc::clone(&revision);
        let handler =
            TypedEventHandler::<Session, MediaPropertiesChangedEventArgs>::new(move |_, _| {
                changed.fetch_add(1, Ordering::AcqRel);
                dirty_flag.store(true, Ordering::Release);
                dirty_notify.notify_one();
                Ok(())
            });
        let subscription = session.MediaPropertiesChanged(&handler)?;
        Ok(Self {
            session,
            key,
            source_id: id,
            revision,
            subscription,
            track: None,
            published: None,
        })
    }

    async fn capture(&mut self) -> Option<MediaSession> {
        if playback(&self.session).0 == Playback::Closed {
            return None;
        }
        let generation = self.revision.load(Ordering::Acquire);
        if self
            .track
            .as_ref()
            .is_none_or(|(saved, _)| *saved != generation)
        {
            self.track = None;
            if let Some(track) = self.read_track().await
                && self.revision.load(Ordering::Acquire) == generation
            {
                self.track = Some((generation, track));
            }
        }
        let (playback, commands, is_video) = playback(&self.session);
        if playback == Playback::Closed {
            return None;
        }
        Some(MediaSession {
            key: self.key.clone(),
            source_id: self.source_id.clone(),
            generation,
            playback,
            track: self.track.as_ref().map(|(_, track)| Track {
                is_video: is_video || track.is_video,
                ..track.clone()
            }),
            timeline: timeline(&self.session),
            commands,
        })
    }

    async fn read_track(&self) -> Option<Track> {
        let operation = self.session.TryGetMediaPropertiesAsync().ok()?;
        let properties = wait(operation, METADATA_TIMEOUT).await.ok()?;
        Some(Track {
            title: properties.Title().ok()?.to_string_lossy(),
            artist: properties.Artist().ok()?.to_string_lossy(),
            album: properties.AlbumTitle().ok()?.to_string_lossy(),
            artwork_available: properties.Thumbnail().is_ok(),
            source_track_id: None,
            netease_metadata_origin: None,
            is_video: properties.PlaybackType().and_then(|kind| kind.Value())
                == Ok(MediaPlaybackType::Video),
        })
    }
}

impl Drop for SessionEntry {
    fn drop(&mut self) {
        let _ = self.session.RemoveMediaPropertiesChanged(self.subscription);
    }
}

struct WorkerState {
    // 保持字段顺序：sessions 必须先于 catalog 释放。
    sessions: Vec<SessionEntry>,
    catalog: Catalog,
    dirty_flag: Arc<AtomicBool>,
    dirty_notify: Arc<Notify>,
    sequence: u64,
    next_id: u64,
    last_good: Option<(Vec<MediaSession>, Option<String>)>,
}

impl WorkerState {
    async fn start(dirty_flag: Arc<AtomicBool>, dirty_notify: Arc<Notify>) -> io::Result<Self> {
        let manager = wait(Manager::RequestAsync()?, MANAGER_TIMEOUT).await?;
        let revision = Arc::new(AtomicU64::new(0));
        let changed = Arc::clone(&revision);
        let flag = Arc::clone(&dirty_flag);
        let notify = Arc::clone(&dirty_notify);
        let handler = TypedEventHandler::<Manager, SessionsChangedEventArgs>::new(move |_, _| {
            changed.fetch_add(1, Ordering::AcqRel);
            flag.store(true, Ordering::Release);
            notify.notify_one();
            Ok(())
        });
        let subscription = manager.SessionsChanged(&handler)?;
        Ok(Self {
            sessions: Vec::new(),
            catalog: Catalog {
                manager,
                revision,
                subscription,
            },
            dirty_flag,
            dirty_notify,
            sequence: 0,
            next_id: 0,
            last_good: None,
        })
    }

    async fn handle_frame(&mut self, frame: &Frame) -> (bool, Option<Frame>) {
        if frame.kind != FrameKind::Request {
            return (false, None);
        }
        let request = match decode_request(frame) {
            Ok(request) => request,
            Err(error) => {
                let response = err_response(error.to_string());
                return (
                    false,
                    encode_response(frame.request_id, &response, None).ok(),
                );
            }
        };
        let (should_stop, response, binary) = match request {
            WorkerRequest::GetSessions => match self.get_sessions().await {
                Ok((sessions, focused_key)) => (
                    false,
                    WorkerResponse {
                        ok: true,
                        sessions,
                        focused_key,
                        ..Default::default()
                    },
                    None,
                ),
                Err(error) => (false, err_response(error.to_string()), None),
            },
            WorkerRequest::Artwork { key } => match self.read_artwork(&key).await {
                Ok((content_type, bytes)) => (
                    false,
                    WorkerResponse {
                        ok: true,
                        artwork_content_type: Some(content_type),
                        ..Default::default()
                    },
                    Some(bytes),
                ),
                Err(error) => (false, err_response(error), None),
            },
            WorkerRequest::Control {
                key,
                operation,
                position_ms,
            } => match self.control(&key, operation, position_ms).await {
                Ok(()) => (
                    false,
                    WorkerResponse {
                        ok: true,
                        ..Default::default()
                    },
                    None,
                ),
                Err(error) => (false, err_response(error), None),
            },
            WorkerRequest::Stop => (
                true,
                WorkerResponse {
                    ok: true,
                    ..Default::default()
                },
                None,
            ),
        };
        (
            should_stop,
            encode_response(frame.request_id, &response, binary).ok(),
        )
    }

    async fn get_sessions(&mut self) -> io::Result<(Vec<MediaSession>, Option<String>)> {
        for attempt in 0..MAX_CAPTURE_RETRIES {
            match self.capture_sessions().await {
                Err(error)
                    if error.kind() == io::ErrorKind::Interrupted
                        && attempt + 1 < MAX_CAPTURE_RETRIES =>
                {
                    continue;
                }
                result => return resolve_capture_result(result, &mut self.last_good),
            }
        }
        unreachable!("capture retry loop terminates on final attempt")
    }

    async fn capture_sessions(&mut self) -> io::Result<(Vec<MediaSession>, Option<String>)> {
        let revision = self.catalog.revision.load(Ordering::Acquire);
        let sessions = self.sessions_from_system()?;
        self.sessions.retain(|entry| {
            sessions.contains(&entry.session) && playback(&entry.session).0 != Playback::Closed
        });
        for session in sessions {
            if !self.sessions.iter().any(|entry| entry.session == session)
                && playback(&session).0 != Playback::Closed
            {
                self.next_id += 1;
                self.sessions.push(SessionEntry::new(
                    session,
                    format!("smtc-{}", self.next_id),
                    Arc::clone(&self.dirty_flag),
                    Arc::clone(&self.dirty_notify),
                )?);
            }
        }
        let mut focused_key = self
            .catalog
            .manager
            .GetCurrentSession()
            .ok()
            .and_then(|focused| {
                self.sessions
                    .iter()
                    .find(|entry| entry.session == focused)
                    .map(|entry| entry.key.clone())
            });
        let mut views = Vec::with_capacity(self.sessions.len());
        let mut index = 0;
        while index < self.sessions.len() {
            if self.sessions[index]
                .published
                .is_some_and(|previous| previous.catalog_revision != revision)
            {
                self.sessions[index].track = None;
            }
            if let Some(view) = self.sessions[index].capture().await {
                views.push(view);
                index += 1;
            } else {
                let removed = self.sessions.remove(index);
                if focused_key.as_deref() == Some(removed.key.as_str()) {
                    focused_key = None;
                }
            }
        }
        if revision != self.catalog.revision.load(Ordering::Acquire)
            || views
                .iter()
                .zip(&self.sessions)
                .any(|(view, entry)| view.generation != entry.revision.load(Ordering::Acquire))
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "SMTC changed during refresh",
            ));
        }
        self.sequence += 1;
        for (view, entry) in views.iter_mut().zip(&mut self.sessions) {
            let track_revision = view.generation;
            let published = entry
                .published
                .filter(|previous| {
                    previous.catalog_revision == revision
                        && previous.track_revision == track_revision
                })
                .unwrap_or(Published {
                    generation: self.sequence,
                    catalog_revision: revision,
                    track_revision,
                });
            entry.published = Some(published);
            view.generation = published.generation;
        }
        Ok((views, focused_key))
    }

    async fn read_artwork(&self, key: &str) -> Result<(String, Vec<u8>), String> {
        let entry = self.find_live_entry(key)?;
        let published = entry
            .published
            .ok_or_else(|| rejected("The session changed. Read the current media list again"))?;
        let artwork = read_thumbnail_bytes(&entry.session)
            .await
            .map_err(|error| error.to_string())?;
        self.check_published(entry, published)?;
        Ok(artwork)
    }

    async fn control(
        &self,
        key: &str,
        operation: MediaAction,
        position_ms: Option<i64>,
    ) -> Result<(), String> {
        if (operation == MediaAction::Seek) != position_ms.is_some() {
            return Err(rejected(
                "Seek requires a position and other actions do not accept one",
            ));
        }
        let entry = self.find_live_entry(key)?;
        let published = entry
            .published
            .ok_or_else(|| rejected("The session changed. Read the current media list again"))?;
        let session = &entry.session;
        let (status, actions, _) = playback(session);
        if matches!(status, Playback::Unknown | Playback::Closed) || !actions.contains(&operation) {
            return Err(rejected("The session does not support this action"));
        }
        let position = position_ms
            .map(|ms| seek_position(session, ms))
            .transpose()?;
        let repeat = if operation == MediaAction::CycleRepeat {
            let info = session.GetPlaybackInfo().map_err(|e| e.to_string())?;
            let mode = info.AutoRepeatMode().and_then(|mode| mode.Value()).ok();
            Some(match mode {
                Some(RepeatMode::List) => RepeatMode::Track,
                Some(RepeatMode::Track) => RepeatMode::None,
                _ => RepeatMode::List,
            })
        } else {
            None
        };
        self.check_published(entry, published)?;
        let async_op = match operation {
            MediaAction::Play => session.TryPlayAsync(),
            MediaAction::Pause => session.TryPauseAsync(),
            MediaAction::Toggle => session.TryTogglePlayPauseAsync(),
            MediaAction::Stop => session.TryStopAsync(),
            MediaAction::Next => session.TrySkipNextAsync(),
            MediaAction::Previous => session.TrySkipPreviousAsync(),
            MediaAction::Seek => {
                session.TryChangePlaybackPositionAsync(position.ok_or_else(|| {
                    rejected("Seek requires a position and other actions do not accept one")
                })?)
            }
            MediaAction::CycleRepeat => session.TryChangeAutoRepeatModeAsync(
                repeat.ok_or_else(|| "repeat mode unavailable".to_owned())?,
            ),
        }
        .map_err(|e| e.to_string())?;
        if !wait(async_op, COMMAND_TIMEOUT)
            .await
            .map_err(|e| e.to_string())?
        {
            return Err(rejected("The session declined the action"));
        }
        Ok(())
    }

    fn find_live_entry(&self, key: &str) -> Result<&SessionEntry, String> {
        let entry = self
            .sessions
            .iter()
            .find(|entry| entry.key == key)
            .ok_or_else(|| rejected("The session changed. Read the current media list again"))?;
        if playback(&entry.session).0 == Playback::Closed
            || !self
                .sessions_from_system()
                .map_err(|e| e.to_string())?
                .contains(&entry.session)
        {
            return Err(rejected(
                "The session changed. Read the current media list again",
            ));
        }
        Ok(entry)
    }

    fn check_published(&self, entry: &SessionEntry, expected: Published) -> Result<(), String> {
        if entry.published.is_some_and(|published| {
            published.generation == expected.generation
                && published.catalog_revision == self.catalog.revision.load(Ordering::Acquire)
                && published.track_revision == entry.revision.load(Ordering::Acquire)
        }) {
            Ok(())
        } else {
            Err(rejected(
                "The session changed. Read the current media list again",
            ))
        }
    }

    fn sessions_from_system(&self) -> io::Result<Vec<Session>> {
        let view = self.catalog.manager.GetSessions()?;
        let count = view.Size()?;
        if count > MAX_SESSIONS {
            return Err(io::Error::other("SMTC directory exceeds the session limit"));
        }
        Ok((0..count)
            .map(|index| view.GetAt(index))
            .collect::<windows::core::Result<_>>()?)
    }
}

struct CloseOnDrop(IClosable);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

async fn read_thumbnail_bytes(session: &Session) -> io::Result<(String, Vec<u8>)> {
    let properties = wait(session.TryGetMediaPropertiesAsync()?, STREAM_TIMEOUT).await?;
    let stream = wait(properties.Thumbnail()?.OpenReadAsync()?, STREAM_TIMEOUT).await?;
    let _stream_close = CloseOnDrop(stream.cast()?);
    let length = stream.Size()?;
    if length == 0 || length > MAX_BINARY_BYTES as u64 {
        return Err(io::Error::other(
            "SMTC artwork must contain between 1 byte and 4 MiB",
        ));
    }
    let length = length as u32;
    let content_type = stream.ContentType()?.to_string_lossy();
    let input = stream.GetInputStreamAt(0)?;
    let reader = DataReader::CreateDataReader(&input)?;
    // DataReader 关闭时释放关联的输入流，父流由独立的 guard 关闭。
    let _reader_close = CloseOnDrop(reader.cast()?);
    let read = wait(reader.LoadAsync(length)?, STREAM_TIMEOUT).await?;
    if read != length {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "SMTC artwork ended early",
        ));
    }
    let mut bytes = vec![0; length as usize];
    reader.ReadBytes(&mut bytes)?;
    drop(_reader_close);
    drop(_stream_close);
    compress_artwork_offloaded(content_type, bytes).await
}

async fn compress_artwork_offloaded(
    content_type: String,
    bytes: Vec<u8>,
) -> io::Result<(String, Vec<u8>)> {
    if bytes.is_empty() || bytes.len() > MAX_BINARY_BYTES {
        return Err(io::Error::other(
            "SMTC artwork must contain between 1 byte and 4 MiB",
        ));
    }
    if bytes.len() <= MAX_ARTWORK_BYTES {
        return Ok((content_type, bytes));
    }
    tokio::task::spawn_blocking(move || compress_artwork_if_needed(content_type, bytes))
        .await
        .map_err(|error| {
            io::Error::other(format!("SMTC artwork compression task failed: {error}"))
        })?
}

/// 刷新重试耗尽且仅因 SMTC 瞬时变更中断时，回退最近一次有效快照，避免误清空会话列表。
fn resolve_capture_result(
    result: io::Result<(Vec<MediaSession>, Option<String>)>,
    last_good: &mut Option<(Vec<MediaSession>, Option<String>)>,
) -> io::Result<(Vec<MediaSession>, Option<String>)> {
    match result {
        Ok(snapshot) => {
            *last_good = Some(snapshot.clone());
            Ok(snapshot)
        }
        Err(err) if err.kind() == io::ErrorKind::Interrupted => {
            if let Some(cached) = last_good.as_ref() {
                tracing::warn!(
                    event = "AF-MEDIA-104",
                    result = "smtc_capture_race_fallback_cached"
                );
                Ok(cached.clone())
            } else {
                Err(err)
            }
        }
        Err(err) => Err(err),
    }
}

/// 将 `(512 KiB, 4 MiB]` 的高清封面按比例缩至最大边 512px 并逐档 JPEG 压缩至 512 KiB 以内。
pub(crate) fn compress_artwork_if_needed(
    content_type: String,
    bytes: Vec<u8>,
) -> io::Result<(String, Vec<u8>)> {
    if bytes.is_empty() || bytes.len() > MAX_BINARY_BYTES {
        return Err(io::Error::other(
            "SMTC artwork must contain between 1 byte and 4 MiB",
        ));
    }
    if bytes.len() <= MAX_ARTWORK_BYTES {
        return Ok((content_type, bytes));
    }

    let mut reader = image::ImageReader::new(io::Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|error| {
            io::Error::other(format!("failed to sniff SMTC artwork format: {error}"))
        })?;
    if reader.format().is_none() {
        return Err(io::Error::other(
            "unsupported or unrecognized SMTC artwork format",
        ));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_ARTWORK_DECODE_DIM);
    limits.max_image_height = Some(MAX_ARTWORK_DECODE_DIM);
    limits.max_alloc = Some(MAX_ARTWORK_DECODE_ALLOC);
    reader.limits(limits);

    let decoded = reader
        .decode()
        .map_err(|error| io::Error::other(format!("failed to decode SMTC artwork: {error}")))?;
    let resized = if decoded.width() > MAX_ARTWORK_DIM || decoded.height() > MAX_ARTWORK_DIM {
        decoded.resize(
            MAX_ARTWORK_DIM,
            MAX_ARTWORK_DIM,
            image::imageops::FilterType::Triangle,
        )
    } else {
        decoded
    };
    let rgb = flatten_artwork_to_rgb8(resized);

    for quality in ARTWORK_JPEG_QUALITIES {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
            .encode(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|error| {
                io::Error::other(format!("failed to encode SMTC artwork as JPEG: {error}"))
            })?;
        if out.len() <= MAX_ARTWORK_BYTES {
            return Ok(("image/jpeg".to_owned(), out));
        }
    }

    Err(io::Error::other(
        "SMTC artwork exceeds 512 KiB after compression",
    ))
}

/// 将含 Alpha 通道的封面按标准 source-over 混合到中性深灰底 `#181818`，再输出 RGB8。
fn flatten_artwork_to_rgb8(image: image::DynamicImage) -> image::RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut buf = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for &[r, g, b, a] in rgba.as_raw().as_chunks::<4>().0 {
        match a {
            u8::MAX => buf.extend_from_slice(&[r, g, b]),
            0 => buf.extend_from_slice(&ARTWORK_ALPHA_BG),
            _ => {
                let alpha = u16::from(a);
                let inv = u16::from(u8::MAX - a);
                buf.extend_from_slice(&[
                    ((u16::from(r) * alpha + u16::from(ARTWORK_ALPHA_BG[0]) * inv + 127) / 255)
                        as u8,
                    ((u16::from(g) * alpha + u16::from(ARTWORK_ALPHA_BG[1]) * inv + 127) / 255)
                        as u8,
                    ((u16::from(b) * alpha + u16::from(ARTWORK_ALPHA_BG[2]) * inv + 127) / 255)
                        as u8,
                ]);
            }
        }
    }
    image::RgbImage::from_raw(width, height, buf)
        .expect("flattened RGB buffer length matches dimensions")
}

fn seek_position(session: &Session, position_ms: i64) -> Result<i64, String> {
    let timeline = session.GetTimelineProperties().map_err(|e| e.to_string())?;
    let start = timeline.StartTime().map_err(|e| e.to_string())?.Duration;
    let end = timeline.EndTime().map_err(|e| e.to_string())?.Duration;
    let duration = end.saturating_sub(start);
    if duration <= 0 {
        return Err(rejected("The session has no seekable timeline"));
    }
    Ok(start + position_ms.saturating_mul(10_000).clamp(0, duration))
}

fn playback(session: &Session) -> (Playback, Vec<MediaAction>, bool) {
    let Ok(info) = session.GetPlaybackInfo() else {
        return (Playback::Unknown, Vec::new(), false);
    };
    let status = match info.PlaybackStatus() {
        Ok(Status::Closed) => Playback::Closed,
        Ok(Status::Opened) => Playback::Opened,
        Ok(Status::Changing) => Playback::Changing,
        Ok(Status::Stopped) => Playback::Stopped,
        Ok(Status::Playing) => Playback::Playing,
        Ok(Status::Paused) => Playback::Paused,
        _ => Playback::Unknown,
    };
    let is_video =
        info.PlaybackType().and_then(|kind| kind.Value()) == Ok(MediaPlaybackType::Video);
    let Ok(controls) = info.Controls() else {
        return (status, Vec::new(), is_video);
    };
    let actions = [
        (MediaAction::Play, controls.IsPlayEnabled()),
        (MediaAction::Pause, controls.IsPauseEnabled()),
        (MediaAction::Toggle, controls.IsPlayPauseToggleEnabled()),
        (MediaAction::Stop, controls.IsStopEnabled()),
        (MediaAction::Next, controls.IsNextEnabled()),
        (MediaAction::Previous, controls.IsPreviousEnabled()),
        (MediaAction::Seek, controls.IsPlaybackPositionEnabled()),
        (MediaAction::CycleRepeat, controls.IsRepeatEnabled()),
    ];
    (
        status,
        actions
            .into_iter()
            .filter_map(|(action, supported)| (supported == Ok(true)).then_some(action))
            .collect(),
        is_video,
    )
}

fn timeline(session: &Session) -> Option<Timeline> {
    let timeline = session.GetTimelineProperties().ok()?;
    let start_ms = timeline.StartTime().ok()?.Duration / 10_000;
    let end_ms = timeline.EndTime().ok()?.Duration / 10_000;
    let position_ms = timeline.Position().ok()?.Duration / 10_000;
    let updated_at_unix_ms = timeline.LastUpdatedTime().ok().and_then(|time| {
        let ms = time.UniversalTime / 10_000;
        (ms >= UNIX_EPOCH_FROM_1601_MS).then_some(ms - UNIX_EPOCH_FROM_1601_MS)
    });
    Some(normalize_timeline(
        start_ms,
        end_ms,
        position_ms,
        updated_at_unix_ms,
    ))
}

fn rejected(message: &str) -> String {
    format!("{REJECTED_PREFIX}{message}")
}

fn err_response(error: String) -> WorkerResponse {
    WorkerResponse {
        ok: false,
        error: Some(error),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_session(key: &str, generation: u64) -> MediaSession {
        MediaSession {
            key: key.to_owned(),
            source_id: "spotify".to_owned(),
            generation,
            playback: Playback::Playing,
            track: None,
            timeline: None,
            commands: vec![MediaAction::Play, MediaAction::Pause],
        }
    }

    fn make_noisy_png(width: u32, height: u32) -> Vec<u8> {
        let mut img = image::RgbImage::new(width, height);
        // 确定性伪随机（xorshift64）构造高熵纹理，使 PNG 体积稳定落在 (512 KiB, 4 MiB]。
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        for pixel in img.pixels_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            pixel.0 = [state as u8, (state >> 8) as u8, (state >> 16) as u8];
        }
        let mut encoded = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut io::Cursor::new(&mut encoded), image::ImageFormat::Png)
            .expect("encode noisy test PNG");
        encoded
    }

    #[test]
    fn resolve_capture_result_caches_ok_and_falls_back_only_on_interrupted() {
        let mut last_good = None;

        // 无缓存时 Interrupted 透传错误。
        let err = resolve_capture_result(
            Err(io::Error::new(io::ErrorKind::Interrupted, "race")),
            &mut last_good,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert!(last_good.is_none());

        // Ok 刷新缓存。
        let first = (vec![sample_session("smtc-1", 1)], Some("smtc-1".to_owned()));
        let (sessions, focused) = resolve_capture_result(Ok(first), &mut last_good).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].key, "smtc-1");
        assert_eq!(sessions[0].generation, 1);
        assert_eq!(focused.as_deref(), Some("smtc-1"));

        // 有缓存时 Interrupted 回退保留旧快照。
        let (cached_sessions, cached_focused) = resolve_capture_result(
            Err(io::Error::new(io::ErrorKind::Interrupted, "race")),
            &mut last_good,
        )
        .unwrap();
        assert_eq!(cached_sessions.len(), 1);
        assert_eq!(cached_sessions[0].key, "smtc-1");
        assert_eq!(cached_sessions[0].generation, 1);
        assert_eq!(cached_focused.as_deref(), Some("smtc-1"));

        // 非 Interrupted 错误原样透传且不抹除已有缓存。
        let other = resolve_capture_result(
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed")),
            &mut last_good,
        )
        .unwrap_err();
        assert_eq!(other.kind(), io::ErrorKind::BrokenPipe);
        assert!(last_good.is_some());

        // 后续 Ok 覆盖缓存，再次 Interrupted 返回新缓存。
        let second = (vec![sample_session("smtc-2", 2)], Some("smtc-2".to_owned()));
        let _ = resolve_capture_result(Ok(second), &mut last_good).unwrap();
        let (updated_sessions, updated_focused) = resolve_capture_result(
            Err(io::Error::new(io::ErrorKind::Interrupted, "race")),
            &mut last_good,
        )
        .unwrap();
        assert_eq!(updated_sessions.len(), 1);
        assert_eq!(updated_sessions[0].key, "smtc-2");
        assert_eq!(updated_sessions[0].generation, 2);
        assert_eq!(updated_focused.as_deref(), Some("smtc-2"));
    }

    #[test]
    fn compress_artwork_rejects_empty_and_over_binary_limit() {
        assert!(compress_artwork_if_needed("image/png".to_owned(), Vec::new()).is_err());
        assert!(
            compress_artwork_if_needed("image/png".to_owned(), vec![0u8; MAX_BINARY_BYTES + 1])
                .is_err()
        );
    }

    #[test]
    fn compress_artwork_passes_through_under_or_equal_artwork_limit() {
        let small = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a];
        let (content_type, bytes) =
            compress_artwork_if_needed("image/png".to_owned(), small.clone()).unwrap();
        assert_eq!(content_type, "image/png");
        assert_eq!(bytes, small);

        let exact_limit = vec![0xAB; MAX_ARTWORK_BYTES];
        let (content_type, bytes) =
            compress_artwork_if_needed("image/webp".to_owned(), exact_limit.clone()).unwrap();
        assert_eq!(content_type, "image/webp");
        assert_eq!(bytes.len(), MAX_ARTWORK_BYTES);
        assert_eq!(bytes, exact_limit);
    }

    #[test]
    fn compress_artwork_resizes_and_reencodes_oversized_png_to_jpeg() {
        let png = make_noisy_png(1024, 1024);
        assert!(
            png.len() > MAX_ARTWORK_BYTES && png.len() <= MAX_BINARY_BYTES,
            "expected noisy 1024x1024 PNG in (512 KiB, 4 MiB], got {} bytes",
            png.len()
        );

        let (content_type, compressed) =
            compress_artwork_if_needed("image/png".to_owned(), png).unwrap();
        assert_eq!(content_type, "image/jpeg");
        assert!(!compressed.is_empty());
        assert!(compressed.len() <= MAX_ARTWORK_BYTES);

        let decoded = image::load_from_memory(&compressed).expect("decode compressed JPEG");
        assert_eq!(decoded.width().max(decoded.height()), MAX_ARTWORK_DIM);
    }

    #[test]
    fn flatten_artwork_blends_alpha_onto_neutral_dark_gray() {
        let mut rgba = image::RgbaImage::new(3, 1);
        rgba.put_pixel(0, 0, image::Rgba([0, 0, 0, 0]));
        rgba.put_pixel(1, 0, image::Rgba([255, 0, 0, 128]));
        rgba.put_pixel(2, 0, image::Rgba([12, 34, 56, 255]));

        let rgb = flatten_artwork_to_rgb8(image::DynamicImage::ImageRgba8(rgba));
        assert_eq!(rgb.get_pixel(0, 0).0, ARTWORK_ALPHA_BG);
        assert_eq!(rgb.get_pixel(1, 0).0, [140, 12, 12]);
        assert_eq!(rgb.get_pixel(2, 0).0, [12, 34, 56]);
    }

    #[test]
    fn compress_artwork_blends_transparent_png_onto_dark_gray_not_black() {
        let width = 1024;
        let height = 1024;
        let mut img = image::RgbaImage::new(width, height);
        let mut state: u64 = 0x517C_C1B7_2722_0A95;
        for y in 0..height {
            for x in 0..width {
                if y < height / 2 {
                    img.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                } else {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    img.put_pixel(
                        x,
                        y,
                        image::Rgba([state as u8, (state >> 8) as u8, (state >> 16) as u8, 255]),
                    );
                }
            }
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode RGBA test PNG");
        assert!(
            png.len() > MAX_ARTWORK_BYTES && png.len() <= MAX_BINARY_BYTES,
            "expected RGBA PNG in (512 KiB, 4 MiB], got {} bytes",
            png.len()
        );

        let (content_type, compressed) =
            compress_artwork_if_needed("image/png".to_owned(), png).unwrap();
        assert_eq!(content_type, "image/jpeg");
        assert!(compressed.len() <= MAX_ARTWORK_BYTES);

        let decoded = image::load_from_memory(&compressed)
            .expect("decode compressed JPEG")
            .to_rgb8();
        assert_eq!(decoded.dimensions(), (MAX_ARTWORK_DIM, MAX_ARTWORK_DIM));

        // 透明区域应混合为中性深灰 #181818，而非纯黑 #000000。
        let px = decoded.get_pixel(128, 64).0;
        for (channel, expected) in px.into_iter().zip(ARTWORK_ALPHA_BG) {
            assert!(
                channel.abs_diff(expected) <= 4,
                "expected transparent region near {ARTWORK_ALPHA_BG:?}, got {px:?}"
            );
        }
    }

    #[test]
    fn compress_artwork_rejects_corrupt_and_over_dimension_limit_images() {
        let unknown_bytes = vec![0xFF; MAX_ARTWORK_BYTES + 128];
        assert!(
            compress_artwork_if_needed("application/octet-stream".to_owned(), unknown_bytes)
                .is_err()
        );

        let mut corrupt_png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        corrupt_png.resize(MAX_ARTWORK_BYTES + 128, 0x5A);
        assert!(compress_artwork_if_needed("image/png".to_owned(), corrupt_png).is_err());

        let oversized_dim_png = make_noisy_png(MAX_ARTWORK_DECODE_DIM + 1, 64);
        assert!(
            oversized_dim_png.len() > MAX_ARTWORK_BYTES
                && oversized_dim_png.len() <= MAX_BINARY_BYTES,
            "expected over-dimension PNG in (512 KiB, 4 MiB], got {} bytes",
            oversized_dim_png.len()
        );
        assert!(compress_artwork_if_needed("image/png".to_owned(), oversized_dim_png).is_err());
    }

    #[tokio::test]
    async fn compress_artwork_offloaded_handles_passthrough_and_oversized_png() {
        let small = vec![1, 2, 3, 4];
        let (ct, out) = compress_artwork_offloaded("image/png".to_owned(), small.clone())
            .await
            .unwrap();
        assert_eq!(ct, "image/png");
        assert_eq!(out, small);

        let png = make_noisy_png(1024, 1024);
        let (ct, compressed) = compress_artwork_offloaded("image/png".to_owned(), png)
            .await
            .unwrap();
        assert_eq!(ct, "image/jpeg");
        assert!(compressed.len() <= MAX_ARTWORK_BYTES);
    }
}
