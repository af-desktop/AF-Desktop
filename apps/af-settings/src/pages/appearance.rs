use af_contract::settings::{
    AccentSource, BackdropPreference, BlurredCoverStyle, FrostTint, PluginAccentOverride, Scope,
    SurfaceMode,
};
use af_skin::parse_hex_rgba;
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, WeakEntity,
    component::{
        ActiveTheme as _, Disableable as _, IconName, Sizable as _, button::Button, h_flex,
        input::Input,
    },
    div,
    prelude::FluentBuilder as _,
    rems, rgb,
};

use super::{GroupId, PageCtx, active_card, canonical_theme_choice, mutate_card};
use crate::{
    text, ui,
    window::{SettingsWindow, SliderKey},
};

const FONT_PRESETS: [&str; 4] = [
    "Microsoft YaHei UI",
    "Segoe UI Variable",
    "Sarasa UI SC",
    "LXGW WenKai",
];

fn restore_taskbar_defaults(owner: &WeakEntity<SettingsWindow>, cx: &mut App) {
    let _ = owner.update(cx, |view, cx| {
        view.edit(cx, |draft| {
            draft.appearance.set_surface_mode(SurfaceMode::Transparent);
            draft.appearance.taskbar_border = false;
            draft.appearance.frost_tint = FrostTint::Neutral;
            draft.appearance.frost_strength = 50;
            draft.appearance.blurred_cover_style = BlurredCoverStyle::AmbientMesh;
            draft.appearance.no_media_background = false;
        });
    });
}

fn restore_card_overrides(owner: &WeakEntity<SettingsWindow>, cx: &mut App) {
    let _ = owner.update(cx, |view, cx| {
        view.edit(cx, |draft| {
            mutate_card(draft, |c| {
                c.theme_override = None;
                c.backdrop_override = None;
                c.accent_override = PluginAccentOverride::FollowGlobal;
            });
        });
    });
}

