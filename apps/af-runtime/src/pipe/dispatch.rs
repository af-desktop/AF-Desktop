//! IPC 命令分类准备与直接分发。

use std::sync::Arc;
use std::time::Duration;

use af_contract::{
    Command, ErrorCode, Failure, PROTOCOL_VERSION, Problem, Reply, Schema, StartupState,
    bus as bus_contract,
    diagnostics::LogStatus,
    lyrics::{Snapshot as LyricsSnapshot, State as LyricsState},
    media::MediaTarget,
    settings::ApplyStatus,
    spectrum::Target as SpectrumTarget,
};
use tokio::time::Instant as AsyncInstant;

use super::services::{media_target, refresh_media, settings_work};
use super::{BoxFuture, Services};
use crate::startup;

pub(super) enum PreparedJob {
    Ready(Box<Result<Reply, Failure>>),
    Background {
        sampling: bool,
        job: BoxFuture<Result<Reply, Failure>>,
    },
    FollowSpectrum {
        target: SpectrumTarget,
        band_count: usize,
    },
    MediaActivate {
        target: MediaTarget,
    },
    QueueInspect,
    Direct(Command),
}

fn immediate(result: Result<Reply, Failure>) -> PreparedJob {
    PreparedJob::Ready(Box::new(result))
}

