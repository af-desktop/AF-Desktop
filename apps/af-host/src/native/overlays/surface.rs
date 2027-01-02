//! 可复用的非阻塞 Win11 Acrylic 磨砂浮层底座：
//! - 多浮窗共享进程级单一 DX12 `Device`/`Renderer`（`SharedGpuContext`），每窗独立 `SharedSurface`；
//! - 统一自动屏幕边界夹取与顶/底/子菜单锚定；
//! - 统一失焦（`WM_ACTIVATE(WA_INACTIVE)`）/`Esc` 事件投递与严格 RAII 销毁顺序。

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    time::{Duration, Instant},
};

use af_motion::MotionPolicy;
use af_render::{Blend, DpiScale, Frame, Layer, Rect as DipRect};
use af_skin::{Skin, SurfaceMaterial};
use af_widgets::{SurfaceFrame, SurfaceFrameLayout};
use windows::{
    Win32::{
        Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PtInRect,
            ValidateRect,
        },
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
                TrackMouseEvent,
            },
            WindowsAndMessaging::{
                CS_HREDRAW, CS_VREDRAW, CallNextHookEx, CreateWindowExW, DefWindowProcW,
                DestroyWindow, GWL_EXSTYLE, GWLP_USERDATA, GetDesktopWindow, GetWindowLongPtrW,
                HC_ACTION, HHOOK, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW, IsWindow,
                LoadCursorW, MA_NOACTIVATE, MSLLHOOKSTRUCT, PostThreadMessageW, RegisterClassW,
                SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
                SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx, WA_INACTIVE, WH_MOUSE_LL,
                WM_ACTIVATE, WM_CAPTURECHANGED, WM_CLOSE, WM_DPICHANGED, WM_KEYDOWN,
                WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
                WM_MOUSEWHEEL, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCRBUTTONDOWN,
                WM_NULL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WNDCLASSW,
                WS_EX_TRANSPARENT,
            },
        },
    },
    core::{Error, PCWSTR, w},
};

use crate::native::backdrop::{
    GlassBackdropState, GlassWindowSpec, glass_class_background_brush, glass_window_styles,
    handle_glass_nc_message, is_glass_theme_message, notify_glass_backdrop_active,
};
pub(super) use crate::native::gpu_context::{
    PresentOutcome, SharedGpuContext as OverlayGpuShared, SharedSurface as WindowGpuSurface,
};
pub(super) use crate::native::hover_bar::TaskbarEdge;
use af_render::FontSystem;

const MAX_PENDING_EVENTS: usize = 128;
const ACTIVATE_GRACE: Duration = Duration::from_millis(30);
const MAX_OUTSIDE_CLICK_RECTS: usize = 8;
pub(super) const POPUP_OPEN_DURATION: Duration = Duration::from_millis(130);
pub(super) const POPUP_CLOSE_DURATION: Duration = Duration::from_millis(100);
pub(super) const POPUP_OPEN_SLIDE_DIP: f32 = 6.0;
pub(super) const POPUP_CLOSE_SLIDE_DIP: f32 = 5.0;
const ZERO_RECT: RECT = RECT {
    left: 0,
    top: 0,
    right: 0,
    bottom: 0,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PopupMotionPhase {
    Hidden,
    Opening,
    Open,
    Closing,
}

/// 轻量级浮窗开合微动效（复用 `MotionPolicy`，零额外常驻 GPU 纹理，支持随时打断反向）。
#[derive(Clone, Copy, Debug)]
pub(in crate::native) struct PopupMotion {
    phase: PopupMotionPhase,
    policy: MotionPolicy,
    from: f32,
    progress: f32,
    started_at: Option<Instant>,
    duration: Duration,
}

impl Default for PopupMotion {
    fn default() -> Self {
        Self::new(MotionPolicy::Standard)
    }
}

impl PopupMotion {
    pub(in crate::native) const fn new(policy: MotionPolicy) -> Self {
        Self {
            phase: PopupMotionPhase::Hidden,
            policy,
            from: 0.0,
            progress: 0.0,
            started_at: None,
            duration: Duration::ZERO,
        }
    }

    pub(in crate::native) fn set_policy(&mut self, policy: MotionPolicy) {
        self.policy = policy;
        if policy == MotionPolicy::Reduced {
            match self.phase {
                PopupMotionPhase::Opening => {
                    self.phase = PopupMotionPhase::Open;
                    self.from = 1.0;
                    self.progress = 1.0;
                    self.started_at = None;
                    self.duration = Duration::ZERO;
                }
                PopupMotionPhase::Closing => {
                    self.reset_hidden();
                }
                PopupMotionPhase::Hidden | PopupMotionPhase::Open => {}
            }
        }
    }

    pub(in crate::native) fn open(&mut self) {
        self.open_at(Instant::now());
    }

    pub(in crate::native) fn open_at(&mut self, now: Instant) {
        if self.policy == MotionPolicy::Reduced {
            self.phase = PopupMotionPhase::Open;
            self.from = 1.0;
            self.progress = 1.0;
            self.started_at = None;
            self.duration = Duration::ZERO;
            return;
        }
        let start = self.progress.clamp(0.0, 1.0);
        if self.phase == PopupMotionPhase::Open && start >= 0.999 {
            return;
        }
        let remaining = (1.0 - start).clamp(0.0, 1.0);
        self.phase = PopupMotionPhase::Opening;
        self.from = start;
        self.started_at = Some(now);
        self.duration =
            Duration::from_secs_f32((POPUP_OPEN_DURATION.as_secs_f32() * remaining).max(0.001));
    }

    pub(in crate::native) fn close(&mut self) {
        self.close_at(Instant::now());
    }

    pub(in crate::native) fn close_at(&mut self, now: Instant) {
        let start = self.progress.clamp(0.0, 1.0);
        if self.phase == PopupMotionPhase::Hidden
            || start <= 0.001
            || self.policy == MotionPolicy::Reduced
        {
            self.reset_hidden();
            return;
        }
        self.phase = PopupMotionPhase::Closing;
        self.from = start;
        self.started_at = Some(now);
        self.duration =
            Duration::from_secs_f32((POPUP_CLOSE_DURATION.as_secs_f32() * start).max(0.001));
    }

    pub(in crate::native) fn reset_hidden(&mut self) {
        self.phase = PopupMotionPhase::Hidden;
        self.from = 0.0;
        self.progress = 0.0;
        self.started_at = None;
        self.duration = Duration::ZERO;
    }

    /// 推进单步动画并返回 `(progress: 0..=1, animating)`。
    pub(in crate::native) fn step(&mut self, now: Instant) -> (f32, bool) {
        match self.phase {
            PopupMotionPhase::Hidden => (0.0, false),
            PopupMotionPhase::Open => (1.0, false),
            PopupMotionPhase::Opening => {
                if self.policy == MotionPolicy::Reduced || self.duration.is_zero() {
                    self.phase = PopupMotionPhase::Open;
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
                    self.phase = PopupMotionPhase::Open;
                    self.from = 1.0;
                    self.progress = 1.0;
                    self.started_at = None;
                    return (1.0, false);
                }
                let eased = 1.0 - (1.0 - u).powi(3);
                self.progress = (self.from + (1.0 - self.from) * eased).clamp(0.0, 1.0);
                (self.progress, true)
            }
            PopupMotionPhase::Closing => {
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

    pub(in crate::native) const fn is_closing(&self) -> bool {
        matches!(self.phase, PopupMotionPhase::Closing)
    }

    pub(in crate::native) const fn is_hidden(&self) -> bool {
        matches!(self.phase, PopupMotionPhase::Hidden)
    }

    pub(in crate::native) const fn is_animating(&self) -> bool {
        matches!(
            self.phase,
            PopupMotionPhase::Opening | PopupMotionPhase::Closing
        )
    }

    pub(in crate::native) const fn progress(&self) -> f32 {
        self.progress
    }

    pub(in crate::native) fn slide_offset_px(&self, max_dip: f32, scale: f32) -> i32 {
        let max_dip = if max_dip.is_finite() {
            max_dip.max(0.0)
        } else {
            0.0
        };
        let scale = if scale.is_finite() {
            scale.max(0.5)
        } else {
            1.0
        };
        ((1.0 - self.progress.clamp(0.0, 1.0)) * max_dip * scale).round() as i32
    }

    pub(super) const fn current_slide_dip(&self) -> f32 {
        if self.is_closing() {
            POPUP_CLOSE_SLIDE_DIP
        } else {
            POPUP_OPEN_SLIDE_DIP
        }
    }
}

pub(super) fn popup_motion_policy() -> MotionPolicy {
    if crate::native::win32::animations_enabled() {
        MotionPolicy::Standard
    } else {
        MotionPolicy::Reduced
    }
}

pub(super) const fn offset_rect(rect: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: rect.left.saturating_add(dx),
        top: rect.top.saturating_add(dy),
        right: rect.right.saturating_add(dx),
        bottom: rect.bottom.saturating_add(dy),
    }
}

/// 根据弹窗停靠关系计算开合微移方向偏移（贴底栏自下而上浮现，贴顶栏自上而下滑出）。
pub(super) fn slide_offset_for_placement(
    placement: Option<PopupPlacement>,
    target: RECT,
    anchor_y: i32,
    offset_px: i32,
) -> (i32, i32) {
    if offset_px == 0 {
        return (0, 0);
    }
    match placement {
        Some(p) => match p.edge {
            TaskbarEdge::Bottom => {
                if target.bottom <= p.taskbar_rect.top.saturating_add(4) {
                    (0, offset_px)
                } else {
                    (0, -offset_px)
                }
            }
            TaskbarEdge::Top => {
                if target.top >= p.taskbar_rect.bottom.saturating_sub(4) {
                    (0, -offset_px)
                } else {
                    (0, offset_px)
                }
            }
            TaskbarEdge::Left => {
                if target.left >= p.taskbar_rect.right.saturating_sub(4) {
                    (-offset_px, 0)
                } else {
                    (offset_px, 0)
                }
            }
            TaskbarEdge::Right => {
                if target.right <= p.taskbar_rect.left.saturating_add(4) {
                    (offset_px, 0)
                } else {
                    (-offset_px, 0)
                }
            }
        },
        None => {
            if target.bottom <= anchor_y.saturating_add(4) {
                (0, offset_px)
            } else {
                (0, -offset_px)
            }
        }
    }
}

/// 仅在开合动画过渡期（`opacity < 0.999`）套用轻量 `Layer` 淡入淡出，稳态零额外纹理开销。
pub(super) fn draw_with_popup_opacity<'a>(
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

/// 仅替换 RGBA 颜色的 alpha 通道，避免业务层手写裸 `[r, g, b, a]` 字面量。
#[allow(unused_imports)]
pub(in crate::native) use af_render::with_alpha;

#[derive(Clone, Copy)]
struct OutsideClickGuardState {
    hook: HHOOK,
    thread_id: u32,
    rects: [RECT; MAX_OUTSIDE_CLICK_RECTS],
    rect_count: usize,
    dismiss_pending: bool,
    warned_install: bool,
}

impl OutsideClickGuardState {
    const EMPTY: Self = Self {
        hook: HHOOK(std::ptr::null_mut()),
        thread_id: 0,
        rects: [ZERO_RECT; MAX_OUTSIDE_CLICK_RECTS],
        rect_count: 0,
        dismiss_pending: false,
        warned_install: false,
    };
}

thread_local! {
    static OUTSIDE_CLICK_GUARD: Cell<OutsideClickGuardState> = const { Cell::new(OutsideClickGuardState::EMPTY) };
}

const fn is_outside_click_message(msg: u32) -> bool {
    matches!(
        msg,
        WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_XBUTTONDOWN
            | WM_NCLBUTTONDOWN
            | WM_NCRBUTTONDOWN
    )
}

unsafe extern "system" fn low_level_mouse_hook(
    ncode: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut hook = None;
        if let Ok(state) = OUTSIDE_CLICK_GUARD.try_with(Cell::get) {
            hook = (!state.hook.is_invalid()).then_some(state.hook);
            let msg = wparam.0 as u32;
            if ncode == HC_ACTION as i32
                && is_outside_click_message(msg)
                && lparam.0 != 0
                && state.rect_count > 0
                && !state.dismiss_pending
            {
                // SAFETY: `ncode == HC_ACTION` 且 `lparam != 0` 时，Windows 保证 `lparam` 指向只读 `MSLLHOOKSTRUCT`。
                let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
                let pt = info.pt;
                let count = state.rect_count.min(MAX_OUTSIDE_CLICK_RECTS);
                // SAFETY: `rect` 与 `pt` 均为栈上有效值，回调内零堆分配、零锁、零窗口销毁，仅做 `PtInRect` 检查。
                let inside = state.rects[..count]
                    .iter()
                    .any(|rect| unsafe { PtInRect(rect, pt).as_bool() });
                if !inside {
                    let mut updated = state;
                    updated.dismiss_pending = true;
                    let _ = OUTSIDE_CLICK_GUARD.try_with(|cell| cell.set(updated));
                    if updated.thread_id != 0 {
                        // SAFETY: `thread_id` 为安装本钩子的线程 ID；仅投递无副作用的 `WM_NULL` 唤醒主循环。
                        let _ = unsafe {
                            PostThreadMessageW(updated.thread_id, WM_NULL, WPARAM(0), LPARAM(0))
                        };
                    }
                }
            }
        }
        // SAFETY: 原样透传鼠标事件，绝不吞掉系统点击。
        unsafe { CallNextHookEx(hook, ncode, wparam, lparam) }
    }))
    .unwrap_or_else(|_| {
        // SAFETY: 异常兜底时仍透传鼠标事件，避免阻塞系统输入链。
        unsafe { CallNextHookEx(None, ncode, wparam, lparam) }
    })
}

