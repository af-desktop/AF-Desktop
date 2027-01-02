use std::time::Duration;

use af_render::{Frame, Rect};
use af_skin::{BuiltinSkinId, Hct};

use super::*;

fn demo_bands(count: usize, phase: f32) -> Vec<f32> {
    use std::f32::consts::PI;

    (0..count)
        .map(|i| {
            let u = i as f32 / count.max(1) as f32;
            (0.2 + 0.7 * (u * PI).sin() * (0.6 + 0.4 * (i as f32 + phase).sin())).clamp(0.0, 1.0)
        })
        .collect()
}

#[test]
fn soft_limit_preserves_linear_region_and_compresses_overflow() {
    assert_eq!(soft_limit_spectrum_level(-1.0), 0.0);
    assert_eq!(soft_limit_spectrum_level(f32::NAN), 0.0);
    assert_eq!(soft_limit_spectrum_level(0.0), 0.0);
    assert!((soft_limit_spectrum_level(0.5) - 0.5).abs() < 1e-6);
    assert!((soft_limit_spectrum_level(0.85) - 0.85).abs() < 1e-6);
    let high = soft_limit_spectrum_level(1.2);
    let very_high = soft_limit_spectrum_level(4.0);
    assert!(high > 0.85 && high < very_high && very_high <= 1.0);
    assert_eq!(soft_limit_spectrum_level(f32::INFINITY), 0.0);
}

#[test]
fn shape_spectrum_level_widens_pop_music_dynamic_contrast_without_walling_100_percent() {
    assert_eq!(shape_spectrum_level(-0.5, 100), 0.0);
    assert_eq!(shape_spectrum_level(f32::NAN, 100), 0.0);
    assert!((shape_spectrum_level(1.0, 100) - 1.0).abs() < 1e-5);
    assert!((shape_spectrum_level(0.98, 100) - 0.98_f32.powf(1.50)).abs() < 1e-5);

    // 模拟高响度流行乐（原始相对 dB 归一化值普遍挤在 0.42..=0.98）
    let pop_raw = [0.42_f32, 0.55, 0.68, 0.84, 0.98, 0.60, 0.45];
    let shaped: Vec<f32> = pop_raw
        .iter()
        .map(|&v| shape_spectrum_level(v, 100))
        .collect();
    let max_v = shaped.iter().copied().fold(0.0_f32, f32::max);
    let min_v = shaped.iter().copied().fold(1.0_f32, f32::min);
    assert!(max_v >= 0.94, "expected strong peak >= 0.94, got {max_v}");
    assert!(min_v <= 0.28, "expected weak valley <= 0.28, got {min_v}");
    assert!(
        max_v - min_v >= 0.68,
        "expected dynamic spread >= 0.68, got {}",
        max_v - min_v
    );
    // 高灵敏度（200%）应平滑压顶不超过 1.0。
    let boosted = shape_spectrum_level(0.95, 200);
    assert!(boosted > 0.92 && boosted <= 1.0, "boosted={boosted}");
}

