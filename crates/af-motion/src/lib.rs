//! 跨宿主与组件的纯逻辑动效引擎（弹簧、缓动补间、无障碍降级与按需帧驱动）。
#![forbid(unsafe_code)]

use std::time::Instant;

/// 弹簧位置与速度的默认收敛容差。
pub const DEFAULT_EPSILON: f32 = 1e-3;

const MAX_STEP_DT_S: f32 = 10.0;
const MAX_SUBSTEP_DT_S: f32 = 1.0 / 240.0;
const TWEEN_SETTLE_TOLERANCE: f32 = 1e-6;

/// 动效策略（对应系统「减少动态效果」无障碍偏好）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MotionPolicy {
    #[default]
    Standard,
    Reduced,
}

/// 可按时间步推进并判定收敛的动效通道。
pub trait Animated {
    /// 推进单步时长 `dt`（秒；`dt <= 0` 或非有限值将被忽略）。
    fn step(&mut self, dt: f32);

    /// 当前通道是否已收敛静止。
    fn is_settled(&self) -> bool;
}

/// 驱动器单帧推进后向宿主返回的帧调度建议。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum FrameRequest {
    Continue,
    Idle,
}

/// 二阶阻尼弹簧参数（`F = -stiffness * (x - target) - damping * v`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringSpec {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

impl SpringSpec {
    /// 创建自定义弹簧参数。
    pub const fn new(stiffness: f32, damping: f32, mass: f32) -> Self {
        Self {
            stiffness,
            damping,
            mass,
        }
    }

    /// 紧凑利落预设（近临界阻尼，适合按钮与胶囊微交互）。
    pub const fn snappy() -> Self {
        Self::new(320.0, 36.0, 1.0)
    }

    /// 柔和舒缓预设（近临界阻尼，适合面板展开与大位移）。
    pub const fn gentle() -> Self {
        Self::new(120.0, 22.0, 1.0)
    }

    /// 灵动回弹预设（欠阻尼，产生自然过冲回弹）。
    pub const fn bouncy() -> Self {
        Self::new(240.0, 14.0, 1.0)
    }

    /// 歌词滚行预设（近临界阻尼，平移丝滑无多余回弹）。
    pub const fn lyric_scroll() -> Self {
        Self::new(150.0, 24.5, 1.0)
    }

    /// 歌词焦点缩放与辉光预设（轻盈响应）。
    pub const fn lyric_focus() -> Self {
        Self::new(220.0, 25.0, 1.0)
    }

    /// 任务栏岛位与块位克制弹簧预设（近临界微过阻尼 ζ ≈ 1.009，零过冲、160～220ms 视觉落位）。
    pub const fn taskbar_restrained() -> Self {
        Self::new(960.0, 62.5, 1.0)
    }

    fn is_valid(self) -> bool {
        self.stiffness.is_finite()
            && self.stiffness > 0.0
            && self.damping.is_finite()
            && self.damping > 0.0
            && self.mass.is_finite()
            && self.mass > 0.0
    }
}

impl Default for SpringSpec {
    fn default() -> Self {
        Self::snappy()
    }
}

/// 一维连续速度弹簧通道。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub spec: SpringSpec,
    pub policy: MotionPolicy,
}

impl Spring {
    /// 按默认标准策略创建从 `from` 指向 `target` 的弹簧。
    pub fn new(spec: SpringSpec, from: f32, target: f32) -> Self {
        Self::with_policy(spec, from, target, MotionPolicy::Standard)
    }

    /// 创建初始静止在 `value` 的弹簧。
    pub fn at(spec: SpringSpec, value: f32) -> Self {
        Self::new(spec, value, value)
    }

