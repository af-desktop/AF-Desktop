//! 计时到期灵动横幅快捷操作按钮组（复用 `track_toast` 磨砂浮层体系）。

use af_render::{FontFamily, Frame, Paint, Rect as DipRect, TextAlign, TextSpec, with_alpha};
use af_skin::{ControlState, Skin};

pub(in crate::native) const TIMER_TOAST_ACTION_COUNT: usize = 3;
pub(in crate::native) const TIMER_TOAST_ACTIONS_H_DIP: f32 = 26.0;
pub(in crate::native) const TIMER_TOAST_ACTIONS_GAP_DIP: f32 = 8.0;

/// 计时到期横幅可点击快捷动作。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum TimerToastAction {
    RestartRound,
    AddFiveMinutes,
    Dismiss,
}

impl TimerToastAction {
    pub(in crate::native) const ALL: [Self; TIMER_TOAST_ACTION_COUNT] =
        [Self::RestartRound, Self::AddFiveMinutes, Self::Dismiss];

    pub(in crate::native) const fn index(self) -> usize {
        match self {
            Self::RestartRound => 0,
            Self::AddFiveMinutes => 1,
            Self::Dismiss => 2,
        }
    }

    pub(in crate::native) const fn label(self) -> &'static str {
        match self {
            Self::RestartRound => "再来一轮",
            Self::AddFiveMinutes => "+5 分钟",
            Self::Dismiss => "关闭",
        }
    }
}

/// 附加到 `TrackToastContent` 的计时到期横幅交互元数据。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) struct TimerToastMeta {
    pub phase: Option<af_contract::timer::PomodoroPhase>,
    pub completed_focus_count: u32,
}

/// 计算计时到期横幅底部 3 枚快捷按钮矩形（DIP）。
pub(in crate::native) fn compute_action_rects(
    row_rect: DipRect,
) -> [DipRect; TIMER_TOAST_ACTION_COUNT] {
    let gap = 6.0_f32;
    let total_gap = gap * (TIMER_TOAST_ACTION_COUNT - 1) as f32;
    let usable_w = (row_rect.w - total_gap).max(0.0);
    // 三键分配略偏向「再来一轮」与「+5 分钟」，关闭保持紧凑。
    let weights = [0.39_f32, 0.35, 0.26];
    let mut rects = [DipRect::new(0.0, 0.0, 0.0, 0.0); TIMER_TOAST_ACTION_COUNT];
    let mut x = row_rect.x;
    for (idx, w_ratio) in weights.iter().enumerate() {
        let w = if idx + 1 == TIMER_TOAST_ACTION_COUNT {
            (row_rect.x + row_rect.w - x).max(0.0)
        } else {
            (usable_w * w_ratio).floor()
        };
        rects[idx] = DipRect::new(x, row_rect.y, w, row_rect.h);
        x += w + gap;
    }
    rects
}

/// 命中测试横幅底部快捷按钮。
pub(in crate::native) fn hit_action(
    row_rect: DipRect,
    pt_dip: [f32; 2],
) -> Option<TimerToastAction> {
    let rects = compute_action_rects(row_rect);
    TimerToastAction::ALL.into_iter().find(|&action| {
        let r = rects[action.index()];
        pt_dip[0] >= r.x && pt_dip[0] < r.x + r.w && pt_dip[1] >= r.y && pt_dip[1] < r.y + r.h
    })
}

/// 绘制计时到期横幅快捷按钮组（遵守 6 态语义色阶与整体淡入淡出 alpha）。
pub(in crate::native) fn draw_actions<'a>(
    frame: &mut Frame<'a>,
    row_rect: DipRect,
    hovered: Option<TimerToastAction>,
    pressed: Option<TimerToastAction>,
    skin: &'a Skin,
    alpha: f32,
) {
    let a = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if a <= 0.001 || row_rect.w <= 8.0 || row_rect.h <= 8.0 {
        return;
    }
    let scale_a = |c: [u8; 4]| with_alpha(c, (f32::from(c[3]) * a).round().clamp(0.0, 255.0) as u8);
    let rects = compute_action_rects(row_rect);
    let radius = skin.radius.sm_dip.min(row_rect.h * 0.5);
    let family = FontFamily::Named(&skin.typography.sans_family);

    for action in TimerToastAction::ALL {
        let rect = rects[action.index()];
        let is_primary = action == TimerToastAction::RestartRound;
        let is_hov = hovered == Some(action);
        let is_prs = pressed == Some(action);
        let state = if is_prs {
            ControlState::Pressed
        } else if is_hov {
            ControlState::Hover
        } else {
            ControlState::Rest
        };

        let (fill, border, fg) = if skin.high_contrast {
            let st = skin.control_state_style(state);
            (
                st.fill,
                st.border.or(Some(skin.colors.border)),
                st.foreground,
            )
        } else if is_primary {
            let base_alpha = match state {
                ControlState::Pressed => 92,
                ControlState::Hover => 72,
                _ => 46,
            };
            (
                Some(with_alpha(skin.colors.accent, base_alpha)),
                Some(with_alpha(skin.colors.accent, 110)),
                skin.colors.popover_foreground,
            )
        } else {
            let base_alpha = match state {
                ControlState::Pressed => {
                    if skin.is_dark {
                        52
                    } else {
                        36
                    }
                }
                ControlState::Hover => {
                    if skin.is_dark {
                        36
                    } else {
                        24
                    }
                }
                _ => {
                    if skin.is_dark {
                        18
                    } else {
                        14
                    }
                }
            };
            (
                Some(with_alpha(skin.colors.foreground, base_alpha)),
                Some(with_alpha(skin.colors.border, 90)),
                if is_hov || is_prs {
                    skin.colors.popover_foreground
                } else {
                    skin.colors.muted_foreground
                },
            )
        };

        if let Some(fill_c) = fill {
            frame.quad(rect, radius, Paint::Solid(scale_a(fill_c)));
        }
        if let Some(border_c) = border {
            frame.quad(
                rect,
                radius,
                Paint::Outline {
                    color: scale_a(border_c),
                    width_dip: skin.radius.border_width_dip,
                },
            );
        }
        frame.text_spec(TextSpec {
            text: action.label(),
            bounds: rect,
            size_dip: skin.typography.popover_caption_dip,
            line_height_dip: Some(rect.h),
            color: scale_a(fg),
            weight: if is_primary {
                skin.typography.weights.semibold
            } else {
                skin.typography.weights.medium
            },
            family,
            align: TextAlign::Center,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_rects_cover_row_without_overlap_and_hit_test_matches() {
        let row = DipRect::new(12.0, 74.0, 292.0, TIMER_TOAST_ACTIONS_H_DIP);
        let rects = compute_action_rects(row);
        assert!(rects[0].x >= row.x);
        assert!((rects[2].x + rects[2].w - (row.x + row.w)).abs() < 0.5);
        for i in 0..rects.len() - 1 {
            assert!(rects[i].x + rects[i].w < rects[i + 1].x);
        }
        for action in TimerToastAction::ALL {
            let r = rects[action.index()];
            let center = [r.x + r.w * 0.5, r.y + r.h * 0.5];
            assert_eq!(hit_action(row, center), Some(action));
        }
        assert_eq!(hit_action(row, [0.0, 0.0]), None);
    }
}
