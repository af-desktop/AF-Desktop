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
        Language, Mutation, PreferenceChanges, QuickLaunchSettings, SpectrumStyle,
        quick_launch_name,
    },
};
use af_skin::IconId;
use windows::Win32::Foundation::POINT;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Panel {
    Context,
    Tray,
    Audio(Option<Direction>),
    Applications,
    QuickLaunch,
    Timer,
    Metrics,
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
    SetSpectrumStyle(SpectrumStyle),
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
                let (language, tray_click, quick, spectrum_style) =
                    match query_async(Command::SettingsGet).await {
                        Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })) => (
                            snapshot.current.application.language,
                            snapshot.current.interaction.bindings.tray_click,
                            snapshot.current.components.quick_launch,
                            snapshot.current.components.media_bar.spectrum_style,
                        ),
                        _ => (
                            Language::System,
                            ClickAction::AudioControl,
                            QuickLaunchSettings::default(),
                            SpectrumStyle::default(),
                        ),
                    };
                if matches!(request.panel, Panel::Tray) {
                    request.panel = match tray_click {
                        ClickAction::ContextMenu => Panel::Context,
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
                    Panel::Context => {
                        let entries = context(
                            &labels,
                            &quick,
                            spectrum_style,
                            request.edit_target.clone(),
                            request.edit_mode,
                        )
                        .await;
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
                        let entries = timer_items(
                            request.edit_target == EditTarget::TaskbarTimer,
                            request.edit_mode,
                        )
                        .await;
                        let _ = output.try_send(Result::Show(request, entries));
                    }
                    Panel::Metrics => {
                        let entries = metrics_items(
                            request.edit_target == EditTarget::TaskbarMetrics,
                            request.edit_mode,
                        )
                        .await;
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
                match query_async(Command::SettingsGet).await {
                    Ok(Ok(Reply::SettingsSnapshot {
                        instance_id,
                        snapshot,
                    })) => {
                        let mut media_bar = snapshot.current.components.media_bar;
                        if media_bar.spectrum_style != style {
                            media_bar.spectrum_style = style;
                            let command = Command::SettingsApply {
                                instance_id,
                                revision: snapshot.revision,
                                mutation: Mutation::SetPreferences {
                                    changes: Box::new(PreferenceChanges {
                                        media_bar: Some(media_bar),
                                        ..Default::default()
                                    }),
                                },
                            };
                            match query_async(command).await {
                                Ok(Ok(_)) => {}
                                Ok(Err(failure)) => af_diagnostics::warning(
                                    failure.code().as_str(),
                                    "menu_rejected",
                                ),
                                Err(_) => af_diagnostics::warning("AF-IPC-004", "menu_unavailable"),
                            }
                        }
                    }
                    Ok(Ok(_)) => {}
                    Ok(Err(failure)) => {
                        af_diagnostics::warning(failure.code().as_str(), "menu_rejected")
                    }
                    Err(_) => af_diagnostics::warning("AF-IPC-004", "menu_unavailable"),
                }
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
                let _ = query_async(Command::Stop).await;
                let exit_tx = output.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = exit_tx.send(Result::Exit);
                })
                .await;
                break;
            }
            Job::Execute(Choice::Restart) => {
                let restart_tx = output.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = restart_tx.send(Result::Restart);
                })
                .await;
                break;
            }
            Job::Execute(Choice::Reload)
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

async fn metrics_items(is_taskbar_metrics: bool, edit_mode: bool) -> Vec<Entry> {
    let metrics_cfg = match query_async(Command::SettingsGet).await {
        Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })) => snapshot.current.metrics,
        _ => af_contract::settings::MetricsSettings::default(),
    };
    build_metrics_entries(&metrics_cfg, is_taskbar_metrics, edit_mode)
}

