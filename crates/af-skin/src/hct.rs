//! Material Design 3 HCT（CAM16 色相/色度 + CIELAB `L*` 明度）色彩空间与种子动态配色。
//!
//! 采用零外部依赖的纯 Rust 标准 CAM16 + CIELAB 实现，避免引入额外第三方依赖并保持 `#![forbid(unsafe_code)]`。

use std::f64::consts::PI;
use std::sync::LazyLock;

use crate::{BloomTokens, ColorTokens, Rgba8, SCHEMA, STEP_DIP, Skin, SurfaceMaterial, builtins};

/// Material Design 3 HCT 感知色彩坐标。
///
/// - `hue`: CAM16 色相角，范围 `[0.0, 360.0)` 度
/// - `chroma`: CAM16 色度，`>= 0.0`
/// - `tone`: CIELAB 明度 `L*`，范围 `[0.0, 100.0]`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hct {
    pub hue: f64,
    pub chroma: f64,
    pub tone: f64,
}

impl Hct {
    /// 以指定色相、色度与明度构造 HCT 坐标（归一化色相并夹取色度与明度）。
    pub fn new(hue: f64, chroma: f64, tone: f64) -> Self {
        let hue = if hue.is_finite() {
            hue.rem_euclid(360.0)
        } else {
            0.0
        };
        let chroma = if chroma.is_finite() {
            chroma.max(0.0)
        } else {
            0.0
        };
        let tone = if tone.is_finite() {
            tone.clamp(0.0, 100.0)
        } else {
            0.0
        };
        Self { hue, chroma, tone }
    }

    /// 从 8-bit sRGB `[r, g, b]` 转换至 HCT（`Tone` 为 CIELAB `L*`）。
    pub fn from_rgb(rgb: [u8; 3]) -> Self {
        let lin = [
            srgb_to_linear(rgb[0]),
            srgb_to_linear(rgb[1]),
            srgb_to_linear(rgb[2]),
        ];
        let xyz = mat_mul(SRGB_TO_XYZ, lin);
        let tone = lstar_from_y(xyz[1]).clamp(0.0, 100.0);
        let (hue, chroma) = cam16_hue_chroma_from_xyz(xyz, &DEFAULT_VC);
        Self::new(hue, chroma, tone)
    }

    /// 从 `Rgba8`（忽略 alpha）转换至 HCT。
    pub fn from_rgba(rgba: Rgba8) -> Self {
        Self::from_rgb([rgba[0], rgba[1], rgba[2]])
    }

    /// 转换回可映射的 8-bit sRGB `[r, g, b]`；超色域时保持 `hue` 与 `tone` 降低 `chroma` 回退。
    pub fn to_rgb(self) -> [u8; 3] {
        let tone = if self.tone.is_finite() {
            self.tone.clamp(0.0, 100.0)
        } else {
            0.0
        };
        if tone <= 0.0001 {
            return [0, 0, 0];
        }
        if tone >= 99.9999 {
            return [255, 255, 255];
        }

        let hue = if self.hue.is_finite() {
            self.hue.rem_euclid(360.0)
        } else {
            0.0
        };
        let max_c = if self.chroma.is_finite() {
            self.chroma.clamp(0.0, 150.0)
        } else {
            0.0
        };
        let y_target = y_from_lstar(tone);
        let fallback = [y_target, y_target, y_target];
        let vc = &*DEFAULT_VC;

        if max_c < 0.0001 {
            let lin = match xyz_at_y(y_target, 0.0, hue, vc) {
                Some(xyz) => mat_mul(XYZ_TO_SRGB, xyz),
                None => fallback,
            };
            return lin.map(linear_to_srgb);
        }

        if let Some(xyz) = xyz_at_y(y_target, max_c, hue, vc) {
            let lin = mat_mul(XYZ_TO_SRGB, xyz);
            if in_srgb_gamut(lin, 1e-3) {
                return lin.map(linear_to_srgb);
            }
        }

        let mut lo = 0.0;
        let mut hi = max_c;
        for _ in 0..32 {
            let mid = 0.5 * (lo + hi);
            let inside = xyz_at_y(y_target, mid, hue, vc)
                .is_some_and(|xyz| in_srgb_gamut(mat_mul(XYZ_TO_SRGB, xyz), 1e-4));
            if inside {
                lo = mid;
            } else {
                hi = mid;
            }
        }

        let lin = match xyz_at_y(y_target, lo, hue, vc) {
            Some(xyz) => mat_mul(XYZ_TO_SRGB, xyz),
            None => fallback,
        };
        lin.map(linear_to_srgb)
    }

    /// 转换回带指定 `alpha` 的 `Rgba8`。
    pub fn to_rgba(self, alpha: u8) -> Rgba8 {
        let [r, g, b] = self.to_rgb();
        [r, g, b, alpha]
    }
}

/// 计算颜色的 WCAG 2.1 相对亮度（范围 `0.0..=1.0`，忽略 alpha 通道）。
pub fn relative_luminance(color: Rgba8) -> f64 {
    let r = srgb_to_linear(color[0]) / 100.0;
    let g = srgb_to_linear(color[1]) / 100.0;
    let b = srgb_to_linear(color[2]) / 100.0;
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// 计算两个颜色之间的 WCAG 2.1 相对亮度对比度（范围 `1.0..=21.0`，对称且忽略 alpha 通道）。
pub fn contrast_ratio(a: Rgba8, b: Rgba8) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (lighter, darker) = if la >= lb { (la, lb) } else { (lb, la) };
    (lighter + 0.05) / (darker + 0.05)
}

