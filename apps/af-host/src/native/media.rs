use super::{
    menu,
    preferences::{self, Preferences},
};
use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use af_audio::{
    device::Direction,
    routing::Role,
    volume::{Application, Change as VolumeChange},
};
use af_client::{connect_bus_async, query_async, watch_media_async};
use af_contract::{
    Command, ErrorCode, Reply,
    audio::{ApplicationVolume, Device as AudioDevice, ReadState},
    bus::{Payload as BusPayload, SubscriptionOptions, Topic as BusTopic},
    lyrics::State as LyricsState,
    media::{MediaAction, MediaSession, MediaTarget, Playback, Timeline, Track},
    settings::{ApplyStatus, DesktopCardPlacement, Mutation, PreferenceChanges, SurfaceMode},
    spectrum::Target as SpectrumTarget,
};
use tokio::sync::{mpsc, oneshot, watch};

pub(super) const COVER_SIZE: u32 = 128;
const COVER_MAX_DIM: u32 = 512;
const INTERACTION_QUEUE: usize = 32;
const VOLUME_DEBOUNCE: Duration = Duration::from_millis(100);
const VOLUME_SETTLE_GUARD: Duration = Duration::from_millis(500);
const DEVICE_PREVIEW_DEBOUNCE: Duration = Duration::from_millis(1200);
const QUEUE_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
const PREVIEW_DEVICE_TOOLTIP_DURATION: Duration = Duration::from_millis(1400);
const PREVIEW_VOLUME_TOOLTIP_DURATION: Duration = Duration::from_millis(1100);
const RESULT_TOOLTIP_DURATION: Duration = Duration::from_millis(1100);
const AUDIO_CACHE_TTL: Duration = Duration::from_secs(2);
const METRICS_RETRY_BASE_MS: u64 = 2_000;
const METRICS_RETRY_MAX_MS: u64 = 8_000;
const MIN_SPECTRUM_BANDS: usize = 9;
const MAX_SPECTRUM_BANDS: usize = 32;
const MIN_SPECTRUM_FPS: u8 = 5;
const MAX_SPECTRUM_FPS: u8 = 30;
const SPECTRUM_RETRY_BASE_MS: u64 = 250;
const SPECTRUM_RETRY_MAX_MS: u64 = 2_000;
const LYRICS_RETRY_BASE_MS: u64 = 500;
const LYRICS_RETRY_MAX_MS: u64 = 4_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Song {
    instance: String,
    connection: u64,
    key: String,
    source_id: String,
    generation: u64,
    pub title: String,
    pub artist: String,
    track: Option<Track>,
    pub playing: bool,
    pub timeline: Option<Timeline>,
    actions: Vec<MediaAction>,
}

impl Song {
    pub(super) fn new(instance: &str, connection: u64, session: &MediaSession) -> Self {
        let track = session.track.clone();
        Self {
            instance: instance.into(),
            connection,
            key: session.key.clone(),
            source_id: session.source_id.clone(),
            generation: session.generation,
            title: track
                .as_ref()
                .map(|track| track.title.as_str())
                .filter(|title| !title.trim().is_empty())
                .unwrap_or(&session.source_id)
                .into(),
            artist: track
                .as_ref()
                .map(|track| track.artist.clone())
                .unwrap_or_default(),
            track,
            playing: session.playback == Playback::Playing,
            timeline: session.timeline,
            actions: session.commands.clone(),
        }
    }

    /// 估算当前播放位置（毫秒）与曲目总时长（毫秒），播放态下按 `updated_at_unix_ms` 补偿。
    pub(super) fn live_position_ms(&self) -> Option<(u64, Option<u64>)> {
        let tl = self.timeline?;
        let duration = tl
            .end_ms
            .checked_sub(tl.start_ms)
            .filter(|&d| d > 0)
            .map(|d| d as u64);
        let mut pos = (tl.position_ms - tl.start_ms).max(0) as u64;
        if self.playing
            && let Some(updated) = tl.updated_at_unix_ms
            && let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH)
        {
            let now_ms = i64::try_from(now.as_millis()).unwrap_or(i64::MAX);
            let elapsed = now_ms.saturating_sub(updated).clamp(0, 15_000) as u64;
            pos = pos.saturating_add(elapsed);
        }
        if let Some(dur) = duration {
            pos = pos.min(dur);
        }
        Some((pos, duration))
    }

    pub(super) fn source_id(&self) -> &str {
        &self.source_id
    }

    pub(super) fn album(&self) -> &str {
        self.track.as_ref().map_or("", |track| track.album.as_str())
    }

    pub(super) fn target(&self) -> MediaTarget {
        MediaTarget {
            instance_id: self.instance.clone(),
            key: self.key.clone(),
            generation: self.generation,
        }
    }

    pub(super) fn same_track(&self, other: &Self) -> bool {
        self.connection == other.connection
            && self.instance == other.instance
            && self.key == other.key
            && self.generation == other.generation
            && self.track == other.track
    }

    /// 比较影响任务栏外观与操作按钮的可见字段，忽略 `timeline` 进度时间戳抖动。
    pub(super) fn same_visible_chrome(&self, other: &Self) -> bool {
        self.same_track(other)
            && self.source_id == other.source_id
            && self.title == other.title
            && self.artist == other.artist
            && self.playing == other.playing
            && self.actions == other.actions
    }

    pub fn supports(&self, action: MediaAction) -> bool {
        self.actions.contains(&action)
    }

    pub fn play_button(&self) -> Option<MediaAction> {
        let desired = if self.playing {
            MediaAction::Pause
        } else {
            MediaAction::Play
        };
        if self.supports(desired) {
            Some(desired)
        } else {
            self.supports(MediaAction::Toggle)
                .then_some(MediaAction::Toggle)
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::native) struct DecodedCover {
    pub size: [u32; 2],
    pub pixels: Arc<[u8]>,
    pub dominant_seed: Option<[u8; 4]>,
}

impl DecodedCover {
    pub(in crate::native) fn from_square(side: u32, pixels: Arc<[u8]>) -> Self {
        let dominant_seed = crate::native::preferences::Preferences::dominant_cover_seed(&pixels);
        Self {
            size: [side, side],
            pixels,
            dominant_seed,
        }
    }

    pub(in crate::native) fn aspect_ratio(&self) -> f32 {
        if self.size[0] == 0 || self.size[1] == 0 {
            1.0
        } else {
            self.size[0] as f32 / self.size[1] as f32
        }
    }

    pub(in crate::native) fn ptr_eq(&self, other: &Self) -> bool {
        self.size == other.size && Arc::ptr_eq(&self.pixels, &other.pixels)
    }
}

struct Cover {
    epoch: u64,
    song: Arc<Song>,
    decoded: DecodedCover,
}

impl Cover {
    fn matches(&self, epoch: u64, song: &Song) -> bool {
        self.epoch == epoch && self.song.same_track(song)
    }
}

/// 切歌滚轮单飞门禁令牌；随 `Activation` 生命周期释放，保证在途标记必归零。
pub(super) struct SkipGateGuard(Arc<AtomicBool>);

impl SkipGateGuard {
    pub(super) fn new(flag: Arc<AtomicBool>) -> Self {
        Self(flag)
    }
}

impl Drop for SkipGateGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) struct Activation {
    pub visible: Weak<()>,
    pub song: Arc<Song>,
    pub action: MediaAction,
    pub _guard: Option<SkipGateGuard>,
}

