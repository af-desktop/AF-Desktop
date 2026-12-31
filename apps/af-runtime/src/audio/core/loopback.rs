//! 单次请求拥有 WASAPI 环回流与分析缓冲区。

mod format;
mod media;
mod process;

use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use af_audio::routing::Role;
use af_audio::spectrum::reconcile::{
    CaptureDeviceMode, CaptureSource, EndpointWatchdog, MixProbe, WatchdogAction, WaveFormatInfo,
    core_formats_match, create_format_signature, same_endpoint, should_restart_for_resolution,
};
use af_audio::spectrum::{Analyzer, fft_size};
use windows::Win32::Foundation::{
    E_POINTER, E_UNEXPECTED, ERROR_CANCELLED, ERROR_NOT_FOUND, ERROR_TIMEOUT, HANDLE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_RESOURCES_INVALIDATED, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, IAudioCaptureClient, IAudioClient, IMMDevice,
    IMMDeviceEnumerator, PROCESS_LOOPBACK_MODE, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, WAVEFORMATEX, eMultimedia, eRender,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{
    CreateEventW, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
use windows::core::{Error, HRESULT, HSTRING, PCWSTR, Result};

use af_contract::spectrum::{Scope, Snapshot, Target};

use super::{
    Apartment, default_id, defaults, endpoint_id, endpoint_name, endpoints, enumerator,
    notifications,
};
use crate::media::independent::ProcessIdentity;
use crate::process_info;
use format::{Format, MixFormat};

const SAMPLE_WINDOW: Duration = Duration::from_millis(450);
const NATIVE_BUDGET: Duration = Duration::from_millis(1_750);
const ENDPOINT_CHECK_INTERVAL: Duration = Duration::from_millis(100);
const ENDPOINT_RECONCILE_INTERVAL: Duration = Duration::from_millis(2_500);
const MEDIA_PROCESS_RECONCILE_INTERVAL: Duration = Duration::from_millis(1_500);
const WAIT_MS: u32 = 20;
const STREAM_RETRY_DELAY: Duration = Duration::from_millis(50);
const STREAM_RETRY_STEPS_MS: [u64; 5] = [50, 100, 200, 500, 1_000];
const STREAM_RETRY_MAX_DELAY: Duration = Duration::from_millis(1_000);
const STREAM_WARN_INTERVAL: Duration = Duration::from_secs(5);

fn next_retry_delay(current: Duration) -> Duration {
    let current_ms = current.as_millis() as u64;
    STREAM_RETRY_STEPS_MS
        .iter()
        .copied()
        .find(|&step| step > current_ms)
        .map_or(STREAM_RETRY_MAX_DELAY, Duration::from_millis)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StreamConfig {
    pub target: Target,
    pub media_source: Option<String>,
    pub band_count: usize,
    pub fps: u8,
    pub ignore_endpoint_mute: bool,
}

fn is_remote_session() -> bool {
    // SAFETY: GetSystemMetrics 是线程安全的只读 Win32 系统指标查询。
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

fn is_remote_audio_endpoint_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "remote audio"
        || lower.contains("remote audio")
        || lower.contains("remoteaudio")
        || lower.contains("audio distant")
        || lower.contains("audio remoto")
        || trimmed.contains("远程音频")
        || trimmed.contains("遠端音訊")
        || trimmed.contains("リモート オーディオ")
        || trimmed.contains("원격 오디오")
}

/// 确认当前是否处于「远程会话且无本地音频输出」：
/// - 非远程会话恒返回 `false`；
/// - 只要存在任意非 Remote Audio（含名称不可读）的活动渲染端点，即视为有本地输出，返回 `false`；
/// - 仅在无任何活动渲染端点，或全部活动渲染端点均为 Remote Audio 且当前目标也为 Remote Audio 时返回 `true`。
fn is_remote_without_local_output(
    remote_session: bool,
    active_render_names: &[Option<&str>],
    resolved_endpoint_name: Option<&str>,
) -> bool {
    if !remote_session {
        return false;
    }
    let has_local_output = active_render_names
        .iter()
        .any(|name| !name.is_some_and(is_remote_audio_endpoint_name));
    if has_local_output {
        return false;
    }
    match resolved_endpoint_name {
        None => active_render_names.is_empty(),
        Some(name) => is_remote_audio_endpoint_name(name),
    }
}

fn detect_remote_without_local_output(
    enumerator: &IMMDeviceEnumerator,
    resolved: Option<&IMMDevice>,
) -> bool {
    if !is_remote_session() {
        return false;
    }
    let Ok((devices, count)) = endpoints(enumerator, eRender) else {
        // 枚举失败时保守视为存在本地输出，避免误绕过物理静音键。
        return false;
    };
    let mut names = Vec::with_capacity(count as usize);
    for index in 0..count {
        // SAFETY: 枚举集合属于当前 MTA，索引严格小于 count。
        let Ok(device) = (unsafe { devices.Item(index) }) else {
            return false;
        };
        names.push(endpoint_name(&device));
    }
    let resolved_name = resolved.and_then(endpoint_name);
    let name_refs: Vec<Option<&str>> = names.iter().map(Option::as_deref).collect();
    is_remote_without_local_output(true, &name_refs, resolved_name.as_deref())
}

fn should_bypass_endpoint_mute(
    ignore_endpoint_mute: bool,
    remote_without_local_output: bool,
) -> bool {
    ignore_endpoint_mute || remote_without_local_output
}

fn should_capture_samples(
    muted: Option<bool>,
    ignore_endpoint_mute: bool,
    remote_without_local_output: bool,
) -> bool {
    should_bypass_endpoint_mute(ignore_endpoint_mute, remote_without_local_output)
        || muted != Some(true)
}

fn should_fallback_remote_muted_endpoint(
    target: &Target,
    endpoint_muted: bool,
    ignore_endpoint_mute: bool,
    remote_without_local_output: bool,
) -> bool {
    matches!(target, Target::FollowMedia)
        && endpoint_muted
        && !ignore_endpoint_mute
        && remote_without_local_output
}

fn should_fallback_remote_missing_endpoint(
    target: &Target,
    remote_without_local_output: bool,
) -> bool {
    matches!(target, Target::FollowMedia) && remote_without_local_output
}

fn should_exit_all_applications_fallback(
    keep_fallback: bool,
    has_media_source: bool,
    media_process_resolved: bool,
) -> bool {
    !keep_fallback || (has_media_source && media_process_resolved)
}

fn device_is_muted(device: &IMMDevice) -> bool {
    // SAFETY: 设备属于当前 MTA，仅做只读静音状态查询。
    let Ok(volume) = (unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }) else {
        return false;
    };
    // SAFETY: 音量接口仍在创建它的 MTA 中。
    unsafe { volume.GetMute() }.is_ok_and(|value| value.as_bool())
}

fn should_keep_remote_fallback(
    enumerator: &IMMDeviceEnumerator,
    target: &Target,
    media_source: Option<&str>,
    endpoint: Option<&str>,
    ignore_endpoint_mute: bool,
    request: &Request<'_>,
) -> bool {
    if !is_remote_session() {
        return false;
    }
    let followed = media_source
        .map(|source| media::endpoint(enumerator, source, None, request))
        .transpose()
        .ok()
        .flatten()
        .flatten();
    let resolved_target = followed.as_deref().or(endpoint);
    match resolve(enumerator, resolved_target) {
        Ok(device) => should_fallback_remote_muted_endpoint(
            target,
            device_is_muted(&device),
            ignore_endpoint_mute,
            detect_remote_without_local_output(enumerator, Some(&device)),
        ),
        Err(error) if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) => {
            should_fallback_remote_missing_endpoint(
                target,
                detect_remote_without_local_output(enumerator, None),
            )
        }
        Err(_) => false,
    }
}

fn has_resolvable_media_process(
    enumerator: &IMMDeviceEnumerator,
    source: &str,
    request: &Request<'_>,
) -> Result<bool> {
    let Some(target) = media::process(enumerator, source, None, request)? else {
        return Ok(false);
    };
    let Ok(handle) = process_info::open(target.pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
        return Ok(false);
    };
    let handle = handle.as_handle();
    let same_process = process_info::created_at_100ns(handle).ok() == Some(target.created_at_100ns);
    Ok(same_process && process_info::is_active(handle))
}

impl StreamConfig {
    pub(in crate::audio) fn frame_interval(&self) -> Duration {
        let fps = u64::from(self.fps.clamp(5, 30));
        Duration::from_millis((1_000 / fps).max(33))
    }
}

/// 常驻流式 WASAPI 环回采集：由 `stop` 标志控制生命周期，按 `config.fps` 持续推送快照。
pub(in crate::audio) fn stream_spectrum(
    config: &StreamConfig,
    stop: &AtomicBool,
    notifications: Option<&Arc<notifications::Shared>>,
    mut emit: impl FnMut(Snapshot),
) -> Result<()> {
    let apartment = Apartment::enter()?;
    let enumerator = enumerator(&apartment)?;
    let frame_interval = config.frame_interval();
    let media_source = config.media_source.as_deref();
    let mut recovering = false;
    let mut retry_delay = STREAM_RETRY_DELAY;
    let mut seen_epoch = notifications.map_or(0, |shared| shared.epoch());
    let mut last_resolve_warn: Option<Instant> = None;
    let mut last_remote_fallback_info: Option<Instant> = None;

    while !stop.load(Ordering::Acquire) {
        let epoch = notifications.map_or(0, |shared| shared.epoch());
        if epoch != seen_epoch {
            seen_epoch = epoch;
            retry_delay = STREAM_RETRY_DELAY;
        }
        let far_deadline = Instant::now() + Duration::from_secs(365 * 24 * 60 * 60);
        let request = Request {
            band_count: config.band_count,
            cancelled: stop,
            deadline: far_deadline,
            notifications,
            ignore_endpoint_mute: config.ignore_endpoint_mute,
            remote_muted_fallback: matches!(config.target, Target::FollowMedia)
                && !config.ignore_endpoint_mute,
        };
        let mut emitted = false;
        let mut emit_tracked = |snapshot: Snapshot| {
            emitted = true;
            emit(snapshot);
        };
        let step = match &config.target {
            Target::AllApplications => request.stream_process(
                std::process::id(),
                PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                Scope::AllApplications,
                frame_interval,
                || Ok(true),
                &mut emit_tracked,
            ),
            Target::MediaApplication => {
                let Some(source) = media_source else {
                    let delay = retry_delay;
                    retry_delay = next_retry_delay(retry_delay);
                    sleep_interruptible(stop, delay);
                    continue;
                };
                request.stream_media_application(
                    &enumerator,
                    source,
                    frame_interval,
                    || true,
                    &mut emit_tracked,
                )
            }
            Target::SystemDefault | Target::FollowMedia | Target::Endpoint { .. } => {
                let (endpoint, device_mode) = match &config.target {
                    Target::SystemDefault => (None, CaptureDeviceMode::SystemDefault),
                    Target::FollowMedia => (None, CaptureDeviceMode::FollowMediaSource),
                    Target::Endpoint { endpoint_id, .. } => (
                        Some(endpoint_id.as_str()),
                        CaptureDeviceMode::SpecificDevice,
                    ),
                    Target::AllApplications | Target::MediaApplication => unreachable!(),
                };
                let followed = media_source
                    .map(|source| media::endpoint(&enumerator, source, None, &request))
                    .transpose()
                    .ok()
                    .flatten()
                    .flatten();
                let initial_target = followed.as_deref().or(endpoint);
                match resolve(&enumerator, initial_target) {
                    Ok(device) => {
                        let remote_without_local_output =
                            detect_remote_without_local_output(&enumerator, Some(&device));
                        if should_fallback_remote_muted_endpoint(
                            &config.target,
                            device_is_muted(&device),
                            config.ignore_endpoint_mute,
                            remote_without_local_output,
                        ) {
                            drop(device);
                            request.stream_remote_fallback(
                                &enumerator,
                                &config.target,
                                media_source,
                                endpoint,
                                frame_interval,
                                &mut last_remote_fallback_info,
                                &mut emit_tracked,
                            )
                        } else {
                            request.stream_endpoint(
                                &enumerator,
                                device,
                                device_mode,
                                media_source,
                                remote_without_local_output,
                                frame_interval,
                                &mut emit_tracked,
                            )
                        }
                    }
                    Err(error)
                        if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0)
                            && should_fallback_remote_missing_endpoint(
                                &config.target,
                                detect_remote_without_local_output(&enumerator, None),
                            ) =>
                    {
                        request.stream_remote_fallback(
                            &enumerator,
                            &config.target,
                            media_source,
                            endpoint,
                            frame_interval,
                            &mut last_remote_fallback_info,
                            &mut emit_tracked,
                        )
                    }
                    Err(error) if recovering || media_source.is_some() || retryable(&error) => {
                        Ok(())
                    }
                    Err(error) => {
                        let now = Instant::now();
                        if last_resolve_warn
                            .is_none_or(|last| now.duration_since(last) >= STREAM_WARN_INTERVAL)
                        {
                            last_resolve_warn = Some(now);
                            tracing::warn!(
                                event = "AF-AUDIO-104",
                                result = "spectrum_resolve_retry",
                                error = %error
                            );
                        }
                        let epoch = notifications.map_or(0, |shared| shared.epoch());
                        if epoch != seen_epoch {
                            seen_epoch = epoch;
                            retry_delay = STREAM_RETRY_DELAY;
                        }
                        let delay = retry_delay;
                        retry_delay = next_retry_delay(retry_delay);
                        sleep_interruptible(stop, delay);
                        continue;
                    }
                }
            }
        };
        if stop.load(Ordering::Acquire) {
            break;
        }
        let epoch = notifications.map_or(0, |shared| shared.epoch());
        if emitted || epoch != seen_epoch {
            seen_epoch = epoch;
            retry_delay = STREAM_RETRY_DELAY;
        }
        match step {
            Err(error) if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => break,
            Ok(()) | Err(_) => {
                recovering = true;
                let delay = retry_delay;
                retry_delay = next_retry_delay(retry_delay);
                sleep_interruptible(stop, delay);
            }
        }
    }
    Ok(())
}

