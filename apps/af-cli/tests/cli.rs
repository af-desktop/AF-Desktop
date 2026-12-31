//! 验证自动化读取的 stdout、stderr 和退出码契约。

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_af-cli"))
        .args(args)
        .output()
        .expect("launch af-cli")
}

#[test]
fn smoke_writes_one_machine_readable_report() {
    let output = run(&["verify", "--suite", "smoke", "--json"]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let report = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    assert_eq!(
        report.trim_end(),
        concat!(
            r#"{"protocol_version":1,"suite":"smoke","ok":true,"cases":[{"id":"cli-launch","status":"passed"}],"cli_version":""#,
            env!("CARGO_PKG_VERSION"),
            r#""}"#
        )
    );
    assert_eq!(report.lines().count(), 1);
}

#[test]
fn unknown_suite_returns_usage_error_without_stdout() {
    let output = run(&["verify", "--suite", "unregistered-suite", "--json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .expect("UTF-8 stderr")
            .contains("Unsupported arguments")
    );
}

#[test]
fn taskbar_replay_checks_expected_output_and_contract_errors() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/af-taskbar/fixtures/fragmented.json");
    let path = fixture.to_str().unwrap();
    let output = run(&["taskbar", "replay", "--fixture", path, "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["protocol_version"], 1);
    assert_eq!(report["status"], "passed");
    let temporary =
        std::env::temp_dir().join(format!("af-taskbar-fixture-{}.json", std::process::id()));
    let mut data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    data["expected"] = serde_json::json!([]);
    std::fs::write(&temporary, data.to_string()).unwrap();
    let output = run(&[
        "taskbar",
        "replay",
        "--fixture",
        temporary.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["status"],
        "failed"
    );
    std::fs::write(&temporary, "{").unwrap();
    assert_eq!(
        run(&[
            "taskbar",
            "replay",
            "--fixture",
            temporary.to_str().unwrap(),
            "--json"
        ])
        .status
        .code(),
        Some(2)
    );
    std::fs::remove_file(&temporary).unwrap();
    assert_eq!(
        run(&[
            "taskbar",
            "replay",
            "--fixture",
            temporary.to_str().unwrap(),
            "--json"
        ])
        .status
        .code(),
        Some(3)
    );
}

#[test]
fn media_replay_reports_policy_mismatches_and_invalid_fixtures() {
    let fixture_root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/af-media/fixtures");
    let replay = |path: &std::path::Path| {
        run(&[
            "media",
            "replay",
            "--fixture",
            path.to_str().unwrap(),
            "--json",
        ])
    };
    for name in ["selection", "modes", "browser-recovery"] {
        let output = replay(&fixture_root.join(format!("{name}.json")));
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty());
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["protocol_version"], 1);
        assert_eq!(report["case_id"], format!("media-{name}"));
        assert_eq!(report["status"], "passed");
    }

    let temporary =
        std::env::temp_dir().join(format!("af-media-fixture-{}.json", std::process::id()));
    let mut data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture_root.join("selection.json")).unwrap())
            .unwrap();
    data["steps"][0]["expected"]["selection"]["key"] = serde_json::json!("wrong-session");
    std::fs::write(&temporary, data.to_string()).unwrap();
    let output = replay(&temporary);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["mismatches"][0]["step"], 1);

    data["steps"][0]["input"]["observation"]["candidates"][1]["key"] = serde_json::json!("b");
    std::fs::write(&temporary, data.to_string()).unwrap();
    let output = replay(&temporary);
    std::fs::remove_file(&temporary).unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(replay(&temporary).status.code(), Some(3));
}

#[test]
fn media_writes_require_explicit_target_and_seek_position() {
    let missing_target = run(&["media", "control", "play", "--live", "--json"]);
    assert_eq!(missing_target.status.code(), Some(2));
    assert!(missing_target.stdout.is_empty());

    let missing_position = run(&[
        "media",
        "control",
        "seek",
        "--target",
        "smtc-1",
        "--instance",
        "previous-instance",
        "--generation",
        "1",
        "--live",
        "--json",
    ]);
    assert_eq!(missing_position.status.code(), Some(2));
    assert!(missing_position.stdout.is_empty());
}

