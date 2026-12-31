//! 根据归一化来源 ID 查找并按优先级激活播放器主窗口。

use std::collections::HashMap;
use std::os::windows::io::AsHandle;
use std::time::Duration;

use af_media::activation::{WindowCandidate, is_excluded_class, rank_activation_windows};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindowAsync, WS_CAPTION, WS_CHILD,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

use crate::media::source::matches_source;
use crate::process_info;

const RESTORE_POLL_ATTEMPTS: usize = 5;
const RESTORE_POLL_INTERVAL: Duration = Duration::from_millis(50);
const APPLICATION_FRAME_WINDOW_CLASS: &str = "ApplicationFrameWindow";
const QQ_MAIN_CLASS: &str = "TXGuiFoundation";

fn normalize_source_query(source_id: &str) -> Option<String> {
    let trimmed = source_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains(['\\', '/']) {
        return Some(trimmed.to_owned());
    }
    let normalized = af_media::source_id(trimmed);
    if normalized.is_empty() || normalized == ".exe" {
        return None;
    }
    Some(normalized)
}

/// 仅对最小化窗、带标题隐藏主窗或 QQ 主类隐藏窗执行 `SW_RESTORE`，避免把无标题隐藏辅助窗拉出鬼窗。
fn should_restore_window(is_visible: bool, is_iconic: bool, title: &str, class_name: &str) -> bool {
    if is_iconic {
        return true;
    }
    !is_visible && (!title.trim().is_empty() || class_name.eq_ignore_ascii_case(QQ_MAIN_CLASS))
}

fn activate_primary_window(
    mut is_window_still_owned: impl FnMut() -> bool,
    mut needs_restore: impl FnMut() -> bool,
    mut show_restore_async: impl FnMut(),
    mut is_visible_and_not_iconic: impl FnMut() -> bool,
    mut sleep: impl FnMut(Duration),
    mut set_foreground: impl FnMut() -> bool,
) -> bool {
    if !is_window_still_owned() {
        return false;
    }
    if needs_restore() {
        show_restore_async();
        for _ in 0..RESTORE_POLL_ATTEMPTS {
            if !is_window_still_owned() {
                return false;
            }
            if is_visible_and_not_iconic() {
                break;
            }
            sleep(RESTORE_POLL_INTERVAL);
        }
    }
    if !is_window_still_owned() {
        return false;
    }
    set_foreground()
}

/// 查找指定 `source_id` 对应的排序首位主窗口并尝试恢复与前置；系统拒签直接返回 `false`。
pub(crate) fn activate_source(source_id: &str) -> bool {
    let Some(query) = normalize_source_query(source_id) else {
        return false;
    };
    let mut search = WindowSearch {
        source_id: &query,
        pid_cache: HashMap::new(),
        candidates: Vec::new(),
        owners: HashMap::new(),
    };
    // SAFETY: EnumWindows 同步调用回调，参数指向有效且独占的局部变量。
    let _ = unsafe { EnumWindows(Some(collect_candidate), LPARAM((&raw mut search) as isize)) };
    let Some(handle) = rank_activation_windows(&search.candidates)
        .into_iter()
        .next()
    else {
        return false;
    };
    let Some(owner_pid) = search.owners.get(&handle).copied() else {
        return false;
    };
    let Some(candidate) = search
        .candidates
        .iter()
        .find(|candidate| candidate.handle == handle)
    else {
        return false;
    };
    let class_name = candidate.class_name.as_str();
    let hwnd = HWND(handle as *mut _);
    if hwnd.is_invalid() {
        return false;
    }
    // SAFETY: handle 来自刚枚举的窗口，每次恢复/轮询/前置前均复核 IsWindow 与归属 PID。
    activate_primary_window(
        || is_window_owned_by_pid(hwnd, owner_pid),
        || {
            let is_visible = unsafe { IsWindowVisible(hwnd).as_bool() };
            let is_iconic = unsafe { IsIconic(hwnd).as_bool() };
            let title = window_title(hwnd);
            should_restore_window(is_visible, is_iconic, &title, class_name)
        },
        || {
            let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
        },
        || unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() },
        std::thread::sleep,
        || unsafe { SetForegroundWindow(hwnd).as_bool() },
    )
}

