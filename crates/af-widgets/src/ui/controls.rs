//! `af-widgets::ui` 共享紧凑微控件积木（同时服务任务栏内联编辑栏与后续自研设置页）。
//!
//! 全部样式严格派生自 `af-skin::Skin` Token，零裸色值/裸字号/裸字重。

use af_render::{Frame, Paint, Rect, Shape};
use af_skin::{FontWeight, Skin, TextSize};

use super::{Element, custom, div, text, v_divider};
use crate::{blend_rgb, with_alpha};

pub const TOOLBAR_CONTROL_HEIGHT_DIP: f32 = 26.0;
pub const TOOLBAR_ROW_CONTROL_HEIGHT_DIP: f32 = 28.0;
pub const TOOLBAR_CHIP_PADDING_X_DIP: f32 = 10.0;
pub const TOOLBAR_COMPACT_PADDING_X_DIP: f32 = 8.0;
pub const FORM_LABEL_WIDTH_DIP: f32 = 64.0;
pub const FORM_SUB_LABEL_WIDTH_DIP: f32 = 54.0;
pub const FORM_SUB_PANEL_INDENT_DIP: f32 = 74.0;
const SLIDER_READOUT_MIN_WIDTH_DIP: f32 = 52.0;
const SLIDER_READOUT_RESERVE_DIP: f32 = 64.0;
const SLIDER_TRACK_LEFT_INSET_DIP: f32 = 8.0;
const SLIDER_TRACK_HEIGHT_DIP: f32 = 4.0;
const SLIDER_THUMB_REST_DIP: f32 = 12.0;
const SLIDER_THUMB_ACTIVE_DIP: f32 = 13.5;
const SLIDER_THUMB_RING_DIP: f32 = 2.0;
const TAB_INDICATOR_HEIGHT_DIP: f32 = 2.0;

/// 紧凑胶囊开关按钮（样式完全派生自 `Skin::toolbar_chip_colors`）。
#[derive(Clone, Copy, Debug)]
pub struct ToggleChip<'a, Id> {
    label: &'a str,
    id: Id,
    active: bool,
    disabled: bool,
    hovered: bool,
    pressed: bool,
    compact: bool,
    height_dip: f32,
}

impl<'a, Id> ToggleChip<'a, Id> {
    pub const fn new(label: &'a str, id: Id) -> Self {
        Self {
            label,
            id,
            active: false,
            disabled: false,
            hovered: false,
            pressed: false,
            compact: false,
            height_dip: TOOLBAR_CONTROL_HEIGHT_DIP,
        }
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn hovered(mut self, hovered: bool) -> Self {
        self.hovered = hovered;
        self
    }

    pub const fn pressed(mut self, pressed: bool) -> Self {
        self.pressed = pressed;
        self
    }

    pub const fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub const fn height_dip(mut self, height_dip: f32) -> Self {
        self.height_dip = height_dip;
        self
    }

    pub fn build(self, skin: &Skin) -> Element<Id> {
        let colors =
            skin.toolbar_chip_colors(self.active, self.disabled, self.hovered, self.pressed);
        let pad_x = if self.compact {
            TOOLBAR_COMPACT_PADDING_X_DIP
        } else {
            TOOLBAR_CHIP_PADDING_X_DIP
        };
        let mut node = div()
            .flex_row()
            .h(self.height_dip)
            .px(pad_x)
            .items_center()
            .justify_center()
            .rounded(skin.radius.md_dip)
            .border(skin.radius.border_width_dip, colors.border)
            .bg(colors.bg)
            .shrink_0();
        if !self.disabled {
            node = node.hit_id(self.id);
        }
        node.child(
            text(self.label)
                .text_role(TextSize::PopoverCaption)
                .weight(if self.active {
                    FontWeight::Semibold
                } else {
                    FontWeight::Regular
                })
                .color(colors.fg),
        )
    }
}

/// 分段单选组：中性淡玻璃容器将互斥单选项归组，选中段采用 Win11 柔光高光胶囊；
/// 开启 `tab_indicator(true)` 时在激活项底部居中绘制 `2 DIP` 强调色极细指示线。
pub struct SegmentedGroup<'a, Id> {
    label: Option<&'a str>,
    items: Vec<(&'a str, Id, bool, bool, bool)>,
    disabled: bool,
    height_dip: f32,
    stretch: bool,
    tab_indicator: bool,
}

impl<'a, Id> Default for SegmentedGroup<'a, Id> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a, Id> SegmentedGroup<'a, Id> {
    pub const fn new() -> Self {
        Self {
            label: None,
            items: Vec::new(),
            disabled: false,
            height_dip: TOOLBAR_ROW_CONTROL_HEIGHT_DIP,
            stretch: false,
            tab_indicator: false,
        }
    }

