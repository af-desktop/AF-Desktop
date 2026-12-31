use super::*;

#[test]
fn keeps_current_source_weak_matches_and_skips_invalid_hashes() {
    let body = br#"{"status":1,"error_code":0,"data":{"lists":[
        {"FileHash":"bad", "SongName":"Title","SingerName":"Singer","AlbumName":"Album","Duration":20},
        {"FileHash":"a1b2c3d4e5f60718293a4b5c6d7e8f90", "SongName":"Title",
         "SingerName":"Singer","AlbumName":"Album","Duration":20}
    ]}}"#;
    let options = ParseOptions {
        title: Some("Title"),
        artist: Some("Singer"),
        duration_ms: Some(20_000),
        ..ParseOptions::default()
    };
    assert_eq!(
        match_search(body, "Album", options, "player")
            .unwrap()
            .score,
        100
    );
    let weak = ParseOptions {
        artist: Some("ZZ"),
        duration_ms: None,
        ..options
    };
    assert!(match_search(body, "Album", weak, "player").is_none());
    assert_eq!(
        match_search(body, "Album", weak, "KuGou.exe")
            .unwrap()
            .score,
        50
    );
}

#[test]
fn ranks_usable_candidates_in_milliseconds_and_preserves_ties() {
    let body = br#"{"status":200,"errcode":200,"candidates":[
        {"id":"invalid","accesskey":"","duration":120000},
        {"id":"first","accesskey":"first-key","duration":120500},
        {"id":"second","accesskey":"second-key","duration":120200},
        {"id":"third","accesskey":"third-key","duration":119800}
    ]}"#;
    assert_eq!(
        choose_candidate(body, Some(120_000)),
        Some(Candidate::Download {
            id: "second".into(),
            access_key: "second-key".into()
        })
    );
    assert_eq!(
        choose_candidate(body, None),
        Some(Candidate::Download {
            id: "first".into(),
            access_key: "first-key".into()
        })
    );
}

#[test]
fn only_successful_empty_array_confirms_no_lyrics() {
    for body in [
        br#"{"status":200,"errcode":0,"candidates":[]}"#.as_slice(),
        br#"{"status":200,"errcode":200,"candidates":[]}"#,
    ] {
        assert_eq!(
            choose_candidate(body, None),
            Some(Candidate::ConfirmedNoLyrics)
        );
    }
    for body in [
        br#"{"status":503,"errcode":200,"candidates":[]}"#.as_slice(),
        br#"{"status":200,"errcode":8,"candidates":[]}"#,
        br#"{"status":200,"errcode":200}"#,
        br#"{"status":200,"errcode":200,"candidates":[{"id":"1","accesskey":""}]}"#,
    ] {
        assert_eq!(choose_candidate(body, None), None);
    }
    assert!(
        resolve_download(
            br#"{"status":200,"error_code":0,"fmt":"krc","content":"a3JjMQ=="}"#,
            ParseOptions::default()
        )
        .is_none()
    );
}

fn build_krc_with_language(lyric_content_json: &str, entry_type: i32, times: &[u64]) -> String {
    let payload = format!(
        r#"{{"content":[{{"lyricContent":{lyric_content_json},"type":{entry_type},"language":0}}],"version":1}}"#
    );
    let encoded = crate::base64::encode(payload.as_bytes());
    let mut krc = format!("[ti:测试]\n[language:{encoded}]\n");
    for &time in times {
        krc.push_str(&format!("[{time},500]<0,100,0>词\n"));
    }
    krc
}

#[test]
fn extracts_krc_romanization_and_preserves_offset_and_long_duration() {
    let krc = build_krc_with_language(r#"[["a ","na ","ta "],["ta ","ni "]]"#, 0, &[1_000, 2_500]);
    let roma = extract_krc_romanization(&krc).unwrap();
    let lines: Vec<_> = roma.lines().collect();
    assert_eq!(lines, vec!["[00:01.000]a na ta", "[00:02.500]ta ni"]);

    let with_offset = format!(
        "[offset:1500]\n{}",
        build_krc_with_language(r#"[["a "],["b "]]"#, 0, &[1_000, 3_665_250])
    );
    let roma = extract_krc_romanization(&with_offset).unwrap();
    assert!(roma.contains("[offset:1500]\n"));
    assert!(roma.contains("[61:05.250]b\n"));

    let doc = crate::parse_with_options(
        with_offset.as_bytes(),
        None,
        Some(roma.as_bytes()),
        ParseOptions {
            filter_info_lines: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert_eq!(doc.lines.len(), 2);
    assert_eq!(doc.lines[0].start_ms, 2_500);
    assert_eq!(doc.lines[0].romanization.as_deref(), Some("a"));
    assert_eq!(doc.lines[1].start_ms, 3_666_750);
    assert_eq!(doc.lines[1].romanization.as_deref(), Some("b"));
}

#[test]
fn rejects_mismatched_overflow_or_corrupt_krc_romanization() {
    // 行数对不上：安全放弃
    let mismatched = build_krc_with_language(r#"[["a "],["b "]]"#, 0, &[1_000]);
    assert!(extract_krc_romanization(&mismatched).is_none());
    let doc = crate::parse_with_options(
        mismatched.as_bytes(),
        None,
        None,
        ParseOptions {
            filter_info_lines: false,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert_eq!(doc.lines.len(), 1);
    assert_eq!(doc.lines[0].romanization, None);

    // 非 type 0 不当作罗马音
    let wrong_type = build_krc_with_language(r#"[["译文"]]"#, 1, &[1_000]);
    assert!(extract_krc_romanization(&wrong_type).is_none());

    // 溢出时间戳返回 None
    let encoded = crate::base64::encode(
        br#"{"content":[{"lyricContent":[["a "]],"type":0,"language":0}],"version":1}"#,
    );
    let overflow =
        format!("[ti:测试]\n[language:{encoded}]\n[99999999999999999999999,500]<0,100,0>词\n");
    assert!(extract_krc_romanization(&overflow).is_none());

    // 损坏 base64 返回 None
    let corrupt = "[ti:测试]\n[language:!!!]\n[1000,500]<0,100,0>词\n";
    assert!(extract_krc_romanization(corrupt).is_none());

    // 含空音译行时跳过空行并保持对齐
    let with_blank = build_krc_with_language(r#"[["a "],[""],["c "]]"#, 0, &[1_000, 2_000, 3_000]);
    let roma = extract_krc_romanization(&with_blank).unwrap();
    let lines: Vec<_> = roma.lines().collect();
    assert_eq!(lines, vec!["[00:01.000]a", "[00:03.000]c"]);
}
