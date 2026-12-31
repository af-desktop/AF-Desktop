//! Core Audio 的本地诊断快照。

#[cfg(windows)]
mod bluetooth;
#[cfg(windows)]
pub(crate) mod core;
#[cfg(windows)]
pub(crate) mod service;
#[cfg(windows)]
pub(crate) mod spectrum_stream;
