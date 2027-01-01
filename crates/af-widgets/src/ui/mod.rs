//! 轻量 `taffy` Flexbox 单帧声明式 UI 层（无状态、无 `'a` 生命周期、无 `Rc<RefCell>`）。
//!
//! 典型用法：`div()` / `text()` / `icon()` / `custom()` 链式拼树 → `layout(fonts, skin, bounds)`
//! 一次求解同时产出 `LayoutScene` 绘制指令与 `HitMap<Id>` 命中矩形表。

pub mod controls;
pub mod examples;
pub mod interaction;
mod layout;
pub mod selectors;

pub use controls::{
    CompactSlider, FORM_LABEL_WIDTH_DIP, FORM_SUB_LABEL_WIDTH_DIP, FORM_SUB_PANEL_INDENT_DIP,
    SegmentedGroup, TOOLBAR_CHIP_PADDING_X_DIP, TOOLBAR_COMPACT_PADDING_X_DIP,
    TOOLBAR_CONTROL_HEIGHT_DIP, TOOLBAR_ROW_CONTROL_HEIGHT_DIP, ToggleChip, form_row,
    form_sub_panel, form_sub_row, ghost_action_button, group_label, primary_action_button,
    subtle_button, toolbar_v_divider,
};
pub use interaction::{
    DEFAULT_UI_DEBOUNCE, DebouncedCommit, VALUE_PULSE_DURATION, ValuePulse, WHEEL_NOTCH,
    WheelAccumulator, wheel_notches_immediate,
};
pub use layout::{HitEvent, HitMap, LayoutBounds, LayoutScene, PointerInput};
pub use selectors::{ColorSwatchRow, CyclePart, CycleSelector};

use af_render::{Color, Frame, Image, Rect, TextAlign};
use af_skin::{FontWeight, Skin, TextSize};
use taffy::prelude::*;

/// 自定义绘制叶节点接口（支持传捕获状态的闭包或结构体，无外部生命周期）。
pub trait CustomDraw {
    fn paint<'a>(&'a self, rect: Rect, frame: &mut Frame<'a>, skin: &'a Skin);
}

