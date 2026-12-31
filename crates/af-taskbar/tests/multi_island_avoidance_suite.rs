//! 多岛避障、挤压退让、极限窄槽降级隐藏、多屏高 DPI 缩放与宿主切换集成测试套件。
#![forbid(unsafe_code)]

use af_taskbar::{
    Acceptance, Alignment, Anchor, EdgeAlign, Identity, Island, Layout, Probe, Span, Width,
    animate_layout, solve,
};
use std::collections::BTreeMap;

fn spans_overlap(a: Span, b: Span) -> bool {
    a.start < b.end && b.start < a.end
}

fn find_span(layout: &Layout, id: &str) -> Span {
    layout
        .islands
        .iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("expected visible island `{id}`, got layout: {layout:?}"))
        .span
}

/// 核验通用布局几何不变式：非空、包含于安全段、零障碍侵入、岛间零重叠。
fn assert_layout_invariants(layout: &Layout, probe: &Probe) {
    assert_eq!(layout.identity, probe.identity);

    for (idx, seg) in layout.safe.iter().enumerate() {
        assert!(!seg.is_empty(), "safe segment #{idx} must not be empty");
        assert!(
            seg.start >= 0 && seg.end <= probe.identity.length_px,
            "safe segment {seg:?} out of host bounds 0..={}",
            probe.identity.length_px
        );
        if let Some(next_seg) = layout.safe.get(idx + 1) {
            assert!(
                seg.end <= next_seg.start,
                "safe segments must be sorted and disjoint: {seg:?} vs {next_seg:?}"
            );
        }
    }

    for p in &layout.islands {
        assert!(
            !p.span.is_empty(),
            "visible island `{}` must have positive length: {:?}",
            p.id,
            p.span
        );
        assert!(
            layout.safe.contains(&p.safe),
            "island `{}` safe segment {:?} missing from layout.safe {:?}",
            p.id,
            p.safe,
            layout.safe
        );
        assert!(
            p.safe.contains(p.span),
            "island `{}` span {:?} must stay inside its safe segment {:?}",
            p.id,
            p.span,
            p.safe
        );
        assert!(
            !layout.hidden.contains(&p.id),
            "visible island `{}` must not also appear in hidden list",
            p.id
        );
        for occ in &probe.occupied {
            let clamped = Span {
                start: occ.start.clamp(0, probe.identity.length_px),
                end: occ.end.clamp(0, probe.identity.length_px),
            };
            if !clamped.is_empty() {
                assert!(
                    !spans_overlap(p.span, clamped),
                    "island `{}` span {:?} overlaps obstacle {:?}",
                    p.id,
                    p.span,
                    clamped
                );
            }
        }
    }

    for (i, a) in layout.islands.iter().enumerate() {
        for b in &layout.islands[i + 1..] {
            assert!(
                !spans_overlap(a.span, b.span),
                "islands `{}` ({:?}) and `{}` ({:?}) overlap",
                a.id,
                a.span,
                b.id,
                b.span
            );
        }
    }
}

fn assert_no_pairwise_overlap(layout: &Layout) {
    for (i, a) in layout.islands.iter().enumerate() {
        assert!(!a.span.is_empty());
        assert!(a.safe.contains(a.span));
        for b in &layout.islands[i + 1..] {
            assert!(
                !spans_overlap(a.span, b.span),
                "animated islands `{}` ({:?}) and `{}` ({:?}) overlap",
                a.id,
                a.span,
                b.id,
                b.span
            );
        }
    }
}

