//! AF-Desktop 统一单可执行文件入口。
//!
//! 无参双击以常驻真单进程运行（后台线程内置 `af-runtime` + 主线程运行 `af-host`）；
//! 隐藏角色参数复用同一二进制：`--settings`、`--runtime`、`--cli`、`--licenses`、`--safe-mode`。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::io::Write as _;
use std::process::ExitCode;

use af_contract::identity;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "\
AF-Desktop - lightweight native Windows desktop utility suite

Usage:
  AF-Desktop.exe                   Launch resident desktop experience (single-process)
  AF-Desktop.exe --settings        Open the GPUI Control Center (short-lived process)
  AF-Desktop.exe --runtime [args]  Run standalone runtime daemon (safe mode / black-box tests)
  AF-Desktop.exe --cli [args...]   Run diagnostics and verification CLI
  AF-Desktop.exe --licenses        Print project GPL-3.0 license and third-party notices
  AF-Desktop.exe --safe-mode       Open native zero-plugin Safe Mode recovery window
  AF-Desktop.exe --version         Print version
  AF-Desktop.exe --help            Print this help message";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    dispatch(&args)
}

fn dispatch(args: &[OsString]) -> ExitCode {
    // 内部子进程角色优先直通，零控制台附加开销。
    #[cfg(windows)]
    if args
        .iter()
        .any(|arg| arg == af_runtime::smtc_protocol::WORKER_ARG)
        || matches!(args.first(), Some(first) if first == "memory-helper")
    {
        return af_runtime::run_from_args(args);
    }

    match args {
        [] => run_single_process(),
        [flag] if flag == "--help" || flag == "-h" => {
            attach_console_if_needed();
            let _ = writeln!(std::io::stdout(), "{USAGE}");
            let _ = std::io::stdout().flush();
            ExitCode::SUCCESS
        }
        [flag] if flag == "--version" || flag == "-V" => {
            attach_console_if_needed();
            let _ = writeln!(std::io::stdout(), "{} {VERSION}", identity::PRODUCT_NAME);
            let _ = std::io::stdout().flush();
            ExitCode::SUCCESS
        }
        [flag] if flag == identity::ROLE_LICENSES_ARG => {
            attach_console_if_needed();
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(
                stdout,
                "{} v{} ({})\n",
                identity::PRODUCT_NAME,
                VERSION,
                env!("CARGO_PKG_LICENSE")
            );
            let _ = writeln!(stdout, "{}", af_skin::brand::LICENSE_TEXT.trim_end());
            let _ = writeln!(
                stdout,
                "\n================================================================================\n"
            );
            let _ = writeln!(
                stdout,
                "{}",
                af_skin::brand::THIRD_PARTY_NOTICES_TEXT.trim_end()
            );
            let _ = stdout.flush();
            ExitCode::SUCCESS
        }
        [flag, rest @ ..] if flag == identity::ROLE_SETTINGS_ARG => {
            af_settings::run_from_args(rest)
        }
        [flag, rest @ ..] if flag == identity::ROLE_RUNTIME_ARG => {
            if rest.is_empty() || matches!(rest, [arg] if arg == "--help" || arg == "-h") {
                attach_console_if_needed();
            }
            let code = af_runtime::run_from_args(rest);
            let _ = std::io::stdout().flush();
            let _ = std::io::stderr().flush();
            code
        }
        [flag, rest @ ..] if flag == identity::ROLE_CLI_ARG => {
            attach_console_if_needed();
            let code = af_cli::run_from_args(rest);
            let _ = std::io::stdout().flush();
            let _ = std::io::stderr().flush();
            code
        }
        [flag, rest @ ..] if flag == "--safe-mode" => {
            let mut runtime_args = Vec::with_capacity(rest.len() + 1);
            runtime_args.push(OsString::from("--safe-mode"));
            runtime_args.extend_from_slice(rest);
            af_runtime::run_from_args(&runtime_args)
        }
        _ => run_host_passthrough(args),
    }
}

