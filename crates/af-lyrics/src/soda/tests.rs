use super::*;
use crate::Format;

#[test]
fn scores_tracks_across_groups_and_ignores_non_track_items() {
    let body = br#"{"status_info":{"now_ts_ms":1},"result_groups":[
        {"data":[{"meta":{"item_type":"artist"},"entity":{"track":{
            "id":"1","name":"Song","artists":[{"name":"Singer"}],"album":{"name":"Album"},"duration":100000
        }}}]},
        {"data":[{"meta":{"item_type":"track"},"entity":{"track":{
            "id":"2","name":"Song","artists":[{"name":"Singer"}],"album":{"name":"Album"},"duration":100000
        }}}]}
    ]}"#;
    let options = ParseOptions {
        title: Some("Song"),
        artist: Some("Singer"),
        duration_ms: Some(100_000),
        ..ParseOptions::default()
    };
    let matched = match_search(body, "Album", options, "other").unwrap();
    assert_eq!(matched.id.get(), 2);
    assert_eq!(matched.score, 100);
    let weak = ParseOptions {
        artist: Some("ZZ"),
        duration_ms: None,
        ..options
    };
    assert!(match_search(body, "Album", weak, "other").is_none());
    assert_eq!(
        match_search(body, "Album", weak, "SodaMusic.exe")
            .unwrap()
            .score,
        50
    );
}

#[test]
fn keeps_relative_word_timing_and_uses_the_chinese_translation_priority() {
    let mut body = serde_json::json!({
        "status_info": { "now_ts_ms": 1 },
        "seo_track": { "track": { "id": "42" } },
        "lyric": {
            "content": "[1000,500]<0,200,0>First <200,300,0>line",
            "lang_translations": { "zh": { "content": "[00:01]Preferred" } },
            "translations": { "cn": "[00:01]Fallback" }
        }
    });
    for expected in ["Preferred", "Fallback"] {
        let Some(Resolution::Available(document)) = resolve_detail(
            body.to_string().as_bytes(),
            NonZeroU64::new(42).unwrap(),
            ParseOptions::default(),
        ) else {
            panic!("expected a lyric document");
        };
        assert_eq!(document.format, Format::Krc);
        let line = &document.lines[0];
        assert_eq!(line.text, "First line");
        assert_eq!(line.words[1].start_ms, 1_200);
        assert_eq!(line.words[1].end_ms, 1_500);
        assert_eq!(line.translation.as_deref(), Some(expected));
        body["lyric"]["lang_translations"]["zh"]["content"] = Value::String("invalid".into());
    }
}

#[test]
fn confirms_absence_only_for_the_requested_track_in_a_successful_detail() {
    let id = NonZeroU64::new(42).unwrap();
    let options = ParseOptions::default();
    for body in [
        br#"{"status_code":0,"track":{"id":"42"}}"#.as_slice(),
        br#"{"status_info":{"now_ts_ms":1},"seo_track":{"track":{"id":"42"}},"lyric":{"content":" "}}"#,
    ] {
        assert!(matches!(resolve_detail(body, id, options), Some(Resolution::ConfirmedNoLyrics)));
    }
    for body in [
        br#"{"status_code":1000091,"track":{"id":"42"}}"#.as_slice(),
        br#"{"status_info":{"now_ts_ms":1,"status_msg":"failure"},"track":{"id":"42"}}"#,
        br#"{"track":{"id":"42"}}"#,
        br#"{"status_code":0,"track":{"id":"43"}}"#,
        br#"{"status_code":0,"track":{"id":"42"},"lyric":{"content":"broken"}}"#,
        br#"{"status_code":0,"track":{"id":"42"},"lyric":{"content":42}}"#,
    ] {
        assert!(resolve_detail(body, id, options).is_none());
    }
}
