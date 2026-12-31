use af_contract::{
    StartupState,
    settings::{Language, Mutation, Scope},
};
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement as _, SharedString, Styled as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dialog::{DialogClose, DialogFooter},
        h_flex,
        link::Link,
        scroll::ScrollableElement as _,
    },
    div, px, rems,
};

use super::{GroupId, PageCtx};
use crate::{text, ui, window::confirm_mutation};

pub(crate) fn render(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let app = &ctx.draft.application;
    let startup_state = ctx.view.startup;

    let o_lang = ctx.owner.clone();
    let lang_row = ui::setting_row(
        ctx.tr(text::LANGUAGE),
        None,
        ui::dropdown_select(
            "general-language",
            app.language,
            vec![
                (Language::System, ctx.tr(text::SYSTEM).into()),
                (Language::ZhHans, ctx.tr(text::ZH_HANS).into()),
                (Language::ZhHant, ctx.tr(text::ZH_HANT).into()),
                (Language::En, ctx.tr(text::EN).into()),
                (Language::Vi, ctx.tr(text::VI).into()),
            ],
            !ctx.editable,
            false,
            move |value, _, cx| {
                let _ = o_lang.update(cx, |view, cx| {
                    view.edit(cx, |d| d.application.language = value);
                });
            },
        ),
        None,
        cx,
    );

    let startup_tag = (startup_state == Some(StartupState::Blocked))
        .then(|| ui::status_tag(ctx.tr(text::TAG_STARTUP_BLOCKED), true));
    let startup_desc = match startup_state {
        Some(StartupState::Blocked) => Some(SharedString::from(ctx.tr(text::STARTUP_BLOCKED))),
        Some(StartupState::DifferentCommand) => {
            Some(SharedString::from(ctx.tr(text::STARTUP_OTHER)))
        }
        None => Some(SharedString::from(ctx.tr(text::STARTUP_UNKNOWN))),
        _ => None,
    };
    let o_startup = ctx.owner.clone();
    let startup_row = ui::toggle_row(
        "general-startup",
        ctx.tr(text::STARTUP),
        startup_desc,
        startup_state == Some(StartupState::Enabled),
        !ctx.independent_action
            || !matches!(
                startup_state,
                Some(StartupState::Disabled | StartupState::Enabled)
            ),
        startup_tag,
        move |enabled, _, cx| {
            let _ = o_startup.update(cx, |view, cx| view.set_startup(enabled, cx));
        },
        cx,
    );

    let general_card = ui::card_group(vec![lang_row, startup_row], cx);

    // 个人默认备份、清除与恢复全部默认（破坏性操作弹确认框）
    let locale = ctx.locale;
    let can_action = ctx.independent_action;
    let can_clear = can_action && ctx.view.has_defaults();
    let o_save = ctx.owner.clone();
    let o_save_row = ctx.owner.clone();
    let o_clear = ctx.owner.clone();
    let o_clear_row = ctx.owner.clone();
    let o_reset = ctx.owner.clone();
    let o_reset_row = ctx.owner.clone();
    let backup_card = ui::card_group(
        vec![
            ui::action_row(
                "general-save-defaults-row",
                ctx.tr(text::PERSONAL_DEFAULTS_TITLE),
                Some(ctx.tr(text::SAVE_DEFAULTS_HINT).into()),
                Button::new("save-defaults")
                    .outline()
                    .small()
                    .label(ctx.tr(text::SAVE_DEFAULTS))
                    .disabled(!can_action)
                    .on_click(move |_, _, cx| {
                        let _ = o_save.update(cx, |view, cx| {
                            if view.can_start_independent_action() {
                                view.apply(Mutation::SaveDefaults, cx);
                            }
                        });
                    }),
                None,
                move |_, cx| {
                    if can_action {
                        let _ = o_save_row.update(cx, |view, cx| {
                            if view.can_start_independent_action() {
                                view.apply(Mutation::SaveDefaults, cx);
                            }
                        });
                    }
                },
                cx,
            ),
            ui::action_row(
                "general-clear-defaults-row",
                ctx.tr(text::CLEAR_DEFAULTS_TITLE),
                Some(ctx.tr(text::CLEAR_DEFAULTS_HINT).into()),
                Button::new("clear-defaults")
                    .outline()
                    .small()
                    .label(ctx.tr(text::CLEAR_DEFAULTS))
                    .disabled(!can_clear)
                    .on_click(move |_, window, cx| {
                        confirm_mutation(
                            locale,
                            text::CLEAR_DEFAULTS,
                            text::CLEAR_DEFAULTS_HINT,
                            text::CLEAR_DEFAULTS_ACTION,
                            true,
                            || Mutation::ClearDefaults,
                            window,
                            cx,
                            o_clear.clone(),
                        );
                    }),
                None,
                move |window, cx| {
                    if can_clear {
                        confirm_mutation(
                            locale,
                            text::CLEAR_DEFAULTS,
                            text::CLEAR_DEFAULTS_HINT,
                            text::CLEAR_DEFAULTS_ACTION,
                            true,
                            || Mutation::ClearDefaults,
                            window,
                            cx,
                            o_clear_row.clone(),
                        );
                    }
                },
                cx,
            ),
            ui::action_row(
                "general-reset-all-row",
                ctx.tr(text::RESET_ALL_TITLE),
                Some(ctx.tr(text::RESET_HINT).into()),
                Button::new("reset-all")
                    .danger()
                    .outline()
                    .small()
                    .label(ctx.tr(text::RESET_ALL))
                    .disabled(!can_action)
                    .on_click(move |_, window, cx| {
                        confirm_mutation(
                            locale,
                            text::RESET_ALL,
                            text::RESET_HINT,
                            text::RESET_ACTION,
                            true,
                            || Mutation::Reset { scope: Scope::All },
                            window,
                            cx,
                            o_reset.clone(),
                        );
                    }),
                None,
                move |window, cx| {
                    if can_action {
                        confirm_mutation(
                            locale,
                            text::RESET_ALL,
                            text::RESET_HINT,
                            text::RESET_ACTION,
                            true,
                            || Mutation::Reset { scope: Scope::All },
                            window,
                            cx,
                            o_reset_row.clone(),
                        );
                    }
                },
                cx,
            ),
        ],
        cx,
    );

    // 诊断与安全模式
    let exporting = ctx.view.exporting;
    let o_logs = ctx.owner.clone();
    let o_logs_row = ctx.owner.clone();
    let o_export = ctx.owner.clone();
    let o_export_row = ctx.owner.clone();
    let o_safe = ctx.owner.clone();
    let o_safe_row = ctx.owner.clone();
    let diagnostics_card = ui::card_group(
        vec![
            ui::action_row(
                "general-open-logs-row",
                ctx.tr(text::DIAGNOSTICS_LOGS),
                None,
                Button::new("open-logs")
                    .outline()
                    .small()
                    .label(ctx.tr(text::OPEN_LOGS_DIR))
                    .on_click(move |_, _, cx| {
                        let _ = o_logs.update(cx, |view, cx| view.open_logs(cx));
                    }),
                None,
                move |_, cx| {
                    let _ = o_logs_row.update(cx, |view, cx| view.open_logs(cx));
                },
                cx,
            ),
            ui::action_row(
                "general-export-diagnostics-row",
                ctx.tr(text::DIAGNOSTICS_EXPORT),
                None,
                Button::new("export-diagnostics")
                    .outline()
                    .small()
                    .loading(exporting)
                    .disabled(exporting)
                    .label(ctx.tr(text::DIAGNOSTICS_EXPORT))
                    .on_click(move |_, _, cx| {
                        let _ = o_export.update(cx, |view, cx| view.export_diagnostics(cx));
                    }),
                None,
                move |_, cx| {
                    if !exporting {
                        let _ = o_export_row.update(cx, |view, cx| view.export_diagnostics(cx));
                    }
                },
                cx,
            ),
            ui::action_row(
                "general-open-safe-mode-row",
                ctx.tr(text::SAFE_MODE),
                None,
                Button::new("open-safe-mode")
                    .outline()
                    .small()
                    .label(ctx.tr(text::OPEN_SAFE_MODE))
                    .on_click(move |_, _, cx| {
                        let _ = o_safe.update(cx, |view, cx| view.open_safe_mode(cx));
                    }),
                None,
                move |_, cx| {
                    let _ = o_safe_row.update(cx, |view, cx| view.open_safe_mode(cx));
                },
                cx,
            ),
        ],
        cx,
    );

    // 折叠关于
    let license_title = ctx.tr(text::LICENSE_DIALOG_TITLE);
    let notices_title = ctx.tr(text::NOTICES_DIALOG_TITLE);
    let close_label = ctx.tr(text::CLOSE);
    let mut about_rows = vec![
        ui::setting_row(
            ctx.tr(text::VERSION),
            None,
            SharedString::from(env!("CARGO_PKG_VERSION")),
            None,
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::OPEN_SOURCE_LICENSES),
            Some(SharedString::from("GPL-3.0-only")),
            h_flex()
                .gap_2()
                .child(
                    Button::new("view-license")
                        .outline()
                        .small()
                        .label(ctx.tr(text::VIEW_LICENSE))
                        .on_click(move |_, window, cx| {
                            open_notice_dialog(
                                window,
                                cx,
                                "notice-license-scroll",
                                license_title,
                                af_skin::brand::LICENSE_TEXT,
                                close_label,
                            );
                        }),
                )
                .child(
                    Button::new("view-third-party-notices")
                        .outline()
                        .small()
                        .label(ctx.tr(text::VIEW_THIRD_PARTY_NOTICES))
                        .on_click(move |_, window, cx| {
                            open_notice_dialog(
                                window,
                                cx,
                                "notice-third-party-scroll",
                                notices_title,
                                af_skin::brand::THIRD_PARTY_NOTICES_TEXT,
                                close_label,
                            );
                        }),
                ),
            None,
            cx,
        ),
    ];
    if let Some(home) = &ctx.view.home {
        about_rows.push(ui::setting_row(
            ctx.tr(text::REPOSITORY),
            None,
            Link::new("link-repository")
                .href(SharedString::from(home.repository.clone()))
                .child(ctx.tr(text::OPEN_REPOSITORY)),
            None,
            cx,
        ));
        about_rows.push(ui::setting_row(
            ctx.tr(text::ISSUES),
            None,
            Link::new("link-issues")
                .href(SharedString::from(home.issues.clone()))
                .child(ctx.tr(text::OPEN_ISSUES)),
            None,
            cx,
        ));
        if !home.contributors.entries.is_empty() {
            let names = home
                .contributors
                .entries
                .iter()
                .map(|e| e.login.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            about_rows.push(ui::setting_row(
                ctx.tr(text::CONTRIBUTORS),
                Some(SharedString::from(names)),
                "",
                None,
                cx,
            ));
        }
    }

    let about_card = ui::collapsible_card(
        "group-general-about",
        IconName::Settings,
        ctx.tr(text::GROUP_ABOUT),
        Some(SharedString::from(format!(
            "v{}",
            env!("CARGO_PKG_VERSION")
        ))),
        None,
        ctx.is_expanded(GroupId::GeneralAbout),
        ctx.toggle_group_cb(GroupId::GeneralAbout),
        about_rows,
        cx,
    );

    ui::page_container(ctx.tr(text::PAGE_GENERAL), None)
        .child(general_card)
        .child(backup_card)
        .child(diagnostics_card)
        .child(about_card)
        .into_any_element()
}

fn open_notice_dialog(
    window: &mut Window,
    cx: &mut App,
    scroll_id: &'static str,
    title: &'static str,
    content: &'static str,
    close_label: &'static str,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let theme = cx.theme();
        let body = div()
            .w_full()
            .h(rems(24.))
            .p_3()
            .rounded(theme.radius)
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .overflow_y_scrollbar()
            .id(scroll_id)
            .child(
                div()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.foreground)
                    .whitespace_normal()
                    .child(SharedString::from(content)),
            );
        dialog
            .w(px(640.))
            .title(title)
            .child(body)
            .footer(DialogFooter::new().child(div().flex_shrink_0().child(
                DialogClose::new().trigger(move |button| button.label(close_label).outline()),
            )))
    });
}