impl Activation {
    fn valid(&self, latest: Option<&Arc<Song>>) -> bool {
        self.visible.upgrade().is_some()
            && latest
                .is_some_and(|song| Arc::ptr_eq(song, &self.song) && song.supports(self.action))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FeedbackKind {
    PreviewDevice,
    PreviewVolume,
    Result,
}

impl FeedbackKind {
    pub(super) const fn duration(self) -> Duration {
        match self {
            Self::PreviewDevice => PREVIEW_DEVICE_TOOLTIP_DURATION,
            Self::PreviewVolume => PREVIEW_VOLUME_TOOLTIP_DURATION,
            Self::Result => RESULT_TOOLTIP_DURATION,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FeedbackMessage {
    pub text: String,
    pub duration: Duration,
}

impl FeedbackMessage {
    fn new(kind: FeedbackKind, text: String) -> Self {
        Self {
            text,
            duration: kind.duration(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingDevicePreview {
    pub endpoint_id: String,
    pub label: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingVolumePreview {
    pub application_id: String,
    pub label: String,
    pub percent: u8,
}

#[derive(Clone, Debug, Default)]
pub(super) struct AudioPreviewSnapshot {
    pub output_devices: Vec<AudioDevice>,
    pub input_devices: Vec<AudioDevice>,
    pub sessions: Vec<ApplicationVolume>,
    pub pending_output: Option<PendingDevicePreview>,
    pub pending_input: Option<PendingDevicePreview>,
    pub pending_volume: Option<PendingVolumePreview>,
}

impl AudioPreviewSnapshot {
    pub(super) fn output_tooltip(&self) -> String {
        device_tooltip(
            self.pending_output.as_ref(),
            &self.output_devices,
            "输出设备",
        )
    }

    pub(super) fn input_tooltip(&self) -> String {
        device_tooltip(self.pending_input.as_ref(), &self.input_devices, "输入设备")
    }

    pub(super) fn volume_tooltip(&self, source_id: Option<&str>) -> String {
        if let Some(pending) = &self.pending_volume {
            return format!("{}: {}%", pending.label, pending.percent);
        }
        if let Some(app) = select_active_audio_session(&self.sessions, source_id) {
            return format!(
                "{}: {}%",
                application_label(&app.application),
                app.volume_percent
            );
        }
        "应用音量".into()
    }
}

fn device_tooltip(
    pending: Option<&PendingDevicePreview>,
    devices: &[AudioDevice],
    fallback: &str,
) -> String {
    if let Some(pending) = pending {
        return pending.label.clone();
    }
    if let Some(current) = devices
        .iter()
        .find(|device| device.default_roles.contains(&Role::Multimedia))
        .or_else(|| devices.first())
    {
        let name = current.name.as_deref().unwrap_or(&current.id);
        return format!("{fallback}：{name}");
    }
    fallback.into()
}

/// 纯状态机：隔离管理输出设备、输入设备与当前应用音量的滚轮预览与延迟提交计时。
#[derive(Default)]
struct AudioWheelController {
    output_devices: Vec<AudioDevice>,
    input_devices: Vec<AudioDevice>,
    sessions: Vec<ApplicationVolume>,
    last_instance_id: Option<String>,
    devices_fetched_at: Option<Instant>,
    sessions_fetched_at: Option<Instant>,
    last_volume_commit_at: Option<Instant>,
    pending_output: Option<(PendingDevicePreview, Instant)>,
    pending_input: Option<(PendingDevicePreview, Instant)>,
    pending_volume: Option<(PendingVolumePreview, Instant)>,
}

impl AudioWheelController {
    fn record_instance_id(&mut self, instance_id: String) {
        if !instance_id.is_empty() {
            self.last_instance_id = Some(instance_id);
        }
    }

    fn set_devices(&mut self, items: Vec<AudioDevice>, now: Instant) {
        self.output_devices.clear();
        self.input_devices.clear();
        for device in items {
            match device.direction {
                Direction::Output => self.output_devices.push(device),
                Direction::Input => self.input_devices.push(device),
            }
        }
        self.devices_fetched_at = Some(now);
    }

    fn set_devices_if_idle(
        &mut self,
        items: Vec<AudioDevice>,
        instance_id: Option<String>,
        now: Instant,
    ) {
        if let Some(id) = instance_id {
            self.record_instance_id(id);
        }
        let update_out = self.pending_output.is_none();
        let update_in = self.pending_input.is_none();
        if update_out {
            self.output_devices.clear();
        }
        if update_in {
            self.input_devices.clear();
        }
        for device in items {
            match device.direction {
                Direction::Output if update_out => self.output_devices.push(device),
                Direction::Input if update_in => self.input_devices.push(device),
                _ => {}
            }
        }
        if update_out && update_in {
            self.devices_fetched_at = Some(now);
        }
    }

    fn set_sessions(&mut self, items: Vec<ApplicationVolume>, now: Instant) {
        self.sessions = items;
        self.sessions_fetched_at = Some(now);
    }

    fn can_accept_sessions_refresh(&self, now: Instant) -> bool {
        self.pending_volume.is_none()
            && self
                .last_volume_commit_at
                .is_none_or(|t| now.saturating_duration_since(t) >= VOLUME_SETTLE_GUARD)
    }

    fn set_sessions_if_idle(
        &mut self,
        items: Vec<ApplicationVolume>,
        instance_id: Option<String>,
        now: Instant,
    ) -> bool {
        if let Some(id) = instance_id {
            self.record_instance_id(id);
        }
        if !self.can_accept_sessions_refresh(now) {
            return false;
        }
        self.set_sessions(items, now);
        true
    }

    fn apply_volume_readback(
        &mut self,
        application_id: &str,
        percent: u8,
        muted: bool,
        now: Instant,
    ) {
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|item| item.id == application_id)
        {
            session.volume_percent = percent.min(100);
            session.muted = muted;
        }
        self.sessions_fetched_at = Some(now);
        self.last_volume_commit_at = Some(now);
    }

    fn needs_sessions_refresh(&self, now: Instant) -> bool {
        if self.sessions.is_empty() {
            return true;
        }
        if self.pending_volume.is_some() {
            return false;
        }
        if self
            .last_volume_commit_at
            .is_some_and(|t| now.saturating_duration_since(t) < VOLUME_SETTLE_GUARD)
        {
            return false;
        }
        self.sessions_fetched_at
            .is_none_or(|at| now.saturating_duration_since(at) > AUDIO_CACHE_TTL)
    }

    fn needs_devices_refresh(&self, direction: Direction, now: Instant) -> bool {
        let (has_devices, has_pending) = match direction {
            Direction::Output => (
                !self.output_devices.is_empty(),
                self.pending_output.is_some(),
            ),
            Direction::Input => (!self.input_devices.is_empty(), self.pending_input.is_some()),
        };
        if !has_devices {
            return true;
        }
        if has_pending {
            return false;
        }
        self.devices_fetched_at
            .is_none_or(|at| now.saturating_duration_since(at) > AUDIO_CACHE_TTL)
    }

    fn snapshot(&self) -> AudioPreviewSnapshot {
        AudioPreviewSnapshot {
            output_devices: self.output_devices.clone(),
            input_devices: self.input_devices.clone(),
            sessions: self.sessions.clone(),
            pending_output: self.pending_output.as_ref().map(|(p, _)| p.clone()),
            pending_input: self.pending_input.as_ref().map(|(p, _)| p.clone()),
            pending_volume: self.pending_volume.as_ref().map(|(p, _)| p.clone()),
        }
    }

    fn preview_device(&mut self, direction: Direction, step: i32, now: Instant) -> Option<String> {
        let (devices, pending_slot) = match direction {
            Direction::Output => (&self.output_devices, &mut self.pending_output),
            Direction::Input => (&self.input_devices, &mut self.pending_input),
        };
        if devices.is_empty() {
            return None;
        }
        let base_idx = pending_slot
            .as_ref()
            .and_then(|(p, _)| devices.iter().position(|d| d.id == p.endpoint_id))
            .or_else(|| {
                devices
                    .iter()
                    .position(|d| d.default_roles.contains(&Role::Multimedia))
            })
            .unwrap_or(0);
        let next_idx = if devices.len() == 1 {
            0
        } else {
            wrap_index(base_idx, step, devices.len())
        };
        let target = &devices[next_idx];
        let label = target.name.clone().unwrap_or_else(|| target.id.clone());
        *pending_slot = Some((
            PendingDevicePreview {
                endpoint_id: target.id.clone(),
                label: label.clone(),
            },
            now + DEVICE_PREVIEW_DEBOUNCE,
        ));
        Some(label)
    }

    fn preview_volume(
        &mut self,
        delta: i32,
        source_id: Option<&str>,
        now: Instant,
    ) -> Option<String> {
        let app = select_active_audio_session(&self.sessions, source_id)?;
        let base = self
            .pending_volume
            .as_ref()
            .filter(|(p, _)| p.application_id == app.id)
            .map_or(app.volume_percent, |(p, _)| p.percent);
        let target_percent = (i32::from(base) + delta).clamp(0, 100) as u8;
        let label = application_label(&app.application);
        self.pending_volume = Some((
            PendingVolumePreview {
                application_id: app.id.clone(),
                label: label.clone(),
                percent: target_percent,
            },
            now + VOLUME_DEBOUNCE,
        ));
        Some(format!("{label}: {target_percent}%"))
    }

    fn cancel_device(&mut self, direction: Direction) {
        match direction {
            Direction::Output => self.pending_output = None,
            Direction::Input => self.pending_input = None,
        }
    }

    fn cancel_volume(&mut self) {
        self.pending_volume = None;
    }

    fn next_deadline(&self) -> Option<Instant> {
        [
            self.pending_output.as_ref().map(|(_, due)| *due),
            self.pending_input.as_ref().map(|(_, due)| *due),
            self.pending_volume.as_ref().map(|(_, due)| *due),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn take_due_device(
        &mut self,
        direction: Direction,
        now: Instant,
    ) -> Option<PendingDevicePreview> {
        let slot = match direction {
            Direction::Output => &mut self.pending_output,
            Direction::Input => &mut self.pending_input,
        };
        if slot.as_ref().is_some_and(|(_, due)| now >= *due) {
            slot.take().map(|(pending, _)| pending)
        } else {
            None
        }
    }

    fn take_due_volume(&mut self, now: Instant) -> Option<PendingVolumePreview> {
        if self
            .pending_volume
            .as_ref()
            .is_some_and(|(_, due)| now >= *due)
        {
            self.pending_volume.take().map(|(pending, _)| pending)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct LyricsPayload {
    pub state: LyricsState,
    pub document: Option<Arc<af_lyrics::Document>>,
}

impl Default for LyricsPayload {
    fn default() -> Self {
        Self {
            state: LyricsState::Idle,
            document: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SpectrumLease {
    enabled: bool,
    target: SpectrumTarget,
    ignore_endpoint_mute: bool,
    bands: usize,
    fps: u8,
}

impl Default for SpectrumLease {
    fn default() -> Self {
        Self {
            enabled: false,
            target: SpectrumTarget::FollowMedia,
            ignore_endpoint_mute: false,
            bands: 14,
            fps: 24,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct MetricsLease {
    enabled: bool,
    gpu: bool,
}

enum Interaction {
    ActivateSource(Arc<Song>),
    RefreshAudioCache,
    AdjustAppVolume(i16),
    PreviewAudioDevice {
        direction: Direction,
        step: i32,
    },
    DirectSetAudioDevice {
        instance_id: String,
        endpoint_id: String,
        direction: Direction,
        communications: bool,
    },
    DirectSetAppVolume {
        instance_id: String,
        application_id: String,
        change: VolumeChange,
    },
    RouteAppDevice {
        instance_id: String,
        application_id: String,
        direction: Direction,
        choice: af_audio::device::Choice,
    },
    #[allow(dead_code)]
    SeekMedia {
        target: MediaTarget,
        position_ms: i64,
    },
    CycleMediaSource {
        step: i32,
    },
    SaveDesktopCardPlacement(DesktopCardPlacement),
    DisableDesktopCard,
    DisableTimerCard,
    TimerControl {
        action: af_contract::timer::Action,
    },
    SaveTaskbarLayout {
        display_id: String,
        layout: af_components::Layout,
    },
    ResetTaskbarLayout {
        display_id: String,
    },
    SaveMediaBarPlacement {
        placement: Option<af_contract::settings::TaskbarPlacementMode>,
        auto_width: Option<bool>,
    },
    SaveMediaBarQuick(super::preferences::MediaBarQuickPatch),
    SaveMetricsQuick(super::preferences::MetricsQuickPatch),
    SaveMetricsSettings(af_contract::settings::MetricsSettings),
    PublishLayoutEdit(bool),
}

pub(super) struct Client {
    song: watch::Receiver<Option<Arc<Song>>>,
    connected: watch::Receiver<bool>,
    cover: watch::Receiver<Option<Cover>>,
    lyrics: watch::Receiver<LyricsPayload>,
    lyrics_enabled: watch::Sender<bool>,
    queue_supported: watch::Receiver<bool>,
    spectrum: watch::Receiver<Option<Arc<[f32]>>>,
    spectrum_lease: watch::Sender<SpectrumLease>,
    metrics: watch::Receiver<Option<Arc<af_contract::metrics::Snapshot>>>,
    metrics_lease: watch::Sender<MetricsLease>,
    timer_snapshot: watch::Receiver<af_contract::timer::Snapshot>,
    timer_completed: std::sync::mpsc::Receiver<(Option<af_contract::timer::PomodoroPhase>, u32)>,
    timer_enabled: watch::Sender<bool>,
    audio_preview: watch::Receiver<Arc<AudioPreviewSnapshot>>,
    feedback: watch::Receiver<Option<(u64, FeedbackMessage)>>,
    preferences: watch::Receiver<Arc<Preferences>>,
    layout_edit_signal: watch::Receiver<(u64, bool)>,
    last_layout_edit_seq: u64,
    epoch: watch::Sender<u64>,
    commands: mpsc::Sender<Activation>,
    interactions: mpsc::Sender<Interaction>,
    menu_jobs: mpsc::Sender<menu::Job>,
    menu_results: std::sync::mpsc::Receiver<menu::Result>,
    fonts: oneshot::Receiver<glyphon::FontSystem>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Client {
    pub fn start() -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (publish, song) = watch::channel(None);
        let (publish_connected, connected) = watch::channel(false);
        let (publish_cover, cover) = watch::channel(None);
        let (publish_lyrics, lyrics) = watch::channel(LyricsPayload::default());
        let (lyrics_enabled, lyrics_enabled_rx) = watch::channel(false);
        let (publish_queue_supported, queue_supported) = watch::channel(false);
        let (publish_spectrum, spectrum) = watch::channel(None);
        let (spectrum_lease, spectrum_lease_rx) = watch::channel(SpectrumLease::default());
        let (publish_metrics, metrics) = watch::channel(None);
        let (metrics_lease, metrics_lease_rx) = watch::channel(MetricsLease::default());
        // SAFETY: 读取创建 `Client` 时的主消息循环线程 ID，供后台事件到达后通过 `PostThreadMessageW(WM_NULL)` 唤醒。
        let main_tid = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
        let (publish_timer, timer_snapshot) =
            watch::channel(af_contract::timer::Snapshot::default());
        let (publish_timer_completed, timer_completed) = std::sync::mpsc::sync_channel(16);
        let (timer_enabled, timer_enabled_rx) = watch::channel(false);
        let (publish_audio_preview, audio_preview) =
            watch::channel(Arc::new(AudioPreviewSnapshot::default()));
        let (publish_feedback, feedback) = watch::channel(None);
        let (publish_preferences, preferences) = watch::channel(Arc::new(Preferences::default()));
        let (publish_layout_edit, layout_edit_signal) = watch::channel((0_u64, false));
        let (epoch, epochs) = watch::channel(0);
        let (commands, queue) = mpsc::channel(8);
        let (interactions, interaction_rx) = mpsc::channel(INTERACTION_QUEUE);
        let (menu_jobs, menu_requests) = mpsc::channel(4);
        let (menu_output, menu_results) = std::sync::mpsc::sync_channel(8);
        let (publish_fonts, fonts) = oneshot::channel();
        let (stop, stopping) = oneshot::channel();
        let artwork_song = song.clone();
        let lyrics_song = song.clone();
        let queue_song = song.clone();
        let spectrum_song = song.clone();
        let command_song = song.clone();
        let interaction_song = song.clone();
        let worker = thread::Builder::new()
            .name("af-taskbar-media".into())
            .spawn(move || {
                runtime.block_on(async move {
                    tokio::select! {
                        _ = stopping => {},
                        _ = async {
                            tokio::join!(
                                subscribe(publish, publish_connected),
                                artwork(artwork_song, epochs, publish_cover),
                                lyrics_worker(lyrics_song, lyrics_enabled_rx, publish_lyrics),
                                queue_worker(queue_song, publish_queue_supported),
                                spectrum_worker(
                                    spectrum_lease_rx,
                                    spectrum_song,
                                    publish_spectrum,
                                ),
                                metrics_worker(metrics_lease_rx, publish_metrics),
                                timer_worker(
                                    timer_enabled_rx,
                                    publish_timer,
                                    publish_timer_completed,
                                    main_tid,
                                ),
                                dispatch(queue, command_song),
                                interaction_worker(
                                    interaction_rx,
                                    interaction_song,
                                    publish_audio_preview,
                                    publish_feedback,
                                ),
                                load_fonts(publish_fonts),
                                menu::work(menu_requests, menu_output),
                                preferences::poll(publish_preferences),
                                layout_edit_worker(publish_layout_edit),
                            );
                        } => {},
                    }
                });
                runtime.shutdown_timeout(Duration::from_millis(200));
            })?;
        Ok(Self {
            song,
            connected,
            cover,
            lyrics,
            lyrics_enabled,
            queue_supported,
            spectrum,
            spectrum_lease,
            metrics,
            metrics_lease,
            timer_snapshot,
            timer_completed,
            timer_enabled,
            audio_preview,
            feedback,
            preferences,
            layout_edit_signal,
            last_layout_edit_seq: 0,
            epoch,
            commands,
            interactions,
            menu_jobs,
            menu_results,
            fonts,
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    pub fn menu_job(&self, job: menu::Job) -> bool {
        match job {
            menu::Job::Execute(menu::Choice::Run(Command::AudioSetDefault {
                instance_id,
                endpoint_id,
                direction,
                communications,
            })) => self.enqueue_interaction_checked(Interaction::DirectSetAudioDevice {
                instance_id,
                endpoint_id,
                direction,
                communications,
            }),
            menu::Job::Execute(menu::Choice::Run(Command::AudioApplicationControl {
                instance_id,
                application_id,
                change,
            })) => self.enqueue_interaction_checked(Interaction::DirectSetAppVolume {
                instance_id,
                application_id,
                change,
            }),
            other => self.menu_jobs.try_send(other).is_ok(),
        }
    }

    pub fn menu_result(&self) -> Option<menu::Result> {
        self.menu_results.try_recv().ok()
    }

    pub fn take_fonts(&mut self) -> Result<Option<glyphon::FontSystem>, String> {
        match self.fonts.try_recv() {
            Ok(fonts) => Ok(Some(fonts)),
            Err(oneshot::error::TryRecvError::Empty) => Ok(None),
            Err(oneshot::error::TryRecvError::Closed) => {
                Err("Media bar font initialization failed".into())
            }
        }
    }

    pub fn song(&self) -> Option<Arc<Song>> {
        self.song.borrow().clone()
    }

    pub fn is_connected(&self) -> bool {
        *self.connected.borrow()
    }

    pub fn take_preferences(&mut self) -> Option<Arc<Preferences>> {
        self.preferences
            .has_changed()
            .unwrap_or_default()
            .then(|| self.preferences.borrow_and_update().clone())
    }

    pub fn cover(&self, epoch: u64, song: &Song) -> Option<DecodedCover> {
        self.cover
            .borrow()
            .as_ref()
            .filter(|cover| cover.matches(epoch, song))
            .map(|cover| cover.decoded.clone())
    }

    pub fn set_epoch(&self, epoch: u64) {
        self.epoch.send_if_modified(|current| {
            let changed = *current != epoch;
            *current = epoch;
            changed
        });
    }

    pub fn set_lyrics_enabled(&self, enabled: bool) {
        self.lyrics_enabled.send_if_modified(|current| {
            let changed = *current != enabled;
            *current = enabled;
            changed
        });
    }

    pub fn take_lyrics(&mut self) -> Option<LyricsPayload> {
        self.lyrics
            .has_changed()
            .unwrap_or_default()
            .then(|| self.lyrics.borrow_and_update().clone())
    }

    pub fn activate(&self, activation: Activation) {
        if activation.valid(self.song.borrow().as_ref()) {
            let _ = self.commands.try_send(activation);
        }
    }

    pub fn set_spectrum_lease(
        &self,
        enabled: bool,
        target: SpectrumTarget,
        ignore_endpoint_mute: bool,
        bands: usize,
        fps: u8,
    ) {
        let next = SpectrumLease {
            enabled,
            target,
            ignore_endpoint_mute,
            bands: bands.clamp(MIN_SPECTRUM_BANDS, MAX_SPECTRUM_BANDS),
            fps: fps.clamp(MIN_SPECTRUM_FPS, MAX_SPECTRUM_FPS),
        };
        self.spectrum_lease.send_if_modified(|current| {
            let changed = *current != next;
            *current = next;
            changed
        });
    }

    pub fn spectrum(&self) -> Option<Arc<[f32]>> {
        self.spectrum.borrow().clone()
    }

    pub fn set_metrics_lease(&self, enabled: bool, gpu: bool) {
        let next = MetricsLease { enabled, gpu };
        self.metrics_lease.send_if_modified(|current| {
            let changed = *current != next;
            *current = next;
            changed
        });
    }

    pub fn metrics(&self) -> Option<Arc<af_contract::metrics::Snapshot>> {
        self.metrics.borrow().clone()
    }

    pub fn queue_supported(&self) -> bool {
        *self.queue_supported.borrow()
    }

    pub fn audio_preview(&self) -> Arc<AudioPreviewSnapshot> {
        self.audio_preview.borrow().clone()
    }

    pub fn refresh_audio_cache(&self) {
        self.enqueue_interaction(Interaction::RefreshAudioCache);
    }

    pub fn activate_source(&self, song: &Arc<Song>) {
        self.enqueue_interaction(Interaction::ActivateSource(Arc::clone(song)));
    }

    pub fn adjust_app_volume(&self, delta_percent: i16) {
        if delta_percent != 0 {
            self.enqueue_interaction(Interaction::AdjustAppVolume(delta_percent));
        }
    }

    pub fn preview_audio_device(&self, direction: Direction, step: i32) {
        if step != 0 {
            self.enqueue_interaction(Interaction::PreviewAudioDevice { direction, step });
        }
    }

    pub fn route_app_device(
        &self,
        instance_id: String,
        application_id: String,
        direction: Direction,
        choice: af_audio::device::Choice,
    ) {
        self.enqueue_interaction(Interaction::RouteAppDevice {
            instance_id,
            application_id,
            direction,
            choice,
        });
    }

    #[allow(dead_code)]
    pub fn seek_media(&self, song: &Arc<Song>, position_ms: i64) {
        self.enqueue_interaction(Interaction::SeekMedia {
            target: song.target(),
            position_ms: position_ms.max(0),
        });
    }

    pub fn cycle_media_source(&self, step: i32) {
        if step != 0 {
            self.enqueue_interaction(Interaction::CycleMediaSource { step });
        }
    }

    pub fn save_desktop_card_placement(&self, placement: DesktopCardPlacement) {
        self.enqueue_interaction(Interaction::SaveDesktopCardPlacement(placement));
    }

    pub fn disable_desktop_card(&self) {
        self.enqueue_interaction(Interaction::DisableDesktopCard);
    }

    pub fn disable_timer_card(&self) {
        self.enqueue_interaction(Interaction::DisableTimerCard);
    }

    pub fn set_timer_lease(&self, enabled: bool) {
        self.timer_enabled.send_if_modified(|current| {
            let changed = *current != enabled;
            *current = enabled;
            changed
        });
    }

    pub fn timer_snapshot(&self) -> af_contract::timer::Snapshot {
        self.timer_snapshot.borrow().clone()
    }

    pub fn take_timer_completed(
        &mut self,
    ) -> Option<(Option<af_contract::timer::PomodoroPhase>, u32)> {
        self.timer_completed.try_recv().ok()
    }

    pub fn send_timer_action(&self, action: af_contract::timer::Action) {
        self.enqueue_interaction(Interaction::TimerControl { action });
    }

    pub fn save_taskbar_layout(&self, display_id: String, layout: af_components::Layout) {
        self.enqueue_interaction(Interaction::SaveTaskbarLayout { display_id, layout });
    }

    pub fn reset_taskbar_layout(&self, display_id: String) {
        self.enqueue_interaction(Interaction::ResetTaskbarLayout { display_id });
    }

    /// 异步局部持久化任务栏对齐模式与动态宽度开关。
    pub fn save_media_bar_placement(
        &self,
        placement: Option<af_contract::settings::TaskbarPlacementMode>,
        auto_width: Option<bool>,
    ) {
        if placement.is_some() || auto_width.is_some() {
            self.enqueue_interaction(Interaction::SaveMediaBarPlacement {
                placement,
                auto_width,
            });
        }
    }

    /// 异步局部持久化任务栏编辑微工具条高频外观与交互开关。
    pub(super) fn save_media_bar_quick_patch(&self, patch: super::preferences::MediaBarQuickPatch) {
        if !patch.is_empty() {
            self.enqueue_interaction(Interaction::SaveMediaBarQuick(patch));
        }
    }

    /// 异步局部持久化性能监控插件快捷设置补丁。
    pub(super) fn save_metrics_quick_patch(&self, patch: super::preferences::MetricsQuickPatch) {
        if !patch.is_empty() {
            self.enqueue_interaction(Interaction::SaveMetricsQuick(patch));
        }
    }

    /// 异步保存或重置性能监控设置。
    pub(super) fn save_metrics_settings(&self, settings: af_contract::settings::MetricsSettings) {
        self.enqueue_interaction(Interaction::SaveMetricsSettings(settings));
    }

    pub fn publish_layout_edit(&self, active: bool) {
        self.enqueue_interaction(Interaction::PublishLayoutEdit(active));
    }

    pub fn take_layout_edit_signal(&mut self) -> Option<bool> {
        let (seq, active) = *self.layout_edit_signal.borrow();
        if seq > self.last_layout_edit_seq {
            self.last_layout_edit_seq = seq;
            Some(active)
        } else {
            None
        }
    }

    pub fn take_feedback(&mut self) -> Option<FeedbackMessage> {
        self.feedback
            .has_changed()
            .unwrap_or_default()
            .then(|| {
                self.feedback
                    .borrow_and_update()
                    .as_ref()
                    .map(|(_, message)| message.clone())
            })
            .flatten()
    }

    fn enqueue_interaction(&self, interaction: Interaction) {
        let _ = self.enqueue_interaction_checked(interaction);
    }

    fn enqueue_interaction_checked(&self, interaction: Interaction) -> bool {
        if self.interactions.try_send(interaction).is_err() {
            af_diagnostics::warning("AF-HOST-009", "interaction_queue_full");
            false
        } else {
            true
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn subscribe(output: watch::Sender<Option<Arc<Song>>>, connected: watch::Sender<bool>) {
    let mut cursor = None;
    let mut connection = 0_u64;
    let mut delay = Duration::from_millis(250);
    loop {
        if let Ok(Ok(mut events)) = watch_media_async(cursor.take(), 1).await
            && let Some(event) = events.pop()
            && let Some(snapshot) = event.snapshot
        {
            connected.send_if_modified(|c| {
                let changed = !*c;
                *c = true;
                changed
            });
            let song = snapshot
                .selected()
                .map(|session| Arc::new(Song::new(&event.cursor.instance_id, connection, session)));
            cursor = Some(event.cursor);
            delay = Duration::from_millis(250);
            output.send_if_modified(|current| {
                if *current == song {
                    return false;
                }
                *current = song;
                true
            });
            continue;
        }
        connected.send_if_modified(|c| {
            let changed = *c;
            *c = false;
            changed
        });
        output.send_if_modified(|current| current.take().is_some());
        connection = connection.wrapping_add(1);
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(4));
    }
}

async fn dispatch(
    mut queue: mpsc::Receiver<Activation>,
    latest: watch::Receiver<Option<Arc<Song>>>,
) {
    while let Some(activation) = queue.recv().await {
        if activation.valid(latest.borrow().as_ref()) {
            let _ = query_async(Command::MediaControl {
                target: activation.song.target(),
                operation: activation.action,
                position_ms: None,
            })
            .await;
        }
    }
}

/// 无状态归一化与重采样频谱电平（移除多余双重 EMA 阻尼，把瞬态与起落控制权单一交给 `af_widgets::SpectrumState`）。
fn normalize_and_resample_spectrum(out: &mut Vec<f32>, raw: &[f32], bands: usize, muted: bool) {
    out.resize(bands, 0.0);
    for (idx, cur) in out.iter_mut().enumerate() {
        *cur = if muted || raw.is_empty() {
            0.0
        } else if raw.len() == bands {
            normalize_level(raw[idx])
        } else {
            let start = idx * raw.len() / bands;
            let end = ((idx + 1) * raw.len() / bands)
                .max(start + 1)
                .min(raw.len());
            let slice = &raw[start..end];
            let sum: f32 = slice.iter().copied().map(normalize_level).sum();
            (sum / slice.len() as f32).clamp(0.0, 1.0)
        };
    }
}

fn normalize_level(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StreamWorkerAction {
    ResetAndWait,
    ReconnectImmediate,
    BackoffAndRetry(Duration),
}

const fn should_reset_stream_state(lease_enabled: bool, dependency_ready: bool) -> bool {
    !(lease_enabled && dependency_ready)
}

const fn next_backoff_ms(base_ms: u64, max_ms: u64, attempt: u32) -> u64 {
    let min_ms = if base_ms <= max_ms { base_ms } else { max_ms };
    let shift = if attempt >= 30 { 30 } else { attempt };
    let scaled = min_ms.saturating_mul(1_u64 << shift);
    if scaled > max_ms { max_ms } else { scaled }
}

fn resolve_worker_fallback<T: Eq>(
    active_lease: &T,
    latest_lease: &T,
    latest_enabled: bool,
    dependency_ready: bool,
    base_ms: u64,
    max_ms: u64,
    attempt: u32,
) -> StreamWorkerAction {
    if should_reset_stream_state(latest_enabled, dependency_ready) {
        StreamWorkerAction::ResetAndWait
    } else if active_lease != latest_lease {
        StreamWorkerAction::ReconnectImmediate
    } else {
        StreamWorkerAction::BackoffAndRetry(Duration::from_millis(next_backoff_ms(
            base_ms, max_ms, attempt,
        )))
    }
}

const fn should_unmute_after_volume_commit(still_muted: bool, target_percent: i32) -> bool {
    still_muted && target_percent > 0
}

fn spectrum_requires_media(target: &SpectrumTarget) -> bool {
    matches!(
        target,
        SpectrumTarget::FollowMedia | SpectrumTarget::MediaApplication
    )
}

fn effective_spectrum_muted(
    snapshot_muted: Option<bool>,
    scope: af_contract::spectrum::Scope,
    ignore_endpoint_mute: bool,
) -> bool {
    snapshot_muted.unwrap_or(false)
        && !ignore_endpoint_mute
        && scope == af_contract::spectrum::Scope::Endpoint
}

async fn spectrum_worker(
    mut lease_rx: watch::Receiver<SpectrumLease>,
    mut songs_rx: watch::Receiver<Option<Arc<Song>>>,
    output: watch::Sender<Option<Arc<[f32]>>>,
) {
    let mut smoothed = Vec::new();
    let mut retry_attempt = 0_u32;
    loop {
        let lease = lease_rx.borrow_and_update().clone();
        let is_playing = songs_rx
            .borrow_and_update()
            .as_ref()
            .is_some_and(|song| song.playing);
        let dependency_ready = !spectrum_requires_media(&lease.target) || is_playing;
        if should_reset_stream_state(lease.enabled, dependency_ready) {
            retry_attempt = 0;
            smoothed.clear();
            output.send_if_modified(|current| current.take().is_some());
            tokio::select! {
                res = lease_rx.changed() => if res.is_err() { break; },
                res = songs_rx.changed() => if res.is_err() { break; },
            }
            continue;
        }
        let topics = std::collections::BTreeSet::from([BusTopic::Spectrum]);
        let options = Some(SubscriptionOptions {
            spectrum_target: Some(lease.target.clone()),
            spectrum_bands: Some(lease.bands),
            spectrum_fps: Some(lease.fps),
            metrics_gpu: None,
        });
        let Ok(mut stream) = connect_bus_async(topics, options, None).await else {
            let delay = Duration::from_millis(next_backoff_ms(
                SPECTRUM_RETRY_BASE_MS,
                SPECTRUM_RETRY_MAX_MS,
                retry_attempt,
            ));
            retry_attempt = retry_attempt.saturating_add(1);
            tokio::select! {
                _ = tokio::time::sleep(delay) => {},
                res = lease_rx.changed() => {
                    if res.is_err() { break; }
                    retry_attempt = 0;
                }
                res = songs_rx.changed() => {
                    if res.is_err() { break; }
                    retry_attempt = 0;
                }
            }
            continue;
        };
        let mut reconnect = false;
        while !reconnect {
            tokio::select! {
                biased;
                res = lease_rx.changed() => {
                    if res.is_err() { return; }
                    if *lease_rx.borrow() != lease { reconnect = true; }
                }
                res = songs_rx.changed() => {
                    if res.is_err() { return; }
                    let playing = songs_rx.borrow().as_ref().is_some_and(|song| song.playing);
                    if spectrum_requires_media(&lease.target) && !playing {
                        reconnect = true;
                    }
                }
                frame = stream.next() => match frame {
                    Ok(Ok(event)) => {
                        retry_attempt = 0;
                        if let BusPayload::Spectrum { snapshot } = event.payload {
                            normalize_and_resample_spectrum(
                                &mut smoothed,
                                &snapshot.levels,
                                lease.bands,
                                effective_spectrum_muted(
                                    snapshot.muted,
                                    snapshot.scope,
                                    lease.ignore_endpoint_mute,
                                ),
                            );
                            output.send_replace(Some(Arc::from(smoothed.as_slice())));
                        }
                    }
                    _ => reconnect = true,
                }
            }
        }
        drop(stream);
        let latest_lease = lease_rx.borrow().clone();
        let latest_playing = songs_rx.borrow().as_ref().is_some_and(|song| song.playing);
        let latest_ready = !spectrum_requires_media(&latest_lease.target) || latest_playing;
        match resolve_worker_fallback(
            &lease,
            &latest_lease,
            latest_lease.enabled,
            latest_ready,
            SPECTRUM_RETRY_BASE_MS,
            SPECTRUM_RETRY_MAX_MS,
            retry_attempt,
        ) {
            StreamWorkerAction::ResetAndWait | StreamWorkerAction::ReconnectImmediate => {
                retry_attempt = 0;
            }
            StreamWorkerAction::BackoffAndRetry(delay) => {
                retry_attempt = retry_attempt.saturating_add(1);
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {},
                    res = lease_rx.changed() => {
                        if res.is_err() { break; }
                        retry_attempt = 0;
                    }
                    res = songs_rx.changed() => {
                        if res.is_err() { break; }
                        retry_attempt = 0;
                    }
                }
            }
        }
    }
}

async fn metrics_worker(
    mut lease_rx: watch::Receiver<MetricsLease>,
    output: watch::Sender<Option<Arc<af_contract::metrics::Snapshot>>>,
) {
    let mut retry_attempt = 0_u32;
    loop {
        let lease = *lease_rx.borrow_and_update();
        if should_reset_stream_state(lease.enabled, true) {
            retry_attempt = 0;
            output.send_if_modified(|current| current.take().is_some());
            if lease_rx.changed().await.is_err() {
                break;
            }
            continue;
        }
        let topics = std::collections::BTreeSet::from([BusTopic::Metrics]);
        let options = Some(SubscriptionOptions {
            metrics_gpu: Some(lease.gpu),
            ..SubscriptionOptions::default()
        });
        let Ok(mut stream) = connect_bus_async(topics, options, None).await else {
            let delay = Duration::from_millis(next_backoff_ms(
                METRICS_RETRY_BASE_MS,
                METRICS_RETRY_MAX_MS,
                retry_attempt,
            ));
            retry_attempt = retry_attempt.saturating_add(1);
            tokio::select! {
                _ = tokio::time::sleep(delay) => {},
                res = lease_rx.changed() => {
                    if res.is_err() { break; }
                    retry_attempt = 0;
                }
            }
            continue;
        };
        let mut reconnect = false;
        while !reconnect {
            tokio::select! {
                biased;
                res = lease_rx.changed() => {
                    if res.is_err() { return; }
                    if *lease_rx.borrow() != lease { reconnect = true; }
                }
                frame = stream.next() => match frame {
                    Ok(Ok(event)) => {
                        retry_attempt = 0;
                        if let BusPayload::Metrics { snapshot } = event.payload {
                            output.send_replace(Some(Arc::new(snapshot)));
                        }
                    }
                    _ => reconnect = true,
                }
            }
        }
        drop(stream);
        let latest_lease = *lease_rx.borrow();
        match resolve_worker_fallback(
            &lease,
            &latest_lease,
            latest_lease.enabled,
            true,
            METRICS_RETRY_BASE_MS,
            METRICS_RETRY_MAX_MS,
            retry_attempt,
        ) {
            StreamWorkerAction::ResetAndWait | StreamWorkerAction::ReconnectImmediate => {
                retry_attempt = 0;
            }
            StreamWorkerAction::BackoffAndRetry(delay) => {
                retry_attempt = retry_attempt.saturating_add(1);
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {},
                    res = lease_rx.changed() => {
                        if res.is_err() { break; }
                        retry_attempt = 0;
                    }
                }
            }
        }
    }
}

fn drain_queued_volumes(
    rx: &mut mpsc::Receiver<Interaction>,
    deferred: &mut VecDeque<Interaction>,
    controller: &mut AudioWheelController,
    source_id: Option<&str>,
) -> Option<String> {
    let mut latest_preview = None;
    let now = Instant::now();
    while let Ok(queued) = rx.try_recv() {
        match queued {
            Interaction::AdjustAppVolume(delta) => {
                if let Some(text) = controller.preview_volume(i32::from(delta), source_id, now) {
                    latest_preview = Some(text);
                } else {
                    deferred.push_back(Interaction::AdjustAppVolume(delta));
                }
            }
            other => deferred.push_back(other),
        }
    }
    latest_preview
}

async fn interaction_worker(
    mut rx: mpsc::Receiver<Interaction>,
    latest_song: watch::Receiver<Option<Arc<Song>>>,
    audio_preview: watch::Sender<Arc<AudioPreviewSnapshot>>,
    feedback: watch::Sender<Option<(u64, FeedbackMessage)>>,
) {
    let mut seq = 0_u64;
    let mut publish = |kind: FeedbackKind, text: String| {
        seq = seq.wrapping_add(1).max(1);
        feedback.send_replace(Some((seq, FeedbackMessage::new(kind, text))));
    };
    let mut controller = AudioWheelController::default();
    let mut deferred: VecDeque<Interaction> = VecDeque::new();
    let publish_preview = |controller: &AudioWheelController| {
        audio_preview.send_replace(Arc::new(controller.snapshot()));
    };

    loop {
        let next = if let Some(queued) = deferred.pop_front() {
            Some(queued)
        } else {
            match controller.next_deadline() {
                Some(due) => {
                    let tokio_due = tokio::time::Instant::from_std(due);
                    tokio::select! {
                        msg = rx.recv() => msg,
                        _ = tokio::time::sleep_until(tokio_due) => {
                            let now = Instant::now();
                            if let Some(pending) = controller.take_due_device(Direction::Output, now) {
                                let msg = commit_audio_device(&mut controller, Direction::Output, &pending).await;
                                publish_preview(&controller);
                                if let Some(msg) = msg {
                                    publish(FeedbackKind::Result, msg);
                                }
                            }
                            if let Some(pending) = controller.take_due_device(Direction::Input, now) {
                                let msg = commit_audio_device(&mut controller, Direction::Input, &pending).await;
                                publish_preview(&controller);
                                if let Some(msg) = msg {
                                    publish(FeedbackKind::Result, msg);
                                }
                            }
                            if controller.pending_volume.is_some() {
                                let source_id = latest_song
                                    .borrow()
                                    .as_ref()
                                    .map(|song| song.source_id.clone());
                                if let Some(preview_text) = drain_queued_volumes(
                                    &mut rx,
                                    &mut deferred,
                                    &mut controller,
                                    source_id.as_deref(),
                                ) {
                                    publish_preview(&controller);
                                    publish(FeedbackKind::PreviewVolume, preview_text);
                                }
                                if let Some(pending) = controller.take_due_volume(Instant::now()) {
                                    let msg = commit_app_volume(&mut controller, &pending).await;
                                    let post_source_id = latest_song
                                        .borrow()
                                        .as_ref()
                                        .map(|song| song.source_id.clone());
                                    let post_preview = drain_queued_volumes(
                                        &mut rx,
                                        &mut deferred,
                                        &mut controller,
                                        post_source_id.as_deref(),
                                    );
                                    publish_preview(&controller);
                                    if let Some(preview_text) = post_preview {
                                        publish(FeedbackKind::PreviewVolume, preview_text);
                                    } else if controller.pending_volume.is_none()
                                        && let Some(msg) = msg
                                    {
                                        publish(FeedbackKind::Result, msg);
                                    }
                                }
                            }
                            continue;
                        }
                    }
                }
                None => rx.recv().await,
            }
        };
        let Some(interaction) = next else {
            break;
        };
        match interaction {
            Interaction::ActivateSource(song) => activate_source_remote(&song).await,
            Interaction::RefreshAudioCache => {
                refresh_audio_cache(&mut controller).await;
                publish_preview(&controller);
            }
            Interaction::AdjustAppVolume(delta) => {
                let source_id = latest_song
                    .borrow()
                    .as_ref()
                    .map(|song| song.source_id.clone());
                let refreshed = if controller.needs_sessions_refresh(Instant::now()) {
                    refresh_audio_sessions_cache(&mut controller).await;
                    true
                } else {
                    false
                };
                let now = Instant::now();
                if let Some(text) =
                    controller.preview_volume(i32::from(delta), source_id.as_deref(), now)
                {
                    publish_preview(&controller);
                    publish(FeedbackKind::PreviewVolume, text);
                } else if !refreshed {
                    refresh_audio_sessions_cache(&mut controller).await;
                    let retry_now = Instant::now();
                    if let Some(text) =
                        controller.preview_volume(i32::from(delta), source_id.as_deref(), retry_now)
                    {
                        publish_preview(&controller);
                        publish(FeedbackKind::PreviewVolume, text);
                    } else {
                        publish_preview(&controller);
                        publish(FeedbackKind::Result, "未找到可调节的应用音量".into());
                    }
                } else {
                    publish_preview(&controller);
                    publish(FeedbackKind::Result, "未找到可调节的应用音量".into());
                }
            }
            Interaction::PreviewAudioDevice { direction, step } => {
                if controller.needs_devices_refresh(direction, Instant::now()) {
                    refresh_audio_devices_cache(&mut controller).await;
                }
                let now = Instant::now();
                if let Some(text) = controller.preview_device(direction, step, now) {
                    publish_preview(&controller);
                    publish(FeedbackKind::PreviewDevice, text);
                } else {
                    let dir_label = direction_label(direction);
                    publish_preview(&controller);
                    publish(FeedbackKind::Result, format!("无可用{dir_label}"));
                }
            }
            Interaction::DirectSetAudioDevice {
                instance_id,
                endpoint_id,
                direction,
                communications,
            } => {
                controller.cancel_device(direction);
                let msg = direct_set_audio_device(
                    &mut controller,
                    instance_id,
                    endpoint_id,
                    direction,
                    communications,
                )
                .await;
                publish_preview(&controller);
                if let Some(msg) = msg {
                    publish(FeedbackKind::Result, msg);
                }
            }
            Interaction::DirectSetAppVolume {
                instance_id,
                application_id,
                change,
            } => {
                controller.cancel_volume();
                let _ = query_async(Command::AudioApplicationControl {
                    instance_id,
                    application_id,
                    change,
                })
                .await;
                refresh_audio_sessions_cache(&mut controller).await;
                publish_preview(&controller);
            }
            Interaction::RouteAppDevice {
                instance_id,
                application_id,
                direction,
                choice,
            } => {
                match query_async(Command::AudioApplicationRoute {
                    instance_id,
                    application_id,
                    direction,
                    choice: Some(choice),
                })
                .await
                {
                    Ok(Ok(_)) => {}
                    Ok(Err(failure)) => {
                        af_diagnostics::warning(failure.code().as_str(), "app_route_rejected")
                    }
                    Err(_) => af_diagnostics::warning("AF-IPC-004", "app_route_unavailable"),
                }
            }
            Interaction::SeekMedia {
                target,
                position_ms,
            } => {
                match query_async(Command::MediaControl {
                    target,
                    operation: MediaAction::Seek,
                    position_ms: Some(position_ms),
                })
                .await
                {
                    Ok(Ok(_)) => {}
                    Ok(Err(failure)) => {
                        af_diagnostics::warning(failure.code().as_str(), "media_seek_rejected")
                    }
                    Err(_) => af_diagnostics::warning("AF-IPC-004", "media_seek_unavailable"),
                }
            }
            Interaction::CycleMediaSource { step } => {
                if let Some(msg) = cycle_media_source_remote(step).await {
                    publish(FeedbackKind::Result, msg);
                }
            }
            Interaction::SaveDesktopCardPlacement(placement) => {
                save_desktop_card_remote(placement).await;
            }
            Interaction::DisableDesktopCard => {
                disable_desktop_card_remote().await;
            }
            Interaction::DisableTimerCard => {
                disable_timer_card_remote().await;
            }
            Interaction::TimerControl { action } => {
                send_timer_action_remote(action).await;
            }
            Interaction::SaveTaskbarLayout { display_id, layout } => {
                save_taskbar_layout_remote(display_id, Some(layout)).await;
            }
            Interaction::ResetTaskbarLayout { display_id } => {
                save_taskbar_layout_remote(display_id, None).await;
            }
            Interaction::SaveMediaBarPlacement {
                placement,
                auto_width,
            } => {
                save_media_bar_placement_remote(placement, auto_width).await;
            }
            Interaction::SaveMediaBarQuick(patch) => {
                save_media_bar_quick_remote(patch).await;
            }
            Interaction::SaveMetricsQuick(patch) => {
                save_metrics_quick_remote(patch).await;
            }
            Interaction::SaveMetricsSettings(settings) => {
                save_metrics_settings_remote(settings).await;
            }
            Interaction::PublishLayoutEdit(active) => {
                publish_layout_edit_remote(active).await;
            }
        }
    }
}

const fn direction_label(direction: Direction) -> &'static str {
    match direction {
        Direction::Output => "输出设备",
        Direction::Input => "输入设备",
    }
}

async fn refresh_audio_cache(controller: &mut AudioWheelController) {
    if let Ok(Ok(Reply::AudioDevices {
        instance_id,
        snapshot,
    })) = query_async(Command::AudioDevices).await
        && snapshot.state != ReadState::Stale
    {
        controller.set_devices_if_idle(snapshot.items, Some(instance_id), Instant::now());
    }
    let now = Instant::now();
    if controller.can_accept_sessions_refresh(now)
        && let Ok(Ok(Reply::AudioSessions {
            instance_id,
            snapshot,
        })) = query_async(Command::AudioSessions).await
        && snapshot.state != ReadState::Stale
    {
        controller.set_sessions_if_idle(snapshot.items, Some(instance_id), Instant::now());
    }
}

async fn refresh_audio_devices_cache(controller: &mut AudioWheelController) -> Option<String> {
    match query_async(Command::AudioDevices).await {
        Ok(Ok(Reply::AudioDevices {
            instance_id,
            snapshot,
        })) if snapshot.state != ReadState::Stale => {
            controller.record_instance_id(instance_id.clone());
            controller.set_devices(snapshot.items, Instant::now());
            Some(instance_id)
        }
        Ok(Ok(_)) => None,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "audio_devices_rejected");
            None
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "audio_devices_unavailable");
            None
        }
    }
}

async fn refresh_audio_sessions_cache(controller: &mut AudioWheelController) -> Option<String> {
    match query_async(Command::AudioSessions).await {
        Ok(Ok(Reply::AudioSessions {
            instance_id,
            snapshot,
        })) if snapshot.state != ReadState::Stale => {
            controller.record_instance_id(instance_id.clone());
            controller.set_sessions(snapshot.items, Instant::now());
            Some(instance_id)
        }
        Ok(Ok(_)) => None,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "audio_sessions_rejected");
            None
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "audio_sessions_unavailable");
            None
        }
    }
}

async fn activate_source_remote(song: &Song) {
    match query_async(Command::MediaActivate {
        target: song.target(),
    })
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "media_activate_rejected")
        }
        Err(_) => af_diagnostics::warning("AF-IPC-004", "media_activate_unavailable"),
    }
}

async fn commit_audio_device(
    controller: &mut AudioWheelController,
    direction: Direction,
    pending: &PendingDevicePreview,
) -> Option<String> {
    let dir_label = direction_label(direction);
    let Some(instance_id) = refresh_audio_devices_cache(controller).await else {
        return Some(format!("切换{dir_label}失败"));
    };
    let devices = match direction {
        Direction::Output => &controller.output_devices,
        Direction::Input => &controller.input_devices,
    };
    let Some(target) = devices.iter().find(|d| d.id == pending.endpoint_id) else {
        return Some(format!("{dir_label}已断开"));
    };
    let target_name = target.name.clone().unwrap_or_else(|| target.id.clone());
    match query_async(Command::AudioSetDefault {
        instance_id,
        endpoint_id: pending.endpoint_id.clone(),
        direction,
        communications: false,
    })
    .await
    {
        Ok(Ok(Reply::AudioDefaultChanged { result }))
            if matches!(
                result.status,
                af_audio::device::Status::Applied
                    | af_audio::device::Status::Partial
                    | af_audio::device::Status::Unchanged
            ) =>
        {
            let name = result
                .readback
                .as_ref()
                .and_then(|device| device.name.clone())
                .unwrap_or(target_name);
            let _ = refresh_audio_devices_cache(controller).await;
            Some(format!("默认{dir_label}已切换：{name}"))
        }
        Ok(Ok(_)) => {
            af_diagnostics::warning("AF-IPC-005", "audio_set_default_failed");
            Some(format!("切换{dir_label}失败"))
        }
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "audio_set_default_rejected");
            Some(format!("切换{dir_label}失败"))
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "audio_set_default_unavailable");
            Some(format!("切换{dir_label}失败"))
        }
    }
}

async fn direct_set_audio_device(
    controller: &mut AudioWheelController,
    instance_id: String,
    endpoint_id: String,
    direction: Direction,
    communications: bool,
) -> Option<String> {
    let dir_label = direction_label(direction);
    match query_async(Command::AudioSetDefault {
        instance_id,
        endpoint_id: endpoint_id.clone(),
        direction,
        communications,
    })
    .await
    {
        Ok(Ok(Reply::AudioDefaultChanged { result }))
            if matches!(
                result.status,
                af_audio::device::Status::Applied
                    | af_audio::device::Status::Partial
                    | af_audio::device::Status::Unchanged
            ) =>
        {
            let name = result
                .readback
                .as_ref()
                .and_then(|device| device.name.clone())
                .unwrap_or(endpoint_id);
            let _ = refresh_audio_devices_cache(controller).await;
            Some(format!("默认{dir_label}已切换：{name}"))
        }
        Ok(Ok(_)) => {
            af_diagnostics::warning("AF-IPC-005", "audio_set_default_failed");
            Some(format!("切换{dir_label}失败"))
        }
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "audio_set_default_rejected");
            Some(format!("切换{dir_label}失败"))
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "audio_set_default_unavailable");
            Some(format!("切换{dir_label}失败"))
        }
    }
}

async fn commit_app_volume(
    controller: &mut AudioWheelController,
    pending: &PendingVolumePreview,
) -> Option<String> {
    let used_cached_instance = controller.last_instance_id.is_some();
    let mut instance_id = match controller.last_instance_id.clone() {
        Some(id) => id,
        None => {
            let Some(id) = refresh_audio_sessions_cache(controller).await else {
                return Some("读取应用音量失败".into());
            };
            id
        }
    };
    let (name, was_muted) = match controller
        .sessions
        .iter()
        .find(|item| item.id == pending.application_id)
    {
        Some(app) => (application_label(&app.application), app.muted),
        None => (pending.label.clone(), false),
    };
    let target_percent = i32::from(pending.percent.min(100));

    let mut response = query_async(Command::AudioApplicationControl {
        instance_id: instance_id.clone(),
        application_id: pending.application_id.clone(),
        change: VolumeChange::Volume {
            percent: target_percent,
        },
    })
    .await;

    if used_cached_instance
        && matches!(&response, Ok(Err(failure)) if failure.code() == ErrorCode::Rejected)
        && let Some(fresh_id) = refresh_audio_sessions_cache(controller).await
        && fresh_id != instance_id
    {
        instance_id = fresh_id;
        response = query_async(Command::AudioApplicationControl {
            instance_id: instance_id.clone(),
            application_id: pending.application_id.clone(),
            change: VolumeChange::Volume {
                percent: target_percent,
            },
        })
        .await;
    }

    match response {
        Ok(Ok(Reply::AudioApplicationControlled { result }))
            if matches!(
                result.status,
                af_audio::device::Status::Applied
                    | af_audio::device::Status::Partial
                    | af_audio::device::Status::Unchanged
            ) =>
        {
            let mut still_muted = result
                .readback
                .as_ref()
                .map_or(was_muted, |readback| readback.muted);
            if should_unmute_after_volume_commit(still_muted, target_percent)
                && let Ok(Ok(Reply::AudioApplicationControlled { result: unmute_res })) =
                    query_async(Command::AudioApplicationControl {
                        instance_id,
                        application_id: pending.application_id.clone(),
                        change: VolumeChange::Mute { muted: false },
                    })
                    .await
                && matches!(
                    unmute_res.status,
                    af_audio::device::Status::Applied
                        | af_audio::device::Status::Partial
                        | af_audio::device::Status::Unchanged
                )
            {
                still_muted = unmute_res
                    .readback
                    .as_ref()
                    .is_some_and(|readback| readback.muted);
            }
            let actual = result
                .readback
                .as_ref()
                .map_or(target_percent as u8, |readback| readback.volume_percent);
            controller.apply_volume_readback(
                &pending.application_id,
                actual,
                still_muted,
                Instant::now(),
            );
            Some(format!("{name}: {actual}%"))
        }
        Ok(Ok(_)) => {
            af_diagnostics::warning("AF-IPC-005", "app_volume_failed");
            Some(format!("调节 {name} 音量失败"))
        }
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "app_volume_rejected");
            Some(format!("调节 {name} 音量失败"))
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "app_volume_unavailable");
            Some(format!("调节 {name} 音量失败"))
        }
    }
}

fn select_active_audio_session<'a>(
    items: &'a [ApplicationVolume],
    source_id: Option<&str>,
) -> Option<&'a ApplicationVolume> {
    if let Some(src) = source_id.map(str::trim).filter(|s| !s.is_empty()) {
        let needle = src.to_ascii_lowercase();
        let needle_stem = needle.strip_suffix(".exe").unwrap_or(&needle);
        if let Some(matched) = items.iter().find(|item| match &item.application {
            Application::Executable { path } => {
                let file_name = std::path::Path::new(path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(str::to_ascii_lowercase);
                let file_stem = std::path::Path::new(path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_ascii_lowercase);
                file_name.as_deref() == Some(needle.as_str())
                    || file_stem.as_deref() == Some(needle_stem)
                    || file_stem
                        .as_deref()
                        .is_some_and(|stem| !stem.is_empty() && needle.contains(stem))
            }
            Application::Package { id } => {
                let lower = id.to_ascii_lowercase();
                let prefix = lower.split('!').next().unwrap_or(&lower);
                lower == needle
                    || prefix == needle
                    || needle.contains(prefix)
                    || prefix.contains(&needle)
            }
            Application::SystemSounds | Application::Process { .. } => false,
        }) {
            return Some(matched);
        }
    }
    items
        .iter()
        .find(|item| {
            !matches!(item.application, Application::SystemSounds) && item.session_count > 0
        })
        .or_else(|| items.first())
}

fn application_label(application: &Application) -> String {
    match application {
        Application::SystemSounds => "系统声音".into(),
        Application::Executable { path } => std::path::Path::new(path)
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("应用")
            .to_owned(),
        Application::Package { id } => id.split('!').next().unwrap_or(id).to_owned(),
        Application::Process { pid, .. } => format!("PID {pid}"),
    }
}

async fn cycle_media_source_remote(step: i32) -> Option<String> {
    let (instance_id, snapshot) = match query_async(Command::MediaList).await {
        Ok(Ok(Reply::MediaList {
            instance_id,
            snapshot,
        })) => (instance_id, snapshot),
        Ok(Ok(_)) => return None,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "media_list_rejected");
            return Some("切换媒体源失败".into());
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "media_list_unavailable");
            return Some("切换媒体源失败".into());
        }
    };
    if snapshot.sessions.is_empty() {
        return Some("无可用媒体源".into());
    }
    let current = snapshot
        .selected()
        .and_then(|selected| {
            snapshot
                .sessions
                .iter()
                .position(|session| session.key == selected.key)
        })
        .unwrap_or(0);
    let next = if snapshot.sessions.len() == 1 {
        0
    } else {
        wrap_index(current, step, snapshot.sessions.len())
    };
    let target = &snapshot.sessions[next];
    let label = target
        .track
        .as_ref()
        .map(|track| track.title.as_str())
        .filter(|title| !title.trim().is_empty())
        .unwrap_or(&target.source_id);
    if snapshot.sessions.len() == 1 {
        return Some(format!("媒体源：{label}"));
    }
    match query_async(Command::MediaSelect {
        target: MediaTarget {
            instance_id,
            key: target.key.clone(),
            generation: target.generation,
        },
    })
    .await
    {
        Ok(Ok(Reply::MediaSelected { .. })) => Some(format!("媒体源：{label}")),
        Ok(Ok(_)) => {
            af_diagnostics::warning("AF-IPC-005", "media_select_failed");
            Some("切换媒体源失败".into())
        }
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "media_select_rejected");
            Some("切换媒体源失败".into())
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "media_select_unavailable");
            Some("切换媒体源失败".into())
        }
    }
}

