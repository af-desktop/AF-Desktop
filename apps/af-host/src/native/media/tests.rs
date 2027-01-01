use super::*;
use crate::{
    native::controls::{Composition, Frame, Icon, Visible},
    presentation::Rect,
};
use af_components::{Block, Mode, Unit};
use windows::Win32::Foundation::POINT;

#[test]
#[ignore = "需要 Windows 桌面和 DX12 DirectComposition"]
fn windows_composes_transparent_and_frosted_media() {
    use crate::native::gpu_context::{PresentOutcome, SharedGpuContext};
    use crate::native::render::TaskbarRenderer;
    use windows::{
        Win32::{
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            UI::WindowsAndMessaging::*,
        },
        core::w,
    };

    // SAFETY: 此线程拥有 STA 和测试窗口，先释放合成器再销毁 HWND。
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("AF media rendering test"),
            WS_POPUP,
            0,
            0,
            240,
            48,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    };
    let draw = || -> Result<u64, String> {
        let mut gpu = SharedGpuContext::new();
        let mut renderer = TaskbarRenderer::new(&mut gpu, hwnd, 240, 48, true)?;
        let mut fonts = af_render::new_font_system();
        let song = Arc::new(Song {
            instance: "runtime".into(),
            connection: 0,
            key: "player".into(),
            source_id: "player".into(),
            generation: 1,
            title: "试听".into(),
            artist: "歌手".into(),
            track: None,
            playing: false,
            timeline: None,
            actions: vec![MediaAction::Play],
        });
        let body = Rect {
            x: 0,
            y: 5,
            w: 240,
            h: 38,
        };
        let composition = Composition::new(&media_blocks(), true);
        let frame = Frame::new(body, false, 96, Some(&song), &composition).unwrap();
        let visible = Visible::new(
            frame,
            composition,
            Some(song.clone()),
            Some(DecodedCover::from_square(
                COVER_SIZE,
                vec![255; (COVER_SIZE * COVER_SIZE * 4) as usize].into(),
            )),
            3,
        );
        let draw_state = |gpu: &mut SharedGpuContext,
                          renderer: &mut TaskbarRenderer,
                          visible: &Visible,
                          fonts: &mut glyphon::FontSystem,
                          background: bool|
         -> Result<PresentOutcome, String> {
            let mut prefs = crate::native::preferences::Preferences::default();
            prefs.appearance.taskbar_background = background;
            let skin = prefs.resolve_skin(None);
            let marquee = af_widgets::MarqueeState::new();
            let state = crate::native::render::MediaRenderState {
                skin: &skin,
                metrics_skin: None,
                timer_skin: None,
                bg_luminance: None,
                prefs: &prefs,
                lyric_view: None,
                quick_launch: None,
                spectrum: None,
                spectrum_peaks: None,
                spectrum_wave_phase: 0.0,
                spectrum_onset_flux: 0.0,
                metrics: &[],
                metric_cycle_index: 0,
                timer_snapshot: None,
                timer_now_unix_ms: 0,
                marquee: &marquee,
                measured_title_width_dip: None,
                progress: None,
                phase: 0.0,
                hovered_cover: false,
                cover_hover_zoom_t: 0.0,
                inline_blur_t: 0.0,
                hovered_inline_button: None,
                pressed_inline_button: None,
                hovered_button: None,
                pressed_button: None,
                hovered_zone: crate::native::controls::HitZone::None,
                hover_zone_t: 0.0,
                media_presence_t: if visible.song.is_some() { 1.0 } else { 0.0 },
                edit_mode: false,
                edit_visual: None,
            };
            renderer.draw_media(
                gpu,
                Some(visible),
                &[],
                &state,
                &[visible.frame.body],
                None,
                None,
                crate::native::host::TaskbarEditScope::MediaBar,
                fonts,
            )
        };
        draw_state(&mut gpu, &mut renderer, &visible, &mut fonts, false)?;
        draw_state(&mut gpu, &mut renderer, &visible, &mut fonts, true)?;
        let text_only = Composition::new(&[block(Unit::TrackText)], true);
        let frame = Frame::new(body, false, 96, Some(&song), &text_only).unwrap();
        let text_visible = Visible::new(frame, text_only, Some(song), None, 10);
        draw_state(&mut gpu, &mut renderer, &text_visible, &mut fonts, false)?;
        let idle = Composition::new(&[block(Unit::QuickLaunch)], false);
        let frame = Frame::new(body, false, 96, None, &idle).unwrap();
        let visible = Visible::new(frame, idle, None, None, 10);
        let _note = visible.note().ok_or("Idle note missing from frame")?;
        draw_state(&mut gpu, &mut renderer, &visible, &mut fonts, false)?;
        let frames = renderer.frames;
        drop(renderer);
        gpu.destroy();
        Ok(frames)
    };
    let frames = draw();
    unsafe {
        DestroyWindow(hwnd).unwrap();
        CoUninitialize();
    }
    assert_eq!(frames.unwrap(), 4);
}

