//! 栏外固定居中悬停控制层、封面悬停放大/大图预览卡与即时反馈 ToolTip。
//!
//! 悬停控制条采用 `WS_EX_NOREDIRECTIONBITMAP` 无系统边框窗口与 `af_widgets::ui` 声明式单帧布局
//! （一次求解同时产出绘制树与 `HitMap`），固定锚定在媒体栏正上方（或按任务栏边位于正下方/内侧）居中，
//! 默认无底壳完全透明，配合自适应前景墨色与软 8 向对比光晕保护、无 DWM 阴影；封面预览卡与 ToolTip
//! 继续使用 Win11 原生 Acrylic 磨砂玻璃。三个浮窗共享进程级 `SharedGpuContext`（每窗独立
//! `SharedSurface`），销毁时严格先释放 GPU 表面再清零 `GWLP_USERDATA` 并销毁 `HWND`。

use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

use af_contract::settings::{CoverHoverMode, QuickControlButton};
use af_motion::MotionPolicy;
use af_render::{
    Blend, Color, Effect, EffectSource, FontFamily, FontSystem, Frame, Image, Layer, Paint,
    Rect as DipRect, Renderer, TextAlign, TextSpec, shape_line, with_alpha,
};
use af_skin::{
    BuiltinSkinId, ControlState, FontWeight, IconId, IconPackId, Skin, TextSize, resolve_icon_svg,
};
use af_widgets::{
    ActionControl, ButtonMotion, CoverBox, CoverFit, GestureBinding, HoverTip, IconButton,
    WheelRoute, route_wheel,
    ui::{
        CustomDraw, Element, HitEvent, HitMap, LayoutBounds, LayoutScene, PointerInput, custom,
        div, h_divider, text, v_divider,
    },
};
use windows::{
    Win32::{
        Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{ScreenToClient, ValidateRect},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
            },
            WindowsAndMessaging::{
                CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
                GWLP_USERDATA, GetCursorPos, GetDesktopWindow, GetWindowLongPtrW, HTCLIENT,
                HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW, IsWindow, LoadCursorW, MA_NOACTIVATE,
                RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE,
                SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CAPTURECHANGED, WM_CLOSE,
                WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
                WM_MOUSEWHEEL, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WNDCLASSW, WS_CLIPCHILDREN,
                WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::{Error, w},
};

use super::{
    backdrop::glass_class_background_brush,
    gpu_context::{PresentOutcome, SharedGpuContext, SharedSurface},
    media::DecodedCover,
    overlays::surface::{
        OverlayInputEvent, OverlayWindow, OverlayWindowOptions, draw_overlay_surface,
        draw_overlay_surface_padded, should_destroy_hidden,
    },
    preferences::effective_cover_hover_mode,
};

const HOVER_OPEN_DELAY: Duration = Duration::from_millis(120);
const HOVER_HIDE_DEBOUNCE: Duration = Duration::from_millis(220);
const TOOLTIP_DURATION: Duration = Duration::from_millis(1100);
const HOVER_CLUSTER_DESTROY_AFTER: Duration = Duration::from_secs(20);
const CORRIDOR_MARGIN_PX: i32 = 6;
use af_widgets::ui::WHEEL_NOTCH;
const HOVER_ACTION_COUNT: usize = 7;
const PREVIEW_WIDTH_DIP: f32 = 220.0;
const PREVIEW_ART_SIDE_DIP: f32 = 162.0;
const PREVIEW_ART_MAX_WIDTH_DIP: f32 = 248.0;
const PREVIEW_ART_MAX_HEIGHT_DIP: f32 = 196.0;
const PREVIEW_ART_MIN_SIDE_DIP: f32 = 112.0;
#[cfg(test)]
const PREVIEW_ART_MIN_ASPECT: f32 = 0.75;
#[cfg(test)]
const PREVIEW_ART_MAX_ASPECT: f32 = 1.85;
const PREVIEW_ART_PAD_X_DIP: f32 = 20.0;
const PREVIEW_TOP_PAD_DIP: f32 = 16.0;
const PREVIEW_BOTTOM_PAD_DIP: f32 = 14.0;
const PREVIEW_TEXT_PAD_X_DIP: f32 = 14.0;
const PREVIEW_HALO_AMBIENT_ALPHA: f32 = 0.52;
const PREVIEW_HALO_AMBIENT_ALPHA_LIGHT: f32 = 0.42;
const PREVIEW_HALO_BLUR_DIP: f32 = 24.0;
const PREVIEW_HALO_SATURATION: f32 = 1.90;
const PREVIEW_HALO_OFFSET_Y_DIP: f32 = 10.0;
const PREVIEW_HALO_SCALE: f32 = 1.06;
const PREVIEW_ART_RADIUS_DIP: f32 = 10.0;
#[allow(dead_code)]
pub(in crate::native) const COVER_ZOOM_SCALE_DELTA: f32 = 0.38;
#[allow(dead_code)]
pub(in crate::native) const COVER_ZOOM_LIFT_DIP: f32 = 3.0;
#[allow(dead_code)]
pub(in crate::native) const COVER_ZOOM_MARGIN_DIP: f32 = 18.0;
#[allow(dead_code)]
const COVER_ZOOM_OPEN_DURATION: Duration = Duration::from_millis(240);
#[allow(dead_code)]
const COVER_ZOOM_CLOSE_DURATION: Duration = Duration::from_millis(160);
const ICON_HALO_AXIAL_OFFSET_DIP: f32 = 0.85;
const ICON_HALO_DIAG_OFFSET_DIP: f32 = 0.60;
const ICON_HALO_AXIAL_ALPHA: u8 = 64;
const ICON_HALO_DIAG_ALPHA: u8 = 44;
const MIN_ADAPTIVE_ACCENT_CONTRAST: f64 = 4.5;
const HOVER_DIVIDER_MIN_ALPHA: u8 = 48;
const HOVER_MOTION_OPEN_DURATION: Duration = Duration::from_millis(140);
const HOVER_MOTION_CLOSE_DURATION: Duration = Duration::from_millis(110);
const HOVER_MOTION_SLIDE_DIP: f32 = 6.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HoverMotionPhase {
    Hidden,
    Opening,
    Open,
    Closing,
}

/// 栏外悬停控制条、封面预览卡与 ToolTip 共用的轻量化开合微动效：
/// `open ~140ms` ease-out、`close ~110ms` ease-in、位移 `6 DIP` 朝向/远离任务栏，支持中途无缝反向与 `Reduced` 瞬切。
#[derive(Clone, Copy, Debug)]
struct HoverMotion {
    phase: HoverMotionPhase,
    policy: MotionPolicy,
    from: f32,
    progress: f32,
    started_at: Option<Instant>,
    duration: Duration,
}

impl Default for HoverMotion {
    fn default() -> Self {
        Self::new(MotionPolicy::Standard)
    }
}

impl HoverMotion {
    const fn new(policy: MotionPolicy) -> Self {
        Self {
            phase: HoverMotionPhase::Hidden,
            policy,
            from: 0.0,
            progress: 0.0,
            started_at: None,
            duration: Duration::ZERO,
        }
    }

    fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
        if policy == MotionPolicy::Reduced {
            match self.phase {
                HoverMotionPhase::Opening => {
                    self.phase = HoverMotionPhase::Open;
                    self.from = 1.0;
                    self.progress = 1.0;
                    self.started_at = None;
                    self.duration = Duration::ZERO;
                }
                HoverMotionPhase::Closing => {
                    self.reset_hidden();
                }
                HoverMotionPhase::Hidden | HoverMotionPhase::Open => {}
            }
        }
    }

    fn open_at(&mut self, now: Instant) {
        if self.policy == MotionPolicy::Reduced {
            self.phase = HoverMotionPhase::Open;
            self.from = 1.0;
            self.progress = 1.0;
            self.started_at = None;
            self.duration = Duration::ZERO;
            return;
        }
        let start = self.progress.clamp(0.0, 1.0);
        if (self.phase == HoverMotionPhase::Open && start >= 0.999)
            || self.phase == HoverMotionPhase::Opening
        {
            return;
        }
        let remaining = (1.0 - start).clamp(0.0, 1.0);
        self.phase = HoverMotionPhase::Opening;
        self.from = start;
        self.started_at = Some(now);
        self.duration = Duration::from_secs_f32(
            (HOVER_MOTION_OPEN_DURATION.as_secs_f32() * remaining).max(0.001),
        );
    }

    fn close_at(&mut self, now: Instant) {
        let start = self.progress.clamp(0.0, 1.0);
        if self.phase == HoverMotionPhase::Hidden
            || start <= 0.001
            || self.policy == MotionPolicy::Reduced
        {
            self.reset_hidden();
            return;
        }
        if self.phase == HoverMotionPhase::Closing {
            return;
        }
        self.phase = HoverMotionPhase::Closing;
        self.from = start;
        self.started_at = Some(now);
        self.duration =
            Duration::from_secs_f32((HOVER_MOTION_CLOSE_DURATION.as_secs_f32() * start).max(0.001));
    }

    fn reset_hidden(&mut self) {
        self.phase = HoverMotionPhase::Hidden;
        self.from = 0.0;
        self.progress = 0.0;
        self.started_at = None;
        self.duration = Duration::ZERO;
    }

    fn step(&mut self, now: Instant) -> (f32, bool) {
        match self.phase {
            HoverMotionPhase::Hidden => (0.0, false),
            HoverMotionPhase::Open => (1.0, false),
            HoverMotionPhase::Opening => {
                if self.policy == MotionPolicy::Reduced || self.duration.is_zero() {
                    self.phase = HoverMotionPhase::Open;
                    self.from = 1.0;
                    self.progress = 1.0;
                    self.started_at = None;
                    return (1.0, false);
                }
                let elapsed = self
                    .started_at
                    .map_or(0.0, |s| now.saturating_duration_since(s).as_secs_f32());
                let u = (elapsed / self.duration.as_secs_f32()).clamp(0.0, 1.0);
                if u >= 1.0 {
                    self.phase = HoverMotionPhase::Open;
                    self.from = 1.0;
                    self.progress = 1.0;
                    self.started_at = None;
                    return (1.0, false);
                }
                let eased = 1.0 - (1.0 - u).powi(3);
                self.progress = (self.from + (1.0 - self.from) * eased).clamp(0.0, 1.0);
                (self.progress, true)
            }
            HoverMotionPhase::Closing => {
                if self.policy == MotionPolicy::Reduced || self.duration.is_zero() {
                    self.reset_hidden();
                    return (0.0, false);
                }
                let elapsed = self
                    .started_at
                    .map_or(0.0, |s| now.saturating_duration_since(s).as_secs_f32());
                let u = (elapsed / self.duration.as_secs_f32()).clamp(0.0, 1.0);
                if u >= 1.0 {
                    self.reset_hidden();
                    return (0.0, false);
                }
                let eased = u * u * u;
                self.progress = (self.from * (1.0 - eased)).clamp(0.0, 1.0);
                (self.progress, true)
            }
        }
    }

    const fn is_closing(&self) -> bool {
        matches!(self.phase, HoverMotionPhase::Closing)
    }

    const fn is_hidden(&self) -> bool {
        matches!(self.phase, HoverMotionPhase::Hidden)
    }

    const fn is_animating(&self) -> bool {
        matches!(
            self.phase,
            HoverMotionPhase::Opening | HoverMotionPhase::Closing
        )
    }

    #[cfg(test)]
    const fn progress(&self) -> f32 {
        self.progress
    }

    fn slide_offset_px(&self, scale: f32) -> i32 {
        let safe_scale = if scale.is_finite() {
            scale.max(0.5)
        } else {
            1.0
        };
        ((1.0 - self.progress.clamp(0.0, 1.0)) * HOVER_MOTION_SLIDE_DIP * safe_scale).round() as i32
    }
}

fn hover_motion_policy() -> MotionPolicy {
    if crate::native::win32::animations_enabled() {
        MotionPolicy::Standard
    } else {
        MotionPolicy::Reduced
    }
}

const fn slide_offset_for_edge(edge: TaskbarEdge, offset_px: i32) -> (i32, i32) {
    if offset_px == 0 {
        return (0, 0);
    }
    match edge {
        TaskbarEdge::Bottom => (0, offset_px),
        TaskbarEdge::Top => (0, -offset_px),
        TaskbarEdge::Left => (-offset_px, 0),
        TaskbarEdge::Right => (offset_px, 0),
    }
}

const fn offset_rect(rect: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: rect.left.saturating_add(dx),
        top: rect.top.saturating_add(dy),
        right: rect.right.saturating_add(dx),
        bottom: rect.bottom.saturating_add(dy),
    }
}

fn draw_with_opacity<'a>(
    frame: &mut Frame<'a>,
    bounds: DipRect,
    opacity: f32,
    draw: impl FnOnce(&mut Frame<'a>),
) {
    let alpha = opacity.clamp(0.0, 1.0);
    if alpha >= 0.999 {
        draw(frame);
    } else if alpha > 0.001 {
        let mut sub = Frame::new(frame.dpi, frame.time);
        draw(&mut sub);
        frame.layer(
            Layer {
                bounds,
                opacity: alpha,
                blend: Blend::Over,
            },
            sub,
            None,
        );
    }
}

/// 任务栏停靠边方向。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TaskbarEdge {
    Bottom,
    Top,
    Left,
    Right,
}

impl TaskbarEdge {
    const fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// 栏外悬停控制条动作标识。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HoverAction {
    Previous,
    PlayPause,
    Next,
    OutputDevice,
    InputDevice,
    AppVolume,
    Queue,
}

impl HoverAction {
    #[cfg(test)]
    const ALL: [Self; HOVER_ACTION_COUNT] = [
        Self::Previous,
        Self::PlayPause,
        Self::Next,
        Self::OutputDevice,
        Self::InputDevice,
        Self::AppVolume,
        Self::Queue,
    ];

    const fn is_playback(self) -> bool {
        matches!(self, Self::Previous | Self::PlayPause | Self::Next)
    }

    const fn from_quick_button(button: QuickControlButton) -> Self {
        match button {
            QuickControlButton::Previous => Self::Previous,
            QuickControlButton::PlayPause => Self::PlayPause,
            QuickControlButton::Next => Self::Next,
            QuickControlButton::OutputDevice => Self::OutputDevice,
            QuickControlButton::InputDevice => Self::InputDevice,
            QuickControlButton::AppVolume => Self::AppVolume,
            QuickControlButton::Queue => Self::Queue,
        }
    }

    const fn slot_index(self) -> usize {
        match self {
            Self::Previous => 0,
            Self::PlayPause => 1,
            Self::Next => 2,
            Self::OutputDevice => 3,
            Self::InputDevice => 4,
            Self::AppVolume => 5,
            Self::Queue => 6,
        }
    }
}

/// 栏外悬停控制条按钮能力与待定提交高亮状态。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct HoverCapabilities {
    pub playing: bool,
    pub can_previous: bool,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub show_queue: bool,
    pub pending_output: bool,
    pub pending_input: bool,
    pub pending_volume: bool,
}

impl HoverCapabilities {
    pub(super) const fn is_disabled(self, action: HoverAction) -> bool {
        match action {
            HoverAction::Previous => !self.can_previous,
            HoverAction::PlayPause => !self.can_play_pause,
            HoverAction::Next => !self.can_next,
            _ => false,
        }
    }

    pub(super) const fn is_active(self, action: HoverAction) -> bool {
        match action {
            HoverAction::OutputDevice => self.pending_output,
            HoverAction::InputDevice => self.pending_input,
            HoverAction::AppVolume => self.pending_volume,
            _ => false,
        }
    }
}

/// 悬停控制条单按钮的前景图标与软 8 向对比光晕图标组。
#[derive(Clone, Default)]
pub(super) struct HoverBarIconPair {
    pub fg: Option<Image>,
    pub shadow: Option<Image>,
    pub shadow_diag: Option<Image>,
}

struct ShadowIconDraw {
    fg: Option<Image>,
    shadow: Option<Image>,
    shadow_diag: Option<Image>,
    icon_dip: f32,
}

