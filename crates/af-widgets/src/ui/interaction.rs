//! 共享微控件交互原语：精密触控板碎步滚轮累积、防抖合批持久化、数值变更强调色脉冲。

use std::time::{Duration, Instant};

/// Windows 标准滚轮单格刻度（`WHEEL_DELTA = 120`），全仓唯一权威定义。
pub const WHEEL_NOTCH: i32 = 120;

/// 紧凑滑块/循环选择器参数变更后数值读数强调色脉冲高亮时长。
pub const VALUE_PULSE_DURATION: Duration = Duration::from_millis(280);

/// 默认 UI 防抖落盘延迟（内存态即时预览，120ms 防抖合批落盘防卡顿）。
pub const DEFAULT_UI_DEBOUNCE: Duration = Duration::from_millis(120);

/// 单次瞬时滚轮换算（兼容非累积一次性滚轮调用，非零小增量按 ±1 格计）。
pub const fn wheel_notches_immediate(delta: i16) -> i32 {
    let steps = (delta as i32) / WHEEL_NOTCH;
    if steps != 0 {
        steps
    } else if delta > 0 {
        1
    } else if delta < 0 {
        -1
    } else {
        0
    }
}

/// 兼容 Win11 精密触控板碎步滚轮（`< 120`）的累加器，仅对精确悬停目标生效。
///
/// 切换悬停控件时自动清零残留碎步，防止跨越控件时误触发相邻控件。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WheelAccumulator<K> {
    target: Option<K>,
    accum: i32,
}

impl<K> WheelAccumulator<K> {
    pub const fn new() -> Self {
        Self {
            target: None,
            accum: 0,
        }
    }

    pub fn reset(&mut self) {
        self.target = None;
        self.accum = 0;
    }

    /// 推入针对精确悬停控件 `target` 的滚轮增量，返回本次跨过 `WHEEL_NOTCH` 整数格数。
    pub fn push(&mut self, target: K, delta: i16) -> i32
    where
        K: PartialEq,
    {
        if delta == 0 {
            return 0;
        }
        if self.target.as_ref() != Some(&target) {
            self.target = Some(target);
            self.accum = 0;
        }
        self.accum = self.accum.saturating_add(i32::from(delta));
        let steps = self.accum / WHEEL_NOTCH;
        if steps != 0 {
            self.accum -= steps * WHEEL_NOTCH;
        }
        steps
    }

    /// 无目标键场景的纯碎步滚轮累加（例如单视口滚动）。
    pub fn push_unkeyed(&mut self, delta: i16) -> i32 {
        if delta == 0 {
            return 0;
        }
        self.accum = self.accum.saturating_add(i32::from(delta));
        let steps = self.accum / WHEEL_NOTCH;
        if steps != 0 {
            self.accum -= steps * WHEEL_NOTCH;
        }
        steps
    }

    pub const fn remainder(&self) -> i32 {
        self.accum
    }
}

/// 内存态即时预览 + 防抖合批持久化调度器（80–150ms 窗口内多次拖动/滚轮合并为单次落盘）。
#[derive(Clone, Debug)]
pub struct DebouncedCommit<T> {
    delay: Duration,
    pending: Option<T>,
    deadline: Option<Instant>,
}

impl<T> DebouncedCommit<T> {
    pub const fn new(delay: Duration) -> Self {
        Self {
            delay,
            pending: None,
            deadline: None,
        }
    }

    pub const fn default_ui() -> Self {
        Self::new(DEFAULT_UI_DEBOUNCE)
    }

    pub const fn delay(&self) -> Duration {
        self.delay
    }

    /// 直接替换待提交载荷并顺延防抖截止时刻。
    pub fn schedule(&mut self, value: T, now: Instant) {
        self.pending = Some(value);
        self.deadline = Some(now + self.delay);
    }

    /// 通过合并闭包将新改动并入当前待提交载荷，并顺延防抖截止时刻。
    pub fn schedule_with(&mut self, now: Instant, merge: impl FnOnce(Option<T>) -> T) {
        let prev = self.pending.take();
        self.pending = Some(merge(prev));
        self.deadline = Some(now + self.delay);
    }

    /// 若已到达防抖截止时刻则取出待提交载荷；否则返回 `None`。
    pub fn poll_ready(&mut self, now: Instant) -> Option<T> {
        let due = self.deadline?;
        if now >= due {
            self.deadline = None;
            self.pending.take()
        } else {
            None
        }
    }

    /// 立即刷出全部待提交载荷（用于松开拖拽、关闭编辑栏或窗口失焦时零丢失落盘）。
    pub fn flush(&mut self) -> Option<T> {
        self.deadline = None;
        self.pending.take()
    }

