use super::*;

fn write(directory: &Path, name: &str, text: &str) {
    fs::write(directory.join(name), text).unwrap();
}

fn find(directory: &Path, title: &str, artist: Option<&str>) -> Option<LocalMatch> {
    search(
        &[directory.to_owned()],
        ParseOptions {
            title: Some(title),
            artist,
            ..ParseOptions::default()
        },
        || false,
    )
    .unwrap()
}

#[test]
fn corroborated_copy_wins_over_title_only_and_unusable_files() {
    let folder = tempfile::tempdir().unwrap();
    let nested = folder.path().join("nested");
    fs::create_dir(&nested).unwrap();
    write(folder.path(), "晴天.lrc", "[00:01]翻唱");
    write(folder.path(), "周杰伦 - 晴天.krc", "krc1损坏");
    write(folder.path(), "王菲 - 晴天.lrc", "[00:01]歌手不同");
    write(&nested, "厂牌 _ 周杰伦 - 晴天.lrc", "[00:01]原版");

    let found = find(folder.path(), "晴天", Some("周杰伦")).unwrap();
    assert_eq!(found.confidence, Confidence::Corroborated);
    assert_eq!(found.score, 100);
    assert_eq!(found.document.lines[0].text, "原版");
}

#[test]
fn missing_evidence_and_contradiction_stay_distinct() {
    let folder = tempfile::tempdir().unwrap();
    write(folder.path(), "晴天.lrc", "[00:01]正文");
    let found = find(folder.path(), "晴天", Some("周杰伦")).unwrap();
    assert_eq!(found.confidence, Confidence::TitleOnly);
    assert_eq!(found.score, 100);

    write(
        folder.path(),
        "周杰伦 - 晴天.lrc",
        "[ar:王菲]\n[00:01]正文\n[00:02]后续",
    );
    let found = find(folder.path(), "晴天", Some("周杰伦")).unwrap();
    assert_eq!(found.confidence, Confidence::Contradicted);
}

#[test]
fn versions_and_short_artist_names_cannot_confirm_another_recording() {
    let folder = tempfile::tempdir().unwrap();
    write(
        folder.path(),
        "晴天 (Instrumental).lrc",
        "[ti:晴天]\n[00:01]正文",
    );
    assert!(find(folder.path(), "晴天 (Live)", Some("周杰伦")).is_none());

    write(
        folder.path(),
        "晴天 (DJ甲 Remix).lrc",
        "[ar:周杰伦]\n[00:01]正文",
    );
    let other_remix = find(folder.path(), "晴天 (DJ乙 Remix)", Some("周杰伦")).unwrap();
    assert_eq!(other_remix.confidence, Confidence::Contradicted);
    let same_remix = find(folder.path(), "晴天 (DJ甲 Remix)", Some("周杰伦")).unwrap();
    assert_eq!(same_remix.confidence, Confidence::Corroborated);

    write(folder.path(), "星空.lrc", "[ar:Lia]\n[00:01]正文");
    assert!(find(folder.path(), "星空", Some("Girls Dead Monster (ガルデモ)")).is_none());
}

#[test]
fn qq_one_character_title_uses_duration_and_companion_order() {
    let folder = tempfile::tempdir().unwrap();
    write(
        folder.path(),
        "歌手 - 月光 - 180 - 专辑.lrc",
        "[00:01]另一首",
    );
    assert!(find(folder.path(), "光", None).is_none());

    let stem = "歌手 - 光 - 180 - 专辑";
    for (suffix, text) in [
        ("_qm.lrc", "[00:01]原文"),
        ("_qmts.lrc", "[00:01]简中"),
        ("_qmts_tw.lrc", "[00:01]繁中"),
        ("_qmRoma.lrc", "[00:01]romaji"),
        (".tlyric", "[00:01]后备"),
    ] {
        write(folder.path(), &format!("{stem}{suffix}"), text);
    }
    let result = search(
        &[folder.path().join("missing"), folder.path().to_owned()],
        ParseOptions {
            title: Some("光"),
            duration_ms: Some(180_100),
            ..ParseOptions::default()
        },
        || false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(result.confidence, Confidence::Corroborated);
    assert_eq!(
        result.document.lines[0].translation.as_deref(),
        Some("简中")
    );
    assert_eq!(
        result.document.lines[0].romanization.as_deref(),
        Some("romaji")
    );

    write(folder.path(), &format!("{stem}_qmts.lrc"), "无法解析");
    let result = find(folder.path(), "光", None).unwrap();
    assert_eq!(
        result.document.lines[0].translation.as_deref(),
        Some("繁中")
    );
    assert_eq!(result.document.lines[0].end_ms, 180_000);
}

#[test]
fn metadata_corroborates_reordered_artist_alias_and_bracketed_title() {
    let folder = tempfile::tempdir().unwrap();
    write(
        folder.path(),
        "缪斯 (μ's) - 輝夜の城で踊りたい.lrc",
        "[ti:輝夜の城で踊りたい (欲于辉夜之城起舞)]\n[ar:缪斯 (μ's)]\n[00:01]第一行",
    );
    let found = find(
        folder.path(),
        "輝夜の城で踊りたい (欲于辉夜之城起舞) (欲于辉夜之城起舞) (Single Version)",
        Some("μ's (缪斯)"),
    )
    .unwrap();
    assert_eq!(found.confidence, Confidence::Corroborated);
}

#[test]
fn cancellation_discards_candidate_before_returning() {
    let folder = tempfile::tempdir().unwrap();
    write(folder.path(), "晴天.lrc", "[00:01]正文");
    let mut checks = 0;
    let result = search(
        &[folder.path().to_owned()],
        ParseOptions {
            title: Some("晴天"),
            ..ParseOptions::default()
        },
        || {
            checks += 1;
            checks == 12
        },
    );
    assert_eq!(result.unwrap_err(), Cancelled);
}

#[test]
fn local_search_splits_bilingual_lrc_and_prefers_external_tlyric() {
    let folder = tempfile::tempdir().unwrap();
    write(
        folder.path(),
        "YOASOBI - 三原色.lrc",
        "[00:07.09]どこかで途切れた物語\n[00:07.09]内嵌译文一\n[00:11.05]僕らもう一度その先へ\n[00:11.05]内嵌译文二\n",
    );
    let found = find(folder.path(), "三原色", Some("YOASOBI")).unwrap();
    assert_eq!(found.document.lines.len(), 2);
    assert_eq!(found.document.lines[0].text, "どこかで途切れた物語");
    assert_eq!(
        found.document.lines[0].translation.as_deref(),
        Some("内嵌译文一")
    );

    write(
        folder.path(),
        "YOASOBI - 三原色.tlyric",
        "[00:07.09]外部译文一\n[00:11.05]外部译文二\n",
    );
    let overridden = find(folder.path(), "三原色", Some("YOASOBI")).unwrap();
    assert_eq!(overridden.document.lines.len(), 2);
    assert_eq!(overridden.document.lines[0].text, "どこかで途切れた物語");
    assert_eq!(
        overridden.document.lines[0].translation.as_deref(),
        Some("外部译文一")
    );
}
