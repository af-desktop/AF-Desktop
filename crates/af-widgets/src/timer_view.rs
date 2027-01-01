//! 任务栏计时器视图与显示状态映射积木（零 Win32 依赖）：统一倒计时/番茄钟/正计时格式化、零轮询调度与绘制。

use af_contract::{
    settings::TimerSizeTier,
    timer::{Mode, PomodoroPhase, Snapshot, State},
};
use af_render::{Color, FontFamily, Frame, Image, Paint, Rect, Shape, TextAlign, TextSpec};
use af_skin::{ControlState, IconId, Skin};

use crate::{ActionControl, GestureBinding, HoverTip, snap_dip};

const MIN_TICK_DELAY_MS: u64 = 16;
const MAX_TICK_DELAY_MS: u64 = 1_000;
const PROGRESS_BAR_HEIGHT_DIP: f32 = 2.5;
const STATUS_DOT_DIP: f32 = 6.0;
const STATUS_DOT_GAP_DIP: f32 = 5.0;
const MIN_DIGITS_SIZE_DIP: f32 = 10.0;
const BASE_METRIC_FONT_DIP: f32 = 14.0;
const DIGIT_ADVANCE_DIP: f32 = 8.8;
const COMPACT_WIDTH_BREATHING_DIP: f32 = 6.0;
const STANDARD_WIDTH_BREATHING_DIP: f32 = 8.0;
const MIN_WIDTH_DELTA_DIP: f32 = 10.0;
const MIN_SLOT_WIDTH_FLOOR_DIP: f32 = 52.0;

/// 计时器 UI 展示所需的派生快照（与渲染层解耦）。
#[derive(Clone, Debug, PartialEq)]
pub struct TimerDisplayData {
    pub digits: String,
    pub progress: Option<f32>,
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

/// 任务栏计时器绘制视图（零 Win32，支持 `Compact(S)`/`Standard(M)` 两档形态与深/浅/高对比皮肤）。
#[derive(Clone, Copy)]
pub struct TaskbarTimerView<'a> {
    pub rect: Rect,
    pub data: &'a TimerDisplayData,
    pub state: ControlState,
    pub tier: TimerSizeTier,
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

