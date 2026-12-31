use af_contract::media::{MediaAction, Playback, Track};

use super::*;

const PROCESS: ProcessIdentity = ProcessIdentity {
    pid: 1,
    created_at_100ns: 2,
};

fn session(source: &str, title: &str, artist: &str) -> MediaSession {
    MediaSession {
        key: "native".into(),
        source_id: source.into(),
        generation: 1,
        playback: Playback::Paused,
        track: Some(Track {
            title: title.into(),
            artist: artist.into(),
            album: String::new(),
            artwork_available: true,
            is_video: false,
            source_track_id: None,
            netease_metadata_origin: None,
        }),
        timeline: Some(Timeline {
            start_ms: 0,
            end_ms: 0,
            position_ms: 0,
            updated_at_unix_ms: Some(100),
        }),
        commands: vec![MediaAction::Play, MediaAction::Seek],
    }
}

fn sample(metadata: Metadata) -> Sample {
    Sample {
        process: PROCESS,
        metadata,
        timeline: Timeline {
            start_ms: 0,
            end_ms: 200_000,
            position_ms: 17_531,
            updated_at_unix_ms: Some(800),
        },
    }
}

fn observe_sample(source: &mut Source, sample: Sample, now_ms: u64) {
    source.observe(
        Reading::Present {
            process: sample.process,
            sample: Some(sample),
        },
        now_ms,
    );
}

#[test]
fn smtc_wins_metadata_artwork_and_controls_while_memory_supplies_timeline() {
    let (title, artist) =
        af_media::kugou::parse_caption("TSAR、SaMZIng、PonyCat - QUAKE - 酷狗音乐").unwrap();
    let mut source = Source::default();
    observe_sample(
        &mut source,
        sample(Metadata::Caption {
            title: title.into(),
            artist,
            playing: true,
        }),
        0,
    );

    // 无 SMTC 时回退内存快照，不带任何控制能力。
    let solo = source.project(&[], 0).unwrap();
    assert_eq!(solo.view.key, SELECTION_KEY);
    assert_eq!(solo.view.playback, Playback::Playing);
    assert!(solo.view.commands.is_empty());
    assert_eq!(solo.view.timeline.unwrap().position_ms, 17_531);

    // 非同源 SMTC 会话不能作为基准，也不能提供封面或控制。
    let foreign = session("cloudmusic", "QUAKE", "TSAR");
    let solo_over_foreign = source.project(&[foreign], 0).unwrap();
    assert!(solo_over_foreign.backing.is_none());
    assert!(solo_over_foreign.view.commands.is_empty());
    assert!(!solo_over_foreign.view.track.unwrap().artwork_available);

    // 同源一致时立即可叠加内存时间轴；封面、播放状态与控制来自 SMTC。
    for (source_id, smtc_title, smtc_artist) in [
        ("kgmusic", "QUAKE", "TSAR、SaMZIng、PonyCat"),
        ("KuGou.exe", "QUAKE", "TSAR"),
    ] {
        let mut smtc = session(source_id, smtc_title, smtc_artist);
        smtc.playback = Playback::Paused;
        let view = source.project(&[smtc], 10).unwrap();
        let track = view.view.track.unwrap();
        assert!(track.artwork_available);
        assert_eq!(track.title, smtc_title);
        assert_eq!(view.view.playback, Playback::Paused);
        assert_eq!(
            view.view.commands,
            vec![MediaAction::Play, MediaAction::Seek]
        );
        assert_eq!(view.view.timeline.unwrap().position_ms, 17_531);
    }

    // 即使 SMTC 歌手/标题与内存不一致，封面和标题仍由 SMTC 提供，不能再误丢封面。
    for (smtc_title, smtc_artist) in [
        ("QUAKE", "PonyCat"),
        ("Other track", "TSAR、SaMZIng、PonyCat"),
    ] {
        let mut fresh = Source::default();
        observe_sample(
            &mut fresh,
            sample(Metadata::Caption {
                title: "QUAKE".into(),
                artist: "TSAR,SaMZIng,PonyCat".into(),
                playing: true,
            }),
            0,
        );
        let smtc = session("KuGou.exe", smtc_title, smtc_artist);
        let held = fresh.project(std::slice::from_ref(&smtc), 0).unwrap();
        assert!(held.view.track.as_ref().unwrap().artwork_available);
        assert_eq!(held.view.track.as_ref().unwrap().title, smtc_title);
        assert_eq!(held.view.timeline.unwrap().position_ms, 0);
    }
    assert!(af_media::kugou::parse_caption("酷狗音乐").is_none());
}

