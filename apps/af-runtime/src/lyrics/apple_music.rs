//! Apple Music 译名还原为原名：曲库查询策略、候选校验、两轮优先级仲裁、缓存、冷却与限流。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

use af_lyrics::arbitration::{
    self, LocalEvidence, LocalMode, OnlineResult, Outcome as OnlineOutcome,
    PREFERRED_MINIMUM_SCORE, Selection, WORD_TIMING_PREFER_MIN_SCORE,
};
use af_lyrics::local::{Confidence, LocalMatch};
use af_lyrics::online_metadata::normalize_metadata;
use af_lyrics::retrieval::{Resolution, Ticket};
use serde_json::Value;
use tokio::time::Instant;

use crate::http::{HttpError, StatusCode, Url};

use super::coordinator::Request;
use super::http::{self, ProxyClients, SourceProxyPolicy};

pub(super) const SOURCE_GROUP_ID: &str = "AppleMusic";
const SOURCE_MARKER: &str = "appleinc.applemusic";
const ARTIST_ALBUM_SEPARATOR: &str = " \u{2014} ";
const DEFAULT_ENDPOINT: &str = "https://itunes.apple.com/";

const JP: &str = "JP";
const US: &str = "US";
const CN: &str = "CN";
const KR: &str = "KR";
const TW: &str = "TW";
const HK: &str = "HK";

const SEARCH_REGIONS: [&str; 2] = [JP, TW];
const LOOKUP_REGIONS: [&str; 2] = [US, CN];
const FALLBACK_REGIONS: [&str; 6] = [JP, KR, CN, TW, HK, US];

const RESULT_LIMIT: usize = 25;
const DURATION_TOLERANCE_SECONDS: f64 = 2.0;
const ARTIST_SIMILARITY_FLOOR: f64 = 0.9;

