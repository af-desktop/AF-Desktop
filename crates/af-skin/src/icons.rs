//! 跨宿主与设置中心的统一语义图标与多套可切换 SVG 图标包注册表。
//!
//! 所有内置 SVG 统一采用 `24x24` viewBox 与纯白 `#FFFFFF` 前景，
//! 渲染端（`af-render` / GPUI）按 `af-skin` 语义颜色 Token 动态染色。

use std::{borrow::Cow, fs, path::Path};

use serde::{Deserialize, Serialize};

const MAX_CUSTOM_SVG_BYTES: usize = 64 * 1024;

/// 内置可切换图标风格包标识。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconPackId {
    /// Windows 11 Fluent 线性风格（圆润描边，默认原生风）。
    #[default]
    FluentRegular,
    /// Windows 11 Fluent 实心风格（饱满高辨识，适合小尺寸任务栏与高对比度）。
    FluentFilled,
    /// Lucide 极简几何细线风格（与设置中心 `gpui-kit` 同源）。
    Lucide,
}

impl IconPackId {
    pub const ALL: [Self; 3] = [Self::FluentRegular, Self::FluentFilled, Self::Lucide];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FluentRegular => "fluent_regular",
            Self::FluentFilled => "fluent_filled",
            Self::Lucide => "lucide",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::FluentRegular => "Fluent 线性",
            Self::FluentFilled => "Fluent 实心",
            Self::Lucide => "Lucide 极简",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::FluentRegular => Self::FluentFilled,
            Self::FluentFilled => Self::Lucide,
            Self::Lucide => Self::FluentRegular,
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        let trimmed = id.trim();
        if trimmed.eq_ignore_ascii_case("fluent_regular") || trimmed.eq_ignore_ascii_case("fluent")
        {
            Some(Self::FluentRegular)
        } else if trimmed.eq_ignore_ascii_case("fluent_filled") {
            Some(Self::FluentFilled)
        } else if trimmed.eq_ignore_ascii_case("lucide") {
            Some(Self::Lucide)
        } else {
            None
        }
    }
}

/// 全局唯一语义图标标识（组件层仅引用语义 ID，不绑定具体 SVG 路径）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconId {
    Play,
    Pause,
    Previous,
    Next,
    Lyrics,
    Repeat,
    VolumeHigh,
    VolumeMute,
    Timer,
    Palette,
    Layers,
    Close,
    OutputDevice,
    InputDevice,
    AppVolume,
    Queue,
    FullPanel,
    QuickLaunch,
    Refresh,
    Settings,
    OpenExternal,
    ChevronDown,
    ChevronUp,
    MusicNote,
    Pin,
}

impl IconId {
    pub const ALL: [Self; 25] = [
        Self::Play,
        Self::Pause,
        Self::Previous,
        Self::Next,
        Self::Lyrics,
        Self::Repeat,
        Self::VolumeHigh,
        Self::VolumeMute,
        Self::Timer,
        Self::Palette,
        Self::Layers,
        Self::Close,
        Self::OutputDevice,
        Self::InputDevice,
        Self::AppVolume,
        Self::Queue,
        Self::FullPanel,
        Self::QuickLaunch,
        Self::Refresh,
        Self::Settings,
        Self::OpenExternal,
        Self::ChevronDown,
        Self::ChevronUp,
        Self::MusicNote,
        Self::Pin,
    ];

