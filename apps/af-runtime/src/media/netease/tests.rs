use af_contract::media::{MediaAction, Playback, Track};
use af_media::netease::MetadataOrigin;

use super::*;

const PROCESS: ProcessIdentity = ProcessIdentity {
    pid: 7,
    created_at_100ns: 42,
};

fn sample() -> Sample {
    Sample {
        track_id: "track-1".into(),
        metadata: Some(TrackMetadata {
            origin: MetadataOrigin::PrivateFm,
            title: "First Track".into(),
            artists: "First Artist,Guest".into(),
            album: "Album".into(),
            cover: String::new(),
            resolved_by_index: false,
            duration_ms: None,
        }),
        playing: true,
        position_ms: 10_000,
        duration_ms: 90_000,
        sampled_at_unix_ms: 4_000,
    }
}

fn timeline_only_sample() -> Sample {
    Sample {
        track_id: "1234567".into(),
        metadata: None,
        playing: true,
        position_ms: 42_000,
        duration_ms: 200_000,
        sampled_at_unix_ms: 5_000,
    }
}

fn smtc(key: &str, source_id: &str, title: &str, artist: &str) -> MediaSession {
    MediaSession {
        key: key.into(),
        source_id: source_id.into(),
        generation: 10,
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
        timeline: None,
        commands: vec![MediaAction::Play, MediaAction::Seek],
    }
}

#[test]
fn freezes_reported_position_and_expires_or_replaces_the_process() {
    let mut source = Source::default();
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(sample()),
        },
        0,
    );
    let view = source.project(&[], 300).unwrap();
    assert_eq!(view.view.key, SELECTION_KEY);
    assert_eq!(view.view.playback, Playback::Playing);
    assert_eq!(view.view.timeline.unwrap().updated_at_unix_ms, Some(4_000));
    assert!(view.backing.is_none());

    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: None,
        },
        400,
    );
    let frozen = source.project(&[], 3_399).unwrap();
    assert!(frozen.recovering);
    assert_eq!(frozen.view.playback, Playback::Paused);
    let timeline = frozen.view.timeline.unwrap();
    assert_eq!(timeline.position_ms, 10_000);
    assert_eq!(timeline.updated_at_unix_ms, Some(4_000));
    assert!(source.project(&[], 3_400).is_none());

    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(sample()),
        },
        3_500,
    );
    source.observe(
        Reading::Present {
            process: ProcessIdentity {
                created_at_100ns: 43,
                ..PROCESS
            },
            sample: None,
        },
        3_600,
    );
    assert!(source.project(&[], 3_600).is_none());

    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(sample()),
        },
        3_700,
    );
    source.observe(Reading::Absent, 3_800);
    assert!(source.project(&[], 3_800).is_none());
}

#[test]
fn smtc_wins_metadata_artwork_and_controls_even_when_artist_disagrees() {
    let mut source = Source::default();
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(sample()),
        },
        0,
    );
    let different_source = smtc("other", "Player", "First Track", "First Artist");
    let view = source
        .project(std::slice::from_ref(&different_source), 0)
        .unwrap();
    assert!(view.backing.is_none());
    assert!(view.view.commands.is_empty());
    assert!(!view.view.track.unwrap().artwork_available);
    assert_eq!(view.view.timeline.unwrap().position_ms, 10_000);

    // 同曲目匹配时立即叠加时间轴；封面、播放状态与控制均取 SMTC。
    let mut matching = smtc("netease", "cloudmusic.exe", " first track ", "FIRST ARTIST");
    let view = source.project(std::slice::from_ref(&matching), 0).unwrap();
    assert_eq!(view.backing.unwrap().key, "netease");
    assert_eq!(view.view.commands, matching.commands);
    assert_eq!(view.view.playback, Playback::Paused);
    let track = view.view.track.unwrap();
    assert!(track.artwork_available);
    assert_eq!(track.title, " first track ");
    assert_eq!(view.view.timeline.unwrap().position_ms, 10_000);

    // 多歌手（逗号 vs 斜杠 / 集合包含）应立即匹配，不触发 1.5s 换歌缓冲。
    matching.track.as_mut().unwrap().artist = "First Artist / Guest".into();
    let multi = source.project(std::slice::from_ref(&matching), 0).unwrap();
    assert_eq!(multi.view.timeline.unwrap().position_ms, 10_000);
    matching.track.as_mut().unwrap().artist = "Guest".into();
    let overlap = source.project(std::slice::from_ref(&matching), 0).unwrap();
    assert_eq!(overlap.view.timeline.unwrap().position_ms, 10_000);

    // 歌手完全不同时先经历 1.5s 换歌缓冲，但封面始终来自 SMTC 且不丢弃。
    matching.track.as_mut().unwrap().artist = "Unrelated Artist".into();
    let held = source.project(std::slice::from_ref(&matching), 0).unwrap();
    assert!(held.view.track.as_ref().unwrap().artwork_available);
    assert!(held.view.timeline.is_none());

    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(sample()),
        },
        1_500,
    );
    let released = source
        .project(std::slice::from_ref(&matching), 1_500)
        .unwrap();
    assert!(released.view.track.as_ref().unwrap().artwork_available);
    assert_eq!(
        released.view.track.as_ref().unwrap().artist,
        "Unrelated Artist"
    );
    assert_eq!(released.view.timeline.unwrap().position_ms, 10_000);

    // 时长为 0 时禁用 Seek。
    let mut no_duration = sample();
    no_duration.duration_ms = 0;
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(no_duration),
        },
        1_600,
    );
    let view = source.project(&[matching], 1_600).unwrap();
    assert_eq!(view.view.commands, vec![MediaAction::Play]);
}

