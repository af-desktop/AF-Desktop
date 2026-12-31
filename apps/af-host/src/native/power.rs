//! 隐藏顶层窗口监听锁屏、休眠唤醒与息屏亮屏状态，供宿主主循环在不可见期间暂停轮询与探测。

use std::cell::Cell;

use windows::{
    Win32::{
        Foundation::{
            ERROR_CLASS_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Power::{
                HPOWERNOTIFY, POWERBROADCAST_SETTING, RegisterPowerSettingNotification,
                UnregisterPowerSettingNotification,
            },
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
        },
        UI::WindowsAndMessaging::{
            CREATESTRUCTW, CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW,
            DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, IsWindow, PBT_APMRESUMEAUTOMATIC,
            PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE, RegisterClassW,
            SetWindowLongPtrW, UnregisterClassW, WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY,
            WM_DISPLAYCHANGE, WM_DWMCOLORIZATIONCOLORCHANGED, WM_NCCREATE, WM_POWERBROADCAST,
            WM_SETTINGCHANGE, WM_THEMECHANGED, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_POPUP,
            WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
        },
    },
    core::{Error, GUID, PCWSTR, w},
};

const GUID_CONSOLE_DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);
const POWER_WINDOW_CLASS: PCWSTR = w!("AFD.HostPowerMonitor");

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct PowerPauseState {
    pub session_locked: bool,
    pub system_suspended: bool,
    pub display_off: bool,
}

impl PowerPauseState {
    pub(super) const fn is_paused(&self) -> bool {
        self.session_locked || self.system_suspended || self.display_off
    }

    pub(super) fn on_session_change(&mut self, event: u32) {
        match event {
            WTS_SESSION_LOCK => self.session_locked = true,
            WTS_SESSION_UNLOCK => self.session_locked = false,
            _ => {}
        }
    }

