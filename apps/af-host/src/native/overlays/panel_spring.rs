//! 可变高度浮层共享近临界零过冲弹簧控制器（`edit_toolbar` / `audio_control` / `compact_audio` 共用）。
//!
//! - 采用近临界微过阻尼弹簧（ζ ≈ 1.013，~170–190ms 落定，零过冲）；
//! - 连续改高度时保持当前高度与速度连续，绝不重置动量；
//! - `MotionPolicy::Reduced` 下直接瞬切；收敛后停止驱动实现静止 0% GPU。

use std::time::Instant;

use af_motion::{MotionPolicy, Spring, SpringSpec};
use windows::Win32::Foundation::RECT;

/// 复用 `af_motion::SpringSpec::taskbar_restrained()`（ζ ≈ 1.009，零过冲、160～220ms 视觉落位）。
const PANEL_SPRING_SPEC: SpringSpec = SpringSpec::taskbar_restrained();
const MAX_STEP_DT_S: f32 = 0.05;
const CONTENT_FADE_MIN_OPACITY: f32 = 0.52;

/// 可变高度浮层弹簧状态（高度单位：DIP）。
#[derive(Clone, Debug)]
pub(in crate::native) struct PanelHeightSpring {
    height: Spring,
    content_opacity: Spring,
    initialized: bool,
    last_tick: Option<Instant>,
}

impl Default for PanelHeightSpring {
    fn default() -> Self {
        Self::new(MotionPolicy::Standard)
    }
}

impl PanelHeightSpring {
    pub(in crate::native) fn new(policy: MotionPolicy) -> Self {
        Self {
            height: Spring::with_policy(PANEL_SPRING_SPEC, 0.0, 0.0, policy),
            content_opacity: Spring::with_policy(PANEL_SPRING_SPEC, 1.0, 1.0, policy),
            initialized: false,
            last_tick: None,
        }
    }

    pub(in crate::native) fn set_policy(&mut self, policy: MotionPolicy) {
        self.height.policy = policy;
        self.content_opacity.policy = policy;
        if policy == MotionPolicy::Reduced {
            self.height.snap_to(self.height.target);
            self.content_opacity.snap_to(1.0);
            self.last_tick = None;
        }
    }

    pub(in crate::native) fn reset(&mut self) {
        self.initialized = false;
        self.last_tick = None;
        self.height.velocity = 0.0;
        self.content_opacity.snap_to(1.0);
    }

    /// 设定目标面板高度（DIP）。
    /// - 首次打开或 `MotionPolicy::Reduced` 时立即落位，避免启动从 0px 弹跳；
    /// - 后续变化保持位置与速度连续；若 `fade_content` 为 `true` 则叠加轻柔内容淡入。
    pub(in crate::native) fn retarget(
        &mut self,
        target_h_dip: f32,
        fade_content: bool,
        now: Instant,
    ) {
        let clean = if target_h_dip.is_finite() {
            target_h_dip.max(1.0)
        } else {
            return;
        };
        if !self.initialized || self.height.policy == MotionPolicy::Reduced {
            self.height.snap_to(clean);
            self.content_opacity.snap_to(1.0);
            self.initialized = true;
            self.last_tick = None;
            return;
        }
        let changed = (self.height.target - clean).abs() > 0.5;
        if changed {
            self.height.set_target(clean);
            if self.last_tick.is_none() {
                self.last_tick = Some(now);
            }
        }
        if fade_content {
            self.content_opacity.value = CONTENT_FADE_MIN_OPACITY;
            self.content_opacity.velocity = 0.0;
            self.content_opacity.set_target(1.0);
            if self.last_tick.is_none() {
                self.last_tick = Some(now);
            }
        }
    }

    /// 推进单步时间并返回 `(current_height_dip, content_opacity, animating)`。
    pub(in crate::native) fn step(&mut self, now: Instant) -> (f32, f32, bool) {
        if !self.initialized {
            return (0.0, 1.0, false);
        }
        if self.height.policy == MotionPolicy::Reduced {
            self.height.snap_to(self.height.target);
            self.content_opacity.snap_to(1.0);
            self.last_tick = None;
            return (self.height.value, 1.0, false);
        }
        let dt = self.last_tick.replace(now).map_or(1.0 / 60.0, |prev| {
            now.saturating_duration_since(prev)
                .as_secs_f32()
                .clamp(0.0, MAX_STEP_DT_S)
        });
        if !self.height.is_settled() {
            self.height.step(dt);
        }
        if !self.content_opacity.is_settled() {
            self.content_opacity.step(dt);
        }
        let animating = !self.height.is_settled() || !self.content_opacity.is_settled();
        if !animating {
            self.last_tick = None;
        }
        (
            self.height.value.max(1.0),
            self.content_opacity.value.clamp(0.0, 1.0),
            animating,
        )
    }

