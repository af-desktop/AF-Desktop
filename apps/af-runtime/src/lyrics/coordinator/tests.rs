use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::http::{Client, Url};
use af_lyrics::retrieval::{Decision, Retrieval, TrackKey};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use super::*;
use crate::lyrics::http::ProxyClients;

struct Simulated {
    source: Source,
    delay: Duration,
    score: u8,
    answer: Option<Resolution>,
    started: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
}

struct Attempt(Arc<AtomicBool>);

impl Drop for Attempt {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Provider for Simulated {
    fn source(&self) -> Source {
        self.source
    }

    fn fetch<'a>(&'a self, _: &'a Request) -> Fetch<'a> {
        Box::pin(async {
            self.started.store(true, Ordering::Relaxed);
            let _guard = Attempt(Arc::clone(&self.dropped));
            tokio::time::sleep(self.delay).await;
            Some(ProviderMatch {
                score: self.score,
                resolution: self.answer.clone()?,
            })
        })
    }
}

struct DynamicProvider<F>
where
    F: Fn(&Request) -> Pin<Box<dyn Future<Output = Option<ProviderMatch>> + Send>> + Send + Sync,
{
    source: Source,
    handler: F,
}

impl<F> Provider for DynamicProvider<F>
where
    F: Fn(&Request) -> Pin<Box<dyn Future<Output = Option<ProviderMatch>> + Send>> + Send + Sync,
{
    fn source(&self) -> Source {
        self.source
    }

    fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
        (self.handler)(request)
    }
}

struct LrclibResponse(&'static [u8]);

impl Provider for LrclibResponse {
    fn source(&self) -> Source {
        Source::Lrclib
    }

    fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
        Box::pin(async {
            assert!(request.deadline.is_some());
            tokio::time::sleep(Duration::from_secs(1)).await;
            let matched =
                af_lyrics::lrclib::resolve(self.0, &request.album, request.parse_options())?;
            Some(ProviderMatch {
                score: matched.score,
                resolution: matched.resolution,
            })
        })
    }
}

fn request() -> Request {
    Request {
        title: "Test Song".into(),
        artist: "Test Artist".into(),
        album: String::new(),
        duration_ms: None,
        playback_source: "player".into(),
        netease_track_id: None,
        deadline: None,
        ticket: None,
    }
}

fn apple_request() -> Request {
    Request {
        title: "Matasaburo".into(),
        artist: "Yorushika".into(),
        album: "Magic Lantern".into(),
        duration_ms: Some(200_000),
        playback_source: "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App".into(),
        netease_track_id: None,
        deadline: None,
        ticket: None,
    }
}

fn request_ticket() -> (Retrieval, Ticket) {
    let mut retrieval = Retrieval::default();
    retrieval.select(Some(TrackKey::new(
        "session",
        "player",
        "Test Song",
        "Test Artist",
        "",
    )));
    let Decision::Start(ticket) = retrieval.poll(0, false) else {
        panic!("expected pending retrieval");
    };
    (retrieval, ticket)
}

fn lyrics(text: &str) -> Resolution {
    let document = af_lyrics::parse(format!("[00:01]{text}").as_bytes(), None, None, None).unwrap();
    Resolution::from_document(document).unwrap()
}

fn word_lyrics(text: &str) -> Resolution {
    let document = af_lyrics::parse(
        format!("[1000,1000](1000,1000,0){text}").as_bytes(),
        None,
        None,
        None,
    )
    .unwrap();
    assert!(document.has_word_timing());
    Resolution::from_document(document).unwrap()
}

fn simulated(source: Source, seconds: u64, score: u8, answer: Option<Resolution>) -> Simulated {
    Simulated {
        source,
        delay: Duration::from_secs(seconds),
        score,
        answer,
        started: Arc::default(),
        dropped: Arc::default(),
    }
}

fn assert_text(result: Option<Resolution>, expected: &str) {
    let Some(Resolution::Available(document)) = result else {
        panic!("expected a lyric timeline");
    };
    assert_eq!(document.lines[0].text, expected);
}