#[test]
fn centered_taskbar_obstacle_avoidance() {
    let identity = Identity {
        hwnd: 101,
        generation: 1,
        dpi: 96,
        length_px: 1920,
        thickness_px: 48,
        vertical: false,
    };

    let widgets = Span { start: 0, end: 160 };
    let tray = Span {
        start: 1720,
        end: 1920,
    };

    let build_probe = |at_ms: u64, buttons: Span| Probe {
        identity: identity.clone(),
        at_ms,
        occupied: vec![widgets, buttons, tray],
        anchors: BTreeMap::from([
            (Anchor::Start, 0),
            (Anchor::Widgets, widgets.end),
            (Anchor::Buttons, (buttons.start + buttons.end) / 2),
            (Anchor::Tray, tray.start),
        ]),
        anchor_spans: BTreeMap::from([
            (Anchor::Widgets, widgets),
            (Anchor::Buttons, buttons),
            (Anchor::Tray, tray),
        ]),
        alignment: Some(Alignment::Centered),
    };

    // 主岛贴靠居中按钮区左侧外沿；timer 贴靠居中按钮区右侧外沿；metrics 贴靠左侧小组件右侧外沿。
    let islands = [
        Island {
            id: "main".into(),
            main: true,
            anchor: Anchor::Buttons,
            offset_dip: -20.0,
            edge_align: EdgeAlign::End,
            min_dip: 240.0,
            preferred_dip: 260.0,
            width: Width::Fixed,
            weight: 1,
            priority: 10,
            members: vec!["media".into(), "cover".into()],
        },
        Island {
            id: "timer".into(),
            main: false,
            anchor: Anchor::Buttons,
            offset_dip: 20.0,
            edge_align: EdgeAlign::Start,
            min_dip: 120.0,
            preferred_dip: 160.0,
            width: Width::Fixed,
            weight: 1,
            priority: 8,
            members: vec!["timer".into()],
        },
        Island {
            id: "metrics".into(),
            main: false,
            anchor: Anchor::Widgets,
            offset_dip: 0.0,
            edge_align: EdgeAlign::Start,
            min_dip: 160.0,
            preferred_dip: 180.0,
            width: Width::Fixed,
            weight: 1,
            priority: 5,
            members: vec!["metrics".into()],
        },
    ];

    // 阶段 1：居中按钮区 [760, 1160]，左右安全段分别为 [160, 760] (600px) 与 [1160, 1720] (560px)。
    let p1 = build_probe(
        0,
        Span {
            start: 760,
            end: 1160,
        },
    );
    let l1 = solve(&p1, &islands).expect("stage 1 centered solve must succeed");
    assert_layout_invariants(&l1, &p1);
    assert!(l1.hidden.is_empty());
    assert_eq!(
        find_span(&l1, "metrics"),
        Span {
            start: 160,
            end: 340
        }
    );
    assert_eq!(
        find_span(&l1, "main"),
        Span {
            start: 500,
            end: 760
        }
    );
    assert_eq!(
        find_span(&l1, "timer"),
        Span {
            start: 1160,
            end: 1320
        }
    );

    // 阶段 2：图标增多至 [620, 1300]，左右安全段 [160, 620] (460px) 与 [1300, 1720] (420px)，空间充足仍保持 preferred_dip。
    let p2 = build_probe(
        100,
        Span {
            start: 620,
            end: 1300,
        },
    );
    let l2 = solve(&p2, &islands).expect("stage 2 centered solve must succeed");
    assert_layout_invariants(&l2, &p2);
    assert!(l2.hidden.is_empty());
    assert_eq!(
        find_span(&l2, "metrics"),
        Span {
            start: 160,
            end: 340
        }
    );
    assert_eq!(
        find_span(&l2, "main"),
        Span {
            start: 360,
            end: 620
        }
    );
    assert_eq!(
        find_span(&l2, "timer"),
        Span {
            start: 1300,
            end: 1460
        }
    );

    // 阶段 3：图标继续增多至 [540, 1380]，左侧安全段 [160, 540] (380px) 放入主岛后仅剩 140px < metrics.min_dip (160px)，
    // metrics 自动迁移至右侧安全段 [1380, 1720] (340px)，所有岛仍保持 preferred_dip 且紧贴障碍外部、零重叠。
    let p3 = build_probe(
        200,
        Span {
            start: 540,
            end: 1380,
        },
    );
    let l3 = solve(&p3, &islands).expect("stage 3 centered solve must succeed");
    assert_layout_invariants(&l3, &p3);
    assert!(l3.hidden.is_empty());
    assert_eq!(
        find_span(&l3, "main"),
        Span {
            start: 280,
            end: 540
        }
    );
    assert_eq!(
        find_span(&l3, "metrics"),
        Span {
            start: 1380,
            end: 1560
        }
    );
    assert_eq!(
        find_span(&l3, "timer"),
        Span {
            start: 1560,
            end: 1720
        }
    );

    // 补充验证：当左侧整体被挤到 < main.min_dip (240px) 且右侧充足时，主岛自身自动迁移至右侧安全段；
    // 当两侧均不足容纳时，对应岛自动让位进入 hidden 而不压住任何系统图标。
    let p_migrate_main = build_probe(
        300,
        Span {
            start: 380,
            end: 1180,
        },
    );
    let l_migrate_main =
        solve(&p_migrate_main, &islands).expect("main migration solve must succeed");
    assert_layout_invariants(&l_migrate_main, &p_migrate_main);
    assert_eq!(
        find_span(&l_migrate_main, "main").start,
        1180,
        "main must migrate to right safe segment [1180, 1720] when left [160, 380] < 240px"
    );

    let p_yield = build_probe(
        400,
        Span {
            start: 300,
            end: 1500,
        },
    );
    let l_yield = solve(&p_yield, &islands).expect("extreme centered squeeze must succeed");
    assert_layout_invariants(&l_yield, &p_yield);
    assert_eq!(
        l_yield.hidden,
        vec!["main".to_string(), "metrics".to_string()]
    );
    assert_eq!(
        find_span(&l_yield, "timer"),
        Span {
            start: 1500,
            end: 1660
        }
    );
}

