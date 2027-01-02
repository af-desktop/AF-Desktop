//! 任务栏计时器视图绘制实现：3 套可选视觉样式、番茄钟阶段微胶囊/轮次圆点与末 10 秒柔和呼吸脉冲。

use std::f32::consts::{FRAC_PI_2, TAU};

use af_contract::settings::{TimerSizeTier, TimerVisualStyle};
use af_render::{Color, FontFamily, Frame, Paint, Rect, Shape, TextAlign, TextSpec, with_alpha};
use af_skin::{ControlState, Skin};

use super::{STATUS_DOT_DIP, STATUS_DOT_GAP_DIP, TaskbarTimerView, timer_status_color};
use crate::snap_dip;

const PROGRESS_BAR_HEIGHT_DIP: f32 = 2.5;
const MIN_DIGITS_SIZE_DIP: f32 = 10.0;
const POMODORO_DUAL_ROW_MIN_H_DIP: f32 = 28.0;
const MAX_ROUND_DOTS: usize = 6;
const ROUND_DOT_DIP: f32 = 3.5;
const ROUND_DOT_GAP_DIP: f32 = 2.5;

impl<'a> TaskbarTimerView<'a> {
    /// 绘制任务栏计时器控件：静止态透明融入任务栏，支持 3 套视觉样式、番茄轮次与末 10 秒脉冲。
    pub fn draw(&self, frame: &mut Frame<'a>, skin: &'a Skin) {
        if !rect_is_valid(self.rect) {
            return;
        }
        let slot = Rect::new(
            snap_dip(self.rect.x),
            snap_dip(self.rect.y),
            snap_dip(self.rect.w),
            snap_dip(self.rect.h),
        );
        if slot.w <= 0.0 || slot.h <= 0.0 {
            return;
        }

        let status_color = skin.adaptive_indicator_color(
            timer_status_color(self.data, skin),
            self.bg_luminance,
            3.2,
        );
        let radius = skin.radius.md_dip.min(slot.w.min(slot.h) * 0.35);
        let progress = self.data.progress.map(|p| {
            if p.is_finite() {
                p.clamp(0.0, 1.0)
            } else {
                0.0
            }
        });
        let pulse = self.final_pulse_strength();

        // 1. 交互态胶囊底板/描边
        self.draw_interaction_plate(frame, slot, radius, skin);

        // 2. CapsuleFill（胶囊充能）：克制的强调色半透明柔光从左向右漫过胶囊底，不占额外高度
        if self.visual_style == TimerVisualStyle::CapsuleFill
            && self.tier == TimerSizeTier::Standard
        {
            self.draw_capsule_fill_backdrop(frame, slot, radius, progress, status_color, skin);
        }

        // 3. 末 10 秒呼吸脉冲（柔和克制的胶囊底光 + 微描边）
        if pulse > 0.005 {
            self.draw_final_pulse(frame, slot, radius, pulse, status_color, skin);
        }

        let digits_color = if self.data.is_running || self.data.is_completed || skin.high_contrast {
            skin.colors.foreground
        } else {
            skin.colors.muted_foreground
        };

        let pad_x = skin.spacing.xs_dip.min(slot.w * 0.14).max(0.0);
        let pad_y = skin.spacing.xxs_dip.min(slot.h * 0.10).max(0.0);

        // 后台其他模式运行指示小圆点
        if self.data.has_other_running && slot.w >= 20.0 && slot.h >= 16.0 {
            let dot = 4.5_f32;
            let dot_color = if skin.high_contrast {
                skin.colors.foreground
            } else {
                skin.adaptive_indicator_accent(self.bg_luminance, 3.2)
            };
            let dot_rect = Rect::new(
                snap_dip(slot.x + slot.w - dot - 3.0),
                snap_dip(slot.y + 3.0),
                dot,
                dot,
            );
            frame.quad(dot_rect, dot * 0.5, Paint::Solid(dot_color));
        }

        let inner = Rect::new(
            slot.x + pad_x,
            slot.y + pad_y,
            (slot.w - pad_x * 2.0).max(0.0),
            (slot.h - pad_y * 2.0).max(0.0),
        );
        if inner.w <= 1.0 || inner.h <= 1.0 {
            return;
        }

        let show_bottom_bar = self.tier == TimerSizeTier::Standard
            && progress.is_some()
            && (self.visual_style == TimerVisualStyle::MinimalLine
                || (self.visual_style == TimerVisualStyle::CapsuleFill && skin.high_contrast));
        let bar_h = if show_bottom_bar {
            PROGRESS_BAR_HEIGHT_DIP.min(inner.h * 0.22).max(1.5)
        } else {
            0.0
        };
        let bar_gap = if show_bottom_bar {
            skin.spacing.xxs_dip.min(inner.h * 0.08).max(0.0)
        } else {
            0.0
        };
        let content_h = (inner.h - bar_h - bar_gap).max(0.0);
        let content = Rect::new(inner.x, inner.y, inner.w, content_h);

        let show_pomodoro_meta = self.tier == TimerSizeTier::Standard
            && !self.vertical
            && self.data.is_pomodoro
            && !self.data.phase_badge.is_empty()
            && content.h >= POMODORO_DUAL_ROW_MIN_H_DIP
            && content.w >= 48.0;

        if content.w > 1.0 && content.h > 1.0 {
            if self.tier == TimerSizeTier::Compact {
                let font_size = skin
                    .typography
                    .metric_value_dip
                    .min(content.h * 0.85)
                    .max(MIN_DIGITS_SIZE_DIP.min(content.h));
                draw_digits(
                    frame,
                    &self.data.digits,
                    content,
                    font_size,
                    digits_color,
                    TextAlign::Center,
                    skin,
                );
            } else if self.vertical {
                let indicator_d = if self.visual_style == TimerVisualStyle::MiniRing {
                    snap_dip(content.w.min(content.h * 0.34)).max(8.0)
                } else {
                    snap_dip(STATUS_DOT_DIP.min(content.w * 0.45).min(content.h * 0.28)).max(3.0)
                };
                let ind_rect = Rect::new(
                    snap_dip(content.x + (content.w - indicator_d) * 0.5),
                    snap_dip(content.y + 1.0),
                    indicator_d,
                    indicator_d,
                );
                self.draw_leading_indicator(frame, ind_rect, progress, status_color, pulse, skin);
                let text_y = ind_rect.y + ind_rect.h + skin.spacing.xxs_dip;
                let text_h = (content.y + content.h - text_y).max(0.0);
                let text_rect = Rect::new(content.x, text_y, content.w, text_h);
                let font_size = skin
                    .typography
                    .metric_value_dip
                    .min(text_rect.h * 0.85)
                    .max(MIN_DIGITS_SIZE_DIP.min(text_rect.h));
                draw_digits(
                    frame,
                    &self.data.digits,
                    text_rect,
                    font_size,
                    digits_color,
                    TextAlign::Center,
                    skin,
                );
            } else if show_pomodoro_meta {
                // 双层番茄钟排布：上层指示器 + 时间数字，下层阶段微胶囊 + 已完成轮次圆点
                let _ = self.icon_image;
                let meta_h = (skin.typography.metric_label_dip * 1.15).min(content.h * 0.40);
                let row_gap = (skin.spacing.xxs_dip * 0.5).clamp(1.0, 2.0);
                let top_h = (content.h - meta_h - row_gap).max(MIN_DIGITS_SIZE_DIP);
                let top_rect = Rect::new(content.x, content.y, content.w, top_h);
                let meta_rect = Rect::new(
                    content.x,
                    snap_dip(content.y + content.h - meta_h),
                    content.w,
                    meta_h,
                );
                self.draw_horizontal_primary_row(
                    frame,
                    top_rect,
                    progress,
                    status_color,
                    digits_color,
                    pulse,
                    skin,
                );
                self.draw_pomodoro_meta_row(frame, meta_rect, status_color, skin);
            } else {
                let _ = self.icon_image;
                self.draw_horizontal_primary_row(
                    frame,
                    content,
                    progress,
                    status_color,
                    digits_color,
                    pulse,
                    skin,
                );
            }
        }

        if show_bottom_bar && let Some(p) = progress {
            let bar_y = snap_dip(inner.y + inner.h - bar_h);
            let bar_rect = Rect::new(inner.x, bar_y, inner.w, bar_h);
            let bar_radius = bar_h * 0.5;
            frame.quad(
                bar_rect,
                bar_radius,
                Paint::Solid(skin.adaptive_progress_track(self.bg_luminance)),
            );
            if p > 0.001 {
                let fill_w = (bar_rect.w * p).clamp(bar_h.min(bar_rect.w), bar_rect.w);
                frame.quad(
                    Rect::new(bar_rect.x, bar_rect.y, fill_w, bar_rect.h),
                    bar_radius,
                    Paint::Solid(status_color),
                );
                // MinimalLine 精修细节：运行中在进度条前端叠加柔和微高光端头点
                if self.visual_style == TimerVisualStyle::MinimalLine
                    && self.data.is_running
                    && !skin.high_contrast
                    && fill_w >= bar_h
                {
                    let tip_d = (bar_h + 0.5).min(bar_rect.h + 1.0);
                    let tip_x = (bar_rect.x + fill_w - tip_d * 0.5)
                        .clamp(bar_rect.x, bar_rect.x + bar_rect.w - tip_d);
                    let tip_y = bar_rect.y + (bar_rect.h - tip_d) * 0.5;
                    let tip_color =
                        with_alpha(skin.colors.foreground, (195.0 + pulse * 55.0) as u8);
                    frame.shape(
                        Rect::new(tip_x, tip_y, tip_d, tip_d),
                        Shape::Ellipse,
                        Paint::Solid(tip_color),
                    );
                }
            }
        }
    }