async fn matasaburo_catalog(catalog_seconds: u64) -> (Arc<AppleMusicResolver>, Arc<AtomicUsize>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let base = origin.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            counter.fetch_add(1, Ordering::SeqCst);
            let mut socket = BufReader::new(stream);
            let mut target = String::new();
            if socket.read_line(&mut target).await.unwrap_or(0) == 0 {
                continue;
            }
            loop {
                let mut line = String::new();
                if socket.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let url = base
                .join(target.split_ascii_whitespace().nth(1).unwrap_or("/"))
                .unwrap();
            let path = url.path().trim_matches('/');
            let country = url
                .query_pairs()
                .find(|(k, _)| k == "country")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            let song = match (path, country.as_str()) {
                ("search", "jp") => serde_json::json!({
                    "kind": "song",
                    "trackId": 1,
                    "trackName": "又三郎",
                    "artistName": "ヨルシカ",
                    "collectionName": "盗作",
                    "trackTimeMillis": catalog_seconds * 1000,
                    "primaryGenreName": "J-Pop"
                }),
                ("lookup", "us" | "cn") => serde_json::json!({
                    "kind": "song",
                    "trackId": 1,
                    "trackName": "Matasaburo",
                    "artistName": "Yorushika",
                    "collectionName": "Magic Lantern",
                    "trackTimeMillis": catalog_seconds * 1000,
                    "primaryGenreName": "J-Pop"
                }),
                _ => {
                    let empty = r#"{"resultCount":0,"results":[]}"#;
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{empty}",
                        empty.len()
                    );
                    let _ = socket.get_mut().write_all(reply.as_bytes()).await;
                    continue;
                }
            };
            let body = serde_json::json!({ "resultCount": 1, "results": [song] }).to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.get_mut().write_all(reply.as_bytes()).await;
        }
    });
    let client = Client::builder().no_proxy().build().unwrap();
    (
        Arc::new(AppleMusicResolver::with_clients(
            ProxyClients::fixed(client),
            origin,
        )),
        calls,
    )
}

async fn hanging_catalog() -> (Arc<AppleMusicResolver>, Arc<Notify>, Arc<Notify>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let requested = Arc::new(Notify::new());
    let closed = Arc::new(Notify::new());
    let req_flag = Arc::clone(&requested);
    let close_flag = Arc::clone(&closed);
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).await;
            req_flag.notify_waiters();
            while matches!(stream.read(&mut buf).await, Ok(n) if n > 0) {}
            close_flag.notify_waiters();
        }
    });
    let client = Client::builder().no_proxy().build().unwrap();
    (
        Arc::new(AppleMusicResolver::with_clients(
            ProxyClients::fixed(client),
            origin,
        )),
        requested,
        closed,
    )
}