const CACHE_CAPACITY: usize = 128;
const REQUEST_LIMIT: usize = 18;
const NO_ORIGINAL_LIFETIME: Duration = Duration::from_secs(6 * 3600);
const BLOCKED_COOLDOWN: Duration = Duration::from_secs(10 * 60);
const REQUEST_WINDOW: Duration = Duration::from_secs(60);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
pub(super) struct AppleMusicTrack {
    pub region: &'static str,
    pub track_id: i64,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub duration_seconds: Option<f64>,
    pub genre: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct AppleMusicOriginal {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub region: &'static str,
    pub duration_seconds: Option<f64>,
}

#[derive(Clone, Debug)]
pub(super) struct CatalogQuery {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_seconds: Option<f64>,
}

pub(super) enum Picked {
    Local(af_lyrics::Document),
    Online(OnlineResult, Resolution),
}

pub(super) fn is_apple_music(playback_source_id: &str) -> bool {
    !playback_source_id.trim().is_empty()
        && playback_source_id
            .to_ascii_lowercase()
            .contains(SOURCE_MARKER)
}

/// 可靠：有可用歌词且达到优先源直接采纳门槛；开启逐字优先时还要求具备逐字时间轴。
pub(super) fn is_reliable(result: OnlineResult, prefer_word_by_word: bool) -> bool {
    matches!(
        result.outcome,
        OnlineOutcome::Available {
            score,
            has_word_timing,
        } if score >= PREFERRED_MINIMUM_SCORE && (!prefer_word_by_word || has_word_timing)
    )
}

/// 拆开 Apple Music SMTC「歌手 — 专辑」格式，只对原名解析生效。
pub(super) fn for_catalog(request: &Request) -> CatalogQuery {
    let duration_seconds = request
        .duration_ms
        .filter(|&ms| ms > 0)
        .map(|ms| ms as f64 / 1000.0);
    if let Some(index) = request.artist.find(ARTIST_ALBUM_SEPARATOR)
        && index > 0
    {
        let artist = request.artist[..index].trim().to_owned();
        let album_suffix = request.artist[index + ARTIST_ALBUM_SEPARATOR.len()..].trim();
        let album = if album_suffix.is_empty() {
            request.album.clone()
        } else {
            album_suffix.to_owned()
        };
        return CatalogQuery {
            title: request.title.clone(),
            artist,
            album,
            duration_seconds,
        };
    }
    CatalogQuery {
        title: request.title.clone(),
        artist: request.artist.clone(),
        album: request.album.clone(),
        duration_seconds,
    }
}

pub(super) fn search_terms(query: &CatalogQuery) -> Vec<String> {
    let combined = format!("{} {}", query.title, query.artist)
        .trim()
        .to_owned();
    let title = query.title.trim().to_owned();
    let mut terms = Vec::new();
    for term in [combined, title] {
        if !term.is_empty() && !terms.contains(&term) {
            terms.push(term);
        }
    }
    terms
}

pub(super) fn search_url(endpoint: &Url, term: &str, region: &str) -> Option<Url> {
    let mut url = endpoint.join("search").ok()?;
    let country = region.to_ascii_lowercase();
    let limit = RESULT_LIMIT.to_string();
    url.query_pairs_mut().extend_pairs([
        ("term", term),
        ("country", country.as_str()),
        ("media", "music"),
        ("entity", "song"),
        ("limit", limit.as_str()),
    ]);
    Some(url)
}

pub(super) fn lookup_url(endpoint: &Url, ids: &[i64], region: &str) -> Option<Url> {
    let mut url = endpoint.join("lookup").ok()?;
    let joined = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let country = region.to_ascii_lowercase();
    let limit = RESULT_LIMIT.to_string();
    url.query_pairs_mut().extend_pairs([
        ("id", joined.as_str()),
        ("country", country.as_str()),
        ("media", "music"),
        ("entity", "song"),
        ("limit", limit.as_str()),
    ]);
    Some(url)
}

pub(super) fn filter_by_duration(
    tracks: &[AppleMusicTrack],
    duration_seconds: Option<f64>,
) -> Vec<AppleMusicTrack> {
    match duration_seconds.filter(|&seconds| seconds > 0.0 && seconds.is_finite()) {
        Some(expected) => tracks
            .iter()
            .filter(|track| {
                track
                    .duration_seconds
                    .is_some_and(|seconds| (seconds - expected).abs() <= DURATION_TOLERANCE_SECONDS)
            })
            .cloned()
            .collect(),
        None => tracks.to_vec(),
    }
}

pub(super) fn names_of(
    anchor: &AppleMusicTrack,
    lookups: &HashMap<&'static str, Vec<AppleMusicTrack>>,
) -> HashMap<&'static str, AppleMusicTrack> {
    let mut names = HashMap::new();
    names.insert(anchor.region, anchor.clone());
    for (&region, tracks) in lookups {
        if names.contains_key(region) {
            continue;
        }
        if let Some(matched) = tracks
            .iter()
            .find(|track| track.track_id == anchor.track_id)
        {
            names.insert(region, matched.clone());
        }
    }
    names
}

pub(super) fn select_candidate(
    query: &CatalogQuery,
    anchors: &[AppleMusicTrack],
    lookups: &HashMap<&'static str, Vec<AppleMusicTrack>>,
) -> Option<AppleMusicTrack> {
    let strict_artist = !query
        .duration_seconds
        .is_some_and(|seconds| seconds > 0.0 && seconds.is_finite());
    let album = normalize(&query.album);
    let mut candidates: Vec<_> = anchors
        .iter()
        .enumerate()
        .filter_map(|(index, anchor)| {
            let names = names_of(anchor, lookups);
            if !names
                .values()
                .any(|track| matches_candidate(query, track, strict_artist))
            {
                return None;
            }
            let album_rank = if !album.is_empty()
                && names.values().any(|track| normalize(&track.album) == album)
            {
                0u8
            } else {
                1u8
            };
            let duration_diff = match (query.duration_seconds, anchor.duration_seconds) {
                (Some(expected), Some(actual)) if expected > 0.0 => (actual - expected).abs(),
                _ => 0.0,
            };
            Some((album_rank, duration_diff, index, anchor))
        })
        .collect();
    candidates.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
            .then_with(|| left.2.cmp(&right.2))
    });
    candidates.into_iter().next().map(|(_, _, _, a)| a.clone())
}

