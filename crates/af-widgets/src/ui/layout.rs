//! `taffy` 布局求解、文本真实宽高测量、绘制场景树与 `HitMap` 命中分发。

use af_render::{
    Blend, Color, FontFamily, FontSystem, Frame, Image, Layer, Paint, Rect, TextAlign, TextSpec,
    shape_line, shape_wrapped_lines,
};
use af_skin::Skin;
use taffy::prelude::*;

use super::{CustomDraw, Element, ElementKind, TextProps};
use crate::snap_dip;

const TEXT_LINE_HEIGHT_FACTOR: f32 = 1.28;
const SINGLE_LINE_WIDTH_PAD_DIP: f32 = 1.0;

/// 根布局边界与原点偏移（逻辑像素 DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutBounds {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub origin: [f32; 2],
}

impl LayoutBounds {
    pub const fn fixed(width_dip: f32, height_dip: f32) -> Self {
        Self {
            width: Some(width_dip),
            height: Some(height_dip),
            origin: [0.0, 0.0],
        }
    }

    pub const fn width_auto_height(width_dip: f32) -> Self {
        Self {
            width: Some(width_dip),
            height: None,
            origin: [0.0, 0.0],
        }
    }

    pub const fn auto() -> Self {
        Self {
            width: None,
            height: None,
            origin: [0.0, 0.0],
        }
    }

    pub const fn from_rect(rect: Rect) -> Self {
        Self {
            width: Some(rect.w),
            height: Some(rect.h),
            origin: [rect.x, rect.y],
        }
    }

    pub const fn at(mut self, x_dip: f32, y_dip: f32) -> Self {
        self.origin = [x_dip, y_dip];
        self
    }

    fn available_space(self) -> Size<AvailableSpace> {
        let to_space = |opt: Option<f32>| match opt {
            Some(v) if v.is_finite() => AvailableSpace::Definite(v.max(0.0)),
            _ => AvailableSpace::MaxContent,
        };
        Size {
            width: to_space(self.width),
            height: to_space(self.height),
        }
    }
}

/// 宿主输入指针事件（DIP 逻辑坐标）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerInput {
    Move([f32; 2]),
    LeftDown([f32; 2]),
    LeftUp([f32; 2]),
    RightUp([f32; 2]),
    Wheel { pos: [f32; 2], delta: f32 },
}

/// `HitMap::dispatch` 输出的纯枚举交互事件。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HitEvent<Id> {
    Hover { id: Id, pos: [f32; 2] },
    Press { id: Id, pos: [f32; 2] },
    Click { id: Id, pos: [f32; 2] },
    RightClick { id: Id, pos: [f32; 2] },
    Wheel { id: Id, pos: [f32; 2], delta: f32 },
}

/// 按绘制顺序记录的命中矩形表。
#[derive(Clone, Debug)]
pub struct HitMap<Id> {
    entries: Vec<(Id, Rect)>,
}

impl<Id> Default for HitMap<Id> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<Id> HitMap<Id> {
    pub fn entries(&self) -> &[(Id, Rect)] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 倒序命中测试（最上层优先），半开区间 `[x, x+w) × [y, y+h)`。
    pub fn hit_test(&self, point_dip: [f32; 2]) -> Option<Id>
    where
        Id: Copy,
    {
        let [px, py] = point_dip;
        if !px.is_finite() || !py.is_finite() {
            return None;
        }
        self.entries
            .iter()
            .rev()
            .find(|(_, rect)| {
                rect.w > 0.0
                    && rect.h > 0.0
                    && px >= rect.x
                    && px < rect.x + rect.w
                    && py >= rect.y
                    && py < rect.y + rect.h
            })
            .map(|(id, _)| *id)
    }

    pub fn rect_of(&self, id: &Id) -> Option<Rect>
    where
        Id: PartialEq,
    {
        self.entries
            .iter()
            .rev()
            .find(|(entry_id, _)| entry_id == id)
            .map(|(_, rect)| *rect)
    }

