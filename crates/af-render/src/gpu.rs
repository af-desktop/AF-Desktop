use std::{cell::RefCell, collections::VecDeque, ops::Range};

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::{Color, Command, Effect, EffectSource, FontSystem, Frame, Layer, Rect, text::Text};

mod custom;
mod damage;
mod effects;
mod glyphs;
mod paints;
pub use custom::ShaderEffect;
pub use glyphs::{GlyphSprite, ShapedGlyph, ShapedLine, shape_line, shape_wrapped_lines};
pub use paints::GradientRamp;
const WORK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// 属于创建它的 Renderer 和 wgpu 设备的图像。
#[derive(Clone)]
pub struct Image(wgpu::BindGroup);

struct CachedSvg {
    size: [u32; 2],
    tint: Option<Color>,
    source: Vec<u8>,
    image: Image,
}

#[derive(Clone)]
struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    image: Image,
}

/// 上一帧的物理像素区域和实际几何、文字批次。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub damage_px: [u32; 4],
    pub full_redraw: bool,
    pub paint_batches: usize,
}

const SCRATCH_SHRINK_IDLE_FRAMES: u32 = 20;
const GLYPH_IDLE_RELEASE_FRAMES: u32 = 120;
const SVG_CACHE_MAX_ENTRIES: usize = 32;
const SVG_CACHE_TRACK_MAX_ENTRIES: usize = 16;
const SVG_CACHE_IDLE_ENTRIES: usize = 8;
const TRACK_RETAINED_VERTEX_BUFFERS: usize = 2;
const TRACK_RETAINED_VERTEX_BUFFER_MAX_BYTES: u64 = 64 * 1024;
const IDLE_RETAINED_VERTEX_BUFFER_MAX_BYTES: u64 = 16 * 1024;

/// 单个窗口或卡片表面的留存纹理与脏区历史。多个表面共享同一 `Renderer` 时各自独立持有。
#[derive(Default)]
pub struct SurfaceState {
    target: Option<Target>,
    scratch: Vec<Target>,
    scratch_peak: usize,
    scratch_idle_frames: u32,
    history: Option<damage::History>,
    stats: RenderStats,
}

impl SurfaceState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 放弃前次留存内容。调用方丢弃未提交的命令时须调用。
    pub fn invalidate(&mut self) {
        self.history = None;
    }

    /// 释放离屏留存目标与中间 `scratch` 纹理池，并重置脏区历史与高水位计数。
    pub fn release_targets(&mut self) {
        self.target = None;
        self.scratch.clear();
        self.scratch_peak = 0;
        self.scratch_idle_frames = 0;
        self.history = None;
    }

    /// 仅释放中间 `scratch` 纹理池（保留留存目标与脏区历史，不影响增量重绘）。
    pub fn release_scratch(&mut self) {
        self.scratch.clear();
        self.scratch_peak = 0;
        self.scratch_idle_frames = 0;
    }

    fn record_scratch_usage(&mut self, used: usize) {
        if let Some(target_len) = update_scratch_waterline(
            self.scratch.len(),
            used,
            &mut self.scratch_peak,
            &mut self.scratch_idle_frames,
        ) {
            self.scratch.truncate(target_len);
        }
    }

    pub fn stats(&self) -> RenderStats {
        self.stats
    }
}

fn update_scratch_waterline(
    len: usize,
    used: usize,
    peak: &mut usize,
    idle_frames: &mut u32,
) -> Option<usize> {
    if len == 0 {
        *peak = 0;
        *idle_frames = 0;
        return None;
    }
    if used >= len {
        *peak = 0;
        *idle_frames = 0;
        return None;
    }
    *peak = (*peak).max(used);
    *idle_frames = idle_frames.saturating_add(1);
    if *idle_frames >= SCRATCH_SHRINK_IDLE_FRAMES {
        let target_len = *peak;
        *peak = 0;
        *idle_frames = 0;
        Some(target_len)
    } else {
        None
    }
}

/// 渲染中间纹理以预乘 sRGB 混合，输出遵循合成器预乘 alpha 约定。
pub struct Renderer {
    paint: wgpu::RenderPipeline,
    composite: Option<wgpu::RenderPipeline>,
    effects: Option<wgpu::RenderPipeline>,
    resolve: wgpu::RenderPipeline,
    damage_buffer: wgpu::Buffer,
    damage_binding: wgpu::BindGroup,
    damage_marker: [u32; 4],
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    blank: Image,
    default_surface: SurfaceState,
    vertex_buffers: Vec<wgpu::Buffer>,
    stats: RenderStats,
    svg_cache: RefCell<VecDeque<CachedSvg>>,
    text: Option<Text>,
    glyphs: Option<glyphs::GlyphPipeline>,
    glyph_idle_frames: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 2],
    uv: [f32; 2],
    extent: [f32; 4],
    style: [f32; 4],
    params: [f32; 4],
    colors: [[f32; 4]; 3],
    shape: [f32; 4],
}

enum Draw<'a> {
    Shape(&'a Image, Range<u32>),
    Text(usize),
    GlyphSprites(Range<u32>),
}

type Scissor = [u32; 4];

struct Encoding<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    fonts: &'a mut FontSystem,
    scratch_pool: &'a mut Vec<Target>,
    encoder: wgpu::CommandEncoder,
    scale: f32,
    time: std::time::Duration,
    size: [u32; 2],
    scratch: usize,
    scratch_high_water: usize,
    region: Scissor,
    vertex_slot: usize,
    batches: usize,
}

