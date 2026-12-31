use af_contract::{
    notifications::Anchor as NoticeAnchor,
    settings::{
        CoverHoverMode, CoverProgressMode, DesktopCardPlacement, HoverControlsMode, LyricFillStyle,
        LyricHighlightGranularity, LyricMotionStyle, LyricWordEffect, MetricKind,
        MetricsLayoutMode, MetricsVisualStyle, Mode, Mutation, QuickControlButton, Scope,
        SpectrumColorMode, SpectrumSourceMode, TaskbarPlacementMode, TextAlignMode, TextLayoutMode,
        quick_launch_name,
    },
};
use af_lyrics::arbitration::{LocalMode, OnlineRule, Source};
use af_media::{SelectionMode, kugou, netease};
use af_skin::parse_hex_rgba;
use gpui_kit::{
    Anchor, AnyElement, App, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{Input, InputState},
        menu::{DropdownMenu as _, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    rems, rgb,
};

use super::{
    GroupId, MediaSubTab, PageCtx, active_card, mutate_card, reset_button_id, spectrum_chip_grid,
};
use crate::{
    text, ui,
    window::{SettingsWindow, SliderKey, confirm_mutation, confirm_mutations},
};

const LYRICS_HIGHLIGHT_PRESETS: [(&str, u32); 8] = [
    ("#7CC0FF", 0x7CC0FF),
    ("#38BDF8", 0x38BDF8),
    ("#60A5FA", 0x60A5FA),
    ("#A78BFA", 0xA78BFA),
    ("#F472B6", 0xF472B6),
    ("#FB7185", 0xFB7185),
    ("#FBBF24", 0xFBBF24),
    ("#34D399", 0x34D399),
];

const LYRICS_BASE_PRESETS: [(&str, u32); 8] = [
    ("#9AA6BC", 0x9AA6BC),
    ("#CBD5E1", 0xCBD5E1),
    ("#94A3B8", 0x94A3B8),
    ("#64748B", 0x64748B),
    ("#A1A1AA", 0xA1A1AA),
    ("#71717A", 0x71717A),
    ("#A8A29E", 0xA8A29E),
    ("#7DD3FC", 0x7DD3FC),
];

const LYRIC_SOURCES: [(Source, text::Text); 6] = [
    (Source::NetEase, text::NETEASE_LYRICS),
    (Source::NetEaseSearch, text::NETEASE_SEARCH),
    (Source::Lrclib, text::LRCLIB),
    (Source::QqMusic, text::QQ_MUSIC),
    (Source::Kugou, text::KUGOU_LYRICS),
    (Source::SodaMusic, text::SODA_MUSIC),
];

const METRICS: [(MetricKind, text::Text); 5] = [
    (MetricKind::Cpu, text::METRIC_CPU),
    (MetricKind::Memory, text::METRIC_MEMORY),
    (MetricKind::Gpu, text::METRIC_GPU),
    (MetricKind::ProcessMemory, text::METRIC_PROCESS_MEM),
    (MetricKind::Network, text::METRIC_NETWORK),
];

pub(crate) fn render(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let active_tab = ctx.view.media_subtab();
    let owner_tab = ctx.owner.clone();
    let subtab_bar = ui::choice_pills(
        "media-control-subtab",
        active_tab,
        vec![
            (MediaSubTab::Taskbar, ctx.tr(text::SUBTAB_TASKBAR).into()),
            (
                MediaSubTab::DesktopCard,
                ctx.tr(text::SUBTAB_DESKTOP_CARD).into(),
            ),
            (
                MediaSubTab::LyricsAndSources,
                ctx.tr(text::SUBTAB_LYRICS_SOURCES).into(),
            ),
            (
                MediaSubTab::SpectrumAndMetrics,
                ctx.tr(text::SUBTAB_SPECTRUM_METRICS).into(),
            ),
        ],
        false,
        move |tab, _, cx| {
            let _ = owner_tab.update(cx, |view, cx| view.set_media_subtab(tab, cx));
        },
        cx,
    );

    let locale = ctx.locale;
    let reset_owner = ctx.owner.clone();
    let reset_menu = Button::new(reset_button_id(Scope::Components))
        .outline()
        .small()
        .dropdown_caret(true)
        .label(ctx.tr(text::RESET_SCOPE_MENU))
        .disabled(!ctx.independent_action)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            [
                (Scope::Display, text::RESET_LAYOUT),
                (Scope::Components, text::RESET_COMPONENTS),
                (Scope::Lyrics, text::RESET_LYRICS),
                (Scope::MediaAndNotifications, text::RESET_MEDIA),
            ]
            .into_iter()
            .fold(menu, |menu, (scope, label)| {
                let owner = reset_owner.clone();
                menu.item(
                    PopupMenuItem::new(locale.get(label)).on_click(move |_, window, cx| {
                        confirm_mutation(
                            locale,
                            label,
                            text::RESET_HINT,
                            text::RESET_ACTION,
                            true,
                            move || Mutation::Reset { scope },
                            window,
                            cx,
                            owner.clone(),
                        );
                    }),
                )
            })
        })
        .into_any_element();

    let mut page =
        ui::page_container(ctx.tr(text::PAGE_MEDIA_CONTROL), Some(reset_menu)).child(subtab_bar);

    match active_tab {
        MediaSubTab::Taskbar => {
            for section in render_taskbar_tab(ctx, cx) {
                page = page.child(section);
            }
        }
        MediaSubTab::DesktopCard => {
            page = page.child(render_desktop_card_tab(ctx, cx));
        }
        MediaSubTab::LyricsAndSources => {
            for section in render_lyrics_and_sources_tab(ctx, cx) {
                page = page.child(section);
            }
        }
        MediaSubTab::SpectrumAndMetrics => {
            for section in render_spectrum_and_metrics_tab(ctx, cx) {
                page = page.child(section);
            }
        }
    }

    page.into_any_element()
}

