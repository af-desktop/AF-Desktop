use super::*;

#[test]
fn url_parses_components_explicit_ports_userinfo_ipv6_and_mirror_paths() {
    let basic = Url::parse("HTTPS://GitHub.COM/owner/repo?a=1&b=2#top").unwrap();
    assert_eq!(basic.scheme(), "https");
    assert_eq!(basic.host_str(), Some("github.com"));
    assert_eq!(basic.port(), None);
    #[cfg(windows)]
    assert_eq!(basic.effective_port(), 443);
    assert_eq!(basic.username(), "");
    assert_eq!(basic.password(), None);
    assert_eq!(basic.path(), "/owner/repo");
    assert_eq!(
        basic.path_segments().unwrap().collect::<Vec<_>>(),
        vec!["owner", "repo"]
    );
    assert_eq!(basic.query(), Some("a=1&b=2"));
    assert_eq!(basic.fragment(), Some("top"));
    #[cfg(windows)]
    assert_eq!(basic.target(), "/owner/repo?a=1&b=2");
    assert_eq!(basic.as_str(), "https://github.com/owner/repo?a=1&b=2#top");

    let explicit_default = Url::parse("https://github.com:443/owner/repo").unwrap();
    assert_eq!(explicit_default.port(), Some(443));
    #[cfg(windows)]
    assert_eq!(explicit_default.effective_port(), 443);

    let explicit_http = Url::parse("http://127.0.0.1:8080").unwrap();
    assert_eq!(explicit_http.port(), Some(8080));
    assert_eq!(explicit_http.path(), "/");
    assert_eq!(explicit_http.query(), None);
    assert_eq!(explicit_http.fragment(), None);

    let mirror = Url::parse(
        "https://v4.gh-proxy.org/https://github.com/owner/repo/releases/download/v0.2.0/app.exe",
    )
    .unwrap();
    assert_eq!(
        mirror.path(),
        "/https://github.com/owner/repo/releases/download/v0.2.0/app.exe"
    );

    let user_only = Url::parse("https://alice@example.com/p").unwrap();
    assert_eq!(user_only.username(), "alice");
    assert_eq!(user_only.password(), None);

    let empty_pass = Url::parse("https://alice:@example.com/p").unwrap();
    assert_eq!(empty_pass.username(), "alice");
    assert_eq!(empty_pass.password(), Some(""));

    let only_delim = Url::parse("https://:@example.com/p").unwrap();
    assert_eq!(only_delim.username(), "");
    assert_eq!(only_delim.password(), Some(""));

    let full_auth = Url::parse("https://alice:secret@example.com/p").unwrap();
    assert_eq!(full_auth.username(), "alice");
    assert_eq!(full_auth.password(), Some("secret"));

    let ipv6 = Url::parse("http://[::1]:8080/api#frag").unwrap();
    assert_eq!(ipv6.host_str(), Some("[::1]"));
    assert_eq!(ipv6.port(), Some(8080));
    assert_eq!(ipv6.path(), "/api");
    assert_eq!(ipv6.fragment(), Some("frag"));

    let frag_only = Url::parse("https://example.com#section").unwrap();
    assert_eq!(frag_only.path(), "/");
    assert_eq!(frag_only.query(), None);
    assert_eq!(frag_only.fragment(), Some("section"));

    let empty_query = Url::parse("https://example.com?").unwrap();
    assert_eq!(empty_query.path(), "/");
    assert_eq!(empty_query.query(), Some(""));

    for bad in [
        "",
        "ftp://example.com/file",
        "javascript:alert(1)",
        "https:///missing-host",
        "https://example.com:0/path",
        "https://example.com:99999/path",
        "https://example.com:abc/path",
        "https://example.com/bad\r\npath",
        "https://example.com/bad\0path",
        "https://bad\\host/path",
        "http://[::1/path",
    ] {
        assert!(Url::parse(bad).is_err(), "expected error for {bad:?}");
    }
}