#[test]
fn spectrum_state_asymmetric_damping_gravity_peak_and_zero_fps_idle() {
    assert_eq!(SpectrumState::new(3).band_count(), MIN_BANDS);
    assert_eq!(SpectrumState::new(64).band_count(), MAX_BANDS);

    let mut state = SpectrumState::new(22);
    assert!(state.is_idle());
    assert!(!state.update(&[0.0; 22], 0.016, false));
    assert_eq!(state.wave_phase(), 0.0);
    assert_eq!(state.onset_flux(), 0.0);

    let active = vec![0.8; 22];
    assert!(state.update(&active, 0.016, true));
    let first_step = state.levels()[0];
    assert!(first_step > 0.3 && first_step < 0.8);
    assert!(state.onset_flux() > 0.2, "expected kick flux surge");
    let phase_after_kick = state.wave_phase();
    assert!(
        phase_after_kick > 0.0,
        "expected audio-driven phase advance"
    );
    for _ in 0..10 {
        assert!(state.update(&active, 0.016, true));
    }
    assert!(state.levels()[0] > 0.78);
    let peak_top = state.peaks()[0];
    assert!((peak_top - state.levels()[0]).abs() < 1e-5);

    assert!(state.update(&active, 0.016, false));
    let release_drop = peak_top - state.levels()[0];
    assert!(release_drop > 0.0 && release_drop < first_step);
    assert_eq!(state.peaks()[0], peak_top);

    for _ in 0..20 {
        assert!(state.update(&[], 0.016, false));
    }
    let p_a = state.peaks()[0];
    assert!(state.update(&[], 0.02, false));
    let p_b = state.peaks()[0];
    assert!(state.update(&[], 0.02, false));
    let p_c = state.peaks()[0];
    let d1 = p_a - p_b;
    let d2 = p_b - p_c;
    assert!(
        d1 > 0.0 && d2 > d1 - 1e-4,
        "expected gravity acceleration: d1={d1}, d2={d2}"
    );

    let mut still_running = true;
    for _ in 0..42 {
        still_running = state.update(&[], 0.02, false);
        if !still_running {
            break;
        }
    }
    assert!(
        !still_running,
        "paused spectrum should settle and stop frames within 0.84s"
    );
    assert!(state.is_idle());
    let settled_phase = state.wave_phase();
    assert!(!state.update(&[0.0; 22], 0.016, true));
    assert_eq!(
        state.wave_phase(),
        settled_phase,
        "wave_phase must stay frozen during silence"
    );
}

#[test]
fn tuned_single_stage_ballistics_attack_and_release_fast() {
    let mut state = SpectrumState::new(22);
    let loud = vec![0.95_f32; 22];
    state.update(&loud, 0.016, true);
    assert!(
        state.levels()[0] > 0.59,
        "expected crisp 16ms attack > 0.59 with tau=16ms, got {}",
        state.levels()[0]
    );
    for _ in 0..9 {
        state.update(&loud, 0.016, true);
    }
    assert!(state.levels()[0] >= 0.90, "level={}", state.levels()[0]);
    for _ in 0..9 {
        state.update(&[0.0; 22], 0.016, true);
    }
    assert!(
        state.levels()[0] < 0.12,
        "expected crisp drop < 0.12 within ~144ms, got {}",
        state.levels()[0]
    );
}

#[test]
fn spectrum_color_mode_defaults_to_accent_and_clamps_tone_appropriately() {
    assert_eq!(SpectrumColorMode::default(), SpectrumColorMode::Accent);
    let bands = demo_bands(22, 0.2);
    let view = SpectrumView::new(
        Rect::new(0.0, 0.0, 100.0, 36.0),
        SpectrumKind::Bars,
        &bands,
        true,
    );
    assert_eq!(view.color_mode, SpectrumColorMode::Accent);

    let mono_view = view.color_mode(SpectrumColorMode::Monochrome);
    assert_eq!(mono_view.color_mode, SpectrumColorMode::Monochrome);

    let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let light = Skin::builtin(BuiltinSkinId::LightMinimal);
    let hc = Skin::builtin(BuiltinSkinId::HighContrast);

    assert_eq!(mono_view.spectrum_base_color(&dark), dark.colors.foreground);
    assert_eq!(
        mono_view.spectrum_base_color(&light),
        light.colors.foreground
    );
    assert_eq!(view.spectrum_base_color(&hc), hc.colors.foreground);
    assert_eq!(mono_view.spectrum_base_color(&hc), hc.colors.foreground);

    let dark_accent = Hct::from_rgba(view.spectrum_base_color(&dark));
    assert!(
        dark_accent.tone >= 67.5,
        "expected dark accent tone >= 68, got {}",
        dark_accent.tone
    );
    let light_accent = Hct::from_rgba(view.spectrum_base_color(&light));
    assert!(
        light_accent.tone <= 44.5,
        "expected light accent tone <= 44, got {}",
        light_accent.tone
    );
}