/// 同步当前全部已打开交互浮层（父窗 + 子菜单/下拉窗）的屏幕矩形：
/// 为空时立即卸载 `WH_MOUSE_LL` 钩子（零静止开销），非空时按需安装并更新矩形表。
#[allow(dead_code)]
pub(super) fn sync_outside_click_rects(rects: &[RECT]) {
    if rects.is_empty() {
        uninstall_outside_click_hook();
        return;
    }

    let Ok(mut state) = OUTSIDE_CLICK_GUARD.try_with(Cell::get) else {
        return;
    };
    state.rects = [ZERO_RECT; MAX_OUTSIDE_CLICK_RECTS];
    let count = rects.len().min(MAX_OUTSIDE_CLICK_RECTS);
    state.rects[..count].copy_from_slice(&rects[..count]);
    state.rect_count = count;

    if state.hook.is_invalid() {
        // SAFETY: 查询当前消息循环线程 ID，并获取当前模块句柄用于按需安装低级鼠标钩子。
        let (tid, hmod) = unsafe {
            (
                GetCurrentThreadId(),
                GetModuleHandleW(None).ok().map(Into::into),
            )
        };
        // SAFETY: `low_level_mouse_hook` 为无锁零分配的线程内回调，`dwthreadid = 0` 为 `WH_MOUSE_LL` 要求。
        match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_hook), hmod, 0) } {
            Ok(hook) => {
                state.hook = hook;
                state.thread_id = tid;
                state.dismiss_pending = false;
                state.warned_install = false;
            }
            Err(_) => {
                state.thread_id = tid;
                if !state.warned_install {
                    af_diagnostics::warning("AF-HOST-015", "outside_click_hook_install_failed");
                    state.warned_install = true;
                }
            }
        }
    }

    let _ = OUTSIDE_CLICK_GUARD.try_with(|cell| cell.set(state));
}

/// 取出并清零外点关闭待处理标志。
#[allow(dead_code)]
pub(super) fn take_outside_click_dismiss() -> bool {
    let Ok(mut state) = OUTSIDE_CLICK_GUARD.try_with(Cell::get) else {
        return false;
    };
    let pending = state.dismiss_pending;
    if pending {
        state.dismiss_pending = false;
        let _ = OUTSIDE_CLICK_GUARD.try_with(|cell| cell.set(state));
    }
    pending
}

