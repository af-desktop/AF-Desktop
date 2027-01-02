//! `--acceptance-export <dir> --section timer` 独立岛表面覆写与桌面计时卡特写导出。

use std::{path::Path, time::Duration};

use af_components::Unit;
use af_contract::{
    settings::{
        MetricsLayoutMode, MetricsVisualStyle, PluginSurfaceOverride, SurfaceMode, TimerSizeTier,
    },
    timer::{
        Mode as TimerMode, PomodoroConfig, PomodoroPhase, Snapshot as TimerSnapshot,
        State as TimerState,
    },
};
use af_render::{FontSystem, Frame, Rect as DipRect, Renderer};
use af_skin::{BuiltinSkinId, Skin};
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
use super::render::MediaDraw;
use super::timer_card::{self as tc, TimerCardContent, TimerCardModeTab, TimerControlVisuals};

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
        elapsed_ms: 6 * 60 * 1_000,
        remaining_ms: Some(19 * 60 * 1_000),
        target_ms: Some(25 * 60 * 1_000),
        completed_focus_count: 2,
        anchor_unix_ms: Some(now_unix_ms),
        ..Default::default()
    };
    let display = resolve_timer_display(&pomo_snap, now_unix_ms);
    let timer_comp = comp_of(&[Unit::Timer], false);
    let metrics_comp = comp_of(&[Unit::Metrics], false);
    let cases = [
        (
            "FollowGlobal（全局 CoverBackdrop → 自动回退 Frosted）",
            PluginSurfaceOverride::FollowGlobal,
            TimerSizeTier::Standard,
        ),
        (
            "Transparent（显式透明）",
            PluginSurfaceOverride::Transparent,
            TimerSizeTier::Standard,
        ),
        (
            "Frosted（显式磨砂 · 紧凑挡 S）",
            PluginSurfaceOverride::Frosted,
            TimerSizeTier::Compact,
        ),
    ];

    let mut rendered_rows = Vec::new();
    for (label, ov, tier) in cases {
        let mut prefs = dark_frosted_prefs();
        prefs
            .appearance
            .set_surface_mode(SurfaceMode::CoverBackdrop);
        prefs.timer.enabled = true;
        prefs.timer.show_in_taskbar = true;
        prefs.timer.size_tier = tier;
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
            opts.timer_pref_dip.max(70.0),
        );
        let t_bar = render_bar_image_with_timer(
            bar_draw,
            renderer,
            device,
            queue,
            fonts,
            tp,
            Some(&pomo_snap),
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
        rendered_rows.push((label, t_bar, m_bar));
    }

    let width_dip = 780.0_f32;
    let height_dip = 540.0_f32;
    let canvas_px = dip_size_px(width_dip, height_dip);
    let wp_img =
        wp::build_wallpaper_image(renderer, device, queue, canvas_px, WallpaperTheme::Dark)?;
    let card_layout = tc::compute_timer_layout_at(
        [MARGIN_DIP + 10.0, 318.0],
        [tc::DEFAULT_WIDTH_DIP, tc::DEFAULT_HEIGHT_DIP],
        &dark_skin,
    );
    let (quick_images, action_images) = tc::rasterize_timer_control_icons(
        renderer,
        device,
        queue,
        EXPORT_DPI,
        &card_layout,
        &dark_skin,
        true,
        true,
        false,
    );
    let caption = tc::format_timer_caption(&display);
    let content = TimerCardContent {
        display: &display,
        active_tab: TimerCardModeTab::Pomodoro,
        pinned: false,
        snapped: SnappedEdges::default(),
    };
    let visuals = TimerControlVisuals {
        tab_motions: [ButtonMotion::default(); tc::TAB_COUNT],
        quick_motions: [ButtonMotion::default(); tc::QUICK_COUNT],
        action_motions: [ButtonMotion::default(); tc::ACTION_COUNT],
        action_disabled: [false; tc::ACTION_COUNT],
        quick_active: [false; tc::QUICK_COUNT],
        quick_images,
        action_images,
    };

    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    wp::draw_wallpaper(
        &mut frame,
        DipRect::new(0.0, 0.0, width_dip, height_dip),
        Some(&wp_img),
        &dark_skin,
    );
    draw_heading(
        &mut frame,
        "Step 1.4 · 独立岛表面覆写（FollowGlobal / Transparent / Frosted）与桌面计时卡",
        MARGIN_DIP,
        MARGIN_DIP,
        width_dip - MARGIN_DIP * 2.0,
        15.0,
        &dark_skin,
    );
    let mut y = 64.0_f32;
    for (label, t_bar, m_bar) in &rendered_rows {
        draw_heading(
            &mut frame,
            label,
            MARGIN_DIP + 10.0,
            y,
            600.0,
            10.5,
            &dark_skin,
        );
        draw_bar_on_strip(&mut frame, t_bar, MARGIN_DIP + 10.0, y + 20.0, &dark_skin);
        draw_bar_on_strip(&mut frame, m_bar, MARGIN_DIP + 160.0, y + 20.0, &dark_skin);
        y += 80.0;
    }
    tc::draw_timer_card_into(
        &mut frame,
        &card_layout,
        &dark_skin,
        &content,
        &caption,
        &visuals,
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