async fn save_desktop_card_remote(placement: DesktopCardPlacement) {
    let (instance_id, revision, mut cards) = match query_async(Command::SettingsGet).await {
        Ok(Ok(Reply::SettingsSnapshot {
            instance_id,
            snapshot,
        })) => (
            instance_id,
            snapshot.revision,
            snapshot.current.display.desktop_cards,
        ),
        Ok(Ok(_)) => return,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "desktop_card_read_rejected");
            return;
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "desktop_card_read_unavailable");
            return;
        }
    };
    if let Some(existing) = cards.iter_mut().find(|entry| {
        entry.card_id == placement.card_id
            && entry.display_id.eq_ignore_ascii_case(&placement.display_id)
    }) {
        *existing = placement;
    } else {
        cards.push(placement);
    }
    let result = query_async(Command::SettingsApply {
        instance_id,
        revision,
        mutation: Mutation::SetPreferences {
            changes: Box::new(PreferenceChanges {
                desktop_cards: Some(cards),
                ..Default::default()
            }),
        },
    })
    .await;
    log_settings_apply_result(
        result,
        "desktop_card_save_conflict",
        "desktop_card_save_rejected",
        "desktop_card_save_unavailable",
    );
}

async fn disable_desktop_card_remote() {
    let (instance_id, revision) = match query_async(Command::SettingsGet).await {
        Ok(Ok(Reply::SettingsSnapshot {
            instance_id,
            snapshot,
        })) => (instance_id, snapshot.revision),
        Ok(Ok(_)) => return,
        Ok(Err(failure)) => {
            af_diagnostics::warning(
                failure.code().as_str(),
                "desktop_card_disable_read_rejected",
            );
            return;
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "desktop_card_disable_read_unavailable");
            return;
        }
    };
    let result = query_async(Command::SettingsApply {
        instance_id,
        revision,
        mutation: Mutation::SetMode {
            mode: af_contract::settings::Mode::DesktopCard,
            enabled: false,
        },
    })
    .await;
    log_settings_apply_result(
        result,
        "desktop_card_disable_conflict",
        "desktop_card_disable_rejected",
        "desktop_card_disable_unavailable",
    );
}

