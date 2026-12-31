//! 自动取词的请求生命周期、结果缓存与重试预算。调用方提供单调时钟。

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Content, Document, Line, Word};

const MAX_ENTRIES: usize = 64;
const MAX_CACHE_BYTES: usize = 4 * 1024 * 1024;
const MAX_ATTEMPTS: u8 = 10;
const MAX_RETRY_DELAY_MS: u64 = 30_000;

/// 首次失败冷却 2 秒，之后翻倍，30 秒封顶。
pub fn retry_delay_ms(consecutive_failures: u8) -> u64 {
    match consecutive_failures {
        0 => 0,
        1..=4 => (1u64 << consecutive_failures) * 1_000,
        _ => MAX_RETRY_DELAY_MS,
    }
}

/// 缓存键采用会话、来源和曲目元数据。播放器补报时长时可复用原有歌词。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackKey {
    session: String,
    source: String,
    title: String,
    artist: String,
    album: String,
    source_track_id: Option<String>,
}

impl TrackKey {
    pub fn new(session: &str, source: &str, title: &str, artist: &str, album: &str) -> Self {
        let source = source.trim();
        let source = match source.rsplit_once('.') {
            Some((name, suffix)) if suffix.eq_ignore_ascii_case("exe") => name,
            _ => source,
        };
        Self {
            session: session.into(),
            source: source.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            source_track_id: None,
        }
    }

    /// 保留独立来源的稳定曲目 ID，区分元数据恰好相同的两条录音。
    pub fn with_source_track_id(mut self, id: Option<&str>) -> Self {
        self.source_track_id = id.map(str::to_owned);
        self
    }
}

/// 取词已得到确定结果。暂时失败不会进入结果缓存。
#[derive(Clone, Debug)]
pub enum Resolution {
    Available(Arc<Document>),
    ConfirmedNoLyrics,
}

impl Resolution {
    pub fn from_document(document: Document) -> Option<Self> {
        match document.content {
            Content::ConfirmedNoLyrics => Some(Self::ConfirmedNoLyrics),
            Content::Missing => None,
            _ if !document.lines.is_empty() => Some(Self::Available(Arc::new(document))),
            _ => None,
        }
    }

    fn bytes(&self) -> usize {
        let Self::Available(document) = self else {
            return size_of::<Self>();
        };
        let line_data = document.lines.iter().map(|line| {
            line.text.capacity()
                + line.translation.as_ref().map_or(0, String::capacity)
                + line.romanization.as_ref().map_or(0, String::capacity)
                + line.words.capacity() * size_of::<Word>()
                + line
                    .words
                    .iter()
                    .map(|word| word.text.capacity())
                    .sum::<usize>()
        });
        size_of::<Document>()
            + document.lines.capacity() * size_of::<Line>()
            + line_data.sum::<usize>()
    }
}

/// 交给后台请求的句柄。切曲、清理或释放所有者时，后台可通过此句柄停止。
#[derive(Clone, Debug)]
pub struct Ticket(Arc<AtomicBool>);

impl Ticket {
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
pub enum Decision {
    Idle,
    Start(Ticket),
    Pending,
    Paused,
    CoolingDown { remaining_ms: u64 },
    Exhausted,
    Cached(Resolution),
}

struct Failure {
    attempts: u8,
    completed_at_ms: u64,
}

/// 由应用服务串行驱动。每个实例持有一个选中曲目及其在途请求。
#[derive(Default)]
pub struct Retrieval {
    track: Option<TrackKey>,
    pending: Option<Ticket>,
    active_result: Option<Resolution>,
    results: VecDeque<(TrackKey, Resolution, usize)>,
    result_bytes: usize,
    failures: VecDeque<(TrackKey, Failure)>,
}

impl Retrieval {
    /// 更新选中曲目。重复观察同一个键时保留当前请求。
    pub fn select(&mut self, track: Option<TrackKey>) {
        if self.track != track {
            self.cancel_pending();
            self.active_result = None;
            self.track = track;
        }
    }

    /// 首次请求可在暂停时开始。失败后只在播放中且冷却结束时开始下一轮。
    pub fn poll(&mut self, now_ms: u64, playing: bool) -> Decision {
        if let Some(result) = self.cached() {
            return Decision::Cached(result);
        }
        let Some(track) = &self.track else {
            return Decision::Idle;
        };
        if self.pending.is_some() {
            return Decision::Pending;
        }
        if let Some(index) = self.failures.iter().position(|(key, _)| key == track) {
            let entry = self.failures.remove(index).unwrap();
            let delay_ms = retry_delay_ms(entry.1.attempts);
            let remaining_ms =
                delay_ms.saturating_sub(now_ms.saturating_sub(entry.1.completed_at_ms));
            let attempts = entry.1.attempts;
            self.failures.push_back(entry);
            if attempts >= MAX_ATTEMPTS {
                return Decision::Exhausted;
            }
            if !playing {
                return Decision::Paused;
            }
            if remaining_ms > 0 {
                return Decision::CoolingDown { remaining_ms };
            }
        }
        let ticket = Ticket(Arc::new(AtomicBool::new(false)));
        self.pending = Some(ticket.clone());
        Decision::Start(ticket)
    }