fn render_taskbar_tab(ctx: &PageCtx<'_>, cx: &App) -> Vec<AnyElement> {
    let taskbar_on = ctx.draft.display.enabled_modes.contains(&Mode::Taskbar);
    let mb = &ctx.draft.components.media_bar;
    let editable = ctx.editable;
    let editing = ctx.view.layout_edit_active;
    let active_custom_displays: Vec<String> = ctx
        .draft
        .display
        .layouts
        .iter()
        .filter(|entry| entry.layout.surface.mode() == Mode::Taskbar)
        .map(|entry| entry.display_id.clone())
        .collect();
    let has_active_custom = !active_custom_displays.is_empty();

    let owner_tb = ctx.owner.clone();
    let owner_edit = ctx.owner.clone();
    let owner_edit_row = ctx.owner.clone();
    let owner_placement = ctx.owner.clone();
    let owner_auto_width = ctx.owner.clone();

    let mut primary_rows = vec![
        ui::toggle_row(
            "media-mode-taskbar",
            ctx.tr(text::TASKBAR),
            None,
            taskbar_on,
            !editable,
            None,
            move |enabled, _, cx| {
                let _ = owner_tb.update(cx, |view, cx| {
                    view.apply(
                        Mutation::SetMode {
                            mode: Mode::Taskbar,
                            enabled,
                        },
                        cx,
                    );
                });
            },
            cx,
        ),
        ui::action_row(
            "media-visual-edit-row",
            ctx.tr(text::VISUAL_LAYOUT_EDIT),
            Some(ctx.tr(text::VISUAL_LAYOUT_EDIT_HINT).into()),
            Button::new("media-toggle-visual-edit")
                .outline()
                .small()
                .label(ctx.tr(if editing {
                    text::EXIT_VISUAL_LAYOUT_EDIT
                } else {
                    text::ENTER_VISUAL_LAYOUT_EDIT
                }))
                .disabled(!editable)
                .on_click(move |_, _, cx| {
                    let _ = owner_edit.update(cx, |view, cx| view.toggle_layout_edit(cx));
                }),
            editing.then(|| ui::status_tag(ctx.tr(text::TAG_EDITING), true)),
            move |_, cx| {
                if editable {
                    let _ = owner_edit_row.update(cx, |view, cx| view.toggle_layout_edit(cx));
                }
            },
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::TASKBAR_PLACEMENT),
            None,
            ui::choice_pills(
                "media-taskbar-placement",
                mb.taskbar_placement,
                vec![
                    (
                        TaskbarPlacementMode::Auto,
                        ctx.tr(text::PLACEMENT_AUTO).into(),
                    ),
                    (
                        TaskbarPlacementMode::Left,
                        ctx.tr(text::PLACEMENT_LEFT).into(),
                    ),
                    (
                        TaskbarPlacementMode::CenterAdjacent,
                        ctx.tr(text::PLACEMENT_CENTER_ADJACENT).into(),
                    ),
                    (
                        TaskbarPlacementMode::Right,
                        ctx.tr(text::PLACEMENT_RIGHT).into(),
                    ),
                ],
                !editable,
                move |placement, _, cx| {
                    let _ = owner_placement.update(cx, |view, cx| {
                        view.edit(cx, |draft| {
                            draft.components.media_bar.taskbar_placement = placement;
                        });
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::toggle_row(
            "media-taskbar-auto-width",
            ctx.tr(text::TASKBAR_AUTO_WIDTH),
            None,
            mb.auto_width,
            !editable,
            None,
            move |enabled, _, cx| {
                let _ = owner_auto_width.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        draft.components.media_bar.auto_width = enabled;
                    });
                });
            },
            cx,
        ),
    ];

    if mb.auto_width {
        primary_rows.push(ctx.slider_row(
            "media-taskbar-auto-width-min",
            text::AUTO_WIDTH_MIN,
            None,
            SliderKey::AutoWidthMinDip,
            format!("{} DIP", mb.auto_width_min_dip),
            !editable,
            cx,
        ));
        primary_rows.push(ctx.slider_row(
            "media-taskbar-auto-width-max",
            text::AUTO_WIDTH_MAX,
            None,
            SliderKey::AutoWidthMaxDip,
            format!("{} DIP", mb.auto_width_max_dip),
            !editable,
            cx,
        ));
    }

    // 统一任务栏布局重置
    let locale = ctx.locale;
    let can_reset_active = ctx.independent_action && has_active_custom;
    let o_reset_active = ctx.owner.clone();
    let o_reset_active_row = ctx.owner.clone();

    let active_ids_btn = active_custom_displays.clone();
    let active_ids_row = active_custom_displays;

    primary_rows.push(ui::action_row(
        "media-reset-active-layout-row",
        ctx.tr(text::ACTIVE_LAYOUT_RESET_TITLE),
        Some(
            ctx.tr(if has_active_custom {
                text::LAYOUT_STATE_CUSTOM
            } else {
                text::LAYOUT_STATE_DEFAULT
            })
            .into(),
        ),
        Button::new("media-reset-active-layout")
            .outline()
            .small()
            .label(ctx.tr(text::ACTIVE_LAYOUT_RESET_ACTION))
            .disabled(!can_reset_active)
            .on_click(move |_, window, cx| {
                let ids = active_ids_btn.clone();
                confirm_mutations(
                    locale,
                    text::ACTIVE_LAYOUT_RESET_ACTION,
                    text::LAYOUT_RESET_CONFIRM_HINT,
                    text::RESET_ACTION,
                    true,
                    move || {
                        ids.iter()
                            .cloned()
                            .map(|display_id| Mutation::SetLayout {
                                mode: Mode::Taskbar,
                                display_id,
                                layout: None,
                            })
                            .collect()
                    },
                    window,
                    cx,
                    o_reset_active.clone(),
                );
            }),
        None,
        move |window, cx| {
            if can_reset_active {
                let ids = active_ids_row.clone();
                confirm_mutations(
                    locale,
                    text::ACTIVE_LAYOUT_RESET_ACTION,
                    text::LAYOUT_RESET_CONFIRM_HINT,
                    text::RESET_ACTION,
                    true,
                    move || {
                        ids.iter()
                            .cloned()
                            .map(|display_id| Mutation::SetLayout {
                                mode: Mode::Taskbar,
                                display_id,
                                layout: None,
                            })
                            .collect()
                    },
                    window,
                    cx,
                    o_reset_active_row.clone(),
                );
            }
        },
        cx,
    ));

    vec![
        ui::card_group(primary_rows, cx),
        cover_and_text_card(ctx, cx),
        quick_launch_card(ctx, cx),
    ]
}

fn render_desktop_card_tab(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let card_on = ctx.draft.display.enabled_modes.contains(&Mode::DesktopCard);
    let card = active_card(ctx.draft).cloned().unwrap_or_default();
    let editable = ctx.editable;

    let owner_dc = ctx.owner.clone();
    let owner_lyrics = ctx.owner.clone();
    let owner_pin = ctx.owner.clone();
    let owner_geom = ctx.owner.clone();
    let owner_geom_row = ctx.owner.clone();

    let geom_desc = SharedString::from(format!(
        "{}×{} DIP · ({}, {})",
        card.width_dip.round() as i32,
        card.height_dip.round() as i32,
        card.x_dip.round() as i32,
        card.y_dip.round() as i32
    ));

    let reset_geom = |owner: &gpui_kit::WeakEntity<crate::window::SettingsWindow>, cx: &mut App| {
        let _ = owner.update(cx, |view, cx| {
            view.edit(cx, |draft| {
                mutate_card(draft, |c| {
                    let def = DesktopCardPlacement::default();
                    c.x_dip = def.x_dip;
                    c.y_dip = def.y_dip;
                    c.width_dip = def.width_dip;
                    c.height_dip = def.height_dip;
                });
            });
        });
    };

    ui::card_group(
        vec![
            ui::toggle_row(
                "media-mode-desktop-card",
                ctx.tr(text::DESKTOP_CARD),
                None,
                card_on,
                !editable,
                None,
                move |enabled, _, cx| {
                    let _ = owner_dc.update(cx, |view, cx| {
                        view.apply(
                            Mutation::SetMode {
                                mode: Mode::DesktopCard,
                                enabled,
                            },
                            cx,
                        );
                    });
                },
                cx,
            ),
            ui::toggle_row(
                "media-card-lyrics",
                ctx.tr(text::CARD_SHOW_LYRICS),
                None,
                card.show_lyrics,
                !editable,
                None,
                move |value, _, cx| {
                    let _ = owner_lyrics.update(cx, |view, cx| {
                        view.edit(cx, |draft| mutate_card(draft, |c| c.show_lyrics = value));
                    });
                },
                cx,
            ),
            ui::toggle_row(
                "media-card-pinned",
                ctx.tr(text::CARD_PINNED),
                None,
                card.pinned,
                !editable,
                None,
                move |value, _, cx| {
                    let _ = owner_pin.update(cx, |view, cx| {
                        view.edit(cx, |draft| mutate_card(draft, |c| c.pinned = value));
                    });
                },
                cx,
            ),
            ui::action_row(
                "media-card-reset-geometry-row",
                ctx.tr(text::CARD_GEOMETRY_TITLE),
                Some(geom_desc),
                Button::new("media-card-reset-geometry")
                    .outline()
                    .small()
                    .label(ctx.tr(text::CARD_RESET_GEOMETRY))
                    .disabled(!editable)
                    .on_click(move |_, _, cx| reset_geom(&owner_geom, cx)),
                None,
                move |_, cx| {
                    if editable {
                        reset_geom(&owner_geom_row, cx);
                    }
                },
                cx,
            ),
        ],
        cx,
    )
}