#[tokio::test(start_paused = true)]
async fn preferred_timeout_leaves_budget_for_a_successful_fallback() {
    let qq = simulated(Source::QqMusic, 60, 100, None);
    let dropped = Arc::clone(&qq.dropped);
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![
            Box::new(qq),
            Box::new(LrclibResponse(br#"[{"trackName":"Test Song","artistName":"Test Artist","albumName":"","duration":180,"instrumental":false,"plainLyrics":null,"syncedLyrics":"[00:01]fallback"}]"#)),
        ],
        None,
        true,
        true,
    );
    let started = AsyncInstant::now();
    let (_owner, ticket) = request_ticket();
    assert_text(coordinator.fetch(request(), ticket).await, "fallback");
    assert!(dropped.load(Ordering::Relaxed));
    assert_eq!(started.elapsed(), Duration::from_secs(7));
}

#[tokio::test(start_paused = true)]
async fn manual_parallel_order_and_first_available_use_different_winners() {
    for (rule, expected) in [
        (OnlineRule::ParallelOrdered, "preferred"),
        (OnlineRule::ParallelFirstAvailable, "fast"),
    ] {
        let slow = simulated(Source::QqMusic, 4, 65, Some(lyrics("preferred")));
        let dropped = Arc::clone(&slow.dropped);
        let settings = SourceSettings {
            online_rule: rule,
            priority_source_ids: vec!["QQMusic".into()],
            ..SourceSettings::default()
        };
        let coordinator = Coordinator::new(
            Vec::new(),
            settings,
            vec![
                Box::new(simulated(Source::Lrclib, 1, 95, Some(lyrics("fast")))),
                Box::new(slow),
            ],
            None,
            true,
            true,
        );
        let (_owner, ticket) = request_ticket();
        let started = AsyncInstant::now();
        assert_text(coordinator.fetch(request(), ticket).await, expected);
        assert!(dropped.load(Ordering::Relaxed));
        let seconds = if rule == OnlineRule::ParallelOrdered {
            4
        } else {
            1
        };
        assert_eq!(started.elapsed(), Duration::from_secs(seconds));
    }
}

#[tokio::test(start_paused = true)]
async fn sequential_miss_preserves_confirmed_absence_and_disabled_sources_never_start() {
    let denied = simulated(Source::QqMusic, 1, 100, Some(lyrics("disabled")));
    let denied_started = Arc::clone(&denied.started);
    let settings = SourceSettings {
        enabled_source_ids: Some(vec!["Netease".into(), "LRCLIB".into()]),
        online_rule: OnlineRule::Sequential,
        ..SourceSettings::default()
    };
    let coordinator = Coordinator::new(
        Vec::new(),
        settings,
        vec![
            Box::new(denied),
            Box::new(simulated(Source::NetEase, 60, 0, None)),
            Box::new(simulated(
                Source::Lrclib,
                1,
                90,
                Some(Resolution::ConfirmedNoLyrics),
            )),
        ],
        None,
        true,
        true,
    );
    let (_owner, ticket) = request_ticket();
    let started = AsyncInstant::now();
    assert!(matches!(
        coordinator.fetch(request(), ticket).await,
        Some(Resolution::ConfirmedNoLyrics)
    ));
    assert_eq!(started.elapsed(), Duration::from_secs(6));
    assert!(!denied_started.load(Ordering::Relaxed));
}

#[tokio::test]
async fn corroborated_local_hit_skips_online_but_conservative_mode_uses_online() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("Test Artist - Test Song.lrc"),
        "[00:01]local",
    )
    .unwrap();
    for (mode, expected, online_started) in [
        (LocalMode::First, "local", false),
        (LocalMode::FallbackOnly, "online", true),
    ] {
        let online = simulated(Source::Lrclib, 0, 90, Some(lyrics("online")));
        let started = Arc::clone(&online.started);
        let coordinator = Coordinator::new(
            vec![folder.path().to_owned()],
            SourceSettings {
                local_mode: mode,
                ..SourceSettings::default()
            },
            vec![Box::new(online)],
            None,
            true,
            true,
        );
        let (_owner, ticket) = request_ticket();
        assert_text(coordinator.fetch(request(), ticket).await, expected);
        assert_eq!(started.load(Ordering::Relaxed), online_started);
    }
}

#[tokio::test]
async fn apple_music_no_catalog_request_outside_trigger() {
    let scenarios = [
        ("other_player", false, true, false, false),
        ("reliable_first", true, true, false, true),
        ("switch_off", true, false, false, false),
        ("empty_artist", true, true, true, false),
    ];
    for (name, is_apple, switch_on, empty_artist, reliable_first) in scenarios {
        let (catalog, calls) = matasaburo_catalog(200).await;
        let mut req = apple_request();
        if !is_apple {
            req.playback_source = "cloudmusic.exe".into();
        }
        if empty_artist {
            req.artist.clear();
        }
        let coordinator = Coordinator::new(
            Vec::new(),
            SourceSettings::default(),
            vec![Box::new(DynamicProvider {
                source: Source::QqMusic,
                handler: move |_| {
                    Box::pin(async move {
                        reliable_first.then(|| ProviderMatch {
                            score: 90,
                            resolution: word_lyrics("qq-reliable"),
                        })
                    })
                },
            })],
            Some(catalog),
            switch_on,
            true,
        );
        let (_owner, ticket) = request_ticket();
        let _ = coordinator.fetch(req, ticket).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0, "scenario={name}");
    }
}

#[tokio::test]
async fn apple_music_preferred_no_lyrics_still_triggers_second_round_with_catalog_duration() {
    let (catalog, _calls) = matasaburo_catalog(156).await;
    let seen = Arc::new(Mutex::new(Vec::<(String, Option<u64>)>::new()));
    let log = Arc::clone(&seen);
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![Box::new(DynamicProvider {
            source: Source::QqMusic,
            handler: move |req| {
                let title = req.title.clone();
                let dur = req.duration_ms;
                let log = Arc::clone(&log);
                Box::pin(async move {
                    log.lock().unwrap().push((title.clone(), dur));
                    if title == "又三郎" {
                        Some(ProviderMatch {
                            score: 95,
                            resolution: lyrics("original"),
                        })
                    } else {
                        Some(ProviderMatch {
                            score: 90,
                            resolution: Resolution::ConfirmedNoLyrics,
                        })
                    }
                })
            },
        })],
        Some(catalog),
        true,
        true,
    );
    let mut req = apple_request();
    req.duration_ms = Some(91_000);
    let (_owner, ticket) = request_ticket();
    assert_text(coordinator.fetch(req, ticket).await, "original");
    let entries = seen.lock().unwrap().clone();
    assert_eq!(
        entries,
        vec![
            ("Matasaburo".into(), Some(91_000)),
            ("又三郎".into(), Some(156_000))
        ]
    );
}