    /// 复用当前曲目的结果，不启动请求。后台工作槽占用时仍可查询。
    pub fn cached(&mut self) -> Option<Resolution> {
        if let Some(result) = &self.active_result {
            return Some(result.clone());
        }
        let track = self.track.as_ref()?;
        let index = self.results.iter().position(|(key, _, _)| key == track)?;
        let entry = self.results.remove(index).unwrap();
        let result = entry.1.clone();
        self.results.push_back(entry);
        self.active_result = Some(result.clone());
        Some(result)
    }

    fn upsert_cache(&mut self, track: TrackKey, result: Resolution) {
        if let Some(index) = self.results.iter().position(|(key, _, _)| key == &track)
            && let Some((_, _, old_bytes)) = self.results.remove(index)
        {
            self.result_bytes = self.result_bytes.saturating_sub(old_bytes);
        }
        let bytes = result.bytes();
        if bytes <= MAX_CACHE_BYTES {
            while self.results.len() >= MAX_ENTRIES || self.result_bytes + bytes > MAX_CACHE_BYTES {
                if let Some((_, _, removed_bytes)) = self.results.pop_front() {
                    self.result_bytes = self.result_bytes.saturating_sub(removed_bytes);
                }
            }
            self.result_bytes += bytes;
            self.results.push_back((track, result.clone(), bytes));
        }
        // 超出历史缓存预算的时间轴仍可用于当前曲目，切曲后释放。
        self.active_result = Some(result);
    }

    /// 在当前在途请求仍有效时先发布可用临时结果并更新缓存，不结束 pending 状态，供后续逐字源平滑升级。
    pub fn update_provisional(&mut self, ticket: &Ticket, result: Resolution) -> bool {
        if ticket.is_cancelled()
            || self
                .pending
                .as_ref()
                .is_none_or(|pending| !Arc::ptr_eq(&pending.0, &ticket.0))
        {
            return false;
        }
        let track = self
            .track
            .as_ref()
            .expect("pending request has an active track")
            .clone();
        self.failures.retain(|(key, _)| key != &track);
        self.upsert_cache(track, result);
        true
    }

    /// 仅接纳本所有者当前请求的结果。失败以 `None` 表示，从完成时起计算冷却。
    pub fn complete(&mut self, ticket: &Ticket, result: Option<Resolution>, now_ms: u64) -> bool {
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| !Arc::ptr_eq(&pending.0, &ticket.0))
        {
            return false;
        }
        self.pending = None;
        let track = self
            .track
            .as_ref()
            .expect("pending request has an active track")
            .clone();
        let previous = self
            .failures
            .iter()
            .position(|(key, _)| key == &track)
            .and_then(|index| self.failures.remove(index));
        if let Some(result) = result {
            self.upsert_cache(track, result);
        } else if self.active_result.is_none() {
            // 同一请求尚未交付可用临时结果时，按失败计算重试冷却。
            if self.failures.len() == MAX_ENTRIES {
                self.failures.pop_front();
            }
            self.failures.push_back((
                track,
                Failure {
                    attempts: previous.map_or(1, |(_, failure)| failure.attempts + 1),
                    completed_at_ms: now_ms,
                },
            ));
        }
        true
    }

    /// 释放可重建时间轴并取消在途请求，保留每曲的失败次数和冷却截止时间。
    pub fn clear_cache(&mut self) {
        self.cancel_pending();
        self.active_result = None;
        self.results.clear();
        self.result_bytes = 0;
    }

    /// 释放历史时间轴，当前曲目的结果、请求和冷却保持有效。
    pub fn prune_history(&mut self) -> usize {
        if self.active_result.is_none() {
            let _ = self.cached();
        }
        let entries = std::mem::take(&mut self.results).len();
        self.result_bytes = 0;
        entries
    }

    /// 仅清理指定曲目的失败计数与冷却状态，保留其他已缓存歌词。
    pub fn clear_failure(&mut self, track: &TrackKey) {
        self.failures.retain(|(key, _)| key != track);
    }

    /// 取词相关设置变化后按新设置重新开始。呈现设置无需调用。
    pub fn settings_changed(&mut self) {
        self.clear_cache();
        self.failures.clear();
    }

    fn cancel_pending(&mut self) {
        if let Some(ticket) = self.pending.take() {
            ticket.0.store(true, Ordering::Release);
        }
    }
}

