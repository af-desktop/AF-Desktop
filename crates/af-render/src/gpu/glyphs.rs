use std::{collections::HashMap, ops::Range};

use bytemuck::{Pod, Zeroable};
use glyphon::{
    Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
    cosmic_text::{CacheKey, CacheKeyFlags, SwashContent, fontdb},
};
use wgpu::util::DeviceExt;

use crate::{Color, FontFamily};

use super::WORK_FORMAT;

const SHARP_ATLAS_SIZE: [u32; 2] = [1024, 1024];
const BLUR_ATLAS_SIZE: [u32; 2] = [1024, 512];
const BLUR_ATLAS_LAYERS: u32 = 2;
const SCRATCH_SIZE: [u32; 2] = [512, 512];
const GUTTER: u32 = 1;
const MIN_BLUR_SIGMA_DIP: f32 = 0.15;
const MAX_BLUR_SIGMA_PX: f32 = 24.0;
const GLYPH_SWASH_RESET_INTERVAL: u32 = 120;
const SHARP_SLOTS_TRACK_LIMIT: usize = 512;
const BLUR_SLOTS_TRACK_LIMIT: usize = 256;
const SHARP_SLOTS_RETAINED_CAPACITY: usize = 256;
const BLUR_SLOTS_RETAINED_CAPACITY: usize = 128;
const INSTANCES_SHRINK_THRESHOLD: usize = 2048;
const INSTANCES_RETAINED_CAPACITY: usize = 512;
const BLUR_JOB_BUFFERS_TRACK_MAX: usize = 4;
const BLUR_PENDING_RETAINED_CAPACITY: usize = 16;

/// 单个塑形后的字形，坐标为逻辑像素（DIP）。
#[derive(Clone, Copy, Debug)]
pub struct ShapedGlyph {
    pub(crate) font_id: fontdb::ID,
    pub(crate) glyph_id: u16,
    pub(crate) weight: u16,
    pub(crate) flags: CacheKeyFlags,
    /// 在源文本中的字节起始偏移（用于逐字高亮匹配）。
    pub cluster: usize,
    /// 相对行左边界的笔触 X 位置（DIP）。
    pub x: f32,
    /// 相对基线的笔触 Y 偏移（DIP）。
    pub y: f32,
}

impl ShapedGlyph {
    /// 返回字体内的 glyph 索引（用于诊断与测试核验字形重塑）。
    pub const fn glyph_id(&self) -> u16 {
        self.glyph_id
    }
}

/// 单行塑形结果（零 GPU 依赖，可缓存复用）。
#[derive(Clone, Debug, Default)]
pub struct ShapedLine {
    pub glyphs: Vec<ShapedGlyph>,
    /// 整行宽度（DIP）。
    pub width_dip: f32,
    /// 整行高度（DIP）。
    pub height_dip: f32,
    /// 基线相对行垂直中心的 Y 偏移（DIP，通常为正值，表示基线在中线下方）。
    pub baseline_offset_dip: f32,
    /// 塑形时的逻辑字号（DIP）。
    pub size_dip: f32,
}

/// 单个可变换字形精灵（支持亚像素平移、缩放、旋转、清晰/模糊切换与辉光叠层）。
#[derive(Clone, Copy, Debug)]
pub struct GlyphSprite {
    pub glyph: ShapedGlyph,
    /// 塑形字号（DIP）。
    pub size_dip: f32,
    /// 光栅化缓存最大倍率（例如 1.25），保证放大动画清晰且不反复光栅化。
    pub max_scale: f32,
    /// 高斯模糊半径 sigma（DIP）；`<= 0.15` 走清晰图集，`> 0.15` 走可复用模糊图集。
    pub blur_sigma_dip: f32,
    /// 变换锚点（逻辑像素 DIP，窗口坐标）。
    pub anchor_dip: [f32; 2],
    /// 字形笔触相对锚点的局部偏移（DIP）。
    pub pen_dip: [f32; 2],
    /// 2x2 局部到屏幕线性变换矩阵（列主序 `[ax, ay, cx, cy]`）。
    pub axes: [f32; 4],
    /// 直通 sRGB 颜色（渲染器内部转预乘 alpha）。
    pub color: Color,
    /// 水平扫字参数 `[progress, feather, world_edge_right_dip, world_band_width_dip]`。
    /// 当 `sweep[3] > 0.001` 时启用跨字符连续世界坐标羽化光带（`edge_r_dip` 为羽化带右沿，`band_dip` 为宽度）；
    /// 否则走单字形局部 `[progress, feather]`（默认 `[1.0, 0.0, 0.0, 0.0]` 为完整清晰字形）。
    pub sweep: [f32; 4],
}

/// 对单行文本做一次塑形（不换行）。
pub fn shape_line(
    fonts: &mut FontSystem,
    text: &str,
    size_dip: f32,
    weight: u16,
    family: FontFamily<'_>,
) -> ShapedLine {
    let lines = shape_internal(fonts, text, size_dip, None, weight, family);
    lines.into_iter().next().unwrap_or(ShapedLine {
        size_dip,
        height_dip: size_dip * 1.3,
        ..Default::default()
    })
}

/// 按最大逻辑宽度对文本塑形并自动换行（用于窄卡片里的长歌词）。
pub fn shape_wrapped_lines(
    fonts: &mut FontSystem,
    text: &str,
    size_dip: f32,
    max_width_dip: f32,
    weight: u16,
    family: FontFamily<'_>,
) -> Vec<ShapedLine> {
    let max_width = (max_width_dip.is_finite() && max_width_dip > 1.0).then_some(max_width_dip);
    shape_internal(fonts, text, size_dip, max_width, weight, family)
}

