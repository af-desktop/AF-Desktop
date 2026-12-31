//! 统一单可执行文件 `AF-Desktop.exe` 黑盒集成测试。

use std::process::Command;

#[test]
fn help_version_and_licenses_work_on_unified_binary() {
    let exe = env!("CARGO_BIN_EXE_AF-Desktop");

    let help = Command::new(exe)
        .arg("--help")
        .output()
        .expect("run --help");
    assert!(help.status.success(), "--help failed: {:?}", help.status);
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("--settings"));
    assert!(help_text.contains("--runtime"));
    assert!(help_text.contains("--cli"));
    assert!(help_text.contains("--licenses"));

    let version = Command::new(exe)
        .arg("--version")
        .output()
        .expect("run --version");
    assert!(
        version.status.success(),
        "--version failed: {:?}",
        version.status
    );
    let version_text = String::from_utf8_lossy(&version.stdout);
    assert!(version_text.contains("AF-Desktop"));

    let licenses = Command::new(exe)
        .arg("--licenses")
        .output()
        .expect("run --licenses");
    assert!(
        licenses.status.success(),
        "--licenses failed: {:?}",
        licenses.status
    );
    let licenses_text = String::from_utf8_lossy(&licenses.stdout);
    assert!(licenses_text.contains("GNU GENERAL PUBLIC LICENSE"));
    assert!(licenses_text.contains("Third-Party Notices"));
    assert!(licenses_text.contains("GPL-3.0-only"));
}

#[test]
fn cli_and_runtime_help_roles_work_on_unified_binary() {
    let exe = env!("CARGO_BIN_EXE_AF-Desktop");

    let smoke = Command::new(exe)
        .args(["--cli", "verify", "--suite", "smoke", "--json"])
        .output()
        .expect("run --cli verify smoke");
    assert!(
        smoke.status.success(),
        "--cli verify smoke failed: status={:?} stderr={}",
        smoke.status,
        String::from_utf8_lossy(&smoke.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&smoke.stdout).expect("smoke stdout must be valid JSON");
    assert_eq!(report["ok"].as_bool(), Some(true));

    let runtime_help = Command::new(exe)
        .args(["--runtime", "--help"])
        .output()
        .expect("run --runtime --help");
    assert!(
        runtime_help.status.success(),
        "--runtime --help failed: {:?}",
        runtime_help.status
    );
    let runtime_help_text = String::from_utf8_lossy(&runtime_help.stdout);
    assert!(runtime_help_text.contains("serve"));
}

#[cfg(windows)]
#[test]
#[ignore = "starts an isolated AF-Desktop --runtime process in the current logon session"]
fn unified_runtime_role_serves_status_and_stops_cleanly() {
    use std::fs::OpenOptions;
    use std::os::windows::{fs::OpenOptionsExt, process::CommandExt};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe = env!("CARGO_BIN_EXE_AF-Desktop");
    let root = tempfile::tempdir().expect("tempdir");
    let namespace = format!("unified-cli-{}", std::process::id());

    let mut child = Command::new(exe)
        .args(["--runtime", "serve", "--settings-root"])
        .arg(root.path())
        .env(af_contract::identity::ENV_DISABLE_SAFE_MODE_UI, "1")
        .env(af_contract::identity::ENV_TEST_NAMESPACE, &namespace)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn AF-Desktop --runtime serve");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = false;
    while Instant::now() < deadline {
        let status = Command::new(exe)
            .args(["--cli", "app", "status", "--live", "--json"])
            .env(af_contract::identity::ENV_TEST_NAMESPACE, &namespace)
            .output()
            .expect("query status via --cli");
        if status.status.success() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(ready, "AF-Desktop --runtime serve did not become ready");

    let stop = Command::new(exe)
        .args(["--cli", "app", "stop", "--live", "--json"])
        .env(af_contract::identity::ENV_TEST_NAMESPACE, &namespace)
        .output()
        .expect("stop runtime via --cli");
    assert!(
        stop.status.success(),
        "--cli app stop failed: {}",
        String::from_utf8_lossy(&stop.stderr)
    );

    let exit_deadline = Instant::now() + Duration::from_secs(5);
    let exited = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break Some(status);
        }
        if Instant::now() >= exit_deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let status = exited.expect("AF-Desktop --runtime did not exit after stop");
    assert!(status.success(), "unexpected exit status: {status:?}");

    let lock_path = root.path().join("settings.lock");
    if lock_path.exists() {
        OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&lock_path)
            .expect("settings.lock must be released after clean stop");
    }
}