    pub const fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        let due = self.deadline?;
        self.pending.as_ref()?;
        Some(due.saturating_duration_since(now))
    }
}

/// 数值变更瞬间触发的强调色脉冲高亮跟踪器（默认 280ms 缓出，便于录屏看清参数调节因果）。
#[derive(Clone, Debug)]
pub struct ValuePulse<K> {
    duration: Duration,
    entries: Vec<(K, Instant)>,
}

impl<K> Default for ValuePulse<K> {
    fn default() -> Self {
        Self::new(VALUE_PULSE_DURATION)
    }
}

impl<K> ValuePulse<K> {
    pub const fn new(duration: Duration) -> Self {
        Self {
            duration,
            entries: Vec::new(),
        }
    }

    pub fn trigger(&mut self, key: K, now: Instant)
    where
        K: PartialEq,
    {
        if let Some((_, at)) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            *at = now;
        } else {
            if self.entries.len() >= 8 {
                self.entries.remove(0);
            }
            self.entries.push((key, now));
        }
    }

    /// 清理已过期的脉冲条目，返回是否仍有进行中的脉冲动画。
    pub fn prune(&mut self, now: Instant) -> bool {
        let dur = self.duration;
        self.entries
            .retain(|(_, at)| now.saturating_duration_since(*at) < dur);
        !self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn is_active(&self, now: Instant) -> bool {
        self.entries
            .iter()
            .any(|(_, at)| now.saturating_duration_since(*at) < self.duration)
    }

    /// 返回指定控件当前脉冲强度 `0.0..=1.0`（二次缓出）。
    pub fn intensity(&self, key: &K, now: Instant) -> f32
    where
        K: PartialEq,
    {
        let Some((_, at)) = self.entries.iter().find(|(k, _)| k == key) else {
            return 0.0;
        };
        let total = self.duration.as_secs_f32();
        if total <= 0.0 {
            return 0.0;
        }
        let elapsed = now.saturating_duration_since(*at).as_secs_f32();
        if elapsed >= total {
            return 0.0;
        }
        let rem = (1.0 - elapsed / total).clamp(0.0, 1.0);
        rem * rem
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_accumulator_handles_precision_touchpad_and_resets_on_target_switch() {
        let mut wheel = WheelAccumulator::new();
        assert_eq!(wheel.push(1u8, 40), 0);
        assert_eq!(wheel.push(1u8, 40), 0);
        assert_eq!(wheel.push(1u8, 40), 1);
        assert_eq!(wheel.remainder(), 0);

        // 碎步未满一格时切换目标，必须清空旧残留防止误跳。
        assert_eq!(wheel.push(1u8, 90), 0);
        assert_eq!(wheel.push(2u8, 40), 0);
        assert_eq!(wheel.remainder(), 40);
        assert_eq!(wheel.push(2u8, -160), -1);
        assert_eq!(wheel.remainder(), 0);
    }

    #[test]
    fn debounced_commit_coalesces_rapid_updates_and_flushes_cleanly() {
        let mut commit = DebouncedCommit::<Vec<u8>>::new(Duration::from_millis(120));
        let t0 = Instant::now();
        commit.schedule_with(t0, |prev| {
            let mut v = prev.unwrap_or_default();
            v.push(1);
            v
        });
        assert!(commit.has_pending());
        assert!(commit.poll_ready(t0 + Duration::from_millis(60)).is_none());

        commit.schedule_with(t0 + Duration::from_millis(60), |prev| {
            let mut v = prev.unwrap_or_default();
            v.push(2);
            v
        });
        assert!(commit.poll_ready(t0 + Duration::from_millis(150)).is_none());
        let batch = commit
            .poll_ready(t0 + Duration::from_millis(180))
            .expect("ready after debounce");
        assert_eq!(batch, vec![1, 2]);
        assert!(!commit.has_pending());

        commit.schedule(vec![9], t0 + Duration::from_millis(200));
        assert_eq!(commit.flush(), Some(vec![9]));
        assert!(!commit.has_pending());
    }

    #[test]
    fn value_pulse_decays_smoothly_to_zero() {
        let mut pulse = ValuePulse::new(Duration::from_millis(200));
        let t0 = Instant::now();
        pulse.trigger("slider_a", t0);
        assert!((pulse.intensity(&"slider_a", t0) - 1.0).abs() < 1e-4);
        let mid = pulse.intensity(&"slider_a", t0 + Duration::from_millis(100));
        assert!(mid > 0.1 && mid < 0.6);
        assert_eq!(
            pulse.intensity(&"slider_a", t0 + Duration::from_millis(200)),
            0.0
        );
        assert!(!pulse.prune(t0 + Duration::from_millis(200)));
    }
}