/// 幂等卸载当前线程的外点监测 `WH_MOUSE_LL` 钩子。
#[allow(dead_code)]
pub(super) fn uninstall_outside_click_hook() {
    let Ok(state) = OUTSIDE_CLICK_GUARD.try_with(Cell::get) else {
        return;
    };
    let hook = state.hook;
    let _ = OUTSIDE_CLICK_GUARD.try_with(|cell| cell.set(OutsideClickGuardState::EMPTY));
    if !hook.is_invalid() {
        // SAFETY: 先清空线程状态保证重入幂等，再卸载本线程此前安装的钩子句柄。
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) struct OverlayWindowOptions {
    pub activatable: bool,
    pub click_through: bool,
    pub topmost: bool,
}

impl Default for OverlayWindowOptions {
    fn default() -> Self {
        Self {
            activatable: true,
            click_through: false,
            topmost: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) enum OverlayInputEvent {
    PointerMove([f32; 2]),
    PointerLeave,
    MouseDown([f32; 2]),
    MouseUp([f32; 2]),
    RightUp([f32; 2]),
    Wheel { point_dip: [f32; 2], delta: i16 },
    KeyDown(u16),
    Deactivated(Option<HWND>),
    CaptureLost,
    DpiChanged(u32),
    SettingsChanged,
    Paint,
    CloseRequested,
    Destroyed,
}

struct WindowEventQueue {
    activatable: bool,
    click_through: bool,
    active_dpi: u32,
    tracking_leave: bool,
    releasing_capture: bool,
    destroyed: bool,
    events: VecDeque<OverlayInputEvent>,
}

impl WindowEventQueue {
    fn new(options: OverlayWindowOptions, dpi: u32) -> Self {
        Self {
            activatable: options.activatable,
            click_through: options.click_through,
            active_dpi: dpi.max(96),
            tracking_leave: false,
            releasing_capture: false,
            destroyed: false,
            events: VecDeque::new(),
        }
    }

    fn push(&mut self, event: OverlayInputEvent) {
        if matches!(event, OverlayInputEvent::PointerMove(_))
            && matches!(self.events.back(), Some(OverlayInputEvent::PointerMove(_)))
        {
            self.events.pop_back();
        }
        if matches!(event, OverlayInputEvent::Paint)
            && matches!(self.events.back(), Some(OverlayInputEvent::Paint))
        {
            return;
        }
        if self.events.len() >= MAX_PENDING_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }
}

/// 判断已隐藏的浮窗是否已超过空闲销毁阈值（供 `OverlayWindow` 与 `TransparentHoverWindow` 共用）。
pub(in crate::native) fn should_destroy_hidden(
    visible: bool,
    has_hwnd: bool,
    hidden_since: Option<Instant>,
    now: Instant,
    max_idle: Duration,
) -> bool {
    !visible
        && has_hwnd
        && hidden_since.is_some_and(|since| now.saturating_duration_since(since) >= max_idle)
}

/// 单个非阻塞 Win11 Acrylic 浮层窗口，严格遵循「先 Surface 后 HWND」的 RAII 销毁。
pub(in crate::native) struct OverlayWindow {
    hwnd: HWND,
    events: Option<Box<RefCell<WindowEventQueue>>>,
    gpu: Option<WindowGpuSurface>,
    options: OverlayWindowOptions,
    visible: bool,
    rect: RECT,
    dpi: u32,
    backdrop: GlassBackdropState,
    activated_at: Option<Instant>,
    hidden_since: Option<Instant>,
    warned_init: bool,
}

impl Default for OverlayWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        self.destroy();
    }
}

impl OverlayWindow {
    pub(in crate::native) fn new() -> Self {
        Self {
            hwnd: HWND::default(),
            events: None,
            gpu: None,
            options: OverlayWindowOptions::default(),
            visible: false,
            rect: RECT::default(),
            dpi: 96,
            backdrop: GlassBackdropState::default(),
            activated_at: None,
            hidden_since: None,
            warned_init: false,
        }
    }

    pub(in crate::native) const fn hwnd(&self) -> Option<HWND> {
        if self.hwnd.0.is_null() {
            None
        } else {
            Some(self.hwnd)
        }
    }

    pub(in crate::native) const fn is_visible(&self) -> bool {
        self.visible
    }

    pub(in crate::native) const fn rect(&self) -> RECT {
        self.rect
    }

    pub(in crate::native) const fn dpi(&self) -> u32 {
        self.dpi
    }

    pub(in crate::native) const fn backdrop_active(&self) -> bool {
        self.backdrop.is_active()
    }

    pub(in crate::native) fn invalidate_backdrop(&mut self) {
        self.backdrop.invalidate();
    }

    pub(in crate::native) fn is_alive(&self) -> bool {
        if self.hwnd.is_invalid() {
            return false;
        }
        if self.events.as_ref().is_some_and(|ev| ev.borrow().destroyed) {
            return false;
        }
        // SAFETY: 仅只读查询当前线程创建的 HWND 是否仍存活。
        unsafe { IsWindow(Some(self.hwnd)).as_bool() }
    }

    pub(in crate::native) fn ensure_ready(
        &mut self,
        shared_gpu: &mut OverlayGpuShared,
        options: OverlayWindowOptions,
        title: PCWSTR,
    ) -> bool {
        if shared_gpu.is_device_lost()
            || self
                .gpu
                .as_ref()
                .is_some_and(|s| s.device_generation() != shared_gpu.generation())
        {
            self.destroy();
        }
        if !self.hwnd.is_invalid() && (!self.is_alive() || self.options != options) {
            self.destroy();
        }
        if !self.hwnd.is_invalid() && self.gpu.is_some() {
            return true;
        }
        if let Err(_err) = self.create(shared_gpu, options, title) {
            if !self.warned_init {
                af_diagnostics::warning("AF-HOST-013", "wave3_overlay_init_failed");
                self.warned_init = true;
            }
            return false;
        }
        self.warned_init = false;
        true
    }

    fn create(
        &mut self,
        shared_gpu: &mut OverlayGpuShared,
        options: OverlayWindowOptions,
        title: PCWSTR,
    ) -> Result<(), String> {
        let class_name = w!("AFD.Wave3Overlay");
        // SAFETY: 获取当前模块句柄用于注册与创建浮窗类。
        let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wave3_overlay_wndproc),
            hInstance: instance.into(),
            // SAFETY: 加载系统箭头光标；背景使用空画刷配合 `WS_EX_NOREDIRECTIONBITMAP` 杜绝白闪/渗边。
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
            hbrBackground: glass_class_background_brush(),
            lpszClassName: class_name,
            ..Default::default()
        };
        // SAFETY: `wc` 完整有效且 `class_name` 为静态宽字符串。
        let atom = unsafe { RegisterClassW(&wc) };
        if atom == 0 && Error::from_thread().code() != ERROR_CLASS_ALREADY_EXISTS.into() {
            return Err(Error::from_thread().to_string());
        }

        let (ex_style, style) = glass_window_styles(GlassWindowSpec {
            activatable: options.activatable,
            click_through: options.click_through,
            topmost: options.topmost,
            tool_window: true,
        });
        // SAFETY: 初始以 1x1 隐藏状态创建，首帧渲染就绪后再按需显示。
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                class_name,
                title,
                style,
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

        // SAFETY: 查询刚创建窗口或桌面窗口 DPI。
        let dpi = unsafe {
            let d = GetDpiForWindow(hwnd);
            if d >= 96 {
                d
            } else {
                GetDpiForWindow(GetDesktopWindow()).max(96)
            }
        };
        let events = Box::new(RefCell::new(WindowEventQueue::new(options, dpi)));
        let events_ptr = &*events as *const RefCell<WindowEventQueue>;
        // SAFETY: `events` 位于堆上且在 `DestroyWindow` 返回之后才会释放。
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, events_ptr as isize);
        }

        let gpu = match shared_gpu.create_window_surface(hwnd, 1, 1) {
            Ok(surface) => surface,
            Err(err) => {
                // SAFETY: 失败回滚时先清零 `GWLP_USERDATA` 再销毁 `HWND`。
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
        self.options = options;
        self.visible = false;
        self.rect = RECT::default();
        self.dpi = dpi;
        self.backdrop.reset();
        self.activated_at = None;
        self.hidden_since = Some(Instant::now());
        Ok(())
    }

    pub(in crate::native) fn sync_backdrop(
        &mut self,
        material: &SurfaceMaterial,
        is_dark: bool,
        corner_round: bool,
    ) -> bool {
        self.backdrop
            .sync(self.hwnd, material, is_dark, corner_round, !self.visible)
    }

    /// 运行时动态切换浮窗是否点击穿透（如普通切歌通知穿透、计时到期横幅可点快捷按钮）。
    pub(in crate::native) fn set_click_through(&mut self, click_through: bool) {
        if self.options.click_through == click_through {
            return;
        }
        self.options.click_through = click_through;
        if let Some(events) = self.events.as_ref() {
            events.borrow_mut().click_through = click_through;
        }
        if !self.hwnd.is_invalid() {
            // SAFETY: 仅切换本线程自有浮窗的 `WS_EX_TRANSPARENT` 扩展样式位。
            unsafe {
                let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
                let flag = WS_EX_TRANSPARENT.0 as isize;
                let next = if click_through { ex | flag } else { ex & !flag };
                if next != ex {
                    SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        0,
                        0,
                        0,
                        0,
                        SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
        }
    }

    /// 仅更新 DPI 并在需要时重配交换链尺寸，不提前调整 `HWND` 几何，
    /// 供「先按新尺寸渲染提交、再同步窗口位置与尺寸」的防拉伸路径使用。
    pub(in crate::native) fn prepare_surface(
        &mut self,
        shared_gpu: &OverlayGpuShared,
        width_px: i32,
        height_px: i32,
        dpi: u32,
    ) {
        if self.hwnd.is_invalid() {
            return;
        }
        let w = width_px.max(1) as u32;
        let h = height_px.max(1) as u32;
        self.dpi = dpi.max(96);
        if let Some(events) = self.events.as_ref() {
            events.borrow_mut().active_dpi = self.dpi;
        }
        if let Some(gpu) = self.gpu.as_mut() {
            shared_gpu.resize_surface(gpu, w, h);
        }
    }

    /// 仅同步 `HWND` 屏幕位置与尺寸（不触碰交换链），与 `prepare_surface` + `present` 配对使用。
    pub(in crate::native) fn apply_bounds(&mut self, target: RECT) {
        if self.hwnd.is_invalid() {
            return;
        }
        let w = (target.right - target.left).max(1);
        let h = (target.bottom - target.top).max(1);
        if !self.visible || !rect_equal(self.rect, target) {
            let z = if self.options.topmost {
                Some(HWND_TOPMOST)
            } else {
                None
            };
            // SAFETY: 仅调整自有浮窗位置与尺寸，不在此处抢焦点。
            let _ = unsafe {
                SetWindowPos(self.hwnd, z, target.left, target.top, w, h, SWP_NOACTIVATE)
            };
            self.rect = target;
        }
    }

    pub(in crate::native) fn place(
        &mut self,
        shared_gpu: &OverlayGpuShared,
        target: RECT,
        dpi: u32,
    ) {
        if self.hwnd.is_invalid() {
            return;
        }
        let w = (target.right - target.left).max(1);
        let h = (target.bottom - target.top).max(1);
        self.dpi = dpi.max(96);
        if let Some(events) = self.events.as_ref() {
            events.borrow_mut().active_dpi = self.dpi;
        }
        self.apply_bounds(target);
        if let Some(gpu) = self.gpu.as_mut() {
            shared_gpu.resize_surface(gpu, w as u32, h as u32);
        }
    }

    pub(in crate::native) fn present(
        &mut self,
        shared_gpu: &mut OverlayGpuShared,
        frame: &Frame<'_>,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, String> {
        let Some(gpu) = self.gpu.as_mut() else {
            return Err("overlay window surface missing".into());
        };
        shared_gpu.present(gpu, frame, fonts)
    }

    pub(in crate::native) fn show_activated(&mut self) {
        if self.hwnd.is_invalid() {
            return;
        }
        // SAFETY: 仅激活并聚焦自有顶层交互浮窗以支持键盘导航与失焦关闭。
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
        }
        if self.backdrop.is_active() {
            notify_glass_backdrop_active(self.hwnd);
        }
        self.visible = true;
        self.activated_at = Some(Instant::now());
        self.hidden_since = None;
        // 清理显示前可能产生的滞留失焦事件。
        if let Some(events) = self.events.as_ref() {
            events
                .borrow_mut()
                .events
                .retain(|ev| !matches!(ev, OverlayInputEvent::Deactivated(_)));
        }
    }

    pub(in crate::native) fn show_no_activate(&mut self) {
        if !self.hwnd.is_invalid() {
            if !self.visible {
                // SAFETY: 首帧已提交后再以不抢焦点方式显示浮窗。
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                }
                if self.backdrop.is_active() {
                    notify_glass_backdrop_active(self.hwnd);
                }
                self.visible = true;
            }
            self.hidden_since = None;
        }
    }

    #[allow(dead_code)]
    pub(super) fn show_popup_no_activate(&mut self) {
        self.show_no_activate();
    }

    pub(in crate::native) fn hide(&mut self) {
        let alive = self.is_alive();
        let was_visible = self.visible;
        self.release_capture();
        if let Some(events) = self.events.as_ref() {
            let mut q = events.borrow_mut();
            q.tracking_leave = false;
            q.events.clear();
        }
        if alive && self.visible {
            // SAFETY: 隐藏自有顶层浮窗。
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.release_targets();
        }
        self.visible = false;
        self.activated_at = None;
        if !self.hwnd.is_invalid() && (was_visible || self.hidden_since.is_none()) {
            self.hidden_since = Some(Instant::now());
        }
    }

    pub(in crate::native) fn maybe_destroy_if_hidden(
        &mut self,
        now: Instant,
        max_idle: Duration,
    ) -> bool {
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

    #[allow(dead_code)]
    pub(super) fn set_capture(&self) {
        if self.is_alive() {
            // SAFETY: 仅在鼠标拖拽滑块期间捕获自有浮窗鼠标输入。
            unsafe {
                SetCapture(self.hwnd);
            }
        }
    }

    pub(super) fn release_capture(&self) {
        if !self.is_alive() {
            return;
        }
        // SAFETY: 仅在仍由本窗口持有捕获时释放，释放前标记以忽略同步 WM_CAPTURECHANGED。
        unsafe {
            if GetCapture() == self.hwnd {
                if let Some(events) = self.events.as_ref() {
                    events.borrow_mut().releasing_capture = true;
                }
                let _ = ReleaseCapture();
                if let Some(events) = self.events.as_ref() {
                    events.borrow_mut().releasing_capture = false;
                }
            }
        }
    }

    pub(in crate::native) fn drain_events(&mut self, out: &mut Vec<OverlayInputEvent>) {
        out.clear();
        let Some(events) = self.events.as_ref() else {
            return;
        };
        let in_grace = self
            .activated_at
            .is_some_and(|at| at.elapsed() < ACTIVATE_GRACE);
        let mut q = events.borrow_mut();
        while let Some(ev) = q.events.pop_front() {
            if in_grace && matches!(ev, OverlayInputEvent::Deactivated(_)) {
                continue;
            }
            out.push(ev);
        }
    }

    /// 严格 RAII 销毁：先释放 `wgpu::Surface` 与 `SurfaceState`，再清零 `GWLP_USERDATA` 与销毁 `HWND`。
    pub(in crate::native) fn destroy(&mut self) {
        self.gpu = None;
        let expected_ptr = self.events.as_ref().map_or(0isize, |ev| {
            (&**ev as *const RefCell<WindowEventQueue>) as isize
        });
        if !self.hwnd.is_invalid() {
            let hwnd = self.hwnd;
            // SAFETY: 先释放 GPU 表面；再核验 `GWLP_USERDATA` 归属、清零并销毁本线程创建的 `HWND`。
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
        self.backdrop.reset();
        self.activated_at = None;
        self.hidden_since = None;
    }
}

unsafe extern "system" fn wave3_overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // 统一在进入用户数据分支前拦截非客户区消息，确保首帧创建期也无边框/无标题栏闪烁。
        if let Some(res) = handle_glass_nc_message(hwnd, msg, wparam, lparam, true) {
            return res;
        }
        // SAFETY: `GWLP_USERDATA` 指向由 `OverlayWindow` 堆分配的 `RefCell<WindowEventQueue>`，
        // 仅在窗口线程访问且在 `DestroyWindow` 返回后释放。
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<WindowEventQueue>;
            if ptr.is_null() {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let queue = &*ptr;
            match msg {
                WM_PAINT => {
                    let _ = ValidateRect(Some(hwnd), None);
                    queue.borrow_mut().push(OverlayInputEvent::Paint);
                    return LRESULT(0);
                }
                WM_NCHITTEST => {
                    let click_through = queue.borrow().click_through;
                    return LRESULT(if click_through {
                        HTTRANSPARENT as isize
                    } else {
                        HTCLIENT as isize
                    });
                }
                WM_MOUSEACTIVATE => {
                    if !queue.borrow().activatable {
                        return LRESULT(MA_NOACTIVATE as isize);
                    }
                }
                WM_ACTIVATE => {
                    let state = (wparam.0 & 0xFFFF) as u32;
                    if state == WA_INACTIVE {
                        let other = HWND(lparam.0 as *mut _);
                        let other_opt = (!other.0.is_null()).then_some(other);
                        queue
                            .borrow_mut()
                            .push(OverlayInputEvent::Deactivated(other_opt));
                    }
                    return LRESULT(0);
                }
                WM_MOUSEMOVE => {
                    let (pt, need_track) = {
                        let mut q = queue.borrow_mut();
                        let scale = DpiScale::from_dpi(q.active_dpi);
                        let x = scale.px_to_dip(i32::from(lparam.0 as i16));
                        let y = scale.px_to_dip(i32::from((lparam.0 >> 16) as i16));
                        let track = !q.tracking_leave;
                        q.tracking_leave = true;
                        ([x, y], track)
                    };
                    if need_track {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&raw mut tme).is_err() {
                            queue.borrow_mut().tracking_leave = false;
                        }
                    }
                    queue.borrow_mut().push(OverlayInputEvent::PointerMove(pt));
                    return LRESULT(0);
                }
                WM_MOUSELEAVE => {
                    let mut q = queue.borrow_mut();
                    q.tracking_leave = false;
                    q.push(OverlayInputEvent::PointerLeave);
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let mut q = queue.borrow_mut();
                    let scale = DpiScale::from_dpi(q.active_dpi);
                    let x = scale.px_to_dip(i32::from(lparam.0 as i16));
                    let y = scale.px_to_dip(i32::from((lparam.0 >> 16) as i16));
                    q.push(OverlayInputEvent::MouseDown([x, y]));
                    return LRESULT(0);
                }
                WM_LBUTTONUP => {
                    let mut q = queue.borrow_mut();
                    let scale = DpiScale::from_dpi(q.active_dpi);
                    let x = scale.px_to_dip(i32::from(lparam.0 as i16));
                    let y = scale.px_to_dip(i32::from((lparam.0 >> 16) as i16));
                    q.push(OverlayInputEvent::MouseUp([x, y]));
                    return LRESULT(0);
                }
                WM_RBUTTONUP => {
                    let mut q = queue.borrow_mut();
                    let scale = DpiScale::from_dpi(q.active_dpi);
                    let x = scale.px_to_dip(i32::from(lparam.0 as i16));
                    let y = scale.px_to_dip(i32::from((lparam.0 >> 16) as i16));
                    q.push(OverlayInputEvent::RightUp([x, y]));
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    let delta = (wparam.0 >> 16) as i16;
                    let mut pt = POINT {
                        x: lparam.0 as i16 as i32,
                        y: (lparam.0 >> 16) as i16 as i32,
                    };
                    let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &raw mut pt);
                    let mut q = queue.borrow_mut();
                    let scale = DpiScale::from_dpi(q.active_dpi);
                    q.push(OverlayInputEvent::Wheel {
                        point_dip: [scale.px_to_dip(pt.x), scale.px_to_dip(pt.y)],
                        delta,
                    });
                    return LRESULT(0);
                }
                WM_KEYDOWN => {
                    let vk = (wparam.0 & 0xFFFF) as u16;
                    queue.borrow_mut().push(OverlayInputEvent::KeyDown(vk));
                    return LRESULT(0);
                }
                WM_CAPTURECHANGED => {
                    let mut q = queue.borrow_mut();
                    if !q.releasing_capture {
                        q.push(OverlayInputEvent::CaptureLost);
                    }
                    return LRESULT(0);
                }
                WM_DPICHANGED => {
                    let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as u32;
                    let mut q = queue.borrow_mut();
                    let active = new_dpi.max(96);
                    q.active_dpi = active;
                    q.push(OverlayInputEvent::DpiChanged(active));
                    return LRESULT(0);
                }
                _ if is_glass_theme_message(msg, wparam, lparam) => {
                    queue.borrow_mut().push(OverlayInputEvent::SettingsChanged);
                }
                WM_CLOSE => {
                    queue.borrow_mut().push(OverlayInputEvent::CloseRequested);
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    let mut q = queue.borrow_mut();
                    q.destroyed = true;
                    q.push(OverlayInputEvent::Destroyed);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    return LRESULT(0);
                }
                _ => {}
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }))
    .unwrap_or_else(|_| {
        af_diagnostics::warning("AF-HOST-014", "wave3_overlay_wndproc_panic");
        LRESULT(0)
    })
}

