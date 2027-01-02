//! 桌面媒体卡精致进度条与时间刻度（常态 2.5 DIP、悬停弹簧涨至 4.5 DIP、浮出唱头与预览时间胶囊，零 Win32）。

use af_render::{FontFamily, Frame, Paint, Rect as DipRect, TextAlign, TextSpec, with_alpha};
use af_skin::Skin;

use super::layout::CardLayout;

pub(in crate::native) const REST_TRACK_HEIGHT_DIP: f32 = 2.5;
pub(in crate::native) const HOVER_TRACK_HEIGHT_DIP: f32 = 4.5;
pub(in crate::native) const THUMB_MAX_RADIUS_DIP: f32 = 5.0;
const MINIMAL_LINE_HEIGHT_DIP: f32 = 2.0;

/// 桌面媒体卡进度条显示模式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::native) enum ProgressDisplayMode {
    /// 无媒体播放时隐藏进度条与时间刻度。
    #[default]
    Hidden,
    /// 存在媒体但无有效时长（如流媒体直播），退化为极简只读细线。
    MinimalLine,
    /// 有时长但当前源不支持 Seek，展示只读进度与等宽时间刻度。
    ReadOnly { position_ms: u64, duration_ms: u64 },
    /// 支持点击与拖拽预览并下发 SMTC `Seek`。
    Seekable { position_ms: u64, duration_ms: u64 },
}

/// 桌面媒体卡进度条单帧渲染参数。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::native) struct ProgressBarVisuals {
    pub mode: ProgressDisplayMode,
    /// `af_motion::Spring` 驱动的悬停/拖拽展开插值（`0.0..=1.0`）。
    pub hover_t: f32,
    /// 指针在进度槽上的归一化比例（悬停时间提示胶囊）。
    pub hover_ratio: Option<f32>,
    /// 是否处于按住拖拽预览态。
    pub dragging: bool,
    /// 拖拽实时预览比例。
    pub drag_ratio: Option<f32>,
    /// 封面流光底纹开启时的近似合成亮度（用于 HCT 自适应对比度）。
    pub bg_luminance: Option<f64>,
}

/// 将毫秒格式化为 `MM:SS`（超过 1 小时格式化为 `H:MM:SS`）。
pub(in crate::native) fn format_timestamp_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// 将指针逻辑 X 坐标映射为进度槽归一化比例（`0.0..=1.0`）。
pub(in crate::native) fn ratio_from_pointer_x(track: DipRect, x_dip: f32) -> f32 {
    if !track.w.is_finite() || track.w <= f32::EPSILON || !x_dip.is_finite() {
        return 0.0;
    }
    ((x_dip - track.x) / track.w).clamp(0.0, 1.0)
}

/// 将归一化比例转换为毫秒跳转目标（安全夹取到 `0..=duration_ms`）。
pub(in crate::native) fn seek_ms_from_ratio(duration_ms: u64, ratio: f32) -> u64 {
    if duration_ms == 0 || !ratio.is_finite() {
        return 0;
    }
    let clamped = f64::from(ratio.clamp(0.0, 1.0));
    ((duration_ms as f64) * clamped)
        .round()
        .clamp(0.0, duration_ms as f64) as u64
}

