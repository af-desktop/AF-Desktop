//! 紧凑循环选择器与预设色点条（`af-widgets::ui` 共享选择器积木，零弹出子窗遮挡）。

use af_render::{Color, Frame, Paint, Rect, Shape};
use af_skin::{FontWeight, Skin, TextSize, parse_hex_rgba};

use super::{Element, TOOLBAR_CONTROL_HEIGHT_DIP, custom, div, text};
use crate::{blend_rgb, with_alpha};

const SWATCH_BUTTON_DIP: f32 = 16.0;
const SWATCH_DOT_DIP: f32 = 12.0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CyclePart {
    Prev,
    Body,
    Next,
}

/// `◀ 当前项 ▶` 紧凑循环选择器：专用于 5 项以上长枚举，支持点击左右箭头/主体循环与悬停滚轮切换，零弹出子窗遮挡。
#[derive(Clone, Copy, Debug)]
pub struct CycleSelector<'a, Id> {
    prefix: Option<&'a str>,
    current: &'a str,
    prev_id: Id,
    body_id: Id,
    next_id: Id,
    hovered_part: Option<CyclePart>,
    pressed_part: Option<CyclePart>,
    disabled: bool,
    pulse: f32,
    min_value_width_dip: Option<f32>,
}

impl<'a, Id> CycleSelector<'a, Id> {
    pub const fn new(current: &'a str, prev_id: Id, body_id: Id, next_id: Id) -> Self {
        Self {
            prefix: None,
            current,
            prev_id,
            body_id,
            next_id,
            hovered_part: None,
            pressed_part: None,
            disabled: false,
            pulse: 0.0,
            min_value_width_dip: None,
        }
    }

    pub const fn prefix(mut self, prefix: &'a str) -> Self {
        self.prefix = Some(prefix);
        self
    }

    pub const fn hovered(mut self, part: Option<CyclePart>) -> Self {
        self.hovered_part = part;
        self
    }

    pub const fn pressed(mut self, part: Option<CyclePart>) -> Self {
        self.pressed_part = part;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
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

    pub const fn min_value_width_dip(mut self, width_dip: f32) -> Self {
        self.min_value_width_dip = Some(width_dip);
        self
    }

    /// 按带符号步数对长度 `len` 的枚举列表做循环索引偏移。
    pub const fn step_index(current: usize, len: usize, delta: i32) -> usize {
        if len == 0 {
            return 0;
        }
        let len_i = len as isize;
        let next = ((current as isize + delta as isize) % len_i + len_i) % len_i;
        next as usize
    }

    pub fn build(self, skin: &Skin) -> Element<Id> {
        let any_hover = self.hovered_part.is_some();
        let any_press = self.pressed_part.is_some();
        let colors = skin.toolbar_chip_colors(false, self.disabled, any_hover, any_press);
        let border_color = if self.pulse > 0.15 {
            skin.colors.ring
        } else if any_hover {
            colors.border
        } else {
            skin.subtle_border()
        };

        let arrow_btn = |glyph: &'static str, id: Id, part: CyclePart| {
            let hovered = self.hovered_part == Some(part) && !self.disabled;
            let pressed = self.pressed_part == Some(part) && !self.disabled;
            let bg = if pressed {
                Some(skin.selected_row_fill(true))
            } else if hovered {
                Some(skin.hover_row_fill())
            } else {
                None
            };
            let fg = if self.disabled {
                colors.fg
            } else if hovered || pressed {
                skin.colors.primary
            } else {
                skin.colors.muted_foreground
            };
            let mut el = div()
                .flex_row()
                .items_center()
                .justify_center()
                .w(16.0)
                .h(TOOLBAR_CONTROL_HEIGHT_DIP - 2.0)
                .rounded(skin.radius.sm_dip)
                .when_some(bg, |d, c| d.bg(c))
                .shrink_0();
            if !self.disabled {
                el = el.hit_id(id);
            }
            el.child(
                text(glyph)
                    .text_role(TextSize::PopoverCaption)
                    .weight(FontWeight::Medium)
                    .color(fg),
            )
        };

        let value_fg = if self.disabled {
            colors.fg
        } else if self.pulse > 0.01 {
            blend_rgb(skin.colors.foreground, skin.colors.primary, self.pulse)
        } else {
            colors.fg
        };

        let mut body = div()
            .flex_row()
            .items_center()
            .justify_center()
            .h(TOOLBAR_CONTROL_HEIGHT_DIP - 2.0)
            .px(skin.spacing.xs_dip)
            .gap(skin.spacing.xs_dip)
            .when_some(self.min_value_width_dip, |d, w| d.min_w(w))
            .shrink_0();
        if !self.disabled {
            body = body.hit_id(self.body_id);
        }
        if let Some(prefix) = self.prefix {
            body = body.child(
                text(prefix)
                    .text_role(TextSize::PopoverCaption)
                    .weight(FontWeight::Regular)
                    .color(skin.colors.muted_foreground),
            );
        }
        body = body.child(
            text(self.current)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Medium)
                .color(value_fg),
        );

