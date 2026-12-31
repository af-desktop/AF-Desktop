//! 任务栏自动隐藏动画、显隐决策与同安全区回位过渡纯状态机（零 Win32 依赖）。

/// 确认显隐动画结束所需的连续稳定样本数（默认 50ms 采样 × 2 = 100ms）。
pub const REQUIRED_STABLE_SAMPLES: u32 = 2;

/// 任务栏仅剩不超过该物理像素数的边缘触发带时判定为已自动隐藏。
pub const HIDDEN_EDGE_PIXELS: i32 = 4;

/// 屏幕物理像素矩形（与平台无关的纯几何类型）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub const fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub const fn is_valid(self) -> bool {
        self.right > self.left && self.bottom > self.top
    }
}

/// 任务栏自动隐藏与显隐运动观察状态（对齐旧版 `TaskbarMotionState`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskbarMotionState {
    pub has_observation: bool,
    pub last_rect: ScreenRect,
    pub stable_samples: u32,
    pub is_moving: bool,
    pub is_hidden: bool,
}

impl TaskbarMotionState {
    /// 任务栏正在自动隐藏/弹出动画，或已稳定收起至屏幕边缘时挂起宿主布局、采样与输入。
    pub const fn is_presentation_suspended(self) -> bool {
        self.is_moving || self.is_hidden
    }
}

/// 仅沿任务栏横轴平移且尺寸不变时可复用稳定定位；尺寸或主轴变化（换屏/改停靠边/分辨率变化）必须重新定位。
pub const fn can_reuse_placement(
    stable_rect: ScreenRect,
    current_rect: ScreenRect,
    vertical: bool,
) -> bool {
    if !stable_rect.is_valid()
        || !current_rect.is_valid()
        || stable_rect.width() != current_rect.width()
        || stable_rect.height() != current_rect.height()
    {
        return false;
    }
    if vertical {
        stable_rect.top == current_rect.top && stable_rect.bottom == current_rect.bottom
    } else {
        stable_rect.left == current_rect.left && stable_rect.right == current_rect.right
    }
}

/// 按任务栏与显示器的横轴交集判断任务栏是否仅剩屏幕边缘触发带（<= 4 px）可见。
pub const fn is_hidden_at_edge(
    taskbar_rect: ScreenRect,
    monitor_bounds: ScreenRect,
    vertical: bool,
) -> bool {
    if !taskbar_rect.is_valid() || !monitor_bounds.is_valid() {
        return false;
    }
    let visible_cross = if vertical {
        let right = if taskbar_rect.right < monitor_bounds.right {
            taskbar_rect.right
        } else {
            monitor_bounds.right
        };
        let left = if taskbar_rect.left > monitor_bounds.left {
            taskbar_rect.left
        } else {
            monitor_bounds.left
        };
        right.saturating_sub(left)
    } else {
        let bottom = if taskbar_rect.bottom < monitor_bounds.bottom {
            taskbar_rect.bottom
        } else {
            monitor_bounds.bottom
        };
        let top = if taskbar_rect.top > monitor_bounds.top {
            taskbar_rect.top
        } else {
            monitor_bounds.top
        };
        bottom.saturating_sub(top)
    };
    visible_cross <= HIDDEN_EDGE_PIXELS
}

