//! 桌面计时器卡片纯布局、控件契约与初始位置计算（零 Win32 依赖）。

use af_contract::{
    settings::DesktopCardPlacement,
    timer::{Mode, PomodoroConfig},
};
use af_render::Rect as DipRect;
use af_skin::{IconId, Skin};
use af_widgets::{
    ActionControl, GestureBinding, HoverTip, IconButton, SurfaceFrame, TimerDisplayData,
};

use crate::native::desktop_card::{
    PEER_CARD_GAP_DIP, PixelRect, ResizeEdge, avoid_peer_overlap_rect, clamp_rect_to_work_area,
};

pub(in crate::native) const TIMER_CARD_ID: &str = "timer_card";
pub(in crate::native) const DEFAULT_WIDTH_DIP: f32 = 320.0;
pub(in crate::native) const DEFAULT_HEIGHT_DIP: f32 = 216.0;
pub(in crate::native) const DEFAULT_ORIGIN_X_DIP: f32 = 500.0;
pub(in crate::native) const DEFAULT_ORIGIN_Y_DIP: f32 = 24.0;
pub(in crate::native) const MIN_WIDTH_DIP: f32 = 260.0;
pub(in crate::native) const MIN_HEIGHT_DIP: f32 = 184.0;
pub(in crate::native) const MAX_WIDTH_DIP: f32 = 520.0;
pub(in crate::native) const MAX_HEIGHT_DIP: f32 = 360.0;
pub(in crate::native) const TAB_COUNT: usize = 3;
pub(in crate::native) const QUICK_COUNT: usize = 2;
pub(in crate::native) const ACTION_COUNT: usize = 4;

const RESIZE_CORNER_HIT_DIP: f32 = 12.0;
const DIGITS_MIN_DIP: f32 = 24.0;
const DIGITS_MAX_DIP: f32 = 44.0;
const DIGITS_SCALE_FACTOR: f32 = 2.25;
const MIN_HIT_DIP: f32 = 28.0;
const TAB_BASE_FONT_DIP: f32 = 11.5;
const TAB_MAX_SCALE: f32 = 1.08;

/// 桌面计时器卡片顶部模式切换标签。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(usize)]
pub(in crate::native) enum TimerCardModeTab {
    Countdown = 0,
    Pomodoro = 1,
    Stopwatch = 2,
}

impl TimerCardModeTab {
    pub(in crate::native) const ALL: [Self; TAB_COUNT] =
        [Self::Countdown, Self::Pomodoro, Self::Stopwatch];

    pub(in crate::native) const fn index(self) -> usize {
        self as usize
    }

    pub(in crate::native) const fn label(self) -> &'static str {
        match self {
            Self::Countdown => "倒计时",
            Self::Pomodoro => "番茄钟",
            Self::Stopwatch => "正计时",
        }
    }

    pub(in crate::native) const fn icon(self) -> IconId {
        match self {
            Self::Countdown => IconId::Timer,
            Self::Pomodoro => IconId::Repeat,
            Self::Stopwatch => IconId::Timer,
        }
    }

    pub(in crate::native) fn default_mode(self) -> Mode {
        match self {
            Self::Countdown => Mode::default(),
            Self::Pomodoro => Mode::Pomodoro(PomodoroConfig::default()),
            Self::Stopwatch => Mode::Stopwatch,
        }
    }

    pub(in crate::native) const fn from_mode(mode: Mode) -> Self {
        match mode {
            Mode::Countdown { .. } => Self::Countdown,
            Mode::Pomodoro(_) => Self::Pomodoro,
            Mode::Stopwatch => Self::Stopwatch,
        }
    }
}

/// 匹配合同 `Mode` 对应的桌面计时器卡片标签页。
pub(in crate::native) const fn timer_mode_tab_for_mode(mode: Mode) -> TimerCardModeTab {
    TimerCardModeTab::from_mode(mode)
}

/// 顶部右上角透明快捷按钮槽位（次级 `0.80×` 图标比例）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(usize)]
pub(in crate::native) enum TimerQuickSlot {
    Pin = 0,
    Close = 1,
}

impl TimerQuickSlot {
    pub(in crate::native) const ALL: [Self; QUICK_COUNT] = [Self::Pin, Self::Close];

    pub(in crate::native) const fn index(self) -> usize {
        self as usize
    }

    pub(in crate::native) const fn icon(self) -> IconId {
        match self {
            Self::Pin => IconId::Pin,
            Self::Close => IconId::Close,
        }
    }
}

/// 底部统一透明操作栏槽位（主 `button_icon_dip` 图标尺寸，零蓝底）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(usize)]
pub(in crate::native) enum TimerControlSlot {
    Reset = 0,
    ToggleRun = 1,
    SkipPhase = 2,
    Presets = 3,
}

