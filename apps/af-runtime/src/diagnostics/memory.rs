//! 一次性提权进程只接受固定内存动作，父进程仅接收退出状态。

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io;
use std::os::windows::{
    fs::OpenOptionsExt,
    io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
};

use af_contract::diagnostics::{MemoryLevel, MemoryStatus};
use tokio::sync::oneshot;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_NOT_ALL_ASSIGNED, ERROR_PRIVILEGE_NOT_HELD,
    GetLastError, HANDLE, LUID, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    SE_INCREASE_QUOTA_NAME, SE_PRIVILEGE_ENABLED, SE_PROF_SINGLE_PROCESS_NAME,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::SetSystemFileCacheSize;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{Error, HSTRING, PCWSTR, s, w};

use crate::process_info;
use crate::shell;
use crate::taskbar::live::tick_ms;

const BUDGET_MS: u64 = 60_000;

#[derive(Default)]
pub(crate) struct Service {
    result: Option<(u64, oneshot::Receiver<MemoryStatus>)>,
    status: MemoryStatus,
}

impl Service {
    pub fn start(&mut self, level: MemoryLevel) -> io::Result<bool> {
        self.status();
        if self.result.is_some() {
            return Ok(false);
        }
        let deadline = tick_ms() + BUDGET_MS;
        let (send, receive) = oneshot::channel();
        std::thread::Builder::new()
            .name("af-memory-elevation".into())
            .spawn(move || {
                let result = launch(level, deadline).unwrap_or_else(win_error);
                let _ = send.send(result);
            })?;
        self.result = Some((deadline, receive));
        self.status = MemoryStatus::Pending;
        Ok(true)
    }

    pub fn status(&mut self) -> MemoryStatus {
        if let Some((deadline, result)) = &mut self.result {
            let expired = tick_ms() >= *deadline;
            match result.try_recv() {
                Ok(status) => {
                    self.status = if expired && self.status == MemoryStatus::TimedOut {
                        MemoryStatus::TimedOut
                    } else {
                        status
                    };
                    self.result = None;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.status = MemoryStatus::Failed;
                    self.result = None;
                }
                Err(oneshot::error::TryRecvError::Empty) if expired => {
                    self.status = MemoryStatus::TimedOut
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        self.status
    }
}

fn launch(level: MemoryLevel, deadline: u64) -> windows::core::Result<MemoryStatus> {
    let pid = std::process::id();
    let parent = process_info::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let created = process_info::created_at_100ns(parent.as_handle())?;
    let image = process_info::image(parent.as_handle())?;
    // 持有当前映像的读句柄，提权确认期间禁止替换该文件。
    let _image = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(&image)?;
    let level = match level {
        MemoryLevel::Standard => "standard",
        MemoryLevel::Deep => "deep",
    };
    let parameters = HSTRING::from(format!("memory-helper {level} {pid} {created} {deadline}"));
    let child = shell::elevate(image.as_os_str(), Some(&parameters), SW_HIDE)?;
    let child = HANDLE(child.as_raw_handle());
    let remaining = deadline.saturating_sub(tick_ms()) as u32;
    // SAFETY: 子进程句柄存活，等待预算按同一系统时钟计算。
    match unsafe { WaitForSingleObject(child, remaining) } {
        WAIT_TIMEOUT => Ok(MemoryStatus::TimedOut),
        WAIT_OBJECT_0 => {
            let mut code = 0;
            // SAFETY: 进程句柄有效，输出指针指向可写局部变量。
            unsafe { GetExitCodeProcess(child, &mut code)? };
            Ok(helper_status(code))
        }
        _ => Ok(MemoryStatus::Failed),
    }
}

/// 常驻进程以固定参数启动同一可执行文件的一次性模式。
pub fn execute(args: &[OsString]) -> u8 {
    let Some((level, pid, created, deadline)) = parse(args) else {
        return MemoryStatus::Rejected as u8;
    };
    if !valid_parent(pid, created, deadline) {
        return MemoryStatus::Rejected as u8;
    }
    let token = match elevated_token() {
        Ok(Some(token)) => token,
        Ok(None) => return MemoryStatus::PermissionDenied as u8,
        Err(error) => return win_error(error) as u8,
    };
    let token = HANDLE(token.as_raw_handle());
    let cache = (level == MemoryLevel::Deep).then(|| {
        with_privilege(token, SE_INCREASE_QUOTA_NAME, || {
            // SAFETY: 固定哨兵值请求清空文件缓存，保留系统缓存限制设置。
            unsafe { SetSystemFileCacheSize(usize::MAX, usize::MAX, 0) }
                .map_or_else(win_error, |()| MemoryStatus::Completed)
        })
    });
    let standby = if tick_ms() >= deadline {
        MemoryStatus::TimedOut
    } else {
        with_privilege(token, SE_PROF_SINGLE_PROCESS_NAME, || purge_standby(level))
    };
    combine(cache, standby) as u8
}

fn parse(args: &[OsString]) -> Option<(MemoryLevel, u32, u64, u64)> {
    let [level, pid, created, deadline] = args else {
        return None;
    };
    let level = match level.to_str()? {
        "standard" => MemoryLevel::Standard,
        "deep" => MemoryLevel::Deep,
        _ => return None,
    };
    Some((
        level,
        pid.to_str()?.parse().ok()?,
        created.to_str()?.parse().ok()?,
        deadline.to_str()?.parse().ok()?,
    ))
}

fn valid_parent(pid: u32, created: u64, deadline: u64) -> bool {
    if !deadline
        .checked_sub(tick_ms())
        .is_some_and(|remaining| (1..=BUDGET_MS).contains(&remaining))
    {
        return false;
    }
    let access = PROCESS_QUERY_LIMITED_INFORMATION;
    let (Ok(parent), Ok(current)) = (
        process_info::open(pid, access),
        process_info::open(std::process::id(), access),
    ) else {
        return false;
    };
    process_info::created_at_100ns(parent.as_handle()).ok() == Some(created)
        && process_info::is_active(parent.as_handle())
        && matches!(
            (process_info::image(parent.as_handle()), process_info::image(current.as_handle())),
            (Ok(parent_image), Ok(own_image)) if parent_image == own_image
        )
}

fn elevated_token() -> windows::core::Result<Option<OwnedHandle>> {
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut used = 0;
    // SAFETY: 打开当前进程令牌并交给 OwnedHandle，提权状态写入准确大小的结构。
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES,
            &mut token,
        )?;
        let owner = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut used,
        )?;
        Ok((elevation.TokenIsElevated != 0).then_some(owner))
    }
}