    /// 稳定语义文件名（外部皮肤包覆写时读取 `<dir>/<as_str>.svg`）。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Previous => "previous",
            Self::Next => "next",
            Self::Lyrics => "lyrics",
            Self::Repeat => "repeat",
            Self::VolumeHigh => "volume_high",
            Self::VolumeMute => "volume_mute",
            Self::Timer => "timer",
            Self::Palette => "palette",
            Self::Layers => "layers",
            Self::Close => "close",
            Self::OutputDevice => "output_device",
            Self::InputDevice => "input_device",
            Self::AppVolume => "app_volume",
            Self::Queue => "queue",
            Self::FullPanel => "full_panel",
            Self::QuickLaunch => "quick_launch",
            Self::Refresh => "refresh",
            Self::Settings => "settings",
            Self::OpenExternal => "open_external",
            Self::ChevronDown => "chevron_down",
            Self::ChevronUp => "chevron_up",
            Self::MusicNote => "music_note",
            Self::Pin => "pin",
        }
    }

    /// 简短中文标签（用于设计规范实验室与调试视图展示）。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Play => "播放",
            Self::Pause => "暂停",
            Self::Previous => "上一曲",
            Self::Next => "下一曲",
            Self::Lyrics => "歌词",
            Self::Repeat => "循环",
            Self::VolumeHigh => "音量",
            Self::VolumeMute => "静音",
            Self::Timer => "计时器",
            Self::Palette => "调色板",
            Self::Layers => "图层",
            Self::Close => "关闭",
            Self::OutputDevice => "输出",
            Self::InputDevice => "输入",
            Self::AppVolume => "混音",
            Self::Queue => "队列",
            Self::FullPanel => "面板",
            Self::QuickLaunch => "快启",
            Self::Refresh => "刷新",
            Self::Settings => "设置",
            Self::OpenExternal => "打开",
            Self::ChevronDown => "展开",
            Self::ChevronUp => "收起",
            Self::MusicNote => "音符",
            Self::Pin => "置顶",
        }
    }
}

/// 按「外部皮肤目录覆盖 -> 当前选中内置风格包」解析图标 SVG 源码。
pub fn resolve_icon_svg(
    pack: IconPackId,
    id: IconId,
    custom_dir: Option<&Path>,
) -> Cow<'static, str> {
    if let Some(dir) = custom_dir {
        let path = dir.join(format!("{}.svg", id.as_str()));
        if let Ok(meta) = fs::metadata(&path)
            && meta.is_file()
            && meta.len() as usize <= MAX_CUSTOM_SVG_BYTES
            && let Ok(text) = fs::read_to_string(&path)
            && text.contains("<svg")
        {
            return Cow::Owned(text);
        }
    }
    Cow::Borrowed(builtin_icon_svg(pack, id))
}

/// 获取指定内置风格包的标准化单色 SVG（`24x24` viewBox，纯白前景）。
pub const fn builtin_icon_svg(pack: IconPackId, id: IconId) -> &'static str {
    match pack {
        IconPackId::FluentRegular => fluent_regular(id),
        IconPackId::FluentFilled => fluent_filled(id),
        IconPackId::Lucide => lucide(id),
    }
}

