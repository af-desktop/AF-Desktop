//! 切歌灵动通知 Win11 原生 Acrylic 磨砂浮窗（6 锚点 + 柔和弹簧进退场 + 悬停保活 + 全屏避让）。
//!
//! 特点：
//! - `WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST` 无焦点点击穿透；
//! - 通过低开销 `GetCursorPos` 检测鼠标悬停保活，悬停期间暂停倒计时并在移出后保留短宽限；
//! - 消费 `af_contract::settings::NotificationSettings` 实现 6 锚点定位、指定显示器、切歌防抖去重与全屏应用自动避让。

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use af_contract::{notifications::Anchor, settings::NotificationSettings};
use af_motion::{MotionClock, MotionPolicy, Spring, SpringSpec};
use af_render::{
    Color, DpiScale, FontFamily, FontSystem, Frame, Image, Paint, Rect as DipRect, TextAlign,
    TextSpec, with_alpha,
};
use af_skin::{Skin, SurfaceMaterial};
use af_widgets::{CoverBox, CoverFit};
use windows::{
    Win32::{
        Foundation::{LPARAM, POINT, RECT},
        Graphics::Gdi::{
            EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
            MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{GetCursorPos, GetDesktopWindow, GetForegroundWindow},
        },
    },
    core::{BOOL, w},
};

use super::surface::{
    OverlayGpuShared, OverlayInputEvent, OverlayWindow, OverlayWindowOptions, PresentOutcome,
    draw_overlay_surface, draw_with_popup_opacity,
};
use super::timer_toast::{
    self, TIMER_TOAST_ACTIONS_GAP_DIP, TIMER_TOAST_ACTIONS_H_DIP, TimerToastAction, TimerToastMeta,
};
use crate::native::{
    media::{DecodedCover, Song},
    win32::animations_enabled,
};

pub(in crate::native) const TOAST_WIDTH_DIP: f32 = 316.0;
pub(in crate::native) const TOAST_HEIGHT_DIP: f32 = 78.0;
const TOAST_MARGIN_DIP: f32 = 16.0;
const TOAST_ENTER_SLIDE_DIP: f32 = 24.0;
const EXIT_DURATION: Duration = Duration::from_millis(220);
const EXIT_EXTRA_HEIGHT_RATIO: f32 = 0.45;
const TRACK_DEBOUNCE: Duration = Duration::from_millis(260);
const STAY_DURATION: Duration = Duration::from_millis(3600);
const HOVER_LEAVE_GRACE: Duration = Duration::from_millis(900);
const FULLSCREEN_POLL_INTERVAL: Duration = Duration::from_millis(250);

fn scale_color_alpha(color: Color, opacity: f32) -> Color {
    let f = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let alpha = (f32::from(color[3]) * f).round().clamp(0.0, 255.0) as u8;
    with_alpha(color, alpha)
}

fn faded_toast_skin(skin: &Skin, opacity: f32) -> Skin {
    let mut faded = skin.clone();
    faded.colors.card = scale_color_alpha(faded.colors.card, opacity);
    faded.colors.border = scale_color_alpha(faded.colors.border, opacity);
    faded.colors.border_focused = scale_color_alpha(faded.colors.border_focused, opacity);
    faded.colors.foreground = scale_color_alpha(faded.colors.foreground, opacity);
    faded.colors.muted = scale_color_alpha(faded.colors.muted, opacity);
    faded.colors.muted_foreground = scale_color_alpha(faded.colors.muted_foreground, opacity);
    faded.colors.primary = scale_color_alpha(faded.colors.primary, opacity);
    faded.colors.popover_foreground = scale_color_alpha(faded.colors.popover_foreground, opacity);
    faded.surface_card = match faded.surface_card {
        SurfaceMaterial::NativeGlass {
            backdrop,
            blur_dip,
            tint,
        } => SurfaceMaterial::NativeGlass {
            backdrop,
            blur_dip,
            tint: scale_color_alpha(tint, opacity),
        },
        SurfaceMaterial::Solid { color } => SurfaceMaterial::Solid {
            color: scale_color_alpha(color, opacity),
        },
        other => other,
    };
    faded
}

/// 供实机通知与 `--overlay-export` 离屏导出共用的通知内容快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::native) struct TrackToastContent {
    pub title: String,
    pub artist: String,
    pub source_label: String,
    pub icon_override: Option<af_skin::IconId>,
    pub timer_actions: Option<TimerToastMeta>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::native) struct TrackToastLayout {
    pub width_dip: f32,
    pub height_dip: f32,
    pub cover_rect: DipRect,
    pub badge_rect: DipRect,
    pub title_rect: DipRect,
    pub artist_rect: DipRect,
    pub actions_rect: Option<DipRect>,
}

impl TrackToastLayout {
    pub(in crate::native) fn compute() -> Self {
        Self::compute_for_skin(&Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted))
    }

    pub(in crate::native) fn compute_for_skin(skin: &Skin) -> Self {
        Self::compute_for_skin_with_cover(skin, None)
    }

    pub(in crate::native) fn compute_for_skin_with_cover(
        skin: &Skin,
        cover_size: Option<[u32; 2]>,
    ) -> Self {
        Self::compute_for_skin_with_options(skin, cover_size, false)
    }

    pub(in crate::native) fn compute_for_skin_with_options(
        skin: &Skin,
        cover_size: Option<[u32; 2]>,
        with_timer_actions: bool,
    ) -> Self {
        let badge_h = (skin.typography.popover_caption_dip * 1.4).ceil().max(16.0);
        let title_h = (skin.typography.popover_title_dip * 1.42).ceil().max(20.0);
        let artist_h = (skin.typography.popover_caption_dip * 1.4).ceil().max(16.0);
        let row_gap = skin.spacing.xxs_dip.max(2.0);
        let pad = skin.spacing.sm_dip.max(10.0);
        let text_total_h = badge_h + row_gap + title_h + row_gap * 0.5 + artist_h;
        let base_h = (pad * 2.0 + text_total_h).max(TOAST_HEIGHT_DIP).ceil();
        let height_dip = if with_timer_actions {
            base_h + TIMER_TOAST_ACTIONS_GAP_DIP + TIMER_TOAST_ACTIONS_H_DIP
        } else {
            base_h
        };
        let scale = (skin.typography.popover_title_dip / 14.0).clamp(0.9, 1.35);
        let width_dip = (TOAST_WIDTH_DIP * scale).max(TOAST_WIDTH_DIP).round();
        let gap = skin.spacing.md_dip.max(12.0);
        let cover_max_h = (base_h - pad * 2.0).max(48.0);
        let cover_max_w =
            (cover_max_h * 1.45).min((width_dip - pad * 2.0 - gap - 132.0).max(cover_max_h));
        let [cover_w, cover_h] = af_widgets::adaptive_cover_size(
            cover_size,
            cover_max_w,
            cover_max_h,
            af_widgets::CoverAdaptivePolicy::TrackToast,
        );
        let cover_y = ((base_h - cover_h) * 0.5).floor().max(pad);
        let text_x = pad + cover_w + gap;
        let text_w = (width_dip - text_x - pad).max(60.0);
        let text_y = ((base_h - text_total_h) * 0.5).floor().max(pad);
        let badge_y = text_y;
        let title_y = badge_y + badge_h + row_gap;
        let artist_y = title_y + title_h + row_gap * 0.5;
        let actions_rect = with_timer_actions.then(|| {
            DipRect::new(
                pad,
                base_h - pad * 0.25 + TIMER_TOAST_ACTIONS_GAP_DIP * 0.5,
                (width_dip - pad * 2.0).max(60.0),
                TIMER_TOAST_ACTIONS_H_DIP,
            )
        });
        Self {
            width_dip,
            height_dip,
            cover_rect: DipRect::new(pad, cover_y, cover_w, cover_h),
            badge_rect: DipRect::new(text_x, badge_y, text_w, badge_h),
            title_rect: DipRect::new(text_x, title_y, text_w, title_h),
            artist_rect: DipRect::new(text_x, artist_y, text_w, artist_h),
            actions_rect,
        }
    }
}