/// 从 RGBA8 像素提取多候选高区分度主色簇，并智能挑选高视觉焦点的鲜艳主题色（避开灰黑底与死灰平均色）。
pub fn extract_cover_seed(rgba: &[u8]) -> Option<Rgba8> {
    let (pixels, _) = rgba.as_chunks::<4>();
    if pixels.is_empty() {
        return None;
    }
    const BIN_COUNT: usize = 36; // 10° per hue bin
    const MAX_CANDIDATES: usize = 6;
    const MIN_HUE_SEP_DEG: f64 = 15.0;

    let step = (pixels.len() / 4096).max(1);
    let mut bins = [(0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 0_u32); BIN_COUNT];
    let mut total_chroma_pixels = 0_u32;

    for &[r, g, b, a] in pixels.iter().step_by(step) {
        if a < 128 {
            continue;
        }
        // 快速预滤纯灰/极暗/极白像素，降低无谓 CAM16 计算开销。
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        if max_c - min_c < 10 {
            continue;
        }
        let hct = Hct::from_rgb([r, g, b]);
        if hct.chroma < 12.0 || hct.tone < 12.0 || hct.tone > 95.0 {
            continue;
        }
        total_chroma_pixels += 1;
        let idx = ((hct.hue / 10.0).floor() as usize).min(BIN_COUNT - 1);
        let w = (f64::from(a) / 255.0) * (1.0 + hct.chroma / 48.0);
        let bin = &mut bins[idx];
        bin.0 += f64::from(r) * w;
        bin.1 += f64::from(g) * w;
        bin.2 += f64::from(b) * w;
        bin.3 += hct.chroma * w;
        bin.4 += hct.tone * w;
        bin.5 += w;
        bin.6 += 1;
    }

    if total_chroma_pixels == 0 {
        return None;
    }

    // 计算 ±1 桶（约 ±15°）邻域占比与平均色度/明度，按综合占比+鲜艳度排序挑选高区分度候选簇。
    struct Cluster {
        rgb: [u8; 3],
        hue: f64,
        chroma: f64,
        score: f64,
    }
    let mut scored: Vec<Cluster> = Vec::new();
    for idx in 0..BIN_COUNT {
        let bin = bins[idx];
        if bin.6 == 0 || bin.5 <= 0.0 {
            continue;
        }
        let prev = bins[(idx + BIN_COUNT - 1) % BIN_COUNT];
        let next = bins[(idx + 1) % BIN_COUNT];
        let neighbor_count = bin.6 + prev.6 + next.6;
        let share = f64::from(neighbor_count) / f64::from(total_chroma_pixels);
        let avg_r = (bin.0 / bin.5).round().clamp(0.0, 255.0) as u8;
        let avg_g = (bin.1 / bin.5).round().clamp(0.0, 255.0) as u8;
        let avg_b = (bin.2 / bin.5).round().clamp(0.0, 255.0) as u8;
        let avg_chroma = bin.3 / bin.5;
        let avg_tone = bin.4 / bin.5;
        let center_hct = Hct::from_rgb([avg_r, avg_g, avg_b]);

        // 截断单一巨大底色占比优势，奖励高彩度与舒适中高明度焦点色。
        let share_score = share.min(0.45) * 42.0;
        let chroma_score = (avg_chroma.clamp(12.0, 96.0) - 12.0) * 0.65;
        let tone_bonus = if (30.0..=78.0).contains(&avg_tone) {
            16.0
        } else if (20.0..=88.0).contains(&avg_tone) {
            8.0
        } else {
            -12.0
        };
        let dull_penalty = if avg_chroma < 24.0 {
            (24.0 - avg_chroma) * 1.1
        } else {
            0.0
        };
        let score = share_score + chroma_score + tone_bonus - dull_penalty;
        scored.push(Cluster {
            rgb: [avg_r, avg_g, avg_b],
            hue: center_hct.hue,
            chroma: avg_chroma,
            score,
        });
    }
    if scored.is_empty() {
        return None;
    }
    scored.sort_by(|a, b| b.score.total_cmp(&a.score));

    let hue_diff = |a: f64, b: f64| {
        let d = (a - b).abs().rem_euclid(360.0);
        d.min(360.0 - d)
    };
    let mut candidates: Vec<Cluster> = Vec::with_capacity(MAX_CANDIDATES);
    for cluster in scored {
        if candidates
            .iter()
            .all(|chosen| hue_diff(chosen.hue, cluster.hue) >= MIN_HUE_SEP_DEG)
        {
            candidates.push(cluster);
            if candidates.len() >= MAX_CANDIDATES {
                break;
            }
        }
    }

    let best = candidates.into_iter().max_by(|a, b| {
        let sa = a.score + a.chroma * 0.12;
        let sb = b.score + b.chroma * 0.12;
        sa.total_cmp(&sb)
    })?;
    Some([best.rgb[0], best.rgb[1], best.rgb[2], 255])
}

