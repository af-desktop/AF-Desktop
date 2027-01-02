//! `--desktop-card-demo` 独立预览窗口：与常驻桌面媒体卡共用同一份布局与绘制管线。

use std::{
    cell::RefCell,
    sync::Arc,
    time::{Duration, Instant},
};

use af_contract::media::MediaAction;
use af_lyrics::Content as LyricsContent;
use af_motion::{FrameRequest, MotionClock, PlaybackClock};
use af_render::{FontFamily, FontSystem, Rect as DipRect};
use af_skin::{
    BuiltinSkinId, IconId, IconPackId, NativeBackdropKind, Rgba8, Skin, SurfaceMaterial, SystemEnv,
};
use af_widgets::{ButtonMotion, LyricStyle, LyricView};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::WM_MOUSELEAVE, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*,
        },
    },
    core::{Error, w},
};

use super::{
    layout::{
        COMPACT_HEIGHT_DIP, COMPACT_WIDTH_DIP, CONTROL_COUNT, ControlSlot, LYRICS_HEIGHT_DIP,
        LYRICS_WIDTH_DIP, compute_layout, hit_control,
    },
    lyrics_status_label, primary_dpi, primary_work_area, read_motion_policy,
    render::{CardContent, CardSurfaceRenderer, ControlVisuals, PresentOutcome},
};
use crate::native::{
    backdrop::{
        GlassBackdropState, GlassWindowSpec, glass_class_background_brush, glass_window_styles,
        handle_glass_nc_message, is_glass_theme_message, notify_glass_backdrop_active,
    },
    gpu_context::SharedGpuContext,
    media::{self, Activation, DecodedCover, Song},
    menu,
    preferences::{self, Preferences},
};

const DEFAULT_SEED: Rgba8 = [96, 168, 255, 255];
const COVER_EPOCH: u64 = 1;
const OPACITY_STEP: f32 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackdropMode {
    Acrylic,
    Mica,
    MicaAlt,
    Solid,
}

impl BackdropMode {
    const fn next(self) -> Self {
        match self {
            Self::Acrylic => Self::Mica,
            Self::Mica => Self::MicaAlt,
            Self::MicaAlt => Self::Solid,
            Self::Solid => Self::Acrylic,
        }
    }