/// 推进一次任务栏矩形观察（对齐旧版 `TaskbarMotionPolicy.Observe`）。
///
/// - 首个有效矩形直接建立稳定基线，不误入移动态；
/// - 后续矩形变化立即进入移动态并将稳定样本归零；
/// - `allow_stable_sample == false`（如高频 WinEvent）在矩形未变时不递增稳定样本，
///   防止在 Shell 动画中途过早解除冻结。
pub const fn observe_motion(
    previous: TaskbarMotionState,
    taskbar_rect: ScreenRect,
    monitor_bounds: ScreenRect,
    vertical: bool,
    allow_stable_sample: bool,
) -> TaskbarMotionState {
    if !taskbar_rect.is_valid() || !monitor_bounds.is_valid() {
        return previous;
    }
    if !previous.has_observation {
        return TaskbarMotionState {
            has_observation: true,
            last_rect: taskbar_rect,
            stable_samples: REQUIRED_STABLE_SAMPLES,
            is_moving: false,
            is_hidden: is_hidden_at_edge(taskbar_rect, monitor_bounds, vertical),
        };
    }
    let changed = taskbar_rect.left != previous.last_rect.left
        || taskbar_rect.top != previous.last_rect.top
        || taskbar_rect.right != previous.last_rect.right
        || taskbar_rect.bottom != previous.last_rect.bottom;
    if !changed && !allow_stable_sample {
        return previous;
    }
    let stable_samples = if changed {
        0
    } else {
        let next = previous.stable_samples.saturating_add(1);
        if next > REQUIRED_STABLE_SAMPLES {
            REQUIRED_STABLE_SAMPLES
        } else {
            next
        }
    };
    let is_moving = changed || (previous.is_moving && stable_samples < REQUIRED_STABLE_SAMPLES);
    let is_hidden = if is_moving {
        previous.is_hidden
    } else {
        is_hidden_at_edge(taskbar_rect, monitor_bounds, vertical)
    };
    TaskbarMotionState {
        has_observation: true,
        last_rect: taskbar_rect,
        stable_samples,
        is_moving,
        is_hidden,
    }
}

/// 任务栏宿主窗口的显隐决策（对齐旧版 `TaskbarHostVisibility`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskbarHostVisibility {
    Visible,
    Collapsed,
}

/// 将任务栏运动状态、静置层是否为空与是否具备可复用稳定定位合成为宿主窗口显隐结论。
///
/// - 运动期仅在具备可复用稳定定位时保持可见，由父任务栏原生带动平滑滑出/滑入；
/// - 稳定收起时必须由宿主主动隐藏，避免截留屏幕边缘 2px 唤出鼠标事件。
pub const fn resolve_host_visibility(
    motion: TaskbarMotionState,
    content_empty: bool,
    has_reusable_placement: bool,
) -> TaskbarHostVisibility {
    if content_empty {
        return TaskbarHostVisibility::Collapsed;
    }
    if motion.is_moving {
        return if has_reusable_placement {
            TaskbarHostVisibility::Visible
        } else {
            TaskbarHostVisibility::Collapsed
        };
    }
    if motion.is_hidden {
        TaskbarHostVisibility::Collapsed
    } else {
        TaskbarHostVisibility::Visible
    }
}

/// 同一安全区内的短时三次缓出位置/宽度回位过渡（对齐旧版 `TaskbarReturnTransition`）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReturnTransition {
    from_position: f64,
    from_width: f64,
    target_position: f64,
    target_width: f64,
    started_secs: f64,
    duration_secs: f64,
    active: bool,
}

impl ReturnTransition {
    pub const fn is_active(&self) -> bool {
        self.active
    }

    pub const fn target_position(&self) -> f64 {
        self.target_position
    }

    pub const fn target_width(&self) -> f64 {
        self.target_width
    }

    pub fn retarget(
        &mut self,
        position: f64,
        width: f64,
        target_position: f64,
        target_width: f64,
        now_secs: f64,
        duration_secs: f64,
    ) {
        if self.active
            && (self.target_position - target_position).abs() < f64::EPSILON
            && (self.target_width - target_width).abs() < f64::EPSILON
        {
            return;
        }
        self.from_position = position;
        self.from_width = width;
        self.target_position = target_position;
        self.target_width = target_width;
        self.started_secs = now_secs;
        self.duration_secs = duration_secs.max(0.0);
        self.active = self.duration_secs > 0.0
            && ((position - target_position).abs() > 1.0 || (width - target_width).abs() > 1.0);
    }

    pub fn advance(&mut self, now_secs: f64) -> (f64, f64) {
        if !self.active {
            return (self.target_position, self.target_width);
        }
        let elapsed = (now_secs - self.started_secs).max(0.0);
        let progress = if self.duration_secs <= 0.0 {
            1.0
        } else {
            (elapsed / self.duration_secs).clamp(0.0, 1.0)
        };
        let eased = 1.0 - (1.0 - progress).powi(3);
        let pos = self.from_position + (self.target_position - self.from_position) * eased;
        let width = self.from_width + (self.target_width - self.from_width) * eased;
        if progress >= 1.0 {
            self.active = false;
            (self.target_position, self.target_width)
        } else {
            (pos, width)
        }
    }

