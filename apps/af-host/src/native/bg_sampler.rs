//! 低开销任务栏底层区域真实亮度采样器（后台单线程 GDI 回读 + 滞回 + 两次确认）。
//!
//! 采样目标为任务栏安全留白或宿主外侧薄带，避免采入 AF 自身文字/图标。

use std::{
    collections::HashMap,
    ffi::c_void,
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    time::{Duration, Instant},
};

use af_skin::relative_luminance;
use af_taskbar::Span;
use windows::Win32::{
    Foundation::{LPARAM, RECT, WPARAM},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC,
        SRCCOPY, SelectObject,
    },
    UI::WindowsAndMessaging::{
        GetSystemMetrics, PostThreadMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_NULL,
    },
};

const HORIZONTAL_SAMPLES: usize = 7;
const VERTICAL_SAMPLES: usize = 3;
const MAX_BUFFER_BYTES: i64 = 1024 * 1024;
const REQUEST_QUEUE_CAPACITY: usize = 8;

pub(super) const EVENT_DEBOUNCE: Duration = Duration::from_millis(25);
pub(super) const THEME_SETTLE_DELAY: Duration = Duration::from_millis(180);

const WINDOW_SETTLE_DELAY: Duration = Duration::from_millis(160);
const BUFFER_IDLE_RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
const HYSTERESIS: f64 = 0.04;
const SWITCHING_LUMINANCE_THRESHOLD: f64 = 0.28;
const MIXED_DARK_LUMINANCE: f64 = 0.08;
const MIXED_LIGHT_LUMINANCE: f64 = 0.60;
const MIXED_MINIMUM_SHARE: f64 = 0.25;
const MAX_SAFE_STRIP_LENGTH_PX: i32 = 40;
const MIN_SAFE_STRIP_LENGTH_PX: i32 = 16;
const MAX_NEAR_STRIP_DISTANCE_PX: i32 = 160;
const MAX_FALLBACK_CENTER_LENGTH_PX: i32 = 96;
const BODY_GUARD_MARGIN_PX: i32 = 4;
const HOVER_BAR_GUARD_MARGIN_DIP: f32 = 6.0;
const HOVER_BAR_STRIP_THICKNESS_DIP: f32 = 4.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SampleTrigger {
    Immediate,
    WindowState,
    ThemeOrWallpaper,
}

/// 纯事件驱动采样调度器：静止期零轮询，透明关闭或全屏遮挡时零抓屏。
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct AdaptiveSampleScheduler {
    due_at: Option<Instant>,
    follow_up_at: Option<Instant>,
}

impl AdaptiveSampleScheduler {
    pub(super) fn on_trigger(&mut self, trigger: SampleTrigger, now: Instant) {
        match trigger {
            SampleTrigger::Immediate => {
                self.due_at = Some(now);
            }
            SampleTrigger::WindowState => {
                if !self.due_at.is_some_and(|t| t <= now) {
                    self.due_at = Some(now + EVENT_DEBOUNCE);
                }
                self.follow_up_at = Some(now + WINDOW_SETTLE_DELAY);
            }
            SampleTrigger::ThemeOrWallpaper => {
                self.due_at = Some(now + EVENT_DEBOUNCE);
                self.follow_up_at = Some(now + THEME_SETTLE_DELAY);
            }
        }
    }

    pub(super) fn next_due(
        &self,
        transparency_enabled: bool,
        fullscreen_occluded: bool,
    ) -> Option<Instant> {
        if !transparency_enabled || fullscreen_occluded {
            return None;
        }
        self.due_at
    }

    pub(super) fn take_due(
        &mut self,
        now: Instant,
        transparency_enabled: bool,
        fullscreen_occluded: bool,
    ) -> bool {
        if !transparency_enabled || fullscreen_occluded {
            return false;
        }
        if self.due_at.is_some_and(|t| now >= t) {
            self.due_at = self.follow_up_at.take();
            return true;
        }
        false
    }

    pub(super) fn clear(&mut self) {
        self.due_at = None;
        self.follow_up_at = None;
    }
}

/// 亮度采样判定结果：深浅布尔决策与中位相对亮度（`0.0..=1.0`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LuminanceDecision {
    pub is_light: bool,
    pub median_luminance: f64,
}

/// 根据背景 RGB 样本中位数与 `0.24 / 0.32` 滞回区间判定任务栏是否处于浅色外观（`true` = 浅底深字），
/// 避免中暗蓝/紫任务栏被误判为浅色导致黑字与暗褐强调色。
pub(super) fn resolve_luminance_sample(
    rgb_samples: &[[u8; 3]],
    previous_is_light: Option<bool>,
) -> Option<LuminanceDecision> {
    if rgb_samples.is_empty() {
        return None;
    }
    let mut luminances: Vec<f64> = rgb_samples
        .iter()
        .map(|&[r, g, b]| relative_luminance([r, g, b, 255]))
        .collect();
    luminances.sort_by(f64::total_cmp);

    let median = percentile(&luminances, 0.5);
    let total = luminances.len();
    if let Some(prev) = previous_is_light {
        let dark_count = luminances
            .iter()
            .filter(|&&v| v <= MIXED_DARK_LUMINANCE)
            .count();
        let light_count = luminances
            .iter()
            .filter(|&&v| v >= MIXED_LIGHT_LUMINANCE)
            .count();
        if (dark_count as f64) >= (total as f64) * MIXED_MINIMUM_SHARE
            && (light_count as f64) >= (total as f64) * MIXED_MINIMUM_SHARE
        {
            return Some(LuminanceDecision {
                is_light: prev,
                median_luminance: median,
            });
        }
    }

    let threshold = SWITCHING_LUMINANCE_THRESHOLD;
    let is_light = match previous_is_light {
        None => median > threshold,
        Some(false) => median > threshold + HYSTERESIS,
        Some(true) => median >= threshold - HYSTERESIS,
    };
    Some(LuminanceDecision {
        is_light,
        median_luminance: median,
    })
}