#[test]
fn vfd_segment_and_matrix_follow_accent_palette_and_monochrome_peak() {
    let mut green_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    green_skin.apply_accent_seed([16, 124, 16, 255]);
    let mut blue_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    blue_skin.apply_accent_seed([0, 120, 212, 255]);
    let light_skin = Skin::builtin(BuiltinSkinId::LightMinimal);

    let g_vfd = super::styles::vfd_zone_palette(SpectrumColorMode::Accent, &green_skin);
    let b_vfd = super::styles::vfd_zone_palette(SpectrumColorMode::Accent, &blue_skin);
    assert_ne!(g_vfd.0, b_vfd.0);
    assert_ne!(g_vfd.1, b_vfd.1);
    assert_ne!(g_vfd.2, b_vfd.2);
    assert_eq!(g_vfd.2, green_skin.accent_palette().peak_accent);

    // Monochrome 模式下 VFD 三段与顶格亮点均为无彩色灰/白/锐黑（r≈g≈b）
    for skin in [&green_skin, &light_skin] {
        let (low, mid, high) = super::styles::vfd_zone_palette(SpectrumColorMode::Monochrome, skin);
        let peak = super::styles::peak_accent_color(SpectrumColorMode::Monochrome, skin);
        assert_eq!(high, skin.monochrome_peak_color());
        assert_eq!(peak, skin.monochrome_peak_color());
        for c in [low, mid, high, peak] {
            let max_c = c[0].max(c[1]).max(c[2]);
            let min_c = c[0].min(c[1]).min(c[2]);
            assert!(
                max_c - min_c <= 18,
                "{} monochrome emitted chromatic color {c:?}",
                skin.id
            );
        }
    }
}

#[test]
fn audio_driven_phase_advances_much_faster_on_loud_transient_than_quiet_audio() {
    let mut quiet = SpectrumState::new(22);
    let mut loud = SpectrumState::new(22);
    let quiet_bands = [0.12_f32; 22];
    let loud_bands = [0.95_f32; 22];

    for _ in 0..5 {
        quiet.update(&quiet_bands, 0.016, true);
        loud.update(&loud_bands, 0.016, true);
    }
    assert!(
        loud.wave_phase() > quiet.wave_phase() * 5.0,
        "expected loud transient phase ({}) >> quiet phase ({})",
        loud.wave_phase(),
        quiet.wave_phase()
    );
    assert!(loud.onset_flux() > quiet.onset_flux());
}

