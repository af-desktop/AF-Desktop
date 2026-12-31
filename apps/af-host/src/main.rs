//! P1 合成数据宿主；业务后端不在此入口装配。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match af_host::run_from_args(&args, af_host::HostLaunchOptions::standalone()) {
        Ok(_) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            use std::io::Write as _;
            let _ = writeln!(std::io::stderr(), "{error}");
            std::process::ExitCode::from(if error.starts_with("Usage:") { 2 } else { 3 })
        }
    }
}