#[cfg(test)]
pub(super) fn resolve_luminance_decision(
    rgb_samples: &[[u8; 3]],
    previous_is_light: Option<bool>,
) -> Option<bool> {
    resolve_luminance_sample(rgb_samples, previous_is_light).map(|d| d.is_light)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = pos - lo as f64;
        sorted[lo] + (sorted[hi] - sorted[lo]) * frac
    }
}

/// 为单个任务栏宿主挑选最多 2 条避开自身与边框高亮的底层采样区域（物理像素）。
pub(super) fn sample_regions(
    taskbar: RECT,
    body: Option<RECT>,
    safe_spans: &[Span],
    vertical: bool,
    dpi: u32,
) -> Vec<RECT> {
    let tb_w = taskbar.right - taskbar.left;
    let tb_h = taskbar.bottom - taskbar.top;
    if tb_w <= 2 || tb_h <= 2 {
        return Vec::new();
    }
    let (tb_main_start, tb_main_end, tb_cross_start, tb_cross_end) = if vertical {
        (taskbar.top, taskbar.bottom, taskbar.left, taskbar.right)
    } else {
        (taskbar.left, taskbar.right, taskbar.top, taskbar.bottom)
    };
    let tb_len = tb_main_end - tb_main_start;
    let tb_cross = tb_cross_end - tb_cross_start;
    let make_rect = |m0: i32, m1: i32, c0: i32, c1: i32| -> Option<RECT> {
        if m1 <= m0 || c1 <= c0 {
            return None;
        }
        Some(if vertical {
            RECT {
                left: c0,
                top: m0,
                right: c1,
                bottom: m1,
            }
        } else {
            RECT {
                left: m0,
                top: c0,
                right: m1,
                bottom: c1,
            }
        })
    };

    // 内缩副轴 20% 以避开任务栏顶部 1px 描边亮线与边缘抗锯齿。
    let inset = (tb_cross / 5).max(1);
    let inner_c0 = tb_cross_start + inset;
    let inner_c1 = (tb_cross_end - inset).max(inner_c0 + 1);

    let Some(body) = body else {
        let strip_len = tb_len.clamp(1, MAX_FALLBACK_CENTER_LENGTH_PX);
        let center = tb_main_start + tb_len / 2;
        let m0 = (center - strip_len / 2).clamp(tb_main_start, tb_main_end - 1);
        let m1 = (m0 + strip_len).min(tb_main_end);
        return make_rect(m0, m1, inner_c0, inner_c1).into_iter().collect();
    };

    let (body_m0, body_m1, body_c0, body_c1) = if vertical {
        (body.top, body.bottom, body.left, body.right)
    } else {
        (body.left, body.right, body.top, body.bottom)
    };
    let guard_m0 = body_m0.saturating_sub(BODY_GUARD_MARGIN_PX);
    let guard_m1 = body_m1.saturating_add(BODY_GUARD_MARGIN_PX);

    // 策略 1：优先紧贴媒体栏左右/上下边缘采样（真实反映文字正后方的亮度，不被远处无关区域误导）。
    let mut candidates: Vec<(i32, i32, i32, bool)> = Vec::new();
    for span in safe_spans {
        let s0 = tb_main_start.saturating_add(span.start).max(tb_main_start);
        let s1 = tb_main_start.saturating_add(span.end).min(tb_main_end);
        if s1 <= s0 {
            continue;
        }
        if s0 < guard_m0 {
            let end = s1.min(guard_m0);
            if end - s0 >= MIN_SAFE_STRIP_LENGTH_PX {
                let dist = (guard_m0 - end).max(0);
                if dist <= MAX_NEAR_STRIP_DISTANCE_PX {
                    candidates.push((dist, s0, end, true)); // 紧贴左侧：贴 right(end) 采样
                }
            }
        }
        if s1 > guard_m1 {
            let start = s0.max(guard_m1);
            if s1 - start >= MIN_SAFE_STRIP_LENGTH_PX {
                let dist = (start - guard_m1).max(0);
                if dist <= MAX_NEAR_STRIP_DISTANCE_PX {
                    candidates.push((dist, start, s1, false)); // 紧贴右侧：贴 left(start) 采样
                }
            }
        }
    }
    candidates.sort_by_key(|&(dist, s0, s1, _)| (dist, std::cmp::Reverse(s1 - s0)));
    let mut regions = Vec::new();
    for (_, s0, s1, hug_end) in candidates.into_iter().take(2) {
        let len = (s1 - s0).min(MAX_SAFE_STRIP_LENGTH_PX);
        let (m0, m1) = if hug_end {
            (s1 - len, s1)
        } else {
            (s0, s0 + len)
        };
        if let Some(rect) = make_rect(m0, m1, inner_c0, inner_c1) {
            regions.push(rect);
        }
    }
    if !regions.is_empty() {
        return regions;
    }

    // 策略 2：安全段被占满时，回退至宿主副轴上下/左右外侧的极薄留白带。
    let scale = dpi.max(96) as f32 / 96.0;
    let thickness = (2.0 * scale).ceil().max(2.0) as i32;
    let edge_skip = 1;
    let m0 = body_m0.max(tb_main_start);
    let m1 = body_m1.min(tb_main_end);
    if m1 > m0 {
        let leading_c0 = tb_cross_start + edge_skip;
        let leading_c1 = leading_c0 + thickness;
        if leading_c1 <= body_c0
            && let Some(rect) = make_rect(m0, m1, leading_c0, leading_c1)
        {
            regions.push(rect);
        }
        let trailing_c1 = tb_cross_end - edge_skip;
        let trailing_c0 = trailing_c1 - thickness;
        if trailing_c0 >= body_c1
            && let Some(rect) = make_rect(m0, m1, trailing_c0, trailing_c1)
        {
            regions.push(rect);
        }
    }
    regions
}