impl CustomDraw for ShadowIconDraw {
    fn paint<'a>(&'a self, rect: DipRect, frame: &mut Frame<'a>, skin: &'a Skin) {
        let Some(fg) = &self.fg else {
            return;
        };
        let side = self.icon_dip.min(rect.w.min(rect.h)).max(1.0).round();
        let x = (rect.x + (rect.w - side) * 0.5).round();
        let y = (rect.y + (rect.h - side) * 0.5).round();
        if !skin.high_contrast {
            if let Some(shadow_diag) = &self.shadow_diag {
                const DIAG_OFFSETS: [[f32; 2]; 4] = [
                    [-ICON_HALO_DIAG_OFFSET_DIP, -ICON_HALO_DIAG_OFFSET_DIP],
                    [ICON_HALO_DIAG_OFFSET_DIP, -ICON_HALO_DIAG_OFFSET_DIP],
                    [-ICON_HALO_DIAG_OFFSET_DIP, ICON_HALO_DIAG_OFFSET_DIP],
                    [ICON_HALO_DIAG_OFFSET_DIP, ICON_HALO_DIAG_OFFSET_DIP],
                ];
                for [dx, dy] in DIAG_OFFSETS {
                    frame.quad(
                        DipRect::new(x + dx, y + dy, side, side),
                        0.0,
                        Paint::Image(shadow_diag),
                    );
                }
            }
            if let Some(shadow) = &self.shadow {
                const AXIAL_OFFSETS: [[f32; 2]; 4] = [
                    [-ICON_HALO_AXIAL_OFFSET_DIP, 0.0],
                    [ICON_HALO_AXIAL_OFFSET_DIP, 0.0],
                    [0.0, -ICON_HALO_AXIAL_OFFSET_DIP],
                    [0.0, ICON_HALO_AXIAL_OFFSET_DIP],
                ];
                for [dx, dy] in AXIAL_OFFSETS {
                    frame.quad(
                        DipRect::new(x + dx, y + dy, side, side),
                        0.0,
                        Paint::Image(shadow),
                    );
                }
            }
        }
        frame.quad(DipRect::new(x, y, side, side), 0.0, Paint::Image(fg));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum HoverEvent {
    Click {
        action: HoverAction,
        anchor: RECT,
    },
    Wheel {
        action: HoverAction,
        steps: i32,
        anchor: RECT,
    },
}

#[derive(Clone, Debug, Default)]
pub(super) struct HoverUpdate {
    pub events: Vec<HoverEvent>,
    pub hovered_button: Option<(HoverAction, RECT)>,
    pub visible: bool,
    pub wants_tick: bool,
}

/// 栏外悬停条 120ms 弹出延迟、220ms 离开宽限与封面互斥纯状态机。
#[derive(Clone, Copy, Debug, Default)]
struct HoverGateState {
    open_since: Option<Instant>,
    leave_since: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HoverGateDecision {
    Show,
    Hide,
    StayHidden,
    KeepVisible,
}

impl HoverGateState {
    fn step(
        &mut self,
        visible: bool,
        force_hide: bool,
        trigger_hover: bool,
        in_safe_zone: bool,
        now: Instant,
    ) -> (HoverGateDecision, bool) {
        if force_hide {
            self.open_since = None;
            self.leave_since = None;
            return (
                if visible {
                    HoverGateDecision::Hide
                } else {
                    HoverGateDecision::StayHidden
                },
                false,
            );
        }

        if trigger_hover {
            self.leave_since = None;
            if visible {
                self.open_since = None;
                return (HoverGateDecision::Show, false);
            }
            let since = *self.open_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= HOVER_OPEN_DELAY {
                self.open_since = None;
                (HoverGateDecision::Show, false)
            } else {
                (HoverGateDecision::StayHidden, true)
            }
        } else {
            self.open_since = None;
            if !visible {
                self.leave_since = None;
                return (HoverGateDecision::StayHidden, false);
            }
            if in_safe_zone {
                self.leave_since = None;
                return (HoverGateDecision::KeepVisible, false);
            }
            let since = *self.leave_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= HOVER_HIDE_DEBOUNCE {
                self.leave_since = None;
                (HoverGateDecision::Hide, false)
            } else {
                (HoverGateDecision::KeepVisible, true)
            }
        }
    }

    fn reset(&mut self) {
        self.open_since = None;
        self.leave_since = None;
    }
}

fn button_screen_anchor(popup_rect: RECT, btn_dip: DipRect, scale: f32, edge: TaskbarEdge) -> RECT {
    let left = popup_rect.left + (btn_dip.x * scale).round() as i32;
    let top = popup_rect.top + (btn_dip.y * scale).round() as i32;
    let right = left + (btn_dip.w * scale).round().max(1.0) as i32;
    let bottom = top + (btn_dip.h * scale).round().max(1.0) as i32;
    match edge {
        TaskbarEdge::Bottom | TaskbarEdge::Top => RECT {
            left,
            top: popup_rect.top,
            right,
            bottom: popup_rect.bottom,
        },
        TaskbarEdge::Left | TaskbarEdge::Right => RECT {
            left: popup_rect.left,
            top,
            right: popup_rect.right,
            bottom,
        },
    }
}

/// 计算浮窗相对锚点与任务栏停靠边的目标屏幕矩形，居中对齐并夹取在工作区内。
pub(super) fn compute_anchored_rect(
    anchor: RECT,
    popup_w: i32,
    popup_h: i32,
    gap: i32,
    work_area: RECT,
    edge: TaskbarEdge,
) -> RECT {
    let w = popup_w.max(1);
    let h = popup_h.max(1);
    let g = gap.max(0);
    let anchor_cx = anchor
        .left
        .saturating_add(anchor.right.saturating_sub(anchor.left) / 2);
    let anchor_cy = anchor
        .top
        .saturating_add(anchor.bottom.saturating_sub(anchor.top) / 2);

    let (raw_left, raw_top) = match edge {
        TaskbarEdge::Bottom | TaskbarEdge::Top => {
            let left = anchor_cx.saturating_sub(w / 2);
            let top = if edge == TaskbarEdge::Bottom {
                anchor.top.saturating_sub(g).saturating_sub(h)
            } else {
                anchor.bottom.saturating_add(g)
            };
            (left, top)
        }
        TaskbarEdge::Left | TaskbarEdge::Right => {
            let top = anchor_cy.saturating_sub(h / 2);
            let left = if edge == TaskbarEdge::Left {
                anchor.right.saturating_add(g)
            } else {
                anchor.left.saturating_sub(g).saturating_sub(w)
            };
            (left, top)
        }
    };

    let min_x = work_area.left;
    let max_x = work_area.right.saturating_sub(w).max(min_x);
    let min_y = work_area.top;
    let max_y = work_area.bottom.saturating_sub(h).max(min_y);

    let left = raw_left.clamp(min_x, max_x);
    let top = raw_top.clamp(min_y, max_y);
    RECT {
        left,
        top,
        right: left.saturating_add(w),
        bottom: top.saturating_add(h),
    }
}

/// 检查指针是否位于锚定栏矩形、浮窗矩形或两者之间的走廊包围盒内（带外扩容差 `margin`）。
pub(super) fn corridor_contains(anchor: RECT, popup: RECT, cursor: POINT, margin: i32) -> bool {
    let m = margin.max(0);
    let anchor_valid = rect_non_empty(anchor);
    let popup_valid = rect_non_empty(popup);
    if (anchor_valid && rect_contains_margin_allow_empty_axis(anchor, cursor, m))
        || (popup_valid && rect_contains_margin_allow_empty_axis(popup, cursor, m))
    {
        return true;
    }
    if !anchor_valid || !popup_valid {
        return false;
    }

    let corridor = if popup.bottom <= anchor.top {
        Some(RECT {
            left: anchor.left.min(popup.left),
            top: popup.bottom,
            right: anchor.right.max(popup.right),
            bottom: anchor.top,
        })
    } else if anchor.bottom <= popup.top {
        Some(RECT {
            left: anchor.left.min(popup.left),
            top: anchor.bottom,
            right: anchor.right.max(popup.right),
            bottom: popup.top,
        })
    } else if anchor.right <= popup.left {
        Some(RECT {
            left: anchor.right,
            top: anchor.top.min(popup.top),
            right: popup.left,
            bottom: anchor.bottom.max(popup.bottom),
        })
    } else if popup.right <= anchor.left {
        Some(RECT {
            left: popup.right,
            top: anchor.top.min(popup.top),
            right: anchor.left,
            bottom: anchor.bottom.max(popup.bottom),
        })
    } else {
        None
    };

    corridor.is_some_and(|bridge| rect_contains_margin_allow_empty_axis(bridge, cursor, m))
}

const fn rect_non_empty(rect: RECT) -> bool {
    rect.left < rect.right && rect.top < rect.bottom
}

fn rect_contains_margin_allow_empty_axis(rect: RECT, cursor: POINT, margin: i32) -> bool {
    let m = margin.max(0);
    cursor.x >= rect.left.saturating_sub(m)
        && cursor.x < rect.right.saturating_add(m)
        && cursor.y >= rect.top.saturating_sub(m)
        && cursor.y < rect.bottom.saturating_add(m)
}

const PASSIVE_OVERLAY_OPTIONS: OverlayWindowOptions = OverlayWindowOptions {
    activatable: false,
    click_through: true,
    topmost: true,
};

#[derive(Default)]
struct OverlayEvents {
    click_through: bool,
    active_dpi: u32,
    hit_map: HitMap<HoverAction>,
    disabled_slots: [bool; HOVER_ACTION_COUNT],
    pointer_dip: Option<[f32; 2]>,
    tracking_leave: bool,
    pressed_action: Option<HoverAction>,
    clicked_action: Option<HoverAction>,
    wheel_events: Vec<([f32; 2], i16)>,
    paint: bool,
    close_hidden: bool,
    destroyed: bool,
}

struct CachedCover {
    cover: DecodedCover,
    device_generation: u64,
    image: Image,
}

#[derive(Default)]
struct TransparentHoverWindow {
    hwnd: HWND,
    events: Option<Box<RefCell<OverlayEvents>>>,
    gpu: Option<SharedSurface>,
    visible: bool,
    rect: RECT,
    hidden_since: Option<Instant>,
    warned_init: bool,
}

impl Drop for TransparentHoverWindow {
    fn drop(&mut self) {
        self.destroy();
    }
}

impl TransparentHoverWindow {
    fn is_window_alive(&self) -> bool {
        if self.hwnd.is_invalid() {
            return false;
        }
        if self.events.as_ref().is_some_and(|ev| ev.borrow().destroyed) {
            return false;
        }
        // SAFETY: 只读查询 HWND 当前是否仍存活。
        unsafe { IsWindow(Some(self.hwnd)).as_bool() }
    }

    fn sync_closed(&mut self) {
        if let Some(events) = &self.events {
            let mut ev = events.borrow_mut();
            let close_hidden = std::mem::take(&mut ev.close_hidden);
            let destroyed = ev.destroyed;
            if close_hidden || destroyed {
                self.visible = false;
                if close_hidden
                    && !destroyed
                    && !self.hwnd.is_invalid()
                    && self.hidden_since.is_none()
                {
                    self.hidden_since = Some(Instant::now());
                } else if destroyed {
                    self.hidden_since = None;
                }
            }
        }
    }

    fn ensure_ready(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        title: windows::core::PCWSTR,
        click_through: bool,
    ) -> bool {
        self.sync_closed();
        if shared_gpu.is_device_lost()
            || self
                .gpu
                .as_ref()
                .is_some_and(|s| s.device_generation() != shared_gpu.generation())
        {
            self.destroy();
        }
        if !self.hwnd.is_invalid() && !self.is_window_alive() {
            self.destroy();
        }
        if !self.hwnd.is_invalid() && self.gpu.is_some() {
            return true;
        }
        if let Err(_err) = self.create(shared_gpu, title, click_through) {
            if !self.warned_init {
                af_diagnostics::warning("AF-HOST-005", "hover_overlay_init_failed");
                self.warned_init = true;
            }
            return false;
        }
        self.warned_init = false;
        true
    }

    fn create(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        title: windows::core::PCWSTR,
        click_through: bool,
    ) -> Result<(), String> {
        let class_name = w!("AFD.HoverOverlay");
        // SAFETY: 获取当前进程模块句柄，用于注册与创建浮窗类。
        let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wndproc),
            hInstance: instance.into(),
            // SAFETY: 加载系统默认箭头光标；纯透明 `WS_EX_NOREDIRECTIONBITMAP` 使用空画刷避免闪白。
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
            hbrBackground: glass_class_background_brush(),
            lpszClassName: class_name,
            ..Default::default()
        };
        // SAFETY: `wc` 字段完整且 `class_name` 为静态宽字符串。
        let atom = unsafe { RegisterClassW(&wc) };
        if atom == 0 && Error::from_thread().code() != ERROR_CLASS_ALREADY_EXISTS.into() {
            return Err(Error::from_thread().to_string());
        }

        let mut ex_style =
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP;
        if click_through {
            ex_style |= WS_EX_TRANSPARENT;
        }
        // SAFETY: 窗口类已注册，初始尺寸 1x1 且隐藏，首帧就绪后再 `SW_SHOWNOACTIVATE`。
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                class_name,
                title,
                WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance.into()),
                None,
            )
        }
        .map_err(|e| e.to_string())?;

        // SAFETY: 查询刚创建窗口或桌面窗口 DPI，失败时回退 96。
        let dpi = unsafe {
            let d = GetDpiForWindow(hwnd);
            if d >= 96 {
                d
            } else {
                GetDpiForWindow(GetDesktopWindow()).max(96)
            }
        };
        let events = Box::new(RefCell::new(OverlayEvents {
            click_through,
            active_dpi: dpi,
            ..Default::default()
        }));
        let events_ptr = &*events as *const RefCell<OverlayEvents>;
        // SAFETY: `events` 位于堆上且在 `DestroyWindow` 返回后才释放。
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, events_ptr as isize);
        }

        let gpu = match shared_gpu.create_surface(hwnd, 1, 1) {
            Ok(gpu) => gpu,
            Err(err) => {
                // SAFETY: 失败回滚时先清零 `GWLP_USERDATA` 再销毁 `HWND`，最后自然释放 `events`。
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(hwnd);
                }
                return Err(err);
            }
        };

        self.hwnd = hwnd;
        self.events = Some(events);
        self.gpu = Some(gpu);
        self.visible = false;
        self.rect = RECT::default();
        // 初始隐藏窗即记录隐藏起点，防止创建后未完成首帧显示时沦为永不回收的孤儿窗口。
        self.hidden_since = Some(Instant::now());
        Ok(())
    }

    fn dpi(&self) -> u32 {
        if !self.is_window_alive() {
            return 96;
        }
        // SAFETY: 仅查询自有有效 `HWND` 的 DPI。
        unsafe { GetDpiForWindow(self.hwnd) }.max(96)
    }

    fn move_only(&mut self, target: RECT) {
        if self.hwnd.is_invalid() || rect_equal(self.rect, target) {
            return;
        }
        // SAFETY: 仅平移自有无焦点置顶浮窗，尺寸不变，避免冗余交换链重建与重绘。
        let _ = unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                target.left,
                target.top,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOSIZE,
            )
        };
        self.rect = target;
    }

    fn place(&mut self, shared_gpu: &SharedGpuContext, target: RECT) {
        if self.hwnd.is_invalid() {
            return;
        }
        let w = (target.right - target.left).max(1);
        let h = (target.bottom - target.top).max(1);
        if !self.visible || !rect_equal(self.rect, target) {
            // SAFETY: 仅定位自有无焦点置顶浮窗。
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    target.left,
                    target.top,
                    w,
                    h,
                    SWP_NOACTIVATE,
                )
            };
            self.rect = target;
        }
        if let Some(gpu) = &mut self.gpu {
            shared_gpu.resize_surface(gpu, w as u32, h as u32);
        }
    }

    fn show_no_activate(&mut self) {
        if !self.hwnd.is_invalid() {
            if !self.visible {
                // SAFETY: 首帧已提交后再以不抢焦点方式显示浮窗。
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                }
                self.visible = true;
            }
            self.hidden_since = None;
        }
    }

    fn hide(&mut self) {
        let alive = self.is_window_alive();
        if let Some(events) = &self.events {
            let mut ev = events.borrow_mut();
            let had_pressed = ev.pressed_action.take().is_some();
            ev.hit_map = HitMap::default();
            ev.disabled_slots = [false; HOVER_ACTION_COUNT];
            ev.pointer_dip = None;
            ev.tracking_leave = false;
            ev.clicked_action = None;
            ev.wheel_events.clear();
            ev.paint = false;
            ev.close_hidden = false;
            drop(ev);
            if had_pressed && alive {
                // SAFETY: 仅当本窗口仍存活且持有鼠标捕获时释放，避免影响其他窗口。
                unsafe {
                    if GetCapture() == self.hwnd {
                        let _ = ReleaseCapture();
                    }
                }
            }
        }
        if alive && self.visible {
            // SAFETY: 隐藏自有顶层浮窗。
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if let Some(gpu) = &mut self.gpu {
            gpu.release_targets();
        }
        self.visible = false;
        if !self.hwnd.is_invalid() && self.hidden_since.is_none() {
            self.hidden_since = Some(Instant::now());
        }
    }

    fn maybe_destroy_if_hidden(&mut self, now: Instant, max_idle: Duration) -> bool {
        self.sync_closed();
        if should_destroy_hidden(
            self.visible,
            !self.hwnd.is_invalid(),
            self.hidden_since,
            now,
            max_idle,
        ) {
            self.destroy();
            return true;
        }
        false
    }

    fn destroy(&mut self) {
        // 严格先释放 GPU 表面，再核验归属并清零 `GWLP_USERDATA`、销毁 `HWND`。
        self.gpu = None;
        let expected_ptr = self.events.as_ref().map_or(0isize, |ev| {
            (&**ev as *const RefCell<OverlayEvents>) as isize
        });
        if !self.hwnd.is_invalid() {
            let hwnd = self.hwnd;
            // SAFETY: 仅在窗口仍存活且 `GWLP_USERDATA` 归属本实例时清零并销毁，防止句柄复用误伤他人窗口。
            unsafe {
                if expected_ptr != 0
                    && IsWindow(Some(hwnd)).as_bool()
                    && GetWindowLongPtrW(hwnd, GWLP_USERDATA) == expected_ptr
                {
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(hwnd);
                }
            }
            self.hwnd = HWND::default();
        }
        self.events = None;
        self.visible = false;
        self.rect = RECT::default();
        self.hidden_since = None;
    }
}

#[derive(Default)]
struct PassiveOverlayEvents {
    force_redraw: bool,
    settings_changed: bool,
    dpi_changed: Option<u32>,
    closed: bool,
}

fn drain_passive_overlay_events(
    window: &mut OverlayWindow,
    buf: &mut Vec<OverlayInputEvent>,
) -> PassiveOverlayEvents {
    window.drain_events(buf);
    let mut out = PassiveOverlayEvents::default();
    for ev in buf.drain(..) {
        match ev {
            OverlayInputEvent::SettingsChanged => {
                window.invalidate_backdrop();
                out.settings_changed = true;
                out.force_redraw = true;
            }
            OverlayInputEvent::Paint => {
                out.force_redraw = true;
            }
            OverlayInputEvent::DpiChanged(dpi) => {
                out.dpi_changed = Some(dpi.max(96));
                out.force_redraw = true;
            }
            OverlayInputEvent::CloseRequested | OverlayInputEvent::Destroyed => {
                out.closed = true;
            }
            _ => {}
        }
    }
    out
}

