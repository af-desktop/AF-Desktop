//! 可复用动作控件描述与滚轮路由积木（零 Win32）：统一悬停提示、手势绑定与命中状态。

use std::borrow::Cow;

use af_render::Rect;
use af_skin::{ControlState, IconId};

use crate::IconButton;

/// 双层悬停提示：信息提示常驻，动作提示可按用户偏好关闭。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HoverTip {
    pub info_tip: Cow<'static, str>,
    pub action_tip: Cow<'static, str>,
}

impl HoverTip {
    pub fn new(
        info_tip: impl Into<Cow<'static, str>>,
        action_tip: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            info_tip: info_tip.into(),
            action_tip: action_tip.into(),
        }
    }

    pub fn toggle(
        active: bool,
        active_info: impl Into<Cow<'static, str>>,
        inactive_info: impl Into<Cow<'static, str>>,
        action_tip: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self::new(
            if active {
                active_info.into()
            } else {
                inactive_info.into()
            },
            action_tip,
        )
    }

    /// 解析当前应显示的信息提示与可选动作提示（空或纯空白动作提示将被省略）。
    pub fn resolve(&self, show_action_tips: bool) -> (&str, Option<&str>) {
        let action = self.action_tip.as_ref();
        let resolved_action = if show_action_tips && !action.trim().is_empty() {
            Some(action)
        } else {
            None
        };
        (self.info_tip.as_ref(), resolved_action)
    }
}

/// 单个控件支持的输入手势声明。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GestureBinding {
    pub on_click: bool,
    pub on_wheel: bool,
    pub on_right_click: bool,
    pub on_double_click: bool,
}

impl GestureBinding {
    pub const fn click_only() -> Self {
        Self {
            on_click: true,
            on_wheel: false,
            on_right_click: false,
            on_double_click: false,
        }
    }

    pub const fn click_and_wheel() -> Self {
        Self {
            on_click: true,
            on_wheel: true,
            on_right_click: false,
            on_double_click: false,
        }
    }

    pub const fn with_right_click(mut self) -> Self {
        self.on_right_click = true;
        self
    }

    pub const fn with_double_click(mut self) -> Self {
        self.on_double_click = true;
        self
    }
}

/// 统一动作控件元数据（绑定逻辑边界、语义图标、双层提示、手势与 6 态视觉状态）。
#[derive(Clone, Debug, PartialEq)]
pub struct ActionControl<Id> {
    pub id: Id,
    pub bounds: Rect,
    pub icon: IconId,
    pub tip: HoverTip,
    pub gestures: GestureBinding,
    pub state: ControlState,
}

impl<Id> ActionControl<Id> {
    pub fn new(
        id: Id,
        bounds: Rect,
        icon: IconId,
        tip: HoverTip,
        gestures: GestureBinding,
    ) -> Self {
        Self {
            id,
            bounds,
            icon,
            tip,
            gestures,
            state: ControlState::Rest,
        }
    }

    pub const fn state(mut self, state: ControlState) -> Self {
        self.state = state;
        self
    }

    pub const fn active(mut self, active: bool) -> Self {
        if !matches!(self.state, ControlState::Disabled) {
            self.state = if active {
                ControlState::Active
            } else if matches!(self.state, ControlState::Active) {
                ControlState::Rest
            } else {
                self.state
            };
        }
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        if disabled {
            self.state = ControlState::Disabled;
        } else if matches!(self.state, ControlState::Disabled) {
            self.state = ControlState::Rest;
        }
        self
    }

    pub const fn focused(mut self, focused: bool) -> Self {
        if !matches!(self.state, ControlState::Disabled) {
            self.state = if focused {
                ControlState::Focus
            } else if matches!(self.state, ControlState::Focus) {
                ControlState::Rest
            } else {
                self.state
            };
        }
        self
    }

    /// 命中检测（逻辑像素 DIP）。
    pub fn hit_test(&self, point_dip: [f32; 2]) -> bool {
        IconButton::hit_test(self.bounds, point_dip)
    }

    /// 判断控件当前是否接受滚轮事件（禁用态不响应滚轮）。
    pub fn accepts_wheel(&self) -> bool {
        self.state != ControlState::Disabled && self.gestures.on_wheel
    }
}

/// 滚轮路由决策结果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WheelRoute<Id> {
    Control(Id),
    Container,
}

