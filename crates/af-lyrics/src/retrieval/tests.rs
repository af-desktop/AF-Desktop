use super::*;

fn track(title: &str) -> TrackKey {
    TrackKey::new("session", "cloudmusic.exe", title, "artist", "album")
}

fn start(retrieval: &mut Retrieval, now_ms: u64, playing: bool) -> Ticket {
    match retrieval.poll(now_ms, playing) {
        Decision::Start(ticket) => ticket,
        state => panic!("expected a new request, got {state:?}"),
    }
}

#[test]
fn paused_first_attempt_then_ten_failures_with_exponential_backoff() {
    let mut retrieval = Retrieval::default();
    retrieval.select(Some(track("song")));
    let first = start(&mut retrieval, 0, false);
    assert!(matches!(retrieval.poll(1, true), Decision::Pending));
    let mut now = 1_000;
    assert!(retrieval.complete(&first, None, now));

    let retry_delays = [
        2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000, 30_000, 30_000,
    ];
    for delay in retry_delays {
        assert!(matches!(
            retrieval.poll(now + delay - 1, true),
            Decision::CoolingDown { remaining_ms: 1 }
        ));
        now += delay;
        assert!(matches!(retrieval.poll(now, false), Decision::Paused));
        let ticket = start(&mut retrieval, now, true);
        assert!(retrieval.complete(&ticket, None, now));
    }

    retrieval.clear_cache();
    assert!(matches!(
        retrieval.poll(u64::MAX, true),
        Decision::Exhausted
    ));
    retrieval.select(Some(track("other")));
    start(&mut retrieval, u64::MAX, false);
    retrieval.select(Some(track("song")));
    assert!(matches!(
        retrieval.poll(u64::MAX, true),
        Decision::Exhausted
    ));
    retrieval.settings_changed();
    start(&mut retrieval, u64::MAX, false);
}

#[test]
fn confirmed_result_resets_backoff() {
    let mut retrieval = Retrieval::default();
    let doc = crate::parse(b"[00:01]line", None, None, None).unwrap();
    for resolution in [
        Resolution::from_document(doc).unwrap(),
        Resolution::ConfirmedNoLyrics,
    ] {
        retrieval.settings_changed();
        retrieval.select(Some(track("song")));

        // 连续两次失败：退避 2s -> 4s
        let t1 = start(&mut retrieval, 0, false);
        assert!(retrieval.complete(&t1, None, 100));
        assert!(matches!(
            retrieval.poll(2_099, true),
            Decision::CoolingDown { remaining_ms: 1 }
        ));
        let t2 = start(&mut retrieval, 2_100, true);
        assert!(retrieval.complete(&t2, None, 2_100));
        assert!(matches!(
            retrieval.poll(6_099, true),
            Decision::CoolingDown { remaining_ms: 1 }
        ));

        // 第三次得到确定结果后，清缓存再次失败应重新从 2s 起步
        let t3 = start(&mut retrieval, 6_100, true);
        assert!(retrieval.complete(&t3, Some(resolution), 6_100));
        retrieval.clear_cache();
        let t4 = start(&mut retrieval, 6_200, false);
        assert!(retrieval.complete(&t4, None, 6_200));
        assert!(matches!(
            retrieval.poll(8_199, true),
            Decision::CoolingDown { remaining_ms: 1 }
        ));
        assert!(matches!(retrieval.poll(8_200, true), Decision::Start(_)));
    }
}

