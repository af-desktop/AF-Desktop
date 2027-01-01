//! `af-widgets::ui` 共享紧凑微控件积木（同时服务任务栏内联编辑栏与后续自研设置页）。
//!
//! 全部样式严格派生自 `af-skin::Skin` Token，零裸色值/裸字号/裸字重。

use af_render::{Frame, Paint, Rect, Shape};
use af_skin::{FontWeight, Skin, TextSize};

use super::{Element, custom, div, text, v_divider};
use crate::{blend_rgb, with_alpha};

pub const TOOLBAR_CONTROL_HEIGHT_DIP: f32 = 24.0;
pub const TOOLBAR_CHIP_PADDING_X_DIP: f32 = 7.0;
pub const TOOLBAR_COMPACT_PADDING_X_DIP: f32 = 5.5;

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
                    FontWeight::Medium
                } else {
                    FontWeight::Regular
                })
                .color(colors.fg),
        )
    }
}

/// 分段单选组：用柔和容器将互斥单选项归组，选中段高亮突出。
pub struct SegmentedGroup<'a, Id> {
    label: Option<&'a str>,
    items: Vec<(&'a str, Id, bool, bool, bool)>,
    disabled: bool,
    height_dip: f32,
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
            height_dip: TOOLBAR_CONTROL_HEIGHT_DIP,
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
        let inner_h = (self.height_dip - skin.spacing.xxs_dip * 2.0).max(16.0);
        let mut tray = div()
            .flex_row()
            .items_center()
            .h(self.height_dip)
            .p(skin.spacing.xxs_dip)
            .gap(skin.spacing.xxs_dip)
            .rounded(skin.radius.md_dip)
            .bg(skin.card_surface_fill())
            .border(skin.radius.border_width_dip, skin.subtle_border())
            .shrink_0();

        for (label, id, active, hovered, pressed) in self.items {
            let colors = skin.toolbar_chip_colors(active, self.disabled, hovered, pressed);
            let bg = if active || hovered || pressed || skin.high_contrast {
                Some(colors.bg)
            } else {
                None
            };
            let border = (active || skin.high_contrast)
                .then_some((skin.radius.border_width_dip, colors.border));
            let mut seg = div()
                .flex_row()
                .h(inner_h)
                .px(TOOLBAR_COMPACT_PADDING_X_DIP)
                .items_center()
                .justify_center()
                .rounded(skin.radius.sm_dip)
                .when_some(bg, |el, c| el.bg(c))
                .when_some(border, |el, (w, c)| el.border(w, c))
                .shrink_0();
            if !self.disabled {
                seg = seg.hit_id(id);
            }
            seg = seg.child(
                text(label)
                    .text_role(TextSize::PopoverCaption)
                    .weight(if active {
                        FontWeight::Medium
                    } else {
                        FontWeight::Regular
                    })
                    .color(colors.fg),
            );
            tray = tray.child(seg);
        }

        if let Some(prefix) = self.label {
            div()
                .flex_row()
                .items_center()
                .gap(skin.spacing.xs_dip)
                .shrink_0()
                .child(group_label(prefix, skin))
                .child(tray)
        } else {
            tray
        }
    }
}