/// 按控件顺序路由滚轮：首个命中且启用滚轮的控件优先，否则交回容器处理。
pub fn route_wheel<Id: Copy>(
    controls: &[ActionControl<Id>],
    point_dip: [f32; 2],
) -> WheelRoute<Id> {
    for control in controls {
        if control.hit_test(point_dip) && control.accepts_wheel() {
            return WheelRoute::Control(control.id);
        }
    }
    WheelRoute::Container
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum TestId {
        Play,
        Volume,
        Mute,
        Overlay,
    }

    #[test]
    fn hover_tip_new_toggle_and_resolve() {
        let tip = HoverTip::new("当前音量 60%", "滚动调节音量");
        assert_eq!(tip.resolve(true), ("当前音量 60%", Some("滚动调节音量")));
        assert_eq!(tip.resolve(false), ("当前音量 60%", None));

        let blank_action = HoverTip::new("播放", "   ");
        assert_eq!(blank_action.resolve(true), ("播放", None));

        let empty_action = HoverTip::new(String::from("暂停"), "");
        assert_eq!(empty_action.resolve(true), ("暂停", None));

        let active_tip = HoverTip::toggle(true, "已静音", "未静音", "点击切换");
        assert_eq!(active_tip.resolve(true), ("已静音", Some("点击切换")));

        let inactive_tip = HoverTip::toggle(false, "已静音", "未静音", "点击切换");
        assert_eq!(inactive_tip.resolve(true), ("未静音", Some("点击切换")));
        assert_eq!(inactive_tip.resolve(false), ("未静音", None));
    }

    #[test]
    fn gesture_binding_builders_set_expected_flags() {
        let click = GestureBinding::click_only();
        assert!(click.on_click);
        assert!(!click.on_wheel);
        assert!(!click.on_right_click);
        assert!(!click.on_double_click);

        let wheel = GestureBinding::click_and_wheel()
            .with_right_click()
            .with_double_click();
        assert!(wheel.on_click);
        assert!(wheel.on_wheel);
        assert!(wheel.on_right_click);
        assert!(wheel.on_double_click);
    }

    #[test]
    fn state_helpers_and_disabled_wheel_guard() {
        let base = ActionControl::new(
            TestId::Volume,
            Rect::new(0.0, 0.0, 32.0, 32.0),
            IconId::VolumeHigh,
            HoverTip::new("音量", "滚动调节"),
            GestureBinding::click_and_wheel(),
        );
        assert_eq!(base.state, ControlState::Rest);
        assert!(base.accepts_wheel());

        let active = base.clone().active(true);
        assert_eq!(active.state, ControlState::Active);
        assert!(active.accepts_wheel());
        assert_eq!(active.active(false).state, ControlState::Rest);

        let focused = base.clone().focused(true);
        assert_eq!(focused.state, ControlState::Focus);
        assert!(focused.accepts_wheel());
        assert_eq!(focused.focused(false).state, ControlState::Rest);

        let disabled = base.clone().disabled(true);
        assert_eq!(disabled.state, ControlState::Disabled);
        assert!(!disabled.accepts_wheel());
        assert_eq!(disabled.clone().active(true).state, ControlState::Disabled);
        assert_eq!(disabled.clone().focused(true).state, ControlState::Disabled);
        assert_eq!(disabled.disabled(false).state, ControlState::Rest);
    }

    #[test]
    fn route_wheel_prioritizes_enabled_wheel_control_over_container() {
        let controls = [
            ActionControl::new(
                TestId::Play,
                Rect::new(0.0, 0.0, 32.0, 32.0),
                IconId::Play,
                HoverTip::new("播放", "点击播放"),
                GestureBinding::click_only(),
            ),
            ActionControl::new(
                TestId::Volume,
                Rect::new(40.0, 0.0, 32.0, 32.0),
                IconId::VolumeHigh,
                HoverTip::new("音量", "滚动调节"),
                GestureBinding::click_and_wheel(),
            ),
            ActionControl::new(
                TestId::Mute,
                Rect::new(80.0, 0.0, 32.0, 32.0),
                IconId::VolumeMute,
                HoverTip::new("静音", "滚动调节"),
                GestureBinding::click_and_wheel(),
            )
            .disabled(true),
            ActionControl::new(
                TestId::Overlay,
                Rect::new(40.0, 0.0, 32.0, 32.0),
                IconId::Layers,
                HoverTip::new("叠加", "滚动切换"),
                GestureBinding::click_and_wheel(),
            ),
        ];

        // 命中仅点击控件 -> 回退给容器
        assert_eq!(route_wheel(&controls, [16.0, 16.0]), WheelRoute::Container);
        // 命中启用滚轮控件 -> 优先命中第一个可用控件
        assert_eq!(
            route_wheel(&controls, [56.0, 16.0]),
            WheelRoute::Control(TestId::Volume)
        );
        // 命中禁用滚轮控件 -> 忽略并回退给容器
        assert_eq!(route_wheel(&controls, [96.0, 16.0]), WheelRoute::Container);
        // 空白区域 -> 容器
        assert_eq!(route_wheel(&controls, [200.0, 16.0]), WheelRoute::Container);
    }
}