/// 任务栏贴边锚定的沿边对齐方式。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub(in crate::native) enum AnchorAlign {
    Center,
    End,
    Cursor,
}

/// 贴合任务栏外沿展开弹窗的完整定位上下文。
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)]
pub(in crate::native) struct PopupPlacement {
    pub trigger_rect: RECT,
    pub taskbar_rect: RECT,
    pub edge: TaskbarEdge,
    pub align: AnchorAlign,
}

impl Eq for PopupPlacement {}

/// 根据显示器全矩形与工作区差值反推托盘图标对应的任务栏停靠边及真实边缘。
/// 自动隐藏（差值全 0）时按触发点距离显示器哪条边最近回退至 `trigger_rect`。
#[allow(dead_code)]
pub(in crate::native) fn infer_tray_placement(
    trigger_rect: RECT,
    mon_rect: RECT,
    work_area: RECT,
) -> PopupPlacement {
    let bottom_gap = mon_rect.bottom.saturating_sub(work_area.bottom).max(0);
    let top_gap = work_area.top.saturating_sub(mon_rect.top).max(0);
    let left_gap = work_area.left.saturating_sub(mon_rect.left).max(0);
    let right_gap = mon_rect.right.saturating_sub(work_area.right).max(0);

    let (edge, taskbar_rect) = if bottom_gap > 0
        && bottom_gap >= top_gap
        && bottom_gap >= left_gap
        && bottom_gap >= right_gap
    {
        (
            TaskbarEdge::Bottom,
            RECT {
                left: mon_rect.left,
                top: work_area.bottom,
                right: mon_rect.right,
                bottom: mon_rect.bottom,
            },
        )
    } else if top_gap > 0 && top_gap >= left_gap && top_gap >= right_gap {
        (
            TaskbarEdge::Top,
            RECT {
                left: mon_rect.left,
                top: mon_rect.top,
                right: mon_rect.right,
                bottom: work_area.top,
            },
        )
    } else if left_gap > 0 && left_gap >= right_gap {
        (
            TaskbarEdge::Left,
            RECT {
                left: mon_rect.left,
                top: mon_rect.top,
                right: work_area.left,
                bottom: mon_rect.bottom,
            },
        )
    } else if right_gap > 0 {
        (
            TaskbarEdge::Right,
            RECT {
                left: work_area.right,
                top: mon_rect.top,
                right: mon_rect.right,
                bottom: mon_rect.bottom,
            },
        )
    } else {
        let cx = (i64::from(trigger_rect.left) + i64::from(trigger_rect.right)) / 2;
        let cy = (i64::from(trigger_rect.top) + i64::from(trigger_rect.bottom)) / 2;
        let dist_bottom = (i64::from(mon_rect.bottom) - cy).abs();
        let dist_top = (cy - i64::from(mon_rect.top)).abs();
        let dist_left = (cx - i64::from(mon_rect.left)).abs();
        let dist_right = (i64::from(mon_rect.right) - cx).abs();
        let fallback_edge =
            if dist_bottom <= dist_top && dist_bottom <= dist_left && dist_bottom <= dist_right {
                TaskbarEdge::Bottom
            } else if dist_top <= dist_left && dist_top <= dist_right {
                TaskbarEdge::Top
            } else if dist_left <= dist_right {
                TaskbarEdge::Left
            } else {
                TaskbarEdge::Right
            };
        (fallback_edge, trigger_rect)
    };

    PopupPlacement {
        trigger_rect,
        taskbar_rect,
        edge,
        align: AnchorAlign::End,
    }
}

