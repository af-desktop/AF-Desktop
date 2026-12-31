//! 任务栏多岛求解、避让、挤压防抖、双态折叠、多屏与高 DPI 切换的端到端自动化测试套件。

use af_components::{Block, Island as ComponentIsland, PresetId, Surface, Unit};
use af_contract::{
    media::{MediaAction, MediaSession, Playback, Track},
    settings::TaskbarPlacementMode,
};
use af_taskbar::{
    Acceptance, Alignment, Anchor, EdgeAlign, Identity, Layout, Probe, Span, Width, solve,
};

use super::{
    controls::{Composition, Frame, FrameOptions, Icon},
    media::Song,
    preferences::{
        CENTER_ADJACENT_HYSTERESIS_DIP, CenterAdjacentSide, Preferences,
        resolve_taskbar_placement_with_side,
    },
};
use crate::presentation::Rect;

const fn span(start: i32, end: i32) -> Span {
    Span { start, end }
}

const fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

const fn identity(
    hwnd: u64,
    generation: u64,
    dpi: u32,
    length_px: i32,
    thickness_px: i32,
) -> Identity {
    Identity {
        hwnd,
        generation,
        dpi,
        length_px,
        thickness_px,
        vertical: false,
    }
}

const fn spans_overlap(a: Span, b: Span) -> bool {
    a.start < b.end && b.start < a.end
}

fn rect_within(inner: Rect, outer: Rect) -> bool {
    inner.w >= 0
        && inner.h >= 0
        && inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}

fn make_probe(
    id: Identity,
    at_ms: u64,
    occupied: Vec<Span>,
    anchors: Vec<(Anchor, i32)>,
    anchor_spans: Vec<(Anchor, Span)>,
    alignment: Option<Alignment>,
) -> Probe {
    Probe {
        identity: id,
        at_ms,
        occupied,
        anchors: anchors.into_iter().collect(),
        anchor_spans: anchor_spans.into_iter().collect(),
        alignment,
    }
}

fn centered_probe(
    id: Identity,
    at_ms: u64,
    widgets_end: i32,
    btn_start: i32,
    btn_end: i32,
    tray_start: i32,
) -> Probe {
    let btn_span = span(btn_start, btn_end);
    let length_px = id.length_px;
    make_probe(
        id,
        at_ms,
        vec![span(0, widgets_end), btn_span, span(tray_start, length_px)],
        vec![
            (Anchor::Start, 0),
            (Anchor::Widgets, widgets_end),
            (Anchor::Buttons, (btn_start + btn_end) / 2),
            (Anchor::Tray, tray_start),
        ],
        vec![(Anchor::Buttons, btn_span)],
        Some(Alignment::Centered),
    )
}

fn single_safe_probe(id: Identity, at_ms: u64, safe_start: i32, safe_end: i32) -> Probe {
    let length_px = id.length_px;
    make_probe(
        id,
        at_ms,
        vec![span(0, safe_start), span(safe_end, length_px)],
        vec![
            (Anchor::Start, 0),
            (Anchor::Widgets, safe_start),
            (Anchor::Tray, safe_end),
        ],
        vec![],
        Some(Alignment::Centered),
    )
}

fn assert_layout_invariants(layout: &Layout, occupied: &[Span]) {
    for (i, a) in layout.islands.iter().enumerate() {
        assert!(!a.span.is_empty(), "island {} must be non-empty", a.id);
        assert!(
            a.safe.contains(a.span),
            "island {} span {:?} escapes safe {:?}",
            a.id,
            a.span,
            a.safe
        );
        assert!(
            layout.safe.contains(&a.safe),
            "island {} safe {:?} missing from layout.safe {:?}",
            a.id,
            a.safe,
            layout.safe
        );
        assert!(
            !layout.hidden.contains(&a.id),
            "island {} appears in both visible and hidden",
            a.id
        );
        for occ in occupied {
            assert!(
                !spans_overlap(a.span, *occ),
                "island {} span {:?} overlaps occupied {:?}",
                a.id,
                a.span,
                occ
            );
        }
        for b in &layout.islands[i + 1..] {
            assert_ne!(a.id, b.id, "duplicate visible island id {}", a.id);
            assert!(
                !spans_overlap(a.span, b.span),
                "islands {} ({:?}) and {} ({:?}) overlap",
                a.id,
                a.span,
                b.id,
                b.span
            );
        }
    }
}

fn assert_frame_contained(frame: &Frame) {
    assert!(rect_within(frame.body, frame.slot));
    for sub in [
        frame.cover,
        frame.text,
        frame.lyrics,
        frame.spectrum,
        frame.metrics,
        frame.timer,
        frame.bottom_progress,
        frame.inline_zone,
    ]
    .into_iter()
    .flatten()
    {
        assert!(
            rect_within(sub, frame.body),
            "sub rect {sub:?} escapes frame.body {:?}",
            frame.body
        );
    }
    for button in &frame.buttons {
        assert!(
            rect_within(button.rect, frame.body),
            "button rect {:?} escapes frame.body {:?}",
            button.rect,
            frame.body
        );
    }
    for button in &frame.inline_buttons {
        assert!(
            rect_within(button.rect, frame.body),
            "inline button rect {:?} escapes frame.body {:?}",
            button.rect,
            frame.body
        );
    }
}

