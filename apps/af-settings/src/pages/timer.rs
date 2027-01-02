use af_contract::{
    plugins::builtin_catalog,
    settings::{
        DesktopCardPlacement, PluginAccentOverride, Scope, TimerSizeTier, TimerVisualStyle,
    },
};
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement as _, Styled as _,
    component::{ActiveTheme as _, StyledExt as _},
    div,
};

use super::{PageCtx, active_card_by_id, mutate_card_by_id};
use crate::{text, ui, window::SliderKey};

const TIMER_CARD_ID: &str = "timer_card";

fn default_timer_card_placement() -> DesktopCardPlacement {
    DesktopCardPlacement {
        card_id: TIMER_CARD_ID.into(),
        display_id: "primary".into(),
        width_dip: 268.0,
        height_dip: 196.0,
        show_lyrics: false,
        ..Default::default()
    }
}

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
    let timer = &ctx.draft.timer;
    let enabled = timer.enabled;
    let controls_disabled = !ctx.editable || !enabled;

    let owner_enabled = ctx.owner.clone();
    let owner_taskbar = ctx.owner.clone();
    let owner_size_tier = ctx.owner.clone();
    let owner_visual_style = ctx.owner.clone();
    let owner_card = ctx.owner.clone();
    let owner_accent = ctx.owner.clone();
    let owner_surface = ctx.owner.clone();
    let owner_card_accent = ctx.owner.clone();
    let owner_auto = ctx.owner.clone();
    let owner_notify = ctx.owner.clone();
    let owner_sound = ctx.owner.clone();
    let timer_card_accent = active_card_by_id(ctx.draft, TIMER_CARD_ID)
        .map(|c| c.accent_override.clone())
        .unwrap_or(PluginAccentOverride::FollowGlobal);

    let mut primary_rows = vec![
        ui::toggle_row(
            "timer-enabled",
            ctx.tr(text::TIMER_ENABLED),
            Some(ctx.tr(text::TIMER_ENABLED_HINT).into()),
            enabled,
            !ctx.editable,
            None,
            move |next, _, cx| {
                let _ = owner_enabled.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        draft.timer.enabled = next;
                        if let Some(manifest) =
                            builtin_catalog().into_iter().find(|m| m.id == "timer")
                        {
                            draft.plugins.set_state(&manifest, true, next);
                        }
                    });
                });
            },
            cx,
        ),
        ui::toggle_row(
            "timer-show-taskbar",
            ctx.tr(text::TIMER_SHOW_TASKBAR),
            None,
            timer.show_in_taskbar,
            controls_disabled,
            None,
            move |next, _, cx| {
                let _ = owner_taskbar.update(cx, |view, cx| {
                    view.edit(cx, |draft| draft.timer.show_in_taskbar = next);
                });
            },
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::TIMER_SIZE_TIER),
            Some(ctx.tr(text::TIMER_SIZE_TIER_HINT).into()),
            ui::choice_pills(
                "timer-size-tier",
                timer.size_tier,
                vec![
                    (
                        TimerSizeTier::Compact,
                        ctx.tr(text::TIMER_SIZE_COMPACT).into(),
                    ),
                    (
                        TimerSizeTier::Standard,
                        ctx.tr(text::TIMER_SIZE_STANDARD).into(),
                    ),
                ],
                controls_disabled,
                move |tier, _, cx| {
                    let _ = owner_size_tier.update(cx, |view, cx| {
                        view.edit(cx, |draft| draft.timer.size_tier = tier);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::TIMER_VISUAL_STYLE),
            None,
            ui::choice_pills(
                "timer-visual-style",
                timer.visual_style,
                vec![
                    (
                        TimerVisualStyle::MinimalLine,
                        ctx.tr(text::TIMER_STYLE_MINIMAL_LINE).into(),
                    ),
                    (
                        TimerVisualStyle::MiniRing,
                        ctx.tr(text::TIMER_STYLE_MINI_RING).into(),
                    ),
                    (
                        TimerVisualStyle::CapsuleFill,
                        ctx.tr(text::TIMER_STYLE_CAPSULE_FILL).into(),
                    ),
                ],
                controls_disabled,
                move |style, _, cx| {
                    let _ = owner_visual_style.update(cx, |view, cx| {
                        view.edit(cx, |draft| draft.timer.visual_style = style);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::toggle_row(
            "timer-show-desktop-card",
            ctx.tr(text::TIMER_SHOW_DESKTOP_CARD),
            None,
            timer.show_desktop_card,
            controls_disabled,
            None,
            move |next, _, cx| {
                let _ = owner_card.update(cx, |view, cx| {
                    view.edit(cx, |draft| draft.timer.show_desktop_card = next);
                });
            },
            cx,
        ),
    ];
    primary_rows.push(ui::plugin_surface_override_row(
        "timer-surface-override",
        timer.surface_override,
        controls_disabled,
        ctx.locale,
        move |next, _, cx| {
            let _ = owner_surface.update(cx, |view, cx| {
                view.edit(cx, |draft| draft.timer.surface_override = next);
            });
        },
        cx,
    ));
    primary_rows.extend(ui::plugin_accent_override_rows_with_title(
        "timer-accent-override",
        text::TIMER_TASKBAR_ACCENT_OVERRIDE,
        Some(text::PLUGIN_ACCENT_OVERRIDE_HINT),
        &timer.accent_override,
        controls_disabled,
        ctx.locale,
        move |next, _, cx| {
            let _ = owner_accent.update(cx, |view, cx| {
                view.edit(cx, |draft| draft.timer.accent_override = next.clone());
            });
        },
        cx,
    ));
    primary_rows.extend(ui::plugin_accent_override_rows_with_title(
        "timer-card-accent-override",
        text::TIMER_CARD_ACCENT_OVERRIDE,
        Some(text::PLUGIN_ACCENT_OVERRIDE_HINT),
        &timer_card_accent,
        controls_disabled,
        ctx.locale,
        move |next, _, cx| {
            let _ = owner_card_accent.update(cx, |view, cx| {
                view.edit(cx, |draft| {
                    mutate_card_by_id(draft, TIMER_CARD_ID, default_timer_card_placement, |c| {
                        c.accent_override = next.clone()
                    });
                });
            });
        },
        cx,
    ));
    let primary_card = ui::card_group(primary_rows, cx);

    let rhythm_card = ui::card_group(
        vec![
            ctx.slider_row(
                "timer-focus-minutes",
                text::TIMER_FOCUS_MINUTES,
                None,
                SliderKey::TimerFocusMinutes,
                format!("{} 分钟", timer.focus_minutes),
                controls_disabled,
                cx,
            ),
            ctx.slider_row(
                "timer-short-break-minutes",
                text::TIMER_SHORT_BREAK_MINUTES,
                None,
                SliderKey::TimerShortBreakMinutes,
                format!("{} 分钟", timer.short_break_minutes),
                controls_disabled,
                cx,
            ),
            ctx.slider_row(
                "timer-long-break-minutes",
                text::TIMER_LONG_BREAK_MINUTES,
                None,
                SliderKey::TimerLongBreakMinutes,
                format!("{} 分钟", timer.long_break_minutes),
                controls_disabled,
                cx,
            ),
            ui::toggle_row(
                "timer-auto-advance",
                ctx.tr(text::TIMER_AUTO_ADVANCE),
                None,
                timer.auto_advance,
                controls_disabled,
                None,
                move |next, _, cx| {
                    let _ = owner_auto.update(cx, |view, cx| {
                        view.edit(cx, |draft| draft.timer.auto_advance = next);
                    });
                },
                cx,
            ),
        ],
        cx,
    );

    let reminder_card = ui::card_group(
        vec![
            ui::toggle_row(
                "timer-notify-complete",
                ctx.tr(text::TIMER_NOTIFY_COMPLETE),
                None,
                timer.notify_on_complete,
                controls_disabled,
                None,
                move |next, _, cx| {
                    let _ = owner_notify.update(cx, |view, cx| {
                        view.edit(cx, |draft| draft.timer.notify_on_complete = next);
                    });
                },
                cx,
            ),
            ui::toggle_row(
                "timer-sound-complete",
                ctx.tr(text::TIMER_SOUND_COMPLETE),
                None,
                timer.sound_on_complete,
                controls_disabled,
                None,
                move |next, _, cx| {
                    let _ = owner_sound.update(cx, |view, cx| {
                        view.edit(cx, |draft| draft.timer.sound_on_complete = next);
                    });
                },
                cx,
            ),
        ],
        cx,
    );

    ui::page_container(
        ctx.tr(text::PAGE_TIMER),
        Some(ctx.reset_button(Scope::Timer, text::RESET_TIMER)),
    )
    .child(primary_card)
    .child(section_heading(ctx.tr(text::TIMER_SECTION_RHYTHM), cx))
    .child(rhythm_card)
    .child(section_heading(ctx.tr(text::TIMER_SECTION_REMINDERS), cx))
    .child(reminder_card)
    .into_any_element()
}
