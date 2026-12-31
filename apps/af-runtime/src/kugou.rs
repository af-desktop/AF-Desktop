//! 酷狗只读播放适配器：PE 构建指纹校验、双读一致性校验与私有内存时长兜底。

#[cfg(target_arch = "x86_64")]
use std::collections::HashMap;
#[cfg(target_arch = "x86_64")]
use std::fs::File;
#[cfg(any(target_arch = "x86_64", test))]
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
#[cfg(target_arch = "x86_64")]
use std::path::PathBuf;
#[cfg(target_arch = "x86_64")]
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use af_contract::media::{IndependentStatus, Timeline};
use af_media::kugou::parse_caption;
#[cfg(target_arch = "x86_64")]
use af_media::kugou_sig::KuGouModuleLayout;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_PRIVATE, PAGE_GUARD};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowTextW,
    GetWindowThreadProcessId, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::media::independent::{BackingSession, DiagnosticGate, ProcessIdentity};
use crate::media::kugou::{Metadata, Reading, Sample};
use crate::media_worker;
use crate::process_reader::{Module, PeBuildFingerprint, ProcessReader, process_ids};

const PROCESS_NAMES: &[&str] = &["KuGou.exe", "KuGouMusic.exe"];
const ATTACH_INTERVAL: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const DOUBLE_READ_DELAY: Duration = Duration::from_millis(20);
const CAPTION_SUFFIX: &str = " - 酷狗音乐";

const PROBE_CHUNK_BYTES: usize = 1024 * 1024;
const PROBE_OVERLAP_BYTES: usize = 8 * 1024;
const PROBE_PARSE_BYTES: usize = 8 * 1024;
const PROBE_MAX_SCAN_BYTES: usize = 128 * 1024 * 1024;
const PROBE_MAX_SCAN_TIME: Duration = Duration::from_millis(1_500);
const PROBE_FIRST_RETRY: Duration = Duration::from_secs(5);
const PROBE_LATER_RETRY: Duration = Duration::from_secs(30);
const QUARTZ_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(10),
    Duration::from_secs(30),
];
const DURATION_MARKER: &[u8] = b"\"duration\":";
#[cfg(target_arch = "x86_64")]
const MIN_SIG_MODULE_BYTES: u64 = 1;
#[cfg(target_arch = "x86_64")]
const MAX_SIG_MODULE_BYTES: u64 = 64 * 1024 * 1024;
#[cfg(target_arch = "x86_64")]
const SIG_CACHE_MAX_ENTRIES: usize = 8;
#[cfg(target_arch = "x86_64")]
const MAX_SIG_CAPTION_BYTES: usize = 2048;
#[cfg(any(target_arch = "x86_64", test))]
const MAX_TIMELINE_MS: i64 = 86_400_000;

#[derive(Clone)]
pub(super) struct Baseline {
    pub backing: BackingSession,
    pub title: String,
    pub artist: String,
}

pub(super) struct Update {
    pub reading: Reading,
    pub status: IndependentStatus,
    pub completed_at: Instant,
}

pub(super) type Worker = media_worker::Worker<Option<Baseline>, Update>;

pub(super) fn start() -> Worker {
    let mut attached: Option<AdapterMode> = None;
    let mut next_attach = Instant::now();
    let mut last_status = IndependentStatus::Pending;
    let mut diagnostics = DiagnosticGate::default();
    let mut metadata_probe = MetadataProbe::new();
    Worker::start(None, POLL_INTERVAL, move |baseline: &Option<Baseline>| {
        if attached.as_ref().is_some_and(|player| !player.is_active()) {
            attached = None;
            next_attach = Instant::now();
        }
        if attached.is_none() && Instant::now() >= next_attach {
            next_attach = Instant::now() + ATTACH_INTERVAL;
            let (player, status) = attach(&mut diagnostics, &mut metadata_probe);
            attached = player;
            last_status = status;
        }
        let Some(player) = &mut attached else {
            return Update {
                reading: Reading::Absent,
                status: last_status,
                completed_at: Instant::now(),
            };
        };
        let sample = player.sample(baseline.as_ref(), &mut metadata_probe);
        if sample.is_none() && player.should_detach_on_empty() {
            attached = None;
            next_attach = Instant::now() + ATTACH_INTERVAL;
            last_status = IndependentStatus::Unavailable;
            return Update {
                reading: Reading::Absent,
                status: last_status,
                completed_at: Instant::now(),
            };
        }
        let process = player.identity();
        last_status = if sample.is_some() {
            IndependentStatus::Available
        } else {
            IndependentStatus::Waiting
        };
        Update {
            reading: Reading::Present { process, sample },
            status: last_status,
            completed_at: Instant::now(),
        }
    })
}

