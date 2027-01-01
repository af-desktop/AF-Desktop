use af_components::{Block, Mode, Unit};
use af_contract::settings::{QuickLaunchMode, QuickLaunchSettings};
use af_taskbar::{
    Anchor, EdgeAlign, Identity, Island, Layout, Placement, Probe, Span, Width, safe_segments,
    solve,
};
use windows::Win32::Foundation::POINT;

use super::{
    controls::{Composition, Frame},
    quick_launch::Selection,
    visual::{Gesture, GestureKind, Panel, Preview},
};
use crate::presentation::{self, Rect};

const fn span(start: i32, end: i32) -> Span {
    Span { start, end }
}
const fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}
const fn pt(x: i32, y: i32) -> POINT {
    POINT { x, y }
}
const fn panel(body: Rect) -> Panel {
    Panel {
        body,
        compact: true,
    }
}
fn main_placement(span: Span, safe: Span) -> Placement {
    Placement {
        id: "main".into(),
        span,
        safe,
    }
}
const fn id(dpi: u32, length_px: i32, thickness_px: i32, vertical: bool) -> Identity {
    Identity {
        hwnd: 1,
        generation: 1,
        dpi,
        length_px,
        thickness_px,
        vertical,
    }
}
fn main_island(offset_dip: f64, min_dip: f64, preferred_dip: f64) -> Island {
    Island {
        id: "main".into(),
        main: true,
        anchor: Anchor::Start,
        edge_align: EdgeAlign::Start,
        offset_dip,
        min_dip,
        preferred_dip,
        width: Width::Fixed,
        weight: 1,
        priority: 10,
        members: vec!["media".into()],
    }
}

fn block(unit: Unit) -> Block {
    let steps = unit.spec().bounds(Mode::Taskbar).expect("bounds").default;
    Block {
        unit,
        visible: true,
        steps,
    }
}

#[test]
fn safe_segments_and_solve_clamp_across_axes_and_reject_degenerate_bounds() {
    assert!(safe_segments(0, &[span(0, 50)]).is_empty() && safe_segments(-10, &[]).is_empty());
    assert_eq!(
        safe_segments(1000, &[span(-50, 120), span(90, 180), span(850, 1200)]),
        vec![span(180, 850)]
    );
    let islands = [main_island(-40.0, 120.0, 200.0)];
    for vertical in [false, true] {
        let mut probe = Probe {
            identity: id(192, 1000, 96, vertical),
            at_ms: 0,
            occupied: vec![span(-50, 100), span(900, 1200)],
            anchors: [(Anchor::Start, 100)].into(),
            anchor_spans: Default::default(),
            alignment: None,
        };
        let layout = solve(&probe, &islands).expect("valid scaled layout");
        assert_eq!(
            (layout.safe.as_slice(), layout.islands[0].span),
            (&[span(100, 900)][..], span(100, 500))
        );
        probe.identity.length_px = 0;
        assert!(solve(&probe, &islands).is_err());
        probe.identity.length_px = 1000;
        probe.identity.thickness_px = 0;
        assert!(solve(&probe, &islands).is_err());
    }
}

#[test]
fn views_bridge_handles_both_axes_and_suppress_grips_on_thin_taskbar() {
    let islands = [main_island(100.0, 100.0, 200.0)];
    for vertical in [false, true] {
        let layout = Layout {
            identity: id(96, 800, 48, vertical),
            safe: vec![span(0, 800)],
            islands: vec![main_placement(span(100, 300), span(0, 800))],
            hidden: vec![],
        };
        let idle = &presentation::views(&layout, &islands, None)[0];
        let hovered = &presentation::views(&layout, &islands, Some("main"))[0];
        let (mg, rg, out) = if vertical {
            ((0, 200), (47, 280), (47, 271))
        } else {
            ((200, 0), (280, 47), (271, 47))
        };
        assert!(!idle.contains(mg.0, mg.1) && hovered.contains(mg.0, mg.1));
        assert!(hovered.contains(rg.0, rg.1) && !hovered.contains(out.0, out.1));
        let thin = Layout {
            identity: id(96, 800, 4, vertical),
            safe: vec![span(0, 20)],
            islands: vec![main_placement(span(10, 11), span(0, 20))],
            hidden: vec![],
        };
        let view = &presentation::views(&thin, &islands, Some("main"))[0];
        let exp = if vertical {
            rect(0, 10, 4, 1)
        } else {
            rect(10, 0, 1, 4)
        };
        assert!(view.move_handle.is_none() && view.resize_handle.is_none() && view.body == exp);
        assert!(view.body.contains(exp.x, exp.y) && !view.body.contains(exp.x + exp.w, exp.y));
    }
}

