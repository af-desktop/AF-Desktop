use af_render::{Frame, Image, Paint, Rect};
use af_skin::Skin;

use crate::{snap_dip, with_alpha};

/// 封面在容器盒内的对齐方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoverAlign {
    /// 水平左对齐、垂直居中（适合左侧封面 + 右侧文本布局）。
    Start,
    /// 水平与垂直均居中。
    #[default]
    Center,
}

/// 统一 SMTC 封面多尺寸自适应策略（覆盖任务栏、大图预览、桌面媒体卡、切歌通知与全量面板）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CoverAdaptivePolicy {
    /// 横向任务栏：以高度为基准，横向自然展宽至宽屏比例（最高约 16:9），受容器最大宽约束。
    Taskbar,
    /// 纵向任务栏：以宽度为基准，纵向自然展高，受容器最大高约束。
    TaskbarVertical,
    /// 桌面媒体卡片：温和宽幅上限（`<= 1.48`）与温和等面积收敛，避免宽封面挤爆右侧歌名/歌手。
    DesktopCard,
    /// 切歌灵动通知：温和宽幅上限（`<= 1.45`），保护右侧曲目与歌手阅读宽度。
    TrackToast,
    /// 全量控制面板 Hero 封面：温和宽幅上限（`<= 1.45`），保证右侧信息与频谱区不被挤压。
    FullPanel,
    /// 封面浮光大图预览（`FloatingHalo`）：按源图真实比例（`0.75..=1.85`）做等面积完整适配。
    PreviewHalo {
        base_side_dip: f32,
        min_side_dip: f32,
    },
    /// 自定义温和比例区间与等面积开关。
    Custom {
        min_aspect: f32,
        max_aspect: f32,
        equal_area: bool,
    },
}

/// 从源图像素尺寸提取有效宽高比（无效或非有限返回 `None`）。
pub fn cover_aspect_from_size(source_size: Option<[u32; 2]>) -> Option<f32> {
    match source_size {
        Some([w, h]) if w > 0 && h > 0 => {
            let aspect = w as f32 / h as f32;
            (aspect.is_finite() && aspect > 0.0).then_some(aspect)
        }
        _ => None,
    }
}

/// 根据源图宽高比、容器盒最大宽高与场景策略，自适应计算实际封面逻辑尺寸 `[w, h]`（单位：DIP）。
///
/// 约定：
/// - `aspect` 为 `None` 或非法值时优雅退回 `1:1` 正方形（受 `max_w / max_h` 约束）。
/// - 返回值始终满足 `1.0 <= w <= max_w` 与 `1.0 <= h <= max_h`（当容器宽高均为正时）。
pub fn adaptive_cover_size_from_aspect(
    aspect: Option<f32>,
    max_w: f32,
    max_h: f32,
    policy: CoverAdaptivePolicy,
) -> [f32; 2] {
    if !max_w.is_finite() || !max_h.is_finite() || max_w <= 0.0 || max_h <= 0.0 {
        return [0.0, 0.0];
    }
    let raw_aspect = aspect.filter(|a| a.is_finite() && *a > 0.0).unwrap_or(1.0);
    let square = max_w.min(max_h);

    let (w, h) = match policy {
        CoverAdaptivePolicy::Taskbar => {
            let a = raw_aspect.clamp(0.75, 1.85);
            let h = max_h;
            let w = (h * a).min(max_w);
            (w, h)
        }
        CoverAdaptivePolicy::TaskbarVertical => {
            let a = raw_aspect.clamp(0.56, 1.35);
            let w = max_w;
            let h = (w / a).min(max_h);
            (w, h)
        }
        CoverAdaptivePolicy::DesktopCard => {
            let a = raw_aspect.clamp(0.75, 1.48);
            fit_gentle_box(a, square, max_w, max_h, true)
        }
        CoverAdaptivePolicy::TrackToast | CoverAdaptivePolicy::FullPanel => {
            let a = raw_aspect.clamp(0.75, 1.45);
            fit_gentle_box(a, square, max_w, max_h, false)
        }
        CoverAdaptivePolicy::PreviewHalo {
            base_side_dip,
            min_side_dip,
        } => {
            let a = raw_aspect.clamp(0.75, 1.85);
            let base = base_side_dip.max(1.0).min(max_w).min(max_h);
            let min_s = min_side_dip.max(1.0).min(max_w).min(max_h);
            if (a - 1.0).abs() <= 0.02 {
                (base, base)
            } else if a > 1.0 {
                let target_area = base * base * 1.15;
                let mut w = (target_area * a).sqrt();
                let mut h = w / a;
                if w > max_w {
                    w = max_w;
                    h = w / a;
                }
                if h > max_h {
                    h = max_h;
                    w = (h * a).min(max_w);
                }
                if h < min_s {
                    h = min_s;
                    w = (h * a).min(max_w);
                }
                (w, h)
            } else {
                let target_area = base * base;
                let mut h = (target_area / a).sqrt();
                let mut w = h * a;
                if h > max_h {
                    h = max_h;
                    w = h * a;
                }
                if w > max_w {
                    w = max_w;
                    h = (w / a).min(max_h);
                }
                if w < min_s {
                    w = min_s;
                    h = (w / a).min(max_h);
                }
                (w, h)
            }
        }
        CoverAdaptivePolicy::Custom {
            min_aspect,
            max_aspect,
            equal_area,
        } => {
            let lo = min_aspect.max(0.1);
            let hi = max_aspect.max(lo);
            let a = raw_aspect.clamp(lo, hi);
            fit_gentle_box(a, square, max_w, max_h, equal_area)
        }
    };

    let snapped_w = snap_dip(w).clamp(1.0_f32.min(max_w), max_w);
    let snapped_h = snap_dip(h).clamp(1.0_f32.min(max_h), max_h);
    [snapped_w, snapped_h]
}

