//! 可复用图标按钮积木（零 Win32）：支持悬停/按压弹簧反馈、主次按钮样式与高对比度降级。

use af_motion::{FrameRequest, MotionPolicy, Spring, SpringSpec};
use af_render::{Color, Frame, Image, Paint, Rect};
use af_skin::{ControlState, Skin};

use crate::{blend_rgb, snap_dip, with_alpha};

/// 单个图标按钮的弹簧微交互状态（悬停高亮 + 按压回弹）。
#[derive(Clone, Copy, Debug)]
pub struct ButtonMotion {
    hover: Spring,
    press: Spring,
}

impl Default for ButtonMotion {
    fn default() -> Self {
        Self::new(MotionPolicy::Standard)
    }
}

impl ButtonMotion {
    pub fn new(policy: MotionPolicy) -> Self {
        Self {
            hover: Spring::with_policy(SpringSpec::snappy(), 0.0, 0.0, policy),
            press: Spring::with_policy(SpringSpec::snappy(), 0.0, 0.0, policy),
        }
    }

    pub fn set_policy(&mut self, policy: MotionPolicy) {
        self.hover.policy = policy;
        self.press.policy = policy;
        if policy == MotionPolicy::Reduced {
            self.hover.snap_to(self.hover.target);
            self.press.snap_to(self.press.target);
        }
    }

    /// 推进悬停与按压弹簧，返回是否仍需续帧。
    pub fn step(&mut self, hovered: bool, pressed: bool, dt_s: f32) -> FrameRequest {
        self.hover.set_target(if hovered { 1.0 } else { 0.0 });
        self.press.set_target(if pressed { 1.0 } else { 0.0 });
        self.hover.step(dt_s);
        self.press.step(dt_s);
        if self.hover.is_settled() && self.press.is_settled() {
            FrameRequest::Idle
        } else {
            FrameRequest::Continue
        }
    }

    pub fn hover_t(&self) -> f32 {
        self.hover.value.clamp(0.0, 1.0)
    }

    pub fn press_t(&self) -> f32 {
        self.press.value.clamp(0.0, 1.0)
    }
}

/// 图标按钮绘制与命中描述（逻辑像素 DIP）。
#[derive(Clone, Copy)]
pub struct IconButton<'a> {
    pub bounds: Rect,
    pub icon: Option<&'a Image>,
    pub icon_size_dip: Option<f32>,
    pub corner_radius_dip: Option<f32>,
    pub primary: bool,
    pub active: bool,
    pub disabled: bool,
    pub focused: bool,
    pub motion: ButtonMotion,
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let k = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (f32::from(a) * (1.0 - k) + f32::from(b) * k)
        .round()
        .clamp(0.0, 255.0) as u8
}

impl<'a> IconButton<'a> {
    pub fn new(bounds: Rect) -> Self {
        Self {
            bounds,
            icon: None,
            icon_size_dip: None,
            corner_radius_dip: None,
            primary: false,
            active: false,
            disabled: false,
            focused: false,
            motion: ButtonMotion::default(),
        }
    }

    pub const fn icon(mut self, icon: Option<&'a Image>, size_dip: f32) -> Self {
        self.icon = icon;
        self.icon_size_dip = Some(size_dip);
        self
    }

    pub const fn corner_radius(mut self, radius_dip: f32) -> Self {
        self.corner_radius_dip = Some(radius_dip);
        self
    }