/// 紧凑滑块（整枚胶囊即滑动轨道：支持点击/拖动连续跟踪、悬停滚轮微调、改值瞬间强调色脉冲高亮）。
#[derive(Clone, Debug)]
pub struct CompactSlider<'a, Id> {
    id: Id,
    label: &'a str,
    value_text: String,
    ratio: f32,
    width_dip: f32,
    height_dip: f32,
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
            width_dip: 86.0,
            height_dip: TOOLBAR_CONTROL_HEIGHT_DIP,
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

    /// 将指针 X 坐标（DIP）映射为归一化比例 `0.0..=1.0`。
    pub fn ratio_from_x(rect: Rect, x_dip: f32) -> f32 {
        let inset = 4.0f32.min(rect.w * 0.2);
        let len = (rect.w - inset * 2.0).max(1.0);
        let r = (x_dip - (rect.x + inset)) / len;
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
        let chip_colors =
            skin.toolbar_chip_colors(false, self.disabled, self.hovered, self.dragging);
        let radius = skin.radius.md_dip;
        let border_color = if self.dragging || self.pulse > 0.15 {
            skin.colors.ring
        } else if self.hovered {
            chip_colors.border
        } else {
            skin.subtle_border()
        };

        let fill_alpha = if skin.high_contrast {
            if self.disabled { 80 } else { 150 }
        } else if self.dragging {
            if skin.is_dark { 96 } else { 72 }
        } else if self.pulse > 0.02 {
            let base = if skin.is_dark { 66.0 } else { 48.0 };
            (base + self.pulse * 36.0).round().clamp(0.0, 255.0) as u8
        } else if self.hovered {
            if skin.is_dark { 78 } else { 56 }
        } else if skin.is_dark {
            58
        } else {
            42
        };
        let fill_color = with_alpha(skin.colors.primary, fill_alpha);
        let bar_track_color = if skin.high_contrast {
            skin.colors.progress_track
        } else {
            with_alpha(
                skin.colors.progress_track,
                if skin.is_dark { 96 } else { 72 },
            )
        };
        let bar_fill_color = if self.disabled {
            skin.colors.muted_foreground
        } else {
            skin.colors.primary
        };
        let thumb_color = if skin.high_contrast {
            skin.colors.foreground
        } else {
            skin.colors.primary
        };
        let label_color = if self.disabled {
            chip_colors.fg
        } else {
            skin.colors.muted_foreground
        };
        let value_color = if self.disabled {
            chip_colors.fg
        } else if self.dragging {
            skin.colors.primary
        } else if self.pulse > 0.01 {
            blend_rgb(skin.colors.foreground, skin.colors.primary, self.pulse)
        } else {
            skin.colors.foreground
        };
        let bg_color = chip_colors.bg;
        let bar_h = 2.0f32;
        let thumb_d = if self.dragging || self.hovered {
            6.0
        } else {
            5.0
        };
        let ratio = self.ratio;

        let value_bg = (self.pulse > 0.08 && !self.disabled).then(|| {
            let alpha = (self.pulse * if skin.is_dark { 84.0 } else { 64.0 })
                .round()
                .clamp(0.0, 255.0) as u8;
            with_alpha(skin.colors.primary, alpha)
        });

        let track_h = 4.0f32;
        let bar_visual = custom(move |rect: Rect, frame: &mut Frame<'_>, _skin: &Skin| {
            let inset = 2.5f32;
            let track_w = (rect.w - inset * 2.0).max(1.0);
            let track_y = rect.y + (rect.h - bar_h) * 0.5;
            frame.quad(
                Rect::new(rect.x + inset, track_y, track_w, bar_h),
                bar_h * 0.5,
                Paint::Solid(bar_track_color),
            );
            let active_w = track_w * ratio;
            if active_w > 0.5 {
                frame.quad(
                    Rect::new(rect.x + inset, track_y, active_w, bar_h),
                    bar_h * 0.5,
                    Paint::Solid(bar_fill_color),
                );
            }
            let cx = rect.x + inset + active_w;
            let cy = track_y + bar_h * 0.5;
            frame.shape(
                Rect::new(cx - thumb_d * 0.5, cy - thumb_d * 0.5, thumb_d, thumb_d),
                Shape::Ellipse,
                Paint::Solid(thumb_color),
            );
        })
        .w_full()
        .h(track_h)
        .shrink_0();

        let shell_bg = if self.dragging { fill_color } else { bg_color };

        let mut root = div()
            .flex_col()
            .justify_between()
            .w(self.width_dip)
            .h(self.height_dip)
            .px(TOOLBAR_COMPACT_PADDING_X_DIP)
            .pt(1.0)
            .pb(2.0)
            .rounded(radius)
            .bg(shell_bg)
            .border(skin.radius.border_width_dip, border_color)
            .shrink_0();
        if !self.disabled {
            root = root.hit_id(self.id);
        }
        root.child(
            div()
                .flex_row()
                .items_center()
                .justify_between()
                .w_full()
                .gap(skin.spacing.xxs_dip)
                .child(
                    text(self.label)
                        .text_role(TextSize::PopoverCaption)
                        .weight(FontWeight::Regular)
                        .color(label_color)
                        .shrink_0(),
                )
                .child(
                    div()
                        .flex_row()
                        .items_center()
                        .px(skin.spacing.xxs_dip)
                        .rounded(skin.radius.sm_dip)
                        .when_some(value_bg, |el, c| el.bg(c))
                        .shrink_0()
                        .child(
                            text(self.value_text)
                                .text_role(TextSize::PopoverCaption)
                                .weight(if active {
                                    FontWeight::Semibold
                                } else {
                                    FontWeight::Medium
                                })
                                .mono()
                                .color(value_color),
                        ),
                ),
        )
        .child(bar_visual)
    }
}

/// 紧凑分区短标签（`PopoverCaption` + `Medium`）。
pub fn group_label<Id>(label: &str, skin: &Skin) -> Element<Id> {
    text(label)
        .text_role(TextSize::PopoverCaption)
        .weight(FontWeight::Medium)
        .color(skin.colors.foreground)
        .shrink_0()
}

/// 次要文本动作按钮（如「恢复默认」「更多设置…」）。
pub fn subtle_button<Id>(
    label: &str,
    id: Id,
    hovered: bool,
    pressed: bool,
    skin: &Skin,
) -> Element<Id> {
    ToggleChip::new(label, id)
        .hovered(hovered)
        .pressed(pressed)
        .build(skin)
}

/// 强调色主确认动作按钮（如「完成编辑」）。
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
        .px(TOOLBAR_CHIP_PADDING_X_DIP + 2.0)
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .border(skin.radius.border_width_dip, colors.border)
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
        let rect = Rect::new(10.0, 0.0, 100.0, 24.0);
        assert_eq!(
            CompactSlider::<u8>::value_from_x(rect, 10.0, 10, 100, 5),
            10
        );
        assert_eq!(
            CompactSlider::<u8>::value_from_x(rect, 110.0, 10, 100, 5),
            100
        );
        assert_eq!(
            CompactSlider::<u8>::value_from_x(rect, 60.0, 10, 100, 5),
            55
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