fn build_metrics_entries(
    metrics_cfg: &af_contract::settings::MetricsSettings,
    is_taskbar_metrics: bool,
    edit_mode: bool,
) -> Vec<Entry> {
    use af_contract::settings::{MetricKind, MetricsLayoutMode, MetricsVisualStyle};

    let metric_items = [
        (MetricKind::Cpu, "CPU"),
        (MetricKind::Memory, "内存"),
        (MetricKind::Gpu, "GPU"),
        (MetricKind::ProcessMemory, "进程内存"),
        (MetricKind::Network, "网络"),
    ]
    .into_iter()
    .map(|(kind, label)| {
        let checked = metrics_cfg.enabled_metrics.contains(&kind);
        Entry::command(label.into(), None, Choice::ToggleMetricKind(kind), checked)
    })
    .collect();

    let mode_items = [
        (MetricsLayoutMode::Cycle, "轮播"),
        (MetricsLayoutMode::Split, "分栏"),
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

    let mut items = vec![
        Entry::submenu("显示指标".into(), Some(IconId::Layers), metric_items),
        Entry::submenu("布局模式".into(), Some(IconId::FullPanel), mode_items),
        Entry::submenu("外观样式".into(), Some(IconId::Palette), style_items),
        Entry::Separator,
        Entry::command(
            "性能监控设置".into(),
            Some(IconId::Settings),
            Choice::OpenMetricsSettings,
            false,
        ),
    ];
    if is_taskbar_metrics {
        items.push(Entry::Separator);
        items.push(Entry::command(
            if edit_mode {
                "退出性能监控编辑".into()
            } else {
                "编辑性能监控".into()
            },
            Some(IconId::Settings),
            Choice::ToggleTaskbarMetricsEdit,
            edit_mode,
        ));
    }
    items
}

async fn timer_items(is_taskbar_timer: bool, edit_mode: bool) -> Vec<Entry> {
    let (timer_cfg, is_pomodoro) = match (
        query_async(Command::SettingsGet).await,
        query_async(Command::TimerStatus).await,
    ) {
        (
            Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })),
            Ok(Ok(Reply::Timer {
                snapshot: timer_snap,
                ..
            })),
        ) => (
            snapshot.current.timer,
            matches!(timer_snap.mode, af_contract::timer::Mode::Pomodoro(_)),
        ),
        (Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })), _) => (snapshot.current.timer, false),
        _ => (af_contract::settings::TimerSettings::default(), false),
    };
    build_timer_entries(&timer_cfg, is_pomodoro, is_taskbar_timer, edit_mode)
}

