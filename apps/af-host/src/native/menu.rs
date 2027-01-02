//! 菜单读取与命令均在媒体栏后台运行时执行。

use std::{
    collections::HashMap,
    path::Path,
    process::Child,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use super::{
    overlays::{
        audio_shared::{
            AppIconBitmap, AppMixerItem, AudioControlSnapshot, AudioDeviceItem, BatteryBadge,
            SpatialDisplayState, match_bluetooth_battery,
        },
        compact_audio::CompactAudioMode,
        surface::PopupPlacement,
    },
    quick_launch,
};
use af_audio::{
    device::Direction,
    routing::{Role, Route},
    volume::Application,
};
use af_client::query_async;
use af_contract::{
    Command, Reply,
    audio::{BatteryLevel, ReadState, SpatialState},
    input::ClickAction,
    media::{MediaSnapshot, MediaTarget},
    settings::{
        BackdropPreference, Language, LyricWordEffect, Mode, Mutation, PreferenceChanges,
        QuickLaunchSettings, Settings, SpectrumColorMode, SpectrumStyle, quick_launch_name,
    },
};
use af_skin::IconId;
use windows::Win32::Foundation::POINT;

use super::menu_builders::{
    MenuContextData, build_desktop_media_card_entries, build_desktop_timer_card_entries,
    build_media_general_entries, build_media_lyrics_entries, build_media_spectrum_entries,
    build_metrics_island_entries, build_timer_island_entries, build_tray_context_entries,
    copy_text_to_clipboard,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ComponentToggle {
    MediaBar,
    TimerIsland,
    MetricsIsland,
    DesktopMediaCard,
    DesktopTimerCard,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Panel {
    Context,
    TrayContext,
    Tray,
    MediaSpectrum,
    MediaLyrics,
    MediaGeneral,
    Audio(Option<Direction>),
    Applications,
    QuickLaunch,
    Timer,
    Metrics,
    DesktopMediaCard,
    DesktopTimerCard,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum EditTarget {
    Taskbar,
    TaskbarTimer,
    TaskbarMetrics,
    DesktopCard(String),
}

pub(super) struct Origin {
    pub hwnd: u64,
    pub generation: u64,
    pub control: Option<accesskit::NodeId>,
    pub note: Option<quick_launch::Note>,
}

pub(super) struct Request {
    pub serial: u64,
    pub point: POINT,
    pub placement: Option<PopupPlacement>,
    pub host: Option<Origin>,
    pub panel: Panel,
    pub edit_target: EditTarget,
    pub edit_mode: bool,
}

pub(super) enum Entry {
    Command {
        label: String,
        icon: Option<IconId>,
        choice: Choice,
        checked: bool,
    },
    Submenu {
        label: String,
        icon: Option<IconId>,
        entries: Vec<Entry>,
    },
    Disabled {
        label: String,
        icon: Option<IconId>,
    },
    Separator,
}

impl Entry {
    pub(super) fn command(
        label: String,
        icon: Option<IconId>,
        choice: Choice,
        checked: bool,
    ) -> Self {
        Self::Command {
            label,
            icon,
            choice,
            checked,
        }
    }

    pub(super) fn submenu(label: String, icon: Option<IconId>, entries: Vec<Entry>) -> Self {
        Self::Submenu {
            label,
            icon,
            entries,
        }
    }

    pub(super) fn disabled(label: String, icon: Option<IconId>) -> Self {
        Self::Disabled { label, icon }
    }
}

pub(super) enum Choice {
    Run(Command),
    OpenAudioControl,
    ToggleComponent(ComponentToggle),
    CloseComponent(ComponentToggle),
    SetSpectrumStyle(SpectrumStyle),
    SetSpectrumColorMode(SpectrumColorMode),
    SetLyricWordEffect(LyricWordEffect),
    ToggleLyricsTranslation,
    ToggleLyricsRomanization,
    ToggleLyricsSimplified,
    HideMediaUnit(af_components::Unit),
    CopyTrackTitle(String),
    ToggleDesktopCardPinned(String),
    ToggleDesktopCardLyrics(String),
    ToggleDesktopCardAmbientGlow(String),
    ToggleDesktopCardMiniSpectrum(String),
    ToggleDesktopCardImmersive(String),
    SetDesktopCardBackdrop(String, Option<BackdropPreference>),
    ResetDesktopCardSize(String),
    TimerAction(af_contract::timer::Action),
    ToggleTimerDesktopCard,
    OpenTimerSettings,
    SetMetricsMode(af_contract::settings::MetricsLayoutMode),
    SetMetricsStyle(af_contract::settings::MetricsVisualStyle),
    ToggleMetricKind(af_contract::settings::MetricKind),
    OpenMetricsSettings,
    ToggleTaskbarEdit,
    ToggleTaskbarTimerEdit,
    ToggleTaskbarMetricsEdit,
    ToggleCardEdit(String),
    Settings,
    Reload,
    Restart,
    OpenLogs,
    ExportDiagnostics,
    Exit,
    Launch(quick_launch::Launch),
}

pub(super) enum Job {
    Open(Request),
    RefreshAudioSnapshot,
    ReadAppRoutes {
        instance_id: String,
        application_id: String,
    },
    Execute(Choice),
    ReadTrayTheme,
}

pub(super) enum Result {
    Show(Request, Vec<Entry>),
    ShowCompactAudio(Request, CompactAudioMode, Box<AudioControlSnapshot>),
    ShowAudioControl(Request, Box<AudioControlSnapshot>),
    UpdateAudioSnapshot(Box<AudioControlSnapshot>),
    AppRouteReadback {
        application_id: String,
        direction: Direction,
        endpoint_id: Option<String>,
        status: Option<String>,
    },
    TrayTheme(bool),
    Exit,
    Restart,
}

pub(super) async fn work(
    mut requests: tokio::sync::mpsc::Receiver<Job>,
    output: mpsc::SyncSender<Result>,
) {
    let mut settings_window: Option<Child> = None;
    let mut icon_cache: HashMap<String, Option<AppIconBitmap>> = HashMap::new();
    let export_inflight = Arc::new(AtomicBool::new(false));
    while let Some(job) = requests.recv().await {
        match job {
            Job::ReadTrayTheme => {
                if let Some(light) = tokio::task::spawn_blocking(system_light_theme)
                    .await
                    .ok()
                    .flatten()
                {
                    let _ = output.try_send(Result::TrayTheme(light));
                }
            }
            Job::Open(mut request) => {
                let settings = match query_async(Command::SettingsGet).await {
                    Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })) => snapshot.current,
                    _ => Settings::default(),
                };
                let language = settings.application.language;
                let tray_click = settings.interaction.bindings.tray_click;
                let quick = settings.components.quick_launch.clone();
                if matches!(request.panel, Panel::Tray) {
                    request.panel = match tray_click {
                        ClickAction::ContextMenu => Panel::TrayContext,
                        // 完整媒体面板暂时下线：旧配置安全回落至托盘「音频控制」聚合弹窗。
                        ClickAction::AudioControl | ClickAction::OpenFullPanel => {
                            Panel::Audio(None)
                        }
                        ClickAction::ApplicationVolume => Panel::Applications,
                        ClickAction::InputDevice => Panel::Audio(Some(Direction::Input)),
                        ClickAction::OutputDevice => Panel::Audio(Some(Direction::Output)),
                        ClickAction::QuickLaunch => Panel::QuickLaunch,
                        ClickAction::OpenSettings => {
                            settings_window = launch_settings(settings_window).await;
                            continue;
                        }
                        ClickAction::TogglePlayback => {
                            toggle().await;
                            continue;
                        }
                        _ => continue,
                    };
                }
                let labels = Labels::new(language);
                match request.panel {
                    Panel::Audio(None) => {
                        let snapshot = fetch_audio_control_snapshot(&labels, &mut icon_cache).await;
                        let _ =
                            output.try_send(Result::ShowAudioControl(request, Box::new(snapshot)));
                    }
                    Panel::Audio(Some(Direction::Output)) => {
                        let snapshot = fetch_audio_control_snapshot(&labels, &mut icon_cache).await;
                        let _ = output.try_send(Result::ShowCompactAudio(
                            request,
                            CompactAudioMode::OutputDevice,
                            Box::new(snapshot),
                        ));
                    }
                    Panel::Audio(Some(Direction::Input)) => {
                        let snapshot = fetch_audio_control_snapshot(&labels, &mut icon_cache).await;
                        let _ = output.try_send(Result::ShowCompactAudio(
                            request,
                            CompactAudioMode::InputDevice,
                            Box::new(snapshot),
                        ));
                    }
                    Panel::Applications => {
                        let snapshot = fetch_audio_control_snapshot(&labels, &mut icon_cache).await;
                        let _ = output.try_send(Result::ShowCompactAudio(
                            request,
                            CompactAudioMode::AppVolume,
                            Box::new(snapshot),
                        ));
                    }
                    Panel::TrayContext => {
                        let data = fetch_menu_context_data(settings, false).await;
                        let entries =
                            build_tray_context_entries(&labels, data, &quick, request.edit_mode);
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::MediaSpectrum => {
                        let data = fetch_menu_context_data(settings, false).await;
                        let entries =
                            build_media_spectrum_entries(&labels, data, request.edit_mode);
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::MediaLyrics => {
                        let data = fetch_menu_context_data(settings, false).await;
                        let entries = build_media_lyrics_entries(&labels, data, request.edit_mode);
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::MediaGeneral | Panel::Context => {
                        let data = fetch_menu_context_data(settings, false).await;
                        let entries =
                            build_media_general_entries(&labels, data, &quick, request.edit_mode);
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::QuickLaunch => {
                        let entries = launch_items(
                            &labels,
                            &quick,
                            request
                                .host
                                .as_ref()
                                .and_then(|origin| origin.note.as_ref()),
                        );
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::Timer => {
                        let data = fetch_menu_context_data(settings, true).await;
                        let entries = build_timer_island_entries(
                            &data.settings.timer,
                            &data.timer_snapshot,
                            request.edit_mode,
                        );
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::Metrics => {
                        let entries =
                            build_metrics_island_entries(&settings.metrics, request.edit_mode);
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::DesktopMediaCard => {
                        let card_id = match &request.edit_target {
                            EditTarget::DesktopCard(id) => id.clone(),
                            _ => "media_card".to_owned(),
                        };
                        let data = fetch_menu_context_data(settings, false).await;
                        let entries = build_desktop_media_card_entries(
                            &labels,
                            data,
                            &card_id,
                            request.edit_mode,
                        );
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::DesktopTimerCard => {
                        let card_id = match &request.edit_target {
                            EditTarget::DesktopCard(id) => id.clone(),
                            _ => "timer_card".to_owned(),
                        };
                        let data = fetch_menu_context_data(settings, true).await;
                        let entries = build_desktop_timer_card_entries(
                            &data.settings,
                            &data.timer_snapshot,
                            &card_id,
                        );
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::Tray => unreachable!(),
                }
            }
            Job::RefreshAudioSnapshot => {
                let labels = Labels::new(Language::System);
                let snapshot = fetch_audio_control_snapshot(&labels, &mut icon_cache).await;
                let _ = output.try_send(Result::UpdateAudioSnapshot(Box::new(snapshot)));
            }
            Job::ReadAppRoutes {
                instance_id,
                application_id,
            } => {
                let (out_res, in_res) = tokio::join!(
                    query_async(Command::AudioApplicationRoute {
                        instance_id: instance_id.clone(),
                        application_id: application_id.clone(),
                        direction: Direction::Output,
                        choice: None,
                    }),
                    query_async(Command::AudioApplicationRoute {
                        instance_id,
                        application_id: application_id.clone(),
                        direction: Direction::Input,
                        choice: None,
                    }),
                );
                for (direction, res) in [(Direction::Output, out_res), (Direction::Input, in_res)] {
                    let (endpoint_id, status) = match res {
                        Ok(Ok(Reply::AudioApplicationRouted { result })) => match result.route {
                            Some(Route::FollowDefault) => (None, None),
                            Some(Route::Endpoint { id }) => (Some(id), None),
                            Some(Route::Mixed) => (None, Some("多进程路由不一致".to_owned())),
                            None => match result.status {
                                af_audio::device::Status::Unsupported => {
                                    (None, Some("当前系统不支持单应用路由".to_owned()))
                                }
                                af_audio::device::Status::Unavailable => {
                                    (None, Some("未检测到活跃会话".to_owned()))
                                }
                                _ => (None, None),
                            },
                        },
                        _ => (None, Some("读取应用路由失败".to_owned())),
                    };
                    let _ = output.try_send(Result::AppRouteReadback {
                        application_id: application_id.clone(),
                        direction,
                        endpoint_id,
                        status,
                    });
                }
            }
            Job::Execute(Choice::Run(command)) => match query_async(command).await {
                Ok(Ok(_)) => {}
                Ok(Err(failure)) => {
                    af_diagnostics::warning(failure.code().as_str(), "menu_rejected")
                }
                Err(_) => af_diagnostics::warning("AF-IPC-004", "menu_unavailable"),
            },
            Job::Execute(Choice::SetSpectrumStyle(style)) => {
                update_media_bar_from_menu(move |mb| mb.spectrum_style = style).await;
            }
            Job::Execute(Choice::SetSpectrumColorMode(mode)) => {
                update_media_bar_from_menu(move |mb| mb.spectrum_color_mode = mode).await;
            }
            Job::Execute(Choice::SetLyricWordEffect(preset)) => {
                update_media_bar_from_menu(move |mb| mb.apply_lyric_effect_preset(preset)).await;
            }
            Job::Execute(Choice::ToggleLyricsTranslation) => {
                update_media_bar_from_menu(|mb| mb.lyrics_translation = !mb.lyrics_translation)
                    .await;
            }
            Job::Execute(Choice::ToggleLyricsRomanization) => {
                update_media_bar_from_menu(|mb| mb.lyrics_romanization = !mb.lyrics_romanization)
                    .await;
            }
            Job::Execute(Choice::ToggleLyricsSimplified) => {
                update_media_bar_from_menu(|mb| mb.lyrics_simplified = !mb.lyrics_simplified).await;
            }
            Job::Execute(Choice::HideMediaUnit(unit)) => {
                hide_media_unit_from_menu(unit).await;
            }
            Job::Execute(Choice::CopyTrackTitle(title)) => {
                drop(tokio::task::spawn_blocking(move || {
                    if !copy_text_to_clipboard(&title) {
                        af_diagnostics::warning("AF-HOST-014", "clipboard_copy_failed");
                    }
                }));
            }
            Job::Execute(Choice::ToggleComponent(target)) => {
                set_component_enabled_from_menu(target, None).await;
            }
            Job::Execute(Choice::CloseComponent(target)) => {
                set_component_enabled_from_menu(target, Some(false)).await;
            }
            Job::Execute(Choice::ToggleDesktopCardPinned(card_id)) => {
                update_desktop_card_from_menu(card_id, |c| c.pinned = !c.pinned).await;
            }
            Job::Execute(Choice::ToggleDesktopCardLyrics(card_id)) => {
                update_desktop_card_from_menu(card_id, |c| c.show_lyrics = !c.show_lyrics).await;
            }
            Job::Execute(Choice::ToggleDesktopCardAmbientGlow(card_id)) => {
                update_desktop_card_from_menu(card_id, |c| {
                    c.ambient_cover_glow = !c.ambient_cover_glow;
                })
                .await;
            }
            Job::Execute(Choice::ToggleDesktopCardMiniSpectrum(card_id)) => {
                update_desktop_card_from_menu(card_id, |c| {
                    c.show_mini_spectrum = !c.show_mini_spectrum;
                })
                .await;
            }
            Job::Execute(Choice::ToggleDesktopCardImmersive(card_id)) => {
                update_desktop_card_from_menu(card_id, |c| c.immersive_mode = !c.immersive_mode)
                    .await;
            }
            Job::Execute(Choice::SetDesktopCardBackdrop(card_id, backdrop)) => {
                update_desktop_card_from_menu(card_id, |c| c.backdrop_override = backdrop).await;
            }
            Job::Execute(Choice::ResetDesktopCardSize(card_id)) => {
                let is_timer = card_id == "timer_card";
                update_desktop_card_from_menu(card_id, move |c| {
                    if is_timer {
                        c.width_dip = 268.0;
                        c.height_dip = 196.0;
                    } else {
                        let def = af_contract::settings::DesktopCardPlacement::default();
                        c.width_dip = def.width_dip;
                        c.height_dip = def.height_dip;
                    }
                })
                .await;
            }
            Job::Execute(Choice::TimerAction(action)) => {
                send_timer_action_from_menu(action).await;
            }
            Job::Execute(Choice::ToggleTimerDesktopCard) => {
                toggle_timer_desktop_card_from_menu().await;
            }
            Job::Execute(Choice::OpenTimerSettings)
            | Job::Execute(Choice::OpenMetricsSettings)
            | Job::Execute(Choice::Settings) => {
                settings_window = launch_settings(settings_window).await;
            }
            Job::Execute(Choice::SetMetricsMode(mode)) => {
                update_metrics_from_menu(move |m| m.mode = mode).await;
            }
            Job::Execute(Choice::SetMetricsStyle(style)) => {
                update_metrics_from_menu(move |m| m.style = style).await;
            }
            Job::Execute(Choice::ToggleMetricKind(kind)) => {
                update_metrics_from_menu(move |m| {
                    if let Some(pos) = m.enabled_metrics.iter().position(|&k| k == kind) {
                        if m.enabled_metrics.len() > 1 {
                            m.enabled_metrics.remove(pos);
                        }
                    } else {
                        m.enabled_metrics.push(kind);
                    }
                })
                .await;
            }
            Job::Execute(Choice::Launch(launch)) => launch.execute().await,
            Job::Execute(Choice::OpenLogs) => {
                drop(tokio::task::spawn_blocking(|| {
                    if let Some(path) = af_diagnostics::directory()
                        && af_diagnostics::open_directory(&path).is_err()
                    {
                        af_diagnostics::warning("AF-CRASH-003", "open_failed");
                    }
                }));
            }
            Job::Execute(Choice::ExportDiagnostics) => {
                if export_inflight
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    af_diagnostics::warning("AF-CRASH-002", "export_in_progress");
                    continue;
                }
                let inflight = Arc::clone(&export_inflight);
                drop(tokio::task::spawn_blocking(move || {
                    struct InflightGuard(Arc<AtomicBool>);
                    impl Drop for InflightGuard {
                        fn drop(&mut self) {
                            self.0.store(false, Ordering::Release);
                        }
                    }
                    let _guard = InflightGuard(inflight);
                    match af_diagnostics::export_local() {
                        Ok(path) => {
                            if af_diagnostics::open_directory(&path).is_err() {
                                af_diagnostics::warning("AF-CRASH-003", "open_failed");
                            }
                        }
                        Err(_) => af_diagnostics::warning("AF-CRASH-002", "export_failed"),
                    }
                }));
            }
            Job::Execute(Choice::Exit) => {
                let child = settings_window.take();
                let _ = tokio::task::spawn_blocking(move || terminate_settings_window(child)).await;
                let _ = query_async(Command::Stop).await;
                let exit_tx = output.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = exit_tx.send(Result::Exit);
                })
                .await;
                break;
            }
            Job::Execute(Choice::Restart) => {
                let child = settings_window.take();
                let _ = tokio::task::spawn_blocking(move || terminate_settings_window(child)).await;
                let restart_tx = output.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = restart_tx.send(Result::Restart);
                })
                .await;
                break;
            }
            Job::Execute(Choice::Reload)
            | Job::Execute(Choice::OpenAudioControl)
            | Job::Execute(Choice::ToggleTaskbarEdit)
            | Job::Execute(Choice::ToggleTaskbarTimerEdit)
            | Job::Execute(Choice::ToggleTaskbarMetricsEdit)
            | Job::Execute(Choice::ToggleCardEdit(_)) => unreachable!(),
        }
    }
}

async fn send_timer_action_from_menu(action: af_contract::timer::Action) {
    if let Ok(Ok(Reply::Timer {
        instance_id,
        snapshot,
    })) = query_async(Command::TimerStatus).await
    {
        let _ = query_async(Command::TimerControl {
            instance_id,
            expected_generation: Some(snapshot.generation),
            action,
        })
        .await;
    }
}

async fn toggle_timer_desktop_card_from_menu() {
    if let Ok(Ok(Reply::SettingsSnapshot {
        instance_id,
        snapshot,
    })) = query_async(Command::SettingsGet).await
    {
        let mut timer = snapshot.current.timer;
        timer.show_desktop_card = !timer.show_desktop_card;
        let _ = query_async(Command::SettingsApply {
            instance_id,
            revision: snapshot.revision,
            mutation: Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    timer: Some(timer),
                    ..Default::default()
                }),
            },
        })
        .await;
    }
}

async fn update_metrics_from_menu(
    mutate: impl FnOnce(&mut af_contract::settings::MetricsSettings),
) {
    if let Ok(Ok(Reply::SettingsSnapshot {
        instance_id,
        snapshot,
    })) = query_async(Command::SettingsGet).await
    {
        let mut metrics = snapshot.current.metrics.clone();
        mutate(&mut metrics);
        if metrics != snapshot.current.metrics {
            let _ = query_async(Command::SettingsApply {
                instance_id,
                revision: snapshot.revision,
                mutation: Mutation::SetPreferences {
                    changes: Box::new(PreferenceChanges {
                        metrics: Some(metrics),
                        ..Default::default()
                    }),
                },
            })
            .await;
        }
    }
}

async fn fetch_menu_context_data(settings: Settings, need_timer: bool) -> MenuContextData {
    let media_res = query_async(Command::MediaList).await;
    let (sources, current_track_title) = match media_res {
        Ok(Ok(Reply::MediaList {
            instance_id,
            snapshot,
        })) => {
            let title = snapshot
                .selected()
                .and_then(|s| s.track.as_ref())
                .map(|t| t.title.clone())
                .filter(|t| !t.trim().is_empty());
            (source_items(&instance_id, &snapshot), title)
        }
        _ => (Vec::new(), None),
    };
    let timer_snapshot = if need_timer {
        match query_async(Command::TimerStatus).await {
            Ok(Ok(Reply::Timer { snapshot, .. })) => snapshot,
            _ => af_contract::timer::Snapshot::default(),
        }
    } else {
        af_contract::timer::Snapshot::default()
    };
    MenuContextData {
        settings,
        sources,
        current_track_title,
        timer_snapshot,
    }
}

async fn update_media_bar_from_menu(
    mutate: impl FnOnce(&mut af_contract::settings::MediaBarVisualSettings),
) {
    if let Ok(Ok(Reply::SettingsSnapshot {
        instance_id,
        snapshot,
    })) = query_async(Command::SettingsGet).await
    {
        let mut media_bar = snapshot.current.components.media_bar.clone();
        mutate(&mut media_bar);
        if media_bar != snapshot.current.components.media_bar {
            let _ = query_async(Command::SettingsApply {
                instance_id,
                revision: snapshot.revision,
                mutation: Mutation::SetPreferences {
                    changes: Box::new(PreferenceChanges {
                        media_bar: Some(media_bar),
                        ..Default::default()
                    }),
                },
            })
            .await;
        }
    }
}

async fn hide_media_unit_from_menu(unit: af_components::Unit) {
    let Ok(Ok(Reply::SettingsSnapshot {
        instance_id,
        snapshot,
    })) = query_async(Command::SettingsGet).await
    else {
        return;
    };
    let display_id = snapshot
        .current
        .display
        .layouts
        .iter()
        .find(|e| e.layout.surface.mode() == Mode::Taskbar)
        .map_or_else(|| "primary".to_owned(), |e| e.display_id.clone());
    let mut layout = snapshot
        .current
        .display
        .effective_layout(&display_id, Mode::Taskbar);
    let af_components::Surface::Taskbar { islands } = &mut layout.surface else {
        return;
    };
    let total_visible = islands
        .iter()
        .flat_map(|i| &i.blocks)
        .filter(|b| b.visible)
        .count();
    let matching_visible = islands
        .iter()
        .flat_map(|i| &i.blocks)
        .filter(|b| b.visible && b.unit == unit)
        .count();
    if matching_visible == 0 || total_visible <= matching_visible {
        return;
    }
    for island in islands.iter_mut() {
        for block in &mut island.blocks {
            if block.unit == unit {
                block.visible = false;
            }
        }
    }
    let _ = query_async(Command::SettingsApply {
        instance_id,
        revision: snapshot.revision,
        mutation: Mutation::SetLayout {
            mode: Mode::Taskbar,
            display_id,
            layout: Some(layout),
        },
    })
    .await;
}

async fn set_component_enabled_from_menu(target: ComponentToggle, forced: Option<bool>) {
    let Ok(Ok(Reply::SettingsSnapshot {
        instance_id,
        snapshot,
    })) = query_async(Command::SettingsGet).await
    else {
        return;
    };
    let current = snapshot.current;
    let enable_plugin = |plugins: &mut af_contract::plugins::PluginSettings, id: &str| {
        if let Some(manifest) = af_contract::plugins::builtin_catalog()
            .into_iter()
            .find(|m| m.id == id)
        {
            plugins.set_state(&manifest, true, true);
        }
    };
    let mutation = match target {
        ComponentToggle::MediaBar => {
            let cur = current.display.enabled_modes.contains(&Mode::Taskbar);
            Mutation::SetMode {
                mode: Mode::Taskbar,
                enabled: forced.unwrap_or(!cur),
            }
        }
        ComponentToggle::DesktopMediaCard => {
            let cur = current.display.enabled_modes.contains(&Mode::DesktopCard);
            Mutation::SetMode {
                mode: Mode::DesktopCard,
                enabled: forced.unwrap_or(!cur),
            }
        }
        ComponentToggle::TimerIsland => {
            let cur = current.timer.enabled && current.timer.show_in_taskbar;
            let next = forced.unwrap_or(!cur);
            let mut timer = current.timer;
            let mut plugins = current.plugins;
            timer.show_in_taskbar = next;
            if next && !timer.enabled {
                timer.enabled = true;
                enable_plugin(&mut plugins, "timer");
            }
            Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    timer: Some(timer),
                    plugins: Some(plugins),
                    ..Default::default()
                }),
            }
        }
        ComponentToggle::DesktopTimerCard => {
            let cur = current.timer.enabled && current.timer.show_desktop_card;
            let next = forced.unwrap_or(!cur);
            let mut timer = current.timer;
            let mut plugins = current.plugins;
            timer.show_desktop_card = next;
            if next && !timer.enabled {
                timer.enabled = true;
                enable_plugin(&mut plugins, "timer");
            }
            Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    timer: Some(timer),
                    plugins: Some(plugins),
                    ..Default::default()
                }),
            }
        }
        ComponentToggle::MetricsIsland => {
            let cur = current.metrics.enabled && current.metrics.show_in_taskbar;
            let next = forced.unwrap_or(!cur);
            let mut metrics = current.metrics;
            let mut plugins = current.plugins;
            metrics.show_in_taskbar = next;
            if next && !metrics.enabled {
                metrics.enabled = true;
                enable_plugin(&mut plugins, "metrics");
            }
            Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    metrics: Some(metrics),
                    plugins: Some(plugins),
                    ..Default::default()
                }),
            }
        }
    };
    let _ = query_async(Command::SettingsApply {
        instance_id,
        revision: snapshot.revision,
        mutation,
    })
    .await;
}