const fn fluent_regular(id: IconId) -> &'static str {
    match id {
        IconId::Play => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M7.25 5.45C7.25 4.42 8.35 3.77 9.25 4.29L19.05 10.74C19.95 11.26 19.95 12.74 19.05 13.26L9.25 19.71C8.35 20.23 7.25 19.58 7.25 18.55V5.45Z"/></svg>"##
        }
        IconId::Pause => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="4.5" width="4" height="15" rx="1.6"/><rect x="14" y="4.5" width="4" height="15" rx="1.6"/></svg>"##
        }
        IconId::Previous => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 5V19"/><path d="M18.5 5.9C18.5 4.92 17.42 4.31 16.58 4.84L9.75 10.89C8.98 11.42 8.98 12.58 9.75 13.11L16.58 19.16C17.42 19.69 18.5 19.08 18.5 18.1V5.9Z"/></svg>"##
        }
        IconId::Next => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M18.5 5V19"/><path d="M5.5 5.9C5.5 4.92 6.58 4.31 7.42 4.84L14.25 10.89C15.02 11.42 15.02 12.58 14.25 13.11L7.42 19.16C6.58 19.69 5.5 19.08 5.5 18.1V5.9Z"/></svg>"##
        }
        IconId::Lyrics => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6H20"/><path d="M4 11.5H13.5"/><path d="M4 17H10.5"/><circle cx="15.8" cy="17.2" r="2.2"/><path d="M18 17.2V10.5L20.5 11.4"/></svg>"##
        }
        IconId::Repeat => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M17 3.5L20 6.5L17 9.5"/><path d="M4.5 11.5V9.5C4.5 7.84 5.84 6.5 7.5 6.5H20"/><path d="M7 20.5L4 17.5L7 14.5"/><path d="M19.5 12.5V14.5C19.5 16.16 18.16 17.5 16.5 17.5H4"/></svg>"##
        }
        IconId::VolumeHigh => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5.8L6.6 9.2H4.2C3.54 9.2 3 9.74 3 10.4V13.6C3 14.26 3.54 14.8 4.2 14.8H6.6L11 18.2C11.72 18.74 12.6 18.22 12.6 17.3V6.7C12.6 5.78 11.72 5.26 11 5.8Z"/><path d="M15.7 9.2a4.2 4.2 0 0 1 0 5.6"/><path d="M18.6 6.7a7.8 7.8 0 0 1 0 10.6"/></svg>"##
        }
        IconId::VolumeMute => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5.8L6.6 9.2H4.2C3.54 9.2 3 9.74 3 10.4V13.6C3 14.26 3.54 14.8 4.2 14.8H6.6L11 18.2C11.72 18.74 12.6 18.22 12.6 17.3V6.7C12.6 5.78 11.72 5.26 11 5.8Z"/><path d="M16.2 9.5L20.8 14.5"/><path d="M20.8 9.5L16.2 14.5"/></svg>"##
        }
        IconId::Timer => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M9.5 3H14.5"/><path d="M18.1 7.2L19.6 5.7"/><circle cx="12" cy="13.5" r="7.5"/><path d="M12 13.5L15.1 10.4"/></svg>"##
        }
        IconId::Palette => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4C7.58 4 4 7.58 4 12C4 16.42 7.58 20 12 20C13.3 20 14.2 19.1 14.2 18.0C14.2 17.4 13.9 16.9 13.6 16.5C13.2 16.0 13.5 15.3 14.2 15.3H16.0C18.21 15.3 20 13.51 20 11.3C20 7.22 16.42 4 12 4Z"/><circle cx="8.2" cy="11.2" r="1" fill="#FFFFFF" stroke="none"/><circle cx="11.2" cy="8.2" r="1" fill="#FFFFFF" stroke="none"/><circle cx="15.4" cy="9.4" r="1" fill="#FFFFFF" stroke="none"/></svg>"##
        }
        IconId::Layers => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4L3.8 8.4L12 12.8L20.2 8.4L12 4Z"/><path d="M3.8 12.6L12 17L20.2 12.6"/><path d="M3.8 16.4L12 20.4L20.2 16.4"/></svg>"##
        }
        IconId::Close => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round"><path d="M6.5 6.5L17.5 17.5"/><path d="M17.5 6.5L6.5 17.5"/></svg>"##
        }
        IconId::OutputDevice => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 14V11.5C4.5 7.36 7.86 4 12 4C16.14 4 19.5 7.36 19.5 11.5V14"/><rect x="3.5" y="13.5" width="4" height="6.5" rx="2"/><rect x="16.5" y="13.5" width="4" height="6.5" rx="2"/></svg>"##
        }
        IconId::InputDevice => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="3.5" width="6" height="10.5" rx="3"/><path d="M5.5 11.5C5.5 15.09 8.41 18 12 18C15.59 18 18.5 15.09 18.5 11.5"/><path d="M12 18V21"/><path d="M8.8 21H15.2"/></svg>"##
        }
        IconId::AppVolume => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M6 4.5V7.5"/><path d="M6 12.1V19.5"/><circle cx="6" cy="9.8" r="2.2"/><path d="M12 4.5V12.2"/><path d="M12 16.8V19.5"/><circle cx="12" cy="14.5" r="2.2"/><path d="M18 4.5V8.7"/><path d="M18 13.3V19.5"/><circle cx="18" cy="11" r="2.2"/></svg>"##
        }
        IconId::Queue => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6.5H19"/><path d="M4 11.5H15"/><path d="M4 16.5H11"/><path d="M15.5 14.5L20 17L15.5 19.5V14.5Z"/></svg>"##
        }
        IconId::FullPanel => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="5" width="16" height="14" rx="2.5"/><path d="M9 12.8L12 9.8L15 12.8"/></svg>"##
        }
        IconId::QuickLaunch => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M9.4 17.4V6.6C9.4 5.95 9.86 5.38 10.5 5.23L18.1 3.45C18.88 3.27 19.6 3.86 19.6 4.66V15.3"/><path d="M9.4 9.5L19.6 7.1"/><ellipse cx="6.85" cy="17.85" rx="2.55" ry="1.95" transform="rotate(-14 6.85 17.85)"/><ellipse cx="17.05" cy="15.75" rx="2.55" ry="1.95" transform="rotate(-14 17.05 15.75)"/></svg>"##
        }
        IconId::Refresh => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M20 11A8 8 0 1 0 18.2 16.5"/><path d="M20 4.5V11H13.5"/></svg>"##
        }
        IconId::Settings => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3.1"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.01a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.01a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"##
        }
        IconId::OpenExternal => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 4H20V10"/><path d="M20 4L11 13"/><path d="M18 13.5V18A2 2 0 0 1 16 20H6A2 2 0 0 1 4 18V8A2 2 0 0 1 6 6H10.5"/></svg>"##
        }
        IconId::ChevronDown => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 9.2L12 14.8L17.5 9.2"/></svg>"##
        }
        IconId::ChevronUp => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 14.8L12 9.2L17.5 14.8"/></svg>"##
        }
        IconId::MusicNote => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="8.6" cy="17.2" r="3.2"/><path d="M11.8 17.2V5.1A0.9 0.9 0 0 1 13.0 4.25L18.0 6.0A0.9 0.9 0 0 1 18.6 6.85V8.95A0.9 0.9 0 0 1 17.4 9.8L11.8 7.84"/></svg>"##
        }
        IconId::Pin => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/></svg>"##
        }
    }
}