fn is_window_owned_by_pid(hwnd: HWND, expected_pid: u32) -> bool {
    if hwnd.is_invalid() || expected_pid == 0 {
        return false;
    }
    // SAFETY: IsWindow 与 GetWindowThreadProcessId 均为只读校验，输出指针指向局部变量。
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid)) != 0 && pid == expected_pid
    }
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0_u32;
    // SAFETY: 只读查询 DWM 隐藏标记，输出缓冲指向局部 u32 变量。
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    }
    .is_ok()
        && cloaked != 0
}

fn window_title(hwnd: HWND) -> String {
    let mut title_buf = [0_u16; 512];
    // SAFETY: 传入有效可写缓冲区给系统读取窗口标题。
    let title_len = usize::try_from(unsafe { GetWindowTextW(hwnd, &mut title_buf) }).unwrap_or(0);
    String::from_utf16_lossy(&title_buf[..title_len.min(title_buf.len())])
}

fn pid_matches_source(source_id: &str, pid: u32, cache: &mut HashMap<u32, bool>) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    if let Some(&matched) = cache.get(&pid) {
        return matched;
    }
    let matched = process_info::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)
        .ok()
        .is_some_and(|handle| {
            let borrowed = handle.as_handle();
            let path = process_info::image(borrowed)
                .ok()
                .and_then(|path| path.into_string().ok());
            let package = process_info::package_identity(borrowed);
            matches_source(source_id, package.as_deref(), path.as_deref())
        });
    cache.insert(pid, matched);
    matched
}

struct UwpChildSearch<'a> {
    frame_pid: u32,
    source_id: &'a str,
    pid_cache: &'a mut HashMap<u32, bool>,
    matched: bool,
}

