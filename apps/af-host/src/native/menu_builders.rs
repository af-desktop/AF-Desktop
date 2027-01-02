//! 8 区域上下文分流右键菜单构建器（严防组件右键误放全局重运维入口）。

use af_components::Unit;
use af_contract::{
    settings::{
        BackdropPreference, DesktopCardPlacement, LyricWordEffect, MediaBarVisualSettings,
        MetricKind, MetricsLayoutMode, MetricsSettings, MetricsVisualStyle, Mode,
        QuickLaunchSettings, Settings, SpectrumColorMode, SpectrumStyle, TimerSettings,
    },
    timer::{
        Action as TimerAction, Mode as TimerMode, Snapshot as TimerSnapshot, State as TimerState,
    },
};
use af_skin::IconId;

use super::menu::{Choice, ComponentToggle, EditTarget, Entry, Labels, launch_items};

#[derive(Default)]
pub(super) struct MenuContextData {
    pub settings: Settings,
    pub sources: Vec<Entry>,
    pub current_track_title: Option<String>,
    pub timer_snapshot: TimerSnapshot,
}

fn ensure_sources(labels: &Labels, mut sources: Vec<Entry>) -> Vec<Entry> {
    if sources.is_empty() {
        sources.push(Entry::disabled(labels.get(6), None));
    }
    sources
}

fn media_edit_entry(labels: &Labels, edit_target: EditTarget, edit_mode: bool) -> Entry {
    let (edit_label, edit_choice) = match edit_target {
        EditTarget::Taskbar => (
            labels.get(if edit_mode { 22 } else { 21 }),
            Choice::ToggleTaskbarEdit,
        ),
        EditTarget::TaskbarTimer => (
            if edit_mode {
                "退出计时器编辑".to_owned()
            } else {
                "编辑计时器位置".to_owned()
            },
            Choice::ToggleTaskbarTimerEdit,
        ),
        EditTarget::TaskbarMetrics => (
            if edit_mode {
                "退出性能监控编辑".to_owned()
            } else {
                "编辑性能监控".to_owned()
            },
            Choice::ToggleTaskbarMetricsEdit,
        ),
        EditTarget::DesktopCard(card_id) => (
            if edit_mode {
                "退出卡片编辑".to_owned()
            } else {
                "编辑媒体卡".to_owned()
            },
            Choice::ToggleCardEdit(card_id),
        ),
    };
    Entry::command(edit_label, Some(IconId::FullPanel), edit_choice, edit_mode)
}

fn card_placement<'a>(settings: &'a Settings, card_id: &str) -> Option<&'a DesktopCardPlacement> {
    settings
        .display
        .desktop_cards
        .iter()
        .find(|c| c.card_id == card_id)
}

fn timer_toggle_entry(snapshot: &TimerSnapshot) -> Entry {
    let running = matches!(snapshot.state, TimerState::Running);
    if running {
        Entry::command(
            "暂停计时".into(),
            Some(IconId::Pause),
            Choice::TimerAction(TimerAction::Pause),
            false,
        )
    } else {
        Entry::command(
            "开始计时".into(),
            Some(IconId::Play),
            Choice::TimerAction(TimerAction::Start {
                mode: snapshot.mode,
            }),
            false,
        )
    }
}

fn timer_quick_duration_entries() -> Vec<Entry> {
    [5_u64, 15, 25, 45]
        .into_iter()
        .map(|mins| {
            Entry::command(
                format!("{mins} 分钟"),
                Some(IconId::Timer),
                Choice::TimerAction(TimerAction::SetMode {
                    mode: TimerMode::Countdown {
                        duration_ms: mins * 60 * 1_000,
                    },
                }),
                false,
            )
        })
        .collect()
}

