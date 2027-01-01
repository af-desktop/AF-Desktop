//! 曲目文字跑马灯与多模式排面积木（零 Win32）：支持无缝循环滚动、切歌淡入左滑与字重缩放。

use af_motion::Easing;
use af_render::{
    FontFamily, FontSystem, Frame, Gradient, Layer, Paint, Rect, TextAlign as RenderTextAlign,
    TextSpec, shape_line,
};
use af_skin::{FontWeight, Skin};

use crate::{scale_alpha, snap_dip, with_alpha};

const DEFAULT_SPEED_DIP_PER_SEC: f32 = 40.0;
const DEFAULT_PAUSE_SECS: f32 = 1.2;
const DEFAULT_TAIL_PAUSE_SECS: f32 = 0.6;
const DEFAULT_GAP_DIP: f32 = 36.0;
const DEFAULT_ENTER_SECS: f32 = 0.28;
const FIT_TOLERANCE_DIP: f32 = 0.5;
const MIN_SCALE_PERCENT: u8 = 80;
const MAX_SCALE_PERCENT: u8 = 130;
const MIN_WEIGHT: u16 = 100;
const MAX_WEIGHT: u16 = 900;
const FADE_EDGE_MAX_RATIO: f32 = 0.22;
const FADE_EDGE_EPSILON_DIP: f32 = 0.5;

/// 曲目文字行数排版模式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum TrackLayoutMode {
    SingleLine,
    #[default]
    TwoLineAdaptive,
    TwoLineCenter,
}