impl TimerControlSlot {
    pub(in crate::native) const ALL: [Self; ACTION_COUNT] =
        [Self::Reset, Self::ToggleRun, Self::SkipPhase, Self::Presets];

    pub(in crate::native) const fn index(self) -> usize {
        self as usize
    }

    pub(in crate::native) const fn icon(self, is_running: bool) -> IconId {
        match self {
            Self::Reset => IconId::Refresh,
            Self::ToggleRun => {
                if is_running {
                    IconId::Pause
                } else {
                    IconId::Play
                }
            }
            Self::SkipPhase => IconId::Next,
            Self::Presets => IconId::Timer,
        }
    }
}

/// 桌面计时器卡片全部交互控件统一标识。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(in crate::native) enum TimerCardControlId {
    Tab(TimerCardModeTab),
    Quick(TimerQuickSlot),
    Action(TimerControlSlot),
}

/// 桌面计时器卡片纯几何布局（单位：DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) struct TimerCardLayout {
    pub outer: DipRect,
    pub content: DipRect,
    pub outer_radius_dip: f32,
    pub control_radius_dip: f32,
    pub tab_rects: [DipRect; TAB_COUNT],
    pub quick_rects: [DipRect; QUICK_COUNT],
    pub caption_rect: DipRect,
    pub digits_rect: DipRect,
    pub progress_rect: DipRect,
    pub action_rects: [DipRect; ACTION_COUNT],
    pub action_icon_dip: f32,
    pub quick_icon_dip: f32,
    pub tab_font_dip: f32,
    pub caption_font_dip: f32,
    pub digits_font_dip: f32,
}

/// 以原点 `(0, 0)` 计算桌面计时器卡片布局；间距、圆角、图标与字号全部源自 `af_skin::Skin`。
pub(super) fn compute_timer_layout(size_dip: [f32; 2], skin: &Skin) -> TimerCardLayout {
    compute_timer_layout_at([0.0, 0.0], size_dip, skin)
}

