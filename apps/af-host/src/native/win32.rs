use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, VecDeque},
};

use af_taskbar::Identity;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::*,
        },
        System::Threading::{
            GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            Controls::WM_MOUSELEAVE,
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::SHQueryUserNotificationState,
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, Error, PWSTR},
};

use super::{controls, tray};

pub(super) enum Event {
    Down(POINT, bool),
    DoubleDown(POINT),
    RightDown(POINT),
    RightUp(POINT),
    Wheel {
        point: POINT,
        delta: i16,
        shift: bool,
        left: bool,
        right: bool,
    },
    Move(POINT),
    Leave,
    Up(POINT),
    Context(POINT),
    Cancel,
    Paint,
    ExternalHidden,
}

#[derive(Default)]
pub(super) struct Inbox {
    pub(super) events: VecDeque<Event>,
    pub(super) cursor: HCURSOR,
    pub(super) accessible: Option<controls::Accessible>,
    pub(super) tracking_leave: bool,
    pub(super) releasing_capture: bool,
}

thread_local! {
    pub(super) static LOCATION_EVENTS: RefCell<BTreeSet<u64>> = const { RefCell::new(BTreeSet::new()) };
    pub(super) static OBSTACLE_EVENTS: RefCell<BTreeSet<u64>> = const { RefCell::new(BTreeSet::new()) };
    static WINDOW_STATE_DIRTY: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn take_obstacle_events() -> BTreeSet<u64> {
    OBSTACLE_EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()))
}

pub(super) fn take_window_state_changed() -> bool {
    WINDOW_STATE_DIRTY.replace(false)
}

unsafe extern "system" fn window_state_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    // 针对最大化/还原触发的窗口位置变更仅接收顶层前台窗口，过滤光标与子控件噪声。
    if event == EVENT_OBJECT_LOCATIONCHANGE {
        if object != OBJID_WINDOW.0 || child != 0 || hwnd.is_invalid() {
            return;
        }
        // SAFETY: 只读查询当前前台窗口句柄，无分配且 O(1)。
        if unsafe { GetForegroundWindow() } != hwnd {
            return;
        }
    }
    // O(1) 置位，绝不在 WinEvent 回调内分配或调用外部阻塞 API。
    WINDOW_STATE_DIRTY.set(true);
}

pub(super) struct ShellHooks {
    explorer_hooks: BTreeMap<u32, Vec<HWINEVENTHOOK>>,
    system_hooks: Vec<HWINEVENTHOOK>,
}

impl ShellHooks {
    pub(super) fn new() -> Self {
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        ];
        let mut system_hooks = Vec::with_capacity(ranges.len());
        // SAFETY: OUTOFCONTEXT 回调在注册线程消息循环分派，Drop 时按序 UnhookWinEvent。
        unsafe {
            for (min_ev, max_ev) in ranges {
                let hook =
                    SetWinEventHook(min_ev, max_ev, None, Some(window_state_event), 0, 0, flags);
                if !hook.is_invalid() {
                    system_hooks.push(hook);
                }
            }
        }
        Self {
            explorer_hooks: BTreeMap::new(),
            system_hooks,
        }
    }

    /// 仅对已知 Explorer 任务栏所属 PID 定向安装位置与显隐/重排钩子，绝不退回 `idProcess = 0`。
    pub(super) fn sync_explorer_pids(&mut self, parents: &[HWND]) {
        let mut target_pids = BTreeSet::new();
        for &parent in parents {
            let mut pid = 0_u32;
            // SAFETY: 只读查询任务栏父窗口所属进程 ID。
            unsafe {
                GetWindowThreadProcessId(parent, Some(&mut pid));
            }
            if pid != 0 {
                target_pids.insert(pid);
            }
        }
        let stale: Vec<u32> = self
            .explorer_hooks
            .keys()
            .copied()
            .filter(|pid| !target_pids.contains(pid))
            .collect();
        for pid in stale {
            if let Some(hooks) = self.explorer_hooks.remove(&pid) {
                // SAFETY: 仅注销本实例持有的钩子句柄。
                unsafe {
                    for hook in hooks {
                        let _ = UnhookWinEvent(hook);
                    }
                }
            }
        }
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let ranges = [
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            (EVENT_OBJECT_REORDER, EVENT_OBJECT_REORDER),
            (EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE),
        ];
        for pid in target_pids {
            if self.explorer_hooks.contains_key(&pid) {
                continue;
            }
            let mut hooks = Vec::with_capacity(ranges.len());
            // SAFETY: 仅监听目标 Explorer PID 的位置、重排与显隐事件，避免全局事件风暴。
            unsafe {
                for (min_ev, max_ev) in ranges {
                    let hook =
                        SetWinEventHook(min_ev, max_ev, None, Some(shell_event), pid, 0, flags);
                    if !hook.is_invalid() {
                        hooks.push(hook);
                    }
                }
            }
            if !hooks.is_empty() {
                self.explorer_hooks.insert(pid, hooks);
            }
        }
    }
}