pub(super) fn extra_regions(
    anchor: &AppleMusicTrack,
    names: &HashMap<&'static str, AppleMusicTrack>,
) -> Vec<&'static str> {
    let scripts = scripts_of_track(anchor);
    let needed: &[&'static str] = if scripts.kana {
        &[]
    } else if scripts.hangul || has_genre(names, "K-Pop") {
        &[KR]
    } else if !scripts.han {
        &[]
    } else if has_genre(names, "Cantopop") {
        &[HK, TW]
    } else if names.get(CN).is_some_and(has_cjk) {
        &[]
    } else {
        &[TW, HK]
    };
    needed
        .iter()
        .copied()
        .filter(|region| !names.contains_key(region))
        .collect()
}

pub(super) fn select_original(
    query: &CatalogQuery,
    anchor: &AppleMusicTrack,
    names: &HashMap<&'static str, AppleMusicTrack>,
) -> Option<AppleMusicOriginal> {
    for region in preferred_regions(anchor, names) {
        if let Some(track) = names.get(region)
            && has_cjk(track)
        {
            return differs(query, track).then(|| to_original(track));
        }
    }
    for region in FALLBACK_REGIONS {
        if let Some(track) = names.get(region)
            && has_cjk(track)
            && differs(query, track)
        {
            return Some(to_original(track));
        }
    }
    None
}

pub(super) fn second_round_duration_ms(
    player_duration_ms: Option<u64>,
    catalog_seconds: Option<f64>,
) -> Option<u64> {
    let Some(catalog) = catalog_seconds.filter(|&seconds| seconds > 0.0 && seconds.is_finite())
    else {
        return player_duration_ms;
    };
    let replace = match player_duration_ms.filter(|&ms| ms > 0) {
        None => true,
        Some(ms) => ((ms as f64 / 1000.0) - catalog).abs() > DURATION_TOLERANCE_SECONDS,
    };
    if replace {
        Some((catalog * 1000.0).round() as u64)
    } else {
        player_duration_ms
    }
}

fn is_preferred_word_timing(result: OnlineResult) -> bool {
    matches!(
        result.outcome,
        OnlineOutcome::Available {
            score,
            has_word_timing: true,
        } if score >= WORD_TIMING_PREFER_MIN_SCORE
    )
}

/// 两轮固定优先级取舍，不跨轮比较分数；开启逐字优先时优先采纳高置信逐字结果。
pub(super) fn pick(
    first_online: Option<(OnlineResult, Resolution)>,
    first_local: Option<LocalMatch>,
    second_online: Option<(OnlineResult, Resolution)>,
    second_local: Option<LocalMatch>,
    prefer_word_by_word: bool,
) -> Option<Picked> {
    if second_local
        .as_ref()
        .is_some_and(|local| local.confidence == Confidence::Corroborated)
    {
        return Some(Picked::Local(second_local?.document));
    }
    if first_online
        .as_ref()
        .is_some_and(|(result, _)| is_reliable(*result, prefer_word_by_word))
    {
        let (result, resolution) = first_online?;
        return Some(Picked::Online(result, resolution));
    }
    if second_online
        .as_ref()
        .is_some_and(|(result, _)| is_reliable(*result, prefer_word_by_word))
    {
        let (result, resolution) = second_online?;
        return Some(Picked::Online(result, resolution));
    }
    if prefer_word_by_word {
        if first_online
            .as_ref()
            .is_some_and(|(result, _)| is_preferred_word_timing(*result))
        {
            return Some(within_round(first_local, first_online?));
        }
        if second_online
            .as_ref()
            .is_some_and(|(result, _)| is_preferred_word_timing(*result))
        {
            return Some(within_round(second_local, second_online?));
        }
        if first_online
            .as_ref()
            .is_some_and(|(result, _)| is_reliable(*result, false))
        {
            let (result, resolution) = first_online?;
            return Some(Picked::Online(result, resolution));
        }
        if second_online
            .as_ref()
            .is_some_and(|(result, _)| is_reliable(*result, false))
        {
            let (result, resolution) = second_online?;
            return Some(Picked::Online(result, resolution));
        }
    }
    if first_online
        .as_ref()
        .is_some_and(|(result, _)| result.outcome.available())
    {
        return Some(within_round(first_local, first_online?));
    }
    if second_online
        .as_ref()
        .is_some_and(|(result, _)| result.outcome.available())
    {
        return Some(within_round(second_local, second_online?));
    }
    if let Some(local) = first_local {
        return Some(Picked::Local(local.document));
    }
    if let Some(local) = second_local {
        return Some(Picked::Local(local.document));
    }
    if let Some((result, resolution)) = first_online
        && matches!(result.outcome, OnlineOutcome::ConfirmedNoLyrics { .. })
    {
        return Some(Picked::Online(result, resolution));
    }
    if let Some((result, resolution)) = second_online
        && matches!(result.outcome, OnlineOutcome::ConfirmedNoLyrics { .. })
    {
        return Some(Picked::Online(result, resolution));
    }
    None
}