    /// 按指定动效策略创建弹簧；`Reduced` 下创建即直接落到 `target`。
    pub fn with_policy(spec: SpringSpec, from: f32, target: f32, policy: MotionPolicy) -> Self {
        let (clean_from, clean_target) = match (from.is_finite(), target.is_finite()) {
            (true, true) => (from, target),
            (false, true) => (target, target),
            (true, false) => (from, from),
            (false, false) => (0.0, 0.0),
        };
        let initial = match policy {
            MotionPolicy::Standard => clean_from,
            MotionPolicy::Reduced => clean_target,
        };
        Self {
            value: initial,
            velocity: 0.0,
            target: clean_target,
            spec,
            policy,
        }
    }

    /// 更新目标值并保持当前位置与速度连续；`Reduced` 下直接落到新目标。
    pub fn set_target(&mut self, target: f32) {
        if !target.is_finite() {
            return;
        }
        match self.policy {
            MotionPolicy::Standard => self.target = target,
            MotionPolicy::Reduced => self.snap_to(target),
        }
    }

    /// 立即跳转到指定值并清零速度。
    pub fn snap_to(&mut self, value: f32) {
        if !value.is_finite() {
            return;
        }
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    /// 判断位置误差与速度是否均小于收敛容差（无有效有限目标时视为静止，避免空转永动）。
    pub fn is_settled(&self) -> bool {
        if !self.target.is_finite() {
            return true;
        }
        if !self.value.is_finite() || !self.velocity.is_finite() {
            return false;
        }
        let pos_settled = (self.value - self.target).abs() < DEFAULT_EPSILON;
        pos_settled && self.velocity.abs() < DEFAULT_EPSILON
    }

    /// 推进单步时长 `dt`（秒）：采用无条件稳定隐式中点法配合子步长积分。
    pub fn step(&mut self, dt: f32) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        if !self.target.is_finite() {
            let fallback = if self.value.is_finite() {
                self.value
            } else {
                0.0
            };
            self.snap_to(fallback);
            return;
        }
        if !self.value.is_finite() || !self.velocity.is_finite() {
            self.snap_to(self.target);
            return;
        }
        if self.policy == MotionPolicy::Reduced || !self.spec.is_valid() || self.is_settled() {
            self.snap_to(self.target);
            return;
        }

        let prev_value = self.value;
        let clamped_dt = f64::from(dt.min(MAX_STEP_DT_S));
        let steps = ((clamped_dt / f64::from(MAX_SUBSTEP_DT_S)).ceil() as u32).max(1);
        let h = clamped_dt / f64::from(steps);
        let alpha = f64::from(self.spec.stiffness) / f64::from(self.spec.mass);
        let beta = f64::from(self.spec.damping) / f64::from(self.spec.mass);
        let half_h = 0.5 * h;
        let decay = half_h * beta + 0.25 * h * h * alpha;
        let denom = 1.0 + decay;
        let numer_v = 1.0 - decay;
        let eps = f64::from(DEFAULT_EPSILON);

        // 在 f64 位移空间积分，避免大坐标下 f32 ULP 量化截断导致稳态速度永不归零。
        let mut d = f64::from(self.value) - f64::from(self.target);
        let mut v = f64::from(self.velocity);
        for _ in 0..steps {
            let next_v = (numer_v * v - h * alpha * d) / denom;
            d += half_h * (v + next_v);
            v = next_v;
            if d.abs() < eps && v.abs() < eps {
                self.snap_to(self.target);
                return;
            }
        }
        let next_value = (f64::from(self.target) + d) as f32;
        let next_velocity = v as f32;
        if (next_value - self.target).abs() < DEFAULT_EPSILON
            && (next_velocity.abs() < DEFAULT_EPSILON
                || (next_value == prev_value && next_velocity.abs() < 0.1))
        {
            self.snap_to(self.target);
        } else {
            self.value = next_value;
            self.velocity = next_velocity;
        }
    }
}

impl Animated for Spring {
    fn step(&mut self, dt: f32) {
        Self::step(self, dt);
    }

    fn is_settled(&self) -> bool {
        Self::is_settled(self)
    }
}

/// 标准归一化缓动曲线。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Easing {
    #[default]
    Linear,
    EaseOutCubic,
    EaseInOutCubic,
    EaseOutExpo,
}