#[tokio::test]
async fn apple_music_default_stuck_catalog_returns_first_round_and_reliable_first_cancels_second() {
    // 1) 曲库卡死，不超过解析预算（2s）仍能返回首轮结果。
    let (catalog, _requested, closed) = hanging_catalog().await;
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![
            Box::new(simulated(Source::QqMusic, 0, 0, None)),
            Box::new(simulated(Source::Lrclib, 0, 60, Some(lyrics("first")))),
        ],
        Some(catalog),
        true,
        true,
    )
    .with_original_name_budget(Duration::from_millis(300));
    let started = AsyncInstant::now();
    let (_owner, ticket) = request_ticket();
    assert_text(coordinator.fetch(apple_request(), ticket).await, "first");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(250) && elapsed < Duration::from_secs(1),
        "expected return near 300ms budget, got {elapsed:?}"
    );
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .expect("hanging catalog socket must close promptly");

    // 2) 首轮备用源在第二轮发出曲库请求后变为可靠：立即采用首轮并撤销第二轮。
    let (catalog, requested, closed) = hanging_catalog().await;
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![
            Box::new(simulated(Source::QqMusic, 0, 50, Some(lyrics("weak-qq")))),
            Box::new(DynamicProvider {
                source: Source::Lrclib,
                handler: move |_| {
                    let requested = Arc::clone(&requested);
                    Box::pin(async move {
                        requested.notified().await;
                        Some(ProviderMatch {
                            score: 95,
                            resolution: word_lyrics("first-reliable"),
                        })
                    })
                },
            }),
        ],
        Some(catalog),
        true,
        true,
    );
    let (_owner, ticket) = request_ticket();
    assert_text(
        coordinator.fetch(apple_request(), ticket).await,
        "first-reliable",
    );
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .expect("hanging catalog socket must close promptly");
}

#[tokio::test]
async fn apple_music_local_first_and_fallback_only_match_restored_original_name() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("ヨルシカ - 又三郎.lrc"),
        "[ar:ヨルシカ]\n[ti:又三郎]\n[00:01.00]本地原名歌词",
    )
    .unwrap();
    for mode in [LocalMode::First, LocalMode::FallbackOnly] {
        let (catalog, _calls) = matasaburo_catalog(200).await;
        let coordinator = Coordinator::new(
            vec![folder.path().to_owned()],
            SourceSettings {
                local_mode: mode,
                ..SourceSettings::default()
            },
            vec![Box::new(simulated(Source::QqMusic, 0, 0, None))],
            Some(catalog),
            true,
            true,
        );
        let (_owner, ticket) = request_ticket();
        assert_text(
            coordinator.fetch(apple_request(), ticket).await,
            "本地原名歌词",
        );
    }
}

