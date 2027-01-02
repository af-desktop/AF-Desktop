//! Win11 设置风格克制原语：统一中性灰阶、6/8 DIP 圆角、4px 栅格与整行可点击交互。

use af_contract::settings::{PluginAccentOverride, PluginSurfaceOverride};
use gpui_kit::{
    Anchor, AnyElement, App, Div, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
        button::Button,
        h_flex,
        menu::{DropdownMenu as _, PopupMenuItem},
        skeleton::Skeleton,
        slider::{Slider, SliderState},
        switch::Switch,
        tag::{Tag, TagVariant},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    rems, rgb,
};

use crate::text::{self, Locale};

pub(crate) fn page_container(title: impl Into<SharedString>, suffix: Option<AnyElement>) -> Div {
    let header = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_4()
        .pb_4()
        .child(div().text_xl().font_semibold().child(title.into()))
        .when_some(suffix, |this, el| this.child(el));

    v_flex().w_full().max_w(rems(46.)).gap_3().child(header)
}

pub(crate) fn card_group(rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let mut card = v_flex()
        .w_full()
        .bg(theme.group_box)
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius_lg)
        .overflow_hidden();
    for (ix, row) in rows.into_iter().enumerate() {
        let wrapped = if ix > 0 {
            v_flex()
                .w_full()
                .border_t_1()
                .border_color(theme.border)
                .child(row)
        } else {
            v_flex().w_full().child(row)
        };
        card = card.child(wrapped);
    }
    card.into_any_element()
}

pub(crate) fn setting_row(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    control: impl IntoElement,
    extra_tag: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_h(rems(3.25))
        .px_4()
        .py_2p5()
        .gap_4()
        .items_center()
        .justify_between()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_medium()
                                .text_color(theme.foreground)
                                .truncate()
                                .child(title.into()),
                        )
                        .when_some(extra_tag, |this, tag| this.child(tag)),
                )
                .when_some(description, |this, desc| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(desc),
                    )
                }),
        )
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

/// 整行可点击动作行：拦截子控件自身 `MouseDown` 防止与外层行点击双触发。
pub(crate) fn action_row(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    control: impl IntoElement,
    extra_tag: Option<AnyElement>,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    div()
        .id(id)
        .w_full()
        .min_h(rems(3.25))
        .px_4()
        .py_2p5()
        .hover(|s| s.bg(theme.muted.opacity(0.45)))
        .active(|s| s.bg(theme.muted.opacity(0.7)))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(
            h_flex()
                .w_full()
                .gap_4()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_medium()
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(title.into()),
                                )
                                .when_some(extra_tag, |this, tag| this.child(tag)),
                        )
                        .when_some(description, |this, desc| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(desc),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(control),
                ),
        )
        .into_any_element()
}

/// 标题 + 下方内容块的统一行容器（用于频谱胶囊网格、歌词优先级列表等）。
pub(crate) fn stacked_row(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    content: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .px_4()
        .py_3()
        .gap_2()
        .child(
            div()
                .text_sm()
                .font_medium()
                .text_color(theme.foreground)
                .child(title.into()),
        )
        .when_some(description, |this, desc| {
            this.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(desc),
            )
        })
        .child(content)
        .into_any_element()
}

/// 统一内边距的纯内容行容器（用于来源复选框条等）。
pub(crate) fn content_row(content: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .px_4()
        .py_2p5()
        .child(content)
        .into_any_element()
}

/// 整行可点击开关行：拦截开关自身 `MouseDown` 防止与外层行点击双触发。
#[allow(clippy::too_many_arguments)]
pub(crate) fn toggle_row(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    checked: bool,
    disabled: bool,
    extra_tag: Option<AnyElement>,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let row_id = id.into();
    let switch_id = (row_id.clone(), "switch");
    let theme = cx.theme();
    let title_str = title.into();
    let on_row = on_toggle.clone();
    let on_switch = on_toggle;
    div()
        .id(row_id)
        .w_full()
        .min_h(rems(3.25))
        .px_4()
        .py_2p5()
        .when(!disabled, |this| {
            this.hover(|s| s.bg(theme.muted.opacity(0.45)))
                .active(|s| s.bg(theme.muted.opacity(0.7)))
                .on_click(move |_, window, cx| on_row(!checked, window, cx))
        })
        .when(disabled, |this| this.opacity(0.6))
        .child(
            h_flex()
                .w_full()
                .gap_4()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_medium()
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(title_str.clone()),
                                )
                                .when_some(extra_tag, |this, tag| this.child(tag)),
                        )
                        .when_some(description, |this, desc| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(desc),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Switch::new(switch_id)
                                .checked(checked)
                                .disabled(disabled)
                                .accessibility_label(title_str)
                                .on_change(move |next, window, cx| on_switch(*next, window, cx)),
                        ),
                ),
        )
        .into_any_element()
}