async fn update_desktop_card_from_menu(
    card_id: String,
    mutate: impl FnOnce(&mut af_contract::settings::DesktopCardPlacement),
) {
    let Ok(Ok(Reply::SettingsSnapshot {
        instance_id,
        snapshot,
    })) = query_async(Command::SettingsGet).await
    else {
        return;
    };
    let mut cards = snapshot.current.display.desktop_cards;
    let pos = cards.iter().position(|c| c.card_id == card_id);
    if let Some(idx) = pos {
        mutate(&mut cards[idx]);
    } else {
        let mut entry = if card_id == "timer_card" {
            af_contract::settings::DesktopCardPlacement {
                card_id,
                display_id: "primary".into(),
                width_dip: 268.0,
                height_dip: 196.0,
                show_lyrics: false,
                ..Default::default()
            }
        } else {
            af_contract::settings::DesktopCardPlacement {
                card_id,
                ..Default::default()
            }
        };
        mutate(&mut entry);
        cards.push(entry);
    }
    let _ = query_async(Command::SettingsApply {
        instance_id,
        revision: snapshot.revision,
        mutation: Mutation::SetPreferences {
            changes: Box::new(PreferenceChanges {
                desktop_cards: Some(cards),
                ..Default::default()
            }),
        },
    })
    .await;
}