#[tokio::test]
async fn apple_music_manual_rules_pre_resolve_once_and_fallback_on_stuck_catalog() {
    for (rule, expected_text) in [
        (OnlineRule::Sequential, "qq"),
        (OnlineRule::ParallelOrdered, "qq"),
        (OnlineRule::ParallelFirstAvailable, "ne"),
    ] {
        let (catalog, _calls) = matasaburo_catalog(200).await;
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_qq = Arc::clone(&seen);
        let seen_ne = Arc::clone(&seen);
        let settings = SourceSettings {
            enabled_source_ids: Some(vec!["QQMusic".into(), "Netease".into()]),
            priority_source_ids: vec!["QQMusic".into(), "Netease".into()],
            online_rule: rule,
            local_mode: LocalMode::Disabled,
        };
        let coordinator = Coordinator::new(
            Vec::new(),
            settings,
            vec![
                Box::new(DynamicProvider {
                    source: Source::QqMusic,
                    handler: move |req| {
                        let title = req.title.clone();
                        let seen = Arc::clone(&seen_qq);
                        Box::pin(async move {
                            seen.lock().unwrap().push(format!("QQ:{title}"));
                            if rule == OnlineRule::ParallelFirstAvailable {
                                tokio::time::sleep(Duration::from_millis(120)).await;
                            }
                            (title == "又三郎").then(|| ProviderMatch {
                                score: 60,
                                resolution: lyrics("qq"),
                            })
                        })
                    },
                }),
                Box::new(DynamicProvider {
                    source: Source::NetEase,
                    handler: move |req| {
                        let title = req.title.clone();
                        let seen = Arc::clone(&seen_ne);
                        Box::pin(async move {
                            seen.lock().unwrap().push(format!("NE:{title}"));
                            (title == "又三郎").then(|| ProviderMatch {
                                score: 95,
                                resolution: lyrics("ne"),
                            })
                        })
                    },
                }),
            ],
            Some(catalog),
            true,
            true,
        );
        let (_owner, ticket) = request_ticket();
        assert_text(
            coordinator.fetch(apple_request(), ticket).await,
            expected_text,
        );
        let titles = seen.lock().unwrap().clone();
        assert!(titles.iter().all(|entry| entry.ends_with(":又三郎")));
    }

    // 手动规则解析超时时回退 SMTC 原元数据单轮取词。
    let (catalog, _req, closed) = hanging_catalog().await;
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = Arc::clone(&seen);
    let settings = SourceSettings {
        enabled_source_ids: Some(vec!["QQMusic".into()]),
        priority_source_ids: vec!["QQMusic".into()],
        online_rule: OnlineRule::Sequential,
        local_mode: LocalMode::Disabled,
    };
    let coordinator = Coordinator::new(
        Vec::new(),
        settings,
        vec![Box::new(DynamicProvider {
            source: Source::QqMusic,
            handler: move |req| {
                let title = req.title.clone();
                let log = Arc::clone(&log);
                Box::pin(async move {
                    log.lock().unwrap().push(title);
                    Some(ProviderMatch {
                        score: 70,
                        resolution: lyrics("smtc-fallback"),
                    })
                })
            },
        })],
        Some(catalog),
        true,
        true,
    )
    .with_original_name_budget(Duration::from_millis(80));
    let (_owner, ticket) = request_ticket();
    assert_text(
        coordinator.fetch(apple_request(), ticket).await,
        "smtc-fallback",
    );
    assert_eq!(*seen.lock().unwrap(), vec!["Matasaburo".to_string()]);
    tokio::time::timeout(Duration::from_secs(2), closed.notified())
        .await
        .expect("hanging catalog socket must close promptly");
}

#[tokio::test]
async fn preferred_lrc_does_not_short_circuit_when_word_by_word_is_preferred() {
    let word_doc = af_lyrics::parse(
        b"[1000,1000](1000,500,0)Word(1500,500,0)Hit",
        None,
        None,
        None,
    )
    .unwrap();
    assert!(word_doc.has_word_timing());
    let qq = simulated(Source::QqMusic, 0, 95, Some(lyrics("qq-lrc")));
    let ne = simulated(Source::NetEase, 0, 90, Resolution::from_document(word_doc));
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![Box::new(qq), Box::new(ne)],
        None,
        true,
        true,
    );
    let (_owner, ticket) = request_ticket();
    assert_text(coordinator.fetch(request(), ticket).await, "WordHit");

    let coordinator_line = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![
            Box::new(simulated(Source::QqMusic, 0, 95, Some(lyrics("qq-lrc")))),
            Box::new(simulated(Source::NetEase, 0, 90, Some(lyrics("ne-lrc")))),
        ],
        None,
        true,
        true,
    );
    let (_owner, ticket) = request_ticket();
    assert_text(coordinator_line.fetch(request(), ticket).await, "qq-lrc");
}

