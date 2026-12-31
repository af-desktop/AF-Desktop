//! 引用计数租约驱动的常驻流式频谱采集，按目标维护多条独立 WASAPI 环回线程。

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use af_contract::spectrum::{Snapshot, Target};

use super::core::{StreamConfig, notifications::WatcherSlot, stream_spectrum};

pub(crate) const MAX_FRESH_AGE: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Eq, PartialEq)]
struct StreamKey {
    target: Target,
    media_source: Option<String>,
    band_count: usize,
    fps: u8,
    ignore_endpoint_mute: bool,
}

impl From<&StreamConfig> for StreamKey {
    fn from(config: &StreamConfig) -> Self {
        Self {
            target: config.target.clone(),
            media_source: config.media_source.clone(),
            band_count: config.band_count,
            fps: config.fps,
            ignore_endpoint_mute: config.ignore_endpoint_mute,
        }
    }
}

struct CachedFrame {
    key: StreamKey,
    sampled_at: Instant,
    snapshot: Snapshot,
}

#[derive(Default)]
struct SharedState {
    active_generations: Vec<(Target, u64)>,
    latest: Vec<(Target, CachedFrame)>,
}

impl SharedState {
    fn is_current(&self, target: &Target, generation: u64) -> bool {
        self.active_generations
            .iter()
            .any(|(active_target, active_gen)| active_target == target && *active_gen == generation)
    }

    fn set_generation(&mut self, target: Target, generation: u64) {
        if let Some((_, existing)) = self
            .active_generations
            .iter_mut()
            .find(|(active_target, _)| *active_target == target)
        {
            *existing = generation;
        } else {
            self.active_generations.push((target, generation));
        }
    }

    fn remove_generation(&mut self, target: &Target, generation: u64) {
        self.active_generations
            .retain(|(active_target, active_gen)| {
                !(active_target == target && *active_gen == generation)
            });
    }

    fn set_latest(&mut self, target: Target, frame: CachedFrame) {
        if let Some((_, existing)) = self
            .latest
            .iter_mut()
            .find(|(cached_target, _)| *cached_target == target)
        {
            *existing = frame;
        } else {
            self.latest.push((target, frame));
        }
    }
}

struct RunningStream {
    generation: u64,
    key: StreamKey,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl RunningStream {
    fn signal_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    fn detach(&mut self) -> Option<JoinHandle<()>> {
        self.signal_stop();
        self.handle.take()
    }

    fn is_alive(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }
}

impl Drop for RunningStream {
    fn drop(&mut self) {
        self.signal_stop();
    }
}

pub(crate) struct SpectrumStream {
    running: Vec<RunningStream>,
    next_generation: u64,
    shared: Arc<Mutex<SharedState>>,
}

impl SpectrumStream {
    pub fn new() -> Self {
        Self {
            running: Vec::new(),
            next_generation: 0,
            shared: Arc::new(Mutex::new(SharedState::default())),
        }
    }

