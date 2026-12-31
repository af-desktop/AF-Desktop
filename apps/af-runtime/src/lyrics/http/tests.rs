use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;

use super::*;

#[test]
fn per_source_proxy_defaults_and_overrides_are_isolated() {
    let policy = SourceProxyPolicy::default();
    for domestic in ["Netease", "NeteaseSearch", "QQMusic", "Kugou", "SodaMusic"] {
        assert!(
            !policy.uses_proxy(domestic),
            "{domestic} defaults to direct"
        );
    }
    for international in ["LRCLIB", "AppleMusic"] {
        assert!(
            policy.uses_proxy(international),
            "{international} defaults to proxy"
        );
    }

    let overrides = BTreeMap::from([
        ("QQMusic".to_owned(), true),
        ("LRCLIB".to_owned(), false),
        ("Netease".to_owned(), true),
    ]);
    policy.update(&overrides);
    assert!(policy.uses_proxy("QQMusic"));
    assert!(!policy.uses_proxy("LRCLIB"));
    assert!(policy.uses_proxy("Netease"));
    assert!(policy.uses_proxy("NeteaseSearch"));
    assert!(policy.uses_proxy("AppleMusic"));
    assert!(!policy.uses_proxy("Kugou"));

    let split_netease = BTreeMap::from([
        ("Netease".to_owned(), true),
        ("NeteaseSearch".to_owned(), false),
    ]);
    policy.update(&split_netease);
    assert!(policy.uses_proxy("Netease"));
    assert!(!policy.uses_proxy("NeteaseSearch"));
}

#[tokio::test]
async fn proxy_clients_route_direct_and_proxied_requests_independently() {
    let direct_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let proxy_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let direct_addr = direct_listener.local_addr().unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let accept_once = |listener: TcpListener, body: &'static str| async move {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            loop {
                let mut header = String::new();
                socket.read_line(&mut header).await.unwrap();
                if header == "\r\n" {
                    break;
                }
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
        };
        tokio::join!(
            accept_once(direct_listener, "direct"),
            accept_once(proxy_listener, "proxied")
        );
    });

    let policy = SourceProxyPolicy::default();
    let direct_client = client_builder_direct(Duration::from_secs(1))
        .build()
        .unwrap();
    let proxied_client = client_builder_direct(Duration::from_secs(1))
        .proxy(format!("http://{proxy_addr}"))
        .build()
        .unwrap();
    let clients = ProxyClients::from_clients(direct_client, proxied_client, policy.clone());

    let qq_body = clients
        .client_for("QQMusic")
        .get(format!("http://{direct_addr}/qq"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(qq_body, "direct");

    let lrclib_body = clients
        .client_for("LRCLIB")
        .get("http://lrclib.invalid/api/search")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(lrclib_body, "proxied");

    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}

async fn spawn_probe_server(
    status: &'static str,
    headers: &'static str,
    body: &'static str,
    keep_open: bool,
) -> (Url, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = Url::parse(&format!("http://{}/probe", listener.local_addr().unwrap())).unwrap();
    let handle = tokio::spawn(async move {
        let mut socket = BufReader::new(listener.accept().await.unwrap().0);
        let mut request_line = String::new();
        socket.read_line(&mut request_line).await.unwrap();
        loop {
            let mut line = String::new();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        );
        socket
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
        if keep_open {
            let _ = socket.read_u8().await;
        }
        request_line
    });
    (url, handle)
}

#[tokio::test]
async fn source_tester_reports_http_status_empty_soda_and_timeout() {
    let policy = SourceProxyPolicy::default();
    let make_tester = |overrides: BTreeMap<&'static str, Url>, timeout_dur: Duration| {
        let client = client_builder_direct(timeout_dur).build().unwrap();
        SourceTester {
            clients: ProxyClients::from_clients(client.clone(), client, policy.clone()),
            timeout: timeout_dur,
            endpoint_overrides: overrides,
        }
    };

    // 任意 HTTP 状态码视为可达
    let (qq_url, qq_srv) = spawn_probe_server("405 Method Not Allowed", "", "", false).await;
    let tester = make_tester(
        BTreeMap::from([("QQMusic", qq_url)]),
        Duration::from_secs(1),
    );
    let qq = tester.test("QQMusic", None).await.unwrap();
    assert!(qq.reachable);
    assert!(!qq.used_proxy);
    assert_eq!(qq.detail.as_deref(), Some("405"));
    qq_srv.await.unwrap();

    // 汽水音乐 200 空响应识别为不可达 ("empty")
    let (soda_empty_url, soda_empty_srv) = spawn_probe_server("200 OK", "", "", false).await;
    let tester = make_tester(
        BTreeMap::from([("SodaMusic", soda_empty_url)]),
        Duration::from_secs(1),
    );
    let soda_empty = tester.test("SodaMusic", Some(true)).await.unwrap();
    assert!(!soda_empty.reachable);
    assert!(soda_empty.used_proxy);
    assert_eq!(soda_empty.detail.as_deref(), Some("empty"));
    soda_empty_srv.await.unwrap();

    // 汽水音乐 200 非空响应为可达
    let (soda_ok_url, soda_ok_srv) = spawn_probe_server("200 OK", "", "{}", false).await;
    let tester = make_tester(
        BTreeMap::from([("SodaMusic", soda_ok_url)]),
        Duration::from_secs(1),
    );
    let soda_ok = tester.test("SodaMusic", None).await.unwrap();
    assert!(soda_ok.reachable);
    assert_eq!(soda_ok.detail.as_deref(), Some("200"));
    soda_ok_srv.await.unwrap();

    // 未知来源返回 None
    assert!(tester.test("UnknownSource", None).await.is_none());

    // 超时识别为 timeout
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let hang_url = Url::parse(&format!("http://{}/hang", listener.local_addr().unwrap())).unwrap();
    let hang_srv = tokio::spawn(async move {
        let mut socket = BufReader::new(listener.accept().await.unwrap().0);
        let mut buf = String::new();
        let _ = socket.read_line(&mut buf).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    });
    let tester = make_tester(
        BTreeMap::from([("LRCLIB", hang_url)]),
        Duration::from_millis(60),
    );
    let timed_out = tester.test("LRCLIB", None).await.unwrap();
    assert!(!timed_out.reachable);
    assert!(timed_out.used_proxy);
    assert_eq!(timed_out.detail.as_deref(), Some("timeout"));
    hang_srv.await.unwrap();
}
