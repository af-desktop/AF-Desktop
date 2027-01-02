//! 9 款精修频谱样式实现（全支持横/竖双方向，无硬编码裸色值）。

use std::f32::consts::FRAC_PI_2;

use af_render::{Color, Effect, EffectSource, Frame, Layer, Paint};
use af_skin::{Hct, Skin};

use super::params::{
    AreaParams, BarsParams, DotsParams, MatrixLedParams, MirroredBarsParams, SegmentShadowParams,
    SiriWaveParams, VfdMeterParams, WaveformParams,
};
use super::{
    AxisCanvas, MAX_BANDS, PEAK_GAP_EPS, SETTLE_EPS, SpectrumColorMode, SpectrumOrientation,
    SpectrumView, block_grid_metrics, dense_bar_metrics, dots_metrics, draw_smooth_area_oriented,
    matrix_metrics, resample_bands, sample_smooth_curve_oriented, silence_baseline_dip,
    straight_to_rgb_f32, three_stop_gradient,
};
use crate::{blend_rgb, hc_subtle_fill, with_alpha};

pub(super) fn vfd_zone_palette(
    color_mode: SpectrumColorMode,
    skin: &Skin,
) -> (Color, Color, Color) {
    if skin.high_contrast {
        (skin.colors.accent, skin.colors.warning, skin.colors.danger)
    } else if color_mode == SpectrumColorMode::Monochrome {
        let fg = skin.colors.foreground;
        (
            with_alpha(fg, 185),
            with_alpha(fg, 230),
            skin.monochrome_peak_color(),
        )
    } else {
        let pal = skin.accent_palette();
        (pal.primary, pal.analogous_warm, pal.peak_accent)
    }
}

pub(super) fn peak_accent_color(color_mode: SpectrumColorMode, skin: &Skin) -> Color {
    if skin.high_contrast {
        skin.colors.primary
    } else if color_mode == SpectrumColorMode::Monochrome {
        skin.monochrome_peak_color()
    } else {
        skin.accent_palette().peak_accent
    }
}

impl<'a> SpectrumView<'a> {
    pub(super) fn spectrum_base_color(&self, skin: &Skin) -> Color {
        if skin.high_contrast || self.color_mode == SpectrumColorMode::Monochrome {
            return skin.colors.foreground;
        }
        let mut hct = Hct::from_rgba(skin.accent_palette().primary);
        if skin.is_dark {
            hct.tone = hct.tone.max(68.0);
        } else {
            hct.tone = hct.tone.min(44.0);
        }
        hct.to_rgba(255)
    }