/// 浮层锚定策略（贴合任务栏顶边、下拉展开、自动顶/底锚定或子菜单左右翻转）。
#[derive(Clone, Copy, Debug)]
pub(super) enum PopupAnchor {
    /// 贴合任务栏边缘展开，放不下时自动翻转至任务栏对侧并夹取至工作区。
    #[allow(dead_code)]
    TaskbarEdge {
        placement: PopupPlacement,
        gap_px: i32,
    },
    /// 下拉子层左对齐触发器下方展开，底部空间不足自动翻转至上方。
    #[allow(dead_code)]
    Dropdown { trigger_rect: RECT, gap_px: i32 },
    /// 以屏幕坐标点锚定，`prefer_above = None` 时按工作区上下半区与剩余空间自动选择。
    Point {
        point: POINT,
        gap_px: i32,
        prefer_above: Option<bool>,
    },
    /// 以屏幕锚点矩形居中向上/向下展开。
    #[allow(dead_code)]
    RectVertical {
        anchor: RECT,
        gap_px: i32,
        prefer_above: Option<bool>,
    },
    /// 子菜单相对父项矩形水平展开（默认向右，右侧空间不足自动向左翻转）。
    Submenu {
        parent_item_rect: RECT,
        overlap_px: i32,
    },
}

/// 纯函数：根据锚点、尺寸与显示器工作区计算最终屏幕矩形，保证不越界。
pub(super) fn compute_popup_rect(
    anchor: PopupAnchor,
    width_px: i32,
    height_px: i32,
    work_area: RECT,
    margin_px: i32,
) -> RECT {
    let w = width_px.max(1);
    let h = height_px.max(1);
    let m = margin_px.max(0);
    let min_x = work_area.left.saturating_add(m);
    let work_right_limit = work_area.right.saturating_sub(m);
    let max_x = work_right_limit.saturating_sub(w).max(min_x);
    let min_y = work_area.top.saturating_add(m);
    let work_bottom_limit = work_area.bottom.saturating_sub(m);
    let max_y = work_bottom_limit.saturating_sub(h).max(min_y);

    let (raw_x, raw_y) = match anchor {
        PopupAnchor::TaskbarEdge { placement, gap_px } => {
            let g = gap_px.max(0);
            let tr = placement.trigger_rect;
            let tb = placement.taskbar_rect;
            let align_x = || match placement.align {
                AnchorAlign::Center => tr
                    .left
                    .saturating_add(tr.right.saturating_sub(tr.left) / 2)
                    .saturating_sub(w / 2),
                AnchorAlign::End => tr.right.saturating_sub(w),
                AnchorAlign::Cursor => tr.left,
            };
            let align_y = || match placement.align {
                AnchorAlign::Center => tr
                    .top
                    .saturating_add(tr.bottom.saturating_sub(tr.top) / 2)
                    .saturating_sub(h / 2),
                AnchorAlign::End => tr.bottom.saturating_sub(h),
                AnchorAlign::Cursor => tr.top,
            };
            match placement.edge {
                TaskbarEdge::Bottom => {
                    let y_above = tb.top.saturating_sub(g).saturating_sub(h);
                    let y_below = tb.bottom.saturating_add(g);
                    let fits_above = tb
                        .top
                        .checked_sub(g)
                        .and_then(|v| v.checked_sub(h))
                        .is_some_and(|top| top >= min_y);
                    let fits_below = y_below
                        .checked_add(h)
                        .is_some_and(|bottom| bottom <= work_bottom_limit);
                    let y = if fits_above || !fits_below {
                        y_above
                    } else {
                        y_below
                    };
                    (align_x(), y)
                }
                TaskbarEdge::Top => {
                    let y_below = tb.bottom.saturating_add(g);
                    let y_above = tb.top.saturating_sub(g).saturating_sub(h);
                    let fits_below = y_below
                        .checked_add(h)
                        .is_some_and(|bottom| bottom <= work_bottom_limit);
                    let fits_above = tb
                        .top
                        .checked_sub(g)
                        .and_then(|v| v.checked_sub(h))
                        .is_some_and(|top| top >= min_y);
                    let y = if fits_below || !fits_above {
                        y_below
                    } else {
                        y_above
                    };
                    (align_x(), y)
                }
                TaskbarEdge::Left => {
                    let x_right = tb.right.saturating_add(g);
                    let x_left = tb.left.saturating_sub(g).saturating_sub(w);
                    let fits_right = x_right
                        .checked_add(w)
                        .is_some_and(|right| right <= work_right_limit);
                    let fits_left = tb
                        .left
                        .checked_sub(g)
                        .and_then(|v| v.checked_sub(w))
                        .is_some_and(|left| left >= min_x);
                    let x = if fits_right || !fits_left {
                        x_right
                    } else {
                        x_left
                    };
                    (x, align_y())
                }
                TaskbarEdge::Right => {
                    let x_left = tb.left.saturating_sub(g).saturating_sub(w);
                    let x_right = tb.right.saturating_add(g);
                    let fits_left = tb
                        .left
                        .checked_sub(g)
                        .and_then(|v| v.checked_sub(w))
                        .is_some_and(|left| left >= min_x);
                    let fits_right = x_right
                        .checked_add(w)
                        .is_some_and(|right| right <= work_right_limit);
                    let x = if fits_left || !fits_right {
                        x_left
                    } else {
                        x_right
                    };
                    (x, align_y())
                }
            }
        }
        PopupAnchor::Dropdown {
            trigger_rect,
            gap_px,
        } => {
            let g = gap_px.max(0);
            let y_below = trigger_rect.bottom.saturating_add(g);
            let y_above = trigger_rect.top.saturating_sub(g).saturating_sub(h);
            let fits_below = y_below
                .checked_add(h)
                .is_some_and(|bottom| bottom <= work_bottom_limit);
            let fits_above = trigger_rect
                .top
                .checked_sub(g)
                .and_then(|v| v.checked_sub(h))
                .is_some_and(|top| top >= min_y);
            let y = if fits_below || !fits_above {
                y_below
            } else {
                y_above
            };
            (trigger_rect.left, y)
        }
        PopupAnchor::Point {
            point,
            gap_px,
            prefer_above,
        } => {
            let g = gap_px.max(0);
            let work_mid_y = work_area
                .top
                .saturating_add(work_area.bottom.saturating_sub(work_area.top) / 2);
            let fits_above = point.y.saturating_sub(g).saturating_sub(h) >= min_y;
            let fits_below = point.y.saturating_add(g).saturating_add(h) <= work_bottom_limit;
            let open_above = match prefer_above {
                Some(true) => fits_above || !fits_below,
                Some(false) => !fits_below && fits_above,
                None => {
                    if point.y >= work_mid_y {
                        fits_above || !fits_below
                    } else {
                        !fits_below && fits_above
                    }
                }
            };
            let y = if open_above {
                point.y.saturating_sub(g).saturating_sub(h)
            } else {
                point.y.saturating_add(g)
            };
            let x = if point.x.saturating_add(w) <= work_right_limit {
                point.x
            } else {
                point.x.saturating_sub(w)
            };
            (x, y)
        }
        PopupAnchor::RectVertical {
            anchor: rect,
            gap_px,
            prefer_above,
        } => {
            let g = gap_px.max(0);
            let cx = rect
                .left
                .saturating_add(rect.right.saturating_sub(rect.left) / 2);
            let cy = rect
                .top
                .saturating_add(rect.bottom.saturating_sub(rect.top) / 2);
            let work_mid_y = work_area
                .top
                .saturating_add(work_area.bottom.saturating_sub(work_area.top) / 2);
            let fits_above = rect.top.saturating_sub(g).saturating_sub(h) >= min_y;
            let fits_below = rect.bottom.saturating_add(g).saturating_add(h) <= work_bottom_limit;
            let open_above = match prefer_above {
                Some(true) => fits_above || !fits_below,
                Some(false) => !fits_below && fits_above,
                None => {
                    if cy >= work_mid_y {
                        fits_above || !fits_below
                    } else {
                        !fits_below && fits_above
                    }
                }
            };
            let y = if open_above {
                rect.top.saturating_sub(g).saturating_sub(h)
            } else {
                rect.bottom.saturating_add(g)
            };
            (cx.saturating_sub(w / 2), y)
        }
        PopupAnchor::Submenu {
            parent_item_rect,
            overlap_px,
        } => {
            let ov = overlap_px.max(0);
            let right_x = parent_item_rect.right.saturating_sub(ov);
            let left_x = parent_item_rect.left.saturating_add(ov).saturating_sub(w);
            let x = if right_x.saturating_add(w) <= work_right_limit {
                right_x
            } else if left_x >= min_x {
                left_x
            } else {
                right_x
            };
            (x, parent_item_rect.top.saturating_sub(ov))
        }
    };

    let left = raw_x.clamp(min_x, max_x);
    let top = raw_y.clamp(min_y, max_y);
    RECT {
        left,
        top,
        right: left.saturating_add(w),
        bottom: top.saturating_add(h),
    }
}

