//! 网易云 Windows 读取器：多进程候选校验、PE 指纹核对、双读与专区漫游时间轴兜底。

mod layout;

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use af_contract::media::IndependentStatus;
use af_media::netease::{
    MAX_METADATA_BYTES, TrackMetadata, artists_overlap, resolve_track, titles_match,
};

use crate::media::independent::DiagnosticGate;
use crate::media::netease::{Reading, Sample, can_publish_timeline_only};
use crate::media_worker;
use crate::process_reader::{PeBuildFingerprint, ProcessReader, discover_candidates};

const PROCESS_NAMES: &[&str] = &["cloudmusic.exe"];
const MAXIMUM_CANDIDATES: usize = 32;
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const ATTACH_INTERVAL: Duration = Duration::from_secs(1);
const LAYOUT_MISS_TTL: Duration = Duration::from_secs(15);
const NO_PROCESS_BACKOFFS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(5),
];
const DOUBLE_READ_DELAY: Duration = Duration::from_millis(30);
const METADATA_MISS_BACKOFFS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
];
const HEADER_READ_BYTES: usize = 4 * 1024;
const MAX_SONG_ID_BYTES: usize = 256;
const MAX_IDENTITY_LEN: usize = 32;
const STD_STRING_HEADER_BYTES: usize = 0x20;
const MAX_DURATION_SECONDS: f64 = 24.0 * 60.0 * 60.0;
const REATTACH_MISS_THRESHOLD: u8 = 5;

#[derive(Clone, Default)]
pub(super) struct Baseline {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BaselineDigest(u64);

impl BaselineDigest {
    fn of(baseline: Option<&Baseline>) -> Option<Self> {
        let baseline = baseline?;
        // FNV-1a 64-bit 稳定摘要：仅保存 8 字节键，避免在 Reader 内缓存原始元数据字符串。
        const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
        const PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut hash = OFFSET_BASIS;
        let mut mix = |bytes: &[u8]| {
            for &byte in bytes {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(PRIME);
            }
        };
        for value in [baseline.title.as_deref(), baseline.artist.as_deref()] {
            match value {
                Some(text) => {
                    mix(&[1]);
                    mix(&(text.len() as u64).to_le_bytes());
                    mix(text.as_bytes());
                }
                None => mix(&[0]),
            }
        }
        match baseline.duration_ms {
            Some(ms) => {
                mix(&[1]);
                mix(&ms.to_le_bytes());
            }
            None => mix(&[0]),
        }
        Some(Self(hash))
    }
}

enum SampleOutcome {
    Matched(Sample),
    MetadataMismatch,
    Unavailable,
}

enum AttachedDecision {
    Return(Reading, IndependentStatus),
    Detached,
}

pub(super) struct Update {
    pub reading: Reading,
    pub status: IndependentStatus,
    pub completed_at: Instant,
}

pub(super) type Worker = media_worker::Worker<Option<Baseline>, Update>;

pub(super) fn start() -> Worker {
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|root| {
            root.join("NetEase")
                .join("CloudMusic")
                .join("WebData")
                .join("file")
        });
    let mut reader = Reader {
        process: None,
        root,
        next_attach: Instant::now(),
        last_baseline_digest: None,
        no_process_misses: 0,
        waiting_misses: 0,
        last_waiting: None,
        last_absent_status: IndependentStatus::NoProcess,
        metadata_cache: MetadataCache::default(),
        diagnostics: DiagnosticGate::default(),
    };
    Worker::start(None, POLL_INTERVAL, move |baseline: &Option<Baseline>| {
        reader.poll(baseline.as_ref())
    })
}

struct Reader {
    process: Option<Attached>,
    root: Option<PathBuf>,
    next_attach: Instant,
    last_baseline_digest: Option<BaselineDigest>,
    no_process_misses: u8,
    waiting_misses: u8,
    last_waiting: Option<crate::media::independent::ProcessIdentity>,
    last_absent_status: IndependentStatus,
    metadata_cache: MetadataCache,
    diagnostics: DiagnosticGate,
}

impl Reader {
    fn poll(&mut self, baseline: Option<&Baseline>) -> Update {
        let (reading, status) = self.read(baseline);
        Update {
            reading,
            status,
            completed_at: Instant::now(),
        }
    }

    fn sync_baseline(&mut self, baseline: Option<&Baseline>, now: Instant) -> bool {
        let digest = BaselineDigest::of(baseline);
        if self.last_baseline_digest != digest {
            self.last_baseline_digest = digest;
            self.next_attach = now;
            return true;
        }
        false
    }

    fn handle_attached_outcome(
        &mut self,
        identity: crate::media::independent::ProcessIdentity,
        outcome: io::Result<SampleOutcome>,
        expected_title: Option<&str>,
    ) -> AttachedDecision {
        match outcome {
            Ok(SampleOutcome::Matched(sample)) => {
                self.waiting_misses = 0;
                self.no_process_misses = 0;
                let (reading, status) = publish_or_wait(identity, sample, expected_title);
                AttachedDecision::Return(reading, status)
            }
            Ok(SampleOutcome::MetadataMismatch) => {
                // 切歌或 SMTC 与内存元数据瞬时错位时不累计脱钩计数，避免误 detach。
                AttachedDecision::Return(
                    Reading::Present {
                        process: identity,
                        sample: None,
                    },
                    IndependentStatus::Waiting,
                )
            }
            Ok(SampleOutcome::Unavailable) => {
                self.waiting_misses = self.waiting_misses.saturating_add(1);
                if self.waiting_misses < REATTACH_MISS_THRESHOLD {
                    return AttachedDecision::Return(
                        Reading::Present {
                            process: identity,
                            sample: None,
                        },
                        IndependentStatus::Waiting,
                    );
                }
                self.process = None;
                self.waiting_misses = 0;
                AttachedDecision::Detached
            }
            Err(_) => {
                self.process = None;
                self.waiting_misses = 0;
                AttachedDecision::Detached
            }
        }
    }