    pub(super) fn on_power_broadcast(&mut self, event: u32, display_state: Option<u8>) {
        match event {
            PBT_APMSUSPEND => self.system_suspended = true,
            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => self.system_suspended = false,
            PBT_POWERSETTINGCHANGE => {
                if let Some(state) = display_state {
                    self.display_off = state == 0;
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct VisualChanges {
    pub theme_changed: bool,
    pub wallpaper_changed: bool,
    pub display_changed: bool,
}

impl VisualChanges {
    pub(super) const fn any(&self) -> bool {
        self.theme_changed || self.wallpaper_changed || self.display_changed
    }

    pub(super) fn on_message(&mut self, message: u32, wparam: WPARAM, lparam: LPARAM) {
        match message {
            WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
                self.theme_changed = true;
            }
            WM_DISPLAYCHANGE => {
                self.display_changed = true;
            }
            WM_SETTINGCHANGE => {
                if super::win32::is_theme_or_visual_setting_change(wparam, lparam) {
                    self.theme_changed = true;
                }
                if super::win32::is_wallpaper_setting_change(wparam, lparam) {
                    self.wallpaper_changed = true;
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct MonitorState {
    pause: Cell<PowerPauseState>,
    visual_changes: Cell<VisualChanges>,
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `state` 由 `PowerSessionMonitor` 以 `Box` 持有，只在窗口所属线程访问，窗口销毁后才释放。
        unsafe {
            if message == WM_NCCREATE {
                if lparam.0 != 0 {
                    let data = &*(lparam.0 as *const CREATESTRUCTW);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, data.lpCreateParams as isize);
                }
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
            if message == WM_CLOSE {
                return LRESULT(0);
            }
            if message == WM_DESTROY {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                return LRESULT(0);
            }
            let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const MonitorState;
            if message == WM_WTSSESSION_CHANGE {
                if let Some(monitor) = state.as_ref() {
                    let mut next = monitor.pause.get();
                    next.on_session_change(wparam.0 as u32);
                    monitor.pause.set(next);
                }
                return LRESULT(0);
            }
            if message == WM_POWERBROADCAST {
                let event = wparam.0 as u32;
                let display_state = if event == PBT_POWERSETTINGCHANGE && lparam.0 != 0 {
                    let setting = &*(lparam.0 as *const POWERBROADCAST_SETTING);
                    (setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && setting.DataLength >= 1)
                        .then_some(setting.Data[0])
                } else {
                    None
                };
                if let Some(monitor) = state.as_ref() {
                    let mut next = monitor.pause.get();
                    next.on_power_broadcast(event, display_state);
                    monitor.pause.set(next);
                }
                return LRESULT(1);
            }
            if matches!(
                message,
                WM_THEMECHANGED
                    | WM_DWMCOLORIZATIONCOLORCHANGED
                    | WM_DISPLAYCHANGE
                    | WM_SETTINGCHANGE
            ) && let Some(monitor) = state.as_ref()
            {
                let mut next = monitor.visual_changes.get();
                next.on_message(message, wparam, lparam);
                monitor.visual_changes.set(next);
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
    }))
    .unwrap_or_else(|_| {
        af_diagnostics::warning("AF-HOST-014", "power_wndproc_panic");
        LRESULT(0)
    })
}

pub(super) struct PowerSessionMonitor {
    hwnd: HWND,
    module: HINSTANCE,
    state: Box<MonitorState>,
    power_notify: Option<HPOWERNOTIFY>,
    session_registered: bool,
}

impl PowerSessionMonitor {
    pub(super) fn new() -> windows::core::Result<Self> {
        // SAFETY: 窗口类注册、隐藏顶层窗口创建及通知注册均在宿主主消息线程完成。
        unsafe {
            let module: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: module,
                lpszClassName: POWER_WINDOW_CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                let err = Error::from_thread();
                if err.code() != ERROR_CLASS_ALREADY_EXISTS.into() {
                    return Err(err);
                }
            }
            let state = Box::new(MonitorState::default());
            // 必须是顶层 WS_POPUP 隐藏窗口（父窗口 None）；HWND_MESSAGE 无法收到 WM_POWERBROADCAST 与 WTS 广播。
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                POWER_WINDOW_CLASS,
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(module),
                Some((&raw const *state).cast()),
            ) {
                Ok(hwnd) => hwnd,
                Err(err) => {
                    let _ = UnregisterClassW(POWER_WINDOW_CLASS, Some(module));
                    return Err(err);
                }
            };
            let session_registered =
                WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION).is_ok();
            let power_notify = RegisterPowerSettingNotification(
                HANDLE(hwnd.0),
                &GUID_CONSOLE_DISPLAY_STATE,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
            .ok();
            Ok(Self {
                hwnd,
                module,
                state,
                power_notify,
                session_registered,
            })
        }
    }

    pub(super) fn is_paused(&self) -> bool {
        self.state.pause.get().is_paused()
    }

    pub(super) fn take_visual_changes(&self) -> VisualChanges {
        self.state.visual_changes.replace(VisualChanges::default())
    }
}

impl Drop for PowerSessionMonitor {
    fn drop(&mut self) {
        // SAFETY: 按序注销电源与会话通知、清零 userdata 并销毁窗口，最后注销窗口类；`state` 在窗口销毁后释放。
        unsafe {
            if let Some(handle) = self.power_notify.take() {
                let _ = UnregisterPowerSettingNotification(handle);
            }
            if IsWindow(Some(self.hwnd)).as_bool() {
                if self.session_registered {
                    let _ = WTSUnRegisterSessionNotification(self.hwnd);
                    self.session_registered = false;
                }
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            let _ = UnregisterClassW(POWER_WINDOW_CLASS, Some(self.module));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_pause_state_tracks_lock_suspend_and_display_independently() {
        let mut state = PowerPauseState::default();
        assert!(!state.is_paused());

        // 锁屏与解锁
        state.on_session_change(WTS_SESSION_LOCK);
        assert!(state.session_locked);
        assert!(state.is_paused());
        state.on_session_change(WTS_SESSION_UNLOCK);
        assert!(!state.session_locked);
        assert!(!state.is_paused());

        // 休眠与两种唤醒事件
        state.on_power_broadcast(PBT_APMSUSPEND, None);
        assert!(state.system_suspended);
        assert!(state.is_paused());
        state.on_power_broadcast(PBT_APMRESUMEAUTOMATIC, None);
        assert!(!state.system_suspended);
        assert!(!state.is_paused());

        state.on_power_broadcast(PBT_APMSUSPEND, None);
        assert!(state.is_paused());
        state.on_power_broadcast(PBT_APMRESUMESUSPEND, None);
        assert!(!state.is_paused());

        // 息屏、调暗与亮屏
        state.on_power_broadcast(PBT_POWERSETTINGCHANGE, Some(0));
        assert!(state.display_off);
        assert!(state.is_paused());
        state.on_power_broadcast(PBT_POWERSETTINGCHANGE, Some(2));
        assert!(!state.display_off);
        assert!(!state.is_paused());
        state.on_power_broadcast(PBT_POWERSETTINGCHANGE, Some(0));
        assert!(state.is_paused());
        state.on_power_broadcast(PBT_POWERSETTINGCHANGE, Some(1));
        assert!(!state.is_paused());

        // 无关事件与缺省数据不误改状态
        state.on_session_change(0);
        state.on_power_broadcast(PBT_POWERSETTINGCHANGE, None);
        assert!(!state.is_paused());
    }

    #[test]
    fn power_pause_state_stays_paused_while_conditions_overlap() {
        let mut state = PowerPauseState::default();
        state.on_session_change(WTS_SESSION_LOCK);
        state.on_power_broadcast(PBT_APMSUSPEND, None);
        state.on_power_broadcast(PBT_POWERSETTINGCHANGE, Some(0));
        assert!(state.is_paused());

        // 唤醒并亮屏但仍处于锁屏态，必须保持暂停
        state.on_power_broadcast(PBT_APMRESUMEAUTOMATIC, None);
        assert!(state.is_paused());
        state.on_power_broadcast(PBT_POWERSETTINGCHANGE, Some(1));
        assert!(state.is_paused());

        // 直到全部条件解除才恢复
        state.on_session_change(WTS_SESSION_UNLOCK);
        assert!(!state.is_paused());
    }

    #[test]
    fn visual_changes_track_system_broadcasts_and_ignore_unrelated_sections() {
        use windows::Win32::UI::WindowsAndMessaging::SPI_SETDESKWALLPAPER;

        let mut changes = VisualChanges::default();
        assert!(!changes.any());

        changes.on_message(WM_THEMECHANGED, WPARAM(0), LPARAM(0));
        assert!(changes.theme_changed);
        assert!(!changes.wallpaper_changed);
        assert!(!changes.display_changed);
        assert!(changes.any());

        changes = VisualChanges::default();
        changes.on_message(WM_DWMCOLORIZATIONCOLORCHANGED, WPARAM(0), LPARAM(0));
        assert!(changes.theme_changed);
        assert!(changes.any());

        changes = VisualChanges::default();
        changes.on_message(WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0));
        assert!(changes.display_changed);
        assert!(changes.any());

        changes = VisualChanges::default();
        changes.on_message(
            WM_SETTINGCHANGE,
            WPARAM(SPI_SETDESKWALLPAPER.0 as usize),
            LPARAM(0),
        );
        assert!(changes.wallpaper_changed);
        assert!(!changes.theme_changed);
        assert!(changes.any());

        changes = VisualChanges::default();
        let theme: Vec<u16> = "ImmersiveColorSet\0".encode_utf16().collect();
        changes.on_message(WM_SETTINGCHANGE, WPARAM(0), LPARAM(theme.as_ptr() as isize));
        assert!(changes.theme_changed);
        assert!(!changes.wallpaper_changed);

        changes = VisualChanges::default();
        let env: Vec<u16> = "Environment\0".encode_utf16().collect();
        changes.on_message(WM_SETTINGCHANGE, WPARAM(0), LPARAM(env.as_ptr() as isize));
        assert!(!changes.any());
    }
}