    /// 按聚合需求启停或重建多目标常驻环回流；仅发停止信号并交出待回收句柄，严禁持锁 `join()`。
    pub(in crate::audio) fn reconcile(
        &mut self,
        desired: Vec<StreamConfig>,
        watcher: &Arc<WatcherSlot>,
        publish: Arc<dyn Fn(Target, Snapshot) + Send + Sync + 'static>,
    ) -> Vec<JoinHandle<()>> {
        let mut deduped: Vec<StreamConfig> = Vec::with_capacity(desired.len());
        for config in desired {
            if let Some(existing) = deduped.iter_mut().find(|item| item.target == config.target) {
                *existing = config;
            } else {
                deduped.push(config);
            }
        }
        if deduped.is_empty() {
            return self.stop();
        }

        let mut retired = Vec::new();
        let mut next_running = Vec::with_capacity(deduped.len());
        for mut running in std::mem::take(&mut self.running) {
            let keep = deduped
                .iter()
                .find(|config| config.target == running.key.target)
                .is_some_and(|config| running.key == StreamKey::from(config) && running.is_alive());
            if keep {
                next_running.push(running);
            } else if let Some(handle) = running.detach() {
                retired.push(handle);
            }
        }

        {
            let mut guard = self
                .shared
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.active_generations.retain(|(target, generation)| {
                next_running.iter().any(|running| {
                    running.key.target == *target && running.generation == *generation
                })
            });
            guard.latest.retain(|(target, _)| {
                next_running
                    .iter()
                    .any(|running| running.key.target == *target)
            });
        }

        for config in deduped {
            if next_running
                .iter()
                .any(|running| running.key.target == config.target)
            {
                continue;
            }
            self.next_generation = self.next_generation.wrapping_add(1).max(1);
            let generation = self.next_generation;
            let next_key = StreamKey::from(&config);
            let stop = Arc::new(AtomicBool::new(false));
            {
                let mut guard = self
                    .shared
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.set_generation(next_key.target.clone(), generation);
            }
            let thread_stop = Arc::clone(&stop);
            let shared = Arc::clone(&self.shared);
            let thread_key = next_key.clone();
            let thread_publish = Arc::clone(&publish);
            let notifications = watcher.ensure_started();
            let handle = std::thread::Builder::new()
                .name("af-spectrum-stream".into())
                .spawn(move || {
                    let result =
                        stream_spectrum(&config, &thread_stop, Some(&notifications), |snapshot| {
                            if thread_stop.load(Ordering::Acquire) {
                                return;
                            }
                            let published = snapshot.clone();
                            let accepted = {
                                let mut guard = shared
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                if !thread_stop.load(Ordering::Acquire)
                                    && guard.is_current(&thread_key.target, generation)
                                {
                                    guard.set_latest(
                                        thread_key.target.clone(),
                                        CachedFrame {
                                            key: thread_key.clone(),
                                            sampled_at: Instant::now(),
                                            snapshot,
                                        },
                                    );
                                    true
                                } else {
                                    false
                                }
                            };
                            if accepted && !thread_stop.load(Ordering::Acquire) {
                                thread_publish(thread_key.target.clone(), published);
                            }
                        });
                    if let Err(error) = result
                        && !thread_stop.load(Ordering::Acquire)
                    {
                        tracing::warn!(
                            event = "AF-AUDIO-104",
                            result = "spectrum_stream_stopped",
                            error = %error
                        );
                    }
                });
            match handle {
                Ok(handle) => {
                    next_running.push(RunningStream {
                        generation,
                        key: next_key,
                        stop,
                        handle: Some(handle),
                    });
                }
                Err(error) => {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.remove_generation(&next_key.target, generation);
                    tracing::warn!(
                        event = "AF-AUDIO-104",
                        result = "spectrum_stream_spawn_failed",
                        error = %error
                    );
                }
            }
        }

        self.running = next_running;
        retired
    }

    /// 信号停止所有常驻流并清空缓存，返回待异步回收的线程句柄。
    pub fn stop(&mut self) -> Vec<JoinHandle<()>> {
        let mut retired = Vec::with_capacity(self.running.len());
        for mut running in std::mem::take(&mut self.running) {
            if let Some(handle) = running.detach() {
                retired.push(handle);
            }
        }
        let mut guard = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.active_generations.clear();
        guard.latest.clear();
        retired
    }

    /// 清空所有目标的最近一帧缓存（用于媒体源切换防返回陈旧帧）。
    pub fn clear_latest(&self) {
        let mut guard = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.latest.clear();
    }

    pub fn has_running(&self) -> bool {
        self.running.iter().any(RunningStream::is_alive)
    }