/// 修正浅色背景下暖色相（橙/黄/红，`15°..=85°`）因低 Tone 导致的脏褐陷落。
fn warm_hue_light_target(hue: f64, seed_chroma: f64) -> (f64, f64, f64) {
    let base_c = seed_chroma.clamp(36.0, 48.0);
    if !(15.0..=85.0).contains(&hue) {
        return (hue, base_c, 40.0);
    }
    // 纯黄 65°..=85° 低明度易显橄榄褐，轻度暖化至 54°..=64° 保持明快琥珀金质感。
    let adjusted_hue = if hue >= 65.0 {
        54.0 + ((hue - 65.0) / 20.0) * 10.0
    } else {
        hue
    };
    // 中段橙黄抬升最明显，同时由 WCAG 4.5:1 对比度闭环最终护底。
    let center_t = 1.0 - ((hue - 50.0).abs() / 35.0).clamp(0.0, 1.0);
    let preferred_tone = 47.0 + 5.0 * center_t;
    let target_chroma = seed_chroma.max(52.0).clamp(52.0, 74.0);
    (adjusted_hue, target_chroma, preferred_tone)
}

pub(crate) fn skin_from_seed(seed: Rgba8, is_dark: bool) -> Skin {
    let seed_hct = Hct::from_rgba(seed);
    let hue = seed_hct.hue;
    let is_neutral = seed_hct.chroma < 5.0;

    let neutral_c = if is_neutral {
        seed_hct.chroma.min(2.0)
    } else {
        6.0
    };
    let neutral_var_c = if is_neutral {
        seed_hct.chroma.min(4.0)
    } else {
        10.0
    };
    let primary_c = if is_neutral {
        seed_hct.chroma.min(8.0)
    } else {
        seed_hct.chroma.clamp(36.0, 48.0)
    };
    let secondary_c = if is_neutral {
        seed_hct.chroma.min(4.0)
    } else {
        16.0
    };
    let accent_hue = if is_neutral {
        hue
    } else {
        (hue + 24.0).rem_euclid(360.0)
    };
    let accent_c = if is_neutral {
        primary_c
    } else {
        seed_hct.chroma.clamp(32.0, 44.0)
    };

    let colors = if is_dark {
        let background = Hct::new(hue, neutral_c, 10.0).to_rgba(255);
        let surface = Hct::new(hue, neutral_c, 13.0).to_rgba(224);
        let card = Hct::new(hue, neutral_c, 16.0).to_rgba(208);
        let card_gradient = [
            Hct::new(hue, neutral_c, 20.0).to_rgba(218),
            Hct::new(hue, neutral_c, 15.0).to_rgba(212),
            Hct::new(hue, neutral_c, 11.0).to_rgba(220),
        ];
        let popover = Hct::new(hue, neutral_c, 15.0).to_rgba(242);
        let muted = Hct::new(hue, neutral_var_c, 20.0).to_rgba(255);
        let secondary = Hct::new(hue, secondary_c, 22.0).to_rgba(255);
        let input = Hct::new(hue, neutral_var_c, 18.0).to_rgba(255);
        let primary = Hct::new(hue, primary_c, 80.0).to_rgba(255);
        let accent = Hct::new(accent_hue, accent_c, 80.0).to_rgba(255);

        let foreground = resolve_foreground(
            hue,
            neutral_c * 0.5,
            94.0,
            20.0,
            &[
                background,
                surface,
                card,
                card_gradient[0],
                card_gradient[1],
                card_gradient[2],
                input,
            ],
        );
        let popover_foreground = resolve_foreground(hue, neutral_c * 0.5, 94.0, 15.0, &[popover]);
        let muted_foreground = resolve_foreground(
            hue,
            neutral_var_c,
            74.0,
            20.0,
            &[
                muted,
                background,
                surface,
                card,
                card_gradient[0],
                card_gradient[1],
                card_gradient[2],
            ],
        );
        let primary_foreground =
            resolve_foreground(hue, (primary_c * 0.5).min(24.0), 20.0, 80.0, &[primary]);
        let secondary_foreground =
            resolve_foreground(hue, secondary_c * 0.5, 92.0, 22.0, &[secondary]);
        let accent_foreground = resolve_foreground(
            accent_hue,
            (accent_c * 0.5).min(24.0),
            20.0,
            80.0,
            &[accent],
        );

        let border = [255, 255, 255, 28];
        let border_focused = [primary[0], primary[1], primary[2], 220];
        let ring = [primary[0], primary[1], primary[2], 196];
        let selection = [primary[0], primary[1], primary[2], 68];
        let progress_track = [255, 255, 255, 36];

        let status_bgs = [background, card];
        let success = resolve_foreground(145.0, 42.0, 78.0, 16.0, &status_bgs);
        let warning = resolve_foreground(88.0, 56.0, 84.0, 16.0, &status_bgs);
        let danger = resolve_foreground(25.0, 48.0, 78.0, 16.0, &status_bgs);
        let info = resolve_foreground(230.0, 42.0, 80.0, 16.0, &status_bgs);

        ColorTokens {
            background,
            foreground,
            surface,
            card,
            card_gradient,
            card_gradient_middle: 0.45,
            popover,
            popover_foreground,
            muted,
            muted_foreground,
            primary,
            primary_foreground,
            secondary,
            secondary_foreground,
            accent,
            accent_foreground,
            border,
            border_focused,
            input,
            ring,
            selection,
            progress_track,
            success,
            warning,
            danger,
            info,
        }
    } else {
        let (adj_primary_hue, light_primary_c, light_primary_tone) = if is_neutral {
            (hue, primary_c, 40.0)
        } else {
            warm_hue_light_target(hue, seed_hct.chroma)
        };
        let (adj_accent_hue, light_accent_c, light_accent_tone) = if is_neutral {
            (accent_hue, accent_c, 40.0)
        } else {
            warm_hue_light_target(accent_hue, seed_hct.chroma)
        };
        let background = Hct::new(hue, neutral_c, 97.0).to_rgba(255);
        let surface = Hct::new(hue, neutral_c, 98.5).to_rgba(236);
        let card = Hct::new(hue, neutral_c * 0.5, 99.5).to_rgba(224);
        let card_gradient = [
            Hct::new(hue, neutral_c * 0.5, 100.0).to_rgba(238),
            Hct::new(hue, neutral_c, 98.0).to_rgba(230),
            Hct::new(hue, neutral_c, 96.0).to_rgba(234),
        ];
        let popover = Hct::new(hue, neutral_c * 0.5, 99.5).to_rgba(248);
        let muted = Hct::new(hue, neutral_var_c, 94.0).to_rgba(255);
        let secondary = Hct::new(hue, secondary_c, 94.0).to_rgba(255);
        let input = Hct::new(hue, neutral_c * 0.5, 100.0).to_rgba(255);
        let light_bgs = [background, card];
        let primary = resolve_accent_on_surfaces(
            adj_primary_hue,
            light_primary_c,
            light_primary_tone,
            false,
            &light_bgs,
        );
        let accent = resolve_accent_on_surfaces(
            adj_accent_hue,
            light_accent_c,
            light_accent_tone,
            false,
            &light_bgs,
        );

        let foreground = resolve_foreground(
            hue,
            neutral_c,
            12.0,
            96.0,
            &[
                background,
                surface,
                card,
                card_gradient[0],
                card_gradient[1],
                card_gradient[2],
                input,
            ],
        );
        let popover_foreground = resolve_foreground(hue, neutral_c, 12.0, 99.5, &[popover]);
        let muted_foreground = resolve_foreground(
            hue,
            neutral_var_c,
            40.0,
            94.0,
            &[
                muted,
                background,
                surface,
                card,
                card_gradient[0],
                card_gradient[1],
                card_gradient[2],
            ],
        );
        let primary_foreground =
            resolve_foreground(hue, (primary_c * 0.15).min(6.0), 98.0, 40.0, &[primary]);
        let secondary_foreground =
            resolve_foreground(hue, secondary_c * 0.5, 14.0, 94.0, &[secondary]);
        let accent_foreground = resolve_foreground(
            accent_hue,
            (accent_c * 0.15).min(6.0),
            98.0,
            40.0,
            &[accent],
        );

        let border = [foreground[0], foreground[1], foreground[2], 24];
        let border_focused = [primary[0], primary[1], primary[2], 220];
        let ring = [primary[0], primary[1], primary[2], 176];
        let selection = [primary[0], primary[1], primary[2], 42];
        let progress_track = [foreground[0], foreground[1], foreground[2], 28];

        let status_bgs = [background, card];
        let success = resolve_foreground(145.0, 44.0, 38.0, 97.0, &status_bgs);
        let warning = resolve_foreground(72.0, 52.0, 38.0, 97.0, &status_bgs);
        let danger = resolve_foreground(25.0, 56.0, 38.0, 97.0, &status_bgs);
        let info = resolve_foreground(230.0, 44.0, 40.0, 97.0, &status_bgs);

        ColorTokens {
            background,
            foreground,
            surface,
            card,
            card_gradient,
            card_gradient_middle: 0.50,
            popover,
            popover_foreground,
            muted,
            muted_foreground,
            primary,
            primary_foreground,
            secondary,
            secondary_foreground,
            accent,
            accent_foreground,
            border,
            border_focused,
            input,
            ring,
            selection,
            progress_track,
            success,
            warning,
            danger,
            info,
        }
    };

    let tint = if is_dark {
        Hct::new(hue, neutral_c, 14.0).to_rgba(168)
    } else {
        Hct::new(hue, neutral_c * 0.4, 99.0).to_rgba(196)
    };
    let (card_blur, taskbar_blur, bloom) = if is_dark {
        (
            16.0,
            6.0,
            BloomTokens {
                enabled: true,
                radius_dip: 7.0,
                threshold: 0.40,
                intensity: 1.25,
                glow: colors.primary,
                hover_glow_alpha: 88,
                idle_glow_alpha: 36,
            },
        )
    } else {
        (
            14.0,
            5.0,
            BloomTokens {
                enabled: true,
                radius_dip: 5.0,
                threshold: 0.65,
                intensity: 0.45,
                glow: colors.primary,
                hover_glow_alpha: 48,
                idle_glow_alpha: 16,
            },
        )
    };

    let mode_tag = if is_dark { "dark" } else { "light" };
    let id = format!(
        "seed_{:02x}{:02x}{:02x}_{mode_tag}",
        seed[0], seed[1], seed[2]
    );
    Skin {
        schema: SCHEMA,
        id,
        name_key: "skin.dynamic_seed".to_string(),
        name_zh: if is_dark {
            "动态深色".to_string()
        } else {
            "动态浅色".to_string()
        },
        is_dark,
        high_contrast: false,
        step_dip: STEP_DIP,
        colors,
        surface_card: SurfaceMaterial::NativeGlass {
            backdrop: crate::NativeBackdropKind::Acrylic,
            blur_dip: card_blur,
            tint,
        },
        surface_taskbar: SurfaceMaterial::NativeGlass {
            backdrop: crate::NativeBackdropKind::Acrylic,
            blur_dip: taskbar_blur,
            tint,
        },
        bloom,
        radius: builtins::default_radius(),
        spacing: builtins::default_spacing(),
        typography: builtins::default_typography(),
        controls: builtins::default_controls(),
        icon_pack: crate::IconPackId::FluentRegular,
    }
}