fn timer_mode_entries(timer_cfg: &TimerSettings, snapshot: &TimerSnapshot) -> Vec<Entry> {
    let pomo_cfg = timer_cfg.pomodoro_config();
    let is_countdown = matches!(snapshot.mode, TimerMode::Countdown { .. });
    let is_pomodoro = matches!(snapshot.mode, TimerMode::Pomodoro(_));
    let is_stopwatch = matches!(snapshot.mode, TimerMode::Stopwatch);
    vec![
        Entry::command(
            "倒计时 (25 分钟)".into(),
            Some(IconId::Timer),
            Choice::TimerAction(TimerAction::SetMode {
                mode: TimerMode::Countdown {
                    duration_ms: 25 * 60 * 1_000,
                },
            }),
            is_countdown,
        ),
        Entry::command(
            format!("番茄钟 ({} 分钟)", timer_cfg.focus_minutes),
            Some(IconId::Repeat),
            Choice::TimerAction(TimerAction::SetMode {
                mode: TimerMode::Pomodoro(pomo_cfg),
            }),
            is_pomodoro,
        ),
        Entry::command(
            "正计时".into(),
            Some(IconId::Play),
            Choice::TimerAction(TimerAction::SetMode {
                mode: TimerMode::Stopwatch,
            }),
            is_stopwatch,
        ),
    ]
}

fn lyric_preset_label(preset: LyricWordEffect) -> &'static str {
    match preset {
        LyricWordEffect::Sweep => "精准扫字",
        LyricWordEffect::Feather => "丝滑羽化",
        LyricWordEffect::SpringLift => "弹性浮跃",
        LyricWordEffect::LuminousGlow => "呼吸辉光",
        LyricWordEffect::FocusDepth => "景深聚光",
    }
}

/// 1. 系统托盘右键（唯一全局重运维入口）。
pub(super) fn build_tray_context_entries(
    labels: &Labels,
    data: MenuContextData,
    quick: &QuickLaunchSettings,
    edit_mode: bool,
) -> Vec<Entry> {
    let settings = &data.settings;
    let media_bar_on = settings.display.enabled_modes.contains(&Mode::Taskbar);
    let media_card_on = settings.display.enabled_modes.contains(&Mode::DesktopCard);
    let timer_island_on = settings.timer.enabled && settings.timer.show_in_taskbar;
    let timer_card_on = settings.timer.enabled && settings.timer.show_desktop_card;
    let metrics_on = settings.metrics.enabled && settings.metrics.show_in_taskbar;

    let components = vec![
        Entry::command(
            "任务栏媒体栏".into(),
            None,
            Choice::ToggleComponent(ComponentToggle::MediaBar),
            media_bar_on,
        ),
        Entry::command(
            "计时器岛".into(),
            None,
            Choice::ToggleComponent(ComponentToggle::TimerIsland),
            timer_island_on,
        ),
        Entry::command(
            "性能监控岛".into(),
            None,
            Choice::ToggleComponent(ComponentToggle::MetricsIsland),
            metrics_on,
        ),
        Entry::command(
            "桌面媒体卡".into(),
            None,
            Choice::ToggleComponent(ComponentToggle::DesktopMediaCard),
            media_card_on,
        ),
        Entry::command(
            "桌面计时卡".into(),
            None,
            Choice::ToggleComponent(ComponentToggle::DesktopTimerCard),
            timer_card_on,
        ),
    ];

    vec![
        Entry::command(
            "音频控制".into(),
            Some(IconId::AppVolume),
            Choice::OpenAudioControl,
            false,
        ),
        Entry::submenu(
            labels.get(14),
            Some(IconId::QuickLaunch),
            launch_items(labels, quick, None),
        ),
        Entry::submenu(
            labels.get(0),
            Some(IconId::Layers),
            ensure_sources(labels, data.sources),
        ),
        Entry::submenu("显示或隐藏组件".into(), Some(IconId::FullPanel), components),
        Entry::Separator,
        media_edit_entry(labels, EditTarget::Taskbar, edit_mode),
        Entry::command(
            labels.get(2),
            Some(IconId::Palette),
            Choice::Settings,
            false,
        ),
        Entry::command(labels.get(1), Some(IconId::Repeat), Choice::Reload, false),
        Entry::command(
            labels.get(23),
            Some(IconId::Refresh),
            Choice::Restart,
            false,
        ),
        Entry::submenu(
            labels.get(16),
            Some(IconId::Timer),
            vec![
                Entry::command(labels.get(17), None, Choice::OpenLogs, false),
                Entry::disabled(labels.get(18), None),
                Entry::command(labels.get(19), None, Choice::ExportDiagnostics, false),
            ],
        ),
        Entry::Separator,
        Entry::command(
            "退出 AF-Desktop".into(),
            Some(IconId::Close),
            Choice::Exit,
            false,
        ),
    ]
}