    fn read(&mut self, baseline: Option<&Baseline>) -> (Reading, IndependentStatus) {
        self.sync_baseline(baseline, Instant::now());
        if let Some(process) = &mut self.process {
            if !process.reader.is_active() {
                self.process = None;
                self.waiting_misses = 0;
            } else {
                let identity = process.reader.identity;
                let outcome =
                    process.sample(self.root.as_deref(), baseline, &mut self.metadata_cache);
                let expected_title = baseline.and_then(|item| item.title.as_deref());
                if let AttachedDecision::Return(reading, status) =
                    self.handle_attached_outcome(identity, outcome, expected_title)
                {
                    return (reading, status);
                }
            }
        }

        if Instant::now() < self.next_attach {
            if let Some(identity) = self.last_waiting {
                return (
                    Reading::Present {
                        process: identity,
                        sample: None,
                    },
                    IndependentStatus::Waiting,
                );
            }
            return (Reading::Absent, self.last_absent_status);
        }

        let Some(discovery) = discover_candidates(PROCESS_NAMES, MAXIMUM_CANDIDATES) else {
            self.last_waiting = None;
            self.no_process_misses = 0;
            self.last_absent_status = IndependentStatus::Unavailable;
            self.next_attach = Instant::now() + ATTACH_INTERVAL;
            return (Reading::Absent, IndependentStatus::Unavailable);
        };
        self.read_from_candidates(
            discovery.candidates,
            discovery.unreadable_pid,
            baseline,
            emit_diagnostic,
        )
    }

    fn next_no_process_delay(&mut self) -> Duration {
        let idx = usize::from(self.no_process_misses).min(NO_PROCESS_BACKOFFS.len() - 1);
        self.no_process_misses =
            (self.no_process_misses + 1).min(NO_PROCESS_BACKOFFS.len() as u8 - 1);
        NO_PROCESS_BACKOFFS[idx]
    }

    fn read_from_candidates(
        &mut self,
        candidates: Vec<ProcessReader>,
        unreadable_pid: Option<u32>,
        baseline: Option<&Baseline>,
        mut report: impl FnMut(&'static str, &'static str),
    ) -> (Reading, IndependentStatus) {
        if candidates.is_empty() {
            self.last_waiting = None;
            // 客户端没开是正常状态，不进入失败上报；仅在进程存在且映像无法核验时告警。
            if unreadable_pid.is_some() {
                if self.diagnostics.should_report("attach", Instant::now()) {
                    report("AF-MEDIA-102", "image_unverified");
                }
                self.no_process_misses = 0;
                self.last_absent_status = IndependentStatus::Unavailable;
                self.next_attach = Instant::now() + ATTACH_INTERVAL;
                return (Reading::Absent, IndependentStatus::Unavailable);
            }
            self.last_absent_status = IndependentStatus::NoProcess;
            self.next_attach = Instant::now() + self.next_no_process_delay();
            return (Reading::Absent, IndependentStatus::NoProcess);
        }
        self.no_process_misses = 0;

        let mut collected: Vec<(Attached, Sample)> = Vec::new();
        let mut waiting_identity: Option<crate::media::independent::ProcessIdentity> = None;
        for candidate in candidates {
            let Ok(mut attached) = Attached::open(candidate) else {
                continue;
            };
            match attached.sample(self.root.as_deref(), baseline, &mut self.metadata_cache) {
                Ok(SampleOutcome::Matched(sample)) => {
                    collected.push((attached, sample));
                    let titles: Vec<&str> = collected
                        .iter()
                        .map(|(_, item)| {
                            item.metadata
                                .as_ref()
                                .map_or("", |meta| meta.title.as_str())
                        })
                        .collect();
                    if collected.len() > 1 && select_candidate(&titles).is_none() {
                        break;
                    }
                }
                Ok(SampleOutcome::MetadataMismatch | SampleOutcome::Unavailable) => {
                    // 不把空闲/子进程固定到 self.process，避免播放开始后卡死在 CEF 子进程。
                    if waiting_identity.is_none() {
                        waiting_identity = Some(attached.reader.identity);
                    }
                }
                Err(_) => {}
            }
        }

        let titles: Vec<&str> = collected
            .iter()
            .map(|(_, item)| {
                item.metadata
                    .as_ref()
                    .map_or("", |meta| meta.title.as_str())
            })
            .collect();
        let Some(chosen) = select_candidate(&titles) else {
            if collected.is_empty() {
                if let Some(identity) = waiting_identity {
                    self.last_waiting = Some(identity);
                    self.next_attach = Instant::now() + ATTACH_INTERVAL;
                    return (
                        Reading::Present {
                            process: identity,
                            sample: None,
                        },
                        IndependentStatus::Waiting,
                    );
                }
                self.last_waiting = None;
                if self.diagnostics.should_report("attach", Instant::now()) {
                    report("AF-MEDIA-105", "attach_failed");
                }
            } else {
                self.last_waiting = None;
                if self.diagnostics.should_report("ambiguous", Instant::now()) {
                    report("AF-MEDIA-103", "ambiguous_candidates");
                }
            }
            self.last_absent_status = IndependentStatus::Unavailable;
            self.next_attach = Instant::now() + ATTACH_INTERVAL;
            return (Reading::Absent, IndependentStatus::Unavailable);
        };

        for stage in ["attach", "ambiguous"] {
            if self.diagnostics.take_recovery(stage) {
                tracing::info!(event = "AF-MEDIA-105", result = "recovered");
            }
        }
        let (attached, sample) = collected.swap_remove(chosen);
        let identity = attached.reader.identity;
        self.process = Some(attached);
        self.waiting_misses = 0;
        self.last_waiting = None;
        publish_or_wait(
            identity,
            sample,
            baseline.and_then(|item| item.title.as_deref()),
        )
    }
}

fn metadata_matches_baseline(metadata: &TrackMetadata, expected_title: Option<&str>) -> bool {
    !metadata.resolved_by_index
        || expected_title.is_some_and(|title| titles_match(title, &metadata.title))
}

fn publish_or_wait(
    identity: crate::media::independent::ProcessIdentity,
    sample: Sample,
    expected_title: Option<&str>,
) -> (Reading, IndependentStatus) {
    let has_metadata_title = sample.metadata.as_ref().is_some_and(|meta| {
        metadata_matches_baseline(meta, expected_title) && !meta.title.trim().is_empty()
    });
    if can_publish_timeline_only(has_metadata_title, expected_title) {
        (
            Reading::Present {
                process: identity,
                sample: Some(sample),
            },
            IndependentStatus::Available,
        )
    } else {
        (
            Reading::Present {
                process: identity,
                sample: None,
            },
            IndependentStatus::Waiting,
        )
    }
}

