//! `af-runtime` 命令行入口分发，供独立二进制与统一入口 `AF-Desktop.exe` 共用。

use std::ffi::OsString;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::lyrics::OnlineSources;

const USAGE: &str = "Usage: af-runtime [--safe-mode [--settings-root <dir>]] | af-runtime serve [--safe-mode] [--settings-root <dir>] [--update-manifest <file>] [--lyrics-folder <dir> ...] [--lyrics-lrclib] [--lyrics-netease] [--lyrics-netease-search] [--lyrics-qqmusic] [--lyrics-kugou] [--lyrics-sodamusic] [--netease-source] [--kugou-source] [--notifications]";

/// 根据命令行参数（不含 argv[0]）执行对应运行时角色。
pub fn run_from_args(args: &[OsString]) -> ExitCode {
    #[cfg(windows)]
    if args
        .iter()
        .any(|arg| arg == crate::smtc_protocol::WORKER_ARG)
    {
        return match crate::smtc_protocol::try_parse_worker_args(args) {
            Some((pipe_name, parent_pid)) => {
                let code = crate::smtc_worker::run_worker(&pipe_name, parent_pid);
                ExitCode::from(u8::try_from(code).unwrap_or(1))
            }
            None => ExitCode::from(2),
        };
    }
    match args {
        #[cfg(windows)]
        [arg, options @ ..] if arg == "memory-helper" => {
            ExitCode::from(crate::diagnostics::memory::execute(options))
        }
        [arg, options @ ..] if arg == "--safe-mode" => {
            let mut settings_root = None;
            let mut remaining = options;
            while !remaining.is_empty() {
                remaining = match remaining {
                    [flag, path, rest @ ..]
                        if flag == "--settings-root"
                            && settings_root.is_none()
                            && !path.is_empty()
                            && !path.as_encoded_bytes().starts_with(b"--") =>
                    {
                        settings_root = Some(PathBuf::from(path));
                        rest
                    }
                    _ => {
                        let _ = writeln!(std::io::stderr(), "{USAGE}");
                        return ExitCode::from(2);
                    }
                };
            }
            enter_safe_mode(settings_root)
        }
        [arg, options @ ..] if arg == "serve" => {
            let mut folders = Vec::new();
            let mut sources = OnlineSources::default();
            let mut netease = false;
            let mut kugou = false;
            let mut notifications = false;
            let mut safe_mode = false;
            let mut settings_root = None;
            let mut update_manifest = None;
            let mut remaining = options;
            while !remaining.is_empty() {
                remaining = match remaining {
                    [flag, path, rest @ ..]
                        if flag == "--lyrics-folder"
                            && !path.is_empty()
                            && path != "--lyrics-folder"
                            && path != "--lyrics-lrclib"
                            && path != "--lyrics-netease"
                            && path != "--lyrics-netease-search"
                            && path != "--lyrics-qqmusic"
                            && path != "--lyrics-kugou"
                            && path != "--lyrics-sodamusic"
                            && path != "--netease-source"
                            && path != "--kugou-source"
                            && path != "--notifications"
                            && path != "--safe-mode"
                            && path != "--settings-root"
                            && path != "--update-manifest" =>
                    {
                        folders.push(PathBuf::from(path));
                        rest
                    }
                    [flag, path, rest @ ..]
                        if flag == "--settings-root"
                            && settings_root.is_none()
                            && !path.is_empty()
                            && !path.as_encoded_bytes().starts_with(b"--") =>
                    {
                        settings_root = Some(PathBuf::from(path));
                        rest
                    }
                    [flag, path, rest @ ..]
                        if flag == "--update-manifest"
                            && update_manifest.is_none()
                            && !path.is_empty()
                            && !path.as_encoded_bytes().starts_with(b"--") =>
                    {
                        update_manifest = Some(PathBuf::from(path));
                        rest
                    }
                    [flag, rest @ ..] if flag == "--safe-mode" && !safe_mode => {
                        safe_mode = true;
                        rest
                    }
                    [flag, rest @ ..] if flag == "--lyrics-lrclib" && !sources.lrclib => {
                        sources.lrclib = true;
                        rest
                    }
                    [flag, rest @ ..] if flag == "--lyrics-netease" && !sources.netease => {
                        sources.netease = true;
                        rest
                    }
                    [flag, rest @ ..]
                        if flag == "--lyrics-netease-search" && !sources.netease_search =>
                    {
                        sources.netease_search = true;
                        rest
                    }
                    [flag, rest @ ..] if flag == "--netease-source" && !netease => {
                        netease = true;
                        rest
                    }
                    [flag, rest @ ..] if flag == "--lyrics-qqmusic" && !sources.qqmusic => {
                        sources.qqmusic = true;
                        rest
                    }
                    [flag, rest @ ..] if flag == "--lyrics-kugou" && !sources.kugou => {
                        sources.kugou = true;
                        rest
                    }
                    [flag, rest @ ..] if flag == "--lyrics-sodamusic" && !sources.soda => {
                        sources.soda = true;
                        rest
                    }
                    [flag, rest @ ..] if flag == "--kugou-source" && !kugou => {
                        kugou = true;
                        rest
                    }
                    [flag, rest @ ..] if flag == "--notifications" && !notifications => {
                        notifications = true;
                        rest
                    }
                    _ => {
                        let _ = writeln!(std::io::stderr(), "{USAGE}");
                        return ExitCode::from(2);
                    }
                };
            }
            if safe_mode {
                return enter_safe_mode(settings_root);
            }
            // 未通过命令行显式指定单个在线源时，默认装配全部在线提供器，由持久化设置控制开关与优先级。
            if !sources.any_enabled() {
                sources = OnlineSources::all();
            }
            serve(
                folders,
                sources,
                netease,
                kugou,
                notifications,
                settings_root,
                update_manifest,
            )
        }
        [] => {
            let _ = writeln!(std::io::stdout(), "{USAGE}");
            ExitCode::SUCCESS
        }
        [arg] if arg == "--help" || arg == "-h" => {
            let _ = writeln!(std::io::stdout(), "{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            let _ = writeln!(std::io::stderr(), "{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn enter_safe_mode(settings_root: Option<PathBuf>) -> ExitCode {
    #[cfg(windows)]
    let result = {
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };

        // SAFETY: 在创建恢复窗口前请求每显示器 DPI 感知，确保界面按实际缩放渲染。
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let explicit = settings_root.is_some();
        match settings_root.map_or_else(crate::safe_mode::default_settings_root, Ok) {
            Ok(root) => crate::safe_mode::run_recovery_window(root, explicit),
            Err(error) => Err(error),
        }
    };
    #[cfg(not(windows))]
    let result: std::io::Result<()> = {
        let _ = settings_root;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Windows is required",
        ))
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "Safe mode unavailable: {error}");
            ExitCode::from(3)
        }
    }
}

fn serve(
    folders: Vec<PathBuf>,
    sources: OnlineSources,
    netease: bool,
    kugou: bool,
    notifications: bool,
    settings_root: Option<PathBuf>,
    update_manifest: Option<PathBuf>,
) -> ExitCode {
    #[cfg(windows)]
    let result = {
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };

        // SAFETY: 在创建任何运行时窗口前请求 DPI 感知，使显示器和窗口读数使用实际尺度。
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(16)
            .thread_keep_alive(std::time::Duration::from_secs(5))
            .build()
            .and_then(|runtime| {
                let result = runtime.block_on(crate::pipe::serve(
                    folders,
                    sources,
                    netease,
                    kugou,
                    notifications,
                    settings_root,
                    update_manifest,
                ));
                // 文件系统调用可能仍在阻塞。退出前只等待有限时间。
                runtime.shutdown_timeout(std::time::Duration::from_millis(250));
                result
            })
    };
    #[cfg(not(windows))]
    let result: std::io::Result<()> = {
        let _ = (
            folders,
            sources,
            netease,
            kugou,
            notifications,
            settings_root,
            update_manifest,
        );
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Windows is required",
        ))
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "Runtime unavailable: {error}");
            ExitCode::from(3)
        }
    }
}
