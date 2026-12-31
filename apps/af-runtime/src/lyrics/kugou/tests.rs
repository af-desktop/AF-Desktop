use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;

use super::*;

#[tokio::test]
async fn sends_matching_hash_and_downloads_the_nearest_krc() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let source = Kugou {
        clients: ProxyClients::fixed(
            http::client_builder_direct(Duration::from_secs(1))
                .build()
                .unwrap(),
        ),
        search: origin.join("/song").unwrap(),
        candidates: origin.join("/candidate").unwrap(),
        download: origin.join("/download").unwrap(),
    };
    let server = tokio::spawn(async move {
        for expected_path in ["/song", "/candidate", "/download"] {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut target = String::new();
            socket.read_line(&mut target).await.unwrap();
            let mut parts = target.split_ascii_whitespace();
            assert_eq!(parts.next(), Some("GET"));
            let url = origin.join(parts.next().unwrap()).unwrap();
            assert_eq!(url.path(), expected_path);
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
            let query = |name| {
                url.query_pairs()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.into_owned())
            };
            let body = match expected_path {
                "/song" => {
                    assert_eq!(query("keyword").as_deref(), Some("Probe & Song Artist"));
                    assert_eq!(query("pagesize").as_deref(), Some("20"));
                    assert!(query("album").is_none());
                    br#"{"status":1,"error_code":0,"data":{"lists":[
                        {"FileHash":"A1B2C3D4E5F60718293A4B5C6D7E8F90",
                         "SongName":"Probe & Song","SingerName":"Artist","AlbumName":"Album","Duration":120}
                    ]}}"#.as_slice()
                }
                "/candidate" => {
                    assert_eq!(
                        query("hash").as_deref(),
                        Some("A1B2C3D4E5F60718293A4B5C6D7E8F90")
                    );
                    assert_eq!(query("keyword").as_deref(), Some("Probe & Song Artist"));
                    assert_eq!(query("duration").as_deref(), Some("120000"));
                    br#"{"status":200,"errcode":200,"candidates":[
                        {"id":"first","accesskey":"wrong","duration":121000},
                        {"id":"second","accesskey":"a+b&c","duration":120100}
                    ]}"#
                }
                "/download" => {
                    assert_eq!(query("id").as_deref(), Some("second"));
                    assert_eq!(query("accesskey").as_deref(), Some("a+b&c"));
                    assert_eq!(query("fmt").as_deref(), Some("krc"));
                    br#"{"status":200,"error_code":0,"fmt":"krc","content":"a3JjMThG6kFqAkSXYAMBpXvTPVNGMWAyp3vdRxI/NNc="}"#
                }
                _ => unreachable!(),
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.get_mut().write_all(header.as_bytes()).await.unwrap();
            socket.get_mut().write_all(body).await.unwrap();
        }
    });
    let request = Request {
        title: "Probe & Song".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_ms: Some(120_000),
        playback_source: "kugou".into(),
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
        panic!("expected a KRC timeline");
    };
    assert_eq!(document.format, af_lyrics::Format::Krc);
    assert_eq!(document.lines[0].words[0].text, "Probe");
    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}