const fn rect_non_empty(rect: RECT) -> bool {
    rect.right > rect.left && rect.bottom > rect.top
}

fn clamp_rect_to_buffer_budget(rect: RECT) -> Option<RECT> {
    let raw_w = i64::from(rect.right) - i64::from(rect.left);
    let raw_h = i64::from(rect.bottom) - i64::from(rect.top);
    if raw_w <= 0 || raw_h <= 0 {
        return None;
    }
    let max_px = MAX_BUFFER_BYTES / 4;
    if raw_w * raw_h <= max_px {
        return Some(rect);
    }
    let ratio = (max_px as f64 / (raw_w as f64 * raw_h as f64)).sqrt();
    let mut w = ((raw_w as f64 * ratio).floor() as i64).clamp(1, max_px);
    let mut h = ((raw_h as f64 * ratio).floor() as i64).clamp(1, max_px);
    while w * h > max_px {
        if w >= h && w > 1 {
            w -= 1;
        } else if h > 1 {
            h -= 1;
        } else {
            break;
        }
    }
    let cx = i64::from(rect.left) + raw_w / 2;
    let cy = i64::from(rect.top) + raw_h / 2;
    let left = (cx - w / 2).clamp(i64::from(rect.left), i64::from(rect.right) - w) as i32;
    let top = (cy - h / 2).clamp(i64::from(rect.top), i64::from(rect.bottom) - h) as i32;
    Some(RECT {
        left,
        top,
        right: left.saturating_add(w as i32),
        bottom: top.saturating_add(h as i32),
    })
}

/// 为透明栏外悬停控制条生成底层背景亮度采样区域：
/// - 显示前（`visible == false`）：直接采样目标矩形内部（安全夹取至 `MAX_BUFFER_BYTES` 与最小 1×1）。
/// - 显示中（`visible == true`）：采样远离任务栏一侧、距目标矩形外扩 `6 * scale` 的薄带，避免采入自身图标。
pub(super) fn hover_bar_sample_regions(
    target_rect: RECT,
    visible: bool,
    edge: super::hover_bar::TaskbarEdge,
    dpi: u32,
) -> Vec<RECT> {
    if !rect_non_empty(target_rect) {
        return Vec::new();
    }
    if !visible {
        return clamp_rect_to_buffer_budget(target_rect)
            .into_iter()
            .collect();
    }
    let scale = dpi.max(96) as f32 / 96.0;
    let margin = (HOVER_BAR_GUARD_MARGIN_DIP * scale).round().max(6.0) as i32;
    let thickness = (HOVER_BAR_STRIP_THICKNESS_DIP * scale).ceil().max(4.0) as i32;
    let strip = match edge {
        super::hover_bar::TaskbarEdge::Bottom => {
            let bottom = target_rect.top.saturating_sub(margin);
            RECT {
                left: target_rect.left,
                top: bottom.saturating_sub(thickness),
                right: target_rect.right,
                bottom,
            }
        }
        super::hover_bar::TaskbarEdge::Top => {
            let top = target_rect.bottom.saturating_add(margin);
            RECT {
                left: target_rect.left,
                top,
                right: target_rect.right,
                bottom: top.saturating_add(thickness),
            }
        }
        super::hover_bar::TaskbarEdge::Left => {
            let left = target_rect.right.saturating_add(margin);
            RECT {
                left,
                top: target_rect.top,
                right: left.saturating_add(thickness),
                bottom: target_rect.bottom,
            }
        }
        super::hover_bar::TaskbarEdge::Right => {
            let right = target_rect.left.saturating_sub(margin);
            RECT {
                left: right.saturating_sub(thickness),
                top: target_rect.top,
                right,
                bottom: target_rect.bottom,
            }
        }
    };
    clamp_rect_to_buffer_budget(strip).into_iter().collect()
}

/// 深浅色自适应采样表面强类型键：供媒体栏、独立任务栏岛、栏外透明控制条与未来浮层统一复用。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum SurfaceSampleKey {
    Taskbar(u64),
    HoverBar,
    #[allow(dead_code)]
    Overlay(u64),
}

#[derive(Clone, Debug)]
pub(super) struct SampleRequest {
    pub key: SurfaceSampleKey,
    pub generation: u64,
    pub regions: Vec<RECT>,
    pub previous_is_light: Option<bool>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct SampleOutcome {
    pub key: SurfaceSampleKey,
    pub generation: u64,
    pub is_light: Option<bool>,
    pub median_luminance: Option<f64>,
}

enum SamplerCommand {
    Sample(SampleRequest),
    ReadSystemAppearance,
    ReleaseBuffer,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum SamplerEvent {
    Sample(SampleOutcome),
    SystemAppearance(super::preferences::SystemAppearanceSnapshot),
}

#[derive(Clone, Copy, Debug, Default)]
struct SurfaceEntry {
    scheduler: AdaptiveSampleScheduler,
    decision: Option<LuminanceDecision>,
}

/// 纯逻辑多表面自适应亮度状态机（管理每表面调度器、缓存决策与零延迟回退，便于单测）。
#[derive(Clone, Debug, Default)]
pub(super) struct AdaptiveLuminanceState {
    surfaces: HashMap<SurfaceSampleKey, SurfaceEntry>,
    last_taskbar_is_light: Option<bool>,
}

impl AdaptiveLuminanceState {
    pub(super) fn trigger(&mut self, key: SurfaceSampleKey, trigger: SampleTrigger, now: Instant) {
        self.surfaces
            .entry(key)
            .or_default()
            .scheduler
            .on_trigger(trigger, now);
    }