#[test]
fn left_right_squeeze_and_yield() {
    let identity = Identity {
        hwnd: 102,
        generation: 1,
        dpi: 96,
        length_px: 1920,
        thickness_px: 48,
        vertical: false,
    };

    let slot_probe = |at_ms: u64, safe_start: i32, safe_end: i32| Probe {
        identity: identity.clone(),
        at_ms,
        occupied: vec![
            Span {
                start: 0,
                end: safe_start,
            },
            Span {
                start: safe_end,
                end: 1920,
            },
        ],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, safe_end)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };

    let islands = [
        Island {
            id: "main".into(),
            main: true,
            anchor: Anchor::Start,
            offset_dip: 100.0,
            edge_align: EdgeAlign::Start,
            min_dip: 140.0,
            preferred_dip: 460.0,
            width: Width::Fixed,
            weight: 1,
            priority: 10,
            members: vec!["media".into()],
        },
        Island {
            id: "lyrics".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 600.0,
            edge_align: EdgeAlign::Start,
            min_dip: 80.0,
            preferred_dip: 240.0,
            width: Width::Stretch,
            weight: 1,
            priority: 5,
            members: vec!["lyrics".into()],
        },
    ];

    // 1) 宽单槽 [100, 1500] (1400px)：Fixed 达到 preferred (460px)，Stretch 吸收剩余空间 (940px)。
    let wide_probe = slot_probe(0, 100, 1500);
    let wide = solve(&wide_probe, &islands).expect("wide slot solve must succeed");
    assert_layout_invariants(&wide, &wide_probe);
    assert!(wide.hidden.is_empty());
    assert_eq!(find_span(&wide, "main").len(), 460);
    assert_eq!(find_span(&wide, "lyrics").len(), 940);

    // 2) 中度挤压 [400, 900] (500px)：Stretch 先让出全部额外空间至 min_dip (80px)，Fixed 收缩至 420px (>= min_dip 140px)。
    let mid_probe = slot_probe(10, 400, 900);
    let mid = solve(&mid_probe, &islands).expect("medium squeeze solve must succeed");
    assert_layout_invariants(&mid, &mid_probe);
    assert!(mid.hidden.is_empty());
    assert_eq!(
        find_span(&mid, "main"),
        Span {
            start: 400,
            end: 820
        }
    );
    assert_eq!(
        find_span(&mid, "lyrics"),
        Span {
            start: 820,
            end: 900
        }
    );

    // 3) 重度挤压 [520, 740] (220px)：Fixed 收缩到底线 min_dip (140px)，Stretch 保持底线 min_dip (80px)。
    let tight_probe = slot_probe(20, 520, 740);
    let tight = solve(&tight_probe, &islands).expect("tight squeeze solve must succeed");
    assert_layout_invariants(&tight, &tight_probe);
    assert!(tight.hidden.is_empty());
    assert_eq!(
        find_span(&tight, "main"),
        Span {
            start: 520,
            end: 660
        }
    );
    assert_eq!(
        find_span(&tight, "lyrics"),
        Span {
            start: 660,
            end: 740
        }
    );

    // 4) Acceptance 防抖恢复：[520, 740] -> [100, 1500]
    let mut gate = Acceptance::default();
    let baseline = gate
        .update(&identity, &slot_probe(0, 520, 740), &islands)
        .expect("baseline update ok")
        .expect("baseline layout accepted");
    assert_eq!(find_span(&baseline, "main").len(), 140);
    assert_eq!(find_span(&baseline, "lyrics").len(), 80);

    // t=50ms 首次观测到撤压扩张（距首次扩张 0ms < 200ms）：宽度必须钳制在旧值，不闪烁跳宽。
    let p_50 = slot_probe(50, 100, 1500);
    let at_50 = gate
        .update(&identity, &p_50, &islands)
        .expect("t=50ms update ok")
        .expect("t=50ms layout accepted");
    assert_layout_invariants(&at_50, &p_50);
    assert_eq!(find_span(&at_50, "main").len(), 140);
    assert_eq!(find_span(&at_50, "lyrics").len(), 80);

    // t=199ms（距 t=50ms 仅 149ms < 200ms）与 t=249ms（距 t=50ms 仅 199ms < 200ms）：持续被防抖钳制。
    for t in [199_u64, 249_u64] {
        let p_pending = slot_probe(t, 100, 1500);
        let held = gate
            .update(&identity, &p_pending, &islands)
            .expect("pending update ok")
            .expect("pending layout accepted");
        assert_layout_invariants(&held, &p_pending);
        assert_eq!(
            find_span(&held, "main").len(),
            140,
            "main must remain clamped at t={t}ms"
        );
        assert_eq!(
            find_span(&held, "lyrics").len(),
            80,
            "lyrics must remain clamped at t={t}ms"
        );
    }

    // t=250ms（距首次扩张 t=50ms 满 200ms）：确认放行，Fixed 恢复 preferred_dip (460px)，Stretch 恢复填充空间。
    let p_250 = slot_probe(250, 100, 1500);
    let recovered = gate
        .update(&identity, &p_250, &islands)
        .expect("t=250ms update ok")
        .expect("t=250ms layout accepted");
    assert_layout_invariants(&recovered, &p_250);
    assert!(recovered.hidden.is_empty());
    assert_eq!(
        find_span(&recovered, "main"),
        Span {
            start: 100,
            end: 560
        }
    );
    assert_eq!(
        find_span(&recovered, "lyrics"),
        Span {
            start: 560,
            end: 1500
        }
    );
}

