use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    mem::size_of,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::{COLOR_WINDOW, GetSysColor},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, w},
};

use af_audio::device::Direction;

use super::{
    media::Client,
    menu::{self, Choice, Entry, Panel, Request},
    overlays::{
        audio_shared::AudioControlSnapshot,
        compact_audio::CompactAudioMode,
        surface::{PopupPlacement, infer_tray_placement, monitor_work_area_and_dpi},
    },
};

const CALLBACK: u32 = WM_APP + 17;
const ICON_ID: u32 = 1;
const KEY_SELECT: u32 = NIN_SELECT | 1;

thread_local! {
    static DISMISS_REQUESTED: Cell<bool> = const { Cell::new(false) };
}

/// 通知主循环关闭当前打开的非阻塞自绘浮层/菜单（例如任务栏重排或 Explorer 重建）。
pub(super) fn dismiss_menu() {
    DISMISS_REQUESTED.set(true);
}

pub(super) fn take_dismiss_request() -> bool {
    DISMISS_REQUESTED.replace(false)
}

struct Inbox {
    created: u32,
    recreate: Cell<bool>,
    theme_changed: Cell<bool>,
    clicks: RefCell<VecDeque<Panel>>,
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: 创建参数由 Tray 持有，只有本消息线程访问，DestroyWindow 后才释放。
        unsafe {
            if message == WM_NCCREATE {
                let data = &*(lparam.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, data.lpCreateParams as isize);
            }
            if message == WM_CLOSE {
                return LRESULT(0);
            }
            if message == WM_DESTROY {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return LRESULT(0);
            }
            let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Inbox;
            if let Some(data) = data.as_ref() {
                if message == WM_THEMECHANGED
                    || (message == WM_SETTINGCHANGE
                        && super::win32::is_theme_or_visual_setting_change(wparam, lparam))
                {
                    data.theme_changed.set(true);
                }
                if message == data.created {
                    data.recreate.set(true);
                    dismiss_menu();
                    return LRESULT(0);
                }
                if message == CALLBACK && ((lparam.0 as u32) >> 16) == ICON_ID {
                    let notification = lparam.0 as u32 & 0xffff;
                    let panel = if notification == WM_CONTEXTMENU {
                        Some(Panel::TrayContext)
                    } else if matches!(notification, NIN_SELECT | KEY_SELECT) {
                        Some(Panel::Tray)
                    } else {
                        None
                    };
                    if let Some(panel) = panel {
                        let mut queue = data.clicks.borrow_mut();
                        queue.clear();
                        queue.push_back(panel);
                    }
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
    }))
    .unwrap_or_else(|_| {
        af_diagnostics::warning("AF-HOST-012", "tray_wndproc_panic");
        LRESULT(0)
    })
}

pub(super) enum Event {
    ShowMenu(Request, Vec<Entry>),
    ShowCompactAudio(Request, CompactAudioMode, AudioControlSnapshot),
    ShowAudioControl(Request, AudioControlSnapshot),
    UpdateAudioSnapshot(AudioControlSnapshot),
    AppRouteReadback {
        application_id: String,
        direction: Direction,
        endpoint_id: Option<String>,
        status: Option<String>,
    },
    Exit,
    Restart,
}

pub(super) struct Tray {
    hwnd: HWND,
    module: HINSTANCE,
    inbox: Box<Inbox>,
    icon: HICON,
    light: bool,
    installed: bool,
    retry_at: Instant,
    serial: u64,
    edit_mode: bool,
    pub exiting: bool,
}