    pub(super) fn next_due(
        &self,
        key: SurfaceSampleKey,
        transparency_enabled: bool,
        fullscreen_occluded: bool,
    ) -> Option<Instant> {
        self.surfaces.get(&key).and_then(|entry| {
            entry
                .scheduler
                .next_due(transparency_enabled, fullscreen_occluded)
        })
    }

    pub(super) fn take_due(
        &mut self,
        key: SurfaceSampleKey,
        now: Instant,
        transparency_enabled: bool,
        fullscreen_occluded: bool,
    ) -> bool {
        self.surfaces.get_mut(&key).is_some_and(|entry| {
            entry
                .scheduler
                .take_due(now, transparency_enabled, fullscreen_occluded)
        })
    }

    pub(super) fn apply_outcome(&mut self, outcome: SampleOutcome) {
        let entry = self.surfaces.entry(outcome.key).or_default();
        entry.decision = match (outcome.is_light, outcome.median_luminance) {
            (Some(is_light), Some(median_luminance)) => Some(LuminanceDecision {
                is_light,
                median_luminance,
            }),
            (Some(is_light), None) => Some(LuminanceDecision {
                is_light,
                median_luminance: if is_light { 0.7 } else { 0.1 },
            }),
            _ => None,
        };
        if matches!(outcome.key, SurfaceSampleKey::Taskbar(_))
            && let Some(is_light) = outcome.is_light
        {
            self.last_taskbar_is_light = Some(is_light);
        }
    }

    pub(super) fn cached_is_light(&self, key: SurfaceSampleKey) -> Option<bool> {
        self.surfaces
            .get(&key)
            .and_then(|entry| entry.decision.map(|d| d.is_light))
    }

    /// 供栏外控制条等浮层首帧零延迟继承：优先取自身缓存，否则回退至所属任务栏或最近已知任务栏亮度。
    pub(super) fn fallback_is_light(
        &self,
        key: SurfaceSampleKey,
        preferred_taskbar_hwnd: Option<u64>,
    ) -> Option<bool> {
        self.cached_is_light(key)
            .or_else(|| {
                preferred_taskbar_hwnd
                    .and_then(|hwnd| self.cached_is_light(SurfaceSampleKey::Taskbar(hwnd)))
            })
            .or(self.last_taskbar_is_light)
    }

    pub(super) fn invalidate_surface(&mut self, key: SurfaceSampleKey) {
        if let Some(entry) = self.surfaces.get_mut(&key) {
            entry.decision = None;
            entry.scheduler.clear();
        }
    }

    pub(super) fn clear_all(&mut self) {
        for entry in self.surfaces.values_mut() {
            entry.decision = None;
            entry.scheduler.clear();
        }
        self.last_taskbar_is_light = None;
    }

    pub(super) fn retain_taskbars(&mut self, live_hwnds: &[u64]) {
        self.surfaces.retain(|key, _| match key {
            SurfaceSampleKey::Taskbar(hwnd) => live_hwnds.contains(hwnd),
            SurfaceSampleKey::HoverBar | SurfaceSampleKey::Overlay(_) => true,
        });
    }
}

/// 统一公共深浅色自适应服务：封装后台 GDI 复用采样线程 + 强类型多表面调度与缓存。
pub(super) struct AdaptiveLuminanceService {
    sampler: BackgroundSampler,
    state: AdaptiveLuminanceState,
}

impl AdaptiveLuminanceService {
    pub(super) fn start(notify_thread_id: u32) -> Self {
        Self {
            sampler: BackgroundSampler::start(notify_thread_id),
            state: AdaptiveLuminanceState::default(),
        }
    }

    pub(super) fn trigger(&mut self, key: SurfaceSampleKey, trigger: SampleTrigger, now: Instant) {
        self.state.trigger(key, trigger, now);
    }

    pub(super) fn next_due(
        &self,
        key: SurfaceSampleKey,
        transparency_enabled: bool,
        fullscreen_occluded: bool,
    ) -> Option<Instant> {
        self.state
            .next_due(key, transparency_enabled, fullscreen_occluded)
    }

    pub(super) fn take_due(
        &mut self,
        key: SurfaceSampleKey,
        now: Instant,
        transparency_enabled: bool,
        fullscreen_occluded: bool,
    ) -> bool {
        self.state
            .take_due(key, now, transparency_enabled, fullscreen_occluded)
    }

    pub(super) fn request_sample(
        &mut self,
        key: SurfaceSampleKey,
        generation: u64,
        regions: Vec<RECT>,
        previous_is_light: Option<bool>,
    ) -> bool {
        let prev = previous_is_light.or_else(|| self.state.cached_is_light(key));
        self.sampler.try_request(SampleRequest {
            key,
            generation,
            regions,
            previous_is_light: prev,
        })
    }

    pub(super) fn request_system_appearance(&self) -> bool {
        self.sampler.request_system_appearance()
    }

    pub(super) fn poll(&mut self) -> Vec<SamplerEvent> {
        let events = self.sampler.poll();
        for event in &events {
            if let SamplerEvent::Sample(outcome) = *event {
                self.state.apply_outcome(outcome);
            }
        }
        events
    }

    pub(super) fn cached_is_light(&self, key: SurfaceSampleKey) -> Option<bool> {
        self.state.cached_is_light(key)
    }

    pub(super) fn fallback_is_light(
        &self,
        key: SurfaceSampleKey,
        preferred_taskbar_hwnd: Option<u64>,
    ) -> Option<bool> {
        self.state.fallback_is_light(key, preferred_taskbar_hwnd)
    }