impl Drop for ShellHooks {
    fn drop(&mut self) {
        // SAFETY: 注销全部由本实例创建的 WinEvent 钩子。
        unsafe {
            for (_, hooks) in std::mem::take(&mut self.explorer_hooks) {
                for hook in hooks {
                    let _ = UnhookWinEvent(hook);
                }
            }
            for hook in self.system_hooks.drain(..) {
                let _ = UnhookWinEvent(hook);
            }
        }
    }
}

const SHELL_TRAY_WND: [u16; 13] = [
    b'S' as u16,
    b'h' as u16,
    b'e' as u16,
    b'l' as u16,
    b'l' as u16,
    b'_' as u16,
    b'T' as u16,
    b'r' as u16,
    b'a' as u16,
    b'y' as u16,
    b'W' as u16,
    b'n' as u16,
    b'd' as u16,
];
const SHELL_SECONDARY_TRAY_WND: [u16; 22] = [
    b'S' as u16,
    b'h' as u16,
    b'e' as u16,
    b'l' as u16,
    b'l' as u16,
    b'_' as u16,
    b'S' as u16,
    b'e' as u16,
    b'c' as u16,
    b'o' as u16,
    b'n' as u16,
    b'd' as u16,
    b'a' as u16,
    b'r' as u16,
    b'y' as u16,
    b'T' as u16,
    b'r' as u16,
    b'a' as u16,
    b'y' as u16,
    b'W' as u16,
    b'n' as u16,
    b'd' as u16,
];

fn is_taskbar_class_name(units: &[u16]) -> bool {
    units == SHELL_TRAY_WND || units == SHELL_SECONDARY_TRAY_WND
}

unsafe fn is_taskbar_window(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut name = [0u16; 32];
    // SAFETY: 只读查询窗口类名，缓冲长度固定且传入 slice 有效。
    let n = unsafe { GetClassNameW(hwnd, &mut name) };
    n > 0 && is_taskbar_class_name(&name[..n as usize])
}

pub(super) unsafe extern "system" fn shell_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // SAFETY: OUTOFCONTEXT 回调在注册线程运行，只记录任务栏窗口身份，不执行探测或几何写入。
    unsafe {
        if hwnd.is_invalid() {
            return;
        }
        if event == EVENT_OBJECT_LOCATIONCHANGE && object == OBJID_WINDOW.0 {
            if is_taskbar_window(hwnd) {
                tray::dismiss_menu();
                LOCATION_EVENTS.with(|events| {
                    events.borrow_mut().insert(hwnd.0 as u64);
                });
            } else {
                let root = GetAncestor(hwnd, GA_ROOT);
                if is_taskbar_window(root) {
                    OBSTACLE_EVENTS.with(|events| {
                        events.borrow_mut().insert(root.0 as u64);
                    });
                }
            }
        } else if (event == EVENT_OBJECT_REORDER
            || event == EVENT_OBJECT_SHOW
            || event == EVENT_OBJECT_HIDE)
            && (object == OBJID_WINDOW.0 || object == OBJID_CLIENT.0)
        {
            let root = GetAncestor(hwnd, GA_ROOT);
            if is_taskbar_window(root) {
                OBSTACLE_EVENTS.with(|events| {
                    events.borrow_mut().insert(root.0 as u64);
                });
            }
        }
    }
}