/// 计算当前悬停插值对应的进度槽高度（`2.5 -> 4.5 DIP`）。
pub(in crate::native) fn track_height_dip(hover_t: f32) -> f32 {
    let t = if hover_t.is_finite() {
        hover_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    REST_TRACK_HEIGHT_DIP + (HOVER_TRACK_HEIGHT_DIP - REST_TRACK_HEIGHT_DIP) * t
}

fn clamp_ratio(raw: f32) -> f32 {
    if raw.is_finite() {
        raw.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// 在卡片内容帧内绘制进度条、两端等宽时间刻度、唱头圆点与悬停时间预览胶囊。
pub(in crate::native) fn draw_progress_bar<'a>(
    frame: &mut Frame<'a>,
    layout: &CardLayout,
    skin: &'a Skin,
    visuals: &ProgressBarVisuals,
) {
    let track = layout.progress_track_rect;
    if track.w <= 0.0 || track.h <= 0.0 {
        return;
    }
    match visuals.mode {
        ProgressDisplayMode::Hidden => {}
        ProgressDisplayMode::MinimalLine => {
            let cy = track.y + track.h * 0.5;
            let bar = DipRect::new(
                track.x,
                cy - MINIMAL_LINE_HEIGHT_DIP * 0.5,
                track.w,
                MINIMAL_LINE_HEIGHT_DIP,
            );
            frame.quad(
                bar,
                MINIMAL_LINE_HEIGHT_DIP * 0.5,
                Paint::Solid(skin.adaptive_progress_track(visuals.bg_luminance)),
            );
        }
        ProgressDisplayMode::ReadOnly {
            position_ms,
            duration_ms,
        }
        | ProgressDisplayMode::Seekable {
            position_ms,
            duration_ms,
        } => {
            if duration_ms == 0 {
                return;
            }
            let seekable = matches!(visuals.mode, ProgressDisplayMode::Seekable { .. });
            let hover_t = if seekable && visuals.hover_t.is_finite() {
                visuals.hover_t.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let live_ratio = (position_ms.min(duration_ms) as f64 / duration_ms as f64) as f32;
            let ratio = if seekable && visuals.dragging {
                visuals.drag_ratio.map_or(live_ratio, clamp_ratio)
            } else {
                clamp_ratio(live_ratio)
            };
            let display_ms = if seekable && visuals.dragging {
                seek_ms_from_ratio(duration_ms, ratio)
            } else {
                position_ms.min(duration_ms)
            };

            let time_size = skin.typography.caption_dip;
            let time_color = if (seekable && visuals.dragging) || skin.high_contrast {
                skin.colors.foreground
            } else {
                skin.colors.muted_foreground
            };
            let left_label = format_timestamp_ms(display_ms);
            let right_label = format_timestamp_ms(duration_ms);
            draw_time_label(
                frame,
                layout.progress_left_time_rect,
                left_label,
                time_size,
                time_color,
                TextAlign::Left,
                skin,
            );
            draw_time_label(
                frame,
                layout.progress_right_time_rect,
                right_label,
                time_size,
                time_color,
                TextAlign::Right,
                skin,
            );

            let cy = track.y + track.h * 0.5;
            let bar_h = if seekable {
                track_height_dip(hover_t)
            } else {
                REST_TRACK_HEIGHT_DIP
            };
            let bar_rect = DipRect::new(track.x, cy - bar_h * 0.5, track.w, bar_h);
            let bar_radius = bar_h * 0.5;

            if !skin.high_contrast {
                let bed = skin.adaptive_progress_bed(visuals.bg_luminance);
                if bed[3] > 0 {
                    let pad = 0.75_f32;
                    frame.quad(
                        DipRect::new(
                            bar_rect.x - pad,
                            bar_rect.y - pad,
                            bar_rect.w + pad * 2.0,
                            bar_rect.h + pad * 2.0,
                        ),
                        bar_radius + pad,
                        Paint::Solid(bed),
                    );
                }
            }

            frame.quad(
                bar_rect,
                bar_radius,
                Paint::Solid(skin.adaptive_progress_track(visuals.bg_luminance)),
            );

            let fill_w = (bar_rect.w * ratio).clamp(0.0, bar_rect.w);
            if fill_w > 0.0 {
                let rendered_w = fill_w.max(bar_h).min(bar_rect.w);
                let fill_color = skin.adaptive_vivid_indicator_accent(visuals.bg_luminance, 3.8);
                frame.quad(
                    DipRect::new(bar_rect.x, bar_rect.y, rendered_w, bar_rect.h),
                    bar_radius,
                    Paint::Solid(fill_color),
                );
            }

            if seekable && hover_t > 0.02 {
                let thumb_r = THUMB_MAX_RADIUS_DIP * hover_t;
                let thumb_x =
                    (bar_rect.x + bar_rect.w * ratio).clamp(bar_rect.x, bar_rect.x + bar_rect.w);
                let thumb_rect = DipRect::new(
                    thumb_x - thumb_r,
                    cy - thumb_r,
                    thumb_r * 2.0,
                    thumb_r * 2.0,
                );
                let thumb_color = skin.adaptive_vivid_indicator_accent(visuals.bg_luminance, 4.5);
                let halo_color = if skin.high_contrast {
                    skin.colors.foreground
                } else {
                    skin.adaptive_contrast_halo(thumb_color)
                };
                frame.quad(
                    DipRect::new(
                        thumb_rect.x - 1.0,
                        thumb_rect.y - 1.0,
                        thumb_rect.w + 2.0,
                        thumb_rect.h + 2.0,
                    ),
                    thumb_r + 1.0,
                    Paint::Solid(with_alpha(
                        halo_color,
                        (f32::from(halo_color[3]) * hover_t).round() as u8,
                    )),
                );
                frame.quad(
                    thumb_rect,
                    thumb_r,
                    Paint::Solid(with_alpha(
                        thumb_color,
                        (f32::from(thumb_color[3]) * hover_t).round() as u8,
                    )),
                );
            }

            if seekable
                && hover_t > 0.05
                && let Some(raw_hr) = visuals.hover_ratio
            {
                let hr = clamp_ratio(raw_hr);
                let preview_text = format_timestamp_ms(seek_ms_from_ratio(duration_ms, hr));
                draw_hover_time_pill(frame, layout, skin, &preview_text, hr, hover_t);
            }
        }
    }
}

fn draw_time_label(
    frame: &mut Frame<'_>,
    rect: DipRect,
    text: String,
    size_dip: f32,
    color: [u8; 4],
    align: TextAlign,
    skin: &Skin,
) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    frame.text_spec_owned(
        text,
        TextSpec {
            text: "",
            bounds: rect,
            size_dip,
            line_height_dip: Some(rect.h),
            color,
            weight: skin.typography.weights.medium,
            family: FontFamily::Monospace,
            align,
        },
    );
}

fn draw_hover_time_pill(
    frame: &mut Frame<'_>,
    layout: &CardLayout,
    skin: &Skin,
    label: &str,
    ratio: f32,
    alpha_t: f32,
) {
    let size_dip = skin.typography.caption_dip;
    let char_w = size_dip * 0.62;
    let pad_x = skin.spacing.sm_dip;
    let pill_w = ((label.chars().count() as f32) * char_w + pad_x * 2.0)
        .max(36.0)
        .min(layout.content.w);
    let pill_h = (size_dip * 1.45).max(18.0);
    let target_cx = layout.progress_track_rect.x + layout.progress_track_rect.w * ratio;
    let min_x = layout.content.x;
    let max_x = (layout.content.x + layout.content.w - pill_w).max(min_x);
    let pill_x = (target_cx - pill_w * 0.5).clamp(min_x, max_x).round();
    let pill_y = (layout.progress_row_rect.y - pill_h - 3.0)
        .max(layout.outer.y)
        .round();
    let pill_rect = DipRect::new(pill_x, pill_y, pill_w, pill_h);
    let radius = skin.radius.sm_dip.min(pill_h * 0.5);
    let base_alpha = skin.colors.popover[3].max(228);
    let bg_alpha = (f32::from(base_alpha) * alpha_t).round().clamp(0.0, 255.0) as u8;
    let border_alpha = (f32::from(skin.colors.border[3]) * alpha_t)
        .round()
        .clamp(0.0, 255.0) as u8;
    let fg_alpha = (f32::from(skin.colors.popover_foreground[3]) * alpha_t)
        .round()
        .clamp(0.0, 255.0) as u8;

    frame.quad(
        pill_rect,
        radius,
        Paint::Solid(with_alpha(skin.colors.popover, bg_alpha)),
    );
    frame.quad(
        pill_rect,
        radius,
        Paint::Outline {
            color: with_alpha(skin.colors.border, border_alpha),
            width_dip: skin.radius.border_width_dip,
        },
    );
    frame.text_spec_owned(
        label.to_owned(),
        TextSpec {
            text: "",
            bounds: pill_rect,
            size_dip,
            line_height_dip: Some(pill_h),
            color: with_alpha(skin.colors.popover_foreground, fg_alpha),
            weight: skin.typography.weights.medium,
            family: FontFamily::Monospace,
            align: TextAlign::Center,
        },
    );
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use af_skin::BuiltinSkinId;

    use super::*;
    use crate::native::desktop_card::layout::{
        LYRICS_HEIGHT_DIP, LYRICS_WIDTH_DIP, compute_layout,
    };

    #[test]
    fn format_ratio_seek_and_height_helpers() {
        assert_eq!(format_timestamp_ms(0), "00:00");
        assert_eq!(format_timestamp_ms(84_000), "01:24");
        assert_eq!(format_timestamp_ms(225_000), "03:45");
        assert_eq!(format_timestamp_ms(3_661_000), "1:01:01");

        let track = DipRect::new(60.0, 300.0, 200.0, 16.0);
        assert_eq!(ratio_from_pointer_x(track, 20.0), 0.0);
        assert_eq!(ratio_from_pointer_x(track, 160.0), 0.5);
        assert_eq!(ratio_from_pointer_x(track, 400.0), 1.0);
        assert_eq!(ratio_from_pointer_x(track, f32::NAN), 0.0);

        assert_eq!(seek_ms_from_ratio(200_000, -0.5), 0);
        assert_eq!(seek_ms_from_ratio(200_000, 0.5), 100_000);
        assert_eq!(seek_ms_from_ratio(200_000, 1.5), 200_000);
        assert_eq!(seek_ms_from_ratio(0, 0.5), 0);

        assert_eq!(track_height_dip(0.0), REST_TRACK_HEIGHT_DIP);
        assert_eq!(track_height_dip(1.0), HOVER_TRACK_HEIGHT_DIP);
        assert!((track_height_dip(0.5) - 3.5).abs() < 1e-4);
    }

    #[test]
    fn draw_progress_bar_handles_all_four_modes_without_panic() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let layout = compute_layout([LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &skin);
        let modes = [
            ProgressBarVisuals::default(),
            ProgressBarVisuals {
                mode: ProgressDisplayMode::MinimalLine,
                ..Default::default()
            },
            ProgressBarVisuals {
                mode: ProgressDisplayMode::ReadOnly {
                    position_ms: 84_000,
                    duration_ms: 225_000,
                },
                hover_t: 1.0,
                hover_ratio: Some(0.5),
                ..Default::default()
            },
            ProgressBarVisuals {
                mode: ProgressDisplayMode::Seekable {
                    position_ms: 84_000,
                    duration_ms: 225_000,
                },
                hover_t: 1.0,
                hover_ratio: Some(0.58),
                dragging: true,
                drag_ratio: Some(0.58),
                bg_luminance: Some(0.18),
            },
        ];
        for visuals in modes {
            let mut frame = Frame::new(96, Duration::ZERO);
            draw_progress_bar(&mut frame, &layout, &skin, &visuals);
        }
    }
}
