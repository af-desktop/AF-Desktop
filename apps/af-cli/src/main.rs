//! 离线验证和实机请求入口。诊断写 stderr，机器报告写 stdout。

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    af_cli::run_from_args(&args)
}