fn terminate_settings_window(child: Option<Child>) {
    let Some(mut child) = child else {
        return;
    };
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    let pid = child.id();
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, WPARAM},
            UI::WindowsAndMessaging::{
                EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
            },
        },
        core::BOOL,
    };
    unsafe extern "system" fn close_owned(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: EnumWindows 同步执行，仅向本菜单拉起的设置进程窗口投递 WM_CLOSE。
        unsafe {
            let pid = data.0 as u32;
            let mut owner = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut owner));
            if owner == pid {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            BOOL(1)
        }
    }
    // SAFETY: 向关联设置进程投递 WM_CLOSE，随后限时等待并在超时时强制终止防孤儿进程。
    unsafe {
        let _ = EnumWindows(Some(close_owned), LPARAM(pid as isize));
    }
    for _ in 0..15 {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

async fn launch_settings(child: Option<Child>) -> Option<Child> {
    tokio::task::spawn_blocking(move || {
        if let Some(mut child) = child
            && matches!(child.try_wait(), Ok(None))
        {
            raise_settings(child.id());
            return Some(child);
        }
        let spawn_result = std::env::current_exe().and_then(|exe| {
            if af_contract::identity::is_unified_executable(&exe) {
                std::process::Command::new(&exe)
                    .arg(af_contract::identity::ROLE_SETTINGS_ARG)
                    .spawn()
            } else {
                std::process::Command::new(exe.with_file_name("af-settings.exe")).spawn()
            }
        });
        match spawn_result {
            Ok(child) => Some(child),
            Err(_) => {
                af_diagnostics::warning("AF-HOST-008", "settings_unavailable");
                None
            }
        }
    })
    .await
    .ok()
    .flatten()
}

pub(super) fn system_light_theme() -> Option<bool> {
    personalize_flag(windows::core::w!("SystemUsesLightTheme"))
}

pub(super) fn system_transparency() -> bool {
    personalize_flag(windows::core::w!("EnableTransparency")).unwrap_or(true)
}

/// 将 Windows DWM `AccentColor`（`0xAABBGGRR` / 小端 `ABGR`）转换为不透明直通 sRGB `Rgba8`。
pub(super) const fn dwm_accent_abgr_to_rgba(abgr: u32) -> af_skin::Rgba8 {
    let [r, g, b, _] = abgr.to_le_bytes();
    [r, g, b, 255]
}

/// 读取系统强调色：优先 `HKCU\Software\Microsoft\Windows\DWM\AccentColor`，
/// 缺失时回退至 `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Accent\AccentColorMenu`。
pub(super) fn system_accent_color() -> Option<af_skin::Rgba8> {
    use windows::{
        Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        core::{PCWSTR, w},
    };
    fn read_dword(subkey: PCWSTR, name: PCWSTR) -> Option<u32> {
        let mut value = 0_u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: 后台只读取一个系统强调色 DWORD，输出缓冲区长度固定。
        unsafe {
            (RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                name,
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut value).cast()),
                Some(&mut size),
            )
            .is_ok()
                && size as usize == size_of::<u32>())
            .then_some(value)
        }
    }
    read_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor"))
        .or_else(|| {
            read_dword(
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
                w!("AccentColorMenu"),
            )
        })
        .map(dwm_accent_abgr_to_rgba)
}