/// 曲目文字水平对齐方式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum TrackAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl TrackAlign {
    pub const fn to_render_align(self) -> RenderTextAlign {
        match self {
            Self::Left => RenderTextAlign::Left,
            Self::Center => RenderTextAlign::Center,
            Self::Right => RenderTextAlign::Right,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum MarqueePausePhase {
    #[default]
    Head,
    Scrolling,
    Tail,
}

/// 横向无缝跑马灯与切歌入场动画状态。
#[derive(Clone, Debug, PartialEq)]
pub struct MarqueeState {
    offset_dip: f32,
    pause_remaining_secs: f32,
    track_enter_progress: f32,
    speed_dip_per_sec: f32,
    pause_secs: f32,
    tail_pause_secs: f32,
    pause_phase: MarqueePausePhase,
    scroll_active: bool,
    marquee_enabled: bool,
    gap_dip: f32,
    enter_duration_secs: f32,
}

impl Default for MarqueeState {
    fn default() -> Self {
        Self::new()
    }
}

impl MarqueeState {
    pub const fn new() -> Self {
        Self {
            offset_dip: 0.0,
            pause_remaining_secs: DEFAULT_PAUSE_SECS,
            track_enter_progress: 1.0,
            speed_dip_per_sec: DEFAULT_SPEED_DIP_PER_SEC,
            pause_secs: DEFAULT_PAUSE_SECS,
            tail_pause_secs: DEFAULT_TAIL_PAUSE_SECS,
            pause_phase: MarqueePausePhase::Head,
            scroll_active: false,
            marquee_enabled: false,
            gap_dip: DEFAULT_GAP_DIP,
            enter_duration_secs: DEFAULT_ENTER_SECS,
        }
    }

    pub fn with_timing(speed_dip_per_sec: f32, pause_secs: f32, gap_dip: f32) -> Self {
        let speed = if speed_dip_per_sec.is_finite() {
            speed_dip_per_sec.max(0.0)
        } else {
            DEFAULT_SPEED_DIP_PER_SEC
        };
        let pause = if pause_secs.is_finite() {
            pause_secs.max(0.0)
        } else {
            DEFAULT_PAUSE_SECS
        };
        let gap = if gap_dip.is_finite() {
            gap_dip.max(0.0)
        } else {
            DEFAULT_GAP_DIP
        };
        Self {
            offset_dip: 0.0,
            pause_remaining_secs: pause,
            track_enter_progress: 1.0,
            speed_dip_per_sec: speed,
            pause_secs: pause,
            tail_pause_secs: DEFAULT_TAIL_PAUSE_SECS,
            pause_phase: MarqueePausePhase::Head,
            scroll_active: false,
            marquee_enabled: false,
            gap_dip: gap,
            enter_duration_secs: DEFAULT_ENTER_SECS,
        }
    }

    pub fn with_tail_pause(mut self, tail_pause_secs: f32) -> Self {
        self.tail_pause_secs = if tail_pause_secs.is_finite() {
            tail_pause_secs.max(0.0)
        } else {
            0.0
        };
        self
    }

    pub const fn offset_dip(&self) -> f32 {
        self.offset_dip
    }

    pub const fn gap_dip(&self) -> f32 {
        self.gap_dip
    }

    pub const fn tail_pause_secs(&self) -> f32 {
        self.tail_pause_secs
    }

    pub const fn track_enter_progress(&self) -> f32 {
        self.track_enter_progress
    }

    /// 重置横向滚动与停顿计时。
    pub fn reset_scroll(&mut self) {
        self.offset_dip = 0.0;
        self.pause_remaining_secs = self.pause_secs;
        self.pause_phase = MarqueePausePhase::Head;
    }

    /// 切歌时触发淡入左滑入场并重置滚动；减少动态效果时直接落位。
    pub fn trigger_track_enter(&mut self, reduced_motion: bool) {
        self.reset_scroll();
        self.track_enter_progress = if reduced_motion { 1.0 } else { 0.0 };
    }

    /// 推进跑马灯与切歌入场状态。
    ///
    /// 在 `hovered || !enabled || reduced_motion || text_fits` 时暂停滚动；
    /// 静止的 `Head` / `Tail` 停顿期同样返回 `false`，由调用方合并 `next_wake_delay_ms()` 按需唤醒。
    pub fn update(
        &mut self,
        dt_secs: f32,
        text_width_dip: f32,
        viewport_width_dip: f32,
        hovered: bool,
        enabled: bool,
        reduced_motion: bool,
    ) -> bool {
        let dt = if dt_secs.is_finite() && dt_secs > 0.0 {
            dt_secs.min(1.0)
        } else {
            0.0
        };

        if reduced_motion {
            self.track_enter_progress = 1.0;
        } else if self.track_enter_progress < 1.0 && dt > 0.0 {
            self.track_enter_progress =
                (self.track_enter_progress + dt / self.enter_duration_secs.max(0.05)).min(1.0);
        }

        let text_fits = !text_width_dip.is_finite()
            || !viewport_width_dip.is_finite()
            || viewport_width_dip <= 0.0
            || text_width_dip <= viewport_width_dip + FIT_TOLERANCE_DIP;
        let scroll_paused = hovered || !enabled || reduced_motion || text_fits;
        self.scroll_active = !scroll_paused;
        self.marquee_enabled = enabled && !reduced_motion;

        if text_fits || !enabled || reduced_motion {
            self.offset_dip = 0.0;
            self.pause_remaining_secs = self.pause_secs;
            self.pause_phase = MarqueePausePhase::Head;
        } else if !scroll_paused && dt > 0.0 {
            let overflow = (text_width_dip - viewport_width_dip).max(0.0);
            let cycle = text_width_dip + self.gap_dip;
            match self.pause_phase {
                MarqueePausePhase::Head => {
                    self.pause_remaining_secs = (self.pause_remaining_secs - dt).max(0.0);
                    if self.pause_remaining_secs <= 0.0 {
                        self.pause_phase = MarqueePausePhase::Scrolling;
                    }
                }
                MarqueePausePhase::Scrolling => {
                    if cycle > 0.0 {
                        let next = self.offset_dip + self.speed_dip_per_sec * dt;
                        if self.tail_pause_secs > 0.0
                            && self.offset_dip < overflow
                            && next >= overflow
                        {
                            self.offset_dip = overflow;
                            self.pause_remaining_secs = self.tail_pause_secs;
                            self.pause_phase = MarqueePausePhase::Tail;
                        } else if next >= cycle {
                            self.offset_dip = 0.0;
                            self.pause_remaining_secs = self.pause_secs;
                            self.pause_phase = MarqueePausePhase::Head;
                        } else {
                            self.offset_dip = next;
                        }
                    }
                }
                MarqueePausePhase::Tail => {
                    self.pause_remaining_secs = (self.pause_remaining_secs - dt).max(0.0);
                    if self.pause_remaining_secs <= 0.0 {
                        self.pause_phase = MarqueePausePhase::Scrolling;
                    }
                }
            }
        }

        let enter_animating = !reduced_motion && self.track_enter_progress < 1.0;
        enter_animating || (!scroll_paused && self.pause_phase == MarqueePausePhase::Scrolling)
    }

    /// 处于 `Head` / `Tail` 静止停顿期且允许滚动时，返回距恢复滚动的唤醒毫秒数。
    pub fn next_wake_delay_ms(&self) -> Option<u32> {
        if !self.scroll_active
            || self.track_enter_progress < 1.0
            || !matches!(
                self.pause_phase,
                MarqueePausePhase::Head | MarqueePausePhase::Tail
            )
            || !self.pause_remaining_secs.is_finite()
            || self.pause_remaining_secs <= 0.0
        {
            return None;
        }
        Some(((self.pause_remaining_secs * 1000.0).round() as u32).max(1))
    }
}

/// `MarqueeTrackText` 输出的布局与可命中信息（副本文字不可命中）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarqueeTrackLayout {
    pub bounds: Rect,
    pub title_rect: Rect,
    pub artist_rect: Option<Rect>,
    pub title_size_dip: f32,
    pub artist_size_dip: f32,
    pub single_line: bool,
    pub scrolling: bool,
}

/// 支持跑马灯滚动、多行自适应/居中、对齐与自定义字重缩放的曲目文字积木。
#[derive(Clone, Copy, Debug)]
pub struct MarqueeTrackText<'a> {
    pub bounds: Rect,
    pub title: &'a str,
    pub artist: &'a str,
    pub layout_mode: TrackLayoutMode,
    pub align: TrackAlign,
    pub weight: u16,
    pub scale_percent: u8,
    pub compact: bool,
    pub title_width_dip: Option<f32>,
}