pub(crate) fn render(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let appearance = &ctx.draft.appearance;
    let selected_theme = canonical_theme_choice(&appearance.theme);
    let mut theme_options = vec![
        (
            af_skin::FOLLOW_SYSTEM_ID.to_owned(),
            SharedString::from(ctx.tr(text::SYSTEM)),
        ),
        (
            af_skin::BuiltinSkinId::DarkFrosted.as_str().to_owned(),
            SharedString::from(ctx.tr(text::SKIN_DARK_FROSTED)),
        ),
        (
            af_skin::BuiltinSkinId::LightMinimal.as_str().to_owned(),
            SharedString::from(ctx.tr(text::SKIN_LIGHT_MINIMAL)),
        ),
        (
            af_skin::BuiltinSkinId::HighContrast.as_str().to_owned(),
            SharedString::from(ctx.tr(text::SKIN_HIGH_CONTRAST)),
        ),
    ];
    if !theme_options.iter().any(|(id, _)| *id == selected_theme) {
        theme_options.push((selected_theme.clone(), selected_theme.clone().into()));
    }

    let owner_theme = ctx.owner.clone();
    let theme_row = ui::setting_row(
        ctx.tr(text::THEME),
        None,
        ui::choice_pills(
            "appearance-theme",
            selected_theme,
            theme_options,
            !ctx.editable,
            move |value, _, cx| {
                let _ = owner_theme.update(cx, |view, cx| {
                    view.edit(cx, |draft| draft.appearance.theme = value.clone());
                });
            },
            cx,
        ),
        None,
        cx,
    );

    let owner_backdrop = ctx.owner.clone();
    let backdrop_row = ui::setting_row(
        ctx.tr(text::NATIVE_BACKDROP),
        None,
        ui::choice_pills(
            "appearance-backdrop",
            appearance.native_backdrop,
            vec![
                (
                    BackdropPreference::Acrylic,
                    ctx.tr(text::BACKDROP_ACRYLIC).into(),
                ),
                (BackdropPreference::Mica, ctx.tr(text::BACKDROP_MICA).into()),
                (
                    BackdropPreference::MicaAlt,
                    ctx.tr(text::BACKDROP_MICA_ALT).into(),
                ),
                (
                    BackdropPreference::Solid,
                    ctx.tr(text::BACKDROP_SOLID).into(),
                ),
            ],
            !ctx.editable,
            move |value, _, cx| {
                let _ = owner_backdrop.update(cx, |view, cx| {
                    view.edit(cx, |draft| draft.appearance.native_backdrop = value);
                });
            },
            cx,
        ),
        None,
        cx,
    );

    let owner_accent = ctx.owner.clone();
    let accent_row = ui::setting_row(
        ctx.tr(text::ACCENT_SOURCE),
        None,
        ui::choice_pills(
            "appearance-accent",
            appearance.accent_source,
            vec![
                (AccentSource::System, ctx.tr(text::ACCENT_SYSTEM).into()),
                (AccentSource::FromCover, ctx.tr(text::ACCENT_COVER).into()),
                (AccentSource::Custom, ctx.tr(text::ACCENT_CUSTOM).into()),
            ],
            !ctx.editable,
            move |value, _, cx| {
                let _ = owner_accent.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        draft.appearance.accent_source = value;
                        if value == AccentSource::Custom
                            && draft.appearance.custom_accent_hex.is_none()
                        {
                            draft.appearance.custom_accent_hex = Some("#0067C0".into());
                        }
                    });
                });
            },
            cx,
        ),
        None,
        cx,
    );

    let mut primary_rows = vec![theme_row, backdrop_row, accent_row];
    if appearance.accent_source == AccentSource::Custom {
        primary_rows.push(render_custom_accent_row(ctx, cx));
    }

    let opacity_row = ctx.slider_row(
        "appearance-card-overlay-opacity",
        text::CARD_OVERLAY_OPACITY,
        Some(ctx.tr(text::CARD_OVERLAY_OPACITY_HINT).into()),
        SliderKey::CardOverlayOpacity,
        format!("{}%", appearance.card_overlay_opacity),
        !ctx.editable,
        cx,
    );
    primary_rows.push(opacity_row);

    // 折叠区 1：图标与字体
    let icons_font_card = render_icons_font_card(ctx, cx);

    // 折叠区 2：任务栏外观与材质
    let taskbar_surface_card = render_taskbar_surface_card(ctx, cx);

    // 折叠区 3：桌面卡片外观覆写
    let card_override_card = render_card_override_card(ctx, cx);

    ui::page_container(
        ctx.tr(text::PAGE_APPEARANCE),
        Some(ctx.reset_button(Scope::Appearance, text::RESET_APPEARANCE)),
    )
    .child(ui::card_group(primary_rows, cx))
    .child(icons_font_card)
    .child(taskbar_surface_card)
    .child(card_override_card)
    .into_any_element()
}