fn sample_song() -> Song {
    Song::new(
        "suite-test",
        1,
        &MediaSession {
            key: "track-1".into(),
            source_id: "cloudmusic.exe".into(),
            generation: 1,
            playback: Playback::Playing,
            track: Some(Track {
                title: "夜航星辰".into(),
                artist: "林澈".into(),
                album: "午夜漫游".into(),
                artwork_available: true,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: None,
            commands: vec![MediaAction::Previous, MediaAction::Pause, MediaAction::Next],
        },
    )
}

fn timer_enabled_prefs() -> Preferences {
    let mut prefs = Preferences::default();
    prefs.timer.enabled = true;
    prefs.timer.show_in_taskbar = true;
    prefs
}

fn multi_island_prefs() -> Preferences {
    let prefs = timer_enabled_prefs();
    let mut layout = PresetId::MediaBar.materialize();
    let Surface::Taskbar { islands } = &mut layout.surface else {
        unreachable!()
    };
    let metrics_idx = islands[0]
        .blocks
        .iter()
        .position(|b| b.unit == Unit::Metrics)
        .expect("default MediaBar contains Metrics");
    let metrics_block = islands[0].blocks.remove(metrics_idx);
    islands.push(ComponentIsland {
        id: "metrics".into(),
        anchor: Anchor::Tray,
        offset_dip: -160,
        priority: 0,
        width: Width::Fixed,
        blocks: vec![metrics_block],
    });
    assert_eq!(layout.validate(None), Ok(()));
    prefs.with_taskbar_layout("primary", Some(layout))
}

fn island_blocks(prefs: &Preferences, display: &str, id: &str) -> Vec<Block> {
    prefs
        .all_taskbar_island_blocks(display)
        .into_iter()
        .find_map(|(island_id, blocks)| (island_id == id).then_some(blocks))
        .unwrap_or_else(|| panic!("missing island '{id}'"))
}

#[test]
fn host_centered_taskbar_obstacle_avoidance_and_hysteresis() {
    assert_eq!(CENTER_ADJACENT_HYSTERESIS_DIP, 48.0);
    let id = identity(1, 1, 96, 1920, 48);
    let base_probe = centered_probe(id.clone(), 0, 160, 760, 1160, 1720);

    // 1) Auto 与 CenterAdjacent 均将主岛放在安全段内，绝不与 occupied 重叠。
    let auto_prefs =
        Preferences::default().with_media_bar_placement(Some(TaskbarPlacementMode::Auto), None);
    let mut auto_side = None;
    let auto_islands = auto_prefs.taskbar_islands_with_probe_stateful(
        "primary",
        Some(&base_probe),
        &mut auto_side,
    );
    let auto_layout = solve(&base_probe, &auto_islands).expect("solve auto centered");
    assert!(auto_layout.hidden.is_empty());
    assert_layout_invariants(&auto_layout, &base_probe.occupied);
    assert_eq!(auto_layout.islands[0].id, "main");
    assert!(auto_layout.islands[0].span.start >= 160 && auto_layout.islands[0].span.end <= 760);

    let ca_prefs = Preferences::default()
        .with_media_bar_placement(Some(TaskbarPlacementMode::CenterAdjacent), None);
    let mut side = None;
    let ca_islands =
        ca_prefs.taskbar_islands_with_probe_stateful("primary", Some(&base_probe), &mut side);
    let ca_layout = solve(&base_probe, &ca_islands).expect("solve center_adjacent");
    assert!(ca_layout.hidden.is_empty());
    assert_layout_invariants(&ca_layout, &base_probe.occupied);
    assert_eq!(side, Some(CenterAdjacentSide::Left));
    assert_eq!(ca_layout.islands[0].span.end, 760);

    // 2) 迟滞带测试：差值 <= 48 DIP 时保持原侧不横跳；仅 > 48 DIP 时平滑切边。
    // 右侧宽出 40 DIP（left=560, right=600）：保持 Left。
    let right_plus_40 = centered_probe(id.clone(), 10, 200, 760, 1160, 1760);
    let islands =
        ca_prefs.taskbar_islands_with_probe_stateful("primary", Some(&right_plus_40), &mut side);
    let layout = solve(&right_plus_40, &islands).expect("solve right +40");
    assert_layout_invariants(&layout, &right_plus_40.occupied);
    assert_eq!(side, Some(CenterAdjacentSide::Left));
    assert_eq!(layout.islands[0].span.end, 760);

    // 右侧宽出恰好 48 DIP（left=560, right=608）：仍保持 Left。
    let right_plus_48 = centered_probe(id.clone(), 20, 200, 760, 1160, 1768);
    let spec = resolve_taskbar_placement_with_side(
        TaskbarPlacementMode::CenterAdjacent,
        Some(&right_plus_48),
        104.0,
        &mut side,
    );
    assert_eq!(side, Some(CenterAdjacentSide::Left));
    assert_eq!(spec.edge_align, EdgeAlign::End);

    // 右侧宽出 49 DIP（left=560, right=609）：超过迟滞带，平滑切换至 Right。
    let right_plus_49 = centered_probe(id.clone(), 30, 200, 760, 1160, 1769);
    let islands =
        ca_prefs.taskbar_islands_with_probe_stateful("primary", Some(&right_plus_49), &mut side);
    let layout = solve(&right_plus_49, &islands).expect("solve right +49");
    assert_layout_invariants(&layout, &right_plus_49.occupied);
    assert_eq!(side, Some(CenterAdjacentSide::Right));
    assert_eq!(layout.islands[0].span.start, 1160);

    // 反向波动：左侧宽出 48 DIP（left=600, right=552）：保持 Right。
    let left_plus_48 = centered_probe(id.clone(), 40, 160, 760, 1160, 1712);
    let spec = resolve_taskbar_placement_with_side(
        TaskbarPlacementMode::CenterAdjacent,
        Some(&left_plus_48),
        104.0,
        &mut side,
    );
    assert_eq!(side, Some(CenterAdjacentSide::Right));
    assert_eq!(spec.edge_align, EdgeAlign::Start);

    // 左侧宽出 49 DIP（left=601, right=552）：切回 Left。
    let left_plus_49 = centered_probe(id, 50, 159, 760, 1160, 1712);
    let islands =
        ca_prefs.taskbar_islands_with_probe_stateful("primary", Some(&left_plus_49), &mut side);
    let layout = solve(&left_plus_49, &islands).expect("solve left +49");
    assert_layout_invariants(&layout, &left_plus_49.occupied);
    assert_eq!(side, Some(CenterAdjacentSide::Left));
    assert_eq!(layout.islands[0].span.end, 760);
}

#[test]
fn host_left_right_squeeze_yield_and_debounce_recovery() {
    let prefs =
        Preferences::default().with_media_bar_placement(Some(TaskbarPlacementMode::Auto), None);
    let id = identity(2, 1, 96, 1920, 48);
    let mut gate = Acceptance::default();
    let mut side = None;

    let step = |gate: &mut Acceptance, side: &mut Option<CenterAdjacentSide>, at_ms, start, end| {
        let probe = single_safe_probe(id.clone(), at_ms, start, end);
        let islands = prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), side);
        let layout = gate
            .update(&id, &probe, &islands)
            .expect("acceptance update")
            .expect("accepted layout");
        assert_layout_invariants(&layout, &probe.occupied);
        layout
    };

    // 初始宽安全段 [160, 1720] -> 完整 preferred_dip = 400。
    let initial = step(&mut gate, &mut side, 0, 160, 1720);
    assert!(initial.hidden.is_empty());
    assert_eq!(initial.islands[0].span, span(160, 560));

    // 左右挤压至 [320, 900] -> 让位平移但不越界、无重叠。
    let squeeze_1 = step(&mut gate, &mut side, 10, 320, 900);
    assert!(squeeze_1.hidden.is_empty());
    assert_eq!(squeeze_1.islands[0].span, span(320, 720));

    // 进一步挤压至 [420, 740]（宽 320 < 400）-> 收缩至安全段内。
    let squeeze_2 = step(&mut gate, &mut side, 20, 420, 740);
    assert!(squeeze_2.hidden.is_empty());
    assert_eq!(squeeze_2.islands[0].span, span(420, 740));

    // 撤压恢复至 [160, 1720]：t=50ms 与 t=199ms 处于 200ms 防抖钳制期，仍维持 320px 旧宽。
    let hold_50 = step(&mut gate, &mut side, 50, 160, 1720);
    assert!(hold_50.hidden.is_empty());
    assert_eq!(hold_50.islands[0].span.len(), 320);

    let hold_199 = step(&mut gate, &mut side, 199, 160, 1720);
    assert!(hold_199.hidden.is_empty());
    assert_eq!(hold_199.islands[0].span.len(), 320);

    // t=250ms（距 t=50ms 已满 200ms）：放行恢复完整 preferred_dip = 400。
    let recovered = step(&mut gate, &mut side, 250, 160, 1720);
    assert!(recovered.hidden.is_empty());
    assert_eq!(recovered.islands[0].span, span(160, 560));
}