impl Easing {
    /// 对输入进度 `t` 夹取到 `0.0..=1.0` 后采样（`NaN` 返回 `0.0`）。
    pub fn sample(self, t: f32) -> f32 {
        if t.is_nan() {
            return 0.0;
        }
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::EaseOutCubic => 1.0 - (1.0 - t).powi(3),
            Self::EaseInOutCubic if t < 0.5 => 4.0 * t * t * t,
            Self::EaseInOutCubic => 1.0 - (-2.0 * t + 2.0).powi(3) * 0.5,
            Self::EaseOutExpo if t <= 0.0 => 0.0,
            Self::EaseOutExpo if t >= 1.0 => 1.0,
            Self::EaseOutExpo => 1.0 - (-10.0 * t).exp2(),
        }
    }
}

/// 固定时长缓动补间通道（`duration` 与 `elapsed` 单位均为秒）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tween {
    pub from: f32,
    pub to: f32,
    pub duration: f32,
    pub elapsed: f32,
    pub easing: Easing,
    pub policy: MotionPolicy,
}

impl Tween {
    /// 按默认标准策略创建补间通道。
    pub fn new(from: f32, to: f32, duration: f32, easing: Easing) -> Self {
        Self::with_policy(from, to, duration, easing, MotionPolicy::Standard)
    }

    /// 按指定动效策略创建补间；`Reduced` 或非正时长下创建即直接落到 `to`。
    pub fn with_policy(
        from: f32,
        to: f32,
        duration: f32,
        easing: Easing,
        policy: MotionPolicy,
    ) -> Self {
        let clean_duration = if duration.is_finite() && duration > 0.0 {
            duration
        } else {
            0.0
        };
        let (initial, elapsed) = if policy == MotionPolicy::Reduced || clean_duration == 0.0 {
            (to, clean_duration)
        } else {
            (from, 0.0)
        };
        Self {
            from: initial,
            to,
            duration: clean_duration,
            elapsed,
            easing,
            policy,
        }
    }

    /// 计算当前补间输出值。
    pub fn value(&self) -> f32 {
        if self.is_settled() {
            return self.to;
        }
        let progress = self.easing.sample(self.elapsed / self.duration);
        self.from + (self.to - self.from) * progress
    }

    /// 当前补间是否已完成。
    pub fn is_settled(&self) -> bool {
        let finished = self.duration <= 0.0 || self.elapsed >= self.duration;
        self.policy == MotionPolicy::Reduced || finished
    }

    /// 从当前实时值平滑重启到新目标 `to`；`Reduced` 下直接落到 `to`。
    pub fn retarget(&mut self, to: f32) {
        if !to.is_finite() {
            return;
        }
        if self.policy == MotionPolicy::Reduced || self.duration <= 0.0 {
            self.from = to;
            self.to = to;
            self.elapsed = self.duration;
        } else {
            let current = self.value();
            self.from = current;
            self.to = to;
            self.elapsed = 0.0;
        }
    }

    /// 推进单步时长 `dt`（秒）。
    pub fn step(&mut self, dt: f32) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        if self.policy == MotionPolicy::Reduced || self.duration <= 0.0 {
            self.from = self.to;
            self.elapsed = self.duration;
            return;
        }
        let next = (self.elapsed + dt).min(self.duration);
        let snap_tol = TWEEN_SETTLE_TOLERANCE * self.duration.max(1.0);
        self.elapsed = if self.duration - next <= snap_tol {
            self.duration
        } else {
            next
        };
    }
}

impl Animated for Tween {
    fn step(&mut self, dt: f32) {
        Self::step(self, dt);
    }

    fn is_settled(&self) -> bool {
        Self::is_settled(self)
    }
}

/// 多通道动效驱动器，统一推进并在全部静止时返回 `FrameRequest::Idle`。
#[derive(Default)]
pub struct Driver {
    channels: Vec<Box<dyn Animated>>,
}

