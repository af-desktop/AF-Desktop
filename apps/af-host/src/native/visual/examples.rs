//! 使用公开绘图接口的独立示例入口。
mod backdrop_effects;
mod basic;
mod blend_modes;
mod bloom;
mod gradients;
mod live_shader_editing;
mod paths;
mod post_effects;
mod shader_preview;
mod showcase;

use std::{
    io::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use af_render::{EffectSource, Frame, Label, Rect, Renderer, ShaderEffect, offscreen};
use windows::Win32::UI::{
    HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, WindowsAndMessaging::*,
};

use super::{Input, Window, WindowKind, offscreen_device, wait};

const SIZE: (u32, u32) = (720, 480);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Example {
    Basic,
    BlendModes,
    BackdropEffects,
    Bloom,
    Showcase,
    Paths,
    Gradients,
    PostEffects,
    LiveShaderEditing,
}

enum Assets {
    None,
    Showcase(showcase::Assets),
    Paths(paths::Assets),
    Gradients(gradients::Assets),
}

type Canvas<'a> = (&'a Renderer, &'a wgpu::Device, &'a wgpu::Queue);

#[derive(Clone)]
struct Controls {
    glass: [Rect; 2],
    selected: usize,
    pointer: Option<[f32; 2]>,
    enabled: bool,
    threshold: f32,
    intensity: f32,
    shader: Option<ShaderEffect>,
    shader_source: EffectSource,
    shader_status: String,
    partial: bool,
    showcase: Option<Rect>,
}

const SHOWCASE_SHAPE: Rect = Rect::new(535., 91., 104., 104.);

impl Default for Controls {
    fn default() -> Self {
        Self {
            glass: [
                Rect::new(132., 116., 254., 184.),
                Rect::new(322., 185., 244., 186.),
            ],
            selected: 1,
            pointer: None,
            enabled: true,
            threshold: 0.38,
            intensity: 1.8,
            shader: None,
            shader_source: EffectSource::Backdrop,
            shader_status: String::new(),
            partial: false,
            showcase: Some(SHOWCASE_SHAPE),
        }
    }
}

impl Controls {
    fn move_selected(&mut self, example: Example, dx: f32, dy: f32) {
        let r = if example == Example::Showcase {
            let Some(rect) = &mut self.showcase else {
                return;
            };
            rect
        } else {
            &mut self.glass[self.selected]
        };
        r.x = (r.x + dx).clamp(8., SIZE.0 as f32 - r.w - 8.);
        r.y = (r.y + dy).clamp(75., SIZE.1 as f32 - r.h - 40.);
    }

    fn tracked(&self, example: Example) -> [Option<Rect>; 2] {
        match example {
            Example::BackdropEffects => self.glass.map(Some),
            Example::Showcase => [self.showcase, None],
            _ => [None; 2],
        }
    }

    fn key(&mut self, example: Example, key: VIRTUAL_KEY) -> bool {
        match (example, key) {
            (
                Example::Bloom
                | Example::BackdropEffects
                | Example::Gradients
                | Example::PostEffects
                | Example::LiveShaderEditing,
                VK_SPACE,
            ) => self.enabled = !self.enabled,
            (Example::PostEffects | Example::LiveShaderEditing, VK_TAB) => {
                self.shader_source = match self.shader_source {
                    EffectSource::Layer => EffectSource::Backdrop,
                    EffectSource::Backdrop => EffectSource::Layer,
                };
            }
            (Example::PostEffects | Example::LiveShaderEditing, VK_LEFT | VK_RIGHT) => {
                self.intensity =
                    (self.intensity + if key == VK_RIGHT { 0.2 } else { -0.2 }).clamp(0., 4.);
            }
            (Example::Bloom, VK_LEFT | VK_RIGHT) => {
                self.threshold =
                    (self.threshold + if key == VK_RIGHT { 0.05 } else { -0.05 }).clamp(0., 1.);
            }
            (Example::Bloom, VK_UP | VK_DOWN) => {
                self.intensity =
                    (self.intensity + if key == VK_UP { 0.2 } else { -0.2 }).clamp(0., 4.);
            }
            (Example::BackdropEffects, VK_TAB) => self.selected ^= 1,
            (Example::BackdropEffects | Example::Showcase, VK_F8) => self.partial = !self.partial,
            (Example::BackdropEffects | Example::Showcase, VK_RIGHT) => {
                self.move_selected(example, 8., 0.)
            }
            (Example::BackdropEffects | Example::Showcase, VK_LEFT) => {
                self.move_selected(example, -8., 0.)
            }
            (Example::BackdropEffects | Example::Showcase, VK_DOWN) => {
                self.move_selected(example, 0., 8.)
            }
            (Example::BackdropEffects | Example::Showcase, VK_UP) => {
                self.move_selected(example, 0., -8.)
            }
            (Example::Showcase, VK_DELETE) => self.showcase = None,
            (Example::Showcase, VK_RETURN) => self.showcase = Some(SHOWCASE_SHAPE),
            (Example::BackdropEffects, VK_PRIOR | VK_NEXT) => {
                let delta = if key == VK_PRIOR { 12. } else { -12. };
                let r = &mut self.glass[self.selected];
                r.w = (r.w + delta).clamp(90., 440.);
                r.h = (r.h + delta).clamp(75., 270.);
                self.move_selected(example, 0., 0.);
            }
            _ => return false,
        }
        true
    }
}