#[test]
fn host_multi_island_mutual_avoidance_no_overlap() {
    let prefs = multi_island_prefs();
    let id = identity(3, 1, 96, 1920, 48);

    // 1) 宽屏：main、timer、metrics 三岛全部可见且互不重叠。
    let wide = single_safe_probe(id.clone(), 0, 160, 1720);
    let mut side = None;
    let wide_islands = prefs.taskbar_islands_with_probe_stateful("primary", Some(&wide), &mut side);
    assert_eq!(wide_islands.len(), 3);
    let wide_layout = solve(&wide, &wide_islands).expect("solve wide multi-island");
    assert!(wide_layout.hidden.is_empty());
    assert_layout_invariants(&wide_layout, &wide.occupied);
    assert_eq!(wide_layout.islands.len(), 3);

    // 2) 居中拥挤：左右安全段分别为 [160, 540] (380px) 和 [1380, 1720] (340px)。
    let crowded = centered_probe(id.clone(), 10, 160, 540, 1380, 1720);
    let mut side = None;
    let crowded_islands =
        prefs.taskbar_islands_with_probe_stateful("primary", Some(&crowded), &mut side);
    let crowded_layout = solve(&crowded, &crowded_islands).expect("solve crowded multi-island");
    assert!(crowded_layout.hidden.is_empty());
    assert_layout_invariants(&crowded_layout, &crowded.occupied);
    assert_eq!(crowded_layout.islands.len(), 3);

    // 3) 窄安全段 [0, 160]：main (min 104) + timer (priority 1, min 40) 保留，metrics (priority 0, min 40) 隐藏。
    let narrow = single_safe_probe(id.clone(), 20, 0, 160);
    let mut side = None;
    let narrow_islands =
        prefs.taskbar_islands_with_probe_stateful("primary", Some(&narrow), &mut side);
    let narrow_layout = solve(&narrow, &narrow_islands).expect("solve narrow multi-island");
    assert_layout_invariants(&narrow_layout, &narrow.occupied);
    let visible_ids: Vec<&str> = narrow_layout
        .islands
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(visible_ids, vec!["main", "timer"]);
    assert_eq!(narrow_layout.hidden, vec!["metrics".to_owned()]);

    // 4) 更窄安全段 [0, 120]：仅保留 main，timer 与 metrics 均隐藏。
    let tighter = single_safe_probe(id, 30, 0, 120);
    let mut side = None;
    let tighter_islands =
        prefs.taskbar_islands_with_probe_stateful("primary", Some(&tighter), &mut side);
    let tighter_layout = solve(&tighter, &tighter_islands).expect("solve tighter multi-island");
    assert_layout_invariants(&tighter_layout, &tighter.occupied);
    assert_eq!(
        tighter_layout
            .islands
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        vec!["main"]
    );
    assert_eq!(
        tighter_layout.hidden,
        vec!["metrics".to_owned(), "timer".to_owned()]
    );
}