async fn save_taskbar_layout_remote(display_id: String, layout: Option<af_components::Layout>) {
    let (instance_id, revision) = match query_async(Command::SettingsGet).await {
        Ok(Ok(Reply::SettingsSnapshot {
            instance_id,
            snapshot,
        })) => (instance_id, snapshot.revision),
        Ok(Ok(_)) => return,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "taskbar_layout_read_rejected");
            return;
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "taskbar_layout_read_unavailable");
            return;
        }
    };
    let result = query_async(Command::SettingsApply {
        instance_id,
        revision,
        mutation: Mutation::SetLayout {
            mode: af_components::Mode::Taskbar,
            display_id,
            layout,
        },
    })
    .await;
    log_settings_apply_result(
        result,
        "taskbar_layout_save_conflict",
        "taskbar_layout_save_rejected",
        "taskbar_layout_save_unavailable",
    );
}

async fn save_media_bar_placement_remote(
    placement: Option<af_contract::settings::TaskbarPlacementMode>,
    auto_width: Option<bool>,
) {
    let (instance_id, revision, mut next_mb) = match query_async(Command::SettingsGet).await {
        Ok(Ok(Reply::SettingsSnapshot {
            instance_id,
            snapshot,
        })) => (
            instance_id,
            snapshot.revision,
            snapshot.current.components.media_bar,
        ),
        Ok(Ok(_)) => return,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "media_bar_placement_read_rejected");
            return;
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "media_bar_placement_read_unavailable");
            return;
        }
    };
    if let Some(p) = placement {
        next_mb.taskbar_placement = p;
    }
    if let Some(v) = auto_width {
        next_mb.auto_width = v;
    }
    let result = query_async(Command::SettingsApply {
        instance_id,
        revision,
        mutation: Mutation::SetPreferences {
            changes: Box::new(PreferenceChanges {
                media_bar: Some(next_mb),
                ..Default::default()
            }),
        },
    })
    .await;
    log_settings_apply_result(
        result,
        "media_bar_placement_save_conflict",
        "media_bar_placement_save_rejected",
        "media_bar_placement_save_unavailable",
    );
}