/// 纯绘制函数：绘制切歌灵动通知卡片（实机与离屏导出 100% 共用，默认不透明度 1.0）。
#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn draw_track_toast_into<'a>(
    frame: &mut Frame<'a>,
    origin_dip: [f32; 2],
    layout: &TrackToastLayout,
    content: &'a TrackToastContent,
    cover: Option<&'a Image>,
    placeholder_icon: Option<&'a Image>,
    hovered: bool,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    draw_track_toast_into_with_opacity_and_actions(
        frame,
        origin_dip,
        layout,
        content,
        cover,
        placeholder_icon,
        hovered,
        None,
        None,
        skin,
        backdrop_active,
        overlay_opacity,
        1.0,
    );
}

#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn draw_track_toast_into_with_opacity_and_actions<'a>(
    frame: &mut Frame<'a>,
    origin_dip: [f32; 2],
    layout: &TrackToastLayout,
    content: &'a TrackToastContent,
    cover: Option<&'a Image>,
    placeholder_icon: Option<&'a Image>,
    hovered: bool,
    hovered_action: Option<TimerToastAction>,
    pressed_action: Option<TimerToastAction>,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
    opacity: f32,
) {
    let alpha = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if alpha <= 0.001 {
        return;
    }

    let [ox, oy] = origin_dip;
    let shift = |r: DipRect| DipRect::new(ox + r.x, oy + r.y, r.w, r.h);
    let outer = DipRect::new(ox, oy, layout.width_dip, layout.height_dip);

    let faded_skin = (alpha < 0.999).then(|| faded_toast_skin(skin, alpha));
    let draw_skin = faded_skin.as_ref().unwrap_or(skin);

    draw_overlay_surface(
        frame,
        outer,
        draw_skin.radius.card_dip,
        draw_skin,
        backdrop_active,
        overlay_opacity * alpha,
    );

    // 强调色仅用于克制的音源圆点与悬停提示（高对比使用前景强调）
    let accent_color = scale_color_alpha(
        if skin.high_contrast {
            skin.colors.border_focused
        } else {
            skin.colors.primary
        },
        alpha,
    );

    // 封面
    let cover_rect = shift(layout.cover_rect);
    let cover_active = if content.icon_override.is_some() {
        None
    } else {
        cover
    };
    if cover_active.is_some() && alpha < 0.999 {
        draw_with_popup_opacity(frame, cover_rect, alpha, |f| {
            CoverBox::new(cover_rect)
                .image(cover_active)
                .placeholder_icon(placeholder_icon)
                .fit(CoverFit::Fill)
                .radius(draw_skin.radius.md_dip)
                .draw(f, draw_skin);
        });
    } else {
        CoverBox::new(cover_rect)
            .image(cover_active)
            .placeholder_icon(placeholder_icon)
            .fit(CoverFit::Fill)
            .radius(draw_skin.radius.md_dip)
            .draw(frame, draw_skin);
    }

    let family = FontFamily::Named(&skin.typography.sans_family);

    // 顶部音源徽标行（小圆点 + 音源名 + 悬停保活提示）
    let badge = shift(layout.badge_rect);
    let dot_r = DipRect::new(badge.x, badge.y + (badge.h - 6.0) * 0.5, 6.0, 6.0);
    let hover_w = (skin.typography.popover_caption_dip * 4.8).ceil().max(52.0);
    frame.quad(dot_r, 3.0, Paint::Solid(accent_color));
    frame.text_spec(TextSpec {
        text: &content.source_label,
        bounds: DipRect::new(
            badge.x + 10.0,
            badge.y,
            (badge.w - hover_w - 12.0).max(40.0),
            badge.h,
        ),
        size_dip: skin.typography.popover_caption_dip,
        line_height_dip: Some(badge.h),
        color: scale_color_alpha(
            if skin.high_contrast {
                skin.colors.foreground
            } else {
                skin.colors.muted_foreground
            },
            alpha,
        ),
        weight: skin.typography.weights.medium,
        family,
        align: TextAlign::Left,
    });
    if hovered {
        frame.text_spec(TextSpec {
            text: "悬停保活",
            bounds: DipRect::new(badge.x + badge.w - hover_w, badge.y, hover_w, badge.h),
            size_dip: skin.typography.popover_caption_dip,
            line_height_dip: Some(badge.h),
            color: accent_color,
            weight: skin.typography.weights.semibold,
            family,
            align: TextAlign::Right,
        });
    }

    // 歌名
    let title_r = shift(layout.title_rect);
    frame.text_spec(TextSpec {
        text: &content.title,
        bounds: title_r,
        size_dip: skin.typography.popover_title_dip,
        line_height_dip: Some(title_r.h),
        color: scale_color_alpha(skin.colors.popover_foreground, alpha),
        weight: skin.typography.weights.semibold,
        family,
        align: TextAlign::Left,
    });

    // 歌手
    let artist_r = shift(layout.artist_rect);
    let artist_text = if content.artist.trim().is_empty() {
        "未知艺术家"
    } else {
        content.artist.as_str()
    };
    frame.text_spec(TextSpec {
        text: artist_text,
        bounds: artist_r,
        size_dip: skin.typography.popover_caption_dip,
        line_height_dip: Some(artist_r.h),
        color: scale_color_alpha(skin.colors.muted_foreground, alpha),
        weight: skin.typography.weights.regular,
        family,
        align: TextAlign::Left,
    });

    // 计时到期横幅快捷按钮（再来一轮 / +5 分钟 / 关闭）
    if content.timer_actions.is_some()
        && let Some(actions_r) = layout.actions_rect
    {
        timer_toast::draw_actions(
            frame,
            shift(actions_r),
            hovered_action,
            pressed_action,
            skin,
            alpha,
        );
    }
}

/// 纯函数：按 6 锚点计算通知在目标显示器工作区内的屏幕像素矩形（含弹簧滑动偏移 `slide_progress: 0..=1`）。
pub(in crate::native) fn compute_toast_rect(
    anchor: Anchor,
    work_area: RECT,
    width_px: i32,
    height_px: i32,
    margin_px: i32,
    slide_offset_px: i32,
) -> RECT {
    let w = width_px.max(1);
    let h = height_px.max(1);
    let m = margin_px.max(0);
    let work_w = work_area.right.saturating_sub(work_area.left);
    let left = match anchor {
        Anchor::TopLeft | Anchor::BottomLeft => work_area.left.saturating_add(m),
        Anchor::TopCenter | Anchor::BottomCenter => work_area.left.saturating_add((work_w - w) / 2),
        Anchor::TopRight | Anchor::BottomRight => {
            work_area.right.saturating_sub(m).saturating_sub(w)
        }
    };
    let (base_top, slide_dir) = match anchor {
        Anchor::TopLeft | Anchor::TopCenter | Anchor::TopRight => {
            (work_area.top.saturating_add(m), -1)
        }
        Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight => {
            (work_area.bottom.saturating_sub(m).saturating_sub(h), 1)
        }
    };
    let top = base_top.saturating_add(slide_offset_px.saturating_mul(slide_dir));
    let min_x = work_area.left;
    let max_x = work_area.right.saturating_sub(w).max(min_x);
    let clamped_left = left.clamp(min_x, max_x);
    RECT {
        left: clamped_left,
        top,
        right: clamped_left.saturating_add(w),
        bottom: top.saturating_add(h),
    }
}

