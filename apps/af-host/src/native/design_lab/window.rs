//! Win11 原生磨砂实验室窗口：支持实时切参、真鼠标弹簧试玩、Space 播停与锁定导出规范快照。

use std::{
    cell::RefCell,
    num::NonZeroIsize,
    time::{Duration, Instant},
};

use af_motion::{MotionClock, MotionPolicy};
use af_render::{FontFamily, FontSystem, Image, Renderer};
use af_skin::Skin;
use af_widgets::{LyricStyle, LyricView, MarqueeState};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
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
    CANVAS_HEIGHT_DIP, CANVAS_WIDTH_DIP, COVER_PX, CanvasBackdrop, DesignLabParams,
    FROZEN_EXPORT_PLAYBACK_MS, build_lab_skin, export_locked_snapshot, extract_cover_seed,
    mock_cover_rgba, mock_lyrics, mock_spectrum,
    scene::{HitTarget, LabAssets, LabButtonStates, LabCanvas, LabHitMap},
};
use crate::native::backdrop::{
    GlassBackdropState, GlassWindowSpec, glass_class_background_brush, glass_window_styles,
    handle_glass_nc_message, is_glass_theme_message, notify_glass_backdrop_active,
};

struct WindowEvents {
    quit: bool,
    toggle_play: bool,
    trigger_export: bool,
    settings_changed: bool,
    paint: bool,
    resized: Option<[u32; 2]>,
    dpi: Option<u32>,
    active_dpi: u32,
    pointer_dip: Option<[f32; 2]>,
    tracking_leave: bool,
    pressed_dip: Option<[f32; 2]>,
    clicked_dip: Option<[f32; 2]>,
    is_interactive_hit: Box<dyn Fn([f32; 2]) -> bool>,
}

impl WindowEvents {
    fn new(hit_fn: impl Fn([f32; 2]) -> bool + 'static) -> Self {
        Self {
            quit: false,
            toggle_play: false,
            trigger_export: false,
            settings_changed: false,
            paint: false,
            resized: None,
            dpi: None,
            active_dpi: 96,
            pointer_dip: None,
            tracking_leave: false,
            pressed_dip: None,
            clicked_dip: None,
            is_interactive_hit: Box::new(hit_fn),
        }
    }
}

struct LabRenderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    canvas: Renderer,
    cover: Option<Image>,
}

struct PresentArgs<'a> {
    dpi: u32,
    params: DesignLabParams,
    skin: &'a Skin,
    native_dwm_active: bool,
    is_playing: bool,
    hovered_target: Option<HitTarget>,
    export_status: Option<&'a str>,
    buttons: &'a LabButtonStates,
    marquee: &'a MarqueeState,
    spectrum: &'a [f32],
    peaks: &'a [f32],
    playback_ms: f64,
    dt_s: f32,
}