    pub const fn label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn height_dip(mut self, height_dip: f32) -> Self {
        self.height_dip = height_dip;
        self
    }

    /// 设为 `true` 时容器撑满父行宽度，各分段等宽平分（整齐表单风格）。
    pub const fn stretch(mut self, stretch: bool) -> Self {
        self.stretch = stretch;
        self
    }

    /// 设为 `true` 时在激活分段底部居中绘制 `2 DIP` 强调色极细指示线（标签坞风格）。
    pub const fn tab_indicator(mut self, show: bool) -> Self {
        self.tab_indicator = show;
        self
    }

    pub fn item(
        mut self,
        label: &'a str,
        id: Id,
        active: bool,
        hovered: bool,
        pressed: bool,
    ) -> Self {
        self.items.push((label, id, active, hovered, pressed));
        self
    }

    pub fn build(self, skin: &Skin) -> Element<Id> {
        let well = skin.toolbar_well_colors(false, false);
        let pad = skin.spacing.xxs_dip;
        let inner_h = (self.height_dip - pad * 2.0).max(18.0);
        let mut tray = div()
            .flex_row()
            .items_center()
            .h(self.height_dip)
            .p(pad)
            .gap(pad)
            .rounded(skin.radius.md_dip)
            .bg(well.bg)
            .border(skin.radius.border_width_dip, well.border);
        if self.stretch {
            tray = tray.w_full();
        } else {
            tray = tray.shrink_0();
        }

        let show_indicator = self.tab_indicator;
        for (label, id, active, hovered, pressed) in self.items {
            let colors = if self.disabled {
                skin.toolbar_chip_colors(false, true, false, false)
            } else if active {
                skin.toolbar_fluent_active_colors(hovered, pressed)
            } else {
                skin.toolbar_well_colors(hovered, pressed)
            };
            let bg = if active || hovered || pressed || skin.high_contrast {
                Some(colors.bg)
            } else {
                None
            };
            let border = (active || skin.high_contrast)
                .then_some((skin.radius.border_width_dip, colors.border));
            let indicator_color = skin.colors.primary;
            let mut seg = div()
                .flex_col()
                .h(inner_h)
                .px(if show_indicator {
                    TOOLBAR_COMPACT_PADDING_X_DIP + 1.0
                } else {
                    TOOLBAR_COMPACT_PADDING_X_DIP
                })
                .items_center()
                .justify_center()
                .rounded(skin.radius.sm_dip)
                .when_some(bg, |el, c| el.bg(c))
                .when_some(border, |el, (w, c)| el.border(w, c));
            if self.stretch {
                seg = seg.flex_1();
            } else {
                seg = seg.shrink_0();
            }
            if !self.disabled {
                seg = seg.hit_id(id);
            }
            let caption = text(label)
                .text_role(TextSize::PopoverCaption)
                .weight(if active {
                    FontWeight::Semibold
                } else {
                    FontWeight::Medium
                })
                .color(colors.fg);
            if show_indicator && active {
                let bar = custom(move |rect: Rect, frame: &mut Frame<'_>, _skin: &Skin| {
                    let line_w = (rect.w * 0.48).clamp(10.0, rect.w);
                    let line_x = rect.x + (rect.w - line_w) * 0.5;
                    let line_y = rect.y + rect.h - TAB_INDICATOR_HEIGHT_DIP;
                    frame.quad(
                        Rect::new(line_x, line_y, line_w, TAB_INDICATOR_HEIGHT_DIP),
                        TAB_INDICATOR_HEIGHT_DIP * 0.5,
                        Paint::Solid(indicator_color),
                    );
                })
                .w_full()
                .h(TAB_INDICATOR_HEIGHT_DIP)
                .shrink_0();
                seg = seg
                    .justify_between()
                    .child(div().h(TAB_INDICATOR_HEIGHT_DIP).shrink_0())
                    .child(caption)
                    .child(bar);
            } else {
                seg = seg.child(caption);
            }
            tray = tray.child(seg);
        }