#[test]
fn host_extreme_narrow_slot_degrade_hide_and_recover() {
    let prefs = multi_island_prefs();
    let id = identity(4, 1, 96, 1920, 48);
    let mut gate = Acceptance::default();
    let mut side = None;

    let step = |gate: &mut Acceptance, side: &mut Option<CenterAdjacentSide>, at_ms, width| {
        let probe = single_safe_probe(id.clone(), at_ms, 0, width);
        let islands = prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), side);
        let layout = gate
            .update(&id, &probe, &islands)
            .expect("acceptance update")
            .expect("accepted layout");
        assert_layout_invariants(&layout, &probe.occupied);
        layout
    };

    // 600px：三岛全部可见。
    let w600 = step(&mut gate, &mut side, 0, 600);
    assert_eq!(w600.islands.len(), 3);
    assert!(w600.hidden.is_empty());

    // 180px：低优先级独立岛 metrics 先进入 hidden，main 与 timer 保留。
    let w180 = step(&mut gate, &mut side, 50, 180);
    assert_eq!(
        w180.islands
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        vec!["main", "timer"]
    );
    assert_eq!(w180.hidden, vec!["metrics".to_owned()]);

    // 110px：独立岛 timer 也进入 hidden，仅 main 保留。
    let w110 = step(&mut gate, &mut side, 100, 110);
    assert_eq!(
        w110.islands
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        vec!["main"]
    );
    assert_eq!(w110.hidden, vec!["metrics".to_owned(), "timer".to_owned()]);

    // 50px (< main min_dip=104)：主岛也进入 hidden，全程零 panic。
    let w50 = step(&mut gate, &mut side, 150, 50);
    assert!(w50.islands.is_empty());
    assert_eq!(
        w50.hidden,
        vec!["main".to_owned(), "metrics".to_owned(), "timer".to_owned()]
    );

    // 放宽回 600px：防抖确认期内仍保持隐藏，满 200ms 后全部恢复可见且零重叠。
    let pending = step(&mut gate, &mut side, 200, 600);
    assert!(pending.islands.is_empty());
    assert_eq!(pending.hidden.len(), 3);

    let still_pending = step(&mut gate, &mut side, 399, 600);
    assert!(still_pending.islands.is_empty());

    let recovered = step(&mut gate, &mut side, 400, 600);
    assert!(recovered.hidden.is_empty());
    assert_eq!(recovered.islands.len(), 3);
}

