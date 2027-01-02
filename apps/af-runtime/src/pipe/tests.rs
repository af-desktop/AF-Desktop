//! 本地管道服务、日志目录解析与安全模式插件禁用标记测试。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use af_client::request_at;
use af_contract::{
    Command, ErrorCode, Failure, LifecycleStatus, PROTOCOL_VERSION, Reply, Request, Response,
    Schema, identity,
    lyrics::{Snapshot as LyricsSnapshot, State as LyricsState},
    settings::{ApplyStatus, Mutation, PreferenceChanges},
};
use af_diagnostics::Log;
use af_wire::{MAX_FRAME_BYTES, connect, name, read_frame, security};
use tokio::{
    io::AsyncWriteExt, net::windows::named_pipe::ClientOptions, sync::watch, time::timeout,
};
use uuid::Uuid;
use windows::Win32::System::Com::CoCreateGuid;

use super::{
    IO_TIMEOUT, PIPE_INSTANCES, Services, log_directory_with, reconcile_safe_mode_plugins, run,
};
use crate::diagnostics::home::service::Service as Home;
use crate::lyrics::{OnlineSources, service::Service as LyricsService};
use crate::settings::store::Store as SettingsStore;
use crate::update::service::Service as Update;

#[test]
fn log_directory_honors_env_override_and_preserves_isolated_settings_root() {
    let root = Path::new(r"C:\Temp\af-isolated");
    let env_dir = PathBuf::from(r"C:\Temp\af-custom-logs");
    let default_dir = PathBuf::from(format!(
        r"C:\Users\demo\AppData\Local\{}\{}",
        identity::DATA_DIR_NAME,
        identity::LOGS_SUBDIR
    ));

    assert_eq!(
        log_directory_with(root, true, None, || Some(default_dir.clone())),
        root.join(identity::LOGS_SUBDIR)
    );
    assert_eq!(
        log_directory_with(root, true, Some(env_dir.clone()), || Some(
            default_dir.clone()
        )),
        env_dir
    );
    assert_eq!(
        log_directory_with(root, false, None, || Some(default_dir.clone())),
        default_dir
    );
    assert_eq!(
        log_directory_with(root, false, Some(env_dir.clone()), || Some(default_dir)),
        env_dir
    );
}

#[test]
fn safe_mode_plugins_disabled_is_consumed_once_on_writable_settings_store() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    crate::safe_mode::disable_plugins(root).unwrap();
    assert!(af_diagnostics::safe_mode::load(root).plugins_disabled);

    // 首次正常启动消费一次性安全模式禁用标记，同时 settings.json 已持久化为 false。
    let mut store = SettingsStore::open(root.to_path_buf()).unwrap();
    let safe_flag = af_diagnostics::safe_mode::load(root).plugins_disabled;
    assert!(safe_flag);
    assert!(!reconcile_safe_mode_plugins(root, &mut store, safe_flag));
    assert!(!af_diagnostics::safe_mode::load(root).plugins_disabled);
    assert!(!store.snapshot().current.application.plugins_enabled);

    // 用户在设置中重新开启扩展插件。
    let rev = store.snapshot().revision;
    let applied = store
        .apply(
            rev,
            Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    plugins_enabled: Some(true),
                    ..Default::default()
                }),
            },
        )
        .unwrap();
    assert_eq!(applied.status, ApplyStatus::Applied);
    assert!(applied.snapshot.current.application.plugins_enabled);
    drop(store);

    // 下次重启不会再被 safe-mode.json 覆盖回 false。
    let mut reopened = SettingsStore::open(root.to_path_buf()).unwrap();
    let next_flag = af_diagnostics::safe_mode::load(root).plugins_disabled;
    assert!(!next_flag);
    assert!(!reconcile_safe_mode_plugins(root, &mut reopened, next_flag));
    assert!(reopened.snapshot().current.application.plugins_enabled);
    drop(reopened);

    // 只读未来 schema 下保留运行期强制覆盖，不提前消费安全模式标记。
    let ro_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        ro_dir.path().join("settings.json"),
        br#"{"schema":99,"format":"schema99"}"#,
    )
    .unwrap();
    crate::safe_mode::disable_plugins(ro_dir.path()).unwrap();
    let mut ro_store = SettingsStore::open(ro_dir.path().to_path_buf()).unwrap();
    assert!(reconcile_safe_mode_plugins(
        ro_dir.path(),
        &mut ro_store,
        af_diagnostics::safe_mode::load(ro_dir.path()).plugins_disabled,
    ));
    assert!(af_diagnostics::safe_mode::load(ro_dir.path()).plugins_disabled);
}