        if let Some(prefix) = self.label {
            div()
                .flex_row()
                .items_center()
                .gap(skin.spacing.xs_dip)
                .when(self.stretch, Element::w_full)
                .when(!self.stretch, Element::shrink_0)
                .child(group_label(prefix, skin))
                .child(tray)
        } else {
            tray
        }
    }
}

/// 舒展横轨滑块（左轨 + 圆滑块 + 右侧等宽数值读数；支持拖动、滚轮与脉冲高亮）。
#[derive(Clone, Debug)]
pub struct CompactSlider<'a, Id> {
    id: Id,
    label: &'a str,
    value_text: String,
    ratio: f32,
    width_dip: f32,
    height_dip: f32,
    full_width: bool,
    disabled: bool,
    hovered: bool,
    dragging: bool,
    pulse: f32,
}

impl<'a, Id> CompactSlider<'a, Id> {
    pub fn new(
        id: Id,
        label: &'a str,
        value_text: impl Into<String>,
        value: i32,
        min: i32,
        max: i32,
    ) -> Self {
        let span = (max - min).max(1) as f32;
        let ratio = ((value.clamp(min, max) - min) as f32 / span).clamp(0.0, 1.0);
        Self {
            id,
            label,
            value_text: value_text.into(),
            ratio,
            width_dip: 140.0,
            height_dip: TOOLBAR_ROW_CONTROL_HEIGHT_DIP,
            full_width: false,
            disabled: false,
            hovered: false,
            dragging: false,
            pulse: 0.0,
        }
    }

    pub const fn width_dip(mut self, width_dip: f32) -> Self {
        self.width_dip = width_dip;
        self
    }

