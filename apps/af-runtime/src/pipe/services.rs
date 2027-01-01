//! 运行时服务状态容器及媒体、设置、生命周期辅助操作。

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use af_contract::{
    ErrorCode, Failure, LifecycleStatus, Problem, bus as bus_contract,
    diagnostics::PruneResult,
    lyrics::Snapshot as LyricsSnapshot,
    media::{MediaSnapshot, MediaTarget, Playback},
    settings::Settings,
    timer as timer_contract,
};
use af_diagnostics::Log;
use tokio::sync::watch;
use tokio::time::{Instant as AsyncInstant, timeout};

use super::{bus, device_switches, events};
use crate::audio::service::Service as AudioService;
use crate::diagnostics::{
    home::service::Service as Home, memory::Service as Memory, visibility::Visibility,
};
use crate::input::live::Service as InputService;
use crate::lyrics::service::Service as LyricsService;
use crate::metrics::windows::Service as MetricsService;
use crate::notifications::live::Service as NotificationService;
use crate::settings::store::Store as SettingsStore;
use crate::smtc::Smtc;
use crate::timer::Engine as TimerEngine;
use crate::update::service::Service as Update;

pub(super) struct MediaState {
    smtc: Option<Smtc>,
    in_thread_smtc: bool,
    sequence: u64,
    pub(super) events: Option<events::Hub>,
    observed: Option<(String, u64, Playback)>,
    observed_source: Option<String>,
    netease: bool,
    kugou: bool,
    spectrum_ignore_endpoint_mute: bool,
    pub(super) notifications: NotificationService,
    policy: af_media::Policy,
}

pub(super) struct Services {
    pub(super) media: MediaState,
    pub(super) lyrics: LyricsService,
    pub(super) audio: AudioService,
    pub(super) metrics: MetricsService,
    pub(super) input: InputService,
    pub(super) taskbar: crate::taskbar::live::Registry,
    pub(super) settings: Arc<Mutex<SettingsStore>>,
    pub(super) settings_changes: watch::Sender<Settings>,
    source_overrides: (bool, bool, bool),
    pub(super) device_switches: device_switches::Service,
    pub(super) lifecycle: LifecycleStatus,
    pub(super) stop_requested: bool,
    pub(super) log: Log,
    pub(super) home: Home,
    pub(super) memory: Memory,
    pub(super) update: Update,
    pub(super) visibility: Visibility,
    pub(super) timer: TimerEngine,
    pub(super) timer_epoch: AsyncInstant,
    pub(super) bus: Option<bus::Hub>,
    pub(super) force_plugins_disabled: bool,
    pub(super) layout_edit_active: bool,
    pub(super) companion: crate::companion::CompanionService,
    last_lyrics_state: Option<LyricsSnapshot>,
    last_lyrics_doc: Option<Arc<af_lyrics::Document>>,
}

impl Services {
    #[cfg(test)]
    pub(super) fn new(
        lyrics: LyricsService,
        source_overrides: (bool, bool, bool),
        settings: SettingsStore,
        log: Log,
        home: Home,
        update: Update,
    ) -> Self {
        Self::new_with_mode(lyrics, source_overrides, settings, log, home, update, false)
    }