fn render_lyrics_and_sources_tab(ctx: &PageCtx<'_>, cx: &App) -> Vec<AnyElement> {
    let mb = &ctx.draft.components.media_bar;
    let lyrics = &ctx.draft.lyrics;

    let o_lines = ctx.owner.clone();
    let o_wbw = ctx.owner.clone();
    let o_auto_color = ctx.owner.clone();
    let o_tr = ctx.owner.clone();
    let o_rom = ctx.owner.clone();
    let o_simp = ctx.owner.clone();
    let o_am = ctx.owner.clone();

    let mut rows = vec![
        ui::setting_row(
            ctx.tr(text::LYRICS_LINES),
            None,
            ui::choice_pills(
                "media-lyrics-lines",
                mb.lyrics_lines,
                vec![
                    (1u8, ctx.tr(text::LYRICS_ONE_LINE).into()),
                    (2u8, ctx.tr(text::LYRICS_TWO_LINES).into()),
                ],
                !ctx.editable,
                move |lines, _, cx| {
                    let _ = o_lines.update(cx, |view, cx| {
                        view.edit(cx, |draft| draft.components.media_bar.lyrics_lines = lines);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::toggle_row(
            "media-lyrics-wbw",
            ctx.tr(text::LYRICS_WORD_BY_WORD),
            None,
            mb.lyrics_word_by_word,
            !ctx.editable,
            None,
            move |value, _, cx| {
                let _ = o_wbw.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        let bar = &mut draft.components.media_bar;
                        bar.lyrics_word_by_word = value;
                        if value
                            && bar.lyrics_effect_customized
                            && bar.lyrics_highlight_granularity == LyricHighlightGranularity::Line
                        {
                            bar.lyrics_highlight_granularity = LyricHighlightGranularity::Char;
                        } else if !value && bar.lyrics_effect_customized {
                            bar.lyrics_highlight_granularity = LyricHighlightGranularity::Line;
                        }
                    });
                });
            },
            cx,
        ),
    ];

    let axes = mb.resolved_lyric_effect_axes();
    let matched_preset = mb.matching_lyric_effect_preset();
    let custom_unmatched = mb.lyrics_effect_customized && matched_preset.is_none();

    if mb.lyrics_word_by_word || mb.lyrics_effect_customized {
        let o_effect = ctx.owner.clone();
        let custom_tag =
            custom_unmatched.then(|| ui::status_tag(ctx.tr(text::LYRICS_EFFECT_CUSTOM_TAG), false));
        rows.push(ui::setting_row(
            ctx.tr(text::LYRICS_WORD_EFFECT),
            None,
            ui::choice_pills(
                "media-lyrics-word-effect",
                matched_preset,
                vec![
                    (
                        Some(LyricWordEffect::Sweep),
                        ctx.tr(text::LYRIC_EFFECT_SWEEP).into(),
                    ),
                    (
                        Some(LyricWordEffect::Feather),
                        ctx.tr(text::LYRIC_EFFECT_FEATHER).into(),
                    ),
                    (
                        Some(LyricWordEffect::SpringLift),
                        ctx.tr(text::LYRIC_EFFECT_SPRING_LIFT).into(),
                    ),
                    (
                        Some(LyricWordEffect::LuminousGlow),
                        ctx.tr(text::LYRIC_EFFECT_LUMINOUS_GLOW).into(),
                    ),
                    (
                        Some(LyricWordEffect::FocusDepth),
                        ctx.tr(text::LYRIC_EFFECT_FOCUS_DEPTH).into(),
                    ),
                ],
                !ctx.editable,
                move |effect, _, cx| {
                    if let Some(effect) = effect {
                        let _ = o_effect.update(cx, |view, cx| {
                            view.edit(cx, |draft| {
                                let bar = &mut draft.components.media_bar;
                                bar.lyrics_word_by_word = true;
                                bar.apply_lyric_effect_preset(effect);
                            });
                        });
                    }
                },
                cx,
            ),
            custom_tag,
            cx,
        ));
    }

    let custom_summary = format!(
        "{} · {} · {}",
        ctx.tr(match axes.granularity {
            LyricHighlightGranularity::Char => text::LYRICS_GRANULARITY_CHAR,
            LyricHighlightGranularity::Word => text::LYRICS_GRANULARITY_WORD,
            LyricHighlightGranularity::Line => text::LYRICS_GRANULARITY_LINE,
        }),
        ctx.tr(match axes.fill {
            LyricFillStyle::SharpSweep => text::LYRICS_FILL_SHARP,
            LyricFillStyle::SoftFeather => text::LYRICS_FILL_FEATHER,
            LyricFillStyle::WordFade => text::LYRICS_FILL_WORD_FADE,
        }),
        ctx.tr(match axes.motion {
            LyricMotionStyle::None => text::LYRICS_MOTION_NONE,
            LyricMotionStyle::SpringLift => text::LYRICS_MOTION_SPRING_LIFT,
            LyricMotionStyle::GentleScale => text::LYRICS_MOTION_GENTLE_SCALE,
        }),
    );

    let mut custom_rows = Vec::new();
    let o_granularity = ctx.owner.clone();
    custom_rows.push(ui::setting_row(
        ctx.tr(text::LYRICS_AXIS_GRANULARITY),
        None,
        ui::choice_pills(
            "media-lyrics-granularity",
            axes.granularity,
            vec![
                (
                    LyricHighlightGranularity::Char,
                    ctx.tr(text::LYRICS_GRANULARITY_CHAR).into(),
                ),
                (
                    LyricHighlightGranularity::Word,
                    ctx.tr(text::LYRICS_GRANULARITY_WORD).into(),
                ),
                (
                    LyricHighlightGranularity::Line,
                    ctx.tr(text::LYRICS_GRANULARITY_LINE).into(),
                ),
            ],
            !ctx.editable,
            move |granularity, _, cx| {
                let _ = o_granularity.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        let bar = &mut draft.components.media_bar;
                        if !bar.lyrics_effect_customized {
                            let resolved = bar.resolved_lyric_effect_axes();
                            bar.lyrics_highlight_granularity = resolved.granularity;
                            bar.lyrics_fill_style = resolved.fill;
                            bar.lyrics_motion_style = resolved.motion;
                            bar.lyrics_word_glow = resolved.word_glow;
                            bar.lyrics_unsung_defocus = resolved.unsung_defocus;
                        }
                        bar.lyrics_highlight_granularity = granularity;
                        bar.lyrics_word_by_word = granularity != LyricHighlightGranularity::Line;
                        bar.lyrics_effect_customized = true;
                    });
                });
            },
            cx,
        ),
        None,
        cx,
    ));

    let o_fill = ctx.owner.clone();
    let fill_disabled = !ctx.editable || axes.granularity == LyricHighlightGranularity::Line;
    custom_rows.push(ui::setting_row(
        ctx.tr(text::LYRICS_AXIS_FILL),
        None,
        ui::choice_pills(
            "media-lyrics-fill",
            axes.fill,
            vec![
                (
                    LyricFillStyle::SharpSweep,
                    ctx.tr(text::LYRICS_FILL_SHARP).into(),
                ),
                (
                    LyricFillStyle::SoftFeather,
                    ctx.tr(text::LYRICS_FILL_FEATHER).into(),
                ),
                (
                    LyricFillStyle::WordFade,
                    ctx.tr(text::LYRICS_FILL_WORD_FADE).into(),
                ),
            ],
            fill_disabled,
            move |fill, _, cx| {
                let _ = o_fill.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        let bar = &mut draft.components.media_bar;
                        if !bar.lyrics_effect_customized {
                            let resolved = bar.resolved_lyric_effect_axes();
                            bar.lyrics_highlight_granularity = resolved.granularity;
                            bar.lyrics_fill_style = resolved.fill;
                            bar.lyrics_motion_style = resolved.motion;
                            bar.lyrics_word_glow = resolved.word_glow;
                            bar.lyrics_unsung_defocus = resolved.unsung_defocus;
                        }
                        bar.lyrics_fill_style = fill;
                        bar.lyrics_effect_customized = true;
                    });
                });
            },
            cx,
        ),
        None,
        cx,
    ));

    let o_motion = ctx.owner.clone();
    custom_rows.push(ui::setting_row(
        ctx.tr(text::LYRICS_AXIS_MOTION),
        None,
        ui::choice_pills(
            "media-lyrics-motion",
            axes.motion,
            vec![
                (
                    LyricMotionStyle::None,
                    ctx.tr(text::LYRICS_MOTION_NONE).into(),
                ),
                (
                    LyricMotionStyle::SpringLift,
                    ctx.tr(text::LYRICS_MOTION_SPRING_LIFT).into(),
                ),
                (
                    LyricMotionStyle::GentleScale,
                    ctx.tr(text::LYRICS_MOTION_GENTLE_SCALE).into(),
                ),
            ],
            !ctx.editable,
            move |motion, _, cx| {
                let _ = o_motion.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        let bar = &mut draft.components.media_bar;
                        if !bar.lyrics_effect_customized {
                            let resolved = bar.resolved_lyric_effect_axes();
                            bar.lyrics_highlight_granularity = resolved.granularity;
                            bar.lyrics_fill_style = resolved.fill;
                            bar.lyrics_motion_style = resolved.motion;
                            bar.lyrics_word_glow = resolved.word_glow;
                            bar.lyrics_unsung_defocus = resolved.unsung_defocus;
                        }
                        bar.lyrics_motion_style = motion;
                        bar.lyrics_effect_customized = true;
                    });
                });
            },
            cx,
        ),
        None,
        cx,
    ));

    if axes.motion == LyricMotionStyle::SpringLift {
        custom_rows.push(ctx.slider_row(
            "media-lyrics-spring-lift",
            text::LYRICS_SPRING_LIFT_HEIGHT,
            None,
            SliderKey::LyricsSpringLiftTenthsPx,
            format!("{:.1} px", f32::from(axes.spring_lift_tenths_px) / 10.0),
            !ctx.editable,
            cx,
        ));
    }

    let o_glow = ctx.owner.clone();
    custom_rows.push(ui::toggle_row(
        "media-lyrics-word-glow",
        ctx.tr(text::LYRICS_WORD_GLOW),
        None,
        axes.word_glow,
        !ctx.editable,
        None,
        move |value, _, cx| {
            let _ = o_glow.update(cx, |view, cx| {
                view.edit(cx, |draft| {
                    let bar = &mut draft.components.media_bar;
                    if !bar.lyrics_effect_customized {
                        let resolved = bar.resolved_lyric_effect_axes();
                        bar.lyrics_highlight_granularity = resolved.granularity;
                        bar.lyrics_fill_style = resolved.fill;
                        bar.lyrics_motion_style = resolved.motion;
                        bar.lyrics_word_glow = resolved.word_glow;
                        bar.lyrics_unsung_defocus = resolved.unsung_defocus;
                    }
                    bar.lyrics_word_glow = value;
                    bar.lyrics_effect_customized = true;
                });
            });
        },
        cx,
    ));

    if axes.word_glow {
        custom_rows.push(ctx.slider_row(
            "media-lyrics-glow-radius",
            text::LYRICS_GLOW_RADIUS,
            None,
            SliderKey::LyricsGlowRadiusPx,
            format!("{} px", mb.lyrics_glow_radius_px),
            !ctx.editable,
            cx,
        ));
        custom_rows.push(ctx.slider_row(
            "media-lyrics-glow-strength",
            text::LYRICS_GLOW_STRENGTH,
            None,
            SliderKey::LyricsGlowStrength,
            format!("{}%", mb.lyrics_glow_strength),
            !ctx.editable,
            cx,
        ));
    }

    let o_defocus = ctx.owner.clone();
    custom_rows.push(ui::toggle_row(
        "media-lyrics-unsung-defocus",
        ctx.tr(text::LYRICS_UNSUNG_DEFOCUS),
        None,
        axes.unsung_defocus,
        !ctx.editable,
        None,
        move |value, _, cx| {
            let _ = o_defocus.update(cx, |view, cx| {
                view.edit(cx, |draft| {
                    let bar = &mut draft.components.media_bar;
                    if !bar.lyrics_effect_customized {
                        let resolved = bar.resolved_lyric_effect_axes();
                        bar.lyrics_highlight_granularity = resolved.granularity;
                        bar.lyrics_fill_style = resolved.fill;
                        bar.lyrics_motion_style = resolved.motion;
                        bar.lyrics_word_glow = resolved.word_glow;
                        bar.lyrics_unsung_defocus = resolved.unsung_defocus;
                    }
                    bar.lyrics_unsung_defocus = value;
                    bar.lyrics_effect_customized = true;
                });
            });
        },
        cx,
    ));

    custom_rows.push(ctx.slider_row(
        "media-lyrics-inactive-blur",
        text::LYRICS_INACTIVE_BLUR,
        None,
        SliderKey::LyricsInactiveBlurTenthsPx,
        format!(
            "{:.1} px",
            f32::from(mb.lyrics_inactive_blur_tenths_px) / 10.0
        ),
        !ctx.editable,
        cx,
    ));

    let custom_card = ui::collapsible_card(
        "group-media-lyrics-custom-effect",
        IconName::Settings2,
        ctx.tr(text::GROUP_LYRICS_CUSTOM_EFFECT),
        Some(if ctx.is_expanded(GroupId::MediaLyricsCustomEffect) {
            ctx.tr(text::GROUP_LYRICS_CUSTOM_EFFECT_HINT).into()
        } else {
            custom_summary.into()
        }),
        custom_unmatched.then(|| ui::status_tag(ctx.tr(text::LYRICS_EFFECT_CUSTOM_TAG), false)),
        ctx.is_expanded(GroupId::MediaLyricsCustomEffect),
        ctx.toggle_group_cb(GroupId::MediaLyricsCustomEffect),
        custom_rows,
        cx,
    );

    rows.push(ui::toggle_row(
        "lyrics-auto-color",
        ctx.tr(text::LYRICS_AUTO_COLOR),
        Some(ctx.tr(text::LYRICS_AUTO_COLOR_HINT).into()),
        mb.lyrics_auto_color,
        !ctx.editable,
        None,
        move |value, _, cx| {
            let _ = o_auto_color.update(cx, |view, cx| {
                view.edit(cx, |draft| {
                    let bar = &mut draft.components.media_bar;
                    bar.lyrics_auto_color = value;
                    if !value {
                        if bar.lyrics_custom_highlight_hex.is_none() {
                            bar.lyrics_custom_highlight_hex = Some("#7CC0FF".into());
                        }
                        if bar.lyrics_custom_base_hex.is_none() {
                            bar.lyrics_custom_base_hex = Some("#9AA6BC".into());
                        }
                    }
                });
            });
        },
        cx,
    ));

    if !mb.lyrics_auto_color {
        rows.push(render_lyrics_hex_row(
            ctx,
            text::LYRICS_CUSTOM_HIGHLIGHT,
            "lyrics-hi-swatch",
            "apply-lyrics-hi-hex",
            LYRICS_HIGHLIGHT_PRESETS,
            mb.lyrics_custom_highlight_hex
                .as_deref()
                .unwrap_or("#7CC0FF"),
            ctx.view.lyrics_hi_hex_value(cx),
            ctx.view.lyrics_hi_hex_input(),
            SettingsWindow::set_lyrics_hi_hex,
            SettingsWindow::commit_lyrics_hi_hex,
            cx,
        ));
        rows.push(render_lyrics_hex_row(
            ctx,
            text::LYRICS_CUSTOM_BASE,
            "lyrics-base-swatch",
            "apply-lyrics-base-hex",
            LYRICS_BASE_PRESETS,
            mb.lyrics_custom_base_hex.as_deref().unwrap_or("#9AA6BC"),
            ctx.view.lyrics_base_hex_value(cx),
            ctx.view.lyrics_base_hex_input(),
            SettingsWindow::set_lyrics_base_hex,
            SettingsWindow::commit_lyrics_base_hex,
            cx,
        ));
    }

    rows.extend([
        ui::toggle_row(
            "lyrics-translation",
            ctx.tr(text::LYRICS_TRANSLATION),
            None,
            mb.lyrics_translation,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o_tr.update(cx, |view, cx| {
                    view.edit(cx, |d| d.components.media_bar.lyrics_translation = v);
                });
            },
            cx,
        ),
        ui::toggle_row(
            "lyrics-romanization",
            ctx.tr(text::LYRICS_ROMANIZATION),
            Some(ctx.tr(text::LYRICS_ROMANIZATION_HINT).into()),
            mb.lyrics_romanization,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o_rom.update(cx, |view, cx| {
                    view.edit(cx, |d| d.components.media_bar.lyrics_romanization = v);
                });
            },
            cx,
        ),
        ui::toggle_row(
            "lyrics-simplified",
            ctx.tr(text::LYRICS_SIMPLIFIED),
            None,
            mb.lyrics_simplified,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o_simp.update(cx, |view, cx| {
                    view.edit(cx, |d| d.components.media_bar.lyrics_simplified = v);
                });
            },
            cx,
        ),
        ui::toggle_row(
            "lyrics-apple-original",
            ctx.tr(text::APPLE_MUSIC_ORIGINAL_NAME),
            None,
            lyrics.apple_music_original_name,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o_am.update(cx, |view, cx| {
                    view.edit(cx, |d| d.lyrics.apple_music_original_name = v);
                });
            },
            cx,
        ),
    ]);

    let lyrics_display_card = ui::card_group(rows, cx);

    vec![
        lyrics_display_card,
        custom_card,
        lyrics_sources_card(ctx, cx),
        media_sources_and_toast_card(ctx, cx),
    ]
}

