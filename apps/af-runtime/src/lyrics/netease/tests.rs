use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

use af_lyrics::Format;

use super::*;

fn request() -> Request {
    Request {
        title: "Synthetic title".into(),
        artist: "Synthetic artist".into(),
        album: "Synthetic album".into(),
        duration_ms: Some(20_000),
        playback_source: "cloudmusic".into(),
        netease_track_id: Some("123456".into()),
        deadline: None,
        ticket: None,
    }
}

async fn loopback() -> (NetEase, TcpListener) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let source = NetEase {
        clients: ProxyClients::fixed(
            http::client_builder_direct(Duration::from_millis(500))
                .build()
                .unwrap(),
        ),
        origin: Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap(),
    };
    (source, listener)
}

async fn read_target(socket: &mut BufReader<TcpStream>, origin: &Url) -> Url {
    let mut request = String::new();
    socket.read_line(&mut request).await.unwrap();
    let target = request.split_ascii_whitespace().nth(1).unwrap();
    loop {
        let mut header = String::new();
        assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
        if header == "\r\n" {
            break;
        }
        assert!(!header.to_ascii_lowercase().starts_with("cookie:"));
        assert!(!header.to_ascii_lowercase().starts_with("authorization:"));
    }
    origin.join(target).unwrap()
}

async fn reply(socket: &mut BufReader<TcpStream>, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket
        .get_mut()
        .write_all(response.as_bytes())
        .await
        .unwrap();
}

async fn handle(socket: TcpStream, origin: &Url) -> Url {
    let mut socket = BufReader::new(socket);
    let url = read_target(&mut socket, origin).await;
    match url.path() {
        LEGACY_PATH => {
            let body = r#"{"code":200,"lrc":{"lyric":"[00:01]Line fallback"}}"#;
            reply(&mut socket, "200 OK", body).await;
        }
        WORD_LEVEL_PATH => {
            socket
                .get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{")
                .await
                .unwrap();
            // 保持响应体未完成，确认客户端超时释放连接。
            let kind = socket.read_u8().await.unwrap_err().kind();
            assert!(
                matches!(
                    kind,
                    std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
                ),
                "expected peer disconnect, got {kind:?}"
            );
        }
        path => panic!("unexpected path {path}"),
    }
    url
}

#[tokio::test]
async fn sends_only_id_and_format_flags_and_keeps_legacy_on_word_timeout() {
    let (source, listener) = loopback().await;
    let origin = source.origin.clone();
    let server = tokio::spawn(async move {
        let first = listener.accept().await.unwrap().0;
        let second = listener.accept().await.unwrap().0;
        tokio::join!(handle(first, &origin), handle(second, &origin))
    });
    let found = timeout(Duration::from_secs(2), source.fetch(&request()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.score, 100);
    let Resolution::Available(document) = found.resolution else {
        panic!("expected the legacy timeline");
    };
    assert_eq!(document.format, Format::Lrc);
    assert_eq!(document.lines[0].text, "Line fallback");
    assert_eq!(document.lines[0].end_ms, 20_000);
    let (first, second) = timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    for url in [first, second] {
        let actual: Vec<_> = url.query_pairs().collect();
        let expected: &[(&str, &str)] = match url.path() {
            LEGACY_PATH => &[
                ("id", "123456"),
                ("lv", "-1"),
                ("kv", "-1"),
                ("tv", "-1"),
                ("rv", "-1"),
            ],
            WORD_LEVEL_PATH => &[
                ("id", "123456"),
                ("cp", "false"),
                ("lv", "0"),
                ("kv", "0"),
                ("tv", "0"),
                ("rv", "0"),
                ("yv", "0"),
                ("ytv", "0"),
                ("yrv", "0"),
            ],
            _ => unreachable!(),
        };
        assert!(
            actual
                .iter()
                .map(|(key, value)| (key.as_ref(), value.as_ref()))
                .eq(expected.iter().copied())
        );
    }
}

#[tokio::test]
async fn missing_or_malformed_id_never_opens_a_connection() {
    let (source, listener) = loopback().await;
    let mut request = request();
    for id in [
        None,
        Some("0"),
        Some("+12"),
        Some("18446744073709551616"),
        Some("3&x=4"),
    ] {
        request.netease_track_id = id.map(str::to_owned);
        assert!(source.fetch(&request).await.is_none());
    }
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn search_retries_original_query_and_fetches_the_ranked_id() {
    let (source, listener) = loopback().await;
    let origin = source.origin.clone();
    let server = tokio::spawn(async move {
        let terms = ["Song & More Singer", "Song & More (歌曲) Singer"];
        for (index, term) in terms.into_iter().enumerate() {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let url = read_target(&mut socket, &origin).await;
            assert_eq!(url.path(), SEARCH_PATH);
            assert!(
                url.query_pairs()
                    .map(|(key, value)| (key.into_owned(), value.into_owned()))
                    .eq([
                        ("s", term),
                        ("type", "1"),
                        ("offset", "0"),
                        ("total", "true"),
                        ("limit", "20"),
                    ]
                    .into_iter()
                    .map(|(key, value)| (key.to_owned(), value.to_owned())))
            );
            let body = if index == 0 {
                r#"{"code":200,"result":{"songs":[]}}"#
            } else {
                r#"{"code":200,"result":{"songs":[
                    {"id":7,"name":"Unrelated","artists":[{"name":"Nobody"}]},
                    {"id":9,"name":"Song & More (歌曲)","artists":[{"name":"Singer"}],
                        "album":{"name":"Album"},"duration":250000}
                ]}}"#
            };
            reply(&mut socket, "200 OK", body).await;
        }
        for _ in 0..2 {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let url = read_target(&mut socket, &origin).await;
            assert_eq!(
                url.query_pairs().find(|(key, _)| key == "id").unwrap().1,
                "9"
            );
            match url.path() {
                LEGACY_PATH => reply(&mut socket, "503 Service Unavailable", "{}").await,
                WORD_LEVEL_PATH => {
                    reply(
                        &mut socket,
                        "200 OK",
                        r#"{"code":200,"yrc":{"lyric":"[1000,1000](1000,1000,0)Result"}}"#,
                    )
                    .await
                }
                path => panic!("unexpected path {path}"),
            }
        }
    });
    let source = NetEaseSearch(source);
    let mut request = request();
    request.title = "Song & More (歌曲)".into();
    request.artist = "Singer".into();
    request.album = "Album".into();
    request.playback_source = "other player".into();
    request.netease_track_id = None;
    let found = timeout(Duration::from_secs(4), source.fetch(&request))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.score, 90);
    let Resolution::Available(document) = found.resolution else {
        panic!("expected the selected track");
    };
    assert_eq!(document.format, Format::Yrc);
    assert_eq!(document.lines[0].text, "Result");
    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}
