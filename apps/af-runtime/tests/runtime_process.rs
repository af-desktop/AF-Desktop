#![cfg(windows)]

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command as Process, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use af_client::{request_at, watch_bus_at};
use af_contract::{Command, Failure, Reply, Request, bus, identity, settings, timer};
use af_diagnostics::safe_mode::{
    DEFAULT_FAILURE_THRESHOLD, SafeModeState, StartupDisposition, StartupGuard, load, state_path,
};
use af_runtime::{safe_mode, settings::store::Store};
use af_wire::security;
use serde_json::Value;
use uuid::Uuid;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CreateMutexW};
use windows::core::{HSTRING, PCWSTR};

#[derive(Clone)]
struct TestScope {
    sid: String,
    namespace: String,
    pipe_name: String,
}

impl TestScope {
    fn new(label: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let sid = security::current_logon_sid().unwrap();
        let namespace = format!("rt-{label}-{}-{seq}", std::process::id());
        assert!(
            identity::parse_test_namespace(&namespace).is_some(),
            "invalid test namespace: {namespace}"
        );
        let pipe_name = af_wire::name_in_namespace(&sid, Some(&namespace));
        Self {
            sid,
            namespace,
            pipe_name,
        }
    }

    fn query(&self, command: Command) -> std::io::Result<Result<Reply, Failure>> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(request_at(
            &self.pipe_name,
            &self.sid,
            Request::new(Uuid::new_v4(), command),
        ))
    }

    fn watch_bus(
        &self,
        topics: BTreeSet<bus::Topic>,
        after: Option<bus::Cursor>,
        count: usize,
        timeout: Duration,
    ) -> std::io::Result<Result<Vec<bus::Event>, Failure>> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(watch_bus_at(
            &self.pipe_name,
            &self.sid,
            topics,
            after,
            count,
            timeout,
        ))
    }

    fn handoff_mutex_name(&self) -> HSTRING {
        HSTRING::from(identity::update_install_mutex_name(
            &self.sid,
            Some(&self.namespace),
        ))
    }
}

struct Runtime(Child);

impl Runtime {
    fn command(root: &Path, scope: &TestScope) -> Process {
        let mut command = Process::new(env!("CARGO_BIN_EXE_af-runtime"));
        command
            .args(["serve", "--settings-root"])
            .arg(root)
            .env(identity::ENV_DISABLE_SAFE_MODE_UI, "1")
            .env(identity::ENV_TEST_NAMESPACE, &scope.namespace)
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command
    }

    fn take_stderr(&mut self) -> String {
        let mut stderr = String::new();
        if let Some(mut pipe) = self.0.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr);
        }
        stderr
    }

    fn start(root: &Path, scope: &TestScope) -> (Self, String) {
        assert!(
            !matches!(scope.query(Command::Status), Ok(Ok(_))),
            "runtime already active in namespace {}",
            scope.namespace
        );
        let mut child = Self(Self::command(root, scope).spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(6);
        let instance = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                let stderr = child.take_stderr();
                panic!("isolated runtime exited ({status}): {stderr}");
            }
            if let Ok(Ok(Reply::Status { instance_id, .. })) = scope.query(Command::Status) {
                break instance_id;
            }
            assert!(Instant::now() < deadline, "isolated runtime did not start");
            std::thread::sleep(Duration::from_millis(25));
        };
        (child, instance)
    }

    fn stop(mut self, scope: &TestScope) {
        assert!(matches!(
            scope.query(Command::Stop),
            Ok(Ok(Reply::Stopping))
        ));
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                assert!(status.success(), "unexpected stop exit: {status}");
                return;
            }
            assert!(Instant::now() < deadline, "isolated runtime did not stop");
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
#[ignore = "starts an isolated Windows runtime in the current logon session"]
fn runtime_restart_preserves_settings_and_rejects_the_previous_instance() {
    let scope = TestScope::new("restart");
    let root = tempfile::tempdir().unwrap();
    assert_start_blocked_during_handoff(root.path(), &scope);
    let (first, old_instance) = Runtime::start(root.path(), &scope);
    let Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })) = scope.query(Command::SettingsGet) else {
        panic!("settings snapshot unavailable");
    };
    let change = |instance_id, revision| Command::SettingsApply {
        instance_id,
        revision,
        mutation: settings::Mutation::SetPreferences {
            changes: Box::new(settings::PreferenceChanges {
                appearance: Some(settings::AppearanceSettings {
                    theme: "runtime-process-test".into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        },
    };
    let Ok(Ok(Reply::SettingsApplied { result, .. })) =
        scope.query(change(old_instance.clone(), snapshot.revision))
    else {
        panic!("settings could not be saved");
    };
    assert_eq!(result.status, settings::ApplyStatus::Applied);
    first.stop(&scope);

    let (second, instance) = Runtime::start(root.path(), &scope);
    assert_ne!(old_instance, instance);
    let Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })) = scope.query(Command::SettingsGet) else {
        panic!("settings snapshot unavailable after restart");
    };
    assert_eq!(snapshot.revision, result.snapshot.revision);
    assert_eq!(snapshot.current.appearance.theme, "runtime-process-test");
    assert!(matches!(
        scope.query(change(old_instance, snapshot.revision)),
        Ok(Err(Failure::Rejected(_)))
    ));
    second.stop(&scope);
}