fn clamp_overlay_opacity(overlay_opacity: f32) -> f32 {
    if overlay_opacity.is_finite() {
        overlay_opacity.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

struct HoverSignature {
    rect: RECT,
    size_dip: [f32; 2],
    dpi: u32,
    edge: TaskbarEdge,
    actions: Vec<HoverAction>,
    caps: HoverCapabilities,
    skin: Skin,
}

struct CoverSignature {
    mode: CoverHoverMode,
    rect: RECT,
    dpi: u32,
    overlay_opacity: f32,
    skin: Skin,
    cover: Option<DecodedCover>,
    title: String,
    artist: String,
    album: String,
}

impl CoverSignature {
    #[allow(clippy::too_many_arguments)]
    fn matches_content(
        &self,
        mode: CoverHoverMode,
        rect: RECT,
        dpi: u32,
        overlay_opacity: f32,
        skin: &Skin,
        cover: Option<&DecodedCover>,
        title: &str,
        artist: &str,
        album: &str,
    ) -> bool {
        self.mode == mode
            && rect_equal(self.rect, rect)
            && self.dpi == dpi
            && (self.overlay_opacity - overlay_opacity).abs() <= f32::EPSILON
            && self.skin == *skin
            && same_cover(self.cover.as_ref(), cover)
            && self.title == title
            && self.artist == artist
            && self.album == album
    }
}

#[allow(dead_code)]
struct CoverZoomSignature {
    window_rect: RECT,
    dpi: u32,
    cover: Option<DecodedCover>,
    skin: Skin,
    last_t: f32,
}

impl CoverZoomSignature {
    #[allow(dead_code)]
    fn matches_content(
        &self,
        window_rect: RECT,
        dpi: u32,
        skin: &Skin,
        cover: Option<&DecodedCover>,
    ) -> bool {
        rect_equal(self.window_rect, window_rect)
            && self.dpi == dpi
            && self.skin == *skin
            && same_cover(self.cover.as_ref(), cover)
    }
}

#[allow(dead_code)]
fn compute_cover_zoom_rect(
    cover_anchor: RECT,
    clamp_rect: RECT,
    allow_overflow_edge: Option<TaskbarEdge>,
    scale: f32,
) -> RECT {
    let safe_scale = if scale.is_finite() {
        scale.max(0.5)
    } else {
        1.0
    };
    let margin_px = (COVER_ZOOM_MARGIN_DIP * safe_scale).round().max(1.0) as i32;
    let raw = RECT {
        left: cover_anchor.left.saturating_sub(margin_px),
        top: cover_anchor.top.saturating_sub(margin_px),
        right: cover_anchor.right.saturating_add(margin_px),
        bottom: cover_anchor.bottom.saturating_add(margin_px),
    };
    if !rect_non_empty(clamp_rect) {
        return raw;
    }

    let limit_left = clamp_rect.left.min(cover_anchor.left);
    let limit_top = clamp_rect.top.min(cover_anchor.top);
    let limit_right = clamp_rect.right.max(cover_anchor.right);
    let limit_bottom = clamp_rect.bottom.max(cover_anchor.bottom);
    let mut left = raw.left;
    let mut top = raw.top;
    let mut right = raw.right;
    let mut bottom = raw.bottom;

    if allow_overflow_edge != Some(TaskbarEdge::Left) {
        left = left.max(limit_left);
    }
    if allow_overflow_edge != Some(TaskbarEdge::Top) {
        top = top.max(limit_top);
    }
    if allow_overflow_edge != Some(TaskbarEdge::Right) {
        right = right.min(limit_right);
    }
    if allow_overflow_edge != Some(TaskbarEdge::Bottom) {
        bottom = bottom.min(limit_bottom);
    }
    if right <= left {
        left = cover_anchor.left;
        right = cover_anchor.right.max(left.saturating_add(1));
    }
    if bottom <= top {
        top = cover_anchor.top;
        bottom = cover_anchor.bottom.max(top.saturating_add(1));
    }
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TooltipMetrics {
    pub width_dip: f32,
    pub height_dip: f32,
    pub pad_x: f32,
    pub primary_h_dip: f32,
    pub secondary_h_dip: f32,
    pub primary_font_dip: f32,
    pub secondary_font_dip: f32,
    pub line_gap_dip: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TooltipOwner {
    HoverButton(HoverAction),
    Control(u64),
    QuickLaunch,
    Transient { deadline: Instant },
}

struct TooltipState {
    owner: TooltipOwner,
    text: String,
    secondary: Option<String>,
    anchor: RECT,
    work_area: RECT,
    edge: TaskbarEdge,
    overlay_opacity: f32,
    last_skin: Skin,
    last_dpi: u32,
}

/// 统一管理栏外悬停控制条、封面原地放大浮窗、封面大图预览卡与即时 ToolTip 四个惰性顶层浮窗。
pub(super) struct OverlayManager {
    hover: TransparentHoverWindow,
    cover_zoom: TransparentHoverWindow,
    cover: OverlayWindow,
    tooltip: OverlayWindow,
    cover_cache: Option<CachedCover>,
    cover_zoom_cache: Option<CachedCover>,
    cover_zoom_t: f32,
    cover_zoom_target: f32,
    cover_zoom_last_edge: TaskbarEdge,
    cover_zoom_last_base: RECT,
    cover_zoom_last_at: Option<Instant>,
    cover_zoom_sig: Option<CoverZoomSignature>,
    hover_anchor: Option<RECT>,
    hover_locked_anchor: Option<RECT>,
    hover_locked_edge: Option<TaskbarEdge>,
    hover_gate: HoverGateState,
    hover_motion: HoverMotion,
    hover_base_rect: RECT,
    hover_last_opacity: f32,
    cover_motion: HoverMotion,
    cover_base_rect: RECT,
    cover_last_edge: TaskbarEdge,
    cover_last_opacity: f32,
    tooltip_motion: HoverMotion,
    tooltip_base_rect: RECT,
    tooltip_last_opacity: f32,
    hover_hovered_action: Option<HoverAction>,
    hover_pressed_action: Option<HoverAction>,
    hover_wheel_accum: i32,
    hover_wheel_action: Option<HoverAction>,
    hover_sig: Option<HoverSignature>,
    cover_sig: Option<CoverSignature>,
    tooltip_state: Option<TooltipState>,
    system_appearance_changed: bool,
    event_buf: Vec<OverlayInputEvent>,
}

impl Drop for OverlayManager {
    fn drop(&mut self) {
        self.destroy();
    }
}

impl OverlayManager {
    pub(super) fn new() -> Self {
        Self {
            hover: TransparentHoverWindow::default(),
            cover_zoom: TransparentHoverWindow::default(),
            cover: OverlayWindow::new(),
            tooltip: OverlayWindow::new(),
            cover_cache: None,
            cover_zoom_cache: None,
            cover_zoom_t: 0.0,
            cover_zoom_target: 0.0,
            cover_zoom_last_edge: TaskbarEdge::Bottom,
            cover_zoom_last_base: RECT::default(),
            cover_zoom_last_at: None,
            cover_zoom_sig: None,
            hover_anchor: None,
            hover_locked_anchor: None,
            hover_locked_edge: None,
            hover_gate: HoverGateState::default(),
            hover_motion: HoverMotion::default(),
            hover_base_rect: RECT::default(),
            hover_last_opacity: 0.0,
            cover_motion: HoverMotion::default(),
            cover_base_rect: RECT::default(),
            cover_last_edge: TaskbarEdge::Bottom,
            cover_last_opacity: 0.0,
            tooltip_motion: HoverMotion::default(),
            tooltip_base_rect: RECT::default(),
            tooltip_last_opacity: 0.0,
            hover_hovered_action: None,
            hover_pressed_action: None,
            hover_wheel_accum: 0,
            hover_wheel_action: None,
            hover_sig: None,
            cover_sig: None,
            tooltip_state: None,
            system_appearance_changed: false,
            event_buf: Vec::new(),
        }
    }

    const fn cover_zoom_is_animating(&self) -> bool {
        let diff = self.cover_zoom_t - self.cover_zoom_target;
        diff > 0.001 || diff < -0.001
    }

    #[allow(dead_code)]
    pub(super) const fn wants_tick(&self) -> bool {
        self.hover_motion.is_animating()
            || self.cover_motion.is_animating()
            || self.tooltip_motion.is_animating()
            || self.cover_zoom_is_animating()
    }

    pub(super) fn take_system_appearance_changed(&mut self) -> bool {
        std::mem::take(&mut self.system_appearance_changed)
    }

    fn sync_cover_cache_slot(
        slot: &mut Option<CachedCover>,
        shared_gpu: &mut SharedGpuContext,
        cover: Option<&DecodedCover>,
    ) {
        let Some(cover) = cover else {
            *slot = None;
            return;
        };
        if cover.size[0] == 0 || cover.size[1] == 0 {
            *slot = None;
            return;
        }
        let gpu_gen = shared_gpu.generation();
        let needs_upload = slot.as_ref().is_none_or(|cached| {
            cached.device_generation != gpu_gen || !cached.cover.ptr_eq(cover)
        });
        if !needs_upload {
            return;
        }
        match shared_gpu.cover_image(cover) {
            Ok(image) => {
                *slot = Some(CachedCover {
                    cover: cover.clone(),
                    device_generation: gpu_gen,
                    image,
                });
            }
            Err(_) => {
                *slot = None;
            }
        }
    }

    fn sync_cover_cache(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        cover: Option<&DecodedCover>,
    ) {
        Self::sync_cover_cache_slot(&mut self.cover_cache, shared_gpu, cover);
    }

    #[allow(dead_code)]
    fn sync_cover_zoom_cache(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        cover: Option<&DecodedCover>,
    ) {
        Self::sync_cover_cache_slot(&mut self.cover_zoom_cache, shared_gpu, cover);
    }

    /// 回收长时间隐藏的悬停集群浮窗（释放 DX12 SwapChain 与 DWM 表面，下次显示按需重建）。
    pub(super) fn trim_hidden(&mut self, now: Instant) {
        if self
            .hover
            .maybe_destroy_if_hidden(now, HOVER_CLUSTER_DESTROY_AFTER)
        {
            self.hover_sig = None;
        }
        let cover_zoom_destroyed = self
            .cover_zoom
            .maybe_destroy_if_hidden(now, HOVER_CLUSTER_DESTROY_AFTER);
        if cover_zoom_destroyed || !self.cover_zoom.visible {
            self.cover_zoom_cache = None;
            self.cover_zoom_sig = None;
            if !self.cover_zoom.visible {
                self.cover_zoom_t = 0.0;
                self.cover_zoom_target = 0.0;
                self.cover_zoom_last_base = RECT::default();
                self.cover_zoom_last_at = None;
            }
        }
        let cover_destroyed = self
            .cover
            .maybe_destroy_if_hidden(now, HOVER_CLUSTER_DESTROY_AFTER);
        if cover_destroyed || !self.cover.is_visible() {
            self.cover_cache = None;
            self.cover_sig = None;
        }
        if self
            .tooltip
            .maybe_destroy_if_hidden(now, HOVER_CLUSTER_DESTROY_AFTER)
        {
            self.tooltip_state = None;
        }
    }

    /// 显式销毁全部浮窗并释放其 GPU 表面与 Win32 句柄。
    pub(super) fn destroy(&mut self) {
        self.hover.destroy();
        self.cover_zoom.destroy();
        self.cover.destroy();
        self.tooltip.destroy();
        self.cover_cache = None;
        self.cover_zoom_cache = None;
        self.cover_zoom_t = 0.0;
        self.cover_zoom_target = 0.0;
        self.cover_zoom_last_edge = TaskbarEdge::Bottom;
        self.cover_zoom_last_base = RECT::default();
        self.cover_zoom_last_at = None;
        self.cover_zoom_sig = None;
        self.hover_anchor = None;
        self.hover_locked_anchor = None;
        self.hover_locked_edge = None;
        self.hover_gate.reset();
        self.hover_motion.reset_hidden();
        self.hover_base_rect = RECT::default();
        self.hover_last_opacity = 0.0;
        self.cover_motion.reset_hidden();
        self.cover_base_rect = RECT::default();
        self.cover_last_opacity = 0.0;
        self.tooltip_motion.reset_hidden();
        self.tooltip_base_rect = RECT::default();
        self.tooltip_last_opacity = 0.0;
        self.hover_hovered_action = None;
        self.hover_pressed_action = None;
        self.hover_wheel_accum = 0;
        self.hover_wheel_action = None;
        self.hover_sig = None;
        self.cover_sig = None;
        self.tooltip_state = None;
        self.system_appearance_changed = false;
        self.event_buf.clear();
    }

    /// 立即隐藏悬停控制条、封面弹出放大浮窗、封面预览卡与气泡并清空瞬态状态（供模态菜单/重载/退出前调用）。
    pub(super) fn hide_all(&mut self) {
        self.hover.hide();
        self.cover_zoom.hide();
        self.cover.hide();
        self.tooltip.hide();
        self.cover_cache = None;
        self.cover_zoom_cache = None;
        self.cover_zoom_t = 0.0;
        self.cover_zoom_target = 0.0;
        self.cover_zoom_last_edge = TaskbarEdge::Bottom;
        self.cover_zoom_last_base = RECT::default();
        self.cover_zoom_last_at = None;
        self.cover_zoom_sig = None;
        self.hover_anchor = None;
        self.hover_locked_anchor = None;
        self.hover_locked_edge = None;
        self.hover_gate.reset();
        self.hover_motion.reset_hidden();
        self.hover_base_rect = RECT::default();
        self.hover_last_opacity = 0.0;
        self.cover_motion.reset_hidden();
        self.cover_base_rect = RECT::default();
        self.cover_last_opacity = 0.0;
        self.tooltip_motion.reset_hidden();
        self.tooltip_base_rect = RECT::default();
        self.tooltip_last_opacity = 0.0;
        self.hover_hovered_action = None;
        self.hover_pressed_action = None;
        self.hover_wheel_accum = 0;
        self.hover_wheel_action = None;
        self.hover_sig = None;
        self.cover_sig = None;
        self.tooltip_state = None;
    }

    pub(super) fn hover_visible(&self) -> bool {
        self.hover.visible
            && !self.hover.events.as_ref().is_some_and(|ev| {
                let b = ev.borrow();
                b.close_hidden || b.destroyed
            })
    }

    /// 检查指针是否位于锚定栏矩形、悬停控制条矩形或两者之间的走廊包围盒内。
    pub(super) fn is_pointer_in_corridor(&self, cursor: POINT) -> bool {
        if !self.hover_visible() {
            return false;
        }
        let Some(anchor) = self.hover_anchor else {
            return false;
        };
        let popup_rect = if rect_non_empty(self.hover_base_rect) {
            self.hover_base_rect
        } else {
            self.hover.rect
        };
        corridor_contains(anchor, popup_rect, cursor, CORRIDOR_MARGIN_PX)
    }

    fn finish_hide_hover(&mut self) {
        self.hover_gate.reset();
        self.hover_motion.reset_hidden();
        if self.hover.visible {
            self.hover.hide();
        }
        self.hover_anchor = None;
        self.hover_locked_anchor = None;
        self.hover_locked_edge = None;
        self.hover_base_rect = RECT::default();
        self.hover_last_opacity = 0.0;
        self.hover_sig = None;
        self.hover_hovered_action = None;
        self.hover_pressed_action = None;
        self.hover_wheel_accum = 0;
        self.hover_wheel_action = None;
        self.clear_hover_tooltip();
    }

    fn present_closing_hover(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        now: Instant,
        fonts: &mut FontSystem,
    ) -> HoverUpdate {
        let (opacity, animating) = self.hover_motion.step(now);
        if self.hover_motion.is_hidden() || opacity <= 0.001 {
            self.finish_hide_hover();
            return HoverUpdate::default();
        }
        let Some(sig) = self.hover_sig.as_ref() else {
            self.finish_hide_hover();
            return HoverUpdate::default();
        };
        let dpi = sig.dpi.max(96);
        let scale = dpi as f32 / 96.0;
        let edge = sig.edge;
        let caps = sig.caps;
        let size_dip = sig.size_dip;
        let skin = sig.skin.clone();
        let actions = sig.actions.clone();
        let icons = rasterize_hover_icon_pairs_cached(shared_gpu, dpi, &actions, caps, &skin);
        let scene = build_hover_bar_scene(
            [0.0, 0.0],
            edge,
            &actions,
            caps,
            None,
            None,
            &icons,
            &skin,
            fonts,
        );
        let offset_px = self.hover_motion.slide_offset_px(scale);
        let (dx, dy) = slide_offset_for_edge(edge, offset_px);
        let draw_rect = offset_rect(self.hover_base_rect, dx, dy);
        self.hover.move_only(draw_rect);
        if let Some(surface) = &mut self.hover.gpu {
            let mut frame = Frame::new(dpi, Duration::ZERO);
            let bounds = DipRect::new(0.0, 0.0, size_dip[0], size_dip[1]);
            draw_with_opacity(&mut frame, bounds, opacity, |f| {
                scene.paint(f, &skin);
            });
            let _ = shared_gpu.present(surface, &frame, fonts);
        }
        self.hover_last_opacity = opacity;
        HoverUpdate {
            visible: false,
            wants_tick: animating,
            ..Default::default()
        }
    }

    /// 强制隐藏悬停控制条并清空瞬态状态（无需解析皮肤）。
    pub(super) fn force_hide_hover_controls(&mut self) {
        self.hover.sync_closed();
        self.finish_hide_hover();
    }

    /// 隐藏封面大图预览卡（`Preview` 模式在开启动效时先柔和淡出微移，完全归零后再 `hide()`）。
    pub(super) fn hide_cover_preview(&mut self, mode: CoverHoverMode) {
        if effective_cover_hover_mode(mode) != CoverHoverMode::Preview {
            self.cover_motion.reset_hidden();
            self.cover.destroy();
            self.cover_cache = None;
            self.cover_sig = None;
            self.cover_base_rect = RECT::default();
            self.cover_last_opacity = 0.0;
            return;
        }
        if !self.cover.is_visible() {
            self.cover_motion.reset_hidden();
            self.cover_cache = None;
            self.cover_sig = None;
            self.cover_last_opacity = 0.0;
            return;
        }
        let policy = hover_motion_policy();
        self.cover_motion.set_policy(policy);
        self.cover_motion.close_at(Instant::now());
        if self.cover_motion.is_hidden() {
            self.cover.hide();
            self.cover_cache = None;
            self.cover_sig = None;
            self.cover_base_rect = RECT::default();
            self.cover_last_opacity = 0.0;
        }
    }

    /// 推进封面大图预览卡的退场微动效；仍在淡出中返回 `true`，到达 `0.0` 后自动 `hide()`。
    #[allow(dead_code)]
    pub(super) fn tick_cover_preview(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        fonts: &mut FontSystem,
    ) -> bool {
        if !self.cover.is_visible() || !self.cover_motion.is_closing() {
            return false;
        }
        let now = Instant::now();
        self.cover_motion.set_policy(hover_motion_policy());
        let (opacity, animating) = self.cover_motion.step(now);
        if self.cover_motion.is_hidden() || opacity <= 0.001 {
            self.cover.hide();
            self.cover_cache = None;
            self.cover_sig = None;
            self.cover_base_rect = RECT::default();
            self.cover_last_opacity = 0.0;
            return false;
        }
        let Some(sig) = self.cover_sig.as_ref() else {
            self.cover.hide();
            self.cover_motion.reset_hidden();
            self.cover_cache = None;
            self.cover_last_opacity = 0.0;
            return false;
        };
        let dpi = sig.dpi.max(96);
        let scale = dpi as f32 / 96.0;
        let w_px = (self.cover_base_rect.right - self.cover_base_rect.left).max(1);
        let h_px = (self.cover_base_rect.bottom - self.cover_base_rect.top).max(1);
        let card_size_dip = [w_px as f32 / scale, h_px as f32 / scale];
        let offset_px = self.cover_motion.slide_offset_px(scale);
        let (dx, dy) = slide_offset_for_edge(self.cover_last_edge, offset_px);
        let draw_rect = offset_rect(self.cover_base_rect, dx, dy);
        let backdrop_active = self.cover.backdrop_active();
        let skin = sig.skin.clone();
        let title = sig.title.clone();
        let artist = sig.artist.clone();
        let album = sig.album.clone();
        let overlay_opacity = sig.overlay_opacity;
        let placeholder_icon = if self.cover_cache.is_none() {
            let cover_side = PREVIEW_ART_SIDE_DIP.min(card_size_dip[0] - 28.0).max(64.0);
            let px = (cover_side * 0.48 * scale).round().clamp(16.0, 96.0) as u32;
            shared_gpu.rasterize_icon(
                skin.icon_pack,
                IconId::MusicNote,
                px,
                skin.colors.muted_foreground,
            )
        } else {
            None
        };
        let bounds = DipRect::new(0.0, 0.0, card_size_dip[0], card_size_dip[1]);
        let mut frame = Frame::new(dpi, Duration::ZERO);
        draw_with_opacity(&mut frame, bounds, opacity, |f| {
            draw_cover_preview_card(
                f,
                bounds,
                self.cover_cache
                    .as_ref()
                    .map(|entry| (&entry.image, entry.cover.size)),
                placeholder_icon.as_ref(),
                &title,
                &artist,
                &album,
                overlay_opacity,
                &skin,
                backdrop_active,
            );
        });
        if matches!(
            self.cover.present(shared_gpu, &frame, fonts),
            Ok(PresentOutcome::Presented)
        ) {
            self.cover.apply_bounds(draw_rect);
            self.cover_last_opacity = opacity;
        }
        animating
    }

    /// 更新固定居中悬停控制条：120ms 弹出延迟、220ms 离开宽限、140ms/110ms 淡入淡出微移与命中表路由。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_hover_controls(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        force_hide: bool,
        trigger_hover: bool,
        pointer_on_cover: bool,
        anchor_rect: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        configured_buttons: &[QuickControlButton],
        caps: HoverCapabilities,
        target_dpi: u32,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) -> HoverUpdate {
        self.hover.sync_closed();
        let now = Instant::now();
        self.hover_motion.set_policy(hover_motion_policy());
        if !force_hide && rect_non_empty(anchor_rect) {
            self.hover_anchor = Some(anchor_rect);
        }
        let cursor_now = cursor_pos();
        let in_safe_zone = self.hover.visible
            && !pointer_on_cover
            && cursor_now.is_some_and(|cursor| self.is_pointer_in_corridor(cursor));

        // 淡出途中再次悬停媒体栏或安全走廊：立即无缝反向打开。
        if self.hover.visible
            && self.hover_motion.is_closing()
            && !force_hide
            && (trigger_hover || in_safe_zone)
        {
            self.hover_motion.open_at(now);
            self.hover_gate.reset();
        }

        let logical_visible = self.hover.visible && !self.hover_motion.is_closing();
        let (decision, gate_wants_tick) = self.hover_gate.step(
            logical_visible,
            force_hide,
            trigger_hover,
            in_safe_zone,
            now,
        );
        match decision {
            HoverGateDecision::StayHidden => {
                if force_hide {
                    self.finish_hide_hover();
                    return HoverUpdate::default();
                }
                if self.hover.visible && self.hover_motion.is_closing() {
                    return self.present_closing_hover(shared_gpu, now, fonts);
                }
                return HoverUpdate {
                    wants_tick: gate_wants_tick,
                    ..Default::default()
                };
            }
            HoverGateDecision::Hide => {
                if force_hide {
                    self.finish_hide_hover();
                    return HoverUpdate::default();
                }
                self.hover_hovered_action = None;
                self.hover_pressed_action = None;
                self.hover_wheel_accum = 0;
                self.hover_wheel_action = None;
                self.clear_hover_tooltip();
                self.hover_motion.close_at(now);
                return self.present_closing_hover(shared_gpu, now, fonts);
            }
            HoverGateDecision::Show | HoverGateDecision::KeepVisible => {
                if self.hover_motion.is_hidden() || self.hover_motion.is_closing() {
                    self.hover_motion.open_at(now);
                }
            }
        }

        let raw_anchor = if trigger_hover && rect_non_empty(anchor_rect) {
            anchor_rect
        } else {
            self.hover_anchor.unwrap_or(anchor_rect)
        };
        // 栏外控制条弹出后锁定当前屏幕锚点，避免打开期间随歌词微变漂移。
        let effective_anchor = resolve_locked_hover_anchor(
            &mut self.hover_locked_anchor,
            &mut self.hover_locked_edge,
            raw_anchor,
            edge,
        );
        if !self
            .hover
            .ensure_ready(shared_gpu, w!("AFD Hover Controls"), false)
        {
            return HoverUpdate::default();
        }

        let (motion_opacity, motion_animating) = self.hover_motion.step(now);
        let dpi = resolve_target_dpi(self.hover.dpi(), target_dpi);
        let scale = dpi as f32 / 96.0;
        let actions = hover_actions_from_config(configured_buttons, caps.show_queue);
        let disabled_slots = disabled_slots(caps);

        let (
            pointer_dip,
            pressed_action,
            clicked_action,
            wheel_events,
            paint_requested,
            existing_hit_map,
        ) = if let Some(events) = &self.hover.events {
            let mut ev = events.borrow_mut();
            ev.active_dpi = dpi;
            ev.disabled_slots = disabled_slots;
            let clicked = ev.clicked_action.take();
            let wheels = std::mem::take(&mut ev.wheel_events);
            let paint = std::mem::take(&mut ev.paint);
            (
                ev.pointer_dip,
                ev.pressed_action,
                clicked,
                wheels,
                paint,
                ev.hit_map.clone(),
            )
        } else {
            (None, None, None, Vec::new(), false, HitMap::default())
        };

        let hovered_action =
            pointer_dip.and_then(
                |pt| match existing_hit_map.dispatch(PointerInput::Move(pt)) {
                    Some(HitEvent::Hover { id, .. }) => Some(id),
                    _ => None,
                },
            );
        let input_changed = hovered_action != self.hover_hovered_action
            || pressed_action != self.hover_pressed_action;
        self.hover_hovered_action = hovered_action;
        self.hover_pressed_action = pressed_action;

        let motion_changed =
            motion_animating || (self.hover_last_opacity - motion_opacity).abs() > 1e-4;
        let content_changed = !self.hover.visible
            || self.hover_sig.as_ref().is_none_or(|sig| {
                sig.dpi != dpi
                    || sig.edge != edge
                    || sig.actions != actions
                    || sig.caps != caps
                    || sig.skin != *skin
            });
        let needs_paint = content_changed || input_changed || paint_requested || motion_changed;

        let (popup_size_dip, paint_scene) = if needs_paint {
            let icons = rasterize_hover_icon_pairs_cached(shared_gpu, dpi, &actions, caps, skin);
            let scene = build_hover_bar_scene(
                [0.0, 0.0],
                edge,
                &actions,
                caps,
                hovered_action,
                pressed_action,
                &icons,
                skin,
                fonts,
            );
            let size = scene.size();
            (size, Some(scene))
        } else {
            let size = self
                .hover_sig
                .as_ref()
                .map_or([1.0, 1.0], |sig| sig.size_dip);
            (size, None)
        };

        let popup_w_px = (popup_size_dip[0] * scale).round().max(1.0) as i32;
        let popup_h_px = (popup_size_dip[1] * scale).round().max(1.0) as i32;
        let gap_px = (skin.spacing.sm_dip.max(6.0) * scale).round() as i32;
        let base_rect = compute_anchored_rect(
            effective_anchor,
            popup_w_px,
            popup_h_px,
            gap_px,
            work_area,
            edge,
        );
        let offset_px = self.hover_motion.slide_offset_px(scale);
        let (dx, dy) = slide_offset_for_edge(edge, offset_px);
        let draw_rect = offset_rect(base_rect, dx, dy);

        let size_changed = self.hover_sig.as_ref().is_none_or(|sig| {
            (sig.rect.right - sig.rect.left) != (draw_rect.right - draw_rect.left)
                || (sig.rect.bottom - sig.rect.top) != (draw_rect.bottom - draw_rect.top)
        });
        let position_changed = self
            .hover_sig
            .as_ref()
            .is_none_or(|sig| sig.rect.left != draw_rect.left || sig.rect.top != draw_rect.top);

        let active_hit_map = if let Some(scene) = &paint_scene {
            scene.hit_map().clone()
        } else {
            existing_hit_map
        };
        if let Some(events) = &self.hover.events
            && paint_scene.is_some()
        {
            events.borrow_mut().hit_map = active_hit_map.clone();
        }

        if size_changed || content_changed {
            self.hover.place(shared_gpu, draw_rect);
        } else if position_changed {
            self.hover.move_only(draw_rect);
            if let Some(sig) = self.hover_sig.as_mut() {
                sig.rect = draw_rect;
            }
        }

        let mut retry_present = false;
        if let Some(scene) = paint_scene
            && let Some(surface) = &mut self.hover.gpu
        {
            let mut frame = Frame::new(dpi, Duration::ZERO);
            let bounds = DipRect::new(0.0, 0.0, popup_size_dip[0], popup_size_dip[1]);
            draw_with_opacity(&mut frame, bounds, motion_opacity, |f| {
                scene.paint(f, skin);
            });
            match shared_gpu.present(surface, &frame, fonts) {
                Ok(PresentOutcome::Presented) => {
                    self.hover.show_no_activate();
                    self.hover_base_rect = base_rect;
                    self.hover_last_opacity = motion_opacity;
                    self.hover_sig = Some(HoverSignature {
                        rect: draw_rect,
                        size_dip: popup_size_dip,
                        dpi,
                        edge,
                        actions: actions.clone(),
                        caps,
                        skin: skin.clone(),
                    });
                }
                Ok(PresentOutcome::RetryLater | PresentOutcome::Occluded) => {
                    self.hover_sig = None;
                    retry_present = true;
                }
                Err(_) => {}
            }
        }

        let action_anchor = |action: HoverAction| -> Option<RECT> {
            let btn_dip = active_hit_map.rect_of(&action)?;
            Some(button_screen_anchor(base_rect, btn_dip, scale, edge))
        };

        let mut events = Vec::new();
        if let Some(action) = clicked_action
            && !caps.is_disabled(action)
            && let Some(anchor) = action_anchor(action)
        {
            events.push(HoverEvent::Click { action, anchor });
        }
        if !wheel_events.is_empty() {
            let layout_rects: Vec<DipRect> = actions
                .iter()
                .map(|action| {
                    active_hit_map
                        .rect_of(action)
                        .unwrap_or_else(|| DipRect::new(0.0, 0.0, 0.0, 0.0))
                })
                .collect();
            let controls = hover_action_controls(
                &actions,
                caps,
                &layout_rects,
                String::new(),
                String::new(),
                String::new(),
            );
            for (pos_dip, delta) in wheel_events {
                let WheelRoute::Control(action) = route_wheel(&controls, pos_dip) else {
                    continue;
                };
                if self.hover_wheel_action != Some(action) {
                    self.hover_wheel_action = Some(action);
                    self.hover_wheel_accum = 0;
                }
                self.hover_wheel_accum += i32::from(delta);
                let steps = self.hover_wheel_accum / WHEEL_NOTCH;
                self.hover_wheel_accum %= WHEEL_NOTCH;
                if steps != 0
                    && let Some(anchor) = action_anchor(action)
                {
                    events.push(HoverEvent::Wheel {
                        action,
                        steps,
                        anchor,
                    });
                }
            }
        }

        let hovered_button =
            hovered_action.and_then(|action| Some((action, action_anchor(action)?)));

        HoverUpdate {
            events,
            hovered_button,
            visible: self.hover.visible,
            wants_tick: gate_wants_tick || retry_present || motion_animating,
        }
    }

    /// 更新封面大图预览卡（`WS_EX_TRANSPARENT` 鼠标穿透；带 140ms/110ms 开合微移与淡入淡出）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_cover_preview(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        mode: CoverHoverMode,
        show: bool,
        cover_anchor: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        target_dpi: u32,
        cover: Option<&DecodedCover>,
        title: &str,
        artist: &str,
        album: &str,
        overlay_opacity: f32,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) {
        let effective = effective_cover_hover_mode(mode);
        if effective != CoverHoverMode::Preview {
            self.cover_motion.reset_hidden();
            self.cover.destroy();
            self.cover_cache = None;
            self.cover_sig = None;
            self.cover_base_rect = RECT::default();
            self.cover_last_opacity = 0.0;
            return;
        }
        let now = Instant::now();
        self.cover_motion.set_policy(hover_motion_policy());
        if !show {
            self.hide_cover_preview(mode);
            let _ = self.tick_cover_preview(shared_gpu, fonts);
            return;
        }
        if !self
            .cover
            .ensure_ready(shared_gpu, PASSIVE_OVERLAY_OPTIONS, w!("AFD Cover Preview"))
        {
            return;
        }

        let ev = drain_passive_overlay_events(&mut self.cover, &mut self.event_buf);
        if ev.settings_changed {
            self.system_appearance_changed = true;
        }
        if ev.closed {
            self.cover.hide();
            self.cover_motion.reset_hidden();
            self.cover_cache = None;
            self.cover_sig = None;
            self.cover_last_opacity = 0.0;
            if !self.cover.ensure_ready(
                shared_gpu,
                PASSIVE_OVERLAY_OPTIONS,
                w!("AFD Cover Preview"),
            ) {
                return;
            }
        }

        if self.cover_motion.is_hidden() || self.cover_motion.is_closing() {
            self.cover_motion.open_at(now);
        }
        let (motion_opacity, motion_animating) = self.cover_motion.step(now);

        let dpi = resolve_target_dpi(
            ev.dpi_changed.unwrap_or_else(|| self.cover.dpi()),
            target_dpi,
        );
        let scale = dpi as f32 / 96.0;
        let overlay_opacity = clamp_overlay_opacity(overlay_opacity);
        let (width_dip, height_dip) =
            preview_card_size_dip(cover.map(|c| c.size), title, artist, album, skin);

        let popup_w_px = (width_dip * scale).round().max(1.0) as i32;
        let popup_h_px = (height_dip * scale).round().max(1.0) as i32;
        let gap_px = (skin.spacing.sm_dip.max(6.0) * scale).round() as i32;
        let base_rect = compute_anchored_rect(
            cover_anchor,
            popup_w_px,
            popup_h_px,
            gap_px,
            work_area,
            edge,
        );
        let offset_px = self.cover_motion.slide_offset_px(scale);
        let (dx, dy) = slide_offset_for_edge(edge, offset_px);
        let draw_rect = offset_rect(base_rect, dx, dy);

        let motion_changed =
            motion_animating || (self.cover_last_opacity - motion_opacity).abs() > 1e-4;
        let unchanged = self.cover.is_visible()
            && !ev.force_redraw
            && !motion_changed
            && self.cover_sig.as_ref().is_some_and(|sig| {
                sig.matches_content(
                    effective,
                    base_rect,
                    dpi,
                    overlay_opacity,
                    skin,
                    cover,
                    title,
                    artist,
                    album,
                )
            });
        if unchanged {
            return;
        }

        let backdrop_active = self
            .cover
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        self.cover
            .prepare_surface(shared_gpu, popup_w_px, popup_h_px, dpi);
        self.sync_cover_cache(shared_gpu, cover);

        let card_size_dip = [popup_w_px as f32 / scale, popup_h_px as f32 / scale];
        let placeholder_icon = if self.cover_cache.is_none() {
            let cover_side = PREVIEW_ART_SIDE_DIP.min(card_size_dip[0] - 28.0).max(64.0);
            let px = (cover_side * 0.48 * scale).round().clamp(16.0, 96.0) as u32;
            shared_gpu.rasterize_icon(
                skin.icon_pack,
                IconId::MusicNote,
                px,
                skin.colors.muted_foreground,
            )
        } else {
            None
        };

        let bounds = DipRect::new(0.0, 0.0, card_size_dip[0], card_size_dip[1]);
        let mut frame = Frame::new(dpi, Duration::ZERO);
        draw_with_opacity(&mut frame, bounds, motion_opacity, |f| {
            draw_cover_preview_card(
                f,
                bounds,
                self.cover_cache
                    .as_ref()
                    .map(|entry| (&entry.image, entry.cover.size)),
                placeholder_icon.as_ref(),
                title,
                artist,
                album,
                overlay_opacity,
                skin,
                backdrop_active,
            );
        });
        match self.cover.present(shared_gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.cover.apply_bounds(draw_rect);
                self.cover.show_no_activate();
                self.cover_base_rect = base_rect;
                self.cover_last_edge = edge;
                self.cover_last_opacity = motion_opacity;
                self.cover_sig = Some(CoverSignature {
                    mode: effective,
                    rect: base_rect,
                    dpi,
                    overlay_opacity,
                    skin: skin.clone(),
                    cover: cover.cloned(),
                    title: title.to_owned(),
                    artist: artist.to_owned(),
                    album: album.to_owned(),
                });
            }
            Ok(PresentOutcome::RetryLater | PresentOutcome::Occluded) => {
                self.cover_sig = None;
            }
            Err(_) => {}
        }
    }

    #[allow(dead_code)]
    fn finish_hide_cover_zoom(&mut self) {
        if self.cover_zoom.visible {
            self.cover_zoom.hide();
        }
        self.cover_zoom_cache = None;
        self.cover_zoom_sig = None;
        self.cover_zoom_t = 0.0;
        self.cover_zoom_target = 0.0;
        self.cover_zoom_last_base = RECT::default();
        self.cover_zoom_last_at = None;
    }

    #[allow(dead_code)]
    fn step_cover_zoom_t(&mut self, now: Instant) -> bool {
        if hover_motion_policy() == MotionPolicy::Reduced {
            self.cover_zoom_t = self.cover_zoom_target;
            self.cover_zoom_last_at = None;
            return false;
        }
        let prev_at = self.cover_zoom_last_at.replace(now);
        let dt = prev_at
            .map_or(0.0, |prev| {
                now.saturating_duration_since(prev).as_secs_f32()
            })
            .clamp(0.0, 0.1);
        if (self.cover_zoom_t - self.cover_zoom_target).abs() <= 0.001 {
            self.cover_zoom_t = self.cover_zoom_target;
            self.cover_zoom_last_at = None;
            return false;
        }
        if self.cover_zoom_target > self.cover_zoom_t {
            let step = dt / COVER_ZOOM_OPEN_DURATION.as_secs_f32();
            self.cover_zoom_t = (self.cover_zoom_t + step).min(self.cover_zoom_target);
        } else {
            let step = dt / COVER_ZOOM_CLOSE_DURATION.as_secs_f32();
            self.cover_zoom_t = (self.cover_zoom_t - step).max(self.cover_zoom_target);
        }
        if (self.cover_zoom_t - self.cover_zoom_target).abs() <= 0.001 {
            self.cover_zoom_t = self.cover_zoom_target;
            self.cover_zoom_last_at = None;
            false
        } else {
            true
        }
    }

    #[allow(clippy::too_many_arguments, dead_code)]
    fn render_cover_zoom(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        window_rect: RECT,
        cover_anchor: RECT,
        dpi: u32,
        edge: TaskbarEdge,
        cover: Option<&DecodedCover>,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) -> bool {
        let scale = dpi.max(96) as f32 / 96.0;
        self.cover_zoom.place(shared_gpu, window_rect);
        self.sync_cover_zoom_cache(shared_gpu, cover);

        let base_rect = DipRect::new(
            (cover_anchor.left - window_rect.left) as f32 / scale,
            (cover_anchor.top - window_rect.top) as f32 / scale,
            (cover_anchor.right - cover_anchor.left).max(1) as f32 / scale,
            (cover_anchor.bottom - cover_anchor.top).max(1) as f32 / scale,
        );
        let cover_size = self
            .cover_zoom_cache
            .as_ref()
            .map_or([0, 0], |entry| entry.cover.size);
        let placeholder_icon = if self.cover_zoom_cache.is_none() {
            let short_dip =
                (base_rect.w.min(base_rect.h) * (1.0 + COVER_ZOOM_SCALE_DELTA)).max(1.0);
            let px = (short_dip * 0.48 * scale).round().clamp(16.0, 96.0) as u32;
            shared_gpu.rasterize_icon(
                skin.icon_pack,
                IconId::MusicNote,
                px,
                skin.colors.muted_foreground,
            )
        } else {
            None
        };

        let Some(surface) = &mut self.cover_zoom.gpu else {
            return false;
        };
        let mut frame = Frame::new(dpi, Duration::ZERO);
        draw_cover_zoom_popout(
            &mut frame,
            base_rect,
            self.cover_zoom_cache.as_ref().map(|entry| &entry.image),
            placeholder_icon.as_ref(),
            cover_size,
            self.cover_zoom_t,
            edge,
            skin,
        );
        match shared_gpu.present(surface, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.cover_zoom.show_no_activate();
                true
            }
            Ok(PresentOutcome::RetryLater | PresentOutcome::Occluded) => {
                self.cover_zoom_sig = None;
                false
            }
            Err(_) => false,
        }
    }

    /// 平滑收回封面原地弹出放大浮窗（减弱动效模式直接隐藏）。
    #[allow(dead_code)]
    pub(super) fn hide_cover_zoom(&mut self) {
        self.cover_zoom.sync_closed();
        if !self.cover_zoom.visible || self.cover_zoom_t <= 0.001 {
            self.finish_hide_cover_zoom();
            return;
        }
        if hover_motion_policy() == MotionPolicy::Reduced {
            self.finish_hide_cover_zoom();
            return;
        }
        if self.cover_zoom_target > 0.0 {
            self.cover_zoom_target = 0.0;
            if self.cover_zoom_last_at.is_none() {
                self.cover_zoom_last_at = Some(Instant::now());
            }
        }
    }

    /// 推进封面原地弹出放大浮窗的展开/收回动画；归零后立即 `hide()` 并停帧。
    #[allow(dead_code)]
    pub(super) fn tick_cover_zoom(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        fonts: &mut FontSystem,
    ) -> bool {
        self.cover_zoom.sync_closed();
        if !self.cover_zoom.visible {
            self.finish_hide_cover_zoom();
            return false;
        }
        if !self.cover_zoom_is_animating() {
            if self.cover_zoom_target <= 0.001 && self.cover_zoom_t <= 0.001 {
                self.finish_hide_cover_zoom();
            }
            return false;
        }
        let now = Instant::now();
        let animating = self.step_cover_zoom_t(now);
        if self.cover_zoom_target <= 0.001 && self.cover_zoom_t <= 0.001 {
            self.finish_hide_cover_zoom();
            return false;
        }
        let Some(sig) = self.cover_zoom_sig.as_ref() else {
            self.finish_hide_cover_zoom();
            return false;
        };
        if (sig.last_t - self.cover_zoom_t).abs() <= 1e-4 {
            return animating;
        }
        let window_rect = sig.window_rect;
        let cover_anchor = self.cover_zoom_last_base;
        let edge = self.cover_zoom_last_edge;
        let dpi = sig.dpi.max(96);
        let cover = sig.cover.clone();
        let skin = sig.skin.clone();
        if self.render_cover_zoom(
            shared_gpu,
            window_rect,
            cover_anchor,
            dpi,
            edge,
            cover.as_ref(),
            &skin,
            fonts,
        ) && let Some(sig) = self.cover_zoom_sig.as_mut()
        {
            sig.last_t = self.cover_zoom_t;
        }
        animating
    }

    /// 更新封面原地整框弹性弹出放大浮窗（`WS_EX_TRANSPARENT` 鼠标穿透、无系统边框纯透明）。
    #[allow(clippy::too_many_arguments, dead_code)]
    pub(super) fn update_cover_zoom(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        show: bool,
        cover_anchor: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        target_dpi: u32,
        cover: Option<&DecodedCover>,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) {
        self.cover_zoom.sync_closed();
        if !show || !rect_non_empty(cover_anchor) {
            if !rect_non_empty(cover_anchor) {
                self.finish_hide_cover_zoom();
            } else {
                self.hide_cover_zoom();
                let _ = self.tick_cover_zoom(shared_gpu, fonts);
            }
            return;
        }

        if !self
            .cover_zoom
            .ensure_ready(shared_gpu, w!("AFD Cover Zoom"), true)
        {
            return;
        }

        let now = Instant::now();
        if self.cover_zoom_target < 1.0 {
            self.cover_zoom_target = 1.0;
            if self.cover_zoom_last_at.is_none() {
                self.cover_zoom_last_at = Some(now);
            }
        }
        let animating = self.step_cover_zoom_t(now);

        let dpi = resolve_target_dpi(self.cover_zoom.dpi(), target_dpi);
        let scale = dpi as f32 / 96.0;
        let paint_requested = if let Some(events) = &self.cover_zoom.events {
            let mut ev = events.borrow_mut();
            ev.active_dpi = dpi;
            std::mem::take(&mut ev.paint)
        } else {
            false
        };

        let cx = cover_anchor
            .left
            .saturating_add(cover_anchor.right.saturating_sub(cover_anchor.left) / 2);
        let cy = cover_anchor
            .top
            .saturating_add(cover_anchor.bottom.saturating_sub(cover_anchor.top) / 2);
        let (mon_rect, _, _) =
            super::overlays::surface::monitor_work_area_and_dpi(POINT { x: cx, y: cy });
        let window_rect =
            if rect_non_empty(mon_rect) && rects_intersect_win32(mon_rect, cover_anchor) {
                compute_cover_zoom_rect(cover_anchor, mon_rect, None, scale)
            } else {
                compute_cover_zoom_rect(cover_anchor, work_area, Some(edge), scale)
            };

        let t_changed = animating
            || self
                .cover_zoom_sig
                .as_ref()
                .is_none_or(|sig| (sig.last_t - self.cover_zoom_t).abs() > 1e-4);
        let unchanged = self.cover_zoom.visible
            && !paint_requested
            && !t_changed
            && self.cover_zoom_last_edge == edge
            && rect_equal(self.cover_zoom_last_base, cover_anchor)
            && self
                .cover_zoom_sig
                .as_ref()
                .is_some_and(|sig| sig.matches_content(window_rect, dpi, skin, cover));
        if unchanged {
            return;
        }

        if self.render_cover_zoom(
            shared_gpu,
            window_rect,
            cover_anchor,
            dpi,
            edge,
            cover,
            skin,
            fonts,
        ) {
            self.cover_zoom_last_edge = edge;
            self.cover_zoom_last_base = cover_anchor;
            self.cover_zoom_sig = Some(CoverZoomSignature {
                window_rect,
                dpi,
                cover: cover.cloned(),
                skin: skin.clone(),
                last_t: self.cover_zoom_t,
            });
        }
    }

    /// 立即显示或原地刷新悬停按钮 ToolTip（不闪关；不覆盖同按钮上的临时预览/结果气泡）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_hover_tooltip(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        action: HoverAction,
        text: impl Into<String>,
        secondary: Option<&str>,
        anchor_rect: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        same_button_as_prev: bool,
        target_dpi: u32,
        overlay_opacity: f32,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) {
        let text = text.into();
        if text.trim().is_empty() {
            self.clear_hover_tooltip();
            return;
        }
        if same_button_as_prev
            && self.tooltip.is_visible()
            && let Some(state) = &self.tooltip_state
            && let TooltipOwner::Transient { deadline } = state.owner
            && Instant::now() < deadline
        {
            return;
        }
        let secondary = secondary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        self.show_tooltip_inner(
            shared_gpu,
            TooltipOwner::HoverButton(action),
            text,
            secondary,
            anchor_rect,
            work_area,
            edge,
            target_dpi,
            overlay_opacity,
            skin,
            fonts,
        );
    }

    fn begin_close_tooltip(&mut self) {
        if !self.tooltip.is_visible() {
            self.tooltip_state = None;
            self.tooltip_motion.reset_hidden();
            self.tooltip_last_opacity = 0.0;
            return;
        }
        self.tooltip_motion.set_policy(hover_motion_policy());
        self.tooltip_motion.close_at(Instant::now());
        if self.tooltip_motion.is_hidden() {
            self.tooltip_state = None;
            self.tooltip_base_rect = RECT::default();
            self.tooltip_last_opacity = 0.0;
            self.tooltip.hide();
        }
    }

    /// 若当前气泡归悬停按钮持有则启动柔和关闭；临时预览/结果气泡保留至到期。
    pub(super) fn clear_hover_tooltip(&mut self) {
        if let Some(state) = &self.tooltip_state
            && matches!(state.owner, TooltipOwner::HoverButton(_))
        {
            self.begin_close_tooltip();
        }
    }

    /// 立即显示或原地刷新通用控件（任务栏常驻/内联按钮、桌面卡片按钮等）双行 GPU ToolTip，
    /// 不覆盖尚未到期的临时滚轮/结果气泡。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_control_tooltip(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        control_id: u64,
        primary: impl Into<String>,
        secondary: Option<&str>,
        anchor_rect: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        target_dpi: u32,
        overlay_opacity: f32,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) {
        let primary = primary.into();
        if primary.trim().is_empty() {
            self.clear_control_tooltip();
            return;
        }
        if self.tooltip.is_visible()
            && let Some(state) = &self.tooltip_state
            && let TooltipOwner::Transient { deadline } = state.owner
            && Instant::now() < deadline
        {
            return;
        }
        let secondary = secondary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        self.show_tooltip_inner(
            shared_gpu,
            TooltipOwner::Control(control_id),
            primary,
            secondary,
            anchor_rect,
            work_area,
            edge,
            target_dpi,
            overlay_opacity,
            skin,
            fonts,
        );
    }

    /// 若当前气泡归通用控件持有则启动柔和关闭；临时滚轮/结果气泡保留至到期。
    pub(super) fn clear_control_tooltip(&mut self) {
        if let Some(state) = &self.tooltip_state
            && matches!(state.owner, TooltipOwner::Control(_))
        {
            self.begin_close_tooltip();
        }
    }

    /// 立即显示或原地刷新快捷启动小音符双行 ToolTip（相同内容与位置时原地保持不闪关）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_quick_launch_tooltip(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        primary: impl Into<String>,
        secondary: impl Into<String>,
        anchor_rect: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        target_dpi: u32,
        overlay_opacity: f32,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) {
        let primary = primary.into();
        if primary.trim().is_empty() {
            self.clear_quick_launch_tooltip();
            return;
        }
        let secondary_raw = secondary.into();
        let trimmed_sub = secondary_raw.trim();
        let secondary = (!trimmed_sub.is_empty()).then(|| trimmed_sub.to_owned());
        self.show_tooltip_inner(
            shared_gpu,
            TooltipOwner::QuickLaunch,
            primary,
            secondary,
            anchor_rect,
            work_area,
            edge,
            target_dpi,
            overlay_opacity,
            skin,
            fonts,
        );
    }

    /// 若当前气泡归快捷启动小音符持有则启动柔和关闭。
    pub(super) fn clear_quick_launch_tooltip(&mut self) {
        if let Some(state) = &self.tooltip_state
            && matches!(state.owner, TooltipOwner::QuickLaunch)
        {
            self.begin_close_tooltip();
        }
    }

    /// 立即显示鼠标穿透反馈 ToolTip（原地刷新不闪关），并在 `duration` 后自动隐藏。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_tooltip_with_duration(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        text: impl Into<String>,
        anchor_rect: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        duration: Duration,
        target_dpi: u32,
        overlay_opacity: f32,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) {
        let text = text.into();
        if text.trim().is_empty() {
            self.begin_close_tooltip();
            return;
        }
        let deadline = Instant::now()
            + if duration.is_zero() {
                TOOLTIP_DURATION
            } else {
                duration
            };
        self.show_tooltip_inner(
            shared_gpu,
            TooltipOwner::Transient { deadline },
            text,
            None,
            anchor_rect,
            work_area,
            edge,
            target_dpi,
            overlay_opacity,
            skin,
            fonts,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn show_tooltip_inner(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        owner: TooltipOwner,
        primary: String,
        secondary: Option<String>,
        anchor_rect: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        target_dpi: u32,
        overlay_opacity: f32,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) {
        let ev = drain_passive_overlay_events(&mut self.tooltip, &mut self.event_buf);
        if ev.settings_changed {
            self.system_appearance_changed = true;
        }
        if ev.closed {
            self.tooltip.hide();
            self.tooltip_state = None;
            self.tooltip_motion.reset_hidden();
            self.tooltip_last_opacity = 0.0;
        }
        let now = Instant::now();
        self.tooltip_motion.set_policy(hover_motion_policy());
        if self.tooltip_motion.is_hidden() || self.tooltip_motion.is_closing() {
            self.tooltip_motion.open_at(now);
        }
        let (motion_opacity, motion_animating) = self.tooltip_motion.step(now);
        let motion_changed =
            motion_animating || (self.tooltip_last_opacity - motion_opacity).abs() > 1e-4;
        let overlay_opacity = clamp_overlay_opacity(overlay_opacity);
        let requested_dpi = (target_dpi > 0).then(|| target_dpi.max(96));
        if self.tooltip.is_visible()
            && !ev.force_redraw
            && !motion_changed
            && let Some(state) = &mut self.tooltip_state
            && state.text == primary
            && state.secondary == secondary
            && rect_equal(state.anchor, anchor_rect)
            && rect_equal(state.work_area, work_area)
            && state.edge == edge
            && (state.overlay_opacity - overlay_opacity).abs() <= f32::EPSILON
            && state.last_skin == *skin
            && requested_dpi.is_none_or(|d| state.last_dpi == d)
        {
            state.owner = owner;
            return;
        }
        if !self
            .tooltip
            .ensure_ready(shared_gpu, PASSIVE_OVERLAY_OPTIONS, w!("AFD Tooltip"))
        {
            return;
        }
        let effective_target_dpi = if target_dpi > 0 {
            target_dpi
        } else {
            ev.dpi_changed.unwrap_or(0)
        };
        let tip_scale = resolve_target_dpi(self.tooltip.dpi(), effective_target_dpi) as f32 / 96.0;
        let tip_slide_px = self.tooltip_motion.slide_offset_px(tip_scale);
        let Some((dpi, base_rect)) = render_tooltip(
            shared_gpu,
            &mut self.tooltip,
            &primary,
            secondary.as_deref(),
            anchor_rect,
            work_area,
            edge,
            effective_target_dpi,
            overlay_opacity,
            motion_opacity,
            tip_slide_px,
            skin,
            fonts,
        ) else {
            return;
        };
        self.tooltip_base_rect = base_rect;
        self.tooltip_last_opacity = motion_opacity;
        self.tooltip_state = Some(TooltipState {
            owner,
            text: primary,
            secondary,
            anchor: anchor_rect,
            work_area,
            edge,
            overlay_opacity,
            last_skin: skin.clone(),
            last_dpi: dpi,
        });
    }

    /// 推进 ToolTip 自动隐藏计时与开合微动效；仍在显示或淡出动画中时返回 `true`。
    pub(super) fn tick_tooltip(
        &mut self,
        shared_gpu: &mut SharedGpuContext,
        overlay_opacity: f32,
        skin: &Skin,
        fonts: &mut FontSystem,
    ) -> bool {
        let ev = drain_passive_overlay_events(&mut self.tooltip, &mut self.event_buf);
        if ev.settings_changed {
            self.system_appearance_changed = true;
        }
        if ev.closed {
            self.tooltip.hide();
            self.tooltip_state = None;
            self.tooltip_motion.reset_hidden();
            self.tooltip_last_opacity = 0.0;
            return false;
        }
        if !self.tooltip.is_visible() {
            self.tooltip_state = None;
            self.tooltip_motion.reset_hidden();
            self.tooltip_last_opacity = 0.0;
            return false;
        }
        let Some(state) = self.tooltip_state.as_mut() else {
            self.tooltip.hide();
            self.tooltip_motion.reset_hidden();
            return false;
        };
        let now = Instant::now();
        self.tooltip_motion.set_policy(hover_motion_policy());
        if let TooltipOwner::Transient { deadline } = state.owner
            && now >= deadline
            && !self.tooltip_motion.is_closing()
        {
            self.tooltip_motion.close_at(now);
        }

        let (motion_opacity, motion_animating) = self.tooltip_motion.step(now);
        if self.tooltip_motion.is_hidden()
            || (self.tooltip_motion.is_closing() && motion_opacity <= 0.001)
        {
            self.tooltip_state = None;
            self.tooltip_base_rect = RECT::default();
            self.tooltip_last_opacity = 0.0;
            self.tooltip.hide();
            return false;
        }

        let overlay_opacity = clamp_overlay_opacity(overlay_opacity);
        let dpi_now = ev.dpi_changed.unwrap_or_else(|| self.tooltip.dpi());
        let opacity_changed = (state.overlay_opacity - overlay_opacity).abs() > f32::EPSILON;
        let motion_changed =
            motion_animating || (self.tooltip_last_opacity - motion_opacity).abs() > 1e-4;
        if state.last_skin != *skin
            || state.last_dpi != dpi_now
            || opacity_changed
            || ev.force_redraw
            || motion_changed
        {
            let text = state.text.clone();
            let secondary = state.secondary.clone();
            let anchor = state.anchor;
            let work_area = state.work_area;
            let edge = state.edge;
            let scale = resolve_target_dpi(self.tooltip.dpi(), dpi_now) as f32 / 96.0;
            let tip_slide_px = self.tooltip_motion.slide_offset_px(scale);
            if let Some((dpi, base_rect)) = render_tooltip(
                shared_gpu,
                &mut self.tooltip,
                &text,
                secondary.as_deref(),
                anchor,
                work_area,
                edge,
                dpi_now,
                overlay_opacity,
                motion_opacity,
                tip_slide_px,
                skin,
                fonts,
            ) && let Some(state) = self.tooltip_state.as_mut()
            {
                self.tooltip_base_rect = base_rect;
                self.tooltip_last_opacity = motion_opacity;
                state.overlay_opacity = overlay_opacity;
                state.last_skin = skin.clone();
                state.last_dpi = dpi;
            }
        }
        self.tooltip.is_visible()
    }
}

/// 解析并锁定栏外控制条屏幕锚点：一旦在当前停靠边锁定，打开期间不再随歌词微变漂移。
fn resolve_locked_hover_anchor(
    locked_anchor: &mut Option<RECT>,
    locked_edge: &mut Option<TaskbarEdge>,
    candidate: RECT,
    edge: TaskbarEdge,
) -> RECT {
    if *locked_edge != Some(edge) || locked_anchor.is_none() {
        if rect_non_empty(candidate) {
            *locked_anchor = Some(candidate);
            *locked_edge = Some(edge);
        } else {
            *locked_anchor = None;
            *locked_edge = Some(edge);
        }
    }
    locked_anchor.unwrap_or(candidate)
}

/// 按用户配置与队列能力构建悬停控制条动作列表（为空时回退默认 7 键，保持配置顺序去重）。
pub(super) fn hover_actions_from_config(
    configured: &[QuickControlButton],
    show_queue: bool,
) -> Vec<HoverAction> {
    let default_all;
    let source = if configured.is_empty() {
        default_all = QuickControlButton::default_list();
        default_all.as_slice()
    } else {
        configured
    };
    let mut actions = Vec::with_capacity(source.len().min(HOVER_ACTION_COUNT));
    for &btn in source {
        let action = HoverAction::from_quick_button(btn);
        if action == HoverAction::Queue && !show_queue {
            continue;
        }
        if !actions.contains(&action) {
            actions.push(action);
        }
    }
    if actions.is_empty() {
        actions.push(HoverAction::PlayPause);
    }
    actions
}

/// 返回按显示顺序排列的悬停控制条动作列表。
pub(super) fn hover_actions(show_queue: bool) -> Vec<HoverAction> {
    hover_actions_from_config(&QuickControlButton::ALL, show_queue)
}

/// 计算播放组与工具组之间的分隔线插入位置（若两组均非空，返回播放组最后一个按钮索引）。
fn hover_divider_after_index(actions: &[HoverAction]) -> Option<usize> {
    let last_playback = actions.iter().rposition(|a| a.is_playback())?;
    let has_other_after = actions[last_playback + 1..]
        .iter()
        .any(|a| !a.is_playback());
    has_other_after.then_some(last_playback)
}

fn disabled_slots(caps: HoverCapabilities) -> [bool; HOVER_ACTION_COUNT] {
    let mut slots = [false; HOVER_ACTION_COUNT];
    slots[HoverAction::Previous.slot_index()] = caps.is_disabled(HoverAction::Previous);
    slots[HoverAction::PlayPause.slot_index()] = caps.is_disabled(HoverAction::PlayPause);
    slots[HoverAction::Next.slot_index()] = caps.is_disabled(HoverAction::Next);
    slots
}

/// 为透明无底壳的栏外悬停控制条解析自适应对比度皮肤。
/// 依据背景采样明暗翻转前景墨色、保护光晕色、描边与低对比强调色，保留尺寸/排版/图标包/辉光 Token；
/// 高对比度模式原样透传。
pub(super) fn resolve_adaptive_hover_skin(
    base_skin: &Skin,
    sampled_is_light: Option<bool>,
) -> Skin {
    if base_skin.high_contrast {
        return base_skin.clone();
    }
    let is_light_bg = sampled_is_light.unwrap_or(!base_skin.is_dark);
    let mut skin = base_skin.clone();
    skin.is_dark = !is_light_bg;

    let palette_ref = if is_light_bg {
        Skin::builtin(BuiltinSkinId::LightMinimal)
    } else {
        Skin::builtin(BuiltinSkinId::DarkFrosted)
    };
    let same_polarity = base_skin.is_dark == skin.is_dark;
    skin.colors.foreground = if same_polarity {
        base_skin.colors.foreground
    } else {
        palette_ref.colors.foreground
    };
    skin.colors.muted_foreground = if same_polarity {
        base_skin.colors.muted_foreground
    } else {
        palette_ref.colors.muted_foreground
    };
    skin.colors.background = palette_ref.colors.background;
    skin.colors.border = palette_ref.colors.border;
    skin.colors.surface = palette_ref.colors.surface;
    skin.colors.popover = palette_ref.colors.popover;
    skin.colors.popover_foreground = palette_ref.colors.popover_foreground;
    skin.colors.muted = palette_ref.colors.muted;
    skin.colors.selection = palette_ref.colors.selection;

    let contrast_bg = if is_light_bg {
        palette_ref.colors.popover
    } else {
        palette_ref.colors.background
    };
    let contrast_bg_lum = af_skin::relative_luminance(contrast_bg);
    let resolved_accent = if af_skin::contrast_ratio(base_skin.colors.accent, contrast_bg)
        < MIN_ADAPTIVE_ACCENT_CONTRAST
    {
        skin.adaptive_indicator_color(
            base_skin.colors.accent,
            Some(contrast_bg_lum),
            MIN_ADAPTIVE_ACCENT_CONTRAST,
        )
    } else {
        base_skin.colors.accent
    };
    skin.colors.primary = resolved_accent;
    skin.colors.accent = resolved_accent;
    skin.colors.ring = resolved_accent;
    skin.colors.accent_foreground =
        if af_skin::contrast_ratio(base_skin.colors.accent_foreground, resolved_accent) >= 4.5 {
            base_skin.colors.accent_foreground
        } else {
            palette_ref.colors.accent_foreground
        };
    skin.colors.border_focused = with_alpha(resolved_accent, palette_ref.colors.border_focused[3]);
    skin.colors.selection = with_alpha(resolved_accent, palette_ref.colors.selection[3]);
    skin
}

/// 构建栏外悬停控制条的统一 `ActionControl` 元数据（强制双行提示与手势绑定）。
pub(super) fn hover_action_controls(
    actions: &[HoverAction],
    caps: HoverCapabilities,
    layout_rects: &[DipRect],
    audio_output_tip: String,
    audio_input_tip: String,
    audio_volume_tip: String,
) -> Vec<ActionControl<HoverAction>> {
    let mut out = Vec::with_capacity(actions.len());
    for (idx, &action) in actions.iter().enumerate() {
        let bounds = layout_rects
            .get(idx)
            .copied()
            .unwrap_or_else(|| DipRect::new(0.0, 0.0, 0.0, 0.0));
        let (tip, gestures) = match action {
            HoverAction::Previous => (
                HoverTip::new("上一首", "单击切换上一首"),
                GestureBinding::click_only(),
            ),
            HoverAction::PlayPause => (
                HoverTip::toggle(caps.playing, "暂停", "播放", "单击播放或暂停"),
                GestureBinding::click_only(),
            ),
            HoverAction::Next => (
                HoverTip::new("下一首", "单击切换下一首"),
                GestureBinding::click_only(),
            ),
            HoverAction::OutputDevice => (
                HoverTip::new(audio_output_tip.clone(), "滚轮切换 · 单击选择设备"),
                GestureBinding::click_and_wheel(),
            ),
            HoverAction::InputDevice => (
                HoverTip::new(audio_input_tip.clone(), "滚轮切换 · 单击选择设备"),
                GestureBinding::click_and_wheel(),
            ),
            HoverAction::AppVolume => (
                HoverTip::new(audio_volume_tip.clone(), "滚轮调节音量 · 单击调节音量"),
                GestureBinding::click_and_wheel(),
            ),
            HoverAction::Queue => (
                HoverTip::new("播放队列", "单击打开队列菜单"),
                GestureBinding::click_only(),
            ),
        };
        let control = ActionControl::new(
            action,
            bounds,
            action_icon_id(action, caps.playing),
            tip,
            gestures,
        )
        .active(caps.is_active(action))
        .disabled(caps.is_disabled(action));
        out.push(control);
    }
    out
}

/// 在悬停控制条真正显示前预测其屏幕目标矩形（物理像素），供 `bg_sampler` 提前采样背景亮度。
pub(super) fn predicted_hover_rect(
    anchor_rect: RECT,
    work_area: RECT,
    edge: TaskbarEdge,
    configured_buttons: &[QuickControlButton],
    show_queue: bool,
    target_dpi: u32,
    skin: &Skin,
) -> RECT {
    if !rect_non_empty(anchor_rect) || !rect_non_empty(work_area) {
        return RECT::default();
    }
    let scale = target_dpi.max(96) as f32 / 96.0;
    let actions = hover_actions_from_config(configured_buttons, show_queue);
    let layout = compute_hover_layout_for_actions(edge, &actions, skin);
    let popup_w_px = (layout.width_dip * scale).round().max(1.0) as i32;
    let popup_h_px = (layout.height_dip * scale).round().max(1.0) as i32;
    let gap_px = (skin.spacing.sm_dip.max(6.0) * scale).round() as i32;
    compute_anchored_rect(anchor_rect, popup_w_px, popup_h_px, gap_px, work_area, edge)
}

fn hover_icon_colors(skin: &Skin, active: bool, disabled: bool) -> (Color, Color, Color) {
    let fg = IconButton::icon_color(skin, false, active, disabled);
    let surface_cap = skin.colors.surface[3];
    let axial_base = surface_cap.min(ICON_HALO_AXIAL_ALPHA);
    let diag_base = surface_cap.min(ICON_HALO_DIAG_ALPHA);
    let (axial_alpha, diag_alpha) = if disabled {
        (axial_base / 2, diag_base / 2)
    } else {
        (axial_base, diag_base)
    };
    (
        fg,
        with_alpha(skin.colors.background, axial_alpha),
        with_alpha(skin.colors.background, diag_alpha),
    )
}

fn hover_icon_px(dpi: u32, skin: &Skin) -> u32 {
    let scale = dpi.max(96) as f32 / 96.0;
    (skin.controls.button_icon_dip() * scale).round().max(14.0) as u32
}

/// 使用 `SharedGpuContext` 缓存栅格化前景图标与软 8 向对比光晕图标组。
fn rasterize_hover_icon_pairs_cached(
    shared_gpu: &mut SharedGpuContext,
    dpi: u32,
    actions: &[HoverAction],
    caps: HoverCapabilities,
    skin: &Skin,
) -> Vec<HoverBarIconPair> {
    let icon_px = hover_icon_px(dpi, skin);
    let mut pairs = Vec::with_capacity(actions.len());
    for &action in actions {
        let active = caps.is_active(action);
        let disabled = caps.is_disabled(action);
        let (fg_color, axial_shadow_color, diag_shadow_color) =
            hover_icon_colors(skin, active, disabled);
        let (pack, id) = action_icon_key(action, caps.playing, skin);
        let fg = shared_gpu.rasterize_icon(pack, id, icon_px, fg_color);
        let shadow = (!skin.high_contrast)
            .then(|| shared_gpu.rasterize_icon(pack, id, icon_px, axial_shadow_color))
            .flatten();
        let shadow_diag = (!skin.high_contrast)
            .then(|| shared_gpu.rasterize_icon(pack, id, icon_px, diag_shadow_color))
            .flatten();
        pairs.push(HoverBarIconPair {
            fg,
            shadow,
            shadow_diag,
        });
    }
    pairs
}

/// 供离屏导出（`taskbar_export.rs`）直接栅格化悬停控制条前景图标与软 8 向对比光晕图标组。
pub(super) fn rasterize_hover_icon_pairs(
    renderer: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    dpi: u32,
    actions: &[HoverAction],
    caps: HoverCapabilities,
    skin: &Skin,
) -> Vec<HoverBarIconPair> {
    let icon_px = hover_icon_px(dpi, skin);
    let mut pairs = Vec::with_capacity(actions.len());
    for &action in actions {
        let active = caps.is_active(action);
        let disabled = caps.is_disabled(action);
        let (fg_color, axial_shadow_color, diag_shadow_color) =
            hover_icon_colors(skin, active, disabled);
        let svg = action_svg(action, caps.playing, skin);
        let fg = renderer
            .svg_tinted(device, queue, [icon_px, icon_px], svg.as_bytes(), fg_color)
            .ok();
        let shadow = (!skin.high_contrast)
            .then(|| {
                renderer
                    .svg_tinted(
                        device,
                        queue,
                        [icon_px, icon_px],
                        svg.as_bytes(),
                        axial_shadow_color,
                    )
                    .ok()
            })
            .flatten();
        let shadow_diag = (!skin.high_contrast)
            .then(|| {
                renderer
                    .svg_tinted(
                        device,
                        queue,
                        [icon_px, icon_px],
                        svg.as_bytes(),
                        diag_shadow_color,
                    )
                    .ok()
            })
            .flatten();
        pairs.push(HoverBarIconPair {
            fg,
            shadow,
            shadow_diag,
        });
    }
    pairs
}

/// 声明式构建固定居中透明无底壳悬停控制条（仅高对比度模式绘实色底板与描边，全按钮复用统一 6 态语义 Token，禁用 `primary` 高饱和蓝底）。
pub(super) fn build_hover_controls_element(
    edge: TaskbarEdge,
    actions: &[HoverAction],
    caps: HoverCapabilities,
    hovered: Option<HoverAction>,
    pressed: Option<HoverAction>,
    icons: &[HoverBarIconPair],
    skin: &Skin,
) -> Element<HoverAction> {
    let ctrl = &skin.controls;
    let icon_dip = ctrl.button_icon_dip();
    let vertical = edge.is_vertical();
    let divider_color = if skin.high_contrast {
        skin.colors.border
    } else {
        with_alpha(
            skin.colors.border,
            skin.colors.border[3].max(HOVER_DIVIDER_MIN_ALPHA),
        )
    };

    let mut root = if vertical {
        div().flex_col()
    } else {
        div().flex_row()
    }
    .items_center()
    .gap(ctrl.toolbar_gap_dip)
    .px(ctrl.toolbar_padding_x_dip)
    .py(ctrl.toolbar_padding_y_dip)
    .rounded(skin.radius.card_dip)
    .when(skin.high_contrast, |el| {
        el.bg(skin.colors.popover)
            .border(skin.radius.border_width_dip, skin.colors.border)
    });

    let divider_after = hover_divider_after_index(actions);
    for (idx, &action) in actions.iter().enumerate() {
        let disabled = caps.is_disabled(action);
        let is_active = !disabled && caps.is_active(action);
        let is_hovered = !disabled && hovered == Some(action);
        let is_pressed = !disabled && pressed == Some(action) && is_hovered;
        let state = if disabled {
            ControlState::Disabled
        } else if is_pressed {
            ControlState::Pressed
        } else if is_active {
            ControlState::Active
        } else if is_hovered {
            ControlState::Hover
        } else {
            ControlState::Rest
        };
        let style = skin.control_state_style(state);
        let pair = icons.get(idx).cloned().unwrap_or_default();

        let btn = div()
            .size(ctrl.toolbar_button_dip)
            .shrink_0()
            .items_center()
            .justify_center()
            .rounded(skin.radius.md_dip)
            .when_some(style.fill, |el, fill| el.bg(fill))
            .when_some(style.border, |el, border| {
                if style.border_width_dip > 0.0 {
                    el.border(style.border_width_dip, border)
                } else {
                    el
                }
            })
            .hit_id(action)
            .child(
                custom(ShadowIconDraw {
                    fg: pair.fg,
                    shadow: pair.shadow,
                    shadow_diag: pair.shadow_diag,
                    icon_dip,
                })
                .size(icon_dip)
                .shrink_0(),
            );
        root = root.child(btn);

        if divider_after == Some(idx) {
            let divider = if vertical {
                div()
                    .w(icon_dip)
                    .py(skin.spacing.xxs_dip)
                    .shrink_0()
                    .items_center()
                    .justify_center()
                    .child(
                        h_divider(skin)
                            .h(ctrl.toolbar_divider_dip)
                            .bg(divider_color),
                    )
            } else {
                div()
                    .h(icon_dip)
                    .px(skin.spacing.xxs_dip)
                    .shrink_0()
                    .items_center()
                    .justify_center()
                    .child(
                        v_divider(skin)
                            .w(ctrl.toolbar_divider_dip)
                            .bg(divider_color),
                    )
            };
            root = root.child(divider);
        }
    }

    root
}

/// 求解悬停控制条声明式场景（供宿主与离屏导出 `taskbar_export.rs` 共享）。
#[allow(clippy::too_many_arguments)]
pub(super) fn build_hover_bar_scene(
    origin: [f32; 2],
    edge: TaskbarEdge,
    actions: &[HoverAction],
    caps: HoverCapabilities,
    hovered: Option<HoverAction>,
    pressed: Option<HoverAction>,
    icons: &[HoverBarIconPair],
    skin: &Skin,
    fonts: &mut FontSystem,
) -> LayoutScene<HoverAction> {
    build_hover_controls_element(edge, actions, caps, hovered, pressed, icons, skin).layout(
        fonts,
        skin,
        LayoutBounds::auto().at(origin[0], origin[1]),
    )
}

/// 过渡期兼容结构（供 Wave 3 切换 `taskbar_export.rs` 至声明式 `build_hover_bar_scene`）。
pub(super) struct HoverLayout {
    pub(super) width_dip: f32,
    pub(super) height_dip: f32,
    pub(super) actions: Vec<HoverAction>,
    pub(super) buttons: Vec<DipRect>,
    pub(super) divider: DipRect,
}

/// 过渡期兼容布局计算（与 `build_hover_controls_element` 共用同一组 `skin.controls` Token）。
pub(super) fn compute_hover_layout(
    edge: TaskbarEdge,
    show_queue: bool,
    skin: &Skin,
) -> HoverLayout {
    let actions = hover_actions(show_queue);
    compute_hover_layout_for_actions(edge, &actions, skin)
}

pub(super) fn compute_hover_layout_for_actions(
    edge: TaskbarEdge,
    actions: &[HoverAction],
    skin: &Skin,
) -> HoverLayout {
    let actions = actions.to_vec();
    let count = actions.len();
    let divider_after = hover_divider_after_index(&actions);
    let ctrl = &skin.controls;
    let vertical = edge.is_vertical();
    let pad_main = if vertical {
        ctrl.toolbar_padding_y_dip
    } else {
        ctrl.toolbar_padding_x_dip
    };
    let pad_cross = if vertical {
        ctrl.toolbar_padding_x_dip
    } else {
        ctrl.toolbar_padding_y_dip
    };
    let gap = ctrl.toolbar_gap_dip;
    let btn = ctrl.toolbar_button_dip;
    let div_pad = skin.spacing.xxs_dip;
    let div_thick = ctrl.toolbar_divider_dip;
    let div_wrap = div_pad * 2.0 + div_thick;
    let div_len = ctrl.button_icon_dip().min(btn).max(1.0);
    let gaps_count = count.saturating_sub(1);
    let (extra_div, extra_gap) = if divider_after.is_some() {
        (div_wrap, 1)
    } else {
        (0.0, 0)
    };
    let total_main =
        pad_main * 2.0 + btn * count as f32 + extra_div + gap * (gaps_count + extra_gap) as f32;
    let total_cross = pad_cross * 2.0 + btn;

    let mut buttons = Vec::with_capacity(count);
    let mut cursor = pad_main;
    let mut divider = DipRect::new(0.0, 0.0, 0.0, 0.0);
    for idx in 0..count {
        buttons.push(if vertical {
            DipRect::new(pad_cross, cursor, btn, btn)
        } else {
            DipRect::new(cursor, pad_cross, btn, btn)
        });
        cursor += btn;
        if divider_after == Some(idx) {
            cursor += gap;
            let div_pos = cursor + div_pad;
            let div_cross = pad_cross + (btn - div_len) * 0.5;
            divider = if vertical {
                DipRect::new(div_cross, div_pos, div_len, div_thick)
            } else {
                DipRect::new(div_pos, div_cross, div_thick, div_len)
            };
            cursor += div_wrap + gap;
        } else if idx + 1 < count {
            cursor += gap;
        }
    }

    let (width_dip, height_dip) = if vertical {
        (total_cross, total_main)
    } else {
        (total_main, total_cross)
    };
    HoverLayout {
        width_dip,
        height_dip,
        actions,
        buttons,
        divider,
    }
}

/// 过渡期兼容图标栅格化（统一前景与风格，不再为 `PlayPause` 强制蓝底）。
pub(super) fn rasterize_hover_icons(
    renderer: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    dpi: u32,
    layout: &HoverLayout,
    caps: HoverCapabilities,
    skin: &Skin,
) -> Vec<Option<Image>> {
    let icon_px = hover_icon_px(dpi, skin);
    let mut icons = Vec::with_capacity(layout.actions.len());
    for &action in &layout.actions {
        let active = caps.is_active(action);
        let disabled = caps.is_disabled(action);
        let color = IconButton::icon_color(skin, false, active, disabled);
        let svg = action_svg(action, caps.playing, skin);
        let img = renderer
            .svg_tinted(device, queue, [icon_px, icon_px], svg.as_bytes(), color)
            .ok();
        icons.push(img);
    }
    icons
}

/// 过渡期兼容绘制函数（Wave 3 由 `taskbar_export.rs` 切换至 `build_hover_bar_scene`）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_hover_controls_into<'a>(
    frame: &mut Frame<'a>,
    origin: [f32; 2],
    layout: &HoverLayout,
    caps: HoverCapabilities,
    motions: &[ButtonMotion; HOVER_ACTION_COUNT],
    icons: &'a [Option<Image>],
    skin: &Skin,
    _backdrop_active: bool,
) {
    let [ox, oy] = origin;
    let icon_dip = skin.controls.button_icon_dip();
    if skin.high_contrast {
        let bounds = DipRect::new(ox, oy, layout.width_dip, layout.height_dip);
        frame.quad(
            bounds,
            skin.radius.card_dip,
            Paint::Solid(skin.colors.popover),
        );
        frame.quad(
            bounds,
            skin.radius.card_dip,
            Paint::Outline {
                color: skin.colors.border,
                width_dip: skin.radius.border_width_dip,
            },
        );
    }

    let divider_color = if skin.high_contrast {
        skin.colors.border
    } else {
        with_alpha(
            skin.colors.border,
            skin.colors.border[3].max(HOVER_DIVIDER_MIN_ALPHA),
        )
    };
    let div = DipRect::new(
        ox + layout.divider.x,
        oy + layout.divider.y,
        layout.divider.w,
        layout.divider.h,
    );
    frame.quad(div, 0.0, divider_color);

    for (idx, &action) in layout.actions.iter().enumerate() {
        let active = caps.is_active(action);
        let disabled = caps.is_disabled(action);
        let btn = layout.buttons[idx];
        let shifted = DipRect::new(ox + btn.x, oy + btn.y, btn.w, btn.h);
        IconButton::new(shifted)
            .icon(icons.get(idx).and_then(Option::as_ref), icon_dip)
            .corner_radius(skin.radius.md_dip)
            .primary(false)
            .active(active)
            .disabled(disabled)
            .motion(motions[action.slot_index()])
            .draw(frame, skin);
    }
}