impl Driver {
    /// 创建空驱动器。
    pub fn new() -> Self {
        Self {
            channels: Vec::new(),
        }
    }

    /// 注册动效通道并返回通道索引。
    pub fn push<A: Animated + 'static>(&mut self, channel: A) -> usize {
        let index = self.channels.len();
        self.channels.push(Box::new(channel));
        index
    }

    /// 当前持有的通道数。
    pub fn len(&self) -> usize {
        self.channels.len()
    }

    /// 是否未注册任何通道。
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    /// 清空全部通道。
    pub fn clear(&mut self) {
        self.channels.clear();
    }

    /// 是否存在尚未收敛的活跃通道。
    pub fn needs_frame(&self) -> bool {
        self.channels.iter().any(|ch| !ch.is_settled())
    }

    /// 推进所有活跃通道 `dt`（秒），并返回下一帧调度请求。
    pub fn tick(&mut self, dt: f32) -> FrameRequest {
        if dt > 0.0 && dt.is_finite() {
            for channel in &mut self.channels {
                if !channel.is_settled() {
                    channel.step(dt);
                }
            }
        }
        if self.needs_frame() {
            FrameRequest::Continue
        } else {
            FrameRequest::Idle
        }
    }
}

/// 计算两个 `Instant` 之间的秒级时长；若 `later <= earlier` 则返回 `0.0`。
pub fn dt_from_instants(earlier: Instant, later: Instant) -> f32 {
    later.saturating_duration_since(earlier).as_secs_f32()
}

/// 基于单调时钟 `Instant` 的帧间隔计时器。
#[derive(Clone, Copy, Debug, Default)]
pub struct MotionClock {
    last_instant: Option<Instant>,
}

impl MotionClock {
    /// 创建尚未采样的帧计时器。
    pub const fn new() -> Self {
        Self { last_instant: None }
    }

    /// 在宿主进入 `Idle` 时重置，避免下次唤醒首帧产生大跨度 `dt`。
    pub fn reset(&mut self) {
        self.last_instant = None;
    }

    /// 记录当前时刻并返回距上一帧的秒数（首帧返回 `0.0`）。
    pub fn tick(&mut self, now: Instant) -> f32 {
        let dt = match self.last_instant {
            Some(prev) => dt_from_instants(prev, now),
            None => 0.0,
        };
        self.last_instant = Some(now);
        dt
    }
}

/// 媒体播放时间轴平滑插值时钟（消除 SMTC 低频进度上报带来的顿挫）。
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaybackClock {
    position_ms: f64,
    playing: bool,
    initialized: bool,
    duration_ms: Option<f64>,
}

impl PlaybackClock {
    const SNAP_THRESHOLD_MS: f64 = 350.0;
    const DRIFT_BLEND: f64 = 0.25;
    const MAX_ADVANCE_DT_S: f32 = 0.25;

    pub const fn new() -> Self {
        Self {
            position_ms: 0.0,
            playing: false,
            initialized: false,
            duration_ms: None,
        }
    }

    /// 切歌时重置，下次同步立即落到新位置。
    pub fn reset(&mut self) {
        self.position_ms = 0.0;
        self.playing = false;
        self.initialized = false;
        self.duration_ms = None;
    }

    /// 接收外部媒体进度快照：暂停或大跳变（切歌/拖进度）瞬跳，播放中小偏差平滑吸收。
    pub fn sync(&mut self, reported_ms: u64, playing: bool, duration_ms: Option<u64>) {
        let reported = reported_ms as f64;
        self.duration_ms = duration_ms.filter(|&d| d > 0).map(|d| d as f64);
        if !self.initialized
            || !playing
            || (reported - self.position_ms).abs() > Self::SNAP_THRESHOLD_MS
        {
            self.position_ms = reported;
        } else {
            self.position_ms += (reported - self.position_ms) * Self::DRIFT_BLEND;
        }
        self.playing = playing;
        self.initialized = true;
    }