/// 2. 媒体栏 · 频谱区右键。
pub(super) fn build_media_spectrum_entries(
    labels: &Labels,
    data: MenuContextData,
    edit_mode: bool,
) -> Vec<Entry> {
    let mb: &MediaBarVisualSettings = &data.settings.components.media_bar;
    let spectrum_items = SpectrumStyle::ALL
        .into_iter()
        .map(|style| {
            Entry::command(
                labels.spectrum_style(style).to_owned(),
                None,
                Choice::SetSpectrumStyle(style),
                style == mb.spectrum_style,
            )
        })
        .collect();
    let color_items = vec![
        Entry::command(
            "强调色".into(),
            None,
            Choice::SetSpectrumColorMode(SpectrumColorMode::Accent),
            mb.spectrum_color_mode == SpectrumColorMode::Accent,
        ),
        Entry::command(
            "单色".into(),
            None,
            Choice::SetSpectrumColorMode(SpectrumColorMode::Monochrome),
            mb.spectrum_color_mode == SpectrumColorMode::Monochrome,
        ),
    ];
    vec![
        Entry::submenu(labels.get(20), Some(IconId::Lyrics), spectrum_items),
        Entry::submenu("频谱配色".into(), Some(IconId::Palette), color_items),
        Entry::command(
            "隐藏频谱".into(),
            Some(IconId::Close),
            Choice::HideMediaUnit(Unit::Spectrum),
            false,
        ),
        Entry::Separator,
        Entry::submenu(
            labels.get(0),
            Some(IconId::Layers),
            ensure_sources(labels, data.sources),
        ),
        media_edit_entry(labels, EditTarget::Taskbar, edit_mode),
        Entry::command(
            labels.get(2),
            Some(IconId::Settings),
            Choice::Settings,
            false,
        ),
        Entry::Separator,
        Entry::command(
            "关闭媒体栏".into(),
            Some(IconId::Close),
            Choice::CloseComponent(ComponentToggle::MediaBar),
            false,
        ),
    ]
}

/// 3. 媒体栏 · 歌词区右键。
pub(super) fn build_media_lyrics_entries(
    labels: &Labels,
    data: MenuContextData,
    edit_mode: bool,
) -> Vec<Entry> {
    let mb: &MediaBarVisualSettings = &data.settings.components.media_bar;
    let active_preset = mb.matching_lyric_effect_preset();
    let preset_items = LyricWordEffect::ALL
        .into_iter()
        .map(|preset| {
            Entry::command(
                lyric_preset_label(preset).to_owned(),
                None,
                Choice::SetLyricWordEffect(preset),
                active_preset == Some(preset),
            )
        })
        .collect();
    vec![
        Entry::submenu("逐字特效预设".into(), Some(IconId::Lyrics), preset_items),
        Entry::command(
            "显示译文".into(),
            None,
            Choice::ToggleLyricsTranslation,
            mb.lyrics_translation,
        ),
        Entry::command(
            "显示罗马音".into(),
            None,
            Choice::ToggleLyricsRomanization,
            mb.lyrics_romanization,
        ),
        Entry::command(
            "繁简切换（转简体）".into(),
            None,
            Choice::ToggleLyricsSimplified,
            mb.lyrics_simplified,
        ),
        Entry::command(
            "隐藏歌词".into(),
            Some(IconId::Close),
            Choice::HideMediaUnit(Unit::Lyrics),
            false,
        ),
        Entry::Separator,
        Entry::submenu(
            labels.get(0),
            Some(IconId::Layers),
            ensure_sources(labels, data.sources),
        ),
        media_edit_entry(labels, EditTarget::Taskbar, edit_mode),
        Entry::command(
            labels.get(2),
            Some(IconId::Settings),
            Choice::Settings,
            false,
        ),
        Entry::Separator,
        Entry::command(
            "关闭媒体栏".into(),
            Some(IconId::Close),
            Choice::CloseComponent(ComponentToggle::MediaBar),
            false,
        ),
    ]
}

