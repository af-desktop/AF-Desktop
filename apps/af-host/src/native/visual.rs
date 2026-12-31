//! S1 合成媒体演示。预览窗口与真实任务栏子窗口共用场景和绘制入口。
pub(super) mod examples;
pub(super) mod export;
pub(super) mod game;
pub(super) mod profile;
mod scene;
mod window;

use std::{
    io::Write as _,
    time::{Duration, Instant},
};

use af_skin::FOLLOW_SYSTEM_ID;
use af_taskbar::{Acceptance, Anchor, Width, synthetic_islands};
use windows::{
    Win32::{
        Foundation::POINT,
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, VK_F2, VK_RETURN, VK_SPACE, VK_TAB,
            },
            WindowsAndMessaging::{
                FindWindowW, HWND_TOP, IsIconic, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow, WindowFromPoint,
            },
        },
    },
    core::w,
};

use super::{animations_enabled, controls::system_locale, geometry, probe, rect_equal, render};
use crate::presentation::Rect;
use render::visual::Artwork;

use export::offscreen_device;
pub(super) use export::{export, parse_export_args};
#[cfg(test)]
use scene::MOTION;
pub(in crate::native) use scene::{
    CoverProgressStyle, ReplicaOptions, ReplicaSurfaceMode, Variant,
};
use scene::{FRAME, LABELS};
#[cfg(test)]
pub(super) use scene::{Gesture, GestureKind, Preview};
#[cfg(not(test))]
use scene::{Gesture, GestureKind, Preview};
pub(super) use scene::{Labels, Panel, Scene};
use window::{Input, Window, WindowKind, p95, set_regions, wait};

pub(super) fn run(on_taskbar: bool, duration: Option<Duration>) -> Result<(), String> {
    let labels = &LABELS[system_locale()];
    // 枚举系统字体可能读取文件，放在后台并在窗口创建前完成。
    let mut fonts = std::thread::spawn(af_render::new_font_system)
        .join()
        .map_err(|_| "system font initialization failed")?;
    if on_taskbar {
        taskbar(
            labels,
            &mut fonts,
            duration.unwrap_or(Duration::from_secs(12)),
        )
    } else {
        preview(labels, &mut fonts, duration)
    }
}

