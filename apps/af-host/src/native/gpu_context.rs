//! 进程级共享 DX12 GPU 上下文与窗口表面抽象。
//!
//! 任务栏宿主、桌面媒体卡、悬停控制层/预览卡/气泡及 Wave 3 浮层全部共享唯一的
//! `wgpu::Instance`、`Adapter`、`Device`、`Queue`、`af_render::Renderer` 与 SVG 图标缓存；
//! 各窗口仅持有轻量的 `SharedSurface`（独立 `wgpu::Surface` 与 `af_render::SurfaceState`）。
//! 销毁顺序由调用方严格保证：先释放所有 `SharedSurface` 与缓存 `Image`（再 `DestroyWindow`），
//! 最后调用 `SharedGpuContext::destroy()`。

use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroIsize,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use af_render::{Color, FontSystem, Frame, Image, Renderer, ShaderEffect, SurfaceState};
use af_skin::{IconId, IconPackId, resolve_icon_svg};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, SIZE},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
        HBITMAP, HDC, HGDIOBJ, ReleaseDC, SelectObject,
    },
    UI::WindowsAndMessaging::{IsWindow, ULW_ALPHA, UpdateLayeredWindow},
};

const MAX_ICON_CACHE_ENTRIES: usize = 48;
const IDLE_ICON_CACHE_ENTRIES: usize = 16;
const DEEP_IDLE_ICON_CACHE_ENTRIES: usize = 8;
const MAX_COVER_CACHE_ENTRIES: usize = 2;
const IDLE_COVER_CACHE_ENTRIES: usize = 1;
const COMPACT_NON_SAMPLER_BINDINGS: u32 = 4_096;
const SUBALLOC_MIN_BYTES: u64 = 256 * 1024;
const SUBALLOC_MAX_BYTES: u64 = 2 * 1024 * 1024;
const DEVICE_RECOVERY_STEPS_MS: [u64; 5] = [500, 1_000, 2_000, 5_000, 15_000];

/// 按低内存与低功耗优先对 GPU 设备类型评分（值越小越优先）：
/// 集显优先，避免双显卡/MUX/虚拟屏环境误选独显加载 60+ MiB 独显驱动与编译器。
pub(super) const fn adapter_device_type_rank(device_type: wgpu::DeviceType) -> u8 {
    match device_type {
        wgpu::DeviceType::IntegratedGpu => 0,
        wgpu::DeviceType::DiscreteGpu => 1,
        wgpu::DeviceType::VirtualGpu => 2,
        wgpu::DeviceType::Other => 3,
        wgpu::DeviceType::Cpu => 4,
    }
}

fn select_preferred_adapter_index(device_types: &[wgpu::DeviceType]) -> Option<usize> {
    device_types
        .iter()
        .enumerate()
        .min_by_key(|&(_, device_type)| adapter_device_type_rank(*device_type))
        .map(|(index, _)| index)
}

fn select_preferred_adapter_no_surface(instance: &wgpu::Instance) -> Result<wgpu::Adapter, String> {
    let mut candidates: Vec<wgpu::Adapter> =
        af_render::block_on(instance.enumerate_adapters(wgpu::Backends::DX12));
    let device_types: Vec<wgpu::DeviceType> = candidates
        .iter()
        .map(|adapter| adapter.get_info().device_type)
        .collect();
    if let Some(best_index) = select_preferred_adapter_index(&device_types) {
        return Ok(candidates.swap_remove(best_index));
    }
    af_render::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        compatible_surface: None,
        power_preference: wgpu::PowerPreference::LowPower,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())
}

fn select_preferred_adapter(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
) -> Result<wgpu::Adapter, String> {
    let mut candidates: Vec<wgpu::Adapter> =
        af_render::block_on(instance.enumerate_adapters(wgpu::Backends::DX12))
            .into_iter()
            .filter(|adapter| adapter.is_surface_supported(surface))
            .collect();
    let device_types: Vec<wgpu::DeviceType> = candidates
        .iter()
        .map(|adapter| adapter.get_info().device_type)
        .collect();
    if let Some(best_index) = select_preferred_adapter_index(&device_types) {
        return Ok(candidates.swap_remove(best_index));
    }
    af_render::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        compatible_surface: Some(surface),
        power_preference: wgpu::PowerPreference::LowPower,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())
}

/// 共享 DX12 设备丢失后的纯退避重建状态机（500ms -> 1s -> 2s -> 5s -> 15s 封顶）。
#[derive(Clone, Debug, Default)]
pub(super) struct DeviceRecoveryBackoff {
    failures: usize,
    next_retry_at: Option<Instant>,
}

impl DeviceRecoveryBackoff {
    pub(super) const fn new() -> Self {
        Self {
            failures: 0,
            next_retry_at: None,
        }
    }

    pub(super) fn can_attempt(&self, now: Instant) -> bool {
        self.next_retry_at.is_none_or(|retry_at| now >= retry_at)
    }

    pub(super) fn record_failure(&mut self, now: Instant) -> Duration {
        let idx = self.failures.min(DEVICE_RECOVERY_STEPS_MS.len() - 1);
        let delay = Duration::from_millis(DEVICE_RECOVERY_STEPS_MS[idx]);
        self.failures = self.failures.saturating_add(1);
        self.next_retry_at = Some(now + delay);
        delay
    }