    pub fn dispatch(&self, input: PointerInput) -> Option<HitEvent<Id>>
    where
        Id: Copy,
    {
        match input {
            PointerInput::Move(pos) => self.hit_test(pos).map(|id| HitEvent::Hover { id, pos }),
            PointerInput::LeftDown(pos) => self.hit_test(pos).map(|id| HitEvent::Press { id, pos }),
            PointerInput::LeftUp(pos) => self.hit_test(pos).map(|id| HitEvent::Click { id, pos }),
            PointerInput::RightUp(pos) => self
                .hit_test(pos)
                .map(|id| HitEvent::RightClick { id, pos }),
            PointerInput::Wheel { pos, delta } => {
                self.hit_test(pos)
                    .map(|id| HitEvent::Wheel { id, pos, delta })
            }
        }
    }
}

struct ResolvedText {
    lines: Vec<String>,
    size_dip: f32,
    line_height_dip: f32,
    color: Color,
    weight: u16,
    mono: bool,
    align: TextAlign,
}

enum ResolvedContent {
    None,
    Text(ResolvedText),
    Icon { image: Image, size_dip: f32 },
    Image(Image),
    Custom(Box<dyn CustomDraw>),
}

struct DrawNode {
    rect: Rect,
    bg: Option<Color>,
    radius_dip: f32,
    border: Option<(f32, Color)>,
    overflow_hidden: bool,
    opacity: f32,
    content: ResolvedContent,
    children: Vec<DrawNode>,
}

/// 单次布局求解产物：同时包含绘制树与命中表。
pub struct LayoutScene<Id> {
    root_rect: Rect,
    root: DrawNode,
    hit_map: HitMap<Id>,
}

impl<Id> LayoutScene<Id> {
    pub fn root_rect(&self) -> Rect {
        self.root_rect
    }

    pub fn size(&self) -> [f32; 2] {
        [self.root_rect.w, self.root_rect.h]
    }

    pub fn hit_map(&self) -> &HitMap<Id> {
        &self.hit_map
    }

    pub fn into_hit_map(self) -> HitMap<Id> {
        self.hit_map
    }

    /// 将整棵已求解场景按绘制顺序提交至 `af_render::Frame`。
    pub fn paint<'a>(&'a self, frame: &mut Frame<'a>, skin: &'a Skin) {
        paint_node(&self.root, frame, skin, None);
    }
}

struct MeasureLeaf {
    kind: MeasureKind,
}

enum MeasureKind {
    Text {
        content: String,
        size_dip: f32,
        line_height_dip: f32,
        weight: u16,
        mono: bool,
        wrap: bool,
        max_lines: Option<usize>,
        max_width_hint: Option<f32>,
    },
    Icon(f32),
}

struct RawNode<Id> {
    style: super::NodeStyle,
    kind: ElementKind,
    hit_id: Option<Id>,
    taffy_id: NodeId,
    children: Vec<RawNode<Id>>,
}

impl<Id> Element<Id> {
    /// 执行一次 `taffy` Flexbox 布局求解（含 `FontSystem` 真实文本测量）。
    pub fn layout(
        self,
        fonts: &mut FontSystem,
        skin: &Skin,
        bounds: LayoutBounds,
    ) -> LayoutScene<Id> {
        let mut tree: TaffyTree<MeasureLeaf> = TaffyTree::new();
        let root_raw = build_taffy_tree(self, skin, &mut tree, bounds.width);
        let avail = bounds.available_space();

        let _ = tree.compute_layout_with_measure(
            root_raw.taffy_id,
            avail,
            |inputs, _node_id, node_context, style| {
                taffy::compute_leaf_layout(
                    inputs,
                    style,
                    |_, _| 0.0,
                    |known_dimensions, available_space| {
                        measure_leaf(known_dimensions, available_space, node_context, fonts, skin)
                    },
                )
            },
        );

        let mut hit_map = HitMap::default();
        let root_node = resolve_draw_node(
            root_raw,
            bounds.origin[0],
            bounds.origin[1],
            &tree,
            fonts,
            skin,
            &mut hit_map,
        );
        let root_rect = root_node.rect;
        LayoutScene {
            root_rect,
            root: root_node,
            hit_map,
        }
    }
}

