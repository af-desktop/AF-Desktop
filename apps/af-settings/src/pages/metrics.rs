use af_contract::{
    plugins::builtin_catalog,
    settings::{MetricKind, MetricsLayoutMode, MetricsVisualStyle, Scope},
};
use gpui_kit::{
    AnyElement, App, ElementId, IntoElement, ParentElement as _, Styled as _,
    component::{ActiveTheme as _, Disableable as _, StyledExt as _, checkbox::Checkbox, h_flex},
    div,
};

use super::PageCtx;
use crate::{text, ui, window::SliderKey};

const METRICS: [(MetricKind, &str, text::Text); 5] = [
    (MetricKind::Cpu, "cpu", text::METRIC_CPU),
    (MetricKind::Memory, "memory", text::METRIC_MEMORY),
    (MetricKind::Gpu, "gpu", text::METRIC_GPU),
    (
        MetricKind::ProcessMemory,
        "process_memory",
        text::METRIC_PROCESS_MEM,
    ),
    (MetricKind::Network, "network", text::METRIC_NETWORK),
];

fn section_heading(label: &'static str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .pt_2()
        .px_1()
        .text_xs()
        .font_medium()
        .text_color(theme.muted_foreground)
        .child(label)
        .into_any_element()
}

pub(crate) fn render(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let metrics = &ctx.draft.metrics;
    let enabled = metrics.enabled;
    let controls_disabled = !ctx.editable || !enabled;

    let owner_enabled = ctx.owner.clone();
    let owner_taskbar = ctx.owner.clone();
    let owner_mode = ctx.owner.clone();
    let owner_style = ctx.owner.clone();

    let primary_card = ui::card_group(
        vec![
            ui::toggle_row(
                "metrics-enabled",
                ctx.tr(text::METRICS_ENABLED),
                Some(ctx.tr(text::METRICS_ENABLED_HINT).into()),
                enabled,
                !ctx.editable,
                None,
                move |next, _, cx| {
                    let _ = owner_enabled.update(cx, |view, cx| {
                        view.edit(cx, |draft| {
                            draft.metrics.enabled = next;
                            if let Some(manifest) =
                                builtin_catalog().into_iter().find(|m| m.id == "metrics")
                            {
                                draft.plugins.set_state(&manifest, true, next);
                            }
                        });
                    });
                },
                cx,
            ),
            ui::toggle_row(
                "metrics-show-taskbar",
                ctx.tr(text::METRICS_SHOW_TASKBAR),
                None,
                metrics.show_in_taskbar,
                controls_disabled,
                None,
                move |next, _, cx| {
                    let _ = owner_taskbar.update(cx, |view, cx| {
                        view.edit(cx, |draft| draft.metrics.show_in_taskbar = next);
                    });
                },
                cx,
            ),
        ],
        cx,
    );

    let active_count = metrics.enabled_metrics.len();
    let mut metric_checks = h_flex().flex_wrap().gap_3();
    for (kind, key_id, label) in METRICS {
        let checked = metrics.enabled_metrics.contains(&kind);
        let locked_last = checked && active_count <= 1;
        let owner = ctx.owner.clone();
        metric_checks = metric_checks.child(
            Checkbox::new((ElementId::from("metric-kind"), key_id))
                .checked(checked)
                .disabled(controls_disabled || locked_last)
                .label(ctx.tr(label))
                .on_change(move |next, _, cx| {
                    let on = *next;
                    let _ = owner.update(cx, |view, cx| {
                        view.edit(cx, |draft| {
                            let list = &mut draft.metrics.enabled_metrics;
                            if on && !list.contains(&kind) {
                                list.push(kind);
                            } else if !on && list.len() > 1 {
                                list.retain(|item| *item != kind);
                            }
                        });
                    });
                }),
        );
    }

    let owner_accent = ctx.owner.clone();
    let owner_surface = ctx.owner.clone();
    let mut display_rows = vec![
        ui::setting_row(ctx.tr(text::METRICS_ITEMS), None, metric_checks, None, cx),
        ui::setting_row(
            ctx.tr(text::METRICS_MODE),
            None,
            ui::choice_pills(
                "metrics-mode",
                metrics.mode,
                vec![
                    (MetricsLayoutMode::Cycle, ctx.tr(text::METRICS_CYCLE).into()),
                    (MetricsLayoutMode::Split, ctx.tr(text::METRICS_SPLIT).into()),
                ],
                controls_disabled,
                move |v, _, cx| {
                    let _ = owner_mode.update(cx, |view, cx| {
                        view.edit(cx, |d| d.metrics.mode = v);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::METRICS_STYLE),
            None,
            ui::dropdown_select(
                "metrics-style",
                metrics.style,
                vec![
                    (
                        MetricsVisualStyle::Compact,
                        ctx.tr(text::METRICS_COMPACT).into(),
                    ),
                    (MetricsVisualStyle::Full, ctx.tr(text::METRICS_FULL).into()),
                    (MetricsVisualStyle::Bar, ctx.tr(text::METRICS_BAR).into()),
                    (MetricsVisualStyle::Ring, ctx.tr(text::METRICS_RING).into()),
                    (MetricsVisualStyle::Line, ctx.tr(text::METRICS_LINE).into()),
                    (MetricsVisualStyle::Area, ctx.tr(text::METRICS_AREA).into()),
                ],
                controls_disabled,
                false,
                move |v, _, cx| {
                    let _ = owner_style.update(cx, |view, cx| {
                        view.edit(cx, |d| d.metrics.style = v);
                    });
                },
            ),
            None,
            cx,
        ),
        ctx.slider_row(
            "metrics-cycle-interval",
            text::METRICS_CYCLE_INTERVAL,
            Some(ctx.tr(text::METRICS_CYCLE_INTERVAL_HINT).into()),
            SliderKey::MetricsCycleIntervalSecs,
            format!("{} s", metrics.cycle_interval_secs),
            controls_disabled || metrics.mode != MetricsLayoutMode::Cycle,
            cx,
        ),
    ];
    display_rows.push(ui::plugin_surface_override_row(
        "metrics-surface-override",
        metrics.surface_override,
        controls_disabled,
        ctx.locale,
        move |next, _, cx| {
            let _ = owner_surface.update(cx, |view, cx| {
                view.edit(cx, |d| d.metrics.surface_override = next);
            });
        },
        cx,
    ));
    display_rows.extend(ui::plugin_accent_override_rows(
        "metrics-accent-override",
        &metrics.accent_override,
        controls_disabled,
        ctx.locale,
        move |next, _, cx| {
            let _ = owner_accent.update(cx, |view, cx| {
                view.edit(cx, |d| d.metrics.accent_override = next);
            });
        },
        cx,
    ));
    let display_card = ui::card_group(display_rows, cx);

    ui::page_container(
        ctx.tr(text::PAGE_METRICS),
        Some(ctx.reset_button(Scope::Metrics, text::RESET_METRICS)),
    )
    .child(primary_card)
    .child(section_heading(ctx.tr(text::METRICS_SECTION_DISPLAY), cx))
    .child(display_card)
    .into_any_element()
}