fn within_round(local: Option<LocalMatch>, online: (OnlineResult, Resolution)) -> Picked {
    let evidence = local.as_ref().map(LocalEvidence::from);
    match arbitration::choose_result(LocalMode::First, evidence, Some(online.0)) {
        Selection::Local => Picked::Local(local.expect("local evidence came from match").document),
        _ => Picked::Online(online.0, online.1),
    }
}

fn preferred_regions(
    anchor: &AppleMusicTrack,
    names: &HashMap<&'static str, AppleMusicTrack>,
) -> &'static [&'static str] {
    let scripts = scripts_of_track(anchor);
    if scripts.kana {
        &[JP]
    } else if scripts.hangul || has_genre(names, "K-Pop") {
        &[KR]
    } else if !scripts.han {
        &[]
    } else if has_genre(names, "Cantopop") {
        &[HK, TW, CN]
    } else {
        &[CN, TW, HK]
    }
}

fn to_original(track: &AppleMusicTrack) -> AppleMusicOriginal {
    AppleMusicOriginal {
        title: track.name.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        region: track.region,
        duration_seconds: track.duration_seconds,
    }
}

fn matches_candidate(query: &CatalogQuery, track: &AppleMusicTrack, strict_artist: bool) -> bool {
    if normalize(&query.title) != normalize(&track.name) {
        return false;
    }
    let expected = normalize(&query.artist);
    let actual = normalize(&track.artist);
    if expected == actual {
        return true;
    }
    !strict_artist
        && !expected.is_empty()
        && !actual.is_empty()
        && jaro_winkler(&expected, &actual) >= ARTIST_SIMILARITY_FLOOR
}

fn differs(query: &CatalogQuery, track: &AppleMusicTrack) -> bool {
    normalize(&query.title) != normalize(&track.name)
        || normalize(&query.artist) != normalize(&track.artist)
}

fn has_genre(names: &HashMap<&'static str, AppleMusicTrack>, genre: &str) -> bool {
    names
        .values()
        .any(|track| track.genre.eq_ignore_ascii_case(genre))
}

fn has_cjk(track: &AppleMusicTrack) -> bool {
    let scripts = scripts_of_track(track);
    scripts.kana || scripts.hangul || scripts.han
}

#[derive(Clone, Copy, Default)]
struct Scripts {
    kana: bool,
    hangul: bool,
    han: bool,
}

fn scripts_of_track(track: &AppleMusicTrack) -> Scripts {
    let title = scripts_of(&track.name);
    let artist = scripts_of(&track.artist);
    Scripts {
        kana: title.kana || artist.kana,
        hangul: title.hangul || artist.hangul,
        han: title.han || artist.han,
    }
}

fn scripts_of(text: &str) -> Scripts {
    let mut scripts = Scripts::default();
    for ch in text.chars() {
        let code = ch as u32;
        // 中点（U+30FB）在中文名里也常见，不作为假名证据。
        if ((0x3041..=0x30FF).contains(&code) && code != 0x30FB)
            || (0x31F0..=0x31FF).contains(&code)
            || (0xFF66..=0xFF9F).contains(&code)
        {
            scripts.kana = true;
        } else if (0xAC00..=0xD7AF).contains(&code)
            || (0x1100..=0x11FF).contains(&code)
            || (0x3130..=0x318F).contains(&code)
        {
            scripts.hangul = true;
        } else if (0x4E00..=0x9FFF).contains(&code)
            || (0x3400..=0x4DBF).contains(&code)
            || (0xF900..=0xFAFF).contains(&code)
            || (0x20000..=0x3134F).contains(&code)
        {
            scripts.han = true;
        }
    }
    scripts
}

