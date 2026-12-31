//! 统一实时事件总线管道 `{pipe}-bus`，以引用计数租约驱动按需共享数据流。

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use af_audio::spectrum::{DEFAULT_BANDS, MAX_BANDS, MIN_BANDS};
use af_contract::{
    ErrorCode, Failure, Problem, Response,
    bus::{Cursor, Event, Payload, Subscription, SubscriptionOptions, Topic},
    decode_request, lyrics, metrics, spectrum, timer,
};
use af_wire::{bus_endpoint, next_listener, read_payload, security, write_frame};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{broadcast, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant as AsyncInstant, timeout};
use uuid::Uuid;

use super::{IO_TIMEOUT, RequestTrace};
use crate::audio::spectrum_stream::resample_bands;

const MAX_SUBSCRIBERS: usize = 16;
const INSTANCES: usize = MAX_SUBSCRIBERS + 2;
const BROADCAST_CAPACITY: usize = 64;
const DEFAULT_SPECTRUM_FPS: u8 = 24;
const MIN_SPECTRUM_FPS: u8 = 5;
const MAX_SPECTRUM_FPS: u8 = 30;
const MAX_BUS_LYRICS_BYTES: usize = 768 * 1024;
const ERROR_NO_DATA_OS: i32 = 232;

struct ByteCounter(usize);