/// 4. 媒体栏 · 封面 / 歌名 / 空白区右键。
pub(super) fn build_media_general_entries(
    labels: &Labels,
    data: MenuContextData,
    quick: &QuickLaunchSettings,
    edit_mode: bool,
) -> Vec<Entry> {
    let media_card_on = data
        .settings
        .display
        .enabled_modes
        .contains(&Mode::DesktopCard);
    let copy_entry = match data.current_track_title.filter(|t| !t.trim().is_empty()) {
        Some(title) => Entry::command(
            "复制歌名".into(),
            Some(IconId::MusicNote),
            Choice::CopyTrackTitle(title),
            false,
        ),
        None => Entry::disabled("复制歌名".into(), Some(IconId::MusicNote)),
    };
    vec![
        Entry::submenu(
            labels.get(0),
            Some(IconId::Layers),
            ensure_sources(labels, data.sources),
        ),
        Entry::submenu(
            labels.get(14),
            Some(IconId::QuickLaunch),
            launch_items(labels, quick, None),
        ),
        Entry::command(
            if media_card_on {
                "隐藏桌面媒体卡".into()
            } else {
                "显示桌面媒体卡".into()
            },
            Some(IconId::Layers),
            Choice::ToggleComponent(ComponentToggle::DesktopMediaCard),
            media_card_on,
        ),
        copy_entry,
        Entry::Separator,
        media_edit_entry(labels, EditTarget::Taskbar, edit_mode),
        Entry::command(
            labels.get(2),
            Some(IconId::Settings),
            Choice::Settings,
            false,
        ),
        Entry::Separator,
        Entry::command(
            "关闭媒体栏".into(),
            Some(IconId::Close),
            Choice::CloseComponent(ComponentToggle::MediaBar),
            false,
        ),
    ]
}

/// 5. 计时器岛右键。
pub(super) fn build_timer_island_entries(
    timer_cfg: &TimerSettings,
    snapshot: &TimerSnapshot,
    edit_mode: bool,
) -> Vec<Entry> {
    let is_pomodoro = matches!(snapshot.mode, TimerMode::Pomodoro(_));
    let mut items = vec![
        timer_toggle_entry(snapshot),
        Entry::command(
            "复位计时器".into(),
            Some(IconId::Refresh),
            Choice::TimerAction(TimerAction::Reset),
            false,
        ),
        Entry::submenu(
            "快捷时长".into(),
            Some(IconId::Timer),
            timer_quick_duration_entries(),
        ),
        Entry::submenu(
            "切换模式".into(),
            Some(IconId::Repeat),
            timer_mode_entries(timer_cfg, snapshot),
        ),
    ];
    if is_pomodoro {
        items.push(Entry::command(
            "跳过当前阶段".into(),
            Some(IconId::Next),
            Choice::TimerAction(TimerAction::SkipPhase),
            false,
        ));
    }
    items.push(Entry::command(
        if timer_cfg.show_desktop_card {
            "隐藏桌面计时卡".into()
        } else {
            "显示桌面计时卡".into()
        },
        Some(IconId::Layers),
        Choice::ToggleTimerDesktopCard,
        timer_cfg.show_desktop_card,
    ));
    items.push(Entry::Separator);
    items.push(Entry::command(
        if edit_mode {
            "退出计时器编辑".into()
        } else {
            "进入布局编辑（计时器）".into()
        },
        Some(IconId::FullPanel),
        Choice::ToggleTaskbarTimerEdit,
        edit_mode,
    ));
    items.push(Entry::command(
        "设置".into(),
        Some(IconId::Settings),
        Choice::OpenTimerSettings,
        false,
    ));
    items.push(Entry::Separator);
    items.push(Entry::command(
        "关闭计时器岛".into(),
        Some(IconId::Close),
        Choice::CloseComponent(ComponentToggle::TimerIsland),
        false,
    ));
    items
}

