//! 任务栏计时器视图与显示状态映射积木（零 Win32 依赖）：统一倒计时/番茄钟/正计时格式化、零轮询调度与绘制。

mod draw;
#[cfg(test)]
mod tests;

use af_contract::{
    settings::{TimerSizeTier, TimerVisualStyle},
    timer::{Mode, PomodoroPhase, Snapshot, State},
};
use af_motion::MotionPolicy;
use af_render::{Color, Image, Rect};
use af_skin::{ControlState, IconId, Skin};

use crate::{ActionControl, GestureBinding, HoverTip};

const MIN_TICK_DELAY_MS: u64 = 16;
const MAX_TICK_DELAY_MS: u64 = 1_000;
const STATUS_DOT_DIP: f32 = 6.0;
const STATUS_DOT_GAP_DIP: f32 = 5.0;
const MINI_RING_EXTRA_WIDTH_DIP: f32 = 12.0;
const BASE_METRIC_FONT_DIP: f32 = 14.0;
const DIGIT_ADVANCE_DIP: f32 = 8.8;
const COMPACT_WIDTH_BREATHING_DIP: f32 = 6.0;
const STANDARD_WIDTH_BREATHING_DIP: f32 = 8.0;
const MIN_WIDTH_DELTA_DIP: f32 = 10.0;
const MIN_SLOT_WIDTH_FLOOR_DIP: f32 = 52.0;
const DEFAULT_LONG_BREAK_EVERY: u8 = 4;
const FINAL_COUNTDOWN_PULSE_MS: u64 = 10_000;

/// 计时器 UI 展示所需的派生快照（与渲染层解耦）。
#[derive(Clone, Debug, PartialEq)]
pub struct TimerDisplayData {
    pub digits: String,
    pub progress: Option<f32>,
    pub remaining_ms: Option<u64>,
    pub long_break_every: u8,
    pub mode_label: &'static str,
    pub state_label: &'static str,
    pub phase_badge: &'static str,
    pub completed_focus_count: u32,
    pub icon: IconId,
    pub is_running: bool,
    pub is_completed: bool,
    pub is_paused: bool,
    pub is_pomodoro: bool,
    pub is_stopwatch: bool,
    pub has_other_running: bool,
    pub other_running_count: u8,
    pub countdown_state: State,
    pub pomodoro_state: State,
    pub stopwatch_state: State,
}

impl TimerDisplayData {
    /// 倒计时/番茄钟处于运行态且剩余时间 `0 < remaining <= 10s` 时返回 `true`，触发末 10 秒柔和呼吸脉冲。
    pub const fn is_final_countdown_pulse(&self) -> bool {
        self.is_running
            && matches!(self.remaining_ms, Some(r) if r > 0 && r <= FINAL_COUNTDOWN_PULSE_MS)
    }
}

/// 将毫秒数向下取整为整秒并格式化为 `MM:SS`（超过 1 小时则为 `H:MM:SS`）。
pub fn format_timer_digits(ms: u64) -> String {
    let total_secs = ms / 1_000;
    if total_secs < 3_600 {
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        format!("{mins:02}:{secs:02}")
    } else {
        let hours = total_secs / 3_600;
        let mins = (total_secs % 3_600) / 60;
        let secs = total_secs % 60;
        format!("{hours}:{mins:02}:{secs:02}")
    }
}

/// 基于时间戳插值解析计时器快照为可直接渲染的展示数据。
pub fn resolve_timer_display(snapshot: &Snapshot, now_unix_ms: i64) -> TimerDisplayData {
    let (live_elapsed, live_remaining) = snapshot.interpolate(now_unix_ms);
    let is_pomodoro = matches!(snapshot.mode, Mode::Pomodoro(_));
    let is_stopwatch = matches!(snapshot.mode, Mode::Stopwatch);
    let is_running = snapshot.state == State::Running;
    let is_paused = snapshot.state == State::Paused;
    let is_completed = snapshot.state == State::Completed;
    let long_break_every = match snapshot.mode {
        Mode::Pomodoro(cfg) => cfg.long_break_every.max(1),
        _ => DEFAULT_LONG_BREAK_EVERY,
    };

    let mode_label = match snapshot.mode {
        Mode::Countdown { .. } => "倒计时",
        Mode::Pomodoro(_) => "番茄钟",
        Mode::Stopwatch => "正计时",
    };
    let state_label = match snapshot.state {
        State::Idle => "就绪",
        State::Running => "运行中",
        State::Paused => "已暂停",
        State::Completed => "已完成",
    };
    let phase_badge = match snapshot.phase {
        Some(PomodoroPhase::Focus) => "专注",
        Some(PomodoroPhase::ShortBreak) => "短休",
        Some(PomodoroPhase::LongBreak) => "长休",
        None => "",
    };
    let icon = if is_pomodoro {
        IconId::Repeat
    } else {
        IconId::Timer
    };

    let (digits, progress) = match live_remaining {
        None => (format_timer_digits(live_elapsed), None),
        Some(remaining) => {
            if is_completed {
                let done_progress = snapshot.target_ms.filter(|&t| t > 0).map(|_| 1.0);
                (String::from("00:00"), done_progress)
            } else {
                let progress = snapshot
                    .target_ms
                    .filter(|&t| t > 0)
                    .map(|t| (live_elapsed as f32 / t as f32).clamp(0.0, 1.0));
                (format_timer_digits(remaining), progress)
            }
        }
    };

    let other_running_count = snapshot.other_running_kinds().len() as u8;
    TimerDisplayData {
        digits,
        progress,
        remaining_ms: if is_completed {
            Some(0)
        } else {
            live_remaining
        },
        long_break_every,
        mode_label,
        state_label,
        phase_badge,
        completed_focus_count: snapshot.completed_focus_count,
        icon,
        is_running,
        is_completed,
        is_paused,
        is_pomodoro,
        is_stopwatch,
        has_other_running: other_running_count > 0,
        other_running_count,
        countdown_state: snapshot.slots.countdown.state,
        pomodoro_state: snapshot.slots.pomodoro.state,
        stopwatch_state: snapshot.slots.stopwatch.state,
    }
}

