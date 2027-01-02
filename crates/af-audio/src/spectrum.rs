//! 从有时间戳的单声道采样计算对数频段和相对电平。

use std::f64::consts::TAU;
use std::num::NonZeroU32;
use std::sync::Arc;

use rustfft::{Fft, FftPlanner, num_complex::Complex};

pub mod presentation;
pub mod reconcile;

pub const MIN_BANDS: usize = 9;
pub const MAX_BANDS: usize = 48;
pub const DEFAULT_BANDS: usize = 22;
pub const MIN_FFT_SIZE: usize = 1_024;
/// 192 kHz 设备用 8192 点可把 bin 宽压到约 23 Hz，避免低频柱挤在同一个 bin。
pub const MAX_FFT_SIZE: usize = 8_192;
const TARGET_BIN_WIDTH_HZ: u32 = 40;
const MIN_FREQUENCY_HZ: f64 = 45.0;
const MAX_FREQUENCY_HZ: f64 = 20_000.0;
const MAX_PACKET_AGE_MS: u64 = 180;
const REFERENCE_DECAY_DB_PER_SEC: f64 = 12.0;
const MIN_REFERENCE: f64 = 1e-7;
const VISIBLE_RANGE_DB: f64 = 40.0;

/// 以采样率为输入，选择窗口内可用的二次幂长度。
pub fn fft_size(sample_rate_hz: NonZeroU32) -> usize {
    let desired = sample_rate_hz.get().div_ceil(TARGET_BIN_WIDTH_HZ) as usize;
    desired
        .clamp(MIN_FFT_SIZE, MAX_FFT_SIZE)
        .next_power_of_two()
}

/// 生成 Blackman 窗。相比 Hann 窗拥有更低旁瓣，可减少低频旁瓣泄露。
pub fn blackman_window(fft_size: usize) -> Vec<f64> {
    if fft_size == 0 {
        return Vec::new();
    }
    if fft_size == 1 {
        return vec![1.0];
    }
    (0..fft_size)
        .map(|index| {
            let phase = TAU * index as f64 / (fft_size - 1) as f64;
            0.42 - 0.5 * phase.cos() + 0.08 * (2.0 * phase).cos()
        })
        .collect()
}

struct Band {
    low_hz: f64,
    high_hz: f64,
    power_gain: f64,
}

/// 单个采集代际的分析器，重复使用 FFT、采样和电平缓冲区。
pub struct Analyzer {
    sample_rate_hz: f64,
    fft: Arc<dyn Fft<f64>>,
    ring: Vec<f32>,
    next_sample: usize,
    sample_count: usize,
    last_packet_ms: Option<u64>,
    last_frame_ms: Option<u64>,
    reference: f64,
    window: Vec<f64>,
    transform: Vec<Complex<f64>>,
    scratch: Vec<Complex<f64>>,
    power: Vec<f64>,
    bands: Vec<Band>,
    magnitudes: Vec<f64>,
    levels: Vec<f32>,
}

impl Analyzer {
    /// 按设备混音格式和柱数准备缓冲。柱数限于设置支持的范围。
    pub fn new(sample_rate_hz: NonZeroU32, band_count: usize) -> Self {
        let size = fft_size(sample_rate_hz);
        let fft = FftPlanner::new().plan_fft_forward(size);
        let scratch = vec![Complex::default(); fft.get_inplace_scratch_len()];
        let window = blackman_window(size);
        let count = band_count.clamp(MIN_BANDS, MAX_BANDS);
        let ratio = (MAX_FREQUENCY_HZ / MIN_FREQUENCY_HZ).powf(1.0 / count as f64);
        let bands = (0..count)
            .map(|index| {
                let low_hz = MIN_FREQUENCY_HZ * ratio.powi(index as i32);
                let high_hz = if index + 1 == count {
                    MAX_FREQUENCY_HZ
                } else {
                    MIN_FREQUENCY_HZ * ratio.powi(index as i32 + 1)
                };
                let center_hz = (low_hz * high_hz).sqrt();
                Band {
                    low_hz,
                    high_hz,
                    power_gain: 10_f64.powf(0.3 * (center_hz / 1000.0).log2()),
                }
            })
            .collect();
        Self {
            sample_rate_hz: f64::from(sample_rate_hz.get()),
            fft,
            ring: vec![0.0; size],
            next_sample: 0,
            sample_count: 0,
            last_packet_ms: None,
            last_frame_ms: None,
            reference: 0.0,
            window,
            transform: vec![Complex::default(); size],
            scratch,
            power: vec![0.0; size / 2 + 1],
            bands,
            magnitudes: vec![0.0; count],
            levels: vec![0.0; count],
        }
    }