fn sleep_interruptible(stop: &AtomicBool, duration: Duration) {
    let deadline = Instant::now() + duration;
    while !stop.load(Ordering::Acquire) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

pub(in crate::audio) fn inspect_spectrum(
    target: &Target,
    media_source: Option<&str>,
    band_count: usize,
    ignore_endpoint_mute: bool,
    cancelled: &AtomicBool,
    notifications: Option<&Arc<notifications::Shared>>,
) -> Result<Snapshot> {
    let deadline = Instant::now() + NATIVE_BUDGET;
    let request = Request {
        band_count,
        cancelled,
        deadline,
        notifications,
        ignore_endpoint_mute,
        remote_muted_fallback: false,
    };
    request.check()?;
    let apartment = Apartment::enter()?;
    let endpoint = match target {
        Target::SystemDefault | Target::FollowMedia => None,
        Target::Endpoint { endpoint_id, .. } => Some(endpoint_id.as_str()),
        Target::AllApplications => {
            return request.sample_process(
                std::process::id(),
                PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                Scope::AllApplications,
                || Ok(true),
            );
        }
        Target::MediaApplication => {
            let source =
                media_source.ok_or_else(|| media_unavailable("No current media source"))?;
            return request.media_application(&enumerator(&apartment)?, source);
        }
    };
    let device_mode = match target {
        Target::SystemDefault => CaptureDeviceMode::SystemDefault,
        Target::FollowMedia => CaptureDeviceMode::FollowMediaSource,
        Target::Endpoint { .. } => CaptureDeviceMode::SpecificDevice,
        Target::AllApplications | Target::MediaApplication => unreachable!(),
    };
    let enumerator = enumerator(&apartment)?;
    let mut recovering = false;
    loop {
        request.check()?;
        let followed = media_source
            .map(|source| media::endpoint(&enumerator, source, None, &request))
            .transpose()?
            .flatten();
        let initial_target = followed.as_deref().or(endpoint);
        let result = match resolve(&enumerator, initial_target) {
            Ok(device) => {
                let remote_without_local_output =
                    detect_remote_without_local_output(&enumerator, Some(&device));
                if should_fallback_remote_muted_endpoint(
                    target,
                    device_is_muted(&device),
                    ignore_endpoint_mute,
                    remote_without_local_output,
                ) {
                    drop(device);
                    return request.sample_remote_fallback(&enumerator, media_source);
                }
                request.sample_endpoint(
                    &enumerator,
                    device,
                    device_mode,
                    media_source,
                    remote_without_local_output,
                )
            }
            Err(error)
                if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0)
                    && should_fallback_remote_missing_endpoint(
                        target,
                        detect_remote_without_local_output(&enumerator, None),
                    ) =>
            {
                return request.sample_remote_fallback(&enumerator, media_source);
            }
            Err(error) if (recovering || media_source.is_some()) && retryable(&error) => {
                std::thread::sleep(Duration::from_millis(u64::from(WAIT_MS)));
                continue;
            }
            Err(error) => return Err(error),
        };
        match result {
            Ok(Some(snapshot)) => return Ok(snapshot),
            Ok(None) => {
                recovering = true;
                std::thread::sleep(Duration::from_millis(u64::from(WAIT_MS)));
            }
            Err(error) if retryable(&error) => {
                recovering = true;
                std::thread::sleep(Duration::from_millis(u64::from(WAIT_MS)));
            }
            Err(error) => return Err(error),
        }
    }
}

