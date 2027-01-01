//! 紧凑循环选择器与预设色点条（`af-widgets::ui` 共享选择器积木，零弹出子窗遮挡、纯单色矢量箭头）。

use std::sync::OnceLock;

use af_render::{Color, Frame, LineCap, LineJoin, Mesh, Paint, Path, Rect, Shape, StrokeOptions};
use af_skin::{FontWeight, Skin, TextSize, parse_hex_rgba};

use super::{Element, TOOLBAR_ROW_CONTROL_HEIGHT_DIP, custom, div, text};
use crate::{blend_rgb, with_alpha};

const SWATCH_BUTTON_DIP: f32 = 22.0;
const SWATCH_DOT_DIP: f32 = 16.0;
const CHEVRON_BOX_DIP: f32 = 12.0;
const CHEVRON_BTN_DIP: f32 = 22.0;

fn build_chevron_mesh(left: bool) -> Mesh {
    let mut b = Path::builder();
    if left {
        b.begin([7.5, 2.5].into());
        b.line_to([4.0, 6.0].into());
        b.line_to([7.5, 9.5].into());
    } else {
        b.begin([4.5, 2.5].into());
        b.line_to([8.0, 6.0].into());
        b.line_to([4.5, 9.5].into());
    }
    b.end(false);
    let opts = StrokeOptions::default()
        .with_line_width(1.5)
        .with_line_cap(LineCap::Round)
        .with_line_join(LineJoin::Round);
    Mesh::stroke(&b.build(), &opts).expect("chevron vector stroke mesh")
}

fn chevron_mesh(left: bool) -> &'static Mesh {
    static LEFT: OnceLock<Mesh> = OnceLock::new();
    static RIGHT: OnceLock<Mesh> = OnceLock::new();
    if left {
        LEFT.get_or_init(|| build_chevron_mesh(true))
    } else {
        RIGHT.get_or_init(|| build_chevron_mesh(false))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CyclePart {
    Prev,
    Body,
    Next,
}

/// 纯单色细线矢量 `< 当前项 >` 循环选择器：专用于长枚举，支持点击左右箭头/主体循环与悬停滚轮切换。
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
    full_width: bool,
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
            full_width: false,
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

    pub const fn full_width(mut self, full: bool) -> Self {
        self.full_width = full;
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
        let well = if self.disabled {
            skin.toolbar_chip_colors(false, true, false, false)
        } else {
            skin.toolbar_well_colors(any_hover, any_press)
        };
        let border_color = if self.pulse > 0.15 || (any_hover && !self.disabled) {
            skin.colors.primary
        } else {
            well.border
        };

        let arrow_btn = |is_left: bool, id: Id, part: CyclePart| {
            let hovered = self.hovered_part == Some(part) && !self.disabled;
            let pressed = self.pressed_part == Some(part) && !self.disabled;
            let btn_well = skin.toolbar_well_colors(hovered, pressed);
            let bg = (hovered || pressed).then_some(btn_well.bg);
            let fg = if self.disabled {
                well.fg
            } else if hovered || pressed {
                skin.colors.foreground
            } else {
                skin.colors.muted_foreground
            };
            let chevron = custom(move |rect: Rect, frame: &mut Frame<'_>, _skin: &Skin| {
                let ox = rect.x + (rect.w - CHEVRON_BOX_DIP) * 0.5;
                let oy = rect.y + (rect.h - CHEVRON_BOX_DIP) * 0.5;
                frame.mesh(chevron_mesh(is_left), [ox, oy], fg);
            })
            .size(CHEVRON_BOX_DIP)
            .shrink_0();
            let mut el = div()
                .flex_row()
                .items_center()
                .justify_center()
                .size(CHEVRON_BTN_DIP)
                .rounded(skin.radius.sm_dip)
                .when_some(bg, |d, c| d.bg(c))
                .shrink_0();
            if !self.disabled {
                el = el.hit_id(id);
            }
            el.child(chevron)
        };

        let value_fg = if self.disabled {
            well.fg
        } else if self.pulse > 0.01 {
            blend_rgb(skin.colors.foreground, skin.colors.primary, self.pulse)
        } else {
            skin.colors.foreground
        };

        let mut body = div()
            .flex_row()
            .items_center()
            .justify_center()
            .h(TOOLBAR_ROW_CONTROL_HEIGHT_DIP - 4.0)
            .px(skin.spacing.xs_dip)
            .gap(skin.spacing.xs_dip)
            .when_some(self.min_value_width_dip, |d, w| d.min_w(w));
        if self.full_width {
            body = body.flex_1();
        } else {
            body = body.shrink_0();
        }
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
                .weight(if self.pulse > 0.05 {
                    FontWeight::Semibold
                } else {
                    FontWeight::Medium
                })
                .color(value_fg),
        );

        let mut pill = div()
            .flex_row()
            .items_center()
            .justify_between()
            .h(TOOLBAR_ROW_CONTROL_HEIGHT_DIP)
            .px(3.0)
            .gap(skin.spacing.xs_dip)
            .rounded(skin.radius.md_dip)
            .bg(well.bg)
            .border(skin.radius.border_width_dip, border_color);
        if self.full_width {
            pill = pill.flex_1();
        } else {
            pill = pill.shrink_0();
        }
        pill.child(arrow_btn(true, self.prev_id, CyclePart::Prev))
            .child(body)
            .child(arrow_btn(false, self.next_id, CyclePart::Next))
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
            .h(SWATCH_BUTTON_DIP + 4.0)
            .gap(6.0)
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
                        Shape::Ring { width_dip: 2.0 },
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
