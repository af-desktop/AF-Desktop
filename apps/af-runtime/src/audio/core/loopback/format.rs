use std::num::NonZeroU32;
use std::ptr::NonNull;

use af_audio::spectrum::reconcile::{
    ExtensibleFields, MEDIASUBTYPE_IEEE_FLOAT, MEDIASUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE,
    WAVE_FORMAT_IEEE_FLOAT, WAVE_FORMAT_PCM, WaveFormatInfo,
};
use windows::Win32::Foundation::{E_INVALIDARG, E_POINTER};
use windows::Win32::Media::Audio::{IAudioClient, WAVEFORMATEX, WAVEFORMATEXTENSIBLE};
use windows::Win32::System::Com::CoTaskMemFree;
#[cfg(test)]
use windows::core::GUID;
use windows::core::Result;

const PCM: u16 = WAVE_FORMAT_PCM;
const IEEE_FLOAT: u16 = WAVE_FORMAT_IEEE_FLOAT;
const EXTENSIBLE: u16 = WAVE_FORMAT_EXTENSIBLE;
#[cfg(test)]
const PCM_SUBFORMAT: GUID = GUID::from_u128(MEDIASUBTYPE_PCM);
#[cfg(test)]
const FLOAT_SUBFORMAT: GUID = GUID::from_u128(MEDIASUBTYPE_IEEE_FLOAT);

pub(super) struct MixFormat(NonNull<WAVEFORMATEX>);

impl MixFormat {
    pub(super) fn read(client: &IAudioClient) -> Result<Self> {
        // SAFETY: 客户端属于当前 MTA。成功时返回调用方拥有的任务分配器缓冲区。
        let format = unsafe { client.GetMixFormat()? };
        Ok(Self(NonNull::new(format).ok_or(E_POINTER)?))
    }

    pub(super) fn as_ptr(&self) -> *const WAVEFORMATEX {
        self.0.as_ptr()
    }

    pub(super) fn wave_info(&self) -> Result<WaveFormatInfo> {
        // SAFETY: 本守卫独占 GetMixFormat 返回的完整 WAVEFORMATEX / WAVEFORMATEXTENSIBLE 缓冲区。
        unsafe { read_wave_info(self.0.as_ptr()) }
    }

    pub(super) fn decode(&self) -> Result<Format> {
        let info = self.wave_info()?;
        let (tag, valid_bits) = match info.extensible {
            Some(extensible) => {
                let tag = match extensible.subformat {
                    MEDIASUBTYPE_PCM => PCM,
                    MEDIASUBTYPE_IEEE_FLOAT => IEEE_FLOAT,
                    _ => return Err(E_INVALIDARG.into()),
                };
                (tag, extensible.valid_bits_per_sample)
            }
            None => (info.format_tag, info.bits_per_sample),
        };
        Format::from_info(info, tag, valid_bits)
    }
}