fn run_host_passthrough(args: &[OsString]) -> ExitCode {
    let mut string_args = Vec::with_capacity(args.len());
    for arg in args {
        let Some(text) = arg.to_str() else {
            attach_console_if_needed();
            let _ = writeln!(
                std::io::stderr(),
                "Usage: {} --help",
                identity::EXECUTABLE_NAME
            );
            return ExitCode::from(2);
        };
        string_args.push(text.to_owned());
    }
    let needs_console = string_args.first().is_some_and(|first| {
        first == "--help"
            || first.ends_with("-export")
            || first == "--visual-profile"
            || first == "--visual-example"
    });
    if needs_console {
        attach_console_if_needed();
    }
    match af_host::run_from_args(&string_args, af_host::HostLaunchOptions::standalone()) {
        Ok(af_host::HostExit::Normal) => {
            let _ = std::io::stdout().flush();
            ExitCode::SUCCESS
        }
        Ok(af_host::HostExit::Restart) => {
            let _ = respawn_self(args);
            ExitCode::SUCCESS
        }
        Err(error) => {
            attach_console_if_needed();
            let _ = writeln!(std::io::stderr(), "{error}");
            let _ = std::io::stderr().flush();
            ExitCode::from(if error.starts_with("Usage:") { 2 } else { 3 })
        }
    }
}

