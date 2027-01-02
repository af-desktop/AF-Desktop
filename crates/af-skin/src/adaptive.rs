//! 纯无状态前景指示器对比度适配与浮卡次级文字色计算（零运行时状态，仅依赖 `hct` 数学原语）。

use crate::{
    Rgba8, Skin,
    hct::{Hct, contrast_ratio, lstar_from_y, relative_luminance},
};

/// 快速均匀采样 RGBA8 像素并计算平均 WCAG 相对亮度（`0.0..=1.0`，忽略半透明像素）。
pub fn average_luminance(rgba: &[u8]) -> Option<f64> {
    let (pixels, _) = rgba.as_chunks::<4>();
    if pixels.is_empty() {
        return None;
    }
    let step = (pixels.len() / 256).max(1);
    let mut sum = 0.0_f64;
    let mut weight = 0.0_f64;
    for &[r, g, b, a] in pixels.iter().step_by(step) {
        if a < 64 {
            continue;
        }
        let w = f64::from(a) / 255.0;
        sum += relative_luminance([r, g, b, 255]) * w;
        weight += w;
    }
    (weight > 0.0).then_some((sum / weight).clamp(0.0, 1.0))
}

/// 仅采样 RGBA8 图像外圈 15% 边缘像素并计算平均 WCAG 相对亮度（用于封面边缘进度线对比度判定）。
/// 尺寸异常或边缘无不透明像素时自动回退至 `average_luminance`。
pub fn edge_luminance(rgba: &[u8], width: u32, height: u32) -> Option<f64> {
    let (w, h) = (width as usize, height as usize);
    let expected_len = w.checked_mul(h).and_then(|n| n.checked_mul(4));
    if w == 0 || h == 0 || expected_len != Some(rgba.len()) {
        return average_luminance(rgba);
    }
    let band_x = (w * 3 / 20).max(1);
    let band_y = (h * 3 / 20).max(1);
    let approx_edge_pixels = w.saturating_mul(band_y.saturating_mul(2)).saturating_add(
        h.saturating_sub(band_y.saturating_mul(2))
            .saturating_mul(band_x.saturating_mul(2)),
    );
    let stride = (approx_edge_pixels / 512).max(1);

    let mut sum = 0.0_f64;
    let mut weight = 0.0_f64;
    let mut seen = 0usize;
    for y in 0..h {
        let in_y_band = y < band_y || y >= h - band_y;
        let row_start = y * w * 4;
        if in_y_band {
            let mut x = 0;
            while x < w {
                if seen.is_multiple_of(stride) {
                    let i = row_start + x * 4;
                    let a = rgba[i + 3];
                    if a >= 64 {
                        let pw = f64::from(a) / 255.0;
                        sum += relative_luminance([rgba[i], rgba[i + 1], rgba[i + 2], 255]) * pw;
                        weight += pw;
                    }
                }
                seen += 1;
                x += 1;
            }
        } else {
            for x in (0..band_x).chain(w.saturating_sub(band_x).max(band_x)..w) {
                if seen.is_multiple_of(stride) {
                    let i = row_start + x * 4;
                    let a = rgba[i + 3];
                    if a >= 64 {
                        let pw = f64::from(a) / 255.0;
                        sum += relative_luminance([rgba[i], rgba[i + 1], rgba[i + 2], 255]) * pw;
                        weight += pw;
                    }
                }
                seen += 1;
            }
        }
    }
    if weight > 0.0 {
        Some((sum / weight).clamp(0.0, 1.0))
    } else {
        average_luminance(rgba)
    }
}