fn shape_internal(
    fonts: &mut FontSystem,
    text: &str,
    size_dip: f32,
    max_width_dip: Option<f32>,
    weight: u16,
    family: FontFamily<'_>,
) -> Vec<ShapedLine> {
    if text.is_empty() || !size_dip.is_finite() || size_dip <= 0.0 {
        return Vec::new();
    }
    let line_height = size_dip * 1.3;
    let mut buffer = Buffer::new(fonts, Metrics::new(size_dip, line_height));
    buffer.set_wrap(if max_width_dip.is_some() {
        Wrap::WordOrGlyph
    } else {
        Wrap::None
    });
    buffer.set_size(max_width_dip, None);
    let fam = match family {
        FontFamily::SansSerif => Family::SansSerif,
        FontFamily::Monospace => Family::Monospace,
        FontFamily::Named(name) => Family::Name(name),
    };
    crate::ensure_fonts_for_text(fonts, family, text);
    crate::ensure_fonts_for_weight(fonts, weight, text);
    let resolved_weight = crate::resolve_shaping_weight(fonts, family, text, weight);
    let attrs = Attrs::new().family(fam).weight(Weight(resolved_weight));
    buffer.set_text(text, &attrs, Shaping::Advanced, None);
    buffer.shape_until_scroll(fonts, false);
    if crate::supplement_missing_glyphs(fonts, &buffer) {
        for line in &mut buffer.lines {
            line.reset_shaping();
        }
        buffer.shape_until_scroll(fonts, false);
        crate::record_uncovered_glyphs(&buffer);
    }
    crate::note_shape_run_and_maybe_trim(fonts);

    let mut result = Vec::new();
    for run in buffer.layout_runs() {
        let baseline_offset_dip = (run.line_y - run.line_top) - run.line_height * 0.5;
        let glyphs = run
            .glyphs
            .iter()
            .map(|g| ShapedGlyph {
                font_id: g.font_id,
                glyph_id: g.glyph_id,
                weight: g.font_weight.0,
                flags: g.cache_key_flags,
                cluster: g.start,
                x: g.x + g.font_size * g.x_offset,
                y: g.y - g.font_size * g.y_offset,
            })
            .collect();
        result.push(ShapedLine {
            glyphs,
            width_dip: run.line_w,
            height_dip: run.line_height,
            baseline_offset_dip,
            size_dip,
        });
    }
    result
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    font_id: fontdb::ID,
    glyph_id: u16,
    weight: u16,
    flags: CacheKeyFlags,
    /// 光栅化字号（1/4 物理像素量化，防止浮点抖动爆图集）。
    quarter_px: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BlurKey {
    glyph: GlyphKey,
    /// 模糊半径（0.5 源像素量化，提升缓存命中率）。
    sigma_half_px: u16,
}

#[derive(Clone, Copy)]
struct SharpSlot {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    left: i32,
    top: i32,
}

#[derive(Clone, Copy)]
struct BlurSlot {
    page: u32,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    padding: u32,
    step: u32,
}

struct ShelfRow {
    y: u32,
    height: u32,
    x: u32,
}

#[derive(Default)]
struct ShelfPacker {
    size: [u32; 2],
    rows: Vec<ShelfRow>,
    bottom: u32,
}

impl ShelfPacker {
    fn new(size: [u32; 2]) -> Self {
        Self {
            size,
            rows: Vec::new(),
            bottom: 0,
        }
    }

    fn clear(&mut self) {
        self.rows.clear();
        self.bottom = 0;
    }

    fn alloc(&mut self, w: u32, h: u32) -> Option<[u32; 2]> {
        let padded_w = w.checked_add(GUTTER)?;
        let padded_h = h.checked_add(GUTTER)?;
        if padded_w > self.size[0] || padded_h > self.size[1] {
            return None;
        }
        // 寻找高度匹配的已有行（允许至多 25% 浪费）。
        for row in &mut self.rows {
            if row.height >= padded_h
                && row.height <= padded_h + (padded_h / 4).max(4)
                && row.x + padded_w <= self.size[0]
            {
                let pos = [row.x, row.y];
                row.x += padded_w;
                return Some(pos);
            }
        }
        if self.bottom + padded_h <= self.size[1] {
            let y = self.bottom;
            self.bottom += padded_h;
            self.rows.push(ShelfRow {
                y,
                height: padded_h,
                x: padded_w,
            });
            return Some([0, y]);
        }
        None
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SpriteInstance {
    rect: [f32; 4],
    axes: [f32; 4],
    anchor_blur: [f32; 4],
    color: [f32; 4],
    uv: [f32; 4],
    sweep: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurJob {
    source: [f32; 4],
    scratch: [f32; 4],
    destination: [f32; 4],
    values: [f32; 4],
}

struct PendingBlur {
    page: u32,
    job: BlurJob,
}

enum BlurEnsure {
    Ready(BlurSlot),
    AtlasFull,
    Unavailable,
}

struct GlyphBlurResources {
    pipeline: wgpu::RenderPipeline,
    layer_views: Vec<wgpu::TextureView>,
    array_view: wgpu::TextureView,
    scratch_view: wgpu::TextureView,
    packers: Vec<ShelfPacker>,
    slots: HashMap<BlurKey, BlurSlot>,
    taps_buffer: wgpu::Buffer,
    taps_data: Vec<[f32; 2]>,
    kernel_ranges: HashMap<u16, [u32; 2]>,
    h_bind: wgpu::BindGroup,
    v_bind: wgpu::BindGroup,
    job_buffers: Vec<wgpu::Buffer>,
    job_slot: usize,
    pending: Vec<PendingBlur>,
    scratch_packer: ShelfPacker,
}

impl GlyphBlurResources {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sharp_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> Self {
        let blur_atlas_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("af-render blurred glyph atlas"),
            size: wgpu::Extent3d {
                width: BLUR_ATLAS_SIZE[0],
                height: BLUR_ATLAS_SIZE[1],
                depth_or_array_layers: BLUR_ATLAS_LAYERS,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let array_view = blur_atlas_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let layer_views = (0..BLUR_ATLAS_LAYERS)
            .map(|layer| {
                blur_atlas_texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let scratch_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("af-render glyph blur scratch"),
            size: wgpu::Extent3d {
                width: SCRATCH_SIZE[0],
                height: SCRATCH_SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let scratch_view = scratch_texture.create_view(&Default::default());

        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("af-render glyph blur layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("af-render glyph blur shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("glyph_blur.wgsl").into()),
        });
        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("af-render glyph blur pipeline"),
            bind_group_layouts: &[Some(&blur_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("af-render glyph blur"),
            layout: Some(&blur_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blur_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<BlurJob>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4,
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &blur_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let blur_h_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("af-render glyph blur h uniform"),
            contents: bytemuck::cast_slice(&[
                SCRATCH_SIZE[0] as f32,
                SCRATCH_SIZE[1] as f32,
                0.0f32,
                0.0,
            ]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let blur_v_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("af-render glyph blur v uniform"),
            contents: bytemuck::cast_slice(&[
                BLUR_ATLAS_SIZE[0] as f32,
                BLUR_ATLAS_SIZE[1] as f32,
                1.0f32,
                0.0,
            ]),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        // 预分配 4096 个 tap 槽位（足够覆盖几十档 sigma 核）。
        let taps_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("af-render glyph blur taps"),
            size: (4096 * std::mem::size_of::<[f32; 2]>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let init_tap = [[0.0f32, 1.0f32]];
        queue.write_buffer(&taps_buffer, 0, bytemuck::cast_slice(&init_tap));

        let h_bind = make_blur_bind(
            device,
            &blur_layout,
            &blur_h_uniform,
            sharp_view,
            sampler,
            &taps_buffer,
        );
        let v_bind = make_blur_bind(
            device,
            &blur_layout,
            &blur_v_uniform,
            &scratch_view,
            sampler,
            &taps_buffer,
        );

        Self {
            pipeline,
            layer_views,
            array_view,
            scratch_view,
            packers: (0..BLUR_ATLAS_LAYERS)
                .map(|_| ShelfPacker::new(BLUR_ATLAS_SIZE))
                .collect(),
            slots: HashMap::new(),
            taps_buffer,
            taps_data: Vec::new(),
            kernel_ranges: HashMap::new(),
            h_bind,
            v_bind,
            job_buffers: Vec::new(),
            job_slot: 0,
            pending: Vec::new(),
            scratch_packer: ShelfPacker::new(SCRATCH_SIZE),
        }
    }

    fn clear_cache(&mut self) {
        for packer in &mut self.packers {
            packer.clear();
        }
        self.slots.clear();
    }

    fn alloc_slot(&mut self, w: u32, h: u32) -> Option<(u32, [u32; 2])> {
        for (page, packer) in self.packers.iter_mut().enumerate() {
            if let Some(pos) = packer.alloc(w, h) {
                return Some((page as u32, pos));
            }
        }
        None
    }

    fn ensure_kernel(&mut self, queue: &wgpu::Queue, sigma_half_px: u16) -> Option<[u32; 2]> {
        if let Some(&range) = self.kernel_ranges.get(&sigma_half_px) {
            return Some(range);
        }
        let sigma = f32::from(sigma_half_px) * 0.5;
        let radius = (sigma * 3.0).ceil().min(48.0) as usize;
        let mut weights = Vec::with_capacity(radius + 1);
        let inv = 1.0 / (2.0 * sigma * sigma);
        let mut sum = 1.0f32;
        weights.push(1.0f32);
        for i in 1..=radius {
            let w = (-(i as f32 * i as f32) * inv).exp();
            weights.push(w);
            sum += 2.0 * w;
        }
        for w in &mut weights {
            *w /= sum;
        }

        // 双线性合并相邻 tap，采样数减半。
        let mut taps = Vec::with_capacity(radius / 2 + 2);
        taps.push([0.0f32, weights[0]]);
        let mut i = 1;
        while i <= radius {
            if i < radius {
                let w1 = weights[i];
                let w2 = weights[i + 1];
                let w = w1 + w2;
                let offset = if w > 0.0 {
                    (i as f32 * w1 + (i + 1) as f32 * w2) / w
                } else {
                    i as f32
                };
                taps.push([offset, w]);
                i += 2;
            } else {
                taps.push([i as f32, weights[i]]);
                i += 1;
            }
        }

        let first = self.taps_data.len();
        if first + taps.len() > 4096 {
            return None;
        }
        let count = taps.len();
        self.taps_data.extend_from_slice(&taps);
        let byte_offset = (first * std::mem::size_of::<[f32; 2]>()) as u64;
        queue.write_buffer(&self.taps_buffer, byte_offset, bytemuck::cast_slice(&taps));
        let range = [first as u32, count as u32];
        self.kernel_ranges.insert(sigma_half_px, range);
        Some(range)
    }

    fn ensure_blur(&mut self, queue: &wgpu::Queue, key: BlurKey, sharp: SharpSlot) -> BlurEnsure {
        if let Some(&slot) = self.slots.get(&key) {
            return BlurEnsure::Ready(slot);
        }
        let sigma = f32::from(key.sigma_half_px) * 0.5;
        let step: u32 = if sigma >= 6.0 { 2 } else { 1 };
        let pad = (sigma * 3.0).ceil() as u32;
        let dst_w = (sharp.width + 2 * pad).div_ceil(step).max(1);
        let dst_h = (sharp.height + 2 * pad).div_ceil(step).max(1);

        let Some([first_tap, tap_count]) = self.ensure_kernel(queue, key.sigma_half_px) else {
            return BlurEnsure::Unavailable;
        };
        let Some(scratch_pos) = self.scratch_packer.alloc(dst_w, sharp.height) else {
            return BlurEnsure::Unavailable;
        };
        let Some((page, dst_pos)) = self.alloc_slot(dst_w, dst_h) else {
            return BlurEnsure::AtlasFull;
        };

        let job = BlurJob {
            source: [
                sharp.x as f32,
                sharp.y as f32,
                sharp.width as f32,
                sharp.height as f32,
            ],
            scratch: [
                scratch_pos[0] as f32,
                scratch_pos[1] as f32,
                dst_w as f32,
                sharp.height as f32,
            ],
            destination: [
                dst_pos[0] as f32,
                dst_pos[1] as f32,
                dst_w as f32,
                dst_h as f32,
            ],
            values: [tap_count as f32, pad as f32, step as f32, first_tap as f32],
        };
        self.pending.push(PendingBlur { page, job });
        let slot = BlurSlot {
            page,
            x: dst_pos[0],
            y: dst_pos[1],
            width: dst_w,
            height: dst_h,
            padding: pad,
            step,
        };
        self.slots.insert(key, slot);
        BlurEnsure::Ready(slot)
    }

    fn flush_blurs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        if self.pending.is_empty() {
            return;
        }
        self.pending.sort_by_key(|p| p.page);
        let max_buffer_size = device.limits().max_buffer_size;
        let job_bytes = std::mem::size_of::<BlurJob>();
        let max_jobs = usize::try_from(max_buffer_size / job_bytes as u64).unwrap_or(usize::MAX);
        if max_jobs == 0 {
            self.pending.clear();
            self.scratch_packer.clear();
            return;
        }
        if self.pending.len() > max_jobs {
            self.pending.truncate(max_jobs);
        }
        let jobs: Vec<BlurJob> = self.pending.iter().map(|p| p.job).collect();
        let bytes = bytemuck::cast_slice(&jobs);
        let required = bytes.len() as u64;
        let min_alloc = ((256 * job_bytes) as u64).min(max_buffer_size);
        let slot = self.job_slot;
        self.job_slot += 1;
        if self
            .job_buffers
            .get(slot)
            .is_none_or(|buffer| buffer.size() < required)
        {
            let alloc_size = bounded_buffer_capacity(jobs.len(), job_bytes, max_buffer_size)
                .map_or(required, |(_, size)| size)
                .max(min_alloc)
                .min(max_buffer_size);
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("af-render glyph blur jobs"),
                size: alloc_size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            if slot == self.job_buffers.len() {
                self.job_buffers.push(buffer);
            } else {
                self.job_buffers[slot] = buffer;
            }
        }
        let job_buffer = &self.job_buffers[slot];
        queue.write_buffer(job_buffer, 0, bytes);

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("af-render glyph blur horizontal"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scratch_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.h_bind, &[]);
            pass.set_vertex_buffer(0, job_buffer.slice(..));
            pass.draw(0..6, 0..jobs.len() as u32);
        }

        let mut i = 0;
        while i < self.pending.len() {
            let page = self.pending[i].page;
            let start = i as u32;
            while i < self.pending.len() && self.pending[i].page == page {
                i += 1;
            }
            let end = i as u32;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("af-render glyph blur vertical"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.layer_views[page as usize],
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.v_bind, &[]);
            pass.set_vertex_buffer(0, job_buffer.slice(..));
            pass.draw(0..6, start..end);
        }

        self.pending.clear();
        self.scratch_packer.clear();
    }
}

pub(super) struct GlyphPipeline {
    sprite_pipeline: wgpu::RenderPipeline,
    sprite_layout: wgpu::BindGroupLayout,
    sprite_bind: wgpu::BindGroup,
    dummy_sprite_bind: wgpu::BindGroup,
    #[allow(dead_code)]
    dummy_blur_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    screen_uniform: wgpu::Buffer,
    sharp_texture: wgpu::Texture,
    sharp_view: wgpu::TextureView,
    sharp_packer: ShelfPacker,
    sharp_slots: HashMap<GlyphKey, SharpSlot>,
    swash: SwashCache,

    /// 模糊图集与管线按需懒建，无模糊字形精灵时仅绑定 1x1x1 占位纹理。
    blur: Option<GlyphBlurResources>,

    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    instances: Vec<SpriteInstance>,
    frame_count: u32,
    pending_sharp_reset: bool,
    pending_blur_reset: bool,
}

impl GlyphPipeline {
    pub fn new(device: &wgpu::Device, _queue: &wgpu::Queue) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("af-render glyph sampler"),
            min_filter: wgpu::FilterMode::Linear,
            mag_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let sharp_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("af-render sharp glyph atlas"),
            size: wgpu::Extent3d {
                width: SHARP_ATLAS_SIZE[0],
                height: SHARP_ATLAS_SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let sharp_view = sharp_texture.create_view(&Default::default());

        let dummy_blur_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("af-render dummy glyph blur atlas"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy_blur_view = dummy_blur_texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });

        let screen_uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("af-render glyph screen"),
            contents: bytemuck::cast_slice(&[1.0f32, 1.0, 1.0, 0.0]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let sprite_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("af-render glyph sprite layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        let dummy_sprite_bind = make_sprite_bind(
            device,
            &sprite_layout,
            &screen_uniform,
            &sharp_view,
            &sampler,
            &dummy_blur_view,
        );
        let sprite_bind = dummy_sprite_bind.clone();

        let sprite_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("af-render glyph sprite shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("glyph.wgsl").into()),
        });
        let sprite_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("af-render glyph sprite pipeline"),
                bind_group_layouts: &[Some(&sprite_layout)],
                immediate_size: 0,
            });
        let sprite_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("af-render glyph sprite"),
            layout: Some(&sprite_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &sprite_shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<SpriteInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4,
                        1 => Float32x4,
                        2 => Float32x4,
                        3 => Float32x4,
                        4 => Float32x4,
                        5 => Float32x4
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &sprite_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: WORK_FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        let instance_capacity = 256;
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("af-render glyph instances"),
            size: (instance_capacity * std::mem::size_of::<SpriteInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            sprite_pipeline,
            sprite_layout,
            sprite_bind,
            dummy_sprite_bind,
            dummy_blur_view,
            sampler,
            screen_uniform,
            sharp_texture,
            sharp_view,
            sharp_packer: ShelfPacker::new(SHARP_ATLAS_SIZE),
            sharp_slots: HashMap::new(),
            swash: SwashCache::new(),
            blur: None,
            instance_buffer,
            instance_capacity,
            instances: Vec::new(),
            frame_count: 0,
            pending_sharp_reset: false,
            pending_blur_reset: false,
        }
    }

    /// 释放按需模糊图集与 scratch 显存，并将精灵绑定组切回占位模糊纹理。
    pub fn release_blur(&mut self) {
        if self.blur.take().is_some() {
            self.sprite_bind = self.dummy_sprite_bind.clone();
            self.pending_blur_reset = false;
        }
    }

    fn ensure_blur_resources(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> &mut GlyphBlurResources {
        if self.blur.is_none() {
            let res = GlyphBlurResources::new(device, queue, &self.sharp_view, &self.sampler);
            self.sprite_bind = make_sprite_bind(
                device,
                &self.sprite_layout,
                &self.screen_uniform,
                &self.sharp_view,
                &self.sampler,
                &res.array_view,
            );
            self.blur = Some(res);
        }
        self.blur.as_mut().expect("blur initialized above")
    }

    pub fn begin(&mut self, queue: &wgpu::Queue, size: [u32; 2]) {
        if advance_swash_reset_counter(&mut self.frame_count) {
            self.swash = SwashCache::new();
        }
        self.instances.clear();
        if let Some(blur) = self.blur.as_mut() {
            blur.pending.clear();
            blur.scratch_packer.clear();
            blur.job_slot = 0;
        }
        if self.pending_sharp_reset {
            self.sharp_packer.clear();
            self.sharp_slots.clear();
            self.sharp_slots.shrink_to(SHARP_SLOTS_RETAINED_CAPACITY);
            if let Some(blur) = self.blur.as_mut() {
                blur.clear_cache();
                blur.slots.shrink_to(BLUR_SLOTS_RETAINED_CAPACITY);
            }
            self.pending_sharp_reset = false;
            self.pending_blur_reset = false;
        } else if self.pending_blur_reset {
            if let Some(blur) = self.blur.as_mut() {
                blur.clear_cache();
                blur.slots.shrink_to(BLUR_SLOTS_RETAINED_CAPACITY);
            }
            self.pending_blur_reset = false;
        }
        let screen = [size[0] as f32, size[1] as f32, 1.0, 0.0];
        queue.write_buffer(&self.screen_uniform, 0, bytemuck::cast_slice(&screen));
    }

    /// 准备一批字形精灵，返回其在共享实例缓冲中的范围。
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        fonts: &mut FontSystem,
        sprites: &[GlyphSprite],
        scale: f32,
    ) -> Range<u32> {
        let start = u32::try_from(self.instances.len()).unwrap_or(u32::MAX);
        if sprites.is_empty() {
            return start..start;
        }
        let has_prior_batches = start > 0 || self.blur.as_ref().is_some_and(|b| b.job_slot > 0);
        // 第一遍：确保清晰字形都在图集里；若满且同帧无前置批次则清空重填，否则延后至下帧重置。
        if !self.ensure_sharp(queue, fonts, sprites, scale) {
            if !has_prior_batches {
                self.sharp_packer.clear();
                self.sharp_slots.clear();
                if let Some(blur) = self.blur.as_mut() {
                    blur.clear_cache();
                    blur.pending.clear();
                    blur.scratch_packer.clear();
                }
                let _ = self.ensure_sharp(queue, fonts, sprites, scale);
            } else {
                self.pending_sharp_reset = true;
            }
        }

        let sharp_w = SHARP_ATLAS_SIZE[0] as f32;
        let sharp_h = SHARP_ATLAS_SIZE[1] as f32;
        let blur_w = BLUR_ATLAS_SIZE[0] as f32;
        let blur_h = BLUR_ATLAS_SIZE[1] as f32;

        for attempt in 0..2 {
            let mut retry = false;
            for sprite in sprites {
                if sprite.color[3] == 0
                    || !sprite.size_dip.is_finite()
                    || sprite.size_dip <= 0.0
                    || !sprite.max_scale.is_finite()
                    || sprite.max_scale <= 0.0
                {
                    continue;
                }
                let key = glyph_key(sprite, scale);
                let Some(&slot) = self.sharp_slots.get(&key) else {
                    continue;
                };
                if slot.width == 0 || slot.height == 0 {
                    continue;
                }
                let raster_px = (key.quarter_px as f32) * 0.25;
                let unit = (sprite.size_dip * scale) / raster_px.max(1.0);
                let anchor = [sprite.anchor_dip[0] * scale, sprite.anchor_dip[1] * scale];
                let pen = [sprite.pen_dip[0] * scale, sprite.pen_dip[1] * scale];
                let color = [
                    f32::from(sprite.color[0]) / 255.0,
                    f32::from(sprite.color[1]) / 255.0,
                    f32::from(sprite.color[2]) / 255.0,
                    f32::from(sprite.color[3]) / 255.0,
                ];
                let sweep = sanitize_sweep(sprite.sweep, scale);

                if sprite.blur_sigma_dip.is_finite() && sprite.blur_sigma_dip > MIN_BLUR_SIGMA_DIP {
                    let sigma_px = (sprite.blur_sigma_dip * scale / unit.max(0.01))
                        .clamp(0.5, MAX_BLUR_SIGMA_PX);
                    let sigma_half_px = (sigma_px * 2.0).round().clamp(1.0, 48.0) as u16;
                    let blur_key = BlurKey {
                        glyph: key,
                        sigma_half_px,
                    };
                    let blur_res = self.ensure_blur_resources(device, queue);
                    match blur_res.ensure_blur(queue, blur_key, slot) {
                        BlurEnsure::Ready(bs) => {
                            let pad = bs.padding as f32;
                            let step = bs.step as f32;
                            let rect = [
                                pen[0] + (slot.left as f32 - pad) * unit,
                                pen[1] - (slot.top as f32 + pad) * unit,
                                (bs.width as f32 * step) * unit,
                                (bs.height as f32 * step) * unit,
                            ];
                            let uv = [
                                bs.x as f32 / blur_w,
                                bs.y as f32 / blur_h,
                                (bs.x + bs.width) as f32 / blur_w,
                                (bs.y + bs.height) as f32 / blur_h,
                            ];
                            self.instances.push(SpriteInstance {
                                rect,
                                axes: sprite.axes,
                                anchor_blur: [anchor[0], anchor[1], 1.0, bs.page as f32],
                                color,
                                uv,
                                sweep,
                            });
                            continue;
                        }
                        BlurEnsure::AtlasFull => {
                            if !has_prior_batches && attempt == 0 {
                                self.instances.truncate(start as usize);
                                if let Some(blur) = self.blur.as_mut() {
                                    blur.pending.clear();
                                    blur.scratch_packer.clear();
                                    blur.clear_cache();
                                }
                                retry = true;
                                break;
                            }
                            self.pending_blur_reset = true;
                        }
                        BlurEnsure::Unavailable => {}
                    }
                }

                let (rect, axes, anchor_xy) = compute_sharp_sprite_geometry(
                    anchor,
                    pen,
                    slot.left,
                    slot.top,
                    slot.width,
                    slot.height,
                    unit,
                    sprite.axes,
                );
                let uv = [
                    slot.x as f32 / sharp_w,
                    slot.y as f32 / sharp_h,
                    (slot.x + slot.width) as f32 / sharp_w,
                    (slot.y + slot.height) as f32 / sharp_h,
                ];
                self.instances.push(SpriteInstance {
                    rect,
                    axes,
                    anchor_blur: [anchor_xy[0], anchor_xy[1], 0.0, 0.0],
                    color,
                    uv,
                    sweep,
                });
            }
            if !retry {
                break;
            }
        }

        let end = u32::try_from(self.instances.len()).unwrap_or(u32::MAX);
        if end > start {
            self.sync_instance_buffer(device, queue);
        }
        let end = u32::try_from(self.instances.len()).unwrap_or(u32::MAX);
        let start = start.min(end);
        start..end
    }

    /// 切歌时主动重置 Swash 缓存，裁剪超预算的字形图集槽位与临时缓冲。
    pub fn trim_if_over_budget(&mut self) {
        self.swash = SwashCache::new();
        self.frame_count = 0;
        if should_reset_sharp_slots(self.sharp_slots.len()) {
            self.pending_sharp_reset = true;
        }
        if self
            .blur
            .as_ref()
            .is_some_and(|b| should_reset_blur_slots(b.slots.len()))
        {
            self.pending_blur_reset = true;
        }
        trim_instances_capacity(&mut self.instances);
        if let Some(blur) = self.blur.as_mut() {
            blur.job_buffers.truncate(BLUR_JOB_BUFFERS_TRACK_MAX);
            blur.pending.shrink_to(BLUR_PENDING_RETAINED_CAPACITY);
        }
    }

    /// 在主绘制 Pass 之前执行本帧新增的模糊字形计算（若未触发模糊或全命中缓存则是零开销空操作）。
    pub fn flush_blurs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        if let Some(blur) = self.blur.as_mut() {
            blur.flush_blurs(device, queue, encoder);
        }
    }

    pub fn draw(&self, range: Range<u32>, pass: &mut wgpu::RenderPass<'_>) {
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&self.sprite_pipeline);
        pass.set_bind_group(0, &self.sprite_bind, &[]);
        pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
        pass.draw(0..6, range);
    }

    fn sync_instance_buffer(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let item_bytes = std::mem::size_of::<SpriteInstance>();
        if self.instances.len() > self.instance_capacity {
            let max_buffer_size = device.limits().max_buffer_size;
            let Some((capacity, byte_size)) =
                bounded_buffer_capacity(self.instances.len(), item_bytes, max_buffer_size)
            else {
                self.instances.clear();
                return;
            };
            if self.instances.len() > capacity {
                self.instances.truncate(capacity);
            }
            if capacity > self.instance_capacity {
                self.instance_capacity = capacity;
                self.instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("af-render glyph instances"),
                    size: byte_size,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
        }
        if !self.instances.is_empty() {
            queue.write_buffer(
                &self.instance_buffer,
                0,
                bytemuck::cast_slice(&self.instances),
            );
        }
    }

    fn ensure_sharp(
        &mut self,
        queue: &wgpu::Queue,
        fonts: &mut FontSystem,
        sprites: &[GlyphSprite],
        scale: f32,
    ) -> bool {
        for sprite in sprites {
            if !sprite.size_dip.is_finite()
                || sprite.size_dip <= 0.0
                || !sprite.max_scale.is_finite()
                || sprite.max_scale <= 0.0
            {
                continue;
            }
            let key = glyph_key(sprite, scale);
            if self.sharp_slots.contains_key(&key) {
                continue;
            }
            let (width, height, left, top, pixels) = rasterize_mask(&mut self.swash, fonts, &key);
            if width == 0 || height == 0 {
                self.sharp_slots.insert(
                    key,
                    SharpSlot {
                        x: 0,
                        y: 0,
                        width: 0,
                        height: 0,
                        left: 0,
                        top: 0,
                    },
                );
                continue;
            }
            let Some([x, y]) = self.sharp_packer.alloc(width, height) else {
                return false;
            };
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.sharp_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                &pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width),
                    rows_per_image: Some(height),
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            self.sharp_slots.insert(
                key,
                SharpSlot {
                    x,
                    y,
                    width,
                    height,
                    left,
                    top,
                },
            );
        }
        true
    }
}

fn advance_swash_reset_counter(frame_count: &mut u32) -> bool {
    *frame_count = frame_count.wrapping_add(1);
    if *frame_count >= GLYPH_SWASH_RESET_INTERVAL {
        *frame_count = 0;
        true
    } else {
        false
    }
}

fn should_reset_sharp_slots(slot_count: usize) -> bool {
    slot_count > SHARP_SLOTS_TRACK_LIMIT
}

fn should_reset_blur_slots(slot_count: usize) -> bool {
    slot_count > BLUR_SLOTS_TRACK_LIMIT
}

fn trim_instances_capacity<T>(instances: &mut Vec<T>) {
    if instances.capacity() > INSTANCES_SHRINK_THRESHOLD
        && instances.len() <= INSTANCES_RETAINED_CAPACITY
    {
        instances.shrink_to(INSTANCES_RETAINED_CAPACITY);
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_sharp_sprite_geometry(
    anchor: [f32; 2],
    pen: [f32; 2],
    slot_left: i32,
    slot_top: i32,
    slot_w: u32,
    slot_h: u32,
    unit: f32,
    axes: [f32; 4],
) -> ([f32; 4], [f32; 4], [f32; 2]) {
    let axis_aligned = axes[1].abs() < 1e-4 && axes[2].abs() < 1e-4;
    if axis_aligned
        && (axes[0] - 1.0).abs() < 1e-3
        && (axes[3] - 1.0).abs() < 1e-3
        && (unit - 1.0).abs() < 1e-3
    {
        let screen_x = anchor[0] + (pen[0] + slot_left as f32 * unit) * axes[0];
        let screen_y = anchor[1] + (pen[1] - slot_top as f32 * unit) * axes[3];
        (
            [0.0, 0.0, slot_w as f32, slot_h as f32],
            [1.0, 0.0, 0.0, 1.0],
            [screen_x.round(), screen_y.round()],
        )
    } else {
        (
            [
                pen[0] + slot_left as f32 * unit,
                pen[1] - slot_top as f32 * unit,
                slot_w as f32 * unit,
                slot_h as f32 * unit,
            ],
            axes,
            anchor,
        )
    }
}

fn make_sprite_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    screen_uniform: &wgpu::Buffer,
    sharp_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    blur_array_view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("af-render glyph sprite bind"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: screen_uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(sharp_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(blur_array_view),
            },
        ],
    })
}

fn bounded_buffer_capacity(
    required_items: usize,
    item_bytes: usize,
    max_buffer_bytes: u64,
) -> Option<(usize, u64)> {
    if required_items == 0 || item_bytes == 0 {
        return None;
    }
    let item_bytes_u64 = u64::try_from(item_bytes).ok()?;
    let max_items = usize::try_from(max_buffer_bytes / item_bytes_u64).unwrap_or(usize::MAX);
    if max_items == 0 {
        return None;
    }
    let clamped = required_items.min(max_items);
    let capacity = clamped
        .checked_next_power_of_two()
        .unwrap_or(max_items)
        .min(max_items);
    let bytes = u64::try_from(capacity).ok()?.checked_mul(item_bytes_u64)?;
    if bytes > max_buffer_bytes {
        return None;
    }
    Some((capacity, bytes))
}

fn make_blur_bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    taps: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("af-render glyph blur bind"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: taps.as_entire_binding(),
            },
        ],
    })
}