    pub(super) fn draw_area(
        &self,
        frame: &mut Frame<'_>,
        skin: &Skin,
        axis: AxisCanvas,
        levels: &[f32],
        params: &AreaParams,
    ) {
        let base = self.spectrum_base_color(skin);
        let edge_w = if skin.high_contrast {
            skin.radius.focus_border_width_dip.max(1.0)
        } else {
            params.edge_width_dip.max(1.0)
        };
        let base_pad = edge_w * 0.5 + 1.0;
        let top_pad = edge_w * 0.5 + 0.5;
        let usable_cross = (axis.cross - base_pad - top_pad).max(1.0);
        let samples = (axis.main.round() as usize).clamp(params.min_samples, params.max_samples);
        let all_idle = levels.iter().all(|&v| v <= SETTLE_EPS);
        let floor_ratio = if self.playing {
            let silence_cross = silence_baseline_dip(axis.cross).max(base_pad);
            ((silence_cross - base_pad).max(0.0) / usable_cross).min(0.20)
        } else {
            0.0
        };
        let mut floored = [0.0_f32; MAX_BANDS];
        for (dst, &v) in floored[..levels.len()].iter_mut().zip(levels.iter()) {
            *dst = v.max(floor_ratio);
        }
        let points = if params.sharp_peaks {
            // 吸收原版 AFMB 经验：直接按频段位置分段折线，保留清晰尖锐鼓点峰。
            let n = levels.len();
            let last = (n.saturating_sub(1)).max(1) as f32;
            floored[..n]
                .iter()
                .enumerate()
                .map(|(i, &ratio)| {
                    let u = if n <= 1 { 0.5 } else { i as f32 / last };
                    match axis.orientation {
                        SpectrumOrientation::Horizontal => {
                            let bottom = (axis.rect.y + axis.rect.h - base_pad).max(axis.rect.y);
                            let top_min = (axis.rect.y + top_pad).min(bottom);
                            [
                                axis.rect.x + axis.rect.w * u,
                                (bottom - usable_cross * ratio).clamp(top_min, bottom),
                            ]
                        }
                        SpectrumOrientation::Vertical => {
                            let left = (axis.rect.x + base_pad).min(axis.rect.x + axis.rect.w);
                            let right_max = (axis.rect.x + axis.rect.w - top_pad).max(left);
                            [
                                (left + usable_cross * ratio).clamp(left, right_max),
                                axis.rect.y + axis.rect.h * u,
                            ]
                        }
                    }
                })
                .collect()
        } else {
            sample_smooth_curve_oriented(
                axis,
                &floored[..levels.len()],
                base_pad,
                usable_cross,
                samples,
            )
        };

        let (from, to) = axis.grad_top_to_base();
        let fill_paint = if skin.high_contrast {
            Paint::Solid(hc_subtle_fill(skin))
        } else {
            Paint::Linear {
                from,
                to,
                stops: three_stop_gradient(
                    [
                        with_alpha(base, params.fill_top_alpha),
                        with_alpha(base, params.fill_mid_alpha),
                        with_alpha(base, params.fill_bottom_alpha),
                    ],
                    params.fill_middle_stop,
                ),
            }
        };
        let edge_color = if self.playing || skin.high_contrast {
            base
        } else {
            with_alpha(base, params.idle_alpha)
        };
        let fill_area = self.playing || !all_idle;
        draw_smooth_area_oriented(
            frame,
            axis,
            &points,
            fill_paint,
            edge_color,
            edge_w,
            skin,
            self.playing,
            fill_area,
        );
    }

    pub(super) fn draw_bars(
        &self,
        frame: &mut Frame<'_>,
        skin: &Skin,
        axis: AxisCanvas,
        levels: &[f32],
        peaks: Option<&[f32]>,
        params: &BarsParams,
    ) {
        let (eff_count, bar_w, gap) = dense_bar_metrics(
            axis.main,
            levels.len(),
            params.target_bar_width_dip,
            params.min_bar_width_dip,
            params.gap_dip,
            params.min_cols,
            params.max_cols,
        );
        if eff_count == 0 || bar_w <= 0.0 {
            return;
        }
        let span = eff_count as f32 * bar_w + (eff_count.saturating_sub(1)) as f32 * gap;
        let origin = (axis.main - span).max(0.0) * 0.5;
        let radius = params.top_radius_dip.min(bar_w * 0.44).max(0.5);
        let min_h = if self.playing {
            silence_baseline_dip(axis.cross)
        } else {
            params.idle_height_dip.min(axis.cross).max(1.2)
        };
        let peak_h = params.peak_height_dip.min(axis.cross).max(1.0);
        let peak_r = params.peak_radius_dip.min(peak_h * 0.5);
        let base = self.spectrum_base_color(skin);

        let (from, to) = axis.grad_top_to_base();
        let bar_paint = if skin.high_contrast {
            Paint::Solid(base)
        } else if self.playing {
            // 统一高可读实色主干，仅保留极克制（~12%）顶部至底部明暗层次，告别底部发灰发虚。
            let top = with_alpha(base, params.body_alpha_top);
            let bot = with_alpha(base, params.body_alpha_bottom);
            let mid = with_alpha(
                base,
                ((u16::from(params.body_alpha_top) + u16::from(params.body_alpha_bottom)) / 2)
                    as u8,
            );
            Paint::Linear {
                from,
                to,
                stops: three_stop_gradient([top, mid, bot], 0.5),
            }
        } else {
            Paint::Solid(with_alpha(base, params.idle_alpha))
        };

        for (i, &level) in levels.iter().take(eff_count).enumerate() {
            let main_pos = origin + (bar_w + gap) * i as f32;
            let bar_len = (axis.cross * level).clamp(min_h, axis.cross);
            let bar_rect = axis.rect_from_base(main_pos, bar_w, 0.0, bar_len);
            frame.quad(bar_rect, radius, bar_paint);

            if params.show_peak_caps
                && let Some(peak_slice) = peaks
            {
                let peak = peak_slice[i];
                if peak > level + PEAK_GAP_EPS {
                    let peak_pos = (axis.cross * peak - peak_h).clamp(0.0, axis.cross - peak_h);
                    let peak_rect = axis.rect_from_base(main_pos, bar_w, peak_pos, peak_h);
                    let peak_color = if skin.high_contrast {
                        base
                    } else {
                        with_alpha(base, params.body_alpha_top)
                    };
                    frame.quad(peak_rect, peak_r, Paint::Solid(peak_color));
                }
            }
        }
    }