#[test]
fn url_join_and_query_pairs_roundtrip() {
    let base = Url::parse("https://example.com/a/b/page?old=1#frag").unwrap();
    assert_eq!(
        base.join("").unwrap().as_str(),
        "https://example.com/a/b/page?old=1#frag"
    );
    assert_eq!(
        base.join("#next").unwrap().as_str(),
        "https://example.com/a/b/page?old=1#next"
    );
    assert_eq!(
        base.join("?k=v").unwrap().as_str(),
        "https://example.com/a/b/page?k=v"
    );
    assert_eq!(
        base.join("/root/../x/./y").unwrap().as_str(),
        "https://example.com/x/y"
    );
    assert_eq!(
        base.join("../sibling").unwrap().as_str(),
        "https://example.com/a/sibling"
    );
    assert_eq!(
        base.join("//cdn.example.com/asset.bin").unwrap().as_str(),
        "https://cdn.example.com/asset.bin"
    );
    assert_eq!(
        base.join("https://other.example.com/z").unwrap().as_str(),
        "https://other.example.com/z"
    );

    let mut query_url = Url::parse("https://example.com/search#keep").unwrap();
    query_url.query_pairs_mut().extend_pairs([
        ("q", "Probe & Song"),
        ("jp", "ふ･れ･ん･ど･し･た･い"),
        ("plus", "a+b&c"),
    ]);
    assert_eq!(query_url.fragment(), Some("keep"));
    assert_eq!(
        query_url.query_pairs().collect::<Vec<_>>(),
        vec![
            ("q".into(), "Probe & Song".into()),
            ("jp".into(), "ふ･れ･ん･ど･し･た･い".into()),
            ("plus".into(), "a+b&c".into()),
        ]
    );
    assert_eq!(
        parse_query_pairs(b"a=1&&flag&b=two+words%21").collect::<Vec<_>>(),
        vec![
            ("a".into(), "1".into()),
            ("flag".into(), "".into()),
            ("b".into(), "two words!".into()),
        ]
    );
}

