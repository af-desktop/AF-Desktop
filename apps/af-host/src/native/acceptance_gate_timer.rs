//! Step 2 计时器岛 3 样式、末 10 秒脉冲与独立表面覆写离屏像素门禁（从 `acceptance_gate.rs` 拆出）。

use af_components::Unit;
use af_contract::{
    settings::{PluginSurfaceOverride, SurfaceMode, TimerVisualStyle},
    timer::{Mode as TimerMode, Snapshot as TimerSnapshot, State as TimerState},
};

use super::{BarSpec, GateCtx, dark_prefs_with};

pub(super) fn run_timer_style_and_surface_gates(
    ctx: &mut GateCtx<'_>,
    running_pomo: &TimerSnapshot,
    paused_countdown: &TimerSnapshot,
) -> Result<(), String> {
    let dark = dark_prefs_with(|_| {});
    let tb_pomo = ctx.render_bar(&dark, &BarSpec::timer(running_pomo.clone()))?;
    let tb_cd = ctx.render_bar(&dark, &BarSpec::timer(paused_countdown.clone()))?;

    // 独立岛 3 选 1 表面覆写：全局 CoverBackdrop 时 FollowGlobal 自动回退 Frosted，必须与 Transparent 有明显差异。
    let mut standalone_timer = BarSpec::timer(running_pomo.clone());
    standalone_timer.units = &[Unit::Timer];
    standalone_timer.has_media = false;
    let timer_follow = dark_prefs_with(|p| {
        p.timer.enabled = true;
        p.timer.show_in_taskbar = true;
        p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
        p.timer.surface_override = PluginSurfaceOverride::FollowGlobal;
    });
    let timer_trans = dark_prefs_with(|p| {
        p.timer.enabled = true;
        p.timer.show_in_taskbar = true;
        p.appearance.set_surface_mode(SurfaceMode::CoverBackdrop);
        p.timer.surface_override = PluginSurfaceOverride::Transparent;
    });
    let tb_follow = ctx.render_bar(&timer_follow, &standalone_timer)?;
    let tb_trans = ctx.render_bar(&timer_trans, &standalone_timer)?;
    ctx.check_toggle(
        "timer_surface_follow_vs_transparent",
        &tb_follow,
        &tb_trans,
        128,
    );
    ctx.check_toggle("taskbar_timer_pomo_vs_countdown", &tb_pomo, &tb_cd, 64);

    // 计时器岛 3 套视觉样式（MinimalLine / MiniRing / CapsuleFill）与末 10 秒脉冲真实像素差异断言。
    let style_line = dark_prefs_with(|p| {
        p.timer.enabled = true;
        p.timer.show_in_taskbar = true;
        p.timer.visual_style = TimerVisualStyle::MinimalLine;
    });
    let style_ring = dark_prefs_with(|p| {
        p.timer.enabled = true;
        p.timer.show_in_taskbar = true;
        p.timer.visual_style = TimerVisualStyle::MiniRing;
    });
    let style_capsule = dark_prefs_with(|p| {
        p.timer.enabled = true;
        p.timer.show_in_taskbar = true;
        p.timer.visual_style = TimerVisualStyle::CapsuleFill;
    });
    let tb_line = ctx.render_bar(&style_line, &standalone_timer)?;
    let tb_ring = ctx.render_bar(&style_ring, &standalone_timer)?;
    let tb_capsule = ctx.render_bar(&style_capsule, &standalone_timer)?;
    ctx.check_toggle("taskbar_timer_style_line_vs_ring", &tb_line, &tb_ring, 48);
    ctx.check_toggle(
        "taskbar_timer_style_line_vs_capsule",
        &tb_line,
        &tb_capsule,
        48,
    );
    let final_10s = TimerSnapshot {
        mode: TimerMode::Countdown {
            duration_ms: 60_000,
        },
        state: TimerState::Running,
        elapsed_ms: 53_000,
        target_ms: Some(60_000),
        remaining_ms: Some(7_000),
        anchor_unix_ms: Some(0),
        ..Default::default()
    };
    let normal_run = TimerSnapshot {
        mode: TimerMode::Countdown {
            duration_ms: 60_000,
        },
        state: TimerState::Running,
        elapsed_ms: 10_000,
        target_ms: Some(60_000),
        remaining_ms: Some(50_000),
        anchor_unix_ms: Some(0),
        ..Default::default()
    };
    let tb_pulse = ctx.render_bar(&style_line, &BarSpec::timer(final_10s))?;
    let tb_normal = ctx.render_bar(&style_line, &BarSpec::timer(normal_run))?;
    ctx.check_toggle("taskbar_timer_final_10s_pulse", &tb_normal, &tb_pulse, 48);
    Ok(())
}

pub(super) fn run_timer_toolbar_probes(
    ctx: &mut GateCtx<'_>,
    skin: &af_skin::Skin,
    timer_state: &crate::native::overlays::edit_toolbar::EditToolbarState,
    timer_img: &super::RenderedImage,
) -> Result<(), String> {
    let mut timer_compact = timer_state.clone();
    timer_compact.timer_size_tier = af_contract::settings::TimerSizeTier::Compact;
    let timer_compact_img = ctx.render_toolbar(skin, &timer_compact)?;
    ctx.check_toggle(
        "toolbar_timer_tier_compact",
        timer_img,
        &timer_compact_img,
        32,
    );

    let mut timer_ring = timer_state.clone();
    timer_ring.timer_visual_style = TimerVisualStyle::MiniRing;
    let timer_ring_img = ctx.render_toolbar(skin, &timer_ring)?;
    ctx.check_toggle(
        "toolbar_timer_style_mini_ring",
        timer_img,
        &timer_ring_img,
        32,
    );

    let mut timer_capsule = timer_state.clone();
    timer_capsule.timer_visual_style = TimerVisualStyle::CapsuleFill;
    let timer_capsule_img = ctx.render_toolbar(skin, &timer_capsule)?;
    ctx.check_toggle(
        "toolbar_timer_style_capsule_fill",
        timer_img,
        &timer_capsule_img,
        32,
    );

    let mut timer_no_sound = timer_state.clone();
    timer_no_sound.timer_sound_on_complete = false;
    let timer_no_sound_img = ctx.render_toolbar(skin, &timer_no_sound)?;
    ctx.check_toggle(
        "toolbar_timer_sound_toggle",
        timer_img,
        &timer_no_sound_img,
        24,
    );
    Ok(())
}
