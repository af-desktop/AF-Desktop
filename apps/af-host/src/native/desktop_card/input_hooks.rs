//! 桌面媒体卡输入钩子与窗口交互状态（从 `host.rs` 拆出，保持模块简洁可读）。

use af_render::Rect as DipRect;

use super::{
    layout::{CONTROL_COUNT, ControlSlot, QuickSlot, hit_control, hit_cover, hit_quick_action},
    progress::ratio_from_pointer_x,
};
use crate::native::desktop_card_shell::{
    CardInputHooks, DoubleClickOutcome, LeftDownOutcome, ShellWindowEvents,
};

pub(super) fn point_in_rect(rect: DipRect, point: [f32; 2]) -> bool {
    let [px, py] = point;
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && px.is_finite()
        && py.is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
        && px >= rect.x
        && px <= rect.x + rect.w
        && py >= rect.y
        && py <= rect.y + rect.h
}

pub(super) struct MediaCardExtra {
    pub edit_mode: bool,
    pub control_rects: [DipRect; CONTROL_COUNT],
    pub quick_rects: Vec<(QuickSlot, DipRect)>,
    pub cover_rect: DipRect,
    pub lyrics_rect: Option<DipRect>,
    pub progress_track_rect: DipRect,
    pub progress_hit_rect: DipRect,
    pub progress_seekable: bool,
    pub chrome_interactive: bool,
    pub progress_dragging: bool,
    pub progress_drag_ratio: Option<f32>,
    pub progress_hover_ratio: Option<f32>,
    pub progress_commit_ratio: Option<f32>,
    pub progress_cancelled: bool,
    pub hovered_slot: Option<ControlSlot>,
    pub hovered_quick: Option<QuickSlot>,
    pub hover_lyric_seekable: bool,
    pub pressed_control: Option<ControlSlot>,
    pub clicked_control: Option<ControlSlot>,
    pub pressed_quick: Option<QuickSlot>,
    pub clicked_quick: Option<QuickSlot>,
    pub clicked_lyric_point: Option<[f32; 2]>,
    pub lyric_drag_candidate: bool,
}

impl MediaCardExtra {
    pub(super) fn new(edit_mode: bool) -> Self {
        Self {
            edit_mode,
            control_rects: [DipRect::new(0.0, 0.0, 0.0, 0.0); CONTROL_COUNT],
            quick_rects: Vec::new(),
            cover_rect: DipRect::new(0.0, 0.0, 0.0, 0.0),
            lyrics_rect: None,
            progress_track_rect: DipRect::new(0.0, 0.0, 0.0, 0.0),
            progress_hit_rect: DipRect::new(0.0, 0.0, 0.0, 0.0),
            progress_seekable: false,
            chrome_interactive: true,
            progress_dragging: false,
            progress_drag_ratio: None,
            progress_hover_ratio: None,
            progress_commit_ratio: None,
            progress_cancelled: false,
            hovered_slot: None,
            hovered_quick: None,
            hover_lyric_seekable: false,
            pressed_control: None,
            clicked_control: None,
            pressed_quick: None,
            clicked_quick: None,
            clicked_lyric_point: None,
            lyric_drag_candidate: false,
        }
    }
}

pub(super) struct MediaCardHooks;

impl CardInputHooks<MediaCardExtra> for MediaCardHooks {
    fn has_active_capture(extra: &MediaCardExtra) -> bool {
        extra.progress_dragging
    }

    fn is_over_control(extra: &MediaCardExtra, shell: &ShellWindowEvents, dip: [f32; 2]) -> bool {
        if extra.progress_dragging {
            return true;
        }
        let quick_shown =
            extra.edit_mode || (extra.chrome_interactive && shell.pointer_dip.is_some());
        (quick_shown && hit_quick_action(&extra.quick_rects, dip).is_some())
            || (extra.chrome_interactive
                && extra.progress_seekable
                && point_in_rect(extra.progress_hit_rect, dip))
            || (extra.chrome_interactive && hit_control(&extra.control_rects, dip).is_some())
    }