#[cfg(windows)]
fn attach_console_if_needed() {
    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };

    // SAFETY: 仅查询当前进程的标准句柄类型，并在未重定向到管道/文件时附加父进程控制台。
    unsafe {
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE).unwrap_or(INVALID_HANDLE_VALUE);
        let stderr = GetStdHandle(STD_ERROR_HANDLE).unwrap_or(INVALID_HANDLE_VALUE);
        let stdout_usable =
            !stdout.is_invalid() && !stdout.0.is_null() && GetFileType(stdout) != FILE_TYPE_UNKNOWN;
        let stderr_usable =
            !stderr.is_invalid() && !stderr.0.is_null() && GetFileType(stderr) != FILE_TYPE_UNKNOWN;
        if !stdout_usable && !stderr_usable {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
fn attach_console_if_needed() {}

#[cfg(windows)]
fn respawn_self(args: &[OsString]) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe()?;
    Command::new(exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

#[cfg(not(windows))]
fn respawn_self(_args: &[OsString]) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
fn run_single_process() -> ExitCode {
    let _ = writeln!(std::io::stderr(), "Windows desktop required");
    ExitCode::from(3)
}

#[cfg(windows)]
fn run_single_process() -> ExitCode {
    use std::collections::VecDeque;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    use std::time::{Duration, Instant};

    use af_runtime::lyrics::OnlineSources;
    use af_runtime::pipe::{EmbeddedExit, EmbeddedReady};
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LPARAM, WPARAM,
    };
    use windows::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId};
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
    use windows::core::HSTRING;

    struct HostMutex(HANDLE);

    impl Drop for HostMutex {
        fn drop(&mut self) {
            // SAFETY: 句柄由本进程 CreateMutexW 创建且在此唯一释放。
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    // 1. 优先抢占单实例互斥锁：防止双开触碰管道、设置锁或安全模式崩溃计数器。
    let mutex_name = HSTRING::from(identity::MUTEX_HOST);
    // SAFETY: 有效 NUL 结尾互斥锁名，成功句柄立即交由 HostMutex RAII 托管。
    let host_mutex = match unsafe { CreateMutexW(None, false, &mutex_name) } {
        Ok(handle) => {
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return ExitCode::SUCCESS;
            }
            HostMutex(handle)
        }
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "Failed to acquire host mutex: {error}");
            return ExitCode::from(3);
        }
    };

    // 2. 若当前登录会话已有外部独立 `--runtime` 守护在运行，直接复用其管道，不抢占冲突。
    let external_runtime_present = matches!(
        af_client::query(af_contract::Command::Status),
        Ok(Ok(af_contract::Reply::Status { .. }))
    );

    if external_runtime_present {
        let host_result = af_host::run_from_args(
            &[],
            af_host::HostLaunchOptions {
                embedded_runtime: true,
                acquire_mutex: false,
                init_diagnostics: true,
                external_stop: None,
            },
        );
        drop(host_mutex);
        return finish_host_exit(host_result);
    }

    // 3. 启动同进程后台线程托管内置 `af-runtime`（含异常退避自愈与优雅停止）。
    // SAFETY: 仅获取当前主线程 Win32 线程 ID，用于运行时收到外部停止命令时投递 WM_QUIT。
    let host_tid = unsafe { GetCurrentThreadId() };
    let host_should_exit = Arc::new(AtomicBool::new(false));
    let host_closing = Arc::new(AtomicBool::new(false));
    let stop_slot: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>> =
        Arc::new(Mutex::new(None));
    let runtime_done = Arc::new((Mutex::new(false), Condvar::new()));
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<EmbeddedReady, String>>(1);

    let thread_should_exit = Arc::clone(&host_should_exit);
    let thread_closing = Arc::clone(&host_closing);
    let thread_stop_slot = Arc::clone(&stop_slot);
    let thread_done = Arc::clone(&runtime_done);

    let runtime_thread = match std::thread::Builder::new()
        .name("af-runtime-embedded".into())
        .spawn(move || {
            // SAFETY: 请求 PerMonitorV2 DPI 感知（已由 Manifest 声明时返回 ACCESS_DENIED，属正常）。
            let _ = unsafe {
                SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            };

            const MAX_HEAL_ATTEMPTS: usize = 3;
            const HEAL_WINDOW: Duration = Duration::from_secs(60);
            const BACKOFF_MS: [u64; 3] = [500, 1_000, 2_000];

            let mut initial_ready_tx = Some(ready_tx);
            let initial_ready_sent = Arc::new(AtomicBool::new(false));
            let mut recent_restarts: VecDeque<Instant> = VecDeque::new();

            loop {
                if thread_closing.load(Ordering::Acquire) {
                    break;
                }
                let (attempt_stop_tx, attempt_stop_rx) = tokio::sync::oneshot::channel::<()>();
                {
                    let mut guard = thread_stop_slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if thread_closing.load(Ordering::Acquire) {
                        break;
                    }
                    *guard = Some(attempt_stop_tx);
                }

                let (inner_tx, forward_thread) = if !initial_ready_sent.load(Ordering::Acquire)
                    && let Some(outer_tx) = initial_ready_tx.as_ref().cloned()
                {
                    let (tx, rx) = mpsc::sync_channel::<EmbeddedReady>(1);
                    let sent_flag = Arc::clone(&initial_ready_sent);
                    let fwd = std::thread::Builder::new()
                        .name("af-runtime-ready-fwd".into())
                        .spawn(move || {
                            if let Ok(ready) = rx.recv() {
                                sent_flag.store(true, Ordering::Release);
                                let _ = outer_tx.send(Ok(ready));
                            }
                        })
                        .ok();
                    (Some(tx), fwd)
                } else {
                    (None, None)
                };

                let attempt_outcome = catch_unwind(AssertUnwindSafe(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .max_blocking_threads(16)
                        .thread_keep_alive(Duration::from_secs(5))
                        .build()
                        .and_then(|runtime| {
                            let stop_future = async move {
                                tokio::select! {
                                    _ = attempt_stop_rx => Ok(()),
                                    res = tokio::signal::ctrl_c() => res,
                                }
                            };
                            let result = runtime.block_on(af_runtime::pipe::serve_embedded(
                                Vec::new(),
                                OnlineSources::all(),
                                false,
                                false,
                                false,
                                None,
                                None,
                                stop_future,
                                inner_tx,
                            ));
                            runtime.shutdown_timeout(Duration::from_millis(250));
                            result
                        })
                }));

                if let Some(fwd) = forward_thread {
                    let _ = fwd.join();
                }

                // 清空本轮停止句柄。
                {
                    let mut guard = thread_stop_slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    *guard = None;
                }

                match attempt_outcome {
                    Ok(Ok(EmbeddedExit::CleanStop)) => {
                        if !thread_closing.load(Ordering::Acquire) {
                            thread_should_exit.store(true, Ordering::Release);
                            // SAFETY: host_tid 是当前进程主线程的有效线程 ID，仅投递退出消息。
                            unsafe {
                                let _ = PostThreadMessageW(host_tid, WM_QUIT, WPARAM(0), LPARAM(0));
                            }
                        }
                        break;
                    }
                    Ok(Ok(EmbeddedExit::SafeModeFinished)) => {
                        break;
                    }
                    Ok(Err(error)) => {
                        if !initial_ready_sent.load(Ordering::Acquire)
                            && let Some(tx) = initial_ready_tx.take()
                        {
                            let _ = tx.send(Err(error.to_string()));
                            break;
                        }
                        if thread_closing.load(Ordering::Acquire) {
                            break;
                        }
                        af_diagnostics::warning("AF-RUNTIME-HEAL", "embedded_error_restart");
                    }
                    Err(_) => {
                        if !initial_ready_sent.load(Ordering::Acquire)
                            && let Some(tx) = initial_ready_tx.take()
                        {
                            let _ = tx.send(Err("Embedded runtime panicked during startup".into()));
                            break;
                        }
                        if thread_closing.load(Ordering::Acquire) {
                            break;
                        }
                        af_diagnostics::warning("AF-RUNTIME-HEAL", "embedded_panic_restart");
                    }
                }

                let now = Instant::now();
                while recent_restarts
                    .front()
                    .is_some_and(|ts| now.saturating_duration_since(*ts) > HEAL_WINDOW)
                {
                    recent_restarts.pop_front();
                }
                if recent_restarts.len() >= MAX_HEAL_ATTEMPTS {
                    af_diagnostics::warning("AF-RUNTIME-HEAL", "restart_budget_exhausted");
                    thread_should_exit.store(true, Ordering::Release);
                    // SAFETY: host_tid 为主线程有效线程 ID。
                    unsafe {
                        let _ = PostThreadMessageW(host_tid, WM_QUIT, WPARAM(0), LPARAM(0));
                    }
                    break;
                }
                let backoff = BACKOFF_MS[recent_restarts.len().min(BACKOFF_MS.len() - 1)];
                recent_restarts.push_back(now);
                let deadline = Instant::now() + Duration::from_millis(backoff);
                while Instant::now() < deadline {
                    if thread_closing.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }

            let (lock, cvar) = &*thread_done;
            let mut finished = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *finished = true;
            cvar.notify_all();
        }) {
        Ok(handle) => handle,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "Failed to start embedded runtime thread: {error}"
            );
            return ExitCode::from(3);
        }
    };

    let shutdown_embedded_runtime = |join_handle: std::thread::JoinHandle<()>| {
        host_closing.store(true, Ordering::Release);
        let stop_tx = stop_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(tx) = stop_tx {
            let _ = tx.send(());
        }
        let (lock, cvar) = &*runtime_done;
        let finished = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (finished, _) = cvar
            .wait_timeout_while(finished, Duration::from_secs(3), |done| !*done)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *finished {
            let _ = join_handle.join();
        }
    };

    // 4. 等待内置 `af-runtime` 完成管道绑定与安全模式判定。
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(EmbeddedReady::Listening)) => {}
        Ok(Ok(EmbeddedReady::SafeModeTriggered)) => {
            // 安全模式原生恢复窗由内置线程持有并运行，此处直接等待用户关闭窗口后退出。
            let _ = runtime_thread.join();
            drop(host_mutex);
            return ExitCode::SUCCESS;
        }
        Ok(Err(error)) => {
            shutdown_embedded_runtime(runtime_thread);
            drop(host_mutex);
            let _ = writeln!(std::io::stderr(), "Embedded runtime unavailable: {error}");
            return ExitCode::from(3);
        }
        Err(_) => {
            shutdown_embedded_runtime(runtime_thread);
            drop(host_mutex);
            let _ = writeln!(std::io::stderr(), "Embedded runtime startup timed out");
            return ExitCode::from(3);
        }
    }

    // 5. 主线程运行 `af-host`，连接同进程内置 Named Pipe；日志已由内置 `af-runtime` 接管。
    let host_result = af_host::run_from_args(
        &[],
        af_host::HostLaunchOptions {
            embedded_runtime: true,
            acquire_mutex: false,
            init_diagnostics: false,
            external_stop: Some(Arc::clone(&host_should_exit)),
        },
    );

    // 6. 优雅停机：先停内置 `af-runtime` 并等待释放 `settings.lock`，再释放单实例锁。
    shutdown_embedded_runtime(runtime_thread);
    drop(host_mutex);

    finish_host_exit(host_result)
}

#[cfg(windows)]
fn finish_host_exit(result: Result<af_host::HostExit, String>) -> ExitCode {
    match result {
        Ok(af_host::HostExit::Normal) => ExitCode::SUCCESS,
        Ok(af_host::HostExit::Restart) => {
            if let Err(error) = respawn_self(&[]) {
                let _ = writeln!(std::io::stderr(), "Failed to restart AF-Desktop: {error}");
                return ExitCode::from(3);
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{error}");
            ExitCode::from(if error.starts_with("Usage:") { 2 } else { 3 })
        }
    }
}