fn resolve(enumerator: &IMMDeviceEnumerator, endpoint: Option<&str>) -> Result<IMMDevice> {
    // SAFETY: 枚举器属于当前 MTA，指定端点 ID 已通过管道校验。
    let device = unsafe {
        match endpoint {
            Some(id) => enumerator.GetDevice(&HSTRING::from(id))?,
            None => enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?,
        }
    };
    if !defaults::active(&device, eRender) {
        return Err(HRESULT::from_win32(ERROR_NOT_FOUND.0).into());
    }
    Ok(device)
}

fn retryable(error: &Error) -> bool {
    matches!(
        error.code(),
        AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED
    ) || error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0)
}

fn media_unavailable(message: &str) -> Error {
    Error::new(HRESULT::from_win32(ERROR_NOT_FOUND.0), message)
}

fn should_rebind_media_process(
    current: ProcessIdentity,
    resolved: Option<ProcessIdentity>,
) -> bool {
    resolved != Some(current)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MixReadError {
    Disconnected,
    TransientUnavailable,
}

fn classify_mix_error(code: HRESULT) -> MixReadError {
    if code == AUDCLNT_E_DEVICE_INVALIDATED || code == HRESULT::from_win32(ERROR_NOT_FOUND.0) {
        MixReadError::Disconnected
    } else {
        // 独占占用（AUDCLNT_E_DEVICE_IN_USE）与其它瞬时 COM 失败不应触发采集重建。
        MixReadError::TransientUnavailable
    }
}

fn try_read_mix_format(device: &IMMDevice) -> std::result::Result<WaveFormatInfo, MixReadError> {
    // 每次校验都新建并释放临时 AudioClient；不缓存 client，否则 MixFormat 会停在第一次的格式。
    // SAFETY: 设备属于当前 MTA，临时 AudioClient 读取混音格式后立即释放。
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|error| classify_mix_error(error.code()))?;
    let mix = MixFormat::read(&client).map_err(|error| classify_mix_error(error.code()))?;
    mix.wave_info()
        .map_err(|_| MixReadError::TransientUnavailable)
}

fn build_watchdog(device: &IMMDevice, capture_info: &WaveFormatInfo) -> EndpointWatchdog {
    let baseline = match try_read_mix_format(device) {
        Ok(mix_info) if core_formats_match(capture_info, &mix_info) => Some(mix_info),
        Ok(_) => {
            tracing::info!(
                event = "AF-AUDIO-102",
                result = "format_check_disabled_mismatch"
            );
            None
        }
        Err(MixReadError::Disconnected) => {
            tracing::info!(
                event = "AF-AUDIO-102",
                result = "format_check_disabled_disconnected"
            );
            None
        }
        Err(MixReadError::TransientUnavailable) => {
            tracing::info!(
                event = "AF-AUDIO-102",
                result = "format_check_disabled_unavailable"
            );
            None
        }
    };
    EndpointWatchdog::from_formats(capture_info, baseline.as_ref())
}

