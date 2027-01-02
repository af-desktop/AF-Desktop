//! 系统指标可视化积木（零 Win32）：支持轮播/并排布局、6 种显示样式与点击命中矩形输出。

use std::f32::consts::{FRAC_PI_2, TAU};

use af_render::{Color, FontFamily, Frame, Gradient, Paint, Rect, Shape, TextAlign, TextSpec};
use af_skin::Skin;

use crate::spectrum_view::{draw_polyline, draw_smooth_area, sample_smooth_curve, sanitize_unit};
use crate::{hc_subtle_fill, snap_dip, with_alpha};

const WARNING_RATIO_THRESHOLD: f32 = 0.75;
const ALERT_RATIO_THRESHOLD: f32 = 0.90;
const MIN_HISTORY_POINTS: usize = 2;
const SPARKLINE_MAX_SAMPLES: usize = 48;
const COMPACT_MIN_SLOT_WIDTH_DIP: f32 = 48.0;
const COMPACT_VALUE_CHARS: f32 = 4.2;
const FULL_STATUS_DOT_MAX_DIP: f32 = 5.0;
const BAR_MIN_HEIGHT_DIP: f32 = 6.0;

/// 系统指标类型。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MetricItemKind {
    #[default]
    Cpu,
    Memory,
    Gpu,
    ProcessMemory,
    Network,
}

/// 单个指标块的视觉呈现样式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MetricDisplayStyle {
    #[default]
    Compact,
    Full,
    Bar,
    Ring,
    Line,
    Area,
}

/// 多指标排版策略。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MetricLayout {
    #[default]
    Cycle,
    Split,
}

/// 单个指标的采样快照（由采集服务填充）。
#[derive(Clone, Debug, PartialEq)]
pub struct MetricSample {
    pub kind: MetricItemKind,
    pub label: &'static str,
    pub value_text: String,
    pub ratio: f32,
    pub history: Vec<f32>,
}

/// 系统指标渲染积木：按 `Cycle` 或 `Split` 排版，绘制并返回可点击命中矩形列表。
#[derive(Clone, Copy, Debug)]
pub struct MetricsView<'a> {
    pub rect: Rect,
    pub samples: &'a [MetricSample],
    pub layout: MetricLayout,
    pub style: MetricDisplayStyle,
    pub active_index: usize,
    /// 外层宿主岛已绘制底板/边框或以独立监控岛展示时设为 `true`，取消内部重复外描边避免「框套框」。
    pub outer_framed: bool,
    /// 可选任务栏采样背景相对亮度（`0.0..=1.0`），驱动 HCT 前景指示器与轨道自适应对比度。
    pub bg_luminance: Option<f64>,
}

impl<'a> MetricsView<'a> {
    pub const fn new(rect: Rect, samples: &'a [MetricSample]) -> Self {
        Self {
            rect,
            samples,
            layout: MetricLayout::Cycle,
            style: MetricDisplayStyle::Compact,
            active_index: 0,
            outer_framed: false,
            bg_luminance: None,
        }
    }

    pub const fn layout_mode(mut self, layout: MetricLayout) -> Self {
        self.layout = layout;
        self
    }

    pub const fn style(mut self, style: MetricDisplayStyle) -> Self {
        self.style = style;
        self
    }

    pub const fn active_index(mut self, active_index: usize) -> Self {
        self.active_index = active_index;
        self
    }

    pub const fn outer_framed(mut self, framed: bool) -> Self {
        self.outer_framed = framed;
        self
    }

    pub const fn bg_luminance(mut self, luminance: Option<f64>) -> Self {
        self.bg_luminance = luminance;
        self
    }

    /// 物种 B 固定结构严丝合缝算宽（单位：DIP）：
    /// 宽度严格由「6 款仪表样式单格宽 ×（轮播 = 1 格 / 并列 = 已勾指标数 + 槽间距）」精确计算。
    pub fn exact_width_dip(
        enabled_count: usize,
        layout: MetricLayout,
        style: MetricDisplayStyle,
        skin: &Skin,
    ) -> f32 {
        let base_slot = match style {
            MetricDisplayStyle::Compact => 56.0_f32,
            MetricDisplayStyle::Full => 66.0,
            MetricDisplayStyle::Bar => 82.0,
            MetricDisplayStyle::Ring => 80.0,
            MetricDisplayStyle::Line | MetricDisplayStyle::Area => 90.0,
        };
        let slot_w = base_slot * metric_font_scale(skin);
        match layout {
            MetricLayout::Cycle => slot_w.round(),
            MetricLayout::Split => {
                let n = enabled_count.max(1) as f32;
                let gap = skin.spacing.xs_dip.max(0.0);
                (slot_w * n + gap * (n - 1.0)).round()
            }
        }
    }

    /// 计算性能指标槽位的舒适首选宽度与最小可用宽度（单位：DIP）。
    pub fn preferred_width_dip(
        enabled_count: usize,
        layout: MetricLayout,
        style: MetricDisplayStyle,
        skin: &Skin,
    ) -> (f32, f32) {
        let base_min = match style {
            MetricDisplayStyle::Compact => COMPACT_MIN_SLOT_WIDTH_DIP,
            MetricDisplayStyle::Full => 50.0,
            MetricDisplayStyle::Bar => 60.0,
            MetricDisplayStyle::Ring => 38.0,
            MetricDisplayStyle::Line | MetricDisplayStyle::Area => 64.0,
        };
        let slot_min = (base_min * metric_font_scale(skin)).round();
        let pref = Self::exact_width_dip(enabled_count, layout, style, skin);
        (pref, slot_min.min(pref))
    }