/// 将 SMTC `source_id` 归一化为更易读的播放器名称。
pub(in crate::native) fn friendly_source_name(source_id: &str) -> String {
    let lower = source_id.trim().to_ascii_lowercase();
    if lower.contains("cloudmusic") {
        return "网易云音乐".into();
    }
    if lower.contains("qqmusic") {
        return "QQ 音乐".into();
    }
    if lower.contains("kugou") {
        return "酷狗音乐".into();
    }
    if lower.contains("kuwo") {
        return "酷我音乐".into();
    }
    if lower.contains("qishui") || lower.contains("soda") {
        return "汽水音乐".into();
    }
    if lower.contains("applemusic") || lower.contains("apple.music") {
        return "Apple Music".into();
    }
    if lower.contains("spotify") {
        return "Spotify".into();
    }
    if lower.contains("foobar") {
        return "foobar2000".into();
    }
    if lower.contains("musicbee") {
        return "MusicBee".into();
    }
    if lower.contains("potplayer") {
        return "PotPlayer".into();
    }
    if lower.contains("vlc") {
        return "VLC".into();
    }
    if lower.contains("msedge") {
        return "Microsoft Edge".into();
    }
    if lower.contains("chrome") {
        return "Chrome".into();
    }
    if lower.contains("firefox") {
        return "Firefox".into();
    }
    let clean = source_id
        .trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(source_id.trim());
    let clean = clean.split('!').next().unwrap_or(clean);
    let clean = clean
        .strip_suffix(".exe")
        .or_else(|| clean.strip_suffix(".EXE"))
        .unwrap_or(clean);
    if clean.is_empty() {
        "媒体播放器".into()
    } else {
        clean.to_owned()
    }
}

/// 切歌防抖、去重、停留计时、退场保活与悬停保活纯状态机。
#[derive(Clone, Debug)]
struct TrackToastGate {
    initialized: bool,
    last_emitted_id: Option<(String, String, String)>,
    pending: Option<((String, String, String), TrackToastContent, Instant)>,
    active_content: Option<TrackToastContent>,
    active_is_custom: bool,
    exiting: bool,
    remaining: Duration,
    last_tick: Option<Instant>,
    was_hovered: bool,
}