/// 基于 HCT 将种子色精准注入强调色相关 Token（保持 WCAG >= 4.5:1 对比度兜底），
/// 完整保留中性底色、材质槽位、圆角、间距与排版；高对比度皮肤下跳过注入。
/// 可选传入半透任务栏真实采样背景相对亮度 `sampled_bg_luminance`（`0.0..=1.0`，严禁传入独立玻璃表面）以连续校准对比度。
pub(crate) fn apply_accent_seed_with_bg_luminance(
    skin: &mut Skin,
    seed: Rgba8,
    sampled_bg_luminance: Option<f64>,
) {
    if skin.high_contrast {
        return;
    }

    let seed_hct = Hct::from_rgba(seed);
    let hue = seed_hct.hue;
    let is_neutral = seed_hct.chroma < 5.0;

    let (primary_hue, primary_c, light_primary_tone) = if is_neutral {
        (hue, seed_hct.chroma.min(8.0), 40.0)
    } else if skin.is_dark {
        (hue, seed_hct.chroma.clamp(36.0, 48.0), 80.0)
    } else {
        warm_hue_light_target(hue, seed_hct.chroma)
    };
    let raw_accent_hue = if is_neutral {
        hue
    } else {
        (hue + 24.0).rem_euclid(360.0)
    };
    let (accent_hue, accent_c, light_accent_tone) = if is_neutral {
        (raw_accent_hue, primary_c, 40.0)
    } else if skin.is_dark {
        (raw_accent_hue, seed_hct.chroma.clamp(32.0, 44.0), 80.0)
    } else {
        warm_hue_light_target(raw_accent_hue, seed_hct.chroma)
    };

    let bg_sample = sampled_bg_luminance
        .filter(|lum| lum.is_finite())
        .map(|lum| {
            let clamped = lum.clamp(0.0, 1.0);
            let tone_bg = lstar_from_y(clamped * 100.0);
            (tone_bg, Hct::new(0.0, 0.0, tone_bg).to_rgba(255))
        });
    let mut surface_bgs = Vec::with_capacity(3);
    if let Some((_, bg_rgba)) = bg_sample {
        // 半透任务栏直接绘制于实时采样背景上，以真实背景为准；皮肤卡片底色保留兜底约束。
        surface_bgs.push(bg_rgba);
    } else {
        surface_bgs.push(skin.colors.background);
        surface_bgs.push(skin.colors.card);
    }

    let (
        preferred_primary_tone,
        preferred_accent_tone,
        preferred_on_accent_tone,
        on_primary_c,
        on_accent_c,
    ) = if skin.is_dark {
        let dark_tone = bg_sample.map_or(80.0, |(tone_bg, _)| (tone_bg + 52.0).clamp(72.0, 94.0));
        (
            dark_tone,
            dark_tone,
            20.0,
            (primary_c * 0.5).min(24.0),
            (accent_c * 0.5).min(24.0),
        )
    } else {
        let (p_tone, a_tone) = if let Some((tone_bg, _)) = bg_sample {
            let calibrated = (tone_bg - 52.0).clamp(24.0, 50.0);
            let p_bonus = (light_primary_tone - 40.0).max(0.0);
            let a_bonus = (light_accent_tone - 40.0).max(0.0);
            (
                (calibrated + p_bonus).clamp(24.0, 54.0),
                (calibrated + a_bonus).clamp(24.0, 54.0),
            )
        } else {
            (light_primary_tone, light_accent_tone)
        };
        (
            p_tone,
            a_tone,
            98.0,
            (primary_c * 0.15).min(6.0),
            (accent_c * 0.15).min(6.0),
        )
    };

    let primary = resolve_accent_on_surfaces(
        primary_hue,
        primary_c,
        preferred_primary_tone,
        skin.is_dark,
        &surface_bgs,
    );
    let accent = resolve_accent_on_surfaces(
        accent_hue,
        accent_c,
        preferred_accent_tone,
        skin.is_dark,
        &surface_bgs,
    );

    let primary_tone = Hct::from_rgba(primary).tone;
    let accent_tone = Hct::from_rgba(accent).tone;
    let primary_foreground = resolve_foreground(
        primary_hue,
        on_primary_c,
        preferred_on_accent_tone,
        primary_tone,
        &[primary],
    );
    let accent_foreground = resolve_foreground(
        accent_hue,
        on_accent_c,
        preferred_on_accent_tone,
        accent_tone,
        &[accent],
    );

    skin.colors.primary = primary;
    skin.colors.primary_foreground = primary_foreground;
    skin.colors.accent = accent;
    skin.colors.accent_foreground = accent_foreground;
    skin.colors.border_focused = [
        primary[0],
        primary[1],
        primary[2],
        skin.colors.border_focused[3],
    ];
    skin.colors.ring = [primary[0], primary[1], primary[2], skin.colors.ring[3]];
    skin.colors.selection = [primary[0], primary[1], primary[2], skin.colors.selection[3]];
    skin.bloom.glow = [primary[0], primary[1], primary[2], skin.bloom.glow[3]];

    if let Some((tone_bg, bg_rgba)) = bg_sample {
        if contrast_ratio(skin.colors.foreground, bg_rgba) < 4.5 {
            let fg_hct = Hct::from_rgba(skin.colors.foreground);
            let target_tone = if skin.is_dark { 94.0 } else { 12.0 };
            skin.colors.foreground = resolve_foreground(
                fg_hct.hue,
                fg_hct.chroma.min(8.0),
                target_tone,
                tone_bg,
                &[bg_rgba],
            );
        }
        if contrast_ratio(skin.colors.muted_foreground, bg_rgba) < 4.5 {
            let mf_hct = Hct::from_rgba(skin.colors.muted_foreground);
            let target_tone = if skin.is_dark { 78.0 } else { 32.0 };
            skin.colors.muted_foreground = resolve_foreground(
                mf_hct.hue,
                mf_hct.chroma.min(10.0),
                target_tone,
                tone_bg,
                &[bg_rgba],
            );
        }
    }
}