    pub(super) fn draw_waveform(
        &self,
        frame: &mut Frame<'_>,
        skin: &Skin,
        axis: AxisCanvas,
        levels: &[f32],
        params: &WaveformParams,
    ) {
        let (eff_count, bar_w, gap) = dense_bar_metrics(
            axis.main,
            levels.len(),
            params.target_bar_width_dip,
            params.min_bar_width_dip,
            params.gap_dip,
            params.min_cols,
            params.max_cols,
        );
        if eff_count == 0 || bar_w <= 0.0 {
            return;
        }
        let span = eff_count as f32 * bar_w + (eff_count.saturating_sub(1)) as f32 * gap;
        let origin = (axis.main - span).max(0.0) * 0.5;
        let radius = params.corner_radius_dip.min(bar_w * 0.44).max(0.5);
        let half_cross = axis.cross * 0.5;
        let line_w = params.baseline_width_dip.min(axis.cross).max(1.0);
        let fg = skin.colors.foreground;
        let base = self.spectrum_base_color(skin);

        let baseline_color = if skin.high_contrast {
            skin.colors.border
        } else {
            with_alpha(fg, params.baseline_alpha)
        };
        let baseline_rect = axis.rect_centered(axis.main * 0.5, half_cross, axis.main, line_w);
        frame.quad(baseline_rect, line_w * 0.5, Paint::Solid(baseline_color));

        let min_half = if self.playing {
            (silence_baseline_dip(axis.cross) * 0.5).min(half_cross)
        } else {
            (line_w * 0.7).min(half_cross)
        };
        let wave_paint = if skin.high_contrast {
            Paint::Solid(base)
        } else {
            let alpha = if self.playing {
                params.active_alpha
            } else {
                params.idle_alpha
            };
            Paint::Solid(with_alpha(base, alpha))
        };

        for (i, &level) in levels.iter().take(eff_count).enumerate() {
            let main_center = origin + (bar_w + gap) * i as f32 + bar_w * 0.5;
            let amp = (half_cross * level).clamp(min_half, half_cross);
            let rect = axis.rect_centered(main_center, half_cross, bar_w, amp * 2.0);
            frame.quad(rect, radius, wave_paint);
        }
    }