/// 从只读 `WAVEFORMATEX`（以及校验过 `cbSize` 的 `WAVEFORMATEXTENSIBLE`）提取格式描述符。
///
/// # Safety
/// `ptr` 若非空，必须指向完整的 `WAVEFORMATEX`；当 `wFormatTag == EXTENSIBLE` 且 `cbSize` 覆盖扩展部分时，
/// 还必须指向完整的 `WAVEFORMATEXTENSIBLE`。
unsafe fn read_wave_info(ptr: *const WAVEFORMATEX) -> Result<WaveFormatInfo> {
    if ptr.is_null() {
        return Err(E_POINTER.into());
    }
    // SAFETY: 调用方保证 ptr 指向有效的 WAVEFORMATEX（字节对齐）。
    let base = unsafe { *ptr };
    let extensible = if base.wFormatTag == EXTENSIBLE {
        if usize::from(base.cbSize)
            < std::mem::size_of::<WAVEFORMATEXTENSIBLE>() - std::mem::size_of::<WAVEFORMATEX>()
        {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: 扩展标志和 cbSize 确认缓冲区包含所需的 WAVEFORMATEXTENSIBLE 扩展字段。
        let extended = unsafe { *ptr.cast::<WAVEFORMATEXTENSIBLE>() };
        let subformat = extended.SubFormat;
        Some(ExtensibleFields {
            subformat: subformat.to_u128(),
            // SAFETY: PCM 和浮点格式的扩展字段表示有效采样位数。
            valid_bits_per_sample: unsafe { extended.Samples.wValidBitsPerSample },
            channel_mask: extended.dwChannelMask,
        })
    } else {
        None
    };
    Ok(WaveFormatInfo {
        format_tag: base.wFormatTag,
        sample_rate: base.nSamplesPerSec,
        channels: base.nChannels,
        bits_per_sample: base.wBitsPerSample,
        block_align: base.nBlockAlign,
        extensible,
    })
}

impl Drop for MixFormat {
    fn drop(&mut self) {
        // SAFETY: 本守卫独占 GetMixFormat 返回的内存。
        unsafe { CoTaskMemFree(Some(self.0.as_ptr().cast())) };
    }
}

#[derive(Clone, Copy)]
enum Sample {
    U8,
    I16,
    I24,
    I32,
    F32,
    F64,
}

impl Sample {
    fn width(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    fn decode(self, bytes: &[u8]) -> f64 {
        match self {
            Self::U8 => (f64::from(bytes[0]) - 128.0) / 128.0,
            Self::I16 => f64::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0,
            // 左移到 i32 的最高 24 位，保留符号和归一化比例。
            Self::I24 => {
                f64::from(i32::from_le_bytes([0, bytes[0], bytes[1], bytes[2]])) / 2_147_483_648.0
            }
            Self::I32 => f64::from(i32::from_le_bytes(bytes.try_into().unwrap())) / 2_147_483_648.0,
            Self::F32 => f64::from(f32::from_le_bytes(bytes.try_into().unwrap())),
            Self::F64 => f64::from_le_bytes(bytes.try_into().unwrap()),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Format {
    pub rate: NonZeroU32,
    pub frame_bytes: usize,
    channels: u16,
    sample: Sample,
}

impl Format {
    pub(super) fn process_float() -> (WAVEFORMATEX, Self) {
        // 浮点采集避免将 16 位转换的底噪归一化为可见频谱。
        const RATE: u32 = 44_100;
        const CHANNELS: u16 = 2;
        const FRAME_BYTES: u16 = 8;
        let wave = WAVEFORMATEX {
            wFormatTag: IEEE_FLOAT,
            nChannels: CHANNELS,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * u32::from(FRAME_BYTES),
            nBlockAlign: FRAME_BYTES,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let format = Self {
            rate: NonZeroU32::new(RATE).unwrap(),
            frame_bytes: usize::from(FRAME_BYTES),
            channels: CHANNELS,
            sample: Sample::F32,
        };
        (wave, format)
    }

    fn from_info(info: WaveFormatInfo, tag: u16, valid_bits: u16) -> Result<Self> {
        let channels = info.channels;
        let bits = info.bits_per_sample;
        if !(1..=32).contains(&channels)
            || !(1..=bits).contains(&valid_bits)
            || (tag == IEEE_FLOAT && valid_bits != bits)
        {
            return Err(E_INVALIDARG.into());
        }
        let sample = match (tag, bits) {
            (PCM, 8) => Sample::U8,
            (PCM, 16) => Sample::I16,
            (PCM, 24) => Sample::I24,
            (PCM, 32) => Sample::I32,
            (IEEE_FLOAT, 32) => Sample::F32,
            (IEEE_FLOAT, 64) => Sample::F64,
            _ => return Err(E_INVALIDARG.into()),
        };
        let rate = NonZeroU32::new(info.sample_rate).ok_or(E_INVALIDARG)?;
        let frame_bytes = usize::from(info.block_align);
        if frame_bytes != sample.width() * usize::from(channels) {
            return Err(E_INVALIDARG.into());
        }
        Ok(Self {
            rate,
            frame_bytes,
            channels,
            sample,
        })
    }

    pub(super) fn mono(self, bytes: &[u8], samples: &mut Vec<f32>) {
        samples.clear();
        for frame in bytes.chunks_exact(self.frame_bytes) {
            let sum: f64 = frame
                .chunks_exact(self.sample.width())
                .map(|bytes| self.sample.decode(bytes))
                .filter(|sample| sample.is_finite())
                .map(|sample| sample.clamp(-1.0, 1.0))
                .sum();
            samples.push((sum / f64::from(self.channels)) as f32);
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0;

    use super::*;

    fn stereo(bits: u16, block_align: u16) -> WaveFormatInfo {
        WaveFormatInfo {
            format_tag: PCM,
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: bits,
            block_align,
            extensible: None,
        }
    }

    #[test]
    fn mixes_pcm_with_sign_and_container_alignment() {
        let mut mono = Vec::new();
        Format::from_info(stereo(24, 6), PCM, 24)
            .unwrap()
            .mono(&[0, 0, 0x80, 0, 0, 0x40], &mut mono);
        assert_eq!(mono, [-0.25]);
        Format::from_info(stereo(32, 8), PCM, 24)
            .unwrap()
            .mono(&[0, 0, 0, 0x80, 0, 0, 0, 0x40], &mut mono);
        assert_eq!(mono, [-0.25]);
    }

    #[test]
    fn nonfinite_float_channels_are_silent_and_invalid_formats_fail() {
        let mut mono = Vec::new();
        let bytes = [f32::NAN.to_le_bytes(), 0.5_f32.to_le_bytes()].concat();
        Format::from_info(stereo(32, 8), IEEE_FLOAT, 32)
            .unwrap()
            .mono(&bytes, &mut mono);
        assert_eq!(mono, [0.25]);
        assert!(Format::from_info(stereo(32, 4), IEEE_FLOAT, 32).is_err());
        assert!(Format::from_info(stereo(32, 8), IEEE_FLOAT, 24).is_err());
    }

    #[test]
    fn wave_info_extracts_extensible_fields_and_rejects_truncated_header() {
        let extensible = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: EXTENSIBLE,
                nChannels: 2,
                nSamplesPerSec: 96_000,
                nAvgBytesPerSec: 96_000 * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: (std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
                    - std::mem::size_of::<WAVEFORMATEX>()) as u16,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: 24,
            },
            dwChannelMask: 0x3,
            SubFormat: FLOAT_SUBFORMAT,
        };
        // SAFETY: extensible 为栈上完整的 WAVEFORMATEXTENSIBLE 结构。
        let info = unsafe { read_wave_info(&raw const extensible.Format) }.unwrap();
        assert_eq!(info.format_tag, EXTENSIBLE);
        assert_eq!(info.sample_rate, 96_000);
        assert_eq!(
            info.extensible,
            Some(ExtensibleFields {
                subformat: MEDIASUBTYPE_IEEE_FLOAT,
                valid_bits_per_sample: 24,
                channel_mask: 0x3,
            })
        );
        assert_eq!(PCM_SUBFORMAT.to_u128(), MEDIASUBTYPE_PCM);

        let truncated = WAVEFORMATEX {
            wFormatTag: EXTENSIBLE,
            cbSize: 4,
            ..Default::default()
        };
        // SAFETY: truncated 为栈上有效的 WAVEFORMATEX，read_wave_info 在解引用扩展字段前检查 cbSize。
        assert!(unsafe { read_wave_info(&raw const truncated) }.is_err());
    }
}