impl<'a> MarqueeTrackText<'a> {
    pub const fn new(bounds: Rect, title: &'a str, artist: &'a str) -> Self {
        Self {
            bounds,
            title,
            artist,
            layout_mode: TrackLayoutMode::TwoLineAdaptive,
            align: TrackAlign::Left,
            weight: FontWeight::Semibold.as_u16(),
            scale_percent: 100,
            compact: false,
            title_width_dip: None,
        }
    }

    pub const fn layout_mode(mut self, mode: TrackLayoutMode) -> Self {
        self.layout_mode = mode;
        self
    }

    pub const fn align(mut self, align: TrackAlign) -> Self {
        self.align = align;
        self
    }

    pub const fn weight(mut self, weight: u16) -> Self {
        self.weight = weight;
        self
    }

    pub const fn scale_percent(mut self, percent: u8) -> Self {
        self.scale_percent = percent;
        self
    }

    pub const fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub const fn title_width(mut self, width_dip: f32) -> Self {
        self.title_width_dip = Some(width_dip);
        self
    }

    /// 计算行高、排版矩形与是否进入无缝滚动状态。
    pub fn layout(&self, skin: &Skin) -> MarqueeTrackLayout {
        let bounds = Rect::new(
            snap_dip(self.bounds.x),
            snap_dip(self.bounds.y),
            snap_dip(self.bounds.w).max(0.0),
            snap_dip(self.bounds.h).max(0.0),
        );
        let scale = f32::from(
            self.scale_percent
                .clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT),
        ) / 100.0;
        let (base_title, base_artist) = if self.compact {
            (
                skin.typography.taskbar_primary_dip,
                skin.typography.taskbar_secondary_dip,
            )
        } else {
            (
                skin.typography.card_title_dip,
                skin.typography.card_body_dip,
            )
        };
        let mut title_size_dip = base_title * scale;
        let mut artist_size_dip = base_artist * scale;
        let gap = snap_dip(skin.spacing.xxs_dip);
        let has_artist = !self.artist.is_empty();
        // 任务栏紧凑曲目按真实槽位净高做 Fit-to-Height 字号夹取，防止 130% 缩放削顶或被迫丢弃歌手行。
        if self.compact && bounds.h > 0.0 {
            let usable_h = (bounds.h - 4.0).max(10.0);
            let wants_two = has_artist
                && matches!(
                    self.layout_mode,
                    TrackLayoutMode::TwoLineAdaptive | TrackLayoutMode::TwoLineCenter
                )
                && usable_h >= 24.0;
            if wants_two {
                let ratio = if title_size_dip > 0.0 {
                    (artist_size_dip / title_size_dip).clamp(0.72, 1.0)
                } else {
                    0.82
                };
                let max_sum = (usable_h - gap).max(14.0) / 1.28;
                let max_title = (max_sum / (1.0 + ratio)).max(9.5);
                if title_size_dip > max_title {
                    title_size_dip = max_title;
                    artist_size_dip = (title_size_dip * ratio).min(artist_size_dip);
                }
            } else {
                let max_title = (usable_h / 1.30).max(9.5);
                if title_size_dip > max_title {
                    title_size_dip = max_title;
                }
            }
        }
        let title_lh = snap_dip((title_size_dip * 1.24).ceil());
        let artist_lh = snap_dip((artist_size_dip * 1.24).ceil());
        let two_line_h = title_lh + gap + artist_lh;

        let (single_line, title_rect, artist_rect) = match self.layout_mode {
            TrackLayoutMode::SingleLine => {
                let h = title_lh.min(bounds.h);
                let y = snap_dip(bounds.y + (bounds.h - h) * 0.5);
                (true, Rect::new(bounds.x, y, bounds.w, h), None)
            }
            TrackLayoutMode::TwoLineAdaptive => {
                if has_artist && bounds.h >= two_line_h + skin.spacing.xxs_dip {
                    let y = snap_dip(bounds.y + (bounds.h - two_line_h) * 0.5);
                    (
                        false,
                        Rect::new(bounds.x, y, bounds.w, title_lh),
                        Some(Rect::new(
                            bounds.x,
                            snap_dip(y + title_lh + gap),
                            bounds.w,
                            artist_lh,
                        )),
                    )
                } else {
                    let h = title_lh.min(bounds.h);
                    let y = snap_dip(bounds.y + (bounds.h - h) * 0.5);
                    (true, Rect::new(bounds.x, y, bounds.w, h), None)
                }
            }
            TrackLayoutMode::TwoLineCenter => {
                if has_artist {
                    let y = snap_dip(bounds.y + ((bounds.h - two_line_h) * 0.5).max(0.0));
                    let t_h = title_lh.min(bounds.h);
                    let a_y = snap_dip(y + t_h + gap);
                    let a_h = artist_lh.min((bounds.y + bounds.h - a_y).max(0.0));
                    (
                        false,
                        Rect::new(bounds.x, y, bounds.w, t_h),
                        (a_h > 0.0).then(|| Rect::new(bounds.x, a_y, bounds.w, a_h)),
                    )
                } else {
                    let h = title_lh.min(bounds.h);
                    let y = snap_dip(bounds.y + (bounds.h - h) * 0.5);
                    (true, Rect::new(bounds.x, y, bounds.w, h), None)
                }
            }
        };