async fn save_media_bar_quick_remote(patch: super::preferences::MediaBarQuickPatch) {
    if patch.is_empty() {
        return;
    }
    let (instance_id, revision, mut next_appearance, mut next_mb) =
        match query_async(Command::SettingsGet).await {
            Ok(Ok(Reply::SettingsSnapshot {
                instance_id,
                snapshot,
            })) => (
                instance_id,
                snapshot.revision,
                snapshot.current.appearance,
                snapshot.current.components.media_bar,
            ),
            Ok(Ok(_)) => return,
            Ok(Err(failure)) => {
                af_diagnostics::warning(failure.code().as_str(), "media_bar_quick_read_rejected");
                return;
            }
            Err(_) => {
                af_diagnostics::warning("AF-IPC-004", "media_bar_quick_read_unavailable");
                return;
            }
        };
    let mut app_dirty = false;
    if let Some(mode) = patch.surface_mode {
        next_appearance.surface_mode = mode;
        next_appearance.taskbar_background = mode == SurfaceMode::Frosted;
        app_dirty = true;
    }
    if let Some(enabled) = patch.blurred_cover_backdrop {
        next_appearance.blurred_cover_backdrop = enabled;
        app_dirty = true;
    }
    if let Some(enabled) = patch.taskbar_border {
        next_appearance.taskbar_border = enabled;
        app_dirty = true;
    }
    let mut mb_dirty = false;
    if let Some(enabled) = patch.bottom_progress_bar {
        next_mb.bottom_progress_bar = enabled;
        mb_dirty = true;
    }
    if let Some(mode) = patch.hover_mode {
        next_mb.hover_controls_mode = mode;
        mb_dirty = true;
    }
    if let Some(mode) = patch.cover_hover {
        next_mb.cover_hover = mode;
        mb_dirty = true;
    }
    if let Some(enabled) = patch.tooltip_enabled {
        next_mb.tooltip_enabled = enabled;
        mb_dirty = true;
    }
    if let Some(mut units) = patch.no_media_main_units {
        af_contract::settings::normalize_no_media_main_units(&mut units);
        next_mb.no_media_main_units = units;
        mb_dirty = true;
    }
    if !app_dirty && !mb_dirty {
        return;
    }
    let result = query_async(Command::SettingsApply {
        instance_id,
        revision,
        mutation: Mutation::SetPreferences {
            changes: Box::new(PreferenceChanges {
                appearance: app_dirty.then_some(next_appearance),
                media_bar: mb_dirty.then_some(next_mb),
                ..Default::default()
            }),
        },
    })
    .await;
    log_settings_apply_result(
        result,
        "media_bar_quick_save_conflict",
        "media_bar_quick_save_rejected",
        "media_bar_quick_save_unavailable",
    );
}