fn preview(
    labels: &'static Labels,
    fonts: &mut glyphon::FontSystem,
    duration: Option<Duration>,
) -> Result<(), String> {
    let (mut transparency, mut system_light) = std::thread::spawn(|| {
        (
            super::menu::system_transparency(),
            super::menu::system_light_theme().unwrap_or(false),
        )
    })
    .join()
    .unwrap_or((true, false));
    let mut appearance_update: Option<std::sync::mpsc::Receiver<(bool, bool)>> = None;
    let mut window = Window::new(WindowKind::Preview, labels.window, (800, 480))?;
    let renderer = window
        .renderer
        .as_ref()
        .ok_or_else(|| "visual preview renderer unavailable".to_owned())?;
    let artwork = Artwork::new(renderer.canvas(), true)?;
    // SAFETY: 显示并操作本线程创建的预览窗口。
    unsafe {
        let _ = ShowWindow(window.hwnd, SW_SHOW);
    }
    let mut preview = Preview::new();
    let start = Instant::now();
    let mut contrast = super::preferences::system_contrast();
    let mut frames = 0;
    let mut next_frame = start;
    let mut dirty = true;
    let mut last_frame = start;
    'desktop: loop {
        let inputs = window.inputs();
        let mut settings_changed = false;
        let now = Instant::now();
        if duration.is_some_and(|d| now.duration_since(start) >= d) {
            break;
        }
        let size = window.size()?;
        // SAFETY: DPI 和可见性均是窗口的同步只读状态。
        let scale = unsafe { GetDpiForWindow(window.hwnd) } as f32 / 96.;
        for input in inputs {
            let panels = preview.panels(size, scale);
            let mut release = false;
            match input {
                Input::Close => break 'desktop,
                Input::Paint => dirty = true,
                Input::Settings => {
                    settings_changed = true;
                    contrast = super::preferences::system_contrast();
                    preview.reduced_motion = !animations_enabled();
                    if preview.reduced_motion {
                        preview.motion_start = None;
                    }
                    dirty = true;
                }
                Input::Down(point) => {
                    if let Some(index) = Preview::hit(panels, point) {
                        preview.focus = None;
                        preview.gesture = Some(Gesture {
                            index,
                            origin: preview.offsets[index],
                            kind: if panels[index].play(scale).contains(point.x, point.y) {
                                GestureKind::Play
                            } else {
                                GestureKind::Drag(point)
                            },
                        });
                        // SAFETY: 拖动由本窗口独占捕获，松开、取消和失焦均释放。
                        unsafe {
                            SetCapture(window.hwnd);
                        }
                        dirty = true;
                    }
                }
                Input::Move(point) => {
                    if let Some(g) = &preview.gesture
                        && let GestureKind::Drag(start) = g.kind
                    {
                        let (index, origin) = (g.index, g.origin);
                        let delta = (point.x - start.x, point.y - start.y);
                        let before = preview.offsets[index];
                        preview.offsets[index] = origin;
                        preview.shift(index, delta, size, scale);
                        if before != preview.offsets[index] {
                            dirty = true;
                            preview.moves += 1;
                        }
                    }
                    let next = Preview::hit(preview.panels(size, scale), point);
                    if preview.hover != next {
                        preview.hover = next;
                        preview.hovers += 1;
                        preview.animate(now);
                        dirty = true;
                    }
                }
                Input::Leave => {
                    if preview.hover.take().is_some() {
                        dirty = true;
                    }
                }
                Input::Up(point) => {
                    if preview
                        .gesture
                        .as_ref()
                        .is_some_and(|g| !matches!(g.kind, GestureKind::Keyboard))
                        && let Some(g) = preview.gesture.take()
                    {
                        if matches!(g.kind, GestureKind::Play)
                            && panels[g.index].play(scale).contains(point.x, point.y)
                        {
                            preview.playing = !preview.playing;
                            preview.animate(now);
                        }
                        dirty = true;
                        release = true;
                    }
                }
                Input::Cancel | Input::FocusLost | Input::Key(0x1b) => {
                    if preview.cancel() {
                        release = true;
                        dirty = true;
                    }
                }
                Input::KeyUp(_) | Input::Activated(_) => continue,
                Input::Key(key) => {
                    const TAB: u16 = VK_TAB.0;
                    const SPACE: u16 = VK_SPACE.0;
                    const F2: u16 = VK_F2.0;
                    const ENTER: u16 = VK_RETURN.0;
                    let moving_by_keyboard = preview
                        .gesture
                        .as_ref()
                        .is_some_and(|g| matches!(g.kind, GestureKind::Keyboard));
                    match key {
                        TAB if preview.gesture.is_none() => {
                            preview.focus = Some(preview.focus.map_or(0, |i| 1 - i));
                        }
                        ENTER if moving_by_keyboard => {
                            preview.gesture = None;
                        }
                        ENTER if preview.gesture.is_none() => {
                            let index = *preview.focus.get_or_insert(0);
                            preview.gesture = Some(Gesture {
                                index,
                                origin: preview.offsets[index],
                                kind: GestureKind::Keyboard,
                            });
                        }
                        SPACE => {
                            preview.playing = !preview.playing;
                            preview.animate(now);
                        }
                        F2 => preview.glass = !preview.glass,
                        0x25..=0x28 if moving_by_keyboard => {
                            let Some(gesture) = preview.gesture.as_ref() else {
                                continue;
                            };
                            let index = gesture.index;
                            let step = (8. * scale).round() as i32;
                            let delta = [(-step, 0), (0, -step), (step, 0), (0, step)]
                                [(key - 0x25) as usize];
                            preview.shift(index, delta, size, scale);
                        }
                        _ => continue,
                    }
                    dirty = true;
                }
            }
            // SAFETY: 不释放其他窗口持有的捕获。
            unsafe {
                if release && GetCapture() == window.hwnd {
                    let _ = ReleaseCapture();
                }
            }
        }
        if settings_changed {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            std::thread::spawn(move || {
                let _ = tx.send((
                    super::menu::system_transparency(),
                    super::menu::system_light_theme().unwrap_or(false),
                ));
            });
            // 丢弃上一代查询结果，避免覆盖更新后的系统设置。
            appearance_update = Some(rx);
        }
        if let Some(rx) = &appearance_update {
            match rx.try_recv() {
                Ok((enabled, light)) => {
                    transparency = enabled;
                    system_light = light;
                    appearance_update = None;
                    dirty = true;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => appearance_update = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        let phase = preview.phase(now);
        let animated = preview.motion_start.is_some() && now >= next_frame;
        // SAFETY: 最小化时不提交帧。恢复时 WM_SIZE 会要求重绘。
        let visible = unsafe { !IsIconic(window.hwnd).as_bool() };
        if visible && (dirty || animated) {
            let scene = Scene {
                size,
                scale,
                panels: preview.panels(size, scale).map(Some),
                backdrop: true,
                glass: preview.glass,
                transparency,
                playing: preview.playing,
                hover: preview.hover,
                focus: preview.focus,
                phase,
                labels,
                contrast,
                variant: Variant::Default,
                replica: ReplicaOptions::default(),
            };
            frames = window.draw(
                size,
                &artwork.frame_with_skin(&scene, FOLLOW_SYSTEM_ID, system_light),
                fonts,
            )?;
            last_frame = now;
            dirty = false;
            next_frame = now + FRAME;
            if phase == 1. {
                preview.motion_start = None;
            }
        }
        let frame_wait = (visible && preview.motion_start.is_some())
            .then(|| next_frame.saturating_duration_since(Instant::now()));
        if !window.events.borrow().is_empty() {
            continue;
        }
        wait(
            [
                frame_wait,
                duration.map(|d| d.saturating_sub(start.elapsed())),
                appearance_update
                    .as_ref()
                    .map(|_| Duration::from_millis(25)),
            ]
            .into_iter()
            .flatten()
            .min(),
        );
    }
    // CLI 夹具输出，仅包含合成场景计数。
    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "case_id": "visual-preview", "frames": frames, "pointer_moves": preview.moves,
            "hover_changes": preview.hovers, "cancelled_drags": preview.cancelled,
            "idle_ms": last_frame.elapsed().as_millis(), "offsets_px": preview.offsets,
        })
    );
    Ok(())
}