    pub(super) fn new_with_mode(
        lyrics: LyricsService,
        source_overrides: (bool, bool, bool),
        settings: SettingsStore,
        log: Log,
        home: Home,
        update: Update,
        in_thread_smtc: bool,
    ) -> Self {
        let (netease, kugou, notifications) = source_overrides;
        let initial = settings.snapshot().current;
        let mut services = Self {
            lyrics,
            media: MediaState {
                smtc: None,
                in_thread_smtc,
                sequence: 0,
                events: None,
                observed: None,
                observed_source: None,
                netease,
                kugou,
                spectrum_ignore_endpoint_mute: false,
                notifications: NotificationService::new(notifications),
                policy: af_media::Policy::default(),
            },
            audio: AudioService::new(),
            metrics: MetricsService::new(),
            input: InputService::new(),
            taskbar: crate::taskbar::live::Registry::default(),
            settings: Arc::new(Mutex::new(settings)),
            settings_changes: watch::channel(initial.clone()).0,
            source_overrides,
            device_switches: device_switches::Service::default(),
            lifecycle: LifecycleStatus::default(),
            stop_requested: false,
            log,
            home,
            memory: Memory::default(),
            update,
            visibility: Visibility::default(),
            timer: TimerEngine::new(),
            timer_epoch: AsyncInstant::now(),
            bus: None,
            force_plugins_disabled: false,
            layout_edit_active: false,
            companion: crate::companion::CompanionService::new(),
            last_lyrics_state: None,
            last_lyrics_doc: None,
        };
        services.configure(&initial);
        services.log.record("AF-IPC-100", "ready");
        services
    }

    pub(super) fn effective_plugins_enabled(&self, settings: &Settings) -> bool {
        settings.application.plugins_enabled && !self.force_plugins_disabled
    }

    pub(super) fn metrics_plugin_enabled(&self, settings: &Settings) -> bool {
        let state = af_contract::plugins::builtin_catalog()
            .into_iter()
            .find(|manifest| manifest.id == "metrics")
            .map(|manifest| settings.plugins.resolve_state(&manifest));
        self.effective_plugins_enabled(settings)
            && (settings.metrics.enabled
                || state == Some(af_contract::plugins::PluginInstallState::Enabled))
            && !matches!(
                state,
                Some(
                    af_contract::plugins::PluginInstallState::InstalledDisabled
                        | af_contract::plugins::PluginInstallState::Quarantined
                )
            )
    }

    pub(super) fn timer_now(&self) -> (u64, i64) {
        let mono_ms = u64::try_from(self.timer_epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| {
                i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
            });
        (mono_ms, unix_ms)
    }

    pub(super) fn timer_deadline(&self) -> Option<(u64, AsyncInstant)> {
        self.timer.next_deadline_mono_ms().and_then(|deadline_ms| {
            self.timer_epoch
                .checked_add(Duration::from_millis(deadline_ms))
                .map(|instant| (deadline_ms, instant))
        })
    }

    pub(super) fn publish_timer_events(
        &self,
        instance_id: &str,
        events: Vec<(timer_contract::EventKind, timer_contract::Snapshot)>,
    ) {
        for (kind, snapshot) in events {
            if matches!(kind, timer_contract::EventKind::Completed { .. }) {
                self.log.record("AF-TIMER-003", "completed");
            }
            if let Some(bus) = &self.bus {
                bus.publish(instance_id, bus_contract::Payload::Timer { kind, snapshot });
            }
        }
    }

    pub(super) fn settle_timer_at(&mut self, instance_id: &str, mono_ms: u64, unix_ms: i64) {
        let events = self.timer.advance_to(mono_ms, unix_ms);
        self.publish_timer_events(instance_id, events);
    }

    pub(super) fn settle_timer(&mut self, instance_id: &str) {
        let (mono_ms, unix_ms) = self.timer_now();
        self.settle_timer_at(instance_id, mono_ms, unix_ms);
    }

    pub(super) fn settle_timer_deadline(&mut self, instance_id: &str, min_mono_ms: u64) {
        let (mono_ms, unix_ms) = self.timer_now();
        self.settle_timer_at(instance_id, mono_ms.max(min_mono_ms), unix_ms);
    }

    pub(super) fn configure(&mut self, settings: &Settings) {
        let (netease, kugou, notifications) = self.source_overrides;
        let media = &settings.media_and_notifications;
        self.media.netease = media.netease_source || netease;
        self.media.kugou = media.kugou_source || kugou;
        self.media.spectrum_ignore_endpoint_mute =
            settings.components.media_bar.spectrum_ignore_endpoint_mute;
        self.media.policy.clone_from(&media.policy);
        if let Some(smtc) = &mut self.media.smtc {
            smtc.configure(&self.media.policy, self.media.netease, self.media.kugou);
        }
        let mut options = media.notifications.clone();
        options.enabled |= notifications;
        self.media.notifications.configure(options);
        if self.input.configure(
            settings.interaction.bindings,
            &settings.interaction.device_hotkeys,
        ) {
            self.device_switches.clear();
        }
        self.lyrics.configure(
            &settings.lyrics,
            settings.components.media_bar.lyrics_word_by_word,
        );
        self.last_lyrics_state = None;
        self.last_lyrics_doc = None;
        if let Some(hub) = &self.bus {
            hub.clear_lyrics();
        }
    }

