//! SMTC 来源与可执行文件和包标识的共享匹配。

use std::os::windows::io::AsHandle;
use std::path::Path;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    SW_RESTORE, SetForegroundWindow, ShowWindowAsync,
};
use windows::core::BOOL;

use crate::process_info;

pub(crate) struct SourceWindow {
    hwnd: usize,
    pid: u32,
    created_at_100ns: u64,
}

impl SourceWindow {
    pub fn find(source: &str) -> Option<Self> {
        let mut windows: Vec<(usize, u32)> = Vec::new();
        // SAFETY: 同步枚举只在本次调用期间借用 windows。
        unsafe { EnumWindows(Some(collect_windows), LPARAM((&raw mut windows) as isize)) }.ok()?;
        windows.into_iter().find_map(|(hwnd, pid)| {
            let handle = process_info::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
            let handle = handle.as_handle();
            let path = process_info::image(handle)
                .ok()
                .and_then(|path| path.into_string().ok());
            let package = process_info::package_identity(handle);
            if !matches_source(source, package.as_deref(), path.as_deref()) {
                return None;
            }
            Some(Self {
                hwnd,
                pid,
                created_at_100ns: process_info::created_at_100ns(handle).ok()?,
            })
        })
    }

    pub fn activate(self) {
        let Ok(handle) = process_info::open(self.pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
            return;
        };
        if process_info::created_at_100ns(handle.as_handle()).ok() != Some(self.created_at_100ns) {
            return;
        }
        let hwnd = HWND(self.hwnd as _);
        let mut pid = 0;
        // SAFETY: 再核对窗口和进程归属。系统决定是否授予前台焦点。
        unsafe {
            if GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0
                || pid != self.pid
                || !IsWindowVisible(hwnd).as_bool()
            {
                return;
            }
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

unsafe extern "system" fn collect_windows(hwnd: HWND, state: LPARAM) -> BOOL {
    // SAFETY: EnumWindows 同步提供有效的 HWND 与 find 传入的 Vec 地址。
    unsafe {
        if IsWindowVisible(hwnd).as_bool() && GetWindow(hwnd, GW_OWNER).is_err() {
            let mut pid = 0;
            if GetWindowThreadProcessId(hwnd, Some(&mut pid)) != 0 && pid != std::process::id() {
                (*(state.0 as *mut Vec<(usize, u32)>)).push((hwnd.0 as usize, pid));
            }
        }
    }
    true.into()
}

pub(crate) fn matches_source(
    source: &str,
    package: Option<&str>,
    executable: Option<&str>,
) -> bool {
    if package.is_some_and(|id| af_media::source_id(id) == af_media::source_id(source)) {
        return true;
    }
    let Some(path) = executable else { return false };
    let Some(name) = Path::new(path).file_stem().and_then(|name| name.to_str()) else {
        return false;
    };
    if source.contains(['\\', '/']) {
        return source.eq_ignore_ascii_case(path);
    }
    if let Some(stem) = source.strip_suffix(".exe") {
        return name.eq_ignore_ascii_case(stem);
    }
    let aliases: &[&str] = match source {
        "cloudmusic" => &["cloudmusic"],
        "kugou" => &["kugou", "kugoumusic"],
        "folia" => &["folia"],
        id if id.contains("zunemusic")
            || id.contains("media.player")
            || id.contains("wmplayer") =>
        {
            &["microsoft.media.player", "music.ui", "wmplayer"]
        }
        id if id.contains("potplayer") || id.contains("daum") => {
            &["potplayermini64", "potplayermini"]
        }
        id if id.contains("msedge") || id.contains("microsoftedge") => &["msedge"],
        id if id.contains("chrome") => &["chrome"],
        id if id.contains("firefox") => &["firefox"],
        id if id.contains("qqmusic") => &["qqmusic"],
        id if id.contains("spotify") => &["spotify"],
        id if id.contains("vlc") => &["vlc"],
        id if id.contains("mpv") => &["mpv"],
        id if id.contains("foobar") => &["foobar2000"],
        _ => &[],
    };
    if aliases.is_empty() {
        name.eq_ignore_ascii_case(source)
    } else {
        aliases.iter().any(|alias| name.eq_ignore_ascii_case(alias))
    }
}

#[cfg(test)]
#[test]
fn folia_matches_its_exact_application_id_and_executable() {
    assert!(matches_source("folia", Some("TOP.IZUNA.FOLIAMAJOR"), None));
    assert!(matches_source("folia", None, Some(r"C:\Players\Folia.exe")));
    assert!(!matches_source(
        "folia",
        Some("top.izuna.foliamajor.other"),
        None
    ));
    assert!(!matches_source(
        "folia",
        None,
        Some(r"C:\Players\FoliaHelper.exe")
    ));
}