    fn wants_hand_cursor(extra: &MediaCardExtra, dip: Option<[f32; 2]>) -> bool {
        if extra.progress_dragging {
            return true;
        }
        if extra.chrome_interactive
            && extra.progress_seekable
            && dip.is_some_and(|d| point_in_rect(extra.progress_hit_rect, d))
        {
            return true;
        }
        extra.hover_lyric_seekable
            && dip.is_some_and(|d| extra.lyrics_rect.is_some_and(|r| point_in_rect(r, d)))
    }

    fn on_hover_move(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
        was_outside: bool,
    ) -> bool {
        if extra.progress_dragging {
            let ratio = ratio_from_pointer_x(extra.progress_track_rect, dip[0]);
            extra.progress_drag_ratio = Some(ratio);
            extra.progress_hover_ratio = Some(ratio);
            shell.paint = true;
            return true;
        }
        if was_outside && !extra.edit_mode {
            shell.paint = true;
        }
        let next_quick = if extra.edit_mode || extra.chrome_interactive {
            hit_quick_action(&extra.quick_rects, dip)
        } else {
            None
        };
        if next_quick != extra.hovered_quick {
            extra.hovered_quick = next_quick;
            shell.paint = true;
        }
        let next_prog_hover = if next_quick.is_none()
            && !extra.edit_mode
            && extra.chrome_interactive
            && extra.progress_seekable
            && point_in_rect(extra.progress_hit_rect, dip)
        {
            Some(ratio_from_pointer_x(extra.progress_track_rect, dip[0]))
        } else {
            None
        };
        if next_prog_hover != extra.progress_hover_ratio {
            extra.progress_hover_ratio = next_prog_hover;
            shell.paint = true;
        }
        let next_hover =
            if next_quick.is_some() || next_prog_hover.is_some() || !extra.chrome_interactive {
                None
            } else {
                hit_control(&extra.control_rects, dip)
            };
        if next_hover != extra.hovered_slot {
            extra.hovered_slot = next_hover;
            shell.paint = true;
        }
        next_quick.is_some() || next_prog_hover.is_some() || next_hover.is_some()
    }

    fn on_mouse_leave(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        had_pointer: bool,
    ) {
        let had_lyric_hover = std::mem::take(&mut extra.hover_lyric_seekable);
        let had_prog_hover =
            !extra.progress_dragging && extra.progress_hover_ratio.take().is_some();
        let had_hover = extra.hovered_slot.take().is_some() || extra.hovered_quick.take().is_some();
        if had_hover || had_prog_hover || had_lyric_hover || (had_pointer && !extra.edit_mode) {
            shell.paint = true;
        }
    }

    fn on_left_down(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
    ) -> LeftDownOutcome {
        let quick_shown =
            extra.edit_mode || (extra.chrome_interactive && shell.pointer_dip.is_some());
        extra.lyric_drag_candidate = false;
        let quick_hit = if quick_shown {
            hit_quick_action(&extra.quick_rects, dip)
        } else {
            None
        };
        if quick_hit.is_some() {
            extra.hovered_quick = quick_hit;
            extra.pressed_quick = quick_hit;
            extra.hovered_slot = None;
            shell.paint = true;
            return LeftDownOutcome::ControlCaptured;
        }
        if !extra.edit_mode
            && extra.chrome_interactive
            && extra.progress_seekable
            && point_in_rect(extra.progress_hit_rect, dip)
        {
            let ratio = ratio_from_pointer_x(extra.progress_track_rect, dip[0]);
            extra.progress_dragging = true;
            extra.progress_drag_ratio = Some(ratio);
            extra.progress_hover_ratio = Some(ratio);
            extra.hovered_slot = None;
            shell.paint = true;
            return LeftDownOutcome::ControlCaptured;
        }
        let hit = if extra.chrome_interactive {
            hit_control(&extra.control_rects, dip)
        } else {
            None
        };
        extra.hovered_slot = hit;
        if hit.is_some() {
            extra.pressed_control = hit;
            shell.paint = true;
            LeftDownOutcome::ControlCaptured
        } else {
            LeftDownOutcome::FallbackToShell
        }
    }