fn normalize(text: &str) -> String {
    normalize_metadata(text)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn jaro_winkler(left: &str, right: &str) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    if left == right {
        return 1.0;
    }
    let left: Vec<_> = left.encode_utf16().collect();
    let right: Vec<_> = right.encode_utf16().collect();
    let (shorter, longer) = if left.len() <= right.len() {
        (&left, &right)
    } else {
        (&right, &left)
    };
    let window = (longer.len() / 2).saturating_sub(1);
    let mut positions = HashMap::<u16, VecDeque<usize>>::new();
    for (index, &unit) in longer.iter().enumerate() {
        positions.entry(unit).or_default().push_back(index);
    }
    let mut paired = vec![false; longer.len()];
    let mut matches = Vec::new();
    for (index, unit) in shorter.iter().enumerate() {
        if let Some(positions) = positions.get_mut(unit) {
            while positions
                .front()
                .is_some_and(|&next| next < index.saturating_sub(window))
            {
                positions.pop_front();
            }
            if positions
                .front()
                .is_some_and(|&next| next <= index + window)
            {
                paired[positions.pop_front().unwrap()] = true;
                matches.push(*unit);
            }
        }
    }
    if matches.is_empty() {
        return 0.0;
    }
    let transpositions = matches
        .iter()
        .copied()
        .zip(
            longer
                .iter()
                .copied()
                .zip(paired)
                .filter_map(|(unit, matched)| matched.then_some(unit)),
        )
        .filter(|(left, right)| left != right)
        .count()
        / 2;
    let count = matches.len() as f32;
    let jaro = f64::from(
        (count / shorter.len() as f32
            + count / longer.len() as f32
            + (count - transpositions as f32) / count)
            / 3.0,
    );
    if jaro > 0.7 {
        let prefix = shorter
            .iter()
            .zip(longer)
            .take_while(|(a, b)| a == b)
            .count();
        return jaro + 0.1_f64.min(1.0 / longer.len() as f64) * prefix as f64 * (1.0 - jaro);
    }
    jaro
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ResolveOutcome {
    Found,
    None,
    UnmatchedWithoutDuration,
    CoolingDown,
    RateLimited,
    Blocked,
    Error,
}

impl ResolveOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Found => "found",
            Self::None => "none",
            Self::UnmatchedWithoutDuration => "unmatched_without_duration",
            Self::CoolingDown => "cooling_down",
            Self::RateLimited => "rate_limited",
            Self::Blocked => "blocked",
            Self::Error => "error",
        }
    }
}

struct CacheEntry {
    key: (String, String),
    original: Option<AppleMusicOriginal>,
    expires_at: Option<Instant>,
}

#[derive(Default)]
struct ResolverState {
    cache: VecDeque<CacheEntry>,
    blocked_at: Option<Instant>,
    request_times: VecDeque<Instant>,
}

impl ResolverState {
    fn get_cached(
        &mut self,
        key: &(String, String),
        now: Instant,
    ) -> Option<Option<AppleMusicOriginal>> {
        let index = self.cache.iter().position(|entry| &entry.key == key)?;
        let entry = self.cache.remove(index)?;
        if entry.expires_at.is_some_and(|expiry| now >= expiry) {
            return None;
        }
        let original = entry.original.clone();
        self.cache.push_back(entry);
        Some(original)
    }

    fn insert_cache(
        &mut self,
        key: (String, String),
        original: Option<AppleMusicOriginal>,
        now: Instant,
    ) {
        if let Some(index) = self.cache.iter().position(|entry| entry.key == key) {
            self.cache.remove(index);
        }
        while self.cache.len() >= CACHE_CAPACITY {
            self.cache.pop_front();
        }
        let expires_at = original.is_none().then(|| now + NO_ORIGINAL_LIFETIME);
        self.cache.push_back(CacheEntry {
            key,
            original,
            expires_at,
        });
    }