fn assert_start_blocked_during_handoff(root: &Path, scope: &TestScope) {
    let name = scope.handoff_mutex_name();
    // SAFETY: 名称为当前登录会话的 NUL 结尾字符串，成功的句柄立即交给 RAII。
    let (mutex, existing) = unsafe {
        let raw = CreateMutexW(None, false, PCWSTR(name.as_ptr())).unwrap();
        let existing = GetLastError() == ERROR_ALREADY_EXISTS;
        (OwnedHandle::from_raw_handle(raw.0), existing)
    };
    assert!(!existing, "another installer handoff is already active");
    let mut blocked = Runtime(Runtime::command(root, scope).spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(status) = blocked.0.try_wait().unwrap() {
            let stderr = blocked.take_stderr();
            assert!(!status.success());
            assert!(
                stderr.contains("An update handoff is already active"),
                "expected update handoff block message, got: {stderr}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "runtime ignored the handoff");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(!root.join("settings.lock").exists());
    drop(mutex);
}

#[test]
#[ignore = "starts an isolated Windows runtime in the current logon session"]
fn runtime_timer_and_bus_broadcast_completion_and_theme_changes() {
    let scope = TestScope::new("timer");
    let root = tempfile::tempdir().unwrap();
    let (runtime, instance_id) = Runtime::start(root.path(), &scope);

    let Ok(Ok(Reply::Timer {
        instance_id: timer_instance,
        snapshot,
    })) = scope.query(Command::TimerStatus)
    else {
        panic!("timer status unavailable");
    };
    assert_eq!(timer_instance, instance_id);
    assert_eq!(snapshot.state, timer::State::Idle);

    let topics = BTreeSet::from([bus::Topic::Timer, bus::Topic::Settings]);
    let baseline = scope
        .watch_bus(topics.clone(), None, 2, Duration::from_secs(3))
        .unwrap()
        .unwrap();
    assert_eq!(baseline.len(), 2);
    assert!(baseline.iter().all(|event| event.reset));
    let cursor = baseline.last().unwrap().cursor.clone();

    let watcher_scope = scope.clone();
    let watcher = std::thread::spawn(move || {
        watcher_scope
            .watch_bus(topics, Some(cursor), 3, Duration::from_secs(6))
            .unwrap()
            .unwrap()
    });
    std::thread::sleep(Duration::from_millis(80));

    let Ok(Ok(Reply::Timer { snapshot, .. })) = scope.query(Command::TimerControl {
        instance_id: instance_id.clone(),
        expected_generation: Some(0),
        action: timer::Action::Start {
            mode: timer::Mode::Countdown {
                duration_ms: timer::MIN_DURATION_MS,
            },
        },
    }) else {
        panic!("timer start failed");
    };
    assert_eq!(snapshot.state, timer::State::Running);
    assert_eq!(snapshot.generation, 1);

    let Ok(Ok(Reply::SettingsSnapshot {
        snapshot: settings_snap,
        ..
    })) = scope.query(Command::SettingsGet)
    else {
        panic!("settings snapshot unavailable");
    };
    let Ok(Ok(Reply::SettingsApplied { result, .. })) = scope.query(Command::SettingsApply {
        instance_id: instance_id.clone(),
        revision: settings_snap.revision,
        mutation: settings::Mutation::SetPreferences {
            changes: Box::new(settings::PreferenceChanges {
                appearance: Some(settings::AppearanceSettings {
                    theme: settings::AppearanceSettings::DARK_THEME.into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        },
    }) else {
        panic!("settings apply failed");
    };
    assert_eq!(result.status, settings::ApplyStatus::Applied);

    let events = watcher.join().unwrap();
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|event| !event.reset));
    assert!(events.iter().any(|event| {
        matches!(
            &event.payload,
            bus::Payload::Timer {
                kind: timer::EventKind::Started,
                snapshot,
            } if snapshot.state == timer::State::Running
        )
    }));
    assert!(events.iter().any(|event| {
        matches!(
            &event.payload,
            bus::Payload::Timer {
                kind: timer::EventKind::Completed {
                    phase: None,
                    completed_focus_count: 0,
                },
                snapshot,
            } if snapshot.state == timer::State::Completed && snapshot.remaining_ms == Some(0)
        )
    }));
    assert!(events.iter().any(|event| {
        matches!(
            &event.payload,
            bus::Payload::Settings { theme, .. }
                if theme == settings::AppearanceSettings::DARK_THEME
        )
    }));

    let Ok(Ok(Reply::Timer { snapshot, .. })) = scope.query(Command::TimerStatus) else {
        panic!("timer status unavailable after completion");
    };
    assert_eq!(snapshot.state, timer::State::Completed);
    assert_eq!(snapshot.remaining_ms, Some(0));

    runtime.stop(&scope);
}

#[test]
#[ignore = "starts an isolated Windows runtime in the current logon session"]
fn runtime_rapid_clean_restarts_never_enter_safe_mode() {
    let scope = TestScope::new("rapid");
    let root = tempfile::tempdir().unwrap();
    for _ in 0..4 {
        let mut command = Runtime::command(root.path(), &scope);
        command.env(af_contract::identity::ENV_DISABLE_SAFE_MODE_UI, "1");
        let mut child = Runtime(command.spawn().unwrap());
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                let stderr = child.take_stderr();
                panic!(
                    "clean restart unexpectedly exited ({status}; possible false safe-mode trigger): {stderr}"
                );
            }
            if matches!(scope.query(Command::Status), Ok(Ok(Reply::Status { .. }))) {
                break;
            }
            assert!(Instant::now() < deadline, "isolated runtime did not start");
            std::thread::sleep(Duration::from_millis(25));
        }
        child.stop(&scope);
        let state = af_diagnostics::safe_mode::load(root.path());
        assert!(!state.starting);
        assert_eq!(state.consecutive_failures, 0);
    }
}

fn theme_mutation(theme: &str) -> settings::Mutation {
    settings::Mutation::SetPreferences {
        changes: Box::new(settings::PreferenceChanges {
            appearance: Some(settings::AppearanceSettings {
                theme: theme.into(),
                ..Default::default()
            }),
            ..Default::default()
        }),
    }
}

fn has_prefixed_json(dir: &Path, prefix: &str) -> bool {
    fs::read_dir(dir).unwrap().any(|entry| {
        let name = entry.unwrap().file_name();
        let name = name.to_string_lossy();
        name.starts_with(prefix) && name.ends_with(".json")
    })
}

#[test]
fn safe_mode_and_corrupt_json_self_heal_isolated_drill() {
    // 场景 A：损坏 JSON + 有效 .bak 自动回退备份并隔离坏文件。
    let dir_a = tempfile::tempdir().unwrap();
    let root_a = dir_a.path();
    let mut store = Store::open(root_a.to_path_buf()).unwrap();
    let v1 = store.apply(0, theme_mutation("drill-v1")).unwrap();
    assert_eq!(v1.status, settings::ApplyStatus::Applied);
    let v2 = store.apply(1, theme_mutation("drill-v2")).unwrap();
    assert_eq!(v2.status, settings::ApplyStatus::Applied);
    drop(store);

    let corrupt_a = br#"{ "schema": 1, "broken..."#;
    fs::write(root_a.join("settings.json"), corrupt_a).unwrap();
    let recovered_a = Store::open(root_a.to_path_buf()).unwrap();
    let snap_a = recovered_a.snapshot();
    assert_eq!(snap_a.origin, settings::Origin::Backup);
    assert!(!snap_a.read_only);
    assert_eq!(snap_a.revision, 1);
    assert_eq!(snap_a.current.appearance.theme, "drill-v1");
    assert!(has_prefixed_json(root_a, "settings.corrupt."));
    drop(recovered_a);

    // 场景 B：损坏 JSON + 无 .bak 回退内置默认并重建合法 schema1 文件。
    let dir_b = tempfile::tempdir().unwrap();
    let root_b = dir_b.path();
    fs::write(root_b.join("settings.json"), b"{ invalid json").unwrap();
    let recovered_b = Store::open(root_b.to_path_buf()).unwrap();
    let snap_b = recovered_b.snapshot();
    assert!(!snap_b.read_only);
    assert_eq!(snap_b.origin, settings::Origin::BuiltIn);
    assert!(has_prefixed_json(root_b, "settings.corrupt."));
    let rebuilt = fs::read(root_b.join("settings.json")).unwrap();
    let parsed: Value = serde_json::from_slice(&rebuilt).unwrap();
    assert_eq!(parsed["format"], "schema1");
    drop(recovered_b);

    // 场景 C：坏 JSON + 连续崩溃触发安全模式 -> 禁插件 -> 导诊断 -> 备份重置 -> 正常启动。
    let dir_c = tempfile::tempdir().unwrap();
    let root_c = dir_c.path();
    let corrupt_c = b"{ \"schema\": 1, \"broken_c\": ";
    let primary_c = root_c.join("settings.json");
    fs::write(&primary_c, corrupt_c).unwrap();
    let pre_crash = SafeModeState {
        schema: 1,
        starting: true,
        consecutive_failures: 1,
        plugins_disabled: false,
        last_failure_unix_ms: Some(1),
    };
    let state_bytes = serde_json::to_vec_pretty(&pre_crash).unwrap();
    fs::write(state_path(root_c), state_bytes).unwrap();

    let StartupDisposition::EnterSafeMode(state) =
        StartupGuard::begin(root_c, DEFAULT_FAILURE_THRESHOLD).unwrap()
    else {
        panic!("expected safe mode");
    };
    assert_eq!(state.consecutive_failures, 2);
    assert!(!state.starting);

    safe_mode::disable_plugins(root_c).unwrap();
    assert_eq!(fs::read(&primary_c).unwrap(), corrupt_c);
    assert!(load(root_c).plugins_disabled);

    let logs_dir = root_c.join("logs");
    fs::create_dir_all(&logs_dir).unwrap();
    let sample_log = "{\"log_schema\":1,\"process\":\"af-runtime\",\"event\":\"AF-CRASH-004\"}\n";
    fs::write(logs_dir.join("runtime.jsonl"), sample_log).unwrap();
    let exported = safe_mode::export_diagnostics(&logs_dir).unwrap();
    assert!(exported.exists());
    assert!(exported.join("manifest.json").is_file());
    assert!(exported.join("runtime.jsonl").is_file());

    let backup_opt = safe_mode::reset_defaults_with_backup(root_c).unwrap();
    let backup_path = backup_opt.expect("corrupt settings.json must be backed up");
    let backup_name = backup_path.file_name().unwrap().to_string_lossy();
    assert!(backup_name.starts_with("settings.safe-backup."));
    assert_eq!(fs::read(&backup_path).unwrap(), corrupt_c);
    let after_reset = load(root_c);
    assert_eq!(after_reset.consecutive_failures, 0);
    assert!(!after_reset.plugins_disabled);

    let StartupDisposition::Normal(guard) =
        StartupGuard::begin(root_c, DEFAULT_FAILURE_THRESHOLD).unwrap()
    else {
        panic!("expected normal startup");
    };
    let reopened_c = Store::open(root_c.to_path_buf()).unwrap();
    let snap_c = reopened_c.snapshot();
    assert!(!snap_c.read_only);
    assert_eq!(snap_c.revision, 0);
    guard.mark_clean_shutdown().unwrap();
    drop(reopened_c);
}

#[test]
#[ignore = "starts an isolated Windows runtime in the current logon session"]
fn runtime_corrupt_json_auto_recovers_backup_in_isolated_root() {
    let scope = TestScope::new("backup");
    let root = tempfile::tempdir().unwrap();
    let (first, instance_id) = Runtime::start(root.path(), &scope);
    let Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })) = scope.query(Command::SettingsGet) else {
        panic!("settings snapshot unavailable");
    };

    let apply_v1 = Command::SettingsApply {
        instance_id: instance_id.clone(),
        revision: snapshot.revision,
        mutation: theme_mutation("v1-backup-theme"),
    };
    let Ok(Ok(Reply::SettingsApplied { result, .. })) = scope.query(apply_v1) else {
        panic!("first settings apply failed");
    };
    assert_eq!(result.status, settings::ApplyStatus::Applied);

    let apply_v2 = Command::SettingsApply {
        instance_id,
        revision: result.snapshot.revision,
        mutation: theme_mutation("v2-primary-theme"),
    };
    let Ok(Ok(Reply::SettingsApplied { result, .. })) = scope.query(apply_v2) else {
        panic!("second settings apply failed");
    };
    assert_eq!(result.status, settings::ApplyStatus::Applied);
    first.stop(&scope);

    let truncated = br#"{"schema":1,"format":"schema1","broken"#;
    fs::write(root.path().join("settings.json"), truncated).unwrap();

    let (second, _) = Runtime::start(root.path(), &scope);
    let Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })) = scope.query(Command::SettingsGet) else {
        panic!("settings snapshot unavailable after backup recovery");
    };
    assert_eq!(snapshot.origin, settings::Origin::Backup);
    assert!(!snapshot.read_only);
    assert_eq!(snapshot.current.appearance.theme, "v1-backup-theme");
    assert!(has_prefixed_json(root.path(), "settings.corrupt."));
    second.stop(&scope);
}