async fn save_metrics_quick_remote(patch: super::preferences::MetricsQuickPatch) {
    if patch.is_empty() {
        return;
    }
    let (instance_id, revision, mut next_metrics) = match query_async(Command::SettingsGet).await {
        Ok(Ok(Reply::SettingsSnapshot {
            instance_id,
            snapshot,
        })) => (instance_id, snapshot.revision, snapshot.current.metrics),
        Ok(Ok(_)) => return,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "metrics_quick_read_rejected");
            return;
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "metrics_quick_read_unavailable");
            return;
        }
    };
    let mut dirty = false;
    if let Some(mode) = patch.mode
        && next_metrics.mode != mode
    {
        next_metrics.mode = mode;
        dirty = true;
    }
    if let Some(style) = patch.style
        && next_metrics.style != style
    {
        next_metrics.style = style;
        dirty = true;
    }
    if let Some(enabled) = patch.enabled_metrics {
        let mut dedup = Vec::with_capacity(enabled.len());
        for kind in enabled {
            if !dedup.contains(&kind) {
                dedup.push(kind);
            }
        }
        if !dedup.is_empty() && next_metrics.enabled_metrics != dedup {
            next_metrics.enabled_metrics = dedup;
            dirty = true;
        }
    }
    if !dirty {
        return;
    }
    let result = query_async(Command::SettingsApply {
        instance_id,
        revision,
        mutation: Mutation::SetPreferences {
            changes: Box::new(PreferenceChanges {
                metrics: Some(next_metrics),
                ..Default::default()
            }),
        },
    })
    .await;
    log_settings_apply_result(
        result,
        "metrics_quick_save_conflict",
        "metrics_quick_save_rejected",
        "metrics_quick_save_unavailable",
    );
}