    fn try_reserve(&mut self, count: usize, now: Instant) -> Option<ResolveOutcome> {
        if self
            .blocked_at
            .is_some_and(|blocked| now.saturating_duration_since(blocked) < BLOCKED_COOLDOWN)
        {
            return Some(ResolveOutcome::CoolingDown);
        }
        while self
            .request_times
            .front()
            .is_some_and(|&ts| now.saturating_duration_since(ts) >= REQUEST_WINDOW)
        {
            self.request_times.pop_front();
        }
        if self.request_times.len() + count > REQUEST_LIMIT {
            return Some(ResolveOutcome::RateLimited);
        }
        for _ in 0..count {
            self.request_times.push_back(now);
        }
        None
    }

    fn mark_blocked(&mut self, now: Instant) {
        self.blocked_at = Some(now);
    }
}

/// Apple 曲库原名解析器：带缓存、403/429 冷却与 18 次/分钟限流。
pub(super) struct AppleMusicResolver {
    clients: ProxyClients,
    endpoint: Url,
    state: Mutex<ResolverState>,
}

impl AppleMusicResolver {
    pub fn new(policy: SourceProxyPolicy) -> Result<Self, HttpError> {
        let clients = ProxyClients::new(CLIENT_TIMEOUT, policy)?;
        Ok(Self::with_clients(
            clients,
            Url::parse(DEFAULT_ENDPOINT).expect("fixed Apple Music catalog endpoint"),
        ))
    }

    pub fn with_clients(clients: ProxyClients, endpoint: Url) -> Self {
        Self {
            clients,
            endpoint,
            state: Mutex::new(ResolverState::default()),
        }
    }

    pub async fn resolve(&self, request: &Request, ticket: &Ticket) -> Option<AppleMusicOriginal> {
        if ticket.is_cancelled() || request.title.trim().is_empty() {
            return None;
        }
        let key = (request.title.clone(), request.artist.clone());
        let now = Instant::now();
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(cached) = guard.get_cached(&key, now) {
                tracing::info!(
                    event = "AF-LYRICS-001",
                    result = if cached.is_some() {
                        "cached_found"
                    } else {
                        "cached_none"
                    },
                    region = cached.as_ref().map(|item| item.region)
                );
                return cached;
            }
        }