    /// 仅计算可见指标槽位及其命中矩形。
    pub fn layout_slots(&self, skin: &Skin) -> Vec<(MetricItemKind, Rect)> {
        let rect = Rect::new(
            snap_dip(self.rect.x),
            snap_dip(self.rect.y),
            snap_dip(self.rect.w).max(0.0),
            snap_dip(self.rect.h).max(0.0),
        );
        if rect.w <= 0.0 || rect.h <= 0.0 || self.samples.is_empty() {
            return Vec::new();
        }

        match self.layout {
            MetricLayout::Cycle => {
                let idx = self.active_index % self.samples.len();
                vec![(self.samples[idx].kind, rect)]
            }
            MetricLayout::Split => {
                let base_gap = skin.spacing.xs_dip.max(0.0);
                let min_slot_w = split_min_slot_width_dip(self.style, skin);
                let max_visible = ((rect.w + base_gap) / (min_slot_w + base_gap))
                    .floor()
                    .max(1.0) as usize;
                let count = self.samples.len().min(max_visible).max(1);
                let gap = base_gap
                    .min(rect.w / (count as f32 * 4.0).max(1.0))
                    .max(0.0);
                let total_gap = gap * count.saturating_sub(1) as f32;
                let slot_w = ((rect.w - total_gap) / count as f32).max(0.0);
                let mut slots = Vec::with_capacity(count);
                for (i, sample) in self.samples.iter().take(count).enumerate() {
                    let x = snap_dip(rect.x + (slot_w + gap) * i as f32);
                    let w = if i + 1 == count {
                        (rect.x + rect.w - x).max(0.0)
                    } else {
                        let next_x = snap_dip(rect.x + (slot_w + gap) * (i + 1) as f32);
                        snap_dip(slot_w)
                            .clamp(0.0, (next_x - gap - x).max(0.0))
                            .min((rect.x + rect.w - x).max(0.0))
                    };
                    slots.push((sample.kind, Rect::new(x, rect.y, w, rect.h)));
                }
                slots
            }
        }
    }

    /// 绘制全部可见指标并返回对应的可点击命中矩形列表。
    pub fn draw(&self, frame: &mut Frame<'a>, skin: &'a Skin) -> Vec<(MetricItemKind, Rect)> {
        let slots = self.layout_slots(skin);
        if slots.is_empty() {
            return slots;
        }

        match self.layout {
            MetricLayout::Cycle => {
                let idx = self.active_index % self.samples.len();
                draw_metric_slot(
                    frame,
                    slots[0].1,
                    &self.samples[idx],
                    self.style,
                    self.outer_framed,
                    self.bg_luminance,
                    skin,
                );
            }
            MetricLayout::Split => {
                for (sample, &(_, slot_rect)) in self.samples.iter().zip(slots.iter()) {
                    draw_metric_slot(
                        frame,
                        slot_rect,
                        sample,
                        self.style,
                        self.outer_framed,
                        self.bg_luminance,
                        skin,
                    );
                }
                if self.outer_framed && slots.len() > 1 {
                    let div_color = skin.divider_color();
                    let div_w = skin.controls.divider_thickness_dip.max(1.0);
                    for pair in slots.windows(2) {
                        let left_end = pair[0].1.x + pair[0].1.w;
                        let right_start = pair[1].1.x;
                        let cx = snap_dip((left_end + right_start) * 0.5 - div_w * 0.5);
                        let h = snap_dip((pair[0].1.h * 0.52).max(6.0));
                        let y = snap_dip(pair[0].1.y + (pair[0].1.h - h) * 0.5);
                        if div_color[3] > 0 && h > 0.0 {
                            frame.quad(Rect::new(cx, y, div_w, h), 0.0, Paint::Solid(div_color));
                        }
                    }
                }
            }
        }

        slots
    }
}

fn metric_color(kind: MetricItemKind, ratio: f32, bg_luminance: Option<f64>, skin: &Skin) -> Color {
    let c = &skin.colors;
    let base = if kind != MetricItemKind::Network {
        if ratio >= ALERT_RATIO_THRESHOLD {
            c.danger
        } else if ratio >= WARNING_RATIO_THRESHOLD {
            c.warning
        } else {
            c.accent
        }
    } else {
        c.accent
    };
    skin.adaptive_indicator_color(base, bg_luminance, 3.2)
}

fn metric_value_color(
    kind: MetricItemKind,
    ratio: f32,
    bg_luminance: Option<f64>,
    skin: &Skin,
) -> Color {
    if kind != MetricItemKind::Network {
        if ratio >= ALERT_RATIO_THRESHOLD {
            skin.adaptive_indicator_color(skin.colors.danger, bg_luminance, 4.5)
        } else if ratio >= WARNING_RATIO_THRESHOLD {
            skin.adaptive_indicator_color(skin.colors.warning, bg_luminance, 4.5)
        } else {
            skin.colors.foreground
        }
    } else {
        skin.colors.foreground
    }
}

fn draw_metric_slot<'a>(
    frame: &mut Frame<'a>,
    slot: Rect,
    sample: &'a MetricSample,
    style: MetricDisplayStyle,
    outer_framed: bool,
    bg_luminance: Option<f64>,
    skin: &'a Skin,
) {
    if slot.w <= 2.0 || slot.h <= 2.0 {
        return;
    }

    let colors = &skin.colors;
    let ratio = sanitize_unit(sample.ratio);
    let accent = metric_color(sample.kind, ratio, bg_luminance, skin);
    let radius = skin.radius.sm_dip.min(slot.w.min(slot.h) * 0.25);

    // 外层任务栏岛已有底板/边框或作为独立性能岛展示时，取消内部重复外描边避免「框套框」双竖边；
    // 仅在无外壳嵌入透明媒体栏且非 Compact 样式时绘制克制语义底槽。
    if !outer_framed && !(style == MetricDisplayStyle::Compact && !skin.high_contrast) {
        let bg = if skin.high_contrast {
            colors.card
        } else {
            with_alpha(colors.muted, colors.border[3].saturating_mul(2))
        };
        frame.quad(slot, radius, Paint::Solid(bg));
        let border = colors.border;
        if border[3] > 0 && skin.radius.border_width_dip > 0.0 {
            frame.quad(
                slot,
                radius,
                Paint::Outline {
                    color: border,
                    width_dip: skin.radius.border_width_dip,
                },
            );
        }
    }

    let pad_x = if style == MetricDisplayStyle::Compact && !skin.high_contrast {
        skin.spacing.xxs_dip.min(slot.w * 0.06)
    } else {
        skin.spacing.xs_dip.min(slot.w * 0.12)
    };
    let pad_y = skin.spacing.xxs_dip.min(slot.h * 0.12);
    let inner = Rect::new(
        slot.x + pad_x,
        slot.y + pad_y,
        (slot.w - pad_x * 2.0).max(0.0),
        (slot.h - pad_y * 2.0).max(0.0),
    );
    if inner.w <= 1.0 || inner.h <= 1.0 {
        return;
    }

    match style {
        MetricDisplayStyle::Compact => {
            draw_compact(frame, inner, sample, ratio, bg_luminance, skin)
        }
        MetricDisplayStyle::Full => {
            draw_full(frame, inner, sample, ratio, accent, bg_luminance, skin)
        }
        MetricDisplayStyle::Bar => {
            draw_bar(frame, inner, sample, ratio, accent, bg_luminance, skin)
        }
        MetricDisplayStyle::Ring => {
            draw_ring(frame, inner, sample, ratio, accent, bg_luminance, skin)
        }
        MetricDisplayStyle::Line => draw_spark(frame, inner, sample, ratio, accent, false, skin),
        MetricDisplayStyle::Area => draw_spark(frame, inner, sample, ratio, accent, true, skin),
    }
}