impl Tray {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: 注册、创建和释放全部在托盘所有者的窗口线程执行。
        unsafe {
            let module: HINSTANCE = GetModuleHandleW(None)?.into();
            let class_name = HSTRING::from(af_contract::identity::WIN32_CLASS_TRAY);
            let title = HSTRING::from(af_contract::identity::PRODUCT_NAME);
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: module,
                lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                let err = windows::core::Error::from_thread();
                if err.code() != ERROR_CLASS_ALREADY_EXISTS.into() {
                    return Err(err);
                }
            }
            let created = RegisterWindowMessageW(w!("TaskbarCreated"));
            if created == 0 {
                let err = windows::core::Error::from_thread();
                let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(module));
                return Err(err);
            }
            let inbox = Box::new(Inbox {
                created,
                recreate: Cell::new(false),
                theme_changed: Cell::new(true),
                clicks: RefCell::new(VecDeque::new()),
            });
            let hwnd = match CreateWindowExW(
                WS_EX_TOOLWINDOW,
                &class_name,
                &title,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(module),
                Some((&raw const *inbox).cast()),
            ) {
                Ok(hwnd) => hwnd,
                Err(error) => {
                    let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(module));
                    return Err(error);
                }
            };
            let light = GetSysColor(COLOR_WINDOW) & 0xff > 127;
            let icon = match load_icon(light) {
                Ok(icon) => icon,
                Err(error) => {
                    let _ = DestroyWindow(hwnd);
                    let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(module));
                    return Err(error);
                }
            };
            Ok(Self {
                hwnd,
                module,
                inbox,
                icon,
                light,
                installed: false,
                retry_at: Instant::now(),
                serial: 0,
                edit_mode: false,
                exiting: false,
            })
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            ..Default::default()
        }
    }

    fn ensure_icon(&mut self) {
        let recreated = self.inbox.recreate.replace(false);
        if recreated {
            self.installed = false;
            self.retry_at = Instant::now();
            self.serial = self.serial.wrapping_add(1);
        }
        if self.installed || Instant::now() < self.retry_at {
            return;
        }
        self.retry_at = Instant::now() + Duration::from_secs(1);
        let mut data = self.data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = CALLBACK;
        data.hIcon = self.icon;
        for (unit, text) in data
            .szTip
            .iter_mut()
            .zip(af_contract::identity::PRODUCT_NAME.encode_utf16())
        {
            *unit = text;
        }
        // SAFETY: Shell 同步读取有效结构，图标句柄归 Tray 持有直到删除通知图标。
        unsafe {
            if recreated {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
            }
            let registered = Shell_NotifyIconW(NIM_ADD, &data).as_bool()
                || Shell_NotifyIconW(NIM_MODIFY, &data).as_bool();
            if registered {
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                self.installed = Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool();
                if !self.installed {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &data);
                }
            }
        }
    }

    pub fn request(
        &mut self,
        client: &Client,
        panel: Panel,
        point: POINT,
        host: Option<menu::Origin>,
    ) {
        self.request_anchored(client, panel, point, None, host);
    }

    pub fn set_edit_mode(&mut self, active: bool) {
        self.edit_mode = active;
    }

    pub fn request_anchored(
        &mut self,
        client: &Client,
        panel: Panel,
        point: POINT,
        placement: Option<PopupPlacement>,
        host: Option<menu::Origin>,
    ) {
        self.request_anchored_for_target(
            client,
            panel,
            point,
            placement,
            host,
            menu::EditTarget::Taskbar,
            self.edit_mode,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn request_anchored_for_target(
        &mut self,
        client: &Client,
        panel: Panel,
        point: POINT,
        placement: Option<PopupPlacement>,
        host: Option<menu::Origin>,
        edit_target: menu::EditTarget,
        edit_active: bool,
    ) {
        if self.exiting {
            return;
        }
        let serial = self.serial.wrapping_add(1);
        if client.menu_job(menu::Job::Open(Request {
            serial,
            point,
            placement,
            host,
            panel,
            edit_target,
            edit_mode: edit_active,
        })) {
            self.serial = serial;
        }
    }

    pub fn execute_choice(&mut self, client: &Client, choice: Choice) -> bool {
        if matches!(
            choice,
            Choice::Reload
                | Choice::OpenAudioControl
                | Choice::ToggleTaskbarEdit
                | Choice::ToggleTaskbarTimerEdit
                | Choice::ToggleTaskbarMetricsEdit
                | Choice::ToggleCardEdit(_)
        ) {
            return false;
        }
        let exit = matches!(choice, Choice::Exit | Choice::Restart);
        if client.menu_job(menu::Job::Execute(choice)) && exit {
            self.exiting = true;
        }
        exit
    }

    pub fn poll(
        &mut self,
        client: &Client,
        valid: impl Fn(Option<&menu::Origin>) -> bool,
    ) -> Option<Event> {
        self.ensure_icon();
        if self.inbox.theme_changed.get() && client.menu_job(menu::Job::ReadTrayTheme) {
            self.inbox.theme_changed.set(false);
        }
        let click = self.inbox.clicks.borrow_mut().pop_front();
        if let Some(panel) = click {
            let icon = NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: self.hwnd,
                uID: ICON_ID,
                ..Default::default()
            };
            let mut point = POINT::default();
            let mut placement = None;
            // SAFETY: 只读取已安装图标的屏幕坐标，托盘折叠时回退当前光标。
            unsafe {
                if let Ok(rect) = Shell_NotifyIconGetRect(&icon) {
                    point = POINT {
                        x: rect.left,
                        y: rect.top,
                    };
                    let center = POINT {
                        x: rect
                            .left
                            .saturating_add(rect.right.saturating_sub(rect.left) / 2),
                        y: rect
                            .top
                            .saturating_add(rect.bottom.saturating_sub(rect.top) / 2),
                    };
                    let (mon_rect, work_rect, _dpi) = monitor_work_area_and_dpi(center);
                    placement = Some(infer_tray_placement(rect, mon_rect, work_rect));
                } else {
                    let _ = GetCursorPos(&mut point);
                }
            }
            self.request_anchored(client, panel, point, placement, None);
        }
        while let Some(result) = client.menu_result() {
            match result {
                menu::Result::Exit => return Some(Event::Exit),
                menu::Result::Restart => return Some(Event::Restart),
                menu::Result::TrayTheme(light) => self.apply_theme(light),
                menu::Result::Show(request, entries)
                    if !self.exiting
                        && request.serial == self.serial
                        && valid(request.host.as_ref()) =>
                {
                    return Some(Event::ShowMenu(request, entries));
                }
                menu::Result::ShowCompactAudio(request, mode, snapshot)
                    if !self.exiting
                        && request.serial == self.serial
                        && valid(request.host.as_ref()) =>
                {
                    return Some(Event::ShowCompactAudio(request, mode, *snapshot));
                }
                menu::Result::ShowAudioControl(request, snapshot)
                    if !self.exiting
                        && request.serial == self.serial
                        && valid(request.host.as_ref()) =>
                {
                    return Some(Event::ShowAudioControl(request, *snapshot));
                }
                menu::Result::UpdateAudioSnapshot(snapshot) if !self.exiting => {
                    return Some(Event::UpdateAudioSnapshot(*snapshot));
                }
                menu::Result::AppRouteReadback {
                    application_id,
                    direction,
                    endpoint_id,
                    status,
                } if !self.exiting => {
                    return Some(Event::AppRouteReadback {
                        application_id,
                        direction,
                        endpoint_id,
                        status,
                    });
                }
                _ => {}
            }
        }
        None
    }

    fn apply_theme(&mut self, light: bool) {
        if self.light == light {
            return;
        }
        let Ok(icon) = load_icon(light) else {
            return;
        };
        self.light = light;
        let old = std::mem::replace(&mut self.icon, icon);
        // SAFETY: 图标和托盘 HWND 归本线程持有，Shell 更新后释放旧图标。
        unsafe {
            if self.installed {
                let mut data = self.data();
                data.uFlags = NIF_ICON;
                data.hIcon = self.icon;
                if !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &data);
                    self.installed = false;
                }
            }
            let _ = DestroyIcon(old);
        }
    }
}

