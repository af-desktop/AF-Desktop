//! AF 进程日志的安装、记录与退出。

mod bundle;
mod clock;
mod layer;
pub mod safe_mode;
mod writer;

use std::path::PathBuf;
use std::sync::OnceLock;

use tracing_subscriber::filter::Targets;
use tracing_subscriber::prelude::*;

pub use bundle::{Export, export, export_from, export_local};
pub use layer::Fields;
pub use writer::{Log, LogStatus};

pub const BUILD_VERSION: &str = match option_env!("AF_BUILD_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Process {
    Runtime,
    Host,
    Settings,
    Cli,
}

impl Process {
    const ALL: [Self; 4] = [Self::Runtime, Self::Host, Self::Settings, Self::Cli];

    const fn filename(self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::Host => af_contract::identity::LOG_NAME_HOST,
            Self::Settings => "settings",
            Self::Cli => "cli",
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Runtime => af_contract::identity::PROCESS_RUNTIME,
            Self::Host => af_contract::identity::PROCESS_HOST,
            Self::Settings => af_contract::identity::PROCESS_SETTINGS,
            Self::Cli => af_contract::identity::PROCESS_CLI,
        }
    }
}

pub fn directory() -> Option<PathBuf> {
    std::env::var_os(af_contract::identity::ENV_LOG_DIR)
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|path| {
                PathBuf::from(path)
                    .join(af_contract::identity::DATA_DIR_NAME)
                    .join(af_contract::identity::LOGS_SUBDIR)
            })
        })
}

#[cfg(windows)]
pub fn open_directory(path: &std::path::Path) -> std::io::Result<()> {
    let windows = std::env::var_os("WINDIR")
        .ok_or_else(|| std::io::Error::other("Windows directory unavailable"))?;
    std::process::Command::new(PathBuf::from(windows).join("explorer.exe"))
        .arg(path)
        .spawn()?;
    Ok(())
}

pub fn init(process: Process) -> Option<Log> {
    let log = Log::for_process(directory()?, process);
    log.install();
    log.record("AF-APP-001", "started");
    Some(log)
}

pub fn warning(event: &'static str, result: &'static str) {
    tracing::warn!(event, result, error_code = event);
}

pub fn event_info(event: &str, command: &str, result: &str) {
    tracing::info!(event, command, result);
}

pub fn event_info_ms(event: &str, command: &str, result: &str, duration_ms: u64) {
    tracing::info!(event, command, result, duration_ms);
}

pub fn event_warn(event: &str, command: &str, result: &str, error_code: Option<&str>) {
    if let Some(error_code) = error_code {
        tracing::warn!(event, command, result, error_code);
    } else {
        tracing::warn!(event, command, result);
    }
}

pub fn event_warn_ms(event: &str, command: &str, result: &str, duration_ms: u64) {
    tracing::warn!(event, command, result, duration_ms);
}

impl Log {
    pub fn install(&self) {
        let filter = std::env::var("RUST_LOG")
            .ok()
            .and_then(|value| value.parse::<Targets>().ok())
            .unwrap_or_else(|| "info".parse().unwrap());
        let recorder = self.recorder();
        let subscriber = tracing_subscriber::registry().with(recorder.clone().with_filter(filter));
        if tracing::subscriber::set_global_default(subscriber).is_err() {
            return;
        }
        std::panic::set_hook(Box::new(move |info| recorder.panic(info)));
    }
}

pub fn os_build() -> &'static str {
    static BUILD: OnceLock<String> = OnceLock::new();
    BUILD.get_or_init(|| {
        #[cfg(windows)]
        {
            use windows::{
                Wdk::System::SystemServices::RtlGetVersion,
                Win32::System::SystemInformation::OSVERSIONINFOW,
            };
            let mut os = OSVERSIONINFOW {
                dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
                ..Default::default()
            };
            // SAFETY: 结构体大小和目标缓冲区均符合 API 要求。
            if unsafe { RtlGetVersion(&mut os) }.0 >= 0 {
                return format!(
                    "{}.{}.{}",
                    os.dwMajorVersion, os.dwMinorVersion, os.dwBuildNumber
                );
            }
        }
        std::env::consts::OS.to_owned()
    })
}