#[test]
fn requested_band_counts_drive_columns_and_preferred_width_monotonically() {
    let params = SpectrumStyleParams::default();

    // 1) preferred_width_dip 严格随柱数 9..=48 单调递增，保持单柱物理尺寸稳定。
    for kind in SpectrumKind::ALL {
        let mut prev = 0.0_f32;
        for bands in MIN_BANDS..=MAX_BANDS {
            let w = preferred_width_dip(kind, bands);
            if matches!(kind, SpectrumKind::Area | SpectrumKind::SiriWave) {
                assert!(w >= prev, "{kind:?}: bands={bands} w={w} < prev={prev}");
            } else {
                assert!(w > prev, "{kind:?}: bands={bands} w={w} <= prev={prev}");
            }
            prev = w;
        }
    }
    let bars_9 = preferred_width_dip(SpectrumKind::Bars, 9);
    let bars_22 = preferred_width_dip(SpectrumKind::Bars, 22);
    let bars_32 = preferred_width_dip(SpectrumKind::Bars, 32);
    let bars_48 = preferred_width_dip(SpectrumKind::Bars, 48);
    assert!((38.0..=42.0).contains(&bars_9), "bars_9={bars_9}");
    assert!((94.0..=101.0).contains(&bars_22), "bars_22={bars_22}");
    assert!((139.0..=146.0).contains(&bars_32), "bars_32={bars_32}");
    assert!((210.0..=218.0).contains(&bars_48), "bars_48={bars_48}");

    // 2) 全部 7 款柱/格/点样式在各自理想槽宽下严格按 requested=10 / 28 / 48 柱递增渲染。
    let discrete_kinds = [
        SpectrumKind::Bars,
        SpectrumKind::Waveform,
        SpectrumKind::MirroredBars,
        SpectrumKind::SegmentShadow,
        SpectrumKind::VfdMeter,
        SpectrumKind::MatrixLed,
        SpectrumKind::Dots,
    ];
    for kind in discrete_kinds {
        let c10 = SpectrumView::resolved_column_count(
            kind,
            Rect::new(0.0, 0.0, preferred_width_dip(kind, 10), 37.0),
            SpectrumOrientation::Horizontal,
            10,
            None,
        );
        let c28 = SpectrumView::resolved_column_count(
            kind,
            Rect::new(0.0, 0.0, preferred_width_dip(kind, 28), 37.0),
            SpectrumOrientation::Horizontal,
            28,
            None,
        );
        let c48 = SpectrumView::resolved_column_count(
            kind,
            Rect::new(0.0, 0.0, preferred_width_dip(kind, 48), 37.0),
            SpectrumOrientation::Horizontal,
            48,
            None,
        );
        assert_eq!(c10, 10, "{kind:?} expected 10 cols, got {c10}");
        assert_eq!(c28, 28, "{kind:?} expected 28 cols, got {c28}");
        assert_eq!(c48, 48, "{kind:?} expected 48 cols, got {c48}");
    }

    // 3) 窄槽安全钳制：请求 48 柱但仅给 44 DIP 时绝不溢出或归零。
    let clamped_bars = SpectrumView::resolved_column_count(
        SpectrumKind::Bars,
        Rect::new(0.0, 0.0, 44.0, 37.0),
        SpectrumOrientation::Horizontal,
        48,
        None,
    );
    assert!(
        (1..=16).contains(&clamped_bars),
        "clamped_bars={clamped_bars}"
    );

    // 4) 112 DIP 槽位请求 22 柱：铺满 >= 95% 槽宽并保持合适几何比例。
    let (bars_n, bar_w, bar_gap) = dense_bar_metrics(
        112.0,
        22,
        params.bars.target_bar_width_dip,
        params.bars.min_bar_width_dip,
        params.bars.gap_dip,
        params.bars.min_cols,
        params.bars.max_cols,
    );
    let span = bars_n as f32 * bar_w + (bars_n - 1) as f32 * bar_gap;
    assert_eq!(bars_n, 22);
    assert!(span / 112.0 >= 0.95, "span={span}");

    let seg_grid = block_grid_metrics(
        112.0,
        37.0,
        16,
        params.segment_shadow.min_cols,
        params.segment_shadow.max_cols,
        params.segment_shadow.gap_x_dip,
        params.segment_shadow.gap_y_dip,
        params.segment_shadow.max_aspect_ratio,
        params.segment_shadow.min_rows,
        params.segment_shadow.max_rows,
    );
    assert_eq!(seg_grid.cols, 16);
    assert!(
        (0.85..=1.40).contains(&seg_grid.aspect_ratio()),
        "seg_grid ratio={}, grid={seg_grid:?}",
        seg_grid.aspect_ratio()
    );

    let vfd_grid = block_grid_metrics(
        112.0,
        37.0,
        10,
        params.vfd_meter.min_cols,
        params.vfd_meter.max_cols,
        params.vfd_meter.gap_x_dip,
        params.vfd_meter.gap_y_dip,
        params.vfd_meter.max_aspect_ratio,
        params.vfd_meter.min_rows,
        params.vfd_meter.max_rows,
    );
    assert_eq!(vfd_grid.cols, 10);
    assert!(
        (3.0..=4.0).contains(&vfd_grid.aspect_ratio()),
        "vfd_grid ratio={}, grid={vfd_grid:?}",
        vfd_grid.aspect_ratio()
    );

    let mat = matrix_metrics(
        AxisCanvas::new(
            Rect::new(0.0, 0.0, 112.0, 37.0),
            SpectrumOrientation::Horizontal,
        ),
        14,
        &params.matrix_led,
    );
    assert_eq!(mat.cols, 14);
    assert!((5..=6).contains(&mat.rows), "mat={mat:?}");
    assert!(mat.dot_d >= 3.0, "mat={mat:?}");
    assert!(mat.pitch - mat.dot_d >= 2.2, "mat={mat:?}");
    let dot_fill = mat.dot_d / mat.pitch;
    assert!(
        (0.50..=0.58).contains(&dot_fill),
        "dot_fill={dot_fill}, mat={mat:?}"
    );
    assert!(!params.bars.show_peak_caps);
    assert!(params.area.sharp_peaks);
}

