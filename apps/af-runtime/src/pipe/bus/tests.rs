use super::*;

#[test]
fn hub_tracks_monotonic_sequences_and_latest_state_per_topic() {
    let hub = Hub::new(
        timer::Snapshot::default(),
        SettingsSummary {
            revision: 0,
            theme: "af".into(),
            plugins_enabled: true,
        },
    );
    let SnapshotSubscription {
        receiver: mut rx,
        sequence: seq,
        latest,
        ..
    } = hub.subscribe_snapshot();
    assert_eq!(seq, 2);
    assert_eq!(latest.timer.as_ref().unwrap().0, 1);
    assert_eq!(latest.settings.as_ref().unwrap().0, 2);

    hub.publish(
        "inst-1",
        Payload::Settings {
            revision: 3,
            theme: "af-dark".into(),
            plugins_enabled: false,
        },
    );
    hub.publish(
        "inst-1",
        Payload::Timer {
            kind: timer::EventKind::Started,
            snapshot: timer::Snapshot {
                state: timer::State::Running,
                ..Default::default()
            },
        },
    );
    hub.publish(
        "inst-1",
        Payload::Metrics {
            snapshot: metrics::Snapshot {
                at_ms: 1_000,
                cpu_percent: Some(21),
                memory_percent: Some(50),
                process_working_set_bytes: None,
                upload_bytes_per_second: None,
                download_bytes_per_second: None,
                gpu_percent: Some(5),
            },
        },
    );
    hub.publish(
        "inst-1",
        Payload::Lyrics {
            snapshot: lyrics::Snapshot {
                track: None,
                state: lyrics::State::Idle,
            },
            document: None,
        },
    );

    let first = rx.try_recv().unwrap();
    assert_eq!(first.cursor.sequence, 3);
    assert!(!first.reset);
    assert!(matches!(
        first.payload,
        Payload::Settings {
            revision: 3,
            plugins_enabled: false,
            ..
        }
    ));

    let second = rx.try_recv().unwrap();
    assert_eq!(second.cursor.sequence, 4);
    assert!(!second.reset);
    assert!(matches!(
        second.payload,
        Payload::Timer {
            kind: timer::EventKind::Started,
            ..
        }
    ));

    let updated = hub.latest_snapshot();
    assert_eq!(updated.settings.as_ref().unwrap().0, 3);
    assert_eq!(updated.settings.as_ref().unwrap().1.theme, "af-dark");
    assert_eq!(updated.timer.as_ref().unwrap().0, 4);
    assert_eq!(updated.metrics.as_ref().unwrap().0, 5);
    assert_eq!(updated.metrics.as_ref().unwrap().1.cpu_percent, Some(21));
    assert_eq!(updated.lyrics.as_ref().unwrap().0, 6);
}

