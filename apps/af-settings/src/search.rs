//! 静态全局设置搜索索引（覆盖两层导航全部页面、媒体控制子标签及折叠分组，支持中文、英文与拼音首字母）。

use crate::pages::{GroupId, MediaSubTab, PageId};

#[derive(Clone, Copy, Debug)]
pub(crate) enum InlineToggle {
    TaskbarMode,
    AutoWidth,
    DesktopCardMode,
    PluginsEnabled,
    CardLyrics,
    CardPinned,
    TrackToast,
    LyricsWordByWord,
    Marquee,
    BottomProgress,
    TooltipEnabled,
    LyricsTranslation,
    LyricsRomanization,
    LyricsSimplified,
    SpectrumIgnoreEndpointMute,
    NeteaseSource,
    KugouSource,
    Startup,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SearchEntry {
    pub(crate) id: &'static str,
    pub(crate) page: PageId,
    pub(crate) subtab: Option<MediaSubTab>,
    pub(crate) group: Option<GroupId>,
    pub(crate) title: &'static str,
    pub(crate) section_path: &'static str,
    pub(crate) keywords: &'static str,
    pub(crate) inline_toggle: Option<InlineToggle>,
}

pub(crate) const SEARCH_INDEX: &[SearchEntry] = &[
    // General
    SearchEntry {
        id: "general-language",
        page: PageId::General,
        subtab: None,
        group: None,
        title: "界面语言",
        section_path: "通用",
        keywords: "yy language locale chinese english 简体 繁体 英文 语言",
        inline_toggle: None,
    },
    SearchEntry {
        id: "general-startup",
        page: PageId::General,
        subtab: None,
        group: None,
        title: "开机自启",
        section_path: "通用",
        keywords: "zq kjzq qd startup launch sign in boot 开机 启动 自启",
        inline_toggle: Some(InlineToggle::Startup),
    },
    SearchEntry {
        id: "general-backup-reset",
        page: PageId::General,
        subtab: None,
        group: None,
        title: "配置备份与重置",
        section_path: "通用",
        keywords: "bf cz backup reset defaults 个人默认值 备份 恢复 重置",
        inline_toggle: None,
    },
    SearchEntry {
        id: "general-diagnostics",
        page: PageId::General,
        subtab: None,
        group: None,
        title: "日志、诊断包与安全模式",
        section_path: "通用",
        keywords: "rz zd aqms logs diagnostics export safe mode 日志 诊断 导出 安全模式 恢复",
        inline_toggle: None,
    },
    SearchEntry {
        id: "general-about",
        page: PageId::General,
        subtab: None,
        group: Some(GroupId::GeneralAbout),
        title: "关于与版本信息",
        section_path: "通用 · 关于 AF-Desktop",
        keywords: "gy bb xk xkz ky about version github repo issues contributors open source license gpl notice 版本 源码 仓库 贡献者 开源 许可 协议 第三方 声明",
        inline_toggle: None,
    },
    // Appearance & Material
    SearchEntry {
        id: "appearance-theme",
        page: PageId::Appearance,
        subtab: None,
        group: None,
        title: "主题模式",
        section_path: "外观与材质",
        keywords: "zt ztms ms theme dark light high contrast system 跟随系统 深色磨砂 浅色极简 高对比度",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-backdrop",
        page: PageId::Appearance,
        subtab: None,
        group: None,
        title: "窗口磨砂材质",
        section_path: "外观与材质",
        keywords: "ms cz yscz ck acrylic mica micaalt solid material 窗口 亚克力 云母 磨砂 纯色 玻璃",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-accent",
        page: PageId::Appearance,
        subtab: None,
        group: None,
        title: "强调色源",
        section_path: "外观与材质",
        keywords: "ys qds qdsy accent color hex seed system cover custom 主题色 封面取色 自定义 颜色",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-card-overlay-opacity",
        page: PageId::Appearance,
        subtab: None,
        group: None,
        title: "卡片叠加层透明度",
        section_path: "外观与材质",
        keywords: "nd ms ds tmd opacity tint slider 透明度 浓度 磨砂 底板 底色 叠加层 滑块",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-icon-pack",
        page: PageId::Appearance,
        subtab: None,
        group: Some(GroupId::AppearanceIconsFont),
        title: "图标包",
        section_path: "外观与材质 · 图标与字体",
        keywords: "tb tbb icon pack fluent lucide 线性 实心 图标",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-button-icon-size",
        page: PageId::Appearance,
        subtab: None,
        group: Some(GroupId::AppearanceIconsFont),
        title: "按钮图标大小",
        section_path: "外观与材质 · 图标与字体",
        keywords: "an tb dx antbdx tbdx button icon size dip slider 按钮 图标 大小 尺寸 滑块",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-font-family",
        page: PageId::Appearance,
        subtab: None,
        group: Some(GroupId::AppearanceIconsFont),
        title: "界面字体",
        section_path: "外观与材质 · 图标与字体",
        keywords: "zt jmzt font family yahei segoe sarasa wenkai 字体 微软雅黑",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-text-scale",
        page: PageId::Appearance,
        subtab: None,
        group: Some(GroupId::AppearanceIconsFont),
        title: "字号缩放",
        section_path: "外观与材质 · 图标与字体",
        keywords: "zh sf zhsf scale zoom font size dpi slider 缩放 大小 滑块",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-font-weight",
        page: PageId::Appearance,
        subtab: None,
        group: Some(GroupId::AppearanceIconsFont),
        title: "界面字重",
        section_path: "外观与材质 · 图标与字体",
        keywords: "zz font weight bold medium regular 字重 粗细",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-taskbar-surface",
        page: PageId::Appearance,
        subtab: None,
        group: Some(GroupId::AppearanceTaskbarSurface),
        title: "任务栏外观与材质",
        section_path: "外观与材质 · 任务栏外观与材质",
        keywords: "rwl ms bj bk qd background frost tint strength border cover blur slider 磨砂 强度 背景 边框 色调 模糊封面 无媒体",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-blurred-cover-style",
        page: PageId::Appearance,
        subtab: None,
        group: Some(GroupId::AppearanceTaskbarSurface),
        title: "模糊封面风格",
        section_path: "外观与材质 · 任务栏外观与材质",
        keywords: "mhfm fmfg rhms jtrgb blurred cover style ambient mesh crisp edge 模糊封面 风格 柔和漫射 晶透柔光边",
        inline_toggle: None,
    },
    SearchEntry {
        id: "appearance-card-override",
        page: PageId::Appearance,
        subtab: None,
        group: Some(GroupId::AppearanceCardOverride),
        title: "桌面卡片外观覆写",
        section_path: "外观与材质 · 桌面卡片外观覆写",
        keywords: "fw theme backdrop override mica acrylic solid 覆写 继承 材质 主题 桌面卡片",
        inline_toggle: None,
    },
    // Shortcuts
    SearchEntry {
        id: "shortcuts-hotkeys",
        page: PageId::Shortcuts,
        subtab: None,
        group: None,
        title: "音频设备切换热键",
        section_path: "快捷键",
        keywords: "rj kjj lz hotkey shortcut record output input audio device 热键 快捷键 录制 输出 输入 冲突",
        inline_toggle: None,
    },
    SearchEntry {
        id: "shortcuts-wheel",
        page: PageId::Shortcuts,
        subtab: None,
        group: None,
        title: "鼠标滚轮手势",
        section_path: "快捷键",
        keywords: "gl ss wheel gesture modifier tray media volume 滚轮 组合键 音量 托盘",
        inline_toggle: None,
    },
    SearchEntry {
        id: "shortcuts-clicks",
        page: PageId::Shortcuts,
        subtab: None,
        group: Some(GroupId::ShortcutsClicks),
        title: "单击动作",
        section_path: "快捷键 · 单击动作",
        keywords: "dj cz click action artwork text tray play pause 点击 单击 封面 文本 托盘",
        inline_toggle: None,
    },
    // Plugins
    SearchEntry {
        id: "plugins-enabled",
        page: PageId::Plugins,
        subtab: None,
        group: None,
        title: "扩展插件总开关",
        section_path: "插件管理",
        keywords: "cj plugin extension master switch timer pet 插件 扩展 总开关",
        inline_toggle: Some(InlineToggle::PluginsEnabled),
    },
    SearchEntry {
        id: "plugins-catalog",
        page: PageId::Plugins,
        subtab: None,
        group: None,
        title: "内置与按需扩展插件列表",
        section_path: "插件管理",
        keywords: "cj lb az xz plugin catalog builtin media_bar media_card timer metrics floating_bar desktop_icons window_manager desktop_pet idle_farm 计时器 番茄钟 性能监控 悬浮条 收纳盒 分屏 桌宠 农场 安装 卸载",
        inline_toggle: None,
    },
    // Media Control -> Taskbar
    SearchEntry {
        id: "media-taskbar-mode",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: None,
        title: "任务栏媒体栏",
        section_path: "媒体控制 · 任务栏",
        keywords: "rwl mtl taskbar media bar mode 显示 开关 任务栏",
        inline_toggle: Some(InlineToggle::TaskbarMode),
    },
    SearchEntry {
        id: "media-visual-edit",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: None,
        title: "可视化布局编辑",
        section_path: "媒体控制 · 任务栏",
        keywords: "bj ksh visual layout edit 布局 编辑 拖拽 拆岛 合并",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-taskbar-placement",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: None,
        title: "任务栏位置对齐",
        section_path: "媒体控制 · 任务栏",
        keywords: "wz dq zddq bz zdbz kl kr jz placement align auto left right center adjacent taskbar avoid obstacle 自动避让 避障 靠左 靠右 居中图标旁 任务栏",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-taskbar-auto-width",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: None,
        title: "随歌词与歌名自动调整宽度",
        section_path: "媒体控制 · 任务栏",
        keywords: "kd zdkd dtk ss auto width resize dynamic min max slider 宽度 自动 动态宽 伸缩 最小 最大 滑块",
        inline_toggle: Some(InlineToggle::AutoWidth),
    },
    SearchEntry {
        id: "media-taskbar-dual-layout-reset",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: None,
        title: "有媒体态与无媒体态双布局重置",
        section_path: "媒体控制 · 任务栏",
        keywords: "bj cz wmt ymt idle active layout reset primary 无媒体 有媒体 双布局 重置 任务栏",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-cover-progress",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: Some(GroupId::MediaCoverText),
        title: "封面进度与悬停预览",
        section_path: "媒体控制 · 任务栏 · 封面、文字与悬停交互",
        keywords: "fm jd xt cover progress hover preview zoom compact 封面 进度 预览 紧凑",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-text-layout",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: Some(GroupId::MediaCoverText),
        title: "歌名与歌手行数",
        section_path: "媒体控制 · 任务栏 · 封面、文字与悬停交互",
        keywords: "gm gs hs qm pb dq text layout align center left right 歌名 歌手 行数 排版 对齐",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-marquee",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: Some(GroupId::MediaCoverText),
        title: "长标题滚动",
        section_path: "媒体控制 · 任务栏 · 封面、文字与悬停交互",
        keywords: "pmd gd marquee scroll title 跑马灯 滚动",
        inline_toggle: Some(InlineToggle::Marquee),
    },
    SearchEntry {
        id: "media-bottom-progress",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: Some(GroupId::MediaCoverText),
        title: "底部进度条",
        section_path: "媒体控制 · 任务栏 · 封面、文字与悬停交互",
        keywords: "jdt progress bar bottom 进度条",
        inline_toggle: Some(InlineToggle::BottomProgress),
    },
    SearchEntry {
        id: "media-tooltip",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: Some(GroupId::MediaCoverText),
        title: "悬停控制条与提示气泡",
        section_path: "媒体控制 · 任务栏 · 封面、文字与悬停交互",
        keywords: "ts qp tooltip hover hints controls inline blur 悬停 控制条 栏内 虚化 气泡 引导",
        inline_toggle: Some(InlineToggle::TooltipEnabled),
    },
    SearchEntry {
        id: "media-quick-launch",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Taskbar),
        group: Some(GroupId::MediaQuickLaunch),
        title: "快速启动列表",
        section_path: "媒体控制 · 任务栏 · 快速启动",
        keywords: "ksqd kq quick launch exe lnk 快捷 启动 快启",
        inline_toggle: None,
    },
    // Media Control -> Desktop Card
    SearchEntry {
        id: "media-desktop-card-mode",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::DesktopCard),
        group: None,
        title: "桌面媒体卡片",
        section_path: "媒体控制 · 桌面卡片",
        keywords: "zmkp kp desktop card widget media 卡片 桌面",
        inline_toggle: Some(InlineToggle::DesktopCardMode),
    },
    SearchEntry {
        id: "media-card-lyrics",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::DesktopCard),
        group: None,
        title: "桌面卡片显示歌词",
        section_path: "媒体控制 · 桌面卡片",
        keywords: "gc geci lyrics card 桌面卡 歌词",
        inline_toggle: Some(InlineToggle::CardLyrics),
    },
    SearchEntry {
        id: "media-card-pinned",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::DesktopCard),
        group: None,
        title: "桌面卡片窗口置顶锁定",
        section_path: "媒体控制 · 桌面卡片",
        keywords: "zd zhiding pin topmost always on top 置顶 顶层 锁定",
        inline_toggle: Some(InlineToggle::CardPinned),
    },
    SearchEntry {
        id: "media-card-ambient-glow",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::DesktopCard),
        group: None,
        title: "柔和封面流光底纹",
        section_path: "媒体控制 · 桌面卡片",
        keywords: "lg dw fm ambient cover glow 流光 底纹 封面 柔和 漫射",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-card-mini-spectrum",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::DesktopCard),
        group: None,
        title: "迷你律动频谱",
        section_path: "媒体控制 · 桌面卡片",
        keywords: "mn ld pp mini spectrum 迷你 律动 频谱 装饰",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-card-immersive",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::DesktopCard),
        group: None,
        title: "沉浸模式（悬停显隐控制栏）",
        section_path: "媒体控制 · 桌面卡片",
        keywords: "cj ms immersive auto hide controls 沉浸 悬停 隐去 自动隐藏 控制栏",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-card-geometry",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::DesktopCard),
        group: None,
        title: "恢复桌面卡片默认尺寸位置",
        section_path: "媒体控制 · 桌面卡片",
        keywords: "cc wz cz geometry size position reset card 尺寸 位置 恢复默认 桌面卡片",
        inline_toggle: None,
    },
    // Media Control -> Lyrics & Sources
    SearchEntry {
        id: "media-lyrics-lines",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: None,
        title: "任务栏歌词行数",
        section_path: "媒体控制 · 歌词与音源",
        keywords: "gc gchs lyrics lines single double 单行 双行 歌词",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-lyrics-wbw",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: None,
        title: "歌词逐字高亮",
        section_path: "媒体控制 · 歌词与音源",
        keywords: "gc zzgl word by word karaoke lyrics 逐字 歌词 高亮",
        inline_toggle: Some(InlineToggle::LyricsWordByWord),
    },
    SearchEntry {
        id: "media-lyrics-word-effect",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: None,
        title: "逐字歌词特效",
        section_path: "媒体控制 · 歌词与音源",
        keywords: "gc zztx gctx jzsz shyh txfy hxhg jsjg lyric word effect sweep feather spring lift luminous glow focus depth 逐字 特效 精准扫字 丝滑羽化 弹性浮跃 呼吸辉光 景深聚光",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-lyrics-glow-blur",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: None,
        title: "逐字辉光与非活跃行景深模糊",
        section_path: "媒体控制 · 歌词与音源",
        keywords: "gc hg hgbj hgqd jsmh fhyh lyrics glow radius strength inactive blur slider 辉光 半径 强度 景深 模糊 非活跃行 滑块",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-lyrics-custom-effect",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: Some(GroupId::MediaLyricsCustomEffect),
        title: "自定义特效组合（粒度/填充/形变/景深）",
        section_path: "媒体控制 · 歌词与音源 · 自定义特效组合",
        keywords: "gc tx zh ldt tc xb js hg sj fy lyrics custom effect granularity fill motion glow blur defocus spring lift scale 歌词 特效 组合 逐字 逐词 整行 羽化 浮跃 缩放 辉光 失焦 模糊",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-lyrics-color-mode",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: None,
        title: "自动歌词配色与自定义双色",
        section_path: "媒体控制 · 歌词与音源",
        keywords: "gc gcps zdps ychls wccgs lyrics auto color custom highlight base hex 歌词 配色 颜色 自动 已唱 高亮色 未唱 常规色 双色",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-lyrics-translation",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: None,
        title: "显示歌词译文",
        section_path: "媒体控制 · 歌词与音源",
        keywords: "gc yw translation lyrics 翻译 译文",
        inline_toggle: Some(InlineToggle::LyricsTranslation),
    },
    SearchEntry {
        id: "media-lyrics-roman",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: None,
        title: "显示音译 / 罗马音",
        section_path: "媒体控制 · 歌词与音源",
        keywords: "gc yy lmy romanization pinyin romaji 罗马音 音译",
        inline_toggle: Some(InlineToggle::LyricsRomanization),
    },
    SearchEntry {
        id: "media-lyrics-simplified",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: None,
        title: "歌词转为简体中文",
        section_path: "媒体控制 · 歌词与音源",
        keywords: "gc jt simplified chinese 繁体 简体",
        inline_toggle: Some(InlineToggle::LyricsSimplified),
    },
    SearchEntry {
        id: "media-lyrics-local",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: Some(GroupId::MediaLyricsSources),
        title: "本地歌词文件优先策略",
        section_path: "媒体控制 · 歌词与音源 · 本地与在线歌词来源",
        keywords: "gc bd wjj yx cl local folder lrc lyrics priority 本地 文件夹 优先 策略",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-lyrics-online",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: Some(GroupId::MediaLyricsSources),
        title: "在线歌词来源与优先级",
        section_path: "媒体控制 · 歌词与音源 · 本地与在线歌词来源",
        keywords: "gc zx yxj online source priority netease qq kugou lrclib soda apple music 在线 优先级 网易云 酷狗 汽水",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-netease",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: Some(GroupId::MediaSourcesToast),
        title: "网易云音乐独立来源",
        section_path: "媒体控制 · 歌词与音源 · 播放器音源与切歌灵动通知",
        keywords: "wyy netease source player 网易云 音源",
        inline_toggle: Some(InlineToggle::NeteaseSource),
    },
    SearchEntry {
        id: "media-kugou",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: Some(GroupId::MediaSourcesToast),
        title: "酷狗音乐独立来源",
        section_path: "媒体控制 · 歌词与音源 · 播放器音源与切歌灵动通知",
        keywords: "kg kugou source player 酷狗 音源",
        inline_toggle: Some(InlineToggle::KugouSource),
    },
    SearchEntry {
        id: "media-source-policy",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: Some(GroupId::MediaSourcesToast),
        title: "优先播放器与来源筛选",
        section_path: "媒体控制 · 歌词与音源 · 播放器音源与切歌灵动通知",
        keywords: "bfq sx smtc source filter preferred session player 播放器 筛选",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-toast",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::LyricsAndSources),
        group: Some(GroupId::MediaSourcesToast),
        title: "切歌时显示灵动通知",
        section_path: "媒体控制 · 歌词与音源 · 播放器音源与切歌灵动通知",
        keywords: "tz qgtz qp wz toast notification track change fullscreen display anchor position 切歌 通知 灵动 位置 全屏",
        inline_toggle: Some(InlineToggle::TrackToast),
    },
    // Media Control -> Spectrum
    SearchEntry {
        id: "media-spectrum-style",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Spectrum),
        group: None,
        title: "频谱样式",
        section_path: "媒体控制 · 频谱",
        keywords: "pp ppys pinpu spectrum bars area waveform mirrored dots siri segment matrix vfd 频谱",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-spectrum-color-mode",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Spectrum),
        group: None,
        title: "频谱配色",
        section_path: "媒体控制 · 频谱",
        keywords: "pp ppps ys spectrum color mode accent monochrome 频谱 配色 跟随强调色 中性单色",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-spectrum-params",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Spectrum),
        group: None,
        title: "频谱频段、帧率与灵敏度",
        section_path: "媒体控制 · 频谱",
        keywords: "pp pd zl lmd slider spectrum bands fps sensitivity 频谱 频段 帧率 灵敏度 滑块",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-spectrum-source",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Spectrum),
        group: None,
        title: "频谱声音来源",
        section_path: "媒体控制 · 频谱",
        keywords: "pp ly sy cjy spectrum source audio loopback follow player all apps 频谱 声音来源 采集源 跟随播放器 全部系统声音",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-spectrum-ignore-mute",
        page: PageId::MediaControl,
        subtab: Some(MediaSubTab::Spectrum),
        group: None,
        title: "静音时仍显示频谱",
        section_path: "媒体控制 · 频谱",
        keywords: "pp jy hlddjy dd remote rdp spectrum ignore endpoint mute 频谱 静音 忽略端点静音 端点 远程",
        inline_toggle: Some(InlineToggle::SpectrumIgnoreEndpointMute),
    },
    // Metrics plugin
    SearchEntry {
        id: "metrics-enabled",
        page: PageId::Metrics,
        subtab: None,
        group: None,
        title: "启用性能监控",
        section_path: "性能监控",
        keywords: "xfjk jk metrics cpu gpu memory network ram enable 性能监控 监控 插件 开关",
        inline_toggle: None,
    },
    SearchEntry {
        id: "metrics-taskbar",
        page: PageId::Metrics,
        subtab: None,
        group: None,
        title: "任务栏性能监控模块",
        section_path: "性能监控",
        keywords: "xfjk jk rwl metrics taskbar island 任务栏 性能监控 独立岛",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-metrics",
        page: PageId::Metrics,
        subtab: None,
        group: None,
        title: "系统监控指标与外观",
        section_path: "性能监控",
        keywords: "jk zb metrics cpu gpu memory network ram compact full bar ring line area 监控 内存 网络 轮播 分栏",
        inline_toggle: None,
    },
    SearchEntry {
        id: "media-metrics-cycle-interval",
        page: PageId::Metrics,
        subtab: None,
        group: None,
        title: "系统监控轮转间隔",
        section_path: "性能监控",
        keywords: "jk lz jg metrics cycle interval seconds slider 监控 轮转 轮播 间隔 秒 滑块",
        inline_toggle: None,
    },
    // Timer plugin
    SearchEntry {
        id: "timer-enabled",
        page: PageId::Timer,
        subtab: None,
        group: None,
        title: "启用计时器",
        section_path: "计时器",
        keywords: "jsq fq timer pomodoro enable 计时器 番茄钟 倒计时 正计时 开关",
        inline_toggle: None,
    },
    SearchEntry {
        id: "timer-surfaces",
        page: PageId::Timer,
        subtab: None,
        group: None,
        title: "任务栏计时模块与桌面计时器卡片",
        section_path: "计时器",
        keywords: "jsq rwl zmkp timer taskbar desktop card style ring capsule 极简线 微圆环 胶囊充能 任务栏 桌面 卡片 计时器",
        inline_toggle: None,
    },
    SearchEntry {
        id: "timer-pomodoro",
        page: PageId::Timer,
        subtab: None,
        group: None,
        title: "番茄钟节奏与提醒",
        section_path: "计时器",
        keywords: "jsq fqz zz dxx cxx zd tx timer pomodoro focus short break long break auto advance notify 番茄钟 专注 短休息 长休息 自动 进入 提醒 柔和",
        inline_toggle: None,
    },
];