        let scrolling = self
            .title_width_dip
            .is_some_and(|w| w.is_finite() && bounds.w > 0.0 && w > bounds.w + FIT_TOLERANCE_DIP);

        MarqueeTrackLayout {
            bounds,
            title_rect,
            artist_rect,
            title_size_dip,
            artist_size_dip,
            single_line,
            scrolling,
        }
    }

    /// 向 `frame` 写入曲目文字（含裁剪、切歌淡入左滑与原文+不可命中副本跑马灯）。
    pub fn draw(
        &self,
        frame: &mut Frame<'a>,
        skin: &'a Skin,
        state: &MarqueeState,
    ) -> MarqueeTrackLayout {
        let layout = self.layout(skin);
        if layout.bounds.w <= 0.0 || layout.bounds.h <= 0.0 {
            return layout;
        }

        let family = FontFamily::Named(&skin.typography.sans_family);
        let weight = self.weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
        let artist_weight = weight
            .saturating_sub(200)
            .max(skin.typography.weights.regular);
        let enter_t = if skin.high_contrast {
            1.0
        } else {
            Easing::EaseOutCubic.sample(state.track_enter_progress().clamp(0.0, 1.0))
        };
        let slide_x = (1.0 - enter_t) * skin.spacing.md_dip;
        let title_color = scale_alpha(skin.colors.foreground, enter_t);
        let artist_color = scale_alpha(skin.colors.muted_foreground, enter_t);
        let prev_clip = frame.current_clip();
        let v_bleed = (layout.title_size_dip * 0.35).ceil().max(4.0);

        if !self.title.is_empty() && layout.title_rect.h > 0.0 {
            let vp = layout.title_rect;
            let title_clip = Rect::new(
                vp.x,
                layout.bounds.y - v_bleed,
                vp.w,
                layout.bounds.h + v_bleed * 2.0,
            );
            let overflow_mode = resolve_title_overflow_mode(
                self.title_width_dip.filter(|_| layout.scrolling),
                vp.w,
                slide_x,
                state,
                skin.high_contrast,
                skin.spacing.lg_dip,
            );
            match overflow_mode {
                TitleOverflowMode::MarqueeFade {
                    title_w,
                    left_fade_dip,
                    right_fade_dip,
                } => {
                    // 跑马灯需给予完整文本宽度，避免 glyphon 提前省略号截断；
                    // 溢出边缘使用柔和透明渐隐蒙版，杜绝硬切半个汉字且滚动过渡无闪烁。
                    let draw_w = title_w + skin.spacing.xs_dip;
                    let primary_x = vp.x + slide_x - state.offset_dip();
                    let dup_x = primary_x + title_w + state.gap_dip();
                    let needs_fade = left_fade_dip > FADE_EDGE_EPSILON_DIP
                        || right_fade_dip > FADE_EDGE_EPSILON_DIP;
                    if needs_fade {
                        let mut content = Frame::new(frame.dpi, frame.time);
                        content.text_spec(TextSpec {
                            text: self.title,
                            bounds: Rect::new(primary_x, vp.y, draw_w, vp.h),
                            size_dip: layout.title_size_dip,
                            line_height_dip: Some(vp.h),
                            color: title_color,
                            weight,
                            family,
                            align: RenderTextAlign::Left,
                        });
                        if dup_x < vp.x + vp.w {
                            content.text_spec(TextSpec {
                                text: self.title,
                                bounds: Rect::new(dup_x, vp.y, draw_w, vp.h),
                                size_dip: layout.title_size_dip,
                                line_height_dip: Some(vp.h),
                                color: title_color,
                                weight,
                                family,
                                align: RenderTextAlign::Left,
                            });
                        }
                        let mask = build_horizontal_fade_mask(
                            frame.dpi,
                            frame.time,
                            title_clip,
                            left_fade_dip,
                            right_fade_dip,
                            skin,
                        );
                        frame.clip(Some(title_clip));
                        frame.layer(Layer::new(title_clip), content, Some(mask));
                    } else {
                        frame.clip(Some(title_clip));
                        frame.text_spec(TextSpec {
                            text: self.title,
                            bounds: Rect::new(primary_x, vp.y, draw_w, vp.h),
                            size_dip: layout.title_size_dip,
                            line_height_dip: Some(vp.h),
                            color: title_color,
                            weight,
                            family,
                            align: RenderTextAlign::Left,
                        });
                        if dup_x < vp.x + vp.w {
                            frame.text_spec(TextSpec {
                                text: self.title,
                                bounds: Rect::new(dup_x, vp.y, draw_w, vp.h),
                                size_dip: layout.title_size_dip,
                                line_height_dip: Some(vp.h),
                                color: title_color,
                                weight,
                                family,
                                align: RenderTextAlign::Left,
                            });
                        }
                    }
                }
                TitleOverflowMode::Ellipsize => {
                    frame.clip(Some(title_clip));
                    frame.text_spec(TextSpec {
                        text: self.title,
                        bounds: Rect::new(vp.x + slide_x, vp.y, vp.w, vp.h),
                        size_dip: layout.title_size_dip,
                        line_height_dip: Some(vp.h),
                        color: title_color,
                        weight,
                        family,
                        align: self.align.to_render_align(),
                    });
                }
            }
            frame.clip(prev_clip);
        }

        if let Some(artist_rect) = layout.artist_rect
            && !self.artist.is_empty()
            && artist_rect.h > 0.0
        {
            frame.clip(Some(Rect::new(
                artist_rect.x,
                layout.bounds.y - v_bleed,
                artist_rect.w,
                layout.bounds.h + v_bleed * 2.0,
            )));
            frame.text_spec(TextSpec {
                text: self.artist,
                bounds: Rect::new(
                    artist_rect.x + slide_x,
                    artist_rect.y,
                    artist_rect.w,
                    artist_rect.h,
                ),
                size_dip: layout.artist_size_dip,
                line_height_dip: Some(artist_rect.h),
                color: artist_color,
                weight: artist_weight,
                family,
                align: self.align.to_render_align(),
            });
            frame.clip(prev_clip);
        }

        layout
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TitleOverflowMode {
    Ellipsize,
    MarqueeFade {
        title_w: f32,
        left_fade_dip: f32,
        right_fade_dip: f32,
    },
}

fn resolve_title_overflow_mode(
    title_width_dip: Option<f32>,
    viewport_w: f32,
    slide_x: f32,
    state: &MarqueeState,
    high_contrast: bool,
    max_fade_dip: f32,
) -> TitleOverflowMode {
    let Some(title_w) = title_width_dip
        .filter(|w| w.is_finite() && viewport_w > 0.0 && *w > viewport_w + FIT_TOLERANCE_DIP)
    else {
        return TitleOverflowMode::Ellipsize;
    };
    let offset = state.offset_dip.max(0.0);
    // 跑马灯关闭、减少动态效果、未启动或高对比度位于头部静止时，走原生单行省略号，杜绝半字硬切。
    if (!state.marquee_enabled || high_contrast) && offset <= 0.01 {
        return TitleOverflowMode::Ellipsize;
    }
    if high_contrast {
        return TitleOverflowMode::MarqueeFade {
            title_w,
            left_fade_dip: 0.0,
            right_fade_dip: 0.0,
        };
    }
    let fade_cap = max_fade_dip.min(viewport_w * FADE_EDGE_MAX_RATIO).max(0.0);
    let left_fade_dip = offset.min(fade_cap);
    let primary_right_overflow = (slide_x + title_w - offset - viewport_w).max(0.0);
    let dup_start = slide_x + title_w + state.gap_dip - offset;
    let dup_right_overflow = if dup_start < viewport_w {
        (dup_start + title_w - viewport_w).max(0.0)
    } else {
        0.0
    };
    let right_fade_dip = primary_right_overflow.max(dup_right_overflow).min(fade_cap);
    TitleOverflowMode::MarqueeFade {
        title_w,
        left_fade_dip,
        right_fade_dip,
    }
}

fn build_horizontal_fade_mask<'a>(
    dpi: u32,
    time: std::time::Duration,
    bounds: Rect,
    left_fade_dip: f32,
    right_fade_dip: f32,
    skin: &Skin,
) -> Frame<'a> {
    let mut mask = Frame::new(dpi, time);
    let left_w = left_fade_dip.clamp(0.0, bounds.w * 0.5);
    let right_w = right_fade_dip.clamp(0.0, (bounds.w - left_w).max(0.0));
    let mid_w = (bounds.w - left_w - right_w).max(0.0);
    let opaque = with_alpha(skin.colors.foreground, u8::MAX);
    let mid = with_alpha(skin.colors.foreground, u8::MAX / 2);
    let clear = with_alpha(skin.colors.foreground, 0);

    if left_w > 0.0 {
        mask.quad(
            Rect::new(bounds.x, bounds.y, left_w, bounds.h),
            0.0,
            Paint::Linear {
                from: [0.0, 0.5],
                to: [1.0, 0.5],
                stops: Gradient {
                    colors: [clear, mid, opaque],
                    middle: 0.5,
                },
            },
        );
    }
    if mid_w > 0.0 {
        mask.quad(
            Rect::new(bounds.x + left_w, bounds.y, mid_w, bounds.h),
            0.0,
            Paint::Solid(opaque),
        );
    }
    if right_w > 0.0 {
        mask.quad(
            Rect::new(bounds.x + left_w + mid_w, bounds.y, right_w, bounds.h),
            0.0,
            Paint::Linear {
                from: [0.0, 0.5],
                to: [1.0, 0.5],
                stops: Gradient {
                    colors: [opaque, mid, clear],
                    middle: 0.5,
                },
            },
        );
    }
    mask
}

