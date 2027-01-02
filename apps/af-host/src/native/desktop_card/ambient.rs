//! 桌面媒体卡柔和封面流光底纹（低频漫射高斯模糊 + ~400ms 交叉渐变 + 高对比度/无透明安全降级，零 Win32）。

use af_render::{
    Blend, Color, Effect, EffectSource, Frame, Gradient, Image, Layer, Paint, Rect as DipRect,
    with_alpha,
};
use af_skin::Skin;

const AMBIENT_BLUR_DIP: f32 = 34.0;
const AMBIENT_SATURATION: f32 = 1.25;
const AMBIENT_SCALE_FACTOR: f32 = 1.15;

/// 桌面媒体卡柔和封面流光底纹渲染参数。
#[derive(Clone, Copy)]
pub(in crate::native) struct AmbientCoverGlowVisuals<'a> {
    pub enabled: bool,
    pub system_transparency: bool,
    pub current_cover: Option<(&'a Image, [u32; 2])>,
    pub prev_cover: Option<(&'a Image, [u32; 2])>,
    /// 切歌交叉渐变进度（`0.0` 旧封面 → `1.0` 新封面）。
    pub crossfade_t: f32,
    pub cover_seed: Option<Color>,
    pub cover_luminance: Option<f64>,
}

impl Default for AmbientCoverGlowVisuals<'_> {
    fn default() -> Self {
        Self {
            enabled: false,
            system_transparency: true,
            current_cover: None,
            prev_cover: None,
            crossfade_t: 1.0,
            cover_seed: None,
            cover_luminance: None,
        }
    }
}

fn aspect_fill_rect(bounds: DipRect, natural: [u32; 2], expand: f32) -> DipRect {
    let target = DipRect::new(
        bounds.x - expand,
        bounds.y - expand,
        bounds.w + expand * 2.0,
        bounds.h + expand * 2.0,
    );
    if target.w <= 0.0 || target.h <= 0.0 || natural[0] == 0 || natural[1] == 0 {
        return target;
    }
    let nw = natural[0] as f32;
    let nh = natural[1] as f32;
    let scale = (target.w / nw).max(target.h / nh);
    let w = nw * scale;
    let h = nh * scale;
    let scaled_w = w * AMBIENT_SCALE_FACTOR;
    let scaled_h = h * AMBIENT_SCALE_FACTOR;
    DipRect::new(
        target.x + (target.w - scaled_w) * 0.5,
        target.y + (target.h - scaled_h) * 0.5,
        scaled_w,
        scaled_h,
    )
}

fn ambient_opacities(skin: &Skin, cover_luminance: Option<f64>) -> (f32, f32) {
    let lum = cover_luminance.unwrap_or(0.30).clamp(0.0, 1.0) as f32;
    if skin.is_dark {
        let base_op = (0.26 - (lum - 0.45).max(0.0) * 0.16).clamp(0.14, 0.26);
        let scrim_a = ((52.0 + (lum - 0.20).max(0.0) * 55.0).clamp(52.0, 96.0)) / 255.0;
        (base_op, scrim_a)
    } else {
        let base_op = (0.18 - (0.35 - lum).max(0.0) * 0.08).clamp(0.11, 0.18);
        let scrim_a = ((72.0 + (0.45 - lum).max(0.0) * 88.0).clamp(72.0, 112.0)) / 255.0;
        (base_op, scrim_a)
    }
}

/// 当流光底纹实际生效时返回近似合成底面相对亮度，供进度条 HCT 自适应保证对比度。
#[cfg(test)]
pub(in crate::native) fn ambient_effective_luminance(
    skin: &Skin,
    visuals: &AmbientCoverGlowVisuals<'_>,
) -> Option<f64> {
    if !visuals.enabled
        || skin.high_contrast
        || !visuals.system_transparency
        || (visuals.current_cover.is_none() && visuals.prev_cover.is_none())
    {
        return None;
    }
    let lum = visuals.cover_luminance.unwrap_or(0.30).clamp(0.0, 1.0);
    Some(ambient_blended_luminance(skin, Some(lum)))
}

/// 仅依据封面平均亮度计算流光叠加后的近似合成亮度（不依赖已上传 GPU 纹理句柄）。
pub(in crate::native) fn ambient_blended_luminance(
    skin: &Skin,
    cover_luminance: Option<f64>,
) -> f64 {
    let lum = cover_luminance.unwrap_or(0.30).clamp(0.0, 1.0);
    let (base_op, scrim_a) = ambient_opacities(skin, Some(lum));
    let base_lum = af_skin::relative_luminance(skin.colors.card);
    let scrim_lum = af_skin::relative_luminance(if skin.is_dark {
        skin.colors.background
    } else {
        skin.colors.card
    });
    let after_glow = base_lum * (1.0 - f64::from(base_op)) + lum * f64::from(base_op);
    (after_glow * (1.0 - f64::from(scrim_a)) + scrim_lum * f64::from(scrim_a)).clamp(0.0, 1.0)
}

fn push_blurred_cover_layer<'a>(
    frame: &mut Frame<'a>,
    outer: DipRect,
    outer_radius_dip: f32,
    skin: &Skin,
    image: &'a Image,
    natural_px: [u32; 2],
    opacity: f32,
) {
    if opacity <= 0.001 {
        return;
    }
    let layer_bounds = DipRect::new(
        outer.x - AMBIENT_BLUR_DIP,
        outer.y - AMBIENT_BLUR_DIP,
        outer.w + AMBIENT_BLUR_DIP * 2.0,
        outer.h + AMBIENT_BLUR_DIP * 2.0,
    );
    let fill_rect = aspect_fill_rect(outer, natural_px, AMBIENT_BLUR_DIP);
    let mut content = Frame::new(frame.dpi, frame.time);
    content.quad(fill_rect, 0.0, Paint::Image(image));
    let mut mask = Frame::new(frame.dpi, frame.time);
    mask.quad(
        outer,
        outer_radius_dip,
        Paint::Solid(with_alpha(skin.colors.foreground, 255)),
    );
    frame.effect(
        Layer {
            bounds: layer_bounds,
            opacity: opacity.clamp(0.0, 1.0),
            blend: Blend::Over,
        },
        content,
        Some(mask),
        Effect::BlurSaturated {
            source: EffectSource::Layer,
            radius_dip: AMBIENT_BLUR_DIP,
            saturation: AMBIENT_SATURATION,
        },
    );
}

