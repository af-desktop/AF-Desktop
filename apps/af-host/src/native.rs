mod acceptance_export;
mod acceptance_export_desktop_card;
mod acceptance_export_sections;
mod acceptance_export_timer;
mod acceptance_gate;
mod backdrop;
mod bg_sampler;
mod controls;
mod design_lab;
mod desktop_card;
mod desktop_card_shell;
mod desktop_loop;
mod desktop_zorder;
mod diagnostics;
mod export_report;
mod export_wallpaper;
mod gpu_context;
mod host;
mod hover_bar;
mod input;
#[cfg(test)]
mod layout_hit_tests;
mod media;
#[cfg(test)]
mod memory_stability_tests;
mod menu;
mod menu_builders;
mod overlays;
mod power;
mod preferences;
mod preferences_timer;
mod probe;
mod quick_launch;
mod render;
mod taskbar_export;
#[cfg(test)]
mod taskbar_suite_tests;
mod timer_card;
mod timer_chime;
mod tray;
mod visual;
mod win32;

use std::{collections::BTreeMap, time::Duration};

use af_taskbar::Island;
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, ERROR_CLASS_ALREADY_EXISTS, GetLastError},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            Threading::CreateMutexW,
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            Input::KeyboardAndMouse::{
                MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey, VK_F12,
            },
            WindowsAndMessaging::{
                CS_DBLCLKS, IDC_ARROW, LoadCursorW, RegisterClassW, WNDCLASS_STYLES, WNDCLASSW,
            },
        },
    },
    core::{Error, HSTRING, PCWSTR},
};

use crate::{HostExit, HostLaunchOptions, presentation::Rect};
use desktop_loop::desktop_loop;
use host::Host;
use win32::{animations_enabled, geometry, rect_equal, wndproc};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn run_with_options(args: &[String], options: HostLaunchOptions) -> Result<HostExit, String> {
    // SAFETY: 在创建 HWND 前设置 DPI（若清单已声明 PerMonitorV2，API 会返回 ERROR_ACCESS_DENIED，属正常）；
    // 当前线程拥有 STA，退出时先销毁窗口和呈现器。
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| e.to_string())?;
    }
    let result = run_initialized(args, options);
    unsafe {
        CoUninitialize();
    }
    result
}