fn check_watchdog(watchdog: &mut EndpointWatchdog, device: &IMMDevice, probe_mix: bool) -> bool {
    // SAFETY: 设备属于当前 MTA，只读状态查询。
    let state = unsafe { device.GetState() }
        .map(|state| state.0)
        .map_err(|_| ());
    match watchdog.check(state, || {
        if !probe_mix {
            return MixProbe::Skipped;
        }
        match try_read_mix_format(device) {
            Ok(info) => MixProbe::Format(create_format_signature(&info)),
            Err(MixReadError::Disconnected) => MixProbe::Disconnected,
            Err(MixReadError::TransientUnavailable) => MixProbe::TransientUnavailable,
        }
    }) {
        WatchdogAction::Keep => true,
        WatchdogAction::Restart(reason) => {
            tracing::info!(event = "AF-AUDIO-103", result = reason.as_str());
            false
        }
    }
}

fn reconcile_endpoint_target(
    enumerator: &IMMDeviceEnumerator,
    device_mode: CaptureDeviceMode,
    media_source: Option<&str>,
    captured_id: &str,
    notified: bool,
    at_end: bool,
    request: &Request<'_>,
) -> Result<bool> {
    match device_mode {
        CaptureDeviceMode::SpecificDevice => Ok(true),
        CaptureDeviceMode::SystemDefault => match default_id(enumerator, eRender, Role::Multimedia)
        {
            Ok(Some(current_default)) => {
                let changed = !same_endpoint(Some(captured_id), Some(current_default.as_str()));
                if changed {
                    tracing::info!(event = "AF-AUDIO-103", result = "default-device-changed");
                }
                Ok(!changed)
            }
            Ok(None) => Err(HRESULT::from_win32(ERROR_NOT_FOUND.0).into()),
            Err(error) if retryable(&error) => Err(error),
            Err(_) => Ok(true),
        },
        CaptureDeviceMode::FollowMediaSource => {
            // 会话路由只在通知唤醒与采集窗口末端对账，避免周期扫描会话产生不必要开销。
            if !notified && !at_end {
                return Ok(true);
            }
            let next_followed = media_source
                .map(|source| media::endpoint(enumerator, source, Some(captured_id), request))
                .transpose()?
                .flatten();
            let resolved_next = match next_followed.as_deref() {
                Some(target) => Some(endpoint_id(&resolve(enumerator, Some(target))?)?),
                None => default_id(enumerator, eRender, Role::Multimedia)?,
            };
            let Some(resolved_next) = resolved_next else {
                return Err(HRESULT::from_win32(ERROR_NOT_FOUND.0).into());
            };
            let target_changed = !same_endpoint(Some(captured_id), Some(resolved_next.as_str()));
            if should_restart_for_resolution(
                CaptureSource::CurrentDevice,
                device_mode,
                target_changed,
            ) {
                tracing::info!(event = "AF-AUDIO-103", result = "target-changed");
                return Ok(false);
            }
            Ok(true)
        }
    }
}

struct Request<'a> {
    band_count: usize,
    cancelled: &'a AtomicBool,
    deadline: Instant,
    notifications: Option<&'a Arc<notifications::Shared>>,
    ignore_endpoint_mute: bool,
    remote_muted_fallback: bool,
}