#[test]
fn all_nine_styles_draw_safely_in_both_orientations_and_edge_inputs() {
    let bands = demo_bands(22, 0.5);
    let peaks: Vec<f32> = bands.iter().map(|v| (v + 0.14).min(1.0)).collect();
    let skins = [
        Skin::builtin(BuiltinSkinId::DarkFrosted),
        Skin::builtin(BuiltinSkinId::LightMinimal),
        Skin::builtin(BuiltinSkinId::HighContrast),
    ];

    for skin in &skins {
        for color_mode in [SpectrumColorMode::Accent, SpectrumColorMode::Monochrome] {
            for orientation in [
                SpectrumOrientation::Horizontal,
                SpectrumOrientation::Vertical,
            ] {
                let main_rect = match orientation {
                    SpectrumOrientation::Horizontal => Rect::new(8.0, 8.0, 112.0, 37.0),
                    SpectrumOrientation::Vertical => Rect::new(8.0, 8.0, 37.0, 112.0),
                };
                for kind in SpectrumKind::ALL {
                    let mut frame = Frame::new(96, Duration::from_millis(250));
                    SpectrumView::new(main_rect, kind, &bands, true)
                        .orientation(orientation)
                        .color_mode(color_mode)
                        .peaks(Some(&peaks))
                        .wave_phase(2.4)
                        .onset_flux(0.6)
                        .draw(&mut frame, skin);
                    SpectrumView::new(main_rect, kind, &[0.0; 22], true)
                        .orientation(orientation)
                        .color_mode(color_mode)
                        .draw(&mut frame, skin);
                    SpectrumView::new(main_rect, kind, &[0.0; 22], false)
                        .orientation(orientation)
                        .color_mode(color_mode)
                        .draw(&mut frame, skin);
                    SpectrumView::new(main_rect, kind, &[], false)
                        .orientation(orientation)
                        .color_mode(color_mode)
                        .draw(&mut frame, skin);
                    SpectrumView::new(main_rect, kind, &[f32::NAN, f32::INFINITY, -2.0, 2.0], true)
                        .orientation(orientation)
                        .color_mode(color_mode)
                        .draw(&mut frame, skin);
                    for edge in [
                        Rect::new(0.0, 0.0, 16.0, 12.0),
                        Rect::new(0.0, 0.0, 4.0, 4.0),
                        Rect::new(0.0, 0.0, 0.0, 24.0),
                    ] {
                        SpectrumView::new(edge, kind, &bands, true)
                            .orientation(orientation)
                            .color_mode(color_mode)
                            .peaks(Some(&peaks))
                            .draw(&mut frame, skin);
                    }
                }
            }
        }
    }
}

#[test]
fn spectrum_curve_stays_within_bounds_in_both_orientations() {
    let vals = [0.0, 1.0, 0.2, 0.9, 0.0];
    let h_rect = Rect::new(10.0, 20.0, 112.0, 37.0);
    let h_pts = sample_smooth_curve_oriented(
        AxisCanvas::new(h_rect, SpectrumOrientation::Horizontal),
        &vals,
        1.0,
        36.0,
        32,
    );
    assert_eq!(h_pts.len(), 32);
    for &[x, y] in &h_pts {
        assert!(x >= h_rect.x - 1e-4 && x <= h_rect.x + h_rect.w + 1e-4);
        assert!(y >= h_rect.y - 1e-4 && y <= h_rect.y + h_rect.h + 1e-4);
    }

    let v_rect = Rect::new(20.0, 10.0, 37.0, 112.0);
    let v_pts = sample_smooth_curve_oriented(
        AxisCanvas::new(v_rect, SpectrumOrientation::Vertical),
        &vals,
        1.0,
        36.0,
        32,
    );
    assert_eq!(v_pts.len(), 32);
    for &[x, y] in &v_pts {
        assert!(x >= v_rect.x - 1e-4 && x <= v_rect.x + v_rect.w + 1e-4);
        assert!(y >= v_rect.y - 1e-4 && y <= v_rect.y + v_rect.h + 1e-4);
    }
}
