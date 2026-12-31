//! 固定轨迹与频谱输入的 Windows 实机绘制基准。
use std::{
    io::Write as _,
    time::{Duration, Instant},
};

use windows::Win32::UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*};

use super::{
    Artwork, Input, LABELS, Preview, Scene, Window, WindowKind, game::FrameTimer, p95, wait,
};

const PERIOD: Duration = Duration::from_nanos(16_666_667);
const DURATION: Duration = Duration::from_secs(12);

pub(in crate::native) fn run(case: &str) -> Result<(), String> {
    if !matches!(case, "idle" | "drag" | "spectrum") {
        return Err("Usage: --visual-profile idle|drag|spectrum".into());
    }
    let labels = &LABELS[2];
    let mut fonts = std::thread::spawn(af_render::new_font_system)
        .join()
        .map_err(|_| "system font initialization failed")?;
    let mut window = Window::new(
        WindowKind::Preview,
        &format!("AF profile · {case}"),
        (800, 480),
    )?;
    let renderer = window
        .renderer
        .as_ref()
        .ok_or_else(|| "profile renderer unavailable".to_owned())?;
    let art = Artwork::new(renderer.canvas(), true)?;
    let timer = FrameTimer::new()?;
    // SAFETY: 窗口由当前线程独占。
    unsafe {
        let _ = ShowWindow(window.hwnd, SW_SHOW);
    }
    let mut preview = Preview::new();
    let mut dirty = true;
    let start = Instant::now();
    let mut next_frame = start;
    let mut last_frame: Option<Instant> = None;
    let mut last_bounds = None;
    let mut frames = 0;
    let mut intervals = Vec::new();
    let mut submits = Vec::new();
    let mut partial = 0;
    'profile: loop {
        for event in window.inputs() {
            match event {
                Input::Close | Input::Key(0x1b) => break 'profile,
                Input::Paint | Input::Settings => {
                    last_bounds = None;
                    dirty = true;
                }
                _ => {}
            }
        }
        let now = Instant::now();
        let elapsed = now.duration_since(start);
        if elapsed >= DURATION {
            break;
        }
        // SAFETY: 查询当前程序拥有的窗口状态。
        let visible = !unsafe { IsIconic(window.hwnd).as_bool() };
        if visible && (dirty || case != "idle" && now >= next_frame) {
            let size = window.size()?;
            let dpi = unsafe { GetDpiForWindow(window.hwnd) }.max(96);
            let scale = dpi as f32 / 96.;
            let t = elapsed.as_secs_f32();
            if case == "drag" {
                preview.offsets[0] = ((180. * (t * 1.6).sin().abs() * scale).round() as i32, 0);
            }
            let panel = preview.panels(size, scale)[0];
            let b = panel.body;
            let bounds = af_render::Rect::new(
                b.x as f32 / scale - 42.,
                b.y as f32 / scale - 42.,
                b.w as f32 / scale + 84.,
                b.h as f32 / scale + 84.,
            );
            let scene = Scene {
                size,
                scale,
                panels: [Some(panel), None],
                backdrop: true,
                glass: true,
                transparency: true,
                playing: true,
                hover: None,
                focus: None,
                phase: if case == "spectrum" { t.fract() } else { 1. },
                labels,
                contrast: None,
                variant: super::Variant::Default,
                replica: Default::default(),
            };
            let mut frame = art.frame(&scene);
            if let Some(previous) = last_bounds {
                frame.damage(bounds.union(previous));
            }
            window.draw(size, &frame, &mut fonts)?;
            let stats = window
                .renderer
                .as_ref()
                .ok_or_else(|| "profile renderer unavailable".to_owned())?
                .canvas()
                .0
                .stats();
            partial += u64::from(!stats.full_redraw);
            if elapsed.as_secs() >= 1 {
                if let Some(previous) = last_frame {
                    intervals.push(now.duration_since(previous).as_micros() as u64);
                }
                submits.push(now.elapsed().as_micros() as u64);
            }
            last_frame = Some(now);
            last_bounds = Some(bounds);
            frames += 1;
            dirty = false;
            next_frame = (next_frame + PERIOD).max(now + Duration::from_millis(1));
        }
        if case == "idle" || !visible {
            wait(Some(DURATION.saturating_sub(start.elapsed())));
        } else {
            timer.wait(next_frame.saturating_duration_since(Instant::now()))?;
        }
    }
    let (width, height) = window.size()?;
    let renderer = window
        .renderer
        .as_ref()
        .ok_or_else(|| "profile renderer unavailable".to_owned())?;
    // SAFETY: 查询当前程序拥有的窗口 DPI。
    let dpi = unsafe { GetDpiForWindow(window.hwnd) };
    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "case_id": case, "adapter": renderer.adapter_name, "width_px": width, "height_px": height, "dpi": dpi,
            "frames": frames, "partial_frames": partial, "last_frame_idle_ms": last_frame.map(|at| at.elapsed().as_millis()),
            "p95_interval_us": p95(&mut intervals), "p95_submit_us": p95(&mut submits),
        })
    );
    Ok(())
}