fn metric_font_scale(skin: &Skin) -> f32 {
    (skin.typography.metric_value_dip / 14.0).clamp(0.8, 1.35)
}

fn split_min_slot_width_dip(style: MetricDisplayStyle, skin: &Skin) -> f32 {
    let base = match style {
        MetricDisplayStyle::Compact => COMPACT_MIN_SLOT_WIDTH_DIP,
        MetricDisplayStyle::Ring => 28.0,
        MetricDisplayStyle::Full
        | MetricDisplayStyle::Bar
        | MetricDisplayStyle::Line
        | MetricDisplayStyle::Area => 40.0,
    };
    base * metric_font_scale(skin).min(1.15)
}

const fn compact_tag(kind: MetricItemKind) -> &'static str {
    match kind {
        MetricItemKind::Cpu => "C",
        MetricItemKind::Memory => "M",
        MetricItemKind::Gpu => "G",
        MetricItemKind::ProcessMemory => "A",
        MetricItemKind::Network => "N",
    }
}

fn compact_layout(inner: Rect, _value_text: &str, skin: &Skin) -> (Rect, Rect, f32, f32) {
    let label_size = skin
        .typography
        .metric_label_dip
        .min(inner.h * 0.85)
        .max(10.0);
    let value_size = skin
        .typography
        .metric_value_dip
        .min(inner.h * 0.85)
        .max(10.0);
    let max_tag_w = (inner.w * 0.30).max(0.0);
    // 宽字形单字母（如 `M` / `N`）宽度高于 `C` / `G`，预留 >= 1.2× 字号防止 `glyphon` 省略为 `...`。
    let tag_w = (label_size * 1.20)
        .min(max_tag_w)
        .max(13.0_f32.min(max_tag_w));
    let gap = skin.spacing.xxs_dip.min(inner.w * 0.06).max(0.0);
    let max_val_w = (inner.w - tag_w - gap).max(0.0);
    let val_w = (value_size * 0.65 * COMPACT_VALUE_CHARS).min(max_val_w);
    let group_w = tag_w + gap + val_w;
    let max_start_x = (inner.x + inner.w - group_w).max(inner.x);
    let start_x =
        snap_dip(inner.x + ((inner.w - group_w) * 0.5).max(0.0)).clamp(inner.x, max_start_x);
    (
        Rect::new(start_x, inner.y, tag_w, inner.h),
        Rect::new(start_x + tag_w + gap, inner.y, val_w, inner.h),
        label_size,
        value_size,
    )
}

fn draw_compact<'a>(
    frame: &mut Frame<'a>,
    inner: Rect,
    sample: &'a MetricSample,
    ratio: f32,
    bg_luminance: Option<f64>,
    skin: &'a Skin,
) {
    let (tag_rect, val_rect, label_size, value_size) =
        compact_layout(inner, &sample.value_text, skin);
    let val_color = metric_value_color(sample.kind, ratio, bg_luminance, skin);

    draw_text(
        frame,
        compact_tag(sample.kind),
        tag_rect,
        label_size,
        skin.colors.muted_foreground,
        skin.typography.weights.regular,
        FontFamily::Named(&skin.typography.sans_family),
        TextAlign::Right,
    );
    draw_text(
        frame,
        &sample.value_text,
        val_rect,
        value_size,
        val_color,
        skin.typography.weights.regular,
        FontFamily::Named(&skin.typography.mono_family),
        TextAlign::Right,
    );
}

fn full_layout(inner: Rect, skin: &Skin) -> (Rect, Rect, Rect, f32, f32) {
    let text_gap = (skin.spacing.xxs_dip * 0.5).min(inner.h * 0.06).max(0.0);
    let usable_h = (inner.h - text_gap).max(0.0);
    let label_h = (usable_h * 0.40).max(0.0);
    let value_h = (usable_h - label_h).max(0.0);

    let label_size = skin
        .typography
        .metric_label_dip
        .min(label_h * 0.86)
        .max(6.0_f32.min(label_h));
    let value_size = (skin.typography.metric_value_dip * 1.15)
        .min(value_h * 0.88)
        .max(6.0_f32.min(value_h));

    let dot_d = FULL_STATUS_DOT_MAX_DIP
        .min(label_h * 0.56)
        .min(inner.w * 0.16)
        .max(3.0_f32.min(label_h.min(inner.w)));
    let dot_gap = skin.spacing.xxs_dip.min(inner.w * 0.08).max(0.0);
    let label_w = (inner.w - dot_d - dot_gap).max(0.0);

    let label_rect = Rect::new(inner.x, inner.y, label_w, label_h);
    let dot_rect = Rect::new(
        inner.x + inner.w - dot_d,
        inner.y + (label_h - dot_d) * 0.5,
        dot_d,
        dot_d,
    );
    let value_rect = Rect::new(inner.x, inner.y + label_h + text_gap, inner.w, value_h);
    (label_rect, value_rect, dot_rect, label_size, value_size)
}