fn taskbar(
    labels: &'static Labels,
    fonts: &mut glyphon::FontSystem,
    duration: Duration,
) -> Result<(), String> {
    let (transparency, system_light) = std::thread::spawn(|| {
        (
            super::menu::system_transparency(),
            super::menu::system_light_theme().unwrap_or(false),
        )
    })
    .join()
    .unwrap_or((true, false));
    // SAFETY: 只读取 Explorer 主任务栏，子窗口区域由本进程单独设置。
    let parent = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.map_err(|e| e.to_string())?;
    let (identity, bounds, _, visible) = geometry(parent, 1).map_err(|e| e.to_string())?;
    if !visible || identity.vertical {
        return Err("A visible horizontal taskbar is required for the S1 desktop fixture".into());
    }
    let size = (identity.length_px as u32, identity.thickness_px as u32);
    let scale = identity.dpi as f32 / 96.;
    let mut window = Window::new(WindowKind::Taskbar(parent), labels.window, size)?;
    let renderer = window
        .renderer
        .as_ref()
        .ok_or_else(|| "visual taskbar renderer unavailable".to_owned())?;
    let artwork = Artwork::new(renderer.canvas(), false)?;
    let worker = probe::worker();
    let mut island = synthetic_islands().remove(0);
    island.anchor = Anchor::Start;
    island.offset_dip = 0.;
    island.width = Width::Rigid;
    island.min_dip = 252.;
    island.preferred_dip = 252.;
    let mut acceptance = Acceptance::default();
    let start = Instant::now();
    let mut request_at = start;
    let mut pending = false;
    let mut current = None;
    let mut frames = 0;
    let mut hits = [false; 3];
    let thickness = ((36. * scale).round() as i32).min(identity.thickness_px - 4);
    let contrast = super::preferences::system_contrast();
    while start.elapsed() < duration {
        window.inputs();
        let (next, rect, _, visible) = geometry(parent, 1).map_err(|e| e.to_string())?;
        if !visible || next != identity || !rect_equal(rect, bounds) {
            return Err("Taskbar geometry changed during the S1 desktop fixture".into());
        }
        let now_ms = start.elapsed().as_millis() as u64;
        if pending && let Ok(result) = worker.results.try_recv() {
            pending = false;
            let result = result?;
            if now_ms.saturating_sub(result.at_ms) > 1000 {
                return Err("Taskbar probe expired".into());
            }
            let layout = acceptance.update(&identity, &result, std::slice::from_ref(&island))?;
            let panel = layout.and_then(|layout| {
                let span = layout.islands.first()?.span;
                Some(Panel {
                    body: Rect {
                        x: span.start,
                        y: (identity.thickness_px - thickness) / 2,
                        w: span.len(),
                        h: thickness,
                    },
                    compact: true,
                })
            });
            if current != panel {
                current = panel;
                // SAFETY: 每次切换前隐藏自有子窗口，避免旧画面和新 HRGN 混用。
                unsafe {
                    let _ = ShowWindow(window.hwnd, SW_HIDE);
                }
                if let Some(panel) = panel {
                    let b = panel.body;
                    set_regions(window.hwnd, &[b])?;
                    frames = window.draw(
                        size,
                        &artwork.frame_with_skin(
                            &Scene {
                                size,
                                scale,
                                panels: [None, Some(panel)],
                                backdrop: false,
                                glass: false,
                                transparency,
                                playing: true,
                                hover: None,
                                focus: None,
                                phase: 1.,
                                labels,
                                contrast,
                                variant: Variant::Default,
                                replica: ReplicaOptions::default(),
                            },
                            FOLLOW_SYSTEM_ID,
                            system_light,
                        ),
                        fonts,
                    )?;
                    // SAFETY: 只提升本进程拥有的任务栏子窗口，不抢焦点。
                    unsafe {
                        SetWindowPos(
                            window.hwnd,
                            Some(HWND_TOP),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        )
                        .map_err(|e| e.to_string())?;
                        let hit = |x, y| {
                            WindowFromPoint(POINT {
                                x: bounds.left + x,
                                y: bounds.top + y,
                            }) == window.hwnd
                        };
                        let gap_x = if b.x > 1 { b.x - 1 } else { b.x + b.w };
                        hits = [
                            hit(b.x + b.w / 2, b.y + b.h / 2),
                            !hit(b.x, b.y),
                            !hit(gap_x, b.y + b.h / 2),
                        ];
                    }
                }
            }
        }
        if pending && request_at.elapsed() > Duration::from_secs(1) {
            return Err("Taskbar probe timed out".into());
        }
        if !pending && Instant::now() >= request_at {
            worker
                .requests
                .try_send(probe::Request {
                    identity: identity.clone(),
                    at_ms: now_ms,
                    rect: bounds,
                })
                .map_err(|e| e.to_string())?;
            pending = true;
            request_at = Instant::now() + Duration::from_millis(250);
        }
        wait(Some(Duration::from_millis(50)));
    }
    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "case_id": "visual-taskbar", "frames": frames, "dpi": identity.dpi,
            "body_hit": hits[0], "corner_passthrough": hits[1], "gap_passthrough": hits[2],
        })
    );
    if current.is_some() && hits.into_iter().all(|pass| pass) {
        Ok(())
    } else {
        Err("S1 taskbar clipping and hit checks did not pass".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_keeps_bounds_and_escape_restores_drag_origin() {
        let mut preview = Preview::new();
        preview.reduced_motion = false;
        let size = (800, 480);
        let panels = preview.panels(size, 1.);
        let body = panels[0].body;
        assert_eq!(
            Preview::hit(
                panels,
                POINT {
                    x: body.x,
                    y: body.y
                }
            ),
            None
        );
        assert_eq!(
            Preview::hit(
                panels,
                POINT {
                    x: body.x - 4,
                    y: body.y + body.h / 2
                }
            ),
            None
        );
        let start = POINT {
            x: body.x + 60,
            y: body.y + 60,
        };
        assert_eq!(Preview::hit(panels, start), Some(0));
        preview.hover = Some(0);
        let now = Instant::now();
        preview.animate(now);
        assert!(preview.panels(size, 1.) == panels);
        assert_eq!(preview.phase(now), 0.);
        assert_eq!(preview.phase(now + MOTION), 1.);
        preview.gesture = Some(Gesture {
            index: 0,
            origin: (0, 0),
            kind: GestureKind::Drag(start),
        });
        preview.shift(0, (45, 24), size, 1.);
        assert_ne!(preview.panels(size, 1.)[0].body, body);
        assert!(preview.cancel());
        assert!(preview.panels(size, 1.) == panels);
        assert!(!preview.cancel());
    }

    #[test]
    fn parse_export_args_accepts_default_and_variants() {
        fn owned(items: &[&str]) -> Vec<String> {
            items.iter().map(|item| (*item).to_owned()).collect()
        }
        assert_eq!(
            parse_export_args(&owned(&["out"])),
            Ok(("out", Variant::Default))
        );
        assert_eq!(
            parse_export_args(&owned(&["out", "--variant", "a"])),
            Ok(("out", Variant::CompactMinimal))
        );
        assert_eq!(
            parse_export_args(&owned(&["out", "--variant", "B"])),
            Ok(("out", Variant::CardImmersive))
        );
        assert_eq!(
            parse_export_args(&owned(&["out", "--variant=c"])),
            Ok(("out", Variant::ProgressRing))
        );
        assert_eq!(
            parse_export_args(&owned(&["out", "--variant", "r"])),
            Ok(("out", Variant::Replica))
        );
        assert_eq!(
            parse_export_args(&owned(&["out", "--variant=R"])),
            Ok(("out", Variant::Replica))
        );
        assert_eq!(
            parse_export_args(&owned(&["out", "--variant", "replica"])),
            Ok(("out", Variant::Replica))
        );
        assert!(parse_export_args(&owned(&[])).is_err());
        assert!(parse_export_args(&owned(&["--variant", "a"])).is_err());
        assert!(parse_export_args(&owned(&["out", "--variant", "d"])).is_err());
        assert!(parse_export_args(&owned(&["out", "--unknown"])).is_err());
    }
}
