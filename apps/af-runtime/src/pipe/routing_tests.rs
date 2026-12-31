//! 命名管道信封解码、命令路由分级、计时器冲突保护与媒体工作线程锁中毒恢复测试。

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use af_audio::{
    device::{Choice, Direction},
    volume::Change,
};
use af_contract::{
    Command, ErrorCode, Failure, Reply, Request, decode_request, identity,
    settings::{Mode as SettingsMode, Mutation},
    spectrum::Target as SpectrumTarget,
    timer::{Action as TimerAction, Mode as TimerMode, State as TimerState},
};
use af_diagnostics::Log;
use serde_json::json;
use tokio::{sync::mpsc, time::timeout};
use uuid::Uuid;

use super::{
    Services,
    dispatch::{PreparedJob, prepare_command},
};
use crate::{
    diagnostics::home::service::Service as Home,
    lyrics::{OnlineSources, service::Service as LyricsService},
    media_worker::Worker,
    settings::store::Store as SettingsStore,
    update::service::Service as Update,
};

fn test_services(root: &Path) -> Services {
    let settings = SettingsStore::open(root.to_path_buf()).unwrap();
    let log = Log::new(root.join(identity::LOGS_SUBDIR));
    let lyrics = LyricsService::new(Vec::new(), OnlineSources::default()).unwrap();
    Services::new(
        lyrics,
        (false, false, false),
        settings,
        log,
        Home::load(root),
        Update::new(root, None),
    )
}

fn expect_ready_err(job: PreparedJob) -> Failure {
    match job {
        PreparedJob::Ready(result) => (*result).expect_err("expected immediate failure"),
        _ => panic!("expected PreparedJob::Ready(Err(_))"),
    }
}

fn expect_timer(job: PreparedJob) -> af_contract::timer::Snapshot {
    match job {
        PreparedJob::Ready(result) => match *result {
            Ok(Reply::Timer { snapshot, .. }) => snapshot,
            other => panic!("expected Reply::Timer, got {other:?}"),
        },
        _ => panic!("expected PreparedJob::Ready(Ok(Reply::Timer))"),
    }
}

async fn next_input(rx: &mut mpsc::UnboundedReceiver<i32>) -> Option<i32> {
    timeout(Duration::from_secs(2), rx.recv()).await.unwrap()
}

#[test]
fn decode_request_reports_envelope_errors_and_echoes_valid_request_id() {
    let id = Uuid::from_u128(0x42);
    let malformed = decode_request::<Request>(b"{truncated").unwrap_err();
    assert_eq!(
        (malformed.0, malformed.1.code()),
        (None, ErrorCode::InvalidRequest)
    );

    for mismatch in [
        json!({"protocol_version": 2, "protocol_schema": "schema1", "request_id": id, "command": {"action": "status"}}),
        json!({"protocol_version": 1, "protocol_schema": "schema99", "request_id": id, "command": {"action": "status"}}),
        json!({"protocol_version": 1, "request_id": id, "command": {"action": "status"}}),
    ] {
        let err = decode_request::<Request>(&serde_json::to_vec(&mismatch).unwrap()).unwrap_err();
        assert_eq!((err.0, err.1.code()), (Some(id), ErrorCode::WireVersion));
    }

    for bad_id in [
        json!({"protocol_version": 1, "protocol_schema": "schema1", "request_id": Uuid::nil(), "command": {"action": "status"}}),
        json!({"protocol_version": 1, "protocol_schema": "schema1", "command": {"action": "status"}}),
    ] {
        let err = decode_request::<Request>(&serde_json::to_vec(&bad_id).unwrap()).unwrap_err();
        assert_eq!((err.0, err.1.code()), (None, ErrorCode::InvalidRequest));
    }

    let unknown = json!({"protocol_version": 1, "protocol_schema": "schema1", "request_id": id, "command": {"action": "unknown_op"}});
    let err = decode_request::<Request>(&serde_json::to_vec(&unknown).unwrap()).unwrap_err();
    assert_eq!((err.0, err.1.code()), (Some(id), ErrorCode::InvalidRequest));
}

