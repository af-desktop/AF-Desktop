use af_taskbar::{
    edit::{Change, Edit},
    *,
};
use std::collections::BTreeMap;

fn probe() -> Probe {
    Probe {
        identity: Identity {
            hwnd: 1,
            generation: 1,
            dpi: 96,
            length_px: 1000,
            thickness_px: 48,
            vertical: false,
        },
        at_ms: 0,
        occupied: vec![],
        anchors: BTreeMap::new(),
        anchor_spans: BTreeMap::new(),
        alignment: None,
    }
}

#[test]
fn movement_retargets_from_the_painted_frame_and_snaps_unsafe_transitions() {
    let mut first = solve(&probe(), &synthetic_islands()).unwrap();
    first.islands.retain(|p| p.id == "main");
    let mut target = first.clone();
    target.islands[0].span = Span {
        start: 400,
        end: 640,
    };
    let painted = animate_layout(&first, &target, 0.25);
    assert!(painted.islands[0].span.start > first.islands[0].span.start);
    assert!(painted.islands[0].span.start < target.islands[0].span.start);
    let mut reverse = target.clone();
    reverse.islands[0].span = Span {
        start: 100,
        end: 340,
    };
    assert_eq!(
        animate_layout(&painted, &reverse, 0.0).islands[0].span,
        painted.islands[0].span
    );
    assert_eq!(animate_layout(&painted, &reverse, 1.0), reverse);
    let mut blocked = reverse.clone();
    blocked.islands[0].span = Span {
        start: 720,
        end: 960,
    };
    blocked.islands[0].safe = Span {
        start: 700,
        end: 1000,
    };
    assert_eq!(animate_layout(&painted, &blocked, 0.1), blocked);
    let mut shrink = reverse.clone();
    shrink.islands[0].span.end = 200;
    assert_eq!(animate_layout(&painted, &shrink, 0.0), shrink);
    let mut other = first.islands[0].clone();
    other.id = "other".into();
    other.span = Span {
        start: 200,
        end: 280,
    };
    first.islands[0].span = Span { start: 0, end: 80 };
    first.islands.push(other);
    let mut swapped = first.clone();
    swapped.islands[0].span = Span {
        start: 220,
        end: 300,
    };
    swapped.islands[1].span = Span {
        start: 20,
        end: 100,
    };
    assert_eq!(animate_layout(&first, &swapped, 0.2), swapped);
}

#[test]
fn fragmented_layout_widths_and_invalid_inputs() {
    assert_eq!(alignment(Some(1), Some(0), 1000), Alignment::Centered);
    assert_eq!(alignment(None, Some(20), 1000), Alignment::Left);
    let mut p = probe();
    p.occupied = vec![
        Span {
            start: -10,
            end: 100,
        },
        Span {
            start: 300,
            end: 500,
        },
        Span {
            start: 450,
            end: 600,
        },
    ];
    assert_eq!(
        safe_segments(1000, &p.occupied),
        vec![
            Span {
                start: 100,
                end: 300
            },
            Span {
                start: 600,
                end: 1000
            }
        ]
    );
    let mut islands = synthetic_islands();
    let layout = solve(&p, &islands).unwrap();
    assert_eq!(layout.islands.len(), 3);
    assert!(layout.islands.iter().all(|i| i.safe.contains(i.span)));
    islands[0].width = Width::Rigid;
    assert_eq!(
        solve(&p, &islands)
            .unwrap()
            .islands
            .iter()
            .find(|i| i.id == "main")
            .unwrap()
            .span
            .len(),
        240
    );
    p.occupied = vec![Span {
        start: 180,
        end: 1000,
    }];
    islands[0].width = Width::Fixed;
    let layout = solve(&p, &islands).unwrap();
    assert_eq!(layout.hidden, vec!["metrics"]);
    assert_eq!(
        layout.islands.iter().map(|i| i.span.len()).sum::<i32>(),
        180
    );
    islands[0].width = Width::Stretch;
    p.occupied.clear();
    assert_eq!(
        solve(&p, &islands)
            .unwrap()
            .islands
            .iter()
            .map(|i| i.span.len())
            .sum::<i32>(),
        1000
    );
    let mut extreme = probe();
    let mut island = islands[0].clone();
    island.width = Width::Rigid;
    for (anchor, offset, expected) in [(i32::MIN, -200.0, 0), (i32::MAX, 200.0, 760)] {
        extreme.anchors.insert(island.anchor, anchor);
        island.offset_dip = offset;
        let layout = solve(&extreme, std::slice::from_ref(&island)).unwrap();
        assert_eq!(layout.islands[0].span.start, expected);
    }
    islands[1].id = islands[0].id.clone();
    assert!(solve(&p, &islands).is_err());
    p.identity.length_px = -1;
    assert!(solve(&p, &synthetic_islands()).is_err());
}