#[test]
fn lease_registry_aggregates_ref_counts_and_stops_at_zero() {
    let registry = LeaseRegistry::new();
    assert_eq!(registry.demand.borrow().clone(), BusDemand::default());

    let g1 = registry.register(
        &BTreeSet::from([Topic::Spectrum, Topic::Metrics, Topic::Lyrics]),
        Some(&SubscriptionOptions {
            spectrum_target: Some(spectrum::Target::FollowMedia),
            spectrum_bands: Some(12),
            spectrum_fps: Some(15),
            metrics_gpu: Some(false),
        }),
    );
    let d1 = registry.demand.borrow().clone();
    assert_eq!(d1.metrics_count, 1);
    assert!(!d1.metrics_gpu);
    assert_eq!(d1.lyrics_count, 1);
    assert_eq!(d1.spectrum_demands.len(), 1);
    assert_eq!(d1.spectrum_demands[0].target, spectrum::Target::FollowMedia);
    assert_eq!(d1.spectrum_demands[0].count, 1);
    assert_eq!(d1.spectrum_demands[0].bands, 12);
    assert_eq!(d1.spectrum_demands[0].fps, 15);
    assert!(d1.spectrum_needs_media());

    let g2 = registry.register(
        &BTreeSet::from([Topic::Spectrum, Topic::Metrics]),
        Some(&SubscriptionOptions {
            spectrum_target: Some(spectrum::Target::FollowMedia),
            spectrum_bands: Some(20),
            spectrum_fps: Some(30),
            metrics_gpu: Some(true),
        }),
    );
    let g3 = registry.register(
        &BTreeSet::from([Topic::Spectrum]),
        Some(&SubscriptionOptions {
            spectrum_target: Some(spectrum::Target::SystemDefault),
            spectrum_bands: Some(MIN_BANDS),
            spectrum_fps: Some(10),
            metrics_gpu: None,
        }),
    );
    let d2 = registry.demand.borrow().clone();
    assert_eq!(d2.metrics_count, 2);
    assert!(d2.metrics_gpu);
    assert_eq!(d2.lyrics_count, 1);
    assert_eq!(d2.spectrum_demands.len(), 2);
    assert_eq!(
        d2.spectrum_demands[0],
        SpectrumDemand {
            target: spectrum::Target::SystemDefault,
            bands: MIN_BANDS,
            fps: 10,
            count: 1,
        }
    );
    assert_eq!(
        d2.spectrum_demands[1],
        SpectrumDemand {
            target: spectrum::Target::FollowMedia,
            bands: 20,
            fps: 30,
            count: 2,
        }
    );
    assert!(d2.spectrum_needs_media());

    drop(g2);
    let d3 = registry.demand.borrow().clone();
    assert_eq!(d3.metrics_count, 1);
    assert!(!d3.metrics_gpu);
    assert_eq!(d3.spectrum_demands[1].bands, 12);
    assert_eq!(d3.spectrum_demands[1].fps, 15);
    assert_eq!(d3.spectrum_demands[1].count, 1);

    drop(g1);
    let d4 = registry.demand.borrow().clone();
    assert_eq!(d4.spectrum_demands.len(), 1);
    assert_eq!(
        d4.spectrum_demands[0].target,
        spectrum::Target::SystemDefault
    );
    assert!(!d4.spectrum_needs_media());

    drop(g3);
    assert_eq!(registry.demand.borrow().clone(), BusDemand::default());
}