#[test]
fn host_no_media_folds_media_island_preserves_independent_timer_island() {
    let prefs = timer_enabled_prefs();
    let id = identity(5, 1, 96, 1920, 48);
    let probe = centered_probe(id, 0, 160, 760, 1160, 1720);
    let song = sample_song();
    let opts = FrameOptions::default();

    // 1) 有媒体态：main 包含完整媒体块且 Frame 渲染正常，独立 timer 岛包含 Unit::Timer。
    let mut side = None;
    let media_islands =
        prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side);
    let media_layout = solve(&probe, &media_islands).expect("solve media state");
    assert!(media_layout.hidden.is_empty());
    assert_layout_invariants(&media_layout, &probe.occupied);
    let media_main_p = media_layout
        .islands
        .iter()
        .find(|p| p.id == "main")
        .expect("media main placement");
    let media_timer_p = media_layout
        .islands
        .iter()
        .find(|p| p.id == "timer")
        .expect("media timer placement");

    let media_main_blocks = island_blocks(&prefs, "primary", "main");
    let media_main_comp = Composition::new(&media_main_blocks, true);
    let media_main_frame = Frame::new_with_options(
        rect(media_main_p.span.start, 4, media_main_p.span.len(), 40),
        false,
        96,
        Some(&song),
        &media_main_comp,
        opts,
    )
    .expect("media main frame");
    assert_frame_contained(&media_main_frame);
    assert!(media_main_frame.cover.is_some());
    assert!(media_main_frame.text.is_some());
    assert!(media_main_frame.lyrics.is_some());
    assert!(media_main_frame.spectrum.is_some());

    let media_timer_blocks = island_blocks(&prefs, "primary", "timer");
    assert!(
        media_timer_blocks
            .iter()
            .any(|b| b.visible && b.unit == Unit::Timer)
    );
    let media_timer_comp = Composition::new(&media_timer_blocks, true);
    let media_timer_frame = Frame::new_with_options(
        rect(media_timer_p.span.start, 4, media_timer_p.span.len(), 40),
        false,
        96,
        None,
        &media_timer_comp,
        opts,
    )
    .expect("media timer frame");
    assert_frame_contained(&media_timer_frame);
    assert!(media_timer_frame.timer.is_some());

    // 2) 无媒体态：唯一布局不切换，main 局部折叠媒体块为紧凑小音符，独立 timer 岛位置纹丝不动。
    let mut side = None;
    let idle_islands =
        prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side);
    let idle_layout = solve(&probe, &idle_islands).expect("solve idle state");
    assert!(idle_layout.hidden.is_empty());
    assert_layout_invariants(&idle_layout, &probe.occupied);
    let idle_main_p = idle_layout
        .islands
        .iter()
        .find(|p| p.id == "main")
        .expect("idle main placement");
    let idle_timer_p = idle_layout
        .islands
        .iter()
        .find(|p| p.id == "timer")
        .expect("idle timer placement");
    assert_eq!(idle_timer_p.span, media_timer_p.span);

    let idle_main_blocks = island_blocks(&prefs, "primary", "main");
    let idle_main_comp = Composition::new(&idle_main_blocks, false);
    let idle_main_frame = Frame::new_with_options(
        rect(idle_main_p.span.start, 4, idle_main_p.span.len(), 40),
        false,
        96,
        None,
        &idle_main_comp,
        opts,
    )
    .expect("idle main frame");
    assert_frame_contained(&idle_main_frame);
    assert!(
        idle_main_frame
            .buttons
            .iter()
            .any(|b| b.icon == Icon::QuickLaunch)
    );
    assert!(idle_main_frame.cover.is_none());
    assert!(idle_main_frame.text.is_none());
    assert!(idle_main_frame.lyrics.is_none());
    assert!(idle_main_frame.spectrum.is_none());
    assert!(idle_main_frame.body.w < media_main_frame.body.w);

    let idle_timer_blocks = island_blocks(&prefs, "primary", "timer");
    assert!(
        idle_timer_blocks
            .iter()
            .any(|b| b.visible && b.unit == Unit::Timer)
    );
    let idle_timer_comp = Composition::new(&idle_timer_blocks, false);
    let idle_timer_frame = Frame::new_with_options(
        rect(idle_timer_p.span.start, 4, idle_timer_p.span.len(), 40),
        false,
        96,
        None,
        &idle_timer_comp,
        opts,
    )
    .expect("idle timer frame");
    assert_frame_contained(&idle_timer_frame);
    assert!(idle_timer_frame.timer.is_some());
    assert_eq!(idle_timer_p.span, media_timer_p.span);

    // 禁用媒体栏时媒体块全部隐藏，仅独立计时岛存活。
    let mut disabled_media = timer_enabled_prefs();
    disabled_media
        .plugins
        .disabled_builtins
        .insert("media_bar".into());
    let mut side = None;
    let only_timer_islands =
        disabled_media.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side);
    assert_eq!(only_timer_islands.len(), 1);
    assert_eq!(only_timer_islands[0].id, "timer");
    let only_timer_layout = solve(&probe, &only_timer_islands).expect("solve timer only");
    assert!(only_timer_layout.hidden.is_empty());
    assert_layout_invariants(&only_timer_layout, &probe.occupied);
    let only_timer_blocks = island_blocks(&disabled_media, "primary", "timer");
    let only_timer_frame = Frame::new_with_options(
        rect(
            only_timer_layout.islands[0].span.start,
            4,
            only_timer_layout.islands[0].span.len(),
            40,
        ),
        false,
        96,
        None,
        &Composition::new(&only_timer_blocks, false),
        opts,
    )
    .expect("only timer frame");
    assert_frame_contained(&only_timer_frame);
    assert!(only_timer_frame.timer.is_some());

    // 3) 切回有媒体态：main 完整恢复，timer 依然稳定可见。
    let mut side = None;
    let restored_islands =
        prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side);
    let restored_layout = solve(&probe, &restored_islands).expect("solve restored media");
    assert!(restored_layout.hidden.is_empty());
    assert_layout_invariants(&restored_layout, &probe.occupied);
    assert_eq!(restored_layout.islands, media_layout.islands);
    let restored_main_p = restored_layout
        .islands
        .iter()
        .find(|p| p.id == "main")
        .expect("restored main placement");
    let restored_main_frame = Frame::new_with_options(
        rect(
            restored_main_p.span.start,
            4,
            restored_main_p.span.len(),
            40,
        ),
        false,
        96,
        Some(&song),
        &media_main_comp,
        opts,
    )
    .expect("restored main frame");
    assert_frame_contained(&restored_main_frame);
    assert!(restored_main_frame.cover.is_some());
    assert!(restored_main_frame.text.is_some());
    assert!(restored_main_frame.lyrics.is_some());
    assert!(restored_main_frame.spectrum.is_some());
}

