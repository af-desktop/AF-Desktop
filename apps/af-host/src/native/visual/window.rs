use std::{cell::RefCell, collections::VecDeque, time::Duration};

use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*,
        },
    },
    core::{Error, HSTRING, PCWSTR},
};

use super::super::render;
use crate::presentation::Rect;

pub(super) enum Input {
    Paint,
    Close,
    Move(POINT),
    Leave,
    Down(POINT),
    Up(POINT),
    Cancel,
    Key(u16),
    KeyUp(u16),
    Activated(HWND),
    FocusLost,
    Settings,
}

pub(super) enum WindowKind {
    Preview,
    Taskbar(HWND),
    Overlay,
}

pub(super) struct Window {
    pub(super) hwnd: HWND,
    pub(super) events: Box<RefCell<VecDeque<Input>>>,
    pub(super) renderer: Option<render::Renderer>,
}

impl Drop for Window {
    fn drop(&mut self) {
        self.renderer.take();
        // SAFETY: HWND 和事件队列仅在创建线程访问，队列活到窗口销毁完成。
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl Window {
    pub(super) fn new(kind: WindowKind, title: &str, size: (u32, u32)) -> Result<Self, String> {
        // SAFETY: 类名和标题只在同步调用时借用，事件指针在 Window 析构前有效。
        unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?.into();
            let class_name = HSTRING::from(af_contract::identity::WIN32_CLASS_VISUAL_PREVIEW);
            if RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW).map_err(|e| e.to_string())?,
                lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                ..Default::default()
            }) == 0
            {
                return Err(Error::from_thread().to_string());
            }
            let (style, ex_style, parent) = match kind {
                WindowKind::Preview => (
                    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
                    WINDOW_EX_STYLE(0),
                    None,
                ),
                WindowKind::Taskbar(parent) => {
                    (WS_CHILD | WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, Some(parent))
                }
                WindowKind::Overlay => (
                    WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX,
                    WS_EX_APPWINDOW,
                    None,
                ),
            };
            let ex_style = WS_EX_NOREDIRECTIONBITMAP | ex_style;
            let origin = if matches!(kind, WindowKind::Preview) {
                CW_USEDEFAULT
            } else {
                0
            };
            let hwnd = CreateWindowExW(
                ex_style,
                &class_name,
                &HSTRING::from(title),
                style,
                origin,
                origin,
                size.0 as i32,
                size.1 as i32,
                parent,
                None,
                Some(instance),
                None,
            )
            .map_err(|e| e.to_string())?;
            let mut window = Self {
                hwnd,
                events: Box::default(),
                renderer: None,
            };
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                std::ptr::from_ref(window.events.as_ref()) as isize,
            );
            if parent.is_none() {
                let dpi = GetDpiForWindow(hwnd).max(96);
                let mut outer = RECT {
                    right: (size.0 * dpi / 96) as i32,
                    bottom: (size.1 * dpi / 96) as i32,
                    ..Default::default()
                };
                AdjustWindowRectExForDpi(&mut outer, style, false, ex_style, dpi)
                    .map_err(|e| e.to_string())?;
                let (w, h) = (outer.right - outer.left, outer.bottom - outer.top);
                let (x, y, flags) = if matches!(kind, WindowKind::Overlay) {
                    let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut info = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                        return Err(Error::from_thread().to_string());
                    }
                    let work = info.rcWork;
                    (
                        (work.left + work.right - w) / 2,
                        (work.top + work.bottom - h) / 2,
                        SET_WINDOW_POS_FLAGS(0),
                    )
                } else {
                    (0, 0, SWP_NOMOVE)
                };
                SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    w,
                    h,
                    flags | SWP_NOACTIVATE | SWP_NOZORDER,
                )
                .map_err(|e| e.to_string())?;
            }
            window.rebuild_canvas()?;
            Ok(window)
        }
    }

    pub(super) fn rebuild_canvas(&mut self) -> Result<(), String> {
        let (w, h) = self.size()?;
        self.renderer.take();
        self.renderer = Some(render::Renderer::new(
            self.hwnd,
            w,
            h,
            render::Mode::Canvas,
        )?);
        Ok(())
    }

    pub(super) fn size(&self) -> Result<(u32, u32), String> {
        let mut rect = RECT::default();
        // SAFETY: 查询自有 HWND 的客户区。
        unsafe { GetClientRect(self.hwnd, &mut rect) }.map_err(|e| e.to_string())?;
        Ok((rect.right.max(1) as u32, rect.bottom.max(1) as u32))
    }

    pub(super) fn inputs(&self) -> VecDeque<Input> {
        // SAFETY: 本线程持有消息队列与所分发的所有自有 HWND。
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        self.events.take()
    }

    pub(super) fn draw(
        &mut self,
        size: (u32, u32),
        canvas: &af_render::Frame<'_>,
        fonts: &mut glyphon::FontSystem,
    ) -> Result<u64, String> {
        let Some(renderer) = self.renderer.as_mut() else {
            return Err("canvas renderer unavailable".into());
        };
        let status = renderer.draw_canvas(size, canvas, fonts)?;
        if status == render::CanvasStatus::Presented {
            Ok(renderer.frames)
        } else {
            Err(format!("canvas frame unavailable: {status:?}"))
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: GWLP_USERDATA 由 Window 设置，DPI 建议矩形只在当前消息有效。
    unsafe {
        let events = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<VecDeque<Input>>;
        if message == WM_ACTIVATE
            && (w.0 as u16) != WA_INACTIVE as u16
            && l.0 != 0
            && let Some(events) = events.as_ref()
        {
            events
                .borrow_mut()
                .push_back(Input::Activated(HWND(l.0 as *mut _)));
        }
        let point = POINT {
            x: l.0 as i16 as i32,
            y: (l.0 >> 16) as i16 as i32,
        };
        let input = match message {
            WM_CLOSE => Some(Input::Close),
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                Some(Input::Paint)
            }
            WM_SIZE | WM_SHOWWINDOW => Some(Input::Paint),
            WM_SETTINGCHANGE => Some(Input::Settings),
            WM_DPICHANGED => {
                let rect = &*(l.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
                Some(Input::Cancel)
            }
            WM_MOUSEACTIVATE
                if (GetWindowLongW(hwnd, GWL_STYLE) as u32 & (WS_CHILD | WS_POPUP).0) != 0 =>
            {
                return LRESULT(MA_NOACTIVATE as isize);
            }
            WM_MOUSEMOVE => {
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    ..Default::default()
                });
                Some(Input::Move(point))
            }
            WM_MOUSELEAVE => Some(Input::Leave),
            WM_LBUTTONDOWN => Some(Input::Down(point)),
            WM_LBUTTONUP => Some(Input::Up(point)),
            WM_CAPTURECHANGED | WM_CANCELMODE | WM_DISPLAYCHANGE => Some(Input::Cancel),
            WM_KILLFOCUS => Some(Input::FocusLost),
            WM_KEYDOWN => Some(Input::Key(w.0 as u16)),
            WM_KEYUP => Some(Input::KeyUp(w.0 as u16)),
            _ => None,
        };
        if let Some(input) = input
            && let Some(events) = events.as_ref()
        {
            events.borrow_mut().push_back(input);
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, message, w, l)
    }
}