impl<F> CustomDraw for F
where
    F: for<'a, 'b, 'c> Fn(Rect, &'b mut Frame<'a>, &'c Skin),
{
    fn paint<'a>(&'a self, rect: Rect, frame: &mut Frame<'a>, skin: &'a Skin) {
        self(rect, frame, skin);
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum TextSizeSpec {
    Role(TextSize),
    Dip(f32),
}

impl TextSizeSpec {
    pub(crate) fn resolve(self, skin: &Skin) -> f32 {
        match self {
            Self::Role(role) => skin.typography.size_dip(role),
            Self::Dip(dip) => dip.max(1.0),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TextProps {
    pub content: String,
    pub size: TextSizeSpec,
    pub weight: FontWeight,
    pub color: Option<Color>,
    pub mono: bool,
    pub align: TextAlign,
    pub line_height_dip: Option<f32>,
    pub wrap: bool,
    pub max_lines: Option<usize>,
}

impl TextProps {
    fn new(content: String) -> Self {
        Self {
            content,
            size: TextSizeSpec::Role(TextSize::CardBody),
            weight: FontWeight::Regular,
            color: None,
            mono: false,
            align: TextAlign::Left,
            line_height_dip: None,
            wrap: false,
            max_lines: None,
        }
    }
}

pub(crate) enum ElementKind {
    Box,
    Text(TextProps),
    Icon { image: Image, size_dip: f32 },
    Image(Image),
    Custom(Box<dyn CustomDraw>),
}

#[derive(Clone, Debug)]
pub(crate) struct NodeStyle {
    pub taffy: Style,
    has_explicit_min_w: bool,
    has_explicit_min_h: bool,
    pub bg: Option<Color>,
    pub radius_dip: Option<f32>,
    pub pill: bool,
    pub border: Option<(f32, Color)>,
    pub opacity: f32,
    pub overflow_hidden: bool,
}

impl Default for NodeStyle {
    fn default() -> Self {
        Self {
            taffy: Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                box_sizing: BoxSizing::BorderBox,
                ..Style::default()
            },
            has_explicit_min_w: false,
            has_explicit_min_h: false,
            bg: None,
            radius_dip: None,
            pill: false,
            border: None,
            opacity: 1.0,
            overflow_hidden: false,
        }
    }
}

/// 单帧拥有型声明式 UI 节点。
pub struct Element<Id = ()> {
    pub(crate) style: NodeStyle,
    pub(crate) kind: ElementKind,
    pub(crate) hit_id: Option<Id>,
    pub(crate) children: Vec<Element<Id>>,
}

impl<Id> Element<Id> {
    fn new(kind: ElementKind) -> Self {
        Self {
            style: NodeStyle::default(),
            kind,
            hit_id: None,
            children: Vec::new(),
        }
    }

    // --- Flex 与尺寸布局 ---

    pub fn flex_row(mut self) -> Self {
        self.style.taffy.flex_direction = FlexDirection::Row;
        self
    }

    pub fn flex_col(mut self) -> Self {
        self.style.taffy.flex_direction = FlexDirection::Column;
        self
    }

    pub fn flex_wrap(mut self) -> Self {
        self.style.taffy.flex_wrap = FlexWrap::Wrap;
        self
    }

    /// 等价于 CSS `flex: 1 1 0%`；未显式指定 `min_w`/`min_h` 时补 `0` 避免长文本撑爆容器。
    pub fn flex_1(mut self) -> Self {
        self.style.taffy.flex_grow = 1.0;
        self.style.taffy.flex_shrink = 1.0;
        self.style.taffy.flex_basis = length(0.0);
        if !self.style.has_explicit_min_w {
            self.style.taffy.min_size.width = length(0.0);
        }
        if !self.style.has_explicit_min_h {
            self.style.taffy.min_size.height = length(0.0);
        }
        self
    }

    pub fn flex_grow(mut self, grow: f32) -> Self {
        self.style.taffy.flex_grow = sanitize_non_neg(grow);
        self
    }

    pub fn flex_shrink(mut self, shrink: f32) -> Self {
        self.style.taffy.flex_shrink = sanitize_non_neg(shrink);
        self
    }

    pub fn flex_none(mut self) -> Self {
        self.style.taffy.flex_grow = 0.0;
        self.style.taffy.flex_shrink = 0.0;
        self
    }

    pub fn shrink_0(mut self) -> Self {
        self.style.taffy.flex_shrink = 0.0;
        self
    }

    pub fn gap(mut self, dip: f32) -> Self {
        let g = length(sanitize_non_neg(dip));
        self.style.taffy.gap = Size {
            width: g,
            height: g,
        };
        self
    }

    pub fn gap_x(mut self, dip: f32) -> Self {
        self.style.taffy.gap.width = length(sanitize_non_neg(dip));
        self
    }

    pub fn gap_y(mut self, dip: f32) -> Self {
        self.style.taffy.gap.height = length(sanitize_non_neg(dip));
        self
    }

    pub fn p(mut self, dip: f32) -> Self {
        let v = length(sanitize_non_neg(dip));
        self.style.taffy.padding = taffy::Rect {
            left: v,
            right: v,
            top: v,
            bottom: v,
        };
        self
    }

    pub fn px(mut self, dip: f32) -> Self {
        let v = length(sanitize_non_neg(dip));
        self.style.taffy.padding.left = v;
        self.style.taffy.padding.right = v;
        self
    }

    pub fn py(mut self, dip: f32) -> Self {
        let v = length(sanitize_non_neg(dip));
        self.style.taffy.padding.top = v;
        self.style.taffy.padding.bottom = v;
        self
    }

    pub fn pt(mut self, dip: f32) -> Self {
        self.style.taffy.padding.top = length(sanitize_non_neg(dip));
        self
    }

    pub fn pr(mut self, dip: f32) -> Self {
        self.style.taffy.padding.right = length(sanitize_non_neg(dip));
        self
    }

    pub fn pb(mut self, dip: f32) -> Self {
        self.style.taffy.padding.bottom = length(sanitize_non_neg(dip));
        self
    }

    pub fn pl(mut self, dip: f32) -> Self {
        self.style.taffy.padding.left = length(sanitize_non_neg(dip));
        self
    }

    pub fn m(mut self, dip: f32) -> Self {
        let v = length(sanitize_finite(dip));
        self.style.taffy.margin = taffy::Rect {
            left: v,
            right: v,
            top: v,
            bottom: v,
        };
        self
    }

    pub fn mx(mut self, dip: f32) -> Self {
        let v = length(sanitize_finite(dip));
        self.style.taffy.margin.left = v;
        self.style.taffy.margin.right = v;
        self
    }

    pub fn my(mut self, dip: f32) -> Self {
        let v = length(sanitize_finite(dip));
        self.style.taffy.margin.top = v;
        self.style.taffy.margin.bottom = v;
        self
    }

    pub fn mt(mut self, dip: f32) -> Self {
        self.style.taffy.margin.top = length(sanitize_finite(dip));
        self
    }

    pub fn mr(mut self, dip: f32) -> Self {
        self.style.taffy.margin.right = length(sanitize_finite(dip));
        self
    }

    pub fn mb(mut self, dip: f32) -> Self {
        self.style.taffy.margin.bottom = length(sanitize_finite(dip));
        self
    }

    pub fn ml(mut self, dip: f32) -> Self {
        self.style.taffy.margin.left = length(sanitize_finite(dip));
        self
    }

    pub fn w(mut self, dip: f32) -> Self {
        self.style.taffy.size.width = length(sanitize_non_neg(dip));
        self
    }

    pub fn h(mut self, dip: f32) -> Self {
        self.style.taffy.size.height = length(sanitize_non_neg(dip));
        self
    }

    pub fn size(mut self, dip: f32) -> Self {
        let v = length(sanitize_non_neg(dip));
        self.style.taffy.size = Size {
            width: v,
            height: v,
        };
        self
    }

    pub fn size_wh(mut self, w_dip: f32, h_dip: f32) -> Self {
        self.style.taffy.size = Size {
            width: length(sanitize_non_neg(w_dip)),
            height: length(sanitize_non_neg(h_dip)),
        };
        self
    }

    pub fn w_full(mut self) -> Self {
        self.style.taffy.size.width = percent(1.0);
        self
    }

    pub fn h_full(mut self) -> Self {
        self.style.taffy.size.height = percent(1.0);
        self
    }

    pub fn w_auto(mut self) -> Self {
        self.style.taffy.size.width = auto();
        self
    }

    pub fn h_auto(mut self) -> Self {
        self.style.taffy.size.height = auto();
        self
    }

    pub fn min_w(mut self, dip: f32) -> Self {
        self.style.taffy.min_size.width = length(sanitize_non_neg(dip));
        self.style.has_explicit_min_w = true;
        self
    }

    pub fn min_h(mut self, dip: f32) -> Self {
        self.style.taffy.min_size.height = length(sanitize_non_neg(dip));
        self.style.has_explicit_min_h = true;
        self
    }

    pub fn max_w(mut self, dip: f32) -> Self {
        self.style.taffy.max_size.width = length(sanitize_non_neg(dip));
        self
    }

    pub fn max_h(mut self, dip: f32) -> Self {
        self.style.taffy.max_size.height = length(sanitize_non_neg(dip));
        self
    }

    pub fn items_start(mut self) -> Self {
        self.style.taffy.align_items = AlignItems::FLEX_START;
        self
    }

    pub fn items_center(mut self) -> Self {
        self.style.taffy.align_items = AlignItems::CENTER;
        self
    }

    pub fn items_end(mut self) -> Self {
        self.style.taffy.align_items = AlignItems::FLEX_END;
        self
    }

    pub fn items_stretch(mut self) -> Self {
        self.style.taffy.align_items = AlignItems::STRETCH;
        self
    }

    pub fn justify_start(mut self) -> Self {
        self.style.taffy.justify_content = JustifyContent::FLEX_START;
        self
    }

    pub fn justify_center(mut self) -> Self {
        self.style.taffy.justify_content = JustifyContent::CENTER;
        self
    }

    pub fn justify_end(mut self) -> Self {
        self.style.taffy.justify_content = JustifyContent::FLEX_END;
        self
    }

    pub fn justify_between(mut self) -> Self {
        self.style.taffy.justify_content = JustifyContent::SPACE_BETWEEN;
        self
    }

    pub fn justify_around(mut self) -> Self {
        self.style.taffy.justify_content = JustifyContent::SPACE_AROUND;
        self
    }

    pub fn justify_evenly(mut self) -> Self {
        self.style.taffy.justify_content = JustifyContent::SPACE_EVENLY;
        self
    }

    pub fn self_start(mut self) -> Self {
        self.style.taffy.align_self = Some(AlignSelf::FLEX_START);
        self
    }

    pub fn self_center(mut self) -> Self {
        self.style.taffy.align_self = Some(AlignSelf::CENTER);
        self
    }

    pub fn self_end(mut self) -> Self {
        self.style.taffy.align_self = Some(AlignSelf::FLEX_END);
        self
    }

    pub fn self_stretch(mut self) -> Self {
        self.style.taffy.align_self = Some(AlignSelf::STRETCH);
        self
    }

    pub fn overflow_hidden(mut self) -> Self {
        self.style.overflow_hidden = true;
        self
    }

    // --- 视觉装饰 ---

    pub fn bg(mut self, color: Color) -> Self {
        self.style.bg = Some(color);
        self
    }

    pub fn rounded(mut self, radius_dip: f32) -> Self {
        self.style.radius_dip = Some(sanitize_non_neg(radius_dip));
        self.style.pill = false;
        self
    }

    pub fn rounded_full(mut self) -> Self {
        self.style.pill = true;
        self
    }

    pub fn border(mut self, width_dip: f32, color: Color) -> Self {
        self.style.border = Some((sanitize_non_neg(width_dip), color));
        self
    }

    pub fn opacity(mut self, alpha: f32) -> Self {
        self.style.opacity = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self
    }

    // --- 文本排印 ---

    pub fn text_size(mut self, size_dip: f32) -> Self {
        if let ElementKind::Text(props) = &mut self.kind {
            props.size = TextSizeSpec::Dip(sanitize_non_neg(size_dip));
        }
        self
    }

    pub fn text_role(mut self, role: TextSize) -> Self {
        if let ElementKind::Text(props) = &mut self.kind {
            props.size = TextSizeSpec::Role(role);
        }
        self
    }

    pub fn weight(mut self, weight: FontWeight) -> Self {
        if let ElementKind::Text(props) = &mut self.kind {
            props.weight = weight;
        }
        self
    }

    pub fn color(mut self, color: Color) -> Self {
        if let ElementKind::Text(props) = &mut self.kind {
            props.color = Some(color);
        }
        self
    }

    pub fn mono(mut self) -> Self {
        if let ElementKind::Text(props) = &mut self.kind {
            props.mono = true;
        }
        self
    }

    pub fn text_align(mut self, align: TextAlign) -> Self {
        if let ElementKind::Text(props) = &mut self.kind {
            props.align = align;
        }
        self
    }

    pub fn line_height(mut self, line_height_dip: f32) -> Self {
        if let ElementKind::Text(props) = &mut self.kind {
            props.line_height_dip = Some(sanitize_non_neg(line_height_dip));
        }
        self
    }

    pub fn wrap(mut self) -> Self {
        if let ElementKind::Text(props) = &mut self.kind {
            props.wrap = true;
        }
        self
    }

    pub fn max_lines(mut self, lines: usize) -> Self {
        if let ElementKind::Text(props) = &mut self.kind {
            props.max_lines = Some(lines.max(1));
        }
        self
    }

    // --- 节点组装与交互标识 ---

    pub fn hit_id(mut self, id: Id) -> Self {
        self.hit_id = Some(id);
        self
    }

    pub fn child(mut self, child: Element<Id>) -> Self {
        self.children.push(child);
        self
    }

    pub fn child_opt(mut self, child: Option<Element<Id>>) -> Self {
        if let Some(child) = child {
            self.children.push(child);
        }
        self
    }

    pub fn children(mut self, items: impl IntoIterator<Item = Element<Id>>) -> Self {
        self.children.extend(items);
        self
    }

    pub fn when(self, condition: bool, apply: impl FnOnce(Self) -> Self) -> Self {
        if condition { apply(self) } else { self }
    }

    pub fn when_some<T>(self, option: Option<T>, apply: impl FnOnce(Self, T) -> Self) -> Self {
        if let Some(value) = option {
            apply(self, value)
        } else {
            self
        }
    }
}

// --- 自由构造函数 ---

pub fn div<Id>() -> Element<Id> {
    Element::new(ElementKind::Box)
}

pub fn text<Id>(content: impl Into<String>) -> Element<Id> {
    Element::new(ElementKind::Text(TextProps::new(content.into())))
}

pub fn icon<Id>(image: Image, size_dip: f32) -> Element<Id> {
    let side = sanitize_non_neg(size_dip);
    Element::new(ElementKind::Icon {
        image,
        size_dip: side,
    })
    .size(side)
    .shrink_0()
}

pub fn image<Id>(image: Image) -> Element<Id> {
    Element::new(ElementKind::Image(image))
}

pub fn custom<Id>(painter: impl CustomDraw + 'static) -> Element<Id> {
    Element::new(ElementKind::Custom(Box::new(painter)))
}

pub fn spacer<Id>() -> Element<Id> {
    div().flex_1()
}

pub fn h_divider<Id>(skin: &Skin) -> Element<Id> {
    div()
        .w_full()
        .h(skin.controls.divider_thickness_dip)
        .shrink_0()
        .bg(skin.colors.border)
}

pub fn v_divider<Id>(skin: &Skin) -> Element<Id> {
    div()
        .w(skin.controls.divider_thickness_dip)
        .h_full()
        .shrink_0()
        .bg(skin.colors.border)
}

fn sanitize_non_neg(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn sanitize_finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}
