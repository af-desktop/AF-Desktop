use af_render::{Color, Frame, Gradient, Paint, Rect};
use af_skin::{Skin, SurfaceMaterial};

use crate::{snap_dip, with_alpha};

/// `SurfaceFrame` 输出的布局与命中矩形（单位：DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceFrameLayout {
    pub outer: Rect,
    pub content: Rect,
    pub corner_radius_dip: f32,
}

/// 磨砂透明 / 纯色卡片背景框积木。
///
/// 配合 Win11 DWM 原生 Acrylic / Mica 使用时（`native_backdrop_active = true`），
/// 仅叠加克制的 tint、顶部 1px 微高光线与语义圆角描边；
/// 在非原生材质、高对比度或关闭透明时自动回退为纯色底板。
#[derive(Clone, Copy, Debug)]
pub struct SurfaceFrame<'a> {
    pub bounds: Rect,
    pub material: Option<&'a SurfaceMaterial>,
    pub native_backdrop_active: bool,
    /// 原生材质启用时，覆盖层 tint 的不透明度倍率（`0.0..=1.0`）；`None` 时按材质预设自动选取。
    pub overlay_opacity: Option<f32>,
    pub corner_radius_dip: Option<f32>,
    pub padding_dip: Option<f32>,
    pub focused: bool,
}

impl<'a> SurfaceFrame<'a> {
    pub const fn new(bounds: Rect) -> Self {
        Self {
            bounds,
            material: None,
            native_backdrop_active: false,
            overlay_opacity: None,
            corner_radius_dip: None,
            padding_dip: None,
            focused: false,
        }
    }

    pub const fn material(mut self, material: &'a SurfaceMaterial) -> Self {
        self.material = Some(material);
        self
    }

    pub const fn native_backdrop(mut self, active: bool) -> Self {
        self.native_backdrop_active = active;
        self
    }

    pub const fn overlay_opacity(mut self, opacity: f32) -> Self {
        self.overlay_opacity = Some(opacity);
        self
    }

    pub const fn corner_radius(mut self, radius_dip: f32) -> Self {
        self.corner_radius_dip = Some(radius_dip);
        self
    }

    pub const fn padding(mut self, padding_dip: f32) -> Self {
        self.padding_dip = Some(padding_dip);
        self
    }

    pub const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// 仅计算布局与内容区矩形，不发出绘制命令。
    pub fn layout(&self, skin: &Skin) -> SurfaceFrameLayout {
        let outer = Rect::new(
            snap_dip(self.bounds.x),
            snap_dip(self.bounds.y),
            snap_dip(self.bounds.w).max(0.0),
            snap_dip(self.bounds.h).max(0.0),
        );
        let max_radius = outer.w.min(outer.h) * 0.5;
        let corner_radius_dip = self
            .corner_radius_dip
            .unwrap_or(skin.radius.card_dip)
            .clamp(0.0, max_radius);
        let pad = snap_dip(self.padding_dip.unwrap_or(skin.spacing.lg_dip)).max(0.0);
        let content = Rect::new(
            outer.x + pad,
            outer.y + pad,
            (outer.w - pad * 2.0).max(0.0),
            (outer.h - pad * 2.0).max(0.0),
        );
        SurfaceFrameLayout {
            outer,
            content,
            corner_radius_dip,
        }
    }