    /// 若常驻流正在采集目标且帧足够新鲜，直接返回（必要时重采样频段数）以绕过 450ms 单次探针。
    pub fn fresh_snapshot(
        &self,
        target: &Target,
        media_source: Option<&str>,
        is_playing: bool,
        band_count: usize,
    ) -> Option<Snapshot> {
        let needs_media = matches!(target, Target::FollowMedia | Target::MediaApplication);
        if needs_media && !is_playing {
            return None;
        }
        let guard = self.shared.lock().ok()?;
        let (_, frame) = guard
            .latest
            .iter()
            .find(|(cached_target, _)| cached_target == target)?;
        if frame.sampled_at.elapsed() > MAX_FRESH_AGE || frame.key.target != *target {
            return None;
        }
        if needs_media && frame.key.media_source.as_deref() != media_source {
            return None;
        }
        let mut snapshot = frame.snapshot.clone();
        if snapshot.levels.len() != band_count {
            snapshot.levels = resample_bands(&snapshot.levels, band_count);
        }
        Some(snapshot)
    }
}

impl Drop for SpectrumStream {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// 将频段数组线性聚合或插值到目标柱数。
pub(crate) fn resample_bands(raw: &[f32], bands: usize) -> Vec<f32> {
    if bands == 0 {
        return Vec::new();
    }
    if raw.is_empty() {
        return vec![0.0; bands];
    }
    if raw.len() == bands {
        return raw.iter().copied().map(clamp_level).collect();
    }
    (0..bands)
        .map(|idx| {
            let start = idx * raw.len() / bands;
            let end = ((idx + 1) * raw.len() / bands)
                .max(start + 1)
                .min(raw.len());
            let slice = &raw[start..end];
            let sum: f32 = slice.iter().copied().map(clamp_level).sum();
            sum / slice.len() as f32
        })
        .collect()
}

fn clamp_level(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use af_contract::spectrum::Scope;

    use super::*;

    #[test]
    fn resamples_and_clamps_non_finite_spectrum_levels() {
        assert_eq!(
            resample_bands(&[f32::NAN, 1.8, -0.5, 0.5], 2),
            vec![0.5, 0.25]
        );
        assert_eq!(resample_bands(&[], 3), vec![0.0, 0.0, 0.0]);
        assert_eq!(resample_bands(&[0.2, 0.4], 0), Vec::<f32>::new());
        assert_eq!(resample_bands(&[0.2, 0.4], 2), vec![0.2, 0.4]);
    }

    fn sample_snapshot(levels: Vec<f32>) -> Snapshot {
        Snapshot {
            scope: Scope::Endpoint,
            endpoint_id: Some("ep".into()),
            sample_rate_hz: 48_000,
            captured_frames: 2048,
            muted: Some(false),
            levels,
        }
    }

    #[test]
    fn fresh_snapshot_checks_target_age_media_source_playing_and_resamples_bands() {
        let mut stream = SpectrumStream::new();
        let follow_key = StreamKey {
            target: Target::FollowMedia,
            media_source: Some("cloudmusic".into()),
            band_count: 4,
            fps: 24,
            ignore_endpoint_mute: false,
        };
        let system_key = StreamKey {
            target: Target::SystemDefault,
            media_source: None,
            band_count: 4,
            fps: 24,
            ignore_endpoint_mute: false,
        };
        {
            let mut guard = stream.shared.lock().unwrap();
            guard.set_latest(
                Target::FollowMedia,
                CachedFrame {
                    key: follow_key,
                    sampled_at: Instant::now(),
                    snapshot: sample_snapshot(vec![0.2, 0.4, 0.6, 0.8]),
                },
            );
            guard.set_latest(
                Target::SystemDefault,
                CachedFrame {
                    key: system_key,
                    sampled_at: Instant::now(),
                    snapshot: sample_snapshot(vec![0.1, 0.3, 0.5, 0.7]),
                },
            );
        }

        // FollowMedia 校验 playing 与 media_source。
        assert!(
            stream
                .fresh_snapshot(&Target::FollowMedia, Some("cloudmusic"), false, 2)
                .is_none()
        );
        assert!(
            stream
                .fresh_snapshot(&Target::FollowMedia, Some("spotify"), true, 2)
                .is_none()
        );
        assert!(
            stream
                .fresh_snapshot(&Target::FollowMedia, None, true, 2)
                .is_none()
        );
        let snap = stream
            .fresh_snapshot(&Target::FollowMedia, Some("cloudmusic"), true, 2)
            .unwrap();
        assert_eq!(snap.levels.len(), 2);
        assert!((snap.levels[0] - 0.3).abs() < 1e-5);
        assert!((snap.levels[1] - 0.7).abs() < 1e-5);

        // SystemDefault 不受媒体暂停态与 media_source 限制。
        let sys = stream
            .fresh_snapshot(&Target::SystemDefault, None, false, 2)
            .unwrap();
        assert!((sys.levels[0] - 0.2).abs() < 1e-5);
        assert!((sys.levels[1] - 0.6).abs() < 1e-5);

        // MediaApplication 同样受 playing 与 media_source 校验保护。
        {
            let mut guard = stream.shared.lock().unwrap();
            guard.set_latest(
                Target::MediaApplication,
                CachedFrame {
                    key: StreamKey {
                        target: Target::MediaApplication,
                        media_source: Some("cloudmusic".into()),
                        band_count: 4,
                        fps: 24,
                        ignore_endpoint_mute: false,
                    },
                    sampled_at: Instant::now(),
                    snapshot: sample_snapshot(vec![0.4, 0.6, 0.8, 1.0]),
                },
            );
        }
        assert!(
            stream
                .fresh_snapshot(&Target::MediaApplication, Some("cloudmusic"), false, 4)
                .is_none()
        );
        assert!(
            stream
                .fresh_snapshot(&Target::MediaApplication, Some("spotify"), true, 4)
                .is_none()
        );
        assert!(
            stream
                .fresh_snapshot(&Target::MediaApplication, Some("cloudmusic"), true, 4)
                .is_some()
        );

        // 过期帧不可命中。
        stream.shared.lock().unwrap().latest[0].1.sampled_at =
            Instant::now() - MAX_FRESH_AGE - Duration::from_millis(10);
        assert!(
            stream
                .fresh_snapshot(&Target::FollowMedia, Some("cloudmusic"), true, 2)
                .is_none()
        );

        // clear_latest 立即清空所有目标缓存。
        stream.clear_latest();
        assert!(
            stream
                .fresh_snapshot(&Target::SystemDefault, None, false, 2)
                .is_none()
        );

        // stop 清空缓存且不阻塞。
        assert!(stream.stop().is_empty());
        assert!(stream.shared.lock().unwrap().latest.is_empty());
    }
}
