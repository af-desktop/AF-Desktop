//! 桌面计时器卡片扩展子区绘制（快捷时长预设胶囊、番茄轮次预览与正计时计次滚动列表）。

use af_render::{
    Color, FontFamily, Frame, Layer, Paint, Rect as DipRect, Shape, TextAlign, TextSpec, with_alpha,
};
use af_skin::Skin;

use super::{
    laps::QUICK_PRESET_LABELS,
    layout::TimerCardLayout,
    motion::viewport_edge_alpha,
    render::{TimerCardContent, scale_alpha},
};

const LAP_ROW_H_DIP: f32 = 22.0;
const LAP_HEADER_H_DIP: f32 = 24.0;
const LAP_EDGE_FADE_DIP: f32 = 12.0;
const MAX_ROUND_DOTS: usize = 6;

pub(super) fn draw_preset_pills<'a>(
    frame: &mut Frame<'a>,
    layout: &TimerCardLayout,
    skin: &'a Skin,
    content: &'a TimerCardContent<'a>,
    status_color: Color,
    sans: FontFamily<'a>,
) {
    let alpha = content.motion.presets_alpha;
    let dy = content.motion.presets_offset_y;
    for (idx, base_rect) in layout.preset_rects.iter().enumerate() {
        let rect = DipRect::new(base_rect.x, base_rect.y + dy, base_rect.w, base_rect.h);
        let hovered = content.hovered_preset == Some(idx);
        let radius = rect.h * 0.5;
        let fill = if hovered {
            with_alpha(status_color, if skin.is_dark { 58 } else { 38 })
        } else {
            with_alpha(skin.colors.foreground, if skin.is_dark { 20 } else { 14 })
        };
        frame.quad(rect, radius, Paint::Solid(scale_alpha(fill, alpha)));
        if hovered || skin.high_contrast {
            frame.quad(
                rect,
                radius,
                Paint::Outline {
                    color: scale_alpha(
                        if skin.high_contrast {
                            skin.colors.foreground
                        } else {
                            with_alpha(status_color, 130)
                        },
                        alpha,
                    ),
                    width_dip: skin.radius.border_width_dip,
                },
            );
        }
        frame.text_spec(TextSpec {
            text: QUICK_PRESET_LABELS[idx],
            bounds: rect,
            size_dip: skin.typography.caption_dip.min(11.5),
            line_height_dip: Some(rect.h),
            color: scale_alpha(
                if hovered {
                    skin.colors.foreground
                } else {
                    skin.colors.muted_foreground
                },
                alpha,
            ),
            weight: skin.typography.weights.medium,
            family: sans,
            align: TextAlign::Center,
        });
    }
}