/// 查询点所在显示器的 `(rcMonitor, rcWork, dpi)`。
pub(in crate::native) fn monitor_work_area_and_dpi(point: POINT) -> (RECT, RECT, u32) {
    // SAFETY: 只读查询显示器几何与有效 DPI。
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mon_rect, work_rect) = if GetMonitorInfoW(monitor, &raw mut info).as_bool() {
            (info.rcMonitor, info.rcWork)
        } else {
            let fallback = RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            };
            (fallback, fallback)
        };
        let mut dpi_x = 96_u32;
        let mut dpi_y = 96_u32;
        let dpi = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y)
            .is_ok()
            && dpi_x >= 96
        {
            dpi_x
        } else {
            GetDpiForWindow(GetDesktopWindow()).max(96)
        };
        (mon_rect, work_rect, dpi)
    }
}

/// 统一绘制全部独立玻璃表面底板（唯一复用 `af_widgets::SurfaceFrame`，无重复内描边叠加）。
pub(in crate::native) fn draw_overlay_surface(
    frame: &mut Frame<'_>,
    bounds: DipRect,
    corner_radius: f32,
    skin: &Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) -> SurfaceFrameLayout {
    draw_overlay_surface_padded(
        frame,
        bounds,
        corner_radius,
        0.0,
        skin,
        backdrop_active,
        overlay_opacity,
    )
}

/// 同 `draw_overlay_surface`，并允许指定内容内边距以直接返回 `SurfaceFrameLayout`。
pub(in crate::native) fn draw_overlay_surface_padded(
    frame: &mut Frame<'_>,
    bounds: DipRect,
    corner_radius: f32,
    padding_dip: f32,
    skin: &Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) -> SurfaceFrameLayout {
    SurfaceFrame::new(bounds)
        .material(&skin.surface_card)
        .native_backdrop(backdrop_active)
        .overlay_opacity(overlay_opacity)
        .corner_radius(corner_radius)
        .padding(padding_dip)
        .draw(frame, skin)
}