fn build_taffy_tree<Id>(
    element: Element<Id>,
    skin: &Skin,
    tree: &mut TaffyTree<MeasureLeaf>,
    parent_max_w: Option<f32>,
) -> RawNode<Id> {
    let mut style = element.style;
    let node_max_w = child_max_width_hint(&style.taffy, parent_max_w);
    let mut children = Vec::with_capacity(element.children.len());
    for child in element.children {
        children.push(build_taffy_tree(child, skin, tree, node_max_w));
    }

    let taffy_id = match &element.kind {
        ElementKind::Text(props) => {
            let size_dip = props.size.resolve(skin);
            let line_height_dip = resolved_line_height(props, size_dip);
            let weight = props.weight.resolve(skin);
            // 单行可省略文本不设置硬最小内容宽，让 Flexbox 在窄容器内按需压缩。
            if !props.wrap && !style.has_explicit_min_w_for_text() {
                style.taffy.min_size.width = length(0.0);
            }
            let max_width_hint = length_from_lpa(style.taffy.max_size.width)
                .map_or(parent_max_w, |own| {
                    Some(parent_max_w.map_or(own, |p| p.min(own)))
                });
            tree.new_leaf_with_context(
                style.taffy.clone(),
                MeasureLeaf {
                    kind: MeasureKind::Text {
                        content: props.content.clone(),
                        size_dip,
                        line_height_dip,
                        weight,
                        mono: props.mono,
                        wrap: props.wrap,
                        max_lines: props.max_lines,
                        max_width_hint,
                    },
                },
            )
            .expect("taffy text leaf")
        }
        ElementKind::Icon { size_dip, .. } => tree
            .new_leaf_with_context(
                style.taffy.clone(),
                MeasureLeaf {
                    kind: MeasureKind::Icon(*size_dip),
                },
            )
            .expect("taffy icon leaf"),
        ElementKind::Box | ElementKind::Image(_) | ElementKind::Custom(_) => {
            let child_ids: Vec<NodeId> = children.iter().map(|c| c.taffy_id).collect();
            tree.new_with_children(style.taffy.clone(), &child_ids)
                .expect("taffy node")
        }
    };

    RawNode {
        style,
        kind: element.kind,
        hit_id: element.hit_id,
        taffy_id,
        children,
    }
}

impl super::NodeStyle {
    fn has_explicit_min_w_for_text(&self) -> bool {
        self.has_explicit_min_w
    }
}

fn length_from_dimension(dim: Dimension) -> Option<f32> {
    match dim.expand() {
        taffy::ExpandedDimension::Length(v) if v.is_finite() && v >= 0.0 => Some(v),
        _ => None,
    }
}

fn length_from_lpa(dim: LengthPercentageAuto) -> Option<f32> {
    match dim.expand() {
        taffy::ExpandedLengthPercentageAuto::Length(v) if v.is_finite() && v >= 0.0 => Some(v),
        _ => None,
    }
}

fn length_from_lp(lp: LengthPercentage) -> f32 {
    match lp.expand() {
        taffy::ExpandedLengthPercentage::Length(v) if v.is_finite() => v.max(0.0),
        _ => 0.0,
    }
}

/// 将祖先的固定宽度/最大宽度约束减去水平内边距后下传给换行文本叶子节点，
/// 防止 `LayoutBounds::auto()` 下 `MaxContent` 测量把 `max_w` 容器内的换行文本误算为单行。
fn child_max_width_hint(style: &Style, parent_max_w: Option<f32>) -> Option<f32> {
    let mut limit = parent_max_w;
    if let Some(fixed) = length_from_dimension(style.size.width) {
        limit = Some(limit.map_or(fixed, |p| p.min(fixed)));
    }
    if let Some(max_w) = length_from_lpa(style.max_size.width) {
        limit = Some(limit.map_or(max_w, |p| p.min(max_w)));
    }
    let pad_x = length_from_lp(style.padding.left) + length_from_lp(style.padding.right);
    limit.map(|w| (w - pad_x).max(0.0))
}