#[tokio::test]
async fn interleaved_spectrum_does_not_drop_or_block_broadcasts() {
    use af_contract::{PROTOCOL_VERSION, Schema};
    use af_wire::read_frame;

    let hub = Hub::new(
        timer::Snapshot::default(),
        SettingsSummary {
            revision: 1,
            theme: "af".into(),
            plugins_enabled: true,
        },
    );
    let (server_io, mut client_io) = tokio::io::duplex(64 * 1024);
    let server_hub = hub.clone();
    let server_task = tokio::spawn(async move {
        let trace = RequestTrace::new("inst-1", 0, "watch_bus");
        stream_io(server_io, trace, "inst-1", &server_hub).await
    });

    let sub = Subscription {
        protocol_version: PROTOCOL_VERSION,
        protocol_schema: Schema::Schema1,
        request_id: Uuid::new_v4(),
        topics: BTreeSet::from([Topic::Spectrum, Topic::Settings, Topic::Lyrics]),
        after: None,
        options: Some(SubscriptionOptions {
            spectrum_target: Some(spectrum::Target::FollowMedia),
            spectrum_bands: Some(MIN_BANDS),
            spectrum_fps: Some(5),
            metrics_gpu: None,
        }),
    };
    write_frame(&mut client_io, &sub).await.unwrap();

    let first: Response<Event> = timeout(Duration::from_secs(2), read_frame(&mut client_io))
        .await
        .unwrap()
        .unwrap();
    let first_event = first.result.unwrap();
    assert!(first_event.reset);
    assert_eq!(first_event.cursor.sequence, 2);
    assert!(matches!(
        first_event.payload,
        Payload::Settings { revision: 1, .. }
    ));

    let make_snap = |level: f32| spectrum::Snapshot {
        scope: spectrum::Scope::MediaApplication,
        endpoint_id: None,
        sample_rate_hz: 48_000,
        captured_frames: 1024,
        muted: Some(false),
        levels: vec![level; MIN_BANDS],
    };

    // 非目标 SystemDefault 不应误推给 FollowMedia 订阅者。
    hub.publish_spectrum(spectrum::Target::SystemDefault, make_snap(0.9));
    hub.publish_spectrum(spectrum::Target::FollowMedia, make_snap(0.25));
    let spec1: Response<Event> = timeout(Duration::from_secs(2), read_frame(&mut client_io))
        .await
        .unwrap()
        .unwrap();
    let spec1_event = spec1.result.unwrap();
    assert_eq!(spec1_event.cursor.sequence, 2);
    assert!(matches!(
        spec1_event.payload,
        Payload::Spectrum { ref snapshot } if (snapshot.levels[0] - 0.25).abs() < 1e-5
    ));

    // 在 200ms 频谱节流窗口内先推频谱再推广播，验证广播立即到达且不被 <= broadcast_seq 丢弃。
    hub.publish_spectrum(spectrum::Target::FollowMedia, make_snap(0.5));
    hub.publish(
        "inst-1",
        Payload::Settings {
            revision: 2,
            theme: "af-dark".into(),
            plugins_enabled: false,
        },
    );
    hub.publish(
        "inst-1",
        Payload::Lyrics {
            snapshot: lyrics::Snapshot {
                track: None,
                state: lyrics::State::Idle,
            },
            document: None,
        },
    );

    let ev_settings: Response<Event> = timeout(Duration::from_secs(2), read_frame(&mut client_io))
        .await
        .unwrap()
        .unwrap();
    let ev_settings = ev_settings.result.unwrap();
    assert_eq!(ev_settings.cursor.sequence, 3);
    assert!(matches!(
        ev_settings.payload,
        Payload::Settings { revision: 2, .. }
    ));

    let ev_lyrics: Response<Event> = timeout(Duration::from_secs(2), read_frame(&mut client_io))
        .await
        .unwrap()
        .unwrap();
    let ev_lyrics = ev_lyrics.result.unwrap();
    assert_eq!(ev_lyrics.cursor.sequence, 4);
    assert!(matches!(ev_lyrics.payload, Payload::Lyrics { .. }));

    // 节流到期后发送最新频谱帧，携带 broadcast_seq=4 且不递增 hub.sequence。
    let spec2: Response<Event> = timeout(Duration::from_secs(2), read_frame(&mut client_io))
        .await
        .unwrap()
        .unwrap();
    let spec2_event = spec2.result.unwrap();
    assert_eq!(spec2_event.cursor.sequence, 4);
    assert!(matches!(
        spec2_event.payload,
        Payload::Spectrum { ref snapshot } if (snapshot.levels[0] - 0.5).abs() < 1e-5
    ));
    assert_eq!(hub.sequence.load(Ordering::Acquire), 4);

    hub.clear_lyrics();
    assert!(hub.latest_snapshot().lyrics.is_none());
    hub.retain_spectrum_targets(&[spectrum::Target::SystemDefault]);
    {
        let entries = hub.spectrum.borrow();
        assert!(find_spectrum_target(entries.as_slice(), &spectrum::Target::FollowMedia).is_none());
        assert!(
            find_spectrum_target(entries.as_slice(), &spectrum::Target::SystemDefault).is_some()
        );
    }

    drop(client_io);
    let _ = timeout(Duration::from_secs(2), server_task).await;
}

#[test]
fn clear_lyrics_releases_all_previous_documents_after_64_tracks() {
    let hub = Hub::new(
        timer::Snapshot::default(),
        SettingsSummary {
            revision: 0,
            theme: "af".into(),
            plugins_enabled: true,
        },
    );
    let mut weak_events = Vec::with_capacity(64);
    for idx in 0..64 {
        let doc = af_lyrics::Document {
            format: af_lyrics::Format::Lrc,
            content: af_lyrics::Content::Lyrics,
            lines: vec![af_lyrics::Line {
                start_ms: 0,
                end_ms: 1_000,
                text: format!("Line {idx}"),
                translation: None,
                romanization: None,
                words: Vec::new(),
                is_background: false,
            }],
        };
        hub.publish(
            "inst-1",
            Payload::Lyrics {
                snapshot: lyrics::Snapshot {
                    track: None,
                    state: lyrics::State::Available {
                        format: af_lyrics::Format::Lrc,
                        content: af_lyrics::Content::Lyrics,
                        line_count: 1,
                    },
                },
                document: Some(doc),
            },
        );
        let current = hub.lyrics.borrow().clone().expect("lyrics event stored");
        assert!(Arc::strong_count(&current) >= 2);
        weak_events.push(Arc::downgrade(&current));
        drop(current);
        if idx > 0 {
            assert!(weak_events[idx - 1].upgrade().is_none());
        }
    }
    assert!(weak_events[63].upgrade().is_some());
    hub.clear_lyrics();
    assert!(weak_events.iter().all(|weak| weak.upgrade().is_none()));
    assert!(hub.latest_snapshot().lyrics.is_none());
}

