use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use af_lyrics::retrieval::{Decision, Retrieval, TrackKey};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use super::*;

fn base_request() -> Request {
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

fn track(region: &'static str, id: i64, name: &str, artist: &str, seconds: f64) -> AppleMusicTrack {
    AppleMusicTrack {
        region,
        track_id: id,
        name: name.into(),
        artist: artist.into(),
        album: String::new(),
        duration_seconds: Some(seconds),
        genre: "J-Pop".into(),
    }
}

fn names(items: Vec<AppleMusicTrack>) -> HashMap<&'static str, AppleMusicTrack> {
    items.into_iter().map(|item| (item.region, item)).collect()
}

fn online_result(
    source: af_lyrics::arbitration::Source,
    score: u8,
    text: &str,
) -> (OnlineResult, Resolution) {
    let doc = af_lyrics::parse(format!("[00:01]{text}").as_bytes(), None, None, None).unwrap();
    (
        OnlineResult {
            source,
            outcome: OnlineOutcome::Available {
                score,
                has_word_timing: false,
            },
        },
        Resolution::from_document(doc).unwrap(),
    )
}

fn online_word_result(
    source: af_lyrics::arbitration::Source,
    score: u8,
    text: &str,
) -> (OnlineResult, Resolution) {
    let doc = af_lyrics::parse(
        format!("[1000,1000](1000,1000,0){text}").as_bytes(),
        None,
        None,
        None,
    )
    .unwrap();
    assert!(doc.has_word_timing());
    (
        OnlineResult {
            source,
            outcome: OnlineOutcome::Available {
                score,
                has_word_timing: true,
            },
        },
        Resolution::from_document(doc).unwrap(),
    )
}

fn no_lyrics_result(
    source: af_lyrics::arbitration::Source,
    score: u8,
) -> (OnlineResult, Resolution) {
    (
        OnlineResult {
            source,
            outcome: OnlineOutcome::ConfirmedNoLyrics { score },
        },
        Resolution::ConfirmedNoLyrics,
    )
}

fn local_match(confidence: Confidence, score: u8, text: &str) -> LocalMatch {
    let doc = af_lyrics::parse(format!("[00:01]{text}").as_bytes(), None, None, None).unwrap();
    LocalMatch {
        path: std::path::PathBuf::from("test.lrc"),
        score,
        confidence,
        document: doc,
    }
}

fn active_ticket() -> (Retrieval, Ticket) {
    let mut retrieval = Retrieval::default();
    retrieval.select(Some(TrackKey::new(
        "session",
        "AppleInc.AppleMusicWin!App",
        "Matasaburo",
        "Yorushika",
        "",
    )));
    let Decision::Start(ticket) = retrieval.poll(0, true) else {
        panic!("expected start decision");
    };
    (retrieval, ticket)
}

fn song_json(id: i64, name: &str, artist: &str, album: &str, seconds: u64, genre: &str) -> String {
    serde_json::json!({
        "wrapperType": "track",
        "kind": "song",
        "trackId": id,
        "trackName": name,
        "artistName": artist,
        "collectionName": album,
        "trackTimeMillis": seconds * 1000,
        "primaryGenreName": genre,
    })
    .to_string()
}

async fn spawn_catalog<F>(handler: F) -> (Url, Arc<AtomicUsize>)
where
    F: Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
{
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
            let query = url.query().unwrap_or("");
            let (status, body) = handler(path, query);
            let reason = match status {
                200 => "OK",
                403 => "Forbidden",
                429 => "Too Many Requests",
                500 => "Internal Server Error",
                _ => "Error",
            };
            let reply = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.get_mut().write_all(reply.as_bytes()).await;
        }
    });
    (origin, calls)
}

fn test_resolver(origin: Url) -> AppleMusicResolver {
    let client = crate::http::Client::builder().no_proxy().build().unwrap();
    AppleMusicResolver::with_clients(ProxyClients::fixed(client), origin)
}

