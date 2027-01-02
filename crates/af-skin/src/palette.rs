//! 由当前皮肤主强调色派生的统一 6 角色色盘（供频谱、渐变、高光核芯与峰值点缀共用）。

use crate::{
    Rgba8, Skin,
    hct::{Hct, warm_hue_light_target},
};

/// 跨组件共享的强调色派生色盘（深/浅/高对比与中性灰种子均保证和谐一致）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccentPalette {
    /// 主强调色（0° 同色相，与 `skin.colors.primary` / `skin.colors.accent` 一致）。
    pub primary: Rgba8,
    /// 冷侧邻近色（H - 34°，用于 `SiriWave` 左丝带与多色渐变）。
    pub analogous_cool: Rgba8,
    /// 暖侧邻近色（H + 34°，用于 `SiriWave` 右丝带、`VfdMeter` 中高段与封面注水渐变）。
    pub analogous_warm: Rgba8,
    /// 高能点缀色（克制分裂对比色，仅用于 `VfdMeter` 顶段、`SegmentShadow`/`MatrixLed` 顶格 1 格点睛）。
    pub peak_accent: Rgba8,
    /// 同色系高光核芯（用于 `SiriWave` 中心亮丝脊、歌词星芒核芯）。
    pub bright: Rgba8,
    /// 同色系柔和辅色（用于底衬、尾迹与轻柔过渡）。
    pub soft: Rgba8,
}

fn derive_analogous(hue: f64, chroma: f64, tone: f64, is_dark: bool) -> Rgba8 {
    if is_dark {
        Hct::new(hue, chroma.clamp(42.0, 74.0), tone.clamp(68.0, 82.0)).to_rgba(255)
    } else {
        let (adj_hue, target_c, pref_tone) = warm_hue_light_target(hue, chroma);
        let eff_c = target_c.clamp(42.0, 74.0);
        let eff_t = if (15.0..=85.0).contains(&hue) {
            pref_tone.clamp(42.0, 52.0)
        } else {
            tone.clamp(34.0, 48.0)
        };
        Hct::new(adj_hue, eff_c, eff_t).to_rgba(255)
    }
}

fn derive_peak_accent(hue: f64, chroma: f64, is_dark: bool) -> Rgba8 {
    let mut peak_hue = (hue + 142.0).rem_euclid(360.0);
    // 浅色背景下 72°..=115° 易显脏橄榄黄，自动翻转到对侧分裂色相保持通透高能质感。
    if !is_dark && (72.0..=115.0).contains(&peak_hue) {
        peak_hue = (hue - 142.0).rem_euclid(360.0);
        if (72.0..=115.0).contains(&peak_hue) {
            peak_hue = 38.0;
        }
    }
    let peak_chroma = chroma.max(66.0).clamp(66.0, 92.0);
    let peak_tone = if is_dark { 69.0 } else { 47.0 };
    Hct::new(peak_hue, peak_chroma, peak_tone).to_rgba(255)
}

pub(crate) fn accent_palette_for_skin(skin: &Skin, bg_luminance: Option<f64>) -> AccentPalette {
    if skin.high_contrast {
        return AccentPalette {
            primary: skin.colors.accent,
            analogous_cool: skin.colors.accent,
            analogous_warm: skin.colors.warning,
            peak_accent: skin.colors.danger,
            bright: skin.colors.foreground,
            soft: skin.colors.muted_foreground,
        };
    }

    let base = match bg_luminance.filter(|v| v.is_finite()) {
        Some(lum) => skin.adaptive_indicator_accent(Some(lum), 3.2),
        None => [
            skin.colors.primary[0],
            skin.colors.primary[1],
            skin.colors.primary[2],
            255,
        ],
    };
    let hct = Hct::from_rgba(base);
    let (h, c, t) = (hct.hue, hct.chroma, hct.tone);

    // 中性灰种子保持无彩色阶梯，不凭空捏造彩虹色。
    if c < 6.0 {
        let shift = if skin.is_dark { 6.0 } else { -6.0 };
        return AccentPalette {
            primary: base,
            analogous_cool: Hct::new(h, c, (t - shift).clamp(10.0, 96.0)).to_rgba(255),
            analogous_warm: Hct::new(h, c, (t + shift).clamp(10.0, 96.0)).to_rgba(255),
            peak_accent: monochrome_peak_color(skin),
            bright: if skin.is_dark {
                Hct::new(h, c, (t + 16.0).clamp(86.0, 98.0)).to_rgba(255)
            } else {
                Hct::new(h, c, (t - 16.0).clamp(10.0, 34.0)).to_rgba(255)
            },
            soft: if skin.is_dark {
                Hct::new(h, c, (t - 10.0).clamp(52.0, 82.0)).to_rgba(255)
            } else {
                Hct::new(h, c, (t + 12.0).clamp(44.0, 66.0)).to_rgba(255)
            },
        };
    }

    let cool_hue = (h - 34.0).rem_euclid(360.0);
    let warm_hue = (h + 34.0).rem_euclid(360.0);
    let analogous_cool = derive_analogous(cool_hue, c, t, skin.is_dark);
    let analogous_warm = derive_analogous(warm_hue, c, t, skin.is_dark);
    let peak_accent = derive_peak_accent(h, c, skin.is_dark);
    let bright = if skin.is_dark {
        Hct::new(h, (c * 0.65).min(48.0), (t + 16.0).clamp(84.0, 94.0)).to_rgba(255)
    } else {
        Hct::new(h, c.clamp(46.0, 72.0), (t - 10.0).clamp(24.0, 38.0)).to_rgba(255)
    };
    let soft = if skin.is_dark {
        Hct::new(h, (c * 0.78).min(52.0), (t - 8.0).clamp(58.0, 76.0)).to_rgba(255)
    } else {
        Hct::new(h, (c * 0.85).min(56.0), (t + 10.0).clamp(44.0, 58.0)).to_rgba(255)
    };

    AccentPalette {
        primary: base,
        analogous_cool,
        analogous_warm,
        peak_accent,
        bright,
        soft,
    }
}

/// 极简单色模式下的顶格 1 格高对比亮点颜色（深色纯白满亮，浅色极深锐黑防隐身，高对比用 `primary`）。
pub(crate) fn monochrome_peak_color(skin: &Skin) -> Rgba8 {
    if skin.high_contrast {
        skin.colors.primary
    } else if skin.is_dark {
        [255, 255, 255, 255]
    } else {
        [16, 20, 28, 255]
    }
}

impl Skin {
    /// 返回由当前皮肤主强调色派生的统一 6 角色色盘（默认背景）。
    pub fn accent_palette(&self) -> AccentPalette {
        self.accent_palette_on_bg(None)
    }

    /// 返回按可选采样背景相对亮度自适应校准后的统一 6 角色派生色盘。
    pub fn accent_palette_on_bg(&self, bg_luminance: Option<f64>) -> AccentPalette {
        accent_palette_for_skin(self, bg_luminance)
    }

    /// 极简单色模式下的顶格 1 格高对比亮点颜色（深色纯白、浅色锐黑、高对比 `primary`）。
    pub fn monochrome_peak_color(&self) -> Rgba8 {
        monochrome_peak_color(self)
    }
}