/// 6. 性能监控岛右键。
pub(super) fn build_metrics_island_entries(
    metrics_cfg: &MetricsSettings,
    edit_mode: bool,
) -> Vec<Entry> {
    let metric_items = [
        (MetricKind::Cpu, "CPU"),
        (MetricKind::Gpu, "GPU"),
        (MetricKind::Memory, "内存"),
        (MetricKind::ProcessMemory, "进程内存"),
        (MetricKind::Network, "网速"),
    ]
    .into_iter()
    .map(|(kind, label)| {
        let checked = metrics_cfg.enabled_metrics.contains(&kind);
        Entry::command(label.into(), None, Choice::ToggleMetricKind(kind), checked)
    })
    .collect();

    let mode_items = [
        (MetricsLayoutMode::Split, "并列"),
        (MetricsLayoutMode::Cycle, "轮播"),
    ]
    .into_iter()
    .map(|(mode, label)| {
        Entry::command(
            label.into(),
            None,
            Choice::SetMetricsMode(mode),
            metrics_cfg.mode == mode,
        )
    })
    .collect();

    let style_items = [
        (MetricsVisualStyle::Compact, "紧凑"),
        (MetricsVisualStyle::Full, "完整"),
        (MetricsVisualStyle::Bar, "条形"),
        (MetricsVisualStyle::Ring, "环形"),
        (MetricsVisualStyle::Line, "折线"),
        (MetricsVisualStyle::Area, "面积"),
    ]
    .into_iter()
    .map(|(style, label)| {
        Entry::command(
            label.into(),
            None,
            Choice::SetMetricsStyle(style),
            metrics_cfg.style == style,
        )
    })
    .collect();

    vec![
        Entry::submenu("布局模式".into(), Some(IconId::FullPanel), mode_items),
        Entry::submenu("监控样式".into(), Some(IconId::Palette), style_items),
        Entry::submenu("勾选监控指标".into(), Some(IconId::Layers), metric_items),
        Entry::Separator,
        Entry::command(
            if edit_mode {
                "退出性能监控编辑".into()
            } else {
                "进入布局编辑（监控）".into()
            },
            Some(IconId::FullPanel),
            Choice::ToggleTaskbarMetricsEdit,
            edit_mode,
        ),
        Entry::command(
            "设置".into(),
            Some(IconId::Settings),
            Choice::OpenMetricsSettings,
            false,
        ),
        Entry::Separator,
        Entry::command(
            "关闭性能监控".into(),
            Some(IconId::Close),
            Choice::CloseComponent(ComponentToggle::MetricsIsland),
            false,
        ),
    ]
}

/// 7. 桌面媒体卡右键。
pub(super) fn build_desktop_media_card_entries(
    labels: &Labels,
    data: MenuContextData,
    card_id: &str,
    edit_mode: bool,
) -> Vec<Entry> {
    let placement = card_placement(&data.settings, card_id);
    let pinned = placement.is_some_and(|c| c.pinned);
    let show_lyrics = placement.is_none_or(|c| c.show_lyrics);
    let backdrop = placement.and_then(|c| c.backdrop_override);
    let (ambient, mini_spec, immersive) = placement.map_or((false, false, false), |c| {
        (c.ambient_cover_glow, c.show_mini_spectrum, c.immersive_mode)
    });
    let mut backdrop_items: Vec<Entry> = [
        (None, "跟随全局"),
        (Some(BackdropPreference::Acrylic), "Acrylic 亚克力"),
        (Some(BackdropPreference::Mica), "Mica 云母"),
        (Some(BackdropPreference::MicaAlt), "MicaAlt 深云母"),
        (Some(BackdropPreference::Solid), "纯色底板"),
    ]
    .into_iter()
    .map(|(pref, label)| {
        Entry::command(
            label.into(),
            None,
            Choice::SetDesktopCardBackdrop(card_id.to_owned(), pref),
            backdrop == pref,
        )
    })
    .collect();
    backdrop_items.extend([
        Entry::Separator,
        Entry::command(
            "柔和封面流光底纹".into(),
            None,
            Choice::ToggleDesktopCardAmbientGlow(card_id.to_owned()),
            ambient,
        ),
        Entry::command(
            "迷你律动频谱".into(),
            None,
            Choice::ToggleDesktopCardMiniSpectrum(card_id.to_owned()),
            mini_spec,
        ),
        Entry::command(
            "沉浸模式".into(),
            None,
            Choice::ToggleDesktopCardImmersive(card_id.to_owned()),
            immersive,
        ),
    ]);

    vec![
        Entry::command(
            if pinned {
                "取消置顶".into()
            } else {
                "置顶卡片".into()
            },
            Some(IconId::Pin),
            Choice::ToggleDesktopCardPinned(card_id.to_owned()),
            pinned,
        ),
        Entry::command(
            if show_lyrics {
                "隐藏歌词".into()
            } else {
                "显示歌词".into()
            },
            Some(IconId::Lyrics),
            Choice::ToggleDesktopCardLyrics(card_id.to_owned()),
            show_lyrics,
        ),
        Entry::submenu(
            "卡片外观与流光底纹".into(),
            Some(IconId::Palette),
            backdrop_items,
        ),
        Entry::command(
            "重置默认尺寸".into(),
            Some(IconId::Refresh),
            Choice::ResetDesktopCardSize(card_id.to_owned()),
            false,
        ),
        Entry::Separator,
        Entry::submenu(
            labels.get(0),
            Some(IconId::Layers),
            ensure_sources(labels, data.sources),
        ),
        media_edit_entry(
            labels,
            EditTarget::DesktopCard(card_id.to_owned()),
            edit_mode,
        ),
        Entry::command(
            labels.get(2),
            Some(IconId::Settings),
            Choice::Settings,
            false,
        ),
        Entry::Separator,
        Entry::command(
            "关闭桌面媒体卡".into(),
            Some(IconId::Close),
            Choice::CloseComponent(ComponentToggle::DesktopMediaCard),
            false,
        ),
    ]
}