#[test]
fn prepare_command_gates_inactive_lifecycle_and_classifies_routes() {
    let dir = tempfile::tempdir().unwrap();
    let instance: Arc<str> = "inst-active".into();
    let mut services = test_services(dir.path());

    services.lifecycle.locked = true;
    for blocked in [
        Command::MediaList,
        Command::AudioDevices,
        Command::MetricsInspect { gpu: false },
        Command::HomeInspect { refresh: true },
    ] {
        let err = expect_ready_err(prepare_command(blocked, &instance, &mut services));
        assert!(matches!(err, Failure::Unavailable(_)) && err.code() == ErrorCode::Unavailable);
    }
    assert!(
        matches!(prepare_command(Command::Status, &instance, &mut services), PreparedJob::Ready(r) if matches!(*r, Ok(Reply::Status { .. })))
    );
    assert!(matches!(
        prepare_command(Command::SettingsGet, &instance, &mut services),
        PreparedJob::Background {
            sampling: false,
            ..
        }
    ));
    assert!(matches!(
        prepare_command(
            Command::HomeInspect { refresh: false },
            &instance,
            &mut services
        ),
        PreparedJob::Direct(Command::HomeInspect { refresh: false })
    ));

    services.lifecycle.locked = false;
    assert!(
        matches!(prepare_command(Command::Stop, &instance, &mut services), PreparedJob::Ready(r) if matches!(*r, Ok(Reply::Stopping)))
    );
    assert!(matches!(
        prepare_command(Command::AudioDevices, &instance, &mut services),
        PreparedJob::Background {
            sampling: false,
            ..
        }
    ));
    assert!(matches!(
        prepare_command(
            Command::MetricsInspect { gpu: false },
            &instance,
            &mut services
        ),
        PreparedJob::Background { sampling: true, .. }
    ));
    let sys_spec = Command::SpectrumInspect {
        target: SpectrumTarget::SystemDefault,
        band_count: 14,
    };
    assert!(matches!(
        prepare_command(sys_spec, &instance, &mut services),
        PreparedJob::Background { sampling: true, .. }
    ));
    let follow = Command::SpectrumInspect {
        target: SpectrumTarget::FollowMedia,
        band_count: 14,
    };
    assert!(matches!(
        prepare_command(follow, &instance, &mut services),
        PreparedJob::FollowSpectrum { band_count: 14, .. }
    ));
    assert!(matches!(
        prepare_command(Command::MediaList, &instance, &mut services),
        PreparedJob::Direct(Command::MediaList)
    ));

    let stale_id = "stale".to_owned();
    for stale in [
        Command::StartupSet {
            instance_id: stale_id.clone(),
            enabled: true,
        },
        Command::DiagnosticsPrune {
            instance_id: stale_id.clone(),
        },
        Command::SettingsApply {
            instance_id: stale_id.clone(),
            revision: 0,
            mutation: Mutation::SetMode {
                mode: SettingsMode::DesktopCard,
                enabled: true,
            },
        },
        Command::AudioSetDefault {
            instance_id: stale_id.clone(),
            endpoint_id: "ep-1".into(),
            direction: Direction::Output,
            communications: false,
        },
        Command::SpectrumInspect {
            target: SpectrumTarget::Endpoint {
                instance_id: stale_id,
                endpoint_id: "ep-1".into(),
            },
            band_count: 14,
        },
    ] {
        let err = expect_ready_err(prepare_command(stale, &instance, &mut services));
        assert!(matches!(err, Failure::Rejected(_)) && err.code() == ErrorCode::Rejected);
    }

    let inst = instance.to_string();
    for invalid in [
        Command::AudioBluetoothBattery {
            instance_id: inst.clone(),
            device_id: String::new(),
        },
        Command::AudioSpatial {
            instance_id: inst.clone(),
            endpoint_id: "ep\0bad".into(),
        },
        Command::AudioApplicationRoute {
            instance_id: inst.clone(),
            application_id: "app-1".into(),
            direction: Direction::Output,
            choice: Some(Choice::Endpoint {
                id: "ep\0bad".into(),
            }),
        },
        Command::AudioApplicationControl {
            instance_id: inst,
            application_id: String::new(),
            change: Change::Mute { muted: true },
        },
        Command::SpectrumInspect {
            target: SpectrumTarget::SystemDefault,
            band_count: 0,
        },
        Command::LyricsTestSource {
            source_id: "unknown".into(),
            use_proxy: None,
        },
    ] {
        let err = expect_ready_err(prepare_command(invalid, &instance, &mut services));
        assert!(matches!(err, Failure::Contract(_)) && err.code() == ErrorCode::InvalidRequest);
    }
}