#[test]
fn previous_session_and_destroyed_host_cannot_apply() {
    let track = |generation| Song {
        instance: "runtime".into(),
        connection: 0,
        key: "player".into(),
        source_id: "player".into(),
        generation,
        title: "曲名".into(),
        artist: String::new(),
        track: None,
        playing: false,
        timeline: None,
        actions: vec![MediaAction::Play],
    };
    let visible = Arc::new(());
    let old = Arc::new(track(1));
    let next = Arc::new(track(2));
    let cover = Cover {
        epoch: 4,
        song: old.clone(),
        decoded: DecodedCover::from_square(0, Arc::from([])),
    };
    let click = Activation {
        visible: Arc::downgrade(&visible),
        song: old.clone(),
        action: MediaAction::Play,
        _guard: None,
    };
    assert!(click.valid(Some(&old)) && cover.matches(4, &old));
    assert!(!click.valid(Some(&next)) && !cover.matches(4, &next));
    assert!(!cover.matches(5, &old));
    drop(visible);
    assert!(!click.valid(Some(&old)));
}

#[test]
fn wide_and_narrow_frames_share_bounds_for_paint_and_activation() {
    let song = Arc::new(Song {
        instance: "runtime".into(),
        connection: 0,
        key: "player".into(),
        source_id: "player".into(),
        generation: 1,
        title: "试听".into(),
        artist: "歌手".into(),
        track: None,
        playing: false,
        timeline: None,
        actions: vec![MediaAction::Play, MediaAction::Previous],
    });
    for (length, button_count, cover) in [(240, 3, true), (136, 1, true), (74, 1, false)] {
        for vertical in [false, true] {
            // 竖排按主轴分配，用更窄的长度覆盖同样的收起顺序。
            let length = if vertical { length - 20 } else { length };
            let (w, h) = if vertical { (38, length) } else { (length, 38) };
            let body = Rect { x: 10, y: 20, w, h };
            let composition = Composition::new(&media_blocks(), true);
            let frame = Frame::new(body, vertical, 96, Some(&song), &composition).unwrap();
            assert_eq!(frame.buttons.len(), button_count);
            assert_eq!(frame.cover.is_some(), cover);
            for item in frame
                .text
                .into_iter()
                .chain(frame.cover)
                .chain(frame.buttons.iter().map(|button| button.rect))
            {
                assert!(
                    item.w > 0
                        && item.h > 0
                        && body.contains(item.x, item.y)
                        && body.contains(item.x + item.w - 1, item.y + item.h - 1)
                );
            }
            let visible = Visible::new(frame, composition, Some(song.clone()), None, 3);
            let play = visible
                .frame
                .buttons
                .iter()
                .find(|button| button.icon == Icon::Play)
                .unwrap();
            let node = visible
                .hit(POINT {
                    x: play.rect.x,
                    y: play.rect.y,
                })
                .unwrap();
            assert_eq!(visible.activate(node).unwrap().action, MediaAction::Play);
            assert!(
                visible
                    .hit(POINT {
                        x: body.x - 1,
                        y: body.y
                    })
                    .is_none()
            );
            if let Some(next) = visible
                .frame
                .buttons
                .iter()
                .find(|button| button.icon == Icon::Next)
            {
                assert!(
                    visible
                        .hit(POINT {
                            x: next.rect.x,
                            y: next.rect.y
                        })
                        .is_none()
                );
            }
        }
    }
}

