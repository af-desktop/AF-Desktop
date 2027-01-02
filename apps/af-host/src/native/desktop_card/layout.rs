//! 桌面媒体卡纯布局、命中检测与多屏工作区夹取（零 Win32 依赖）。

use std::borrow::Cow;

use af_contract::settings::DesktopCardPlacement;
use af_render::Rect as DipRect;
use af_skin::{IconId, Skin};
use af_widgets::{ActionControl, GestureBinding, HoverTip, IconButton, SurfaceFrame, TrackText};

pub(super) const CARD_ID: &str = "media_card";
pub(in crate::native) const COMPACT_WIDTH_DIP: f32 = 420.0;
pub(in crate::native) const COMPACT_HEIGHT_DIP: f32 = 216.0;
pub(in crate::native) const LYRICS_WIDTH_DIP: f32 = 460.0;
pub(in crate::native) const LYRICS_HEIGHT_DIP: f32 = 428.0;
pub(super) const MIN_WIDTH_DIP: f32 = 280.0;
pub(super) const MIN_HEIGHT_DIP: f32 = 140.0;
pub(super) const RESIZE_EDGE_HIT_DIP: f32 = 6.0;
pub(super) const RESIZE_CORNER_HIT_DIP: f32 = 12.0;
pub(super) const DEFAULT_MARGIN_DIP: f32 = 24.0;
pub(in crate::native) const EDGE_SNAP_THRESHOLD_DIP: f32 = 16.0;
#[allow(dead_code)]
pub(in crate::native) const PEER_CARD_GAP_DIP: f32 = 12.0;
pub(super) const HEADER_HEIGHT_DIP: f32 = 72.0;
pub(super) const MIN_LYRICS_HEIGHT_DIP: f32 = 40.0;
pub(super) const CONTROL_BAR_HEIGHT_DIP: f32 = 36.0;
pub(super) const COVER_SIDE_COMPACT_DIP: f32 = 112.0;
pub(super) const COVER_SIDE_LYRICS_DIP: f32 = 64.0;
pub(in crate::native) const CONTROL_COUNT: usize = 4;
pub(in crate::native) const QUICK_ACTION_MAX_COUNT: usize = 6;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct SnappedEdges {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

impl SnappedEdges {
    pub(in crate::native) const fn any(self) -> bool {
        self.left || self.top || self.right || self.bottom
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub(in crate::native) enum ControlSlot {
    Previous = 0,
    PlayPause = 1,
    Next = 2,
    AppVolume = 3,
}

impl ControlSlot {
    pub(super) const ALL: [Self; CONTROL_COUNT] =
        [Self::Previous, Self::PlayPause, Self::Next, Self::AppVolume];
}

/// 桌面媒体卡交互控件统一标识（涵盖右上角快捷栏、底部媒体操作栏、封面与歌词行）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(in crate::native) enum CardControlId {
    Quick(QuickSlot),
    Media(ControlSlot),
    Cover,
    LyricLine(usize),
}

/// 桌面媒体卡分区滚轮归属区域。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum CardWheelZone {
    Lyrics,
    Volume,
    None,
}

/// 桌面媒体卡 8 向缩放热区（边缘 6 DIP，角落 12 DIP）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native) enum ResizeEdge {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// 桌面媒体卡顶部右上角极简快捷操作槽位（仅悬停或编辑态可见）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::native) enum QuickSlot {
    Pin,
    ToggleLyrics,
    ToggleAmbientGlow,
    CycleTheme,
    CycleBackdrop,
    ResetSize,
}

impl QuickSlot {
    pub(in crate::native) const ALL: [Self; QUICK_ACTION_MAX_COUNT] = [
        Self::Pin,
        Self::ToggleLyrics,
        Self::ToggleAmbientGlow,
        Self::CycleTheme,
        Self::CycleBackdrop,
        Self::ResetSize,
    ];

    pub(in crate::native) const fn index(self) -> usize {
        match self {
            Self::Pin => 0,
            Self::ToggleLyrics => 1,
            Self::ToggleAmbientGlow => 2,
            Self::CycleTheme => 3,
            Self::CycleBackdrop => 4,
            Self::ResetSize => 5,
        }
    }