fn draw_full<'a>(
    frame: &mut Frame<'a>,
    inner: Rect,
    sample: &'a MetricSample,
    ratio: f32,
    accent: Color,
    bg_luminance: Option<f64>,
    skin: &'a Skin,
) {
    let (label_rect, value_rect, dot_rect, label_size, value_size) = full_layout(inner, skin);
    let value_color = metric_value_color(sample.kind, ratio, bg_luminance, skin);

    draw_text(
        frame,
        sample.label,
        label_rect,
        label_size,
        skin.colors.muted_foreground,
        skin.typography.weights.medium,
        FontFamily::Named(&skin.typography.sans_family),
        TextAlign::Left,
    );
    if dot_rect.w > 0.0 && dot_rect.h > 0.0 {
        frame.quad(dot_rect, dot_rect.h * 0.5, Paint::Solid(accent));
    }
    draw_text(
        frame,
        &sample.value_text,
        value_rect,
        value_size,
        value_color,
        skin.typography.weights.semibold,
        FontFamily::Named(&skin.typography.mono_family),
        TextAlign::Left,
    );
}

fn bar_layout(inner: Rect, skin: &Skin) -> (Rect, Rect, Rect, f32, f32) {
    let gap = skin.spacing.xxs_dip.min(inner.h * 0.12).max(1.0);
    let bar_h = (inner.h * 0.34).max(BAR_MIN_HEIGHT_DIP).min(inner.h * 0.42);
    let row_h = (inner.h - bar_h - gap).max(0.0);
    // Bar 头部标签适当收敛字号并预留 48% 槽宽，确保 3 字母宽字形（如 `MEM`）零截断。
    let label_size = (skin.typography.metric_label_dip * 0.82)
        .min(row_h * 0.82)
        .max(6.0_f32.min(row_h));
    let value_size = (skin.typography.metric_value_dip * 0.92)
        .min(row_h * 0.86)
        .max(6.0_f32.min(row_h));
    let label_w = inner.w * 0.48;
    let val_w = (inner.w - label_w).max(0.0);
    let label_rect = Rect::new(inner.x, inner.y, label_w, row_h);
    let value_rect = Rect::new(inner.x + label_w, inner.y, val_w, row_h);
    let bar_rect = Rect::new(inner.x, inner.y + inner.h - bar_h, inner.w, bar_h);
    (label_rect, value_rect, bar_rect, label_size, value_size)
}

fn bar_header_label(
    sample: &MetricSample,
    label_w: f32,
    label_size: f32,
    inner_w: f32,
    skin: &Skin,
) -> &'static str {
    // 宽字形 3 字母 `MEM` 约需 2.65× 字号宽度；不足时主动退回单字母避免出现 `M...`。
    if label_w < label_size * 2.65 || inner_w < 58.0 * metric_font_scale(skin) {
        compact_tag(sample.kind)
    } else {
        sample.label
    }
}

fn draw_bar<'a>(
    frame: &mut Frame<'a>,
    inner: Rect,
    sample: &'a MetricSample,
    ratio: f32,
    accent: Color,
    bg_luminance: Option<f64>,
    skin: &'a Skin,
) {
    let (label_rect, value_rect, bar_rect, label_size, value_size) = bar_layout(inner, skin);
    let label_text = bar_header_label(sample, label_rect.w, label_size, inner.w, skin);

    draw_text(
        frame,
        label_text,
        label_rect,
        label_size,
        skin.colors.muted_foreground,
        skin.typography.weights.regular,
        FontFamily::Named(&skin.typography.sans_family),
        TextAlign::Left,
    );
    draw_text(
        frame,
        &sample.value_text,
        value_rect,
        value_size,
        skin.colors.foreground,
        skin.typography.weights.regular,
        FontFamily::Named(&skin.typography.mono_family),
        TextAlign::Right,
    );

    draw_progress_pill(frame, bar_rect, ratio, accent, bg_luminance, skin);
}

fn draw_ring<'a>(
    frame: &mut Frame<'a>,
    inner: Rect,
    sample: &'a MetricSample,
    ratio: f32,
    accent: Color,
    bg_luminance: Option<f64>,
    skin: &'a Skin,
) {
    let show_side_text = inner.w > inner.h * 1.35;
    let ring_d = if show_side_text {
        inner.h
    } else {
        inner.w.min(inner.h)
    };
    let ring_w = if show_side_text {
        (ring_d * 0.16)
            .max(skin.radius.focus_border_width_dip)
            .min(ring_d * 0.35)
    } else {
        (ring_d * 0.13)
            .max(skin.radius.focus_border_width_dip)
            .min(ring_d * 0.26)
    };
    let ring_rect = if show_side_text {
        Rect::new(inner.x, inner.y + (inner.h - ring_d) * 0.5, ring_d, ring_d)
    } else {
        Rect::new(
            inner.x + (inner.w - ring_d) * 0.5,
            inner.y + (inner.h - ring_d) * 0.5,
            ring_d,
            ring_d,
        )
    };

    frame.shape(
        ring_rect,
        Shape::Ring { width_dip: ring_w },
        Paint::Solid(skin.adaptive_progress_track(bg_luminance)),
    );
    if ratio > 0.001 {
        frame.shape(
            ring_rect,
            Shape::Arc {
                width_dip: ring_w,
                start: -FRAC_PI_2,
                sweep: ratio * TAU,
                round: true,
            },
            Paint::Solid(accent),
        );
    }

    if show_side_text {
        let gap = skin.spacing.xs_dip;
        let tx = ring_rect.x + ring_rect.w + gap;
        let tw = (inner.x + inner.w - tx).max(0.0);
        let label_h = inner.h * 0.44;
        let value_h = (inner.h - label_h).max(0.0);
        let label_size = skin
            .typography
            .metric_label_dip
            .min(label_h * 0.85)
            .max(6.0_f32.min(label_h));
        let value_size = skin
            .typography
            .metric_value_dip
            .min(value_h * 0.82)
            .max(6.0_f32.min(value_h));
        draw_text(
            frame,
            sample.label,
            Rect::new(tx, inner.y, tw, label_h),
            label_size,
            skin.colors.muted_foreground,
            skin.typography.weights.regular,
            FontFamily::Named(&skin.typography.sans_family),
            TextAlign::Left,
        );
        draw_text(
            frame,
            &sample.value_text,
            Rect::new(tx, inner.y + label_h, tw, value_h),
            value_size,
            skin.colors.foreground,
            skin.typography.weights.regular,
            FontFamily::Named(&skin.typography.mono_family),
            TextAlign::Left,
        );
    } else {
        let inner_d = (ring_d - ring_w * 2.0).max(0.0);
        let value_size = (inner_d * 0.42)
            .max(6.0_f32.min(inner_d))
            .min(skin.typography.metric_value_dip);
        draw_text(
            frame,
            &sample.value_text,
            ring_rect,
            value_size,
            skin.colors.foreground,
            skin.typography.weights.regular,
            FontFamily::Named(&skin.typography.mono_family),
            TextAlign::Center,
        );
    }
}