    pub(super) fn bus_demand(&self) -> bus::BusDemand {
        self.bus
            .as_ref()
            .map_or_else(bus::BusDemand::default, bus::Hub::demand)
    }

    pub(super) fn lyrics_subscribed(&self) -> bool {
        self.bus_demand().lyrics_count > 0
    }

    pub(super) fn wants_media_refresh(&self) -> bool {
        let demand = self.bus_demand();
        self.visibility.any_visible()
            || self.media.events.as_ref().is_some_and(events::Hub::active)
            || self.media.notifications.enabled()
            || self.input.mouse_active()
            || demand.lyrics_count > 0
            || demand.spectrum_needs_media()
    }

    pub(super) fn reconcile_shared_streams(&mut self, instance_id: &str) {
        let demand = self.bus_demand();
        let active = self.lifecycle.active();

        // 1) 常驻流式频谱：按目标独立对账；仅 FollowMedia/MediaApplication 受播放态门控。
        let spectrum_configs = resolve_spectrum_configs(
            active,
            &demand.spectrum_demands,
            self.media.observed_source(),
            self.media.is_playing(),
            self.media.spectrum_ignore_endpoint_mute,
        );
        if let Some(hub) = &self.bus {
            let hub_for_spectrum = hub.clone();
            if spectrum_configs.is_empty() {
                hub.clear_spectrum();
            } else {
                let active_targets: Vec<_> = spectrum_configs
                    .iter()
                    .map(|config| config.target.clone())
                    .collect();
                hub.retain_spectrum_targets(&active_targets);
            }
            self.audio.reconcile_streams(
                spectrum_configs,
                Arc::new(move |target, snapshot| {
                    hub_for_spectrum.publish_spectrum(target, snapshot);
                }),
            );

            // 2) 共享性能指标：插件未启用、0 订阅或非活跃生命周期自动停采并释放 PDH GPU 查询。
            let settings = self.settings_changes.borrow().clone();
            let metrics_allowed = self.metrics_plugin_enabled(&settings);
            let hub_for_metrics = hub.clone();
            let instance_owned = instance_id.to_owned();
            self.metrics.reconcile_stream(
                active && metrics_allowed && demand.metrics_count > 0,
                demand.metrics_gpu,
                Arc::new(move |snapshot| {
                    hub_for_metrics
                        .publish(&instance_owned, bus_contract::Payload::Metrics { snapshot });
                }),
            );
        } else {
            self.audio.stop_stream();
            self.metrics.stop_stream();
        }

        // 3) 歌词无订阅时取消在途后台取词并清理旧总线缓存（保留已有检索缓存供按需 CLI 快速读取）。
        if demand.lyrics_count == 0 {
            self.lyrics.clear_selection();
            self.last_lyrics_state = None;
            self.last_lyrics_doc = None;
            if let Some(hub) = &self.bus {
                hub.clear_lyrics();
            }
        }
    }

    pub(super) async fn poll_lyrics_updates(&mut self, instance_id: &str) {
        if let Some(lyric_snapshot) = self.lyrics.poll_active_update().await {
            self.publish_lyrics_if_changed(instance_id, &lyric_snapshot);
        }
    }

