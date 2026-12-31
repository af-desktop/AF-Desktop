#[cfg(windows)]
mod ipc;
#[cfg(windows)]
mod pages;
#[cfg(windows)]
mod search;
#[cfg(windows)]
mod skin_bridge;
#[cfg(windows)]
mod text;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod window;

#[cfg(windows)]
pub(crate) fn launch_safe_mode() -> std::io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe()?;
    let mut command = if af_contract::identity::is_unified_executable(&exe) {
        let mut cmd = std::process::Command::new(&exe);
        cmd.args([af_contract::identity::ROLE_RUNTIME_ARG, "--safe-mode"]);
        cmd
    } else {
        let dir = exe.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Settings executable has no parent directory",
            )
        })?;
        let mut cmd = std::process::Command::new(dir.join("af-runtime.exe"));
        cmd.arg("--safe-mode");
        cmd
    };
    command.creation_flags(CREATE_NO_WINDOW).spawn()?;
    Ok(())
}

#[cfg(windows)]
pub fn run_from_args(args: &[std::ffi::OsString]) -> std::process::ExitCode {
    if args.iter().any(|arg| arg == "--safe-mode") {
        if launch_safe_mode().is_err() {
            let _log = af_diagnostics::init(af_diagnostics::Process::Settings);
            af_diagnostics::warning("AF-CRASH-006", "launch_failed");
            return std::process::ExitCode::from(1);
        }
        return std::process::ExitCode::SUCCESS;
    }
    let _log = af_diagnostics::init(af_diagnostics::Process::Settings);
    window::run();
    std::process::ExitCode::SUCCESS
}

#[cfg(not(windows))]
pub fn run_from_args(_args: &[std::ffi::OsString]) -> std::process::ExitCode {
    std::process::ExitCode::from(3)
}