        div()
            .flex_row()
            .items_center()
            .h(TOOLBAR_CONTROL_HEIGHT_DIP)
            .px(1.0)
            .rounded(skin.radius.md_dip)
            .bg(colors.bg)
            .border(skin.radius.border_width_dip, border_color)
            .shrink_0()
            .child(arrow_btn("◀", self.prev_id, CyclePart::Prev))
            .child(body)
            .child(arrow_btn("▶", self.next_id, CyclePart::Next))
    }
}

/// 6～8 枚轻量预设色点条，一点即换色（用于自定义强调色与歌词高亮色）。
pub struct ColorSwatchRow<Id> {
    swatches: Vec<(Color, Id, bool, bool)>,
    disabled: bool,
}

impl<Id> Default for ColorSwatchRow<Id> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Id> ColorSwatchRow<Id> {
    pub const fn new() -> Self {
        Self {
            swatches: Vec::new(),
            disabled: false,
        }
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 添加一枚十六进制色值预设点；非法色值回退至皮肤强调色。
    pub fn swatch_hex(
        mut self,
        hex: &str,
        id: Id,
        selected: bool,
        hovered: bool,
        skin: &Skin,
    ) -> Self {
        let color = parse_hex_rgba(hex).unwrap_or(skin.colors.primary);
        self.swatches.push((color, id, selected, hovered));
        self
    }

    pub fn build(self, skin: &Skin) -> Element<Id> {
        let mut row = div()
            .flex_row()
            .items_center()
            .h(TOOLBAR_CONTROL_HEIGHT_DIP)
            .px(skin.spacing.xs_dip)
            .gap(skin.spacing.xxs_dip)
            .rounded(skin.radius.md_dip)
            .bg(skin.card_surface_fill())
            .border(skin.radius.border_width_dip, skin.subtle_border())
            .shrink_0();

        for (swatch_color, id, selected, hovered) in self.swatches {
            let dot_color = if self.disabled {
                with_alpha(swatch_color, 110)
            } else {
                swatch_color
            };
            let ring_color = if selected {
                Some(skin.colors.foreground)
            } else if hovered && !self.disabled {
                Some(skin.colors.ring)
            } else {
                None
            };
            let inner_border = with_alpha(skin.colors.border, if skin.is_dark { 72 } else { 54 });
            let dot = custom(move |rect: Rect, frame: &mut Frame<'_>, _skin: &Skin| {
                let cx = rect.x + rect.w * 0.5;
                let cy = rect.y + rect.h * 0.5;
                let dot_rect = Rect::new(
                    cx - SWATCH_DOT_DIP * 0.5,
                    cy - SWATCH_DOT_DIP * 0.5,
                    SWATCH_DOT_DIP,
                    SWATCH_DOT_DIP,
                );
                frame.shape(dot_rect, Shape::Ellipse, Paint::Solid(dot_color));
                frame.shape(
                    dot_rect,
                    Shape::Ring { width_dip: 1.0 },
                    Paint::Solid(inner_border),
                );
                if let Some(rc) = ring_color {
                    frame.shape(
                        Rect::new(
                            cx - SWATCH_BUTTON_DIP * 0.5 + 0.5,
                            cy - SWATCH_BUTTON_DIP * 0.5 + 0.5,
                            SWATCH_BUTTON_DIP - 1.0,
                            SWATCH_BUTTON_DIP - 1.0,
                        ),
                        Shape::Ring { width_dip: 1.5 },
                        Paint::Solid(rc),
                    );
                }
            })
            .size(SWATCH_BUTTON_DIP)
            .shrink_0();

            let mut slot = div()
                .flex_row()
                .items_center()
                .justify_center()
                .size(SWATCH_BUTTON_DIP)
                .shrink_0();
            if !self.disabled {
                slot = slot.hit_id(id);
            }
            row = row.child(slot.child(dot));
        }

        row
    }
}