fn run_initialized(args: &[String], options: HostLaunchOptions) -> Result<HostExit, String> {
    if args == ["--help"] {
        use std::io::Write as _;
        let host = af_contract::identity::PROCESS_HOST;
        let _ = writeln!(
            std::io::stdout(),
            "{host} [--seconds <1..3600>] [--edit] [--demo-motion] [--live-diagnostics] [--live-input] [--live-media]\n{host} --safe-mode\n{host} (--visual-demo | --visual-taskbar | --visual-game | --desktop-card-demo | --design-lab) [--seconds <1..3600>]\n{host} --acceptance-export <directory> [--section all|oob|taskbar|desktop-card|overlays|spectrum|lyrics|timer] [--verify]\n{host} --desktop-card-export <directory>\n{host} --design-lab-export <directory>\n{host} --taskbar-export <directory>\n{host} --overlay-export <directory>\n{host} --visual-export <directory> [--variant a|b|c|r]\n{host} --visual-example <name> [--seconds <1..3600> | --export <directory>] [--shader <file>]\n{host} --visual-profile <idle|drag|spectrum>\n--live-media connects to the AF runtime and shows the selected player. Ctrl+Shift+F12: quit. Edit mode is entered from the taskbar/tray context menu (Esc cancels/exits).\nShift-drag a component in edit mode: detach."
        );
        return Ok(HostExit::Normal);
    }
    if args.iter().any(|arg| arg == "--safe-mode") {
        use std::os::windows::process::CommandExt as _;
        let runtime = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("af-runtime.exe");
        std::process::Command::new(runtime)
            .arg("--safe-mode")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("failed to launch af-runtime.exe --safe-mode: {e}"))?;
        return Ok(HostExit::Normal);
    }
    if let [flag, case] = args
        && flag == "--visual-profile"
    {
        return visual::profile::run(case).map(|()| HostExit::Normal);
    }
    if let Some((flag, example_args)) = args.split_first()
        && flag == "--visual-example"
    {
        return visual::examples::run(example_args).map(|()| HostExit::Normal);
    }
    if let Some((flag, export_args)) = args.split_first()
        && flag == "--acceptance-export"
    {
        let (directory, section, verify) = acceptance_export::parse_export_args(export_args)?;
        return acceptance_export::export(std::path::Path::new(directory), section, verify)
            .map(|()| HostExit::Normal);
    }
    if let Some((flag, export_args)) = args.split_first()
        && flag == "--desktop-card-export"
    {
        let directory = desktop_card::parse_export_args(export_args)?;
        return desktop_card::export(std::path::Path::new(directory)).map(|()| HostExit::Normal);
    }
    if let Some((flag, export_args)) = args.split_first()
        && flag == "--design-lab-export"
    {
        let directory = design_lab::parse_export_args(export_args)?;
        return design_lab::export(std::path::Path::new(directory)).map(|()| HostExit::Normal);
    }
    if let Some((flag, export_args)) = args.split_first()
        && flag == "--taskbar-export"
    {
        let directory = taskbar_export::parse_export_args(export_args)?;
        return taskbar_export::export(std::path::Path::new(directory)).map(|()| HostExit::Normal);
    }
    if let Some((flag, export_args)) = args.split_first()
        && flag == "--overlay-export"
    {
        let directory = overlays::export::parse_export_args(export_args)?;
        return overlays::export::export(std::path::Path::new(directory))
            .map(|()| HostExit::Normal);
    }
    if let Some((flag, export_args)) = args.split_first()
        && flag == "--visual-export"
    {
        let (directory, variant) = visual::parse_export_args(export_args)?;
        return visual::export(std::path::Path::new(directory), variant).map(|()| HostExit::Normal);
    }
    let is_double_click_default = args.is_empty();
    let mut duration = None;
    let mut visual_demo = None;
    let mut edit_mode = !is_double_click_default;
    let mut demo_motion = false;
    let mut live_diagnostics = false;
    let mut live_input = false;
    let mut live_media = is_double_click_default;
    let mut explicit_edit = false;
    let mut n = 0;
    while n < args.len() {
        match args[n].as_str() {
            "--visual-demo"
            | "--visual-taskbar"
            | "--visual-game"
            | "--desktop-card-demo"
            | "--design-lab"
                if visual_demo.is_none() =>
            {
                visual_demo = Some(args[n].as_str());
            }
            "--edit" => {
                edit_mode = true;
                explicit_edit = true;
            }
            "--demo-motion" => demo_motion = true,
            "--live-diagnostics" => live_diagnostics = true,
            "--live-input" => {
                live_input = true;
                edit_mode = false;
            }
            "--live-media" => live_media = true,
            "--seconds" if n + 1 < args.len() => {
                n += 1;
                duration = Some(
                    args[n]
                        .parse::<u64>()
                        .ok()
                        .filter(|n| (1..=3600).contains(n))
                        .ok_or("Usage: --seconds must be 1..3600")?,
                );
            }
            _ => {
                return Err(format!(
                    "Usage: {} --help",
                    af_contract::identity::PROCESS_HOST
                ));
            }
        }
        n += 1;
    }
    if let Some(demo) = visual_demo {
        if explicit_edit || demo_motion || live_diagnostics || live_input || live_media {
            return Err("Usage: visual prototypes accept only --seconds".into());
        }
        let duration = duration.map(Duration::from_secs);
        return match demo {
            "--visual-game" => visual::game::run(duration),
            "--desktop-card-demo" => desktop_card::run_demo(duration),
            "--design-lab" => design_lab::run(duration),
            _ => visual::run(demo == "--visual-taskbar", duration),
        }
        .map(|()| HostExit::Normal);
    }
    if live_media && (explicit_edit || demo_motion || live_input) {
        return Err(
            "Usage: --live-media cannot be combined with --edit, --demo-motion or --live-input"
                .into(),
        );
    }
    let settings_path = if live_media {
        edit_mode = false;
        None
    } else {
        Some(
            std::path::PathBuf::from(
                std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA unavailable")?,
            )
            .join(af_contract::identity::DATA_DIR_NAME)
            .join("p1-layout.json"),
        )
    };
    let mut preferences: BTreeMap<String, Vec<Island>> =
        match settings_path.as_ref().map(std::fs::read) {
            Some(Ok(bytes)) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("invalid P1 preferences: {e}"))?,
            None => BTreeMap::new(),
            Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Some(Err(e)) => return Err(e.to_string()),
        };
    // SAFETY: 组合根在本线程创建、使用及销毁全部窗口和热键。
    let result = unsafe {
        let mutex = if options.acquire_mutex {
            let mutex_name = HSTRING::from(af_contract::identity::MUTEX_HOST);
            let mutex = CreateMutexW(None, false, &mutex_name).map_err(|e| e.to_string())?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(mutex);
                if is_double_click_default {
                    af_diagnostics::event_info("AF-HOST-001", "launch", "already_running");
                    return Ok(HostExit::Normal);
                }
                return Err(format!(
                    "{} host already running",
                    af_contract::identity::PRODUCT_NAME
                ));
            }
            Some(mutex)
        } else {
            None
        };
        if is_double_click_default && !options.embedded_runtime {
            ensure_runtime_running();
        }
        let result = (|| {
            let class_name = HSTRING::from(af_contract::identity::WIN32_CLASS_TASKBAR_HOST);
            let class = WNDCLASSW {
                style: if live_media {
                    CS_DBLCLKS
                } else {
                    WNDCLASS_STYLES(0)
                },
                lpfnWndProc: Some(wndproc),
                hInstance: GetModuleHandleW(None).map_err(|e| e.to_string())?.into(),
                lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                hCursor: LoadCursorW(None, IDC_ARROW).map_err(|e| e.to_string())?,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                let err = Error::from_thread();
                if err.code() != ERROR_CLASS_ALREADY_EXISTS.into() {
                    return Err(err.to_string());
                }
            }
            RegisterHotKey(
                None,
                1,
                MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                VK_F12.0 as u32,
            )
            .map_err(|e| e.to_string())?;
            let result = desktop_loop(
                duration,
                &mut edit_mode,
                &mut preferences,
                demo_motion,
                live_diagnostics,
                live_input,
                live_media,
                options.external_stop,
            );
            let _ = UnregisterHotKey(None, 1);
            result
        })();
        if let Some(mutex) = mutex {
            let _ = CloseHandle(mutex);
        }
        result
    };
    // 窗口已释放，文件写入不进入输入线程的消息循环；失败保留原有效文件。
    if result.is_ok()
        && !preferences.is_empty()
        && let Some(settings_path) = settings_path
    {
        let parent = settings_path
            .parent()
            .ok_or_else(|| "settings path has no parent directory".to_owned())?;
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let temp = settings_path.with_extension("tmp");
        let data = serde_json::to_vec_pretty(&preferences).map_err(|e| e.to_string())?;
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&temp).map_err(|e| e.to_string())?;
            file.write_all(&data)
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
        }
        unsafe {
            windows::Win32::Storage::FileSystem::MoveFileExW(
                &HSTRING::from(temp.as_os_str()),
                &HSTRING::from(settings_path.as_os_str()),
                windows::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING
                    | windows::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    if matches!(result, Ok(HostExit::Restart)) && !options.embedded_runtime {
        respawn_standalone_host();
    }
    result
}

fn respawn_standalone_host() {
    let Ok(exe) = std::env::current_exe() else {
        af_diagnostics::warning("AF-HOST-001", "restart_spawn_failed");
        return;
    };
    if af_contract::identity::is_unified_executable(&exe) {
        return;
    }
    if std::process::Command::new(&exe)
        .arg("--live-media")
        .spawn()
        .is_err()
    {
        af_diagnostics::warning("AF-HOST-001", "restart_spawn_failed");
    }
}

fn ensure_runtime_running() {
    if matches!(
        af_client::query(af_contract::Command::Status),
        Ok(Ok(af_contract::Reply::Status { .. }))
    ) {
        af_diagnostics::event_info("AF-HOST-001", "runtime_probe", "already_running");
        return;
    }
    let Some(runtime_path) = std::env::current_exe()
        .ok()
        .map(|path| path.with_file_name("af-runtime.exe"))
    else {
        af_diagnostics::warning("AF-HOST-001", "runtime_spawn_failed");
        return;
    };
    if !runtime_path.is_file() {
        af_diagnostics::warning("AF-HOST-001", "runtime_spawn_failed");
        return;
    }
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};
    match Command::new(&runtime_path)
        .arg("serve")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_) => af_diagnostics::event_info("AF-HOST-001", "runtime_launch", "spawned"),
        Err(_) => af_diagnostics::warning("AF-HOST-001", "runtime_spawn_failed"),
    }
}
