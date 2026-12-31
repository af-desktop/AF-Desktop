use super::*;
use af_contract::update::Package;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

const DEADLINE: Duration = Duration::from_secs(5);
const SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

async fn respond_raw(
    listener: &TcpListener,
    path: &str,
    raw_response: &str,
) -> BufReader<TcpStream> {
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = BufReader::new(socket);
    let mut line = String::new();
    socket.read_line(&mut line).await.unwrap();
    assert!(line.starts_with(&format!("GET {path} ")));
    loop {
        line.clear();
        assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
    }
    socket
        .get_mut()
        .write_all(raw_response.as_bytes())
        .await
        .unwrap();
    socket
}

async fn respond(listener: &TcpListener, path: &str, body: &str) -> BufReader<TcpStream> {
    let response =
        format!("HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\n{body}");
    respond_raw(listener, path, &response).await
}

#[tokio::test]
async fn tries_mirror_after_bad_digest_and_cancel_keeps_ready_package() {
    timeout(DEADLINE, async {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path());
        let current = "0.1.0".parse().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            respond(&listener, "/primary", "bad").await;
            respond(&listener, "/mirror", "abc").await;
            // 保持最后一个响应未完成，直到下载客户端主动断开。
            let mut socket = respond(&listener, "/partial", "a").await;
            match socket.read(&mut [0; 1]).await {
                Ok(0) => {}
                Err(err) if err.kind() == io::ErrorKind::ConnectionReset => {}
                other => panic!("expected peer disconnect, got {other:?}"),
            }
        });
        let manifest = |version: &str, paths: &[&str]| Manifest {
            version: version.into(),
            title: None,
            changelog: vec![],
            minimum_supported_version: None,
            mandatory: false,
            release_page: String::new(),
            portable_url: None,
            packages: paths
                .iter()
                .map(|path| Package {
                    url: format!("http://{endpoint}{path}"),
                    sha256: SHA256.into(),
                    size: Some(3),
                })
                .collect(),
        };
        let client = http::client_builder(DEADLINE).no_proxy().build().unwrap();
        let ready = fetch_packages(
            &client,
            store.clone(),
            current,
            manifest("0.2.0", &["/primary", "/mirror"]),
            Arc::new(Cancellation::default()),
        )
        .await
        .unwrap();
        assert_eq!(ready.version, "0.2.0");

        let cancel = Arc::new(Cancellation::default());
        let cancellation = Arc::clone(&cancel);
        let download_store = store.clone();
        let next = manifest("0.3.0", &["/partial"]);
        let download = tokio::spawn(async move {
            fetch_packages(&client, download_store, current, next, cancellation).await
        });
        let updates = root.path().join("updates");
        let has_partial = || {
            std::fs::read_dir(&updates).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "part")
            })
        };
        while !has_partial() {
            assert!(!download.is_finished());
            sleep(Duration::from_millis(10)).await;
        }
        cancel.stop();
        assert_eq!(
            download.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(!has_partial());
        assert_eq!(
            store.recover(current, &AtomicBool::new(false)).unwrap(),
            Some(ready)
        );
        server.await.unwrap();
    })
    .await
    .expect("loopback download exceeded the test deadline");
}

#[tokio::test]
async fn collect_discards_checked_and_downloaded_results_after_cancellation() {
    timeout(DEADLINE, async {
        let root = tempfile::tempdir().unwrap();
        let manifest_path = root.path().join("manifest.json");
        let asset_url = format!(
            "https://github.com/{}/{}/releases/download/v99.0.0/setup.exe",
            af_contract::identity::REPOSITORY_OWNER,
            af_contract::identity::REPOSITORY_NAME,
        );
        let manifest_json = serde_json::json!({
            "schemaVersion": 1,
            "version": "99.0.0",
            "packages": [{
                "url": asset_url,
                "sha256": SHA256,
                "size": 3,
            }],
        });
        std::fs::write(&manifest_path, manifest_json.to_string()).unwrap();

        let mut service = Service::new(root.path(), Some(manifest_path));
        service.check().unwrap();
        while !service
            .job
            .as_ref()
            .is_some_and(|job| job.result.is_finished())
        {
            sleep(Duration::from_millis(1)).await;
        }
        service.cancel();
        service.collect().await;
        let snapshot = service.snapshot();
        assert_eq!(snapshot.state, State::Cancelled);
        assert!(snapshot.manifest.is_none());
        assert!(snapshot.decision.is_none());

        service.start(State::Downloading, |_| async move {
            let downloaded = ReadyPackage {
                version: "99.0.0".into(),
                sha256: SHA256.into(),
            };
            Ok(Completed::Downloaded(downloaded))
        });
        while !service
            .job
            .as_ref()
            .is_some_and(|job| job.result.is_finished())
        {
            sleep(Duration::from_millis(1)).await;
        }
        service.cancel();
        service.collect().await;
        let snapshot = service.snapshot();
        assert_eq!(snapshot.state, State::Cancelled);
        assert!(snapshot.ready.is_none());
    })
    .await
    .expect("cancellation test exceeded the test deadline");
}

#[tokio::test]
async fn rejects_out_of_bounds_package_sizes_before_request_and_verifies_expected_size() {
    timeout(DEADLINE, async {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path());
        let current = "0.1.0".parse().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let client = http::client_builder(DEADLINE).no_proxy().build().unwrap();

        let make_manifest = |packages: &[(&str, Option<u64>)]| Manifest {
            version: "0.2.0".into(),
            title: None,
            changelog: vec![],
            minimum_supported_version: None,
            mandatory: false,
            release_page: String::new(),
            portable_url: None,
            packages: packages
                .iter()
                .map(|(path, size)| Package {
                    url: format!("http://{endpoint}{path}"),
                    sha256: SHA256.into(),
                    size: *size,
                })
                .collect(),
        };

        let invalid_sizes = [
            ("/zero", Some(0)),
            ("/oversized", Some(MAX_PACKAGE_BYTES + 1)),
        ];
        for (path, bad_size) in invalid_sizes {
            let error = fetch_packages(
                &client,
                store.clone(),
                current,
                make_manifest(&[(path, bad_size)]),
                Arc::new(Cancellation::default()),
            )
            .await
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), "Update package size out of bounds");
        }

        let server = tokio::spawn(async move {
            respond_raw(
                &listener,
                "/header-mismatch",
                "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd",
            )
            .await;
            respond_raw(
                &listener,
                "/short-body",
                "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nab",
            )
            .await;
            respond_raw(
                &listener,
                "/long-body",
                "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nabcd",
            )
            .await;
            respond_raw(
                &listener,
                "/fallback-header",
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nab",
            )
            .await;
            respond(&listener, "/valid", "abc").await;
        });

        for path in ["/header-mismatch", "/short-body", "/long-body"] {
            let error = fetch_packages(
                &client,
                store.clone(),
                current,
                make_manifest(&[(path, Some(3))]),
                Arc::new(Cancellation::default()),
            )
            .await
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), "Update package size mismatch");
        }

        // 前置越界镜像源在发请求前即被跳过；若发起连接会破坏服务端按序断言的请求路径。
        let ready = fetch_packages(
            &client,
            store.clone(),
            current,
            make_manifest(&[
                ("/skip-zero", Some(0)),
                ("/skip-oversized", Some(MAX_PACKAGE_BYTES + 1)),
                ("/fallback-header", Some(3)),
                ("/valid", Some(3)),
            ]),
            Arc::new(Cancellation::default()),
        )
        .await
        .unwrap();
        assert_eq!(ready.version, "0.2.0");

        server.await.unwrap();
    })
    .await
    .expect("size validation test exceeded the test deadline");
}
