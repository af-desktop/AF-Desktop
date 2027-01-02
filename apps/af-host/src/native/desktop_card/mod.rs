//! 桌面媒体卡单一实现：纯布局（`layout`）、共享绘制（`render`）、
//! 常驻宿主（`host`）、演示窗口（`demo`）与离屏导出（`export`）。

mod ambient;
mod demo;
mod export;
mod host;
mod input_hooks;
mod layout;
mod motion;
mod progress;
mod render;

use std::time::Duration;

use af_contract::lyrics::State as LyricsState;
use af_lyrics::Content as LyricsContent;
use af_motion::MotionPolicy;
use windows::Win32::{
    Foundation::RECT,
    UI::{
        HiDpi::GetDpiForSystem,
        WindowsAndMessaging::{
            SPI_GETCLIENTAREAANIMATION, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
            SystemParametersInfoW,
        },
    },
};

pub(super) use ambient::AmbientCoverGlowVisuals;
pub(super) use export::{export, parse_export_args};
pub(super) use host::{DesktopMediaCard, desktop_lyric_style};
pub(super) use layout::{
    COMPACT_HEIGHT_DIP, COMPACT_WIDTH_DIP, CONTROL_COUNT, CardLayout, EDGE_SNAP_THRESHOLD_DIP,
    LYRICS_HEIGHT_DIP, LYRICS_WIDTH_DIP, PixelRect, ResizeEdge, SnappedEdges,
    clamp_rect_to_work_area, compute_layout_at, hit_resize_edge,
};
#[cfg(test)]
pub(super) use layout::{
    CardControlId, ControlSlot, build_media_action_controls, build_quick_action_controls,
    quick_action_rects,
};
#[allow(unused_imports)]
pub(super) use layout::{
    MEDIA_CARD_RESIZE_BOUNDS, PEER_CARD_GAP_DIP, ResizeSizeBoundsDip, apply_resize_rect_with_peers,
    avoid_peer_overlap_rect, snap_drag_rect_with_peers,
};
pub(super) use progress::{ProgressBarVisuals, ProgressDisplayMode};
pub(super) use render::{
    CardContent, ControlVisuals, MiniSpectrumVisuals, draw_card_contents_into, draw_card_into,
    rasterize_control_icons, rasterize_placeholder_icon,
};

pub(super) fn run_demo(duration: Option<Duration>) -> Result<(), String> {
    demo::run(duration)
}

pub(super) fn primary_work_area() -> RECT {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 1280,
        bottom: 720,
    };
    // SAFETY: 只读查询主屏工作区边界。
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&raw mut rect).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    rect
}

pub(super) fn primary_dpi() -> u32 {
    // SAFETY: 读取系统主 DPI，失败时回退 96。
    let dpi = unsafe { GetDpiForSystem() };
    if dpi >= 96 { dpi } else { 96 }
}

pub(super) fn read_motion_policy() -> MotionPolicy {
    let mut enabled: i32 = 1;
    // SAFETY: 只读查询 Windows「显示动画」无障碍设置。
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    if ok && enabled == 0 {
        MotionPolicy::Reduced
    } else {
        MotionPolicy::Standard
    }
}

pub(super) fn lyrics_status_label(
    state: &LyricsState,
    doc: Option<&af_lyrics::Document>,
) -> &'static str {
    if let Some(d) = doc {
        return match d.content {
            LyricsContent::Instrumental => "纯音乐，请欣赏",
            LyricsContent::CreditsOnly => "仅含制作人员信息",
            LyricsContent::ConfirmedNoLyrics | LyricsContent::Missing => "暂无歌词",
            LyricsContent::Lyrics => "",
        };
    }
    match state {
        LyricsState::Disabled => "歌词服务未启用",
        LyricsState::Idle => "等待播放音乐…",
        LyricsState::Pending | LyricsState::WorkerBusy => "正在获取歌词…",
        LyricsState::Paused => "播放已暂停",
        LyricsState::CoolingDown { .. } => "正在重试获取歌词…",
        LyricsState::Exhausted | LyricsState::ConfirmedNoLyrics => "暂无歌词",
        LyricsState::Available { content, .. } => match content {
            LyricsContent::Instrumental => "纯音乐，请欣赏",
            LyricsContent::CreditsOnly => "仅含制作人员信息",
            _ => "暂无歌词",
        },
    }
}