impl Request<'_> {
    fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(HRESULT::from_win32(ERROR_CANCELLED.0).into());
        }
        if Instant::now() >= self.deadline {
            return Err(HRESULT::from_win32(ERROR_TIMEOUT.0).into());
        }
        Ok(())
    }

    fn notification_epoch(&self) -> u64 {
        self.notifications.map_or(0, |shared| shared.epoch())
    }

    fn sample_endpoint(
        &self,
        enumerator: &IMMDeviceEnumerator,
        device: IMMDevice,
        device_mode: CaptureDeviceMode,
        media_source: Option<&str>,
        remote_without_local_output: bool,
    ) -> Result<Option<Snapshot>> {
        let id = endpoint_id(&device)?;
        let capture = Capture::endpoint(
            device,
            self.ignore_endpoint_mute,
            remote_without_local_output,
            self,
        )?;
        let mut watchdog = match (capture.device.as_ref(), capture.wave_info.as_ref()) {
            (Some(device), Some(wave_info)) => build_watchdog(device, wave_info),
            _ => unreachable!("endpoint capture always owns device and wave_info"),
        };
        self.sample(
            capture,
            Scope::Endpoint,
            Some(&id),
            |capture, notified, at_end| {
                if let Some(device) = capture.device.as_ref()
                    && !check_watchdog(&mut watchdog, device, notified || at_end)
                {
                    return Ok(false);
                }
                reconcile_endpoint_target(
                    enumerator,
                    device_mode,
                    media_source,
                    &id,
                    notified,
                    at_end,
                    self,
                )
            },
        )
    }

    fn media_application(
        &self,
        enumerator: &IMMDeviceEnumerator,
        source: &str,
    ) -> Result<Snapshot> {
        let target = media::process(enumerator, source, None, self)?.ok_or_else(|| {
            media_unavailable("No audio process matches the current media source")
        })?;
        let handle = process_info::open(target.pid, PROCESS_QUERY_LIMITED_INFORMATION)
            .map_err(|_| media_unavailable("The media process exited"))?;
        let handle = handle.as_handle();
        if process_info::created_at_100ns(handle).ok() != Some(target.created_at_100ns)
            || !process_info::is_active(handle)
        {
            return Err(media_unavailable("The media process changed"));
        }
        let snapshot = self.sample_process(
            target.pid,
            PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            Scope::MediaApplication,
            || Ok(process_info::is_active(handle)),
        )?;
        if media::process(enumerator, source, Some(target), self)? != Some(target)
            || !process_info::is_active(handle)
        {
            return Err(media_unavailable(
                "The media audio process changed during capture",
            ));
        }
        Ok(snapshot)
    }

    fn sample_remote_fallback(
        &self,
        enumerator: &IMMDeviceEnumerator,
        media_source: Option<&str>,
    ) -> Result<Snapshot> {
        if let Some(source) = media_source {
            match self.media_application(enumerator, source) {
                Ok(snapshot) => return Ok(snapshot),
                Err(error)
                    if error.code() == HRESULT::from_win32(ERROR_CANCELLED.0)
                        || error.code() == HRESULT::from_win32(ERROR_TIMEOUT.0) =>
                {
                    return Err(error);
                }
                Err(_) => {}
            }
        }
        self.sample_process(
            std::process::id(),
            PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            Scope::AllApplications,
            || Ok(true),
        )
    }

    fn sample_process(
        &self,
        pid: u32,
        mode: PROCESS_LOOPBACK_MODE,
        scope: Scope,
        mut source_current: impl FnMut() -> Result<bool>,
    ) -> Result<Snapshot> {
        let event = create_event()?;
        let client = process::activate(pid, mode, self)?;
        let (wave, format) = Format::process_float();
        let capture = Capture::start(
            event,
            client,
            &wave,
            format,
            None,
            None,
            None,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            false,
            false,
            self,
        )?;
        self.sample(capture, scope, None, |_, notified, at_end| {
            if notified && !at_end {
                // 进程环回跨端点采集；端点通知不重建进程环回，仅在周期或结束对账进程存活。
                return Ok(true);
            }
            source_current()
        })?
        .ok_or_else(|| media_unavailable("The captured process exited"))
    }

    fn sample(
        &self,
        mut capture: Capture,
        scope: Scope,
        endpoint: Option<&str>,
        mut source_current: impl FnMut(&Capture, bool, bool) -> Result<bool>,
    ) -> Result<Option<Snapshot>> {
        let started = Instant::now();
        let end = started + SAMPLE_WINDOW;
        let mut next_check = started;
        let mut seen_epoch = self.notification_epoch();
        let mut analyzer = Analyzer::new(capture.format.rate, self.band_count);
        let mut scratch = Vec::with_capacity(fft_size(capture.format.rate));
        loop {
            self.check()?;
            let now = Instant::now();
            let epoch = self.notification_epoch();
            let notified = epoch != seen_epoch;
            if notified {
                seen_epoch = epoch;
            }
            let periodic = now >= next_check;
            let at_end = now >= end;
            if notified || periodic || at_end {
                if !source_current(&capture, notified, at_end)? {
                    return Ok(None);
                }
                if periodic {
                    next_check = now + ENDPOINT_CHECK_INTERVAL;
                }
            }
            let _ = capture.refresh_mute(&mut analyzer)?;
            let at_ms = now.duration_since(started).as_millis() as u64;
            capture.drain(self, &mut analyzer, &mut scratch, at_ms)?;
            if at_end {
                let _ = capture.refresh_mute(&mut analyzer)?;
                let levels = analyzer.frame(at_ms).to_vec();
                let snapshot = Snapshot {
                    scope,
                    endpoint_id: endpoint.map(str::to_owned),
                    sample_rate_hz: capture.format.rate.get(),
                    captured_frames: capture.frames,
                    muted: capture.muted,
                    levels,
                };
                drop(capture);
                self.check()?;
                return Ok(Some(snapshot));
            }
            wait_event(&capture.event)?;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stream_remote_fallback(
        &self,
        enumerator: &IMMDeviceEnumerator,
        target: &Target,
        media_source: Option<&str>,
        endpoint: Option<&str>,
        frame_interval: Duration,
        last_remote_fallback_info: &mut Option<Instant>,
        emit: &mut impl FnMut(Snapshot),
    ) -> Result<()> {
        let now = Instant::now();
        if last_remote_fallback_info
            .is_none_or(|last| now.duration_since(last) >= STREAM_WARN_INTERVAL)
        {
            *last_remote_fallback_info = Some(now);
            tracing::info!(
                event = "AF-AUDIO-105",
                result = "rdp_muted_fallback_process_loopback"
            );
        }
        let mut media_emitted = false;
        let media_fallback = media_source.map(|source| {
            let mut emit_media = |snapshot: Snapshot| {
                media_emitted = true;
                emit(snapshot);
            };
            self.stream_media_application(
                enumerator,
                source,
                frame_interval,
                || {
                    should_keep_remote_fallback(
                        enumerator,
                        target,
                        media_source,
                        endpoint,
                        self.ignore_endpoint_mute,
                        self,
                    )
                },
                &mut emit_media,
            )
        });
        match media_fallback {
            Some(Ok(())) => Ok(()),
            Some(Err(error))
                if media_emitted || error.code() == HRESULT::from_win32(ERROR_CANCELLED.0) =>
            {
                Err(error)
            }
            Some(Err(_)) | None => {
                if self.cancelled.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    let mut last_reconcile = Instant::now();
                    self.stream_process(
                        std::process::id(),
                        PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                        Scope::AllApplications,
                        frame_interval,
                        || {
                            if last_reconcile.elapsed() >= MEDIA_PROCESS_RECONCILE_INTERVAL {
                                last_reconcile = Instant::now();
                                let keep_fallback = should_keep_remote_fallback(
                                    enumerator,
                                    target,
                                    media_source,
                                    endpoint,
                                    self.ignore_endpoint_mute,
                                    self,
                                );
                                let media_process_resolved = match media_source {
                                    Some(source) if keep_fallback => {
                                        let probed =
                                            has_resolvable_media_process(enumerator, source, self);
                                        match probed {
                                            Ok(resolved) => resolved,
                                            Err(error)
                                                if error.code()
                                                    == HRESULT::from_win32(ERROR_CANCELLED.0) =>
                                            {
                                                return Err(error);
                                            }
                                            Err(_) => false,
                                        }
                                    }
                                    _ => false,
                                };
                                if should_exit_all_applications_fallback(
                                    keep_fallback,
                                    media_source.is_some(),
                                    media_process_resolved,
                                ) {
                                    return Ok(false);
                                }
                            }
                            Ok(true)
                        },
                        emit,
                    )
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stream_endpoint(
        &self,
        enumerator: &IMMDeviceEnumerator,
        device: IMMDevice,
        device_mode: CaptureDeviceMode,
        media_source: Option<&str>,
        remote_without_local_output: bool,
        frame_interval: Duration,
        emit: &mut impl FnMut(Snapshot),
    ) -> Result<()> {
        let id = endpoint_id(&device)?;
        let capture = Capture::endpoint(
            device,
            self.ignore_endpoint_mute,
            remote_without_local_output,
            self,
        )?;
        let mut watchdog = match (capture.device.as_ref(), capture.wave_info.as_ref()) {
            (Some(device), Some(wave_info)) => build_watchdog(device, wave_info),
            _ => unreachable!("endpoint capture always owns device and wave_info"),
        };
        let mut last_muted = capture.muted;
        self.stream_loop(
            capture,
            Scope::Endpoint,
            Some(&id),
            frame_interval,
            |capture, notified, at_end| {
                if let Some(device) = capture.device.as_ref()
                    && !check_watchdog(&mut watchdog, device, notified || at_end)
                {
                    return Ok(false);
                }
                let mute_changed = capture.muted != last_muted;
                last_muted = capture.muted;
                if self.remote_muted_fallback
                    && capture.muted == Some(true)
                    && (mute_changed || notified || at_end)
                    && detect_remote_without_local_output(enumerator, capture.device.as_ref())
                {
                    return Ok(false);
                }
                reconcile_endpoint_target(
                    enumerator,
                    device_mode,
                    media_source,
                    &id,
                    notified,
                    at_end,
                    self,
                )
            },
            emit,
        )
    }

    fn stream_media_application(
        &self,
        enumerator: &IMMDeviceEnumerator,
        source: &str,
        frame_interval: Duration,
        mut extra_check: impl FnMut() -> bool,
        emit: &mut impl FnMut(Snapshot),
    ) -> Result<()> {
        let target = media::process(enumerator, source, None, self)?.ok_or_else(|| {
            media_unavailable("No audio process matches the current media source")
        })?;
        let handle = process_info::open(target.pid, PROCESS_QUERY_LIMITED_INFORMATION)
            .map_err(|_| media_unavailable("The media process exited"))?;
        let handle = handle.as_handle();
        if process_info::created_at_100ns(handle).ok() != Some(target.created_at_100ns)
            || !process_info::is_active(handle)
        {
            return Err(media_unavailable("The media process changed"));
        }
        let mut last_reconcile = Instant::now();
        self.stream_process(
            target.pid,
            PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            Scope::MediaApplication,
            frame_interval,
            || {
                if !process_info::is_active(handle) {
                    return Ok(false);
                }
                if last_reconcile.elapsed() >= MEDIA_PROCESS_RECONCILE_INTERVAL {
                    last_reconcile = Instant::now();
                    if !extra_check() {
                        return Ok(false);
                    }
                    let resolved = media::process(enumerator, source, Some(target), self)?;
                    if should_rebind_media_process(target, resolved) {
                        return Ok(false);
                    }
                }
                Ok(true)
            },
            emit,
        )
    }

    fn stream_process(
        &self,
        pid: u32,
        mode: PROCESS_LOOPBACK_MODE,
        scope: Scope,
        frame_interval: Duration,
        source_current: impl FnMut() -> Result<bool>,
        emit: &mut impl FnMut(Snapshot),
    ) -> Result<()> {
        let event = create_event()?;
        let client = process::activate(pid, mode, self)?;
        let (wave, format) = Format::process_float();
        let capture = Capture::start(
            event,
            client,
            &wave,
            format,
            None,
            None,
            None,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            false,
            false,
            self,
        )?;
        let mut source_current = source_current;
        self.stream_loop(
            capture,
            scope,
            None,
            frame_interval,
            |_, notified, _| {
                if notified {
                    return Ok(true);
                }
                source_current()
            },
            emit,
        )
    }

    fn stream_loop(
        &self,
        mut capture: Capture,
        scope: Scope,
        endpoint: Option<&str>,
        frame_interval: Duration,
        mut source_current: impl FnMut(&Capture, bool, bool) -> Result<bool>,
        emit: &mut impl FnMut(Snapshot),
    ) -> Result<()> {
        let started = Instant::now();
        let mut next_check = started;
        let mut next_reconcile = started + ENDPOINT_RECONCILE_INTERVAL;
        let mut next_emit = started + frame_interval;
        let mut seen_epoch = self.notification_epoch();
        let mut analyzer = Analyzer::new(capture.format.rate, self.band_count);
        let mut scratch = Vec::with_capacity(fft_size(capture.format.rate));
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Ok(());
            }
            let now = Instant::now();
            let epoch = self.notification_epoch();
            let notified = epoch != seen_epoch;
            if notified {
                seen_epoch = epoch;
            }
            let mute_changed = capture.refresh_mute(&mut analyzer)?;
            let periodic = now >= next_check;
            let reconcile = now >= next_reconcile;
            if notified || periodic || reconcile || mute_changed {
                if !source_current(&capture, notified, reconcile)? {
                    return Ok(());
                }
                if periodic {
                    next_check = now + ENDPOINT_CHECK_INTERVAL;
                }
                if reconcile {
                    next_reconcile = now + ENDPOINT_RECONCILE_INTERVAL;
                }
            }
            let at_ms = now.duration_since(started).as_millis() as u64;
            capture.drain(self, &mut analyzer, &mut scratch, at_ms)?;
            if now >= next_emit {
                let levels = analyzer.frame(at_ms).to_vec();
                emit(Snapshot {
                    scope,
                    endpoint_id: endpoint.map(str::to_owned),
                    sample_rate_hz: capture.format.rate.get(),
                    captured_frames: capture.frames,
                    muted: capture.muted,
                    levels,
                });
                next_emit = now + frame_interval;
            }
            let remaining_ms = next_emit
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, u128::from(WAIT_MS)) as u32;
            wait_event_timeout(&capture.event, remaining_ms)?;
        }
    }
}

struct Capture {
    client: IAudioClient,
    reader: IAudioCaptureClient,
    volume: Option<IAudioEndpointVolume>,
    device: Option<IMMDevice>,
    wave_info: Option<WaveFormatInfo>,
    format: Format,
    capacity: u32,
    frames: u64,
    muted: Option<bool>,
    ignore_endpoint_mute: bool,
    remote_without_local_output: bool,
    event: OwnedHandle,
}

impl Capture {
    fn endpoint(
        device: IMMDevice,
        ignore_endpoint_mute: bool,
        remote_without_local_output: bool,
        request: &Request<'_>,
    ) -> Result<Self> {
        let event = create_event()?;
        // SAFETY: 当前工作线程持有 MTA，端点已复核为活动输出。
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None)? };
        let mix = MixFormat::read(&client)?;
        let format = mix.decode()?;
        let wave_info = mix.wave_info()?;
        // SAFETY: 当前 MTA 拥有端点，音量读取为可选能力。
        let volume = unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }.ok();
        // SAFETY: mix 守卫持有 GetMixFormat 返回的完整格式和扩展字段。
        let wave = unsafe { &*mix.as_ptr() };
        Self::start(
            event,
            client,
            wave,
            format,
            Some(wave_info),
            Some(device),
            volume,
            0,
            ignore_endpoint_mute,
            remote_without_local_output,
            request,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        event: OwnedHandle,
        client: IAudioClient,
        wave: &WAVEFORMATEX,
        format: Format,
        wave_info: Option<WaveFormatInfo>,
        device: Option<IMMDevice>,
        volume: Option<IAudioEndpointVolume>,
        extra_flags: u32,
        ignore_endpoint_mute: bool,
        remote_without_local_output: bool,
        request: &Request<'_>,
    ) -> Result<Self> {
        // SAFETY: 混音格式在 Initialize 返回前有效，事件至少与客户端活得一样久。
        let (reader, capacity) = unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | extra_flags,
                0,
                0,
                wave,
                None,
            )?;
            client.SetEventHandle(HANDLE(event.as_raw_handle()))?;
            (
                client.GetService::<IAudioCaptureClient>()?,
                client.GetBufferSize()?,
            )
        };
        request.check()?;
        // SAFETY: 客户端已初始化，已绑定采样事件和采集接口。
        unsafe { client.Start()? };
        Ok(Self {
            client,
            reader,
            volume,
            device,
            wave_info,
            format,
            capacity,
            frames: 0,
            muted: None,
            ignore_endpoint_mute,
            remote_without_local_output,
            event,
        })
    }

    fn refresh_mute(&mut self, analyzer: &mut Analyzer) -> Result<bool> {
        let mute = match &self.volume {
            // SAFETY: 端点音量接口仅在拥有它的 MTA 使用。
            Some(volume) => match unsafe { volume.GetMute() } {
                Ok(value) => Some(value.as_bool()),
                Err(error) if retryable(&error) => return Err(error),
                Err(_) => None,
            },
            None => None,
        };
        let changed = mute != self.muted;
        let bypass_mute = should_bypass_endpoint_mute(
            self.ignore_endpoint_mute,
            self.remote_without_local_output,
        );
        if !bypass_mute && (mute == Some(true)) != (self.muted == Some(true)) {
            analyzer.reset();
        }
        self.muted = mute;
        Ok(changed)
    }

    fn drain(
        &mut self,
        request: &Request<'_>,
        analyzer: &mut Analyzer,
        scratch: &mut Vec<f32>,
        at_ms: u64,
    ) -> Result<()> {
        let window = fft_size(self.format.rate);
        loop {
            request.check()?;
            let Some(packet) = Packet::next(&self.reader)? else {
                return Ok(());
            };
            if packet.frames > self.capacity {
                return Err(E_UNEXPECTED.into());
            }
            if packet.has_flag(AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0) {
                analyzer.reset();
            }
            if should_capture_samples(
                self.muted,
                self.ignore_endpoint_mute,
                self.remote_without_local_output,
            ) {
                let frames = packet.frames as usize;
                let retained = frames.min(window);
                if packet.has_flag(AUDCLNT_BUFFERFLAGS_SILENT.0) {
                    scratch.clear();
                    scratch.resize(retained, 0.0);
                } else {
                    let bytes = packet.bytes(self.format.frame_bytes)?;
                    self.format.mono(
                        &bytes[(frames - retained) * self.format.frame_bytes..],
                        scratch,
                    );
                }
                analyzer.push(scratch, at_ms);
            }
            self.frames += u64::from(packet.frames);
            packet.release()?;
        }
    }
}

