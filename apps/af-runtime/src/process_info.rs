//! 当前 Windows 会话的进程身份查询。

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_FILES, FILETIME, HANDLE, STILL_ACTIVE,
};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32,
    QueryFullProcessImageNameW,
};
use windows::core::{HRESULT, PWSTR, Result};

pub(crate) struct ProcessEntry {
    pub pid: u32,
    pub parent_pid: u32,
    pub image: String,
}

pub(crate) fn processes() -> Result<Vec<ProcessEntry>> {
    // SAFETY: 进程快照不读取进程内存。成功句柄交给 OwnedHandle。
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }?;
    let _snapshot = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    let mut row = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: 快照有效，输出结构体已初始化 dwSize。
    unsafe { Process32FirstW(raw, &mut row) }?;
    let mut processes = Vec::new();
    loop {
        let end = row
            .szExeFile
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(row.szExeFile.len());
        processes.push(ProcessEntry {
            pid: row.th32ProcessID,
            parent_pid: row.th32ParentProcessID,
            image: String::from_utf16_lossy(&row.szExeFile[..end]),
        });
        // SAFETY: 复用仍有效的快照与输出结构体。
        match unsafe { Process32NextW(raw, &mut row) } {
            Ok(()) => {}
            Err(error) if error.code() == HRESULT::from_win32(ERROR_NO_MORE_FILES.0) => {
                return Ok(processes);
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn process_ids_matching(names: &[&str]) -> Result<Vec<ProcessEntry>> {
    // SAFETY: 进程快照不读取进程内存。成功句柄交给 OwnedHandle。
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }?;
    let _snapshot = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    let mut row = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: 快照有效，输出结构体已初始化 dwSize。
    unsafe { Process32FirstW(raw, &mut row) }?;
    let mut processes = Vec::new();
    loop {
        let end = row
            .szExeFile
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(row.szExeFile.len());
        let exe = &row.szExeFile[..end];
        if names
            .iter()
            .any(|expected| wide_eq_ignore_ascii_case(exe, expected))
        {
            processes.push(ProcessEntry {
                pid: row.th32ProcessID,
                parent_pid: row.th32ParentProcessID,
                image: String::from_utf16_lossy(exe),
            });
        }
        // SAFETY: 复用仍有效的快照与输出结构体。
        match unsafe { Process32NextW(raw, &mut row) } {
            Ok(()) => {}
            Err(error) if error.code() == HRESULT::from_win32(ERROR_NO_MORE_FILES.0) => {
                return Ok(processes);
            }
            Err(error) => return Err(error),
        }
    }
}

fn wide_eq_ignore_ascii_case(wide: &[u16], expected: &str) -> bool {
    let mut wide_iter = wide.iter().copied();
    let mut expected_iter = expected.encode_utf16();
    loop {
        match (wide_iter.next(), expected_iter.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) => {
                if a == b || (a < 128 && b < 128 && (a as u8).eq_ignore_ascii_case(&(b as u8))) {
                    continue;
                }
                return false;
            }
            _ => return false,
        }
    }
}

pub(crate) fn session(pid: u32) -> Option<u32> {
    let mut id = 0;
    // SAFETY: 输出指针指向有效局部变量。
    unsafe { ProcessIdToSessionId(pid, &mut id) }.ok()?;
    Some(id)
}

fn win32_io_error(error: windows::core::Error) -> io::Error {
    let raw = error.code().0 as u32;
    if (raw & 0xFFFF_0000) == 0x8007_0000 {
        io::Error::from_raw_os_error((raw & 0xFFFF) as i32)
    } else {
        io::Error::from(error)
    }
}

pub(crate) fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<OwnedHandle> {
    let current_session = session(std::process::id());
    if pid == 0 || current_session.is_none() || session(pid) != current_session {
        return Err(io::Error::other(
            "Process is outside the current Windows session",
        ));
    }
    // SAFETY: 调用方提供所需权限。成功句柄由 OwnedHandle 接管。
    let handle = unsafe { OpenProcess(access, false, pid) }.map_err(win32_io_error)?;
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

pub(crate) fn image(handle: BorrowedHandle<'_>) -> io::Result<OsString> {
    let raw = HANDLE(handle.as_raw_handle());
    let mut stack = [0u16; 512];
    let mut len = stack.len() as u32;
    // SAFETY: 句柄有效，输出缓冲区可写，长度按 UTF-16 单位传入。
    match unsafe {
        QueryFullProcessImageNameW(raw, PROCESS_NAME_WIN32, PWSTR(stack.as_mut_ptr()), &mut len)
    } {
        Ok(()) => return Ok(OsString::from_wide(&stack[..len as usize])),
        Err(error) if error.code() == HRESULT::from_win32(ERROR_INSUFFICIENT_BUFFER.0) => {}
        Err(error) => return Err(win32_io_error(error)),
    }
    let mut capacity = 2048usize;
    while capacity <= 32_768 {
        let mut buffer = vec![0u16; capacity];
        let mut len = buffer.len() as u32;
        // SAFETY: 句柄有效，堆缓冲区可写，长度按 UTF-16 单位传入。
        match unsafe {
            QueryFullProcessImageNameW(
                raw,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut len,
            )
        } {
            Ok(()) => return Ok(OsString::from_wide(&buffer[..len as usize])),
            Err(error)
                if error.code() == HRESULT::from_win32(ERROR_INSUFFICIENT_BUFFER.0)
                    && capacity < 32_768 =>
            {
                capacity = (capacity * 2).min(32_768);
            }
            Err(error) => return Err(win32_io_error(error)),
        }
    }
    Err(io::Error::from_raw_os_error(
        ERROR_INSUFFICIENT_BUFFER.0 as i32,
    ))
}

pub(crate) fn created_at_100ns(handle: BorrowedHandle<'_>) -> io::Result<u64> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: 句柄有效，四个时间输出互不重叠。
    unsafe {
        GetProcessTimes(
            HANDLE(handle.as_raw_handle()),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    }
    .map_err(win32_io_error)?;
    Ok(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

pub(crate) fn is_active(handle: BorrowedHandle<'_>) -> bool {
    let mut code = 0;
    // SAFETY: 句柄有效，退出码输出指向局部变量。
    unsafe { GetExitCodeProcess(HANDLE(handle.as_raw_handle()), &mut code) }.is_ok()
        && code == STILL_ACTIVE.0 as u32
}

pub(crate) fn package_identity(handle: BorrowedHandle<'_>) -> Option<String> {
    let handle = HANDLE(handle.as_raw_handle());
    let mut length = 0;
    // SAFETY: 首次调用只查询 UTF-16 缓冲区大小，随后传入足够的可写缓冲区。
    unsafe {
        if GetApplicationUserModelId(handle, &mut length, None) != ERROR_INSUFFICIENT_BUFFER
            || !(1..=4096).contains(&length)
        {
            return None;
        }
        let mut buffer = vec![0u16; length as usize];
        if GetApplicationUserModelId(handle, &mut length, Some(PWSTR(buffer.as_mut_ptr()))).0 != 0 {
            return None;
        }
        let end = buffer.iter().position(|&unit| unit == 0)?;
        String::from_utf16(&buffer[..end])
            .ok()
            .filter(|value| !value.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::io::AsHandle;

    use windows::Win32::Foundation::ERROR_INVALID_PARAMETER;
    use windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
    use windows::core::{Error, HRESULT};

    use super::{image, open, win32_io_error};

    #[test]
    fn win32_io_error_unwraps_hresult_facility_win32_code() {
        let error = Error::from(HRESULT::from_win32(ERROR_INVALID_PARAMETER.0));
        let io_err = win32_io_error(error);
        assert_eq!(
            io_err.raw_os_error(),
            Some(ERROR_INVALID_PARAMETER.0 as i32)
        );
    }

    #[test]
    fn image_returns_non_empty_current_process_path() {
        let handle = open(std::process::id(), PROCESS_QUERY_LIMITED_INFORMATION).unwrap();
        let path = image(handle.as_handle()).unwrap();
        assert!(!path.is_empty());
    }
}