fn render_icons_font_card(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let appearance = &ctx.draft.appearance;
    let icon_owner = ctx.owner.clone();
    let icon_row = ui::setting_row(
        ctx.tr(text::ICON_PACK),
        None,
        ui::choice_pills(
            "appearance-icon-pack",
            appearance.icon_pack.clone(),
            vec![
                (
                    "fluent_regular".to_owned(),
                    ctx.tr(text::ICON_FLUENT_REGULAR).into(),
                ),
                (
                    "fluent_filled".to_owned(),
                    ctx.tr(text::ICON_FLUENT_FILLED).into(),
                ),
                ("lucide".to_owned(), ctx.tr(text::ICON_LUCIDE).into()),
            ],
            !ctx.editable,
            move |value, _, cx| {
                let _ = icon_owner.update(cx, |view, cx| {
                    view.edit(cx, |draft| draft.appearance.icon_pack = value.clone());
                });
            },
            cx,
        ),
        None,
        cx,
    );

    let icon_size_row = ctx.slider_row(
        "appearance-button-icon-size",
        text::BUTTON_ICON_SIZE,
        Some(ctx.tr(text::BUTTON_ICON_SIZE_HINT).into()),
        SliderKey::ButtonIconSizeDip,
        format!("{} DIP", appearance.button_icon_size_dip),
        !ctx.editable,
        cx,
    );

    let current_font = appearance
        .font_family
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut font_options: Vec<(Option<String>, SharedString)> =
        vec![(None, SharedString::from(ctx.tr(text::FONT_DEFAULT)))];
    for font in FONT_PRESETS {
        font_options.push((Some(font.to_owned()), SharedString::from(font)));
    }
    if let Some(custom) = &current_font
        && !font_options
            .iter()
            .any(|(val, _)| val.as_deref() == Some(custom.as_str()))
    {
        font_options.push((Some(custom.clone()), SharedString::from(custom.clone())));
    }
    let font_owner = ctx.owner.clone();
    let font_row = ui::setting_row(
        ctx.tr(text::FONT_FAMILY),
        None,
        ui::dropdown_select(
            "appearance-font-family",
            current_font,
            font_options,
            !ctx.editable,
            false,
            move |value, _, cx| {
                let _ = font_owner.update(cx, |view, cx| {
                    view.edit(cx, |draft| draft.appearance.font_family = value.clone());
                });
            },
        ),
        None,
        cx,
    );

    let scale_row = ctx.slider_row(
        "appearance-text-scale",
        text::TEXT_SCALE,
        None,
        SliderKey::TextScalePercent,
        format!("{}%", appearance.text_scale_percent),
        !ctx.editable,
        cx,
    );

    let weight_owner = ctx.owner.clone();
    let weight_row = ui::setting_row(
        ctx.tr(text::FONT_WEIGHT),
        None,
        ui::choice_pills(
            "appearance-font-weight",
            appearance.font_weight,
            vec![
                (400, "400".into()),
                (500, "500".into()),
                (600, "600".into()),
                (700, "700".into()),
            ],
            !ctx.editable,
            move |value, _, cx| {
                let _ = weight_owner.update(cx, |view, cx| {
                    view.edit(cx, |draft| draft.appearance.font_weight = value);
                });
            },
            cx,
        ),
        None,
        cx,
    );

    ui::collapsible_card(
        "group-appearance-icons-font",
        IconName::Settings2,
        ctx.tr(text::GROUP_ICONS_FONT),
        None,
        None,
        ctx.is_expanded(GroupId::AppearanceIconsFont),
        ctx.toggle_group_cb(GroupId::AppearanceIconsFont),
        vec![icon_row, icon_size_row, font_row, scale_row, weight_row],
        cx,
    )
}