/// 计算距离下一次整秒视觉跳变的精确延迟（毫秒）；非运行态返回 `None` 以保持 0 FPS。
pub fn next_timer_tick_delay_ms(snapshot: &Snapshot, now_unix_ms: i64) -> Option<u32> {
    if snapshot.state != State::Running {
        return None;
    }
    let (live_elapsed, live_remaining) = snapshot.interpolate(now_unix_ms);
    let raw_delay = match live_remaining {
        None => 1_000 - (live_elapsed % 1_000),
        Some(0) => MIN_TICK_DELAY_MS,
        Some(remaining) => {
            let rem = remaining % 1_000;
            if rem == 0 { 1_000 } else { rem + 1 }
        }
    };
    Some(raw_delay.clamp(MIN_TICK_DELAY_MS, MAX_TICK_DELAY_MS) as u32)
}

/// 按计时器状态与当前皮肤解析语义状态色（图标与进度条复用）。
pub fn timer_status_color(data: &TimerDisplayData, skin: &Skin) -> Color {
    if skin.high_contrast {
        skin.colors.foreground
    } else if data.is_completed {
        skin.colors.success
    } else if data.is_paused {
        skin.colors.warning
    } else if data.is_running {
        skin.colors.accent
    } else {
        skin.colors.muted_foreground
    }
}

/// 构造任务栏计时器统一动作控件描述（含双层悬停提示与按模式区分的手势绑定）。
pub fn build_taskbar_timer_control<Id>(
    id: Id,
    bounds: Rect,
    data: &TimerDisplayData,
    state: ControlState,
) -> ActionControl<Id> {
    let mut info_tip = if data.phase_badge.is_empty() {
        format!(
            "{} {}（{}）",
            data.mode_label, data.digits, data.state_label
        )
    } else {
        format!(
            "{}·{} {}（{}）",
            data.mode_label, data.phase_badge, data.digits, data.state_label
        )
    };
    if data.has_other_running {
        info_tip.push_str(&format!(
            " · 另有 {} 项后台运行中",
            data.other_running_count
        ));
    }
    let (action_tip, gestures) = if data.is_stopwatch {
        (
            "左键启停 · 右键复位/预设",
            GestureBinding::click_only().with_right_click(),
        )
    } else {
        (
            "左键启停 · 滚轮 ±1 分钟 · 右键复位/预设",
            GestureBinding::click_and_wheel().with_right_click(),
        )
    };
    ActionControl::new(
        id,
        bounds,
        data.icon,
        HoverTip::new(info_tip, action_tip),
        gestures,
    )
    .state(state)
}

/// 任务栏计时器绘制视图（零 Win32，支持 `Compact(S)`/`Standard(M)` 与 3 套视觉样式）。
#[derive(Clone, Copy)]
pub struct TaskbarTimerView<'a> {
    pub rect: Rect,
    pub data: &'a TimerDisplayData,
    pub state: ControlState,
    pub tier: TimerSizeTier,
    pub visual_style: TimerVisualStyle,
    pub pulse_phase: f32,
    pub motion_policy: MotionPolicy,
    pub icon_image: Option<&'a Image>,
    pub vertical: bool,
    pub bg_luminance: Option<f64>,
}

impl<'a> TaskbarTimerView<'a> {
    pub const fn new(rect: Rect, data: &'a TimerDisplayData) -> Self {
        Self {
            rect,
            data,
            state: ControlState::Rest,
            tier: TimerSizeTier::Standard,
            visual_style: TimerVisualStyle::MinimalLine,
            pulse_phase: 0.0,
            motion_policy: MotionPolicy::Standard,
            icon_image: None,
            vertical: false,
            bg_luminance: None,
        }
    }