    const fn native_kind(self) -> Option<NativeBackdropKind> {
        match self {
            Self::Acrylic => Some(NativeBackdropKind::Acrylic),
            Self::Mica => Some(NativeBackdropKind::Mica),
            Self::MicaAlt => Some(NativeBackdropKind::MicaAlt),
            Self::Solid => None,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Acrylic => "Acrylic",
            Self::Mica => "Mica",
            Self::MicaAlt => "Mica Alt",
            Self::Solid => "Solid",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThemeMode {
    Dark,
    Light,
    CoverHctDark,
    CoverHctLight,
}

impl ThemeMode {
    const fn next(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::CoverHctDark,
            Self::CoverHctDark => Self::CoverHctLight,
            Self::CoverHctLight => Self::Dark,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Dark => "深色",
            Self::Light => "浅色",
            Self::CoverHctDark => "封面深色 HCT",
            Self::CoverHctLight => "封面浅色 HCT",
        }
    }
}

struct WindowEvents {
    quit: bool,
    cycle_backdrop: bool,
    cycle_theme: bool,
    cycle_icon_pack: bool,
    toggle_lyrics: bool,
    opacity_delta: i8,
    settings_changed: bool,
    paint: bool,
    resized: Option<[u32; 2]>,
    dpi: Option<u32>,
    active_dpi: u32,
    control_rects: [DipRect; CONTROL_COUNT],
    pointer_dip: Option<[f32; 2]>,
    hovered_slot: Option<ControlSlot>,
    tracking_leave: bool,
    pressed_control: Option<ControlSlot>,
    clicked_control: Option<ControlSlot>,
}

impl Default for WindowEvents {
    fn default() -> Self {
        Self {
            quit: false,
            cycle_backdrop: false,
            cycle_theme: false,
            cycle_icon_pack: false,
            toggle_lyrics: false,
            opacity_delta: 0,
            settings_changed: false,
            paint: false,
            resized: None,
            dpi: None,
            active_dpi: 96,
            control_rects: [DipRect::new(0.0, 0.0, 0.0, 0.0); CONTROL_COUNT],
            pointer_dip: None,
            hovered_slot: None,
            tracking_leave: false,
            pressed_control: None,
            clicked_control: None,
        }
    }
}

struct SharedWindowState {
    events: RefCell<WindowEvents>,
    renderer: RefCell<Option<CardSurfaceRenderer>>,
}

struct DemoWindowGuard {
    hwnd: HWND,
    state: Box<SharedWindowState>,
}

impl Drop for DemoWindowGuard {
    fn drop(&mut self) {
        if let Ok(mut renderer) = self.state.renderer.try_borrow_mut() {
            *renderer = None;
        }
        let expected_ptr = &*self.state as *const SharedWindowState as isize;
        // SAFETY: 渲染器已优先释放；核验 `GWLP_USERDATA` 归属并清零后销毁窗口，最后释放 `state`。
        unsafe {
            if IsWindow(Some(self.hwnd)).as_bool() {
                if GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) == expected_ptr {
                    SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                }
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn demo_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(res) = handle_glass_nc_message(hwnd, message, wparam, lparam, true) {
            return res;
        }
        // SAFETY: `GWLP_USERDATA` 指向窗口线程堆上存活的 `SharedWindowState`，销毁前已清零。
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SharedWindowState;
            match message {
                WM_NCHITTEST => return LRESULT(HTCLIENT as isize),
                WM_MOUSEACTIVATE => {
                    if !ptr.is_null() {
                        let mut pt = POINT::default();
                        if GetCursorPos(&raw mut pt).is_ok()
                            && ScreenToClient(hwnd, &raw mut pt).as_bool()
                        {
                            let ev = (*ptr).events.borrow();
                            let scale = ev.active_dpi.max(96) as f32 / 96.0;
                            let dip = [pt.x as f32 / scale, pt.y as f32 / scale];
                            if hit_control(&ev.control_rects, dip).is_some() {
                                return LRESULT(MA_NOACTIVATE as isize);
                            }
                        }
                    }
                    return DefWindowProcW(hwnd, message, wparam, lparam);
                }
                WM_MOUSEMOVE => {
                    let mut need_track = false;
                    if !ptr.is_null() {
                        let x = (lparam.0 & 0xFFFF) as i16 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                        let mut ev = (*ptr).events.borrow_mut();
                        let scale = ev.active_dpi.max(96) as f32 / 96.0;
                        let dip = [x / scale, y / scale];
                        ev.pointer_dip = Some(dip);
                        let next_hover = hit_control(&ev.control_rects, dip);
                        if next_hover != ev.hovered_slot {
                            ev.hovered_slot = next_hover;
                            ev.paint = true;
                        }
                        if !ev.tracking_leave {
                            ev.tracking_leave = true;
                            need_track = true;
                        }
                    }
                    if need_track {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&raw mut tme);
                    }
                    return LRESULT(0);
                }
                WM_MOUSELEAVE => {
                    if !ptr.is_null() {
                        let mut ev = (*ptr).events.borrow_mut();
                        ev.pointer_dip = None;
                        ev.tracking_leave = false;
                        if ev.hovered_slot.take().is_some() {
                            ev.paint = true;
                        }
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let mut hit = None;
                    if !ptr.is_null() {
                        let x = (lparam.0 & 0xFFFF) as i16 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                        let mut ev = (*ptr).events.borrow_mut();
                        let scale = ev.active_dpi.max(96) as f32 / 96.0;
                        let dip = [x / scale, y / scale];
                        ev.pointer_dip = Some(dip);
                        hit = hit_control(&ev.control_rects, dip);
                        ev.hovered_slot = hit;
                        if hit.is_some() {
                            ev.pressed_control = hit;
                            ev.paint = true;
                        }
                    }
                    if hit.is_some() {
                        SetCapture(hwnd);
                    } else {
                        let _ = ReleaseCapture();
                        let _ = SendMessageW(
                            hwnd,
                            WM_NCLBUTTONDOWN,
                            Some(WPARAM(HTCAPTION as usize)),
                            Some(LPARAM(0)),
                        );
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONUP => {
                    // 必须在 ReleaseCapture 之前读取 pressed_control。
                    if !ptr.is_null() {
                        let x = (lparam.0 & 0xFFFF) as i16 as f32;
                        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                        let mut ev = (*ptr).events.borrow_mut();
                        let scale = ev.active_dpi.max(96) as f32 / 96.0;
                        let dip = [x / scale, y / scale];
                        if let Some(pressed) = ev.pressed_control.take() {
                            if Some(pressed) == hit_control(&ev.control_rects, dip) {
                                ev.clicked_control = Some(pressed);
                            }
                            ev.paint = true;
                        }
                    }
                    let _ = ReleaseCapture();
                    return LRESULT(0);
                }
                WM_CAPTURECHANGED => {
                    if !ptr.is_null() {
                        let mut ev = (*ptr).events.borrow_mut();
                        if ev.pressed_control.take().is_some() {
                            ev.paint = true;
                        }
                    }
                    return LRESULT(0);
                }
                WM_PAINT => {
                    let _ = ValidateRect(Some(hwnd), None);
                    if !ptr.is_null() {
                        (*ptr).events.borrow_mut().paint = true;
                    }
                    return LRESULT(0);
                }
                WM_SIZE => {
                    if !ptr.is_null() {
                        let w = (lparam.0 & 0xFFFF) as u32;
                        let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                        if w > 0 && h > 0 {
                            (*ptr).events.borrow_mut().resized = Some([w, h]);
                        }
                    }
                    return LRESULT(0);
                }
                WM_DPICHANGED => {
                    let new_dpi = (wparam.0 & 0xFFFF) as u32;
                    let suggested = lparam.0 as *const RECT;
                    if !suggested.is_null() {
                        let r = *suggested;
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            r.left,
                            r.top,
                            (r.right - r.left).max(1),
                            (r.bottom - r.top).max(1),
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    if !ptr.is_null() && new_dpi > 0 {
                        let mut ev = (*ptr).events.borrow_mut();
                        ev.dpi = Some(new_dpi);
                        ev.active_dpi = new_dpi;
                        ev.paint = true;
                    }
                    return LRESULT(0);
                }
                msg if is_glass_theme_message(msg, wparam, lparam) => {
                    if !ptr.is_null() {
                        (*ptr).events.borrow_mut().settings_changed = true;
                    }
                    return LRESULT(0);
                }
                WM_KEYDOWN => {
                    if !ptr.is_null() {
                        let mut ev = (*ptr).events.borrow_mut();
                        match wparam.0 as u16 {
                            key if key == VK_ESCAPE.0 => ev.quit = true,
                            0x49 => ev.cycle_icon_pack = true, // 'I'
                            0x4C => ev.toggle_lyrics = true,   // 'L'
                            0x4D => ev.cycle_backdrop = true,  // 'M'
                            0x54 => ev.cycle_theme = true,     // 'T'
                            key if key == VK_OEM_4.0 || key == VK_OEM_MINUS.0 => {
                                ev.opacity_delta = ev.opacity_delta.saturating_sub(1);
                            }
                            key if key == VK_OEM_6.0 || key == VK_OEM_PLUS.0 => {
                                ev.opacity_delta = ev.opacity_delta.saturating_add(1);
                            }
                            _ => {}
                        }
                    }
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    if !ptr.is_null() {
                        (*ptr).events.borrow_mut().quit = true;
                    }
                    return LRESULT(0);
                }
                WM_DESTROY => {
                    if !ptr.is_null() {
                        (*ptr).events.borrow_mut().quit = true;
                        if let Ok(mut renderer) = (*ptr).renderer.try_borrow_mut() {
                            *renderer = None;
                        }
                    }
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    return LRESULT(0);
                }
                _ => {}
            }
            DefWindowProcW(hwnd, message, wparam, lparam)
        }
    }))
    .unwrap_or_else(|_| {
        af_diagnostics::warning("AF-HOST-012", "demo_wndproc_panic");
        LRESULT(0)
    })
}

pub(super) fn run(duration: Option<Duration>) -> Result<(), String> {
    let class_name = w!("AFD.DesktopCardDemo");
    // SAFETY: 仅在当前进程注册一次无边框桌面卡片窗口类。
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(demo_wndproc),
        hInstance: instance.into(),
        // SAFETY: 加载系统默认箭头光标；配合统一 `WS_EX_NOREDIRECTIONBITMAP` 玻璃窗口使用空画刷避免闪白。
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        hbrBackground: glass_class_background_brush(),
        lpszClassName: class_name,
        ..Default::default()
    };
    // SAFETY: `wc` 字段完整且 `class_name` 为静态宽字符串。
    let atom = unsafe { RegisterClassW(&wc) };
    if atom == 0 && Error::from_thread().code() != ERROR_CLASS_ALREADY_EXISTS.into() {
        return Err(Error::from_thread().to_string());
    }

    let state = Box::new(SharedWindowState {
        events: RefCell::new(WindowEvents::default()),
        renderer: RefCell::new(None),
    });
    let state_ptr = &*state as *const SharedWindowState;

    let mut show_lyrics = true;
    let work_area = primary_work_area();
    let initial_dpi = primary_dpi();
    let scale = initial_dpi as f32 / 96.0;
    let width_px = (LYRICS_WIDTH_DIP * scale).round() as i32;
    let height_px = (LYRICS_HEIGHT_DIP * scale).round() as i32;
    let x = work_area.left + ((work_area.right - work_area.left) - width_px) / 2;
    let y = work_area.top + ((work_area.bottom - work_area.top) - height_px) / 2;

    let (ex_style, style) = glass_window_styles(GlassWindowSpec {
        activatable: true,
        click_through: false,
        topmost: false,
        tool_window: false,
    });
    // 不加 WS_VISIBLE，待 DWM 材质与首帧就绪后再 ShowWindow(SW_SHOW) + SetForegroundWindow。
    // SAFETY: 窗口类名已注册，所有参数有效。
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name,
            w!("AFD Desktop Card"),
            style,
            x,
            y,
            width_px,
            height_px,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
    .map_err(|e| e.to_string())?;

    // SAFETY: `state` 由 `guard` 独占持有，直到清零并 `DestroyWindow` 后才释放。
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
    }
    let mut gpu = SharedGpuContext::new();
    let guard = DemoWindowGuard { hwnd, state };

    let mut dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let actual_scale = dpi as f32 / 96.0;
    let actual_w = (LYRICS_WIDTH_DIP * actual_scale).round() as i32;
    let actual_h = (LYRICS_HEIGHT_DIP * actual_scale).round() as i32;
    if actual_w != width_px || actual_h != height_px {
        // SAFETY: 同步窗口物理尺寸到实际显示器 DPI。
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                x,
                y,
                actual_w.max(1),
                actual_h.max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }

    let mut backdrop_mode = BackdropMode::Acrylic;
    let mut theme_mode = ThemeMode::Dark;
    let mut icon_pack = IconPackId::FluentRegular;
    let mut tint_overlay: f32 = 0.0;
    let mut env = read_system_env();
    let mut cover_seed = DEFAULT_SEED;
    let mut skin = build_demo_skin(theme_mode, backdrop_mode, icon_pack, cover_seed, env);
    let mut backdrop = GlassBackdropState::default();
    backdrop.sync(hwnd, &skin.surface_card, skin.is_dark, true, true);

    *guard.state.renderer.borrow_mut() = Some(CardSurfaceRenderer::new(
        &mut gpu,
        hwnd,
        actual_w.max(1) as u32,
        actual_h.max(1) as u32,
    )?);
    let mut media_client = media::Client::start().map_err(|e| e.to_string())?;
    media_client.set_epoch(COVER_EPOCH);
    media_client.set_lyrics_enabled(show_lyrics);
    let host_alive = Arc::new(());
    let mut fonts: Option<FontSystem> = None;
    let mut current_song: Option<Arc<Song>> = None;
    let mut current_cover: Option<DecodedCover> = None;
    let mut backend_connected = media_client.is_connected();
    let motion_policy = read_motion_policy();
    let mut lyric_view = LyricView::new(LyricStyle::default());
    lyric_view.set_policy(motion_policy);
    lyric_view.set_document(None, "等待播放音乐…");
    let mut button_motions = [ButtonMotion::new(motion_policy); CONTROL_COUNT];
    let mut playback_clock = PlaybackClock::new();
    let mut last_playback_tick: Option<Instant> = None;
    let mut lyric_wake_at: Option<Instant> = None;
    let mut motion_clock = MotionClock::new();
    let mut animating = false;
    let mut dirty = true;
    let mut surface_retry_count: u32 = 0;
    let mut surface_retry_after: Option<Instant> = None;
    let start = Instant::now();
    guard.state.events.borrow_mut().active_dpi = dpi;

    // SAFETY: 将窗口置前并获得键盘焦点，方便直接按 M / T / I / L / Esc 验收。
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    if backdrop.is_active() {
        notify_glass_backdrop_active(hwnd);
    }

    loop {
        if duration.is_some_and(|limit| start.elapsed() >= limit) {
            break;
        }

        // SAFETY: 当前线程为窗口消息线程。
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    guard.state.events.borrow_mut().quit = true;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let mut reapply_skin = false;
        let mut toggled_lyrics = false;
        let clicked_control;
        let pointer_dip;
        let pressed_control;
        let resized;
        {
            let mut ev = guard.state.events.borrow_mut();
            if ev.quit {
                break;
            }
            if ev.cycle_backdrop {
                ev.cycle_backdrop = false;
                backdrop_mode = backdrop_mode.next();
                reapply_skin = true;
            }
            if ev.cycle_theme {
                ev.cycle_theme = false;
                theme_mode = theme_mode.next();
                reapply_skin = true;
            }
            if ev.cycle_icon_pack {
                ev.cycle_icon_pack = false;
                icon_pack = icon_pack.next();
                reapply_skin = true;
            }
            if ev.toggle_lyrics {
                ev.toggle_lyrics = false;
                toggled_lyrics = true;
            }
            clicked_control = ev.clicked_control.take();
            pointer_dip = ev.pointer_dip;
            pressed_control = ev.pressed_control;
            if ev.opacity_delta != 0 {
                let delta = f32::from(ev.opacity_delta) * OPACITY_STEP;
                ev.opacity_delta = 0;
                if backdrop_mode != BackdropMode::Solid {
                    tint_overlay = (tint_overlay + delta).clamp(0.0, 0.70);
                    surface_retry_after = None;
                    dirty = true;
                }
            }
            if ev.settings_changed {
                ev.settings_changed = false;
                env = read_system_env();
                let policy = read_motion_policy();
                lyric_view.set_policy(policy);
                for bm in &mut button_motions {
                    bm.set_policy(policy);
                }
                surface_retry_count = 0;
                surface_retry_after = None;
                backdrop.invalidate();
                reapply_skin = true;
            }
            if let Some(new_dpi) = ev.dpi.take() {
                dpi = new_dpi;
                ev.active_dpi = dpi;
                surface_retry_after = None;
                dirty = true;
            }
            resized = ev.resized.take();
            if ev.paint {
                ev.paint = false;
                surface_retry_after = None;
                dirty = true;
            }
        }
        // 已释放 `events` 借用后再调用 `renderer.resize`。
        if let Some([w, h]) = resized {
            if let Some(renderer) = guard.state.renderer.borrow_mut().as_mut() {
                renderer.resize(&gpu, w, h);
            }
            surface_retry_after = None;
            dirty = true;
        }
        if let Some(slot) = clicked_control {
            match slot {
                ControlSlot::Previous => {
                    if let Some(song) = current_song
                        .as_ref()
                        .filter(|s| s.supports(MediaAction::Previous))
                    {
                        media_client.activate(Activation {
                            visible: Arc::downgrade(&host_alive),
                            song: Arc::clone(song),
                            action: MediaAction::Previous,
                            _guard: None,
                        });
                    }
                }
                ControlSlot::PlayPause => {
                    if let Some(song) = &current_song
                        && let Some(action) = song.play_button()
                    {
                        media_client.activate(Activation {
                            visible: Arc::downgrade(&host_alive),
                            song: Arc::clone(song),
                            action,
                            _guard: None,
                        });
                    }
                }
                ControlSlot::Next => {
                    if let Some(song) = current_song
                        .as_ref()
                        .filter(|s| s.supports(MediaAction::Next))
                    {
                        media_client.activate(Activation {
                            visible: Arc::downgrade(&host_alive),
                            song: Arc::clone(song),
                            action: MediaAction::Next,
                            _guard: None,
                        });
                    }
                }
                ControlSlot::AppVolume => {}
            }
            surface_retry_after = None;
            dirty = true;
        }
        if toggled_lyrics {
            show_lyrics = !show_lyrics;
            media_client.set_lyrics_enabled(show_lyrics);
            let s = dpi.max(96) as f32 / 96.0;
            let (tw, th) = if show_lyrics {
                (LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP)
            } else {
                (COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP)
            };
            // SAFETY: 已释放 `events` 借用，可安全调用 `SetWindowPos`。
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    (tw * s).round().max(1.0) as i32,
                    (th * s).round().max(1.0) as i32,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            let post_resize = guard.state.events.borrow_mut().resized.take();
            if let Some([w, h]) = post_resize
                && let Some(renderer) = guard.state.renderer.borrow_mut().as_mut()
            {
                renderer.resize(&gpu, w, h);
            }
            surface_retry_after = None;
            dirty = true;
        }

        if fonts.is_none()
            && let Some(loaded) = media_client.take_fonts()?
        {
            fonts = Some(loaded);
            dirty = true;
        }

        let latest_connected = media_client.is_connected();
        if latest_connected != backend_connected {
            backend_connected = latest_connected;
            dirty = true;
        }
        let now = Instant::now();
        let latest_song = media_client.song();
        let song_changed = match (&current_song, &latest_song) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a != b,
            (None, None) => false,
            _ => true,
        };
        if song_changed {
            let track_switched = match (&current_song, &latest_song) {
                (Some(a), Some(b)) => !a.same_track(b),
                (None, None) => false,
                _ => true,
            };
            if track_switched {
                playback_clock.reset();
                lyric_wake_at = None;
            } else if let Some(prev) = last_playback_tick {
                let elapsed = now.saturating_duration_since(prev).as_secs_f64();
                playback_clock.advance_elapsed(elapsed);
            }
            if let Some(song) = &latest_song {
                if let Some((pos, dur)) = song.live_position_ms() {
                    playback_clock.sync(pos, song.playing, dur);
                } else {
                    playback_clock.sync(0, song.playing, None);
                }
                last_playback_tick = Some(now);
            } else {
                playback_clock.reset();
                last_playback_tick = None;
                lyric_wake_at = None;
                lyric_view.set_document(
                    None,
                    if backend_connected {
                        "等待播放音乐…"
                    } else {
                        "未连接 af-runtime 后端"
                    },
                );
            }
            current_song = latest_song;
            dirty = true;
        }
        if let Some(payload) = media_client.take_lyrics() {
            let status = lyrics_status_label(&payload.state, payload.document.as_deref());
            let doc = payload
                .document
                .as_deref()
                .filter(|d| d.content == LyricsContent::Lyrics && !d.lines.is_empty())
                .cloned();
            lyric_view.set_document(doc, status);
            dirty = true;
        }
        let latest_cover = current_song
            .as_deref()
            .and_then(|song| media_client.cover(COVER_EPOCH, song));
        let cover_changed = match (&current_cover, &latest_cover) {
            (Some(a), Some(b)) => !a.ptr_eq(b),
            (None, None) => false,
            _ => true,
        };
        if cover_changed {
            if let Some(cover) = &latest_cover {
                cover_seed =
                    Preferences::dominant_cover_seed(&cover.pixels).unwrap_or(DEFAULT_SEED);
                if matches!(
                    theme_mode,
                    ThemeMode::CoverHctDark | ThemeMode::CoverHctLight
                ) {
                    reapply_skin = true;
                }
            }
            if let Some(renderer) = guard.state.renderer.borrow_mut().as_mut() {
                renderer.sync_cover(&mut gpu, latest_cover.as_ref())?;
            }
            current_cover = latest_cover;
            dirty = true;
        }

        if reapply_skin {
            skin = build_demo_skin(theme_mode, backdrop_mode, icon_pack, cover_seed, env);
            backdrop.sync(hwnd, &skin.surface_card, skin.is_dark, true, true);
            dirty = true;
        }

        let is_playing = current_song.as_deref().is_some_and(|s| s.playing);
        if !show_lyrics || !is_playing {
            lyric_wake_at = None;
        } else if let Some(wake_at) = lyric_wake_at
            && now >= wake_at
        {
            lyric_wake_at = None;
            dirty = true;
        }

        let retry_waiting = surface_retry_after.is_some_and(|at| now < at);
        let need_frame = (dirty || animating) && !retry_waiting;
        if need_frame
            && let Some(font_system) = &mut fonts
            && let Some([w_px, h_px]) = guard.state.renderer.borrow().as_ref().map(|r| r.size_px())
        {
            let dt = motion_clock.tick(now);
            let playback_dt = last_playback_tick.replace(now).map_or(0.0, |prev| {
                now.saturating_duration_since(prev).as_secs_f64()
            });
            let playback_ms = playback_clock.advance_elapsed(playback_dt);

            let scale = dpi.max(96) as f32 / 96.0;
            let layout = compute_layout(
                [w_px as f32 / scale, h_px as f32 / scale],
                show_lyrics,
                &skin,
            );
            guard.state.events.borrow_mut().control_rects = layout.control_rects;

            let hovered_slot = pointer_dip.and_then(|pt| hit_control(&layout.control_rects, pt));
            let mut buttons_animating = false;
            for slot in ControlSlot::ALL {
                let idx = slot as usize;
                let req = button_motions[idx].step(
                    hovered_slot == Some(slot),
                    pressed_control == Some(slot),
                    dt,
                );
                if req == FrameRequest::Continue {
                    buttons_animating = true;
                }
            }

            let lyrics_animating = if let Some(lyrics_rect) = layout.lyrics_rect {
                let req = lyric_view.update(
                    font_system,
                    &skin,
                    lyrics_rect,
                    playback_ms,
                    is_playing,
                    dt,
                    FontFamily::Named(&skin.typography.sans_family),
                );
                req == FrameRequest::Continue
            } else {
                false
            };
            lyric_wake_at = if show_lyrics && is_playing && !lyrics_animating {
                lyric_view
                    .next_wake_delay_ms()
                    .map(|ms| now + Duration::from_millis(u64::from(ms)))
            } else {
                None
            };
            animating = lyrics_animating || buttons_animating;

            let can_prev = current_song
                .as_deref()
                .is_some_and(|s| s.supports(MediaAction::Previous));
            let can_play = current_song
                .as_deref()
                .is_some_and(|s| s.play_button().is_some());
            let can_next = current_song
                .as_deref()
                .is_some_and(|s| s.supports(MediaAction::Next));
            let controls = ControlVisuals {
                icons: [
                    IconId::Previous,
                    if is_playing {
                        IconId::Pause
                    } else {
                        IconId::Play
                    },
                    IconId::Next,
                    IconId::AppVolume,
                ],
                disabled: [!can_prev, !can_play, !can_next, false],
                active: [false; CONTROL_COUNT],
                motions: button_motions,
            };

            let (default_title, default_artist) = if backend_connected {
                ("暂无媒体播放", "播放任意音乐即可实时同步 SMTC")
            } else {
                ("未连接 af-runtime 后端", "请先启动 af-runtime 以同步 SMTC")
            };
            let title = current_song
                .as_deref()
                .map(|s| s.title.as_str())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(default_title);
            let artist = current_song
                .as_deref()
                .map(|s| s.artist.as_str())
                .filter(|a| !a.trim().is_empty())
                .unwrap_or(default_artist);
            let backdrop_active = backdrop.is_active();
            let (effective_backdrop, active_pct, overlay_opacity) =
                if env.system_high_contrast.is_some() {
                    ("高对比度 Solid", None, 0.0)
                } else if !env.transparency_enabled {
                    ("透明已关 Solid", None, 0.0)
                } else if backdrop_active {
                    (
                        backdrop_mode.label(),
                        Some((tint_overlay * 100.0).round() as u8),
                        tint_overlay,
                    )
                } else {
                    ("Solid", None, 0.0)
                };
            let caption = match active_pct {
                Some(pct) => format!(
                    "{effective_backdrop} {pct}% · {} · {}  [I 图标 · M 材质 · T 配色]",
                    theme_mode.label(),
                    skin.icon_pack.label_zh()
                ),
                None => format!(
                    "{effective_backdrop} · {} · {}  [I 图标 · M 材质 · T 配色]",
                    theme_mode.label(),
                    skin.icon_pack.label_zh()
                ),
            };
            let outcome = {
                let mut renderer_guard = guard.state.renderer.borrow_mut();
                match renderer_guard.as_mut() {
                    Some(renderer) => renderer.present_card(
                        &mut gpu,
                        dpi,
                        &skin,
                        &layout,
                        &CardContent {
                            title,
                            artist,
                            caption: Some(&caption),
                            overlay_opacity,
                            show_lyrics,
                            backdrop_active,
                            snapped_edges: super::layout::SnappedEdges::default(),
                            hovered_lyric_rect: None,
                            progress: super::progress::ProgressBarVisuals {
                                mode: super::progress::ProgressDisplayMode::Seekable {
                                    position_ms: (playback_ms.round().max(0.0) as u64).min(225_000),
                                    duration_ms: 225_000,
                                },
                                ..Default::default()
                            },
                            ambient: super::ambient::AmbientCoverGlowVisuals::default(),
                            mini_spectrum: None,
                            chrome_alpha: 1.0,
                            chrome_offset_y: 0.0,
                            controls: &controls,
                        },
                        &lyric_view,
                        font_system,
                    )?,
                    None => break,
                }
            };
            match outcome {
                PresentOutcome::Presented => {
                    dirty = false;
                    surface_retry_count = 0;
                    surface_retry_after = None;
                }
                PresentOutcome::Occluded => {
                    dirty = true;
                    surface_retry_after = Some(Instant::now() + Duration::from_millis(500));
                }
                PresentOutcome::RetryLater => {
                    dirty = true;
                    surface_retry_count = surface_retry_count.saturating_add(1);
                    let delay_ms = match surface_retry_count {
                        1 => 100,
                        2 => 250,
                        _ => 1_000,
                    };
                    surface_retry_after = Some(Instant::now() + Duration::from_millis(delay_ms));
                }
            }
        }

        if !animating && !dirty {
            motion_clock.reset();
        }
        // 按需渲染：播放或弹簧运动中 ~120fps 跟手推进，退避/静止期休眠。
        let wait_ms = if let Some(retry_at) = surface_retry_after {
            (retry_at
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(120) as u32)
                .max(1)
        } else if dirty || animating {
            8
        } else if let Some(wake_at) = lyric_wake_at {
            (wake_at
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(120) as u32)
                .max(1)
        } else {
            120
        };
        // SAFETY: 等待窗口消息或超时。
        unsafe {
            MsgWaitForMultipleObjectsEx(None, wait_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }

    // `media_client` 先于 `guard` 析构，`guard` 按 `renderer -> DestroyWindow -> state` 顺序释放，最后释放共享 `gpu`。
    drop(media_client);
    drop(guard);
    gpu.destroy();
    Ok(())
}

fn read_system_env() -> SystemEnv {
    SystemEnv {
        system_light: menu::system_light_theme().unwrap_or(false),
        transparency_enabled: menu::system_transparency(),
        system_high_contrast: preferences::system_contrast()
            .map(|([r, g, b], [sr, sg, sb])| ([r, g, b, 255], [sr, sg, sb, 255])),
        system_accent: menu::system_accent_color(),
    }
}

fn build_demo_skin(
    theme: ThemeMode,
    backdrop: BackdropMode,
    icon_pack: IconPackId,
    cover_seed: Rgba8,
    env: SystemEnv,
) -> Skin {
    if env.system_high_contrast.is_some() {
        let mut hc = Skin::resolve("high_contrast", env).skin;
        hc.icon_pack = icon_pack;
        return hc;
    }

    let mut skin = match theme {
        ThemeMode::Dark => Skin::builtin(BuiltinSkinId::DarkFrosted),
        ThemeMode::Light => Skin::builtin(BuiltinSkinId::LightMinimal),
        ThemeMode::CoverHctDark => Skin::from_seed(cover_seed, true),
        ThemeMode::CoverHctLight => Skin::from_seed(cover_seed, false),
    };
    skin.icon_pack = icon_pack;

    if !env.transparency_enabled {
        skin.surface_card = SurfaceMaterial::Solid {
            color: [
                skin.colors.card[0],
                skin.colors.card[1],
                skin.colors.card[2],
                255,
            ],
        };
        return skin;
    }

    match backdrop.native_kind() {
        Some(kind) => {
            let tint = match skin.surface_card {
                SurfaceMaterial::NativeGlass { tint, .. } => tint,
                _ => skin.colors.card,
            };
            skin.surface_card = SurfaceMaterial::NativeGlass {
                backdrop: kind,
                blur_dip: 16.0,
                tint,
            };
        }
        None => {
            skin.surface_card = SurfaceMaterial::Solid {
                color: [
                    skin.colors.card[0],
                    skin.colors.card[1],
                    skin.colors.card[2],
                    255,
                ],
            };
        }
    }
    skin
}