    pub(in crate::native) const fn icon(self) -> IconId {
        match self {
            Self::Pin => IconId::Pin,
            Self::ToggleLyrics => IconId::Lyrics,
            Self::ToggleAmbientGlow => IconId::Palette,
            Self::CycleTheme => IconId::Palette,
            Self::CycleBackdrop => IconId::Layers,
            Self::ResetSize => IconId::Refresh,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native) struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl From<windows::Win32::Foundation::RECT> for PixelRect {
    fn from(r: windows::Win32::Foundation::RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

impl From<PixelRect> for windows::Win32::Foundation::RECT {
    fn from(r: PixelRect) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) struct CardLayout {
    pub outer: DipRect,
    pub content: DipRect,
    pub outer_radius_dip: f32,
    pub cover_rect: DipRect,
    pub cover_radius_dip: f32,
    pub text_rect: DipRect,
    pub divider_y: Option<f32>,
    pub lyrics_rect: Option<DipRect>,
    pub progress_row_rect: DipRect,
    pub progress_track_rect: DipRect,
    pub progress_hit_rect: DipRect,
    pub progress_left_time_rect: DipRect,
    pub progress_right_time_rect: DipRect,
    pub control_bar_rect: DipRect,
    pub mini_spectrum_rect: Option<DipRect>,
    pub control_rects: [DipRect; CONTROL_COUNT],
    pub button_radius_dip: f32,
    pub icon_size_dip: f32,
    pub title_size_dip: f32,
    pub artist_size_dip: f32,
}

/// 以原点 `(0, 0)` 计算桌面媒体卡布局；全部间距与圆角严格取自 `af_skin::Skin`。
pub(super) fn compute_layout(size_dip: [f32; 2], show_lyrics: bool, skin: &Skin) -> CardLayout {
    compute_layout_at_with_cover([0.0, 0.0], size_dip, show_lyrics, skin, None)
}

/// 以原点 `(0, 0)` 结合封面原始尺寸计算桌面媒体卡自适应布局。
pub(super) fn compute_layout_with_cover(
    size_dip: [f32; 2],
    show_lyrics: bool,
    skin: &Skin,
    cover_size: Option<[u32; 2]>,
) -> CardLayout {
    compute_layout_at_with_cover([0.0, 0.0], size_dip, show_lyrics, skin, cover_size)
}

/// 在指定逻辑坐标原点计算桌面媒体卡布局（供离屏导出与实机窗口共用同一份几何）。
pub(in crate::native) fn compute_layout_at(
    origin_dip: [f32; 2],
    size_dip: [f32; 2],
    show_lyrics: bool,
    skin: &Skin,
) -> CardLayout {
    compute_layout_at_with_cover(origin_dip, size_dip, show_lyrics, skin, None)
}

/// 在指定逻辑坐标原点结合封面原始尺寸计算桌面媒体卡自适应布局。
pub(in crate::native) fn compute_layout_at_with_cover(
    origin_dip: [f32; 2],
    size_dip: [f32; 2],
    show_lyrics: bool,
    skin: &Skin,
    cover_size: Option<[u32; 2]>,
) -> CardLayout {
    let outer = DipRect::new(
        origin_dip[0],
        origin_dip[1],
        size_dip[0].max(0.0),
        size_dip[1].max(0.0),
    );
    let outer_radius_dip = skin.radius.card_dip;
    let button_radius_dip = skin.radius.md_dip;
    // 同心圆角约束：封面圆角不超过外框圆角，统一收敛至 6 DIP。
    let cover_radius_dip = skin.radius.md_dip.min(outer_radius_dip);

    let sf = SurfaceFrame::new(outer)
        .corner_radius(outer_radius_dip)
        .padding(skin.spacing.lg_dip)
        .layout(skin);
    let content = sf.content;

    let (control_rects, control_bar_h, mini_spectrum_rect) = compute_control_bar(content, skin);
    let control_bar_y = (content.y + content.h - control_bar_h).round();
    let control_bar_rect = DipRect::new(content.x, control_bar_y, content.w, control_bar_h);
    let (
        progress_row_rect,
        progress_track_rect,
        progress_hit_rect,
        progress_left_time_rect,
        progress_right_time_rect,
    ) = compute_progress_row(content, control_bar_y, skin);
    let body_h = (progress_row_rect.y - 2.0 - content.y).max(40.0);
    let icon_size_dip = skin.controls.button_icon_dip();

    let (cover_rect, text_rect, divider_y, lyrics_rect, title_size_dip, artist_size_dip) =
        if show_lyrics {
            let raw_title_size = (skin.typography.card_title_dip + 1.0).clamp(11.0, 28.0);
            let raw_artist_size = (skin.typography.card_body_dip - 0.5).clamp(9.0, 22.0);
            // 按实际字号（含 130% 大字号缩放与可选状态副行）动态扩展头部高度，并反向 Fit-to-Box 收敛字号防止歌手行被裁切。
            let text_needed_h = TrackText::new(DipRect::new(0.0, 0.0, 0.0, 0.0), "T", "A")
                .caption(Some("C"))
                .title_size(raw_title_size)
                .artist_size(raw_artist_size)
                .preferred_height_dip(skin);
            let min_header_h = HEADER_HEIGHT_DIP.max(text_needed_h + skin.spacing.xs_dip);
            let chrome_gap = skin.spacing.sm_dip + 1.0 + skin.spacing.sm_dip + skin.spacing.xs_dip;
            let max_header_h = (body_h - chrome_gap - MIN_LYRICS_HEIGHT_DIP)
                .max(body_h * 0.35)
                .min((body_h - chrome_gap).max(0.0))
                .min(body_h * 0.48);
            let header_h = min_header_h.min(max_header_h).round();

            let cover_max_h = header_h.min(COVER_SIDE_LYRICS_DIP);
            let cover_max_w = (cover_max_h * 1.48).min((content.w * 0.36).max(cover_max_h));
            let [cover_w, cover_h] = af_widgets::adaptive_cover_size(
                cover_size,
                cover_max_w,
                cover_max_h,
                af_widgets::CoverAdaptivePolicy::DesktopCard,
            );
            let cover_y = (content.y + ((header_h - cover_h) * 0.5).max(0.0)).round();
            let cover_rect = DipRect::new(content.x, cover_y, cover_w, cover_h);

            let text_x = cover_rect.x + cover_rect.w + skin.spacing.md_dip;
            let text_w = (content.x + content.w - text_x).max(0.0);
            let text_rect = DipRect::new(text_x, content.y, text_w, header_h);
            let fitted = TrackText::new(text_rect, "T", "A")
                .title_size(raw_title_size)
                .artist_size(raw_artist_size)
                .layout(skin);
            let title_size = fitted.title_size_dip;
            let artist_size = fitted.artist_size_dip;

            let div_y = (content.y + header_h + skin.spacing.sm_dip).round();
            let lyrics_top = div_y + 1.0 + skin.spacing.sm_dip;
            let lyrics_bottom = content.y + body_h - skin.spacing.xs_dip;
            let lyrics_h = (lyrics_bottom - lyrics_top).max(0.0);
            let lyrics_rect = DipRect::new(content.x, lyrics_top, content.w.max(40.0), lyrics_h);
            (
                cover_rect,
                text_rect,
                Some(div_y),
                Some(lyrics_rect),
                title_size,
                artist_size,
            )
        } else {
            let cover_max_h = COVER_SIDE_COMPACT_DIP
                .min(body_h)
                .min((content.w * 0.42).max(48.0));
            let cover_max_w = (cover_max_h * 1.48).min((content.w * 0.46).max(cover_max_h));
            let [cover_w, cover_h] = af_widgets::adaptive_cover_size(
                cover_size,
                cover_max_w,
                cover_max_h,
                af_widgets::CoverAdaptivePolicy::DesktopCard,
            );
            let cover_y = (content.y + ((body_h - cover_h) * 0.5).max(0.0)).round();
            let cover_rect = DipRect::new(content.x, cover_y, cover_w, cover_h);

            let text_x = cover_rect.x + cover_rect.w + skin.spacing.lg_dip;
            let text_w = (content.x + content.w - text_x).max(0.0);
            let text_rect = DipRect::new(text_x, content.y, text_w, body_h);

            let raw_title_size = (skin.typography.card_title_dip + 4.0).clamp(12.0, 30.0);
            let raw_artist_size = (skin.typography.card_body_dip + 0.5).clamp(9.5, 24.0);
            let fitted = TrackText::new(text_rect, "T", "A")
                .title_size(raw_title_size)
                .artist_size(raw_artist_size)
                .layout(skin);
            (
                cover_rect,
                text_rect,
                None,
                None,
                fitted.title_size_dip,
                fitted.artist_size_dip,
            )
        };

    CardLayout {
        outer,
        content,
        outer_radius_dip,
        cover_rect,
        cover_radius_dip,
        text_rect,
        divider_y,
        lyrics_rect,
        progress_row_rect,
        progress_track_rect,
        progress_hit_rect,
        progress_left_time_rect,
        progress_right_time_rect,
        control_bar_rect,
        mini_spectrum_rect,
        control_rects,
        button_radius_dip,
        icon_size_dip,
        title_size_dip,
        artist_size_dip,
    }
}

fn compute_progress_row(
    content: DipRect,
    control_bar_y: f32,
    skin: &Skin,
) -> (DipRect, DipRect, DipRect, DipRect, DipRect) {
    let time_font_dip = skin.typography.caption_dip.clamp(9.5, 16.0);
    let row_h = (time_font_dip * 1.35).clamp(16.0, 20.0).round();
    let row_y = (control_bar_y - 2.0 - row_h).max(content.y).round();
    let row_rect = DipRect::new(content.x, row_y, content.w.max(0.0), row_h);
    let time_gap = skin.spacing.xs_dip.max(4.0);
    let max_time_w = ((content.w - 72.0) * 0.5).max(0.0);
    let time_w = (time_font_dip * 3.45)
        .clamp(36.0, 56.0)
        .round()
        .min(max_time_w);
    let left_rect = DipRect::new(content.x, row_y, time_w, row_h);
    let right_rect = DipRect::new(
        (content.x + content.w - time_w).max(content.x),
        row_y,
        time_w,
        row_h,
    );
    let track_x = left_rect.x + left_rect.w + time_gap;
    let track_w = (right_rect.x - time_gap - track_x).max(0.0);
    let track_rect = DipRect::new(track_x, row_y, track_w, row_h);
    let hit_pad_y = 2.0_f32;
    let hit_rect = DipRect::new(
        (track_x - 4.0).max(content.x),
        row_y - hit_pad_y,
        (track_w + 8.0).min(content.w.max(0.0)),
        row_h + hit_pad_y * 2.0,
    );
    (row_rect, track_rect, hit_rect, left_rect, right_rect)
}

fn compute_control_bar(
    content: DipRect,
    skin: &Skin,
) -> ([DipRect; CONTROL_COUNT], f32, Option<DipRect>) {
    let gap = skin.spacing.sm_dip.max(0.0);
    let base = skin
        .controls
        .toolbar_button_dip
        .max(skin.controls.tool_button_hit_dip())
        .round();
    let play_w = (base + skin.spacing.sm_dip).round();
    let widths = [base, play_w, base, base];
    let bar_h = CONTROL_BAR_HEIGHT_DIP.max(base);
    let total_w: f32 = widths.iter().sum::<f32>() + gap * (CONTROL_COUNT as f32 - 1.0);
    let mut x = (content.x + (content.w - total_w) * 0.5).round();
    let y = (content.y + content.h - bar_h * 0.5 - base * 0.5).round();
    let mut rects = [DipRect::new(0.0, 0.0, 0.0, 0.0); CONTROL_COUNT];
    for (i, w) in widths.into_iter().enumerate() {
        rects[i] = DipRect::new(x, y, w, base);
        x += w + gap;
    }
    let right_start = rects[CONTROL_COUNT - 1].x + rects[CONTROL_COUNT - 1].w + skin.spacing.md_dip;
    let avail_w = (content.x + content.w) - right_start;
    let mini_spectrum_rect = (avail_w >= 32.0).then(|| {
        let spec_w = avail_w.min(76.0).round();
        let spec_h = (base * 0.62)
            .clamp(16.0, 22.0)
            .min((bar_h - 4.0).max(0.0))
            .round();
        let spec_x = (content.x + content.w - spec_w).round();
        let spec_y = (content.y + content.h - bar_h * 0.5 - spec_h * 0.5).round();
        DipRect::new(spec_x, spec_y, spec_w, spec_h)
    });
    (rects, bar_h, mini_spectrum_rect)
}

/// 根据命中区域决定滚轮归属：歌词区滚动浏览歌词；封面/进度条/控制栏区顺手调节媒体音量。
pub(in crate::native) fn resolve_wheel_zone(
    layout: &CardLayout,
    show_lyrics: bool,
    has_lyrics: bool,
    point_dip: [f32; 2],
) -> CardWheelZone {
    let contains = |r: DipRect| {
        let [px, py] = point_dip;
        r.w > 0.0
            && r.h > 0.0
            && px.is_finite()
            && py.is_finite()
            && px >= r.x
            && px <= r.x + r.w
            && py >= r.y
            && py <= r.y + r.h
    };
    if show_lyrics && has_lyrics && layout.lyrics_rect.is_some_and(contains) {
        CardWheelZone::Lyrics
    } else if contains(layout.cover_rect)
        || contains(layout.progress_row_rect)
        || contains(layout.control_bar_rect)
    {
        CardWheelZone::Volume
    } else {
        CardWheelZone::None
    }
}

pub(super) fn hit_control(
    rects: &[DipRect; CONTROL_COUNT],
    point_dip: [f32; 2],
) -> Option<ControlSlot> {
    ControlSlot::ALL
        .into_iter()
        .find(|&slot| IconButton::hit_test(rects[slot as usize], point_dip))
}

pub(super) fn hit_cover(cover_rect: DipRect, point_dip: [f32; 2]) -> bool {
    IconButton::hit_test(cover_rect, point_dip)
}

/// 命中 8 向缩放边缘/角落热区（角落 12 DIP 优先于边缘 6 DIP）。
pub(in crate::native) fn hit_resize_edge(
    size_dip: [f32; 2],
    point_dip: [f32; 2],
) -> Option<ResizeEdge> {
    let [w, h] = size_dip;
    let [px, py] = point_dip;
    if !w.is_finite()
        || !h.is_finite()
        || !px.is_finite()
        || !py.is_finite()
        || w <= 0.0
        || h <= 0.0
        || px < 0.0
        || py < 0.0
        || px > w
        || py > h
    {
        return None;
    }
    let corner_x = RESIZE_CORNER_HIT_DIP.min(w * 0.5);
    let corner_y = RESIZE_CORNER_HIT_DIP.min(h * 0.5);
    let edge_x = RESIZE_EDGE_HIT_DIP.min(corner_x);
    let edge_y = RESIZE_EDGE_HIT_DIP.min(corner_y);

    let in_left_corner = px <= corner_x;
    let in_right_corner = px >= w - corner_x;
    let in_top_corner = py <= corner_y;
    let in_bottom_corner = py >= h - corner_y;

    if in_left_corner && in_top_corner {
        return Some(ResizeEdge::TopLeft);
    }
    if in_right_corner && in_top_corner {
        return Some(ResizeEdge::TopRight);
    }
    if in_left_corner && in_bottom_corner {
        return Some(ResizeEdge::BottomLeft);
    }
    if in_right_corner && in_bottom_corner {
        return Some(ResizeEdge::BottomRight);
    }

    if px <= edge_x {
        Some(ResizeEdge::Left)
    } else if px >= w - edge_x {
        Some(ResizeEdge::Right)
    } else if py <= edge_y {
        Some(ResizeEdge::Top)
    } else if py >= h - edge_y {
        Some(ResizeEdge::Bottom)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) struct ResizeSizeBoundsDip {
    pub min_width_dip: f32,
    pub min_height_dip: f32,
    pub max_width_dip: Option<f32>,
    pub max_height_dip: Option<f32>,
}

pub(in crate::native) const MEDIA_CARD_RESIZE_BOUNDS: ResizeSizeBoundsDip = ResizeSizeBoundsDip {
    min_width_dip: MIN_WIDTH_DIP,
    min_height_dip: MIN_HEIGHT_DIP,
    max_width_dip: None,
    max_height_dip: None,
};

#[derive(Clone, Copy)]
struct EdgeSnap {
    pos: i32,
    dist: u32,
    is_work_area: bool,
}

#[allow(clippy::too_many_arguments)]
fn consider_edge_snap(
    best: &mut Option<EdgeSnap>,
    raw: i32,
    target: i32,
    min_allowed: i32,
    max_allowed: i32,
    threshold: u32,
    is_work_area: bool,
) {
    if target < min_allowed || target > max_allowed {
        return;
    }
    let dist = raw.abs_diff(target);
    if dist > threshold {
        return;
    }
    let replace = match *best {
        None => true,
        Some(prev) => dist < prev.dist || (dist == prev.dist && is_work_area && !prev.is_work_area),
    };
    if replace {
        *best = Some(EdgeSnap {
            pos: target,
            dist,
            is_work_area,
        });
    }
}

/// 根据 8 向拖拽增量与多卡/工作区磁吸计算新的物理像素矩形：
/// - `threshold_px <= 0` 时禁用吸附（支持按住 Alt 临时自由缩放）；
/// - 在接受吸附候选前严格校验 `bounds` 与工作区范围，避免后置夹取推开吸附边或翻转宽高；
/// - 覆盖工作区四边（平距优先）、peer 四边对齐，以及近距 peer 的 `peer_gap_px` 留白与 `0px` 紧贴；
/// - 所有命中吸附的移动边（含工作区边与 peer 目标）均写入 `SnappedEdges` 同步触发发光反馈。
#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn apply_resize_rect_with_peers(
    start: PixelRect,
    edge: ResizeEdge,
    dx_px: i32,
    dy_px: i32,
    work_area: PixelRect,
    peers: &[PixelRect],
    dpi: u32,
    threshold_px: i32,
    peer_gap_px: i32,
    bounds: ResizeSizeBoundsDip,
) -> (PixelRect, SnappedEdges) {
    let scale = dpi.max(96) as f32 / 96.0;
    let work_w = work_area.right.saturating_sub(work_area.left).max(1);
    let work_h = work_area.bottom.saturating_sub(work_area.top).max(1);
    let min_w = ((bounds.min_width_dip * scale).round() as i32)
        .max(1)
        .min(work_w);
    let max_w = bounds.max_width_dip.map_or(work_w, |m| {
        ((m * scale).round() as i32).max(min_w).min(work_w)
    });
    let min_h = ((bounds.min_height_dip * scale).round() as i32)
        .max(1)
        .min(work_h);
    let max_h = bounds.max_height_dip.map_or(work_h, |m| {
        ((m * scale).round() as i32).max(min_h).min(work_h)
    });

    let (raw_left, raw_right, x_range) = match edge {
        ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft => {
            let min_anchor_right = work_area.left.saturating_add(min_w).min(work_area.right);
            let right = start.right.clamp(min_anchor_right, work_area.right);
            let min_left = work_area.left.max(right.saturating_sub(max_w));
            let max_left = right.saturating_sub(min_w).max(min_left);
            let left = start.left.saturating_add(dx_px).clamp(min_left, max_left);
            (left, right, Some((min_left, max_left)))
        }
        ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight => {
            let max_anchor_left = work_area.right.saturating_sub(min_w).max(work_area.left);
            let left = start.left.clamp(work_area.left, max_anchor_left);
            let min_right = left.saturating_add(min_w).min(work_area.right);
            let max_right = work_area
                .right
                .min(left.saturating_add(max_w))
                .max(min_right);
            let right = start
                .right
                .saturating_add(dx_px)
                .clamp(min_right, max_right);
            (left, right, Some((min_right, max_right)))
        }
        ResizeEdge::Top | ResizeEdge::Bottom => {
            let w = start.right.saturating_sub(start.left).clamp(min_w, max_w);
            let left = start.left.clamp(
                work_area.left,
                work_area.right.saturating_sub(w).max(work_area.left),
            );
            (left, left.saturating_add(w), None)
        }
    };

    let (raw_top, raw_bottom, y_range) = match edge {
        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight => {
            let min_anchor_bottom = work_area.top.saturating_add(min_h).min(work_area.bottom);
            let bottom = start.bottom.clamp(min_anchor_bottom, work_area.bottom);
            let min_top = work_area.top.max(bottom.saturating_sub(max_h));
            let max_top = bottom.saturating_sub(min_h).max(min_top);
            let top = start.top.saturating_add(dy_px).clamp(min_top, max_top);
            (top, bottom, Some((min_top, max_top)))
        }
        ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight => {
            let max_anchor_top = work_area.bottom.saturating_sub(min_h).max(work_area.top);
            let top = start.top.clamp(work_area.top, max_anchor_top);
            let min_bottom = top.saturating_add(min_h).min(work_area.bottom);
            let max_bottom = work_area
                .bottom
                .min(top.saturating_add(max_h))
                .max(min_bottom);
            let bottom = start
                .bottom
                .saturating_add(dy_px)
                .clamp(min_bottom, max_bottom);
            (top, bottom, Some((min_bottom, max_bottom)))
        }
        ResizeEdge::Left | ResizeEdge::Right => {
            let h = start.bottom.saturating_sub(start.top).clamp(min_h, max_h);
            let top = start.top.clamp(
                work_area.top,
                work_area.bottom.saturating_sub(h).max(work_area.top),
            );
            (top, top.saturating_add(h), None)
        }
    };

    let mut final_left = raw_left;
    let mut final_right = raw_right;
    let mut final_top = raw_top;
    let mut final_bottom = raw_bottom;
    let mut snapped = SnappedEdges::default();

    if threshold_px > 0 {
        let threshold = threshold_px as u32;
        let gap = peer_gap_px.max(0);
        let adjacency_limit = i64::from(gap) + i64::from(threshold_px);

        if let Some((min_x, max_x)) = x_range {
            let moving_left = matches!(
                edge,
                ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft
            );
            let raw_x = if moving_left { raw_left } else { raw_right };
            let mut best_x = None;
            let work_x = if moving_left {
                work_area.left
            } else {
                work_area.right
            };
            consider_edge_snap(&mut best_x, raw_x, work_x, min_x, max_x, threshold, true);

            for &peer in peers {
                if peer.right.saturating_sub(peer.left) <= 0
                    || peer.bottom.saturating_sub(peer.top) <= 0
                {
                    continue;
                }
                let vertical_gap = i64::from(raw_top).max(i64::from(peer.top))
                    - i64::from(raw_bottom).min(i64::from(peer.bottom));
                if moving_left {
                    consider_edge_snap(
                        &mut best_x,
                        raw_x,
                        peer.left,
                        min_x,
                        max_x,
                        threshold,
                        false,
                    );
                    if vertical_gap <= adjacency_limit {
                        consider_edge_snap(
                            &mut best_x,
                            raw_x,
                            peer.right.saturating_add(gap),
                            min_x,
                            max_x,
                            threshold,
                            false,
                        );
                        consider_edge_snap(
                            &mut best_x,
                            raw_x,
                            peer.right,
                            min_x,
                            max_x,
                            threshold,
                            false,
                        );
                    }
                } else {
                    consider_edge_snap(
                        &mut best_x,
                        raw_x,
                        peer.right,
                        min_x,
                        max_x,
                        threshold,
                        false,
                    );
                    if vertical_gap <= adjacency_limit {
                        consider_edge_snap(
                            &mut best_x,
                            raw_x,
                            peer.left.saturating_sub(gap),
                            min_x,
                            max_x,
                            threshold,
                            false,
                        );
                        consider_edge_snap(
                            &mut best_x,
                            raw_x,
                            peer.left,
                            min_x,
                            max_x,
                            threshold,
                            false,
                        );
                    }
                }
            }

            if let Some(snap) = best_x {
                if moving_left {
                    final_left = snap.pos;
                    snapped.left = true;
                } else {
                    final_right = snap.pos;
                    snapped.right = true;
                }
            }
        }

        if let Some((min_y, max_y)) = y_range {
            let moving_top = matches!(
                edge,
                ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight
            );
            let raw_y = if moving_top { raw_top } else { raw_bottom };
            let mut best_y = None;
            let work_y = if moving_top {
                work_area.top
            } else {
                work_area.bottom
            };
            consider_edge_snap(&mut best_y, raw_y, work_y, min_y, max_y, threshold, true);

            for &peer in peers {
                if peer.right.saturating_sub(peer.left) <= 0
                    || peer.bottom.saturating_sub(peer.top) <= 0
                {
                    continue;
                }
                let horizontal_gap = i64::from(final_left).max(i64::from(peer.left))
                    - i64::from(final_right).min(i64::from(peer.right));
                if moving_top {
                    consider_edge_snap(
                        &mut best_y,
                        raw_y,
                        peer.top,
                        min_y,
                        max_y,
                        threshold,
                        false,
                    );
                    if horizontal_gap <= adjacency_limit {
                        consider_edge_snap(
                            &mut best_y,
                            raw_y,
                            peer.bottom.saturating_add(gap),
                            min_y,
                            max_y,
                            threshold,
                            false,
                        );
                        consider_edge_snap(
                            &mut best_y,
                            raw_y,
                            peer.bottom,
                            min_y,
                            max_y,
                            threshold,
                            false,
                        );
                    }
                } else {
                    consider_edge_snap(
                        &mut best_y,
                        raw_y,
                        peer.bottom,
                        min_y,
                        max_y,
                        threshold,
                        false,
                    );
                    if horizontal_gap <= adjacency_limit {
                        consider_edge_snap(
                            &mut best_y,
                            raw_y,
                            peer.top.saturating_sub(gap),
                            min_y,
                            max_y,
                            threshold,
                            false,
                        );
                        consider_edge_snap(
                            &mut best_y,
                            raw_y,
                            peer.top,
                            min_y,
                            max_y,
                            threshold,
                            false,
                        );
                    }
                }
            }

            if let Some(snap) = best_y {
                if moving_top {
                    final_top = snap.pos;
                    snapped.top = true;
                } else {
                    final_bottom = snap.pos;
                    snapped.bottom = true;
                }
            }
        }
    }

    (
        PixelRect {
            left: final_left,
            top: final_top,
            right: final_right,
            bottom: final_bottom,
        },
        snapped,
    )
}

/// 根据 8 向拖拽增量计算新的物理像素矩形：严格遵守最小尺寸与工作区夹取，反向拖动不会翻转宽高。
#[cfg(test)]
pub(in crate::native) fn apply_resize_rect(
    start: PixelRect,
    edge: ResizeEdge,
    dx_px: i32,
    dy_px: i32,
    work_area: PixelRect,
    dpi: u32,
) -> PixelRect {
    apply_resize_rect_with_peers(
        start,
        edge,
        dx_px,
        dy_px,
        work_area,
        &[],
        dpi,
        0,
        0,
        MEDIA_CARD_RESIZE_BOUNDS,
    )
    .0
}

/// 计算顶部右上角极简快捷操作条按钮布局（避开 12 DIP 角落与 6 DIP 顶边缩放热区）。
pub(in crate::native) fn quick_action_rects(
    outer: DipRect,
    edit_mode: bool,
    skin: &Skin,
) -> Vec<(QuickSlot, DipRect)> {
    const HOVER_SLOTS: &[QuickSlot] = &[
        QuickSlot::ToggleAmbientGlow,
        QuickSlot::ToggleLyrics,
        QuickSlot::Pin,
    ];
    const EDIT_SLOTS: &[QuickSlot] = &[
        QuickSlot::CycleTheme,
        QuickSlot::CycleBackdrop,
        QuickSlot::ResetSize,
        QuickSlot::ToggleLyrics,
        QuickSlot::Pin,
    ];
    let slots = if edit_mode { EDIT_SLOTS } else { HOVER_SLOTS };
    let btn = skin.controls.tool_button_hit_dip();
    let gap = skin.spacing.xs_dip.max(4.0);
    let right_inset = skin.spacing.lg_dip.max(RESIZE_CORNER_HIT_DIP + 2.0);
    let top_inset = skin.spacing.sm_dip.max(RESIZE_EDGE_HIT_DIP + 2.0);
    let max_right = outer.x + outer.w - right_inset;
    let min_left = outer.x + right_inset;
    let total_w = btn * slots.len() as f32 + gap * slots.len().saturating_sub(1) as f32;
    if max_right <= min_left || outer.h < top_inset + btn {
        return Vec::new();
    }
    let mut x = (max_right - total_w).max(min_left).round();
    let y = (outer.y + top_inset).round();
    let mut out = Vec::with_capacity(slots.len());
    for &slot in slots {
        if x + btn > max_right + 0.5 {
            break;
        }
        out.push((slot, DipRect::new(x, y, btn, btn)));
        x += btn + gap;
    }
    out
}

pub(in crate::native) fn hit_quick_action(
    rects: &[(QuickSlot, DipRect)],
    point_dip: [f32; 2],
) -> Option<QuickSlot> {
    rects
        .iter()
        .find_map(|&(slot, rect)| IconButton::hit_test(rect, point_dip).then_some(slot))
}

/// 构建右上角快捷操作栏的统一交互契约与双级悬停提示。
pub(in crate::native) fn build_quick_action_controls(
    rects: &[(QuickSlot, DipRect)],
    pinned: bool,
    show_lyrics: bool,
    ambient_glow: bool,
    has_theme_override: bool,
    has_backdrop_override: bool,
) -> Vec<ActionControl<CardControlId>> {
    rects
        .iter()
        .map(|&(slot, rect)| match slot {
            QuickSlot::Pin => ActionControl::new(
                CardControlId::Quick(slot),
                rect,
                IconId::Pin,
                HoverTip::toggle(pinned, "取消置顶", "置顶卡片", "单击切换窗口置顶"),
                GestureBinding::click_only(),
            )
            .active(pinned),
            QuickSlot::ToggleLyrics => ActionControl::new(
                CardControlId::Quick(slot),
                rect,
                IconId::Lyrics,
                HoverTip::toggle(show_lyrics, "折叠歌词", "展开歌词", "单击展开或收起歌词"),
                GestureBinding::click_only(),
            )
            .active(show_lyrics),
            QuickSlot::ToggleAmbientGlow => ActionControl::new(
                CardControlId::Quick(slot),
                rect,
                IconId::Palette,
                HoverTip::toggle(
                    ambient_glow,
                    "关闭流光底纹",
                    "开启流光底纹",
                    "单击切换柔和封面流光底纹",
                ),
                GestureBinding::click_only(),
            )
            .active(ambient_glow),
            QuickSlot::CycleTheme => ActionControl::new(
                CardControlId::Quick(slot),
                rect,
                IconId::Palette,
                HoverTip::new("切换主题", "单击循环切换卡片主题"),
                GestureBinding::click_only(),
            )
            .active(has_theme_override),
            QuickSlot::CycleBackdrop => ActionControl::new(
                CardControlId::Quick(slot),
                rect,
                IconId::Layers,
                HoverTip::new("切换材质", "单击循环切换磨砂与纯色"),
                GestureBinding::click_only(),
            )
            .active(has_backdrop_override),
            QuickSlot::ResetSize => ActionControl::new(
                CardControlId::Quick(slot),
                rect,
                IconId::Refresh,
                HoverTip::new("重置尺寸", "单击恢复卡片默认大小"),
                GestureBinding::click_only(),
            ),
        })
        .collect()
}

/// 构建底部媒体操作栏的统一交互契约与双级悬停提示（无重复歌词开关）。
pub(in crate::native) fn build_media_action_controls(
    rects: &[DipRect; CONTROL_COUNT],
    is_playing: bool,
    can_prev: bool,
    can_play: bool,
    can_next: bool,
    volume_label: impl Into<Cow<'static, str>>,
) -> Vec<ActionControl<CardControlId>> {
    let play_icon = if is_playing {
        IconId::Pause
    } else {
        IconId::Play
    };
    vec![
        ActionControl::new(
            CardControlId::Media(ControlSlot::Previous),
            rects[ControlSlot::Previous as usize],
            IconId::Previous,
            HoverTip::new("上一首", "单击切换上一首"),
            GestureBinding::click_only(),
        )
        .disabled(!can_prev),
        ActionControl::new(
            CardControlId::Media(ControlSlot::PlayPause),
            rects[ControlSlot::PlayPause as usize],
            play_icon,
            HoverTip::toggle(is_playing, "暂停", "播放", "单击播放或暂停"),
            GestureBinding::click_only(),
        )
        .disabled(!can_play),
        ActionControl::new(
            CardControlId::Media(ControlSlot::Next),
            rects[ControlSlot::Next as usize],
            IconId::Next,
            HoverTip::new("下一首", "单击切换下一首"),
            GestureBinding::click_only(),
        )
        .disabled(!can_next),
        ActionControl::new(
            CardControlId::Media(ControlSlot::AppVolume),
            rects[ControlSlot::AppVolume as usize],
            IconId::AppVolume,
            HoverTip::new(volume_label, "滚轮调节音量 · 单击打开音频控制"),
            GestureBinding::click_and_wheel(),
        ),
    ]
}

/// 将窗口矩形夹取到显示器工作区边界内；超出工作区尺寸时收缩并对齐左上角。
pub(in crate::native) fn clamp_rect_to_work_area(
    rect: PixelRect,
    work_area: PixelRect,
) -> PixelRect {
    let work_w = work_area.right.saturating_sub(work_area.left).max(0);
    let work_h = work_area.bottom.saturating_sub(work_area.top).max(0);
    let w = rect.right.saturating_sub(rect.left).clamp(0, work_w);
    let h = rect.bottom.saturating_sub(rect.top).clamp(0, work_h);
    let max_left = work_area.right.saturating_sub(w).max(work_area.left);
    let max_top = work_area.bottom.saturating_sub(h).max(work_area.top);
    let left = rect.left.clamp(work_area.left, max_left);
    let top = rect.top.clamp(work_area.top, max_top);
    PixelRect {
        left,
        top,
        right: left.saturating_add(w),
        bottom: top.saturating_add(h),
    }
}

/// 跨屏拖动专用的无硬夹取磁吸：仅对距工作区边缘 `<= threshold_px` 的边轻吸附并回报吸附边，
/// 超出阈值时不执行夹取，保证卡片可平滑跨过不同 DPI 显示器接缝。
#[cfg(test)]
pub(in crate::native) fn snap_drag_rect_on_monitor(
    rect: PixelRect,
    work_area: PixelRect,
    threshold_px: i32,
) -> (PixelRect, SnappedEdges) {
    if threshold_px <= 0 {
        return (rect, SnappedEdges::default());
    }
    let threshold = threshold_px as u32;
    let w = rect.right.saturating_sub(rect.left);
    let h = rect.bottom.saturating_sub(rect.top);
    let mut snapped = SnappedEdges::default();

    let dist_left = rect.left.abs_diff(work_area.left);
    let dist_right = rect.right.abs_diff(work_area.right);
    let left = if dist_left <= threshold && dist_left <= dist_right {
        snapped.left = true;
        work_area.left
    } else if dist_right <= threshold {
        snapped.right = true;
        work_area.right.saturating_sub(w)
    } else {
        rect.left
    };

    let dist_top = rect.top.abs_diff(work_area.top);
    let dist_bottom = rect.bottom.abs_diff(work_area.bottom);
    let top = if dist_top <= threshold && dist_top <= dist_bottom {
        snapped.top = true;
        work_area.top
    } else if dist_bottom <= threshold {
        snapped.bottom = true;
        work_area.bottom.saturating_sub(h)
    } else {
        rect.top
    };

    (
        PixelRect {
            left,
            top,
            right: left.saturating_add(w),
            bottom: top.saturating_add(h),
        },
        snapped,
    )
}

#[derive(Clone, Copy)]
struct AxisSnap {
    pos: i32,
    dist: u32,
    is_work_area: bool,
    hit_start: bool,
    hit_end: bool,
}

impl AxisSnap {
    fn consider(
        best: &mut Option<Self>,
        current: i32,
        target: i32,
        threshold: u32,
        is_work_area: bool,
        edges: (bool, bool),
    ) {
        let dist = current.abs_diff(target);
        if dist > threshold {
            return;
        }
        let replace = match *best {
            None => true,
            Some(prev) => {
                dist < prev.dist || (dist == prev.dist && is_work_area && !prev.is_work_area)
            }
        };
        if replace {
            *best = Some(Self {
                pos: target,
                dist,
                is_work_area,
                hit_start: edges.0,
                hit_end: edges.1,
            });
        }
    }
}

/// 跨屏拖动的多卡片协同磁吸（无硬夹取）：
/// - `threshold_px <= 0` 时直接原样返回（支持按住 Alt 临时禁用吸附）；
/// - 独立计算 X/Y 轴最优吸附位移，候选须满足距目标 `<= threshold_px`，严格取最小距离，平距优先工作区边缘；
/// - 覆盖工作区四边、peer 边缘对齐、peer 水平/垂直中心线对齐，以及近距 peer 留白间隔与紧贴邻接。
#[allow(dead_code)]
pub(in crate::native) fn snap_drag_rect_with_peers(
    rect: PixelRect,
    work_area: PixelRect,
    peers: &[PixelRect],
    threshold_px: i32,
    peer_gap_px: i32,
) -> (PixelRect, SnappedEdges) {
    if threshold_px <= 0 {
        return (rect, SnappedEdges::default());
    }
    let threshold = threshold_px as u32;
    let gap = peer_gap_px.max(0);
    let adjacency_limit = i64::from(gap) + i64::from(threshold_px);
    let w = rect.right.saturating_sub(rect.left);
    let h = rect.bottom.saturating_sub(rect.top);

    let mut best_x = None;
    AxisSnap::consider(
        &mut best_x,
        rect.left,
        work_area.left,
        threshold,
        true,
        (true, false),
    );
    AxisSnap::consider(
        &mut best_x,
        rect.left,
        work_area.right.saturating_sub(w),
        threshold,
        true,
        (false, true),
    );

    let mut best_y = None;
    AxisSnap::consider(
        &mut best_y,
        rect.top,
        work_area.top,
        threshold,
        true,
        (true, false),
    );
    AxisSnap::consider(
        &mut best_y,
        rect.top,
        work_area.bottom.saturating_sub(h),
        threshold,
        true,
        (false, true),
    );

    for &peer in peers {
        let peer_w = peer.right.saturating_sub(peer.left);
        let peer_h = peer.bottom.saturating_sub(peer.top);
        if peer_w <= 0 || peer_h <= 0 {
            continue;
        }
        let peer_cx = peer.left.saturating_add(peer_w / 2);
        let peer_cy = peer.top.saturating_add(peer_h / 2);

        // X 轴：左对齐、右对齐、水平中心线对齐。
        AxisSnap::consider(
            &mut best_x,
            rect.left,
            peer.left,
            threshold,
            false,
            (false, false),
        );
        AxisSnap::consider(
            &mut best_x,
            rect.left,
            peer.right.saturating_sub(w),
            threshold,
            false,
            (false, false),
        );
        AxisSnap::consider(
            &mut best_x,
            rect.left,
            peer_cx.saturating_sub(w / 2),
            threshold,
            false,
            (false, false),
        );

        let vertical_gap = i64::from(rect.top).max(i64::from(peer.top))
            - i64::from(rect.bottom).min(i64::from(peer.bottom));
        if vertical_gap <= adjacency_limit {
            AxisSnap::consider(
                &mut best_x,
                rect.left,
                peer.right.saturating_add(gap),
                threshold,
                false,
                (false, false),
            );
            AxisSnap::consider(
                &mut best_x,
                rect.left,
                peer.right,
                threshold,
                false,
                (false, false),
            );
            AxisSnap::consider(
                &mut best_x,
                rect.left,
                peer.left.saturating_sub(gap).saturating_sub(w),
                threshold,
                false,
                (false, false),
            );
            AxisSnap::consider(
                &mut best_x,
                rect.left,
                peer.left.saturating_sub(w),
                threshold,
                false,
                (false, false),
            );
        }

        // Y 轴：顶对齐、底对齐、垂直中心线对齐。
        AxisSnap::consider(
            &mut best_y,
            rect.top,
            peer.top,
            threshold,
            false,
            (false, false),
        );
        AxisSnap::consider(
            &mut best_y,
            rect.top,
            peer.bottom.saturating_sub(h),
            threshold,
            false,
            (false, false),
        );
        AxisSnap::consider(
            &mut best_y,
            rect.top,
            peer_cy.saturating_sub(h / 2),
            threshold,
            false,
            (false, false),
        );

        let horizontal_gap = i64::from(rect.left).max(i64::from(peer.left))
            - i64::from(rect.right).min(i64::from(peer.right));
        if horizontal_gap <= adjacency_limit {
            AxisSnap::consider(
                &mut best_y,
                rect.top,
                peer.bottom.saturating_add(gap),
                threshold,
                false,
                (false, false),
            );
            AxisSnap::consider(
                &mut best_y,
                rect.top,
                peer.bottom,
                threshold,
                false,
                (false, false),
            );
            AxisSnap::consider(
                &mut best_y,
                rect.top,
                peer.top.saturating_sub(gap).saturating_sub(h),
                threshold,
                false,
                (false, false),
            );
            AxisSnap::consider(
                &mut best_y,
                rect.top,
                peer.top.saturating_sub(h),
                threshold,
                false,
                (false, false),
            );
        }
    }

    let left = best_x.map_or(rect.left, |s| s.pos);
    let top = best_y.map_or(rect.top, |s| s.pos);
    let snapped = SnappedEdges {
        left: best_x.is_some_and(|s| s.hit_start),
        right: best_x.is_some_and(|s| s.hit_end),
        top: best_y.is_some_and(|s| s.hit_start),
        bottom: best_y.is_some_and(|s| s.hit_end),
    };
    (
        PixelRect {
            left,
            top,
            right: left.saturating_add(w),
            bottom: top.saturating_add(h),
        },
        snapped,
    )
}

fn pixel_rect_area(rect: PixelRect) -> i64 {
    let w = (i64::from(rect.right) - i64::from(rect.left)).max(0);
    let h = (i64::from(rect.bottom) - i64::from(rect.top)).max(0);
    w.saturating_mul(h)
}

fn pixel_rect_overlap_ratio(rect: PixelRect, peer: PixelRect) -> f32 {
    let area = pixel_rect_area(rect);
    if area <= 0 {
        return 0.0;
    }
    let ix0 = i64::from(rect.left).max(i64::from(peer.left));
    let iy0 = i64::from(rect.top).max(i64::from(peer.top));
    let ix1 = i64::from(rect.right).min(i64::from(peer.right));
    let iy1 = i64::from(rect.bottom).min(i64::from(peer.bottom));
    let iw = (ix1 - ix0).max(0);
    let ih = (iy1 - iy0).max(0);
    let inter = iw.saturating_mul(ih);
    (inter as f64 / area as f64) as f32
}

fn max_peer_overlap_ratio(rect: PixelRect, peers: &[PixelRect]) -> f32 {
    peers
        .iter()
        .map(|&peer| pixel_rect_overlap_ratio(rect, peer))
        .fold(0.0_f32, f32::max)
}

fn rect_fits_in_work_area(rect: PixelRect, work_area: PixelRect) -> bool {
    rect.left >= work_area.left
        && rect.top >= work_area.top
        && rect.right <= work_area.right
        && rect.bottom <= work_area.bottom
}

fn rect_with_origin(left: i32, top: i32, w: i32, h: i32) -> PixelRect {
    PixelRect {
        left,
        top,
        right: left.saturating_add(w),
        bottom: top.saturating_add(h),
    }
}

/// 当目标卡片与任一 `peer` 重叠面积比例达到 `overlap_ratio_threshold` 时，
/// 按右/左/下/上/轻错位顺序自动寻找工作区内无严重重叠的位置。
#[allow(dead_code)]
pub(in crate::native) fn avoid_peer_overlap_rect(
    rect: PixelRect,
    peers: &[PixelRect],
    work_area: PixelRect,
    gap_px: i32,
    overlap_ratio_threshold: f32,
) -> PixelRect {
    if peers.is_empty() || pixel_rect_area(rect) <= 0 || !overlap_ratio_threshold.is_finite() {
        return rect;
    }
    let threshold = overlap_ratio_threshold.clamp(f32::EPSILON, 1.0);
    let Some(&blocking_peer) = peers
        .iter()
        .find(|&&peer| pixel_rect_overlap_ratio(rect, peer) >= threshold)
    else {
        return rect;
    };

    let w = rect.right.saturating_sub(rect.left);
    let h = rect.bottom.saturating_sub(rect.top);
    let gap = gap_px.max(0);
    let offset = gap.saturating_mul(2).max(28);

    let candidates = [
        // 1. 右侧
        rect_with_origin(blocking_peer.right.saturating_add(gap), rect.top, w, h),
        // 2. 左侧
        rect_with_origin(
            blocking_peer.left.saturating_sub(gap).saturating_sub(w),
            rect.top,
            w,
            h,
        ),
        // 3. 下方
        rect_with_origin(rect.left, blocking_peer.bottom.saturating_add(gap), w, h),
        // 4. 上方
        rect_with_origin(
            rect.left,
            blocking_peer.top.saturating_sub(gap).saturating_sub(h),
            w,
            h,
        ),
        // 5. 右下轻错位及左/上错位兜底
        rect_with_origin(
            rect.left.saturating_add(offset),
            rect.top.saturating_add(offset),
            w,
            h,
        ),
        rect_with_origin(
            rect.left.saturating_sub(offset),
            rect.top.saturating_add(offset),
            w,
            h,
        ),
        rect_with_origin(
            rect.left.saturating_add(offset),
            rect.top.saturating_sub(offset),
            w,
            h,
        ),
        rect_with_origin(
            rect.left.saturating_sub(offset),
            rect.top.saturating_sub(offset),
            w,
            h,
        ),
    ];

    for cand in candidates {
        if rect_fits_in_work_area(cand, work_area)
            && max_peer_overlap_ratio(cand, peers) < threshold
        {
            return cand;
        }
    }

    let mut best_in_work: Option<(PixelRect, f32)> = None;
    for cand in candidates {
        if !rect_fits_in_work_area(cand, work_area) {
            continue;
        }
        let ratio = max_peer_overlap_ratio(cand, peers);
        if best_in_work.is_none_or(|(_, best_ratio)| ratio < best_ratio) {
            best_in_work = Some((cand, ratio));
        }
    }
    if let Some((best, _)) = best_in_work {
        return best;
    }

    let stagger_fallbacks = [
        clamp_rect_to_work_area(candidates[4], work_area),
        clamp_rect_to_work_area(candidates[7], work_area),
        clamp_rect_to_work_area(candidates[5], work_area),
        clamp_rect_to_work_area(candidates[6], work_area),
    ];
    let mut best_clamped = stagger_fallbacks[0];
    let mut best_ratio = max_peer_overlap_ratio(best_clamped, peers);
    for cand in stagger_fallbacks.into_iter().skip(1) {
        let ratio = max_peer_overlap_ratio(cand, peers);
        if ratio < best_ratio {
            best_clamped = cand;
            best_ratio = ratio;
        }
    }
    best_clamped
}

/// 拖动时先夹取至工作区边界，再对距四条边 ≤ `threshold_px` 的坐标做轻吸附。
#[cfg(test)]
pub(super) fn snap_and_clamp_drag_rect(
    rect: PixelRect,
    work_area: PixelRect,
    threshold_px: i32,
) -> PixelRect {
    let clamped = clamp_rect_to_work_area(rect, work_area);
    let threshold = threshold_px.max(0);
    if threshold == 0 {
        return clamped;
    }
    let w = clamped.right.saturating_sub(clamped.left);
    let h = clamped.bottom.saturating_sub(clamped.top);
    let dist_left = clamped.left.saturating_sub(work_area.left);
    let dist_right = work_area.right.saturating_sub(clamped.right);
    let left = if dist_left <= threshold && dist_left <= dist_right {
        work_area.left
    } else if dist_right <= threshold {
        work_area.right.saturating_sub(w)
    } else {
        clamped.left
    };
    let dist_top = clamped.top.saturating_sub(work_area.top);
    let dist_bottom = work_area.bottom.saturating_sub(clamped.bottom);
    let top = if dist_top <= threshold && dist_top <= dist_bottom {
        work_area.top
    } else if dist_bottom <= threshold {
        work_area.bottom.saturating_sub(h)
    } else {
        clamped.top
    };
    PixelRect {
        left,
        top,
        right: left.saturating_add(w),
        bottom: top.saturating_add(h),
    }
}

pub(super) fn resolve_initial_rect(
    saved: Option<&DesktopCardPlacement>,
    work_area: PixelRect,
    dpi: u32,
) -> (PixelRect, bool, bool) {
    let scale = dpi.max(96) as f32 / 96.0;
    let work_w_dip = work_area.right.saturating_sub(work_area.left).max(1) as f32 / scale;
    let work_h_dip = work_area.bottom.saturating_sub(work_area.top).max(1) as f32 / scale;
    if let Some(placement) = saved {
        let show_lyrics = placement.show_lyrics;
        let (def_w, def_h) = if show_lyrics {
            (LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP)
        } else {
            (COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP)
        };
        let w_dip = sanitize_dip(placement.width_dip, def_w, MIN_WIDTH_DIP, work_w_dip);
        let h_dip = sanitize_dip(placement.height_dip, def_h, MIN_HEIGHT_DIP, work_h_dip);
        let x_dip = if placement.x_dip.is_finite() {
            placement.x_dip
        } else {
            DEFAULT_MARGIN_DIP
        };
        let y_dip = if placement.y_dip.is_finite() {
            placement.y_dip
        } else {
            DEFAULT_MARGIN_DIP
        };
        let left = work_area
            .left
            .saturating_add((x_dip * scale).round() as i32);
        let top = work_area.top.saturating_add((y_dip * scale).round() as i32);
        let rect = PixelRect {
            left,
            top,
            right: left.saturating_add((w_dip * scale).round() as i32),
            bottom: top.saturating_add((h_dip * scale).round() as i32),
        };
        return (
            clamp_rect_to_work_area(rect, work_area),
            show_lyrics,
            placement.pinned,
        );
    }

    let w_px = (LYRICS_WIDTH_DIP * scale).round() as i32;
    let h_px = (LYRICS_HEIGHT_DIP * scale).round() as i32;
    let margin = (DEFAULT_MARGIN_DIP * scale).round() as i32;
    let left = work_area.right.saturating_sub(w_px.saturating_add(margin));
    let top = work_area.bottom.saturating_sub(h_px.saturating_add(margin));
    let rect = PixelRect {
        left,
        top,
        right: left.saturating_add(w_px),
        bottom: top.saturating_add(h_px),
    };
    (clamp_rect_to_work_area(rect, work_area), true, false)
}

fn sanitize_dip(value: f32, fallback: f32, min_v: f32, max_v: f32) -> f32 {
    let hi = max_v.max(min_v);
    let candidate = if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    };
    candidate.clamp(min_v, hi)
}

#[cfg(test)]
mod tests {
    use af_skin::{BuiltinSkinId, Skin};

    use super::*;

    const fn px_rect(left: i32, top: i32, right: i32, bottom: i32) -> PixelRect {
        PixelRect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn clamp_rect_keeps_interior_and_pulls_four_corners_into_work_area() {
        let work = px_rect(0, 0, 1920, 1080);
        let inside = px_rect(120, 80, 580, 508);
        assert_eq!(clamp_rect_to_work_area(inside, work), inside);

        assert_eq!(
            clamp_rect_to_work_area(px_rect(-40, -30, 360, 170), work),
            px_rect(0, 0, 400, 200)
        );
        assert_eq!(
            clamp_rect_to_work_area(px_rect(1700, -25, 2100, 175), work),
            px_rect(1520, 0, 1920, 200)
        );
        assert_eq!(
            clamp_rect_to_work_area(px_rect(-60, 960, 340, 1160), work),
            px_rect(0, 880, 400, 1080)
        );
        assert_eq!(
            clamp_rect_to_work_area(px_rect(1800, 1000, 2200, 1200), work),
            px_rect(1520, 880, 1920, 1080)
        );
    }

    #[test]
    fn clamp_rect_shrinks_oversized_window_on_negative_multi_monitor() {
        let work = px_rect(-1920, 40, 0, 1080);
        let oversized = px_rect(-2100, -100, 300, 1400);
        assert_eq!(clamp_rect_to_work_area(oversized, work), work);
    }

    #[test]
    fn layout_tokens_concentric_radii_and_non_overlapping_bounds() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let compact = compute_layout([COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP], false, &skin);
        let wide_compact = compute_layout_with_cover(
            [COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP],
            false,
            &skin,
            Some([1920, 1080]),
        );
        assert!(wide_compact.cover_rect.w > wide_compact.cover_rect.h);
        assert!(
            wide_compact.text_rect.w >= 160.0,
            "16:9 cover must not crush desktop card text: {}",
            wide_compact.text_rect.w
        );
        let tall_compact = compute_layout_with_cover(
            [COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP],
            false,
            &skin,
            Some([1080, 1920]),
        );
        assert!(tall_compact.cover_rect.w < tall_compact.cover_rect.h);
        assert_eq!(compact.outer_radius_dip, 8.0);
        assert_eq!(compact.button_radius_dip, 6.0);
        assert_eq!(compact.cover_radius_dip, 6.0);
        assert!(compact.cover_radius_dip <= compact.outer_radius_dip);
        assert_eq!(compact.icon_size_dip, skin.controls.button_icon_dip());
        assert_eq!(compact.control_rects.len(), CONTROL_COUNT);
        assert!(compact.divider_y.is_none());
        assert!(compact.lyrics_rect.is_none());
        assert!(compact.text_rect.x >= compact.cover_rect.x + compact.cover_rect.w);
        assert_eq!(
            compact.text_rect.x - (compact.cover_rect.x + compact.cover_rect.w),
            skin.spacing.lg_dip
        );
        for pair in compact.control_rects.windows(2) {
            assert_eq!(pair[1].x - (pair[0].x + pair[0].w), skin.spacing.sm_dip);
            assert!(pair[0].y >= compact.cover_rect.y + compact.cover_rect.h);
        }

        let lyrics = compute_layout([LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &skin);
        assert_eq!(lyrics.outer_radius_dip, 8.0);
        assert_eq!(lyrics.button_radius_dip, 6.0);
        assert_eq!(lyrics.cover_radius_dip, 6.0);
        assert_eq!(
            lyrics.text_rect.x - (lyrics.cover_rect.x + lyrics.cover_rect.w),
            skin.spacing.md_dip
        );
        let div_y = lyrics.divider_y.expect("divider in lyrics mode");
        let lrc = lyrics.lyrics_rect.expect("lyrics rect");
        assert!(div_y >= lyrics.cover_rect.y + lyrics.cover_rect.h);
        assert!(lrc.y > div_y);
        assert!(lrc.y + lrc.h <= lyrics.control_rects[0].y);
    }

    #[test]
    fn hit_testing_and_initial_rect_sanitize_edge_cases() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let layout = compute_layout([LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &skin);
        let play = layout.control_rects[ControlSlot::PlayPause as usize];
        assert_eq!(
            hit_control(&layout.control_rects, [play.x + 1.0, play.y + 1.0]),
            Some(ControlSlot::PlayPause)
        );
        assert_eq!(
            hit_control(&layout.control_rects, [play.x - 1.0, play.y + 1.0]),
            None
        );
        assert!(hit_cover(
            layout.cover_rect,
            [layout.cover_rect.x + 4.0, layout.cover_rect.y + 4.0]
        ));

        let work = px_rect(0, 0, 1920, 1080);
        let (default_rect, show_lyrics, pinned) = resolve_initial_rect(None, work, 96);
        assert!(show_lyrics);
        assert!(!pinned);
        assert_eq!(default_rect.right, 1920 - 24);
        assert_eq!(default_rect.bottom, 1080 - 24);
        assert_eq!(default_rect.right - default_rect.left, 460);
        assert_eq!(default_rect.bottom - default_rect.top, 428);

        let bad = DesktopCardPlacement {
            x_dip: f32::NAN,
            y_dip: f32::INFINITY,
            width_dip: -10.0,
            height_dip: 0.0,
            show_lyrics: false,
            pinned: true,
            ..Default::default()
        };
        let (sanitized, bad_lyrics, bad_pinned) = resolve_initial_rect(Some(&bad), work, 144);
        assert!(!bad_lyrics);
        assert!(bad_pinned);
        assert_eq!(sanitized.left, (24.0_f32 * 1.5).round() as i32);
        assert_eq!(sanitized.top, (24.0_f32 * 1.5).round() as i32);
        assert_eq!(
            sanitized.right - sanitized.left,
            (COMPACT_WIDTH_DIP * 1.5).round() as i32
        );
        assert_eq!(
            sanitized.bottom - sanitized.top,
            (COMPACT_HEIGHT_DIP * 1.5).round() as i32
        );
    }

    #[test]
    fn clamp_rect_handles_inverted_work_area_without_panic() {
        let inverted = px_rect(100, 200, 50, 100);
        let clamped = clamp_rect_to_work_area(px_rect(0, 0, 300, 200), inverted);
        assert_eq!(clamped, px_rect(100, 200, 100, 200));
    }

    #[test]
    fn snap_and_clamp_snaps_near_four_edges_and_keeps_interior_free() {
        let work = px_rect(0, 0, 1920, 1080);
        let t = 24;
        // 内部自由拖动不吸附
        let mid = px_rect(400, 300, 820, 516);
        assert_eq!(snap_and_clamp_drag_rect(mid, work, t), mid);
        // 左上角轻吸附
        assert_eq!(
            snap_and_clamp_drag_rect(px_rect(18, 20, 438, 236), work, t),
            px_rect(0, 0, 420, 216)
        );
        // 右下角轻吸附
        assert_eq!(
            snap_and_clamp_drag_rect(px_rect(1485, 850, 1905, 1066), work, t),
            px_rect(1500, 864, 1920, 1080)
        );
        // 越界先夹取再停在边缘
        assert_eq!(
            snap_and_clamp_drag_rect(px_rect(-50, 900, 370, 1116), work, t),
            px_rect(0, 864, 420, 1080)
        );
        // 负坐标副屏吸附
        let sec = px_rect(-1920, 0, 0, 1080);
        assert_eq!(
            snap_and_clamp_drag_rect(px_rect(-435, 10, -15, 226), sec, t),
            px_rect(-420, 0, 0, 216)
        );
    }

    #[test]
    fn snap_drag_rect_on_monitor_reports_edges_and_allows_cross_monitor_overflow() {
        let work = px_rect(0, 0, 1920, 1080);
        let t = 16;

        // 左上双边轻吸附（含略微越过接缝但在阈值内）
        let (lt_rect, lt_edges) = snap_drag_rect_on_monitor(px_rect(-10, 12, 410, 228), work, t);
        assert_eq!(lt_rect, px_rect(0, 0, 420, 216));
        assert_eq!(
            lt_edges,
            SnappedEdges {
                left: true,
                top: true,
                right: false,
                bottom: false,
            }
        );
        assert!(lt_edges.any());

        // 右下双边轻吸附
        let (rb_rect, rb_edges) =
            snap_drag_rect_on_monitor(px_rect(1510, 875, 1930, 1091), work, t);
        assert_eq!(rb_rect, px_rect(1500, 864, 1920, 1080));
        assert_eq!(
            rb_edges,
            SnappedEdges {
                left: false,
                top: false,
                right: true,
                bottom: true,
            }
        );

        // 超过阈值跨屏不硬 clamp（四向验证）
        for overflow in [
            px_rect(-50, 300, 370, 516),
            px_rect(400, -40, 820, 176),
            px_rect(1550, 300, 1970, 516),
            px_rect(400, 920, 820, 1136),
        ] {
            let (out, edges) = snap_drag_rect_on_monitor(overflow, work, t);
            assert_eq!(out, overflow);
            assert_eq!(edges, SnappedEdges::default());
            assert!(!edges.any());
        }

        // 左右同时命中阈值时取更近者
        let (closer_right, closer_edges) =
            snap_drag_rect_on_monitor(px_rect(-12, 300, 1918, 516), work, t);
        assert_eq!(closer_right, px_rect(-10, 300, 1920, 516));
        assert!(closer_edges.right && !closer_edges.left);

        // 阈值 0 或负数（如按住 Alt）禁用吸附
        let near_edge = px_rect(4, 6, 424, 222);
        for disabled_t in [0, -8] {
            let (out, edges) = snap_drag_rect_on_monitor(near_edge, work, disabled_t);
            assert_eq!(out, near_edge);
            assert_eq!(edges, SnappedEdges::default());
        }
    }

    #[test]
    fn text_scale_percent_grows_card_title_and_artist_without_clamping() {
        let scaled_skin = |percent: u8| {
            let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
            let scale = f32::from(percent) / 100.0;
            skin.typography.card_title_dip *= scale;
            skin.typography.card_body_dip *= scale;
            skin
        };
        let skin_80 = scaled_skin(80);
        let skin_100 = scaled_skin(100);
        let skin_125 = scaled_skin(125);
        let skin_130 = scaled_skin(130);

        for (show_lyrics, size, title_delta, artist_delta) in [
            (
                true,
                [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
                1.0_f32,
                -0.5_f32,
            ),
            (
                false,
                [COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP],
                4.0_f32,
                0.5_f32,
            ),
        ] {
            let l80 = compute_layout(size, show_lyrics, &skin_80);
            let l100 = compute_layout(size, show_lyrics, &skin_100);
            let l125 = compute_layout(size, show_lyrics, &skin_125);
            let l130 = compute_layout(size, show_lyrics, &skin_130);

            assert!(l80.title_size_dip < l100.title_size_dip);
            assert!(l100.title_size_dip < l125.title_size_dip);
            assert!(l80.artist_size_dip < l100.artist_size_dip);
            assert!(l100.artist_size_dip < l125.artist_size_dip);

            for (layout, skin) in [(l80, &skin_80), (l100, &skin_100), (l125, &skin_125)] {
                assert!(
                    (layout.title_size_dip - (skin.typography.card_title_dip + title_delta)).abs()
                        < 1e-4
                );
                assert!(
                    (layout.artist_size_dip - (skin.typography.card_body_dip + artist_delta)).abs()
                        < 1e-4
                );
            }

            // 130% 高缩放下，标题与歌手两行必须完整落入 text_rect，歌手行不被裁切至几像素。
            let fitted = TrackText::new(l130.text_rect, "夜航星辰", "林澈 · 午夜漫游")
                .title_size(l130.title_size_dip)
                .artist_size(l130.artist_size_dip)
                .layout(&skin_130);
            assert!(fitted.title_rect.y >= l130.text_rect.y - 0.5);
            assert!(fitted.title_rect.y + fitted.title_rect.h <= fitted.artist_rect.y + 0.5);
            assert!(
                fitted.artist_rect.y + fitted.artist_rect.h
                    <= l130.text_rect.y + l130.text_rect.h + 0.5
            );
            assert!(fitted.artist_rect.h >= fitted.artist_size_dip);
        }

        // 极端矮卡（最小高 140 DIP + 130% 缩放）下同样保证歌手行完整可读不溢出 text_rect。
        let tight_130 = compute_layout([MIN_WIDTH_DIP, MIN_HEIGHT_DIP], false, &skin_130);
        let tight_text = TrackText::new(tight_130.text_rect, "夜航星辰", "林澈")
            .title_size(tight_130.title_size_dip)
            .artist_size(tight_130.artist_size_dip)
            .layout(&skin_130);
        assert!(
            tight_text.artist_rect.y + tight_text.artist_rect.h
                <= tight_130.text_rect.y + tight_130.text_rect.h + 0.5
        );
        assert!(tight_text.artist_rect.h >= tight_text.artist_size_dip);
    }

    #[test]
    fn large_text_scale_expands_header_without_overlapping_divider_or_dual_secondary_lyrics() {
        let scaled_skin = |percent: u8| {
            let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
            let scale = f32::from(percent) / 100.0;
            skin.typography.card_title_dip *= scale;
            skin.typography.card_body_dip *= scale;
            skin.typography.caption_dip *= scale;
            skin.typography.lyric_desktop_dip *= scale;
            skin
        };

        let skin_80 = scaled_skin(80);
        let skin_100 = scaled_skin(100);
        let skin_125 = scaled_skin(125);

        let l80 = compute_layout([LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &skin_80);
        let l100 = compute_layout([LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &skin_100);
        let l125 = compute_layout([LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &skin_125);

        // 100% 保持既有 72 DIP 头部高度；125% 大字号下头部高度动态扩展。
        assert_eq!(l100.text_rect.h, HEADER_HEIGHT_DIP);
        assert!(
            l125.text_rect.h > HEADER_HEIGHT_DIP,
            "125% header_h ({}) should expand above base {HEADER_HEIGHT_DIP}",
            l125.text_rect.h
        );

        for (pct, layout, skin) in [
            (80, l80, &skin_80),
            (100, l100, &skin_100),
            (125, l125, &skin_125),
        ] {
            let track_widget = TrackText::new(layout.text_rect, "超长主标题", "副标题歌手")
                .caption(Some("离线状态"))
                .title_size(layout.title_size_dip)
                .artist_size(layout.artist_size_dip);
            let text_layout = track_widget.layout(skin);
            let needed_h = track_widget.preferred_height_dip(skin);
            assert!(
                layout.text_rect.h >= needed_h,
                "{pct}%: text_rect.h ({}) < preferred_height_dip ({needed_h})",
                layout.text_rect.h
            );
            assert!(text_layout.title_rect.y >= layout.text_rect.y);
            let text_bottom = text_layout
                .caption_rect
                .map_or(text_layout.artist_rect.y + text_layout.artist_rect.h, |c| {
                    c.y + c.h
                });
            assert!(
                text_bottom <= layout.text_rect.y + layout.text_rect.h,
                "{pct}%: text_bottom ({text_bottom}) overflows text_rect bottom ({})",
                layout.text_rect.y + layout.text_rect.h
            );

            let div_y = layout.divider_y.expect("divider in lyrics mode");
            let lrc = layout.lyrics_rect.expect("lyrics rect");
            assert!(
                layout.text_rect.y + layout.text_rect.h < div_y,
                "{pct}%: text_rect overlaps divider"
            );
            assert!(
                layout.cover_rect.y + layout.cover_rect.h
                    <= layout.text_rect.y + layout.text_rect.h
            );
            assert!(lrc.y > div_y + 1.0);
            assert!(lrc.y + lrc.h <= layout.control_rects[0].y);
            // 桌面模式双副行（主行 + 译文 + 罗马音，含 1.1x 放大与 125% 缩放）至少需 ~110 DIP，留出上下邻行视野 >= 220 DIP。
            assert!(
                lrc.h >= 220.0,
                "{pct}%: lyrics_rect.h ({}) too cramped for dual-secondary desktop lyrics",
                lrc.h
            );
        }

        // 极限最小卡片尺寸下仍保证分隔线、歌词区与控制栏绝不重叠。
        let tiny = compute_layout([MIN_WIDTH_DIP, MIN_HEIGHT_DIP], true, &skin_125);
        let tiny_div = tiny.divider_y.expect("divider");
        let tiny_lrc = tiny.lyrics_rect.expect("lyrics rect");
        assert!(tiny.text_rect.y + tiny.text_rect.h < tiny_div);
        assert!(tiny_lrc.y > tiny_div);
        assert!(tiny_lrc.y + tiny_lrc.h <= tiny.progress_row_rect.y);
        assert!(tiny.progress_row_rect.y + tiny.progress_row_rect.h <= tiny.control_bar_rect.y);
    }

    #[test]
    fn progress_bar_mini_spectrum_and_wheel_zone_fit_at_130_percent_and_narrow_width() {
        let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        skin.typography.caption_dip *= 1.3;
        let layout = compute_layout([LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &skin);
        let lrc = layout.lyrics_rect.expect("lyrics rect");
        assert!(lrc.y + lrc.h <= layout.progress_row_rect.y);
        assert!(
            layout.progress_row_rect.y + layout.progress_row_rect.h <= layout.control_bar_rect.y
        );
        assert!(
            layout.progress_left_time_rect.x + layout.progress_left_time_rect.w
                < layout.progress_track_rect.x
        );
        assert!(
            layout.progress_track_rect.x + layout.progress_track_rect.w
                < layout.progress_right_time_rect.x
        );

        let spec = layout
            .mini_spectrum_rect
            .expect("mini spectrum fits at 460 DIP");
        let last_ctrl = layout.control_rects[CONTROL_COUNT - 1];
        assert!(spec.x > last_ctrl.x + last_ctrl.w);
        assert!(spec.x + spec.w <= layout.content.x + layout.content.w + 0.5);
        assert!(spec.y >= layout.control_bar_rect.y);
        assert!(spec.y + spec.h <= layout.control_bar_rect.y + layout.control_bar_rect.h);

        // 窄卡（280 DIP）自动省略迷你频谱避免挤压控制按钮。
        let narrow = compute_layout([MIN_WIDTH_DIP, COMPACT_HEIGHT_DIP], false, &skin);
        assert!(narrow.mini_spectrum_rect.is_none());

        // 分区滚轮判定：歌词区滚歌词，封面/进度/控制栏滚音量。
        let pt_center = |r: DipRect| [r.x + r.w * 0.5, r.y + r.h * 0.5];
        assert_eq!(
            resolve_wheel_zone(&layout, true, true, pt_center(lrc)),
            CardWheelZone::Lyrics
        );
        assert_eq!(
            resolve_wheel_zone(&layout, true, false, pt_center(lrc)),
            CardWheelZone::None
        );
        assert_eq!(
            resolve_wheel_zone(&layout, true, true, pt_center(layout.cover_rect)),
            CardWheelZone::Volume
        );
        assert_eq!(
            resolve_wheel_zone(&layout, true, true, pt_center(layout.progress_row_rect)),
            CardWheelZone::Volume
        );
        assert_eq!(
            resolve_wheel_zone(&layout, true, true, pt_center(layout.control_bar_rect)),
            CardWheelZone::Volume
        );
    }

    #[test]
    fn hit_resize_edge_detects_eight_directions_and_interior_none() {
        let size = [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP];
        // 四角 12 DIP 热区优先于边缘 6 DIP
        assert_eq!(hit_resize_edge(size, [0.0, 0.0]), Some(ResizeEdge::TopLeft));
        assert_eq!(
            hit_resize_edge(size, [11.0, 10.0]),
            Some(ResizeEdge::TopLeft)
        );
        assert_eq!(
            hit_resize_edge(size, [size[0] - 11.0, 8.0]),
            Some(ResizeEdge::TopRight)
        );
        assert_eq!(
            hit_resize_edge(size, [10.0, size[1] - 10.0]),
            Some(ResizeEdge::BottomLeft)
        );
        assert_eq!(
            hit_resize_edge(size, [size[0] - 5.0, size[1] - 9.0]),
            Some(ResizeEdge::BottomRight)
        );
        // 四边 6 DIP 热区
        assert_eq!(hit_resize_edge(size, [3.0, 100.0]), Some(ResizeEdge::Left));
        assert_eq!(
            hit_resize_edge(size, [size[0] - 4.0, 100.0]),
            Some(ResizeEdge::Right)
        );
        assert_eq!(hit_resize_edge(size, [200.0, 4.0]), Some(ResizeEdge::Top));
        assert_eq!(
            hit_resize_edge(size, [200.0, size[1] - 3.0]),
            Some(ResizeEdge::Bottom)
        );
        // 内部区域（超出 6 DIP 边缘且不在 12 DIP 角落）不命中
        assert_eq!(hit_resize_edge(size, [10.0, 100.0]), None);
        assert_eq!(hit_resize_edge(size, [200.0, 10.0]), None);
        assert_eq!(hit_resize_edge(size, [200.0, 200.0]), None);
        assert_eq!(hit_resize_edge(size, [-1.0, 50.0]), None);
    }

    #[test]
    fn apply_resize_rect_enforces_min_size_work_area_and_never_flips() {
        let work = px_rect(0, 0, 1920, 1080);
        let start = px_rect(200, 150, 660, 578); // 460x428 @ 96 DPI

        // 正常向右下拉伸
        let grow = apply_resize_rect(start, ResizeEdge::BottomRight, 100, 80, work, 96);
        assert_eq!(grow, px_rect(200, 150, 760, 658));

        // 反向拖动左/上边越过对侧不会翻转，且严格夹在 MIN_WIDTH_DIP / MIN_HEIGHT_DIP
        let reverse_tl = apply_resize_rect(start, ResizeEdge::TopLeft, 900, 900, work, 96);
        assert_eq!(reverse_tl.right, start.right);
        assert_eq!(reverse_tl.bottom, start.bottom);
        assert_eq!(reverse_tl.right - reverse_tl.left, MIN_WIDTH_DIP as i32);
        assert_eq!(reverse_tl.bottom - reverse_tl.top, MIN_HEIGHT_DIP as i32);

        // 反向拖动右/下边越过起点不会翻转
        let reverse_br = apply_resize_rect(start, ResizeEdge::BottomRight, -900, -900, work, 96);
        assert_eq!(reverse_br.left, start.left);
        assert_eq!(reverse_br.top, start.top);
        assert_eq!(reverse_br.right - reverse_br.left, MIN_WIDTH_DIP as i32);
        assert_eq!(reverse_br.bottom - reverse_br.top, MIN_HEIGHT_DIP as i32);

        // 拖出工作区边界时严格夹取
        let clamp_tl = apply_resize_rect(start, ResizeEdge::TopLeft, -500, -500, work, 96);
        assert_eq!(clamp_tl, px_rect(0, 0, 660, 578));
        let clamp_br = apply_resize_rect(start, ResizeEdge::BottomRight, 2000, 2000, work, 96);
        assert_eq!(clamp_br, px_rect(200, 150, 1920, 1080));

        // 高 DPI (144 -> 1.5x) 下最小尺寸同步放大
        let hi_dpi = apply_resize_rect(
            px_rect(100, 100, 790, 742),
            ResizeEdge::BottomRight,
            -1000,
            -1000,
            work,
            144,
        );
        assert_eq!(hi_dpi.right - hi_dpi.left, (MIN_WIDTH_DIP * 1.5) as i32);
        assert_eq!(hi_dpi.bottom - hi_dpi.top, (MIN_HEIGHT_DIP * 1.5) as i32);
    }

    #[test]
    fn quick_action_rects_and_hit_testing_differentiate_hover_and_edit_mode() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let outer = DipRect::new(0.0, 0.0, COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP);

        let hover_bar = quick_action_rects(outer, false, &skin);
        assert_eq!(hover_bar.len(), 3);
        assert_eq!(hover_bar[0].0, QuickSlot::ToggleAmbientGlow);
        assert_eq!(hover_bar[1].0, QuickSlot::ToggleLyrics);
        assert_eq!(hover_bar[2].0, QuickSlot::Pin);

        let edit_bar = quick_action_rects(outer, true, &skin);
        assert_eq!(edit_bar.len(), 5);
        assert_eq!(edit_bar[0].0, QuickSlot::CycleTheme);
        assert_eq!(edit_bar[1].0, QuickSlot::CycleBackdrop);
        assert_eq!(edit_bar[2].0, QuickSlot::ResetSize);
        assert_eq!(edit_bar[3].0, QuickSlot::ToggleLyrics);
        assert_eq!(edit_bar[4].0, QuickSlot::Pin);
        // Pin 与 ToggleLyrics 位置在悬停态和编辑态保持一致不跳动
        assert_eq!(hover_bar[1].1, edit_bar[3].1);
        assert_eq!(hover_bar[2].1, edit_bar[4].1);

        // 所有快捷按钮避开右上角 12 DIP 缩放热区和 6 DIP 顶边热区
        for &(slot, rect) in &edit_bar {
            assert!(rect.y > RESIZE_EDGE_HIT_DIP);
            assert!(rect.x + rect.w < outer.w - RESIZE_CORNER_HIT_DIP);
            assert_eq!(
                hit_quick_action(&edit_bar, [rect.x + rect.w * 0.5, rect.y + rect.h * 0.5]),
                Some(slot)
            );
        }
        assert_eq!(hit_quick_action(&edit_bar, [4.0, 4.0]), None);
    }

    #[test]
    fn quick_actions_and_media_controls_have_no_duplicate_actions() {
        use std::collections::HashSet;

        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let layout = compute_layout([LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &skin);
        let edit_bar = quick_action_rects(layout.outer, true, &skin);
        let quick = build_quick_action_controls(&edit_bar, false, true, false, false, false);
        let media =
            build_media_action_controls(&layout.control_rects, true, true, true, true, "应用音量");

        assert_eq!(quick.len(), 5);
        assert_eq!(media.len(), CONTROL_COUNT);

        let quick_icons: HashSet<IconId> = quick.iter().map(|c| c.icon).collect();
        let media_icons: HashSet<IconId> = media.iter().map(|c| c.icon).collect();
        assert!(
            quick_icons.is_disjoint(&media_icons),
            "quick and media controls must not duplicate icons: quick={quick_icons:?} media={media_icons:?}"
        );
        assert!(quick_icons.contains(&IconId::Lyrics));
        assert!(!media_icons.contains(&IconId::Lyrics));

        let quick_tips: HashSet<&str> = quick.iter().map(|c| c.tip.info_tip.as_ref()).collect();
        let media_tips: HashSet<&str> = media.iter().map(|c| c.tip.info_tip.as_ref()).collect();
        assert!(
            quick_tips.is_disjoint(&media_tips),
            "quick and media controls must not duplicate tooltip actions"
        );

        for ctrl in &quick {
            assert!(!ctrl.gestures.on_wheel);
        }
        for ctrl in &media {
            let is_volume = ctrl.id == CardControlId::Media(ControlSlot::AppVolume);
            assert_eq!(ctrl.gestures.on_wheel, is_volume);
        }
    }

    #[test]
    fn card_buttons_use_unified_skin_icon_size_and_hit_area() {
        for icon_dip in [14.0_f32, 20.0, 26.0] {
            let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
            skin.apply_button_icon_size_dip(icon_dip);
            let min_hit = skin.controls.tool_button_hit_dip();

            let layout = compute_layout([LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP], true, &skin);
            assert_eq!(layout.icon_size_dip, skin.controls.button_icon_dip());

            for rect in layout.control_rects {
                assert!(
                    rect.w >= min_hit && rect.h >= min_hit,
                    "icon {icon_dip}: media button {rect:?} smaller than min hit {min_hit}"
                );
            }
            for edit_mode in [false, true] {
                let quick = quick_action_rects(layout.outer, edit_mode, &skin);
                for &(_, rect) in &quick {
                    assert!(
                        rect.w >= min_hit && rect.h >= min_hit,
                        "icon {icon_dip} edit={edit_mode}: quick button {rect:?} smaller than min hit {min_hit}"
                    );
                }
            }
        }
    }

    #[test]
    fn snap_drag_rect_with_peers_coordinates_work_area_and_peer_edges() {
        let work = px_rect(0, 0, 1920, 1080);
        let peer = px_rect(24, 100, 444, 316); // left=24, top=100, right=444, bottom=316
        let threshold = 16;
        let gap = 12;

        // 平距时优先工作区左边缘（rect.left=12 距 work.left=0 与 peer.left=24 均为 12）。
        let (snapped_work, edges_work) =
            snap_drag_rect_with_peers(px_rect(12, 420, 332, 636), work, &[peer], threshold, gap);
        assert_eq!(snapped_work, px_rect(0, 420, 320, 636));
        assert_eq!(
            edges_work,
            SnappedEdges {
                left: true,
                top: false,
                right: false,
                bottom: false,
            }
        );

        // 更接近 peer 左边缘（dist=4 < dist_work=20）时吸附到 peer 左边，且不误标工作区边。
        let (snapped_peer, edges_peer) =
            snap_drag_rect_with_peers(px_rect(20, 420, 340, 636), work, &[peer], threshold, gap);
        assert_eq!(snapped_peer, px_rect(24, 420, 344, 636));
        assert_eq!(edges_peer, SnappedEdges::default());

        // 水平与垂直独立协同：X 贴 peer 右边缘，Y 贴工作区顶边。
        let (combo, combo_edges) =
            snap_drag_rect_with_peers(px_rect(120, 10, 440, 226), work, &[peer], threshold, gap);
        assert_eq!(combo, px_rect(124, 0, 444, 216));
        assert_eq!(
            combo_edges,
            SnappedEdges {
                left: false,
                top: true,
                right: false,
                bottom: false,
            }
        );
    }

    #[test]
    fn snap_drag_rect_with_peers_aligns_centerlines_and_adjacency_gaps() {
        let work = px_rect(0, 0, 1920, 1080);
        let peer = px_rect(500, 300, 900, 500); // cx=700, cy=400
        let threshold = 16;
        let gap = 12;

        // 水平中心线对齐：w=200 => target_left = 700 - 100 = 600。
        let (cx_rect, cx_edges) =
            snap_drag_rect_with_peers(px_rect(608, 620, 808, 760), work, &[peer], threshold, gap);
        assert_eq!(cx_rect, px_rect(600, 620, 800, 760));
        assert_eq!(cx_edges, SnappedEdges::default());

        // 垂直中心线对齐：h=120 => target_top = 400 - 60 = 340。
        let (cy_rect, _) =
            snap_drag_rect_with_peers(px_rect(1100, 347, 1300, 467), work, &[peer], threshold, gap);
        assert_eq!(cy_rect, px_rect(1100, 340, 1300, 460));

        // 四向 12 DIP 留白间隔与 0px 紧贴邻接吸附（X/Y 与 peer 交叉重叠）。
        // 右侧：peer.right + gap = 912 与紧贴 900
        let (right_gap, _) =
            snap_drag_rect_with_peers(px_rect(918, 320, 1118, 480), work, &[peer], threshold, gap);
        assert_eq!(right_gap, px_rect(912, 320, 1112, 480));
        let (right_flush, _) =
            snap_drag_rect_with_peers(px_rect(904, 320, 1104, 480), work, &[peer], threshold, gap);
        assert_eq!(right_flush, px_rect(900, 320, 1100, 480));

        // 左侧：peer.left - gap - w = 288 与紧贴 300 (w=200)
        let (left_gap, _) =
            snap_drag_rect_with_peers(px_rect(282, 320, 482, 480), work, &[peer], threshold, gap);
        assert_eq!(left_gap, px_rect(288, 320, 488, 480));
        let (left_flush, _) =
            snap_drag_rect_with_peers(px_rect(296, 320, 496, 480), work, &[peer], threshold, gap);
        assert_eq!(left_flush, px_rect(300, 320, 500, 480));

        // 下方：peer.bottom + gap = 512 与紧贴 500
        let (below_gap, _) =
            snap_drag_rect_with_peers(px_rect(540, 520, 740, 660), work, &[peer], threshold, gap);
        assert_eq!(below_gap, px_rect(540, 512, 740, 652));
        let (below_flush, _) =
            snap_drag_rect_with_peers(px_rect(540, 504, 740, 644), work, &[peer], threshold, gap);
        assert_eq!(below_flush, px_rect(540, 500, 740, 640));

        // 上方：peer.top - gap - h = 148 与紧贴 160 (h=140)
        let (above_gap, _) =
            snap_drag_rect_with_peers(px_rect(540, 140, 740, 280), work, &[peer], threshold, gap);
        assert_eq!(above_gap, px_rect(540, 148, 740, 288));
        let (above_flush, _) =
            snap_drag_rect_with_peers(px_rect(540, 156, 740, 296), work, &[peer], threshold, gap);
        assert_eq!(above_flush, px_rect(540, 160, 740, 300));

        // 远离垂直范围时不触发水平邻接吸附。
        let far_y = px_rect(918, 700, 1118, 860);
        let (no_adj, _) = snap_drag_rect_with_peers(far_y, work, &[peer], threshold, gap);
        assert_eq!(no_adj, far_y);

        // 阈值 <= 0（如按住 Alt）禁用所有吸附。
        let near = px_rect(914, 304, 1114, 464);
        assert_eq!(
            snap_drag_rect_with_peers(near, work, &[peer], 0, gap),
            (near, SnappedEdges::default())
        );
        assert_eq!(
            snap_drag_rect_with_peers(near, work, &[peer], -4, gap),
            (near, SnappedEdges::default())
        );
    }

    #[test]
    fn avoid_peer_overlap_handles_initial_placement_drop_overlap_and_small_screen() {
        let work = px_rect(0, 0, 1920, 1080);
        let peer = px_rect(24, 24, 444, 240);
        let gap = 12;

        // 1. 首次放置轻重叠（~25% >= 0.15）自动避让到 peer 右侧留白。
        let initial_overlap = px_rect(364, 24, 684, 240); // 交集宽度 80/320 = 0.25
        let avoided = avoid_peer_overlap_rect(initial_overlap, &[peer], work, gap, 0.15);
        assert_eq!(avoided, px_rect(456, 24, 776, 240));
        assert_eq!(max_peer_overlap_ratio(avoided, &[peer]), 0.0);

        // 2. 拖放场景高阈值（0.85）下轻度重叠保持用户摆放，不误挪动。
        assert_eq!(
            avoid_peer_overlap_rect(initial_overlap, &[peer], work, gap, 0.85),
            initial_overlap
        );

        // 3. 拖放完全重叠（1.0 >= 0.85）自动避让；靠右边缘时转向左侧。
        let right_peer = px_rect(1480, 820, 1900, 1036);
        let dropped_on_top = px_rect(1520, 820, 1840, 1036);
        let shifted = avoid_peer_overlap_rect(dropped_on_top, &[right_peer], work, gap, 0.85);
        assert_eq!(shifted, px_rect(1148, 820, 1468, 1036));
        assert_eq!(max_peer_overlap_ratio(shifted, &[right_peer]), 0.0);

        // 4. 小屏幕无法四向避让时轻错位且严格夹取在工作区内不越界。
        let small_work = px_rect(0, 0, 460, 260);
        let big_peer = px_rect(10, 10, 410, 226);
        let big_card = px_rect(10, 10, 410, 226);
        let staggered = avoid_peer_overlap_rect(big_card, &[big_peer], small_work, gap, 0.85);
        assert!(rect_fits_in_work_area(staggered, small_work));
        assert_ne!(staggered, big_card);
        assert!(max_peer_overlap_ratio(staggered, &[big_peer]) < 1.0);

        // 5. 极限窄屏（工作区几乎等于卡片）仍安全夹取不越界。
        let tiny_work = px_rect(0, 0, 410, 220);
        let tiny_card = px_rect(5, 2, 405, 218);
        let clamped = avoid_peer_overlap_rect(tiny_card, &[tiny_card], tiny_work, gap, 0.15);
        assert!(rect_fits_in_work_area(clamped, tiny_work));
    }

    #[test]
    fn apply_resize_rect_with_peers_snaps_all_four_edges_to_peer_alignment() {
        let work = px_rect(0, 0, 1920, 1080);
        let peer = px_rect(500, 300, 900, 600);
        let threshold = 16;
        let gap = 12;

        let (left_rect, left_edges) = apply_resize_rect_with_peers(
            px_rect(600, 350, 1000, 550),
            ResizeEdge::Left,
            -90,
            0,
            work,
            &[peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(left_rect, px_rect(500, 350, 1000, 550));
        assert_eq!(
            left_edges,
            SnappedEdges {
                left: true,
                top: false,
                right: false,
                bottom: false,
            }
        );

        let (right_rect, right_edges) = apply_resize_rect_with_peers(
            px_rect(400, 350, 800, 550),
            ResizeEdge::Right,
            92,
            0,
            work,
            &[peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(right_rect, px_rect(400, 350, 900, 550));
        assert_eq!(
            right_edges,
            SnappedEdges {
                left: false,
                top: false,
                right: true,
                bottom: false,
            }
        );

        let (top_rect, top_edges) = apply_resize_rect_with_peers(
            px_rect(550, 400, 850, 700),
            ResizeEdge::Top,
            0,
            -89,
            work,
            &[peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(top_rect, px_rect(550, 300, 850, 700));
        assert_eq!(
            top_edges,
            SnappedEdges {
                left: false,
                top: true,
                right: false,
                bottom: false,
            }
        );

        let (bottom_rect, bottom_edges) = apply_resize_rect_with_peers(
            px_rect(550, 200, 850, 500),
            ResizeEdge::Bottom,
            0,
            91,
            work,
            &[peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(bottom_rect, px_rect(550, 200, 850, 600));
        assert_eq!(
            bottom_edges,
            SnappedEdges {
                left: false,
                top: false,
                right: false,
                bottom: true,
            }
        );
    }

    #[test]
    fn apply_resize_rect_with_peers_snaps_gap_and_flush_in_all_four_directions() {
        let work = px_rect(0, 0, 1920, 1080);
        let peer = px_rect(600, 300, 900, 520);
        let invalid_peer = px_rect(650, 350, 650, 500);
        let peers = [invalid_peer, peer];
        let threshold = 16;
        let gap = 12;

        // 右侧 peer：左边缘吸附 12 DIP 留白 (912) 与 0px 紧贴 (900)。
        let (r_gap, r_gap_edges) = apply_resize_rect_with_peers(
            px_rect(1000, 320, 1300, 500),
            ResizeEdge::Left,
            -82,
            0,
            work,
            &peers,
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(r_gap, px_rect(912, 320, 1300, 500));
        assert_eq!(
            r_gap_edges,
            SnappedEdges {
                left: true,
                top: false,
                right: false,
                bottom: false,
            }
        );

        let (r_flush, r_flush_edges) = apply_resize_rect_with_peers(
            px_rect(1000, 320, 1300, 500),
            ResizeEdge::Left,
            -96,
            0,
            work,
            &peers,
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(r_flush, px_rect(900, 320, 1300, 500));
        assert!(
            r_flush_edges.left
                && !r_flush_edges.right
                && !r_flush_edges.top
                && !r_flush_edges.bottom
        );

        // 左侧 peer：右边缘吸附 12 DIP 留白 (588) 与 0px 紧贴 (600)。
        let (l_gap, l_gap_edges) = apply_resize_rect_with_peers(
            px_rect(200, 320, 500, 500),
            ResizeEdge::Right,
            82,
            0,
            work,
            &peers,
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(l_gap, px_rect(200, 320, 588, 500));
        assert!(l_gap_edges.right && !l_gap_edges.left && !l_gap_edges.top && !l_gap_edges.bottom);

        let (l_flush, l_flush_edges) = apply_resize_rect_with_peers(
            px_rect(200, 320, 500, 500),
            ResizeEdge::Right,
            96,
            0,
            work,
            &peers,
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(l_flush, px_rect(200, 320, 600, 500));
        assert!(
            l_flush_edges.right
                && !l_flush_edges.left
                && !l_flush_edges.top
                && !l_flush_edges.bottom
        );

        // 下方 peer：上边缘吸附 12 DIP 留白 (532) 与 0px 紧贴 (520)。
        let (b_gap, b_gap_edges) = apply_resize_rect_with_peers(
            px_rect(620, 620, 920, 820),
            ResizeEdge::Top,
            0,
            -82,
            work,
            &peers,
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(b_gap, px_rect(620, 532, 920, 820));
        assert!(b_gap_edges.top && !b_gap_edges.bottom && !b_gap_edges.left && !b_gap_edges.right);

        let (b_flush, b_flush_edges) = apply_resize_rect_with_peers(
            px_rect(620, 620, 920, 820),
            ResizeEdge::Top,
            0,
            -96,
            work,
            &peers,
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(b_flush, px_rect(620, 520, 920, 820));
        assert!(
            b_flush_edges.top
                && !b_flush_edges.bottom
                && !b_flush_edges.left
                && !b_flush_edges.right
        );

        // 上方 peer：下边缘吸附 12 DIP 留白 (288) 与 0px 紧贴 (300)。
        let (a_gap, a_gap_edges) = apply_resize_rect_with_peers(
            px_rect(620, 80, 920, 230),
            ResizeEdge::Bottom,
            0,
            52,
            work,
            &peers,
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(a_gap, px_rect(620, 80, 920, 288));
        assert!(a_gap_edges.bottom && !a_gap_edges.top && !a_gap_edges.left && !a_gap_edges.right);

        let (a_flush, a_flush_edges) = apply_resize_rect_with_peers(
            px_rect(620, 80, 920, 230),
            ResizeEdge::Bottom,
            0,
            66,
            work,
            &peers,
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(a_flush, px_rect(620, 80, 920, 300));
        assert!(
            a_flush_edges.bottom
                && !a_flush_edges.top
                && !a_flush_edges.left
                && !a_flush_edges.right
        );

        // 垂直远离 peer 时不触发水平邻接留白/紧贴吸附；但同轴边对齐仍可生效。
        let (far_no_gap, far_edges) = apply_resize_rect_with_peers(
            px_rect(1000, 700, 1300, 900),
            ResizeEdge::Left,
            -82,
            0,
            work,
            &peers,
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(far_no_gap, px_rect(918, 700, 1300, 900));
        assert_eq!(far_edges, SnappedEdges::default());

        // Y 轴邻接检测使用解析后的 final_left/final_right（而非 raw_left/raw_right）。
        let target_peer = px_rect(500, 300, 800, 520);
        let align_peer = px_rect(200, 700, 475, 900);
        let (chain_rect, chain_edges) = apply_resize_rect_with_peers(
            px_rect(100, 80, 400, 230),
            ResizeEdge::BottomRight,
            70, // raw_right=470 -> 距 target_peer 水平间距 30 > 28，但吸附 align_peer.right=475 后为 25 <= 28
            52, // raw_bottom=282 -> 吸附 target_peer.top - 12 = 288
            work,
            &[target_peer, align_peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(chain_rect, px_rect(100, 80, 475, 288));
        assert_eq!(
            chain_edges,
            SnappedEdges {
                left: false,
                top: false,
                right: true,
                bottom: true,
            }
        );
    }

    #[test]
    fn apply_resize_rect_with_peers_corner_resizes_snap_both_axes() {
        let work = px_rect(0, 0, 1920, 1080);
        let peer = px_rect(600, 300, 900, 520);
        let threshold = 16;
        let gap = 12;

        // TopLeft: X 吸附 peer 右侧 12 DIP 留白 (912)，Y 吸附 peer 顶对齐 (300)。
        let (tl_rect, tl_edges) = apply_resize_rect_with_peers(
            px_rect(1000, 380, 1300, 620),
            ResizeEdge::TopLeft,
            -82,
            -71,
            work,
            &[peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(tl_rect, px_rect(912, 300, 1300, 620));
        assert_eq!(
            tl_edges,
            SnappedEdges {
                left: true,
                top: true,
                right: false,
                bottom: false,
            }
        );

        // TopRight: X 吸附工作区右边界 (1920)，Y 吸附 peer 底边 0px 紧贴 (520)。
        let wide_peer = px_rect(1200, 300, 1900, 520);
        let (tr_rect, tr_edges) = apply_resize_rect_with_peers(
            px_rect(1400, 600, 1850, 820),
            ResizeEdge::TopRight,
            60,
            -75,
            work,
            &[wide_peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(tr_rect, px_rect(1400, 520, 1920, 820));
        assert_eq!(
            tr_edges,
            SnappedEdges {
                left: false,
                top: true,
                right: true,
                bottom: false,
            }
        );

        // BottomLeft: X 吸附工作区左边界 (0)，Y 吸附 peer 底对齐 (520)。
        let (bl_rect, bl_edges) = apply_resize_rect_with_peers(
            px_rect(100, 200, 420, 460),
            ResizeEdge::BottomLeft,
            -90,
            51,
            work,
            &[peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(bl_rect, px_rect(0, 200, 420, 520));
        assert_eq!(
            bl_edges,
            SnappedEdges {
                left: true,
                top: false,
                right: false,
                bottom: true,
            }
        );

        // BottomRight: X 吸附 peer 左边 0px 紧贴 (600)，Y 吸附工作区底边界 (1080)。
        let tall_peer = px_rect(600, 700, 900, 1020);
        let (br_rect, br_edges) = apply_resize_rect_with_peers(
            px_rect(220, 750, 540, 1010),
            ResizeEdge::BottomRight,
            56,
            60,
            work,
            &[tall_peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(br_rect, px_rect(220, 750, 600, 1080));
        assert_eq!(
            br_edges,
            SnappedEdges {
                left: false,
                top: false,
                right: true,
                bottom: true,
            }
        );
    }

    #[test]
    fn apply_resize_rect_with_peers_prefers_work_area_on_equal_distance_and_supports_alt_disable() {
        let work = px_rect(0, 0, 1920, 1080);
        let threshold = 16;
        let gap = 12;

        // 四边与 peer 平距时均优先工作区边缘。
        let near_tl_peer = px_rect(20, 20, 1900, 1060);
        let (tie_l, tie_l_edges) = apply_resize_rect_with_peers(
            px_rect(100, 200, 450, 420),
            ResizeEdge::Left,
            -90, // raw_left=10，距 work.left=0 与 peer.left=20 均为 10
            0,
            work,
            &[near_tl_peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(tie_l, px_rect(0, 200, 450, 420));
        assert!(tie_l_edges.left);

        let (tie_r, tie_r_edges) = apply_resize_rect_with_peers(
            px_rect(1400, 200, 1800, 420),
            ResizeEdge::Right,
            110, // raw_right=1910，距 work.right=1920 与 peer.right=1900 均为 10
            0,
            work,
            &[near_tl_peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(tie_r, px_rect(1400, 200, 1920, 420));
        assert!(tie_r_edges.right);

        let (tie_t, tie_t_edges) = apply_resize_rect_with_peers(
            px_rect(400, 100, 760, 420),
            ResizeEdge::Top,
            0,
            -90, // raw_top=10
            work,
            &[near_tl_peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(tie_t, px_rect(400, 0, 760, 420));
        assert!(tie_t_edges.top);

        let (tie_b, tie_b_edges) = apply_resize_rect_with_peers(
            px_rect(400, 600, 760, 960),
            ResizeEdge::Bottom,
            0,
            110, // raw_bottom=1070
            work,
            &[near_tl_peer],
            96,
            threshold,
            gap,
            MEDIA_CARD_RESIZE_BOUNDS,
        );
        assert_eq!(tie_b, px_rect(400, 600, 760, 1080));
        assert!(tie_b_edges.bottom);

        // 阈值 <= 0（按住 Alt）完全禁用吸附并返回空 SnappedEdges。
        let start = px_rect(1000, 380, 1300, 620);
        let peer = px_rect(600, 300, 900, 520);
        for disabled_t in [0, -4] {
            let (out, edges) = apply_resize_rect_with_peers(
                start,
                ResizeEdge::TopLeft,
                -82,
                -71,
                work,
                &[peer],
                96,
                disabled_t,
                gap,
                MEDIA_CARD_RESIZE_BOUNDS,
            );
            assert_eq!(out, px_rect(918, 309, 1300, 620));
            assert_eq!(edges, SnappedEdges::default());
        }
    }

    #[test]
    fn apply_resize_rect_with_peers_respects_min_max_bounds_before_snapping() {
        let work = px_rect(0, 0, 1920, 1080);
        let timer_bounds = ResizeSizeBoundsDip {
            min_width_dip: 260.0,
            min_height_dip: 184.0,
            max_width_dip: Some(520.0),
            max_height_dip: Some(360.0),
        };
        let threshold = 16;
        let gap = 12;

        // 1. 超过 max_width_dip (520) 的 peer 吸附目标被拒绝，不误亮 SnappedEdges。
        let beyond_max_peer = px_rect(600, 300, 928, 520); // right=928 => w=528 > 520
        let (max_clamped, max_edges) = apply_resize_rect_with_peers(
            px_rect(400, 300, 800, 520),
            ResizeEdge::Right,
            130,
            0,
            work,
            &[beyond_max_peer],
            96,
            threshold,
            gap,
            timer_bounds,
        );
        assert_eq!(max_clamped, px_rect(400, 300, 920, 520));
        assert_eq!(max_edges, SnappedEdges::default());

        // 恰好落在 max_width_dip 边界 (920) 的目标正常吸附并点亮。
        let exact_max_peer = px_rect(600, 300, 920, 520);
        let (at_max, at_max_edges) = apply_resize_rect_with_peers(
            px_rect(400, 300, 800, 520),
            ResizeEdge::Right,
            112,
            0,
            work,
            &[exact_max_peer],
            96,
            threshold,
            gap,
            timer_bounds,
        );
        assert_eq!(at_max, px_rect(400, 300, 920, 520));
        assert!(at_max_edges.right && !at_max_edges.left);

        // 2. 低于 min_width_dip (260) 的 peer 目标被拒绝，且不会翻转宽高。
        let below_min_peer = px_rect(450, 300, 650, 520); // right=650 => w=250 < 260
        let (min_clamped, min_edges) = apply_resize_rect_with_peers(
            px_rect(400, 300, 700, 520),
            ResizeEdge::Right,
            -90,
            0,
            work,
            &[below_min_peer],
            96,
            threshold,
            gap,
            timer_bounds,
        );
        assert_eq!(min_clamped, px_rect(400, 300, 660, 520));
        assert_eq!(min_edges, SnappedEdges::default());

        // 3. Y 轴 min_height_dip (184) 与 max_height_dip (360) 同样在吸附前拦截。
        let beyond_max_h_peer = px_rect(400, 290, 700, 668); // bottom=668 => h=368 > 360
        let (max_h_clamped, max_h_edges) = apply_resize_rect_with_peers(
            px_rect(400, 300, 700, 520),
            ResizeEdge::Bottom,
            0,
            160,
            work,
            &[beyond_max_h_peer],
            96,
            threshold,
            gap,
            timer_bounds,
        );
        assert_eq!(max_h_clamped, px_rect(400, 300, 700, 660));
        assert_eq!(max_h_edges, SnappedEdges::default());

        let below_min_h_peer = px_rect(400, 345, 700, 660); // top=345 => h=175 < 184
        let (min_h_clamped, min_h_edges) = apply_resize_rect_with_peers(
            px_rect(400, 300, 700, 520),
            ResizeEdge::Top,
            0,
            200,
            work,
            &[below_min_h_peer],
            96,
            threshold,
            gap,
            timer_bounds,
        );
        assert_eq!(min_h_clamped, px_rect(400, 336, 700, 520));
        assert_eq!(min_h_edges, SnappedEdges::default());

        // 4. 144 DPI (1.5x) 下 min/max 按比例缩放 (390..=780 x 276..=540)。
        let hi_dpi_peer = px_rect(100, 100, 890, 650); // right=890 => w=790 > 780
        let (hi_rect, hi_edges) = apply_resize_rect_with_peers(
            px_rect(100, 100, 600, 420),
            ResizeEdge::Right,
            300,
            0,
            work,
            &[hi_dpi_peer],
            144,
            threshold,
            gap,
            timer_bounds,
        );
        assert_eq!(hi_rect, px_rect(100, 100, 880, 420));
        assert_eq!(hi_edges, SnappedEdges::default());
    }
}