#[test]
#[ignore = "starts an isolated Windows runtime in the current logon session"]
fn runtime_crash_loop_and_corrupt_json_enters_safe_mode_and_heals_without_secondary_crash() {
    const CORRUPT: &[u8] = b"{corrupt-safe-mode-drill";

    let scope = TestScope::new("safemode");
    assert!(
        !matches!(scope.query(Command::Status), Ok(Ok(_))),
        "runtime already active in namespace {}",
        scope.namespace
    );

    let root = tempfile::tempdir().unwrap();
    let logs_dir = root.path().join("logs");
    let primary = root.path().join("settings.json");
    fs::write(&primary, CORRUPT).unwrap();
    let pre_crash = SafeModeState {
        schema: 1,
        starting: true,
        consecutive_failures: 1,
        plugins_disabled: false,
        last_failure_unix_ms: Some(12345),
    };
    let state_bytes = serde_json::to_vec_pretty(&pre_crash).unwrap();
    fs::write(state_path(root.path()), state_bytes).unwrap();

    let mut command = Runtime::command(root.path(), &scope);
    command
        .env(identity::ENV_DISABLE_SAFE_MODE_UI, "1")
        .env(identity::ENV_LOG_DIR, &logs_dir)
        .stderr(Stdio::piped());
    let mut child = Runtime(command.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(6);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "safe-mode runtime did not exit within timeout"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    let stderr = child.take_stderr();

    assert!(!status.success());
    let exit_code = status.code().expect("process must report an exit code");
    assert_eq!(exit_code, 3, "unexpected exit: {stderr}");
    assert!(
        stderr.contains("Safe mode triggered"),
        "expected Safe mode triggered message, got: {stderr}"
    );

    let triggered = load(root.path());
    assert_eq!(triggered.consecutive_failures, 2);
    assert!(!triggered.starting);
    assert_eq!(fs::read(&primary).unwrap(), CORRUPT);

    let has_safe_mode_log = fs::read_dir(&logs_dir).unwrap().any(|entry| {
        let Ok(text) = fs::read_to_string(entry.unwrap().path()) else {
            return false;
        };
        text.contains("AF-CRASH-004")
    });
    assert!(has_safe_mode_log, "missing AF-CRASH-004 log");

    let backup_opt = safe_mode::reset_defaults_with_backup(root.path()).unwrap();
    let backup_path = backup_opt.expect("corrupt primary settings must be backed up");
    let backup_name = backup_path.file_name().unwrap().to_string_lossy();
    assert!(backup_name.starts_with("settings.safe-backup."));
    assert!(backup_name.ends_with(".json"));
    assert_eq!(fs::read(&backup_path).unwrap(), CORRUPT);
    assert_eq!(load(root.path()).consecutive_failures, 0);

    let (recovered, _) = Runtime::start(root.path(), &scope);
    let Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })) = scope.query(Command::SettingsGet) else {
        panic!("settings snapshot unavailable after safe-mode healing");
    };
    assert!(!snapshot.read_only);
    assert_eq!(snapshot.revision, 0);
    recovered.stop(&scope);

    let final_state = load(root.path());
    assert!(!final_state.starting);
    assert_eq!(final_state.consecutive_failures, 0);
}