pub(super) fn wait(duration: Option<Duration>) {
    let ms = duration.map_or(u32::MAX, |d| {
        d.as_millis().clamp(1, (u32::MAX - 1) as u128) as u32
    });
    // SAFETY: 不等待外部资源，仅睡眠至本线程消息或下一帧截止时间。
    unsafe { MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
}

pub(super) fn p95(samples: &mut [u64]) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    Some(samples[(samples.len() * 95).div_ceil(100) - 1])
}

// 显式窗口区域保证跨进程穿透。成功移交 HRGN 给 Windows，失败释放所有临时对象。
pub(super) fn set_regions(hwnd: HWND, rects: &[Rect]) -> Result<(), String> {
    // SAFETY: 只操作本线程的 HWND 和在此创建的 GDI 区域。
    unsafe {
        let result = CreateRectRgn(0, 0, 0, 0);
        if result.is_invalid() {
            return Err("CreateRectRgn failed".into());
        }
        let build = (|| {
            for r in rects {
                let diameter = r.radius() * 2;
                let part = CreateRoundRectRgn(r.x, r.y, r.x + r.w, r.y + r.h, diameter, diameter);
                if part.is_invalid() {
                    return Err("CreateRoundRectRgn failed");
                }
                let combined = CombineRgn(Some(result), Some(result), Some(part), RGN_OR);
                let _ = DeleteObject(part.into());
                if combined == RGN_ERROR {
                    return Err("CombineRgn failed");
                }
            }
            if SetWindowRgn(hwnd, Some(result), false) == 0 {
                return Err("SetWindowRgn failed");
            }
            Ok(())
        })();
        if build.is_err() {
            let _ = DeleteObject(result.into());
        }
        build.map_err(str::to_owned)
    }
}
