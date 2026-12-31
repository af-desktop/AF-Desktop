use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use af_lyrics::{MAX_INPUT_BYTES, retrieval::Resolution};

use super::*;

fn request() -> Request {
    Request {
        title: "Trial & Song (试听曲)".into(),
        artist: "Probe Artist (歌手)".into(),
        album: "Probe Album".into(),
        duration_ms: Some(20_000),
        playback_source: "Synthetic".into(),
        netease_track_id: None,
        deadline: None,
        ticket: None,
    }
}

async fn respond(
    reply: Vec<u8>,
    keep_open: bool,
    builder: ClientBuilder,
) -> (Lrclib, JoinHandle<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let endpoint = Url::parse(&format!(
        "http://{}/api/search",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            headers.push_str(&line);
        }
        socket.get_mut().write_all(&reply).await.unwrap();
        if keep_open {
            let _ = socket.read_u8().await;
        }
        headers
    });
    let client = builder.no_proxy().build().unwrap();
    (
        Lrclib::with_clients(ProxyClients::fixed(client), endpoint),
        server,
    )
}

fn reply(status: &str, body: &str, headers: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    )
    .into_bytes()
}

#[tokio::test]
async fn sends_only_search_terms_and_scores_the_original_metadata_locally() {
    let body = r#"[{"trackName":"Trial & Song (试听曲)","artistName":"Probe Artist (歌手)","albumName":"Probe Album","duration":184,"instrumental":false,"plainLyrics":null,"syncedLyrics":"[00:02]Matched"}]"#;
    let (source, server) =
        respond(reply("200 OK", body, ""), false, Lrclib::client_builder()).await;
    let found = source.fetch(&request()).await.unwrap();
    assert_eq!(found.score, 90);
    let Resolution::Available(document) = found.resolution else {
        panic!("expected the selected lyric timeline");
    };
    assert_eq!(document.lines[0].text, "Matched");
    assert_eq!(document.lines[0].end_ms, 20_000);
    let headers = server.await.unwrap();
    let target = headers
        .lines()
        .next()
        .unwrap()
        .split_ascii_whitespace()
        .nth(1)
        .unwrap();
    let url = source.endpoint.join(target).unwrap();
    assert_eq!(url.path(), "/api/search");
    assert_eq!(
        url.query_pairs().collect::<Vec<_>>(),
        [
            ("track_name".into(), "Trial & Song".into()),
            ("artist_name".into(), "Probe Artist".into()),
        ],
    );
    assert!(headers.lines().any(|line| {
        line.split_once(':').is_some_and(|(key, value)| {
            key.eq_ignore_ascii_case("user-agent") && value.trim() == http::USER_AGENT
        })
    }));
    assert_eq!(search_term("Trial (现场 2026)"), "Trial (现场 2026)");
}

#[tokio::test]
async fn halfwidth_middle_dot_title_retries_with_normalized_variant() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let endpoint = Url::parse(&format!(
        "http://{}/api/search",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let server_endpoint = endpoint.clone();
    let server = tokio::spawn(async move {
        let mut seen = Vec::new();
        for index in 0..2 {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            let target = line.split_ascii_whitespace().nth(1).unwrap();
            let url = server_endpoint.join(target).unwrap();
            let track_name = url
                .query_pairs()
                .find(|(k, _)| k == "track_name")
                .unwrap()
                .1
                .into_owned();
            seen.push(track_name);
            loop {
                let mut header = String::new();
                assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
            }
            let body = if index == 0 {
                "[]"
            } else {
                r#"[{"trackName":"ふ・れ・ん・ど・し・た・い","artistName":"学園生活部","albumName":"","duration":218,"instrumental":false,"plainLyrics":null,"syncedLyrics":"[00:01]Matched"}]"#
            };
            socket
                .get_mut()
                .write_all(&reply("200 OK", body, ""))
                .await
                .unwrap();
        }
        seen
    });

    let client = Lrclib::client_builder().no_proxy().build().unwrap();
    let source = Lrclib::with_clients(ProxyClients::fixed(client), endpoint);
    let halfwidth_request = Request {
        title: "ふ･れ･ん･ど･し･た･い".into(),
        artist: "学園生活部".into(),
        album: String::new(),
        duration_ms: Some(218_000),
        playback_source: "player".into(),
        netease_track_id: None,
        deadline: None,
        ticket: None,
    };
    let found = timeout(Duration::from_secs(4), source.fetch(&halfwidth_request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.score, 100);
    let Resolution::Available(document) = found.resolution else {
        panic!("expected matched lyrics");
    };
    assert_eq!(document.lines[0].text, "Matched");
    let seen = timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        seen,
        vec![
            "ふ･れ･ん･ど･し･た･い".to_owned(),
            "ふ・れ・ん・ど・し・た・い".to_owned()
        ]
    );
}

#[tokio::test]
async fn rate_limit_delays_future_requests_without_caching_a_confirmed_miss() {
    let (source, server) = respond(
        reply("429 Too Many Requests", "[]", "Retry-After: 40\r\n"),
        false,
        Lrclib::client_builder(),
    )
    .await;
    let halfwidth_request = Request {
        title: "ふ･れ･ん･ど･し･た･い".into(),
        ..request()
    };
    // 即便存在多个标题变体，收到 429 后也应立刻终止本轮，不等待退避后再发第二个变体。
    assert!(
        timeout(Duration::from_secs(1), source.fetch(&halfwidth_request))
            .await
            .unwrap()
            .is_none()
    );
    server.await.unwrap();
    assert!(
        source
            .next_request
            .lock()
            .await
            .saturating_duration_since(Instant::now())
            > Duration::from_secs(35)
    );
    assert!(
        timeout(Duration::from_millis(50), source.fetch(&request()))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn rejects_non_success_and_stalled_response_body() {
    let body = r#"[{"trackName":"Trial & Song (试听曲)","artistName":"Probe Artist (歌手)","albumName":"Probe Album","duration":20,"instrumental":true,"plainLyrics":null,"syncedLyrics":null}]"#;
    let (source, server) = respond(
        reply("503 Service Unavailable", body, ""),
        false,
        Lrclib::client_builder(),
    )
    .await;
    assert!(source.fetch(&request()).await.is_none());
    server.await.unwrap();

    let (source, server) = respond(
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n[".to_vec(),
        true,
        Lrclib::client_builder().timeout(Duration::from_millis(100)),
    )
    .await;
    assert!(
        timeout(Duration::from_secs(2), source.fetch(&request()))
            .await
            .unwrap()
            .is_none()
    );
    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn aborts_oversized_chunked_body_without_waiting_for_its_end() {
    let chunk_size = MAX_INPUT_BYTES + 1;
    let mut reply =
        format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunk_size:x}\r\n")
            .into_bytes();
    reply.resize(reply.len() + chunk_size, b' ');
    reply.extend_from_slice(b"\r\n");
    let (source, server) = respond(reply, true, Lrclib::client_builder()).await;
    assert!(
        timeout(Duration::from_secs(3), source.fetch(&request()))
            .await
            .unwrap()
            .is_none()
    );
    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}
