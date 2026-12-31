//! 安全模式无头恢复动作与零插件极简原生 Win32 恢复窗口。

use std::io;
use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::settings::store::Store as SettingsStore;

pub fn default_settings_root() -> io::Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|path| PathBuf::from(path).join(af_contract::identity::DATA_DIR_NAME))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA unavailable"))
}

#[cfg(windows)]
pub(crate) fn log_directory(root: &Path, explicit_settings_root: bool) -> PathBuf {
    let env_override = std::env::var_os(af_contract::identity::ENV_LOG_DIR).map(PathBuf::from);
    if explicit_settings_root {
        env_override.unwrap_or_else(|| root.join(af_contract::identity::LOGS_SUBDIR))
    } else {
        env_override
            .or_else(af_diagnostics::directory)
            .unwrap_or_else(|| root.join(af_contract::identity::LOGS_SUBDIR))
    }
}

/// 标记插件禁用并同步写入设置（若 `settings.json` 缺失、损坏或处于只读保护则保持原样）。
pub fn disable_plugins(root: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        SettingsStore::disable_plugins_in(root)?;
    }
    af_diagnostics::safe_mode::set_plugins_disabled(root, true)?;
    Ok(())
}

/// 备份现有 `settings.json` 并强制恢复默认配置，同时清零崩溃计数与插件禁用标记。
pub fn reset_defaults_with_backup(root: &Path) -> io::Result<Option<PathBuf>> {
    #[cfg(windows)]
    {
        let backup = SettingsStore::force_reset_with_backup_in(root)?;
        af_diagnostics::safe_mode::clear_failures(root)?;
        af_diagnostics::safe_mode::set_plugins_disabled(root, false)?;
        Ok(backup)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows is required",
        ))
    }
}

/// 导出脱敏诊断包到 `diagnostic-exports` 同级目录。
pub fn export_diagnostics(logs_dir: &Path) -> io::Result<PathBuf> {
    af_diagnostics::export_from(logs_dir)
}

/// 清零连续启动失败计数，准备下一次正常启动。
pub fn clear_for_normal_boot(root: &Path) -> io::Result<()> {
    af_diagnostics::safe_mode::clear_failures(root)?;
    Ok(())
}

#[cfg(windows)]
pub fn run_recovery_window(root: PathBuf, explicit_settings_root: bool) -> io::Result<()> {
    ui::run(root, explicit_settings_root)
}