/// 8. 桌面计时卡右键。
pub(super) fn build_desktop_timer_card_entries(
    settings: &Settings,
    snapshot: &TimerSnapshot,
    card_id: &str,
) -> Vec<Entry> {
    let pinned = card_placement(settings, card_id).is_some_and(|c| c.pinned);
    let is_pomodoro = matches!(snapshot.mode, TimerMode::Pomodoro(_));
    let mut items = vec![
        timer_toggle_entry(snapshot),
        Entry::command(
            "复位计时器".into(),
            Some(IconId::Refresh),
            Choice::TimerAction(TimerAction::Reset),
            false,
        ),
        Entry::submenu(
            "快捷时长".into(),
            Some(IconId::Timer),
            timer_quick_duration_entries(),
        ),
        Entry::submenu(
            "切换模式".into(),
            Some(IconId::Repeat),
            timer_mode_entries(&settings.timer, snapshot),
        ),
    ];
    if is_pomodoro {
        items.push(Entry::command(
            "跳过当前阶段".into(),
            Some(IconId::Next),
            Choice::TimerAction(TimerAction::SkipPhase),
            false,
        ));
    }
    items.extend([
        Entry::command(
            if pinned {
                "取消置顶".into()
            } else {
                "置顶卡片".into()
            },
            Some(IconId::Pin),
            Choice::ToggleDesktopCardPinned(card_id.to_owned()),
            pinned,
        ),
        Entry::command(
            "重置默认尺寸".into(),
            Some(IconId::Refresh),
            Choice::ResetDesktopCardSize(card_id.to_owned()),
            false,
        ),
        Entry::Separator,
        Entry::command(
            "设置".into(),
            Some(IconId::Settings),
            Choice::OpenTimerSettings,
            false,
        ),
        Entry::Separator,
        Entry::command(
            "关闭桌面计时卡".into(),
            Some(IconId::Close),
            Choice::CloseComponent(ComponentToggle::DesktopTimerCard),
            false,
        ),
    ]);
    items
}