/// 在给定表面背景上解析满足 WCAG `>= 4.5:1` 的强调色；极端冲突自定义皮肤下回退黑白中更优者。
fn resolve_accent_on_surfaces(
    hue: f64,
    chroma: f64,
    preferred_tone: f64,
    is_dark: bool,
    bgs: &[Rgba8],
) -> Rgba8 {
    const MIN_CONTRAST: f64 = 4.5;
    let mut tone = preferred_tone.clamp(0.0, 100.0);
    let mut candidate = Hct::new(hue, chroma, tone).to_rgba(255);
    while bgs
        .iter()
        .any(|&bg| contrast_ratio(candidate, bg) < MIN_CONTRAST)
    {
        if is_dark {
            if tone >= 100.0 {
                candidate = [255, 255, 255, 255];
                break;
            }
            tone = (tone + 1.0).min(100.0);
        } else {
            if tone <= 0.0 {
                candidate = [0, 0, 0, 255];
                break;
            }
            tone = (tone - 1.0).max(0.0);
        }
        candidate = Hct::new(hue, chroma, tone).to_rgba(255);
    }

    let min_contrast = |fg: Rgba8| {
        bgs.iter()
            .map(|&bg| contrast_ratio(fg, bg))
            .fold(f64::INFINITY, f64::min)
    };
    if min_contrast(candidate) < MIN_CONTRAST {
        let white = [255, 255, 255, 255];
        let black = [0, 0, 0, 255];
        let best_bw = if min_contrast(white) >= min_contrast(black) {
            white
        } else {
            black
        };
        if min_contrast(best_bw) > min_contrast(candidate) {
            return best_bw;
        }
    }
    candidate
}