    /// 镜像对称纤细波形柱：彻底移除两端圆球，采用平滑余弦收束，呈音频剪辑级精致波形感。
    pub(super) fn draw_mirrored_bars(
        &self,
        frame: &mut Frame<'_>,
        skin: &Skin,
        axis: AxisCanvas,
        levels: &[f32],
        params: &MirroredBarsParams,
    ) {
        let (eff_count, bar_w, gap) = dense_bar_metrics(
            axis.main,
            levels.len(),
            params.target_bar_width_dip,
            params.min_bar_width_dip,
            params.gap_dip,
            params.min_cols,
            params.max_cols,
        );
        if eff_count == 0 || bar_w <= 0.0 {
            return;
        }
        let span = eff_count as f32 * bar_w + (eff_count.saturating_sub(1)) as f32 * gap;
        let origin = (axis.main - span).max(0.0) * 0.5;
        let radius = params.corner_radius_dip.min(bar_w * 0.44).max(0.5);
        let half_cross = axis.cross * 0.5;
        let min_half = if self.playing {
            (silence_baseline_dip(axis.cross) * 0.5).min(half_cross)
        } else {
            skin.radius.border_width_dip.min(half_cross).max(0.8)
        };
        let base = self.spectrum_base_color(skin);
        let center_idx = (eff_count.saturating_sub(1)) as f32 * 0.5;
        let max_dist = center_idx.max(1.0);

        let (from, to) = axis.grad_symmetric();
        let bar_paint = if skin.high_contrast {
            Paint::Solid(base)
        } else if self.playing {
            Paint::Linear {
                from,
                to,
                stops: three_stop_gradient(
                    [
                        with_alpha(base, params.edge_alpha),
                        with_alpha(base, params.center_alpha),
                        with_alpha(base, params.edge_alpha),
                    ],
                    0.5,
                ),
            }
        } else {
            Paint::Solid(with_alpha(base, params.idle_alpha))
        };

        for i in 0..eff_count {
            let norm_dist = ((i as f32 - center_idx).abs() / max_dist).clamp(0.0, 1.0);
            let src_idx = ((norm_dist * (eff_count.saturating_sub(1)) as f32).round() as usize)
                .min(eff_count.saturating_sub(1));
            // 柔和余弦包络：中心最饱满，向两侧自然收束。
            let taper = params.edge_taper_floor
                + (1.0 - params.edge_taper_floor)
                    * (norm_dist * FRAC_PI_2)
                        .cos()
                        .max(0.0)
                        .powf(params.edge_taper_power);
            let level = levels[src_idx] * taper;
            let main_center = origin + (bar_w + gap) * i as f32 + bar_w * 0.5;
            let amp = if !self.playing && level <= SETTLE_EPS {
                min_half
            } else {
                (half_cross * level).clamp(min_half * taper.max(0.5), half_cross)
            };
            let rect = axis.rect_centered(main_center, half_cross, bar_w, amp * 2.0);
            frame.quad(rect, radius, bar_paint);
        }
    }

    /// EP-133 暗影段码条：纯正 Teenage Engineering 单色段码 + 仅最高 1 格极纯信号橙 + 5–6% 物理底纹。
    pub(super) fn draw_segment_shadow(
        &self,
        frame: &mut Frame<'_>,
        skin: &Skin,
        axis: AxisCanvas,
        levels: &[f32],
        peaks: Option<&[f32]>,
        params: &SegmentShadowParams,
    ) {
        let grid = block_grid_metrics(
            axis.main,
            axis.cross,
            levels.len(),
            params.min_cols,
            params.max_cols,
            params.gap_x_dip,
            params.gap_y_dip,
            params.max_aspect_ratio,
            params.min_rows,
            params.max_rows,
        );
        if grid.cols == 0 || grid.rows == 0 {
            return;
        }
        let pitch_x = grid.cell_w + grid.gap_x;
        let pitch_y = grid.cell_h + grid.gap_y;
        let seg_r = params
            .corner_radius_dip
            .min(grid.cell_h * 0.25)
            .min(grid.cell_w * 0.25);
        let fg = skin.colors.foreground;
        let base = self.spectrum_base_color(skin);

        // 浅色模式单色保持石墨灰；强调色模式沿用 spectrum_base_color 的 <= 44.0 tone 夹紧。
        let lit_color = if skin.high_contrast {
            base
        } else if skin.is_dark {
            with_alpha(base, params.lit_alpha_dark)
        } else if self.color_mode == SpectrumColorMode::Monochrome {
            let mut hct = Hct::from_rgba(base);
            hct.tone = 46.0;
            hct.chroma = hct.chroma.min(8.0);
            hct.to_rgba(params.lit_alpha_light)
        } else {
            with_alpha(base, params.lit_alpha_light)
        };
        let peak_color = peak_accent_color(self.color_mode, skin);
        let shadow_paint = if skin.high_contrast {
            Paint::Outline {
                color: hc_subtle_fill(skin),
                width_dip: 1.0,
            }
        } else {
            let a = if skin.is_dark {
                params.unlit_alpha_dark
            } else {
                params.unlit_alpha_light
            };
            Paint::Solid(with_alpha(fg, a))
        };
        let quiet_color = if skin.high_contrast {
            fg
        } else {
            with_alpha(lit_color, params.quiet_alpha)
        };

        for (i, &level) in levels.iter().take(grid.cols).enumerate() {
            let main_pos = grid.origin_main + pitch_x * i as f32;
            let lit = if level > SETTLE_EPS {
                ((level * grid.rows as f32).ceil() as usize).clamp(1, grid.rows)
            } else if self.playing {
                1
            } else {
                0
            };
            let peak_row = peaks.and_then(|ps| {
                let peak = ps[i];
                if peak > level + PEAK_GAP_EPS && peak > SETTLE_EPS {
                    let row = ((peak * grid.rows as f32).ceil() as usize)
                        .clamp(1, grid.rows)
                        .saturating_sub(1);
                    (row >= lit).then_some(row)
                } else {
                    None
                }
            });

            for r in 0..grid.rows {
                let cross_from_base = r as f32 * pitch_y;
                let rect = axis.rect_from_base(main_pos, grid.cell_w, cross_from_base, grid.cell_h);
                let paint = if peak_row == Some(r) {
                    if grid.rows >= 4 && r + 1 == grid.rows {
                        Paint::Solid(peak_color)
                    } else if skin.high_contrast {
                        Paint::Solid(fg)
                    } else {
                        Paint::Solid(with_alpha(lit_color, 255))
                    }
                } else if r < lit {
                    if level <= SETTLE_EPS && self.playing {
                        Paint::Solid(quiet_color)
                    } else if grid.rows >= 4 && r + 1 == grid.rows {
                        // 仅最高 1 格点缀高能点缀色（单色模式下保留高对比亮白/锐黑亮点）。
                        Paint::Solid(peak_color)
                    } else {
                        Paint::Solid(lit_color)
                    }
                } else if skin.high_contrast && (grid.cell_h < 2.5 || grid.cell_w < 2.5) {
                    continue;
                } else {
                    shadow_paint
                };
                frame.quad(rect, seg_r, paint);
            }
        }
    }