pub(super) fn draw_pomodoro_extra<'a>(
    frame: &mut Frame<'a>,
    rect: DipRect,
    skin: &'a Skin,
    content: &'a TimerCardContent<'a>,
    status_color: Color,
    sans: FontFamily<'a>,
) {
    let alpha = content.motion.extra_alpha;
    let total = usize::from(
        content
            .display
            .long_break_every
            .clamp(1, MAX_ROUND_DOTS as u8),
    );
    let done = (content.display.completed_focus_count as usize).min(total);
    let dot_d = 7.0_f32;
    let gap = 6.0_f32;
    let total_w = dot_d * total as f32 + gap * total.saturating_sub(1) as f32;
    let start_x = rect.x + (rect.w - total_w) * 0.5;
    let dot_y = rect.y + 4.0;
    for idx in 0..total {
        let color = if idx < done {
            status_color
        } else {
            skin.colors.progress_track
        };
        frame.shape(
            DipRect::new(start_x + idx as f32 * (dot_d + gap), dot_y, dot_d, dot_d),
            Shape::Ellipse,
            Paint::Solid(scale_alpha(color, alpha)),
        );
    }
    if let Some(preview) = content.next_phase_preview {
        let text_y = dot_y + dot_d + 6.0;
        let text_h = (rect.y + rect.h - text_y).max(14.0);
        frame.text_spec(TextSpec {
            text: preview,
            bounds: DipRect::new(rect.x, text_y, rect.w, text_h),
            size_dip: skin.typography.caption_dip.min(11.5),
            line_height_dip: Some(text_h),
            color: scale_alpha(skin.colors.muted_foreground, alpha),
            weight: skin.typography.weights.regular,
            family: sans,
            align: TextAlign::Center,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_stopwatch_laps<'a>(
    frame: &mut Frame<'a>,
    layout: &TimerCardLayout,
    rect: DipRect,
    skin: &'a Skin,
    content: &'a TimerCardContent<'a>,
    sans: FontFamily<'a>,
    mono: FontFamily<'a>,
) {
    let alpha = content.motion.extra_alpha;
    frame.quad(
        rect,
        skin.radius.md_dip,
        Paint::Solid(scale_alpha(
            with_alpha(skin.colors.foreground, if skin.is_dark { 14 } else { 10 }),
            alpha,
        )),
    );
    let header_rect = DipRect::new(
        rect.x + 8.0,
        rect.y + 2.0,
        (rect.w - 56.0).max(40.0),
        LAP_HEADER_H_DIP,
    );
    frame.text_spec(TextSpec {
        text: "计次记录",
        bounds: header_rect,
        size_dip: skin.typography.caption_dip.min(11.0),
        line_height_dip: Some(header_rect.h),
        color: scale_alpha(skin.colors.muted_foreground, alpha),
        weight: skin.typography.weights.medium,
        family: sans,
        align: TextAlign::Left,
    });
    if let Some(clear_base) = layout.clear_laps_rect {
        let clear_rect = DipRect::new(
            clear_base.x,
            clear_base.y + content.motion.extra_offset_y,
            clear_base.w,
            clear_base.h,
        );
        let clear_color = if content.laps.is_empty() {
            with_alpha(skin.colors.muted_foreground, 110)
        } else if content.hovered_clear_laps {
            skin.colors.foreground
        } else {
            skin.colors.muted_foreground
        };
        frame.text_spec(TextSpec {
            text: "清空",
            bounds: clear_rect,
            size_dip: skin.typography.caption_dip.min(11.0),
            line_height_dip: Some(clear_rect.h),
            color: scale_alpha(clear_color, alpha),
            weight: skin.typography.weights.medium,
            family: sans,
            align: TextAlign::Center,
        });
    }

    let list_vp = DipRect::new(
        rect.x + 6.0,
        rect.y + LAP_HEADER_H_DIP,
        (rect.w - 12.0).max(1.0),
        (rect.h - LAP_HEADER_H_DIP - 4.0).max(1.0),
    );
    if content.laps.is_empty() {
        frame.text_spec(TextSpec {
            text: "点击下方计次记录单圈",
            bounds: list_vp,
            size_dip: skin.typography.caption_dip.min(11.0),
            line_height_dip: Some(list_vp.h),
            color: scale_alpha(with_alpha(skin.colors.muted_foreground, 160), alpha),
            weight: skin.typography.weights.regular,
            family: sans,
            align: TextAlign::Center,
        });
        return;
    }

    let mut list_frame = Frame::new(frame.dpi, frame.time);
    for (row_idx, entry) in content.laps.iter().enumerate() {
        let ry = list_vp.y + row_idx as f32 * LAP_ROW_H_DIP - content.laps_scroll_dip;
        if ry + LAP_ROW_H_DIP < list_vp.y - 4.0 || ry > list_vp.y + list_vp.h + 4.0 {
            continue;
        }
        let edge_fade = viewport_edge_alpha(ry + LAP_ROW_H_DIP * 0.5, list_vp, LAP_EDGE_FADE_DIP);
        let row_alpha = alpha * edge_fade;
        if row_alpha <= 0.01 {
            continue;
        }
        let col_idx = list_vp.w * 0.18;
        let col_split = list_vp.w * 0.42;
        let col_total = (list_vp.w - col_idx - col_split).max(24.0);
        list_frame.text_spec(TextSpec {
            text: entry.index_text.as_str(),
            bounds: DipRect::new(list_vp.x, ry, col_idx, LAP_ROW_H_DIP),
            size_dip: skin.typography.caption_dip.min(11.0),
            line_height_dip: Some(LAP_ROW_H_DIP),
            color: scale_alpha(skin.colors.muted_foreground, row_alpha),
            weight: skin.typography.weights.medium,
            family: mono,
            align: TextAlign::Left,
        });
        list_frame.text_spec(TextSpec {
            text: entry.split_text.as_str(),
            bounds: DipRect::new(list_vp.x + col_idx, ry, col_split, LAP_ROW_H_DIP),
            size_dip: skin.typography.caption_dip.min(11.0),
            line_height_dip: Some(LAP_ROW_H_DIP),
            color: scale_alpha(skin.colors.accent, row_alpha),
            weight: skin.typography.weights.regular,
            family: mono,
            align: TextAlign::Center,
        });
        list_frame.text_spec(TextSpec {
            text: entry.total_text.as_str(),
            bounds: DipRect::new(
                list_vp.x + col_idx + col_split,
                ry,
                col_total,
                LAP_ROW_H_DIP,
            ),
            size_dip: skin.typography.caption_dip.min(11.0),
            line_height_dip: Some(LAP_ROW_H_DIP),
            color: scale_alpha(skin.colors.foreground, row_alpha),
            weight: skin.typography.weights.semibold,
            family: mono,
            align: TextAlign::Right,
        });
    }
    frame.layer(Layer::new(list_vp), list_frame, None);
}