    pub(super) fn reset(&mut self) {
        self.failures = 0;
        self.next_retry_at = None;
    }
}

/// 构造紧凑型 DX12 设备描述符：限制着色器可见描述符堆槽位（默认 1,000,000 约占 61 MiB）
/// 并收紧子分配内存块上限，避免轻量 2D 宿主预占数十 MiB 空闲堆。
pub(super) fn compact_device_descriptor(
    adapter: &wgpu::Adapter,
) -> wgpu::DeviceDescriptor<'static> {
    let required_limits = wgpu::Limits {
        max_non_sampler_bindings: COMPACT_NON_SAMPLER_BINDINGS
            .min(adapter.limits().max_non_sampler_bindings),
        ..Default::default()
    };
    wgpu::DeviceDescriptor {
        required_limits,
        memory_hints: wgpu::MemoryHints::Manual {
            suballocated_device_memory_block_size: SUBALLOC_MIN_BYTES..SUBALLOC_MAX_BYTES,
        },
        ..Default::default()
    }
}

type IconCacheKey = (IconId, IconPackId, u32, Color);

#[derive(Default)]
pub(super) struct BoundedIconCache {
    entries: HashMap<IconCacheKey, Image>,
    order: VecDeque<IconCacheKey>,
}

impl BoundedIconCache {
    pub(super) fn trim_to(&mut self, max_keep: usize) {
        while self.entries.len() > max_keep {
            let Some(evicted) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&evicted);
        }
    }

    pub(super) fn get_or_insert_with(
        &mut self,
        key: IconCacheKey,
        create: impl FnOnce() -> Option<Image>,
    ) -> Option<Image> {
        if let Some(image) = self.entries.get(&key) {
            if let Some(pos) = self.order.iter().position(|k| *k == key) {
                self.order.remove(pos);
                self.order.push_back(key);
            }
            return Some(image.clone());
        }
        let image = create()?;
        if self.entries.len() >= MAX_ICON_CACHE_ENTRIES
            && let Some(evicted) = self.order.pop_front()
        {
            self.entries.remove(&evicted);
        }
        self.entries.insert(key, image.clone());
        self.order.push_back(key);
        Some(image)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PresentOutcome {
    Presented,
    RetryLater,
    Occluded,
}

const fn align_bytes_per_row(width: u32) -> u32 {
    let unpadded = width.saturating_mul(4);
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    unpadded.div_ceil(align).saturating_mul(align)
}

/// 为 `WS_EX_LAYERED` 任务栏子窗在可交互区域内写入最小命中 Alpha（`1/255`），
/// 使 `SurfaceMode::Transparent` 的透明留白仍可稳定接收悬停/点击/拖拽，同时保持区域外 100% 穿透与视觉无感。
pub(super) fn apply_hit_test_alpha_floor(
    bgra: &mut [u8],
    width: u32,
    height: u32,
    hit_rects: &[crate::presentation::Rect],
) {
    if width == 0 || height == 0 || hit_rects.is_empty() {
        return;
    }
    let w = width as usize;
    let h = height as usize;
    if bgra.len() < w.saturating_mul(h).saturating_mul(4) {
        return;
    }
    for rect in hit_rects {
        if rect.w <= 0 || rect.h <= 0 {
            continue;
        }
        let x0 = rect.x.clamp(0, width as i32) as usize;
        let x1 = rect.x.saturating_add(rect.w).clamp(0, width as i32) as usize;
        let y0 = rect.y.clamp(0, height as i32) as usize;
        let y1 = rect.y.saturating_add(rect.h).clamp(0, height as i32) as usize;
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        for y in y0..y1 {
            let row = y * w * 4;
            for x in x0..x1 {
                let alpha = &mut bgra[row + x * 4 + 3];
                if *alpha == 0 {
                    *alpha = 1;
                }
            }
        }
    }
}

/// `WS_EX_LAYERED` 子窗复用的 32-bit 自顶向下预乘 BGRA DIBSection 与内存 DC。
struct LayeredDib {
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl LayeredDib {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);
        // SAFETY: 创建与释放 GDI 内存 DC 与 32-bit DIBSection 均在窗口线程执行，失败路径完整回收句柄。
        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err("GetDC(NULL) failed for layered taskbar surface".into());
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err("CreateCompatibleDC failed for layered taskbar surface".into());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(
                Some(screen_dc),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            ) {
                Ok(bmp) if !bmp.is_invalid() && !bits_ptr.is_null() => bmp,
                _ => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err("CreateDIBSection failed for layered taskbar surface".into());
                }
            };
            let old_bitmap = SelectObject(mem_dc, bitmap.into());
            let _ = ReleaseDC(None, screen_dc);
            Ok(Self {
                mem_dc,
                bitmap,
                old_bitmap,
                bits: bits_ptr.cast::<u8>(),
                width: w,
                height: h,
            })
        }
    }

    fn pixels_mut(&mut self) -> &mut [u8] {
        let len = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4);
        // SAFETY: `bits` 由 `CreateDIBSection` 按 `width * height * 4` 分配并在 `bitmap` 销毁前始终有效。
        unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
    }
}