        let started = Instant::now();
        let query = for_catalog(request);
        let has_duration = query.duration_seconds.is_some();
        let (outcome, original) = self.look_up(query, ticket).await;
        // 无时长未命中时不写 6 小时负缓存，避免跳过数秒后时间轴补齐的重查。
        let should_cache = match outcome {
            ResolveOutcome::Found => true,
            ResolveOutcome::None => has_duration,
            _ => false,
        };
        if !ticket.is_cancelled() && should_cache {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.insert_cache(key, original.clone(), Instant::now());
        }
        tracing::info!(
            event = "AF-LYRICS-001",
            result = outcome.as_str(),
            region = original.as_ref().map(|item| item.region),
            duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
        );
        original
    }

    async fn look_up(
        &self,
        mut query: CatalogQuery,
        ticket: &Ticket,
    ) -> (ResolveOutcome, Option<AppleMusicOriginal>) {
        let terms = search_terms(&query);
        let mut anchors: Vec<AppleMusicTrack> = Vec::new();
        let mut searched: Vec<AppleMusicTrack> = Vec::new();
        let mut searched_regions: HashSet<&'static str> = HashSet::new();

        for (index, term) in terms.iter().enumerate() {
            if !searched.is_empty() {
                break;
            }
            // 首个搜索词先查 JP 再查 TW；回退搜索词两区并发，避免超出解析预算。
            let batches: Vec<&[&'static str]> = if index == 0 {
                vec![&SEARCH_REGIONS[0..1], &SEARCH_REGIONS[1..2]]
            } else {
                vec![&SEARCH_REGIONS]
            };
            for regions in batches {
                if ticket.is_cancelled() {
                    return (ResolveOutcome::Error, None);
                }
                let found = match self
                    .request_regions(
                        regions,
                        |region| search_url(&self.endpoint, term, region),
                        ticket,
                    )
                    .await
                {
                    Ok(found) => found,
                    Err(blocked) => return (blocked, None),
                };
                for &region in regions {
                    searched_regions.insert(region);
                    if let Some(tracks) = found.get(region) {
                        searched.extend(tracks.iter().cloned());
                        if anchors.is_empty() {
                            anchors = filter_by_duration(tracks, query.duration_seconds);
                        }
                    }
                }
                if !anchors.is_empty() {
                    break;
                }
            }
        }
        if searched.is_empty() {
            return (ResolveOutcome::None, None);
        }

        let ids = collect_unique_ids(anchors.iter().chain(searched.iter()), RESULT_LIMIT);
        let mut lookups = match self
            .request_regions(
                &LOOKUP_REGIONS,
                |region| lookup_url(&self.endpoint, &ids, region),
                ticket,
            )
            .await
        {
            Ok(lookups) => lookups,
            Err(blocked) => return (blocked, None),
        };
        let mut anchor = select_candidate(&query, &anchors, &lookups);

        // JP 区时长匹配候选可能只是无关曲目；未搜过 TW 时补搜一次 TW，避免遮蔽华语原曲。
        if anchor.is_none() && !searched_regions.contains(TW) && !terms.is_empty() {
            let taiwan = match self
                .request_regions(
                    &[TW],
                    |region| search_url(&self.endpoint, &terms[0], region),
                    ticket,
                )
                .await
            {
                Ok(found) => found,
                Err(blocked) => return (blocked, None),
            };
            let tw_tracks = taiwan.get(TW).map(Vec::as_slice).unwrap_or_default();
            if !tw_tracks.is_empty() {
                searched.extend(tw_tracks.iter().cloned());
                let mut existing_ids: HashSet<i64> =
                    anchors.iter().map(|track| track.track_id).collect();
                for track in filter_by_duration(tw_tracks, query.duration_seconds) {
                    if existing_ids.insert(track.track_id) {
                        anchors.push(track);
                    }
                }
                let extra_ids = collect_unique_ids(tw_tracks.iter(), RESULT_LIMIT);
                let extra_lookups = match self
                    .request_regions(
                        &LOOKUP_REGIONS,
                        |region| lookup_url(&self.endpoint, &extra_ids, region),
                        ticket,
                    )
                    .await
                {
                    Ok(found) => found,
                    Err(blocked) => return (blocked, None),
                };
                merge_lookups(&mut lookups, extra_lookups);
                anchor = select_candidate(&query, &anchors, &lookups);
            }
        }

        let duration_dropped = anchor.is_none()
            && query
                .duration_seconds
                .is_some_and(|seconds| seconds > 0.0 && seconds.is_finite());
        if duration_dropped {
            query.duration_seconds = None;
            anchor = select_candidate(&query, &searched, &lookups);
        }
        let Some(anchor) = anchor else {
            return (
                if duration_dropped {
                    ResolveOutcome::UnmatchedWithoutDuration
                } else {
                    ResolveOutcome::None
                },
                None,
            );
        };

        let mut names = names_of(&anchor, &lookups);
        let extra = extra_regions(&anchor, &names);
        if !extra.is_empty() {
            let more = match self
                .request_regions(
                    &extra,
                    |region| lookup_url(&self.endpoint, &[anchor.track_id], region),
                    ticket,
                )
                .await
            {
                Ok(found) => found,
                Err(blocked) => return (blocked, None),
            };
            for (region, tracks) in more {
                if let Some(matched) = tracks.into_iter().find(|t| t.track_id == anchor.track_id) {
                    names.insert(region, matched);
                }
            }
        }

        let original = select_original(&query, &anchor, &names);
        (
            if original.is_some() {
                ResolveOutcome::Found
            } else {
                ResolveOutcome::None
            },
            original,
        )
    }

    async fn request_regions(
        &self,
        regions: &[&'static str],
        build_url: impl Fn(&'static str) -> Option<Url>,
        ticket: &Ticket,
    ) -> Result<HashMap<&'static str, Vec<AppleMusicTrack>>, ResolveOutcome> {
        if ticket.is_cancelled() {
            return Err(ResolveOutcome::Error);
        }
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(blocked) = guard.try_reserve(regions.len(), Instant::now()) {
                return Err(blocked);
            }
        }
        let urls: Vec<(&'static str, Url)> = regions
            .iter()
            .filter_map(|&region| build_url(region).map(|url| (region, url)))
            .collect();
        if urls.len() != regions.len() {
            return Err(ResolveOutcome::Error);
        }
        let results = join_all(
            urls.into_iter()
                .map(|(region, url)| self.get_tracks(url, region))
                .collect(),
        )
        .await;

        let mut by_region = HashMap::with_capacity(regions.len());
        let mut first_err: Option<ResolveOutcome> = None;
        for (region, outcome) in regions.iter().copied().zip(results) {
            match outcome {
                Ok(tracks) => {
                    by_region.insert(region, tracks);
                }
                Err(err) => {
                    if err == ResolveOutcome::Blocked || first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(by_region),
        }
    }

    async fn get_tracks(
        &self,
        url: Url,
        region: &'static str,
    ) -> Result<Vec<AppleMusicTrack>, ResolveOutcome> {
        let response = self
            .clients
            .client_for(SOURCE_GROUP_ID)
            .get(url)
            .timeout(CLIENT_TIMEOUT)
            .send()
            .await
            .map_err(|_| ResolveOutcome::Error)?;
        if matches!(
            response.status(),
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
        ) {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .mark_blocked(Instant::now());
            return Err(ResolveOutcome::Blocked);
        }
        if !response.status().is_success() {
            return Err(ResolveOutcome::Error);
        }
        let body = http::read_body(response)
            .await
            .ok_or(ResolveOutcome::Error)?;
        parse_tracks(&body, region).ok_or(ResolveOutcome::Error)
    }
}

fn collect_unique_ids<'a>(
    tracks: impl Iterator<Item = &'a AppleMusicTrack>,
    limit: usize,
) -> Vec<i64> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for track in tracks {
        if seen.insert(track.track_id) {
            ids.push(track.track_id);
            if ids.len() >= limit {
                break;
            }
        }
    }
    ids
}