#[test]
fn rect_and_panel_hit_testing_respect_exact_edges_corners_and_zero_sizes() {
    let bounds = rect(10, 20, 100, 40);
    assert!(bounds.contains(10, 20) && bounds.contains(109, 59));
    for (x, y) in [(9, 20), (10, 19), (110, 59), (109, 60)] {
        assert!(!bounds.contains(x, y));
    }
    assert!(!rect(10, 20, 0, 40).contains(10, 20) && !rect(10, 20, 40, -1).contains(10, 20));
    let p = panel(bounds);
    for (x, y) in [(10, 40), (109, 40), (60, 20), (60, 59), (13, 23)] {
        assert!(p.contains(pt(x, y)), "expected hit at ({x}, {y})");
    }
    for (x, y) in [(9, 40), (110, 40), (60, 19), (60, 60), (10, 20)] {
        assert!(!p.contains(pt(x, y)), "unexpected hit at ({x}, {y})");
    }
    assert!(!panel(rect(10, 20, 0, 0)).contains(pt(10, 20)));

    let idle = Composition::new(&[block(Unit::QuickLaunch)], false);
    for (v, slot) in [
        (false, rect(0, 0, 0, 0)),
        (false, rect(0, 0, 11, 40)),
        (false, rect(0, 0, 200, 11)),
        (true, rect(0, 0, 11, 200)),
    ] {
        assert!(Frame::new(slot, v, 96, None, &idle).is_none());
    }
    let scaled = Frame::new(rect(10, 20, 360, 57), false, 144, None, &idle).expect("scaled frame");
    // 144 DPI 下 30 DIP Hero 槽位 = 45px，加左右各 3px 内边距 = 51px。
    assert_eq!(scaled.body, rect(10, 20, 51, 57));
    let btn = scaled.buttons[0].rect;
    assert!(scaled.body.contains(btn.x, btn.y));
    assert!(scaled.body.contains(btn.x + btn.w - 1, btn.y + btn.h - 1));
    assert_eq!(btn.w, btn.h);
    assert_eq!(btn.w, 45);
}