    /// 按帧间隔 `dt`（秒）推进平滑播放位置（毫秒）。
    pub fn advance(&mut self, dt_s: f32) -> f64 {
        if self.playing && dt_s.is_finite() && dt_s > 0.0 {
            self.position_ms += f64::from(dt_s.min(Self::MAX_ADVANCE_DT_S)) * 1000.0;
            if let Some(duration) = self.duration_ms {
                self.position_ms = self.position_ms.min(duration);
            }
        }
        self.position_ms
    }

    /// 按真实墙钟间隔 `dt_s`（秒）推进平滑播放位置（毫秒），不受单帧上限限制，用于 Idle 定时唤醒后补齐时间轴。
    pub fn advance_elapsed(&mut self, dt_s: f64) -> f64 {
        if self.playing && dt_s.is_finite() && dt_s > 0.0 {
            self.position_ms += dt_s * 1000.0;
            if let Some(duration) = self.duration_ms {
                self.position_ms = self.position_ms.min(duration);
            }
        }
        self.position_ms
    }

    pub fn position_ms(&self) -> f64 {
        self.position_ms
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn spring_presets_converge_to_target() {
        let presets = [
            SpringSpec::snappy(),
            SpringSpec::gentle(),
            SpringSpec::bouncy(),
        ];
        for spec in presets {
            let mut spring = Spring::new(spec, 0.0, 100.0);
            assert!(!spring.is_settled());

            for _ in 0..300 {
                spring.step(1.0 / 60.0);
                if spring.is_settled() {
                    break;
                }
            }
            assert!(spring.is_settled());
            assert_eq!(spring.value, 100.0);
            assert_eq!(spring.velocity, 0.0);
        }

        let mut stationary = Spring::at(SpringSpec::default(), 42.0);
        assert!(stationary.is_settled());
        stationary.set_target(10.0);
        assert!(!stationary.is_settled());
        stationary.snap_to(10.0);
        assert!(stationary.is_settled());
        assert_eq!(stationary.value, 10.0);
        assert_eq!(stationary.velocity, 0.0);
    }

    #[test]
    fn spring_retarget_preserves_position_and_velocity_continuity() {
        let mut spring = Spring::new(SpringSpec::snappy(), 0.0, 100.0);
        spring.step(0.05);

        let pos_before = spring.value;
        let vel_before = spring.velocity;
        assert!(pos_before > 0.0);
        assert!(vel_before > 10.0);

        spring.set_target(20.0);
        assert_eq!(spring.value, pos_before);
        assert_eq!(spring.velocity, vel_before);

        spring.step(1e-3);
        assert!((spring.value - pos_before).abs() < vel_before * 2e-3 + 1.0);
        assert!(spring.velocity > 0.0);

        for _ in 0..300 {
            spring.step(1.0 / 60.0);
        }
        assert!(spring.is_settled());
        assert_eq!(spring.value, 20.0);
    }

    #[test]
    fn underdamped_spring_overshoots_before_settling() {
        let mut spring = Spring::new(SpringSpec::bouncy(), 0.0, 1.0);
        let mut max_value = spring.value;

        for _ in 0..400 {
            spring.step(1.0 / 120.0);
            max_value = max_value.max(spring.value);
            if spring.is_settled() {
                break;
            }
        }

        assert!(max_value > 1.05);
        assert!(spring.is_settled());
        assert_eq!(spring.value, 1.0);
        assert_eq!(spring.velocity, 0.0);
    }

    #[test]
    fn large_dt_and_non_finite_inputs_stay_stable() {
        let mut bouncy = Spring::new(SpringSpec::bouncy(), 0.0, 1.0);
        bouncy.step(10.0);
        assert!(bouncy.is_settled());
        assert_eq!(bouncy.value, 1.0);
        assert_eq!(bouncy.velocity, 0.0);

        let stiff = SpringSpec::new(5000.0, 25.0, 1.0);
        let mut stiff_spring = Spring::new(stiff, -50.0, 50.0);
        stiff_spring.step(1e6);
        assert!(stiff_spring.value.is_finite());
        assert!(stiff_spring.velocity.is_finite());
        assert!(stiff_spring.is_settled());
        assert_eq!(stiff_spring.value, 50.0);

        let mut guarded = Spring::new(SpringSpec::snappy(), 2.0, 8.0);
        guarded.step(0.02);
        let saved_val = guarded.value;
        let saved_vel = guarded.velocity;
        for bad_dt in [0.0, -0.1, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            guarded.step(bad_dt);
            assert_eq!(guarded.value, saved_val);
            assert_eq!(guarded.velocity, saved_vel);
        }
        guarded.set_target(f32::NAN);
        assert_eq!(guarded.target, 8.0);

        let mut tween = Tween::new(0.0, 10.0, 1.0, Easing::Linear);
        tween.step(0.25);
        for bad_dt in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            tween.step(bad_dt);
            assert_eq!(tween.elapsed, 0.25);
        }
        tween.retarget(f32::NAN);
        assert_eq!(tween.to, 10.0);
    }