impl Example {
    fn name(self) -> &'static str {
        match self {
            Self::Basic => "Basic",
            Self::BlendModes => "BlendModes",
            Self::BackdropEffects => "BackdropEffects",
            Self::Bloom => "Bloom",
            Self::Showcase => "Showcase",
            Self::Paths => "Paths",
            Self::Gradients => "Gradients",
            Self::PostEffects => "PostEffects",
            Self::LiveShaderEditing => "LiveShaderEditing",
        }
    }

    fn assets(self, canvas: Canvas<'_>, dpi: u32) -> Result<Assets, String> {
        Ok(match self {
            Self::Showcase => Assets::Showcase(showcase::Assets::new(canvas, dpi)?),
            Self::Paths => Assets::Paths(paths::Assets::new()?),
            Self::Gradients => Assets::Gradients(gradients::Assets::new(canvas)?),
            _ => Assets::None,
        })
    }

    fn frame<'a>(
        self,
        dpi: u32,
        time: Duration,
        controls: &'a Controls,
        assets: &'a Assets,
    ) -> Frame<'a> {
        match (self, assets) {
            (Self::Basic, _) => basic::frame(dpi, time),
            (Self::BlendModes, _) => blend_modes::frame(dpi, time),
            (Self::BackdropEffects, _) => backdrop_effects::frame(dpi, time, controls),
            (Self::Bloom, _) => bloom::frame(dpi, time, controls),
            (Self::Showcase, Assets::Showcase(assets)) => {
                showcase::frame(dpi, time, controls.showcase, assets)
            }
            (Self::Paths, Assets::Paths(assets)) => paths::frame(dpi, time, assets),
            (Self::Gradients, Assets::Gradients(assets)) => {
                gradients::frame(dpi, time, controls.enabled, assets)
            }
            (Self::PostEffects, _) => post_effects::frame(dpi, time, controls),
            (Self::LiveShaderEditing, _) => live_shader_editing::frame(dpi, time, controls),
            _ => unreachable!("example assets match the selected scene"),
        }
    }

    fn uses_shader(self) -> bool {
        matches!(self, Self::PostEffects | Self::LiveShaderEditing)
    }

    fn supports_damage(self) -> bool {
        matches!(self, Self::Showcase | Self::BackdropEffects)
    }
}