    /// 物种 B 固定结构严丝合缝算宽（单位：DIP）：按挡位与当前数字长度精确计算内容槽宽。
    pub fn exact_width_dip(tier: TimerSizeTier, digits_len: usize, skin: &Skin) -> f32 {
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
                (pad_x * 2.0 + dot_w + gap + digits_w + STANDARD_WIDTH_BREATHING_DIP * font_scale)
                    .round()
            }
        }
    }

    /// 返回 `(首选宽度, 最小宽度)`（单位：DIP），随 `skin.typography.metric_value_dip` 等比缩放。
    pub fn preferred_width_dip(digits_len: usize, skin: &Skin) -> (f32, f32) {
        Self::preferred_width_dip_for_tier(TimerSizeTier::Standard, digits_len, skin)
    }

    /// 按指定挡位返回 `(首选宽度, 最小宽度)`（单位：DIP）。
    pub fn preferred_width_dip_for_tier(
        tier: TimerSizeTier,
        digits_len: usize,
        skin: &Skin,
    ) -> (f32, f32) {
        let font_scale = (skin.typography.metric_value_dip / BASE_METRIC_FONT_DIP).clamp(0.8, 1.35);
        let pref = Self::exact_width_dip(tier, digits_len, skin);
        let min = (pref - MIN_WIDTH_DELTA_DIP * font_scale)
            .max(MIN_SLOT_WIDTH_FLOOR_DIP * font_scale)
            .round()
            .min(pref);
        (pref, min)
    }

    /// 绘制任务栏计时器控件：静止态透明融入任务栏，交互态显示轻柔胶囊底板/描边。
    pub fn draw(&self, frame: &mut Frame<'a>, skin: &'a Skin) {
        if !rect_is_valid(self.rect) {
            return;
        }
        let slot = Rect::new(
            snap_dip(self.rect.x),
            snap_dip(self.rect.y),
            snap_dip(self.rect.w),
            snap_dip(self.rect.h),
        );
        if slot.w <= 0.0 || slot.h <= 0.0 {
            return;
        }

        let radius = skin.radius.md_dip.min(slot.w.min(slot.h) * 0.35);
        if self.state != ControlState::Rest {
            let style = skin.control_state_style(self.state);
            if skin.high_contrast {
                if matches!(
                    self.state,
                    ControlState::Hover
                        | ControlState::Focus
                        | ControlState::Active
                        | ControlState::Pressed
                ) && let Some(border) = style.border
                    && style.border_width_dip > 0.0
                {
                    frame.quad(
                        slot,
                        radius,
                        Paint::Outline {
                            color: border,
                            width_dip: style.border_width_dip,
                        },
                    );
                }
            } else {
                if let Some(fill) = style.fill {
                    frame.quad(slot, radius, Paint::Solid(fill));
                }
                if let Some(border) = style.border
                    && style.border_width_dip > 0.0
                {
                    frame.quad(
                        slot,
                        radius,
                        Paint::Outline {
                            color: border,
                            width_dip: style.border_width_dip,
                        },
                    );
                }
            }
        }

        let status_color = skin.adaptive_indicator_color(
            timer_status_color(self.data, skin),
            self.bg_luminance,
            3.2,
        );
        let digits_color = if self.data.is_running || self.data.is_completed || skin.high_contrast {
            skin.colors.foreground
        } else {
            skin.colors.muted_foreground
        };

        let pad_x = skin.spacing.xs_dip.min(slot.w * 0.14).max(0.0);
        let pad_y = skin.spacing.xxs_dip.min(slot.h * 0.12).max(0.0);
        if self.data.has_other_running && slot.w >= 20.0 && slot.h >= 16.0 {
            let dot = 4.5_f32;
            let dot_color = if skin.high_contrast {
                skin.colors.foreground
            } else {
                skin.adaptive_indicator_accent(self.bg_luminance, 3.2)
            };
            let dot_rect = Rect::new(
                snap_dip(slot.x + slot.w - dot - 3.0),
                snap_dip(slot.y + 3.0),
                dot,
                dot,
            );
            frame.quad(dot_rect, dot * 0.5, Paint::Solid(dot_color));
        }
        let inner = Rect::new(
            slot.x + pad_x,
            slot.y + pad_y,
            (slot.w - pad_x * 2.0).max(0.0),
            (slot.h - pad_y * 2.0).max(0.0),
        );
        if inner.w <= 1.0 || inner.h <= 1.0 {
            return;
        }

        let show_progress = self.tier == TimerSizeTier::Standard && self.data.progress.is_some();
        let bar_h = if show_progress {
            PROGRESS_BAR_HEIGHT_DIP.min(inner.h * 0.25).max(1.0)
        } else {
            0.0
        };
        let bar_gap = if show_progress {
            skin.spacing.xxs_dip.min(inner.h * 0.08).max(0.0)
        } else {
            0.0
        };
        let content_h = (inner.h - bar_h - bar_gap).max(0.0);
        let content = Rect::new(inner.x, inner.y, inner.w, content_h);

        if content.w > 1.0 && content.h > 1.0 {
            if self.tier == TimerSizeTier::Compact {
                // 紧凑挡 (S)：仅展示居中纯时间数字，极净紧凑。
                let font_size = skin
                    .typography
                    .metric_value_dip
                    .min(content.h * 0.85)
                    .max(MIN_DIGITS_SIZE_DIP.min(content.h));
                draw_digits(
                    frame,
                    &self.data.digits,
                    content,
                    font_size,
                    digits_color,
                    TextAlign::Center,
                    skin,
                );
            } else if self.vertical {
                // 标准挡 (M) 竖向任务栏：状态色点居中置于数字上方。
                let dot_d =
                    snap_dip(STATUS_DOT_DIP.min(content.w * 0.45).min(content.h * 0.28)).max(3.0);
                let dot_rect = Rect::new(
                    snap_dip(content.x + (content.w - dot_d) * 0.5),
                    snap_dip(content.y + 1.0),
                    dot_d,
                    dot_d,
                );
                frame.shape(dot_rect, Shape::Ellipse, Paint::Solid(status_color));
                let text_y = dot_rect.y + dot_rect.h + skin.spacing.xxs_dip;
                let text_h = (content.y + content.h - text_y).max(0.0);
                let text_rect = Rect::new(content.x, text_y, content.w, text_h);
                let font_size = skin
                    .typography
                    .metric_value_dip
                    .min(text_rect.h * 0.85)
                    .max(MIN_DIGITS_SIZE_DIP.min(text_rect.h));
                draw_digits(
                    frame,
                    &self.data.digits,
                    text_rect,
                    font_size,
                    digits_color,
                    TextAlign::Center,
                    skin,
                );
            } else {
                // 标准挡 (M) 横向任务栏：左侧状态色点 + 等宽时间数字（整体居中紧凑）。
                let _ = self.icon_image;
                let dot_d =
                    snap_dip(STATUS_DOT_DIP.min(content.h * 0.45).min(content.w * 0.2)).max(3.0);
                let gap = STATUS_DOT_GAP_DIP.min(content.w * 0.12).max(2.0);
                let dot_y = snap_dip(content.y + (content.h - dot_d) * 0.5);
                let dot_rect = Rect::new(snap_dip(content.x), dot_y, dot_d, dot_d);
                frame.shape(dot_rect, Shape::Ellipse, Paint::Solid(status_color));
                let text_x = dot_rect.x + dot_rect.w + gap;
                let text_w = (content.x + content.w - text_x).max(0.0);
                let text_rect = Rect::new(text_x, content.y, text_w, content.h);
                let font_size = skin
                    .typography
                    .metric_value_dip
                    .min(text_rect.h * 0.85)
                    .max(MIN_DIGITS_SIZE_DIP.min(text_rect.h));
                draw_digits(
                    frame,
                    &self.data.digits,
                    text_rect,
                    font_size,
                    digits_color,
                    TextAlign::Right,
                    skin,
                );
            }
        }

        if show_progress && let Some(progress) = self.data.progress {
            let p = if progress.is_finite() {
                progress.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let bar_y = snap_dip(inner.y + inner.h - bar_h);
            let bar_rect = Rect::new(inner.x, bar_y, inner.w, bar_h);
            let bar_radius = bar_h * 0.5;
            frame.quad(
                bar_rect,
                bar_radius,
                Paint::Solid(skin.adaptive_progress_track(self.bg_luminance)),
            );
            if p > 0.001 {
                let fill_w = (bar_rect.w * p).clamp(bar_h.min(bar_rect.w), bar_rect.w);
                frame.quad(
                    Rect::new(bar_rect.x, bar_rect.y, fill_w, bar_rect.h),
                    bar_radius,
                    Paint::Solid(status_color),
                );
            }
        }
    }
}