#[test]
fn host_multi_monitor_and_high_dpi_switching() {
    const DISPLAY_1: &str = r"\\.\DISPLAY1";
    const DISPLAY_2: &str = r"\\.\DISPLAY2";

    let mut prefs = timer_enabled_prefs();

    // DISPLAY1：显式停靠 Tray，仅保留 Cover + TrackText + Spectrum（240 DIP）。
    let mut d1_layout = PresetId::MediaBar.materialize();
    let Surface::Taskbar { islands } = &mut d1_layout.surface else {
        unreachable!()
    };
    islands[0].anchor = Anchor::Tray;
    islands[0].offset_dip = -16;
    islands[0]
        .blocks
        .retain(|b| matches!(b.unit, Unit::Cover | Unit::TrackText | Unit::Spectrum));
    assert_eq!(d1_layout.validate(None), Ok(()));
    prefs = prefs.with_taskbar_layout(DISPLAY_1, Some(d1_layout));

    // 多屏互不串扰：DISPLAY1 (1920x48 @ 96 DPI) 与 DISPLAY2 (2560x72 @ 144 DPI) 各自求解。
    let d1_id = identity(10, 1, 96, 1920, 48);
    let d1_probe = centered_probe(d1_id, 0, 160, 760, 1160, 1720);
    let mut d1_side = None;
    let d1_islands =
        prefs.taskbar_islands_with_probe_stateful(DISPLAY_1, Some(&d1_probe), &mut d1_side);
    assert_eq!(d1_islands[0].preferred_dip, 240.0);
    assert_eq!(d1_islands[0].anchor, Anchor::Tray);
    assert!(!d1_islands[0].members.contains(&"lyrics".to_owned()));
    assert!(!d1_islands[0].members.contains(&"metrics".to_owned()));
    let d1_solved = solve(&d1_probe, &d1_islands).expect("solve DISPLAY1");
    assert!(d1_solved.hidden.is_empty());
    assert_layout_invariants(&d1_solved, &d1_probe.occupied);
    let d1_main = d1_solved
        .islands
        .iter()
        .find(|p| p.id == "main")
        .expect("d1 main");
    assert_eq!(d1_main.span.len(), 240);
    assert!(d1_main.span.start >= 1160 && d1_main.span.end <= 1720);

    let d2_id = identity(20, 1, 144, 2560, 72);
    let d2_probe = centered_probe(d2_id, 0, 240, 1080, 1480, 2260);
    let mut d2_side = None;
    let d2_islands =
        prefs.taskbar_islands_with_probe_stateful(DISPLAY_2, Some(&d2_probe), &mut d2_side);
    assert_eq!(d2_islands[0].preferred_dip, 400.0);
    assert!(d2_islands[0].members.contains(&"lyrics".to_owned()));
    assert!(d2_islands[0].members.contains(&"metrics".to_owned()));
    let d2_solved = solve(&d2_probe, &d2_islands).expect("solve DISPLAY2");
    assert!(d2_solved.hidden.is_empty());
    assert_layout_invariants(&d2_solved, &d2_probe.occupied);
    let d2_main = d2_solved
        .islands
        .iter()
        .find(|p| p.id == "main")
        .expect("d2 main");
    let d2_timer = d2_solved
        .islands
        .iter()
        .find(|p| p.id == "timer")
        .expect("d2 timer");
    assert_eq!(d2_main.span.len(), 600);
    assert_eq!(d2_timer.span.len(), 180);
    assert!(d2_main.span.start >= 240 && d2_main.span.end <= 1080);
    assert!(d2_timer.span.start >= 1480 && d2_timer.span.end <= 2260);

    // DPI 96 -> 120 -> 144 -> 192 切换与过期 Identity 拒绝。
    let song = sample_song();
    let opts = FrameOptions::default();
    let main_comp = Composition::new(&island_blocks(&prefs, DISPLAY_2, "main"), true);
    let timer_comp = Composition::new(&island_blocks(&prefs, DISPLAY_2, "timer"), false);

    let mut gate = Acceptance::default();
    let mut prev_probe: Option<Probe> = None;
    for (idx, dpi) in [96_u32, 120, 144, 192].into_iter().enumerate() {
        let scale = f64::from(dpi) / 96.0;
        let scaled = |dip: f64| (dip * scale).round() as i32;
        let id = identity(20, idx as u64 + 1, dpi, scaled(1920.0), scaled(48.0));
        let probe = centered_probe(
            id.clone(),
            idx as u64 * 100,
            scaled(160.0),
            scaled(760.0),
            scaled(1160.0),
            scaled(1720.0),
        );
        let mut side = None;
        let islands = prefs.taskbar_islands_with_probe_stateful(DISPLAY_2, Some(&probe), &mut side);

        // 过期 Identity 探测必须被 Acceptance 拒绝并返回 Ok(None)。
        if let Some(stale_probe) = &prev_probe {
            assert_eq!(gate.update(&id, stale_probe, &islands), Ok(None));
        }

        let layout = gate
            .update(&id, &probe, &islands)
            .expect("acceptance update")
            .expect("new dpi layout accepted");
        assert!(layout.hidden.is_empty());
        assert_layout_invariants(&layout, &probe.occupied);

        let main_p = layout
            .islands
            .iter()
            .find(|p| p.id == "main")
            .expect("main");
        let timer_p = layout
            .islands
            .iter()
            .find(|p| p.id == "timer")
            .expect("timer");
        assert_eq!(main_p.span.len(), scaled(400.0));
        assert_eq!(timer_p.span.len(), scaled(120.0));

        let slot_h = (40.0 * dpi as f32 / 96.0).round() as i32;
        let main_frame = Frame::new_with_options(
            rect(main_p.span.start, 0, main_p.span.len(), slot_h),
            false,
            dpi,
            Some(&song),
            &main_comp,
            opts,
        )
        .expect("scaled main frame");
        assert_frame_contained(&main_frame);
        assert_eq!(main_frame.cover.map(|r| (r.w, r.h)), Some((slot_h, slot_h)));

        let timer_frame = Frame::new_with_options(
            rect(timer_p.span.start, 0, timer_p.span.len(), slot_h),
            false,
            dpi,
            None,
            &timer_comp,
            opts,
        )
        .expect("scaled timer frame");
        assert_frame_contained(&timer_frame);
        let expected_timer_w = (opts.timer_pref_dip * dpi as f32 / 96.0).round() as i32;
        assert_eq!(timer_frame.timer.map(|r| r.w), Some(expected_timer_w));

        prev_probe = Some(probe);
    }
}