unsafe extern "system" fn check_uwp_child_source(hwnd: HWND, context: LPARAM) -> BOOL {
    // SAFETY: context 由同步 EnumChildWindows 调用传入，枚举期间指向唯一可写的 UwpChildSearch。
    let search = unsafe { &mut *(context.0 as *mut UwpChildSearch<'_>) };
    let mut child_pid = 0;
    // SAFETY: 只读查询子窗口归属进程，输出指针指向局部变量。
    if unsafe { GetWindowThreadProcessId(hwnd, Some(&mut child_pid)) } != 0
        && child_pid != search.frame_pid
        && pid_matches_source(search.source_id, child_pid, search.pid_cache)
    {
        search.matched = true;
        return BOOL::from(false);
    }
    BOOL::from(true)
}

fn window_matches_source(
    hwnd: HWND,
    owner_pid: u32,
    class_name: &str,
    source_id: &str,
    pid_cache: &mut HashMap<u32, bool>,
) -> bool {
    if pid_matches_source(source_id, owner_pid, pid_cache) {
        return true;
    }
    if !class_name.eq_ignore_ascii_case(APPLICATION_FRAME_WINDOW_CLASS) {
        return false;
    }
    let mut child_search = UwpChildSearch {
        frame_pid: owner_pid,
        source_id,
        pid_cache,
        matched: false,
    };
    // SAFETY: EnumChildWindows 同步调用回调，参数指向有效且独占的局部变量。
    let _ = unsafe {
        EnumChildWindows(
            Some(hwnd),
            Some(check_uwp_child_source),
            LPARAM((&raw mut child_search) as isize),
        )
    };
    child_search.matched
}

struct WindowSearch<'a> {
    source_id: &'a str,
    pid_cache: HashMap<u32, bool>,
    candidates: Vec<WindowCandidate>,
    owners: HashMap<usize, u32>,
}

unsafe extern "system" fn collect_candidate(hwnd: HWND, context: LPARAM) -> BOOL {
    // SAFETY: context 由同步 EnumWindows 调用传入，枚举期间指向唯一可写的 WindowSearch。
    let search = unsafe { &mut *(context.0 as *mut WindowSearch<'_>) };
    if let Some((candidate, owner_pid)) =
        inspect_window(hwnd, search.source_id, &mut search.pid_cache)
    {
        search.owners.insert(candidate.handle, owner_pid);
        search.candidates.push(candidate);
    }
    BOOL::from(true)
}

fn inspect_window(
    hwnd: HWND,
    source_id: &str,
    pid_cache: &mut HashMap<u32, bool>,
) -> Option<(WindowCandidate, u32)> {
    if hwnd.is_invalid() {
        return None;
    }
    let mut owner_pid = 0;
    // SAFETY: HWND 仅交给系统校验归属进程，输出指针指向局部变量。
    if unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner_pid)) } == 0
        || owner_pid == 0
        || owner_pid == std::process::id()
    {
        return None;
    }
    // SAFETY: 只读查询窗口所有者，排除附属/弹窗窗口。
    if unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok() {
        return None;
    }

    let mut class_buf = [0_u16; 256];
    // SAFETY: 传入有效可写缓冲区给系统读取类名。
    let class_len = usize::try_from(unsafe { GetClassNameW(hwnd, &mut class_buf) }).ok()?;
    if class_len == 0 {
        return None;
    }
    let class_name = String::from_utf16_lossy(&class_buf[..class_len.min(class_buf.len())]);
    if is_excluded_class(&class_name) {
        return None;
    }

    // SAFETY: 只读查询窗口样式和扩展样式标志位。
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
    // SAFETY: 只读查询窗口样式和扩展样式标志位。
    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let is_child = (style & WS_CHILD.0 as isize) != 0;
    let is_noactivate = (ex_style & WS_EX_NOACTIVATE.0 as isize) != 0;
    let is_tool_window = (ex_style & WS_EX_TOOLWINDOW.0 as isize) != 0;
    let is_app_window = (ex_style & WS_EX_APPWINDOW.0 as isize) != 0;
    if is_child || is_noactivate || (is_tool_window && !is_app_window) {
        return None;
    }

    let mut rect = RECT::default();
    // SAFETY: 输出 RECT 指针有效，用于排除宽高非正的隐藏占位窗口。
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err()
        || rect.right <= rect.left
        || rect.bottom <= rect.top
    {
        return None;
    }

    // SAFETY: 只读查询窗口可见性。
    let is_visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
    let has_caption = (style & WS_CAPTION.0 as isize) == WS_CAPTION.0 as isize;
    if !is_visible && !is_app_window && !has_caption {
        return None;
    }

    // 跳过跨虚拟桌面或挂起的 UWP cloaked 窗口。
    if is_window_cloaked(hwnd) {
        return None;
    }

    if !window_matches_source(hwnd, owner_pid, &class_name, source_id, pid_cache) {
        return None;
    }

    // SAFETY: 只读查询窗口最小化状态。
    let is_iconic = unsafe { IsIconic(hwnd) }.as_bool();
    let title = window_title(hwnd);

    Some((
        WindowCandidate {
            handle: hwnd.0 as usize,
            class_name,
            title,
            is_visible,
            is_iconic,
            is_app_window,
            has_caption,
        },
        owner_pid,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_source_queries_and_delegates_to_shared_source_matcher() {
        for (raw, package, exe) in [
            ("CloudMusic.exe", None, Some(r"C:\Music\CloudMusic.exe")),
            ("KGMusic.exe", None, Some(r"C:\KuGou\KuGou.exe")),
            (
                "PotPlayerMini64.exe",
                None,
                Some(r"C:\Tools\PotPlayerMini64.exe"),
            ),
            ("foobar2000", None, Some(r"C:\Audio\foobar2000.exe")),
            (
                "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
                Some("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"),
                None,
            ),
            (
                "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
                None,
                Some(r"C:\Program Files\WindowsApps\Microsoft.Media.Player.exe"),
            ),
            (r"C:\Apps\player.exe", None, Some(r"C:\Apps\player.exe")),
        ] {
            let query = normalize_source_query(raw).unwrap();
            assert!(matches_source(&query, package, exe), "raw={raw}");
        }
        let explicit = normalize_source_query(r"C:\Apps\player.exe").unwrap();
        assert!(!matches_source(&explicit, None, Some(r"C:\Apps\other.exe")));
        assert!(normalize_source_query("").is_none());
        assert!(normalize_source_query("   ").is_none());
        assert!(normalize_source_query(".exe").is_none());
    }

    #[test]
    fn refuses_restore_for_hidden_untitled_helper_windows() {
        assert!(!should_restore_window(
            false,
            false,
            "",
            "Chrome_WidgetWin_0"
        ));
        assert!(!should_restore_window(
            false,
            false,
            "   ",
            "Qt5QWindowIcon"
        ));
        assert!(should_restore_window(
            false,
            false,
            "网易云音乐",
            "OrpheusBrowserHost"
        ));
        assert!(should_restore_window(false, false, "", "txguifoundation"));
        assert!(should_restore_window(false, true, "", "Chrome_WidgetWin_0"));
        assert!(should_restore_window(true, true, "Player", "AppClass"));
        assert!(!should_restore_window(true, false, "Player", "AppClass"));
    }

    #[test]
    fn restores_hidden_or_iconic_primary_window_and_caps_polling() {
        let (mut restored, mut checks, mut slept, mut fg) = (0, 0, Vec::new(), 0);
        let ok = activate_primary_window(
            || true,
            || true,
            || restored += 1,
            || {
                checks += 1;
                checks >= 3
            },
            |d| slept.push(d),
            || {
                fg += 1;
                true
            },
        );
        assert!(ok);
        assert_eq!((restored, checks, fg), (1, 3, 1));
        assert_eq!(slept, vec![RESTORE_POLL_INTERVAL, RESTORE_POLL_INTERVAL]);

        let (mut restored, mut checks, mut slept, mut fg) = (0, 0, Vec::new(), 0);
        let ok = activate_primary_window(
            || true,
            || true,
            || restored += 1,
            || {
                checks += 1;
                false
            },
            |d| slept.push(d),
            || {
                fg += 1;
                false
            },
        );
        assert!(!ok);
        assert_eq!((restored, checks, fg), (1, RESTORE_POLL_ATTEMPTS, 1));
        assert_eq!(slept, vec![RESTORE_POLL_INTERVAL; RESTORE_POLL_ATTEMPTS]);
    }

    #[test]
    fn skips_restore_for_already_visible_or_hidden_untitled_helper_window() {
        for needs_restore in [
            should_restore_window(true, false, "Player", "AppClass"),
            should_restore_window(false, false, "  ", "Chrome_WidgetWin_0"),
        ] {
            let (mut restored, mut checks, mut slept, mut fg) = (0, 0, 0, 0);
            let ok = activate_primary_window(
                || true,
                || needs_restore,
                || restored += 1,
                || {
                    checks += 1;
                    true
                },
                |_| slept += 1,
                || {
                    fg += 1;
                    true
                },
            );
            assert!(ok);
            assert_eq!((restored, checks, slept, fg), (0, 0, 0, 1));
        }
    }

    #[test]
    fn aborts_activation_when_window_expires_or_changes_pid() {
        let (mut restored, mut fg) = (0, 0);
        assert!(!activate_primary_window(
            || false,
            || true,
            || restored += 1,
            || true,
            |_| {},
            || {
                fg += 1;
                true
            },
        ));
        assert_eq!((restored, fg), (0, 0));

        // 轮询期间失活或换 PID：立即中止轮询并拒绝前置。
        let (mut owner_checks, mut poll_checks, mut slept) = (0, 0, 0);
        assert!(!activate_primary_window(
            || {
                owner_checks += 1;
                owner_checks <= 2
            },
            || true,
            || restored += 1,
            || {
                poll_checks += 1;
                false
            },
            |_| slept += 1,
            || {
                fg += 1;
                true
            },
        ));
        assert_eq!((restored, poll_checks, slept, fg), (1, 1, 1, 0));

        // 恢复完成后、SetForegroundWindow 前失活或换 PID：拒绝前置。
        let mut owner_checks = 0;
        assert!(!activate_primary_window(
            || {
                owner_checks += 1;
                owner_checks <= 2
            },
            || true,
            || restored += 1,
            || true,
            |_| {},
            || {
                fg += 1;
                true
            },
        ));
        assert_eq!((restored, fg), (2, 0));
    }
}
