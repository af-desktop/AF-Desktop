use super::*;
use crate::media::independent::ProcessIdentity;

#[test]
fn distinguishes_known_module_pairs_and_duration_units() {
    let legacy = match_layout(None, None, Some((1, 2, 0, 519)), Some((20, 1, 51, 27972))).unwrap();
    let updated = match_layout(None, None, Some((1, 2, 0, 519)), Some((20, 1, 51, 27974))).unwrap();
    let latest_player_fp = Some(PeBuildFingerprint {
        time_date_stamp: 0x6AC9_EC86,
        size_of_image: 4_587_520,
    });
    let latest_duration_fp = Some(PeBuildFingerprint {
        time_date_stamp: 0x6AE2_B74C,
        size_of_image: 39_858_176,
    });
    let millis = match_layout(
        latest_player_fp,
        latest_duration_fp,
        Some((1, 2, 0, 523)),
        Some((20, 1, 61, 28014)),
    )
    .unwrap();

    assert_ne!(legacy.duration, updated.duration);
    assert_eq!(legacy.duration_ms_per_unit, 1000);
    assert_eq!(millis.duration_ms_per_unit, 1);
    assert_eq!(millis.duration, 0x0243_63d8);
    assert_eq!(millis.duration_chain, &[0x30, 0x118]);

    // 同文件版本但 PE 指纹不同时必须拒绝，不能回退到旧偏移。
    assert!(
        match_layout(
            Some(PeBuildFingerprint {
                time_date_stamp: 0x1111_1111,
                size_of_image: 1,
            }),
            Some(PeBuildFingerprint {
                time_date_stamp: 0x2222_2222,
                size_of_image: 2,
            }),
            Some((1, 2, 0, 523)),
            Some((20, 1, 61, 28014)),
        )
        .is_none()
    );
    assert!(match_layout(None, None, Some((1, 2, 0, 523)), Some((20, 1, 61, 28014))).is_none());
    assert!(match_layout(None, None, Some((1, 2, 0, 519)), Some((20, 1, 61, 28014))).is_none());
}

#[test]
fn reads_controlled_timeline_and_rejects_foreign_playback_graph() {
    let mut data = Box::new([0_u8; 0x600]);
    let base = data.as_ptr() as usize;
    let ptr = |rva| ((base + rva) as u64).to_le_bytes();
    data[0x10..0x18].copy_from_slice(&17.531_f64.to_le_bytes());
    data[0x18..0x20].copy_from_slice(&ptr(0x180));
    data[0x50..0x58].copy_from_slice(&ptr(0x100));
    data[0x108..0x10c].copy_from_slice(&200_000_i32.to_le_bytes());
    data[0x240..0x248].copy_from_slice(&ptr(0x280));
    data[0x338..0x340].copy_from_slice(&ptr(0x400));
    data[0x400..0x408].copy_from_slice(&ptr(0x500));
    data[0x428..0x42c].copy_from_slice(&2_i32.to_le_bytes());
    let module = |base, len| Module {
        name: String::new(),
        path: Default::default(),
        base,
        len,
    };
    let executable = std::env::current_exe().unwrap();
    let name = executable.file_name().unwrap().to_str().unwrap();
    let mut player = Attached {
        reader: ProcessReader::open(std::process::id(), &[name]).unwrap(),
        layout: Layout {
            position: 0x10,
            duration: 0x10,
            duration_chain: &[8],
            graph: 0x18,
            duration_ms_per_unit: 1,
        },
        player: module(base, 0x40),
        duration: module(base + 0x40, 0x40),
        quartz: Some(module(base + 0x500, 0x40)),
        next_quartz: Instant::now(),
        quartz_failures: 0,
        window: 0,
    };
    assert_eq!(player.timeline(), Some((17_531, 200_000)));
    assert_eq!(player.playing(), Some(true));
    player.quartz = Some(module(base + 0x520, 0x40));
    assert_eq!(player.playing(), None);
    drop(data);
}