#[test]
fn lyrics_cli_decodes_files_and_checks_fixture_expectations() {
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/af-lyrics/fixtures");
    let fixture = fixtures.join("lrc-companions.json");
    let replay = |path: &std::path::Path| {
        run(&[
            "lyrics",
            "replay",
            "--fixture",
            path.to_str().unwrap(),
            "--json",
        ])
    };
    let output = replay(&fixture);
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["document"]["lines"][0]["translation"], "Later");

    let file = std::env::temp_dir().join(format!("af-lyrics-cli-{}.lrc", std::process::id()));
    let parse = || {
        run(&[
            "lyrics",
            "parse",
            "--file",
            file.to_str().unwrap(),
            "--json",
        ])
    };
    std::fs::write(&file, b"[00:01]\xc4\xe3\xba\xc3").unwrap();
    let output = parse();
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["document"]["lines"][0]["text"], "你好");

    for little_endian in [true, false] {
        let mut encoded = if little_endian {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        encoded.extend("[00:02]字😀".encode_utf16().flat_map(|unit| {
            if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            }
        }));
        std::fs::write(&file, encoded).unwrap();
        let output = parse();
        assert!(output.status.success(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["document"]["lines"][0]["text"], "字😀");
    }

    std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
    let output = parse();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());

    // 用独立的 zlib 实现生成的 krc1 样本，正文带 UTF-8 BOM。
    let encrypted = [
        0x6b, 0x72, 0x63, 0x31, 0x38, 0x46, 0x1a, 0xc8, 0x25, 0x4d, 0xc0, 0xe6, 0xd0, 0xb7, 0xb0,
        0xa3, 0x67, 0x53, 0x2f, 0xc5, 0x4d, 0xdf, 0xb3, 0x46, 0xee, 0x39, 0x5c, 0x8d, 0x1e, 0x7c,
        0x34, 0x2d, 0x4f, 0x34, 0x66, 0x0a,
    ];
    std::fs::write(&file, encrypted).unwrap();
    let output = parse();
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["document"]["format"], "krc");
    assert_eq!(report["document"]["lines"][0]["words"][0]["text"], "Probe");
    assert_eq!(report["document"]["lines"][0]["words"][0]["end_ms"], 1500);

    // WPF 样本的客户端缓存封装，前 11 字节也参与 QMC1 掩码。
    let qrc_cache = [
        0x98, 0x25, 0xb0, 0xac, 0xe3, 0x02, 0x83, 0x68, 0xe8, 0xfc, 0x6c, 0xa7, 0x58, 0xd6, 0x74,
        0x1c, 0x02, 0xb4, 0x1c, 0xf1, 0x64, 0x2a, 0x65, 0xd2, 0xfa, 0xac, 0xa3, 0xcc, 0xca, 0x8c,
        0x58, 0x0d, 0x0c, 0x29, 0xf7, 0x6e, 0xb0, 0xf5, 0xa4, 0x6b, 0x1a, 0x02, 0x8c, 0xf8, 0xeb,
        0x07, 0x00, 0xb4, 0xa7, 0x08, 0x7e, 0xa8, 0xf8, 0x88, 0x27, 0xf5, 0xb9, 0x5e, 0x5c, 0x06,
        0x44, 0x6f, 0xbf, 0xb6, 0x8f, 0x81, 0xa6, 0xf6, 0x6c, 0xd6, 0x8d, 0x38, 0xdc, 0x11, 0x2d,
    ];
    std::fs::write(&file, qrc_cache).unwrap();
    let output = parse();
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["document"]["format"], "qrc");
    assert_eq!(report["document"]["lines"][0]["words"][0]["text"], "Probe");

    let mut fixture: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    fixture["expected"]["lines"][0]["end_ms"] = serde_json::json!(7001);
    std::fs::write(&file, fixture.to_string()).unwrap();
    let output = replay(&file);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["status"],
        "failed"
    );

    std::fs::remove_file(&file).unwrap();
    assert_eq!(parse().status.code(), Some(3));
}

#[test]
fn lyrics_search_reports_match_and_missing_as_distinct_results() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("歌手 - 晴天.lrc");
    std::fs::write(&file, "[00:01]原文").unwrap();
    std::fs::write(folder.path().join("歌手 - 晴天.tlyric"), "[00:01]译文").unwrap();
    let search = |title| {
        run(&[
            "lyrics",
            "search",
            "--folder",
            folder.path().join("missing").to_str().unwrap(),
            "--folder",
            folder.path().to_str().unwrap(),
            "--title",
            title,
            "--artist",
            "歌手",
            "--json",
        ])
    };
    let output = search("晴天");
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["protocol_version"], 1);
    assert_eq!(report["case_id"], "lyrics-search");
    assert_eq!(report["match"]["path"], file.to_str().unwrap());
    assert_eq!(report["match"]["confidence"], "corroborated");
    assert_eq!(
        report["match"]["document"]["lines"][0]["translation"],
        "译文"
    );

    let output = search("未找到的歌");
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(report.get("match").unwrap().is_null());

    let output = search(" ");
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[test]
fn shell_propagates_last_command_exit_code() {
    use std::io::Write;
    use std::process::Stdio;

    let run_shell = |input: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_af-cli"))
            .arg("shell")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("launch af-cli shell");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    let failed = run_shell("verify --suite unregistered-suite --json\n");
    assert_eq!(failed.status.code(), Some(2));

    let unclosed = run_shell("lyrics search --title \"unclosed\n");
    assert_eq!(unclosed.status.code(), Some(2));

    let passed = run_shell("verify --suite smoke --json\nexit\n");
    assert!(passed.status.success());
}

