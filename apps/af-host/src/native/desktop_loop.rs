use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write as _,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use crate::HostExit;

use af_components::Unit;
use af_contract::{
    media::MediaAction,
    settings::{CoverHoverMode, HoverControlsMode, MetricKind},
};
#[cfg(test)]
use af_taskbar::motion::{can_reuse_placement as motion_can_reuse_placement, is_hidden_at_edge};
use af_taskbar::{
    Acceptance, Anchor, Identity, Island, Span,
    motion::{ScreenRect, TaskbarHostVisibility, observe_motion, resolve_host_visibility},
    safe_segments,
};
use windows::Win32::{
    Foundation::*,
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, GetCapture, ReleaseCapture, VK_ESCAPE},
        Shell::{QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP, SHQueryUserNotificationState},
        WindowsAndMessaging::*,
    },
};

use super::{
    bg_sampler, controls, desktop_card, desktop_zorder, diagnostics, gpu_context,
    host::{Host, LiveFrame, TaskbarEditScope},
    hover_bar, media, menu, overlays as wave3_overlays, power, preferences, probe, quick_launch,
    timer_card, tray,
    win32::{
        self, LOCATION_EVENTS, animations_enabled, geometry, monitor_bounds, rect_equal,
        scan_taskbar_parents,
    },
};

const TASKBAR_SCAN_INTERVAL: Duration = Duration::from_millis(750);
const TASKBAR_EMPTY_SCAN_MIN_INTERVAL: Duration = Duration::from_millis(250);
const PROBE_MIN_COOLDOWN: Duration = Duration::from_millis(150);
const PROBE_STEADY_INTERVAL: Duration = Duration::from_millis(650);
const PROBE_ACCEPT_MAX_AGE_MS: u64 = 2_500;
const PROBE_HIDE_MAX_AGE_MS: u64 = 4_000;
const PROBE_FAILURE_HIDE_THRESHOLD: u32 = 12;
const PROBE_STALE_HIDE_MAX_AGE_MS: u64 = 30_000;
const MIN_ANIMATION_FRAME_INTERVAL: Duration = Duration::from_millis(16);
const FOREGROUND_POLL_INTERVAL: Duration = Duration::from_millis(200);
const FULLSCREEN_EVAL_INTERVAL: Duration = Duration::from_millis(500);
const Z_ORDER_CHECK_INTERVAL: Duration = Duration::from_millis(1500);
const CARD_ZORDER_CHECK_INTERVAL: Duration = Duration::from_millis(250);
const Z_ORDER_RECHECK_DELAYS_MS: [u64; 4] = [30, 100, 220, 420];
const BG_DRIFT_RESAMPLE_INTERVAL: Duration = Duration::from_millis(2000);
const MOTION_SAMPLE_INTERVAL: Duration = Duration::from_millis(50);
const WHEEL_TOOLTIP_ANCHOR_TTL: Duration = Duration::from_secs(2);
const IDLE_CACHE_TRIM_DELAY: Duration = Duration::from_secs(10);
const DEEP_IDLE_CACHE_TRIM_DELAY: Duration = Duration::from_secs(30);
const GPU_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// 对象级局部可视化编辑会话：任务栏媒体栏/计时器岛与各桌面卡片互不串扰。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct LocalEditSessions {
    taskbar_scope: Option<TaskbarEditScope>,
    desktop_cards: BTreeSet<String>,
}

impl LocalEditSessions {
    const fn is_taskbar_active(&self) -> bool {
        self.taskbar_scope.is_some()
    }

    const fn taskbar_scope(&self) -> Option<TaskbarEditScope> {
        self.taskbar_scope
    }

    fn set_taskbar_scope(&mut self, scope: Option<TaskbarEditScope>) {
        self.taskbar_scope = scope;
    }

    fn toggle_card(&mut self, card_id: &str) -> bool {
        if self.desktop_cards.contains(card_id) {
            self.desktop_cards.remove(card_id);
            false
        } else {
            self.desktop_cards.insert(card_id.to_owned());
            true
        }
    }

    fn is_card_editing(&self, card_id: &str) -> bool {
        self.desktop_cards.contains(card_id)
    }

    fn exit_card(&mut self, card_id: &str) -> bool {
        self.desktop_cards.remove(card_id)
    }
}

/// 探测失败后的保护策略：父窗口完好且已有有效布局时，短暂 UIA 忙碌/超时绝不触发 `host.hide()`。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProbeFailureAction {
    KeepLayoutAndRetry,
    HideHost,
}

const fn decide_probe_failure_action(
    has_valid_layout: bool,
    parent_intact: bool,
    consecutive_failures: u32,
    probe_age_ms: u64,
) -> ProbeFailureAction {
    if !parent_intact || !has_valid_layout {
        return ProbeFailureAction::HideHost;
    }
    if consecutive_failures >= PROBE_FAILURE_HIDE_THRESHOLD
        && probe_age_ms > PROBE_STALE_HIDE_MAX_AGE_MS
    {
        return ProbeFailureAction::HideHost;
    }
    ProbeFailureAction::KeepLayoutAndRetry
}

/// 探测过期后的保护策略：父窗口完好且已有有效布局时，仅超过长时间阈值才隐藏宿主。
const fn should_hide_on_stale_probe(
    has_valid_layout: bool,
    parent_intact: bool,
    probe_age_ms: u64,
) -> bool {
    if !parent_intact || !has_valid_layout {
        return probe_age_ms > PROBE_HIDE_MAX_AGE_MS;
    }
    probe_age_ms > PROBE_STALE_HIDE_MAX_AGE_MS
}

/// WinEvent 前台切换 / Shell 重排驱动的短窗口 Z-order 复核调度器。
#[derive(Clone, Debug, Default)]
struct ZOrderRecheckTracker {
    pending: [Option<Instant>; 4],
}

impl ZOrderRecheckTracker {
    fn arm(&mut self, now: Instant) {
        for (slot, delay_ms) in self.pending.iter_mut().zip(Z_ORDER_RECHECK_DELAYS_MS) {
            *slot = Some(now + Duration::from_millis(delay_ms));
        }
    }

    fn take_due(&mut self, now: Instant) -> bool {
        let mut fired = false;
        for slot in &mut self.pending {
            if let Some(deadline) = *slot
                && now >= deadline
            {
                *slot = None;
                fired = true;
            }
        }
        fired
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.pending.into_iter().flatten().min()
    }
}

const fn rect_to_screen(rect: RECT) -> ScreenRect {
    ScreenRect::new(rect.left, rect.top, rect.right, rect.bottom)
}

/// 仅沿任务栏横轴平移且尺寸不变时可复用稳定定位，随自动隐藏任务栏平滑滑动。
#[cfg(test)]
const fn can_reuse_placement(stable_rect: RECT, current_rect: RECT, vertical: bool) -> bool {
    motion_can_reuse_placement(
        rect_to_screen(stable_rect),
        rect_to_screen(current_rect),
        vertical,
    )
}

/// 判断自动隐藏任务栏是否仅剩屏幕边缘触发带（<= 4 px）。
#[cfg(test)]
const fn is_auto_hidden_rect(taskbar_rect: RECT, monitor: RECT, vertical: bool) -> bool {
    is_hidden_at_edge(
        rect_to_screen(taskbar_rect),
        rect_to_screen(monitor),
        vertical,
    )
}

#[derive(Clone, Copy, Debug, Default)]
struct FramePacer {
    last_animation_frame: Option<Instant>,
}

impl FramePacer {
    fn can_render_animation(&self, now: Instant) -> bool {
        self.last_animation_frame
            .is_none_or(|prev| now.saturating_duration_since(prev) >= MIN_ANIMATION_FRAME_INTERVAL)
    }

    fn mark_animation_frame(&mut self, now: Instant) {
        self.last_animation_frame = Some(now);
    }

    fn next_animation_deadline(&self, any_animating: bool, now: Instant) -> Option<Instant> {
        if !any_animating {
            return None;
        }
        Some(match self.last_animation_frame {
            Some(prev) => prev + MIN_ANIMATION_FRAME_INTERVAL,
            None => now,
        })
    }
}

struct LoopSkinCache {
    prefs_ptr: usize,
    cover_ptr: usize,
    cover_size: [u32; 2],
    cover_weak: Option<std::sync::Weak<[u8]>>,
    sampled_light: Option<bool>,
    skin: af_skin::Skin,
}

fn resolve_skin_cached<'a>(
    cache: &'a mut Option<LoopSkinCache>,
    prefs: &preferences::Preferences,
    prefs_ptr: usize,
    cover: Option<&media::DecodedCover>,
    sampled_light: Option<bool>,
) -> &'a af_skin::Skin {
    let cover_ptr = cover.map_or(0, |c| Arc::as_ptr(&c.pixels) as *const u8 as usize);
    let cover_size = cover.map_or([0, 0], |c| c.size);
    let hit = cache.as_ref().is_some_and(|entry| {
        entry.prefs_ptr == prefs_ptr
            && entry.cover_ptr == cover_ptr
            && entry.cover_size == cover_size
            && entry.sampled_light == sampled_light
            && match (&entry.cover_weak, cover) {
                (Some(weak), Some(c)) => weak
                    .upgrade()
                    .is_some_and(|upgraded| Arc::ptr_eq(&upgraded, &c.pixels)),
                (None, None) => true,
                _ => false,
            }
    });
    if !hit {
        let skin = match sampled_light {
            None => prefs.resolve_independent_surface_skin(cover.map(|c| c.pixels.as_ref())),
            Some(light) => {
                prefs.resolve_skin_with_light(cover.map(|c| c.pixels.as_ref()), Some(light))
            }
        };
        *cache = Some(LoopSkinCache {
            prefs_ptr,
            cover_ptr,
            cover_size,
            cover_weak: cover.map(|c| Arc::downgrade(&c.pixels)),
            sampled_light,
            skin,
        });
    }
    &cache.as_ref().expect("skin cache populated").skin
}

fn spans_overlap(a: Span, b: Span) -> bool {
    a.start < b.end && b.start < a.end
}

fn should_cancel_drag_on_probe_change(
    old_occupied: &[Span],
    new_occupied: &[Span],
    length_px: i32,
    drag_original: Span,
    preview_span: Option<Span>,
) -> bool {
    if old_occupied == new_occupied {
        return false;
    }
    let old_safe = safe_segments(length_px, old_occupied);
    let new_safe = safe_segments(length_px, new_occupied);
    if old_safe == new_safe {
        return false;
    }
    if new_occupied.iter().any(|&occ| {
        spans_overlap(occ, drag_original)
            || preview_span.is_some_and(|preview| spans_overlap(occ, preview))
    }) {
        return true;
    }
    let active_span = preview_span.unwrap_or(drag_original);
    let Some(old_seg) = old_safe
        .iter()
        .copied()
        .find(|seg| seg.contains(active_span))
    else {
        return true;
    };
    let Some(new_seg) = new_safe
        .iter()
        .copied()
        .find(|seg| seg.contains(active_span))
    else {
        return true;
    };
    (new_seg.start > old_seg.start && new_seg.start >= active_span.start.saturating_sub(8))
        || (new_seg.end < old_seg.end && new_seg.end <= active_span.end.saturating_add(8))
}

fn resolve_toolbar_host_idx(
    hosts: &[Host],
    active_edit_host_hwnd: &mut Option<u64>,
) -> Option<usize> {
    let preferred = active_edit_host_hwnd.and_then(|hwnd| {
        hosts.iter().position(|h| {
            h.identity.hwnd == hwnd && h.enabled && !h.moving && !h.fullscreen_occluded
        })
    });
    let chosen = preferred.or_else(|| {
        hosts
            .iter()
            .position(|h| h.enabled && !h.moving && !h.fullscreen_occluded)
    });
    if let Some(idx) = chosen {
        *active_edit_host_hwnd = Some(hosts[idx].identity.hwnd);
    }
    chosen
}

fn persist_host_layout(
    host: &Host,
    media_client: &media::Client,
    live_preferences: &Arc<preferences::Preferences>,
) -> Option<Arc<preferences::Preferences>> {
    let next_layout = host.persist_taskbar_layout(media_client, live_preferences)?;
    Some(Arc::new(
        live_preferences.with_taskbar_layout(&host.display, Some(next_layout)),
    ))
}

fn resolve_media_epoch(
    has_active_taskbar_host: bool,
    generation: u64,
    desktop_card_enabled: bool,
    track_toast_enabled: bool,
) -> u64 {
    if has_active_taskbar_host || desktop_card_enabled || track_toast_enabled {
        generation.max(1)
    } else {
        0
    }
}

fn is_menu_origin_valid(hosts: &[Host], origin: Option<&menu::Origin>) -> bool {
    origin.is_none_or(|origin| {
        !LOCATION_EVENTS.with(|events| events.borrow().contains(&origin.hwnd))
            && hosts.iter().any(|host| {
                let control_ok = if origin.note.is_some() {
                    host.live
                        .as_ref()
                        .and_then(|live| live.visible.as_ref())
                        .and_then(controls::Visible::note)
                        .is_some()
                } else {
                    origin.control.is_none_or(|node| {
                        host.live
                            .as_ref()
                            .and_then(|live| live.visible.as_ref())
                            .and_then(|view| view.button(node))
                            .is_some()
                    })
                };
                host.identity.hwnd == origin.hwnd
                    && host.identity.generation == origin.generation
                    && host.enabled
                    && !host.moving
                    && control_ok
                    // SAFETY: 这里只复核 HWND 是否仍存在。
                    && unsafe { IsWindow(Some(host.hwnd)).as_bool() }
            })
    })
}

fn recover_if_gpu_lost(
    gpu: &mut gpu_context::SharedGpuContext,
    hosts: &mut Vec<Host>,
    desktop_card: &mut desktop_card::DesktopMediaCard,
    timer_card: &mut timer_card::DesktopTimerCard,
    overlays: &mut hover_bar::OverlayManager,
    wave3: &mut wave3_overlays::Wave3Overlays,
    force_taskbar_scan: &mut bool,
) -> bool {
    if !gpu.is_device_lost() {
        return false;
    }
    overlays.destroy();
    wave3.destroy();
    desktop_card.release_gpu_surface();
    timer_card.release_gpu_surface();
    hosts.clear();
    *force_taskbar_scan = true;
    gpu.destroy();
    let _ = gpu.record_device_lost(Instant::now());
    af_diagnostics::warning("AF-HOST-013", "shared_gpu_device_lost_rebuilding");
    true
}