pub(super) fn prepare_command(
    command: Command,
    instance_id: &Arc<str>,
    services: &mut Services,
) -> PreparedJob {
    if !services.lifecycle.active()
        && !matches!(
            command,
            Command::Status
                | Command::Stop
                | Command::StartupGet
                | Command::StartupSet { .. }
                | Command::SettingsGet
                | Command::SettingsApply { .. }
                | Command::DiagnosticsInspect
                | Command::UpdateStatus
                | Command::UpdateCancel { .. }
                | Command::HomeInspect { refresh: false }
                | Command::DiagnosticsPrune { .. }
                | Command::TimerStatus
                | Command::TimerControl { .. }
                | Command::PluginsList
                | Command::PluginSetState { .. }
                | Command::LayoutEditGet
                | Command::LayoutEditSet { .. }
        )
    {
        return immediate(Err(Failure::Unavailable(
            "Windows session is locked or suspended".into(),
        )));
    }
    let instance_str = &**instance_id;
    match command {
        Command::LayoutEditGet => immediate(Ok(Reply::LayoutEdit {
            instance_id: instance_str.to_owned(),
            active: services.layout_edit_active,
        })),
        Command::LayoutEditSet {
            instance_id: expected,
            active,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Layout edit runtime instance changed".into(),
                )));
            }
            services.layout_edit_active = active;
            // 无条件广播，保证重复触发 active=true 也能幂等唤醒已本地退出或重连的宿主。
            if let Some(hub) = &services.bus {
                hub.publish(instance_str, bus_contract::Payload::LayoutEdit { active });
            }
            immediate(Ok(Reply::LayoutEdit {
                instance_id: instance_str.to_owned(),
                active,
            }))
        }
        Command::Status => immediate(Ok(Reply::Status {
            instance_id: instance_str.to_owned(),
            runtime_version: env!("CARGO_PKG_VERSION").into(),
            protocol_version: PROTOCOL_VERSION,
            protocol_schema: Schema::Schema1,
            build_version: af_diagnostics::BUILD_VERSION.into(),
            lifecycle: services.lifecycle,
        })),
        Command::Stop => immediate(Ok(Reply::Stopping)),
        Command::DiagnosticsInspect => {
            let status = services.log.status();
            immediate(Ok(Reply::Diagnostics {
                instance_id: instance_str.to_owned(),
                log: LogStatus {
                    queued: status.queued,
                    dropped: status.dropped,
                    written: status.written,
                    write_failures: status.write_failures,
                },
                memory: services.memory.status(),
            }))
        }
        Command::DiagnosticsMemory {
            instance_id: expected,
            level,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Diagnostics runtime instance changed".into(),
                )));
            }
            match services.memory.start(level) {
                Ok(true) => immediate(Ok(Reply::MemoryRequested {
                    instance_id: instance_str.to_owned(),
                    level,
                })),
                Ok(false) => immediate(Err(Failure::Rejected(
                    "Memory helper is already active".into(),
                ))),
                Err(error) => immediate(Err(Failure::Unavailable(error.to_string().into()))),
            }
        }
        Command::DiagnosticsPrune {
            instance_id: expected,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Diagnostics runtime instance changed".into(),
                )));
            }
            immediate(Ok(Reply::DiagnosticsPruned {
                instance_id: instance_str.to_owned(),
                result: services.prune("requested"),
            }))
        }
        Command::StartupGet => {
            let settings = Arc::clone(&services.settings);
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let state = settings_work(&settings, |_| startup::status()).await?;
                    Ok(Reply::Startup {
                        instance_id: id,
                        state,
                    })
                }),
            }
        }
        Command::StartupSet {
            instance_id: expected,
            enabled,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Startup runtime instance changed".into(),
                )));
            }
            let settings = Arc::clone(&services.settings);
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let state = settings_work(&settings, move |_| startup::set(enabled)).await?;
                    if state
                        != if enabled {
                            StartupState::Enabled
                        } else {
                            StartupState::Disabled
                        }
                    {
                        return Err(Failure::Rejected("Windows startup readback changed".into()));
                    }
                    Ok(Reply::Startup {
                        instance_id: id,
                        state,
                    })
                }),
            }
        }
        Command::SettingsGet => {
            let settings = Arc::clone(&services.settings);
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let snapshot = settings_work(&settings, |store| Ok(store.snapshot())).await?;
                    Ok(Reply::SettingsSnapshot {
                        instance_id: id,
                        snapshot,
                    })
                }),
            }
        }
        Command::SettingsApply {
            instance_id: expected,
            revision,
            mutation,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Settings runtime instance changed".into(),
                )));
            }
            let settings = Arc::clone(&services.settings);
            let changes = services.settings_changes.clone();
            let bus = services.bus.clone();
            let force_plugins_disabled = services.force_plugins_disabled;
            let id = instance_str.to_owned();
            let bus_instance = id.clone();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let result = settings_work(&settings, move |store| {
                        if let Some(code) = store.read_only_reason() {
                            return Ok(Err(Failure::Rejected(Problem::new(
                                code,
                                "Settings are read only",
                            ))));
                        }
                        let previous_theme = store.snapshot().current.appearance.theme;
                        let result = store.apply(revision, mutation)?;
                        if result.status == ApplyStatus::Applied {
                            let current = &result.snapshot.current;
                            changes.send_if_modified(|previous| {
                                if previous == current {
                                    return false;
                                }
                                previous.clone_from(current);
                                true
                            });
                            if previous_theme != current.appearance.theme {
                                tracing::info!(
                                    event = "AF-SKIN-001",
                                    instance_id = bus_instance.as_str(),
                                    revision = result.snapshot.revision,
                                    result = "applied"
                                );
                            }
                            if let Some(bus) = &bus {
                                bus.publish(
                                    &bus_instance,
                                    bus_contract::Payload::Settings {
                                        revision: result.snapshot.revision,
                                        theme: current.appearance.theme.clone(),
                                        plugins_enabled: current.application.plugins_enabled
                                            && !force_plugins_disabled,
                                    },
                                );
                            }
                        }
                        Ok(Ok(result))
                    })
                    .await??;
                    Ok(Reply::SettingsApplied {
                        instance_id: id,
                        result,
                    })
                }),
            }
        }
        Command::AudioDevices => {
            let audio = services.audio.handle();
            let settings = Arc::clone(&services.settings);
            let changes = services.settings_changes.clone();
            let bus = services.bus.clone();
            let force_plugins_disabled = services.force_plugins_disabled;
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let snapshot = audio.devices().await?;
                    let needs_reconcile = {
                        let current = changes.borrow();
                        let audio_devices = &current.audio_devices;
                        !audio_devices.preferences.is_empty()
                            || !audio_devices.output_blacklist.is_empty()
                            || !audio_devices.input_blacklist.is_empty()
                    };
                    if needs_reconcile
                        && let Ok(Ok(all)) =
                            tokio::task::spawn_blocking(crate::audio::core::all_device_snapshots)
                                .await
                    {
                        let migrated = settings_work(&settings, move |store| {
                            if store.read_only_reason().is_some() {
                                return Ok(None);
                            }
                            let current = store.snapshot();
                            let mut domain =
                                to_domain_device_settings(&current.current.audio_devices);
                            let mut any_changed = false;
                            for (direction, os_devices) in &all {
                                let (next, changed) =
                                    af_audio::migration::reconcile(&domain, *direction, os_devices);
                                if changed {
                                    domain = next;
                                    any_changed = true;
                                }
                            }
                            if !any_changed {
                                return Ok(None);
                            }
                            let mutation = af_contract::settings::Mutation::SetPreferences {
                                changes: Box::new(af_contract::settings::PreferenceChanges {
                                    audio_devices: Some(from_domain_device_settings(&domain)),
                                    ..Default::default()
                                }),
                            };
                            let applied = store.apply(current.revision, mutation)?;
                            Ok((applied.status == ApplyStatus::Applied)
                                .then_some((applied.snapshot.revision, applied.snapshot.current)))
                        })
                        .await;
                        if let Ok(Some((applied_revision, next_settings))) = migrated {
                            let theme = next_settings.appearance.theme.clone();
                            let plugins_enabled = next_settings.application.plugins_enabled
                                && !force_plugins_disabled;
                            changes.send_replace(next_settings);
                            if let Some(hub) = &bus {
                                hub.publish(
                                    &id,
                                    bus_contract::Payload::Settings {
                                        revision: applied_revision,
                                        theme,
                                        plugins_enabled,
                                    },
                                );
                            }
                        }
                    }
                    Ok(Reply::AudioDevices {
                        instance_id: id,
                        snapshot,
                    })
                }),
            }
        }
        Command::AudioSessions => {
            let audio = services.audio.handle();
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    Ok(Reply::AudioSessions {
                        instance_id: id,
                        snapshot: audio.sessions().await?,
                    })
                }),
            }
        }
        Command::AudioApplications => {
            let audio = services.audio.handle();
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    Ok(Reply::AudioApplications {
                        instance_id: id,
                        snapshot: audio.applications().await?,
                    })
                }),
            }
        }
        Command::AudioBluetoothDevices => match services.audio.bluetooth_handle() {
            Ok(audio) => {
                let id = instance_str.to_owned();
                PreparedJob::Background {
                    sampling: false,
                    job: Box::pin(async move {
                        Ok(Reply::AudioBluetoothDevices {
                            instance_id: id,
                            devices: audio.bluetooth_devices().await?,
                        })
                    }),
                }
            }
            Err(failure) => immediate(Err(failure)),
        },
        Command::AudioBluetoothBattery {
            instance_id: expected,
            device_id,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Audio target belongs to a previous runtime".into(),
                )));
            }
            if device_id.is_empty() || device_id.contains('\0') {
                return immediate(Err(Failure::Contract("Invalid Bluetooth device ID".into())));
            }
            match services.audio.bluetooth_handle() {
                Ok(audio) => PreparedJob::Background {
                    sampling: false,
                    job: Box::pin(async move {
                        let (device, level) = audio.bluetooth_battery(device_id).await?;
                        Ok(Reply::AudioBluetoothBattery { device, level })
                    }),
                },
                Err(failure) => immediate(Err(failure)),
            }
        }
        Command::AudioSpatial {
            instance_id: expected,
            endpoint_id,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Audio target belongs to a previous runtime".into(),
                )));
            }
            if endpoint_id.is_empty() || endpoint_id.contains('\0') {
                return immediate(Err(Failure::Contract("Invalid audio endpoint ID".into())));
            }
            let audio = services.audio.handle();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    Ok(Reply::AudioSpatial {
                        state: audio.spatial(endpoint_id).await?,
                    })
                }),
            }
        }
        Command::AudioOpenSoundSettings => {
            let audio = services.audio.handle();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    audio.open_sound_settings().await?;
                    Ok(Reply::AudioSoundSettingsOpened)
                }),
            }
        }
        Command::SpectrumInspect { target, band_count } => {
            use af_audio::spectrum::{MAX_BANDS, MIN_BANDS};

            if !(MIN_BANDS..=MAX_BANDS).contains(&band_count) {
                return immediate(Err(Failure::Contract("Invalid spectrum band count".into())));
            }
            if let SpectrumTarget::Endpoint {
                instance_id: expected,
                endpoint_id,
            } = &target
            {
                if expected != instance_str {
                    return immediate(Err(Failure::Rejected(
                        "Audio target belongs to a previous runtime".into(),
                    )));
                }
                if endpoint_id.is_empty() || endpoint_id.contains('\0') {
                    return immediate(Err(Failure::Contract("Invalid audio endpoint ID".into())));
                }
            }
            if let Some(snapshot) = services.audio.fresh_stream_spectrum(
                &target,
                services.media.observed_source(),
                services.media.is_playing(),
                band_count,
            ) {
                return immediate(Ok(Reply::SpectrumInspected {
                    instance_id: instance_str.to_owned(),
                    snapshot,
                }));
            }
            if matches!(
                target,
                SpectrumTarget::FollowMedia | SpectrumTarget::MediaApplication
            ) {
                return PreparedJob::FollowSpectrum { target, band_count };
            }
            let audio = services.audio.handle();
            let ignore_endpoint_mute = services
                .settings_changes
                .borrow()
                .components
                .media_bar
                .spectrum_ignore_endpoint_mute;
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: true,
                job: Box::pin(async move {
                    let snapshot = audio
                        .spectrum(target, None, band_count, ignore_endpoint_mute)
                        .await?;
                    Ok(Reply::SpectrumInspected {
                        instance_id: id,
                        snapshot,
                    })
                }),
            }
        }
        Command::MetricsInspect { gpu } => {
            let metrics = services.metrics.clone();
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: true,
                job: Box::pin(async move {
                    Ok(Reply::MetricsInspected {
                        instance_id: id,
                        gpu_requested: gpu,
                        samples: metrics.inspect(gpu).await?,
                    })
                }),
            }
        }
        Command::InputInspect => {
            let (bindings, inspect) = services.input.prepare_inspect();
            let id = instance_str.to_owned();
            match inspect {
                Ok(diagnostic) => immediate(Ok(Reply::InputInspected {
                    instance_id: id,
                    diagnostic,
                    bindings,
                })),
                Err(raw) => PreparedJob::Background {
                    sampling: true,
                    job: Box::pin(async move {
                        Ok(Reply::InputInspected {
                            instance_id: id,
                            diagnostic: raw.inspect().await?,
                            bindings,
                        })
                    }),
                },
            }
        }
        Command::TaskbarInspect => {
            immediate(
                services
                    .taskbar
                    .inspect()
                    .map(|snapshot| Reply::TaskbarInspected {
                        instance_id: instance_str.to_owned(),
                        snapshot,
                    }),
            )
        }
        Command::DisplaysList => {
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let display_ids =
                        tokio::task::spawn_blocking(crate::notifications::display_ids)
                            .await
                            .map_err(|_| {
                                Failure::Unavailable("Display enumeration failed".into())
                            })?;
                    Ok(Reply::Displays {
                        instance_id: id,
                        display_ids,
                    })
                }),
            }
        }
        Command::AudioApplicationRoute {
            instance_id: expected,
            application_id,
            direction,
            choice,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Audio target belongs to a previous runtime".into(),
                )));
            }
            if application_id.is_empty() {
                return immediate(Err(Failure::Contract(
                    "Missing audio application ID".into(),
                )));
            }
            if matches!(&choice, Some(af_audio::device::Choice::Endpoint { id }) if id.is_empty() || id.contains('\0'))
            {
                return immediate(Err(Failure::Contract("Invalid audio endpoint ID".into())));
            }
            let audio = services.audio.handle();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    Ok(Reply::AudioApplicationRouted {
                        result: audio
                            .application_route(application_id, direction, choice)
                            .await?,
                    })
                }),
            }
        }
        Command::AudioApplicationControl {
            instance_id: expected,
            application_id,
            change,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Audio target belongs to a previous runtime".into(),
                )));
            }
            if application_id.is_empty() {
                return immediate(Err(Failure::Contract(
                    "Missing audio application ID".into(),
                )));
            }
            let audio = services.audio.handle();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    Ok(Reply::AudioApplicationControlled {
                        result: audio.apply_application(application_id, change).await?,
                    })
                }),
            }
        }
        Command::AudioSetDefault {
            instance_id: expected,
            endpoint_id,
            direction,
            communications,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Audio target belongs to a previous runtime".into(),
                )));
            }
            if endpoint_id.is_empty() || endpoint_id.contains('\0') {
                return immediate(Err(Failure::Contract("Invalid audio endpoint ID".into())));
            }
            services.device_switches.cancel(direction);
            let audio = services.audio.handle();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    Ok(Reply::AudioDefaultChanged {
                        result: audio
                            .set_default(endpoint_id, direction, communications)
                            .await?,
                    })
                }),
            }
        }
        Command::MediaSelect { target } => {
            let result = media_target(&mut services.media, instance_str, &target)
                .and_then(|smtc| smtc.select(&target));
            let result = match result {
                Ok(selection) => {
                    services.lyrics.select_session(selection.key.as_deref());
                    services.media.clear_observed();
                    services.audio.clear_stream_latest();
                    services.reconcile_shared_streams(instance_str);
                    Ok(Reply::MediaSelected { selection })
                }
                Err(error) => Err(error),
            };
            immediate(result)
        }
        Command::TimerStatus => {
            let (mono_ms, unix_ms) = services.timer_now();
            services.settle_timer_at(instance_str, mono_ms, unix_ms);
            let snapshot = services.timer.snapshot(mono_ms, unix_ms);
            immediate(Ok(Reply::Timer {
                instance_id: instance_str.to_owned(),
                snapshot,
            }))
        }
        Command::QueueInspect => PreparedJob::QueueInspect,
        Command::QueueControl {
            instance_id: expected,
            command,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Queue runtime instance changed".into(),
                )));
            }
            let companion = services.companion.clone();
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let snapshot = companion.control(command).await?;
                    Ok(Reply::Queue {
                        instance_id: id,
                        snapshot,
                    })
                }),
            }
        }
        Command::MediaActivate { target } => {
            if target.instance_id != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Media runtime instance changed".into(),
                )));
            }
            PreparedJob::MediaActivate { target }
        }
        Command::PluginsList => {
            let settings = Arc::clone(&services.settings);
            let id = instance_str.to_owned();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let entries = settings_work(&settings, |store| {
                        let plugin_settings = store.snapshot().current.plugins;
                        Ok(af_contract::plugins::builtin_catalog()
                            .into_iter()
                            .map(|manifest| {
                                let state = plugin_settings.resolve_state(&manifest);
                                af_contract::plugins::PluginEntry { manifest, state }
                            })
                            .collect())
                    })
                    .await?;
                    Ok(Reply::Plugins {
                        instance_id: id,
                        entries,
                    })
                }),
            }
        }
        Command::PluginSetState {
            instance_id: expected,
            plugin_id,
            installed,
            enabled,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Plugin runtime instance changed".into(),
                )));
            }
            let Some(manifest) = af_contract::plugins::builtin_catalog()
                .into_iter()
                .find(|item| item.id == plugin_id)
            else {
                return immediate(Err(Failure::Contract(Problem::new(
                    ErrorCode::InvalidRequest,
                    "Unknown plugin ID",
                ))));
            };
            let settings = Arc::clone(&services.settings);
            let changes = services.settings_changes.clone();
            let bus = services.bus.clone();
            let force_plugins_disabled = services.force_plugins_disabled;
            let id = instance_str.to_owned();
            let bus_instance = id.clone();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let (snapshot, entries) = settings_work(&settings, move |store| {
                        if let Some(code) = store.read_only_reason() {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                code.as_str(),
                            ));
                        }
                        let current = store.snapshot();
                        let mut next_plugins = current.current.plugins.clone();
                        next_plugins.set_state(&manifest, installed, enabled);
                        let active = installed && enabled;
                        let timer_change = if manifest.id == "timer" {
                            let mut next_timer = current.current.timer.clone();
                            next_timer.enabled = active;
                            Some(next_timer)
                        } else {
                            None
                        };
                        let metrics_change = if manifest.id == "metrics" {
                            let mut next_metrics = current.current.metrics.clone();
                            next_metrics.enabled = active;
                            Some(next_metrics)
                        } else {
                            None
                        };
                        let mutation = af_contract::settings::Mutation::SetPreferences {
                            changes: Box::new(af_contract::settings::PreferenceChanges {
                                plugins: Some(next_plugins),
                                timer: timer_change,
                                metrics: metrics_change,
                                ..Default::default()
                            }),
                        };
                        let applied = store.apply(current.revision, mutation)?;
                        let plugin_settings = &applied.snapshot.current.plugins;
                        let entries = af_contract::plugins::builtin_catalog()
                            .into_iter()
                            .map(|item| {
                                let state = plugin_settings.resolve_state(&item);
                                af_contract::plugins::PluginEntry {
                                    manifest: item,
                                    state,
                                }
                            })
                            .collect();
                        Ok((applied, entries))
                    })
                    .await?;
                    if snapshot.status == ApplyStatus::Applied {
                        changes.send_replace(snapshot.snapshot.current.clone());
                        if let Some(bus) = &bus {
                            bus.publish(
                                &bus_instance,
                                bus_contract::Payload::Settings {
                                    revision: snapshot.snapshot.revision,
                                    theme: snapshot.snapshot.current.appearance.theme.clone(),
                                    plugins_enabled: snapshot
                                        .snapshot
                                        .current
                                        .application
                                        .plugins_enabled
                                        && !force_plugins_disabled,
                                },
                            );
                        }
                    }
                    Ok(Reply::Plugins {
                        instance_id: id,
                        entries,
                    })
                }),
            }
        }
        Command::TimerControl {
            instance_id: expected,
            expected_generation,
            action,
        } => {
            if expected != instance_str {
                return immediate(Err(Failure::Rejected(
                    "Timer runtime instance changed".into(),
                )));
            }
            let (mono_ms, unix_ms) = services.timer_now();
            services.settle_timer_at(instance_str, mono_ms, unix_ms);
            match services
                .timer
                .apply_with_events(action, expected_generation, mono_ms, unix_ms)
            {
                Ok((events, snapshot)) => {
                    services.publish_timer_events(instance_str, events);
                    immediate(Ok(Reply::Timer {
                        instance_id: instance_str.to_owned(),
                        snapshot,
                    }))
                }
                Err((code, message)) => {
                    let failure = match code {
                        ErrorCode::TimerInvalid => Failure::Contract(Problem::new(code, message)),
                        _ => Failure::Rejected(Problem::new(code, message)),
                    };
                    immediate(Err(failure))
                }
            }
        }
        Command::LyricsTestSource {
            source_id,
            use_proxy,
        } => {
            let source_id = source_id.trim().to_owned();
            if !crate::lyrics::SourceTester::supports(&source_id) {
                return immediate(Err(Failure::Contract(Problem::new(
                    ErrorCode::InvalidRequest,
                    "Unknown lyrics source",
                ))));
            }
            let tester = services.lyrics.tester();
            PreparedJob::Background {
                sampling: false,
                job: Box::pin(async move {
                    let result = tester.test(&source_id, use_proxy).await.ok_or_else(|| {
                        Failure::Contract(Problem::new(
                            ErrorCode::InvalidRequest,
                            "Unknown lyrics source",
                        ))
                    })?;
                    Ok(Reply::LyricsSourceTested { result })
                }),
            }
        }
        command => PreparedJob::Direct(command),
    }
}