fn build_timer_entries(
    timer_cfg: &af_contract::settings::TimerSettings,
    is_pomodoro: bool,
    is_taskbar_timer: bool,
    edit_mode: bool,
) -> Vec<Entry> {
    let pomo_cfg = timer_cfg.pomodoro_config();
    let mut items = vec![
        Entry::command(
            "复位计时器".into(),
            Some(IconId::Refresh),
            Choice::TimerAction(af_contract::timer::Action::Reset),
            false,
        ),
        Entry::Separator,
        Entry::command(
            "5 分钟倒计时".into(),
            Some(IconId::Timer),
            Choice::TimerAction(af_contract::timer::Action::SetMode {
                mode: af_contract::timer::Mode::Countdown {
                    duration_ms: 5 * 60 * 1_000,
                },
            }),
            false,
        ),
        Entry::command(
            "15 分钟倒计时".into(),
            Some(IconId::Timer),
            Choice::TimerAction(af_contract::timer::Action::SetMode {
                mode: af_contract::timer::Mode::Countdown {
                    duration_ms: 15 * 60 * 1_000,
                },
            }),
            false,
        ),
        Entry::command(
            format!("{} 分钟番茄钟", timer_cfg.focus_minutes),
            Some(IconId::Repeat),
            Choice::TimerAction(af_contract::timer::Action::SetMode {
                mode: af_contract::timer::Mode::Pomodoro(pomo_cfg),
            }),
            false,
        ),
        Entry::command(
            "正计时".into(),
            Some(IconId::Play),
            Choice::TimerAction(af_contract::timer::Action::SetMode {
                mode: af_contract::timer::Mode::Stopwatch,
            }),
            false,
        ),
    ];
    if is_pomodoro {
        items.push(Entry::command(
            "跳过当前阶段".into(),
            Some(IconId::Next),
            Choice::TimerAction(af_contract::timer::Action::SkipPhase),
            false,
        ));
    }
    items.push(Entry::Separator);
    items.push(Entry::command(
        if timer_cfg.show_desktop_card {
            "隐藏桌面计时器卡片".into()
        } else {
            "显示桌面计时器卡片".into()
        },
        Some(IconId::Layers),
        Choice::ToggleTimerDesktopCard,
        timer_cfg.show_desktop_card,
    ));
    items.push(Entry::command(
        "计时器设置".into(),
        Some(IconId::Settings),
        Choice::OpenTimerSettings,
        false,
    ));
    if is_taskbar_timer {
        items.push(Entry::Separator);
        items.push(Entry::command(
            if edit_mode {
                "退出计时器编辑".into()
            } else {
                "编辑计时器位置".into()
            },
            Some(IconId::Settings),
            Choice::ToggleTaskbarTimerEdit,
            edit_mode,
        ));
    }
    items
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

async fn context(
    labels: &Labels,
    quick: &QuickLaunchSettings,
    current_style: SpectrumStyle,
    edit_target: EditTarget,
    edit_mode: bool,
) -> Vec<Entry> {
    let sources = match query_async(Command::MediaList).await {
        Ok(Ok(Reply::MediaList {
            instance_id,
            snapshot,
        })) => source_items(&instance_id, &snapshot),
        _ => vec![],
    };
    build_context_entries(
        labels,
        sources,
        quick,
        current_style,
        edit_target,
        edit_mode,
    )
}

fn build_context_entries(
    labels: &Labels,
    mut sources: Vec<Entry>,
    quick: &QuickLaunchSettings,
    current_style: SpectrumStyle,
    edit_target: EditTarget,
    edit_mode: bool,
) -> Vec<Entry> {
    if sources.is_empty() {
        sources.push(Entry::disabled(labels.get(6), None));
    }
    let spectrum_items = SpectrumStyle::ALL
        .into_iter()
        .map(|style| {
            Entry::command(
                labels.spectrum_style(style).to_owned(),
                None,
                Choice::SetSpectrumStyle(style),
                style == current_style,
            )
        })
        .collect();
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
                "进入卡片编辑".to_owned()
            },
            Choice::ToggleCardEdit(card_id),
        ),
    };
    vec![
        Entry::submenu(labels.get(0), Some(IconId::Layers), sources),
        Entry::submenu(labels.get(20), Some(IconId::Lyrics), spectrum_items),
        Entry::submenu(
            labels.get(14),
            Some(IconId::QuickLaunch),
            launch_items(labels, quick, None),
        ),
        Entry::Separator,
        Entry::command(edit_label, Some(IconId::FullPanel), edit_choice, edit_mode),
        Entry::command(labels.get(1), Some(IconId::Repeat), Choice::Reload, false),
        Entry::command(
            labels.get(23),
            Some(IconId::Refresh),
            Choice::Restart,
            false,
        ),
        Entry::command(
            labels.get(2),
            Some(IconId::Palette),
            Choice::Settings,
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
        Entry::command(labels.get(3), Some(IconId::Close), Choice::Exit, false),
    ]
}

