//! 桌面计时卡片无阻塞弹簧缩放变形与完成态呼吸提示（复用 `af_motion::Spring`，零 Win32）。

use std::f32::consts::TAU;

use af_motion::{MotionPolicy, Spring, SpringSpec};
use af_render::Rect as DipRect;

/// 桌面计时卡片弹簧动效目标值（随尺寸与模式切换连续驱动，严禁重置动量）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) struct TimerMotionTargets {
    pub digits_y: f32,
    pub digits_size: f32,
    pub ring_alpha: f32,
    pub presets_alpha: f32,
    pub presets_offset_y: f32,
    pub extra_alpha: f32,
    pub extra_offset_y: f32,
    pub chrome_alpha: f32,
}

/// 当前帧采样得到的桌面计时卡片弹簧视觉参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) struct TimerMotionSnapshot {
    pub digits_y: f32,
    pub digits_size: f32,
    pub ring_alpha: f32,
    pub presets_alpha: f32,
    pub presets_offset_y: f32,
    pub extra_alpha: f32,
    pub extra_offset_y: f32,
    pub chrome_alpha: f32,
    pub completed_pulse: f32,
}

impl Default for TimerMotionSnapshot {
    fn default() -> Self {
        Self {
            digits_y: 0.0,
            digits_size: 32.0,
            ring_alpha: 1.0,
            presets_alpha: 1.0,
            presets_offset_y: 0.0,
            extra_alpha: 1.0,
            extra_offset_y: 0.0,
            chrome_alpha: 1.0,
            completed_pulse: 0.0,
        }
    }
}

/// 视口边缘 `smoothstep` 柔隐透明度（用于计次滚动列表与浮现子区）。
pub(in crate::native) fn viewport_edge_alpha(
    item_center_y: f32,
    viewport: DipRect,
    fade_h: f32,
) -> f32 {
    if !fade_h.is_finite() || fade_h <= 0.01 || viewport.h <= 0.0 {
        return 1.0;
    }
    let top_t = ((item_center_y - viewport.y) / fade_h).clamp(0.0, 1.0);
    let bot_t = ((viewport.y + viewport.h - item_center_y) / fade_h).clamp(0.0, 1.0);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    s(top_t) * s(bot_t)
}

/// 多通道连续速度弹簧管理器：拖拽缩放与模式切换只更新 `target`，绝不重置当前值与速度。
#[derive(Clone, Debug)]
pub(in crate::native) struct TimerCardMotion {
    initialized: bool,
    policy: MotionPolicy,
    digits_y: Spring,
    digits_size: Spring,
    ring_alpha: Spring,
    presets_alpha: Spring,
    presets_offset_y: Spring,
    extra_alpha: Spring,
    extra_offset_y: Spring,
    chrome_alpha: Spring,
    completed_active: bool,
    completed_acknowledged: bool,
    completed_phase_s: f32,
}

impl Default for TimerCardMotion {
    fn default() -> Self {
        Self::new(MotionPolicy::Standard)
    }
}

impl TimerCardMotion {
    pub(in crate::native) fn new(policy: MotionPolicy) -> Self {
        let layout_spec = SpringSpec::new(260.0, 32.0, 1.0);
        let fade_spec = SpringSpec::new(220.0, 29.0, 1.0);
        Self {
            initialized: false,
            policy,
            digits_y: Spring::with_policy(layout_spec, 0.0, 0.0, policy),
            digits_size: Spring::with_policy(layout_spec, 32.0, 32.0, policy),
            ring_alpha: Spring::with_policy(fade_spec, 1.0, 1.0, policy),
            presets_alpha: Spring::with_policy(fade_spec, 0.0, 0.0, policy),
            presets_offset_y: Spring::with_policy(layout_spec, 0.0, 0.0, policy),
            extra_alpha: Spring::with_policy(fade_spec, 0.0, 0.0, policy),
            extra_offset_y: Spring::with_policy(layout_spec, 0.0, 0.0, policy),
            chrome_alpha: Spring::with_policy(fade_spec, 1.0, 1.0, policy),
            completed_active: false,
            completed_acknowledged: false,
            completed_phase_s: 0.0,
        }
    }