/// 在指定逻辑原点计算桌面计时器卡片布局（实机宿主与离屏导出共用同一份几何）。
pub(in crate::native) fn compute_timer_layout_at(
    origin_dip: [f32; 2],
    size_dip: [f32; 2],
    skin: &Skin,
) -> TimerCardLayout {
    let outer = DipRect::new(
        origin_dip[0],
        origin_dip[1],
        size_dip[0].max(0.0),
        size_dip[1].max(0.0),
    );
    let outer_radius_dip = skin.radius.card_dip;
    let control_radius_dip = skin.radius.md_dip.min(outer_radius_dip);
    // 至少保留 12 DIP 内边距以避开 6 DIP 边缘与 12 DIP 角落缩放热区。
    let pad = skin.spacing.md_dip.max(RESIZE_CORNER_HIT_DIP);
    let sf = SurfaceFrame::new(outer)
        .corner_radius(outer_radius_dip)
        .padding(pad)
        .layout(skin);
    let content = sf.content;

    let gap_xs = skin.spacing.xs_dip.max(2.0);
    let gap_sm = skin.spacing.sm_dip.max(4.0);

    // 右上角快捷按钮：次级 0.80x 图标比例，热区 >= (icon + 8).max(28) DIP。
    let quick_icon_dip = skin.controls.secondary_icon_dip();
    let quick_btn = (quick_icon_dip + 8.0).max(MIN_HIT_DIP).round();
    let quick_total_w = quick_btn * QUICK_COUNT as f32 + gap_xs * (QUICK_COUNT - 1) as f32;
    let top_h = quick_btn.max(MIN_HIT_DIP);
    let top_y = content.y.round();

    let mut quick_rects = [DipRect::new(0.0, 0.0, 0.0, 0.0); QUICK_COUNT];
    let quick_start_x = (content.x + content.w - quick_total_w)
        .max(content.x)
        .round();
    for (i, rect) in quick_rects.iter_mut().enumerate() {
        *rect = DipRect::new(
            (quick_start_x + i as f32 * (quick_btn + gap_xs)).round(),
            top_y,
            quick_btn,
            top_h,
        );
    }

    // 左上角 3 枚模式标签：高度 >= 28 DIP，与右上角快捷区严格留出间距。
    let tab_gap = gap_xs;
    let tab_avail_w = (quick_start_x - gap_sm - content.x).max(0.0);
    let raw_tab_w = ((tab_avail_w - tab_gap * (TAB_COUNT - 1) as f32) / TAB_COUNT as f32).floor();
    let tab_w = raw_tab_w.max(0.0);
    let mut tab_rects = [DipRect::new(0.0, 0.0, 0.0, 0.0); TAB_COUNT];
    for (i, rect) in tab_rects.iter_mut().enumerate() {
        *rect = DipRect::new(
            (content.x + i as f32 * (tab_w + tab_gap)).round(),
            top_y,
            tab_w,
            top_h,
        );
    }

    // 底部 4 枚均匀分布的透明控制按钮：主 button_icon_dip，热区 >= (icon + 8).max(28) DIP。
    let action_icon_dip = skin.controls.button_icon_dip();
    let action_btn = (action_icon_dip + 8.0).max(MIN_HIT_DIP).round();
    let action_y = (content.y + content.h - action_btn)
        .max(top_y + top_h)
        .round();
    let action_total_w = action_btn * ACTION_COUNT as f32;
    let action_gap = if content.w > action_total_w {
        ((content.w - action_total_w) / (ACTION_COUNT + 1) as f32).floor()
    } else {
        0.0
    };
    let action_start_x = if content.w > action_total_w {
        (content.x + action_gap).round()
    } else {
        content.x.round()
    };
    let action_step = if content.w > action_total_w {
        action_btn + action_gap
    } else {
        (content.w / ACTION_COUNT as f32).max(1.0)
    };
    let mut action_rects = [DipRect::new(0.0, 0.0, 0.0, 0.0); ACTION_COUNT];
    for (i, rect) in action_rects.iter_mut().enumerate() {
        let btn_w = if content.w > action_total_w {
            action_btn
        } else {
            action_step
        };
        *rect = DipRect::new(
            (action_start_x + i as f32 * action_step).round(),
            action_y,
            btn_w,
            action_btn,
        );
    }

    // 中部垂直区域：阶段/轮次说明 + 等宽大数字 + 4 DIP 圆角进度条（严格受限于 center_h，高缩放下绝不与底栏重叠）。
    let center_top = (top_y + top_h + gap_sm).round();
    let center_bottom = (action_y - gap_sm).max(center_top).round();
    let center_h = (center_bottom - center_top).max(0.0);

    // 顶部 3 枚模式标签设安全缩放上限（<= 1.08×）并按真实 tab_w 自动收敛字号，确保 3 字中文永不坍缩为 `...`。
    let tab_width_cap = ((tab_w - 6.0).max(16.0) / 3.3).max(8.5);
    let tab_font_dip = skin
        .typography
        .caption_dip
        .min(TAB_BASE_FONT_DIP * TAB_MAX_SCALE)
        .min(tab_width_cap)
        .min((top_h * 0.56).max(8.5))
        .max(8.5);

    let progress_h = skin
        .controls
        .slider_track_height_dip
        .max(4.0)
        .min((center_h * 0.14).max(2.0));
    let mut caption_font_dip = skin.typography.caption_dip.min(15.0);
    let mut caption_h = (caption_font_dip * 1.32).ceil();
    let mut caption_digits_gap = gap_xs;
    let mut digits_progress_gap = gap_sm;

    let preferred_digits = (skin.typography.card_title_dip * DIGITS_SCALE_FACTOR)
        .clamp(DIGITS_MIN_DIP, DIGITS_MAX_DIP);
    let width_cap = (content.w * 0.16).max(DIGITS_MIN_DIP);

    let min_digits_h = 18.0_f32.min((center_h * 0.48).max(1.0));
    if caption_h + caption_digits_gap + min_digits_h + digits_progress_gap + progress_h > center_h {
        caption_digits_gap = (gap_xs * 0.5).clamp(1.0, 2.0);
        digits_progress_gap = (gap_sm * 0.5).clamp(2.0, 4.0);
        let max_caption_h =
            (center_h - progress_h - caption_digits_gap - digits_progress_gap - min_digits_h)
                .max(10.0)
                .min(caption_h);
        caption_h = max_caption_h.floor().max(1.0);
        caption_font_dip = caption_font_dip.min((caption_h / 1.25).max(8.5));
    }

    let height_budget =
        (center_h - caption_h - progress_h - caption_digits_gap - digits_progress_gap).max(1.0);
    let height_cap = (height_budget / 1.18).floor().max(10.0);
    let digits_font_dip = preferred_digits.min(width_cap).min(height_cap).max(10.0);
    let digits_h = (digits_font_dip * 1.18).ceil().min(height_budget).max(1.0);

    let block_h = caption_h + caption_digits_gap + digits_h + digits_progress_gap + progress_h;
    let start_y = (center_top + ((center_h - block_h) * 0.5).max(0.0)).round();

    let caption_rect = DipRect::new(content.x, start_y, content.w, caption_h);
    let digits_y = (start_y + caption_h + caption_digits_gap).round();
    let digits_rect = DipRect::new(content.x, digits_y, content.w, digits_h);
    let progress_y = (digits_y + digits_h + digits_progress_gap)
        .min((center_bottom - progress_h).max(center_top))
        .round();
    let progress_rect = DipRect::new(content.x, progress_y, content.w, progress_h);

    TimerCardLayout {
        outer,
        content,
        outer_radius_dip,
        control_radius_dip,
        tab_rects,
        quick_rects,
        caption_rect,
        digits_rect,
        progress_rect,
        action_rects,
        action_icon_dip,
        quick_icon_dip,
        tab_font_dip,
        caption_font_dip,
        digits_font_dip,
    }
}