    /// 设为 `true` 时撑满表单右侧控件列宽度（配合 `form_row` 使用）。
    pub const fn full_width(mut self, full: bool) -> Self {
        self.full_width = full;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn hovered(mut self, hovered: bool) -> Self {
        self.hovered = hovered;
        self
    }

    pub const fn dragging(mut self, dragging: bool) -> Self {
        self.dragging = dragging;
        self
    }

    pub fn pulse(mut self, pulse: f32) -> Self {
        self.pulse = if pulse.is_finite() {
            pulse.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }

    /// 将指针 X 坐标（DIP）映射为归一化比例 `0.0..=1.0`（扣减右侧等宽读数留白）。
    pub fn ratio_from_x(rect: Rect, x_dip: f32) -> f32 {
        let (left, right) = if rect.w > SLIDER_READOUT_RESERVE_DIP + 36.0 {
            (
                rect.x + SLIDER_TRACK_LEFT_INSET_DIP,
                rect.x + rect.w - SLIDER_READOUT_RESERVE_DIP,
            )
        } else {
            let inset = 4.0_f32.min(rect.w * 0.2);
            (rect.x + inset, rect.x + rect.w - inset)
        };
        let len = (right - left).max(1.0);
        let r = (x_dip - left) / len;
        if r.is_finite() {
            r.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// 将指针 X 坐标（DIP）映射为对齐 `step` 步长的 `[min, max]` 整数值。
    pub fn value_from_x(rect: Rect, x_dip: f32, min: i32, max: i32, step: i32) -> i32 {
        let step = step.max(1);
        let ratio = Self::ratio_from_x(rect, x_dip);
        let span = (max - min).max(0) as f32;
        let raw = min as f32 + ratio * span;
        let snapped = ((raw - min as f32) / step as f32).round() as i32 * step + min;
        snapped.clamp(min, max)
    }

    /// 按滚轮步数递增/递减并夹紧到 `[min, max]`。
    pub fn step_value(current: i32, steps: i32, min: i32, max: i32, step: i32) -> i32 {
        let delta = steps.saturating_mul(step.max(1));
        current.saturating_add(delta).clamp(min, max)
    }

    pub fn build(self, skin: &Skin) -> Element<Id> {
        let active = self.dragging || self.pulse > 0.02;
        let well = skin.toolbar_well_colors(false, false);
        let slider_colors = skin.toolbar_slider_colors(self.disabled, self.hovered, self.dragging);
        let show_shell = self.hovered || self.dragging || skin.high_contrast;
        let border_color = if self.dragging || self.pulse > 0.15 {
            skin.colors.ring
        } else if show_shell {
            well.border
        } else {
            with_alpha(skin.colors.border, 0)
        };
        let value_color = if self.disabled {
            with_alpha(skin.colors.muted_foreground, 128)
        } else if self.dragging {
            skin.colors.primary
        } else if self.pulse > 0.01 {
            blend_rgb(
                skin.colors.muted_foreground,
                skin.colors.primary,
                self.pulse,
            )
        } else if self.hovered {
            skin.colors.foreground
        } else {
            skin.colors.muted_foreground
        };
        let ratio = self.ratio;
        let thumb_d = if self.dragging || self.hovered {
            SLIDER_THUMB_ACTIVE_DIP
        } else {
            SLIDER_THUMB_REST_DIP
        };
        let track_visual = custom(move |rect: Rect, frame: &mut Frame<'_>, _skin: &Skin| {
            let inset = (thumb_d * 0.5).min(rect.w * 0.25);
            let track_w = (rect.w - inset * 2.0).max(1.0);
            let track_x = rect.x + inset;
            let track_y = rect.y + (rect.h - SLIDER_TRACK_HEIGHT_DIP) * 0.5;
            let track_r = SLIDER_TRACK_HEIGHT_DIP * 0.5;
            frame.quad(
                Rect::new(track_x, track_y, track_w, SLIDER_TRACK_HEIGHT_DIP),
                track_r,
                Paint::Solid(slider_colors.track),
            );
            let fill_w = track_w * ratio;
            if fill_w > 0.5 {
                frame.quad(
                    Rect::new(track_x, track_y, fill_w, SLIDER_TRACK_HEIGHT_DIP),
                    track_r,
                    Paint::Solid(slider_colors.fill),
                );
            }
            let cx = track_x + fill_w;
            let cy = rect.y + rect.h * 0.5;
            let thumb_rect = Rect::new(cx - thumb_d * 0.5, cy - thumb_d * 0.5, thumb_d, thumb_d);
            frame.shape(
                thumb_rect,
                Shape::Ellipse,
                Paint::Solid(slider_colors.thumb_bg),
            );
            frame.shape(
                thumb_rect,
                Shape::Ring {
                    width_dip: SLIDER_THUMB_RING_DIP,
                },
                Paint::Solid(slider_colors.thumb_border),
            );
        })
        .flex_1()
        .h(self.height_dip - 4.0);

        let mut root = div()
            .flex_row()
            .items_center()
            .h(self.height_dip)
            .pl(skin.spacing.xs_dip)
            .pr(skin.spacing.sm_dip)
            .gap(skin.spacing.sm_dip)
            .rounded(skin.radius.md_dip)
            .when(show_shell, |el| el.bg(well.bg))
            .border(skin.radius.border_width_dip, border_color);
        if self.full_width {
            root = root.flex_1();
        } else {
            root = root.w(self.width_dip).shrink_0();
        }
        if !self.disabled {
            root = root.hit_id(self.id);
        }
        if !self.label.is_empty() {
            root = root.child(
                text(self.label)
                    .text_role(TextSize::PopoverCaption)
                    .weight(FontWeight::Regular)
                    .color(skin.colors.muted_foreground)
                    .shrink_0(),
            );
        }
        root.child(track_visual).child(
            div()
                .flex_row()
                .items_center()
                .justify_end()
                .min_w(SLIDER_READOUT_MIN_WIDTH_DIP)
                .shrink_0()
                .child(
                    text(self.value_text)
                        .text_role(TextSize::PopoverCaption)
                        .weight(if active {
                            FontWeight::Bold
                        } else {
                            FontWeight::Medium
                        })
                        .mono()
                        .color(value_color),
                ),
        )
    }
}

/// 紧凑分区短标签（`PopoverCaption` + `Medium`）。
pub fn group_label<Id>(label: &str, skin: &Skin) -> Element<Id> {
    text(label)
        .text_role(TextSize::PopoverCaption)
        .weight(FontWeight::Medium)
        .color(skin.colors.muted_foreground)
        .shrink_0()
}

/// 浮卡幽灵动作按钮（常态透明，悬停现柔光中性槽；用于「更多…」「恢复默认」）。
pub fn ghost_action_button<Id>(
    label: &str,
    id: Id,
    hovered: bool,
    pressed: bool,
    skin: &Skin,
) -> Element<Id> {
    let colors = skin.toolbar_ghost_button_colors(hovered, pressed);
    div()
        .flex_row()
        .h(TOOLBAR_CONTROL_HEIGHT_DIP)
        .px(skin.spacing.sm_dip)
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .when(hovered || pressed || skin.high_contrast, |el| {
            el.bg(colors.bg)
        })
        .when(skin.high_contrast, |el| {
            el.border(skin.radius.border_width_dip, colors.border)
        })
        .shrink_0()
        .hit_id(id)
        .child(
            text(label)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Medium)
                .color(colors.fg),
        )
}

/// 次要文本动作按钮（兼容旧调用，复用 `ghost_action_button`）。
pub fn subtle_button<Id>(
    label: &str,
    id: Id,
    hovered: bool,
    pressed: bool,
    skin: &Skin,
) -> Element<Id> {
    ghost_action_button(label, id, hovered, pressed, skin)
}

/// 强调色主确认动作按钮（如「完成」）。
pub fn primary_action_button<Id>(
    label: &str,
    id: Id,
    hovered: bool,
    pressed: bool,
    skin: &Skin,
) -> Element<Id> {
    let colors = skin.toolbar_primary_action_colors(hovered, pressed);
    div()
        .flex_row()
        .h(TOOLBAR_CONTROL_HEIGHT_DIP)
        .px(TOOLBAR_CHIP_PADDING_X_DIP + 1.0)
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .when(skin.high_contrast, |el| {
            el.border(skin.radius.border_width_dip, colors.border)
        })
        .bg(colors.bg)
        .shrink_0()
        .hit_id(id)
        .child(
            text(label)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Semibold)
                .color(colors.fg),
        )
}

/// 整齐表单主行：左侧固定宽（`64 DIP`）完整中文标签 + 右侧对齐控件容器。
pub fn form_row<Id>(label: &str, control: Element<Id>, skin: &Skin) -> Element<Id> {
    div()
        .flex_row()
        .items_center()
        .w_full()
        .min_h(30.0)
        .gap(10.0)
        .child(
            div()
                .flex_row()
                .items_center()
                .w(FORM_LABEL_WIDTH_DIP)
                .shrink_0()
                .child(
                    text(label)
                        .text_role(TextSize::PopoverCaption)
                        .weight(FontWeight::Medium)
                        .color(skin.colors.muted_foreground),
                ),
        )
        .child(div().flex_row().items_center().flex_1().child(control))
}

/// 条件子面板内部子行：左侧固定宽（`54 DIP`）标签 + 右侧对齐控件容器。
pub fn form_sub_row<Id>(label: &str, control: Element<Id>, skin: &Skin) -> Element<Id> {
    div()
        .flex_row()
        .items_center()
        .w_full()
        .min_h(28.0)
        .gap(8.0)
        .child(
            div()
                .flex_row()
                .items_center()
                .w(FORM_SUB_LABEL_WIDTH_DIP)
                .shrink_0()
                .child(
                    text(label)
                        .text_role(TextSize::PopoverCaption)
                        .weight(FontWeight::Medium)
                        .color(skin.colors.muted_foreground),
                ),
        )
        .child(div().flex_row().items_center().flex_1().child(control))
}

/// 条件子项缩进柔和子面板（左缩进 `74 DIP` 对齐父行控件列，融入毛玻璃）。
pub fn form_sub_panel<Id>(rows: Vec<Element<Id>>, skin: &Skin) -> Element<Id> {
    let (bg, border) = skin.toolbar_sub_panel_colors();
    let mut panel = div()
        .flex_col()
        .ml(FORM_SUB_PANEL_INDENT_DIP)
        .px(skin.spacing.sm_dip)
        .py(6.0)
        .gap(6.0)
        .rounded(skin.radius.md_dip)
        .bg(bg)
        .border(skin.radius.border_width_dip, border);
    for row in rows {
        panel = panel.child(row);
    }
    panel
}

/// 工具条竖分隔线。
pub fn toolbar_v_divider<Id>(skin: &Skin) -> Element<Id> {
    div()
        .h(TOOLBAR_CONTROL_HEIGHT_DIP - skin.spacing.xs_dip)
        .px(skin.spacing.xxs_dip)
        .py(skin.spacing.xxs_dip)
        .shrink_0()
        .child(v_divider(skin))
}

#[cfg(test)]
mod tests {
    use af_skin::{ACCENT_SWATCH_HEXES, BuiltinSkinId};

