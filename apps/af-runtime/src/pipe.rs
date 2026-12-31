//! 本地管道并发接受有界请求。每次连接只传一对请求和响应。

pub(crate) mod bus;
mod device_switches;
mod dispatch;
pub(crate) mod events;
mod input_commands;
#[cfg(test)]
mod routing_tests;
mod services;
#[cfg(test)]
mod tests;
mod trace;
mod transport;

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use af_contract::{
    ErrorCode, Failure, LifecycleStatus, Reply, identity,
    settings::{Mutation, PreferenceChanges},
};
use af_diagnostics::{
    Log,
    safe_mode::{DEFAULT_FAILURE_THRESHOLD, STEADY_UPTIME, StartupDisposition, StartupGuard},
};
use af_wire::{name, next_listener, security};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::watch;
use tokio::time::{Instant as AsyncInstant, timeout, timeout_at};
use tracing::Instrument;
use windows::Win32::System::Com::CoCreateGuid;

use dispatch::{PreparedJob, direct_dispatch, prepare_command};
use services::{Services, audio_outcome, refresh_media};
pub(super) use trace::RequestTrace;
use transport::{
    ConnectionStep, IncomingRequest, background_step, follow_spectrum_step, read_request_step,
    reply_step,
};

use crate::diagnostics::home::service::Service as Home;
use crate::lifecycle::Monitor;
use crate::lyrics::{OnlineSources, service::Service as LyricsService};
use crate::settings::store::Store as SettingsStore;
use crate::update::service::{Prepared, Service as Update, ensure_handoff_idle};

const IO_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_IN_FLIGHT: usize = 8;
const PIPE_INSTANCES: usize = MAX_IN_FLIGHT + 1;
const ERROR_NO_DATA_OS: i32 = 232;

type BoxFuture<T> = Pin<Box<dyn Future<Output = T>>>;

struct PendingFutures<T> {
    futures: Vec<BoxFuture<T>>,
    cursor: usize,
}

impl<T> PendingFutures<T> {
    fn new() -> Self {
        Self {
            futures: Vec::new(),
            cursor: 0,
        }
    }

    fn push(&mut self, future: BoxFuture<T>) {
        self.futures.push(future);
    }

    fn clear(&mut self) {
        self.futures.clear();
        self.cursor = 0;
    }

    fn len(&self) -> usize {
        self.futures.len()
    }

    fn is_empty(&self) -> bool {
        self.futures.is_empty()
    }

    async fn next(&mut self) -> Option<T> {
        std::future::poll_fn(|cx| {
            let len = self.futures.len();
            if len == 0 {
                return std::task::Poll::Ready(None);
            }
            let start = self.cursor % len;
            for offset in 0..len {
                let idx = (start + offset) % len;
                if let std::task::Poll::Ready(value) = self.futures[idx].as_mut().poll(cx) {
                    drop(self.futures.swap_remove(idx));
                    self.cursor = if self.futures.is_empty() {
                        0
                    } else {
                        idx % self.futures.len()
                    };
                    return std::task::Poll::Ready(Some(value));
                }
            }
            std::task::Poll::Pending
        })
        .await
    }
}

async fn sleep_until_some(deadline: Option<AsyncInstant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn log_directory(root: &Path, explicit_settings_root: bool) -> PathBuf {
    log_directory_with(
        root,
        explicit_settings_root,
        std::env::var_os(identity::ENV_LOG_DIR).map(PathBuf::from),
        af_diagnostics::directory,
    )
}

fn log_directory_with(
    root: &Path,
    explicit_settings_root: bool,
    env_override: Option<PathBuf>,
    default_dir: impl FnOnce() -> Option<PathBuf>,
) -> PathBuf {
    if explicit_settings_root {
        env_override.unwrap_or_else(|| root.join(identity::LOGS_SUBDIR))
    } else {
        env_override
            .or_else(default_dir)
            .unwrap_or_else(|| root.join(identity::LOGS_SUBDIR))
    }
}

/// 嵌入式单进程运行时就绪通知。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EmbeddedReady {
    Listening,
    SafeModeTriggered,
}

/// 嵌入式单进程运行时正常退出原因。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EmbeddedExit {
    CleanStop,
    SafeModeFinished,
}

