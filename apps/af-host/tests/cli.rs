#![cfg(windows)]

#[test]
fn help_and_bad_arguments_do_not_start_a_desktop_host() {
    for (args, expected) in [
        (vec!["--help"], 0),
        (vec!["--seconds", "0"], 2),
        (vec!["--seconds", "abc"], 2),
        (vec!["--live-media", "--live-input"], 2),
        (vec!["--visual-demo", "--live-media"], 2),
        (vec!["--visual-demo", "--visual-taskbar"], 2),
        (vec!["--visual-game", "--live-input"], 2),
        (vec!["--visual-export"], 2),
        (vec!["unknown"], 2),
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_af-host"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
