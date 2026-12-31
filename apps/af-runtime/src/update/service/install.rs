use std::io;
use std::os::windows::{
    ffi::OsStringExt,
    io::{AsHandle, FromRawHandle, OwnedHandle},
};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use af_contract::update::{ReadyPackage, Version};
use af_wire::security;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, PROCESS_QUERY_LIMITED_INFORMATION, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::core::{HRESULT, HSTRING, PCWSTR, w};

use super::super::store::{Lease, Store, check_cancel};
use crate::{process_info, shell};

fn uninstall_key() -> HSTRING {
    HSTRING::from(af_contract::identity::UNINSTALL_KEY)
}

fn install_mutex_name(sid: &str, namespace: Option<&str>) -> HSTRING {
    HSTRING::from(af_contract::identity::update_install_mutex_name(
        sid, namespace,
    ))
}

pub(crate) struct Prepared {
    root: Store,
    package: ReadyPackage,
    lease: Lease,
    _mutex: OwnedHandle,
}

impl Prepared {
    pub fn launch(self) -> io::Result<()> {
        if !installed() {
            return Err(io::Error::other("Rust installation is unavailable"));
        }
        no_other_runtime(false)?;
        self.commit(shell::launch_installer)
    }

    fn commit(self, launch: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
        // 文件租约在启动返回前阻止替换。进程确实启动后才移除就绪记录。
        self.root.ensure_ready(&self.package)?;
        launch(&self.lease.path)?;
        self.root.clear(&self.package)
    }
}

pub(super) fn prepare(
    root: Store,
    current: Version,
    package: ReadyPackage,
    cancelled: &AtomicBool,
) -> io::Result<Prepared> {
    if !installed() {
        return Err(io::Error::other("Rust installation is unavailable"));
    }
    check_cancel(cancelled)?;
    let sid = security::current_logon_sid()?;
    let mutex_name = install_mutex_name(&sid, None);
    let mutex = reserve(PCWSTR(mutex_name.as_ptr()))?;
    no_other_runtime(true)?;
    let lease = root.verify(&package, current, cancelled)?;
    check_cancel(cancelled)?;
    Ok(Prepared {
        root,
        package,
        lease,
        _mutex: mutex,
    })
}

pub(crate) fn ensure_handoff_idle(sid: &str) -> io::Result<()> {
    ensure_handoff_idle_in_namespace(
        sid,
        af_contract::identity::active_test_namespace().as_deref(),
    )
}

fn ensure_handoff_idle_in_namespace(sid: &str, namespace: Option<&str>) -> io::Result<()> {
    // 生产全局更新交接锁始终无条件生效，任何隔离测试命名空间均不得绕过。
    let global = install_mutex_name(sid, None);
    ensure_mutex_idle(PCWSTR(global.as_ptr()))?;
    if let Some(ns) = namespace.and_then(af_contract::identity::parse_test_namespace) {
        let scoped = install_mutex_name(sid, Some(ns));
        ensure_mutex_idle(PCWSTR(scoped.as_ptr()))?;
    }
    Ok(())
}