#[cfg(windows)]
mod client_tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::sync::Notify;
    use tokio::time::timeout;

    use super::*;

    async fn read_request(
        socket: &mut BufReader<tokio::net::TcpStream>,
    ) -> (String, String, String, Vec<u8>) {
        let mut request_line = String::new();
        socket.read_line(&mut request_line).await.unwrap();
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_owned();
        let target = parts.next().unwrap_or_default().to_owned();
        let mut headers = String::new();
        let mut content_length = 0usize;
        loop {
            let mut line = String::new();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                content_length = value.trim().parse().unwrap_or(0);
            }
            headers.push_str(&line);
        }
        let mut body = vec![0u8; content_length];
        if content_length > 0 {
            socket.read_exact(&mut body).await.unwrap();
        }
        (method, target, headers, body)
    }

    #[tokio::test]
    async fn sends_custom_headers_body_reads_retry_after_and_rejects_bad_headers() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            let (method, target, headers, body) = read_request(&mut socket).await;
            assert_eq!(method, "POST");
            assert_eq!(target, "/echo");
            assert_eq!(body, b"hello=world");
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("user-agent: custom-ua/1.0")
            );
            assert!(headers.to_ascii_lowercase().contains("x-test: ok"));
            let reply = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 17\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy";
            socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
        });

        let client = client_builder_direct(Duration::from_secs(2))
            .build()
            .unwrap();
        let response = client
            .post(format!("http://{addr}/echo"))
            .header("User-Agent", "custom-ua/1.0")
            .header("X-Test", "ok")
            .body("hello=world")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.header("retry-after"), Some("17"));
        assert_eq!(response.content_length(), Some(4));
        assert!(response.error_for_status().is_err());

        let bad_header = client
            .get(format!("http://{addr}/echo"))
            .header("X-Bad", "a\r\nb")
            .send()
            .await
            .unwrap_err();
        assert!(matches!(bad_header, HttpError::InvalidHeader));

        let https_only = client_builder_direct(Duration::from_secs(1))
            .https_only(true)
            .build()
            .unwrap();
        let scheme_err = https_only
            .get(format!("http://{addr}/echo"))
            .send()
            .await
            .unwrap_err();
        assert!(matches!(scheme_err, HttpError::SchemeNotAllowed));

        server.await.unwrap();
    }

    #[tokio::test]
    async fn custom_proxy_routes_external_target_through_proxy() {
        let proxy = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let proxy_addr = proxy.local_addr().unwrap();
        let seen_target = Arc::new(Mutex::new(String::new()));
        let seen = Arc::clone(&seen_target);

        let server = tokio::spawn(async move {
            let mut socket = BufReader::new(proxy.accept().await.unwrap().0);
            let (_method, target, _headers, _body) = read_request(&mut socket).await;
            *seen.lock().unwrap() = target;
            let reply = "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nvia-prx";
            socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
        });

        let client = client_builder_direct(Duration::from_secs(2))
            .proxy(format!("http://{proxy_addr}"))
            .build()
            .unwrap();
        let body = client
            .get("http://proxy-target.invalid:9/via-proxy")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body, "via-prx");
        assert_eq!(
            seen_target.lock().unwrap().as_str(),
            "http://proxy-target.invalid:9/via-proxy"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn redirect_policy_enforces_predicate_downgrades_303_and_strips_cross_origin_secrets() {
        let target = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let target_addr = target.local_addr().unwrap();
        let origin = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let origin_addr = origin.local_addr().unwrap();

        let target_srv = tokio::spawn(async move {
            let mut socket = BufReader::new(target.accept().await.unwrap().0);
            let (method, path, headers, body) = read_request(&mut socket).await;
            assert_eq!(method, "GET");
            assert_eq!(path, "/final");
            assert!(body.is_empty());
            let lower = headers.to_ascii_lowercase();
            assert!(!lower.contains("authorization:"));
            assert!(!lower.contains("cookie:"));
            assert!(!lower.contains("content-type:"));
            let reply = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
            socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
        });

        let origin_srv = tokio::spawn(async move {
            let mut socket = BufReader::new(origin.accept().await.unwrap().0);
            let (_method, path, _headers, _body) = read_request(&mut socket).await;
            assert_eq!(path, "/start");
            let reply = format!(
                "HTTP/1.1 303 See Other\r\nLocation: http://{target_addr}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
        });

        let client = client_builder_direct(Duration::from_secs(2))
            .redirect(RedirectPolicy::custom(move |url, count| {
                count < 2 && url.port() == Some(target_addr.port())
            }))
            .build()
            .unwrap();
        let body = client
            .post(format!("http://{origin_addr}/start"))
            .header("Authorization", "Bearer secret")
            .header("Cookie", "sid=1")
            .header("Content-Type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(body, "ok");

        origin_srv.await.unwrap();
        target_srv.await.unwrap();
    }

    #[tokio::test]
    async fn timeout_and_drop_abort_stalled_request_promptly() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let closed = Arc::new(Notify::new());
        let closed_srv = Arc::clone(&closed);

        let server = tokio::spawn(async move {
            // 1) 超时请求
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 256];
            let _ = s1.read(&mut buf).await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            drop(s1);

            // 2) 取消丢弃请求
            let (mut s2, _) = listener.accept().await.unwrap();
            let _ = s2.read(&mut buf).await;
            while matches!(s2.read(&mut buf).await, Ok(n) if n > 0) {}
            closed_srv.notify_waiters();
        });

        let client = client_builder_direct(Duration::from_millis(60))
            .build()
            .unwrap();
        let err = client
            .get(format!("http://{addr}/slow"))
            .send()
            .await
            .expect_err("expected timeout error");
        assert!(err.is_timeout());
        assert_eq!(err.to_string(), "timeout");

        let long_client = client_builder_direct(Duration::from_secs(10))
            .build()
            .unwrap();
        let cancelled = timeout(
            Duration::from_millis(80),
            long_client.get(format!("http://{addr}/hang")).send(),
        )
        .await;
        assert!(cancelled.is_err());
        timeout(Duration::from_secs(2), closed.notified())
            .await
            .expect("dropping HTTP request future must close socket promptly");

        server.await.unwrap();
    }
}