    pub(super) fn publish_lyrics_if_changed(
        &mut self,
        instance_id: &str,
        snapshot: &LyricsSnapshot,
    ) {
        let (snap, document) = self.lyrics.current_publication(snapshot);
        let doc_same = match (&self.last_lyrics_doc, &document) {
            (None, None) => true,
            (Some(prev), Some(next)) => Arc::ptr_eq(prev, next) || prev == next,
            _ => false,
        };
        if self.last_lyrics_state.as_ref() == Some(&snap) && doc_same {
            return;
        }
        self.last_lyrics_state = Some(snap.clone());
        self.last_lyrics_doc = document.clone();
        if let Some(hub) = &self.bus {
            hub.publish_lyrics(instance_id, snap, document);
        }
    }

    pub(super) async fn lifecycle_changed(&mut self, status: LifecycleStatus) {
        if self.lifecycle.generation != status.generation {
            self.update.cancel_install();
            self.log.record(
                "AF-IPC-101",
                if status.active() { "active" } else { "paused" },
            );
            self.taskbar.invalidate();
            self.visibility = Visibility::default();
            self.device_switches.clear();
            self.input.stop().await;
            self.audio.invalidate();
            self.metrics.stop_stream();
            if let Some(hub) = &self.bus {
                hub.clear_spectrum();
                hub.clear_lyrics();
            }
            self.lyrics.clear_selection();
            self.last_lyrics_state = None;
            self.last_lyrics_doc = None;
            self.media.notifications.clear();
            self.media.observed = None;
            self.media.observed_source = None;
            if let Some(events) = &self.media.events {
                if status.active() {
                    events.invalidate();
                } else {
                    events.publish(None);
                }
            }
            if let Some(smtc) = self.media.smtc.take() {
                self.media.sequence = smtc.sequence();
                let _ = timeout(Duration::from_millis(700), smtc.stop()).await;
            }
        }
        self.lifecycle = status;
    }

    pub(super) async fn stop(&mut self) {
        self.log.record("AF-IPC-102", "starting");
        self.device_switches.clear();
        self.taskbar.invalidate();
        let smtc = self.media.smtc.take();
        let stop_media = async {
            if let Some(smtc) = smtc {
                smtc.stop().await;
            }
        };
        let stop_background = async {
            tokio::join!(
                stop_media,
                self.lyrics.stop(),
                self.audio.wait_idle(),
                self.metrics.wait_idle(),
                self.home.stop(),
                self.update.stop()
            );
        };
        let (_, background) = tokio::join!(
            self.input.stop(),
            timeout(Duration::from_millis(900), stop_background)
        );
        self.log.record(
            "AF-IPC-102",
            if background.is_ok() {
                "complete"
            } else {
                "timed_out"
            },
        );
        self.log.stop();
    }

    pub(super) fn prune(&mut self, reason: &'static str) -> PruneResult {
        let result = PruneResult {
            audio_snapshots: self.audio.prune_readbacks(),
            lyric_history: self.lyrics.prune_history(),
        };
        if !self.lyrics_subscribed() {
            self.last_lyrics_state = None;
            self.last_lyrics_doc = None;
            if let Some(hub) = &self.bus {
                hub.clear_lyrics();
            }
        }
        self.log.record("AF-IPC-103", reason);
        result
    }

    pub(super) async fn refresh(&mut self, instance_id: &str) {
        self.input.reconcile(self.taskbar.wants_input()).await;
        if !self.input.pending() {
            self.device_switches
                .commit_due(
                    &mut self.audio,
                    &self.taskbar,
                    self.input.hotkey_generation(),
                    &self.log,
                )
                .await;
        }
        if self.wants_media_refresh() {
            let want_lyrics = self.lyrics_subscribed();
            if let Ok((_, Some(lyric_snapshot))) =
                refresh_media(&mut self.media, &mut self.lyrics, &self.log, want_lyrics).await
            {
                self.publish_lyrics_if_changed(instance_id, &lyric_snapshot);
            }
            self.reconcile_shared_streams(instance_id);
        }
    }
}

impl MediaState {
    pub(super) fn observed_source(&self) -> Option<&str> {
        self.observed_source.as_deref()
    }

