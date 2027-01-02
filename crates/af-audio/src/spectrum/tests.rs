use super::*;

fn tone(sample_rate_hz: NonZeroU32, frequency_hz: f64, amplitude: f64) -> Vec<f32> {
    (0..fft_size(sample_rate_hz))
        .map(|index| {
            (amplitude
                * (TAU * frequency_hz * index as f64 / f64::from(sample_rate_hz.get())).sin())
                as f32
        })
        .collect()
}

#[test]
fn quiet_and_loud_tones_have_the_same_relative_levels() {
    let rate = NonZeroU32::new(96_000).unwrap();
    assert_eq!(fft_size(rate), 4096);
    let mut analyzer = Analyzer::new(rate, DEFAULT_BANDS);
    analyzer.push(&tone(rate, 1_000.0, 0.8), 0);
    let loud = analyzer.frame(0).to_vec();
    analyzer.reset();
    analyzer.push(&tone(rate, 1_000.0, 0.008), 1);
    let quiet = analyzer.frame(1);
    assert_eq!(quiet[11], 1.0);
    for (&loud, &quiet) in loud.iter().zip(quiet) {
        assert!((loud - quiet).abs() < 1e-5);
    }
}

#[test]
fn silence_and_discontinuity_clear_previous_samples() {
    let rate = NonZeroU32::new(48_000).unwrap();
    let mut analyzer = Analyzer::new(rate, DEFAULT_BANDS);
    let samples = tone(rate, 1_000.0, 0.8);
    analyzer.push(&samples, 1_000);
    assert_eq!(analyzer.frame(1_000)[11], 1.0);
    analyzer.push(&vec![0.0; samples.len()], 999);
    assert_eq!(analyzer.frame(1_180)[11], 1.0);
    assert!(analyzer.frame(1_181).iter().all(|&level| level == 0.0));
    analyzer.push(&samples[..32], 1_190);
    assert!(analyzer.frame(1_190).iter().all(|&level| level == 0.0));
    analyzer.push(&samples[32..], 1_200);
    assert_eq!(analyzer.frame(1_200)[11], 1.0);
    analyzer.reset();
    assert!(analyzer.frame(1_201).iter().all(|&level| level == 0.0));
}

#[test]
fn invalid_samples_and_bands_above_nyquist_are_silent() {
    let rate = NonZeroU32::new(8_000).unwrap();
    let mut analyzer = Analyzer::new(rate, MAX_BANDS + 1);
    assert_eq!(fft_size(rate), 1024);
    analyzer.push(&vec![f32::NAN; fft_size(rate)], 0);
    assert!(analyzer.frame(0).iter().all(|&level| level == 0.0));
    analyzer.push(&tone(rate, 3_000.0, 0.8), 1);
    let levels = analyzer.frame(1);
    assert_eq!(levels.len(), MAX_BANDS);
    assert!(levels.contains(&1.0));
    // 8 kHz 采样率奈奎斯特频率为 4 kHz，高于 4 kHz 的对数频段必须静音。
    let nyquist_hz = f64::from(rate.get()) * 0.5;
    let ratio = (20_000.0_f64 / 45.0).powf(1.0 / MAX_BANDS as f64);
    let first_above_nyquist = (0..MAX_BANDS)
        .find(|&i| 45.0 * ratio.powi(i as i32) >= nyquist_hz)
        .expect("log bands must exceed 4 kHz nyquist");
    assert!(
        levels[first_above_nyquist..]
            .iter()
            .all(|&level| level == 0.0)
    );
}

#[test]
fn fft_size_follows_sample_rate_within_bounds() {
    for (sample_rate, expected) in [
        (1, 1_024),
        (8_000, 1_024),
        (22_050, 1_024),
        (44_100, 2_048),
        (48_000, 2_048),
        (96_000, 4_096),
        (192_000, 8_192),
        (384_000, 8_192),
    ] {
        let rate = NonZeroU32::new(sample_rate).unwrap();
        let size = fft_size(rate);
        assert_eq!(size, expected);
        assert!((MIN_FFT_SIZE..=MAX_FFT_SIZE).contains(&size));
        assert!(size.is_power_of_two());
    }
}

#[test]
fn blackman_window_has_expected_shape_and_handles_edge_sizes() {
    assert!(blackman_window(0).is_empty());
    assert_eq!(blackman_window(1), vec![1.0]);

    let window = blackman_window(1_024);
    assert_eq!(window.len(), 1_024);
    assert!(window[0].abs() < 1e-12);
    assert!(window[window.len() - 1].abs() < 1e-12);
    assert!((window[512] - 1.0).abs() < 1e-3);
    assert!(window.iter().all(|value| value.is_finite()));
    for index in 1..window.len() / 2 {
        assert!((window[index] - window[window.len() - 1 - index]).abs() < 1e-12);
    }
}