/// 连续拖动滑块行：右侧固定宽 `Slider` + 等宽右对齐实时数值标签，防止数字跳动引发抖动。
#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_row(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    slider_state: &Entity<SliderState>,
    value_label: impl Into<SharedString>,
    disabled: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let title_str = title.into();
    let control = h_flex()
        .id(id)
        .gap_3()
        .items_center()
        .when(disabled, |this| this.opacity(0.6))
        .child(
            Slider::new(slider_state)
                .horizontal()
                .w(rems(10.5))
                .disabled(disabled)
                .accessibility_label(title_str.clone()),
        )
        .child(
            h_flex()
                .min_w(rems(4.75))
                .justify_end()
                .flex_shrink_0()
                .child(
                    div()
                        .text_xs()
                        .text_right()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(if disabled {
                            theme.muted_foreground
                        } else {
                            theme.foreground
                        })
                        .child(value_label.into()),
                ),
        );
    setting_row(title_str, description, control, None, cx)
}

/// 整行标题可点击的折叠卡片，默认收起以严格保持 3 层渐进式披露。
#[allow(clippy::too_many_arguments)]
pub(crate) fn collapsible_card(
    id: impl Into<ElementId>,
    icon: IconName,
    title: impl Into<SharedString>,
    summary: Option<SharedString>,
    tag: Option<AnyElement>,
    expanded: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    rows: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let header_id = id.into();
    let header = div()
        .id(header_id)
        .w_full()
        .min_h(rems(3.25))
        .px_4()
        .py_2p5()
        .hover(|s| s.bg(theme.muted.opacity(0.45)))
        .active(|s| s.bg(theme.muted.opacity(0.7)))
        .on_click(move |_, window, cx| on_toggle(window, cx))
        .child(
            h_flex()
                .w_full()
                .gap_3()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_3()
                        .items_center()
                        .child(Icon::new(icon).small().text_color(theme.muted_foreground))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_medium()
                                                .text_color(theme.foreground)
                                                .truncate()
                                                .child(title.into()),
                                        )
                                        .when_some(tag, |this, tag| this.child(tag)),
                                )
                                .when_some(summary, |this, sum| {
                                    this.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(sum),
                                    )
                                }),
                        ),
                )
                .child(
                    Icon::new(if expanded {
                        IconName::ChevronUp
                    } else {
                        IconName::ChevronDown
                    })
                    .small()
                    .text_color(theme.muted_foreground),
                ),
        );

    let mut card = v_flex()
        .w_full()
        .bg(theme.group_box)
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius_lg)
        .overflow_hidden()
        .child(header);

    if expanded {
        for row in rows {
            card = card.child(
                v_flex()
                    .w_full()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(row),
            );
        }
    }
    card.into_any_element()
}

/// 克制的分段选择胶囊组（禁用高饱和实心蓝底）。
pub(crate) fn choice_pills<T: Clone + PartialEq + 'static>(
    id_prefix: &'static str,
    current: T,
    options: Vec<(T, SharedString)>,
    disabled: bool,
    on_select: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let mut row = h_flex().flex_wrap().gap_1();
    for (ix, (value, label)) in options.into_iter().enumerate() {
        let selected = value == current;
        let on_select = on_select.clone();
        row = row.child(
            div()
                .id((id_prefix, ix))
                .px_2p5()
                .py_1()
                .rounded(theme.radius)
                .border_1()
                .text_xs()
                .when(selected, |this| {
                    this.bg(theme.secondary)
                        .border_color(theme.ring)
                        .text_color(theme.foreground)
                        .font_medium()
                })
                .when(!selected, |this| {
                    this.bg(theme.transparent)
                        .border_color(theme.border)
                        .text_color(theme.muted_foreground)
                        .when(!disabled, |this| {
                            this.hover(|s| {
                                s.bg(theme.muted.opacity(0.6)).text_color(theme.foreground)
                            })
                        })
                })
                .when(disabled, |this| this.opacity(0.55))
                .when(!disabled, |this| {
                    this.on_click(move |_, window, cx| on_select(value.clone(), window, cx))
                })
                .child(label),
        );
    }
    row.into_any_element()
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum AccentOverrideMode {
    FollowGlobal,
    System,
    FromCover,
    Custom,
}