#[test]
fn no_media_preserves_moved_timer_island_and_merged_timer_in_place() {
    let id = identity(11, 1, 96, 1920, 48);
    let probe = centered_probe(id, 0, 120, 760, 1160, 1740);
    let skin = af_skin::Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    let song = sample_song();

    // 1) 独立计时器岛被用户拖拽到左侧自定义位置（Anchor::Start, offset=540）：
    //    有媒体与无媒体均使用同一套布局，timer 岛坐标纹丝不动，绝不跳回右侧。
    let mut prefs = timer_enabled_prefs();
    let mut moved_layout = prefs.effective_taskbar_layout("primary");
    if let Surface::Taskbar { islands } = &mut moved_layout.surface {
        let timer = islands.iter_mut().find(|i| i.id == "timer").unwrap();
        timer.anchor = Anchor::Start;
        timer.offset_dip = 540;
    }
    prefs = prefs.with_taskbar_layout("primary", Some(moved_layout));
    let mut side = None;
    let islands = prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side);
    let solved = solve(&probe, &islands).expect("solve moved timer");
    let timer_span = solved
        .islands
        .iter()
        .find(|p| p.id == "timer")
        .unwrap()
        .span;
    assert!(
        timer_span.start < 760,
        "moved timer island must remain on left side, got {timer_span:?}"
    );

    // 2) 计时器被手动合并进 main 岛：无媒体时 main 仅收缩媒体块宽度，同岛计时器留在原位正常显示。
    let mut merged_prefs = timer_enabled_prefs();
    let mut merged_layout = merged_prefs.effective_taskbar_layout("primary");
    if let Surface::Taskbar { islands } = &mut merged_layout.surface {
        islands.retain(|i| i.id != "timer");
        islands[0].blocks.push(Block {
            unit: Unit::Timer,
            visible: true,
            steps: 3,
        });
    }
    merged_prefs = merged_prefs.with_taskbar_layout("primary", Some(merged_layout));
    let merged_blocks = island_blocks(&merged_prefs, "primary", "main");
    let opts_media = FrameOptions::from_prefs(&merged_prefs, &skin, true, false, None, 1);
    let opts_idle = FrameOptions::from_prefs(&merged_prefs, &skin, false, false, None, 1);
    let with_media = Frame::new_with_options(
        rect(120, 4, 600, 40),
        false,
        96,
        Some(&song),
        &Composition::new(&merged_blocks, true),
        opts_media,
    )
    .expect("merged with media");
    let without_media = Frame::new_with_options(
        rect(120, 4, 600, 40),
        false,
        96,
        None,
        &Composition::new(&merged_blocks, false),
        opts_idle,
    )
    .expect("merged without media");
    assert!(
        without_media.timer.is_some(),
        "merged timer must stay visible without media"
    );
    assert_eq!(
        without_media.body.x, with_media.body.x,
        "merged island must not teleport"
    );
    assert!(
        without_media.body.w < with_media.body.w,
        "merged island must shrink media block width when no media"
    );
}