#[allow(clippy::too_many_arguments)]
pub(super) fn desktop_loop(
    duration: Option<u64>,
    edit_mode: &mut bool,
    preferences: &mut BTreeMap<String, Vec<Island>>,
    demo_motion: bool,
    live_diagnostics: bool,
    live_input: bool,
    live_media: bool,
    external_stop: Option<Arc<AtomicBool>>,
) -> Result<HostExit, String> {
    let worker = probe::worker();
    let mut shell_hooks = win32::ShellHooks::new();
    let mut frame_pacer = FramePacer::default();
    let initial_system_appearance = preferences::SystemAppearanceSnapshot::read();
    let mut local_system_appearance: Option<preferences::SystemAppearanceSnapshot> =
        Some(initial_system_appearance);
    let mut last_fg_signature: Option<win32::ForegroundSignature> = None;
    let mut last_fg_poll = Instant::now() - FOREGROUND_POLL_INTERVAL;
    let mut last_fullscreen_eval = Instant::now() - FULLSCREEN_EVAL_INTERVAL;
    let mut card_fullscreen_occluded = false;
    let mut timer_card_fullscreen_occluded = false;
    let mut card_window_occluded = false;
    let mut timer_card_window_occluded = false;
    let mut last_song_ptr: Option<(usize, std::sync::Weak<media::Song>)> = None;
    let mut last_trim_track_key: Option<(String, String, String)> = None;
    let mut luminance_service = live_media.then(|| {
        // SAFETY: GetCurrentThreadId 返回当前消息线程 ID，无指针参数。
        bg_sampler::AdaptiveLuminanceService::start(unsafe { GetCurrentThreadId() })
    });
    if let Some(service) = &luminance_service {
        let _ = service.request_system_appearance();
    }
    let mut media = live_media
        .then(media::Client::start)
        .transpose()
        .map_err(|error| error.to_string())?;
    let mut live_preferences = Arc::new(
        preferences::Preferences::default().with_system_appearance(initial_system_appearance),
    );
    let mut skin_cache: Option<LoopSkinCache> = None;
    let mut launch_selection = quick_launch::Selection::default();
    let mut ql_icons = quick_launch::IconCache::new();
    let mut idle_since: Option<Instant> = None;
    let mut idle_trimmed = false;
    let mut deep_idle_trimmed = false;
    // 共享 GPU 上下文必须声明在所有窗口宿主之前，确保异常提前返回时逆序先释放全部表面。
    let mut gpu = gpu_context::SharedGpuContext::new();
    let mut desktop_card = desktop_card::DesktopMediaCard::new();
    let mut timer_card = timer_card::DesktopTimerCard::new();
    let mut card_zorder = desktop_zorder::DesktopCardZOrderGuard::new();
    let mut last_card_zorder_check = Instant::now() - CARD_ZORDER_CHECK_INTERVAL;
    let mut last_timer_snapshot = af_contract::timer::Snapshot::default();
    let mut last_timer_display_sec: Option<String> = None;
    let mut overlays = hover_bar::OverlayManager::new();
    let mut wave3 = wave3_overlays::Wave3Overlays::new();
    let _loop_alive = Arc::new(());
    let mut lyrics_payload = media::LyricsPayload::default();
    let mut last_lyrics_lease: Option<bool> = None;
    let mut last_hovered_host: Option<u64> = None;
    let mut last_hovered_hover_action: Option<hover_bar::HoverAction> = None;
    let mut hover_bar_last_sample_rect: Option<RECT> = None;
    let mut last_wheel_tooltip_anchor: Option<(RECT, RECT, hover_bar::TaskbarEdge, Instant)> = None;
    let mut last_wheel_tooltip_dpi = 0_u32;
    let mut last_wheel_tooltip_from_hover = false;
    let mut last_audio_refresh: Option<Instant> = None;
    let mut tooltip_visible = false;
    let mut esc_was_down = false;
    let mut edit_sessions = LocalEditSessions {
        taskbar_scope: (*edit_mode).then_some(TaskbarEditScope::MediaBar),
        desktop_cards: BTreeSet::new(),
    };
    let mut z_recheck = ZOrderRecheckTracker::default();
    let mut active_edit_host_hwnd: Option<u64> = None;
    let mut tray = if live_media {
        match tray::Tray::new() {
            Ok(tray) => Some(tray),
            Err(_) => {
                af_diagnostics::warning("AF-HOST-002", "tray_unavailable");
                None
            }
        }
    } else {
        None
    };
    let power_monitor = power::PowerSessionMonitor::new()
        .map_err(|_| af_diagnostics::warning("AF-HOST-013", "power_monitor_unavailable"))
        .ok();
    let mut was_paused = false;
    let mut fonts = None;
    let mut fonts_failed = false;
    let mut diagnostics = (live_diagnostics || live_input || live_media)
        .then(|| diagnostics::Publisher::start(live_input))
        .transpose()
        .map_err(|error| error.to_string())?;
    let start = Instant::now();
    let mut generation = 0;
    let mut hosts: Vec<Host> = Vec::new();
    let mut cached_parents: Vec<HWND> = Vec::new();
    let mut last_taskbar_scan = Instant::now() - TASKBAR_SCAN_INTERVAL;
    let mut force_taskbar_scan = true;
    let mut inflight: Option<u64> = None;
    let mut last_probe = Instant::now() - PROBE_STEADY_INTERVAL;
    let mut last_motion_poll = Instant::now() - Duration::from_secs(1);
    let mut last_z_check = Instant::now();
    let mut last_bg_drift_check = Instant::now();
    let mut last_gpu_poll = Instant::now();
    let mut failures = 0;
    let mut consecutive_probe_failures = 0_u32;
    let mut exit_kind = HostExit::Normal;
    loop {
        let mut message = MSG::default();
        let mut quit = false;
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                if message.message == WM_QUIT
                    || (message.message == WM_HOTKEY && message.wParam.0 == 1)
                {
                    quit = true;
                }
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if quit
            || duration.is_some_and(|d| start.elapsed().as_secs() >= d)
            || external_stop
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            break;
        }
        let loop_now = Instant::now();
        if loop_now.saturating_duration_since(last_gpu_poll) >= GPU_POLL_INTERVAL {
            gpu.poll_nonblocking();
            last_gpu_poll = loop_now;
        }
        if recover_if_gpu_lost(
            &mut gpu,
            &mut hosts,
            &mut desktop_card,
            &mut timer_card,
            &mut overlays,
            &mut wave3,
            &mut force_taskbar_scan,
        ) {
            last_hovered_host = None;
            last_hovered_hover_action = None;
            last_wheel_tooltip_anchor = None;
            last_wheel_tooltip_from_hover = false;
        }
        let system_paused = power_monitor
            .as_ref()
            .is_some_and(power::PowerSessionMonitor::is_paused);
        if was_paused && !system_paused {
            let resume_now = Instant::now();
            gpu.reset_recovery_backoff();
            force_taskbar_scan = true;
            last_probe = resume_now - PROBE_STEADY_INTERVAL;
            last_fullscreen_eval = resume_now - FULLSCREEN_EVAL_INTERVAL;
            if let Some(service) = &mut luminance_service {
                let _ = service.request_system_appearance();
                for host in &hosts {
                    service.trigger(
                        bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                        bg_sampler::SampleTrigger::Immediate,
                        resume_now,
                    );
                }
            }
        }
        was_paused = system_paused;
        let mut system_appearance_dirty = false;
        if !system_paused
            && let Some(visual) = power_monitor
                .as_ref()
                .map(power::PowerSessionMonitor::take_visual_changes)
            && visual.any()
        {
            let now = Instant::now();
            if visual.theme_changed || visual.display_changed {
                if let Some(service) = &mut luminance_service {
                    let _ = service.request_system_appearance();
                    for host in &hosts {
                        service.trigger(
                            bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                            bg_sampler::SampleTrigger::ThemeOrWallpaper,
                            now,
                        );
                    }
                    service.invalidate_surface(bg_sampler::SurfaceSampleKey::HoverBar);
                } else {
                    system_appearance_dirty = true;
                }
                if visual.display_changed {
                    gpu.reset_recovery_backoff();
                    last_fullscreen_eval = now - FULLSCREEN_EVAL_INTERVAL;
                }
                hover_bar_last_sample_rect = None;
            } else if visual.wallpaper_changed {
                if let Some(service) = &mut luminance_service {
                    for host in &hosts {
                        service.trigger(
                            bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                            bg_sampler::SampleTrigger::ThemeOrWallpaper,
                            now,
                        );
                    }
                    service.invalidate_surface(bg_sampler::SurfaceSampleKey::HoverBar);
                }
                hover_bar_last_sample_rect = None;
            }
        }
        let mut prefs_updated = false;
        if let Some(next) = media.as_mut().and_then(media::Client::take_preferences) {
            prefs_updated = true;
            if !live_preferences.taskbar_enabled() && next.taskbar_enabled() {
                force_taskbar_scan = true;
            }
            for host in &mut hosts {
                if host.drag.is_none() {
                    if !next.media_bar.auto_width {
                        host.restore_islands_from_prefs(next.as_ref());
                    } else {
                        host.sync_islands_from_prefs(next.as_ref(), true);
                    }
                }
                host.dirty = true;
            }
            live_preferences = if let Some(snap) = local_system_appearance {
                Arc::new(next.with_system_appearance(snap))
            } else {
                next
            };
            skin_cache = None;
            if !live_preferences.system_transparency {
                for host in &mut hosts {
                    host.sampled_is_light = None;
                }
                if let Some(service) = &mut luminance_service {
                    service.clear_all();
                }
                hover_bar_last_sample_rect = None;
            } else if live_preferences.theme_follows_system()
                && let Some(service) = &mut luminance_service
            {
                let now = Instant::now();
                for host in &hosts {
                    if host.sampled_is_light.is_none() {
                        service.trigger(
                            bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                            bg_sampler::SampleTrigger::Immediate,
                            now,
                        );
                    }
                }
            }
            if let (Some(fonts), Some(family)) = (
                fonts.as_mut(),
                live_preferences.appearance.font_family.as_deref(),
            ) {
                let _ = af_render::ensure_font_family(fonts, family);
            }
        }
        let mut lyrics_updated = false;
        if let Some(next_lyrics) = media.as_mut().and_then(media::Client::take_lyrics) {
            lyrics_payload = next_lyrics;
            lyrics_updated = true;
        }
        let now_ms = start.elapsed().as_millis() as u64;
        let taskbar_enabled = live_preferences.taskbar_enabled();
        let taskbar_active = !system_paused && taskbar_enabled;
        if !taskbar_enabled {
            if !hosts.is_empty() {
                hosts.clear();
                last_hovered_host = None;
                last_wheel_tooltip_anchor = None;
            }
            cached_parents.clear();
            shell_hooks.sync_explorer_pids(&[]);
            LOCATION_EVENTS.with(|events| events.borrow_mut().clear());
            let _ = win32::take_obstacle_events();
        } else if !system_paused {
            // 将 EnumWindows(enum_taskbars) 移出高频帧路径，改为事件或 750ms 低频节流扫描。
            let unknown_location_event = LOCATION_EVENTS.with(|events| {
                events
                    .borrow()
                    .iter()
                    .any(|id| !cached_parents.iter().any(|p| p.0 as u64 == *id))
            });
            let dead_parent = cached_parents
                .iter()
                .any(|p| !unsafe { IsWindow(Some(*p)).as_bool() });
            let scan_elapsed = last_taskbar_scan.elapsed();
            if force_taskbar_scan
                || (hosts.is_empty() && scan_elapsed >= TASKBAR_EMPTY_SCAN_MIN_INTERVAL)
                || dead_parent
                || unknown_location_event
                || scan_elapsed >= TASKBAR_SCAN_INTERVAL
            {
                match scan_taskbar_parents(&cached_parents) {
                    Ok(scanned_parents) => {
                        cached_parents = scanned_parents;
                    }
                    Err(_) => {
                        cached_parents.retain(|p| unsafe { IsWindow(Some(*p)).as_bool() });
                        failures += 1;
                        if failures <= 3 {
                            af_diagnostics::warning("AF-HOST-005", "taskbar_scan_failed");
                        }
                    }
                }
                last_taskbar_scan = Instant::now();
                force_taskbar_scan = false;
                shell_hooks.sync_explorer_pids(&cached_parents);
            }
        } else {
            cached_parents.retain(|p| unsafe { IsWindow(Some(*p)).as_bool() });
        }
        if taskbar_enabled {
            let before_retain = hosts.len();
            hosts.retain(|h| {
                cached_parents.contains(&h.parent)
                    && unsafe {
                        GetWindowThreadProcessId(h.hwnd, None) == GetCurrentThreadId()
                            && GetParent(h.hwnd).ok() == Some(h.parent)
                    }
            });
            if hosts.len() < before_retain {
                af_diagnostics::event_warn(
                    "AF-HOST-025",
                    "host_removed",
                    "parent_lost_or_reparented",
                    None,
                );
            }
            LOCATION_EVENTS.with(|events| {
                events
                    .borrow_mut()
                    .retain(|id| cached_parents.iter().any(|p| p.0 as u64 == *id))
            });
        }
        let mut host_created = false;
        if taskbar_active {
            for parent in cached_parents.iter().copied() {
                if let Some(n) = hosts.iter().position(|h| h.parent == parent) {
                    let host = &mut hosts[n];
                    let Ok((identity, screen, display, _visible)) =
                        geometry(parent, host.identity.generation)
                    else {
                        host.hide("geometry_failed");
                        continue;
                    };
                    if identity != host.identity || display != host.display {
                        af_diagnostics::event_info(
                            "AF-HOST-025",
                            "host_removed",
                            "identity_or_display_changed",
                        );
                        hosts.remove(n);
                    } else {
                        let moved = LOCATION_EVENTS
                            .with(|events| events.borrow_mut().remove(&(parent.0 as u64)));
                        // SAFETY: 只读查询父任务栏窗口是否仍处于系统可见态（自动隐藏停靠边缘时仍为可见）。
                        let parent_window_visible = unsafe { IsWindowVisible(parent).as_bool() };
                        if !parent_window_visible {
                            host.screen = screen;
                            host.moving = true;
                            host.hide("parent_invisible");
                            if last_hovered_host == Some(host.identity.hwnd) {
                                last_wheel_tooltip_anchor = None;
                            }
                            continue;
                        }
                        let mon_rect = monitor_bounds(parent).map_or(screen, |(mon, _)| mon);
                        let rect_changed = !rect_equal(screen, host.screen);
                        let prev_motion = host.motion;
                        let allow_stable_sample = !moved
                            && loop_now.saturating_duration_since(host.last_motion_sample_at)
                                >= MOTION_SAMPLE_INTERVAL;
                        let next_motion = observe_motion(
                            prev_motion,
                            rect_to_screen(screen),
                            rect_to_screen(mon_rect),
                            identity.vertical,
                            allow_stable_sample,
                        );
                        if rect_changed || allow_stable_sample {
                            host.last_motion_sample_at = loop_now;
                        }
                        host.screen = screen;
                        host.motion = next_motion;
                        host.moving = next_motion.is_presentation_suspended();

                        if rect_changed || next_motion != prev_motion {
                            let reusable = host.has_reusable_placement(screen);
                            let content_empty = !host.enabled || host.region_rects.is_empty();
                            let visibility =
                                resolve_host_visibility(next_motion, content_empty, reusable);

                            if next_motion.is_moving {
                                host.stable_since = loop_now;
                                if last_hovered_host == Some(host.identity.hwnd) {
                                    last_wheel_tooltip_anchor = None;
                                }
                                if visibility == TaskbarHostVisibility::Visible {
                                    // 自动隐藏任务栏滑出/收起动画期：复用稳定几何并保持鼠标穿透，随父任务栏平滑移动。
                                    if !host.window_visible {
                                        host.reveal_for_motion();
                                    } else {
                                        host.suspend_for_motion();
                                    }
                                } else {
                                    if !reusable {
                                        generation += 1;
                                        host.identity.generation = generation;
                                        host.stable_screen = screen;
                                        host.gate = Acceptance::default();
                                        host.probe = None;
                                    }
                                    host.hide("taskbar_moved_or_hidden");
                                }
                            } else if next_motion.is_hidden {
                                // 稳定收起至屏幕边缘（<= 4px）：主动隐藏并穿透，绝不吞噬 2px 唤出事件，保留稳定布局供下次滑出复用。
                                host.collapse_for_auto_hide();
                                if last_hovered_host == Some(host.identity.hwnd) {
                                    last_wheel_tooltip_anchor = None;
                                }
                                if !prev_motion.is_hidden {
                                    af_diagnostics::event_info(
                                        "AF-HOST-026",
                                        "taskbar_auto_hide",
                                        "collapsed",
                                    );
                                }
                            } else if prev_motion.is_moving || prev_motion.is_hidden {
                                // 弹出动画经连续两次 50ms 稳定采样后恢复交互与单次干净 UIA 核对。
                                if !reusable {
                                    host.gate = Acceptance::default();
                                    host.probe = None;
                                    host.layout = None;
                                }
                                host.resume_after_motion(screen, now_ms, loop_now);
                                af_diagnostics::event_info(
                                    "AF-HOST-026",
                                    "taskbar_auto_hide",
                                    "restored",
                                );
                            }
                        } else if moved && !host.moving {
                            // 几何与可见性未变时不隐藏闪烁，仅标记待冷却 UIA 重探。
                            host.location_dirty_at = Some(loop_now);
                        }
                        continue;
                    }
                }
                if !gpu.can_attempt_recovery(loop_now) {
                    continue;
                }
                // 无原生任务栏/隐藏/被替换壳层加固：在创建子窗口前核验几何、可见性、DWM 遮蔽与宿主 PID。
                let mut parent_pid = 0_u32;
                // SAFETY: 只读查询候选任务栏父窗口所属 PID。
                unsafe {
                    GetWindowThreadProcessId(parent, Some(&mut parent_pid));
                }
                let cloaked = win32::is_window_cloaked(parent);
                let embeddable =
                    geometry(parent, generation)
                        .ok()
                        .is_some_and(|(ident, _, _, visible)| {
                            win32::is_embeddable_taskbar_geometry(
                                ident.length_px,
                                ident.thickness_px,
                                visible,
                                cloaked,
                                parent_pid,
                            )
                        });
                if !embeddable {
                    continue;
                }
                generation += 1;
                match Host::create(
                    &mut gpu,
                    parent,
                    generation,
                    preferences,
                    live_media.then_some(live_preferences.as_ref()),
                ) {
                    Ok(host) => {
                        if let Some(service) = &mut luminance_service {
                            service.trigger(
                                bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                                bg_sampler::SampleTrigger::Immediate,
                                loop_now,
                            );
                        }
                        hosts.push(host);
                        host_created = true;
                    }
                    Err(_) => {
                        failures += 1;
                        if failures <= 3 {
                            af_diagnostics::warning("AF-HOST-006", "host_create_failed");
                        }
                        continue;
                    }
                }
            }
            let obstacle_events = win32::take_obstacle_events();
            if !obstacle_events.is_empty() {
                z_recheck.arm(loop_now);
                for host in &mut hosts {
                    if !host.moving && obstacle_events.contains(&(host.parent.0 as u64)) {
                        host.location_dirty_at = Some(loop_now);
                        if !host.fullscreen_occluded {
                            host.ensure_above_explorer_siblings();
                        }
                    }
                }
            }
        }
        if let Some(service) = &mut luminance_service {
            let live_hwnds: Vec<u64> = hosts.iter().map(|h| h.identity.hwnd).collect();
            service.retain_taskbars(&live_hwnds);
            for event in service.poll() {
                match event {
                    bg_sampler::SamplerEvent::SystemAppearance(snap) => {
                        let changed = local_system_appearance != Some(snap);
                        local_system_appearance = Some(snap);
                        if changed
                            || live_preferences.system_light != snap.light
                            || live_preferences.system_transparency != snap.transparency
                            || live_preferences.system_contrast != snap.contrast
                            || live_preferences.system_accent != snap.accent
                        {
                            live_preferences =
                                Arc::new(live_preferences.with_system_appearance(snap));
                            skin_cache = None;
                            prefs_updated = true;
                            for host in &mut hosts {
                                host.dirty = true;
                            }
                        }
                        if !snap.transparency {
                            for host in &mut hosts {
                                host.sampled_is_light = None;
                            }
                            service.clear_all();
                            hover_bar_last_sample_rect = None;
                        } else if live_preferences.theme_follows_system() {
                            let now = Instant::now();
                            for host in &hosts {
                                service.trigger(
                                    bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                                    bg_sampler::SampleTrigger::ThemeOrWallpaper,
                                    now,
                                );
                            }
                            service.invalidate_surface(bg_sampler::SurfaceSampleKey::HoverBar);
                            hover_bar_last_sample_rect = None;
                        }
                    }
                    bg_sampler::SamplerEvent::Sample(outcome) => match outcome.key {
                        bg_sampler::SurfaceSampleKey::HoverBar
                        | bg_sampler::SurfaceSampleKey::Overlay(_) => {
                            continue;
                        }
                        bg_sampler::SurfaceSampleKey::Taskbar(hwnd) => {
                            if !live_preferences.theme_follows_system()
                                || !live_preferences.system_transparency
                            {
                                continue;
                            }
                            if let Some(host) = hosts.iter_mut().find(|h| {
                                h.identity.hwnd == hwnd
                                    && h.identity.generation == outcome.generation
                            }) {
                                let lum_changed =
                                    match (host.sampled_bg_luminance, outcome.median_luminance) {
                                        (Some(a), Some(b)) => (a - b).abs() >= 0.03,
                                        (None, Some(_)) | (Some(_), None) => true,
                                        (None, None) => false,
                                    };
                                if outcome.is_light != host.sampled_is_light || lum_changed {
                                    host.sampled_is_light = outcome.is_light;
                                    host.sampled_bg_luminance = outcome.median_luminance;
                                    host.dirty = true;
                                }
                            }
                        }
                    },
                }
            }
        }
        let mut win_event = false;
        let mut fg_sig_changed = false;
        let mut should_eval_card_occlusion = false;
        if !system_paused {
            win_event = win32::take_window_state_changed();
            fg_sig_changed = if win_event || last_fg_poll.elapsed() >= FOREGROUND_POLL_INTERVAL {
                last_fg_poll = loop_now;
                let next_sig = win32::read_foreground_signature();
                let changed = next_sig != last_fg_signature;
                last_fg_signature = next_sig;
                changed
            } else {
                false
            };
            let should_eval_fullscreen = win_event
                || fg_sig_changed
                || host_created
                || last_fullscreen_eval.elapsed() >= FULLSCREEN_EVAL_INTERVAL;
            if win_event || fg_sig_changed {
                if taskbar_active {
                    // WinEvent 前台切换瞬时置顶并装载短窗口复核，覆盖开始菜单/控制中心 XAML 动画延迟重排。
                    z_recheck.arm(loop_now);
                    for host in hosts
                        .iter_mut()
                        .filter(|h| !h.moving && !h.fullscreen_occluded)
                    {
                        host.ensure_above_explorer_siblings();
                    }
                } else if desktop_card.hwnd().is_some() || timer_card.hwnd().is_some() {
                    z_recheck.arm(loop_now);
                }
            }
            if should_eval_fullscreen {
                last_fullscreen_eval = loop_now;
                should_eval_card_occlusion = true;
                let adaptive_bg =
                    live_preferences.theme_follows_system() && live_preferences.system_transparency;
                let mut newly_occluded = false;
                for host in &mut hosts {
                    let report = monitor_bounds(host.parent)
                        .map(|(mon, _)| win32::inspect_monitor_fullscreen_covered(mon))
                        .unwrap_or(win32::FullscreenCoverReport {
                            covered: false,
                            reason: "no_monitor",
                        });
                    if report.covered && !host.fullscreen_occluded {
                        af_diagnostics::event_info(
                            "AF-HOST-021",
                            "fullscreen_enter",
                            report.reason,
                        );
                        host.fullscreen_occluded = true;
                        host.release_scratch();
                        newly_occluded = true;
                    } else if !report.covered && host.fullscreen_occluded {
                        af_diagnostics::event_info("AF-HOST-021", "fullscreen_exit", report.reason);
                        host.fullscreen_occluded = false;
                        host.dirty = true;
                        host.clear_surface_backoff();
                        if let Some(p) = &mut host.probe {
                            p.at_ms = now_ms;
                        }
                        host.location_dirty_at = Some(loop_now);
                        if adaptive_bg && let Some(service) = &mut luminance_service {
                            service.trigger(
                                bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                                bg_sampler::SampleTrigger::Immediate,
                                loop_now,
                            );
                        }
                    }
                }
                if newly_occluded
                    && let Some(service) = &luminance_service
                    && !hosts.is_empty()
                    && hosts.iter().all(|h| h.fullscreen_occluded)
                {
                    service.release_buffer();
                }
                if (win_event || fg_sig_changed)
                    && adaptive_bg
                    && let Some(service) = &mut luminance_service
                {
                    for host in &hosts {
                        if !host.moving && !host.fullscreen_occluded {
                            service.trigger(
                                bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                                bg_sampler::SampleTrigger::WindowState,
                                loop_now,
                            );
                        }
                    }
                }
                card_fullscreen_occluded = !desktop_card.is_pinned()
                    && desktop_card
                        .monitor_rect()
                        .is_some_and(win32::is_monitor_fullscreen_covered);
                timer_card_fullscreen_occluded = !timer_card.is_pinned()
                    && timer_card
                        .monitor_rect()
                        .is_some_and(win32::is_monitor_fullscreen_covered);
            }
        }
        while let Ok(result) = worker.results.try_recv() {
            let request = inflight.take();
            match result {
                Ok(probe) if now_ms.saturating_sub(probe.at_ms) <= PROBE_ACCEPT_MAX_AGE_MS => {
                    if consecutive_probe_failures > 0 {
                        af_diagnostics::event_info_ms(
                            "AF-HOST-022",
                            "probe_recovered",
                            "ok",
                            now_ms.saturating_sub(probe.at_ms),
                        );
                        consecutive_probe_failures = 0;
                    }
                    if let Some(host) = hosts
                        .iter_mut()
                        .find(|h| h.identity == probe.identity && !h.moving)
                    {
                        if host
                            .probe
                            .as_ref()
                            .is_some_and(|prev| probe::should_preserve_stable_probe(prev, &probe))
                        {
                            // 右键菜单/弹出层切换瞬间返回残缺锚点：保持旧稳定快照并刷新有效期，绝不回退跳动。
                            if let Some(prev) = &mut host.probe {
                                prev.at_ms = now_ms;
                            }
                            continue;
                        }
                        if let Some(d) = host.drag.as_ref()
                            && let Some(old) = host.probe.as_ref()
                        {
                            let preview_span = host.preview.as_ref().and_then(|p| {
                                p.islands.iter().find(|i| i.id == d.id).map(|i| i.span)
                            });
                            if should_cancel_drag_on_probe_change(
                                &old.occupied,
                                &probe.occupied,
                                probe.identity.length_px,
                                d.original,
                                preview_span,
                            ) {
                                host.drag = None;
                                host.preview = None;
                                host.insertion_px = None;
                                host.hover_edit_edge = None;
                                host.dirty = true;
                                win32::release_capture_self(host.hwnd, &host.inbox);
                            }
                        }
                        host.probe = Some(probe);
                        if host.drag.is_none() {
                            host.sync_islands_from_prefs(live_preferences.as_ref(), !*edit_mode);
                        }
                    }
                }
                Err(msg)
                    if msg == probe::PROBE_ERR_MENU_ACTIVE
                        || msg == probe::PROBE_ERR_ZORDER_UNREACHED =>
                {
                    // 任务栏右键菜单/开始菜单或沉浸 band 提升期间：保住旧稳定快照并刷新有效期，不计入失败退避，不触发重探风暴。
                    if let Some(hwnd) = request
                        && let Some(host) = hosts.iter_mut().find(|h| h.identity.hwnd == hwnd)
                        && let Some(prev) = &mut host.probe
                    {
                        let parent_intact = geometry(host.parent, host.identity.generation)
                            .ok()
                            .is_some_and(|(ident, screen, _, visible)| {
                                visible && ident == host.identity && rect_equal(screen, host.screen)
                            });
                        if parent_intact {
                            prev.at_ms = now_ms;
                        }
                    }
                }
                outcome => {
                    failures += 1;
                    consecutive_probe_failures = consecutive_probe_failures.saturating_add(1);
                    let err_tag = match &outcome {
                        Ok(_) => "probe_stale_drop",
                        Err(msg) if msg.starts_with("probe_err_") => msg.as_str(),
                        Err(_) => "probe_failed",
                    };
                    if consecutive_probe_failures == 1
                        || consecutive_probe_failures.is_multiple_of(5)
                    {
                        af_diagnostics::event_warn(
                            "AF-HOST-003",
                            "probe_error",
                            err_tag,
                            Some("AF-HOST-003"),
                        );
                    }
                    if let Some(hwnd) = request
                        && let Some(host) = hosts.iter_mut().find(|h| h.identity.hwnd == hwnd)
                    {
                        let parent_intact = geometry(host.parent, host.identity.generation)
                            .ok()
                            .is_some_and(|(ident, screen, _, visible)| {
                                visible && ident == host.identity && rect_equal(screen, host.screen)
                            });
                        let probe_age_ms = host
                            .probe
                            .as_ref()
                            .map_or(u64::MAX, |p| now_ms.saturating_sub(p.at_ms));
                        let action = decide_probe_failure_action(
                            host.layout.is_some(),
                            parent_intact,
                            consecutive_probe_failures,
                            probe_age_ms,
                        );
                        if action == ProbeFailureAction::HideHost {
                            if host.gate.failure(&host.identity, now_ms).is_none() {
                                host.hide("probe_failed");
                            }
                        } else {
                            // 开始菜单/控制中心引发短暂 UIA 超时或忙碌：保留既有布局并立即标记重探。
                            host.location_dirty_at = Some(loop_now);
                        }
                    }
                }
            }
        }
        let reduced_motion =
            (last_motion_poll.elapsed() >= Duration::from_secs(1)).then(|| !animations_enabled());
        if reduced_motion.is_some() {
            last_motion_poll = Instant::now();
        }
        let epoch = resolve_media_epoch(
            hosts.iter().any(|host| !host.moving),
            generation,
            live_preferences.desktop_card_enabled(),
            live_preferences.notifications.enabled,
        );
        if let Some(media) = &mut media {
            media.set_epoch(epoch);
            if fonts.is_none() && !fonts_failed {
                match media.take_fonts() {
                    Ok(mut loaded) => {
                        if let (Some(f), Some(family)) = (
                            loaded.as_mut(),
                            live_preferences.appearance.font_family.as_deref(),
                        ) {
                            let _ = af_render::ensure_font_family(f, family);
                        }
                        fonts = loaded;
                    }
                    Err(_) => {
                        fonts_failed = true;
                        failures += 1;
                        if failures <= 3 {
                            af_diagnostics::warning("AF-HOST-007", "fonts_init_failed");
                        }
                    }
                }
            }
        }
        let exiting = tray.as_ref().is_some_and(|tray| tray.exiting);
        let song = (!exiting)
            .then(|| media.as_ref().and_then(media::Client::song))
            .flatten();
        let cover = song
            .as_ref()
            .and_then(|song| media.as_ref()?.cover(epoch, song));
        let spectrum = media.as_ref().and_then(media::Client::spectrum);
        let metrics_snapshot = media.as_ref().and_then(media::Client::metrics);
        let is_playing = song.as_ref().is_some_and(|s| s.playing);

        let mut next_edit_signal: Option<bool> = None;
        if let Some(media_client) = &mut media {
            next_edit_signal = media_client.take_layout_edit_signal();
        }
        let mut publish_edit_after_exit = false;
        let mut enter_edit_from_signal = false;
        if live_media
            && let Some(signal_active) = next_edit_signal
            && signal_active != edit_sessions.is_taskbar_active()
        {
            edit_sessions.set_taskbar_scope(signal_active.then_some(TaskbarEditScope::MediaBar));
            *edit_mode = signal_active;
            if signal_active {
                enter_edit_from_signal = true;
                active_edit_host_hwnd = hosts
                    .iter()
                    .find(|h| h.enabled && !h.moving && !h.fullscreen_occluded)
                    .map(|h| h.identity.hwnd);
                for host in &mut hosts {
                    host.enter_edit_mode_with_scope(
                        live_preferences.as_ref(),
                        TaskbarEditScope::MediaBar,
                    );
                }
            } else {
                publish_edit_after_exit = false;
                active_edit_host_hwnd = None;
                for host in &mut hosts {
                    if host.dirty_persisted {
                        if let Some(media_client) = &media
                            && let Some(updated) =
                                persist_host_layout(host, media_client, &live_preferences)
                        {
                            live_preferences = updated;
                            skin_cache = None;
                        }
                        host.dirty_persisted = false;
                    }
                    host.exit_edit_mode();
                    host.sync_islands_from_prefs(
                        live_preferences.as_ref(),
                        live_preferences.media_bar.auto_width,
                    );
                    host.dirty = true;
                }
            }
        }
        if enter_edit_from_signal {
            overlays.hide_all();
            wave3.dismiss_interactive();
            tooltip_visible = false;
            last_hovered_hover_action = None;
            last_wheel_tooltip_anchor = None;
        }
        if let Some(tray) = tray.as_mut() {
            tray.set_edit_mode(*edit_mode);
        }

        let timer_now_unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .unwrap_or(0);
        let timer_snapshot = if let Some(media_client) = &mut media {
            media_client.set_timer_lease(live_preferences.timer_plugin_enabled());
            if let Some((phase, count)) = media_client.take_timer_completed()
                && live_preferences.timer.notify_on_complete
            {
                wave3.notify_timer_completed(phase, count);
            }
            media_client.timer_snapshot()
        } else {
            af_contract::timer::Snapshot::default()
        };
        let timer_display_digits =
            af_widgets::resolve_timer_display(&timer_snapshot, timer_now_unix_ms).digits;
        let timer_visual_changed = last_timer_snapshot != timer_snapshot
            || last_timer_display_sec.as_deref() != Some(timer_display_digits.as_str());
        if timer_visual_changed {
            last_timer_snapshot = timer_snapshot.clone();
            last_timer_display_sec = Some(timer_display_digits);
            if live_preferences.timer_taskbar_enabled() {
                for host in &mut hosts {
                    host.dirty = true;
                }
            }
        }
        let taskbar_timer_wake_delay_ms = if live_preferences.timer_taskbar_enabled()
            && hosts
                .iter()
                .any(|h| h.enabled && !h.moving && !h.fullscreen_occluded)
        {
            af_widgets::next_timer_tick_delay_ms(&timer_snapshot, timer_now_unix_ms)
        } else {
            None
        };

        // SAFETY: 读取全局按键状态检测 Esc，无指针参数。
        let esc_down = unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } < 0;
        if live_media && esc_down && !esc_was_down {
            let dragging_any = desktop_card.is_dragging()
                || timer_card.is_dragging()
                || hosts.iter().any(|h| h.drag.is_some());
            let mut cursor = POINT::default();
            // SAFETY: 仅只读查询当前光标屏幕坐标，用于判定 Esc 作用域。
            let cursor_ok = unsafe { GetCursorPos(&mut cursor).is_ok() };
            let cursor_over_taskbar = cursor_ok
                && (hosts
                    .iter()
                    .filter_map(Host::screen_body_rect)
                    .any(|r| point_in_rect(cursor, r))
                    || hosts
                        .iter()
                        .filter_map(Host::screen_timer_rect)
                        .any(|r| point_in_rect(cursor, r))
                    || hosts
                        .iter()
                        .filter_map(Host::screen_metrics_rect)
                        .any(|r| point_in_rect(cursor, r))
                    || wave3
                        .edit_toolbar_rect()
                        .is_some_and(|r| point_in_rect(cursor, r)));
            let cursor_over_media_card = cursor_ok
                && desktop_card
                    .window_rect()
                    .is_some_and(|r| point_in_rect(cursor, r));
            let cursor_over_own_surface = cursor_over_taskbar
                || cursor_over_media_card
                || (cursor_ok
                    && timer_card
                        .window_rect()
                        .is_some_and(|r| point_in_rect(cursor, r)));
            let fg_is_own_or_shell = is_foreground_own_or_shell();
            if should_handle_escape(dragging_any, cursor_over_own_surface, fg_is_own_or_shell) {
                let mut consumed = desktop_card.cancel_drag() || timer_card.cancel_drag();
                if !consumed && cursor_over_media_card && edit_sessions.exit_card("media_card") {
                    consumed = true;
                }
                if !consumed && edit_sessions.is_taskbar_active() {
                    let mut cancelled_drag = false;
                    for host in &mut hosts {
                        if host.drag.take().is_some() {
                            host.preview = None;
                            host.insertion_px = None;
                            host.hover_edit_edge = None;
                            host.dirty = true;
                            cancelled_drag = true;
                            // SAFETY: 仅在仍由本窗口持有捕获时释放。
                            unsafe {
                                if GetCapture() == host.hwnd {
                                    let _ = ReleaseCapture();
                                }
                            }
                        }
                    }
                    if !cancelled_drag
                        && (cursor_over_taskbar || !edit_sessions.is_card_editing("media_card"))
                    {
                        edit_sessions.set_taskbar_scope(None);
                        *edit_mode = false;
                        publish_edit_after_exit = true;
                        consumed = true;
                    } else if cancelled_drag {
                        consumed = true;
                    }
                }
                if !consumed && edit_sessions.exit_card("media_card") {
                    consumed = true;
                }
                let _ = consumed;
            }
        }
        if publish_edit_after_exit {
            active_edit_host_hwnd = None;
            if let Some(media_client) = &media {
                for host in &mut hosts {
                    if host.dirty_persisted {
                        if let Some(updated) =
                            persist_host_layout(host, media_client, &live_preferences)
                        {
                            live_preferences = updated;
                            skin_cache = None;
                        }
                        host.dirty_persisted = false;
                    }
                    host.exit_edit_mode();
                    host.sync_islands_from_prefs(
                        live_preferences.as_ref(),
                        live_preferences.media_bar.auto_width,
                    );
                    host.dirty = true;
                }
                media_client.publish_layout_edit(false);
            } else {
                for host in &mut hosts {
                    host.exit_edit_mode();
                    host.dirty_persisted = false;
                    host.dirty = true;
                }
            }
            if let Some(tray) = tray.as_mut() {
                tray.set_edit_mode(false);
            }
        }
        esc_was_down = esc_down;

        if !exiting
            && *edit_mode
            && taskbar_active
            && let Some(media_client) = &media
            && let Some(idx) = resolve_toolbar_host_idx(&hosts, &mut active_edit_host_hwnd)
        {
            let display_id = hosts[idx].display.clone();
            let actions = wave3.poll_edit_toolbar_actions();
            for action in actions {
                match action {
                    wave3_overlays::edit_toolbar::EditToolbarAction::SetPlacement(mode) => {
                        let placement_changed =
                            live_preferences.media_bar.taskbar_placement != mode;
                        let mut updated =
                            live_preferences.with_media_bar_placement(Some(mode), None);
                        let mut next_layout =
                            live_preferences.effective_taskbar_layout(&display_id);
                        let mut layout_changed = false;
                        if let af_components::Surface::Taskbar { islands } =
                            &mut next_layout.surface
                            && let Some(main_idx) = islands
                                .iter()
                                .position(|i| i.id == "main")
                                .or_else(|| (!islands.is_empty()).then_some(0))
                        {
                            if islands[main_idx].offset_dip != 0 {
                                islands[main_idx].offset_dip = 0;
                                layout_changed = true;
                            }
                            if mode == af_contract::settings::TaskbarPlacementMode::Auto
                                && islands[main_idx].anchor != Anchor::Widgets
                            {
                                islands[main_idx].anchor = Anchor::Widgets;
                                layout_changed = true;
                            }
                        }
                        if layout_changed {
                            updated =
                                updated.with_taskbar_layout(&display_id, Some(next_layout.clone()));
                        }
                        if placement_changed || layout_changed {
                            live_preferences = Arc::new(updated);
                            skin_cache = None;
                            prefs_updated = true;
                            for h in &mut hosts {
                                h.gate.reset_for_explicit_change();
                                h.edit_entry_width_dip = None;
                                if mode
                                    != af_contract::settings::TaskbarPlacementMode::CenterAdjacent
                                {
                                    h.center_adjacent_side = None;
                                }
                                if h.drag.is_none() {
                                    h.sync_islands_from_prefs(
                                        live_preferences.as_ref(),
                                        live_preferences.media_bar.auto_width,
                                    );
                                }
                                if layout_changed && h.display == display_id {
                                    h.dirty_persisted = false;
                                }
                                h.dirty = true;
                            }
                            if placement_changed {
                                media_client.save_media_bar_placement(Some(mode), None);
                            }
                            if layout_changed {
                                media_client.save_taskbar_layout(display_id.clone(), next_layout);
                            }
                        }
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::ToggleAutoWidth => {
                        let next_auto = !live_preferences.media_bar.auto_width;
                        live_preferences = Arc::new(
                            live_preferences.with_media_bar_placement(None, Some(next_auto)),
                        );
                        skin_cache = None;
                        prefs_updated = true;
                        for h in &mut hosts {
                            if h.drag.is_none() {
                                if next_auto {
                                    h.sync_islands_from_prefs(live_preferences.as_ref(), true);
                                } else {
                                    h.restore_islands_from_prefs(live_preferences.as_ref());
                                }
                            }
                            h.dirty = true;
                        }
                        media_client.save_media_bar_placement(None, Some(next_auto));
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::SetSurfaceMode(mode) => {
                        let patch = preferences::MediaBarQuickPatch {
                            surface_mode: Some(mode),
                            ..Default::default()
                        };
                        let updated = live_preferences.with_media_bar_quick_patch(&patch);
                        if updated.appearance != live_preferences.appearance {
                            live_preferences = Arc::new(updated);
                            skin_cache = None;
                            prefs_updated = true;
                            for h in &mut hosts {
                                h.dirty = true;
                            }
                            media_client.save_media_bar_quick_patch(patch);
                        }
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::ToggleBlurredCoverBackdrop => {
                        let patch = preferences::MediaBarQuickPatch {
                            blurred_cover_backdrop: Some(
                                !live_preferences.appearance.blurred_cover_backdrop,
                            ),
                            ..Default::default()
                        };
                        live_preferences =
                            Arc::new(live_preferences.with_media_bar_quick_patch(&patch));
                        skin_cache = None;
                        prefs_updated = true;
                        for h in &mut hosts {
                            h.dirty = true;
                        }
                        media_client.save_media_bar_quick_patch(patch);
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::ToggleTaskbarBorder => {
                        let patch = preferences::MediaBarQuickPatch {
                            taskbar_border: Some(!live_preferences.appearance.taskbar_border),
                            ..Default::default()
                        };
                        live_preferences =
                            Arc::new(live_preferences.with_media_bar_quick_patch(&patch));
                        skin_cache = None;
                        prefs_updated = true;
                        for h in &mut hosts {
                            h.dirty = true;
                        }
                        media_client.save_media_bar_quick_patch(patch);
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::ToggleBottomProgressBar => {
                        let patch = preferences::MediaBarQuickPatch {
                            bottom_progress_bar: Some(
                                !live_preferences.media_bar.bottom_progress_bar,
                            ),
                            ..Default::default()
                        };
                        live_preferences =
                            Arc::new(live_preferences.with_media_bar_quick_patch(&patch));
                        skin_cache = None;
                        prefs_updated = true;
                        for h in &mut hosts {
                            h.dirty = true;
                        }
                        media_client.save_media_bar_quick_patch(patch);
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::SetHoverControlsMode(mode) => {
                        if live_preferences.media_bar.hover_controls_mode != mode {
                            let patch = preferences::MediaBarQuickPatch {
                                hover_mode: Some(mode),
                                ..Default::default()
                            };
                            live_preferences =
                                Arc::new(live_preferences.with_media_bar_quick_patch(&patch));
                            skin_cache = None;
                            prefs_updated = true;
                            for h in &mut hosts {
                                h.dirty = true;
                            }
                            media_client.save_media_bar_quick_patch(patch);
                        }
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::SetCoverHoverMode(mode) => {
                        let patch = preferences::MediaBarQuickPatch {
                            cover_hover: Some(mode),
                            ..Default::default()
                        };
                        live_preferences =
                            Arc::new(live_preferences.with_media_bar_quick_patch(&patch));
                        skin_cache = None;
                        prefs_updated = true;
                        for h in &mut hosts {
                            h.dirty = true;
                        }
                        media_client.save_media_bar_quick_patch(patch);
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::ToggleTooltipEnabled => {
                        let patch = preferences::MediaBarQuickPatch {
                            tooltip_enabled: Some(!live_preferences.media_bar.tooltip_enabled),
                            ..Default::default()
                        };
                        live_preferences =
                            Arc::new(live_preferences.with_media_bar_quick_patch(&patch));
                        skin_cache = None;
                        prefs_updated = true;
                        media_client.save_media_bar_quick_patch(patch);
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::OpenMoreSettings => {
                        if let Some(tray) = tray.as_mut() {
                            tray.execute_choice(media_client, menu::Choice::Settings);
                        }
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::ToggleUnit(toggle) => {
                        let mut next_layout =
                            live_preferences.effective_taskbar_layout(&display_id);
                        if wave3_overlays::edit_toolbar::apply_unit_toggle(&mut next_layout, toggle)
                        {
                            live_preferences = Arc::new(
                                live_preferences
                                    .with_taskbar_layout(&display_id, Some(next_layout.clone())),
                            );
                            skin_cache = None;
                            prefs_updated = true;
                            for h in hosts.iter_mut().filter(|h| h.display == display_id) {
                                h.gate.reset_for_explicit_change();
                                if h.drag.is_none() {
                                    h.sync_islands_from_prefs(
                                        live_preferences.as_ref(),
                                        live_preferences.media_bar.auto_width,
                                    );
                                }
                                h.dirty_persisted = false;
                                h.dirty = true;
                            }
                            media_client.save_taskbar_layout(display_id.clone(), next_layout);
                        }
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::ToggleNoMediaUnit(toggle) => {
                        let mut next_units = live_preferences.media_bar.no_media_main_units.clone();
                        if wave3_overlays::edit_toolbar::apply_no_media_unit_toggle(
                            &mut next_units,
                            toggle,
                        ) {
                            let patch = preferences::MediaBarQuickPatch {
                                no_media_main_units: Some(next_units),
                                ..Default::default()
                            };
                            live_preferences =
                                Arc::new(live_preferences.with_media_bar_quick_patch(&patch));
                            skin_cache = None;
                            prefs_updated = true;
                            for h in &mut hosts {
                                h.gate.reset_for_explicit_change();
                                if h.drag.is_none() {
                                    h.sync_islands_from_prefs(
                                        live_preferences.as_ref(),
                                        live_preferences.media_bar.auto_width,
                                    );
                                }
                                h.dirty = true;
                            }
                            media_client.save_media_bar_quick_patch(patch);
                        }
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::ToggleMetricKind(kind) => {
                        let mut next_enabled = live_preferences.metrics.enabled_metrics.clone();
                        if let Some(pos) = next_enabled.iter().position(|&k| k == kind) {
                            if next_enabled.len() <= 1 {
                                continue;
                            }
                            next_enabled.remove(pos);
                        } else {
                            next_enabled.push(kind);
                        }
                        let patch = preferences::MetricsQuickPatch {
                            enabled_metrics: Some(next_enabled),
                            ..Default::default()
                        };
                        live_preferences =
                            Arc::new(live_preferences.with_metrics_quick_patch(&patch));
                        skin_cache = None;
                        prefs_updated = true;
                        for h in &mut hosts {
                            h.dirty = true;
                        }
                        media_client.save_metrics_quick_patch(patch);
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::SetMetricsMode(mode) => {
                        if live_preferences.metrics.mode != mode {
                            let patch = preferences::MetricsQuickPatch {
                                mode: Some(mode),
                                ..Default::default()
                            };
                            live_preferences =
                                Arc::new(live_preferences.with_metrics_quick_patch(&patch));
                            skin_cache = None;
                            prefs_updated = true;
                            for h in &mut hosts {
                                h.dirty = true;
                            }
                            media_client.save_metrics_quick_patch(patch);
                        }
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::ResetDefault => {
                        match hosts[idx].edit_scope {
                            TaskbarEditScope::MediaBar => {
                                live_preferences = Arc::new(
                                    live_preferences.with_taskbar_layout(&display_id, None),
                                );
                                skin_cache = None;
                                prefs_updated = true;
                                for h in hosts.iter_mut().filter(|h| h.display == display_id) {
                                    h.gate.reset_for_explicit_change();
                                    h.edit_entry_width_dip = None;
                                    h.drag = None;
                                    h.preview = None;
                                    h.insertion_px = None;
                                    h.hover_edit_edge = None;
                                    h.dirty_persisted = false;
                                    h.restore_islands_from_prefs(live_preferences.as_ref());
                                    h.dirty = true;
                                }
                                media_client.reset_taskbar_layout(display_id.clone());
                            }
                            TaskbarEditScope::Timer => {
                                let mut next_layout =
                                    live_preferences.effective_taskbar_layout(&display_id);
                                reset_plugin_island_to_default(
                                    &mut next_layout,
                                    Unit::Timer,
                                    "timer",
                                    "detached-timer",
                                    -16,
                                    1,
                                );
                                live_preferences =
                                    Arc::new(live_preferences.with_taskbar_layout(
                                        &display_id,
                                        Some(next_layout.clone()),
                                    ));
                                skin_cache = None;
                                prefs_updated = true;
                                for h in hosts.iter_mut().filter(|h| h.display == display_id) {
                                    h.gate.reset_for_explicit_change();
                                    h.drag = None;
                                    h.preview = None;
                                    h.dirty_persisted = false;
                                    h.restore_islands_from_prefs(live_preferences.as_ref());
                                    h.dirty = true;
                                }
                                media_client.save_taskbar_layout(display_id.clone(), next_layout);
                            }
                            TaskbarEditScope::Metrics => {
                                let mut next_layout =
                                    live_preferences.effective_taskbar_layout(&display_id);
                                reset_plugin_island_to_default(
                                    &mut next_layout,
                                    Unit::Metrics,
                                    "metrics",
                                    "detached-metrics",
                                    -160,
                                    0,
                                );
                                let reset_metrics = af_contract::settings::MetricsSettings {
                                    enabled: live_preferences.metrics.enabled,
                                    show_in_taskbar: live_preferences.metrics.show_in_taskbar,
                                    ..Default::default()
                                };
                                live_preferences = Arc::new(
                                    live_preferences
                                        .with_taskbar_layout(&display_id, Some(next_layout.clone()))
                                        .with_metrics_settings(reset_metrics.clone()),
                                );
                                skin_cache = None;
                                prefs_updated = true;
                                for h in hosts.iter_mut().filter(|h| h.display == display_id) {
                                    h.gate.reset_for_explicit_change();
                                    h.drag = None;
                                    h.preview = None;
                                    h.dirty_persisted = false;
                                    h.restore_islands_from_prefs(live_preferences.as_ref());
                                    h.dirty = true;
                                }
                                media_client.save_taskbar_layout(display_id.clone(), next_layout);
                                media_client.save_metrics_settings(reset_metrics);
                            }
                        }
                    }
                    wave3_overlays::edit_toolbar::EditToolbarAction::Done => {
                        edit_sessions.set_taskbar_scope(None);
                        *edit_mode = false;
                        active_edit_host_hwnd = None;
                        if let Some(tray) = tray.as_mut() {
                            tray.set_edit_mode(false);
                        }
                        for h in &mut hosts {
                            if h.dirty_persisted {
                                if let Some(updated) =
                                    persist_host_layout(h, media_client, &live_preferences)
                                {
                                    live_preferences = updated;
                                    skin_cache = None;
                                    prefs_updated = true;
                                }
                                h.dirty_persisted = false;
                            }
                            h.exit_edit_mode();
                            h.sync_islands_from_prefs(
                                live_preferences.as_ref(),
                                live_preferences.media_bar.auto_width,
                            );
                            h.dirty = true;
                        }
                        media_client.publish_layout_edit(false);
                    }
                }
            }
        }

        let ql_icon_arrived = ql_icons.poll();
        if ql_icon_arrived {
            for host in &mut hosts {
                host.dirty = true;
            }
        }
        let song_changed = match (&last_song_ptr, &song) {
            (Some((ptr, weak)), Some(curr)) => {
                *ptr != Arc::as_ptr(curr) as usize
                    || weak.upgrade().is_none_or(|prev| !Arc::ptr_eq(&prev, curr))
            }
            (None, None) => false,
            _ => true,
        };
        last_song_ptr = song
            .as_ref()
            .map(|s| (Arc::as_ptr(s) as usize, Arc::downgrade(s)));
        if song_changed {
            skin_cache = None;
            let next_trim_key = song
                .as_ref()
                .map(|s| (s.source_id().to_owned(), s.title.clone(), s.artist.clone()));
            if next_trim_key != last_trim_track_key {
                last_trim_track_key = next_trim_key;
                if let Some(f) = fonts.as_mut() {
                    af_render::trim_shape_run_cache(f, 1);
                }
                gpu.trim_track_caches();
            }
        }
        let discrete_input_changed = prefs_updated
            || lyrics_updated
            || song_changed
            || ql_icon_arrived
            || reduced_motion.is_some();
        let allow_animation_present = frame_pacer.can_render_animation(loop_now);
        let mut prefs_ptr = Arc::as_ptr(&live_preferences) as usize;
        let overlay_opacity =
            (f32::from(live_preferences.appearance.card_overlay_opacity) / 100.0).clamp(0.0, 1.0);
        if taskbar_active {
            let mut auto_width_disabled_by_edit = false;
            for host in &mut hosts {
                if host.moving {
                    continue;
                }
                if host.edit_mode != *edit_mode {
                    if *edit_mode {
                        if live_media {
                            host.enter_edit_mode_with_scope(
                                live_preferences.as_ref(),
                                edit_sessions
                                    .taskbar_scope()
                                    .unwrap_or(TaskbarEditScope::MediaBar),
                            );
                        } else {
                            host.edit_mode = true;
                            host.dirty = true;
                            host.clear_live_interaction();
                        }
                    } else {
                        host.exit_edit_mode();
                    }
                }
                if let Some(reduced) = reduced_motion {
                    host.reduced_motion = reduced;
                }
                if let Some(media_client) = &media {
                    if *edit_mode {
                        let was_hovered = host.hovered.is_some();
                        let was_edge = host.hover_edit_edge.is_some();
                        let (committed, edit_menu_pt) = host.input_with_menu(true);
                        let requested_disable_auto_width = host.take_auto_width_disable_request();
                        let disable_auto_width =
                            requested_disable_auto_width && live_preferences.media_bar.auto_width;
                        if committed {
                            active_edit_host_hwnd = Some(host.identity.hwnd);
                            if let Some(updated) =
                                persist_host_layout(host, media_client, &live_preferences)
                            {
                                live_preferences = if disable_auto_width {
                                    Arc::new(updated.with_media_bar_placement(None, Some(false)))
                                } else {
                                    updated
                                };
                                skin_cache = None;
                                prefs_ptr = Arc::as_ptr(&live_preferences) as usize;
                                host.dirty_persisted = false;
                            }
                        }
                        if disable_auto_width {
                            if live_preferences.media_bar.auto_width {
                                live_preferences = Arc::new(
                                    live_preferences.with_media_bar_placement(None, Some(false)),
                                );
                                skin_cache = None;
                                prefs_ptr = Arc::as_ptr(&live_preferences) as usize;
                            }
                            if host.drag.is_none() {
                                host.restore_islands_from_prefs(live_preferences.as_ref());
                            }
                            media_client.save_media_bar_placement(None, Some(false));
                            auto_width_disabled_by_edit = true;
                        }
                        if let Some(pt) = edit_menu_pt
                            && let Some(tray) = tray.as_mut()
                        {
                            active_edit_host_hwnd = Some(host.identity.hwnd);
                            tray.set_edit_mode(true);
                            let hit_timer = host
                                .screen_timer_rect()
                                .is_some_and(|r| point_in_rect(pt, r));
                            let hit_metrics = host
                                .screen_metrics_rect()
                                .is_some_and(|r| point_in_rect(pt, r));
                            let (panel, target) = if hit_timer {
                                (menu::Panel::Timer, menu::EditTarget::TaskbarTimer)
                            } else if hit_metrics {
                                (menu::Panel::Metrics, menu::EditTarget::TaskbarMetrics)
                            } else {
                                match host.edit_scope {
                                    TaskbarEditScope::Timer => {
                                        (menu::Panel::Timer, menu::EditTarget::TaskbarTimer)
                                    }
                                    TaskbarEditScope::Metrics => {
                                        (menu::Panel::Metrics, menu::EditTarget::TaskbarMetrics)
                                    }
                                    TaskbarEditScope::MediaBar => {
                                        (menu::Panel::Context, menu::EditTarget::Taskbar)
                                    }
                                }
                            };
                            tray.request_anchored_for_target(
                                media_client,
                                panel,
                                pt,
                                None,
                                Some(menu::Origin {
                                    hwnd: host.identity.hwnd,
                                    generation: host.identity.generation,
                                    control: None,
                                    note: None,
                                }),
                                target,
                                true,
                            );
                        }
                        if host.drag.is_some()
                            || edit_menu_pt.is_some()
                            || committed
                            || ((host.hovered.is_some() || host.hover_edit_edge.is_some())
                                && (active_edit_host_hwnd.is_none()
                                    || (!was_hovered && host.hovered.is_some())
                                    || (!was_edge && host.hover_edit_edge.is_some())))
                        {
                            active_edit_host_hwnd = Some(host.identity.hwnd);
                        }
                    } else if !exiting {
                        host.media_input(
                            media_client,
                            tray.as_mut(),
                            &live_preferences,
                            &mut launch_selection,
                            &mut ql_icons,
                        );
                    }
                } else {
                    host.poll_hover();
                }
                if !live_media && (esc_down || !*edit_mode) {
                    host.drag = None;
                    host.preview = None;
                    host.insertion_px = None;
                    unsafe {
                        if GetCapture() == host.hwnd {
                            let _ = ReleaseCapture();
                        }
                    }
                }
                if !live_media && host.input(*edit_mode) && !demo_motion {
                    preferences.insert(host.display.clone(), host.islands.clone());
                }
                if demo_motion
                    && host.drag.is_none()
                    && let Some(probe) = &host.probe
                    && let Some(placement) = host
                        .layout
                        .as_ref()
                        .and_then(|l| l.islands.iter().find(|i| i.id == "main"))
                    && let Some(main) = host.islands.iter_mut().find(|i| i.main)
                {
                    let room = (placement.safe.len() - placement.span.len()).max(0);
                    let fraction = if (now_ms / 1800).is_multiple_of(2) {
                        0.12
                    } else {
                        0.36
                    };
                    let position = placement.safe.start + (f64::from(room) * fraction) as i32;
                    main.anchor = Anchor::Start;
                    main.offset_dip = f64::from(position - probe.anchor(Anchor::Start)) * 96.0
                        / f64::from(host.identity.dpi);
                }
                if !host.fullscreen_occluded && host.probe.is_some() {
                    if host.drag.is_none() && live_media {
                        host.sync_islands_from_prefs(
                            live_preferences.as_ref(),
                            live_preferences.media_bar.auto_width,
                        );
                        if live_preferences.media_bar.auto_width {
                            host.sync_auto_width_island();
                        } else if host.base_main_preferred_dip.is_some()
                            || host
                                .live
                                .as_ref()
                                .is_some_and(|l| l.auto_width_active || l.auto_width_dip.is_some())
                        {
                            host.restore_islands_from_prefs(live_preferences.as_ref());
                        }
                    }
                    let Some(probe) = &host.probe else {
                        continue;
                    };
                    let probe_age_ms = now_ms.saturating_sub(probe.at_ms);
                    let parent_intact = geometry(host.parent, host.identity.generation)
                        .ok()
                        .is_some_and(|(ident, screen, _, visible)| {
                            visible && ident == host.identity && rect_equal(screen, host.screen)
                        });
                    if should_hide_on_stale_probe(
                        host.layout.is_some(),
                        parent_intact,
                        probe_age_ms,
                    ) {
                        af_diagnostics::event_warn_ms(
                            "AF-HOST-022",
                            "probe_stale",
                            "probe_stale_age",
                            probe_age_ms,
                        );
                        host.hide("probe_stale");
                        continue;
                    }
                    if probe_age_ms > PROBE_HIDE_MAX_AGE_MS {
                        host.location_dirty_at = Some(loop_now);
                    }
                    let next = if host.drag.is_some() {
                        host.preview.clone().or_else(|| host.target.clone())
                    } else {
                        match host.gate.update(&host.identity, probe, &host.islands) {
                            Ok(layout) => layout,
                            Err(_) => {
                                failures += 1;
                                if failures <= 3 {
                                    af_diagnostics::warning("AF-HOST-008", "layout_update_failed");
                                }
                                continue;
                            }
                        }
                    };
                    let effective_cover_mode = preferences::effective_cover_hover_mode(
                        live_preferences.media_bar.cover_hover,
                    );
                    let hovered_cover = host
                        .live
                        .as_ref()
                        .is_some_and(|live| live.hovered_zone == controls::HitZone::Cover);
                    let suppress_inline_blur = wave3.has_interactive_open()
                        || (hovered_cover && effective_cover_mode == CoverHoverMode::Preview);
                    let hover_bar_locked_for_host =
                        overlays.hover_visible() && last_hovered_host == Some(host.identity.hwnd);
                    let queue_supported =
                        media.as_ref().is_some_and(media::Client::queue_supported);
                    let media_frame = if exiting || !live_preferences.taskbar_enabled() {
                        None
                    } else {
                        fonts.as_mut().map(|fonts| LiveFrame {
                            song: song.as_ref(),
                            cover: cover.clone(),
                            fonts,
                            prefs: live_preferences.as_ref(),
                            lyrics: &lyrics_payload,
                            quick_launch_selected: song
                                .is_none()
                                .then(|| launch_selection.current(&live_preferences.quick_launch))
                                .flatten(),
                            ql_icons: &mut ql_icons,
                            spectrum: spectrum.as_deref(),
                            metrics_snapshot: metrics_snapshot.as_deref(),
                            timer_snapshot: Some(&timer_snapshot),
                            timer_now_unix_ms,
                            edit_mode: *edit_mode,
                            suppress_inline_blur,
                            hover_bar_locked_for_host,
                            queue_supported,
                        })
                    };
                    if let Some(layout) = next {
                        let layout_changed = host.layout.as_ref() != Some(&layout);
                        let skip_paced_frame = !discrete_input_changed
                            && !layout_changed
                            && !host.has_discrete_dirty()
                            && host.has_live_animation()
                            && !allow_animation_present;
                        if !skip_paced_frame && host.frame(&mut gpu, layout, media_frame).is_err() {
                            failures += 1;
                            if failures <= 3 {
                                af_diagnostics::warning("AF-HOST-004", "present_failed");
                            }
                        }
                    }
                }
                // 纯事件驱动采样任务栏真实底层亮度（透明关闭或全屏遮挡时零抓屏）。
                if let Some(service) = &mut luminance_service
                    && live_preferences.theme_follows_system()
                    && live_preferences.system_transparency
                    && !host.moving
                    && !host.fullscreen_occluded
                    && service.take_due(
                        bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                        Instant::now(),
                        live_preferences.system_transparency,
                        host.fullscreen_occluded,
                    )
                {
                    let safe_spans = host
                        .layout
                        .as_ref()
                        .map(|l| l.safe.as_slice())
                        .unwrap_or(&[]);
                    let regions = bg_sampler::sample_regions(
                        host.screen,
                        host.screen_body_rect(),
                        safe_spans,
                        host.identity.vertical,
                        host.identity.dpi,
                    );
                    let _ = service.request_sample(
                        bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                        host.identity.generation,
                        regions,
                        host.sampled_is_light,
                    );
                }
            }
            if auto_width_disabled_by_edit {
                for host in &mut hosts {
                    if host.drag.is_none() {
                        host.restore_islands_from_prefs(live_preferences.as_ref());
                    }
                    host.dirty = true;
                }
            }
        }
        // 低频背景亮度漂移补采（仅在活跃桌面、透明开启且跟随系统时触发，消除白窗拖入后滞后）。
        if !system_paused
            && taskbar_active
            && live_preferences.theme_follows_system()
            && live_preferences.system_transparency
            && last_bg_drift_check.elapsed() >= BG_DRIFT_RESAMPLE_INTERVAL
            && let Some(service) = &mut luminance_service
        {
            last_bg_drift_check = loop_now;
            for host in &hosts {
                if !host.moving && !host.fullscreen_occluded {
                    service.trigger(
                        bg_sampler::SurfaceSampleKey::Taskbar(host.identity.hwnd),
                        bg_sampler::SampleTrigger::WindowState,
                        loop_now,
                    );
                }
            }
        }
        // 短窗口 WinEvent 复核优先驱动 Z-order 恢复；1500ms 稳态检查仅作低频兜底。
        let z_recheck_due = !system_paused && z_recheck.take_due(loop_now);
        if taskbar_active && (z_recheck_due || last_z_check.elapsed() >= Z_ORDER_CHECK_INTERVAL) {
            for host in hosts
                .iter_mut()
                .filter(|h| !h.moving && !h.fullscreen_occluded)
            {
                host.ensure_above_explorer_siblings();
            }
            if !z_recheck_due {
                last_z_check = Instant::now();
            }
        }
        // 桌面卡片 Win+D 免疫与 Z 序守护：必须在 `desktop_card.sync` / `timer_card.sync` 前刷新。
        // 普通不透明窗口全遮挡判定须紧随其后执行，确保 `Win+D` 抬升卡片后当帧即可解除遮挡并重绘。
        if !system_paused {
            let mut managed_cards = Vec::with_capacity(2);
            if let Some(hwnd) = desktop_card.hwnd() {
                managed_cards.push(desktop_zorder::ManagedDesktopCard {
                    hwnd,
                    pinned: desktop_card.is_pinned(),
                    fullscreen_occluded: card_fullscreen_occluded,
                });
            }
            if let Some(hwnd) = timer_card.hwnd() {
                managed_cards.push(desktop_zorder::ManagedDesktopCard {
                    hwnd,
                    pinned: timer_card.is_pinned(),
                    fullscreen_occluded: timer_card_fullscreen_occluded,
                });
            }
            let mut card_zorder_refreshed = false;
            if managed_cards.is_empty() {
                card_zorder.refresh(&[]);
            } else if win_event
                || fg_sig_changed
                || z_recheck_due
                || last_card_zorder_check.elapsed() >= CARD_ZORDER_CHECK_INTERVAL
            {
                card_zorder.refresh(&managed_cards);
                last_card_zorder_check = loop_now;
                card_zorder_refreshed = true;
            }
            if card_fullscreen_occluded
                || desktop_card.is_pinned()
                || desktop_card.is_dragging()
                || desktop_card.hwnd().is_none()
            {
                card_window_occluded = false;
            } else if should_eval_card_occlusion || z_recheck_due || card_zorder_refreshed {
                card_window_occluded = desktop_card
                    .hwnd()
                    .is_some_and(desktop_zorder::is_card_fully_occluded_by_opaque_windows);
            }
            if timer_card_fullscreen_occluded
                || timer_card.is_pinned()
                || timer_card.is_dragging()
                || timer_card.hwnd().is_none()
            {
                timer_card_window_occluded = false;
            } else if should_eval_card_occlusion || z_recheck_due || card_zorder_refreshed {
                timer_card_window_occluded = timer_card
                    .hwnd()
                    .is_some_and(desktop_zorder::is_card_fully_occluded_by_opaque_windows);
            }
        }
        let mut desktop_card_wants_frame = false;
        let mut desktop_card_wake_delay_ms: Option<u32> = None;
        let mut timer_card_wants_frame = false;
        let mut timer_card_wake_delay_ms: Option<u32> = None;
        let mut hover_bar_active = false;
        if let Some(media_client) = &mut media {
            if system_paused {
                media_client.set_spectrum_lease(
                    false,
                    live_preferences.media_bar.spectrum_source.to_target(),
                    live_preferences.media_bar.spectrum_ignore_endpoint_mute,
                    usize::from(live_preferences.media_bar.spectrum_bands),
                    live_preferences.media_bar.spectrum_fps,
                );
                media_client.set_metrics_lease(false, false);
                if last_lyrics_lease != Some(false) {
                    media_client.set_lyrics_enabled(false);
                    last_lyrics_lease = Some(false);
                }
            } else {
                let taskbar_wants_lyrics = !exiting
                    && live_preferences.taskbar_enabled()
                    && hosts.iter().any(|host| {
                        host.enabled
                            && !host.moving
                            && !host.fullscreen_occluded
                            && live_preferences
                                .all_visible_units(&host.display)
                                .contains(&Unit::Lyrics)
                    });
                let taskbar_wants_spectrum = live_preferences.taskbar_enabled()
                    && hosts.iter().any(|host| {
                        host.enabled
                            && !host.moving
                            && !host.fullscreen_occluded
                            && live_preferences
                                .all_visible_units(&host.display)
                                .contains(&Unit::Spectrum)
                    });
                let taskbar_wants_metrics = live_preferences.taskbar_enabled()
                    && hosts.iter().any(|host| {
                        host.enabled
                            && !host.moving
                            && !host.fullscreen_occluded
                            && live_preferences.effective_taskbar_wants_metrics(&host.display)
                    });
                let card_enabled = !exiting && live_preferences.desktop_card_enabled();
                let timer_card_enabled = !exiting && live_preferences.timer_desktop_card_enabled();
                let spectrum_target = live_preferences.media_bar.spectrum_source.to_target();
                let spectrum_ready =
                    is_playing || spectrum_target == af_contract::spectrum::Target::AllApplications;
                media_client.set_spectrum_lease(
                    !exiting
                        && spectrum_ready
                        && (taskbar_wants_spectrum || wave3.wants_spectrum()),
                    spectrum_target,
                    live_preferences.media_bar.spectrum_ignore_endpoint_mute,
                    usize::from(live_preferences.media_bar.spectrum_bands),
                    live_preferences.media_bar.spectrum_fps,
                );
                let wants_gpu = live_preferences
                    .metrics
                    .enabled_metrics
                    .contains(&MetricKind::Gpu);
                media_client.set_metrics_lease(!exiting && taskbar_wants_metrics, wants_gpu);

                if let Some(fonts) = fonts.as_mut() {
                    desktop_card.set_peer_rects(
                        timer_card
                            .window_rect()
                            .map(Into::into)
                            .into_iter()
                            .collect(),
                    );
                    desktop_card.set_edit_mode(edit_sessions.is_card_editing("media_card"));
                    let card_tick = desktop_card.sync(
                        &mut gpu,
                        card_enabled,
                        song.as_ref(),
                        cover.as_ref(),
                        &lyrics_payload,
                        live_preferences.as_ref(),
                        fonts,
                        media_client,
                        card_fullscreen_occluded || card_window_occluded,
                        allow_animation_present,
                    );
                    desktop_card_wants_frame = card_tick.wants_frame;
                    desktop_card_wake_delay_ms = card_tick.next_wake_delay_ms;
                    system_appearance_dirty |= card_tick.system_appearance_changed;
                    if let Some((btn_rect, card_work, card_dpi)) = card_tick.wheel_feedback_anchor {
                        let card_edge = card_tooltip_edge(btn_rect, card_work, card_dpi);
                        last_wheel_tooltip_anchor =
                            Some((btn_rect, card_work, card_edge, Instant::now()));
                        last_wheel_tooltip_dpi = card_dpi;
                        last_wheel_tooltip_from_hover = false;
                    }
                    if card_tick.placement_changed
                        && let Some(past) = loop_now.checked_sub(FULLSCREEN_EVAL_INTERVAL)
                    {
                        last_fullscreen_eval = past;
                    }
                    if let Some(pt) = card_tick.context_menu
                        && let Some(tray) = tray.as_mut()
                    {
                        tray.request_anchored_for_target(
                            media_client,
                            menu::Panel::Context,
                            pt,
                            None,
                            None,
                            menu::EditTarget::DesktopCard("media_card".into()),
                            edit_sessions.is_card_editing("media_card"),
                        );
                    }
                    if card_tick.open_audio_control
                        && let Some(tray) = tray.as_mut()
                    {
                        let mut pt = POINT::default();
                        // SAFETY: 仅读取当前光标屏幕坐标用于弹出音频控制面板。
                        unsafe {
                            let _ = GetCursorPos(&mut pt);
                        }
                        tray.request(media_client, menu::Panel::Audio(None), pt, None);
                    }

                    timer_card.set_peer_rects(
                        desktop_card
                            .window_rect()
                            .map(Into::into)
                            .into_iter()
                            .collect(),
                    );
                    let timer_tick = timer_card.sync(
                        &mut gpu,
                        timer_card_enabled,
                        &timer_snapshot,
                        timer_now_unix_ms,
                        live_preferences.as_ref(),
                        fonts,
                        timer_card_fullscreen_occluded || timer_card_window_occluded,
                        allow_animation_present,
                    );
                    timer_card_wants_frame = timer_tick.wants_frame;
                    timer_card_wake_delay_ms = timer_tick.next_wake_delay_ms;
                    system_appearance_dirty |= timer_tick.system_appearance_changed;
                    for action in timer_tick.timer_actions {
                        media_client.send_timer_action(action);
                    }
                    if let Some(placement) = timer_tick.placement_to_save {
                        media_client.save_desktop_card_placement(placement);
                    }
                    if timer_tick.disable_card {
                        media_client.disable_timer_card();
                    }
                    if timer_tick.placement_changed
                        && let Some(past) = loop_now.checked_sub(FULLSCREEN_EVAL_INTERVAL)
                    {
                        last_fullscreen_eval = past;
                    }
                    if let Some(pt) = timer_tick.context_menu
                        && let Some(tray) = tray.as_mut()
                    {
                        tray.request(media_client, menu::Panel::Timer, pt, None);
                    }
                    let timer_card_tip = timer_tick.hovered_control_tip;

                    // 单点仲裁歌词租约，避免桌面媒体卡、任务栏与完整大面板相互覆盖。
                    let wants_lyrics =
                        taskbar_wants_lyrics || desktop_card.wants_lyrics() || wave3.wants_lyrics();
                    if last_lyrics_lease != Some(wants_lyrics) {
                        media_client.set_lyrics_enabled(wants_lyrics);
                        last_lyrics_lease = Some(wants_lyrics);
                    }

                    // 栏外悬停控制条、封面预览与 ToolTip（封面区与栏外悬停触发互斥）。
                    let hovered_cover_hwnd = hosts
                        .iter()
                        .find(|h| {
                            h.enabled
                                && !h.moving
                                && h.live.as_ref().is_some_and(|live| {
                                    live.hovered_zone == controls::HitZone::Cover
                                })
                        })
                        .map(|h| h.identity.hwnd);
                    let trigger_hover_hwnd = hosts
                        .iter()
                        .find(|h| {
                            h.enabled
                                && !h.moving
                                && h.live.as_ref().is_some_and(|live| {
                                    live.hovered_bar
                                        && live.hovered_zone != controls::HitZone::Cover
                                })
                        })
                        .map(|h| h.identity.hwnd);
                    if trigger_hover_hwnd.is_some() {
                        last_hovered_host = trigger_hover_hwnd;
                    } else if hovered_cover_hwnd.is_some() {
                        last_hovered_host = hovered_cover_hwnd;
                    }
                    let mut cursor = POINT::default();
                    // SAFETY: 读取全局鼠标屏幕坐标判定悬停走廊；锁屏/UAC 安全桌面会失败。
                    let cursor_ok = unsafe { GetCursorPos(&mut cursor).is_ok() };
                    if !cursor_ok {
                        overlays.hide_all();
                        tooltip_visible = false;
                        last_hovered_hover_action = None;
                        last_wheel_tooltip_anchor = None;
                    }
                    let in_corridor = cursor_ok && overlays.is_pointer_in_corridor(cursor);
                    let target_hwnd = trigger_hover_hwnd
                        .or_else(|| {
                            last_hovered_host.filter(|id| {
                                in_corridor
                                    && hosts
                                        .iter()
                                        .any(|h| h.identity.hwnd == *id && h.enabled && !h.moving)
                            })
                        })
                        .or(hovered_cover_hwnd);
                    let target_host =
                        target_hwnd.and_then(|id| hosts.iter().find(|h| h.identity.hwnd == id));
                    let cover_host = hovered_cover_hwnd
                        .and_then(|id| hosts.iter().find(|h| h.identity.hwnd == id));
                    let hover_dpi = target_host.map_or(0, |h| h.identity.dpi);
                    if (last_wheel_tooltip_from_hover && target_host.is_some_and(|h| h.moving))
                        || last_wheel_tooltip_anchor
                            .is_some_and(|(_, _, _, at)| at.elapsed() > WHEEL_TOOLTIP_ANCHOR_TTL)
                    {
                        last_wheel_tooltip_anchor = None;
                        last_wheel_tooltip_from_hover = false;
                    }

                    let hover_mode = preferences::effective_hover_controls_mode(
                        live_preferences.media_bar.hover_controls_mode,
                    );
                    let effective_cover_mode = preferences::effective_cover_hover_mode(
                        live_preferences.media_bar.cover_hover,
                    );
                    let pointer_on_cover = hovered_cover_hwnd.is_some();
                    let trigger_hover = !exiting
                        && !*edit_mode
                        && cursor_ok
                        && song.is_some()
                        && hover_mode == HoverControlsMode::External
                        && trigger_hover_hwnd.is_some();
                    let force_hide_hover = exiting
                        || *edit_mode
                        || !cursor_ok
                        || song.is_none()
                        || wave3.has_interactive_open()
                        || hover_mode != HoverControlsMode::External
                        || target_host.is_none_or(|h| h.moving || !h.enabled)
                        || (pointer_on_cover && effective_cover_mode == CoverHoverMode::Preview);

                    let audio_preview = media_client.audio_preview();
                    if !force_hide_hover
                        && (trigger_hover || overlays.hover_visible())
                        && audio_preview.pending_volume.is_none()
                        && audio_preview.pending_output.is_none()
                        && audio_preview.pending_input.is_none()
                    {
                        let now = Instant::now();
                        let should_refresh = last_audio_refresh.is_none_or(|last| {
                            now.saturating_duration_since(last) >= Duration::from_secs(2)
                        });
                        if should_refresh {
                            media_client.refresh_audio_cache();
                            last_audio_refresh = Some(now);
                        }
                    }

                    let (hover_anchor, work_area, edge) = if let Some(host) = target_host
                        && let Some((mon_rect, work_rect)) = monitor_bounds(host.parent)
                    {
                        (
                            host.screen_body_rect().unwrap_or_default(),
                            work_rect,
                            taskbar_edge(&host.identity, host.screen, mon_rect),
                        )
                    } else {
                        (
                            RECT::default(),
                            RECT::default(),
                            hover_bar::TaskbarEdge::Bottom,
                        )
                    };

                    let hover_caps = hover_bar::HoverCapabilities {
                        playing: is_playing,
                        can_previous: song
                            .as_ref()
                            .is_some_and(|s| s.supports(MediaAction::Previous)),
                        can_play_pause: song.as_ref().and_then(|s| s.play_button()).is_some(),
                        can_next: song.as_ref().is_some_and(|s| s.supports(MediaAction::Next)),
                        show_queue: media_client.queue_supported(),
                        pending_output: audio_preview.pending_output.is_some(),
                        pending_input: audio_preview.pending_input.is_some(),
                        pending_volume: audio_preview.pending_volume.is_some(),
                    };

                    let hover_update = if !force_hide_hover
                        && (trigger_hover || in_corridor || overlays.hover_visible())
                        && !rect_equal(work_area, RECT::default())
                    {
                        let skin = resolve_skin_cached(
                            &mut skin_cache,
                            &live_preferences,
                            prefs_ptr,
                            cover.as_ref(),
                            None,
                        );
                        let predicted_rect = hover_bar::predicted_hover_rect(
                            hover_anchor,
                            work_area,
                            edge,
                            &live_preferences.media_bar.quick_control_buttons,
                            hover_caps.show_queue,
                            hover_dpi,
                            skin,
                        );
                        if (trigger_hover || overlays.hover_visible())
                            && !rect_equal(predicted_rect, RECT::default())
                            && let Some(service) = &mut luminance_service
                            && (hover_bar_last_sample_rect != Some(predicted_rect)
                                || service
                                    .cached_is_light(bg_sampler::SurfaceSampleKey::HoverBar)
                                    .is_none())
                        {
                            let regions = bg_sampler::hover_bar_sample_regions(
                                predicted_rect,
                                overlays.hover_visible(),
                                edge,
                                hover_dpi,
                            );
                            let prev =
                                service.cached_is_light(bg_sampler::SurfaceSampleKey::HoverBar);
                            if service.request_sample(
                                bg_sampler::SurfaceSampleKey::HoverBar,
                                0,
                                regions,
                                prev,
                            ) {
                                hover_bar_last_sample_rect = Some(predicted_rect);
                            }
                        }
                        let hover_is_light = luminance_service
                            .as_ref()
                            .and_then(|service| {
                                service.fallback_is_light(
                                    bg_sampler::SurfaceSampleKey::HoverBar,
                                    target_host.map(|h| h.identity.hwnd),
                                )
                            })
                            .or_else(|| target_host.and_then(|h| h.sampled_is_light));
                        let hover_skin =
                            hover_bar::resolve_adaptive_hover_skin(skin, hover_is_light);
                        overlays.update_hover_controls(
                            &mut gpu,
                            false,
                            trigger_hover,
                            pointer_on_cover,
                            hover_anchor,
                            work_area,
                            edge,
                            &live_preferences.media_bar.quick_control_buttons,
                            hover_caps,
                            hover_dpi,
                            &hover_skin,
                            fonts,
                        )
                    } else {
                        overlays.force_hide_hover_controls();
                        hover_bar_last_sample_rect = None;
                        hover_bar::HoverUpdate::default()
                    };
                    hover_bar_active = hover_update.wants_tick;
                    if !hover_update.visible && last_wheel_tooltip_from_hover {
                        last_wheel_tooltip_anchor = None;
                        last_wheel_tooltip_from_hover = false;
                    }
                    if !hover_update.visible && !trigger_hover {
                        hover_bar_last_sample_rect = None;
                    }

                    let lifetime = target_host
                        .and_then(|h| h.live.as_ref()?.visible.as_ref())
                        .map(controls::Visible::lifetime);
                    let make_origin = || {
                        target_host.map(|h| menu::Origin {
                            hwnd: h.identity.hwnd,
                            generation: h.identity.generation,
                            control: None,
                            note: None,
                        })
                    };
                    let anchor_menu_point =
                        |btn_anchor: RECT, edge: hover_bar::TaskbarEdge| match edge {
                            hover_bar::TaskbarEdge::Bottom => POINT {
                                x: (btn_anchor.left + btn_anchor.right) / 2,
                                y: target_host.map_or(btn_anchor.top, |h| h.screen.top),
                            },
                            hover_bar::TaskbarEdge::Top => POINT {
                                x: (btn_anchor.left + btn_anchor.right) / 2,
                                y: target_host.map_or(btn_anchor.bottom, |h| h.screen.bottom),
                            },
                            hover_bar::TaskbarEdge::Left => POINT {
                                x: target_host.map_or(btn_anchor.right, |h| h.screen.right),
                                y: (btn_anchor.top + btn_anchor.bottom) / 2,
                            },
                            hover_bar::TaskbarEdge::Right => POINT {
                                x: target_host.map_or(btn_anchor.left, |h| h.screen.left),
                                y: (btn_anchor.top + btn_anchor.bottom) / 2,
                            },
                        };
                    let make_taskbar_placement = |btn_anchor: RECT,
                                                  edge: hover_bar::TaskbarEdge|
                     -> Option<
                        wave3_overlays::surface::PopupPlacement,
                    > {
                        let host = target_host?;
                        Some(wave3_overlays::surface::PopupPlacement {
                            trigger_rect: btn_anchor,
                            taskbar_rect: host.screen,
                            edge,
                            align: wave3_overlays::surface::AnchorAlign::Center,
                        })
                    };

                    for event in hover_update.events {
                        match event {
                            hover_bar::HoverEvent::Click { action, anchor } => {
                                let pt = anchor_menu_point(anchor, edge);
                                match action {
                                    hover_bar::HoverAction::Previous => {
                                        if let (Some(track), Some(visible)) =
                                            (&song, lifetime.clone())
                                            && track.supports(MediaAction::Previous)
                                        {
                                            media_client.activate(media::Activation {
                                                visible,
                                                song: Arc::clone(track),
                                                action: MediaAction::Previous,
                                                _guard: None,
                                            });
                                        }
                                    }
                                    hover_bar::HoverAction::PlayPause => {
                                        if let (Some(track), Some(visible)) =
                                            (&song, lifetime.clone())
                                            && let Some(ma) = track.play_button()
                                        {
                                            media_client.activate(media::Activation {
                                                visible,
                                                song: Arc::clone(track),
                                                action: ma,
                                                _guard: None,
                                            });
                                        }
                                    }
                                    hover_bar::HoverAction::Next => {
                                        if let (Some(track), Some(visible)) =
                                            (&song, lifetime.clone())
                                            && track.supports(MediaAction::Next)
                                        {
                                            media_client.activate(media::Activation {
                                                visible,
                                                song: Arc::clone(track),
                                                action: MediaAction::Next,
                                                _guard: None,
                                            });
                                        }
                                    }
                                    hover_bar::HoverAction::OutputDevice => {
                                        if let Some(tray) = tray.as_mut() {
                                            tray.request_anchored(
                                                media_client,
                                                menu::Panel::Audio(Some(
                                                    af_audio::device::Direction::Output,
                                                )),
                                                pt,
                                                make_taskbar_placement(anchor, edge),
                                                make_origin(),
                                            );
                                        }
                                    }
                                    hover_bar::HoverAction::InputDevice => {
                                        if let Some(tray) = tray.as_mut() {
                                            tray.request_anchored(
                                                media_client,
                                                menu::Panel::Audio(Some(
                                                    af_audio::device::Direction::Input,
                                                )),
                                                pt,
                                                make_taskbar_placement(anchor, edge),
                                                make_origin(),
                                            );
                                        }
                                    }
                                    hover_bar::HoverAction::AppVolume => {
                                        if let Some(tray) = tray.as_mut() {
                                            tray.request_anchored(
                                                media_client,
                                                menu::Panel::Applications,
                                                pt,
                                                make_taskbar_placement(anchor, edge),
                                                make_origin(),
                                            );
                                        }
                                    }
                                    hover_bar::HoverAction::Queue => {
                                        if let Some(tray) = tray.as_mut() {
                                            tray.request(
                                                media_client,
                                                menu::Panel::Context,
                                                pt,
                                                make_origin(),
                                            );
                                        }
                                    }
                                }
                            }
                            hover_bar::HoverEvent::Wheel {
                                action,
                                steps,
                                anchor,
                            } => {
                                last_wheel_tooltip_anchor =
                                    Some((anchor, work_area, edge, Instant::now()));
                                last_wheel_tooltip_dpi = hover_dpi;
                                last_wheel_tooltip_from_hover = true;
                                match action {
                                    hover_bar::HoverAction::OutputDevice => {
                                        media_client.preview_audio_device(
                                            af_audio::device::Direction::Output,
                                            -steps,
                                        );
                                    }
                                    hover_bar::HoverAction::InputDevice => {
                                        media_client.preview_audio_device(
                                            af_audio::device::Direction::Input,
                                            -steps,
                                        );
                                    }
                                    hover_bar::HoverAction::AppVolume => {
                                        let delta =
                                            (steps.saturating_mul(2)).clamp(-100, 100) as i16;
                                        media_client.adjust_app_volume(delta);
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }

                    // 全表面统一 ActionControl 双级 ToolTip 路由（悬停栏 > 任务栏常驻/内联 > 桌面卡片 > 空闲小音符）。
                    let show_hints = live_preferences.media_bar.tooltip_hints_enabled;
                    let ql_selected_name = launch_selection
                        .current(&live_preferences.quick_launch)
                        .and_then(af_contract::settings::quick_launch_name);
                    let source_id = song.as_ref().map(|s| s.source_id());
                    let mut hover_tip_shown = false;
                    let mut control_tip_shown = false;
                    let mut ql_tip_shown = false;
                    if live_preferences.media_bar.tooltip_enabled
                        && !exiting
                        && !wave3.has_interactive_open()
                    {
                        if hover_update.visible
                            && let Some((action, btn_anchor)) = hover_update.hovered_button
                        {
                            let same_btn = last_hovered_hover_action == Some(action);
                            last_hovered_hover_action = Some(action);
                            let actions = hover_bar::hover_actions_from_config(
                                &live_preferences.media_bar.quick_control_buttons,
                                hover_caps.show_queue,
                            );
                            let controls = hover_bar::hover_action_controls(
                                &actions,
                                hover_caps,
                                &[],
                                audio_preview.output_tooltip(),
                                audio_preview.input_tooltip(),
                                audio_preview.volume_tooltip(source_id),
                            );
                            if let Some(ctrl) = controls.into_iter().find(|c| c.id == action) {
                                let (label, hint) = ctrl.tip.resolve(show_hints);
                                let skin = resolve_skin_cached(
                                    &mut skin_cache,
                                    &live_preferences,
                                    prefs_ptr,
                                    cover.as_ref(),
                                    None,
                                );
                                overlays.show_hover_tooltip(
                                    &mut gpu,
                                    action,
                                    label,
                                    hint,
                                    btn_anchor,
                                    work_area,
                                    edge,
                                    same_btn,
                                    hover_dpi,
                                    overlay_opacity,
                                    skin,
                                    fonts,
                                );
                                tooltip_visible = true;
                                hover_tip_shown = true;
                            }
                        } else if !*edit_mode
                            && cursor_ok
                            && let Some((tb_host, (control, btn_anchor))) =
                                hosts.iter().find_map(|h| {
                                    h.hovered_button_control(
                                        &live_preferences,
                                        &audio_preview,
                                        source_id,
                                        ql_selected_name,
                                    )
                                    .map(|found| (h, found))
                                })
                            && let Some((mon_rect, work_rect)) = monitor_bounds(tb_host.parent)
                        {
                            let control_edge =
                                taskbar_edge(&tb_host.identity, tb_host.screen, mon_rect);
                            let control_id =
                                taskbar_tooltip_control_id(tb_host.identity.hwnd, control.id);
                            let (primary, secondary) = control.tip.resolve(show_hints);
                            let skin = resolve_skin_cached(
                                &mut skin_cache,
                                &live_preferences,
                                prefs_ptr,
                                cover.as_ref(),
                                None,
                            );
                            overlays.show_control_tooltip(
                                &mut gpu,
                                control_id,
                                primary,
                                secondary,
                                btn_anchor,
                                work_rect,
                                control_edge,
                                tb_host.identity.dpi,
                                overlay_opacity,
                                skin,
                                fonts,
                            );
                            tooltip_visible = true;
                            control_tip_shown = true;
                        } else if cursor_ok
                            && let Some((tb_host, (tip, timer_anchor))) =
                                hosts.iter().find_map(|h| {
                                    h.hovered_timer_control(&timer_snapshot, timer_now_unix_ms)
                                        .map(|found| (h, found))
                                })
                            && let Some((mon_rect, work_rect)) = monitor_bounds(tb_host.parent)
                        {
                            let control_edge =
                                taskbar_edge(&tb_host.identity, tb_host.screen, mon_rect);
                            let control_id = (5_u64 << 60) | (tb_host.identity.hwnd & 0xFFFF_FFFF);
                            let (primary, secondary) = tip.resolve(show_hints);
                            let skin = resolve_skin_cached(
                                &mut skin_cache,
                                &live_preferences,
                                prefs_ptr,
                                cover.as_ref(),
                                None,
                            );
                            overlays.show_control_tooltip(
                                &mut gpu,
                                control_id,
                                primary,
                                secondary,
                                timer_anchor,
                                work_rect,
                                control_edge,
                                tb_host.identity.dpi,
                                overlay_opacity,
                                skin,
                                fonts,
                            );
                            tooltip_visible = true;
                            control_tip_shown = true;
                        } else if cursor_ok && let Some(tc_tip) = timer_card_tip.as_ref() {
                            let control_id = hash_card_control_id(&tc_tip.control_id);
                            let (primary, secondary) = tc_tip.tip.resolve(show_hints);
                            let card_edge =
                                card_tooltip_edge(tc_tip.anchor_rect, tc_tip.work_area, tc_tip.dpi);
                            let skin = resolve_skin_cached(
                                &mut skin_cache,
                                &live_preferences,
                                prefs_ptr,
                                cover.as_ref(),
                                None,
                            );
                            overlays.show_control_tooltip(
                                &mut gpu,
                                control_id,
                                primary,
                                secondary,
                                tc_tip.anchor_rect,
                                tc_tip.work_area,
                                card_edge,
                                tc_tip.dpi,
                                overlay_opacity,
                                skin,
                                fonts,
                            );
                            tooltip_visible = true;
                            control_tip_shown = true;
                        } else if cursor_ok
                            && let Some(card_tip) = card_tick.hovered_control_tip.as_ref()
                        {
                            let control_id = hash_card_control_id(&card_tip.control_id);
                            let (primary, secondary) = card_tip.tip.resolve(show_hints);
                            let card_edge = card_tooltip_edge(
                                card_tip.anchor_rect,
                                card_tip.work_area,
                                card_tip.dpi,
                            );
                            let skin = resolve_skin_cached(
                                &mut skin_cache,
                                &live_preferences,
                                prefs_ptr,
                                cover.as_ref(),
                                None,
                            );
                            overlays.show_control_tooltip(
                                &mut gpu,
                                control_id,
                                primary,
                                secondary,
                                card_tip.anchor_rect,
                                card_tip.work_area,
                                card_edge,
                                card_tip.dpi,
                                overlay_opacity,
                                skin,
                                fonts,
                            );
                            tooltip_visible = true;
                            control_tip_shown = true;
                        } else if !*edit_mode
                            && cursor_ok
                            && song.is_none()
                            && let Some(ql_host) = hosts.iter().find(|h| h.hovered_note())
                            && let Some(note_anchor) = ql_host.screen_note_rect()
                            && let Some((mon_rect, work_rect)) = monitor_bounds(ql_host.parent)
                        {
                            let (primary_tip, secondary_tip) = if let Some(name) = ql_selected_name
                            {
                                (
                                    name,
                                    show_hints.then_some(quick_launch::QUICK_LAUNCH_TOOLTIP_HINT),
                                )
                            } else {
                                ("快速启动", show_hints.then_some("单击打开应用列表"))
                            };
                            let note_edge =
                                taskbar_edge(&ql_host.identity, ql_host.screen, mon_rect);
                            let skin = resolve_skin_cached(
                                &mut skin_cache,
                                &live_preferences,
                                prefs_ptr,
                                cover.as_ref(),
                                None,
                            );
                            overlays.show_quick_launch_tooltip(
                                &mut gpu,
                                primary_tip,
                                secondary_tip.unwrap_or(""),
                                note_anchor,
                                work_rect,
                                note_edge,
                                ql_host.identity.dpi,
                                overlay_opacity,
                                skin,
                                fonts,
                            );
                            tooltip_visible = true;
                            ql_tip_shown = true;
                        }
                    }
                    if !hover_tip_shown {
                        last_hovered_hover_action = None;
                        overlays.clear_hover_tooltip();
                    }
                    if !control_tip_shown {
                        overlays.clear_control_tooltip();
                    }
                    if !ql_tip_shown {
                        overlays.clear_quick_launch_tooltip();
                    }

                    let show_cover = !exiting
                        && !*edit_mode
                        && cursor_ok
                        && song.is_some()
                        && !wave3.has_interactive_open()
                        && effective_cover_mode == CoverHoverMode::Preview
                        && cover_host.is_some();
                    if show_cover
                        && let Some(host) = cover_host
                        && let Some(cover_anchor) = host.screen_cover_rect()
                        && let Some((mon_rect, work_rect)) = monitor_bounds(host.parent)
                    {
                        let cover_edge = taskbar_edge(&host.identity, host.screen, mon_rect);
                        let skin = resolve_skin_cached(
                            &mut skin_cache,
                            &live_preferences,
                            prefs_ptr,
                            cover.as_ref(),
                            None,
                        );
                        let (title, artist, album) = song.as_ref().map_or(("", "", ""), |s| {
                            (s.title.as_str(), s.artist.as_str(), s.album())
                        });
                        overlays.update_cover_preview(
                            &mut gpu,
                            effective_cover_mode,
                            true,
                            cover_anchor,
                            work_rect,
                            cover_edge,
                            host.identity.dpi,
                            cover.as_ref(),
                            title,
                            artist,
                            album,
                            overlay_opacity,
                            skin,
                            fonts,
                        );
                    } else {
                        overlays.hide_cover_preview(effective_cover_mode);
                        let _ = overlays.tick_cover_preview(&mut gpu, fonts);
                    }

                    let show_cover_zoom = !exiting
                        && !*edit_mode
                        && cursor_ok
                        && song.is_some()
                        && !wave3.has_interactive_open()
                        && effective_cover_mode == CoverHoverMode::Zoom
                        && cover_host.is_some();
                    if show_cover_zoom
                        && let Some(host) = cover_host
                        && let Some(cover_anchor) = host.screen_cover_rect()
                        && let Some((mon_rect, work_rect)) = monitor_bounds(host.parent)
                    {
                        let cover_edge = taskbar_edge(&host.identity, host.screen, mon_rect);
                        let skin = resolve_skin_cached(
                            &mut skin_cache,
                            &live_preferences,
                            prefs_ptr,
                            cover.as_ref(),
                            None,
                        );
                        overlays.update_cover_zoom(
                            &mut gpu,
                            true,
                            cover_anchor,
                            work_rect,
                            cover_edge,
                            host.identity.dpi,
                            cover.as_ref(),
                            skin,
                            fonts,
                        );
                    } else {
                        overlays.hide_cover_zoom();
                        let _ = overlays.tick_cover_zoom(&mut gpu, fonts);
                    }

                    if let Some(msg) = media_client.take_feedback() {
                        let wheel_anchor = last_wheel_tooltip_anchor
                            .take()
                            .filter(|(_, _, _, at)| at.elapsed() <= WHEEL_TOOLTIP_ANCHOR_TTL);
                        last_wheel_tooltip_from_hover = false;
                        if live_preferences.media_bar.tooltip_enabled
                            && !exiting
                            && cursor_ok
                            && allows_topmost_feedback()
                        {
                            let fallback = target_host
                                .or_else(|| hosts.iter().find(|h| h.enabled && !h.moving))
                                .and_then(|host| {
                                    let anchor = host.screen_body_rect()?;
                                    let (mon_rect, work_rect) = monitor_bounds(host.parent)?;
                                    let tip_edge =
                                        taskbar_edge(&host.identity, host.screen, mon_rect);
                                    Some((anchor, work_rect, tip_edge, host.identity.dpi))
                                });
                            let anchor_info = if hover_update.visible
                                && let Some((_, btn_anchor)) = hover_update.hovered_button
                            {
                                Some((btn_anchor, work_area, edge, hover_dpi))
                            } else if let Some((anchor, tip_work, tip_edge, _)) = wheel_anchor {
                                Some((anchor, tip_work, tip_edge, last_wheel_tooltip_dpi))
                            } else {
                                fallback
                            };
                            if let Some((anchor, tip_work, tip_edge, tip_dpi)) = anchor_info {
                                let skin = resolve_skin_cached(
                                    &mut skin_cache,
                                    &live_preferences,
                                    prefs_ptr,
                                    cover.as_ref(),
                                    None,
                                );
                                overlays.show_tooltip_with_duration(
                                    &mut gpu,
                                    msg.text,
                                    anchor,
                                    tip_work,
                                    tip_edge,
                                    msg.duration,
                                    tip_dpi,
                                    overlay_opacity,
                                    skin,
                                    fonts,
                                );
                                tooltip_visible = true;
                            }
                        }
                    }
                    if tooltip_visible {
                        let skin = resolve_skin_cached(
                            &mut skin_cache,
                            &live_preferences,
                            prefs_ptr,
                            cover.as_ref(),
                            None,
                        );
                        tooltip_visible =
                            overlays.tick_tooltip(&mut gpu, overlay_opacity, skin, fonts);
                    }
                    hover_bar_active |= overlays.wants_tick();
                }
            }
        }
        // UIA 探测节流：仅在缺失探测、位置变脏或达到稳态周期（650ms）且满足 150ms 冷却时派发。
        let probe_elapsed = last_probe.elapsed();
        if taskbar_active
            && inflight.is_none()
            && probe_elapsed >= PROBE_MIN_COOLDOWN
            && let Some(host) = hosts
                .iter_mut()
                .filter(|h| {
                    !h.moving
                        && !h.fullscreen_occluded
                        && (h.probe.is_none()
                            || h.location_dirty_at.is_some()
                            || probe_elapsed >= PROBE_STEADY_INTERVAL)
                })
                .min_by_key(|h| h.last_request_ms)
        {
            match worker.requests.try_send(probe::Request {
                identity: host.identity.clone(),
                at_ms: now_ms,
                rect: host.screen,
            }) {
                Ok(()) => {
                    host.last_request_ms = now_ms;
                    host.location_dirty_at = None;
                    inflight = Some(host.identity.hwnd);
                    last_probe = Instant::now();
                }
                Err(mpsc::TrySendError::Full(_)) => {}
                Err(_) => return Err("UIA worker stopped".into()),
            }
        }
        if tray::take_dismiss_request() {
            wave3.dismiss_interactive();
        }
        let _ = wave3.poll_outside_click_dismiss();
        if !system_paused && let (Some(tray), Some(media_client)) = (&mut tray, &mut media) {
            let origin_valid = is_menu_origin_valid;

            if let Some(event) = tray.poll(media_client, |origin| origin_valid(&hosts, origin)) {
                match event {
                    tray::Event::Exit => {
                        overlays.hide_all();
                        wave3.dismiss_interactive();
                        break;
                    }
                    tray::Event::Restart => {
                        overlays.hide_all();
                        wave3.dismiss_interactive();
                        exit_kind = HostExit::Restart;
                        break;
                    }
                    tray::Event::ShowMenu(request, entries) => {
                        overlays.hide_all();
                        tooltip_visible = false;
                        last_hovered_hover_action = None;
                        last_wheel_tooltip_anchor = None;
                        if let Some(fonts) = fonts.as_mut() {
                            let skin = resolve_skin_cached(
                                &mut skin_cache,
                                &live_preferences,
                                prefs_ptr,
                                cover.as_ref(),
                                None,
                            );
                            let _ = wave3.open_menu(
                                &mut gpu,
                                request.point,
                                request.placement,
                                entries,
                                request.host,
                                skin,
                                overlay_opacity,
                                fonts,
                            );
                        }
                    }
                    tray::Event::ShowCompactAudio(request, mode, snapshot) => {
                        overlays.hide_all();
                        tooltip_visible = false;
                        last_hovered_hover_action = None;
                        last_wheel_tooltip_anchor = None;
                        if let Some(fonts) = fonts.as_mut() {
                            let skin = resolve_skin_cached(
                                &mut skin_cache,
                                &live_preferences,
                                prefs_ptr,
                                cover.as_ref(),
                                None,
                            );
                            let placement = request.placement.unwrap_or_else(|| {
                                let (mon_rect, work_rect, _dpi) =
                                    wave3_overlays::surface::monitor_work_area_and_dpi(
                                        request.point,
                                    );
                                let trigger = RECT {
                                    left: request.point.x,
                                    top: request.point.y,
                                    right: request.point.x,
                                    bottom: request.point.y,
                                };
                                let mut p = wave3_overlays::surface::infer_tray_placement(
                                    trigger, mon_rect, work_rect,
                                );
                                p.align = wave3_overlays::surface::AnchorAlign::Center;
                                p
                            });
                            let _ = wave3.open_compact_audio(
                                &mut gpu,
                                placement,
                                mode,
                                snapshot,
                                skin,
                                overlay_opacity,
                                fonts,
                            );
                        }
                    }
                    tray::Event::ShowAudioControl(request, snapshot) => {
                        overlays.hide_all();
                        tooltip_visible = false;
                        last_hovered_hover_action = None;
                        last_wheel_tooltip_anchor = None;
                        if let Some(fonts) = fonts.as_mut() {
                            let skin = resolve_skin_cached(
                                &mut skin_cache,
                                &live_preferences,
                                prefs_ptr,
                                cover.as_ref(),
                                None,
                            );
                            let placement = request.placement.unwrap_or_else(|| {
                                let (mon_rect, work_rect, _dpi) =
                                    wave3_overlays::surface::monitor_work_area_and_dpi(
                                        request.point,
                                    );
                                let trigger = RECT {
                                    left: request.point.x,
                                    top: request.point.y,
                                    right: request.point.x,
                                    bottom: request.point.y,
                                };
                                wave3_overlays::surface::infer_tray_placement(
                                    trigger, mon_rect, work_rect,
                                )
                            });
                            let _ = wave3.open_audio_control(
                                &mut gpu,
                                placement,
                                snapshot,
                                skin,
                                overlay_opacity,
                                fonts,
                            );
                        }
                    }
                    tray::Event::UpdateAudioSnapshot(snapshot) => {
                        wave3.update_audio_snapshot(&gpu, snapshot);
                    }
                    tray::Event::AppRouteReadback {
                        application_id,
                        direction,
                        endpoint_id,
                        status,
                    } => {
                        wave3.update_app_route(&application_id, direction, endpoint_id, status);
                    }
                }
            }

            if (wave3.has_interactive_open() || wave3.has_deferred_actions())
                && let Some(fonts) = fonts.as_mut()
            {
                let skin = resolve_skin_cached(
                    &mut skin_cache,
                    &live_preferences,
                    prefs_ptr,
                    cover.as_ref(),
                    None,
                );
                let mut invalidate_skin_cache = false;
                match wave3.tick_menu(&mut gpu, skin, overlay_opacity, fonts) {
                    wave3_overlays::menu_popup::MenuTickOutcome::Selected { choice, origin } => {
                        if origin_valid(&hosts, origin.as_ref()) {
                            if matches!(choice, menu::Choice::Reload) {
                                active_edit_host_hwnd = None;
                                overlays.hide_all();
                                wave3.dismiss_interactive();
                                wave3.hide_edit_toolbar();
                                tooltip_visible = false;
                                hosts.clear();
                                last_hovered_host = None;
                                last_hovered_hover_action = None;
                                last_wheel_tooltip_anchor = None;
                                force_taskbar_scan = true;
                            } else if matches!(choice, menu::Choice::ToggleCardEdit(_)) {
                                if let menu::Choice::ToggleCardEdit(card_id) = choice {
                                    edit_sessions.toggle_card(&card_id);
                                }
                                wave3.dismiss_interactive();
                            } else if matches!(
                                choice,
                                menu::Choice::ToggleTaskbarEdit
                                    | menu::Choice::ToggleTaskbarTimerEdit
                                    | menu::Choice::ToggleTaskbarMetricsEdit
                            ) {
                                let requested_scope = match choice {
                                    menu::Choice::ToggleTaskbarTimerEdit => TaskbarEditScope::Timer,
                                    menu::Choice::ToggleTaskbarMetricsEdit => {
                                        TaskbarEditScope::Metrics
                                    }
                                    _ => TaskbarEditScope::MediaBar,
                                };
                                let next_scope =
                                    if edit_sessions.taskbar_scope() == Some(requested_scope) {
                                        None
                                    } else {
                                        Some(requested_scope)
                                    };
                                let was_active = edit_sessions.is_taskbar_active();
                                let next_active = next_scope.is_some();
                                edit_sessions.set_taskbar_scope(next_scope);
                                *edit_mode = next_active;
                                tray.set_edit_mode(next_active);
                                wave3.dismiss_interactive();
                                if was_active {
                                    for host in &mut hosts {
                                        if host.dirty_persisted {
                                            if let Some(updated) = persist_host_layout(
                                                host,
                                                media_client,
                                                &live_preferences,
                                            ) {
                                                live_preferences = updated;
                                                invalidate_skin_cache = true;
                                                prefs_ptr = Arc::as_ptr(&live_preferences) as usize;
                                            }
                                            host.dirty_persisted = false;
                                        }
                                    }
                                }
                                if let Some(scope) = next_scope {
                                    active_edit_host_hwnd =
                                        origin.as_ref().map(|o| o.hwnd).or_else(|| {
                                            hosts
                                                .iter()
                                                .find(|h| {
                                                    h.enabled && !h.moving && !h.fullscreen_occluded
                                                })
                                                .map(|h| h.identity.hwnd)
                                        });
                                    for host in &mut hosts {
                                        host.enter_edit_mode_with_scope(
                                            live_preferences.as_ref(),
                                            scope,
                                        );
                                    }
                                    overlays.hide_all();
                                    tooltip_visible = false;
                                    last_hovered_hover_action = None;
                                    last_wheel_tooltip_anchor = None;
                                } else {
                                    active_edit_host_hwnd = None;
                                    for host in &mut hosts {
                                        host.exit_edit_mode();
                                        host.sync_islands_from_prefs(
                                            live_preferences.as_ref(),
                                            live_preferences.media_bar.auto_width && song.is_some(),
                                        );
                                        host.dirty = true;
                                    }
                                }
                                media_client.publish_layout_edit(next_active);
                            } else {
                                tray.execute_choice(media_client, choice);
                            }
                        }
                    }
                    wave3_overlays::menu_popup::MenuTickOutcome::None
                    | wave3_overlays::menu_popup::MenuTickOutcome::Dismissed => {}
                }
                let mut audio_actions =
                    wave3.tick_compact_audio(&mut gpu, skin, overlay_opacity, fonts);
                audio_actions.extend(wave3.tick_audio_control(
                    &mut gpu,
                    skin,
                    overlay_opacity,
                    fonts,
                ));
                if invalidate_skin_cache {
                    skin_cache = None;
                }
                for action in audio_actions {
                    match action {
                        wave3_overlays::audio_shared::AudioAction::SetDefaultDevice {
                            instance_id,
                            endpoint_id,
                            direction,
                        } => {
                            let _ = media_client.menu_job(menu::Job::Execute(menu::Choice::Run(
                                af_contract::Command::AudioSetDefault {
                                    instance_id,
                                    endpoint_id,
                                    direction,
                                    communications: false,
                                },
                            )));
                        }
                        wave3_overlays::audio_shared::AudioAction::SetAppVolume {
                            instance_id,
                            application_id,
                            percent,
                        } => {
                            let _ = media_client.menu_job(menu::Job::Execute(menu::Choice::Run(
                                af_contract::Command::AudioApplicationControl {
                                    instance_id,
                                    application_id,
                                    change: af_audio::volume::Change::Volume {
                                        percent: i32::from(percent),
                                    },
                                },
                            )));
                        }
                        wave3_overlays::audio_shared::AudioAction::SetAppMute {
                            instance_id,
                            application_id,
                            muted,
                        } => {
                            let _ = media_client.menu_job(menu::Job::Execute(menu::Choice::Run(
                                af_contract::Command::AudioApplicationControl {
                                    instance_id,
                                    application_id,
                                    change: af_audio::volume::Change::Mute { muted },
                                },
                            )));
                        }
                        wave3_overlays::audio_shared::AudioAction::RouteAppDevice {
                            instance_id,
                            application_id,
                            direction,
                            choice,
                        } => {
                            media_client.route_app_device(
                                instance_id,
                                application_id,
                                direction,
                                choice,
                            );
                        }
                        wave3_overlays::audio_shared::AudioAction::ReadAppRoutes {
                            instance_id,
                            application_id,
                        } => {
                            let _ = media_client.menu_job(menu::Job::ReadAppRoutes {
                                instance_id,
                                application_id,
                            });
                        }
                        wave3_overlays::audio_shared::AudioAction::OpenSoundSettings => {
                            let _ = media_client.menu_job(menu::Job::Execute(menu::Choice::Run(
                                af_contract::Command::AudioOpenSoundSettings,
                            )));
                        }
                        wave3_overlays::audio_shared::AudioAction::OpenSettings => {
                            let _ =
                                media_client.menu_job(menu::Job::Execute(menu::Choice::Settings));
                        }
                        wave3_overlays::audio_shared::AudioAction::RefreshSnapshot => {
                            let _ = media_client.menu_job(menu::Job::RefreshAudioSnapshot);
                        }
                    }
                }
            }

            if !exiting && let Some(fonts) = fonts.as_mut() {
                let toolbar_host_idx = if *edit_mode && taskbar_active {
                    resolve_toolbar_host_idx(&hosts, &mut active_edit_host_hwnd)
                } else {
                    None
                };
                if let Some(idx) = toolbar_host_idx {
                    let host = &hosts[idx];
                    let trigger_rect = host.screen_edit_anchor_rect().unwrap_or(host.screen);
                    let taskbar_rect = host.screen;
                    let toolbar_dpi = host.identity.dpi;
                    let drag_hud = host.edit_drag_hud();
                    let (mon_rect, work_rect) =
                        monitor_bounds(host.parent).unwrap_or((host.screen, host.screen));
                    let edge = taskbar_edge(&host.identity, host.screen, mon_rect);
                    let current_layout = live_preferences.effective_taskbar_layout(&host.display);
                    let target = match host.edit_scope {
                        TaskbarEditScope::MediaBar => {
                            wave3_overlays::edit_toolbar::EditTarget::MediaBar
                        }
                        TaskbarEditScope::Timer => wave3_overlays::edit_toolbar::EditTarget::Timer,
                        TaskbarEditScope::Metrics => {
                            wave3_overlays::edit_toolbar::EditTarget::Metrics
                        }
                    };
                    let tb_state =
                        wave3_overlays::edit_toolbar::EditToolbarState::from_layout_and_prefs(
                            &current_layout,
                            live_preferences.media_bar.taskbar_placement,
                            live_preferences.media_bar.auto_width,
                            live_preferences.appearance.surface_mode,
                            live_preferences.media_bar.hover_controls_mode,
                            drag_hud,
                        )
                        .with_extra_prefs(
                            live_preferences.appearance.blurred_cover_backdrop,
                            live_preferences.appearance.taskbar_border,
                            live_preferences.media_bar.bottom_progress_bar,
                            live_preferences.media_bar.cover_hover,
                            live_preferences.media_bar.tooltip_enabled,
                        )
                        .with_no_media_units(&live_preferences.media_bar.no_media_main_units)
                        .with_metrics(&live_preferences.metrics)
                        .with_target(target);
                    let tb_skin = resolve_skin_cached(
                        &mut skin_cache,
                        &live_preferences,
                        prefs_ptr,
                        cover.as_ref(),
                        None,
                    );
                    wave3.sync_edit_toolbar_present(
                        &mut gpu,
                        tb_state,
                        trigger_rect,
                        taskbar_rect,
                        work_rect,
                        edge,
                        toolbar_dpi,
                        tb_skin,
                        overlay_opacity,
                        fonts,
                    );
                } else {
                    wave3.close_edit_toolbar_step(&mut gpu, fonts);
                }
            }
        }
        // 独立于托盘可用性驱动切歌/计时器到期灵动通知，确保无托盘图标时提醒仍可弹出。
        if !system_paused
            && !exiting
            && let Some(fonts) = fonts.as_mut()
        {
            let toast_skin = resolve_skin_cached(
                &mut skin_cache,
                &live_preferences,
                prefs_ptr,
                cover.as_ref(),
                None,
            );
            wave3.tick_track_toast(
                &mut gpu,
                song.as_ref(),
                cover.as_ref(),
                &live_preferences.notifications,
                toast_skin,
                overlay_opacity,
                fonts,
            );
        }
        system_appearance_dirty |=
            overlays.take_system_appearance_changed() || wave3.take_system_appearance_changed();
        if system_appearance_dirty {
            if let Some(service) = &luminance_service {
                let _ = service.request_system_appearance();
            } else {
                let snap = preferences::SystemAppearanceSnapshot::read();
                let changed = local_system_appearance != Some(snap);
                local_system_appearance = Some(snap);
                if changed
                    || live_preferences.system_light != snap.light
                    || live_preferences.system_transparency != snap.transparency
                    || live_preferences.system_contrast != snap.contrast
                    || live_preferences.system_accent != snap.accent
                {
                    live_preferences = Arc::new(live_preferences.with_system_appearance(snap));
                    skin_cache = None;
                    for host in &mut hosts {
                        host.dirty = true;
                    }
                }
                if !snap.transparency {
                    for host in &mut hosts {
                        host.sampled_is_light = None;
                    }
                    hover_bar_last_sample_rect = None;
                } else if live_preferences.theme_follows_system() {
                    hover_bar_last_sample_rect = None;
                }
            }
        }
        wave3.trim_hidden(loop_now);
        overlays.trim_hidden(loop_now);
        if recover_if_gpu_lost(
            &mut gpu,
            &mut hosts,
            &mut desktop_card,
            &mut timer_card,
            &mut overlays,
            &mut wave3,
            &mut force_taskbar_scan,
        ) {
            last_hovered_host = None;
            last_hovered_hover_action = None;
            last_wheel_tooltip_anchor = None;
        }
        if !system_paused && let Some(publisher) = &mut diagnostics {
            publisher.publish(&hosts);
        }
        let any_animating = desktop_card_wants_frame
            || timer_card_wants_frame
            || tooltip_visible
            || hover_bar_active
            || wave3.wants_tick()
            || hosts.iter().any(Host::has_live_animation);
        if any_animating && allow_animation_present {
            frame_pacer.mark_animation_frame(loop_now);
        }
        if system_paused {
            if !idle_trimmed || !deep_idle_trimmed {
                for host in &mut hosts {
                    host.release_scratch();
                    host.release_targets();
                }
                desktop_card.release_scratch();
                desktop_card.release_targets();
                timer_card.release_scratch();
                timer_card.release_targets();
                gpu.trim_deep_idle(true);
                idle_trimmed = true;
                deep_idle_trimmed = true;
            }
            idle_since = None;
        } else if any_animating {
            idle_since = None;
            idle_trimmed = false;
            deep_idle_trimmed = false;
        } else {
            let now = Instant::now();
            let since = *idle_since.get_or_insert(now);
            let idle_elapsed = now.saturating_duration_since(since);
            if !idle_trimmed && idle_elapsed >= IDLE_CACHE_TRIM_DELAY {
                for host in &mut hosts {
                    host.release_scratch();
                }
                desktop_card.release_scratch();
                timer_card.release_scratch();
                let active_lyrics = is_playing && last_lyrics_lease == Some(true);
                gpu.trim_idle(!active_lyrics);
                idle_trimmed = true;
            }
            if !deep_idle_trimmed && !is_playing && idle_elapsed >= DEEP_IDLE_CACHE_TRIM_DELAY {
                for host in &mut hosts {
                    host.release_targets();
                }
                desktop_card.release_targets();
                timer_card.release_targets();
                gpu.trim_deep_idle(true);
                deep_idle_trimmed = true;
            }
        }
        let wait_now = Instant::now();
        let mut timeout_ms = if system_paused {
            5_000
        } else if any_animating {
            frame_pacer
                .next_animation_deadline(true, wait_now)
                .map_or(16, |deadline| {
                    deadline
                        .saturating_duration_since(wait_now)
                        .as_millis()
                        .clamp(1, 16) as u32
                })
        } else {
            250
        };
        if !system_paused {
            let adaptive_bg =
                live_preferences.theme_follows_system() && live_preferences.system_transparency;
            if let Some(deadline) = hosts.iter().filter_map(Host::next_wake_deadline).min() {
                let delay_ms = deadline
                    .saturating_duration_since(wait_now)
                    .as_millis()
                    .clamp(1, u128::from(timeout_ms)) as u32;
                timeout_ms = timeout_ms.min(delay_ms);
            }
            if let Some(service) = &luminance_service
                && let Some(deadline) = hosts
                    .iter()
                    .filter_map(|h| {
                        service.next_due(
                            bg_sampler::SurfaceSampleKey::Taskbar(h.identity.hwnd),
                            adaptive_bg,
                            h.fullscreen_occluded,
                        )
                    })
                    .min()
            {
                let delay_ms = deadline
                    .saturating_duration_since(wait_now)
                    .as_millis()
                    .clamp(1, u128::from(timeout_ms)) as u32;
                timeout_ms = timeout_ms.min(delay_ms);
            }
            if let Some(delay_ms) = desktop_card_wake_delay_ms {
                timeout_ms = timeout_ms.min(delay_ms.max(1));
            }
            if let Some(delay_ms) = timer_card_wake_delay_ms {
                timeout_ms = timeout_ms.min(delay_ms.max(1));
            }
            if let Some(delay_ms) = taskbar_timer_wake_delay_ms {
                timeout_ms = timeout_ms.min(delay_ms.max(1));
            }
            if hosts.iter().any(|h| h.motion.is_moving) {
                timeout_ms = timeout_ms.min(MOTION_SAMPLE_INTERVAL.as_millis() as u32);
            }
            if let Some(deadline) = z_recheck.next_deadline() {
                let delay_ms = deadline
                    .saturating_duration_since(wait_now)
                    .as_millis()
                    .clamp(1, u128::from(timeout_ms)) as u32;
                timeout_ms = timeout_ms.min(delay_ms);
            }
            let has_unpinned_visible_card = (desktop_card.hwnd().is_some()
                && !desktop_card.is_pinned()
                && !card_fullscreen_occluded)
                || (timer_card.hwnd().is_some()
                    && !timer_card.is_pinned()
                    && !timer_card_fullscreen_occluded);
            if has_unpinned_visible_card {
                timeout_ms = timeout_ms.min(250);
            }
        }
        unsafe {
            MsgWaitForMultipleObjectsEx(None, timeout_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
    overlays.hide_all();
    wave3.dismiss_interactive();
    let presented: u64 = hosts
        .iter()
        .map(|h| h.renderer.as_ref().map_or(0, |r| r.frames))
        .sum();
    let snapshots: Vec<_> = hosts.iter().map(|h| h.layout.as_ref()).collect();
    let probes: Vec<_> = hosts.iter().map(|h| h.probe.as_ref()).collect();
    let animated_frames: u64 = hosts.iter().map(|h| h.animated_frames).sum();
    let mut island_hits = 0;
    let mut gap_hits = 0;
    for host in hosts.iter().filter(|h| h.enabled) {
        let Some(layout) = &host.layout else { continue };
        let point = |position| {
            if host.identity.vertical {
                POINT {
                    x: host.screen.left + host.identity.thickness_px / 2,
                    y: host.screen.top + position,
                }
            } else {
                POINT {
                    x: host.screen.left + position,
                    y: host.screen.top + host.identity.thickness_px / 2,
                }
            }
        };
        for island in &layout.islands {
            if unsafe { WindowFromPoint(point((island.span.start + island.span.end) / 2)) }
                == host.hwnd
            {
                island_hits += 1;
            }
        }
        let gaps = safe_segments(
            host.identity.length_px,
            &layout.islands.iter().map(|i| i.span).collect::<Vec<_>>(),
        );
        for gap in gaps {
            if unsafe { WindowFromPoint(point((gap.start + gap.end) / 2)) } != host.hwnd {
                gap_hits += 1;
            }
        }
    }
    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({"protocol_version":1,"case_id":"taskbar-prototype","hosts":hosts.len(),"presented_frames":presented,"animated_frames":animated_frames,"probe_or_render_failures":failures,"island_hit_samples":island_hits,"gap_hit_samples":gap_hits,"snapshots":snapshots,"probes":probes,"manual_acceptance":"pending"})
    );
    // ponytail: P1 退出不等待可能挂死的 UIA provider；需要进程内恢复时改为隔离工作进程。
    overlays.destroy();
    wave3.destroy();
    desktop_card.destroy();
    timer_card.destroy();
    drop(hosts);
    gpu.destroy();
    drop(worker);
    if exit_kind == HostExit::Restart {
        Ok(HostExit::Restart)
    } else if presented == 0 && (!live_media || failures > 0) {
        Err("no taskbar frame presented; desktop dependency unavailable".into())
    } else {
        Ok(HostExit::Normal)
    }
}

fn should_handle_escape(
    dragging_any: bool,
    cursor_over_own_surface: bool,
    fg_is_own_or_shell: bool,
) -> bool {
    dragging_any || cursor_over_own_surface || fg_is_own_or_shell
}

fn point_in_rect(pt: POINT, r: RECT) -> bool {
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

fn is_foreground_own_or_shell() -> bool {
    // SAFETY: 仅只读查询当前前台窗口的进程 ID 与窗口类名，不修改窗口状态。
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return true;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut buf);
        if len <= 0 {
            return false;
        }
        let class_name = String::from_utf16_lossy(&buf[..len as usize]);
        matches!(
            class_name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        )
    }
}

fn allows_topmost_feedback() -> bool {
    // SAFETY: 无参数 Win32 Shell 查询，仅读取当前用户通知状态枚举。
    match unsafe { SHQueryUserNotificationState() } {
        Ok(state) => matches!(state, QUNS_ACCEPTS_NOTIFICATIONS | QUNS_APP),
        Err(_) => true,
    }
}

fn taskbar_tooltip_control_id(hwnd: u64, control_id: controls::TaskbarControlId) -> u64 {
    let hwnd_bits = (hwnd & 0xFFFF_FFFF) << 16;
    match control_id {
        controls::TaskbarControlId::Permanent(idx) => {
            (1_u64 << 60) | hwnd_bits | (idx as u64 & 0xFFFF)
        }
        controls::TaskbarControlId::Inline(idx) => {
            (2_u64 << 60) | hwnd_bits | (idx as u64 & 0xFFFF)
        }
        controls::TaskbarControlId::QuickLaunch => (3_u64 << 60) | hwnd_bits,
    }
}

fn hash_card_control_id(id: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    (4_u64 << 60) | (hasher.finish() & 0x0FFF_FFFF_FFFF_FFFF)
}

fn card_tooltip_edge(anchor: RECT, work_area: RECT, dpi: u32) -> hover_bar::TaskbarEdge {
    let min_above_px = (40.0 * dpi.max(96) as f32 / 96.0).round() as i32;
    if anchor.top.saturating_sub(work_area.top) < min_above_px {
        hover_bar::TaskbarEdge::Top
    } else {
        hover_bar::TaskbarEdge::Bottom
    }
}

fn taskbar_edge(identity: &Identity, screen: RECT, monitor: RECT) -> hover_bar::TaskbarEdge {
    if identity.vertical {
        let dist_left = (screen.left - monitor.left).abs();
        let dist_right = (monitor.right - screen.right).abs();
        if dist_left <= dist_right {
            hover_bar::TaskbarEdge::Left
        } else {
            hover_bar::TaskbarEdge::Right
        }
    } else {
        let dist_top = (screen.top - monitor.top).abs();
        let dist_bottom = (monitor.bottom - screen.bottom).abs();
        if dist_top < dist_bottom {
            hover_bar::TaskbarEdge::Top
        } else {
            hover_bar::TaskbarEdge::Bottom
        }
    }
}

/// 将指定独立插件岛重置回默认 `Tray` 位置；若此前被手动合并进 `"main"` 且 `"main"` 仍有其他可见块，则干净拆出。
fn reset_plugin_island_to_default(
    layout: &mut af_components::Layout,
    unit: Unit,
    default_id: &str,
    fallback_id: &str,
    default_offset_dip: i32,
    default_priority: i32,
) {
    let af_components::Surface::Taskbar { islands } = &mut layout.surface else {
        return;
    };
    let mut extracted_block = None;
    if let Some(main) = islands.iter_mut().find(|i| i.id == "main") {
        let other_visible = main.blocks.iter().any(|b| b.visible && b.unit != unit);
        if other_visible && let Some(pos) = main.blocks.iter().position(|b| b.unit == unit) {
            let mut block = main.blocks.remove(pos);
            block.visible = true;
            extracted_block = Some(block);
        }
    }
    let mut found_standalone = false;
    for island in islands.iter_mut() {
        if island.id == default_id
            || island.id == fallback_id
            || (island.id != "main" && island.blocks.iter().any(|b| b.unit == unit))
        {
            island.anchor = Anchor::Tray;
            island.offset_dip = default_offset_dip;
            island.priority = default_priority;
            for block in &mut island.blocks {
                if block.unit == unit {
                    block.visible = true;
                }
            }
            found_standalone = true;
        }
    }
    if !found_standalone && let Some(block) = extracted_block {
        let island_id = if islands.iter().any(|i| i.id == default_id) {
            fallback_id
        } else {
            default_id
        };
        islands.push(af_components::Island {
            id: island_id.into(),
            anchor: Anchor::Tray,
            offset_dip: default_offset_dip,
            priority: default_priority,
            width: af_taskbar::Width::Fixed,
            blocks: vec![block],
        });
    }
    layout.edited = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_plugin_island_splits_merged_block_back_to_default_tray_island() {
        let mut layout = af_components::PresetId::MediaBar.materialize();
        if let af_components::Surface::Taskbar { islands } = &mut layout.surface {
            islands[0].blocks.push(af_components::Block {
                unit: Unit::Metrics,
                visible: true,
                steps: 2,
            });
        }
        reset_plugin_island_to_default(
            &mut layout,
            Unit::Metrics,
            "metrics",
            "detached-metrics",
            -160,
            0,
        );
        assert_eq!(layout.validate(None), Ok(()));
        let af_components::Surface::Taskbar { islands } = &layout.surface else {
            unreachable!()
        };
        assert_eq!(islands.len(), 2);
        assert!(islands[0].blocks.iter().all(|b| b.unit != Unit::Metrics));
        assert_eq!(islands[1].id, "metrics");
        assert_eq!(islands[1].anchor, Anchor::Tray);
        assert_eq!(islands[1].offset_dip, -160);
        assert_eq!(islands[1].priority, 0);
        assert_eq!(islands[1].blocks[0].unit, Unit::Metrics);
        assert!(islands[1].blocks[0].visible);
    }

    #[test]
    fn frame_pacer_limits_rapid_wakeup_bursts_to_60hz() {
        let t0 = Instant::now();
        let mut pacer = FramePacer::default();
        let mut rendered = 0_u32;
        for i in 0..1000_u64 {
            let now = t0 + Duration::from_micros(i * 100);
            if pacer.can_render_animation(now) {
                pacer.mark_animation_frame(now);
                rendered += 1;
            }
        }
        assert!(
            (6..=7).contains(&rendered),
            "expected 6..=7 frames across 100ms, got {rendered}"
        );
    }

    #[test]
    fn frame_pacer_reports_exact_deadline_for_animation_and_none_when_idle() {
        let t0 = Instant::now();
        let mut pacer = FramePacer::default();
        assert_eq!(pacer.next_animation_deadline(false, t0), None);
        assert_eq!(pacer.next_animation_deadline(true, t0), Some(t0));

        pacer.mark_animation_frame(t0);
        assert_eq!(pacer.next_animation_deadline(false, t0), None);
        assert_eq!(
            pacer.next_animation_deadline(true, t0 + Duration::from_millis(5)),
            Some(t0 + MIN_ANIMATION_FRAME_INTERVAL)
        );
    }

    #[test]
    fn should_cancel_drag_on_probe_change_filters_distant_fluctuations() {
        let drag = Span {
            start: 300,
            end: 500,
        };
        let preview = Span {
            start: 340,
            end: 540,
        };
        let old = [
            Span { start: 0, end: 100 },
            Span {
                start: 1400,
                end: 1920,
            },
        ];

        // 无变化或等价安全段均放行。
        assert!(!should_cancel_drag_on_probe_change(
            &old,
            &old,
            1920,
            drag,
            Some(preview)
        ));
        let equivalent = [
            Span { start: 0, end: 60 },
            Span {
                start: 60,
                end: 100,
            },
            Span {
                start: 1400,
                end: 1920,
            },
        ];
        assert!(!should_cancel_drag_on_probe_change(
            &old,
            &equivalent,
            1920,
            drag,
            Some(preview)
        ));

        // 远端托盘波动不影响当前拖拽区。
        let distant_shift = [
            Span { start: 0, end: 100 },
            Span {
                start: 1320,
                end: 1920,
            },
        ];
        assert!(!should_cancel_drag_on_probe_change(
            &old,
            &distant_shift,
            1920,
            drag,
            Some(preview)
        ));

        // 直接与原区域或预览区域碰撞必须取消。
        let hit_original = [
            Span { start: 0, end: 320 },
            Span {
                start: 1400,
                end: 1920,
            },
        ];
        assert!(should_cancel_drag_on_probe_change(
            &old,
            &hit_original,
            1920,
            drag,
            Some(preview)
        ));
        let hit_preview = [
            Span { start: 0, end: 100 },
            Span {
                start: 520,
                end: 1920,
            },
        ];
        assert!(should_cancel_drag_on_probe_change(
            &old,
            &hit_preview,
            1920,
            drag,
            Some(preview)
        ));

        // 安全段收缩逼近 active_span（8px 缓冲带内）必须取消。
        let close_shrink_end = [
            Span { start: 0, end: 100 },
            Span {
                start: 548,
                end: 1920,
            },
        ];
        assert!(should_cancel_drag_on_probe_change(
            &old,
            &close_shrink_end,
            1920,
            drag,
            Some(preview)
        ));
        let close_shrink_start = [
            Span { start: 0, end: 332 },
            Span {
                start: 1400,
                end: 1920,
            },
        ];
        assert!(should_cancel_drag_on_probe_change(
            &old,
            &close_shrink_start,
            1920,
            Span {
                start: 340,
                end: 540,
            },
            Some(preview)
        ));

        // 超过 8px 缓冲带的安全段收缩放行。
        let safe_shrink = [
            Span { start: 0, end: 100 },
            Span {
                start: 549,
                end: 1920,
            },
        ];
        assert!(!should_cancel_drag_on_probe_change(
            &old,
            &safe_shrink,
            1920,
            drag,
            Some(preview)
        ));
    }

    #[test]
    fn should_handle_escape_guards_external_apps() {
        assert!(!should_handle_escape(false, false, false));
        assert!(should_handle_escape(true, false, false));
        assert!(should_handle_escape(false, true, false));
        assert!(should_handle_escape(false, false, true));
        assert!(should_handle_escape(true, true, true));

        let rect = RECT {
            left: 10,
            top: 20,
            right: 110,
            bottom: 60,
        };
        assert!(point_in_rect(POINT { x: 10, y: 20 }, rect));
        assert!(point_in_rect(POINT { x: 109, y: 59 }, rect));
        assert!(!point_in_rect(POINT { x: 110, y: 59 }, rect));
        assert!(!point_in_rect(POINT { x: 109, y: 60 }, rect));
        assert!(!point_in_rect(POINT { x: 9, y: 20 }, rect));
    }

    #[test]
    fn taskbar_less_lifecycle_handles_missing_hidden_cloaked_or_replaced_shell_tray() {
        // 缺失、隐藏、零尺寸、折叠、DWM 遮蔽或无效 PID 的任务栏必须跳过，避免创建空宿主或崩溃。
        assert!(!win32::is_embeddable_taskbar_geometry(
            1920, 48, false, false, 1234
        ));
        assert!(!win32::is_embeddable_taskbar_geometry(
            1920, 48, true, true, 1234
        ));
        assert!(!win32::is_embeddable_taskbar_geometry(
            1920, 48, true, false, 0
        ));
        assert!(!win32::is_embeddable_taskbar_geometry(
            0, 0, true, false, 1234
        ));
        assert!(!win32::is_embeddable_taskbar_geometry(
            1920, 4, true, false, 1234
        ));
        assert!(!win32::is_embeddable_taskbar_geometry(
            24, 48, true, false, 1234
        ));
        assert!(win32::is_embeddable_taskbar_geometry(
            1920, 48, true, false, 1234
        ));

        // 无任务栏宿主时，桌面卡片或通知仍保持非零媒体/封面代际。
        assert_eq!(resolve_media_epoch(false, 0, false, false), 0);
        assert!(resolve_media_epoch(false, 0, true, false) >= 1);
        assert!(resolve_media_epoch(false, 0, false, true) >= 1);
        assert_eq!(resolve_media_epoch(true, 7, false, false), 7);

        // 无任务栏宿主时，工具条宿主解析返回 None，托盘/桌面卡无 origin 菜单仍合法，过期任务栏 origin 被拒绝。
        let mut edit_hwnd = Some(42);
        assert_eq!(resolve_toolbar_host_idx(&[], &mut edit_hwnd), None);
        assert!(is_menu_origin_valid(&[], None));
        let stale = menu::Origin {
            hwnd: 42,
            generation: 1,
            control: None,
            note: None,
        };
        assert!(!is_menu_origin_valid(&[], Some(&stale)));
    }

    #[test]
    fn local_edit_sessions_isolate_taskbar_and_desktop_cards() {
        let mut sessions = super::LocalEditSessions::default();
        assert!(!sessions.is_taskbar_active());
        assert_eq!(sessions.taskbar_scope(), None);
        assert!(!sessions.is_card_editing("media_card"));

        sessions.set_taskbar_scope(Some(TaskbarEditScope::MediaBar));
        assert!(sessions.is_taskbar_active());
        assert_eq!(sessions.taskbar_scope(), Some(TaskbarEditScope::MediaBar));
        assert!(!sessions.is_card_editing("media_card"));

        assert!(sessions.toggle_card("media_card"));
        assert!(sessions.is_card_editing("media_card"));
        assert!(sessions.is_taskbar_active());

        sessions.set_taskbar_scope(Some(TaskbarEditScope::Timer));
        assert!(sessions.is_taskbar_active());
        assert_eq!(sessions.taskbar_scope(), Some(TaskbarEditScope::Timer));
        assert!(sessions.is_card_editing("media_card"));

        sessions.set_taskbar_scope(None);
        assert!(!sessions.is_taskbar_active());
        assert_eq!(sessions.taskbar_scope(), None);
        assert!(sessions.is_card_editing("media_card"));

        assert!(!sessions.toggle_card("media_card"));
        assert!(!sessions.is_card_editing("media_card"));
    }

    #[test]
    fn z_order_recheck_tracker_fires_short_window_deadlines_and_goes_idle() {
        let mut tracker = super::ZOrderRecheckTracker::default();
        assert_eq!(tracker.next_deadline(), None);
        let t0 = Instant::now();
        tracker.arm(t0);
        assert_eq!(
            tracker.next_deadline(),
            Some(t0 + Duration::from_millis(30))
        );
        assert!(!tracker.take_due(t0 + Duration::from_millis(29)));
        assert!(tracker.take_due(t0 + Duration::from_millis(30)));
        assert_eq!(
            tracker.next_deadline(),
            Some(t0 + Duration::from_millis(100))
        );
        assert!(tracker.take_due(t0 + Duration::from_millis(100)));
        assert!(tracker.take_due(t0 + Duration::from_millis(220)));
        assert!(tracker.take_due(t0 + Duration::from_millis(420)));
        assert_eq!(tracker.next_deadline(), None);
        assert!(!tracker.take_due(t0 + Duration::from_secs(5)));
    }

    #[test]
    fn probe_failure_and_stale_guards_preserve_bar_during_transient_shell_storms() {
        // 父窗口完好且已有有效布局时，短暂探测失败绝不隐藏媒体栏。
        assert_eq!(
            super::decide_probe_failure_action(true, true, 1, 500),
            super::ProbeFailureAction::KeepLayoutAndRetry
        );
        assert_eq!(
            super::decide_probe_failure_action(true, true, 11, 25_000),
            super::ProbeFailureAction::KeepLayoutAndRetry
        );
        assert_eq!(
            super::decide_probe_failure_action(true, true, 12, 5_000),
            super::ProbeFailureAction::KeepLayoutAndRetry
        );
        // 持续失败且超过 30s 才退避隐藏。
        assert_eq!(
            super::decide_probe_failure_action(true, true, 12, 30_001),
            super::ProbeFailureAction::HideHost
        );
        // 父窗口损坏或尚未建立有效布局时立即隐藏。
        assert_eq!(
            super::decide_probe_failure_action(true, false, 1, 0),
            super::ProbeFailureAction::HideHost
        );
        assert_eq!(
            super::decide_probe_failure_action(false, true, 1, 0),
            super::ProbeFailureAction::HideHost
        );

        // 过期保护：有有效布局且父窗口完好时容忍至 30s。
        assert!(!super::should_hide_on_stale_probe(true, true, 4_500));
        assert!(!super::should_hide_on_stale_probe(true, true, 30_000));
        assert!(super::should_hide_on_stale_probe(true, true, 30_001));
        assert!(super::should_hide_on_stale_probe(false, true, 4_500));
        assert!(super::should_hide_on_stale_probe(true, false, 4_500));
    }

    #[test]
    fn auto_hide_taskbar_geometry_allows_cross_axis_slide_reuse_only() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let shown = RECT {
            left: 0,
            top: 1032,
            right: 1920,
            bottom: 1080,
        };
        let sliding = RECT {
            left: 0,
            top: 1052,
            right: 1920,
            bottom: 1100,
        };
        let hidden = RECT {
            left: 0,
            top: 1078,
            right: 1920,
            bottom: 1126,
        };
        let resized = RECT {
            left: 0,
            top: 1020,
            right: 1920,
            bottom: 1080,
        };
        assert!(super::can_reuse_placement(shown, sliding, false));
        assert!(super::can_reuse_placement(shown, hidden, false));
        assert!(!super::can_reuse_placement(shown, resized, false));
        assert!(!super::is_auto_hidden_rect(shown, mon, false));
        assert!(!super::is_auto_hidden_rect(sliding, mon, false));
        assert!(super::is_auto_hidden_rect(hidden, mon, false));
    }
}