/// 构建桌面计时器卡片全部 `ActionControl` 元数据与动态双级 `HoverTip`。
pub(in crate::native) fn build_timer_card_controls(
    layout: &TimerCardLayout,
    active_tab: TimerCardModeTab,
    pinned: bool,
    display: &TimerDisplayData,
) -> Vec<ActionControl<TimerCardControlId>> {
    let mut controls = Vec::with_capacity(TAB_COUNT + QUICK_COUNT + ACTION_COUNT);

    for tab in TimerCardModeTab::ALL {
        let is_active = tab == active_tab;
        let tip = match tab {
            TimerCardModeTab::Countdown => HoverTip::toggle(
                is_active,
                "倒计时（当前模式）",
                "切换至倒计时",
                "单击切换倒计时模式",
            ),
            TimerCardModeTab::Pomodoro => HoverTip::toggle(
                is_active,
                "番茄钟（当前模式）",
                "切换至番茄钟",
                "单击切换番茄钟模式",
            ),
            TimerCardModeTab::Stopwatch => HoverTip::toggle(
                is_active,
                "正计时（当前模式）",
                "切换至正计时",
                "单击切换正计时模式",
            ),
        };
        controls.push(
            ActionControl::new(
                TimerCardControlId::Tab(tab),
                layout.tab_rects[tab.index()],
                tab.icon(),
                tip,
                GestureBinding::click_only(),
            )
            .active(is_active),
        );
    }

    for slot in TimerQuickSlot::ALL {
        let (tip, active) = match slot {
            TimerQuickSlot::Pin => (
                HoverTip::toggle(pinned, "取消置顶", "置顶卡片", "单击切换窗口置顶"),
                pinned,
            ),
            TimerQuickSlot::Close => (
                HoverTip::new("关闭计时器卡片", "单击隐藏卡片，可在设置或右键重新开启"),
                false,
            ),
        };
        controls.push(
            ActionControl::new(
                TimerCardControlId::Quick(slot),
                layout.quick_rects[slot.index()],
                slot.icon(),
                tip,
                GestureBinding::click_only(),
            )
            .active(active),
        );
    }

    for slot in TimerControlSlot::ALL {
        let (tip, gestures, disabled) = match slot {
            TimerControlSlot::Reset => (
                HoverTip::new("重置计时", "单击重置当前计时器进度"),
                GestureBinding::click_only(),
                false,
            ),
            TimerControlSlot::ToggleRun => {
                if display.is_stopwatch {
                    (
                        HoverTip::toggle(
                            display.is_running,
                            "暂停正计时",
                            "开始正计时",
                            "单击开始或暂停正计时",
                        ),
                        GestureBinding::click_only(),
                        false,
                    )
                } else {
                    (
                        HoverTip::toggle(
                            display.is_running,
                            "暂停计时",
                            "开始计时",
                            "单击开始/暂停 · 滚轮 ±1 分钟",
                        ),
                        GestureBinding::click_and_wheel(),
                        false,
                    )
                }
            }
            TimerControlSlot::SkipPhase => {
                if display.is_pomodoro {
                    (
                        HoverTip::new("跳过当前阶段", "单击进入下一番茄钟阶段"),
                        GestureBinding::click_only(),
                        false,
                    )
                } else {
                    (
                        HoverTip::new("跳过阶段（仅番茄钟）", "切换到番茄钟模式后可用"),
                        GestureBinding::click_only(),
                        true,
                    )
                }
            }
            TimerControlSlot::Presets => (
                HoverTip::new("预设与菜单", "单击打开预设时长与计时器选项"),
                GestureBinding::click_only(),
                false,
            ),
        };
        controls.push(
            ActionControl::new(
                TimerCardControlId::Action(slot),
                layout.action_rects[slot.index()],
                slot.icon(display.is_running),
                tip,
                gestures,
            )
            .disabled(disabled),
        );
    }

    controls
}

pub(super) fn hit_timer_tab(
    rects: &[DipRect; TAB_COUNT],
    point_dip: [f32; 2],
) -> Option<TimerCardModeTab> {
    TimerCardModeTab::ALL
        .into_iter()
        .find(|&tab| IconButton::hit_test(rects[tab.index()], point_dip))
}