fn draw_spark<'a>(
    frame: &mut Frame<'a>,
    inner: Rect,
    sample: &'a MetricSample,
    ratio: f32,
    accent: Color,
    filled: bool,
    skin: &'a Skin,
) {
    let header_h = (inner.h * 0.42).min(
        skin.typography
            .metric_label_dip
            .max(skin.typography.metric_value_dip)
            + skin.spacing.xxs_dip,
    );
    let chart_gap = skin.spacing.xxs_dip.min(inner.h * 0.08);
    let chart = Rect::new(
        inner.x,
        inner.y + header_h + chart_gap,
        inner.w,
        (inner.h - header_h - chart_gap).max(0.0),
    );
    let label_size = (skin.typography.metric_label_dip * 0.82)
        .min(header_h * 0.84)
        .max(6.0_f32.min(header_h));
    let value_size = (skin.typography.metric_value_dip * 0.92)
        .min(header_h * 0.88)
        .max(6.0_f32.min(header_h));
    let label_w = inner.w * 0.45;
    let val_w = (inner.w - label_w).max(0.0);
    let label_text = bar_header_label(sample, label_w, label_size, inner.w, skin);

    draw_text(
        frame,
        label_text,
        Rect::new(inner.x, inner.y, label_w, header_h),
        label_size,
        skin.colors.muted_foreground,
        skin.typography.weights.regular,
        FontFamily::Named(&skin.typography.sans_family),
        TextAlign::Left,
    );
    draw_text(
        frame,
        &sample.value_text,
        Rect::new(inner.x + label_w, inner.y, val_w, header_h),
        value_size,
        skin.colors.foreground,
        skin.typography.weights.regular,
        FontFamily::Named(&skin.typography.mono_family),
        TextAlign::Right,
    );

    if chart.w <= 2.0 || chart.h <= 2.0 {
        return;
    }

    let stroke_w = if skin.high_contrast {
        skin.radius.focus_border_width_dip.max(1.0)
    } else {
        (skin.radius.border_width_dip * 1.4).max(1.0)
    };
    let top_min = chart.y + stroke_w * 0.5;
    let bottom = chart.y + chart.h;
    let usable_h = (bottom - top_min).max(1.0);

    let fallback = [ratio, ratio];
    let values = if sample.history.len() >= MIN_HISTORY_POINTS {
        &sample.history[..]
    } else {
        &fallback[..]
    };
    let samples = (chart.w.round() as usize).clamp(MIN_HISTORY_POINTS, SPARKLINE_MAX_SAMPLES);
    let points = sample_smooth_curve(chart, values, top_min, bottom, usable_h, samples);

    if filled {
        let fill_paint = if skin.high_contrast {
            Paint::Solid(hc_subtle_fill(skin))
        } else {
            Paint::Linear {
                from: [0.0, 0.0],
                to: [0.0, 1.0],
                stops: Gradient {
                    colors: [
                        with_alpha(accent, skin.colors.ring[3] / 2),
                        with_alpha(accent, skin.colors.selection[3]),
                        with_alpha(accent, skin.colors.border[3]),
                    ],
                    middle: 0.55,
                },
            }
        };
        draw_smooth_area(
            frame, chart, &points, fill_paint, accent, stroke_w, skin, false,
        );
    } else {
        draw_polyline(frame, chart, &points, accent, stroke_w, skin);
    }
}