    pub(in crate::native) fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
        for ch in self.channels_mut() {
            ch.policy = policy;
            if policy == MotionPolicy::Reduced {
                ch.snap_to(ch.target);
            }
        }
        if policy == MotionPolicy::Reduced {
            self.completed_phase_s = 0.0;
        }
    }

    pub(in crate::native) fn reset(&mut self) {
        self.initialized = false;
        self.completed_active = false;
        self.completed_acknowledged = false;
        self.completed_phase_s = 0.0;
    }

    /// 同步完成态呼吸提示；离开完成态后重置确认标记，以便下次到期重新呼吸提示。
    pub(in crate::native) fn sync_completed(&mut self, is_completed: bool) {
        if !is_completed {
            self.completed_active = false;
            self.completed_acknowledged = false;
            self.completed_phase_s = 0.0;
        } else if !self.completed_acknowledged {
            self.completed_active = true;
        }
    }

    /// 用户任意交互后立即停止完成态呼吸提示。
    pub(in crate::native) fn acknowledge_completion(&mut self) {
        if self.completed_active {
            self.completed_acknowledged = true;
            self.completed_active = false;
            self.completed_phase_s = 0.0;
        }
    }

    /// 更新布局目标值：首次调用直接落位防启动飞跃，后续严格保留弹簧当前位置与速度。
    pub(in crate::native) fn set_targets(&mut self, targets: TimerMotionTargets) {
        if !self.initialized || self.policy == MotionPolicy::Reduced {
            self.digits_y.snap_to(targets.digits_y);
            self.digits_size.snap_to(targets.digits_size);
            self.ring_alpha.snap_to(targets.ring_alpha);
            self.presets_alpha.snap_to(targets.presets_alpha);
            self.presets_offset_y.snap_to(targets.presets_offset_y);
            self.extra_alpha.snap_to(targets.extra_alpha);
            self.extra_offset_y.snap_to(targets.extra_offset_y);
            self.chrome_alpha.snap_to(targets.chrome_alpha);
            self.initialized = true;
            return;
        }
        self.digits_y.set_target(targets.digits_y);
        self.digits_size.set_target(targets.digits_size);
        self.ring_alpha.set_target(targets.ring_alpha);
        self.presets_alpha.set_target(targets.presets_alpha);
        self.presets_offset_y.set_target(targets.presets_offset_y);
        self.extra_alpha.set_target(targets.extra_alpha);
        self.extra_offset_y.set_target(targets.extra_offset_y);
        self.chrome_alpha.set_target(targets.chrome_alpha);
    }

    /// 推进单步时间并返回当前帧快照及是否仍需下一帧（全收敛且非完成态呼吸时返回 `false`）。
    pub(in crate::native) fn step(&mut self, dt_s: f32) -> (TimerMotionSnapshot, bool) {
        let dt = if dt_s.is_finite() && dt_s > 0.0 {
            dt_s.min(0.1)
        } else {
            0.0
        };
        let mut animating = false;
        for ch in self.channels_mut() {
            if !ch.is_settled() {
                ch.step(dt);
            }
            if !ch.is_settled() {
                animating = true;
            }
        }
        let completed_pulse = if self.completed_active && self.policy == MotionPolicy::Standard {
            self.completed_phase_s = (self.completed_phase_s + dt) % 10.0;
            animating = true;
            0.5 + 0.5 * (self.completed_phase_s * TAU * 0.65).sin()
        } else {
            0.0
        };
        let snap = TimerMotionSnapshot {
            digits_y: self.digits_y.value,
            digits_size: self.digits_size.value.max(10.0),
            ring_alpha: self.ring_alpha.value.clamp(0.0, 1.0),
            presets_alpha: self.presets_alpha.value.clamp(0.0, 1.0),
            presets_offset_y: self.presets_offset_y.value,
            extra_alpha: self.extra_alpha.value.clamp(0.0, 1.0),
            extra_offset_y: self.extra_offset_y.value,
            chrome_alpha: self.chrome_alpha.value.clamp(0.0, 1.0),
            completed_pulse,
        };
        (snap, animating)
    }

    fn channels_mut(&mut self) -> [&mut Spring; 8] {
        [
            &mut self.digits_y,
            &mut self.digits_size,
            &mut self.ring_alpha,
            &mut self.presets_alpha,
            &mut self.presets_offset_y,
            &mut self.extra_alpha,
            &mut self.extra_offset_y,
            &mut self.chrome_alpha,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_retarget_preserves_momentum_and_settles_to_idle() {
        let mut motion = TimerCardMotion::new(MotionPolicy::Standard);
        let compact = TimerMotionTargets {
            digits_y: 60.0,
            digits_size: 28.0,
            ring_alpha: 0.3,
            presets_alpha: 0.0,
            presets_offset_y: 10.0,
            extra_alpha: 0.0,
            extra_offset_y: 12.0,
            chrome_alpha: 0.0,
        };
        let expanded = TimerMotionTargets {
            digits_y: 80.0,
            digits_size: 40.0,
            ring_alpha: 1.0,
            presets_alpha: 1.0,
            presets_offset_y: 0.0,
            extra_alpha: 1.0,
            extra_offset_y: 0.0,
            chrome_alpha: 1.0,
        };

        // 首次调用直接 snap 到初始值，避免启动飞跃
        motion.set_targets(compact);
        let (s0, anim0) = motion.step(0.0);
        assert!(!anim0);
        assert_eq!(s0.digits_size, 28.0);
        assert_eq!(s0.presets_alpha, 0.0);

        // 拉大后推进若干帧，产生动量
        motion.set_targets(expanded);
        let mut prev = s0;
        for _ in 0..4 {
            let (s, anim) = motion.step(1.0 / 60.0);
            assert!(anim);
            prev = s;
        }
        assert!(prev.digits_size > 28.0 && prev.digits_size < 40.0);
        let vel_before = motion.digits_size.velocity;
        assert!(vel_before > 1.0);

        // 中途改目标不得重置位置与速度
        motion.set_targets(TimerMotionTargets {
            digits_size: 34.0,
            ..expanded
        });
        assert_eq!(motion.digits_size.value, prev.digits_size);
        assert_eq!(motion.digits_size.velocity, vel_before);

        // 足够步数后完全收敛进入 Idle
        let mut settled = false;
        for _ in 0..240 {
            let (_, anim) = motion.step(1.0 / 60.0);
            if !anim {
                settled = true;
                break;
            }
        }
        assert!(settled);
        assert_eq!(motion.digits_size.value, 34.0);
    }

    #[test]
    fn completed_pulse_stops_on_ack_and_reduced_motion_snaps() {
        let mut motion = TimerCardMotion::new(MotionPolicy::Standard);
        motion.sync_completed(true);
        let (s1, anim1) = motion.step(0.2);
        assert!(anim1);
        assert!(s1.completed_pulse > 0.0);

        motion.acknowledge_completion();
        let (s2, anim2) = motion.step(1.0 / 60.0);
        assert!(!anim2);
        assert_eq!(s2.completed_pulse, 0.0);

        let mut reduced = TimerCardMotion::new(MotionPolicy::Reduced);
        reduced.set_targets(TimerMotionTargets {
            digits_y: 42.0,
            digits_size: 36.0,
            ring_alpha: 1.0,
            presets_alpha: 1.0,
            presets_offset_y: 0.0,
            extra_alpha: 1.0,
            extra_offset_y: 0.0,
            chrome_alpha: 1.0,
        });
        reduced.sync_completed(true);
        let (sr, animr) = reduced.step(0.1);
        assert!(!animr);
        assert_eq!(sr.digits_size, 36.0);
        assert_eq!(sr.completed_pulse, 0.0);
    }

    #[test]
    fn viewport_edge_alpha_fades_smoothly() {
        let vp = DipRect::new(0.0, 100.0, 200.0, 100.0);
        assert_eq!(viewport_edge_alpha(100.0, vp, 16.0), 0.0);
        let mid_edge = viewport_edge_alpha(108.0, vp, 16.0);
        assert!((mid_edge - 0.5).abs() < 1e-4);
        assert_eq!(viewport_edge_alpha(150.0, vp, 16.0), 1.0);
        assert_eq!(viewport_edge_alpha(200.0, vp, 16.0), 0.0);
    }
}