#[test]
fn failed_read_yields_to_smtc_and_aliases_share_selection_filter() {
    let mut source = Source::default();
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(sample()),
        },
        0,
    );
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: None,
        },
        10,
    );
    let first = smtc("old", "163music.exe", "Old", "Artist");
    let mut playing = smtc("replacement", "NetEase.CloudMusic", "Current", "Artist");
    playing.playback = Playback::Playing;
    let view = source.project(&[first, playing], 10).unwrap();
    assert_eq!(view.view.key, SELECTION_KEY);
    assert_eq!(view.view.source_id, SOURCE_ID);
    assert_eq!(view.backing.unwrap().key, "replacement");
    assert_eq!(view.view.track.unwrap().title, "Current");
    assert!(!view.recovering);
    assert!(view.memory_identity.is_none());

    let policy = af_media::Policy {
        allowed_sources: Some(vec!["cloudmusic.exe".into()]),
        ..af_media::Policy::default()
    };
    assert!(policy.allows("163music"));
    assert!(policy.allows("NetEase.CloudMusic"));
    assert!(!policy.allows("Player"));
}

#[test]
fn fallback_metadata_cannot_outlive_its_smtc_title_or_worker_sample() {
    let mut source = Source::default();
    let mut indexed = sample();
    indexed.metadata.as_mut().unwrap().resolved_by_index = true;
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(indexed),
        },
        0,
    );
    let matching = smtc("old", "cloudmusic", "First Track (Live)", "First Artist");
    let held = source.project(std::slice::from_ref(&matching), 10).unwrap();
    assert!(held.view.timeline.is_none());
    let mut refreshed_indexed = sample();
    refreshed_indexed
        .metadata
        .as_mut()
        .unwrap()
        .resolved_by_index = true;
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(refreshed_indexed),
        },
        1_600,
    );
    assert_eq!(
        source
            .project(&[matching], 1_600)
            .unwrap()
            .view
            .timeline
            .unwrap()
            .position_ms,
        10_000
    );
    let changed = smtc("new", "cloudmusic", "Second Track", "First Artist");
    assert!(
        source
            .project(&[changed], 1_601)
            .unwrap()
            .memory_identity
            .is_none()
    );
    assert!(source.project(&[], 1_602).is_none());

    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(sample()),
        },
        1_700,
    );
    assert!(source.project(&[], 2_199).unwrap().view.playback == Playback::Playing);
    assert!(source.project(&[], 2_200).unwrap().recovering);
    assert!(source.project(&[], 5_200).is_none());
}

#[test]
fn zone_roaming_timeline_only_merges_with_smtc_title_and_refuses_empty_title() {
    let mut source = Source::default();
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(timeline_only_sample()),
        },
        0,
    );

    // 双方均无曲名时不得独立发布进度条。
    assert!(source.project(&[], 0).is_none());

    // 仅有歌手、曲名为空时也不得叠加时间轴。
    let artist_only = smtc("netease", "cloudmusic.exe", "", "只有歌手");
    let only_artist_view = source.project(&[artist_only], 2_000).unwrap();
    assert!(only_artist_view.memory_identity.is_none());
    assert!(only_artist_view.view.timeline.is_none());

    // SMTC 提供曲名后，1.5s 缓冲结束由内存补齐时间轴与 songId，元数据保持来自 SMTC。
    let session = smtc("netease", "cloudmusic.exe", "SMTC 标题", "SMTC 歌手");
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(timeline_only_sample()),
        },
        2_000,
    );
    let held = source
        .project(std::slice::from_ref(&session), 2_000)
        .unwrap();
    assert!(held.view.timeline.is_none());

    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(timeline_only_sample()),
        },
        3_500,
    );
    let merged = source.project(&[session], 3_500).unwrap();
    let timeline = merged.view.timeline.unwrap();
    assert_eq!(timeline.position_ms, 42_000);
    assert_eq!(timeline.end_ms, 200_000);
    let track = merged.view.track.unwrap();
    assert_eq!(track.title, "SMTC 标题");
    assert_eq!(track.artist, "SMTC 歌手");
    assert_eq!(track.source_track_id.as_deref(), Some("1234567"));
    assert_eq!(track.netease_metadata_origin, None);

    assert!(can_publish_timeline_only(false, Some("SMTC 标题")));
    assert!(can_publish_timeline_only(true, None));
    assert!(!can_publish_timeline_only(false, None));
    assert!(!can_publish_timeline_only(false, Some("   ")));
}