const fn fluent_filled(id: IconId) -> &'static str {
    match id {
        IconId::Play => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path d="M7.0 5.3C7.0 4.2 8.2 3.5 9.2 4.1L19.0 10.4C19.9 11.0 19.9 13.0 19.0 13.6L9.2 19.9C8.2 20.5 7.0 19.8 7.0 18.7V5.3Z"/></svg>"##
        }
        IconId::Pause => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><rect x="5.8" y="4.5" width="4.4" height="15" rx="1.6"/><rect x="13.8" y="4.5" width="4.4" height="15" rx="1.6"/></svg>"##
        }
        IconId::Previous => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><rect x="4.8" y="4.8" width="2.4" height="14.4" rx="1.2"/><path d="M19.0 5.7C19.0 4.6 17.7 4.0 16.8 4.7L9.3 10.6C8.4 11.3 8.4 12.7 9.3 13.4L16.8 19.3C17.7 20.0 19.0 19.4 19.0 18.3V5.7Z"/></svg>"##
        }
        IconId::Next => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><rect x="16.8" y="4.8" width="2.4" height="14.4" rx="1.2"/><path d="M5.0 5.7C5.0 4.6 6.3 4.0 7.2 4.7L14.7 10.6C15.6 11.3 15.6 12.7 14.7 13.4L7.2 19.3C6.3 20.0 5.0 19.4 5.0 18.3V5.7Z"/></svg>"##
        }
        IconId::Lyrics => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><rect x="4" y="5" width="16" height="2.2" rx="1.1"/><rect x="4" y="10.4" width="10" height="2.2" rx="1.1"/><rect x="4" y="15.8" width="7" height="2.2" rx="1.1"/><circle cx="15.6" cy="17.2" r="2.6"/><path d="M17.1 10.2C17.1 9.6 17.7 9.2 18.3 9.4L20.5 10.2C20.9 10.4 21.2 10.8 21.2 11.2V12.4C21.2 12.9 20.7 13.3 20.2 13.1L18.7 12.5V17.2H17.1V10.2Z"/></svg>"##
        }
        IconId::Repeat => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M17 3.5L20.2 6.7L17 9.9"/><path d="M4.5 11.5V9.5C4.5 7.9 5.8 6.7 7.4 6.7H20"/><path d="M7 20.5L3.8 17.3L7 14.1"/><path d="M19.5 12.5V14.5C19.5 16.1 18.2 17.3 16.6 17.3H4"/></svg>"##
        }
        IconId::VolumeHigh => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path d="M10.9 5.1L6.3 8.8H4.1C3.2 8.8 2.5 9.5 2.5 10.4V13.6C2.5 14.5 3.2 15.2 4.1 15.2H6.3L10.9 18.9C11.9 19.6 13.2 18.9 13.2 17.7V6.3C13.2 5.1 11.9 4.4 10.9 5.1Z"/><path d="M15.8 9.1a4.4 4.4 0 0 1 0 5.8" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round"/><path d="M18.8 6.6a8.0 8.0 0 0 1 0 10.8" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round"/></svg>"##
        }
        IconId::VolumeMute => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path d="M10.9 5.1L6.3 8.8H4.1C3.2 8.8 2.5 9.5 2.5 10.4V13.6C2.5 14.5 3.2 15.2 4.1 15.2H6.3L10.9 18.9C11.9 19.6 13.2 18.9 13.2 17.7V6.3C13.2 5.1 11.9 4.4 10.9 5.1Z"/><path d="M16.2 9.4L20.8 14.6M20.8 9.4L16.2 14.6" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round"/></svg>"##
        }
        IconId::Timer => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><rect x="9" y="2.2" width="6" height="2.2" rx="1.1"/><path fill-rule="evenodd" d="M12 5.8C7.6 5.8 4 9.4 4 13.8C4 18.2 7.6 21.8 12 21.8C16.4 21.8 20 18.2 20 13.8C20 9.4 16.4 5.8 12 5.8ZM15.7 11.2L12.7 14.2C12.3 14.6 11.7 14.6 11.3 14.2C10.9 13.8 10.9 13.2 11.3 12.8L14.3 9.8C14.7 9.4 15.3 9.4 15.7 9.8C16.1 10.2 16.1 10.8 15.7 11.2Z"/></svg>"##
        }
        IconId::Palette => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path fill-rule="evenodd" d="M12 4C7.6 4 4 7.6 4 12C4 16.4 7.6 20 12 20C13.3 20 14.3 19.0 14.3 17.8C14.3 17.2 14.0 16.7 13.7 16.3C13.3 15.8 13.6 15.2 14.2 15.2H16.0C18.2 15.2 20 13.4 20 11.2C20 7.1 16.4 4 12 4ZM8.1 11.8C7.5 11.8 7.0 11.3 7.0 10.7C7.0 10.1 7.5 9.6 8.1 9.6C8.7 9.6 9.2 10.1 9.2 10.7C9.2 11.3 8.7 11.8 8.1 11.8ZM11.3 8.7C10.7 8.7 10.2 8.2 10.2 7.6C10.2 7.0 10.7 6.5 11.3 6.5C11.9 6.5 12.4 7.0 12.4 7.6C12.4 8.2 11.9 8.7 11.3 8.7ZM15.4 9.9C14.8 9.9 14.3 9.4 14.3 8.8C14.3 8.2 14.8 7.7 15.4 7.7C16.0 7.7 16.5 8.2 16.5 8.8C16.5 9.4 16.0 9.9 15.4 9.9Z"/></svg>"##
        }
        IconId::Layers => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path d="M12 3.5L3.2 8.2L12 12.9L20.8 8.2L12 3.5Z"/><path d="M3.8 12.8L12 17.2L20.2 12.8" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/><path d="M3.8 16.6L12 20.8L20.2 16.6" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##
        }
        IconId::Close => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.4" stroke-linecap="round"><path d="M6.2 6.2L17.8 17.8"/><path d="M17.8 6.2L6.2 17.8"/></svg>"##
        }
        IconId::OutputDevice => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path d="M4.5 13.5V11.5C4.5 7.4 7.9 4 12 4C16.1 4 19.5 7.4 19.5 11.5V13.5" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round"/><rect x="3.2" y="12.8" width="4.8" height="7.5" rx="2.4"/><rect x="16" y="12.8" width="4.8" height="7.5" rx="2.4"/></svg>"##
        }
        IconId::InputDevice => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><rect x="8.5" y="3" width="7" height="11" rx="3.5"/><path d="M5.2 11.5C5.2 15.2 8.2 18.2 12 18.2C15.8 18.2 18.8 15.2 18.8 11.5" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round"/><path d="M12 18.2V21M8.5 21H15.5" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round"/></svg>"##
        }
        IconId::AppVolume => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path d="M6 4.2V19.8M12 4.2V19.8M18 4.2V19.8" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round"/><circle cx="6" cy="9.5" r="2.6"/><circle cx="12" cy="14.5" r="2.6"/><circle cx="18" cy="10.8" r="2.6"/></svg>"##
        }
        IconId::Queue => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><rect x="3.8" y="5.4" width="15.4" height="2.4" rx="1.2"/><rect x="3.8" y="10.4" width="11.4" height="2.4" rx="1.2"/><rect x="3.8" y="15.4" width="7.4" height="2.4" rx="1.2"/><path d="M15.0 14.3C15.0 13.7 15.7 13.3 16.2 13.6L20.3 16.2C20.8 16.5 20.8 17.3 20.3 17.6L16.2 20.2C15.7 20.5 15.0 20.1 15.0 19.5V14.3Z"/></svg>"##
        }
        IconId::FullPanel => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path fill-rule="evenodd" d="M6.5 4.8H17.5C19.0 4.8 20.2 6.0 20.2 7.5V16.5C20.2 18.0 19.0 19.2 17.5 19.2H6.5C5.0 19.2 3.8 18.0 3.8 16.5V7.5C3.8 6.0 5.0 4.8 6.5 4.8ZM12 9.0L8.0 13.0C7.6 13.4 7.6 14.1 8.0 14.5C8.4 14.9 9.1 14.9 9.5 14.5L12 12.0L14.5 14.5C14.9 14.9 15.6 14.9 16.0 14.5C16.4 14.1 16.4 13.4 16.0 13.0L12 9.0Z"/></svg>"##
        }
        IconId::QuickLaunch => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path d="M19.8 3.6C19.5 3.3 19.0 3.2 18.5 3.3L9.9 5.3C9.1 5.5 8.5 6.2 8.5 7.0V14.7C7.9 14.3 7.1 14.2 6.2 14.4C4.5 14.8 3.4 16.2 3.7 17.7C4.0 19.2 5.6 20.0 7.4 19.6C9.1 19.2 10.2 17.8 10.2 16.4V9.4L18.4 7.5V12.6C17.8 12.2 17.0 12.1 16.1 12.3C14.4 12.7 13.3 14.1 13.6 15.6C13.9 17.1 15.5 17.9 17.3 17.5C19.0 17.1 20.1 15.7 20.1 14.3V4.5C20.1 4.1 20.0 3.8 19.8 3.6Z"/></svg>"##
        }
        IconId::Refresh => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M20 11A8 8 0 1 0 18.2 16.5"/><path d="M20 4.5V11H13.5"/></svg>"##
        }
        IconId::Settings => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path fill-rule="evenodd" d="M10.4 2.5H13.6L14.2 5.1C14.9 5.3 15.5 5.6 16.1 6.1L18.6 5.1L20.2 7.9L18.2 9.6C18.3 10.4 18.3 11.2 18.2 12L20.2 13.7L18.6 16.5L16.1 15.5C15.5 16 14.9 16.3 14.2 16.5L13.6 19.1H10.4L9.8 16.5C9.1 16.3 8.5 16 7.9 15.5L5.4 16.5L3.8 13.7L5.8 12C5.7 11.2 5.7 10.4 5.8 9.6L3.8 7.9L5.4 5.1L7.9 6.1C8.5 5.6 9.1 5.3 9.8 5.1L10.4 2.5ZM12 8.2A2.6 2.6 0 1 0 12 13.4A2.6 2.6 0 1 0 12 8.2Z"/></svg>"##
        }
        IconId::OpenExternal => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 4H20V10"/><path d="M20 4L11 13"/><path d="M18 13.5V18A2 2 0 0 1 16 20H6A2 2 0 0 1 4 18V8A2 2 0 0 1 6 6H10.5"/></svg>"##
        }
        IconId::ChevronDown => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 9.2L12 14.8L17.5 9.2"/></svg>"##
        }
        IconId::ChevronUp => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 14.8L12 9.2L17.5 14.8"/></svg>"##
        }
        IconId::MusicNote => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><circle cx="8.6" cy="17.2" r="3.6"/><path d="M10.1 4.6A1 1 0 0 1 11.43 3.66L18.33 6.08A1 1 0 0 1 19 7.02V8.7A1 1 0 0 1 17.67 9.64L12.2 7.73V17.2H10.1V4.6Z"/></svg>"##
        }
        IconId::Pin => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#FFFFFF"><path d="M16 2a2 2 0 0 1 0 4 1 1 0 0 0-1 1v3.76a2 2 0 0 0 1.11 1.79l1.78.9A2 2 0 0 1 19 15.24V16a1 1 0 0 1-1 1h-5v5a1 1 0 1 1-2 0v-5H6a1 1 0 0 1-1-1v-.76a2 2 0 0 1 1.11-1.79l1.78-.9A2 2 0 0 0 9 10.76V7a1 1 0 0 0-1-1 2 2 0 0 1 0-4z"/></svg>"##
        }
    }
}