pub(super) unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    // SAFETY: 指针来自 Host 的 Rc<RefCell<Inbox>>，只在窗口线程访问，销毁后才释放。
    unsafe {
        let inbox = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Inbox>;
        if message == WM_DESTROY && !inbox.is_null() {
            let accessible = (*inbox).borrow_mut().accessible.take();
            drop(accessible);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, message, w, l);
        }
        if message == WM_GETOBJECT && !inbox.is_null() {
            let result = (*inbox)
                .borrow_mut()
                .accessible
                .as_mut()
                .and_then(|adapter| adapter.object(w, l));
            if let Some(result) = result {
                // 转换会调用 UIA 并可能重入窗口过程，先释放 Inbox 借用。
                let result: accesskit_windows::LRESULT = result.into();
                return LRESULT(result.0);
            }
        }
        if message == WM_SETCURSOR && !inbox.is_null() {
            let cursor = (*inbox).borrow().cursor;
            if !cursor.is_invalid() {
                SetCursor(Some(cursor));
                return LRESULT(1);
            }
        }
        let point = POINT {
            x: l.0 as i16 as i32,
            y: (l.0 >> 16) as i16 as i32,
        };
        let event = match message {
            WM_LBUTTONDOWN => Some(Event::Down(point, GetKeyState(VK_SHIFT.0 as i32) < 0)),
            WM_LBUTTONDBLCLK => Some(Event::DoubleDown(point)),
            WM_RBUTTONDOWN if !inbox.is_null() && (*inbox).borrow().accessible.is_some() => {
                Some(Event::RightDown(point))
            }
            WM_RBUTTONUP if !inbox.is_null() && (*inbox).borrow().accessible.is_some() => {
                Some(Event::RightUp(point))
            }
            WM_MOUSEWHEEL if !inbox.is_null() => {
                let mut local = point;
                let mut client = RECT::default();
                if ScreenToClient(hwnd, &mut local).as_bool()
                    && GetClientRect(hwnd, &mut client).is_ok()
                    && local.x >= client.left
                    && local.x < client.right
                    && local.y >= client.top
                    && local.y < client.bottom
                {
                    Some(Event::Wheel {
                        point: local,
                        delta: (w.0 >> 16) as i16,
                        shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
                        left: GetKeyState(VK_LBUTTON.0 as i32) < 0,
                        right: GetKeyState(VK_RBUTTON.0 as i32) < 0,
                    })
                } else {
                    None
                }
            }
            WM_MOUSEMOVE => {
                if !inbox.is_null() {
                    let need_track = {
                        let mut state = (*inbox).borrow_mut();
                        if state.tracking_leave {
                            false
                        } else {
                            state.tracking_leave = true;
                            true
                        }
                    };
                    if need_track {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&raw mut tme).is_err() {
                            (*inbox).borrow_mut().tracking_leave = false;
                        }
                    }
                }
                Some(Event::Move(point))
            }
            WM_MOUSELEAVE => {
                if !inbox.is_null() {
                    (*inbox).borrow_mut().tracking_leave = false;
                }
                Some(Event::Leave)
            }
            WM_LBUTTONUP => Some(Event::Up(point)),
            WM_CONTEXTMENU if !inbox.is_null() && (*inbox).borrow().accessible.is_some() => {
                Some(Event::Context(point))
            }
            WM_CAPTURECHANGED => {
                if !inbox.is_null() && (*inbox).borrow().releasing_capture {
                    return LRESULT(0);
                }
                Some(Event::Cancel)
            }
            WM_CANCELMODE => Some(Event::Cancel),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                Some(Event::Paint)
            }
            WM_SHOWWINDOW if w.0 == 0 => Some(Event::ExternalHidden),
            WM_ERASEBKGND => return LRESULT(1),
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            _ => None,
        };
        if !inbox.is_null()
            && let Some(event) = event
        {
            let mut inbox = (*inbox).borrow_mut();
            if matches!(event, Event::Move(_))
                && matches!(inbox.events.back(), Some(Event::Move(_)))
            {
                inbox.events.pop_back();
            }
            inbox.events.push_back(event);
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, message, w, l)
    }
}

pub(super) fn release_capture_self(hwnd: HWND, inbox: &RefCell<Inbox>) {
    // SAFETY: 仅在仍由本窗口持有捕获时释放，释放前标记以忽略同步 WM_CAPTURECHANGED。
    unsafe {
        if GetCapture() == hwnd {
            inbox.borrow_mut().releasing_capture = true;
            let _ = ReleaseCapture();
            inbox.borrow_mut().releasing_capture = false;
        }
    }
}

pub(super) fn rect_equal(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

pub(super) fn axis(p: POINT, vertical: bool) -> i32 {
    if vertical { p.y } else { p.x }
}

pub(super) fn animations_enabled() -> bool {
    let mut enabled = BOOL(0);
    // SAFETY: 只查询动画偏好，BOOL 指针在同步调用期间有效，不修改系统设置。
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && enabled.as_bool()
    }
}

pub(super) const fn is_embeddable_taskbar_geometry(
    length_px: i32,
    thickness_px: i32,
    visible: bool,
    cloaked: bool,
    pid: u32,
) -> bool {
    visible && !cloaked && pid != 0 && length_px >= 32 && thickness_px > 8
}

pub(super) fn is_window_cloaked(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return true;
    }
    let mut cloaked = 0_u32;
    // SAFETY: 只读查询 DWM 隐藏态，缓冲长度为 u32，失败时保守视为未遮蔽。
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