    fn draw_interaction_plate(
        &self,
        frame: &mut Frame<'a>,
        slot: Rect,
        radius: f32,
        skin: &'a Skin,
    ) {
        if self.state == ControlState::Rest {
            return;
        }
        let style = skin.control_state_style(self.state);
        if skin.high_contrast {
            if matches!(
                self.state,
                ControlState::Hover
                    | ControlState::Focus
                    | ControlState::Active
                    | ControlState::Pressed
            ) && let Some(border) = style.border
                && style.border_width_dip > 0.0
            {
                frame.quad(
                    slot,
                    radius,
                    Paint::Outline {
                        color: border,
                        width_dip: style.border_width_dip,
                    },
                );
            }
        } else {
            if let Some(fill) = style.fill {
                frame.quad(slot, radius, Paint::Solid(fill));
            }
            if let Some(border) = style.border
                && style.border_width_dip > 0.0
            {
                frame.quad(
                    slot,
                    radius,
                    Paint::Outline {
                        color: border,
                        width_dip: style.border_width_dip,
                    },
                );
            }
        }
    }

    fn draw_capsule_fill_backdrop(
        &self,
        frame: &mut Frame<'a>,
        slot: Rect,
        radius: f32,
        progress: Option<f32>,
        status_color: Color,
        skin: &'a Skin,
    ) {
        let track_alpha = if skin.is_dark { 18 } else { 14 };
        if !skin.high_contrast {
            frame.quad(
                slot,
                radius,
                Paint::Solid(with_alpha(skin.colors.foreground, track_alpha)),
            );
        }
        let Some(p) = progress else {
            return;
        };
        if p <= 0.001 {
            return;
        }
        let fill_w = (slot.w * p).clamp(radius.min(slot.w).max(2.0), slot.w);
        let fill_rect = Rect::new(slot.x, slot.y, fill_w, slot.h);
        if skin.high_contrast {
            frame.quad(
                slot,
                radius,
                Paint::Outline {
                    color: skin.colors.foreground,
                    width_dip: skin.radius.border_width_dip,
                },
            );
        } else {
            let fill_alpha = if self.data.is_completed {
                if skin.is_dark { 72 } else { 58 }
            } else if skin.is_dark {
                58
            } else {
                44
            };
            frame.quad(
                fill_rect,
                radius,
                Paint::Solid(with_alpha(status_color, fill_alpha)),
            );
            // 前沿克制亮线，让进度边界在任何壁纸上都清晰可读
            if p < 0.99 {
                let edge_x = snap_dip(fill_rect.x + fill_rect.w - 1.5);
                let edge_h = (slot.h - 8.0).max(6.0);
                let edge_y = snap_dip(slot.y + (slot.h - edge_h) * 0.5);
                frame.quad(
                    Rect::new(edge_x, edge_y, 1.5, edge_h),
                    0.75,
                    Paint::Solid(with_alpha(
                        status_color,
                        if skin.is_dark { 165 } else { 135 },
                    )),
                );
            }
        }
    }