#[tokio::test]
async fn apple_music_first_round_lrc_does_not_hijack_second_round_word_timing() {
    // 1) 开启逐字优先时，首轮译名高分普通 LRC 不应截胡第二轮原名逐字结果。
    let (catalog, calls) = matasaburo_catalog(200).await;
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![Box::new(DynamicProvider {
            source: Source::QqMusic,
            handler: |req| {
                let title = req.title.clone();
                Box::pin(async move {
                    if title == "又三郎" {
                        Some(ProviderMatch {
                            score: 90,
                            resolution: word_lyrics("original-word"),
                        })
                    } else {
                        Some(ProviderMatch {
                            score: 85,
                            resolution: lyrics("translated-lrc"),
                        })
                    }
                })
            },
        })],
        Some(catalog),
        true,
        true,
    );
    let (_owner, ticket) = request_ticket();
    assert_text(
        coordinator.fetch(apple_request(), ticket).await,
        "original-word",
    );
    assert!(calls.load(Ordering::SeqCst) > 0);

    // 2) 关闭逐字优先时，首轮译名 85 分普通 LRC 可直接收口，不触发第二轮曲库查询。
    let (catalog_line, calls_line) = matasaburo_catalog(200).await;
    let coordinator_line = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![Box::new(DynamicProvider {
            source: Source::QqMusic,
            handler: |req| {
                let title = req.title.clone();
                Box::pin(async move {
                    if title == "又三郎" {
                        Some(ProviderMatch {
                            score: 90,
                            resolution: word_lyrics("original-word"),
                        })
                    } else {
                        Some(ProviderMatch {
                            score: 85,
                            resolution: lyrics("translated-lrc"),
                        })
                    }
                })
            },
        })],
        Some(catalog_line),
        true,
        false,
    );
    let (_owner, ticket) = request_ticket();
    assert_text(
        coordinator_line.fetch(apple_request(), ticket).await,
        "translated-lrc",
    );
    assert_eq!(calls_line.load(Ordering::SeqCst), 0);
}

fn provisional_sink() -> (
    ProvisionalSink,
    tokio::sync::mpsc::Receiver<Resolution>,
    Arc<Notify>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let wake = Arc::new(Notify::new());
    (ProvisionalSink::new(tx, Arc::clone(&wake)), rx, wake)
}

#[tokio::test(start_paused = true)]
async fn preferred_lrc_emits_provisionally_upgrades_to_kugou_word_and_skips_lrclib() {
    let lrclib = simulated(Source::Lrclib, 6, 100, Some(lyrics("slow-lrclib")));
    let lrclib_started = Arc::clone(&lrclib.started);
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![
            Box::new(simulated(Source::QqMusic, 0, 95, Some(lyrics("qq-lrc")))),
            Box::new(lrclib),
            Box::new(Simulated {
                source: Source::Kugou,
                delay: Duration::from_millis(50),
                score: 90,
                answer: Some(word_lyrics("kugou-word")),
                started: Arc::default(),
                dropped: Arc::default(),
            }),
        ],
        None,
        true,
        true,
    );
    let (sink, mut rx, _wake) = provisional_sink();
    let (_owner, ticket) = request_ticket();
    let started = AsyncInstant::now();
    let final_res = coordinator
        .fetch_progressive(request(), ticket, Some(sink))
        .await;

    assert_text(rx.try_recv().ok(), "qq-lrc");
    assert_text(final_res, "kugou-word");
    assert!(!lrclib_started.load(Ordering::Relaxed));
    assert_eq!(started.elapsed(), Duration::from_millis(50));
}

#[tokio::test(start_paused = true)]
async fn preferred_lrc_caps_word_upgrade_wait_at_short_budget() {
    let netease = simulated(Source::NetEase, 6, 95, Some(word_lyrics("late-word")));
    let netease_dropped = Arc::clone(&netease.dropped);
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![
            Box::new(simulated(Source::QqMusic, 0, 95, Some(lyrics("qq-lrc")))),
            Box::new(netease),
        ],
        None,
        true,
        true,
    );
    let (sink, mut rx, _wake) = provisional_sink();
    let (_owner, ticket) = request_ticket();
    let started = AsyncInstant::now();
    let final_res = coordinator
        .fetch_progressive(request(), ticket, Some(sink))
        .await;

    assert_text(rx.try_recv().ok(), "qq-lrc");
    assert_text(final_res, "qq-lrc");
    assert!(netease_dropped.load(Ordering::Relaxed));
    assert_eq!(started.elapsed(), WORD_UPGRADE_BUDGET);
}

