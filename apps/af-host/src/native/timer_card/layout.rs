//! 桌面计时器卡片纯布局、自适应缩放档位、控件契约与初始位置计算（零 Win32 依赖）。

use af_contract::{
    settings::DesktopCardPlacement,
    timer::{Mode, PomodoroConfig},
};
use af_render::Rect as DipRect;
use af_skin::{IconId, Skin};
use af_widgets::{IconButton, SurfaceFrame};

use super::laps::QUICK_PRESET_COUNT;
use super::motion::TimerMotionTargets;
use crate::native::desktop_card::{
    PEER_CARD_GAP_DIP, PixelRect, ResizeEdge, avoid_peer_overlap_rect, clamp_rect_to_work_area,
};

pub(in crate::native) const TIMER_CARD_ID: &str = "timer_card";
pub(in crate::native) const DEFAULT_WIDTH_DIP: f32 = 336.0;
pub(in crate::native) const DEFAULT_HEIGHT_DIP: f32 = 264.0;
pub(in crate::native) const DEFAULT_ORIGIN_X_DIP: f32 = 500.0;
pub(in crate::native) const DEFAULT_ORIGIN_Y_DIP: f32 = 24.0;
pub(in crate::native) const MIN_WIDTH_DIP: f32 = 220.0;
pub(in crate::native) const MIN_HEIGHT_DIP: f32 = 156.0;
pub(in crate::native) const MAX_WIDTH_DIP: f32 = 540.0;
pub(in crate::native) const MAX_HEIGHT_DIP: f32 = 460.0;
pub(in crate::native) const TAB_COUNT: usize = 3;
pub(in crate::native) const QUICK_COUNT: usize = 2;
pub(in crate::native) const ACTION_COUNT: usize = 4;

const COMPACT_HEIGHT_THRESHOLD_DIP: f32 = 200.0;
const COMPACT_WIDTH_THRESHOLD_DIP: f32 = 256.0;
const EXPANDED_PRESETS_HEIGHT_DIP: f32 = 236.0;
const EXPANDED_EXTRA_HEIGHT_DIP: f32 = 296.0;

const RESIZE_CORNER_HIT_DIP: f32 = 12.0;
const DIGITS_MIN_DIP: f32 = 24.0;
const DIGITS_MAX_DIP: f32 = 48.0;
const DIGITS_SCALE_FACTOR: f32 = 2.35;
const MIN_HIT_DIP: f32 = 28.0;
const TAB_BASE_FONT_DIP: f32 = 11.5;
const TAB_MAX_SCALE: f32 = 1.08;
const PRESET_HEIGHT_DIP: f32 = 24.0;
const TASK_LABEL_H_DIP: f32 = 20.0;
const CLEAR_LAPS_W_DIP: f32 = 40.0;
const CLEAR_LAPS_H_DIP: f32 = 20.0;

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
    SkipOrLap = 2,
    Presets = 3,
}

impl TimerControlSlot {
    pub(in crate::native) const ALL: [Self; ACTION_COUNT] =
        [Self::Reset, Self::ToggleRun, Self::SkipOrLap, Self::Presets];

    pub(in crate::native) const fn index(self) -> usize {
        self as usize
    }

