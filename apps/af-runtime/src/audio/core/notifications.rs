//! 监听 Core Audio 端点与属性变化通知：过滤采集启停自激属性，并对突发属性通知合并防抖。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use af_audio::notifications::{Coalescer, PropertyKey};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl,
};
use windows::core::{PCWSTR, Result};
use windows_core::implement;

use super::{Apartment, enumerator};

#[derive(Default)]
struct Inner {
    coalescer: Coalescer,
    stopped: bool,
}

pub(in crate::audio) struct Shared {
    epoch: AtomicU64,
    started_at: Instant,
    inner: Mutex<Inner>,
    wake: Condvar,
}

impl Shared {
    fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            started_at: Instant::now(),
            inner: Mutex::new(Inner::default()),
            wake: Condvar::new(),
        }
    }

    pub(in crate::audio) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn is_stopped(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .stopped
    }

    fn on_endpoint_event(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.stopped {
            return;
        }
        let published = guard.coalescer.invalidate(false);
        self.epoch.store(published.version, Ordering::Release);
        self.wake.notify_all();
    }

    fn on_property_event(&self, key: &PROPERTYKEY) {
        let key = PropertyKey {
            format_id: key.fmtid.to_u128(),
            property_id: key.pid,
        };
        let now_ms = self.now_ms();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.stopped {
            return;
        }
        if guard.coalescer.property_changed(key, now_ms).is_some() {
            self.wake.notify_all();
        }
    }

    fn request_stop(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.stopped = true;
        self.wake.notify_all();
    }

    fn pump(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if guard.stopped {
                return;
            }
            let now_ms = self.now_ms();
            if let Some(due) = guard.coalescer.take_due(now_ms) {
                self.epoch.store(due.version, Ordering::Release);
            }
            match guard.coalescer.next_deadline_ms() {
                Some(deadline_ms) => {
                    let wait_ms = deadline_ms.saturating_sub(self.now_ms()).max(1);
                    let (next_guard, _) = self
                        .wake
                        .wait_timeout(guard, Duration::from_millis(wait_ms))
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard = next_guard;
                }
                None => {
                    guard = self
                        .wake
                        .wait(guard)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            }
        }
    }
}

#[implement(IMMNotificationClient)]
struct NotificationSink {
    shared: Arc<Shared>,
}

impl IMMNotificationClient_Impl for NotificationSink_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        self.shared.on_endpoint_event();
        Ok(())
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        self.shared.on_endpoint_event();
        Ok(())
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        self.shared.on_endpoint_event();
        Ok(())
    }

    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
        self.shared.on_endpoint_event();
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, key: &PROPERTYKEY) -> Result<()> {
        // 环回采集启停会对所有端点发出 {c4f6b0fa-...},3；过滤生命周期键并在 200 ms 窗口内合并其余属性突发。
        self.shared.on_property_event(key);
        Ok(())
    }
}

struct Registration {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: 枚举器与通知客户端在同一 MTA 线程注册，退出前配对注销。
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}

fn run_watcher(shared: Arc<Shared>) {
    let Ok(apartment) = Apartment::enter() else {
        return;
    };
    if shared.is_stopped() {
        return;
    }
    let Ok(enumerator) = enumerator(&apartment) else {
        return;
    };
    if shared.is_stopped() {
        return;
    }
    let client: IMMNotificationClient = NotificationSink {
        shared: Arc::clone(&shared),
    }
    .into();
    // SAFETY: 枚举器与通知客户端在当前 MTA 有效，由 Registration 守卫保证配对注销。
    if unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.is_err() {
        return;
    }
    let _registration = Registration { enumerator, client };
    shared.pump();
}

struct Watcher {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    fn start() -> Self {
        let shared = Arc::new(Shared::new());
        let worker = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("af-audio-notify".into())
            .spawn(move || run_watcher(worker))
            .ok();
        Self { shared, thread }
    }

    fn stop(&mut self) {
        self.shared.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 由音频服务持有的通知监听槽；按需启动、支持跨调用保留合并状态并保证释放幂等。
#[derive(Default)]
pub(in crate::audio) struct WatcherSlot {
    watcher: Mutex<Option<Watcher>>,
}

impl WatcherSlot {
    pub(in crate::audio) fn ensure_started(&self) -> Arc<Shared> {
        let mut guard = self
            .watcher
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let watcher = guard.get_or_insert_with(Watcher::start);
        Arc::clone(&watcher.shared)
    }

    pub(in crate::audio) fn request_stop(&self) {
        let guard = self
            .watcher
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(watcher) = guard.as_ref() {
            watcher.shared.request_stop();
        }
    }

    pub(in crate::audio) fn stop(&self) {
        let watcher = self
            .watcher
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(mut watcher) = watcher {
            watcher.stop();
        }
    }
}

impl Drop for WatcherSlot {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use af_audio::notifications::{
        CAPTURE_STATE_FORMAT_ID, CAPTURE_STATE_PROPERTY_ID, PROPERTY_COALESCE_WINDOW_MS,
    };
    use windows::core::GUID;

    use super::*;

    #[test]
    fn capture_lifecycle_property_key_is_filtered_and_never_bumps_epoch() {
        let shared = Shared::new();
        let capture_key = PROPERTYKEY {
            fmtid: GUID::from_u128(CAPTURE_STATE_FORMAT_ID),
            pid: CAPTURE_STATE_PROPERTY_ID,
        };
        shared.on_property_event(&capture_key);
        let guard = shared.inner.lock().unwrap();
        assert_eq!(guard.coalescer.raw_version(), 0);
        assert_eq!(guard.coalescer.next_deadline_ms(), None);
        drop(guard);
        assert_eq!(shared.epoch(), 0);
    }

    #[test]
    fn property_burst_coalesces_and_endpoint_event_publishes_immediately() {
        let shared = Shared::new();
        let other_key = PROPERTYKEY {
            fmtid: GUID::from_u128(0x11111111_2222_3333_4444_555555555555),
            pid: 7,
        };
        shared.on_property_event(&other_key);
        shared.on_property_event(&other_key);
        {
            let mut guard = shared.inner.lock().unwrap();
            assert_eq!(guard.coalescer.raw_version(), 2);
            assert_eq!(shared.epoch(), 0);
            let due = guard
                .coalescer
                .next_deadline_ms()
                .expect("property notification must schedule coalesce window");
            let published = guard
                .coalescer
                .take_due(due + PROPERTY_COALESCE_WINDOW_MS)
                .expect("coalesced property notification should publish after window");
            shared.epoch.store(published.version, Ordering::Release);
        }
        assert_eq!(shared.epoch(), 2);

        shared.on_endpoint_event();
        assert_eq!(shared.epoch(), 3);
    }

    #[test]
    fn watcher_slot_start_and_stop_are_idempotent() {
        let slot = WatcherSlot::default();
        let shared = slot.ensure_started();
        let _ = shared.epoch();
        slot.request_stop();
        slot.stop();
        slot.stop();
    }
}