/// 按真实图像宽高比计算 `FloatingHalo` 封面大图预览卡的自适应封面逻辑尺寸（统一复用 `af-widgets` 封面接口）。
pub(in crate::native) fn preview_art_size_dip(cover_size: Option<[u32; 2]>) -> (f32, f32) {
    let [w, h] = af_widgets::adaptive_cover_size(
        cover_size,
        PREVIEW_ART_MAX_WIDTH_DIP,
        PREVIEW_ART_MAX_HEIGHT_DIP,
        af_widgets::CoverAdaptivePolicy::PreviewHalo {
            base_side_dip: PREVIEW_ART_SIDE_DIP,
            min_side_dip: PREVIEW_ART_MIN_SIDE_DIP,
        },
    );
    (w, h)
}

/// 计算 `FloatingHalo` 封面大图预览卡逻辑尺寸（自适应真实封面宽高比 + 歌名/歌手/可选专辑名行），
/// 供实机浮窗与离屏验收共用。
pub(in crate::native) fn preview_card_size_dip(
    cover_size: Option<[u32; 2]>,
    title: &str,
    artist: &str,
    album: &str,
    skin: &Skin,
) -> (f32, f32) {
    let (art_w, art_h) = preview_art_size_dip(cover_size);
    let line_gap = skin.spacing.xxs_dip;
    let mut text_h = 0.0f32;
    let mut lines = 0u8;
    if !title.trim().is_empty() {
        text_h += (skin.typography.card_title_dip * 1.28).ceil();
        lines += 1;
    }
    if !artist.trim().is_empty() {
        if lines > 0 {
            text_h += line_gap;
        }
        text_h += (skin.typography.card_body_dip * 1.30).ceil();
        lines += 1;
    }
    if !album.trim().is_empty() {
        if lines > 0 {
            text_h += line_gap;
        }
        text_h += (skin.typography.caption_dip * 1.30).ceil();
        lines += 1;
    }
    let total_w = (art_w + PREVIEW_ART_PAD_X_DIP * 2.0).max(PREVIEW_WIDTH_DIP);
    let total_h = if lines > 0 {
        PREVIEW_TOP_PAD_DIP + art_h + skin.spacing.md_dip + text_h + PREVIEW_BOTTOM_PAD_DIP
    } else {
        PREVIEW_TOP_PAD_DIP + art_h + PREVIEW_BOTTOM_PAD_DIP
    };
    (total_w, total_h)
}