    /// Nothing 点阵 LED：极简纯净单色圆孔网格 + 仅极高过载顶格点亮 1 粒纯净信号红点。
    pub(super) fn draw_matrix_led(
        &self,
        frame: &mut Frame<'_>,
        skin: &Skin,
        axis: AxisCanvas,
        levels: &[f32],
        peaks: Option<&[f32]>,
        params: &MatrixLedParams,
    ) {
        let grid = matrix_metrics(axis, levels.len(), params);
        if grid.cols == 0 || grid.rows == 0 || grid.dot_d <= 0.0 {
            return;
        }
        let fg = skin.colors.foreground;
        let base = self.spectrum_base_color(skin);
        let overload_color = if skin.high_contrast {
            skin.colors.danger
        } else {
            peak_accent_color(self.color_mode, skin)
        };
        let unlit_color = with_alpha(
            fg,
            if skin.is_dark {
                params.unlit_alpha_dark
            } else {
                params.unlit_alpha_light
            },
        );
        let halo_peak_a = if skin.is_dark {
            f32::from(params.halo_peak_alpha_dark)
        } else {
            0.0
        };

        for (col_idx, &level) in levels.iter().take(grid.cols).enumerate() {
            let main_center = grid.origin_main + grid.pitch * (col_idx as f32 + 0.5);
            let peak_row = peaks.and_then(|ps| {
                let peak = ps[col_idx];
                if peak > level + PEAK_GAP_EPS && peak > SETTLE_EPS {
                    let pr = ((peak * grid.rows as f32).ceil() as usize)
                        .clamp(1, grid.rows)
                        .saturating_sub(1);
                    let cell_e = (level * grid.rows as f32 - pr as f32).clamp(0.0, 1.0);
                    (cell_e < 0.35).then_some(pr)
                } else {
                    None
                }
            });

            for row_idx in 0..grid.rows {
                let cross_center = grid.origin_cross + grid.pitch * (row_idx as f32 + 0.5);
                let dot_rect =
                    axis.rect_centered(main_center, cross_center, grid.dot_d, grid.dot_d);

                let cell_energy = (level * grid.rows as f32 - row_idx as f32).clamp(0.0, 1.0);
                let is_quiet_base = self.playing && level <= SETTLE_EPS && row_idx == 0;
                let intensity = if is_quiet_base {
                    0.34
                } else if cell_energy > 0.0 {
                    cell_energy.powf(0.88)
                } else {
                    0.0
                };

                if peak_row == Some(row_idx) {
                    // 回归纯净单色/强调色峰值点；仅顶格过载保留高能点缀色/单色高亮点。
                    let is_top_overload = row_idx + 1 == grid.rows;
                    let col = if is_top_overload {
                        overload_color
                    } else {
                        base
                    };
                    let pa = if skin.high_contrast { 255 } else { 232 };
                    frame.ellipse(dot_rect, Paint::Solid(with_alpha(col, pa)));
                    continue;
                }

                if intensity <= 0.02 {
                    if !skin.high_contrast {
                        frame.ellipse(dot_rect, Paint::Solid(unlit_color));
                    }
                    continue;
                }

                let is_hot = row_idx + 1 == grid.rows
                    && intensity > params.overload_threshold
                    && !is_quiet_base;
                let base_col = if is_hot { overload_color } else { base };
                if skin.high_contrast {
                    if is_quiet_base || cell_energy > 0.25 {
                        frame.ellipse(dot_rect, Paint::Solid(base_col));
                    }
                } else {
                    if intensity < 0.72 {
                        frame.ellipse(dot_rect, Paint::Solid(unlit_color));
                    }
                    if halo_peak_a > 0.0 && intensity > 0.55 && !is_quiet_base {
                        let hd = grid.dot_d * params.halo_scale;
                        let halo_rect = axis.rect_centered(main_center, cross_center, hd, hd);
                        let ha = (halo_peak_a * intensity).round().clamp(0.0, 48.0) as u8;
                        frame.quad(
                            halo_rect,
                            0.0,
                            Paint::Radial {
                                center: [0.5, 0.5],
                                radii: [0.5, 0.5],
                                stops: three_stop_gradient(
                                    [
                                        with_alpha(base_col, ha),
                                        with_alpha(base_col, ha / 3),
                                        with_alpha(base_col, 0),
                                    ],
                                    0.48,
                                ),
                            },
                        );
                    }
                    let alpha = (242.0 * intensity).round().clamp(28.0, 246.0) as u8;
                    frame.ellipse(dot_rect, Paint::Solid(with_alpha(base_col, alpha)));
                }
            }
        }
    }