    /// 向 `frame` 写入背景框绘制命令，并返回布局与命中信息。
    pub fn draw(&self, frame: &mut Frame<'_>, skin: &Skin) -> SurfaceFrameLayout {
        let layout = self.layout(skin);
        if layout.outer.w <= 0.0 || layout.outer.h <= 0.0 {
            return layout;
        }

        let material = self.material.unwrap_or(&skin.surface_card);
        let radius = layout.corner_radius_dip;

        match material {
            SurfaceMaterial::NativeGlass { tint, .. }
                if self.native_backdrop_active && !skin.high_contrast =>
            {
                // Win11 原生 DWM Acrylic/Mica 已自带材质底板，默认 0% 额外覆盖层避免双重压暗；
                // 调用方显式指定 overlay_opacity > 0 时按皮肤 tint 叠加柔和染色。
                let alpha =
                    (self.overlay_opacity.unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8;
                if alpha > 0 {
                    frame.quad(layout.outer, radius, Paint::Solid(with_alpha(*tint, alpha)));
                }
            }
            SurfaceMaterial::Solid { color } => {
                frame.quad(layout.outer, radius, Paint::Solid(*color));
            }
            _ => {
                // 非原生透明环境或高对比度自动回退纯色/卡片底板。
                let fallback = if skin.high_contrast {
                    with_alpha(skin.colors.card, 255)
                } else {
                    with_alpha(skin.colors.card, 242)
                };
                frame.quad(layout.outer, radius, Paint::Solid(fallback));
            }
        }

        let (border_color, border_width) = if self.focused {
            (
                skin.colors.border_focused,
                skin.radius.focus_border_width_dip,
            )
        } else {
            (
                outer_border_color(skin, self.native_backdrop_active),
                skin.radius.border_width_dip,
            )
        };

        // 同心内侧微高光边：浅色原生玻璃下在 8 DIP 外描边内紧贴绘制 7 DIP 内环，
        // 避免深色外描边叠合 DWM 圆角抗锯齿发黑，同时让四角过渡严丝合缝。
        if let Some(highlight_color) =
            inner_highlight_color(skin, self.native_backdrop_active, self.focused)
            && border_width > 0.0
            && layout.outer.w > border_width * 2.0 + 4.0
            && layout.outer.h > border_width * 2.0 + 4.0
        {
            let inner_rect = Rect::new(
                layout.outer.x + border_width,
                layout.outer.y + border_width,
                layout.outer.w - border_width * 2.0,
                layout.outer.h - border_width * 2.0,
            );
            let inner_radius = (radius - border_width).max(0.0);
            frame.quad(
                inner_rect,
                inner_radius,
                Paint::Outline {
                    color: highlight_color,
                    width_dip: border_width,
                },
            );
        }

        // 顶部 1px 玻璃微高光线（高对比度模式关闭）。
        if let Some(colors) = sheen_gradient_colors(skin, self.native_backdrop_active) {
            let inset = radius.max(skin.spacing.sm_dip);
            let sheen_w = layout.outer.w - inset * 2.0;
            if sheen_w > 8.0 {
                let sheen_y = if self.focused {
                    snap_dip(layout.outer.y + 1.0)
                } else {
                    snap_dip(layout.outer.y + border_width.max(1.0))
                };
                let sheen_rect = Rect::new(
                    snap_dip(layout.outer.x + inset),
                    sheen_y,
                    snap_dip(sheen_w),
                    1.0,
                );
                frame.quad(
                    sheen_rect,
                    0.0,
                    Paint::Linear {
                        from: [0.0, 0.5],
                        to: [1.0, 0.5],
                        stops: Gradient {
                            colors,
                            middle: 0.5,
                        },
                    },
                );
            }
        }

        if border_width > 0.0 && border_color[3] > 0 {
            frame.quad(
                layout.outer,
                radius,
                Paint::Outline {
                    color: border_color,
                    width_dip: border_width,
                },
            );
        }

        layout
    }
}

fn outer_border_color(skin: &Skin, native_backdrop_active: bool) -> Color {
    if skin.high_contrast {
        skin.colors.border
    } else if skin.is_dark {
        with_alpha(skin.colors.border, skin.colors.border[3].max(38))
    } else if native_backdrop_active {
        if skin.colors.border[3] == 0 {
            skin.colors.border
        } else {
            with_alpha(skin.colors.border, skin.colors.border[3].min(18))
        }
    } else {
        with_alpha(skin.colors.border, skin.colors.border[3].max(32))
    }
}

fn inner_highlight_color(
    skin: &Skin,
    native_backdrop_active: bool,
    focused: bool,
) -> Option<Color> {
    if native_backdrop_active && !skin.is_dark && !skin.high_contrast && !focused {
        Some(with_alpha(skin.colors.card, 96))
    } else {
        None
    }
}

fn sheen_gradient_colors(skin: &Skin, native_backdrop_active: bool) -> Option<[Color; 3]> {
    if skin.high_contrast {
        return None;
    }
    let sheen_base = if skin.is_dark {
        skin.colors.foreground
    } else {
        skin.colors.card
    };
    let peak_alpha = if skin.is_dark {
        46
    } else if native_backdrop_active {
        72
    } else {
        112
    };
    Some([
        with_alpha(sheen_base, 0),
        with_alpha(sheen_base, peak_alpha),
        with_alpha(sheen_base, 0),
    ])
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use af_skin::BuiltinSkinId;

    use super::*;

    #[test]
    fn outer_border_color_respects_mode_and_native_backdrop() {
        let mut light = Skin::builtin(BuiltinSkinId::LightMinimal);
        light.colors.border = [24, 28, 36, 24];
        assert_eq!(outer_border_color(&light, true), [24, 28, 36, 18]);
        assert_eq!(outer_border_color(&light, false), [24, 28, 36, 32]);

        light.colors.border = [24, 28, 36, 12];
        assert_eq!(outer_border_color(&light, true), [24, 28, 36, 12]);
        assert_eq!(outer_border_color(&light, false), [24, 28, 36, 32]);

        light.colors.border = [24, 28, 36, 0];
        assert_eq!(outer_border_color(&light, true), [24, 28, 36, 0]);
        assert_eq!(outer_border_color(&light, false), [24, 28, 36, 32]);

        light.colors.border = [24, 28, 36, 40];
        assert_eq!(outer_border_color(&light, true), [24, 28, 36, 18]);
        assert_eq!(outer_border_color(&light, false), [24, 28, 36, 40]);

        let mut dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        dark.colors.border = [220, 232, 246, 20];
        assert_eq!(outer_border_color(&dark, true), [220, 232, 246, 38]);
        assert_eq!(outer_border_color(&dark, false), [220, 232, 246, 38]);

        dark.colors.border = [220, 232, 246, 52];
        assert_eq!(outer_border_color(&dark, true), [220, 232, 246, 52]);
        assert_eq!(outer_border_color(&dark, false), [220, 232, 246, 52]);

        let hc = Skin::builtin(BuiltinSkinId::HighContrast);
        assert_eq!(outer_border_color(&hc, true), hc.colors.border);
        assert_eq!(outer_border_color(&hc, false), hc.colors.border);
    }

    #[test]
    fn inner_highlight_only_applies_to_unfocused_light_native_glass() {
        let mut light = Skin::builtin(BuiltinSkinId::LightMinimal);
        light.colors.card = [248, 250, 253, 224];
        assert_eq!(
            inner_highlight_color(&light, true, false),
            Some([248, 250, 253, 96])
        );
        assert!(inner_highlight_color(&light, true, true).is_none());
        assert!(inner_highlight_color(&light, false, false).is_none());
        assert!(inner_highlight_color(&light, false, true).is_none());

        let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        assert!(inner_highlight_color(&dark, true, false).is_none());
        assert!(inner_highlight_color(&dark, true, true).is_none());
        assert!(inner_highlight_color(&dark, false, false).is_none());

        let hc = Skin::builtin(BuiltinSkinId::HighContrast);
        assert!(inner_highlight_color(&hc, true, false).is_none());
        assert!(inner_highlight_color(&hc, false, false).is_none());
    }

    #[test]
    fn sheen_uses_semantic_skin_tokens_and_disables_in_high_contrast() {
        let mut dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        dark.colors.foreground = [220, 232, 246, 255];
        for native in [true, false] {
            let dark_stops = sheen_gradient_colors(&dark, native).expect("dark sheen");
            assert_eq!(dark_stops[0], [220, 232, 246, 0]);
            assert_eq!(dark_stops[1], [220, 232, 246, 46]);
            assert_eq!(dark_stops[2], [220, 232, 246, 0]);
        }

        let mut light = Skin::builtin(BuiltinSkinId::LightMinimal);
        light.colors.card = [248, 250, 253, 224];
        let light_native_stops = sheen_gradient_colors(&light, true).expect("light native sheen");
        assert_eq!(light_native_stops[0], [248, 250, 253, 0]);
        assert_eq!(light_native_stops[1], [248, 250, 253, 72]);
        assert_eq!(light_native_stops[2], [248, 250, 253, 0]);

        let light_solid_stops = sheen_gradient_colors(&light, false).expect("light solid sheen");
        assert_eq!(light_solid_stops[0], [248, 250, 253, 0]);
        assert_eq!(light_solid_stops[1], [248, 250, 253, 112]);
        assert_eq!(light_solid_stops[2], [248, 250, 253, 0]);

        let hc = Skin::builtin(BuiltinSkinId::HighContrast);
        assert!(sheen_gradient_colors(&hc, true).is_none());
        assert!(sheen_gradient_colors(&hc, false).is_none());
    }

    #[test]
    fn draw_succeeds_across_builtin_skins_modes_and_degenerate_rects() {
        let skins = [
            Skin::builtin(BuiltinSkinId::DarkFrosted),
            Skin::builtin(BuiltinSkinId::LightMinimal),
            Skin::builtin(BuiltinSkinId::HighContrast),
        ];
        let rects = [
            Rect::new(0.0, 0.0, 0.0, 0.0),
            Rect::new(0.0, 0.0, -4.0, 10.0),
            Rect::new(0.0, 0.0, 4.0, 4.0),
            Rect::new(0.0, 0.0, 6.0, 6.0),
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(0.0, 0.0, 200.0, 80.0),
        ];

        for skin in &skins {
            for native in [true, false] {
                for rect in rects {
                    let mut frame = Frame::new(96, Duration::ZERO);
                    let layout = SurfaceFrame::new(rect)
                        .native_backdrop(native)
                        .draw(&mut frame, skin);
                    assert!(layout.outer.w >= 0.0 && layout.outer.h >= 0.0);
                    assert!(layout.content.w >= 0.0 && layout.content.h >= 0.0);
                    if rect.w >= 200.0 {
                        assert_eq!(layout.outer, Rect::new(0.0, 0.0, 200.0, 80.0));
                        assert!(layout.content.w > 0.0 && layout.content.h > 0.0);
                    }
                }
            }
        }
    }
}