const fn lucide(id: IconId) -> &'static str {
    match id {
        IconId::Play => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M6 4.5a1.5 1.5 0 0 1 2.26-1.29l11.5 7.5a1.5 1.5 0 0 1 0 2.58l-11.5 7.5A1.5 1.5 0 0 1 6 19.5V4.5Z"/></svg>"##
        }
        IconId::Pause => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="14" y="4" width="4" height="16" rx="1"/><rect x="6" y="4" width="4" height="16" rx="1"/></svg>"##
        }
        IconId::Previous => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M18.5 18.8a1.2 1.2 0 0 1-1.94.95L8.6 13.0a1.2 1.2 0 0 1 0-1.9l7.96-6.85A1.2 1.2 0 0 1 18.5 5.2v13.6Z"/><line x1="5.5" y1="19" x2="5.5" y2="5"/></svg>"##
        }
        IconId::Next => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 5.2a1.2 1.2 0 0 1 1.94-.95L15.4 11.1a1.2 1.2 0 0 1 0 1.9l-7.96 6.75A1.2 1.2 0 0 1 5.5 18.8V5.2Z"/><line x1="18.5" y1="5" x2="18.5" y2="19"/></svg>"##
        }
        IconId::Lyrics => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6H4"/><path d="M13.5 11.5H4"/><path d="M10.5 17H4"/><circle cx="15.8" cy="17.2" r="2.2"/><path d="M18 17.2V10.5L20.5 11.4"/></svg>"##
        }
        IconId::Repeat => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="m17 2 4 4-4 4"/><path d="M3 11v-1a4 4 0 0 1 4-4h14"/><path d="m7 22-4-4 4-4"/><path d="M21 13v1a4 4 0 0 1-4 4H3"/></svg>"##
        }
        IconId::VolumeHigh => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.364 18.364a9 9 0 0 0 0-12.728"/></svg>"##
        }
        IconId::VolumeMute => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><line x1="22" x2="16" y1="9" y2="15"/><line x1="16" x2="22" y1="9" y2="15"/></svg>"##
        }
        IconId::Timer => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><line x1="10" x2="14" y1="2" y2="2"/><line x1="12" x2="15" y1="14" y2="11"/><circle cx="12" cy="14" r="8"/></svg>"##
        }
        IconId::Palette => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="13.5" cy="6.5" r=".5" fill="#FFFFFF" stroke="none"/><circle cx="17.5" cy="10.5" r=".5" fill="#FFFFFF" stroke="none"/><circle cx="8.5" cy="7.5" r=".5" fill="#FFFFFF" stroke="none"/><circle cx="6.5" cy="12.5" r=".5" fill="#FFFFFF" stroke="none"/><path d="M12 2C6.5 2 2 6.5 2 12s4.5 10 10 10c.926 0 1.648-.746 1.648-1.688 0-.437-.18-.835-.437-1.125-.29-.289-.438-.652-.438-1.125a1.64 1.64 0 0 1 1.668-1.668h1.996c3.051 0 5.555-2.503 5.555-5.554C21.965 6.012 17.461 2 12 2z"/></svg>"##
        }
        IconId::Layers => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z"/><path d="M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12"/><path d="M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17"/></svg>"##
        }
        IconId::Close => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>"##
        }
        IconId::OutputDevice => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3"/></svg>"##
        }
        IconId::InputDevice => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" x2="12" y1="19" y2="22"/><line x1="8.5" x2="15.5" y1="22" y2="22"/></svg>"##
        }
        IconId::AppVolume => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><line x1="4" x2="4" y1="21" y2="14"/><line x1="4" x2="4" y1="10" y2="3"/><line x1="12" x2="12" y1="21" y2="12"/><line x1="12" x2="12" y1="8" y2="3"/><line x1="20" x2="20" y1="21" y2="16"/><line x1="20" x2="20" y1="12" y2="3"/><line x1="2" x2="6" y1="14" y2="14"/><line x1="10" x2="14" y1="8" y2="8"/><line x1="18" x2="22" y1="16" y2="16"/></svg>"##
        }
        IconId::Queue => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><line x1="4" x2="20" y1="6" y2="6"/><line x1="4" x2="14" y1="12" y2="12"/><line x1="4" x2="10" y1="18" y2="18"/><path d="M15.2 14.3a.8.8 0 0 1 1.2-.69l4.2 2.4a.8.8 0 0 1 0 1.38l-4.2 2.4a.8.8 0 0 1-1.2-.69z"/></svg>"##
        }
        IconId::FullPanel => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><polyline points="8.5 13.5 12 10 15.5 13.5"/></svg>"##
        }
        IconId::QuickLaunch => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/></svg>"##
        }
        IconId::Refresh => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36L21 8"/><path d="M21 3v5h-5"/></svg>"##
        }
        IconId::Settings => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.01a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.01a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"##
        }
        IconId::OpenExternal => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/></svg>"##
        }
        IconId::ChevronDown => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"##
        }
        IconId::ChevronUp => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="m18 15-6-6-6 6"/></svg>"##
        }
        IconId::MusicNote => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="8.5" cy="17.5" r="3.5"/><path d="M12 17.5V3.5l7 4"/></svg>"##
        }
        IconId::Pin => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><line x1="12" x2="12" y1="17" y2="22"/><path d="M5 17h14v-1.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V6h1a2 2 0 0 0 0-4H8a2 2 0 0 0 0 4h1v4.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24Z"/></svg>"##
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_packs_provide_valid_svg_for_every_semantic_icon() {
        let mut seen = std::collections::HashSet::new();
        for icon in IconId::ALL {
            assert!(
                seen.insert(icon.as_str()),
                "duplicate IconId::as_str: {}",
                icon.as_str()
            );
            assert!(!icon.label_zh().is_empty(), "empty label_zh for {icon:?}");
        }
        for pack in IconPackId::ALL {
            for icon in IconId::ALL {
                let svg = builtin_icon_svg(pack, icon);
                assert!(
                    svg.starts_with("<svg ") && svg.ends_with("</svg>"),
                    "invalid SVG for {pack:?} / {icon:?}"
                );
                assert!(
                    svg.contains("viewBox=\"0 0 24 24\""),
                    "missing 24x24 viewBox for {pack:?} / {icon:?}"
                );
            }
        }
    }

    #[test]
    fn music_note_icon_is_valid_monochrome_24x24_across_all_packs() {
        assert_eq!(IconId::MusicNote.as_str(), "music_note");
        assert_eq!(IconId::MusicNote.label_zh(), "音符");
        assert!(IconId::ALL.contains(&IconId::MusicNote));
        for pack in IconPackId::ALL {
            let svg = builtin_icon_svg(pack, IconId::MusicNote);
            assert!(
                svg.starts_with("<svg ") && svg.ends_with("</svg>"),
                "invalid MusicNote SVG wrapper for {pack:?}"
            );
            assert!(
                svg.contains("viewBox=\"0 0 24 24\""),
                "missing 24x24 viewBox for MusicNote in {pack:?}"
            );
            assert!(
                svg.contains("#FFFFFF"),
                "missing #FFFFFF monochrome foreground for MusicNote in {pack:?}"
            );
        }
    }

    #[test]
    fn resolve_prefers_custom_svg_override_and_falls_back_cleanly() {
        let dir = std::env::temp_dir().join(format!("af-skin-icons-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let custom = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8" fill="#FFFFFF"/></svg>"##;
        fs::write(dir.join("play.svg"), custom).unwrap();

        assert_eq!(
            resolve_icon_svg(IconPackId::FluentRegular, IconId::Play, Some(&dir)).as_ref(),
            custom
        );
        // 未覆写的图标自动回退到当前选中内置风格包。
        assert_eq!(
            resolve_icon_svg(IconPackId::Lucide, IconId::Pause, Some(&dir)).as_ref(),
            builtin_icon_svg(IconPackId::Lucide, IconId::Pause)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