impl io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn fits_bus_lyrics_limit(value: &impl serde::Serialize) -> bool {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value).is_ok() && counter.0 <= MAX_BUS_LYRICS_BYTES
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SettingsSummary {
    pub revision: u64,
    pub theme: String,
    pub plugins_enabled: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SpectrumDemand {
    pub target: spectrum::Target,
    pub bands: usize,
    pub fps: u8,
    pub count: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct BusDemand {
    pub spectrum_demands: Vec<SpectrumDemand>,
    pub metrics_count: usize,
    pub metrics_gpu: bool,
    pub lyrics_count: usize,
}

impl BusDemand {
    pub(super) fn spectrum_needs_media(&self) -> bool {
        self.spectrum_demands.iter().any(|demand| {
            matches!(
                demand.target,
                spectrum::Target::FollowMedia | spectrum::Target::MediaApplication
            )
        })
    }
}

#[derive(Clone, Debug)]
struct SubscriberLease {
    spectrum: Option<(spectrum::Target, usize, u8)>,
    metrics: Option<bool>,
    lyrics: bool,
}

#[derive(Clone)]
struct LeaseRegistry {
    next_id: Arc<AtomicU64>,
    leases: Arc<Mutex<BTreeMap<u64, SubscriberLease>>>,
    demand: watch::Sender<BusDemand>,
}

impl LeaseRegistry {
    fn new() -> Self {
        Self {
            next_id: Arc::new(AtomicU64::new(1)),
            leases: Arc::new(Mutex::new(BTreeMap::new())),
            demand: watch::channel(BusDemand::default()).0,
        }
    }

    fn register(
        &self,
        topics: &BTreeSet<Topic>,
        options: Option<&SubscriptionOptions>,
    ) -> LeaseGuard {
        let spectrum = topics.contains(&Topic::Spectrum).then(|| {
            let target = options
                .and_then(|opt| opt.spectrum_target.clone())
                .unwrap_or(spectrum::Target::FollowMedia);
            let bands = options
                .and_then(|opt| opt.spectrum_bands)
                .unwrap_or(DEFAULT_BANDS)
                .clamp(MIN_BANDS, MAX_BANDS);
            let fps = options
                .and_then(|opt| opt.spectrum_fps)
                .unwrap_or(DEFAULT_SPECTRUM_FPS)
                .clamp(MIN_SPECTRUM_FPS, MAX_SPECTRUM_FPS);
            (target, bands, fps)
        });
        let metrics = topics
            .contains(&Topic::Metrics)
            .then(|| options.and_then(|opt| opt.metrics_gpu).unwrap_or(false));
        let lyrics = topics.contains(&Topic::Lyrics);

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let lease = SubscriberLease {
            spectrum,
            metrics,
            lyrics,
        };
        {
            let mut map = self
                .leases
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.insert(id, lease);
            let aggregated = aggregate_demand(&map);
            self.demand.send_if_modified(|current| {
                if *current == aggregated {
                    return false;
                }
                *current = aggregated;
                true
            });
        }
        LeaseGuard {
            id,
            registry: self.clone(),
        }
    }

    fn remove(&self, id: u64) {
        let mut map = self
            .leases
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if map.remove(&id).is_some() {
            let aggregated = aggregate_demand(&map);
            self.demand.send_if_modified(|current| {
                if *current == aggregated {
                    return false;
                }
                *current = aggregated;
                true
            });
        }
    }

    fn subscribe(&self) -> watch::Receiver<BusDemand> {
        self.demand.subscribe()
    }
}

struct LeaseGuard {
    id: u64,
    registry: LeaseRegistry,
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        self.registry.remove(self.id);
    }
}

fn target_sort_key(target: &spectrum::Target) -> (u8, &str, &str) {
    match target {
        spectrum::Target::SystemDefault => (0, "", ""),
        spectrum::Target::AllApplications => (1, "", ""),
        spectrum::Target::FollowMedia => (2, "", ""),
        spectrum::Target::MediaApplication => (3, "", ""),
        spectrum::Target::Endpoint {
            instance_id,
            endpoint_id,
        } => (4, instance_id.as_str(), endpoint_id.as_str()),
    }
}

fn aggregate_demand(leases: &BTreeMap<u64, SubscriberLease>) -> BusDemand {
    let mut spectrum_demands: Vec<SpectrumDemand> = Vec::new();
    let mut metrics_count = 0usize;
    let mut metrics_gpu = false;
    let mut lyrics_count = 0usize;

    for lease in leases.values() {
        if let Some((target, bands, fps)) = &lease.spectrum {
            let bands = (*bands).clamp(MIN_BANDS, MAX_BANDS);
            let fps = (*fps).clamp(MIN_SPECTRUM_FPS, MAX_SPECTRUM_FPS);
            if let Some(existing) = spectrum_demands
                .iter_mut()
                .find(|demand| demand.target == *target)
            {
                existing.bands = existing.bands.max(bands);
                existing.fps = existing.fps.max(fps);
                existing.count += 1;
            } else {
                spectrum_demands.push(SpectrumDemand {
                    target: target.clone(),
                    bands,
                    fps,
                    count: 1,
                });
            }
        }
        if let Some(gpu) = lease.metrics {
            metrics_count += 1;
            metrics_gpu |= gpu;
        }
        if lease.lyrics {
            lyrics_count += 1;
        }
    }

    spectrum_demands
        .sort_by(|left, right| target_sort_key(&left.target).cmp(&target_sort_key(&right.target)));

    BusDemand {
        spectrum_demands,
        metrics_count,
        metrics_gpu,
        lyrics_count,
    }
}

#[derive(Clone, Default)]
struct DiscreteLatest {
    timer: Option<(u64, timer::EventKind, timer::Snapshot)>,
    settings: Option<(u64, SettingsSummary)>,
    metrics: Option<(u64, metrics::Snapshot)>,
    layout_edit: Option<(u64, bool)>,
}

#[derive(Clone, Default)]
struct LatestState {
    timer: Option<(u64, timer::EventKind, timer::Snapshot)>,
    settings: Option<(u64, SettingsSummary)>,
    metrics: Option<(u64, metrics::Snapshot)>,
    lyrics: Option<(u64, Arc<Event>)>,
    layout_edit: Option<(u64, bool)>,
}

type SpectrumEntries = Arc<Vec<(spectrum::Target, Arc<spectrum::Snapshot>)>>;
type SpectrumReceiver = watch::Receiver<SpectrumEntries>;
type LyricsReceiver = watch::Receiver<Option<Arc<Event>>>;

struct SnapshotSubscription {
    receiver: broadcast::Receiver<Arc<Event>>,
    spectrum: SpectrumReceiver,
    lyrics: LyricsReceiver,
    sequence: u64,
    latest: LatestState,
}

#[derive(Clone)]
pub(super) struct Hub {
    sequence: Arc<AtomicU64>,
    sender: broadcast::Sender<Arc<Event>>,
    spectrum: watch::Sender<SpectrumEntries>,
    lyrics: watch::Sender<Option<Arc<Event>>>,
    latest: Arc<Mutex<DiscreteLatest>>,
    leases: LeaseRegistry,
}

impl Hub {
    fn new(initial_timer: timer::Snapshot, initial_settings: SettingsSummary) -> Self {
        let (sender, _) = broadcast::channel(BROADCAST_CAPACITY);
        let latest = DiscreteLatest {
            timer: Some((1, timer::EventKind::Reset, initial_timer)),
            settings: Some((2, initial_settings)),
            metrics: None,
            layout_edit: None,
        };
        Self {
            sequence: Arc::new(AtomicU64::new(2)),
            sender,
            spectrum: watch::channel(Arc::new(Vec::new())).0,
            lyrics: watch::channel(None).0,
            latest: Arc::new(Mutex::new(latest)),
            leases: LeaseRegistry::new(),
        }
    }

    pub fn demand_rx(&self) -> watch::Receiver<BusDemand> {
        self.leases.subscribe()
    }

    pub fn demand(&self) -> BusDemand {
        self.leases.demand.borrow().clone()
    }

    pub fn next_sequence(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn publish_spectrum(&self, target: spectrum::Target, snapshot: spectrum::Snapshot) {
        let snapshot = Arc::new(snapshot);
        self.spectrum.send_modify(|current| {
            let mut next = (**current).clone();
            if let Some((_, slot)) = next.iter_mut().find(|(entry, _)| *entry == target) {
                *slot = snapshot;
            } else {
                next.push((target, snapshot));
            }
            *current = Arc::new(next);
        });
    }

    pub fn retain_spectrum_targets(&self, targets: &[spectrum::Target]) {
        self.spectrum.send_if_modified(|current| {
            if current.iter().all(|(target, _)| targets.contains(target)) {
                return false;
            }
            let next: Vec<_> = current
                .iter()
                .filter(|(target, _)| targets.contains(target))
                .cloned()
                .collect();
            *current = Arc::new(next);
            true
        });
    }

    pub fn clear_spectrum(&self) {
        self.spectrum.send_if_modified(|current| {
            if current.is_empty() {
                return false;
            }
            *current = Arc::new(Vec::new());
            true
        });
    }

    pub fn clear_lyrics(&self) {
        self.lyrics
            .send_if_modified(|current| current.take().is_some());
    }

    pub fn publish_lyrics(
        &self,
        instance_id: &str,
        snapshot: lyrics::Snapshot,
        document: Option<Arc<af_lyrics::Document>>,
    ) {
        let doc = document.map(Arc::unwrap_or_clone);
        self.publish_lyrics_event(instance_id, snapshot, doc);
    }

    fn publish_lyrics_event(
        &self,
        instance_id: &str,
        snapshot: lyrics::Snapshot,
        document: Option<af_lyrics::Document>,
    ) {
        let mut event = Event {
            cursor: Cursor {
                instance_id: instance_id.to_owned(),
                sequence: 0,
            },
            reset: false,
            payload: Payload::Lyrics { snapshot, document },
        };
        if !fits_bus_lyrics_limit(&event) {
            tracing::warn!(
                event = "AF-LYRICS-003",
                result = "bus_document_dropped_oversized"
            );
            if let Payload::Lyrics { document, .. } = &mut event.payload {
                *document = None;
            }
        }
        event.cursor.sequence = self.next_sequence();
        self.lyrics.send_replace(Some(Arc::new(event)));
    }

    pub fn publish(&self, instance_id: &str, payload: Payload) {
        match payload {
            Payload::Spectrum { snapshot } => {
                // 兼容未指定目标的旧入口，默认路由至 FollowMedia；生产路径应直接调用 publish_spectrum。
                self.publish_spectrum(spectrum::Target::FollowMedia, snapshot);
                return;
            }
            Payload::Lyrics { snapshot, document } => {
                // 歌词改走单槽 watch，避免在 64 槽 broadcast 中钉死历史文档。
                self.publish_lyrics_event(instance_id, snapshot, document);
                return;
            }
            _ => {}
        }
        let mut latest = self
            .latest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let sequence = self.next_sequence();
        match &payload {
            Payload::Timer { kind, snapshot } => {
                latest.timer = Some((sequence, *kind, snapshot.clone()));
            }
            Payload::Settings {
                revision,
                theme,
                plugins_enabled,
            } => {
                latest.settings = Some((
                    sequence,
                    SettingsSummary {
                        revision: *revision,
                        theme: theme.clone(),
                        plugins_enabled: *plugins_enabled,
                    },
                ));
            }
            Payload::Metrics { snapshot } => {
                latest.metrics = Some((sequence, snapshot.clone()));
            }
            Payload::LayoutEdit { active } => {
                latest.layout_edit = Some((sequence, *active));
            }
            Payload::Lyrics { .. } | Payload::Spectrum { .. } => unreachable!(),
        }
        let event = Arc::new(Event {
            cursor: Cursor {
                instance_id: instance_id.to_owned(),
                sequence,
            },
            reset: false,
            payload,
        });
        let _ = self.sender.send(event);
    }

    fn subscribe_snapshot_for(&self, topics: &BTreeSet<Topic>) -> SnapshotSubscription {
        let latest_guard = self
            .latest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let receiver = self.sender.subscribe();
        let spectrum = self.spectrum.subscribe();
        let mut lyrics_rx = self.lyrics.subscribe();
        let lyrics = if topics.contains(&Topic::Lyrics) {
            lyrics_rx
                .borrow_and_update()
                .as_ref()
                .map(|event| (event.cursor.sequence, Arc::clone(event)))
        } else {
            None
        };
        let mut sequence = self.sequence.load(Ordering::Acquire);
        if let Some((lyrics_seq, _)) = &lyrics {
            sequence = sequence.max(*lyrics_seq);
        }
        let latest = LatestState {
            timer: topics
                .contains(&Topic::Timer)
                .then(|| latest_guard.timer.clone())
                .flatten(),
            settings: topics
                .contains(&Topic::Settings)
                .then(|| latest_guard.settings.clone())
                .flatten(),
            metrics: topics
                .contains(&Topic::Metrics)
                .then(|| latest_guard.metrics.clone())
                .flatten(),
            lyrics,
            layout_edit: topics
                .contains(&Topic::LayoutEdit)
                .then_some(latest_guard.layout_edit)
                .flatten(),
        };
        SnapshotSubscription {
            receiver,
            spectrum,
            lyrics: lyrics_rx,
            sequence,
            latest,
        }
    }

    fn latest_snapshot_for(&self, topics: &BTreeSet<Topic>) -> LatestState {
        let latest_guard = self
            .latest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let lyrics = if topics.contains(&Topic::Lyrics) {
            self.lyrics
                .borrow()
                .as_ref()
                .map(|event| (event.cursor.sequence, Arc::clone(event)))
        } else {
            None
        };
        LatestState {
            timer: topics
                .contains(&Topic::Timer)
                .then(|| latest_guard.timer.clone())
                .flatten(),
            settings: topics
                .contains(&Topic::Settings)
                .then(|| latest_guard.settings.clone())
                .flatten(),
            metrics: topics
                .contains(&Topic::Metrics)
                .then(|| latest_guard.metrics.clone())
                .flatten(),
            lyrics,
            layout_edit: topics
                .contains(&Topic::LayoutEdit)
                .then_some(latest_guard.layout_edit)
                .flatten(),
        }
    }

    #[cfg(test)]
    fn subscribe_snapshot(&self) -> SnapshotSubscription {
        let all = BTreeSet::from([Topic::Timer, Topic::Settings, Topic::Metrics, Topic::Lyrics]);
        self.subscribe_snapshot_for(&all)
    }

    #[cfg(test)]
    fn latest_snapshot(&self) -> LatestState {
        let all = BTreeSet::from([Topic::Timer, Topic::Settings, Topic::Metrics, Topic::Lyrics]);
        self.latest_snapshot_for(&all)
    }
}

pub(super) struct Server(JoinHandle<io::Result<()>>);

impl Server {
    pub fn start(
        base: &str,
        sid: &str,
        instance_id: &str,
        initial_timer: timer::Snapshot,
        initial_settings: SettingsSummary,
    ) -> io::Result<(Self, Hub)> {
        let endpoint = bus_endpoint(base);
        let listener = security::create_bounded_server(&endpoint, sid, true, INSTANCES)?;
        let hub = Hub::new(initial_timer, initial_settings);
        let job = tokio::spawn(serve(
            listener,
            endpoint,
            sid.to_owned(),
            instance_id.to_owned(),
            hub.clone(),
        ));
        Ok((Self(job), hub))
    }

    pub async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(
    mut listener: NamedPipeServer,
    endpoint: String,
    sid: String,
    instance_id: String,
    hub: Hub,
) -> io::Result<()> {
    let mut clients = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            biased;
            _ = clients.join_next(), if !clients.is_empty() => continue,
            result = listener.connect() => result,
        };
        match accepted {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA_OS) => {
                let _ = listener.disconnect();
                continue;
            }
            Err(error) => return Err(error),
        }
        let next = timeout(IO_TIMEOUT, next_listener(&endpoint, &sid, INSTANCES))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Event bus pipe is busy"))??;
        let mut pipe = std::mem::replace(&mut listener, next);
        if clients.len() >= MAX_SUBSCRIBERS {
            let _ = timeout(Duration::from_millis(250), async {
                let pid = security::check_peer(&pipe, &sid, false)?;
                let mut trace = RequestTrace::new(instance_id.as_str(), pid, "watch_bus");
                let (id, failure) = match read_subscription(&mut pipe).await? {
                    Ok((id, _)) => (
                        Some(id),
                        Failure::Unavailable("Event bus subscription limit reached".into()),
                    ),
                    Err(error) => error,
                };
                trace.id = id;
                trace.finish("rejected", Some(failure.code()));
                reject(&mut pipe, id, failure).await
            })
            .await;
            continue;
        }
        let sid = sid.clone();
        let instance_id = instance_id.clone();
        let hub = hub.clone();
        clients.spawn(async move { stream(pipe, &sid, &instance_id, &hub).await });
    }
}