#[test]
fn multi_island_mutual_avoidance_no_overlap() {
    let identity = Identity {
        hwnd: 103,
        generation: 1,
        dpi: 96,
        length_px: 1920,
        thickness_px: 48,
        vertical: false,
    };

    // 刻意令 main 的数值 priority (1) 低于其余非主岛，以证明分配顺序严格遵循 main 优先 → priority 降序。
    let overlapping_request_islands = [
        Island {
            id: "main".into(),
            main: true,
            anchor: Anchor::Start,
            offset_dip: 0.0,
            edge_align: EdgeAlign::Start,
            min_dip: 100.0,
            preferred_dip: 140.0,
            width: Width::Fixed,
            weight: 1,
            priority: 1,
            members: vec!["media".into()],
        },
        Island {
            id: "timer".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 0.0,
            edge_align: EdgeAlign::Start,
            min_dip: 80.0,
            preferred_dip: 110.0,
            width: Width::Fixed,
            weight: 1,
            priority: 9,
            members: vec!["timer".into()],
        },
        Island {
            id: "metrics".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 0.0,
            edge_align: EdgeAlign::Start,
            min_dip: 80.0,
            preferred_dip: 120.0,
            width: Width::Fixed,
            weight: 1,
            priority: 6,
            members: vec!["metrics".into()],
        },
        Island {
            id: "lyrics".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 0.0,
            edge_align: EdgeAlign::Start,
            min_dip: 80.0,
            preferred_dip: 130.0,
            width: Width::Fixed,
            weight: 1,
            priority: 3,
            members: vec!["lyrics".into()],
        },
    ];

    // 场景 A：4 岛挤在同一安全段 [100, 900] 且请求偏移全部为 0.0，输出两两严格不重叠且全在安全段内。
    let same_slot_probe = Probe {
        identity: identity.clone(),
        at_ms: 0,
        occupied: vec![
            Span { start: 0, end: 100 },
            Span {
                start: 900,
                end: 1920,
            },
        ],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 900)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let same_slot_layout =
        solve(&same_slot_probe, &overlapping_request_islands).expect("same slot 4-island solve ok");
    assert_layout_invariants(&same_slot_layout, &same_slot_probe);
    assert!(same_slot_layout.hidden.is_empty());
    assert_eq!(same_slot_layout.islands.len(), 4);

    // 场景 B：4 个宽度 150px 的安全段（任两岛 min_dip 之和 >= 160px > 150px，每段至多容 1 岛），
    // 全部请求 x=0 时必须严格按 main → timer(9) → metrics(6) → lyrics(3) 依次分配近端安全段。
    let split_probe = Probe {
        identity: identity.clone(),
        at_ms: 10,
        occupied: vec![
            Span { start: 0, end: 100 },
            Span {
                start: 250,
                end: 350,
            },
            Span {
                start: 500,
                end: 600,
            },
            Span {
                start: 750,
                end: 850,
            },
            Span {
                start: 1000,
                end: 1920,
            },
        ],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 1000)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let split_layout =
        solve(&split_probe, &overlapping_request_islands).expect("split segments solve ok");
    assert_layout_invariants(&split_layout, &split_probe);
    assert!(split_layout.hidden.is_empty());
    assert_eq!(
        find_span(&split_layout, "main"),
        Span {
            start: 100,
            end: 240
        }
    );
    assert_eq!(
        find_span(&split_layout, "timer"),
        Span {
            start: 350,
            end: 460
        }
    );
    assert_eq!(
        find_span(&split_layout, "metrics"),
        Span {
            start: 600,
            end: 720
        }
    );
    assert_eq!(
        find_span(&split_layout, "lyrics"),
        Span {
            start: 850,
            end: 980
        }
    );

    // 场景 C：Acceptance 延迟扩张防冲突——lyrics 在防抖期退守旧安全段 [160, 310]，
    // 而高优先级 timer 因左侧障碍扩大恰好落位至 [160, 280]；宁可隐藏低优先级冲突岛也绝不重叠。
    let conflict_islands = [
        Island {
            id: "main".into(),
            main: true,
            anchor: Anchor::Start,
            offset_dip: 400.0,
            edge_align: EdgeAlign::Start,
            min_dip: 100.0,
            preferred_dip: 140.0,
            width: Width::Fixed,
            weight: 1,
            priority: 10,
            members: vec!["media".into()],
        },
        Island {
            id: "timer".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 50.0,
            edge_align: EdgeAlign::Start,
            min_dip: 80.0,
            preferred_dip: 120.0,
            width: Width::Fixed,
            weight: 1,
            priority: 9,
            members: vec!["timer".into()],
        },
        Island {
            id: "metrics".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 1100.0,
            edge_align: EdgeAlign::Start,
            min_dip: 80.0,
            preferred_dip: 100.0,
            width: Width::Fixed,
            weight: 1,
            priority: 6,
            members: vec!["metrics".into()],
        },
        Island {
            id: "lyrics".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 450.0,
            edge_align: EdgeAlign::Start,
            min_dip: 80.0,
            preferred_dip: 200.0,
            width: Width::Fixed,
            weight: 1,
            priority: 3,
            members: vec!["lyrics".into()],
        },
    ];

    let mut gate = Acceptance::default();
    // t=0：安全段 [0, 120], [160, 310], [400, 550], [1100, 1300]。
    // timer 占据 [0, 120]；main 占据 [400, 540]；lyrics 被挤到 [160, 310] (宽 150 < preferred 200)；metrics 占据 [1100, 1200]。
    let probe_t0 = Probe {
        identity: identity.clone(),
        at_ms: 0,
        occupied: vec![
            Span {
                start: 120,
                end: 160,
            },
            Span {
                start: 310,
                end: 400,
            },
            Span {
                start: 550,
                end: 1100,
            },
            Span {
                start: 1300,
                end: 1920,
            },
        ],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 1300)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let layout_t0 = gate
        .update(&identity, &probe_t0, &conflict_islands)
        .expect("t=0 update ok")
        .expect("t=0 layout accepted");
    assert_layout_invariants(&layout_t0, &probe_t0);
    assert_eq!(
        find_span(&layout_t0, "lyrics"),
        Span {
            start: 160,
            end: 310
        }
    );

    // t=50ms（防抖期内）：[0, 160] 被占用，timer 平移至 [160, 280]（等宽不触发防抖）；
    // [400, 800] 放宽使 lyrics 目标扩张至 [540, 740]（宽 200 > 150 触发防抖并尝试退守旧位 [160, 310]）。
    // 因旧位与 timer [160, 280] 冲突，lyrics 必须暂退入 hidden，严禁双岛重叠。
    let probe_t50 = Probe {
        identity: identity.clone(),
        at_ms: 50,
        occupied: vec![
            Span { start: 0, end: 160 },
            Span {
                start: 310,
                end: 400,
            },
            Span {
                start: 800,
                end: 1100,
            },
            Span {
                start: 1300,
                end: 1920,
            },
        ],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 1300)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let layout_t50 = gate
        .update(&identity, &probe_t50, &conflict_islands)
        .expect("t=50ms update ok")
        .expect("t=50ms layout accepted");
    assert_layout_invariants(&layout_t50, &probe_t50);
    assert_eq!(
        find_span(&layout_t50, "timer"),
        Span {
            start: 160,
            end: 280
        }
    );
    assert_eq!(layout_t50.hidden, vec!["lyrics".to_string()]);

    // t=250ms（满 200ms）：lyrics 在 [540, 740] 紧邻 main [400, 540] 确认现身，4 岛全可见且零重叠。
    let mut probe_t250 = probe_t50.clone();
    probe_t250.at_ms = 250;
    let layout_t250 = gate
        .update(&identity, &probe_t250, &conflict_islands)
        .expect("t=250ms update ok")
        .expect("t=250ms layout accepted");
    assert_layout_invariants(&layout_t250, &probe_t250);
    assert!(layout_t250.hidden.is_empty());
    assert_eq!(
        find_span(&layout_t250, "main"),
        Span {
            start: 400,
            end: 540
        }
    );
    assert_eq!(
        find_span(&layout_t250, "lyrics"),
        Span {
            start: 540,
            end: 740
        }
    );
}