#[test]
fn metadata_probe_parses_valid_song_json_and_rejects_mismatches() {
    let valid_hash = "0123456789abcdef0123456789ABCDEF";
    let payload = format!(
        r#"noise {{"type":"other","filename":"Artist - Song","hash":"{valid_hash}","duration":180}} \
        {{"type":"song","filename":"Artist - Song","hash":"short","duration":180}} \
        {{"type":"song","filename":"artist - song","extra":"brace {{}} inside \"str\"","hash":"{valid_hash}","duration":"215.5"}}"#
    );
    assert_eq!(
        parse_song_chunk(payload.as_bytes(), "Artist - Song"),
        Some(215_500)
    );
    assert!(parse_song_chunk(payload.as_bytes(), "Other - Song").is_none());

    let out_of_range = format!(
        r#"{{"type":"song","filename":"Artist - Song","hash":"{valid_hash}","duration":90000}}"#
    );
    assert!(parse_song_chunk(out_of_range.as_bytes(), "Artist - Song").is_none());
}

#[test]
fn double_read_consistent_checks_identity_duration_and_position_delta() {
    let sample = |title: &str, pos: i64, dur: i64, playing: bool| Sample {
        process: ProcessIdentity {
            pid: 1,
            created_at_100ns: 1,
        },
        metadata: Metadata::Caption {
            title: title.into(),
            artist: "Artist".into(),
            playing,
        },
        timeline: Timeline {
            start_ms: 0,
            end_ms: dur,
            position_ms: pos,
            updated_at_unix_ms: Some(100),
        },
    };
    let a = sample("Track", 10_000, 200_000, true);
    let b = sample("Track", 10_050, 200_000, true);
    assert!(double_read_consistent(&a, &b));
    assert!(!double_read_consistent(
        &a,
        &sample("Other", 10_050, 200_000, true)
    ));
    assert!(!double_read_consistent(
        &a,
        &sample("Track", 10_050, 200_000, false)
    ));
    assert!(!double_read_consistent(
        &a,
        &sample("Track", 10_050, 202_000, true)
    ));
    assert!(!double_read_consistent(
        &a,
        &sample("Track", 15_000, 200_000, true)
    ));
}

#[test]
fn reads_fixed_version_resource_from_windows_module() {
    let path = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("kernel32.dll");
    assert!(file_version(&path).is_some_and(|version| version.0 > 0));
}

#[test]
fn signature_timeline_rejects_zero_duration_with_positive_position() {
    assert!(!is_valid_signature_timeline(0, 1_000));
    assert!(is_valid_signature_timeline(0, 0));
    assert!(is_valid_signature_timeline(200_000, 10_000));
    assert!(is_valid_signature_timeline(200_000, 200_000));
    assert!(!is_valid_signature_timeline(200_000, 200_001));
    assert!(!is_valid_signature_timeline(-1, 0));
    assert!(!is_valid_signature_timeline(0, -1));
    assert!(!is_valid_signature_timeline(MAX_TIMELINE_MS + 1, 0));
}

#[test]
fn metadata_probe_resets_backoff_and_failures_on_track_change() {
    let start = Instant::now();
    let mut probe = MetadataProbe::new();
    let mut scans = 0usize;

    // 曲目 A 连续两次探测失败，进入 30s 二级退避且 failures == 2。
    assert_eq!(
        probe.duration_ms_with("Singer - Song A - 酷狗音乐", start, |_| {
            scans += 1;
            None
        }),
        None
    );
    assert_eq!((scans, probe.failures), (1, 1));
    assert_eq!(probe.next_attempt, start + PROBE_FIRST_RETRY);

    assert_eq!(
        probe.duration_ms_with(
            "Singer - Song A - 酷狗音乐",
            start + Duration::from_secs(1),
            |_| {
                scans += 1;
                Some(180_000)
            }
        ),
        None
    );
    assert_eq!(scans, 1);

    let second_try = start + PROBE_FIRST_RETRY;
    assert_eq!(
        probe.duration_ms_with("Singer - Song A - 酷狗音乐", second_try, |_| {
            scans += 1;
            None
        }),
        None
    );
    assert_eq!((scans, probe.failures), (2, 2));
    assert_eq!(probe.next_attempt, second_try + PROBE_LATER_RETRY);

    // 切到曲目 B 时立即重置 failures 与退避并执行探测；若首次仍未命中，仅按首轮 5s 退避。
    let switched = second_try + Duration::from_secs(1);
    assert_eq!(
        probe.duration_ms_with("Singer - Song B - 酷狗音乐", switched, |name| {
            scans += 1;
            assert_eq!(name, "Singer - Song B");
            None
        }),
        None
    );
    assert_eq!((scans, probe.failures), (3, 1));
    assert_eq!(probe.next_attempt, switched + PROBE_FIRST_RETRY);

    // 再切到曲目 C 时同样立即探测并成功缓存时长。
    let switched_again = switched + Duration::from_secs(1);
    assert_eq!(
        probe.duration_ms_with("Singer - Song C - 酷狗音乐", switched_again, |name| {
            scans += 1;
            assert_eq!(name, "Singer - Song C");
            Some(210_000)
        }),
        Some(210_000)
    );
    assert_eq!((scans, probe.failures), (4, 0));
}