#[test]
fn timer_control_rejects_stale_generation_and_invalid_duration_without_corrupting_state() {
    let dir = tempfile::tempdir().unwrap();
    let instance: Arc<str> = "inst-timer".into();
    let mut services = test_services(dir.path());
    let mode = TimerMode::Countdown {
        duration_ms: 60_000,
    };

    let started = expect_timer(prepare_command(
        Command::TimerControl {
            instance_id: instance.to_string(),
            expected_generation: Some(0),
            action: TimerAction::Start { mode },
        },
        &instance,
        &mut services,
    ));
    assert_eq!(
        (started.generation, started.state),
        (1, TimerState::Running)
    );

    let conflict = expect_ready_err(prepare_command(
        Command::TimerControl {
            instance_id: instance.to_string(),
            expected_generation: Some(0),
            action: TimerAction::Start { mode },
        },
        &instance,
        &mut services,
    ));
    assert!(
        matches!(conflict, Failure::Rejected(_)) && conflict.code() == ErrorCode::TimerConflict
    );

    let invalid = expect_ready_err(prepare_command(
        Command::TimerControl {
            instance_id: instance.to_string(),
            expected_generation: Some(1),
            action: TimerAction::Start {
                mode: TimerMode::Countdown { duration_ms: 0 },
            },
        },
        &instance,
        &mut services,
    ));
    assert!(matches!(invalid, Failure::Contract(_)) && invalid.code() == ErrorCode::TimerInvalid);

    let after = expect_timer(prepare_command(
        Command::TimerStatus,
        &instance,
        &mut services,
    ));
    assert_eq!(
        (after.generation, after.state, after.mode),
        (1, TimerState::Running, mode)
    );
}

#[tokio::test]
async fn media_worker_recovers_from_poisoned_exchange_without_losing_updates() {
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel();
    let worker = Worker::start(1_i32, Duration::ZERO, move |input| {
        let _ = entered_tx.send(*input);
        let _ = gate_rx.recv();
        *input * 10
    });

    assert_eq!(next_input(&mut entered_rx).await, Some(1));
    gate_tx.send(()).unwrap();
    // 第二轮进入 poll 时，第一轮的读数 10 已写入交换区。
    assert_eq!(next_input(&mut entered_rx).await, Some(1));
    assert!(
        catch_unwind(AssertUnwindSafe(
            || worker.with_latest(|_| panic!("inject poison"))
        ))
        .is_err()
    );
    assert_eq!(worker.with_latest(|value| value.copied()), Some(10));
    assert_eq!(worker.take_latest(2), Some(10));

    gate_tx.send(()).unwrap();
    assert_eq!(next_input(&mut entered_rx).await, Some(2));
    assert_eq!(worker.take_latest(3), Some(10));

    gate_tx.send(()).unwrap();
    assert_eq!(next_input(&mut entered_rx).await, Some(3));
    assert_eq!(worker.with_latest(|value| value.copied()), Some(20));

    drop(gate_tx);
    worker.stop().await;
}