fn personalize_flag(name: windows::core::PCWSTR) -> Option<bool> {
    use windows::{
        Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        core::w,
    };
    let mut value = 0_u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: 后台只读取一个系统外观值，输出缓冲区长度固定。
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
        .is_ok()
        .then_some(value != 0)
    }
}

fn raise_settings(pid: u32) {
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM},
            UI::WindowsAndMessaging::{
                EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE,
                SetForegroundWindow, ShowWindowAsync,
            },
        },
        core::BOOL,
    };
    unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: EnumWindows 同步执行，数据在调用返回前有效。
        unsafe {
            let (pid, result) = &mut *(data.0 as *mut (u32, HWND));
            let mut owner = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut owner));
            if owner == *pid && IsWindowVisible(hwnd).as_bool() {
                *result = hwnd;
                return BOOL(0);
            }
            BOOL(1)
        }
    }
    let mut state = (pid, HWND::default());
    // SAFETY: 仅定位本启动器持有的设置进程窗口，异步恢复最小化窗口。
    unsafe {
        let _ = EnumWindows(Some(find), LPARAM((&raw mut state) as isize));
        if !state.1.is_invalid() {
            if IsIconic(state.1).as_bool() {
                let _ = ShowWindowAsync(state.1, SW_RESTORE);
            }
            let _ = SetForegroundWindow(state.1);
        }
    }
}