fn with_privilege(
    token: HANDLE,
    name: PCWSTR,
    action: impl FnOnce() -> MemoryStatus,
) -> MemoryStatus {
    let mut luid = LUID::default();
    let mut previous = TOKEN_PRIVILEGES::default();
    let mut bytes = 0;
    // SAFETY: 令牌在一次操作期间有效，输入和旧状态缓冲区各容纳一项权限。
    unsafe {
        if let Err(error) = LookupPrivilegeValueW(None, name, &mut luid) {
            return win_error(error);
        }
        let requested = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        if let Err(error) = AdjustTokenPrivileges(
            token,
            false,
            Some(&requested),
            size_of::<TOKEN_PRIVILEGES>() as u32,
            Some(&mut previous),
            Some(&mut bytes),
        ) {
            return win_error(error);
        }
        if GetLastError() == ERROR_NOT_ALL_ASSIGNED {
            return MemoryStatus::PermissionDenied;
        }
        let result = action();
        let _ = AdjustTokenPrivileges(token, false, Some(&previous), 0, None, None);
        result
    }
}

fn purge_standby(level: MemoryLevel) -> MemoryStatus {
    // SAFETY: ntdll 已随进程加载。按基线签名解析固定原生入口。
    let function = unsafe {
        GetModuleHandleW(w!("ntdll.dll"))
            .ok()
            .and_then(|module| GetProcAddress(module, s!("NtSetSystemInformation")))
    };
    let Some(function) = function else {
        return MemoryStatus::Unsupported;
    };
    // SAFETY: SystemMemoryListInformation 接收一个固定 SYSTEM_MEMORY_LIST_COMMAND。
    let call: unsafe extern "system" fn(u32, *const u32, u32) -> i32 =
        unsafe { std::mem::transmute(function) };
    let command = match level {
        MemoryLevel::Standard => 5,
        MemoryLevel::Deep => 4,
    };
    // SAFETY: 只传固定信息类和对应大小的命令值。
    let status = unsafe { call(80, &command, size_of_val(&command) as u32) };
    match status as u32 {
        _ if status >= 0 => MemoryStatus::Completed,
        0xC000_0061 | 0xC000_0022 => MemoryStatus::PermissionDenied,
        0xC000_0002 | 0xC000_0003 | 0xC000_00BB => MemoryStatus::Unsupported,
        _ => MemoryStatus::Failed,
    }
}

fn win_error(error: Error) -> MemoryStatus {
    match error.code() {
        code if code == ERROR_CANCELLED.to_hresult() => MemoryStatus::Cancelled,
        code if code == ERROR_ACCESS_DENIED.to_hresult()
            || code == ERROR_PRIVILEGE_NOT_HELD.to_hresult() =>
        {
            MemoryStatus::PermissionDenied
        }
        _ => MemoryStatus::Failed,
    }
}

fn combine(cache: Option<MemoryStatus>, standby: MemoryStatus) -> MemoryStatus {
    match cache {
        Some(cache)
            if (cache == MemoryStatus::Completed) != (standby == MemoryStatus::Completed) =>
        {
            MemoryStatus::Partial
        }
        Some(cache) if standby != MemoryStatus::Completed => cache,
        _ => standby,
    }
}

fn helper_status(code: u32) -> MemoryStatus {
    match code {
        0 => MemoryStatus::Completed,
        2 => MemoryStatus::Rejected,
        3 => MemoryStatus::PermissionDenied,
        4 => MemoryStatus::Unsupported,
        5 => MemoryStatus::Partial,
        6 => MemoryStatus::TimedOut,
        _ => MemoryStatus::Failed,
    }
}

#[cfg(test)]
#[test]
fn one_shot_rejects_invalid_origin_and_maps_partial() {
    let args = ["standard", "0", "0", "0"].map(OsString::from);
    assert_eq!(execute(&args), MemoryStatus::Rejected as u8);
    assert_eq!(execute(&args[..3]), MemoryStatus::Rejected as u8);
    assert_eq!(
        combine(
            Some(MemoryStatus::Completed),
            MemoryStatus::PermissionDenied
        ),
        MemoryStatus::Partial
    );
    assert_eq!(helper_status(259), MemoryStatus::Failed);
}