pub(super) async fn direct_dispatch(
    command: Command,
    instance_id: &str,
    peer_pid: u32,
    services: &mut Services,
) -> Result<Reply, Failure> {
    let Services {
        media,
        lyrics,
        input,
        taskbar,
        log,
        home,
        update,
        visibility,
        bus,
        ..
    } = services;
    let want_lyrics = bus.as_ref().is_some_and(|h| h.demand().lyrics_count > 0);
    match command {
        command @ (Command::UpdateStatus
        | Command::UpdateCheck
        | Command::UpdateDownload { .. }
        | Command::UpdateInstall { .. }
        | Command::UpdateCancel { .. }) => {
            let confirm = |expected: &str| {
                if expected == instance_id {
                    Ok(())
                } else {
                    Err(Failure::Rejected("Update runtime instance changed".into()))
                }
            };
            update.collect().await;
            match command {
                Command::UpdateCheck => update.check()?,
                Command::UpdateDownload {
                    instance_id,
                    version,
                } => {
                    confirm(&instance_id)?;
                    update.download(&version)?;
                }
                Command::UpdateInstall {
                    instance_id,
                    package,
                } => {
                    confirm(&instance_id)?;
                    update.prepare(package)?;
                }
                Command::UpdateCancel { instance_id } => {
                    confirm(&instance_id)?;
                    update.cancel();
                }
                _ => {}
            }
            Ok(Reply::Update {
                instance_id: instance_id.to_owned(),
                snapshot: update.snapshot(),
            })
        }
        Command::HomeInspect { refresh } => Ok(Reply::Home {
            instance_id: instance_id.to_owned(),
            snapshot: home.inspect(refresh).await,
        }),
        Command::TaskbarPublish { snapshot } => {
            let visible = snapshot.hosts.iter().any(|host| host.visible);
            if taskbar.publish(peer_pid, snapshot)? {
                log.record("AF-HOST-100", "changed");
            }
            visibility.observe(
                visible,
                Duration::from_millis(crate::taskbar::live::MAX_AGE_MS),
                AsyncInstant::now(),
            );
            input.reconcile(taskbar.wants_input()).await;
            Ok(Reply::TaskbarPublished)
        }
        Command::NotificationsInspect => {
            if media.notifications.enabled() {
                refresh_media(media, lyrics, log, want_lyrics).await?;
            }
            Ok(Reply::NotificationsInspected {
                instance_id: instance_id.to_owned(),
                status: media.notifications.status(),
            })
        }
        Command::MediaList => {
            let (snapshot, _) = refresh_media(media, lyrics, log, want_lyrics).await?;
            Ok(Reply::MediaList {
                instance_id: instance_id.to_owned(),
                snapshot,
            })
        }
        Command::LyricsInspect => {
            let snapshot = if lyrics.enabled() {
                refresh_media(media, lyrics, log, true)
                    .await?
                    .1
                    .unwrap_or(LyricsSnapshot {
                        track: None,
                        state: LyricsState::Idle,
                    })
            } else {
                LyricsSnapshot {
                    track: None,
                    state: LyricsState::Disabled,
                }
            };
            Ok(Reply::LyricsInspected {
                instance_id: instance_id.to_owned(),
                snapshot,
            })
        }
        Command::LyricsDocument => {
            let (snapshot, document) =
                if lyrics.enabled() {
                    let snapshot = refresh_media(media, lyrics, log, true).await?.1.unwrap_or(
                        LyricsSnapshot {
                            track: None,
                            state: LyricsState::Idle,
                        },
                    );
                    let document = matches!(snapshot.state, LyricsState::Available { .. })
                        .then(|| lyrics.cached_document())
                        .flatten();
                    (snapshot, document)
                } else {
                    (
                        LyricsSnapshot {
                            track: None,
                            state: LyricsState::Disabled,
                        },
                        None,
                    )
                };
            Ok(Reply::LyricsDocument {
                instance_id: instance_id.to_owned(),
                snapshot,
                document,
            })
        }
        Command::MediaArtwork { target } => {
            let artwork = media_target(media, instance_id, &target)?
                .artwork(&target)
                .await?;
            Ok(Reply::MediaArtwork { artwork })
        }
        Command::MediaControl {
            target,
            operation,
            position_ms,
        } => {
            media_target(media, instance_id, &target)?
                .control(&target, operation, position_ms)
                .await?;
            Ok(Reply::MediaControlled { operation })
        }
        _ => unreachable!("non-direct command routed to direct_dispatch"),
    }
}