    fn on_drag_started(extra: &mut MediaCardExtra, _shell: &ShellWindowEvents, dip: [f32; 2]) {
        extra.lyric_drag_candidate =
            !extra.edit_mode && extra.lyrics_rect.is_some_and(|r| point_in_rect(r, dip));
    }

    fn on_left_double_click(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
    ) -> DoubleClickOutcome {
        extra.lyric_drag_candidate = false;
        let quick_shown =
            extra.edit_mode || (extra.chrome_interactive && shell.pointer_dip.is_some());
        let quick_hit = if quick_shown {
            hit_quick_action(&extra.quick_rects, dip)
        } else {
            None
        };
        if quick_hit.is_some() {
            extra.hovered_quick = quick_hit;
            extra.pressed_quick = quick_hit;
            shell.paint = true;
            return DoubleClickOutcome::ControlCaptured;
        }
        if !extra.edit_mode
            && extra.chrome_interactive
            && extra.progress_seekable
            && point_in_rect(extra.progress_hit_rect, dip)
        {
            let ratio = ratio_from_pointer_x(extra.progress_track_rect, dip[0]);
            extra.progress_dragging = true;
            extra.progress_drag_ratio = Some(ratio);
            extra.progress_hover_ratio = Some(ratio);
            shell.paint = true;
            return DoubleClickOutcome::ControlCaptured;
        }
        let hit = if extra.chrome_interactive {
            hit_control(&extra.control_rects, dip)
        } else {
            None
        };
        if hit.is_some() {
            extra.hovered_slot = hit;
            extra.pressed_control = hit;
            shell.paint = true;
            DoubleClickOutcome::ControlCaptured
        } else if hit_cover(extra.cover_rect, dip) {
            DoubleClickOutcome::CancelDragAndRelease
        } else {
            DoubleClickOutcome::Ignore
        }
    }

    fn on_left_up(
        extra: &mut MediaCardExtra,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
        drag_moved: Option<bool>,
    ) {
        if extra.progress_dragging {
            let final_ratio = ratio_from_pointer_x(extra.progress_track_rect, dip[0]);
            extra.progress_dragging = false;
            extra.progress_drag_ratio = None;
            extra.progress_commit_ratio = Some(final_ratio);
            extra.progress_hover_ratio =
                point_in_rect(extra.progress_hit_rect, dip).then_some(final_ratio);
            shell.paint = true;
        }
        if let Some(pressed) = extra.pressed_quick.take() {
            if Some(pressed) == hit_quick_action(&extra.quick_rects, dip) {
                extra.clicked_quick = Some(pressed);
            }
            shell.paint = true;
        }
        if let Some(pressed) = extra.pressed_control.take() {
            if Some(pressed) == hit_control(&extra.control_rects, dip) {
                extra.clicked_control = Some(pressed);
            }
            shell.paint = true;
        }
        if drag_moved == Some(false)
            && extra.lyric_drag_candidate
            && extra.lyrics_rect.is_some_and(|r| point_in_rect(r, dip))
        {
            extra.clicked_lyric_point = Some(dip);
        }
        extra.lyric_drag_candidate = false;
    }

    fn on_cancel_interaction(extra: &mut MediaCardExtra, shell: &mut ShellWindowEvents) {
        extra.lyric_drag_candidate = false;
        let had_scrub = std::mem::take(&mut extra.progress_dragging);
        if had_scrub {
            extra.progress_drag_ratio = None;
            extra.progress_hover_ratio = None;
            extra.progress_cancelled = true;
        }
        if had_scrub
            || extra.pressed_control.take().is_some()
            || extra.pressed_quick.take().is_some()
        {
            shell.paint = true;
        }
    }
}