    /// VFD 复古荧光：彻底移除逐列大径向光斑，改用清透青/琥珀/朱红三段色阶与克制微光层次。
    pub(super) fn draw_vfd_meter(
        &self,
        frame: &mut Frame<'_>,
        skin: &Skin,
        axis: AxisCanvas,
        levels: &[f32],
        peaks: Option<&[f32]>,
        params: &VfdMeterParams,
    ) {
        let grid = block_grid_metrics(
            axis.main,
            axis.cross,
            levels.len(),
            params.min_cols,
            params.max_cols,
            params.gap_x_dip,
            params.gap_y_dip,
            params.max_aspect_ratio,
            params.min_rows,
            params.max_rows,
        );
        if grid.cols == 0 || grid.rows == 0 {
            return;
        }
        let pitch_x = grid.cell_w + grid.gap_x;
        let pitch_y = grid.cell_h + grid.gap_y;
        let seg_r = params
            .corner_radius_dip
            .min(grid.cell_h * 0.25)
            .min(grid.cell_w * 0.25);
        let fg = skin.colors.foreground;
        let (zone_low, zone_mid, zone_high) = vfd_zone_palette(self.color_mode, skin);
        let zone_color = |row: usize| {
            let ratio = (row + 1) as f32 / grid.rows as f32;
            if row + 1 == grid.rows || ratio > params.amber_ratio_end {
                zone_high
            } else if ratio > params.cyan_ratio_end {
                zone_mid
            } else {
                zone_low
            }
        };
        let unlit_color = if skin.is_dark {
            with_alpha(zone_low, params.unlit_alpha_dark)
        } else {
            with_alpha(fg, params.unlit_alpha_light)
        };

        for (i, &level) in levels.iter().take(grid.cols).enumerate() {
            let main_pos = grid.origin_main + pitch_x * i as f32;
            let lit = if level > SETTLE_EPS {
                ((level * grid.rows as f32).ceil() as usize).clamp(1, grid.rows)
            } else if self.playing {
                1
            } else {
                0
            };
            let peak_row = peaks.and_then(|ps| {
                let peak = ps[i];
                if peak > level + PEAK_GAP_EPS && peak > SETTLE_EPS {
                    let pr = ((peak * grid.rows as f32).ceil() as usize)
                        .clamp(1, grid.rows)
                        .saturating_sub(1);
                    (pr >= lit).then_some(pr)
                } else {
                    None
                }
            });

            for r in 0..grid.rows {
                let cross_from_base = r as f32 * pitch_y;
                let rect = axis.rect_from_base(main_pos, grid.cell_w, cross_from_base, grid.cell_h);
                let paint = if peak_row == Some(r) {
                    let zc = zone_color(r);
                    let peak_col = if !skin.high_contrast && skin.is_dark {
                        blend_rgb(zc, fg, 0.22)
                    } else {
                        zc
                    };
                    Paint::Solid(peak_col)
                } else if r < lit {
                    let zc = zone_color(r);
                    if level <= SETTLE_EPS && self.playing {
                        Paint::Solid(if skin.high_contrast {
                            zc
                        } else {
                            with_alpha(zc, params.quiet_alpha)
                        })
                    } else if r + 1 == lit && !skin.high_contrast && skin.is_dark {
                        // 仅深色模式顶亮段微提亮核芯，浅色保持绝对清爽不发脏。
                        Paint::Solid(blend_rgb(zc, fg, 0.16))
                    } else {
                        Paint::Solid(zc)
                    }
                } else if skin.high_contrast {
                    continue;
                } else {
                    Paint::Solid(unlit_color)
                };
                frame.quad(rect, seg_r, paint);
            }
        }
    }