async fn toggle() {
    if let Ok(Ok(Reply::MediaList {
        instance_id,
        snapshot,
    })) = query_async(Command::MediaList).await
        && let Some(selected) = snapshot.selected()
    {
        let song = super::media::Song::new(&instance_id, 0, selected);
        if let Some(operation) = song.play_button() {
            let _ = query_async(Command::MediaControl {
                target: song.target(),
                operation,
                position_ms: None,
            })
            .await;
        }
    }
}

pub(super) fn launch_items(
    labels: &Labels,
    quick: &QuickLaunchSettings,
    note: Option<&quick_launch::Note>,
) -> Vec<Entry> {
    let mut entries: Vec<_> = quick
        .entries
        .iter()
        .filter_map(|path| {
            Some(Entry::command(
                quick_launch_name(path)?.to_owned(),
                Some(IconId::QuickLaunch),
                Choice::Launch(quick_launch::Launch {
                    path: path.clone(),
                    note: note.map(|note| note.visible.clone()),
                }),
                note.and_then(|note| note.selected.as_ref()) == Some(path),
            ))
        })
        .collect();
    if entries.is_empty() {
        entries.push(Entry::disabled(labels.get(15), None));
    } else {
        entries.push(Entry::Separator);
    }
    entries.push(Entry::command(
        labels.get(2),
        Some(IconId::Palette),
        Choice::Settings,
        false,
    ));
    entries
}