impl Drop for Retrieval {
    fn drop(&mut self) {
        self.cancel_pending();
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod clear_failure_tests {
    use super::*;

    fn track(title: &str) -> TrackKey {
        TrackKey::new("session", "cloudmusic.exe", title, "artist", "album")
    }

    #[test]
    fn clear_failure_only_resets_target_track_and_preserves_other_cache_and_cooldowns() {
        let mut retrieval = Retrieval::default();
        let cached_track = track("cached");
        let failed_track = track("failed");
        let other_failed = track("other-failed");

        // 缓存第一首歌的歌词。
        retrieval.select(Some(cached_track.clone()));
        let Decision::Start(t1) = retrieval.poll(0, true) else {
            panic!("expected start for cached track");
        };
        let doc = crate::parse(b"[00:01]cached line", None, None, None).unwrap();
        assert!(retrieval.complete(&t1, Resolution::from_document(doc), 10));

        // 另两首歌失败进入冷却。
        retrieval.select(Some(other_failed.clone()));
        let Decision::Start(t2) = retrieval.poll(20, true) else {
            panic!("expected start for other failed track");
        };
        assert!(retrieval.complete(&t2, None, 30));

        retrieval.select(Some(failed_track.clone()));
        let Decision::Start(t3) = retrieval.poll(40, true) else {
            panic!("expected start for target failed track");
        };
        assert!(retrieval.complete(&t3, None, 50));
        assert!(matches!(
            retrieval.poll(100, true),
            Decision::CoolingDown { .. }
        ));

        // 仅清理 failed_track 的失败态。
        retrieval.clear_failure(&failed_track);
        assert!(matches!(retrieval.poll(100, false), Decision::Start(_)));

        // other_failed 的冷却不受影响。
        retrieval.select(Some(other_failed));
        assert!(matches!(
            retrieval.poll(100, true),
            Decision::CoolingDown { .. }
        ));

        // cached_track 的历史缓存保持完整。
        retrieval.select(Some(cached_track));
        assert!(matches!(
            retrieval.poll(100, false),
            Decision::Cached(Resolution::Available(_))
        ));
    }
}

#[cfg(test)]
mod provisional_tests {
    use super::*;

    fn track(title: &str) -> TrackKey {
        TrackKey::new("session", "cloudmusic.exe", title, "artist", "album")
    }

    fn lrc(text: &str) -> Resolution {
        let doc = crate::parse(format!("[00:01]{text}").as_bytes(), None, None, None).unwrap();
        Resolution::from_document(doc).unwrap()
    }

    #[test]
    fn provisional_upgrade_replaces_cache_entry_in_place_without_byte_drift() {
        let mut retrieval = Retrieval::default();
        retrieval.select(Some(track("song")));
        let Decision::Start(ticket) = retrieval.poll(0, true) else {
            panic!("expected start");
        };

        let first = lrc("line");
        assert!(retrieval.update_provisional(&ticket, first.clone()));
        assert!(retrieval.pending.is_some());
        assert_eq!(retrieval.results.len(), 1);
        assert_eq!(retrieval.result_bytes, first.bytes());

        let upgraded = Resolution::from_document(
            crate::parse(
                b"[1000,1000](1000,500,0)Word(1500,500,0)Up",
                None,
                None,
                None,
            )
            .unwrap(),
        )
        .unwrap();
        let upgraded_bytes = upgraded.bytes();
        assert!(retrieval.complete(&ticket, Some(upgraded), 50));
        assert!(retrieval.pending.is_none());
        assert_eq!(retrieval.results.len(), 1);
        assert_eq!(retrieval.result_bytes, upgraded_bytes);
        let Some(Resolution::Available(doc)) = retrieval.cached() else {
            panic!("expected upgraded document");
        };
        assert!(doc.has_word_timing());
        assert_eq!(doc.lines[0].text, "WordUp");
    }

    #[test]
    fn track_switch_cancels_ticket_and_rejects_late_provisional_and_complete() {
        let mut retrieval = Retrieval::default();
        retrieval.select(Some(track("first")));
        let Decision::Start(ticket_a) = retrieval.poll(0, true) else {
            panic!("expected start for first");
        };

        retrieval.select(Some(track("second")));
        assert!(ticket_a.is_cancelled());
        assert!(!retrieval.update_provisional(&ticket_a, lrc("stale-provisional")));
        assert!(!retrieval.complete(&ticket_a, Some(lrc("stale-final")), 20));
        assert!(retrieval.cached().is_none());
        assert!(retrieval.results.is_empty());
        assert_eq!(retrieval.result_bytes, 0);
    }

    #[test]
    fn provisional_followed_by_none_preserves_result_without_cooldown() {
        let mut retrieval = Retrieval::default();
        retrieval.select(Some(track("song")));
        let Decision::Start(ticket) = retrieval.poll(0, true) else {
            panic!("expected start");
        };

        assert!(retrieval.update_provisional(&ticket, lrc("fast-lrc")));
        assert!(retrieval.complete(&ticket, None, 100));
        assert!(retrieval.failures.is_empty());
        let Decision::Cached(Resolution::Available(doc)) = retrieval.poll(101, true) else {
            panic!("expected cached provisional result");
        };
        assert_eq!(doc.lines[0].text, "fast-lrc");
    }
}