/// 复用 `af_render::shape_line` 测量单行文本逻辑宽度（DIP），供跑马灯判定是否溢出。
pub fn measure_text_width_dip(
    fonts: &mut FontSystem,
    text: &str,
    size_dip: f32,
    weight: u16,
    family: FontFamily<'_>,
) -> f32 {
    if text.is_empty() || !size_dip.is_finite() || size_dip <= 0.0 {
        return 0.0;
    }
    shape_line(
        fonts,
        text,
        size_dip,
        weight.clamp(MIN_WEIGHT, MAX_WEIGHT),
        family,
    )
    .width_dip
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use af_skin::BuiltinSkinId;

    use super::*;

    #[test]
    fn marquee_state_pauses_and_returns_false_under_all_stop_conditions() {
        let state = MarqueeState::with_timing(40.0, 0.5, 20.0);
        let mut state = state.with_tail_pause(0.0);
        assert_eq!(state.tail_pause_secs(), 0.0);

        // 文本放得下：返回 false 且偏移归零。
        assert!(!state.update(0.1, 80.0, 100.0, false, true, false));
        assert_eq!(state.offset_dip(), 0.0);

        // 溢出且启用：头停返回 false 并给出唤醒毫秒数，进入 Scrolling 后才返回 true。
        assert!(!state.update(0.3, 120.0, 80.0, false, true, false));
        assert_eq!(state.offset_dip(), 0.0);
        assert_eq!(state.next_wake_delay_ms(), Some(200));
        assert!(state.update(0.3, 120.0, 80.0, false, true, false));
        assert_eq!(state.next_wake_delay_ms(), None);
        assert!(state.update(0.5, 120.0, 80.0, false, true, false));
        let mid_offset = state.offset_dip();
        assert!(mid_offset > 0.0);

        // 悬停暂停：保持当前位置并返回 false。
        assert!(!state.update(0.5, 120.0, 80.0, true, true, false));
        assert_eq!(state.offset_dip(), mid_offset);
        assert_eq!(state.next_wake_delay_ms(), None);

        // 禁用与减少动态效果：归零并返回 false。
        assert!(!state.update(0.5, 120.0, 80.0, false, false, false));
        assert_eq!(state.offset_dip(), 0.0);
        assert!(!state.update(0.5, 120.0, 80.0, false, true, true));
        assert_eq!(state.offset_dip(), 0.0);

        // 跑满一圈回到起点并重新停顿（单步受 dt <= 1.0s 保护夹取）。
        assert!(state.update(0.5, 120.0, 80.0, false, true, false));
        for _ in 0..3 {
            assert!(state.update(1.0, 120.0, 80.0, false, true, false));
        }
        assert!(!state.update(1.0, 120.0, 80.0, false, true, false));
        assert_eq!(state.offset_dip(), 0.0);
        assert_eq!(state.next_wake_delay_ms(), Some(500));
    }

    #[test]
    fn marquee_default_rhythm_pauses_at_head_and_tail_then_wraps_seamlessly() {
        let neg = MarqueeState::new().with_tail_pause(-1.0);
        let nan = MarqueeState::new().with_tail_pause(f32::NAN);
        let inf = MarqueeState::new().with_tail_pause(f32::INFINITY);
        assert_eq!(neg.tail_pause_secs(), 0.0);
        assert_eq!(nan.tail_pause_secs(), 0.0);
        assert_eq!(inf.tail_pause_secs(), 0.0);

        let mut state = MarqueeState::new();
        assert_eq!(state.tail_pause_secs(), 0.6);

        // overflow = 150 - 100 = 50 DIP, cycle = 150 + 36 = 186 DIP。
        // 起读头停 1.2s：停顿期返回 false 并返回准确剩余毫秒数，1.25s 时结束头停进入 Scrolling。
        assert!(!state.update(0.6, 150.0, 100.0, false, true, false));
        assert_eq!(state.next_wake_delay_ms(), Some(600));
        assert!(!state.update(0.5, 150.0, 100.0, false, true, false));
        assert_eq!(state.next_wake_delay_ms(), Some(100));
        assert_eq!(state.offset_dip(), 0.0);
        assert_eq!(state.pause_phase, MarqueePausePhase::Head);

        assert!(state.update(0.15, 150.0, 100.0, false, true, false));
        assert_eq!(state.next_wake_delay_ms(), None);
        assert_eq!(state.offset_dip(), 0.0);
        assert_eq!(state.pause_phase, MarqueePausePhase::Scrolling);

        // 默认速度 40.0 DIP/s：推进 0.5s 位移 20.0 DIP。
        assert!(state.update(0.5, 150.0, 100.0, false, true, false));
        assert!((state.offset_dip() - 20.0).abs() < 1e-4);

        // 跨越 overflow (50.0) 时精确夹取到 overflow 并切入 Tail 尾停 0.6s（返回 false）。
        assert!(!state.update(1.0, 150.0, 100.0, false, true, false));
        assert_eq!(state.offset_dip(), 50.0);
        assert_eq!(state.pause_phase, MarqueePausePhase::Tail);
        assert_eq!(state.next_wake_delay_ms(), Some(600));

        // 尾停期间悬停：保持 offset / phase / 剩余停顿不变并返回 false 且无唤醒定时。
        assert!(!state.update(0.5, 150.0, 100.0, true, true, false));
        assert_eq!(state.offset_dip(), 50.0);
        assert_eq!(state.pause_phase, MarqueePausePhase::Tail);
        assert_eq!(state.next_wake_delay_ms(), None);

        // 尾停推进：0.5s 仍停在 overflow 返回 false 并报告 100ms，再过 0.15s 切回 Scrolling。
        assert!(!state.update(0.5, 150.0, 100.0, false, true, false));
        assert_eq!(state.offset_dip(), 50.0);
        assert_eq!(state.pause_phase, MarqueePausePhase::Tail);
        assert_eq!(state.next_wake_delay_ms(), Some(100));

        assert!(state.update(0.15, 150.0, 100.0, false, true, false));
        assert_eq!(state.offset_dip(), 50.0);
        assert_eq!(state.pause_phase, MarqueePausePhase::Scrolling);
        assert_eq!(state.next_wake_delay_ms(), None);

        // 从 overflow 继续顺滑穿过接缝至 cycle (186.0) 后归零并回到 Head（返回 false）。
        assert!(state.update(1.0, 150.0, 100.0, false, true, false));
        assert!((state.offset_dip() - 90.0).abs() < 1e-4);
        assert!(state.update(1.0, 150.0, 100.0, false, true, false));
        assert!(state.update(1.0, 150.0, 100.0, false, true, false));
        assert!(!state.update(0.5, 150.0, 100.0, false, true, false));
        assert_eq!(state.offset_dip(), 0.0);
        assert_eq!(state.pause_phase, MarqueePausePhase::Head);
        assert_eq!(state.next_wake_delay_ms(), Some(1200));

        // 停用 / 减少动态效果 / 放得下均返回 false 且复位到 Head。
        assert!(!state.update(1.0, 150.0, 100.0, false, true, false));
        assert!(state.update(0.5, 150.0, 100.0, false, true, false));
        assert!(state.update(0.5, 150.0, 100.0, false, true, false));
        assert!(state.offset_dip() > 0.0);
        assert!(!state.update(0.2, 90.0, 100.0, false, true, false));
        assert_eq!(state.offset_dip(), 0.0);
        assert_eq!(state.pause_phase, MarqueePausePhase::Head);
        assert_eq!(state.next_wake_delay_ms(), None);
        assert!(!state.update(0.2, 150.0, 100.0, false, false, false));
        assert!(!state.update(0.2, 150.0, 100.0, false, true, true));
    }

    #[test]
    fn marquee_track_enter_eases_and_respects_reduced_motion() {
        let mut state = MarqueeState::new();
        state.trigger_track_enter(false);
        assert_eq!(state.track_enter_progress(), 0.0);
        assert!(state.update(0.14, 40.0, 100.0, false, true, false));
        assert!(state.track_enter_progress() > 0.0 && state.track_enter_progress() < 1.0);
        assert!(!state.update(0.5, 40.0, 100.0, false, true, false));
        assert_eq!(state.track_enter_progress(), 1.0);

        state.trigger_track_enter(true);
        assert_eq!(state.track_enter_progress(), 1.0);
    }

    #[test]
    fn track_layout_modes_and_scale_clamping_work_cleanly() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let short_bounds = Rect::new(0.0, 0.0, 120.0, 26.0);
        let tall_bounds = Rect::new(0.0, 0.0, 120.0, 56.0);

        let single = MarqueeTrackText::new(tall_bounds, "Title", "Artist")
            .layout_mode(TrackLayoutMode::SingleLine)
            .scale_percent(200)
            .layout(&skin);
        assert!(single.single_line);
        assert!(single.artist_rect.is_none());
        assert!((single.title_size_dip - skin.typography.card_title_dip * 1.30).abs() < 1e-4);

        let adaptive_short = MarqueeTrackText::new(short_bounds, "Title", "Artist")
            .layout_mode(TrackLayoutMode::TwoLineAdaptive)
            .scale_percent(40)
            .layout(&skin);
        assert!(adaptive_short.single_line);
        assert!(
            (adaptive_short.title_size_dip - skin.typography.card_title_dip * 0.8).abs() < 1e-4
        );

        let adaptive_tall = MarqueeTrackText::new(tall_bounds, "Title", "Artist")
            .layout_mode(TrackLayoutMode::TwoLineAdaptive)
            .title_width(220.0)
            .layout(&skin);
        assert!(!adaptive_tall.single_line);
        assert!(adaptive_tall.artist_rect.is_some());
        assert!(adaptive_tall.scrolling);

        let centered = MarqueeTrackText::new(tall_bounds, "Title", "Artist")
            .layout_mode(TrackLayoutMode::TwoLineCenter)
            .align(TrackAlign::Center)
            .layout(&skin);
        assert!(!centered.single_line);
        assert!(centered.artist_rect.is_some());

        let mut frame = Frame::new(96, Duration::ZERO);
        let mut state = MarqueeState::new();
        state.trigger_track_enter(false);
        state.update(0.8, 220.0, 120.0, false, true, false);
        let drawn = MarqueeTrackText::new(tall_bounds, "Very Long Track Title", "Artist")
            .layout_mode(TrackLayoutMode::TwoLineAdaptive)
            .align(TrackAlign::Right)
            .weight(700)
            .title_width(220.0)
            .draw(&mut frame, &skin, &state);
        assert!(drawn.scrolling);
    }

    #[test]
    fn overflow_title_ellipsizes_when_disabled_and_fades_edges_smoothly_in_marquee() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let vp_w = 120.0;
        let title_w = 220.0;

        // 1) 未启用 / 跑马灯关闭 / 减少动态效果：静态走原生省略号，杜绝半字硬切且保持 0 FPS。
        let fresh = MarqueeState::new();
        assert_eq!(
            resolve_title_overflow_mode(
                Some(title_w),
                vp_w,
                0.0,
                &fresh,
                false,
                skin.spacing.lg_dip
            ),
            TitleOverflowMode::Ellipsize
        );

        let mut disabled = MarqueeState::new();
        assert!(!disabled.update(0.1, title_w, vp_w, false, false, false));
        assert_eq!(
            resolve_title_overflow_mode(
                Some(title_w),
                vp_w,
                0.0,
                &disabled,
                false,
                skin.spacing.lg_dip
            ),
            TitleOverflowMode::Ellipsize
        );

        let mut reduced = MarqueeState::new();
        assert!(!reduced.update(0.1, title_w, vp_w, false, true, true));
        assert_eq!(
            resolve_title_overflow_mode(
                Some(title_w),
                vp_w,
                0.0,
                &reduced,
                false,
                skin.spacing.lg_dip
            ),
            TitleOverflowMode::Ellipsize
        );

        // 2) 跑马灯开启且处于 Head 头停（0 FPS）：右侧柔光渐隐、左侧保持清晰（0）。
        let mut active = MarqueeState::new();
        assert!(!active.update(0.5, title_w, vp_w, false, true, false));
        assert_eq!(
            resolve_title_overflow_mode(
                Some(title_w),
                vp_w,
                0.0,
                &active,
                false,
                skin.spacing.lg_dip
            ),
            TitleOverflowMode::MarqueeFade {
                title_w,
                left_fade_dip: 0.0,
                right_fade_dip: skin.spacing.lg_dip,
            }
        );

        // 3) 滚动中段：左右边缘均柔和渐隐。
        assert!(active.update(0.8, title_w, vp_w, false, true, false));
        assert!(active.update(0.5, title_w, vp_w, false, true, false));
        assert_eq!(
            resolve_title_overflow_mode(
                Some(title_w),
                vp_w,
                0.0,
                &active,
                false,
                skin.spacing.lg_dip
            ),
            TitleOverflowMode::MarqueeFade {
                title_w,
                left_fade_dip: skin.spacing.lg_dip,
                right_fade_dip: skin.spacing.lg_dip,
            }
        );

        // 4) Tail 尾停（0 FPS）：左侧渐隐、右侧贴合末尾不渐隐（0）。
        while active.update(0.5, title_w, vp_w, false, true, false) {}
        assert_eq!(active.pause_phase, MarqueePausePhase::Tail);
        assert_eq!(
            resolve_title_overflow_mode(
                Some(title_w),
                vp_w,
                0.0,
                &active,
                false,
                skin.spacing.lg_dip
            ),
            TitleOverflowMode::MarqueeFade {
                title_w,
                left_fade_dip: skin.spacing.lg_dip,
                right_fade_dip: 0.0,
            }
        );

        // 5) draw() 恢复外层裁剪，不破坏外层 clip 栈。
        let outer_clip = Rect::new(0.0, 0.0, 300.0, 48.0);
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.clip(Some(outer_clip));
        MarqueeTrackText::new(
            Rect::new(10.0, 4.0, vp_w, 36.0),
            "超长中文歌名测试不硬切半字",
            "歌手",
        )
        .title_width(title_w)
        .draw(&mut frame, &skin, &active);
        assert_eq!(frame.current_clip(), Some(outer_clip));
    }
}