    fn draw_final_pulse(
        &self,
        frame: &mut Frame<'a>,
        slot: Rect,
        radius: f32,
        pulse: f32,
        status_color: Color,
        skin: &'a Skin,
    ) {
        if skin.high_contrast {
            let width = skin.radius.border_width_dip + pulse;
            frame.quad(
                slot,
                radius,
                Paint::Outline {
                    color: skin.colors.foreground,
                    width_dip: width,
                },
            );
            return;
        }
        let pulse_color = if self.data.remaining_ms.is_some_and(|r| r <= 5_000) {
            skin.adaptive_indicator_color(skin.colors.warning, self.bg_luminance, 3.2)
        } else {
            status_color
        };
        let fill_alpha = (14.0 + pulse * 34.0).round() as u8;
        let border_alpha = (46.0 + pulse * 120.0).round() as u8;
        frame.quad(
            slot,
            radius,
            Paint::Solid(with_alpha(pulse_color, fill_alpha)),
        );
        frame.quad(
            slot,
            radius,
            Paint::Outline {
                color: with_alpha(pulse_color, border_alpha),
                width_dip: skin.radius.border_width_dip,
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_horizontal_primary_row(
        &self,
        frame: &mut Frame<'a>,
        area: Rect,
        progress: Option<f32>,
        status_color: Color,
        digits_color: Color,
        pulse: f32,
        skin: &'a Skin,
    ) {
        let is_ring = self.visual_style == TimerVisualStyle::MiniRing;
        let ind_d = if is_ring {
            snap_dip(area.h.min(area.w * 0.28).clamp(11.0, 17.0))
        } else {
            snap_dip(STATUS_DOT_DIP.min(area.h * 0.45).min(area.w * 0.2)).max(3.0)
        };
        let gap = STATUS_DOT_GAP_DIP.min(area.w * 0.12).max(2.0);
        let ind_y = snap_dip(area.y + (area.h - ind_d) * 0.5);
        let ind_rect = Rect::new(snap_dip(area.x), ind_y, ind_d, ind_d);
        self.draw_leading_indicator(frame, ind_rect, progress, status_color, pulse, skin);

        let text_x = ind_rect.x + ind_rect.w + gap;
        let text_w = (area.x + area.w - text_x).max(0.0);
        let text_rect = Rect::new(text_x, area.y, text_w, area.h);
        let font_size = skin
            .typography
            .metric_value_dip
            .min(text_rect.h * 0.88)
            .max(MIN_DIGITS_SIZE_DIP.min(text_rect.h));
        draw_digits(
            frame,
            &self.data.digits,
            text_rect,
            font_size,
            digits_color,
            TextAlign::Right,
            skin,
        );
    }

    fn draw_leading_indicator(
        &self,
        frame: &mut Frame<'a>,
        rect: Rect,
        progress: Option<f32>,
        status_color: Color,
        pulse: f32,
        skin: &'a Skin,
    ) {
        if self.visual_style != TimerVisualStyle::MiniRing {
            let dot_color = if pulse > 0.005 && !skin.high_contrast {
                with_alpha(status_color, (195.0 + pulse * 60.0).round() as u8)
            } else {
                status_color
            };
            frame.shape(rect, Shape::Ellipse, Paint::Solid(dot_color));
            return;
        }

        // 高精度矢量圆环进度弧 + 状态色内核
        let stroke = (rect.w * 0.17).clamp(1.6, 2.6);
        let track = skin.adaptive_progress_track(self.bg_luminance);
        frame.shape(rect, Shape::Ring { width_dip: stroke }, Paint::Solid(track));
        let sweep_ratio = progress.unwrap_or(if self.data.is_running { 0.65 } else { 0.0 });
        if sweep_ratio > 0.001 {
            frame.shape(
                rect,
                Shape::Arc {
                    width_dip: stroke,
                    start: -FRAC_PI_2,
                    sweep: sweep_ratio * TAU,
                    round: true,
                },
                Paint::Solid(status_color),
            );
        }
        let core_scale = 0.34 + pulse * 0.08;
        let core_d = (rect.w * core_scale).clamp(2.5, (rect.w - stroke * 2.2).max(2.5));
        let core_rect = Rect::new(
            rect.x + (rect.w - core_d) * 0.5,
            rect.y + (rect.h - core_d) * 0.5,
            core_d,
            core_d,
        );
        frame.shape(core_rect, Shape::Ellipse, Paint::Solid(status_color));
    }

    fn draw_pomodoro_meta_row(
        &self,
        frame: &mut Frame<'a>,
        area: Rect,
        status_color: Color,
        skin: &'a Skin,
    ) {
        let label_size = (skin.typography.metric_label_dip * 0.78)
            .min(area.h * 0.86)
            .max(area.h * 0.65);
        // 左侧阶段微胶囊（专注 / 短休 / 长休）
        let badge_w = (label_size * 2.3 + 6.0).min(area.w * 0.54).max(22.0);
        let badge_rect = Rect::new(snap_dip(area.x), snap_dip(area.y), badge_w, area.h);
        let badge_r = badge_rect.h * 0.5;
        let badge_fill = if skin.high_contrast {
            Paint::Outline {
                color: skin.colors.foreground,
                width_dip: skin.radius.border_width_dip,
            }
        } else {
            Paint::Solid(with_alpha(status_color, if skin.is_dark { 48 } else { 32 }))
        };
        frame.quad(badge_rect, badge_r, badge_fill);
        frame.text_spec(TextSpec {
            text: self.data.phase_badge,
            bounds: badge_rect,
            size_dip: label_size,
            line_height_dip: Some(badge_rect.h),
            color: if skin.high_contrast {
                skin.colors.foreground
            } else {
                status_color
            },
            weight: skin.typography.weights.medium,
            family: FontFamily::Named(&skin.typography.sans_family),
            align: TextAlign::Center,
        });

        // 右侧已完成专注轮次小圆点（如 ●●○○）
        let total = usize::from(self.data.long_break_every.clamp(1, MAX_ROUND_DOTS as u8));
        let done = (self.data.completed_focus_count as usize).min(total);
        let avail_w = (area.w - badge_w - 4.0).max(0.0);
        let dot_d = ROUND_DOT_DIP.min(area.h * 0.65).max(2.5);
        let gap = ROUND_DOT_GAP_DIP.min(avail_w * 0.1).max(1.5);
        let dots_total_w = dot_d * total as f32 + gap * total.saturating_sub(1) as f32;
        if dots_total_w <= avail_w + 0.5 {
            let start_x = snap_dip(area.x + area.w - dots_total_w);
            let dot_y = snap_dip(area.y + (area.h - dot_d) * 0.5);
            let empty_color = if skin.high_contrast {
                skin.colors.muted_foreground
            } else {
                skin.adaptive_progress_track(self.bg_luminance)
            };
            for idx in 0..total {
                let x = snap_dip(start_x + idx as f32 * (dot_d + gap));
                let paint = if idx < done {
                    Paint::Solid(status_color)
                } else {
                    Paint::Solid(empty_color)
                };
                frame.shape(Rect::new(x, dot_y, dot_d, dot_d), Shape::Ellipse, paint);
            }
        }
    }
}

fn rect_is_valid(rect: Rect) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
}

fn draw_digits<'a>(
    frame: &mut Frame<'a>,
    text: &'a str,
    bounds: Rect,
    font_size: f32,
    color: Color,
    align: TextAlign,
    skin: &'a Skin,
) {
    if text.is_empty() || !rect_is_valid(bounds) || !font_size.is_finite() || font_size <= 0.0 {
        return;
    }
    frame.text_spec(TextSpec {
        text,
        bounds,
        size_dip: font_size,
        line_height_dip: Some(bounds.h),
        color,
        weight: skin.typography.weights.semibold,
        family: FontFamily::Named(&skin.typography.mono_family),
        align,
    });
}