impl Renderer {
    /// 创建可重用资源。支持 RGBA/BGRA 8 位普通或 sRGB 目标。
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
    ) -> Result<Self, String> {
        use wgpu::TextureFormat::*;
        if !matches!(
            format,
            Rgba8Unorm | Rgba8UnormSrgb | Bgra8Unorm | Bgra8UnormSrgb
        ) {
            return Err("af-render requires an 8-bit RGBA or BGRA target".into());
        }
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("af-render canvas"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gpu/canvas.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("af-render image"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    count: None,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    count: None,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("af-render canvas"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let damage_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("af-render damage marker"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let resolve_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("af-render resolve"),
            bind_group_layouts: &[Some(&layout), Some(&damage_layout)],
            immediate_size: 0,
        });
        let damage_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("af-render redraw region"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let damage_binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("af-render damage marker"),
            layout: &damage_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: damage_buffer.as_entire_binding(),
            }],
        });
        let pipeline = |target,
                        vertex_entry,
                        fragment_entry,
                        vertices: &[Option<wgpu::VertexBufferLayout<'_>>],
                        blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment_entry),
                layout: Some(if vertex_entry == "vertex" {
                    &pipeline_layout
                } else {
                    &resolve_layout
                }),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex_entry),
                    compilation_options: Default::default(),
                    buffers: vertices,
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let paint = pipeline(
            WORK_FORMAT,
            "vertex",
            "paint",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4],
            })],
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        let resolve = pipeline(
            format,
            "fullscreen",
            if format.is_srgb() {
                "resolve_srgb"
            } else {
                "resolve_unorm"
            },
            &[],
            None,
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            min_filter: wgpu::FilterMode::Linear,
            mag_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let texture = upload(device, queue, [1, 1], &[255; 4]);
        let blank = bind(
            device,
            &layout,
            &sampler,
            &texture.create_view(&Default::default()),
        );
        Ok(Self {
            paint,
            composite: None,
            effects: None,
            resolve,
            damage_buffer,
            damage_binding,
            damage_marker: [0; 4],
            format,
            layout,
            sampler,
            blank,
            default_surface: SurfaceState::new(),
            vertex_buffers: Vec::new(),
            stats: RenderStats::default(),
            svg_cache: RefCell::new(VecDeque::new()),
            text: None,
            glyphs: None,
            glyph_idle_frames: 0,
        })
    }

    pub fn stats(&self) -> RenderStats {
        self.stats
    }

    /// 放弃默认表面的前次留存内容。调用方丢弃未提交的命令时须调用。
    pub fn invalidate(&mut self) {
        self.default_surface.invalidate();
    }

    /// 释放默认表面的离屏留存目标与中间 `scratch` 纹理池。
    pub fn release_targets(&mut self) {
        self.default_surface.release_targets();
    }

    /// 释放按需创建的字形精灵管线与纹理图集。
    pub fn release_glyph_pipeline(&mut self) {
        self.glyphs = None;
        self.glyph_idle_frames = 0;
    }

    /// 若字形精灵管线处于空闲且已创建模糊图集，释放其模糊图集与 scratch 显存。
    pub fn release_glyph_blur_if_idle(&mut self) {
        if let Some(glyphs) = self.glyphs.as_mut() {
            glyphs.release_blur();
        }
    }

    /// 切歌时主动裁剪文字 Swash/图集缓存、SVG 缓存、顶点缓冲与超预算的字形精灵图集。
    /// 注意：切歌期复用 `self.text` 与 `glyphon::TextAtlas`（仅在深度空闲 `trim_idle_caches` 整块释放），
    /// 避免高频重建 `TextAtlas`/`TextRenderer` 触发 DX12 堆碎片化与内存反升。
    pub fn trim_track_caches(&mut self) {
        if let Some(text) = self.text.as_mut() {
            text.trim_on_track_change();
        }
        if let Some(glyphs) = self.glyphs.as_mut() {
            glyphs.trim_if_over_budget();
        }
        trim_lru_deque(
            &mut self.svg_cache.borrow_mut(),
            SVG_CACHE_TRACK_MAX_ENTRIES,
        );
        trim_vertex_buffers_with_limit(
            &mut self.vertex_buffers,
            TRACK_RETAINED_VERTEX_BUFFERS,
            TRACK_RETAINED_VERTEX_BUFFER_MAX_BYTES,
            wgpu::Buffer::size,
        );
    }

    /// 在静态或隐藏空闲期收缩 SVG 缓存、顶点缓冲槽与文字整形缓存。
    pub fn trim_idle_caches(&mut self) {
        trim_lru_deque(&mut self.svg_cache.borrow_mut(), SVG_CACHE_IDLE_ENTRIES);
        trim_vertex_buffers_with_limit(
            &mut self.vertex_buffers,
            1,
            IDLE_RETAINED_VERTEX_BUFFER_MAX_BYTES,
            wgpu::Buffer::size,
        );
        // `self.text` 在下次绘制文字时按需重建；深度空闲时释放可回收膨胀后的 glyphon 图集显存与内存。
        self.text = None;
    }

    /// 上传非预乘的 RGBA8/sRGB 数据。预乘 alpha 后才允许 GPU 插值。
    pub fn image(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: [u32; 2],
        rgba: &[u8],
    ) -> Result<Image, String> {
        let bytes = image_len(device, size)?;
        if bytes != rgba.len() {
            return Err("invalid RGBA8 data length".into());
        }
        let associated: Vec<u8> = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| {
                let a = u16::from(p[3]);
                [
                    ((u16::from(p[0]) * a + 127) / 255) as u8,
                    ((u16::from(p[1]) * a + 127) / 255) as u8,
                    ((u16::from(p[2]) * a + 127) / 255) as u8,
                    p[3],
                ]
            })
            .collect();
        let texture = upload(device, queue, size, &associated);
        Ok(bind(
            device,
            &self.layout,
            &self.sampler,
            &texture.create_view(&Default::default()),
        ))
    }

    /// 将自包含 SVG 栅格化到指定的物理像素尺寸，等比居中。
    pub fn svg(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: [u32; 2],
        svg: &[u8],
    ) -> Result<Image, String> {
        self.svg_with_tint(device, queue, size, svg, None)
    }

    /// 将单色 SVG 栅格化到指定物理像素尺寸，并按 `color` 动态染色（带 LRU 缓存）。
    pub fn svg_tinted(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: [u32; 2],
        svg: &[u8],
        color: Color,
    ) -> Result<Image, String> {
        self.svg_with_tint(device, queue, size, svg, Some(color))
    }

    fn svg_with_tint(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: [u32; 2],
        svg: &[u8],
        tint: Option<Color>,
    ) -> Result<Image, String> {
        use resvg::{tiny_skia, usvg};
        let bytes = image_len(device, size)?;
        let mut cache = self.svg_cache.borrow_mut();
        if let Some(index) = cache
            .iter()
            .position(|entry| entry.source == svg && entry.size == size && entry.tint == tint)
            && let Some(entry) = cache.remove(index)
        {
            let image = entry.image.clone();
            cache.push_back(entry);
            return Ok(image);
        }
        let options = usvg::Options {
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_string: Box::new(|_, _| None),
                ..Default::default()
            },
            ..Default::default()
        };
        let tree = usvg::Tree::from_data(svg, &options).map_err(|e| e.to_string())?;
        let mut pixmap =
            tiny_skia::Pixmap::new(size[0], size[1]).ok_or("invalid SVG target size")?;
        let scale =
            (size[0] as f32 / tree.size().width()).min(size[1] as f32 / tree.size().height());
        let transform = tiny_skia::Transform::from_row(
            scale,
            0.,
            0.,
            scale,
            (size[0] as f32 - scale * tree.size().width()) * 0.5,
            (size[1] as f32 - scale * tree.size().height()) * 0.5,
        );
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let rgba: Vec<_> = match tint {
            Some([tr, tg, tb, ta]) => pixmap
                .pixels()
                .iter()
                .flat_map(|pixel| {
                    let a = ((u16::from(pixel.alpha()) * u16::from(ta) + 127) / 255) as u8;
                    [tr, tg, tb, a]
                })
                .collect(),
            None => pixmap
                .pixels()
                .iter()
                .flat_map(|pixel| {
                    let p = pixel.demultiply();
                    [p.red(), p.green(), p.blue(), p.alpha()]
                })
                .collect(),
        };
        let image = self.image(device, queue, size, &rgba)?;
        if bytes.saturating_add(svg.len()) <= 2 * 1024 * 1024 {
            if cache.len() == SVG_CACHE_MAX_ENTRIES {
                cache.pop_front();
            }
            cache.push_back(CachedSvg {
                size,
                tint,
                source: svg.to_vec(),
                image: image.clone(),
            });
        }
        Ok(image)
    }

    /// 引用已预乘 alpha 的 sRGB 颜色纹理（`Rgba8Unorm`）。
    pub fn texture_image(
        &self,
        device: &wgpu::Device,
        texture: &wgpu::Texture,
    ) -> Result<Image, String> {
        if texture.format() != WORK_FORMAT
            || texture.sample_count() != 1
            || texture.dimension() != wgpu::TextureDimension::D2
            || texture.depth_or_array_layers() != 1
            || !texture
                .usage()
                .contains(wgpu::TextureUsages::TEXTURE_BINDING)
        {
            return Err("expected a sampleable premultiplied RGBA8 texture".into());
        }
        Ok(bind(
            device,
            &self.layout,
            &self.sampler,
            &texture.create_view(&Default::default()),
        ))
    }

    /// 编码透明清屏和有序绘制。调用方须先提交，再复用本 Renderer 编码下一帧。
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        frame: &Frame<'_>,
        fonts: &mut FontSystem,
    ) -> Result<wgpu::CommandEncoder, String> {
        let mut surface = std::mem::take(&mut self.default_surface);
        let result = self.encode_surface(&mut surface, device, queue, target, frame, fonts);
        self.default_surface = surface;
        result
    }

    /// 使用独立 `SurfaceState` 编码绘制，允许多个窗口或卡片共享单个 `Renderer` 而不串帧或抖动纹理。
    pub fn encode_surface(
        &mut self,
        surface: &mut SurfaceState,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        frame: &Frame<'_>,
        fonts: &mut FontSystem,
    ) -> Result<wgpu::CommandEncoder, String> {
        let size = [target.width(), target.height()];
        let max_dim = device.limits().max_texture_dimension_2d;
        if size[0] == 0 || size[1] == 0 || size[0] > max_dim || size[1] > max_dim {
            return Err(format!(
                "invalid af-render target dimensions {}x{} (max {max_dim})",
                size[0], size[1]
            ));
        }
        if target.format() != self.format
            || target.sample_count() != 1
            || target.depth_or_array_layers() != 1
            || target.dimension() != wgpu::TextureDimension::D2
            || !target
                .usage()
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            || frame.dpi == 0
        {
            return Err("incompatible af-render frame target or DPI".into());
        }
        let working = match surface.target.as_ref() {
            Some(old) if [old.texture.width(), old.texture.height()] == size => old.clone(),
            _ => {
                let target = self.make_target(device, size);
                surface.target = Some(target.clone());
                surface.scratch.clear();
                surface.scratch_peak = 0;
                surface.scratch_idle_frames = 0;
                surface.invalidate();
                target
            }
        };
        let scale = frame.dpi as f32 / 96.;
        let history = damage::History::new(frame, scale);
        let [width, height] = size;
        let entire = [0, 0, width, height];
        let plan = damage::regions(frame, size, surface.history, history);
        let (updated, region, full_redraw) = match plan {
            damage::DamagePlan::Full => (entire, entire, true),
            damage::DamagePlan::Empty => ([0; 4], [0; 4], false),
            damage::DamagePlan::Partial { write, read } => (write, read, false),
        };
        let mut job = Encoding {
            device,
            queue,
            fonts,
            scratch_pool: &mut surface.scratch,
            encoder: device.create_command_encoder(&Default::default()),
            scale,
            time: frame.time,
            size,
            scratch: 0,
            scratch_high_water: 0,
            region,
            vertex_slot: 0,
            batches: 0,
        };
        let mut used_glyphs = false;
        match plan {
            damage::DamagePlan::Empty => {}
            damage::DamagePlan::Partial { .. } => {
                if let Some(text) = self.text.as_mut() {
                    text.begin(queue, size);
                }
                if let Some(glyphs) = &mut self.glyphs {
                    glyphs.begin(queue, size);
                }
                // 重建扩大的邻域，避免背景滤镜从上帧最终合成纹理读到旧前景。
                let replay = self.scratch(&mut job);
                self.encode_content(&mut job, &replay, frame, region, &mut used_glyphs)?;
                let [x, y, width, height] = updated;
                let origin = wgpu::Origin3d { x, y, z: 0 };
                job.encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        origin,
                        ..replay.texture.as_image_copy()
                    },
                    wgpu::TexelCopyTextureInfo {
                        origin,
                        ..working.texture.as_image_copy()
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
                if let Some(text) = self.text.as_mut() {
                    text.end();
                }
                if update_glyph_idle_counter(
                    self.glyphs.is_some(),
                    used_glyphs,
                    &mut self.glyph_idle_frames,
                ) {
                    self.glyphs = None;
                }
            }
            damage::DamagePlan::Full => {
                if let Some(text) = self.text.as_mut() {
                    text.begin(queue, size);
                }
                if let Some(glyphs) = &mut self.glyphs {
                    glyphs.begin(queue, size);
                }
                self.encode_content(&mut job, &working, frame, region, &mut used_glyphs)?;
                if let Some(text) = self.text.as_mut() {
                    text.end();
                }
                if update_glyph_idle_counter(
                    self.glyphs.is_some(),
                    used_glyphs,
                    &mut self.glyph_idle_frames,
                ) {
                    self.glyphs = None;
                }
            }
        }
        let marker = if frame.show_damage { updated } else { [0; 4] };
        if marker != self.damage_marker {
            queue.write_buffer(&self.damage_buffer, 0, bytemuck::cast_slice(&marker));
            self.damage_marker = marker;
        }
        {
            let view = target.create_view(&Default::default());
            let mut pass = pass(&mut job.encoder, &view, CLEAR);
            pass.set_pipeline(&self.resolve);
            pass.set_bind_group(0, &working.image.0, &[]);
            pass.set_bind_group(1, &self.damage_binding, &[]);
            pass.draw(0..3, 0..1);
        }
        let stats = RenderStats {
            damage_px: updated,
            full_redraw,
            paint_batches: job.batches,
        };
        let scratch_used = job.scratch_high_water;
        let encoder = job.encoder;
        surface.record_scratch_usage(scratch_used);
        surface.history = Some(history);
        surface.stats = stats;
        self.stats = stats;
        Ok(encoder)
    }

    fn make_target(&self, device: &wgpu::Device, size: [u32; 2]) -> Target {
        let texture = texture(
            device,
            size,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
        );
        let view = texture.create_view(&Default::default());
        let image = bind(device, &self.layout, &self.sampler, &view);
        Target {
            texture,
            view,
            image,
        }
    }

    fn scratch(&self, job: &mut Encoding<'_>) -> Target {
        if job.scratch == job.scratch_pool.len() {
            job.scratch_pool
                .push(self.make_target(job.device, job.size));
        } else if [
            job.scratch_pool[job.scratch].texture.width(),
            job.scratch_pool[job.scratch].texture.height(),
        ] != job.size
        {
            job.scratch_pool[job.scratch] = self.make_target(job.device, job.size);
        }
        let target = job.scratch_pool[job.scratch].clone();
        job.scratch += 1;
        job.scratch_high_water = job.scratch_high_water.max(job.scratch);
        target
    }

    fn encode_content(
        &mut self,
        job: &mut Encoding<'_>,
        output: &Target,
        frame: &Frame<'_>,
        region: Scissor,
        used_glyphs: &mut bool,
    ) -> Result<(), String> {
        drop(pass(&mut job.encoder, &output.view, CLEAR));
        let mut first = 0;
        for (i, (clip, cmd)) in frame.commands.iter().enumerate() {
            if let Command::Layer(layer, content, mask, effect) = cmd {
                self.encode_flat(job, output, &frame.commands[first..i], region, used_glyphs)?;
                first = i + 1;
                let Some(full_layer_bounds) = scissor(Some(layer.bounds), job.scale, job.size)
                    .and_then(|b| intersect(b, scissor(*clip, job.scale, job.size)?))
                else {
                    continue;
                };
                let Some(bounds) = intersect(full_layer_bounds, region) else {
                    continue;
                };
                let reach = damage::effect_reach(effect.as_deref(), job.scale);
                let source_region = if effect_samples_layer(effect.as_deref()) {
                    match reach {
                        Some(reach) if reach > 0 => {
                            intersect(damage::expand(bounds, reach, job.size), full_layer_bounds)
                                .unwrap_or(bounds)
                        }
                        None => full_layer_bounds,
                        Some(_) => bounds,
                    }
                } else {
                    bounds
                };
                let base = job.scratch;
                let source = self.scratch(job);
                self.encode_content(job, &source, content, source_region, used_glyphs)?;
                let mask = if let Some(mask) = mask {
                    let target = self.scratch(job);
                    self.encode_content(job, &target, mask, bounds, used_glyphs)?;
                    Some(target)
                } else {
                    None
                };
                let lower = self.scratch(job);
                job.encoder.copy_texture_to_texture(
                    output.texture.as_image_copy(),
                    lower.texture.as_image_copy(),
                    output.texture.size(),
                );
                let previous_region = job.region;
                job.region = if let Some(reach) = reach {
                    let sample_area = damage::expand(bounds, reach, job.size);
                    intersect(sample_area, previous_region).unwrap_or(bounds)
                } else {
                    bounds
                };
                let (source, backdrop) =
                    self.apply_effect(job, source, &lower, *layer, effect.as_deref())?;
                job.region = previous_region;
                self.composite(
                    job,
                    output,
                    &source,
                    &lower,
                    [mask.as_ref(), backdrop.as_ref()],
                    (*layer, bounds),
                );
                job.scratch = base;
            }
        }
        self.encode_flat(job, output, &frame.commands[first..], region, used_glyphs)
    }

    pub(super) fn effects_pipeline(&mut self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.effects.get_or_insert_with(|| {
            fullscreen_pipeline(
                device,
                "af-render built-in effects",
                include_str!("gpu/effects.wgsl"),
                "apply_filter",
            )
        })
    }

    fn composite(
        &mut self,
        job: &mut Encoding<'_>,
        output: &Target,
        source: &Target,
        lower: &Target,
        [mask, backdrop]: [Option<&Target>; 2],
        (layer, [x, y, w, h]): (Layer, Scissor),
    ) {
        let pipeline = self
            .composite
            .get_or_insert_with(|| {
                fullscreen_pipeline(
                    job.device,
                    "af-render composite",
                    include_str!("gpu/composite.wgsl"),
                    "composite",
                )
            })
            .clone();
        let uniforms = job
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("af-render composite parameters"),
                contents: bytemuck::cast_slice(&[
                    layer.opacity.min(1.).to_bits(),
                    layer.blend as u32,
                    u32::from(mask.is_some()),
                    u32::from(backdrop.is_some()),
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bindings = job.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("af-render composite inputs"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                texture_binding(0, &source.view),
                texture_binding(1, &lower.view),
                texture_binding(2, &mask.unwrap_or(source).view),
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: uniforms.as_entire_binding(),
                },
                texture_binding(4, &backdrop.unwrap_or(lower).view),
            ],
        });
        let mut pass = pass(&mut job.encoder, &output.view, wgpu::LoadOp::Load);
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bindings, &[]);
        pass.set_scissor_rect(x, y, w, h);
        pass.draw(0..3, 0..1);
    }

    fn encode_flat(
        &mut self,
        job: &mut Encoding<'_>,
        output: &Target,
        commands: &[(Option<Rect>, Command<'_>)],
        region: Scissor,
        used_glyphs: &mut bool,
    ) -> Result<(), String> {
        if commands.is_empty() {
            return Ok(());
        }
        let Encoding {
            device,
            queue,
            fonts,
            size,
            scale,
            ..
        } = job;
        let (size, scale) = (*size, *scale);
        let mut vertices = Vec::new();
        let mut draws: Vec<(Scissor, Draw<'_>)> = Vec::new();
        for (clip, item) in commands {
            let Some(clip) = scissor(*clip, scale, size).and_then(|clip| intersect(clip, region))
            else {
                continue;
            };
            let start =
                u32::try_from(vertices.len()).map_err(|_| "af-render vertex count overflow")?;
            let image = match item {
                &Command::Quad(rect, shape, paint) => {
                    let (mut base, image) = paints::prepare_paint(&self.blank, paint, scale);
                    paints::prepare_shape(&mut base, shape, scale);
                    base.extent = [
                        rect.w * scale,
                        rect.h * scale,
                        size[0] as f32,
                        size[1] as f32,
                    ];
                    for [u, v] in [[0., 0.], [0., 1.], [1., 1.], [0., 0.], [1., 1.], [1., 0.]] {
                        vertices.push(Vertex {
                            position: ndc(
                                [(rect.x + rect.w * u) * scale, (rect.y + rect.h * v) * scale],
                                size,
                            ),
                            uv: [u, v],
                            ..base
                        });
                    }
                    image
                }
                Command::Mesh(mesh, [x, y], paint) => {
                    let (mut base, image) = paints::prepare_paint(&self.blank, *paint, scale);
                    base.extent = [0.0, 0.0, size[0] as f32, size[1] as f32];
                    let bounds = mesh.1;
                    let bw = bounds.w.max(f32::EPSILON);
                    let bh = bounds.h.max(f32::EPSILON);
                    vertices.extend(mesh.0.iter().map(|[u, v]| Vertex {
                        position: ndc([(x + u) * scale, (y + v) * scale], size),
                        uv: [(u - bounds.x) / bw, (v - bounds.y) / bh],
                        ..base
                    }));
                    image
                }
                Command::OwnedMesh(mesh, [x, y], paint) => {
                    let (mut base, image) = paints::prepare_paint(&self.blank, *paint, scale);
                    base.extent = [0.0, 0.0, size[0] as f32, size[1] as f32];
                    let bounds = mesh.1;
                    let bw = bounds.w.max(f32::EPSILON);
                    let bh = bounds.h.max(f32::EPSILON);
                    vertices.extend(mesh.0.iter().map(|[u, v]| Vertex {
                        position: ndc([(x + u) * scale, (y + v) * scale], size),
                        uv: [(u - bounds.x) / bw, (v - bounds.y) / bh],
                        ..base
                    }));
                    image
                }
                &Command::Text(spec) => {
                    let text = self.text.get_or_insert_with(|| {
                        let mut t = Text::new(device, queue, WORK_FORMAT);
                        t.begin(queue, size);
                        t
                    });
                    let index = text.prepare(device, queue, fonts, spec, scale)?;
                    draws.push((clip, Draw::Text(index)));
                    continue;
                }
                Command::OwnedText(owned, spec) => {
                    let text = self.text.get_or_insert_with(|| {
                        let mut t = Text::new(device, queue, WORK_FORMAT);
                        t.begin(queue, size);
                        t
                    });
                    let resolved = crate::TextSpec {
                        text: owned.as_str(),
                        ..*spec
                    };
                    let index = text.prepare(device, queue, fonts, resolved, scale)?;
                    draws.push((clip, Draw::Text(index)));
                    continue;
                }
                &Command::GlyphSprites(sprites) => {
                    *used_glyphs = true;
                    let glyphs = self.glyphs.get_or_insert_with(|| {
                        let mut pipeline = glyphs::GlyphPipeline::new(device, queue);
                        pipeline.begin(queue, size);
                        pipeline
                    });
                    let range = glyphs.prepare(device, queue, fonts, sprites, scale);
                    if !range.is_empty() {
                        draws.push((clip, Draw::GlyphSprites(range)));
                    }
                    continue;
                }
                Command::Layer(..) => unreachable!("flat canvas commands"),
            };
            let end =
                u32::try_from(vertices.len()).map_err(|_| "af-render vertex count overflow")?;
            if start == end {
                continue;
            }
            if let Some((previous_clip, Draw::Shape(previous_image, range))) = draws.last_mut()
                && *previous_clip == clip
                && std::ptr::eq(*previous_image, image)
            {
                range.end = end;
            } else {
                draws.push((clip, Draw::Shape(image, start..end)));
            }
        }
        job.batches += draws.len();
        let buffer = if !vertices.is_empty() {
            let slot = job.vertex_slot;
            job.vertex_slot += 1;
            let bytes = bytemuck::cast_slice(&vertices);
            let required = bytes.len() as u64;
            let max_buffer_size = device.limits().max_buffer_size;
            if required > max_buffer_size {
                return Err(format!(
                    "af-render vertex buffer size {required} exceeds device limit {max_buffer_size}"
                ));
            }
            if self
                .vertex_buffers
                .get(slot)
                .is_none_or(|buffer| buffer.size() < required)
            {
                let alloc_size = required
                    .checked_next_power_of_two()
                    .map_or(max_buffer_size, |size| size.min(max_buffer_size))
                    .max(wgpu::COPY_BUFFER_ALIGNMENT);
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("af-render geometry"),
                    size: alloc_size,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                if slot == self.vertex_buffers.len() {
                    self.vertex_buffers.push(buffer);
                } else {
                    self.vertex_buffers[slot] = buffer;
                }
            }
            let buffer = &self.vertex_buffers[slot];
            queue.write_buffer(buffer, 0, bytes);
            Some(buffer)
        } else {
            None
        };
        if let Some(glyphs) = &mut self.glyphs {
            glyphs.flush_blurs(device, queue, &mut job.encoder);
        }
        {
            let mut pass = pass(&mut job.encoder, &output.view, wgpu::LoadOp::Load);
            for ([x, y, w, h], draw) in draws {
                pass.set_scissor_rect(x, y, w, h);
                match draw {
                    Draw::Shape(image, range) => {
                        let Some(buffer) = buffer else {
                            continue;
                        };
                        pass.set_pipeline(&self.paint);
                        pass.set_bind_group(0, &image.0, &[]);
                        pass.set_vertex_buffer(0, buffer.slice(..));
                        pass.draw(range, 0..1);
                    }
                    Draw::Text(index) => {
                        if let Some(text) = self.text.as_ref() {
                            text.draw(index, &mut pass)?;
                        }
                    }
                    Draw::GlyphSprites(range) => {
                        let Some(glyphs) = self.glyphs.as_ref() else {
                            continue;
                        };
                        glyphs.draw(range, &mut pass);
                    }
                }
            }
        }
        Ok(())
    }
}

fn trim_lru_deque<T>(cache: &mut VecDeque<T>, max_entries: usize) {
    if cache.len() > max_entries {
        let drain_count = cache.len() - max_entries;
        cache.drain(..drain_count);
    }
}

fn trim_vertex_buffers_with_limit<T>(
    buffers: &mut Vec<T>,
    max_retained: usize,
    max_bytes: u64,
    size_fn: impl Fn(&T) -> u64,
) {
    buffers.truncate(max_retained);
    buffers.retain(|buf| size_fn(buf) <= max_bytes);
}

fn update_glyph_idle_counter(
    has_pipeline: bool,
    used_this_frame: bool,
    idle_frames: &mut u32,
) -> bool {
    if !has_pipeline || used_this_frame {
        *idle_frames = 0;
        return false;
    }
    *idle_frames = idle_frames.saturating_add(1);
    if *idle_frames >= GLYPH_IDLE_RELEASE_FRAMES {
        *idle_frames = 0;
        true
    } else {
        false
    }
}

fn effect_samples_layer(effect: Option<&Effect>) -> bool {
    matches!(
        effect,
        Some(
            Effect::Blur {
                source: EffectSource::Layer,
                ..
            } | Effect::BlurSaturated {
                source: EffectSource::Layer,
                ..
            } | Effect::Bloom {
                source: EffectSource::Layer,
                ..
            } | Effect::Wgsl {
                source: EffectSource::Layer,
                ..
            } | Effect::WgslWithData {
                source: EffectSource::Layer,
                ..
            }
        )
    )
}

fn intersect([x, y, w, h]: Scissor, [a, b, c, d]: Scissor) -> Option<Scissor> {
    let (left, top) = (x.max(a), y.max(b));
    let (right, bottom) = ((x + w).min(a + c), (y + h).min(b + d));
    (left < right && top < bottom).then(|| [left, top, right - left, bottom - top])
}

fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    source: &str,
    fragment: &str,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(WORK_FORMAT.into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn texture_binding(binding: u32, view: &wgpu::TextureView) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    }
}

fn scissor(rect: Option<Rect>, scale: f32, [w, h]: [u32; 2]) -> Option<Scissor> {
    let Some(r) = rect else {
        return Some([0, 0, w, h]);
    };
    if !r.valid() {
        return None;
    }
    let x = (r.x * scale).round().clamp(0., w as f32) as u32;
    let y = (r.y * scale).round().clamp(0., h as f32) as u32;
    let right = ((r.x + r.w) * scale).round().clamp(0., w as f32) as u32;
    let bottom = ((r.y + r.h) * scale).round().clamp(0., h as f32) as u32;
    (x < right && y < bottom).then(|| [x, y, right - x, bottom - y])
}

fn ndc([x, y]: [f32; 2], [w, h]: [u32; 2]) -> [f32; 2] {
    [x * 2. / (w as f32) - 1., 1. - y * 2. / (h as f32)]
}

fn encode(c: f32) -> u8 {
    (c.clamp(0., 1.) * 255.).round() as u8
}

fn premultiply([r, g, b, a]: Color) -> [f32; 4] {
    let alpha = f32::from(a) / 255.;
    [
        f32::from(r) / 255. * alpha,
        f32::from(g) / 255. * alpha,
        f32::from(b) / 255. * alpha,
        alpha,
    ]
}

fn image_len(device: &wgpu::Device, [w, h]: [u32; 2]) -> Result<usize, String> {
    let limit = device.limits().max_texture_dimension_2d;
    if w == 0 || h == 0 || w > limit || h > limit {
        return Err("invalid af-render image dimensions".into());
    }
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or("RGBA8 length overflow".into())
}

fn texture(
    device: &wgpu::Device,
    [width, height]: [u32; 2],
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("af-render image"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: WORK_FORMAT,
        usage,
        view_formats: &[],
    })
}

fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    [width, height]: [u32; 2],
    data: &[u8],
) -> wgpu::Texture {
    let texture = texture(
        device,
        [width, height],
        wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
    );
    queue.write_texture(
        texture.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        texture.size(),
    );
    texture
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    view: &wgpu::TextureView,
) -> Image {
    Image(device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("af-render image"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    }))
}

const CLEAR: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);

fn pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}

#[cfg(test)]
mod wgsl_tests {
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
    fn builtin_render_wgsl_shaders_parse_and_validate() {
        validate_wgsl("canvas.wgsl", include_str!("gpu/canvas.wgsl")).unwrap();
        validate_wgsl("composite.wgsl", include_str!("gpu/composite.wgsl")).unwrap();
        validate_wgsl("effects.wgsl", include_str!("gpu/effects.wgsl")).unwrap();
        validate_wgsl("glyph.wgsl", include_str!("gpu/glyph.wgsl")).unwrap();
        validate_wgsl("glyph_blur.wgsl", include_str!("gpu/glyph_blur.wgsl")).unwrap();

        let custom_stub = "fn effect(uv: vec2f, color: vec4f) -> vec4f { return color; }";
        let custom_source = format!("{}\n{}", include_str!("gpu/custom.wgsl"), custom_stub);
        validate_wgsl("custom.wgsl+stub", &custom_source).unwrap();
    }