fn fit_gentle_box(
    aspect: f32,
    base_side: f32,
    max_w: f32,
    max_h: f32,
    equal_area: bool,
) -> (f32, f32) {
    if (aspect - 1.0).abs() <= 0.02 {
        return (base_side, base_side);
    }
    if equal_area {
        let area = base_side * base_side;
        let mut w = (area * aspect).sqrt();
        let mut h = w / aspect;
        if w > max_w {
            w = max_w;
            h = w / aspect;
        }
        if h > max_h {
            h = max_h;
            w = h * aspect;
        }
        (w.min(max_w), h.min(max_h))
    } else {
        let h = max_h;
        let w = (h * aspect).min(max_w);
        (w, h)
    }
}

/// 根据源图像素尺寸、容器盒最大宽高与场景策略计算自适应封面逻辑尺寸 `[w, h]`。
pub fn adaptive_cover_size(
    source_size: Option<[u32; 2]>,
    max_w: f32,
    max_h: f32,
    policy: CoverAdaptivePolicy,
) -> [f32; 2] {
    adaptive_cover_size_from_aspect(cover_aspect_from_size(source_size), max_w, max_h, policy)
}

/// 在给定容器盒 `bounds` 内按策略与对齐方式计算封面实际绘制矩形。
pub fn adaptive_cover_rect(
    bounds: Rect,
    source_size: Option<[u32; 2]>,
    policy: CoverAdaptivePolicy,
    align: CoverAlign,
) -> Rect {
    let [w, h] = adaptive_cover_size(source_size, bounds.w.max(0.0), bounds.h.max(0.0), policy);
    let x = match align {
        CoverAlign::Start => snap_dip(bounds.x),
        CoverAlign::Center => snap_dip(bounds.x + (bounds.w - w) * 0.5),
    };
    let y = snap_dip(bounds.y + (bounds.h - h) * 0.5);
    Rect::new(x, y, w, h)
}

/// 封面图像在框内的缩放策略。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoverFit {
    /// 铺满封面区域。
    #[default]
    Fill,
    /// 按源图像原始宽高比等比居中显示，不裁切（需提供 `source_size`）。
    Contain,
}

/// `CoverBox` 输出的布局与命中矩形（单位：DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoverBoxLayout {
    pub outer: Rect,
    pub image_rect: Rect,
    pub radius_dip: f32,
}

/// 专辑封面积木：圆角清晰呈现封面，无媒体时绘制语义占位与可选居中图标。
#[derive(Clone, Copy)]
pub struct CoverBox<'a> {
    pub bounds: Rect,
    pub image: Option<&'a Image>,
    pub placeholder_icon: Option<&'a Image>,
    pub source_size: Option<[u32; 2]>,
    pub fit: CoverFit,
    pub radius_dip: Option<f32>,
    pub show_border: bool,
}

impl<'a> CoverBox<'a> {
    pub const fn new(bounds: Rect) -> Self {
        Self {
            bounds,
            image: None,
            placeholder_icon: None,
            source_size: None,
            fit: CoverFit::Fill,
            radius_dip: None,
            show_border: true,
        }
    }