/// 将 `FloatingHalo`（弥散光晕悬浮封面）版式大图预览卡绘制到指定逻辑矩形
/// （圆角 `12 dip` 外壳、贴合真实画幅轮廓的弥散光晕、无底壳白灰留边自适应封面与居中克制排版），
/// 供实机悬浮预览与离屏验收导出复用同一套渲染实现。
#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn draw_cover_preview_card<'a>(
    frame: &mut Frame<'a>,
    bounds: DipRect,
    cover: Option<(&'a Image, [u32; 2])>,
    placeholder_icon: Option<&'a Image>,
    title: &'a str,
    artist: &'a str,
    album: &'a str,
    overlay_opacity: f32,
    skin: &'a Skin,
    backdrop_active: bool,
) {
    let card_radius = skin.radius.lg_dip.min(bounds.w.min(bounds.h) * 0.5);
    draw_overlay_surface_padded(
        frame,
        bounds,
        card_radius,
        0.0,
        skin,
        backdrop_active,
        overlay_opacity,
    );

    let (raw_art_w, raw_art_h) = preview_art_size_dip(cover.map(|(_, sz)| sz));
    let max_art_w = (bounds.w - PREVIEW_ART_PAD_X_DIP * 2.0).max(64.0);
    let fit_scale = (max_art_w / raw_art_w.max(1.0)).min(1.0);
    let art_w = (raw_art_w * fit_scale).round().max(64.0);
    let art_h = (raw_art_h * fit_scale).round().max(48.0);
    let art_x = (bounds.x + (bounds.w - art_w) * 0.5).round();
    let art_y = (bounds.y + PREVIEW_TOP_PAD_DIP).round();
    let art_rect = DipRect::new(art_x, art_y, art_w, art_h);
    let art_radius = PREVIEW_ART_RADIUS_DIP
        .min(skin.radius.lg_dip - 2.0)
        .max(skin.radius.md_dip);

    // 封面原色弥散光晕层：严格贴合真实画幅轮廓漫射并裁剪至外卡圆角蒙版内。
    if !skin.high_contrast
        && let Some((image, _)) = cover
    {
        let halo_w = art_w * PREVIEW_HALO_SCALE;
        let halo_h = art_h * PREVIEW_HALO_SCALE;
        let halo_rect = DipRect::new(
            art_x + (art_w - halo_w) * 0.5,
            art_y + (art_h - halo_h) * 0.5 + PREVIEW_HALO_OFFSET_Y_DIP,
            halo_w,
            halo_h,
        );
        let halo_opacity = if skin.is_dark {
            PREVIEW_HALO_AMBIENT_ALPHA
        } else {
            PREVIEW_HALO_AMBIENT_ALPHA_LIGHT
        };
        let mut halo_content = Frame::new(frame.dpi, frame.time);
        halo_content.quad(halo_rect, art_radius, Paint::Image(image));
        let mut halo_mask = Frame::new(frame.dpi, frame.time);
        halo_mask.quad(
            bounds,
            card_radius,
            Paint::Solid(with_alpha(skin.colors.foreground, 255)),
        );
        frame.effect(
            Layer {
                bounds,
                opacity: halo_opacity,
                blend: Blend::Over,
            },
            halo_content,
            Some(halo_mask),
            Effect::BlurSaturated {
                source: EffectSource::Layer,
                radius_dip: PREVIEW_HALO_BLUR_DIP,
                saturation: PREVIEW_HALO_SATURATION,
            },
        );
    }

    // 悬浮封面柔和层级投影：贴合真实画幅轮廓，裁剪在外卡圆角蒙版内。
    if !skin.high_contrast {
        let shadow_expand = 2.0_f32;
        let shadow_rect = DipRect::new(
            art_rect.x - shadow_expand,
            art_rect.y + 6.0 - shadow_expand,
            art_rect.w + shadow_expand * 2.0,
            art_rect.h + shadow_expand * 2.0,
        );
        let shadow_color = if skin.is_dark {
            with_alpha(skin.colors.background, 128)
        } else {
            with_alpha(skin.colors.foreground, 48)
        };
        let mut shadow_content = Frame::new(frame.dpi, frame.time);
        shadow_content.quad(
            shadow_rect,
            art_radius + shadow_expand,
            Paint::Solid(shadow_color),
        );
        let mut shadow_mask = Frame::new(frame.dpi, frame.time);
        shadow_mask.quad(
            bounds,
            card_radius,
            Paint::Solid(with_alpha(skin.colors.foreground, 255)),
        );
        frame.effect(
            Layer {
                bounds,
                opacity: 1.0,
                blend: Blend::Over,
            },
            shadow_content,
            Some(shadow_mask),
            Effect::Blur {
                source: EffectSource::Layer,
                radius_dip: 10.0,
            },
        );
    }

    // 移除固定 1:1 浅色底壳与上下/左右白灰留边，直接以真实自适应画幅 Fill 渲染。
    let mut cover_box = CoverBox::new(art_rect)
        .fit(CoverFit::Fill)
        .radius(art_radius);
    if let Some((image, source_size)) = cover {
        cover_box = cover_box.image(Some(image)).source_size(source_size);
    } else {
        cover_box = cover_box.placeholder_icon(placeholder_icon);
    }
    cover_box.draw(frame, skin);

    let family = FontFamily::Named(&skin.typography.sans_family);
    let line_gap = skin.spacing.xxs_dip;
    let text_x = bounds.x + PREVIEW_TEXT_PAD_X_DIP;
    let text_w = (bounds.w - PREVIEW_TEXT_PAD_X_DIP * 2.0).max(1.0);
    let mut y = (art_y + art_h + skin.spacing.md_dip).round();
    let max_bottom = bounds.y + bounds.h - PREVIEW_BOTTOM_PAD_DIP + 1.0;

    if !title.trim().is_empty() && y < max_bottom {
        let lh = (skin.typography.card_title_dip * 1.28).ceil();
        frame.text_spec(TextSpec {
            text: title,
            bounds: DipRect::new(text_x, y, text_w, lh),
            size_dip: skin.typography.card_title_dip,
            line_height_dip: Some(lh),
            color: skin.colors.foreground,
            weight: skin.typography.weights.semibold,
            family,
            align: TextAlign::Center,
        });
        y += lh + line_gap;
    }
    if !artist.trim().is_empty() && y < max_bottom {
        let lh = (skin.typography.card_body_dip * 1.30).ceil();
        frame.text_spec(TextSpec {
            text: artist,
            bounds: DipRect::new(text_x, y, text_w, lh),
            size_dip: skin.typography.card_body_dip,
            line_height_dip: Some(lh),
            color: skin.colors.muted_foreground,
            weight: skin.typography.weights.regular,
            family,
            align: TextAlign::Center,
        });
        y += lh + line_gap;
    }
    if !album.trim().is_empty() && y < max_bottom {
        let lh = (skin.typography.caption_dip * 1.30).ceil();
        let album_color = if skin.high_contrast {
            skin.colors.muted_foreground
        } else {
            with_alpha(
                skin.colors.muted_foreground,
                ((u16::from(skin.colors.muted_foreground[3]) * 210 + 127) / 255) as u8,
            )
        };
        frame.text_spec(TextSpec {
            text: album,
            bounds: DipRect::new(text_x, y, text_w, lh),
            size_dip: skin.typography.caption_dip,
            line_height_dip: Some(lh),
            color: album_color,
            weight: skin.typography.weights.regular,
            family,
            align: TextAlign::Center,
        });
    }
}