fn validate_options(
    instance_id: &str,
    options: Option<&SubscriptionOptions>,
) -> Result<(), Failure> {
    let Some(options) = options else {
        return Ok(());
    };
    if let Some(bands) = options.spectrum_bands
        && !(MIN_BANDS..=MAX_BANDS).contains(&bands)
    {
        return Err(Failure::Contract(Problem::new(
            ErrorCode::InvalidRequest,
            "Invalid spectrum band count",
        )));
    }
    if let Some(fps) = options.spectrum_fps
        && !(MIN_SPECTRUM_FPS..=MAX_SPECTRUM_FPS).contains(&fps)
    {
        return Err(Failure::Contract(Problem::new(
            ErrorCode::InvalidRequest,
            "Invalid spectrum FPS",
        )));
    }
    if let Some(spectrum::Target::Endpoint {
        instance_id: expected,
        endpoint_id,
    }) = &options.spectrum_target
    {
        if expected != instance_id {
            return Err(Failure::Rejected(Problem::new(
                ErrorCode::Rejected,
                "Audio target belongs to a previous runtime",
            )));
        }
        if endpoint_id.is_empty() || endpoint_id.contains('\0') {
            return Err(Failure::Contract(Problem::new(
                ErrorCode::InvalidRequest,
                "Invalid audio endpoint ID",
            )));
        }
    }
    Ok(())
}