    pub const fn image(mut self, image: Option<&'a Image>) -> Self {
        self.image = image;
        self
    }

    pub const fn placeholder_icon(mut self, icon: Option<&'a Image>) -> Self {
        self.placeholder_icon = icon;
        self
    }

    pub const fn source_size(mut self, size: [u32; 2]) -> Self {
        self.source_size = Some(size);
        self
    }

    pub const fn fit(mut self, fit: CoverFit) -> Self {
        self.fit = fit;
        self
    }

    pub const fn radius(mut self, radius_dip: f32) -> Self {
        self.radius_dip = Some(radius_dip);
        self
    }

    pub const fn show_border(mut self, show: bool) -> Self {
        self.show_border = show;
        self
    }

    /// 仅计算布局与图像绘制区域。
    pub fn layout(&self, skin: &Skin) -> CoverBoxLayout {
        let outer = Rect::new(
            snap_dip(self.bounds.x),
            snap_dip(self.bounds.y),
            snap_dip(self.bounds.w).max(0.0),
            snap_dip(self.bounds.h).max(0.0),
        );
        let max_radius = outer.w.min(outer.h) * 0.5;
        let radius_dip = self
            .radius_dip
            .unwrap_or(skin.radius.lg_dip)
            .clamp(0.0, max_radius);

        let image_rect = match (self.fit, self.source_size) {
            (CoverFit::Contain, Some([sw, sh]))
                if sw > 0 && sh > 0 && outer.w > 0.0 && outer.h > 0.0 =>
            {
                let scale = (outer.w / sw as f32).min(outer.h / sh as f32);
                let w = snap_dip(sw as f32 * scale).clamp(1.0, outer.w);
                let h = snap_dip(sh as f32 * scale).clamp(1.0, outer.h);
                Rect::new(
                    snap_dip(outer.x + (outer.w - w) * 0.5),
                    snap_dip(outer.y + (outer.h - h) * 0.5),
                    w,
                    h,
                )
            }
            _ => outer,
        };

        CoverBoxLayout {
            outer,
            image_rect,
            radius_dip,
        }
    }