    /// 跳动圆点：等大细腻圆珠 + 极淡垂直微尾迹（移除杂乱残影小点）。
    pub(super) fn draw_dots(
        &self,
        frame: &mut Frame<'_>,
        skin: &Skin,
        axis: AxisCanvas,
        levels: &[f32],
        params: &DotsParams,
    ) {
        let (eff_count, dot_d, gap) = dots_metrics(axis.main, levels.len(), params);
        if eff_count == 0 || dot_d <= 0.0 {
            return;
        }
        let span = eff_count as f32 * dot_d + (eff_count.saturating_sub(1)) as f32 * gap;
        let origin = (axis.main - span).max(0.0) * 0.5;
        let d = dot_d.min(axis.cross);
        let usable_cross = (axis.cross - d).max(0.0);
        let base = self.spectrum_base_color(skin);
        let tail_w = params.tail_width_dip.min(d * 0.5).max(0.8);
        let (from, to) = axis.grad_top_to_base();

        for (i, &level) in levels.iter().take(eff_count).enumerate() {
            let main_center = origin + (d + gap) * i as f32 + d * 0.5;
            let cross_center = d * 0.5 + usable_cross * level;

            // 极淡微尾迹（自圆珠中心向基线渐隐）。
            if !skin.high_contrast && self.playing && cross_center > d * 0.8 {
                let tail_len = (cross_center - d * 0.35).max(0.0);
                let tail_rect =
                    axis.rect_from_base(main_center - tail_w * 0.5, tail_w, 0.0, tail_len);
                let tail_alpha = (f32::from(params.tail_max_alpha) * level.clamp(0.15, 1.0))
                    .round()
                    .clamp(0.0, 255.0) as u8;
                frame.quad(
                    tail_rect,
                    tail_w * 0.5,
                    Paint::Linear {
                        from,
                        to,
                        stops: three_stop_gradient(
                            [
                                with_alpha(base, tail_alpha),
                                with_alpha(base, tail_alpha / 3),
                                with_alpha(base, 0),
                            ],
                            0.45,
                        ),
                    },
                );
            }

            let dot_rect = axis.rect_centered(main_center, cross_center, d, d);
            let fill = if skin.high_contrast {
                base
            } else {
                let alpha = if self.playing {
                    params.active_alpha
                } else {
                    params.idle_alpha
                };
                with_alpha(base, alpha)
            };
            frame.ellipse(dot_rect, Paint::Solid(fill));
        }
    }