    pub const fn state(mut self, state: ControlState) -> Self {
        self.state = state;
        self
    }

    pub const fn tier(mut self, tier: TimerSizeTier) -> Self {
        self.tier = tier;
        self
    }

    pub const fn visual_style(mut self, style: TimerVisualStyle) -> Self {
        self.visual_style = style;
        self
    }

    pub const fn pulse_phase(mut self, phase: f32) -> Self {
        self.pulse_phase = phase;
        self
    }

    pub const fn motion_policy(mut self, policy: MotionPolicy) -> Self {
        self.motion_policy = policy;
        self
    }

    pub const fn icon_image(mut self, image: Option<&'a Image>) -> Self {
        self.icon_image = image;
        self
    }

    pub const fn vertical(mut self, vertical: bool) -> Self {
        self.vertical = vertical;
        self
    }

    pub const fn bg_luminance(mut self, luminance: Option<f64>) -> Self {
        self.bg_luminance = luminance;
        self
    }

    /// 物种 B 固定结构严丝合缝算宽（默认 `MinimalLine`）。
    pub fn exact_width_dip(tier: TimerSizeTier, digits_len: usize, skin: &Skin) -> f32 {
        Self::exact_width_dip_for_style(tier, TimerVisualStyle::MinimalLine, digits_len, skin)
    }

    /// 物种 B 固定结构严丝合缝算宽（按挡位 + 视觉样式 + 当前数字长度精确计算）。
    pub fn exact_width_dip_for_style(
        tier: TimerSizeTier,
        style: TimerVisualStyle,
        digits_len: usize,
        skin: &Skin,
    ) -> f32 {
        let font_scale = (skin.typography.metric_value_dip / BASE_METRIC_FONT_DIP).clamp(0.8, 1.35);
        let chars = digits_len.max(5) as f32;
        let pad_x = skin.spacing.sm_dip.clamp(4.0, 6.0) * font_scale;
        let digits_w = chars * (DIGIT_ADVANCE_DIP * font_scale);
        match tier {
            TimerSizeTier::Compact => {
                (pad_x * 2.0 + digits_w + COMPACT_WIDTH_BREATHING_DIP * font_scale).round()
            }
            TimerSizeTier::Standard => {
                let dot_w = STATUS_DOT_DIP * font_scale;
                let gap = STATUS_DOT_GAP_DIP * font_scale;
                let ring_extra = if style == TimerVisualStyle::MiniRing {
                    MINI_RING_EXTRA_WIDTH_DIP * font_scale
                } else {
                    0.0
                };
                (pad_x * 2.0
                    + dot_w
                    + gap
                    + ring_extra
                    + digits_w
                    + STANDARD_WIDTH_BREATHING_DIP * font_scale)
                    .round()
            }
        }
    }

    /// 返回 `(首选宽度, 最小宽度)`（单位：DIP），随 `skin.typography.metric_value_dip` 等比缩放。
    pub fn preferred_width_dip(digits_len: usize, skin: &Skin) -> (f32, f32) {
        Self::preferred_width_dip_for_style(
            TimerSizeTier::Standard,
            TimerVisualStyle::MinimalLine,
            digits_len,
            skin,
        )
    }

    /// 按指定挡位返回 `(首选宽度, 最小宽度)`（默认 `MinimalLine`）。
    pub fn preferred_width_dip_for_tier(
        tier: TimerSizeTier,
        digits_len: usize,
        skin: &Skin,
    ) -> (f32, f32) {
        Self::preferred_width_dip_for_style(tier, TimerVisualStyle::MinimalLine, digits_len, skin)
    }

    /// 按指定挡位与视觉样式返回 `(首选宽度, 最小宽度)`（单位：DIP）。
    pub fn preferred_width_dip_for_style(
        tier: TimerSizeTier,
        style: TimerVisualStyle,
        digits_len: usize,
        skin: &Skin,
    ) -> (f32, f32) {
        let font_scale = (skin.typography.metric_value_dip / BASE_METRIC_FONT_DIP).clamp(0.8, 1.35);
        let pref = Self::exact_width_dip_for_style(tier, style, digits_len, skin);
        let min = (pref - MIN_WIDTH_DELTA_DIP * font_scale)
            .max(MIN_SLOT_WIDTH_FLOOR_DIP * font_scale)
            .round()
            .min(pref);
        (pref, min)
    }

    /// 计算当前帧末 10 秒呼吸脉冲强度（`0.0..=1.0`）；`MotionPolicy::Reduced` 下静默返回 `0.0`。
    pub fn final_pulse_strength(&self) -> f32 {
        if self.motion_policy == MotionPolicy::Reduced || !self.data.is_final_countdown_pulse() {
            return 0.0;
        }
        let phase = if self.pulse_phase.is_finite() {
            self.pulse_phase
        } else {
            0.0
        };
        0.5 + 0.5 * (phase * std::f32::consts::TAU * 0.9).sin()
    }
}