#[test]
fn samples_failures_stale_identity_and_vertical_dpi() {
    let mut p = probe();
    let islands = synthetic_islands();
    let mut gate = Acceptance::default();
    p.occupied = vec![Span {
        start: 200,
        end: 1000,
    }];
    let first = gate.update(&p.identity, &p, &islands).unwrap().unwrap();
    p.occupied.clear();
    p.at_ms = 10;
    let waiting = gate.update(&p.identity, &p, &islands).unwrap().unwrap();
    assert!(waiting.islands.iter().any(|i| {
        i.id == "main"
            && i.span.len()
                == first
                    .islands
                    .iter()
                    .find(|i| i.id == "main")
                    .unwrap()
                    .span
                    .len()
    }));
    p.at_ms = 209;
    assert_eq!(
        gate.update(&p.identity, &p, &islands).unwrap().unwrap(),
        waiting
    );
    p.at_ms = 210;
    assert_eq!(
        gate.update(&p.identity, &p, &islands)
            .unwrap()
            .unwrap()
            .islands
            .len(),
        3
    );
    assert!(gate.failure(&p.identity, 1211).is_none());
    assert!(gate.failure(&p.identity, 211).is_some());
    let mut identity = p.identity.clone();
    identity.generation += 1;
    assert!(gate.update(&identity, &p, &islands).unwrap().is_none());
    assert!(gate.failure(&identity, 211).is_none());
    p.identity = identity;
    p.identity.dpi = 144;
    p.identity.vertical = true;
    p.at_ms = 500;
    let vertical = solve(&p, &islands).unwrap();
    assert_eq!(
        vertical
            .islands
            .iter()
            .find(|i| i.id == "main")
            .unwrap()
            .span
            .len(),
        360
    );
}

#[test]
fn editing_is_atomic_and_animation_cannot_cross_occupied_space() {
    let p = probe();
    let islands = synthetic_islands();
    let mut edit = Edit::new(p.identity.clone(), &islands);
    edit.preview(Change::Merge {
        id: "clock".into(),
        index: 1,
    })
    .unwrap();
    let merged = edit.commit(&p).unwrap();
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].members, vec!["media", "clock", "lyrics"]);
    let mut edit = Edit::new(p.identity.clone(), &merged);
    edit.preview(Change::Detach {
        member: "clock".into(),
        id: "clock".into(),
        offset_dip: 700.0,
    })
    .unwrap();
    assert_eq!(edit.commit(&p).unwrap().len(), 3);
    let edit = Edit::new(p.identity.clone(), &islands);
    drop(edit);
    assert_eq!(islands, synthetic_islands());
    let edit = Edit::new(p.identity.clone(), &islands);
    let mut changed = p.clone();
    changed.identity.generation += 1;
    assert!(edit.commit(&changed).is_err());
    let mut crowded = p.clone();
    crowded.occupied = vec![Span {
        start: 180,
        end: 1000,
    }];
    let mut edit = Edit::new(crowded.identity.clone(), &islands);
    edit.preview(Change::Move {
        id: "main".into(),
        anchor: Anchor::Start,
        offset_dip: 0.0,
    })
    .unwrap();
    assert!(edit.commit(&crowded).is_ok());
    let from = Span { start: 0, end: 100 };
    let to = Span {
        start: 400,
        end: 500,
    };
    assert_eq!(
        animate(
            from,
            to,
            Span {
                start: 400,
                end: 600
            },
            0.1
        ),
        to
    );
    for n in 0..100 {
        assert!(Span { start: 0, end: 600 }.contains(animate(
            from,
            to,
            Span { start: 0, end: 600 },
            f64::from(n) / 100.0
        )));
    }
    assert_eq!(
        animate(
            from,
            Span { start: 0, end: 50 },
            Span { start: 0, end: 600 },
            0.1
        ),
        Span { start: 0, end: 50 }
    );
}

