//! 桌面计时器卡片单一实现：纯布局（`layout`）、共享绘制（`render`）与常驻宿主（`host`）。

mod host;
mod layout;
mod render;

#[allow(unused_imports)]
pub(in crate::native) use host::{DesktopTimerCard, TimerCardHoverTip, TimerCardTickResult};
#[allow(unused_imports)]
pub(in crate::native) use layout::{
    ACTION_COUNT, DEFAULT_HEIGHT_DIP, DEFAULT_ORIGIN_X_DIP, DEFAULT_ORIGIN_Y_DIP,
    DEFAULT_WIDTH_DIP, MAX_HEIGHT_DIP, MAX_WIDTH_DIP, MIN_HEIGHT_DIP, MIN_WIDTH_DIP, QUICK_COUNT,
    TAB_COUNT, TIMER_CARD_ID, TimerCardControlId, TimerCardLayout, TimerCardModeTab,
    TimerControlSlot, TimerQuickSlot, build_timer_card_controls, clamp_timer_rect_size,
    compute_timer_layout_at, resolve_initial_timer_rect, resolve_initial_timer_rect_avoiding_peers,
    timer_mode_tab_for_mode,
};
#[allow(unused_imports)]
pub(in crate::native) use render::{
    TimerCardContent, TimerCardRenderer, TimerControlVisuals, draw_timer_card_into,
    format_timer_caption, rasterize_timer_control_icons,
};