fn rect_is_valid(rect: Rect) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
}

fn draw_digits<'a>(
    frame: &mut Frame<'a>,
    text: &'a str,
    bounds: Rect,
    font_size: f32,
    color: Color,
    align: TextAlign,
    skin: &'a Skin,
) {
    if text.is_empty() || !rect_is_valid(bounds) || !font_size.is_finite() || font_size <= 0.0 {
        return;
    }
    frame.text_spec(TextSpec {
        text,
        bounds,
        size_dip: font_size,
        line_height_dip: Some(bounds.h),
        color,
        weight: skin.typography.weights.semibold,
        family: FontFamily::Named(&skin.typography.mono_family),
        align,
    });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use af_contract::timer::PomodoroConfig;
    use af_skin::BuiltinSkinId;

    use super::*;

    fn base_countdown(
        state: State,
        elapsed_ms: u64,
        target_ms: u64,
        anchor: Option<i64>,
    ) -> Snapshot {
        Snapshot {
            sequence: 1,
            generation: 1,
            mode: Mode::Countdown {
                duration_ms: target_ms,
            },
            state,
            phase: None,
            completed_focus_count: 0,
            elapsed_ms,
            target_ms: Some(target_ms),
            remaining_ms: Some(target_ms.saturating_sub(elapsed_ms)),
            anchor_unix_ms: anchor,
            ..Default::default()
        }
    }

    #[test]
    fn format_timer_digits_rounds_down_and_switches_to_hours() {
        assert_eq!(format_timer_digits(0), "00:00");
        assert_eq!(format_timer_digits(999), "00:00");
        assert_eq!(format_timer_digits(1_000), "00:01");
        assert_eq!(format_timer_digits(65_999), "01:05");
        assert_eq!(format_timer_digits(25 * 60 * 1_000), "25:00");
        assert_eq!(format_timer_digits(3_599_999), "59:59");
        assert_eq!(format_timer_digits(3_600_000), "1:00:00");
        assert_eq!(
            format_timer_digits((2 * 3_600 + 5 * 60 + 9) * 1_000 + 500),
            "2:05:09"
        );
        assert_eq!(format_timer_digits(24 * 3_600 * 1_000), "24:00:00");
    }

    #[test]
    fn resolve_timer_display_covers_all_modes_states_and_phases() {
        // Idle countdown
        let idle = Snapshot::default();
        let d_idle = resolve_timer_display(&idle, 10_000);
        assert_eq!(d_idle.digits, "25:00");
        assert_eq!(d_idle.progress, Some(0.0));
        assert_eq!(d_idle.mode_label, "倒计时");
        assert_eq!(d_idle.state_label, "就绪");
        assert_eq!(d_idle.phase_badge, "");
        assert_eq!(d_idle.icon, IconId::Timer);
        assert!(!d_idle.is_running && !d_idle.is_paused && !d_idle.is_completed);
        assert!(!d_idle.is_pomodoro && !d_idle.is_stopwatch);

        // Running countdown interpolated
        let running = base_countdown(State::Running, 10_000, 60_000, Some(1_000));
        let d_run = resolve_timer_display(&running, 16_000);
        assert_eq!(d_run.digits, "00:35");
        assert!((d_run.progress.unwrap() - (25.0 / 60.0)).abs() < 1e-4);
        assert_eq!(d_run.state_label, "运行中");
        assert!(d_run.is_running);

        // Paused countdown ignores anchor advance
        let paused = base_countdown(State::Paused, 20_000, 60_000, Some(1_000));
        let d_pause = resolve_timer_display(&paused, 50_000);
        assert_eq!(d_pause.digits, "00:40");
        assert!((d_pause.progress.unwrap() - (20.0 / 60.0)).abs() < 1e-4);
        assert_eq!(d_pause.state_label, "已暂停");
        assert!(d_pause.is_paused);

        // Completed countdown guarantees 00:00 and progress 1.0
        let completed = base_countdown(State::Completed, 60_000, 60_000, None);
        let d_done = resolve_timer_display(&completed, 90_000);
        assert_eq!(d_done.digits, "00:00");
        assert_eq!(d_done.progress, Some(1.0));
        assert_eq!(d_done.state_label, "已完成");
        assert!(d_done.is_completed);

        // Pomodoro phases
        for (phase, expected_badge) in [
            (PomodoroPhase::Focus, "专注"),
            (PomodoroPhase::ShortBreak, "短休"),
            (PomodoroPhase::LongBreak, "长休"),
        ] {
            let pomo = Snapshot {
                mode: Mode::Pomodoro(PomodoroConfig::default()),
                state: State::Running,
                phase: Some(phase),
                completed_focus_count: 3,
                elapsed_ms: 0,
                target_ms: Some(300_000),
                remaining_ms: Some(300_000),
                anchor_unix_ms: Some(0),
                ..Default::default()
            };
            let d_pomo = resolve_timer_display(&pomo, 150_000);
            assert_eq!(d_pomo.mode_label, "番茄钟");
            assert_eq!(d_pomo.phase_badge, expected_badge);
            assert_eq!(d_pomo.completed_focus_count, 3);
            assert_eq!(d_pomo.icon, IconId::Repeat);
            assert!(d_pomo.is_pomodoro && !d_pomo.is_stopwatch);
            assert_eq!(d_pomo.digits, "02:30");
            assert!((d_pomo.progress.unwrap() - 0.5).abs() < 1e-4);
        }

        // Stopwatch
        let sw = Snapshot {
            mode: Mode::Stopwatch,
            state: State::Running,
            phase: None,
            elapsed_ms: 5_000,
            target_ms: None,
            remaining_ms: None,
            anchor_unix_ms: Some(1_000),
            ..Default::default()
        };
        let d_sw = resolve_timer_display(&sw, 8_400);
        assert_eq!(d_sw.mode_label, "正计时");
        assert_eq!(d_sw.digits, "00:12");
        assert_eq!(d_sw.progress, None);
        assert_eq!(d_sw.icon, IconId::Timer);
        assert!(d_sw.is_stopwatch && !d_sw.is_pomodoro);
    }

    #[test]
    fn next_timer_tick_delay_ms_returns_none_when_inactive_and_clamps_when_running() {
        assert_eq!(next_timer_tick_delay_ms(&Snapshot::default(), 0), None);
        assert_eq!(
            next_timer_tick_delay_ms(
                &base_countdown(State::Paused, 5_000, 60_000, Some(0)),
                1_000
            ),
            None
        );
        assert_eq!(
            next_timer_tick_delay_ms(
                &base_countdown(State::Completed, 60_000, 60_000, None),
                1_000
            ),
            None
        );

        // Countdown at exact whole second waits 1000ms
        let cd = base_countdown(State::Running, 0, 60_000, Some(1_000));
        assert_eq!(next_timer_tick_delay_ms(&cd, 1_000), Some(1_000));
        // Countdown with 350ms remainder waits 351ms to cross the whole-second boundary
        assert_eq!(next_timer_tick_delay_ms(&cd, 1_650), Some(351));
        // Very small remainder clamps to 16ms
        assert_eq!(next_timer_tick_delay_ms(&cd, 1_999), Some(16));
        // Running countdown already at remaining == 0 clamps to 16ms
        assert_eq!(next_timer_tick_delay_ms(&cd, 61_000), Some(16));

        // Stopwatch
        let sw = Snapshot {
            mode: Mode::Stopwatch,
            state: State::Running,
            elapsed_ms: 0,
            target_ms: None,
            remaining_ms: None,
            anchor_unix_ms: Some(1_000),
            ..Default::default()
        };
        assert_eq!(next_timer_tick_delay_ms(&sw, 1_000), Some(1_000));
        assert_eq!(next_timer_tick_delay_ms(&sw, 1_250), Some(750));
        assert_eq!(next_timer_tick_delay_ms(&sw, 1_995), Some(16));
    }

    #[test]
    fn timer_status_color_respects_states_and_high_contrast() {
        let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let hc = Skin::builtin(BuiltinSkinId::HighContrast);

        let idle = resolve_timer_display(&Snapshot::default(), 0);
        let running = resolve_timer_display(&base_countdown(State::Running, 0, 60_000, Some(0)), 0);
        let paused = resolve_timer_display(&base_countdown(State::Paused, 10_000, 60_000, None), 0);
        let completed =
            resolve_timer_display(&base_countdown(State::Completed, 60_000, 60_000, None), 0);

        assert_eq!(
            timer_status_color(&idle, &dark),
            dark.colors.muted_foreground
        );
        assert_eq!(timer_status_color(&running, &dark), dark.colors.accent);
        assert_eq!(timer_status_color(&paused, &dark), dark.colors.warning);
        assert_eq!(timer_status_color(&completed, &dark), dark.colors.success);

        for data in [&idle, &running, &paused, &completed] {
            assert_eq!(timer_status_color(data, &hc), hc.colors.foreground);
        }
    }

    #[test]
    fn build_taskbar_timer_control_sets_tips_and_gestures_by_mode() {
        let rect = Rect::new(0.0, 0.0, 96.0, 32.0);
        let pomo = Snapshot {
            mode: Mode::Pomodoro(PomodoroConfig::default()),
            state: State::Running,
            phase: Some(PomodoroPhase::Focus),
            elapsed_ms: 0,
            target_ms: Some(1_500_000),
            remaining_ms: Some(1_500_000),
            anchor_unix_ms: Some(0),
            ..Default::default()
        };
        let pomo_data = resolve_timer_display(&pomo, 0);
        let ctrl = build_taskbar_timer_control("timer", rect, &pomo_data, ControlState::Hover);
        assert_eq!(ctrl.icon, IconId::Repeat);
        assert_eq!(ctrl.state, ControlState::Hover);
        assert!(ctrl.gestures.on_click && ctrl.gestures.on_wheel && ctrl.gestures.on_right_click);
        assert_eq!(
            ctrl.tip.resolve(true),
            (
                "番茄钟·专注 25:00（运行中）",
                Some("左键启停 · 滚轮 ±1 分钟 · 右键复位/预设")
            )
        );
        assert_eq!(
            ctrl.tip.resolve(false),
            ("番茄钟·专注 25:00（运行中）", None)
        );

        let sw = Snapshot {
            mode: Mode::Stopwatch,
            state: State::Paused,
            elapsed_ms: 12_000,
            target_ms: None,
            remaining_ms: None,
            anchor_unix_ms: None,
            ..Default::default()
        };
        let sw_data = resolve_timer_display(&sw, 0);
        let sw_ctrl = build_taskbar_timer_control("sw", rect, &sw_data, ControlState::Rest);
        assert_eq!(sw_ctrl.icon, IconId::Timer);
        assert!(
            sw_ctrl.gestures.on_click
                && !sw_ctrl.gestures.on_wheel
                && sw_ctrl.gestures.on_right_click
        );
        assert_eq!(
            sw_ctrl.tip.resolve(true),
            ("正计时 00:12（已暂停）", Some("左键启停 · 右键复位/预设"))
        );
    }

    #[test]
    fn preferred_width_dip_scales_with_digits_and_font_size() {
        let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let compact5 = TaskbarTimerView::exact_width_dip(TimerSizeTier::Compact, 5, &skin);
        let (pref5, min5) = TaskbarTimerView::preferred_width_dip(5, &skin);
        let (pref7, min7) = TaskbarTimerView::preferred_width_dip(7, &skin);
        assert!(
            compact5 < pref5,
            "compact {compact5} should be narrower than standard {pref5}"
        );
        assert!((56.0..=70.0).contains(&compact5), "got compact5={compact5}");
        assert!((70.0..=92.0).contains(&pref5), "got pref5={pref5}");
        assert!(min5 <= pref5);
        assert!(pref7 > pref5 && min7 >= min5);

        skin.typography.metric_value_dip *= 1.2;
        let (pref5_large, _) = TaskbarTimerView::preferred_width_dip(5, &skin);
        assert!(pref5_large > pref5);
    }

    #[test]
    fn taskbar_timer_view_draws_across_skins_states_and_orientations() {
        let countdown_data =
            resolve_timer_display(&base_countdown(State::Running, 15_000, 60_000, Some(0)), 0);
        let stopwatch_data = resolve_timer_display(
            &Snapshot {
                mode: Mode::Stopwatch,
                state: State::Idle,
                elapsed_ms: 0,
                target_ms: None,
                remaining_ms: None,
                anchor_unix_ms: None,
                ..Default::default()
            },
            0,
        );

        for skin_id in BuiltinSkinId::ALL {
            let skin = Skin::builtin(skin_id);
            for state in [
                ControlState::Rest,
                ControlState::Hover,
                ControlState::Pressed,
                ControlState::Active,
                ControlState::Disabled,
                ControlState::Focus,
            ] {
                for vertical in [false, true] {
                    let rect = if vertical {
                        Rect::new(0.0, 0.0, 48.0, 48.0)
                    } else {
                        Rect::new(0.0, 0.0, 96.0, 32.0)
                    };
                    let mut frame = Frame::new(96, Duration::ZERO);
                    TaskbarTimerView::new(rect, &countdown_data)
                        .state(state)
                        .vertical(vertical)
                        .draw(&mut frame, &skin);
                    TaskbarTimerView::new(rect, &stopwatch_data)
                        .state(state)
                        .vertical(vertical)
                        .draw(&mut frame, &skin);
                }
            }
            // Degenerate rects are safely ignored
            let mut frame = Frame::new(96, Duration::ZERO);
            for bad in [
                Rect::new(0.0, 0.0, 0.0, 32.0),
                Rect::new(f32::NAN, 0.0, 96.0, 32.0),
            ] {
                TaskbarTimerView::new(bad, &countdown_data).draw(&mut frame, &skin);
            }
        }
    }
}