#[allow(dead_code)]
fn cover_zoom_pop_rect(base_rect: DipRect, zoom_t: f32, edge: TaskbarEdge) -> (DipRect, f32, f32) {
    let t = if zoom_t.is_finite() {
        zoom_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ease = 1.0 - (1.0 - t).powi(3);
    let scale = 1.0 + COVER_ZOOM_SCALE_DELTA * ease;
    let lift = COVER_ZOOM_LIFT_DIP * ease;
    let (dx, dy) = match edge {
        TaskbarEdge::Bottom => (0.0, -lift),
        TaskbarEdge::Top => (0.0, lift),
        TaskbarEdge::Left => (lift, 0.0),
        TaskbarEdge::Right => (-lift, 0.0),
    };
    let pop_w = base_rect.w * scale;
    let pop_h = base_rect.h * scale;
    let pop_x = base_rect.x + (base_rect.w - pop_w) * 0.5 + dx;
    let pop_y = base_rect.y + (base_rect.h - pop_h) * 0.5 + dy;
    (DipRect::new(pop_x, pop_y, pop_w, pop_h), ease, scale)
}

/// 封面悬停原地整框弹性弹出放大绘制（满态 `1.38x`、朝远离任务栏边上浮 `-3 dip` + 柔和层级投影），
/// 供点击穿透的 `cover_zoom` 浮窗与离屏验收导出复用同一套渲染实现。
#[allow(clippy::too_many_arguments, dead_code)]
pub(in crate::native) fn draw_cover_zoom_popout<'a>(
    frame: &mut Frame<'a>,
    base_rect: DipRect,
    cover: Option<&'a Image>,
    placeholder_icon: Option<&'a Image>,
    cover_size: [u32; 2],
    zoom_t: f32,
    edge: TaskbarEdge,
    skin: &'a Skin,
) {
    if base_rect.w <= 0.0 || base_rect.h <= 0.0 {
        return;
    }
    let (pop_rect, ease, scale) = cover_zoom_pop_rect(base_rect, zoom_t, edge);
    let radius = (skin.radius.md_dip * scale).min(pop_rect.w.min(pop_rect.h) * 0.5);

    if !skin.high_contrast && ease > 0.001 {
        let shadow_alpha = ((if skin.is_dark { 150.0 } else { 72.0 }) * ease)
            .round()
            .clamp(0.0, 255.0) as u8;
        if shadow_alpha > 0 {
            let shadow_base = if skin.is_dark {
                skin.colors.background
            } else {
                skin.colors.foreground
            };
            let shadow_color = with_alpha(shadow_base, shadow_alpha);
            let shadow_rect =
                DipRect::new(pop_rect.x, pop_rect.y + 5.0 * ease, pop_rect.w, pop_rect.h);
            let blur_radius = 10.0 * ease.max(0.2);
            let blur_pad = (blur_radius * 2.0).ceil();
            let shadow_bounds = DipRect::new(
                shadow_rect.x - blur_pad,
                shadow_rect.y - blur_pad,
                shadow_rect.w + blur_pad * 2.0,
                shadow_rect.h + blur_pad * 2.0,
            );
            let mut shadow_content = Frame::new(frame.dpi, frame.time);
            shadow_content.quad(shadow_rect, radius, Paint::Solid(shadow_color));
            frame.effect(
                Layer {
                    bounds: shadow_bounds,
                    opacity: 1.0,
                    blend: Blend::Over,
                },
                shadow_content,
                None,
                Effect::Blur {
                    source: EffectSource::Layer,
                    radius_dip: blur_radius,
                },
            );
        }
    }

    CoverBox::new(pop_rect)
        .image(cover)
        .placeholder_icon(placeholder_icon)
        .source_size(cover_size)
        .fit(CoverFit::Contain)
        .radius(radius)
        .draw(frame, skin);
}