impl Default for TrackToastGate {
    fn default() -> Self {
        Self {
            initialized: false,
            last_emitted_id: None,
            pending: None,
            active_content: None,
            active_is_custom: false,
            exiting: false,
            remaining: Duration::ZERO,
            last_tick: None,
            was_hovered: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GateState {
    Hidden,
    Debouncing,
    Visible,
    Exiting,
}

impl TrackToastGate {
    fn finish_exit(&mut self) {
        if self.exiting {
            self.active_content = None;
            self.active_is_custom = false;
            self.exiting = false;
            self.remaining = Duration::ZERO;
            self.last_tick = None;
            self.was_hovered = false;
        }
    }

    fn clear_all(&mut self) {
        self.active_content = None;
        self.active_is_custom = false;
        self.pending = None;
        self.exiting = false;
        self.remaining = Duration::ZERO;
        self.last_tick = None;
        self.was_hovered = false;
    }

    fn normalize_id(source_id: &str, title: &str, artist: &str) -> (String, String, String) {
        (
            source_id.trim().to_uppercase(),
            title.trim().to_uppercase(),
            artist.trim().to_uppercase(),
        )
    }

    fn observe_song(
        &mut self,
        song: Option<(&str, &str, &str)>,
        enabled: bool,
        now: Instant,
    ) -> bool {
        if self.active_is_custom {
            return false;
        }
        let Some((source_id, title, artist)) = song else {
            self.pending = None;
            return false;
        };
        if title.trim().is_empty() {
            return false;
        }
        let id = Self::normalize_id(source_id, title, artist);
        if !self.initialized {
            // 启动首帧不弹通知，仅记录基线曲目防启动弹窗噪音。
            self.initialized = true;
            self.last_emitted_id = Some(id);
            return false;
        }
        if !enabled {
            self.last_emitted_id = Some(id);
            self.pending = None;
            return false;
        }
        if self.last_emitted_id.as_ref() == Some(&id) {
            return false;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|(pending_id, _, _)| *pending_id == id)
        {
            return false;
        }
        let content = TrackToastContent {
            title: title.to_owned(),
            artist: artist.to_owned(),
            source_label: friendly_source_name(source_id),
            icon_override: None,
            timer_actions: None,
        };
        self.pending = Some((id, content, now + TRACK_DEBOUNCE));
        true
    }

    fn push_custom(&mut self, content: TrackToastContent, now: Instant) {
        self.pending = None;
        self.active_content = Some(content);
        self.active_is_custom = true;
        self.exiting = false;
        self.remaining = STAY_DURATION;
        self.last_tick = Some(now);
        self.was_hovered = false;
    }

    fn step(
        &mut self,
        enabled: bool,
        suppressed_by_fullscreen: bool,
        hovered: bool,
        now: Instant,
    ) -> (GateState, bool) {
        let allow_active = enabled || self.active_is_custom;
        let suppressed = !self.active_is_custom && suppressed_by_fullscreen;
        if !allow_active || suppressed {
            let changed = self.active_content.is_some();
            self.clear_all();
            return (GateState::Hidden, changed);
        }

        let mut content_changed = false;
        if !self.active_is_custom
            && let Some((id, content, due)) = self.pending.as_ref()
            && now >= *due
        {
            self.last_emitted_id = Some(id.clone());
            self.active_content = Some(content.clone());
            self.active_is_custom = false;
            self.exiting = false;
            self.remaining = STAY_DURATION;
            self.last_tick = Some(now);
            self.was_hovered = hovered;
            self.pending = None;
            content_changed = true;
        }

        if self.active_content.is_some() {
            if self.exiting {
                self.last_tick = None;
                return (GateState::Exiting, content_changed);
            }
            let dt = self
                .last_tick
                .replace(now)
                .map_or(Duration::ZERO, |prev| now.saturating_duration_since(prev));
            if hovered {
                self.was_hovered = true;
            } else {
                if self.was_hovered {
                    self.was_hovered = false;
                    if self.remaining < HOVER_LEAVE_GRACE {
                        self.remaining = HOVER_LEAVE_GRACE;
                    }
                }
                self.remaining = self.remaining.saturating_sub(dt);
                if self.remaining.is_zero() {
                    // 停留到期先切至退场态并保留 `active_content`，待退场弹簧收尾后由 `finish_exit` 清理。
                    self.exiting = true;
                    self.last_tick = None;
                    return (GateState::Exiting, false);
                }
            }
            return (GateState::Visible, content_changed);
        }

        self.exiting = false;
        self.last_tick = None;
        if self.pending.is_some() {
            (GateState::Debouncing, content_changed)
        } else {
            (GateState::Hidden, content_changed)
        }
    }
}

/// 切歌通知进退场动效状态机：
/// - 入场：利落弹簧（`24 DIP -> 0 DIP` + alpha `0 -> 1`）；
/// - 退场：定时加速 ease-in（`220ms`，`u^2` 加速滑出至 `margin + height * 0.45` 且 alpha `1 -> 0`），彻底消除边缘渐近停顿。
#[derive(Clone, Copy, Debug)]
struct ToastMotion {
    enter_spring: Spring,
    exit_started_at: Option<Instant>,
    exit_start_slide_dip: f32,
    exit_start_opacity: f32,
    slide_dip: f32,
    opacity: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ToastMotionSample {
    slide_dip: f32,
    opacity: f32,
    animating: bool,
    exit_finished: bool,
}

impl ToastMotion {
    fn new() -> Self {
        Self {
            enter_spring: Spring::at(SpringSpec::snappy(), 0.0),
            exit_started_at: None,
            exit_start_slide_dip: 0.0,
            exit_start_opacity: 1.0,
            slide_dip: TOAST_ENTER_SLIDE_DIP,
            opacity: 0.0,
        }
    }

    fn reset(&mut self) {
        self.enter_spring.snap_to(0.0);
        self.exit_started_at = None;
        self.exit_start_slide_dip = 0.0;
        self.exit_start_opacity = 1.0;
        self.slide_dip = TOAST_ENTER_SLIDE_DIP;
        self.opacity = 0.0;
    }

    fn exit_distance_dip(toast_height_dip: f32) -> f32 {
        TOAST_MARGIN_DIP + toast_height_dip.max(0.0) * EXIT_EXTRA_HEIGHT_RATIO
    }

    fn step(
        &mut self,
        state: GateState,
        toast_height_dip: f32,
        policy: MotionPolicy,
        dt: f32,
        now: Instant,
    ) -> ToastMotionSample {
        match state {
            GateState::Visible => {
                if self.exit_started_at.take().is_some() {
                    self.enter_spring.snap_to(self.opacity.clamp(0.0, 1.0));
                }
                self.enter_spring.policy = policy;
                self.enter_spring.set_target(1.0);
                let animating = match policy {
                    MotionPolicy::Reduced => {
                        self.enter_spring.snap_to(1.0);
                        false
                    }
                    MotionPolicy::Standard => {
                        let step_dt = if self.enter_spring.value <= 0.001 && dt < 1.0 / 120.0 {
                            dt.max(1.0 / 60.0)
                        } else {
                            dt
                        };
                        self.enter_spring.step(step_dt);
                        !self.enter_spring.is_settled()
                    }
                };
                let progress = self.enter_spring.value.clamp(0.0, 1.0);
                self.slide_dip = (1.0 - progress) * TOAST_ENTER_SLIDE_DIP;
                self.opacity = progress;
                ToastMotionSample {
                    slide_dip: self.slide_dip,
                    opacity: self.opacity,
                    animating,
                    exit_finished: false,
                }
            }
            GateState::Exiting => {
                let exit_dist = Self::exit_distance_dip(toast_height_dip);
                if policy == MotionPolicy::Reduced {
                    self.reset();
                    return ToastMotionSample {
                        slide_dip: exit_dist,
                        opacity: 0.0,
                        animating: false,
                        exit_finished: true,
                    };
                }
                let started = *self.exit_started_at.get_or_insert_with(|| {
                    self.exit_start_slide_dip = self.slide_dip.max(0.0);
                    self.exit_start_opacity = self.opacity.clamp(0.0, 1.0);
                    now
                });
                let elapsed = now.saturating_duration_since(started).as_secs_f32();
                let u = (elapsed / EXIT_DURATION.as_secs_f32()).clamp(0.0, 1.0);
                let ease = u * u;
                self.slide_dip =
                    self.exit_start_slide_dip + (exit_dist - self.exit_start_slide_dip) * ease;
                self.opacity = (self.exit_start_opacity * (1.0 - ease)).clamp(0.0, 1.0);
                let exit_finished = u >= 1.0;
                ToastMotionSample {
                    slide_dip: self.slide_dip,
                    opacity: self.opacity,
                    animating: !exit_finished,
                    exit_finished,
                }
            }
            GateState::Hidden | GateState::Debouncing => {
                self.reset();
                ToastMotionSample {
                    slide_dip: TOAST_ENTER_SLIDE_DIP,
                    opacity: 0.0,
                    animating: false,
                    exit_finished: true,
                }
            }
        }
    }
}

struct CachedToastCover {
    cover: DecodedCover,
    device_generation: u64,
    image: Image,
}

/// 切歌灵动通知非阻塞浮窗控制器。
pub(super) struct TrackToastOverlay {
    window: OverlayWindow,
    gate: TrackToastGate,
    layout: TrackToastLayout,
    motion: ToastMotion,
    motion_clock: MotionClock,
    policy: MotionPolicy,
    last_policy_check: Option<Instant>,
    last_fullscreen_check: Option<Instant>,
    fullscreen_active: bool,
    cover_cache: Option<CachedToastCover>,
    last_skin: Option<Skin>,
    last_opacity: f32,
    last_anchor: Anchor,
    last_hovered: bool,
    hovered_action: Option<TimerToastAction>,
    pressed_action: Option<TimerToastAction>,
    animating: bool,
    dirty: bool,
    present_retry_after: Option<Instant>,
    system_appearance_changed: bool,
    event_buf: Vec<OverlayInputEvent>,
}

impl TrackToastOverlay {
    pub(super) fn new() -> Self {
        Self {
            window: OverlayWindow::new(),
            gate: TrackToastGate::default(),
            layout: TrackToastLayout::compute(),
            motion: ToastMotion::new(),
            motion_clock: MotionClock::new(),
            policy: MotionPolicy::Standard,
            last_policy_check: None,
            last_fullscreen_check: None,
            fullscreen_active: false,
            cover_cache: None,
            last_skin: None,
            last_opacity: 0.0,
            last_anchor: Anchor::TopCenter,
            last_hovered: false,
            hovered_action: None,
            pressed_action: None,
            animating: false,
            dirty: false,
            present_retry_after: None,
            system_appearance_changed: false,
            event_buf: Vec::with_capacity(16),
        }
    }

    pub(super) fn take_system_appearance_changed(&mut self) -> bool {
        std::mem::take(&mut self.system_appearance_changed)
    }

    pub(super) fn destroy(&mut self) {
        self.cover_cache = None;
        self.animating = false;
        self.dirty = false;
        self.present_retry_after = None;
        self.last_hovered = false;
        self.hovered_action = None;
        self.pressed_action = None;
        self.window.destroy();
    }

    pub(super) fn trim_hidden(&mut self, now: Instant, max_idle: Duration) {
        if self.window.maybe_destroy_if_hidden(now, max_idle) {
            self.cover_cache = None;
        }
    }

    pub(super) fn wants_tick(&self) -> bool {
        self.present_retry_after
            .is_none_or(|until| Instant::now() >= until)
            && (self.dirty || self.animating || self.gate.exiting)
    }

    fn hide_window(&mut self) {
        if self.window.is_visible() {
            self.window.hide();
        }
        self.cover_cache = None;
        self.animating = false;
        self.dirty = false;
        self.present_retry_after = None;
        self.last_hovered = false;
        self.hovered_action = None;
        self.pressed_action = None;
    }

    pub(super) fn push_custom_toast(&mut self, content: TrackToastContent, now: Instant) {
        self.gate.push_custom(content, now);
        self.present_retry_after = None;
        self.dirty = true;
    }

    #[cfg(test)]
    pub(super) fn active_toast_title(&self) -> Option<&str> {
        self.gate.active_content.as_ref().map(|c| c.title.as_str())
    }

    #[cfg(test)]
    fn step_for_test(
        &mut self,
        settings: &NotificationSettings,
        fullscreen_active: bool,
        hovered: bool,
        dt: f32,
        now: Instant,
    ) -> (GateState, ToastMotionSample) {
        let suppressed = !settings.show_when_fullscreen && fullscreen_active;
        let (state, _) = self.gate.step(settings.enabled, suppressed, hovered, now);
        let sample = self.motion.step(
            state,
            self.layout.height_dip,
            MotionPolicy::Standard,
            dt,
            now,
        );
        self.animating = sample.animating;
        if state != GateState::Visible && sample.exit_finished {
            self.gate.finish_exit();
            self.motion.reset();
        }
        (state, sample)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn sync(
        &mut self,
        gpu: &mut OverlayGpuShared,
        song: Option<&Arc<Song>>,
        cover: Option<&DecodedCover>,
        settings: &NotificationSettings,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Option<TimerToastAction> {
        let now = Instant::now();
        let mut clicked_action = None;
        if self.window.is_alive() {
            let mut events = std::mem::take(&mut self.event_buf);
            self.window.drain_events(&mut events);
            let mut destroyed = false;
            for ev in events.drain(..) {
                match ev {
                    OverlayInputEvent::SettingsChanged => {
                        self.window.invalidate_backdrop();
                        self.window
                            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
                        self.dirty = true;
                        self.system_appearance_changed = true;
                    }
                    OverlayInputEvent::Paint | OverlayInputEvent::DpiChanged(_) => {
                        self.dirty = true;
                    }
                    OverlayInputEvent::PointerMove(pt) => {
                        let next_hov = self
                            .layout
                            .actions_rect
                            .and_then(|r| timer_toast::hit_action(r, pt));
                        if next_hov != self.hovered_action {
                            self.hovered_action = next_hov;
                            self.dirty = true;
                        }
                    }
                    OverlayInputEvent::PointerLeave => {
                        if self.hovered_action.take().is_some()
                            || self.pressed_action.take().is_some()
                        {
                            self.dirty = true;
                        }
                    }
                    OverlayInputEvent::MouseDown(pt) => {
                        self.pressed_action = self
                            .layout
                            .actions_rect
                            .and_then(|r| timer_toast::hit_action(r, pt));
                        if self.pressed_action.is_some() {
                            self.dirty = true;
                        }
                    }
                    OverlayInputEvent::MouseUp(pt) => {
                        if let Some(pressed) = self.pressed_action.take() {
                            if self
                                .layout
                                .actions_rect
                                .and_then(|r| timer_toast::hit_action(r, pt))
                                == Some(pressed)
                            {
                                clicked_action = Some(pressed);
                            }
                            self.dirty = true;
                        }
                    }
                    OverlayInputEvent::Destroyed => {
                        destroyed = true;
                    }
                    _ => {}
                }
            }
            self.event_buf = events;
            if destroyed {
                self.gate.finish_exit();
                self.hide_window();
            }
        }
        if clicked_action.is_some() {
            self.gate.exiting = true;
            self.gate.last_tick = None;
            self.hovered_action = None;
            self.pressed_action = None;
            self.dirty = true;
        }
        if self
            .last_policy_check
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(2))
        {
            self.policy = if animations_enabled() {
                MotionPolicy::Standard
            } else {
                MotionPolicy::Reduced
            };
            self.last_policy_check = Some(now);
        }

        if !self.gate.active_is_custom {
            let song_tuple = song.map(|s| (s.source_id(), s.title.as_str(), s.artist.as_str()));
            self.gate.observe_song(song_tuple, settings.enabled, now);
        }

        let effective_enabled = settings.enabled || self.gate.active_is_custom;
        let need_monitor_check = effective_enabled
            && (self.window.is_visible()
                || self.gate.pending.is_some()
                || self.gate.active_content.is_some());
        if !need_monitor_check {
            if !effective_enabled {
                self.gate.clear_all();
                self.destroy();
            } else {
                self.gate.finish_exit();
                self.hide_window();
            }
            self.motion.reset();
            self.motion_clock.reset();
            return clicked_action;
        }

        let (mon_rect, work_area, dpi) = resolve_toast_monitor(settings.fixed_display.as_deref());

        if !settings.show_when_fullscreen
            && self
                .last_fullscreen_check
                .is_none_or(|t| now.saturating_duration_since(t) >= FULLSCREEN_POLL_INTERVAL)
        {
            self.fullscreen_active = is_fullscreen_app_active(mon_rect);
            self.last_fullscreen_check = Some(now);
        }
        let suppressed = !settings.show_when_fullscreen && self.fullscreen_active;

        let hovered =
            self.window.is_visible() && !self.gate.exiting && cursor_in_rect(self.window.rect());
        let (state, content_changed) = self.gate.step(settings.enabled, suppressed, hovered, now);

        let skin_changed = self.last_skin.as_ref() != Some(skin);
        let cover_size = cover.map(|c| c.size);
        let with_timer_actions = self
            .gate
            .active_content
            .as_ref()
            .is_some_and(|c| c.timer_actions.is_some());
        let next_layout =
            TrackToastLayout::compute_for_skin_with_options(skin, cover_size, with_timer_actions);
        if skin_changed || self.layout != next_layout {
            self.layout = next_layout;
        }

        let dt = self.motion_clock.tick(now);
        let sample = self
            .motion
            .step(state, self.layout.height_dip, self.policy, dt, now);
        self.animating = sample.animating;

        if state != GateState::Visible && sample.exit_finished {
            self.gate.finish_exit();
            self.hide_window();
            self.motion.reset();
            self.motion_clock.reset();
            return clicked_action;
        }

        let Some(content) = self.gate.active_content.clone() else {
            self.hide_window();
            self.motion.reset();
            return clicked_action;
        };

        let interactive_toast = content.timer_actions.is_some() && !self.gate.exiting;
        let options = OverlayWindowOptions {
            activatable: false,
            click_through: !interactive_toast,
            topmost: true,
        };
        if !self
            .window
            .ensure_ready(gpu, options, w!("AFD Track Notification"))
        {
            return clicked_action;
        }
        self.window.set_click_through(!interactive_toast);

        let scale = DpiScale::from_dpi(dpi);
        let w_px = scale.dip_to_px_size(self.layout.width_dip);
        let h_px = scale.dip_to_px_size(self.layout.height_dip);
        let margin_px = scale.dip_to_px(TOAST_MARGIN_DIP);
        let slide_px = scale.dip_to_px(sample.slide_dip);
        let target_rect =
            compute_toast_rect(settings.anchor, work_area, w_px, h_px, margin_px, slide_px);

        let cover_changed = if content.icon_override.is_some() {
            self.sync_cover(gpu, None)
        } else {
            self.sync_cover(gpu, cover)
        };
        let appearance_changed = skin_changed
            || (self.last_opacity - overlay_opacity).abs() > f32::EPSILON
            || self.last_anchor != settings.anchor;
        if appearance_changed || !self.window.is_visible() {
            self.window
                .sync_backdrop(&skin.surface_card, skin.is_dark, true);
            self.last_skin = Some(skin.clone());
            self.last_opacity = overlay_opacity;
            self.last_anchor = settings.anchor;
            self.dirty = true;
        }
        self.window.place(gpu, target_rect, dpi);

        let retry_backoff_active = self.present_retry_after.is_some_and(|until| now < until)
            && !content_changed
            && !appearance_changed;
        if !retry_backoff_active
            && (self.dirty
                || content_changed
                || cover_changed
                || hovered != self.last_hovered
                || sample.animating
                || !self.window.is_visible())
        {
            self.last_hovered = hovered;
            let backdrop_active = self.window.backdrop_active();
            let placeholder_icon = if let Some(icon_id) = content.icon_override {
                let px = (self.layout.cover_rect.w.min(self.layout.cover_rect.h)
                    * 0.54
                    * scale.factor())
                .round()
                .clamp(16.0, 96.0) as u32;
                let quantized_alpha = ((sample.opacity * 4.0).round() / 4.0).clamp(0.25, 1.0);
                gpu.rasterize_icon(
                    skin.icon_pack,
                    icon_id,
                    px,
                    scale_color_alpha(
                        if skin.high_contrast {
                            skin.colors.foreground
                        } else {
                            skin.colors.accent
                        },
                        quantized_alpha,
                    ),
                )
            } else if self.cover_cache.is_none() && sample.opacity >= 0.15 {
                let px = (self.layout.cover_rect.w.min(self.layout.cover_rect.h)
                    * 0.48
                    * scale.factor())
                .round()
                .clamp(16.0, 96.0) as u32;
                let quantized_alpha = ((sample.opacity * 4.0).round() / 4.0).clamp(0.25, 1.0);
                gpu.rasterize_icon(
                    skin.icon_pack,
                    af_skin::IconId::MusicNote,
                    px,
                    scale_color_alpha(skin.colors.muted_foreground, quantized_alpha),
                )
            } else {
                None
            };
            let cover_img = self.cover_cache.as_ref().map(|c| &c.image);
            let mut frame = Frame::new(scale.dpi(), Duration::ZERO);
            draw_track_toast_into_with_opacity_and_actions(
                &mut frame,
                [0.0, 0.0],
                &self.layout,
                &content,
                cover_img,
                placeholder_icon.as_ref(),
                hovered,
                self.hovered_action,
                self.pressed_action,
                skin,
                backdrop_active,
                overlay_opacity,
                sample.opacity,
            );
            match self.window.present(gpu, &frame, fonts) {
                Ok(PresentOutcome::Presented) => {
                    self.present_retry_after = None;
                    self.dirty = false;
                    if !self.gate.exiting {
                        self.window.show_no_activate();
                    }
                }
                Ok(PresentOutcome::Occluded | PresentOutcome::RetryLater) | Err(_) => {
                    self.present_retry_after = Some(now + Duration::from_millis(120));
                    self.dirty = true;
                }
            }
        }
        clicked_action
    }

    fn sync_cover(&mut self, gpu: &mut OverlayGpuShared, cover: Option<&DecodedCover>) -> bool {
        let Some(cover) = cover else {
            return self.cover_cache.take().is_some();
        };
        let gpu_gen = gpu.generation();
        if self
            .cover_cache
            .as_ref()
            .is_some_and(|c| c.device_generation == gpu_gen && c.cover.ptr_eq(cover))
        {
            return false;
        }
        let expected = (cover.size[0] as usize)
            .checked_mul(cover.size[1] as usize)
            .and_then(|n| n.checked_mul(4));
        if cover.size[0] == 0 || cover.size[1] == 0 || expected != Some(cover.pixels.len()) {
            return self.cover_cache.take().is_some();
        }
        match gpu.cover_image(cover) {
            Ok(image) => {
                self.cover_cache = Some(CachedToastCover {
                    cover: cover.clone(),
                    device_generation: gpu_gen,
                    image,
                });
                true
            }
            Err(_) => self.cover_cache.take().is_some(),
        }
    }
}

fn cursor_in_rect(rect: RECT) -> bool {
    let mut pt = POINT::default();
    // SAFETY: 仅读取当前鼠标屏幕坐标判定悬停保活。
    let ok = unsafe { GetCursorPos(&raw mut pt).is_ok() };
    ok && pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom
}

fn resolve_toast_monitor(fixed_display: Option<&str>) -> (RECT, RECT, u32) {
    struct Search<'a> {
        target: &'a str,
        found: Option<(RECT, RECT, u32)>,
    }

    unsafe extern "system" fn enum_cb(
        hmon: HMONITOR,
        _: HDC,
        _: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        // SAFETY: 同步枚举显示器，`lparam` 指向栈上的 `Search`。
        unsafe {
            let state = &mut *(lparam.0 as *mut Search<'_>);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, &raw mut info.monitorInfo).as_bool() {
                let len = info
                    .szDevice
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(info.szDevice.len());
                let name = String::from_utf16_lossy(&info.szDevice[..len]);
                if name.eq_ignore_ascii_case(state.target) {
                    let mut dpi_x = 96_u32;
                    let mut dpi_y = 96_u32;
                    let dpi = if GetDpiForMonitor(
                        hmon,
                        MDT_EFFECTIVE_DPI,
                        &raw mut dpi_x,
                        &raw mut dpi_y,
                    )
                    .is_ok()
                        && dpi_x >= 96
                    {
                        dpi_x
                    } else {
                        96
                    };
                    state.found = Some((info.monitorInfo.rcMonitor, info.monitorInfo.rcWork, dpi));
                    return BOOL(0);
                }
            }
            BOOL(1)
        }
    }

    if let Some(target) = fixed_display.map(str::trim).filter(|s| !s.is_empty()) {
        let mut search = Search {
            target,
            found: None,
        };
        // SAFETY: `EnumDisplayMonitors` 同步执行，期间 `search` 有效。
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(enum_cb),
                LPARAM((&raw mut search) as isize),
            );
        }
        if let Some(found) = search.found {
            return found;
        }
    }

    // SAFETY: 优先定位前台窗口所在显示器，无有效前台窗口时回退主显示器工作区与 DPI。
    unsafe {
        let fg = GetForegroundWindow();
        let hmon = if !fg.is_invalid() {
            MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY)
        } else {
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let (mon, work) = if GetMonitorInfoW(hmon, &raw mut info.monitorInfo).as_bool() {
            (info.monitorInfo.rcMonitor, info.monitorInfo.rcWork)
        } else {
            let r = RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            };
            (r, r)
        };
        let mut dpi_x = 96_u32;
        let mut dpi_y = 96_u32;
        let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y)
            .is_ok()
            && dpi_x >= 96
        {
            dpi_x
        } else {
            GetDpiForWindow(GetDesktopWindow()).max(96)
        };
        (mon, work, dpi)
    }
}

