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
    pub title_size_dip: f32,
    pub artist_size_dip: f32,
    pub caption_size_dip: f32,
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

    /// 仅计算各文字行的垂直居中与整数像素对齐边界；
    /// 当目标容器高度紧张（如高文字缩放 130%）时按 `bounds.h` 自动收敛行距与字号，绝不将歌手行裁切至只剩几像素。
    pub fn layout(&self, skin: &Skin) -> TrackTextLayout {
        let bounds = Rect::new(
            snap_dip(self.bounds.x),
            snap_dip(self.bounds.y),
            snap_dip(self.bounds.w).max(0.0),
            snap_dip(self.bounds.h).max(0.0),
        );
        let raw_title_size = self
            .title_size_dip
            .unwrap_or(skin.typography.card_title_dip);
        let raw_artist_size = self
            .artist_size_dip
            .unwrap_or(skin.typography.card_body_dip);
        let raw_caption_size = skin.typography.caption_dip;
        let has_caption = self.caption.is_some_and(|c| !c.is_empty());

        let mut title_size = raw_title_size;
        let mut artist_size = raw_artist_size;
        let mut caption_size = raw_caption_size;
        let mut gap_main = snap_dip(skin.spacing.xs_dip);
        let mut gap_caption = snap_dip(skin.spacing.sm_dip);

        let mut title_lh = snap_dip((title_size * 1.28).ceil());
        let mut artist_lh = snap_dip((artist_size * 1.30).ceil());
        let mut caption_lh = snap_dip((caption_size * 1.30).ceil());

        let total_of = |t_lh: f32, a_lh: f32, c_lh: f32, gm: f32, gc: f32| -> f32 {
            t_lh + gm + a_lh + if has_caption { gc + c_lh } else { 0.0 }
        };

        if bounds.h > 0.0
            && total_of(title_lh, artist_lh, caption_lh, gap_main, gap_caption) > bounds.h
        {
            // 第一步：优先温和收敛行间距，保留完整字号。
            gap_main = gap_main.min(2.0);
            gap_caption = gap_caption.min(3.0);
            let total_gaps = gap_main + if has_caption { gap_caption } else { 0.0 };
            let text_budget = (bounds.h - total_gaps).max(1.0);
            let raw_text_h = title_lh + artist_lh + if has_caption { caption_lh } else { 0.0 };
            if raw_text_h > text_budget {
                let ratio = (text_budget / raw_text_h).clamp(0.45, 1.0);
                title_size = (raw_title_size * ratio).max(9.5);
                artist_size = (raw_artist_size * ratio).max(8.5);
                caption_size = (raw_caption_size * ratio).max(8.0);
                title_lh = snap_dip((title_size * 1.22).ceil()).max(11.0);
                artist_lh = snap_dip((artist_size * 1.24).ceil()).max(10.0);
                caption_lh = snap_dip((caption_size * 1.24).ceil()).max(10.0);

                // 若取整后仍微超，按比例微调行高确保末行完整落入 `bounds.h`。
                let sum_lh = title_lh + artist_lh + if has_caption { caption_lh } else { 0.0 };
                if sum_lh > text_budget {
                    let fix = text_budget / sum_lh;
                    title_lh = (title_lh * fix).floor().max(1.0);
                    artist_lh = (artist_lh * fix).floor().max(1.0);
                    if has_caption {
                        caption_lh = (text_budget - title_lh - artist_lh).floor().max(1.0);
                    }
                    title_size = title_size.min((title_lh / 1.15).max(8.0));
                    artist_size = artist_size.min((artist_lh / 1.15).max(7.5));
                    caption_size = caption_size.min((caption_lh / 1.15).max(7.0));
                }
            }
        }

        let total_h = total_of(title_lh, artist_lh, caption_lh, gap_main, gap_caption);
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
            title_size_dip: title_size,
            artist_size_dip: artist_size,
            caption_size_dip: caption_size,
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

        if !self.title.is_empty() {
            frame.text_spec(TextSpec {
                text: self.title,
                bounds: layout.title_rect,
                size_dip: layout.title_size_dip,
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
                size_dip: layout.artist_size_dip,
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
                size_dip: layout.caption_size_dip,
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
        let bounds = Rect::new(16.0, 12.0, 280.0, 96.0);
        let widget = TrackText::new(bounds, "超长桌面媒体卡主标题测试", "歌手名称")
            .caption(Some("离线状态"))
            .title_size(20.0)
            .artist_size(16.0);

        let preferred_h = widget.preferred_height_dip(&skin);
        let layout = widget.layout(&skin);
        assert!((preferred_h - layout.content_height_dip()).abs() < 1e-4);
        assert!(preferred_h > 0.0);

        // 紧张高度（模拟 130% 缩放的紧凑头部）下自动按 bounds.h 收敛行高与字号，歌手行完整落入容器不裁切。
        let tight = Rect::new(16.0, 12.0, 240.0, 48.0);
        let tight_layout = TrackText::new(tight, "超长主标题", "歌手名称")
            .title_size(24.0)
            .artist_size(19.0)
            .layout(&skin);
        assert!(tight_layout.title_rect.y >= tight.y);
        assert!(
            tight_layout.title_rect.y + tight_layout.title_rect.h
                <= tight_layout.artist_rect.y + 1e-4
        );
        assert!(
            tight_layout.artist_rect.y + tight_layout.artist_rect.h <= tight.y + tight.h + 1e-4
        );
        assert!(tight_layout.artist_rect.h >= tight_layout.artist_size_dip);

        let outer_clip = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.clip(Some(outer_clip));
        let drawn = widget.draw(&mut frame, &skin);
        assert_eq!(drawn, layout);
        assert_eq!(frame.current_clip(), Some(outer_clip));
    }
}