    /// Siri 色散丝绸波纹：真音频 8 段包络 + 能量累积相位 + 瞬态通量驱动的单 Pass WGSL 解析 SDF。
    pub(super) fn draw_siri_wave(
        &self,
        frame: &mut Frame<'_>,
        skin: &Skin,
        axis: AxisCanvas,
        levels: &[f32],
        params: &SiriWaveParams,
    ) {
        let max_level = levels.iter().copied().fold(0.0_f32, f32::max);
        let Some(shader) = self.siri_shader else {
            let base_w = params.idle_line_dip.min(axis.cross).max(1.0);
            let rect = axis.rect_centered(axis.main * 0.5, axis.cross * 0.5, axis.main, base_w);
            let alpha = if skin.high_contrast { 255 } else { 110 };
            frame.quad(
                rect,
                base_w * 0.5,
                Paint::Solid(with_alpha(skin.colors.foreground, alpha)),
            );
            return;
        };

        let mut env8 = [0.0_f32; 8];
        resample_bands(levels, 8, &mut env8);

        let fg = skin.colors.foreground;
        let (cyan, core, magenta, spine) = if skin.high_contrast {
            (skin.colors.accent, skin.colors.warning, fg, fg)
        } else if self.color_mode == SpectrumColorMode::Monochrome {
            if skin.is_dark {
                let c0 = blend_rgb(fg, skin.colors.muted_foreground, 0.32);
                let c1 = fg;
                let c2 = blend_rgb(fg, skin.colors.muted_foreground, 0.16);
                (c0, c1, c2, fg)
            } else {
                let clamp_mono = |c, min_tone: f64, max_tone: f64| {
                    let mut hct = Hct::from_rgba(c);
                    hct.tone = hct.tone.clamp(min_tone, max_tone);
                    hct.chroma = hct.chroma.min(10.0);
                    hct.to_rgba(255)
                };
                let c0 = clamp_mono(
                    blend_rgb(fg, skin.colors.muted_foreground, 0.32),
                    32.0,
                    48.0,
                );
                let c1 = clamp_mono(fg, 22.0, 38.0);
                let c2 = clamp_mono(
                    blend_rgb(fg, skin.colors.muted_foreground, 0.16),
                    28.0,
                    44.0,
                );
                let sp = clamp_mono(fg, 18.0, 34.0);
                (c0, c1, c2, sp)
            }
        } else {
            let pal = skin.accent_palette();
            (
                pal.analogous_cool,
                pal.primary,
                pal.analogous_warm,
                pal.bright,
            )
        };

        let cyan_f = straight_to_rgb_f32(cyan);
        let core_f = straight_to_rgb_f32(core);
        let mag_f = straight_to_rgb_f32(magenta);
        let spine_f = straight_to_rgb_f32(spine);
        let wave_phase = if self.wave_phase.is_finite() {
            self.wave_phase
        } else {
            0.0
        };
        let onset_flux = if self.onset_flux.is_finite() {
            self.onset_flux.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let flags = u32::from(axis.is_vertical())
            | (u32::from(skin.is_dark) << 1)
            | (u32::from(skin.high_contrast) << 2)
            | (u32::from(self.playing) << 3);

        let extra: [[f32; 4]; 6] = [
            [env8[4], env8[5], env8[6], env8[7]],
            [cyan_f[0], cyan_f[1], cyan_f[2], wave_phase],
            [core_f[0], core_f[1], core_f[2], onset_flux],
            [mag_f[0], mag_f[1], mag_f[2], max_level],
            [spine_f[0], spine_f[1], spine_f[2], flags as f32],
            [
                params.ribbon_half_dip,
                params.dispersion_dip,
                params.glow_intensity,
                params.env_tightness,
            ],
        ];

        frame.effect(
            Layer::new(axis.rect),
            Frame::new(frame.dpi, frame.time),
            None,
            Effect::WgslWithData {
                source: EffectSource::Layer,
                program: shader.clone(),
                params: [env8[0], env8[1], env8[2], env8[3]],
                extra,
            },
        );
    }
}