#[test]
fn timer_replay_verifies_lifecycle_fixture_and_contract_errors() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/af-runtime/fixtures/timer/lifecycle.json");
    let replay = |path: &std::path::Path| {
        run(&[
            "timer",
            "replay",
            "--fixture",
            path.to_str().unwrap(),
            "--json",
        ])
    };

    let output = replay(&fixture);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    assert_eq!(stdout.lines().count(), 1);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["protocol_version"], 1);
    assert_eq!(report["case_id"], "timer-lifecycle");
    assert_eq!(report["status"], "passed");
    assert_eq!(report["ok"], true);
    assert_eq!(report["observations"].as_array().unwrap().len(), 16);

    let dir = tempfile::tempdir().unwrap();
    let temporary = dir.path().join("timer-fixture.json");
    let mut data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&fixture).unwrap()).unwrap();
    data["expected"][0]["remaining_ms"] = serde_json::json!(9999);
    std::fs::write(&temporary, data.to_string()).unwrap();
    let failed = replay(&temporary);
    assert_eq!(failed.status.code(), Some(1));
    let failed_report: serde_json::Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(failed_report["status"], "failed");
    assert_eq!(failed_report["ok"], false);

    std::fs::write(&temporary, "{").unwrap();
    let invalid = replay(&temporary);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());

    let missing = dir.path().join("missing.json");
    assert_eq!(replay(&missing).status.code(), Some(3));
}

#[test]
fn timer_rejects_invalid_arguments_without_stdout() {
    let invalid_cases: [&[&str]; 6] = [
        &["timer", "unknown"],
        &[
            "timer",
            "start",
            "--instance",
            "inst-1",
            "--mode",
            "countdown",
            "--focus-ms",
            "1000",
            "--live",
            "--json",
        ],
        &[
            "timer",
            "adjust",
            "--instance",
            "inst-1",
            "--live",
            "--json",
        ],
        &["timer", "watch", "--count", "9", "--live", "--json"],
        &["timer", "watch", "--timeout-ms", "0", "--live", "--json"],
        &["timer", "watch", "--after", ":1", "--live", "--json"],
    ];
    for args in invalid_cases {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn skin_list_and_validate_enforce_builtin_summary_and_schema() {
    let output = run(&["skin", "list", "--json"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    assert_eq!(stdout.lines().count(), 1);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["protocol_version"], 1);
    assert_eq!(report["case_id"], "skin-list");
    assert_eq!(report["status"], "passed");
    assert_eq!(report["ok"], true);
    assert_eq!(report["default_id"], af_skin::FOLLOW_SYSTEM_ID);
    let skins = report["skins"].as_array().unwrap();
    assert_eq!(skins.len(), 3);
    assert_eq!(skins[0]["id"], "dark_frosted");
    assert_eq!(skins[1]["id"], "light_minimal");
    assert_eq!(skins[2]["id"], "high_contrast");
    assert_eq!(skins[0]["step_dip"], af_skin::STEP_DIP);

    let dir = tempfile::tempdir().unwrap();
    let glass_path = dir.path().join("glass-skin.json");
    let frosted = af_skin::Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    std::fs::write(&glass_path, serde_json::to_string(&frosted).unwrap()).unwrap();
    let frosted_out = run(&[
        "skin",
        "validate",
        "--file",
        glass_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(frosted_out.status.success(), "{frosted_out:?}");
    let frosted_report: serde_json::Value = serde_json::from_slice(&frosted_out.stdout).unwrap();
    assert_eq!(frosted_report["skin"]["glass_enabled"], true);

    let valid_path = dir.path().join("valid-skin.json");
    let mut custom = af_skin::Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    custom.id = "  custom_hc  ".into();
    custom.high_contrast = true;
    custom.bloom.enabled = true;
    assert!(custom.surface_card.is_glass());
    std::fs::write(&valid_path, serde_json::to_string(&custom).unwrap()).unwrap();

    let validated = run(&[
        "skin",
        "validate",
        "--file",
        valid_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(validated.status.success(), "{validated:?}");
    let validated_report: serde_json::Value = serde_json::from_slice(&validated.stdout).unwrap();
    assert_eq!(validated_report["case_id"], "skin-validate");
    assert_eq!(validated_report["status"], "passed");
    assert_eq!(validated_report["ok"], true);
    assert_eq!(validated_report["skin"]["id"], "custom_hc");
    assert_eq!(validated_report["skin"]["glass_enabled"], false);
    assert_eq!(validated_report["skin"]["bloom_enabled"], false);

    let invalid_path = dir.path().join("invalid-skin.json");
    let mut bad = af_skin::Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    bad.schema = 99;
    std::fs::write(&invalid_path, serde_json::to_string(&bad).unwrap()).unwrap();
    let rejected = run(&[
        "skin",
        "validate",
        "--file",
        invalid_path.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(rejected.status.code(), Some(1));
    let rejected_report: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert_eq!(rejected_report["status"], "failed");
    assert_eq!(rejected_report["ok"], false);
    assert!(!rejected_report["error"].as_str().unwrap().is_empty());

    let missing_path = dir.path().join("missing-skin.json");
    let missing = run(&[
        "skin",
        "validate",
        "--file",
        missing_path.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(missing.status.code(), Some(3));

    let bad_args = run(&["skin", "unknown"]);
    assert_eq!(bad_args.status.code(), Some(2));
    assert!(bad_args.stdout.is_empty());
}