#[test]
fn multi_artist_matching_handles_fullwidth_empty_duo_and_duet_boundaries() {
    let make_sample = |title: &str, artists: &str| Sample {
        track_id: "track-artist".into(),
        metadata: Some(TrackMetadata {
            origin: MetadataOrigin::PlayingList,
            title: title.into(),
            artists: artists.into(),
            album: "Album".into(),
            cover: String::new(),
            resolved_by_index: false,
            duration_ms: None,
        }),
        playing: true,
        position_ms: 12_000,
        duration_ms: 180_000,
        sampled_at_unix_ms: 6_000,
    };

    // 全角逗号与分号分隔的多歌手应立即合并时间轴，不触发 1.5s 换歌缓冲。
    let mut source = Source::default();
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(make_sample("珊瑚海", "周杰伦,梁心颐")),
        },
        0,
    );
    let fullwidth_comma = smtc("netease", "cloudmusic.exe", "珊瑚海", "周杰伦，梁心颐");
    let merged = source.project(&[fullwidth_comma], 0).unwrap();
    assert_eq!(merged.view.timeline.unwrap().position_ms, 12_000);

    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(make_sample("千里之外", "周杰伦 / 费玉清")),
        },
        10,
    );
    let fullwidth_semi = smtc("netease", "cloudmusic.exe", "千里之外", "周杰伦；费玉清");
    let merged = source.project(&[fullwidth_semi], 10).unwrap();
    assert_eq!(merged.view.timeline.unwrap().position_ms, 12_000);

    // 双方歌手均为空（含空白串）时同曲名应立即合并时间轴。
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(make_sample("纯音乐", "   ")),
        },
        20,
    );
    let empty_artist = smtc("netease", "cloudmusic.exe", "纯音乐", "");
    let merged = source.project(&[empty_artist], 20).unwrap();
    assert_eq!(merged.view.timeline.unwrap().position_ms, 12_000);

    // 组合名 "Simon & Garfunkel" 不得因 `&` 拆分而与独唱单名或其他组合误合并。
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(make_sample("The Sound of Silence", "Simon & Garfunkel")),
        },
        30,
    );
    let solo = smtc("netease", "cloudmusic.exe", "The Sound of Silence", "Simon");
    let held_solo = source.project(&[solo], 30).unwrap();
    assert!(held_solo.view.timeline.is_none());

    let other_duo = smtc(
        "netease",
        "cloudmusic.exe",
        "The Sound of Silence",
        "Simon & Schuster",
    );
    let held_duo = source.project(&[other_duo], 40).unwrap();
    assert!(held_duo.view.timeline.is_none());

    let exact_duo = smtc(
        "netease",
        "cloudmusic.exe",
        "The Sound of Silence",
        "simon & garfunkel",
    );
    let merged_duo = source.project(&[exact_duo], 50).unwrap();
    assert_eq!(merged_duo.view.timeline.unwrap().position_ms, 12_000);

    // 同歌名不同合唱版本仅凭单名交集不得立即合并时间轴。
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(make_sample("合唱曲", "Singer A / Singer B")),
        },
        60,
    );
    let different_duet = smtc("netease", "cloudmusic.exe", "合唱曲", "Singer B,Singer C");
    let held_duet = source.project(&[different_duet], 60).unwrap();
    assert!(held_duet.view.timeline.is_none());
}

#[test]
fn diagnose_empty_reports_specific_drop_reasons() {
    let mut source = Source::default();
    assert_eq!(source.diagnose_empty(&[], 0), None);

    // 索引兜底元数据缺少匹配 SMTC 标题。
    let mut indexed = sample();
    indexed.metadata.as_mut().unwrap().resolved_by_index = true;
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(indexed),
        },
        0,
    );
    assert_eq!(
        source.diagnose_empty(&[], 10),
        Some("resolved_by_index_without_smtc")
    );
    let mismatched = smtc("netease", "cloudmusic.exe", "Different Track", "Artist");
    assert_eq!(
        source.diagnose_empty(&[mismatched], 10),
        Some("resolved_by_index_without_smtc")
    );

    // 仅时间轴（无元数据或空标题）且无有效 SMTC 标题。
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(timeline_only_sample()),
        },
        20,
    );
    assert_eq!(
        source.diagnose_empty(&[], 20),
        Some("timeline_only_without_smtc")
    );
    let empty_smtc = smtc("netease", "cloudmusic.exe", "   ", "Artist");
    assert_eq!(
        source.diagnose_empty(&[empty_smtc], 20),
        Some("timeline_only_without_smtc")
    );

    let mut blank_title = sample();
    blank_title.metadata.as_mut().unwrap().title = "  ".into();
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(blank_title),
        },
        30,
    );
    assert_eq!(
        source.diagnose_empty(&[], 30),
        Some("timeline_only_without_smtc")
    );

    // 其他情况回退到 projection_dropped_without_smtc。
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: Some(sample()),
        },
        40,
    );
    assert_eq!(
        source.diagnose_empty(&[], 40),
        Some("projection_dropped_without_smtc")
    );

    // 过期后无有效读数返回 None。
    source.observe(
        Reading::Present {
            process: PROCESS,
            sample: None,
        },
        50,
    );
    assert_eq!(source.diagnose_empty(&[], 3_050), None);
}