fn draw_progress_pill(
    frame: &mut Frame<'_>,
    rect: Rect,
    ratio: f32,
    accent: Color,
    bg_luminance: Option<f64>,
    skin: &Skin,
) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    let r = rect.h * 0.5;
    frame.quad(
        rect,
        r,
        Paint::Solid(skin.adaptive_progress_track(bg_luminance)),
    );
    if ratio > 0.001 {
        let fill_w = (rect.w * ratio).clamp(rect.h.min(rect.w), rect.w);
        frame.quad(
            Rect::new(rect.x, rect.y, fill_w, rect.h),
            r,
            Paint::Solid(accent),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text<'a>(
    frame: &mut Frame<'a>,
    text: &'a str,
    bounds: Rect,
    size_dip: f32,
    color: Color,
    weight: u16,
    family: FontFamily<'a>,
    align: TextAlign,
) {
    if text.is_empty() || bounds.w <= 0.0 || bounds.h <= 0.0 || size_dip <= 0.0 {
        return;
    }
    frame.text_spec(TextSpec {
        text,
        bounds,
        size_dip,
        line_height_dip: Some(bounds.h),
        color,
        weight,
        family,
        align,
    });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use af_skin::BuiltinSkinId;

    use super::*;

    fn sample_metrics() -> Vec<MetricSample> {
        vec![
            MetricSample {
                kind: MetricItemKind::Cpu,
                label: "CPU",
                value_text: "34%".into(),
                ratio: 0.34,
                history: vec![0.2, 0.25, 0.4, 0.32, 0.34],
            },
            MetricSample {
                kind: MetricItemKind::Memory,
                label: "MEM",
                value_text: "62%".into(),
                ratio: 0.62,
                history: vec![0.58, 0.6, 0.61, 0.63, 0.62],
            },
            MetricSample {
                kind: MetricItemKind::Gpu,
                label: "GPU",
                value_text: "95%".into(),
                ratio: 0.95,
                history: vec![0.7, 0.8, 0.9, 0.95],
            },
        ]
    }

    #[test]
    fn layout_slots_handle_cycle_and_split_without_overlap() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let samples = sample_metrics();
        let rect = Rect::new(10.0, 4.0, 240.0, 32.0);

        let cycle = MetricsView::new(rect, &samples)
            .layout_mode(MetricLayout::Cycle)
            .active_index(4)
            .layout_slots(&skin);
        assert_eq!(cycle.len(), 1);
        assert_eq!(cycle[0].0, MetricItemKind::Memory);
        assert_eq!(cycle[0].1, rect);

        let split = MetricsView::new(rect, &samples)
            .layout_mode(MetricLayout::Split)
            .layout_slots(&skin);
        assert_eq!(split.len(), 3);
        for pair in split.windows(2) {
            assert!(pair[0].1.x + pair[0].1.w <= pair[1].1.x + 0.01);
        }
        let last = split[2].1;
        assert!((last.x + last.w - (rect.x + rect.w)).abs() < 0.01);
    }

    #[test]
    fn all_six_metric_styles_draw_and_return_hit_rects() {
        let styles = [
            MetricDisplayStyle::Compact,
            MetricDisplayStyle::Full,
            MetricDisplayStyle::Bar,
            MetricDisplayStyle::Ring,
            MetricDisplayStyle::Line,
            MetricDisplayStyle::Area,
        ];
        let samples = sample_metrics();
        let skins = [
            Skin::builtin(BuiltinSkinId::DarkFrosted),
            Skin::builtin(BuiltinSkinId::HighContrast),
        ];

        for skin in &skins {
            for style in styles {
                let mut frame = Frame::new(96, Duration::ZERO);
                let hits = MetricsView::new(Rect::new(0.0, 0.0, 260.0, 40.0), &samples)
                    .layout_mode(MetricLayout::Split)
                    .style(style)
                    .draw(&mut frame, skin);
                assert_eq!(hits.len(), 3);
                assert_eq!(hits[0].0, MetricItemKind::Cpu);
                assert_eq!(hits[2].0, MetricItemKind::Gpu);
            }
        }
        for kind in [
            MetricItemKind::Cpu,
            MetricItemKind::Memory,
            MetricItemKind::Gpu,
            MetricItemKind::ProcessMemory,
        ] {
            assert_eq!(
                metric_color(kind, 0.34, None, &skins[0]),
                skins[0].colors.accent
            );
            assert_eq!(
                metric_color(kind, 0.74, None, &skins[0]),
                skins[0].colors.accent
            );
            assert_eq!(
                metric_color(kind, 0.80, None, &skins[0]),
                skins[0].colors.warning
            );
            assert_eq!(
                metric_color(kind, 0.95, None, &skins[0]),
                skins[0].colors.danger
            );
            assert_eq!(
                metric_value_color(kind, 0.34, None, &skins[0]),
                skins[0].colors.foreground
            );
            assert_eq!(
                metric_value_color(kind, 0.80, None, &skins[0]),
                skins[0].colors.warning
            );
            assert_eq!(
                metric_value_color(kind, 0.95, None, &skins[0]),
                skins[0].colors.danger
            );
        }
        assert_eq!(
            metric_color(MetricItemKind::Network, 0.34, None, &skins[0]),
            skins[0].colors.accent
        );
        assert_eq!(
            metric_color(MetricItemKind::Network, 0.80, None, &skins[0]),
            skins[0].colors.accent
        );
        assert_eq!(
            metric_color(MetricItemKind::Network, 0.99, None, &skins[0]),
            skins[0].colors.accent
        );
        assert_eq!(
            metric_value_color(MetricItemKind::Network, 0.95, None, &skins[0]),
            skins[0].colors.foreground
        );
    }

    #[test]
    fn compact_tags_use_single_letters_and_fit_narrow_slots() {
        assert_eq!(compact_tag(MetricItemKind::Cpu), "C");
        assert_eq!(compact_tag(MetricItemKind::Memory), "M");
        assert_eq!(compact_tag(MetricItemKind::Gpu), "G");
        assert_eq!(compact_tag(MetricItemKind::ProcessMemory), "A");
        assert_eq!(compact_tag(MetricItemKind::Network), "N");

        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let sample = vec![MetricSample {
            kind: MetricItemKind::Memory,
            label: "MEM",
            value_text: "71%".into(),
            ratio: 0.71,
            history: vec![],
        }];
        let mut frame = Frame::new(144, Duration::ZERO);
        let hits = MetricsView::new(Rect::new(0.0, 0.0, 56.0, 40.0), &sample)
            .style(MetricDisplayStyle::Compact)
            .draw(&mut frame, &skin);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1.w, 56.0);
    }

    #[test]
    fn compact_narrow_split_and_vertical_taskbar_stay_within_bounds() {
        let skins = [
            Skin::builtin(BuiltinSkinId::DarkFrosted),
            Skin::builtin(BuiltinSkinId::HighContrast),
        ];
        let samples = sample_metrics();

        for skin in &skins {
            // Split 窄槽（inner.w = 23.0）与竖向任务栏（inner.w = 30.0）不 panic 且严格在界内。
            for inner in [
                Rect::new(2.0, 2.0, 23.0, 36.0),
                Rect::new(2.0, 2.0, 30.0, 36.0),
                Rect::new(1.5, 2.0, 12.0, 24.0),
            ] {
                let (tag_rect, val_rect, label_size, value_size) =
                    compact_layout(inner, "100%", skin);
                assert!(label_size.is_finite() && label_size > 0.0);
                assert!(value_size.is_finite() && value_size > 0.0);
                for rect in [tag_rect, val_rect] {
                    assert!(
                        [rect.x, rect.y, rect.w, rect.h]
                            .into_iter()
                            .all(f32::is_finite)
                    );
                    assert!(rect.w >= 0.0 && rect.h >= 0.0);
                    assert!(rect.x >= inner.x - 1e-4);
                    assert!(rect.x + rect.w <= inner.x + inner.w + 1e-4);
                    assert!(rect.y >= inner.y - 1e-4);
                    assert!(rect.y + rect.h <= inner.y + inner.h + 1e-4);
                }
                assert!(tag_rect.x + tag_rect.w <= val_rect.x + 1e-4);
            }

            // 56 DIP 窄槽在 Compact 最小槽宽 48 DIP 下退化为 1 个可读槽位；104 DIP 宽槽展示 2 个槽位。
            let mut split_frame = Frame::new(96, Duration::ZERO);
            let split_rect = Rect::new(0.0, 0.0, 56.0, 40.0);
            let split_hits = MetricsView::new(split_rect, &samples[..2])
                .layout_mode(MetricLayout::Split)
                .style(MetricDisplayStyle::Compact)
                .draw(&mut split_frame, skin);
            assert_eq!(split_hits.len(), 1);
            assert_eq!(split_hits[0].1, split_rect);

            let wide_rect = Rect::new(0.0, 0.0, 104.0, 40.0);
            let wide_hits = MetricsView::new(wide_rect, &samples[..2])
                .layout_mode(MetricLayout::Split)
                .style(MetricDisplayStyle::Compact)
                .draw(&mut split_frame, skin);
            assert_eq!(wide_hits.len(), 2);
            for &(_, slot) in &wide_hits {
                assert!(slot.x >= wide_rect.x - 1e-4);
                assert!(slot.x + slot.w <= wide_rect.x + wide_rect.w + 1e-4);
                assert!(slot.w >= COMPACT_MIN_SLOT_WIDTH_DIP);
            }

            // 竖向任务栏 34 DIP 槽位（inner.w ≈ 30 DIP）不 panic。
            let mut vertical_frame = Frame::new(96, Duration::ZERO);
            let vertical_rect = Rect::new(0.0, 0.0, 34.0, 40.0);
            let vertical_hits = MetricsView::new(vertical_rect, &samples[..1])
                .layout_mode(MetricLayout::Cycle)
                .style(MetricDisplayStyle::Compact)
                .draw(&mut vertical_frame, skin);
            assert_eq!(vertical_hits.len(), 1);
            assert_eq!(vertical_hits[0].1, vertical_rect);
        }
    }

    #[test]
    fn preferred_width_dip_scales_by_style_layout_count_and_font() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let expected_single = [
            (MetricDisplayStyle::Compact, (56.0, 48.0)),
            (MetricDisplayStyle::Full, (66.0, 50.0)),
            (MetricDisplayStyle::Bar, (82.0, 60.0)),
            (MetricDisplayStyle::Ring, (80.0, 38.0)),
            (MetricDisplayStyle::Line, (90.0, 64.0)),
            (MetricDisplayStyle::Area, (90.0, 64.0)),
        ];

        for (style, (exp_pref, exp_min)) in expected_single {
            assert_eq!(
                MetricsView::preferred_width_dip(0, MetricLayout::Cycle, style, &skin),
                (exp_pref, exp_min)
            );
            assert_eq!(
                MetricsView::preferred_width_dip(5, MetricLayout::Cycle, style, &skin),
                (exp_pref, exp_min)
            );
            assert_eq!(
                MetricsView::preferred_width_dip(0, MetricLayout::Split, style, &skin),
                (exp_pref, exp_min)
            );
            assert_eq!(
                MetricsView::preferred_width_dip(1, MetricLayout::Split, style, &skin),
                (exp_pref, exp_min)
            );

            // 物种 B 严丝合缝算宽：Split 3/4/5 项按「单格宽 × 指标数 + 间距」精确累加，不挤压裁切。
            for count in [3usize, 4, 5] {
                let (pref, min) =
                    MetricsView::preferred_width_dip(count, MetricLayout::Split, style, &skin);
                let raw_pref =
                    (exp_pref * count as f32 + skin.spacing.xs_dip * (count - 1) as f32).round();
                assert_eq!((pref, min), (raw_pref, exp_min));
                assert!(min <= pref);
            }
        }

        // 字号放大（125% = 17.5 DIP）时单槽首选与最小宽度同步等比放大。
        let mut big_skin = skin.clone();
        big_skin.typography.metric_value_dip = 17.5;
        let (big_pref, big_min) = MetricsView::preferred_width_dip(
            1,
            MetricLayout::Cycle,
            MetricDisplayStyle::Compact,
            &big_skin,
        );
        assert_eq!((big_pref, big_min), (70.0, 60.0));
        assert!((split_min_slot_width_dip(MetricDisplayStyle::Compact, &skin) - 48.0).abs() < 1e-4);
        assert!(
            (split_min_slot_width_dip(MetricDisplayStyle::Compact, &big_skin) - 48.0 * 1.15).abs()
                < 1e-4
        );
    }

    #[test]
    fn narrow_split_container_truncates_visible_slots_safely_without_overlap() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let five_samples = vec![
            MetricSample {
                kind: MetricItemKind::Cpu,
                label: "CPU",
                value_text: "34%".into(),
                ratio: 0.34,
                history: vec![0.2, 0.34],
            },
            MetricSample {
                kind: MetricItemKind::Memory,
                label: "MEM",
                value_text: "62%".into(),
                ratio: 0.62,
                history: vec![0.5, 0.62],
            },
            MetricSample {
                kind: MetricItemKind::Gpu,
                label: "GPU",
                value_text: "80%".into(),
                ratio: 0.80,
                history: vec![0.7, 0.80],
            },
            MetricSample {
                kind: MetricItemKind::ProcessMemory,
                label: "APP",
                value_text: "18%".into(),
                ratio: 0.18,
                history: vec![0.1, 0.18],
            },
            MetricSample {
                kind: MetricItemKind::Network,
                label: "NET",
                value_text: "12M".into(),
                ratio: 0.45,
                history: vec![0.3, 0.45],
            },
        ];

        let narrow_rect = Rect::new(4.0, 2.0, 68.0, 36.0);
        for (style, expected_count) in [
            (MetricDisplayStyle::Compact, 1usize),
            (MetricDisplayStyle::Ring, 2usize),
            (MetricDisplayStyle::Full, 1usize),
            (MetricDisplayStyle::Bar, 1usize),
            (MetricDisplayStyle::Line, 1usize),
            (MetricDisplayStyle::Area, 1usize),
        ] {
            let mut frame = Frame::new(96, Duration::ZERO);
            let slots = MetricsView::new(narrow_rect, &five_samples)
                .layout_mode(MetricLayout::Split)
                .style(style)
                .draw(&mut frame, &skin);
            assert_eq!(slots.len(), expected_count, "style {style:?}");
            for pair in slots.windows(2) {
                assert!(pair[0].1.x + pair[0].1.w <= pair[1].1.x + 1e-4);
            }
            for &(_, slot) in &slots {
                assert!(slot.w > 0.0);
                assert!(slot.x >= narrow_rect.x - 1e-4);
                assert!(slot.x + slot.w <= narrow_rect.x + narrow_rect.w + 1e-4);
            }
        }

        // 极窄于单个最小槽宽时仍至少保留 1 个槽位。
        let tiny_slots = MetricsView::new(Rect::new(0.0, 0.0, 18.0, 32.0), &five_samples)
            .layout_mode(MetricLayout::Split)
            .style(MetricDisplayStyle::Bar)
            .layout_slots(&skin);
        assert_eq!(tiny_slots.len(), 1);
        assert_eq!(tiny_slots[0].0, MetricItemKind::Cpu);
    }

    #[test]
    fn narrow_bar_line_area_header_degrades_label_to_single_letter() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let cpu = MetricSample {
            kind: MetricItemKind::Cpu,
            label: "CPU",
            value_text: "42%".into(),
            ratio: 0.42,
            history: vec![0.3, 0.42],
        };
        let app = MetricSample {
            kind: MetricItemKind::ProcessMemory,
            label: "APP",
            value_text: "18%".into(),
            ratio: 0.18,
            history: vec![0.1, 0.18],
        };

        // 100% 字号下窄槽退化为单字母，足够宽时保留 3 字母完整标签。
        let label_sz = skin.typography.metric_label_dip * 0.82;
        assert_eq!(bar_header_label(&cpu, 24.0, label_sz, 50.0, &skin), "C");
        assert_eq!(bar_header_label(&app, 21.0, label_sz, 44.0, &skin), "A");
        assert_eq!(bar_header_label(&cpu, 34.0, label_sz, 70.0, &skin), "CPU");
        assert_eq!(bar_header_label(&app, 36.0, label_sz, 74.0, &skin), "APP");

        // 125% 大字号阈值同步放大。
        let mut big_skin = skin.clone();
        big_skin.typography.metric_value_dip = 17.5;
        big_skin.typography.metric_label_dip = 17.5;
        let big_sz = big_skin.typography.metric_label_dip * 0.82;
        assert_eq!(bar_header_label(&cpu, 32.0, big_sz, 68.0, &big_skin), "C");
        assert_eq!(bar_header_label(&cpu, 42.0, big_sz, 88.0, &big_skin), "CPU");
    }

    #[test]
    fn full_and_bar_styles_have_distinct_layouts_and_non_overlapping_geometry() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let inner = Rect::new(4.0, 2.0, 64.0, 36.0);
        let (full_label, full_value, full_dot, full_label_sz, full_value_sz) =
            full_layout(inner, &skin);
        assert!(full_label.x + full_label.w <= full_dot.x + 1e-4);
        assert!(full_dot.w <= FULL_STATUS_DOT_MAX_DIP + 1e-4);
        assert!(full_label.y + full_label.h <= full_value.y + 1e-4);
        assert!(full_value.y + full_value.h <= inner.y + inner.h + 1e-4);
        assert!(full_value_sz > full_label_sz);

        // Compact 数值槽位宽应独立于数值字符长度，避免 % 与数字跳动引起水平抖动。
        let fixed_inner = Rect::new(2.0, 2.0, 80.0, 36.0);
        assert_eq!(
            compact_layout(fixed_inner, "5%", &skin),
            compact_layout(fixed_inner, "100%", &skin)
        );

        let (bar_label, bar_value, bar_rect, bar_label_sz, _) = bar_layout(inner, &skin);
        assert!(bar_label.x + bar_label.w <= bar_value.x + 1e-4);
        assert!(bar_label.y + bar_label.h <= bar_rect.y + 1e-4);
        assert!(bar_rect.h >= BAR_MIN_HEIGHT_DIP);
        assert!(bar_rect.y + bar_rect.h <= inner.y + inner.h + 1e-4);
        assert!(bar_rect.w >= inner.w - 1e-4);

        // Bar 样式标准单格宽（82 DIP）下 `MEM` 必须保留完整 3 字母不退化截断。
        let bar_slot_w =
            MetricsView::exact_width_dip(1, MetricLayout::Cycle, MetricDisplayStyle::Bar, &skin);
        let bar_inner = Rect::new(4.0, 2.0, bar_slot_w - 8.0, 40.0);
        let (mem_label_rect, _, _, mem_label_sz, _) = bar_layout(bar_inner, &skin);
        let mem_sample = MetricSample {
            kind: MetricItemKind::Memory,
            label: "MEM",
            value_text: "62%".into(),
            ratio: 0.62,
            history: vec![0.6, 0.62],
        };
        assert_eq!(
            bar_header_label(
                &mem_sample,
                mem_label_rect.w,
                mem_label_sz,
                bar_inner.w,
                &skin
            ),
            "MEM"
        );
        assert!(
            mem_label_rect.w >= mem_label_sz * 2.65,
            "MEM label_w {:.1} < 2.65 * {:.1}",
            mem_label_rect.w,
            mem_label_sz
        );
        let _ = bar_label_sz;
    }

    #[test]
    fn outer_framed_split_suppresses_inner_slot_outline_and_keeps_clean_hits() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let samples = sample_metrics();
        let mut frame = Frame::new(96, Duration::ZERO);
        let w = MetricsView::exact_width_dip(
            samples.len(),
            MetricLayout::Split,
            MetricDisplayStyle::Bar,
            &skin,
        );
        let hits = MetricsView::new(Rect::new(0.0, 0.0, w, 44.0), &samples)
            .layout_mode(MetricLayout::Split)
            .style(MetricDisplayStyle::Bar)
            .outer_framed(true)
            .bg_luminance(Some(0.02))
            .draw(&mut frame, &skin);
        assert_eq!(hits.len(), 3);
    }
}