pub(super) const fn rect_equal(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: RECT = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1032,
    };

    #[test]
    fn point_anchor_opens_upward_near_bottom_taskbar_and_clamps_right_edge() {
        let r = compute_popup_rect(
            PopupAnchor::Point {
                point: POINT { x: 1860, y: 1020 },
                gap_px: 6,
                prefer_above: None,
            },
            240,
            260,
            WORK,
            4,
        );
        assert!(r.bottom <= 1020);
        assert!(r.right <= WORK.right - 4);
        assert!(r.left >= WORK.left + 4);
        assert!(r.top >= WORK.top + 4);
    }

    #[test]
    fn point_anchor_opens_downward_near_top_taskbar() {
        let r = compute_popup_rect(
            PopupAnchor::Point {
                point: POINT { x: 200, y: 48 },
                gap_px: 6,
                prefer_above: None,
            },
            220,
            200,
            WORK,
            4,
        );
        assert_eq!(r.top, 54);
        assert_eq!(r.left, 200);
    }

    #[test]
    fn submenu_flips_left_when_right_space_insufficient() {
        let parent_item = RECT {
            left: 1680,
            top: 400,
            right: 1900,
            bottom: 432,
        };
        let r = compute_popup_rect(
            PopupAnchor::Submenu {
                parent_item_rect: parent_item,
                overlap_px: 4,
            },
            240,
            180,
            WORK,
            4,
        );
        assert!(r.right <= parent_item.left + 4);
        assert!(r.left >= WORK.left + 4);
    }

    #[test]
    fn rect_vertical_centers_and_clamps_within_work_area() {
        let anchor = RECT {
            left: 10,
            top: 980,
            right: 90,
            bottom: 1028,
        };
        let r = compute_popup_rect(
            PopupAnchor::RectVertical {
                anchor,
                gap_px: 8,
                prefer_above: Some(true),
            },
            320,
            200,
            WORK,
            6,
        );
        assert_eq!(r.left, 6);
        assert_eq!(r.bottom, 972);
    }

    #[test]
    fn taskbar_edge_bottom_center_anchors_to_taskbar_top_even_when_trigger_floats() {
        let taskbar = RECT {
            left: 0,
            top: 1032,
            right: 1920,
            bottom: 1080,
        };
        let floating_hover_btn = RECT {
            left: 700,
            top: 944,
            right: 740,
            bottom: 984,
        };
        let r = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: floating_hover_btn,
                    taskbar_rect: taskbar,
                    edge: TaskbarEdge::Bottom,
                    align: AnchorAlign::Center,
                },
                gap_px: 6,
            },
            320,
            240,
            WORK,
            6,
        );
        assert_eq!(r.bottom, taskbar.top - 6);
        assert_eq!(r.left, 720 - 160);
        assert_eq!(r.right, 720 + 160);
    }

    #[test]
    fn taskbar_edge_bottom_end_and_cursor_align_and_clamp() {
        let taskbar = RECT {
            left: 0,
            top: 1032,
            right: 1920,
            bottom: 1080,
        };
        let tray_near_right = RECT {
            left: 1892,
            top: 1040,
            right: 1918,
            bottom: 1072,
        };
        let end_r = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: tray_near_right,
                    taskbar_rect: taskbar,
                    edge: TaskbarEdge::Bottom,
                    align: AnchorAlign::End,
                },
                gap_px: 6,
            },
            320,
            280,
            WORK,
            6,
        );
        assert_eq!(end_r.right, WORK.right - 6);
        assert_eq!(end_r.bottom, taskbar.top - 6);

        let cursor_r = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: 500,
                        top: 1040,
                        right: 540,
                        bottom: 1072,
                    },
                    taskbar_rect: taskbar,
                    edge: TaskbarEdge::Bottom,
                    align: AnchorAlign::Cursor,
                },
                gap_px: 6,
            },
            200,
            180,
            WORK,
            6,
        );
        assert_eq!(cursor_r.left, 500);
        assert_eq!(cursor_r.bottom, taskbar.top - 6);
    }

    #[test]
    fn taskbar_edge_top_left_right_mirror_and_flip_when_space_insufficient() {
        let full = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        // Bottom 空间不足时翻至任务栏下方。
        let bottom_flipped = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: 600,
                        top: 80,
                        right: 640,
                        bottom: 120,
                    },
                    taskbar_rect: RECT {
                        left: 0,
                        top: 80,
                        right: 1920,
                        bottom: 128,
                    },
                    edge: TaskbarEdge::Bottom,
                    align: AnchorAlign::Center,
                },
                gap_px: 6,
            },
            240,
            200,
            full,
            6,
        );
        assert_eq!(bottom_flipped.top, 134);

        // Top 正常贴下沿，下方不足时翻至上方。
        let top_work = RECT {
            left: 0,
            top: 48,
            right: 1920,
            bottom: 1080,
        };
        let top_normal = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: 600,
                        top: 4,
                        right: 640,
                        bottom: 44,
                    },
                    taskbar_rect: RECT {
                        left: 0,
                        top: 0,
                        right: 1920,
                        bottom: 48,
                    },
                    edge: TaskbarEdge::Top,
                    align: AnchorAlign::Center,
                },
                gap_px: 6,
            },
            240,
            200,
            top_work,
            6,
        );
        assert_eq!(top_normal.top, 54);
        assert_eq!(top_normal.left, 500);

        let top_flipped = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: 600,
                        top: 900,
                        right: 640,
                        bottom: 940,
                    },
                    taskbar_rect: RECT {
                        left: 0,
                        top: 900,
                        right: 1920,
                        bottom: 948,
                    },
                    edge: TaskbarEdge::Top,
                    align: AnchorAlign::Center,
                },
                gap_px: 6,
            },
            240,
            200,
            full,
            6,
        );
        assert_eq!(top_flipped.bottom, 894);

        // Left 正常贴右沿，右侧不足时翻至左侧。
        let left_work = RECT {
            left: 48,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let left_normal = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: 4,
                        top: 500,
                        right: 44,
                        bottom: 540,
                    },
                    taskbar_rect: RECT {
                        left: 0,
                        top: 0,
                        right: 48,
                        bottom: 1080,
                    },
                    edge: TaskbarEdge::Left,
                    align: AnchorAlign::Center,
                },
                gap_px: 6,
            },
            240,
            200,
            left_work,
            6,
        );
        assert_eq!(left_normal.left, 54);
        assert_eq!(left_normal.top, 420);

        let left_flipped = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: 1700,
                        top: 500,
                        right: 1740,
                        bottom: 540,
                    },
                    taskbar_rect: RECT {
                        left: 1700,
                        top: 0,
                        right: 1748,
                        bottom: 1080,
                    },
                    edge: TaskbarEdge::Left,
                    align: AnchorAlign::Center,
                },
                gap_px: 6,
            },
            240,
            200,
            full,
            6,
        );
        assert_eq!(left_flipped.right, 1694);

        // Right 正常贴左沿（底对齐），左侧不足时翻至右侧。
        let right_work = RECT {
            left: 0,
            top: 0,
            right: 1872,
            bottom: 1080,
        };
        let right_normal = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: 1876,
                        top: 900,
                        right: 1916,
                        bottom: 940,
                    },
                    taskbar_rect: RECT {
                        left: 1872,
                        top: 0,
                        right: 1920,
                        bottom: 1080,
                    },
                    edge: TaskbarEdge::Right,
                    align: AnchorAlign::End,
                },
                gap_px: 6,
            },
            240,
            200,
            right_work,
            6,
        );
        assert_eq!(right_normal.right, 1866);
        assert_eq!(right_normal.bottom, 940);

        let right_flipped = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: 100,
                        top: 400,
                        right: 140,
                        bottom: 440,
                    },
                    taskbar_rect: RECT {
                        left: 100,
                        top: 0,
                        right: 148,
                        bottom: 1080,
                    },
                    edge: TaskbarEdge::Right,
                    align: AnchorAlign::Center,
                },
                gap_px: 6,
            },
            240,
            200,
            full,
            6,
        );
        assert_eq!(right_flipped.left, 154);
    }

    #[test]
    fn negative_monitor_coordinates_and_oversized_popup_clamp_safely() {
        let neg_work = RECT {
            left: -1920,
            top: -1080,
            right: 0,
            bottom: -48,
        };
        let neg_taskbar = RECT {
            left: -1920,
            top: -48,
            right: 0,
            bottom: 0,
        };
        let r = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: -1910,
                        top: -40,
                        right: -1870,
                        bottom: -8,
                    },
                    taskbar_rect: neg_taskbar,
                    edge: TaskbarEdge::Bottom,
                    align: AnchorAlign::Center,
                },
                gap_px: 6,
            },
            320,
            240,
            neg_work,
            6,
        );
        assert_eq!(r.left, neg_work.left + 6);
        assert_eq!(r.bottom, neg_taskbar.top - 6);

        let oversized = compute_popup_rect(
            PopupAnchor::TaskbarEdge {
                placement: PopupPlacement {
                    trigger_rect: RECT {
                        left: -1000,
                        top: -40,
                        right: -960,
                        bottom: -8,
                    },
                    taskbar_rect: neg_taskbar,
                    edge: TaskbarEdge::Bottom,
                    align: AnchorAlign::Center,
                },
                gap_px: 6,
            },
            2400,
            1600,
            neg_work,
            6,
        );
        assert_eq!(oversized.left, neg_work.left + 6);
        assert_eq!(oversized.top, neg_work.top + 6);
        assert_eq!(oversized.right, neg_work.left + 6 + 2400);
        assert_eq!(oversized.bottom, neg_work.top + 6 + 1600);
    }

    #[test]
    fn dropdown_expands_down_and_flips_up_near_bottom() {
        let top_trigger = RECT {
            left: 120,
            top: 100,
            right: 360,
            bottom: 132,
        };
        let down = compute_popup_rect(
            PopupAnchor::Dropdown {
                trigger_rect: top_trigger,
                gap_px: 4,
            },
            260,
            180,
            WORK,
            6,
        );
        assert_eq!(down.left, 120);
        assert_eq!(down.top, 136);

        let bottom_trigger = RECT {
            left: 1800,
            top: 940,
            right: 1900,
            bottom: 972,
        };
        let up = compute_popup_rect(
            PopupAnchor::Dropdown {
                trigger_rect: bottom_trigger,
                gap_px: 4,
            },
            260,
            180,
            WORK,
            6,
        );
        assert_eq!(up.right, WORK.right - 6);
        assert_eq!(up.bottom, 936);
    }

    #[test]
    fn infer_tray_placement_handles_fixed_edges_and_auto_hide_fallback() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let dummy = RECT {
            left: 1800,
            top: 1044,
            right: 1824,
            bottom: 1068,
        };

        let p_bottom = infer_tray_placement(
            dummy,
            mon,
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1032,
            },
        );
        assert_eq!(p_bottom.edge, TaskbarEdge::Bottom);
        assert_eq!(p_bottom.align, AnchorAlign::End);
        assert_eq!(p_bottom.taskbar_rect.top, 1032);
        assert_eq!(p_bottom.taskbar_rect.bottom, 1080);

        let p_top = infer_tray_placement(
            dummy,
            mon,
            RECT {
                left: 0,
                top: 48,
                right: 1920,
                bottom: 1080,
            },
        );
        assert_eq!(p_top.edge, TaskbarEdge::Top);
        assert_eq!(p_top.taskbar_rect.top, 0);
        assert_eq!(p_top.taskbar_rect.bottom, 48);

        let p_left = infer_tray_placement(
            dummy,
            mon,
            RECT {
                left: 64,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
        );
        assert_eq!(p_left.edge, TaskbarEdge::Left);
        assert_eq!(p_left.taskbar_rect.left, 0);
        assert_eq!(p_left.taskbar_rect.right, 64);

        let p_right = infer_tray_placement(
            dummy,
            mon,
            RECT {
                left: 0,
                top: 0,
                right: 1856,
                bottom: 1080,
            },
        );
        assert_eq!(p_right.edge, TaskbarEdge::Right);
        assert_eq!(p_right.taskbar_rect.left, 1856);
        assert_eq!(p_right.taskbar_rect.right, 1920);

        // 自动隐藏（mon == work_area）：回退到 trigger_rect，并按最近边识别停靠方向。
        let auto_bottom_trigger = RECT {
            left: 1700,
            top: 1050,
            right: 1732,
            bottom: 1078,
        };
        let auto_bottom = infer_tray_placement(auto_bottom_trigger, mon, mon);
        assert_eq!(auto_bottom.edge, TaskbarEdge::Bottom);
        assert_eq!(auto_bottom.taskbar_rect, auto_bottom_trigger);
        assert_eq!(auto_bottom.align, AnchorAlign::End);

        let auto_top_trigger = RECT {
            left: 1700,
            top: 4,
            right: 1732,
            bottom: 32,
        };
        let auto_top = infer_tray_placement(auto_top_trigger, mon, mon);
        assert_eq!(auto_top.edge, TaskbarEdge::Top);
        assert_eq!(auto_top.taskbar_rect, auto_top_trigger);

        let auto_left_trigger = RECT {
            left: 4,
            top: 520,
            right: 32,
            bottom: 552,
        };
        let auto_left = infer_tray_placement(auto_left_trigger, mon, mon);
        assert_eq!(auto_left.edge, TaskbarEdge::Left);
        assert_eq!(auto_left.taskbar_rect, auto_left_trigger);

        let auto_right_trigger = RECT {
            left: 1888,
            top: 520,
            right: 1916,
            bottom: 552,
        };
        let auto_right = infer_tray_placement(auto_right_trigger, mon, mon);
        assert_eq!(auto_right.edge, TaskbarEdge::Right);
        assert_eq!(auto_right.taskbar_rect, auto_right_trigger);
    }

    #[test]
    fn should_destroy_hidden_respects_visibility_hwnd_and_idle_duration() {
        let t0 = Instant::now();
        let max_idle = Duration::from_secs(5);

        // 可见不销毁
        assert!(!should_destroy_hidden(
            true,
            true,
            Some(t0),
            t0 + Duration::from_secs(10),
            max_idle
        ));
        // 无句柄不销毁
        assert!(!should_destroy_hidden(
            false,
            false,
            Some(t0),
            t0 + Duration::from_secs(10),
            max_idle
        ));
        // 未记录隐藏时间不销毁
        assert!(!should_destroy_hidden(
            false,
            true,
            None,
            t0 + Duration::from_secs(10),
            max_idle
        ));
        // 未满时长不销毁
        assert!(!should_destroy_hidden(
            false,
            true,
            Some(t0),
            t0 + Duration::from_secs(4),
            max_idle
        ));
        // 满时长销毁
        assert!(should_destroy_hidden(
            false,
            true,
            Some(t0),
            t0 + max_idle,
            max_idle
        ));
        assert!(should_destroy_hidden(
            false,
            true,
            Some(t0),
            t0 + Duration::from_secs(12),
            max_idle
        ));
    }

    #[test]
    fn popup_motion_opens_closes_interrupts_and_respects_reduced_policy() {
        let t0 = Instant::now();
        let mut motion = PopupMotion::new(MotionPolicy::Standard);
        assert!(motion.is_hidden());
        assert!(!motion.is_animating());

        // 打开：130ms cubic ease-out，位移 6 DIP -> 0 DIP
        motion.open_at(t0);
        assert!(motion.is_animating());
        assert!(!motion.is_closing());
        let (p0, anim0) = motion.step(t0);
        assert_eq!(p0, 0.0);
        assert!(anim0);
        assert_eq!(motion.slide_offset_px(POPUP_OPEN_SLIDE_DIP, 1.0), 6);

        let (p_mid, anim_mid) = motion.step(t0 + Duration::from_millis(65));
        assert!(anim_mid);
        // cubic ease-out 在中点 u=0.5 为 1 - 0.5^3 = 0.875
        assert!((p_mid - 0.875).abs() < 0.02, "expected ~0.875, got {p_mid}");
        assert!(motion.slide_offset_px(POPUP_OPEN_SLIDE_DIP, 1.0) <= 1);

        let (p_done, anim_done) = motion.step(t0 + POPUP_OPEN_DURATION);
        assert_eq!(p_done, 1.0);
        assert!(!anim_done);
        assert_eq!(motion.slide_offset_px(POPUP_OPEN_SLIDE_DIP, 1.0), 0);

        // 关闭：100ms cubic ease-in，位移 0 -> 5 DIP，结束回到 hidden
        let tc0 = t0 + Duration::from_millis(200);
        motion.close_at(tc0);
        assert!(motion.is_closing());
        assert!(motion.is_animating());
        let (c_mid, c_anim) = motion.step(tc0 + Duration::from_millis(50));
        assert!(c_anim);
        // cubic ease-in 在中点 u=0.5 为 1 - 0.5^3 = 0.875
        assert!((c_mid - 0.875).abs() < 0.02, "expected ~0.875, got {c_mid}");
        let (c_end, c_end_anim) = motion.step(tc0 + POPUP_CLOSE_DURATION);
        assert_eq!(c_end, 0.0);
        assert!(!c_end_anim);
        assert!(motion.is_hidden());
        assert_eq!(motion.slide_offset_px(POPUP_CLOSE_SLIDE_DIP, 1.0), 5);

        // 中途打断反向：打开 30ms 后立即关闭，再在半途重新打开不跳变
        let ti0 = tc0 + Duration::from_millis(200);
        motion.open_at(ti0);
        let (p_part, _) = motion.step(ti0 + Duration::from_millis(30));
        assert!(p_part > 0.1 && p_part < 0.9);
        motion.close_at(ti0 + Duration::from_millis(30));
        assert!(motion.is_closing());
        let (p_rev_start, _) = motion.step(ti0 + Duration::from_millis(30));
        assert!((p_rev_start - p_part).abs() < 1e-4);
        let (p_rev_mid, _) = motion.step(ti0 + Duration::from_millis(50));
        assert!(p_rev_mid < p_part);
        motion.open_at(ti0 + Duration::from_millis(50));
        assert!(!motion.is_closing());
        let (p_reopen_start, _) = motion.step(ti0 + Duration::from_millis(50));
        assert!((p_reopen_start - p_rev_mid).abs() < 1e-4);

        // Reduced 策略立即 snap 到 1 / 0
        let mut reduced = PopupMotion::new(MotionPolicy::Reduced);
        reduced.open_at(t0);
        assert_eq!(reduced.progress(), 1.0);
        assert!(!reduced.is_animating());
        reduced.close_at(t0);
        assert!(reduced.is_hidden());
        assert_eq!(reduced.progress(), 0.0);
    }
}
