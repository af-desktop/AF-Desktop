//! 由常驻进程持有的有界 Core Audio 工作槽和读数缓存。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use af_audio::{
    device::{Choice, Direction},
    volume::Change,
};
use af_contract::{
    Failure,
    audio::{
        ApplicationVolume, BatteryLevel, BluetoothDevice, ControlResult, DefaultResult, Device,
        ReadState, RoutableApplication, RouteResult, Snapshot, SpatialState,
    },
    spectrum,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::{
    bluetooth, core, core::StreamConfig, core::notifications::WatcherSlot,
    spectrum_stream::SpectrumStream,
};
use crate::winrt;

const WORK_QUEUE_WAIT: Duration = Duration::from_millis(250);
const READ_TIMEOUT: Duration = Duration::from_millis(1_250);
const BLUETOOTH_TIMEOUT: Duration = Duration::from_millis(2_250);
const BLUETOOTH_CATALOG_TIMEOUT: Duration = Duration::from_millis(1_850);
const BLUETOOTH_BATTERY_TIMEOUT: Duration = Duration::from_millis(2_050);
const BLUETOOTH_DEVICES_TTL: Duration = Duration::from_secs(8);
const BLUETOOTH_BATTERY_TTL: Duration = Duration::from_secs(20);
const BLUETOOTH_BATTERY_CACHE_LIMIT: usize = 64;
const MAX_FALLBACK_WATCHERS: usize = 8;

#[derive(Default)]
struct Caches {
    generation: u64,
    devices: Option<Snapshot<Device>>,
    sessions: Option<Snapshot<ApplicationVolume>>,
    applications: Option<Snapshot<RoutableApplication>>,
    bluetooth_devices: Option<(Instant, Vec<BluetoothDevice>)>,
    bluetooth_battery: HashMap<String, (Instant, (BluetoothDevice, BatteryLevel))>,
}

struct WatcherCell {
    slot: Arc<WatcherSlot>,
    used: bool,
}

impl Default for WatcherCell {
    fn default() -> Self {
        Self {
            slot: Arc::new(WatcherSlot::default()),
            used: false,
        }
    }
}

#[derive(Default)]
struct DrainState {
    tasks: Vec<tokio::task::JoinHandle<()>>,
    fallback_threads: Vec<std::thread::JoinHandle<()>>,
    fallback_watchers: Vec<Arc<WatcherSlot>>,
}

#[derive(Clone)]
pub(crate) struct Handle {
    slot: Arc<Semaphore>,
    bluetooth_slot: Arc<Semaphore>,
    caches: Arc<Mutex<Caches>>,
    watcher: Arc<Mutex<WatcherCell>>,
}

pub(crate) struct Service {
    handle: Handle,
    bluetooth_apartment: Option<winrt::Apartment>,
    spectrum_stream: Mutex<SpectrumStream>,
    draining: Arc<Mutex<DrainState>>,
}

impl Service {
    pub fn new() -> Self {
        Self {
            handle: Handle {
                slot: Arc::new(Semaphore::new(1)),
                bluetooth_slot: Arc::new(Semaphore::new(1)),
                caches: Arc::new(Mutex::new(Caches::default())),
                watcher: Arc::new(Mutex::new(WatcherCell::default())),
            },
            bluetooth_apartment: None,
            spectrum_stream: Mutex::new(SpectrumStream::new()),
            draining: Arc::new(Mutex::new(DrainState::default())),
        }
    }

    pub fn reconcile_streams(
        &self,
        desired: Vec<StreamConfig>,
        publish: Arc<dyn Fn(spectrum::Target, spectrum::Snapshot) + Send + Sync + 'static>,
    ) {
        if desired.is_empty() {
            self.stop_stream();
            return;
        }
        let watcher = self.handle.acquire_watcher();
        let (retired, has_running) = {
            let mut stream = self
                .spectrum_stream
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let retired = stream.reconcile(desired, &watcher, publish);
            (retired, stream.has_running())
        };
        self.retire_threads(retired);
        if !has_running && self.handle.slot.available_permits() > 0 {
            self.retire_watcher();
        }
    }

    pub fn stop_stream(&self) {
        let retired = {
            let mut stream = self
                .spectrum_stream
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            stream.stop()
        };
        self.retire_threads(retired);
        if self.handle.slot.available_permits() > 0 {
            self.retire_watcher();
        }
    }

    pub fn clear_stream_latest(&self) {
        let stream = self
            .spectrum_stream
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        stream.clear_latest();
    }

    pub fn fresh_stream_spectrum(
        &self,
        target: &spectrum::Target,
        media_source: Option<&str>,
        is_playing: bool,
        band_count: usize,
    ) -> Option<spectrum::Snapshot> {
        self.spectrum_stream.lock().ok()?.fresh_snapshot(
            target,
            media_source,
            is_playing,
            band_count,
        )
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    pub fn bluetooth_handle(&mut self) -> Result<Handle, Failure> {
        self.start_bluetooth()?;
        Ok(self.handle.clone())
    }

    pub fn invalidate(&mut self) {
        self.stop_stream();
        self.retire_watcher();
        self.prune_readbacks();
        self.bluetooth_apartment = None;
    }

    pub fn prune_readbacks(&mut self) -> usize {
        let mut caches = self.handle.lock_caches();
        caches.generation = caches.generation.wrapping_add(1);
        let battery_removed = caches.bluetooth_battery.len();
        caches.bluetooth_battery.clear();
        [
            caches.devices.take().is_some(),
            caches.sessions.take().is_some(),
            caches.applications.take().is_some(),
            caches.bluetooth_devices.take().is_some(),
        ]
        .into_iter()
        .filter(|removed| *removed)
        .count()
            + battery_removed
    }

    pub async fn wait_idle(&self) {
        self.stop_stream();
        self.retire_watcher();
        self.drain_all().await;
        let (_, _) = tokio::join!(
            self.handle.slot.acquire(),
            self.handle.bluetooth_slot.acquire()
        );
        // 在途单次 Core Audio 探针可能刚刚重启过通知监听，许可归还后再收尾一次。
        self.retire_watcher();
        self.drain_all().await;
    }

    fn retire_threads(&self, handles: Vec<std::thread::JoinHandle<()>>) {
        if handles.is_empty() {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let mut spawned = Vec::with_capacity(handles.len());
            for handle in handles {
                spawned.push(rt.spawn_blocking(move || {
                    let _ = handle.join();
                }));
            }
            let mut guard = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.tasks.retain(|task| !task.is_finished());
            guard.tasks.extend(spawned);
        } else {
            let mut guard = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .fallback_threads
                .retain(|handle| !handle.is_finished());
            guard.fallback_threads.extend(handles);
        }
    }

    fn retire_watcher(&self) {
        let old_watcher = {
            let mut cell = self
                .handle
                .watcher
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !cell.used {
                return;
            }
            let next = WatcherCell::default();
            std::mem::replace(&mut *cell, next).slot
        };
        // 先置换出独立槽位再请求停机并异步 join，避免后续 ensure_started 复用已停槽位或被旧回收误杀。
        old_watcher.request_stop();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let task = rt.spawn_blocking(move || old_watcher.stop());
            let mut guard = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.tasks.retain(|existing| !existing.is_finished());
            guard.tasks.push(task);
        } else {
            let stale = {
                let mut guard = self
                    .draining
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.fallback_watchers.len() >= MAX_FALLBACK_WATCHERS {
                    std::mem::take(&mut guard.fallback_watchers)
                } else {
                    guard.fallback_watchers.push(old_watcher);
                    return;
                }
            };
            // WatcherSlot 当前未暴露 is_finished()；释放锁后回收溢出旧槽，防止无界堆积。
            for watcher in stale {
                watcher.stop();
            }
            let mut guard = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.fallback_watchers.push(old_watcher);
        }
    }

    async fn drain_all(&self) {
        let (tasks, fallback_threads, fallback_watchers) = {
            let mut guard = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                std::mem::take(&mut guard.tasks),
                std::mem::take(&mut guard.fallback_threads),
                std::mem::take(&mut guard.fallback_watchers),
            )
        };
        for task in tasks {
            let _ = task.await;
        }
        if !fallback_threads.is_empty() || !fallback_watchers.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                for handle in fallback_threads {
                    let _ = handle.join();
                }
                for watcher in fallback_watchers {
                    watcher.stop();
                }
            })
            .await;
        }
    }

    pub async fn devices(&mut self) -> Result<Snapshot<Device>, Failure> {
        self.handle.devices().await
    }

    pub async fn sessions(&mut self) -> Result<Snapshot<ApplicationVolume>, Failure> {
        self.handle.sessions().await
    }

    fn start_bluetooth(&mut self) -> Result<(), Failure> {
        if self.bluetooth_apartment.is_none() {
            // 保持进程 MTA 存活。逐次结束最后一个 apartment 会卡住蓝牙工厂的下一次调用。
            self.bluetooth_apartment = Some(winrt::Apartment::start().map_err(|error| {
                Failure::Unavailable(format!("Bluetooth initialization failed: {error}").into())
            })?);
        }
        Ok(())
    }

    pub async fn apply_application(
        &mut self,
        application_id: String,
        change: Change,
    ) -> Result<ControlResult, Failure> {
        self.handle.apply_application(application_id, change).await
    }

    pub async fn set_default(
        &mut self,
        endpoint_id: String,
        direction: Direction,
        communications: bool,
    ) -> Result<DefaultResult, Failure> {
        self.handle
            .set_default(endpoint_id, direction, communications)
            .await
    }
}