#[test]
fn idle_widgets_follow_saved_order_and_only_claim_their_compact_region() {
    let slot = Rect {
        x: 10,
        y: 20,
        w: 240,
        h: 38,
    };
    let initial = Composition::new(&[block(Unit::QuickLaunch)], false);
    let default_frame = Frame::new(slot, false, 96, None, &initial).unwrap();
    assert_eq!(default_frame.buttons.len(), 1);
    assert_eq!(default_frame.buttons[0].icon, Icon::QuickLaunch);
    let empty = Composition::new(&[], false);
    assert!(Frame::new(slot, false, 96, None, &empty).is_none());

    // 已勾选的常驻音频快捷按钮在无媒体态同样正常渲染并保留配置顺序。
    let perm_audio = [Unit::AppVolume, Unit::OutputDevice, Unit::InputDevice].map(block);
    let perm_idle = Composition::new(&perm_audio, false);
    let audio_frame = Frame::new(slot, false, 96, None, &perm_idle).unwrap();
    assert_eq!(
        audio_frame
            .buttons
            .iter()
            .map(|b| b.icon)
            .collect::<Vec<_>>(),
        vec![
            Icon::ApplicationVolume,
            Icon::OutputDevice,
            Icon::InputDevice,
        ]
    );

    // 混合 QuickLaunch + Metrics + 常驻音频按钮时，按配置顺序完整渲染并收缩至紧凑区域。
    let mixed = [
        Unit::QuickLaunch,
        Unit::Metrics,
        Unit::AppVolume,
        Unit::OutputDevice,
        Unit::InputDevice,
    ]
    .map(block);
    let idle = Composition::new(&mixed, false);
    let frame = Frame::new(slot, false, 96, None, &idle).unwrap();
    assert!(frame.text.is_none() && frame.cover.is_none());
    assert!(frame.metrics.is_some());
    assert_eq!(
        frame.buttons.iter().map(|b| b.icon).collect::<Vec<_>>(),
        vec![
            Icon::QuickLaunch,
            Icon::ApplicationVolume,
            Icon::OutputDevice,
            Icon::InputDevice,
        ]
    );
    let ql = frame.buttons[0].rect;
    let metrics = frame.metrics.unwrap();
    assert!(ql.x + ql.w <= metrics.x);
    let body_w = frame.body.w;
    assert!(body_w < slot.w);
    let visible = Visible::new(frame, idle, None, None, 12);
    assert!(
        visible
            .hit(POINT {
                x: slot.x + body_w + 10,
                y: slot.y + 19,
            })
            .is_none()
    );
}

fn block(unit: Unit) -> Block {
    Block {
        unit,
        visible: true,
        steps: unit.spec().bounds(Mode::Taskbar).unwrap().default,
    }
}

fn media_blocks() -> [Block; 4] {
    [Unit::Cover, Unit::TrackText, Unit::Progress, Unit::Playback].map(block)
}

#[test]
fn spectrum_normalization_passes_transients_without_double_damping_and_mutes_immediately() {
    let mut normalized = Vec::new();
    normalize_and_resample_spectrum(&mut normalized, &[f32::NAN, 2.5, -1.0, 0.5], 2, false);
    assert_eq!(normalized.len(), 2);
    // 桶 0: (0.0 + 1.0) / 2 = 0.5（首帧直通，零双重阻尼滞后）
    assert!((normalized[0] - 0.5).abs() < 1e-6);
    // 桶 1: (0.0 + 0.5) / 2 = 0.25
    assert!((normalized[1] - 0.25).abs() < 1e-6);

    normalize_and_resample_spectrum(&mut normalized, &[1.0, 0.8], 2, false);
    assert_eq!(normalized, vec![1.0, 0.8]);

    normalize_and_resample_spectrum(&mut normalized, &[1.0, 1.0], 2, true);
    assert_eq!(normalized, vec![0.0, 0.0]);
}