    /// 清除旧端点、静音或采集间断前的样本和相对参考。
    pub fn reset(&mut self) {
        self.next_sample = 0;
        self.sample_count = 0;
        self.last_packet_ms = None;
        self.last_frame_ms = None;
        self.reference = 0.0;
        self.levels.fill(0.0);
    }

    /// 写入单声道样本。采集时间按单调时钟递增，较旧数据不覆盖较新数据。
    pub fn push(&mut self, samples: &[f32], captured_at_ms: u64) {
        if samples.is_empty()
            || self
                .last_packet_ms
                .is_some_and(|last| last > captured_at_ms)
        {
            return;
        }
        if self
            .last_packet_ms
            .is_some_and(|last| captured_at_ms - last > MAX_PACKET_AGE_MS)
        {
            self.reset();
        }
        let size = self.ring.len();
        let samples = &samples[samples.len().saturating_sub(size)..];
        for &sample in samples {
            self.ring[self.next_sample] = if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            self.next_sample = (self.next_sample + 1) % size;
        }
        self.sample_count = (self.sample_count + samples.len()).min(size);
        self.last_packet_ms = Some(captured_at_ms);
    }

    /// 读取当前归一化频段。窗口未填满或超过 180 毫秒无数据时返回静音。
    pub fn frame(&mut self, now_ms: u64) -> &[f32] {
        let last = self.last_frame_ms.unwrap_or(now_ms);
        let now_ms = now_ms.max(last);
        self.last_frame_ms = Some(now_ms);
        let elapsed_s = (now_ms - last) as f64 / 1000.0;
        let reference =
            self.reference * 10_f64.powf(-REFERENCE_DECAY_DB_PER_SEC * elapsed_s / 20.0);
        let size = self.ring.len();
        let fresh = self
            .last_packet_ms
            .and_then(|captured| now_ms.checked_sub(captured))
            .is_some_and(|age| age <= MAX_PACKET_AGE_MS);
        if self.sample_count < size || !fresh {
            self.levels.fill(0.0);
            self.reference = reference;
            return &self.levels;
        }

        let (older, newer) = self.ring.split_at(self.next_sample);
        for ((bin, &sample), &window) in self
            .transform
            .iter_mut()
            .zip(newer.iter().chain(older))
            .zip(&self.window)
        {
            *bin = Complex::new(f64::from(sample) * window, 0.0);
        }
        self.fft
            .process_with_scratch(&mut self.transform, &mut self.scratch);
        // 最后一格保持零，作为插值的 Nyquist 上界。
        for (power, bin) in self.power.iter_mut().zip(&self.transform[..size / 2]) {
            *power = bin.norm_sqr();
        }
        let bin_width_hz = self.sample_rate_hz / size as f64;
        let nyquist_hz = self.sample_rate_hz / 2.0;
        let normalization = 2.0 / size as f64;
        for (magnitude, band) in self.magnitudes.iter_mut().zip(&self.bands) {
            let power = if band.low_hz < nyquist_hz {
                mean_power(
                    &self.power,
                    bin_width_hz,
                    band.low_hz,
                    band.high_hz.min(nyquist_hz),
                )
            } else {
                0.0
            };
            *magnitude = normalization * (power * band.power_gain).sqrt();
        }
        let peak = self.magnitudes.iter().copied().fold(reference, f64::max);
        self.reference = if peak < MIN_REFERENCE { 0.0 } else { peak };
        for (level, &magnitude) in self.levels.iter_mut().zip(&self.magnitudes) {
            *level = if magnitude > 0.0 && self.reference > 0.0 {
                let db = 20.0 * (magnitude / self.reference).log10();
                (1.0 + db / VISIBLE_RANGE_DB).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
        }
        &self.levels
    }
}

fn mean_power(power: &[f64], width_hz: f64, low_hz: f64, high_hz: f64) -> f64 {
    let end = (power.len() - 1) as f64;
    let start = (low_hz / width_hz - 0.5).clamp(0.0, end);
    let stop = (high_hz / width_hz - 0.5).clamp(0.0, end);
    // 半个 bin 以内插值，避免窄频段直接复用相邻频段的读数。
    let intervals = ((stop - start) * 2.0).ceil().max(1.0) as usize;
    let mut sum = 0.0;
    for index in 0..=intervals {
        let position = start + (stop - start) * index as f64 / intervals as f64;
        let lower = position.floor() as usize;
        let upper = (lower + 1).min(power.len() - 1);
        sum += power[lower] + (power[upper] - power[lower]) * (position - lower as f64);
    }
    sum / (intervals + 1) as f64
}

#[cfg(test)]
mod tests;