impl Drop for LayeredDib {
    fn drop(&mut self) {
        // SAFETY: 先还原旧位图再依次释放自建 DIBSection 与内存 DC。
        unsafe {
            if !self.mem_dc.is_invalid() {
                if !self.old_bitmap.is_invalid() {
                    let _ = SelectObject(self.mem_dc, self.old_bitmap);
                }
                let _ = DeleteObject(self.bitmap.into());
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }
}

/// 任务栏 `WS_CHILD | WS_EX_LAYERED` 专用离屏 GPU + DWM 重定向分层提交表面：
/// 保留标准 DWM 重定向位图，使 Win11 开始菜单激活重投影 `Shell_TrayWnd` 时子窗持续可见，
/// 同时复用 `af-render` 同管线预乘 BGRA8 渲染与静止 0% GPU。
pub(super) struct LayeredSurface {
    hwnd: HWND,
    width: u32,
    height: u32,
    device_generation: u64,
    surface_state: SurfaceState,
    target_texture: Option<wgpu::Texture>,
    staging_buffer: Option<wgpu::Buffer>,
    dib: Option<LayeredDib>,
}

impl LayeredSurface {
    pub(super) const fn size_px(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    pub(super) fn release_targets(&mut self) {
        self.surface_state.release_targets();
        self.target_texture = None;
        self.staging_buffer = None;
        self.dib = None;
    }

    pub(super) fn release_scratch(&mut self) {
        self.surface_state.release_scratch();
    }

    fn ensure_resources(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
    ) -> Result<(), String> {
        let needs_gpu = self
            .target_texture
            .as_ref()
            .is_none_or(|t| t.width() != self.width || t.height() != self.height)
            || self.staging_buffer.is_none();
        if needs_gpu {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("af-taskbar-layered-target"),
                size: wgpu::Extent3d {
                    width: self.width,
                    height: self.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let padded_bpr = align_bytes_per_row(self.width);
            let buffer_size = u64::from(padded_bpr).saturating_mul(u64::from(self.height));
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("af-taskbar-layered-readback"),
                size: buffer_size.max(4),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            self.target_texture = Some(texture);
            self.staging_buffer = Some(staging);
            self.surface_state.invalidate();
        }
        if self
            .dib
            .as_ref()
            .is_none_or(|d| d.width != self.width || d.height != self.height)
        {
            self.dib = Some(LayeredDib::new(self.width, self.height)?);
        }
        Ok(())
    }
}

/// 单个窗口独享的交换链与 `af-render` 表面状态。
pub(super) struct SharedSurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    surface_state: SurfaceState,
    device_generation: u64,
}

impl SharedSurface {
    pub(super) const fn size_px(&self) -> [u32; 2] {
        [self.config.width, self.config.height]
    }

    pub(super) const fn device_generation(&self) -> u64 {
        self.device_generation
    }

    #[allow(dead_code)]
    pub(super) fn invalidate(&mut self) {
        self.surface_state.invalidate();
    }

    /// 释放离屏留存目标与中间 `scratch` 纹理池。
    pub(super) fn release_targets(&mut self) {
        self.surface_state.release_targets();
    }

    /// 仅释放中间 `scratch` 纹理池（保留留存目标与脏区历史）。
    pub(super) fn release_scratch(&mut self) {
        self.surface_state.release_scratch();
    }

    fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        let (w, h) = (width.max(1), height.max(1));
        if self.config.width != w || self.config.height != h {
            self.config.width = w;
            self.config.height = h;
            self.surface.configure(device, &self.config);
            self.surface_state.invalidate();
        }
    }
}

struct SharedCoverEntry {
    size: [u32; 2],
    weak: Weak<[u8]>,
    image: Image,
}

struct SharedGpuInner {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    #[allow(dead_code)]
    adapter_name: String,
    #[allow(dead_code)]
    adapter_device_type: wgpu::DeviceType,
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    renderer: Renderer,
    icon_cache: BoundedIconCache,
    cover_cache: Vec<SharedCoverEntry>,
    siri_wave_shader: Option<ShaderEffect>,
    device_lost: Arc<AtomicBool>,
}

/// 全进程共享的惰性 DX12 上下文。
#[derive(Default)]
pub(super) struct SharedGpuContext {
    inner: Option<SharedGpuInner>,
    generation: u64,
    recovery_backoff: DeviceRecoveryBackoff,
}

impl SharedGpuContext {
    pub(super) fn new() -> Self {
        Self {
            inner: None,
            generation: 0,
            recovery_backoff: DeviceRecoveryBackoff::new(),
        }
    }

    /// 释放共享 DX12 设备与 `af_render::Renderer`；调用前必须已释放全部 `SharedSurface` 与缓存 `Image`。
    pub(super) fn destroy(&mut self) {
        self.inner = None;
    }

    /// 切歌时主动裁剪图标、过期封面、文字光栅化/整形与字形精灵图集缓存并触发非阻塞回收。
    pub(super) fn trim_track_caches(&mut self) {
        if let Some(inner) = self.inner.as_mut() {
            inner.icon_cache.trim_to(IDLE_ICON_CACHE_ENTRIES);
            inner
                .cover_cache
                .retain(|entry| entry.weak.strong_count() > 0);
            inner.renderer.trim_track_caches();
            let _ = inner.device.poll(wgpu::PollType::Poll);
        }
    }

    /// 在系统挂起或持续空闲时收缩共享缓存并触发非阻塞回收。
    pub(super) fn trim_idle(&mut self, release_glyphs: bool) {
        let Some(inner) = self.inner.as_mut() else {
            return;
        };
        inner.icon_cache.trim_to(IDLE_ICON_CACHE_ENTRIES);
        inner
            .cover_cache
            .retain(|entry| entry.weak.strong_count() > 0);
        if inner.cover_cache.len() > IDLE_COVER_CACHE_ENTRIES {
            let drop_count = inner.cover_cache.len() - IDLE_COVER_CACHE_ENTRIES;
            inner.cover_cache.drain(0..drop_count);
        }
        inner.renderer.trim_idle_caches();
        if release_glyphs {
            inner.renderer.release_glyph_pipeline();
        }
        let _ = inner.device.poll(wgpu::PollType::Poll);
    }

    /// 深度空闲期进一步收缩共享图标/封面缓存并按需释放字形模糊图集。
    #[allow(dead_code)]
    pub(super) fn trim_deep_idle(&mut self, release_glyphs: bool) {
        self.trim_idle(release_glyphs);
        let Some(inner) = self.inner.as_mut() else {
            return;
        };
        inner.icon_cache.trim_to(DEEP_IDLE_ICON_CACHE_ENTRIES);
        inner
            .cover_cache
            .retain(|entry| entry.weak.strong_count() > 0);
        if release_glyphs {
            inner.renderer.release_glyph_blur_if_idle();
        }
        let _ = inner.device.poll(wgpu::PollType::Poll);
    }

    /// 非阻塞推进 DX12 命令完成与延迟资源回收。
    #[allow(dead_code)]
    pub(super) fn poll_nonblocking(&self) {
        if let Some(inner) = self.inner.as_ref() {
            let _ = inner.device.poll(wgpu::PollType::Poll);
        }
    }

    pub(super) fn is_device_lost(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| inner.device_lost.load(Ordering::Acquire))
    }

    #[allow(dead_code)]
    pub(super) fn can_attempt_recovery(&self, now: Instant) -> bool {
        self.recovery_backoff.can_attempt(now)
    }

    #[allow(dead_code)]
    pub(super) fn record_device_lost(&mut self, now: Instant) -> Duration {
        self.recovery_backoff.record_failure(now)
    }

    #[allow(dead_code)]
    pub(super) fn reset_recovery_backoff(&mut self) {
        self.recovery_backoff.reset();
    }

    pub(super) const fn generation(&self) -> u64 {
        self.generation
    }

    #[allow(dead_code)]
    pub(super) fn adapter_name(&self) -> Option<&str> {
        self.inner.as_ref().map(|inner| inner.adapter_name.as_str())
    }

    /// 返回选中 DX12 适配器的脱敏摘要（名称与设备类型）供诊断读取。
    #[allow(dead_code)]
    pub(super) fn adapter_info_summary(&self) -> Option<String> {
        self.inner
            .as_ref()
            .map(|inner| format!("{} ({:?})", inner.adapter_name, inner.adapter_device_type))
    }

    /// 惰性初始化无交换链共享 DX12 设备（供任务栏 `LayeredSurface` 等离屏提交路径复用）。
    fn ensure_initialized_without_surface(&mut self) -> Result<(), String> {
        if self.inner.is_some() {
            return Ok(());
        }
        if self.is_device_lost() {
            return Err("shared DX12 device lost; awaiting full surface reset".into());
        }
        if !self.recovery_backoff.can_attempt(Instant::now()) {
            return Err("shared DX12 device recovery backing off".into());
        }
        let init_res = (|| -> Result<SharedGpuInner, String> {
            let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
            descriptor.backends = wgpu::Backends::DX12;
            descriptor.flags = wgpu::InstanceFlags::empty();
            descriptor.backend_options.dx12.presentation_system =
                wgpu::Dx12SwapchainKind::DxgiFromVisual;
            let instance = wgpu::Instance::new(descriptor);
            let adapter = select_preferred_adapter_no_surface(&instance)?;
            let adapter_info = adapter.get_info();
            let adapter_name = adapter_info.name;
            let adapter_device_type = adapter_info.device_type;
            if adapter_device_type != wgpu::DeviceType::IntegratedGpu {
                af_diagnostics::warning("AF-HOST-013", "dx12_non_igpu_adapter");
            }
            let (device, queue) =
                af_render::block_on(adapter.request_device(&compact_device_descriptor(&adapter)))
                    .map_err(|e| e.to_string())?;
            let device_lost = Arc::new(AtomicBool::new(false));
            let lost_flag = Arc::clone(&device_lost);
            device.set_device_lost_callback(move |_reason, _msg| {
                lost_flag.store(true, Ordering::Release);
            });
            let err_flag = Arc::clone(&device_lost);
            device.on_uncaptured_error(Arc::new(move |error| {
                err_flag.store(true, Ordering::Release);
                let reason = match error {
                    wgpu::Error::OutOfMemory { .. } => "shared_wgpu_out_of_memory",
                    wgpu::Error::Validation { .. } => "shared_wgpu_validation",
                    wgpu::Error::Internal { .. } => "shared_wgpu_internal",
                };
                af_diagnostics::warning("AF-HOST-013", reason);
            }));
            let format = wgpu::TextureFormat::Bgra8Unorm;
            let renderer = Renderer::new(&device, &queue, format)?;
            Ok(SharedGpuInner {
                instance,
                adapter,
                adapter_name,
                adapter_device_type,
                device,
                queue,
                format,
                renderer,
                icon_cache: BoundedIconCache::default(),
                cover_cache: Vec::with_capacity(MAX_COVER_CACHE_ENTRIES),
                siri_wave_shader: None,
                device_lost,
            })
        })();
        match init_res {
            Ok(inner) => {
                self.recovery_backoff.reset();
                self.generation = self.generation.wrapping_add(1).max(1);
                self.inner = Some(inner);
                Ok(())
            }
            Err(err) => {
                self.recovery_backoff.record_failure(Instant::now());
                Err(err)
            }
        }
    }

    /// 为任务栏 `WS_CHILD | WS_EX_LAYERED` 窗口创建离屏渲染 + `UpdateLayeredWindow` 分层提交表面。
    pub(super) fn create_layered_surface(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<LayeredSurface, String> {
        if hwnd.is_invalid() {
            return Err("null HWND".into());
        }
        self.ensure_initialized_without_surface()?;
        Ok(LayeredSurface {
            hwnd,
            width: width.max(1),
            height: height.max(1),
            device_generation: self.generation,
            surface_state: SurfaceState::new(),
            target_texture: None,
            staging_buffer: None,
            dib: None,
        })
    }

    /// 为指定 `HWND` 创建独立 `SharedSurface`；首次调用时惰性初始化共享设备。
    pub(super) fn create_surface(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<SharedSurface, String> {
        if self.is_device_lost() {
            return Err("shared DX12 device lost; awaiting full surface reset".into());
        }
        let handle = Win32WindowHandle::new(NonZeroIsize::new(hwnd.0 as isize).ok_or("null HWND")?);
        if self.inner.is_none() {
            if !self.recovery_backoff.can_attempt(Instant::now()) {
                return Err("shared DX12 device recovery backing off".into());
            }
            let init_res = (|| -> Result<
                (
                    SharedGpuInner,
                    wgpu::Surface<'static>,
                    wgpu::SurfaceConfiguration,
                ),
                String,
            > {
                let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
                descriptor.backends = wgpu::Backends::DX12;
                descriptor.flags = wgpu::InstanceFlags::empty();
                descriptor.backend_options.dx12.presentation_system =
                    wgpu::Dx12SwapchainKind::DxgiFromVisual;
                let instance = wgpu::Instance::new(descriptor);
                // SAFETY: 调用方保证 `SharedSurface` 先于 `DestroyWindow(hwnd)` 释放。
                let surface = unsafe {
                    instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                        raw_display_handle: Some(RawDisplayHandle::Windows(
                            WindowsDisplayHandle::new(),
                        )),
                        raw_window_handle: RawWindowHandle::Win32(handle),
                    })
                }
                .map_err(|e| e.to_string())?;
                let adapter = select_preferred_adapter(&instance, &surface)?;
                let adapter_info = adapter.get_info();
                let adapter_name = adapter_info.name;
                let adapter_device_type = adapter_info.device_type;
                if adapter_device_type != wgpu::DeviceType::IntegratedGpu {
                    af_diagnostics::warning("AF-HOST-013", "dx12_non_igpu_adapter");
                }
                let (device, queue) =
                    af_render::block_on(adapter.request_device(&compact_device_descriptor(&adapter)))
                        .map_err(|e| e.to_string())?;
                let device_lost = Arc::new(AtomicBool::new(false));
                let lost_flag = Arc::clone(&device_lost);
                device.set_device_lost_callback(move |_reason, _msg| {
                    lost_flag.store(true, Ordering::Release);
                });
                let err_flag = Arc::clone(&device_lost);
                device.on_uncaptured_error(Arc::new(move |error| {
                    err_flag.store(true, Ordering::Release);
                    let reason = match error {
                        wgpu::Error::OutOfMemory { .. } => "shared_wgpu_out_of_memory",
                        wgpu::Error::Validation { .. } => "shared_wgpu_validation",
                        wgpu::Error::Internal { .. } => "shared_wgpu_internal",
                    };
                    af_diagnostics::warning("AF-HOST-013", reason);
                }));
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
                config.desired_maximum_frame_latency = 1;
                surface.configure(&device, &config);
                let renderer = Renderer::new(&device, &queue, config.format)?;
                let format = config.format;
                Ok((
                    SharedGpuInner {
                        instance,
                        adapter,
                        adapter_name,
                        adapter_device_type,
                        device,
                        queue,
                        format,
                        renderer,
                        icon_cache: BoundedIconCache::default(),
                        cover_cache: Vec::with_capacity(MAX_COVER_CACHE_ENTRIES),
                        siri_wave_shader: None,
                        device_lost,
                    },
                    surface,
                    config,
                ))
            })();
            match init_res {
                Ok((inner, surface, config)) => {
                    self.recovery_backoff.reset();
                    self.generation = self.generation.wrapping_add(1).max(1);
                    let device_generation = self.generation;
                    self.inner = Some(inner);
                    return Ok(SharedSurface {
                        surface,
                        config,
                        surface_state: SurfaceState::new(),
                        device_generation,
                    });
                }
                Err(err) => {
                    self.recovery_backoff.record_failure(Instant::now());
                    return Err(err);
                }
            }
        }

        let inner = self.inner.as_ref().expect("initialized above");
        // SAFETY: 调用方保证 `SharedSurface` 先于 `DestroyWindow(hwnd)` 释放。
        let surface = unsafe {
            inner
                .instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(
                        RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
                    ),
                    raw_window_handle: RawWindowHandle::Win32(handle),
                })
        }
        .map_err(|e| e.to_string())?;
        let caps = surface.get_capabilities(&inner.adapter);
        if !caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            return Err("DX12 DirectComposition premultiplied alpha unavailable".into());
        }
        let mut config = surface
            .get_default_config(&inner.adapter, width.max(1), height.max(1))
            .ok_or("unsupported surface")?;
        if caps.formats.contains(&inner.format) {
            config.format = inner.format;
        } else {
            return Err("surface format incompatible with shared renderer".into());
        }
        config.alpha_mode = wgpu::CompositeAlphaMode::PreMultiplied;
        config.desired_maximum_frame_latency = 1;
        surface.configure(&inner.device, &config);
        Ok(SharedSurface {
            surface,
            config,
            surface_state: SurfaceState::new(),
            device_generation: self.generation,
        })
    }

    pub(super) fn create_window_surface(
        &mut self,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<SharedSurface, String> {
        self.create_surface(hwnd, width, height)
    }

    pub(super) fn resize_surface(&self, target: &mut SharedSurface, width: u32, height: u32) {
        if target.device_generation != self.generation || self.is_device_lost() {
            return;
        }
        if let Some(inner) = self.inner.as_ref() {
            target.resize(&inner.device, width, height);
        }
    }

    pub(super) fn rasterize_icon(
        &mut self,
        pack: IconPackId,
        id: IconId,
        px: u32,
        color: Color,
    ) -> Option<Image> {
        if self.is_device_lost() {
            return None;
        }
        let inner = self.inner.as_mut()?;
        let px = px.max(10);
        let renderer = &inner.renderer;
        let device = &inner.device;
        let queue = &inner.queue;
        inner
            .icon_cache
            .get_or_insert_with((id, pack, px, color), || {
                let svg = resolve_icon_svg(pack, id, None);
                renderer
                    .svg_tinted(device, queue, [px, px], svg.as_bytes(), color)
                    .ok()
            })
    }

    /// 从进程级单份封面纹理缓存获取或上传共享 `Image`（按像素指针去重 + LRU 淘汰）。
    pub(super) fn cover_image(
        &mut self,
        cover: &super::media::DecodedCover,
    ) -> Result<Image, String> {
        if self.is_device_lost() {
            return Err("shared DX12 device lost".into());
        }
        let [w, h] = cover.size;
        let expected_bytes = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(4));
        if w == 0 || h == 0 || expected_bytes != Some(cover.pixels.len()) {
            return Err("invalid cover dimensions".into());
        }
        let inner = self.inner.as_mut().ok_or("shared GPU not initialized")?;
        inner
            .cover_cache
            .retain(|entry| entry.weak.strong_count() > 0);
        if let Some(pos) = inner.cover_cache.iter().position(|entry| {
            entry.size == cover.size
                && entry
                    .weak
                    .upgrade()
                    .is_some_and(|p| Arc::ptr_eq(&p, &cover.pixels))
        }) {
            let entry = inner.cover_cache.remove(pos);
            let image = entry.image.clone();
            inner.cover_cache.push(entry);
            return Ok(image);
        }
        let image = inner
            .renderer
            .image(&inner.device, &inner.queue, cover.size, &cover.pixels)?;
        while inner.cover_cache.len() >= MAX_COVER_CACHE_ENTRIES {
            inner.cover_cache.remove(0);
        }
        inner.cover_cache.push(SharedCoverEntry {
            size: cover.size,
            weak: Arc::downgrade(&cover.pixels),
            image: image.clone(),
        });
        Ok(image)
    }

    pub(super) fn upload_rgba(&self, size: [u32; 2], rgba: &[u8]) -> Result<Image, String> {
        if self.is_device_lost() {
            return Err("shared DX12 device lost".into());
        }
        let inner = self.inner.as_ref().ok_or("shared GPU not initialized")?;
        inner
            .renderer
            .image(&inner.device, &inner.queue, size, rgba)
    }

    /// 惰性编译并缓存单 Pass WGSL `SiriWave` 着色器（仅用户选中该样式时编译）。
    pub(super) fn siri_wave_shader(&mut self) -> Result<ShaderEffect, String> {
        if self.is_device_lost() {
            return Err("shared DX12 device lost".into());
        }
        let inner = self.inner.as_mut().ok_or("shared GPU not initialized")?;
        if let Some(shader) = &inner.siri_wave_shader {
            return Ok(shader.clone());
        }
        let shader = af_render::block_on(ShaderEffect::compile(
            &inner.device,
            af_widgets::SIRI_WAVE_WGSL,
        ))?;
        inner.siri_wave_shader = Some(shader.clone());
        Ok(shader)
    }

    pub(super) fn present(
        &mut self,
        target: &mut SharedSurface,
        frame: &Frame<'_>,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, String> {
        let inner = self.inner.as_mut().ok_or("shared GPU not initialized")?;
        if inner.device_lost.load(Ordering::Acquire) {
            return Err("shared DX12 device lost".into());
        }
        if target.device_generation != self.generation {
            return Err("surface belongs to stale GPU generation".into());
        }
        let output = match target.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                target.surface.configure(&inner.device, &target.config);
                target.surface_state.invalidate();
                return Ok(PresentOutcome::RetryLater);
            }
            wgpu::CurrentSurfaceTexture::Occluded => return Ok(PresentOutcome::Occluded),
            wgpu::CurrentSurfaceTexture::Timeout => return Ok(PresentOutcome::RetryLater),
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("shared surface validation error".into());
            }
        };
        let encoder = inner.renderer.encode_surface(
            &mut target.surface_state,
            &inner.device,
            &inner.queue,
            &output.texture,
            frame,
            fonts,
        )?;
        inner.queue.submit([encoder.finish()]);
        inner.queue.present(output);
        Ok(PresentOutcome::Presented)
    }

    pub(super) fn create_synthetic_pipeline(
        &self,
        source: &str,
        label: &str,
    ) -> Result<wgpu::RenderPipeline, String> {
        if self.is_device_lost() {
            return Err("shared DX12 device lost".into());
        }
        let inner = self.inner.as_ref().ok_or("shared GPU not initialized")?;
        let shader = inner
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        Ok(inner
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: 32,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![
                            0 => Float32x2,
                            1 => Float32x2,
                            2 => Float32x2,
                            3 => Float32x2
                        ],
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: inner.format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            }))
    }

    fn flush_layered_target(
        inner: &SharedGpuInner,
        target: &mut LayeredSurface,
        mut encoder: wgpu::CommandEncoder,
        hit_rects: &[crate::presentation::Rect],
    ) -> Result<PresentOutcome, String> {
        let texture = target
            .target_texture
            .as_ref()
            .ok_or("layered target texture missing")?;
        let staging = target
            .staging_buffer
            .as_ref()
            .ok_or("layered staging buffer missing")?;
        let padded_bpr = align_bytes_per_row(target.width);
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(target.height),
                },
            },
            wgpu::Extent3d {
                width: target.width,
                height: target.height,
                depth_or_array_layers: 1,
            },
        );
        inner.queue.submit([encoder.finish()]);

        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = inner.device.poll(wgpu::PollType::wait_indefinitely());
        match rx.recv() {
            Ok(Ok(())) => {}
            _ => return Ok(PresentOutcome::RetryLater),
        }
        let dib = target.dib.as_mut().ok_or("layered DIB missing")?;
        {
            let Ok(mapped) = slice.get_mapped_range() else {
                staging.unmap();
                return Ok(PresentOutcome::RetryLater);
            };
            let dst = dib.pixels_mut();
            let unpadded_bpr = (target.width as usize).saturating_mul(4);
            let padded_stride = padded_bpr as usize;
            if padded_stride == unpadded_bpr {
                let len = dst.len().min(mapped.len());
                dst[..len].copy_from_slice(&mapped[..len]);
            } else {
                for row in 0..(target.height as usize) {
                    let src_start = row * padded_stride;
                    let dst_start = row * unpadded_bpr;
                    dst[dst_start..dst_start + unpadded_bpr]
                        .copy_from_slice(&mapped[src_start..src_start + unpadded_bpr]);
                }
            }
            apply_hit_test_alpha_floor(dst, target.width, target.height, hit_rects);
        }
        staging.unmap();

        // SAFETY: `target.hwnd` 位于当前 UI 线程且 `dib.mem_dc` 持有有效的 32-bit 预乘 BGRA 位图。
        unsafe {
            if !IsWindow(Some(target.hwnd)).as_bool() {
                return Err("layered taskbar HWND expired".into());
            }
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Ok(PresentOutcome::RetryLater);
            }
            let pt_dst = POINT { x: 0, y: 0 };
            let size = SIZE {
                cx: target.width as i32,
                cy: target.height as i32,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let ulw = UpdateLayeredWindow(
                target.hwnd,
                Some(screen_dc),
                Some(&pt_dst),
                Some(&size),
                Some(dib.mem_dc),
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = ReleaseDC(None, screen_dc);
            if ulw.is_err() {
                return Ok(PresentOutcome::RetryLater);
            }
        }
        Ok(PresentOutcome::Presented)
    }

    pub(super) fn present_layered(
        &mut self,
        target: &mut LayeredSurface,
        frame: &Frame<'_>,
        hit_rects: &[crate::presentation::Rect],
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, String> {
        let inner = self.inner.as_mut().ok_or("shared GPU not initialized")?;
        if inner.device_lost.load(Ordering::Acquire) {
            return Err("shared DX12 device lost".into());
        }
        if target.device_generation != self.generation {
            return Err("layered surface belongs to stale GPU generation".into());
        }
        target.ensure_resources(&inner.device, inner.format)?;
        let texture = target
            .target_texture
            .as_ref()
            .ok_or("layered target texture missing")?;
        let encoder = inner.renderer.encode_surface(
            &mut target.surface_state,
            &inner.device,
            &inner.queue,
            texture,
            frame,
            fonts,
        )?;
        Self::flush_layered_target(inner, target, encoder, hit_rects)
    }

    pub(super) fn present_layered_custom<F>(
        &mut self,
        target: &mut LayeredSurface,
        hit_rects: &[crate::presentation::Rect],
        encode: F,
    ) -> Result<PresentOutcome, String>
    where
        F: FnOnce(&wgpu::Device, &wgpu::Texture, [u32; 2]) -> wgpu::CommandEncoder,
    {
        let inner = self.inner.as_ref().ok_or("shared GPU not initialized")?;
        if inner.device_lost.load(Ordering::Acquire) {
            return Err("shared DX12 device lost".into());
        }
        if target.device_generation != self.generation {
            return Err("layered surface belongs to stale GPU generation".into());
        }
        target.ensure_resources(&inner.device, inner.format)?;
        let texture = target
            .target_texture
            .as_ref()
            .ok_or("layered target texture missing")?;
        let encoder = encode(&inner.device, texture, target.size_px());
        Self::flush_layered_target(inner, target, encoder, hit_rects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_recovery_backoff_steps_and_cap() {
        let mut backoff = DeviceRecoveryBackoff::new();
        let mut now = Instant::now();
        assert!(backoff.can_attempt(now));

        let expected_ms = [500, 1_000, 2_000, 5_000, 15_000, 15_000];
        for ms in expected_ms {
            let delay = backoff.record_failure(now);
            assert_eq!(delay, Duration::from_millis(ms));
            assert!(!backoff.can_attempt(now));
            assert!(!backoff.can_attempt(now + Duration::from_millis(ms - 1)));
            assert!(backoff.can_attempt(now + Duration::from_millis(ms)));
            assert!(backoff.can_attempt(now + Duration::from_millis(ms + 1)));
            now += delay;
        }
    }

    #[test]
    fn device_recovery_backoff_reset_clears_delay_and_step() {
        let mut backoff = DeviceRecoveryBackoff::new();
        let now = Instant::now();
        assert_eq!(backoff.record_failure(now), Duration::from_millis(500));
        assert_eq!(backoff.record_failure(now), Duration::from_millis(1_000));
        assert!(!backoff.can_attempt(now));

        backoff.reset();
        assert!(backoff.can_attempt(now));
        assert_eq!(backoff.record_failure(now), Duration::from_millis(500));
    }

    #[test]
    fn adapter_selection_prefers_integrated_over_discrete_virtual_and_cpu() {
        use wgpu::DeviceType;

        assert!(
            adapter_device_type_rank(DeviceType::IntegratedGpu)
                < adapter_device_type_rank(DeviceType::DiscreteGpu)
        );
        assert!(
            adapter_device_type_rank(DeviceType::DiscreteGpu)
                < adapter_device_type_rank(DeviceType::VirtualGpu)
        );
        assert!(
            adapter_device_type_rank(DeviceType::VirtualGpu)
                < adapter_device_type_rank(DeviceType::Other)
        );
        assert!(
            adapter_device_type_rank(DeviceType::Other) < adapter_device_type_rank(DeviceType::Cpu)
        );

        // 双显卡典型顺序：[0]=独显, [1]/[2]=集显, [3]=WARP -> 必须命中首个集显 [1]。
        let dual_gpu = [
            DeviceType::DiscreteGpu,
            DeviceType::IntegratedGpu,
            DeviceType::IntegratedGpu,
            DeviceType::Cpu,
        ];
        assert_eq!(select_preferred_adapter_index(&dual_gpu), Some(1));

        // 无集显时优先独显，再其次虚拟/其他，最后回退 WARP。
        assert_eq!(
            select_preferred_adapter_index(&[DeviceType::Cpu, DeviceType::DiscreteGpu]),
            Some(1)
        );
        assert_eq!(
            select_preferred_adapter_index(&[
                DeviceType::Cpu,
                DeviceType::Other,
                DeviceType::VirtualGpu
            ]),
            Some(2)
        );
        assert_eq!(select_preferred_adapter_index(&[DeviceType::Cpu]), Some(0));
        assert_eq!(select_preferred_adapter_index(&[]), None);
    }

    #[test]
    fn hit_test_alpha_floor_stamps_only_transparent_pixels_inside_interactive_rects() {
        let mut buf = vec![0u8; 6 * 4 * 4];
        // 在 (2, 1) 放一个已有半透明像素 (100, 110, 120, 128)，不应被改写。
        let semi = (6 + 2) * 4;
        buf[semi..semi + 4].copy_from_slice(&[100, 110, 120, 128]);

        apply_hit_test_alpha_floor(
            &mut buf,
            6,
            4,
            &[crate::presentation::Rect {
                x: 1,
                y: 1,
                w: 3,
                h: 2,
            }],
        );
        // 区域外保持 0 透明穿透。
        assert_eq!(&buf[0..4], &[0, 0, 0, 0]);
        assert_eq!(&buf[(3 * 6 + 5) * 4..(3 * 6 + 5) * 4 + 4], &[0, 0, 0, 0]);
        // 区域内原透明像素获得 alpha=1（RGB 仍为 0）。
        let floor_px = (6 + 1) * 4;
        assert_eq!(&buf[floor_px..floor_px + 4], &[0, 0, 0, 1]);
        // 区域内已有非零像素完好无损。
        assert_eq!(&buf[semi..semi + 4], &[100, 110, 120, 128]);
    }
}
