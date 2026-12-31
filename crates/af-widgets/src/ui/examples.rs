//! `af-widgets::ui` 黄金范例：直接消费 `af-skin` Token、零魔法数字、无状态单帧声明式拼装。
//!
//! - `hover_control_bar`: 带悬停/激活态的水平快捷控制条（全部按钮视觉克制统一，禁用高饱和强调底色）。
//! - `audio_popover_card`: 带标签页、设备列表、可折叠混音区（含自定义滑块）与底栏的轻量弹窗卡片。
//! - `tooltip_bubble`: 自适应宽度且支持长文自动换行的即时提示气泡。

use af_render::{Frame, Image, Paint, Rect, TextAlign};
use af_skin::{FontWeight, Skin, TextSize};

use super::{Element, custom, div, h_divider, icon, text, v_divider};
use crate::{hc_subtle_fill, snap_dip, with_alpha};

// ============================================================================
// 范例 1：带悬停态的水平控制条（Hover Control Bar）
// ============================================================================

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum HoverBarHit {
    Previous,
    PlayPause,
    Next,
    OutputDevice,
    AppVolume,
    Queue,
    FullPanel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoverBarState {
    pub playing: bool,
    pub hovered: Option<HoverBarHit>,
    pub active_panel: Option<HoverBarHit>,
}

#[derive(Clone, Default)]
pub struct HoverBarIcons {
    pub previous: Option<Image>,
    pub play: Option<Image>,
    pub pause: Option<Image>,
    pub next: Option<Image>,
    pub output_device: Option<Image>,
    pub app_volume: Option<Image>,
    pub queue: Option<Image>,
    pub full_panel: Option<Image>,
}

/// 构造统一风格的栏外水平控制条。
///
/// 全部快捷按钮共用相同尺寸、圆角与克制悬停底色；**绝不为播放/暂停等单个按钮单独使用高饱和 `primary` 底色**。
pub fn hover_control_bar(
    state: &HoverBarState,
    icons: &HoverBarIcons,
    skin: &Skin,
) -> Element<HoverBarHit> {
    let ctrl = &skin.controls;
    let btn_icon = |id: HoverBarHit, img: Option<Image>| -> Element<HoverBarHit> {
        let hovered = state.hovered == Some(id);
        let active = state.active_panel == Some(id);
        let icon_node = match img {
            Some(img) => icon(img, ctrl.toolbar_icon_dip),
            None => text(fallback_glyph(id, state.playing))
                .text_role(TextSize::ToolbarLabel)
                .weight(FontWeight::Regular)
                .color(if active {
                    skin.colors.accent
                } else {
                    skin.colors.foreground
                })
                .text_align(TextAlign::Center),
        };

        div()
            .size(ctrl.toolbar_button_dip)
            .shrink_0()
            .items_center()
            .justify_center()
            .rounded(skin.radius.md_dip)
            .when(hovered && !active, |el| {
                let hover_bg = if skin.high_contrast {
                    hc_subtle_fill(skin)
                } else {
                    with_alpha(skin.colors.foreground, skin.colors.border[3])
                };
                el.bg(hover_bg)
                    .border(skin.radius.border_width_dip, skin.colors.border)
            })
            .when(active, |el| {
                let active_bg = if skin.high_contrast {
                    hc_subtle_fill(skin)
                } else {
                    skin.colors.selection
                };
                el.bg(active_bg).border(
                    skin.radius.border_width_dip,
                    with_alpha(skin.colors.accent, skin.colors.border_focused[3] / 2),
                )
            })
            .hit_id(id)
            .child(icon_node)
    };

    let play_icon = if state.playing {
        icons.pause.clone()
    } else {
        icons.play.clone()
    };

    let divider_h = (ctrl.toolbar_button_dip - skin.spacing.sm_dip).max(ctrl.toolbar_icon_dip);

    div()
        .flex_row()
        .items_center()
        .gap(ctrl.toolbar_gap_dip)
        .px(ctrl.toolbar_padding_x_dip)
        .py(ctrl.toolbar_padding_y_dip)
        .bg(skin.colors.popover)
        .rounded(skin.radius.card_dip)
        .border(skin.radius.border_width_dip, skin.colors.border)
        .child(btn_icon(HoverBarHit::Previous, icons.previous.clone()))
        .child(btn_icon(HoverBarHit::PlayPause, play_icon))
        .child(btn_icon(HoverBarHit::Next, icons.next.clone()))
        .child(
            div()
                .h(divider_h)
                .px(skin.spacing.xxs_dip)
                .items_center()
                .justify_center()
                .child(v_divider(skin)),
        )
        .child(btn_icon(
            HoverBarHit::OutputDevice,
            icons.output_device.clone(),
        ))
        .child(btn_icon(HoverBarHit::AppVolume, icons.app_volume.clone()))
        .child(btn_icon(HoverBarHit::Queue, icons.queue.clone()))
        .child(btn_icon(HoverBarHit::FullPanel, icons.full_panel.clone()))
}

const fn fallback_glyph(hit: HoverBarHit, playing: bool) -> &'static str {
    match hit {
        HoverBarHit::Previous => "◀",
        HoverBarHit::PlayPause if playing => "❚❚",
        HoverBarHit::PlayPause => "▶",
        HoverBarHit::Next => "▶|",
        HoverBarHit::OutputDevice => "O",
        HoverBarHit::AppVolume => "V",
        HoverBarHit::Queue => "Q",
        HoverBarHit::FullPanel => "M",
    }
}