impl LabRenderer {
    /// 调用方必须先释放 `LabRenderer`，再销毁所属 `HWND`。
    fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self, String> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::DX12;
        descriptor.flags = wgpu::InstanceFlags::empty();
        descriptor.backend_options.dx12.presentation_system =
            wgpu::Dx12SwapchainKind::DxgiFromVisual;
        let instance = wgpu::Instance::new(descriptor);
        let handle = Win32WindowHandle::new(NonZeroIsize::new(hwnd.0 as isize).ok_or("null HWND")?);
        // SAFETY: `LabRenderer` 仅在窗口线程使用且保证先于 `DestroyWindow` 释放。
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::Windows(WindowsDisplayHandle::new())),
                raw_window_handle: RawWindowHandle::Win32(handle),
            })
        }
        .map_err(|e| e.to_string())?;
        let adapter = af_render::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            power_preference: wgpu::PowerPreference::LowPower,
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let (device, queue) =
            af_render::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            }))
            .map_err(|e| e.to_string())?;
        let caps = surface.get_capabilities(&adapter);
        if !caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            return Err("DX12 DirectComposition premultiplied alpha unavailable".into());
        }
        let mut config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .ok_or("unsupported surface")?;
        if caps.formats.contains(&wgpu::TextureFormat::Bgra8Unorm) {
            config.format = wgpu::TextureFormat::Bgra8Unorm;
        }
        config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
        config.desired_maximum_frame_latency = 2;
        surface.configure(&device, &config);
        let canvas = Renderer::new(&device, &queue, config.format)?;
        Ok(Self {
            surface,
            device,
            queue,
            config,
            canvas,
            cover: None,
        })
    }

    fn resize(&mut self, width: u32, height: u32) {
        let (w, h) = (width.max(1), height.max(1));
        if self.config.width != w || self.config.height != h {
            self.config.width = w;
            self.config.height = h;
            self.surface.configure(&self.device, &self.config);
            self.canvas.invalidate();
        }
    }

    fn upload_cover(&mut self, pixels: Option<&[u8]>) -> Result<(), String> {
        self.cover = match pixels {
            Some(px) => {
                Some(
                    self.canvas
                        .image(&self.device, &self.queue, [COVER_PX, COVER_PX], px)?,
                )
            }
            None => None,
        };
        Ok(())
    }

    fn present(
        &mut self,
        args: PresentArgs<'_>,
        fonts: &mut FontSystem,
        lyrics: &mut LyricView,
        hit_map: &mut LabHitMap,
    ) -> Result<(), String> {
        let output = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Occluded | wgpu::CurrentSurfaceTexture::Timeout => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("design lab surface validation error".into());
            }
        };

        let assets = LabAssets::prepare(
            &self.canvas,
            &self.device,
            &self.queue,
            args.dpi.max(96),
            args.skin,
            args.params,
            self.cover.clone(),
        )?;
        let canvas = LabCanvas {
            params: args.params,
            skin: args.skin,
            assets: &assets,
            dpi: args.dpi.max(96),
            native_dwm_active: args.native_dwm_active,
            is_playing: args.is_playing,
            hovered_target: args.hovered_target,
            export_status: args.export_status,
            show_close_button: true,
            buttons: args.buttons,
            marquee: args.marquee,
            spectrum: args.spectrum,
            peaks: args.peaks,
        };
        let frame = canvas.build_frame(fonts, lyrics, args.playback_ms, args.dt_s, hit_map);
        let encoder =
            self.canvas
                .encode(&self.device, &self.queue, &output.texture, &frame, fonts)?;
        self.queue.submit([encoder.finish()]);
        self.queue.present(output);
        Ok(())
    }
}