#[test]
fn oversized_lyrics_document_degrades_to_none() {
    let hub = Hub::new(
        timer::Snapshot::default(),
        SettingsSummary {
            revision: 0,
            theme: "af".into(),
            plugins_enabled: true,
        },
    );
    let doc = Arc::new(af_lyrics::Document {
        format: af_lyrics::Format::Lrc,
        content: af_lyrics::Content::Lyrics,
        lines: vec![af_lyrics::Line {
            start_ms: 0,
            end_ms: 1_000,
            text: "x".repeat(MAX_BUS_LYRICS_BYTES + 1),
            translation: None,
            romanization: None,
            words: Vec::new(),
            is_background: false,
        }],
    });
    hub.publish_lyrics(
        "inst-1",
        lyrics::Snapshot {
            track: None,
            state: lyrics::State::Available {
                format: af_lyrics::Format::Lrc,
                content: af_lyrics::Content::Lyrics,
                line_count: 1,
            },
        },
        Some(doc),
    );
    let stored = hub.lyrics.borrow().clone().expect("lyrics event stored");
    assert!(matches!(
        stored.payload,
        Payload::Lyrics { document: None, .. }
    ));
}

#[tokio::test]
#[ignore = "requires Windows named pipes and a logged-on user token"]
async fn bus_pipe_delivers_baseline_live_events_and_recovers_lag() {
    use af_client::watch_bus_at;
    use windows::Win32::System::Com::CoCreateGuid;

    let sid = security::current_logon_sid().unwrap();
    // SAFETY: GUID 由 Win32 按值返回，只用于隔离测试端点。
    let base = format!("{}-bus-test-{:?}", af_wire::name(&sid), unsafe {
        CoCreateGuid().unwrap()
    });
    let (server, hub) = Server::start(
        &base,
        &sid,
        "current",
        timer::Snapshot::default(),
        SettingsSummary {
            revision: 1,
            theme: "af".into(),
            plugins_enabled: true,
        },
    )
    .unwrap();

    let all = BTreeSet::from([Topic::Timer, Topic::Settings]);
    let baseline = watch_bus_at(&base, &sid, all.clone(), None, 2, Duration::from_secs(3))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(baseline.len(), 2);
    assert!(baseline[0].reset && baseline[1].reset);
    let cursor = baseline[1].cursor.clone();

    hub.publish(
        "current",
        Payload::Settings {
            revision: 2,
            theme: "af-dark".into(),
            plugins_enabled: true,
        },
    );
    let recovered = watch_bus_at(
        &base,
        &sid,
        BTreeSet::from([Topic::Settings]),
        Some(cursor),
        1,
        Duration::from_secs(3),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(recovered.len(), 1);
    assert!(recovered[0].reset);
    assert!(matches!(
        &recovered[0].payload,
        Payload::Settings {
            revision: 2,
            theme,
            ..
        } if theme == "af-dark"
    ));

    server.stop().await;
}

#[tokio::test]
async fn layout_edit_topic_broadcasts_and_recovers_latest_state() {
    use af_client::watch_bus_at;

    let sid = security::current_logon_sid().unwrap();
    let base = format!(r"\\.\pipe\af-bus-layout-edit-{}", Uuid::new_v4());
    let (server, hub) = Server::start(
        &base,
        &sid,
        "current",
        timer::Snapshot::default(),
        SettingsSummary {
            revision: 1,
            theme: "af".into(),
            plugins_enabled: true,
        },
    )
    .unwrap();

    // 初始无 layout_edit 快照时，订阅不返回伪事件。
    let empty_reset = watch_bus_at(
        &base,
        &sid,
        BTreeSet::from([Topic::LayoutEdit]),
        None,
        1,
        Duration::from_millis(250),
    )
    .await;
    assert!(matches!(
        empty_reset,
        Ok(Err(ref failure)) if failure.code() == ErrorCode::Timeout
    ));

    // 发布两次相同状态：序列号单调递增，保证幂等唤醒已本地退出或重连的宿主。
    let mut sub = hub.subscribe_snapshot();
    hub.publish("current", Payload::LayoutEdit { active: true });
    let ev = tokio::time::timeout(Duration::from_secs(3), sub.receiver.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev.payload, Payload::LayoutEdit { active: true });

    hub.publish("current", Payload::LayoutEdit { active: true });
    let ev2 = tokio::time::timeout(Duration::from_secs(3), sub.receiver.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(ev2.cursor.sequence > ev.cursor.sequence);
    assert_eq!(ev2.payload, Payload::LayoutEdit { active: true });

    // 晚到订阅者通过 reset 收到最新编辑态。
    let late = watch_bus_at(
        &base,
        &sid,
        BTreeSet::from([Topic::LayoutEdit]),
        None,
        1,
        Duration::from_secs(3),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(late.len(), 1);
    assert!(late[0].reset);
    assert_eq!(late[0].payload, Payload::LayoutEdit { active: true });

    server.stop().await;
}

#[tokio::test]
async fn stream_io_accepts_32_spectrum_bands_and_rejects_33() {
    use af_contract::{PROTOCOL_VERSION, Schema};
    use af_wire::read_frame;

    let hub = Hub::new(
        timer::Snapshot::default(),
        SettingsSummary {
            revision: 1,
            theme: "af".into(),
            plugins_enabled: true,
        },
    );
    let levels_32: Vec<f32> = (0..32).map(|idx| idx as f32 / 31.0).collect();
    hub.publish_spectrum(
        spectrum::Target::FollowMedia,
        spectrum::Snapshot {
            scope: spectrum::Scope::MediaApplication,
            endpoint_id: None,
            sample_rate_hz: 48_000,
            captured_frames: 2048,
            muted: Some(false),
            levels: levels_32.clone(),
        },
    );

    let (server_ok, mut client_ok) = tokio::io::duplex(64 * 1024);
    let server_hub = hub.clone();
    let ok_task = tokio::spawn(async move {
        let trace = RequestTrace::new("inst-1", 0, "watch_bus");
        stream_io(server_ok, trace, "inst-1", &server_hub).await
    });
    let ok_id = Uuid::new_v4();
    write_frame(
        &mut client_ok,
        &Subscription {
            protocol_version: PROTOCOL_VERSION,
            protocol_schema: Schema::Schema1,
            request_id: ok_id,
            topics: BTreeSet::from([Topic::Spectrum]),
            after: None,
            options: Some(SubscriptionOptions {
                spectrum_target: Some(spectrum::Target::FollowMedia),
                spectrum_bands: Some(32),
                spectrum_fps: Some(24),
                metrics_gpu: None,
            }),
        },
    )
    .await
    .unwrap();

    let ok_resp: Response<Event> = timeout(Duration::from_secs(2), read_frame(&mut client_ok))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ok_resp.request_id, Some(ok_id));
    let ok_event = ok_resp
        .result
        .expect("spectrum_bands=32 should be accepted");
    match ok_event.payload {
        Payload::Spectrum { snapshot } => {
            assert_eq!(snapshot.levels.len(), 32);
            assert_eq!(snapshot.levels, levels_32);
        }
        other => panic!("expected spectrum payload, got {other:?}"),
    }
    assert_eq!(hub.demand().spectrum_demands.len(), 1);
    assert_eq!(hub.demand().spectrum_demands[0].bands, 32);

    drop(client_ok);
    let _ = timeout(Duration::from_secs(2), ok_task).await;

    let (server_err, mut client_err) = tokio::io::duplex(64 * 1024);
    let server_hub = hub.clone();
    let err_task = tokio::spawn(async move {
        let trace = RequestTrace::new("inst-1", 0, "watch_bus");
        stream_io(server_err, trace, "inst-1", &server_hub).await
    });
    let err_id = Uuid::new_v4();
    write_frame(
        &mut client_err,
        &Subscription {
            protocol_version: PROTOCOL_VERSION,
            protocol_schema: Schema::Schema1,
            request_id: err_id,
            topics: BTreeSet::from([Topic::Spectrum]),
            after: None,
            options: Some(SubscriptionOptions {
                spectrum_target: Some(spectrum::Target::FollowMedia),
                spectrum_bands: Some(33),
                spectrum_fps: Some(24),
                metrics_gpu: None,
            }),
        },
    )
    .await
    .unwrap();

    let err_resp: Response<Event> = timeout(Duration::from_secs(2), read_frame(&mut client_err))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(err_resp.request_id, Some(err_id));
    let failure = err_resp
        .result
        .expect_err("spectrum_bands=33 should be rejected");
    assert!(matches!(failure, Failure::Contract(_)));
    assert_eq!(failure.code(), ErrorCode::InvalidRequest);
    assert_eq!(failure.code().as_str(), "AF-IPC-002");

    drop(client_err);
    let _ = timeout(Duration::from_secs(2), err_task).await;
}