async fn save_metrics_settings_remote(next_metrics: af_contract::settings::MetricsSettings) {
    let (instance_id, revision) = match query_async(Command::SettingsGet).await {
        Ok(Ok(Reply::SettingsSnapshot {
            instance_id,
            snapshot,
        })) => (instance_id, snapshot.revision),
        Ok(Ok(_)) => return,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "metrics_save_read_rejected");
            return;
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "metrics_save_read_unavailable");
            return;
        }
    };
    let result = query_async(Command::SettingsApply {
        instance_id,
        revision,
        mutation: Mutation::SetPreferences {
            changes: Box::new(PreferenceChanges {
                metrics: Some(next_metrics),
                ..Default::default()
            }),
        },
    })
    .await;
    log_settings_apply_result(
        result,
        "metrics_save_conflict",
        "metrics_save_rejected",
        "metrics_save_unavailable",
    );
}

async fn publish_layout_edit_remote(active: bool) {
    let instance_id = match query_async(Command::LayoutEditGet).await {
        Ok(Ok(Reply::LayoutEdit { instance_id, .. })) => instance_id,
        Ok(Ok(_)) => return,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "layout_edit_get_rejected");
            return;
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "layout_edit_get_unavailable");
            return;
        }
    };
    match query_async(Command::LayoutEditSet {
        instance_id,
        active,
    })
    .await
    {
        Ok(Ok(_)) => {}
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "layout_edit_set_rejected");
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "layout_edit_set_unavailable");
        }
    }
}

async fn disable_timer_card_remote() {
    let (instance_id, revision, mut timer) = match query_async(Command::SettingsGet).await {
        Ok(Ok(Reply::SettingsSnapshot {
            instance_id,
            snapshot,
        })) => (instance_id, snapshot.revision, snapshot.current.timer),
        Ok(Ok(_)) => return,
        Ok(Err(failure)) => {
            af_diagnostics::warning(failure.code().as_str(), "timer_card_disable_read_rejected");
            return;
        }
        Err(_) => {
            af_diagnostics::warning("AF-IPC-004", "timer_card_disable_read_unavailable");
            return;
        }
    };
    timer.show_desktop_card = false;
    let result = query_async(Command::SettingsApply {
        instance_id,
        revision,
        mutation: Mutation::SetPreferences {
            changes: Box::new(PreferenceChanges {
                timer: Some(timer),
                ..Default::default()
            }),
        },
    })
    .await;
    log_settings_apply_result(
        result,
        "timer_card_disable_conflict",
        "timer_card_disable_rejected",
        "timer_card_disable_unavailable",
    );
}

async fn send_timer_action_remote(action: af_contract::timer::Action) {
    for attempt in 0..2 {
        let (instance_id, generation) = match query_async(Command::TimerStatus).await {
            Ok(Ok(Reply::Timer {
                instance_id,
                snapshot,
            })) => (instance_id, snapshot.generation),
            Ok(Ok(_)) => return,
            Ok(Err(failure)) => {
                af_diagnostics::warning(failure.code().as_str(), "timer_status_rejected");
                return;
            }
            Err(_) => {
                af_diagnostics::warning("AF-IPC-004", "timer_status_unavailable");
                return;
            }
        };
        match query_async(Command::TimerControl {
            instance_id,
            expected_generation: Some(generation),
            action,
        })
        .await
        {
            Ok(Ok(_)) => return,
            Ok(Err(failure)) if attempt == 0 && failure.code() == ErrorCode::TimerConflict => {
                continue;
            }
            Ok(Err(failure)) => {
                af_diagnostics::warning(failure.code().as_str(), "timer_control_rejected");
                return;
            }
            Err(_) => {
                af_diagnostics::warning("AF-IPC-004", "timer_control_unavailable");
                return;
            }
        }
    }
}

fn wake_main_thread(main_tid: u32) {
    if main_tid == 0 {
        return;
    }
    // SAFETY: `main_tid` 来自主消息线程，投递 `WM_NULL` 仅用于唤醒 `MsgWaitForMultipleObjectsEx`。
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
            main_tid,
            windows::Win32::UI::WindowsAndMessaging::WM_NULL,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
    }
}

#[derive(Default)]
struct TimerCompletedTracker {
    initialized: bool,
    last_instance_id: Option<String>,
    last_snapshot_seq: u64,
    last_completed_seq: u64,
}

impl TimerCompletedTracker {
    fn observe_event(
        &mut self,
        instance_id: &str,
        reset: bool,
        kind: af_contract::timer::EventKind,
        snapshot_seq: u64,
    ) -> Option<(Option<af_contract::timer::PomodoroPhase>, u32)> {
        let instance_changed = self.last_instance_id.as_deref() != Some(instance_id);
        if instance_changed {
            self.last_instance_id = Some(instance_id.to_owned());
            self.last_snapshot_seq = 0;
            self.last_completed_seq = 0;
        }

        if reset && (!self.initialized || instance_changed) {
            self.initialized = true;
            self.last_snapshot_seq = snapshot_seq;
            if matches!(kind, af_contract::timer::EventKind::Completed { .. }) {
                self.last_completed_seq = snapshot_seq;
            }
            return None;
        }

        self.initialized = true;
        match kind {
            af_contract::timer::EventKind::Completed {
                phase,
                completed_focus_count,
            } => {
                let is_new = if reset {
                    snapshot_seq > self.last_snapshot_seq && snapshot_seq > self.last_completed_seq
                } else {
                    snapshot_seq == 0 || snapshot_seq > self.last_completed_seq
                };
                self.last_snapshot_seq = self.last_snapshot_seq.max(snapshot_seq);
                if is_new {
                    self.last_completed_seq = self.last_completed_seq.max(snapshot_seq);
                    Some((phase, completed_focus_count))
                } else {
                    None
                }
            }
            _ => {
                self.last_snapshot_seq = self.last_snapshot_seq.max(snapshot_seq);
                None
            }
        }
    }
}

async fn timer_worker(
    mut enabled_rx: watch::Receiver<bool>,
    snapshot_tx: watch::Sender<af_contract::timer::Snapshot>,
    completed_tx: std::sync::mpsc::SyncSender<(Option<af_contract::timer::PomodoroPhase>, u32)>,
    main_tid: u32,
) {
    let mut tracker = TimerCompletedTracker::default();
    let mut retry_delay = Duration::from_millis(500);
    loop {
        if !*enabled_rx.borrow_and_update() {
            retry_delay = Duration::from_millis(500);
            if enabled_rx.changed().await.is_err() {
                break;
            }
            continue;
        }
        if let Ok(Ok(Reply::Timer { snapshot, .. })) = query_async(Command::TimerStatus).await {
            let changed = snapshot_tx.send_if_modified(|cur| {
                let changed = *cur != snapshot;
                *cur = snapshot;
                changed
            });
            if changed {
                wake_main_thread(main_tid);
            }
        }
        let topics = std::collections::BTreeSet::from([BusTopic::Timer]);
        let Ok(mut stream) = connect_bus_async(topics, None, None).await else {
            tokio::select! {
                _ = tokio::time::sleep(retry_delay) => {},
                res = enabled_rx.changed() => {
                    if res.is_err() { break; }
                    retry_delay = Duration::from_millis(500);
                    continue;
                }
            }
            retry_delay = (retry_delay * 2).min(Duration::from_secs(4));
            continue;
        };
        retry_delay = Duration::from_millis(500);
        let mut reconnect = false;
        while !reconnect {
            tokio::select! {
                biased;
                res = enabled_rx.changed() => {
                    if res.is_err() { return; }
                    if !*enabled_rx.borrow() {
                        reconnect = true;
                    }
                }
                frame = stream.next() => match frame {
                    Ok(Ok(event)) => {
                        if let BusPayload::Timer { kind, snapshot } = event.payload {
                            let snapshot_seq = snapshot.sequence;
                            let changed = snapshot_tx.send_if_modified(|cur| {
                                let changed = *cur != snapshot;
                                *cur = snapshot;
                                changed
                            });
                            if let Some(item) = tracker.observe_event(
                                &event.cursor.instance_id,
                                event.reset,
                                kind,
                                snapshot_seq,
                            ) {
                                let _ = completed_tx.try_send(item);
                                wake_main_thread(main_tid);
                            } else if changed {
                                wake_main_thread(main_tid);
                            }
                        }
                    }
                    _ => reconnect = true,
                }
            }
        }
    }
}

async fn layout_edit_worker(output: watch::Sender<(u64, bool)>) {
    let topics = std::collections::BTreeSet::from([BusTopic::LayoutEdit]);
    let mut seq = 0_u64;
    let mut delay = Duration::from_secs(1);
    loop {
        let Ok(mut stream) = connect_bus_async(topics.clone(), None, None).await else {
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(4));
            continue;
        };
        delay = Duration::from_secs(1);
        while let Ok(Ok(event)) = stream.next().await {
            if let BusPayload::LayoutEdit { active } = event.payload {
                // 忽略冷启动重连时的初始 false 复位帧，避免无谓触发状态切换。
                if event.reset && !active && seq == 0 {
                    continue;
                }
                seq = seq.saturating_add(1);
                output.send_replace((seq, active));
            }
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(4));
    }
}

fn log_settings_apply_result(
    result: io::Result<Result<Reply, af_contract::Failure>>,
    conflict_tag: &'static str,
    rejected_tag: &'static str,
    unavailable_tag: &'static str,
) {
    match result {
        Ok(Ok(Reply::SettingsApplied { result, .. })) => {
            if result.status == ApplyStatus::Conflict {
                af_diagnostics::warning("AF-SETTINGS-005", conflict_tag);
            }
        }
        Ok(Ok(_)) => af_diagnostics::warning("AF-IPC-006", rejected_tag),
        Ok(Err(failure)) => af_diagnostics::warning(failure.code().as_str(), rejected_tag),
        Err(_) => af_diagnostics::warning("AF-IPC-004", unavailable_tag),
    }
}

fn wrap_index(current: usize, step: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    ((current as i64) + i64::from(step)).rem_euclid(len as i64) as usize
}

async fn load_fonts(output: oneshot::Sender<glyphon::FontSystem>) {
    // 仅扫描系统与用户字体元数据索引，不预先映射全部字体文件，按实际排版按需加载，避免启动期百 MB 内存峰值。
    if let Ok(fonts) = tokio::task::spawn_blocking(af_render::new_font_system).await {
        let _ = output.send(fonts);
    }
}

async fn queue_worker(mut songs: watch::Receiver<Option<Arc<Song>>>, output: watch::Sender<bool>) {
    loop {
        let song = songs.borrow_and_update().clone();
        let Some(song) = song else {
            output.send_if_modified(|current| {
                let changed = *current;
                *current = false;
                changed
            });
            if songs.changed().await.is_err() {
                break;
            }
            continue;
        };
        let identity = (
            song.connection,
            song.instance.clone(),
            song.key.clone(),
            song.source_id.clone(),
        );
        let supported = match query_async(Command::QueueInspect).await {
            Ok(Ok(Reply::Queue { snapshot, .. })) => {
                snapshot.connected
                    && (snapshot.capabilities.can_jump || snapshot.capabilities.can_shuffle)
            }
            _ => false,
        };
        output.send_if_modified(|current| {
            let changed = *current != supported;
            *current = supported;
            changed
        });
        loop {
            tokio::select! {
                _ = tokio::time::sleep(QUEUE_REFRESH_INTERVAL) => break,
                res = songs.changed() => {
                    if res.is_err() {
                        return;
                    }
                    let next = songs.borrow().clone();
                    let next_id = next.as_ref().map(|s| {
                        (s.connection, s.instance.clone(), s.key.clone(), s.source_id.clone())
                    });
                    if next_id.as_ref() != Some(&identity) {
                        break;
                    }
                }
            }
        }
    }
}