fn create_event() -> Result<OwnedHandle> {
    // SAFETY: 创建匿名自动复位事件。成功的句柄只转移给一个所有者。
    unsafe {
        let raw = CreateEventW(None, false, false, PCWSTR::null())?;
        Ok(OwnedHandle::from_raw_handle(raw.0))
    }
}

fn wait_event(event: &OwnedHandle) -> Result<bool> {
    wait_event_timeout(event, WAIT_MS)
}

fn wait_event_timeout(event: &OwnedHandle, timeout_ms: u32) -> Result<bool> {
    // SAFETY: 句柄在等待期间由调用方持有。每次等待有界。
    match unsafe { WaitForSingleObject(HANDLE(event.as_raw_handle()), timeout_ms) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(Error::from_thread()),
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: 构造成功后才停止一次。音频接口和事件随后在当前 MTA 释放。
        let _ = unsafe { self.client.Stop() };
    }
}

struct Packet<'a> {
    reader: &'a IAudioCaptureClient,
    data: *mut u8,
    frames: u32,
    flags: u32,
}

impl<'a> Packet<'a> {
    fn next(reader: &'a IAudioCaptureClient) -> Result<Option<Self>> {
        // SAFETY: 采集线程串行调用，前一包已释放。
        if unsafe { reader.GetNextPacketSize()? } == 0 {
            return Ok(None);
        }
        let mut data = std::ptr::null_mut();
        let mut frames = 0;
        let mut flags = 0;
        // SAFETY: 输出变量有效，非空包由返回的守卫在同一线程释放。
        unsafe { reader.GetBuffer(&mut data, &mut frames, &mut flags, None, None)? };
        if frames == 0 {
            // SAFETY: GetBuffer 成功返回空包时也须配对归还，避免驱动报 AUDCLNT_E_OUT_OF_ORDER。
            let _ = unsafe { reader.ReleaseBuffer(0) };
            return Ok(None);
        }
        Ok(Some(Self {
            reader,
            data,
            frames,
            flags,
        }))
    }