/// 插件独立强调色覆写设置行组（模式分段选择 + 自定义模式条件预设色点）。
/// 独立任务栏岛（性能监控、计时器）3 选 1 表面材质覆写行。
pub(crate) fn plugin_surface_override_row(
    id_prefix: &'static str,
    current: PluginSurfaceOverride,
    disabled: bool,
    locale: Locale,
    on_change: impl Fn(PluginSurfaceOverride, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    setting_row(
        locale.get(text::PLUGIN_SURFACE_OVERRIDE),
        Some(locale.get(text::PLUGIN_SURFACE_OVERRIDE_HINT).into()),
        choice_pills(
            id_prefix,
            current,
            vec![
                (
                    PluginSurfaceOverride::FollowGlobal,
                    locale.get(text::PLUGIN_ACCENT_FOLLOW_GLOBAL).into(),
                ),
                (
                    PluginSurfaceOverride::Transparent,
                    locale.get(text::SURFACE_TRANSPARENT).into(),
                ),
                (
                    PluginSurfaceOverride::Frosted,
                    locale.get(text::SURFACE_FROSTED).into(),
                ),
            ],
            disabled,
            on_change,
            cx,
        ),
        (current != PluginSurfaceOverride::FollowGlobal)
            .then(|| status_tag(locale.get(text::TAG_OVERRIDDEN), false)),
        cx,
    )
}

pub(crate) fn plugin_accent_override_rows(
    id_prefix: &'static str,
    current: &PluginAccentOverride,
    disabled: bool,
    locale: Locale,
    on_change: impl Fn(PluginAccentOverride, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> Vec<AnyElement> {
    plugin_accent_override_rows_with_title(
        id_prefix,
        text::PLUGIN_ACCENT_OVERRIDE,
        Some(text::PLUGIN_ACCENT_OVERRIDE_HINT),
        current,
        disabled,
        locale,
        on_change,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn plugin_accent_override_rows_with_title(
    id_prefix: &'static str,
    title_key: text::Text,
    hint_key: Option<text::Text>,
    current: &PluginAccentOverride,
    disabled: bool,
    locale: Locale,
    on_change: impl Fn(PluginAccentOverride, &mut Window, &mut App) + Clone + 'static,
    cx: &App,
) -> Vec<AnyElement> {
    let current_mode = match current {
        PluginAccentOverride::FollowGlobal => AccentOverrideMode::FollowGlobal,
        PluginAccentOverride::System => AccentOverrideMode::System,
        PluginAccentOverride::FromCover => AccentOverrideMode::FromCover,
        PluginAccentOverride::Custom { .. } => AccentOverrideMode::Custom,
    };
    let preserved_hex = current
        .custom_hex()
        .unwrap_or(af_skin::ACCENT_SWATCH_HEXES[0])
        .to_owned();
    let on_mode = on_change.clone();

    let mode_row = setting_row(
        locale.get(title_key),
        hint_key.map(|k| locale.get(k).into()),
        choice_pills(
            id_prefix,
            current_mode,
            vec![
                (
                    AccentOverrideMode::FollowGlobal,
                    locale.get(text::PLUGIN_ACCENT_FOLLOW_GLOBAL).into(),
                ),
                (
                    AccentOverrideMode::System,
                    locale.get(text::ACCENT_SYSTEM).into(),
                ),
                (
                    AccentOverrideMode::FromCover,
                    locale.get(text::ACCENT_COVER).into(),
                ),
                (
                    AccentOverrideMode::Custom,
                    locale.get(text::ACCENT_CUSTOM).into(),
                ),
            ],
            disabled,
            move |mode, window, cx| {
                let next = match mode {
                    AccentOverrideMode::FollowGlobal => PluginAccentOverride::FollowGlobal,
                    AccentOverrideMode::System => PluginAccentOverride::System,
                    AccentOverrideMode::FromCover => PluginAccentOverride::FromCover,
                    AccentOverrideMode::Custom => PluginAccentOverride::Custom {
                        hex: preserved_hex.clone(),
                    },
                };
                on_mode(next, window, cx);
            },
            cx,
        ),
        (!current.is_follow_global()).then(|| status_tag(locale.get(text::TAG_OVERRIDDEN), false)),
        cx,
    );

    let mut rows = vec![mode_row];
    if let PluginAccentOverride::Custom { hex: current_hex } = current {
        let theme = cx.theme();
        let mut swatches = h_flex().gap_1p5().items_center();
        for (ix, swatch_hex) in af_skin::ACCENT_SWATCH_HEXES.into_iter().enumerate() {
            let selected = current_hex.eq_ignore_ascii_case(swatch_hex);
            let color_u32 = af_skin::parse_hex_rgba(swatch_hex)
                .map(|[r, g, b, _]| (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
                .unwrap_or(0x0067C0);
            let on_pick = on_change.clone();
            swatches = swatches.child(
                div()
                    .id(SharedString::from(format!("{id_prefix}-swatch-{ix}")))
                    .size(rems(1.375))
                    .rounded_full()
                    .bg(rgb(color_u32))
                    .border_2()
                    .border_color(if selected {
                        theme.foreground
                    } else {
                        theme.transparent
                    })
                    .when(disabled, |this| this.opacity(0.55))
                    .when(!disabled, |this| {
                        this.on_click(move |_, window, cx| {
                            on_pick(
                                PluginAccentOverride::Custom {
                                    hex: swatch_hex.to_owned(),
                                },
                                window,
                                cx,
                            );
                        })
                    }),
            );
        }
        rows.push(setting_row(
            locale.get(text::PLUGIN_ACCENT_CUSTOM_SWATCH),
            None,
            swatches,
            None,
            cx,
        ));
    }
    rows
}

/// 可复用下拉选择菜单按钮（对齐 `gpui-component` 原生行为）。
pub(crate) fn dropdown_select<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    current: T,
    options: Vec<(T, SharedString)>,
    disabled: bool,
    scrollable: bool,
    on_select: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let selected_label = options
        .iter()
        .find(|(value, _)| *value == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| "—".into());

    Button::new(id)
        .outline()
        .small()
        .dropdown_caret(true)
        .label(selected_label)
        .disabled(disabled)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let menu = options.iter().fold(menu, |menu, (value, label)| {
                let checked = *value == current;
                let value = value.clone();
                let on_select = on_select.clone();
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(checked)
                        .on_click(move |_, window, cx| on_select(value.clone(), window, cx)),
                )
            });
            menu.scrollable(scrollable)
        })
        .into_any_element()
}

pub(crate) fn status_tag(label: impl Into<SharedString>, warning: bool) -> AnyElement {
    let variant = if warning {
        TagVariant::Warning
    } else {
        TagVariant::Secondary
    };
    Tag::new()
        .with_variant(variant)
        .outline()
        .small()
        .child(label.into())
        .into_any_element()
}

pub(crate) fn danger_tag(label: impl Into<SharedString>) -> AnyElement {
    Tag::new()
        .with_variant(TagVariant::Danger)
        .outline()
        .small()
        .child(label.into())
        .into_any_element()
}

/// 与真实单列设置行几何一致的骨架占位，避免异步拉取时画面上下跳动。
pub(crate) fn skeleton_page(cx: &App) -> AnyElement {
    let theme = cx.theme();
    let row = |w_title: f32, w_ctrl: f32, top_border: bool| {
        h_flex()
            .w_full()
            .min_h(rems(3.25))
            .px_4()
            .py_2p5()
            .items_center()
            .justify_between()
            .when(top_border, |this| {
                this.border_t_1().border_color(theme.border)
            })
            .child(
                Skeleton::new()
                    .w(rems(w_title))
                    .h(rems(0.875))
                    .rounded(theme.radius),
            )
            .child(
                Skeleton::new()
                    .w(rems(w_ctrl))
                    .h(rems(1.5))
                    .rounded(theme.radius),
            )
    };

    v_flex()
        .w_full()
        .max_w(rems(46.))
        .gap_3()
        .child(
            div().pb_4().child(
                Skeleton::new()
                    .w(rems(10.))
                    .h(rems(1.5))
                    .rounded(theme.radius),
            ),
        )
        .child(
            v_flex()
                .w_full()
                .bg(theme.group_box)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .overflow_hidden()
                .child(row(7., 12., false))
                .child(row(6., 10., true))
                .child(row(8., 9., true))
                .child(row(6.5, 14., true)),
        )
        .child(
            v_flex()
                .w_full()
                .bg(theme.group_box)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .overflow_hidden()
                .child(row(9., 2., false)),
        )
        .into_any_element()
}