fn render_taskbar_surface_card(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let app = &ctx.draft.appearance;
    let editable = ctx.editable;
    let effective_mode = app.effective_surface_mode();
    let taskbar_overridden = effective_mode != SurfaceMode::Transparent
        || app.taskbar_border
        || app.frost_tint != FrostTint::Neutral
        || app.frost_strength != 50
        || app.blurred_cover_style != BlurredCoverStyle::AmbientMesh
        || app.no_media_background;

    let owner_mode = ctx.owner.clone();
    let surface_mode_row = ui::setting_row(
        ctx.tr(text::TASKBAR_SURFACE_MODE),
        None,
        ui::choice_pills(
            "appearance-taskbar-surface-mode",
            effective_mode,
            vec![
                (
                    SurfaceMode::Transparent,
                    ctx.tr(text::SURFACE_TRANSPARENT).into(),
                ),
                (SurfaceMode::Frosted, ctx.tr(text::SURFACE_FROSTED).into()),
                (
                    SurfaceMode::CoverBackdrop,
                    ctx.tr(text::SURFACE_COVER_BACKDROP).into(),
                ),
            ],
            !editable,
            move |mode, _, cx| {
                let _ = owner_mode.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        draft.appearance.set_surface_mode(mode);
                    });
                });
            },
            cx,
        ),
        None,
        cx,
    );

    let owner_border = ctx.owner.clone();
    let border_row = ui::toggle_row(
        "appearance-taskbar-border",
        ctx.tr(text::TASKBAR_BORDER),
        None,
        app.taskbar_border,
        !editable,
        None,
        move |value, _, cx| {
            let _ = owner_border.update(cx, |view, cx| {
                view.edit(cx, |draft| draft.appearance.taskbar_border = value);
            });
        },
        cx,
    );

    let owner_no_media = ctx.owner.clone();
    let no_media_row = ui::toggle_row(
        "appearance-taskbar-no-media-bg",
        ctx.tr(text::NO_MEDIA_BACKGROUND),
        None,
        app.no_media_background,
        !editable,
        None,
        move |value, _, cx| {
            let _ = owner_no_media.update(cx, |view, cx| {
                view.edit(cx, |draft| draft.appearance.no_media_background = value);
            });
        },
        cx,
    );

    let mut taskbar_rows = vec![surface_mode_row];
    match effective_mode {
        SurfaceMode::Transparent => {}
        SurfaceMode::Frosted => {
            let owner_tint = ctx.owner.clone();
            taskbar_rows.push(ui::setting_row(
                ctx.tr(text::FROST_TINT),
                None,
                ui::choice_pills(
                    "appearance-taskbar-frost-tint",
                    app.frost_tint,
                    vec![
                        (FrostTint::Neutral, ctx.tr(text::TINT_NEUTRAL).into()),
                        (FrostTint::Cool, ctx.tr(text::TINT_COOL).into()),
                        (FrostTint::Warm, ctx.tr(text::TINT_WARM).into()),
                    ],
                    !editable,
                    move |tint, _, cx| {
                        let _ = owner_tint.update(cx, |view, cx| {
                            view.edit(cx, |draft| draft.appearance.frost_tint = tint);
                        });
                    },
                    cx,
                ),
                None,
                cx,
            ));
            taskbar_rows.push(ctx.slider_row(
                "appearance-taskbar-frost-strength",
                text::FROST_STRENGTH,
                None,
                SliderKey::FrostStrength,
                format!("{}%", app.frost_strength),
                !editable,
                cx,
            ));
        }
        SurfaceMode::CoverBackdrop => {
            let owner_blur_style = ctx.owner.clone();
            taskbar_rows.push(ui::setting_row(
                ctx.tr(text::BLURRED_COVER_STYLE),
                None,
                ui::choice_pills(
                    "appearance-taskbar-blur-cover-style",
                    app.blurred_cover_style,
                    vec![
                        (
                            BlurredCoverStyle::AmbientMesh,
                            ctx.tr(text::BLUR_STYLE_AMBIENT_MESH).into(),
                        ),
                        (
                            BlurredCoverStyle::CrispEdge,
                            ctx.tr(text::BLUR_STYLE_CRISP_EDGE).into(),
                        ),
                    ],
                    !editable,
                    move |style, _, cx| {
                        let _ = owner_blur_style.update(cx, |view, cx| {
                            view.edit(cx, |draft| draft.appearance.blurred_cover_style = style);
                        });
                    },
                    cx,
                ),
                None,
                cx,
            ));
            taskbar_rows.push(ctx.slider_row(
                "appearance-taskbar-cover-strength",
                text::COVER_BACKDROP_STRENGTH,
                None,
                SliderKey::FrostStrength,
                format!("{}%", app.frost_strength),
                !editable,
                cx,
            ));
        }
    }
    taskbar_rows.push(border_row);
    taskbar_rows.push(no_media_row);
    if taskbar_overridden {
        let reset_tb_owner = ctx.owner.clone();
        let reset_tb_owner_row = ctx.owner.clone();
        taskbar_rows.push(ui::action_row(
            "appearance-taskbar-restore-row",
            ctx.tr(text::TASKBAR_OVERRIDE_RESET_TITLE),
            None,
            Button::new("appearance-taskbar-restore")
                .outline()
                .small()
                .label(ctx.tr(text::RESTORE_TASKBAR_DEFAULT))
                .disabled(!editable)
                .on_click(move |_, _, cx| restore_taskbar_defaults(&reset_tb_owner, cx)),
            None,
            move |_, cx| {
                if editable {
                    restore_taskbar_defaults(&reset_tb_owner_row, cx);
                }
            },
            cx,
        ));
    }

    ui::collapsible_card(
        "group-appearance-taskbar-surface",
        IconName::PanelBottom,
        ctx.tr(text::GROUP_TASKBAR_SURFACE),
        None,
        taskbar_overridden.then(|| ui::status_tag(ctx.tr(text::TAG_OVERRIDDEN), false)),
        ctx.is_expanded(GroupId::AppearanceTaskbarSurface),
        ctx.toggle_group_cb(GroupId::AppearanceTaskbarSurface),
        taskbar_rows,
        cx,
    )
}