fn ensure_mutex_idle(name: PCWSTR) -> io::Result<()> {
    // SAFETY: 名称为当前登录会话的 NUL 结尾字符串。检查只打开已有互斥对象。
    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, name) } {
        Ok(raw) => {
            // SAFETY: 成功的调用返回一个由本进程关闭的句柄。
            let _mutex = unsafe { OwnedHandle::from_raw_handle(raw.0) };
            Err(io::Error::other("An update handoff is already active"))
        }
        Err(error) if error.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn reserve(name: PCWSTR) -> io::Result<OwnedHandle> {
    // SAFETY: 调用方提供有效且以 NUL 结尾的名称，成功的句柄立即交给 RAII。
    let (handle, existing) = unsafe {
        let raw = CreateMutexW(None, false, name)?;
        let existing = GetLastError() == ERROR_ALREADY_EXISTS;
        (OwnedHandle::from_raw_handle(raw.0), existing)
    };
    if existing {
        return Err(io::Error::other("An update handoff is already active"));
    }
    Ok(handle)
}

fn no_other_runtime(exclude_own_children: bool) -> io::Result<()> {
    let pid = std::process::id();
    let current_session = process_info::session(pid);
    let entries = process_info::processes()?;
    let self_created_at = if exclude_own_children {
        process_created_at(pid)
    } else {
        None
    };
    if has_other_runtime(
        pid,
        current_session,
        &entries,
        process_info::session,
        |entry| is_verified_child(pid, self_created_at, entry, process_created_at),
        exclude_own_children,
    ) {
        return Err(io::Error::other(
            af_contract::identity::RUNTIME_ACTIVE_MESSAGE,
        ));
    }
    Ok(())
}

fn has_other_runtime(
    self_pid: u32,
    current_session: Option<u32>,
    entries: &[process_info::ProcessEntry],
    session_of: impl Fn(u32) -> Option<u32>,
    is_own_child: impl Fn(&process_info::ProcessEntry) -> bool,
    exclude_own_children: bool,
) -> bool {
    entries.iter().any(|entry| {
        entry.pid != self_pid
            && (entry.image.eq_ignore_ascii_case("af-runtime.exe")
                || entry
                    .image
                    .eq_ignore_ascii_case(af_contract::identity::EXECUTABLE_NAME))
            && (current_session.is_none() || session_of(entry.pid) == current_session)
            && !(exclude_own_children && entry.parent_pid == self_pid && is_own_child(entry))
    })
}

fn is_verified_child(
    self_pid: u32,
    self_created_at: Option<u64>,
    entry: &process_info::ProcessEntry,
    created_at_of: impl Fn(u32) -> Option<u64>,
) -> bool {
    if entry.parent_pid != self_pid {
        return false;
    }
    let (Some(own), Some(child)) = (self_created_at, created_at_of(entry.pid)) else {
        return false;
    };
    child >= own
}

fn process_created_at(pid: u32) -> Option<u64> {
    let handle = process_info::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    process_info::created_at_100ns(handle.as_handle()).ok()
}

pub(super) fn installed() -> bool {
    let Some(directory) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent()?.canonicalize().ok())
    else {
        return false;
    };
    let uninstall = uninstall_key();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut path = vec![0u16; 32_768];
        let mut size = size_of_val(path.as_slice()) as u32;
        // SAFETY: 固定卸载键只读，目标缓冲区以 UTF-16 对齐并按字节传入长度。
        let code = unsafe {
            RegGetValueW(
                hive,
                PCWSTR(uninstall.as_ptr()),
                w!("InstallLocation"),
                RRF_RT_REG_SZ,
                None,
                Some(path.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if code.0 != 0 {
            continue;
        }
        let units = &path[..size as usize / size_of::<u16>()];
        let location = PathBuf::from(std::ffi::OsString::from_wide(
            units.strip_suffix(&[0]).unwrap_or(units),
        ));
        if location.is_absolute() && location.canonicalize().is_ok_and(|path| path == directory) {
            return true;
        }
    }
    false
}

#[cfg(test)]
#[test]
fn handoff_rechecks_ready_record_and_reserves_one_installer() {
    use std::io::Write;
    let directory = tempfile::tempdir().unwrap();
    let root = Store::new(directory.path());
    let package = ReadyPackage {
        version: "0.2.0".into(),
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
    };
    let current = "0.1.0".parse().unwrap();
    let cancelled = AtomicBool::new(false);
    let mut stage = root.stage().unwrap();
    stage.write_all(b"abc").unwrap();
    root.publish(stage.into_temp_path(), &package, current, &cancelled)
        .unwrap();
    let prepared = || Prepared {
        root: root.clone(),
        package: package.clone(),
        lease: root.verify(&package, current, &cancelled).unwrap(),
        _mutex: tempfile::tempfile().unwrap().into(),
    };
    assert!(
        prepared()
            .commit(|_| Err(io::Error::other("simulated launch failure")))
            .is_err()
    );
    assert_eq!(
        root.recover(current, &cancelled).unwrap(),
        Some(package.clone())
    );
    let stale = prepared();
    let newer = ReadyPackage {
        version: "0.3.0".into(),
        ..package.clone()
    };
    let mut stage = root.stage().unwrap();
    stage.write_all(b"abc").unwrap();
    root.publish(stage.into_temp_path(), &newer, current, &cancelled)
        .unwrap();
    let error = stale
        .commit(|_| panic!("an obsolete ready record must not be launched"))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        root.recover(current, &cancelled).unwrap(),
        Some(newer.clone())
    );

    let name = windows::core::HSTRING::from(format!(
        "{}Test-{}",
        af_contract::identity::MUTEX_UPDATE_INSTALL_PREFIX,
        directory.path().file_name().unwrap().to_string_lossy()
    ));
    let name = PCWSTR(name.as_ptr());
    let mutex = reserve(name).unwrap();
    assert!(reserve(name).is_err());
    drop(mutex);
    let mutex = reserve(name).unwrap();
    let next = Prepared {
        root: root.clone(),
        package: newer.clone(),
        lease: root.verify(&newer, current, &cancelled).unwrap(),
        _mutex: mutex,
    };
    next.commit(|path| {
        assert!(std::fs::write(path, b"replacement").is_err());
        Ok(())
    })
    .unwrap();
    assert_eq!(root.recover(current, &cancelled).unwrap(), None);
}

#[cfg(test)]
#[test]
fn runtime_detection_ignores_only_verified_own_children_during_prepare() {
    fn proc_entry(pid: u32, parent_pid: u32, image: &str) -> process_info::ProcessEntry {
        process_info::ProcessEntry {
            pid,
            parent_pid,
            image: image.into(),
        }
    }

    fn check(
        current_session: Option<u32>,
        self_created_at: Option<u64>,
        entries: &[process_info::ProcessEntry],
        exclude_own_children: bool,
    ) -> bool {
        let self_pid = 100;
        let session_of = |pid| match pid {
            100..=199 => Some(1),
            200..=299 => Some(2),
            _ => None,
        };
        let created_at_of = |pid| match pid {
            100 | 101 => Some(1_000),
            102 => Some(1_500),
            103 => Some(900),
            201 => Some(1_200),
            _ => None,
        };
        has_other_runtime(
            self_pid,
            current_session,
            entries,
            session_of,
            |entry| is_verified_child(self_pid, self_created_at, entry, created_at_of),
            exclude_own_children,
        )
    }

    let own_and_unrelated = [
        proc_entry(100, 4, "af-runtime.exe"),
        proc_entry(101, 100, "AF-RUNTIME.EXE"),
        proc_entry(150, 100, "af-host.exe"),
        proc_entry(201, 4, "af-runtime.exe"),
        proc_entry(301, 4, "af-runtime.exe"),
    ];
    // prepare 模式忽略自身子 worker、其他会话 af-runtime.exe 与非 runtime 进程。
    assert!(!check(Some(1), Some(1_000), &own_and_unrelated, true));
    // 当前会话未知时按原规则保守拦截跨会话 af-runtime.exe。
    assert!(check(None, Some(1_000), &own_and_unrelated, true));

    // launch 模式严格拦截尚未退出的自身子 worker。
    let own_worker_only = [
        proc_entry(100, 4, "af-runtime.exe"),
        proc_entry(101, 100, "af-runtime.exe"),
    ];
    assert!(!check(Some(1), Some(1_000), &own_worker_only, true));
    assert!(check(Some(1), Some(1_000), &own_worker_only, false));

    // prepare 模式仍拦截同会话独立 af-runtime.exe。
    let with_independent = [
        proc_entry(100, 4, "af-runtime.exe"),
        proc_entry(101, 100, "af-runtime.exe"),
        proc_entry(102, 50, "af-runtime.exe"),
    ];
    assert!(check(Some(1), Some(1_000), &with_independent, true));

    // PID 复用（子创建时间早于自身）或任一创建时间读取失败时保守视为非子进程。
    let pid_reused = [proc_entry(103, 100, "af-runtime.exe")];
    assert!(check(Some(1), Some(1_000), &pid_reused, true));
    let unreadable_child = [proc_entry(104, 100, "af-runtime.exe")];
    assert!(check(Some(1), Some(1_000), &unreadable_child, true));
    assert!(check(Some(1), None, &own_worker_only, true));

    // 统一可执行文件 AF-Desktop.exe 同样纳入同会话冲突检测与自身子进程排除。
    let unified_own_and_other_session = [
        proc_entry(100, 4, af_contract::identity::EXECUTABLE_NAME),
        proc_entry(101, 100, "af-desktop.exe"),
        proc_entry(201, 4, af_contract::identity::EXECUTABLE_NAME),
    ];
    assert!(!check(
        Some(1),
        Some(1_000),
        &unified_own_and_other_session,
        true
    ));
    assert!(check(
        Some(1),
        Some(1_000),
        &unified_own_and_other_session,
        false
    ));
    assert!(check(
        None,
        Some(1_000),
        &unified_own_and_other_session,
        true
    ));

    let unified_independent = [
        proc_entry(100, 4, af_contract::identity::EXECUTABLE_NAME),
        proc_entry(102, 50, af_contract::identity::EXECUTABLE_NAME),
    ];
    assert!(check(Some(1), Some(1_000), &unified_independent, true));

    let unified_pid_reused = [proc_entry(103, 100, af_contract::identity::EXECUTABLE_NAME)];
    assert!(check(Some(1), Some(1_000), &unified_pid_reused, true));
}

#[cfg(test)]
#[test]
fn handoff_idle_check_isolates_test_namespaces_without_weakening_global_lock() {
    let synthetic_sid = format!("S-1-5-21-999999-{}", std::process::id());
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, None).is_ok());
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, Some("ns-a")).is_ok());
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, Some("ns-b")).is_ok());

    // 仅持有 ns-a 测试交接锁时，阻断 ns-a 但不误伤 ns-b 或默认命名空间。
    let scoped_a = install_mutex_name(&synthetic_sid, Some("ns-a"));
    let guard_a = reserve(PCWSTR(scoped_a.as_ptr())).unwrap();
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, Some("ns-a")).is_err());
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, Some("ns-b")).is_ok());
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, None).is_ok());
    drop(guard_a);
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, Some("ns-a")).is_ok());

    // 持有生产全局交接锁时，无论是否指定测试命名空间都必须被严格阻断。
    let global = install_mutex_name(&synthetic_sid, None);
    let guard_global = reserve(PCWSTR(global.as_ptr())).unwrap();
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, None).is_err());
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, Some("ns-a")).is_err());
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, Some("ns-b")).is_err());
    drop(guard_global);
    assert!(ensure_handoff_idle_in_namespace(&synthetic_sid, Some("ns-a")).is_ok());
}
