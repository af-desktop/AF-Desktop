//! 限制管道为当前登录 SID，并校验连接另一端的进程。

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_GROUPS, TOKEN_QUERY,
    TokenLogonSid,
};
use windows::Win32::System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::core::{PCWSTR, PWSTR};

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: 指针由 Win32 的 LocalAlloc 系列函数返回，此处是唯一释放方。
        unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

pub fn current_logon_sid() -> io::Result<String> {
    // SAFETY: GetCurrentProcess 返回当前进程的伪句柄，无需关闭。
    process_logon_sid(unsafe { GetCurrentProcess() })
}

fn process_logon_sid(process: HANDLE) -> io::Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: 进程句柄在调用期间有效，成功后由 OwnedHandle 独占返回句柄。
    let owned_token = unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        OwnedHandle::from_raw_handle(token.0)
    };
    let mut needed = 0;
    let token = HANDLE(owned_token.as_raw_handle());
    // SAFETY: 首次只读取所需长度，不传入目标缓冲区。
    let size = unsafe { GetTokenInformation(token, TokenLogonSid, None, 0, &mut needed) };
    if size
        .as_ref()
        .err()
        .is_none_or(|error| error.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult())
        || (needed as usize) < size_of::<TOKEN_GROUPS>()
    {
        return Err(io::Error::other("Cannot size logon SID"));
    }
    let mut storage = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    let mut sid = PWSTR::null();
    // SAFETY: 缓冲区大小足够并按指针宽度对齐，SID 在缓冲区存活期间转换。
    let allocation = unsafe {
        GetTokenInformation(
            token,
            TokenLogonSid,
            Some(storage.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )?;
        let groups = &*storage.as_ptr().cast::<TOKEN_GROUPS>();
        if groups.GroupCount != 1 || groups.Groups[0].Sid.0.is_null() {
            return Err(io::Error::other("Token has no unique logon SID"));
        }
        ConvertSidToStringSidW(groups.Groups[0].Sid, &mut sid)?;
        LocalAllocation(sid.0.cast())
    };
    // SAFETY: 转换返回 NUL 结尾的字符串，allocation 保持其存活。
    let sid = unsafe { sid.to_string() }.map_err(io::Error::other)?;
    drop(allocation);
    Ok(sid)
}

pub fn create_server(name: &str, sid: &str, first: bool) -> io::Result<NamedPipeServer> {
    create_bounded_server(name, sid, first, 2)
}

fn is_valid_sid(sid: &str) -> bool {
    let Some(rest) = sid.strip_prefix("S-1-") else {
        return false;
    };
    !rest.is_empty()
        && rest
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

pub fn create_bounded_server(
    name: &str,
    sid: &str,
    first: bool,
    instances: usize,
) -> io::Result<NamedPipeServer> {
    if !(1..=254).contains(&instances) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Pipe max instances must be in 1..=254",
        ));
    }
    if !is_valid_sid(sid) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Windows SID format",
        ));
    }
    let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})S:(ML;;NWNR;;;ME)\0")
        .encode_utf16()
        .collect();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: SDDL 为 NUL 结尾的 UTF-16，成功时返回由 LocalFree 释放的描述符。
    let allocation = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        LocalAllocation(descriptor.0)
    };
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: allocation.0,
        bInheritHandle: false.into(),
    };
    // SAFETY: 描述符和属性在创建过程中有效。每个连接使用自己的重叠 I/O 状态。
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .max_instances(instances)
            .create_with_security_attributes_raw(
                name,
                (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
            )
    }
}

pub fn check_peer(pipe: &impl AsHandle, sid: &str, peer_is_server: bool) -> io::Result<u32> {
    let pipe = HANDLE(pipe.as_handle().as_raw_handle());
    let mut pid = 0;
    // SAFETY: pipe 是已连接的管道借用句柄，pid 是可写的进程 ID 槽位。
    let peer = unsafe {
        if peer_is_server {
            GetNamedPipeServerProcessId(pipe, &mut pid)?;
        } else {
            GetNamedPipeClientProcessId(pipe, &mut pid)?;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
        OwnedHandle::from_raw_handle(process.0)
    };
    if process_logon_sid(HANDLE(peer.as_raw_handle()))? != sid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Pipe peer is in a different logon session",
        ));
    }
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::windows::named_pipe::NamedPipeClient;

    fn _assert_named_pipes_satisfy_check_peer(server: &NamedPipeServer, client: &NamedPipeClient) {
        let _ = check_peer(server, "", false);
        let _ = check_peer(client, "", true);
    }

    #[test]
    fn sid_validation_and_instance_bounds_reject_invalid_inputs() {
        assert!(is_valid_sid("S-1-5-5-0-123456"));
        assert!(!is_valid_sid(""));
        assert!(!is_valid_sid("S-2-5-0"));
        assert!(!is_valid_sid("S-1-5-)(A;;GA;;;WD)"));
        assert!(!is_valid_sid("S-1-"));
        assert!(!is_valid_sid("S-1-5--1"));

        let err0 =
            create_bounded_server(r"\\.\pipe\af-test-invalid", "S-1-5-5-0-1", true, 0).unwrap_err();
        assert_eq!(err0.kind(), io::ErrorKind::InvalidInput);

        let err255 = create_bounded_server(r"\\.\pipe\af-test-invalid", "S-1-5-5-0-1", true, 255)
            .unwrap_err();
        assert_eq!(err255.kind(), io::ErrorKind::InvalidInput);

        let err_sid = create_bounded_server(
            r"\\.\pipe\af-test-invalid",
            "S-1-5-5-0-1)(A;;GA;;;WD)",
            true,
            2,
        )
        .unwrap_err();
        assert_eq!(err_sid.kind(), io::ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn bounded_server_accepts_current_logon_sid_with_integrity_label() {
        let sid = current_logon_sid().expect("current logon sid");
        let name = format!(r"\\.\pipe\af-wire-sec-test-{}", std::process::id());
        let server = create_bounded_server(&name, &sid, true, 2)
            .expect("create bounded server with ML SACL");
        drop(server);
    }
}