#[test]
fn extreme_narrow_slot_degrade_hide_and_recover() {
    let identity = Identity {
        hwnd: 104,
        generation: 1,
        dpi: 96,
        length_px: 1920,
        thickness_px: 48,
        vertical: false,
    };

    let slot_probe = |at_ms: u64, slot_end: i32| Probe {
        identity: identity.clone(),
        at_ms,
        occupied: vec![Span {
            start: slot_end,
            end: 1920,
        }],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, slot_end)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };

    let islands = [
        Island {
            id: "main".into(),
            main: true,
            anchor: Anchor::Start,
            offset_dip: 0.0,
            edge_align: EdgeAlign::Start,
            min_dip: 104.0,
            preferred_dip: 220.0,
            width: Width::Fixed,
            weight: 1,
            priority: 10,
            members: vec!["media".into()],
        },
        Island {
            id: "timer".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 260.0,
            edge_align: EdgeAlign::Start,
            min_dip: 60.0,
            preferred_dip: 72.0,
            width: Width::Rigid,
            weight: 1,
            priority: 5,
            members: vec!["timer".into()],
        },
        Island {
            id: "metrics".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 360.0,
            edge_align: EdgeAlign::Start,
            min_dip: 52.0,
            preferred_dip: 64.0,
            width: Width::Rigid,
            weight: 1,
            priority: 1,
            members: vec!["metrics".into()],
        },
    ];

    let mut gate = Acceptance::default();

    // 1) 宽槽 [0, 600]：3 岛全部可见且严格位于安全段内。
    let p_600 = slot_probe(0, 600);
    let l_600 = gate
        .update(&identity, &p_600, &islands)
        .expect("600px update ok")
        .expect("600px layout accepted");
    assert_layout_invariants(&l_600, &p_600);
    assert!(l_600.hidden.is_empty());
    assert_eq!(l_600.islands.len(), 3);

    // 2) 仅容 2 岛 [0, 180]：最低优先级 metrics 先进入 hidden，main 与 timer 仍可见。
    let p_180 = slot_probe(20, 180);
    let l_180 = gate
        .update(&identity, &p_180, &islands)
        .expect("180px update ok")
        .expect("180px layout accepted");
    assert_layout_invariants(&l_180, &p_180);
    assert_eq!(l_180.hidden, vec!["metrics".to_string()]);
    assert_eq!(l_180.islands.len(), 2);
    assert!(find_span(&l_180, "main").len() >= 104);
    assert_eq!(find_span(&l_180, "timer").len(), 72);

    // 3) 仅容 1 岛 [0, 120]：metrics 与 timer 均进入 hidden，仅 main 可见；
    // 因上一步 [0, 180] 中 main 被挤至 108px，200ms 防抖期内先保持 108px 不瞬跳，满 200ms 后放行至 120px。
    let p_120 = slot_probe(40, 120);
    let l_120 = gate
        .update(&identity, &p_120, &islands)
        .expect("120px update ok")
        .expect("120px layout accepted");
    assert_layout_invariants(&l_120, &p_120);
    assert_eq!(
        l_120.hidden,
        vec!["metrics".to_string(), "timer".to_string()]
    );
    assert_eq!(l_120.islands.len(), 1);
    assert_eq!(find_span(&l_120, "main"), Span { start: 0, end: 108 });

    let p_120_confirmed = slot_probe(240, 120);
    let l_120_confirmed = gate
        .update(&identity, &p_120_confirmed, &islands)
        .expect("120px confirmed update ok")
        .expect("120px confirmed layout accepted");
    assert_layout_invariants(&l_120_confirmed, &p_120_confirmed);
    assert_eq!(
        find_span(&l_120_confirmed, "main"),
        Span { start: 0, end: 120 }
    );

    // 4) 极限窄槽 [0, 60]：3 岛全部进入 hidden，layout.islands 为空且无 panic。
    let p_60 = slot_probe(260, 60);
    let l_60 = gate
        .update(&identity, &p_60, &islands)
        .expect("60px update ok")
        .expect("60px layout accepted");
    assert_layout_invariants(&l_60, &p_60);
    assert!(l_60.islands.is_empty());
    assert_eq!(
        l_60.hidden,
        vec![
            "main".to_string(),
            "metrics".to_string(),
            "timer".to_string()
        ]
    );

    // 5) 放宽恢复 [0, 800]：< 200ms 内处于扩张确认期，满 200ms 后 3 岛全部自动恢复可见、零重叠。
    let p_800_pending = slot_probe(300, 800);
    let l_800_pending = gate
        .update(&identity, &p_800_pending, &islands)
        .expect("800px pending update ok")
        .expect("800px pending layout accepted");
    assert_layout_invariants(&l_800_pending, &p_800_pending);
    assert!(
        l_800_pending.islands.is_empty(),
        "hidden islands must wait 200ms debounce before re-appearing"
    );

    let p_800_confirmed = slot_probe(500, 800);
    let l_800_confirmed = gate
        .update(&identity, &p_800_confirmed, &islands)
        .expect("800px confirmed update ok")
        .expect("800px confirmed layout accepted");
    assert_layout_invariants(&l_800_confirmed, &p_800_confirmed);
    assert!(l_800_confirmed.hidden.is_empty());
    assert_eq!(l_800_confirmed.islands.len(), 3);
    assert_eq!(find_span(&l_800_confirmed, "main").len(), 220);
    assert_eq!(find_span(&l_800_confirmed, "timer").len(), 72);
    assert_eq!(find_span(&l_800_confirmed, "metrics").len(), 64);
}