pub(in crate::native) fn run(args: &[String]) -> Result<(), String> {
    let usage = "Usage: --visual-example <name> [--seconds 1..3600 | --export <directory>] [--shader <file>]";
    let Some((name, options)) = args.split_first() else {
        return Err(usage.into());
    };
    let example = match name.as_str() {
        "Basic" => Example::Basic,
        "BlendModes" => Example::BlendModes,
        "BackdropEffects" => Example::BackdropEffects,
        "Bloom" => Example::Bloom,
        "Showcase" => Example::Showcase,
        "Paths" => Example::Paths,
        "Gradients" => Example::Gradients,
        "PostEffects" => Example::PostEffects,
        "LiveShaderEditing" => Example::LiveShaderEditing,
        _ => return Err(usage.into()),
    };
    if !options.len().is_multiple_of(2) {
        return Err(usage.into());
    }
    let mut duration = None;
    let mut export_dir = None;
    let mut shader = None;
    for [flag, value] in options.as_chunks::<2>().0 {
        match flag.as_str() {
            "--seconds" if duration.is_none() && export_dir.is_none() => {
                let seconds = value
                    .parse()
                    .ok()
                    .filter(|n| (1..=3600).contains(n))
                    .ok_or(usage)?;
                duration = Some(Duration::from_secs(seconds));
            }
            "--export" if export_dir.is_none() && duration.is_none() => {
                export_dir = Some(Path::new(value))
            }
            "--shader" if shader.is_none() && example == Example::LiveShaderEditing => {
                shader = Some(PathBuf::from(value))
            }
            _ => return Err(usage.into()),
        }
    }
    if let Some(dir) = export_dir {
        return export(example, dir, shader.as_deref());
    }
    if shader.is_none() && example == Example::LiveShaderEditing {
        shader = Some("artifacts/visual/examples/live-shader.wgsl".into());
    }
    window(example, duration, shader)
}

fn export(example: Example, directory: &Path, shader: Option<&Path>) -> Result<(), String> {
    let (_, device, queue) = offscreen_device()?;
    let mut controls = Controls::default();
    if example.uses_shader() {
        let source = shader.map_or_else(
            || Ok(shader_preview::SOURCE.to_owned()),
            shader_preview::read,
        )?;
        controls.shader = Some(af_render::block_on(ShaderEffect::compile(
            &device, &source,
        ))?);
    }
    save_png(
        example,
        &controls,
        (&device, &queue),
        [SIZE.0, SIZE.1],
        (96, Duration::ZERO),
        &directory.join(format!("{}.png", example.name())),
    )
}

fn save_png(
    example: Example,
    controls: &Controls,
    (device, queue): (&wgpu::Device, &wgpu::Queue),
    size: [u32; 2],
    (dpi, time): (u32, Duration),
    path: &Path,
) -> Result<(), String> {
    let mut renderer = af_render::Renderer::new(device, queue, offscreen::FORMAT)?;
    let target = offscreen::try_target(device, size)?;
    let assets = example.assets((&renderer, device, queue), dpi)?;
    let frame = example.frame(dpi, time, controls, &assets);
    let draw = renderer.encode(
        device,
        queue,
        &target,
        &frame,
        &mut af_render::new_font_system(),
    )?;
    let mut pixels = offscreen::read(device, queue, &target, draw)?;
    offscreen::unpremultiply(&mut pixels);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    image::save_buffer(path, &pixels, size[0], size[1], image::ColorType::Rgba8)
        .map_err(|e| e.to_string())
}