fn resolved_line_height(props: &TextProps, size_dip: f32) -> f32 {
    props
        .line_height_dip
        .filter(|lh| lh.is_finite() && *lh > 0.0)
        .unwrap_or_else(|| (size_dip * TEXT_LINE_HEIGHT_FACTOR).ceil())
        .max(1.0)
}

fn text_family(skin: &Skin, mono: bool) -> FontFamily<'_> {
    if mono {
        FontFamily::Named(&skin.typography.mono_family)
    } else {
        FontFamily::Named(&skin.typography.sans_family)
    }
}

fn measure_leaf(
    known_dimensions: Size<Option<f32>>,
    available_space: Size<AvailableSpace>,
    context: Option<&mut MeasureLeaf>,
    fonts: &mut FontSystem,
    skin: &Skin,
) -> Size<f32> {
    if let Size {
        width: Some(width),
        height: Some(height),
    } = known_dimensions
    {
        return Size {
            width: width.max(0.0),
            height: height.max(0.0),
        };
    }

    let Some(leaf) = context else {
        return Size::ZERO;
    };

    match &leaf.kind {
        MeasureKind::Icon(side) => Size {
            width: known_dimensions.width.unwrap_or(*side).max(0.0),
            height: known_dimensions.height.unwrap_or(*side).max(0.0),
        },
        MeasureKind::Text {
            content,
            size_dip,
            line_height_dip,
            weight,
            mono,
            wrap,
            max_lines,
            max_width_hint,
        } => {
            let family = text_family(skin, *mono);
            if content.is_empty() {
                return Size {
                    width: known_dimensions.width.unwrap_or(0.0),
                    height: known_dimensions.height.unwrap_or(*line_height_dip),
                };
            }

            if !wrap {
                let shaped = shape_line(fonts, content, *size_dip, *weight, family);
                let natural_w = shaped.width_dip.ceil() + SINGLE_LINE_WIDTH_PAD_DIP;
                let natural_h = (*line_height_dip).max(shaped.height_dip.ceil());
                let width = known_dimensions
                    .width
                    .unwrap_or(match available_space.width {
                        AvailableSpace::Definite(avail) => natural_w.min(avail.max(0.0)),
                        AvailableSpace::MinContent => 0.0,
                        AvailableSpace::MaxContent => natural_w,
                    });
                let height = known_dimensions.height.unwrap_or(natural_h);
                return Size {
                    width: width.max(0.0),
                    height: height.max(0.0),
                };
            }

            let wrap_width = known_dimensions.width.or(match available_space.width {
                AvailableSpace::Definite(avail) => {
                    let capped = max_width_hint.map_or(avail, |h| avail.min(h));
                    Some(capped.max(1.0))
                }
                AvailableSpace::MinContent => Some(1.0),
                AvailableSpace::MaxContent => max_width_hint.map(|h| h.max(1.0)),
            });
            let (lines, max_line_w) = wrapped_text_lines(
                fonts, content, *size_dip, wrap_width, *weight, family, *max_lines,
            );
            let width = known_dimensions.width.unwrap_or_else(|| {
                let natural = max_line_w.ceil() + SINGLE_LINE_WIDTH_PAD_DIP;
                match wrap_width {
                    Some(limit) => natural.min(limit.max(0.0)),
                    None => natural,
                }
            });
            let line_count = lines.len().max(1) as f32;
            let height = known_dimensions
                .height
                .unwrap_or(line_count * *line_height_dip);
            Size {
                width: width.max(0.0),
                height: height.max(0.0),
            }
        }
    }
}