pub(super) fn hit_timer_quick(
    rects: &[DipRect; QUICK_COUNT],
    point_dip: [f32; 2],
) -> Option<TimerQuickSlot> {
    TimerQuickSlot::ALL
        .into_iter()
        .find(|&slot| IconButton::hit_test(rects[slot.index()], point_dip))
}

pub(super) fn hit_timer_action(
    rects: &[DipRect; ACTION_COUNT],
    point_dip: [f32; 2],
) -> Option<TimerControlSlot> {
    TimerControlSlot::ALL
        .into_iter()
        .find(|&slot| IconButton::hit_test(rects[slot.index()], point_dip))
}

/// 将缩放结果矩形尺寸夹取至计时器卡片 `[MIN..=MAX]` 范围并保持对边锚定，最后夹取入工作区。
pub(in crate::native) fn clamp_timer_rect_size(
    rect: PixelRect,
    work_area: PixelRect,
    dpi: u32,
    edge: Option<ResizeEdge>,
) -> PixelRect {
    let scale = dpi.max(96) as f32 / 96.0;
    let work_w = work_area.right.saturating_sub(work_area.left).max(1);
    let work_h = work_area.bottom.saturating_sub(work_area.top).max(1);
    let min_w = ((MIN_WIDTH_DIP * scale).round() as i32).max(1).min(work_w);
    let max_w = ((MAX_WIDTH_DIP * scale).round() as i32)
        .max(min_w)
        .min(work_w);
    let min_h = ((MIN_HEIGHT_DIP * scale).round() as i32).max(1).min(work_h);
    let max_h = ((MAX_HEIGHT_DIP * scale).round() as i32)
        .max(min_h)
        .min(work_h);

    let cur_w = rect.right.saturating_sub(rect.left);
    let cur_h = rect.bottom.saturating_sub(rect.top);
    let clamped_w = cur_w.clamp(min_w, max_w);
    let clamped_h = cur_h.clamp(min_h, max_h);

    let (left, right) = match edge {
        Some(ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft) => {
            (rect.right.saturating_sub(clamped_w), rect.right)
        }
        _ => (rect.left, rect.left.saturating_add(clamped_w)),
    };
    let (top, bottom) = match edge {
        Some(ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight) => {
            (rect.bottom.saturating_sub(clamped_h), rect.bottom)
        }
        _ => (rect.top, rect.top.saturating_add(clamped_h)),
    };

    clamp_rect_to_work_area(
        PixelRect {
            left,
            top,
            right,
            bottom,
        },
        work_area,
    )
}