fn window(
    example: Example,
    duration: Option<Duration>,
    shader_file: Option<PathBuf>,
) -> Result<(), String> {
    let mut fonts = std::thread::spawn(af_render::new_font_system)
        .join()
        .map_err(|_| "system font initialization failed")?;
    let mut window = Window::new(
        WindowKind::Preview,
        &format!("AF · {}", example.name()),
        SIZE,
    )?;
    // SAFETY: 窗口在当前线程创建并由 window 持有。
    unsafe {
        let _ = ShowWindow(window.hwnd, SW_SHOW);
    }
    let start = Instant::now();
    let mut dirty = true;
    let mut frames = 0;
    let mut controls = Controls::default();
    let mut assets = None;
    let mut generation = 0;
    let mut edit = 0;
    let mut reload = if example.uses_shader() {
        let device = window
            .renderer
            .as_ref()
            .ok_or_else(|| "example renderer unavailable".to_owned())?
            .canvas()
            .1
            .clone();
        Some(shader_preview::Reload::start(
            device,
            generation,
            shader_file.clone(),
        ))
    } else {
        None
    };
    let mut capture: Option<std::thread::JoinHandle<Result<(), String>>> = None;
    let mut reloads = 0;
    let mut shader_errors = 0;
    let mut retry = false;
    let mut rebuilding = false;
    'render: loop {
        let old_bounds = controls.tracked(example);
        let old_selection = controls.selected;
        let old_enabled = controls.enabled;
        let was_partial = controls.partial;
        let mut force_full = false;
        let update = reload.as_ref().and_then(shader_preview::Reload::take);
        if let Some(update) = update
            && update.device_generation == generation
            && update.edit_generation > edit
        {
            edit = update.edit_generation;
            match update.result {
                Ok(program) => {
                    controls.shader = Some(program);
                    controls.shader_status = "WGSL ✓".into();
                    reloads += 1;
                }
                Err(error) => {
                    controls.shader_status = error
                        .lines()
                        .find(|line| line.contains("error:"))
                        .or_else(|| error.lines().find(|line| !line.trim().is_empty()))
                        .unwrap_or("WGSL error")
                        .trim()
                        .to_owned();
                    shader_errors += 1;
                }
            }
            if shader_file.is_none() {
                reload = None;
            }
            dirty = true;
        }
        if capture.as_ref().is_some_and(|task| task.is_finished())
            && let Some(task) = capture.take()
        {
            report_capture(task)?;
        }
        // SAFETY: 查询本线程的窗口 DPI，坐标在本次消息批次内使用。
        let dpi = unsafe { GetDpiForWindow(window.hwnd) }.max(96);
        let dip = |p: windows::Win32::Foundation::POINT| {
            [p.x as f32 * 96. / dpi as f32, p.y as f32 * 96. / dpi as f32]
        };
        for input in window.inputs() {
            match input {
                Input::Close | Input::Key(0x1b) => break 'render,
                Input::Paint | Input::Settings => {
                    dirty = true;
                    force_full = true;
                }
                Input::Key(key)
                    if VIRTUAL_KEY(key) == VK_F12 && example.uses_shader() && capture.is_none() =>
                {
                    let Some(renderer) = window.renderer.as_ref() else {
                        return Err("example renderer unavailable".into());
                    };
                    let (_, device, queue) = renderer.canvas();
                    let (device, queue, controls) =
                        (device.clone(), queue.clone(), controls.clone());
                    let (w, h) = window.size()?;
                    let time = start.elapsed();
                    let path = PathBuf::from(format!(
                        "artifacts/visual/examples/{}-preview.png",
                        example.name()
                    ));
                    capture = Some(std::thread::spawn(move || {
                        save_png(
                            example,
                            &controls,
                            (&device, &queue),
                            [w, h],
                            (dpi, time),
                            &path,
                        )
                    }));
                }
                Input::Key(key) => dirty |= controls.key(example, VIRTUAL_KEY(key)),
                Input::Down(p) if example.supports_damage() => {
                    let [x, y] = dip(p);
                    if let Some(index) = controls.tracked(example).iter().rposition(|r| {
                        r.is_some_and(|r| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h)
                    }) {
                        controls.selected = index;
                        controls.pointer = Some([x, y]);
                        // SAFETY: 捕获由本窗口拥有，在释放、失焦和取消时结束。
                        unsafe {
                            SetCapture(window.hwnd);
                        }
                        dirty = true;
                    }
                }
                Input::Move(p) if controls.pointer.is_some() => {
                    let [x, y] = dip(p);
                    let Some([previous_x, previous_y]) = controls.pointer.replace([x, y]) else {
                        continue;
                    };
                    controls.move_selected(example, x - previous_x, y - previous_y);
                    dirty = true;
                }
                Input::Up(_) | Input::Cancel | Input::FocusLost
                    if controls.pointer.take().is_some() =>
                {
                    // SAFETY: 仅释放属于本窗口的捕获。
                    unsafe {
                        if GetCapture() == window.hwnd {
                            let _ = ReleaseCapture();
                        }
                    }
                }
                _ => {}
            }
        }
        if duration.is_some_and(|d| start.elapsed() >= d) {
            break;
        }
        // SAFETY: 仅查询本线程持有窗口的 DPI 和窗口状态。
        if dirty && !unsafe { IsIconic(window.hwnd).as_bool() } {
            let dpi = unsafe { GetDpiForWindow(window.hwnd) }.max(96);
            if assets.as_ref().is_none_or(|(current, _)| *current != dpi) {
                let renderer = window
                    .renderer
                    .as_ref()
                    .ok_or_else(|| "example renderer unavailable".to_owned())?;
                assets = Some((dpi, example.assets(renderer.canvas(), dpi)?));
            }
            let size = window.size()?;
            let renderer = window
                .renderer
                .as_mut()
                .ok_or_else(|| "example renderer unavailable".to_owned())?;
            let (_, active_assets) = assets
                .as_ref()
                .ok_or_else(|| "example assets unavailable".to_owned())?;
            let mut frame = example.frame(dpi, start.elapsed(), &controls, active_assets);
            if controls.partial {
                frame.show_damage(true);
                if was_partial && !force_full {
                    for (old, new) in old_bounds.into_iter().zip(controls.tracked(example)) {
                        if old != new
                            || old_selection != controls.selected
                            || old_enabled != controls.enabled
                        {
                            for rect in [old, new].into_iter().flatten() {
                                frame.damage(rect);
                            }
                        }
                    }
                }
            }
            let status = renderer.draw_canvas(size, &frame, &mut fonts)?;
            match status {
                crate::native::render::CanvasStatus::Presented => {
                    frames += 1;
                    if example.supports_damage() {
                        let stats = renderer.canvas().0.stats();
                        let [x, y, w, h] = stats.damage_px;
                        let mode = if stats.full_redraw { "Full" } else { "Partial" };
                        let title = windows::core::HSTRING::from(format!(
                            "AF · {} · {mode} ({x}, {y}, {w} × {h}) px · {} batches · {frames} frames",
                            example.name(),
                            stats.paint_batches,
                        ));
                        // SAFETY: 本线程拥有 HWND，标题仅在同步调用时借用。
                        unsafe {
                            let _ = SetWindowTextW(window.hwnd, &title);
                        }
                    }
                    rebuilding = false;
                    retry = false;
                    dirty = false;
                }
                crate::native::render::CanvasStatus::Retry => retry = true,
                crate::native::render::CanvasStatus::Occluded => {
                    dirty = false;
                    retry = false;
                }
                crate::native::render::CanvasStatus::Lost if !rebuilding => {
                    rebuilding = true;
                    generation += 1;
                    edit = 0;
                    drop(reload.take());
                    assets = None;
                    controls.shader = None;
                    window.rebuild_canvas()?;
                    reload = if example.uses_shader() {
                        let device = window
                            .renderer
                            .as_ref()
                            .ok_or_else(|| "example renderer unavailable".to_owned())?
                            .canvas()
                            .1
                            .clone();
                        Some(shader_preview::Reload::start(
                            device,
                            generation,
                            shader_file.clone(),
                        ))
                    } else {
                        None
                    };
                    retry = true;
                }
                crate::native::render::CanvasStatus::Lost => {
                    return Err("example device rebuild failed".into());
                }
            }
        }
        wait(
            [
                duration.map(|d| d.saturating_sub(start.elapsed())),
                (reload.is_some() || capture.is_some()).then_some(Duration::from_millis(100)),
                retry.then_some(Duration::from_millis(16)),
            ]
            .into_iter()
            .flatten()
            .min(),
        );
    }
    drop(window);
    if let Some(task) = capture {
        report_capture(task)?;
    }
    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({"case_id":example.name(), "presented_frames":frames, "shader_reloads":reloads, "shader_errors":shader_errors, "has_valid_shader":controls.shader.is_some()})
    );
    Ok(())
}

fn report_capture(task: std::thread::JoinHandle<Result<(), String>>) -> Result<(), String> {
    task.join().map_err(|_| "PNG export worker failed")?
}

fn label<'a>(frame: &mut Frame<'a>, text: &'a str, bounds: Rect, size: f32) {
    frame.text(Label {
        text,
        bounds,
        size,
        color: [231, 239, 255, 255],
        bold: true,
    });
}
