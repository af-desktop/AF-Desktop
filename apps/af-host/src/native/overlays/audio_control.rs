//! 托盘「音频控制」聚合弹窗（含独立 Win11 Acrylic 下拉子层窗口）。
//!
//! 全程基于 `af_widgets::ui` 声明式 Flexbox 与 `af_skin` 语义 Token 构建，
//! 供实机弹窗与 `--overlay-export` 离屏导出共用同一套布局与绘制路径。

use std::time::{Duration, Instant};

use af_audio::device::{Choice as RouteChoice, Direction};
use af_render::{
    Blend, Color, DpiScale, FontFamily, FontSystem, Frame, Image, Layer, Paint, Rect as DipRect,
    TextAlign, TextSpec, with_alpha,
};
use af_skin::{FontWeight, IconId, Skin, TextSize};
use af_widgets::ui::{CustomDraw, Element, LayoutBounds, LayoutScene, custom, div, icon, text};
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        UI::Input::KeyboardAndMouse::VK_ESCAPE,
    },
    core::w,
};

use super::{
    audio_shared::{
        AppIconBitmap, AudioAction, AudioControlSnapshot, AudioDeviceItem, SLIDER_DEBOUNCE,
        VOLUME_SETTLE_PROTECT, VOLUME_WHEEL_STEP, app_initial, combo_trigger, device_option_row,
        draw_scrollbar, icon_ghost_button, percent_str, rect_contains, slider_percent_horizontal,
        wheel_notches, win11_slider,
    },
    panel_spring::{PanelHeightSpring, anchored_height_rect},
    surface::{
        OverlayGpuShared, OverlayInputEvent, OverlayWindow, OverlayWindowOptions, PopupAnchor,
        PopupMotion, PopupPlacement, PresentOutcome, compute_popup_rect, draw_overlay_surface,
        draw_with_popup_opacity, monitor_work_area_and_dpi, offset_rect, popup_motion_policy,
        slide_offset_for_placement,
    },
};

const FOLLOW_DEFAULT_LABEL: &str = "跟随系统默认";
const NO_DEVICE_LABEL: &str = "暂无可用设备";
const DISCONNECTED_DEVICE_LABEL: &str = "已断开设备";
const EMPTY_APPS_LABEL: &str = "当前没有发声的应用";

const SPATIAL_CARD_MIN_H_DIP: f32 = 42.0;
const APP_ROW_MIN_H_DIP: f32 = 40.0;
const APP_SLIDER_HIT_H_DIP: f32 = 28.0;
const APP_PERCENT_W_DIP: f32 = 38.0;
const APPS_MIN_VIEWPORT_H_DIP: f32 = 52.0;

fn app_percent_w_dip(skin: &Skin) -> f32 {
    let scale = (skin.typography.popover_caption_dip / 11.5).clamp(0.85, 1.4);
    (APP_PERCENT_W_DIP * scale).ceil()
}
const APP_ICON_BADGE_SLOT_PAD_DIP: f32 = 2.0;
const APP_MUTE_BADGE_DIP: f32 = 12.0;
const MUTED_ICON_OPACITY: f32 = 0.45;
const DROPDOWN_GAP_DIP: f32 = 4.0;
const WHEEL_SCROLL_STEP_DIP: f32 = 36.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum DropdownTarget {
    OutputDefault,
    InputDefault,
    AppOutput(usize),
    AppInput(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum ControlHit {
    Refresh,
    Settings,
    OutputCombo,
    InputCombo,
    SpatialCard,
    AppMute(usize),
    AppSlider(usize),
    AppToggleExpand(usize),
    AppOutputCombo(usize),
    AppInputCombo(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) struct DropdownHit(pub usize);

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::native) struct AudioControlDrawState {
    pub hovered: Option<ControlHit>,
    pub dragging_slider: Option<usize>,
    pub expanded_app: Option<usize>,
    pub open_dropdown: Option<DropdownTarget>,
    pub apps_scroll_dip: f32,
    pub dropdown_hovered: Option<usize>,
    pub dropdown_scroll_dip: f32,
}

pub(in crate::native) struct AudioControlIcons {
    pub refresh: Option<Image>,
    pub settings: Option<Image>,
    pub output: Option<Image>,
    pub input: Option<Image>,
    pub open_external: Option<Image>,
    pub chevron_down: Option<Image>,
    pub chevron_down_hc: Option<Image>,
    pub chevron_up: Option<Image>,
    pub vol_mute: Option<Image>,
}

fn combo_chevron(
    icons: &AudioControlIcons,
    skin: &Skin,
    hovered: bool,
    open: bool,
) -> Option<Image> {
    if skin.high_contrast && (hovered || open) {
        icons
            .chevron_down_hc
            .clone()
            .or_else(|| icons.chevron_down.clone())
    } else {
        icons.chevron_down.clone()
    }
}

pub(in crate::native) fn rasterize_audio_control_icons(
    skin: &Skin,
    dpi: u32,
    mut rasterize: impl FnMut(IconId, u32, Color) -> Option<Image>,
) -> AudioControlIcons {
    let scale = DpiScale::from_dpi(dpi);
    let icon_px = (skin.controls.popover_icon_dip * scale.factor())
        .round()
        .max(12.0) as u32;
    let mute_px = ((APP_MUTE_BADGE_DIP - 2.0) * scale.factor())
        .round()
        .max(10.0) as u32;
    let fg = skin.colors.popover_foreground;
    let muted = skin.colors.muted_foreground;
    let mute_color = if skin.high_contrast {
        skin.colors.foreground
    } else {
        skin.colors.danger
    };
    AudioControlIcons {
        refresh: rasterize(IconId::Refresh, icon_px, fg),
        settings: rasterize(IconId::Settings, icon_px, fg),
        output: rasterize(IconId::OutputDevice, icon_px, muted),
        input: rasterize(IconId::InputDevice, icon_px, muted),
        open_external: rasterize(IconId::OpenExternal, icon_px, muted),
        chevron_down: rasterize(IconId::ChevronDown, icon_px, muted),
        chevron_down_hc: rasterize(IconId::ChevronDown, icon_px, skin.colors.accent_foreground),
        chevron_up: rasterize(IconId::ChevronUp, icon_px, muted),
        vol_mute: rasterize(IconId::VolumeMute, mute_px, mute_color),
    }
}

pub(in crate::native) struct AudioControlScenes {
    pub total_size_dip: [f32; 2],
    pub header_scene: LayoutScene<ControlHit>,
    pub apps_viewport: DipRect,
    pub apps_content_h_dip: f32,
    pub apps_scene: LayoutScene<ControlHit>,
    pub max_apps_scroll_dip: f32,
    pub slider_rects: Vec<(usize, DipRect)>,
    pub combo_rects: Vec<(DropdownTarget, DipRect)>,
}

pub(in crate::native) struct DropdownScenes {
    pub total_size_dip: [f32; 2],
    pub list_viewport: DipRect,
    pub content_h_dip: f32,
    pub list_scene: LayoutScene<DropdownHit>,
    pub max_scroll_dip: f32,
    pub options: Vec<(Option<String>, String)>,
}

struct AppIconBadgeDraw {
    app_img: Option<Image>,
    initial: String,
    mute_img: Option<Image>,
    icon_size_dip: f32,
    muted: bool,
}

impl AppIconBadgeDraw {
    fn draw_icon<'a>(&'a self, target: &mut Frame<'a>, icon_rect: DipRect, skin: &'a Skin) {
        if let Some(img) = self.app_img.as_ref() {
            target.quad(icon_rect, skin.radius.sm_dip, Paint::Image(img));
            return;
        }
        let bg = if skin.high_contrast {
            skin.colors.surface
        } else {
            with_alpha(skin.colors.primary, if skin.is_dark { 58 } else { 36 })
        };
        target.quad(icon_rect, skin.radius.sm_dip, Paint::Solid(bg));
        if skin.high_contrast {
            target.quad(
                icon_rect,
                skin.radius.sm_dip,
                Paint::Outline {
                    color: skin.colors.border,
                    width_dip: skin.radius.border_width_dip,
                },
            );
        }
        let fg = if skin.high_contrast {
            skin.colors.foreground
        } else {
            skin.colors.popover_foreground
        };
        target.text_spec(TextSpec {
            text: self.initial.as_str(),
            bounds: icon_rect,
            size_dip: skin.typography.size_dip(TextSize::PopoverCaption),
            line_height_dip: Some(icon_rect.h),
            color: fg,
            weight: FontWeight::Semibold.resolve(skin),
            family: FontFamily::Named(&skin.typography.sans_family),
            align: TextAlign::Center,
        });
    }
}

impl CustomDraw for AppIconBadgeDraw {
    fn paint<'a>(&'a self, rect: DipRect, frame: &mut Frame<'a>, skin: &'a Skin) {
        let side = self.icon_size_dip.min(rect.w.min(rect.h)).max(1.0);
        let icon_rect = DipRect::new(
            rect.x + (rect.w - side) * 0.5,
            rect.y + (rect.h - side) * 0.5,
            side,
            side,
        );
        if !self.muted {
            self.draw_icon(frame, icon_rect, skin);
            return;
        }

        // 无真实应用图标时直接以居中静音图标替代首字母，避免角标与字母互相遮挡。
        if self.app_img.is_none()
            && let Some(mute_img) = self.mute_img.as_ref()
        {
            let bg = if skin.high_contrast {
                skin.colors.surface
            } else {
                with_alpha(skin.colors.danger, if skin.is_dark { 46 } else { 30 })
            };
            frame.quad(icon_rect, skin.radius.sm_dip, Paint::Solid(bg));
            if skin.high_contrast {
                frame.quad(
                    icon_rect,
                    skin.radius.sm_dip,
                    Paint::Outline {
                        color: skin.colors.border,
                        width_dip: skin.radius.border_width_dip,
                    },
                );
            }
            let inner = (side * 0.65).max(10.0);
            frame.quad(
                DipRect::new(
                    icon_rect.x + (icon_rect.w - inner) * 0.5,
                    icon_rect.y + (icon_rect.h - inner) * 0.5,
                    inner,
                    inner,
                ),
                0.0,
                Paint::Image(mute_img),
            );
            return;
        }

        let mut sub = Frame::new(frame.dpi, frame.time);
        self.draw_icon(&mut sub, icon_rect, skin);
        frame.layer(
            Layer {
                bounds: icon_rect,
                opacity: MUTED_ICON_OPACITY,
                blend: Blend::Over,
            },
            sub,
            None,
        );

        let badge_side = APP_MUTE_BADGE_DIP.min(rect.w.min(rect.h)).max(8.0);
        let badge_rect = DipRect::new(
            rect.x + rect.w - badge_side,
            rect.y + rect.h - badge_side,
            badge_side,
            badge_side,
        );
        let badge_bg = if skin.high_contrast {
            skin.colors.surface
        } else {
            with_alpha(skin.colors.popover, 232)
        };
        frame.quad(badge_rect, badge_side * 0.5, Paint::Solid(badge_bg));
        if skin.high_contrast {
            frame.quad(
                badge_rect,
                badge_side * 0.5,
                Paint::Outline {
                    color: skin.colors.border,
                    width_dip: skin.radius.border_width_dip,
                },
            );
        }
        if let Some(mute_img) = self.mute_img.as_ref() {
            let inner = (badge_side - 2.0).max(6.0);
            frame.quad(
                DipRect::new(
                    badge_rect.x + (badge_side - inner) * 0.5,
                    badge_rect.y + (badge_side - inner) * 0.5,
                    inner,
                    inner,
                ),
                0.0,
                Paint::Image(mute_img),
            );
        }
    }
}

