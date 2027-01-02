//! `--acceptance-export <dir> --section timer` Step 2 计时器岛 3 样式、番茄圆点、末 10 秒脉冲、桌面计时卡 3 形态与灵动到期横幅特写。

use std::{path::Path, time::Duration};

use af_components::Unit;
use af_contract::{
    settings::{
        MetricsLayoutMode, MetricsVisualStyle, PluginSurfaceOverride, SurfaceMode, TimerSizeTier,
        TimerVisualStyle,
    },
    timer::{
        Mode as TimerMode, PomodoroConfig, PomodoroPhase, Snapshot as TimerSnapshot,
        State as TimerState,
    },
};
use af_render::{FontSystem, Frame, Rect as DipRect, Renderer};
use af_skin::{BuiltinSkinId, IconId, Skin};
use af_widgets::{ButtonMotion, MetricSample, resolve_timer_display};

use super::acceptance_export::{
    EXPORT_DPI, MARGIN_DIP, SheetOutput, dip_size_px, render_bar_image, render_bar_image_with_timer,
};
use super::acceptance_export_sections::{
    bar_row_params, comp_of, dark_frosted_prefs, draw_bar_on_strip, draw_heading, save_section,
};
use super::controls::FrameOptions;
use super::desktop_card::SnappedEdges;
use super::export_wallpaper::{self as wp, WallpaperTheme};
use super::media::DecodedCover;
use super::overlays::{
    timer_toast::{TimerToastAction, TimerToastMeta},
    track_toast::{
        TrackToastContent, TrackToastLayout, draw_track_toast_into_with_opacity_and_actions,
    },
};
use super::render::MediaDraw;
use super::timer_card::{
    self as tc, LapEntry, TimerCardContent, TimerCardModeTab, TimerControlVisuals,
    TimerMotionSnapshot,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn export_section_timer(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    dark_cover: Option<&DecodedCover>,
    metrics: &[MetricSample],
) -> Result<SheetOutput, String> {
    let dark_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let now_unix_ms = 1_700_000_000_000_i64;
    let pomo_snap = TimerSnapshot {
        mode: TimerMode::Pomodoro(PomodoroConfig::default()),
        state: TimerState::Running,
        phase: Some(PomodoroPhase::Focus),
        elapsed_ms: 12 * 60 * 1_000,
        remaining_ms: Some(13 * 60 * 1_000),
        target_ms: Some(25 * 60 * 1_000),
        completed_focus_count: 2,
        anchor_unix_ms: Some(now_unix_ms),
        ..Default::default()
    };
    let final_10s_snap = TimerSnapshot {
        mode: TimerMode::Countdown {
            duration_ms: 60 * 1_000,
        },
        state: TimerState::Running,
        phase: None,
        elapsed_ms: 53 * 1_000,
        remaining_ms: Some(7 * 1_000),
        target_ms: Some(60 * 1_000),
        completed_focus_count: 0,
        anchor_unix_ms: Some(now_unix_ms),
        ..Default::default()
    };
    let sw_snap = TimerSnapshot {
        mode: TimerMode::Stopwatch,
        state: TimerState::Running,
        phase: None,
        elapsed_ms: 83_400,
        remaining_ms: None,
        target_ms: None,
        completed_focus_count: 0,
        anchor_unix_ms: Some(now_unix_ms),
        ..Default::default()
    };
    let cd_snap = TimerSnapshot {
        mode: TimerMode::Countdown {
            duration_ms: 25 * 60 * 1_000,
        },
        state: TimerState::Running,
        phase: None,
        elapsed_ms: 9 * 60 * 1_000,
        remaining_ms: Some(16 * 60 * 1_000),
        target_ms: Some(25 * 60 * 1_000),
        completed_focus_count: 0,
        anchor_unix_ms: Some(now_unix_ms),
        ..Default::default()
    };

    let pomo_disp = resolve_timer_display(&pomo_snap, now_unix_ms);
    let sw_disp = resolve_timer_display(&sw_snap, now_unix_ms);
    let cd_disp = resolve_timer_display(&cd_snap, now_unix_ms);

    let timer_comp = comp_of(&[Unit::Timer], false);
    let metrics_comp = comp_of(&[Unit::Metrics], false);

    // 1. 三套视觉样式 + 末 10 秒脉冲
    let style_cases = [
        (
            "MinimalLine（极简线 · 番茄阶段+轮次圆点）",
            TimerVisualStyle::MinimalLine,
            TimerSizeTier::Standard,
            PluginSurfaceOverride::Frosted,
            &pomo_snap,
        ),
        (
            "MiniRing（微圆环 · 矢量弧+状态内核）",
            TimerVisualStyle::MiniRing,
            TimerSizeTier::Standard,
            PluginSurfaceOverride::Frosted,
            &pomo_snap,
        ),
        (
            "CapsuleFill（胶囊充能 · 柔光漫底）",
            TimerVisualStyle::CapsuleFill,
            TimerSizeTier::Standard,
            PluginSurfaceOverride::Frosted,
            &pomo_snap,
        ),
        (
            "末 10 秒呼吸脉冲（FollowGlobal→Frosted）",
            TimerVisualStyle::MiniRing,
            TimerSizeTier::Standard,
            PluginSurfaceOverride::FollowGlobal,
            &final_10s_snap,
        ),
    ];

    let mut rendered_styles = Vec::new();
    for (label, style, tier, ov, snap) in style_cases {
        let mut prefs = dark_frosted_prefs();
        prefs
            .appearance
            .set_surface_mode(SurfaceMode::CoverBackdrop);
        prefs.timer.enabled = true;
        prefs.timer.show_in_taskbar = true;
        prefs.timer.size_tier = tier;
        prefs.timer.visual_style = style;
        prefs.timer.surface_override = ov;
        prefs.metrics.enabled = true;
        prefs.metrics.show_in_taskbar = true;
        prefs.metrics.mode = MetricsLayoutMode::Split;
        prefs.metrics.style = MetricsVisualStyle::Compact;
        prefs.metrics.surface_override = ov;
        let opts = FrameOptions::from_prefs(&prefs, &dark_skin, false, false, None, 2);
        let tp = bar_row_params(
            &dark_skin,
            &prefs,
            None,
            dark_cover,
            &timer_comp,
            None,
            None,
            None,
            metrics,
            opts.timer_pref_dip.max(80.0),
        );
        let t_bar = render_bar_image_with_timer(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            tp,
            Some(snap),
            now_unix_ms,
        )?;
        let mp = bar_row_params(
            &dark_skin,
            &prefs,
            None,
            dark_cover,
            &metrics_comp,
            None,
            None,
            None,
            metrics,
            opts.metrics_pref_dip.max(96.0),
        );
        let m_bar = render_bar_image(bar_draw, renderer, device, queue, fonts, mp)?;
        rendered_styles.push((label, t_bar, m_bar));
    }

    // 2. 桌面计时卡片 3 形态（缩小精工桌表 / 拉大倒计时+预设+任务标签 / 拉大正计时+计次列表）
    let compact_layout = tc::compute_timer_layout_for_mode(
        [MARGIN_DIP + 10.0, 398.0],
        [tc::MIN_WIDTH_DIP, tc::MIN_HEIGHT_DIP],
        TimerCardModeTab::Pomodoro,
        &dark_skin,
    );
    let cd_layout = tc::compute_timer_layout_for_mode(
        [MARGIN_DIP + 258.0, 398.0],
        [336.0, 272.0],
        TimerCardModeTab::Countdown,
        &dark_skin,
    );
    let sw_layout = tc::compute_timer_layout_for_mode(
        [MARGIN_DIP + 622.0, 398.0],
        [360.0, 344.0],
        TimerCardModeTab::Stopwatch,
        &dark_skin,
    );

    let sample_laps = [
        LapEntry::new(3, 83_400, 31_200),
        LapEntry::new(2, 52_200, 28_700),
        LapEntry::new(1, 23_500, 23_500),
    ];

    let mk_visuals = |layout: &tc::TimerCardLayout, is_run: bool, is_pomo: bool, is_sw: bool| {
        let (quick_images, action_images) = tc::rasterize_timer_control_icons(
            renderer, device, queue, EXPORT_DPI, layout, &dark_skin, is_run, is_pomo, is_sw, false,
        );
        TimerControlVisuals {
            tab_motions: [ButtonMotion::default(); tc::TAB_COUNT],
            quick_motions: [ButtonMotion::default(); tc::QUICK_COUNT],
            action_motions: [ButtonMotion::default(); tc::ACTION_COUNT],
            action_disabled: [false, false, if is_sw { !is_run } else { !is_pomo }, false],
            quick_active: [false; tc::QUICK_COUNT],
            quick_images,
            action_images,
        }
    };
    let compact_vis = mk_visuals(&compact_layout, true, true, false);
    let cd_vis = mk_visuals(&cd_layout, true, false, false);
    let sw_vis = mk_visuals(&sw_layout, true, false, true);

    let compact_cap = tc::format_timer_caption(&pomo_disp);
    let cd_cap = tc::format_timer_caption(&cd_disp);
    let sw_cap = tc::format_timer_caption(&sw_disp);

    let compact_content = TimerCardContent {
        display: &pomo_disp,
        active_tab: TimerCardModeTab::Pomodoro,
        pinned: false,
        snapped: SnappedEdges::default(),
        task_label: "专注",
        next_phase_preview: None,
        laps: &[],
        laps_scroll_dip: 0.0,
        motion: TimerMotionSnapshot {
            digits_y: compact_layout.digits_rect.y,
            digits_size: compact_layout.digits_font_dip,
            chrome_alpha: 0.0,
            presets_alpha: 0.0,
            extra_alpha: 0.0,
            ..Default::default()
        },
        hovered_preset: None,
        hovered_task_label: false,
        hovered_clear_laps: false,
    };
    let cd_content = TimerCardContent {
        display: &cd_disp,
        active_tab: TimerCardModeTab::Countdown,
        pinned: false,
        snapped: SnappedEdges::default(),
        task_label: "会议",
        next_phase_preview: None,
        laps: &[],
        laps_scroll_dip: 0.0,
        motion: TimerMotionSnapshot {
            digits_y: cd_layout.digits_rect.y,
            digits_size: cd_layout.digits_font_dip,
            ..Default::default()
        },
        hovered_preset: Some(2),
        hovered_task_label: false,
        hovered_clear_laps: false,
    };
    let sw_content = TimerCardContent {
        display: &sw_disp,
        active_tab: TimerCardModeTab::Stopwatch,
        pinned: false,
        snapped: SnappedEdges::default(),
        task_label: "专注",
        next_phase_preview: None,
        laps: &sample_laps,
        laps_scroll_dip: 0.0,
        motion: TimerMotionSnapshot {
            digits_y: sw_layout.digits_rect.y,
            digits_size: sw_layout.digits_font_dip,
            ..Default::default()
        },
        hovered_preset: None,
        hovered_task_label: false,
        hovered_clear_laps: false,
    };

    // 3. 灵动到期横幅（带任务标签与 3 快捷按钮）
    let toast_layout = TrackToastLayout::compute_for_skin_with_options(&dark_skin, None, true);
    let toast_content = TrackToastContent {
        title: "专注 · 专注已完成".into(),
        artist: "已完成第 2 轮专注，休息一下吧".into(),
        source_label: "计时器提醒".into(),
        icon_override: Some(IconId::Repeat),
        timer_actions: Some(TimerToastMeta {
            phase: Some(PomodoroPhase::Focus),
            completed_focus_count: 2,
        }),
    };
    let timer_svg = af_skin::resolve_icon_svg(dark_skin.icon_pack, IconId::Repeat, None);
    let toast_icon = renderer
        .svg_tinted(
            device,
            queue,
            [32, 32],
            timer_svg.as_bytes(),
            dark_skin.colors.accent,
        )
        .ok();

    let width_dip = 1040.0_f32;
    let height_dip = 780.0_f32;
    let canvas_px = dip_size_px(width_dip, height_dip);
    let wp_img =
        wp::build_wallpaper_image(renderer, device, queue, canvas_px, WallpaperTheme::Dark)?;

    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    wp::draw_wallpaper(
        &mut frame,
        DipRect::new(0.0, 0.0, width_dip, height_dip),
        Some(&wp_img),
        &dark_skin,
    );
    draw_heading(
        &mut frame,
        "Step 2 · 计时器岛 3 样式 / 番茄圆点 / 末 10 秒脉冲 / 桌面计时卡 3 形态 / 灵动到期横幅",
        MARGIN_DIP,
        MARGIN_DIP,
        width_dip - MARGIN_DIP * 2.0,
        14.0,
        &dark_skin,
    );

    let mut y = 58.0_f32;
    for (idx, (label, t_bar, m_bar)) in rendered_styles.iter().enumerate() {
        draw_heading(
            &mut frame,
            label,
            MARGIN_DIP + 10.0,
            y,
            520.0,
            10.5,
            &dark_skin,
        );
        draw_bar_on_strip(&mut frame, t_bar, MARGIN_DIP + 10.0, y + 20.0, &dark_skin);
        if idx == 3 {
            draw_bar_on_strip(&mut frame, m_bar, MARGIN_DIP + 190.0, y + 20.0, &dark_skin);
        }
        y += 78.0;
    }

    draw_heading(
        &mut frame,
        "灵动到期横幅（再来一轮 / +5 分钟 / 关闭）",
        590.0,
        104.0,
        360.0,
        10.5,
        &dark_skin,
    );
    draw_track_toast_into_with_opacity_and_actions(
        &mut frame,
        [590.0, 128.0],
        &toast_layout,
        &toast_content,
        None,
        toast_icon.as_ref(),
        false,
        Some(TimerToastAction::RestartRound),
        None,
        &dark_skin,
        true,
        0.45,
        1.0,
    );

    draw_heading(
        &mut frame,
        "缩小态 · 精工桌表",
        MARGIN_DIP + 10.0,
        374.0,
        220.0,
        10.5,
        &dark_skin,
    );
    draw_heading(
        &mut frame,
        "拉大态 · 倒计时 + 预设 + 标签",
        MARGIN_DIP + 258.0,
        374.0,
        320.0,
        10.5,
        &dark_skin,
    );
    draw_heading(
        &mut frame,
        "拉大态 · 正计时 + 计次列表",
        MARGIN_DIP + 622.0,
        374.0,
        320.0,
        10.5,
        &dark_skin,
    );

    tc::draw_timer_card_into(
        &mut frame,
        &compact_layout,
        &dark_skin,
        &compact_content,
        &compact_cap,
        &compact_vis,
        true,
        0.45,
    );
    tc::draw_timer_card_into(
        &mut frame,
        &cd_layout,
        &dark_skin,
        &cd_content,
        &cd_cap,
        &cd_vis,
        true,
        0.45,
    );
    tc::draw_timer_card_into(
        &mut frame,
        &sw_layout,
        &dark_skin,
        &sw_content,
        &sw_cap,
        &sw_vis,
        true,
        0.45,
    );

    save_section(
        directory,
        "section-timer",
        [width_dip, height_dip],
        &frame,
        renderer,
        device,
        queue,
        fonts,
    )
}