    #[test]
    fn easing_endpoints_clamping_and_monotonicity() {
        let curves = [
            Easing::Linear,
            Easing::EaseOutCubic,
            Easing::EaseInOutCubic,
            Easing::EaseOutExpo,
        ];

        for curve in curves {
            assert_eq!(curve.sample(-5.0), 0.0);
            assert_eq!(curve.sample(f32::NEG_INFINITY), 0.0);
            assert_eq!(curve.sample(f32::NAN), 0.0);
            assert_eq!(curve.sample(0.0), 0.0);
            assert_eq!(curve.sample(1.0), 1.0);
            assert_eq!(curve.sample(5.0), 1.0);
            assert_eq!(curve.sample(f32::INFINITY), 1.0);

            let mut prev = 0.0;
            for i in 1..=100 {
                let t = (i as f32) / 100.0;
                let y = curve.sample(t);
                assert!(y >= prev);
                assert!((0.0..=1.0).contains(&y));
                prev = y;
            }
        }
    }

    #[test]
    fn tween_progression_and_retarget_from_current_value() {
        let mut tween = Tween::new(0.0, 100.0, 1.0, Easing::EaseOutCubic);
        assert!(!tween.is_settled());
        assert_eq!(tween.value(), 0.0);

        tween.step(0.4);
        let mid = tween.value();
        assert!(mid > 40.0 && mid < 100.0);
        assert!(!tween.is_settled());

        tween.retarget(-50.0);
        assert_eq!(tween.from, mid);
        assert_eq!(tween.to, -50.0);
        assert_eq!(tween.elapsed, 0.0);
        assert_eq!(tween.value(), mid);
        assert!(!tween.is_settled());

        for _ in 0..60 {
            tween.step(1.0 / 60.0);
        }
        assert!(tween.is_settled());
        assert_eq!(tween.value(), -50.0);
    }

    #[test]
    fn reduced_motion_policy_lands_immediately() {
        let bouncy = SpringSpec::bouncy();
        let mut spring = Spring::with_policy(bouncy, 0.0, 50.0, MotionPolicy::Reduced);
        assert!(spring.is_settled());
        assert_eq!(spring.value, 50.0);
        assert_eq!(spring.velocity, 0.0);

        spring.set_target(80.0);
        assert!(spring.is_settled());
        assert_eq!(spring.value, 80.0);

        let curve = Easing::EaseInOutCubic;
        let mut tween = Tween::with_policy(0.0, 50.0, 0.5, curve, MotionPolicy::Reduced);
        assert!(tween.is_settled());
        assert_eq!(tween.value(), 50.0);

        tween.retarget(12.0);
        assert!(tween.is_settled());
        assert_eq!(tween.value(), 12.0);
    }