fn default_device_label(devices: &[AudioDeviceItem]) -> &str {
    devices
        .iter()
        .find(|d| d.is_default)
        .or_else(|| devices.first())
        .map_or(NO_DEVICE_LABEL, |d| d.name.as_str())
}

fn routed_device_label<'a>(routed_id: Option<&str>, devices: &'a [AudioDeviceItem]) -> &'a str {
    let Some(id) = routed_id else {
        return FOLLOW_DEFAULT_LABEL;
    };
    devices
        .iter()
        .find(|d| d.id.eq_ignore_ascii_case(id))
        .map_or(DISCONNECTED_DEVICE_LABEL, |d| d.name.as_str())
}

fn section_label_row<Id>(icon_img: Option<Image>, label: &str, skin: &Skin) -> Element<Id> {
    div()
        .flex_row()
        .items_center()
        .gap(skin.spacing.xs_dip)
        .child_opt(icon_img.map(|img| icon(img, skin.controls.popover_icon_dip)))
        .child(
            text(label)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Regular)
                .color(skin.colors.muted_foreground),
        )
}

fn build_header_element(
    width_dip: f32,
    snapshot: &AudioControlSnapshot,
    state: &AudioControlDrawState,
    icons: &AudioControlIcons,
    skin: &Skin,
) -> Element<ControlHit> {
    let pad = skin.spacing.md_dip;
    let section_gap = skin.controls.popover_section_gap_dip;

    let top_bar = div()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(skin.spacing.xs_dip)
        .child(
            text("音频控制")
                .flex_1()
                .text_role(TextSize::PopoverHeading)
                .weight(FontWeight::Medium)
                .color(skin.colors.popover_foreground),
        )
        .child(
            div()
                .flex_row()
                .items_center()
                .gap(skin.spacing.xxs_dip)
                .shrink_0()
                .child(
                    icon_ghost_button(
                        icons.refresh.clone(),
                        "↻",
                        state.hovered == Some(ControlHit::Refresh),
                        skin,
                    )
                    .hit_id(ControlHit::Refresh),
                )
                .child(
                    icon_ghost_button(
                        icons.settings.clone(),
                        "⋯",
                        state.hovered == Some(ControlHit::Settings),
                        skin,
                    )
                    .hit_id(ControlHit::Settings),
                ),
        );

    let output_enabled = !snapshot.output_devices.is_empty();
    let output_section = div()
        .flex_col()
        .gap(skin.spacing.xs_dip)
        .child(section_label_row(icons.output.clone(), "输出设备", skin))
        .child(
            combo_trigger(
                default_device_label(&snapshot.output_devices),
                combo_chevron(
                    icons,
                    skin,
                    state.hovered == Some(ControlHit::OutputCombo),
                    state.open_dropdown == Some(DropdownTarget::OutputDefault),
                ),
                state.open_dropdown == Some(DropdownTarget::OutputDefault),
                state.hovered == Some(ControlHit::OutputCombo),
                output_enabled,
                skin,
            )
            .when(output_enabled, |el| el.hit_id(ControlHit::OutputCombo)),
        );

    let input_enabled = !snapshot.input_devices.is_empty();
    let input_section = div()
        .flex_col()
        .gap(skin.spacing.xs_dip)
        .child(section_label_row(icons.input.clone(), "输入设备", skin))
        .child(
            combo_trigger(
                default_device_label(&snapshot.input_devices),
                combo_chevron(
                    icons,
                    skin,
                    state.hovered == Some(ControlHit::InputCombo),
                    state.open_dropdown == Some(DropdownTarget::InputDefault),
                ),
                state.open_dropdown == Some(DropdownTarget::InputDefault),
                state.hovered == Some(ControlHit::InputCombo),
                input_enabled,
                skin,
            )
            .when(input_enabled, |el| el.hit_id(ControlHit::InputCombo)),
        );

    let spatial_hovered = state.hovered == Some(ControlHit::SpatialCard);
    let spatial_bg = if spatial_hovered {
        skin.hover_row_fill()
    } else {
        skin.card_surface_fill()
    };
    let spatial_border_w = if skin.high_contrast && spatial_hovered {
        skin.radius.focus_border_width_dip
    } else {
        skin.radius.border_width_dip
    };
    let spatial_border = if skin.high_contrast && spatial_hovered {
        skin.colors.border_focused
    } else {
        skin.subtle_border()
    };
    let spatial_fg = if skin.high_contrast && spatial_hovered {
        skin.colors.accent_foreground
    } else {
        skin.colors.popover_foreground
    };
    let spatial_sub_fg = if skin.high_contrast && spatial_hovered {
        skin.colors.accent_foreground
    } else {
        skin.colors.muted_foreground
    };
    let spatial_trailing = match icons.open_external.clone() {
        Some(img) => icon(img, skin.controls.popover_icon_dip),
        None => text("↗")
            .text_role(TextSize::PopoverBody)
            .weight(FontWeight::Regular)
            .color(spatial_sub_fg)
            .shrink_0(),
    };
    let spatial_card = div()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(skin.spacing.sm_dip)
        .min_h(SPATIAL_CARD_MIN_H_DIP)
        .px(skin.controls.popover_item_padding_x_dip)
        .py(skin.spacing.xs_dip + skin.spacing.xxs_dip)
        .rounded(skin.radius.md_dip)
        .bg(spatial_bg)
        .border(spatial_border_w, spatial_border)
        .hit_id(ControlHit::SpatialCard)
        .child(
            div()
                .flex_1()
                .flex_col()
                .gap(skin.spacing.xxs_dip)
                .child(
                    text("空间音效")
                        .text_role(TextSize::PopoverBody)
                        .weight(FontWeight::Medium)
                        .color(spatial_fg),
                )
                .child(
                    text(snapshot.spatial.label())
                        .text_role(TextSize::PopoverCaption)
                        .weight(FontWeight::Regular)
                        .color(spatial_sub_fg),
                ),
        )
        .child(spatial_trailing);

    div()
        .flex_col()
        .w(width_dip)
        .px(pad)
        .pt(pad)
        .pb(skin.spacing.xs_dip)
        .gap(section_gap)
        .child(top_bar)
        .child(output_section)
        .child(input_section)
        .child(spatial_card)
        .child(
            text("应用音量")
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Regular)
                .color(skin.colors.muted_foreground),
        )
}

fn build_apps_element(
    content_w_dip: f32,
    snapshot: &AudioControlSnapshot,
    state: &AudioControlDrawState,
    icons: &AudioControlIcons,
    app_images: &[Option<Image>],
    skin: &Skin,
) -> Element<ControlHit> {
    if snapshot.applications.is_empty() {
        return div()
            .flex_col()
            .w(content_w_dip)
            .min_h(APPS_MIN_VIEWPORT_H_DIP)
            .items_center()
            .justify_center()
            .child(
                text(EMPTY_APPS_LABEL)
                    .text_role(TextSize::PopoverCaption)
                    .weight(FontWeight::Regular)
                    .color(skin.colors.muted_foreground)
                    .text_align(TextAlign::Center),
            );
    }

    let cards = snapshot.applications.iter().enumerate().map(|(idx, app)| {
        let can_route = app.routable_output || app.routable_input;
        let is_expanded = can_route && state.expanded_app == Some(idx);
        let mute_hovered = state.hovered == Some(ControlHit::AppMute(idx));
        let slider_active =
            state.dragging_slider == Some(idx) || state.hovered == Some(ControlHit::AppSlider(idx));

        let badge = AppIconBadgeDraw {
            app_img: app_images.get(idx).and_then(Option::as_ref).cloned(),
            initial: app_initial(&app.name),
            mute_img: icons.vol_mute.clone(),
            icon_size_dip: skin.controls.popover_app_icon_dip,
            muted: app.muted,
        };
        let mute_btn = div()
            .size(skin.controls.popover_button_sm_dip)
            .shrink_0()
            .items_center()
            .justify_center()
            .rounded(skin.radius.md_dip)
            .when(mute_hovered, |el| {
                el.bg(skin.hover_row_fill()).when(skin.high_contrast, |el| {
                    el.border(skin.radius.border_width_dip, skin.colors.border_focused)
                })
            })
            .hit_id(ControlHit::AppMute(idx))
            .child(
                custom(badge)
                    .size(skin.controls.popover_app_icon_dip + APP_ICON_BADGE_SLOT_PAD_DIP)
                    .shrink_0(),
            );

        let slider_wrap = div()
            .flex_1()
            .h(APP_SLIDER_HIT_H_DIP)
            .justify_center()
            .hit_id(ControlHit::AppSlider(idx))
            .child(
                win11_slider(
                    app.volume_percent,
                    false,
                    app.muted,
                    false,
                    slider_active,
                    skin,
                )
                .w_full(),
            );

        let vol_label = if app.muted {
            "静音"
        } else {
            percent_str(app.volume_percent)
        };
        let pct_text = text(vol_label)
            .w(app_percent_w_dip(skin))
            .shrink_0()
            .text_role(TextSize::PopoverCaption)
            .weight(FontWeight::Regular)
            .mono()
            .text_align(TextAlign::Right)
            .color(if app.muted {
                skin.colors.muted_foreground
            } else {
                skin.colors.popover_foreground
            });

        let expand_btn = can_route.then(|| {
            icon_ghost_button(
                if is_expanded {
                    icons.chevron_up.clone()
                } else {
                    icons.chevron_down.clone()
                },
                if is_expanded { "▴" } else { "▾" },
                state.hovered == Some(ControlHit::AppToggleExpand(idx)),
                skin,
            )
            .hit_id(ControlHit::AppToggleExpand(idx))
        });

        let main_row = div()
            .flex_row()
            .items_center()
            .min_h(APP_ROW_MIN_H_DIP)
            .px(skin.spacing.sm_dip)
            .gap(skin.spacing.xs_dip)
            .child(mute_btn)
            .child(slider_wrap)
            .child(pct_text)
            .child_opt(expand_btn);

        let expanded_panel = is_expanded.then(|| {
            let out_combo = combo_trigger(
                routed_device_label(app.routed_output_id.as_deref(), &snapshot.output_devices),
                combo_chevron(
                    icons,
                    skin,
                    state.hovered == Some(ControlHit::AppOutputCombo(idx)),
                    state.open_dropdown == Some(DropdownTarget::AppOutput(idx)),
                ),
                state.open_dropdown == Some(DropdownTarget::AppOutput(idx)),
                state.hovered == Some(ControlHit::AppOutputCombo(idx)),
                app.routable_output,
                skin,
            )
            .when(app.routable_output, |el| {
                el.hit_id(ControlHit::AppOutputCombo(idx))
            });

            let in_combo = combo_trigger(
                routed_device_label(app.routed_input_id.as_deref(), &snapshot.input_devices),
                combo_chevron(
                    icons,
                    skin,
                    state.hovered == Some(ControlHit::AppInputCombo(idx)),
                    state.open_dropdown == Some(DropdownTarget::AppInput(idx)),
                ),
                state.open_dropdown == Some(DropdownTarget::AppInput(idx)),
                state.hovered == Some(ControlHit::AppInputCombo(idx)),
                app.routable_input,
                skin,
            )
            .when(app.routable_input, |el| {
                el.hit_id(ControlHit::AppInputCombo(idx))
            });

            div()
                .flex_col()
                .w_full()
                .child(
                    div()
                        .w_full()
                        .h(skin.controls.divider_thickness_dip)
                        .shrink_0()
                        .bg(skin.divider_color()),
                )
                .child(
                    div()
                        .flex_col()
                        .px(skin.spacing.sm_dip)
                        .py(skin.spacing.sm_dip)
                        .gap(skin.spacing.xs_dip)
                        .child(
                            text("输出设备")
                                .text_role(TextSize::PopoverCaption)
                                .weight(FontWeight::Regular)
                                .color(skin.colors.muted_foreground),
                        )
                        .child(out_combo)
                        .child(
                            text("输入设备")
                                .text_role(TextSize::PopoverCaption)
                                .weight(FontWeight::Regular)
                                .color(skin.colors.muted_foreground),
                        )
                        .child(in_combo)
                        .child_opt(app.route_status.as_deref().map(|msg| {
                            text(msg)
                                .text_role(TextSize::PopoverCaption)
                                .weight(FontWeight::Regular)
                                .color(skin.colors.muted_foreground)
                                .wrap()
                                .max_lines(2)
                        })),
                )
        });

        div()
            .flex_col()
            .w_full()
            .rounded(skin.radius.md_dip)
            .bg(skin.card_surface_fill())
            .border(skin.radius.border_width_dip, skin.subtle_border())
            .overflow_hidden()
            .child(main_row)
            .child_opt(expanded_panel)
    });

    div()
        .flex_col()
        .w(content_w_dip)
        .gap(skin.controls.popover_row_gap_dip)
        .children(cards)
}