fn load_icon(light: bool) -> windows::core::Result<HICON> {
    #[repr(align(4))]
    struct Resource([u8; 4264]);
    static DARK: Resource = Resource(*include_bytes!("tray/dark.dib"));
    static WHITE: Resource = Resource(*include_bytes!("tray/white.dib"));
    let bytes = if light { &DARK.0 } else { &WHITE.0 };
    // SAFETY: 两份资源都是构建时嵌入的 32 px ICO DIB 图像。
    unsafe { CreateIconFromResourceEx(bytes, true, 0x0003_0000, 0, 0, IMAGE_FLAGS(0)) }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: 删除 Shell 图标后释放自有句柄，Inbox 活到窗口销毁完成；随后注销窗口类。
        unsafe {
            if self.installed {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
            }
            if IsWindow(Some(self.hwnd)).as_bool() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            let class_name = HSTRING::from(af_contract::identity::WIN32_CLASS_TRAY);
            let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(self.module));
            let _ = DestroyIcon(self.icon);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismiss_menu_sets_and_clears_request_flag() {
        let _ = take_dismiss_request();
        assert!(!take_dismiss_request());
        dismiss_menu();
        assert!(take_dismiss_request());
        assert!(!take_dismiss_request());
    }

    #[test]
    #[ignore = "需要登录 Windows 桌面和 Explorer"]
    fn explorer_registers_updates_and_recreates_the_owned_icon() {
        let mut tray = Tray::new().unwrap();
        tray.ensure_icon();
        assert!(tray.installed);
        tray.apply_theme(!tray.light);
        assert!(tray.installed);
        let hwnd = tray.hwnd;
        // SAFETY: 只移除本测试的图标，再向同一个托盘所有者模拟重建通知。
        unsafe {
            assert!(Shell_NotifyIconW(NIM_DELETE, &tray.data()).as_bool());
            SendMessageW(hwnd, tray.inbox.created, None, None);
        }
        tray.ensure_icon();
        assert!(tray.installed);
        drop(tray);
        // SAFETY: 这里只检查刚释放的窗口是否已销毁。
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
    }
}