pub(super) fn geometry(
    parent: HWND,
    generation: u64,
) -> windows::core::Result<(Identity, RECT, String, bool)> {
    // SAFETY: 只读取 Explorer 的 HWND，输出结构由本函数持有。
    unsafe {
        let mut client = RECT::default();
        GetClientRect(parent, &mut client)?;
        let mut origin = POINT::default();
        if !ClientToScreen(parent, &mut origin).as_bool() {
            return Err(Error::from_thread());
        }
        let screen = RECT {
            left: origin.x,
            top: origin.y,
            right: origin.x + client.right,
            bottom: origin.y + client.bottom,
        };
        let vertical = client.bottom > client.right;
        let monitor = MonitorFromWindow(parent, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() {
            return Err(Error::from_thread());
        }
        let length = if vertical {
            client.bottom
        } else {
            client.right
        };
        let thickness = if vertical {
            client.right
        } else {
            client.bottom
        };
        let visible_cross = if vertical {
            screen.right.min(info.monitorInfo.rcMonitor.right)
                - screen.left.max(info.monitorInfo.rcMonitor.left)
        } else {
            screen.bottom.min(info.monitorInfo.rcMonitor.bottom)
                - screen.top.max(info.monitorInfo.rcMonitor.top)
        };
        let visible = IsWindowVisible(parent).as_bool()
            && visible_cross * 5 >= thickness * 4
            && thickness > 8;
        let display = String::from_utf16_lossy(
            &info.szDevice[..info
                .szDevice
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(info.szDevice.len())],
        );
        Ok((
            Identity {
                hwnd: parent.0 as u64,
                generation,
                dpi: GetDpiForWindow(parent).max(96),
                length_px: length,
                thickness_px: thickness,
                vertical,
            },
            screen,
            display,
            visible,
        ))
    }
}

pub(super) fn monitor_bounds(parent: HWND) -> Option<(RECT, RECT)> {
    // SAFETY: 仅查询任务栏所在显示器的边界与工作区，info 在同步调用期间有效。
    unsafe {
        let monitor = MonitorFromWindow(parent, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &raw mut info)
            .as_bool()
            .then_some((info.rcMonitor, info.rcWork))
    }
}

pub(super) unsafe extern "system" fn enum_taskbars(hwnd: HWND, parameter: LPARAM) -> BOOL {
    // SAFETY: EnumWindows 同步调用，parameter 在枚举期间指向有效 Vec。
    unsafe {
        let mut name = [0u16; 32];
        let n = GetClassNameW(hwnd, &mut name);
        if n > 0 && is_taskbar_class_name(&name[..n as usize]) {
            (*(parameter.0 as *mut Vec<HWND>)).push(hwnd);
        }
        TRUE
    }
}

/// 枚举当前全部有效任务栏父窗：合并 `EnumWindows`、`FindWindowW`/`FindWindowExW` 与既有存活任务栏句柄校验。
/// Win11 开始菜单/浮层激活时 DWM 会将 `Shell_TrayWnd` 提升至沉浸 band，导致 `EnumWindows` 暂时跳过该句柄；
/// 补充 `FindWindowW` 与类名复核可彻底避免 `AF-HOST-025` 误删宿主窗口。
pub(super) fn scan_taskbar_parents(existing: &[HWND]) -> windows::core::Result<Vec<HWND>> {
    let mut parents = Vec::new();
    // SAFETY: EnumWindows 同步回调，仅写入本地 parents Vec。
    unsafe {
        EnumWindows(Some(enum_taskbars), LPARAM(&mut parents as *mut _ as isize))?;
    }
    let mut push_unique = |hwnd: HWND| {
        if !hwnd.is_invalid()
            && !parents.contains(&hwnd)
            // SAFETY: 只读检查 HWND 是否有效且窗口类仍为主/副任务栏，防止复用句柄混入。
            && unsafe { IsWindow(Some(hwnd)).as_bool() && is_taskbar_window(hwnd) }
        {
            parents.push(hwnd);
        }
    };
    // SAFETY: 只读按类名查找主任务栏与全部副任务栏顶层窗口。
    unsafe {
        if let Ok(main_tray) = FindWindowW(windows::core::w!("Shell_TrayWnd"), None) {
            push_unique(main_tray);
        }
        let mut secondary = HWND::default();
        for _ in 0..32 {
            let Ok(found) = FindWindowExW(
                None,
                (!secondary.is_invalid()).then_some(secondary),
                windows::core::w!("Shell_SecondaryTrayWnd"),
                None,
            ) else {
                break;
            };
            if found.is_invalid() || found == secondary {
                break;
            }
            push_unique(found);
            secondary = found;
        }
    }
    for &prev in existing {
        push_unique(prev);
    }
    Ok(parents)
}

pub(super) fn is_relevant_setting_section(section: &str) -> bool {
    section.eq_ignore_ascii_case("ImmersiveColorSet")
        || section.eq_ignore_ascii_case("WindowsThemeElement")
        || section.eq_ignore_ascii_case("Policy")
}

pub(super) fn is_theme_or_visual_setting_change(wparam: WPARAM, lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return wparam.0 == 0
            || wparam.0 == SPI_SETCLIENTAREAANIMATION.0 as usize
            || wparam.0 == SPI_SETHIGHCONTRAST.0 as usize;
    }
    const MAX_SECTION_UNITS: usize = 64;
    let ptr = lparam.0 as *const u16;
    let mut units = [0u16; MAX_SECTION_UNITS];
    let mut len = 0;
    // SAFETY: WM_SETTINGCHANGE 非空 LPARAM 指向以 NUL 结尾的 UTF-16 段名；有界读取避免越界扫描。
    unsafe {
        while len < MAX_SECTION_UNITS {
            let unit = ptr.add(len).read_unaligned();
            if unit == 0 {
                break;
            }
            units[len] = unit;
            len += 1;
        }
    }
    let section = String::from_utf16_lossy(&units[..len]);
    is_relevant_setting_section(&section)
}