pub(in crate::native) fn solve_audio_control_layout(
    origin_dip: [f32; 2],
    snapshot: &AudioControlSnapshot,
    state: &AudioControlDrawState,
    icons: &AudioControlIcons,
    app_images: &[Option<Image>],
    skin: &Skin,
    fonts: &mut FontSystem,
) -> AudioControlScenes {
    let width_dip = skin.controls.popover_audio_width_dip;
    let pad = skin.spacing.md_dip;
    let inner_w = (width_dip - pad * 2.0).max(1.0);
    let max_apps_h = skin
        .controls
        .popover_audio_apps_height_dip
        .max(APPS_MIN_VIEWPORT_H_DIP);

    let header_scene = build_header_element(width_dip, snapshot, state, icons, skin).layout(
        fonts,
        skin,
        LayoutBounds::width_auto_height(width_dip).at(origin_dip[0], origin_dip[1]),
    );
    let header_h = header_scene.size()[1];
    let apps_x = origin_dip[0] + pad;
    let apps_y = origin_dip[1] + header_h;

    let mut apps_w = inner_w;
    let mut apps_scene = build_apps_element(apps_w, snapshot, state, icons, app_images, skin)
        .layout(
            fonts,
            skin,
            LayoutBounds::width_auto_height(apps_w).at(apps_x, apps_y - state.apps_scroll_dip),
        );
    let mut apps_content_h_dip = apps_scene.size()[1].max(APPS_MIN_VIEWPORT_H_DIP);
    if apps_content_h_dip > max_apps_h + 0.5 {
        let gutter = skin.controls.scrollbar_width_dip + skin.spacing.xs_dip;
        apps_w = (inner_w - gutter).max(1.0);
        apps_scene = build_apps_element(apps_w, snapshot, state, icons, app_images, skin).layout(
            fonts,
            skin,
            LayoutBounds::width_auto_height(apps_w).at(apps_x, apps_y - state.apps_scroll_dip),
        );
        apps_content_h_dip = apps_scene.size()[1].max(APPS_MIN_VIEWPORT_H_DIP);
    }

    let apps_viewport_h = apps_content_h_dip.clamp(APPS_MIN_VIEWPORT_H_DIP, max_apps_h);
    let max_apps_scroll_dip = (apps_content_h_dip - apps_viewport_h).max(0.0);
    let clamped_scroll = state.apps_scroll_dip.clamp(0.0, max_apps_scroll_dip);
    if (clamped_scroll - state.apps_scroll_dip).abs() > 0.01 {
        apps_scene = build_apps_element(apps_w, snapshot, state, icons, app_images, skin).layout(
            fonts,
            skin,
            LayoutBounds::width_auto_height(apps_w).at(apps_x, apps_y - clamped_scroll),
        );
    }

    let apps_viewport = DipRect::new(apps_x, apps_y, inner_w, apps_viewport_h);
    let total_size_dip = [width_dip, (header_h + apps_viewport_h + pad).ceil()];

    let mut slider_rects = Vec::new();
    let mut combo_rects = Vec::new();
    for &(hit, rect) in header_scene.hit_map().entries() {
        match hit {
            ControlHit::OutputCombo => combo_rects.push((DropdownTarget::OutputDefault, rect)),
            ControlHit::InputCombo => combo_rects.push((DropdownTarget::InputDefault, rect)),
            _ => {}
        }
    }
    for &(hit, rect) in apps_scene.hit_map().entries() {
        match hit {
            ControlHit::AppSlider(idx) => slider_rects.push((idx, rect)),
            ControlHit::AppOutputCombo(idx) => {
                combo_rects.push((DropdownTarget::AppOutput(idx), rect))
            }
            ControlHit::AppInputCombo(idx) => {
                combo_rects.push((DropdownTarget::AppInput(idx), rect))
            }
            _ => {}
        }
    }

    AudioControlScenes {
        total_size_dip,
        header_scene,
        apps_viewport,
        apps_content_h_dip,
        apps_scene,
        max_apps_scroll_dip,
        slider_rects,
        combo_rects,
    }
}

pub(in crate::native) fn paint_audio_control_scenes<'a>(
    frame: &mut Frame<'a>,
    origin_dip: [f32; 2],
    scenes: &'a AudioControlScenes,
    apps_scroll_dip: f32,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    let outer = DipRect::new(
        origin_dip[0],
        origin_dip[1],
        scenes.total_size_dip[0],
        scenes.total_size_dip[1],
    );
    draw_overlay_surface(
        frame,
        outer,
        skin.radius.card_dip,
        skin,
        backdrop_active,
        overlay_opacity,
    );
    scenes.header_scene.paint(frame, skin);

    let mut apps_frame = Frame::new(frame.dpi, frame.time);
    scenes.apps_scene.paint(&mut apps_frame, skin);
    frame.layer(Layer::new(scenes.apps_viewport), apps_frame, None);

    frame.clip(Some(scenes.apps_viewport));
    draw_scrollbar(
        frame,
        scenes.apps_viewport,
        scenes.apps_content_h_dip,
        apps_scroll_dip,
        skin,
    );
    frame.clip(None);
}

type DropdownOptions = Vec<(Option<String>, String)>;
type DropdownMeta = Vec<(bool, Option<super::audio_shared::BatteryBadge>)>;

fn build_dropdown_options(
    target: DropdownTarget,
    snapshot: &AudioControlSnapshot,
) -> (DropdownOptions, DropdownMeta) {
    let mut options = Vec::new();
    let mut meta = Vec::new();

    match target {
        DropdownTarget::OutputDefault => {
            for dev in &snapshot.output_devices {
                options.push((Some(dev.id.clone()), dev.name.clone()));
                meta.push((dev.is_default, dev.bluetooth_battery));
            }
        }
        DropdownTarget::InputDefault => {
            for dev in &snapshot.input_devices {
                options.push((Some(dev.id.clone()), dev.name.clone()));
                meta.push((dev.is_default, dev.bluetooth_battery));
            }
        }
        DropdownTarget::AppOutput(idx) => {
            if let Some(app) = snapshot.applications.get(idx) {
                options.push((None, FOLLOW_DEFAULT_LABEL.to_owned()));
                meta.push((app.routed_output_id.is_none(), None));
                for dev in &snapshot.output_devices {
                    let selected = app
                        .routed_output_id
                        .as_deref()
                        .is_some_and(|cur| cur.eq_ignore_ascii_case(&dev.id));
                    options.push((Some(dev.id.clone()), dev.name.clone()));
                    meta.push((selected, dev.bluetooth_battery));
                }
            }
        }
        DropdownTarget::AppInput(idx) => {
            if let Some(app) = snapshot.applications.get(idx) {
                options.push((None, FOLLOW_DEFAULT_LABEL.to_owned()));
                meta.push((app.routed_input_id.is_none(), None));
                for dev in &snapshot.input_devices {
                    let selected = app
                        .routed_input_id
                        .as_deref()
                        .is_some_and(|cur| cur.eq_ignore_ascii_case(&dev.id));
                    options.push((Some(dev.id.clone()), dev.name.clone()));
                    meta.push((selected, dev.bluetooth_battery));
                }
            }
        }
    }

    (options, meta)
}

fn build_dropdown_element(
    content_w_dip: f32,
    options: &[(Option<String>, String)],
    meta: &[(bool, Option<super::audio_shared::BatteryBadge>)],
    hovered: Option<usize>,
    skin: &Skin,
) -> Element<DropdownHit> {
    if options.is_empty() {
        return div()
            .flex_col()
            .w(content_w_dip)
            .min_h(skin.controls.popover_item_height_dip)
            .items_center()
            .justify_center()
            .child(
                text(NO_DEVICE_LABEL)
                    .text_role(TextSize::PopoverCaption)
                    .weight(FontWeight::Regular)
                    .color(skin.colors.muted_foreground)
                    .text_align(TextAlign::Center),
            );
    }

    let rows = options.iter().enumerate().map(|(idx, (_, label))| {
        let (selected, battery) = meta.get(idx).copied().unwrap_or((false, None));
        device_option_row(label, selected, hovered == Some(idx), battery, 2, skin)
            .hit_id(DropdownHit(idx))
    });

    div()
        .flex_col()
        .w(content_w_dip)
        .gap(skin.spacing.xxs_dip)
        .children(rows)
}