fn attach(
    diagnostics: &mut DiagnosticGate,
    metadata_probe: &mut MetadataProbe,
) -> (Option<AdapterMode>, IndependentStatus) {
    let Some(pids) = process_ids(PROCESS_NAMES) else {
        return (None, IndependentStatus::Unavailable);
    };
    if pids.is_empty() {
        return (None, IndependentStatus::NoProcess);
    }
    let mut saw_unknown_build = false;
    let player = pids
        .into_iter()
        .find_map(|pid| match AdapterMode::open(pid, metadata_probe) {
            Ok(player) => Some(player),
            Err(OpenFailure::UnknownBuild) => {
                saw_unknown_build = true;
                None
            }
            Err(OpenFailure::Other) => None,
        });
    if player.is_some() {
        if diagnostics.take_recovery("unknown_build") {
            tracing::info!(event = "AF-MEDIA-104", result = "recovered");
        }
        (player, IndependentStatus::Waiting)
    } else {
        if saw_unknown_build && diagnostics.should_report("unknown_build", Instant::now()) {
            tracing::warn!(
                event = "AF-MEDIA-104",
                error_code = "AF-MEDIA-104",
                result = "unknown_build"
            );
        }
        (None, IndependentStatus::Unavailable)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Layout {
    position: usize,
    duration: usize,
    duration_chain: &'static [usize],
    graph: usize,
    duration_ms_per_unit: i64,
}

type Version = (u16, u16, u16, u16);

struct BuildProfile {
    layout: Layout,
    player_fingerprint: Option<PeBuildFingerprint>,
    duration_fingerprint: Option<PeBuildFingerprint>,
    legacy_player_version: Version,
    legacy_duration_version: Version,
}

const LEGACY_LAYOUT: Layout = Layout {
    position: 0x3929d8,
    duration: 0x023c9b68,
    duration_chain: &[0x70, 0x30, 0, 0x24],
    graph: 0x3936a8,
    duration_ms_per_unit: 1000,
};

const PROFILES: &[BuildProfile] = &[
    // Latest28046
    BuildProfile {
        layout: Layout {
            position: 0x3949f8,
            duration: 0x0245_7698,
            duration_chain: &[0x30, 0x118],
            graph: 0x3956c8,
            duration_ms_per_unit: 1,
        },
        player_fingerprint: Some(PeBuildFingerprint {
            time_date_stamp: 0x6AC9_EC86,
            size_of_image: 4_587_520,
        }),
        duration_fingerprint: Some(PeBuildFingerprint {
            time_date_stamp: 0x6B11_3F64,
            size_of_image: 39_997_440,
        }),
        legacy_player_version: (1, 2, 0, 523),
        legacy_duration_version: (20, 1, 71, 28046),
    },
    BuildProfile {
        layout: Layout {
            position: 0x3949f8,
            duration: 0x0243_63d8,
            duration_chain: &[0x30, 0x118],
            graph: 0x3956c8,
            duration_ms_per_unit: 1,
        },
        player_fingerprint: Some(PeBuildFingerprint {
            time_date_stamp: 0x6AC9_EC86,
            size_of_image: 4_587_520,
        }),
        duration_fingerprint: Some(PeBuildFingerprint {
            time_date_stamp: 0x6AE2_B74C,
            size_of_image: 39_858_176,
        }),
        legacy_player_version: (1, 2, 0, 523),
        legacy_duration_version: (20, 1, 61, 28014),
    },
    BuildProfile {
        layout: Layout {
            duration: 0x023c7b68,
            ..LEGACY_LAYOUT
        },
        player_fingerprint: None,
        duration_fingerprint: None,
        legacy_player_version: (1, 2, 0, 519),
        legacy_duration_version: (20, 1, 51, 27974),
    },
    BuildProfile {
        layout: LEGACY_LAYOUT,
        player_fingerprint: None,
        duration_fingerprint: None,
        legacy_player_version: (1, 2, 0, 519),
        legacy_duration_version: (20, 1, 51, 27972),
    },
];

/// 先按 PE 构建指纹匹配，再按旧文件版本匹配；登记了指纹的构建绝不回退到文件版本，防止二进制替换后读错偏移。
fn match_layout(
    player_fp: Option<PeBuildFingerprint>,
    duration_fp: Option<PeBuildFingerprint>,
    player_ver: Option<Version>,
    duration_ver: Option<Version>,
) -> Option<Layout> {
    for profile in PROFILES {
        if let (Some(expected_player), Some(expected_duration)) =
            (profile.player_fingerprint, profile.duration_fingerprint)
        {
            if player_fp == Some(expected_player) && duration_fp == Some(expected_duration) {
                return Some(profile.layout);
            }
            continue;
        }
        if player_ver == Some(profile.legacy_player_version)
            && duration_ver == Some(profile.legacy_duration_version)
        {
            return Some(profile.layout);
        }
    }
    None
}

enum OpenFailure {
    UnknownBuild,
    Other,
}

struct MetadataProbe {
    cached_filename: Option<String>,
    cached_duration_ms: i64,
    last_probed_filename: Option<String>,
    next_attempt: Instant,
    failures: u8,
}

impl MetadataProbe {
    fn new() -> Self {
        Self {
            cached_filename: None,
            cached_duration_ms: 0,
            last_probed_filename: None,
            next_attempt: Instant::now(),
            failures: 0,
        }
    }

    fn duration_ms(&mut self, reader: &ProcessReader, caption: &str) -> Option<i64> {
        self.duration_ms_with(caption, Instant::now(), |filename| {
            scan_private_song_duration(reader, filename)
        })
    }

    fn duration_ms_with(
        &mut self,
        caption: &str,
        now: Instant,
        scan: impl FnOnce(&str) -> Option<i64>,
    ) -> Option<i64> {
        let filename = caption.trim().strip_suffix(CAPTION_SUFFIX)?.trim();
        if filename.encode_utf16().count() < 3 {
            return None;
        }
        if self.last_probed_filename.as_deref() != Some(filename) {
            self.failures = 0;
            self.next_attempt = now;
            self.last_probed_filename = Some(filename.to_owned());
        }
        if self.cached_filename.as_deref() == Some(filename) && self.cached_duration_ms > 0 {
            return Some(self.cached_duration_ms);
        }
        if now < self.next_attempt {
            return None;
        }
        self.next_attempt = now
            + if self.failures == 0 {
                PROBE_FIRST_RETRY
            } else {
                PROBE_LATER_RETRY
            };
        let Some(duration_ms) = scan(filename) else {
            self.failures = (self.failures + 1).min(2);
            return None;
        };
        self.failures = 0;
        self.cached_filename = Some(filename.to_owned());
        self.cached_duration_ms = duration_ms;
        Some(duration_ms)
    }
}

struct ScanCursor<'a> {
    expected_filename: &'a str,
    chunk_cap: usize,
    overlap: usize,
    remaining_scan: usize,
    deadline: Instant,
}

fn scan_private_song_duration(reader: &ProcessReader, expected_filename: &str) -> Option<i64> {
    let mut cursor = ScanCursor {
        expected_filename,
        chunk_cap: PROBE_CHUNK_BYTES,
        overlap: PROBE_OVERLAP_BYTES,
        remaining_scan: PROBE_MAX_SCAN_BYTES,
        deadline: Instant::now() + PROBE_MAX_SCAN_TIME,
    };
    let mut address = 0usize;
    let mut buf = vec![0u8; PROBE_CHUNK_BYTES + PROBE_OVERLAP_BYTES];
    while cursor.remaining_scan > 0 && Instant::now() < cursor.deadline {
        let region = reader.virtual_query(address)?;
        let region_end = region.base.checked_add(region.size)?;
        if region_end <= address {
            break;
        }
        if region.state == MEM_COMMIT.0
            && region.region_type == MEM_PRIVATE.0
            && (region.protect & PAGE_GUARD.0) == 0
            && is_readable_protect(region.protect)
            && let Some(duration_ms) = scan_region_chunks(
                &mut buf,
                region.base..region_end,
                &mut cursor,
                |pos, dst| reader.read_into(pos, dst),
            )
        {
            return Some(duration_ms);
        }
        address = region_end;
    }
    None
}

fn scan_region_chunks(
    buf: &mut [u8],
    range: std::ops::Range<usize>,
    cursor: &mut ScanCursor<'_>,
    mut read_into: impl FnMut(usize, &mut [u8]) -> Option<()>,
) -> Option<i64> {
    let mut position = range.start;
    let mut carry_len = 0usize;
    while position < range.end && cursor.remaining_scan > 0 && Instant::now() < cursor.deadline {
        let remaining_buf = buf.len().saturating_sub(carry_len);
        let chunk_size = cursor
            .chunk_cap
            .min(range.end - position)
            .min(cursor.remaining_scan)
            .min(remaining_buf);
        if chunk_size == 0 {
            break;
        }
        if read_into(position, &mut buf[carry_len..carry_len + chunk_size]).is_some() {
            let total = carry_len + chunk_size;
            if let Some(duration_ms) = parse_song_chunk(&buf[..total], cursor.expected_filename) {
                return Some(duration_ms);
            }
            let keep = cursor.overlap.min(total);
            buf.copy_within(total - keep..total, 0);
            carry_len = keep;
        } else {
            carry_len = 0;
        }
        position += chunk_size;
        cursor.remaining_scan = cursor.remaining_scan.saturating_sub(chunk_size);
    }
    None
}

fn is_readable_protect(protect: u32) -> bool {
    matches!(protect & 0xff, 0x02 | 0x04 | 0x08 | 0x20 | 0x40 | 0x80)
}

fn parse_song_chunk(data: &[u8], expected_filename: &str) -> Option<i64> {
    let mut search = 0usize;
    while search + DURATION_MARKER.len() <= data.len() {
        let relative = data[search..]
            .windows(DURATION_MARKER.len())
            .position(|window| window == DURATION_MARKER)?;
        let marker_index = search + relative;
        search = marker_index + 1;

        let lookback = marker_index.saturating_sub(4096);
        let mut cursor = marker_index;
        while let Some(rel_start) = data[lookback..cursor]
            .iter()
            .rposition(|&byte| byte == b'{')
        {
            let object_start = lookback + rel_start;
            cursor = object_start;
            let Some(object_len) = find_json_object_end(&data[object_start..]) else {
                continue;
            };
            if object_start + object_len <= marker_index {
                continue;
            }
            if let Some(duration_ms) = parse_song_json(
                &data[object_start..object_start + object_len],
                expected_filename,
            ) {
                return Some(duration_ms);
            }
            break;
        }
    }
    None
}

fn find_json_object_end(data: &[u8]) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let limit = data.len().min(PROBE_PARSE_BYTES);
    for (index, &byte) in data[..limit].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_song_json(slice: &[u8], expected_filename: &str) -> Option<i64> {
    #[derive(serde::Deserialize)]
    struct Fragment<'a> {
        #[serde(rename = "type")]
        kind: Option<&'a str>,
        filename: Option<&'a str>,
        hash: Option<&'a str>,
        duration: Option<serde_json::Value>,
    }

    let fragment: Fragment<'_> = serde_json::from_slice(slice).ok()?;
    if fragment.kind != Some("song") {
        return None;
    }
    let filename = fragment.filename?.trim();
    if filename.to_lowercase() != expected_filename.to_lowercase() {
        return None;
    }
    let hash = fragment.hash?;
    if hash.len() != 32 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let duration = match fragment.duration? {
        serde_json::Value::Number(number) => number.as_f64()?,
        serde_json::Value::String(text) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !duration.is_finite() || duration <= 0.0 || duration >= 86_400.0 {
        return None;
    }
    let ms = (duration * 1_000.0).round() as i64;
    (ms > 0).then_some(ms)
}

#[cfg(any(target_arch = "x86_64", test))]
fn read_exact_bounded(reader: &mut impl Read, len: u64, max_len: u64) -> Option<Vec<u8>> {
    if len == 0 || len > max_len {
        return None;
    }
    let size = usize::try_from(len).ok()?;
    let mut bytes = vec![0u8; size];
    reader.read_exact(&mut bytes).ok()?;
    let mut extra = [0u8; 1];
    loop {
        match reader.read(&mut extra) {
            Ok(0) => return Some(bytes),
            Ok(_) => return None,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct SigCacheKey {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
}

#[cfg(target_arch = "x86_64")]
static SIG_CACHE: OnceLock<Mutex<HashMap<SigCacheKey, Option<KuGouModuleLayout>>>> =
    OnceLock::new();

#[cfg(target_arch = "x86_64")]
fn global_sig_cache() -> &'static Mutex<HashMap<SigCacheKey, Option<KuGouModuleLayout>>> {
    SIG_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(target_arch = "x86_64")]
struct SigCache;

#[cfg(target_arch = "x86_64")]
impl SigCache {
    fn resolve(path: &Path) -> Option<KuGouModuleLayout> {
        let mut file = File::open(path).ok()?;
        let metadata = file.metadata().ok()?;
        let len = metadata.len();
        if !metadata.is_file() || !(MIN_SIG_MODULE_BYTES..=MAX_SIG_MODULE_BYTES).contains(&len) {
            return None;
        }
        let modified = metadata.modified().ok()?;
        let key = SigCacheKey {
            path: path.to_path_buf(),
            len,
            modified,
        };
        if let Ok(cache) = global_sig_cache().lock()
            && let Some(&cached) = cache.get(&key)
        {
            return cached;
        }
        let bytes = read_exact_bounded(&mut file, len, MAX_SIG_MODULE_BYTES)?;
        let layout = af_media::kugou_sig::resolve(&bytes);
        drop(bytes);
        if let Ok(mut cache) = global_sig_cache().lock() {
            if cache.len() >= SIG_CACHE_MAX_ENTRIES && !cache.contains_key(&key) {
                cache.clear();
            }
            cache.insert(key, layout);
        }
        layout
    }
}

#[allow(clippy::large_enum_variant)]
enum AdapterMode {
    Profile(Attached),
    #[cfg(target_arch = "x86_64")]
    SignatureFallback {
        reader: ProcessReader,
        base: usize,
        module_len: usize,
        layout: KuGouModuleLayout,
    },
}

impl AdapterMode {
    fn open(pid: u32, metadata_probe: &mut MetadataProbe) -> Result<Self, OpenFailure> {
        let reader = ProcessReader::open(pid, PROCESS_NAMES).map_err(|_| OpenFailure::Other)?;
        let mut modules = reader.modules().ok_or(OpenFailure::Other)?;
        let duration = take_module(&mut modules, "kugou.dll").ok_or(OpenFailure::Other)?;
        if let Some(player) = take_module(&mut modules, "kgplayer.dll") {
            let player_fp = PeBuildFingerprint::from_process(&reader, player.base);
            let duration_fp = PeBuildFingerprint::from_process(&reader, duration.base);
            let player_ver = file_version(&player.path);
            let duration_ver = file_version(&duration.path);
            if let Some(layout) = match_layout(player_fp, duration_fp, player_ver, duration_ver) {
                let quartz = take_module(&mut modules, "quartz.dll");
                let mut attached = Attached {
                    reader,
                    layout,
                    player,
                    duration,
                    quartz,
                    next_quartz: Instant::now(),
                    quartz_failures: 0,
                    window: 0,
                };
                attached
                    .timeline_for_attach(metadata_probe)
                    .ok_or(OpenFailure::Other)?;
                return Ok(Self::Profile(attached));
            }
        }
        #[cfg(target_arch = "x86_64")]
        if let Some(layout) = SigCache::resolve(&duration.path) {
            tracing::info!(event = "AF-MEDIA-104", result = "signature_fallback");
            return Ok(Self::SignatureFallback {
                reader,
                base: duration.base,
                module_len: duration.len,
                layout,
            });
        }
        Err(OpenFailure::UnknownBuild)
    }

    fn is_active(&self) -> bool {
        match self {
            Self::Profile(player) => player.reader.is_active(),
            #[cfg(target_arch = "x86_64")]
            Self::SignatureFallback { reader, .. } => reader.is_active(),
        }
    }

    fn identity(&self) -> ProcessIdentity {
        match self {
            Self::Profile(player) => player.reader.identity,
            #[cfg(target_arch = "x86_64")]
            Self::SignatureFallback { reader, .. } => reader.identity,
        }
    }

    fn should_detach_on_empty(&self) -> bool {
        match self {
            Self::Profile(player) => !player.reader.is_active() || player.position_ms().is_none(),
            #[cfg(target_arch = "x86_64")]
            Self::SignatureFallback { reader, .. } => !reader.is_active(),
        }
    }

    fn sample(
        &mut self,
        baseline: Option<&Baseline>,
        metadata_probe: &mut MetadataProbe,
    ) -> Option<Sample> {
        match self {
            Self::Profile(player) => player.sample(baseline, metadata_probe),
            #[cfg(target_arch = "x86_64")]
            Self::SignatureFallback {
                reader,
                base,
                module_len,
                layout,
            } => sample_signature_fallback(reader, *base, *module_len, *layout, baseline),
        }
    }
}

struct Attached {
    reader: ProcessReader,
    layout: Layout,
    player: Module,
    duration: Module,
    quartz: Option<Module>,
    next_quartz: Instant,
    quartz_failures: u8,
    window: usize,
}

impl Attached {
    fn sample(
        &mut self,
        baseline: Option<&Baseline>,
        metadata_probe: &mut MetadataProbe,
    ) -> Option<Sample> {
        let first = self.sample_once(baseline, metadata_probe)?;
        // 两次读取之间切歌、seek 或图状态变化时拒绝本轮，避免瞬时不一致污染输出。
        std::thread::sleep(DOUBLE_READ_DELAY);
        if !self.reader.is_active() {
            return None;
        }
        let second = self.sample_once(baseline, metadata_probe)?;
        double_read_consistent(&first, &second).then_some(second)
    }

    fn sample_once(
        &mut self,
        baseline: Option<&Baseline>,
        metadata_probe: &mut MetadataProbe,
    ) -> Option<Sample> {
        let caption = self.caption();
        let position_ms = self.position_ms()?;
        let duration_ms = self.duration_ms(caption.as_deref(), metadata_probe)?;
        if duration_ms <= 0 || duration_ms > 86_400_000 || position_ms > duration_ms + 2_000 {
            return None;
        }
        let sampled = i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_millis(),
        )
        .ok()?;
        let state = self.playing();
        if caption != self.caption() || !self.reader.is_active() {
            return None;
        }
        let parsed = caption.as_deref().and_then(parse_caption);
        let metadata = if let (Some((title, artist)), Some(playing)) = (&parsed, state) {
            Metadata::Caption {
                title: (*title).into(),
                artist: artist.clone(),
                playing,
            }
        } else {
            let baseline = baseline?;
            if parsed.is_some_and(|(title, artist)| {
                title.trim().to_lowercase() != baseline.title.trim().to_lowercase()
                    || (!artist.is_empty()
                        && !crate::media::kugou::artists_match(&artist, &baseline.artist))
            }) {
                return None;
            }
            Metadata::Smtc(baseline.backing.clone())
        };
        Some(Sample {
            process: self.reader.identity,
            metadata,
            timeline: Timeline {
                start_ms: 0,
                end_ms: duration_ms,
                position_ms: position_ms.min(duration_ms),
                updated_at_unix_ms: Some(sampled),
            },
        })
    }

    fn position_ms(&self) -> Option<i64> {
        let position = f64::from_le_bytes(
            self.reader
                .array(self.player.address(self.layout.position, 8)?)?,
        );
        (position.is_finite() && (0.0..=86_402.0).contains(&position))
            .then(|| (position * 1000.0).round() as i64)
    }

    fn duration_chain_ms(&self) -> Option<i64> {
        let root = self.duration.address(self.layout.duration, 8)?;
        let address = self.follow(root, self.layout.duration_chain)?;
        let duration = i64::from(i32::from_le_bytes(self.reader.array(address)?))
            * self.layout.duration_ms_per_unit;
        (0..=86_400_000).contains(&duration).then_some(duration)
    }

    fn duration_ms(
        &self,
        caption: Option<&str>,
        metadata_probe: &mut MetadataProbe,
    ) -> Option<i64> {
        if let Some(duration) = self.duration_chain_ms() {
            return Some(duration);
        }
        metadata_probe.duration_ms(&self.reader, caption?)
    }

    fn timeline_for_attach(&mut self, metadata_probe: &mut MetadataProbe) -> Option<(i64, i64)> {
        let position_ms = self.position_ms()?;
        if let Some(duration_ms) = self.duration_chain_ms() {
            return Some((position_ms, duration_ms));
        }
        let caption = self.caption()?;
        let duration_ms = metadata_probe.duration_ms(&self.reader, &caption)?;
        (duration_ms > 0).then_some((position_ms, duration_ms))
    }

    #[cfg(test)]
    fn timeline(&self) -> Option<(i64, i64)> {
        Some((self.position_ms()?, self.duration_chain_ms()?))
    }

    fn playing(&mut self) -> Option<bool> {
        if self.quartz.is_none() && Instant::now() >= self.next_quartz {
            match self
                .reader
                .modules()
                .and_then(|mut modules| take_module(&mut modules, "quartz.dll"))
            {
                Some(quartz) => {
                    self.quartz = Some(quartz);
                    self.quartz_failures = 0;
                }
                None => {
                    self.next_quartz = Instant::now() + quartz_retry_delay(self.quartz_failures);
                    self.quartz_failures = (self.quartz_failures + 1).min(2);
                    return None;
                }
            }
        }
        let quartz = self.quartz.as_ref()?;
        let root = self.player.address(self.layout.graph, 8)?;
        let filter = self.pointer(self.follow(root, &[0xc0, 0xb8])?)?;
        if !quartz.contains(self.pointer(filter)?) {
            self.quartz = None;
            self.next_quartz = Instant::now() + quartz_retry_delay(self.quartz_failures);
            self.quartz_failures = (self.quartz_failures + 1).min(2);
            return None;
        }
        self.quartz_failures = 0;
        match i32::from_le_bytes(self.reader.array(filter.checked_add(0x28)?)?) {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }

    fn pointer(&self, address: usize) -> Option<usize> {
        let address = usize::try_from(u64::from_le_bytes(self.reader.array(address)?)).ok()?;
        (address != 0).then_some(address)
    }

    fn follow(&self, root: usize, offsets: &[usize]) -> Option<usize> {
        offsets.iter().try_fold(root, |address, offset| {
            self.pointer(address)?.checked_add(*offset)
        })
    }

    fn caption(&mut self) -> Option<String> {
        let pid = self.reader.identity.pid;
        if let Some(caption) = read_caption(HWND(self.window as *mut _), pid) {
            return Some(caption);
        }
        let mut search = CaptionSearch { pid, found: None };
        // SAFETY: EnumWindows 同步调用回调，参数指向有效且独占的局部变量。
        let _ = unsafe {
            EnumWindows(
                Some(find_caption),
                LPARAM((&mut search as *mut CaptionSearch) as isize),
            )
        };
        let (window, caption) = search.found?;
        self.window = window;
        Some(caption)
    }
}

fn quartz_retry_delay(failures: u8) -> Duration {
    QUARTZ_RETRY_DELAYS[usize::from(failures).min(QUARTZ_RETRY_DELAYS.len() - 1)]
}

fn double_read_consistent(first: &Sample, second: &Sample) -> bool {
    let same_meta = match (&first.metadata, &second.metadata) {
        (
            Metadata::Caption {
                title: t1,
                artist: a1,
                playing: p1,
            },
            Metadata::Caption {
                title: t2,
                artist: a2,
                playing: p2,
            },
        ) => {
            t1.trim().eq_ignore_ascii_case(t2.trim())
                && t1.trim().to_uppercase() == t2.trim().to_uppercase()
                && a1.trim().to_uppercase() == a2.trim().to_uppercase()
                && p1 == p2
        }
        (Metadata::Smtc(b1), Metadata::Smtc(b2)) => b1 == b2,
        _ => false,
    };
    same_meta
        && (first.timeline.end_ms - second.timeline.end_ms).abs() <= 1_000
        && (first.timeline.position_ms - second.timeline.position_ms).abs() <= 2_000
}

struct CaptionSearch {
    pid: u32,
    found: Option<(usize, String)>,
}

unsafe extern "system" fn find_caption(window: HWND, context: LPARAM) -> BOOL {
    // SAFETY: context 由同步枚举调用传入，枚举期间指向唯一可写的 CaptionSearch。
    let search = unsafe { &mut *(context.0 as *mut CaptionSearch) };
    if let Some(caption) = read_caption(window, search.pid) {
        search.found = Some((window.0 as usize, caption));
    }
    BOOL::from(search.found.is_none())
}

fn read_caption(window: HWND, pid: u32) -> Option<String> {
    if window.is_invalid() {
        return None;
    }
    let mut owner_pid = 0;
    // SAFETY: HWND 仅交给系统验证和读取，输出指针指向局部变量。
    if unsafe { GetWindowThreadProcessId(window, Some(&mut owner_pid)) } == 0 || owner_pid != pid {
        return None;
    }
    // SAFETY: 只查询窗口样式和所有者，用于排除工具窗口及弹窗。
    if unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } & WS_EX_TOOLWINDOW.0 as isize != 0
        || unsafe { GetWindow(window, GW_OWNER) }.is_ok()
    {
        return None;
    }
    let mut buffer = [0u16; 1024];
    // SAFETY: 将有效的可写缓冲区传给系统。
    let len = usize::try_from(unsafe { GetWindowTextW(window, &mut buffer) }).ok()?;
    let title = String::from_utf16(buffer.get(..len)?).ok()?;
    parse_caption(&title)?;
    Some(title)
}

fn take_module(modules: &mut Vec<Module>, name: &str) -> Option<Module> {
    let index = modules
        .iter()
        .position(|module| module.name.eq_ignore_ascii_case(name))?;
    Some(modules.swap_remove(index))
}

fn file_version(path: &Path) -> Option<Version> {
    let path: Vec<_> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let path = PCWSTR(path.as_ptr());
    // SAFETY: 路径缓冲区以 NUL 结束且在所有版本查询期间有效。
    let len = unsafe { GetFileVersionInfoSizeW(path, None) };
    if len == 0 || len > 1024 * 1024 {
        return None;
    }
    let mut buffer = vec![0_u8; len as usize];
    // SAFETY: 传入与系统报告长度一致的可写缓冲区。
    unsafe { GetFileVersionInfoW(path, None, len, buffer.as_mut_ptr().cast()) }.ok()?;
    let mut root = std::ptr::null_mut();
    let mut size = 0;
    // SAFETY: 已初始化的资源缓冲区及输出变量均有效。
    if !unsafe { VerQueryValueW(buffer.as_ptr().cast(), w!("\\"), &mut root, &mut size) }.as_bool()
        || size < size_of::<VS_FIXEDFILEINFO>() as u32
    {
        return None;
    }
    let offset = (root as usize).checked_sub(buffer.as_ptr() as usize)?;
    if offset.checked_add(size_of::<VS_FIXEDFILEINFO>())? > buffer.len() {
        return None;
    }
    // SAFETY: 结构体完整落在有效资源缓冲区中，允许未对齐读取。
    let fixed = unsafe { root.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    (fixed.dwSignature == 0xfeef04bd).then_some((
        (fixed.dwFileVersionMS >> 16) as u16,
        fixed.dwFileVersionMS as u16,
        (fixed.dwFileVersionLS >> 16) as u16,
        fixed.dwFileVersionLS as u16,
    ))
}

#[cfg(target_arch = "x86_64")]
struct SignatureFrame {
    caption: String,
    duration_ms: i64,
    position_ms: i64,
}

#[cfg(target_arch = "x86_64")]
fn sample_signature_fallback(
    reader: &ProcessReader,
    base: usize,
    module_len: usize,
    layout: KuGouModuleLayout,
    baseline: Option<&Baseline>,
) -> Option<Sample> {
    let baseline = baseline?;
    let frame = read_signature_frame(reader, base, module_len, layout)?;
    let (title, artist) = parse_song_caption(&frame.caption)?;
    if title.trim().to_lowercase() != baseline.title.trim().to_lowercase()
        || (!artist.is_empty() && !crate::media::kugou::artists_match(&artist, &baseline.artist))
    {
        return None;
    }
    let sampled = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis(),
    )
    .ok()?;
    if !reader.is_active() {
        return None;
    }
    Some(Sample {
        process: reader.identity,
        metadata: Metadata::Smtc(baseline.backing.clone()),
        timeline: Timeline {
            start_ms: 0,
            end_ms: frame.duration_ms,
            position_ms: frame.position_ms,
            updated_at_unix_ms: Some(sampled),
        },
    })
}

#[cfg(target_arch = "x86_64")]
fn read_signature_frame(
    reader: &ProcessReader,
    base: usize,
    module_len: usize,
    layout: KuGouModuleLayout,
) -> Option<SignatureFrame> {
    if module_len > 0
        && (layout.root_rva.checked_add(8)? > module_len
            || layout.player_vtable_rva.checked_add(8)? > module_len
            || layout.song_vtable_rva.checked_add(8)? > module_len)
    {
        return None;
    }

    let root_addr = base.checked_add(layout.root_rva)?;
    let player_addr = u64::from_le_bytes(reader.array::<8>(root_addr)?);
    if player_addr == 0 {
        return None;
    }
    let player_addr = usize::try_from(player_addr).ok()?;

    const PLAYER_READ_LEN: usize = KuGouModuleLayout::SONG_POINTER_OFFSET + 8;
    let player_bytes = reader.array::<PLAYER_READ_LEN>(player_addr)?;
    let expected_player_vtable = u64::try_from(base.checked_add(layout.player_vtable_rva)?).ok()?;
    if read_u64(&player_bytes, 0)? != expected_player_vtable {
        return None;
    }
    let song_addr = read_u64(&player_bytes, KuGouModuleLayout::SONG_POINTER_OFFSET)?;
    if song_addr == 0 {
        return None;
    }
    let song_addr = usize::try_from(song_addr).ok()?;

    const SONG_READ_LEN: usize = KuGouModuleLayout::MIX_SONG_ID_OFFSET + 4;
    let song_bytes = reader.array::<SONG_READ_LEN>(song_addr)?;
    let expected_song_vtable = u64::try_from(base.checked_add(layout.song_vtable_rva)?).ok()?;
    if read_u64(&song_bytes, 0)? != expected_song_vtable {
        return None;
    }
    let caption_addr = read_u64(&song_bytes, KuGouModuleLayout::CAPTION_POINTER_OFFSET)?;
    let duration_ms = i64::from(read_i32(&song_bytes, KuGouModuleLayout::DURATION_OFFSET)?);
    let position_ms = read_i64(&song_bytes, KuGouModuleLayout::POSITION_OFFSET)?;
    let mix_song_id = read_u32(&song_bytes, KuGouModuleLayout::MIX_SONG_ID_OFFSET)?;

    let caption = read_utf16_caption(reader, usize::try_from(caption_addr).ok()?)?;

    // 防切歌撕裂重读：核对标题指针、总时长和 MixSongId 与首次读取完全一致。
    const REREAD_OFFSET: usize = KuGouModuleLayout::CAPTION_POINTER_OFFSET;
    const REREAD_LEN: usize = KuGouModuleLayout::MIX_SONG_ID_OFFSET + 4 - REREAD_OFFSET;
    let reread = reader.array::<REREAD_LEN>(song_addr.checked_add(REREAD_OFFSET)?)?;
    let reread_caption = read_u64(&reread, 0)?;
    let reread_duration = i64::from(read_i32(
        &reread,
        KuGouModuleLayout::DURATION_OFFSET - REREAD_OFFSET,
    )?);
    let reread_mix_song_id = read_u32(
        &reread,
        KuGouModuleLayout::MIX_SONG_ID_OFFSET - REREAD_OFFSET,
    )?;
    if reread_caption != caption_addr
        || reread_duration != duration_ms
        || reread_mix_song_id != mix_song_id
    {
        return None;
    }

    if !is_valid_signature_timeline(duration_ms, position_ms) {
        return None;
    }

    Some(SignatureFrame {
        caption,
        duration_ms,
        position_ms,
    })
}

#[cfg(any(target_arch = "x86_64", test))]
fn is_valid_signature_timeline(duration_ms: i64, position_ms: i64) -> bool {
    (0..=MAX_TIMELINE_MS).contains(&duration_ms)
        && (0..=MAX_TIMELINE_MS).contains(&position_ms)
        && !(duration_ms == 0 && position_ms > 0)
        && !(duration_ms > 0 && position_ms > duration_ms)
}

#[cfg(target_arch = "x86_64")]
fn read_utf16_caption(reader: &ProcessReader, address: usize) -> Option<String> {
    if address == 0 {
        return None;
    }
    const PAGE_SIZE: usize = 4096;
    let mut raw = Vec::new();
    let mut cursor = address;
    while raw.len() < MAX_SIG_CAPTION_BYTES {
        let remaining = MAX_SIG_CAPTION_BYTES - raw.len();
        let to_page_end = PAGE_SIZE - (cursor & (PAGE_SIZE - 1));
        let chunk_len = remaining.min(to_page_end);
        let prev_pairs = raw.len() / 2;
        let chunk = reader.bytes(cursor, chunk_len)?;
        raw.extend_from_slice(&chunk);
        let pairs = raw.len() / 2;
        for idx in prev_pairs..pairs {
            if raw[idx * 2] == 0 && raw[idx * 2 + 1] == 0 {
                return decode_utf16_trimmed(&raw[..idx * 2]);
            }
        }
        cursor = cursor.checked_add(chunk_len)?;
    }
    decode_utf16_trimmed(&raw[..(raw.len() & !1)])
}

#[cfg(target_arch = "x86_64")]
fn decode_utf16_trimmed(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();
    let text = String::from_utf16(&units).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(target_arch = "x86_64")]
fn parse_song_caption(caption: &str) -> Option<(&str, String)> {
    if let Some(parsed) = parse_caption(caption) {
        return Some(parsed);
    }
    let trimmed = caption.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (title, artist) = trimmed
        .split_once(" - ")
        .map_or((trimmed, ""), |(artist, title)| {
            (title.trim(), artist.trim())
        });
    (!title.is_empty()).then(|| (title, artist.replace('、', ",")))
}

#[cfg(target_arch = "x86_64")]
fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    Some(u64::from_le_bytes(bytes.get(offset..end)?.try_into().ok()?))
}

#[cfg(target_arch = "x86_64")]
fn read_i64(bytes: &[u8], offset: usize) -> Option<i64> {
    let end = offset.checked_add(8)?;
    Some(i64::from_le_bytes(bytes.get(offset..end)?.try_into().ok()?))
}

#[cfg(target_arch = "x86_64")]
fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    Some(u32::from_le_bytes(bytes.get(offset..end)?.try_into().ok()?))
}

