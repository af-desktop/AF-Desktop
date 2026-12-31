use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;

use af_lyrics::retrieval::Resolution;

use super::*;

#[tokio::test]
async fn sends_only_application_parameters_then_the_selected_track_id() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let source = SodaMusic {
        clients: ProxyClients::fixed(
            http::client_builder_direct(Duration::from_secs(1))
                .build()
                .unwrap(),
        ),
        search: origin.join("/search").unwrap(),
        detail: origin.join("/detail").unwrap(),
    };
    let server = tokio::spawn(async move {
        let search = [
            ("device_platform", "android"),
            ("aid", "386088"),
            ("cursor", "0"),
            ("count", "20"),
            ("q", "Probe & Song Artist"),
        ];
        let detail = [("device_platform", "web"), ("track_id", "42")];
        for (path, expected_query) in [
            ("/search", search.as_slice()),
            ("/detail", detail.as_slice()),
        ] {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut request = String::new();
            socket.read_line(&mut request).await.unwrap();
            let mut request_parts = request.split_ascii_whitespace();
            assert_eq!(request_parts.next(), Some("GET"));
            let url = origin.join(request_parts.next().unwrap()).unwrap();
            assert_eq!(url.path(), path);
            assert!(url.query_pairs().zip(expected_query).all(
                |((key, value), &(expected_key, expected_value))| {
                    key == expected_key && value == expected_value
                }
            ));
            assert_eq!(url.query_pairs().count(), expected_query.len());
            loop {
                let mut header = String::new();
                assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
                let (key, _) = header.split_once(':').unwrap();
                assert!(!key.eq_ignore_ascii_case("Cookie"));
                assert!(!key.eq_ignore_ascii_case("Authorization"));
            }
            let body = if path == "/search" {
                r#"{"status_info":{"now_ts_ms":1},"result_groups":[{"data":[
                    {"meta":{"item_type":"track"},"entity":{"track":{"id":"42","name":"Probe & Song",
                     "artists":[{"name":"Artist"}],"album":{"name":"Album"},"duration":120000}}}
                ]}]}"#
            } else {
                r#"{"status_info":{"now_ts_ms":1},"seo_track":{"track":{"id":"42"}},
                   "lyric":{"content":"[1000,500]<0,500,0>Probe","translations":{"cn":"[00:01]Translation"}}}"#
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            );
            socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let request = Request {
        title: "Probe & Song".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_ms: Some(120_000),
        playback_source: "sodamusic".into(),
        netease_track_id: None,
        deadline: None,
        ticket: None,
    };
    let found = timeout(Duration::from_secs(4), source.fetch(&request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.score, 100);
    let Resolution::Available(document) = found.resolution else {
        panic!("expected the selected timeline");
    };
    assert_eq!(document.lines[0].words[0].text, "Probe");
    assert_eq!(
        document.lines[0].translation.as_deref(),
        Some("Translation")
    );
    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn rejects_empty_200_responses_without_confirming_no_lyrics() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let source = SodaMusic {
        clients: ProxyClients::fixed(
            http::client_builder_direct(Duration::from_secs(1))
                .build()
                .unwrap(),
        ),
        search: origin.join("/search").unwrap(),
        detail: origin.join("/detail").unwrap(),
    };
    let query_count = search_queries("Probe & Song", "Artist").len();
    let server = tokio::spawn(async move {
        for _ in 0..query_count {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut request = String::new();
            socket.read_line(&mut request).await.unwrap();
            loop {
                let mut header = String::new();
                assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
            }
            socket
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        }
    });
    let request = Request {
        title: "Probe & Song".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_ms: Some(120_000),
        playback_source: "sodamusic".into(),
        netease_track_id: None,
        deadline: None,
        ticket: None,
    };
    assert!(
        timeout(Duration::from_secs(3), source.fetch(&request))
            .await
            .unwrap()
            .is_none()
    );
    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}