#[cfg(windows)]
mod ui {
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::io;
    use std::mem::size_of;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::{Path, PathBuf};
    use std::process::{Command as Process, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use af_contract::{Command, Request, Response};
    use af_wire::{connect, name, read_frame, security, write_frame};
    use tokio::net::windows::named_pipe::ClientOptions;
    use uuid::Uuid;
    use windows::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        COLOR_BTNFACE, CreateFontIndirectW, DeleteObject, GetSysColorBrush, HDC, HFONT, HGDIOBJ,
        SetBkMode, TRANSPARENT,
    };
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateGuid, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CreateMutexW};
    use windows::Win32::UI::HiDpi::{
        AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
        GWLP_USERDATA, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HMENU, IDC_ARROW, IDYES,
        IsDialogMessageW, LoadCursorW, MB_ICONWARNING, MB_YESNO, MSG, MessageBoxW,
        NONCLIENTMETRICSW, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN,
        SPI_GETNONCLIENTMETRICS, SW_RESTORE, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER,
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
        SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage,
        UnregisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
        WM_CTLCOLORSTATIC, WM_DESTROY, WM_SETFONT, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX,
        WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };
    use windows::core::{Error, HSTRING, PCWSTR, w};

    use super::{
        clear_for_normal_boot, disable_plugins, export_diagnostics, log_directory,
        reset_defaults_with_backup,
    };

    const CLASS_NAME: PCWSTR = w!("AFD.SafeMode.Recovery");
    const WINDOW_TITLE: PCWSTR = w!("AFD 安全模式");

    const CLIENT_WIDTH: i32 = 444;
    const CLIENT_HEIGHT: i32 = 350;

    const BTN_DISABLE_PLUGINS: u16 = 101;
    const BTN_RESET_SETTINGS: u16 = 102;
    const BTN_EXPORT_DIAG: u16 = 103;
    const BTN_OPEN_RELEASES: u16 = 104;
    const BTN_NORMAL_BOOT: u16 = 105;
    const BN_CLICKED: u16 = 0;

    const BS_PUSHBUTTON_STYLE: WINDOW_STYLE = WINDOW_STYLE(0x0000_0000);
    const BS_DEFPUSHBUTTON_STYLE: WINDOW_STYLE = WINDOW_STYLE(0x0000_0001);
    const SS_NOPREFIX_STYLE: WINDOW_STYLE = WINDOW_STYLE(0x0000_0080);

    const WM_APP_EXPORT_DONE: u32 = WM_APP + 1;
    const WM_APP_RELEASES_DONE: u32 = WM_APP + 2;
    const WM_APP_CONFIG_DONE: u32 = WM_APP + 3;

    const WORKER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
    const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(20);

    pub(super) struct WorkerGuard(pub(super) Arc<AtomicUsize>);

    impl Drop for WorkerGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Release);
        }
    }

    fn track_worker(
        workers: &Mutex<Vec<JoinHandle<()>>>,
        _active: &Arc<AtomicUsize>,
        handle: JoinHandle<()>,
    ) {
        let mut guard = workers.lock().unwrap_or_else(|p| p.into_inner());
        let mut index = 0;
        while index < guard.len() {
            if guard[index].is_finished() {
                let finished = guard.swap_remove(index);
                let _ = finished.join();
            } else {
                index += 1;
            }
        }
        guard.push(handle);
    }

    fn spawn_worker(
        state: &WindowState,
        thread_name: &'static str,
        work: impl FnOnce() + Send + 'static,
    ) -> io::Result<()> {
        state.active_workers.fetch_add(1, Ordering::AcqRel);
        let active = Arc::clone(&state.active_workers);
        let spawned = std::thread::Builder::new()
            .name(thread_name.into())
            .spawn(move || {
                let _guard = WorkerGuard(active);
                work();
            });
        match spawned {
            Ok(handle) => {
                track_worker(&state.workers, &state.active_workers, handle);
                Ok(())
            }
            Err(error) => {
                state.active_workers.fetch_sub(1, Ordering::Release);
                Err(error)
            }
        }
    }

    fn wait_for_workers(workers: &Mutex<Vec<JoinHandle<()>>>, timeout: Duration) {
        let mut pending = std::mem::take(&mut *workers.lock().unwrap_or_else(|p| p.into_inner()));
        let deadline = Instant::now() + timeout;
        loop {
            let mut remaining = Vec::new();
            for handle in pending {
                if handle.is_finished() {
                    let _ = handle.join();
                } else {
                    remaining.push(handle);
                }
            }
            if remaining.is_empty() || Instant::now() >= deadline {
                break;
            }
            pending = remaining;
            std::thread::sleep(WORKER_POLL_INTERVAL);
        }
    }

    struct OwnedFont(HFONT);

    impl Drop for OwnedFont {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: 字体句柄由 CreateFontIndirectW 创建并归本结构独占。
                let _ = unsafe { DeleteObject(HGDIOBJ(self.0.0)) };
            }
        }
    }

    struct OwnedWindow(HWND);

    impl Drop for OwnedWindow {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: 顶层窗口由本线程创建并独占，提前出错或消息循环退出后清理指针并销毁窗口。
                unsafe {
                    SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(self.0);
                }
            }
        }
    }

    struct WindowScope {
        // 字段按声明顺序释放：先销毁顶层及子窗口，再释放窗口状态，最后释放字体。
        window: OwnedWindow,
        state: Option<Box<WindowState>>,
        font: Option<OwnedFont>,
    }

    struct WindowState {
        root: PathBuf,
        explicit_settings_root: bool,
        logs_dir: PathBuf,
        status_label: HWND,
        btn_disable: HWND,
        btn_reset: HWND,
        btn_export: HWND,
        btn_releases: HWND,
        btn_boot: HWND,
        export_result: Arc<Mutex<Option<String>>>,
        releases_result: Arc<Mutex<Option<String>>>,
        config_result: Arc<Mutex<Option<(String, bool)>>>,
        alive: Arc<AtomicBool>,
        workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
        active_workers: Arc<AtomicUsize>,
    }

    fn scaled(logical_px: i32, scale: f32) -> i32 {
        (logical_px as f32 * scale).round() as i32
    }

    pub(super) fn run(root: PathBuf, explicit_settings_root: bool) -> io::Result<()> {
        let mutex_name = HSTRING::from(af_contract::identity::MUTEX_SAFE_MODE);
        // SAFETY: 互斥体名称为当前会话有效 NUL 结尾 UTF-16，返回句柄立即交由 OwnedHandle 管理。
        let (_mutex, already_exists) = unsafe {
            let raw = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr()))?;
            let exists = GetLastError() == ERROR_ALREADY_EXISTS;
            (OwnedHandle::from_raw_handle(raw.0), exists)
        };
        if already_exists {
            // SAFETY: 按静态类名查找已打开的恢复窗口，仅前置显示不夺取句柄所有权。
            if let Ok(existing) = unsafe { FindWindowW(CLASS_NAME, PCWSTR::null()) }
                && !existing.is_invalid()
            {
                // SAFETY: 句柄刚由 FindWindowW 返回，恢复最小化并请求前台显示。
                unsafe {
                    let _ = ShowWindow(existing, SW_RESTORE);
                    let _ = SetForegroundWindow(existing);
                }
            }
            return Ok(());
        }

        // SAFETY: 空参数获取本进程模块句柄，无需释放。
        let module = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        // SAFETY: 加载系统标准箭头光标与对话框底色画刷。
        let (cursor, background) = unsafe {
            (
                LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                GetSysColorBrush(COLOR_BTNFACE),
            )
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module,
            hCursor: cursor,
            hbrBackground: background,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: 类名与窗口过程均具备静态生命周期。
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(Error::from_thread().into());
        }
        let result = run_registered(module, root, explicit_settings_root);
        // SAFETY: 窗口已在当前线程销毁，注销同一模块注册的类名。
        let _ = unsafe { UnregisterClassW(CLASS_NAME, Some(module)) };
        result
    }

    fn run_registered(
        module: HINSTANCE,
        root: PathBuf,
        explicit_settings_root: bool,
    ) -> io::Result<()> {
        let ex_style = WINDOW_EX_STYLE::default();
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        // SAFETY: 窗口类已在本线程注册，先隐藏创建顶层窗口以便按实际显示器 DPI 缩放尺寸与子控件。
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                CLASS_NAME,
                WINDOW_TITLE,
                style,
                0,
                0,
                CLIENT_WIDTH,
                CLIENT_HEIGHT,
                None,
                None,
                Some(module),
                None,
            )?
        };
        let mut scope = WindowScope {
            window: OwnedWindow(hwnd),
            state: None,
            font: None,
        };

        // SAFETY: hwnd 刚由当前线程创建且尚未销毁，用于查询 Per-Monitor DPI。
        let dpi = match unsafe { GetDpiForWindow(hwnd) } {
            0 => 96,
            value => value,
        };
        let scale = dpi as f32 / 96.0;
        let client_w = scaled(CLIENT_WIDTH, scale);
        let client_h = scaled(CLIENT_HEIGHT, scale);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: client_w,
            bottom: client_h,
        };
        // SAFETY: rect 为可写局部变量，按窗口样式与实际 DPI 计算外框尺寸。
        let (outer_w, outer_h) = if unsafe {
            AdjustWindowRectExForDpi(&mut rect, style, false, ex_style, dpi)
        }
        .is_ok()
        {
            (rect.right - rect.left, rect.bottom - rect.top)
        } else {
            (client_w + scaled(16, scale), client_h + scaled(39, scale))
        };
        // SAFETY: 查询主屏幕尺寸并调整顶层窗口位置和外框大小。
        unsafe {
            let sx = GetSystemMetrics(SM_CXSCREEN);
            let sy = GetSystemMetrics(SM_CYSCREEN);
            let x = (sx - outer_w).max(0) / 2;
            let y = (sy - outer_h).max(0) / 2;
            let _ = SetWindowPos(
                hwnd,
                None,
                x,
                y,
                outer_w,
                outer_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        scope.font = create_message_font(dpi);
        let s = |v: i32| scaled(v, scale);
        let intro = create_static(
            module,
            hwnd,
            "检测到 AFD 连续启动异常或已手动进入安全模式。\n请选择下方恢复操作，完成后可重新正常启动。",
            s(20),
            s(16),
            s(404),
            s(44),
        )?;
        let btn_disable = create_button(
            module,
            hwnd,
            "禁用所有插件",
            BTN_DISABLE_PLUGINS,
            s(20),
            s(72),
            s(404),
            s(34),
            false,
        )?;
        let btn_reset = create_button(
            module,
            hwnd,
            "恢复默认设置并备份",
            BTN_RESET_SETTINGS,
            s(20),
            s(116),
            s(404),
            s(34),
            false,
        )?;
        let btn_export = create_button(
            module,
            hwnd,
            "导出诊断包…",
            BTN_EXPORT_DIAG,
            s(20),
            s(160),
            s(404),
            s(34),
            false,
        )?;
        let btn_releases = create_button(
            module,
            hwnd,
            "打开新版下载页…",
            BTN_OPEN_RELEASES,
            s(20),
            s(204),
            s(404),
            s(34),
            false,
        )?;
        let btn_boot = create_button(
            module,
            hwnd,
            "重置计数并正常启动",
            BTN_NORMAL_BOOT,
            s(20),
            s(248),
            s(404),
            s(36),
            true,
        )?;
        let status_label = create_static(module, hwnd, "就绪。", s(20), s(298), s(404), s(36))?;

        if let Some(font) = &scope.font {
            for control in [
                intro,
                btn_disable,
                btn_reset,
                btn_export,
                btn_releases,
                btn_boot,
                status_label,
            ] {
                apply_font(control, font.0);
            }
        }

        let logs_dir = log_directory(&root, explicit_settings_root);
        let state = Box::new(WindowState {
            root,
            explicit_settings_root,
            logs_dir,
            status_label,
            btn_disable,
            btn_reset,
            btn_export,
            btn_releases,
            btn_boot,
            export_result: Arc::new(Mutex::new(None)),
            releases_result: Arc::new(Mutex::new(None)),
            config_result: Arc::new(Mutex::new(None)),
            alive: Arc::new(AtomicBool::new(true)),
            workers: Arc::new(Mutex::new(Vec::new())),
            active_workers: Arc::new(AtomicUsize::new(0)),
        });
        let state_ptr = (&raw const *state) as isize;
        scope.state = Some(state);
        // SAFETY: state 由 scope.state 持有，scope.window 会先于 state 和 font 销毁并清零 GWLP_USERDATA。
        unsafe {
            SetWindowLongPtrW(scope.window.0, GWLP_USERDATA, state_ptr);
            let _ = ShowWindow(scope.window.0, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(scope.window.0);
        }

        let loop_result = pump(scope.window.0);
        if let Some(state) = &scope.state {
            state.alive.store(false, Ordering::Release);
            wait_for_workers(&state.workers, WORKER_SHUTDOWN_TIMEOUT);
        }
        drop(scope);
        loop_result
    }

    fn pump(hwnd: HWND) -> io::Result<()> {
        let mut message = MSG::default();
        loop {
            // SAFETY: 当前线程持有窗口消息队列，message 缓冲区在调用期间有效。
            match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
                0 => return Ok(()),
                -1 => return Err(Error::from_thread().into()),
                _ => {}
            }
            // SAFETY: 将当前队列取出的有效消息交给对话框导航或标准消息分发。
            unsafe {
                if !IsDialogMessageW(hwnd, &message).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }

    fn create_message_font(dpi: u32) -> Option<OwnedFont> {
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        // SAFETY: cbSize 与结构体大小一致，按窗口实际 DPI 查询系统消息字体，失败时回退标准查询。
        let loaded = unsafe {
            SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS.0,
                size_of::<NONCLIENTMETRICSW>() as u32,
                Some((&raw mut metrics).cast()),
                0,
                dpi,
            )
            .is_ok()
                || SystemParametersInfoW(
                    SPI_GETNONCLIENTMETRICS,
                    size_of::<NONCLIENTMETRICSW>() as u32,
                    Some((&raw mut metrics).cast()),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
                .is_ok()
        };
        if !loaded {
            return None;
        }
        // SAFETY: lfMessageFont 已由系统填充，成功返回的 HFONT 交由 OwnedFont 管理。
        let font = unsafe { CreateFontIndirectW(&metrics.lfMessageFont) };
        (!font.is_invalid()).then_some(OwnedFont(font))
    }

    fn apply_font(control: HWND, font: HFONT) {
        // SAFETY: control 与 font 同属当前 UI 线程，字体生命周期覆盖窗口全过程。
        unsafe {
            let _ = SendMessageW(
                control,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
    }

    fn create_static(
        module: HINSTANCE,
        parent: HWND,
        text: &str,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> io::Result<HWND> {
        let title = HSTRING::from(text);
        // SAFETY: 父窗口归当前线程所有，系统预定义 STATIC 类名和标题文本在调用期间有效。
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                &title,
                WS_CHILD | WS_VISIBLE | SS_NOPREFIX_STYLE,
                x,
                y,
                width,
                height,
                Some(parent),
                None,
                Some(module),
                None,
            )?
        };
        Ok(hwnd)
    }

    #[allow(clippy::too_many_arguments)]
    fn create_button(
        module: HINSTANCE,
        parent: HWND,
        text: &str,
        id: u16,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        default_button: bool,
    ) -> io::Result<HWND> {
        let title = HSTRING::from(text);
        let button_style = if default_button {
            BS_DEFPUSHBUTTON_STYLE
        } else {
            BS_PUSHBUTTON_STYLE
        };
        // SAFETY: 父窗口归当前线程所有，HMENU 槽位按 Win32 子控件约定存放控件 ID。
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("BUTTON"),
                &title,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | button_style,
                x,
                y,
                width,
                height,
                Some(parent),
                Some(HMENU(usize::from(id) as *mut c_void)),
                Some(module),
                None,
            )?
        };
        Ok(hwnd)
    }

    fn set_status(label: HWND, text: &str) {
        let content = HSTRING::from(text);
        // SAFETY: label 为当前线程拥有的子控件，HSTRING 在调用期间有效。
        let _ = unsafe { SetWindowTextW(label, &content) };
    }

    fn set_config_buttons_enabled(state: &WindowState, enabled: bool) {
        for button in [state.btn_disable, state.btn_reset, state.btn_boot] {
            // SAFETY: 按钮均归当前 UI 线程拥有。
            let _ = unsafe { EnableWindow(button, enabled) };
        }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let result = catch_unwind(AssertUnwindSafe(|| {
            handle_message(hwnd, message, wparam, lparam)
        }));
        match result {
            Ok(Some(lresult)) => lresult,
            Ok(None) | Err(_) => {
                // SAFETY: 兜底将消息原样交给默认窗口过程，确保恢复窗口不发生二次崩溃。
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
    }

    fn handle_message(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Option<LRESULT> {
        // SAFETY: GWLP_USERDATA 仅由当前 UI 线程在窗口生命周期内读写。
        let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
        match message {
            WM_CTLCOLORSTATIC => {
                // SAFETY: wparam 在 WM_CTLCOLORSTATIC 中为系统提供的静态文本设备上下文。
                unsafe {
                    SetBkMode(HDC(wparam.0 as _), TRANSPARENT);
                    return Some(LRESULT(GetSysColorBrush(COLOR_BTNFACE).0 as isize));
                }
            }
            WM_COMMAND if !state_ptr.is_null() => {
                let id = (wparam.0 & 0xffff) as u16;
                let code = ((wparam.0 >> 16) & 0xffff) as u16;
                if code == BN_CLICKED {
                    // SAFETY: 指针由 run_registered 在窗口存活期间保持有效，且仅在本线程解引用。
                    let state = unsafe { &*state_ptr };
                    on_button_clicked(hwnd, state, id);
                    return Some(LRESULT(0));
                }
            }
            WM_APP_EXPORT_DONE if !state_ptr.is_null() => {
                // SAFETY: 指针在窗口存活期间有效且仅在 UI 线程访问。
                let state = unsafe { &*state_ptr };
                if let Some(text) = state
                    .export_result
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
                {
                    set_status(state.status_label, &text);
                }
                // SAFETY: 按钮归当前 UI 线程拥有。
                let _ = unsafe { EnableWindow(state.btn_export, true) };
                return Some(LRESULT(0));
            }
            WM_APP_RELEASES_DONE if !state_ptr.is_null() => {
                // SAFETY: 指针在窗口存活期间有效且仅在 UI 线程访问。
                let state = unsafe { &*state_ptr };
                if let Some(text) = state
                    .releases_result
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
                {
                    set_status(state.status_label, &text);
                }
                // SAFETY: 按钮归当前 UI 线程拥有。
                let _ = unsafe { EnableWindow(state.btn_releases, true) };
                return Some(LRESULT(0));
            }
            WM_APP_CONFIG_DONE if !state_ptr.is_null() => {
                // SAFETY: 指针在窗口存活期间有效且仅在 UI 线程访问。
                let state = unsafe { &*state_ptr };
                if let Some((text, close_window)) = state
                    .config_result
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
                {
                    if close_window {
                        // SAFETY: 正常服务已拉起，关闭恢复窗口结束安全模式。
                        let _ = unsafe { DestroyWindow(hwnd) };
                        return Some(LRESULT(0));
                    }
                    set_status(state.status_label, &text);
                }
                set_config_buttons_enabled(state, true);
                return Some(LRESULT(0));
            }
            WM_CLOSE => {
                if !state_ptr.is_null() {
                    // SAFETY: 指针由 run_registered 在窗口存活期间保持有效，且仅在本线程解引用。
                    let state = unsafe { &*state_ptr };
                    if state.active_workers.load(Ordering::Acquire) > 0 {
                        set_status(state.status_label, "正在执行恢复操作，请稍候…");
                        return Some(LRESULT(0));
                    }
                }
                // SAFETY: 当前线程拥有该顶层窗口。
                let _ = unsafe { DestroyWindow(hwnd) };
                return Some(LRESULT(0));
            }
            WM_DESTROY => {
                if !state_ptr.is_null() {
                    // SAFETY: 销毁前标记存活状态为 false 并清零 GWLP_USERDATA。
                    unsafe {
                        (*state_ptr).alive.store(false, Ordering::Release);
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    }
                }
                // SAFETY: 通知当前线程的消息循环退出。
                unsafe { PostQuitMessage(0) };
                return Some(LRESULT(0));
            }
            _ => {}
        }
        None
    }

    fn spawn_config_action(
        hwnd: HWND,
        state: &WindowState,
        thread_name: &'static str,
        busy_status: &str,
        fail_status: &str,
        work: impl FnOnce(PathBuf, bool) -> (String, bool) + Send + 'static,
    ) {
        set_config_buttons_enabled(state, false);
        set_status(state.status_label, busy_status);
        let root = state.root.clone();
        let explicit = state.explicit_settings_root;
        let slot = Arc::clone(&state.config_result);
        let alive = Arc::clone(&state.alive);
        let hwnd_raw = hwnd.0 as usize;
        let spawned = spawn_worker(state, thread_name, move || {
            let outcome = work(root, explicit);
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(outcome);
            if alive.load(Ordering::Acquire) {
                // SAFETY: 仅在窗口仍存活时投递完成消息，不解引用窗口状态。
                let _ = unsafe {
                    PostMessageW(
                        Some(HWND(hwnd_raw as *mut c_void)),
                        WM_APP_CONFIG_DONE,
                        WPARAM(0),
                        LPARAM(0),
                    )
                };
            }
        });
        if spawned.is_err() {
            set_config_buttons_enabled(state, true);
            set_status(state.status_label, fail_status);
        }
    }

    fn on_button_clicked(hwnd: HWND, state: &WindowState, id: u16) {
        let outcome = catch_unwind(AssertUnwindSafe(|| match id {
            BTN_DISABLE_PLUGINS => {
                spawn_config_action(
                    hwnd,
                    state,
                    "af-safe-disable",
                    "正在禁用所有插件…",
                    "无法启动禁用插件任务。",
                    |root, explicit| {
                        if !explicit {
                            stop_running_runtime_and_wait(&root);
                        }
                        let msg = match disable_plugins(&root) {
                            Ok(()) => "已禁用所有插件，可尝试正常启动。",
                            Err(_) => "禁用插件失败，请先退出占用的 AFD 进程。",
                        };
                        (msg.to_owned(), false)
                    },
                );
            }
            BTN_RESET_SETTINGS => {
                // SAFETY: hwnd 为当前线程拥有的顶层窗口，文案为静态 NUL 结尾 UTF-16。
                let confirmed = unsafe {
                    MessageBoxW(
                        Some(hwnd),
                        w!(
                            "此操作会先备份当前配置文件为 settings.safe-backup.*.json，再恢复为默认设置并清零启动计数。是否继续？"
                        ),
                        w!("确认恢复默认设置"),
                        MB_YESNO | MB_ICONWARNING,
                    )
                };
                if confirmed != IDYES {
                    return;
                }
                spawn_config_action(
                    hwnd,
                    state,
                    "af-safe-reset",
                    "正在备份并恢复默认设置…",
                    "无法启动恢复默认设置任务。",
                    |root, explicit| {
                        if !explicit {
                            stop_running_runtime_and_wait(&root);
                        }
                        let msg = match reset_defaults_with_backup(&root) {
                            Ok(Some(_)) => "已备份旧配置并恢复默认设置，可重新正常启动。",
                            Ok(None) => "已恢复默认设置，可重新正常启动。",
                            Err(_) => "恢复默认设置失败，请检查目录权限或占用进程。",
                        };
                        (msg.to_owned(), false)
                    },
                );
            }
            BTN_EXPORT_DIAG => {
                // SAFETY: 按钮归当前 UI 线程拥有。
                let _ = unsafe { EnableWindow(state.btn_export, false) };
                set_status(state.status_label, "正在导出诊断包…");
                let logs_dir = state.logs_dir.clone();
                let slot = Arc::clone(&state.export_result);
                let alive = Arc::clone(&state.alive);
                let hwnd_raw = hwnd.0 as usize;
                let spawned = spawn_worker(state, "af-safe-export", move || {
                    let status = match export_diagnostics(&logs_dir) {
                        Ok(path) => {
                            let _ = af_diagnostics::open_directory(&path);
                            "诊断包已导出，已打开所在目录。".to_owned()
                        }
                        Err(_) => "导出诊断包失败，请检查日志目录权限。".to_owned(),
                    };
                    *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(status);
                    if alive.load(Ordering::Acquire) {
                        // SAFETY: 仅在窗口仍存活时投递自定义完成消息，不解引用窗口状态。
                        let _ = unsafe {
                            PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                WM_APP_EXPORT_DONE,
                                WPARAM(0),
                                LPARAM(0),
                            )
                        };
                    }
                });
                if spawned.is_err() {
                    // SAFETY: 启动线程失败时立即恢复按钮可点击态。
                    let _ = unsafe { EnableWindow(state.btn_export, true) };
                    set_status(state.status_label, "无法启动诊断包导出任务。");
                }
            }
            BTN_OPEN_RELEASES => {
                // SAFETY: 按钮归当前 UI 线程拥有。
                let _ = unsafe { EnableWindow(state.btn_releases, false) };
                set_status(state.status_label, "正在打开新版下载页…");
                let slot = Arc::clone(&state.releases_result);
                let alive = Arc::clone(&state.alive);
                let hwnd_raw = hwnd.0 as usize;
                let spawned = spawn_worker(state, "af-safe-releases", move || {
                    let status = match open_url(crate::update::RELEASE_PAGE) {
                        Ok(()) => "已在默认浏览器中打开新版下载页。".to_owned(),
                        Err(_) => "打开下载页失败，请检查默认浏览器设置。".to_owned(),
                    };
                    *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(status);
                    if alive.load(Ordering::Acquire) {
                        // SAFETY: 仅在窗口仍存活时投递完成通知。
                        let _ = unsafe {
                            PostMessageW(
                                Some(HWND(hwnd_raw as *mut c_void)),
                                WM_APP_RELEASES_DONE,
                                WPARAM(0),
                                LPARAM(0),
                            )
                        };
                    }
                });
                if spawned.is_err() {
                    // SAFETY: 启动线程失败时立即恢复按钮。
                    let _ = unsafe { EnableWindow(state.btn_releases, true) };
                    set_status(state.status_label, "无法启动浏览器打开任务。");
                }
            }
            BTN_NORMAL_BOOT => {
                spawn_config_action(
                    hwnd,
                    state,
                    "af-safe-boot",
                    "正在重置计数并启动服务…",
                    "无法启动正常重启任务。",
                    |root, explicit| {
                        if !explicit {
                            stop_running_runtime_and_wait(&root);
                        }
                        if clear_for_normal_boot(&root).is_err() {
                            return ("重置启动计数失败，请检查配置目录权限。".to_owned(), false);
                        }
                        match spawn_normal_runtime(&root, explicit) {
                            Ok(()) => ("已启动正常服务。".to_owned(), true),
                            Err(_) => ("拉起正常服务失败，请手动重新打开。".to_owned(), false),
                        }
                    },
                );
            }
            _ => {}
        }));
        if outcome.is_err() {
            set_status(state.status_label, "操作异常中断，已安全拦截。");
        }
    }

    pub(super) fn normal_runtime_args(
        exe: &Path,
        root: &Path,
        explicit_settings_root: bool,
    ) -> Vec<std::ffi::OsString> {
        let mut args = Vec::new();
        if af_contract::identity::is_unified_executable(exe) {
            if explicit_settings_root {
                args.push(af_contract::identity::ROLE_RUNTIME_ARG.into());
                args.push("serve".into());
                args.push("--settings-root".into());
                args.push(root.as_os_str().to_os_string());
            }
        } else {
            args.push("serve".into());
            if explicit_settings_root {
                args.push("--settings-root".into());
                args.push(root.as_os_str().to_os_string());
            }
        }
        args
    }

    fn spawn_normal_runtime(root: &Path, explicit_settings_root: bool) -> io::Result<()> {
        let exe = std::env::current_exe()?;
        let args = normal_runtime_args(&exe, root, explicit_settings_root);
        let mut command = Process::new(exe);
        command.args(args);
        command
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }

    fn open_url(url: &str) -> windows::core::Result<()> {
        // SAFETY: 后台独立线程初始化 STA，作用域结束时配对调用 CoUninitialize。
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()? };
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                // SAFETY: 仅在当前线程成功初始化 STA 后配对释放。
                unsafe { CoUninitialize() };
            }
        }
        let _apartment = Apartment;
        let target = HSTRING::from(url);
        let mut request = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("open"),
            lpFile: PCWSTR(target.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: 动词与 URL 均为有效 NUL 结尾 UTF-16，同步执行 Shell 打开。
        unsafe { ShellExecuteExW(&mut request) }
    }

    fn new_request_id() -> Uuid {
        // SAFETY: CoCreateGuid 按值返回新的 128 位 GUID，不借用外部缓冲区。
        if let Ok(guid) = unsafe { CoCreateGuid() } {
            let id = Uuid::from_fields(guid.data1, guid.data2, guid.data3, &guid.data4);
            if !id.is_nil() {
                return id;
            }
        }
        Uuid::from_u128(1)
    }

    fn settings_lock_released(root: &Path) -> bool {
        let lock_path = root.join("settings.lock");
        if !lock_path.exists() {
            return true;
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&lock_path)
            .is_ok()
    }

    /// 通知同登录会话中运行的全局 `af-runtime` 主动退出，并轮询等待管道与 `settings.lock` 释放（上限 1.5s）。
    fn stop_running_runtime_and_wait(root: &Path) {
        let Ok(sid) = security::current_logon_sid() else {
            return;
        };
        let pipe_name = name(&sid);
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        runtime.block_on(async {
            let stopped = tokio::time::timeout(Duration::from_millis(600), async {
                let mut pipe = connect(&pipe_name).await?;
                security::check_peer(&pipe, &sid, true)?;
                let request = Request::new(new_request_id(), Command::Stop);
                write_frame(&mut pipe, &request).await?;
                let _ = read_frame::<Response>(&mut pipe).await;
                io::Result::Ok(())
            })
            .await;
            if !matches!(stopped, Ok(Ok(()))) {
                return;
            }
            let deadline = tokio::time::Instant::now() + Duration::from_millis(1_500);
            while tokio::time::Instant::now() < deadline {
                let pipe_closed = matches!(
                    ClientOptions::new().open(&pipe_name),
                    Err(error) if error.kind() == io::ErrorKind::NotFound
                );
                if pipe_closed && settings_lock_released(root) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::fs;

    use af_diagnostics::safe_mode::{DEFAULT_FAILURE_THRESHOLD, StartupDisposition, StartupGuard};

    use super::*;

    #[test]
    fn disable_plugins_and_reset_defaults_recover_corrupt_and_future_schema_settings() {
        // 1. 损坏 settings.json 场景
        let corrupt_dir = tempfile::tempdir().unwrap();
        let corrupt_bytes = b"{broken json!!!";
        fs::write(corrupt_dir.path().join("settings.json"), corrupt_bytes).unwrap();

        let _ = StartupGuard::begin(corrupt_dir.path(), 1).unwrap();
        assert!(matches!(
            StartupGuard::begin(corrupt_dir.path(), 1).unwrap(),
            StartupDisposition::EnterSafeMode(_)
        ));

        let backup = reset_defaults_with_backup(corrupt_dir.path())
            .unwrap()
            .expect("corrupt settings should be backed up");
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("settings.safe-backup.")
        );
        assert_eq!(fs::read(&backup).unwrap(), corrupt_bytes);

        let state = af_diagnostics::safe_mode::load(corrupt_dir.path());
        assert_eq!(state.consecutive_failures, 0);
        assert!(!state.starting);
        assert!(!state.plugins_disabled);

        let reopened = SettingsStore::open(corrupt_dir.path().to_path_buf()).unwrap();
        let snap = reopened.snapshot();
        assert!(!snap.read_only);
        assert_eq!(snap.revision, 0);
        assert!(snap.current.application.plugins_enabled);
        drop(reopened);

        // 正常设置下禁用插件会同步写入 settings.json 与 safe-mode.json
        disable_plugins(corrupt_dir.path()).unwrap();
        assert!(af_diagnostics::safe_mode::load(corrupt_dir.path()).plugins_disabled);
        let after_disable = SettingsStore::open(corrupt_dir.path().to_path_buf()).unwrap();
        assert!(!after_disable.snapshot().current.application.plugins_enabled);
        drop(after_disable);

        // 2. 未来 schema 只读 settings.json 场景
        let future_dir = tempfile::tempdir().unwrap();
        let future_bytes = br#"{"schema":99,"format":"schema99","future":true}"#;
        fs::write(future_dir.path().join("settings.json"), future_bytes).unwrap();

        // 只读模式下 disable_plugins 仍成功，且不破坏原文件
        disable_plugins(future_dir.path()).unwrap();
        assert!(af_diagnostics::safe_mode::load(future_dir.path()).plugins_disabled);
        assert_eq!(
            fs::read(future_dir.path().join("settings.json")).unwrap(),
            future_bytes
        );

        // 强制备份重置能够解除未来 schema 只读并原样保留备份
        let future_backup = reset_defaults_with_backup(future_dir.path())
            .unwrap()
            .expect("future schema settings should be backed up");
        assert_eq!(fs::read(&future_backup).unwrap(), future_bytes);
        let recovered = SettingsStore::open(future_dir.path().to_path_buf()).unwrap();
        assert!(!recovered.snapshot().read_only);
        assert!(recovered.snapshot().current.application.plugins_enabled);
    }

    #[test]
    fn export_diagnostics_and_clear_for_normal_boot_work_headless() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join("runtime.jsonl"),
            "{\"log_schema\":1,\"process\":\"af-runtime\",\"event\":\"AF-CRASH-004\",\"result\":\"safe_mode\"}\n",
        )
        .unwrap();

        let bundle = export_diagnostics(&logs).unwrap();
        assert!(bundle.join("manifest.json").is_file());
        let exported = fs::read_to_string(bundle.join("runtime.jsonl")).unwrap();
        assert!(exported.contains("AF-CRASH-004"));

        let _ = StartupGuard::begin(dir.path(), DEFAULT_FAILURE_THRESHOLD).unwrap();
        let _ = StartupGuard::begin(dir.path(), DEFAULT_FAILURE_THRESHOLD).unwrap();
        assert!(matches!(
            StartupGuard::begin(dir.path(), DEFAULT_FAILURE_THRESHOLD).unwrap(),
            StartupDisposition::EnterSafeMode(_)
        ));
        clear_for_normal_boot(dir.path()).unwrap();
        let cleared = af_diagnostics::safe_mode::load(dir.path());
        assert_eq!(cleared.consecutive_failures, 0);
        assert!(!cleared.starting);
    }

    #[test]
    fn disable_plugins_fails_without_writing_safe_mode_when_settings_lock_is_held() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let _lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(root.join("settings.lock"))
            .unwrap();

        assert!(disable_plugins(root).is_err());
        assert!(!af_diagnostics::safe_mode::state_path(root).exists());
        assert!(!af_diagnostics::safe_mode::load(root).plugins_disabled);
    }

    #[test]
    fn disable_plugins_keeps_corrupt_settings_intact_without_quarantine() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let corrupt_bytes = b"{broken json!!!";
        fs::write(root.join("settings.json"), corrupt_bytes).unwrap();

        disable_plugins(root).unwrap();

        assert_eq!(fs::read(root.join("settings.json")).unwrap(), corrupt_bytes);
        assert!(!fs::read_dir(root).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("settings.corrupt.")
        }));
        assert!(af_diagnostics::safe_mode::load(root).plugins_disabled);
    }

    #[test]
    fn normal_runtime_args_distinguish_unified_and_standalone_executables() {
        let root = Path::new(r"C:\Temp\afd-root");
        let unified = Path::new(r"C:\Program Files\AF-Desktop\AF-Desktop.exe");
        let standalone = Path::new(r"C:\Dev\af-runtime.exe");

        assert!(ui::normal_runtime_args(unified, root, false).is_empty());
        assert_eq!(
            ui::normal_runtime_args(unified, root, true),
            vec![
                std::ffi::OsString::from(af_contract::identity::ROLE_RUNTIME_ARG),
                std::ffi::OsString::from("serve"),
                std::ffi::OsString::from("--settings-root"),
                std::ffi::OsString::from(root),
            ]
        );
        assert_eq!(
            ui::normal_runtime_args(standalone, root, false),
            vec![std::ffi::OsString::from("serve")]
        );
        assert_eq!(
            ui::normal_runtime_args(standalone, root, true),
            vec![
                std::ffi::OsString::from("serve"),
                std::ffi::OsString::from("--settings-root"),
                std::ffi::OsString::from(root),
            ]
        );
    }

    #[test]
    fn worker_guard_decrements_active_workers_on_return_and_panic() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let active = Arc::new(AtomicUsize::new(0));

        active.fetch_add(1, Ordering::AcqRel);
        {
            let _guard = ui::WorkerGuard(Arc::clone(&active));
            assert_eq!(active.load(Ordering::Acquire), 1);
        }
        assert_eq!(active.load(Ordering::Acquire), 0);

        active.fetch_add(1, Ordering::AcqRel);
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _guard = ui::WorkerGuard(Arc::clone(&active));
            assert_eq!(active.load(Ordering::Acquire), 1);
            panic!("simulated worker panic");
        }));
        assert!(panicked.is_err());
        assert_eq!(active.load(Ordering::Acquire), 0);
    }
}