pub(in crate::native) fn solve_dropdown_layout(
    origin_dip: [f32; 2],
    width_dip: f32,
    target: DropdownTarget,
    snapshot: &AudioControlSnapshot,
    state: &AudioControlDrawState,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> DropdownScenes {
    let pad = skin.spacing.xs_dip;
    let inner_w = (width_dip - pad * 2.0).max(1.0);
    let max_list_h = (skin.controls.popover_dropdown_max_height_dip - pad * 2.0)
        .max(skin.controls.popover_item_height_dip);
    let list_x = origin_dip[0] + pad;
    let list_y = origin_dip[1] + pad;

    let (options, meta) = build_dropdown_options(target, snapshot);
    let mut list_w = inner_w;
    let mut list_scene =
        build_dropdown_element(list_w, &options, &meta, state.dropdown_hovered, skin).layout(
            fonts,
            skin,
            LayoutBounds::width_auto_height(list_w).at(list_x, list_y - state.dropdown_scroll_dip),
        );
    let mut content_h_dip = list_scene.size()[1].max(skin.controls.popover_item_height_dip);
    if content_h_dip > max_list_h + 0.5 {
        let gutter = skin.controls.scrollbar_width_dip + skin.spacing.xs_dip;
        list_w = (inner_w - gutter).max(1.0);
        list_scene = build_dropdown_element(list_w, &options, &meta, state.dropdown_hovered, skin)
            .layout(
                fonts,
                skin,
                LayoutBounds::width_auto_height(list_w)
                    .at(list_x, list_y - state.dropdown_scroll_dip),
            );
        content_h_dip = list_scene.size()[1].max(skin.controls.popover_item_height_dip);
    }

    let viewport_h = content_h_dip.clamp(skin.controls.popover_item_height_dip, max_list_h);
    let max_scroll_dip = (content_h_dip - viewport_h).max(0.0);
    let clamped_scroll = state.dropdown_scroll_dip.clamp(0.0, max_scroll_dip);
    if (clamped_scroll - state.dropdown_scroll_dip).abs() > 0.01 {
        list_scene = build_dropdown_element(list_w, &options, &meta, state.dropdown_hovered, skin)
            .layout(
                fonts,
                skin,
                LayoutBounds::width_auto_height(list_w).at(list_x, list_y - clamped_scroll),
            );
    }

    let list_viewport = DipRect::new(list_x, list_y, inner_w, viewport_h);
    let total_size_dip = [width_dip, (viewport_h + pad * 2.0).ceil()];

    DropdownScenes {
        total_size_dip,
        list_viewport,
        content_h_dip,
        list_scene,
        max_scroll_dip,
        options,
    }
}

pub(in crate::native) fn paint_dropdown_scenes<'a>(
    frame: &mut Frame<'a>,
    origin_dip: [f32; 2],
    scenes: &'a DropdownScenes,
    scroll_dip: f32,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    let outer = DipRect::new(
        origin_dip[0],
        origin_dip[1],
        scenes.total_size_dip[0],
        scenes.total_size_dip[1],
    );
    draw_overlay_surface(
        frame,
        outer,
        skin.radius.card_dip,
        skin,
        backdrop_active,
        overlay_opacity,
    );

    let mut list_frame = Frame::new(frame.dpi, frame.time);
    scenes.list_scene.paint(&mut list_frame, skin);
    frame.layer(Layer::new(scenes.list_viewport), list_frame, None);

    frame.clip(Some(scenes.list_viewport));
    draw_scrollbar(
        frame,
        scenes.list_viewport,
        scenes.content_h_dip,
        scroll_dip,
        skin,
    );
    frame.clip(None);
}

fn is_own_window(
    other: Option<HWND>,
    root_hwnd: Option<HWND>,
    dropdown_hwnd: Option<HWND>,
) -> bool {
    other.is_some_and(|hwnd| Some(hwnd) == root_hwnd || Some(hwnd) == dropdown_hwnd)
}

fn hit_control(scenes: &AudioControlScenes, pt: [f32; 2]) -> Option<ControlHit> {
    if rect_contains(scenes.apps_viewport, pt)
        && let Some(hit) = scenes.apps_scene.hit_map().hit_test(pt)
    {
        return Some(hit);
    }
    scenes.header_scene.hit_map().hit_test(pt)
}

struct PendingSliderCommit {
    application_id: String,
    percent: u8,
    due: Instant,
}

/// 托盘「音频控制」聚合弹窗控制器（主窗 + 非激活置顶 Acrylic 下拉子窗）。
pub(super) struct AudioControlOverlay {
    root_win: OverlayWindow,
    dropdown_win: OverlayWindow,
    open: bool,
    root_motion: PopupMotion,
    root_height_spring: PanelHeightSpring,
    dropdown_motion: PopupMotion,
    root_base_rect: RECT,
    dropdown_base_rect: RECT,
    placement: Option<PopupPlacement>,
    work_area: RECT,
    snapshot: AudioControlSnapshot,
    state: AudioControlDrawState,
    scenes: Option<AudioControlScenes>,
    dropdown_scenes: Option<DropdownScenes>,
    dropdown_width_dip: f32,
    dropdown_trigger_rect: RECT,
    pending_slider: Option<PendingSliderCommit>,
    last_committed_volume: Option<(String, u8, Instant)>,
    deferred_actions: Vec<AudioAction>,
    app_icon_cache: Vec<(usize, AppIconBitmap, u64, Image)>,
    last_skin: Option<Skin>,
    last_opacity: f32,
    dirty: bool,
    dropdown_dirty: bool,
    system_appearance_changed: bool,
    event_buf: Vec<OverlayInputEvent>,
}

impl AudioControlOverlay {
    pub(super) fn new() -> Self {
        Self {
            root_win: OverlayWindow::new(),
            dropdown_win: OverlayWindow::new(),
            open: false,
            root_motion: PopupMotion::default(),
            root_height_spring: PanelHeightSpring::new(popup_motion_policy()),
            dropdown_motion: PopupMotion::default(),
            root_base_rect: RECT::default(),
            dropdown_base_rect: RECT::default(),
            placement: None,
            work_area: RECT::default(),
            snapshot: AudioControlSnapshot::default(),
            state: AudioControlDrawState::default(),
            scenes: None,
            dropdown_scenes: None,
            dropdown_width_dip: 0.0,
            dropdown_trigger_rect: RECT::default(),
            pending_slider: None,
            last_committed_volume: None,
            deferred_actions: Vec::new(),
            app_icon_cache: Vec::new(),
            last_skin: None,
            last_opacity: 0.0,
            dirty: false,
            dropdown_dirty: false,
            system_appearance_changed: false,
            event_buf: Vec::with_capacity(32),
        }
    }

    pub(super) fn take_system_appearance_changed(&mut self) -> bool {
        std::mem::take(&mut self.system_appearance_changed)
    }

    fn handle_settings_changed(&mut self, skin: &Skin) {
        self.root_win.invalidate_backdrop();
        self.root_win
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        self.scenes = None;
        self.dirty = true;
        if self.state.open_dropdown.is_some() {
            self.dropdown_win.invalidate_backdrop();
            self.dropdown_win
                .sync_backdrop(&skin.surface_card, skin.is_dark, true);
            self.dropdown_scenes = None;
            self.dropdown_dirty = true;
        }
        self.system_appearance_changed = true;
    }

    pub(super) const fn is_open(&self) -> bool {
        self.open && !self.root_motion.is_closing()
    }

    pub(super) fn wants_tick(&self) -> bool {
        !self.deferred_actions.is_empty()
            || (self.open
                && (self.dirty
                    || self.dropdown_dirty
                    || self.pending_slider.is_some()
                    || self.state.dragging_slider.is_some()
                    || self.root_motion.is_animating()
                    || self.root_height_spring.is_animating()
                    || self.dropdown_motion.is_animating()))
    }

    pub(super) fn destroy(&mut self) {
        self.close();
        self.deferred_actions.clear();
        self.dropdown_win.destroy();
        self.root_win.destroy();
    }

    pub(super) fn trim_hidden(&mut self, now: Instant, max_idle: Duration) {
        if !self.open {
            self.root_win.maybe_destroy_if_hidden(now, max_idle);
        }
        if self.state.open_dropdown.is_none() {
            self.dropdown_win.maybe_destroy_if_hidden(now, max_idle);
        }
    }

    pub(super) fn close(&mut self) {
        self.close_dropdown();
        self.root_win.hide();
        self.open = false;
        self.root_motion.reset_hidden();
        self.root_height_spring.reset();
        self.placement = None;
        self.state = AudioControlDrawState::default();
        self.scenes = None;
        self.pending_slider = None;
        self.app_icon_cache.clear();
        self.dirty = false;
    }

    fn begin_close(&mut self) {
        if !self.open || self.root_motion.is_closing() {
            return;
        }
        self.root_win.release_capture();
        self.state.dragging_slider = None;
        let policy = popup_motion_policy();
        self.root_motion.set_policy(policy);
        self.root_motion.close();
        if self.state.open_dropdown.is_some() {
            self.dropdown_motion.set_policy(policy);
            self.dropdown_motion.close();
        }
        if self.root_motion.is_hidden() {
            self.close();
            return;
        }
        self.dirty = true;
        if self.state.open_dropdown.is_some() {
            self.dropdown_dirty = true;
        }
    }

    fn begin_close_dropdown(&mut self) {
        if self.state.open_dropdown.is_none() || self.dropdown_motion.is_closing() {
            return;
        }
        self.dropdown_motion.set_policy(popup_motion_policy());
        self.dropdown_motion.close();
        if self.dropdown_motion.is_hidden() {
            self.close_dropdown();
            return;
        }
        self.dropdown_dirty = true;
    }

    fn root_animated_rect(&self, dpi: u32) -> RECT {
        let scale = DpiScale::from_dpi(dpi);
        let anchor_bottom = self
            .placement
            .is_some_and(|p| p.edge == super::surface::TaskbarEdge::Bottom);
        let h_base = if self.root_height_spring.is_animating() {
            let h_px = scale.dip_to_px_size(self.root_height_spring.current_height_dip());
            anchored_height_rect(self.root_base_rect, h_px, anchor_bottom, self.work_area)
        } else {
            self.root_base_rect
        };
        let offset = self
            .root_motion
            .slide_offset_px(self.root_motion.current_slide_dip(), scale.factor());
        let anchor_y = self.placement.map_or(h_base.bottom, |p| {
            p.trigger_rect
                .top
                .saturating_add(p.trigger_rect.bottom.saturating_sub(p.trigger_rect.top) / 2)
        });
        let (dx, dy) = slide_offset_for_placement(self.placement, h_base, anchor_y, offset);
        offset_rect(h_base, dx, dy)
    }

    fn dropdown_animated_rect(&self, dpi: u32) -> RECT {
        let scale = DpiScale::from_dpi(dpi);
        let offset = self
            .dropdown_motion
            .slide_offset_px(self.dropdown_motion.current_slide_dip(), scale.factor());
        let dy = if self.dropdown_base_rect.top >= self.dropdown_trigger_rect.bottom - 4 {
            -offset
        } else {
            offset
        };
        offset_rect(self.dropdown_base_rect, 0, dy)
    }

    pub(super) fn dismiss_from_outside_click(&mut self) {
        if !self.is_open() {
            return;
        }
        let mut flushed = Vec::new();
        self.flush_pending_slider(&mut flushed, Instant::now());
        self.deferred_actions.extend(flushed);
        self.begin_close();
    }