impl Handle {
    fn acquire_watcher(&self) -> Arc<WatcherSlot> {
        let mut cell = self
            .watcher
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cell.used = true;
        Arc::clone(&cell.slot)
    }

    fn lock_caches(&self) -> MutexGuard<'_, Caches> {
        self.caches.lock().unwrap_or_else(|poisoned| {
            af_diagnostics::warning("AF-AUDIO-001", "mutex_poisoned_recovered");
            poisoned.into_inner()
        })
    }

    pub async fn devices(&self) -> Result<Snapshot<Device>, Failure> {
        let generation = self.lock_caches().generation;
        let result = work(&self.slot, READ_TIMEOUT, |_| core::devices()).await;
        let mut caches = self.lock_caches();
        if caches.generation != generation {
            return result;
        }
        refresh(&mut caches.devices, result)
    }

    pub async fn sessions(&self) -> Result<Snapshot<ApplicationVolume>, Failure> {
        let generation = self.lock_caches().generation;
        let result = work(&self.slot, READ_TIMEOUT, |_| core::sessions()).await;
        let mut caches = self.lock_caches();
        if caches.generation != generation {
            return result;
        }
        refresh(&mut caches.sessions, result)
    }

    pub async fn applications(&self) -> Result<Snapshot<RoutableApplication>, Failure> {
        let generation = self.lock_caches().generation;
        let result = work(&self.slot, READ_TIMEOUT, |_| core::applications()).await;
        let mut caches = self.lock_caches();
        if caches.generation != generation {
            return result;
        }
        refresh(&mut caches.applications, result)
    }

    pub async fn spatial(&self, endpoint_id: String) -> Result<SpatialState, Failure> {
        work(&self.slot, READ_TIMEOUT, move |_| {
            core::spatial(&endpoint_id)
        })
        .await
    }

    pub async fn spectrum(
        &self,
        target: spectrum::Target,
        media_source: Option<String>,
        band_count: usize,
        ignore_endpoint_mute: bool,
    ) -> Result<spectrum::Snapshot, Failure> {
        // 上一个连接断开后，原生线程可能正在归还采集包和事件句柄。
        let permit = tokio::time::timeout(
            Duration::from_millis(120),
            Arc::clone(&self.slot).acquire_owned(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| Failure::Unavailable("Core Audio worker is busy".into()))?;
        let watcher = self.acquire_watcher();
        let notifications = watcher.ensure_started();
        run_with_permit(permit, Duration::from_millis(2_100), move |cancelled| {
            core::inspect_spectrum(
                &target,
                media_source.as_deref(),
                band_count,
                ignore_endpoint_mute,
                cancelled,
                Some(&notifications),
            )
        })
        .await
    }

    pub async fn bluetooth_devices(&self) -> Result<Vec<BluetoothDevice>, Failure> {
        let generation = {
            let caches = self.lock_caches();
            if let Some((cached_at, devices)) = &caches.bluetooth_devices
                && cached_at.elapsed() < BLUETOOTH_DEVICES_TTL
            {
                return Ok(devices.clone());
            }
            caches.generation
        };
        let result = work(&self.bluetooth_slot, BLUETOOTH_TIMEOUT, |cancelled| {
            bluetooth::devices(BLUETOOTH_CATALOG_TIMEOUT, || {
                !cancelled.load(Ordering::Acquire)
            })
        })
        .await;
        if let Ok(devices) = &result {
            let mut caches = self.lock_caches();
            if caches.generation == generation {
                caches.bluetooth_devices = Some((Instant::now(), devices.clone()));
            }
        }
        result
    }

    pub async fn bluetooth_battery(
        &self,
        id: String,
    ) -> Result<(BluetoothDevice, BatteryLevel), Failure> {
        let cache_key = id.to_ascii_lowercase();
        let generation = {
            let mut caches = self.lock_caches();
            caches
                .bluetooth_battery
                .retain(|_, (cached_at, _)| cached_at.elapsed() < BLUETOOTH_BATTERY_TTL);
            if let Some((cached_at, value)) = caches.bluetooth_battery.get(&cache_key)
                && cached_at.elapsed() < BLUETOOTH_BATTERY_TTL
            {
                return Ok(value.clone());
            }
            caches.generation
        };
        let result = work(&self.bluetooth_slot, BLUETOOTH_TIMEOUT, move |cancelled| {
            bluetooth::battery(
                &id,
                BLUETOOTH_CATALOG_TIMEOUT,
                BLUETOOTH_BATTERY_TIMEOUT,
                || !cancelled.load(Ordering::Acquire),
            )
        })
        .await;
        if let Ok(value) = &result {
            let mut caches = self.lock_caches();
            if caches.generation == generation {
                caches
                    .bluetooth_battery
                    .retain(|_, (cached_at, _)| cached_at.elapsed() < BLUETOOTH_BATTERY_TTL);
                if !caches.bluetooth_battery.contains_key(&cache_key)
                    && caches.bluetooth_battery.len() >= BLUETOOTH_BATTERY_CACHE_LIMIT
                    && let Some(oldest) = caches
                        .bluetooth_battery
                        .iter()
                        .min_by_key(|(_, (cached_at, _))| *cached_at)
                        .map(|(key, _)| key.clone())
                {
                    caches.bluetooth_battery.remove(&oldest);
                }
                caches
                    .bluetooth_battery
                    .insert(cache_key, (Instant::now(), value.clone()));
            }
        }
        result
    }

    pub async fn open_sound_settings(&self) -> Result<(), Failure> {
        work(&self.slot, Duration::from_secs(2), |cancelled| {
            core::open_sound_settings(|| !cancelled.load(Ordering::Acquire))
        })
        .await
    }

    pub async fn application_route(
        &self,
        id: String,
        direction: Direction,
        choice: Option<Choice>,
    ) -> Result<RouteResult, Failure> {
        work(&self.slot, READ_TIMEOUT, move |cancelled| {
            core::application_route(&id, direction, choice, || {
                !cancelled.load(Ordering::Acquire)
            })
        })
        .await
    }

    pub async fn apply_application(
        &self,
        application_id: String,
        change: Change,
    ) -> Result<ControlResult, Failure> {
        work(&self.slot, READ_TIMEOUT, move |cancelled| {
            core::apply_application(&application_id, change, || {
                !cancelled.load(Ordering::Acquire)
            })
        })
        .await
    }

    pub async fn set_default(
        &self,
        endpoint_id: String,
        direction: Direction,
        communications: bool,
    ) -> Result<DefaultResult, Failure> {
        work(&self.slot, READ_TIMEOUT, move |cancelled| {
            core::set_default(&endpoint_id, direction, communications, || {
                !cancelled.load(Ordering::Acquire)
            })
        })
        .await
    }
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

async fn work<T: Send + 'static>(
    slot: &Arc<Semaphore>,
    budget: Duration,
    operation: impl FnOnce(&AtomicBool) -> windows::core::Result<T> + Send + 'static,
) -> Result<T, Failure> {
    let wait_budget = WORK_QUEUE_WAIT.min(budget);
    let permit = tokio::time::timeout(wait_budget, Arc::clone(slot).acquire_owned())
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| Failure::Unavailable("Core Audio worker is busy".into()))?;
    run_with_permit(permit, budget, operation).await
}