fn wrapped_text_lines(
    fonts: &mut FontSystem,
    content: &str,
    size_dip: f32,
    max_width_dip: Option<f32>,
    weight: u16,
    family: FontFamily<'_>,
    max_lines: Option<usize>,
) -> (Vec<String>, f32) {
    let mut out = Vec::new();
    let mut max_w = 0.0_f32;
    let limit = max_lines.unwrap_or(usize::MAX).max(1);

    for paragraph in content.split('\n') {
        if out.len() >= limit {
            break;
        }
        if paragraph.is_empty() {
            out.push(String::new());
            continue;
        }
        let Some(width_limit) = max_width_dip else {
            let shaped = shape_line(fonts, paragraph, size_dip, weight, family);
            max_w = max_w.max(shaped.width_dip);
            out.push(paragraph.to_owned());
            continue;
        };
        let shaped_lines =
            shape_wrapped_lines(fonts, paragraph, size_dip, width_limit, weight, family);
        if shaped_lines.is_empty() {
            out.push(paragraph.to_owned());
            continue;
        }
        let total_lines = shaped_lines.len();
        for (idx, line) in shaped_lines.iter().enumerate() {
            if out.len() >= limit {
                break;
            }
            max_w = max_w.max(line.width_dip);
            let is_last_emitted = idx + 1 == total_lines || out.len() + 1 == limit;
            if is_last_emitted && out.len() + 1 == limit && idx + 1 < total_lines {
                let start = line.glyphs.iter().map(|g| g.cluster).min().unwrap_or(0);
                let safe_start = clamp_char_boundary_down(paragraph, start);
                out.push(paragraph[safe_start..].to_owned());
                break;
            }
            let start = line.glyphs.iter().map(|g| g.cluster).min().unwrap_or(0);
            let end = if idx + 1 < total_lines {
                shaped_lines[idx + 1]
                    .glyphs
                    .iter()
                    .map(|g| g.cluster)
                    .min()
                    .unwrap_or(paragraph.len())
            } else {
                paragraph.len()
            };
            let safe_start = clamp_char_boundary_down(paragraph, start);
            let safe_end = clamp_char_boundary_down(paragraph, end).max(safe_start);
            let slice = paragraph[safe_start..safe_end].trim_end();
            out.push(slice.to_owned());
        }
    }

    (out, max_w)
}

fn clamp_char_boundary_down(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn resolve_draw_node<Id>(
    raw: RawNode<Id>,
    parent_abs_x: f32,
    parent_abs_y: f32,
    tree: &TaffyTree<MeasureLeaf>,
    fonts: &mut FontSystem,
    skin: &Skin,
    hit_map: &mut HitMap<Id>,
) -> DrawNode {
    let layout = tree.layout(raw.taffy_id).expect("taffy layout");
    let abs_x = parent_abs_x + layout.location.x;
    let abs_y = parent_abs_y + layout.location.y;
    let x = snap_dip(abs_x);
    let y = snap_dip(abs_y);
    let w = (snap_dip(abs_x + layout.size.width) - x).max(0.0);
    let h = (snap_dip(abs_y + layout.size.height) - y).max(0.0);
    let rect = Rect::new(x, y, w, h);

    let max_radius = rect.w.min(rect.h) * 0.5;
    let radius_dip = if raw.style.pill {
        max_radius
    } else {
        raw.style.radius_dip.unwrap_or(0.0).clamp(0.0, max_radius)
    };

    let content = match raw.kind {
        ElementKind::Box => ResolvedContent::None,
        ElementKind::Icon { image, size_dip } => ResolvedContent::Icon { image, size_dip },
        ElementKind::Image(img) => ResolvedContent::Image(img),
        ElementKind::Custom(painter) => ResolvedContent::Custom(painter),
        ElementKind::Text(props) => {
            let size_dip = props.size.resolve(skin);
            let line_height_dip = resolved_line_height(&props, size_dip);
            let weight = props.weight.resolve(skin);
            let color = props.color.unwrap_or(skin.colors.foreground);
            let lines = if props.content.is_empty() {
                Vec::new()
            } else if props.wrap {
                let family = text_family(skin, props.mono);
                wrapped_text_lines(
                    fonts,
                    &props.content,
                    size_dip,
                    Some(rect.w.max(1.0)),
                    weight,
                    family,
                    props.max_lines,
                )
                .0
            } else {
                vec![props.content]
            };
            ResolvedContent::Text(ResolvedText {
                lines,
                size_dip,
                line_height_dip,
                color,
                weight,
                mono: props.mono,
                align: props.align,
            })
        }
    };

    let mut children = Vec::with_capacity(raw.children.len());
    for child in raw.children {
        children.push(resolve_draw_node(
            child, abs_x, abs_y, tree, fonts, skin, hit_map,
        ));
    }

    if let Some(id) = raw.hit_id {
        hit_map.entries.push((id, rect));
    }

    DrawNode {
        rect,
        bg: raw.style.bg,
        radius_dip,
        border: raw.style.border,
        overflow_hidden: raw.style.overflow_hidden,
        opacity: raw.style.opacity,
        content,
        children,
    }
}

fn intersect_rect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

fn paint_node<'a>(
    node: &'a DrawNode,
    frame: &mut Frame<'a>,
    skin: &'a Skin,
    parent_clip: Option<Rect>,
) {
    if node.rect.w <= 0.0 || node.rect.h <= 0.0 || node.opacity <= 0.001 {
        return;
    }

    if node.opacity < 0.999 {
        let mut sub = Frame::new(frame.dpi, frame.time);
        paint_node_inner(node, &mut sub, skin, parent_clip);
        frame.layer(
            Layer {
                bounds: node.rect,
                opacity: node.opacity,
                blend: Blend::Over,
            },
            sub,
            None,
        );
        return;
    }

    paint_node_inner(node, frame, skin, parent_clip);
}