fn emit_diagnostic(event: &'static str, result: &'static str) {
    tracing::warn!(event, error_code = event, result);
}

/// 从候选中唯一选出播放进程：优先带元数据的进程（更能证明在播），都无元数据时要求恰好一个；其余均判歧义。
fn select_candidate(titles: &[&str]) -> Option<usize> {
    let mut with_metadata = titles
        .iter()
        .enumerate()
        .filter(|(_, title)| !title.trim().is_empty())
        .map(|(index, _)| index);
    match (with_metadata.next(), with_metadata.next()) {
        (Some(only), None) => Some(only),
        (Some(_), Some(_)) => None,
        (None, _) => (titles.len() == 1).then_some(0),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FileFingerprint {
    len: u64,
    modified: SystemTime,
}

impl FileFingerprint {
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct MetadataFilesFingerprint {
    playing_list: Option<FileFingerprint>,
    fm_play: Option<FileFingerprint>,
}

impl MetadataFilesFingerprint {
    fn of(root: &Path) -> Self {
        Self {
            playing_list: FileFingerprint::of(&root.join("playingList")),
            fm_play: FileFingerprint::of(&root.join("fmPlay")),
        }
    }
}

struct MetadataMiss {
    track_id: String,
    expected_title: Option<String>,
    fingerprint: MetadataFilesFingerprint,
    next_attempt: Instant,
    failures: u8,
}

#[derive(Default)]
struct MetadataCache {
    hit: Option<(String, TrackMetadata)>,
    miss: Option<MetadataMiss>,
}

impl MetadataCache {
    fn resolve(
        &mut self,
        root: Option<&Path>,
        id: &str,
        expected_title: Option<&str>,
    ) -> Option<TrackMetadata> {
        let root = root?;
        let fingerprint = MetadataFilesFingerprint::of(root);
        self.resolve_with(id, expected_title, fingerprint, Instant::now(), || {
            let list = fingerprint
                .playing_list
                .and_then(|_| read_metadata_file(&root.join("playingList")));
            resolve_track(list.as_deref(), None, id, expected_title).or_else(|| {
                let fm = fingerprint
                    .fm_play
                    .and_then(|_| read_metadata_file(&root.join("fmPlay")));
                resolve_track(None, fm.as_deref(), id, expected_title)
            })
        })
    }

    fn resolve_with(
        &mut self,
        id: &str,
        expected_title: Option<&str>,
        fingerprint: MetadataFilesFingerprint,
        now: Instant,
        load: impl FnOnce() -> Option<TrackMetadata>,
    ) -> Option<TrackMetadata> {
        if let Some((cached_id, metadata)) = &self.hit
            && cached_id == id
            && metadata_matches_baseline(metadata, expected_title)
        {
            return Some(metadata.clone());
        }
        let mut prev_failures = 0u8;
        if let Some(miss) = &self.miss
            && miss.track_id == id
            && miss.expected_title.as_deref() == expected_title
            && miss.fingerprint == fingerprint
        {
            if now < miss.next_attempt {
                return None;
            }
            prev_failures = miss.failures;
        }
        if let Some(metadata) = load() {
            self.hit = Some((id.to_owned(), metadata.clone()));
            self.miss = None;
            return Some(metadata);
        }
        let delay_idx = usize::from(prev_failures).min(METADATA_MISS_BACKOFFS.len() - 1);
        let next_attempt = now + METADATA_MISS_BACKOFFS[delay_idx];
        let failures = (prev_failures + 1).min(METADATA_MISS_BACKOFFS.len() as u8 - 1);
        self.miss = Some(MetadataMiss {
            track_id: id.to_owned(),
            expected_title: expected_title.map(str::to_owned),
            fingerprint,
            next_attempt,
            failures,
        });
        None
    }
}

struct Attached {
    reader: ProcessReader,
    layout: (usize, layout::Layout),
}

impl Attached {
    fn open(reader: ProcessReader) -> io::Result<Self> {
        let layout = locate_layout(&reader)
            .ok_or_else(|| io::Error::other("Unsupported NetEase playback layout"))?;
        Ok(Self { reader, layout })
    }

    fn sample(
        &mut self,
        root: Option<&Path>,
        baseline: Option<&Baseline>,
        metadata_cache: &mut MetadataCache,
    ) -> io::Result<SampleOutcome> {
        let expected_title = baseline.and_then(|item| item.title.as_deref());
        let Some(first) = self.sample_once(root, expected_title, metadata_cache)? else {
            return Ok(SampleOutcome::Unavailable);
        };
        std::thread::sleep(DOUBLE_READ_DELAY);
        if !self.reader.is_active() {
            return Err(invalid_sample());
        }
        let Some(second) = self.sample_once(root, expected_title, metadata_cache)? else {
            return Ok(SampleOutcome::Unavailable);
        };
        if !double_read_consistent(&first, &second) {
            return Ok(SampleOutcome::Unavailable);
        }
        if matches_expected_metadata(&second, baseline) {
            Ok(SampleOutcome::Matched(second))
        } else {
            Ok(SampleOutcome::MetadataMismatch)
        }
    }

    fn sample_once(
        &mut self,
        root: Option<&Path>,
        expected_title: Option<&str>,
        metadata_cache: &mut MetadataCache,
    ) -> io::Result<Option<Sample>> {
        let (base, layout) = self.layout;
        let player = base
            .checked_add(layout.player_rva)
            .ok_or_else(invalid_sample)?;
        let position_address = base
            .checked_add(layout.position_rva)
            .ok_or_else(invalid_sample)?;
        let player_data = self
            .reader
            .array::<0xb0>(player)
            .ok_or_else(invalid_sample)?;
        let (identity_pointer, status) = playback_state(&player_data[0x50..0x64]);
        if identity_pointer == 0 || !matches!(status, 1 | 2) {
            return Ok(None);
        }
        let Some(track_id) = self.song_id(identity_pointer) else {
            return Ok(None);
        };
        // 元数据解析失败不再丢弃整条读取：songId、进度、时长和播放状态独立校验，标题与歌手由合并层 SMTC 补齐。
        let metadata = metadata_cache.resolve(root, &track_id, expected_title);
        let memory_duration = f64::from_le_bytes(player_data[0xa8..0xb0].try_into().unwrap());
        let Some(duration_ms) = resolve_duration_ms(metadata.as_ref(), memory_duration) else {
            return Ok(None);
        };
        let position = f64::from_le_bytes(
            self.reader
                .array(position_address)
                .ok_or_else(invalid_sample)?,
        );
        let sampled_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
            .ok_or_else(invalid_sample)?;
        let Some(position_ms) = clamped_position_ms(position, duration_ms) else {
            return Ok(None);
        };
        Ok(Some(Sample {
            track_id,
            metadata,
            playing: status == 1,
            position_ms,
            duration_ms,
            sampled_at_unix_ms,
        }))
    }

    fn song_id(&self, audio_info: usize) -> Option<String> {
        let header = self
            .reader
            .array::<STD_STRING_HEADER_BYTES>(audio_info.checked_add(0x10)?)?;
        let length = usize::try_from(u64::from_le_bytes(header[16..24].try_into().ok()?)).ok()?;
        let capacity = usize::try_from(u64::from_le_bytes(header[24..32].try_into().ok()?)).ok()?;
        if length == 0 || length > MAX_SONG_ID_BYTES || capacity < length {
            return None;
        }
        let data = if length <= 15 {
            header[..length].to_vec()
        } else {
            self.reader.bytes(
                usize::try_from(u64::from_le_bytes(header[..8].try_into().ok()?)).ok()?,
                length,
            )?
        };
        let text = std::str::from_utf8(&data).ok()?;
        if text.contains('\0') {
            return None;
        }
        let identity = text
            .split_once('_')
            .filter(|(prefix, _)| !prefix.is_empty())
            .map_or(text, |(prefix, _)| prefix)
            .trim();
        (!identity.is_empty()
            && identity.len() <= MAX_IDENTITY_LEN
            && identity.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| identity.to_owned())
    }
}

fn resolve_duration_ms(metadata: Option<&TrackMetadata>, memory_duration: f64) -> Option<i64> {
    if memory_duration.is_finite()
        && memory_duration > 0.0
        && memory_duration < MAX_DURATION_SECONDS
    {
        let ms = (memory_duration * 1_000.0).round() as i64;
        if ms > 0 {
            return Some(ms);
        }
    }
    // 元数据里的时长仅属于同一 songId；新曲目未解析出元数据时不得沿用上一首时长。
    metadata
        .and_then(|meta| meta.duration_ms)
        .and_then(|ms| i64::try_from(ms).ok())
        .filter(|&ms| ms > 0 && ms <= 86_400_000)
}

enum LayoutCacheLookup {
    Hit(layout::Layout),
    MissCached,
    Scan,
}

#[derive(Default)]
struct LayoutCache {
    hit: Option<(PeBuildFingerprint, layout::Layout)>,
    miss: Option<(PeBuildFingerprint, Instant)>,
}

impl LayoutCache {
    const fn new() -> Self {
        Self {
            hit: None,
            miss: None,
        }
    }

    fn lookup(&self, fp: PeBuildFingerprint, now: Instant) -> LayoutCacheLookup {
        if let Some((cached_fp, layout)) = self.hit
            && cached_fp == fp
        {
            return LayoutCacheLookup::Hit(layout);
        }
        if let Some((missed_fp, missed_at)) = self.miss
            && missed_fp == fp
            && now.saturating_duration_since(missed_at) < LAYOUT_MISS_TTL
        {
            return LayoutCacheLookup::MissCached;
        }
        LayoutCacheLookup::Scan
    }

    fn record(&mut self, fp: PeBuildFingerprint, now: Instant, located: Option<layout::Layout>) {
        match located {
            Some(layout) => {
                self.hit = Some((fp, layout));
                self.miss = None;
            }
            None => {
                if self.hit.is_some_and(|(cached_fp, _)| cached_fp != fp) {
                    self.hit = None;
                }
                self.miss = Some((fp, now));
            }
        }
    }

    #[cfg(test)]
    fn resolve_with(
        &mut self,
        fp: PeBuildFingerprint,
        now: Instant,
        scan: impl FnOnce() -> Option<layout::Layout>,
    ) -> Option<layout::Layout> {
        match self.lookup(fp, now) {
            LayoutCacheLookup::Hit(layout) => Some(layout),
            LayoutCacheLookup::MissCached => None,
            LayoutCacheLookup::Scan => {
                let located = scan();
                self.record(fp, now, located);
                located
            }
        }
    }
}

fn locate_layout(reader: &ProcessReader) -> Option<(usize, layout::Layout)> {
    static CACHE: std::sync::Mutex<LayoutCache> = std::sync::Mutex::new(LayoutCache::new());
    let module = reader
        .modules()?
        .into_iter()
        .find(|module| module.name.eq_ignore_ascii_case("cloudmusic.dll"))?;
    let loaded = PeBuildFingerprint::from_process(reader, module.base);
    // 正在更新替换磁盘模块时拒绝附加，避免按旧构建偏移误读。
    if let (Some(loaded_fp), Some(installed)) =
        (loaded, PeBuildFingerprint::from_file(&module.path))
        && loaded_fp != installed
    {
        return None;
    }
    let now = Instant::now();
    if let Some(fp) = loaded
        && let Ok(guard) = CACHE.lock()
    {
        match guard.lookup(fp, now) {
            LayoutCacheLookup::Hit(layout) => return Some((module.base, layout)),
            LayoutCacheLookup::MissCached => return None,
            LayoutCacheLookup::Scan => {}
        }
    }
    let headers = reader.bytes(module.base, module.len.min(HEADER_READ_BYTES))?;
    let text = layout::text_section(&headers, module.len)?;
    let bytes = reader.bytes(module.address(text.start, text.len())?, text.len())?;
    let located = layout::locate(&bytes, text.start, module.len);
    if let Some(fp) = loaded
        && let Ok(mut guard) = CACHE.lock()
    {
        guard.record(fp, Instant::now(), located);
    }
    located.map(|layout| (module.base, layout))
}

fn double_read_consistent(first: &Sample, second: &Sample) -> bool {
    first.track_id == second.track_id
        && (first.duration_ms - second.duration_ms).abs() <= 1_000
        && (first.position_ms - second.position_ms).abs() <= 300
        && first.playing == second.playing
}

/// 校验内存读数与 SMTC 报告是否指向同一曲目；无元数据（专区漫游）时仅比较时长，不丢弃时间轴。
fn matches_expected_metadata(sample: &Sample, baseline: Option<&Baseline>) -> bool {
    if let Some(metadata) = sample.metadata.as_ref()
        && !metadata_matches_baseline(metadata, baseline.and_then(|item| item.title.as_deref()))
    {
        return false;
    }
    let Some(baseline) = baseline else {
        return true;
    };
    if let Some(metadata) = sample
        .metadata
        .as_ref()
        .filter(|meta| !meta.title.trim().is_empty())
    {
        if let Some(expected_title) = baseline
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            && !titles_match(expected_title, &metadata.title)
        {
            return false;
        }
        if let Some(expected_artist) = baseline
            .artist
            .as_deref()
            .filter(|artist| !artist.trim().is_empty())
            && !artists_overlap(expected_artist, &metadata.artists)
        {
            return false;
        }
    }
    baseline
        .duration_ms
        .filter(|&duration| duration > 0)
        .is_none_or(|expected| (sample.duration_ms - expected).abs() <= 2_000)
}

fn read_metadata_file(path: &Path) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    let len = metadata.len();
    if !metadata.is_file() || len > MAX_METADATA_BYTES as u64 {
        return None;
    }
    let size = usize::try_from(len).ok()?;
    let mut data = vec![0u8; size];
    file.read_exact(&mut data).ok()?;
    let mut extra = [0u8; 1];
    loop {
        match file.read(&mut extra) {
            Ok(0) => return Some(data),
            Ok(_) => return None,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
}

fn playback_state(bytes: &[u8]) -> (usize, u32) {
    let address = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let status = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
    (usize::try_from(address).unwrap_or_default(), status)
}

fn clamped_position_ms(position: f64, duration_ms: i64) -> Option<i64> {
    if !position.is_finite() || duration_ms <= 0 || duration_ms > 86_400_000 {
        return None;
    }
    let duration_sec = duration_ms as f64 / 1_000.0;
    if position < 0.0 || position > duration_sec + 2.0 {
        return None;
    }
    Some((position * 1_000.0).round().clamp(0.0, duration_ms as f64) as i64)
}

fn invalid_sample() -> io::Error {
    io::Error::other("Invalid NetEase playback sample")
}

#[cfg(test)]
mod tests {
    use af_media::netease::MetadataOrigin;

    use super::*;

    fn test_sample(with_metadata: bool) -> Sample {
        Sample {
            track_id: "1234567".into(),
            metadata: with_metadata.then(|| TrackMetadata {
                origin: MetadataOrigin::PlayingList,
                title: "测试曲目".into(),
                artists: "测试歌手".into(),
                album: "测试专辑".into(),
                cover: String::new(),
                resolved_by_index: false,
                duration_ms: Some(200_000),
            }),
            playing: true,
            position_ms: 42_000,
            duration_ms: 200_000,
            sampled_at_unix_ms: 1_000,
        }
    }

    #[test]
    fn reads_controlled_playback_sample_and_falls_back_on_missing_metadata() {
        let mut page = vec![0_u8; 512];
        let base = page.as_ptr() as usize;
        let audio_info = base + 0x100;
        page[0x50..0x58].copy_from_slice(&(audio_info as u64).to_le_bytes());
        page[0x60..0x64].copy_from_slice(&1_u32.to_le_bytes());
        page[0xa8..0xb0].copy_from_slice(&180.0_f64.to_le_bytes());
        page[0xc0..0xc8].copy_from_slice(&12.25_f64.to_le_bytes());
        page[0x110..0x117].copy_from_slice(b"123_fm\0");
        page[0x120..0x128].copy_from_slice(&6_u64.to_le_bytes());
        page[0x128..0x130].copy_from_slice(&15_u64.to_le_bytes());

        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("fmPlay"),
            r#"{"currentIndex":0,"queue":[{"id":"123","name":"Synthetic FM","artists":[{"name":"Artist"}]}]}"#,
        )
        .unwrap();
        let executable = std::env::current_exe().unwrap();
        let name = executable.file_name().unwrap().to_str().unwrap();
        let mut metadata_cache = MetadataCache::default();
        let mut reader = Attached {
            reader: ProcessReader::open(std::process::id(), &[name]).unwrap(),
            layout: (
                base,
                layout::Layout {
                    player_rva: 0,
                    position_rva: 0xc0,
                },
            ),
        };
        let SampleOutcome::Matched(sample) = reader
            .sample(Some(directory.path()), None, &mut metadata_cache)
            .unwrap()
        else {
            panic!("expected matched playback sample");
        };
        assert_eq!(sample.track_id, "123");
        let meta = sample.metadata.unwrap();
        assert_eq!(meta.origin, MetadataOrigin::PrivateFm);
        assert_eq!(meta.title, "Synthetic FM");
        assert!(sample.playing);
        assert_eq!((sample.position_ms, sample.duration_ms), (12_250, 180_000));
        assert!(sample.sampled_at_unix_ms > 0);

        let mismatch_baseline = Baseline {
            title: Some("Different Track".into()),
            artist: Some("Artist".into()),
            duration_ms: Some(180_000),
        };
        assert!(matches!(
            reader
                .sample(
                    Some(directory.path()),
                    Some(&mismatch_baseline),
                    &mut metadata_cache,
                )
                .unwrap(),
            SampleOutcome::MetadataMismatch
        ));

        // 专区漫游切歌到新 songId（文件暂无记录）时，不丢弃时间轴，也不沿用上一首元数据时长。
        page[0xa8..0xb0].copy_from_slice(&0.0_f64.to_le_bytes());
        page[0x110..0x117].copy_from_slice(b"456_fm\0");
        assert!(
            reader
                .sample_once(Some(directory.path()), None, &mut metadata_cache)
                .unwrap()
                .is_none()
        );
        page[0xa8..0xb0].copy_from_slice(&210.0_f64.to_le_bytes());
        let roaming = reader
            .sample_once(Some(directory.path()), None, &mut metadata_cache)
            .unwrap()
            .unwrap();
        assert_eq!(roaming.track_id, "456");
        assert!(roaming.metadata.is_none());
        assert_eq!(
            (roaming.position_ms, roaming.duration_ms),
            (12_250, 210_000)
        );

        // capacity < length 或非纯数字 songId 必须拒绝。
        page[0x128..0x130].copy_from_slice(&3_u64.to_le_bytes());
        assert!(reader.song_id(audio_info).is_none());
        page[0x128..0x130].copy_from_slice(&15_u64.to_le_bytes());
        page[0x110..0x117].copy_from_slice(b"abc_fm\0");
        assert!(reader.song_id(audio_info).is_none());
        drop(page);
    }

    #[test]
    fn matches_expected_metadata_allows_roaming_and_rejects_mismatches() {
        let roaming = test_sample(false);
        assert!(matches_expected_metadata(
            &roaming,
            Some(&Baseline {
                title: Some("SMTC 标题".into()),
                artist: Some("SMTC 歌手".into()),
                duration_ms: None,
            })
        ));
        assert!(!matches_expected_metadata(
            &roaming,
            Some(&Baseline {
                title: Some("SMTC 标题".into()),
                artist: None,
                duration_ms: Some(300_000),
            })
        ));
        assert!(matches_expected_metadata(
            &roaming,
            Some(&Baseline {
                title: Some("SMTC 标题".into()),
                artist: None,
                duration_ms: Some(201_000),
            })
        ));

        let full = test_sample(true);
        assert!(!matches_expected_metadata(
            &full,
            Some(&Baseline {
                title: Some("另一首".into()),
                artist: Some("测试歌手".into()),
                duration_ms: None,
            })
        ));
        assert!(!matches_expected_metadata(
            &full,
            Some(&Baseline {
                title: Some("测试曲目".into()),
                artist: Some("另一人".into()),
                duration_ms: None,
            })
        ));
        assert!(matches_expected_metadata(
            &full,
            Some(&Baseline {
                title: Some("测试曲目".into()),
                artist: Some("测试歌手".into()),
                duration_ms: None,
            })
        ));
    }

    #[test]
    fn candidate_selection_prefers_metadata_and_rejects_ambiguity() {
        assert_eq!(select_candidate(&["曲目"]), Some(0));
        assert_eq!(select_candidate(&["", "曲目"]), Some(1));
        assert_eq!(select_candidate(&["曲目 A", "曲目 B"]), None);
        assert_eq!(select_candidate(&["", ""]), None);
        assert_eq!(select_candidate(&[""]), Some(0));
        assert_eq!(select_candidate(&[]), None);
    }

    #[test]
    fn no_process_is_silent_while_unverified_image_warns_once_per_cooldown() {
        let now = Instant::now();
        let mut reader = Reader {
            process: None,
            root: None,
            next_attach: now,
            last_baseline_digest: None,
            no_process_misses: 0,
            waiting_misses: 0,
            last_waiting: None,
            last_absent_status: IndependentStatus::Unavailable,
            metadata_cache: MetadataCache::default(),
            diagnostics: DiagnosticGate::default(),
        };
        let mut logged = Vec::new();
        let (reading, status) =
            reader.read_from_candidates(Vec::new(), None, None, |event, result| {
                logged.push((event, result))
            });
        assert!(matches!(reading, Reading::Absent));
        assert_eq!(status, IndependentStatus::NoProcess);
        assert!(reader.next_attach > now);
        assert!(logged.is_empty());

        // 退避期内再次调用 read 不扫进程快照，且保留 NoProcess 状态。
        let (backoff_reading, backoff_status) = reader.read(None);
        assert!(matches!(backoff_reading, Reading::Absent));
        assert_eq!(backoff_status, IndependentStatus::NoProcess);

        let before_unverified = Instant::now();
        let (reading, status) =
            reader.read_from_candidates(Vec::new(), Some(42), None, |event, result| {
                logged.push((event, result))
            });
        assert!(matches!(reading, Reading::Absent));
        assert_eq!(status, IndependentStatus::Unavailable);
        assert!(reader.next_attach > before_unverified);
        assert_eq!(logged, vec![("AF-MEDIA-102", "image_unverified")]);

        let (backoff_reading, backoff_status) = reader.read(None);
        assert!(matches!(backoff_reading, Reading::Absent));
        assert_eq!(backoff_status, IndependentStatus::Unavailable);

        // 冷却窗口内重复发现不可核验进程不得刷日志。
        let (_, _) = reader.read_from_candidates(Vec::new(), Some(42), None, |event, result| {
            logged.push((event, result))
        });
        assert_eq!(logged.len(), 1);
    }

    #[test]
    fn double_read_consistent_checks_track_duration_position_and_play_state() {
        let a = test_sample(true);
        let mut b = test_sample(true);
        b.position_ms += 100;
        assert!(double_read_consistent(&a, &b));
        b.position_ms += 300;
        assert!(!double_read_consistent(&a, &b));
    }

    #[test]
    fn no_process_backoff_escalates_and_resets_on_unverified_image() {
        let mut reader = Reader {
            process: None,
            root: None,
            next_attach: Instant::now(),
            last_baseline_digest: None,
            no_process_misses: 0,
            waiting_misses: 0,
            last_waiting: None,
            last_absent_status: IndependentStatus::NoProcess,
            metadata_cache: MetadataCache::default(),
            diagnostics: DiagnosticGate::default(),
        };
        assert_eq!(reader.next_no_process_delay(), Duration::from_secs(1));
        assert_eq!(reader.next_no_process_delay(), Duration::from_secs(3));
        assert_eq!(reader.next_no_process_delay(), Duration::from_secs(5));
        assert_eq!(reader.next_no_process_delay(), Duration::from_secs(5));

        let (_, status) = reader.read_from_candidates(Vec::new(), Some(42), None, |_, _| {});
        assert_eq!(status, IndependentStatus::Unavailable);
        assert_eq!(reader.no_process_misses, 0);
    }

    #[test]
    fn metadata_cache_backs_off_on_same_fingerprint_and_resets_on_change() {
        let t0 = UNIX_EPOCH + Duration::from_secs(100);
        let fp1 = MetadataFilesFingerprint {
            playing_list: Some(FileFingerprint {
                len: 100,
                modified: t0,
            }),
            fm_play: None,
        };
        let fp2 = MetadataFilesFingerprint {
            playing_list: Some(FileFingerprint {
                len: 120,
                modified: t0 + Duration::from_secs(1),
            }),
            fm_play: None,
        };
        let mut cache = MetadataCache::default();
        let mut calls = 0usize;
        let now = Instant::now();

        assert!(
            cache
                .resolve_with("1", Some("A"), fp1, now, || {
                    calls += 1;
                    None
                })
                .is_none()
        );
        assert_eq!(calls, 1);

        // 同一指纹 1s 内不重读。
        assert!(
            cache
                .resolve_with(
                    "1",
                    Some("A"),
                    fp1,
                    now + Duration::from_millis(500),
                    || {
                        calls += 1;
                        None
                    }
                )
                .is_none()
        );
        assert_eq!(calls, 1);

        // 1s 后重试并进入 5s 退避。
        let t1 = now + Duration::from_secs(1);
        assert!(
            cache
                .resolve_with("1", Some("A"), fp1, t1, || {
                    calls += 1;
                    None
                })
                .is_none()
        );
        assert_eq!(calls, 2);
        assert!(
            cache
                .resolve_with("1", Some("A"), fp1, t1 + Duration::from_secs(4), || {
                    calls += 1;
                    None
                })
                .is_none()
        );
        assert_eq!(calls, 2);

        // 5s 后重试并进入 30s 退避。
        let t2 = t1 + Duration::from_secs(5);
        assert!(
            cache
                .resolve_with("1", Some("A"), fp1, t2, || {
                    calls += 1;
                    None
                })
                .is_none()
        );
        assert_eq!(calls, 3);
        assert!(
            cache
                .resolve_with("1", Some("A"), fp1, t2 + Duration::from_secs(29), || {
                    calls += 1;
                    None
                })
                .is_none()
        );
        assert_eq!(calls, 3);

        // 文件指纹变化立即重置并重读。
        let sample_meta = TrackMetadata {
            origin: MetadataOrigin::PlayingList,
            title: "Song A".into(),
            artists: "Artist".into(),
            album: String::new(),
            cover: String::new(),
            resolved_by_index: false,
            duration_ms: Some(180_000),
        };
        let resolved = cache
            .resolve_with("1", Some("A"), fp2, t2 + Duration::from_secs(1), || {
                calls += 1;
                Some(sample_meta.clone())
            })
            .unwrap();
        assert_eq!(resolved, sample_meta);
        assert_eq!(calls, 4);

        // 切歌立即忽略旧 miss 退避。
        assert!(
            cache
                .resolve_with("2", Some("B"), fp2, t2 + Duration::from_secs(1), || {
                    calls += 1;
                    None
                })
                .is_none()
        );
        assert_eq!(calls, 5);
    }

    #[test]
    fn layout_cache_keeps_hits_retries_misses_after_ttl_and_invalidates_on_fingerprint_change() {
        let fp1 = PeBuildFingerprint {
            time_date_stamp: 100,
            size_of_image: 0x1000,
        };
        let fp2 = PeBuildFingerprint {
            time_date_stamp: 200,
            size_of_image: 0x2000,
        };
        let fp3 = PeBuildFingerprint {
            time_date_stamp: 300,
            size_of_image: 0x3000,
        };
        let layout1 = layout::Layout {
            player_rva: 0x10,
            position_rva: 0x20,
        };
        let layout2 = layout::Layout {
            player_rva: 0x30,
            position_rva: 0x40,
        };
        let mut cache = LayoutCache::default();
        let mut scans = 0usize;
        let t0 = Instant::now();

        // 首次失败进入短 TTL，TTL 内跳过重复扫描。
        assert!(
            cache
                .resolve_with(fp1, t0, || {
                    scans += 1;
                    None
                })
                .is_none()
        );
        assert_eq!(scans, 1);
        assert!(
            cache
                .resolve_with(fp1, t0 + Duration::from_secs(14), || {
                    scans += 1;
                    Some(layout1)
                })
                .is_none()
        );
        assert_eq!(scans, 1);

        // TTL 到期后重新扫描并永久缓存命中结果。
        let hit = cache
            .resolve_with(fp1, t0 + LAYOUT_MISS_TTL, || {
                scans += 1;
                Some(layout1)
            })
            .unwrap();
        assert_eq!((hit.player_rva, hit.position_rva), (0x10, 0x20));
        assert_eq!(scans, 2);

        let cached_hit = cache
            .resolve_with(fp1, t0 + Duration::from_secs(3_600), || {
                scans += 1;
                None
            })
            .unwrap();
        assert_eq!(
            (cached_hit.player_rva, cached_hit.position_rva),
            (0x10, 0x20)
        );
        assert_eq!(scans, 2);

        // PE 指纹变化立即失效命中与失败缓存。
        let t_fp2 = t0 + Duration::from_secs(3_601);
        assert!(
            cache
                .resolve_with(fp2, t_fp2, || {
                    scans += 1;
                    None
                })
                .is_none()
        );
        assert_eq!(scans, 3);

        let hit_fp3 = cache
            .resolve_with(fp3, t_fp2 + Duration::from_secs(1), || {
                scans += 1;
                Some(layout2)
            })
            .unwrap();
        assert_eq!((hit_fp3.player_rva, hit_fp3.position_rva), (0x30, 0x40));
        assert_eq!(scans, 4);
    }

    #[test]
    fn resolved_by_index_requires_matching_smtc_baseline_in_publish_and_validation() {
        let identity = crate::media::independent::ProcessIdentity {
            pid: 9,
            created_at_100ns: 99,
        };
        let mut indexed = test_sample(true);
        indexed.metadata.as_mut().unwrap().resolved_by_index = true;

        assert!(!metadata_matches_baseline(
            indexed.metadata.as_ref().unwrap(),
            None
        ));
        assert!(!metadata_matches_baseline(
            indexed.metadata.as_ref().unwrap(),
            Some("另一首")
        ));
        assert!(metadata_matches_baseline(
            indexed.metadata.as_ref().unwrap(),
            Some("测试曲目 (Live)")
        ));

        // 索引兜底元数据在无 SMTC 或标题不匹配时不得通过校验或上报 Available。
        assert!(!matches_expected_metadata(&indexed, None));
        assert!(!matches_expected_metadata(
            &indexed,
            Some(&Baseline {
                title: Some("另一首".into()),
                artist: Some("测试歌手".into()),
                duration_ms: None,
            })
        ));
        assert!(matches_expected_metadata(
            &indexed,
            Some(&Baseline {
                title: Some("测试曲目".into()),
                artist: Some("测试歌手".into()),
                duration_ms: None,
            })
        ));

        let (waiting_reading, waiting_status) = publish_or_wait(identity, test_sample(true), None);
        assert_eq!(waiting_status, IndependentStatus::Available);
        assert!(matches!(
            waiting_reading,
            Reading::Present {
                sample: Some(_),
                ..
            }
        ));

        let (indexed_wait_reading, indexed_wait_status) = publish_or_wait(identity, indexed, None);
        assert_eq!(indexed_wait_status, IndependentStatus::Waiting);
        assert!(matches!(
            indexed_wait_reading,
            Reading::Present { sample: None, .. }
        ));

        let mut indexed_match = test_sample(true);
        indexed_match.metadata.as_mut().unwrap().resolved_by_index = true;
        let (indexed_ok_reading, indexed_ok_status) =
            publish_or_wait(identity, indexed_match, Some("测试曲目"));
        assert_eq!(indexed_ok_status, IndependentStatus::Available);
        assert!(matches!(
            indexed_ok_reading,
            Reading::Present {
                sample: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn baseline_change_resets_next_attach_immediately() {
        let t0 = Instant::now();
        let future = t0 + Duration::from_secs(5);
        let mut reader = Reader {
            process: None,
            root: None,
            next_attach: future,
            last_baseline_digest: None,
            no_process_misses: 2,
            waiting_misses: 0,
            last_waiting: None,
            last_absent_status: IndependentStatus::NoProcess,
            metadata_cache: MetadataCache::default(),
            diagnostics: DiagnosticGate::default(),
        };

        // 相同 baseline（None -> None）保持原退避时间。
        assert!(!reader.sync_baseline(None, t0));
        assert_eq!(reader.next_attach, future);

        // baseline 首次出现立即复位 next_attach。
        let song_a = Baseline {
            title: Some("曲目 A".into()),
            artist: Some("歌手 A".into()),
            duration_ms: Some(180_000),
        };
        let t1 = t0 + Duration::from_millis(100);
        assert!(reader.sync_baseline(Some(&song_a), t1));
        assert_eq!(reader.next_attach, t1);

        // 相同 baseline 再次轮询不覆盖新的退避时间。
        let future_2 = t1 + Duration::from_secs(3);
        reader.next_attach = future_2;
        assert!(!reader.sync_baseline(Some(&song_a), t1 + Duration::from_millis(100)));
        assert_eq!(reader.next_attach, future_2);

        // 切歌导致 baseline 摘要变更，立即复位 next_attach。
        let song_b = Baseline {
            title: Some("曲目 B".into()),
            artist: Some("歌手 A".into()),
            duration_ms: Some(180_000),
        };
        let t2 = t1 + Duration::from_millis(200);
        assert!(reader.sync_baseline(Some(&song_b), t2));
        assert_eq!(reader.next_attach, t2);

        // baseline 清空（Some -> None）同样触发复位。
        let future_3 = t2 + Duration::from_secs(5);
        reader.next_attach = future_3;
        let t3 = t2 + Duration::from_millis(100);
        assert!(reader.sync_baseline(None, t3));
        assert_eq!(reader.next_attach, t3);
    }

    #[test]
    fn metadata_mismatch_does_not_accumulate_detach_misses_while_unavailable_and_err_do() {
        let executable = std::env::current_exe().unwrap();
        let name = executable.file_name().unwrap().to_str().unwrap();
        let make_attached = || Attached {
            reader: ProcessReader::open(std::process::id(), &[name]).unwrap(),
            layout: (
                0,
                layout::Layout {
                    player_rva: 0,
                    position_rva: 0,
                },
            ),
        };
        let attached = make_attached();
        let identity = attached.reader.identity;
        let mut reader = Reader {
            process: Some(attached),
            root: None,
            next_attach: Instant::now(),
            last_baseline_digest: None,
            no_process_misses: 0,
            waiting_misses: 0,
            last_waiting: None,
            last_absent_status: IndependentStatus::NoProcess,
            metadata_cache: MetadataCache::default(),
            diagnostics: DiagnosticGate::default(),
        };

        // 连续超过 REATTACH_MISS_THRESHOLD 次元数据失配，不累计脱钩计数也不 detach。
        for _ in 0..(REATTACH_MISS_THRESHOLD + 5) {
            let decision = reader.handle_attached_outcome(
                identity,
                Ok(SampleOutcome::MetadataMismatch),
                Some("另一首"),
            );
            assert!(matches!(
                decision,
                AttachedDecision::Return(
                    Reading::Present {
                        process,
                        sample: None,
                    },
                    IndependentStatus::Waiting,
                ) if process == identity
            ));
            assert_eq!(reader.waiting_misses, 0);
            assert!(reader.process.is_some());
        }

        // Unavailable 正常累计；穿插 MetadataMismatch 不增加计数。
        for expected in 1..=2 {
            let decision =
                reader.handle_attached_outcome(identity, Ok(SampleOutcome::Unavailable), None);
            assert!(matches!(
                decision,
                AttachedDecision::Return(_, IndependentStatus::Waiting)
            ));
            assert_eq!(reader.waiting_misses, expected);
            assert!(reader.process.is_some());
        }
        let mismatch =
            reader.handle_attached_outcome(identity, Ok(SampleOutcome::MetadataMismatch), None);
        assert!(matches!(
            mismatch,
            AttachedDecision::Return(_, IndependentStatus::Waiting)
        ));
        assert_eq!(reader.waiting_misses, 2);
        assert!(reader.process.is_some());

        // 达到阈值后正常脱钩。
        for _ in 2..(REATTACH_MISS_THRESHOLD - 1) {
            let decision =
                reader.handle_attached_outcome(identity, Ok(SampleOutcome::Unavailable), None);
            assert!(matches!(
                decision,
                AttachedDecision::Return(_, IndependentStatus::Waiting)
            ));
            assert!(reader.process.is_some());
        }
        let detached =
            reader.handle_attached_outcome(identity, Ok(SampleOutcome::Unavailable), None);
        assert!(matches!(detached, AttachedDecision::Detached));
        assert!(reader.process.is_none());
        assert_eq!(reader.waiting_misses, 0);

        // 真实读取错误/句柄失效立即脱钩。
        reader.process = Some(make_attached());
        let err_detached = reader.handle_attached_outcome(identity, Err(invalid_sample()), None);
        assert!(matches!(err_detached, AttachedDecision::Detached));
        assert!(reader.process.is_none());
        assert_eq!(reader.waiting_misses, 0);
    }
}