async fn lyrics_worker(
    mut songs: watch::Receiver<Option<Arc<Song>>>,
    mut enabled: watch::Receiver<bool>,
    output: watch::Sender<LyricsPayload>,
) {
    let mut retry_attempt = 0_u32;
    loop {
        let active_enabled = *enabled.borrow_and_update();
        let has_song = songs.borrow_and_update().is_some();
        if should_reset_stream_state(active_enabled, has_song) {
            retry_attempt = 0;
            let _ = output.send(LyricsPayload::default());
            tokio::select! {
                res = songs.changed() => if res.is_err() { break; },
                res = enabled.changed() => if res.is_err() { break; },
            }
            continue;
        }
        let topics = std::collections::BTreeSet::from([BusTopic::Lyrics]);
        let Ok(mut stream) = connect_bus_async(topics, None, None).await else {
            let delay = Duration::from_millis(next_backoff_ms(
                LYRICS_RETRY_BASE_MS,
                LYRICS_RETRY_MAX_MS,
                retry_attempt,
            ));
            retry_attempt = retry_attempt.saturating_add(1);
            tokio::select! {
                _ = tokio::time::sleep(delay) => {},
                res = songs.changed() => {
                    if res.is_err() { break; }
                    retry_attempt = 0;
                }
                res = enabled.changed() => {
                    if res.is_err() { break; }
                    retry_attempt = 0;
                }
            }
            continue;
        };
        let mut reconnect = false;
        while !reconnect {
            tokio::select! {
                biased;
                res = enabled.changed() => {
                    if res.is_err() { return; }
                    if !*enabled.borrow() { reconnect = true; }
                }
                res = songs.changed() => {
                    if res.is_err() { return; }
                    if songs.borrow().is_none() { reconnect = true; }
                }
                frame = stream.next() => match frame {
                    Ok(Ok(event)) => {
                        retry_attempt = 0;
                        if let BusPayload::Lyrics { snapshot, document } = event.payload {
                            let resolved_doc = if document.is_none()
                                && matches!(snapshot.state, LyricsState::Available { .. })
                            {
                                match query_async(Command::LyricsDocument).await {
                                    Ok(Ok(Reply::LyricsDocument { document: full, .. })) => {
                                        full.map(Arc::new)
                                    }
                                    _ => None,
                                }
                            } else {
                                document.map(Arc::new)
                            };
                            let _ = output.send(LyricsPayload {
                                state: snapshot.state,
                                document: resolved_doc,
                            });
                        }
                    }
                    _ => reconnect = true,
                }
            }
        }
        drop(stream);
        let latest_enabled = *enabled.borrow();
        let latest_has_song = songs.borrow().is_some();
        match resolve_worker_fallback(
            &active_enabled,
            &latest_enabled,
            latest_enabled,
            latest_has_song,
            LYRICS_RETRY_BASE_MS,
            LYRICS_RETRY_MAX_MS,
            retry_attempt,
        ) {
            StreamWorkerAction::ResetAndWait | StreamWorkerAction::ReconnectImmediate => {
                retry_attempt = 0;
            }
            StreamWorkerAction::BackoffAndRetry(delay) => {
                retry_attempt = retry_attempt.saturating_add(1);
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {},
                    res = songs.changed() => {
                        if res.is_err() { break; }
                        retry_attempt = 0;
                    }
                    res = enabled.changed() => {
                        if res.is_err() { break; }
                        retry_attempt = 0;
                    }
                }
            }
        }
    }
}

async fn artwork(
    mut songs: watch::Receiver<Option<Arc<Song>>>,
    mut epochs: watch::Receiver<u64>,
    output: watch::Sender<Option<Cover>>,
) {
    let mut attempted: Option<Arc<Song>> = None;
    loop {
        let epoch = *epochs.borrow_and_update();
        let song = songs.borrow_and_update().clone();
        if let Some(song) = song.filter(|song| {
            song.track
                .as_ref()
                .is_some_and(|track| track.artwork_available)
        }) {
            if epoch == 0 {
                if attempted.as_ref().is_some_and(|old| !old.same_track(&song)) {
                    attempted = None;
                    output.send_if_modified(|cover| cover.take().is_some());
                }
            } else if attempted.as_ref().is_none_or(|old| !old.same_track(&song)) {
                output.send_if_modified(|cover| cover.take().is_some());
                attempted = Some(song.clone());
                if let Ok(Ok(Reply::MediaArtwork {
                    artwork: Some(image),
                })) = query_async(Command::MediaArtwork {
                    target: song.target(),
                })
                .await
                    && let Ok(Some(decoded)) =
                        tokio::task::spawn_blocking(move || decode(&image.bytes_base64)).await
                    && songs
                        .borrow()
                        .as_ref()
                        .is_some_and(|current| current.same_track(&song))
                {
                    let latest_epoch = *epochs.borrow();
                    if latest_epoch != 0 {
                        output.send_replace(Some(Cover {
                            epoch: latest_epoch,
                            song,
                            decoded,
                        }));
                    }
                }
            } else {
                output.send_if_modified(|cover| {
                    if let Some(existing) = cover.as_mut()
                        && existing.song.same_track(&song)
                        && existing.epoch != epoch
                    {
                        existing.epoch = epoch;
                        return true;
                    }
                    false
                });
            }
        } else {
            attempted = None;
            output.send_if_modified(|cover| cover.take().is_some());
        }
        tokio::select! { _ = songs.changed() => {}, _ = epochs.changed() => {} }
    }
}

fn decode(bytes: &str) -> Option<DecodedCover> {
    if bytes.len() > (512 * 1024_usize).div_ceil(3) * 4 {
        return None;
    }
    let bytes = af_contract::base64::decode(bytes).ok()?;
    if bytes.len() > 512 * 1024 {
        return None;
    }
    let mut reader = image::ImageReader::new(io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let image = if decoded.width() > COVER_MAX_DIM || decoded.height() > COVER_MAX_DIM {
        decoded.resize(
            COVER_MAX_DIM,
            COVER_MAX_DIM,
            image::imageops::FilterType::CatmullRom,
        )
    } else {
        decoded
    };
    let rgba = image.into_rgba8();
    let size = [rgba.width(), rgba.height()];
    if size[0] == 0 || size[1] == 0 {
        return None;
    }
    let pixels: Arc<[u8]> = rgba.into_raw().into();
    let dominant_seed = crate::native::preferences::Preferences::dominant_cover_seed(&pixels);
    Some(DecodedCover {
        size,
        pixels,
        dominant_seed,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod spectrum_and_album_tests {
    use super::*;

    fn test_song(track: Option<Track>) -> Song {
        let session = MediaSession {
            key: "player".into(),
            source_id: "spotify.exe".into(),
            generation: 1,
            playback: Playback::Playing,
            track,
            timeline: None,
            commands: vec![MediaAction::Pause],
        };
        Song::new("runtime", 1, &session)
    }

    #[test]
    fn song_album_returns_track_album_or_empty() {
        let with_album = test_song(Some(Track {
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Greatest Hits".into(),
            artwork_available: false,
            is_video: false,
            source_track_id: None,
            netease_metadata_origin: None,
        }));
        assert_eq!(with_album.album(), "Greatest Hits");

        let empty_album = test_song(Some(Track {
            title: "Song".into(),
            artist: "Artist".into(),
            album: String::new(),
            artwork_available: false,
            is_video: false,
            source_track_id: None,
            netease_metadata_origin: None,
        }));
        assert_eq!(empty_album.album(), "");

        let no_track = test_song(None);
        assert_eq!(no_track.album(), "");
    }

    #[test]
    fn spectrum_requires_media_only_for_media_bound_targets() {
        assert!(spectrum_requires_media(&SpectrumTarget::FollowMedia));
        assert!(spectrum_requires_media(&SpectrumTarget::MediaApplication));
        assert!(!spectrum_requires_media(&SpectrumTarget::AllApplications));
        assert!(!spectrum_requires_media(&SpectrumTarget::SystemDefault));
        assert!(!spectrum_requires_media(&SpectrumTarget::Endpoint {
            instance_id: "inst".into(),
            endpoint_id: "ep".into(),
        }));
    }

    #[test]
    fn effective_spectrum_muted_respects_ignore_flag_and_process_loopback() {
        use af_contract::spectrum::Scope;

        assert!(effective_spectrum_muted(Some(true), Scope::Endpoint, false));
        assert!(!effective_spectrum_muted(Some(true), Scope::Endpoint, true));
        assert!(!effective_spectrum_muted(
            Some(false),
            Scope::Endpoint,
            false
        ));
        assert!(!effective_spectrum_muted(None, Scope::Endpoint, false));
        assert!(!effective_spectrum_muted(
            Some(true),
            Scope::AllApplications,
            false
        ));
        assert!(!effective_spectrum_muted(
            Some(true),
            Scope::MediaApplication,
            false
        ));
    }

    #[test]
    fn timer_completed_tracker_handles_startup_dedup_reconnect_and_instance_restart() {
        use af_contract::timer::{EventKind, PomodoroPhase};

        let mut tracker = TimerCompletedTracker::default();

        // 1. 冷启动历史 Completed（reset=true）不误报，且相同 seq 重放也去重
        assert_eq!(
            tracker.observe_event(
                "inst-1",
                true,
                EventKind::Completed {
                    phase: None,
                    completed_focus_count: 0,
                },
                5,
            ),
            None
        );
        assert_eq!(
            tracker.observe_event(
                "inst-1",
                false,
                EventKind::Completed {
                    phase: None,
                    completed_focus_count: 0,
                },
                5,
            ),
            None
        );

        // 2. 正常运行归零必报，同 seq 重复帧去重
        assert_eq!(
            tracker.observe_event("inst-1", false, EventKind::Started, 6),
            None
        );
        assert_eq!(
            tracker.observe_event(
                "inst-1",
                false,
                EventKind::Completed {
                    phase: None,
                    completed_focus_count: 0,
                },
                7,
            ),
            Some((None, 0))
        );
        assert_eq!(
            tracker.observe_event(
                "inst-1",
                false,
                EventKind::Completed {
                    phase: None,
                    completed_focus_count: 0,
                },
                7,
            ),
            None
        );
        assert_eq!(
            tracker.observe_event(
                "inst-1",
                true,
                EventKind::Completed {
                    phase: None,
                    completed_focus_count: 0,
                },
                7,
            ),
            None
        );

        // 3. 断线期间新 Completed（同实例 reset=true 且 snapshot_seq > last_snapshot_seq）必报
        assert_eq!(
            tracker.observe_event("inst-1", false, EventKind::Started, 8),
            None
        );
        assert_eq!(
            tracker.observe_event(
                "inst-1",
                true,
                EventKind::Completed {
                    phase: Some(PomodoroPhase::Focus),
                    completed_focus_count: 1,
                },
                9,
            ),
            Some((Some(PomodoroPhase::Focus), 1))
        );
        // 再次收到相同 seq 的重连帧不重复触发
        assert_eq!(
            tracker.observe_event(
                "inst-1",
                true,
                EventKind::Completed {
                    phase: Some(PomodoroPhase::Focus),
                    completed_focus_count: 1,
                },
                9,
            ),
            None
        );

        // 4. 后端实例重启（instance_id 变化）重置游标，且不误报新实例初始 reset 历史 Completed
        assert_eq!(
            tracker.observe_event(
                "inst-2",
                true,
                EventKind::Completed {
                    phase: Some(PomodoroPhase::ShortBreak),
                    completed_focus_count: 1,
                },
                1,
            ),
            None
        );
        // 新实例后续真实归零正常触发
        assert_eq!(
            tracker.observe_event("inst-2", false, EventKind::Started, 2),
            None
        );
        assert_eq!(
            tracker.observe_event(
                "inst-2",
                false,
                EventKind::Completed {
                    phase: Some(PomodoroPhase::Focus),
                    completed_focus_count: 2,
                },
                3,
            ),
            Some((Some(PomodoroPhase::Focus), 2))
        );
    }
}