#[test]
fn wrap_index_and_active_audio_session_selection() {
    assert_eq!(wrap_index(0, -1, 3), 2);
    assert_eq!(wrap_index(2, 1, 3), 0);
    assert_eq!(wrap_index(1, -5, 3), 2);
    assert_eq!(wrap_index(0, 1, 0), 0);

    let items = vec![
        ApplicationVolume {
            id: "system-sounds".into(),
            application: Application::SystemSounds,
            volume_percent: 50,
            muted: false,
            session_count: 1,
        },
        ApplicationVolume {
            id: "exe:spotify".into(),
            application: Application::Executable {
                path: "C:\\Apps\\Spotify.exe".into(),
            },
            volume_percent: 80,
            muted: false,
            session_count: 1,
        },
    ];
    assert_eq!(
        select_active_audio_session(&items, Some("spotify.exe")).map(|a| a.id.as_str()),
        Some("exe:spotify")
    );
    assert_eq!(
        select_active_audio_session(&items, None).map(|a| a.id.as_str()),
        Some("exe:spotify")
    );
}

#[test]
fn audio_wheel_controller_isolates_output_input_and_resets_timers() {
    let now = Instant::now();
    let mut ctrl = AudioWheelController::default();
    ctrl.set_devices(
        vec![
            AudioDevice {
                id: "out-1".into(),
                direction: Direction::Output,
                name: Some("扬声器".into()),
                default_roles: vec![Role::Multimedia],
                volume_percent: Some(50),
                muted: Some(false),
            },
            AudioDevice {
                id: "out-2".into(),
                direction: Direction::Output,
                name: Some("耳机".into()),
                default_roles: vec![],
                volume_percent: Some(60),
                muted: Some(false),
            },
            AudioDevice {
                id: "in-1".into(),
                direction: Direction::Input,
                name: Some("麦克风 A".into()),
                default_roles: vec![Role::Multimedia],
                volume_percent: Some(70),
                muted: Some(false),
            },
            AudioDevice {
                id: "in-2".into(),
                direction: Direction::Input,
                name: Some("麦克风 B".into()),
                default_roles: vec![],
                volume_percent: Some(80),
                muted: Some(false),
            },
        ],
        now,
    );
    ctrl.set_sessions(
        vec![ApplicationVolume {
            id: "exe:cloudmusic".into(),
            application: Application::Executable {
                path: r"C:\Apps\CloudMusic.exe".into(),
            },
            volume_percent: 98,
            muted: true,
            session_count: 1,
        }],
        now,
    );

    assert_eq!(
        ctrl.preview_device(Direction::Output, 1, now).as_deref(),
        Some("耳机")
    );
    assert_eq!(
        ctrl.preview_device(Direction::Input, 1, now + Duration::from_millis(200))
            .as_deref(),
        Some("麦克风 B")
    );
    // 隔离性：取消输出不影响输入待定候选。
    assert!(ctrl.pending_output.is_some());
    assert!(ctrl.pending_input.is_some());
    assert_eq!(
        ctrl.preview_device(Direction::Output, 1, now + Duration::from_millis(400))
            .as_deref(),
        Some("扬声器")
    );
    assert!(
        ctrl.take_due_device(Direction::Input, now + Duration::from_millis(1399))
            .is_none()
    );
    assert_eq!(
        ctrl.take_due_device(Direction::Input, now + Duration::from_millis(1400))
            .map(|p| p.endpoint_id),
        Some("in-2".into())
    );
    // 输入到期不影响仍在等待中的输出。
    assert!(ctrl.pending_output.is_some());
    ctrl.cancel_device(Direction::Output);
    assert!(ctrl.pending_output.is_none());

    // 音量步进夹取与 100ms 防抖重置。
    assert_eq!(
        ctrl.preview_volume(2, Some("cloudmusic.exe"), now)
            .as_deref(),
        Some("CloudMusic: 100%")
    );
    assert_eq!(
        ctrl.preview_volume(2, Some("cloudmusic.exe"), now + Duration::from_millis(50))
            .as_deref(),
        Some("CloudMusic: 100%")
    );
    assert!(
        ctrl.take_due_volume(now + Duration::from_millis(149))
            .is_none()
    );
    assert_eq!(
        ctrl.take_due_volume(now + Duration::from_millis(150))
            .map(|p| p.percent),
        Some(100)
    );
}