    pub(in crate::native) fn is_animating(&self) -> bool {
        self.initialized && (!self.height.is_settled() || !self.content_opacity.is_settled())
    }

    pub(in crate::native) const fn current_height_dip(&self) -> f32 {
        self.height.value
    }
}

/// 按锚定边计算过渡期屏幕像素矩形：
/// - `anchor_bottom == true`（底任务栏）：锁死 `bottom`（0 像素漂移），高度向上伸缩；
/// - `anchor_bottom == false`（顶/左/右任务栏）：锁死 `top`（0 像素漂移），高度向下伸缩。
pub(in crate::native) fn anchored_height_rect(
    base_rect: RECT,
    animated_h_px: i32,
    anchor_bottom: bool,
    work_area: RECT,
) -> RECT {
    let work_h = work_area.bottom.saturating_sub(work_area.top).max(1);
    let h = animated_h_px.clamp(1, work_h);
    let (top, bottom) = if anchor_bottom {
        let b = base_rect.bottom;
        (b.saturating_sub(h), b)
    } else {
        let t = base_rect.top;
        (t, t.saturating_add(h))
    };
    RECT {
        left: base_rect.left,
        top,
        right: base_rect.right,
        bottom,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn panel_height_spring_zero_overshoot_preserves_momentum_and_anchors_edge() {
        let t0 = Instant::now();
        let mut s = PanelHeightSpring::new(MotionPolicy::Standard);
        s.retarget(200.0, false, t0);
        let (h0, op0, anim0) = s.step(t0);
        assert_eq!(h0, 200.0);
        assert_eq!(op0, 1.0);
        assert!(!anim0);

        // 切换到更大目标 340 DIP，带内容淡入
        s.retarget(340.0, true, t0);
        let mut max_h = h0;
        let mut now = t0;
        let mut visual_settled_ms = 0u32;
        let mut fully_settled = false;
        for step_idx in 1..=60 {
            now += Duration::from_millis(16);
            let (h, op, anim) = s.step(now);
            max_h = max_h.max(h);
            assert!((CONTENT_FADE_MIN_OPACITY - 0.01..=1.0).contains(&op));
            if visual_settled_ms == 0 && (340.0 - h).abs() <= 2.8 {
                visual_settled_ms = step_idx * 16;
            }
            if !anim {
                fully_settled = true;
                break;
            }
        }
        assert!(max_h <= 340.5, "spring overshot to {max_h}");
        assert!(
            visual_settled_ms > 0 && visual_settled_ms <= 240,
            "spring visual settle too slowly: {visual_settled_ms}ms"
        );
        assert!(fully_settled, "spring did not reach epsilon idle");
        assert!(!s.is_animating());

        // 中途改目标保留速度
        s.retarget(220.0, false, now);
        now += Duration::from_millis(16);
        let (mid_h, _, _) = s.step(now);
        let vel_before = s.height.velocity;
        assert!(vel_before < -1.0);
        s.retarget(300.0, false, now);
        assert_eq!(s.current_height_dip(), mid_h);
        assert_eq!(s.height.velocity, vel_before);

        // 锚定边严格 0 像素漂移
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let base = RECT {
            left: 100,
            top: 600,
            right: 568,
            bottom: 1000,
        };
        let b_anim = anchored_height_rect(base, 260, true, work);
        assert_eq!(b_anim.bottom, base.bottom);
        assert_eq!(b_anim.top, base.bottom - 260);
        let t_anim = anchored_height_rect(base, 260, false, work);
        assert_eq!(t_anim.top, base.top);
        assert_eq!(t_anim.bottom, base.top + 260);

        // Reduced 策略瞬切
        let mut r = PanelHeightSpring::new(MotionPolicy::Reduced);
        r.retarget(180.0, true, t0);
        r.retarget(360.0, true, t0);
        let (rh, rop, ranim) = r.step(t0 + Duration::from_millis(16));
        assert_eq!(rh, 360.0);
        assert_eq!(rop, 1.0);
        assert!(!ranim);
    }
}
