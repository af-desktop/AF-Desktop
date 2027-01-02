use std::time::Duration;

use af_contract::{
    settings::{TimerSizeTier, TimerVisualStyle},
    timer::{Mode, PomodoroConfig, PomodoroPhase, Snapshot, State},
};
use af_motion::MotionPolicy;
use af_render::{Frame, Rect};
use af_skin::{BuiltinSkinId, ControlState, IconId, Skin};

use super::*;

fn base_countdown(state: State, elapsed_ms: u64, target_ms: u64, anchor: Option<i64>) -> Snapshot {
    Snapshot {
        sequence: 1,
        generation: 1,
        mode: Mode::Countdown {
            duration_ms: target_ms,
        },
        state,
        phase: None,
        completed_focus_count: 0,
        elapsed_ms,
        target_ms: Some(target_ms),
        remaining_ms: Some(target_ms.saturating_sub(elapsed_ms)),
        anchor_unix_ms: anchor,
        ..Default::default()
    }
}

#[test]
fn format_timer_digits_rounds_down_and_switches_to_hours() {
    assert_eq!(format_timer_digits(0), "00:00");
    assert_eq!(format_timer_digits(999), "00:00");
    assert_eq!(format_timer_digits(1_000), "00:01");
    assert_eq!(format_timer_digits(65_999), "01:05");
    assert_eq!(format_timer_digits(25 * 60 * 1_000), "25:00");
    assert_eq!(format_timer_digits(3_599_999), "59:59");
    assert_eq!(format_timer_digits(3_600_000), "1:00:00");
    assert_eq!(
        format_timer_digits((2 * 3_600 + 5 * 60 + 9) * 1_000 + 500),
        "2:05:09"
    );
    assert_eq!(format_timer_digits(24 * 3_600 * 1_000), "24:00:00");
}

#[test]
fn resolve_timer_display_covers_all_modes_states_and_phases() {
    let idle = Snapshot::default();
    let d_idle = resolve_timer_display(&idle, 10_000);
    assert_eq!(d_idle.digits, "25:00");
    assert_eq!(d_idle.progress, Some(0.0));
    assert_eq!(d_idle.remaining_ms, Some(25 * 60 * 1_000));
    assert!(!d_idle.is_final_countdown_pulse());
    assert_eq!(d_idle.mode_label, "倒计时");
    assert_eq!(d_idle.state_label, "就绪");
    assert_eq!(d_idle.phase_badge, "");
    assert_eq!(d_idle.icon, IconId::Timer);

    let running = base_countdown(State::Running, 10_000, 60_000, Some(1_000));
    let d_run = resolve_timer_display(&running, 16_000);
    assert_eq!(d_run.digits, "00:35");
    assert_eq!(d_run.remaining_ms, Some(35_000));
    assert!(!d_run.is_final_countdown_pulse());
    assert!((d_run.progress.unwrap() - (25.0 / 60.0)).abs() < 1e-4);

    let final_10s = base_countdown(State::Running, 52_000, 60_000, Some(1_000));
    let d_pulse = resolve_timer_display(&final_10s, 1_000);
    assert_eq!(d_pulse.remaining_ms, Some(8_000));
    assert!(d_pulse.is_final_countdown_pulse());

    let paused = base_countdown(State::Paused, 55_000, 60_000, Some(1_000));
    let d_pause = resolve_timer_display(&paused, 50_000);
    assert_eq!(d_pause.digits, "00:05");
    assert!(!d_pause.is_final_countdown_pulse());

    let completed = base_countdown(State::Completed, 60_000, 60_000, None);
    let d_done = resolve_timer_display(&completed, 90_000);
    assert_eq!(d_done.digits, "00:00");
    assert_eq!(d_done.progress, Some(1.0));
    assert_eq!(d_done.remaining_ms, Some(0));
    assert!(!d_done.is_final_countdown_pulse());

    for (phase, expected_badge) in [
        (PomodoroPhase::Focus, "专注"),
        (PomodoroPhase::ShortBreak, "短休"),
        (PomodoroPhase::LongBreak, "长休"),
    ] {
        let pomo = Snapshot {
            mode: Mode::Pomodoro(PomodoroConfig {
                long_break_every: 4,
                ..Default::default()
            }),
            state: State::Running,
            phase: Some(phase),
            completed_focus_count: 3,
            elapsed_ms: 0,
            target_ms: Some(300_000),
            remaining_ms: Some(300_000),
            anchor_unix_ms: Some(0),
            ..Default::default()
        };
        let d_pomo = resolve_timer_display(&pomo, 150_000);
        assert_eq!(d_pomo.phase_badge, expected_badge);
        assert_eq!(d_pomo.long_break_every, 4);
        assert_eq!(d_pomo.completed_focus_count, 3);
        assert!(d_pomo.is_pomodoro && !d_pomo.is_stopwatch);
    }

    let sw = Snapshot {
        mode: Mode::Stopwatch,
        state: State::Running,
        elapsed_ms: 5_000,
        target_ms: None,
        remaining_ms: None,
        anchor_unix_ms: Some(1_000),
        ..Default::default()
    };
    let d_sw = resolve_timer_display(&sw, 8_400);
    assert_eq!(d_sw.mode_label, "正计时");
    assert_eq!(d_sw.digits, "00:12");
    assert_eq!(d_sw.progress, None);
    assert!(!d_sw.is_final_countdown_pulse());
}