/// 采样 RGBA8 图像外圈 15% 边缘像素并计算加权平均 sRGB 颜色（`[r, g, b, 255]`）。
/// 尺寸异常或边缘无不透明像素时回退至整图不透明像素平均色。
pub fn edge_color(rgba: &[u8], width: u32, height: u32) -> Option<Rgba8> {
    let (w, h) = (width as usize, height as usize);
    let expected_len = w.checked_mul(h).and_then(|n| n.checked_mul(4));
    if w == 0 || h == 0 || expected_len != Some(rgba.len()) {
        let (pixels, _) = rgba.as_chunks::<4>();
        if pixels.is_empty() {
            return None;
        }
        let step = (pixels.len() / 256).max(1);
        let (mut sr, mut sg, mut sb, mut sw) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
        for &[r, g, b, a] in pixels.iter().step_by(step) {
            if a < 64 {
                continue;
            }
            let pw = f64::from(a) / 255.0;
            sr += f64::from(r) * pw;
            sg += f64::from(g) * pw;
            sb += f64::from(b) * pw;
            sw += pw;
        }
        return (sw > 0.0).then(|| {
            [
                (sr / sw).round().clamp(0.0, 255.0) as u8,
                (sg / sw).round().clamp(0.0, 255.0) as u8,
                (sb / sw).round().clamp(0.0, 255.0) as u8,
                255,
            ]
        });
    }

    let band_x = (w * 3 / 20).max(1);
    let band_y = (h * 3 / 20).max(1);
    let approx_edge_pixels = w.saturating_mul(band_y.saturating_mul(2)).saturating_add(
        h.saturating_sub(band_y.saturating_mul(2))
            .saturating_mul(band_x.saturating_mul(2)),
    );
    let stride = (approx_edge_pixels / 512).max(1);

    let (mut sr, mut sg, mut sb, mut sw) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    let mut seen = 0usize;
    for y in 0..h {
        let in_y_band = y < band_y || y >= h - band_y;
        let row_start = y * w * 4;
        if in_y_band {
            let mut x = 0;
            while x < w {
                if seen.is_multiple_of(stride) {
                    let i = row_start + x * 4;
                    let a = rgba[i + 3];
                    if a >= 64 {
                        let pw = f64::from(a) / 255.0;
                        sr += f64::from(rgba[i]) * pw;
                        sg += f64::from(rgba[i + 1]) * pw;
                        sb += f64::from(rgba[i + 2]) * pw;
                        sw += pw;
                    }
                }
                seen += 1;
                x += 1;
            }
        } else {
            for x in (0..band_x).chain(w.saturating_sub(band_x).max(band_x)..w) {
                if seen.is_multiple_of(stride) {
                    let i = row_start + x * 4;
                    let a = rgba[i + 3];
                    if a >= 64 {
                        let pw = f64::from(a) / 255.0;
                        sr += f64::from(rgba[i]) * pw;
                        sg += f64::from(rgba[i + 1]) * pw;
                        sb += f64::from(rgba[i + 2]) * pw;
                        sw += pw;
                    }
                }
                seen += 1;
            }
        }
    }
    if sw > 0.0 {
        Some([
            (sr / sw).round().clamp(0.0, 255.0) as u8,
            (sg / sw).round().clamp(0.0, 255.0) as u8,
            (sb / sw).round().clamp(0.0, 255.0) as u8,
            255,
        ])
    } else {
        edge_color(rgba, 0, 0)
    }
}

fn blend_towards(a: Rgba8, b: Rgba8, t: f32) -> Rgba8 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        (f32::from(x) + (f32::from(y) - f32::from(x)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2]), a[3]]
}

/// 纯无状态 HCT 前景指示器对比度适配：按目标底面相对亮度 `bg_luminance` 调整色相不变的 `Tone`，
/// 在 `0.16..=0.34` 过渡带内遵循 `skin_is_dark` 极性避免深色皮肤撕裂翻黑，保留原始 alpha。
pub(crate) fn adaptive_indicator_accent_with_polarity(
    base: Rgba8,
    bg_luminance: f64,
    min_contrast: f64,
    skin_is_dark: Option<bool>,
) -> Rgba8 {
    adaptive_indicator_accent_inner(base, bg_luminance, min_contrast, skin_is_dark, None)
}