/// 在卡片玻璃底层绘制柔和封面低频漫射流光。
///
/// 返回 `true` 表示已发射流光图层；关闭、高对比度或系统关闭透明时立即返回 `false` 零开销降级。
pub(in crate::native) fn draw_ambient_cover_glow<'a>(
    frame: &mut Frame<'a>,
    outer: DipRect,
    outer_radius_dip: f32,
    skin: &'a Skin,
    visuals: &AmbientCoverGlowVisuals<'a>,
) -> bool {
    if !visuals.enabled || skin.high_contrast || !visuals.system_transparency {
        return false;
    }
    if visuals.current_cover.is_none() && visuals.prev_cover.is_none() {
        return false;
    }
    if outer.w <= 0.0 || outer.h <= 0.0 {
        return false;
    }

    let (base_op, scrim_a) = ambient_opacities(skin, visuals.cover_luminance);
    let t = if visuals.crossfade_t.is_finite() {
        visuals.crossfade_t.clamp(0.0, 1.0)
    } else {
        1.0
    };

    let mut emitted = false;
    if let Some((prev_img, prev_nat)) = visuals.prev_cover
        && t < 0.999
    {
        push_blurred_cover_layer(
            frame,
            outer,
            outer_radius_dip,
            skin,
            prev_img,
            prev_nat,
            base_op * (1.0 - t),
        );
        emitted = true;
    }
    if let Some((cur_img, cur_nat)) = visuals.current_cover
        && t > 0.001
    {
        push_blurred_cover_layer(
            frame,
            outer,
            outer_radius_dip,
            skin,
            cur_img,
            cur_nat,
            base_op * t,
        );
        emitted = true;
    }
    if !emitted {
        return false;
    }

    let accent_rgb = visuals.cover_seed.unwrap_or(skin.colors.accent);
    let wash_alpha = if skin.is_dark { 28 } else { 18 };
    frame.quad(
        outer,
        outer_radius_dip,
        Paint::Radial {
            center: [0.16, 0.18],
            radii: [0.78, 0.85],
            stops: Gradient {
                colors: [
                    with_alpha(accent_rgb, wash_alpha),
                    with_alpha(accent_rgb, wash_alpha / 3),
                    with_alpha(accent_rgb, 0),
                ],
                middle: 0.45,
            },
        },
    );

    let scrim_u8 = (scrim_a * 255.0).round().clamp(0.0, 255.0) as u8;
    let scrim_base = if skin.is_dark {
        skin.colors.background
    } else {
        skin.colors.card
    };
    frame.quad(
        outer,
        outer_radius_dip,
        Paint::Solid(with_alpha(scrim_base, scrim_u8)),
    );
    true
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use af_skin::BuiltinSkinId;

    use super::*;

    #[test]
    fn ambient_glow_degrades_safely_when_disabled_high_contrast_or_no_transparency() {
        let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let hc = Skin::builtin(BuiltinSkinId::HighContrast);
        let outer = DipRect::new(0.0, 0.0, 460.0, 428.0);
        let mut frame = Frame::new(96, Duration::ZERO);

        let disabled = AmbientCoverGlowVisuals::default();
        assert!(!draw_ambient_cover_glow(
            &mut frame,
            outer,
            dark.radius.card_dip,
            &dark,
            &disabled,
        ));
        assert_eq!(ambient_effective_luminance(&dark, &disabled), None);

        let no_trans = AmbientCoverGlowVisuals {
            enabled: true,
            system_transparency: false,
            ..Default::default()
        };
        assert!(!draw_ambient_cover_glow(
            &mut frame,
            outer,
            dark.radius.card_dip,
            &dark,
            &no_trans,
        ));

        let hc_on = AmbientCoverGlowVisuals {
            enabled: true,
            system_transparency: true,
            ..Default::default()
        };
        assert!(!draw_ambient_cover_glow(
            &mut frame,
            outer,
            hc.radius.card_dip,
            &hc,
            &hc_on,
        ));
        assert_eq!(ambient_effective_luminance(&hc, &hc_on), None);
    }

    #[test]
    fn ambient_opacities_stay_restrained_across_luminance_range() {
        let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let light = Skin::builtin(BuiltinSkinId::LightMinimal);

        let (d_op_dark, d_scrim_dark) = ambient_opacities(&dark, Some(0.05));
        let (d_op_bright, d_scrim_bright) = ambient_opacities(&dark, Some(0.95));
        assert!((0.14..=0.26).contains(&d_op_dark));
        assert!((0.14..=0.26).contains(&d_op_bright));
        assert!(d_op_bright < d_op_dark);
        assert!(d_scrim_bright > d_scrim_dark);

        let (l_op_dark, l_scrim_dark) = ambient_opacities(&light, Some(0.05));
        let (l_op_bright, l_scrim_bright) = ambient_opacities(&light, Some(0.95));
        assert!((0.11..=0.18).contains(&l_op_dark));
        assert!((0.11..=0.18).contains(&l_op_bright));
        assert!(l_op_dark < l_op_bright);
        assert!(l_scrim_dark > l_scrim_bright);
    }
}