#[test]
fn next_timer_tick_delay_ms_returns_none_when_inactive_and_clamps_when_running() {
    assert_eq!(next_timer_tick_delay_ms(&Snapshot::default(), 0), None);
    assert_eq!(
        next_timer_tick_delay_ms(
            &base_countdown(State::Paused, 5_000, 60_000, Some(0)),
            1_000
        ),
        None
    );
    let cd = base_countdown(State::Running, 0, 60_000, Some(1_000));
    assert_eq!(next_timer_tick_delay_ms(&cd, 1_000), Some(1_000));
    assert_eq!(next_timer_tick_delay_ms(&cd, 1_650), Some(351));
    assert_eq!(next_timer_tick_delay_ms(&cd, 1_999), Some(16));
    assert_eq!(next_timer_tick_delay_ms(&cd, 61_000), Some(16));
}

#[test]
fn timer_status_color_respects_states_and_high_contrast() {
    let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let hc = Skin::builtin(BuiltinSkinId::HighContrast);
    let running = resolve_timer_display(&base_countdown(State::Running, 0, 60_000, Some(0)), 0);
    let paused = resolve_timer_display(&base_countdown(State::Paused, 10_000, 60_000, None), 0);
    let completed =
        resolve_timer_display(&base_countdown(State::Completed, 60_000, 60_000, None), 0);

    assert_eq!(timer_status_color(&running, &dark), dark.colors.accent);
    assert_eq!(timer_status_color(&paused, &dark), dark.colors.warning);
    assert_eq!(timer_status_color(&completed, &dark), dark.colors.success);
    for data in [&running, &paused, &completed] {
        assert_eq!(timer_status_color(data, &hc), hc.colors.foreground);
    }
}

#[test]
fn build_taskbar_timer_control_sets_tips_and_gestures_by_mode() {
    let rect = Rect::new(0.0, 0.0, 96.0, 32.0);
    let pomo = Snapshot {
        mode: Mode::Pomodoro(PomodoroConfig::default()),
        state: State::Running,
        phase: Some(PomodoroPhase::Focus),
        elapsed_ms: 0,
        target_ms: Some(1_500_000),
        remaining_ms: Some(1_500_000),
        anchor_unix_ms: Some(0),
        ..Default::default()
    };
    let pomo_data = resolve_timer_display(&pomo, 0);
    let ctrl = build_taskbar_timer_control("timer", rect, &pomo_data, ControlState::Hover);
    assert_eq!(ctrl.icon, IconId::Repeat);
    assert!(ctrl.gestures.on_click && ctrl.gestures.on_wheel && ctrl.gestures.on_right_click);
    assert_eq!(
        ctrl.tip.resolve(true),
        (
            "番茄钟·专注 25:00（运行中）",
            Some("左键启停 · 滚轮 ±1 分钟 · 右键复位/预设")
        )
    );
}

#[test]
fn preferred_width_dip_scales_with_digits_font_and_visual_style() {
    let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let compact5 = TaskbarTimerView::exact_width_dip(TimerSizeTier::Compact, 5, &skin);
    let (pref5, min5) = TaskbarTimerView::preferred_width_dip(5, &skin);
    let (pref_ring, _) = TaskbarTimerView::preferred_width_dip_for_style(
        TimerSizeTier::Standard,
        TimerVisualStyle::MiniRing,
        5,
        &skin,
    );
    let (pref7, min7) = TaskbarTimerView::preferred_width_dip(7, &skin);
    assert!(compact5 < pref5);
    assert!(
        pref_ring > pref5,
        "MiniRing should reserve space for vector ring"
    );
    assert!((56.0..=70.0).contains(&compact5));
    assert!((70.0..=92.0).contains(&pref5));
    assert!(min5 <= pref5 && pref7 > pref5 && min7 >= min5);

    skin.typography.metric_value_dip *= 1.2;
    let (pref5_large, _) = TaskbarTimerView::preferred_width_dip(5, &skin);
    assert!(pref5_large > pref5);
}

#[test]
fn taskbar_timer_view_styles_pomodoro_meta_and_reduced_motion_pulse() {
    let pomo_final = Snapshot {
        mode: Mode::Pomodoro(PomodoroConfig::default()),
        state: State::Running,
        phase: Some(PomodoroPhase::Focus),
        completed_focus_count: 2,
        elapsed_ms: 53_000,
        target_ms: Some(60_000),
        remaining_ms: Some(7_000),
        anchor_unix_ms: Some(0),
        ..Default::default()
    };
    let data = resolve_timer_display(&pomo_final, 0);
    assert!(data.is_final_countdown_pulse());

    let rect = Rect::new(0.0, 0.0, 96.0, 42.0);
    let active_pulse = TaskbarTimerView::new(rect, &data)
        .pulse_phase(0.25)
        .motion_policy(MotionPolicy::Standard)
        .final_pulse_strength();
    let reduced_pulse = TaskbarTimerView::new(rect, &data)
        .pulse_phase(0.25)
        .motion_policy(MotionPolicy::Reduced)
        .final_pulse_strength();
    assert!(active_pulse > 0.5);
    assert_eq!(reduced_pulse, 0.0);

    for skin_id in BuiltinSkinId::ALL {
        let skin = Skin::builtin(skin_id);
        for style in TimerVisualStyle::ALL {
            for vertical in [false, true] {
                let target = if vertical {
                    Rect::new(0.0, 0.0, 48.0, 56.0)
                } else {
                    Rect::new(0.0, 0.0, 96.0, 42.0)
                };
                let mut frame = Frame::new(96, Duration::ZERO);
                TaskbarTimerView::new(target, &data)
                    .visual_style(style)
                    .pulse_phase(0.25)
                    .vertical(vertical)
                    .draw(&mut frame, &skin);
            }
        }
        // Degenerate rects are safely ignored
        let mut frame = Frame::new(96, Duration::ZERO);
        for bad in [
            Rect::new(0.0, 0.0, 0.0, 32.0),
            Rect::new(f32::NAN, 0.0, 96.0, 32.0),
        ] {
            TaskbarTimerView::new(bad, &data).draw(&mut frame, &skin);
        }
    }
}