/// 确保前景与背景 tone 差 `>= 50` 且对所有目标背景满足 WCAG `contrast_ratio >= 4.5`。
fn resolve_foreground(
    hue: f64,
    chroma: f64,
    preferred_tone: f64,
    bg_tone: f64,
    bgs: &[Rgba8],
) -> Rgba8 {
    const MIN_CONTRAST: f64 = 4.5;
    let avg_lum = bgs.iter().copied().map(relative_luminance).sum::<f64>() / bgs.len() as f64;
    // WCAG 交叉点 sqrt(0.05 * 1.05) - 0.05 ≈ 0.1791：暗底向亮推，亮底向暗推必可超过 4.58:1。
    let push_light = avg_lum <= 0.1791;

    let mut tone = if push_light {
        preferred_tone.max(bg_tone + 50.0).clamp(0.0, 100.0)
    } else {
        preferred_tone.min(bg_tone - 50.0).clamp(0.0, 100.0)
    };

    let mut candidate = Hct::new(hue, chroma, tone).to_rgba(255);
    while bgs
        .iter()
        .any(|&bg| contrast_ratio(candidate, bg) < MIN_CONTRAST)
    {
        if push_light {
            if tone >= 100.0 {
                candidate = [255, 255, 255, 255];
                break;
            }
            tone = (tone + 1.0).min(100.0);
        } else {
            if tone <= 0.0 {
                candidate = [0, 0, 0, 255];
                break;
            }
            tone = (tone - 1.0).max(0.0);
        }
        candidate = Hct::new(hue, chroma, tone).to_rgba(255);
    }

    for &bg in bgs {
        let ratio = contrast_ratio(candidate, bg);
        assert!(
            ratio >= MIN_CONTRAST,
            "foreground {candidate:?} vs background {bg:?} contrast {ratio:.3} < {MIN_CONTRAST}"
        );
    }
    candidate
}

// --- 标准 sRGB / CIE XYZ (D65) / CIELAB / CAM16 数学实现 ---