    pub(super) fn is_playing(&self) -> bool {
        self.observed
            .as_ref()
            .is_some_and(|(_, _, playback)| *playback == Playback::Playing)
    }

    pub(super) fn clear_observed(&mut self) {
        self.observed = None;
        self.observed_source = None;
    }

    pub(super) async fn source_id_for_target(&mut self, target: &MediaTarget) -> Option<String> {
        let smtc = self.ensure_smtc().await.ok()?;
        let snap = smtc.snapshot().await.ok()?;
        snap.sessions
            .into_iter()
            .find(|session| session.key == target.key && session.generation == target.generation)
            .map(|session| session.source_id)
    }

    pub(super) async fn ensure_smtc(&mut self) -> Result<&mut Smtc, Failure> {
        match &mut self.smtc {
            Some(smtc) => Ok(smtc),
            slot @ None => {
                let mut smtc = if self.in_thread_smtc {
                    Smtc::start_with_mode(self.netease, self.kugou, self.sequence, true).await
                } else {
                    Smtc::start(self.netease, self.kugou, self.sequence).await
                }
                .map_err(|error| Failure::Unavailable(error.to_string().into()))?;
                smtc.configure(&self.policy, self.netease, self.kugou);
                Ok(slot.insert(smtc))
            }
        }
    }

    pub(super) async fn selected_identity(
        &mut self,
    ) -> Result<Option<(String, u64, String)>, Failure> {
        let snapshot = self
            .ensure_smtc()
            .await?
            .snapshot()
            .await
            .map_err(|error| Failure::Unavailable(error.to_string().into()))?;
        Ok(snapshot.selected().map(|session| {
            (
                session.key.clone(),
                session.generation,
                session.source_id.clone(),
            )
        }))
    }
}

pub(super) fn audio_outcome(status: af_audio::device::Status) -> &'static str {
    use af_audio::device::Status;
    match status {
        Status::Applied => "applied",
        Status::Unchanged => "unchanged",
        Status::Unavailable | Status::Unsupported => "unavailable",
        _ => "failed",
    }
}

pub(super) fn media_target<'a>(
    media: &'a mut MediaState,
    instance_id: &str,
    target: &MediaTarget,
) -> Result<&'a mut Smtc, Failure> {
    if instance_id != target.instance_id {
        return Err(Failure::Rejected(
            "The runtime instance changed. Read the current media list again".into(),
        ));
    }
    media.smtc.as_mut().ok_or_else(|| {
        Failure::Rejected("Read the current media list before targeting a session".into())
    })
}

pub(super) async fn refresh_media(
    media: &mut MediaState,
    lyrics: &mut LyricsService,
    log: &Log,
    observe_lyrics: bool,
) -> Result<(MediaSnapshot, Option<LyricsSnapshot>), Failure> {
    let snapshot = async {
        media
            .ensure_smtc()
            .await?
            .snapshot()
            .await
            .map_err(|error| Failure::Unavailable(error.to_string().into()))
    }
    .await
    .inspect_err(|_| {
        if media.observed.take().is_some() {
            log.record("AF-MEDIA-100", "unavailable");
        }
        media.observed_source = None;
        if let Some(events) = &media.events {
            events.publish(None);
        }
        lyrics.clear_selection();
        media.notifications.clear();
    })?;
    if let Some(events) = &media.events {
        events.publish(Some(snapshot.clone()));
    }
    let observed = snapshot
        .selected()
        .map(|session| (session.key.clone(), session.generation, session.playback));
    media.observed_source = snapshot.selected().map(|session| session.source_id.clone());
    if observed != media.observed {
        log.record(
            "AF-MEDIA-100",
            if observed.is_some() {
                "changed"
            } else {
                "empty"
            },
        );
        media.observed = observed;
    }
    media.notifications.observe(&snapshot);
    let lyric_snapshot = if observe_lyrics {
        Some(lyrics.observe(&snapshot).await)
    } else {
        None
    };
    Ok((snapshot, lyric_snapshot))
}

