//! 桌面卡片共享宿主底座（`DesktopCardShell`）：
//! 统一封装 `desktop_card` 与 `timer_card` 共用的 Win11 原生玻璃窗口生命周期、
//! 8 向缩放与多卡磁吸状态机、多屏 DPI 夹取、全遮挡暂停/瞬时唤醒及 GPU 丢失退避恢复，
//! 保证两张桌面卡片体验 100% 一致且零重复实现。

use std::{
    cell::RefCell,
    collections::VecDeque,
    time::{Duration, Instant},
};

use af_contract::settings::{BackdropPreference, DesktopCardPlacement, PluginAccentOverride};
use af_motion::MotionClock;
use af_render::{DpiScale, Frame, Paint, Rect as DipRect, with_alpha};
use af_skin::Skin;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*,
        },
    },
    core::{BOOL, Error, PCWSTR},
};

use crate::native::{
    backdrop::{
        self, GlassBackdropState, GlassWindowSpec, glass_class_background_brush,
        glass_window_styles,
    },
    desktop_card::{
        EDGE_SNAP_THRESHOLD_DIP, PEER_CARD_GAP_DIP, PixelRect, ResizeEdge, ResizeSizeBoundsDip,
        SnappedEdges, apply_resize_rect_with_peers, avoid_peer_overlap_rect,
        clamp_rect_to_work_area, hit_resize_edge, primary_dpi, primary_work_area,
        snap_drag_rect_with_peers,
    },
    gpu_context::{PresentOutcome, SharedGpuContext},
    preferences::Preferences,
};

pub(in crate::native) const MAX_FAILURE_WARNINGS: u32 = 3;
pub(in crate::native) const MAX_RECENT_SAVED: usize = 8;
const SURFACE_RETRY_THRESHOLD: u32 = 4;
const MAX_RECREATE_FAILURES: u32 = 2;
const GPU_RECOVERY_RETRY_STEPS_MS: [u64; 5] = [500, 1_000, 2_000, 5_000, 15_000];
pub(in crate::native) const DEFAULT_GPU_RECOVERY_POLL_MS: u32 = 500;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum RecoveryClearReason {
    None,
    GpuGenerationChanged,
    BackoffElapsed,
}

pub(in crate::native) fn recovery_retry_delay(attempt: u32) -> Duration {
    let idx = (attempt.saturating_sub(1) as usize).min(GPU_RECOVERY_RETRY_STEPS_MS.len() - 1);
    Duration::from_millis(GPU_RECOVERY_RETRY_STEPS_MS[idx])
}

pub(in crate::native) fn remaining_delay_ms(
    target: Option<Instant>,
    now: Instant,
    fallback_ms: u32,
) -> u32 {
    target.map_or(fallback_ms.max(1), |at| {
        (at.saturating_duration_since(now)
            .as_millis()
            .min(u128::from(u32::MAX)) as u32)
            .max(1)
    })
}

/// 判定 GPU 初始化失败或表面挂起态是否应自动清零并触发重建：
/// - 若 `gpu.generation()` 递增且允许恢复，立即清零重试；
/// - 否则在退避时间到达且 GPU 允许恢复时重试，避免永久锁死黑卡。
pub(in crate::native) fn evaluate_gpu_recovery(
    failed_or_suspended: bool,
    last_gpu_generation: u64,
    current_gpu_generation: u64,
    gpu_device_lost: bool,
    can_attempt_recovery: bool,
    retry_after: Option<Instant>,
    now: Instant,
) -> RecoveryClearReason {
    if !failed_or_suspended || gpu_device_lost || !can_attempt_recovery {
        return RecoveryClearReason::None;
    }
    if current_gpu_generation != last_gpu_generation {
        return RecoveryClearReason::GpuGenerationChanged;
    }
    if retry_after.is_none_or(|at| now >= at) {
        return RecoveryClearReason::BackoffElapsed;
    }
    RecoveryClearReason::None
}