#[test]
fn edge_align_end_keeps_right_edge_stable_and_orders_by_requested_start() {
    let mut p = probe();
    p.anchors.insert(Anchor::Tray, 800);
    let mut island = Island {
        id: "main".into(),
        main: true,
        anchor: Anchor::Tray,
        offset_dip: 0.0,
        edge_align: EdgeAlign::End,
        min_dip: 80.0,
        preferred_dip: 220.0,
        width: Width::Fixed,
        weight: 1,
        priority: 10,
        members: vec!["media".into()],
    };
    for pref in [220.0, 340.0, 480.0, 260.0] {
        island.preferred_dip = pref;
        let layout = solve(&p, std::slice::from_ref(&island)).unwrap();
        let span = layout.islands[0].span;
        let expected_len = pref as i32;
        assert_eq!(span.end, 800);
        assert_eq!(span.start, 800 - expected_len);
        assert_eq!(span.len(), expected_len);
    }

    // 贴 segment.end 夹取时右边界同样零漂移。
    p.occupied = vec![
        Span { start: 0, end: 100 },
        Span {
            start: 900,
            end: 1000,
        },
    ];
    p.anchors.insert(Anchor::Tray, 950);
    for pref in [220.0, 340.0, 480.0, 260.0] {
        island.preferred_dip = pref;
        let layout = solve(&p, std::slice::from_ref(&island)).unwrap();
        let span = layout.islands[0].span;
        let expected_len = pref as i32;
        assert_eq!(span.end, 900);
        assert_eq!(span.start, 900 - expected_len);
        assert_eq!(span.len(), expected_len);
    }

    // 同安全段内按 requested_start 排序，避免 End 岛与 Start 岛位置交叉。
    let mut cross_p = probe();
    cross_p.anchors.insert(Anchor::Tray, 500);
    cross_p.anchors.insert(Anchor::Start, 450);
    let end_island = Island {
        id: "main".into(),
        main: true,
        anchor: Anchor::Tray,
        offset_dip: 0.0,
        edge_align: EdgeAlign::End,
        min_dip: 80.0,
        preferred_dip: 200.0,
        width: Width::Fixed,
        weight: 1,
        priority: 10,
        members: vec!["media".into()],
    };
    let start_island = Island {
        id: "clock".into(),
        main: false,
        anchor: Anchor::Start,
        offset_dip: 0.0,
        edge_align: EdgeAlign::Start,
        min_dip: 60.0,
        preferred_dip: 100.0,
        width: Width::Fixed,
        weight: 1,
        priority: 5,
        members: vec!["clock".into()],
    };
    let layout = solve(&cross_p, &[end_island, start_island]).unwrap();
    let main_span = layout.islands.iter().find(|i| i.id == "main").unwrap().span;
    let clock_span = layout
        .islands
        .iter()
        .find(|i| i.id == "clock")
        .unwrap()
        .span;
    assert_eq!(
        main_span,
        Span {
            start: 300,
            end: 500
        }
    );
    assert_eq!(
        clock_span,
        Span {
            start: 500,
            end: 600
        }
    );
}

#[test]
fn edge_align_center_expands_symmetrically() {
    let mut p = probe();
    p.anchors.insert(Anchor::Buttons, 500);
    let mut island = Island {
        id: "main".into(),
        main: true,
        anchor: Anchor::Buttons,
        offset_dip: 0.0,
        edge_align: EdgeAlign::Center,
        min_dip: 80.0,
        preferred_dip: 200.0,
        width: Width::Fixed,
        weight: 1,
        priority: 10,
        members: vec!["media".into()],
    };
    for pref in [200.0, 320.0, 480.0, 260.0] {
        island.preferred_dip = pref;
        let span = solve(&p, std::slice::from_ref(&island)).unwrap().islands[0].span;
        let expected_len = pref as i32;
        assert_eq!(span.len(), expected_len);
        assert_eq!(span.start, 500 - expected_len / 2);
        assert_eq!(span.start + span.end, 1000);
    }
    island.preferred_dip = 201.0;
    let odd = solve(&p, std::slice::from_ref(&island)).unwrap().islands[0].span;
    assert_eq!(
        odd,
        Span {
            start: 400,
            end: 601
        }
    );
}