pub(super) fn is_wallpaper_setting_change(wparam: WPARAM, _lparam: LPARAM) -> bool {
    wparam.0 == SPI_SETDESKWALLPAPER.0 as usize
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ForegroundSignature {
    pub hwnd: u64,
    pub zoomed: bool,
    pub rect: RECT,
}

impl Eq for ForegroundSignature {}

pub(super) fn window_visible_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: 只读查询窗口 DWM 扩展边框矩形，失败回退 GetWindowRect。
    unsafe {
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
        {
            return Some(rect);
        }
        GetWindowRect(hwnd, &raw mut rect).ok().map(|()| rect)
    }
}

pub(super) fn read_foreground_signature() -> Option<ForegroundSignature> {
    // SAFETY: 只读查询前台窗口句柄、最大化状态与可视边框。
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        let zoomed = IsZoomed(fg).as_bool();
        let rect = window_visible_rect(fg).unwrap_or_default();
        Some(ForegroundSignature {
            hwnd: fg.0 as u64,
            zoomed,
            rect,
        })
    }
}

pub(super) fn rect_covers_monitor(window: RECT, monitor: RECT) -> bool {
    window.left <= monitor.left
        && window.top <= monitor.top
        && window.right >= monitor.right
        && window.bottom >= monitor.bottom
}

fn exe_basename_lower(full_path: &str) -> Option<String> {
    let base = full_path.rsplit(['\\', '/']).next()?.trim();
    (!base.is_empty()).then(|| base.to_lowercase())
}

pub(super) fn process_exe_basename_lower(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: 以最小只读权限打开目标进程并查询 Win32 映像路径，栈缓冲有效且句柄用毕立即关闭。
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0_u16; 260];
        let mut len = buf.len() as u32;
        let query_ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &raw mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !query_ok || len == 0 {
            return None;
        }
        let full_path = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
        exe_basename_lower(&full_path)
    }
}

fn is_shell_overlay_window_identity(class_name: &str, process_exe_lower: Option<&str>) -> bool {
    if matches!(
        class_name,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "XamlExplorerHostIslandWindow"
            | "TopLevelWindowForOverflowXamlIsland"
            | "TaskListThumbnailWnd"
            | "MultitaskingViewFrame"
            | "ForegroundStaging"
            | "ApplicationManager_DesktopShellWindow"
            | "Shell_InputSwitchTopLevelWindow"
            | "ControlCenterWindow"
            | "Shell_LightDismissOverlay"
            | "Xaml_WindowedPopupClass"
            | "Windows.UI.Input.InputSite.WindowClass"
            | "Windows.UI.Composition.DesktopWindowContentBridge"
            | "PopupHost"
            | "TaskbarFrame"
    ) {
        return true;
    }
    const SHELL_OVERLAY_EXES: &[&str] = &[
        "startmenuexperiencehost.exe",
        "shellexperiencehost.exe",
        "searchui.exe",
        "searchhost.exe",
        "searchapp.exe",
        "shellhost.exe",
        "textinputhost.exe",
        "widgets.exe",
        "widgetboard.exe",
        "lockapp.exe",
        "crossdeviceresume.exe",
        "pickerhost.exe",
    ];
    if let Some(exe) = process_exe_lower {
        if SHELL_OVERLAY_EXES
            .iter()
            .any(|candidate| exe.eq_ignore_ascii_case(candidate))
        {
            return true;
        }
        if class_name == "Windows.UI.Core.CoreWindow" && exe.eq_ignore_ascii_case("explorer.exe") {
            return true;
        }
    }
    false
}

/// 全屏遮挡评估结果与安全结构化原因标签（供诊断日志记录状态跳变）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct FullscreenCoverReport {
    pub covered: bool,
    pub reason: &'static str,
}

