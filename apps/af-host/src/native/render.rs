mod media;
mod replica;
mod surface_backdrop;
pub(super) mod visual;

pub(super) use media::{
    BlockVisualOffsets, Draw as MediaDraw, EditEdge, EditVisualState, MediaRenderState,
    QuickLaunchRender, map_metrics_layout, map_metrics_style, map_spectrum_style, map_text_align,
};
pub(super) use surface_backdrop::cover_backdrop_scrim_and_luminance;

use crate::presentation::{Rect, View};
use af_taskbar::Layout;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use std::{
    num::NonZeroIsize,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use wgpu::util::DeviceExt;
use windows::Win32::Foundation::HWND;

use super::{
    controls::Visible,
    gpu_context::{LayeredSurface, PresentOutcome, SharedGpuContext},
};

enum TaskbarContent {
    Synthetic(wgpu::RenderPipeline),
    Media(Box<media::Draw>),
}

/// 任务栏宿主渲染器（共享进程级 `SharedGpuContext`，每任务栏窗口独立 `LayeredSurface`）。
pub(super) struct TaskbarRenderer {
    surface: LayeredSurface,
    content: TaskbarContent,
    pub frames: u64,
}

impl TaskbarRenderer {
    /// 调用方必须先释放 `TaskbarRenderer`，再销毁所属 `HWND`。
    pub(super) fn new(
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        width: u32,
        height: u32,
        media_mode: bool,
    ) -> Result<Self, String> {
        let surface = gpu.create_layered_surface(hwnd, width, height)?;
        let content = if media_mode {
            TaskbarContent::Media(Box::new(media::Draw::new()))
        } else {
            TaskbarContent::Synthetic(gpu.create_synthetic_pipeline(
                include_str!("render/synthetic.wgsl"),
                "P1 synthetic islands",
            )?)
        };
        Ok(Self {
            surface,
            content,
            frames: 0,
        })
    }

    pub(super) fn release_targets(&mut self) {
        self.surface.release_targets();
    }

    pub(super) fn release_scratch(&mut self) {
        self.surface.release_scratch();
    }

    pub(super) fn draw(
        &mut self,
        gpu: &mut SharedGpuContext,
        layout: &Layout,
        insertion_px: Option<i32>,
        views: &[View],
        hit_rects: &[Rect],
        handle_alpha: f32,
    ) -> Result<PresentOutcome, String> {
        let TaskbarContent::Synthetic(pipeline) = &self.content else {
            return Err("Synthetic draw used with the media renderer".into());
        };
        let pipeline = pipeline.clone();
        let outcome =
            gpu.present_layered_custom(&mut self.surface, hit_rects, |device, texture, [w, h]| {
                let view = texture.create_view(&Default::default());
                let mut vertices = Vec::<f32>::new();
                let mut quad = |rect: Rect, kind: u32, alpha: f32| {
                    if rect.w <= 0 || rect.h <= 0 {
                        return;
                    }
                    let kind = kind + if layout.identity.vertical { 16 } else { 0 };
                    for (u, v) in [
                        (0.0, 0.0),
                        (0.0, 1.0),
                        (1.0, 1.0),
                        (0.0, 0.0),
                        (1.0, 1.0),
                        (1.0, 0.0),
                    ] {
                        vertices.extend_from_slice(&[
                            (rect.x as f32 + u * rect.w as f32) / w as f32 * 2.0 - 1.0,
                            1.0 - (rect.y as f32 + v * rect.h as f32) / h as f32 * 2.0,
                            u,
                            v,
                            rect.w as f32,
                            rect.h as f32,
                            kind as f32,
                            alpha,
                        ]);
                    }
                };
                for island in views {
                    quad(island.body, 0, 1.0);
                    for (index, component) in island.components.iter().enumerate() {
                        quad(component.rect, component.kind, 1.0);
                        if index > 0 {
                            let r = component.rect;
                            let divider = if layout.identity.vertical {
                                Rect {
                                    x: r.x + 2,
                                    y: r.y,
                                    w: r.w - 4,
                                    h: 1,
                                }
                            } else {
                                Rect {
                                    x: r.x,
                                    y: r.y + 2,
                                    w: 1,
                                    h: r.h - 4,
                                }
                            };
                            quad(divider, 7, 0.35);
                        }
                    }
                    if let Some(handle) = island.move_handle {
                        quad(handle, 1, handle_alpha);
                    }
                    if let Some(handle) = island.resize_handle {
                        quad(handle, 2, handle_alpha);
                    }
                    if island.id == "main"
                        && let Some(position) = insertion_px
                    {
                        let body = island.body;
                        let marker = if layout.identity.vertical {
                            Rect {
                                x: body.x + 2,
                                y: position.clamp(body.y, (body.y + body.h - 2).max(body.y)),
                                w: body.w - 4,
                                h: 2,
                            }
                        } else {
                            Rect {
                                x: position.clamp(body.x, (body.x + body.w - 2).max(body.x)),
                                y: body.y + 2,
                                w: 2,
                                h: body.h - 4,
                            }
                        };
                        quad(marker, 8, 1.0);
                    }
                }
                let bytes: Vec<u8> = vertices.iter().flat_map(|v| v.to_ne_bytes()).collect();
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("P1 vector quads"),
                    contents: &bytes,
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let mut encoder = device.create_command_encoder(&Default::default());
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                    pass.set_pipeline(&pipeline);
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..(vertices.len() / 8) as u32, 0..1);
                }
                encoder
            })?;
        if outcome == PresentOutcome::Presented {
            self.frames += 1;
        }
        Ok(outcome)
    }

    #[allow(dead_code, clippy::too_many_arguments)]
    pub(super) fn draw_media(
        &mut self,
        gpu: &mut SharedGpuContext,
        main: Option<&Visible>,
        detached: &[(String, Visible)],
        state: &media::MediaRenderState<'_>,
        hit_rects: &[Rect],
        hovered_island_id: Option<&str>,
        active_edit_island: Option<&str>,
        edit_scope: super::host::TaskbarEditScope,
        fonts: &mut glyphon::FontSystem,
    ) -> Result<PresentOutcome, String> {
        self.draw_media_with_offsets(
            gpu,
            main,
            detached,
            state,
            media::BlockVisualOffsets::default(),
            hit_rects,
            hovered_island_id,
            active_edit_island,
            edit_scope,
            fonts,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_media_with_offsets(
        &mut self,
        gpu: &mut SharedGpuContext,
        main: Option<&Visible>,
        detached: &[(String, Visible)],
        state: &media::MediaRenderState<'_>,
        block_offsets: media::BlockVisualOffsets,
        hit_rects: &[Rect],
        hovered_island_id: Option<&str>,
        active_edit_island: Option<&str>,
        edit_scope: super::host::TaskbarEditScope,
        fonts: &mut glyphon::FontSystem,
    ) -> Result<PresentOutcome, String> {
        let TaskbarContent::Media(draw) = &mut self.content else {
            return Err("Media draw used with the synthetic renderer".into());
        };
        let outcome = draw.present_multi_with_offsets(
            gpu,
            &mut self.surface,
            main,
            detached,
            state,
            block_offsets,
            hit_rects,
            hovered_island_id,
            active_edit_island,
            edit_scope,
            fonts,
        )?;
        if outcome == PresentOutcome::Presented {
            self.frames += 1;
        }
        Ok(outcome)
    }
}

enum Content {
    Canvas(Box<af_render::Renderer>),
}

pub(super) enum Mode {
    Canvas,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum CanvasStatus {
    Presented,
    Retry,
    Occluded,
    Lost,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    content: Content,
    lost: Arc<AtomicBool>,
    pub adapter_name: String,
    pub frames: u64,
}

impl Renderer {
    /// 调用方必须先释放 Renderer，再销毁所属 HWND。
    pub fn new(hwnd: HWND, width: u32, height: u32, mode: Mode) -> Result<Self, String> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::DX12;
        descriptor.flags = wgpu::InstanceFlags::empty();
        descriptor.backend_options.dx12.presentation_system =
            wgpu::Dx12SwapchainKind::DxgiFromVisual;
        let instance = wgpu::Instance::new(descriptor);
        let handle = Win32WindowHandle::new(NonZeroIsize::new(hwnd.0 as isize).ok_or("null HWND")?);
        // SAFETY: Host 独占 HWND，Drop 先释放本 surface；所有调用都在窗口线程。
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
        let (device, queue) = af_render::block_on(
            adapter.request_device(&super::gpu_context::compact_device_descriptor(&adapter)),
        )
        .map_err(|e| e.to_string())?;
        let caps = surface.get_capabilities(&adapter);
        if !caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            return Err("DX12 DirectComposition premultiplied alpha unavailable".into());
        }
        let width = width.max(1);
        let height = height.max(1);
        let mut config = surface
            .get_default_config(&adapter, width, height)
            .ok_or("unsupported surface")?;
        config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
        config.desired_maximum_frame_latency = 2;
        surface.configure(&device, &config);
        let lost = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&lost);
        device.set_device_lost_callback(move |_, _| signal.store(true, Ordering::Release));
        let err_flag = Arc::clone(&lost);
        device.on_uncaptured_error(Arc::new(move |error| {
            err_flag.store(true, Ordering::Release);
            let reason = match error {
                wgpu::Error::OutOfMemory { .. } => "canvas_wgpu_out_of_memory",
                wgpu::Error::Validation { .. } => "canvas_wgpu_validation",
                wgpu::Error::Internal { .. } => "canvas_wgpu_internal",
            };
            af_diagnostics::warning("AF-HOST-013", reason);
        }));
        let content = match mode {
            Mode::Canvas => Content::Canvas(Box::new(af_render::Renderer::new(
                &device,
                &queue,
                config.format,
            )?)),
        };
        Ok(Self {
            surface,
            device,
            queue,
            config,
            content,
            lost,
            adapter_name: adapter.get_info().name,
            frames: 0,
        })
    }

    pub(super) fn canvas(&self) -> (&af_render::Renderer, &wgpu::Device, &wgpu::Queue) {
        let Content::Canvas(draw) = &self.content;
        (draw, &self.device, &self.queue)
    }

    pub(super) fn draw_canvas(
        &mut self,
        (width, height): (u32, u32),
        canvas: &af_render::Frame<'_>,
        fonts: &mut glyphon::FontSystem,
    ) -> Result<CanvasStatus, String> {
        if self.lost.load(Ordering::Acquire) {
            return Ok(CanvasStatus::Lost);
        }
        if (self.config.width, self.config.height) != (width, height) {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&self.device, &self.config);
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                return Ok(CanvasStatus::Retry);
            }
            wgpu::CurrentSurfaceTexture::Timeout => return Ok(CanvasStatus::Retry),
            wgpu::CurrentSurfaceTexture::Occluded => return Ok(CanvasStatus::Occluded),
            wgpu::CurrentSurfaceTexture::Lost => return Ok(CanvasStatus::Lost),
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("canvas surface validation failed".into());
            }
        };
        let Content::Canvas(draw) = &mut self.content;
        let encoder = draw.encode(&self.device, &self.queue, &frame.texture, canvas, fonts)?;
        self.present(encoder, frame);
        Ok(CanvasStatus::Presented)
    }

    fn present(&mut self, encoder: wgpu::CommandEncoder, frame: wgpu::SurfaceTexture) {
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        self.frames += 1;
    }
}

#[cfg(test)]
mod tests {
    fn validate_wgsl(name: &str, source: &str) -> Result<(), String> {
        let module = naga::front::wgsl::parse_str(source)
            .map_err(|e| format!("{name} parse failed:\n{}", e.emit_to_string(source)))?;
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        );
        validator
            .validate(&module)
            .map_err(|e| format!("{name} validate failed:\n{}", e.emit_to_string(source)))?;
        Ok(())
    }

    #[test]
    fn builtin_host_wgsl_shaders_parse_and_validate() {
        validate_wgsl("synthetic.wgsl", include_str!("render/synthetic.wgsl")).unwrap();
        validate_wgsl("visual.wgsl", include_str!("render/visual.wgsl")).unwrap();
    }
}