#[test]
fn shared_track_text_and_lyrics_slot_and_enlarged_cover_sizing() {
    use af_contract::media::{MediaAction, MediaSession, Playback, Track};
    let song = super::media::Song::new(
        "test",
        1,
        &MediaSession {
            key: "k".into(),
            source_id: "cloudmusic.exe".into(),
            generation: 1,
            playback: Playback::Playing,
            track: Some(Track {
                title: "Song".into(),
                artist: "Artist".into(),
                album: String::new(),
                artwork_available: true,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: None,
            commands: vec![MediaAction::Pause],
        },
    );
    let blocks = [
        block(Unit::Cover),
        block(Unit::TrackText),
        block(Unit::Lyrics),
        block(Unit::Spectrum),
        block(Unit::Metrics),
        block(Unit::QuickLaunch),
    ];
    let comp = Composition::new(&blocks, true);
    let opts = super::controls::FrameOptions {
        hide_playback_buttons: true,
        bottom_progress: false,
        ..Default::default()
    };

    // 96 DPI: 360x40 DIP -> 封面 40x40，曲目与歌词共享同一槽位不双倍占宽，无快启按钮。
    let f96 = super::controls::Frame::new_with_options(
        rect(0, 0, 360, 40),
        false,
        96,
        Some(&song),
        &comp,
        opts,
    )
    .expect("96 dpi frame");
    assert_eq!(f96.cover.map(|r| (r.w, r.h)), Some((40, 40)));
    assert!(f96.text.is_some());
    assert_eq!(f96.lyrics, f96.text);
    assert!(f96.spectrum.is_some());
    assert!(f96.metrics.is_some());
    assert!(f96.buttons.is_empty());

    // 144 DPI: 540x60 px (360x40 DIP) -> 封面 60x60 px (40 DIP)。
    let f144 = super::controls::Frame::new_with_options(
        rect(0, 0, 540, 60),
        false,
        144,
        Some(&song),
        &comp,
        opts,
    )
    .expect("144 dpi frame");
    assert_eq!(f144.cover.map(|r| (r.w, r.h)), Some((60, 60)));
    assert_eq!(f144.lyrics, f144.text);
}

#[test]
fn cover_aspect_clamping_and_default_token_widths() {
    use af_contract::media::{MediaAction, MediaSession, Playback, Track};
    let song = super::media::Song::new(
        "test",
        1,
        &MediaSession {
            key: "k".into(),
            source_id: "cloudmusic.exe".into(),
            generation: 1,
            playback: Playback::Playing,
            track: Some(Track {
                title: "Song".into(),
                artist: "Artist".into(),
                album: String::new(),
                artwork_available: true,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
            timeline: None,
            commands: vec![MediaAction::Pause],
        },
    );
    let comp = Composition::new(
        &[
            block(Unit::Cover),
            block(Unit::TrackText),
            block(Unit::Spectrum),
            block(Unit::Metrics),
        ],
        true,
    );
    let ctrl = af_skin::ControlTokens::default();

    // 16:9 封面在 40 DIP 高度下自适应宽约 71 DIP，且默认频谱/监控宽度跟随 ControlTokens。
    let wide_opts = super::controls::FrameOptions {
        hide_playback_buttons: true,
        cover_aspect: Some(16.0 / 9.0),
        ..Default::default()
    };
    let f16_9 = super::controls::Frame::new_with_options(
        rect(0, 0, 400, 40),
        false,
        96,
        Some(&song),
        &comp,
        wide_opts,
    )
    .expect("16:9 frame");
    assert_eq!(f16_9.cover.map(|r| (r.w, r.h)), Some((71, 40)));
    assert_eq!(
        f16_9.spectrum.map(|r| r.w),
        Some(ctrl.spectrum_width_dip.round() as i32)
    );
    assert_eq!(
        f16_9.metrics.map(|r| r.w),
        Some(ctrl.metric_min_width_dip.round() as i32)
    );

    // 超宽 4:1 封面受 1.85 比例上限与 available * 0.32 上限双重约束。
    let ultra_opts = super::controls::FrameOptions {
        hide_playback_buttons: true,
        cover_aspect: Some(4.0),
        ..Default::default()
    };
    let f_wide = super::controls::Frame::new_with_options(
        rect(0, 0, 400, 40),
        false,
        96,
        Some(&song),
        &comp,
        ultra_opts,
    )
    .expect("ultra wide frame on 400px");
    assert_eq!(f_wide.cover.map(|r| (r.w, r.h)), Some((74, 40)));

    let f_narrow = super::controls::Frame::new_with_options(
        rect(0, 0, 200, 40),
        false,
        96,
        Some(&song),
        &comp,
        ultra_opts,
    )
    .expect("ultra wide frame on 200px");
    let narrow_available = (200 - 4) as f32;
    let narrow_cap = (narrow_available * 0.32).max(40.0).round() as i32;
    assert_eq!(f_narrow.cover.map(|r| (r.w, r.h)), Some((narrow_cap, 40)));
    assert!(narrow_cap <= 64);
}

#[test]
fn preview_overlap_clamping_and_cancel_invariants_hold() {
    let mut preview = Preview::new();
    let degenerate = preview.panels((0, 0), 1.0)[0].body;
    assert_eq!((degenerate.x, degenerate.y), (12, 92));
    let overlap = preview.panels((800, 290), 1.0);
    assert_eq!(Preview::hit(overlap, pt(400, 245)), Some(1));
    assert_eq!(Preview::hit(overlap, pt(350, 240)), Some(0));
    let size = (1200, 720);
    let start = preview.panels(size, 1.5)[0].body;
    preview.shift(0, (-2000, -2000), size, 1.5);
    let clamped = preview.panels(size, 1.5)[0].body;
    assert_eq!((clamped.x, clamped.y), (18, 138));
    preview.shift(0, (12, 18), size, 1.5);
    let nudged = preview.panels(size, 1.5)[0].body;
    assert_eq!((nudged.x, nudged.y), (30, 156));
    preview.gesture = Some(Gesture {
        index: 0,
        origin: (0, 0),
        kind: GestureKind::Play,
    });
    assert!(preview.cancel() && preview.cancelled == 0);
    assert_eq!(preview.panels(size, 1.5)[0].body, start);
}

#[test]
fn selection_scroll_handles_empty_single_and_stale_entries_without_panicking() {
    let mut selection = Selection::default();
    let mut settings = QuickLaunchSettings {
        mode: QuickLaunchMode::SelectThenLaunch,
        entries: vec![],
    };
    assert!(!selection.scroll(&settings, 120));
    settings.entries.push(r"C:\Only.exe".into());
    assert!(!selection.scroll(&settings, 120) && !selection.scroll(&settings, -120));
    settings
        .entries
        .extend([r"C:\Second.exe".into(), r"C:\Third.exe".into()]);
    assert!(selection.scroll(&settings, 120));
    assert_eq!(selection.current(&settings), Some(r"C:\Third.exe"));
    settings.entries.pop();
    assert!(selection.scroll(&settings, -120));
    assert_eq!(selection.current(&settings), Some(r"C:\Second.exe"));
}
