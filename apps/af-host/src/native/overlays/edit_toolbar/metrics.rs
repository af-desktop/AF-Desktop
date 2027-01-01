//! 性能监控插件专属内联编辑条（2 行，宽度 ≤ 640 DIP）。

use af_contract::settings::{MetricKind, MetricsLayoutMode, MetricsVisualStyle};
use af_render::{FontSystem, Rect as DipRect};
use af_skin::Skin;
use af_widgets::ui::{
    LayoutBounds, LayoutScene, div, group_label, h_divider, primary_action_button, subtle_button,
    toolbar_v_divider,
};

use super::{
    EditToolbarHit, EditToolbarState, ToolbarPulses,
    media_bar_tabs::{chip, cycle, seg, slider},
};

const METRIC_OPTIONS: [(MetricKind, &str); 5] = [
    (MetricKind::Cpu, "CPU"),
    (MetricKind::Memory, "内存"),
    (MetricKind::Gpu, "GPU"),
    (MetricKind::ProcessMemory, "进程"),
    (MetricKind::Network, "网络"),
];

const METRICS_MODE_OPTIONS: [(MetricsLayoutMode, &str); 2] = [
    (MetricsLayoutMode::Cycle, "轮播"),
    (MetricsLayoutMode::Split, "并列"),
];

pub(super) const METRICS_STYLE_PRESETS: [(MetricsVisualStyle, &str); 6] = [
    (MetricsVisualStyle::Compact, "紧凑"),
    (MetricsVisualStyle::Full, "完整"),
    (MetricsVisualStyle::Bar, "条形"),
    (MetricsVisualStyle::Ring, "环形"),
    (MetricsVisualStyle::Line, "折线"),
    (MetricsVisualStyle::Area, "面积"),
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
    let item_gap = skin.spacing.xs_dip;
    let group_gap = skin.spacing.sm_dip;
    let bounds = LayoutBounds::auto().at(origin[0], origin[1]);

    // 第 1 行：性能监控 | 监控项多选（至少保留 1 项不可关）| 轮播/并列
    let active_count = st.metrics_enabled.len();
    let mut metric_chips = div()
        .flex_row()
        .items_center()
        .gap(skin.spacing.xxs_dip)
        .shrink_0();
    for (kind, label) in METRIC_OPTIONS {
        let active = st.metrics_enabled.contains(&kind);
        metric_chips = metric_chips.child(chip(
            label,
            EditToolbarHit::MetricKind(kind),
            active,
            active && active_count <= 1,
            hov,
            prs,
            skin,
        ));
    }
    let row1 = div()
        .flex_row()
        .items_center()
        .gap(group_gap)
        .child(group_label("性能监控", skin))
        .child(toolbar_v_divider(skin))
        .child(metric_chips)
        .child(toolbar_v_divider(skin))
        .child(seg(
            None,
            &METRICS_MODE_OPTIONS,
            st.metrics_mode,
            EditToolbarHit::MetricsMode,
            hov,
            prs,
            skin,
        ));

    // 第 2 行：样式滚轮选 + 轮播间隔滑块 | 恢复默认 + 更多设置… + 完成编辑
    let style_label = METRICS_STYLE_PRESETS[metrics_style_index(st.metrics_style)].1;
    let row2 = div()
        .flex_row()
        .items_center()
        .gap(group_gap)
        .child(cycle(
            Some("样式"),
            style_label,
            EditToolbarHit::MetricsStyleCycle,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(slider(
            EditToolbarHit::MetricsCycleInterval,
            "轮播间隔",
            format!("{}s", st.metrics_cycle_interval_secs),
            i32::from(st.metrics_cycle_interval_secs),
            (2, 30),
            104.0,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(toolbar_v_divider(skin))
        .child(
            div()
                .flex_row()
                .items_center()
                .gap(item_gap)
                .shrink_0()
                .child(subtle_button(
                    "恢复默认",
                    EditToolbarHit::ResetDefault,
                    hov == Some(EditToolbarHit::ResetDefault),
                    prs == Some(EditToolbarHit::ResetDefault),
                    skin,
                ))
                .child(subtle_button(
                    "更多设置…",
                    EditToolbarHit::MoreSettings,
                    hov == Some(EditToolbarHit::MoreSettings),
                    prs == Some(EditToolbarHit::MoreSettings),
                    skin,
                ))
                .child(primary_action_button(
                    "完成编辑",
                    EditToolbarHit::Done,
                    hov == Some(EditToolbarHit::Done),
                    prs == Some(EditToolbarHit::Done),
                    skin,
                )),
        );

    let root = div()
        .flex_col()
        .gap(item_gap)
        .px(skin.spacing.sm_dip)
        .py(skin.spacing.sm_dip)
        .child(row1)
        .child(h_divider(skin))
        .child(row2);

    let scene = root.layout(fonts, skin, bounds);
    let rect = scene.root_rect();
    (rect, scene)
}