pub(super) fn resolve_spectrum_configs(
    active: bool,
    demands: &[bus::SpectrumDemand],
    observed_source: Option<&str>,
    is_playing: bool,
    ignore_endpoint_mute: bool,
) -> Vec<crate::audio::core::StreamConfig> {
    if !active {
        return Vec::new();
    }
    demands
        .iter()
        .filter_map(|spec| {
            let needs_media = matches!(
                spec.target,
                af_contract::spectrum::Target::FollowMedia
                    | af_contract::spectrum::Target::MediaApplication
            );
            if needs_media && !is_playing {
                return None;
            }
            Some(crate::audio::core::StreamConfig {
                target: spec.target.clone(),
                media_source: needs_media
                    .then(|| observed_source.map(str::to_owned))
                    .flatten(),
                band_count: spec.bands,
                fps: spec.fps,
                ignore_endpoint_mute,
            })
        })
        .collect()
}

pub(super) async fn settings_work<T: Send + 'static>(
    settings: &Arc<Mutex<SettingsStore>>,
    operation: impl FnOnce(&mut SettingsStore) -> io::Result<T> + Send + 'static,
) -> Result<T, Failure> {
    let settings = Arc::clone(settings);
    tokio::task::spawn_blocking(move || {
        let mut store = settings
            .lock()
            .map_err(|_| io::Error::other("Settings writer is unavailable"))?;
        operation(&mut store)
    })
    .await
    .map_err(|_| {
        Failure::Unavailable(Problem::new(
            ErrorCode::SettingsWrite,
            "Settings worker unavailable",
        ))
    })?
    .map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidInput {
            Failure::Contract(Problem::new(ErrorCode::SettingsInvalid, error.to_string()))
        } else {
            Failure::Unavailable(Problem::new(
                ErrorCode::SettingsWrite,
                "Settings operation failed",
            ))
        }
    })
}

#[cfg(test)]
mod tests {
    use af_contract::spectrum::Target;

    use super::{bus::SpectrumDemand, resolve_spectrum_configs};
    use crate::audio::core::StreamConfig;

    fn demand(target: Target, bands: usize, fps: u8) -> SpectrumDemand {
        SpectrumDemand {
            target,
            bands,
            fps,
            count: 1,
        }
    }

    #[test]
    fn resolve_spectrum_configs_handles_empty_paused_mixed_endpoint_and_inactive() {
        // 0 订阅
        assert!(resolve_spectrum_configs(true, &[], Some("cloudmusic"), true, false).is_empty());

        // 暂停态仅 FollowMedia：停流
        let follow_only = [demand(Target::FollowMedia, 14, 24)];
        assert!(
            resolve_spectrum_configs(true, &follow_only, Some("cloudmusic"), false, false)
                .is_empty()
        );

        // 暂停态混合 FollowMedia + SystemDefault：保留 SystemDefault，不附加 media_source
        let mixed = [
            demand(Target::SystemDefault, 16, 20),
            demand(Target::FollowMedia, 14, 24),
        ];
        assert_eq!(
            resolve_spectrum_configs(true, &mixed, Some("cloudmusic"), false, false),
            vec![StreamConfig {
                target: Target::SystemDefault,
                media_source: None,
                band_count: 16,
                fps: 20,
                ignore_endpoint_mute: false,
            }]
        );

        // Endpoint 不被暂停态饿死
        let endpoint = Target::Endpoint {
            instance_id: "inst-1".into(),
            endpoint_id: "ep-1".into(),
        };
        let endpoint_and_media = [
            demand(Target::MediaApplication, 12, 15),
            demand(endpoint.clone(), 20, 30),
        ];
        assert_eq!(
            resolve_spectrum_configs(true, &endpoint_and_media, Some("cloudmusic"), false, false),
            vec![StreamConfig {
                target: endpoint.clone(),
                media_source: None,
                band_count: 20,
                fps: 30,
                ignore_endpoint_mute: false,
            }]
        );

        // 播放态保留全部目标并仅为跟随媒体目标透传 observed_source
        assert_eq!(
            resolve_spectrum_configs(true, &endpoint_and_media, Some("cloudmusic"), true, false),
            vec![
                StreamConfig {
                    target: Target::MediaApplication,
                    media_source: Some("cloudmusic".into()),
                    band_count: 12,
                    fps: 15,
                    ignore_endpoint_mute: false,
                },
                StreamConfig {
                    target: endpoint.clone(),
                    media_source: None,
                    band_count: 20,
                    fps: 30,
                    ignore_endpoint_mute: false,
                },
            ]
        );

        // 忽略端点静音开关透传至所有目标配置
        assert_eq!(
            resolve_spectrum_configs(true, &endpoint_and_media, Some("cloudmusic"), true, true),
            vec![
                StreamConfig {
                    target: Target::MediaApplication,
                    media_source: Some("cloudmusic".into()),
                    band_count: 12,
                    fps: 15,
                    ignore_endpoint_mute: true,
                },
                StreamConfig {
                    target: endpoint,
                    media_source: None,
                    band_count: 20,
                    fps: 30,
                    ignore_endpoint_mute: true,
                },
            ]
        );

        // 非活跃生命周期（锁屏/休眠）全停
        assert!(
            resolve_spectrum_configs(false, &mixed, Some("cloudmusic"), true, false).is_empty()
        );
        assert!(
            resolve_spectrum_configs(false, &endpoint_and_media, Some("cloudmusic"), true, true)
                .is_empty()
        );
    }

