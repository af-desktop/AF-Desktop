//! 性能监控插件专属内联编辑浮卡（468 DIP 整齐表单 + 独立配色覆写 + 贴边锁位动作坞）。

use af_contract::settings::{
    MetricKind, MetricsLayoutMode, MetricsVisualStyle, PluginSurfaceOverride,
};
use af_render::{FontSystem, Rect as DipRect};
use af_skin::{FontWeight, Skin, TextSize};
use af_widgets::ui::{
    LayoutScene, div, form_row, ghost_action_button, h_divider, primary_action_button, text,
};

use super::{
    EditToolbarHit, EditToolbarState, ToolbarPulses,
    media_bar::assemble_edit_card,
    media_bar_tabs::{
        append_plugin_accent_rows, chip, chips_wrap, cycle_full, seg_full, slider_full,
    },
};

const METRIC_OPTIONS: [(MetricKind, &str); 5] = [
    (MetricKind::Cpu, "CPU"),
    (MetricKind::Memory, "内存"),
    (MetricKind::Gpu, "GPU"),
    (MetricKind::ProcessMemory, "进程内存"),
    (MetricKind::Network, "网络"),
];

const METRICS_MODE_OPTIONS: [(MetricsLayoutMode, &str); 2] = [
    (MetricsLayoutMode::Cycle, "轮播"),
    (MetricsLayoutMode::Split, "并列"),
];

const SURFACE_OVERRIDE_OPTIONS: [(PluginSurfaceOverride, &str); 3] = [
    (PluginSurfaceOverride::FollowGlobal, "跟随全局"),
    (PluginSurfaceOverride::Transparent, "透明"),
    (PluginSurfaceOverride::Frosted, "磨砂"),
];

pub(super) const METRICS_STYLE_PRESETS: [(MetricsVisualStyle, &str); 6] = [
    (MetricsVisualStyle::Compact, "极简紧凑"),
    (MetricsVisualStyle::Full, "完整文本"),
    (MetricsVisualStyle::Bar, "进度条"),
    (MetricsVisualStyle::Ring, "环形仪表"),
    (MetricsVisualStyle::Line, "折线图"),
    (MetricsVisualStyle::Area, "面积图"),
];

pub(super) fn metrics_style_index(style: MetricsVisualStyle) -> usize {
    METRICS_STYLE_PRESETS
        .iter()
        .position(|(s, _)| *s == style)
        .unwrap_or(0)
}

pub(super) fn build_scene(
    origin: [f32; 2],
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    let active_count = st.metrics_enabled.len();
    let metric_chips = METRIC_OPTIONS
        .iter()
        .map(|&(kind, label)| {
            let active = st.metrics_enabled.contains(&kind);
            chip(
                label,
                EditToolbarHit::MetricKind(kind),
                active,
                active && active_count <= 1,
                hov,
                prs,
                skin,
            )
        })
        .collect();

    let style_label = METRICS_STYLE_PRESETS[metrics_style_index(st.metrics_style)].1;
    let mut rows = vec![
        form_row("监控指标", chips_wrap(metric_chips), skin),
        form_row(
            "展示模式",
            seg_full(
                &METRICS_MODE_OPTIONS,
                st.metrics_mode,
                EditToolbarHit::MetricsMode,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "仪表样式",
            cycle_full(
                style_label,
                EditToolbarHit::MetricsStyleCycle,
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ),
    ];

    if st.metrics_mode == MetricsLayoutMode::Cycle {
        rows.push(form_row(
            "轮播间隔",
            slider_full(
                EditToolbarHit::MetricsCycleInterval,
                format!("{} 秒", st.metrics_cycle_interval_secs),
                i32::from(st.metrics_cycle_interval_secs),
                (2, 30),
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ));
    }

    rows.push(h_divider(skin));
    rows.push(form_row(
        "表面材质",
        seg_full(
            &SURFACE_OVERRIDE_OPTIONS,
            st.metrics_surface_override,
            EditToolbarHit::MetricsSurfaceOverride,
            hov,
            prs,
            skin,
        ),
        skin,
    ));
    append_plugin_accent_rows(
        &mut rows,
        "独立配色",
        &st.metrics_accent,
        EditToolbarHit::MetricsAccentMode,
        EditToolbarHit::MetricsAccentSwatch,
        hov,
        prs,
        skin,
    );

    let dock_bar = div()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .gap(8.0)
        .child(
            text("性能监控 · 专属编辑")
                .text_role(TextSize::ToolbarLabel)
                .weight(FontWeight::Semibold)
                .color(skin.colors.foreground)
                .shrink_0(),
        )
        .child(
            div()
                .flex_row()
                .items_center()
                .gap(5.0)
                .shrink_0()
                .child(ghost_action_button(
                    "恢复默认",
                    EditToolbarHit::ResetDefault,
                    hov == Some(EditToolbarHit::ResetDefault),
                    prs == Some(EditToolbarHit::ResetDefault),
                    skin,
                ))
                .child(ghost_action_button(
                    "更多…",
                    EditToolbarHit::MoreSettings,
                    hov == Some(EditToolbarHit::MoreSettings),
                    prs == Some(EditToolbarHit::MoreSettings),
                    skin,
                ))
                .child(primary_action_button(
                    "完成",
                    EditToolbarHit::Done,
                    hov == Some(EditToolbarHit::Done),
                    prs == Some(EditToolbarHit::Done),
                    skin,
                )),
        );

    assemble_edit_card(origin, st.dock_edge, dock_bar, Some(rows), skin, fonts)
}
