//! 纯逻辑可复用积木层（零 Win32 依赖）：按 `af-skin` Token 拼装 `af-render` 绘制命令、布局与命中矩形。
#![forbid(unsafe_code)]

mod action_control;
mod cover_box;
mod cover_progress;
mod icon_button;
mod lyric_view;
mod marquee_text;
mod metrics_view;
mod spectrum_view;
mod surface_frame;
mod timer_view;
mod track_text;
pub mod ui;

pub use action_control::{ActionControl, GestureBinding, HoverTip, WheelRoute, route_wheel};

pub use cover_box::{
    CoverAdaptivePolicy, CoverAlign, CoverBox, CoverBoxLayout, CoverFit, adaptive_cover_rect,
    adaptive_cover_size, adaptive_cover_size_from_aspect, cover_aspect_from_size,
};
pub use cover_progress::{
    CoverHoverKind, CoverProgressKind, draw_cover_progress_fill, draw_cover_progress_fill_adaptive,
    draw_cover_progress_line, draw_cover_progress_line_adaptive, draw_cover_progress_line_on_edge,
    draw_hover_off_overlay, draw_no_media_note, draw_pause_scrim,
};
pub use icon_button::{ButtonMotion, IconButton};
pub use lyric_view::{
    LyricEffectConfig, LyricFillStyle, LyricHighlightGranularity, LyricLineHit, LyricMotionStyle,
    LyricStyle, LyricView, LyricWordEffectKind, TaskbarLyricTune, resolve_lyric_colors,
    resolve_lyric_colors_on_bg,
};
pub use marquee_text::{
    MarqueeState, MarqueeTrackLayout, MarqueeTrackText, TrackAlign, TrackLayoutMode,
    measure_text_width_dip,
};
pub use metrics_view::{
    MetricDisplayStyle, MetricItemKind, MetricLayout, MetricSample, MetricsView,
};
pub use spectrum_view::{
    SIRI_WAVE_WGSL, SpectrumColorMode, SpectrumKind, SpectrumOrientation, SpectrumRole,
    SpectrumState, SpectrumStyleParams, SpectrumView, shape_spectrum_level,
    soft_limit_spectrum_level,
};
pub use surface_frame::{SurfaceFrame, SurfaceFrameLayout};
pub use timer_view::{
    TaskbarTimerView, TimerDisplayData, build_taskbar_timer_control, format_timer_digits,
    next_timer_tick_delay_ms, resolve_timer_display, timer_status_color,
};
pub use track_text::{TrackText, TrackTextLayout};

use af_render::Color;
pub(crate) use af_render::with_alpha;
use af_skin::Skin;

/// 按比例缩放颜色原有 alpha 通道。
pub(crate) fn scale_alpha(color: Color, factor: f32) -> Color {
    let f = if factor.is_finite() {
        factor.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let alpha = (f32::from(color[3]) * f).round().clamp(0.0, 255.0) as u8;
    with_alpha(color, alpha)
}

/// 在直通 sRGB 空间线性混合两种颜色的 RGB 通道（输出不透明 alpha）。
pub(crate) fn blend_rgb(a: Color, b: Color, t: f32) -> Color {
    let k = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mix = |x: u8, y: u8| -> u8 {
        (f32::from(x) * (1.0 - k) + f32::from(y) * k)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2]), 255]
}

/// 高对比模式下的次级实体填充色，避免半透明叠加泛白且与前景保持区分。
pub(crate) fn hc_subtle_fill(skin: &Skin) -> Color {
    if skin.colors.progress_track != skin.colors.foreground {
        skin.colors.progress_track
    } else {
        skin.colors.muted
    }
}

/// 逻辑像素取整，避免文字与 1px 描边落在半像素边界。
pub(crate) fn snap_dip(v: f32) -> f32 {
    v.round()
}