fn find_spectrum_target(
    entries: &[(spectrum::Target, Arc<spectrum::Snapshot>)],
    target: &spectrum::Target,
) -> Option<Arc<spectrum::Snapshot>> {
    entries
        .iter()
        .find(|(entry, _)| entry == target)
        .map(|(_, snapshot)| Arc::clone(snapshot))
}

async fn stream(pipe: NamedPipeServer, sid: &str, instance_id: &str, hub: &Hub) -> io::Result<()> {
    let pid = security::check_peer(&pipe, sid, false)?;
    let trace = RequestTrace::new(instance_id, pid, "watch_bus");
    stream_io(pipe, trace, instance_id, hub).await
}

async fn stream_io<S: AsyncRead + AsyncWrite + Unpin>(
    mut pipe: S,
    mut trace: RequestTrace,
    instance_id: &str,
    hub: &Hub,
) -> io::Result<()> {
    let (id, request) = match timeout(IO_TIMEOUT, read_subscription(&mut pipe)).await {
        Ok(Ok(Ok(request))) => request,
        Ok(Ok(Err((id, failure)))) => {
            trace.id = id;
            trace.finish("rejected", Some(failure.code()));
            return reject(&mut pipe, id, failure).await;
        }
        Ok(Err(error)) => return Err(error),
        Err(_) => return Ok(()),
    };
    trace.id = Some(id);
    if request.topics.is_empty() {
        let failure = Failure::Contract(Problem::new(
            ErrorCode::InvalidRequest,
            "At least one bus topic is required",
        ));
        trace.finish("rejected", Some(failure.code()));
        return reject(&mut pipe, Some(id), failure).await;
    }
    if request
        .after
        .as_ref()
        .is_some_and(|cursor| cursor.instance_id.is_empty() || cursor.instance_id.len() > 64)
    {
        let failure = Failure::Contract(Problem::new(
            ErrorCode::InvalidRequest,
            "Invalid bus cursor",
        ));
        trace.finish("rejected", Some(failure.code()));
        return reject(&mut pipe, Some(id), failure).await;
    }
    if let Err(failure) = validate_options(instance_id, request.options.as_ref()) {
        trace.finish("rejected", Some(failure.code()));
        return reject(&mut pipe, Some(id), failure).await;
    }

    let wants_spectrum = request.topics.contains(&Topic::Spectrum);
    let wants_lyrics = request.topics.contains(&Topic::Lyrics);
    let sub_target = request
        .options
        .as_ref()
        .and_then(|opt| opt.spectrum_target.clone())
        .unwrap_or(spectrum::Target::FollowMedia);
    let sub_bands = request
        .options
        .as_ref()
        .and_then(|opt| opt.spectrum_bands)
        .unwrap_or(DEFAULT_BANDS)
        .clamp(MIN_BANDS, MAX_BANDS);
    let sub_fps = request
        .options
        .as_ref()
        .and_then(|opt| opt.spectrum_fps)
        .unwrap_or(DEFAULT_SPECTRUM_FPS)
        .clamp(MIN_SPECTRUM_FPS, MAX_SPECTRUM_FPS);
    let spectrum_interval = Duration::from_millis((1_000 / u64::from(sub_fps)).max(33));

    let SnapshotSubscription {
        receiver: mut rx,
        spectrum: mut spectrum_rx,
        lyrics: mut lyrics_rx,
        sequence: baseline_seq,
        latest: initial_latest,
    } = hub.subscribe_snapshot_for(&request.topics);
    // 握手校验通过后登记引用计数租约，连接结束时由 Drop 自动回收。
    let _lease = hub
        .leases
        .register(&request.topics, request.options.as_ref());

    let full_reset = request
        .after
        .as_ref()
        .is_none_or(|cursor| cursor.instance_id != instance_id || cursor.sequence > baseline_seq);
    let after_seq = if full_reset {
        0
    } else {
        request.after.as_ref().map_or(0, |cursor| cursor.sequence)
    };
    let mut discrete_seq = [
        initial_latest.timer.as_ref().map(|(seq, ..)| *seq),
        initial_latest.settings.as_ref().map(|(seq, ..)| *seq),
        initial_latest.metrics.as_ref().map(|(seq, ..)| *seq),
        initial_latest.layout_edit.as_ref().map(|(seq, ..)| *seq),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(after_seq)
    .max(after_seq);
    let mut last_lyrics_sent: Option<Arc<Event>> =
        initial_latest.lyrics.as_ref().map(|(_, ev)| Arc::clone(ev));
    let mut lyrics_seq = initial_latest
        .lyrics
        .as_ref()
        .map_or(after_seq, |(seq, _)| (*seq).max(after_seq));
    // 仅由离散广播与歌词事件推进，绝不用频谱帧推进，避免同连接离散事件被 <= broadcast_seq 误丢。
    let mut broadcast_seq = send_latest_reset(
        &mut pipe,
        Some(id),
        instance_id,
        &request.topics,
        &initial_latest,
        after_seq,
        full_reset,
    )
    .await?;
    drop(initial_latest);
    discrete_seq = discrete_seq.max(after_seq);
    lyrics_seq = lyrics_seq.max(after_seq);
    broadcast_seq = broadcast_seq.max(discrete_seq).max(lyrics_seq);

    let mut next_spectrum_at = AsyncInstant::now();
    let mut spectrum_dirty = false;
    let mut last_spectrum_sent: Option<Arc<spectrum::Snapshot>> = None;
    if wants_spectrum {
        let initial_spectrum = {
            let entries = spectrum_rx.borrow_and_update();
            find_spectrum_target(entries.as_slice(), &sub_target)
        };
        if let Some(snapshot) = initial_spectrum {
            let event = spectrum_event(instance_id, broadcast_seq, true, &snapshot, sub_bands);
            send(&mut pipe, Some(id), Ok(event)).await?;
            last_spectrum_sent = Some(snapshot);
            next_spectrum_at = AsyncInstant::now() + spectrum_interval;
        }
    }

    loop {
        tokio::select! {
            biased;
            _ = pipe.read_u8() => {
                trace.finish("complete", None);
                return Ok(());
            }
            received = rx.recv() => match received {
                Ok(event) => {
                    if !matches_topics(&request.topics, &event.payload)
                        || event.cursor.sequence <= discrete_seq
                    {
                        continue;
                    }
                    send(&mut pipe, Some(id), Ok((*event).clone())).await?;
                    discrete_seq = event.cursor.sequence;
                    broadcast_seq = broadcast_seq.max(discrete_seq);
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let mut discrete_topics = request.topics.clone();
                    discrete_topics.remove(&Topic::Lyrics);
                    let latest = hub.latest_snapshot_for(&discrete_topics);
                    discrete_seq = send_latest_reset(
                        &mut pipe,
                        Some(id),
                        instance_id,
                        &discrete_topics,
                        &latest,
                        discrete_seq,
                        false,
                    )
                    .await?;
                    broadcast_seq = broadcast_seq.max(discrete_seq);
                }
                Err(broadcast::error::RecvError::Closed) => {
                    trace.finish("complete", None);
                    return Ok(());
                }
            },
            changed = lyrics_rx.changed(), if wants_lyrics => {
                if changed.is_err() {
                    trace.finish("complete", None);
                    return Ok(());
                }
                let current = lyrics_rx.borrow_and_update().clone();
                match current {
                    Some(event)
                        if !last_lyrics_sent
                            .as_ref()
                            .is_some_and(|prev| Arc::ptr_eq(prev, &event))
                            && event.cursor.sequence > lyrics_seq =>
                    {
                        send(&mut pipe, Some(id), Ok((*event).clone())).await?;
                        lyrics_seq = event.cursor.sequence;
                        broadcast_seq = broadcast_seq.max(lyrics_seq);
                        last_lyrics_sent = Some(event);
                    }
                    Some(_) => {}
                    None => {
                        last_lyrics_sent = None;
                    }
                }
            }
            _ = tokio::time::sleep_until(next_spectrum_at), if wants_spectrum && spectrum_dirty => {
                spectrum_dirty = false;
                let current = {
                    let entries = spectrum_rx.borrow_and_update();
                    find_spectrum_target(entries.as_slice(), &sub_target)
                };
                if let Some(snapshot) = current {
                    if !last_spectrum_sent
                        .as_ref()
                        .is_some_and(|prev| Arc::ptr_eq(prev, &snapshot))
                    {
                        let event = spectrum_event(
                            instance_id,
                            broadcast_seq,
                            false,
                            &snapshot,
                            sub_bands,
                        );
                        send(&mut pipe, Some(id), Ok(event)).await?;
                        last_spectrum_sent = Some(snapshot);
                        next_spectrum_at = AsyncInstant::now() + spectrum_interval;
                    }
                } else {
                    last_spectrum_sent = None;
                }
            }
            changed = spectrum_rx.changed(), if wants_spectrum && !spectrum_dirty => {
                if changed.is_err() {
                    trace.finish("complete", None);
                    return Ok(());
                }
                let current = {
                    let entries = spectrum_rx.borrow_and_update();
                    find_spectrum_target(entries.as_slice(), &sub_target)
                };
                match current {
                    Some(snapshot)
                        if !last_spectrum_sent
                            .as_ref()
                            .is_some_and(|prev| Arc::ptr_eq(prev, &snapshot)) =>
                    {
                        if AsyncInstant::now() >= next_spectrum_at {
                            let event = spectrum_event(
                                instance_id,
                                broadcast_seq,
                                false,
                                &snapshot,
                                sub_bands,
                            );
                            send(&mut pipe, Some(id), Ok(event)).await?;
                            last_spectrum_sent = Some(snapshot);
                            next_spectrum_at = AsyncInstant::now() + spectrum_interval;
                        } else {
                            spectrum_dirty = true;
                        }
                    }
                    Some(_) => {}
                    None => {
                        last_spectrum_sent = None;
                    }
                }
            }
        }
    }
}

fn spectrum_event(
    instance_id: &str,
    sequence: u64,
    reset: bool,
    source: &spectrum::Snapshot,
    bands: usize,
) -> Event {
    let mut snapshot = source.clone();
    if snapshot.levels.len() != bands {
        snapshot.levels = resample_bands(&snapshot.levels, bands);
    }
    Event {
        cursor: Cursor {
            instance_id: instance_id.to_owned(),
            sequence,
        },
        reset,
        payload: Payload::Spectrum { snapshot },
    }
}

async fn send_latest_reset<S: AsyncWrite + Unpin>(
    pipe: &mut S,
    id: Option<Uuid>,
    instance_id: &str,
    topics: &BTreeSet<Topic>,
    latest: &LatestState,
    after_seq: u64,
    force_all: bool,
) -> io::Result<u64> {
    let mut pending: Vec<(u64, Payload)> = Vec::with_capacity(4);
    if topics.contains(&Topic::Timer)
        && let Some((seq, kind, snapshot)) = &latest.timer
        && (force_all || *seq > after_seq)
    {
        pending.push((
            *seq,
            Payload::Timer {
                kind: *kind,
                snapshot: snapshot.clone(),
            },
        ));
    }
    if topics.contains(&Topic::Settings)
        && let Some((seq, summary)) = &latest.settings
        && (force_all || *seq > after_seq)
    {
        pending.push((
            *seq,
            Payload::Settings {
                revision: summary.revision,
                theme: summary.theme.clone(),
                plugins_enabled: summary.plugins_enabled,
            },
        ));
    }
    if topics.contains(&Topic::Metrics)
        && let Some((seq, snapshot)) = &latest.metrics
        && (force_all || *seq > after_seq)
    {
        pending.push((
            *seq,
            Payload::Metrics {
                snapshot: snapshot.clone(),
            },
        ));
    }
    if topics.contains(&Topic::Lyrics)
        && let Some((seq, event)) = &latest.lyrics
        && (force_all || *seq > after_seq)
    {
        pending.push((*seq, event.payload.clone()));
    }
    if topics.contains(&Topic::LayoutEdit)
        && let Some((seq, active)) = latest.layout_edit
        && (force_all || seq > after_seq)
    {
        pending.push((seq, Payload::LayoutEdit { active }));
    }
    pending.sort_by_key(|(seq, _)| *seq);
    let mut max_sent = after_seq;
    for (seq, payload) in pending {
        let event = Event {
            cursor: Cursor {
                instance_id: instance_id.to_owned(),
                sequence: seq,
            },
            reset: true,
            payload,
        };
        send(pipe, id, Ok(event)).await?;
        max_sent = max_sent.max(seq);
    }
    Ok(max_sent)
}

fn matches_topics(topics: &BTreeSet<Topic>, payload: &Payload) -> bool {
    match payload {
        Payload::Timer { .. } => topics.contains(&Topic::Timer),
        Payload::Settings { .. } => topics.contains(&Topic::Settings),
        Payload::Spectrum { .. } => topics.contains(&Topic::Spectrum),
        Payload::Metrics { .. } => topics.contains(&Topic::Metrics),
        Payload::Lyrics { .. } => topics.contains(&Topic::Lyrics),
        Payload::LayoutEdit { .. } => topics.contains(&Topic::LayoutEdit),
    }
}

async fn read_subscription<S: AsyncRead + Unpin>(
    pipe: &mut S,
) -> io::Result<Result<(Uuid, Subscription), (Option<Uuid>, Failure)>> {
    match read_payload(pipe).await {
        Ok(payload) => Ok(decode_request(&payload)),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(Err((
            None,
            Failure::Contract(Problem::new(
                ErrorCode::InvalidRequest,
                "Invalid bus subscription frame",
            )),
        ))),
        Err(error) => Err(error),
    }
}

async fn send<S: AsyncWrite + Unpin>(
    pipe: &mut S,
    id: Option<Uuid>,
    result: Result<Event, Failure>,
) -> io::Result<()> {
    timeout(IO_TIMEOUT, write_frame(pipe, &Response::new(id, result)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Bus subscriber did not read"))?
}

async fn reject<S: AsyncRead + AsyncWrite + Unpin>(
    pipe: &mut S,
    id: Option<Uuid>,
    error: Failure,
) -> io::Result<()> {
    send(pipe, id, Err(error)).await?;
    // 客户端读取错误帧后关闭连接。
    let _ = timeout(Duration::from_millis(200), pipe.read_u8()).await;
    Ok(())
}

#[cfg(test)]
mod tests;