/// 检测目标显示器上是否存在全屏独占/无边框全屏应用（跳过桌面与任务栏壳窗口）。
fn is_fullscreen_app_active(monitor_rect: RECT) -> bool {
    crate::native::win32::is_monitor_fullscreen_covered(monitor_rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: RECT = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1032,
    };

    #[test]
    fn six_anchors_position_within_work_area_and_slide_from_edge() {
        for anchor in Anchor::ALL {
            let settled = compute_toast_rect(anchor, WORK, 316, 78, 16, 0);
            assert!(settled.left >= WORK.left);
            assert!(settled.right <= WORK.right);
            assert!(settled.top >= WORK.top);
            assert!(settled.bottom <= WORK.bottom);

            let sliding = compute_toast_rect(anchor, WORK, 316, 78, 16, 18);
            match anchor {
                Anchor::TopLeft | Anchor::TopCenter | Anchor::TopRight => {
                    assert_eq!(sliding.top, settled.top - 18);
                }
                Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight => {
                    assert_eq!(sliding.top, settled.top + 18);
                }
            }
        }
    }

    #[test]
    fn gate_skips_startup_track_debounces_dedups_and_pauses_on_hover() {
        let t0 = Instant::now();
        let mut gate = TrackToastGate::default();
        // 首次启动曲目静默记录不弹通知
        assert!(!gate.observe_song(Some(("cloudmusic.exe", "Song A", "Artist")), true, t0));
        assert_eq!(gate.step(true, false, false, t0).0, GateState::Hidden);

        // 连续切歌防抖合并为最后一首
        assert!(gate.observe_song(
            Some(("cloudmusic.exe", "Song B", "Artist")),
            true,
            t0 + Duration::from_millis(10)
        ));
        assert!(gate.observe_song(
            Some(("cloudmusic.exe", "Song C", "Artist")),
            true,
            t0 + Duration::from_millis(100)
        ));
        assert_eq!(
            gate.step(true, false, false, t0 + Duration::from_millis(200))
                .0,
            GateState::Debouncing
        );

        let show_t = t0 + Duration::from_millis(400);
        let (st, changed) = gate.step(true, false, false, show_t);
        assert_eq!(st, GateState::Visible);
        assert!(changed);
        assert_eq!(gate.active_content.as_ref().unwrap().title, "Song C");
        assert_eq!(
            gate.active_content.as_ref().unwrap().source_label,
            "网易云音乐"
        );

        // 同曲去重不重新触发
        assert!(!gate.observe_song(
            Some(("CLOUDMUSIC.EXE", " song c ", "artist")),
            true,
            show_t + Duration::from_millis(50)
        ));

        // 未悬停推进 3s 后剩余 600ms，此时悬停保活 10s 仍保持可见
        let near_end_t = show_t + Duration::from_secs(3);
        assert_eq!(
            gate.step(true, false, false, near_end_t).0,
            GateState::Visible
        );
        let hover_t = near_end_t + Duration::from_millis(50);
        assert_eq!(gate.step(true, false, true, hover_t).0, GateState::Visible);
        assert_eq!(
            gate.step(true, false, true, hover_t + Duration::from_secs(10))
                .0,
            GateState::Visible
        );

        // 移出鼠标后至少保留 HOVER_LEAVE_GRACE（900ms），到期先进入退场阶段保留内容供弹簧滑出
        let leave_t = hover_t + Duration::from_secs(10) + Duration::from_millis(50);
        assert_eq!(gate.step(true, false, false, leave_t).0, GateState::Visible);
        assert_eq!(
            gate.step(true, false, false, leave_t + Duration::from_millis(400))
                .0,
            GateState::Visible
        );
        let exit_t = leave_t + Duration::from_secs(2);
        assert_eq!(gate.step(true, false, false, exit_t).0, GateState::Exiting);
        assert!(gate.active_content.is_some());
        gate.finish_exit();
        assert!(gate.active_content.is_none());
        assert_eq!(
            gate.step(true, false, false, exit_t + Duration::from_millis(16))
                .0,
            GateState::Hidden
        );

        // 全屏避让立即抑制
        assert!(gate.observe_song(
            Some(("spotify.exe", "Song D", "Artist")),
            true,
            leave_t + Duration::from_secs(3)
        ));
        assert_eq!(
            gate.step(true, true, false, leave_t + Duration::from_secs(4))
                .0,
            GateState::Hidden
        );
    }

    #[test]
    fn stay_expiry_retains_active_content_during_exit_spring_and_clears_on_finish() {
        let t0 = Instant::now();
        let mut gate = TrackToastGate::default();
        assert!(!gate.observe_song(Some(("spotify.exe", "Init", "A")), true, t0));
        assert!(gate.observe_song(
            Some(("spotify.exe", "Track 1", "Artist 1")),
            true,
            t0 + Duration::from_millis(10)
        ));

        // 防抖完成 -> 进场可见
        let show_t = t0 + Duration::from_millis(300);
        assert_eq!(gate.step(true, false, false, show_t).0, GateState::Visible);
        assert_eq!(gate.active_content.as_ref().unwrap().title, "Track 1");

        // 停留到期 -> 进入退场态，active_content 仍保留供退场弹簧继续绘制
        let expire_t = show_t + STAY_DURATION + Duration::from_millis(10);
        let (st, changed) = gate.step(true, false, false, expire_t);
        assert_eq!(st, GateState::Exiting);
        assert!(!changed);
        assert_eq!(gate.active_content.as_ref().unwrap().title, "Track 1");

        // 模拟退场加速 ease-in 逐帧推进，期间每帧 step 均保持 Exiting 与有效内容，并在 220ms 精确完成
        let mut motion = ToastMotion::new();
        // 先稳定在可见态
        let _ = motion.step(
            GateState::Visible,
            TOAST_HEIGHT_DIP,
            MotionPolicy::Reduced,
            0.0,
            show_t,
        );
        let mut now = expire_t;
        let mut frames_rendered_while_exiting = 0usize;
        for _ in 0..30 {
            let (cur_state, _) = gate.step(true, false, false, now);
            assert_eq!(cur_state, GateState::Exiting);
            assert!(gate.active_content.is_some());
            let sample = motion.step(
                cur_state,
                TOAST_HEIGHT_DIP,
                MotionPolicy::Standard,
                1.0 / 60.0,
                now,
            );
            if sample.exit_finished {
                gate.finish_exit();
                break;
            }
            frames_rendered_while_exiting += 1;
            now += Duration::from_millis(16);
        }
        assert!(
            frames_rendered_while_exiting >= 10,
            "expected multi-frame exit animation, got {frames_rendered_while_exiting}"
        );
        assert!(gate.active_content.is_none());
        assert_eq!(
            gate.step(true, false, false, now + Duration::from_millis(16))
                .0,
            GateState::Hidden
        );

        // 退场期间若切入新曲并完成防抖，应平滑回到 Visible 并替换为新内容
        let t2 = now + Duration::from_secs(1);
        assert!(gate.observe_song(Some(("spotify.exe", "Track 2", "Artist 2")), true, t2));
        let show_t2 = t2 + Duration::from_millis(300);
        assert_eq!(gate.step(true, false, false, show_t2).0, GateState::Visible);
        let expire_t2 = show_t2 + STAY_DURATION + Duration::from_millis(10);
        assert_eq!(
            gate.step(true, false, false, expire_t2).0,
            GateState::Exiting
        );
        assert!(gate.observe_song(
            Some(("spotify.exe", "Track 3", "Artist 3")),
            true,
            expire_t2 + Duration::from_millis(20)
        ));
        let rebound_t = expire_t2 + Duration::from_millis(320);
        let (st3, changed3) = gate.step(true, false, false, rebound_t);
        assert_eq!(st3, GateState::Visible);
        assert!(changed3);
        assert_eq!(gate.active_content.as_ref().unwrap().title, "Track 3");
    }

    #[test]
    fn layout_scales_for_125_percent_typography_without_overlap_or_overflow() {
        let base_skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
        let mut scaled_skin = base_skin.clone();
        scaled_skin.typography.popover_title_dip *= 1.25;
        scaled_skin.typography.popover_caption_dip *= 1.25;

        let base = TrackToastLayout::compute_for_skin(&base_skin);
        let scaled = TrackToastLayout::compute_for_skin(&scaled_skin);

        assert_eq!(base, TrackToastLayout::compute());
        assert!(scaled.width_dip > base.width_dip);
        assert!(scaled.height_dip > base.height_dip);
        assert!(scaled.title_rect.h > base.title_rect.h);
        assert!(scaled.artist_rect.h > base.artist_rect.h);

        for layout in [&base, &scaled] {
            for rect in [
                layout.cover_rect,
                layout.badge_rect,
                layout.title_rect,
                layout.artist_rect,
            ] {
                assert!(rect.x >= 0.0 && rect.y >= 0.0);
                assert!(rect.x + rect.w <= layout.width_dip);
                assert!(rect.y + rect.h <= layout.height_dip);
            }
            assert!(layout.cover_rect.x + layout.cover_rect.w < layout.badge_rect.x);
            assert!(layout.badge_rect.y + layout.badge_rect.h <= layout.title_rect.y);
            assert!(layout.title_rect.y + layout.title_rect.h <= layout.artist_rect.y);
        }
    }

    #[test]
    fn exit_motion_accelerates_monotonically_outward_and_completes_at_220ms() {
        let t0 = Instant::now();
        let mut gate = TrackToastGate::default();
        assert!(!gate.observe_song(Some(("spotify.exe", "Init", "A")), true, t0));
        assert!(gate.observe_song(
            Some(("spotify.exe", "Track X", "Artist X")),
            true,
            t0 + Duration::from_millis(10)
        ));
        let show_t = t0 + Duration::from_millis(300);
        assert_eq!(gate.step(true, false, false, show_t).0, GateState::Visible);

        let mut motion = ToastMotion::new();
        // 入场归位（progress = 1, slide = 0, opacity = 1）
        let settled = motion.step(
            GateState::Visible,
            TOAST_HEIGHT_DIP,
            MotionPolicy::Reduced,
            0.0,
            show_t,
        );
        assert_eq!(settled.slide_dip, 0.0);
        assert_eq!(settled.opacity, 1.0);

        // 停留到期进入退场
        let exit_start = show_t + STAY_DURATION + Duration::from_millis(10);
        assert_eq!(
            gate.step(true, false, false, exit_start).0,
            GateState::Exiting
        );

        let step_ms = 20_u64;
        let expected_dist = TOAST_MARGIN_DIP + TOAST_HEIGHT_DIP * EXIT_EXTRA_HEIGHT_RATIO;
        let mut slides = Vec::new();
        let mut opacities = Vec::new();
        for i in 0..=11_u64 {
            let now = exit_start + Duration::from_millis(i * step_ms);
            let sample = motion.step(
                GateState::Exiting,
                TOAST_HEIGHT_DIP,
                MotionPolicy::Standard,
                step_ms as f32 / 1000.0,
                now,
            );
            slides.push(sample.slide_dip);
            opacities.push(sample.opacity);
            if i < 11 {
                assert!(
                    !sample.exit_finished && sample.animating,
                    "step {i} ({}ms) should still be animating",
                    i * step_ms
                );
            } else {
                assert!(
                    sample.exit_finished && !sample.animating,
                    "at 220ms exit must finish immediately"
                );
                assert!((sample.slide_dip - expected_dist).abs() < 1e-3);
                assert_eq!(sample.opacity, 0.0);
            }
        }

        // 验证退场每一步位移严格单调加速向外（相邻步距严格递增，无渐近停顿），alpha 严格单调下降
        let deltas: Vec<f32> = slides.windows(2).map(|w| w[1] - w[0]).collect();
        for pair in deltas.windows(2) {
            assert!(
                pair[1] > pair[0] + 1e-4,
                "exit displacement step must strictly accelerate: prev={}, next={}",
                pair[0],
                pair[1]
            );
        }
        for pair in opacities.windows(2) {
            assert!(
                pair[1] < pair[0],
                "exit opacity must strictly decrease: prev={}, next={}",
                pair[0],
                pair[1]
            );
        }

        gate.finish_exit();
        assert!(gate.active_content.is_none());
        assert_eq!(
            gate.step(true, false, false, exit_start + EXIT_DURATION).0,
            GateState::Hidden
        );

        // Reduced 策略下退场立即结束
        let mut reduced_motion = ToastMotion::new();
        let red = reduced_motion.step(
            GateState::Exiting,
            TOAST_HEIGHT_DIP,
            MotionPolicy::Reduced,
            0.0,
            exit_start,
        );
        assert!(red.exit_finished && !red.animating);
        assert_eq!(red.opacity, 0.0);
    }

    #[test]
    fn timer_completed_custom_toast_visible_under_default_settings_fullscreen_and_zero_first_dt() {
        use super::super::Wave3Overlays;
        use af_contract::timer::PomodoroPhase;

        let settings = NotificationSettings::default();
        assert!(!settings.enabled);
        assert!(!settings.show_when_fullscreen);

        let mut wave3 = Wave3Overlays::new();
        for (phase, count, expected_title) in [
            (None, 0, "计时结束"),
            (Some(PomodoroPhase::Focus), 1, "专注阶段已完成"),
        ] {
            wave3.notify_timer_completed(phase, count);
            assert_eq!(wave3.active_toast_title(), Some(expected_title));
            assert!(wave3.wants_tick());

            let t0 = Instant::now();
            // 默认设置（enabled=false, show_when_fullscreen=false）且即使全屏激活 + 首帧 dt=0.0，
            // 计时器自定义提醒仍必须可见且首帧 opacity > 0.0（不闪空）。
            let (st0, s0) = wave3
                .track_toast_mut()
                .step_for_test(&settings, true, false, 0.0, t0);
            assert_eq!(st0, GateState::Visible);
            assert!(
                s0.opacity > 0.0,
                "first frame opacity must be > 0.0 when dt=0.0, got {}",
                s0.opacity
            );
            assert!(s0.animating);
            assert_eq!(wave3.active_toast_title(), Some(expected_title));

            // 切歌事件不得覆盖正在显示的计时器自定义提醒
            assert!(!wave3.track_toast_mut().gate.observe_song(
                Some(("spotify.exe", "Interrupter", "Artist")),
                true,
                t0 + Duration::from_millis(20),
            ));
            assert_eq!(wave3.active_toast_title(), Some(expected_title));

            // 停留到期后进入退场态，并在 EXIT_DURATION 后清理
            let expire_t = t0 + STAY_DURATION + Duration::from_millis(50);
            let (st_exit, s_exit) =
                wave3
                    .track_toast_mut()
                    .step_for_test(&settings, true, false, 1.0 / 60.0, expire_t);
            assert_eq!(st_exit, GateState::Exiting);
            assert!(!s_exit.exit_finished);
            assert_eq!(wave3.active_toast_title(), Some(expected_title));

            let done_t = expire_t + EXIT_DURATION + Duration::from_millis(10);
            let (st_done, s_done) =
                wave3
                    .track_toast_mut()
                    .step_for_test(&settings, true, false, 1.0 / 60.0, done_t);
            assert_eq!(st_done, GateState::Exiting);
            assert!(s_done.exit_finished);
            assert_eq!(wave3.active_toast_title(), None);
        }
    }
}