fn merge_lookups(
    target: &mut HashMap<&'static str, Vec<AppleMusicTrack>>,
    extra: HashMap<&'static str, Vec<AppleMusicTrack>>,
) {
    for (region, tracks) in extra {
        let entry = target.entry(region).or_default();
        let mut seen: HashSet<i64> = entry.iter().map(|t| t.track_id).collect();
        for track in tracks {
            if seen.insert(track.track_id) {
                entry.push(track);
            }
        }
    }
}

fn parse_tracks(body: &[u8], region: &'static str) -> Option<Vec<AppleMusicTrack>> {
    let root: Value = serde_json::from_slice(body).ok()?;
    let results = root.get("results")?.as_array()?;
    let mut tracks = Vec::new();
    for item in results {
        let Some(object) = item.as_object() else {
            continue;
        };
        if object.get("kind").and_then(Value::as_str) != Some("song") {
            continue;
        }
        let Some(track_id) = object.get("trackId").and_then(Value::as_i64) else {
            continue;
        };
        let Some(name) = object.get("trackName").and_then(Value::as_str) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let duration_seconds = object
            .get("trackTimeMillis")
            .and_then(Value::as_f64)
            .filter(|&ms| ms > 0.0 && ms.is_finite())
            .map(|ms| ms / 1000.0);
        tracks.push(AppleMusicTrack {
            region,
            track_id,
            name: name.to_owned(),
            artist: object
                .get("artistName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            album: object
                .get("collectionName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            duration_seconds,
            genre: object
                .get("primaryGenreName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        });
    }
    Some(tracks)
}

async fn join_all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut slots: Vec<_> = futures.into_iter().map(|fut| Some(Box::pin(fut))).collect();
    let mut outputs: Vec<Option<F::Output>> = (0..slots.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (slot, output) in slots.iter_mut().zip(outputs.iter_mut()) {
            if let Some(fut) = slot.as_mut() {
                match fut.as_mut().poll(cx) {
                    std::task::Poll::Ready(val) => {
                        *output = Some(val);
                        *slot = None;
                    }
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    outputs.into_iter().map(Option::unwrap).collect()
}

#[cfg(test)]
mod tests;