// ============================================================================
// 范例 2：带标签页、设备列表与折叠混音区的轻量弹窗卡片（Audio Popover Card）
// ============================================================================

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AudioPopoverHit {
    TabOutput,
    TabInput,
    TabApps,
    Device(usize),
    ToggleAdvanced,
    AppMute(usize),
    AppSlider(usize),
    OpenSoundSettings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDeviceRow {
    pub name: String,
    pub subtitle: String,
    pub is_default: bool,
    pub battery_percent: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppVolumeRow {
    pub name: String,
    pub volume_percent: u8,
    pub muted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioPopoverState {
    pub active_tab: u8,
    pub hovered: Option<AudioPopoverHit>,
    pub advanced_expanded: bool,
    pub devices: Vec<AudioDeviceRow>,
    pub apps: Vec<AppVolumeRow>,
}

#[derive(Clone, Default)]
pub struct AudioPopoverIcons {
    pub output_device: Option<Image>,
    pub volume_high: Option<Image>,
    pub volume_mute: Option<Image>,
}

/// 构造音频设备与可折叠应用混音弹窗卡片（固定宽度 `skin.controls.popover_width_dip`，高度自适应）。
pub fn audio_popover_card(
    state: &AudioPopoverState,
    icons: &AudioPopoverIcons,
    skin: &Skin,
) -> Element<AudioPopoverHit> {
    let ctrl = &skin.controls;
    let tabs = [
        (AudioPopoverHit::TabOutput, "输出设备", 0_u8),
        (AudioPopoverHit::TabInput, "输入设备", 1_u8),
        (AudioPopoverHit::TabApps, "应用混音", 2_u8),
    ];

    let tab_bar = div()
        .flex_row()
        .w_full()
        .gap(skin.spacing.xs_dip)
        .p(skin.spacing.xxs_dip)
        .bg(with_alpha(skin.colors.muted, skin.colors.surface[3]))
        .rounded(skin.radius.md_dip)
        .children(tabs.into_iter().map(|(hit, label, idx)| {
            let selected = state.active_tab == idx;
            let hovered = state.hovered == Some(hit);
            div()
                .flex_1()
                .h(ctrl.toolbar_button_dip)
                .items_center()
                .justify_center()
                .rounded(skin.radius.sm_dip)
                .when(selected, |el| {
                    el.bg(skin.colors.card)
                        .border(skin.radius.border_width_dip, skin.colors.border)
                })
                .when(!selected && hovered, |el| {
                    el.bg(if skin.high_contrast {
                        hc_subtle_fill(skin)
                    } else {
                        skin.colors.selection
                    })
                })
                .hit_id(hit)
                .child(
                    text(label)
                        .text_role(TextSize::ToolbarLabel)
                        .weight(if selected {
                            FontWeight::Medium
                        } else {
                            FontWeight::Regular
                        })
                        .color(if selected {
                            skin.colors.foreground
                        } else {
                            skin.colors.muted_foreground
                        })
                        .text_align(TextAlign::Center),
                )
        }));

    let device_list = div()
        .flex_col()
        .w_full()
        .gap(ctrl.popover_row_gap_dip)
        .children(state.devices.iter().enumerate().map(|(idx, dev)| {
            let hit = AudioPopoverHit::Device(idx);
            let hovered = state.hovered == Some(hit);
            let leading = match icons.output_device.clone() {
                Some(img) => icon(img, ctrl.popover_icon_dip),
                None => text("●")
                    .text_role(TextSize::PopoverCaption)
                    .color(if dev.is_default {
                        skin.colors.accent
                    } else {
                        skin.colors.muted_foreground
                    })
                    .w(ctrl.popover_icon_dip)
                    .text_align(TextAlign::Center),
            };
            div()
                .flex_row()
                .w_full()
                .min_h(ctrl.popover_row_height_dip)
                .items_center()
                .gap(skin.spacing.sm_dip)
                .px(ctrl.popover_item_padding_x_dip)
                .py(ctrl.popover_item_padding_y_dip)
                .rounded(skin.radius.md_dip)
                .when(dev.is_default, |el| {
                    if skin.high_contrast {
                        el.bg(skin.colors.card).border(
                            skin.radius.focus_border_width_dip,
                            skin.colors.border_focused,
                        )
                    } else {
                        el.bg(skin.colors.selection).border(
                            skin.radius.border_width_dip,
                            with_alpha(skin.colors.accent, skin.colors.border_focused[3] / 2),
                        )
                    }
                })
                .when(!dev.is_default && hovered, |el| {
                    if skin.high_contrast {
                        el.bg(skin.colors.muted)
                            .border(skin.radius.border_width_dip, skin.colors.border)
                    } else {
                        el.bg(with_alpha(skin.colors.foreground, skin.colors.border[3]))
                    }
                })
                .hit_id(hit)
                .child(leading)
                .child(
                    div()
                        .flex_1()
                        .flex_col()
                        .gap(skin.spacing.xxs_dip)
                        .child(
                            text(dev.name.clone())
                                .text_role(TextSize::PopoverBody)
                                .weight(FontWeight::Regular)
                                .color(skin.colors.popover_foreground),
                        )
                        .when(!dev.subtitle.is_empty(), |el| {
                            el.child(
                                text(dev.subtitle.clone())
                                    .text_role(TextSize::PopoverCaption)
                                    .weight(FontWeight::Regular)
                                    .color(skin.colors.muted_foreground),
                            )
                        }),
                )
                .when_some(dev.battery_percent, |el, pct| {
                    el.child(
                        div()
                            .shrink_0()
                            .px(skin.spacing.xs_dip)
                            .py(skin.spacing.xxs_dip)
                            .rounded(skin.radius.sm_dip)
                            .bg(skin.colors.muted)
                            .child(
                                text(format!("{pct}%"))
                                    .mono()
                                    .text_role(TextSize::PopoverCaption)
                                    .color(skin.colors.foreground),
                            ),
                    )
                })
        }));

    let toggle_label = if state.advanced_expanded {
        "▾ 应用音量混音"
    } else {
        "▸ 应用音量混音"
    };
    let advanced_header = div()
        .flex_row()
        .w_full()
        .h(ctrl.popover_item_height_dip)
        .items_center()
        .justify_between()
        .px(ctrl.popover_item_padding_x_dip)
        .rounded(skin.radius.md_dip)
        .when(
            state.hovered == Some(AudioPopoverHit::ToggleAdvanced),
            |el| {
                if skin.high_contrast {
                    el.bg(skin.colors.muted)
                        .border(skin.radius.border_width_dip, skin.colors.border)
                } else {
                    el.bg(with_alpha(skin.colors.foreground, skin.colors.border[3]))
                }
            },
        )
        .hit_id(AudioPopoverHit::ToggleAdvanced)
        .child(
            text(toggle_label)
                .text_role(TextSize::PopoverTitle)
                .weight(FontWeight::Medium)
                .color(skin.colors.popover_foreground),
        )
        .child(
            text(format!("{} 项", state.apps.len()))
                .text_role(TextSize::PopoverCaption)
                .color(skin.colors.muted_foreground),
        );

    let apps_section = state.advanced_expanded.then(|| {
        div()
            .flex_col()
            .w_full()
            .gap(ctrl.popover_row_gap_dip)
            .children(state.apps.iter().enumerate().map(|(idx, app)| {
                let ratio = (f32::from(app.volume_percent) / 100.0).clamp(0.0, 1.0);
                let muted = app.muted;
                let mute_img = if muted {
                    icons.volume_mute.clone()
                } else {
                    icons.volume_high.clone()
                };
                let mute_node = match mute_img {
                    Some(img) => icon(img, ctrl.popover_icon_dip),
                    None => text(if muted { "静音" } else { "音" })
                        .text_role(TextSize::PopoverCaption)
                        .color(if muted {
                            skin.colors.danger
                        } else {
                            skin.colors.foreground
                        }),
                };
                let slider = custom(move |rect: Rect, frame: &mut Frame<'_>, s: &Skin| {
                    let track_h = s.controls.slider_track_height_dip.min(rect.h).max(1.0);
                    let track_y = snap_dip(rect.y + (rect.h - track_h) * 0.5);
                    let track_r = track_h * 0.5;
                    let track_rect = Rect::new(rect.x, track_y, rect.w, track_h);
                    frame.quad(track_rect, track_r, Paint::Solid(s.colors.progress_track));

                    let fill_color = if muted {
                        s.colors.muted_foreground
                    } else {
                        s.colors.accent
                    };
                    let fill_w = (rect.w * ratio).clamp(0.0, rect.w);
                    if fill_w > 0.5 {
                        frame.quad(
                            Rect::new(rect.x, track_y, fill_w, track_h),
                            track_r,
                            Paint::Solid(fill_color),
                        );
                    }

                    let thumb_d = s.controls.slider_thumb_dip.min(rect.h).max(track_h);
                    let thumb_cx = (rect.x + fill_w)
                        .clamp(rect.x + thumb_d * 0.5, rect.x + rect.w - thumb_d * 0.5);
                    let thumb_rect = Rect::new(
                        snap_dip(thumb_cx - thumb_d * 0.5),
                        snap_dip(rect.y + (rect.h - thumb_d) * 0.5),
                        snap_dip(thumb_d),
                        snap_dip(thumb_d),
                    );
                    frame.ellipse(thumb_rect, Paint::Solid(s.colors.foreground));
                })
                .flex_1()
                .h(ctrl.popover_icon_dip)
                .hit_id(AudioPopoverHit::AppSlider(idx));

                div()
                    .flex_col()
                    .w_full()
                    .gap(skin.spacing.xs_dip)
                    .px(ctrl.popover_item_padding_x_dip)
                    .py(ctrl.popover_item_padding_y_dip)
                    .rounded(skin.radius.md_dip)
                    .bg(with_alpha(skin.colors.muted, skin.colors.border[3]))
                    .child(
                        div()
                            .flex_row()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(skin.spacing.sm_dip)
                            .child(
                                text(app.name.clone())
                                    .flex_1()
                                    .text_role(TextSize::PopoverBody)
                                    .weight(FontWeight::Regular)
                                    .color(skin.colors.popover_foreground),
                            )
                            .child(
                                text(format!("{}%", app.volume_percent))
                                    .mono()
                                    .text_role(TextSize::MetricValue)
                                    .color(if muted {
                                        skin.colors.muted_foreground
                                    } else {
                                        skin.colors.foreground
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex_row()
                            .w_full()
                            .items_center()
                            .gap(skin.spacing.sm_dip)
                            .child(
                                div()
                                    .size(ctrl.toolbar_button_dip)
                                    .shrink_0()
                                    .items_center()
                                    .justify_center()
                                    .rounded(skin.radius.sm_dip)
                                    .when(
                                        state.hovered == Some(AudioPopoverHit::AppMute(idx)),
                                        |el| {
                                            if skin.high_contrast {
                                                el.bg(skin.colors.muted).border(
                                                    skin.radius.border_width_dip,
                                                    skin.colors.border,
                                                )
                                            } else {
                                                el.bg(with_alpha(
                                                    skin.colors.foreground,
                                                    skin.colors.border[3],
                                                ))
                                            }
                                        },
                                    )
                                    .hit_id(AudioPopoverHit::AppMute(idx))
                                    .child(mute_node),
                            )
                            .child(slider),
                    )
            }))
    });

    let footer = div()
        .flex_row()
        .w_full()
        .h(ctrl.popover_item_height_dip)
        .items_center()
        .justify_between()
        .px(ctrl.popover_item_padding_x_dip)
        .rounded(skin.radius.md_dip)
        .when(
            state.hovered == Some(AudioPopoverHit::OpenSoundSettings),
            |el| {
                if skin.high_contrast {
                    el.bg(skin.colors.muted)
                        .border(skin.radius.border_width_dip, skin.colors.border)
                } else {
                    el.bg(with_alpha(skin.colors.foreground, skin.colors.border[3]))
                }
            },
        )
        .hit_id(AudioPopoverHit::OpenSoundSettings)
        .child(
            text("打开 Windows 声音设置")
                .text_role(TextSize::PopoverBody)
                .weight(FontWeight::Regular)
                .color(skin.colors.popover_foreground),
        )
        .child(
            text("›")
                .text_role(TextSize::PopoverTitle)
                .color(skin.colors.muted_foreground),
        );

    div()
        .flex_col()
        .w(ctrl.popover_width_dip)
        .p(ctrl.popover_padding_dip)
        .gap(ctrl.popover_section_gap_dip)
        .bg(skin.colors.popover)
        .rounded(skin.radius.card_dip)
        .border(skin.radius.border_width_dip, skin.colors.border)
        .overflow_hidden()
        .child(tab_bar)
        .child(device_list)
        .child(h_divider(skin))
        .child(advanced_header)
        .child_opt(apps_section)
        .child(h_divider(skin))
        .child(footer)
}

// ============================================================================
// 范例 3：自适应即时提示气泡（Tooltip Bubble）
// ============================================================================

/// 构造自适应宽度的提示气泡，长文案受 `tooltip_max_width_dip` 限制并自动换行。
pub fn tooltip_bubble(message: impl Into<String>, skin: &Skin) -> Element<()> {
    let ctrl = &skin.controls;
    div()
        .max_w(ctrl.tooltip_max_width_dip)
        .min_h(ctrl.tooltip_min_height_dip)
        .px(ctrl.tooltip_padding_x_dip)
        .py(ctrl.tooltip_padding_y_dip)
        .justify_center()
        .bg(skin.colors.popover)
        .rounded(skin.radius.md_dip)
        .border(skin.radius.border_width_dip, skin.colors.border)
        .child(
            text(message)
                .text_role(TextSize::Tooltip)
                .weight(FontWeight::Regular)
                .color(skin.colors.popover_foreground)
                .wrap(),
        )
}