const SRGB_TO_XYZ: [[f64; 3]; 3] = [
    [0.41233895, 0.35762064, 0.18051042],
    [0.2126, 0.7152, 0.0722],
    [0.01932141, 0.11916382, 0.95034478],
];

const XYZ_TO_CAM16RGB: [[f64; 3]; 3] = [
    [0.401288, 0.650173, -0.051461],
    [-0.250268, 1.204414, 0.045854],
    [-0.002079, 0.048952, 0.953127],
];

const XYZ_TO_SRGB: [[f64; 3]; 3] = invert_3x3(SRGB_TO_XYZ);
const CAM16RGB_TO_XYZ: [[f64; 3]; 3] = invert_3x3(XYZ_TO_CAM16RGB);
const WHITE_POINT_D65: [f64; 3] = mat_mul(SRGB_TO_XYZ, [100.0, 100.0, 100.0]);

struct ViewingConditions {
    aw: f64,
    nbb: f64,
    ncb: f64,
    c: f64,
    nc: f64,
    rgb_d: [f64; 3],
    fl: f64,
    z: f64,
    t_base: f64,
}

static DEFAULT_VC: LazyLock<ViewingConditions> = LazyLock::new(ViewingConditions::srgb_default);

impl ViewingConditions {
    fn srgb_default() -> Self {
        let xyz_w = WHITE_POINT_D65;
        let y_w = xyz_w[1];
        let y_b = y_from_lstar(50.0);
        let la = (200.0 / PI) * y_b / 100.0;
        let f = 1.0;
        let c = 0.69;
        let nc = 1.0;

        let d = (f * (1.0 - (1.0 / 3.6) * ((-la - 42.0) / 92.0).exp())).clamp(0.0, 1.0);
        let rgb_w = mat_mul(XYZ_TO_CAM16RGB, xyz_w);
        let rgb_d = [
            d * (y_w / rgb_w[0]) + 1.0 - d,
            d * (y_w / rgb_w[1]) + 1.0 - d,
            d * (y_w / rgb_w[2]) + 1.0 - d,
        ];

        let k = 1.0 / (5.0 * la + 1.0);
        let k4 = k * k * k * k;
        let k4f = 1.0 - k4;
        let fl = k4 * la + 0.1 * k4f * k4f * (5.0 * la).cbrt();

        let n = y_b / y_w;
        let z = 1.48 + n.sqrt();
        let nbb = 0.725 / n.powf(0.2);
        let ncb = nbb;

        let rgb_aw = [
            adapt(rgb_w[0] * rgb_d[0], fl),
            adapt(rgb_w[1] * rgb_d[1], fl),
            adapt(rgb_w[2] * rgb_d[2], fl),
        ];
        let aw = (2.0 * rgb_aw[0] + rgb_aw[1] + 0.05 * rgb_aw[2]) * nbb;
        let t_base = (1.64 - 0.29_f64.powf(n)).powf(0.73);

        Self {
            aw,
            nbb,
            ncb,
            c,
            nc,
            rgb_d,
            fl,
            z,
            t_base,
        }
    }
}