fn adaptive_indicator_accent_inner(
    base: Rgba8,
    bg_luminance: f64,
    min_contrast: f64,
    skin_is_dark: Option<bool>,
    chroma_floor: Option<f64>,
) -> Rgba8 {
    let target_contrast = if min_contrast.is_finite() {
        min_contrast.clamp(1.5, 7.0)
    } else {
        3.0
    };
    let bg_lum = if bg_luminance.is_finite() {
        bg_luminance.clamp(0.0, 1.0)
    } else {
        0.04
    };
    let bg_tone = lstar_from_y(bg_lum * 100.0);
    let bg_rgba = Hct::new(0.0, 0.0, bg_tone).to_rgba(255);
    let opaque_base = [base[0], base[1], base[2], 255];
    let hct = Hct::from_rgba(opaque_base);
    let push_light = match skin_is_dark {
        Some(is_dark) if (0.16..=0.34).contains(&bg_lum) => is_dark,
        _ => bg_lum <= 0.1791,
    };
    let preferred_tone = if push_light {
        if chroma_floor.is_some() {
            (bg_tone + 36.0).clamp(68.0, 82.0)
        } else {
            (bg_tone + 46.0).clamp(68.0, 90.0)
        }
    } else {
        (bg_tone - 48.0).clamp(18.0, 48.0)
    };
    let tone_ok = if push_light {
        hct.tone >= preferred_tone
    } else {
        hct.tone <= preferred_tone
    };
    let needs_chroma_lift =
        chroma_floor.is_some_and(|floor| hct.chroma >= 8.0 && hct.chroma < floor);
    if !needs_chroma_lift && tone_ok && contrast_ratio(opaque_base, bg_rgba) >= target_contrast {
        return base;
    }

    let chroma = if let Some(floor) = chroma_floor {
        if hct.chroma < 8.0 {
            hct.chroma
        } else {
            hct.chroma.max(floor).clamp(floor, 78.0)
        }
    } else if hct.chroma < 6.0 {
        hct.chroma
    } else {
        hct.chroma.clamp(hct.chroma.min(36.0), 76.0)
    };
    let max_light_push = if skin_is_dark == Some(true) && (0.16..=0.34).contains(&bg_lum) {
        94.0
    } else {
        100.0
    };
    let mut tone = if push_light {
        hct.tone.max(preferred_tone).min(max_light_push)
    } else {
        hct.tone.min(preferred_tone)
    };
    let mut candidate = Hct::new(hct.hue, chroma, tone).to_rgba(255);
    while contrast_ratio(candidate, bg_rgba) < target_contrast {
        if push_light {
            if tone >= max_light_push {
                if max_light_push >= 100.0 {
                    candidate = [255, 255, 255, 255];
                }
                break;
            }
            tone = (tone + 1.5).min(max_light_push);
        } else {
            if tone <= 0.0 {
                candidate = [0, 0, 0, 255];
                break;
            }
            tone = (tone - 1.5).max(0.0);
        }
        candidate = Hct::new(hct.hue, chroma, tone).to_rgba(255);
    }

    if max_light_push >= 100.0 && contrast_ratio(candidate, bg_rgba) < target_contrast {
        let white = [255, 255, 255, 255];
        let black = [0, 0, 0, 255];
        let best_bw = if contrast_ratio(white, bg_rgba) >= contrast_ratio(black, bg_rgba) {
            white
        } else {
            black
        };
        if contrast_ratio(best_bw, bg_rgba) > contrast_ratio(candidate, bg_rgba) {
            candidate = best_bw;
        }
    }
    [candidate[0], candidate[1], candidate[2], base[3]]
}

/// 纯无状态 HCT 前景指示器对比度适配（无皮肤极性提示时以 WCAG 0.1791 交叉点决定方向）。
pub(crate) fn adaptive_indicator_accent(
    base: Rgba8,
    bg_luminance: f64,
    min_contrast: f64,
) -> Rgba8 {
    adaptive_indicator_accent_with_polarity(base, bg_luminance, min_contrast, None)
}