    fn has_flag(&self, flag: i32) -> bool {
        self.flags & flag as u32 != 0
    }

    fn bytes(&self, frame_bytes: usize) -> Result<&[u8]> {
        if self.data.is_null() {
            return Err(E_POINTER.into());
        }
        let len = (self.frames as usize)
            .checked_mul(frame_bytes)
            .filter(|&length| length <= isize::MAX as usize)
            .ok_or(E_UNEXPECTED)?;
        // SAFETY: 对非静音包，WASAPI 保证取得的帧在本守卫释放前可读。
        Ok(unsafe { std::slice::from_raw_parts(self.data, len) })
    }

    fn release(mut self) -> Result<()> {
        let frames = std::mem::take(&mut self.frames);
        // SAFETY: 使用取得的完整帧数。守卫已清除帧数，避免重复释放。
        unsafe { self.reader.ReleaseBuffer(frames) }
    }
}

impl Drop for Packet<'_> {
    fn drop(&mut self) {
        if self.frames != 0 {
            // SAFETY: 出错时也归还同一线程借出的非空包。
            let _ = unsafe { self.reader.ReleaseBuffer(self.frames) };
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::E_FAIL;
    use windows::Win32::Media::Audio::AUDCLNT_E_DEVICE_IN_USE;

    use super::*;

    #[test]
    fn mix_format_errors_distinguish_disconnect_from_in_use_and_transient() {
        assert_eq!(
            classify_mix_error(AUDCLNT_E_DEVICE_INVALIDATED),
            MixReadError::Disconnected
        );
        assert_eq!(
            classify_mix_error(HRESULT::from_win32(ERROR_NOT_FOUND.0)),
            MixReadError::Disconnected
        );
        assert_eq!(
            classify_mix_error(AUDCLNT_E_DEVICE_IN_USE),
            MixReadError::TransientUnavailable
        );
        assert_eq!(
            classify_mix_error(E_FAIL),
            MixReadError::TransientUnavailable
        );
    }

    #[test]
    fn should_rebind_media_process_detects_migration_and_exit() {
        let current = ProcessIdentity {
            pid: 100,
            created_at_100ns: 42,
        };
        assert!(!should_rebind_media_process(current, Some(current)));
        assert!(should_rebind_media_process(
            current,
            Some(ProcessIdentity {
                pid: 200,
                created_at_100ns: 42,
            })
        ));
        assert!(should_rebind_media_process(
            current,
            Some(ProcessIdentity {
                pid: 100,
                created_at_100ns: 99,
            })
        ));
        assert!(should_rebind_media_process(current, None));
    }

    #[test]
    fn next_retry_delay_follows_exponential_steps_and_caps_at_one_second() {
        assert_eq!(
            next_retry_delay(Duration::from_millis(0)),
            Duration::from_millis(50)
        );
        assert_eq!(
            next_retry_delay(Duration::from_millis(50)),
            Duration::from_millis(100)
        );
        assert_eq!(
            next_retry_delay(Duration::from_millis(100)),
            Duration::from_millis(200)
        );
        assert_eq!(
            next_retry_delay(Duration::from_millis(200)),
            Duration::from_millis(500)
        );
        assert_eq!(
            next_retry_delay(Duration::from_millis(500)),
            Duration::from_millis(1_000)
        );
        assert_eq!(
            next_retry_delay(Duration::from_millis(1_000)),
            Duration::from_millis(1_000)
        );
    }

    #[test]
    fn is_remote_without_local_output_distinguishes_local_rdp_with_local_and_remote_only() {
        // 本地会话无论端点列表如何均不视为远程无本地输出。
        assert!(!is_remote_without_local_output(
            false,
            &[Some("Speakers (Realtek(R) Audio)")],
            Some("Speakers (Realtek(R) Audio)"),
        ));
        assert!(!is_remote_without_local_output(false, &[], None));
        assert!(!is_remote_without_local_output(
            false,
            &[Some("Remote Audio")],
            Some("Remote Audio"),
        ));

        // RDP 有本地输出设备（含与 Remote Audio 共存或名称不可读的保守分支）-> 视为存在本地输出。
        assert!(!is_remote_without_local_output(
            true,
            &[Some("Speakers (Realtek(R) Audio)")],
            Some("Speakers (Realtek(R) Audio)"),
        ));
        assert!(!is_remote_without_local_output(
            true,
            &[Some("Remote Audio"), Some("扬声器 (USB Audio)")],
            Some("Remote Audio"),
        ));
        assert!(!is_remote_without_local_output(
            true,
            &[None],
            Some("Remote Audio"),
        ));
        assert!(!is_remote_without_local_output(
            true,
            &[Some("Remote Audio")],
            None,
        ));
        assert!(!is_remote_without_local_output(
            true,
            &[Some("Remote Audio")],
            Some("Speakers (Realtek(R) Audio)"),
        ));

        // 确认远程且无本地输出：无任何活动渲染端点，或仅存在 Remote Audio（含中文/多语）且目标匹配。
        assert!(is_remote_without_local_output(true, &[], None));
        assert!(is_remote_without_local_output(
            true,
            &[Some("Remote Audio")],
            Some("Remote Audio"),
        ));
        assert!(is_remote_without_local_output(
            true,
            &[Some("远程音频")],
            Some("远程音频"),
        ));
        assert!(is_remote_without_local_output(
            true,
            &[Some("遠端音訊")],
            Some("遠端音訊"),
        ));
    }

    #[test]
    fn should_capture_samples_covers_mute_and_remote_bypass_policy() {
        // 1. 本地普通静音 -> 尊重静音（不绕过）
        let local_remote_no_output = is_remote_without_local_output(
            false,
            &[Some("Speakers (Realtek(R) Audio)")],
            Some("Speakers (Realtek(R) Audio)"),
        );
        assert!(!should_capture_samples(
            Some(true),
            false,
            local_remote_no_output
        ));
        assert!(should_capture_samples(
            Some(false),
            false,
            local_remote_no_output
        ));
        assert!(should_capture_samples(None, false, local_remote_no_output));

        // 2. RDP 有本地输出且用户静音 -> 尊重静音（不绕过）
        let rdp_with_local_output = is_remote_without_local_output(
            true,
            &[Some("Speakers (Realtek(R) Audio)")],
            Some("Speakers (Realtek(R) Audio)"),
        );
        assert!(!rdp_with_local_output);
        assert!(!should_capture_samples(
            Some(true),
            false,
            rdp_with_local_output
        ));

        // 3. 确认远程且无本地输出（Remote Audio 静音兜底 / 无本地输出设备） -> 允许绕过
        let rdp_remote_audio_only =
            is_remote_without_local_output(true, &[Some("Remote Audio")], Some("Remote Audio"));
        assert!(rdp_remote_audio_only);
        assert!(should_capture_samples(
            Some(true),
            false,
            rdp_remote_audio_only
        ));

        // 4. 显式 ignore_endpoint_mute = true -> 绕过端点静音
        assert!(should_capture_samples(
            Some(true),
            true,
            local_remote_no_output
        ));
        assert!(should_capture_samples(
            Some(true),
            true,
            rdp_with_local_output
        ));
        assert!(should_capture_samples(Some(false), true, false));
        assert!(should_capture_samples(None, true, false));
    }

    #[test]
    fn should_fallback_remote_muted_endpoint_covers_session_target_and_mute_matrix() {
        let endpoint_target = Target::Endpoint {
            instance_id: "inst-1".into(),
            endpoint_id: "ep-1".into(),
        };

        // 1. 本地普通静音 -> 尊重静音（不回退）
        let local = is_remote_without_local_output(
            false,
            &[Some("Speakers (Realtek(R) Audio)")],
            Some("Speakers (Realtek(R) Audio)"),
        );
        assert!(!should_fallback_remote_muted_endpoint(
            &Target::FollowMedia,
            true,
            false,
            local
        ));

        // 2. RDP 有本地输出且用户静音 -> 尊重静音（不回退）
        let rdp_with_local = is_remote_without_local_output(
            true,
            &[Some("Speakers (Realtek(R) Audio)")],
            Some("Speakers (Realtek(R) Audio)"),
        );
        assert!(!should_fallback_remote_muted_endpoint(
            &Target::FollowMedia,
            true,
            false,
            rdp_with_local
        ));

        // 3. 确认远程且无本地输出 + FollowMedia + 端点静音 + 未显式忽略静音 -> 允许回退进程环回
        let rdp_no_local =
            is_remote_without_local_output(true, &[Some("Remote Audio")], Some("Remote Audio"));
        assert!(should_fallback_remote_muted_endpoint(
            &Target::FollowMedia,
            true,
            false,
            rdp_no_local
        ));
        let rdp_missing_output = is_remote_without_local_output(true, &[], None);
        assert!(should_fallback_remote_missing_endpoint(
            &Target::FollowMedia,
            rdp_missing_output
        ));
        assert!(!should_fallback_remote_missing_endpoint(
            &Target::SystemDefault,
            rdp_missing_output
        ));

        // 非 FollowMedia 目标 -> 不回退进程环回
        assert!(!should_fallback_remote_muted_endpoint(
            &Target::SystemDefault,
            true,
            false,
            rdp_no_local
        ));
        assert!(!should_fallback_remote_muted_endpoint(
            &endpoint_target,
            true,
            false,
            rdp_no_local
        ));
        assert!(!should_fallback_remote_muted_endpoint(
            &Target::MediaApplication,
            true,
            false,
            rdp_no_local
        ));
        assert!(!should_fallback_remote_muted_endpoint(
            &Target::AllApplications,
            true,
            false,
            rdp_no_local
        ));

        // 4. 显式 ignore_endpoint_mute = true -> 直接绕过端点静音，不触发远程静音回退
        assert!(!should_fallback_remote_muted_endpoint(
            &Target::FollowMedia,
            true,
            true,
            rdp_no_local
        ));

        // 端点非静音 -> 不回退
        assert!(!should_fallback_remote_muted_endpoint(
            &Target::FollowMedia,
            false,
            false,
            rdp_no_local
        ));
    }

    #[test]
    fn should_exit_all_applications_fallback_exits_when_fallback_ends_or_media_process_recovers() {
        assert!(should_exit_all_applications_fallback(false, false, false));
        assert!(should_exit_all_applications_fallback(false, true, false));
        assert!(!should_exit_all_applications_fallback(true, false, false));
        assert!(!should_exit_all_applications_fallback(true, false, true));
        assert!(!should_exit_all_applications_fallback(true, true, false));
        assert!(should_exit_all_applications_fallback(true, true, true));
    }
}