fn to_domain_device_settings(
    settings: &af_contract::audio::DeviceSettings,
) -> af_audio::migration::DeviceSettings {
    af_audio::migration::DeviceSettings {
        preferences: settings
            .preferences
            .iter()
            .map(|pref| af_audio::migration::DevicePreference {
                direction: pref.direction,
                endpoint_id: pref.endpoint_id.clone(),
                last_known_name: pref.last_known_name.clone(),
                alias: pref.alias.clone(),
                pinned: pref.pinned,
            })
            .collect(),
        output_blacklist: settings
            .output_blacklist
            .iter()
            .map(|entry| af_audio::migration::DeviceExclusion {
                endpoint_id: entry.endpoint_id.clone(),
                display_name: entry.display_name.clone(),
            })
            .collect(),
        input_blacklist: settings
            .input_blacklist
            .iter()
            .map(|entry| af_audio::migration::DeviceExclusion {
                endpoint_id: entry.endpoint_id.clone(),
                display_name: entry.display_name.clone(),
            })
            .collect(),
    }
}

fn from_domain_device_settings(
    settings: &af_audio::migration::DeviceSettings,
) -> af_contract::audio::DeviceSettings {
    af_contract::audio::DeviceSettings {
        preferences: settings
            .preferences
            .iter()
            .map(|pref| af_contract::audio::DevicePreference {
                direction: pref.direction,
                endpoint_id: pref.endpoint_id.clone(),
                last_known_name: pref.last_known_name.clone(),
                alias: pref.alias.clone(),
                pinned: pref.pinned,
            })
            .collect(),
        output_blacklist: settings
            .output_blacklist
            .iter()
            .map(|entry| af_contract::audio::DeviceExclusion {
                endpoint_id: entry.endpoint_id.clone(),
                display_name: entry.display_name.clone(),
            })
            .collect(),
        input_blacklist: settings
            .input_blacklist
            .iter()
            .map(|entry| af_contract::audio::DeviceExclusion {
                endpoint_id: entry.endpoint_id.clone(),
                display_name: entry.display_name.clone(),
            })
            .collect(),
    }
}