    /// 向 `frame` 写入封面或占位符绘制命令，并返回布局信息。
    pub fn draw(&self, frame: &mut Frame<'a>, skin: &Skin) -> CoverBoxLayout {
        let layout = self.layout(skin);
        if layout.outer.w <= 0.0 || layout.outer.h <= 0.0 {
            return layout;
        }

        let r = layout.radius_dip;
        if let Some(img) = self.image {
            if self.fit == CoverFit::Contain && layout.image_rect != layout.outer {
                let backing = if skin.high_contrast {
                    skin.colors.muted
                } else {
                    with_alpha(skin.colors.muted, 168)
                };
                frame.quad(layout.outer, r, Paint::Solid(backing));
            }
            frame.quad(layout.image_rect, r, Paint::Image(img));
        } else {
            let placeholder_bg = if skin.high_contrast {
                skin.colors.muted
            } else {
                with_alpha(skin.colors.muted, 176)
            };
            frame.quad(layout.outer, r, Paint::Solid(placeholder_bg));
            let min_side = layout.outer.w.min(layout.outer.h);
            if let Some(icon) = self.placeholder_icon
                && min_side >= 14.0
            {
                let side =
                    snap_dip((min_side * 0.48).clamp(12.0, 48.0).min(min_side - 2.0)).max(1.0);
                let icon_rect = Rect::new(
                    snap_dip(layout.outer.x + (layout.outer.w - side) * 0.5),
                    snap_dip(layout.outer.y + (layout.outer.h - side) * 0.5),
                    side,
                    side,
                );
                frame.quad(icon_rect, 0.0, Paint::Image(icon));
            }
        }

        // 轻量 1px 语义描边，避免深色封面融入深色玻璃背景（启用封面边缘线进度时可关闭防重影）。
        if self.show_border {
            let border = if skin.high_contrast {
                skin.colors.border
            } else {
                with_alpha(skin.colors.border, skin.colors.border[3].max(32))
            };
            if border[3] > 0 && skin.radius.border_width_dip > 0.0 {
                frame.quad(
                    layout.outer,
                    r,
                    Paint::Outline {
                        color: border,
                        width_dip: skin.radius.border_width_dip,
                    },
                );
            }
        }

        layout
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_cover_preserves_square_across_all_policies() {
        let sq = Some([600, 600]);
        assert_eq!(
            adaptive_cover_size(sq, 96.0, 36.0, CoverAdaptivePolicy::Taskbar),
            [36.0, 36.0]
        );
        assert_eq!(
            adaptive_cover_size(sq, 150.0, 112.0, CoverAdaptivePolicy::DesktopCard),
            [112.0, 112.0]
        );
        assert_eq!(
            adaptive_cover_size(sq, 96.0, 58.0, CoverAdaptivePolicy::TrackToast),
            [58.0, 58.0]
        );
        assert_eq!(
            adaptive_cover_size(
                sq,
                320.0,
                220.0,
                CoverAdaptivePolicy::PreviewHalo {
                    base_side_dip: 204.0,
                    min_side_dip: 144.0,
                }
            ),
            [204.0, 204.0]
        );
    }

    #[test]
    fn adaptive_cover_handles_16_9_widescreen_without_crushing_text() {
        let wide = Some([1920, 1080]);
        // 任务栏允许自然展宽至接近 16:9（36 * 16/9 = 64）
        let [tw, th] = adaptive_cover_size(wide, 96.0, 36.0, CoverAdaptivePolicy::Taskbar);
        assert_eq!(th, 36.0);
        assert!((tw - 64.0).abs() <= 1.0, "expected ~64, got {tw}");

        // 桌面卡片采用温和宽幅上限（<= 1.48）且受容器最大宽度保护，避免挤爆右侧歌名/歌手
        let [cw, ch] = adaptive_cover_size(wide, 160.0, 112.0, CoverAdaptivePolicy::DesktopCard);
        assert!(cw > ch, "16:9 cover should stay landscape: {cw}x{ch}");
        assert!(cw <= 160.0 && ch <= 112.0);
        assert!(
            cw / ch <= 1.50,
            "desktop card aspect must be gently capped: {cw}/{ch}"
        );

        // 切歌通知温和展宽（<= 1.45）且严格不超过 max_w
        let [nw, nh] = adaptive_cover_size(wide, 92.0, 58.0, CoverAdaptivePolicy::TrackToast);
        assert!(nw > nh, "toast 16:9 cover should widen: {nw}x{nh}");
        assert!(nw <= 92.0 && nh <= 58.0);
        assert!(nw / nh <= 1.48);

        // 浮光大图预览保持宽幅等面积
        let [pw, ph] = adaptive_cover_size(
            wide,
            320.0,
            240.0,
            CoverAdaptivePolicy::PreviewHalo {
                base_side_dip: 204.0,
                min_side_dip: 144.0,
            },
        );
        assert!(pw > ph && pw <= 320.0 && ph >= 144.0);
    }

    #[test]
    fn adaptive_cover_handles_9_16_portrait_and_invalid_inputs() {
        let tall = Some([1080, 1920]);
        let [tw, th] = adaptive_cover_size(tall, 96.0, 36.0, CoverAdaptivePolicy::Taskbar);
        assert_eq!(th, 36.0);
        assert!(tw < th && tw >= 26.0, "portrait clamped gently: {tw}x{th}");

        let [cw, ch] = adaptive_cover_size(tall, 160.0, 112.0, CoverAdaptivePolicy::DesktopCard);
        assert!(cw < ch && cw >= 80.0 && ch <= 112.0);

        let [nw, nh] = adaptive_cover_size(tall, 92.0, 58.0, CoverAdaptivePolicy::TrackToast);
        assert!(nw < nh && nw >= 42.0 && nh == 58.0);

        // None / 0 尺寸优雅退回方形
        assert_eq!(
            adaptive_cover_size(None, 96.0, 36.0, CoverAdaptivePolicy::Taskbar),
            [36.0, 36.0]
        );
        assert_eq!(
            adaptive_cover_size(Some([0, 100]), 96.0, 36.0, CoverAdaptivePolicy::Taskbar),
            [36.0, 36.0]
        );
        assert_eq!(
            adaptive_cover_size(Some([100, 100]), 0.0, 36.0, CoverAdaptivePolicy::Taskbar),
            [0.0, 0.0]
        );

        let rect = adaptive_cover_rect(
            Rect::new(10.0, 10.0, 100.0, 58.0),
            Some([1920, 1080]),
            CoverAdaptivePolicy::TrackToast,
            CoverAlign::Start,
        );
        assert_eq!(rect.x, 10.0);
        assert!(rect.w > rect.h && rect.w <= 100.0);
    }
}