fn sanitize_sweep(sweep: [f32; 4], scale: f32) -> [f32; 4] {
    if sweep[3].is_finite() && sweep[3] > 0.001 && sweep[2].is_finite() {
        let safe_scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        return [
            1.0,
            0.0,
            sweep[2] * safe_scale,
            (sweep[3] * safe_scale).max(1.0),
        ];
    }
    let progress = if sweep[0].is_finite() {
        sweep[0].clamp(0.0, 1.0)
    } else {
        1.0
    };
    let feather = if sweep[1].is_finite() {
        sweep[1].clamp(0.0, 1.0)
    } else {
        0.0
    };
    [progress, feather, 0.0, 0.0]
}

fn glyph_key(sprite: &GlyphSprite, scale: f32) -> GlyphKey {
    let px = (sprite.size_dip * sprite.max_scale.clamp(0.5, 4.0) * scale).clamp(1.0, 256.0);
    GlyphKey {
        font_id: sprite.glyph.font_id,
        glyph_id: sprite.glyph.glyph_id,
        weight: sprite.glyph.weight,
        flags: sprite.glyph.flags,
        quarter_px: (px * 4.0).round() as u32,
    }
}

fn rasterize_mask(
    swash: &mut SwashCache,
    fonts: &mut FontSystem,
    key: &GlyphKey,
) -> (u32, u32, i32, i32, Vec<u8>) {
    let (cache_key, _, _) = CacheKey::new(
        key.font_id,
        key.glyph_id,
        key.quarter_px as f32 * 0.25,
        (0.0, 0.0),
        Weight(key.weight),
        key.flags,
    );
    let Some(image) = swash.get_image_uncached(fonts, cache_key) else {
        return (0, 0, 0, 0, Vec::new());
    };
    let w = image.placement.width;
    let h = image.placement.height;
    if w == 0 || h == 0 {
        return (0, 0, 0, 0, Vec::new());
    }
    let pixels = match image.content {
        SwashContent::Mask => image.data,
        SwashContent::SubpixelMask => image
            .data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|rgb| ((u16::from(rgb[0]) + u16::from(rgb[1]) + u16::from(rgb[2])) / 3) as u8)
            .collect(),
        SwashContent::Color => image
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|rgba| rgba[3])
            .collect(),
    };
    (w, h, image.placement.left, image.placement.top, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swash_reset_counter_and_track_budget_helpers_respect_thresholds() {
        let mut frame_count = 0;
        for _ in 0..(GLYPH_SWASH_RESET_INTERVAL - 1) {
            assert!(!advance_swash_reset_counter(&mut frame_count));
        }
        assert!(advance_swash_reset_counter(&mut frame_count));
        assert_eq!(frame_count, 0);

        assert!(!should_reset_sharp_slots(SHARP_SLOTS_TRACK_LIMIT));
        assert!(should_reset_sharp_slots(SHARP_SLOTS_TRACK_LIMIT + 1));
        assert!(!should_reset_blur_slots(BLUR_SLOTS_TRACK_LIMIT));
        assert!(should_reset_blur_slots(BLUR_SLOTS_TRACK_LIMIT + 1));

        let mut small_live: Vec<u32> = Vec::with_capacity(4096);
        small_live.extend(0..128);
        trim_instances_capacity(&mut small_live);
        assert_eq!(small_live.len(), 128);
        assert!(small_live.capacity() <= INSTANCES_SHRINK_THRESHOLD);
        assert!(small_live.capacity() >= INSTANCES_RETAINED_CAPACITY);

        let mut large_live: Vec<u32> = Vec::with_capacity(4096);
        large_live.extend(0..600);
        let prev_cap = large_live.capacity();
        trim_instances_capacity(&mut large_live);
        assert_eq!(large_live.len(), 600);
        assert_eq!(large_live.capacity(), prev_cap);
    }

    #[test]
    fn bounded_buffer_capacity_handles_growth_clamping_and_overflow() {
        let stride = std::mem::size_of::<SpriteInstance>();
        let max_items = 65_536 / stride;
        assert_eq!(
            bounded_buffer_capacity(513, stride, 1 << 24),
            Some((1024, (1024 * stride) as u64))
        );
        // 扩容后的 2 的幂超过上限时夹取到可容纳的整数倍条目数。
        assert_eq!(
            bounded_buffer_capacity(600, stride, 65_536),
            Some((max_items, (max_items * stride) as u64))
        );
        // 请求条目数直接超过设备上限时同样夹取到上限。
        assert_eq!(
            bounded_buffer_capacity(1_000, stride, 65_536),
            Some((max_items, (max_items * stride) as u64))
        );
        // 上限不足单条或参数为零返回 None。
        assert_eq!(
            bounded_buffer_capacity(1, stride, (stride - 1) as u64),
            None
        );
        assert_eq!(bounded_buffer_capacity(0, stride, 65_536), None);
        assert_eq!(bounded_buffer_capacity(1, 0, 65_536), None);
        // usize next_power_of_two / 字节乘法边界不发生溢出崩溃。
        let (cap, bytes) = bounded_buffer_capacity(usize::MAX, stride, u64::MAX)
            .expect("should clamp large item count without overflow");
        assert!(cap > 0);
        assert_eq!(bytes, (cap as u64) * (stride as u64));
        assert_eq!(
            bounded_buffer_capacity(usize::MAX, 1, u64::MAX),
            Some((usize::MAX, u64::MAX))
        );
    }

    #[test]
    fn sanitize_sweep_clamps_and_handles_non_finite_values() {
        assert_eq!(
            sanitize_sweep([1.0, 0.0, 0.0, 0.0], 1.5),
            [1.0, 0.0, 0.0, 0.0]
        );
        assert_eq!(
            sanitize_sweep([0.45, 0.36, 0.0, 0.0], 1.5),
            [0.45, 0.36, 0.0, 0.0]
        );
        assert_eq!(
            sanitize_sweep([-0.5, 2.5, 0.0, 0.0], 1.0),
            [0.0, 1.0, 0.0, 0.0]
        );
        assert_eq!(
            sanitize_sweep([f32::NAN, f32::INFINITY, 0.0, 0.0], 1.0),
            [1.0, 0.0, 0.0, 0.0]
        );
        assert_eq!(
            sanitize_sweep([0.5, 0.45, 100.0, 40.0], 1.5),
            [1.0, 0.0, 150.0, 60.0]
        );
        assert_eq!(
            sanitize_sweep([0.5, 0.45, f32::NAN, 40.0], 1.5),
            [0.5, 0.45, 0.0, 0.0]
        );
    }

    #[test]
    fn compute_sharp_sprite_geometry_snaps_steady_1_to_1_to_integer_pixels() {
        let (rect, axes, anchor_xy) = compute_sharp_sprite_geometry(
            [12.3, 45.7],
            [3.4, -2.2],
            1,
            10,
            14,
            18,
            1.0,
            [1.0, 0.0, 0.0, 1.0],
        );
        assert_eq!(rect, [0.0, 0.0, 14.0, 18.0]);
        assert_eq!(axes, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(anchor_xy, [17.0, 34.0]);
    }

    #[test]
    fn compute_sharp_sprite_geometry_keeps_subpixel_anchor_during_scaling() {
        let anchor = [12.35, 45.65];
        let pen = [4.25, -1.75];
        let slot_left = 2;
        let slot_top = 11;
        let slot_w = 16;
        let slot_h = 20;
        let unit = 1.0;

        for step in 0..=98 {
            let scale = 0.90 + step as f32 * 0.001;
            let in_axes = [scale, 0.0, 0.0, scale];
            let (rect, out_axes, anchor_xy) = compute_sharp_sprite_geometry(
                anchor, pen, slot_left, slot_top, slot_w, slot_h, unit, in_axes,
            );
            assert_eq!(
                anchor_xy, anchor,
                "unexpected rounding jump at scale={scale}"
            );
            assert_eq!(out_axes, in_axes);
            assert_eq!(
                rect,
                [
                    pen[0] + slot_left as f32 * unit,
                    pen[1] - slot_top as f32 * unit,
                    slot_w as f32 * unit,
                    slot_h as f32 * unit,
                ]
            );
        }

        // unit 偏离 1.0 时同样保持亚像素锚点，不触发 1:1 整数吸附。
        let (_, _, non_unit_anchor) = compute_sharp_sprite_geometry(
            anchor,
            pen,
            slot_left,
            slot_top,
            slot_w,
            slot_h,
            0.8,
            [1.0, 0.0, 0.0, 1.0],
        );
        assert_eq!(non_unit_anchor, anchor);
    }

    #[test]
    fn cjk_weights_shape_with_unified_non_japanese_font() {
        let mut fonts = crate::new_font_system();
        let text = "暂无媒体播放";
        let families = [
            FontFamily::Named(crate::DEFAULT_SANS_FAMILY),
            FontFamily::Named("Segoe UI Variable Text"),
            FontFamily::SansSerif,
        ];

        for family in families {
            for weight in [400u16, 500, 600, 700] {
                let line = shape_line(&mut fonts, text, 14.0, weight, family);
                assert_eq!(
                    line.glyphs.len(),
                    6,
                    "expected 6 glyphs for family={family:?}, weight={weight}"
                );
                let first_id = line.glyphs[0].font_id;
                assert!(
                    line.glyphs.iter().all(|g| g.font_id == first_id),
                    "mixed font_ids for family={family:?}, weight={weight}: {:?}",
                    line.glyphs
                        .iter()
                        .map(|g| {
                            fonts.db().face(g.font_id).map(|face| {
                                face.families
                                    .iter()
                                    .map(|(name, _)| name.as_str())
                                    .collect::<Vec<_>>()
                            })
                        })
                        .collect::<Vec<_>>()
                );
                let face = fonts
                    .db()
                    .face(first_id)
                    .expect("shaped font_id should exist in fontdb");
                let family_names: Vec<String> = face
                    .families
                    .iter()
                    .map(|(name, _)| name.to_ascii_lowercase())
                    .collect();
                assert!(
                    !family_names
                        .iter()
                        .any(|name| name.contains("yu gothic") || name.contains("meiryo")),
                    "unexpected Japanese fallback for family={family:?}, weight={weight}: {family_names:?}"
                );
            }
        }
    }
}