fn launch_items(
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

struct Labels(usize);

impl Labels {
    fn new(language: Language) -> Self {
        Self(match language {
            Language::ZhHans => 0,
            Language::ZhHant => 1,
            Language::En => 2,
            Language::Vi => 3,
            Language::System => super::controls::system_locale(),
        })
    }

    fn spectrum_style(&self, style: SpectrumStyle) -> &'static str {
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

    fn get(&self, key: usize) -> String {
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
    use super::{Choice, Entry, Labels, build_context_entries, dwm_accent_abgr_to_rgba};
    use af_contract::settings::{Language, QuickLaunchSettings, SpectrumStyle};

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

    #[test]
    fn context_menu_includes_scoped_edit_entry_matching_target_and_state() {
        use super::EditTarget;

        let labels = Labels::new(Language::ZhHans);
        let quick = QuickLaunchSettings::default();

        let idle_entries = build_context_entries(
            &labels,
            vec![],
            &quick,
            SpectrumStyle::Bars,
            EditTarget::Taskbar,
            false,
        );
        let idle_item = idle_entries.iter().find_map(|entry| match entry {
            Entry::Command {
                label,
                choice: Choice::ToggleTaskbarEdit,
                checked,
                ..
            } => Some((label.as_str(), *checked)),
            _ => None,
        });
        assert_eq!(idle_item, Some(("进入布局编辑", false)));

        let editing_entries = build_context_entries(
            &labels,
            vec![],
            &quick,
            SpectrumStyle::Bars,
            EditTarget::Taskbar,
            true,
        );
        let editing_item = editing_entries.iter().find_map(|entry| match entry {
            Entry::Command {
                label,
                choice: Choice::ToggleTaskbarEdit,
                checked,
                ..
            } => Some((label.as_str(), *checked)),
            _ => None,
        });
        assert_eq!(editing_item, Some(("退出布局编辑", true)));

        let card_entries = build_context_entries(
            &labels,
            vec![],
            &quick,
            SpectrumStyle::Bars,
            EditTarget::DesktopCard("media_card".into()),
            true,
        );
        let card_item = card_entries.iter().find_map(|entry| match entry {
            Entry::Command {
                label,
                choice: Choice::ToggleCardEdit(id),
                checked,
                ..
            } => Some((label.as_str(), id.as_str(), *checked)),
            _ => None,
        });
        assert_eq!(card_item, Some(("退出卡片编辑", "media_card", true)));
    }

    #[test]
    fn context_menu_places_restart_right_below_reload() {
        use super::EditTarget;
        use af_skin::IconId;

        let quick = QuickLaunchSettings::default();
        for (lang, expected_label) in [
            (Language::ZhHans, "重启 AF-Desktop"),
            (Language::ZhHant, "重啟 AF-Desktop"),
            (Language::En, "Restart AF-Desktop"),
            (Language::Vi, "Khởi động lại AF-Desktop"),
        ] {
            let labels = Labels::new(lang);
            let entries = build_context_entries(
                &labels,
                vec![],
                &quick,
                SpectrumStyle::Bars,
                EditTarget::Taskbar,
                false,
            );
            let reload_idx = entries
                .iter()
                .position(|entry| {
                    matches!(
                        entry,
                        Entry::Command {
                            choice: Choice::Reload,
                            ..
                        }
                    )
                })
                .expect("reload entry present");
            match &entries[reload_idx + 1] {
                Entry::Command {
                    label,
                    icon,
                    choice: Choice::Restart,
                    checked: false,
                } => {
                    assert_eq!(label, expected_label);
                    assert_eq!(*icon, Some(IconId::Refresh));
                }
                _ => panic!("expected Choice::Restart right below Choice::Reload"),
            }
        }
    }

    #[test]
    fn timer_menu_uses_set_mode_and_appends_taskbar_timer_edit_entry() {
        use super::build_timer_entries;
        use af_contract::{settings::TimerSettings, timer::Action};

        let cfg = TimerSettings::default();
        let desktop_entries = build_timer_entries(&cfg, false, false, false);
        let set_mode_count = desktop_entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry,
                    Entry::Command {
                        choice: Choice::TimerAction(Action::SetMode { .. }),
                        ..
                    }
                )
            })
            .count();
        let start_count = desktop_entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry,
                    Entry::Command {
                        choice: Choice::TimerAction(Action::Start { .. }),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(set_mode_count, 4);
        assert_eq!(start_count, 0);
        assert!(!desktop_entries.iter().any(|entry| matches!(
            entry,
            Entry::Command {
                choice: Choice::ToggleTaskbarTimerEdit,
                ..
            }
        )));

        let tb_idle = build_timer_entries(&cfg, false, true, false);
        let idle_edit = tb_idle.iter().find_map(|entry| match entry {
            Entry::Command {
                label,
                choice: Choice::ToggleTaskbarTimerEdit,
                checked,
                ..
            } => Some((label.as_str(), *checked)),
            _ => None,
        });
        assert_eq!(idle_edit, Some(("编辑计时器位置", false)));

        let tb_editing = build_timer_entries(&cfg, true, true, true);
        let active_edit = tb_editing.iter().find_map(|entry| match entry {
            Entry::Command {
                label,
                choice: Choice::ToggleTaskbarTimerEdit,
                checked,
                ..
            } => Some((label.as_str(), *checked)),
            _ => None,
        });
        assert_eq!(active_edit, Some(("退出计时器编辑", true)));
    }
}