    pub fn stop(&mut self) {
        self.active = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON_PRIMARY: ScreenRect = ScreenRect::new(0, 0, 2560, 1440);
    const MON_SECONDARY: ScreenRect = ScreenRect::new(2560, 0, 4480, 1080);

    #[test]
    fn first_observation_establishes_stable_baseline_for_visible_and_hidden_taskbar() {
        let shown = ScreenRect::new(0, 1392, 2560, 1440);
        let state = observe_motion(
            TaskbarMotionState::default(),
            shown,
            MON_PRIMARY,
            false,
            true,
        );
        assert!(state.has_observation);
        assert!(!state.is_moving);
        assert!(!state.is_hidden);
        assert!(!state.is_presentation_suspended());
        assert_eq!(state.stable_samples, REQUIRED_STABLE_SAMPLES);

        let hidden = ScreenRect::new(0, 1438, 2560, 1486);
        let hidden_state = observe_motion(
            TaskbarMotionState::default(),
            hidden,
            MON_PRIMARY,
            false,
            true,
        );
        assert!(!hidden_state.is_moving);
        assert!(hidden_state.is_hidden);
        assert!(hidden_state.is_presentation_suspended());
    }

    #[test]
    fn auto_hide_slide_out_and_reveal_cycle_respects_win_event_guard_and_visibility() {
        let shown = ScreenRect::new(0, 1392, 2560, 1440);
        let mid_slide = ScreenRect::new(0, 1416, 2560, 1464);
        let hidden = ScreenRect::new(0, 1438, 2560, 1486);

        // 稳态展开
        let mut s = observe_motion(
            TaskbarMotionState::default(),
            shown,
            MON_PRIMARY,
            false,
            true,
        );
        assert_eq!(
            resolve_host_visibility(s, false, true),
            TaskbarHostVisibility::Visible
        );

        // 开始向下收起：进入移动态，允许复用定位保持可见跟随父任务栏平滑移动
        s = observe_motion(s, mid_slide, MON_PRIMARY, false, false);
        assert!(s.is_moving);
        assert!(!s.is_hidden);
        assert!(can_reuse_placement(shown, mid_slide, false));
        assert_eq!(
            resolve_host_visibility(s, false, true),
            TaskbarHostVisibility::Visible
        );
        assert_eq!(
            resolve_host_visibility(s, false, false),
            TaskbarHostVisibility::Collapsed
        );

        // 到达底部 2px 边缘：高频 WinEvent (allow_stable_sample=false) 不得压缩 2 次稳定采样
        s = observe_motion(s, hidden, MON_PRIMARY, false, false);
        s = observe_motion(s, hidden, MON_PRIMARY, false, false);
        s = observe_motion(s, hidden, MON_PRIMARY, false, false);
        assert!(s.is_moving);
        assert_eq!(s.stable_samples, 0);

        // 第 1 次 50ms 稳定采样：仍在移动态
        s = observe_motion(s, hidden, MON_PRIMARY, false, true);
        assert!(s.is_moving);
        assert_eq!(s.stable_samples, 1);

        // 第 2 次 50ms 稳定采样：确认稳定收起，宿主必须隐藏以放行边缘 2px 鼠标触发
        s = observe_motion(s, hidden, MON_PRIMARY, false, true);
        assert!(!s.is_moving);
        assert!(s.is_hidden);
        assert_eq!(
            resolve_host_visibility(s, false, true),
            TaskbarHostVisibility::Collapsed
        );

        // 鼠标触碰边缘唤出：开始向上滑出，具备可复用定位立即恢复可见随父窗口滑出
        s = observe_motion(s, mid_slide, MON_PRIMARY, false, false);
        assert!(s.is_moving);
        assert!(s.is_hidden);
        assert_eq!(
            resolve_host_visibility(s, false, true),
            TaskbarHostVisibility::Visible
        );

        // 滑出到位并经历 2 次稳定采样：恢复完全可见与交互
        s = observe_motion(s, shown, MON_PRIMARY, false, false);
        s = observe_motion(s, shown, MON_PRIMARY, false, true);
        assert!(s.is_moving);
        s = observe_motion(s, shown, MON_PRIMARY, false, true);
        assert!(!s.is_moving);
        assert!(!s.is_hidden);
        assert!(!s.is_presentation_suspended());
        assert_eq!(
            resolve_host_visibility(s, false, true),
            TaskbarHostVisibility::Visible
        );
    }

    #[test]
    fn supports_vertical_taskbars_and_secondary_monitors_and_rejects_size_or_axis_changes() {
        // 左侧竖向任务栏收起（仅露 3px）
        let v_shown = ScreenRect::new(0, 0, 64, 1440);
        let v_sliding = ScreenRect::new(-32, 0, 32, 1440);
        let v_hidden = ScreenRect::new(-61, 0, 3, 1440);
        assert!(can_reuse_placement(v_shown, v_sliding, true));
        assert!(can_reuse_placement(v_shown, v_hidden, true));
        assert!(!is_hidden_at_edge(v_shown, MON_PRIMARY, true));
        assert!(!is_hidden_at_edge(v_sliding, MON_PRIMARY, true));
        assert!(is_hidden_at_edge(v_hidden, MON_PRIMARY, true));

        // 右侧竖向任务栏收起（仅露 4px 边界值）
        let vr_shown = ScreenRect::new(2496, 0, 2560, 1440);
        let vr_hidden = ScreenRect::new(2556, 0, 2620, 1440);
        assert!(can_reuse_placement(vr_shown, vr_hidden, true));
        assert!(is_hidden_at_edge(vr_hidden, MON_PRIMARY, true));

        // 顶部横向任务栏收起（副屏）
        let top_shown = ScreenRect::new(2560, 0, 4480, 48);
        let top_hidden = ScreenRect::new(2560, -45, 4480, 3);
        assert!(can_reuse_placement(top_shown, top_hidden, false));
        assert!(is_hidden_at_edge(top_hidden, MON_SECONDARY, false));

        // 尺寸变化或换屏（主轴坐标改变）不得复用定位
        let resized = ScreenRect::new(0, 1380, 2560, 1440);
        let other_monitor = ScreenRect::new(2560, 1032, 4480, 1080);
        assert!(!can_reuse_placement(
            ScreenRect::new(0, 1392, 2560, 1440),
            resized,
            false
        ));
        assert!(!can_reuse_placement(
            ScreenRect::new(0, 1392, 2560, 1440),
            other_monitor,
            false
        ));
    }

    #[test]
    fn content_empty_always_collapses_visibility() {
        let shown = ScreenRect::new(0, 1392, 2560, 1440);
        let state = observe_motion(
            TaskbarMotionState::default(),
            shown,
            MON_PRIMARY,
            false,
            true,
        );
        assert_eq!(
            resolve_host_visibility(state, true, true),
            TaskbarHostVisibility::Collapsed
        );
    }

    #[test]
    fn return_transition_eases_cubically_and_retargets_without_restarting_same_target() {
        let mut tr = ReturnTransition::default();
        tr.retarget(100.0, 200.0, 260.0, 300.0, 1.0, 0.2);
        assert!(tr.is_active());
        assert_eq!(tr.target_position(), 260.0);
        assert_eq!(tr.target_width(), 300.0);

        // 相同目标重复 retarget 不重置计时
        tr.retarget(150.0, 220.0, 260.0, 300.0, 1.05, 0.2);
        let (mid_pos, mid_w) = tr.advance(1.1);
        // t = 0.5 -> eased = 1 - 0.5^3 = 0.875
        assert!((mid_pos - 240.0).abs() < 1e-6);
        assert!((mid_w - 287.5).abs() < 1e-6);
        assert!(tr.is_active());

        let (end_pos, end_w) = tr.advance(1.25);
        assert_eq!((end_pos, end_w), (260.0, 300.0));
        assert!(!tr.is_active());
    }
}