fn paint_node_inner<'a>(
    node: &'a DrawNode,
    frame: &mut Frame<'a>,
    skin: &'a Skin,
    parent_clip: Option<Rect>,
) {
    frame.clip(parent_clip);

    if let Some(bg) = node.bg
        && bg[3] > 0
    {
        frame.quad(node.rect, node.radius_dip, Paint::Solid(bg));
    }

    let content_clip = if node.overflow_hidden {
        let next = parent_clip.map_or(node.rect, |prev| intersect_rect(prev, node.rect));
        if next.w <= 0.0 || next.h <= 0.0 {
            return;
        }
        Some(next)
    } else {
        parent_clip
    };

    frame.clip(content_clip);
    match &node.content {
        ResolvedContent::None => {}
        ResolvedContent::Text(props) => {
            if !props.lines.is_empty() {
                let family = text_family(skin, props.mono);
                let total_h = props.lines.len() as f32 * props.line_height_dip;
                let start_y = snap_dip(node.rect.y + ((node.rect.h - total_h) * 0.5).max(0.0));
                for (idx, line) in props.lines.iter().enumerate() {
                    if line.is_empty() {
                        continue;
                    }
                    let y = snap_dip(start_y + idx as f32 * props.line_height_dip);
                    let h = props
                        .line_height_dip
                        .min((node.rect.y + node.rect.h - y).max(0.0));
                    if h <= 0.0 {
                        break;
                    }
                    frame.text_spec(TextSpec {
                        text: line,
                        bounds: Rect::new(node.rect.x, y, node.rect.w, h),
                        size_dip: props.size_dip,
                        line_height_dip: Some(h),
                        color: props.color,
                        weight: props.weight,
                        family,
                        align: props.align,
                    });
                }
            }
        }
        ResolvedContent::Icon { image, size_dip } => {
            let side = snap_dip((*size_dip).min(node.rect.w.min(node.rect.h))).max(1.0);
            let x = snap_dip(node.rect.x + (node.rect.w - side) * 0.5);
            let y = snap_dip(node.rect.y + (node.rect.h - side) * 0.5);
            frame.quad(Rect::new(x, y, side, side), 0.0, Paint::Image(image));
        }
        ResolvedContent::Image(image) => {
            frame.quad(node.rect, node.radius_dip, Paint::Image(image));
        }
        ResolvedContent::Custom(painter) => {
            painter.paint(node.rect, frame, skin);
        }
    }

    for child in &node.children {
        paint_node(child, frame, skin, content_clip);
    }

    frame.clip(parent_clip);
    if let Some((width_dip, color)) = node.border
        && width_dip > 0.0
        && color[3] > 0
    {
        frame.quad(
            node.rect,
            node.radius_dip,
            Paint::Outline { color, width_dip },
        );
    }
}
