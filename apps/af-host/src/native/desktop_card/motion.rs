//! 桌面媒体卡弹簧动效状态机（进度条悬停展开、沉浸模式 1.2s 淡隐、流光底纹 400ms 交叉渐变，零 Win32）。

use std::time::{Duration, Instant};

use af_motion::{Easing, MotionPolicy, Spring, SpringSpec, Tween};

pub(in crate::native) const IMMERSIVE_HIDE_DELAY: Duration = Duration::from_millis(1_200);
pub(in crate::native) const AMBIENT_CROSSFADE_SECS: f32 = 0.40;
pub(in crate::native) const IMMERSIVE_SLIDE_DIP: f32 = 4.0;

/// 单帧输入条件。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct CardMotionInputs {
    pub immersive_mode: bool,
    /// 指针在卡内、拖拽进度条、拖动/缩放窗口、编辑态或有交互浮层/右键菜单打开时保持控制栏可见。
    pub keep_chrome_visible: bool,
    pub progress_hovered_or_dragging: bool,
}

/// 当前帧采样的动效输出快照。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) struct CardMotionSnapshot {
    pub progress_hover_t: f32,
    pub chrome_alpha: f32,
    pub chrome_offset_y: f32,
    pub ambient_crossfade_t: f32,
    pub ambient_crossfade_settled: bool,
}

impl Default for CardMotionSnapshot {
    fn default() -> Self {
        Self {
            progress_hover_t: 0.0,
            chrome_alpha: 1.0,
            chrome_offset_y: 0.0,
            ambient_crossfade_t: 1.0,
            ambient_crossfade_settled: true,
        }
    }
}

/// 连续速度弹簧 + 交叉渐变驱动器（严禁重设位置与速度）。
#[derive(Clone, Debug)]
pub(in crate::native) struct DesktopCardMotion {
    policy: MotionPolicy,
    progress_hover: Spring,
    chrome_alpha: Spring,
    chrome_offset_y: Spring,
    ambient_crossfade: Tween,
    immersive_leave_at: Option<Instant>,
}

impl Default for DesktopCardMotion {
    fn default() -> Self {
        Self::new(MotionPolicy::Standard)
    }
}

impl DesktopCardMotion {
    pub(in crate::native) fn new(policy: MotionPolicy) -> Self {
        let fade_spec = SpringSpec::new(220.0, 29.0, 1.0);
        let mut ambient_crossfade = Tween::with_policy(
            1.0,
            1.0,
            AMBIENT_CROSSFADE_SECS,
            Easing::EaseInOutCubic,
            policy,
        );
        ambient_crossfade.elapsed = ambient_crossfade.duration;
        Self {
            policy,
            progress_hover: Spring::with_policy(SpringSpec::snappy(), 0.0, 0.0, policy),
            chrome_alpha: Spring::with_policy(fade_spec, 1.0, 1.0, policy),
            chrome_offset_y: Spring::with_policy(fade_spec, 0.0, 0.0, policy),
            ambient_crossfade,
            immersive_leave_at: None,
        }
    }