/// 声明式构建单/双行即时提示气泡内容布局（统一 `TextSize::Tooltip` + `FontWeight::Regular`）。
/// 外壳材质、圆角与描边统一由 `paint_tooltip_scene` / `draw_overlay_surface` 绘制。
pub(super) fn build_tooltip_element(
    primary: impl Into<String>,
    secondary: Option<&str>,
    skin: &Skin,
    _backdrop_active: bool,
) -> Element<()> {
    let ctrl = &skin.controls;
    let sub = secondary.map(str::trim).filter(|s| !s.is_empty());
    let has_sub = sub.is_some();
    div()
        .flex_col()
        .max_w(ctrl.tooltip_max_width_dip)
        .min_h(ctrl.tooltip_min_height_dip)
        .px(ctrl.tooltip_padding_x_dip)
        .py(ctrl.tooltip_padding_y_dip)
        .justify_center()
        .gap(skin.spacing.xxs_dip)
        .child(
            text(primary)
                .text_role(TextSize::Tooltip)
                .weight(FontWeight::Regular)
                .color(skin.colors.popover_foreground)
                .wrap()
                .text_align(if has_sub {
                    TextAlign::Left
                } else {
                    TextAlign::Center
                }),
        )
        .when_some(sub, |el, s| {
            el.child(
                text(s)
                    .text_role(TextSize::PopoverCaption)
                    .weight(FontWeight::Regular)
                    .color(skin.colors.muted_foreground)
                    .wrap()
                    .text_align(TextAlign::Left),
            )
        })
}

/// 绘制统一玻璃底座与 ToolTip 文本场景（避免 `build_tooltip_element` 重复描边或遮盖亚克力）。
pub(super) fn paint_tooltip_scene<'a>(
    frame: &mut Frame<'a>,
    scene: &'a LayoutScene<()>,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    let bounds = scene.root_rect();
    draw_overlay_surface(
        frame,
        bounds,
        tooltip_corner_radius(skin, bounds.h),
        skin,
        backdrop_active,
        overlay_opacity,
    );
    scene.paint(frame, skin);
}

pub(super) fn tooltip_corner_radius(skin: &Skin, height_dip: f32) -> f32 {
    skin.radius.md_dip.min(height_dip * 0.5)
}