    pub(super) fn invalidate_surface(&mut self, key: SurfaceSampleKey) {
        self.state.invalidate_surface(key);
    }

    pub(super) fn clear_all(&mut self) {
        self.state.clear_all();
        self.sampler.release_buffer();
    }

    pub(super) fn release_buffer(&self) {
        self.sampler.release_buffer();
    }

    pub(super) fn retain_taskbars(&mut self, live_hwnds: &[u64]) {
        self.state.retain_taskbars(live_hwnds);
    }
}

/// 异步后台 GDI 屏幕背景采样器（UI 线程零阻塞，复用极小 HDC/DIB 缓冲并在空闲超 5 秒后自动释放）。
pub(super) struct BackgroundSampler {
    requests: SyncSender<SamplerCommand>,
    results: Receiver<SamplerEvent>,
}

impl BackgroundSampler {
    pub(super) fn start(notify_thread_id: u32) -> Self {
        let (tx, rx) = mpsc::sync_channel::<SamplerCommand>(REQUEST_QUEUE_CAPACITY);
        let (done, results) = mpsc::channel::<SamplerEvent>();
        let wake_ui = move || {
            if notify_thread_id != 0 {
                // SAFETY: 仅向宿主主线程投递无负载 WM_NULL 以唤醒消息等待。
                unsafe {
                    let _ = PostThreadMessageW(notify_thread_id, WM_NULL, WPARAM(0), LPARAM(0));
                }
            }
        };
        let _ = std::thread::Builder::new()
            .name("af-bg-sampler".to_owned())
            .spawn(move || {
                let mut capture = GdiCaptureBuffer::default();
                let mut colors = Vec::with_capacity(HORIZONTAL_SAMPLES * VERTICAL_SAMPLES * 2);
                loop {
                    let command = if capture.is_allocated() {
                        match rx.recv_timeout(BUFFER_IDLE_RELEASE_TIMEOUT) {
                            Ok(cmd) => cmd,
                            Err(RecvTimeoutError::Timeout) => {
                                capture.release();
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match rx.recv() {
                            Ok(cmd) => cmd,
                            Err(_) => break,
                        }
                    };
                    match command {
                        SamplerCommand::Sample(request) => {
                            colors.clear();
                            for rect in &request.regions {
                                capture.sample_rect(*rect, &mut colors);
                            }
                            let decision =
                                resolve_luminance_sample(&colors, request.previous_is_light);
                            if done
                                .send(SamplerEvent::Sample(SampleOutcome {
                                    key: request.key,
                                    generation: request.generation,
                                    is_light: decision.map(|d| d.is_light),
                                    median_luminance: decision.map(|d| d.median_luminance),
                                }))
                                .is_err()
                            {
                                break;
                            }
                            wake_ui();
                        }
                        SamplerCommand::ReadSystemAppearance => {
                            let snap = super::preferences::SystemAppearanceSnapshot::read();
                            if done.send(SamplerEvent::SystemAppearance(snap)).is_err() {
                                break;
                            }
                            wake_ui();
                        }
                        SamplerCommand::ReleaseBuffer => {
                            capture.release();
                        }
                    }
                }
            });
        Self {
            requests: tx,
            results,
        }
    }

    pub(super) fn try_request(&self, request: SampleRequest) -> bool {
        if request.regions.is_empty() {
            return false;
        }
        self.requests
            .try_send(SamplerCommand::Sample(request))
            .is_ok()
    }

    pub(super) fn request_system_appearance(&self) -> bool {
        self.requests
            .try_send(SamplerCommand::ReadSystemAppearance)
            .is_ok()
    }

    pub(super) fn release_buffer(&self) {
        let _ = self.requests.try_send(SamplerCommand::ReleaseBuffer);
    }

    pub(super) fn poll(&self) -> Vec<SamplerEvent> {
        let mut out = Vec::new();
        while let Ok(item) = self.results.try_recv() {
            out.push(item);
        }
        out
    }
}

#[derive(Default)]
struct GdiCaptureBuffer {
    memory_dc: HDC,
    bitmap: HBITMAP,
    original_bitmap: HGDIOBJ,
    bits: *mut c_void,
    width: i32,
    height: i32,
}

impl Drop for GdiCaptureBuffer {
    fn drop(&mut self) {
        self.release();
    }
}

fn next_buffer_dimensions(cur_w: i32, cur_h: i32, req_w: i32, req_h: i32) -> (i32, i32) {
    let max_w = cur_w.max(req_w);
    let max_h = cur_h.max(req_h);
    if i64::from(max_w) * i64::from(max_h) * 4 <= MAX_BUFFER_BYTES {
        (max_w, max_h)
    } else {
        (req_w, req_h)
    }
}

impl GdiCaptureBuffer {
    fn is_allocated(&self) -> bool {
        !self.memory_dc.is_invalid() || !self.bitmap.is_invalid()
    }

    fn release(&mut self) {
        // SAFETY: 仅在后台采样线程独占并按逆序归还 GDI 对象句柄。
        unsafe {
            if !self.memory_dc.is_invalid() && !self.original_bitmap.is_invalid() {
                let _ = SelectObject(self.memory_dc, self.original_bitmap);
                self.original_bitmap = HGDIOBJ::default();
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                self.bitmap = HBITMAP::default();
            }
            if !self.memory_dc.is_invalid() {
                let _ = DeleteDC(self.memory_dc);
                self.memory_dc = HDC::default();
            }
        }
        self.bits = std::ptr::null_mut();
        self.width = 0;
        self.height = 0;
    }

    fn ensure_buffer(&mut self, screen_dc: HDC, width: i32, height: i32) -> bool {
        if !self.bitmap.is_invalid()
            && !self.bits.is_null()
            && self.width >= width
            && self.height >= height
        {
            return true;
        }
        let (alloc_w, alloc_h) = next_buffer_dimensions(self.width, self.height, width, height);
        self.release();
        // SAFETY: 后台线程为屏幕 DC 创建兼容内存 DC 与顶行优先 32bpp DIBSection。
        unsafe {
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                return false;
            }
            self.memory_dc = mem_dc;
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: alloc_w,
                    biHeight: -alloc_h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(
                Some(screen_dc),
                &raw const info,
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            ) else {
                self.release();
                return false;
            };
            if bmp.is_invalid() || bits.is_null() {
                if !bmp.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(bmp.0));
                }
                self.release();
                return false;
            }
            self.bitmap = bmp;
            self.bits = bits;
            let prev = SelectObject(self.memory_dc, HGDIOBJ(self.bitmap.0));
            if prev.is_invalid() || prev.0 as isize == -1 {
                self.release();
                return false;
            }
            self.original_bitmap = prev;
            self.width = alloc_w;
            self.height = alloc_h;
            true
        }
    }