#[test]
fn skip_gate_guard_resets_in_flight_on_drop() {
    let flag = Arc::new(AtomicBool::new(true));
    let guard = SkipGateGuard::new(Arc::clone(&flag));
    assert!(flag.load(Ordering::Acquire));
    drop(guard);
    assert!(!flag.load(Ordering::Acquire));
}

#[test]
fn volume_commit_unmute_guard_and_audio_cache_ttl() {
    assert!(!should_unmute_after_volume_commit(true, 0));
    assert!(!should_unmute_after_volume_commit(true, -5));
    assert!(should_unmute_after_volume_commit(true, 2));
    assert!(!should_unmute_after_volume_commit(false, 40));

    let now = Instant::now();
    let mut ctrl = AudioWheelController::default();
    assert!(ctrl.needs_sessions_refresh(now));
    assert!(ctrl.needs_devices_refresh(Direction::Output, now));

    ctrl.set_sessions(
        vec![ApplicationVolume {
            id: "exe:cloudmusic".into(),
            application: Application::Executable {
                path: r"C:\Apps\CloudMusic.exe".into(),
            },
            volume_percent: 40,
            muted: false,
            session_count: 1,
        }],
        now,
    );
    ctrl.set_devices(
        vec![AudioDevice {
            id: "out-1".into(),
            direction: Direction::Output,
            name: Some("扬声器".into()),
            default_roles: vec![Role::Multimedia],
            volume_percent: Some(50),
            muted: Some(false),
        }],
        now,
    );

    // 2s 内命中缓存无需刷新；超过 2s 且无挂起 pending 时要求先刷新。
    assert!(!ctrl.needs_sessions_refresh(now + Duration::from_secs(2)));
    assert!(ctrl.needs_sessions_refresh(now + Duration::from_millis(2001)));
    assert!(!ctrl.needs_devices_refresh(Direction::Output, now + Duration::from_secs(2)));
    assert!(ctrl.needs_devices_refresh(Direction::Output, now + Duration::from_millis(2001)));

    // 存在挂起 pending 时不中断滚轮步进。
    assert!(
        ctrl.preview_volume(2, Some("cloudmusic.exe"), now + Duration::from_millis(2500))
            .is_some()
    );
    assert!(!ctrl.needs_sessions_refresh(now + Duration::from_secs(5)));
    assert!(
        ctrl.preview_device(Direction::Output, 1, now + Duration::from_millis(2500))
            .is_some()
    );
    assert!(!ctrl.needs_devices_refresh(Direction::Output, now + Duration::from_secs(5)));
}