#[tokio::test]
async fn concurrent_fast_requests_complete_while_sampling_is_in_flight() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let sid = security::current_logon_sid().unwrap();
            // SAFETY: GUID 由 API 按值返回，用于隔离本用例的管道名。
            let name = format!("{}-concurrency-{:?}", name(&sid), unsafe {
                CoCreateGuid().unwrap()
            });
            let settings_dir = tempfile::tempdir().unwrap();
            let pipe = security::create_bounded_server(&name, &sid, true, PIPE_INSTANCES).unwrap();
            let server_sid = sid.clone();
            let server_name = name.clone();
            let settings = SettingsStore::open(settings_dir.path().into()).unwrap();
            let log = Log::new(settings_dir.path().join(identity::LOGS_SUBDIR));
            let home = Home::load(settings_dir.path());
            let update = Update::new(settings_dir.path(), None);
            let (_status, updates) = watch::channel(LifecycleStatus::default());
            let server = tokio::task::spawn_local(async move {
                run(
                    pipe,
                    &server_name,
                    &server_sid,
                    std::future::pending(),
                    updates,
                    None,
                    Services::new(
                        LyricsService::new(Vec::new(), OnlineSources::default()).unwrap(),
                        (false, false, false),
                        settings,
                        log,
                        home,
                        update,
                    ),
                    None,
                )
                .await
                .expect("test server failed");
            });

            let metrics_name = name.clone();
            let metrics_sid = sid.clone();
            let sampling = tokio::task::spawn_local(async move {
                request_at(
                    &metrics_name,
                    &metrics_sid,
                    Request::new(Uuid::new_v4(), Command::MetricsInspect { gpu: false }),
                )
                .await
            });

            // 让 1000ms 的指标采样先进入后台执行，再并发发起快速 IPC 请求。
            tokio::time::sleep(Duration::from_millis(60)).await;
            let fast_started = Instant::now();
            let (status_reply, settings_reply) = tokio::join!(
                request_at(&name, &sid, Request::new(Uuid::new_v4(), Command::Status)),
                request_at(
                    &name,
                    &sid,
                    Request::new(Uuid::new_v4(), Command::SettingsGet)
                ),
            );
            let fast_elapsed = fast_started.elapsed();
            assert!(
                matches!(status_reply.unwrap(), Ok(Reply::Status { .. })),
                "concurrent Status failed"
            );
            assert!(
                matches!(settings_reply.unwrap(), Ok(Reply::SettingsSnapshot { .. })),
                "concurrent SettingsGet failed"
            );
            assert!(
                fast_elapsed < Duration::from_millis(400),
                "fast IPC requests blocked behind 1000ms sample: {fast_elapsed:?}"
            );
            assert!(
                !sampling.is_finished(),
                "sampling finished before 1000ms window"
            );

            let sampled = sampling.await.unwrap().unwrap().unwrap();
            assert!(matches!(
                sampled,
                Reply::MetricsInspected { samples, .. } if samples.len() == 3
            ));

            let stopping = request_at(&name, &sid, Request::new(Uuid::new_v4(), Command::Stop))
                .await
                .unwrap();
            assert!(matches!(stopping, Ok(Reply::Stopping)));
            timeout(IO_TIMEOUT, server).await.unwrap().unwrap();
        })
        .await;
}

#[tokio::test]
#[ignore = "requires Windows named pipes and a logged-on user token"]
async fn pipe_rejects_invalid_requests_and_restarts_with_new_identity() {
    tokio::task::LocalSet::new()
        .run_until(exercise_pipe())
        .await;
}