#[test]
fn high_sample_rate_analyzer_uses_8192_fft_with_blackman_window() {
    let rate = NonZeroU32::new(192_000).unwrap();
    assert_eq!(fft_size(rate), 8_192);
    let mut analyzer = Analyzer::new(rate, DEFAULT_BANDS);
    analyzer.push(&tone(rate, 1_000.0, 0.8), 0);
    let levels = analyzer.frame(0);
    assert_eq!(levels[11], 1.0);
}

#[test]
fn visible_40db_window_separates_peak_and_preserves_quiet_band() {
    let rate = NonZeroU32::new(48_000).unwrap();
    let mut analyzer = Analyzer::new(rate, DEFAULT_BANDS);
    assert_eq!(DEFAULT_BANDS, 22);
    let n = fft_size(rate);
    // 合成强主频（~100Hz 0 dB）、次频（~1kHz -12 dB）、弱频（~6kHz -22 dB）的流行乐动态分布。
    let mixed: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / f64::from(rate.get());
            (0.65 * (TAU * 100.0 * t).sin()
                + 0.16 * (TAU * 1_000.0 * t).sin()
                + 0.05 * (TAU * 6_000.0 * t).sin()) as f32
        })
        .collect();
    analyzer.push(&mixed, 0);
    let levels = analyzer.frame(0);
    let peak = levels.iter().copied().fold(0.0_f32, f32::max);
    let mid = levels[11];
    let quiet = levels[17];
    assert!(peak >= 0.99, "expected peak near 1.0, got {peak}");
    assert!(
        mid > quiet + 0.08,
        "expected clear separation between mid ({mid}) and quiet ({quiet})"
    );
    assert!(
        quiet > 0.0 && quiet < 0.65,
        "expected weak band to stay visible but attenuated in 40dB window, got {quiet}"
    );

    // 验证相对参考电平 -35 dB 的弱频段在 40 dB 窗口内仍大于 0.0（理论值约 0.125）。
    analyzer.reset();
    analyzer.push(&tone(rate, 1_000.0, 0.8), 0);
    assert_eq!(analyzer.frame(0)[11], 1.0);
    let minus_35db_amp = 0.8 * 10_f64.powf(-35.0 / 20.0);
    analyzer.push(&tone(rate, 1_000.0, minus_35db_amp), 0);
    let quiet_band = analyzer.frame(0)[11];
    assert!(
        quiet_band > 0.0 && (quiet_band - 0.125).abs() < 0.01,
        "expected -35 dB band ~0.125 (> 0.0) in 40 dB window, got {quiet_band}"
    );
}

#[test]
fn agc_decay_12db_per_sec_recovers_after_300ms() {
    let rate = NonZeroU32::new(48_000).unwrap();
    let n = fft_size(rate);

    let mut immediate = Analyzer::new(rate, DEFAULT_BANDS);
    immediate.push(&tone(rate, 100.0, 0.8), 0);
    let _ = immediate.frame(0);
    immediate.push(&tone(rate, 100.0, 0.2), 0);
    let level_0ms = immediate.frame(0).iter().copied().fold(0.0_f32, f32::max);

    let mut decayed = Analyzer::new(rate, DEFAULT_BANDS);
    // 强鼓点参考电平（t = 0）
    decayed.push(&tone(rate, 100.0, 0.8), 0);
    let _ = decayed.frame(0);
    // 鼓点后 300ms 弱拍（幅度低 12 dB）：12 dB/s 衰减 3.6 dB，电平应快速回升。
    decayed.push(&vec![0.0; n], 150);
    decayed.push(&tone(rate, 100.0, 0.2), 300);
    let level_300ms = decayed.frame(300).iter().copied().fold(0.0_f32, f32::max);
    assert!(
        level_300ms > level_0ms + 0.07,
        "expected fast 300ms AGC recovery: 0ms={level_0ms}, 300ms={level_300ms}"
    );
    assert!(
        level_300ms > 0.76 && level_300ms < 0.83,
        "expected ~0.79 after 300ms with 12 dB/s AGC decay in 40 dB window, got {level_300ms}"
    );
}

#[test]
fn analyzer_supports_48_bands_and_clamps_above_max_bands() {
    assert_eq!(MAX_BANDS, 48);
    let rate = NonZeroU32::new(48_000).unwrap();

    let mut analyzer_48 = Analyzer::new(rate, 48);
    analyzer_48.push(&tone(rate, 1_000.0, 0.8), 0);
    let levels_48 = analyzer_48.frame(0);
    assert_eq!(levels_48.len(), 48);
    assert!(levels_48.contains(&1.0));

    let mut analyzer_49 = Analyzer::new(rate, 49);
    analyzer_49.push(&tone(rate, 1_000.0, 0.8), 0);
    let levels_49 = analyzer_49.frame(0);
    assert_eq!(levels_49.len(), 48);
    assert_eq!(levels_48, levels_49);
}
