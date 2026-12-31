//! 媒体 IPC 快照只传输数据，平台对象由常驻进程持有。

#[cfg(windows)]
pub(crate) mod activation;
pub(crate) mod independent;
pub(crate) mod kugou;
pub(crate) mod netease;
#[cfg(windows)]
pub(crate) mod source;