#[test]
fn hold_lets_smtc_catch_up_then_overlays_memory_timeline() {
    let mut source = Source::default();
    observe_sample(
        &mut source,
        sample(Metadata::Caption {
            title: "A".into(),
            artist: "Artist".into(),
            playing: true,
        }),
        0,
    );
    let smtc_a = session("KuGou.exe", "A", "Artist");
    let first = source.project(std::slice::from_ref(&smtc_a), 0).unwrap();
    assert_eq!(first.view.timeline.unwrap().position_ms, 17_531);

    // 切歌到 B 但 SMTC 仍停留在 A：先保持 SMTC 旧时间轴 1.5s。
    observe_sample(
        &mut source,
        sample(Metadata::Caption {
            title: "B".into(),
            artist: "Artist".into(),
            playing: true,
        }),
        100,
    );
    let held = source.project(std::slice::from_ref(&smtc_a), 100).unwrap();
    assert_eq!(held.view.timeline.unwrap().position_ms, 0);
    assert_eq!(held.view.track.unwrap().title, "A");

    observe_sample(
        &mut source,
        sample(Metadata::Caption {
            title: "B".into(),
            artist: "Artist".into(),
            playing: true,
        }),
        1_500,
    );
    let still_held = source
        .project(std::slice::from_ref(&smtc_a), 1_500)
        .unwrap();
    assert_eq!(still_held.view.timeline.unwrap().position_ms, 0);

    // 超过 1.5s 仍不一致时，继续保留 SMTC 元数据与封面，但叠加内存时间轴。
    observe_sample(
        &mut source,
        sample(Metadata::Caption {
            title: "B".into(),
            artist: "Artist".into(),
            playing: true,
        }),
        1_600,
    );
    let released = source
        .project(std::slice::from_ref(&smtc_a), 1_600)
        .unwrap();
    assert_eq!(released.view.timeline.unwrap().position_ms, 17_531);
    let track = released.view.track.unwrap();
    assert_eq!(track.title, "A");
    assert!(track.artwork_available);
}

#[test]
fn empty_smtc_metadata_falls_back_to_memory_without_hold() {
    let mut source = Source::default();
    observe_sample(
        &mut source,
        sample(Metadata::Caption {
            title: "Memory Title".into(),
            artist: "Memory Artist".into(),
            playing: true,
        }),
        0,
    );
    let empty_smtc = session("KuGou.exe", "", "");
    let merged = source.project(&[empty_smtc], 0).unwrap();
    let track = merged.view.track.unwrap();
    assert_eq!(track.title, "Memory Title");
    assert_eq!(track.artist, "Memory Artist");
    assert!(track.artwork_available);
    assert_eq!(merged.view.timeline.unwrap().position_ms, 17_531);
}

#[test]
fn continuity_holds_stale_without_smtc_for_1500ms_and_yields_when_smtc_present() {
    let mut source = Source::default();
    observe_sample(
        &mut source,
        sample(Metadata::Caption {
            title: "Track".into(),
            artist: "Artist".into(),
            playing: true,
        }),
        0,
    );
    assert_eq!(
        source.project(&[], 100).unwrap().view.playback,
        Playback::Playing
    );

    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: None,
        },
        200,
    );
    // 有 SMTC 时 stale 内存必须让位给 SMTC。
    let smtc = session("KuGou.exe", "Track", "Artist");
    let fallback = source.project(&[smtc], 200).unwrap();
    assert!(!fallback.recovering);
    assert!(fallback.memory_identity.is_none());
    assert_eq!(fallback.view.timeline.unwrap().position_ms, 0);

    // 无 SMTC 时冻结 1.5s 并在超时后断开。
    let frozen = source.project(&[], 1_699).unwrap();
    assert!(frozen.recovering);
    assert_eq!(frozen.view.playback, Playback::Paused);
    assert_eq!(frozen.view.timeline.unwrap().position_ms, 17_531);
    assert!(source.project(&[], 1_700).is_none());
}

#[test]
fn timeline_enrichment_never_attaches_to_a_replaced_session() {
    let mut source = Source::default();
    let mut native = session("KGMUSIC", "Track A", "Artist");
    observe_sample(
        &mut source,
        sample(Metadata::Smtc(BackingSession::from(&native))),
        0,
    );
    let first = source.project(std::slice::from_ref(&native), 0).unwrap();
    assert_eq!(first.view.timeline.unwrap().updated_at_unix_ms, Some(800));
    native.generation = 2;
    native.track.as_mut().unwrap().title = "Track B".into();
    let second = source.project(std::slice::from_ref(&native), 100).unwrap();
    assert_eq!(second.view.timeline.unwrap().position_ms, 0);
    assert_eq!(second.view.track.unwrap().title, "Track B");
    assert!(second.memory_identity.is_none());
    assert!(source.project(&[], 100).is_none());
    let policy = af_media::Policy {
        allowed_sources: Some(vec!["KGMUSIC".into()]),
        ..af_media::Policy::default()
    };
    assert!(policy.allows("KuGou.exe"));
    assert!(!policy.allows("cloudmusic"));
}