#[test]
fn quick_controls_wysiwyg_between_normal_and_edit_mode_and_detachable() {
    let skin = af_skin::Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    let song = sample_song();
    let prefs = Preferences::default();

    // 1) 默认未勾选常驻播控/音频按钮：正常模式与编辑模式均不凭空出现幽灵按钮（100% 所见即所得）。
    let default_blocks = island_blocks(&prefs, "primary", "main");
    let comp = Composition::new(&default_blocks, true);
    let normal_opts = FrameOptions::from_prefs(&prefs, &skin, true, false, None, 1);
    let edit_opts = FrameOptions::from_prefs(&prefs, &skin, true, true, None, 1);
    let normal_frame = Frame::new_with_options(
        rect(0, 0, 520, 40),
        false,
        96,
        Some(&song),
        &comp,
        normal_opts,
    )
    .expect("normal frame");
    let edit_frame = Frame::new_with_options(
        rect(0, 0, 520, 40),
        false,
        96,
        Some(&song),
        &comp,
        edit_opts,
    )
    .expect("edit frame");
    assert!(normal_frame.buttons.is_empty());
    assert!(edit_frame.buttons.is_empty());

    // 2) 勾选全部常驻快捷控制按钮（播控 + 音量 + 麦克风 + 扬声器 + 队列扩展位）：
    //    正常模式与编辑模式完全一致可见。
    let all_quick_blocks = vec![
        Block {
            unit: Unit::Cover,
            visible: true,
            steps: 1,
        },
        Block {
            unit: Unit::TrackText,
            visible: true,
            steps: 3,
        },
        Block {
            unit: Unit::Playback,
            visible: true,
            steps: 2,
        },
        Block {
            unit: Unit::AppVolume,
            visible: true,
            steps: 1,
        },
        Block {
            unit: Unit::InputDevice,
            visible: true,
            steps: 1,
        },
        Block {
            unit: Unit::OutputDevice,
            visible: true,
            steps: 1,
        },
        Block {
            unit: Unit::Queue,
            visible: true,
            steps: 1,
        },
    ];
    let quick_comp = Composition::new(&all_quick_blocks, true);
    let normal_quick = Frame::new_with_options(
        rect(0, 0, 560, 40),
        false,
        96,
        Some(&song),
        &quick_comp,
        normal_opts,
    )
    .expect("normal quick");
    let edit_quick = Frame::new_with_options(
        rect(0, 0, 560, 40),
        false,
        96,
        Some(&song),
        &quick_comp,
        edit_opts,
    )
    .expect("edit quick");
    assert_eq!(normal_quick.buttons.len(), edit_quick.buttons.len());
    assert_eq!(normal_quick.buttons.len(), 7);
    let icons: Vec<Icon> = normal_quick.buttons.iter().map(|b| b.icon).collect();
    assert!(icons.contains(&Icon::Previous));
    assert!(icons.contains(&Icon::Pause));
    assert!(icons.contains(&Icon::Next));
    assert!(icons.contains(&Icon::ApplicationVolume));
    assert!(icons.contains(&Icon::InputDevice));
    assert!(icons.contains(&Icon::OutputDevice));
    assert!(icons.contains(&Icon::Queue));

    // 3) 独立拆岛：单个常驻快捷按钮（如音量）作为独立岛在无媒体/有媒体均可独立渲染。
    let detached_vol = vec![Block {
        unit: Unit::AppVolume,
        visible: true,
        steps: 1,
    }];
    let vol_frame = Frame::new_with_options(
        rect(0, 0, 48, 40),
        false,
        96,
        None,
        &Composition::new(&detached_vol, false),
        FrameOptions::from_prefs(&prefs, &skin, false, false, None, 1),
    )
    .expect("detached volume island");
    assert_eq!(vol_frame.buttons.len(), 1);
    assert_eq!(vol_frame.buttons[0].icon, Icon::ApplicationVolume);
}
