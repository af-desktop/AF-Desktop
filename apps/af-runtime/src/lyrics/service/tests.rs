use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use af_contract::media::{MediaSession, Timeline, Track};
use af_lyrics::arbitration::Source;

use super::*;
use crate::lyrics::coordinator::{Fetch, ProviderMatch};

fn snapshot(title: &str, generation: u64) -> MediaSnapshot {
    snapshot_with_timeline(title, generation, None)
}

fn snapshot_with_timeline(title: &str, generation: u64, duration_ms: Option<i64>) -> MediaSnapshot {
    MediaSnapshot {
        sequence: generation,
        selection: af_media::Selection {
            key: Some("session".into()),
            ..af_media::Selection::default()
        },
        sessions: vec![MediaSession {
            key: "session".into(),
            source_id: "player".into(),
            generation,
            playback: Playback::Paused,
            track: Some(Track {
                title: title.into(),
                artist: "Artist".into(),
                album: String::new(),
                artwork_available: false,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: duration_ms.map(|end_ms| Timeline {
                position_ms: 0,
                start_ms: 0,
                end_ms,
                updated_at_unix_ms: None,
            }),
            commands: Vec::new(),
        }],
        netease: None,
        kugou: None,
    }
}

fn service_with_provider(provider: Box<dyn Provider>) -> Service {
    service_with_providers(vec![provider])
}

fn service_with_providers(providers: Vec<Box<dyn Provider>>) -> Service {
    let proxy_policy = SourceProxyPolicy::default();
    let tester = SourceTester::new(proxy_policy.clone()).unwrap();
    Service {
        coordinator: Arc::new(Coordinator::new(
            Vec::new(),
            SourceSettings {
                local_mode: LocalMode::Disabled,
                ..SourceSettings::default()
            },
            providers,
            None,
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
        startup_roots: Vec::new(),
        configured: None,
        prefer_word_by_word: true,
        wake: Arc::new(Notify::new()),
        waiting_duration_gate: None,
    }
}

async fn wait_for_worker(service: &Service) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !service.worker.as_ref().unwrap().job.is_finished() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn online_configuration_skips_browser_and_video_sessions() {
    let mut service = Service::new(
        Vec::new(),
        OnlineSources {
            lrclib: true,
            ..OnlineSources::default()
        },
    )
    .unwrap();
    assert!(service.enabled());
    let mut media = snapshot("First Track", 1);
    media.sessions[0].source_id = "MSedge.exe".into();
    assert_eq!(service.observe(&media).await.state, State::Idle);
    assert!(service.worker.is_none());
    media.sessions[0].source_id = "MusicPlayer.exe".into();
    media.sessions[0].track.as_mut().unwrap().is_video = true;
    assert_eq!(service.observe(&media).await.state, State::Idle);
    assert!(service.worker.is_none());
}

#[tokio::test]
async fn paused_track_change_drops_finished_work_from_the_previous_generation() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("Artist - First Track.lrc"),
        "[00:01]First",
    )
    .unwrap();
    std::fs::write(
        folder.path().join("Artist - Second Track.lrc"),
        "[00:01]Second\n[00:02]More",
    )
    .unwrap();
    let mut service =
        Service::new(vec![folder.path().to_owned()], OnlineSources::default()).unwrap();
    // 先首读 0 时长触发暂缓，随后 0 -> 正数立即通过稳定门进入后台取词。
    assert_eq!(
        service.observe(&snapshot("First Track", 1)).await.state,
        State::Pending
    );
    assert!(service.worker.is_none());
    let first = snapshot_with_timeline("First Track", 1, Some(200_000));
    assert_eq!(service.observe(&first).await.state, State::Pending);
    wait_for_worker(&service).await;

    assert_eq!(
        service.observe(&snapshot("Second Track", 2)).await.state,
        State::Pending
    );
    let second = snapshot_with_timeline("Second Track", 2, Some(230_000));
    assert_eq!(service.observe(&second).await.state, State::Pending);
    wait_for_worker(&service).await;
    let found = service.observe(&second).await;
    assert_eq!(found.track.unwrap().generation, 2);
    assert!(matches!(
        found.state,
        State::Available { line_count: 2, .. }
    ));

    // 第一首的迟到结果没有写入历史缓存，切回时重新请求。
    assert_eq!(
        service.observe(&snapshot("First Track", 1)).await.state,
        State::Pending
    );
    assert_eq!(service.observe(&first).await.state, State::Pending);
    wait_for_worker(&service).await;
    assert!(matches!(
        service.observe(&first).await.state,
        State::Available { line_count: 1, .. }
    ));
}

#[tokio::test(start_paused = true)]
async fn duration_gate_waits_for_stability_or_previous_track_confirmation_before_fetching() {
    struct CountingProvider(Arc<AtomicUsize>);
    impl Provider for CountingProvider {
        fn source(&self) -> Source {
            Source::Lrclib
        }
        fn fetch<'a>(&'a self, _: &'a Request) -> Fetch<'a> {
            Box::pin(async {
                self.0.fetch_add(1, Ordering::SeqCst);
                let doc = af_lyrics::parse(b"[00:01]Line", None, None, None).unwrap();
                Some(ProviderMatch {
                    score: 95,
                    resolution: Resolution::from_document(doc).unwrap(),
                })
            })
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let mut service = service_with_provider(Box::new(CountingProvider(Arc::clone(&calls))));

    // 首帧 250s 暂缓；200ms 持续稳定后才开始一次取词；后续时间轴变化不再重取。
    let track1 = snapshot_with_timeline("Track 1", 1, Some(250_000));
    assert_eq!(service.observe(&track1).await.state, State::Pending);
    assert!(service.worker.is_none());
    tokio::time::advance(Duration::from_millis(199)).await;
    assert_eq!(service.observe(&track1).await.state, State::Pending);
    assert!(service.worker.is_none());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(service.observe(&track1).await.state, State::Pending);
    assert!(service.worker.is_some());
    tokio::task::yield_now().await;
    assert!(matches!(
        service.observe(&track1).await.state,
        State::Available { .. }
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 已有歌词后时间轴再变化也不重新触发请求。
    let updated = snapshot_with_timeline("Track 1", 1, Some(255_000));
    assert!(matches!(
        service.observe(&updated).await.state,
        State::Available { .. }
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 第二首延续上一首稳定时长（250s）：需延长至 500ms 才放行。
    let track2 = snapshot_with_timeline("Track 2", 2, Some(250_000));
    assert_eq!(service.observe(&track2).await.state, State::Pending);
    assert!(service.worker.is_none());
    tokio::time::advance(Duration::from_millis(499)).await;
    assert_eq!(service.observe(&track2).await.state, State::Pending);
    assert!(service.worker.is_none());
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(service.observe(&track2).await.state, State::Pending);
    assert!(service.worker.is_some());
}

#[tokio::test(start_paused = true)]
async fn timeline_completion_reevaluates_failed_no_duration_attempt_once() {
    struct DurationDependentProvider(Arc<Mutex<Vec<Option<u64>>>>);
    impl Provider for DurationDependentProvider {
        fn source(&self) -> Source {
            Source::Lrclib
        }
        fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
            let dur = request.duration_ms;
            let log = Arc::clone(&self.0);
            Box::pin(async move {
                log.lock().unwrap().push(dur);
                dur.map(|_| {
                    let doc = af_lyrics::parse(b"[00:01]Resolved", None, None, None).unwrap();
                    ProviderMatch {
                        score: 95,
                        resolution: Resolution::from_document(doc).unwrap(),
                    }
                })
            })
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut service = service_with_provider(Box::new(DurationDependentProvider(Arc::clone(&seen))));

    // 首帧与前 1 秒都没有时长：满 1 秒上限后发一次无时长请求并失败进入 Paused。
    let no_timeline = snapshot("Delayed Track", 1);
    assert_eq!(service.observe(&no_timeline).await.state, State::Pending);
    tokio::time::advance(Duration::from_millis(1_000)).await;
    assert_eq!(service.observe(&no_timeline).await.state, State::Pending);
    tokio::task::yield_now().await;
    assert_eq!(service.observe(&no_timeline).await.state, State::Paused);

    // 随后播放器补齐有效时间轴：立即重评并带时长重试成功。
    let with_timeline = snapshot_with_timeline("Delayed Track", 1, Some(210_000));
    assert_eq!(service.observe(&with_timeline).await.state, State::Pending);
    tokio::task::yield_now().await;
    assert!(matches!(
        service.observe(&with_timeline).await.state,
        State::Available { .. }
    ));
    assert_eq!(*seen.lock().unwrap(), vec![None, Some(210_000)]);
}

#[tokio::test(start_paused = true)]
async fn timeline_completion_retry_preserves_other_cached_tracks_and_cooldowns() {
    type FetchCalls = Arc<Mutex<Vec<(String, Option<u64>)>>>;
    struct SelectiveProvider(FetchCalls);
    impl Provider for SelectiveProvider {
        fn source(&self) -> Source {
            Source::Lrclib
        }
        fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
            let title = request.title.clone();
            let dur = request.duration_ms;
            let log = Arc::clone(&self.0);
            Box::pin(async move {
                log.lock().unwrap().push((title.clone(), dur));
                if title == "Failed Track" {
                    return None;
                }
                dur.map(|_| {
                    let doc =
                        af_lyrics::parse(format!("[00:01]{title}").as_bytes(), None, None, None)
                            .unwrap();
                    ProviderMatch {
                        score: 95,
                        resolution: Resolution::from_document(doc).unwrap(),
                    }
                })
            })
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut service = service_with_provider(Box::new(SelectiveProvider(Arc::clone(&seen))));

    // 1) 缓存第一首歌的歌词。
    let cached = snapshot_with_timeline("Cached Track", 1, Some(180_000));
    assert_eq!(service.observe(&cached).await.state, State::Pending);
    tokio::time::advance(Duration::from_millis(200)).await;
    assert_eq!(service.observe(&cached).await.state, State::Pending);
    tokio::task::yield_now().await;
    assert!(matches!(
        service.observe(&cached).await.state,
        State::Available { .. }
    ));

    // 2) 记录另一首失败曲目的失败/暂停状态。
    let failed = snapshot_with_timeline("Failed Track", 2, Some(190_000));
    assert_eq!(service.observe(&failed).await.state, State::Pending);
    tokio::time::advance(Duration::from_millis(200)).await;
    assert_eq!(service.observe(&failed).await.state, State::Pending);
    tokio::task::yield_now().await;
    assert_eq!(service.observe(&failed).await.state, State::Paused);

    // 3) 第三首无时长失败后时间轴补齐触发重查并成功。
    let delayed_no_dur = snapshot("Delayed Track", 3);
    assert_eq!(service.observe(&delayed_no_dur).await.state, State::Pending);
    tokio::time::advance(Duration::from_millis(1_000)).await;
    assert_eq!(service.observe(&delayed_no_dur).await.state, State::Pending);
    tokio::task::yield_now().await;
    assert_eq!(service.observe(&delayed_no_dur).await.state, State::Paused);

    let delayed_with_dur = snapshot_with_timeline("Delayed Track", 3, Some(210_000));
    assert_eq!(
        service.observe(&delayed_with_dur).await.state,
        State::Pending
    );
    tokio::task::yield_now().await;
    assert!(matches!(
        service.observe(&delayed_with_dur).await.state,
        State::Available { .. }
    ));

    // 4) 切回第一首仍直接命中历史缓存，切回第二首仍保持失败暂停态，均不触发重复请求。
    let cached_again = snapshot_with_timeline("Cached Track", 4, Some(180_000));
    assert!(matches!(
        service.observe(&cached_again).await.state,
        State::Available { .. }
    ));
    assert!(service.worker.is_none());

    let failed_again = snapshot_with_timeline("Failed Track", 5, Some(190_000));
    assert_eq!(service.observe(&failed_again).await.state, State::Pending);
    tokio::time::advance(Duration::from_millis(200)).await;
    assert_eq!(service.observe(&failed_again).await.state, State::Paused);
    assert!(service.worker.is_none());

    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            ("Cached Track".into(), Some(180_000)),
            ("Failed Track".into(), Some(190_000)),
            ("Delayed Track".into(), None),
            ("Delayed Track".into(), Some(210_000)),
        ]
    );
}

#[tokio::test]
async fn configure_forwards_proxy_overrides_and_apple_music_flag() {
    let mut service = Service::new(
        Vec::new(),
        OnlineSources {
            lrclib: true,
            ..OnlineSources::default()
        },
    )
    .unwrap();
    assert!(!service.proxy_policy.uses_proxy("Netease"));
    assert!(service.proxy_policy.uses_proxy("LRCLIB"));
    assert!(service.proxy_policy.uses_proxy("AppleMusic"));

    let settings = LyricsSettings {
        apple_music_original_name: false,
        source_proxy: BTreeMap::from([
            ("Netease".into(), true),
            ("LRCLIB".into(), false),
            ("AppleMusic".into(), false),
        ]),
        ..LyricsSettings::default()
    };
    service.configure(&settings, true);
    assert!(service.proxy_policy.uses_proxy("Netease"));
    assert!(service.proxy_policy.uses_proxy("NeteaseSearch"));
    assert!(!service.proxy_policy.uses_proxy("LRCLIB"));
    assert!(!service.proxy_policy.uses_proxy("AppleMusic"));
    assert_eq!(service.configured.as_ref(), Some(&(settings, true)));
}

#[tokio::test(start_paused = true)]
async fn fast_provisional_lrc_visible_immediately_then_upgrades_to_word_timing() {
    struct FastLrc;
    impl Provider for FastLrc {
        fn source(&self) -> Source {
            Source::QqMusic
        }
        fn fetch<'a>(&'a self, _: &'a Request) -> Fetch<'a> {
            Box::pin(async {
                let doc = af_lyrics::parse(b"[00:01]fast-lrc", None, None, None).unwrap();
                Some(ProviderMatch {
                    score: 95,
                    resolution: Resolution::from_document(doc).unwrap(),
                })
            })
        }
    }

    struct SlowWord(Arc<Notify>);
    impl Provider for SlowWord {
        fn source(&self) -> Source {
            Source::Kugou
        }
        fn fetch<'a>(&'a self, _: &'a Request) -> Fetch<'a> {
            let release = Arc::clone(&self.0);
            Box::pin(async move {
                release.notified().await;
                let doc = af_lyrics::parse(
                    b"[1000,1000](1000,500,0)Word(1500,500,0)Hit",
                    None,
                    None,
                    None,
                )
                .unwrap();
                Some(ProviderMatch {
                    score: 90,
                    resolution: Resolution::from_document(doc).unwrap(),
                })
            })
        }
    }

    let release_word = Arc::new(Notify::new());
    let mut service = service_with_providers(vec![
        Box::new(FastLrc),
        Box::new(SlowWord(Arc::clone(&release_word))),
    ]);

    let track = snapshot_with_timeline("Upgrade Song", 1, Some(200_000));
    assert_eq!(service.observe(&track).await.state, State::Pending);
    tokio::time::advance(Duration::from_millis(200)).await;
    assert_eq!(service.observe(&track).await.state, State::Pending);
    assert!(service.worker.is_some());

    // 临时 LRC 先于逐字源到达，立即通过 ready + poll_active_update 对外可见。
    tokio::time::timeout(Duration::from_secs(1), service.ready())
        .await
        .unwrap();
    let provisional = service.poll_active_update().await.unwrap();
    assert!(matches!(provisional.state, State::Available { .. }));
    assert!(!service.cached_document().unwrap().has_word_timing());
    assert_eq!(service.cached_document().unwrap().lines[0].text, "fast-lrc");
    assert!(service.worker.is_some());

    // 逐字源完成后平滑升级为逐字文档。
    release_word.notify_one();
    tokio::time::timeout(Duration::from_secs(1), service.ready())
        .await
        .unwrap();
    let upgraded = service.poll_active_update().await.unwrap();
    assert!(matches!(upgraded.state, State::Available { .. }));
    let doc = service.cached_document().unwrap();
    assert!(doc.has_word_timing());
    assert_eq!(doc.lines[0].text, "WordHit");
    assert!(service.worker.is_none());
}

#[tokio::test(start_paused = true)]
async fn rapid_track_switch_cancels_in_flight_upgrade_without_cross_track_bleed() {
    struct PerTrackProvider;
    impl Provider for PerTrackProvider {
        fn source(&self) -> Source {
            Source::QqMusic
        }
        fn fetch<'a>(&'a self, req: &'a Request) -> Fetch<'a> {
            let title = req.title.clone();
            Box::pin(async move {
                let doc = af_lyrics::parse(format!("[00:01]{title}").as_bytes(), None, None, None)
                    .unwrap();
                Some(ProviderMatch {
                    score: 95,
                    resolution: Resolution::from_document(doc).unwrap(),
                })
            })
        }
    }

    struct SlowUpgrade(Arc<Notify>);
    impl Provider for SlowUpgrade {
        fn source(&self) -> Source {
            Source::NetEase
        }
        fn fetch<'a>(&'a self, req: &'a Request) -> Fetch<'a> {
            let title = req.title.clone();
            let release = Arc::clone(&self.0);
            Box::pin(async move {
                if title == "Track A" {
                    release.notified().await;
                }
                let doc = af_lyrics::parse(
                    format!("[1000,1000](1000,500,0){title}").as_bytes(),
                    None,
                    None,
                    None,
                )
                .unwrap();
                Some(ProviderMatch {
                    score: 95,
                    resolution: Resolution::from_document(doc).unwrap(),
                })
            })
        }
    }

    let release_a = Arc::new(Notify::new());
    let mut service = service_with_providers(vec![
        Box::new(PerTrackProvider),
        Box::new(SlowUpgrade(Arc::clone(&release_a))),
    ]);

    let track_a = snapshot_with_timeline("Track A", 1, Some(200_000));
    assert_eq!(service.observe(&track_a).await.state, State::Pending);
    tokio::time::advance(Duration::from_millis(200)).await;
    assert_eq!(service.observe(&track_a).await.state, State::Pending);
    tokio::time::timeout(Duration::from_secs(1), service.ready())
        .await
        .unwrap();
    let prov_a = service.poll_active_update().await.unwrap();
    assert!(matches!(prov_a.state, State::Available { .. }));
    assert_eq!(service.cached_document().unwrap().lines[0].text, "Track A");

    // 切到 Track B 时应撤销 Track A 的在途逐字升级，并释放可能迟到的通知。
    let track_b = snapshot_with_timeline("Track B", 2, Some(220_000));
    assert_eq!(service.observe(&track_b).await.state, State::Pending);
    release_a.notify_one();
    tokio::time::advance(Duration::from_millis(200)).await;
    assert_eq!(service.observe(&track_b).await.state, State::Pending);
    wait_for_worker(&service).await;
    let final_b = service.observe(&track_b).await;
    assert_eq!(final_b.track.unwrap().generation, 2);
    assert!(matches!(final_b.state, State::Available { .. }));
    let doc_b = service.cached_document().unwrap();
    assert!(doc_b.has_word_timing());
    assert_eq!(doc_b.lines[0].text, "Track B");
}