#[cfg(target_arch = "x86_64")]
fn read_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    let end = offset.checked_add(4)?;
    Some(i32::from_le_bytes(bytes.get(offset..end)?.try_into().ok()?))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod sig_tests {
    use super::*;

    #[test]
    fn matches_latest_28046_profile_only_with_exact_fingerprints() {
        let player_fp = Some(PeBuildFingerprint {
            time_date_stamp: 0x6AC9_EC86,
            size_of_image: 4_587_520,
        });
        let duration_fp = Some(PeBuildFingerprint {
            time_date_stamp: 0x6B11_3F64,
            size_of_image: 39_997_440,
        });
        let layout = match_layout(
            player_fp,
            duration_fp,
            Some((1, 2, 0, 523)),
            Some((20, 1, 71, 28046)),
        )
        .unwrap();
        assert_eq!(layout.position, 0x3949f8);
        assert_eq!(layout.duration, 0x0245_7698);
        assert_eq!(layout.duration_chain, &[0x30, 0x118]);
        assert_eq!(layout.graph, 0x3956c8);
        assert_eq!(layout.duration_ms_per_unit, 1);

        assert!(match_layout(None, None, Some((1, 2, 0, 523)), Some((20, 1, 71, 28046))).is_none());
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn reads_signature_fallback_frame_and_validates_vtables_and_bounds() {
        let executable = std::env::current_exe().unwrap();
        let name = executable.file_name().unwrap().to_str().unwrap();
        let reader = ProcessReader::open(std::process::id(), &[name]).unwrap();

        let caption_utf16: Vec<u8> = " 周杰伦、费玉清 - 千里之外 - 酷狗音乐 \0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut module = Box::new([0_u8; 0x100]);
        let base = module.as_ptr() as usize;
        let layout = KuGouModuleLayout {
            root_rva: 0x20,
            player_vtable_rva: 0x40,
            song_vtable_rva: 0x60,
        };
        let mut player = Box::new([0_u8; KuGouModuleLayout::SONG_POINTER_OFFSET + 8]);
        let mut song = Box::new([0_u8; KuGouModuleLayout::MIX_SONG_ID_OFFSET + 4]);

        module[layout.root_rva..layout.root_rva + 8]
            .copy_from_slice(&(player.as_ptr() as u64).to_le_bytes());
        player[0..8].copy_from_slice(&((base + layout.player_vtable_rva) as u64).to_le_bytes());
        player[KuGouModuleLayout::SONG_POINTER_OFFSET..KuGouModuleLayout::SONG_POINTER_OFFSET + 8]
            .copy_from_slice(&(song.as_ptr() as u64).to_le_bytes());
        song[0..8].copy_from_slice(&((base + layout.song_vtable_rva) as u64).to_le_bytes());
        song[KuGouModuleLayout::CAPTION_POINTER_OFFSET
            ..KuGouModuleLayout::CAPTION_POINTER_OFFSET + 8]
            .copy_from_slice(&(caption_utf16.as_ptr() as u64).to_le_bytes());
        song[KuGouModuleLayout::DURATION_OFFSET..KuGouModuleLayout::DURATION_OFFSET + 4]
            .copy_from_slice(&200_000_i32.to_le_bytes());
        song[KuGouModuleLayout::POSITION_OFFSET..KuGouModuleLayout::POSITION_OFFSET + 8]
            .copy_from_slice(&45_000_i64.to_le_bytes());
        song[KuGouModuleLayout::MIX_SONG_ID_OFFSET..KuGouModuleLayout::MIX_SONG_ID_OFFSET + 4]
            .copy_from_slice(&12_345_u32.to_le_bytes());

        let frame = read_signature_frame(&reader, base, module.len(), layout).unwrap();
        assert_eq!(frame.duration_ms, 200_000);
        assert_eq!(frame.position_ms, 45_000);
        assert_eq!(
            parse_song_caption(&frame.caption),
            Some(("千里之外", "周杰伦,费玉清".into()))
        );
        assert_eq!(
            parse_song_caption("Singer - Track"),
            Some(("Track", "Singer".into()))
        );

        // 进度超过总时长必须丢弃。
        song[KuGouModuleLayout::POSITION_OFFSET..KuGouModuleLayout::POSITION_OFFSET + 8]
            .copy_from_slice(&200_001_i64.to_le_bytes());
        assert!(read_signature_frame(&reader, base, module.len(), layout).is_none());

        // 恢复合法进度但破坏 song vtable 必须丢弃。
        song[KuGouModuleLayout::POSITION_OFFSET..KuGouModuleLayout::POSITION_OFFSET + 8]
            .copy_from_slice(&45_000_i64.to_le_bytes());
        song[0..8].copy_from_slice(&0_u64.to_le_bytes());
        assert!(read_signature_frame(&reader, base, module.len(), layout).is_none());
    }
}