/// 过渡期兼容尺寸测量（直接复用 `build_tooltip_element` 布局求解）。
pub(super) fn measure_tooltip_lines_dip(
    primary: &str,
    secondary: Option<&str>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> TooltipMetrics {
    let sub = secondary.map(str::trim).filter(|s| !s.is_empty());
    let pad_x = skin.controls.tooltip_padding_x_dip;
    let primary_font_dip = skin.typography.size_dip(TextSize::Tooltip);
    let weight = FontWeight::Regular.resolve(skin);
    let family = FontFamily::Named(&skin.typography.sans_family);
    let p_shaped = shape_line(fonts, primary, primary_font_dip, weight, family);
    let min_p_h = (primary_font_dip * 1.28).ceil();
    let primary_h_dip = p_shaped.height_dip.ceil().max(min_p_h);

    let scene =
        build_tooltip_element(primary, sub, skin, false).layout(fonts, skin, LayoutBounds::auto());
    let [width_dip, height_dip] = scene.size();

    if let Some(sub_text) = sub {
        let secondary_font_dip = skin.typography.size_dip(TextSize::PopoverCaption);
        let line_gap_dip = skin.spacing.xxs_dip;
        let s_shaped = shape_line(fonts, sub_text, secondary_font_dip, weight, family);
        let min_s_h = (secondary_font_dip * 1.28).ceil();
        let secondary_h_dip = s_shaped.height_dip.ceil().max(min_s_h);
        TooltipMetrics {
            width_dip,
            height_dip,
            pad_x,
            primary_h_dip,
            secondary_h_dip,
            primary_font_dip,
            secondary_font_dip,
            line_gap_dip,
        }
    } else {
        TooltipMetrics {
            width_dip,
            height_dip,
            pad_x,
            primary_h_dip,
            secondary_h_dip: 0.0,
            primary_font_dip,
            secondary_font_dip: 0.0,
            line_gap_dip: 0.0,
        }
    }
}

pub(super) fn measure_tooltip_dip(
    text: &str,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (f32, f32, f32, f32, f32) {
    let m = measure_tooltip_lines_dip(text, None, skin, fonts);
    (
        m.width_dip,
        m.height_dip,
        m.pad_x,
        m.primary_h_dip,
        m.primary_font_dip,
    )
}

/// 过渡期兼容气泡绘制（已统一至 `FontWeight::Regular` 清晰字重）。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_tooltip_lines_into<'a>(
    frame: &mut Frame<'a>,
    bounds: DipRect,
    primary: &'a str,
    secondary: Option<&'a str>,
    metrics: TooltipMetrics,
    skin: &'a Skin,
    backdrop_active: bool,
) {
    let radius = tooltip_corner_radius(skin, bounds.h);
    draw_overlay_surface(frame, bounds, radius, skin, backdrop_active, 0.0);

    let sub = secondary.map(str::trim).filter(|s| !s.is_empty());
    let x = bounds.x + metrics.pad_x;
    let w = (bounds.w - metrics.pad_x * 2.0).max(1.0);
    let family = FontFamily::Named(&skin.typography.sans_family);
    let weight = skin.typography.weights.regular;
    if let Some(sub) = sub {
        let total_h = metrics.primary_h_dip + metrics.line_gap_dip + metrics.secondary_h_dip;
        let primary_y = bounds.y + ((bounds.h - total_h) * 0.5).max(0.0).round();
        let secondary_y = (primary_y + metrics.primary_h_dip + metrics.line_gap_dip).round();
        frame.text_spec(TextSpec {
            text: primary,
            bounds: DipRect::new(x, primary_y, w, metrics.primary_h_dip),
            size_dip: metrics.primary_font_dip,
            line_height_dip: Some(metrics.primary_h_dip),
            color: skin.colors.popover_foreground,
            weight,
            family,
            align: TextAlign::Left,
        });
        frame.text_spec(TextSpec {
            text: sub,
            bounds: DipRect::new(x, secondary_y, w, metrics.secondary_h_dip),
            size_dip: metrics.secondary_font_dip,
            line_height_dip: Some(metrics.secondary_h_dip),
            color: skin.colors.muted_foreground,
            weight,
            family,
            align: TextAlign::Left,
        });
    } else {
        let spare_h = bounds.h - metrics.primary_h_dip;
        let primary_y = bounds.y + (spare_h * 0.5).max(0.0).round();
        frame.text_spec(TextSpec {
            text: primary,
            bounds: DipRect::new(x, primary_y, w, metrics.primary_h_dip),
            size_dip: metrics.primary_font_dip,
            line_height_dip: Some(metrics.primary_h_dip),
            color: skin.colors.popover_foreground,
            weight,
            family,
            align: TextAlign::Center,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_tooltip_into<'a>(
    frame: &mut Frame<'a>,
    bounds: DipRect,
    text: &'a str,
    pad_x: f32,
    text_h_dip: f32,
    font_size_dip: f32,
    skin: &'a Skin,
    backdrop_active: bool,
) {
    draw_tooltip_lines_into(
        frame,
        bounds,
        text,
        None,
        TooltipMetrics {
            width_dip: bounds.w,
            height_dip: bounds.h,
            pad_x,
            primary_h_dip: text_h_dip,
            secondary_h_dip: 0.0,
            primary_font_dip: font_size_dip,
            secondary_font_dip: 0.0,
            line_gap_dip: 0.0,
        },
        skin,
        backdrop_active,
    );
}

fn resolve_target_dpi(window_dpi: u32, target_dpi: u32) -> u32 {
    if target_dpi > 0 {
        target_dpi.max(96)
    } else {
        window_dpi.max(96)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tooltip(
    shared_gpu: &mut SharedGpuContext,
    window: &mut OverlayWindow,
    primary: &str,
    secondary: Option<&str>,
    anchor_rect: RECT,
    work_area: RECT,
    edge: TaskbarEdge,
    target_dpi: u32,
    overlay_opacity: f32,
    motion_opacity: f32,
    slide_offset_px: i32,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> Option<(u32, RECT)> {
    let dpi = resolve_target_dpi(window.dpi(), target_dpi);
    let scale = dpi as f32 / 96.0;
    let backdrop_active = window.sync_backdrop(&skin.surface_card, skin.is_dark, true);
    let scene = build_tooltip_element(primary, secondary, skin, backdrop_active).layout(
        fonts,
        skin,
        LayoutBounds::auto(),
    );
    let [w_dip, h_dip] = scene.size();

    let popup_w_px = (w_dip * scale).round().max(1.0) as i32;
    let popup_h_px = (h_dip * scale).round().max(1.0) as i32;
    let gap_px = (skin.spacing.sm_dip.max(6.0) * scale).round() as i32;
    let base_rect =
        compute_anchored_rect(anchor_rect, popup_w_px, popup_h_px, gap_px, work_area, edge);
    let (dx, dy) = slide_offset_for_edge(edge, slide_offset_px);
    let draw_rect = offset_rect(base_rect, dx, dy);

    window.prepare_surface(shared_gpu, popup_w_px, popup_h_px, dpi);
    let bounds = scene.root_rect();
    let mut frame = Frame::new(dpi, Duration::ZERO);
    draw_with_opacity(&mut frame, bounds, motion_opacity, |f| {
        paint_tooltip_scene(f, &scene, skin, backdrop_active, overlay_opacity);
    });

    if !matches!(
        window.present(shared_gpu, &frame, fonts).ok()?,
        PresentOutcome::Presented
    ) {
        return None;
    }
    window.apply_bounds(draw_rect);
    window.show_no_activate();
    Some((dpi, base_rect))
}

const fn action_icon_id(action: HoverAction, playing: bool) -> IconId {
    match action {
        HoverAction::Previous => IconId::Previous,
        HoverAction::PlayPause => {
            if playing {
                IconId::Pause
            } else {
                IconId::Play
            }
        }
        HoverAction::Next => IconId::Next,
        HoverAction::OutputDevice => IconId::OutputDevice,
        HoverAction::InputDevice => IconId::InputDevice,
        HoverAction::AppVolume => IconId::AppVolume,
        HoverAction::Queue => IconId::Queue,
    }
}

/// 返回悬停按钮对应的图标包与图标 ID（全按钮统一跟随 `skin.icon_pack`）。
pub(super) fn action_icon_key(
    action: HoverAction,
    playing: bool,
    skin: &Skin,
) -> (IconPackId, IconId) {
    (skin.icon_pack, action_icon_id(action, playing))
}

fn action_svg(action: HoverAction, playing: bool, skin: &Skin) -> std::borrow::Cow<'static, str> {
    let (pack, id) = action_icon_key(action, playing, skin);
    resolve_icon_svg(pack, id, None)
}

fn same_cover(a: Option<&DecodedCover>, b: Option<&DecodedCover>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x.ptr_eq(y),
        (None, None) => true,
        _ => false,
    }
}

fn cursor_pos() -> Option<POINT> {
    let mut pt = POINT::default();
    // SAFETY: 读取当前鼠标屏幕坐标，输出指针为有效栈变量。
    unsafe { GetCursorPos(&raw mut pt).ok().map(|()| pt) }
}

const fn rect_equal(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

#[allow(dead_code)]
const fn rects_intersect_win32(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` 指向堆分配的 `RefCell<OverlayEvents>`，仅在窗口线程访问且销毁窗口后才释放。
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<OverlayEvents>;
        match message {
            WM_NCHITTEST => {
                let click_through = !ptr.is_null() && (*ptr).borrow().click_through;
                return LRESULT(if click_through {
                    HTTRANSPARENT as isize
                } else {
                    HTCLIENT as isize
                });
            }
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                if !ptr.is_null() {
                    (*ptr).borrow_mut().paint = true;
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let mut need_track = false;
                if !ptr.is_null() {
                    let mut ev = (*ptr).borrow_mut();
                    let x = (lparam.0 & 0xFFFF) as i16 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                    let scale = ev.active_dpi.max(96) as f32 / 96.0;
                    let next_dip = [x / scale, y / scale];
                    let prev_hit = ev.pointer_dip.and_then(|pt| {
                        match ev.hit_map.dispatch(PointerInput::Move(pt)) {
                            Some(HitEvent::Hover { id, .. }) => Some(id),
                            _ => None,
                        }
                    });
                    let next_hit = match ev.hit_map.dispatch(PointerInput::Move(next_dip)) {
                        Some(HitEvent::Hover { id, .. }) => Some(id),
                        _ => None,
                    };
                    ev.pointer_dip = Some(next_dip);
                    if !ev.tracking_leave {
                        ev.tracking_leave = true;
                        need_track = true;
                    }
                    if prev_hit != next_hit {
                        ev.paint = true;
                    }
                }
                if need_track {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&raw mut tme);
                }
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                if !ptr.is_null() {
                    let mut ev = (*ptr).borrow_mut();
                    ev.pointer_dip = None;
                    ev.tracking_leave = false;
                    ev.paint = true;
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let mut hit = None;
                if !ptr.is_null() {
                    let mut ev = (*ptr).borrow_mut();
                    let x = (lparam.0 & 0xFFFF) as i16 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                    let scale = ev.active_dpi.max(96) as f32 / 96.0;
                    let dip = [x / scale, y / scale];
                    ev.pointer_dip = Some(dip);
                    if let Some(HitEvent::Press { id, .. }) =
                        ev.hit_map.dispatch(PointerInput::LeftDown(dip))
                        && !ev.disabled_slots[id.slot_index()]
                    {
                        hit = Some(id);
                        ev.pressed_action = Some(id);
                        ev.paint = true;
                    }
                }
                if hit.is_some() {
                    SetCapture(hwnd);
                }
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                if !ptr.is_null() {
                    let mut ev = (*ptr).borrow_mut();
                    let mut screen_pt = POINT {
                        x: (lparam.0 & 0xFFFF) as i16 as i32,
                        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                    };
                    if ScreenToClient(hwnd, &mut screen_pt).as_bool() {
                        let scale = ev.active_dpi.max(96) as f32 / 96.0;
                        let dip = [screen_pt.x as f32 / scale, screen_pt.y as f32 / scale];
                        ev.pointer_dip = Some(dip);
                        let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                        if delta != 0 {
                            ev.wheel_events.push((dip, delta));
                        }
                        ev.paint = true;
                    }
                }
                // 吞掉滚轮消息，严禁穿透至任务栏全局切歌滚轮。
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                // 必须在 ReleaseCapture 前读取 pressed_action，防止同步 WM_CAPTURECHANGED 先行清空。
                let mut had_pressed = false;
                if !ptr.is_null() {
                    let mut ev = (*ptr).borrow_mut();
                    let x = (lparam.0 & 0xFFFF) as i16 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                    let scale = ev.active_dpi.max(96) as f32 / 96.0;
                    let dip = [x / scale, y / scale];
                    let pressed = ev.pressed_action.take();
                    had_pressed = pressed.is_some();
                    if let Some(pressed_id) = pressed
                        && matches!(
                            ev.hit_map.dispatch(PointerInput::LeftUp(dip)),
                            Some(HitEvent::Click { id, .. }) if id == pressed_id
                        )
                    {
                        ev.clicked_action = Some(pressed_id);
                    }
                    ev.paint = true;
                }
                if had_pressed && GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                return LRESULT(0);
            }
            WM_CAPTURECHANGED => {
                if !ptr.is_null() {
                    let mut ev = (*ptr).borrow_mut();
                    if ev.pressed_action.take().is_some() {
                        ev.paint = true;
                    }
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                if !ptr.is_null() {
                    let mut ev = (*ptr).borrow_mut();
                    ev.close_hidden = true;
                    ev.pointer_dip = None;
                    ev.tracking_leave = false;
                    ev.pressed_action = None;
                    ev.clicked_action = None;
                    ev.wheel_events.clear();
                    ev.paint = false;
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                if !ptr.is_null() {
                    (*ptr).borrow_mut().destroyed = true;
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod preview_and_orphan_tests {
    use af_skin::BuiltinSkinId;

    use super::*;

    #[test]
    fn newly_created_hidden_window_is_reclaimed_after_idle_threshold() {
        let created_at = Instant::now();
        let hidden_since = Some(created_at);
        assert!(!should_destroy_hidden(
            false,
            true,
            hidden_since,
            created_at + Duration::from_secs(19),
            HOVER_CLUSTER_DESTROY_AFTER
        ));
        assert!(should_destroy_hidden(
            false,
            true,
            hidden_since,
            created_at + HOVER_CLUSTER_DESTROY_AFTER,
            HOVER_CLUSTER_DESTROY_AFTER
        ));
        // 一旦 show_no_activate 置 visible=true 且清零 hidden_since，不再误回收。
        assert!(!should_destroy_hidden(
            true,
            true,
            None,
            created_at + Duration::from_secs(60),
            HOVER_CLUSTER_DESTROY_AFTER
        ));
    }

    #[test]
    fn preview_card_size_and_draw_support_album_and_no_cover_placeholder() {
        assert_eq!(PREVIEW_WIDTH_DIP, 220.0);
        for skin_id in [
            BuiltinSkinId::DarkFrosted,
            BuiltinSkinId::LightMinimal,
            BuiltinSkinId::HighContrast,
        ] {
            let skin = Skin::builtin(skin_id);
            let (w_no_text, h_no_text) = preview_card_size_dip(None, "", "", "", &skin);
            let (w_two, h_two) = preview_card_size_dip(None, "夜航星辰", "林澈", "", &skin);
            let (w_album, h_album) =
                preview_card_size_dip(None, "夜航星辰", "林澈", "午夜漫游 EP", &skin);

            assert_eq!(w_no_text, PREVIEW_WIDTH_DIP);
            assert_eq!(w_two, PREVIEW_WIDTH_DIP);
            assert_eq!(w_album, PREVIEW_WIDTH_DIP);
            assert_eq!(
                h_no_text,
                PREVIEW_TOP_PAD_DIP + PREVIEW_ART_SIDE_DIP + PREVIEW_BOTTOM_PAD_DIP
            );
            assert!(h_two > h_no_text);
            assert!(h_album > h_two);

            // 自适应宽高比：1:1 保持方形，16:9 呈现宽画幅，超宽/超竖安全钳制至 0.75..=1.85。
            let (sq_w, sq_h) = preview_art_size_dip(Some([1000, 1000]));
            assert_eq!((sq_w, sq_h), (PREVIEW_ART_SIDE_DIP, PREVIEW_ART_SIDE_DIP));
            let (wide_w, wide_h) = preview_art_size_dip(Some([1920, 1080]));
            assert!(wide_w > wide_h * 1.6 && wide_w <= PREVIEW_ART_MAX_WIDTH_DIP);
            let (ultra_w, ultra_h) = preview_art_size_dip(Some([3840, 1080]));
            assert!(ultra_w / ultra_h <= PREVIEW_ART_MAX_ASPECT + 0.03);
            let (tall_w, tall_h) = preview_art_size_dip(Some([600, 800]));
            assert!(tall_h > tall_w * 1.2 && tall_h <= PREVIEW_ART_MAX_HEIGHT_DIP);
            let (ultra_tall_w, ultra_tall_h) = preview_art_size_dip(Some([900, 2100]));
            assert!(ultra_tall_w / ultra_tall_h >= PREVIEW_ART_MIN_ASPECT - 0.03);

            let mut frame = Frame::new(144, Duration::ZERO);
            draw_cover_preview_card(
                &mut frame,
                DipRect::new(32.0, 48.0, w_album, h_album),
                None,
                None,
                "夜航星辰",
                "林澈",
                "午夜漫游 EP",
                0.0,
                &skin,
                false,
            );
        }
    }

    #[test]
    fn cover_zoom_popout_draws_without_panic_and_computes_expected_geometry() {
        let base = DipRect::new(18.0, 18.0, 32.0, 32.0);
        let (rest_rect, rest_ease, rest_scale) =
            cover_zoom_pop_rect(base, 0.0, TaskbarEdge::Bottom);
        assert_eq!(rest_rect, base);
        assert_eq!(rest_ease, 0.0);
        assert_eq!(rest_scale, 1.0);

        let expected_side = base.w * (1.0 + COVER_ZOOM_SCALE_DELTA);
        let base_cx = base.x + base.w * 0.5;
        let base_cy = base.y + base.h * 0.5;
        for (edge, exp_dx, exp_dy) in [
            (TaskbarEdge::Bottom, 0.0, -COVER_ZOOM_LIFT_DIP),
            (TaskbarEdge::Top, 0.0, COVER_ZOOM_LIFT_DIP),
            (TaskbarEdge::Left, COVER_ZOOM_LIFT_DIP, 0.0),
            (TaskbarEdge::Right, -COVER_ZOOM_LIFT_DIP, 0.0),
        ] {
            let (pop, ease, scale) = cover_zoom_pop_rect(base, 1.0, edge);
            assert_eq!(ease, 1.0);
            assert!((scale - (1.0 + COVER_ZOOM_SCALE_DELTA)).abs() < 1e-5);
            assert!((pop.w - expected_side).abs() < 1e-4);
            assert!((pop.h - expected_side).abs() < 1e-4);
            let pop_cx = pop.x + pop.w * 0.5;
            let pop_cy = pop.y + pop.h * 0.5;
            assert!((pop_cx - (base_cx + exp_dx)).abs() < 1e-4);
            assert!((pop_cy - (base_cy + exp_dy)).abs() < 1e-4);
        }

        // 浮窗定位允许突破任务栏边缘，同时夹取显示器/非任务栏边界。
        let anchor = RECT {
            left: 500,
            top: 1040,
            right: 548,
            bottom: 1072,
        };
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let win_mon = compute_cover_zoom_rect(anchor, mon, None, 1.5);
        assert_eq!(win_mon.left, 473);
        assert_eq!(win_mon.top, 1013);
        assert_eq!(win_mon.right, 575);
        assert_eq!(win_mon.bottom, 1080);
        assert!(win_mon.top < work.bottom);

        let win_work = compute_cover_zoom_rect(anchor, work, Some(TaskbarEdge::Bottom), 1.5);
        assert_eq!(win_work.left, 473);
        assert_eq!(win_work.top, 1013);
        assert_eq!(win_work.right, 575);
        assert_eq!(win_work.bottom, 1099);

        for skin_id in [
            BuiltinSkinId::DarkFrosted,
            BuiltinSkinId::LightMinimal,
            BuiltinSkinId::HighContrast,
        ] {
            let skin = Skin::builtin(skin_id);
            for edge in [
                TaskbarEdge::Bottom,
                TaskbarEdge::Top,
                TaskbarEdge::Left,
                TaskbarEdge::Right,
            ] {
                for zoom_t in [0.0_f32, 0.5, 1.0] {
                    let mut frame = Frame::new(144, Duration::ZERO);
                    draw_cover_zoom_popout(
                        &mut frame,
                        base,
                        None,
                        None,
                        [128, 128],
                        zoom_t,
                        edge,
                        &skin,
                    );
                }
            }
        }
    }

    #[test]
    fn hover_actions_config_and_anchor_lock_behave_deterministically() {
        let cfg = [
            QuickControlButton::PlayPause,
            QuickControlButton::Queue,
            QuickControlButton::InputDevice,
            QuickControlButton::PlayPause,
        ];
        assert_eq!(
            hover_actions_from_config(&cfg, true),
            vec![
                HoverAction::PlayPause,
                HoverAction::Queue,
                HoverAction::InputDevice,
            ]
        );
        assert_eq!(
            hover_actions_from_config(&cfg, false),
            vec![HoverAction::PlayPause, HoverAction::InputDevice]
        );
        assert_eq!(
            hover_actions_from_config(&[], true).len(),
            HOVER_ACTION_COUNT
        );
        assert_eq!(
            hover_divider_after_index(&[
                HoverAction::PlayPause,
                HoverAction::Queue,
                HoverAction::InputDevice,
            ]),
            Some(0)
        );
        assert_eq!(
            hover_divider_after_index(&[HoverAction::Previous, HoverAction::PlayPause]),
            None
        );

        let mut locked_anchor = None;
        let mut locked_edge = None;
        let initial = RECT {
            left: 100,
            top: 1032,
            right: 420,
            bottom: 1080,
        };
        let drifted = RECT {
            left: 100,
            top: 1032,
            right: 540,
            bottom: 1080,
        };
        assert_eq!(
            resolve_locked_hover_anchor(
                &mut locked_anchor,
                &mut locked_edge,
                initial,
                TaskbarEdge::Bottom
            ),
            initial
        );
        assert_eq!(
            resolve_locked_hover_anchor(
                &mut locked_anchor,
                &mut locked_edge,
                drifted,
                TaskbarEdge::Bottom
            ),
            initial
        );
        let top_anchor = RECT {
            left: 100,
            top: 0,
            right: 420,
            bottom: 48,
        };
        assert_eq!(
            resolve_locked_hover_anchor(
                &mut locked_anchor,
                &mut locked_edge,
                top_anchor,
                TaskbarEdge::Top
            ),
            top_anchor
        );
    }
}