fn source_items(instance: &str, snapshot: &MediaSnapshot) -> Vec<Entry> {
    snapshot
        .sessions
        .iter()
        .map(|session| {
            let selected = snapshot
                .selected()
                .is_some_and(|selected| selected.key == session.key);
            let label = session
                .track
                .as_ref()
                .filter(|track| !track.title.trim().is_empty())
                .map_or_else(
                    || session.source_id.clone(),
                    |track| format!("{} · {}", track.title, session.source_id),
                );
            let target = MediaTarget {
                instance_id: instance.into(),
                key: session.key.clone(),
                generation: session.generation,
            };
            Entry::command(
                label,
                None,
                Choice::Run(Command::MediaSelect { target }),
                selected,
            )
        })
        .collect()
}

async fn fetch_audio_control_snapshot(
    labels: &Labels,
    icon_cache: &mut HashMap<String, Option<AppIconBitmap>>,
) -> AudioControlSnapshot {
    let (media_res, devices_res, sessions_res, apps_res, bt_res) = tokio::join!(
        query_async(Command::MediaList),
        query_async(Command::AudioDevices),
        query_async(Command::AudioSessions),
        query_async(Command::AudioApplications),
        query_async(Command::AudioBluetoothDevices),
    );

    let active_media_source = match media_res {
        Ok(Ok(Reply::MediaList { snapshot, .. })) => snapshot
            .selected()
            .map(|s| s.source_id.to_ascii_lowercase()),
        _ => None,
    };

    let mut instance_id = String::new();
    let mut bt_levels: Vec<(String, BatteryBadge)> = Vec::new();
    if let Ok(Ok(Reply::AudioBluetoothDevices {
        instance_id: bt_inst,
        devices: bt_devices,
    })) = bt_res
    {
        if instance_id.is_empty() {
            instance_id = bt_inst.clone();
        }
        let connected: Vec<_> = bt_devices
            .into_iter()
            .filter(|dev| dev.connected)
            .take(6)
            .collect();
        for dev in connected {
            let fut = query_async(Command::AudioBluetoothBattery {
                instance_id: bt_inst.clone(),
                device_id: dev.id.clone(),
            });
            if let Ok(Ok(Ok(Reply::AudioBluetoothBattery {
                device,
                level:
                    BatteryLevel::Available {
                        percent, charging, ..
                    },
            }))) = tokio::time::timeout(Duration::from_millis(450), fut).await
            {
                bt_levels.push((device.name, BatteryBadge { percent, charging }));
            }
        }
    }

    let mut output_devices = Vec::new();
    let mut input_devices = Vec::new();
    if let Ok(Ok(Reply::AudioDevices {
        instance_id: dev_inst,
        snapshot,
    })) = devices_res
        && snapshot.state != ReadState::Stale
    {
        if instance_id.is_empty() {
            instance_id = dev_inst;
        }
        for dev in snapshot.items {
            let name = dev.name.clone().unwrap_or_else(|| dev.id.clone());
            let battery = match_bluetooth_battery(&name, &bt_levels);
            let item = AudioDeviceItem {
                id: dev.id,
                name,
                direction: dev.direction,
                is_default: dev.default_roles.contains(&Role::Multimedia),
                bluetooth_battery: battery,
            };
            match item.direction {
                Direction::Output => output_devices.push(item),
                Direction::Input => input_devices.push(item),
            }
        }
    }

    let spatial = if !instance_id.is_empty()
        && let Some(default_out) = output_devices.iter().find(|d| d.is_default)
    {
        let fut = query_async(Command::AudioSpatial {
            instance_id: instance_id.clone(),
            endpoint_id: default_out.id.clone(),
        });
        match tokio::time::timeout(Duration::from_millis(450), fut).await {
            Ok(Ok(Ok(Reply::AudioSpatial { state }))) => match state {
                SpatialState::Unsupported => SpatialDisplayState::Unsupported,
                SpatialState::Off => SpatialDisplayState::Off,
                SpatialState::Active { name, format_id } => {
                    SpatialDisplayState::Active(name.unwrap_or(format_id))
                }
            },
            _ => SpatialDisplayState::Unavailable,
        }
    } else {
        SpatialDisplayState::Unavailable
    };

    let routable_map: HashMap<String, (bool, bool)> = match apps_res {
        Ok(Ok(Reply::AudioApplications {
            instance_id: app_inst,
            snapshot,
        })) if snapshot.state != ReadState::Stale => {
            if instance_id.is_empty() {
                instance_id = app_inst;
            }
            snapshot
                .items
                .into_iter()
                .map(|app| (app.id, (app.output, app.input)))
                .collect()
        }
        _ => HashMap::new(),
    };

    let mut applications = Vec::new();
    let mut missing_icons: Vec<(usize, String)> = Vec::new();
    if let Ok(Ok(Reply::AudioSessions {
        instance_id: sess_inst,
        snapshot,
    })) = sessions_res
        && snapshot.state != ReadState::Stale
    {
        if instance_id.is_empty() {
            instance_id = sess_inst;
        }
        for app in snapshot.items {
            let (name, exe_path) = match &app.application {
                Application::SystemSounds => (labels.get(13), None),
                Application::Executable { path } => (
                    Path::new(path)
                        .file_stem()
                        .and_then(|name| name.to_str())
                        .unwrap_or("?")
                        .to_owned(),
                    Some(path.clone()),
                ),
                Application::Package { id } => {
                    (id.split('!').next().unwrap_or(id).to_owned(), None)
                }
                Application::Process { pid, .. } => (format!("PID {pid}"), None),
            };
            let is_current_media = active_media_source.as_deref().is_some_and(|src| {
                let needle = src
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(src)
                    .trim_end_matches(".exe");
                if needle.is_empty() {
                    return false;
                }
                match &app.application {
                    Application::Executable { path } => path.to_ascii_lowercase().contains(needle),
                    Application::Package { id } => id.to_ascii_lowercase().contains(needle),
                    _ => false,
                }
            });
            let (routable_output, routable_input) =
                if matches!(app.application, Application::SystemSounds) {
                    (false, false)
                } else if let Some(&(out_ok, in_ok)) = routable_map.get(&app.id) {
                    (out_ok, in_ok)
                } else if routable_map.is_empty() {
                    (true, true)
                } else {
                    (false, false)
                };
            let icon = exe_path.as_deref().and_then(|p| {
                if let Some(cached) = icon_cache.get(p) {
                    cached.clone()
                } else {
                    missing_icons.push((applications.len(), p.to_owned()));
                    None
                }
            });
            applications.push(AppMixerItem {
                id: app.id,
                name,
                icon,
                volume_percent: app.volume_percent.min(100),
                muted: app.muted,
                is_current_media,
                routable_output,
                routable_input,
                routed_output_id: None,
                routed_input_id: None,
                route_status: None,
            });
        }
    }

    if !missing_icons.is_empty() {
        let extracted = tokio::task::spawn_blocking(move || {
            missing_icons
                .into_iter()
                .map(|(idx, path)| {
                    let bmp = quick_launch::extract_icon_rgba(&path).map(|icon| AppIconBitmap {
                        pixels: icon.pixels,
                        size: icon.size,
                    });
                    (idx, path, bmp)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        if icon_cache.len() > 128 {
            icon_cache.clear();
        }
        for (idx, path, bmp) in extracted {
            if let Some(app) = applications.get_mut(idx) {
                app.icon = bmp.clone();
            }
            icon_cache.insert(path, bmp);
        }
    }

    AudioControlSnapshot {
        instance_id,
        output_devices,
        input_devices,
        spatial,
        applications,
    }
}

pub(super) struct Labels(usize);

impl Labels {
    pub(super) fn new(language: Language) -> Self {
        Self(match language {
            Language::ZhHans => 0,
            Language::ZhHant => 1,
            Language::En => 2,
            Language::Vi => 3,
            Language::System => super::controls::system_locale(),
        })
    }

    pub(super) fn spectrum_style(&self, style: SpectrumStyle) -> &'static str {
        let idx = match style {
            SpectrumStyle::Bars => 0,
            SpectrumStyle::Area => 1,
            SpectrumStyle::Waveform => 2,
            SpectrumStyle::MirroredBars => 3,
            SpectrumStyle::Dots => 4,
            SpectrumStyle::SiriWave => 5,
            SpectrumStyle::SegmentShadow => 6,
            SpectrumStyle::MatrixLed => 7,
            SpectrumStyle::VfdMeter => 8,
        };
        [
            [
                "条形",
                "平滑面积",
                "中心波形",
                "镜像柱",
                "跳动圆点",
                "Siri 丝绸波纹",
                "EP-133 暗影段码",
                "Nothing 点阵 LED",
                "VFD 复古荧光",
            ],
            [
                "條形",
                "平滑面積",
                "中心波形",
                "鏡像柱",
                "跳動圓點",
                "Siri 絲綢波紋",
                "EP-133 暗影段碼",
                "Nothing 點陣 LED",
                "VFD 復古螢光",
            ],
            [
                "Bars",
                "Area",
                "Waveform",
                "Mirrored Bars",
                "Dots",
                "Siri Wave",
                "EP-133 Segments",
                "Nothing Matrix LED",
                "VFD Meter",
            ],
            [
                "Cột",
                "Vùng",
                "Dạng sóng",
                "Cột đối xứng",
                "Chấm nhảy",
                "Sóng lụa Siri",
                "Đoạn bóng EP-133",
                "LED ma trận Nothing",
                "Đèn huỳnh quang VFD",
            ],
        ][self.0][idx]
    }

    pub(super) fn get(&self, key: usize) -> String {
        [
            [
                "切换媒体来源",
                "重载任务栏宿主",
                "设置",
                "退出",
                "输出设备",
                "输入设备",
                "暂无可用项目",
                "Windows 声音设置",
                "应用音量",
                "静音",
                "取消静音",
                "降低音量 5%",
                "提高音量 5%",
                "系统声音",
                "快速启动",
                "请在设置中添加播放器",
                "诊断",
                "打开日志目录",
                "脱敏日志与版本信息，仅本机保存，上限 20 MiB",
                "确认导出诊断信息",
                "频谱样式",
                "进入布局编辑",
                "退出布局编辑",
                "重启 AF-Desktop",
            ],
            [
                "切換媒體來源",
                "重新載入工作列宿主",
                "設定",
                "結束",
                "輸出裝置",
                "輸入裝置",
                "目前無可用項目",
                "Windows 音效設定",
                "應用程式音量",
                "靜音",
                "取消靜音",
                "降低音量 5%",
                "提高音量 5%",
                "系統音效",
                "快速啟動",
                "請在設定中新增播放器",
                "診斷",
                "開啟日誌目錄",
                "去識別日誌與版本資訊，僅儲存於本機，上限 20 MiB",
                "確認匯出診斷資訊",
                "頻譜樣式",
                "進入配置編輯",
                "退出配置編輯",
                "重啟 AF-Desktop",
            ],
            [
                "Switch media source",
                "Reload taskbar host",
                "Settings",
                "Exit",
                "Output devices",
                "Input devices",
                "No items available",
                "Windows sound settings",
                "App volume",
                "Mute",
                "Unmute",
                "Volume down 5%",
                "Volume up 5%",
                "System sounds",
                "Quick launch",
                "Add players in Settings",
                "Diagnostics",
                "Open Logs Folder",
                "Local redacted logs and version information, up to 20 MiB",
                "Confirm Diagnostic Export",
                "Spectrum style",
                "Enter layout editing",
                "Exit layout editing",
                "Restart AF-Desktop",
            ],
            [
                "Chuyển nguồn phát",
                "Tải lại thanh tác vụ",
                "Cài đặt",
                "Thoát",
                "Thiết bị đầu ra",
                "Thiết bị đầu vào",
                "Không có mục khả dụng",
                "Cài đặt âm thanh Windows",
                "Âm lượng ứng dụng",
                "Tắt tiếng",
                "Bật tiếng",
                "Giảm âm lượng 5%",
                "Tăng âm lượng 5%",
                "Âm thanh hệ thống",
                "Khởi chạy nhanh",
                "Thêm trình phát trong Cài đặt",
                "Chẩn đoán",
                "Mở thư mục nhật ký",
                "Nhật ký đã ẩn dữ liệu và thông tin phiên bản, tối đa 20 MiB",
                "Xác nhận xuất chẩn đoán",
                "Kiểu phổ âm thanh",
                "Vào chỉnh sửa bố cục",
                "Thoát chỉnh sửa bố cục",
                "Khởi động lại AF-Desktop",
            ],
        ][self.0][key]
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::dwm_accent_abgr_to_rgba;

    #[test]
    fn dwm_accent_decodes_abgr_to_opaque_rgba() {
        assert_eq!(
            dwm_accent_abgr_to_rgba(0xFF_D7_78_00),
            [0x00, 0x78, 0xD7, 255]
        );
        assert_eq!(
            dwm_accent_abgr_to_rgba(0xFF9F_7464),
            [0x64, 0x74, 0x9F, 255]
        );
        assert_eq!(
            dwm_accent_abgr_to_rgba(0x00_11_22_33),
            [0x33, 0x22, 0x11, 255]
        );
    }
}