    #[test]
    fn metrics_plugin_enabled_gates_zero_sampling_states() {
        use af_contract::{identity, plugins::builtin_catalog, settings::Settings};
        use af_diagnostics::Log;

        use super::Services;
        use crate::{
            diagnostics::home::service::Service as Home,
            lyrics::{OnlineSources, service::Service as LyricsService},
            settings::store::Store as SettingsStore,
            update::service::Service as Update,
        };

        let dir = tempfile::tempdir().unwrap();
        let settings_store = SettingsStore::open(dir.path().to_path_buf()).unwrap();
        let log = Log::new(dir.path().join(identity::LOGS_SUBDIR));
        let lyrics = LyricsService::new(Vec::new(), OnlineSources::default()).unwrap();
        let mut services = Services::new(
            lyrics,
            (false, false, false),
            settings_store,
            log,
            Home::load(dir.path()),
            Update::new(dir.path(), None),
        );
        let manifest = builtin_catalog()
            .into_iter()
            .find(|m| m.id == "metrics")
            .expect("metrics manifest");

        // 默认 NotInstalled：零指标采样。
        let mut settings = Settings::default();
        assert!(!services.metrics_plugin_enabled(&settings));

        // 安装并启用：放行采样。
        settings.plugins.set_state(&manifest, true, true);
        settings.metrics.enabled = true;
        assert!(services.metrics_plugin_enabled(&settings));

        // 禁用插件：立即停采。
        settings.plugins.set_state(&manifest, true, false);
        settings.metrics.enabled = false;
        assert!(!services.metrics_plugin_enabled(&settings));

        // 即使 metrics.enabled 为 true，若 plugins 状态为 InstalledDisabled 仍禁止采样。
        settings.metrics.enabled = true;
        assert!(!services.metrics_plugin_enabled(&settings));

        // 恢复启用后关闭全局插件总开关：禁止采样。
        settings.plugins.set_state(&manifest, true, true);
        settings.application.plugins_enabled = false;
        assert!(!services.metrics_plugin_enabled(&settings));

        // 安全模式强制禁用插件：禁止采样。
        settings.application.plugins_enabled = true;
        services.force_plugins_disabled = true;
        assert!(!services.metrics_plugin_enabled(&settings));
    }