#[test]
fn multi_monitor_and_high_dpi_scaling_and_identity_switch() {
    let islands = [
        Island {
            id: "main".into(),
            main: true,
            anchor: Anchor::Start,
            offset_dip: 24.0,
            edge_align: EdgeAlign::Start,
            min_dip: 105.0,
            preferred_dip: 250.0,
            width: Width::Fixed,
            weight: 1,
            priority: 10,
            members: vec!["media".into()],
        },
        Island {
            id: "timer".into(),
            main: false,
            anchor: Anchor::Start,
            offset_dip: 320.0,
            edge_align: EdgeAlign::Start,
            min_dip: 58.0,
            preferred_dip: 95.0,
            width: Width::Fixed,
            weight: 1,
            priority: 5,
            members: vec!["timer".into()],
        },
    ];

    // 1) 覆盖 96 / 120 / 144 / 192 DPI 缩放：验证 preferred_dip 与 min_dip 按 dpi/96 精确换算物理像素（误差 <= 1px）。
    for dpi in [96_u32, 120, 144, 192] {
        let scale = f64::from(dpi) / 96.0;
        let expected_main_pref = (250.0 * scale).round() as i32;
        let expected_timer_pref = (95.0 * scale).round() as i32;
        let expected_main_min = (105.0 * scale).round() as i32;
        let expected_timer_min = (58.0 * scale).round() as i32;

        let id_dpi = Identity {
            hwnd: u64::from(dpi),
            generation: 1,
            dpi,
            length_px: 3840,
            thickness_px: (48.0 * scale).round() as i32,
            vertical: false,
        };

        let wide_probe = Probe {
            identity: id_dpi.clone(),
            at_ms: 0,
            occupied: Vec::new(),
            anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 3840)]),
            anchor_spans: BTreeMap::new(),
            alignment: Some(Alignment::Left),
        };
        let wide_layout = solve(&wide_probe, &islands).expect("DPI wide solve must succeed");
        assert_layout_invariants(&wide_layout, &wide_probe);
        assert!(
            (find_span(&wide_layout, "main").len() - expected_main_pref).abs() <= 1,
            "main preferred_px mismatch at {dpi} DPI"
        );
        assert!(
            (find_span(&wide_layout, "timer").len() - expected_timer_pref).abs() <= 1,
            "timer preferred_px mismatch at {dpi} DPI"
        );

        let exact_min_total = expected_main_min + expected_timer_min;
        let min_probe = Probe {
            identity: id_dpi,
            at_ms: 10,
            occupied: vec![Span {
                start: exact_min_total,
                end: 3840,
            }],
            anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, exact_min_total)]),
            anchor_spans: BTreeMap::new(),
            alignment: Some(Alignment::Left),
        };
        let min_layout = solve(&min_probe, &islands).expect("DPI min solve must succeed");
        assert_layout_invariants(&min_layout, &min_probe);
        assert!(min_layout.hidden.is_empty());
        assert!(
            (find_span(&min_layout, "main").len() - expected_main_min).abs() <= 1,
            "main min_px mismatch at {dpi} DPI"
        );
        assert!(
            (find_span(&min_layout, "timer").len() - expected_timer_min).abs() <= 1,
            "timer min_px mismatch at {dpi} DPI"
        );
    }

    // 2) 双屏与竖向任务栏 Identity 切换：旧 Identity 探针返回 Ok(None)，切换新 Identity 立即清空旧待定状态并重排。
    let screen1 = Identity {
        hwnd: 1,
        generation: 1,
        dpi: 96,
        length_px: 1920,
        thickness_px: 48,
        vertical: false,
    };
    let screen2 = Identity {
        hwnd: 2,
        generation: 1,
        dpi: 144,
        length_px: 2560,
        thickness_px: 72,
        vertical: false,
    };
    let vertical_bar = Identity {
        hwnd: 3,
        generation: 1,
        dpi: 144,
        length_px: 1080,
        thickness_px: 72,
        vertical: true,
    };

    let mut gate = Acceptance::default();
    // 在屏幕 1 上先构造挤压态与未满 200ms 的 pending 待定扩张状态。
    let s1_squeezed = Probe {
        identity: screen1.clone(),
        at_ms: 100,
        occupied: vec![Span {
            start: 150,
            end: 1920,
        }],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 150)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let l_s1_squeezed = gate
        .update(&screen1, &s1_squeezed, &islands)
        .expect("screen1 squeeze ok")
        .expect("screen1 layout");
    assert_eq!(find_span(&l_s1_squeezed, "main").len(), 150);

    let s1_expanding = Probe {
        identity: screen1.clone(),
        at_ms: 150,
        occupied: Vec::new(),
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 1920)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let l_s1_pending = gate
        .update(&screen1, &s1_expanding, &islands)
        .expect("screen1 pending ok")
        .expect("screen1 pending layout");
    assert_eq!(
        find_span(&l_s1_pending, "main").len(),
        150,
        "screen1 must be in pending debounce state before host switch"
    );

    // 宿主切换至屏幕 2：旧屏幕 1 的迟到探针必须返回 Ok(None)，且 failure 冷却不得泄漏旧屏幕布局。
    let mut stale_s1_probe = s1_expanding;
    stale_s1_probe.at_ms = 160;
    assert_eq!(
        gate.update(&screen2, &stale_s1_probe, &islands)
            .expect("stale screen1 probe must not error"),
        None
    );
    assert_eq!(gate.failure(&screen2, 160), None);

    // 屏幕 2 新探针到达（at_ms=170，距 150 仅 20ms）：必须立即清空屏幕 1 的旧待定状态，直接按 144 DPI 首选宽度排布。
    let s2_probe = Probe {
        identity: screen2.clone(),
        at_ms: 170,
        occupied: vec![Span {
            start: 2200,
            end: 2560,
        }],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 2200)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let l_s2 = gate
        .update(&screen2, &s2_probe, &islands)
        .expect("screen2 update ok")
        .expect("screen2 layout accepted");
    assert_layout_invariants(&l_s2, &s2_probe);
    assert_eq!(l_s2.identity, screen2);
    assert_eq!(find_span(&l_s2, "main").len(), 375);
    assert_eq!(find_span(&l_s2, "timer").len(), 143);

    // 宿主再切换至竖向任务栏：旧屏幕 2 探针返回 Ok(None)，竖向任务栏按自身主轴几何立即完成布局。
    let mut stale_s2_probe = s2_probe;
    stale_s2_probe.at_ms = 180;
    assert_eq!(
        gate.update(&vertical_bar, &stale_s2_probe, &islands)
            .expect("stale screen2 probe must not error"),
        None
    );

    let v_probe = Probe {
        identity: vertical_bar.clone(),
        at_ms: 190,
        occupied: vec![
            Span { start: 0, end: 80 },
            Span {
                start: 920,
                end: 1080,
            },
        ],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 920)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let l_vertical = gate
        .update(&vertical_bar, &v_probe, &islands)
        .expect("vertical taskbar update ok")
        .expect("vertical taskbar layout accepted");
    assert_layout_invariants(&l_vertical, &v_probe);
    assert!(l_vertical.identity.vertical);
    assert_eq!(find_span(&l_vertical, "main").len(), 375);
    assert_eq!(find_span(&l_vertical, "timer").len(), 143);

    // 3) animate_layout 验证：
    // 3a) 不同 Identity 之间直接落位到目标；
    assert_eq!(animate_layout(&l_s1_pending, &l_s2, 0.25), l_s2);
    assert_eq!(animate_layout(&l_s2, &l_vertical, 0.5), l_vertical);

    // 3b) 同 Identity 跨安全段迁移时立即落位到目标；
    let cross_seg_target_probe = Probe {
        identity: screen2.clone(),
        at_ms: 220,
        occupied: vec![
            Span {
                start: 0,
                end: 1100,
            },
            Span {
                start: 2200,
                end: 2560,
            },
        ],
        anchors: BTreeMap::from([(Anchor::Start, 1100), (Anchor::Tray, 2200)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let l_cross_seg =
        solve(&cross_seg_target_probe, &islands).expect("cross segment target solve ok");
    let cross_animated = animate_layout(&l_s2, &l_cross_seg, 0.3);
    assert_eq!(cross_animated, l_cross_seg);

    // 3c) 同安全段且不重叠时平滑插值，且若插值路径出现交叉重叠则安全退回目标布局，全过程零重叠。
    let mut shifted_islands = islands.clone();
    shifted_islands[0].offset_dip = 120.0;
    shifted_islands[1].offset_dip = 480.0;
    let same_seg_probe = Probe {
        identity: screen2.clone(),
        at_ms: 240,
        occupied: vec![Span {
            start: 2200,
            end: 2560,
        }],
        anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, 2200)]),
        anchor_spans: BTreeMap::new(),
        alignment: Some(Alignment::Left),
    };
    let l_shifted =
        solve(&same_seg_probe, &shifted_islands).expect("same segment shifted solve ok");
    let mid_frame = animate_layout(&l_s2, &l_shifted, 0.35);
    assert_no_pairwise_overlap(&mid_frame);
    let s2_main = find_span(&l_s2, "main");
    let shifted_main = find_span(&l_shifted, "main");
    let mid_main = find_span(&mid_frame, "main");
    assert!(
        mid_main.start > s2_main.start && mid_main.start < shifted_main.start,
        "same-segment non-overlapping island should smoothly interpolate: {s2_main:?} -> {mid_main:?} -> {shifted_main:?}"
    );
    assert_eq!(animate_layout(&l_s2, &l_shifted, 1.0), l_shifted);

    // 构造同安全段对调位置以触发插值途中潜在交会（cubic ease-out 在 progress ≈ 0.2063 时 t ≈ 0.5）：
    // animate_layout 必须在交会帧拦截任何重叠并落位到目标布局。
    let mut swapped_a = islands.clone();
    swapped_a[0].offset_dip = 60.0;
    swapped_a[0].preferred_dip = 160.0;
    swapped_a[1].offset_dip = 500.0;
    swapped_a[1].preferred_dip = 160.0;
    let mut swapped_b = swapped_a.clone();
    swapped_b[0].offset_dip = 500.0;
    swapped_b[1].offset_dip = 60.0;

    let l_swap_a = solve(&same_seg_probe, &swapped_a).expect("swap A solve ok");
    let l_swap_b = solve(&same_seg_probe, &swapped_b).expect("swap B solve ok");
    for progress in [0.0, 0.1, 0.2063, 0.35, 0.5, 0.8, 1.0] {
        let frame = animate_layout(&l_swap_a, &l_swap_b, progress);
        assert_no_pairwise_overlap(&frame);
    }
    assert_eq!(
        animate_layout(&l_swap_a, &l_swap_b, 0.2063),
        l_swap_b,
        "crossing midpoint must snap to target rather than allowing island overlap"
    );
}