/// 桌面卡片表面渲染器统一接口，供 `DesktopCardShell` 统一管理创建、尺寸同步、显存裁剪与销毁顺序。
pub(in crate::native) trait CardRenderer: Sized {
    fn create(
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<Self, String>;
    fn size_px(&self) -> [u32; 2];
    fn device_generation(&self) -> u64;
    fn resize(&mut self, gpu: &SharedGpuContext, width: u32, height: u32);
    fn release_targets(&mut self);
    fn release_scratch(&mut self);
}

#[derive(Clone, Copy)]
pub(in crate::native) struct DragState {
    pub start_cursor: POINT,
    pub start_rect: RECT,
    pub moved: bool,
}

#[derive(Clone, Copy)]
pub(in crate::native) struct ResizeState {
    pub edge: ResizeEdge,
    pub start_cursor: POINT,
    pub start_rect: RECT,
    pub work_area: PixelRect,
    pub dpi: u32,
    pub moved: bool,
}

/// 桌面卡片窗口线程共享交互与窗口事件状态（由 `DesktopCardShell` 与 `dispatch_card_wndproc` 共同维护）。
pub(in crate::native) struct ShellWindowEvents {
    pub paint: bool,
    pub resized: Option<[u32; 2]>,
    pub dpi: Option<u32>,
    pub active_dpi: u32,
    pub card_size_dip: [f32; 2],
    pub settings_changed: bool,
    pub display_changed: bool,
    pub pointer_dip: Option<[f32; 2]>,
    pub hover_resize_edge: Option<ResizeEdge>,
    pub tracking_leave: bool,
    pub wheel_events: Vec<([f32; 2], i16)>,
    pub drag: Option<DragState>,
    pub resize: Option<ResizeState>,
    pub peer_rects: Vec<PixelRect>,
    pub snapped_edges: SnappedEdges,
    pub persist_placement: bool,
    pub context_menu: Option<POINT>,
    pub close_hidden: bool,
    pub destroyed: bool,
    pub resize_bounds: ResizeSizeBoundsDip,
}

impl ShellWindowEvents {
    pub(in crate::native) fn new(
        card_size_dip: [f32; 2],
        peer_rects: Vec<PixelRect>,
        resize_bounds: ResizeSizeBoundsDip,
    ) -> Self {
        Self {
            paint: false,
            resized: None,
            dpi: None,
            active_dpi: 96,
            card_size_dip,
            settings_changed: false,
            display_changed: false,
            pointer_dip: None,
            hover_resize_edge: None,
            tracking_leave: false,
            wheel_events: Vec::new(),
            drag: None,
            resize: None,
            peer_rects,
            snapped_edges: SnappedEdges::default(),
            persist_placement: false,
            context_menu: None,
            close_hidden: false,
            destroyed: false,
            resize_bounds,
        }
    }
}

/// 堆分配并通过 `GWLP_USERDATA` 绑定至窗口过程，保证 `WM_DESTROY` 可在 `HWND` 销毁前同步释放 `wgpu::Surface`。
pub(in crate::native) struct SharedCardWindowState<E, R> {
    pub shell: RefCell<ShellWindowEvents>,
    pub extra: RefCell<E>,
    pub renderer: RefCell<Option<R>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum LeftDownOutcome {
    /// 命中卡片内部控件并需要 `SetCapture`。
    ControlCaptured,
    /// 未命中内部控件，交由共享底座按 8 向缩放热区或自由拖动处理。
    FallbackToShell,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum DoubleClickOutcome {
    /// 命中卡片内部控件并需要 `SetCapture`。
    ControlCaptured,
    /// 需要取消当前拖动/缩放并释放捕获（如双击封面）。
    CancelDragAndRelease,
    /// 无需额外处理。
    Ignore,
}

/// 各桌面卡片在共享 `dispatch_card_wndproc` 中的轻量业务交互钩子。
pub(in crate::native) trait CardInputHooks<E> {
    /// 是否存在卡片内部活跃鼠标捕获（如进度条拖拽），用于在 `Esc` 时取消并释放捕获。
    fn has_active_capture(_extra: &E) -> bool {
        false
    }

    /// 指针命中卡片内部控件时返回 `true`（抑制 8 向缩放光标与热区）。
    fn is_over_control(extra: &E, shell: &ShellWindowEvents, dip: [f32; 2]) -> bool;

    /// 非缩放区域且非控件时是否需要手型光标（如媒体卡可点击跳转歌词行）。
    fn wants_hand_cursor(_extra: &E, _dip: Option<[f32; 2]>) -> bool {
        false
    }

    /// 鼠标在非拖动/非缩放态移动：更新控件悬停态并在需要重绘时置 `shell.paint = true`；
    /// 返回 `true` 表示命中了卡片控件（抑制 8 向缩放边热区）。
    fn on_hover_move(
        extra: &mut E,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
        was_outside: bool,
    ) -> bool;

    /// 鼠标离开窗口时清理卡片专属悬停态。
    fn on_mouse_leave(extra: &mut E, shell: &mut ShellWindowEvents, had_pointer: bool);

    /// 左键按下时优先测试卡片内部控件。
    fn on_left_down(extra: &mut E, shell: &mut ShellWindowEvents, dip: [f32; 2])
    -> LeftDownOutcome;

    /// 共享底座启动自由拖动时的通知钩子（如记录歌词点击候选）。
    fn on_drag_started(_extra: &mut E, _shell: &ShellWindowEvents, _dip: [f32; 2]) {}

    /// 左键双击钩子。
    fn on_left_double_click(
        _extra: &mut E,
        _shell: &mut ShellWindowEvents,
        _dip: [f32; 2],
    ) -> DoubleClickOutcome {
        DoubleClickOutcome::Ignore
    }

    /// 左键松开钩子：`drag_moved` 为 `Some(moved)` 表示刚结束一次拖拽。
    fn on_left_up(
        extra: &mut E,
        shell: &mut ShellWindowEvents,
        dip: [f32; 2],
        drag_moved: Option<bool>,
    );

    /// 按 Esc / 失捕获 / 系统取消交互时清理卡片专属按下状态。
    fn on_cancel_interaction(extra: &mut E, shell: &mut ShellWindowEvents);
}

/// 统一桌面卡片窗口过程分发器：托管无边框玻璃非客户区、8 向缩放与多卡磁吸、拖拽、DPI 切换、
/// Esc/失捕获回滚及严格 RAII `WM_DESTROY` 表面释放。
///
/// # Safety
/// 仅能从注册为 `SharedCardWindowState<E, R>` 的桌面卡片窗口过程调用，且窗口销毁前 `GWLP_USERDATA` 已清零。
pub(in crate::native) unsafe fn dispatch_card_wndproc<E, R, H: CardInputHooks<E>>(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    panic_code: &'static str,
    panic_event: &'static str,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(res) = backdrop::handle_glass_nc_message(hwnd, message, wparam, lparam, true) {
            return res;
        }
        // SAFETY: `GWLP_USERDATA` 指向 `DesktopCardShell::state` 堆分配实例，仅在窗口线程访问且销毁前已清零。
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SharedCardWindowState<E, R>;
            match message {
                WM_NCHITTEST => return LRESULT(HTCLIENT as isize),
                WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
                WM_SETCURSOR => {
                    if (lparam.0 & 0xFFFF) as u32 == HTCLIENT && !ptr.is_null() {
                        let (edge, hand) = {
                            let shell = (*ptr).shell.borrow();
                            let extra = (*ptr).extra.borrow();
                            if let Some(resize) = shell.resize {
                                (Some(resize.edge), false)
                            } else if shell.drag.is_some() {
                                (None, false)
                            } else {
                                let mut pt = POINT::default();
                                if GetCursorPos(&raw mut pt).is_ok()
                                    && ScreenToClient(hwnd, &raw mut pt).as_bool()
                                {
                                    let scale = DpiScale::from_dpi(shell.active_dpi);
                                    let dip = [scale.px_to_dip(pt.x), scale.px_to_dip(pt.y)];
                                    if H::is_over_control(&extra, &shell, dip) {
                                        (None, false)
                                    } else if let Some(edge) =
                                        hit_resize_edge(shell.card_size_dip, dip)
                                    {
                                        (Some(edge), false)
                                    } else {
                                        (None, H::wants_hand_cursor(&extra, Some(dip)))
                                    }
                                } else {
                                    let hand = shell.hover_resize_edge.is_none()
                                        && H::wants_hand_cursor(&extra, shell.pointer_dip);
                                    (shell.hover_resize_edge, hand)
                                }
                            }
                        };
                        let cursor_id = match edge {
                            Some(ResizeEdge::Left | ResizeEdge::Right) => IDC_SIZEWE,
                            Some(ResizeEdge::Top | ResizeEdge::Bottom) => IDC_SIZENS,
                            Some(ResizeEdge::TopLeft | ResizeEdge::BottomRight) => IDC_SIZENWSE,
                            Some(ResizeEdge::TopRight | ResizeEdge::BottomLeft) => IDC_SIZENESW,
                            None if hand => IDC_HAND,
                            None => IDC_ARROW,
                        };
                        if let Ok(cursor) = LoadCursorW(None, cursor_id) {
                            SetCursor(Some(cursor));
                        }
                        return LRESULT(1);
                    }
                }
                WM_PAINT => {
                    let _ = ValidateRect(Some(hwnd), None);
                    if !ptr.is_null() {
                        (*ptr).shell.borrow_mut().paint = true;
                    }
                    return LRESULT(0);
                }
                WM_MOUSEMOVE => {
                    let mut need_track = false;
                    let mut move_to = None;
                    let mut resize_to: Option<PixelRect> = None;
                    if !ptr.is_null() {
                        let x = (lparam.0 & 0xFFFF) as i16 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                        let mut shell_guard = (*ptr).shell.borrow_mut();
                        let shell = &mut *shell_guard;
                        let scale = DpiScale::from_dpi(shell.active_dpi);
                        let dip = [scale.px_to_dip_f32(x), scale.px_to_dip_f32(y)];
                        let was_outside = shell.pointer_dip.is_none();
                        shell.pointer_dip = Some(dip);

                        if shell.drag.is_none() && shell.resize.is_none() {
                            let mut extra = (*ptr).extra.borrow_mut();
                            let over_control =
                                H::on_hover_move(&mut extra, shell, dip, was_outside);
                            shell.hover_resize_edge = if over_control {
                                None
                            } else {
                                hit_resize_edge(shell.card_size_dip, dip)
                            };
                        }
                        if !shell.tracking_leave {
                            shell.tracking_leave = true;
                            need_track = true;
                        }

                        let mut active_snapped = None;
                        if let Some(resize) = shell.resize.as_mut() {
                            let mut pt = POINT::default();
                            if GetCursorPos(&raw mut pt).is_ok() {
                                let dx = pt.x - resize.start_cursor.x;
                                let dy = pt.y - resize.start_cursor.y;
                                if dx != 0 || dy != 0 {
                                    resize.moved = true;
                                }
                                let alt_down = GetAsyncKeyState(VK_MENU.0 as i32) < 0;
                                let dpi_scale = DpiScale::from_dpi(resize.dpi);
                                let threshold_px = if alt_down {
                                    0
                                } else {
                                    dpi_scale.dip_to_px(EDGE_SNAP_THRESHOLD_DIP)
                                };
                                let peer_gap_px = dpi_scale.dip_to_px(PEER_CARD_GAP_DIP);
                                let (snapped_rect, next_snapped) = apply_resize_rect_with_peers(
                                    resize.start_rect.into(),
                                    resize.edge,
                                    dx,
                                    dy,
                                    resize.work_area,
                                    &shell.peer_rects,
                                    resize.dpi,
                                    threshold_px,
                                    peer_gap_px,
                                    shell.resize_bounds,
                                );
                                active_snapped = Some(next_snapped);
                                resize_to = Some(snapped_rect);
                            }
                        } else if let Some(drag) = shell.drag.as_mut() {
                            let mut pt = POINT::default();
                            if GetCursorPos(&raw mut pt).is_ok() {
                                let dx = pt.x - drag.start_cursor.x;
                                let dy = pt.y - drag.start_cursor.y;
                                let cx_drag = GetSystemMetrics(SM_CXDRAG).max(0);
                                let cy_drag = GetSystemMetrics(SM_CYDRAG).max(0);
                                if drag.moved
                                    || dx.saturating_abs() > cx_drag
                                    || dy.saturating_abs() > cy_drag
                                {
                                    drag.moved = true;
                                    let raw_left = drag.start_rect.left.saturating_add(dx);
                                    let raw_top = drag.start_rect.top.saturating_add(dy);
                                    let raw_w =
                                        drag.start_rect.right.saturating_sub(drag.start_rect.left);
                                    let raw_h =
                                        drag.start_rect.bottom.saturating_sub(drag.start_rect.top);
                                    let (_, work_rect, mon_dpi) =
                                        crate::native::overlays::surface::monitor_work_area_and_dpi(
                                            pt,
                                        );
                                    let alt_down = GetAsyncKeyState(VK_MENU.0 as i32) < 0;
                                    let dpi_scale = DpiScale::from_dpi(mon_dpi);
                                    let threshold_px = if alt_down {
                                        0
                                    } else {
                                        dpi_scale.dip_to_px(EDGE_SNAP_THRESHOLD_DIP)
                                    };
                                    let peer_gap_px = dpi_scale.dip_to_px(PEER_CARD_GAP_DIP);
                                    let (snapped, next_snapped) = snap_drag_rect_with_peers(
                                        PixelRect {
                                            left: raw_left,
                                            top: raw_top,
                                            right: raw_left.saturating_add(raw_w),
                                            bottom: raw_top.saturating_add(raw_h),
                                        },
                                        work_rect.into(),
                                        &shell.peer_rects,
                                        threshold_px,
                                        peer_gap_px,
                                    );
                                    active_snapped = Some(next_snapped);
                                    move_to = Some((snapped.left, snapped.top));
                                }
                            }
                        }

                        if let Some(next_snapped) = active_snapped
                            && next_snapped != shell.snapped_edges
                        {
                            shell.snapped_edges = next_snapped;
                            shell.paint = true;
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
                    if let Some(r) = resize_to {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            r.left,
                            r.top,
                            (r.right - r.left).max(1),
                            (r.bottom - r.top).max(1),
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    } else if let Some((nx, ny)) = move_to {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            nx,
                            ny,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    return LRESULT(0);
                }
                WM_MOUSELEAVE => {
                    if !ptr.is_null() {
                        let mut shell = (*ptr).shell.borrow_mut();
                        let mut extra = (*ptr).extra.borrow_mut();
                        shell.tracking_leave = false;
                        let had_pointer = shell.pointer_dip.take().is_some();
                        shell.hover_resize_edge = None;
                        H::on_mouse_leave(&mut extra, &mut shell, had_pointer);
                    }
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    if !ptr.is_null() {
                        // WM_MOUSEWHEEL 的 lparam 为屏幕坐标，必须先经 ScreenToClient 转客户区再折算 DIP。
                        let mut pt = POINT {
                            x: (lparam.0 & 0xFFFF) as i16 as i32,
                            y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                        };
                        if ScreenToClient(hwnd, &raw mut pt).as_bool() {
                            let mut shell = (*ptr).shell.borrow_mut();
                            let scale = DpiScale::from_dpi(shell.active_dpi);
                            let dip = [scale.px_to_dip(pt.x), scale.px_to_dip(pt.y)];
                            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                            if delta != 0 {
                                shell.wheel_events.push((dip, delta));
                            }
                        }
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let mut capture = false;
                    if !ptr.is_null() {
                        let x = (lparam.0 & 0xFFFF) as i16 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                        let mut shell_guard = (*ptr).shell.borrow_mut();
                        let shell = &mut *shell_guard;
                        let mut extra = (*ptr).extra.borrow_mut();
                        let scale = DpiScale::from_dpi(shell.active_dpi);
                        let dip = [scale.px_to_dip_f32(x), scale.px_to_dip_f32(y)];
                        match H::on_left_down(&mut extra, shell, dip) {
                            LeftDownOutcome::ControlCaptured => {
                                shell.pointer_dip = Some(dip);
                                capture = true;
                            }
                            LeftDownOutcome::FallbackToShell => {
                                shell.pointer_dip = Some(dip);
                                if let Some(edge) = hit_resize_edge(shell.card_size_dip, dip) {
                                    let mut cursor = POINT::default();
                                    let mut rect = RECT::default();
                                    if GetCursorPos(&raw mut cursor).is_ok()
                                        && GetWindowRect(hwnd, &raw mut rect).is_ok()
                                    {
                                        let (_, work_area) = monitor_info_for_window(hwnd);
                                        shell.resize = Some(ResizeState {
                                            edge,
                                            start_cursor: cursor,
                                            start_rect: rect,
                                            work_area,
                                            dpi: shell.active_dpi.max(96),
                                            moved: false,
                                        });
                                        capture = true;
                                    }
                                } else {
                                    let mut cursor = POINT::default();
                                    let mut rect = RECT::default();
                                    if GetCursorPos(&raw mut cursor).is_ok()
                                        && GetWindowRect(hwnd, &raw mut rect).is_ok()
                                    {
                                        shell.drag = Some(DragState {
                                            start_cursor: cursor,
                                            start_rect: rect,
                                            moved: false,
                                        });
                                        H::on_drag_started(&mut extra, shell, dip);
                                        capture = true;
                                    }
                                }
                            }
                        }
                    }
                    if capture {
                        SetCapture(hwnd);
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONDBLCLK => {
                    let mut capture = false;
                    let mut release = false;
                    if !ptr.is_null() {
                        let x = (lparam.0 & 0xFFFF) as i16 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                        let mut shell = (*ptr).shell.borrow_mut();
                        let mut extra = (*ptr).extra.borrow_mut();
                        let scale = DpiScale::from_dpi(shell.active_dpi);
                        let dip = [scale.px_to_dip_f32(x), scale.px_to_dip_f32(y)];
                        match H::on_left_double_click(&mut extra, &mut shell, dip) {
                            DoubleClickOutcome::ControlCaptured => {
                                shell.pointer_dip = Some(dip);
                                capture = true;
                            }
                            DoubleClickOutcome::CancelDragAndRelease => {
                                shell.pointer_dip = Some(dip);
                                shell.drag = None;
                                shell.resize = None;
                                if shell.snapped_edges.any() {
                                    shell.snapped_edges = SnappedEdges::default();
                                    shell.paint = true;
                                }
                                release = true;
                            }
                            DoubleClickOutcome::Ignore => {}
                        }
                    }
                    if capture {
                        SetCapture(hwnd);
                    } else if release && GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONUP => {
                    // 必须在 ReleaseCapture 前读取并消费状态：ReleaseCapture 会同步触发 WM_CAPTURECHANGED。
                    if !ptr.is_null() {
                        let x = (lparam.0 & 0xFFFF) as i16 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                        let mut shell_guard = (*ptr).shell.borrow_mut();
                        let shell = &mut *shell_guard;
                        let mut extra = (*ptr).extra.borrow_mut();
                        let scale = DpiScale::from_dpi(shell.active_dpi);
                        let dip = [scale.px_to_dip_f32(x), scale.px_to_dip_f32(y)];
                        if let Some(resize) = shell.resize.take()
                            && resize.moved
                        {
                            shell.persist_placement = true;
                        }
                        let drag_moved = shell.drag.take().map(|drag| {
                            if drag.moved {
                                shell.persist_placement = true;
                            }
                            drag.moved
                        });
                        H::on_left_up(&mut extra, shell, dip, drag_moved);
                        if shell.snapped_edges.any() {
                            shell.snapped_edges = SnappedEdges::default();
                            shell.paint = true;
                        }
                    }
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                    return LRESULT(0);
                }
                WM_KEYDOWN => {
                    if (wparam.0 & 0xFFFF) as u16 == VK_ESCAPE.0 && !ptr.is_null() {
                        let (rollback, had_capture) = {
                            let mut shell = (*ptr).shell.borrow_mut();
                            let mut extra = (*ptr).extra.borrow_mut();
                            let drag_rect = shell.drag.take().map(|d| d.start_rect);
                            let resize_rect = shell.resize.take().map(|r| r.start_rect);
                            let rect = drag_rect.or(resize_rect);
                            let active_capture = H::has_active_capture(&extra);
                            if rect.is_some() || active_capture {
                                shell.persist_placement = false;
                                shell.snapped_edges = SnappedEdges::default();
                                shell.paint = true;
                                H::on_cancel_interaction(&mut extra, &mut shell);
                            } else if shell.snapped_edges.any() {
                                shell.snapped_edges = SnappedEdges::default();
                                shell.paint = true;
                            }
                            (rect, active_capture)
                        };
                        if (rollback.is_some() || had_capture) && GetCapture() == hwnd {
                            let _ = ReleaseCapture();
                        }
                        if let Some(start_rect) = rollback {
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                start_rect.left,
                                start_rect.top,
                                (start_rect.right - start_rect.left).max(1),
                                (start_rect.bottom - start_rect.top).max(1),
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                        return LRESULT(0);
                    }
                }
                WM_CAPTURECHANGED | WM_CANCELMODE => {
                    let mut rollback = None;
                    if !ptr.is_null() {
                        let mut shell = (*ptr).shell.borrow_mut();
                        let mut extra = (*ptr).extra.borrow_mut();
                        H::on_cancel_interaction(&mut extra, &mut shell);
                        if let Some(resize) = shell.resize.take() {
                            shell.persist_placement = false;
                            shell.snapped_edges = SnappedEdges::default();
                            shell.paint = true;
                            if resize.moved {
                                rollback = Some(resize.start_rect);
                            }
                        }
                        if let Some(drag) = shell.drag.take() {
                            shell.persist_placement = false;
                            shell.snapped_edges = SnappedEdges::default();
                            shell.paint = true;
                            if drag.moved {
                                rollback = Some(drag.start_rect);
                            }
                        } else if shell.snapped_edges.any() {
                            shell.snapped_edges = SnappedEdges::default();
                            shell.paint = true;
                        }
                    }
                    if let Some(start_rect) = rollback {
                        // 捕获丢失或系统取消时回滚至拖动/缩放起点，绝不落盘半途坐标。
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            start_rect.left,
                            start_rect.top,
                            (start_rect.right - start_rect.left).max(1),
                            (start_rect.bottom - start_rect.top).max(1),
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    return LRESULT(0);
                }
                WM_EXITSIZEMOVE => {
                    if !ptr.is_null() {
                        (*ptr).shell.borrow_mut().persist_placement = true;
                    }
                    return LRESULT(0);
                }
                WM_RBUTTONUP => {
                    if !ptr.is_null() {
                        let mut pt = POINT {
                            x: (lparam.0 & 0xFFFF) as i16 as i32,
                            y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                        };
                        if ClientToScreen(hwnd, &raw mut pt).as_bool() {
                            (*ptr).shell.borrow_mut().context_menu = Some(pt);
                        }
                    }
                    return LRESULT(0);
                }
                WM_CONTEXTMENU => {
                    if !ptr.is_null() {
                        let raw_x = (lparam.0 & 0xFFFF) as i16 as i32;
                        let raw_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                        let pt = if raw_x == -1 && raw_y == -1 {
                            let mut rect = RECT::default();
                            if GetWindowRect(hwnd, &raw mut rect).is_ok() {
                                Some(POINT {
                                    x: (rect.left + rect.right) / 2,
                                    y: (rect.top + rect.bottom) / 2,
                                })
                            } else {
                                None
                            }
                        } else {
                            Some(POINT { x: raw_x, y: raw_y })
                        };
                        if let Some(pt) = pt {
                            (*ptr).shell.borrow_mut().context_menu = Some(pt);
                        }
                    }
                    return LRESULT(0);
                }
                WM_SIZE => {
                    if !ptr.is_null() {
                        let w = (lparam.0 & 0xFFFF) as u32;
                        let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                        if w > 0 && h > 0 {
                            (*ptr).shell.borrow_mut().resized = Some([w, h]);
                        }
                    }
                    return LRESULT(0);
                }
                WM_DPICHANGED => {
                    let new_dpi = (wparam.0 & 0xFFFF) as u32;
                    let suggested = lparam.0 as *const RECT;
                    let suggested_rect = (!suggested.is_null()).then(|| *suggested);
                    if let Some(r) = suggested_rect {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            r.left,
                            r.top,
                            (r.right - r.left).max(1),
                            (r.bottom - r.top).max(1),
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    if !ptr.is_null() && new_dpi > 0 {
                        let mut shell = (*ptr).shell.borrow_mut();
                        shell.dpi = Some(new_dpi);
                        shell.active_dpi = new_dpi;
                        if let Some(drag) = shell.drag.as_mut() {
                            let mut cursor = POINT::default();
                            if GetCursorPos(&raw mut cursor).is_ok() {
                                drag.start_cursor = cursor;
                            }
                            let mut actual_rect = RECT::default();
                            if GetWindowRect(hwnd, &raw mut actual_rect).is_ok() {
                                drag.start_rect = actual_rect;
                            } else if let Some(r) = suggested_rect {
                                drag.start_rect = r;
                            }
                        }
                        if let Some(resize) = shell.resize.as_mut() {
                            resize.dpi = new_dpi;
                            resize.work_area = monitor_info_for_window(hwnd).1;
                        }
                        shell.paint = true;
                    }
                    return LRESULT(0);
                }
                WM_DISPLAYCHANGE => {
                    if !ptr.is_null() {
                        let mut shell = (*ptr).shell.borrow_mut();
                        shell.display_changed = true;
                        shell.paint = true;
                    }
                    return LRESULT(0);
                }
                msg if backdrop::is_glass_theme_message(msg, wparam, lparam) => {
                    if !ptr.is_null() {
                        (*ptr).shell.borrow_mut().settings_changed = true;
                    }
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    if !ptr.is_null() {
                        (*ptr).shell.borrow_mut().close_hidden = true;
                    }
                    return LRESULT(0);
                }
                WM_DESTROY => {
                    if !ptr.is_null() {
                        (*ptr).shell.borrow_mut().destroyed = true;
                        if let Ok(mut renderer) = (*ptr).renderer.try_borrow_mut() {
                            *renderer = None;
                        }
                    }
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    return LRESULT(0);
                }
                _ => {}
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
    }))
    .unwrap_or_else(|_| {
        af_diagnostics::warning(panic_code, panic_event);
        LRESULT(0)
    })
}

/// 单轮排空的共享窗口事件快照。
#[derive(Default)]
pub(in crate::native) struct DrainedShellEvents {
    pub destroyed: bool,
    pub close_hidden: bool,
    pub pointer_dip: Option<[f32; 2]>,
    pub wheel_events: Vec<([f32; 2], i16)>,
    pub is_dragging: bool,
    pub is_resizing: bool,
    pub persist_placement: bool,
    pub reapply_system: bool,
    pub display_changed: bool,
    pub context_menu: Option<POINT>,
}

/// `DesktopCardShell::prepare_sync_gate` 返回的前置调度态。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum SyncGate {
    /// 卡片已禁用（若存在窗口已自动销毁）。
    Disabled,
    /// 本轮跳过渲染（如关闭隐藏、GPU 丢失或初始化退避中），携带建议唤醒延迟。
    Skip(Option<u32>),
    /// 窗口尚未创建且允许立即初始化。
    NeedCreate,
    /// 窗口就绪，可进入事件排空与同步。
    Ready(HWND),
}

/// `DesktopCardShell::update_visibility_and_occlusion` 返回的可见性/全遮挡状态。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum OcclusionState {
    /// 窗口隐藏或最小化（已释放离屏留存目标并停帧）。
    Hidden,
    /// 非置顶窗口被全屏或不透明窗口 100% 遮挡（保留 HWND 与 SwapChain、零绘制）。
    Occluded,
    /// 窗口可见且未全遮挡；`woke_from_occlusion` 为 `true` 表示刚从全遮挡态瞬时唤醒。
    Visible { woke_from_occlusion: bool },
}

/// `DesktopCardShell::prepare_render` 返回的绘制准备结果。
#[derive(Clone, Copy, Debug)]
pub(in crate::native) enum FramePrep {
    Ready { size_px: [u32; 2], dt: f32 },
    Skip { next_wake_delay_ms: Option<u32> },
}

/// `DesktopCardShell::finish_present` 返回的提交结果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum PresentFinish {
    Presented,
    Deferred { next_wake_delay_ms: Option<u32> },
}

/// 桌面卡片共享宿主底座：集中管理玻璃窗口生命周期、拖动/8 向缩放磁吸、多屏夹取、全遮挡态与 GPU 恢复。
pub(in crate::native) struct DesktopCardShell<E, R: CardRenderer> {
    pub card_id: &'static str,
    pub warn_code: &'static str,
    pub hwnd: Option<HWND>,
    pub state: Option<Box<SharedCardWindowState<E, R>>>,
    pub init_failed: bool,
    pub init_retry_count: u32,
    pub recreate_after: Option<Instant>,
    pub last_gpu_generation: u64,
    pub present_failures: u32,
    pub surface_retry_count: u32,
    pub surface_retry_after: Option<Instant>,
    pub surface_occluded: bool,
    pub surface_suspended: bool,
    pub suspend_retry_count: u32,
    pub recreate_failures: u32,
    pub dpi: u32,
    pub display_id: String,
    pub pinned: bool,
    pub theme_override: Option<String>,
    pub backdrop_override: Option<BackdropPreference>,
    pub accent_override: PluginAccentOverride,
    pub ambient_cover_glow: bool,
    pub show_mini_spectrum: bool,
    pub immersive_mode: bool,
    pub close_hidden: bool,
    pub window_hidden: bool,
    pub occluded: bool,
    pub last_prefs_desktop_cards: Vec<DesktopCardPlacement>,
    pub recent_saved: VecDeque<DesktopCardPlacement>,
    pub last_saved_placement: Option<DesktopCardPlacement>,
    pub backdrop: GlassBackdropState,
    pub overlay_opacity: f32,
    pub skin: Option<Skin>,
    pub motion_clock: MotionClock,
    pub wheel_accum: i32,
    pub peer_rects: Vec<PixelRect>,
    pub snapped_edges: SnappedEdges,
    pub animating: bool,
    pub dirty: bool,
    pub resize_bounds: ResizeSizeBoundsDip,
    pub initial_size_dip: [f32; 2],
}

impl<E, R: CardRenderer> DesktopCardShell<E, R> {
    pub(in crate::native) fn new(
        card_id: &'static str,
        warn_code: &'static str,
        resize_bounds: ResizeSizeBoundsDip,
        initial_size_dip: [f32; 2],
    ) -> Self {
        Self {
            card_id,
            warn_code,
            hwnd: None,
            state: None,
            init_failed: false,
            init_retry_count: 0,
            recreate_after: None,
            last_gpu_generation: 0,
            present_failures: 0,
            surface_retry_count: 0,
            surface_retry_after: None,
            surface_occluded: false,
            surface_suspended: false,
            suspend_retry_count: 0,
            recreate_failures: 0,
            dpi: 96,
            display_id: String::new(),
            pinned: false,
            theme_override: None,
            backdrop_override: None,
            accent_override: PluginAccentOverride::FollowGlobal,
            ambient_cover_glow: false,
            show_mini_spectrum: false,
            immersive_mode: false,
            close_hidden: false,
            window_hidden: false,
            occluded: false,
            last_prefs_desktop_cards: Vec::new(),
            recent_saved: VecDeque::new(),
            last_saved_placement: None,
            backdrop: GlassBackdropState::default(),
            overlay_opacity: 0.0,
            skin: None,
            motion_clock: MotionClock::new(),
            wheel_accum: 0,
            peer_rects: Vec::new(),
            snapped_edges: SnappedEdges::default(),
            animating: false,
            dirty: false,
            resize_bounds,
            initial_size_dip,
        }
    }

    pub(in crate::native) const fn is_pinned(&self) -> bool {
        self.pinned
    }

    pub(in crate::native) const fn hwnd(&self) -> Option<HWND> {
        self.hwnd
    }

    pub(in crate::native) fn set_peer_rects(&mut self, peers: Vec<PixelRect>) {
        if self.peer_rects == peers {
            return;
        }
        self.peer_rects = peers;
        if let Some(state) = self.state.as_ref() {
            state.shell.borrow_mut().peer_rects = self.peer_rects.clone();
        }
    }

    pub(in crate::native) fn is_dragging(&self) -> bool {
        self.state.as_ref().is_some_and(|s| {
            let shell = s.shell.borrow();
            shell.drag.is_some() || shell.resize.is_some()
        })
    }

    pub(in crate::native) fn window_rect(&self) -> Option<RECT> {
        let hwnd = self.hwnd?;
        if self.window_hidden
            || self
                .state
                .as_ref()
                .is_some_and(|s| s.shell.borrow().destroyed)
        {
            return None;
        }
        // SAFETY: 仅只读查询当前线程存活且可见窗口的屏幕边界。
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                return None;
            }
            let mut rect = RECT::default();
            GetWindowRect(hwnd, &raw mut rect).ok().map(|()| rect)
        }
    }

    pub(in crate::native) fn monitor_rect(&self) -> Option<RECT> {
        let hwnd = self.hwnd?;
        // SAFETY: 只读查询当前卡片所在显示器物理边界。
        unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(monitor, &raw mut info)
                .as_bool()
                .then_some(info.rcMonitor)
        }
    }

    /// 取消进行中的拖动、缩放或内部交互捕获（如进度条拖拽）并回滚至起点矩形（供全局 `Esc` 保底调用）。
    pub(in crate::native) fn cancel_drag(
        &mut self,
        clear_extra: impl FnOnce(&mut E) -> bool,
    ) -> bool {
        let (Some(hwnd), Some(state)) = (self.hwnd, self.state.as_ref()) else {
            return false;
        };
        let (rollback, cleared_extra) = {
            let mut shell = state.shell.borrow_mut();
            let drag_rect = shell.drag.take().map(|d| d.start_rect);
            let resize_rect = shell.resize.take().map(|r| r.start_rect);
            let rect = drag_rect.or(resize_rect);
            let mut extra = state.extra.borrow_mut();
            let cleared = clear_extra(&mut extra);
            if rect.is_some() || cleared {
                shell.persist_placement = false;
                shell.snapped_edges = SnappedEdges::default();
            }
            (rect, cleared)
        };
        if rollback.is_none() && !cleared_extra {
            return false;
        }
        self.snapped_edges = SnappedEdges::default();
        // SAFETY: 仅在仍由本窗口持有捕获时释放，并恢复操作开始前窗口位置与尺寸。
        unsafe {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            if let Some(start_rect) = rollback {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    start_rect.left,
                    start_rect.top,
                    (start_rect.right - start_rect.left).max(1),
                    (start_rect.bottom - start_rect.top).max(1),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        self.dirty = true;
        true
    }

    pub(in crate::native) fn clear_surface_backoff(&mut self) {
        self.surface_retry_count = 0;
        self.surface_retry_after = None;
        self.surface_occluded = false;
        self.surface_suspended = false;
        self.suspend_retry_count = 0;
        self.recreate_failures = 0;
    }

    pub(in crate::native) fn release_scratch(&mut self) {
        if let Some(state) = self.state.as_ref()
            && let Ok(mut renderer) = state.renderer.try_borrow_mut()
            && let Some(r) = renderer.as_mut()
        {
            r.release_scratch();
        }
    }

    pub(in crate::native) fn release_targets(&mut self) {
        if let Some(state) = self.state.as_ref()
            && let Ok(mut renderer) = state.renderer.try_borrow_mut()
            && let Some(r) = renderer.as_mut()
        {
            r.release_targets();
        }
    }

    pub(in crate::native) fn release_gpu_surface(&mut self) {
        if let Some(state) = self.state.as_ref()
            && let Ok(mut renderer) = state.renderer.try_borrow_mut()
        {
            *renderer = None;
        }
        self.init_failed = false;
        self.init_retry_count = 0;
        self.recreate_after = None;
        self.clear_surface_backoff();
        self.dirty = true;
    }

    /// 严格 RAII 销毁：先释放 `wgpu::Surface` / 渲染器，再清零 `GWLP_USERDATA` 并 `DestroyWindow`。
    pub(in crate::native) fn destroy(&mut self) {
        if let Some(state) = self.state.as_ref() {
            *state.renderer.borrow_mut() = None;
        }
        let expected_ptr = self
            .state
            .as_deref()
            .map_or(0, |s| s as *const SharedCardWindowState<E, R> as isize);
        if let Some(hwnd) = self.hwnd.take() {
            // SAFETY: 已释放渲染表面与 GPU 资源；核验用户数据归属并清零后销毁当前线程创建的 HWND。
            unsafe {
                if IsWindow(Some(hwnd)).as_bool() {
                    if expected_ptr != 0 && GetWindowLongPtrW(hwnd, GWLP_USERDATA) == expected_ptr {
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    }
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
        self.state = None;
        self.backdrop.reset();
        self.skin = None;
        self.last_prefs_desktop_cards.clear();
        self.recent_saved.clear();
        self.last_saved_placement = None;
        self.close_hidden = false;
        self.window_hidden = false;
        self.occluded = false;
        self.clear_surface_backoff();
        self.animating = false;
        self.dirty = false;
        self.motion_clock.reset();
        self.wheel_accum = 0;
        self.snapped_edges = SnappedEdges::default();
    }

    pub(in crate::native) fn refresh_dpi(&mut self, hwnd: HWND) {
        // SAFETY: 读取窗口当前所在显示器的真实 DPI。
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        self.dpi = dpi;
        if let Some(state) = self.state.as_ref() {
            state.shell.borrow_mut().active_dpi = dpi;
        }
    }

    pub(in crate::native) fn consume_pending_resize(&mut self, gpu: &SharedGpuContext) {
        let resized = self
            .state
            .as_ref()
            .and_then(|s| s.shell.borrow_mut().resized.take());
        if let Some([w, h]) = resized
            && let Some(state) = self.state.as_ref()
            && let Some(renderer) = state.renderer.borrow_mut().as_mut()
        {
            renderer.resize(gpu, w, h);
        }
    }

    pub(in crate::native) fn card_size_px(&self) -> Option<[u32; 2]> {
        self.state
            .as_ref()
            .and_then(|s| s.renderer.borrow().as_ref().map(CardRenderer::size_px))
    }

    /// 统一处理 `enabled` 关闭、GPU 初始化失败退避恢复、`close_hidden` 与懒创建门槛。
    pub(in crate::native) fn prepare_sync_gate(
        &mut self,
        gpu: &SharedGpuContext,
        enabled: bool,
        now: Instant,
    ) -> SyncGate {
        if !enabled {
            self.init_failed = false;
            self.init_retry_count = 0;
            self.recreate_after = None;
            self.close_hidden = false;
            if self.hwnd.is_some() {
                self.destroy();
            }
            return SyncGate::Disabled;
        }

        let gpu_gen = gpu.generation();
        let gpu_lost = gpu.is_device_lost();
        let can_recover = gpu.can_attempt_recovery(now);
        if self.init_failed {
            match evaluate_gpu_recovery(
                true,
                self.last_gpu_generation,
                gpu_gen,
                gpu_lost,
                can_recover,
                self.recreate_after,
                now,
            ) {
                RecoveryClearReason::GpuGenerationChanged => {
                    self.init_failed = false;
                    self.init_retry_count = 0;
                    self.recreate_after = None;
                    self.clear_surface_backoff();
                }
                RecoveryClearReason::BackoffElapsed => {
                    self.init_failed = false;
                    self.recreate_after = None;
                    self.clear_surface_backoff();
                }
                RecoveryClearReason::None => {
                    if self.hwnd.is_none() {
                        return SyncGate::Skip(Some(remaining_delay_ms(
                            self.recreate_after,
                            now,
                            DEFAULT_GPU_RECOVERY_POLL_MS,
                        )));
                    }
                }
            }
        }
        if self.close_hidden && self.hwnd.is_none() {
            return SyncGate::Skip(None);
        }
        if let Some(hwnd) = self.hwnd {
            return SyncGate::Ready(hwnd);
        }
        if gpu_lost || !can_recover {
            return SyncGate::Skip(Some(DEFAULT_GPU_RECOVERY_POLL_MS));
        }
        if let Some(retry_at) = self.recreate_after {
            if now < retry_at {
                return SyncGate::Skip(Some(remaining_delay_ms(Some(retry_at), now, 1)));
            }
            self.recreate_after = None;
        }
        SyncGate::NeedCreate
    }

    pub(in crate::native) fn record_init_failure(
        &mut self,
        gpu: &SharedGpuContext,
        now: Instant,
        event_name: &'static str,
    ) -> u32 {
        self.init_failed = true;
        self.last_gpu_generation = gpu.generation();
        self.init_retry_count = self.init_retry_count.saturating_add(1);
        let delay = recovery_retry_delay(self.init_retry_count);
        self.recreate_after = Some(now + delay);
        if self.init_retry_count <= MAX_FAILURE_WARNINGS {
            af_diagnostics::warning(self.warn_code, event_name);
        }
        self.destroy();
        (delay.as_millis().min(u128::from(u32::MAX)) as u32).max(1)
    }

    pub(in crate::native) fn mark_init_succeeded(&mut self, gpu: &SharedGpuContext) {
        self.init_failed = false;
        self.init_retry_count = 0;
        self.recreate_after = None;
        self.last_gpu_generation = gpu.generation();
    }

    /// 统一创建玻璃窗口、绑定 `GWLP_USERDATA`、同步 DPI/材质与初始 `CardRenderer`，并无焦点显示。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn create_window<FInitRect, FSetup>(
        &mut self,
        gpu: &mut SharedGpuContext,
        prefs: &Preferences,
        class_name: PCWSTR,
        window_title: PCWSTR,
        wndproc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        extra: E,
        mut resolve_rect: FInitRect,
        mut setup_card: FSetup,
    ) -> Result<(), String>
    where
        FInitRect:
            FnMut(Option<&DesktopCardPlacement>, PixelRect, u32, &[PixelRect]) -> (PixelRect, bool),
        FSetup: FnMut(&mut Self, Option<&DesktopCardPlacement>),
    {
        // SAFETY: 在当前进程注册桌面卡片窗口类（重复注册忽略）。
        let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            // SAFETY: 加载系统箭头光标；配合统一 `WS_EX_NOREDIRECTIONBITMAP` 玻璃窗口使用空画刷杜绝闪白。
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

        let monitors = enumerate_monitors();
        let matched = monitors.iter().find_map(|(id, work, dpi)| {
            prefs
                .desktop_card_placement(self.card_id, id)
                .map(|saved| (id.clone(), *work, *dpi, Some(saved)))
        });
        let (display_id, work_area, initial_dpi, saved) = matched.unwrap_or_else(|| {
            let (id, work, dpi) = primary_monitor_info();
            let fallback = prefs
                .desktop_card_placement(self.card_id, &id)
                .or_else(|| prefs.desktop_card_placement(self.card_id, "primary"));
            (id, work, dpi, fallback)
        });
        let (rect, pinned) = resolve_rect(saved, work_area, initial_dpi, &self.peer_rects);

        let state = Box::new(SharedCardWindowState {
            shell: RefCell::new(ShellWindowEvents::new(
                self.initial_size_dip,
                self.peer_rects.clone(),
                self.resize_bounds,
            )),
            extra: RefCell::new(extra),
            renderer: RefCell::new(None),
        });
        let state_ptr = &*state as *const SharedCardWindowState<E, R>;

        let (ex_style, style) = glass_window_styles(GlassWindowSpec {
            activatable: false,
            click_through: false,
            topmost: pinned,
            tool_window: true,
        });
        // 不加 WS_VISIBLE，待材质与位置就绪后再 SW_SHOWNOACTIVATE 显示，避免白闪与抢焦点。
        // SAFETY: 窗口类名已注册，所有参数有效。
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                class_name,
                window_title,
                style,
                rect.left,
                rect.top,
                (rect.right - rect.left).max(1),
                (rect.bottom - rect.top).max(1),
                None,
                None,
                Some(instance.into()),
                None,
            )
        }
        .map_err(|e| e.to_string())?;

        // SAFETY: `state` 由 `self.state` 堆分配持有，直到清零并 `DestroyWindow` 后才释放。
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        }
        self.hwnd = Some(hwnd);
        self.state = Some(state);
        self.display_id = display_id;
        self.pinned = pinned;
        self.theme_override = saved.and_then(|s| s.theme_override.clone());
        self.backdrop_override = saved.and_then(|s| s.backdrop_override);
        self.accent_override = saved
            .map(|s| s.accent_override.clone())
            .unwrap_or(PluginAccentOverride::FollowGlobal);
        self.ambient_cover_glow = saved.is_some_and(|s| s.ambient_cover_glow);
        self.show_mini_spectrum = saved.is_some_and(|s| s.show_mini_spectrum);
        self.immersive_mode = saved.is_some_and(|s| s.immersive_mode);
        self.close_hidden = false;
        self.window_hidden = false;
        self.occluded = false;
        self.last_prefs_desktop_cards = prefs.desktop_cards.clone();
        self.recent_saved.clear();
        self.last_saved_placement = saved.cloned();
        setup_card(self, saved);

        self.refresh_dpi(hwnd);
        let (final_w, final_h) = if self.dpi != initial_dpi {
            let (_, actual_work) = monitor_info_for_window(hwnd);
            let (scaled_rect, _) = resolve_rect(saved, actual_work, self.dpi, &self.peer_rects);
            // SAFETY: 按实际 DPI 校正物理尺寸并夹取到当前显示器工作区。
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    scaled_rect.left,
                    scaled_rect.top,
                    (scaled_rect.right - scaled_rect.left).max(1),
                    (scaled_rect.bottom - scaled_rect.top).max(1),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            (
                (scaled_rect.right - scaled_rect.left).max(1) as u32,
                (scaled_rect.bottom - scaled_rect.top).max(1) as u32,
            )
        } else {
            (
                (rect.right - rect.left).max(1) as u32,
                (rect.bottom - rect.top).max(1) as u32,
            )
        };
        apply_pinned_zorder(hwnd, pinned);

        let initial_skin = prefs.resolve_desktop_card_skin(self.card_id, &self.display_id, None);
        self.backdrop.reset();
        self.backdrop.sync(
            hwnd,
            &initial_skin.surface_card,
            initial_skin.is_dark,
            true,
            true,
        );
        self.overlay_opacity =
            (f32::from(prefs.appearance.card_overlay_opacity) / 100.0).clamp(0.0, 1.0);
        self.skin = Some(initial_skin);

        let renderer = R::create(gpu, hwnd, final_w, final_h)?;
        self.last_gpu_generation = gpu.generation();
        if let Some(state) = self.state.as_ref() {
            *state.renderer.borrow_mut() = Some(renderer);
        }
        // SAFETY: 不抢焦点显示桌面卡片，并在材质启用时主动点亮 DWM 激活态亚克力。
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        if self.backdrop.is_active() {
            backdrop::notify_glass_backdrop_active(hwnd);
        }
        self.clear_surface_backoff();
        self.dirty = true;
        Ok(())
    }

    /// 排空本轮共享窗口事件，并在释放 `RefCell` 借用后再同步交换链尺寸。
    pub(in crate::native) fn drain_events(&mut self, gpu: &SharedGpuContext) -> DrainedShellEvents {
        let Some(state) = self.state.as_ref() else {
            return DrainedShellEvents::default();
        };
        let (new_dpi, resized, painted, snapped_edges, drained) = {
            let mut ev = state.shell.borrow_mut();
            let new_dpi = ev.dpi.take();
            if let Some(d) = new_dpi {
                ev.active_dpi = d;
            }
            let resized = ev.resized.take();
            let painted = std::mem::take(&mut ev.paint);
            let snapped_edges = ev.snapped_edges;
            let drained = DrainedShellEvents {
                destroyed: ev.destroyed,
                close_hidden: ev.close_hidden,
                pointer_dip: ev.pointer_dip,
                wheel_events: std::mem::take(&mut ev.wheel_events),
                is_dragging: ev.drag.is_some(),
                is_resizing: ev.resize.is_some(),
                persist_placement: std::mem::take(&mut ev.persist_placement),
                reapply_system: std::mem::take(&mut ev.settings_changed),
                display_changed: std::mem::take(&mut ev.display_changed),
                context_menu: ev.context_menu.take(),
            };
            (new_dpi, resized, painted, snapped_edges, drained)
        };
        if snapped_edges != self.snapped_edges {
            self.snapped_edges = snapped_edges;
            self.dirty = true;
        }
        if let Some(d) = new_dpi {
            self.dpi = d;
            self.surface_occluded = false;
            self.dirty = true;
        }
        // 已释放 `shell` 借用后再调用 `renderer.resize`（内部 `surface.configure` 可能同步重入 WndProc）。
        if let Some([w, h]) = resized {
            if let Some(renderer) = state.renderer.borrow_mut().as_mut() {
                renderer.resize(gpu, w, h);
            }
            self.surface_occluded = false;
            self.dirty = true;
        }
        if painted {
            self.surface_occluded = false;
            self.dirty = true;
        }
        drained
    }

    pub(in crate::native) fn handle_destroyed(&mut self, now: Instant) -> u32 {
        self.destroy();
        self.recreate_after = Some(now + Duration::from_millis(500));
        500
    }

    pub(in crate::native) fn handle_close_hidden(&mut self) {
        self.destroy();
        self.close_hidden = true;
    }

    /// 统一检查窗口隐藏/最小化与非置顶全遮挡态（含全屏覆盖与通用不透明窗口全遮挡）：
    /// - 全遮挡时仅释放 `scratch`（保留 HWND 与 SwapChain），暂停动画/时钟；
    /// - 露出任意像素瞬间立刻标脏并清退避，同帧重绘最新画面。
    pub(in crate::native) fn update_visibility_and_occlusion(
        &mut self,
        hwnd: HWND,
        occluded: bool,
    ) -> OcclusionState {
        // SAFETY: 查询当前线程创建窗口的可见性与最小化状态。
        self.window_hidden =
            unsafe { !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() };
        if self.window_hidden {
            self.animating = false;
            self.motion_clock.reset();
            self.release_targets();
            return OcclusionState::Hidden;
        }

        if !self.pinned && occluded {
            if !self.occluded {
                self.occluded = true;
                self.release_scratch();
            }
            self.animating = false;
            self.motion_clock.reset();
            return OcclusionState::Occluded;
        }

        let woke_from_occlusion = self.occluded;
        if woke_from_occlusion {
            self.occluded = false;
            self.dirty = true;
            self.clear_surface_backoff();
            self.motion_clock.reset();
        }
        OcclusionState::Visible {
            woke_from_occlusion,
        }
    }

    pub(in crate::native) fn sync_backdrop_and_skin(
        &mut self,
        hwnd: HWND,
        next_skin: Skin,
        overlay_opacity: f32,
        force_backdrop: bool,
    ) {
        let prev_backdrop = self.backdrop.is_active();
        let next_backdrop = self.backdrop.sync(
            hwnd,
            &next_skin.surface_card,
            next_skin.is_dark,
            true,
            force_backdrop,
        );
        if force_backdrop || next_backdrop != prev_backdrop {
            self.surface_occluded = false;
            self.dirty = true;
        }
        if (self.overlay_opacity - overlay_opacity).abs() > f32::EPSILON {
            self.overlay_opacity = overlay_opacity;
            self.surface_occluded = false;
            self.dirty = true;
        }
        if self.skin.as_ref() != Some(&next_skin) {
            self.skin = Some(next_skin);
            self.surface_occluded = false;
            self.dirty = true;
        }
    }

    /// 拖动/缩放完成后执行多屏工作区夹取 + 兄弟卡片重叠避让（阈值 `0.85`），并构造待持久化位姿。
    pub(in crate::native) fn clamp_after_interaction_and_build_placement(
        &mut self,
        gpu: &SharedGpuContext,
        hwnd: HWND,
        show_lyrics: bool,
        clamp_fn: impl Fn(PixelRect, PixelRect, u32) -> PixelRect,
    ) -> Option<DesktopCardPlacement> {
        self.refresh_dpi(hwnd);
        let (display_id, work_area) = monitor_info_for_window(hwnd);
        self.display_id = display_id;
        let current_rect = window_rect_of(hwnd)?;
        let mut clamped = clamp_fn(current_rect, work_area, self.dpi);
        if !self.peer_rects.is_empty() {
            let peer_gap_px = DpiScale::from_dpi(self.dpi).dip_to_px(PEER_CARD_GAP_DIP);
            let avoided =
                avoid_peer_overlap_rect(clamped, &self.peer_rects, work_area, peer_gap_px, 0.85);
            clamped = clamp_fn(avoided, work_area, self.dpi);
        }
        if current_rect != clamped {
            // SAFETY: 夹取越界或与同屏卡片完全重叠的窗口到显示器工作区内，不抢夺焦点。
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    clamped.left,
                    clamped.top,
                    (clamped.right - clamped.left).max(1),
                    (clamped.bottom - clamped.top).max(1),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            self.consume_pending_resize(gpu);
        }
        let placement =
            self.build_placement_for_rect(clamped, &self.display_id, work_area, show_lyrics);
        self.record_saved_placement(&placement);
        Some(placement)
    }

    pub(in crate::native) fn build_current_placement(
        &mut self,
        hwnd: HWND,
        show_lyrics: bool,
    ) -> Option<DesktopCardPlacement> {
        self.refresh_dpi(hwnd);
        let (display_id, work_area) = monitor_info_for_window(hwnd);
        self.display_id = display_id.clone();
        let rect = window_rect_of(hwnd)?;
        let clamped = clamp_rect_to_work_area(rect, work_area);
        let placement = self.build_placement_for_rect(clamped, &display_id, work_area, show_lyrics);
        self.record_saved_placement(&placement);
        Some(placement)
    }

    pub(in crate::native) fn build_placement_for_rect(
        &self,
        clamped: PixelRect,
        display_id: &str,
        work_area: PixelRect,
        show_lyrics: bool,
    ) -> DesktopCardPlacement {
        let scale = DpiScale::from_dpi(self.dpi);
        DesktopCardPlacement {
            card_id: self.card_id.into(),
            display_id: display_id.to_owned(),
            x_dip: scale.px_to_dip(clamped.left - work_area.left),
            y_dip: scale.px_to_dip(clamped.top - work_area.top),
            width_dip: scale.px_to_dip((clamped.right - clamped.left).max(1)),
            height_dip: scale.px_to_dip((clamped.bottom - clamped.top).max(1)),
            show_lyrics,
            pinned: self.pinned,
            theme_override: self.theme_override.clone(),
            backdrop_override: self.backdrop_override,
            accent_override: self.accent_override.clone(),
            ambient_cover_glow: self.ambient_cover_glow,
            show_mini_spectrum: self.show_mini_spectrum,
            immersive_mode: self.immersive_mode,
        }
    }

    pub(in crate::native) fn record_saved_placement(&mut self, placement: &DesktopCardPlacement) {
        self.last_saved_placement = Some(placement.clone());
        if self.recent_saved.len() >= MAX_RECENT_SAVED {
            self.recent_saved.pop_front();
        }
        self.recent_saved.push_back(placement.clone());
    }

    /// 同步来自设置页或外部配置的桌面卡片位姿变更（通过 `recent_saved` 去重，避免自写回弹）。
    pub(in crate::native) fn sync_external_placement<FResolve, FSkin, FApply>(
        &mut self,
        gpu: &SharedGpuContext,
        hwnd: HWND,
        prefs: &Preferences,
        resolve_target: FResolve,
        resolve_skin: FSkin,
        on_apply: FApply,
    ) where
        FResolve: FnOnce(&DesktopCardPlacement, PixelRect, u32) -> (PixelRect, bool),
        FSkin: FnOnce(&str) -> Skin,
        FApply: FnOnce(&DesktopCardPlacement),
    {
        if self.last_prefs_desktop_cards == prefs.desktop_cards {
            return;
        }
        self.last_prefs_desktop_cards = prefs.desktop_cards.clone();
        let saved = prefs
            .desktop_card_placement(self.card_id, &self.display_id)
            .or_else(|| prefs.desktop_card_placement(self.card_id, "primary"));
        let Some(saved) = saved else {
            return;
        };
        if self.last_saved_placement.as_ref() == Some(saved) {
            self.recent_saved.clear();
            return;
        }
        if self.recent_saved.iter().any(|item| item == saved) {
            return;
        }
        let (_, work_area) = monitor_info_for_window(hwnd);
        let (target_rect, pinned) = resolve_target(saved, work_area, self.dpi);
        self.last_saved_placement = Some(saved.clone());
        self.recent_saved.clear();
        if self.pinned != pinned {
            self.pinned = pinned;
            apply_pinned_zorder(hwnd, pinned);
        }
        on_apply(saved);
        self.ambient_cover_glow = saved.ambient_cover_glow;
        self.show_mini_spectrum = saved.show_mini_spectrum;
        self.immersive_mode = saved.immersive_mode;
        if self.theme_override != saved.theme_override
            || self.backdrop_override != saved.backdrop_override
            || self.accent_override != saved.accent_override
        {
            self.theme_override = saved.theme_override.clone();
            self.backdrop_override = saved.backdrop_override;
            self.accent_override = saved.accent_override.clone();
            let next_skin = resolve_skin(&self.display_id);
            self.backdrop
                .sync(hwnd, &next_skin.surface_card, next_skin.is_dark, true, true);
            self.skin = Some(next_skin);
        }
        // SAFETY: 应用外部设置或异步加载的初始布局，不抢焦点。
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                target_rect.left,
                target_rect.top,
                (target_rect.right - target_rect.left).max(1),
                (target_rect.bottom - target_rect.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        self.consume_pending_resize(gpu);
        self.surface_occluded = false;
        self.dirty = true;
    }

    pub(in crate::native) fn try_recreate_renderer(
        &mut self,
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        now: Instant,
        on_recreated: impl FnOnce(&mut SharedGpuContext, &mut R),
    ) -> bool {
        let Some(state) = self.state.as_ref() else {
            return false;
        };
        *state.renderer.borrow_mut() = None;
        let mut rect = RECT::default();
        // SAFETY: 读取窗口当前客户区尺寸用于重建交换链。
        let (w, h) = if unsafe { GetClientRect(hwnd, &raw mut rect).is_ok() } {
            (
                (rect.right - rect.left).max(1) as u32,
                (rect.bottom - rect.top).max(1) as u32,
            )
        } else if let Some(wr) = window_rect_of(hwnd) {
            (
                (wr.right - wr.left).max(1) as u32,
                (wr.bottom - wr.top).max(1) as u32,
            )
        } else {
            (1, 1)
        };
        match R::create(gpu, hwnd, w, h) {
            Ok(mut renderer) => {
                on_recreated(gpu, &mut renderer);
                *state.renderer.borrow_mut() = Some(renderer);
                self.last_gpu_generation = gpu.generation();
                self.recreate_failures = 0;
                self.suspend_retry_count = 0;
                self.surface_suspended = false;
                true
            }
            Err(_) => {
                self.last_gpu_generation = gpu.generation();
                self.recreate_failures = self.recreate_failures.saturating_add(1);
                if self.recreate_failures >= MAX_RECREATE_FAILURES {
                    self.surface_suspended = true;
                    self.suspend_retry_count = self.suspend_retry_count.saturating_add(1);
                    let delay = recovery_retry_delay(self.suspend_retry_count);
                    self.surface_retry_after = Some(now + delay);
                }
                false
            }
        }
    }

    /// 帧前检查：处理过旧交换链、`surface_suspended` 自动恢复、脏标记跳过、退避等待与按需重建。
    pub(in crate::native) fn prepare_render(
        &mut self,
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        now: Instant,
        keep_motion_clock_when_idle: bool,
        idle_wake_delay_ms: Option<u32>,
        on_recreated: impl FnOnce(&mut SharedGpuContext, &mut R),
    ) -> FramePrep {
        let gpu_gen = gpu.generation();
        let gpu_lost = gpu.is_device_lost();
        let can_recover = gpu.can_attempt_recovery(now);

        let stale_renderer = self.state.as_ref().is_some_and(|s| {
            s.renderer
                .borrow()
                .as_ref()
                .is_some_and(|r| gpu_lost || r.device_generation() != gpu_gen)
        });
        if stale_renderer {
            if let Some(state) = self.state.as_ref() {
                *state.renderer.borrow_mut() = None;
            }
            self.dirty = true;
        }

        if self.surface_suspended {
            match evaluate_gpu_recovery(
                true,
                self.last_gpu_generation,
                gpu_gen,
                gpu_lost,
                can_recover,
                self.surface_retry_after,
                now,
            ) {
                RecoveryClearReason::GpuGenerationChanged => {
                    self.clear_surface_backoff();
                    self.dirty = true;
                }
                RecoveryClearReason::BackoffElapsed => {
                    self.surface_suspended = false;
                    self.recreate_failures = 0;
                    self.surface_retry_count = 0;
                    self.surface_retry_after = None;
                    self.dirty = true;
                }
                RecoveryClearReason::None => {
                    return FramePrep::Skip {
                        next_wake_delay_ms: Some(remaining_delay_ms(
                            self.surface_retry_after,
                            now,
                            DEFAULT_GPU_RECOVERY_POLL_MS,
                        )),
                    };
                }
            }
        }

        if !self.dirty && !self.animating {
            if !keep_motion_clock_when_idle {
                self.motion_clock.reset();
            }
            return FramePrep::Skip {
                next_wake_delay_ms: idle_wake_delay_ms,
            };
        }

        if gpu_lost || !can_recover {
            return FramePrep::Skip {
                next_wake_delay_ms: Some(DEFAULT_GPU_RECOVERY_POLL_MS),
            };
        }
        if let Some(retry_at) = self.surface_retry_after {
            if now < retry_at {
                return FramePrep::Skip {
                    next_wake_delay_ms: Some(remaining_delay_ms(Some(retry_at), now, 1)),
                };
            }
            self.surface_retry_after = None;
        }

        if self
            .state
            .as_ref()
            .is_some_and(|s| s.renderer.borrow().is_none())
            && !self.try_recreate_renderer(gpu, hwnd, now, on_recreated)
        {
            if !self.surface_suspended {
                self.surface_retry_after = Some(now + Duration::from_millis(250));
                return FramePrep::Skip {
                    next_wake_delay_ms: Some(250),
                };
            }
            return FramePrep::Skip {
                next_wake_delay_ms: Some(remaining_delay_ms(self.surface_retry_after, now, 1_000)),
            };
        }

        let Some(size_px) = self.card_size_px() else {
            return FramePrep::Skip {
                next_wake_delay_ms: None,
            };
        };
        if self.skin.is_none() {
            return FramePrep::Skip {
                next_wake_delay_ms: None,
            };
        }
        let dt = self.motion_clock.tick(now);
        FramePrep::Ready { size_px, dt }
    }

    /// 帧后结算：统一处理 `Presented` / `Occluded` / `RetryLater` / `Err` 退避与表面重建。
    pub(in crate::native) fn finish_present(
        &mut self,
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        now: Instant,
        draw_res: Result<PresentOutcome, String>,
        fail_event_name: &'static str,
        on_recreated: impl FnOnce(&mut SharedGpuContext, &mut R),
    ) -> PresentFinish {
        match draw_res {
            Ok(PresentOutcome::Presented) => {
                self.dirty = false;
                self.last_gpu_generation = gpu.generation();
                self.clear_surface_backoff();
                PresentFinish::Presented
            }
            Ok(PresentOutcome::Occluded) => {
                self.dirty = true;
                self.surface_occluded = true;
                self.surface_retry_after = Some(now + Duration::from_millis(500));
                PresentFinish::Deferred {
                    next_wake_delay_ms: Some(500),
                }
            }
            Ok(PresentOutcome::RetryLater) => {
                self.dirty = true;
                self.surface_occluded = false;
                self.surface_retry_count = self.surface_retry_count.saturating_add(1);
                let delay_ms = if self.surface_retry_count >= SURFACE_RETRY_THRESHOLD {
                    if self.try_recreate_renderer(gpu, hwnd, now, on_recreated) {
                        self.surface_retry_count = 0;
                        100
                    } else {
                        1_000
                    }
                } else {
                    match self.surface_retry_count {
                        1 => 100,
                        2 => 250,
                        _ => 1_000,
                    }
                };
                if !self.surface_suspended {
                    self.surface_retry_after = Some(now + Duration::from_millis(delay_ms));
                    return PresentFinish::Deferred {
                        next_wake_delay_ms: Some(delay_ms as u32),
                    };
                }
                PresentFinish::Deferred {
                    next_wake_delay_ms: Some(remaining_delay_ms(
                        self.surface_retry_after,
                        now,
                        1_000,
                    )),
                }
            }
            Err(_) => {
                if self.present_failures < MAX_FAILURE_WARNINGS {
                    self.present_failures += 1;
                    af_diagnostics::warning(self.warn_code, fail_event_name);
                }
                self.dirty = true;
                if self.try_recreate_renderer(gpu, hwnd, now, on_recreated) {
                    self.surface_retry_count = 0;
                    self.surface_retry_after = Some(now + Duration::from_millis(250));
                    return PresentFinish::Deferred {
                        next_wake_delay_ms: Some(250),
                    };
                } else if !self.surface_suspended {
                    self.surface_retry_after = Some(now + Duration::from_millis(1_000));
                    return PresentFinish::Deferred {
                        next_wake_delay_ms: Some(1_000),
                    };
                }
                PresentFinish::Deferred {
                    next_wake_delay_ms: Some(remaining_delay_ms(
                        self.surface_retry_after,
                        now,
                        1_000,
                    )),
                }
            }
        }
    }
}

impl<E, R: CardRenderer> Drop for DesktopCardShell<E, R> {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// 统一绘制桌面卡片吸附边微光反馈（向内避开 `card_dip` 圆角，避免四角直角折线）。
pub(in crate::native) fn snapped_edge_rects(
    outer: DipRect,
    corner_inset_dip: f32,
    thickness_dip: f32,
    edges: SnappedEdges,
) -> [Option<DipRect>; 4] {
    let inset = corner_inset_dip.max(0.0);
    let thick = thickness_dip.max(0.0);
    let horiz_w = (outer.w - inset * 2.0).max(0.0);
    let vert_h = (outer.h - inset * 2.0).max(0.0);

    let left = (edges.left && vert_h > 0.0 && thick > 0.0)
        .then(|| DipRect::new(outer.x, outer.y + inset, thick, vert_h));
    let right = (edges.right && vert_h > 0.0 && thick > 0.0)
        .then(|| DipRect::new(outer.x + outer.w - thick, outer.y + inset, thick, vert_h));
    let top = (edges.top && horiz_w > 0.0 && thick > 0.0)
        .then(|| DipRect::new(outer.x + inset, outer.y, horiz_w, thick));
    let bottom = (edges.bottom && horiz_w > 0.0 && thick > 0.0)
        .then(|| DipRect::new(outer.x + inset, outer.y + outer.h - thick, horiz_w, thick));
    [left, right, top, bottom]
}

pub(in crate::native) fn draw_snapped_edge_glow(
    frame: &mut Frame<'_>,
    outer: DipRect,
    outer_radius_dip: f32,
    edges: SnappedEdges,
    skin: &Skin,
) {
    if !edges.any() {
        return;
    }
    let corner_inset = outer_radius_dip.max(skin.radius.card_dip).max(0.0);
    let line_w = skin.radius.focus_border_width_dip.max(1.0);
    let glow_w = line_w + skin.spacing.xs_dip * 0.75;
    let line_radius = line_w * 0.5;
    let glow_radius = glow_w * 0.5;
    let line = Paint::Solid(skin.colors.accent);

    if !skin.high_contrast {
        let glow = Paint::Solid(with_alpha(skin.colors.accent, skin.colors.selection[3]));
        for rect in snapped_edge_rects(outer, corner_inset, glow_w, edges)
            .into_iter()
            .flatten()
        {
            frame.quad(rect, glow_radius, glow);
        }
    }
    for rect in snapped_edge_rects(outer, corner_inset, line_w, edges)
        .into_iter()
        .flatten()
    {
        frame.quad(rect, line_radius, line);
    }
}

pub(in crate::native) fn apply_pinned_zorder(hwnd: HWND, pinned: bool) {
    let insert_after = if pinned { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: 仅调整本宿主窗口置顶属性且不抢焦点。
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(insert_after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub(in crate::native) fn enumerate_monitors() -> Vec<(String, PixelRect, u32)> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: `EnumDisplayMonitors` 同步执行，`data` 指向当前栈上的 `Vec`。
        let out = unsafe { &mut *(data.0 as *mut Vec<(String, PixelRect, u32)>) };
        if let Some((display_id, work_area)) = unsafe { read_monitor_info(monitor) } {
            let mut dpi_x = 0_u32;
            let mut dpi_y = 0_u32;
            let dpi =
                unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
                    .ok()
                    .map(|()| dpi_x.max(96))
                    .unwrap_or_else(primary_dpi);
            out.push((display_id, work_area, dpi));
        }
        BOOL(1)
    }

    let mut monitors = Vec::new();
    // SAFETY: 枚举当前会话全部显示器，回调同步写入 `monitors`。
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM((&raw mut monitors) as isize),
        )
    };
    monitors
}

pub(in crate::native) fn primary_monitor_info() -> (String, PixelRect, u32) {
    // SAFETY: 读取主显示器工作区、设备名与桌面 DPI。
    let (display_id, work_area) = unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        read_monitor_info(monitor)
            .unwrap_or_else(|| ("primary".to_owned(), primary_work_area().into()))
    };
    (display_id, work_area, primary_dpi())
}

pub(in crate::native) fn monitor_info_for_window(hwnd: HWND) -> (String, PixelRect) {
    // SAFETY: 读取当前窗口最近显示器的设备名与工作区。
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        read_monitor_info(monitor)
            .unwrap_or_else(|| ("primary".to_owned(), primary_work_area().into()))
    }
}

unsafe fn read_monitor_info(monitor: HMONITOR) -> Option<(String, PixelRect)> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: 调用方保证传入有效 `HMONITOR`，`cbSize` 已按完整结构体大小初始化。
    let ok = unsafe { GetMonitorInfoW(monitor, &raw mut info.monitorInfo).as_bool() };
    if !ok {
        return None;
    }
    let len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let display_id = String::from_utf16_lossy(&info.szDevice[..len]);
    Some((
        if display_id.is_empty() {
            "primary".to_owned()
        } else {
            display_id
        },
        info.monitorInfo.rcWork.into(),
    ))
}

pub(in crate::native) fn dip_rect_to_screen_rect(
    hwnd: HWND,
    rect_dip: DipRect,
    dpi: u32,
) -> Option<RECT> {
    let scale = DpiScale::from_dpi(dpi);
    let mut tl = POINT {
        x: scale.dip_to_px(rect_dip.x),
        y: scale.dip_to_px(rect_dip.y),
    };
    let mut br = POINT {
        x: scale.dip_to_px(rect_dip.x + rect_dip.w),
        y: scale.dip_to_px(rect_dip.y + rect_dip.h),
    };
    // SAFETY: 仅将当前存活窗口客户区坐标转换为屏幕坐标。
    unsafe {
        if ClientToScreen(hwnd, &raw mut tl).as_bool()
            && ClientToScreen(hwnd, &raw mut br).as_bool()
        {
            Some(RECT {
                left: tl.x,
                top: tl.y,
                right: br.x,
                bottom: br.y,
            })
        } else {
            None
        }
    }
}

pub(in crate::native) fn window_rect_of(hwnd: HWND) -> Option<PixelRect> {
    let mut rect = RECT::default();
    // SAFETY: 读取有效窗口的屏幕坐标矩形。
    unsafe {
        GetWindowRect(hwnd, &raw mut rect)
            .ok()
            .map(|()| rect.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_recovery_clears_failed_or_suspended_on_generation_change_or_backoff_expiry() {
        let now = Instant::now();
        let future = now + Duration::from_secs(5);

        assert_eq!(
            evaluate_gpu_recovery(true, 1, 2, true, true, Some(future), now),
            RecoveryClearReason::None
        );
        assert_eq!(
            evaluate_gpu_recovery(true, 1, 2, false, false, Some(future), now),
            RecoveryClearReason::None
        );
        assert_eq!(
            evaluate_gpu_recovery(true, 1, 2, false, true, Some(future), now),
            RecoveryClearReason::GpuGenerationChanged
        );
        assert_eq!(
            evaluate_gpu_recovery(true, 1, 1, false, true, Some(future), now),
            RecoveryClearReason::None
        );
        assert_eq!(
            evaluate_gpu_recovery(true, 1, 1, false, true, Some(now), now),
            RecoveryClearReason::BackoffElapsed
        );

        assert_eq!(recovery_retry_delay(1), Duration::from_millis(500));
        assert_eq!(recovery_retry_delay(2), Duration::from_millis(1_000));
        assert_eq!(recovery_retry_delay(3), Duration::from_millis(2_000));
        assert_eq!(recovery_retry_delay(4), Duration::from_millis(5_000));
        assert_eq!(recovery_retry_delay(5), Duration::from_millis(15_000));
        assert_eq!(recovery_retry_delay(99), Duration::from_millis(15_000));
    }
}