async fn run_with_permit<T: Send + 'static>(
    permit: OwnedSemaphorePermit,
    budget: Duration,
    operation: impl FnOnce(&AtomicBool) -> windows::core::Result<T> + Send + 'static,
) -> Result<T, Failure> {
    let cancellation = CancelOnDrop(Arc::new(AtomicBool::new(false)));
    let cancelled = Arc::clone(&cancellation.0);
    let job = tokio::task::spawn_blocking(move || {
        // 原生调用超时后可能还在返回，工作槽留在原调用手里。
        let _permit = permit;
        operation(&cancelled)
    });
    tokio::time::timeout(budget, job)
        .await
        .map_err(|_| Failure::Unavailable("Core Audio operation timed out".into()))?
        .map_err(|error| Failure::Unavailable(format!("Core Audio worker failed: {error}").into()))?
        .map_err(|error| {
            Failure::Unavailable(format!("Core Audio operation failed: {error}").into())
        })
}

fn refresh<T: Clone>(
    cache: &mut Option<Snapshot<T>>,
    result: Result<Snapshot<T>, Failure>,
) -> Result<Snapshot<T>, Failure> {
    match result {
        Ok(snapshot) if snapshot.state == ReadState::Complete => {
            *cache = Some(snapshot.clone());
            Ok(snapshot)
        }
        Ok(snapshot) if !snapshot.items.is_empty() => {
            if cache.is_none() {
                *cache = Some(snapshot.clone());
            }
            Ok(snapshot)
        }
        result => {
            if let Some(mut stale) = cache.clone() {
                stale.state = ReadState::Stale;
                Ok(stale)
            } else {
                result
            }
        }
    }
}

#[cfg(test)]
mod tests;