    #[test]
    fn broken_wgsl_fails_static_validation() {
        assert!(
            validate_wgsl(
                "broken.wgsl",
                "@fragment fn fs() -> @location(0) vec4f { return unknown_var; }"
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod surface_state_tests {
    use super::*;

    #[test]
    fn release_targets_clears_history_and_waterline_state() {
        let mut state = SurfaceState {
            target: None,
            scratch: Vec::new(),
            scratch_peak: 3,
            scratch_idle_frames: 45,
            history: Some(damage::History::new(
                &Frame::new(96, Default::default()),
                1.0,
            )),
            stats: RenderStats::default(),
        };
        state.release_targets();
        assert!(state.target.is_none());
        assert!(state.scratch.is_empty());
        assert_eq!(state.scratch_peak, 0);
        assert_eq!(state.scratch_idle_frames, 0);
        assert!(state.history.is_none());
    }

    #[test]
    fn scratch_waterline_shrinks_after_idle_threshold_and_resets_on_full_use() {
        let mut peak = 0;
        let mut idle = 0;
        let before_shrink = SCRATCH_SHRINK_IDLE_FRAMES - 1;

        // 连续 SCRATCH_SHRINK_IDLE_FRAMES - 1 帧峰值未达容量 len=4（峰值 2）时不缩容。
        for frame in 0..before_shrink {
            let used = if frame == 10 { 2 } else { 1 };
            assert_eq!(
                update_scratch_waterline(4, used, &mut peak, &mut idle),
                None
            );
        }
        assert_eq!(peak, 2);
        assert_eq!(idle, before_shrink);

        // 第 SCRATCH_SHRINK_IDLE_FRAMES 帧触发缩容至窗口内峰值 2，并重置状态。
        assert_eq!(
            update_scratch_waterline(4, 0, &mut peak, &mut idle),
            Some(2)
        );
        assert_eq!(peak, 0);
        assert_eq!(idle, 0);

        // 期间触达完整容量会清零连续空闲计数。
        for _ in 0..(SCRATCH_SHRINK_IDLE_FRAMES / 2) {
            assert_eq!(update_scratch_waterline(4, 1, &mut peak, &mut idle), None);
        }
        assert_eq!(update_scratch_waterline(4, 4, &mut peak, &mut idle), None);
        assert_eq!(idle, 0);

        // 随后连续 SCRATCH_SHRINK_IDLE_FRAMES 帧未使用任何槽位时缩容至 0。
        for _ in 0..before_shrink {
            assert_eq!(update_scratch_waterline(2, 0, &mut peak, &mut idle), None);
        }
        assert_eq!(
            update_scratch_waterline(2, 0, &mut peak, &mut idle),
            Some(0)
        );
    }

    #[test]
    fn release_scratch_preserves_damage_history_and_glyph_idle_releases_after_threshold() {
        let history = damage::History::new(&Frame::new(96, Default::default()), 1.0);
        let mut state = SurfaceState {
            target: None,
            scratch: Vec::new(),
            scratch_peak: 2,
            scratch_idle_frames: 15,
            history: Some(history),
            stats: RenderStats::default(),
        };
        state.release_scratch();
        assert!(state.scratch.is_empty());
        assert_eq!(state.scratch_peak, 0);
        assert_eq!(state.scratch_idle_frames, 0);
        assert!(state.history.is_some());

        let mut idle = 0;
        assert!(!update_glyph_idle_counter(false, false, &mut idle));
        assert_eq!(idle, 0);
        for _ in 0..(GLYPH_IDLE_RELEASE_FRAMES - 1) {
            assert!(!update_glyph_idle_counter(true, false, &mut idle));
        }
        assert!(update_glyph_idle_counter(true, false, &mut idle));
        assert_eq!(idle, 0);
        assert!(!update_glyph_idle_counter(true, false, &mut idle));
        assert!(!update_glyph_idle_counter(true, true, &mut idle));
        assert_eq!(idle, 0);
    }

    #[test]
    fn track_trim_helpers_bound_caches() {
        let mut lru: VecDeque<usize> = (0..24).collect();
        trim_lru_deque(&mut lru, SVG_CACHE_TRACK_MAX_ENTRIES);
        assert_eq!(lru.len(), SVG_CACHE_TRACK_MAX_ENTRIES);
        assert_eq!(lru.front().copied(), Some(8));
        assert_eq!(lru.back().copied(), Some(23));

        let mut bufs = vec![32 * 1024u64, 128 * 1024, 16 * 1024];
        trim_vertex_buffers_with_limit(
            &mut bufs,
            TRACK_RETAINED_VERTEX_BUFFERS,
            TRACK_RETAINED_VERTEX_BUFFER_MAX_BYTES,
            |&bytes| bytes,
        );
        assert_eq!(bufs, vec![32 * 1024]);
    }
}
