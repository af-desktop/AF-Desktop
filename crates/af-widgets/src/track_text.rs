use af_render::{FontFamily, Frame, Rect, TextAlign, TextSpec};
use af_skin::Skin;

use crate::snap_dip;

/// `TrackText` 输出的文字排版区域（单位：DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackTextLayout {
    pub bounds: Rect,
    pub title_rect: Rect,
    pub artist_rect: Rect,
    pub caption_rect: Option<Rect>,
}

impl TrackTextLayout {
    /// 返回本次文字排版实际占用的垂直总高度（DIP）。
    pub fn content_height_dip(&self) -> f32 {
        let bottom = self
            .caption_rect
            .map_or(self.artist_rect.y + self.artist_rect.h, |cap| cap.y + cap.h);
        (bottom - self.title_rect.y).max(0.0)
    }
}

/// 曲目文字积木：清晰大号主标题 + 次级歌手行 + 可选状态/材质提示行。
///
/// 颜色、字号与间距统一取自 `af_skin::Skin`，坐标按整数 DIP 对齐，超宽自动单行省略号截断。
#[derive(Clone, Copy, Debug)]
pub struct TrackText<'a> {
    pub bounds: Rect,
    pub title: &'a str,
    pub artist: &'a str,
    pub caption: Option<&'a str>,
    pub title_size_dip: Option<f32>,
    pub artist_size_dip: Option<f32>,
    pub align: TextAlign,
}

impl<'a> TrackText<'a> {
    pub const fn new(bounds: Rect, title: &'a str, artist: &'a str) -> Self {
        Self {
            bounds,
            title,
            artist,
            caption: None,
            title_size_dip: None,
            artist_size_dip: None,
            align: TextAlign::Left,
        }
    }

    pub const fn caption(mut self, caption: Option<&'a str>) -> Self {
        self.caption = caption;
        self
    }

    pub const fn title_size(mut self, size_dip: f32) -> Self {
        self.title_size_dip = Some(size_dip);
        self
    }

    pub const fn artist_size(mut self, size_dip: f32) -> Self {
        self.artist_size_dip = Some(size_dip);
        self
    }

    pub const fn align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    /// 返回当前字号与皮肤间距下，文字块所需的完整垂直高度（DIP），供桌面卡头部尺寸参考。
    pub fn preferred_height_dip(&self, skin: &Skin) -> f32 {
        let title_size = self
            .title_size_dip
            .unwrap_or(skin.typography.card_title_dip);
        let artist_size = self
            .artist_size_dip
            .unwrap_or(skin.typography.card_body_dip);
        let caption_size = skin.typography.caption_dip;

        let title_lh = snap_dip((title_size * 1.28).ceil());
        let artist_lh = snap_dip((artist_size * 1.30).ceil());
        let caption_lh = snap_dip((caption_size * 1.30).ceil());

        let gap_main = snap_dip(skin.spacing.xs_dip);
        let gap_caption = snap_dip(skin.spacing.sm_dip);
        let has_caption = self.caption.is_some_and(|c| !c.is_empty());

        title_lh
            + gap_main
            + artist_lh
            + if has_caption {
                gap_caption + caption_lh
            } else {
                0.0
            }
    }

    /// 仅计算各文字行的垂直居中与整数像素对齐边界。
    pub fn layout(&self, skin: &Skin) -> TrackTextLayout {
        let bounds = Rect::new(
            snap_dip(self.bounds.x),
            snap_dip(self.bounds.y),
            snap_dip(self.bounds.w).max(0.0),
            snap_dip(self.bounds.h).max(0.0),
        );
        let title_size = self
            .title_size_dip
            .unwrap_or(skin.typography.card_title_dip);
        let artist_size = self
            .artist_size_dip
            .unwrap_or(skin.typography.card_body_dip);
        let caption_size = skin.typography.caption_dip;

        let title_lh = snap_dip((title_size * 1.28).ceil());
        let artist_lh = snap_dip((artist_size * 1.30).ceil());
        let caption_lh = snap_dip((caption_size * 1.30).ceil());

        let gap_main = snap_dip(skin.spacing.xs_dip);
        let gap_caption = snap_dip(skin.spacing.sm_dip);
        let has_caption = self.caption.is_some_and(|c| !c.is_empty());

        let total_h = title_lh
            + gap_main
            + artist_lh
            + if has_caption {
                gap_caption + caption_lh
            } else {
                0.0
            };

        let start_y = snap_dip(bounds.y + ((bounds.h - total_h) * 0.5).max(0.0));
        let title_rect = Rect::new(bounds.x, start_y, bounds.w, title_lh);
        let artist_y = snap_dip(start_y + title_lh + gap_main);
        let artist_rect = Rect::new(bounds.x, artist_y, bounds.w, artist_lh);
        let caption_rect = has_caption.then(|| {
            let cap_y = snap_dip(artist_y + artist_lh + gap_caption);
            Rect::new(bounds.x, cap_y, bounds.w, caption_lh)
        });

        TrackTextLayout {
            bounds,
            title_rect,
            artist_rect,
            caption_rect,
        }
    }