unsafe extern "system" fn lab_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(res) = handle_glass_nc_message(hwnd, message, wparam, lparam, true) {
        return res;
    }
    // SAFETY: `GWLP_USERDATA` 指向窗口线程栈上存活的 `RefCell<WindowEvents>`，销毁前已清零。
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<WindowEvents>;
        match message {
            WM_NCHITTEST => return LRESULT(HTCLIENT as isize),
            WM_MOUSEMOVE => {
                let mut need_track = false;
                if !ptr.is_null() {
                    let x = (lparam.0 & 0xFFFF) as i16 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                    let mut ev = (*ptr).borrow_mut();
                    let scale = ev.active_dpi.max(96) as f32 / 96.0;
                    ev.pointer_dip = Some([x / scale, y / scale]);
                    if !ev.tracking_leave {
                        ev.tracking_leave = true;
                        need_track = true;
                    }
                    ev.paint = true;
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
                    let mut ev = (*ptr).borrow_mut();
                    ev.pointer_dip = None;
                    ev.tracking_leave = false;
                    ev.paint = true;
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let mut hit_interactive = false;
                if !ptr.is_null() {
                    let x = (lparam.0 & 0xFFFF) as i16 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                    let mut ev = (*ptr).borrow_mut();
                    let scale = ev.active_dpi.max(96) as f32 / 96.0;
                    let dip = [x / scale, y / scale];
                    ev.pointer_dip = Some(dip);
                    hit_interactive = (ev.is_interactive_hit)(dip);
                    if hit_interactive {
                        ev.pressed_dip = Some(dip);
                        ev.paint = true;
                    }
                }
                if hit_interactive {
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
                // 必须在 ReleaseCapture 之前读取 pressed_dip，避免 WM_CAPTURECHANGED 同步清空。
                if !ptr.is_null() {
                    let x = (lparam.0 & 0xFFFF) as i16 as f32;
                    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                    let mut ev = (*ptr).borrow_mut();
                    let scale = ev.active_dpi.max(96) as f32 / 96.0;
                    let dip = [x / scale, y / scale];
                    if ev.pressed_dip.take().is_some() {
                        ev.clicked_dip = Some(dip);
                    }
                    ev.paint = true;
                }
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            WM_CAPTURECHANGED => {
                if !ptr.is_null() {
                    let mut ev = (*ptr).borrow_mut();
                    if ev.pressed_dip.take().is_some() {
                        ev.paint = true;
                    }
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                if !ptr.is_null() {
                    (*ptr).borrow_mut().paint = true;
                }
                return LRESULT(0);
            }
            WM_SIZE => {
                if !ptr.is_null() {
                    let w = (lparam.0 & 0xFFFF) as u32;
                    let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                    if w > 0 && h > 0 {
                        (*ptr).borrow_mut().resized = Some([w, h]);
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
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                if !ptr.is_null() && new_dpi > 0 {
                    let mut ev = (*ptr).borrow_mut();
                    ev.dpi = Some(new_dpi);
                    ev.paint = true;
                }
                return LRESULT(0);
            }
            msg if is_glass_theme_message(msg, wparam, lparam) => {
                if !ptr.is_null() {
                    (*ptr).borrow_mut().settings_changed = true;
                }
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if !ptr.is_null() {
                    let mut ev = (*ptr).borrow_mut();
                    match wparam.0 as u16 {
                        key if key == VK_ESCAPE.0 => ev.quit = true,
                        key if key == VK_SPACE.0 => ev.toggle_play = true,
                        0x53 => ev.trigger_export = true, // 'S'
                        _ => {}
                    }
                }
                return LRESULT(0);
            }
            WM_CLOSE | WM_DESTROY => {
                if !ptr.is_null() {
                    (*ptr).borrow_mut().quit = true;
                }
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

pub(super) fn run(duration: Option<Duration>) -> Result<(), String> {
    let class_name = w!("AFD.DesignLab");
    // SAFETY: 仅在当前进程注册一次无边框视觉规范实验室窗口类。
    let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(lab_wndproc),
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

    let shared_hits = std::rc::Rc::new(RefCell::new(LabHitMap::default()));
    let hit_query = std::rc::Rc::clone(&shared_hits);
    let events = Box::new(RefCell::new(WindowEvents::new(move |dip| {
        hit_query.borrow().hit_test(dip).is_some()
    })));
    let events_ptr = &*events as *const RefCell<WindowEvents>;

    let work_area = primary_work_area();
    let initial_dpi = primary_dpi();
    let scale = initial_dpi as f32 / 96.0;
    let width_px = (CANVAS_WIDTH_DIP * scale).round() as i32;
    let height_px = (CANVAS_HEIGHT_DIP * scale).round() as i32;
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
            w!("AFD 视觉规范实验室"),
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

    // SAFETY: `events` 存活到 `DestroyWindow` 之后，窗口过程仅在当前线程访问。
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, events_ptr as isize);
    }

    let mut dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    events.borrow_mut().active_dpi = dpi;
    let actual_scale = dpi as f32 / 96.0;
    let actual_w = (CANVAS_WIDTH_DIP * actual_scale).round() as i32;
    let actual_h = (CANVAS_HEIGHT_DIP * actual_scale).round() as i32;
    if actual_w != width_px || actual_h != height_px {
        // SAFETY: 同步窗口物理尺寸到实际显示器 DPI。
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                x,
                y,
                actual_w,
                actual_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }

    let mut params = DesignLabParams::default();
    let mut cover_pixels = mock_cover_rgba(params.mock_data);
    let mut cover_seed = cover_pixels
        .as_deref()
        .map(extract_cover_seed)
        .unwrap_or([96, 168, 255, 255]);
    let mut skin = build_lab_skin(params, cover_seed);
    let mut backdrop = GlassBackdropState::default();
    let mut native_dwm_active = apply_lab_backdrop(&mut backdrop, hwnd, params, &skin, true);

    let mut renderer = LabRenderer::new(hwnd, actual_w.max(1) as u32, actual_h.max(1) as u32)?;
    renderer.upload_cover(cover_pixels.as_deref())?;

    let mut fonts = af_render::new_font_system();
    let mut motion_policy = read_motion_policy();
    let mut buttons = LabButtonStates::default();
    buttons.set_policy(motion_policy);
    let mut lyrics = LyricView::new(LyricStyle {
        font_size_dip: 15.5,
        translation_scale: 0.74,
        line_gap_dip: 10.0,
        translation_gap_dip: 2.0,
        horizontal_padding_dip: 10.0,
        weight: 600,
        translation_weight: 400,
        ..LyricStyle::default()
    });
    lyrics.set_policy(motion_policy);
    lyrics.set_document(Some(mock_lyrics()), "");
    let mut marquee = MarqueeState::new();
    let mut is_playing = true;
    let mut playback_ms = FROZEN_EXPORT_PLAYBACK_MS;
    let mut phase = 0.0f32;
    let mut export_status: Option<&'static str> = None;
    let mut export_status_until: Option<Instant> = None;

    let mut clock = MotionClock::new();
    let mut dirty = true;
    let mut animating = false;
    let start = Instant::now();

    // SAFETY: 置前并获得焦点以响应键盘快捷键。
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    if native_dwm_active {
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
                    events.borrow_mut().quit = true;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let pointer_dip;
        let pressed_dip;
        let clicked_dip;
        let mut trigger_export = false;
        let settings_changed;
        {
            let mut ev = events.borrow_mut();
            if ev.quit {
                break;
            }
            if ev.toggle_play {
                ev.toggle_play = false;
                is_playing = !is_playing;
                dirty = true;
            }
            if ev.trigger_export {
                ev.trigger_export = false;
                trigger_export = true;
            }
            settings_changed = std::mem::take(&mut ev.settings_changed);
            if let Some(new_dpi) = ev.dpi.take() {
                dpi = new_dpi;
                ev.active_dpi = dpi;
                dirty = true;
            }
            if let Some([w, h]) = ev.resized.take() {
                renderer.resize(w, h);
                dirty = true;
            }
            if ev.paint {
                ev.paint = false;
                dirty = true;
            }
            pointer_dip = ev.pointer_dip;
            pressed_dip = ev.pressed_dip;
            clicked_dip = ev.clicked_dip.take();
        }

        let hovered_target = pointer_dip.and_then(|pt| shared_hits.borrow().hit_test(pt));
        let pressed_target = pressed_dip.and_then(|pt| shared_hits.borrow().hit_test(pt));

        let mut reapply_skin = false;
        let mut reload_cover = false;
        if settings_changed {
            motion_policy = read_motion_policy();
            buttons.set_policy(motion_policy);
            lyrics.set_policy(motion_policy);
            backdrop.invalidate();
            reapply_skin = true;
            dirty = true;
        }
        if let Some(pt) = clicked_dip
            && let Some(target) = shared_hits.borrow().hit_test(pt)
        {
            match target {
                HitTarget::SelectSkin(p) => {
                    params.skin = p;
                    reapply_skin = true;
                }
                HitTarget::SelectMaterial(m) => {
                    params.material = m;
                    reapply_skin = true;
                }
                HitTarget::SelectBackdrop(b) => {
                    params.backdrop = b;
                    reapply_skin = true;
                }
                HitTarget::SelectIconPack(pack) => {
                    params.icon_pack = pack;
                    reapply_skin = true;
                }
                HitTarget::SelectMockData(data) => {
                    params.mock_data = data;
                    reload_cover = true;
                    marquee.trigger_track_enter(motion_policy == MotionPolicy::Reduced);
                    reapply_skin = true;
                }
                HitTarget::StepOuterRadius(d) => {
                    params.step_outer_radius(d);
                    reapply_skin = true;
                }
                HitTarget::StepButtonRadius(d) => {
                    params.button_radius = params.button_radius.step(d);
                    reapply_skin = true;
                }
                HitTarget::StepDensity(d) => {
                    params.density = params.density.step(d);
                    reapply_skin = true;
                }
                HitTarget::StepIconRatio(d) => {
                    params.step_icon_ratio(d);
                    reapply_skin = true;
                }
                HitTarget::StepOverlayOpacity(d) => {
                    params.step_overlay_opacity(d);
                }
                HitTarget::LockAndExport => {
                    trigger_export = true;
                }
                HitTarget::CloseWindow => break,
                HitTarget::DemoButton(slot) => {
                    if matches!(slot, 4 | 8 | 14 | 23) {
                        is_playing = !is_playing;
                    }
                }
            }
            dirty = true;
        }

        if reload_cover {
            cover_pixels = mock_cover_rgba(params.mock_data);
            cover_seed = cover_pixels
                .as_deref()
                .map(extract_cover_seed)
                .unwrap_or([96, 168, 255, 255]);
            renderer.upload_cover(cover_pixels.as_deref())?;
        }

        if reapply_skin {
            skin = build_lab_skin(params, cover_seed);
            native_dwm_active =
                apply_lab_backdrop(&mut backdrop, hwnd, params, &skin, settings_changed);
            dirty = true;
        }

        if trigger_export {
            match export_locked_snapshot(
                &renderer.device,
                &renderer.queue,
                &mut fonts,
                params,
                cover_seed,
            ) {
                Ok(_path) => {
                    export_status = Some("已锁定并导出至 .local/specs/");
                }
                Err(_) => {
                    export_status = Some("导出失败，请检查日志/权限");
                }
            }
            export_status_until = Some(Instant::now() + Duration::from_secs(4));
            dirty = true;
        }

        if let Some(until) = export_status_until
            && Instant::now() >= until
        {
            export_status = None;
            export_status_until = None;
            dirty = true;
        }

        let need_frame = dirty || animating || is_playing;
        if need_frame {
            let dt = clock.tick(Instant::now());
            if is_playing {
                playback_ms += f64::from(dt) * 1000.0;
                if playback_ms > 16000.0 {
                    playback_ms = 0.0;
                }
                phase += dt * 3.2;
            }
            let buttons_moving = buttons.step(hovered_target, pressed_target, dt);
            let sans = FontFamily::Named(&skin.typography.sans_family);
            let track = super::mock_track(params.mock_data);
            let title_w = af_widgets::measure_text_width_dip(
                &mut fonts,
                track.compact_title,
                skin.typography.taskbar_primary_dip,
                600,
                sans,
            );
            let marquee_moving = marquee.update(
                dt,
                title_w,
                176.0,
                false,
                is_playing,
                motion_policy == MotionPolicy::Reduced,
            );
            let spectrum = mock_spectrum(18, phase);
            let peaks: Vec<f32> = spectrum.iter().map(|v| (v + 0.14).min(1.0)).collect();

            let mut hit_map = shared_hits.borrow_mut();
            renderer.present(
                PresentArgs {
                    dpi,
                    params,
                    skin: &skin,
                    native_dwm_active,
                    is_playing,
                    hovered_target,
                    export_status,
                    buttons: &buttons,
                    marquee: &marquee,
                    spectrum: &spectrum,
                    peaks: &peaks,
                    playback_ms,
                    dt_s: dt,
                },
                &mut fonts,
                &mut lyrics,
                &mut hit_map,
            )?;
            animating = buttons_moving || marquee_moving;
            dirty = false;
        } else {
            clock.reset();
        }

        let wait_ms = if dirty || animating {
            8
        } else if is_playing {
            16
        } else {
            120
        };
        // SAFETY: 等待窗口消息或超时。
        unsafe {
            MsgWaitForMultipleObjectsEx(None, wait_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }

    // 先释放 GPU 表面，再清零 GWLP_USERDATA 并销毁 HWND。
    drop(renderer);
    // SAFETY: 清零用户数据指针后销毁当前线程创建的窗口。
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

fn apply_lab_backdrop(
    backdrop: &mut GlassBackdropState,
    hwnd: HWND,
    params: DesignLabParams,
    skin: &Skin,
    force: bool,
) -> bool {
    let solid = af_skin::SurfaceMaterial::Solid {
        color: skin.colors.card,
    };
    let material = if params.backdrop == CanvasBackdrop::TransparentDesktop && !skin.high_contrast {
        &skin.surface_card
    } else {
        &solid
    };
    let round = params.outer_radius_dip() > 0.0;
    backdrop.sync(hwnd, material, skin.is_dark, round, force)
}

fn primary_work_area() -> RECT {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 1280,
        bottom: 720,
    };
    // SAFETY: 读取主屏工作区边界。
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&raw mut rect).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    rect
}

fn primary_dpi() -> u32 {
    // SAFETY: 读取桌面窗口 DPI，失败时回退 96。
    let dpi = unsafe { GetDpiForWindow(GetDesktopWindow()) };
    if dpi >= 96 { dpi } else { 96 }
}

fn read_motion_policy() -> MotionPolicy {
    let mut enabled: i32 = 1;
    // SAFETY: 读取 Windows「显示动画」无障碍设置。
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
    };
    if ok && enabled == 0 {
        MotionPolicy::Reduced
    } else {
        MotionPolicy::Standard
    }
}
