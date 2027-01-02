//! 统一图标尺寸/命中区、桌面卡无重复操作与 50 次切歌内存稳定性验证。

use std::{collections::HashSet, time::Duration};

use af_contract::settings::AccentSource;
use af_lyrics::{Content as LyricsContent, Document as LyricsDocument, Format, Line, Word};
use af_motion::MotionPolicy;
use af_render::{FontFamily, Frame, Rect as DipRect, Renderer, TextAlign, TextSpec, offscreen};
use af_skin::{ControlTokens, IconId};
use af_widgets::{CoverBox, LyricView, TrackText};

use super::{
    controls::FrameOptions,
    desktop_card::{
        CONTROL_COUNT, CardControlId, ControlSlot, LYRICS_HEIGHT_DIP, LYRICS_WIDTH_DIP,
        build_media_action_controls, build_quick_action_controls, compute_layout_at,
        desktop_lyric_style, quick_action_rects,
    },
    hover_bar::{TaskbarEdge, compute_hover_layout},
    preferences::Preferences,
    visual::export::offscreen_device,
};

const TRACK_COUNT: usize = 50;
const FRAMES_PER_TRACK: usize = 3;
const COVER_SIZE_PX: u32 = 512;
const TEST_DPI: u32 = 144;
const SAMPLE_TRACKS: &[usize] = &[0, 1, 5, 10, 25, 40, 50];
const MAX_GROWTH_MIB: f64 = 16.0;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ProcessMemorySample {
    pub private_ws_mib: f64,
    pub commit_mib: f64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct MemoryScenarioSummary {
    pub samples: Vec<(usize, ProcessMemorySample)>,
}

#[cfg(windows)]
#[repr(C)]
struct ProcessMemoryCountersEx2 {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
    private_working_set_size: usize,
    shared_commit_usage: u64,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn K32GetProcessMemoryInfo(
        process: *mut core::ffi::c_void,
        ppsmem_counters: *mut ProcessMemoryCountersEx2,
        cb: u32,
    ) -> i32;
}

#[cfg(windows)]
fn sample_process_memory() -> ProcessMemorySample {
    let mut counters = ProcessMemoryCountersEx2 {
        cb: std::mem::size_of::<ProcessMemoryCountersEx2>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
        private_usage: 0,
        private_working_set_size: 0,
        shared_commit_usage: 0,
    };
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle valid for this process;
    // `counters.cb` is initialized to the exact struct size.
    let handle = unsafe { windows::Win32::System::Threading::GetCurrentProcess() };
    let ok = unsafe { K32GetProcessMemoryInfo(handle.0, &raw mut counters, counters.cb) };
    assert!(ok != 0, "K32GetProcessMemoryInfo failed");
    const MIB: f64 = 1024.0 * 1024.0;
    ProcessMemorySample {
        private_ws_mib: counters.private_working_set_size as f64 / MIB,
        commit_mib: counters.private_usage as f64 / MIB,
    }
}

#[cfg(not(windows))]
fn sample_process_memory() -> ProcessMemorySample {
    ProcessMemorySample::default()
}

fn synthetic_cover_rgba(track_idx: usize) -> Vec<u8> {
    let size = COVER_SIZE_PX as usize;
    let mut pixels = vec![0u8; size * size * 4];
    let r_bias = ((track_idx * 47) % 256) as u8;
    let g_bias = ((track_idx * 89 + 64) % 256) as u8;
    let b_bias = ((track_idx * 131 + 128) % 256) as u8;
    for y in 0..size {
        let vy = (y * 255 / size) as u8;
        let row = y * size * 4;
        for x in 0..size {
            let vx = (x * 255 / size) as u8;
            let idx = row + x * 4;
            pixels[idx] = r_bias.wrapping_add(vx);
            pixels[idx + 1] = g_bias.wrapping_add(vy);
            pixels[idx + 2] = b_bias.wrapping_add(vx ^ vy);
            pixels[idx + 3] = 255;
        }
    }
    pixels
}

fn synthetic_lyrics(track_idx: usize) -> LyricsDocument {
    let line_a = format!("第{track_idx:02}首夜色航行 Drift #{track_idx}");
    let line_b = format!("星河回响 Echoes {track_idx} 穿过城市灯火");
    let line_c = format!("微光闪烁 Glimmer {:02} 晚风轻拂窗台", track_idx * 3);
    LyricsDocument {
        format: Format::Yrc,
        content: LyricsContent::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 4000,
                text: line_a.clone(),
                translation: Some(format!("Night voyage track {track_idx:02}")),
                romanization: None,
                words: vec![
                    Word {
                        start_ms: 0,
                        end_ms: 2000,
                        text: format!("第{track_idx:02}首"),
                    },
                    Word {
                        start_ms: 2000,
                        end_ms: 4000,
                        text: format!("夜色航行 #{track_idx}"),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 4000,
                end_ms: 8000,
                text: line_b,
                translation: Some(format!("Starlight echoes through city lights {track_idx}")),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
            Line {
                start_ms: 8000,
                end_ms: 12000,
                text: line_c,
                translation: Some(format!("Gentle breeze by the window {:02}", track_idx * 3)),
                romanization: None,
                words: Vec::new(),
                is_background: false,
            },
        ],
    }
}

fn record_sample(
    samples: &mut Vec<(usize, ProcessMemorySample)>,
    track_idx: usize,
    apply_trim: bool,
) {
    if SAMPLE_TRACKS.contains(&track_idx) {
        let sample = sample_process_memory();
        println!(
            "[memory-50-track trim={apply_trim}] track={track_idx:02} private_ws={:.2} MiB commit={:.2} MiB",
            sample.private_ws_mib, sample.commit_mib
        );
        samples.push((track_idx, sample));
    }
}

/// 连续执行 50 次切歌（每曲 512×512 新封面上传、`FromCover` HCT 皮肤、封面/标题/歌词/气泡渲染，每曲 3 帧），
/// 按 `apply_trim` 控制是否每曲裁剪 `FontSystem` 与 `Renderer` 缓存，供前后同进程模型对比。
pub(super) fn run_50_track_scenario(apply_trim: bool) -> Result<MemoryScenarioSummary, String> {
    let (_adapter, device, queue) = offscreen_device()?;
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT)?;
    let mut fonts = af_render::new_font_system();

    let scale = TEST_DPI as f32 / 96.0;
    let target_w = (LYRICS_WIDTH_DIP * scale).round() as u32;
    let target_h = (LYRICS_HEIGHT_DIP * scale).round() as u32;
    let target = offscreen::try_target(&device, [target_w, target_h])?;

    let mut base_prefs = Preferences::default();
    base_prefs.appearance.accent_source = AccentSource::FromCover;
    let mut lyrics = LyricView::new(desktop_lyric_style(
        &base_prefs.resolve_skin(None),
        &base_prefs.media_bar,
    ));
    lyrics.set_policy(MotionPolicy::Standard);

    let mut samples = Vec::with_capacity(SAMPLE_TRACKS.len());
    record_sample(&mut samples, 0, apply_trim);

    for track_idx in 1..=TRACK_COUNT {
        let cover_rgba = synthetic_cover_rgba(track_idx);
        let skin = base_prefs.resolve_skin(Some(&cover_rgba));
        let layout = compute_layout_at(
            [0.0, 0.0],
            [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
            true,
            &skin,
        );
        let cover_img =
            renderer.image(&device, &queue, [COVER_SIZE_PX, COVER_SIZE_PX], &cover_rgba)?;
        let title = format!("夜航星辰 第{track_idx:02}章 · Track {track_idx}");
        let artist = format!("林澈 · 专辑 {track_idx:02} · Artist #{track_idx}");
        let caption = format!("48kHz / 24-bit · Seq {track_idx:02}");
        let tooltip = format!("扬声器 (设备 {track_idx:02}) · 滚轮调节音量");
        lyrics.set_style(desktop_lyric_style(&skin, &base_prefs.media_bar));
        lyrics.set_document(Some(synthetic_lyrics(track_idx)), "");

        let mut last_submission = None;
        for frame_idx in 0..FRAMES_PER_TRACK {
            let playback_ms = 1200.0 + (frame_idx as f64) * 1400.0;
            let family = FontFamily::Named(&skin.typography.sans_family);
            if let Some(lyrics_rect) = layout.lyrics_rect {
                lyrics.update(
                    &mut fonts,
                    &skin,
                    lyrics_rect,
                    playback_ms,
                    true,
                    0.0,
                    family,
                );
            }
            let mut frame = Frame::new(TEST_DPI, Duration::ZERO);
            CoverBox::new(layout.cover_rect)
                .image(Some(&cover_img))
                .radius(layout.cover_radius_dip)
                .draw(&mut frame, &skin);
            TrackText::new(layout.text_rect, &title, &artist)
                .caption(Some(&caption))
                .title_size(layout.title_size_dip)
                .artist_size(layout.artist_size_dip)
                .draw(&mut frame, &skin);
            lyrics.paint(&mut frame);
            let tip_rect = DipRect::new(
                layout.content.x,
                layout.content.y + layout.content.h - skin.controls.tooltip_min_height_dip,
                layout.content.w,
                skin.controls.tooltip_min_height_dip,
            );
            frame.text_spec(TextSpec {
                text: &tooltip,
                bounds: tip_rect,
                size_dip: skin.typography.tooltip_dip,
                line_height_dip: None,
                color: skin.colors.popover_foreground,
                weight: skin.typography.weights.regular,
                family,
                align: TextAlign::Left,
            });
            let encoder = renderer.encode(&device, &queue, &target, &frame, &mut fonts)?;
            last_submission = Some(queue.submit([encoder.finish()]));
        }

        drop(cover_img);
        if apply_trim {
            af_render::trim_shape_run_cache(&mut fonts, 1);
            renderer.trim_track_caches();
        }
        if let Some(submission) = last_submission.take() {
            device
                .poll(wgpu::PollType::Wait {
                    submission_index: Some(submission),
                    timeout: Some(Duration::from_secs(5)),
                })
                .map_err(|e| format!("device poll failed at track {track_idx}: {e}"))?;
        }
        record_sample(&mut samples, track_idx, apply_trim);
    }

    if let (Some((_, s10)), Some((_, s50))) = (
        samples.iter().find(|(idx, _)| *idx == 10),
        samples.iter().find(|(idx, _)| *idx == 50),
    ) {
        println!(
            "[memory-50-track trim={apply_trim}] delta(50-10): private_ws={:+.2} MiB commit={:+.2} MiB",
            s50.private_ws_mib - s10.private_ws_mib,
            s50.commit_mib - s10.commit_mib
        );
    }

    Ok(MemoryScenarioSummary { samples })
}

#[test]
fn all_surfaces_use_unified_button_icon_size_and_hit_areas() {
    for dip in [14u8, 20, 26] {
        let mut prefs = Preferences::default();
        prefs.appearance.button_icon_size_dip = dip;
        let skin = prefs.resolve_skin(None);

        let expected_icon = f32::from(dip);
        let expected_secondary = (expected_icon * ControlTokens::SECONDARY_ICON_RATIO)
            .round()
            .clamp(11.0, 22.0);
        assert_eq!(skin.controls.button_icon_dip(), expected_icon);
        assert_eq!(skin.controls.secondary_icon_dip(), expected_secondary);
        let min_hit = skin.controls.tool_button_hit_dip();

        // 桌面卡主图标与上下两组按钮命中区。
        let card_layout = compute_layout_at(
            [0.0, 0.0],
            [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
            true,
            &skin,
        );
        assert_eq!(card_layout.icon_size_dip, expected_icon);
        for edit_mode in [false, true] {
            let quick = quick_action_rects(card_layout.outer, edit_mode, &skin);
            assert!(!quick.is_empty());
            for &(_, rect) in &quick {
                assert!(
                    rect.w >= min_hit && rect.h >= min_hit,
                    "dip={dip} edit={edit_mode}: quick button {rect:?} < min_hit {min_hit}"
                );
            }
        }
        for rect in card_layout.control_rects {
            assert!(
                rect.w >= min_hit && rect.h >= min_hit,
                "dip={dip}: media button {rect:?} < min_hit {min_hit}"
            );
        }

        // 栏外悬停控制条命中区与图标 Token。
        let hover_layout = compute_hover_layout(TaskbarEdge::Bottom, true, &skin);
        assert_eq!(skin.controls.toolbar_icon_dip, expected_icon);
        for btn in &hover_layout.buttons {
            assert!(
                btn.w >= min_hit && btn.h >= min_hit,
                "dip={dip}: hover button {btn:?} < min_hit {min_hit}"
            );
        }
        assert_eq!(
            hover_layout.divider.h,
            expected_icon.min(hover_layout.buttons[0].h).max(1.0)
        );

        // 任务栏按钮命中区。
        let opts = FrameOptions::from_prefs(&prefs, &skin, true, false, None, 1);
        assert!(
            opts.button_dip >= min_hit,
            "dip={dip}: taskbar button_dip {} < min_hit {min_hit}",
            opts.button_dip
        );
    }
}

#[test]
fn desktop_card_top_and_bottom_bars_have_no_duplicate_actions() {
    let skin = Preferences::default().resolve_skin(None);
    let layout = compute_layout_at(
        [0.0, 0.0],
        [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
        true,
        &skin,
    );
    let quick_rects = quick_action_rects(layout.outer, true, &skin);
    let quick = build_quick_action_controls(&quick_rects, false, true, false, false, false);
    let media =
        build_media_action_controls(&layout.control_rects, true, true, true, true, "应用音量");

    assert_eq!(media.len(), CONTROL_COUNT);
    let quick_icons: HashSet<IconId> = quick.iter().map(|c| c.icon).collect();
    let media_icons: HashSet<IconId> = media.iter().map(|c| c.icon).collect();
    assert!(
        quick_icons.is_disjoint(&media_icons),
        "duplicate icons between quick and media bars: quick={quick_icons:?} media={media_icons:?}"
    );
    assert!(quick_icons.contains(&IconId::Lyrics));
    assert!(!media_icons.contains(&IconId::Lyrics));

    let quick_tips: HashSet<&str> = quick.iter().map(|c| c.tip.info_tip.as_ref()).collect();
    let media_tips: HashSet<&str> = media.iter().map(|c| c.tip.info_tip.as_ref()).collect();
    assert!(
        quick_tips.is_disjoint(&media_tips),
        "duplicate action labels between quick and media bars"
    );

    for ctrl in &media {
        assert_eq!(
            ctrl.gestures.on_wheel,
            ctrl.id == CardControlId::Media(ControlSlot::AppVolume)
        );
    }
}

#[test]
#[ignore = "measures process-wide PrivateWS/Commit; run isolated in dev.ps1 Check or --ignored --exact"]
fn track_switch_50x_memory_stability() {
    let summary = run_50_track_scenario(true).expect("50-track trimmed scenario");
    #[cfg(windows)]
    {
        let s10 = summary
            .samples
            .iter()
            .find(|(idx, _)| *idx == 10)
            .map(|(_, s)| *s)
            .expect("track 10 sample");
        let s50 = summary
            .samples
            .iter()
            .find(|(idx, _)| *idx == 50)
            .map(|(_, s)| *s)
            .expect("track 50 sample");
        let pws_delta = s50.private_ws_mib - s10.private_ws_mib;
        let commit_delta = s50.commit_mib - s10.commit_mib;
        assert!(
            pws_delta <= MAX_GROWTH_MIB,
            "PrivateWS grew too much across tracks 10..50: {pws_delta:.2} MiB > {MAX_GROWTH_MIB:.1} MiB"
        );
        assert!(
            commit_delta <= MAX_GROWTH_MIB,
            "Commit grew too much across tracks 10..50: {commit_delta:.2} MiB > {MAX_GROWTH_MIB:.1} MiB"
        );
    }
    #[cfg(not(windows))]
    let _ = summary;
}

#[test]
#[ignore = "apples-to-apples untrimmed baseline measured in a fresh OS process"]
fn track_switch_50x_memory_untrimmed_baseline() {
    let _summary = run_50_track_scenario(false).expect("50-track untrimmed baseline");
}