#[test]
fn late_and_foreign_completions_cannot_replace_current_result() {
    let mut retrieval = Retrieval::default();
    let mut other = Retrieval::default();
    other.select(Some(track("song")));
    let foreign = start(&mut other, 0, true);
    retrieval.select(Some(track("song")));
    let first = start(&mut retrieval, 0, true);
    retrieval.select(Some(track("other")));
    retrieval.select(Some(track("song")));
    let second = start(&mut retrieval, 1, true);
    assert!(first.is_cancelled());
    assert!(!retrieval.complete(&first, None, 2));
    assert!(!retrieval.complete(&foreign, None, 2));

    retrieval.settings_changed();
    let third = start(&mut retrieval, 3, false);
    assert!(second.is_cancelled());
    assert!(!retrieval.complete(&second, None, 4));
    retrieval.clear_cache();
    assert!(third.is_cancelled());
    assert!(!retrieval.complete(&third, None, 5));
    let last = start(&mut retrieval, 5, false);
    assert!(retrieval.complete(&last, Some(Resolution::ConfirmedNoLyrics), 6));
    assert!(!retrieval.complete(&last, None, 7));
    assert!(matches!(
        retrieval.poll(100_000, true),
        Decision::Cached(Resolution::ConfirmedNoLyrics)
    ));

    retrieval.select(None);
    assert!(matches!(retrieval.poll(100_001, true), Decision::Idle));
    retrieval.select(Some(track("song")));
    assert!(matches!(
        retrieval.poll(100_002, false),
        Decision::Cached(Resolution::ConfirmedNoLyrics)
    ));
    drop(other);
    assert!(foreign.is_cancelled());
}

#[test]
fn executable_alias_preserves_request_and_result() {
    let mut retrieval = Retrieval::default();
    retrieval.select(Some(track("song")));
    let first = start(&mut retrieval, 0, false);
    let canonical = TrackKey::new("session", " cloudmusic ", "song", "artist", "album");
    retrieval.select(Some(canonical));
    assert!(!first.is_cancelled());
    assert!(matches!(retrieval.poll(1, false), Decision::Pending));
    let document = crate::parse(b"[00:01]line", None, None, Some(8_000)).unwrap();
    let resolution = Resolution::from_document(document);
    assert!(retrieval.complete(&first, resolution, 2));
    retrieval.select(Some(track("other")));
    retrieval.select(Some(track("song")));
    let Decision::Cached(Resolution::Available(document)) = retrieval.poll(3, false) else {
        panic!("expected the cached timeline");
    };
    assert_eq!(document.lines[0].end_ms, 8_000);
}

#[test]
fn history_has_entry_and_byte_limits() {
    let mut retrieval = Retrieval::default();
    for index in 0..=MAX_ENTRIES {
        retrieval.select(Some(track(&index.to_string())));
        let ticket = start(&mut retrieval, index as u64, true);
        assert!(retrieval.complete(&ticket, Some(Resolution::ConfirmedNoLyrics), index as u64));
    }
    retrieval.select(Some(track("0")));
    let ticket = start(&mut retrieval, 100, false);
    let mut oversized = crate::parse(b"[00:01]line", None, None, None).unwrap();
    oversized.lines[0].text.reserve_exact(MAX_CACHE_BYTES);
    assert!(retrieval.complete(&ticket, Resolution::from_document(oversized), 101));
    assert!(matches!(retrieval.poll(102, true), Decision::Cached(_)));
    retrieval.select(Some(track("other")));
    retrieval.select(Some(track("0")));
    start(&mut retrieval, 103, false);
    for title in ["large 1", "large 2"] {
        retrieval.select(Some(track(title)));
        let ticket = start(&mut retrieval, 104, false);
        let mut document = crate::parse(b"[00:01]line", None, None, None).unwrap();
        document.lines[0].text.reserve_exact(3 * 1024 * 1024);
        assert!(retrieval.complete(&ticket, Resolution::from_document(document), 105));
    }
    retrieval.select(Some(track("large 1")));
    let pending = start(&mut retrieval, 106, true);
    assert!(retrieval.prune_history() > 0);
    assert!(!pending.is_cancelled());
    assert!(retrieval.complete(&pending, Some(Resolution::ConfirmedNoLyrics), 107));
    assert_eq!(retrieval.prune_history(), 1);
    assert!(matches!(
        retrieval.poll(108, true),
        Decision::Cached(Resolution::ConfirmedNoLyrics)
    ));
}