/// 纯无状态进度轨道适配：暗底提供柔白轨道，亮底提供深炭轨道。
pub(crate) fn adaptive_progress_track(
    bg_luminance: f64,
    high_contrast: bool,
    skin_track: Rgba8,
    skin_fg: Rgba8,
) -> Rgba8 {
    if high_contrast {
        return skin_track;
    }
    let bg_lum = if bg_luminance.is_finite() {
        bg_luminance.clamp(0.0, 1.0)
    } else {
        0.04
    };
    if bg_lum <= 0.1791 {
        let alpha = if bg_lum < 0.04 { 68 } else { 78 };
        [255, 255, 255, alpha.max(skin_track[3])]
    } else {
        let alpha = if bg_lum > 0.70 { 58 } else { 72 };
        let dark = if relative_luminance(skin_fg) < 0.25 {
            skin_fg
        } else {
            [24, 28, 36, 255]
        };
        [dark[0], dark[1], dark[2], alpha.max(skin_track[3])]
    }
}

/// 为封面前景进度线/水位线生成轻柔反色对比护边。
pub(crate) fn adaptive_contrast_halo(fg: Rgba8, high_contrast: bool, bg: Rgba8) -> Rgba8 {
    if high_contrast {
        bg
    } else if relative_luminance(fg) >= 0.35 {
        [14, 18, 26, 140]
    } else {
        [255, 255, 255, 168]
    }
}

/// 浮卡表单标签、未选中分段/芯片与幽灵按钮的高可读次级文字色。
pub(crate) fn toolbar_label_foreground(skin: &Skin) -> Rgba8 {
    if skin.high_contrast {
        return skin.colors.foreground;
    }
    if skin.is_dark {
        return blend_towards(skin.colors.muted_foreground, skin.colors.foreground, 0.28);
    }
    let candidate = blend_towards(skin.colors.muted_foreground, skin.colors.foreground, 0.60);
    let worst_light_glass_bg = [191, 191, 191, 255];
    if contrast_ratio(candidate, worst_light_glass_bg) < 4.5 {
        adaptive_indicator_accent(candidate, relative_luminance(worst_light_glass_bg), 4.6)
    } else {
        candidate
    }
}

impl Skin {
    /// 纯无状态 HCT 前景指示器强调色适配：暗底提亮、亮底加深，保障对比度 `>= min_contrast`。
    pub fn adaptive_indicator_accent(&self, bg_luminance: Option<f64>, min_contrast: f64) -> Rgba8 {
        self.adaptive_indicator_color(self.colors.accent, bg_luminance, min_contrast)
    }