#[allow(clippy::too_many_arguments)]
fn evaluate_fullscreen_cover(
    fg_exists: bool,
    fg_active: bool,
    fg_is_own: bool,
    fg_is_transparent: bool,
    fg_is_shell_overlay: bool,
    fg_on_monitor: bool,
    fg_covers_monitor: bool,
    quns_state: Option<windows::Win32::UI::Shell::QUERY_USER_NOTIFICATION_STATE>,
) -> FullscreenCoverReport {
    use windows::Win32::UI::Shell::{
        QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
    };
    if fg_exists && fg_is_shell_overlay {
        return FullscreenCoverReport {
            covered: false,
            reason: "shell_overlay_ignored",
        };
    }
    if fg_active {
        if fg_is_own {
            return FullscreenCoverReport {
                covered: false,
                reason: "own_foreground",
            };
        }
        if fg_is_transparent {
            return FullscreenCoverReport {
                covered: false,
                reason: "transparent_foreground",
            };
        }
    }
    if let Some(state) = quns_state
        && fg_on_monitor
    {
        if state == QUNS_RUNNING_D3D_FULL_SCREEN {
            return FullscreenCoverReport {
                covered: true,
                reason: "quns_d3d_fullscreen",
            };
        }
        if state == QUNS_PRESENTATION_MODE {
            return FullscreenCoverReport {
                covered: true,
                reason: "quns_presentation",
            };
        }
        // QUNS_BUSY 仅在活跃前台窗口实际覆盖整个显示器时才判遮挡，避免开始菜单/控制中心焦点切换误杀。
        if state == QUNS_BUSY && fg_active && fg_covers_monitor {
            return FullscreenCoverReport {
                covered: true,
                reason: "quns_busy_covered",
            };
        }
    }
    if fg_active && fg_covers_monitor {
        return FullscreenCoverReport {
            covered: true,
            reason: "fg_rect_covers_monitor",
        };
    }
    FullscreenCoverReport {
        covered: false,
        reason: if fg_active {
            "fg_not_fullscreen"
        } else {
            "no_active_fg"
        },
    }
}

pub(super) unsafe fn is_shell_overlay_window(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut cls = [0_u16; 256];
    let mut pid = 0_u32;
    // SAFETY: 只读查询窗口类名与所属进程 ID，栈缓冲在同步调用期间有效。
    let n = unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        GetClassNameW(hwnd, &mut cls)
    };
    let class_name = if n > 0 {
        String::from_utf16_lossy(&cls[..n as usize])
    } else {
        String::new()
    };
    let exe_lower = process_exe_basename_lower(pid);
    is_shell_overlay_window_identity(&class_name, exe_lower.as_deref())
}

pub(super) fn inspect_monitor_fullscreen_covered(monitor_rect: RECT) -> FullscreenCoverReport {
    // SAFETY: 只读查询前台窗口属性、所属进程与系统通知状态，不修改任何外部窗口。
    unsafe {
        let fg = GetForegroundWindow();
        let fg_exists = !fg.is_invalid();
        let fg_active = fg_exists && IsWindowVisible(fg).as_bool() && !IsIconic(fg).as_bool();
        let mut fg_is_own = false;
        let mut fg_is_transparent = false;
        let fg_is_shell_overlay = fg_exists && is_shell_overlay_window(fg);
        if fg_active && !fg_is_shell_overlay {
            let mut pid = 0_u32;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            fg_is_own = pid == GetCurrentProcessId();
            let ex_style = GetWindowLongPtrW(fg, GWL_EXSTYLE) as u32;
            fg_is_transparent = (ex_style & WS_EX_TRANSPARENT.0) != 0;
        }
        let fg_on_monitor = {
            let hmon = if !fg_exists {
                MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
            } else {
                MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST)
            };
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(hmon, &raw mut info).as_bool()
                && rect_equal(info.rcMonitor, monitor_rect)
        };
        let fg_covers_monitor = fg_active
            && !fg_is_shell_overlay
            && !fg_is_own
            && !fg_is_transparent
            && window_visible_rect(fg).is_some_and(|wr| rect_covers_monitor(wr, monitor_rect));
        let quns_state = SHQueryUserNotificationState().ok();
        evaluate_fullscreen_cover(
            fg_exists,
            fg_active,
            fg_is_own,
            fg_is_transparent,
            fg_is_shell_overlay,
            fg_on_monitor,
            fg_covers_monitor,
            quns_state,
        )
    }
}