    use super::*;
    use crate::ui::{ColorSwatchRow, CycleSelector, LayoutBounds};

    #[test]
    fn compact_slider_math_maps_x_and_wheel_steps_cleanly() {
        let narrow = Rect::new(10.0, 0.0, 80.0, 28.0);
        assert_eq!(
            CompactSlider::<u8>::value_from_x(narrow, 10.0, 10, 100, 5),
            10
        );
        assert_eq!(
            CompactSlider::<u8>::value_from_x(narrow, 90.0, 10, 100, 5),
            100
        );
        assert_eq!(
            CompactSlider::<u8>::value_from_x(narrow, 50.0, 10, 100, 5),
            55
        );
        let wide = Rect::new(0.0, 0.0, 272.0, 28.0);
        assert_eq!(CompactSlider::<u8>::value_from_x(wide, 8.0, 0, 100, 5), 0);
        assert_eq!(
            CompactSlider::<u8>::value_from_x(wide, 208.0, 0, 100, 5),
            100
        );
        assert_eq!(
            CompactSlider::<u8>::value_from_x(wide, 108.0, 0, 100, 5),
            50
        );
        assert_eq!(CompactSlider::<u8>::step_value(50, 2, 10, 100, 5), 60);
        assert_eq!(CompactSlider::<u8>::step_value(12, -5, 10, 100, 5), 10);
        assert_eq!(CompactSlider::<u8>::step_value(98, 3, 10, 100, 5), 100);
    }