    pub(super) fn active_rects(&self, out: &mut Vec<RECT>) {
        if self.is_open() && self.root_win.is_visible() {
            out.push(self.root_win.rect());
        }
        if self.state.open_dropdown.is_some()
            && !self.dropdown_motion.is_closing()
            && self.dropdown_win.is_visible()
        {
            out.push(self.dropdown_win.rect());
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open(
        &mut self,
        gpu: &mut OverlayGpuShared,
        placement: PopupPlacement,
        snapshot: AudioControlSnapshot,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> bool {
        self.close();
        let options = OverlayWindowOptions {
            activatable: true,
            click_through: false,
            topmost: true,
        };
        if !self
            .root_win
            .ensure_ready(gpu, options, w!("AFD Audio Control"))
        {
            return false;
        }
        let anchor_pt = POINT {
            x: placement.trigger_rect.left.saturating_add(
                placement
                    .trigger_rect
                    .right
                    .saturating_sub(placement.trigger_rect.left)
                    / 2,
            ),
            y: placement.trigger_rect.top.saturating_add(
                placement
                    .trigger_rect
                    .bottom
                    .saturating_sub(placement.trigger_rect.top)
                    / 2,
            ),
        };
        let (_mon, work_area, dpi) = monitor_work_area_and_dpi(anchor_pt);

        self.snapshot = snapshot;
        self.placement = Some(placement);
        self.work_area = work_area;
        self.state = AudioControlDrawState::default();
        self.root_motion = PopupMotion::new(popup_motion_policy());
        self.root_motion.open();
        self.root_height_spring = PanelHeightSpring::new(popup_motion_policy());
        self.last_skin = Some(skin.clone());
        self.last_opacity = overlay_opacity;
        self.open = true;
        self.dirty = true;

        self.root_win
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        self.recompute_root_and_place(gpu, dpi, skin, fonts);
        if self.render_root(gpu, skin, overlay_opacity, fonts).is_err() {
            self.close();
            return false;
        }
        true
    }

    /// 合并后台异步刷新到的快照：保护拖拽/防抖/600ms 内本地音量及已读取的本地路由不被清空。
    pub(super) fn update_snapshot(
        &mut self,
        gpu: &OverlayGpuShared,
        mut next: AudioControlSnapshot,
    ) {
        if !self.open {
            return;
        }
        self.app_icon_cache
            .retain(|(_, _, cached_gen, _)| *cached_gen == gpu.generation());

        let now = Instant::now();
        let expanded_id = self
            .state
            .expanded_app
            .and_then(|idx| self.snapshot.applications.get(idx))
            .map(|a| a.id.clone());
        let dragged_id = self
            .state
            .dragging_slider
            .and_then(|idx| self.snapshot.applications.get(idx))
            .map(|a| (a.id.clone(), a.volume_percent));
        let pending_vol = self
            .pending_slider
            .as_ref()
            .map(|p| (p.application_id.clone(), p.percent));
        let settle_vol = self
            .last_committed_volume
            .as_ref()
            .filter(|(_, _, at)| now.saturating_duration_since(*at) < VOLUME_SETTLE_PROTECT)
            .map(|(id, pct, _)| (id.clone(), *pct));
        let dropdown_app_target = match self.state.open_dropdown {
            Some(DropdownTarget::AppOutput(idx)) => self
                .snapshot
                .applications
                .get(idx)
                .map(|a| (false, a.id.clone())),
            Some(DropdownTarget::AppInput(idx)) => self
                .snapshot
                .applications
                .get(idx)
                .map(|a| (true, a.id.clone())),
            _ => None,
        };

        for app in &mut next.applications {
            if let Some(old) = self
                .snapshot
                .applications
                .iter()
                .find(|o| o.id.eq_ignore_ascii_case(&app.id))
            {
                if app.routed_output_id.is_none() {
                    app.routed_output_id = old.routed_output_id.clone();
                }
                if app.routed_input_id.is_none() {
                    app.routed_input_id = old.routed_input_id.clone();
                }
                if app.route_status.is_none() {
                    app.route_status = old.route_status.clone();
                }
            }
            if let Some((ref pid, pct)) = dragged_id
                && app.id.eq_ignore_ascii_case(pid)
            {
                app.volume_percent = pct;
            } else if let Some((ref pid, pct)) = pending_vol
                && app.id.eq_ignore_ascii_case(pid)
            {
                app.volume_percent = pct;
            } else if let Some((ref pid, pct)) = settle_vol
                && app.id.eq_ignore_ascii_case(pid)
            {
                app.volume_percent = pct;
            }
        }

        self.state.expanded_app = expanded_id.and_then(|id| {
            next.applications.iter().position(|a| {
                a.id.eq_ignore_ascii_case(&id) && (a.routable_output || a.routable_input)
            })
        });

        if let Some((ref did, _)) = dragged_id {
            if let Some(new_idx) = next
                .applications
                .iter()
                .position(|a| a.id.eq_ignore_ascii_case(did))
            {
                self.state.dragging_slider = Some(new_idx);
            } else {
                self.state.dragging_slider = None;
                self.root_win.release_capture();
            }
        }

        if let Some((is_input, ref app_id)) = dropdown_app_target {
            let remapped = next.applications.iter().position(|a| {
                a.id.eq_ignore_ascii_case(app_id)
                    && if is_input {
                        a.routable_input
                    } else {
                        a.routable_output
                    }
            });
            match remapped {
                Some(new_idx) => {
                    self.state.open_dropdown = Some(if is_input {
                        DropdownTarget::AppInput(new_idx)
                    } else {
                        DropdownTarget::AppOutput(new_idx)
                    });
                    self.dropdown_dirty = true;
                    self.dropdown_scenes = None;
                }
                None => self.close_dropdown(),
            }
        } else if self.state.open_dropdown.is_some() {
            self.dropdown_dirty = true;
            self.dropdown_scenes = None;
        }

        self.snapshot = next;
        self.scenes = None;
        self.dirty = true;
    }

    pub(super) fn update_app_route(
        &mut self,
        application_id: &str,
        direction: Direction,
        endpoint_id: Option<String>,
        status: Option<String>,
    ) {
        let Some(app) = self
            .snapshot
            .applications
            .iter_mut()
            .find(|a| a.id.eq_ignore_ascii_case(application_id))
        else {
            return;
        };
        match direction {
            Direction::Output => app.routed_output_id = endpoint_id,
            Direction::Input => app.routed_input_id = endpoint_id,
        }
        if status.is_some() {
            app.route_status = status;
        }
        if self.open {
            self.scenes = None;
            self.dirty = true;
            if matches!(
                self.state.open_dropdown,
                Some(DropdownTarget::AppOutput(_) | DropdownTarget::AppInput(_))
            ) {
                self.dropdown_scenes = None;
                self.dropdown_dirty = true;
            }
        }
    }

    pub(super) fn tick(
        &mut self,
        gpu: &mut OverlayGpuShared,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Vec<AudioAction> {
        let mut actions = std::mem::take(&mut self.deferred_actions);
        if !self.open {
            return actions;
        }
        let now = Instant::now();
        if !self.root_win.is_alive() {
            self.flush_pending_slider(&mut actions, now);
            self.close();
            return actions;
        }

        if self.root_motion.is_animating() {
            let _ = self.root_motion.step(now);
            if self.root_motion.is_hidden() {
                self.close();
                return actions;
            }
            let dpi = self.root_win.dpi().max(96);
            self.root_win.apply_bounds(self.root_animated_rect(dpi));
            self.dirty = true;
        }
        if self.root_height_spring.is_animating() {
            let policy = popup_motion_policy();
            self.root_height_spring.set_policy(policy);
            let (_, _, _) = self.root_height_spring.step(now);
            let dpi = self.root_win.dpi().max(96);
            self.root_win.place(gpu, self.root_animated_rect(dpi), dpi);
            self.dirty = true;
        }
        if self.state.open_dropdown.is_some() && self.dropdown_motion.is_animating() {
            let _ = self.dropdown_motion.step(now);
            if self.dropdown_motion.is_hidden() {
                self.close_dropdown();
            } else {
                let dd_dpi = self.dropdown_win.dpi().max(96);
                self.dropdown_win
                    .apply_bounds(self.dropdown_animated_rect(dd_dpi));
                self.dropdown_dirty = true;
            }
        }

        if self.root_motion.is_closing() {
            let mut scratch = std::mem::take(&mut self.event_buf);
            self.root_win.drain_events(&mut scratch);
            if self.state.open_dropdown.is_some() {
                self.dropdown_win.drain_events(&mut scratch);
            }
            scratch.clear();
            self.event_buf = scratch;
            if self.dirty && self.scenes.is_some() {
                let _ = self.render_root(gpu, skin, overlay_opacity, fonts);
            }
            if self.state.open_dropdown.is_some()
                && self.dropdown_dirty
                && self.dropdown_scenes.is_some()
            {
                let _ = self.render_dropdown(gpu, skin, overlay_opacity, fonts);
            }
            return actions;
        }

        if self.last_skin.as_ref() != Some(skin)
            || (self.last_opacity - overlay_opacity).abs() > f32::EPSILON
        {
            self.last_skin = Some(skin.clone());
            self.last_opacity = overlay_opacity;
            self.root_win
                .sync_backdrop(&skin.surface_card, skin.is_dark, true);
            self.scenes = None;
            self.dirty = true;
            if self.state.open_dropdown.is_some() {
                self.dropdown_win
                    .sync_backdrop(&skin.surface_card, skin.is_dark, true);
                self.dropdown_scenes = None;
                self.dropdown_dirty = true;
            }
        }

        let root_hwnd = self.root_win.hwnd();
        let dropdown_hwnd = self.dropdown_win.hwnd();
        let mut dismiss_all = false;
        let mut close_dropdown = false;
        let mut dropdown_selected: Option<usize> = None;
        let mut toggle_dropdown: Option<DropdownTarget> = None;

        // 1. 先处理下拉子窗事件（NOACTIVATE，点击不会使主窗失焦）。
        if self.state.open_dropdown.is_some() && !self.dropdown_motion.is_closing() {
            let mut dd_events = std::mem::take(&mut self.event_buf);
            self.dropdown_win.drain_events(&mut dd_events);
            for ev in dd_events.drain(..) {
                match ev {
                    OverlayInputEvent::PointerMove(pt) => {
                        let hit = self.dropdown_scenes.as_ref().and_then(|dd| {
                            rect_contains(dd.list_viewport, pt)
                                .then(|| dd.list_scene.hit_map().hit_test(pt).map(|h| h.0))
                                .flatten()
                        });
                        if self.state.dropdown_hovered != hit {
                            self.state.dropdown_hovered = hit;
                            self.dropdown_scenes = None;
                            self.dropdown_dirty = true;
                        }
                    }
                    OverlayInputEvent::PointerLeave => {
                        if self.state.dropdown_hovered.take().is_some() {
                            self.dropdown_scenes = None;
                            self.dropdown_dirty = true;
                        }
                    }
                    OverlayInputEvent::MouseUp(pt) => {
                        if let Some(dd) = self.dropdown_scenes.as_ref()
                            && rect_contains(dd.list_viewport, pt)
                            && let Some(hit) = dd.list_scene.hit_map().hit_test(pt)
                        {
                            dropdown_selected = Some(hit.0);
                        }
                    }
                    OverlayInputEvent::Wheel { delta, .. } => {
                        let notches = wheel_notches(delta);
                        if notches != 0
                            && let Some(dd) = self.dropdown_scenes.as_ref()
                            && dd.max_scroll_dip > 0.0
                        {
                            let next = (self.state.dropdown_scroll_dip
                                - notches as f32 * WHEEL_SCROLL_STEP_DIP)
                                .clamp(0.0, dd.max_scroll_dip);
                            if (next - self.state.dropdown_scroll_dip).abs() > 0.5 {
                                self.state.dropdown_scroll_dip = next;
                                self.dropdown_scenes = None;
                                self.dropdown_dirty = true;
                            }
                        }
                    }
                    OverlayInputEvent::KeyDown(vk) if vk == VK_ESCAPE.0 => {
                        close_dropdown = true;
                    }
                    OverlayInputEvent::Deactivated(other) => {
                        if !is_own_window(other, root_hwnd, dropdown_hwnd) {
                            dismiss_all = true;
                        }
                    }
                    OverlayInputEvent::Paint => {
                        self.dropdown_dirty = true;
                    }
                    OverlayInputEvent::DpiChanged(_) => {
                        self.dropdown_scenes = None;
                        self.dropdown_dirty = true;
                    }
                    OverlayInputEvent::SettingsChanged => {
                        self.handle_settings_changed(skin);
                    }
                    OverlayInputEvent::CloseRequested | OverlayInputEvent::Destroyed => {
                        close_dropdown = true;
                    }
                    _ => {}
                }
            }
            self.event_buf = dd_events;
        } else if self.state.open_dropdown.is_some() {
            let mut scratch = std::mem::take(&mut self.event_buf);
            self.dropdown_win.drain_events(&mut scratch);
            scratch.clear();
            self.event_buf = scratch;
        }

        // 2. 处理主弹窗事件。
        let mut root_events = std::mem::take(&mut self.event_buf);
        self.root_win.drain_events(&mut root_events);
        for ev in root_events.drain(..) {
            match ev {
                OverlayInputEvent::Deactivated(other) => {
                    if !is_own_window(other, root_hwnd, dropdown_hwnd) {
                        dismiss_all = true;
                    }
                }
                OverlayInputEvent::CloseRequested | OverlayInputEvent::Destroyed => {
                    dismiss_all = true;
                }
                OverlayInputEvent::Paint => {
                    self.dirty = true;
                }
                OverlayInputEvent::DpiChanged(_) => {
                    close_dropdown = true;
                    self.scenes = None;
                    self.dirty = true;
                }
                OverlayInputEvent::SettingsChanged => {
                    self.handle_settings_changed(skin);
                }
                OverlayInputEvent::KeyDown(vk) => {
                    if vk == VK_ESCAPE.0 {
                        if self.state.open_dropdown.is_some() {
                            close_dropdown = true;
                        } else {
                            dismiss_all = true;
                        }
                    }
                }
                OverlayInputEvent::PointerMove(pt) => {
                    if let Some(app_idx) = self.state.dragging_slider {
                        self.apply_slider_drag(app_idx, pt[0], skin, now);
                    } else {
                        let hit = self.scenes.as_ref().and_then(|s| hit_control(s, pt));
                        if self.state.hovered != hit {
                            self.state.hovered = hit;
                            self.scenes = None;
                            self.dirty = true;
                        }
                    }
                }
                OverlayInputEvent::PointerLeave => {
                    if self.state.dragging_slider.is_none() && self.state.hovered.take().is_some() {
                        self.scenes = None;
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::MouseDown(pt) => {
                    if let Some(scenes) = self.scenes.as_ref()
                        && rect_contains(scenes.apps_viewport, pt)
                        && let Some(ControlHit::AppSlider(idx)) =
                            scenes.apps_scene.hit_map().hit_test(pt)
                    {
                        close_dropdown = true;
                        self.state.dragging_slider = Some(idx);
                        self.root_win.set_capture();
                        self.apply_slider_drag(idx, pt[0], skin, now);
                    }
                }
                OverlayInputEvent::MouseUp(pt) => {
                    if let Some(app_idx) = self.state.dragging_slider.take() {
                        self.root_win.release_capture();
                        self.apply_slider_drag(app_idx, pt[0], skin, now);
                        self.flush_pending_slider(&mut actions, now);
                        self.scenes = None;
                        self.dirty = true;
                        continue;
                    }
                    let hit = self.scenes.as_ref().and_then(|s| hit_control(s, pt));
                    match hit {
                        Some(ControlHit::Refresh) => {
                            close_dropdown = true;
                            actions.push(AudioAction::RefreshSnapshot);
                        }
                        Some(ControlHit::Settings) => {
                            actions.push(AudioAction::OpenSettings);
                            dismiss_all = true;
                        }
                        Some(ControlHit::SpatialCard) => {
                            actions.push(AudioAction::OpenSoundSettings);
                            dismiss_all = true;
                        }
                        Some(ControlHit::OutputCombo) => {
                            toggle_dropdown = Some(DropdownTarget::OutputDefault);
                        }
                        Some(ControlHit::InputCombo) => {
                            toggle_dropdown = Some(DropdownTarget::InputDefault);
                        }
                        Some(ControlHit::AppMute(idx)) => {
                            close_dropdown = true;
                            if let Some(app) = self.snapshot.applications.get_mut(idx) {
                                app.muted = !app.muted;
                                if !self.snapshot.instance_id.is_empty() {
                                    actions.push(AudioAction::SetAppMute {
                                        instance_id: self.snapshot.instance_id.clone(),
                                        application_id: app.id.clone(),
                                        muted: app.muted,
                                    });
                                }
                                self.scenes = None;
                                self.dirty = true;
                            }
                        }
                        Some(ControlHit::AppToggleExpand(idx)) => {
                            close_dropdown = true;
                            if self.state.expanded_app == Some(idx) {
                                self.state.expanded_app = None;
                            } else if let Some(app) = self.snapshot.applications.get_mut(idx) {
                                self.state.expanded_app = Some(idx);
                                app.route_status = None;
                                if !self.snapshot.instance_id.is_empty() {
                                    actions.push(AudioAction::ReadAppRoutes {
                                        instance_id: self.snapshot.instance_id.clone(),
                                        application_id: app.id.clone(),
                                    });
                                }
                            }
                            self.scenes = None;
                            self.dirty = true;
                        }
                        Some(ControlHit::AppOutputCombo(idx)) => {
                            toggle_dropdown = Some(DropdownTarget::AppOutput(idx));
                        }
                        Some(ControlHit::AppInputCombo(idx)) => {
                            toggle_dropdown = Some(DropdownTarget::AppInput(idx));
                        }
                        Some(ControlHit::AppSlider(_)) => {}
                        None => {
                            if self.state.open_dropdown.is_some() {
                                close_dropdown = true;
                            }
                        }
                    }
                }
                OverlayInputEvent::CaptureLost => {
                    if self.state.dragging_slider.take().is_some() {
                        self.flush_pending_slider(&mut actions, now);
                        self.scenes = None;
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::Wheel { point_dip, delta } => {
                    let notches = wheel_notches(delta);
                    if notches == 0 {
                        continue;
                    }
                    let Some(scenes) = self.scenes.as_ref() else {
                        continue;
                    };
                    if rect_contains(scenes.apps_viewport, point_dip)
                        && let Some((idx, _)) = scenes
                            .slider_rects
                            .iter()
                            .find(|(_, r)| rect_contains(*r, point_dip))
                    {
                        let idx = *idx;
                        if let Some(app) = self.snapshot.applications.get_mut(idx) {
                            let next = (i32::from(app.volume_percent) + notches * VOLUME_WHEEL_STEP)
                                .clamp(0, 100) as u8;
                            if next != app.volume_percent {
                                app.volume_percent = next;
                                self.pending_slider = Some(PendingSliderCommit {
                                    application_id: app.id.clone(),
                                    percent: next,
                                    due: now + SLIDER_DEBOUNCE,
                                });
                                self.scenes = None;
                                self.dirty = true;
                            }
                        }
                    } else if rect_contains(scenes.apps_viewport, point_dip)
                        && scenes.max_apps_scroll_dip > 0.0
                    {
                        close_dropdown = true;
                        let next_scroll = (self.state.apps_scroll_dip
                            - notches as f32 * WHEEL_SCROLL_STEP_DIP)
                            .clamp(0.0, scenes.max_apps_scroll_dip);
                        if (next_scroll - self.state.apps_scroll_dip).abs() > 0.5 {
                            self.state.apps_scroll_dip = next_scroll;
                            self.scenes = None;
                            self.dirty = true;
                        }
                    }
                }
                _ => {}
            }
        }
        self.event_buf = root_events;

        if dismiss_all {
            self.flush_pending_slider(&mut actions, now);
            self.begin_close();
            return actions;
        }

        if let Some(opt_idx) = dropdown_selected {
            self.apply_dropdown_selection(opt_idx, &mut actions);
            self.begin_close_dropdown();
        } else if close_dropdown {
            self.begin_close_dropdown();
        }

        let mut pending_open_dropdown = None;
        if let Some(target) = toggle_dropdown {
            if self.state.open_dropdown == Some(target) && !self.dropdown_motion.is_closing() {
                self.begin_close_dropdown();
            } else {
                pending_open_dropdown = Some(target);
                self.close_dropdown();
                self.state.open_dropdown = Some(target);
                self.scenes = None;
                self.dirty = true;
            }
        }

        if self
            .pending_slider
            .as_ref()
            .is_some_and(|pending| now >= pending.due)
        {
            self.flush_pending_slider(&mut actions, now);
        }

        if self.dirty || self.scenes.is_none() {
            if self.scenes.is_none() {
                let dpi = self.root_win.dpi().max(96);
                self.recompute_root_and_place(gpu, dpi, skin, fonts);
            }
            if self.render_root(gpu, skin, overlay_opacity, fonts).is_err()
                && !self.root_win.is_visible()
            {
                self.close();
                return actions;
            }
        }

        if let Some(target) = pending_open_dropdown {
            self.open_dropdown(gpu, target, skin, overlay_opacity, fonts);
        } else if self.state.open_dropdown.is_some()
            && (self.dropdown_dirty || self.dropdown_scenes.is_none())
        {
            if self.dropdown_scenes.is_none() {
                self.recompute_dropdown_and_place(gpu, skin, fonts);
            }
            if self
                .render_dropdown(gpu, skin, overlay_opacity, fonts)
                .is_err()
                && !self.dropdown_win.is_visible()
            {
                self.close_dropdown();
            }
        }

        actions
    }

    fn apply_slider_drag(&mut self, app_idx: usize, x_dip: f32, skin: &Skin, now: Instant) {
        let Some(rect) = self
            .scenes
            .as_ref()
            .and_then(|s| s.slider_rects.iter().find(|(i, _)| *i == app_idx))
            .map(|(_, r)| *r)
        else {
            return;
        };
        let next = slider_percent_horizontal(rect, x_dip, skin);
        let Some(app) = self.snapshot.applications.get_mut(app_idx) else {
            return;
        };
        if app.volume_percent != next {
            app.volume_percent = next;
            self.pending_slider = Some(PendingSliderCommit {
                application_id: app.id.clone(),
                percent: next,
                due: now + SLIDER_DEBOUNCE,
            });
            self.scenes = None;
            self.dirty = true;
        }
    }

    fn flush_pending_slider(&mut self, actions: &mut Vec<AudioAction>, now: Instant) {
        let Some(pending) = self.pending_slider.take() else {
            return;
        };
        self.last_committed_volume = Some((pending.application_id.clone(), pending.percent, now));
        if !self.snapshot.instance_id.is_empty() {
            actions.push(AudioAction::SetAppVolume {
                instance_id: self.snapshot.instance_id.clone(),
                application_id: pending.application_id,
                percent: pending.percent,
            });
        }
    }

    fn apply_dropdown_selection(&mut self, opt_idx: usize, actions: &mut Vec<AudioAction>) {
        let Some(target) = self.state.open_dropdown else {
            return;
        };
        let Some((opt_id, _)) = self
            .dropdown_scenes
            .as_ref()
            .and_then(|dd| dd.options.get(opt_idx))
            .cloned()
        else {
            return;
        };

        match target {
            DropdownTarget::OutputDefault => {
                if let Some(endpoint_id) = opt_id {
                    for dev in &mut self.snapshot.output_devices {
                        dev.is_default = dev.id.eq_ignore_ascii_case(&endpoint_id);
                    }
                    if !self.snapshot.instance_id.is_empty() {
                        actions.push(AudioAction::SetDefaultDevice {
                            instance_id: self.snapshot.instance_id.clone(),
                            endpoint_id,
                            direction: Direction::Output,
                        });
                    }
                    self.scenes = None;
                    self.dirty = true;
                }
            }
            DropdownTarget::InputDefault => {
                if let Some(endpoint_id) = opt_id {
                    for dev in &mut self.snapshot.input_devices {
                        dev.is_default = dev.id.eq_ignore_ascii_case(&endpoint_id);
                    }
                    if !self.snapshot.instance_id.is_empty() {
                        actions.push(AudioAction::SetDefaultDevice {
                            instance_id: self.snapshot.instance_id.clone(),
                            endpoint_id,
                            direction: Direction::Input,
                        });
                    }
                    self.scenes = None;
                    self.dirty = true;
                }
            }
            DropdownTarget::AppOutput(idx) => {
                if let Some(app) = self.snapshot.applications.get_mut(idx) {
                    app.routed_output_id = opt_id.clone();
                    app.route_status = None;
                    let choice = match opt_id {
                        Some(id) => RouteChoice::Endpoint { id },
                        None => RouteChoice::FollowDefault,
                    };
                    if !self.snapshot.instance_id.is_empty() {
                        actions.push(AudioAction::RouteAppDevice {
                            instance_id: self.snapshot.instance_id.clone(),
                            application_id: app.id.clone(),
                            direction: Direction::Output,
                            choice,
                        });
                    }
                    self.scenes = None;
                    self.dirty = true;
                }
            }
            DropdownTarget::AppInput(idx) => {
                if let Some(app) = self.snapshot.applications.get_mut(idx) {
                    app.routed_input_id = opt_id.clone();
                    app.route_status = None;
                    let choice = match opt_id {
                        Some(id) => RouteChoice::Endpoint { id },
                        None => RouteChoice::FollowDefault,
                    };
                    if !self.snapshot.instance_id.is_empty() {
                        actions.push(AudioAction::RouteAppDevice {
                            instance_id: self.snapshot.instance_id.clone(),
                            application_id: app.id.clone(),
                            direction: Direction::Input,
                            choice,
                        });
                    }
                    self.scenes = None;
                    self.dirty = true;
                }
            }
        }
    }

    fn close_dropdown(&mut self) {
        let was_open = self.state.open_dropdown.take().is_some();
        self.dropdown_win.hide();
        self.dropdown_motion.reset_hidden();
        self.state.dropdown_hovered = None;
        self.state.dropdown_scroll_dip = 0.0;
        self.dropdown_scenes = None;
        self.dropdown_dirty = false;
        if was_open {
            self.scenes = None;
            self.dirty = true;
        }
    }

    fn open_dropdown(
        &mut self,
        gpu: &mut OverlayGpuShared,
        target: DropdownTarget,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) {
        let trigger_info = self.scenes.as_ref().and_then(|s| {
            let rect = s.combo_rects.iter().find(|(t, _)| *t == target)?.1;
            let visible = match target {
                DropdownTarget::OutputDefault | DropdownTarget::InputDefault => true,
                DropdownTarget::AppOutput(_) | DropdownTarget::AppInput(_) => {
                    rect.y + rect.h > s.apps_viewport.y
                        && rect.y < s.apps_viewport.y + s.apps_viewport.h
                }
            };
            visible.then_some(rect)
        });
        let Some(trigger_dip) = trigger_info else {
            self.close_dropdown();
            return;
        };

        let options = OverlayWindowOptions {
            activatable: false,
            click_through: false,
            topmost: true,
        };
        if !self
            .dropdown_win
            .ensure_ready(gpu, options, w!("AFD Audio Dropdown"))
        {
            self.close_dropdown();
            return;
        }

        let scale = DpiScale::from_dpi(self.root_win.dpi());
        let root_rect = self.root_base_rect;
        let trigger_rect = RECT {
            left: root_rect.left + scale.dip_to_px(trigger_dip.x),
            top: root_rect.top + scale.dip_to_px(trigger_dip.y),
            right: root_rect.left + scale.dip_to_px(trigger_dip.x + trigger_dip.w),
            bottom: root_rect.top + scale.dip_to_px(trigger_dip.y + trigger_dip.h),
        };

        self.state.open_dropdown = Some(target);
        self.state.dropdown_hovered = None;
        self.state.dropdown_scroll_dip = 0.0;
        self.dropdown_width_dip = trigger_dip.w.max(1.0);
        self.dropdown_trigger_rect = trigger_rect;
        self.dropdown_motion = PopupMotion::new(popup_motion_policy());
        self.dropdown_motion.open();
        self.dropdown_dirty = true;
        self.dropdown_win
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        self.recompute_dropdown_and_place(gpu, skin, fonts);
        if self
            .render_dropdown(gpu, skin, overlay_opacity, fonts)
            .is_err()
        {
            self.close_dropdown();
        }
    }

    fn sync_app_icons(&mut self, gpu: &OverlayGpuShared) -> Vec<Option<Image>> {
        let gpu_gen = gpu.generation();
        self.app_icon_cache
            .retain(|(_, _, cached_gen, _)| *cached_gen == gpu_gen);

        let mut out = Vec::with_capacity(self.snapshot.applications.len());
        let mut next_cache = Vec::with_capacity(self.snapshot.applications.len());
        for (idx, app) in self.snapshot.applications.iter().enumerate() {
            let Some(bitmap) = app.icon.as_ref() else {
                out.push(None);
                continue;
            };
            let valid_len = usize::try_from(bitmap.size[0])
                .ok()
                .and_then(|w| {
                    usize::try_from(bitmap.size[1])
                        .ok()
                        .and_then(|h| w.checked_mul(h))
                })
                .and_then(|px| px.checked_mul(4));
            if bitmap.size[0] == 0
                || bitmap.size[1] == 0
                || valid_len.is_none_or(|need| bitmap.pixels.len() < need)
            {
                out.push(None);
                continue;
            }
            if let Some((_, _, _, img)) =
                self.app_icon_cache.iter().find(|(c_idx, c_bmp, c_gen, _)| {
                    *c_idx == idx && *c_gen == gpu_gen && c_bmp == bitmap
                })
            {
                next_cache.push((idx, bitmap.clone(), gpu_gen, img.clone()));
                out.push(Some(img.clone()));
                continue;
            }
            match gpu.upload_rgba(bitmap.size, &bitmap.pixels) {
                Ok(img) => {
                    next_cache.push((idx, bitmap.clone(), gpu_gen, img.clone()));
                    out.push(Some(img));
                }
                Err(_) => out.push(None),
            }
        }
        self.app_icon_cache = next_cache;
        out
    }

    fn recompute_root_and_place(
        &mut self,
        gpu: &mut OverlayGpuShared,
        dpi: u32,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) {
        let dpi = dpi.max(96);
        let app_images = self.sync_app_icons(gpu);
        let icons = rasterize_audio_control_icons(skin, dpi, |id, px, color| {
            gpu.rasterize_icon(skin.icon_pack, id, px, color)
        });
        let scenes = solve_audio_control_layout(
            [0.0, 0.0],
            &self.snapshot,
            &self.state,
            &icons,
            &app_images,
            skin,
            fonts,
        );
        self.state.apps_scroll_dip = self
            .state
            .apps_scroll_dip
            .clamp(0.0, scenes.max_apps_scroll_dip);

        if let Some(placement) = self.placement {
            let scale = DpiScale::from_dpi(dpi);
            let w_px = scale.dip_to_px_size(scenes.total_size_dip[0]);
            let h_px = scale.dip_to_px_size(scenes.total_size_dip[1]);
            let gap_px = scale.dip_to_px(skin.controls.popover_anchor_gap_dip);
            let margin_px = scale.dip_to_px(skin.controls.popover_screen_margin_dip);
            let target = compute_popup_rect(
                PopupAnchor::TaskbarEdge { placement, gap_px },
                w_px,
                h_px,
                self.work_area,
                margin_px,
            );
            self.root_base_rect = target;
            self.root_height_spring.set_policy(popup_motion_policy());
            self.root_height_spring
                .retarget(scenes.total_size_dip[1], false, Instant::now());
            let placed = self.root_animated_rect(dpi);
            self.root_win.place(gpu, placed, dpi);
        }
        self.scenes = Some(scenes);
    }

    fn render_root(
        &mut self,
        gpu: &mut OverlayGpuShared,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, ()> {
        let Some(scenes) = self.scenes.as_ref() else {
            return Err(());
        };
        let dpi = self.root_win.dpi().max(96);
        let backdrop_active = self.root_win.backdrop_active();
        let alpha = self.root_motion.progress();
        let anim_h_dip = if self.root_height_spring.is_animating() {
            self.root_height_spring.current_height_dip().max(1.0)
        } else {
            scenes.total_size_dip[1]
        };
        let outer = DipRect::new(0.0, 0.0, scenes.total_size_dip[0], anim_h_dip);
        let mut frame = Frame::new(dpi, std::time::Duration::ZERO);
        draw_with_popup_opacity(&mut frame, outer, alpha, |target_frame| {
            if self.root_height_spring.is_animating() {
                let mut inner = Frame::new(dpi, std::time::Duration::ZERO);
                paint_audio_control_scenes(
                    &mut inner,
                    [0.0, 0.0],
                    scenes,
                    self.state.apps_scroll_dip,
                    skin,
                    backdrop_active,
                    overlay_opacity,
                );
                target_frame.layer(Layer::new(outer), inner, None);
                target_frame.quad(
                    outer,
                    skin.radius.card_dip,
                    Paint::Outline {
                        color: skin.colors.border,
                        width_dip: skin.radius.border_width_dip,
                    },
                );
            } else {
                paint_audio_control_scenes(
                    target_frame,
                    [0.0, 0.0],
                    scenes,
                    self.state.apps_scroll_dip,
                    skin,
                    backdrop_active,
                    overlay_opacity,
                );
            }
        });
        match self.root_win.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.dirty = false;
                if !self.root_win.is_visible() && !self.root_motion.is_closing() {
                    self.root_win.show_activated();
                }
                Ok(PresentOutcome::Presented)
            }
            Ok(outcome @ (PresentOutcome::RetryLater | PresentOutcome::Occluded)) => {
                self.dirty = true;
                Ok(outcome)
            }
            Err(_) => Err(()),
        }
    }

    fn recompute_dropdown_and_place(
        &mut self,
        gpu: &OverlayGpuShared,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) {
        let Some(target) = self.state.open_dropdown else {
            return;
        };
        let scale = DpiScale::from_dpi(self.root_win.dpi());
        let dpi = scale.dpi();
        let scenes = solve_dropdown_layout(
            [0.0, 0.0],
            self.dropdown_width_dip,
            target,
            &self.snapshot,
            &self.state,
            skin,
            fonts,
        );
        self.state.dropdown_scroll_dip = self
            .state
            .dropdown_scroll_dip
            .clamp(0.0, scenes.max_scroll_dip);
        let w_px = scale.dip_to_px_size(scenes.total_size_dip[0]);
        let h_px = scale.dip_to_px_size(scenes.total_size_dip[1]);
        let gap_px = scale.dip_to_px(DROPDOWN_GAP_DIP);
        let margin_px = scale.dip_to_px(skin.controls.popover_screen_margin_dip);
        let rect = compute_popup_rect(
            PopupAnchor::Dropdown {
                trigger_rect: self.dropdown_trigger_rect,
                gap_px,
            },
            w_px,
            h_px,
            self.work_area,
            margin_px,
        );
        self.dropdown_base_rect = rect;
        let placed = self.dropdown_animated_rect(dpi);
        self.dropdown_win.place(gpu, placed, dpi);
        self.dropdown_scenes = Some(scenes);
    }

    fn render_dropdown(
        &mut self,
        gpu: &mut OverlayGpuShared,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, ()> {
        let Some(scenes) = self.dropdown_scenes.as_ref() else {
            return Err(());
        };
        let dpi = self.dropdown_win.dpi().max(96);
        let backdrop_active = self.dropdown_win.backdrop_active();
        let alpha = self.dropdown_motion.progress();
        let outer = DipRect::new(0.0, 0.0, scenes.total_size_dip[0], scenes.total_size_dip[1]);
        let mut frame = Frame::new(dpi, std::time::Duration::ZERO);
        draw_with_popup_opacity(&mut frame, outer, alpha, |target_frame| {
            paint_dropdown_scenes(
                target_frame,
                [0.0, 0.0],
                scenes,
                self.state.dropdown_scroll_dip,
                skin,
                backdrop_active,
                overlay_opacity,
            );
        });
        match self.dropdown_win.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.dropdown_dirty = false;
                if !self.dropdown_win.is_visible() && !self.dropdown_motion.is_closing() {
                    self.dropdown_win.show_popup_no_activate();
                }
                Ok(PresentOutcome::Presented)
            }
            Ok(outcome @ (PresentOutcome::RetryLater | PresentOutcome::Occluded)) => {
                self.dropdown_dirty = true;
                Ok(outcome)
            }
            Err(_) => Err(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use af_skin::BuiltinSkinId;

    use super::*;
    use crate::native::overlays::audio_shared::{AppMixerItem, SpatialDisplayState};

    fn dark_skin() -> Skin {
        Skin::builtin(BuiltinSkinId::DarkFrosted)
    }

    fn empty_icons() -> AudioControlIcons {
        AudioControlIcons {
            refresh: None,
            settings: None,
            output: None,
            input: None,
            open_external: None,
            chevron_down: None,
            chevron_down_hc: None,
            chevron_up: None,
            vol_mute: None,
        }
    }

    fn make_device(
        id: &str,
        name: &str,
        direction: Direction,
        is_default: bool,
    ) -> AudioDeviceItem {
        AudioDeviceItem {
            id: id.to_owned(),
            name: name.to_owned(),
            direction,
            is_default,
            bluetooth_battery: None,
        }
    }

    fn make_app(id: &str, routable_output: bool, routable_input: bool) -> AppMixerItem {
        AppMixerItem {
            id: id.to_owned(),
            name: id.to_owned(),
            icon: None,
            volume_percent: 64,
            muted: false,
            is_current_media: false,
            routable_output,
            routable_input,
            routed_output_id: None,
            routed_input_id: None,
            route_status: None,
        }
    }

    fn sample_snapshot() -> AudioControlSnapshot {
        AudioControlSnapshot {
            instance_id: "inst-1".to_owned(),
            output_devices: vec![
                make_device("out-1", "扬声器 (Realtek Audio)", Direction::Output, true),
                make_device("out-2", "耳机 (AirPods Pro)", Direction::Output, false),
            ],
            input_devices: vec![
                make_device("in-1", "麦克风阵列", Direction::Input, true),
                make_device("in-2", "USB 麦克风", Direction::Input, false),
            ],
            spatial: SpatialDisplayState::Off,
            applications: vec![
                make_app("app-a", true, true),
                make_app("app-b", true, false),
                make_app("app-c", false, false),
            ],
        }
    }

    #[test]
    fn accordion_expand_increases_height_and_exports_all_rects() {
        let skin = dark_skin();
        let snapshot = sample_snapshot();
        let icons = empty_icons();
        let app_images = vec![None; snapshot.applications.len()];
        let mut fonts = af_render::new_font_system();

        let collapsed = solve_audio_control_layout(
            [0.0, 0.0],
            &snapshot,
            &AudioControlDrawState::default(),
            &icons,
            &app_images,
            &skin,
            &mut fonts,
        );
        assert_eq!(collapsed.slider_rects.len(), 3);
        assert!(
            collapsed
                .combo_rects
                .iter()
                .any(|(t, _)| *t == DropdownTarget::OutputDefault)
        );
        assert!(
            collapsed
                .combo_rects
                .iter()
                .any(|(t, _)| *t == DropdownTarget::InputDefault)
        );
        assert!(!collapsed.combo_rects.iter().any(|(t, _)| matches!(
            t,
            DropdownTarget::AppOutput(_) | DropdownTarget::AppInput(_)
        )));
        assert!(
            collapsed
                .apps_scene
                .hit_map()
                .rect_of(&ControlHit::AppToggleExpand(0))
                .is_some()
        );
        assert!(
            collapsed
                .apps_scene
                .hit_map()
                .rect_of(&ControlHit::AppToggleExpand(2))
                .is_none()
        );

        let expanded_state = AudioControlDrawState {
            expanded_app: Some(0),
            ..AudioControlDrawState::default()
        };
        let expanded = solve_audio_control_layout(
            [0.0, 0.0],
            &snapshot,
            &expanded_state,
            &icons,
            &app_images,
            &skin,
            &mut fonts,
        );
        assert!(expanded.apps_content_h_dip > collapsed.apps_content_h_dip);
        assert!(
            expanded
                .combo_rects
                .iter()
                .any(|(t, _)| *t == DropdownTarget::AppOutput(0))
        );
        assert!(
            expanded
                .combo_rects
                .iter()
                .any(|(t, _)| *t == DropdownTarget::AppInput(0))
        );
        assert!(
            !expanded
                .combo_rects
                .iter()
                .any(|(t, _)| *t == DropdownTarget::AppOutput(1))
        );

        let switched_state = AudioControlDrawState {
            expanded_app: Some(1),
            ..AudioControlDrawState::default()
        };
        let switched = solve_audio_control_layout(
            [0.0, 0.0],
            &snapshot,
            &switched_state,
            &icons,
            &app_images,
            &skin,
            &mut fonts,
        );
        assert!(
            switched
                .combo_rects
                .iter()
                .any(|(t, _)| *t == DropdownTarget::AppOutput(1))
        );
        assert!(
            !switched
                .combo_rects
                .iter()
                .any(|(t, _)| *t == DropdownTarget::AppOutput(0))
        );
        assert!(
            !switched
                .combo_rects
                .iter()
                .any(|(t, _)| *t == DropdownTarget::AppInput(1))
        );
    }

    #[test]
    fn dropdown_app_targets_start_with_follow_system_default() {
        let skin = dark_skin();
        let snapshot = sample_snapshot();
        let state = AudioControlDrawState::default();
        let mut fonts = af_render::new_font_system();

        let app_out = solve_dropdown_layout(
            [0.0, 0.0],
            280.0,
            DropdownTarget::AppOutput(0),
            &snapshot,
            &state,
            &skin,
            &mut fonts,
        );
        assert_eq!(app_out.options.len(), 3);
        assert_eq!(app_out.options[0], (None, FOLLOW_DEFAULT_LABEL.to_owned()));

        let app_in = solve_dropdown_layout(
            [0.0, 0.0],
            280.0,
            DropdownTarget::AppInput(0),
            &snapshot,
            &state,
            &skin,
            &mut fonts,
        );
        assert_eq!(app_in.options.len(), 3);
        assert_eq!(app_in.options[0], (None, FOLLOW_DEFAULT_LABEL.to_owned()));

        let sys_out = solve_dropdown_layout(
            [0.0, 0.0],
            280.0,
            DropdownTarget::OutputDefault,
            &snapshot,
            &state,
            &skin,
            &mut fonts,
        );
        assert_eq!(sys_out.options.len(), 2);
        assert!(sys_out.options.iter().all(|(id, _)| id.is_some()));
    }

    #[test]
    fn empty_snapshot_and_long_dropdown_scroll_bounds() {
        let skin = dark_skin();
        let icons = empty_icons();
        let mut fonts = af_render::new_font_system();

        let empty = AudioControlSnapshot::default();
        let empty_scenes = solve_audio_control_layout(
            [0.0, 0.0],
            &empty,
            &AudioControlDrawState::default(),
            &icons,
            &[],
            &skin,
            &mut fonts,
        );
        assert_eq!(empty_scenes.max_apps_scroll_dip, 0.0);
        assert_eq!(empty_scenes.slider_rects.len(), 0);
        assert!(empty_scenes.apps_viewport.h >= APPS_MIN_VIEWPORT_H_DIP);

        let many_devices = AudioControlSnapshot {
            output_devices: (0..12)
                .map(|i| {
                    make_device(
                        &format!("d-{i}"),
                        &format!("播放设备 {i}"),
                        Direction::Output,
                        i == 0,
                    )
                })
                .collect(),
            ..AudioControlSnapshot::default()
        };
        let dd = solve_dropdown_layout(
            [0.0, 0.0],
            280.0,
            DropdownTarget::OutputDefault,
            &many_devices,
            &AudioControlDrawState::default(),
            &skin,
            &mut fonts,
        );
        assert!(dd.max_scroll_dip > 0.0);
        assert!(dd.total_size_dip[1] <= skin.controls.popover_dropdown_max_height_dip + 1.0);
    }

    #[test]
    fn is_own_window_handles_none_and_child_hwnds() {
        let root = HWND(101 as *mut _);
        let dropdown = HWND(202 as *mut _);
        let external = HWND(303 as *mut _);

        assert!(!is_own_window(None, Some(root), Some(dropdown)));
        assert!(is_own_window(Some(root), Some(root), Some(dropdown)));
        assert!(is_own_window(Some(dropdown), Some(root), Some(dropdown)));
        assert!(!is_own_window(Some(external), Some(root), Some(dropdown)));
    }
}
