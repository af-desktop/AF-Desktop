//! 取词诊断只返回时间轴摘要，避免歌词正文超出管道帧预算。

#[cfg(windows)]
mod apple_music;
#[cfg(windows)]
mod coordinator;
#[cfg(windows)]
mod http;
#[cfg(windows)]
pub(crate) use self::http::SourceTester;
#[cfg(windows)]
mod kugou;
#[cfg(windows)]
mod lrclib;
#[cfg(windows)]
mod netease;
#[cfg(windows)]
mod qqmusic;
#[cfg(windows)]
pub(crate) mod service;
#[cfg(windows)]
mod soda;

/// 常驻进程组合根启用的在线取词来源。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OnlineSources {
    pub lrclib: bool,
    pub netease: bool,
    pub netease_search: bool,
    pub qqmusic: bool,
    pub kugou: bool,
    pub soda: bool,
}

impl OnlineSources {
    /// 启用全部内置在线取词提供器，具体启用与排序再由 `settings.lyrics.sources` 控制。
    pub const fn all() -> Self {
        Self {
            lrclib: true,
            netease: true,
            netease_search: true,
            qqmusic: true,
            kugou: true,
            soda: true,
        }
    }

    pub const fn any_enabled(self) -> bool {
        self.lrclib
            || self.netease
            || self.netease_search
            || self.qqmusic
            || self.kugou
            || self.soda
    }
}