#[test]
fn stream_worker_backoff_and_fallback_decisions() {
    assert!(should_reset_stream_state(false, true));
    assert!(should_reset_stream_state(true, false));
    assert!(!should_reset_stream_state(true, true));

    assert_eq!(next_backoff_ms(250, 2_000, 0), 250);
    assert_eq!(next_backoff_ms(250, 2_000, 1), 500);
    assert_eq!(next_backoff_ms(250, 2_000, 2), 1_000);
    assert_eq!(next_backoff_ms(250, 2_000, 3), 2_000);
    assert_eq!(next_backoff_ms(250, 2_000, 64), 2_000);
    assert_eq!(next_backoff_ms(5_000, 2_000, 0), 2_000);

    let lease_a = SpectrumLease {
        enabled: true,
        bands: 14,
        fps: 24,
        ..Default::default()
    };
    let lease_b = SpectrumLease {
        enabled: true,
        bands: 20,
        fps: 24,
        ..Default::default()
    };
    let lease_off = SpectrumLease {
        enabled: false,
        bands: 14,
        fps: 24,
        ..Default::default()
    };

    // 暂停或退租回落为清空等待。
    assert_eq!(
        resolve_worker_fallback(&lease_a, &lease_off, false, true, 250, 2_000, 0),
        StreamWorkerAction::ResetAndWait
    );
    assert_eq!(
        resolve_worker_fallback(&lease_a, &lease_a, true, false, 250, 2_000, 0),
        StreamWorkerAction::ResetAndWait
    );
    // 租约参数变更时立即重连不退避。
    assert_eq!(
        resolve_worker_fallback(&lease_a, &lease_b, true, true, 250, 2_000, 2),
        StreamWorkerAction::ReconnectImmediate
    );
    // 仍处于相同激活租约且依赖就绪时按指数退避重试。
    assert_eq!(
        resolve_worker_fallback(&lease_a, &lease_a, true, true, 250, 2_000, 1),
        StreamWorkerAction::BackoffAndRetry(Duration::from_millis(500))
    );
}

#[test]
fn volume_wheel_monotonic_down_to_zero_resists_stale_cache_snapshots() {
    let t0 = Instant::now();
    let mut ctrl = AudioWheelController::default();
    let make_session = |pct: u8| {
        vec![ApplicationVolume {
            id: "exe:cloudmusic".into(),
            application: Application::Executable {
                path: r"C:\Apps\CloudMusic.exe".into(),
            },
            volume_percent: pct,
            muted: false,
            session_count: 1,
        }]
    };
    assert!(ctrl.set_sessions_if_idle(make_session(20), Some("inst-1".into()), t0));
    assert_eq!(ctrl.last_instance_id.as_deref(), Some("inst-1"));

    // 第一段快速向下滚动：20 -> 18 -> 16 -> 14 -> 12
    let mut observed = Vec::new();
    for (i, expected) in [18u8, 16, 14, 12].into_iter().enumerate() {
        let t = t0 + Duration::from_millis(20 * (i as u64 + 1));
        let text = ctrl
            .preview_volume(-2, Some("cloudmusic.exe"), t)
            .expect("preview");
        assert_eq!(text, format!("CloudMusic: {expected}%"));
        observed.push(expected);
        // 挂起期间到达的旧刷新快照必须被拒绝。
        assert!(!ctrl.set_sessions_if_idle(make_session(20), Some("inst-1".into()), t));
    }

    // 中途 100ms 停顿到期提交并应用回读。
    let t_commit = t0 + Duration::from_millis(180);
    let due = ctrl.take_due_volume(t_commit).expect("due at 12%");
    assert_eq!(due.percent, 12);
    ctrl.apply_volume_readback(&due.application_id, 12, false, t_commit);

    // VOLUME_SETTLE_GUARD (500ms) 窗口内到达的过期快照必须被忽略，不得回跳。
    let t_stale = t_commit + Duration::from_millis(200);
    assert!(!ctrl.can_accept_sessions_refresh(t_stale));
    assert!(!ctrl.set_sessions_if_idle(make_session(18), Some("inst-1".into()), t_stale));
    assert!(!ctrl.needs_sessions_refresh(t_stale));
    assert_eq!(ctrl.sessions[0].volume_percent, 12);

    // 第二段继续快速向下滚动直至 0%，保持严格单调偶数递减。
    for (i, expected) in [10u8, 8, 6, 4, 2, 0].into_iter().enumerate() {
        let t = t_stale + Duration::from_millis(20 * (i as u64 + 1));
        let text = ctrl
            .preview_volume(-2, Some("cloudmusic.exe"), t)
            .expect("preview");
        assert_eq!(text, format!("CloudMusic: {expected}%"));
        observed.push(expected);
    }
    assert_eq!(observed, vec![18, 16, 14, 12, 10, 8, 6, 4, 2, 0]);
    assert!(
        observed
            .windows(2)
            .all(|w| w[0] > w[1] && w[0].is_multiple_of(2) && w[1].is_multiple_of(2))
    );

    // 最终提交 0%，窗口满 500ms 后允许正常接收新快照。
    let t_final = t_stale + Duration::from_millis(300);
    let due_zero = ctrl.take_due_volume(t_final).expect("due at 0%");
    assert_eq!(due_zero.percent, 0);
    ctrl.apply_volume_readback(&due_zero.application_id, 0, false, t_final);
    assert!(!ctrl.set_sessions_if_idle(
        make_session(12),
        None,
        t_final + Duration::from_millis(499)
    ));
    assert!(ctrl.set_sessions_if_idle(
        make_session(0),
        Some("inst-2".into()),
        t_final + VOLUME_SETTLE_GUARD
    ));
    assert_eq!(ctrl.last_instance_id.as_deref(), Some("inst-2"));
}