    /// 同 `adaptive_indicator_accent`，用于任意语义状态色；过渡带内尊重 `self.is_dark` 极性。
    pub fn adaptive_indicator_color(
        &self,
        base: Rgba8,
        bg_luminance: Option<f64>,
        min_contrast: f64,
    ) -> Rgba8 {
        if self.high_contrast {
            return base;
        }
        let lum = bg_luminance
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| self.effective_bg_luminance());
        adaptive_indicator_accent_with_polarity(base, lum, min_contrast, Some(self.is_dark))
    }

    /// 鲜明前景指示器强调色（用于进度线/条与高亮歌词）：非中性色保持最小彩度 `44.0`，防在浅/复杂底纹上发灰。
    pub fn adaptive_vivid_indicator_accent(
        &self,
        bg_luminance: Option<f64>,
        min_contrast: f64,
    ) -> Rgba8 {
        if self.high_contrast {
            return self.colors.accent;
        }
        let lum = bg_luminance
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| self.effective_bg_luminance());
        adaptive_indicator_accent_inner(
            self.colors.accent,
            lum,
            min_contrast,
            Some(self.is_dark),
            Some(44.0),
        )
    }

    /// 细进度条外圈克制对比底托：在复杂或亮色封面底纹上托清轨道与已播段边界。
    pub fn adaptive_progress_bed(&self, bg_luminance: Option<f64>) -> Rgba8 {
        if self.high_contrast {
            return [0, 0, 0, 0];
        }
        let lum = bg_luminance
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| self.effective_bg_luminance())
            .clamp(0.0, 1.0);
        if lum <= 0.34 {
            [10, 12, 18, 112]
        } else {
            [255, 255, 255, 136]
        }
    }

    /// 封面边缘进度线全周淡底槽：按封面边缘亮度在浅底用深槽、暗底用柔白槽。
    pub fn cover_progress_track(&self, cover_edge_luminance: Option<f64>) -> Rgba8 {
        if self.high_contrast {
            return self.colors.progress_track;
        }
        let lum = cover_edge_luminance
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| self.effective_bg_luminance())
            .clamp(0.0, 1.0);
        if lum > 0.45 {
            [16, 20, 28, 88]
        } else {
            [255, 255, 255, 72]
        }
    }

    /// 按封面外圈真实边缘颜色（明暗 + 色相）挑选清晰、不撞色且与全局 `AccentPalette` 协调的边缘进度线色。
    /// 仅以封面边缘自身明暗决定亮/暗推进方向（不受外层任务栏极性限制）。
    pub fn cover_edge_progress_color(
        &self,
        edge_rgba: Option<Rgba8>,
        edge_luminance: Option<f64>,
    ) -> Rgba8 {
        if self.high_contrast {
            return self.colors.accent;
        }
        let bg_lum = edge_luminance
            .filter(|v| v.is_finite())
            .or_else(|| edge_rgba.map(relative_luminance))
            .unwrap_or_else(|| self.effective_bg_luminance())
            .clamp(0.0, 1.0);
        let edge_bg = edge_rgba
            .unwrap_or_else(|| Hct::new(0.0, 0.0, lstar_from_y(bg_lum * 100.0)).to_rgba(255));
        let pal = self.accent_palette();
        let cand_primary =
            adaptive_indicator_accent_inner(pal.primary, bg_lum, 4.2, None, Some(46.0));
        let cand_bright =
            adaptive_indicator_accent_inner(pal.bright, bg_lum, 4.2, None, Some(46.0));
        let cand_peak =
            adaptive_indicator_accent_inner(pal.peak_accent, bg_lum, 4.2, None, Some(46.0));

        let Some(edge) = edge_rgba else {
            return cand_primary;
        };
        let hue_diff = |a: f64, b: f64| {
            let d = (a - b).abs().rem_euclid(360.0);
            d.min(360.0 - d)
        };
        let edge_hct = Hct::from_rgba(edge);
        if edge_hct.chroma < 14.0
            || (hue_diff(Hct::from_rgba(cand_primary).hue, edge_hct.hue) >= 38.0
                && contrast_ratio(cand_primary, edge_bg) >= 3.6)
        {
            return cand_primary;
        }
        [cand_primary, cand_bright, cand_peak]
            .into_iter()
            .max_by(|&a, &b| {
                let score = |c: Rgba8| {
                    let sep_bonus = if hue_diff(Hct::from_rgba(c).hue, edge_hct.hue) >= 45.0 {
                        1.4
                    } else {
                        0.0
                    };
                    contrast_ratio(c, edge_bg) + sep_bonus
                };
                score(a).total_cmp(&score(b))
            })
            .unwrap_or(cand_primary)
    }

    /// 纯无状态进度轨道适配：在半透/复杂暗底与亮底上分别提供清晰可读轨道色。
    pub fn adaptive_progress_track(&self, bg_luminance: Option<f64>) -> Rgba8 {
        let lum = bg_luminance
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| self.effective_bg_luminance());
        adaptive_progress_track(
            lum,
            self.high_contrast,
            self.colors.progress_track,
            self.colors.foreground,
        )
    }

    /// 为封面前景进度线/水位线生成轻柔反色对比护边。
    pub fn adaptive_contrast_halo(&self, fg: Rgba8) -> Rgba8 {
        adaptive_contrast_halo(fg, self.high_contrast, self.colors.background)
    }
}
