use af_contract::{
    settings::DesktopCardPlacement,
    timer::{Mode, PomodoroConfig, PomodoroPhase, Snapshot, State},
};
use af_render::Rect as DipRect;
use af_skin::{BuiltinSkinId, Skin};
use af_widgets::resolve_timer_display;

use super::layout::*;
use crate::native::desktop_card::{PixelRect, ResizeEdge};

fn rects_overlap(a: DipRect, b: DipRect) -> bool {
    a.w > 0.0
        && a.h > 0.0
        && b.w > 0.0
        && b.h > 0.0
        && a.x < b.x + b.w - 0.5
        && a.x + a.w > b.x + 0.5
        && a.y < b.y + b.h - 0.5
        && a.y + a.h > b.y + 0.5
}

fn px_rects_overlap(a: PixelRect, b: PixelRect) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

#[test]
fn layout_bounds_non_overlapping_and_min_hit_across_compact_default_and_expanded() {
    for skin_id in BuiltinSkinId::ALL {
        let mut skin = Skin::builtin(skin_id);
        skin.apply_button_icon_size_dip(20.0);
        for mode in TimerCardModeTab::ALL {
            for size in [
                [MIN_WIDTH_DIP, MIN_HEIGHT_DIP],
                [DEFAULT_WIDTH_DIP, DEFAULT_HEIGHT_DIP],
                [420.0, 380.0],
                [MAX_WIDTH_DIP, MAX_HEIGHT_DIP],
            ] {
                let layout = compute_timer_layout_for_mode([12.0, 16.0], size, mode, &skin);
                let outer = layout.outer;
                let mut interactive: Vec<DipRect> = Vec::new();
                for r in layout.tab_rects {
                    if r.w > 0.0 && r.h > 0.0 {
                        assert!(r.h >= 28.0);
                        interactive.push(r);
                    }
                }
                for r in layout.quick_rects {
                    assert!(r.w >= 28.0 && r.h >= 28.0);
                    interactive.push(r);
                }
                for r in layout.action_rects {
                    if r.w > 0.0 && r.h > 0.0 {
                        assert!(r.w >= 28.0 && r.h >= 28.0);
                        interactive.push(r);
                    }
                }
                if let Some(lbl) = layout.task_label_rect {
                    interactive.push(lbl);
                }
                if layout.show_presets {
                    for r in layout.preset_rects {
                        assert!(r.w >= 28.0 && r.h >= 20.0);
                        interactive.push(r);
                    }
                }
                if let Some(extra) = layout.extra_rect {
                    interactive.push(extra);
                }

                for r in &interactive {
                    assert!(r.x >= outer.x - 0.5 && r.x + r.w <= outer.x + outer.w + 0.5);
                    assert!(r.y >= outer.y - 0.5 && r.y + r.h <= outer.y + outer.h + 0.5);
                }
                for i in 0..interactive.len() {
                    for j in (i + 1)..interactive.len() {
                        assert!(
                            !rects_overlap(interactive[i], interactive[j]),
                            "overlap {mode:?} {size:?} {i}:{:?} vs {j}:{:?}",
                            interactive[i],
                            interactive[j]
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn build_controls_covers_presets_task_label_and_stopwatch_lap() {
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let cd_layout = compute_timer_layout_for_mode(
        [0.0, 0.0],
        [360.0, 300.0],
        TimerCardModeTab::Countdown,
        &skin,
    );
    assert!(cd_layout.show_presets && cd_layout.show_task_label && !cd_layout.compact_watch);

    let cd_data = resolve_timer_display(&Snapshot::default(), 0);
    let cd_controls =
        build_timer_card_controls(&cd_layout, TimerCardModeTab::Countdown, false, &cd_data);
    assert!(
        cd_controls
            .iter()
            .any(|c| c.id == TimerCardControlId::TaskLabel)
    );
    assert!(
        cd_controls
            .iter()
            .any(|c| matches!(c.id, TimerCardControlId::Preset(0)))
    );
    for ctrl in &cd_controls {
        let (info, action) = ctrl.tip.resolve(true);
        assert!(!info.trim().is_empty());
        assert!(action.is_some_and(|s| !s.trim().is_empty()));
    }

    // 正计时运行中：第 3 槽启用「计次」且拉大态浮出计次面板
    let sw_layout = compute_timer_layout_for_mode(
        [0.0, 0.0],
        [360.0, 340.0],
        TimerCardModeTab::Stopwatch,
        &skin,
    );
    assert!(sw_layout.show_extra_panel && sw_layout.clear_laps_rect.is_some());
    let sw_snap = Snapshot {
        mode: Mode::Stopwatch,
        state: State::Running,
        target_ms: None,
        remaining_ms: None,
        anchor_unix_ms: Some(0),
        ..Default::default()
    };
    let sw_data = resolve_timer_display(&sw_snap, 1_000);
    let sw_controls =
        build_timer_card_controls(&sw_layout, TimerCardModeTab::Stopwatch, true, &sw_data);
    let lap_ctrl = sw_controls
        .iter()
        .find(|c| c.id == TimerCardControlId::Action(TimerControlSlot::SkipOrLap))
        .expect("lap button");
    assert_ne!(lap_ctrl.state, af_skin::ControlState::Disabled);

    // 缩小精工桌表态
    let compact_layout = compute_timer_layout_for_mode(
        [0.0, 0.0],
        [MIN_WIDTH_DIP, MIN_HEIGHT_DIP],
        TimerCardModeTab::Pomodoro,
        &skin,
    );
    assert!(compact_layout.compact_watch);
    assert!(!compact_layout.show_presets && !compact_layout.show_extra_panel);
    assert!(compact_layout.ring_rect.is_some());
}

#[test]
fn clamp_and_initial_rect_avoid_peers_correctly() {
    let work = PixelRect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1032,
    };
    let (timer_rect, pinned) = resolve_initial_timer_rect(None, work, 96);
    assert!(!pinned);
    assert_eq!(timer_rect.left, 500);
    assert_eq!(timer_rect.right - timer_rect.left, DEFAULT_WIDTH_DIP as i32);

    let too_small = PixelRect {
        left: 500,
        top: 200,
        right: 600,
        bottom: 280,
    };
    let grown = clamp_timer_rect_size(too_small, work, 96, Some(ResizeEdge::Left));
    assert_eq!(grown.right, 600);
    assert_eq!(grown.right - grown.left, MIN_WIDTH_DIP as i32);
    assert_eq!(grown.bottom - grown.top, MIN_HEIGHT_DIP as i32);

    let blocking_peer = PixelRect {
        left: 480,
        top: 24,
        right: 900,
        bottom: 240,
    };
    let (unsaved_rect, _) =
        resolve_initial_timer_rect_avoiding_peers(None, work, 96, &[blocking_peer]);
    assert!(!px_rects_overlap(unsaved_rect, blocking_peer));

    let saved_partial = DesktopCardPlacement {
        card_id: TIMER_CARD_ID.into(),
        display_id: "primary".into(),
        x_dip: 780.0,
        y_dip: 24.0,
        width_dip: DEFAULT_WIDTH_DIP,
        height_dip: DEFAULT_HEIGHT_DIP,
        pinned: true,
        ..Default::default()
    };
    let (kept_rect, kept_pinned) =
        resolve_initial_timer_rect_avoiding_peers(Some(&saved_partial), work, 96, &[blocking_peer]);
    assert!(kept_pinned);
    assert_eq!(kept_rect.left, 780);

    // 番茄钟扩展布局无重叠
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let pomo_layout = compute_timer_layout_for_mode(
        [0.0, 0.0],
        [360.0, 340.0],
        TimerCardModeTab::Pomodoro,
        &skin,
    );
    assert!(pomo_layout.show_extra_panel);
    let pomo = resolve_timer_display(
        &Snapshot {
            mode: Mode::Pomodoro(PomodoroConfig::default()),
            phase: Some(PomodoroPhase::Focus),
            ..Default::default()
        },
        0,
    );
    let controls =
        build_timer_card_controls(&pomo_layout, TimerCardModeTab::Pomodoro, false, &pomo);
    let skip_ctrl = controls
        .iter()
        .find(|c| c.id == TimerCardControlId::Action(TimerControlSlot::SkipOrLap))
        .expect("skip control");
    assert_ne!(skip_ctrl.state, af_skin::ControlState::Disabled);
}