fn render_card_override_card(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let editable = ctx.editable;
    let card = active_card(ctx.draft).cloned().unwrap_or_default();
    let card_overridden = card.theme_override.is_some()
        || card.backdrop_override.is_some()
        || !card.accent_override.is_follow_global();

    let card_theme_val = card.theme_override.as_deref().map(canonical_theme_choice);
    let owner_card_theme = ctx.owner.clone();
    let card_theme_row = ui::setting_row(
        ctx.tr(text::CARD_THEME_OVERRIDE),
        None,
        ui::dropdown_select(
            "appearance-card-theme-override",
            card_theme_val,
            vec![
                (None, ctx.tr(text::FOLLOW_GLOBAL).into()),
                (
                    Some(af_skin::BuiltinSkinId::DarkFrosted.as_str().to_owned()),
                    ctx.tr(text::SKIN_DARK_FROSTED).into(),
                ),
                (
                    Some(af_skin::BuiltinSkinId::LightMinimal.as_str().to_owned()),
                    ctx.tr(text::SKIN_LIGHT_MINIMAL).into(),
                ),
                (
                    Some(af_skin::BuiltinSkinId::HighContrast.as_str().to_owned()),
                    ctx.tr(text::SKIN_HIGH_CONTRAST).into(),
                ),
            ],
            !editable,
            false,
            move |value, _, cx| {
                let _ = owner_card_theme.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        mutate_card(draft, |c| c.theme_override = value.clone())
                    });
                });
            },
        ),
        card.theme_override
            .is_some()
            .then(|| ui::status_tag(ctx.tr(text::TAG_OVERRIDDEN), false)),
        cx,
    );

    let owner_card_bd = ctx.owner.clone();
    let card_backdrop_row = ui::setting_row(
        ctx.tr(text::CARD_BACKDROP_OVERRIDE),
        None,
        ui::dropdown_select(
            "appearance-card-backdrop-override",
            card.backdrop_override,
            vec![
                (None, ctx.tr(text::FOLLOW_GLOBAL).into()),
                (
                    Some(BackdropPreference::Acrylic),
                    ctx.tr(text::BACKDROP_ACRYLIC).into(),
                ),
                (
                    Some(BackdropPreference::Mica),
                    ctx.tr(text::BACKDROP_MICA).into(),
                ),
                (
                    Some(BackdropPreference::MicaAlt),
                    ctx.tr(text::BACKDROP_MICA_ALT).into(),
                ),
                (
                    Some(BackdropPreference::Solid),
                    ctx.tr(text::BACKDROP_SOLID).into(),
                ),
            ],
            !editable,
            false,
            move |value, _, cx| {
                let _ = owner_card_bd.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        mutate_card(draft, |c| c.backdrop_override = value)
                    });
                });
            },
        ),
        card.backdrop_override
            .is_some()
            .then(|| ui::status_tag(ctx.tr(text::TAG_OVERRIDDEN), false)),
        cx,
    );

    let mut card_rows = vec![card_theme_row, card_backdrop_row];
    let owner_card_accent = ctx.owner.clone();
    card_rows.extend(ui::plugin_accent_override_rows_with_title(
        "appearance-card-accent-override",
        text::CARD_ACCENT_OVERRIDE,
        Some(text::PLUGIN_ACCENT_OVERRIDE_HINT),
        &card.accent_override,
        !editable,
        ctx.locale,
        move |next, _, cx| {
            let _ = owner_card_accent.update(cx, |view, cx| {
                view.edit(cx, |draft| {
                    mutate_card(draft, |c| c.accent_override = next.clone())
                });
            });
        },
        cx,
    ));
    if card_overridden {
        let reset_owner = ctx.owner.clone();
        let reset_owner_row = ctx.owner.clone();
        card_rows.push(ui::action_row(
            "appearance-card-restore-global-row",
            ctx.tr(text::CARD_OVERRIDE_RESET_TITLE),
            None,
            Button::new("appearance-card-restore-global")
                .outline()
                .small()
                .label(ctx.tr(text::RESTORE_GLOBAL))
                .disabled(!editable)
                .on_click(move |_, _, cx| restore_card_overrides(&reset_owner, cx)),
            None,
            move |_, cx| {
                if editable {
                    restore_card_overrides(&reset_owner_row, cx);
                }
            },
            cx,
        ));
    }

    ui::collapsible_card(
        "group-appearance-card-override",
        IconName::LayoutDashboard,
        ctx.tr(text::GROUP_CARD_OVERRIDE),
        None,
        card_overridden.then(|| ui::status_tag(ctx.tr(text::TAG_OVERRIDDEN), false)),
        ctx.is_expanded(GroupId::AppearanceCardOverride),
        ctx.toggle_group_cb(GroupId::AppearanceCardOverride),
        card_rows,
        cx,
    )
}