pub(crate) fn search_entries(query: &str) -> Vec<&'static SearchEntry> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| !part.is_empty())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }

    let mut matches: Vec<(i32, usize, &'static SearchEntry)> = SEARCH_INDEX
        .iter()
        .enumerate()
        .filter_map(|(ix, entry)| {
            let title = entry.title.to_ascii_lowercase();
            let path = entry.section_path.to_ascii_lowercase();
            let keywords = entry.keywords.to_ascii_lowercase();
            let mut total_score = 0;
            for token in &tokens {
                let score = score_token(token, &title, &path, &keywords)?;
                total_score += score;
            }
            Some((total_score, ix, entry))
        })
        .collect();

    matches.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    matches.into_iter().map(|(_, _, entry)| entry).collect()
}

fn score_token(token: &str, title: &str, path: &str, keywords: &str) -> Option<i32> {
    if title == token {
        return Some(120);
    }
    if title.starts_with(token) {
        return Some(100);
    }
    if title.contains(token) {
        return Some(80);
    }
    if keywords.split_whitespace().any(|word| word == token) {
        return Some(75);
    }
    if keywords
        .split_whitespace()
        .any(|word| word.starts_with(token))
    {
        return Some(60);
    }
    if keywords.contains(token) {
        return Some(45);
    }
    if path.contains(token) {
        return Some(30);
    }
    if is_subsequence(token, title) {
        return Some(20);
    }
    if is_subsequence(token, keywords) {
        return Some(10);
    }
    None
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch == target {
            if let Some(next) = chars.next() {
                target = next;
            } else {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(query: &str) -> Vec<&'static str> {
        search_entries(query).into_iter().map(|e| e.id).collect()
    }

    #[test]
    fn supports_pinyin_initials_chinese_english_subtabs_and_new_entries() {
        assert!(ids("pp").contains(&"media-spectrum-style"));
        assert!(ids("pp").contains(&"media-spectrum-params"));
        assert!(ids("pp").contains(&"media-spectrum-source"));
        assert!(ids("pp").contains(&"media-spectrum-ignore-mute"));
        assert!(ids("声音来源").contains(&"media-spectrum-source"));
        assert!(ids("采集源").contains(&"media-spectrum-source"));
        assert!(ids("cjy").contains(&"media-spectrum-source"));
        assert!(ids("rdp").contains(&"media-spectrum-ignore-mute"));
        assert!(ids("忽略端点静音").contains(&"media-spectrum-ignore-mute"));
        assert!(ids("hlddjy").contains(&"media-spectrum-ignore-mute"));

        assert!(ids("gc").contains(&"media-lyrics-lines"));
        assert!(ids("gc").contains(&"media-lyrics-online"));
        assert!(ids("gc").contains(&"media-card-lyrics"));

        assert!(ids("qds").contains(&"appearance-accent"));
        assert!(ids("ms").contains(&"appearance-backdrop"));
        assert!(ids("ms").contains(&"appearance-card-overlay-opacity"));
        assert!(ids("透明度").contains(&"appearance-card-overlay-opacity"));
        assert!(!ids("透明度").contains(&"appearance-card-override"));
        assert!(ids("按钮图标").contains(&"appearance-button-icon-size"));
        assert!(ids("antbdx").contains(&"appearance-button-icon-size"));
        assert!(ids("icon size").contains(&"appearance-button-icon-size"));
        assert!(ids("栏内").contains(&"media-tooltip"));
        assert!(ids("ms").contains(&"appearance-taskbar-surface"));
        assert!(ids("zq").contains(&"general-startup"));

        assert!(ids("mica").contains(&"appearance-backdrop"));
        assert!(ids("置顶").contains(&"media-card-pinned"));
        assert!(ids("安全模式").contains(&"general-diagnostics"));
        assert!(ids("开源").contains(&"general-about"));
        assert!(ids("gpl").contains(&"general-about"));
        assert!(ids("xk").contains(&"general-about"));
        assert!(ids("第三方").contains(&"general-about"));

        assert!(ids("靠右").contains(&"media-taskbar-placement"));
        assert!(ids("居中图标旁").contains(&"media-taskbar-placement"));
        assert!(ids("避障").contains(&"media-taskbar-placement"));
        assert!(ids("bz").contains(&"media-taskbar-placement"));
        assert!(ids("自动调整宽度").contains(&"media-taskbar-auto-width"));
        assert!(ids("动态宽").contains(&"media-taskbar-auto-width"));
        assert!(ids("dtk").contains(&"media-taskbar-auto-width"));
        assert!(ids("zdkd").contains(&"media-taskbar-auto-width"));

        // 新增条目：双态布局重置、系统监控轮转间隔、插件管理、快捷键录制
        assert!(ids("无媒体").contains(&"media-taskbar-dual-layout-reset"));
        assert!(ids("双布局").contains(&"media-taskbar-dual-layout-reset"));
        assert!(ids("轮转间隔").contains(&"media-metrics-cycle-interval"));
        assert!(ids("cycle interval").contains(&"media-metrics-cycle-interval"));
        assert!(ids("桌宠").contains(&"plugins-catalog"));
        assert!(ids("计时器").contains(&"plugins-catalog"));
        assert!(ids("性能监控").contains(&"metrics-enabled"));
        assert!(ids("性能监控").contains(&"plugins-catalog"));
        let metrics_entry = SEARCH_INDEX
            .iter()
            .find(|e| e.id == "media-metrics")
            .expect("media-metrics search entry");
        assert_eq!(metrics_entry.page, PageId::Metrics);
        assert_eq!(metrics_entry.subtab, None);
        assert!(ids("录制").contains(&"shortcuts-hotkeys"));

        // Wave 2B：模糊封面风格、逐字歌词特效、辉光/景深模糊、歌词配色模式
        assert!(ids("晶透柔光边").contains(&"appearance-blurred-cover-style"));
        assert!(ids("ambient mesh").contains(&"appearance-blurred-cover-style"));
        assert!(ids("弹性浮跃").contains(&"media-lyrics-word-effect"));
        assert!(ids("luminous glow").contains(&"media-lyrics-word-effect"));
        assert!(ids("辉光").contains(&"media-lyrics-glow-blur"));
        assert!(ids("inactive blur").contains(&"media-lyrics-glow-blur"));
        assert!(ids("已唱").contains(&"media-lyrics-color-mode"));
        assert!(ids("gcps").contains(&"media-lyrics-color-mode"));

        // Timer & Spectrum color mode
        assert!(ids("中性单色").contains(&"media-spectrum-color-mode"));
        assert!(ids("ppps").contains(&"media-spectrum-color-mode"));
        assert!(ids("计时器").contains(&"timer-enabled"));
        assert!(ids("番茄钟").contains(&"timer-pomodoro"));
        assert!(ids("短休息").contains(&"timer-pomodoro"));
        assert!(ids("桌面计时器").contains(&"timer-surfaces"));

        // Multi-token AND query
        let multi = ids("gc 在线");
        assert_eq!(multi.first().copied(), Some("media-lyrics-online"));
        assert!(ids("   ").is_empty());
    }

    #[test]
    fn search_entries_have_unique_ids_and_media_control_entries_specify_subtab() {
        let mut seen = std::collections::BTreeSet::new();
        for entry in SEARCH_INDEX {
            assert!(seen.insert(entry.id), "duplicate search id: {}", entry.id);
            if entry.page == PageId::MediaControl {
                assert!(
                    entry.subtab.is_some(),
                    "MediaControl search entry {} must declare a subtab",
                    entry.id
                );
            }
        }
    }
}