    pub(in crate::native) const fn icon(self, is_running: bool, is_stopwatch: bool) -> IconId {
        match self {
            Self::Reset => IconId::Refresh,
            Self::ToggleRun => {
                if is_running {
                    IconId::Pause
                } else {
                    IconId::Play
                }
            }
            Self::SkipOrLap => {
                if is_stopwatch {
                    IconId::Layers
                } else {
                    IconId::Next
                }
            }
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
    Preset(usize),
    TaskLabel,
    ClearLaps,
}

/// 桌面计时器卡片纯几何布局（单位：DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) struct TimerCardLayout {
    pub outer: DipRect,
    pub content: DipRect,
    pub outer_radius_dip: f32,
    pub control_radius_dip: f32,
    pub compact_watch: bool,
    pub show_presets: bool,
    pub show_extra_panel: bool,
    pub show_task_label: bool,
    pub tab_rects: [DipRect; TAB_COUNT],
    pub quick_rects: [DipRect; QUICK_COUNT],
    pub task_label_rect: Option<DipRect>,
    pub ring_rect: Option<DipRect>,
    pub caption_rect: DipRect,
    pub digits_rect: DipRect,
    pub progress_rect: DipRect,
    pub preset_rects: [DipRect; QUICK_PRESET_COUNT],
    pub extra_rect: Option<DipRect>,
    pub clear_laps_rect: Option<DipRect>,
    pub action_rects: [DipRect; ACTION_COUNT],
    pub action_icon_dip: f32,
    pub quick_icon_dip: f32,
    pub tab_font_dip: f32,
    pub caption_font_dip: f32,
    pub digits_font_dip: f32,
}

impl TimerCardLayout {
    /// 计算弹簧动效目标值（拖动缩放期间仅更新目标，绝不重置动量）。
    pub(in crate::native) fn motion_targets(&self, has_laps_or_pomo: bool) -> TimerMotionTargets {
        let presets_on = self.show_presets && !self.compact_watch;
        let extra_on = self.show_extra_panel && !self.compact_watch && has_laps_or_pomo;
        TimerMotionTargets {
            digits_y: self.digits_rect.y,
            digits_size: self.digits_font_dip,
            ring_alpha: if self.ring_rect.is_some() { 1.0 } else { 0.0 },
            presets_alpha: if presets_on { 1.0 } else { 0.0 },
            presets_offset_y: if presets_on { 0.0 } else { 8.0 },
            extra_alpha: if extra_on { 1.0 } else { 0.0 },
            extra_offset_y: if extra_on { 0.0 } else { 10.0 },
            chrome_alpha: if self.compact_watch { 0.0 } else { 1.0 },
        }
    }
}

pub(in crate::native) fn compute_timer_layout_at(
    origin_dip: [f32; 2],
    size_dip: [f32; 2],
    skin: &Skin,
) -> TimerCardLayout {
    compute_timer_layout_for_mode(origin_dip, size_dip, TimerCardModeTab::Countdown, skin)
}

/// 在指定逻辑原点与当前模式标签下计算桌面计时器卡片布局（实机与离屏导出 100% 共用）。
pub(in crate::native) fn compute_timer_layout_for_mode(
    origin_dip: [f32; 2],
    size_dip: [f32; 2],
    active_tab: TimerCardModeTab,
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
    let pad = skin.spacing.md_dip.max(RESIZE_CORNER_HIT_DIP);
    let sf = SurfaceFrame::new(outer)
        .corner_radius(outer_radius_dip)
        .padding(pad)
        .layout(skin);
    let content = sf.content;

    let gap_xs = skin.spacing.xs_dip.max(2.0);
    let gap_sm = skin.spacing.sm_dip.max(4.0);
    let compact_watch =
        outer.h < COMPACT_HEIGHT_THRESHOLD_DIP || outer.w < COMPACT_WIDTH_THRESHOLD_DIP;

    // 顶部右上角快捷按钮（缩小态保留 Pin / Close 以保持完整可操作性）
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

    // 顶部左侧模式切换标签（缩小态隐藏以保留极净精工桌表感）
    let mut tab_rects = [DipRect::new(0.0, 0.0, 0.0, 0.0); TAB_COUNT];
    let tab_w = if compact_watch {
        0.0
    } else {
        let tab_avail_w = (quick_start_x - gap_sm - content.x).max(0.0);
        ((tab_avail_w - gap_xs * (TAB_COUNT - 1) as f32) / TAB_COUNT as f32)
            .floor()
            .max(0.0)
    };
    if !compact_watch {
        for (i, rect) in tab_rects.iter_mut().enumerate() {
            *rect = DipRect::new(
                (content.x + i as f32 * (tab_w + gap_xs)).round(),
                top_y,
                tab_w,
                top_h,
            );
        }
    }

    // 底部控制按钮栏：缩小态居中展示「复位 + 启停」，正常/拉大态展示全部 4 枚均匀按钮
    let action_icon_dip = skin.controls.button_icon_dip();
    let action_btn = (action_icon_dip + 8.0).max(MIN_HIT_DIP).round();
    let action_y = (content.y + content.h - action_btn)
        .max(top_y + if compact_watch { 0.0 } else { top_h })
        .round();
    let mut action_rects = [DipRect::new(0.0, 0.0, 0.0, 0.0); ACTION_COUNT];
    if compact_watch {
        let pair_w = action_btn * 2.0 + gap_sm;
        let pair_x = (content.x + (content.w - pair_w) * 0.5)
            .max(content.x)
            .round();
        action_rects[TimerControlSlot::Reset.index()] =
            DipRect::new(pair_x, action_y, action_btn, action_btn);
        action_rects[TimerControlSlot::ToggleRun.index()] = DipRect::new(
            pair_x + action_btn + gap_sm,
            action_y,
            action_btn,
            action_btn,
        );
    } else {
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
    }

    let tab_width_cap = ((tab_w - 6.0).max(16.0) / 3.3).max(8.5);
    let tab_font_dip = skin
        .typography
        .caption_dip
        .min(TAB_BASE_FONT_DIP * TAB_MAX_SCALE)
        .min(tab_width_cap)
        .min((top_h * 0.56).max(8.5))
        .max(8.5);

    // 顶部任务标签轻雅胶囊（缩小态不显示；正常/拉大态可点击循环切换预设标签）
    let show_task_label = !compact_watch;
    let center_top_base = (top_y + top_h + gap_sm).round();
    let task_label_rect = if compact_watch {
        None
    } else {
        let label_w = (content.w * 0.34).clamp(64.0, 112.0).min(content.w);
        Some(DipRect::new(
            (content.x + (content.w - label_w) * 0.5).round(),
            center_top_base,
            label_w,
            TASK_LABEL_H_DIP,
        ))
    };

    let center_top = if compact_watch {
        (top_y + gap_xs).round()
    } else if let Some(lbl) = task_label_rect {
        (lbl.y + lbl.h + gap_xs).round()
    } else {
        center_top_base
    };
    let center_bottom = (action_y - gap_sm).max(center_top).round();
    let total_center_h = (center_bottom - center_top).max(0.0);

    // 空间分级：决定是否浮现快捷时长胶囊与番茄轮次/计次列表
    let show_presets = !compact_watch
        && active_tab == TimerCardModeTab::Countdown
        && outer.h >= EXPANDED_PRESETS_HEIGHT_DIP
        && total_center_h >= 104.0;
    let show_extra_panel = !compact_watch
        && matches!(
            active_tab,
            TimerCardModeTab::Pomodoro | TimerCardModeTab::Stopwatch
        )
        && outer.h >= EXPANDED_EXTRA_HEIGHT_DIP
        && total_center_h >= 148.0;

    let presets_reserve = if show_presets {
        PRESET_HEIGHT_DIP + gap_sm
    } else {
        0.0
    };
    let extra_reserve = if show_extra_panel {
        let desired = if active_tab == TimerCardModeTab::Stopwatch {
            (total_center_h * 0.44).clamp(72.0, 160.0)
        } else {
            42.0
        };
        (desired + gap_sm).min((total_center_h - 68.0).max(0.0))
    } else {
        0.0
    };

    let hero_h = (total_center_h - presets_reserve - extra_reserve).max(1.0);
    let progress_h = skin
        .controls
        .slider_track_height_dip
        .max(4.0)
        .min((hero_h * 0.14).max(2.0));

    // 高精度矢量进度环：缩小态用精简背景弧环绕数字；正常/拉大态空间充足时居中呈现大环
    let ring_rect = if compact_watch {
        let d = hero_h.min(content.w * 0.72).max(52.0);
        Some(DipRect::new(
            (content.x + (content.w - d) * 0.5).round(),
            (center_top + (hero_h - d) * 0.5).round(),
            d,
            d,
        ))
    } else if hero_h >= 96.0 && content.w >= 180.0 {
        let d = (hero_h - 4.0).min(content.w * 0.62).clamp(92.0, 154.0);
        Some(DipRect::new(
            (content.x + (content.w - d) * 0.5).round(),
            (center_top + (hero_h - d) * 0.5).round(),
            d,
            d,
        ))
    } else {
        None
    };

    let mut caption_font_dip = skin.typography.caption_dip.min(14.0);
    let mut caption_h = if compact_watch {
        0.0
    } else {
        (caption_font_dip * 1.28).ceil()
    };
    let mut caption_digits_gap = if compact_watch { 0.0 } else { gap_xs };
    let mut digits_progress_gap = if ring_rect.is_some() { 0.0 } else { gap_sm };
    let draw_linear_progress = ring_rect.is_none();

    let preferred_digits = (skin.typography.card_title_dip * DIGITS_SCALE_FACTOR)
        .clamp(DIGITS_MIN_DIP, DIGITS_MAX_DIP);
    let width_cap = (content.w * if compact_watch { 0.22 } else { 0.17 }).max(DIGITS_MIN_DIP);

    let effective_prog_h = if draw_linear_progress {
        progress_h
    } else {
        0.0
    };
    let min_digits_h = 18.0_f32.min((hero_h * 0.52).max(1.0));
    if caption_h + caption_digits_gap + min_digits_h + digits_progress_gap + effective_prog_h
        > hero_h
    {
        caption_digits_gap = (gap_xs * 0.5).clamp(0.0, 2.0);
        digits_progress_gap = if draw_linear_progress {
            (gap_sm * 0.5).clamp(2.0, 4.0)
        } else {
            0.0
        };
        if !compact_watch {
            let max_caption_h = (hero_h
                - effective_prog_h
                - caption_digits_gap
                - digits_progress_gap
                - min_digits_h)
                .max(10.0)
                .min(caption_h);
            caption_h = max_caption_h.floor().max(1.0);
            caption_font_dip = caption_font_dip.min((caption_h / 1.22).max(8.5));
        }
    }

    let height_budget =
        (hero_h - caption_h - effective_prog_h - caption_digits_gap - digits_progress_gap).max(1.0);
    let height_cap = (height_budget / 1.18).floor().max(10.0);
    let ring_width_cap = ring_rect.map_or(f32::INFINITY, |r| {
        let divisor = if compact_watch { 3.9 } else { 4.25 };
        ((r.w - 14.0).max(36.0) / divisor).clamp(15.0, DIGITS_MAX_DIP)
    });
    let digits_font_dip = preferred_digits
        .min(width_cap)
        .min(height_cap)
        .min(ring_width_cap)
        .max(10.0);
    let digits_h = (digits_font_dip * 1.18).ceil().min(height_budget).max(1.0);

    let block_h =
        caption_h + caption_digits_gap + digits_h + digits_progress_gap + effective_prog_h;
    let start_y = (center_top + ((hero_h - block_h) * 0.5).max(0.0)).round();

    let caption_rect = if compact_watch {
        DipRect::new(content.x, start_y, 0.0, 0.0)
    } else {
        DipRect::new(content.x, start_y, content.w, caption_h)
    };
    let digits_y = (start_y + caption_h + caption_digits_gap).round();
    let digits_rect = DipRect::new(content.x, digits_y, content.w, digits_h);
    let progress_rect = if draw_linear_progress {
        let progress_y = (digits_y + digits_h + digits_progress_gap)
            .min((center_bottom - progress_h).max(center_top))
            .round();
        DipRect::new(content.x, progress_y, content.w, progress_h)
    } else {
        DipRect::new(content.x, digits_y + digits_h, content.w, 0.0)
    };

    // 快捷时长一键胶囊（5m / 15m / 25m / 45m）
    let mut preset_rects = [DipRect::new(0.0, 0.0, 0.0, 0.0); QUICK_PRESET_COUNT];
    if show_presets {
        let preset_y = (center_top + hero_h + gap_sm).round();
        let total_gap = gap_xs * (QUICK_PRESET_COUNT - 1) as f32;
        let pill_w = ((content.w - total_gap) / QUICK_PRESET_COUNT as f32)
            .floor()
            .max(28.0);
        let row_w = pill_w * QUICK_PRESET_COUNT as f32 + total_gap;
        let row_x = (content.x + (content.w - row_w) * 0.5)
            .max(content.x)
            .round();
        for (i, rect) in preset_rects.iter_mut().enumerate() {
            *rect = DipRect::new(
                (row_x + i as f32 * (pill_w + gap_xs)).round(),
                preset_y,
                pill_w,
                PRESET_HEIGHT_DIP,
            );
        }
    }

    // 附加扩展面板：番茄钟展示轮次点与下一阶段预览；正计时展示可滚动计次列表
    let (extra_rect, clear_laps_rect) = if show_extra_panel && extra_reserve > gap_sm {
        let ey = (center_top + hero_h + presets_reserve + gap_sm).round();
        let eh = (extra_reserve - gap_sm).max(0.0);
        let rect = DipRect::new(content.x, ey, content.w, eh);
        let clear = if active_tab == TimerCardModeTab::Stopwatch && eh >= 44.0 {
            Some(DipRect::new(
                (rect.x + rect.w - CLEAR_LAPS_W_DIP - 4.0).round(),
                (rect.y + 3.0).round(),
                CLEAR_LAPS_W_DIP,
                CLEAR_LAPS_H_DIP,
            ))
        } else {
            None
        };
        (Some(rect), clear)
    } else {
        (None, None)
    };

    TimerCardLayout {
        outer,
        content,
        outer_radius_dip,
        control_radius_dip,
        compact_watch,
        show_presets,
        show_extra_panel,
        show_task_label,
        tab_rects,
        quick_rects,
        task_label_rect,
        ring_rect,
        caption_rect,
        digits_rect,
        progress_rect,
        preset_rects,
        extra_rect,
        clear_laps_rect,
        action_rects,
        action_icon_dip,
        quick_icon_dip,
        tab_font_dip,
        caption_font_dip,
        digits_font_dip,
    }
}

pub(in crate::native) use super::controls::build_timer_card_controls;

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

pub(super) fn hit_timer_preset(
    rects: &[DipRect; QUICK_PRESET_COUNT],
    point_dip: [f32; 2],
) -> Option<usize> {
    rects
        .iter()
        .position(|&r| r.w > 0.0 && r.h > 0.0 && IconButton::hit_test(r, point_dip))
}

pub(super) fn hit_rect_opt(rect: Option<DipRect>, point_dip: [f32; 2]) -> bool {
    rect.is_some_and(|r| r.w > 0.0 && r.h > 0.0 && IconButton::hit_test(r, point_dip))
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
