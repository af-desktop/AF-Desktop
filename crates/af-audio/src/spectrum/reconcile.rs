//! 频谱采集状态对账策略：只有目标端点、格式签名或设备状态真实变化时才重建采集。

/// 频谱采集来源。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureSource {
    CurrentDevice,
    AllApplications,
    MediaApplication,
}

/// 当来源为当前设备时的端点选择策略。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureDeviceMode {
    FollowMediaSource,
    SystemDefault,
    SpecificDevice,
}

/// Windows Core Audio 活动端点状态常量。
pub const DEVICE_STATE_ACTIVE: u32 = 1;

/// 标准 PCM 格式标签。
pub const WAVE_FORMAT_PCM: u16 = 1;
/// 标准 IEEE 浮点格式标签。
pub const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
/// 扩展格式标签（子格式、有效位与声道掩码位于扩展头）。
pub const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;

/// `KSDATAFORMAT_SUBTYPE_PCM`（`00000001-0000-0010-8000-00aa00389b71`）。
pub const MEDIASUBTYPE_PCM: u128 = 0x00000001_0000_0010_8000_00aa00389b71;
/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`（`00000003-0000-0010-8000-00aa00389b71`）。
pub const MEDIASUBTYPE_IEEE_FLOAT: u128 = 0x00000003_0000_0010_8000_00aa00389b71;

/// 只有“当前设备 + 跟随媒体来源”且目标端点真实变化时才由解析结果触发重建；其余模式沿用显式路径。
pub fn should_restart_for_resolution(
    source: CaptureSource,
    mode: CaptureDeviceMode,
    target_changed: bool,
) -> bool {
    source == CaptureSource::CurrentDevice
        && mode == CaptureDeviceMode::FollowMediaSource
        && target_changed
}

/// 端点是否仍处于活动状态。
pub fn is_device_active(state: u32) -> bool {
    state == DEVICE_STATE_ACTIVE
}

/// 端点标识忽略 ASCII 大小写相等判定。
pub fn same_endpoint(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.eq_ignore_ascii_case(right),
        (None, None) => true,
        _ => false,
    }
}

/// `WAVEFORMATEXTENSIBLE` 携带的扩展格式字段。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExtensibleFields {
    pub subformat: u128,
    pub valid_bits_per_sample: u16,
    pub channel_mask: u32,
}

/// 从设备或采集实例读取的格式描述符。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaveFormatInfo {
    pub format_tag: u16,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub block_align: u16,
    pub extensible: Option<ExtensibleFields>,
}

/// 一次设备混音格式的稳定比较键；扩展格式同时记录子格式、有效位与声道掩码。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatSignature {
    pub format_tag: u16,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub block_align: u16,
    pub extensible: Option<ExtensibleFields>,
}

fn resolve_encoding(format: &WaveFormatInfo) -> Option<u16> {
    if let Some(extensible) = format.extensible {
        return match extensible.subformat {
            MEDIASUBTYPE_IEEE_FLOAT => Some(WAVE_FORMAT_IEEE_FLOAT),
            MEDIASUBTYPE_PCM => Some(WAVE_FORMAT_PCM),
            _ => None,
        };
    }
    if format.format_tag == WAVE_FORMAT_EXTENSIBLE {
        return None;
    }
    Some(format.format_tag)
}

/// 比较采集格式与设备混音格式的核心字段。
/// 扩展封装与普通格式之间的包装差异不应误报不匹配；无法识别的扩展子格式直接禁用本次格式校验，避免循环重建。
pub fn core_formats_match(capture_format: &WaveFormatInfo, mix_format: &WaveFormatInfo) -> bool {
    let (Some(capture_encoding), Some(mix_encoding)) = (
        resolve_encoding(capture_format),
        resolve_encoding(mix_format),
    ) else {
        return false;
    };
    capture_encoding == mix_encoding
        && capture_format.sample_rate == mix_format.sample_rate
        && capture_format.channels == mix_format.channels
        && capture_format.bits_per_sample == mix_format.bits_per_sample
        && capture_format.block_align == mix_format.block_align
}

/// 提取用于偏离比较的稳定格式签名。
pub fn create_format_signature(format: &WaveFormatInfo) -> FormatSignature {
    FormatSignature {
        format_tag: format.format_tag,
        sample_rate: format.sample_rate,
        channels: format.channels,
        bits_per_sample: format.bits_per_sample,
        block_align: format.block_align,
        extensible: format.extensible,
    }
}

/// 当前格式签名是否已偏离采集启动时记录的基线。
pub fn has_format_changed(baseline: &FormatSignature, current: &FormatSignature) -> bool {
    baseline != current
}

/// 轮询设备混音格式时的单次探测结果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MixProbe {
    Format(FormatSignature),
    Disconnected,
    TransientUnavailable,
    Skipped,
}

/// 采集看门狗触发重建的原因码。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestartReason {
    DeviceInactive,
    DeviceStateQueryFailed,
    FormatChanged,
    DeviceDisconnected,
}

impl RestartReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DeviceInactive => "device-inactive",
            Self::DeviceStateQueryFailed => "device-state-query-failed",
            Self::FormatChanged => "format-changed",
            Self::DeviceDisconnected => "device-disconnected",
        }
    }
}

/// 单次端点状态与格式对账动作。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WatchdogAction {
    Keep,
    Restart(RestartReason),
}

/// 跟踪单个活动端点采集期间的状态和混音格式变化；瞬时独占或单次抖动不触发重建。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndpointWatchdog {
    baseline_format: Option<FormatSignature>,
    state_mismatch_count: u8,
    state_query_failure_count: u8,
    format_mismatch_count: u8,
}

impl EndpointWatchdog {
    const MISMATCH_THRESHOLD: u8 = 2;

    /// 根据采集格式与启动时读取的设备混音基线构造看门狗；基线缺失或核心字段不匹配时禁用格式校验。
    pub fn from_formats(
        capture_format: &WaveFormatInfo,
        mix_format: Option<&WaveFormatInfo>,
    ) -> Self {
        let baseline_format = mix_format
            .filter(|mix| core_formats_match(capture_format, mix))
            .map(create_format_signature);
        Self {
            baseline_format,
            state_mismatch_count: 0,
            state_query_failure_count: 0,
            format_mismatch_count: 0,
        }
    }

    pub fn format_check_enabled(&self) -> bool {
        self.baseline_format.is_some()
    }

    pub fn baseline_format(&self) -> Option<FormatSignature> {
        self.baseline_format
    }

    /// 按本次端点状态与按需混音探测推进对账状态。
    pub fn check(
        &mut self,
        device_state: Result<u32, ()>,
        mix_probe: impl FnOnce() -> MixProbe,
    ) -> WatchdogAction {
        let Ok(state) = device_state else {
            self.state_query_failure_count = self.state_query_failure_count.saturating_add(1);
            if self.state_query_failure_count >= Self::MISMATCH_THRESHOLD {
                return WatchdogAction::Restart(RestartReason::DeviceStateQueryFailed);
            }
            return WatchdogAction::Keep;
        };

        if !is_device_active(state) {
            self.state_query_failure_count = 0;
            self.format_mismatch_count = 0;
            self.state_mismatch_count = self.state_mismatch_count.saturating_add(1);
            if self.state_mismatch_count >= Self::MISMATCH_THRESHOLD {
                return WatchdogAction::Restart(RestartReason::DeviceInactive);
            }
            return WatchdogAction::Keep;
        }

        self.state_mismatch_count = 0;
        self.state_query_failure_count = 0;
        let Some(baseline) = self.baseline_format else {
            return WatchdogAction::Keep;
        };
        match mix_probe() {
            MixProbe::Format(current) => {
                if has_format_changed(&baseline, &current) {
                    self.format_mismatch_count = self.format_mismatch_count.saturating_add(1);
                    if self.format_mismatch_count >= Self::MISMATCH_THRESHOLD {
                        return WatchdogAction::Restart(RestartReason::FormatChanged);
                    }
                } else {
                    self.format_mismatch_count = 0;
                }
                WatchdogAction::Keep
            }
            MixProbe::Disconnected => WatchdogAction::Restart(RestartReason::DeviceDisconnected),
            MixProbe::TransientUnavailable => {
                // 临时读不到格式（例如独占占用）不能累计为“连续两次格式变化”。
                self.format_mismatch_count = 0;
                WatchdogAction::Keep
            }
            MixProbe::Skipped => WatchdogAction::Keep,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_float(sample_rate: u32, channels: u16) -> WaveFormatInfo {
        WaveFormatInfo {
            format_tag: WAVE_FORMAT_IEEE_FLOAT,
            sample_rate,
            channels,
            bits_per_sample: 32,
            block_align: channels * 4,
            extensible: None,
        }
    }

    fn plain_pcm(sample_rate: u32, channels: u16, bits: u16) -> WaveFormatInfo {
        WaveFormatInfo {
            format_tag: WAVE_FORMAT_PCM,
            sample_rate,
            channels,
            bits_per_sample: bits,
            block_align: channels * (bits / 8),
            extensible: None,
        }
    }

    fn extensible(
        sample_rate: u32,
        channels: u16,
        bits: u16,
        subformat: u128,
        valid_bits: u16,
        channel_mask: u32,
    ) -> WaveFormatInfo {
        WaveFormatInfo {
            format_tag: WAVE_FORMAT_EXTENSIBLE,
            sample_rate,
            channels,
            bits_per_sample: bits,
            block_align: channels * (bits / 8),
            extensible: Some(ExtensibleFields {
                subformat,
                valid_bits_per_sample: valid_bits,
                channel_mask,
            }),
        }
    }

    #[test]
    fn only_followed_target_change_rebuilds() {
        assert!(should_restart_for_resolution(
            CaptureSource::CurrentDevice,
            CaptureDeviceMode::FollowMediaSource,
            true,
        ));
        assert!(!should_restart_for_resolution(
            CaptureSource::CurrentDevice,
            CaptureDeviceMode::FollowMediaSource,
            false,
        ));
        assert!(!should_restart_for_resolution(
            CaptureSource::CurrentDevice,
            CaptureDeviceMode::SystemDefault,
            true,
        ));
        assert!(!should_restart_for_resolution(
            CaptureSource::CurrentDevice,
            CaptureDeviceMode::SpecificDevice,
            true,
        ));
        assert!(!should_restart_for_resolution(
            CaptureSource::AllApplications,
            CaptureDeviceMode::FollowMediaSource,
            true,
        ));
        assert!(!should_restart_for_resolution(
            CaptureSource::MediaApplication,
            CaptureDeviceMode::FollowMediaSource,
            true,
        ));
    }

    #[test]
    fn core_formats_match_normalizes_extensible_encoding() {
        let capture = plain_float(48_000, 2);
        let extensible_float = extensible(48_000, 2, 32, MEDIASUBTYPE_IEEE_FLOAT, 32, 3);
        let extensible_pcm = extensible(48_000, 2, 32, MEDIASUBTYPE_PCM, 32, 3);
        let unknown_subformat = extensible(48_000, 2, 32, 0x9999, 32, 3);

        assert!(core_formats_match(&capture, &extensible_float));
        assert!(!core_formats_match(&capture, &extensible_pcm));
        assert!(!core_formats_match(&capture, &unknown_subformat));
        assert!(core_formats_match(
            &plain_pcm(44_100, 2, 16),
            &extensible(44_100, 2, 16, MEDIASUBTYPE_PCM, 16, 3),
        ));
    }

    #[test]
    fn format_signature_includes_extensible_subformat_valid_bits_and_channel_mask() {
        let baseline =
            create_format_signature(&extensible(48_000, 2, 32, MEDIASUBTYPE_IEEE_FLOAT, 32, 3));
        let valid_bits_changed =
            create_format_signature(&extensible(48_000, 2, 32, MEDIASUBTYPE_IEEE_FLOAT, 24, 3));
        let channel_mask_changed = create_format_signature(&extensible(
            48_000,
            2,
            32,
            MEDIASUBTYPE_IEEE_FLOAT,
            32,
            0x3F,
        ));
        let subformat_changed =
            create_format_signature(&extensible(48_000, 2, 32, MEDIASUBTYPE_PCM, 32, 3));

        assert!(!has_format_changed(&baseline, &baseline));
        assert!(has_format_changed(&baseline, &valid_bits_changed));
        assert!(has_format_changed(&baseline, &channel_mask_changed));
        assert!(has_format_changed(&baseline, &subformat_changed));
    }

    #[test]
    fn watchdog_requires_two_consecutive_mismatches_and_handles_transient_or_disabled_baseline() {
        let capture = plain_float(48_000, 2);
        let mismatched_mix = extensible(96_000, 2, 32, MEDIASUBTYPE_IEEE_FLOAT, 32, 3);
        let mut disabled = EndpointWatchdog::from_formats(&capture, Some(&mismatched_mix));
        assert!(!disabled.format_check_enabled());
        assert_eq!(
            disabled.check(Ok(DEVICE_STATE_ACTIVE), || panic!("must skip probe")),
            WatchdogAction::Keep
        );

        let mix = extensible(48_000, 2, 32, MEDIASUBTYPE_IEEE_FLOAT, 32, 3);
        let drifted =
            create_format_signature(&extensible(48_000, 2, 32, MEDIASUBTYPE_IEEE_FLOAT, 24, 3));
        let mut watchdog = EndpointWatchdog::from_formats(&capture, Some(&mix));
        assert!(watchdog.format_check_enabled());

        // 单次格式变化后紧接独占不可读，不能累计触发重建。
        assert_eq!(
            watchdog.check(Ok(DEVICE_STATE_ACTIVE), || MixProbe::Format(drifted)),
            WatchdogAction::Keep
        );
        assert_eq!(
            watchdog.check(Ok(DEVICE_STATE_ACTIVE), || MixProbe::TransientUnavailable),
            WatchdogAction::Keep
        );
        assert_eq!(
            watchdog.check(Ok(DEVICE_STATE_ACTIVE), || MixProbe::Format(drifted)),
            WatchdogAction::Keep
        );
        assert_eq!(
            watchdog.check(Ok(DEVICE_STATE_ACTIVE), || MixProbe::Format(drifted)),
            WatchdogAction::Restart(RestartReason::FormatChanged)
        );

        // 连续两次非活动状态触发 device-inactive。
        let mut state_dog = EndpointWatchdog::from_formats(&capture, None);
        assert_eq!(
            state_dog.check(Ok(2), || MixProbe::Skipped),
            WatchdogAction::Keep
        );
        assert_eq!(
            state_dog.check(Ok(DEVICE_STATE_ACTIVE), || MixProbe::Skipped),
            WatchdogAction::Keep
        );
        assert_eq!(
            state_dog.check(Ok(2), || MixProbe::Skipped),
            WatchdogAction::Keep
        );
        assert_eq!(
            state_dog.check(Ok(2), || MixProbe::Skipped),
            WatchdogAction::Restart(RestartReason::DeviceInactive)
        );

        // 连续两次状态查询失败触发 device-state-query-failed。
        let mut query_dog = EndpointWatchdog::from_formats(&capture, None);
        assert_eq!(
            query_dog.check(Err(()), || MixProbe::Skipped),
            WatchdogAction::Keep
        );
        assert_eq!(
            query_dog.check(Err(()), || MixProbe::Skipped),
            WatchdogAction::Restart(RestartReason::DeviceStateQueryFailed)
        );

        // 设备断开立即触发 device-disconnected。
        let mut disc_dog = EndpointWatchdog::from_formats(&capture, Some(&mix));
        assert_eq!(
            disc_dog.check(Ok(DEVICE_STATE_ACTIVE), || MixProbe::Disconnected),
            WatchdogAction::Restart(RestartReason::DeviceDisconnected)
        );
    }

    #[test]
    fn device_resolution_without_target_change_does_not_restart() {
        let current = Some("endpoint");
        assert!(!should_restart_for_resolution(
            CaptureSource::CurrentDevice,
            CaptureDeviceMode::FollowMediaSource,
            !same_endpoint(current, Some("ENDPOINT")),
        ));
        assert!(should_restart_for_resolution(
            CaptureSource::CurrentDevice,
            CaptureDeviceMode::FollowMediaSource,
            !same_endpoint(current, Some("other")),
        ));
        assert!(!same_endpoint(None, Some("endpoint")));
        assert!(same_endpoint(None, None));
    }
}