    #[test]
    fn driver_and_clock_report_continue_and_idle() {
        let mut driver = Driver::new();
        assert!(driver.is_empty());
        assert!(!driver.needs_frame());
        assert_eq!(driver.tick(1.0 / 60.0), FrameRequest::Idle);

        let snappy = SpringSpec::snappy();
        let reduced_spring = Spring::with_policy(snappy, 0.0, 1.0, MotionPolicy::Reduced);
        driver.push(reduced_spring);
        assert_eq!(driver.len(), 1);
        assert!(!driver.needs_frame());
        assert_eq!(driver.tick(1.0 / 60.0), FrameRequest::Idle);

        driver.push(Spring::new(snappy, 0.0, 1.0));
        driver.push(Tween::new(0.0, 1.0, 0.2, Easing::EaseOutExpo));
        assert_eq!(driver.len(), 3);
        assert!(driver.needs_frame());
        assert_eq!(driver.tick(1.0 / 60.0), FrameRequest::Continue);
        assert_eq!(driver.tick(f32::NAN), FrameRequest::Continue);

        let mut final_req = FrameRequest::Continue;
        for _ in 0..300 {
            final_req = driver.tick(1.0 / 60.0);
            if final_req == FrameRequest::Idle {
                break;
            }
        }
        assert_eq!(final_req, FrameRequest::Idle);
        assert!(!driver.needs_frame());

        driver.clear();
        assert!(driver.is_empty());

        let base = Instant::now();
        let later = base + Duration::from_millis(16);
        assert!((dt_from_instants(base, later) - 0.016).abs() < 1e-5);
        assert_eq!(dt_from_instants(later, base), 0.0);

        let mut clock = MotionClock::new();
        assert_eq!(clock.tick(base), 0.0);
        assert!((clock.tick(later) - 0.016).abs() < 1e-5);
        clock.reset();
        assert_eq!(clock.tick(later), 0.0);

        let mut playback = PlaybackClock::new();
        playback.sync(10_000, true, Some(60_000));
        assert_eq!(playback.position_ms(), 10_000.0);
        assert!((playback.advance(0.1) - 10_100.0).abs() < 1e-3);
        // 小偏差平滑吸收而非瞬跳
        playback.sync(10_180, true, Some(60_000));
        assert!(playback.position_ms() > 10_100.0 && playback.position_ms() < 10_180.0);
        // 大跳变（拖进度）瞬跳
        playback.sync(30_000, true, Some(60_000));
        assert_eq!(playback.position_ms(), 30_000.0);
        // 暂停时不推进
        playback.sync(30_000, false, Some(60_000));
        assert_eq!(playback.advance(0.2), 30_000.0);
    }

    #[test]
    fn spring_settles_cleanly_at_large_targets_without_f32_ulp_stall() {
        let spec = SpringSpec::new(140.0, 24.0, 1.0);
        for target in [300.0_f32, 2000.0_f32] {
            let mut spring = Spring::new(spec, 0.0, target);
            let mut settled = false;
            for _ in 0..180 {
                spring.step(1.0 / 60.0);
                if spring.is_settled() {
                    settled = true;
                    break;
                }
            }
            assert!(
                settled,
                "spring stalled at target={target}: value={}, velocity={}",
                spring.value, spring.velocity
            );
            assert_eq!(spring.value, target);
            assert_eq!(spring.velocity, 0.0);
        }

        // 高速穿越目标点且步长极小时不应误判定收敛提前吸附。
        let mut crossing = Spring::new(spec, 0.0, 300.0);
        crossing.value = 299.9998;
        crossing.velocity = 120.0;
        crossing.step(1.0 / 1000.0);
        assert!(!crossing.is_settled());
    }