fn query_param(query: &str, name: &str) -> Option<String> {
    crate::http::parse_query_pairs(query.as_bytes())
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

#[test]
fn for_catalog_splits_artist_album_suffix_cleanly() {
    let mut request = base_request();
    request.artist = "爱缪 — Her Blue Sky - EP".into();
    request.album = String::new();
    let parsed = for_catalog(&request);
    assert_eq!(parsed.artist, "爱缪");
    assert_eq!(parsed.album, "Her Blue Sky - EP");

    request.artist = "Plain Artist".into();
    request.album = "Album".into();
    let plain = for_catalog(&request);
    assert_eq!(plain.artist, "Plain Artist");
    assert_eq!(plain.album, "Album");
}

#[test]
fn select_candidate_rejects_wrong_artist_and_uses_album_and_strict_artist() {
    let query = for_catalog(&base_request());
    let wrong = track(JP, 1, "又三郎", "別のバンド", 200.0);
    let right = track(JP, 2, "又三郎", "ヨルシカ", 201.0);
    let mut lookups = HashMap::new();
    lookups.insert(
        US,
        vec![
            track(US, 1, "Matasaburo", "Another Band", 200.0),
            track(US, 2, "Matasaburo", "Yorushika", 201.0),
        ],
    );
    let selected = select_candidate(&query, &[wrong, right], &lookups).unwrap();
    assert_eq!(selected.track_id, 2);

    // 无时长时要求严格歌手匹配；相似但非同一写法也不通过。
    let mut no_duration = query;
    no_duration.duration_seconds = None;
    let mut mismatch_lookup = HashMap::new();
    mismatch_lookup.insert(
        US,
        vec![track(US, 2, "Matasaburo", "Yorushika Tribute", 201.0)],
    );
    assert!(
        select_candidate(
            &no_duration,
            &[track(JP, 2, "又三郎", "ヨルシカ", 201.0)],
            &mismatch_lookup
        )
        .is_none()
    );
}

#[test]
fn select_original_covers_english_kanji_jp_cantopop_and_kpop() {
    let english = CatalogQuery {
        title: "Shape of You".into(),
        artist: "Ed Sheeran".into(),
        album: String::new(),
        duration_seconds: Some(200.0),
    };
    let en_anchor = track(JP, 1, "Shape of You", "Ed Sheeran", 200.0);
    let en_names = names(vec![
        en_anchor.clone(),
        track(US, 1, "Shape of You", "Ed Sheeran", 200.0),
        track(CN, 1, "Shape of You", "Ed Sheeran", 200.0),
    ]);
    assert!(select_original(&english, &en_anchor, &en_names).is_none());

    // 全汉字日文曲名（无假名），CN/TW/HK 返回英文译名时回退 JP。
    let aimer = CatalogQuery {
        title: "Zankyosanka".into(),
        artist: "Aimer".into(),
        album: String::new(),
        duration_seconds: Some(200.0),
    };
    let jp_kanji = track(JP, 1, "残響散歌", "Aimer", 200.0);
    let aimer_names = names(vec![
        jp_kanji.clone(),
        track(US, 1, "Zankyosanka", "Aimer", 200.0),
        track(CN, 1, "Zankyosanka", "Aimer", 200.0),
        track(TW, 1, "Zankyosanka", "Aimer", 200.0),
        track(HK, 1, "Zankyosanka", "Aimer", 200.0),
    ]);
    let orig = select_original(&aimer, &jp_kanji, &aimer_names).unwrap();
    assert_eq!(orig.title, "残響散歌");
    assert_eq!(orig.region, JP);

    // 粤语歌优先 HK，韩语歌优先 KR。
    let hk_anchor = AppleMusicTrack {
        genre: "Cantopop".into(),
        ..track(TW, 3, "浮誇", "陳奕迅", 200.0)
    };
    let hk_names = names(vec![
        hk_anchor.clone(),
        AppleMusicTrack {
            genre: "Cantopop".into(),
            ..track(HK, 3, "浮誇 (HK)", "陳奕迅", 200.0)
        },
        AppleMusicTrack {
            genre: "Cantopop".into(),
            ..track(CN, 3, "浮夸", "陈奕迅", 200.0)
        },
    ]);
    assert_eq!(
        select_original(
            &CatalogQuery {
                title: "Fu Kua".into(),
                artist: "Eason Chan".into(),
                album: String::new(),
                duration_seconds: None,
            },
            &hk_anchor,
            &hk_names
        )
        .unwrap()
        .region,
        HK
    );
}

#[test]
fn pick_and_second_round_duration_follow_fixed_precedence() {
    use af_lyrics::arbitration::Source;

    let first_unreliable = online_result(Source::NetEase, 70, "first");
    let second_unreliable = online_result(Source::Lrclib, 75, "second");
    assert!(matches!(
        pick(
            Some(first_unreliable.clone()),
            None,
            Some(second_unreliable.clone()),
            None,
            false,
        ),
        Some(Picked::Online(res, _)) if res.source == Source::NetEase
    ));

    let first_reliable = online_result(Source::QqMusic, 95, "first-rel");
    let second_corroborated = local_match(Confidence::Corroborated, 90, "local-corr");
    assert!(matches!(
        pick(
            Some(first_reliable),
            None,
            None,
            Some(second_corroborated),
            false,
        ),
        Some(Picked::Local(doc)) if doc.lines[0].text == "local-corr"
    ));

    let second_low = online_result(Source::Lrclib, 60, "second-low");
    let title_only = local_match(Confidence::TitleOnly, 100, "title-only");
    assert!(matches!(
        pick(None, None, Some(second_low.clone()), Some(title_only), false),
        Some(Picked::Local(doc)) if doc.lines[0].text == "title-only"
    ));
    let contradicted = local_match(Confidence::Contradicted, 100, "contradicted");
    assert!(matches!(
        pick(None, None, Some(second_low), Some(contradicted), false),
        Some(Picked::Online(res, _)) if res.source == Source::Lrclib
    ));

    assert!(matches!(
        pick(
            Some(no_lyrics_result(Source::QqMusic, 90)),
            None,
            None,
            Some(local_match(Confidence::TitleOnly, 60, "fallback-local")),
            false,
        ),
        Some(Picked::Local(doc)) if doc.lines[0].text == "fallback-local"
    ));

    assert_eq!(second_round_duration_ms(None, Some(156.0)), Some(156_000));
    assert_eq!(
        second_round_duration_ms(Some(91_000), Some(156.0)),
        Some(156_000)
    );
    assert_eq!(
        second_round_duration_ms(Some(155_000), Some(156.0)),
        Some(155_000)
    );
}

#[test]
fn is_reliable_and_pick_prefer_word_timing_when_enabled() {
    use af_lyrics::arbitration::Source;

    let first_lrc = online_result(Source::QqMusic, 85, "first-lrc");
    let second_word = online_word_result(Source::NetEase, 90, "second-word");
    let second_word_mid = online_word_result(Source::Kugou, 75, "second-word-mid");
    let second_word_low = online_word_result(Source::Kugou, 65, "second-word-low");
    let first_lrc_low = online_result(Source::Lrclib, 70, "first-lrc-low");
    let second_lrc_high = online_result(Source::QqMusic, 92, "second-lrc-high");

    assert!(is_reliable(first_lrc.0, false));
    assert!(!is_reliable(first_lrc.0, true));
    assert!(is_reliable(second_word.0, true));
    assert!(!is_reliable(second_word_mid.0, true));

    // 开启逐字优先时，首轮 85 分普通 LRC 不应截胡第二轮原名逐字结果。
    assert!(matches!(
        pick(
            Some(first_lrc.clone()),
            None,
            Some(second_word.clone()),
            None,
            true,
        ),
        Some(Picked::Online(res, _)) if res.source == Source::NetEase
    ));
    // 第二轮逐字分数在 [70, 80) 区间同样优先于首轮普通 LRC。
    assert!(matches!(
        pick(
            Some(first_lrc.clone()),
            None,
            Some(second_word_mid),
            None,
            true,
        ),
        Some(Picked::Online(res, _)) if res.source == Source::Kugou
    ));
    // 低置信逐字（< 70）不得覆盖首轮高分普通 LRC。
    assert!(matches!(
        pick(
            Some(first_lrc.clone()),
            None,
            Some(second_word_low),
            None,
            true,
        ),
        Some(Picked::Online(res, _)) if res.source == Source::QqMusic
    ));
    // 两轮均无逐字时仍按高分优先采纳第二轮可靠普通 LRC。
    assert!(matches!(
        pick(Some(first_lrc_low), None, Some(second_lrc_high), None, true),
        Some(Picked::Online(res, _)) if res.source == Source::QqMusic
    ));
    // 关闭逐字优先时保持原有固定顺序：首轮 85 分 LRC 直接胜出。
    assert!(matches!(
        pick(Some(first_lrc), None, Some(second_word), None, false),
        Some(Picked::Online(res, _)) if res.source == Source::QqMusic
    ));
}

#[tokio::test(start_paused = true)]
async fn resolver_restores_once_caches_lifetime_and_caches_none_for_six_hours() {
    let empty_mode = Arc::new(AtomicBool::new(false));
    let empty_flag = Arc::clone(&empty_mode);
    let (origin, calls) = spawn_catalog(move |path, query| {
        if empty_flag.load(Ordering::SeqCst) {
            return (200, r#"{"resultCount":0,"results":[]}"#.into());
        }
        let country = query_param(query, "country").unwrap_or_default();
        let results = match (path, country.as_str()) {
            ("search", "jp") => vec![song_json(1, "又三郎", "ヨルシカ", "", 200, "J-Pop")],
            ("lookup", "us" | "cn") => {
                vec![song_json(1, "Matasaburo", "Yorushika", "", 200, "J-Pop")]
            }
            _ => Vec::new(),
        };
        (
            200,
            format!(
                r#"{{"resultCount":{},"results":[{}]}}"#,
                results.len(),
                results.join(",")
            ),
        )
    })
    .await;

    let resolver = test_resolver(origin);
    let request = base_request();
    let (_ret, ticket) = active_ticket();

    let first = resolver.resolve(&request, &ticket).await.unwrap();
    assert_eq!(first.title, "又三郎");
    assert_eq!(first.artist, "ヨルシカ");
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    let second = resolver.resolve(&request, &ticket).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // 确认无原名：缓存 6 小时，满 6 小时后才重新查询
    empty_mode.store(true, Ordering::SeqCst);
    let miss_req = Request {
        title: "Unknown Track".into(),
        ..request
    };
    assert!(resolver.resolve(&miss_req, &ticket).await.is_none());
    let after_miss = calls.load(Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(6 * 3600 - 1)).await;
    assert!(resolver.resolve(&miss_req, &ticket).await.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), after_miss);

    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(resolver.resolve(&miss_req, &ticket).await.is_none());
    assert!(calls.load(Ordering::SeqCst) > after_miss);
}

#[tokio::test(start_paused = true)]
async fn resolver_handles_decoy_tw_fallback_stale_duration_and_title_only_retry() {
    let (origin, calls) = spawn_catalog(|path, query| {
        let country = query_param(query, "country").unwrap_or_default();
        let term = query_param(query, "term").unwrap_or_default();
        let results = match (path, country.as_str(), term.as_str()) {
            // 1) JP 区有同 250s 的无关曲（假目标），华语原曲在 TW 区、曲库时长 200s（玩家滞后报 250s）。
            ("search", "jp", t) if t.contains("Tie Hua Fei") => {
                vec![song_json(9, "Decoy Song", "Other Artist", "", 250, "J-Pop")]
            }
            ("search", "tw", t) if t.contains("Tie Hua Fei") => {
                vec![song_json(
                    10,
                    "鐵花飛",
                    "Mili & 塞壬唱片-MSR",
                    "",
                    200,
                    "C-Pop",
                )]
            }
            ("lookup", _, _) if query_param(query, "id").unwrap_or_default().contains("31") => {
                vec![
                    song_json(31, "Her Blue Sky", "爱缪", "Other Album", 305, "J-Pop"),
                    song_json(
                        32,
                        "Her Blue Sky",
                        "爱缪",
                        "Her Blue Sky - EP",
                        305,
                        "J-Pop",
                    ),
                ]
            }
            ("lookup", "us", _) => vec![
                song_json(9, "Decoy Song", "Other Artist", "", 250, "J-Pop"),
                song_json(
                    10,
                    "Tie Hua Fei",
                    "Mili & Monster Siren Records",
                    "",
                    200,
                    "C-Pop",
                ),
                song_json(20, "Unmatched", "Yorushika Tribute", "", 200, "J-Pop"),
            ],
            ("lookup", "cn", _) => vec![
                song_json(10, "铁花飞", "Mili & 塞壬唱片-MSR", "", 200, "C-Pop"),
                song_json(20, "Unmatched", "Yorushika Tribute", "", 200, "J-Pop"),
            ],
            // 2) "Title Artist" 全空，回退纯歌名 "Her Blue Sky" 并拆分 EP 专辑名。
            ("search", "jp", "Her Blue Sky") => vec![
                song_json(
                    31,
                    "空の青さを知る人よ",
                    "あいみょん",
                    "おいしいパスタがあると聞いて",
                    305,
                    "J-Pop",
                ),
                song_json(
                    32,
                    "空の青さを知る人よ",
                    "あいみょん",
                    "空の青さを知る人よ - EP",
                    305,
                    "J-Pop",
                ),
            ],
            // 3) 时长不匹配且严格校验失败时不缓存
            ("search", "jp", t) if t.contains("StaleMiss") => {
                vec![song_json(20, "Unmatched", "Another", "", 200, "J-Pop")]
            }
            _ => Vec::new(),
        };
        (
            200,
            format!(
                r#"{{"resultCount":{},"results":[{}]}}"#,
                results.len(),
                results.join(",")
            ),
        )
    })
    .await;

    let resolver = test_resolver(origin);
    let (_ret, ticket) = active_ticket();

    let tw = resolver
        .resolve(
            &Request {
                title: "Tie Hua Fei".into(),
                artist: "Mili & Monster Siren Records — Tie Hua Fei - Single".into(),
                album: String::new(),
                duration_ms: Some(250_000),
                ..base_request()
            },
            &ticket,
        )
        .await
        .unwrap();
    assert_eq!(tw.title, "铁花飞");
    assert_eq!(tw.region, CN);

    let ep = resolver
        .resolve(
            &Request {
                title: "Her Blue Sky".into(),
                artist: "爱缪 — Her Blue Sky - EP".into(),
                album: String::new(),
                duration_ms: Some(304_000),
                ..base_request()
            },
            &ticket,
        )
        .await
        .unwrap();
    assert_eq!(ep.title, "空の青さを知る人よ");
    assert_eq!(ep.album, "空の青さを知る人よ - EP");

    // 清空前两段占用的 60 秒请求配额，再独立验证「时长差超过容差且严格校验不通过 -> 不写缓存」。
    tokio::time::advance(Duration::from_secs(60)).await;
    let stale_miss = Request {
        title: "StaleMiss".into(),
        artist: "Yorushika".into(),
        album: String::new(),
        duration_ms: Some(300_000),
        ..base_request()
    };
    let before = calls.load(Ordering::SeqCst);
    assert!(resolver.resolve(&stale_miss, &ticket).await.is_none());
    let mid = calls.load(Ordering::SeqCst);
    assert!(mid > before);
    assert!(resolver.resolve(&stale_miss, &ticket).await.is_none());
    assert_eq!(calls.load(Ordering::SeqCst) - mid, mid - before);
}

#[tokio::test(start_paused = true)]
async fn resolver_applies_cooldown_rate_limit_and_cancellation() {
    let status = Arc::new(AtomicUsize::new(429));
    let flag = Arc::clone(&status);
    let (origin, calls) = spawn_catalog(move |_, _| {
        let code = flag.load(Ordering::SeqCst) as u16;
        (code, r#"{"resultCount":0,"results":[]}"#.into())
    })
    .await;

    let resolver = test_resolver(origin);
    let (_ret, ticket) = active_ticket();
    let req = base_request();

    assert!(resolver.resolve(&req, &ticket).await.is_none());
    assert!(resolver.resolve(&req, &ticket).await.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 10 分钟冷却到期后恢复请求。
    status.store(200, Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(10 * 60)).await;
    assert!(resolver.resolve(&req, &ticket).await.is_none());
    let after_cooldown = calls.load(Ordering::SeqCst);
    assert!(after_cooldown > 1);

    // 等待 60 秒滑窗重置后，使用纯标题（每次 2 请求）验证 18 次/分钟上限；前 9 首用满 18 次。
    tokio::time::advance(Duration::from_secs(60)).await;
    let before_rate = calls.load(Ordering::SeqCst);
    for idx in 0..9 {
        let single_term = Request {
            title: format!("Track{idx}"),
            artist: String::new(),
            ..req.clone()
        };
        assert!(resolver.resolve(&single_term, &ticket).await.is_none());
    }
    assert_eq!(calls.load(Ordering::SeqCst) - before_rate, 18);

    // 第 10 首触发限流，0 请求。
    let capped = Request {
        title: "Track9".into(),
        artist: String::new(),
        ..req.clone()
    };
    assert!(resolver.resolve(&capped, &ticket).await.is_none());
    assert_eq!(calls.load(Ordering::SeqCst) - before_rate, 18);

    // 60 秒后滑窗释放。
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(resolver.resolve(&capped, &ticket).await.is_none());
    assert_eq!(calls.load(Ordering::SeqCst) - before_rate, 20);

    // 已取消票据直接返回，不触发请求。
    let mut retrieval = Retrieval::default();
    retrieval.select(Some(TrackKey::new("s", "p", "T", "A", "")));
    let Decision::Start(cancel_ticket) = retrieval.poll(0, true) else {
        panic!("expected ticket");
    };
    retrieval.select(None);
    let before_cancel = calls.load(Ordering::SeqCst);
    assert!(resolver.resolve(&req, &cancel_ticket).await.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), before_cancel);
}

#[tokio::test(start_paused = true)]
async fn resolver_does_not_negative_cache_miss_without_duration() {
    let (origin, calls) = spawn_catalog(|path, query| {
        let country = query_param(query, "country").unwrap_or_default();
        let term = query_param(query, "term").unwrap_or_default();
        let results = match (path, country.as_str()) {
            ("search", "jp") if term.contains("Matasaburo") => {
                vec![song_json(1, "又三郎", "ヨルシカ", "", 200, "J-Pop")]
            }
            ("lookup", "us" | "cn") => {
                vec![song_json(1, "Matasaburo", "Yorushika", "", 200, "J-Pop")]
            }
            _ => Vec::new(),
        };
        (
            200,
            format!(
                r#"{{"resultCount":{},"results":[{}]}}"#,
                results.len(),
                results.join(",")
            ),
        )
    })
    .await;

    let resolver = test_resolver(origin);
    let (_ret, ticket) = active_ticket();

    // 1) 无时长且严格歌手不完全相等时未命中，不应写入 6 小时负缓存；补齐时长后可重查命中。
    let without_duration = Request {
        artist: "Yorushik".into(),
        duration_ms: None,
        ..base_request()
    };
    assert!(resolver.resolve(&without_duration, &ticket).await.is_none());
    let after_first_miss = calls.load(Ordering::SeqCst);
    assert!(after_first_miss > 0);

    let with_duration = Request {
        duration_ms: Some(200_000),
        ..without_duration.clone()
    };
    let resolved = resolver.resolve(&with_duration, &ticket).await.unwrap();
    assert_eq!(resolved.title, "又三郎");
    assert!(calls.load(Ordering::SeqCst) > after_first_miss);

    // 2) 空曲库且无时长未命中同样不落负缓存。
    tokio::time::advance(Duration::from_secs(60)).await;
    let empty_no_duration = Request {
        title: "Empty Without Duration".into(),
        artist: String::new(),
        duration_ms: None,
        ..base_request()
    };
    let before_empty = calls.load(Ordering::SeqCst);
    assert!(
        resolver
            .resolve(&empty_no_duration, &ticket)
            .await
            .is_none()
    );
    let after_empty_first = calls.load(Ordering::SeqCst);
    assert!(after_empty_first > before_empty);
    assert!(
        resolver
            .resolve(&empty_no_duration, &ticket)
            .await
            .is_none()
    );
    assert!(calls.load(Ordering::SeqCst) > after_empty_first);
}
