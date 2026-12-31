//! 常驻进程的服务与 Windows 适配。

pub(crate) mod audio;
mod cli;
#[cfg(windows)]
pub(crate) mod companion;

pub use cli::run_from_args;
pub mod diagnostics;
mod http;
pub mod input;
#[cfg(windows)]
mod kugou;
#[cfg(windows)]
mod lifecycle;
pub mod lyrics;
pub(crate) mod media;
#[cfg(windows)]
mod media_worker;
pub mod metrics;
#[cfg(windows)]
mod netease;
pub mod notifications;
#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
mod process_info;
#[cfg(windows)]
mod process_reader;
pub mod safe_mode;
pub mod settings;
#[cfg(windows)]
mod shell;
#[cfg(windows)]
mod smtc;
#[cfg(windows)]
pub mod smtc_protocol;
#[cfg(windows)]
pub mod smtc_worker;
#[cfg(windows)]
mod startup;
pub(crate) mod taskbar;
pub mod timer;
pub mod update;
#[cfg(windows)]
mod winrt;