    fn sample_rect(&mut self, requested: RECT, out: &mut Vec<[u8; 3]>) {
        if requested.right <= requested.left || requested.bottom <= requested.top {
            return;
        }
        // SAFETY: 查询虚拟桌面边界（只读整数返回值）。
        let (v_left, v_top, v_width, v_height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        if v_width <= 0 || v_height <= 0 {
            return;
        }
        let left = requested.left.max(v_left);
        let top = requested.top.max(v_top);
        let right = (i64::from(requested.right)).min(i64::from(v_left) + i64::from(v_width));
        let bottom = (i64::from(requested.bottom)).min(i64::from(v_top) + i64::from(v_height));
        let width_i64 = right - i64::from(left);
        let height_i64 = bottom - i64::from(top);
        if width_i64 <= 0 || height_i64 <= 0 || width_i64 * height_i64 * 4 > MAX_BUFFER_BYTES {
            return;
        }
        let width = width_i64 as i32;
        let height = height_i64 as i32;

        // SAFETY: 读取桌面 DC 并在使用后立即 ReleaseDC。
        let screen_dc = unsafe { GetDC(None) };
        if screen_dc.is_invalid() {
            return;
        }
        let ok = self.ensure_buffer(screen_dc, width, height)
            // SAFETY: 源与目标矩形均已夹取到虚拟屏幕与 DIB 尺寸内。
            && unsafe {
                BitBlt(
                    self.memory_dc,
                    0,
                    0,
                    width,
                    height,
                    Some(screen_dc),
                    left,
                    top,
                    SRCCOPY,
                )
                .is_ok()
                    && GdiFlush().as_bool()
            };
        // SAFETY: 与上方成功的 GetDC(None) 配对释放。
        unsafe {
            let _ = ReleaseDC(None, screen_dc);
        }
        if !ok || self.bits.is_null() || self.width < width || self.height < height {
            return;
        }

        let stride = self.width as usize;
        let total_px = stride * (self.height as usize);
        // SAFETY: `self.bits` 由成功的 CreateDIBSection 分配，大小为 self.width * self.height 个 u32 (BGRx)。
        let pixels = unsafe { std::slice::from_raw_parts(self.bits.cast::<u32>(), total_px) };
        for row in 0..VERTICAL_SAMPLES {
            let y = ((2 * row + 1) * height as usize) / (2 * VERTICAL_SAMPLES);
            for col in 0..HORIZONTAL_SAMPLES {
                let x = ((2 * col + 1) * width as usize) / (2 * HORIZONTAL_SAMPLES);
                let pixel = pixels[y * stride + x];
                out.push([(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn luminance_decision_handles_empty_hysteresis_and_mixed_samples() {
        assert_eq!(resolve_luminance_decision(&[], None), None);
        assert_eq!(
            resolve_luminance_decision(&[[24, 28, 38]; 10], None),
            Some(false)
        );
        assert_eq!(
            resolve_luminance_decision(&[[238, 242, 248]; 10], None),
            Some(true)
        );
        // 明确深/浅底下的稳定保持与反转判定。
        assert_eq!(
            resolve_luminance_decision(&[[238, 242, 248]; 10], Some(true)),
            Some(true)
        );
        assert_eq!(
            resolve_luminance_decision(&[[24, 28, 38]; 10], Some(true)),
            Some(false)
        );
        assert_eq!(
            resolve_luminance_decision(&[[24, 28, 38]; 10], Some(false)),
            Some(false)
        );
        assert_eq!(
            resolve_luminance_decision(&[[238, 242, 248]; 10], Some(false)),
            Some(true)
        );

        // 阈值 0.28（sRGB ~145）±0.04 滞回带（0.24 / 0.32）不抖动；中暗蓝/紫任务栏保持深色（白字）。
        let near_mid = [[145, 145, 145]; 10];
        assert_eq!(
            resolve_luminance_decision(&near_mid, Some(false)),
            Some(false)
        );
        assert_eq!(
            resolve_luminance_decision(&near_mid, Some(true)),
            Some(true)
        );
        // 中暗蓝紫（relative_luminance ~0.18–0.21）新采样应判深色而非浅色。
        assert_eq!(
            resolve_luminance_decision(&[[105, 118, 178]; 10], None),
            Some(false)
        );
        assert_eq!(
            resolve_luminance_decision(&[[122, 102, 168]; 10], None),
            Some(false)
        );
        // 明确越过 0.32（sRGB 160 ≈ 0.35）后切换为浅色。
        let bright = [[160, 160, 160]; 10];
        assert_eq!(resolve_luminance_decision(&bright, Some(false)), Some(true));
        // 低于 0.24（sRGB 130 ≈ 0.22）后切回深色。
        let dark_mid = [[130, 130, 130]; 10];
        assert_eq!(
            resolve_luminance_decision(&dark_mid, Some(true)),
            Some(false)
        );

        // 明显混合暗/亮像素时保持上一决定。
        let mut mixed = vec![[10, 10, 10]; 5];
        mixed.extend(vec![[245, 245, 245]; 5]);
        assert_eq!(resolve_luminance_decision(&mixed, Some(false)), Some(false));
        assert_eq!(resolve_luminance_decision(&mixed, Some(true)), Some(true));
    }

    #[test]
    fn sample_regions_prefer_near_body_edges_then_margin_bands_then_center() {
        let tb = rect(0, 1032, 1920, 1080);
        let body = rect(120, 1036, 480, 1076);
        let safe = [
            Span {
                start: 100,
                end: 640,
            },
            Span {
                start: 1400,
                end: 1700,
            },
        ];
        // 远端安全空白（1400..1700）不应误导媒体栏；仅取紧贴媒体栏左右近缘的条带。
        let regions = sample_regions(tb, Some(body), &safe, false, 96);
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].left, body.right + BODY_GUARD_MARGIN_PX);
        assert_eq!(regions[1].right, body.left - BODY_GUARD_MARGIN_PX);
        for r in &regions {
            assert!(r.top > tb.top && r.bottom < tb.bottom);
            assert!(r.right - r.left <= MAX_SAFE_STRIP_LENGTH_PX);
            assert!(r.right < 1400);
        }

        // 无安全空白可用时回退到宿主上下外缘薄带。
        let tight_safe = [Span {
            start: 120,
            end: 480,
        }];
        let bands = sample_regions(tb, Some(body), &tight_safe, false, 144);
        assert_eq!(bands.len(), 2);
        assert!(bands[0].bottom <= body.top);
        assert!(bands[1].top >= body.bottom);

        // 无宿主矩形时取任务栏居中区域。
        let center = sample_regions(tb, None, &[], false, 96);
        assert_eq!(center.len(), 1);
        assert!(center[0].left >= tb.left && center[0].right <= tb.right);
    }

    #[test]
    fn buffer_dimensions_reuse_high_water_mark_within_limit() {
        assert_eq!(next_buffer_dimensions(0, 0, 160, 28), (160, 28));
        assert_eq!(next_buffer_dimensions(160, 28, 96, 28), (160, 28));
        assert_eq!(next_buffer_dimensions(160, 28, 40, 140), (160, 140));
        // 合并宽高超 MAX_BUFFER_BYTES（1 MiB）时回退至请求尺寸。
        assert_eq!(next_buffer_dimensions(1024, 64, 64, 512), (64, 512));
        assert_eq!(next_buffer_dimensions(4096, 8, 8, 4096), (8, 4096));
    }

    #[test]
    fn adaptive_scheduler_is_idle_at_rest_and_skips_when_suppressed() {
        let now = Instant::now();
        let mut scheduler = AdaptiveSampleScheduler::default();
        assert_eq!(scheduler.next_due(true, false), None);
        assert!(!scheduler.take_due(now, true, false));

        scheduler.on_trigger(SampleTrigger::Immediate, now);
        assert_eq!(scheduler.next_due(false, false), None);
        assert_eq!(scheduler.next_due(true, true), None);
        assert!(!scheduler.take_due(now + EVENT_DEBOUNCE, false, false));
        assert!(!scheduler.take_due(now + EVENT_DEBOUNCE, true, true));
        assert_eq!(scheduler.next_due(true, false), Some(now));
        assert!(scheduler.take_due(now, true, false));
        assert_eq!(scheduler.next_due(true, false), None);
    }

    #[test]
    fn adaptive_scheduler_debounces_window_state_and_settles_theme_once() {
        let t0 = Instant::now();
        let mut scheduler = AdaptiveSampleScheduler::default();

        // 连续窗口事件防抖至最后一次触发后 25ms，并在 160ms 后补采一次以覆盖窗口动画过渡。
        scheduler.on_trigger(SampleTrigger::WindowState, t0);
        scheduler.on_trigger(SampleTrigger::WindowState, t0 + Duration::from_millis(15));
        let expected = t0 + Duration::from_millis(15) + EVENT_DEBOUNCE;
        let window_settle = t0 + Duration::from_millis(15) + WINDOW_SETTLE_DELAY;
        assert_eq!(scheduler.next_due(true, false), Some(expected));
        assert!(!scheduler.take_due(t0 + EVENT_DEBOUNCE, true, false));
        assert!(scheduler.take_due(expected, true, false));
        assert_eq!(scheduler.next_due(true, false), Some(window_settle));
        assert!(scheduler.take_due(window_settle, true, false));
        assert_eq!(scheduler.next_due(true, false), None);

        // 主题/壁纸变化：25ms 首次触发，180ms 补采一次，之后永久静默。
        let t1 = t0 + Duration::from_secs(1);
        scheduler.on_trigger(SampleTrigger::ThemeOrWallpaper, t1);
        assert_eq!(scheduler.next_due(true, false), Some(t1 + EVENT_DEBOUNCE));
        assert!(scheduler.take_due(t1 + EVENT_DEBOUNCE, true, false));
        assert_eq!(
            scheduler.next_due(true, false),
            Some(t1 + THEME_SETTLE_DELAY)
        );
        assert!(!scheduler.take_due(
            t1 + THEME_SETTLE_DELAY - Duration::from_millis(1),
            true,
            false
        ));
        assert!(scheduler.take_due(t1 + THEME_SETTLE_DELAY, true, false));
        assert_eq!(scheduler.next_due(true, false), None);

        // Immediate 触发不会被后续 WindowState 推迟。
        let t2 = t1 + Duration::from_secs(1);
        scheduler.on_trigger(SampleTrigger::Immediate, t2);
        scheduler.on_trigger(SampleTrigger::WindowState, t2 + Duration::from_millis(10));
        assert_eq!(scheduler.next_due(true, false), Some(t2));

        scheduler.clear();
        assert_eq!(scheduler.next_due(true, false), None);
    }

    #[test]
    fn hover_bar_sample_regions_handle_hidden_interior_and_visible_outer_strip() {
        use super::super::hover_bar::TaskbarEdge;

        assert!(
            hover_bar_sample_regions(rect(10, 10, 10, 50), false, TaskbarEdge::Bottom, 96)
                .is_empty()
        );
        assert!(
            hover_bar_sample_regions(rect(10, 50, 100, 10), true, TaskbarEdge::Bottom, 96)
                .is_empty()
        );

        // 显示前采样目标内部；超大矩形安全夹取至 MAX_BUFFER_BYTES 且保持 >= 1x1。
        let normal = rect(400, 980, 680, 1024);
        assert_eq!(
            hover_bar_sample_regions(normal, false, TaskbarEdge::Bottom, 96),
            vec![normal]
        );
        let huge = rect(0, 0, 2000, 2000);
        let clamped = hover_bar_sample_regions(huge, false, TaskbarEdge::Bottom, 96);
        assert_eq!(clamped.len(), 1);
        let c = clamped[0];
        let cw = i64::from(c.right) - i64::from(c.left);
        let ch = i64::from(c.bottom) - i64::from(c.top);
        assert!(cw >= 1 && ch >= 1 && cw * ch * 4 <= MAX_BUFFER_BYTES);
        assert!(
            c.left >= huge.left
                && c.top >= huge.top
                && c.right <= huge.right
                && c.bottom <= huge.bottom
        );

        // 显示中采样远离任务栏一侧，且与目标矩形保留 6 * scale 保护间距、零重叠。
        let dpi = 144;
        let expected_margin = 9;
        let bottom_strip = hover_bar_sample_regions(normal, true, TaskbarEdge::Bottom, dpi);
        assert_eq!(bottom_strip.len(), 1);
        assert!(bottom_strip[0].bottom <= normal.top - expected_margin);
        assert!(bottom_strip[0].top < bottom_strip[0].bottom);

        let top_strip = hover_bar_sample_regions(normal, true, TaskbarEdge::Top, dpi);
        assert_eq!(top_strip.len(), 1);
        assert!(top_strip[0].top >= normal.bottom + expected_margin);
        assert!(top_strip[0].top < top_strip[0].bottom);

        let left_strip = hover_bar_sample_regions(normal, true, TaskbarEdge::Left, dpi);
        assert_eq!(left_strip.len(), 1);
        assert!(left_strip[0].left >= normal.right + expected_margin);
        assert!(left_strip[0].left < left_strip[0].right);

        let right_strip = hover_bar_sample_regions(normal, true, TaskbarEdge::Right, dpi);
        assert_eq!(right_strip.len(), 1);
        assert!(right_strip[0].right <= normal.left - expected_margin);
        assert!(right_strip[0].left < right_strip[0].right);
    }

    #[test]
    fn adaptive_luminance_state_tracks_multi_surface_keys_and_hover_fallback() {
        let mut state = AdaptiveLuminanceState::default();
        let now = Instant::now();
        let tb1 = SurfaceSampleKey::Taskbar(101);
        let tb2 = SurfaceSampleKey::Taskbar(202);
        let ov = SurfaceSampleKey::Overlay(1);

        state.trigger(tb1, SampleTrigger::WindowState, now);
        state.trigger(tb2, SampleTrigger::Immediate, now);
        state.trigger(ov, SampleTrigger::ThemeOrWallpaper, now);
        assert_eq!(state.next_due(tb1, true, false), Some(now + EVENT_DEBOUNCE));
        assert_eq!(state.next_due(tb2, true, false), Some(now));
        assert_eq!(state.next_due(ov, true, false), Some(now + EVENT_DEBOUNCE));

        // 栏外控制条首帧在自身无缓存时零延迟继承当前任务栏亮度，异步精校后优先使用自身结果。
        state.apply_outcome(SampleOutcome {
            key: tb1,
            generation: 1,
            is_light: Some(true),
            median_luminance: Some(0.82),
        });
        assert_eq!(
            state.fallback_is_light(SurfaceSampleKey::HoverBar, Some(101)),
            Some(true)
        );
        assert_eq!(
            state.fallback_is_light(SurfaceSampleKey::HoverBar, None),
            Some(true)
        );

        state.apply_outcome(SampleOutcome {
            key: SurfaceSampleKey::HoverBar,
            generation: 0,
            is_light: Some(false),
            median_luminance: Some(0.14),
        });
        assert_eq!(
            state.fallback_is_light(SurfaceSampleKey::HoverBar, Some(101)),
            Some(false)
        );

        // 移除过期任务栏键时不误删 HoverBar 与 Overlay。
        state.retain_taskbars(&[101]);
        assert_eq!(state.cached_is_light(tb1), Some(true));
        assert_eq!(state.next_due(tb2, true, false), None);
        assert_eq!(
            state.cached_is_light(SurfaceSampleKey::HoverBar),
            Some(false)
        );
        assert_eq!(state.next_due(ov, true, false), Some(now + EVENT_DEBOUNCE));

        state.clear_all();
        assert_eq!(state.cached_is_light(tb1), None);
        assert_eq!(
            state.fallback_is_light(SurfaceSampleKey::HoverBar, Some(101)),
            None
        );
    }
}