    /// 向 `frame` 写入文字绘制命令并返回排版矩形；自动裁剪至 `bounds`（与外层裁剪取交集并恢复原裁剪），防止大字号或状态行溢出。
    pub fn draw(&self, frame: &mut Frame<'a>, skin: &'a Skin) -> TrackTextLayout {
        let layout = self.layout(skin);
        if layout.bounds.w <= 0.0 || layout.bounds.h <= 0.0 {
            return layout;
        }

        let prev_clip = frame.current_clip();
        let Some(effective_clip) = intersect_opt_clip(prev_clip, layout.bounds) else {
            return layout;
        };
        frame.clip(Some(effective_clip));

        let family = FontFamily::Named(&skin.typography.sans_family);
        let title_size = self
            .title_size_dip
            .unwrap_or(skin.typography.card_title_dip);
        let artist_size = self
            .artist_size_dip
            .unwrap_or(skin.typography.card_body_dip);

        if !self.title.is_empty() {
            frame.text_spec(TextSpec {
                text: self.title,
                bounds: layout.title_rect,
                size_dip: title_size,
                line_height_dip: Some(layout.title_rect.h),
                color: skin.colors.foreground,
                weight: skin.typography.weights.semibold,
                family,
                align: self.align,
            });
        }

        if !self.artist.is_empty() {
            frame.text_spec(TextSpec {
                text: self.artist,
                bounds: layout.artist_rect,
                size_dip: artist_size,
                line_height_dip: Some(layout.artist_rect.h),
                color: skin.colors.muted_foreground,
                weight: skin.typography.weights.regular,
                family,
                align: self.align,
            });
        }

        if let (Some(caption), Some(caption_rect)) = (self.caption, layout.caption_rect)
            && !caption.is_empty()
        {
            frame.text_spec(TextSpec {
                text: caption,
                bounds: caption_rect,
                size_dip: skin.typography.caption_dip,
                line_height_dip: Some(caption_rect.h),
                color: skin.colors.accent,
                weight: skin.typography.weights.medium,
                family,
                align: self.align,
            });
        }

        frame.clip(prev_clip);
        layout
    }
}

fn intersect_opt_clip(outer: Option<Rect>, inner: Rect) -> Option<Rect> {
    let Some(o) = outer else {
        return (inner.w > 0.0 && inner.h > 0.0).then_some(inner);
    };
    let x0 = o.x.max(inner.x);
    let y0 = o.y.max(inner.y);
    let x1 = (o.x + o.w).min(inner.x + inner.w);
    let y1 = (o.y + o.h).min(inner.y + inner.h);
    let w = x1 - x0;
    let h = y1 - y0;
    (w > 0.0 && h > 0.0).then_some(Rect::new(x0, y0, w, h))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use af_skin::BuiltinSkinId;

    use super::*;

    #[test]
    fn preferred_and_content_height_match_and_draw_restores_outer_clip() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let bounds = Rect::new(16.0, 12.0, 280.0, 72.0);
        let widget = TrackText::new(bounds, "超长桌面媒体卡主标题测试", "歌手名称")
            .caption(Some("离线状态"))
            .title_size(20.0)
            .artist_size(16.0);

        let preferred_h = widget.preferred_height_dip(&skin);
        let layout = widget.layout(&skin);
        assert!((preferred_h - layout.content_height_dip()).abs() < 1e-4);
        assert!(preferred_h > 0.0);

        let outer_clip = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.clip(Some(outer_clip));
        let drawn = widget.draw(&mut frame, &skin);
        assert_eq!(drawn, layout);
        assert_eq!(frame.current_clip(), Some(outer_clip));
    }
}