/// 将 UTF-8 文本写入 Windows 系统剪贴板（`CF_UNICODETEXT`）。
pub(super) fn copy_text_to_clipboard(text: &str) -> bool {
    use windows::Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL},
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        },
    };
    const CF_UNICODETEXT_FMT: u32 = 13;
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = utf16.len() * size_of::<u16>();
    // SAFETY: 仅写入当前线程剪贴板内存，成功转移所有权给系统，失败时手动释放。
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let Ok(hmem): Result<HGLOBAL, _> = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(hmem).cast::<u16>();
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
        let _ = GlobalUnlock(hmem);
        let ok = SetClipboardData(CF_UNICODETEXT_FMT, Some(HANDLE(hmem.0))).is_ok();
        if !ok {
            let _ = GlobalFree(Some(hmem));
        }
        let _ = CloseClipboard();
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_contract::settings::Language;

    fn has_forbidden_global_ops(entries: &[Entry]) -> bool {
        entries.iter().any(|entry| match entry {
            Entry::Command { choice, .. } => matches!(
                choice,
                Choice::Exit
                    | Choice::Restart
                    | Choice::Reload
                    | Choice::OpenLogs
                    | Choice::ExportDiagnostics
            ),
            Entry::Submenu { entries, .. } => has_forbidden_global_ops(entries),
            _ => false,
        })
    }

    fn contains_choice(entries: &[Entry], pred: impl Fn(&Choice) -> bool + Copy) -> bool {
        entries.iter().any(|entry| match entry {
            Entry::Command { choice, .. } => pred(choice),
            Entry::Submenu { entries, .. } => contains_choice(entries, pred),
            _ => false,
        })
    }

    #[test]
    fn tray_context_owns_all_global_ops_and_component_toggles() {
        let labels = Labels::new(Language::ZhHans);
        let entries = build_tray_context_entries(
            &labels,
            MenuContextData::default(),
            &QuickLaunchSettings::default(),
            false,
        );
        assert!(contains_choice(&entries, |c| matches!(c, Choice::Exit)));
        assert!(contains_choice(&entries, |c| matches!(c, Choice::Restart)));
        assert!(contains_choice(&entries, |c| matches!(c, Choice::Reload)));
        assert!(contains_choice(&entries, |c| matches!(c, Choice::OpenLogs)));
        assert!(contains_choice(&entries, |c| {
            matches!(c, Choice::ExportDiagnostics)
        }));
        assert!(contains_choice(&entries, |c| {
            matches!(c, Choice::OpenAudioControl)
        }));
        for target in [
            ComponentToggle::MediaBar,
            ComponentToggle::TimerIsland,
            ComponentToggle::MetricsIsland,
            ComponentToggle::DesktopMediaCard,
            ComponentToggle::DesktopTimerCard,
        ] {
            assert!(contains_choice(&entries, |c| {
                matches!(c, Choice::ToggleComponent(t) if *t == target)
            }));
        }
    }

    #[test]
    fn component_menus_never_expose_global_ops_and_always_offer_close() {
        let labels = Labels::new(Language::ZhHans);
        let quick = QuickLaunchSettings::default();
        let settings = Settings::default();
        let timer_snap = TimerSnapshot::default();

        let cases = [
            (
                "MediaSpectrum",
                build_media_spectrum_entries(&labels, MenuContextData::default(), false),
                ComponentToggle::MediaBar,
            ),
            (
                "MediaLyrics",
                build_media_lyrics_entries(&labels, MenuContextData::default(), false),
                ComponentToggle::MediaBar,
            ),
            (
                "MediaGeneral",
                build_media_general_entries(&labels, MenuContextData::default(), &quick, false),
                ComponentToggle::MediaBar,
            ),
            (
                "Timer",
                build_timer_island_entries(&settings.timer, &timer_snap, false),
                ComponentToggle::TimerIsland,
            ),
            (
                "Metrics",
                build_metrics_island_entries(&settings.metrics, false),
                ComponentToggle::MetricsIsland,
            ),
            (
                "DesktopMediaCard",
                build_desktop_media_card_entries(
                    &labels,
                    MenuContextData::default(),
                    "media_card",
                    false,
                ),
                ComponentToggle::DesktopMediaCard,
            ),
            (
                "DesktopTimerCard",
                build_desktop_timer_card_entries(&settings, &timer_snap, "timer_card"),
                ComponentToggle::DesktopTimerCard,
            ),
        ];

        for (name, entries, expected_close) in cases {
            assert!(
                !has_forbidden_global_ops(&entries),
                "{name} menu must NOT contain Exit/Restart/Reload/Logs/Diagnostics"
            );
            assert!(
                contains_choice(&entries, |c| {
                    matches!(c, Choice::CloseComponent(t) if *t == expected_close)
                }),
                "{name} menu must end with CloseComponent({expected_close:?})"
            );
        }
    }
}
