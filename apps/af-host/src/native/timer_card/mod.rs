//! 桌面计时器卡片单一实现：纯布局（`layout`）、计次与预设（`laps`）、弹簧动效（`motion`）、共享绘制（`render`）与常驻宿主（`host`）。

mod controls;
mod host;
mod laps;
mod layout;
#[cfg(test)]
mod layout_tests;
mod motion;
mod render;
mod render_extras;

#[allow(unused_imports)]
pub(in crate::native) use controls::build_timer_card_controls;
#[allow(unused_imports)]
pub(in crate::native) use host::{DesktopTimerCard, TimerCardHoverTip, TimerCardTickResult};
#[allow(unused_imports)]
pub(in crate::native) use laps::{
    LapEntry, LapRecorder, PRESET_TASK_LABELS, QUICK_PRESET_COUNT, QUICK_PRESET_LABELS,
    QUICK_PRESET_MINUTES, format_lap_time, next_task_label,
};
#[allow(unused_imports)]
pub(in crate::native) use layout::{
    ACTION_COUNT, DEFAULT_HEIGHT_DIP, DEFAULT_ORIGIN_X_DIP, DEFAULT_ORIGIN_Y_DIP,
    DEFAULT_WIDTH_DIP, MAX_HEIGHT_DIP, MAX_WIDTH_DIP, MIN_HEIGHT_DIP, MIN_WIDTH_DIP, QUICK_COUNT,
    TAB_COUNT, TIMER_CARD_ID, TimerCardControlId, TimerCardLayout, TimerCardModeTab,
    TimerControlSlot, TimerQuickSlot, clamp_timer_rect_size, compute_timer_layout_at,
    compute_timer_layout_for_mode, resolve_initial_timer_rect,
    resolve_initial_timer_rect_avoiding_peers, timer_mode_tab_for_mode,
};
#[allow(unused_imports)]
pub(in crate::native) use motion::{
    TimerCardMotion, TimerMotionSnapshot, TimerMotionTargets, viewport_edge_alpha,
};
#[allow(unused_imports)]
pub(in crate::native) use render::{
    TimerCardContent, TimerCardRenderer, TimerControlVisuals, draw_timer_card_into,
    format_next_phase_preview, format_timer_caption, rasterize_timer_control_icons,
};