fn render_custom_accent_row(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let current_hex = ctx
        .draft
        .appearance
        .custom_accent_hex
        .as_deref()
        .unwrap_or("");
    let raw_input = ctx.view.accent_hex_value(cx);
    let trimmed = raw_input.trim();
    let hex_invalid = !trimmed.is_empty() && parse_hex_rgba(trimmed).is_err();

    let mut swatches = h_flex().gap_1p5().items_center();
    for (ix, hex) in af_skin::ACCENT_SWATCH_HEXES.into_iter().enumerate() {
        let selected = current_hex.eq_ignore_ascii_case(hex);
        let color_u32 = parse_hex_rgba(hex)
            .map(|[r, g, b, _]| (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
            .unwrap_or(0x0067C0);
        let owner = ctx.owner.clone();
        swatches = swatches.child(
            div()
                .id(("accent-swatch", ix))
                .size(rems(1.375))
                .rounded_full()
                .bg(rgb(color_u32))
                .border_2()
                .border_color(if selected {
                    theme.foreground
                } else {
                    theme.transparent
                })
                .when(!ctx.editable, |this| this.opacity(0.55))
                .when(ctx.editable, |this| {
                    this.on_click(move |_, window, cx| {
                        let _ = owner.update(cx, |view, cx| {
                            view.set_custom_accent_hex(hex.to_owned(), window, cx);
                        });
                    })
                }),
        );
    }

    let apply_owner = ctx.owner.clone();
    let hex_controls = h_flex()
        .gap_2()
        .items_center()
        .child(swatches)
        .when_some(ctx.view.accent_hex_input(), |this, input| {
            this.child(
                div()
                    .w(rems(6.75))
                    .child(Input::new(input).small().disabled(!ctx.editable)),
            )
        })
        .child(
            Button::new("apply-accent-hex")
                .outline()
                .small()
                .label(ctx.tr(text::APPLY_ACCENT_HEX))
                .disabled(!ctx.editable || hex_invalid)
                .on_click(move |_, _, cx| {
                    let _ = apply_owner.update(cx, |view, cx| view.commit_accent_hex(cx));
                }),
        );

    let desc = hex_invalid.then(|| SharedString::from(ctx.tr(text::ACCENT_HEX_INVALID)));
    ui::setting_row(ctx.tr(text::ACCENT_CUSTOM), desc, hex_controls, None, cx)
}
