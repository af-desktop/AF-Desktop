use af_contract::{
    plugins::{PluginInstallState, PluginManifest, builtin_catalog},
    settings::Scope,
};
use gpui_kit::{
    AnyElement, App, ElementId, IntoElement, ParentElement as _, SharedString, Styled as _,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        switch::Switch,
    },
    div,
};

use super::{PageCtx, PageId};
use crate::{text, ui};

fn plugin_state_tag(ctx: &PageCtx<'_>, state: PluginInstallState) -> AnyElement {
    match state {
        PluginInstallState::BuiltinEnabled => {
            ui::status_tag(ctx.tr(text::PLUGIN_STATE_BUILTIN_ENABLED), false)
        }
        PluginInstallState::Enabled => ui::status_tag(ctx.tr(text::PLUGIN_STATE_ENABLED), false),
        PluginInstallState::InstalledDisabled => {
            ui::status_tag(ctx.tr(text::PLUGIN_STATE_DISABLED), true)
        }
        PluginInstallState::NotInstalled => {
            ui::status_tag(ctx.tr(text::PLUGIN_STATE_NOT_INSTALLED), false)
        }
        PluginInstallState::Quarantined => ui::danger_tag(ctx.tr(text::PLUGIN_STATE_QUARANTINED)),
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
    let plugins_enabled = ctx.draft.application.plugins_enabled;
    let owner_master = ctx.owner.clone();
    let master_card = ui::card_group(
        vec![ui::toggle_row(
            "plugins-master-enabled",
            ctx.tr(text::PLUGINS_ENABLED),
            Some(ctx.tr(text::PLUGINS_ENABLED_HINT).into()),
            plugins_enabled,
            !ctx.editable,
            None,
            move |enabled, _, cx| {
                let _ = owner_master.update(cx, |view, cx| {
                    view.edit(cx, |draft| draft.application.plugins_enabled = enabled);
                });
            },
            cx,
        )],
        cx,
    );

    let catalog = builtin_catalog();
    let mut builtin_rows = Vec::new();
    let mut optional_rows = Vec::new();

    for manifest in catalog {
        let state = ctx.draft.plugins.resolve_state(&manifest);
        if manifest.builtin_default {
            builtin_rows.push(render_builtin_plugin_row(ctx, manifest, state, cx));
        } else {
            optional_rows.push(render_optional_plugin_row(
                ctx,
                manifest,
                state,
                plugins_enabled,
                cx,
            ));
        }
    }

    ui::page_container(
        ctx.tr(text::PAGE_PLUGINS),
        Some(ctx.reset_button(Scope::Application, text::RESET_APPLICATION)),
    )
    .child(master_card)
    .child(section_heading(ctx.tr(text::PLUGINS_BUILTIN_TITLE), cx))
    .child(ui::card_group(builtin_rows, cx))
    .child(section_heading(ctx.tr(text::PLUGINS_OPTIONAL_TITLE), cx))
    .child(ui::card_group(optional_rows, cx))
    .into_any_element()
}

fn render_builtin_plugin_row(
    ctx: &PageCtx<'_>,
    manifest: PluginManifest,
    state: PluginInstallState,
    cx: &App,
) -> AnyElement {
    let enabled = state == PluginInstallState::BuiltinEnabled;
    let id = SharedString::from(manifest.id.clone());
    let name = SharedString::from(manifest.name_zh.clone());
    let desc = SharedString::from(manifest.description_zh.clone());
    let has_media_config = matches!(manifest.id.as_str(), "media_bar" | "media_card");

    let mut controls = h_flex().gap_2().items_center();
    if has_media_config {
        let owner_cfg = ctx.owner.clone();
        controls = controls.child(
            Button::new((ElementId::from("plugin-configure"), id.clone()))
                .outline()
                .small()
                .label(ctx.tr(text::PLUGIN_CONFIGURE))
                .disabled(!enabled)
                .on_click(move |_, _, cx| {
                    let _ = owner_cfg.update(cx, |view, cx| {
                        view.open_page(PageId::MediaControl, cx);
                    });
                }),
        );
    }

    let owner_toggle = ctx.owner.clone();
    let manifest_for_toggle = manifest.clone();
    controls = controls.child(
        Switch::new((ElementId::from("plugin-builtin-switch"), id))
            .checked(enabled)
            .disabled(!ctx.editable)
            .accessibility_label(name.clone())
            .on_change(move |next, _, cx| {
                let on = *next;
                let manifest = manifest_for_toggle.clone();
                let _ = owner_toggle.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        draft.plugins.set_state(&manifest, true, on);
                    });
                });
            }),
    );

    ui::setting_row(
        name,
        Some(desc),
        controls,
        Some(plugin_state_tag(ctx, state)),
        cx,
    )
}