#[tokio::test(start_paused = true)]
async fn preferred_miss_returns_immediately_on_playback_word_timing_and_drops_lrclib() {
    let lrclib = simulated(Source::Lrclib, 6, 100, Some(lyrics("slow-lrclib")));
    let lrclib_dropped = Arc::clone(&lrclib.dropped);
    let lrclib_started = Arc::clone(&lrclib.started);
    let netease = Simulated {
        source: Source::NetEase,
        delay: Duration::from_millis(50),
        score: 90,
        answer: Some(word_lyrics("ne-yrc")),
        started: Arc::default(),
        dropped: Arc::default(),
    };
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![
            Box::new(simulated(Source::QqMusic, 0, 0, None)),
            Box::new(netease),
            Box::new(lrclib),
        ],
        None,
        true,
        true,
    );
    let mut req = request();
    req.playback_source = "cloudmusic.exe".into();
    let (_owner, ticket) = request_ticket();
    let started = AsyncInstant::now();
    assert_text(coordinator.fetch(req, ticket).await, "ne-yrc");
    assert!(lrclib_started.load(Ordering::Relaxed));
    assert!(lrclib_dropped.load(Ordering::Relaxed));
    assert_eq!(started.elapsed(), Duration::from_millis(50));
}

#[tokio::test(start_paused = true)]
async fn preferred_miss_emits_high_score_fallback_lrc_and_races_short_window() {
    let lrclib = simulated(Source::Lrclib, 6, 100, Some(lyrics("slow-lrclib")));
    let lrclib_dropped = Arc::clone(&lrclib.dropped);
    let coordinator = Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![
            Box::new(simulated(Source::QqMusic, 0, 0, None)),
            Box::new(simulated(Source::Kugou, 0, 95, Some(lyrics("kg-lrc")))),
            Box::new(lrclib),
        ],
        None,
        true,
        true,
    );
    let (sink, mut rx, _wake) = provisional_sink();
    let (_owner, ticket) = request_ticket();
    let started = AsyncInstant::now();
    let final_res = coordinator
        .fetch_progressive(request(), ticket, Some(sink))
        .await;

    assert_text(rx.try_recv().ok(), "kg-lrc");
    assert_text(final_res, "kg-lrc");
    assert!(lrclib_dropped.load(Ordering::Relaxed));
    assert_eq!(started.elapsed(), FALLBACK_RACE_AFTER_HIT);
}

#[tokio::test(start_paused = true)]
async fn cancellation_mid_upgrade_drops_pending_and_suppresses_late_emissions() {
    let ne_started = Arc::new(Notify::new());
    let ne_started_signal = Arc::clone(&ne_started);
    let ne_dropped = Arc::new(AtomicBool::new(false));
    let ne_dropped_flag = Arc::clone(&ne_dropped);
    let coordinator = Arc::new(Coordinator::new(
        Vec::new(),
        SourceSettings::default(),
        vec![
            Box::new(simulated(Source::QqMusic, 0, 95, Some(lyrics("qq-lrc")))),
            Box::new(DynamicProvider {
                source: Source::NetEase,
                handler: move |_| {
                    let started = Arc::clone(&ne_started_signal);
                    let dropped = Arc::clone(&ne_dropped_flag);
                    Box::pin(async move {
                        let _guard = Attempt(dropped);
                        started.notify_one();
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        Some(ProviderMatch {
                            score: 98,
                            resolution: word_lyrics("late-word"),
                        })
                    })
                },
            }),
        ],
        None,
        true,
        true,
    ));
    let (sink, mut rx, _wake) = provisional_sink();
    let (mut owner, ticket) = request_ticket();
    let task = tokio::spawn({
        let coordinator = Arc::clone(&coordinator);
        let sink = sink.clone();
        async move {
            coordinator
                .fetch_progressive(request(), ticket, Some(sink))
                .await
        }
    });

    ne_started.notified().await;
    assert_text(rx.try_recv().ok(), "qq-lrc");

    owner.select(None);
    assert!(task.await.unwrap().is_none());
    assert!(ne_dropped.load(Ordering::Relaxed));
    assert!(rx.try_recv().is_err());

    // 取消后的迟到 emit 也被抑制。
    let mut owner2 = Retrieval::default();
    owner2.select(Some(TrackKey::new(
        "session",
        "player",
        "Test Song",
        "Test Artist",
        "",
    )));
    let Decision::Start(t) = owner2.poll(0, false) else {
        panic!("expected start");
    };
    owner2.select(None);
    sink.emit(&t, lyrics("should-not-arrive"));
    assert!(rx.try_recv().is_err());
}