    #[test]
    fn cycle_selector_wraps_in_both_directions() {
        assert_eq!(CycleSelector::<u8>::step_index(0, 9, -1), 8);
        assert_eq!(CycleSelector::<u8>::step_index(8, 9, 1), 0);
        assert_eq!(CycleSelector::<u8>::step_index(3, 9, 2), 5);
        assert_eq!(CycleSelector::<u8>::step_index(0, 0, 1), 0);
    }

    #[test]
    fn shared_micro_widgets_layout_cleanly_without_overlap() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();

        let mut swatches = ColorSwatchRow::new();
        for (i, hex) in ACCENT_SWATCH_HEXES.iter().take(6).enumerate() {
            swatches = swatches.swatch_hex(hex, 100 + i, i == 1, false, &skin);
        }

        let tree = div()
            .flex_row()
            .items_center()
            .gap(skin.spacing.xs_dip)
            .child(ToggleChip::new("跑马灯", 1usize).active(true).build(&skin))
            .child(
                SegmentedGroup::new()
                    .label("对齐")
                    .item("左", 2, true, false, false)
                    .item("中", 3, false, false, false)
                    .item("右", 4, false, false, false)
                    .build(&skin),
            )
            .child(
                CompactSlider::new(5, "柱数", "22", 22, 9, 32)
                    .pulse(0.8)
                    .build(&skin),
            )
            .child(
                CycleSelector::new("经典柱状", 6, 7, 8)
                    .prefix("样式")
                    .build(&skin),
            )
            .child(swatches.build(&skin));

        let scene = tree.layout(&mut fonts, &skin, LayoutBounds::auto());
        let entries = scene.hit_map().entries();
        assert_eq!(entries.len(), 1 + 3 + 1 + 3 + 6);
        for (i, (id_a, a)) in entries.iter().enumerate() {
            assert!(a.w > 0.0 && a.h > 0.0, "zero-sized hit {id_a}");
            for (id_b, b) in &entries[i + 1..] {
                let ox = a.x < b.x + b.w && a.x + a.w > b.x;
                let oy = a.y < b.y + b.h && a.y + a.h > b.y;
                assert!(!(ox && oy), "overlap between {id_a} and {id_b}");
            }
        }
    }
}