#[test]
fn scan_region_chunks_parses_cross_chunk_json_and_clears_carry_on_gap() {
    let valid_hash = "0123456789abcdef0123456789ABCDEF";
    let prefix = "x".repeat(40);
    let json = format!(
        r#"{{"type":"song","filename":"Artist - Song","hash":"{valid_hash}","duration":198.5}}"#
    );
    let mem = format!("{prefix}{json}{}", "y".repeat(40)).into_bytes();
    let chunk_cap = 80usize;
    let overlap = 64usize;
    let mut buf = vec![0u8; chunk_cap + overlap];
    let buf_ptr = buf.as_ptr();
    let mut cursor = ScanCursor {
        expected_filename: "Artist - Song",
        chunk_cap,
        overlap,
        remaining_scan: mem.len(),
        deadline: Instant::now() + Duration::from_secs(5),
    };
    let result = scan_region_chunks(&mut buf, 0..mem.len(), &mut cursor, |pos, dst| {
        dst.copy_from_slice(&mem[pos..pos + dst.len()]);
        Some(())
    });
    assert_eq!(result, Some(198_500));
    assert_eq!(buf.as_ptr(), buf_ptr);

    // 不可读块必须清空 carry，防止将跨空洞的非连续片段误拼为同一 JSON。
    let mut cursor_gap = ScanCursor {
        expected_filename: "Artist - Song",
        chunk_cap,
        overlap,
        remaining_scan: mem.len() + chunk_cap,
        deadline: Instant::now() + Duration::from_secs(5),
    };
    let split = 80usize;
    let mut gapped = vec![0u8; mem.len() + chunk_cap];
    gapped[..split].copy_from_slice(&mem[..split]);
    gapped[split + chunk_cap..].copy_from_slice(&mem[split..]);
    let gap_result = scan_region_chunks(&mut buf, 0..gapped.len(), &mut cursor_gap, |pos, dst| {
        if pos == split {
            return None;
        }
        dst.copy_from_slice(&gapped[pos..pos + dst.len()]);
        Some(())
    });
    assert_eq!(gap_result, None);
}

#[test]
fn read_exact_bounded_allocates_exact_capacity_and_rejects_mismatches() {
    let payload = vec![0x5a_u8; 4096];
    let mut cursor = std::io::Cursor::new(payload.as_slice());
    let read = read_exact_bounded(&mut cursor, payload.len() as u64, 8192).unwrap();
    assert_eq!(read.len(), payload.len());
    assert_eq!(read.capacity(), payload.len());

    let mut short = std::io::Cursor::new(&payload[..1024]);
    assert!(read_exact_bounded(&mut short, payload.len() as u64, 8192).is_none());

    let mut extra = std::io::Cursor::new(payload.as_slice());
    assert!(read_exact_bounded(&mut extra, 1024, 8192).is_none());

    let mut over_limit = std::io::Cursor::new(payload.as_slice());
    assert!(read_exact_bounded(&mut over_limit, payload.len() as u64, 1024).is_none());
}