    #[test]
    fn zero_damping_non_finite_springs_and_wall_clock_playback_converge() {
        let mut undamped = Spring::new(SpringSpec::new(200.0, 0.0, 1.0), 0.0, 40.0);
        assert!(!undamped.is_settled());
        undamped.step(1.0 / 60.0);
        assert!(undamped.is_settled());
        assert_eq!(undamped.value, 40.0);
        assert_eq!(undamped.velocity, 0.0);

        for (from, target, expected) in [
            (f32::NAN, 25.0, 25.0),
            (f32::INFINITY, -10.0, -10.0),
            (12.0, f32::NAN, 12.0),
            (f32::NAN, f32::NEG_INFINITY, 0.0),
        ] {
            let s = Spring::new(SpringSpec::snappy(), from, target);
            assert!(s.is_settled());
            assert_eq!(s.value, expected);
            assert_eq!(s.target, expected);
        }

        let mut corrupted = Spring::new(SpringSpec::snappy(), 0.0, 64.0);
        corrupted.value = f32::NAN;
        corrupted.velocity = f32::INFINITY;
        let mut driver = Driver::new();
        driver.push(corrupted);
        driver.push(Spring {
            value: 8.0,
            velocity: 3.0,
            target: f32::NAN,
            spec: SpringSpec::snappy(),
            policy: MotionPolicy::Standard,
        });
        assert_eq!(driver.tick(1.0 / 60.0), FrameRequest::Idle);
        assert!(!driver.needs_frame());

        let mut playback = PlaybackClock::new();
        playback.sync(10_000, true, Some(12_000));
        assert!((playback.advance_elapsed(1.5) - 11_500.0).abs() < 1e-6);
        assert_eq!(playback.advance_elapsed(2.0), 12_000.0);
        for ignored in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(playback.advance_elapsed(ignored), 12_000.0);
        }
        playback.sync(5_000, false, Some(12_000));
        assert_eq!(playback.advance_elapsed(3.0), 5_000.0);
    }

    #[test]
    fn taskbar_restrained_spring_settles_in_160_to_220ms_without_overshoot() {
        let spec = SpringSpec::taskbar_restrained();
        let dt = 1.0 / 120.0;

        let mut spring = Spring::new(spec, 0.0, 100.0);
        assert!(!spring.is_settled());
        let mut progress_160ms = None;
        let mut progress_220ms = None;
        for step in 1..=240 {
            spring.step(dt);
            assert!(
                spring.value <= 100.0 + 1e-4,
                "positive displacement overshot at step {step}: value={}",
                spring.value
            );
            let elapsed = step as f32 * dt;
            if progress_160ms.is_none() && elapsed >= 0.16 {
                progress_160ms = Some(spring.value / 100.0);
            }
            if progress_220ms.is_none() && elapsed >= 0.22 {
                progress_220ms = Some(spring.value / 100.0);
            }
        }
        let p160 = progress_160ms.expect("160ms progress sample");
        let p220 = progress_220ms.expect("220ms progress sample");
        assert!(
            p160 >= 0.94,
            "expected progress >= 0.94 at 0.16s, got {p160}"
        );
        assert!(
            p220 >= 0.985,
            "expected progress >= 0.985 at 0.22s, got {p220}"
        );
        assert!(spring.is_settled());
        assert_eq!(spring.value, 100.0);
        assert_eq!(spring.velocity, 0.0);

        let mut reduced = Spring::with_policy(spec, 0.0, 100.0, MotionPolicy::Reduced);
        assert!(reduced.is_settled());
        assert_eq!(reduced.value, 100.0);
        assert_eq!(reduced.velocity, 0.0);
        reduced.set_target(25.0);
        assert!(reduced.is_settled());
        assert_eq!(reduced.value, 25.0);
        assert_eq!(reduced.velocity, 0.0);

        let mut reverse = Spring::new(spec, 100.0, 0.0);
        for step in 1..=240 {
            reverse.step(dt);
            assert!(
                reverse.value >= -1e-4,
                "negative displacement overshot at step {step}: value={}",
                reverse.value
            );
        }
        assert!(reverse.is_settled());
        assert_eq!(reverse.value, 0.0);
        assert_eq!(reverse.velocity, 0.0);
    }
}