#[allow(clippy::too_many_arguments)]
fn render_lyrics_hex_row(
    ctx: &PageCtx<'_>,
    label: text::Text,
    swatch_id_prefix: &'static str,
    apply_btn_id: &'static str,
    presets: [(&'static str, u32); 8],
    current_hex: &str,
    raw_input: String,
    input_entity: Option<&Entity<InputState>>,
    on_pick_preset: impl Fn(
        &mut SettingsWindow,
        String,
        &mut Window,
        &mut gpui_kit::Context<SettingsWindow>,
    ) + Copy
    + 'static,
    on_commit: impl Fn(&mut SettingsWindow, &mut gpui_kit::Context<SettingsWindow>) + Copy + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let trimmed = raw_input.trim();
    let hex_invalid = !trimmed.is_empty() && parse_hex_rgba(trimmed).is_err();

    let mut swatches = h_flex().gap_1p5().items_center();
    for (ix, (hex, color_u32)) in presets.into_iter().enumerate() {
        let selected = current_hex.eq_ignore_ascii_case(hex);
        let owner = ctx.owner.clone();
        swatches = swatches.child(
            div()
                .id((swatch_id_prefix, ix))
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
                            on_pick_preset(view, hex.to_owned(), window, cx);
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
        .when_some(input_entity, |this, input| {
            this.child(
                div()
                    .w(rems(6.75))
                    .child(Input::new(input).small().disabled(!ctx.editable)),
            )
        })
        .child(
            Button::new(apply_btn_id)
                .outline()
                .small()
                .label(ctx.tr(text::APPLY_ACCENT_HEX))
                .disabled(!ctx.editable || hex_invalid)
                .on_click(move |_, _, cx| {
                    let _ = apply_owner.update(cx, |view, cx| on_commit(view, cx));
                }),
        );

    let desc = hex_invalid.then(|| SharedString::from(ctx.tr(text::ACCENT_HEX_INVALID)));
    ui::setting_row(ctx.tr(label), desc, hex_controls, None, cx)
}

fn render_spectrum_and_metrics_tab(ctx: &PageCtx<'_>, cx: &App) -> Vec<AnyElement> {
    let mb = &ctx.draft.components.media_bar;
    let o_color = ctx.owner.clone();
    let o_src = ctx.owner.clone();
    let o_mute = ctx.owner.clone();

    let spectrum_card = ui::card_group(
        vec![
            ui::stacked_row(
                ctx.tr(text::SPECTRUM_STYLE),
                None,
                spectrum_chip_grid(
                    "media-spectrum",
                    mb.spectrum_style,
                    ctx.editable,
                    ctx.locale,
                    ctx.owner.clone(),
                    cx,
                ),
                cx,
            ),
            ui::setting_row(
                ctx.tr(text::SPECTRUM_COLOR_MODE),
                None,
                ui::choice_pills(
                    "media-spectrum-color-mode",
                    mb.spectrum_color_mode,
                    vec![
                        (
                            SpectrumColorMode::Accent,
                            ctx.tr(text::SPECTRUM_COLOR_ACCENT).into(),
                        ),
                        (
                            SpectrumColorMode::Monochrome,
                            ctx.tr(text::SPECTRUM_COLOR_MONO).into(),
                        ),
                    ],
                    !ctx.editable,
                    move |mode, _, cx| {
                        let _ = o_color.update(cx, |view, cx| {
                            view.edit(cx, |d| {
                                d.components.media_bar.spectrum_color_mode = mode;
                            });
                        });
                    },
                    cx,
                ),
                None,
                cx,
            ),
            ctx.slider_row(
                "media-spectrum-bands",
                text::SPECTRUM_BANDS,
                None,
                SliderKey::SpectrumBands,
                format!("{}", mb.spectrum_bands),
                !ctx.editable,
                cx,
            ),
            ctx.slider_row(
                "media-spectrum-fps",
                text::SPECTRUM_FPS,
                None,
                SliderKey::SpectrumFps,
                format!("{} FPS", mb.spectrum_fps),
                !ctx.editable,
                cx,
            ),
            ctx.slider_row(
                "media-spectrum-sensitivity",
                text::SPECTRUM_SENSITIVITY,
                None,
                SliderKey::SpectrumSensitivity,
                format!("{}%", mb.spectrum_sensitivity),
                !ctx.editable,
                cx,
            ),
            ui::setting_row(
                ctx.tr(text::SPECTRUM_SOURCE),
                None,
                ui::choice_pills(
                    "media-spectrum-source",
                    mb.spectrum_source,
                    vec![
                        (
                            SpectrumSourceMode::FollowMedia,
                            ctx.tr(text::SPECTRUM_SOURCE_FOLLOW).into(),
                        ),
                        (
                            SpectrumSourceMode::MediaApplication,
                            ctx.tr(text::SPECTRUM_SOURCE_MEDIA_APP).into(),
                        ),
                        (
                            SpectrumSourceMode::AllApplications,
                            ctx.tr(text::SPECTRUM_SOURCE_ALL_APPS).into(),
                        ),
                    ],
                    !ctx.editable,
                    move |v, _, cx| {
                        let _ = o_src.update(cx, |view, cx| {
                            view.edit(cx, |d| d.components.media_bar.spectrum_source = v);
                        });
                    },
                    cx,
                ),
                None,
                cx,
            ),
            ui::toggle_row(
                "media-spectrum-ignore-mute",
                ctx.tr(text::SPECTRUM_IGNORE_MUTE),
                Some(ctx.tr(text::SPECTRUM_IGNORE_MUTE_HINT).into()),
                mb.spectrum_ignore_endpoint_mute,
                !ctx.editable,
                None,
                move |v, _, cx| {
                    let _ = o_mute.update(cx, |view, cx| {
                        view.edit(cx, |d| {
                            d.components.media_bar.spectrum_ignore_endpoint_mute = v;
                        });
                    });
                },
                cx,
            ),
        ],
        cx,
    );

    // 独立「系统监控」卡片组
    let o_mode = ctx.owner.clone();
    let o_style = ctx.owner.clone();
    let mut metric_checks = h_flex().flex_wrap().gap_3();
    for (ix, (kind, label)) in METRICS.into_iter().enumerate() {
        let checked = mb.metrics_enabled.contains(&kind);
        let owner = ctx.owner.clone();
        metric_checks = metric_checks.child(
            Checkbox::new(("metric-kind", ix))
                .checked(checked)
                .disabled(!ctx.editable)
                .label(ctx.tr(label))
                .on_change(move |next, _, cx| {
                    let on = *next;
                    let _ = owner.update(cx, |view, cx| {
                        view.edit(cx, |d| {
                            let list = &mut d.components.media_bar.metrics_enabled;
                            if on && !list.contains(&kind) {
                                list.push(kind);
                            } else if !on {
                                list.retain(|item| *item != kind);
                            }
                        });
                    });
                }),
        );
    }

    let metrics_heading = div()
        .pt_2()
        .px_1()
        .text_xs()
        .font_medium()
        .text_color(cx.theme().muted_foreground)
        .child(ctx.tr(text::METRICS_SECTION_TITLE))
        .into_any_element();

    let metrics_card = ui::card_group(
        vec![
            ui::setting_row(ctx.tr(text::METRICS_ITEMS), None, metric_checks, None, cx),
            ui::setting_row(
                ctx.tr(text::METRICS_MODE),
                None,
                ui::choice_pills(
                    "media-metrics-mode",
                    mb.metrics_mode,
                    vec![
                        (MetricsLayoutMode::Cycle, ctx.tr(text::METRICS_CYCLE).into()),
                        (MetricsLayoutMode::Split, ctx.tr(text::METRICS_SPLIT).into()),
                    ],
                    !ctx.editable,
                    move |v, _, cx| {
                        let _ = o_mode.update(cx, |view, cx| {
                            view.edit(cx, |d| d.components.media_bar.metrics_mode = v);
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
                    "media-metrics-style",
                    mb.metrics_style,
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
                    !ctx.editable,
                    false,
                    move |v, _, cx| {
                        let _ = o_style.update(cx, |view, cx| {
                            view.edit(cx, |d| d.components.media_bar.metrics_style = v);
                        });
                    },
                ),
                None,
                cx,
            ),
            ctx.slider_row(
                "media-metrics-cycle-interval",
                text::METRICS_CYCLE_INTERVAL,
                Some(ctx.tr(text::METRICS_CYCLE_INTERVAL_HINT).into()),
                SliderKey::MetricsCycleIntervalSecs,
                format!("{} s", mb.metrics_cycle_interval_secs),
                !ctx.editable || mb.metrics_mode != MetricsLayoutMode::Cycle,
                cx,
            ),
        ],
        cx,
    );

    vec![spectrum_card, metrics_heading, metrics_card]
}

/// 配合契约默认 `CoverHoverMode::Zoom`，保留旧配置反序列化 `Off` 的收敛显示，消除假高亮与不可回退。
fn canonical_cover_hover(mode: CoverHoverMode) -> CoverHoverMode {
    match mode {
        CoverHoverMode::Off => CoverHoverMode::Zoom,
        other => other,
    }
}

fn cover_and_text_card(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let mb = &ctx.draft.components.media_bar;

    let o1 = ctx.owner.clone();
    let o2 = ctx.owner.clone();
    let o3 = ctx.owner.clone();
    let o4 = ctx.owner.clone();
    let o5 = ctx.owner.clone();
    let o6 = ctx.owner.clone();
    let o7 = ctx.owner.clone();
    let o8 = ctx.owner.clone();
    let o9 = ctx.owner.clone();
    let o10 = ctx.owner.clone();

    let hover_val = canonical_cover_hover(mb.cover_hover);

    let mut rows = vec![
        ui::setting_row(
            ctx.tr(text::COVER_PROGRESS),
            None,
            ui::choice_pills(
                "media-cover-progress",
                mb.cover_progress,
                vec![
                    (
                        CoverProgressMode::None,
                        ctx.tr(text::COVER_PROGRESS_NONE).into(),
                    ),
                    (
                        CoverProgressMode::Line,
                        ctx.tr(text::COVER_PROGRESS_LINE).into(),
                    ),
                    (
                        CoverProgressMode::Fill,
                        ctx.tr(text::COVER_PROGRESS_FILL).into(),
                    ),
                ],
                !ctx.editable,
                move |v, _, cx| {
                    let _ = o1.update(cx, |view, cx| {
                        view.edit(cx, |d| d.components.media_bar.cover_progress = v);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::COVER_HOVER),
            None,
            ui::choice_pills(
                "media-cover-hover",
                hover_val,
                vec![
                    (CoverHoverMode::Zoom, ctx.tr(text::COVER_HOVER_ZOOM).into()),
                    (
                        CoverHoverMode::Preview,
                        ctx.tr(text::COVER_HOVER_PREVIEW).into(),
                    ),
                    (CoverHoverMode::None, ctx.tr(text::DISABLED).into()),
                ],
                !ctx.editable,
                move |v, _, cx| {
                    let _ = o2.update(cx, |view, cx| {
                        view.edit(cx, |d| d.components.media_bar.cover_hover = v);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::toggle_row(
            "media-cover-compact",
            ctx.tr(text::COVER_COMPACT),
            None,
            mb.cover_compact,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o3.update(cx, |view, cx| {
                    view.edit(cx, |d| d.components.media_bar.cover_compact = v);
                });
            },
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::TEXT_LAYOUT),
            None,
            ui::choice_pills(
                "media-text-layout",
                mb.text_layout,
                vec![
                    (
                        TextLayoutMode::TwoLineAdaptive,
                        ctx.tr(text::TEXT_TWO_LINE_ADAPTIVE).into(),
                    ),
                    (
                        TextLayoutMode::SingleLine,
                        ctx.tr(text::TEXT_SINGLE_LINE).into(),
                    ),
                    (
                        TextLayoutMode::TwoLineCenter,
                        ctx.tr(text::TEXT_TWO_LINE_CENTER).into(),
                    ),
                ],
                !ctx.editable,
                move |v, _, cx| {
                    let _ = o4.update(cx, |view, cx| {
                        view.edit(cx, |d| d.components.media_bar.text_layout = v);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::TEXT_ALIGN),
            None,
            ui::choice_pills(
                "media-text-align",
                mb.text_align,
                vec![
                    (TextAlignMode::Left, ctx.tr(text::ALIGN_LEFT).into()),
                    (TextAlignMode::Center, ctx.tr(text::ALIGN_CENTER).into()),
                    (TextAlignMode::Right, ctx.tr(text::ALIGN_RIGHT).into()),
                ],
                !ctx.editable,
                move |v, _, cx| {
                    let _ = o5.update(cx, |view, cx| {
                        view.edit(cx, |d| d.components.media_bar.text_align = v);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::toggle_row(
            "media-marquee",
            ctx.tr(text::MARQUEE_ENABLED),
            None,
            mb.marquee_enabled,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o6.update(cx, |view, cx| {
                    view.edit(cx, |d| d.components.media_bar.marquee_enabled = v);
                });
            },
            cx,
        ),
        ui::toggle_row(
            "media-bottom-progress",
            ctx.tr(text::BOTTOM_PROGRESS_BAR),
            None,
            mb.bottom_progress_bar,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o7.update(cx, |view, cx| {
                    view.edit(cx, |d| d.components.media_bar.bottom_progress_bar = v);
                });
            },
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::HOVER_CONTROLS_MODE),
            None,
            ui::choice_pills(
                "media-hover-controls",
                mb.hover_controls_mode,
                vec![
                    (
                        HoverControlsMode::External,
                        ctx.tr(text::HOVER_EXTERNAL).into(),
                    ),
                    (
                        HoverControlsMode::InlineBlur,
                        ctx.tr(text::HOVER_INLINE_BLUR).into(),
                    ),
                    (HoverControlsMode::Off, ctx.tr(text::DISABLED).into()),
                ],
                !ctx.editable,
                move |v, _, cx| {
                    let _ = o8.update(cx, |view, cx| {
                        view.edit(cx, |d| d.components.media_bar.hover_controls_mode = v);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::toggle_row(
            "media-tooltip-enabled",
            ctx.tr(text::TOOLTIP_ENABLED),
            None,
            mb.tooltip_enabled,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o9.update(cx, |view, cx| {
                    view.edit(cx, |d| d.components.media_bar.tooltip_enabled = v);
                });
            },
            cx,
        ),
        ui::toggle_row(
            "media-tooltip-hints",
            ctx.tr(text::TOOLTIP_HINTS),
            None,
            mb.tooltip_hints_enabled,
            !ctx.editable || !mb.tooltip_enabled,
            None,
            move |v, _, cx| {
                let _ = o10.update(cx, |view, cx| {
                    view.edit(cx, |d| d.components.media_bar.tooltip_hints_enabled = v);
                });
            },
            cx,
        ),
    ];

    if mb.hover_controls_mode != HoverControlsMode::Off {
        const QUICK_BTN_META: [(QuickControlButton, text::Text); 7] = [
            (QuickControlButton::Previous, text::QUICK_BTN_PREVIOUS),
            (QuickControlButton::PlayPause, text::QUICK_BTN_PLAY_PAUSE),
            (QuickControlButton::Next, text::QUICK_BTN_NEXT),
            (QuickControlButton::OutputDevice, text::OUTPUT_DEVICE),
            (QuickControlButton::InputDevice, text::INPUT_DEVICE),
            (QuickControlButton::AppVolume, text::APP_VOLUME),
            (QuickControlButton::Queue, text::QUICK_BTN_QUEUE),
        ];
        let mut checks = h_flex().flex_wrap().gap_3();
        let active_count = mb.quick_control_buttons.len();
        for (idx, (btn, label)) in QUICK_BTN_META.into_iter().enumerate() {
            let checked = mb.quick_control_buttons.contains(&btn);
            let owner = ctx.owner.clone();
            let locked_last = checked && active_count <= 1;
            checks = checks.child(
                Checkbox::new(ElementId::Name(format!("media-quick-btn-{idx}").into()))
                    .checked(checked)
                    .disabled(!ctx.editable || locked_last)
                    .label(ctx.tr(label))
                    .on_change(move |next, _, cx| {
                        let enabled = *next;
                        let _ = owner.update(cx, |view, cx| {
                            view.edit(cx, |d| {
                                let list = &mut d.components.media_bar.quick_control_buttons;
                                if enabled {
                                    if !list.contains(&btn) {
                                        let mut rebuilt = Vec::with_capacity(list.len() + 1);
                                        for (candidate, _) in QUICK_BTN_META {
                                            if candidate == btn || list.contains(&candidate) {
                                                rebuilt.push(candidate);
                                            }
                                        }
                                        *list = rebuilt;
                                    }
                                } else if list.len() > 1 {
                                    list.retain(|item| *item != btn);
                                }
                            });
                        });
                    }),
            );
        }
        rows.insert(
            rows.len() - 2,
            ui::stacked_row(
                ctx.tr(text::QUICK_CONTROL_BUTTONS),
                Some(ctx.tr(text::QUICK_CONTROL_BUTTONS_HINT).into()),
                checks,
                cx,
            ),
        );
    }

    ui::collapsible_card(
        "group-media-cover-text",
        IconName::LayoutDashboard,
        ctx.tr(text::GROUP_COVER_TEXT),
        None,
        None,
        ctx.is_expanded(GroupId::MediaCoverText),
        ctx.toggle_group_cb(GroupId::MediaCoverText),
        rows,
        cx,
    )
}

fn quick_launch_card(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let ql = &ctx.draft.components.quick_launch;
    let o_ql_add = ctx.owner.clone();
    let o_ql_add_row = ctx.owner.clone();
    let independent_action = ctx.independent_action;

    let mut rows = vec![ui::action_row(
        "media-add-launch-file-row",
        ctx.tr(text::LAUNCH_FILES),
        None,
        Button::new("browse-launch-files")
            .outline()
            .small()
            .label(ctx.tr(text::ADD_LAUNCH_FILE))
            .disabled(!independent_action)
            .on_click(move |_, _, cx| {
                let _ = o_ql_add.update(cx, |view, cx| view.choose_quick_launch_files(cx));
            }),
        None,
        move |_, cx| {
            if independent_action {
                let _ = o_ql_add_row.update(cx, |view, cx| view.choose_quick_launch_files(cx));
            }
        },
        cx,
    )];

    let count = ql.entries.len();
    for (index, path) in ql.entries.iter().enumerate() {
        let title = quick_launch_name(path).unwrap_or(path).to_owned();
        let key = SharedString::from(path.clone());
        let make_btn =
            |action: &'static str, label: &'static str, offset: Option<isize>, enabled: bool| {
                let owner = ctx.owner.clone();
                let path = path.clone();
                Button::new((ElementId::from(action), key.clone()))
                    .ghost()
                    .small()
                    .label(label)
                    .disabled(!ctx.editable || !enabled)
                    .on_click(move |_, _, cx| {
                        let path = path.clone();
                        let _ = owner.update(cx, |view, cx| {
                            view.edit(cx, |d| {
                                let entries = &mut d.components.quick_launch.entries;
                                if let Some(pos) = entries.iter().position(|e| *e == path) {
                                    if let Some(offset) = offset {
                                        if let Some(target) = pos
                                            .checked_add_signed(offset)
                                            .filter(|&t| t < entries.len())
                                        {
                                            entries.swap(pos, target);
                                        }
                                    } else {
                                        entries.remove(pos);
                                    }
                                }
                            });
                        });
                    })
            };
        rows.push(ui::setting_row(
            title,
            Some(SharedString::from(path.clone())),
            h_flex()
                .gap_1()
                .child(make_btn(
                    "launch-up",
                    ctx.tr(text::MOVE_UP),
                    Some(-1),
                    index > 0,
                ))
                .child(make_btn(
                    "launch-down",
                    ctx.tr(text::MOVE_DOWN),
                    Some(1),
                    index + 1 < count,
                ))
                .child(make_btn("launch-remove", ctx.tr(text::REMOVE), None, true)),
            None,
            cx,
        ));
    }

    ui::collapsible_card(
        "group-media-quick-launch",
        IconName::PanelBottom,
        ctx.tr(text::GROUP_QUICK_LAUNCH),
        None,
        None,
        ctx.is_expanded(GroupId::MediaQuickLaunch),
        ctx.toggle_group_cb(GroupId::MediaQuickLaunch),
        rows,
        cx,
    )
}

fn lyrics_sources_card(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let lyrics = &ctx.draft.lyrics;

    let o_local = ctx.owner.clone();
    let o_add = ctx.owner.clone();
    let o_add_row = ctx.owner.clone();
    let independent_action = ctx.independent_action;
    let o_rule = ctx.owner.clone();
    let o_all = ctx.owner.clone();

    let mut rows = vec![
        ui::setting_row(
            ctx.tr(text::LOCAL_MODE),
            None,
            ui::choice_pills(
                "lyrics-local-mode",
                lyrics.sources.local_mode,
                vec![
                    (LocalMode::First, ctx.tr(text::LOCAL_FIRST).into()),
                    (LocalMode::FallbackOnly, ctx.tr(text::LOCAL_FALLBACK).into()),
                    (LocalMode::Disabled, ctx.tr(text::DISABLED).into()),
                ],
                !ctx.editable,
                move |v, _, cx| {
                    let _ = o_local.update(cx, |view, cx| {
                        view.edit(cx, |d| d.lyrics.sources.local_mode = v);
                    });
                },
                cx,
            ),
            None,
            cx,
        ),
        ui::action_row(
            "lyrics-add-folder-row",
            ctx.tr(text::FOLDERS),
            None,
            Button::new("add-folder")
                .outline()
                .small()
                .label(ctx.tr(text::ADD_FOLDER))
                .disabled(!independent_action)
                .on_click(move |_, _, cx| {
                    let _ = o_add.update(cx, |view, cx| view.choose_folders(cx));
                }),
            None,
            move |_, cx| {
                if independent_action {
                    let _ = o_add_row.update(cx, |view, cx| view.choose_folders(cx));
                }
            },
            cx,
        ),
    ];

    for folder in &lyrics.folders {
        let path = folder.clone();
        let owner = ctx.owner.clone();
        rows.push(ui::setting_row(
            SharedString::from(path.clone()),
            None,
            Button::new((
                ElementId::from("remove-folder"),
                SharedString::from(path.clone()),
            ))
            .ghost()
            .small()
            .label(ctx.tr(text::REMOVE))
            .disabled(!ctx.editable)
            .on_click(move |_, _, cx| {
                let target = path.clone();
                let _ = owner.update(cx, |view, cx| {
                    view.edit(cx, |d| d.lyrics.folders.retain(|item| *item != target));
                });
            }),
            None,
            cx,
        ));
    }

    let all_online = lyrics.sources.enabled_source_ids.is_none();
    rows.push(ui::setting_row(
        ctx.tr(text::ONLINE_RULE),
        None,
        ui::dropdown_select(
            "lyrics-online-rule",
            lyrics.sources.online_rule,
            vec![
                (OnlineRule::Default, ctx.tr(text::AUTOMATIC).into()),
                (OnlineRule::Sequential, ctx.tr(text::SEQUENTIAL).into()),
                (
                    OnlineRule::ParallelOrdered,
                    ctx.tr(text::PARALLEL_ORDERED).into(),
                ),
                (
                    OnlineRule::ParallelFirstAvailable,
                    ctx.tr(text::PARALLEL_FASTEST).into(),
                ),
            ],
            !ctx.editable,
            false,
            move |v, _, cx| {
                let _ = o_rule.update(cx, |view, cx| {
                    view.edit(cx, |d| d.lyrics.sources.online_rule = v);
                });
            },
        ),
        None,
        cx,
    ));

    rows.push(ui::toggle_row(
        "lyrics-all-providers",
        ctx.tr(text::ALL_PROVIDERS),
        None,
        all_online,
        !ctx.editable,
        None,
        move |value, _, cx| {
            let _ = o_all.update(cx, |view, cx| {
                view.edit(cx, |d| {
                    d.lyrics.sources.enabled_source_ids = (!value).then(|| {
                        LYRIC_SOURCES
                            .iter()
                            .map(|(source, _)| source.id().into())
                            .collect()
                    });
                });
            });
        },
        cx,
    ));

    let mut provider_checks = h_flex().flex_wrap().gap_3();
    for (source, label) in LYRIC_SOURCES {
        let id = source.id();
        let checked = lyrics
            .sources
            .enabled_source_ids
            .as_ref()
            .is_none_or(|ids| ids.iter().any(|item| item == id));
        let owner = ctx.owner.clone();
        provider_checks = provider_checks.child(
            Checkbox::new((ElementId::from("lyrics-src"), id))
                .checked(checked)
                .disabled(all_online || !ctx.editable)
                .label(ctx.tr(label))
                .on_change(move |next, _, cx| {
                    let enabled = *next;
                    let _ = owner.update(cx, |view, cx| {
                        view.edit(cx, |d| {
                            if let Some(ids) = &mut d.lyrics.sources.enabled_source_ids {
                                if enabled && !ids.iter().any(|item| item == id) {
                                    ids.push(id.into());
                                } else if !enabled {
                                    ids.retain(|item| item != id);
                                }
                            }
                        });
                    });
                }),
        );
    }
    rows.push(ui::content_row(provider_checks));

    let priority_disabled = lyrics.sources.online_rule == OnlineRule::Default || !ctx.editable;
    let priority_hint = (lyrics.sources.online_rule == OnlineRule::Default)
        .then(|| SharedString::from(ctx.tr(text::LYRICS_PRIORITY_AUTO_HINT)));
    let mut ordered = lyrics.sources.priority_source_ids.clone();
    for (source, _) in LYRIC_SOURCES {
        if !ordered.iter().any(|item| item == source.id()) {
            ordered.push(source.id().into());
        }
    }
    let count = ordered.len();
    let mut priority_list = v_flex().w_full().gap_1();
    for (index, id) in ordered.into_iter().enumerate() {
        let title = LYRIC_SOURCES
            .iter()
            .find(|(source, _)| source.id() == id)
            .map(|(_, label)| ctx.tr(*label))
            .unwrap_or(&id)
            .to_owned();
        let make_btn = |action: &'static str, label: &'static str, offset: isize, enabled: bool| {
            let owner = ctx.owner.clone();
            let source_id = id.clone();
            Button::new((ElementId::from(action), SharedString::from(id.clone())))
                .ghost()
                .small()
                .label(label)
                .disabled(priority_disabled || !enabled)
                .on_click(move |_, _, cx| {
                    let source_id = source_id.clone();
                    let _ = owner.update(cx, |view, cx| {
                        view.edit(cx, |d| {
                            let items = &mut d.lyrics.sources.priority_source_ids;
                            for (source, _) in LYRIC_SOURCES {
                                if !items.iter().any(|item| item == source.id()) {
                                    items.push(source.id().into());
                                }
                            }
                            if let Some(pos) = items.iter().position(|item| *item == source_id)
                                && let Some(target) = pos
                                    .checked_add_signed(offset)
                                    .filter(|&target| target < items.len())
                            {
                                items.swap(pos, target);
                            }
                        });
                    });
                })
        };
        priority_list = priority_list.child(
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .py_0p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(if priority_disabled {
                            cx.theme().muted_foreground
                        } else {
                            cx.theme().foreground
                        })
                        .child(format!("{}. {title}", index + 1)),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(make_btn("lyrics-up", ctx.tr(text::MOVE_UP), -1, index > 0))
                        .child(make_btn(
                            "lyrics-down",
                            ctx.tr(text::MOVE_DOWN),
                            1,
                            index + 1 < count,
                        )),
                ),
        );
    }

    rows.push(ui::stacked_row(
        ctx.tr(text::LYRICS_PRIORITY),
        priority_hint,
        priority_list,
        cx,
    ));

    ui::collapsible_card(
        "group-media-lyrics-sources",
        IconName::FileText,
        ctx.tr(text::GROUP_LYRICS_SOURCES),
        None,
        None,
        ctx.is_expanded(GroupId::MediaLyricsSources),
        ctx.toggle_group_cb(GroupId::MediaLyricsSources),
        rows,
        cx,
    )
}

fn media_sources_and_toast_card(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let media = &ctx.draft.media_and_notifications;
    let policy = &media.policy;
    let notices = &media.notifications;

    let preferred = match &policy.selection {
        SelectionMode::PreferredApplication { source_id } => Some(source_id.as_str()),
        _ => None,
    };
    let mut sources = ctx.view.media_sources.clone();
    sources.extend([netease::SOURCE_ID.to_owned(), kugou::SOURCE_ID.to_owned()]);
    sources.extend(preferred.map(str::to_owned));
    sources.extend(policy.allowed_sources.iter().flatten().cloned());
    sources.sort_unstable();
    sources.dedup();

    let source_label = |id: &str| -> SharedString {
        match id {
            netease::SOURCE_ID => ctx.tr(text::NETEASE_NAME).into(),
            kugou::SOURCE_ID => ctx.tr(text::KUGOU_LYRICS).into(),
            _ => SharedString::from(id.to_owned()),
        }
    };

    let sel_choices: Vec<_> = [
        (SelectionMode::Automatic, ctx.tr(text::AUTOMATIC).into()),
        (
            SelectionMode::LatestSession,
            ctx.tr(text::LATEST_MEDIA).into(),
        ),
    ]
    .into_iter()
    .chain(sources.iter().map(|id| {
        (
            SelectionMode::PreferredApplication {
                source_id: id.clone(),
            },
            source_label(id),
        )
    }))
    .collect();

    let o_sel = ctx.owner.clone();
    let o_ref = ctx.owner.clone();
    let o_ne = ctx.owner.clone();
    let o_kg = ctx.owner.clone();
    let o_flt = ctx.owner.clone();
    let o_toast = ctx.owner.clone();
    let o_fs = ctx.owner.clone();
    let o_disp = ctx.owner.clone();
    let o_anc = ctx.owner.clone();

    let mut filter_checks = h_flex().flex_wrap().gap_3();
    for id in &sources {
        let allowed = policy
            .allowed_sources
            .as_ref()
            .is_some_and(|ids| ids.contains(id));
        let owner = ctx.owner.clone();
        let id_clone = id.clone();
        filter_checks = filter_checks.child(
            Checkbox::new((
                ElementId::from("media-filter-src"),
                SharedString::from(id.clone()),
            ))
            .checked(allowed)
            .disabled(!ctx.editable || policy.allowed_sources.is_none())
            .label(source_label(id))
            .on_change(move |next, _, cx| {
                let on = *next;
                let target = id_clone.clone();
                let _ = owner.update(cx, |view, cx| {
                    view.edit(cx, |d| {
                        if let Some(allowed) = &mut d.media_and_notifications.policy.allowed_sources
                        {
                            if on && !allowed.contains(&target) {
                                allowed.push(target.clone());
                            } else if !on {
                                allowed.retain(|s| *s != target);
                            }
                        }
                    });
                });
            }),
        );
    }

    let mut displays = ctx.view.displays.clone();
    displays.extend(notices.fixed_display.clone());
    displays.sort_unstable();
    displays.dedup();
    let disp_choices: Vec<_> =
        std::iter::once((None, SharedString::from(ctx.tr(text::FOREGROUND_DISPLAY))))
            .chain(displays.into_iter().map(|id| (Some(id.clone()), id.into())))
            .collect();

    let notice_enabled = ctx.editable && notices.enabled;

    let rows = vec![
        ui::setting_row(
            ctx.tr(text::SELECTION),
            None,
            h_flex()
                .gap_2()
                .items_center()
                .child(ui::dropdown_select(
                    "media-selection",
                    policy.selection.clone(),
                    sel_choices,
                    !ctx.editable,
                    true,
                    move |v, _, cx| {
                        let _ = o_sel.update(cx, |view, cx| {
                            view.edit(cx, |d| {
                                d.media_and_notifications.policy.selection = v.clone()
                            });
                        });
                    },
                ))
                .child(
                    Button::new("refresh-players")
                        .outline()
                        .small()
                        .label(ctx.tr(text::REFRESH_PLAYERS))
                        .disabled(!ctx.independent_action)
                        .on_click(move |_, _, cx| {
                            let _ = o_ref.update(cx, |view, cx| view.refresh_media(cx));
                        }),
                ),
            None,
            cx,
        ),
        ui::toggle_row(
            "media-netease-source",
            ctx.tr(text::NETEASE),
            None,
            media.netease_source,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o_ne.update(cx, |view, cx| {
                    view.edit(cx, |d| d.media_and_notifications.netease_source = v);
                });
            },
            cx,
        ),
        ui::toggle_row(
            "media-kugou-source",
            ctx.tr(text::KUGOU),
            None,
            media.kugou_source,
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o_kg.update(cx, |view, cx| {
                    view.edit(cx, |d| d.media_and_notifications.kugou_source = v);
                });
            },
            cx,
        ),
        ui::toggle_row(
            "media-filter-enabled",
            ctx.tr(text::FILTER_ENABLED),
            Some(ctx.tr(text::FILTER_HINT).into()),
            policy.allowed_sources.is_some(),
            !ctx.editable,
            None,
            move |v, _, cx| {
                let _ = o_flt.update(cx, |view, cx| {
                    view.edit(cx, |d| {
                        d.media_and_notifications.policy.allowed_sources = v.then(Vec::new);
                    });
                });
            },
            cx,
        ),
        ui::content_row(filter_checks),
        ui::toggle_row(
            "media-toast-enabled",
            ctx.tr(text::NOTIFICATIONS_ON),
            None,
            notices.enabled,
            !ctx.editable,
            None,
            move |enabled, _, cx| {
                let _ = o_toast.update(cx, |view, cx| {
                    view.edit(cx, |draft| {
                        draft.media_and_notifications.notifications.enabled = enabled;
                    });
                });
            },
            cx,
        ),
        ui::toggle_row(
            "media-toast-fullscreen",
            ctx.tr(text::FULLSCREEN),
            None,
            notices.show_when_fullscreen,
            !notice_enabled,
            None,
            move |v, _, cx| {
                let _ = o_fs.update(cx, |view, cx| {
                    view.edit(cx, |d| {
                        d.media_and_notifications.notifications.show_when_fullscreen = v;
                    });
                });
            },
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::NOTIFICATION_DISPLAY),
            None,
            ui::dropdown_select(
                "media-toast-display",
                notices.fixed_display.clone(),
                disp_choices,
                !notice_enabled,
                true,
                move |v, _, cx| {
                    let _ = o_disp.update(cx, |view, cx| {
                        view.edit(cx, |d| {
                            d.media_and_notifications.notifications.fixed_display = v.clone();
                        });
                    });
                },
            ),
            None,
            cx,
        ),
        ui::setting_row(
            ctx.tr(text::NOTIFICATION_POSITION),
            None,
            ui::dropdown_select(
                "media-toast-anchor",
                notices.anchor,
                vec![
                    (NoticeAnchor::TopLeft, ctx.tr(text::TOP_LEFT).into()),
                    (NoticeAnchor::TopCenter, ctx.tr(text::TOP_CENTER).into()),
                    (NoticeAnchor::TopRight, ctx.tr(text::TOP_RIGHT).into()),
                    (NoticeAnchor::BottomLeft, ctx.tr(text::BOTTOM_LEFT).into()),
                    (
                        NoticeAnchor::BottomCenter,
                        ctx.tr(text::BOTTOM_CENTER).into(),
                    ),
                    (NoticeAnchor::BottomRight, ctx.tr(text::BOTTOM_RIGHT).into()),
                ],
                !notice_enabled,
                false,
                move |v, _, cx| {
                    let _ = o_anc.update(cx, |view, cx| {
                        view.edit(cx, |d| {
                            d.media_and_notifications.notifications.anchor = v;
                        });
                    });
                },
            ),
            None,
            cx,
        ),
    ];

    ui::collapsible_card(
        "group-media-sources-toast",
        IconName::Bell,
        ctx.tr(text::GROUP_MEDIA_TOAST),
        None,
        None,
        ctx.is_expanded(GroupId::MediaSourcesToast),
        ctx.toggle_group_cb(GroupId::MediaSourcesToast),
        rows,
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::canonical_cover_hover;
    use af_contract::settings::{CoverHoverMode, MediaBarVisualSettings};

    #[test]
    fn cover_hover_defaults_to_zoom_and_converges_legacy_off() {
        assert_eq!(CoverHoverMode::default(), CoverHoverMode::Zoom);
        assert_eq!(
            MediaBarVisualSettings::default().cover_hover,
            CoverHoverMode::Zoom
        );
        assert_eq!(
            canonical_cover_hover(CoverHoverMode::Off),
            CoverHoverMode::Zoom
        );
        assert_eq!(
            canonical_cover_hover(CoverHoverMode::Zoom),
            CoverHoverMode::Zoom
        );
        assert_eq!(
            canonical_cover_hover(CoverHoverMode::Preview),
            CoverHoverMode::Preview
        );
        assert_eq!(
            canonical_cover_hover(CoverHoverMode::None),
            CoverHoverMode::None
        );
    }
}