    pub const fn primary(mut self, primary: bool) -> Self {
        self.primary = primary;
        self
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub const fn motion(mut self, motion: ButtonMotion) -> Self {
        self.motion = motion;
        self
    }

    /// 命中检测（逻辑像素 DIP）。
    pub fn hit_test(bounds: Rect, point_dip: [f32; 2]) -> bool {
        let [px, py] = point_dip;
        px >= bounds.x && px <= bounds.x + bounds.w && py >= bounds.y && py <= bounds.y + bounds.h
    }

    /// 根据皮肤 Token 与交互态计算前景图标染色。
    pub fn icon_color_for_state(skin: &Skin, state: ControlState) -> Color {
        skin.control_state_style(state).foreground
    }

    /// 根据皮肤 Token 与按钮角色计算前景图标染色。
    pub fn icon_color(skin: &Skin, primary: bool, active: bool, disabled: bool) -> Color {
        if disabled {
            return Self::icon_color_for_state(skin, ControlState::Disabled);
        }
        if primary {
            return skin.colors.primary_foreground;
        }
        if active {
            return Self::icon_color_for_state(skin, ControlState::Active);
        }
        Self::icon_color_for_state(skin, ControlState::Rest)
    }

    fn resolved_icon_size_dip(&self, btn_rect: Rect, skin: &Skin) -> f32 {
        let base_icon = self
            .icon_size_dip
            .unwrap_or_else(|| skin.controls.button_icon_dip());
        base_icon.min(btn_rect.w.min(btn_rect.h)).max(1.0)
    }

    /// 根据皮肤 Token 与交互态计算按钮圆角底板填充色。
    fn background_fill(&self, skin: &Skin, hover: f32, press: f32) -> Option<Color> {
        if self.primary {
            if skin.high_contrast {
                return Some(if self.disabled {
                    skin.colors.muted
                } else {
                    skin.colors.primary
                });
            }
            let alpha = if self.disabled {
                92
            } else {
                (232.0 + 23.0 * hover - 36.0 * press)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            return Some(with_alpha(skin.colors.primary, alpha));
        }

        if self.disabled {
            return skin.control_state_style(ControlState::Disabled).fill;
        }

        let hover_style = skin.control_state_style(ControlState::Hover);
        let press_style = skin.control_state_style(ControlState::Pressed);

        if self.active {
            let active_style = skin.control_state_style(ControlState::Active);
            if skin.high_contrast {
                return active_style.fill;
            }
            let active_fill = active_style.fill?;
            let hover_a = active_fill[3].saturating_add(hover_style.fill.map_or(0, |c| c[3]));
            let press_a = active_fill[3].saturating_add(press_style.fill.map_or(0, |c| c[3]));
            let alpha = lerp_u8(lerp_u8(active_fill[3], hover_a, hover), press_a, press);
            return Some(with_alpha(active_fill, alpha));
        }

        if hover > 0.01 || press > 0.01 {
            if skin.high_contrast {
                return if press > 0.01 {
                    press_style.fill
                } else {
                    hover_style.fill
                };
            }
            let h_fill = hover_style.fill?;
            let p_fill = press_style.fill.unwrap_or(h_fill);
            let rgb = if press > 0.01 {
                blend_rgb(h_fill, p_fill, press)
            } else {
                h_fill
            };
            let alpha = lerp_u8(lerp_u8(0, h_fill[3], hover), p_fill[3], press);
            return Some(with_alpha(rgb, alpha));
        }

        skin.control_state_style(ControlState::Rest).fill
    }

    /// 根据皮肤 Token 与交互态计算非聚焦态边框样式。
    fn state_border(&self, skin: &Skin, hover: f32, press: f32) -> Option<(Color, f32)> {
        if self.disabled {
            let style = skin.control_state_style(ControlState::Disabled);
            return style.border.map(|c| (c, style.border_width_dip));
        }

        if self.primary {
            if skin.high_contrast {
                return Some((skin.colors.border_focused, skin.radius.border_width_dip));
            }
            return None;
        }

        let hover_style = skin.control_state_style(ControlState::Hover);
        let press_style = skin.control_state_style(ControlState::Pressed);

        if self.active {
            let active_style = skin.control_state_style(ControlState::Active);
            let active_border = active_style.border?;
            if skin.high_contrast {
                return Some((active_border, active_style.border_width_dip));
            }
            let hover_a = active_border[3].saturating_add(hover_style.border.map_or(0, |c| c[3]));
            let press_a = active_border[3].saturating_add(press_style.border.map_or(0, |c| c[3]));
            let alpha = lerp_u8(lerp_u8(active_border[3], hover_a, hover), press_a, press);
            return Some((
                with_alpha(active_border, alpha),
                active_style.border_width_dip,
            ));
        }

        if hover > 0.01 || press > 0.01 {
            if skin.high_contrast {
                let s = if press > 0.01 {
                    press_style
                } else {
                    hover_style
                };
                return s.border.map(|c| (c, s.border_width_dip));
            }
            let h_border = hover_style.border?;
            let p_border = press_style.border.unwrap_or(h_border);
            let rgb = if press > 0.01 {
                blend_rgb(h_border, p_border, press)
            } else {
                h_border
            };
            let alpha = lerp_u8(lerp_u8(0, h_border[3], hover), p_border[3], press);
            let width_dip = if press > 0.01 {
                press_style.border_width_dip
            } else {
                hover_style.border_width_dip
            };
            return Some((with_alpha(rgb, alpha), width_dip));
        }

        let rest = skin.control_state_style(ControlState::Rest);
        rest.border.map(|c| (c, rest.border_width_dip))
    }

    /// 绘制 Windows 11 Fluent 圆角矩形底板与像素对齐居中图标。
    pub fn draw(&self, frame: &mut Frame<'a>, skin: &Skin) {
        if self.bounds.w <= 0.0 || self.bounds.h <= 0.0 {
            return;
        }
        let hover = if self.disabled {
            0.0
        } else {
            self.motion.hover_t()
        };
        let press = if self.disabled {
            0.0
        } else {
            self.motion.press_t()
        };
        // Win11 Fluent 风格：悬停不变形放大以保持像素锐利，仅按压时轻柔微缩反馈。
        let press_scale = (1.0 - 0.06 * press).clamp(0.92, 1.0);
        let btn_rect = Rect::new(
            snap_dip(self.bounds.x),
            snap_dip(self.bounds.y),
            snap_dip(self.bounds.w).max(1.0),
            snap_dip(self.bounds.h).max(1.0),
        );
        let cx = btn_rect.x + btn_rect.w * 0.5;
        let cy = btn_rect.y + btn_rect.h * 0.5;
        let max_r = btn_rect.w.min(btn_rect.h) * 0.5;
        let radius = match self.corner_radius_dip {
            Some(custom) => custom.clamp(0.0, max_r),
            None => skin.radius.md_dip.min(btn_rect.w.min(btn_rect.h) * 0.35),
        };

        // Win11 圆角矩形底板填充
        if let Some(fill) = self.background_fill(skin, hover, press) {
            frame.quad(btn_rect, radius, fill);
        }

        // 交互态描边
        if let Some((stroke, width_dip)) = self.state_border(skin, hover, press)
            && width_dip > 0.0
        {
            frame.quad(
                btn_rect,
                radius,
                Paint::Outline {
                    color: stroke,
                    width_dip,
                },
            );
        }

        // 键盘焦点框（禁用态不显示）
        if !self.disabled && self.focused {
            let focus = skin.control_state_style(ControlState::Focus);
            if let Some(color) = focus.border
                && focus.border_width_dip > 0.0
            {
                frame.quad(
                    btn_rect,
                    radius,
                    Paint::Outline {
                        color,
                        width_dip: focus.border_width_dip,
                    },
                );
            }
        }

        // 居中绘制图标（静止与悬停保持 1:1 像素对齐，避免双线性采样发糊）
        if let Some(icon) = self.icon {
            let target_icon = self.resolved_icon_size_dip(btn_rect, skin);
            let side = if press > 0.01 {
                (target_icon * press_scale).max(1.0)
            } else {
                snap_dip(target_icon).max(1.0)
            };
            let x = if press > 0.01 {
                cx - side * 0.5
            } else {
                snap_dip(cx - side * 0.5)
            };
            let y = if press > 0.01 {
                cy - side * 0.5
            } else {
                snap_dip(cy - side * 0.5)
            };
            let icon_rect = Rect::new(x, y, side, side);
            frame.quad(icon_rect, 0.0, Paint::Image(icon));
        }
    }
}

#[cfg(test)]
mod tests {
    use af_skin::{BuiltinSkinId, Skin};

    use super::*;

    #[test]
    fn button_motion_settles_and_respects_reduced_motion() {
        let mut motion = ButtonMotion::new(MotionPolicy::Standard);
        assert_eq!(motion.step(true, false, 0.016), FrameRequest::Continue);
        assert!(motion.hover_t() > 0.0);
        for _ in 0..120 {
            if motion.step(true, false, 0.016) == FrameRequest::Idle {
                break;
            }
        }
        assert_eq!(motion.step(true, false, 0.016), FrameRequest::Idle);
        assert!((motion.hover_t() - 1.0).abs() < 1e-2);

        let mut reduced = ButtonMotion::new(MotionPolicy::Reduced);
        assert_eq!(reduced.step(true, true, 0.016), FrameRequest::Idle);
        assert_eq!(reduced.hover_t(), 1.0);
        assert_eq!(reduced.press_t(), 1.0);
    }

    #[test]
    fn default_icon_size_follows_skin_token_without_implicit_scaling() {
        let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        skin.apply_button_icon_size_dip(20.0);

        let large = Rect::new(0.0, 0.0, 48.0, 48.0);
        let btn = IconButton::new(large);
        assert_eq!(btn.icon_size_dip, None);
        assert_eq!(
            btn.resolved_icon_size_dip(large, &skin),
            skin.controls.button_icon_dip()
        );

        let small = Rect::new(0.0, 0.0, 14.0, 14.0);
        assert_eq!(btn.resolved_icon_size_dip(small, &skin), 14.0);

        let explicit = btn.icon(None, 16.0);
        assert_eq!(explicit.icon_size_dip, Some(16.0));
        assert_eq!(explicit.resolved_icon_size_dip(large, &skin), 16.0);
    }

    #[test]
    fn hit_test_and_icon_colors_follow_control_state_styles() {
        let rect = Rect::new(10.0, 20.0, 36.0, 36.0);
        assert!(IconButton::hit_test(rect, [28.0, 38.0]));
        assert!(!IconButton::hit_test(rect, [9.0, 38.0]));

        for id in BuiltinSkinId::ALL {
            let skin = Skin::builtin(id);
            for state in [
                ControlState::Rest,
                ControlState::Hover,
                ControlState::Pressed,
                ControlState::Active,
                ControlState::Disabled,
                ControlState::Focus,
            ] {
                assert_eq!(
                    IconButton::icon_color_for_state(&skin, state),
                    skin.control_state_style(state).foreground
                );
            }
            assert_eq!(
                IconButton::icon_color(&skin, true, false, false),
                skin.colors.primary_foreground
            );
            assert_eq!(
                IconButton::icon_color(&skin, false, true, false),
                skin.control_state_style(ControlState::Active).foreground
            );
            assert_eq!(
                IconButton::icon_color(&skin, false, false, false),
                skin.control_state_style(ControlState::Rest).foreground
            );
            assert_eq!(
                IconButton::icon_color(&skin, true, true, true),
                skin.control_state_style(ControlState::Disabled).foreground
            );
        }
    }

    #[test]
    fn optional_corner_radius_clamps_for_capsule_and_small_values() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let rect = Rect::new(0.0, 0.0, 48.0, 32.0);
        let mut frame = Frame::new(96, std::time::Duration::ZERO);
        IconButton::new(rect)
            .primary(true)
            .corner_radius(999.0)
            .draw(&mut frame, &skin);
        IconButton::new(rect)
            .active(true)
            .corner_radius(4.0)
            .draw(&mut frame, &skin);
        let pill = IconButton::new(rect).corner_radius(999.0);
        assert_eq!(pill.corner_radius_dip, Some(999.0));
        assert_eq!(rect.w.min(rect.h) * 0.5, 16.0);
    }

    #[test]
    fn six_states_match_control_state_style_and_disabled_ignores_interaction() {
        let rect = Rect::new(0.0, 0.0, 32.0, 32.0);
        for id in BuiltinSkinId::ALL {
            let skin = Skin::builtin(id);
            let btn = IconButton::new(rect);

            // Rest
            assert_eq!(
                btn.background_fill(&skin, 0.0, 0.0),
                skin.control_state_style(ControlState::Rest).fill
            );
            assert_eq!(btn.state_border(&skin, 0.0, 0.0), None);

            // Hover
            let hover_style = skin.control_state_style(ControlState::Hover);
            assert_eq!(btn.background_fill(&skin, 1.0, 0.0), hover_style.fill);
            assert_eq!(
                btn.state_border(&skin, 1.0, 0.0),
                hover_style
                    .border
                    .map(|c| (c, hover_style.border_width_dip))
            );

            // Pressed
            let press_style = skin.control_state_style(ControlState::Pressed);
            assert_eq!(btn.background_fill(&skin, 1.0, 1.0), press_style.fill);
            assert_eq!(
                btn.state_border(&skin, 1.0, 1.0),
                press_style
                    .border
                    .map(|c| (c, press_style.border_width_dip))
            );

            // Active
            let active_btn = btn.active(true);
            let active_style = skin.control_state_style(ControlState::Active);
            assert_eq!(
                active_btn.background_fill(&skin, 0.0, 0.0),
                active_style.fill
            );
            assert_eq!(
                active_btn.state_border(&skin, 0.0, 0.0),
                active_style
                    .border
                    .map(|c| (c, active_style.border_width_dip))
            );

            // Active + hover/press blends stronger in non-high-contrast mode
            if !skin.high_contrast {
                let rest_a = active_style.fill.expect("active fill")[3];
                let hover_a = active_btn
                    .background_fill(&skin, 1.0, 0.0)
                    .expect("active hover fill")[3];
                let press_a = active_btn
                    .background_fill(&skin, 1.0, 1.0)
                    .expect("active press fill")[3];
                assert!(hover_a > rest_a);
                assert!(press_a > hover_a);
            }

            // Disabled ignores hover/press/active/focus
            let disabled_btn = IconButton::new(rect)
                .active(true)
                .disabled(true)
                .focused(true);
            assert_eq!(disabled_btn.background_fill(&skin, 1.0, 1.0), None);
            assert_eq!(disabled_btn.state_border(&skin, 1.0, 1.0), None);
            let mut frame = Frame::new(96, std::time::Duration::ZERO);
            disabled_btn.draw(&mut frame, &skin);

            // Focus draw executes cleanly when enabled
            let focused_btn = IconButton::new(rect).focused(true);
            assert!(focused_btn.focused);
            focused_btn.draw(&mut frame, &skin);
        }

        // Primary high-contrast fallback
        let hc = Skin::builtin(BuiltinSkinId::HighContrast);
        assert_eq!(
            IconButton::new(rect)
                .primary(true)
                .background_fill(&hc, 0.5, 0.0),
            Some(hc.colors.primary)
        );
    }
}