/// 在显式启动的进程中服务当前登录会话，直至收到停止请求或 Ctrl+C。
pub async fn serve(
    lyrics_folders: Vec<PathBuf>,
    lyrics_sources: OnlineSources,
    netease: bool,
    kugou: bool,
    notifications: bool,
    settings_root: Option<PathBuf>,
    update_manifest: Option<PathBuf>,
) -> io::Result<()> {
    serve_inner(
        lyrics_folders,
        lyrics_sources,
        netease,
        kugou,
        notifications,
        settings_root,
        update_manifest,
        false,
        tokio::signal::ctrl_c(),
        None,
    )
    .await
    .map(|_| ())
}

/// 在单进程统一入口中内嵌运行后端服务，启用同进程隔离线程 SMTC 工作器。
#[allow(clippy::too_many_arguments)]
pub async fn serve_embedded(
    lyrics_folders: Vec<PathBuf>,
    lyrics_sources: OnlineSources,
    netease: bool,
    kugou: bool,
    notifications: bool,
    settings_root: Option<PathBuf>,
    update_manifest: Option<PathBuf>,
    stop: impl Future<Output = io::Result<()>>,
    ready_tx: Option<std::sync::mpsc::SyncSender<EmbeddedReady>>,
) -> io::Result<EmbeddedExit> {
    serve_inner(
        lyrics_folders,
        lyrics_sources,
        netease,
        kugou,
        notifications,
        settings_root,
        update_manifest,
        true,
        stop,
        ready_tx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_inner(
    lyrics_folders: Vec<PathBuf>,
    lyrics_sources: OnlineSources,
    netease: bool,
    kugou: bool,
    notifications: bool,
    settings_root: Option<PathBuf>,
    update_manifest: Option<PathBuf>,
    in_thread_smtc: bool,
    stop: impl Future<Output = io::Result<()>>,
    ready_tx: Option<std::sync::mpsc::SyncSender<EmbeddedReady>>,
) -> io::Result<EmbeddedExit> {
    let sid = security::current_logon_sid()?;
    ensure_handoff_idle(&sid)?;
    let name = name(&sid);
    let pipe = security::create_bounded_server(&name, &sid, true, PIPE_INSTANCES)?;
    let lyrics = LyricsService::new(lyrics_folders, lyrics_sources)?;
    let explicit_settings_root = settings_root.is_some();
    let root = settings_root
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(|path| PathBuf::from(path).join(identity::DATA_DIR_NAME))
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA unavailable"))?;
    let log = Log::new(log_directory(&root, explicit_settings_root));
    log.install();
    let guard = match StartupGuard::begin(&root, DEFAULT_FAILURE_THRESHOLD)? {
        StartupDisposition::EnterSafeMode(_) => {
            log.record("AF-CRASH-004", "safe_mode");
            drop(pipe);
            drop(log);
            if std::env::var_os(identity::ENV_DISABLE_SAFE_MODE_UI)
                .is_some_and(|value| value == "1")
            {
                return Err(io::Error::other("Safe mode triggered"));
            }
            if let Some(tx) = ready_tx {
                let _ = tx.send(EmbeddedReady::SafeModeTriggered);
            }
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            std::thread::Builder::new()
                .name("af-safe-mode".into())
                .spawn(move || {
                    let result =
                        crate::safe_mode::run_recovery_window(root, explicit_settings_root);
                    let _ = done_tx.send(result);
                })?;
            done_rx.await.map_err(io::Error::other)??;
            return Ok(EmbeddedExit::SafeModeFinished);
        }
        StartupDisposition::Normal(guard) => guard,
    };
    log.attach_startup_guard(Some(guard.clone()));
    let safe_plugins_disabled = guard.state().plugins_disabled;
    let (settings, force_plugins_disabled, home, mut update) =
        tokio::task::spawn_blocking(move || {
            let mut settings = SettingsStore::open(root.clone())?;
            let force_plugins_disabled =
                reconcile_safe_mode_plugins(&root, &mut settings, safe_plugins_disabled);
            Ok::<_, io::Error>((
                settings,
                force_plugins_disabled,
                Home::load(&root),
                Update::new(&root, update_manifest),
            ))
        })
        .await
        .map_err(io::Error::other)??;
    if let Some(code) = settings.read_only_reason() {
        af_diagnostics::warning(code.as_str(), "read_only");
    }
    let (monitor, updates) = Monitor::start().await?;
    update.recover();
    let mut services = Services::new_with_mode(
        lyrics,
        (netease, kugou, notifications),
        settings,
        log,
        home,
        update,
        in_thread_smtc,
    );
    services.force_plugins_disabled = force_plugins_disabled;
    let result = run(
        pipe,
        &name,
        &sid,
        stop,
        updates,
        Some(guard),
        services,
        ready_tx,
    )
    .await;
    monitor.stop().await;
    if let Some(prepared) = result? {
        // 常驻服务已停止。按当前登录用户身份启动安装包，避免提权落入管理员目录。
        tokio::task::spawn_blocking(move || prepared.launch())
            .await
            .map_err(io::Error::other)??;
    }
    Ok(EmbeddedExit::CleanStop)
}

/// 将安全模式一次性插件禁用标记同步至可写设置并消费；仅当设置只读或写入失败时返回 `true` 以在运行期强制兜底。
fn reconcile_safe_mode_plugins(
    root: &Path,
    settings: &mut SettingsStore,
    safe_plugins_disabled: bool,
) -> bool {
    if !safe_plugins_disabled {
        return false;
    }
    let snapshot = settings.snapshot();
    if snapshot.read_only {
        return true;
    }
    if snapshot.current.application.plugins_enabled
        && settings
            .apply(
                snapshot.revision,
                Mutation::SetPreferences {
                    changes: Box::new(PreferenceChanges {
                        plugins_enabled: Some(false),
                        ..Default::default()
                    }),
                },
            )
            .is_err()
    {
        return true;
    }
    let _ = af_diagnostics::safe_mode::set_plugins_disabled(root, false);
    false
}

#[allow(clippy::too_many_arguments)]
async fn run(
    mut listener: NamedPipeServer,
    name: &str,
    sid: &str,
    stop: impl Future<Output = io::Result<()>>,
    mut lifecycle: watch::Receiver<LifecycleStatus>,
    startup_guard: Option<StartupGuard>,
    mut services: Services,
    ready_tx: Option<std::sync::mpsc::SyncSender<EmbeddedReady>>,
) -> io::Result<Option<Prepared>> {
    // SAFETY: API 按值返回新 GUID，不需要传入外部缓冲区或借用其他对象。
    let instance_id: Arc<str> = format!("{:?}", unsafe { CoCreateGuid()? }).into();
    let sid_arc: Arc<str> = sid.into();
    let (event_server, event_hub) = events::Server::start(name, sid, &instance_id)?;
    services.media.events = Some(event_hub.clone());
    let initial_timer = {
        let (mono_ms, unix_ms) = services.timer_now();
        services.timer.snapshot(mono_ms, unix_ms)
    };
    let initial_settings = {
        let snapshot = services
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .snapshot();
        let plugins_enabled = services.effective_plugins_enabled(&snapshot.current);
        bus::SettingsSummary {
            revision: snapshot.revision,
            theme: snapshot.current.appearance.theme,
            plugins_enabled,
        }
    };
    let (bus_server, bus_hub) =
        bus::Server::start(name, sid, &instance_id, initial_timer, initial_settings)?;
    let mut bus_demand_rx = bus_hub.demand_rx();
    services.bus = Some(bus_hub);
    if let Some(tx) = ready_tx {
        let _ = tx.send(EmbeddedReady::Listening);
    }
    let mut steady_deadline: Option<AsyncInstant> = startup_guard
        .as_ref()
        .map(|_| AsyncInstant::now() + STEADY_UPTIME);
    let mut refresh = tokio::time::interval(Duration::from_millis(500));
    let mut settings_updates = services.settings_changes.subscribe();
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::pin!(stop);
    let mut in_flight = PendingFutures::<ConnectionStep>::new();
    let mut stop_pending = false;
    let mut handoff = None;
    let result = async {
        loop {
            let status = *lifecycle.borrow_and_update();
            if status.ending || services.stop_requested {
                return Ok(());
            }
            if services.lifecycle.generation != status.generation {
                in_flight.clear();
            }
            let prev_lifecycle = services.lifecycle;
            services.lifecycle_changed(status).await;
            if prev_lifecycle.generation != status.generation {
                services.reconcile_shared_streams(&instance_id);
            }
            services.update.collect().await;
            if let Some(prepared) = services.update.take_prepared() {
                services.log.record("AF-UPDATE-100", "handoff");
                handoff = Some(prepared);
                return Ok(());
            }
            let prune_deadline = services.visibility.deadline();
            let timer_deadline = services.timer_deadline();
            let lyrics_gate_deadline = (status.active() && services.lyrics_subscribed())
                .then(|| services.lyrics.duration_gate_wake_at())
                .flatten();
            let platform_refresh = status.active()
                && (services.wants_media_refresh()
                    || services.input.active()
                    || services.input.wants_hotkeys()
                    || services.device_switches.pending());
            let accepted = tokio::select! {
                biased;
                result = &mut stop => return result,
                change = lifecycle.changed() => {
                    change.map_err(io::Error::other)?;
                    services.settle_timer(&instance_id);
                    continue;
                }
                _ = sleep_until_some(steady_deadline),
                    if steady_deadline.is_some() =>
                {
                    if let Some(guard) = &startup_guard {
                        if guard.mark_steady().is_ok() {
                            services.log.record("AF-CRASH-005", "steady");
                        } else {
                            af_diagnostics::warning("AF-CRASH-005", "steady_write_failed");
                        }
                    }
                    steady_deadline = None;
                    continue;
                }
                deadline_mono_ms = async {
                    match timer_deadline {
                        Some((mono_ms, instant)) => {
                            tokio::time::sleep_until(instant).await;
                            mono_ms
                        }
                        None => std::future::pending().await,
                    }
                },
                    if timer_deadline.is_some() =>
                {
                    services.settle_timer_deadline(&instance_id, deadline_mono_ms);
                    continue;
                }
                packet = services.input.next(), if status.active() => {
                    tokio::select! {
                        biased;
                        result = &mut stop => return result,
                        change = lifecycle.changed() => { change.map_err(io::Error::other)?; }
                        _ = input_commands::handle(packet, &instance_id, &mut services) => {}
                    }
                    continue;
                }
                _ = event_hub.demand() => {
                    if !status.active() {
                        event_hub.publish(None);
                    }
                    continue;
                }
                Ok(()) = bus_demand_rx.changed() => {
                    let _ = bus_demand_rx.borrow_and_update();
                    services.reconcile_shared_streams(&instance_id);
                    continue;
                }
                Ok(()) = settings_updates.changed() => {
                    let latest = settings_updates.borrow_and_update().clone();
                    services.configure(&latest);
                    services.reconcile_shared_streams(&instance_id);
                    if status.active() {
                        services.input.reconcile(services.taskbar.wants_input()).await;
                    }
                    continue;
                }
                _ = services.lyrics.ready(), if status.active() && services.lyrics_subscribed() => {
                    services.poll_lyrics_updates(&instance_id).await;
                    continue;
                }
                _ = sleep_until_some(lyrics_gate_deadline), if lyrics_gate_deadline.is_some() => {
                    tokio::select! {
                        biased;
                        result = &mut stop => return result,
                        change = lifecycle.changed() => { change.map_err(io::Error::other)?; }
                        _ = timeout(Duration::from_secs(2), services.refresh(&instance_id)) => {}
                    }
                    continue;
                }
                Some(step) = in_flight.next(), if !in_flight.is_empty() => {
                    match step {
                        ConnectionStep::Done { stopping } => {
                            if stopping {
                                services.stop_requested = true;
                                return Ok(());
                            }
                        }
                        ConnectionStep::Dispatch(incoming) => {
                            let IncomingRequest {
                                pipe,
                                mut trace,
                                id,
                                command,
                                deadline,
                            } = incoming;
                            let request_id = id.to_string();
                            let span = tracing::info_span!(
                                "ipc_request",
                                instance_id = &*instance_id,
                                client_pid = u64::from(trace.peer_pid),
                                request_id = request_id.as_str(),
                                command = trace.command
                            );
                            match prepare_command(command, &instance_id, &mut services) {
                                PreparedJob::Ready(result) => {
                                    let result = *result;
                                    if matches!(result, Ok(Reply::Stopping)) {
                                        stop_pending = true;
                                    }
                                    in_flight.push(Box::pin(reply_step(
                                        pipe,
                                        trace,
                                        Some(id),
                                        result,
                                        deadline,
                                    )));
                                }
                                PreparedJob::Background { sampling, job } => {
                                    in_flight.push(Box::pin(background_step(
                                        pipe,
                                        trace,
                                        id,
                                        sampling,
                                        job.instrument(span),
                                        deadline,
                                    )));
                                }
                                PreparedJob::FollowSpectrum { target, band_count } => {
                                    let outcome = tokio::select! {
                                        biased;
                                        result = &mut stop => return result,
                                        change = lifecycle.changed() => {
                                            change.map_err(io::Error::other)?;
                                            continue;
                                        }
                                        result = timeout_at(
                                            deadline,
                                            services.media.selected_identity().instrument(span.clone()),
                                        ) => result,
                                    };
                                    match outcome {
                                        Ok(Ok(selected)) => {
                                            let audio = services.audio.handle();
                                            let ignore_endpoint_mute = services
                                                .settings_changes
                                                .borrow()
                                                .components
                                                .media_bar
                                                .spectrum_ignore_endpoint_mute;
                                            let source =
                                                selected.as_ref().map(|(_, _, s)| s.clone());
                                            let job = async move {
                                                audio
                                                    .spectrum(
                                                        target,
                                                        source,
                                                        band_count,
                                                        ignore_endpoint_mute,
                                                    )
                                                    .await
                                            }
                                            .instrument(span);
                                            in_flight.push(Box::pin(follow_spectrum_step(
                                                pipe, trace, id, deadline, selected, job,
                                            )));
                                        }
                                        Ok(Err(failure)) => {
                                            in_flight.push(Box::pin(reply_step(
                                                pipe,
                                                trace,
                                                Some(id),
                                                Err(failure),
                                                deadline,
                                            )));
                                        }
                                        Err(_) => {
                                            trace.finish("timeout", Some(ErrorCode::Timeout));
                                        }
                                    }
                                }
                                PreparedJob::MediaActivate { target } => {
                                    let outcome = tokio::select! {
                                        biased;
                                        result = &mut stop => return result,
                                        change = lifecycle.changed() => {
                                            change.map_err(io::Error::other)?;
                                            continue;
                                        }
                                        source = timeout_at(
                                            deadline,
                                            services
                                                .media
                                                .source_id_for_target(&target)
                                                .instrument(span.clone()),
                                        ) => source,
                                    };
                                    match outcome {
                                        Ok(Some(source_id)) => {
                                            let job = async move {
                                                let activated = tokio::task::spawn_blocking(
                                                    move || {
                                                        crate::media::activation::activate_source(
                                                            &source_id,
                                                        )
                                                    },
                                                )
                                                .await
                                                .unwrap_or(false);
                                                Ok(Reply::MediaActivated { activated })
                                            }
                                            .instrument(span);
                                            in_flight.push(Box::pin(background_step(
                                                pipe, trace, id, false, job, deadline,
                                            )));
                                        }
                                        Ok(None) => {
                                            in_flight.push(Box::pin(reply_step(
                                                pipe,
                                                trace,
                                                Some(id),
                                                Ok(Reply::MediaActivated { activated: false }),
                                                deadline,
                                            )));
                                        }
                                        Err(_) => {
                                            trace.finish("timeout", Some(ErrorCode::Timeout));
                                        }
                                    }
                                }
                                PreparedJob::QueueInspect => {
                                    let want_lyrics = services.lyrics.enabled();
                                    let outcome = tokio::select! {
                                        biased;
                                        result = &mut stop => return result,
                                        change = lifecycle.changed() => {
                                            change.map_err(io::Error::other)?;
                                            continue;
                                        }
                                        result = timeout_at(
                                            deadline,
                                            refresh_media(
                                                &mut services.media,
                                                &mut services.lyrics,
                                                &services.log,
                                                want_lyrics,
                                            )
                                            .instrument(span.clone()),
                                        ) => result,
                                    };
                                    match outcome {
                                        Ok(smtc_result) => {
                                            let smtc_snapshot =
                                                smtc_result.ok().map(|(snap, _)| snap);
                                            let companion = services.companion.clone();
                                            let id_owned = instance_id.to_string();
                                            let job = async move {
                                                let snapshot =
                                                    companion.inspect(smtc_snapshot.as_ref()).await;
                                                Ok(Reply::Queue {
                                                    instance_id: id_owned,
                                                    snapshot,
                                                })
                                            }
                                            .instrument(span);
                                            in_flight.push(Box::pin(background_step(
                                                pipe, trace, id, false, job, deadline,
                                            )));
                                        }
                                        Err(_) => {
                                            trace.finish("timeout", Some(ErrorCode::Timeout));
                                        }
                                    }
                                }
                                PreparedJob::Direct(command) => {
                                    let peer_pid = trace.peer_pid;
                                    let outcome = tokio::select! {
                                        biased;
                                        result = &mut stop => return result,
                                        change = lifecycle.changed() => {
                                            change.map_err(io::Error::other)?;
                                            continue;
                                        }
                                        result = timeout_at(
                                            deadline,
                                            direct_dispatch(
                                                command,
                                                &instance_id,
                                                peer_pid,
                                                &mut services,
                                            )
                                            .instrument(span),
                                        ) => result,
                                    };
                                    match outcome {
                                        Ok(result) => {
                                            in_flight.push(Box::pin(reply_step(
                                                pipe,
                                                trace,
                                                Some(id),
                                                result,
                                                deadline,
                                            )));
                                        }
                                        Err(_) => {
                                            trace.finish("timeout", Some(ErrorCode::Timeout));
                                        }
                                    }
                                }
                            }
                        }
                        ConnectionStep::VerifySpectrum {
                            pipe,
                            mut trace,
                            id,
                            deadline,
                            selected,
                            result,
                        } => match result {
                            Err(failure) => {
                                in_flight.push(Box::pin(reply_step(
                                    pipe,
                                    trace,
                                    Some(id),
                                    Err(failure),
                                    deadline,
                                )));
                            }
                            Ok(snapshot) => {
                                let outcome = tokio::select! {
                                    biased;
                                    result = &mut stop => return result,
                                    change = lifecycle.changed() => {
                                        change.map_err(io::Error::other)?;
                                        continue;
                                    }
                                    result = timeout_at(deadline, services.media.selected_identity()) => result,
                                };
                                match outcome {
                                    Ok(Ok(current)) if current == selected => {
                                        in_flight.push(Box::pin(reply_step(
                                            pipe,
                                            trace,
                                            Some(id),
                                            Ok(Reply::SpectrumInspected {
                                                instance_id: instance_id.to_string(),
                                                snapshot,
                                            }),
                                            deadline,
                                        )));
                                    }
                                    Ok(Ok(_)) => {
                                        in_flight.push(Box::pin(reply_step(
                                            pipe,
                                            trace,
                                            Some(id),
                                            Err(Failure::Unavailable(
                                                "Media selection changed during spectrum capture"
                                                    .into(),
                                            )),
                                            deadline,
                                        )));
                                    }
                                    Ok(Err(failure)) => {
                                        in_flight.push(Box::pin(reply_step(
                                            pipe,
                                            trace,
                                            Some(id),
                                            Err(failure),
                                            deadline,
                                        )));
                                    }
                                    Err(_) => {
                                        trace.finish("timeout", Some(ErrorCode::Timeout));
                                    }
                                }
                            }
                        },
                    }
                    continue;
                }
                result = listener.connect(), if !stop_pending && in_flight.len() < MAX_IN_FLIGHT => result,
                _ = sleep_until_some(prune_deadline),
                    if prune_deadline.is_some() && status.active() =>
                {
                    services.visibility.mark_pruned();
                    services.prune("hidden");
                    continue;
                }
                _ = refresh.tick(), if platform_refresh || services.update.active() => {
                    if !platform_refresh {
                        continue;
                    }
                    tokio::select! {
                        biased;
                        result = &mut stop => return result,
                        change = lifecycle.changed() => { change.map_err(io::Error::other)?; }
                        _ = timeout(Duration::from_secs(2), services.refresh(&instance_id)) => {}
                    }
                    continue;
                }
            };
            match accepted {
                Ok(()) => {}
                Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA_OS) => {
                    let _ = listener.disconnect();
                    continue;
                }
                Err(error) => return Err(error),
            }
            // 先创建下一实例，再释放已连接的句柄。新连接不复用上一个客户端的 I/O 状态。
            let next = tokio::select! {
                biased;
                result = &mut stop => return result,
                change = lifecycle.changed() => {
                    change.map_err(io::Error::other)?;
                    let _ = listener.disconnect();
                    continue;
                }
                result = timeout(IO_TIMEOUT, next_listener(name, sid, PIPE_INSTANCES)) => {
                    result.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Previous pipe handle did not close"))??
                }
            };
            let pipe = std::mem::replace(&mut listener, next);
            in_flight.push(Box::pin(read_request_step(
                pipe,
                Arc::clone(&sid_arc),
                Arc::clone(&instance_id),
            )));
        }
    }
    .await;
    if result.is_ok()
        && let Some(guard) = &startup_guard
    {
        let _ = guard.mark_clean_shutdown();
    }
    drop(listener);
    drop(in_flight);
    bus_server.stop().await;
    event_server.stop().await;
    services.stop().await;
    result.map(|()| handoff)
}