    #[tokio::test]
    async fn settle_timer_deadline_broadcasts_completed_even_on_early_wakeup() {
        use std::collections::BTreeSet;
        use std::time::Duration;

        use af_client::watch_bus_at;
        use af_contract::{
            bus::{Payload, Topic},
            identity,
            timer::{Action, EventKind, Mode, Snapshot, State},
        };
        use af_diagnostics::Log;
        use af_wire::security;
        use uuid::Uuid;

        use super::{Services, bus};
        use crate::{
            diagnostics::home::service::Service as Home,
            lyrics::{OnlineSources, service::Service as LyricsService},
            settings::store::Store as SettingsStore,
            update::service::Service as Update,
        };

        let dir = tempfile::tempdir().unwrap();
        let settings = SettingsStore::open(dir.path().to_path_buf()).unwrap();
        let log = Log::new(dir.path().join(identity::LOGS_SUBDIR));
        let lyrics = LyricsService::new(Vec::new(), OnlineSources::default()).unwrap();
        let mut services = Services::new(
            lyrics,
            (false, false, false),
            settings,
            log,
            Home::load(dir.path()),
            Update::new(dir.path(), None),
        );

        let sid = security::current_logon_sid().unwrap();
        let base = format!(r"\\.\pipe\af-services-timer-{}", Uuid::new_v4());
        let (bus_server, bus_hub) = bus::Server::start(
            &base,
            &sid,
            "inst-timer-settle",
            Snapshot::default(),
            bus::SettingsSummary {
                revision: 1,
                theme: "af".into(),
                plugins_enabled: true,
            },
        )
        .unwrap();
        services.bus = Some(bus_hub);

        // 启动 5 秒倒计时；此时单调时钟尚未到达 deadline，模拟定时器提前唤醒场景。
        let (start_mono, start_unix) = services.timer_now();
        let (start_events, _) = services
            .timer
            .apply_with_events(
                Action::Start {
                    mode: Mode::Countdown { duration_ms: 5_000 },
                },
                None,
                start_mono,
                start_unix,
            )
            .unwrap();
        services.publish_timer_events("inst-timer-settle", start_events);

        let (deadline_ms, _) = services
            .timer_deadline()
            .expect("running countdown should expose a deadline");
        assert_eq!(deadline_ms, start_mono + 5_000);
        assert!(services.timer_now().0 < deadline_ms);

        // 即使 timer_now() 略早于 deadline_ms，settle_timer_deadline 也必须结算并向总线广播 Completed。
        services.settle_timer_deadline("inst-timer-settle", deadline_ms);
        assert_eq!(services.timer.state(), State::Completed);
        assert_eq!(services.timer_deadline(), None);

        let completed = watch_bus_at(
            &base,
            &sid,
            BTreeSet::from([Topic::Timer]),
            None,
            1,
            Duration::from_secs(3),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(completed.len(), 1);
        assert!(matches!(
            &completed[0].payload,
            Payload::Timer {
                kind: EventKind::Completed {
                    phase: None,
                    completed_focus_count: 0,
                },
                snapshot,
            } if snapshot.state == State::Completed && snapshot.remaining_ms == Some(0)
        ));

        // 切换模式后重置为 Idle 且无到期计划，同时广播 ModeChanged。
        let (mode_mono, mode_unix) = services.timer_now();
        let (mode_events, _) = services
            .timer
            .apply_with_events(
                Action::SetMode {
                    mode: Mode::Stopwatch,
                },
                None,
                mode_mono,
                mode_unix,
            )
            .unwrap();
        services.publish_timer_events("inst-timer-settle", mode_events);
        assert_eq!(services.timer.state(), State::Idle);
        assert_eq!(services.timer_deadline(), None);

        let mode_changed = watch_bus_at(
            &base,
            &sid,
            BTreeSet::from([Topic::Timer]),
            Some(completed[0].cursor.clone()),
            1,
            Duration::from_secs(3),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(mode_changed.len(), 1);
        assert!(matches!(
            &mode_changed[0].payload,
            Payload::Timer {
                kind: EventKind::ModeChanged,
                snapshot,
            } if snapshot.state == State::Idle && snapshot.mode == Mode::Stopwatch
        ));

        bus_server.stop().await;
        services.stop().await;
    }
}