fn render_optional_plugin_row(
    ctx: &PageCtx<'_>,
    manifest: PluginManifest,
    state: PluginInstallState,
    plugins_enabled: bool,
    cx: &App,
) -> AnyElement {
    let id = SharedString::from(manifest.id.clone());
    let name = SharedString::from(manifest.name_zh.clone());
    let desc = SharedString::from(manifest.description_zh.clone());
    let editable = ctx.editable && plugins_enabled;

    let mut controls = h_flex().gap_2().items_center();
    let config_page = match manifest.id.as_str() {
        "timer" if state != PluginInstallState::Quarantined => Some(PageId::Timer),
        "metrics" if state != PluginInstallState::Quarantined => Some(PageId::Metrics),
        _ => None,
    };
    if let Some(target_page) = config_page {
        let owner_cfg = ctx.owner.clone();
        controls = controls.child(
            Button::new((ElementId::from("plugin-configure"), id.clone()))
                .outline()
                .small()
                .label(ctx.tr(text::PLUGIN_CONFIGURE))
                .disabled(!plugins_enabled)
                .on_click(move |_, _, cx| {
                    let _ = owner_cfg.update(cx, |view, cx| {
                        view.open_page(target_page, cx);
                    });
                }),
        );
    }
    match state {
        PluginInstallState::NotInstalled => {
            let owner = ctx.owner.clone();
            let manifest_install = manifest.clone();
            controls = controls.child(
                Button::new((ElementId::from("plugin-install"), id))
                    .outline()
                    .small()
                    .label(ctx.tr(text::PLUGIN_INSTALL))
                    .disabled(!editable)
                    .on_click(move |_, _, cx| {
                        let manifest = manifest_install.clone();
                        let _ = owner.update(cx, |view, cx| {
                            view.edit(cx, |draft| {
                                draft.plugins.set_state(&manifest, true, true);
                                if manifest.id == "timer" {
                                    draft.timer.enabled = true;
                                } else if manifest.id == "metrics" {
                                    draft.metrics.enabled = true;
                                }
                            });
                        });
                    }),
            );
        }
        PluginInstallState::InstalledDisabled | PluginInstallState::Enabled => {
            let is_enabled = state == PluginInstallState::Enabled;
            let owner_toggle = ctx.owner.clone();
            let manifest_toggle = manifest.clone();
            let owner_uninstall = ctx.owner.clone();
            let manifest_uninstall = manifest.clone();
            controls = controls
                .child(
                    Button::new((ElementId::from("plugin-toggle"), id.clone()))
                        .outline()
                        .small()
                        .label(ctx.tr(if is_enabled {
                            text::PLUGIN_DISABLE
                        } else {
                            text::PLUGIN_ENABLE
                        }))
                        .disabled(!editable)
                        .on_click(move |_, _, cx| {
                            let manifest = manifest_toggle.clone();
                            let next_enabled = !is_enabled;
                            let _ = owner_toggle.update(cx, |view, cx| {
                                view.edit(cx, |draft| {
                                    draft.plugins.set_state(&manifest, true, next_enabled);
                                    if manifest.id == "timer" {
                                        draft.timer.enabled = next_enabled;
                                    } else if manifest.id == "metrics" {
                                        draft.metrics.enabled = next_enabled;
                                    }
                                });
                            });
                        }),
                )
                .child(
                    Button::new((ElementId::from("plugin-uninstall"), id))
                        .ghost()
                        .small()
                        .label(ctx.tr(text::PLUGIN_UNINSTALL))
                        .disabled(!ctx.editable)
                        .on_click(move |_, _, cx| {
                            let manifest = manifest_uninstall.clone();
                            let _ = owner_uninstall.update(cx, |view, cx| {
                                view.edit(cx, |draft| {
                                    draft.plugins.set_state(&manifest, false, false);
                                    if manifest.id == "timer" {
                                        draft.timer.enabled = false;
                                    } else if manifest.id == "metrics" {
                                        draft.metrics.enabled = false;
                                    }
                                });
                            });
                        }),
                );
        }
        PluginInstallState::Quarantined => {
            let owner_uninstall = ctx.owner.clone();
            let manifest_uninstall = manifest.clone();
            controls = controls.child(
                Button::new((ElementId::from("plugin-uninstall"), id))
                    .danger()
                    .outline()
                    .small()
                    .label(ctx.tr(text::PLUGIN_UNINSTALL))
                    .disabled(!ctx.editable)
                    .on_click(move |_, _, cx| {
                        let manifest = manifest_uninstall.clone();
                        let _ = owner_uninstall.update(cx, |view, cx| {
                            view.edit(cx, |draft| {
                                draft.plugins.set_state(&manifest, false, false);
                                if manifest.id == "timer" {
                                    draft.timer.enabled = false;
                                } else if manifest.id == "metrics" {
                                    draft.metrics.enabled = false;
                                }
                            });
                        });
                    }),
            );
        }
        PluginInstallState::BuiltinEnabled => {}
    }

    ui::setting_row(
        name,
        Some(desc),
        controls,
        Some(plugin_state_tag(ctx, state)),
        cx,
    )
}