pub(super) fn is_monitor_fullscreen_covered(monitor_rect: RECT) -> bool {
    inspect_monitor_fullscreen_covered(monitor_rect).covered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_covers_monitor_checks_all_four_edges() {
        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert!(rect_covers_monitor(monitor, monitor));
        assert!(rect_covers_monitor(
            RECT {
                left: -8,
                top: -8,
                right: 1928,
                bottom: 1088,
            },
            monitor
        ));
        assert!(!rect_covers_monitor(
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1032,
            },
            monitor
        ));
        assert!(!rect_covers_monitor(
            RECT {
                left: 1,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            monitor
        ));
    }

    #[test]
    fn wallpaper_setting_change_matches_spi_action() {
        assert!(is_wallpaper_setting_change(
            WPARAM(SPI_SETDESKWALLPAPER.0 as usize),
            LPARAM(0)
        ));
        assert!(!is_wallpaper_setting_change(WPARAM(0), LPARAM(0)));
        assert!(!is_wallpaper_setting_change(
            WPARAM(SPI_SETWORKAREA.0 as usize),
            LPARAM(0)
        ));
    }

    #[test]
    fn take_obstacle_events_is_read_once() {
        let _ = take_obstacle_events();
        assert!(take_obstacle_events().is_empty());
        OBSTACLE_EVENTS.with(|events| {
            let mut set = events.borrow_mut();
            set.insert(0x101);
            set.insert(0x202);
        });
        assert_eq!(take_obstacle_events(), BTreeSet::from([0x101, 0x202]));
        assert!(take_obstacle_events().is_empty());
    }

    #[test]
    fn take_window_state_changed_is_read_once() {
        let _ = take_window_state_changed();
        assert!(!take_window_state_changed());
        WINDOW_STATE_DIRTY.set(true);
        assert!(take_window_state_changed());
        assert!(!take_window_state_changed());
    }

    #[test]
    fn relevant_setting_section_filters_theme_and_policy_case_insensitively() {
        assert!(is_relevant_setting_section("ImmersiveColorSet"));
        assert!(is_relevant_setting_section("immersivecolorset"));
        assert!(is_relevant_setting_section("WindowsThemeElement"));
        assert!(is_relevant_setting_section("WINDOWSTHEMEELEMENT"));
        assert!(is_relevant_setting_section("Policy"));
        assert!(is_relevant_setting_section("policy"));

        assert!(!is_relevant_setting_section("Environment"));
        assert!(!is_relevant_setting_section("intl"));
        assert!(!is_relevant_setting_section(""));
    }

    #[test]
    fn setting_change_checks_wparam_when_lparam_is_null_and_reads_utf16_section() {
        assert!(is_theme_or_visual_setting_change(WPARAM(0), LPARAM(0)));
        assert!(is_theme_or_visual_setting_change(
            WPARAM(SPI_SETCLIENTAREAANIMATION.0 as usize),
            LPARAM(0)
        ));
        assert!(is_theme_or_visual_setting_change(
            WPARAM(SPI_SETHIGHCONTRAST.0 as usize),
            LPARAM(0)
        ));
        assert!(!is_theme_or_visual_setting_change(
            WPARAM(SPI_SETWORKAREA.0 as usize),
            LPARAM(0)
        ));

        let theme: Vec<u16> = "ImmersiveColorSet\0".encode_utf16().collect();
        assert!(is_theme_or_visual_setting_change(
            WPARAM(0),
            LPARAM(theme.as_ptr() as isize)
        ));

        let env: Vec<u16> = "Environment\0".encode_utf16().collect();
        assert!(!is_theme_or_visual_setting_change(
            WPARAM(0),
            LPARAM(env.as_ptr() as isize)
        ));
    }

    #[test]
    fn shell_overlay_identity_recognizes_win11_shell_classes_and_host_processes() {
        for class_name in [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "NotifyIconOverflowWindow",
            "XamlExplorerHostIslandWindow",
            "TopLevelWindowForOverflowXamlIsland",
            "TaskListThumbnailWnd",
            "MultitaskingViewFrame",
            "ForegroundStaging",
            "ApplicationManager_DesktopShellWindow",
            "Shell_InputSwitchTopLevelWindow",
            "ControlCenterWindow",
            "Shell_LightDismissOverlay",
            "Xaml_WindowedPopupClass",
            "Windows.UI.Input.InputSite.WindowClass",
            "Windows.UI.Composition.DesktopWindowContentBridge",
            "PopupHost",
            "TaskbarFrame",
        ] {
            assert!(
                is_shell_overlay_window_identity(class_name, None),
                "expected class {class_name} to match shell overlay"
            );
            assert!(
                is_shell_overlay_window_identity(class_name, Some("explorer.exe")),
                "expected class {class_name} with explorer.exe to match shell overlay"
            );
        }

        for exe in [
            "StartMenuExperienceHost.exe",
            "startmenuexperiencehost.exe",
            "ShellExperienceHost.exe",
            "shellexperiencehost.exe",
            "SearchHost.exe",
            "searchhost.exe",
            "searchapp.exe",
            "ShellHost.exe",
            "shellhost.exe",
            "textinputhost.exe",
            "Widgets.exe",
            "widgets.exe",
            "pickerhost.exe",
            "widgetboard.exe",
            "lockapp.exe",
            "crossdeviceresume.exe",
        ] {
            assert!(
                is_shell_overlay_window_identity("Windows.UI.Core.CoreWindow", Some(exe)),
                "expected host {exe} to match shell overlay"
            );
            assert!(
                is_shell_overlay_window_identity("CustomShellFlyoutClass", Some(exe)),
                "expected host {exe} with arbitrary class to match shell overlay"
            );
        }

        assert!(is_shell_overlay_window_identity(
            "Windows.UI.Core.CoreWindow",
            Some("explorer.exe")
        ));
        assert!(is_shell_overlay_window_identity(
            "Windows.UI.Core.CoreWindow",
            Some("Explorer.EXE")
        ));
    }

    #[test]
    fn shell_overlay_identity_rejects_regular_apps_and_non_shell_core_windows() {
        assert!(!is_shell_overlay_window_identity(
            "Chrome_WidgetWin_1",
            Some("chrome.exe")
        ));
        assert!(!is_shell_overlay_window_identity(
            "CabinetWClass",
            Some("explorer.exe")
        ));
        assert!(!is_shell_overlay_window_identity(
            "ApplicationFrameWindow",
            Some("ApplicationFrameHost.exe")
        ));
        assert!(!is_shell_overlay_window_identity(
            "ApplicationFrameWindow",
            Some("applicationframehost.exe")
        ));
        assert!(!is_shell_overlay_window_identity(
            "UnrealWindow",
            Some("cyberpunk2077.exe")
        ));
        assert!(!is_shell_overlay_window_identity(
            "UnityWndClass",
            Some("genshinimpact.exe")
        ));
        assert!(!is_shell_overlay_window_identity(
            "Windows.UI.Core.CoreWindow",
            Some("ApplicationFrameHost.exe")
        ));
        assert!(!is_shell_overlay_window_identity(
            "Windows.UI.Core.CoreWindow",
            Some("minecraft.windows.exe")
        ));
        assert!(!is_shell_overlay_window_identity(
            "Windows.UI.Core.CoreWindow",
            None
        ));
        assert!(!is_shell_overlay_window_identity("", None));
    }

    #[test]
    fn process_exe_basename_lower_parses_paths_and_queries_current_process() {
        assert_eq!(
            exe_basename_lower(
                r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe"
            ),
            Some("startmenuexperiencehost.exe".to_owned())
        );
        assert_eq!(
            exe_basename_lower("C:/Games/Steam/steamapps/common/Game/GameClient.EXE"),
            Some("gameclient.exe".to_owned())
        );
        assert_eq!(exe_basename_lower(""), None);
        assert_eq!(process_exe_basename_lower(0), None);

        // SAFETY: 只读获取当前测试进程自身 PID。
        let self_pid = unsafe { GetCurrentProcessId() };
        let current = process_exe_basename_lower(self_pid);
        assert!(
            current.as_deref().is_some_and(|name| {
                name.ends_with(".exe")
                    && !name.contains('\\')
                    && !name.contains('/')
                    && name == name.to_lowercase()
            }),
            "unexpected current process basename: {current:?}"
        );
    }

    #[test]
    fn evaluate_fullscreen_cover_guards_start_menu_control_center_and_quns_busy() {
        use windows::Win32::UI::Shell::{QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN};

        // Shell 浮层（开始菜单 / 控制中心）即使前台状态异常也不判遮挡。
        let shell =
            evaluate_fullscreen_cover(true, false, false, false, true, true, true, Some(QUNS_BUSY));
        assert!(!shell.covered);
        assert_eq!(shell.reason, "shell_overlay_ignored");

        // QUNS_BUSY 仅在活跃前台窗口实际覆盖整屏时才判遮挡，避免控制中心切换焦点误杀媒体栏。
        let busy_non_fs = evaluate_fullscreen_cover(
            true,
            true,
            false,
            false,
            false,
            true,
            false,
            Some(QUNS_BUSY),
        );
        assert!(!busy_non_fs.covered);
        assert_eq!(busy_non_fs.reason, "fg_not_fullscreen");

        let busy_inactive = evaluate_fullscreen_cover(
            true,
            false,
            false,
            false,
            false,
            true,
            true,
            Some(QUNS_BUSY),
        );
        assert!(!busy_inactive.covered);
        assert_eq!(busy_inactive.reason, "no_active_fg");

        let busy_fs =
            evaluate_fullscreen_cover(true, true, false, false, false, true, true, Some(QUNS_BUSY));
        assert!(busy_fs.covered);
        assert_eq!(busy_fs.reason, "quns_busy_covered");

        // D3D 独占全屏始终判定遮挡。
        let d3d = evaluate_fullscreen_cover(
            true,
            true,
            false,
            false,
            false,
            true,
            false,
            Some(QUNS_RUNNING_D3D_FULL_SCREEN),
        );
        assert!(d3d.covered);
        assert_eq!(d3d.reason, "quns_d3d_fullscreen");
    }
}
