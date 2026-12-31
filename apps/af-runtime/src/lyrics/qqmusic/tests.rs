use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;

use super::*;

fn sample_encrypted_qrc() -> String {
    // 来自 af-lyrics 基线的有效 QRC 十六进制密文："[1000,500]Probe(1000,500)"
    "C5C78D7D1CC1EA89D2FB3974AC223E9C705A372C03CF6E8353205F9B3AC2F69D7C74D995A964CE777D6772410C61AEABA6D4CE69454C727057FC767AC804E84B".to_owned()
}

fn test_source(origin: &Url) -> QqMusic {
    QqMusic {
        clients: ProxyClients::fixed(
            http::client_builder_direct(Duration::from_secs(1))
                .build()
                .unwrap(),
        ),
        search: origin.join("/search").unwrap(),
        musicu: origin.join("/musicu").unwrap(),
        word_level: origin.join("/word").unwrap(),
        legacy: origin.join("/legacy").unwrap(),
        session: Mutex::new(None),
    }
}

#[tokio::test]
async fn searches_anonymously_and_uses_songmid_after_word_level_failure() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let source = test_source(&origin);
    let server = tokio::spawn(async move {
        for expected_path in ["/search", "/word", "/legacy"] {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut target = String::new();
            socket.read_line(&mut target).await.unwrap();
            let (method, target) = target.split_once(' ').unwrap();
            let url = origin
                .join(target.split_ascii_whitespace().next().unwrap())
                .unwrap();
            assert_eq!(url.path(), expected_path);
            let mut content_length = 0;
            loop {
                let mut header = String::new();
                assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
                let (key, value) = header.split_once(':').unwrap();
                assert!(!key.eq_ignore_ascii_case("Cookie"));
                assert!(!key.eq_ignore_ascii_case("Authorization"));
                if key.eq_ignore_ascii_case("Content-Length") {
                    content_length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; content_length];
            socket.read_exact(&mut body).await.unwrap();
            let (status, reply) = match expected_path {
                "/search" => {
                    assert_eq!(method, "POST");
                    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(
                        payload["req_1"]["param"],
                        json!({
                            "query": "Test Song Artist", "num_per_page": 20, "page_num": 1, "search_type": 0,
                        })
                    );
                    (
                        "200 OK",
                        r#"{"code":0,"req_1":{"code":0,"data":{"body":{"song":{"list":[
                        {"id":5,"mid":"TrackMid","title":"Test Song","singer":[{"name":"Artist"}],
                         "album":{"title":"Private Album"},"interval":200}
                    ]}}}}}"#,
                    )
                }
                "/word" => {
                    assert_eq!(method, "POST");
                    assert_eq!(body, b"version=15&miniversion=82&lrctype=4&musicid=5");
                    ("503 Service Unavailable", "")
                }
                "/legacy" => {
                    assert_eq!(method, "GET");
                    assert_eq!(
                        url.query_pairs()
                            .find(|(key, _)| key == "songmid")
                            .unwrap()
                            .1,
                        "TrackMid"
                    );
                    assert_eq!(
                        url.query_pairs()
                            .find(|(key, _)| key == "format")
                            .unwrap()
                            .1,
                        "json"
                    );
                    ("200 OK", r#"{"code":0,"lyric":"WzAwOjAxXUJvZHk="}"#)
                }
                _ => unreachable!(),
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len(),
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
    });
    let request = Request {
        title: "Test Song".into(),
        artist: "Artist".into(),
        album: "Private Album".into(),
        duration_ms: Some(20_000),
        playback_source: "qqmusic".into(),
        netease_track_id: None,
        deadline: None,
        ticket: None,
    };
    let found = timeout(Duration::from_secs(4), source.fetch(&request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.score, 90);
    let Resolution::Available(document) = found.resolution else {
        panic!("expected the legacy timeline");
    };
    assert_eq!(document.lines[0].text, "Body");
    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn fetches_and_attaches_romanization_and_caches_musicu_session() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let source = test_source(&origin);
    let roma_hex = sample_encrypted_qrc();

    let server = tokio::spawn(async move {
        let mut get_session_calls = 0usize;
        for _ in 0..5 {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut target = String::new();
            socket.read_line(&mut target).await.unwrap();
            let path = origin
                .join(target.split_ascii_whitespace().nth(1).unwrap())
                .unwrap()
                .path()
                .to_owned();
            let mut content_length = 0;
            loop {
                let mut header = String::new();
                assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
                let (key, value) = header.split_once(':').unwrap();
                if key.eq_ignore_ascii_case("Content-Length") {
                    content_length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; content_length];
            socket.read_exact(&mut body).await.unwrap();

            let reply = match path.as_str() {
                "/word" => r#"<command-lable-xwl78-qq-music><cmd><result>0</result><lyric><content><![CDATA[[00:01.00]Body]]></content><contentts><![CDATA[[00:01.00]译文]]></contentts></lyric></cmd></command-lable-xwl78-qq-music>"#.to_owned(),
                "/musicu" => {
                    let payload: Value = serde_json::from_slice(&body).unwrap();
                    if payload["request"]["method"] == "GetSession" {
                        get_session_calls += 1;
                        r#"{"code":0,"request":{"code":0,"data":{"session":{"uid":123,"sid":"s1","userip":"1.2.3.4"}}}}"#.to_owned()
                    } else {
                        assert_eq!(payload["request"]["method"], "GetPlayLyricInfo");
                        assert_eq!(payload["request"]["param"]["roma"], 1);
                        assert_eq!(payload["request"]["param"]["songID"], 5);
                        assert_eq!(payload["comm"]["sid"], "s1");
                        assert_eq!(
                            payload["request"]["param"]["songName"],
                            af_contract::base64::encode(b"Test Song")
                        );
                        json!({"code":0,"request":{"code":0,"data":{"roma": roma_hex}}}).to_string()
                    }
                }
                other => panic!("unexpected path {other}"),
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len(),
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
        get_session_calls
    });

    let candidate = SearchMatch {
        id: NonZeroU64::new(5),
        mid: Some("TrackMid".into()),
        score: 90,
    };
    let request = Request {
        title: "Test Song".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_ms: Some(20_000),
        playback_source: "qqmusic".into(),
        netease_track_id: None,
        deadline: Some(Instant::now() + Duration::from_secs(5)),
        ticket: None,
    };
    // 第一次：word_level + GetSession + GetPlayLyricInfo
    let Resolution::Available(first) = source.fetch_track(&candidate, &request).await.unwrap()
    else {
        panic!("expected lyrics");
    };
    assert_eq!(first.lines[0].text, "Body");
    assert_eq!(first.lines[0].translation.as_deref(), Some("译文"));
    assert_eq!(first.lines[0].romanization.as_deref(), Some("Probe"));

    // 第二次：复用已缓存的 GetSession，只请求 word_level + GetPlayLyricInfo
    let Resolution::Available(second) = source.fetch_track(&candidate, &request).await.unwrap()
    else {
        panic!("expected lyrics");
    };
    assert_eq!(second.lines[0].romanization.as_deref(), Some("Probe"));
    assert_eq!(server.await.unwrap(), 1);
}

#[tokio::test]
async fn stalled_romanization_and_tight_budget_preserve_main_lyrics_and_translation() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let source = test_source(&origin);

    let server = tokio::spawn(async move {
        loop {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut target = String::new();
            socket.read_line(&mut target).await.unwrap();
            let path = origin
                .join(target.split_ascii_whitespace().nth(1).unwrap())
                .unwrap()
                .path()
                .to_owned();
            let mut content_length = 0;
            loop {
                let mut header = String::new();
                assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
                let (key, value) = header.split_once(':').unwrap();
                if key.eq_ignore_ascii_case("Content-Length") {
                    content_length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; content_length];
            socket.read_exact(&mut body).await.unwrap();
            if path == "/word" {
                let reply = r#"<command-lable-xwl78-qq-music><cmd><result>0</result><lyric><content><![CDATA[[00:01.00]Body]]></content><contentts><![CDATA[[00:01.00]译文]]></contentts></lyric></cmd></command-lable-xwl78-qq-music>"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len(),
                );
                socket
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            } else {
                // musicu 挂起超过剩余预算，模拟音译接口卡死
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    });

    let candidate = SearchMatch {
        id: NonZeroU64::new(5),
        mid: Some("TrackMid".into()),
        score: 90,
    };

    // 1) 剩余预算小于 MinimumUsefulWait + ReturnReserve 时直接跳过补取（不连 musicu）
    let budget = remaining_romanization_wait(Some(Instant::now() + Duration::from_millis(900)));
    assert!(budget >= Duration::from_millis(600) && budget < Duration::from_millis(800));
    let tight = Request {
        title: "Test Song".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_ms: Some(20_000),
        playback_source: "qqmusic".into(),
        netease_track_id: None,
        deadline: Some(Instant::now() + Duration::from_millis(900)),
        ticket: None,
    };
    let Resolution::Available(doc) = source.fetch_track(&candidate, &tight).await.unwrap() else {
        panic!("expected main lyrics");
    };
    assert_eq!(doc.lines[0].text, "Body");
    assert_eq!(doc.lines[0].translation.as_deref(), Some("译文"));
    assert_eq!(doc.lines[0].romanization, None);

    // 2) 进入补取但 musicu 超时：依然保留正文和译文
    let stalled = Request {
        deadline: Some(Instant::now() + Duration::from_millis(1_150)),
        ..tight
    };
    let Resolution::Available(doc) = source.fetch_track(&candidate, &stalled).await.unwrap() else {
        panic!("expected main lyrics when romanization stalls");
    };
    assert_eq!(doc.lines[0].text, "Body");
    assert_eq!(doc.lines[0].translation.as_deref(), Some("译文"));
    assert_eq!(doc.lines[0].romanization, None);

    server.abort();
}
