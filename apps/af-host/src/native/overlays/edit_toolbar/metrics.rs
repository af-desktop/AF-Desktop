//! 性能监控插件专属内联编辑条（核心监控开关 / 模式切换 / 恢复默认 / 更多设置 / 完成编辑）。

use af_contract::settings::{MetricKind, MetricsLayoutMode};
use af_render::{FontSystem, Rect as DipRect};
use af_skin::Skin;
use af_widgets::ui::{LayoutBounds, LayoutScene, div};

use super::{
    EditToolbarHit, EditToolbarState,
    shell::{
        ChipStyle, TOOLBAR_SEGMENT_PADDING_X_DIP, build_action_button, build_chip,
        build_group_label, build_subtle_text_button, toolbar_v_divider,
    },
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
    (MetricsLayoutMode::Split, "分栏"),
];

pub(super) fn build_scene(
    origin: [f32; 2],
    state: &EditToolbarState,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    let item_gap = skin.spacing.xs_dip;
    let group_gap = skin.spacing.sm_dip;
    let bounds = LayoutBounds::auto().at(origin[0], origin[1]);

    let active_count = state.metrics_enabled.len();
    let mut metric_chips = div()
        .flex_row()
        .items_center()
        .gap(skin.spacing.xxs_dip)
        .shrink_0();
    for (kind, label) in METRIC_OPTIONS {
        let hit = EditToolbarHit::MetricKind(kind);
        let active = state.metrics_enabled.contains(&kind);
        let disabled = active && active_count <= 1;
        metric_chips = metric_chips.child(build_chip(
            label,
            hit,
            ChipStyle {
                active,
                disabled,
                hovered: hovered == Some(hit),
                pressed: pressed == Some(hit),
                padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
            },
            skin,
        ));
    }

    let mut mode_chips = div()
        .flex_row()
        .items_center()
        .gap(skin.spacing.xxs_dip)
        .shrink_0();
    for (mode, label) in METRICS_MODE_OPTIONS {
        let hit = EditToolbarHit::MetricsMode(mode);
        mode_chips = mode_chips.child(build_chip(
            label,
            hit,
            ChipStyle {
                active: state.metrics_mode == mode,
                disabled: false,
                hovered: hovered == Some(hit),
                pressed: pressed == Some(hit),
                padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
            },
            skin,
        ));
    }

    let actions_group = div()
        .flex_row()
        .items_center()
        .gap(item_gap)
        .shrink_0()
        .child(build_subtle_text_button(
            "恢复默认",
            EditToolbarHit::ResetDefault,
            hovered == Some(EditToolbarHit::ResetDefault),
            pressed == Some(EditToolbarHit::ResetDefault),
            skin,
        ))
        .child(build_subtle_text_button(
            "更多设置…",
            EditToolbarHit::MoreSettings,
            hovered == Some(EditToolbarHit::MoreSettings),
            pressed == Some(EditToolbarHit::MoreSettings),
            skin,
        ))
        .child(build_action_button(
            "完成编辑",
            EditToolbarHit::Done,
            hovered == Some(EditToolbarHit::Done),
            pressed == Some(EditToolbarHit::Done),
            skin,
        ));

    let root = div()
        .flex_row()
        .items_center()
        .gap(group_gap)
        .px(skin.spacing.md_dip)
        .py(skin.spacing.sm_dip)
        .child(build_group_label("性能监控", skin))
        .child(toolbar_v_divider(skin, item_gap))
        .child(metric_chips)
        .child(toolbar_v_divider(skin, item_gap))
        .child(mode_chips)
        .child(toolbar_v_divider(skin, item_gap))
        .child(actions_group);

    let scene = root.layout(fonts, skin, bounds);
    let rect = scene.root_rect();
    (rect, scene)
}