#[test]
fn same_visible_chrome_ignores_timeline_only_changes() {
    let base = Song {
        instance: "runtime".into(),
        connection: 1,
        key: "player".into(),
        source_id: "spotify.exe".into(),
        generation: 3,
        title: "Track".into(),
        artist: "Artist".into(),
        track: None,
        playing: true,
        timeline: Some(Timeline {
            start_ms: 0,
            end_ms: 180_000,
            position_ms: 10_000,
            updated_at_unix_ms: Some(1_000),
        }),
        actions: vec![MediaAction::Pause, MediaAction::Next],
    };

    let mut timeline_moved = base.clone();
    timeline_moved.timeline = Some(Timeline {
        start_ms: 0,
        end_ms: 180_000,
        position_ms: 15_500,
        updated_at_unix_ms: Some(6_500),
    });
    assert!(base.same_visible_chrome(&timeline_moved));

    let mut title_changed = base.clone();
    title_changed.title = "Another Track".into();
    assert!(!base.same_visible_chrome(&title_changed));

    let mut play_state_changed = base.clone();
    play_state_changed.playing = false;
    assert!(!base.same_visible_chrome(&play_state_changed));

    let mut actions_changed = base.clone();
    actions_changed.actions.push(MediaAction::Previous);
    assert!(!base.same_visible_chrome(&actions_changed));
}

fn encode_test_png_base64(width: u32, height: u32) -> String {
    let img = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 180, 255])
    });
    let mut png = Vec::new();
    img.write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode png");
    af_contract::base64::encode(&png)
}

#[test]
fn decode_preserves_non_square_aspect_ratio() {
    let encoded = encode_test_png_base64(320, 180);
    let decoded = decode(&encoded).expect("decode 16:9 cover");
    assert_eq!(decoded.size, [320, 180]);
    assert_eq!(decoded.pixels.len(), 320 * 180 * 4);
    assert!((decoded.aspect_ratio() - 16.0 / 9.0).abs() < 0.01);
}

#[test]
fn decode_downscales_oversized_non_square_cover_preserving_aspect() {
    let encoded = encode_test_png_base64(1024, 576);
    let decoded = decode(&encoded).expect("decode oversized 16:9 cover");
    assert!(decoded.size[0] <= COVER_MAX_DIM && decoded.size[1] <= COVER_MAX_DIM);
    assert_eq!(decoded.size, [512, 288]);
    assert_eq!(
        decoded.pixels.len(),
        (decoded.size[0] * decoded.size[1] * 4) as usize
    );
    assert!((decoded.aspect_ratio() - 16.0 / 9.0).abs() < 0.01);
}
