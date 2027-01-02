//! 纯 Rust 合成清脆双音风铃/木琴计时完成提示音（零外部音频资产体积负担）。

use std::f32::consts::TAU;

const SAMPLE_RATE: u32 = 44_100;
const CHANNELS: u16 = 1;
const BITS_PER_SAMPLE: u16 = 16;
const DURATION_SECS: f32 = 0.72;
const PEAK_AMPLITUDE: f32 = 0.34;
const ATTACK_SECS: f32 = 0.004;

// E6 -> B6 清脆五度双音木琴/风铃
const NOTE_ONE_FREQ: f32 = 1_318.51;
const NOTE_ONE_START: f32 = 0.0;
const NOTE_ONE_DECAY: f32 = 7.5;

const NOTE_TWO_FREQ: f32 = 1_975.53;
const NOTE_TWO_START: f32 = 0.15;
const NOTE_TWO_DECAY: f32 = 6.2;

fn chime_tone(t: f32, start: f32, freq: f32, decay: f32) -> f32 {
    let dt = t - start;
    if dt < 0.0 {
        return 0.0;
    }
    let attack = (dt / ATTACK_SECS).min(1.0);
    let env = attack * (-decay * dt).exp();
    let fundamental = (TAU * freq * dt).sin();
    // 柔泛音（2x/3x 衰减更快）营造清脆风铃/木琴质感
    let harmonic2 = 0.24 * (TAU * freq * 2.0 * dt).sin() * (-decay * 1.45 * dt).exp();
    let harmonic3 = 0.08 * (TAU * freq * 3.0 * dt).sin() * (-decay * 2.1 * dt).exp();
    env * (fundamental + harmonic2 + harmonic3)
}

/// 合成 44.1kHz 16-bit signed mono PCM RIFF/WAVE 双音风铃提示音字节流。
pub fn synthesize_completion_chime_wav() -> Vec<u8> {
    let num_samples = (SAMPLE_RATE as f32 * DURATION_SECS).round() as usize;
    let data_bytes = num_samples * 2;
    let mut wav = Vec::with_capacity(44 + data_bytes);

    let byte_rate = SAMPLE_RATE * u32::from(CHANNELS) * u32::from(BITS_PER_SAMPLE) / 8;
    let block_align = CHANNELS * BITS_PER_SAMPLE / 8;

    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_bytes as u32).to_le_bytes());

    let mut raw = Vec::with_capacity(num_samples);
    let mut max_abs = 0.0_f32;
    for i in 0..num_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        let t_rem = ((DURATION_SECS - t) / 0.08).clamp(0.0, 1.0);
        let tail_fade = t_rem * t_rem;
        let sample = (chime_tone(t, NOTE_ONE_START, NOTE_ONE_FREQ, NOTE_ONE_DECAY)
            + chime_tone(t, NOTE_TWO_START, NOTE_TWO_FREQ, NOTE_TWO_DECAY))
            * tail_fade;
        max_abs = max_abs.max(sample.abs());
        raw.push(sample);
    }

    let gain = if max_abs > 1e-6 {
        (PEAK_AMPLITUDE / max_abs).min(PEAK_AMPLITUDE)
    } else {
        0.0
    };
    for sample in raw {
        let scaled = (sample * gain).clamp(-1.0, 1.0);
        let pcm = (scaled * f32::from(i16::MAX)).round() as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesized_chime_wav_has_valid_header_headroom_and_clean_decay() {
        let wav = synthesize_completion_chime_wav();
        assert!(wav.len() > 44);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(
            u32::from_le_bytes(wav[24..28].try_into().unwrap()),
            SAMPLE_RATE
        );
        assert_eq!(
            u16::from_le_bytes(wav[22..24].try_into().unwrap()),
            CHANNELS
        );
        assert_eq!(
            u16::from_le_bytes(wav[34..36].try_into().unwrap()),
            BITS_PER_SAMPLE
        );
        assert_eq!(&wav[36..40], b"data");

        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(wav.len(), 44 + data_len);
        assert_eq!(
            u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize,
            36 + data_len
        );
        assert_eq!(data_len % 2, 0);

        let samples: Vec<i16> = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        // 非静音且留足防削波余量（<= 0.40 full scale）
        assert!(peak > 2_000, "chime too quiet: {peak}");
        assert!(peak <= 13_108, "chime too loud: {peak}");
        // 尾部最后 10ms 自然衰减至接近静音
        let tail_start = samples.len().saturating_sub((SAMPLE_RATE / 100) as usize);
        let tail_peak = samples[tail_start..]
            .iter()
            .map(|s| s.unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(
            tail_peak < 32,
            "chime tail did not fade cleanly: {tail_peak}"
        );
    }
}