const fn mat_mul(m: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

const fn invert_3x3(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let c00 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
    let c01 = -(m[1][0] * m[2][2] - m[1][2] * m[2][0]);
    let c02 = m[1][0] * m[2][1] - m[1][1] * m[2][0];

    let c10 = -(m[0][1] * m[2][2] - m[0][2] * m[2][1]);
    let c11 = m[0][0] * m[2][2] - m[0][2] * m[2][0];
    let c12 = -(m[0][0] * m[2][1] - m[0][1] * m[2][0]);

    let c20 = m[0][1] * m[1][2] - m[0][2] * m[1][1];
    let c21 = -(m[0][0] * m[1][2] - m[0][2] * m[1][0]);
    let c22 = m[0][0] * m[1][1] - m[0][1] * m[1][0];

    let det = m[0][0] * c00 + m[0][1] * c01 + m[0][2] * c02;
    [
        [c00 / det, c10 / det, c20 / det],
        [c01 / det, c11 / det, c21 / det],
        [c02 / det, c12 / det, c22 / det],
    ]
}

fn srgb_to_linear(channel: u8) -> f64 {
    let normalized = f64::from(channel) / 255.0;
    if normalized <= 0.040449936 {
        normalized / 12.92 * 100.0
    } else {
        ((normalized + 0.055) / 1.055).powf(2.4) * 100.0
    }
}

fn linear_to_srgb(linear_100: f64) -> u8 {
    let normalized = (linear_100 / 100.0).clamp(0.0, 1.0);
    let delin = if normalized <= 0.0031308 {
        normalized * 12.92
    } else {
        1.055 * normalized.powf(1.0 / 2.4) - 0.055
    };
    (delin * 255.0).round().clamp(0.0, 255.0) as u8
}

pub(crate) fn lstar_from_y(y: f64) -> f64 {
    let yn = (y / 100.0).max(0.0);
    if yn <= 216.0 / 24389.0 {
        (24389.0 / 27.0) * yn
    } else {
        116.0 * yn.cbrt() - 16.0
    }
}

fn y_from_lstar(lstar: f64) -> f64 {
    let l = lstar.clamp(0.0, 100.0);
    let yn = if l <= 8.0 {
        l / (24389.0 / 27.0)
    } else {
        let fy = (l + 16.0) / 116.0;
        fy * fy * fy
    };
    yn * 100.0
}

fn adapt(component: f64, fl: f64) -> f64 {
    let af = (fl * component.abs() / 100.0).powf(0.42);
    component.signum() * 400.0 * af / (af + 27.13)
}

fn unadapt(adapted: f64, fl: f64) -> f64 {
    let abs_a = adapted.abs().min(399.999999);
    let af = 27.13 * abs_a / (400.0 - abs_a);
    adapted.signum() * (100.0 / fl) * af.powf(1.0 / 0.42)
}

fn cam16_hue_chroma_from_xyz(xyz: [f64; 3], vc: &ViewingConditions) -> (f64, f64) {
    let rgb_c = mat_mul(XYZ_TO_CAM16RGB, xyz);
    let rgb_a = [
        adapt(rgb_c[0] * vc.rgb_d[0], vc.fl),
        adapt(rgb_c[1] * vc.rgb_d[1], vc.fl),
        adapt(rgb_c[2] * vc.rgb_d[2], vc.fl),
    ];

    let a = (11.0 * rgb_a[0] - 12.0 * rgb_a[1] + rgb_a[2]) / 11.0;
    let b = (rgb_a[0] + rgb_a[1] - 2.0 * rgb_a[2]) / 9.0;
    let u = (20.0 * rgb_a[0] + 20.0 * rgb_a[1] + 21.0 * rgb_a[2]) / 20.0;
    let p2 = (40.0 * rgb_a[0] + 20.0 * rgb_a[1] + rgb_a[2]) / 20.0;

    let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
    let ac = p2 * vc.nbb;
    if ac <= 0.0 {
        return (hue, 0.0);
    }
    let j = 100.0 * (ac / vc.aw).powf(vc.c * vc.z);
    if j <= 0.0 {
        return (hue, 0.0);
    }

    let h_rad = hue.to_radians();
    let e_t = 0.25 * ((h_rad + 2.0).cos() + 3.8);
    let t = (50000.0 / 13.0) * vc.nc * vc.ncb * e_t * a.hypot(b) / (u + 0.305);
    if t <= 0.0 {
        return (hue, 0.0);
    }
    let alpha = t.powf(0.9) * vc.t_base;
    let chroma = alpha * (j / 100.0).sqrt();
    (hue, chroma)
}

fn xyz_at_y(y_target: f64, chroma: f64, hue: f64, vc: &ViewingConditions) -> Option<[f64; 3]> {
    let h_rad = hue.to_radians();
    let (sin_h, cos_h) = h_rad.sin_cos();
    let e_t = 0.25 * ((h_rad + 2.0).cos() + 3.8);
    let p1 = (50000.0 / 13.0) * vc.nc * vc.ncb * e_t;

    let eval_j = |j: f64| -> Option<[f64; 3]> {
        if j <= 0.0 {
            return (chroma == 0.0).then_some([0.0, 0.0, 0.0]);
        }
        let ac = vc.aw * (j / 100.0).powf(1.0 / (vc.c * vc.z));
        let p2 = ac / vc.nbb;
        let (a, b) = if chroma == 0.0 {
            (0.0, 0.0)
        } else {
            let alpha = chroma / (j / 100.0).sqrt();
            let t = (alpha / vc.t_base).powf(1.0 / 0.9);
            let denom = 23.0 * p1 + 11.0 * t * cos_h + 108.0 * t * sin_h;
            if denom <= 1e-9 {
                return None;
            }
            let gamma = 23.0 * (p2 + 0.305) * t / denom;
            if gamma < 0.0 {
                return None;
            }
            (gamma * cos_h, gamma * sin_h)
        };

        let r_a = (460.0 * p2 + 451.0 * a + 288.0 * b) / 1403.0;
        let g_a = (460.0 * p2 - 891.0 * a - 261.0 * b) / 1403.0;
        let b_a = (460.0 * p2 - 220.0 * a - 6300.0 * b) / 1403.0;
        if r_a < -0.01 || g_a < -0.01 || b_a < -0.01 {
            return None;
        }
        if r_a >= 399.0 || g_a >= 399.0 || b_a >= 399.0 {
            return None;
        }

        let rgb_c = [
            unadapt(r_a, vc.fl) / vc.rgb_d[0],
            unadapt(g_a, vc.fl) / vc.rgb_d[1],
            unadapt(b_a, vc.fl) / vc.rgb_d[2],
        ];
        Some(mat_mul(CAM16RGB_TO_XYZ, rgb_c))
    };

    let hi_xyz = eval_j(105.0)?;
    if hi_xyz[1] < y_target {
        return None;
    }

    let mut lo = 0.0;
    let mut hi = 105.0;
    let mut best = hi_xyz;
    for _ in 0..36 {
        let mid = 0.5 * (lo + hi);
        match eval_j(mid) {
            Some(xyz) if xyz[1] >= y_target => {
                hi = mid;
                best = xyz;
            }
            _ => {
                lo = mid;
            }
        }
    }
    Some(best)
}

fn in_srgb_gamut(lin_rgb: [f64; 3], tol: f64) -> bool {
    let min = -tol;
    let max = 100.0 + tol;
    lin_rgb
        .into_iter()
        .all(|v| v.is_finite() && (min..=max).contains(&v))
}