/// 计算桌面计时器卡片初始物理矩形（缺省落于 `(500, 24)` DIP，避开默认媒体卡）。
pub(in crate::native) fn resolve_initial_timer_rect(
    saved: Option<&DesktopCardPlacement>,
    work_area: PixelRect,
    dpi: u32,
) -> (PixelRect, bool) {
    let scale = dpi.max(96) as f32 / 96.0;
    let work_w_dip = work_area.right.saturating_sub(work_area.left).max(1) as f32 / scale;
    let work_h_dip = work_area.bottom.saturating_sub(work_area.top).max(1) as f32 / scale;
    if let Some(placement) = saved {
        let w_dip = sanitize_dip(
            placement.width_dip,
            DEFAULT_WIDTH_DIP,
            MIN_WIDTH_DIP,
            MAX_WIDTH_DIP.min(work_w_dip),
        );
        let h_dip = sanitize_dip(
            placement.height_dip,
            DEFAULT_HEIGHT_DIP,
            MIN_HEIGHT_DIP,
            MAX_HEIGHT_DIP.min(work_h_dip),
        );
        let x_dip = if placement.x_dip.is_finite() {
            placement.x_dip
        } else {
            DEFAULT_ORIGIN_X_DIP
        };
        let y_dip = if placement.y_dip.is_finite() {
            placement.y_dip
        } else {
            DEFAULT_ORIGIN_Y_DIP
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
        return (clamp_rect_to_work_area(rect, work_area), placement.pinned);
    }

    let left = work_area
        .left
        .saturating_add((DEFAULT_ORIGIN_X_DIP * scale).round() as i32);
    let top = work_area
        .top
        .saturating_add((DEFAULT_ORIGIN_Y_DIP * scale).round() as i32);
    let rect = PixelRect {
        left,
        top,
        right: left.saturating_add((DEFAULT_WIDTH_DIP * scale).round() as i32),
        bottom: top.saturating_add((DEFAULT_HEIGHT_DIP * scale).round() as i32),
    };
    (clamp_rect_to_work_area(rect, work_area), false)
}

/// 计算桌面计时器卡片初始物理矩形并避让其他桌面卡片：
/// - 有 `saved` 时使用高阈值 `0.85` 仅防近乎完全重叠；
/// - 无 `saved` 时使用 `0.15` 保证双卡首次同屏自动错开不重叠。
#[allow(dead_code)]
pub(in crate::native) fn resolve_initial_timer_rect_avoiding_peers(
    saved: Option<&DesktopCardPlacement>,
    work_area: PixelRect,
    dpi: u32,
    peers: &[PixelRect],
) -> (PixelRect, bool) {
    let (rect, pinned) = resolve_initial_timer_rect(saved, work_area, dpi);
    let scale = dpi.max(96) as f32 / 96.0;
    let gap_px = (PEER_CARD_GAP_DIP * scale).round().max(1.0) as i32;
    let overlap_threshold = if saved.is_some() { 0.85 } else { 0.15 };
    let adjusted = avoid_peer_overlap_rect(rect, peers, work_area, gap_px, overlap_threshold);
    (adjusted, pinned)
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
    use af_contract::timer::Snapshot;
    use af_skin::BuiltinSkinId;
    use af_widgets::resolve_timer_display;

    use super::*;

    fn rects_overlap(a: DipRect, b: DipRect) -> bool {
        a.x < b.x + b.w - 0.5
            && a.x + a.w > b.x + 0.5
            && a.y < b.y + b.h - 0.5
            && a.y + a.h > b.y + 0.5
    }

    fn px_rects_overlap(a: PixelRect, b: PixelRect) -> bool {
        a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
    }

    #[test]
    fn layout_bounds_non_overlapping_and_min_hit_across_sizes_and_icon_scales() {
        for skin_id in BuiltinSkinId::ALL {
            for icon_dip in [14.0_f32, 20.0, 26.0] {
                let mut skin = Skin::builtin(skin_id);
                skin.apply_button_icon_size_dip(icon_dip);
                for size in [
                    [MIN_WIDTH_DIP, MIN_HEIGHT_DIP],
                    [DEFAULT_WIDTH_DIP, DEFAULT_HEIGHT_DIP],
                    [MAX_WIDTH_DIP, MAX_HEIGHT_DIP],
                ] {
                    let layout = compute_timer_layout_at([12.0, 16.0], size, &skin);
                    let outer = layout.outer;

                    // 全部快捷按钮与底部控制按钮满足 >= 28 DIP 最小热区且在卡片边界内。
                    let mut all_rects: Vec<DipRect> = Vec::new();
                    for r in layout.tab_rects {
                        assert!(r.h >= MIN_HIT_DIP, "tab height < 28 DIP: {r:?}");
                        assert!(r.x >= outer.x && r.x + r.w <= outer.x + outer.w + 0.5);
                        assert!(r.y >= outer.y && r.y + r.h <= outer.y + outer.h + 0.5);
                        all_rects.push(r);
                    }
                    for r in layout.quick_rects {
                        assert!(
                            r.w >= MIN_HIT_DIP && r.h >= MIN_HIT_DIP,
                            "quick < 28 DIP: {r:?}"
                        );
                        assert!(r.x >= outer.x && r.x + r.w <= outer.x + outer.w + 0.5);
                        assert!(r.y >= outer.y && r.y + r.h <= outer.y + outer.h + 0.5);
                        all_rects.push(r);
                    }
                    for r in [
                        layout.caption_rect,
                        layout.digits_rect,
                        layout.progress_rect,
                    ] {
                        assert!(r.x >= outer.x && r.x + r.w <= outer.x + outer.w + 0.5);
                        assert!(r.y >= outer.y && r.y + r.h <= outer.y + outer.h + 0.5);
                        all_rects.push(r);
                    }
                    for r in layout.action_rects {
                        assert!(
                            r.w >= MIN_HIT_DIP && r.h >= MIN_HIT_DIP,
                            "action < 28 DIP at {size:?}, icon {icon_dip}: {r:?}"
                        );
                        assert!(r.x >= outer.x && r.x + r.w <= outer.x + outer.w + 0.5);
                        assert!(r.y >= outer.y && r.y + r.h <= outer.y + outer.h + 0.5);
                        all_rects.push(r);
                    }
                    assert!((layout.progress_rect.h - 4.0).abs() < f32::EPSILON);

                    // 任意两块区域互不重叠。
                    for i in 0..all_rects.len() {
                        for j in (i + 1)..all_rects.len() {
                            assert!(
                                !rects_overlap(all_rects[i], all_rects[j]),
                                "overlap between {i}:{:?} and {j}:{:?} at {size:?} icon {icon_dip}",
                                all_rects[i],
                                all_rects[j]
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn build_controls_provides_two_level_tips_and_mode_specific_wheel_binding() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let layout = compute_timer_layout([DEFAULT_WIDTH_DIP, DEFAULT_HEIGHT_DIP], &skin);

        let countdown = resolve_timer_display(&Snapshot::default(), 0);
        let controls =
            build_timer_card_controls(&layout, TimerCardModeTab::Countdown, false, &countdown);
        assert_eq!(controls.len(), TAB_COUNT + QUICK_COUNT + ACTION_COUNT);
        for ctrl in &controls {
            let (info, action) = ctrl.tip.resolve(true);
            assert!(!info.trim().is_empty(), "missing info_tip on {:?}", ctrl.id);
            assert!(
                action.is_some_and(|s| !s.trim().is_empty()),
                "missing action_tip on {:?}",
                ctrl.id
            );
            assert!(
                ctrl.tip.resolve(false).1.is_none(),
                "action_tip must hide when disabled"
            );
        }

        let toggle_cd = controls
            .iter()
            .find(|c| c.id == TimerCardControlId::Action(TimerControlSlot::ToggleRun))
            .expect("toggle run control");
        assert!(toggle_cd.accepts_wheel());
        let skip_cd = controls
            .iter()
            .find(|c| c.id == TimerCardControlId::Action(TimerControlSlot::SkipPhase))
            .expect("skip phase control");
        assert_eq!(skip_cd.state, af_skin::ControlState::Disabled);

        let stopwatch_snap = Snapshot {
            mode: Mode::Stopwatch,
            target_ms: None,
            remaining_ms: None,
            ..Default::default()
        };
        let stopwatch = resolve_timer_display(&stopwatch_snap, 0);
        let sw_controls =
            build_timer_card_controls(&layout, TimerCardModeTab::Stopwatch, true, &stopwatch);
        let toggle_sw = sw_controls
            .iter()
            .find(|c| c.id == TimerCardControlId::Action(TimerControlSlot::ToggleRun))
            .expect("stopwatch toggle");
        assert!(!toggle_sw.accepts_wheel());
        let pin_sw = sw_controls
            .iter()
            .find(|c| c.id == TimerCardControlId::Quick(TimerQuickSlot::Pin))
            .expect("pin quick");
        assert_eq!(pin_sw.tip.info_tip.as_ref(), "取消置顶");

        let pomo_snap = Snapshot {
            mode: Mode::Pomodoro(PomodoroConfig::default()),
            phase: Some(af_contract::timer::PomodoroPhase::Focus),
            ..Default::default()
        };
        let pomo = resolve_timer_display(&pomo_snap, 0);
        let pomo_controls =
            build_timer_card_controls(&layout, TimerCardModeTab::Pomodoro, false, &pomo);
        let skip_pomo = pomo_controls
            .iter()
            .find(|c| c.id == TimerCardControlId::Action(TimerControlSlot::SkipPhase))
            .expect("pomodoro skip");
        assert_ne!(skip_pomo.state, af_skin::ControlState::Disabled);
    }

    #[test]
    fn initial_rect_does_not_overlap_default_media_card_and_clamps_to_work_area() {
        let work_area = PixelRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let media_card_default = PixelRect {
            left: 24,
            top: 24,
            right: 24 + 420,
            bottom: 24 + 216,
        };
        let (timer_rect, pinned) = resolve_initial_timer_rect(None, work_area, 96);
        assert!(!pinned);
        assert_eq!(timer_rect.left, 500);
        assert_eq!(timer_rect.top, 24);
        assert_eq!(timer_rect.right - timer_rect.left, DEFAULT_WIDTH_DIP as i32);
        assert_eq!(
            timer_rect.bottom - timer_rect.top,
            DEFAULT_HEIGHT_DIP as i32
        );
        assert!(!px_rects_overlap(timer_rect, media_card_default));

        // 150% DPI 下默认位置亦不重叠媒体卡，且在窄屏中安全夹取。
        let (timer_144, _) = resolve_initial_timer_rect(None, work_area, 144);
        let media_144 = PixelRect {
            left: 36,
            top: 36,
            right: 36 + 630,
            bottom: 36 + 324,
        };
        assert!(!px_rects_overlap(timer_144, media_144));

        // 130% 高文字缩放 + 最小尺寸（260×184）与默认尺寸（320×216）：
        // 顶部 3 枚模式标签安全缩放上限 <= 1.08× 且 3 字宽不截断，中部内容严控于 center_h 内零重叠底部操作按钮。
        let mut big_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        big_skin.typography.caption_dip *= 1.30;
        big_skin.typography.card_title_dip *= 1.30;
        big_skin.typography.card_body_dip *= 1.30;
        for size in [
            [MIN_WIDTH_DIP, MIN_HEIGHT_DIP],
            [DEFAULT_WIDTH_DIP, DEFAULT_HEIGHT_DIP],
        ] {
            let layout = compute_timer_layout(size, &big_skin);
            assert!(
                layout.tab_font_dip <= TAB_BASE_FONT_DIP * TAB_MAX_SCALE + 1e-3,
                "tab_font_dip {:.2} exceeded 1.08x cap",
                layout.tab_font_dip
            );
            for tab_rect in layout.tab_rects {
                assert!(
                    tab_rect.w >= layout.tab_font_dip * 3.1,
                    "tab_w {:.1} too narrow for 3 CJK chars at {:.2} dip",
                    tab_rect.w,
                    layout.tab_font_dip
                );
            }
            assert!(
                layout.caption_rect.y + layout.caption_rect.h <= layout.digits_rect.y + 0.5,
                "caption overlaps digits at {size:?}"
            );
            assert!(
                layout.digits_rect.y + layout.digits_rect.h <= layout.progress_rect.y + 0.5,
                "digits overlap progress at {size:?}"
            );
            assert!(
                layout.progress_rect.y + layout.progress_rect.h <= layout.action_rects[0].y - 1.0,
                "progress {:?} overlaps action bar {:?} at {size:?}",
                layout.progress_rect,
                layout.action_rects[0]
            );
        }

        let tiny_work = PixelRect {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        let (clamped, _) = resolve_initial_timer_rect(None, tiny_work, 96);
        assert!(clamped.left >= tiny_work.left && clamped.right <= tiny_work.right);
        assert!(clamped.top >= tiny_work.top && clamped.bottom <= tiny_work.bottom);
    }

    #[test]
    fn clamp_timer_rect_size_enforces_min_max_and_anchor_edge() {
        let work = PixelRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let too_small = PixelRect {
            left: 500,
            top: 200,
            right: 600,
            bottom: 280,
        };
        let grown = clamp_timer_rect_size(too_small, work, 96, Some(ResizeEdge::Left));
        assert_eq!(grown.right, 600);
        assert_eq!(grown.right - grown.left, MIN_WIDTH_DIP as i32);
        assert_eq!(grown.bottom - grown.top, MIN_HEIGHT_DIP as i32);

        let too_big = PixelRect {
            left: 100,
            top: 100,
            right: 900,
            bottom: 800,
        };
        let shrunk = clamp_timer_rect_size(too_big, work, 96, Some(ResizeEdge::BottomRight));
        assert_eq!(shrunk.left, 100);
        assert_eq!(shrunk.top, 100);
        assert_eq!(shrunk.right - shrunk.left, MAX_WIDTH_DIP as i32);
        assert_eq!(shrunk.bottom - shrunk.top, MAX_HEIGHT_DIP as i32);
    }

    #[test]
    fn resolve_initial_timer_rect_avoiding_peers_staggers_unsaved_and_respects_saved() {
        let work = PixelRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        // 另一张卡片占据计时器默认位置 (500, 24) 时，无 saved 自动错开。
        let blocking_peer = PixelRect {
            left: 480,
            top: 24,
            right: 900,
            bottom: 240,
        };
        let (unsaved_rect, pinned) =
            resolve_initial_timer_rect_avoiding_peers(None, work, 96, &[blocking_peer]);
        assert!(!pinned);
        assert!(!px_rects_overlap(unsaved_rect, blocking_peer));
        assert_eq!(unsaved_rect.left, blocking_peer.right + 12);
        assert_eq!(unsaved_rect.top, 24);

        // 有 saved 且仅部分重叠（~37.5% < 0.85）时尊重用户保存的位置。
        let saved_partial = DesktopCardPlacement {
            card_id: TIMER_CARD_ID.into(),
            display_id: "primary".into(),
            x_dip: 780.0,
            y_dip: 24.0,
            width_dip: DEFAULT_WIDTH_DIP,
            height_dip: DEFAULT_HEIGHT_DIP,
            pinned: true,
            ..Default::default()
        };
        let (kept_rect, kept_pinned) = resolve_initial_timer_rect_avoiding_peers(
            Some(&saved_partial),
            work,
            96,
            &[blocking_peer],
        );
        assert!(kept_pinned);
        assert_eq!(kept_rect.left, 780);
        assert_eq!(kept_rect.top, 24);

        // 有 saved 且几乎完全重叠（100% >= 0.85）时自动避让并保留 pinned 状态。
        let saved_covered = DesktopCardPlacement {
            card_id: TIMER_CARD_ID.into(),
            display_id: "primary".into(),
            x_dip: 500.0,
            y_dip: 24.0,
            width_dip: DEFAULT_WIDTH_DIP,
            height_dip: DEFAULT_HEIGHT_DIP,
            pinned: true,
            ..Default::default()
        };
        let (avoided_saved, avoided_pinned) = resolve_initial_timer_rect_avoiding_peers(
            Some(&saved_covered),
            work,
            96,
            &[blocking_peer],
        );
        assert!(avoided_pinned);
        assert!(!px_rects_overlap(avoided_saved, blocking_peer));
        assert_eq!(avoided_saved.left, blocking_peer.right + 12);
    }
}