async fn exercise_pipe() {
    let sid = security::current_logon_sid().unwrap();
    // SAFETY: GUID 由 API 按值返回，用于隔离本用例的管道名。
    let name = format!("{}-test-{:?}", name(&sid), unsafe {
        CoCreateGuid().unwrap()
    });
    let mut previous_id = None;
    let settings_dir = tempfile::tempdir().unwrap();
    for _ in 0..2 {
        let pipe = security::create_bounded_server(&name, &sid, true, PIPE_INSTANCES).unwrap();
        assert!(security::create_bounded_server(&name, &sid, true, PIPE_INSTANCES).is_err());
        let server_sid = sid.clone();
        let server_name = name.clone();
        let settings = SettingsStore::open(settings_dir.path().into()).unwrap();
        let log = Log::new(settings_dir.path().join(identity::LOGS_SUBDIR));
        let home = Home::load(settings_dir.path());
        let update = Update::new(settings_dir.path(), None);
        let (_status, updates) = watch::channel(LifecycleStatus::default());
        let server = tokio::task::spawn_local(async move {
            run(
                pipe,
                &server_name,
                &server_sid,
                std::future::pending(),
                updates,
                None,
                Services::new(
                    LyricsService::new(Vec::new(), OnlineSources::default()).unwrap(),
                    (false, false, false),
                    settings,
                    log,
                    home,
                    update,
                ),
                None,
            )
            .await
            .expect("test server failed");
        });

        let mut client = ClientOptions::new().open(&name).unwrap();
        client.write_u32_le(MAX_FRAME_BYTES + 1).await.unwrap();
        let response: Response = timeout(IO_TIMEOUT, read_frame(&mut client))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            response.result.unwrap_err().code(),
            ErrorCode::InvalidRequest
        );
        assert!(response.request_id.is_none());
        drop(client);

        let get_status = |version| {
            let mut request = Request::new(Uuid::new_v4(), Command::Status);
            request.protocol_version = version;
            request_at(&name, &sid, request)
        };
        if previous_id.is_none() {
            let mut idle_clients = Vec::with_capacity(PIPE_INSTANCES);
            for _ in 0..PIPE_INSTANCES {
                idle_clients.push(timeout(IO_TIMEOUT, connect(&name)).await.unwrap().unwrap());
                tokio::task::yield_now().await;
            }
            let refused = timeout(Duration::from_secs(1), get_status(PROTOCOL_VERSION))
                .await
                .expect("command admission did not return promptly")
                .unwrap();
            assert!(matches!(
                refused,
                Err(Failure::Unavailable(ref problem)) if problem.message == "Runtime command queue is full"
            ));
            drop(idle_clients);
        }
        let error = get_status(PROTOCOL_VERSION + 1).await.unwrap().unwrap_err();
        assert_eq!(error.code(), ErrorCode::WireVersion);
        assert!(error.problem().request_id.is_some());
        let Ok(Reply::Status {
            instance_id,
            protocol_version,
            protocol_schema,
            ..
        }) = get_status(PROTOCOL_VERSION).await.unwrap()
        else {
            panic!("status request did not return an instance ID");
        };
        assert_eq!((protocol_version, protocol_schema), (1, Schema::Schema1));
        assert_ne!(previous_id.replace(instance_id.clone()), Some(instance_id));

        let inspected = request_at(
            &name,
            &sid,
            Request::new(Uuid::new_v4(), Command::LyricsInspect),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(
            inspected,
            Reply::LyricsInspected {
                snapshot: LyricsSnapshot {
                    track: None,
                    state: LyricsState::Disabled
                },
                ..
            }
        ));

        let edit_initial = request_at(
            &name,
            &sid,
            Request::new(Uuid::new_v4(), Command::LayoutEditGet),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(
            edit_initial,
            Reply::LayoutEdit {
                ref instance_id,
                active: false,
            } if previous_id.as_deref() == Some(instance_id.as_str())
        ));
        let wrong_instance = request_at(
            &name,
            &sid,
            Request::new(
                Uuid::new_v4(),
                Command::LayoutEditSet {
                    instance_id: "stale-instance".into(),
                    active: true,
                },
            ),
        )
        .await
        .unwrap();
        assert!(matches!(wrong_instance, Err(Failure::Rejected(_))));
        let edit_on = request_at(
            &name,
            &sid,
            Request::new(
                Uuid::new_v4(),
                Command::LayoutEditSet {
                    instance_id: previous_id.clone().unwrap(),
                    active: true,
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(edit_on, Reply::LayoutEdit { active: true, .. }));
        let edit_after = request_at(
            &name,
            &sid,
            Request::new(Uuid::new_v4(), Command::LayoutEditGet),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(edit_after, Reply::LayoutEdit { active: true, .. }));

        let stopping = request_at(&name, &sid, Request::new(Uuid::new_v4(), Command::Stop))
            .await
            .unwrap();
        assert!(matches!(stopping, Ok(Reply::Stopping)));
        timeout(IO_TIMEOUT, server).await.unwrap().unwrap();
        assert!(get_status(PROTOCOL_VERSION).await.is_err());
    }
}

#[tokio::test]
async fn spectrum_inspect_accepts_32_bands_and_rejects_33_bands() {
    use std::sync::Arc;

    use af_contract::spectrum::Target as SpectrumTarget;

    use super::dispatch::{PreparedJob, prepare_command};

    let settings_dir = tempfile::tempdir().unwrap();
    let settings = SettingsStore::open(settings_dir.path().into()).unwrap();
    let log = Log::new(settings_dir.path().join(identity::LOGS_SUBDIR));
    let home = Home::load(settings_dir.path());
    let update = Update::new(settings_dir.path(), None);
    let mut services = Services::new(
        LyricsService::new(Vec::new(), OnlineSources::default()).unwrap(),
        (false, false, false),
        settings,
        log,
        home,
        update,
    );
    let instance_id: Arc<str> = Arc::from("inst-spectrum-test");

    let accepted = prepare_command(
        Command::SpectrumInspect {
            target: SpectrumTarget::FollowMedia,
            band_count: 48,
        },
        &instance_id,
        &mut services,
    );
    assert!(matches!(
        accepted,
        PreparedJob::FollowSpectrum {
            target: SpectrumTarget::FollowMedia,
            band_count: 48,
        }
    ));

    let rejected = prepare_command(
        Command::SpectrumInspect {
            target: SpectrumTarget::FollowMedia,
            band_count: 49,
        },
        &instance_id,
        &mut services,
    );
    match rejected {
        PreparedJob::Ready(result) => {
            let err = result.expect_err("band_count=49 should be rejected");
            assert!(matches!(err, Failure::Contract(_)));
            assert_eq!(err.code(), ErrorCode::InvalidRequest);
            assert_eq!(err.code().as_str(), "AF-IPC-002");
        }
        _ => panic!("expected immediate Contract rejection for band_count=49"),
    }
}