    pub(in crate::native) fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
        for ch in [
            &mut self.progress_hover,
            &mut self.chrome_alpha,
            &mut self.chrome_offset_y,
        ] {
            ch.policy = policy;
            if policy == MotionPolicy::Reduced {
                ch.snap_to(ch.target);
            }
        }
        self.ambient_crossfade.policy = policy;
        if policy == MotionPolicy::Reduced {
            self.ambient_crossfade.retarget(1.0);
        }
    }

    pub(in crate::native) fn reset(&mut self) {
        self.progress_hover.snap_to(0.0);
        self.chrome_alpha.snap_to(1.0);
        self.chrome_offset_y.snap_to(0.0);
        self.ambient_crossfade.from = 1.0;
        self.ambient_crossfade.to = 1.0;
        self.ambient_crossfade.elapsed = self.ambient_crossfade.duration;
        self.immersive_leave_at = None;
    }

    /// 切歌时启动约 `400ms` 封面流光底纹交叉渐变。
    pub(in crate::native) fn start_ambient_crossfade(&mut self) {
        if self.policy == MotionPolicy::Reduced {
            self.ambient_crossfade.from = 1.0;
            self.ambient_crossfade.to = 1.0;
            self.ambient_crossfade.elapsed = self.ambient_crossfade.duration;
        } else {
            self.ambient_crossfade.from = 0.0;
            self.ambient_crossfade.to = 1.0;
            self.ambient_crossfade.elapsed = 0.0;
        }
    }

    /// 推进单步时间，返回当前动效快照、是否仍需逐帧续跑以及 `1.2s` 沉浸淡隐定时唤醒延迟（毫秒）。
    pub(in crate::native) fn step(
        &mut self,
        now: Instant,
        dt_s: f32,
        inputs: CardMotionInputs,
    ) -> (CardMotionSnapshot, bool, Option<u32>) {
        let dt = if dt_s.is_finite() && dt_s > 0.0 {
            dt_s.min(0.1)
        } else {
            0.0
        };

        let mut wake_delay_ms = None;
        let chrome_visible = if !inputs.immersive_mode || inputs.keep_chrome_visible {
            self.immersive_leave_at = None;
            true
        } else {
            let leave_at = *self.immersive_leave_at.get_or_insert(now);
            let elapsed = now.saturating_duration_since(leave_at);
            if elapsed >= IMMERSIVE_HIDE_DELAY {
                false
            } else {
                let rem = IMMERSIVE_HIDE_DELAY.saturating_sub(elapsed);
                wake_delay_ms = Some((rem.as_millis().min(u128::from(u32::MAX)) as u32).max(1));
                true
            }
        };

        self.progress_hover
            .set_target(if inputs.progress_hovered_or_dragging && chrome_visible {
                1.0
            } else {
                0.0
            });
        self.chrome_alpha
            .set_target(if chrome_visible { 1.0 } else { 0.0 });
        self.chrome_offset_y.set_target(if chrome_visible {
            0.0
        } else {
            IMMERSIVE_SLIDE_DIP
        });

        let mut animating = false;
        for ch in [
            &mut self.progress_hover,
            &mut self.chrome_alpha,
            &mut self.chrome_offset_y,
        ] {
            if !ch.is_settled() {
                ch.step(dt);
            }
            if !ch.is_settled() {
                animating = true;
            }
        }
        if !self.ambient_crossfade.is_settled() {
            self.ambient_crossfade.step(dt);
        }
        let crossfade_settled = self.ambient_crossfade.is_settled();
        if !crossfade_settled {
            animating = true;
        }

        let snap = CardMotionSnapshot {
            progress_hover_t: self.progress_hover.value.clamp(0.0, 1.0),
            chrome_alpha: self.chrome_alpha.value.clamp(0.0, 1.0),
            chrome_offset_y: self.chrome_offset_y.value.clamp(0.0, IMMERSIVE_SLIDE_DIP),
            ambient_crossfade_t: self.ambient_crossfade.value().clamp(0.0, 1.0),
            ambient_crossfade_settled: crossfade_settled,
        };
        (snap, animating, wake_delay_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immersive_mode_waits_1200ms_before_fading_and_wakes_immediately_on_hover() {
        let mut motion = DesktopCardMotion::new(MotionPolicy::Standard);
        let t0 = Instant::now();

        // 离开卡片瞬间仍保持可见，并安排约 1200ms 定时唤醒（0 FPS）。
        let left = CardMotionInputs {
            immersive_mode: true,
            keep_chrome_visible: false,
            progress_hovered_or_dragging: false,
        };
        let (s0, anim0, wake0) = motion.step(t0, 0.0, left);
        assert_eq!(s0.chrome_alpha, 1.0);
        assert!(!anim0);
        assert_eq!(wake0, Some(1_200));

        // 600ms 时仍处于宽限期，不启动淡隐。
        let t1 = t0 + Duration::from_millis(600);
        let (s1, anim1, wake1) = motion.step(t1, 0.0, left);
        assert_eq!(s1.chrome_alpha, 1.0);
        assert!(!anim1);
        assert_eq!(wake1, Some(600));

        // 满 1200ms 后启动弹簧柔和淡隐。
        let t2 = t0 + Duration::from_millis(1_200);
        let (s2, anim2, wake2) = motion.step(t2, 1.0 / 60.0, left);
        assert!(anim2);
        assert_eq!(wake2, None);
        assert!(s2.chrome_alpha < 1.0 && s2.chrome_alpha > 0.0);

        // 中途移入卡片：保留速度连续反向回弹。
        let vel_before = motion.chrome_alpha.velocity;
        let hovered = CardMotionInputs {
            immersive_mode: true,
            keep_chrome_visible: true,
            progress_hovered_or_dragging: false,
        };
        let (s3, anim3, wake3) = motion.step(t2 + Duration::from_millis(16), 0.0, hovered);
        assert!(anim3);
        assert_eq!(wake3, None);
        assert_eq!(motion.chrome_alpha.velocity, vel_before);
        assert_eq!(s3.chrome_alpha, s2.chrome_alpha);

        // 收敛后回到 Idle。
        let mut settled = false;
        for i in 0..240 {
            let (s, anim, _) =
                motion.step(t2 + Duration::from_millis(32 + i * 16), 1.0 / 60.0, hovered);
            if !anim {
                assert_eq!(s.chrome_alpha, 1.0);
                assert_eq!(s.chrome_offset_y, 0.0);
                settled = true;
                break;
            }
        }
        assert!(settled);
    }

    #[test]
    fn ambient_crossfade_and_reduced_motion_behave_correctly() {
        let mut motion = DesktopCardMotion::new(MotionPolicy::Standard);
        let t0 = Instant::now();
        motion.start_ambient_crossfade();
        let (s_start, anim_start, _) = motion.step(t0, 0.0, CardMotionInputs::default());
        assert!(anim_start);
        assert!(!s_start.ambient_crossfade_settled);
        assert_eq!(s_start.ambient_crossfade_t, 0.0);

        let (s_mid, anim_mid, _) = motion.step(t0, 0.10, CardMotionInputs::default());
        assert!(anim_mid);
        assert!(s_mid.ambient_crossfade_t > 0.0 && s_mid.ambient_crossfade_t < 1.0);

        for _ in 0..10 {
            let _ = motion.step(t0, 0.05, CardMotionInputs::default());
        }
        let (s_end, anim_end, _) = motion.step(t0, 0.05, CardMotionInputs::default());
        assert!(!anim_end);
        assert!(s_end.ambient_crossfade_settled);
        assert_eq!(s_end.ambient_crossfade_t, 1.0);

        // Reduced 策略直接瞬切。
        let mut reduced = DesktopCardMotion::new(MotionPolicy::Reduced);
        reduced.start_ambient_crossfade();
        let (sr, animr, _) = reduced.step(
            t0 + Duration::from_secs(2),
            0.0,
            CardMotionInputs {
                immersive_mode: true,
                keep_chrome_visible: false,
                progress_hovered_or_dragging: true,
            },
        );
        assert!(!animr);
        assert_eq!(sr.ambient_crossfade_t, 1.0);
        assert_eq!(sr.chrome_alpha, 1.0); // 仍未过 1.2s

        let (sr2, animr2, _) = reduced.step(
            t0 + Duration::from_secs(4),
            0.0,
            CardMotionInputs {
                immersive_mode: true,
                keep_chrome_visible: false,
                progress_hovered_or_dragging: true,
            },
        );
        assert!(!animr2);
        assert_eq!(sr2.chrome_alpha, 0.0);
        assert_eq!(sr2.progress_hover_t, 0.0);
    }
}