#[test]
fn content_expansion_bypasses_debounce_while_obstacle_retreat_still_debounces() {
    let safe_probe = |at_ms: u64, safe_start: i32, safe_end: i32| Probe {
        identity: Identity {
            hwnd: 1,
            generation: 1,
            dpi: 96,
            length_px: 1000,
            thickness_px: 48,
            vertical: false,
        },
        at_ms,
        occupied: vec![
            Span {
                start: 0,
                end: safe_start,
            },
            Span {
                start: safe_end,
                end: 1000,
            },
        ],
        anchors: BTreeMap::from([(Anchor::Start, safe_start), (Anchor::Tray, safe_end)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let mut island = Island {
        id: "main".into(),
        main: true,
        anchor: Anchor::Start,
        offset_dip: 0.0,
        edge_align: EdgeAlign::Start,
        min_dip: 80.0,
        preferred_dip: 220.0,
        width: Width::Fixed,
        weight: 1,
        priority: 10,
        members: vec!["media".into()],
    };
    let id = safe_probe(0, 100, 800).identity;
    let mut gate = Acceptance::default();

    // 初始 [100, 320]。
    let init = gate
        .update(&id, &safe_probe(0, 100, 800), std::slice::from_ref(&island))
        .unwrap()
        .unwrap();
    assert_eq!(
        init.islands[0].span,
        Span {
            start: 100,
            end: 320
        }
    );

    // 同安全段内 preferred_dip 增大：0ms 立即放行。
    island.preferred_dip = 340.0;
    let immediate = gate
        .update(
            &id,
            &safe_probe(10, 100, 800),
            std::slice::from_ref(&island),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        immediate.islands[0].span,
        Span {
            start: 100,
            end: 440
        }
    );

    // 远端 4px 安全段波动且扩张量不超过 preferred_dip 增量：不阻断内容扩张。
    island.preferred_dip = 380.0;
    let jitter = gate
        .update(
            &id,
            &safe_probe(20, 100, 804),
            std::slice::from_ref(&island),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        jitter.islands[0].span,
        Span {
            start: 100,
            end: 480
        }
    );

    // 遇障收缩：立即落位。
    let shrunk = gate
        .update(
            &id,
            &safe_probe(30, 100, 300),
            std::slice::from_ref(&island),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        shrunk.islands[0].span,
        Span {
            start: 100,
            end: 300
        }
    );

    // 障碍退让（preferred_dip 未增大）：严格保持 200ms 防抖。
    let retreat_wait = gate
        .update(
            &id,
            &safe_probe(40, 100, 800),
            std::slice::from_ref(&island),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        retreat_wait.islands[0].span,
        Span {
            start: 100,
            end: 300
        }
    );
    let retreat_hold = gate
        .update(
            &id,
            &safe_probe(239, 100, 800),
            std::slice::from_ref(&island),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        retreat_hold.islands[0].span,
        Span {
            start: 100,
            end: 300
        }
    );
    let retreat_done = gate
        .update(
            &id,
            &safe_probe(240, 100, 800),
            std::slice::from_ref(&island),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        retreat_done.islands[0].span,
        Span {
            start: 100,
            end: 480
        }
    );

    // 障碍退让 + 同步增大 preferred_dip 超出旧安全段：全程严格防抖，防止后续帧误放行。
    let mut combo_gate = Acceptance::default();
    island.preferred_dip = 200.0;
    let combo_init = combo_gate
        .update(&id, &safe_probe(0, 100, 300), std::slice::from_ref(&island))
        .unwrap()
        .unwrap();
    assert_eq!(
        combo_init.islands[0].span,
        Span {
            start: 100,
            end: 300
        }
    );
    island.preferred_dip = 400.0;
    for at_ms in [10, 50, 209] {
        let held = combo_gate
            .update(
                &id,
                &safe_probe(at_ms, 100, 800),
                std::slice::from_ref(&island),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            held.islands[0].span,
            Span {
                start: 100,
                end: 300
            },
            "expected debounce hold at {at_ms}ms"
        );
    }
    let combo_done = combo_gate
        .update(
            &id,
            &safe_probe(210, 100, 800),
            std::slice::from_ref(&island),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        combo_done.islands[0].span,
        Span {
            start: 100,
            end: 500
        }
    );
}

#[test]
fn legacy_json_defaults_edge_align_and_anchor_spans() {
    let island_json = r#"{
        "id": "main",
        "main": true,
        "anchor": "start",
        "offset_dip": 0.0,
        "min_dip": 80.0,
        "preferred_dip": 220.0,
        "width": "fixed",
        "weight": 1,
        "priority": 10,
        "members": ["media"]
    }"#;
    let island: Island = serde_json::from_str(island_json).unwrap();
    assert_eq!(island.edge_align, EdgeAlign::Start);

    let probe_json = r#"{
        "identity": {
            "hwnd": 1,
            "generation": 1,
            "dpi": 96,
            "length_px": 1920,
            "thickness_px": 48,
            "vertical": false
        },
        "at_ms": 0,
        "occupied": [],
        "anchors": { "start": 0 }
    }"#;
    let probe: Probe = serde_json::from_str(probe_json).unwrap();
    assert!(probe.anchor_spans.is_empty());
    assert_eq!(probe.anchor_span(Anchor::Tray), None);

    assert_eq!(PlacementMode::default(), PlacementMode::Auto);
    assert_eq!(
        serde_json::to_string(&PlacementMode::CenterAdjacent).unwrap(),
        r#""center_adjacent""#
    );
}
