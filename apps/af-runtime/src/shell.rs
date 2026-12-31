//! 受控的 Windows Shell 进程启动辅助，参数由各调用者构造。

use std::ffi::OsStr;
use std::io;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{SHOW_WINDOW_CMD, SW_SHOWNORMAL};
use windows::core::{Error, HSTRING, PCWSTR, w};

pub(crate) fn elevate(
    file: &OsStr,
    parameters: Option<&HSTRING>,
    show: SHOW_WINDOW_CMD,
) -> windows::core::Result<OwnedHandle> {
    execute(w!("runas"), file, parameters, show)
}

pub(crate) fn launch_installer(path: &Path) -> io::Result<()> {
    let _process = execute(w!("open"), path.as_os_str(), None, SW_SHOWNORMAL)?;
    Ok(())
}

fn execute(
    verb: PCWSTR,
    file: &OsStr,
    parameters: Option<&HSTRING>,
    show: SHOW_WINDOW_CMD,
) -> windows::core::Result<OwnedHandle> {
    // SAFETY: 本次调用在后台线程初始化 STA，守卫在同一线程释放。
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()? };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: 守卫与成功初始化的 STA 一一配对。
            unsafe { CoUninitialize() };
        }
    }
    let _apartment = Apartment;
    let file = HSTRING::from(file);
    let mut request = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: parameters.map_or(PCWSTR::null(), |parameters| PCWSTR(parameters.as_ptr())),
        nShow: show.0,
        ..Default::default()
    };
    // SAFETY: 动词、文件和参数均为有效 NUL 结尾 UTF-16，成功后进程句柄归调用方。
    unsafe { ShellExecuteExW(&mut request)? };
    if request.hProcess.is_invalid() {
        return Err(Error::new(E_FAIL, "Shell did not return a process handle"));
    }
    // SAFETY: SEE_MASK_NOCLOSEPROCESS 将成功返回句柄的所有权交给本调用。
    Ok(unsafe { OwnedHandle::from_raw_handle(request.hProcess.0) })
}
