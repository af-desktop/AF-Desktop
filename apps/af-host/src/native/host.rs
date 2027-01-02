use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    rc::Rc,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use af_audio::spectrum::{
    DEFAULT_BANDS as DEFAULT_SPECTRUM_BANDS, MAX_BANDS as MAX_SPECTRUM_BANDS,
};
use af_components::Unit;
use af_contract::settings::{
    AppearanceSettings, CoverProgressMode, HoverControlsMode, MediaBarVisualSettings, MetricKind,
    MetricsLayoutMode, TaskbarPlacementMode,
};
use af_motion::{
    Easing, FrameRequest, MotionClock, MotionPolicy, PlaybackClock, Spring, SpringSpec, Tween,
};
use af_render::{FontFamily, Rect as DipRect};
use af_skin::Skin;
use af_taskbar::{
    Acceptance, Identity, Island, Layout, Probe, Span,
    edit::Edit,
    motion::{ScreenRect, TaskbarMotionState, can_reuse_placement, observe_motion},
    synthetic_islands,
};
use af_widgets::{
    LyricView, MarqueeState, MetricItemKind, MetricSample, SpectrumState, TaskbarLyricTune,
    measure_text_width_dip,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::WindowsAndMessaging::*,
    },
    core::HSTRING,
};

use super::{
    controls,
    gpu_context::{PresentOutcome, SharedGpuContext},
    media, preferences, quick_launch, render,
    win32::{Inbox, animations_enabled, geometry, monitor_bounds},
};
use crate::presentation::{self, Rect, View};

const MAX_METRIC_HISTORY: usize = 32;
const COVER_ZOOM_DURATION_SECS: f32 = 0.12;
const HOVER_ZONE_DURATION_SECS: f32 = 0.11;
const MEDIA_PRESENCE_DURATION_SECS: f32 = 0.18;
const INLINE_BLUR_DURATION_SECS: f32 = 0.14;
const INLINE_BLUR_LEAVE_DEBOUNCE: Duration = Duration::from_millis(160);
const AUTO_WIDTH_SPRING_SPEC: SpringSpec = SpringSpec::new(180.0, 27.0, 1.0);
const AUTO_WIDTH_MEDIA_TRANSITION_SPEC: SpringSpec = SpringSpec::taskbar_restrained();
const AUTO_WIDTH_DEADZONE_DIP: f32 = 24.0;
const AUTO_WIDTH_GROW_DEADZONE_DIP: f32 = 2.0;
const AUTO_WIDTH_HOVER_RESUME_DELAY: Duration = Duration::from_millis(300);
const AUTO_WIDTH_SLACK_DIP: f32 = 4.0;
const NO_MEDIA_QUICK_LAUNCH_SLOT_DIP: f32 = 30.0;
const TASKBAR_SPRING_POS_EPS: f32 = 0.35;
const TASKBAR_SPRING_VEL_EPS: f32 = 4.0;
const TASKBAR_SPRING_MAX_DT_S: f32 = 0.05;
const TRACKED_MAIN_MEMBERS: [&str; 8] = [
    "cover",
    "track_text",
    "lyrics",
    "spectrum",
    "metrics",
    "timer",
    "playback",
    "quick_launch",
];
const GIB_F64: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB_F64: f64 = 1024.0 * 1024.0;
const KIB_F64: f64 = 1024.0;
const PROCESS_MEM_SCALE_BYTES: f64 = 4.0 * GIB_F64;
const NETWORK_SCALE_BPS: f64 = 10.0 * MIB_F64;

pub(super) struct Drag {
    pub(super) edit: Edit,
    pub(super) id: String,
    pub(super) origin: POINT,
    pub(super) original: Span,
    pub(super) resize: bool,
    pub(super) resize_edge: Option<render::EditEdge>,
    pub(super) split: Option<String>,
    pub(super) reorder_index: Option<usize>,
    pub(super) started: bool,
    pub(super) valid: bool,
    pub(super) hud_text: Option<String>,
}

#[inline]
fn spring_within_taskbar_eps(spring: &Spring) -> bool {
    spring.target.is_finite()
        && spring.value.is_finite()
        && spring.velocity.is_finite()
        && (spring.value - spring.target).abs() < TASKBAR_SPRING_POS_EPS
        && spring.velocity.abs() < TASKBAR_SPRING_VEL_EPS
}

#[derive(Clone, Debug)]
struct IslandSpanSpring {
    start: Spring,
    end: Spring,
}

impl IslandSpanSpring {
    fn at(span: Span, policy: MotionPolicy) -> Self {
        let spec = SpringSpec::taskbar_restrained();
        Self {
            start: Spring::with_policy(spec, span.start as f32, span.start as f32, policy),
            end: Spring::with_policy(spec, span.end as f32, span.end as f32, policy),
        }
    }

    fn from_to(from: Span, to: Span, policy: MotionPolicy) -> Self {
        let spec = SpringSpec::taskbar_restrained();
        Self {
            start: Spring::with_policy(spec, from.start as f32, to.start as f32, policy),
            end: Spring::with_policy(spec, from.end as f32, to.end as f32, policy),
        }
    }

    fn set_target(&mut self, to: Span, policy: MotionPolicy) {
        self.start.policy = policy;
        self.end.policy = policy;
        self.start.set_target(to.start as f32);
        self.end.set_target(to.end as f32);
    }

    fn is_settled(&self) -> bool {
        spring_within_taskbar_eps(&self.start) && spring_within_taskbar_eps(&self.end)
    }

    fn step(&mut self, dt_s: f32, policy: MotionPolicy) -> bool {
        self.start.policy = policy;
        self.end.policy = policy;
        if policy == MotionPolicy::Reduced {
            self.start.snap_to(self.start.target);
            self.end.snap_to(self.end.target);
            return false;
        }
        self.start.step(dt_s);
        self.end.step(dt_s);
        if spring_within_taskbar_eps(&self.start) {
            self.start.snap_to(self.start.target);
        }
        if spring_within_taskbar_eps(&self.end) {
            self.end.snap_to(self.end.target);
        }
        !self.is_settled()
    }

    fn current_span(&self, safe: Span, target: Span) -> Span {
        if target.is_empty() {
            return target;
        }
        let raw_start = self.start.value.round() as i32;
        let raw_end = self.end.value.round() as i32;
        if safe.is_empty() {
            let start = raw_start;
            let end = raw_end.max(start + 1);
            return Span { start, end };
        }
        let start = raw_start.clamp(safe.start, safe.end.saturating_sub(1).max(safe.start));
        let min_end = (start + 1).min(safe.end);
        let end = raw_end.clamp(min_end, safe.end);
        Span { start, end }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct TaskbarLayoutAnimator {
    clock: MotionClock,
    springs: BTreeMap<String, IslandSpanSpring>,
    target: Option<Layout>,
    active: bool,
}

impl TaskbarLayoutAnimator {
    pub(super) fn reset(&mut self) {
        self.clock.reset();
        self.springs.clear();
        self.target = None;
        self.active = false;
    }

    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    pub(super) fn snap_to_layout(&mut self, layout: &Layout) {
        self.springs = layout
            .islands
            .iter()
            .map(|p| {
                (
                    p.id.clone(),
                    IslandSpanSpring::at(p.span, MotionPolicy::Standard),
                )
            })
            .collect();
        self.target = Some(layout.clone());
        self.active = false;
        self.clock.reset();
    }

    #[allow(dead_code)]
    pub(super) fn seed_from(&mut self, from: &Layout, policy: MotionPolicy) {
        self.springs = from
            .islands
            .iter()
            .map(|p| (p.id.clone(), IslandSpanSpring::at(p.span, policy)))
            .collect();
        self.target = Some(from.clone());
        self.active = false;
        self.clock.reset();
    }

    pub(super) fn update_target(
        &mut self,
        next: &Layout,
        from_hint: Option<&Layout>,
        policy: MotionPolicy,
        skip_transition: bool,
    ) {
        if skip_transition || policy == MotionPolicy::Reduced {
            self.snap_to_layout(next);
            return;
        }
        let same_identity_hint = from_hint.filter(|h| h.identity == next.identity);
        if same_identity_hint.is_none()
            && self
                .target
                .as_ref()
                .is_some_and(|t| t.identity != next.identity)
        {
            self.snap_to_layout(next);
            return;
        }
        let was_active = self.active;
        let mut next_springs = BTreeMap::new();
        if let Some(hint) = same_identity_hint {
            let main_span = hint.islands.iter().find(|i| i.id == "main").map(|i| i.span);
            for p in &next.islands {
                let from_span = hint
                    .islands
                    .iter()
                    .find(|i| i.id == p.id)
                    .map(|i| i.span)
                    .or(main_span)
                    .unwrap_or(p.span);
                next_springs.insert(
                    p.id.clone(),
                    IslandSpanSpring::from_to(from_span, p.span, policy),
                );
            }
        } else {
            for p in &next.islands {
                let spring = if let Some(mut existing) = self.springs.remove(&p.id) {
                    existing.set_target(p.span, policy);
                    existing
                } else {
                    IslandSpanSpring::at(p.span, policy)
                };
                next_springs.insert(p.id.clone(), spring);
            }
        }
        self.springs = next_springs;
        self.target = Some(next.clone());
        let any_active = self.springs.values().any(|s| !s.is_settled());
        self.active = any_active;
        if !any_active || !was_active {
            self.clock.reset();
        }
    }

    pub(super) fn step(&mut self, target: &Layout, now: Instant, policy: MotionPolicy) -> Layout {
        if !self.active || policy == MotionPolicy::Reduced {
            if policy == MotionPolicy::Reduced && self.active {
                self.snap_to_layout(target);
            }
            return target.clone();
        }
        if self
            .target
            .as_ref()
            .is_some_and(|t| t.identity != target.identity)
        {
            self.snap_to_layout(target);
            return target.clone();
        }
        let dt = self.clock.tick(now).clamp(0.0, TASKBAR_SPRING_MAX_DT_S);
        let mut any_active = false;
        for spring in self.springs.values_mut() {
            if spring.step(dt, policy) {
                any_active = true;
            }
        }
        let mut frame = target.clone();
        for island in &mut frame.islands {
            if let Some(spring) = self.springs.get(&island.id) {
                island.span = spring.current_span(island.safe, island.span);
            }
        }
        let mut overlaps = false;
        for i in 0..frame.islands.len() {
            let a = frame.islands[i].span;
            if a.is_empty() {
                continue;
            }
            for j in (i + 1)..frame.islands.len() {
                let b = frame.islands[j].span;
                if !b.is_empty() && a.start < b.end && b.start < a.end {
                    overlaps = true;
                    break;
                }
            }
            if overlaps {
                break;
            }
        }
        if overlaps {
            self.snap_to_layout(target);
            return target.clone();
        }
        if !any_active {
            self.snap_to_layout(target);
            return target.clone();
        }
        frame
    }
}

#[derive(Clone, Debug)]
struct OffsetSpring2D {
    x: Spring,
    y: Spring,
}

impl OffsetSpring2D {
    fn new(dx: i32, dy: i32, policy: MotionPolicy) -> Self {
        let spec = SpringSpec::taskbar_restrained();
        Self {
            x: Spring::with_policy(spec, dx as f32, 0.0, policy),
            y: Spring::with_policy(spec, dy as f32, 0.0, policy),
        }
    }

    fn is_settled(&self) -> bool {
        spring_within_taskbar_eps(&self.x) && spring_within_taskbar_eps(&self.y)
    }

    fn step(&mut self, dt_s: f32, policy: MotionPolicy) -> bool {
        self.x.policy = policy;
        self.y.policy = policy;
        if policy == MotionPolicy::Reduced {
            self.x.snap_to(0.0);
            self.y.snap_to(0.0);
            return false;
        }
        self.x.step(dt_s);
        self.y.step(dt_s);
        if spring_within_taskbar_eps(&self.x) {
            self.x.snap_to(0.0);
        }
        if spring_within_taskbar_eps(&self.y) {
            self.y.snap_to(0.0);
        }
        !self.is_settled()
    }

    fn offset_px(&self) -> (i32, i32) {
        (self.x.value.round() as i32, self.y.value.round() as i32)
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct BlockSlotAnimator {
    clock: MotionClock,
    pending_prev_positions: Option<BTreeMap<String, (i32, i32)>>,
    springs: BTreeMap<String, OffsetSpring2D>,
    active: bool,
}

impl BlockSlotAnimator {
    pub(super) fn reset(&mut self) {
        self.clock.reset();
        self.pending_prev_positions = None;
        self.springs.clear();
        self.active = false;
    }

    pub(super) fn clear_pending(&mut self) {
        self.pending_prev_positions = None;
    }

    #[allow(dead_code)]
    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    pub(super) fn capture_from_frame(&mut self, frame: &controls::Frame) {
        let mut snap = BTreeMap::new();
        for &member in &TRACKED_MAIN_MEMBERS {
            if let Some(rect) = frame.member_rect(member) {
                let (res_x, res_y) = self
                    .springs
                    .get(member)
                    .map_or((0, 0), OffsetSpring2D::offset_px);
                snap.insert(
                    member.to_owned(),
                    (rect.x.saturating_add(res_x), rect.y.saturating_add(res_y)),
                );
            }
        }
        self.pending_prev_positions = Some(snap);
    }

    pub(super) fn reconcile_with_frame(&mut self, frame: &controls::Frame, policy: MotionPolicy) {
        let Some(prev) = self.pending_prev_positions.take() else {
            return;
        };
        if policy == MotionPolicy::Reduced {
            self.springs.clear();
            self.active = false;
            self.clock.reset();
            return;
        }
        let was_active = self.active;
        let mut next_springs = BTreeMap::new();
        for &member in &TRACKED_MAIN_MEMBERS {
            let (Some(&(old_x, old_y)), Some(new_rect)) =
                (prev.get(member), frame.member_rect(member))
            else {
                continue;
            };
            let dx = old_x.saturating_sub(new_rect.x);
            let dy = old_y.saturating_sub(new_rect.y);
            if dx.abs() >= 1 || dy.abs() >= 1 {
                next_springs.insert(member.to_owned(), OffsetSpring2D::new(dx, dy, policy));
            }
        }
        self.springs = next_springs;
        self.active = !self.springs.is_empty();
        if !self.active || !was_active {
            self.clock.reset();
        }
    }

    pub(super) fn step(
        &mut self,
        now: Instant,
        policy: MotionPolicy,
    ) -> (render::BlockVisualOffsets, bool) {
        if !self.active {
            return (render::BlockVisualOffsets::default(), false);
        }
        if policy == MotionPolicy::Reduced {
            self.springs.clear();
            self.active = false;
            self.clock.reset();
            return (render::BlockVisualOffsets::default(), false);
        }
        let dt = self.clock.tick(now).clamp(0.0, TASKBAR_SPRING_MAX_DT_S);
        let mut any_active = false;
        self.springs.retain(|_, spring| {
            let moving = spring.step(dt, policy);
            if moving {
                any_active = true;
            }
            moving
        });
        let offsets = self.current_offsets();
        if !any_active || self.springs.is_empty() {
            self.springs.clear();
            self.active = false;
            self.clock.reset();
            return (render::BlockVisualOffsets::default(), false);
        }
        (offsets, true)
    }

    fn current_offsets(&self) -> render::BlockVisualOffsets {
        let off = |key: &str| {
            self.springs
                .get(key)
                .map_or((0, 0), OffsetSpring2D::offset_px)
        };
        render::BlockVisualOffsets {
            cover: off("cover"),
            text: off("track_text"),
            spectrum: off("spectrum"),
            metrics: off("metrics"),
            timer: off("timer"),
            playback: off("playback"),
            quick_launch: off("quick_launch"),
            lyrics: off("lyrics"),
        }
    }
}

fn clamp_views_thickness(views: &mut [View], layout: &Layout) {
    let dip = |n: u32| (n * layout.identity.dpi / 96) as i32;
    let cross = layout.identity.thickness_px;
    let thickness = (cross - dip(4))
        .max(1)
        .min(dip(if layout.identity.vertical { 56 } else { 44 }));
    for v in views {
        if layout.identity.vertical {
            v.body.x = (cross - thickness) / 2;
            v.body.w = thickness;
        } else {
            v.body.y = (cross - thickness) / 2;
            v.body.h = thickness;
        }
    }
}

fn merge_island_media_flags(
    main: Option<&controls::Visible>,
    detached: &[(String, controls::Visible)],
) -> (bool, bool, Option<Rect>) {
    let has_spectrum = main.is_some_and(|v| v.frame.spectrum.is_some())
        || detached.iter().any(|(_, v)| v.frame.spectrum.is_some());
    let has_metrics = main.is_some_and(|v| v.frame.metrics.is_some())
        || detached.iter().any(|(_, v)| v.frame.metrics.is_some());
    let any_lyrics = main
        .and_then(|v| v.frame.lyrics)
        .or_else(|| detached.iter().find_map(|(_, v)| v.frame.lyrics));
    (has_spectrum, has_metrics, any_lyrics)
}

fn restore_detached_visibles(
    live: Option<&mut LiveHost>,
    pending_detached: Vec<(String, controls::Visible)>,
) {
    if let Some(live) = live {
        live.detached_visibles = pending_detached;
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_detached_islands(
    views: &mut [View],
    active_view_ids: &mut Vec<String>,
    all_island_blocks: &[(String, Vec<af_components::Block>)],
    effective_song: Option<&Arc<media::Song>>,
    cover: Option<&media::DecodedCover>,
    layout: &Layout,
    frame_options: controls::FrameOptions,
    detached_options: controls::FrameOptions,
    prev_frame_options: Option<controls::FrameOptions>,
    old_detached: &mut Vec<(String, controls::Visible)>,
    serial: &mut u64,
    dirty: &mut bool,
) -> (Vec<(String, controls::Visible)>, bool, bool) {
    let mut out = Vec::new();
    let mut changed = false;
    let mut rebuilt = false;
    let options_match = prev_frame_options == Some(frame_options);
    for v in views.iter_mut().filter(|v| v.id != "main") {
        let Some((_, blocks)) = all_island_blocks.iter().find(|(id, _)| id == &v.id) else {
            continue;
        };
        let is_media_independent = blocks.iter().any(|b| {
            b.visible && matches!(b.unit, Unit::Timer | Unit::Metrics | Unit::QuickLaunch)
        });
        let island_song = if is_media_independent
            && blocks
                .iter()
                .filter(|b| b.visible)
                .all(|b| matches!(b.unit, Unit::Timer | Unit::Metrics | Unit::QuickLaunch))
        {
            None
        } else {
            effective_song
        };
        let composition = controls::Composition::new(blocks, island_song.is_some());
        let reuse_pos = old_detached.iter().position(|(id, existing)| {
            id == &v.id
                && existing.frame.slot == v.body
                && existing.composition == composition
                && options_match
                && match (&existing.song, island_song) {
                    (Some(old), Some(new)) => Arc::ptr_eq(old, new) || old.same_visible_chrome(new),
                    (None, None) => true,
                    _ => false,
                }
        });
        if let Some(pos) = reuse_pos {
            let (id, mut existing) = old_detached.remove(pos);
            let cover_changed = match (&existing.cover, cover) {
                (Some(a), Some(b)) => !a.ptr_eq(b),
                (None, None) => false,
                _ => true,
            };
            if cover_changed {
                existing.cover = cover.cloned();
                *dirty = true;
            }
            if let (Some(old), Some(new)) = (&existing.song, island_song)
                && !Arc::ptr_eq(old, new)
            {
                existing.song = Some(Arc::clone(new));
            }
            v.body = existing.frame.body;
            active_view_ids.push(id.clone());
            out.push((id, existing));
        } else if let Some(frame) = controls::Frame::new_with_options(
            v.body,
            layout.identity.vertical,
            layout.identity.dpi,
            island_song.map(Arc::as_ref),
            &composition,
            detached_options,
        ) {
            v.body = frame.body;
            let first_button = *serial + 3;
            *serial += frame.buttons.len() as u64;
            let vis = controls::Visible::new(
                frame,
                composition,
                island_song.cloned(),
                cover.cloned(),
                first_button,
            );
            out.push((v.id.clone(), vis));
            active_view_ids.push(v.id.clone());
            changed = true;
            rebuilt = true;
        }
    }
    (out, changed, rebuilt)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct AutoWidthDamper {
    spring: Spring,
    initialized: bool,
    active_target_dip: f32,
    frozen: bool,
    freeze_until: Option<Instant>,
}

impl Default for AutoWidthDamper {
    fn default() -> Self {
        Self {
            spring: Spring::at(AUTO_WIDTH_SPRING_SPEC, 0.0),
            initialized: false,
            active_target_dip: 0.0,
            frozen: false,
            freeze_until: None,
        }
    }
}

impl AutoWidthDamper {
    pub(super) fn reset(&mut self) {
        self.spring = Spring::at(AUTO_WIDTH_SPRING_SPEC, 0.0);
        self.initialized = false;
        self.active_target_dip = 0.0;
        self.frozen = false;
        self.freeze_until = None;
    }

    pub(super) fn is_settled(&self) -> bool {
        !self.initialized || self.spring.is_settled()
    }

    pub(super) fn current_dip(&self) -> Option<f64> {
        self.initialized
            .then(|| f64::from(self.spring.value.round()))
    }

    #[cfg(test)]
    pub(super) fn update(
        &mut self,
        raw_target_dip: f32,
        min_dip: f32,
        max_dip: f32,
        dt_s: f32,
        reduced_motion: bool,
    ) -> (f64, bool) {
        let (dip, animating, _) = self.update_with_hover(
            raw_target_dip,
            min_dip,
            max_dip,
            dt_s,
            reduced_motion,
            false,
            Instant::now(),
        );
        (dip, animating)
    }

    /// 指针悬停于媒体栏或栏外控制条期间冻结宽度与坐标，离开约 300ms 后再恢复平滑伸缩；
    /// 增宽采用极小阈值（2 DIP）避免双行歌词/曲目被省略号截断，缩窄采用 24 DIP 迟滞带抑制微抖。
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_with_hover(
        &mut self,
        raw_target_dip: f32,
        min_dip: f32,
        max_dip: f32,
        dt_s: f32,
        reduced_motion: bool,
        pointer_hovering: bool,
        now: Instant,
    ) -> (f64, bool, Option<Instant>) {
        self.update_with_options(
            raw_target_dip,
            min_dip,
            max_dip,
            dt_s,
            reduced_motion,
            pointer_hovering,
            now,
            false,
            AUTO_WIDTH_SPRING_SPEC,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_with_options(
        &mut self,
        raw_target_dip: f32,
        min_dip: f32,
        max_dip: f32,
        dt_s: f32,
        reduced_motion: bool,
        pointer_hovering: bool,
        now: Instant,
        immediate_retarget: bool,
        spring_spec: SpringSpec,
    ) -> (f64, bool, Option<Instant>) {
        self.spring.spec = spring_spec;
        let (lo, hi) = if min_dip <= max_dip {
            (min_dip, max_dip)
        } else {
            (max_dip, min_dip)
        };
        let safe_lo = if lo.is_finite() { lo } else { 0.0 };
        let safe_hi = if hi.is_finite() { hi } else { safe_lo };
        let target = if raw_target_dip.is_finite() {
            raw_target_dip
        } else if self.initialized {
            self.active_target_dip
        } else {
            safe_lo
        };
        let clamped = target.clamp(safe_lo, safe_hi);
        self.spring.policy = if reduced_motion {
            MotionPolicy::Reduced
        } else {
            MotionPolicy::Standard
        };
        if !self.initialized {
            self.spring.snap_to(clamped);
            self.active_target_dip = clamped;
            self.initialized = true;
            if pointer_hovering {
                self.frozen = true;
                self.freeze_until = None;
            }
            return (
                self.current_dip()
                    .unwrap_or_else(|| f64::from(clamped.round())),
                false,
                None,
            );
        }

        if pointer_hovering {
            self.frozen = true;
            self.freeze_until = None;
            self.spring.velocity = 0.0;
            self.active_target_dip = self.spring.value;
            self.spring.set_target(self.spring.value);
            return (
                self.current_dip()
                    .unwrap_or_else(|| f64::from(self.active_target_dip.round())),
                false,
                None,
            );
        }

        if self.frozen {
            let deadline = *self
                .freeze_until
                .get_or_insert(now + AUTO_WIDTH_HOVER_RESUME_DELAY);
            if now < deadline {
                return (
                    self.current_dip()
                        .unwrap_or_else(|| f64::from(self.active_target_dip.round())),
                    false,
                    Some(deadline),
                );
            }
            self.frozen = false;
            self.freeze_until = None;
        }

        let delta = (clamped - self.active_target_dip).abs();
        let growing = clamped > self.active_target_dip;
        let deadzone = if immediate_retarget {
            0.5
        } else if growing {
            AUTO_WIDTH_GROW_DEADZONE_DIP
        } else {
            AUTO_WIDTH_DEADZONE_DIP
        };
        let at_bound = clamped == safe_lo || clamped == safe_hi;
        if delta >= deadzone || (at_bound && delta >= 0.5) {
            self.active_target_dip = clamped;
            self.spring.set_target(clamped);
        }
        if reduced_motion {
            self.spring.snap_to(self.active_target_dip);
        } else {
            self.spring.step(dt_s);
            if self.spring.is_settled() {
                self.spring.snap_to(self.active_target_dip);
            }
        }
        (
            self.current_dip()
                .unwrap_or_else(|| f64::from(clamped.round())),
            !self.is_settled(),
            None,
        )
    }
}

pub(super) struct AutoWidthArgs<'a> {
    pub(super) has_song: bool,
    pub(super) vertical: bool,
    pub(super) cross_dip: f32,
    pub(super) bottom_progress: bool,
    pub(super) hide_playback_buttons: bool,
    pub(super) button_dip: f32,
    pub(super) button_gap_dip: f32,
    pub(super) inline_controls: bool,
    pub(super) cover_aspect: Option<f32>,
    pub(super) visible_units: &'a [Unit],
    pub(super) spectrum_pref_dip: f32,
    pub(super) metrics_pref_dip: f32,
    pub(super) showing_lyrics: bool,
    pub(super) lyric_content_width_dip: f32,
    pub(super) last_title_width_dip: f32,
    pub(super) lyrics_inner_pad_dip: f32,
    pub(super) text_inner_pad_dip: f32,
    pub(super) min_dip: f32,
    pub(super) max_dip: f32,
}

pub(super) fn compute_auto_width_dip(args: AutoWidthArgs<'_>) -> Option<f32> {
    if args.vertical {
        return None;
    }
    // 匹配 controls::Frame::new_with_options 的横向布局常量（底部进度条不再压缩主行高度）。
    let _ = args.bottom_progress;
    let pad_main = 2.0_f32;
    let gap = 3.0_f32;
    let effective_cross = args.cross_dip.max(12.0);
    let safe_button_dip = if args.button_dip.is_finite() {
        args.button_dip.max(0.0)
    } else {
        22.0
    };
    let button_size = safe_button_dip.min(effective_cross);
    let quick_launch_size = NO_MEDIA_QUICK_LAUNCH_SLOT_DIP.min(effective_cross);
    let mut widths_sum = 0.0_f32;
    let mut count = 0_usize;
    for unit in args.visible_units {
        match unit {
            Unit::Cover if args.has_song => {
                let aspect = args
                    .cover_aspect
                    .filter(|a| a.is_finite() && *a > 0.0)
                    .unwrap_or(1.0)
                    .clamp(0.75, 1.85);
                widths_sum += effective_cross * aspect;
                count += 1;
            }
            Unit::Playback if args.has_song => {
                if !args.hide_playback_buttons {
                    widths_sum += 3.0 * button_size;
                    count += 3;
                }
            }
            Unit::QuickLaunch if !args.has_song => {
                widths_sum += quick_launch_size;
                count += 1;
            }
            Unit::OutputDevice | Unit::InputDevice | Unit::AppVolume => {
                widths_sum += button_size;
                count += 1;
            }
            Unit::Queue if args.has_song => {
                widths_sum += button_size;
                count += 1;
            }
            Unit::Spectrum if args.has_song => {
                widths_sum += if args.spectrum_pref_dip.is_finite() {
                    args.spectrum_pref_dip.max(0.0)
                } else {
                    0.0
                };
                count += 1;
            }
            Unit::Metrics => {
                widths_sum += if args.metrics_pref_dip.is_finite() {
                    args.metrics_pref_dip.max(0.0)
                } else {
                    0.0
                };
                count += 1;
            }
            Unit::Timer => {
                widths_sum += 92.0;
                count += 1;
            }
            _ => {}
        }
    }
    if args.has_song {
        let has_track_text = args.visible_units.contains(&Unit::TrackText);
        let has_lyrics = args.visible_units.contains(&Unit::Lyrics);
        let lyric_w = if args.lyric_content_width_dip.is_finite() {
            args.lyric_content_width_dip.max(0.0).ceil()
        } else {
            0.0
        };
        let title_w = if args.last_title_width_dip.is_finite() {
            args.last_title_width_dip.max(0.0).ceil()
        } else {
            0.0
        };
        let lyrics_pad = if args.lyrics_inner_pad_dip.is_finite() {
            args.lyrics_inner_pad_dip.max(0.0)
        } else {
            0.0
        };
        let text_pad = if args.text_inner_pad_dip.is_finite() {
            args.text_inner_pad_dip.max(0.0)
        } else {
            0.0
        };
        let inline_min_dip = if args.inline_controls {
            controls::inline_controls_min_width_dip(safe_button_dip, args.button_gap_dip)
        } else {
            0.0
        };
        let text_min_dip = 60.0_f32.max(inline_min_dip);
        let lyrics_min_dip = 72.0_f32.max(inline_min_dip);
        if args.showing_lyrics && lyric_w > 0.0 {
            widths_sum += (lyric_w + 2.0 * lyrics_pad).max(text_min_dip);
            count += 1;
        } else if has_track_text {
            // 含歌词首帧未塑形时的曲目宽度回退（已取标题/歌手两行最大值）。
            widths_sum += (title_w + 2.0 * text_pad).max(text_min_dip);
            count += 1;
        } else if has_lyrics {
            widths_sum += (lyric_w + 2.0 * lyrics_pad).max(lyrics_min_dip);
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let total =
        2.0 * pad_main + widths_sum + gap * (count.saturating_sub(1) as f32) + AUTO_WIDTH_SLACK_DIP;
    let (lo, hi) = if args.min_dip <= args.max_dip {
        (args.min_dip, args.max_dip)
    } else {
        (args.max_dip, args.min_dip)
    };
    let safe_lo = if args.has_song {
        if lo.is_finite() { lo } else { 0.0 }
    } else {
        0.0
    };
    let safe_hi = if hi.is_finite() { hi } else { safe_lo };
    Some(total.clamp(safe_lo, safe_hi))
}

#[derive(Clone, PartialEq, Eq)]
struct SkinCacheKey {
    appearance: AppearanceSettings,
    media_accent: af_contract::settings::PluginAccentOverride,
    metrics_accent: af_contract::settings::PluginAccentOverride,
    timer_accent: af_contract::settings::PluginAccentOverride,
    system_light: bool,
    bg_luminance_pct: Option<u8>,
    system_transparency: bool,
    system_contrast: Option<([u8; 3], [u8; 3])>,
    system_accent: Option<af_skin::Rgba8>,
}

impl SkinCacheKey {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        appearance: &AppearanceSettings,
        media_accent: &af_contract::settings::PluginAccentOverride,
        metrics_accent: &af_contract::settings::PluginAccentOverride,
        timer_accent: &af_contract::settings::PluginAccentOverride,
        system_light: bool,
        bg_luminance_pct: Option<u8>,
        system_transparency: bool,
        system_contrast: Option<([u8; 3], [u8; 3])>,
        system_accent: Option<af_skin::Rgba8>,
    ) -> bool {
        self.system_light == system_light
            && self.bg_luminance_pct == bg_luminance_pct
            && self.system_transparency == system_transparency
            && self.system_contrast == system_contrast
            && self.system_accent == system_accent
            && self.media_accent == *media_accent
            && self.metrics_accent == *metrics_accent
            && self.timer_accent == *timer_accent
            && self.appearance == *appearance
    }
}

#[derive(Clone, PartialEq, Eq)]
struct TitleWidthKey {
    title: String,
    artist: String,
    text_layout: af_contract::settings::TextLayoutMode,
    font_family: String,
    font_weight: u16,
    text_scale_percent: u8,
    theme: String,
}

impl TitleWidthKey {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        title: &str,
        artist: &str,
        text_layout: af_contract::settings::TextLayoutMode,
        font_family: &str,
        font_weight: u16,
        text_scale_percent: u8,
        theme: &str,
    ) -> bool {
        self.font_weight == font_weight
            && self.text_scale_percent == text_scale_percent
            && self.text_layout == text_layout
            && self.title == title
            && self.artist == artist
            && self.font_family == font_family
            && self.theme == theme
    }
}

/// 测量曲目文字主行宽度（供跑马灯）及自动宽所需的整体内容宽度（双行模式取 `max(标题, 歌手)`，单行取合排宽）。
#[allow(clippy::too_many_arguments)]
pub(super) fn measure_track_text_widths_dip(
    fonts: &mut af_render::FontSystem,
    title: &str,
    artist: &str,
    text_layout: af_contract::settings::TextLayoutMode,
    primary_dip: f32,
    secondary_dip: f32,
    weight: u16,
    regular_weight: u16,
    family: FontFamily<'_>,
) -> (f32, f32) {
    let title_w = if title.is_empty() {
        0.0
    } else {
        measure_text_width_dip(fonts, title, primary_dip, weight, family)
    };
    let track_w = match text_layout {
        af_contract::settings::TextLayoutMode::SingleLine => {
            if artist.is_empty() {
                title_w
            } else if title.is_empty() {
                measure_text_width_dip(fonts, artist, primary_dip, weight, family)
            } else {
                let combined = format!("{title} - {artist}");
                measure_text_width_dip(fonts, &combined, primary_dip, weight, family)
            }
        }
        af_contract::settings::TextLayoutMode::TwoLineAdaptive
        | af_contract::settings::TextLayoutMode::TwoLineCenter => {
            let artist_w = if artist.is_empty() {
                0.0
            } else {
                measure_text_width_dip(fonts, artist, secondary_dip, regular_weight, family)
            };
            title_w.max(artist_w)
        }
    };
    (title_w, track_w)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlaybackSyncKey {
    instance_id: String,
    key: String,
    generation: u64,
    source_id: String,
    title: String,
    artist: String,
    playing: bool,
    timeline: Option<af_contract::media::Timeline>,
}

impl PlaybackSyncKey {
    fn from_song(song: &media::Song) -> Self {
        let target = song.target();
        Self {
            instance_id: target.instance_id,
            key: target.key,
            generation: target.generation,
            source_id: song.source_id().to_owned(),
            title: song.title.clone(),
            artist: song.artist.clone(),
            playing: song.playing,
            timeline: song.timeline,
        }
    }
}

#[derive(Clone, PartialEq)]
struct LiveRenderKey {
    appearance: AppearanceSettings,
    media_bar: MediaBarVisualSettings,
    hovered_island_id: Option<String>,
    hovered_cover: bool,
    hovered_zone: controls::HitZone,
    hover_zone_q: u8,
    media_presence_q: u8,
    cover_hover_zoom_q: u8,
    inline_blur_q: u8,
    hovered_inline_button: Option<usize>,
    pressed_inline_button: Option<usize>,
    hovered_bar: bool,
    hovered_button: Option<usize>,
    pressed_button: Option<usize>,
    edit_mode: bool,
    progress_milli: Option<u32>,
    lyric_active_index: Option<usize>,
    quick_launch_selected: Option<String>,
    metric_cycle_index: usize,
    last_metric_at_ms: Option<u64>,
    playing: bool,
    showing_lyrics: bool,
}

impl LiveRenderKey {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        appearance: &AppearanceSettings,
        media_bar: &MediaBarVisualSettings,
        hovered_island_id: Option<&str>,
        hovered_cover: bool,
        hovered_zone: controls::HitZone,
        hover_zone_q: u8,
        media_presence_q: u8,
        cover_hover_zoom_q: u8,
        inline_blur_q: u8,
        hovered_inline_button: Option<usize>,
        pressed_inline_button: Option<usize>,
        hovered_bar: bool,
        hovered_button: Option<usize>,
        pressed_button: Option<usize>,
        edit_mode: bool,
        progress_milli: Option<u32>,
        lyric_active_index: Option<usize>,
        quick_launch_selected: Option<&str>,
        metric_cycle_index: usize,
        last_metric_at_ms: Option<u64>,
        playing: bool,
        showing_lyrics: bool,
    ) -> bool {
        self.hovered_island_id.as_deref() == hovered_island_id
            && self.hovered_cover == hovered_cover
            && self.hovered_zone == hovered_zone
            && self.hover_zone_q == hover_zone_q
            && self.media_presence_q == media_presence_q
            && self.cover_hover_zoom_q == cover_hover_zoom_q
            && self.inline_blur_q == inline_blur_q
            && self.hovered_inline_button == hovered_inline_button
            && self.pressed_inline_button == pressed_inline_button
            && self.hovered_bar == hovered_bar
            && self.hovered_button == hovered_button
            && self.pressed_button == pressed_button
            && self.edit_mode == edit_mode
            && self.progress_milli == progress_milli
            && self.lyric_active_index == lyric_active_index
            && self.metric_cycle_index == metric_cycle_index
            && self.last_metric_at_ms == last_metric_at_ms
            && self.playing == playing
            && self.showing_lyrics == showing_lyrics
            && self.quick_launch_selected.as_deref() == quick_launch_selected
            && self.appearance == *appearance
            && self.media_bar == *media_bar
    }
}

pub(super) struct LiveHost {
    pub(super) visible: Option<controls::Visible>,
    pub(super) detached_visibles: Vec<(String, controls::Visible)>,
    pub(super) hovered_island_id: Option<String>,
    live_token: Arc<()>,
    pub(super) pressed: Option<accesskit::NodeId>,
    pub(super) pressed_zone: controls::HitZone,
    pub(super) serial: u64,
    pub(super) palette: Option<preferences::Palette>,
    pub(super) pending_note: Option<quick_launch::Pending>,
    pub(super) double_note: bool,
    pub(super) marquee: MarqueeState,
    marquee_wake_at: Option<Instant>,
    last_marquee_tick: Option<Instant>,
    pub(super) lyric_view: LyricView,
    pub(super) playback_clock: PlaybackClock,
    pub(super) ql_visual: quick_launch::QuickLaunchVisualState,
    pub(super) ql_selected_path: Option<String>,
    pub(super) spectrum_state: SpectrumState,
    // `MetricItemKind` 未实现 `Ord`，此处使用 `HashMap` 维护各指标历史样本。
    pub(super) metric_history: HashMap<MetricItemKind, VecDeque<f32>>,
    pub(super) metric_cycle_index: usize,
    pub(super) last_metric_cycle: Instant,
    pub(super) hovered_zone: controls::HitZone,
    pub(super) last_hover_zone: controls::HitZone,
    pub(super) hover_zone_t: f32,
    pub(super) media_presence_t: f32,
    media_presence_tween: Tween,
    media_presence_initialized: bool,
    last_has_media: Option<bool>,
    pub(super) hovered_bar: bool,
    pub(super) hovered_inline_zone: bool,
    pub(super) hovered_button: Option<usize>,
    pub(super) pressed_button: Option<usize>,
    pub(super) cover_hover_zoom_t: f32,
    pub(super) inline_blur_t: f32,
    pub(super) inline_leave_since: Option<Instant>,
    inline_leave_wake_at: Option<Instant>,
    pub(super) hovered_inline_button: Option<usize>,
    pub(super) pressed_inline_button: Option<usize>,
    pub(super) left_down: bool,
    pub(super) right_down: bool,
    pub(super) chord_consumed_left: bool,
    pub(super) chord_consumed_right: bool,
    pub(super) chord_suppress: super::input::ChordSuppressor,
    pub(super) track_skip_gate: super::input::TrackSkipWheelGate,
    pub(super) last_track_key: Option<String>,
    pub(super) phase: f32,
    motion_clock: MotionClock,
    pub(super) wheel_accum: i32,
    last_frame_options: Option<controls::FrameOptions>,
    last_metric_at_ms: Option<u64>,
    cached_metrics: Vec<MetricSample>,
    cached_metrics_enabled: Vec<MetricKind>,
    cached_metrics_at_ms: Option<u64>,
    last_playback_sync: Option<PlaybackSyncKey>,
    last_playback_song: Option<Arc<media::Song>>,
    last_playback_tick: Option<Instant>,
    last_lyric_doc: Option<Arc<af_lyrics::Document>>,
    lyric_doc_loaded: bool,
    lyric_animating: bool,
    lyric_wake_at: Option<Instant>,
    ql_animating: bool,
    skin_cache_key: Option<SkinCacheKey>,
    cached_cover: Option<media::DecodedCover>,
    cached_skin: Option<Skin>,
    cached_metrics_skin: Option<Skin>,
    cached_timer_skin: Option<Skin>,
    title_width_key: Option<TitleWidthKey>,
    last_title_width_dip: f32,
    last_track_text_width_dip: f32,
    pub(super) auto_width_damper: AutoWidthDamper,
    pub(super) auto_width_dip: Option<f64>,
    pub(super) auto_width_active: bool,
    pub(super) auto_width_wake_at: Option<Instant>,
    pub(super) block_animator: BlockSlotAnimator,
    last_block_offsets: render::BlockVisualOffsets,
    last_block_lyrics_offset: (i32, i32),
    last_render_key: Option<LiveRenderKey>,
    animating: bool,
}

impl Default for LiveHost {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            visible: None,
            detached_visibles: Vec::new(),
            hovered_island_id: None,
            live_token: Arc::new(()),
            pressed: None,
            pressed_zone: controls::HitZone::None,
            serial: 0,
            palette: None,
            pending_note: None,
            double_note: false,
            marquee: MarqueeState::new(),
            marquee_wake_at: None,
            last_marquee_tick: None,
            lyric_view: LyricView::new_taskbar(TaskbarLyricTune::default()),
            playback_clock: PlaybackClock::new(),
            ql_visual: quick_launch::QuickLaunchVisualState::new(MotionPolicy::Standard),
            ql_selected_path: None,
            spectrum_state: SpectrumState::new(DEFAULT_SPECTRUM_BANDS),
            metric_history: HashMap::new(),
            metric_cycle_index: 0,
            last_metric_cycle: now,
            hovered_zone: controls::HitZone::None,
            last_hover_zone: controls::HitZone::None,
            hover_zone_t: 0.0,
            media_presence_t: 0.0,
            media_presence_tween: Tween::with_policy(
                0.0,
                0.0,
                MEDIA_PRESENCE_DURATION_SECS,
                Easing::EaseOutCubic,
                MotionPolicy::Standard,
            ),
            media_presence_initialized: false,
            last_has_media: None,
            hovered_bar: false,
            hovered_inline_zone: false,
            hovered_button: None,
            pressed_button: None,
            cover_hover_zoom_t: 0.0,
            inline_blur_t: 0.0,
            inline_leave_since: None,
            inline_leave_wake_at: None,
            hovered_inline_button: None,
            pressed_inline_button: None,
            left_down: false,
            right_down: false,
            chord_consumed_left: false,
            chord_consumed_right: false,
            chord_suppress: super::input::ChordSuppressor::default(),
            track_skip_gate: super::input::TrackSkipWheelGate::default(),
            last_track_key: None,
            phase: 0.0,
            motion_clock: MotionClock::new(),
            wheel_accum: 0,
            last_frame_options: None,
            last_metric_at_ms: None,
            cached_metrics: Vec::new(),
            cached_metrics_enabled: Vec::new(),
            cached_metrics_at_ms: None,
            last_playback_sync: None,
            last_playback_song: None,
            last_playback_tick: None,
            last_lyric_doc: None,
            lyric_doc_loaded: false,
            lyric_animating: false,
            lyric_wake_at: None,
            ql_animating: false,
            skin_cache_key: None,
            cached_cover: None,
            cached_skin: None,
            cached_metrics_skin: None,
            cached_timer_skin: None,
            title_width_key: None,
            last_title_width_dip: 0.0,
            last_track_text_width_dip: 0.0,
            auto_width_damper: AutoWidthDamper::default(),
            auto_width_dip: None,
            auto_width_active: false,
            auto_width_wake_at: None,
            block_animator: BlockSlotAnimator::default(),
            last_block_offsets: render::BlockVisualOffsets::default(),
            last_block_lyrics_offset: (0, 0),
            last_render_key: None,
            animating: false,
        }
    }
}

impl LiveHost {
    pub(super) fn live_lifetime(&self) -> Weak<()> {
        Arc::downgrade(&self.live_token)
    }

    /// 推进任务栏统一分块 Hover 底板平滑进度（约 110ms，`Reduced` 下瞬时切换，稳态 0 FPS）。
    fn step_hover_zone(
        &mut self,
        active_zone: controls::HitZone,
        dt_secs: f32,
        reduced_motion: bool,
    ) -> (bool, bool) {
        let prev_t = self.hover_zone_t;
        let prev_zone = self.last_hover_zone;
        let interactive = matches!(
            active_zone,
            controls::HitZone::Cover
                | controls::HitZone::Text
                | controls::HitZone::Lyrics
                | controls::HitZone::Spectrum
                | controls::HitZone::Metrics
                | controls::HitZone::Timer
                | controls::HitZone::Button(_)
        );
        let target = if interactive {
            if active_zone != self.last_hover_zone {
                self.last_hover_zone = active_zone;
                if !reduced_motion {
                    self.hover_zone_t = 0.0;
                }
            }
            1.0_f32
        } else {
            0.0_f32
        };

        if reduced_motion {
            self.hover_zone_t = target;
            if target <= 0.0 {
                self.last_hover_zone = controls::HitZone::None;
            }
        } else {
            let step = (dt_secs / HOVER_ZONE_DURATION_SECS).max(0.0);
            if self.hover_zone_t < target {
                self.hover_zone_t = (self.hover_zone_t + step).min(target);
            } else if self.hover_zone_t > target {
                self.hover_zone_t = (self.hover_zone_t - step).max(target);
            }
            if (self.hover_zone_t - target).abs() <= 1e-4 {
                self.hover_zone_t = target;
            }
            if target <= 0.0 && self.hover_zone_t <= 0.0 {
                self.hover_zone_t = 0.0;
                self.last_hover_zone = controls::HitZone::None;
            }
        }

        let animating = (self.hover_zone_t - target).abs() > 1e-4;
        let changed =
            (self.hover_zone_t - prev_t).abs() > 1e-4 || self.last_hover_zone != prev_zone;
        (animating, changed)
    }

    /// 推进无媒体快启音符 ↔ 有媒体播放态平滑过渡（约 180ms `af-motion` 缓动淡入淡出，`Reduced` 下瞬时切换，稳态 0 FPS）。
    fn step_media_presence(
        &mut self,
        has_media: bool,
        dt_secs: f32,
        reduced_motion: bool,
    ) -> (bool, bool) {
        let target = if has_media { 1.0_f32 } else { 0.0_f32 };
        let prev_t = self.media_presence_t;
        let policy = if reduced_motion {
            MotionPolicy::Reduced
        } else {
            MotionPolicy::Standard
        };
        self.media_presence_tween.policy = policy;
        if !self.media_presence_initialized || reduced_motion {
            self.media_presence_tween = Tween::with_policy(
                target,
                target,
                MEDIA_PRESENCE_DURATION_SECS,
                Easing::EaseOutCubic,
                policy,
            );
            self.media_presence_tween.elapsed = self.media_presence_tween.duration;
            self.media_presence_t = target;
            self.media_presence_initialized = true;
        } else {
            if (self.media_presence_tween.to - target).abs() > 1e-4 {
                self.media_presence_tween.retarget(target);
            }
            self.media_presence_tween.step(dt_secs);
            self.media_presence_t = self.media_presence_tween.value();
        }
        let animating = !self.media_presence_tween.is_settled();
        let changed = (self.media_presence_t - prev_t).abs() > 1e-4;
        (animating, changed)
    }

    /// 推进内联虚化快捷控制状态机，返回当前是否仍需连续动画帧。
    ///
    /// `inline_leave_since` 仅在 `hovered_inline_zone == true`、被外部抑制或 `inline_blur_t <= 0.0` 时清为 `None`，
    /// 彻底杜绝移出 160ms 后计时器归空又重新把目标拉回 `1.0` 的死循环与 CPU 空转。
    fn step_inline_blur(
        &mut self,
        eligible: bool,
        suppress: bool,
        dt_secs: f32,
        now: Instant,
        reduced_motion: bool,
    ) -> bool {
        if !eligible {
            self.inline_blur_t = 0.0;
            self.inline_leave_since = None;
            self.inline_leave_wake_at = None;
            self.hovered_inline_button = None;
            self.pressed_inline_button = None;
            return false;
        }

        let inline_target = if suppress {
            self.inline_leave_since = None;
            self.inline_leave_wake_at = None;
            0.0
        } else if self.hovered_inline_zone {
            self.inline_leave_since = None;
            self.inline_leave_wake_at = None;
            1.0
        } else if self.inline_blur_t > 0.0 {
            let since = *self.inline_leave_since.get_or_insert(now);
            let deadline = since + INLINE_BLUR_LEAVE_DEBOUNCE;
            if now < deadline {
                self.inline_leave_wake_at = Some(deadline);
                1.0
            } else {
                self.inline_leave_wake_at = None;
                0.0
            }
        } else {
            self.inline_blur_t = 0.0;
            self.inline_leave_since = None;
            self.inline_leave_wake_at = None;
            0.0
        };

        if reduced_motion {
            self.inline_blur_t = inline_target;
        } else {
            let step = (dt_secs / INLINE_BLUR_DURATION_SECS).max(0.0);
            if self.inline_blur_t < inline_target {
                self.inline_blur_t = (self.inline_blur_t + step).min(inline_target);
            } else if self.inline_blur_t > inline_target {
                self.inline_blur_t = (self.inline_blur_t - step).max(inline_target);
            }
        }

        if inline_target == 0.0 && self.inline_blur_t <= 1e-4 {
            self.inline_blur_t = 0.0;
        }
        if self.inline_blur_t <= 0.0 {
            self.inline_blur_t = 0.0;
            self.inline_leave_since = None;
            self.inline_leave_wake_at = None;
        }
        if suppress || self.inline_blur_t <= 0.5 {
            self.hovered_inline_button = None;
            self.pressed_inline_button = None;
        }
        (self.inline_blur_t - inline_target).abs() > 1e-4
    }
}

pub(super) struct LiveFrame<'a> {
    pub(super) song: Option<&'a Arc<media::Song>>,
    pub(super) cover: Option<media::DecodedCover>,
    pub(super) fonts: &'a mut glyphon::FontSystem,
    pub(super) prefs: &'a preferences::Preferences,
    pub(super) lyrics: &'a media::LyricsPayload,
    pub(super) quick_launch_selected: Option<&'a str>,
    pub(super) ql_icons: &'a mut quick_launch::IconCache,
    pub(super) spectrum: Option<&'a [f32]>,
    pub(super) metrics_snapshot: Option<&'a af_contract::metrics::Snapshot>,
    pub(super) timer_snapshot: Option<&'a af_contract::timer::Snapshot>,
    pub(super) timer_now_unix_ms: i64,
    pub(super) edit_mode: bool,
    pub suppress_inline_blur: bool,
    pub(super) hover_bar_locked_for_host: bool,
    pub(super) queue_supported: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum TaskbarEditScope {
    #[default]
    MediaBar,
    Timer,
    Metrics,
}

pub(super) struct Host {
    pub(super) hwnd: HWND,
    pub(super) parent: HWND,
    pub(super) inbox: Rc<RefCell<Inbox>>,
    pub(super) renderer: Option<render::TaskbarRenderer>,
    pub(super) identity: Identity,
    pub(super) screen: RECT,
    pub(super) stable_screen: RECT,
    pub(super) display: String,
    pub(super) placement_mode: TaskbarPlacementMode,
    pub(super) center_adjacent_side: Option<preferences::CenterAdjacentSide>,
    pub(super) islands: Vec<Island>,
    pub(super) base_main_preferred_dip: Option<f64>,
    pub(super) edit_entry_width_dip: Option<f64>,
    pub(super) auto_width_disable_pending: bool,
    pub(super) gate: Acceptance,
    pub(super) probe: Option<Probe>,
    pub(super) layout: Option<Layout>,
    pub(super) target: Option<Layout>,
    pub(super) layout_animator: TaskbarLayoutAnimator,
    pub(super) pending_transition_from: Option<Layout>,
    pub(super) preview: Option<Layout>,
    pub(super) insertion_px: Option<i32>,
    pub(super) edit_mode: bool,
    pub(super) edit_scope: TaskbarEditScope,
    pub(super) region_rects: Vec<Rect>,
    pub(super) views: Vec<View>,
    pub(super) hovered: Option<String>,
    pub(super) hover_since: Instant,
    handle_alpha: f32,
    pub(super) reduced_motion: bool,
    pub(super) animated_frames: u64,
    pub(super) drag: Option<Drag>,
    pub(super) stable_since: Instant,
    pub(super) last_request_ms: u64,
    pub(super) location_dirty_at: Option<Instant>,
    pub(super) sampled_is_light: Option<bool>,
    pub(super) sampled_bg_luminance: Option<f64>,
    pub(super) fullscreen_occluded: bool,
    last_present_state: Option<PresentOutcome>,
    surface_retry_count: u32,
    surface_retry_after: Option<Instant>,
    pub(super) surface_occluded: bool,
    pub(super) motion: TaskbarMotionState,
    pub(super) last_motion_sample_at: Instant,
    pub(super) input_transparent: bool,
    pub(super) window_visible: bool,
    pub(super) moving: bool,
    pub(super) dirty: bool,
    pub(super) dirty_persisted: bool,
    pub(super) hover_edit_edge: Option<render::EditEdge>,
    last_edit_visual: Option<render::EditVisualState>,
    pub(super) enabled: bool,
    pub(super) live: Option<LiveHost>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.live.take();
        let accessible = self.inbox.borrow_mut().accessible.take();
        drop(accessible);
        self.renderer.take();
        // SAFETY: 先释放 surface。仅操作仍关联本 Inbox 的自有 HWND，清除指针后再隐藏和销毁。
        unsafe {
            if GetWindowThreadProcessId(self.hwnd, None) == GetCurrentThreadId()
                && GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) == Rc::as_ptr(&self.inbox) as isize
            {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

impl Host {
    pub(super) fn create(
        gpu: &mut SharedGpuContext,
        parent: HWND,
        generation: u64,
        preferences: &BTreeMap<String, Vec<Island>>,
        live_preferences: Option<&preferences::Preferences>,
    ) -> Result<Self, String> {
        let live = live_preferences.is_some();
        let (identity, screen, display, _visible) =
            geometry(parent, generation).map_err(|e| e.to_string())?;
        let (width, height) = if identity.vertical {
            (identity.thickness_px, identity.length_px)
        } else {
            (identity.length_px, identity.thickness_px)
        };
        if width <= 0 || height <= 0 {
            return Err("Taskbar parent has zero area".into());
        }
        let inbox = Rc::new(RefCell::new(Inbox::default()));
        let class_name = HSTRING::from(af_contract::identity::WIN32_CLASS_TASKBAR_HOST);
        let title = HSTRING::from(if live {
            af_contract::identity::PRODUCT_NAME
        } else {
            "AF P1 synthetic islands"
        });
        // SAFETY: 仅创建 AF 子 HWND，使用 `WS_EX_LAYERED`（无 `WS_EX_NOREDIRECTIONBITMAP`）保留标准 DWM 重定向表面，
        // 避免 Win11 开始菜单重投影 `Shell_TrayWnd` 时丢弃跨进程 DComp 子窗；不改变 Explorer 样式或窗口过程。
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                &class_name,
                &title,
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                width,
                height,
                Some(parent),
                None,
                Some(GetModuleHandleW(None).map_err(|e| e.to_string())?.into()),
                None,
            )
        }
        .map_err(|e| e.to_string())?;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::as_ptr(&inbox) as isize);
        }
        let now = Instant::now();
        let mon_rect = monitor_bounds(parent).map_or(screen, |(mon, _)| mon);
        let initial_motion = observe_motion(
            TaskbarMotionState::default(),
            ScreenRect::new(screen.left, screen.top, screen.right, screen.bottom),
            ScreenRect::new(mon_rect.left, mon_rect.top, mon_rect.right, mon_rect.bottom),
            identity.vertical,
            true,
        );
        let mut host = Self {
            hwnd,
            parent,
            inbox,
            renderer: None,
            identity,
            screen,
            stable_screen: screen,
            display: display.clone(),
            placement_mode: live_preferences.map_or(TaskbarPlacementMode::Auto, |p| {
                p.media_bar.taskbar_placement
            }),
            center_adjacent_side: None,
            islands: if let Some(preferences) = live_preferences {
                preferences.taskbar_islands(&display)
            } else {
                preferences
                    .get(&display)
                    .cloned()
                    .unwrap_or_else(synthetic_islands)
            },
            base_main_preferred_dip: None,
            edit_entry_width_dip: None,
            auto_width_disable_pending: false,
            gate: Acceptance::default(),
            probe: None,
            layout: None,
            target: None,
            layout_animator: TaskbarLayoutAnimator::default(),
            pending_transition_from: None,
            preview: None,
            insertion_px: None,
            edit_mode: false,
            edit_scope: TaskbarEditScope::MediaBar,
            region_rects: vec![],
            views: vec![],
            hovered: None,
            hover_since: now,
            handle_alpha: 0.0,
            reduced_motion: !animations_enabled(),
            animated_frames: 0,
            drag: None,
            stable_since: now,
            last_request_ms: 0,
            location_dirty_at: Some(now),
            sampled_is_light: None,
            sampled_bg_luminance: None,
            fullscreen_occluded: false,
            last_present_state: None,
            surface_retry_count: 0,
            surface_retry_after: None,
            surface_occluded: false,
            motion: initial_motion,
            last_motion_sample_at: now,
            input_transparent: false,
            window_visible: false,
            moving: initial_motion.is_presentation_suspended(),
            dirty: true,
            dirty_persisted: false,
            hover_edit_edge: None,
            last_edit_visual: None,
            enabled: false,
            live: live.then(LiveHost::default),
        };
        host.renderer = Some(render::TaskbarRenderer::new(
            gpu,
            hwnd,
            width as u32,
            height as u32,
            live,
        )?);
        if live {
            let accessible = controls::Accessible::new(hwnd);
            host.inbox.borrow_mut().accessible = Some(accessible);
        }
        host.raise_to_top();
        Ok(host)
    }

    pub(super) fn raise_to_top(&self) {
        // SAFETY: 仅将自有子窗口提到父窗口内 Z-Order 顶部，不激活、不改尺寸/位置。
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// 切换分层子窗的 `WS_EX_TRANSPARENT` 鼠标穿透；自动隐藏任务栏滑动与收起期间开启，
    /// 防止子窗口抢走 Explorer 屏幕边缘 2px 唤出事件与显隐输入。
    pub(super) fn set_input_transparent(&mut self, transparent: bool) {
        if self.input_transparent == transparent {
            return;
        }
        self.input_transparent = transparent;
        if self.hwnd.is_invalid() {
            return;
        }
        // SAFETY: 仅切换自有任务栏子窗口的 WS_EX_TRANSPARENT 扩展样式位。
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let bit = WS_EX_TRANSPARENT.0 as isize;
            let next = if transparent {
                style | bit
            } else {
                style & !bit
            };
            if next != style {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
            }
        }
    }

    pub(super) fn set_window_shown(&mut self, show: bool) {
        if self.hwnd.is_invalid() {
            self.window_visible = false;
            return;
        }
        if show {
            if !self.window_visible {
                self.raise_to_top();
                // SAFETY: 显示自有非激活任务栏子窗口。
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                }
                self.window_visible = true;
            }
        } else if self.window_visible {
            // SAFETY: 隐藏自有任务栏子窗口。
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.window_visible = false;
        }
    }

    /// 是否具备可随父任务栏横轴平滑移动复用的稳定定位。
    pub(super) fn has_reusable_placement(&self, current_screen: RECT) -> bool {
        self.enabled
            && self.layout.is_some()
            && !self.region_rects.is_empty()
            && can_reuse_placement(
                ScreenRect::new(
                    self.stable_screen.left,
                    self.stable_screen.top,
                    self.stable_screen.right,
                    self.stable_screen.bottom,
                ),
                ScreenRect::new(
                    current_screen.left,
                    current_screen.top,
                    current_screen.right,
                    current_screen.bottom,
                ),
                self.identity.vertical,
            )
    }

    /// 自动隐藏任务栏进入运动期：挂起输入（开启鼠标穿透、取消拖拽），保留稳定布局与已提交分层位图随父窗平移。
    pub(super) fn suspend_for_motion(&mut self) {
        self.set_input_transparent(true);
        self.drag = None;
        self.preview = None;
        self.insertion_px = None;
        self.hovered = None;
        self.hover_edit_edge = None;
        self.clear_live_interaction();
        super::win32::release_capture_self(self.hwnd, &self.inbox);
    }

    /// 自动隐藏任务栏稳定收起至边缘：隐藏子窗放行 2px 唤出事件，保留稳定几何与分层位图供下次滑出瞬时复用。
    pub(super) fn collapse_for_auto_hide(&mut self) {
        self.suspend_for_motion();
        self.set_window_shown(false);
        self.release_scratch();
    }

    /// 自动隐藏任务栏自边缘开始弹出：保持输入穿透并瞬时恢复子窗显示，随父任务栏原生平滑滑出。
    pub(super) fn reveal_for_motion(&mut self) {
        self.suspend_for_motion();
        self.set_window_shown(true);
    }

    /// 自动隐藏任务栏弹出稳定后恢复交互、刷新探测时间戳并安排一次干净的 UIA 核对。
    pub(super) fn resume_after_motion(&mut self, screen: RECT, now_ms: u64, now: Instant) {
        self.stable_screen = screen;
        self.set_input_transparent(false);
        if let Some(probe) = &mut self.probe {
            probe.at_ms = now_ms;
        }
        self.location_dirty_at = Some(now);
        self.dirty = true;
        if self.enabled && !self.region_rects.is_empty() {
            self.set_window_shown(true);
            self.ensure_above_explorer_siblings();
        }
    }

    /// 仅当排在当前宿主前面的可见兄弟窗口中存在任务栏父窗同进程（Explorer）窗口时才置顶，
    /// 避免与第三方任务栏覆盖工具互抢 Z-Order；若子窗口被外部意外隐藏则立即恢复可见并留痕。
    pub(super) fn ensure_above_explorer_siblings(&mut self) {
        if !self.enabled || self.moving {
            return;
        }
        let mut explorer_pid = 0u32;
        // SAFETY: 仅查询父窗口与兄弟窗口的进程 ID 和可见状态，不修改他人窗口。
        unsafe {
            if !IsWindowVisible(self.hwnd).as_bool() {
                af_diagnostics::event_warn(
                    "AF-HOST-023",
                    "child_re_shown",
                    "unexpected_hidden",
                    None,
                );
                self.window_visible = false;
                self.set_window_shown(true);
                self.dirty = true;
                return;
            }
            GetWindowThreadProcessId(self.parent, Some(&mut explorer_pid));
            if explorer_pid == 0 {
                return;
            }
            let mut preceding = Vec::new();
            let mut current = self.hwnd;
            for _ in 0..256 {
                let Ok(prev) = GetWindow(current, GW_HWNDPREV) else {
                    break;
                };
                if prev.is_invalid() || prev == current {
                    break;
                }
                let visible = IsWindowVisible(prev).as_bool();
                let mut pid = 0u32;
                GetWindowThreadProcessId(prev, Some(&mut pid));
                preceding.push((pid, visible));
                if visible && pid == explorer_pid {
                    break;
                }
                current = prev;
            }
            if needs_raise_above_explorer(&preceding, explorer_pid) {
                af_diagnostics::event_info(
                    "AF-HOST-023",
                    "z_order_raise",
                    "explorer_sibling_above",
                );
                self.raise_to_top();
            }
        }
    }

    /// 进入任务栏编辑态时锁定进入瞬间的真实渲染宽度，避免开启 `auto_width` 或隐藏按钮后突然拉长。
    #[allow(dead_code)]
    #[allow(dead_code)]
    pub(super) fn enter_edit_mode(&mut self, prefs: &preferences::Preferences) {
        self.enter_edit_mode_with_scope(prefs, TaskbarEditScope::MediaBar);
    }

    /// 按对象级编辑作用域进入任务栏编辑态（媒体栏 / 计时器岛互不串扰）。
    pub(super) fn enter_edit_mode_with_scope(
        &mut self,
        prefs: &preferences::Preferences,
        scope: TaskbarEditScope,
    ) {
        let captured_width_dip = if scope == TaskbarEditScope::MediaBar {
            self.capture_current_main_width_dip()
        } else {
            None
        };
        self.edit_mode = true;
        self.edit_scope = scope;
        self.edit_entry_width_dip = captured_width_dip;
        self.dirty = true;
        self.clear_live_interaction();
        if self.drag.is_none() {
            self.sync_islands_from_prefs(prefs, prefs.media_bar.auto_width);
        }
    }

    fn capture_current_main_width_dip(&self) -> Option<f64> {
        if let Some(layout) = &self.layout
            && let Some(main) = layout.islands.iter().find(|i| i.id == "main")
        {
            let dpi = f64::from(layout.identity.dpi.max(96));
            let px = main.span.len();
            if px > 0 {
                return Some((f64::from(px) * 96.0 / dpi).round());
            }
        }
        if let Some(auto_dip) = self.live.as_ref().and_then(|l| l.auto_width_dip) {
            return Some(auto_dip);
        }
        self.islands
            .iter()
            .find(|i| i.main)
            .map(|i| i.preferred_dip)
    }

    /// 彻底退出任务栏编辑态，清理拖拽/预览/悬停状态、输入事件与光标并释放自身捕获。
    pub(super) fn exit_edit_mode(&mut self) {
        self.edit_mode = false;
        self.edit_scope = TaskbarEditScope::MediaBar;
        self.edit_entry_width_dip = None;
        self.drag = None;
        self.preview = None;
        self.insertion_px = None;
        self.hovered = None;
        self.hover_edit_edge = None;
        self.last_edit_visual = None;
        self.handle_alpha = 0.0;
        self.dirty = true;
        {
            let mut inbox = self.inbox.borrow_mut();
            inbox.cursor = HCURSOR::default();
            inbox.events.clear();
        }
        super::win32::release_capture_self(self.hwnd, &self.inbox);
        // SAFETY: 若当前光标位于本自有子窗口上，立即恢复默认系统箭头光标避免残留调整尺寸光标。
        unsafe {
            let mut point = POINT::default();
            if GetCursorPos(&mut point).is_ok() && WindowFromPoint(point) == self.hwnd {
                let arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
                if !arrow.is_invalid() {
                    let _ = SetCursor(Some(arrow));
                }
            }
        }
    }

    pub(super) fn clear_live_interaction(&mut self) {
        if let Some(live) = &mut self.live {
            live.hovered_island_id = None;
            live.hovered_zone = controls::HitZone::None;
            live.last_hover_zone = controls::HitZone::None;
            live.hover_zone_t = 0.0;
            live.hovered_bar = false;
            live.hovered_inline_zone = false;
            live.hovered_button = None;
            live.pressed_button = None;
            live.cover_hover_zoom_t = 0.0;
            live.inline_blur_t = 0.0;
            live.inline_leave_since = None;
            live.inline_leave_wake_at = None;
            live.hovered_inline_button = None;
            live.pressed_inline_button = None;
            live.pressed_zone = controls::HitZone::None;
            live.pressed = None;
            live.pending_note = None;
            live.double_note = false;
            live.left_down = false;
            live.right_down = false;
            live.chord_consumed_left = false;
            live.chord_consumed_right = false;
            live.chord_suppress.clear();
            live.wheel_accum = 0;
            if !self.edit_mode {
                live.auto_width_damper.reset();
                live.auto_width_dip = None;
                live.auto_width_active = false;
                live.auto_width_wake_at = None;
            }
        }
        if !self.edit_mode
            && let Some(base_dip) = self.base_main_preferred_dip.take()
            && let Some(main) = self.islands.iter_mut().find(|i| i.main)
        {
            let restored = base_dip.max(main.min_dip);
            if (main.preferred_dip - restored).abs() >= 0.5 {
                main.preferred_dip = restored;
                self.dirty = true;
            }
        } else if self.edit_mode {
            self.base_main_preferred_dip = None;
        }
    }

    pub(super) fn clear_surface_backoff(&mut self) {
        self.surface_retry_count = 0;
        self.surface_retry_after = None;
        self.surface_occluded = false;
    }

    pub(super) fn desired_auto_width_dip(&self) -> Option<f64> {
        self.drag
            .is_none()
            .then(|| self.live.as_ref()?.auto_width_dip)
            .flatten()
    }

    /// 结合 `CenterAdjacent` 选边迟滞状态与当前探测快照同步 `self.islands`（可选保留动态宽覆盖）。
    pub(super) fn sync_islands_from_prefs(
        &mut self,
        prefs: &preferences::Preferences,
        preserve_auto_width: bool,
    ) {
        self.placement_mode = prefs.media_bar.taskbar_placement;
        let mut desired = prefs.taskbar_islands_with_probe_stateful(
            &self.display,
            self.probe.as_ref(),
            &mut self.center_adjacent_side,
        );
        if preserve_auto_width
            && prefs.media_bar.auto_width
            && let Some(auto_dip) = self.desired_auto_width_dip()
            && let Some(main) = desired.iter_mut().find(|i| i.main)
        {
            self.base_main_preferred_dip = Some(main.preferred_dip);
            main.preferred_dip = auto_dip.max(main.min_dip);
        } else if self.edit_mode
            && let Some(entry_dip) = self.edit_entry_width_dip
            && let Some(main) = desired.iter_mut().find(|i| i.main)
        {
            self.base_main_preferred_dip = None;
            main.preferred_dip = entry_dip.max(main.min_dip);
        } else {
            self.base_main_preferred_dip = None;
        }
        if self.islands != desired {
            self.islands = desired;
            self.dirty = true;
        }
    }

    /// 立即清除动态宽临时覆盖并按持久化偏好恢复 `self.islands`（进入编辑态、关闭动态宽或无歌曲时调用）。
    pub(super) fn restore_islands_from_prefs(&mut self, prefs: &preferences::Preferences) {
        self.base_main_preferred_dip = None;
        if let Some(live) = &mut self.live {
            live.auto_width_damper.reset();
            live.auto_width_dip = None;
            live.auto_width_active = false;
            live.auto_width_wake_at = None;
        }
        self.sync_islands_from_prefs(prefs, false);
    }

    /// 取出并清除因编辑态边缘调宽提交触发的「自动关闭动态宽度」请求标志。
    #[allow(dead_code)]
    pub(super) fn take_auto_width_disable_request(&mut self) -> bool {
        std::mem::take(&mut self.auto_width_disable_pending)
    }

    pub(super) fn sync_auto_width_island(&mut self) {
        let Some(auto_dip) = self.desired_auto_width_dip() else {
            return;
        };
        if let Some(main) = self.islands.iter_mut().find(|i| i.main) {
            self.base_main_preferred_dip
                .get_or_insert(main.preferred_dip);
            if (auto_dip - main.preferred_dip).abs() >= 0.5 {
                main.preferred_dip = auto_dip.max(main.min_dip);
            }
        }
    }

    pub(super) fn capture_main_block_positions(&mut self) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        if self.reduced_motion {
            live.block_animator.clear_pending();
            return;
        }
        if let Some(visible) = live.visible.as_ref() {
            live.block_animator.capture_from_frame(&visible.frame);
        }
    }

    pub(super) fn seed_post_commit_layout_transition(&mut self, from_layout: Option<Layout>) {
        if self.reduced_motion {
            self.pending_transition_from = None;
            return;
        }
        self.pending_transition_from = from_layout
            .or_else(|| self.preview.clone())
            .or_else(|| self.layout.clone());
    }

    pub(super) fn has_discrete_dirty(&self) -> bool {
        !self.enabled || self.dirty || self.drag.is_some() || self.layout_animator.is_active()
    }

    pub(super) fn has_live_animation(&self) -> bool {
        if !self.enabled
            || self.moving
            || self.fullscreen_occluded
            || self.surface_occluded
            || self.surface_retry_after.is_some()
        {
            return false;
        }
        if self.layout_animator.is_active() || self.drag.is_some() {
            return true;
        }
        if self.edit_mode && self.hovered.is_some() && self.handle_alpha < 1.0 {
            return true;
        }
        self.live.as_ref().is_some_and(|live| live.animating)
    }

    /// 返回下一次需要唤醒宿主帧循环的截止时刻（合并快启单击倒计时、歌词定时唤醒、跑马灯停顿与呈现重试退避）。
    pub(super) fn next_wake_deadline(&self) -> Option<Instant> {
        if !self.enabled || self.moving || self.fullscreen_occluded {
            return None;
        }
        let mut deadline = self.live.as_ref().and_then(|live| {
            merge_wake_deadlines(
                merge_wake_deadlines(
                    merge_wake_deadlines(
                        merge_wake_deadlines(
                            live.pending_note.as_ref().map(|pending| pending.deadline),
                            live.lyric_wake_at,
                        ),
                        live.marquee_wake_at,
                    ),
                    live.inline_leave_wake_at,
                ),
                live.auto_width_wake_at,
            )
        });
        if self.dirty
            && let Some(retry_at) = self.surface_retry_after
        {
            deadline = merge_wake_deadlines(deadline, Some(retry_at));
        }
        deadline
    }

    pub(super) fn screen_island_rect(&self, island_id: &str) -> Option<RECT> {
        if !self.enabled || self.moving {
            return None;
        }
        let live = self.live.as_ref()?;
        let body = if island_id == "main" {
            live.visible.as_ref()?.frame.body
        } else {
            live.detached_visibles
                .iter()
                .find(|(id, _)| id == island_id)
                .map(|(_, visible)| visible.frame.body)?
        };
        Some(RECT {
            left: self.screen.left + body.x,
            top: self.screen.top + body.y,
            right: self.screen.left + body.x + body.w,
            bottom: self.screen.top + body.y + body.h,
        })
    }

    pub(super) fn screen_timer_rect(&self) -> Option<RECT> {
        if !self.enabled || self.moving {
            return None;
        }
        let live = self.live.as_ref()?;
        let rect = live
            .visible
            .as_ref()
            .and_then(|v| v.frame.timer)
            .or_else(|| {
                live.detached_visibles
                    .iter()
                    .find_map(|(_, v)| v.frame.timer)
            })
            .or_else(|| {
                live.detached_visibles
                    .iter()
                    .find(|(id, _)| id == "timer" || id == "detached-timer")
                    .map(|(_, v)| v.frame.body)
            })?;
        Some(RECT {
            left: self.screen.left + rect.x,
            top: self.screen.top + rect.y,
            right: self.screen.left + rect.x + rect.w,
            bottom: self.screen.top + rect.y + rect.h,
        })
    }

    pub(super) fn screen_metrics_rect(&self) -> Option<RECT> {
        if !self.enabled || self.moving {
            return None;
        }
        let live = self.live.as_ref()?;
        let rect = live
            .visible
            .as_ref()
            .and_then(|v| v.frame.metrics)
            .or_else(|| {
                live.detached_visibles
                    .iter()
                    .find_map(|(_, v)| v.frame.metrics)
            })
            .or_else(|| {
                live.detached_visibles
                    .iter()
                    .find(|(id, _)| id == "metrics" || id == "detached-metrics")
                    .map(|(_, v)| v.frame.body)
            })?;
        Some(RECT {
            left: self.screen.left + rect.x,
            top: self.screen.top + rect.y,
            right: self.screen.left + rect.x + rect.w,
            bottom: self.screen.top + rect.y + rect.h,
        })
    }

    pub(super) fn screen_body_rect(&self) -> Option<RECT> {
        if !self.enabled || self.moving {
            return None;
        }
        let live = self.live.as_ref()?;
        let body = live
            .visible
            .as_ref()
            .map(|v| v.frame.body)
            .or_else(|| live.detached_visibles.first().map(|(_, v)| v.frame.body))?;
        Some(RECT {
            left: self.screen.left + body.x,
            top: self.screen.top + body.y,
            right: self.screen.left + body.x + body.w,
            bottom: self.screen.top + body.y + body.h,
        })
    }

    pub(super) fn screen_edit_anchor_rect(&self) -> Option<RECT> {
        match self.edit_scope {
            TaskbarEditScope::Timer => self
                .screen_timer_rect()
                .or_else(|| self.screen_island_rect("timer"))
                .or_else(|| self.screen_body_rect()),
            TaskbarEditScope::Metrics => self
                .screen_metrics_rect()
                .or_else(|| self.screen_island_rect("metrics"))
                .or_else(|| self.screen_body_rect()),
            TaskbarEditScope::MediaBar => self.screen_body_rect(),
        }
    }

    pub(super) fn screen_cover_rect(&self) -> Option<RECT> {
        if !self.enabled || self.moving {
            return None;
        }
        let cover = self.live.as_ref()?.visible.as_ref()?.frame.cover?;
        Some(RECT {
            left: self.screen.left + cover.x,
            top: self.screen.top + cover.y,
            right: self.screen.left + cover.x + cover.w,
            bottom: self.screen.top + cover.y + cover.h,
        })
    }

    pub(super) fn screen_note_rect(&self) -> Option<RECT> {
        if !self.enabled || self.moving {
            return None;
        }
        let note = self.live.as_ref()?.visible.as_ref()?.note()?;
        Some(RECT {
            left: self.screen.left + note.x,
            top: self.screen.top + note.y,
            right: self.screen.left + note.x + note.w,
            bottom: self.screen.top + note.y + note.h,
        })
    }

    pub(super) fn hovered_note(&self) -> bool {
        if !self.enabled || self.moving || self.edit_mode {
            return false;
        }
        let Some(live) = self.live.as_ref() else {
            return false;
        };
        let Some(visible) = live.visible.as_ref() else {
            return false;
        };
        if visible.song.is_some() {
            return false;
        }
        matches!(live.hovered_zone, controls::HitZone::Button(idx)
            if visible
                .frame
                .buttons
                .get(idx)
                .is_some_and(|b| b.icon == controls::Icon::QuickLaunch))
    }

    pub(super) fn hovered_button_control(
        &self,
        prefs: &preferences::Preferences,
        audio_preview: &media::AudioPreviewSnapshot,
        source_id: Option<&str>,
        ql_selected_name: Option<&str>,
    ) -> Option<(af_widgets::ActionControl<controls::TaskbarControlId>, RECT)> {
        if !self.enabled || self.moving || self.edit_mode {
            return None;
        }
        let live = self.live.as_ref()?;
        let visible = match live.hovered_island_id.as_deref() {
            Some("main") | None => live.visible.as_ref(),
            Some(id) => live
                .detached_visibles
                .iter()
                .find(|(vid, _)| vid == id)
                .map(|(_, v)| v),
        }?;
        let inline_active =
            preferences::effective_hover_controls_mode(prefs.media_bar.hover_controls_mode)
                == HoverControlsMode::InlineBlur
                && live.hovered_island_id.as_deref().unwrap_or("main") == "main"
                && live.inline_blur_t > 0.5;
        let (buttons, idx, inline) = if inline_active && let Some(idx) = live.hovered_inline_button
        {
            (visible.frame.inline_buttons.as_slice(), idx, true)
        } else if let controls::HitZone::Button(idx) = live.hovered_zone {
            (visible.frame.buttons.as_slice(), idx, false)
        } else {
            return None;
        };
        let button = buttons.get(idx)?;
        let is_playing = visible.song.as_ref().is_some_and(|song| song.playing);
        let output_tip = audio_preview.output_tooltip();
        let input_tip = audio_preview.input_tooltip();
        let volume_tip = audio_preview.volume_tooltip(source_id);
        let (ql_title, ql_hint) = if let Some(name) = ql_selected_name {
            (name, quick_launch::QUICK_LAUNCH_TOOLTIP_HINT)
        } else {
            ("快速启动", "单击打开应用列表")
        };
        let controls = controls::build_button_action_controls(
            buttons,
            visible.frame.dpi,
            is_playing,
            &output_tip,
            &input_tip,
            &volume_tip,
            ql_title,
            ql_hint,
            inline,
        );
        let control = controls.into_iter().nth(idx)?;
        let anchor = RECT {
            left: self.screen.left + button.rect.x,
            top: self.screen.top + button.rect.y,
            right: self.screen.left + button.rect.x + button.rect.w,
            bottom: self.screen.top + button.rect.y + button.rect.h,
        };
        Some((control, anchor))
    }

    pub(super) fn hovered_timer_control(
        &self,
        timer_snapshot: &af_contract::timer::Snapshot,
        now_unix_ms: i64,
    ) -> Option<(af_widgets::HoverTip, RECT)> {
        if !self.enabled || self.moving || self.edit_mode {
            return None;
        }
        let live = self.live.as_ref()?;
        if live.hovered_zone != controls::HitZone::Timer {
            return None;
        }
        let visible = match live.hovered_island_id.as_deref() {
            Some("main") | None => live.visible.as_ref(),
            Some(id) => live
                .detached_visibles
                .iter()
                .find(|(vid, _)| vid == id)
                .map(|(_, v)| v),
        }
        .or_else(|| {
            live.visible
                .as_ref()
                .filter(|v| v.frame.timer.is_some())
                .or_else(|| {
                    live.detached_visibles
                        .iter()
                        .find_map(|(_, v)| v.frame.timer.is_some().then_some(v))
                })
        })?;
        let timer_rect = visible.frame.timer?;
        let display = af_widgets::resolve_timer_display(timer_snapshot, now_unix_ms);
        let scale = visible.frame.dpi.max(96) as f32 / 96.0;
        let bounds_dip = DipRect::new(
            timer_rect.x as f32 / scale,
            timer_rect.y as f32 / scale,
            timer_rect.w as f32 / scale,
            timer_rect.h as f32 / scale,
        );
        let ctrl = af_widgets::build_taskbar_timer_control(
            (),
            bounds_dip,
            &display,
            af_skin::ControlState::Hover,
        );
        let anchor = RECT {
            left: self.screen.left + timer_rect.x,
            top: self.screen.top + timer_rect.y,
            right: self.screen.left + timer_rect.x + timer_rect.w,
            bottom: self.screen.top + timer_rect.y + timer_rect.h,
        };
        Some((ctrl.tip, anchor))
    }

    pub(super) fn release_scratch(&mut self) {
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.release_scratch();
        }
    }

    /// 释放任务栏宿主 DX12 交换链渲染目标（供深度空闲回收使用）。
    #[allow(dead_code)]
    pub(super) fn release_targets(&mut self) {
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.release_targets();
        }
    }

    pub(super) fn edit_drag_hud(&self) -> Option<String> {
        self.drag
            .as_ref()
            .filter(|d| d.started)
            .and_then(|d| d.hud_text.clone())
    }

    pub(super) fn hide(&mut self, reason: &'static str) {
        let was_enabled = std::mem::take(&mut self.enabled);
        if was_enabled {
            af_diagnostics::event_info("AF-HOST-020", "host_hide", reason);
        }
        self.last_present_state = None;
        self.drag = None;
        self.preview = None;
        self.insertion_px = None;
        self.hovered = None;
        self.hover_edit_edge = None;
        self.last_edit_visual = None;
        self.views.clear();
        self.layout_animator.reset();
        self.pending_transition_from = None;
        self.target = None;
        self.layout = None;
        self.center_adjacent_side = None;
        self.base_main_preferred_dip = None;
        self.auto_width_disable_pending = false;
        self.clear_surface_backoff();
        if let Some(live) = &mut self.live {
            live.detached_visibles.clear();
            live.hovered_island_id = None;
            live.pressed = None;
            live.pressed_zone = controls::HitZone::None;
            live.pressed_button = None;
            live.hovered_zone = controls::HitZone::None;
            live.last_hover_zone = controls::HitZone::None;
            live.hover_zone_t = 0.0;
            live.media_presence_t = 0.0;
            live.media_presence_initialized = false;
            live.hovered_bar = false;
            live.hovered_inline_zone = false;
            live.hovered_button = None;
            live.cover_hover_zoom_t = 0.0;
            live.inline_blur_t = 0.0;
            live.inline_leave_since = None;
            live.inline_leave_wake_at = None;
            live.hovered_inline_button = None;
            live.pressed_inline_button = None;
            live.left_down = false;
            live.right_down = false;
            live.chord_consumed_left = false;
            live.chord_consumed_right = false;
            live.chord_suppress.clear();
            live.wheel_accum = 0;
            live.pending_note = None;
            live.double_note = false;
            live.ql_selected_path = None;
            live.ql_visual.reset_interaction();
            live.motion_clock.reset();
            live.playback_clock.reset();
            live.last_playback_sync = None;
            live.last_playback_song = None;
            live.last_playback_tick = None;
            live.last_lyric_doc = None;
            live.lyric_view.set_document(None, "");
            live.lyric_doc_loaded = false;
            live.lyric_animating = false;
            live.lyric_wake_at = None;
            live.marquee_wake_at = None;
            live.last_marquee_tick = None;
            live.ql_animating = false;
            live.animating = false;
            live.cached_cover = None;
            live.skin_cache_key = None;
            live.cached_skin = None;
            live.cached_metrics.clear();
            live.cached_metrics_enabled.clear();
            live.cached_metrics_at_ms = None;
            live.auto_width_damper.reset();
            live.auto_width_dip = None;
            live.auto_width_active = false;
            live.block_animator.reset();
            live.last_block_offsets = render::BlockVisualOffsets::default();
            live.last_block_lyrics_offset = (0, 0);
            live.last_render_key = None;
            live.spectrum_state.reset();
            live.live_token = Arc::new(());
            if live.visible.take().is_some() {
                self.publish_accessibility();
            }
        }
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.release_targets();
        }
        self.set_input_transparent(false);
        let was_visible = std::mem::take(&mut self.window_visible);
        if was_enabled || was_visible {
            // SAFETY: 仅隐藏当前线程持有的自有子窗口。
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        super::win32::release_capture_self(self.hwnd, &self.inbox);
    }

    fn publish_accessibility(&self) {
        let events = self
            .inbox
            .borrow_mut()
            .accessible
            .as_mut()
            .and_then(|adapter| {
                adapter.update(self.live.as_ref().and_then(|live| live.visible.as_ref()))
            });
        // 事件可能同步触发 WM_GETOBJECT。
        if let Some(events) = events {
            events.raise();
        }
    }

    pub(super) fn frame(
        &mut self,
        gpu: &mut SharedGpuContext,
        mut layout: Layout,
        mut media: Option<LiveFrame<'_>>,
    ) -> Result<(), String> {
        if self.fullscreen_occluded {
            return Ok(());
        }
        if let Some(input) = media.as_ref() {
            let effective_has_song = input.song.is_some();
            let auto_width_disallowed = !input.prefs.media_bar.auto_width
                || layout.identity.vertical
                || input.edit_mode
                || self.drag.is_some()
                || !effective_has_song;
            let had_auto_width = self.base_main_preferred_dip.is_some()
                || self.live.as_ref().is_some_and(|l| l.auto_width_active);
            if auto_width_disallowed
                && had_auto_width
                && self.drag.is_none()
                && !(self.edit_mode && self.edit_entry_width_dip.is_some())
            {
                self.restore_islands_from_prefs(input.prefs);
                if let Some(probe) = self.probe.as_ref()
                    && let Ok(Some(fresh_layout)) =
                        self.gate.update(&self.identity, probe, &self.islands)
                {
                    layout = fresh_layout;
                }
            }
        }
        let layout_motion_policy = if self.reduced_motion {
            MotionPolicy::Reduced
        } else {
            MotionPolicy::Standard
        };
        let pending_from = self.pending_transition_from.take();
        if self.target.as_ref() != Some(&layout) {
            let skip_layout_transition = self.drag.is_some()
                || (self.live.as_ref().is_some_and(|l| l.auto_width_active)
                    && self.layout.as_ref().is_some_and(|old| {
                        old.identity == layout.identity && old.safe == layout.safe
                    }));
            let from_hint = pending_from
                .as_ref()
                .or(self.layout.as_ref())
                .filter(|old| old.identity == layout.identity);
            let use_hint = if pending_from.is_some() || !self.layout_animator.is_active() {
                from_hint
            } else {
                None
            };
            self.layout_animator.update_target(
                &layout,
                use_hint,
                layout_motion_policy,
                skip_layout_transition,
            );
            self.target = Some(layout.clone());
        } else if let Some(from) = pending_from.as_ref()
            && !self.reduced_motion
            && self.drag.is_none()
            && from.identity == layout.identity
        {
            self.layout_animator
                .update_target(&layout, Some(from), layout_motion_policy, false);
        }
        if self.reduced_motion || self.drag.is_some() {
            self.pending_transition_from = None;
            self.layout_animator.snap_to_layout(&layout);
        } else {
            layout = self
                .layout_animator
                .step(&layout, Instant::now(), layout_motion_policy);
        }
        let hovered = if self.edit_mode {
            self.drag
                .as_ref()
                .map(|d| d.id.as_str())
                .or(self.hovered.as_deref())
        } else {
            None
        };
        let specs = self
            .drag
            .as_ref()
            .map(|d| d.edit.islands())
            .unwrap_or(&self.islands);
        let mut views = presentation::views(&layout, specs, hovered);
        let mut pending = None;
        let mut pending_detached: Vec<(String, controls::Visible)> = Vec::new();
        let mut detached_changed = false;
        let mut live_needs_redraw = false;
        let mut live_progress = None;
        let mut live_has_metrics = false;
        let mut live_has_spectrum = false;
        let mut live_edit_mode = self.edit_mode;
        let mut live_ql_frame: Option<quick_launch::QuickLaunchVisualFrame> = None;
        let mut live_ql_current_icon: Option<quick_launch::ExtractedIcon> = None;
        let mut live_ql_outgoing_icon: Option<quick_launch::ExtractedIcon> = None;
        let mut live_has_lyrics = false;
        if let Some(live) = &mut self.live {
            let Some(input) = media.as_mut() else {
                self.hide("layout_missing_media");
                self.layout = Some(layout);
                return Ok(());
            };
            live_edit_mode = input.edit_mode;
            if live.palette != Some(input.prefs.palette) {
                live.palette = Some(input.prefs.palette);
                self.dirty = true;
            }
            clamp_views_thickness(&mut views, &layout);
            let effective_song = input.song;
            let all_island_blocks = input.prefs.all_taskbar_island_blocks(&self.display);
            let has_main_island = all_island_blocks.iter().any(|(id, _)| id == "main");
            let effective_main_blocks = has_main_island.then(|| {
                input
                    .prefs
                    .main_blocks_for_media_state(&self.display, effective_song.is_some())
            });
            let main_blocks = effective_main_blocks.as_deref();
            let has_any_metrics_unit = main_blocks
                .into_iter()
                .flatten()
                .chain(
                    all_island_blocks
                        .iter()
                        .filter(|(id, _)| id != "main")
                        .flat_map(|(_, blocks)| blocks.iter()),
                )
                .any(|b| b.visible && b.unit == Unit::Metrics);
            // 缓存 resolve_skin 结果，避免在频谱/跑马灯播放帧重复采样封面像素。
            let effective_light = if input.prefs.theme_follows_system() {
                self.sampled_is_light.unwrap_or(input.prefs.system_light)
            } else {
                input.prefs.system_light
            };
            let effective_bg_lum = if input.prefs.theme_follows_system()
                && input.prefs.system_transparency
                && input.prefs.appearance.effective_surface_mode()
                    == af_contract::settings::SurfaceMode::Transparent
            {
                self.sampled_bg_luminance
            } else {
                None
            };
            let bg_luminance_pct =
                effective_bg_lum.map(|lum| (lum.clamp(0.0, 1.0) * 100.0).round() as u8);
            let cover_same = match (&live.cached_cover, &input.cover) {
                (Some(a), Some(b)) => a.ptr_eq(b),
                (None, None) => true,
                _ => false,
            };
            let skin_key_matches = live.skin_cache_key.as_ref().is_some_and(|key| {
                key.matches(
                    &input.prefs.appearance,
                    &input.prefs.media_bar.accent_override,
                    &input.prefs.metrics.accent_override,
                    &input.prefs.timer.accent_override,
                    effective_light,
                    bg_luminance_pct,
                    input.prefs.system_transparency,
                    input.prefs.system_contrast,
                    input.prefs.system_accent,
                )
            });
            let mut skin_changed = false;
            if live.cached_skin.is_none() || !skin_key_matches || !cover_same {
                let cover_px = input.cover.as_ref().map(|c| c.pixels.as_ref());
                let next_skin = input.prefs.resolve_plugin_skin_with_taskbar_sample(
                    &input.prefs.media_bar.accent_override,
                    cover_px,
                    self.sampled_is_light,
                    effective_bg_lum,
                );
                let next_metrics_skin = input.prefs.resolve_plugin_skin_with_taskbar_sample(
                    &input.prefs.metrics.accent_override,
                    cover_px,
                    self.sampled_is_light,
                    effective_bg_lum,
                );
                let next_timer_skin = input.prefs.resolve_plugin_skin_with_taskbar_sample(
                    &input.prefs.timer.accent_override,
                    cover_px,
                    self.sampled_is_light,
                    effective_bg_lum,
                );
                skin_changed = live.cached_skin.as_ref() != Some(&next_skin)
                    || live.cached_metrics_skin.as_ref() != Some(&next_metrics_skin)
                    || live.cached_timer_skin.as_ref() != Some(&next_timer_skin);
                live.cached_skin = Some(next_skin);
                live.cached_metrics_skin = Some(next_metrics_skin);
                live.cached_timer_skin = Some(next_timer_skin);
                live.skin_cache_key = Some(SkinCacheKey {
                    appearance: input.prefs.appearance.clone(),
                    media_accent: input.prefs.media_bar.accent_override.clone(),
                    metrics_accent: input.prefs.metrics.accent_override.clone(),
                    timer_accent: input.prefs.timer.accent_override.clone(),
                    system_light: effective_light,
                    bg_luminance_pct,
                    system_transparency: input.prefs.system_transparency,
                    system_contrast: input.prefs.system_contrast,
                    system_accent: input.prefs.system_accent,
                });
                live.cached_cover.clone_from(&input.cover);
            }
            let metric_updated = has_any_metrics_unit
                && update_metric_history(
                    &mut live.metric_history,
                    &mut live.last_metric_at_ms,
                    input.metrics_snapshot,
                );
            if has_any_metrics_unit {
                let snapshot_at = input.metrics_snapshot.map(|s| s.at_ms);
                if metric_updated
                    || live.cached_metrics_at_ms != snapshot_at
                    || live.cached_metrics_enabled != input.prefs.metrics.enabled_metrics
                {
                    live.cached_metrics = build_metric_samples(
                        &input.prefs.metrics.enabled_metrics,
                        input.metrics_snapshot,
                        &live.metric_history,
                    );
                    live.cached_metrics_enabled
                        .clone_from(&input.prefs.metrics.enabled_metrics);
                    live.cached_metrics_at_ms = snapshot_at;
                }
            }
            let estimated_metrics_count = if !live.cached_metrics.is_empty() {
                live.cached_metrics.len().max(1)
            } else {
                input.prefs.metrics.enabled_metrics.len().max(1)
            };
            let (frame_options, regular_weight) = {
                let Some(skin_ref) = live.cached_skin.as_ref() else {
                    self.hide("skin_unavailable");
                    return Err("skin unavailable".into());
                };
                let mut options = controls::FrameOptions::from_prefs(
                    input.prefs,
                    skin_ref,
                    effective_song.is_some(),
                    input.edit_mode,
                    input.cover.as_ref().map(media::DecodedCover::aspect_ratio),
                    estimated_metrics_count,
                );
                options.queue_supported = input.queue_supported;
                (options, skin_ref.typography.weights.regular)
            };
            let hover_mode = preferences::effective_hover_controls_mode(
                input.prefs.media_bar.hover_controls_mode,
            );
            let mut active_view_ids: Vec<String> = Vec::with_capacity(views.len());
            let mut main_built = false;
            let mut main_rebuilt = false;
            let prev_frame_options = live.last_frame_options;
            if let (Some(main_view_idx), Some(blocks)) =
                (views.iter().position(|v| v.id == "main"), main_blocks)
            {
                let view_body = views[main_view_idx].body;
                let composition = controls::Composition::new(blocks, effective_song.is_some());
                let reuse_main = live.visible.as_mut().is_some_and(|visible| {
                    visible.frame.slot == view_body
                        && visible.composition == composition
                        && prev_frame_options == Some(frame_options)
                        && match (&visible.song, effective_song) {
                            (Some(old), Some(new)) => {
                                Arc::ptr_eq(old, new) || old.same_visible_chrome(new)
                            }
                            (None, None) => true,
                            _ => false,
                        }
                });
                if reuse_main {
                    if let Some(visible) = live.visible.as_mut() {
                        if let (Some(old), Some(new)) = (&visible.song, effective_song)
                            && !Arc::ptr_eq(old, new)
                        {
                            visible.song = Some(Arc::clone(new));
                        }
                        let cover_changed = match (&visible.cover, &input.cover) {
                            (Some(a), Some(b)) => !a.ptr_eq(b),
                            (None, None) => false,
                            _ => true,
                        };
                        if cover_changed {
                            visible.cover.clone_from(&input.cover);
                            self.dirty = true;
                        }
                        views[main_view_idx].body = visible.frame.body;
                        active_view_ids.push("main".into());
                        main_built = true;
                    }
                } else if let Some(frame) = controls::Frame::new_with_options(
                    view_body,
                    layout.identity.vertical,
                    layout.identity.dpi,
                    effective_song.map(Arc::as_ref),
                    &composition,
                    frame_options,
                ) {
                    views[main_view_idx].body = frame.body;
                    let first_button = live.serial + 3;
                    live.serial += frame.buttons.len() as u64;
                    pending = Some(controls::Visible::new(
                        frame,
                        composition,
                        effective_song.cloned(),
                        input.cover.clone(),
                        first_button,
                    ));
                    active_view_ids.push("main".into());
                    main_built = true;
                    main_rebuilt = true;
                }
            }
            if !main_built && live.visible.take().is_some() {
                detached_changed = true;
                self.dirty = true;
            }
            let detached_options = controls::FrameOptions {
                hide_playback_buttons: false,
                inline_controls: false,
                bottom_progress: false,
                ..frame_options
            };
            let prev_detached_len = live.detached_visibles.len();
            let mut old_detached = std::mem::take(&mut live.detached_visibles);
            let (rebuilt_detached, det_changed, detached_rebuilt) = sync_detached_islands(
                &mut views,
                &mut active_view_ids,
                &all_island_blocks,
                effective_song,
                input.cover.as_ref(),
                &layout,
                frame_options,
                detached_options,
                prev_frame_options,
                &mut old_detached,
                &mut live.serial,
                &mut self.dirty,
            );
            pending_detached = rebuilt_detached;
            if det_changed
                || pending_detached.len() != prev_detached_len
                || !old_detached.is_empty()
            {
                detached_changed = true;
            }
            if main_rebuilt || detached_rebuilt {
                live.last_frame_options = Some(frame_options);
            }
            views.retain(|v| active_view_ids.iter().any(|id| id == &v.id));
            if !main_built && pending_detached.is_empty() {
                self.hide("all_islands_empty");
                self.layout = Some(layout);
                return Ok(());
            }
            let active_main_ref = pending.as_ref().or(live.visible.as_ref());
            let (
                mut active_body,
                mut active_dpi,
                active_text,
                active_cover,
                mut active_lyrics,
                note_btn_idx,
            ) = if let Some(active) = active_main_ref {
                let note_idx = (effective_song.is_none())
                    .then(|| {
                        active
                            .frame
                            .buttons
                            .iter()
                            .position(|b| b.icon == controls::Icon::QuickLaunch)
                    })
                    .flatten();
                (
                    active.frame.body,
                    active.frame.dpi,
                    active.frame.text,
                    active.frame.cover,
                    active.frame.lyrics,
                    note_idx,
                )
            } else {
                let first_det = &pending_detached[0].1;
                (
                    first_det.frame.body,
                    first_det.frame.dpi,
                    None,
                    None,
                    None,
                    None,
                )
            };
            let (merged_spec, merged_metrics, mut any_active_lyrics) =
                merge_island_media_flags(active_main_ref, &pending_detached);
            live_has_spectrum = merged_spec;
            live_has_metrics = merged_metrics;
            let state_blocks = main_blocks.unwrap_or(&[]);

            let Some(skin_ref) = live.cached_skin.as_ref() else {
                self.hide("skin_unavailable_post_frame");
                return Err("skin unavailable".into());
            };
            let task_primary_dip = skin_ref.typography.taskbar_primary_dip;
            let task_secondary_dip = skin_ref.typography.taskbar_secondary_dip;
            let sans_family = skin_ref.typography.sans_family.as_str();
            let xxs_dip = skin_ref.spacing.xxs_dip;

            let now = Instant::now();
            if !live.animating {
                live.motion_clock.reset();
            }
            let dt_secs = live.motion_clock.tick(now).clamp(0.0, 0.25);

            // 切歌检测与跑马灯入场触发（同 Arc 快路径避免每帧分配）。
            let same_song_arc = match (&live.last_playback_song, input.song) {
                (Some(prev), Some(curr)) => Arc::ptr_eq(prev, curr),
                (None, None) => true,
                _ => false,
            };
            let track_changed = if same_song_arc {
                false
            } else {
                let next_track_key = input.song.map(|song| {
                    let target = song.target();
                    format!(
                        "{}\u{1f}{}\u{1f}{}\u{1f}{}",
                        target.instance_id, target.key, song.title, song.artist
                    )
                });
                if next_track_key != live.last_track_key {
                    live.last_track_key = next_track_key;
                    true
                } else {
                    false
                }
            };
            if track_changed {
                live.marquee_wake_at = None;
                live.last_marquee_tick = None;
                if live.last_track_key.is_some() {
                    live.marquee.trigger_track_enter(self.reduced_motion);
                } else {
                    live.marquee.reset_scroll();
                }
            }

            if let Some(song) = input.song {
                let title = song.title.lines().next().unwrap_or("");
                let artist = song.artist.lines().next().unwrap_or("");
                let weight = input.prefs.appearance.font_weight.clamp(100, 900);
                let text_layout = input.prefs.media_bar.text_layout;
                let width_key_matches = live.title_width_key.as_ref().is_some_and(|key| {
                    key.matches(
                        title,
                        artist,
                        text_layout,
                        sans_family,
                        weight,
                        input.prefs.appearance.text_scale_percent,
                        &input.prefs.appearance.theme,
                    )
                });
                if !width_key_matches {
                    let (title_w, track_w) = measure_track_text_widths_dip(
                        input.fonts,
                        title,
                        artist,
                        text_layout,
                        task_primary_dip,
                        task_secondary_dip,
                        weight,
                        regular_weight,
                        FontFamily::Named(sans_family),
                    );
                    live.last_title_width_dip = title_w;
                    live.last_track_text_width_dip = track_w;
                    live.title_width_key = Some(TitleWidthKey {
                        title: title.to_owned(),
                        artist: artist.to_owned(),
                        text_layout,
                        font_family: sans_family.to_owned(),
                        font_weight: weight,
                        text_scale_percent: input.prefs.appearance.text_scale_percent,
                        theme: input.prefs.appearance.theme.clone(),
                    });
                }
            } else {
                live.title_width_key = None;
                live.last_title_width_dip = 0.0;
                live.last_track_text_width_dip = 0.0;
            }

            let is_playing = effective_song.is_some_and(|song| song.playing);
            let has_usable_lyrics = any_active_lyrics.is_some()
                && input.prefs.media_bar.lyrics_lines > 0
                && effective_song.is_some()
                && input
                    .lyrics
                    .document
                    .as_deref()
                    .is_some_and(|doc| !doc.lines.is_empty());
            let shared_showing_lyrics =
                has_usable_lyrics && active_text.is_some() && active_text == active_lyrics;
            let scale = active_dpi.max(96) as f32 / 96.0;
            let text_vp_dip = active_text.map_or(0.0, |r| {
                let inset = xxs_dip.min((r.w as f32 / scale) * 0.08);
                (r.w as f32 / scale - inset * 2.0).max(0.0)
            });
            let prev_offset = live.marquee.offset_dip();
            let prev_enter = live.marquee.track_enter_progress();
            let marquee_dt = live
                .last_marquee_tick
                .map_or(dt_secs, |prev| {
                    now.saturating_duration_since(prev).as_secs_f32()
                })
                .clamp(0.0, 1.0);
            let marquee_active = if effective_song.is_some() && !shared_showing_lyrics {
                live.marquee.update(
                    marquee_dt,
                    live.last_title_width_dip,
                    text_vp_dip,
                    live.hovered_bar && !input.edit_mode,
                    is_playing && input.prefs.media_bar.marquee_enabled,
                    self.reduced_motion,
                )
            } else {
                false
            };
            if effective_song.is_some() && !shared_showing_lyrics && !marquee_active {
                if let Some(delay_ms) = live.marquee.next_wake_delay_ms() {
                    live.last_marquee_tick = Some(now);
                    live.marquee_wake_at = Some(now + Duration::from_millis(u64::from(delay_ms)));
                } else {
                    live.last_marquee_tick = None;
                    live.marquee_wake_at = None;
                }
            } else {
                live.last_marquee_tick = None;
                live.marquee_wake_at = None;
            }
            let marquee_moved = (live.marquee.offset_dip() - prev_offset).abs() > 1e-4
                || (live.marquee.track_enter_progress() - prev_enter).abs() > 1e-4;

            // 频谱平滑与峰值回落（栈数组快照避免每帧短命堆分配）。
            let target_bands = usize::from(input.prefs.media_bar.spectrum_bands)
                .clamp(af_audio::spectrum::MIN_BANDS, MAX_SPECTRUM_BANDS);
            if live.spectrum_state.band_count() != target_bands {
                live.spectrum_state = SpectrumState::new(target_bands);
            }
            let mut prev_levels = [0.0_f32; MAX_SPECTRUM_BANDS];
            let mut prev_peaks = [0.0_f32; MAX_SPECTRUM_BANDS];
            let prev_band_count = if live_has_spectrum {
                let count = live.spectrum_state.band_count().min(MAX_SPECTRUM_BANDS);
                prev_levels[..count].copy_from_slice(&live.spectrum_state.levels()[..count]);
                prev_peaks[..count].copy_from_slice(&live.spectrum_state.peaks()[..count]);
                count
            } else {
                0
            };
            let prev_wave_phase = live.spectrum_state.wave_phase();
            let prev_onset_flux = live.spectrum_state.onset_flux();
            let spectrum_active = if live_has_spectrum {
                live.spectrum_state
                    .update(input.spectrum.unwrap_or(&[]), dt_secs, is_playing)
            } else {
                if !live.spectrum_state.is_idle() {
                    live.spectrum_state.reset();
                }
                false
            };
            let spectrum_changed = live_has_spectrum
                && (prev_levels[..prev_band_count] != *live.spectrum_state.levels()
                    || prev_peaks[..prev_band_count] != *live.spectrum_state.peaks()
                    || (prev_wave_phase - live.spectrum_state.wave_phase()).abs() > 1e-4
                    || (prev_onset_flux - live.spectrum_state.onset_flux()).abs() > 1e-4);

            // 独立墙钟驱动播放进度：仅在 PlaybackSyncKey 实际变化时 sync，避免无 updated_at 冻结或 15s 锁死。
            if track_changed {
                live.playback_clock.reset();
                live.last_playback_sync = None;
                live.last_playback_song = None;
                live.last_playback_tick = None;
            }
            let lyric_playback_ms = if let Some(song) = input.song {
                let playback_dt = live
                    .last_playback_tick
                    .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
                live.last_playback_tick = Some(now);
                live.playback_clock.advance_elapsed(playback_dt);

                if !same_song_arc || live.last_playback_sync.is_none() {
                    let sync_key = PlaybackSyncKey::from_song(song);
                    if live.last_playback_sync.as_ref() != Some(&sync_key) {
                        if let Some((pos_ms, dur_ms)) = song.live_position_ms() {
                            live.playback_clock.sync(pos_ms, is_playing, dur_ms);
                        } else {
                            live.playback_clock.sync(0, is_playing, None);
                        }
                        live.last_playback_sync = Some(sync_key);
                    }
                    live.last_playback_song = Some(Arc::clone(song));
                }
                live.playback_clock.position_ms()
            } else {
                live.playback_clock.reset();
                live.last_playback_sync = None;
                live.last_playback_song = None;
                live.last_playback_tick = None;
                0.0
            };

            // 进度与封面水波纹相位。
            live_progress = effective_song.and_then(|song| {
                let tl = song.timeline?;
                let dur = tl.end_ms.checked_sub(tl.start_ms).filter(|&d| d > 0)? as f64;
                Some((lyric_playback_ms / dur).clamp(0.0, 1.0) as f32)
            });
            let wave_active = is_playing
                && active_cover.is_some()
                && input.prefs.media_bar.cover_progress == CoverProgressMode::Fill
                && !self.reduced_motion;
            let siri_phase_active = spectrum_active
                && !self.reduced_motion
                && matches!(
                    input.prefs.media_bar.spectrum_style,
                    af_contract::settings::SpectrumStyle::SiriWave
                );
            // `live.phase` 仅驱动封面水波纹；SiriWave 相位已由 `spectrum_state.wave_phase()` 实时音频驱动。
            if wave_active {
                live.phase = (live.phase + dt_secs).rem_euclid(std::f32::consts::TAU * 100.0);
            }

            // 指标轮播推进（采样与历史已在布局估算前同步）。
            if live_has_metrics {
                let metric_cycle_interval = Duration::from_secs(u64::from(
                    input.prefs.metrics.cycle_interval_secs.clamp(2, 30),
                ));
                if input.prefs.metrics.mode == MetricsLayoutMode::Cycle
                    && live.cached_metrics.len() > 1
                {
                    if now.saturating_duration_since(live.last_metric_cycle)
                        >= metric_cycle_interval
                    {
                        live.metric_cycle_index =
                            (live.metric_cycle_index + 1) % live.cached_metrics.len();
                        live.last_metric_cycle = now;
                    } else {
                        live.metric_cycle_index %= live.cached_metrics.len();
                    }
                } else {
                    live.metric_cycle_index = 0;
                }
            }

            let lyric_doc_changed = match (&live.last_lyric_doc, &input.lyrics.document) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
                (None, None) => false,
                _ => true,
            };
            if lyric_doc_changed {
                live.last_lyric_doc.clone_from(&input.lyrics.document);
            }
            let motion_policy = if self.reduced_motion {
                MotionPolicy::Reduced
            } else {
                MotionPolicy::Standard
            };
            live.lyric_view.set_policy(motion_policy);
            live.ql_visual.set_policy(motion_policy);

            let lyric_wake_due = live.lyric_wake_at.is_some_and(|wake_at| now >= wake_at);
            let lyric_active_index = if any_active_lyrics.is_some()
                && effective_song.is_some()
                && let Some(doc) = input.lyrics.document.as_deref()
            {
                let pos_ms = if lyric_playback_ms.is_finite() && lyric_playback_ms > 0.0 {
                    lyric_playback_ms as u64
                } else {
                    0
                };
                active_lyric_index(&doc.lines, pos_ms)
            } else {
                None
            };

            let was_lyric_active = live.lyric_animating;
            let mut lyric_active = false;
            if has_usable_lyrics
                && let Some(lyrics_px) = any_active_lyrics
                && let Some(doc) = input.lyrics.document.as_deref()
            {
                live_has_lyrics = true;
                let weight = input.prefs.appearance.font_weight.clamp(100, 900);
                let cover_lum = input.cover.as_ref().and_then(|c| c.average_luminance);
                let lyric_bg_lum = if effective_song.is_some()
                    && input.cover.is_some()
                    && !skin_ref.high_contrast
                    && input.prefs.system_transparency
                    && input.prefs.appearance.effective_surface_mode()
                        == af_contract::settings::SurfaceMode::CoverBackdrop
                {
                    render::cover_backdrop_scrim_and_luminance(skin_ref, input.prefs, cover_lum)
                        .map(|(_, _, lum)| lum)
                } else if input.prefs.theme_follows_system()
                    && input.prefs.system_transparency
                    && input.prefs.appearance.effective_surface_mode()
                        == af_contract::settings::SurfaceMode::Transparent
                {
                    self.sampled_bg_luminance
                } else {
                    None
                };
                let tune = TaskbarLyricTune {
                    max_visible_lines: input.prefs.media_bar.lyrics_lines.clamp(1, 2),
                    show_translation: input.prefs.media_bar.lyrics_translation,
                    show_romanization: input.prefs.media_bar.lyrics_romanization,
                    word_by_word: input.prefs.media_bar.lyrics_word_by_word,
                    simplified: input.prefs.media_bar.lyrics_simplified,
                    align: render::map_text_align(input.prefs.media_bar.text_align),
                    weight,
                    translation_weight: weight.saturating_sub(200).max(regular_weight),
                    word_effect: map_lyric_word_effect(input.prefs.media_bar.lyrics_word_effect),
                    effect: Some(map_lyric_effect_config(&input.prefs.media_bar)),
                    glow_radius_dip: f32::from(input.prefs.media_bar.lyrics_glow_radius_px),
                    glow_strength: f32::from(input.prefs.media_bar.lyrics_glow_strength) / 100.0,
                    spring_lift_dip: f32::from(input.prefs.media_bar.lyrics_spring_lift_tenths_px)
                        / 10.0,
                    inactive_blur_dip: f32::from(
                        input.prefs.media_bar.lyrics_inactive_blur_tenths_px,
                    ) / 10.0,
                    auto_color: input.prefs.media_bar.lyrics_auto_color,
                    custom_highlight: input
                        .prefs
                        .media_bar
                        .lyrics_custom_highlight_hex
                        .as_deref()
                        .and_then(|s| af_skin::parse_hex_rgba(s).ok()),
                    custom_base: input
                        .prefs
                        .media_bar
                        .lyrics_custom_base_hex
                        .as_deref()
                        .and_then(|s| af_skin::parse_hex_rgba(s).ok()),
                    bg_luminance: lyric_bg_lum,
                    ..TaskbarLyricTune::default()
                };
                live.lyric_view.set_taskbar_tune(tune);
                if lyric_doc_changed || !live.lyric_doc_loaded {
                    live.lyric_view.set_document(Some(doc.clone()), "");
                    live.lyric_doc_loaded = true;
                }
                let lyrics_dip = DipRect::new(
                    lyrics_px.x as f32 / scale,
                    lyrics_px.y as f32 / scale,
                    lyrics_px.w as f32 / scale,
                    lyrics_px.h as f32 / scale,
                );
                let lyric_req = live.lyric_view.update(
                    input.fonts,
                    skin_ref,
                    lyrics_dip,
                    lyric_playback_ms,
                    is_playing,
                    dt_secs,
                    FontFamily::Named(sans_family),
                );
                lyric_active = lyric_req == FrameRequest::Continue;
                live.lyric_wake_at = if lyric_active {
                    None
                } else {
                    live.lyric_view
                        .next_wake_delay_ms()
                        .map(|ms| now + Duration::from_millis(u64::from(ms)))
                };
            } else {
                if live.lyric_doc_loaded {
                    live.lyric_view.set_document(None, "");
                    live.lyric_doc_loaded = false;
                }
                live.lyric_wake_at = None;
            }
            live.lyric_animating = lyric_active;

            let mut auto_width_animating = false;
            let auto_width_changed;
            let has_media_now = effective_song.is_some();
            let media_state_flipped = live
                .last_has_media
                .is_some_and(|prev| prev != has_media_now);
            live.last_has_media = Some(has_media_now);
            let auto_width_enabled = input.prefs.media_bar.auto_width
                && !layout.identity.vertical
                && self.drag.is_none();
            if auto_width_enabled {
                let visible_units: Vec<Unit> = state_blocks
                    .iter()
                    .filter(|b| b.visible)
                    .map(|b| b.unit)
                    .collect();
                let min_dip = f32::from(input.prefs.media_bar.auto_width_min_dip);
                let max_dip = f32::from(input.prefs.media_bar.auto_width_max_dip);
                let args = AutoWidthArgs {
                    has_song: has_media_now,
                    vertical: layout.identity.vertical,
                    cross_dip: active_body.h as f32 / scale,
                    bottom_progress: input.prefs.media_bar.bottom_progress_bar,
                    hide_playback_buttons: frame_options.hide_playback_buttons,
                    button_dip: frame_options.button_dip,
                    button_gap_dip: frame_options.button_gap_dip,
                    inline_controls: frame_options.inline_controls,
                    cover_aspect: frame_options.cover_aspect,
                    visible_units: &visible_units,
                    spectrum_pref_dip: frame_options.spectrum_pref_dip,
                    metrics_pref_dip: frame_options.metrics_pref_dip,
                    showing_lyrics: live_has_lyrics,
                    lyric_content_width_dip: live.lyric_view.active_content_width_dip(),
                    last_title_width_dip: live.last_track_text_width_dip,
                    lyrics_inner_pad_dip: skin_ref.spacing.xs_dip.max(0.0),
                    text_inner_pad_dip: skin_ref.spacing.xxs_dip.max(0.0),
                    min_dip,
                    max_dip,
                };
                if let Some(raw_target_dip) = compute_auto_width_dip(args) {
                    let prev_auto_dip = live.auto_width_dip;
                    let pointer_hovering =
                        !live_edit_mode && (live.hovered_bar || input.hover_bar_locked_for_host);
                    let damper_min = if has_media_now { min_dip } else { 0.0 };
                    let spring_spec =
                        if media_state_flipped || !live.media_presence_tween.is_settled() {
                            AUTO_WIDTH_MEDIA_TRANSITION_SPEC
                        } else {
                            AUTO_WIDTH_SPRING_SPEC
                        };
                    let (rounded_dip, animating, wake_at) =
                        live.auto_width_damper.update_with_options(
                            raw_target_dip,
                            damper_min,
                            max_dip,
                            dt_secs,
                            self.reduced_motion,
                            pointer_hovering,
                            now,
                            live_edit_mode || media_state_flipped,
                            spring_spec,
                        );
                    live.auto_width_active = true;
                    live.auto_width_dip = Some(rounded_dip);
                    live.auto_width_wake_at = wake_at;
                    auto_width_animating = animating;
                    auto_width_changed = prev_auto_dip != Some(rounded_dip);
                } else {
                    auto_width_changed = live.auto_width_active;
                    live.auto_width_damper.reset();
                    live.auto_width_dip = None;
                    live.auto_width_active = false;
                    live.auto_width_wake_at = None;
                }
            } else {
                auto_width_changed = live.auto_width_active;
                live.auto_width_damper.reset();
                live.auto_width_dip = None;
                live.auto_width_active = false;
                live.auto_width_wake_at = None;
            }
            if auto_width_changed
                && self.drag.is_none()
                && let Some(rounded_dip) = live.auto_width_dip
                && let Some(probe) = self.probe.as_ref()
            {
                if let Some(main) = self.islands.iter_mut().find(|i| i.main) {
                    self.base_main_preferred_dip
                        .get_or_insert(main.preferred_dip);
                    main.preferred_dip = rounded_dip.max(main.min_dip);
                }
                if let Ok(Some(fresh_layout)) =
                    self.gate.update(&self.identity, probe, &self.islands)
                {
                    layout = fresh_layout;
                    self.layout_animator.snap_to_layout(&layout);
                    self.target = Some(layout.clone());
                    let hovered_ref = if self.edit_mode {
                        self.hovered.as_deref()
                    } else {
                        None
                    };
                    views = presentation::views(&layout, &self.islands, hovered_ref);
                    clamp_views_thickness(&mut views, &layout);
                    let mut fresh_active_ids: Vec<String> = Vec::with_capacity(views.len());
                    let mut auto_main_built = false;
                    let auto_prev_frame_options = live.last_frame_options;
                    if let Some(new_main_idx) = views.iter().position(|v| v.id == "main") {
                        let main_body = views[new_main_idx].body;
                        let fresh_composition =
                            controls::Composition::new(state_blocks, effective_song.is_some());
                        if let Some(fresh_frame) = controls::Frame::new_with_options(
                            main_body,
                            layout.identity.vertical,
                            layout.identity.dpi,
                            effective_song.map(Arc::as_ref),
                            &fresh_composition,
                            frame_options,
                        ) {
                            views[new_main_idx].body = fresh_frame.body;
                            let first_button = live.serial + 3;
                            live.serial += fresh_frame.buttons.len() as u64;
                            pending = Some(controls::Visible::new(
                                fresh_frame,
                                fresh_composition,
                                effective_song.cloned(),
                                input.cover.clone(),
                                first_button,
                            ));
                            fresh_active_ids.push("main".into());
                            auto_main_built = true;
                        }
                    }
                    let prev_auto_detached_len = pending_detached.len();
                    let mut prev_auto_detached = std::mem::take(&mut pending_detached);
                    let (rebuilt_detached, auto_det_changed, auto_det_rebuilt) =
                        sync_detached_islands(
                            &mut views,
                            &mut fresh_active_ids,
                            &all_island_blocks,
                            effective_song,
                            input.cover.as_ref(),
                            &layout,
                            frame_options,
                            detached_options,
                            auto_prev_frame_options,
                            &mut prev_auto_detached,
                            &mut live.serial,
                            &mut self.dirty,
                        );
                    pending_detached = rebuilt_detached;
                    if auto_main_built || auto_det_rebuilt {
                        live.last_frame_options = Some(frame_options);
                    }
                    if auto_det_changed
                        || pending_detached.len() != prev_auto_detached_len
                        || !prev_auto_detached.is_empty()
                    {
                        detached_changed = true;
                    }
                    views.retain(|v| fresh_active_ids.iter().any(|id| id == &v.id));
                    let fresh_main_ref = if auto_main_built {
                        pending.as_ref()
                    } else {
                        pending.as_ref().or(live.visible.as_ref())
                    };
                    active_lyrics = fresh_main_ref.and_then(|v| v.frame.lyrics);
                    if let Some(m) = fresh_main_ref {
                        active_dpi = m.frame.dpi;
                        active_body = m.frame.body;
                    } else if let Some((_, first_det)) = pending_detached.first() {
                        active_dpi = first_det.frame.dpi;
                        active_body = first_det.frame.body;
                    }
                    let (merged_spec, merged_metrics, fresh_any_lyrics) =
                        merge_island_media_flags(fresh_main_ref, &pending_detached);
                    live_has_spectrum = merged_spec;
                    live_has_metrics = merged_metrics;
                    any_active_lyrics = fresh_any_lyrics;
                    live_has_lyrics = any_active_lyrics.is_some()
                        && input.prefs.media_bar.lyrics_lines > 0
                        && effective_song.is_some()
                        && input
                            .lyrics
                            .document
                            .as_deref()
                            .is_some_and(|doc| !doc.lines.is_empty());
                    if live_has_lyrics && let Some(lyrics_px) = any_active_lyrics {
                        let fresh_scale = active_dpi.max(96) as f32 / 96.0;
                        let fresh_lyrics_dip = DipRect::new(
                            lyrics_px.x as f32 / fresh_scale,
                            lyrics_px.y as f32 / fresh_scale,
                            lyrics_px.w as f32 / fresh_scale,
                            lyrics_px.h as f32 / fresh_scale,
                        );
                        let lyric_req = live.lyric_view.update(
                            input.fonts,
                            skin_ref,
                            fresh_lyrics_dip,
                            lyric_playback_ms,
                            is_playing,
                            0.0,
                            FontFamily::Named(sans_family),
                        );
                        lyric_active = lyric_req == FrameRequest::Continue;
                        live.lyric_animating = lyric_active;
                        live.lyric_wake_at = if lyric_active {
                            None
                        } else {
                            live.lyric_view
                                .next_wake_delay_ms()
                                .map(|ms| now + Duration::from_millis(u64::from(ms)))
                        };
                    }
                }
            }

            let prev_block_lyrics_off = live.last_block_lyrics_offset;
            if let Some(next_main) = pending.as_ref() {
                live.block_animator
                    .reconcile_with_frame(&next_main.frame, motion_policy);
            } else if self.drag.is_none()
                && let Some(curr_main) = live.visible.as_ref()
            {
                live.block_animator
                    .reconcile_with_frame(&curr_main.frame, motion_policy);
            }
            let (block_offsets, block_animating) = live.block_animator.step(now, motion_policy);
            live.last_block_lyrics_offset = if active_lyrics.is_some() {
                block_offsets.lyrics
            } else {
                (0, 0)
            };
            if live_has_lyrics
                && let Some(lyrics_px) = active_lyrics
                && (block_offsets.lyrics != (0, 0) || prev_block_lyrics_off != (0, 0))
            {
                let main_scale = active_dpi.max(96) as f32 / 96.0;
                let shifted_dip = DipRect::new(
                    lyrics_px.x.saturating_add(block_offsets.lyrics.0) as f32 / main_scale,
                    lyrics_px.y.saturating_add(block_offsets.lyrics.1) as f32 / main_scale,
                    lyrics_px.w as f32 / main_scale,
                    lyrics_px.h as f32 / main_scale,
                );
                let _ = live.lyric_view.update(
                    input.fonts,
                    skin_ref,
                    shifted_dip,
                    lyric_playback_ms,
                    is_playing,
                    0.0,
                    FontFamily::Named(sans_family),
                );
            }
            let block_offsets_changed = block_offsets != live.last_block_offsets || block_animating;
            live.last_block_offsets = block_offsets;
            let _ = (active_body, active_dpi, any_active_lyrics);

            let was_ql_active = live.ql_animating;
            let ql_animating = if let Some(idx) = note_btn_idx {
                if live.ql_selected_path.as_deref() != input.quick_launch_selected {
                    live.ql_selected_path = input.quick_launch_selected.map(str::to_owned);
                }
                live.ql_visual.sync_target(input.quick_launch_selected);
                let note_hovered = !input.edit_mode && live.hovered_button == Some(idx);
                let note_pressed =
                    !input.edit_mode && live.pressed_button == Some(idx) && note_hovered;
                let moving = live.ql_visual.step(note_hovered, note_pressed, dt_secs);
                let snap = live.ql_visual.snapshot();
                live_ql_current_icon = snap
                    .current_path
                    .as_deref()
                    .and_then(|p| input.ql_icons.lookup(p));
                live_ql_outgoing_icon = snap
                    .outgoing_path
                    .as_deref()
                    .and_then(|p| input.ql_icons.lookup(p));
                live_ql_frame = Some(snap);
                moving
            } else {
                live.ql_selected_path = None;
                live.ql_visual.reset_interaction();
                false
            };
            live.ql_animating = ql_animating;

            let progress_milli = (input.prefs.media_bar.cover_progress != CoverProgressMode::None
                || input.prefs.media_bar.bottom_progress_bar)
                .then_some(live_progress.map(|p| (p * 1000.0).round() as u32))
                .flatten();
            let hovered_cover = !input.edit_mode && live.hovered_zone == controls::HitZone::Cover;
            let (hover_zone_animating, hover_zone_changed) = live.step_hover_zone(
                if input.edit_mode {
                    controls::HitZone::None
                } else {
                    live.hovered_zone
                },
                dt_secs,
                self.reduced_motion,
            );
            let (media_presence_animating, media_presence_changed) =
                live.step_media_presence(effective_song.is_some(), dt_secs, self.reduced_motion);
            let hover_zone_q = (live.hover_zone_t.clamp(0.0, 1.0) * 100.0).round() as u8;
            let media_presence_q = (live.media_presence_t.clamp(0.0, 1.0) * 100.0).round() as u8;
            let hovered_zone_key = if input.edit_mode {
                controls::HitZone::None
            } else {
                live.last_hover_zone
            };
            let zoom_target = 0.0_f32;
            let prev_zoom_t = live.cover_hover_zoom_t;
            if self.reduced_motion {
                live.cover_hover_zoom_t = zoom_target;
            } else {
                let step = (dt_secs / COVER_ZOOM_DURATION_SECS).max(0.0);
                if live.cover_hover_zoom_t < zoom_target {
                    live.cover_hover_zoom_t = (live.cover_hover_zoom_t + step).min(zoom_target);
                } else if live.cover_hover_zoom_t > zoom_target {
                    live.cover_hover_zoom_t = (live.cover_hover_zoom_t - step).max(zoom_target);
                }
            }
            let zoom_animating = (live.cover_hover_zoom_t - zoom_target).abs() > 1e-4;
            let zoom_changed = (live.cover_hover_zoom_t - prev_zoom_t).abs() > 1e-4;

            let prev_inline_t = live.inline_blur_t;
            let inline_eligible = !input.edit_mode
                && effective_song.is_some()
                && hover_mode == HoverControlsMode::InlineBlur;
            let inline_animating = live.step_inline_blur(
                inline_eligible,
                input.suppress_inline_blur,
                dt_secs,
                now,
                self.reduced_motion,
            );
            let inline_changed = (live.inline_blur_t - prev_inline_t).abs() > 1e-4;
            let cover_hover_zoom_q =
                (live.cover_hover_zoom_t.clamp(0.0, 1.0) * 100.0).round() as u8;
            let inline_blur_q = (live.inline_blur_t.clamp(0.0, 1.0) * 100.0).round() as u8;
            let hovered_inline_button = (!input.edit_mode && live.inline_blur_t > 0.5)
                .then_some(live.hovered_inline_button)
                .flatten();
            let pressed_inline_button = (!input.edit_mode && live.inline_blur_t > 0.5)
                .then_some(live.pressed_inline_button)
                .flatten();

            let hovered_bar = !input.edit_mode && live.hovered_bar;
            let hovered_button = (!input.edit_mode).then_some(live.hovered_button).flatten();
            let pressed_button = (!input.edit_mode).then_some(live.pressed_button).flatten();
            let key_metric_cycle = if live_has_metrics {
                live.metric_cycle_index
            } else {
                0
            };
            let key_metric_at_ms = live_has_metrics.then_some(live.last_metric_at_ms).flatten();
            let hovered_island_id = (!input.edit_mode)
                .then_some(live.hovered_island_id.as_deref())
                .flatten();
            let key_changed = !live.last_render_key.as_ref().is_some_and(|prev| {
                prev.matches(
                    &input.prefs.appearance,
                    &input.prefs.media_bar,
                    hovered_island_id,
                    hovered_cover,
                    hovered_zone_key,
                    hover_zone_q,
                    media_presence_q,
                    cover_hover_zoom_q,
                    inline_blur_q,
                    hovered_inline_button,
                    pressed_inline_button,
                    hovered_bar,
                    hovered_button,
                    pressed_button,
                    input.edit_mode,
                    progress_milli,
                    lyric_active_index,
                    input.quick_launch_selected,
                    key_metric_cycle,
                    key_metric_at_ms,
                    is_playing,
                    live_has_lyrics,
                )
            });
            if key_changed {
                live.last_render_key = Some(LiveRenderKey {
                    appearance: input.prefs.appearance.clone(),
                    media_bar: input.prefs.media_bar.clone(),
                    hovered_island_id: hovered_island_id.map(str::to_owned),
                    hovered_cover,
                    hovered_zone: hovered_zone_key,
                    hover_zone_q,
                    media_presence_q,
                    cover_hover_zoom_q,
                    inline_blur_q,
                    hovered_inline_button,
                    pressed_inline_button,
                    hovered_bar,
                    hovered_button,
                    pressed_button,
                    edit_mode: input.edit_mode,
                    progress_milli,
                    lyric_active_index,
                    quick_launch_selected: input.quick_launch_selected.map(str::to_owned),
                    metric_cycle_index: key_metric_cycle,
                    last_metric_at_ms: key_metric_at_ms,
                    playing: is_playing,
                    showing_lyrics: live_has_lyrics,
                });
            }
            live.animating = marquee_active
                || spectrum_active
                || wave_active
                || lyric_active
                || ql_animating
                || hover_zone_animating
                || media_presence_animating
                || zoom_animating
                || inline_animating
                || auto_width_animating
                || block_animating
                || self.drag.is_some();
            live_needs_redraw = key_changed
                || skin_changed
                || track_changed
                || marquee_moved
                || spectrum_changed
                || siri_phase_active
                || wave_active
                || lyric_active
                || was_lyric_active
                || lyric_wake_due
                || ql_animating
                || was_ql_active
                || hover_zone_changed
                || media_presence_changed
                || zoom_changed
                || inline_changed
                || auto_width_changed
                || block_offsets_changed
                || (live_has_metrics && metric_updated)
                || lyric_doc_changed;
        }
        let edit_visual_state = live_edit_mode.then(|| render::EditVisualState {
            dragging: self.drag.as_ref().is_some_and(|d| d.started),
            valid: self.drag.as_ref().is_none_or(|d| !d.started || d.valid),
            active_edge: self
                .drag
                .as_ref()
                .and_then(|d| d.resize_edge)
                .or(self.hover_edit_edge),
            insertion_px: self.insertion_px,
            hud_text: self.edit_drag_hud(),
        });
        if edit_visual_state != self.last_edit_visual {
            live_needs_redraw = true;
            self.last_edit_visual = edit_visual_state.clone();
        }
        let regions: Vec<_> = views.iter().flat_map(View::regions).collect();
        let alpha = if hovered.is_none() {
            0.0
        } else if self.reduced_motion {
            1.0
        } else {
            (0.25 + 0.75 * (self.hover_since.elapsed().as_secs_f32() / 0.1).min(1.0)).min(1.0)
        };
        if regions.is_empty() {
            self.hide("empty_regions");
            self.layout = Some(layout);
            return Ok(());
        }
        let regions_changed = regions != self.region_rects;
        let redraw = pending.is_some()
            || detached_changed
            || regions_changed
            || self.dirty
            || self.layout.as_ref() != Some(&layout)
            || views != self.views
            || alpha != self.handle_alpha
            || !self.enabled
            || !self.window_visible
            || live_needs_redraw;
        if regions_changed {
            // SAFETY: 成功 SetWindowRgn 后由系统持有；失败与临时 HRGN 在此释放。
            unsafe {
                let region = CreateRectRgn(0, 0, 0, 0);
                if region.is_invalid() {
                    self.hide("create_rgn_failed");
                    return Err("CreateRectRgn failed".into());
                }
                for rect in &regions {
                    let part = CreateRectRgn(rect.x, rect.y, rect.x + rect.w, rect.y + rect.h);
                    if part.is_invalid()
                        || CombineRgn(Some(region), Some(region), Some(part), RGN_OR) == RGN_ERROR
                    {
                        if !part.is_invalid() {
                            let _ = DeleteObject(part.into());
                        }
                        let _ = DeleteObject(region.into());
                        self.hide("combine_rgn_failed");
                        return Err("CombineRgn failed".into());
                    }
                    let _ = DeleteObject(part.into());
                }
                if SetWindowRgn(self.hwnd, Some(region), false) == 0 {
                    let _ = DeleteObject(region.into());
                    self.hide("set_rgn_failed");
                    return Err("SetWindowRgn failed".into());
                }
            }
            self.region_rects = regions;
        }
        if redraw {
            if let Some(retry_at) = self.surface_retry_after {
                if Instant::now() < retry_at {
                    restore_detached_visibles(self.live.as_mut(), pending_detached);
                    return Ok(());
                }
                self.surface_retry_after = None;
            }
            let Some(renderer) = self.renderer.as_mut() else {
                self.hide("renderer_unavailable");
                return Err("renderer unavailable".into());
            };
            let result = if let (Some(input), Some(live)) = (media, &self.live) {
                let active_main = pending.as_ref().or(live.visible.as_ref());
                let active_detached = pending_detached.as_slice();
                if active_main.is_none() && active_detached.is_empty() {
                    self.hide("visible_unavailable");
                    self.layout = Some(layout);
                    return Ok(());
                }
                let Some(skin) = live.cached_skin.as_ref() else {
                    self.hide("skin_unavailable");
                    return Err("skin unavailable".into());
                };
                let quick_launch = live_ql_frame
                    .as_ref()
                    .map(|visual| render::QuickLaunchRender {
                        visual,
                        current_icon: live_ql_current_icon.as_ref(),
                        outgoing_icon: live_ql_outgoing_icon.as_ref(),
                    });
                let state_bg_lum = if input.prefs.theme_follows_system()
                    && input.prefs.system_transparency
                    && input.prefs.appearance.effective_surface_mode()
                        == af_contract::settings::SurfaceMode::Transparent
                {
                    self.sampled_bg_luminance
                } else {
                    None
                };
                let state = render::MediaRenderState {
                    skin,
                    metrics_skin: live.cached_metrics_skin.as_ref(),
                    timer_skin: live.cached_timer_skin.as_ref(),
                    bg_luminance: state_bg_lum,
                    prefs: input.prefs,
                    lyric_view: live_has_lyrics.then_some(&live.lyric_view),
                    quick_launch,
                    spectrum: live_has_spectrum.then_some(live.spectrum_state.levels()),
                    spectrum_peaks: live_has_spectrum.then_some(live.spectrum_state.peaks()),
                    spectrum_wave_phase: live.spectrum_state.wave_phase(),
                    spectrum_onset_flux: live.spectrum_state.onset_flux(),
                    metrics: if live_has_metrics {
                        &live.cached_metrics
                    } else {
                        &[]
                    },
                    metric_cycle_index: live.metric_cycle_index,
                    timer_snapshot: input.timer_snapshot,
                    timer_now_unix_ms: input.timer_now_unix_ms,
                    marquee: &live.marquee,
                    measured_title_width_dip: (live.last_title_width_dip > 0.0)
                        .then_some(live.last_title_width_dip),
                    progress: live_progress,
                    phase: live.phase,
                    hovered_cover: !live_edit_mode && live.hovered_zone == controls::HitZone::Cover,
                    hovered_zone: if live_edit_mode {
                        controls::HitZone::None
                    } else {
                        live.last_hover_zone
                    },
                    hover_zone_t: if live_edit_mode {
                        0.0
                    } else {
                        live.hover_zone_t
                    },
                    media_presence_t: live.media_presence_t,
                    cover_hover_zoom_t: 0.0,
                    inline_blur_t: if live_edit_mode {
                        0.0
                    } else {
                        live.inline_blur_t
                    },
                    hovered_inline_button: (!live_edit_mode && live.inline_blur_t > 0.5)
                        .then_some(live.hovered_inline_button)
                        .flatten(),
                    pressed_inline_button: (!live_edit_mode && live.inline_blur_t > 0.5)
                        .then_some(live.pressed_inline_button)
                        .flatten(),
                    hovered_button: (!live_edit_mode).then_some(live.hovered_button).flatten(),
                    pressed_button: (!live_edit_mode).then_some(live.pressed_button).flatten(),
                    edit_mode: live_edit_mode,
                    edit_visual: edit_visual_state.as_ref(),
                };
                let hovered_island_id = (!live_edit_mode)
                    .then_some(live.hovered_island_id.as_deref())
                    .flatten();
                let block_offsets = live.last_block_offsets;
                renderer.draw_media_with_offsets(
                    gpu,
                    active_main,
                    active_detached,
                    &state,
                    block_offsets,
                    &self.region_rects,
                    hovered_island_id,
                    hovered,
                    self.edit_scope,
                    input.fonts,
                )
            } else {
                renderer.draw(
                    gpu,
                    &layout,
                    self.insertion_px,
                    &views,
                    &self.region_rects,
                    alpha,
                )
            };
            match result {
                Ok(PresentOutcome::Presented) => {
                    if !matches!(
                        self.last_present_state,
                        None | Some(PresentOutcome::Presented)
                    ) {
                        af_diagnostics::event_info("AF-HOST-024", "dcomp_present", "recovered");
                    }
                    self.last_present_state = Some(PresentOutcome::Presented);
                    self.dirty = false;
                    self.clear_surface_backoff();
                    if self.layout_animator.is_active() {
                        self.animated_frames += 1;
                    }
                }
                Ok(PresentOutcome::Occluded) => {
                    if self.last_present_state != Some(PresentOutcome::Occluded) {
                        af_diagnostics::event_warn(
                            "AF-HOST-024",
                            "dcomp_present",
                            "occluded",
                            None,
                        );
                    }
                    self.last_present_state = Some(PresentOutcome::Occluded);
                    self.dirty = true;
                    self.surface_occluded = true;
                    self.surface_retry_after = Some(Instant::now() + Duration::from_millis(500));
                }
                Ok(PresentOutcome::RetryLater) => {
                    if self.last_present_state != Some(PresentOutcome::RetryLater) {
                        af_diagnostics::event_warn(
                            "AF-HOST-024",
                            "dcomp_present",
                            "retry_later",
                            None,
                        );
                    }
                    self.last_present_state = Some(PresentOutcome::RetryLater);
                    self.dirty = true;
                    self.surface_occluded = false;
                    self.surface_retry_count = self.surface_retry_count.saturating_add(1);
                    let delay_ms = match self.surface_retry_count {
                        1 => 100,
                        2 => 250,
                        _ => 500,
                    };
                    self.surface_retry_after =
                        Some(Instant::now() + Duration::from_millis(delay_ms));
                }
                Err(error) => {
                    self.hide("present_error");
                    return Err(error);
                }
            }
        }
        self.layout = Some(layout);
        self.views = views;
        let mut should_publish_a11y = false;
        if let Some(live) = self.live.as_mut() {
            if let Some(pending) = pending {
                if pending.note().is_none() {
                    live.pending_note = None;
                    live.double_note = false;
                    live.ql_selected_path = None;
                    live.ql_visual.reset_interaction();
                }
                live.visible = Some(pending);
                should_publish_a11y = true;
            }
            live.detached_visibles = pending_detached;
        }
        if should_publish_a11y {
            self.publish_accessibility();
        }
        self.handle_alpha = alpha;
        if !self.enabled || !self.window_visible {
            self.set_input_transparent(false);
            self.set_window_shown(true);
        }
        self.enabled = true;
        Ok(())
    }
}

pub(in crate::native) fn map_lyric_effect_config(
    mb: &MediaBarVisualSettings,
) -> af_widgets::LyricEffectConfig {
    let axes = mb.resolved_lyric_effect_axes();
    let granularity = match axes.granularity {
        af_contract::settings::LyricHighlightGranularity::Char => {
            af_widgets::LyricHighlightGranularity::Char
        }
        af_contract::settings::LyricHighlightGranularity::Word => {
            af_widgets::LyricHighlightGranularity::Word
        }
        af_contract::settings::LyricHighlightGranularity::Line => {
            af_widgets::LyricHighlightGranularity::Line
        }
    };
    let fill = match axes.fill {
        af_contract::settings::LyricFillStyle::SharpSweep => af_widgets::LyricFillStyle::SharpSweep,
        af_contract::settings::LyricFillStyle::SoftFeather => {
            af_widgets::LyricFillStyle::SoftFeather
        }
        af_contract::settings::LyricFillStyle::WordFade => af_widgets::LyricFillStyle::WordFade,
    };
    let motion = match axes.motion {
        af_contract::settings::LyricMotionStyle::None => af_widgets::LyricMotionStyle::None,
        af_contract::settings::LyricMotionStyle::SpringLift => {
            af_widgets::LyricMotionStyle::SpringLift
        }
        af_contract::settings::LyricMotionStyle::GentleScale => {
            af_widgets::LyricMotionStyle::GentleScale
        }
    };
    af_widgets::LyricEffectConfig {
        granularity,
        fill,
        motion,
        spring_lift_dip: f32::from(axes.spring_lift_tenths_px) / 10.0,
        word_glow: axes.word_glow,
        glow_radius_dip: f32::from(axes.glow_radius_px),
        glow_strength: f32::from(axes.glow_strength) / 100.0,
        unsung_defocus: axes.unsung_defocus,
        inactive_blur_dip: f32::from(axes.inactive_blur_tenths_px) / 10.0,
    }
}

const fn map_lyric_word_effect(
    effect: af_contract::settings::LyricWordEffect,
) -> af_widgets::LyricWordEffectKind {
    match effect {
        af_contract::settings::LyricWordEffect::Sweep => af_widgets::LyricWordEffectKind::Sweep,
        af_contract::settings::LyricWordEffect::Feather => af_widgets::LyricWordEffectKind::Feather,
        af_contract::settings::LyricWordEffect::SpringLift => {
            af_widgets::LyricWordEffectKind::SpringLift
        }
        af_contract::settings::LyricWordEffect::LuminousGlow => {
            af_widgets::LyricWordEffectKind::LuminousGlow
        }
        af_contract::settings::LyricWordEffect::FocusDepth => {
            af_widgets::LyricWordEffectKind::FocusDepth
        }
    }
}

fn active_lyric_index(lines: &[af_lyrics::Line], pos_ms: u64) -> Option<usize> {
    let mut active = None;
    for (idx, line) in lines.iter().enumerate() {
        if line.start_ms <= pos_ms {
            active = Some(idx);
        } else {
            break;
        }
    }
    active
}

fn update_metric_history(
    history: &mut HashMap<MetricItemKind, VecDeque<f32>>,
    last_at_ms: &mut Option<u64>,
    snapshot: Option<&af_contract::metrics::Snapshot>,
) -> bool {
    let Some(snap) = snapshot else {
        return false;
    };
    if *last_at_ms == Some(snap.at_ms) {
        return false;
    }
    *last_at_ms = Some(snap.at_ms);
    let mut push = |kind: MetricItemKind, value: f32| {
        let queue = history.entry(kind).or_default();
        if queue.len() >= MAX_METRIC_HISTORY {
            queue.pop_front();
        }
        queue.push_back(if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        });
    };
    if let Some(cpu) = snap.cpu_percent {
        push(MetricItemKind::Cpu, f32::from(cpu) / 100.0);
    }
    if let Some(mem) = snap.memory_percent {
        push(MetricItemKind::Memory, f32::from(mem) / 100.0);
    }
    if let Some(gpu) = snap.gpu_percent {
        push(MetricItemKind::Gpu, f32::from(gpu) / 100.0);
    }
    if let Some(bytes) = snap.process_working_set_bytes {
        push(
            MetricItemKind::ProcessMemory,
            (bytes as f64 / PROCESS_MEM_SCALE_BYTES) as f32,
        );
    }
    if snap.upload_bytes_per_second.is_some() || snap.download_bytes_per_second.is_some() {
        let total = snap.upload_bytes_per_second.unwrap_or(0.0).max(0.0)
            + snap.download_bytes_per_second.unwrap_or(0.0).max(0.0);
        push(MetricItemKind::Network, (total / NETWORK_SCALE_BPS) as f32);
    }
    true
}

fn build_metric_samples(
    enabled: &[MetricKind],
    snapshot: Option<&af_contract::metrics::Snapshot>,
    history: &HashMap<MetricItemKind, VecDeque<f32>>,
) -> Vec<MetricSample> {
    let Some(snap) = snapshot else {
        return Vec::new();
    };
    let hist = |kind: MetricItemKind| -> Vec<f32> {
        history
            .get(&kind)
            .map(|q| q.iter().copied().collect())
            .unwrap_or_default()
    };
    let mut out = Vec::with_capacity(enabled.len());
    for &kind in enabled {
        match kind {
            MetricKind::Cpu => {
                if let Some(pct) = snap.cpu_percent {
                    out.push(MetricSample {
                        kind: MetricItemKind::Cpu,
                        label: "CPU",
                        value_text: format!("{pct}%"),
                        ratio: (f32::from(pct) / 100.0).clamp(0.0, 1.0),
                        history: hist(MetricItemKind::Cpu),
                    });
                }
            }
            MetricKind::Memory => {
                if let Some(pct) = snap.memory_percent {
                    out.push(MetricSample {
                        kind: MetricItemKind::Memory,
                        label: "MEM",
                        value_text: format!("{pct}%"),
                        ratio: (f32::from(pct) / 100.0).clamp(0.0, 1.0),
                        history: hist(MetricItemKind::Memory),
                    });
                }
            }
            MetricKind::Gpu => {
                if let Some(pct) = snap.gpu_percent {
                    out.push(MetricSample {
                        kind: MetricItemKind::Gpu,
                        label: "GPU",
                        value_text: format!("{pct}%"),
                        ratio: (f32::from(pct) / 100.0).clamp(0.0, 1.0),
                        history: hist(MetricItemKind::Gpu),
                    });
                }
            }
            MetricKind::ProcessMemory => {
                if let Some(bytes) = snap.process_working_set_bytes {
                    out.push(MetricSample {
                        kind: MetricItemKind::ProcessMemory,
                        label: "APP",
                        value_text: format_bytes(bytes),
                        ratio: (bytes as f64 / PROCESS_MEM_SCALE_BYTES).clamp(0.0, 1.0) as f32,
                        history: hist(MetricItemKind::ProcessMemory),
                    });
                }
            }
            MetricKind::Network => {
                if snap.upload_bytes_per_second.is_some()
                    || snap.download_bytes_per_second.is_some()
                {
                    let total = snap.upload_bytes_per_second.unwrap_or(0.0).max(0.0)
                        + snap.download_bytes_per_second.unwrap_or(0.0).max(0.0);
                    out.push(MetricSample {
                        kind: MetricItemKind::Network,
                        label: "NET",
                        value_text: format_rate(total),
                        ratio: (total / NETWORK_SCALE_BPS).clamp(0.0, 1.0) as f32,
                        history: hist(MetricItemKind::Network),
                    });
                }
            }
        }
    }
    out
}

fn format_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= GIB_F64 {
        format!("{:.1}G", b / GIB_F64)
    } else {
        format!("{}M", (b / MIB_F64).round() as u64)
    }
}

fn format_rate(bytes_per_sec: f64) -> String {
    let rate = if bytes_per_sec.is_finite() {
        bytes_per_sec.max(0.0)
    } else {
        0.0
    };
    if rate >= MIB_F64 {
        format!("{:.1}M", rate / MIB_F64)
    } else if rate >= KIB_F64 {
        format!("{}K", (rate / KIB_F64).round() as u64)
    } else {
        format!("{}B", rate.round() as u64)
    }
}

fn merge_wake_deadlines(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn needs_raise_above_explorer(preceding_siblings: &[(u32, bool)], explorer_pid: u32) -> bool {
    explorer_pid != 0
        && preceding_siblings
            .iter()
            .any(|&(pid, visible)| visible && pid == explorer_pid)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use af_components::Unit;

    use super::{
        AutoWidthArgs, AutoWidthDamper, compute_auto_width_dip, merge_wake_deadlines,
        needs_raise_above_explorer,
    };

    fn sample_args(visible_units: &[Unit]) -> AutoWidthArgs<'_> {
        AutoWidthArgs {
            has_song: true,
            vertical: false,
            cross_dip: 40.0,
            bottom_progress: false,
            hide_playback_buttons: false,
            button_dip: 22.0,
            button_gap_dip: 2.0,
            inline_controls: false,
            cover_aspect: Some(1.0),
            visible_units,
            spectrum_pref_dip: 64.0,
            metrics_pref_dip: 52.0,
            showing_lyrics: false,
            lyric_content_width_dip: 0.0,
            last_title_width_dip: 100.0,
            lyrics_inner_pad_dip: 4.0,
            text_inner_pad_dip: 2.0,
            min_dip: 120.0,
            max_dip: 500.0,
        }
    }

    #[test]
    fn raises_only_when_visible_explorer_sibling_precedes_host() {
        let explorer = 1000;
        let third_party = 2000;
        assert!(!needs_raise_above_explorer(&[], explorer));
        assert!(!needs_raise_above_explorer(&[(explorer, true)], 0));
        assert!(!needs_raise_above_explorer(&[(explorer, false)], explorer));
        assert!(!needs_raise_above_explorer(
            &[(third_party, true), (explorer, false)],
            explorer
        ));
        assert!(needs_raise_above_explorer(
            &[(third_party, true), (explorer, true)],
            explorer
        ));
        assert!(needs_raise_above_explorer(&[(explorer, true)], explorer));
    }

    #[test]
    fn merge_wake_deadlines_picks_earliest_active_deadline() {
        let now = Instant::now();
        let soon = now + Duration::from_millis(120);
        let later = now + Duration::from_millis(900);
        assert_eq!(merge_wake_deadlines(None, None), None);
        assert_eq!(merge_wake_deadlines(Some(soon), None), Some(soon));
        assert_eq!(merge_wake_deadlines(None, Some(later)), Some(later));
        assert_eq!(merge_wake_deadlines(Some(later), Some(soon)), Some(soon));
        assert_eq!(merge_wake_deadlines(Some(soon), Some(later)), Some(soon));
    }

    #[test]
    fn auto_width_damper_ignores_deadzone_and_settles_smoothly() {
        let mut damper = AutoWidthDamper::default();
        assert_eq!(damper.current_dip(), None);
        assert!(damper.is_settled());

        let (initial, animating) = damper.update(200.0, 120.0, 480.0, 1.0 / 60.0, false);
        assert_eq!(initial, 200.0);
        assert!(!animating);
        assert!(damper.is_settled());
        assert_eq!(damper.current_dip(), Some(200.0));

        // 缩窄方向在 24 DIP 迟滞带内微小波动不触发动画，防歌词行长抖动。
        let (dead, animating) = damper.update(182.0, 120.0, 480.0, 1.0 / 60.0, false);
        assert_eq!(dead, 200.0);
        assert!(!animating);
        assert!(damper.is_settled());

        // 增宽方向超过 2 DIP 立即触发撑开，防止第二行较长时被省略号截断。
        let (grow_step, grow_anim) = damper.update(216.0, 120.0, 480.0, 1.0 / 60.0, false);
        assert!(grow_anim);
        assert!((200.0..=216.0).contains(&grow_step));
        for _ in 0..180 {
            let (_, moving) = damper.update(216.0, 120.0, 480.0, 1.0 / 60.0, false);
            if !moving {
                break;
            }
        }
        assert_eq!(damper.current_dip(), Some(216.0));

        // 大幅变化平滑推进并最终收敛静止。
        let (first_step, animating) = damper.update(320.0, 120.0, 480.0, 1.0 / 60.0, false);
        assert!(animating);
        assert!(first_step > 200.0 && first_step < 320.0);
        let mut settled = false;
        let mut final_dip = first_step;
        for _ in 0..180 {
            let (dip, moving) = damper.update(320.0, 120.0, 480.0, 1.0 / 60.0, false);
            final_dip = dip;
            if !moving {
                settled = true;
                break;
            }
        }
        assert!(settled);
        assert_eq!(final_dip, 320.0);
        assert!(damper.is_settled());
    }

    #[test]
    fn auto_width_damper_freezes_while_hovering_and_resumes_after_300ms() {
        let mut damper = AutoWidthDamper::default();
        let t0 = Instant::now();
        let (init, animating, wake) =
            damper.update_with_hover(240.0, 120.0, 560.0, 1.0 / 60.0, false, false, t0);
        assert_eq!(init, 240.0);
        assert!(!animating);
        assert_eq!(wake, None);

        // 悬停期间即使歌词宽剧烈变化也不伸缩，并立即冻结。
        let (locked, animating, wake) = damper.update_with_hover(
            420.0,
            120.0,
            560.0,
            1.0 / 60.0,
            false,
            true,
            t0 + Duration::from_millis(20),
        );
        assert_eq!(locked, 240.0);
        assert!(!animating);
        assert_eq!(wake, None);

        // 指针离开后 300ms 内仍保持锁定并上报准确唤醒 deadline。
        let leave_at = t0 + Duration::from_millis(100);
        let (still_locked, animating, wake_deadline) =
            damper.update_with_hover(420.0, 120.0, 560.0, 1.0 / 60.0, false, false, leave_at);
        assert_eq!(still_locked, 240.0);
        assert!(!animating);
        assert_eq!(wake_deadline, Some(leave_at + Duration::from_millis(300)));

        let (mid_locked, animating, _) = damper.update_with_hover(
            420.0,
            120.0,
            560.0,
            1.0 / 60.0,
            false,
            false,
            leave_at + Duration::from_millis(250),
        );
        assert_eq!(mid_locked, 240.0);
        assert!(!animating);

        // 超过 300ms 后恢复平滑伸缩。
        let (resumed, animating, wake_after) = damper.update_with_hover(
            420.0,
            120.0,
            560.0,
            1.0 / 60.0,
            false,
            false,
            leave_at + Duration::from_millis(300),
        );
        assert!(animating);
        assert!(resumed > 240.0 && resumed < 420.0);
        assert_eq!(wake_after, None);
    }

    #[test]
    fn auto_width_damper_clamps_bounds_and_handles_reduced_motion() {
        let mut damper = AutoWidthDamper::default();
        let (val, animating) = damper.update(50.0, 300.0, 140.0, 1.0 / 60.0, false);
        assert_eq!(val, 140.0);
        assert!(!animating);

        let (same, animating) = damper.update(f32::NAN, 140.0, 300.0, 1.0 / 60.0, false);
        assert_eq!(same, 140.0);
        assert!(!animating);

        // 抵达上界即使变化小于死区也应精确贴边。
        let (near_hi, _) = damper.update(296.0, 140.0, 300.0, 0.0, true);
        assert_eq!(near_hi, 296.0);
        let (at_hi, animating) = damper.update(340.0, 140.0, 300.0, 0.0, true);
        assert_eq!(at_hi, 300.0);
        assert!(!animating);

        // reduced_motion 立即落位。
        let (jumped, animating) = damper.update(180.0, 140.0, 300.0, 1.0 / 60.0, true);
        assert_eq!(jumped, 180.0);
        assert!(!animating);
        assert!(damper.is_settled());
    }

    #[test]
    fn compute_auto_width_dip_returns_none_without_song_or_vertical() {
        let units = [Unit::Cover, Unit::TrackText];
        let mut no_song = sample_args(&units);
        no_song.has_song = false;
        assert_eq!(compute_auto_width_dip(no_song), None);

        let mut vertical = sample_args(&units);
        vertical.vertical = true;
        assert_eq!(compute_auto_width_dip(vertical), None);

        assert_eq!(compute_auto_width_dip(sample_args(&[])), None);
    }

    #[test]
    fn compute_auto_width_dip_handles_units_lyrics_and_clamping() {
        let base_units = [Unit::Cover, Unit::TrackText, Unit::Playback];
        let base = compute_auto_width_dip(sample_args(&base_units)).expect("base width");
        // 2*2 + (40 + 104 + 66) + 3*4 + 4 = 230
        assert_eq!(base, 230.0);

        let full_units = [
            Unit::Cover,
            Unit::TrackText,
            Unit::Lyrics,
            Unit::Playback,
            Unit::Spectrum,
            Unit::Metrics,
        ];
        let mut with_extras = sample_args(&full_units);
        with_extras.max_dip = 700.0;
        let extra = compute_auto_width_dip(with_extras).expect("extra width");
        assert!(extra > base);

        let mut with_lyrics = sample_args(&[Unit::TrackText, Unit::Lyrics]);
        with_lyrics.showing_lyrics = true;
        with_lyrics.lyric_content_width_dip = 150.0;
        // 2*2 + (150 + 8) + 0 + 4 = 166
        assert_eq!(compute_auto_width_dip(with_lyrics), Some(166.0));

        // 歌词首帧未塑形回退到标题宽度。
        let mut lyrics_fallback = sample_args(&[Unit::TrackText, Unit::Lyrics]);
        lyrics_fallback.showing_lyrics = true;
        lyrics_fallback.lyric_content_width_dip = 0.0;
        lyrics_fallback.last_title_width_dip = 100.0;
        // 2*2 + (100 + 4) + 0 + 4 = 112 -> clamp to min 120
        assert_eq!(compute_auto_width_dip(lyrics_fallback), Some(120.0));

        let mut only_lyrics = sample_args(&[Unit::Lyrics]);
        only_lyrics.min_dip = 40.0;
        only_lyrics.lyric_content_width_dip = 0.0;
        // 2*2 + 72 + 4 = 80
        assert_eq!(compute_auto_width_dip(only_lyrics), Some(80.0));

        // 超长标题夹取 max_dip，极短标题夹取 min_dip。
        let mut long_title = sample_args(&[Unit::TrackText]);
        long_title.last_title_width_dip = 900.0;
        long_title.max_dip = 420.0;
        assert_eq!(compute_auto_width_dip(long_title), Some(420.0));

        let mut short_title = sample_args(&[Unit::TrackText]);
        short_title.last_title_width_dip = 12.0;
        short_title.min_dip = 140.0;
        assert_eq!(compute_auto_width_dip(short_title), Some(140.0));
    }

    #[test]
    fn inline_blur_leave_debounce_completes_fade_out_to_zero_fps_without_deadlock() {
        let mut live = super::LiveHost::default();
        let t0 = Instant::now();

        // 悬停歌词/标题区渐显至 1.0 后停止动画。
        live.hovered_inline_zone = true;
        assert!(live.step_inline_blur(true, false, 0.0, t0, false));
        assert!(!live.step_inline_blur(true, false, 0.2, t0 + Duration::from_millis(200), false));
        assert_eq!(live.inline_blur_t, 1.0);
        assert_eq!(live.inline_leave_since, None);
        assert_eq!(live.inline_leave_wake_at, None);

        // 鼠标移出（暂停态）：记录 inline_leave_since，160ms 防抖期间保持 1.0 且不空转，仅设定时唤醒。
        let leave_at = t0 + Duration::from_millis(250);
        live.hovered_inline_zone = false;
        assert!(!live.step_inline_blur(true, false, 0.0, leave_at, false));
        assert_eq!(live.inline_blur_t, 1.0);
        assert_eq!(live.inline_leave_since, Some(leave_at));
        assert_eq!(
            live.inline_leave_wake_at,
            Some(leave_at + super::INLINE_BLUR_LEAVE_DEBOUNCE)
        );

        // 防抖期未满（100ms）：仍保持 1.0 且沿用初始离开时刻。
        let mid_debounce = leave_at + Duration::from_millis(100);
        assert!(!live.step_inline_blur(true, false, 0.016, mid_debounce, false));
        assert_eq!(live.inline_blur_t, 1.0);
        assert_eq!(live.inline_leave_since, Some(leave_at));

        // 满 160ms 唤醒：开始回落且保留 inline_leave_since 直到归零，绝不重拉回 1.0。
        let mut now = leave_at + super::INLINE_BLUR_LEAVE_DEBOUNCE;
        assert!(live.step_inline_blur(true, false, 0.0, now, false));
        assert_eq!(live.inline_leave_since, Some(leave_at));
        assert_eq!(live.inline_leave_wake_at, None);

        let mut settled = false;
        let mut prev_t = live.inline_blur_t;
        for _ in 0..30 {
            now += Duration::from_millis(16);
            let animating = live.step_inline_blur(true, false, 0.016, now, false);
            assert!(live.inline_blur_t <= prev_t);
            prev_t = live.inline_blur_t;
            if !animating {
                settled = true;
                break;
            }
            assert_eq!(live.inline_leave_since, Some(leave_at));
            assert_eq!(live.inline_leave_wake_at, None);
        }
        assert!(settled);
        assert_eq!(live.inline_blur_t, 0.0);
        assert_eq!(live.inline_leave_since, None);
        assert_eq!(live.inline_leave_wake_at, None);

        // 归零后继续推进保持 0 FPS 静止。
        now += Duration::from_millis(16);
        assert!(!live.step_inline_blur(true, false, 0.016, now, false));
        assert_eq!(live.inline_blur_t, 0.0);
        assert_eq!(live.inline_leave_since, None);
        assert_eq!(live.inline_leave_wake_at, None);
    }

    #[test]
    fn inline_blur_suppress_and_reenter_behave_cleanly() {
        let mut live = super::LiveHost::default();
        let t0 = Instant::now();
        live.hovered_inline_zone = true;
        live.inline_blur_t = 1.0;
        live.hovered_inline_button = Some(1);
        live.pressed_inline_button = Some(1);

        // 移出后 80ms 内重新移入：取消离场计时并保持 1.0。
        live.hovered_inline_zone = false;
        assert!(!live.step_inline_blur(true, false, 0.0, t0, false));
        assert_eq!(live.inline_leave_since, Some(t0));
        live.hovered_inline_zone = true;
        let reenter_at = t0 + Duration::from_millis(80);
        assert!(!live.step_inline_blur(true, false, 0.016, reenter_at, false));
        assert_eq!(live.inline_blur_t, 1.0);
        assert_eq!(live.inline_leave_since, None);
        assert_eq!(live.inline_leave_wake_at, None);

        // 外部抑制（如弹窗打开或封面预览悬停）：无视 hovered_inline_zone，跳过防抖立即收起并清空按钮态。
        let t1 = t0 + Duration::from_millis(100);
        assert!(live.step_inline_blur(true, true, 0.016, t1, false));
        assert!(live.inline_blur_t < 1.0);
        assert_eq!(live.inline_leave_since, None);
        assert_eq!(live.hovered_inline_button, None);
        assert_eq!(live.pressed_inline_button, None);

        // reduced_motion 下抑制一步归零。
        assert!(!live.step_inline_blur(true, true, 0.0, t1 + Duration::from_millis(16), true));
        assert_eq!(live.inline_blur_t, 0.0);
        assert_eq!(live.inline_leave_since, None);

        // 抑制态即使悬停也不再触发。
        assert!(!live.step_inline_blur(true, true, 0.05, t1 + Duration::from_millis(66), false));
        assert_eq!(live.inline_blur_t, 0.0);
    }

    #[test]
    fn inline_blur_ignores_hovered_bar_without_hovered_inline_zone() {
        let mut live = super::LiveHost::default();
        let t0 = Instant::now();
        live.hovered_bar = true;
        live.hovered_inline_zone = false;
        assert!(!live.step_inline_blur(true, false, 0.1, t0, false));
        assert_eq!(live.inline_blur_t, 0.0);
        assert_eq!(live.inline_leave_since, None);
        assert_eq!(live.inline_leave_wake_at, None);

        live.hovered_inline_zone = true;
        assert!(live.step_inline_blur(true, false, 0.05, t0 + Duration::from_millis(50), false));
        assert!(live.inline_blur_t > 0.0);
    }

    #[test]
    fn compute_auto_width_dip_ignores_bottom_progress_and_respects_inline_min_width() {
        let units = [Unit::Cover, Unit::TrackText, Unit::Playback];
        let mut no_bp = sample_args(&units);
        no_bp.bottom_progress = false;
        let mut with_bp = sample_args(&units);
        with_bp.bottom_progress = true;
        assert_eq!(
            compute_auto_width_dip(no_bp),
            compute_auto_width_dip(with_bp)
        );

        let text_only = [Unit::TrackText];
        let mut normal = sample_args(&text_only);
        normal.min_dip = 40.0;
        normal.last_title_width_dip = 10.0;
        normal.inline_controls = false;
        normal.button_dip = 24.0;
        normal.button_gap_dip = 4.0;
        let normal_w = compute_auto_width_dip(normal).expect("normal width");

        let mut inline = sample_args(&text_only);
        inline.min_dip = 40.0;
        inline.last_title_width_dip = 10.0;
        inline.inline_controls = true;
        inline.button_dip = 24.0;
        inline.button_gap_dip = 4.0;
        let inline_w = compute_auto_width_dip(inline).expect("inline width");
        let expected_inline_min = super::controls::inline_controls_min_width_dip(24.0, 4.0);
        assert!(inline_w >= expected_inline_min);
        assert!(inline_w > normal_w);
    }

    #[test]
    fn exit_edit_mode_clears_edit_hover_cursor_and_queued_events() {
        use std::{cell::RefCell, rc::Rc};

        use af_contract::settings::TaskbarPlacementMode;
        use af_taskbar::{Acceptance, Identity, Span, edit::Edit};
        use windows::Win32::{
            Foundation::{HWND, RECT},
            UI::WindowsAndMessaging::{IDC_SIZEWE, LoadCursorW},
        };

        let identity = Identity {
            hwnd: 1,
            generation: 1,
            dpi: 96,
            length_px: 1920,
            thickness_px: 48,
            vertical: false,
        };
        let inbox = Rc::new(RefCell::new(super::super::win32::Inbox::default()));
        {
            let mut state = inbox.borrow_mut();
            // SAFETY: 读取系统共享只读光标句柄，不转移所有权。
            state.cursor = unsafe { LoadCursorW(None, IDC_SIZEWE).unwrap_or_default() };
            state.events.push_back(super::super::win32::Event::Paint);
        }
        let mut host = super::Host {
            hwnd: HWND::default(),
            parent: HWND::default(),
            inbox: Rc::clone(&inbox),
            renderer: None,
            identity: identity.clone(),
            screen: RECT::default(),
            stable_screen: RECT::default(),
            display: "primary".into(),
            placement_mode: TaskbarPlacementMode::Auto,
            center_adjacent_side: None,
            islands: vec![],
            base_main_preferred_dip: None,
            edit_entry_width_dip: None,
            auto_width_disable_pending: false,
            gate: Acceptance::default(),
            probe: None,
            layout: None,
            target: None,
            layout_animator: super::TaskbarLayoutAnimator::default(),
            pending_transition_from: None,
            preview: Some(af_taskbar::Layout {
                identity: identity.clone(),
                safe: vec![],
                islands: vec![],
                hidden: vec![],
            }),
            insertion_px: Some(24),
            edit_mode: true,
            edit_scope: super::TaskbarEditScope::MediaBar,
            region_rects: vec![],
            views: vec![],
            hovered: Some("main".into()),
            hover_since: Instant::now(),
            handle_alpha: 1.0,
            reduced_motion: false,
            animated_frames: 0,
            drag: Some(super::Drag {
                edit: Edit::new(identity, &[]),
                id: "main".into(),
                origin: super::POINT::default(),
                original: Span { start: 0, end: 100 },
                resize: true,
                resize_edge: Some(super::render::EditEdge::Right),
                split: None,
                reorder_index: None,
                started: true,
                valid: true,
                hud_text: Some("100 DIP".into()),
            }),
            stable_since: Instant::now(),
            last_request_ms: 0,
            location_dirty_at: None,
            sampled_is_light: None,
            sampled_bg_luminance: None,
            fullscreen_occluded: false,
            last_present_state: None,
            surface_retry_count: 0,
            surface_retry_after: None,
            surface_occluded: false,
            motion: super::TaskbarMotionState::default(),
            last_motion_sample_at: Instant::now(),
            input_transparent: false,
            window_visible: true,
            moving: false,
            dirty: false,
            dirty_persisted: false,
            hover_edit_edge: Some(super::render::EditEdge::Right),
            last_edit_visual: Some(super::render::EditVisualState {
                dragging: true,
                valid: true,
                active_edge: Some(super::render::EditEdge::Right),
                insertion_px: Some(24),
                hud_text: Some("100 DIP".into()),
            }),
            enabled: true,
            live: None,
        };

        host.exit_edit_mode();

        assert!(!host.edit_mode);
        assert!(host.drag.is_none());
        assert!(host.preview.is_none());
        assert_eq!(host.insertion_px, None);
        assert_eq!(host.hovered, None);
        assert_eq!(host.hover_edit_edge, None);
        assert_eq!(host.last_edit_visual, None);
        assert_eq!(host.handle_alpha, 0.0);
        assert!(host.dirty);
        let state = host.inbox.borrow();
        assert_eq!(state.cursor, super::HCURSOR::default());
        assert!(state.events.is_empty());
    }

    #[test]
    fn enter_edit_mode_preserves_auto_width_in_48px_taskbar_slot() {
        use std::{cell::RefCell, rc::Rc};

        use af_contract::settings::TaskbarPlacementMode;
        use af_taskbar::{Acceptance, Anchor, EdgeAlign, Identity, Island, Placement, Span};
        use windows::Win32::Foundation::{HWND, RECT};

        let identity = Identity {
            hwnd: 2,
            generation: 1,
            dpi: 96,
            length_px: 1920,
            thickness_px: 48,
            vertical: false,
        };
        let mut prefs = super::preferences::Preferences::default();
        prefs.media_bar.auto_width = true;
        prefs.media_bar.lyrics_lines = 2;

        let mut host = super::Host {
            hwnd: HWND::default(),
            parent: HWND::default(),
            inbox: Rc::new(RefCell::new(super::super::win32::Inbox::default())),
            renderer: None,
            identity: identity.clone(),
            screen: RECT {
                left: 0,
                top: 1032,
                right: 1920,
                bottom: 1080,
            },
            stable_screen: RECT {
                left: 0,
                top: 1032,
                right: 1920,
                bottom: 1080,
            },
            display: "primary".into(),
            placement_mode: TaskbarPlacementMode::Auto,
            center_adjacent_side: None,
            islands: vec![Island {
                id: "main".into(),
                main: true,
                anchor: Anchor::Widgets,
                edge_align: EdgeAlign::Start,
                offset_dip: 0.0,
                preferred_dip: 268.0,
                min_dip: 160.0,
                width: af_taskbar::Width::Fixed,
                weight: 1,
                priority: 0,
                members: vec![],
            }],
            base_main_preferred_dip: Some(460.0),
            edit_entry_width_dip: None,
            auto_width_disable_pending: false,
            gate: Acceptance::default(),
            probe: None,
            layout: Some(af_taskbar::Layout {
                identity: identity.clone(),
                safe: vec![Span {
                    start: 0,
                    end: 1920,
                }],
                islands: vec![Placement {
                    id: "main".into(),
                    span: Span {
                        start: 100,
                        end: 368,
                    },
                    safe: Span {
                        start: 0,
                        end: 1920,
                    },
                }],
                hidden: vec![],
            }),
            target: None,
            layout_animator: super::TaskbarLayoutAnimator::default(),
            pending_transition_from: None,
            preview: None,
            insertion_px: None,
            edit_mode: false,
            edit_scope: super::TaskbarEditScope::MediaBar,
            region_rects: vec![],
            views: vec![],
            hovered: None,
            hover_since: Instant::now(),
            handle_alpha: 0.0,
            reduced_motion: false,
            animated_frames: 0,
            drag: None,
            stable_since: Instant::now(),
            last_request_ms: 0,
            location_dirty_at: None,
            sampled_is_light: None,
            sampled_bg_luminance: None,
            fullscreen_occluded: false,
            last_present_state: None,
            surface_retry_count: 0,
            surface_retry_after: None,
            surface_occluded: false,
            motion: super::TaskbarMotionState::default(),
            last_motion_sample_at: Instant::now(),
            input_transparent: false,
            window_visible: true,
            moving: false,
            dirty: false,
            dirty_persisted: false,
            hover_edit_edge: None,
            last_edit_visual: None,
            enabled: true,
            live: None,
        };

        host.enter_edit_mode(&prefs);
        assert!(host.edit_mode);
        assert_eq!(host.edit_entry_width_dip, Some(268.0));
        assert_eq!(host.islands[0].preferred_dip, 268.0);

        // 退出后清除锁定宽并恢复静态配置。
        host.exit_edit_mode();
        assert!(!host.edit_mode);
        assert_eq!(host.edit_entry_width_dip, None);
    }

    #[test]
    fn hover_zone_and_media_presence_smoothly_settle_to_zero_fps_and_respect_reduced() {
        let mut live = super::LiveHost::default();

        // 1) 统一分块 hover 平滑进入、切换与退出归零（~110ms）。
        let (anim, changed) = live.step_hover_zone(super::controls::HitZone::Metrics, 0.055, false);
        assert!(anim && changed);
        assert_eq!(live.last_hover_zone, super::controls::HitZone::Metrics);
        assert!(live.hover_zone_t > 0.4 && live.hover_zone_t < 0.6);

        let (anim, _) = live.step_hover_zone(super::controls::HitZone::Metrics, 0.08, false);
        assert!(!anim);
        assert_eq!(live.hover_zone_t, 1.0);

        // 移出后淡出至 0 并清空 last_hover_zone，随后保持 0 FPS。
        let (anim, changed) = live.step_hover_zone(super::controls::HitZone::None, 0.055, false);
        assert!(anim && changed);
        assert_eq!(live.last_hover_zone, super::controls::HitZone::Metrics);
        let (anim, _) = live.step_hover_zone(super::controls::HitZone::None, 0.08, false);
        assert!(!anim);
        assert_eq!(live.hover_zone_t, 0.0);
        assert_eq!(live.last_hover_zone, super::controls::HitZone::None);

        // Reduced 模式瞬时切换。
        let (anim, changed) = live.step_hover_zone(super::controls::HitZone::Cover, 0.0, true);
        assert!(!anim && changed);
        assert_eq!(live.hover_zone_t, 1.0);
        let (anim, changed) = live.step_hover_zone(super::controls::HitZone::None, 0.0, true);
        assert!(!anim && changed);
        assert_eq!(live.hover_zone_t, 0.0);

        // 2) 无媒体 ↔ 有媒体过渡：冷启动首帧直接落位，随后切态约 180ms 平滑过渡并停帧。
        let (anim, _) = live.step_media_presence(false, 0.0, false);
        assert!(!anim);
        assert_eq!(live.media_presence_t, 0.0);

        let (anim, changed) = live.step_media_presence(true, 0.09, false);
        assert!(anim && changed);
        assert!(live.media_presence_t > 0.5 && live.media_presence_t < 1.0);

        let (anim, _) = live.step_media_presence(true, 0.12, false);
        assert!(!anim);
        assert_eq!(live.media_presence_t, 1.0);

        // 稳态继续步进返回 (false, false)。
        assert_eq!(live.step_media_presence(true, 0.016, false), (false, false));

        // Reduced 模式瞬时切回无媒体。
        let (anim, changed) = live.step_media_presence(false, 0.0, true);
        assert!(!anim && changed);
        assert_eq!(live.media_presence_t, 0.0);
    }

    #[test]
    fn track_text_auto_width_takes_max_of_title_and_longer_artist() {
        let mut fonts = af_render::new_font_system();
        let skin = af_skin::Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
        let family = af_render::FontFamily::SansSerif;
        let (title_w, two_line_w) = super::measure_track_text_widths_dip(
            &mut fonts,
            "晴天",
            "周杰伦 (Jay Chou) - 叶惠美 2003 珍藏版",
            af_contract::settings::TextLayoutMode::TwoLineAdaptive,
            skin.typography.taskbar_primary_dip,
            skin.typography.taskbar_secondary_dip,
            skin.typography.weights.medium,
            skin.typography.weights.regular,
            family,
        );
        assert!(title_w > 0.0);
        assert!(
            two_line_w > title_w,
            "expected longer artist ({two_line_w}) > title ({title_w})"
        );

        let (_, single_line_w) = super::measure_track_text_widths_dip(
            &mut fonts,
            "晴天",
            "周杰伦",
            af_contract::settings::TextLayoutMode::SingleLine,
            skin.typography.taskbar_primary_dip,
            skin.typography.taskbar_secondary_dip,
            skin.typography.weights.medium,
            skin.typography.weights.regular,
            family,
        );
        assert!(single_line_w > title_w);
    }

    #[test]
    fn edit_mode_auto_width_preserves_width_across_alignment_switches_and_no_media_units() {
        use af_contract::settings::TaskbarPlacementMode;
        use af_taskbar::{Acceptance, Identity};
        use std::{cell::RefCell, rc::Rc};
        use windows::Win32::Foundation::{HWND, RECT};

        // 无媒体态仅快启小音符时自动宽紧凑适配 Hero 槽位（不被 min_dip=220 强撑）。
        let mut idle_args = sample_args(&[Unit::QuickLaunch]);
        idle_args.has_song = false;
        idle_args.min_dip = 220.0;
        let idle_w = compute_auto_width_dip(idle_args).expect("idle quick launch width");
        assert!((34.0..=44.0).contains(&idle_w), "idle_w={idle_w}");

        // 无媒体态勾选监控后自动宽立即撑开。
        let mut idle_with_metrics = sample_args(&[Unit::QuickLaunch, Unit::Metrics]);
        idle_with_metrics.has_song = false;
        idle_with_metrics.min_dip = 220.0;
        let expanded_w =
            compute_auto_width_dip(idle_with_metrics).expect("idle with metrics width");
        assert!(expanded_w > idle_w + 50.0);

        // 编辑模式下开启 auto_width 时，desired_auto_width_dip 不被 edit_mode 屏蔽，切对齐不塌缩回旧静态宽度。
        let live = super::LiveHost {
            auto_width_dip: Some(360.0),
            auto_width_active: true,
            ..Default::default()
        };
        let mut prefs = super::preferences::Preferences::default()
            .with_media_bar_placement(Some(TaskbarPlacementMode::Left), Some(true));
        let mut host = super::Host {
            hwnd: HWND::default(),
            parent: HWND::default(),
            inbox: Rc::new(RefCell::new(super::Inbox::default())),
            renderer: None,
            identity: Identity {
                hwnd: 1,
                generation: 1,
                dpi: 96,
                vertical: false,
                length_px: 1920,
                thickness_px: 48,
            },
            screen: RECT {
                left: 0,
                top: 1032,
                right: 1920,
                bottom: 1080,
            },
            stable_screen: RECT {
                left: 0,
                top: 1032,
                right: 1920,
                bottom: 1080,
            },
            display: "primary".into(),
            placement_mode: TaskbarPlacementMode::Left,
            center_adjacent_side: None,
            islands: prefs.taskbar_islands("primary"),
            base_main_preferred_dip: None,
            edit_entry_width_dip: None,
            auto_width_disable_pending: false,
            gate: Acceptance::default(),
            probe: None,
            layout: None,
            target: None,
            layout_animator: super::TaskbarLayoutAnimator::default(),
            pending_transition_from: None,
            preview: None,
            insertion_px: None,
            edit_mode: false,
            edit_scope: super::TaskbarEditScope::MediaBar,
            region_rects: vec![],
            views: vec![],
            hovered: None,
            hover_since: Instant::now(),
            handle_alpha: 0.0,
            reduced_motion: true,
            animated_frames: 0,
            drag: None,
            stable_since: Instant::now(),
            last_request_ms: 0,
            location_dirty_at: None,
            sampled_is_light: None,
            sampled_bg_luminance: None,
            fullscreen_occluded: false,
            last_present_state: None,
            surface_retry_count: 0,
            surface_retry_after: None,
            surface_occluded: false,
            motion: super::TaskbarMotionState::default(),
            last_motion_sample_at: Instant::now(),
            input_transparent: false,
            window_visible: false,
            moving: false,
            dirty: false,
            dirty_persisted: false,
            hover_edit_edge: None,
            last_edit_visual: None,
            enabled: true,
            live: Some(live),
        };
        host.enter_edit_mode_with_scope(&prefs, super::TaskbarEditScope::MediaBar);
        assert_eq!(host.desired_auto_width_dip(), Some(360.0));
        assert_eq!(
            host.islands
                .iter()
                .find(|i| i.main)
                .map(|i| i.preferred_dip),
            Some(360.0)
        );
        // 切换右对齐后仍保持 360 DIP，不塌缩回旧静态宽度。
        prefs = prefs.with_media_bar_placement(Some(TaskbarPlacementMode::Right), Some(true));
        host.edit_entry_width_dip = None;
        host.sync_islands_from_prefs(&prefs, true);
        assert_eq!(
            host.islands
                .iter()
                .find(|i| i.main)
                .map(|i| i.preferred_dip),
            Some(360.0)
        );
    }

    #[test]
    fn taskbar_layout_animator_spring_drag_zero_latency_and_reduced_motion() {
        use af_motion::MotionPolicy;
        use af_taskbar::{Identity, Layout, Placement, Span};

        let make_layout = |main_span: Span, timer_span: Span, safe: Span| Layout {
            identity: Identity {
                hwnd: 1,
                generation: 1,
                dpi: 96,
                length_px: 1920,
                thickness_px: 48,
                vertical: false,
            },
            safe: vec![safe],
            islands: vec![
                Placement {
                    id: "main".into(),
                    span: main_span,
                    safe,
                },
                Placement {
                    id: "timer".into(),
                    span: timer_span,
                    safe,
                },
            ],
            hidden: vec![],
        };

        let safe = Span {
            start: 0,
            end: 1000,
        };
        let initial = make_layout(
            Span {
                start: 200,
                end: 440,
            },
            Span {
                start: 700,
                end: 820,
            },
            safe,
        );
        let target = make_layout(
            Span {
                start: 320,
                end: 560,
            },
            Span {
                start: 700,
                end: 820,
            },
            safe,
        );

        let mut animator = super::TaskbarLayoutAnimator::default();
        animator.snap_to_layout(&initial);
        assert!(!animator.is_active());

        // 1) 避障让位：克制弹簧在 160~220ms 视觉落位、全程零过冲、夹取在 safe 内且两两无重叠，收敛后停帧。
        let t0 = Instant::now();
        animator.update_target(&target, None, MotionPolicy::Standard, false);
        assert!(animator.is_active());

        let frame0 = animator.step(&target, t0, MotionPolicy::Standard);
        assert_eq!(frame0.islands[0].span.start, 200);

        let mut prev_start = frame0.islands[0].span.start;
        let mut prev_end = frame0.islands[0].span.end;
        let mut visually_settled_ms = None;
        let mut settled_at_ms = None;
        for step_idx in 1..=45 {
            let now = t0 + Duration::from_millis(step_idx * 16);
            let frame = animator.step(&target, now, MotionPolicy::Standard);
            let m = frame.islands[0].span;
            let t = frame.islands[1].span;
            assert!(safe.contains(m) && safe.contains(t));
            assert!(m.end <= t.start || t.end <= m.start);
            assert!(m.start >= prev_start && m.start <= 320);
            assert!(m.end >= prev_end && m.end <= 560);
            prev_start = m.start;
            prev_end = m.end;
            let elapsed_ms = step_idx * 16;
            if visually_settled_ms.is_none()
                && (m.start - 320).abs() <= 3
                && (m.end - 560).abs() <= 3
            {
                visually_settled_ms = Some(elapsed_ms);
            }
            if !animator.is_active() {
                assert_eq!(frame, target);
                settled_at_ms = Some(elapsed_ms);
                break;
            }
        }
        let vis_ms = visually_settled_ms.expect("visually settled");
        assert!(
            (160..=240).contains(&vis_ms),
            "unexpected settle time {vis_ms}ms"
        );
        assert!(settled_at_ms.is_some());
        assert!(!animator.is_active());

        // 2) 拖动跟手：skip_transition = true 一步到位 0 延迟。
        let drag_target = make_layout(
            Span {
                start: 120,
                end: 360,
            },
            Span {
                start: 700,
                end: 820,
            },
            safe,
        );
        animator.update_target(&drag_target, None, MotionPolicy::Standard, true);
        assert!(!animator.is_active());
        assert_eq!(
            animator.step(&drag_target, t0, MotionPolicy::Standard),
            drag_target
        );

        // 3) 拆岛脱离 / 合并吸合：from_hint 起点过渡到目标并平滑收敛。
        let detach_hint = make_layout(
            Span {
                start: 120,
                end: 320,
            },
            Span {
                start: 400,
                end: 520,
            },
            safe,
        );
        let detach_final = make_layout(
            Span {
                start: 120,
                end: 320,
            },
            Span {
                start: 560,
                end: 680,
            },
            safe,
        );
        animator.update_target(
            &detach_final,
            Some(&detach_hint),
            MotionPolicy::Standard,
            false,
        );
        assert!(animator.is_active());
        let first_detach = animator.step(&detach_final, t0, MotionPolicy::Standard);
        assert_eq!(first_detach.islands[1].span.start, 400);
        let mut converged = false;
        for step_idx in 1..=45 {
            let f = animator.step(
                &detach_final,
                t0 + Duration::from_millis(step_idx * 16),
                MotionPolicy::Standard,
            );
            assert!(f.islands[0].span.end <= f.islands[1].span.start);
            if !animator.is_active() {
                assert_eq!(f, detach_final);
                converged = true;
                break;
            }
        }
        assert!(converged);

        // 4) MotionPolicy::Reduced：一步到位且 is_active() == false。
        animator.update_target(&initial, Some(&detach_final), MotionPolicy::Reduced, false);
        assert!(!animator.is_active());
        assert_eq!(animator.step(&initial, t0, MotionPolicy::Reduced), initial);
    }

    #[test]
    fn block_slot_animator_reorders_and_settles_to_zero_without_overshoot() {
        use std::sync::Arc;

        use af_components::{Block, Mode, Unit};
        use af_motion::MotionPolicy;

        use super::controls::{Composition, Frame};
        use crate::presentation::Rect;

        let block = |unit: Unit| Block {
            unit,
            visible: true,
            steps: unit.spec().bounds(Mode::Taskbar).expect("bounds").default,
        };
        let song = Arc::new(super::media::Song::new(
            "runtime",
            0,
            &af_contract::media::MediaSession {
                key: "player".into(),
                source_id: "player".into(),
                generation: 1,
                playback: af_contract::media::Playback::Playing,
                track: Some(af_contract::media::Track {
                    title: "Test".into(),
                    artist: "Artist".into(),
                    album: String::new(),
                    artwork_available: false,
                    is_video: false,
                    source_track_id: None,
                    netease_metadata_origin: None,
                }),
                timeline: None,
                commands: vec![],
            },
        ));
        let body = Rect {
            x: 100,
            y: 4,
            w: 280,
            h: 40,
        };

        let comp_a = Composition::new(&[block(Unit::Cover), block(Unit::TrackText)], true);
        let comp_b = Composition::new(&[block(Unit::TrackText), block(Unit::Cover)], true);
        let frame_a = Frame::new(body, false, 96, Some(&song), &comp_a).expect("frame_a");
        let frame_b = Frame::new(body, false, 96, Some(&song), &comp_b).expect("frame_b");
        let expected_cover_dx = frame_a.cover.unwrap().x - frame_b.cover.unwrap().x;
        let expected_text_dx = frame_a.text.unwrap().x - frame_b.text.unwrap().x;
        assert!(expected_cover_dx < 0 && expected_text_dx > 0);

        let mut animator = super::BlockSlotAnimator::default();
        animator.capture_from_frame(&frame_a);
        animator.reconcile_with_frame(&frame_b, MotionPolicy::Standard);
        assert!(animator.is_active());

        let t0 = Instant::now();
        let (off0, active0) = animator.step(t0, MotionPolicy::Standard);
        assert!(active0);
        assert_eq!(off0.cover, (expected_cover_dx, 0));
        assert_eq!(off0.text, (expected_text_dx, 0));

        let mut prev_cover = off0.cover.0;
        let mut prev_text = off0.text.0;
        let tol_px = ((expected_cover_dx.abs().max(expected_text_dx.abs()) as f32) * 0.03)
            .ceil()
            .max(3.0) as i32;
        let mut visually_settled_ms = None;
        let mut settled = false;
        for step_idx in 1..=45 {
            let now = t0 + Duration::from_millis(step_idx * 16);
            let (off, active) = animator.step(now, MotionPolicy::Standard);
            assert!(off.cover.0 >= prev_cover && off.cover.0 <= 0);
            assert!(off.text.0 <= prev_text && off.text.0 >= 0);
            prev_cover = off.cover.0;
            prev_text = off.text.0;
            if visually_settled_ms.is_none()
                && off.cover.0.abs() <= tol_px
                && off.text.0.abs() <= tol_px
            {
                visually_settled_ms = Some(step_idx * 16);
            }
            if !active {
                assert_eq!(off, super::render::BlockVisualOffsets::default());
                settled = true;
                break;
            }
        }
        let vis_ms = visually_settled_ms.expect("block visually settled");
        assert!(
            (160..=240).contains(&vis_ms),
            "unexpected settle time {vis_ms}ms"
        );
        assert!(settled);
        assert!(!animator.is_active());

        // Reduced 模式瞬时归零。
        animator.capture_from_frame(&frame_a);
        animator.reconcile_with_frame(&frame_b, MotionPolicy::Reduced);
        assert!(!animator.is_active());
    }

    #[test]
    fn multi_island_helpers_preserve_detached_flags_and_view_thickness() {
        use af_components::{Block, Mode, Unit};
        use af_taskbar::{Anchor, EdgeAlign, Identity, Island, Layout, Placement, Span, Width};

        use super::controls::{Composition, Frame, Visible};
        use crate::presentation::{self, Rect};

        let safe = Span {
            start: 0,
            end: 1920,
        };
        let layout = Layout {
            identity: Identity {
                hwnd: 1,
                generation: 1,
                dpi: 96,
                length_px: 1920,
                thickness_px: 48,
                vertical: false,
            },
            safe: vec![safe],
            islands: vec![
                Placement {
                    id: "main".into(),
                    span: Span {
                        start: 100,
                        end: 340,
                    },
                    safe,
                },
                Placement {
                    id: "detached_1".into(),
                    span: Span {
                        start: 400,
                        end: 720,
                    },
                    safe,
                },
            ],
            hidden: vec![],
        };
        let specs = vec![
            Island {
                id: "main".into(),
                main: true,
                anchor: Anchor::Widgets,
                offset_dip: 0.0,
                edge_align: EdgeAlign::Start,
                preferred_dip: 240.0,
                min_dip: 120.0,
                width: Width::Fixed,
                weight: 1,
                priority: 0,
                members: vec!["cover".into()],
            },
            Island {
                id: "detached_1".into(),
                main: false,
                anchor: Anchor::Widgets,
                offset_dip: 20.0,
                edge_align: EdgeAlign::Start,
                preferred_dip: 320.0,
                min_dip: 120.0,
                width: Width::Fixed,
                weight: 1,
                priority: 1,
                members: vec!["spectrum".into(), "metrics".into(), "lyrics".into()],
            },
        ];
        let mut views = presentation::views(&layout, &specs, None);
        assert_eq!(views.len(), 2);
        views[0].body.y = 0;
        views[0].body.h = 48;
        views[1].body.y = 0;
        views[1].body.h = 48;
        super::clamp_views_thickness(&mut views, &layout);
        for v in &views {
            assert_eq!(v.body.y, 2);
            assert_eq!(v.body.h, 44);
        }

        let block = |unit: Unit| Block {
            unit,
            visible: true,
            steps: unit.spec().bounds(Mode::Taskbar).expect("bounds").default,
        };
        let main_comp = Composition::new(&[block(Unit::QuickLaunch)], false);
        let main_frame =
            Frame::new(views[0].body, false, 96, None, &main_comp).expect("main frame");
        let main_vis = Visible::new(main_frame, main_comp, None, None, 1);

        let det_comp = Composition::new(
            &[
                block(Unit::Spectrum),
                block(Unit::Metrics),
                block(Unit::Lyrics),
            ],
            true,
        );
        let song = std::sync::Arc::new(super::media::Song::new(
            "runtime",
            0,
            &af_contract::media::MediaSession {
                key: "player".into(),
                source_id: "player".into(),
                generation: 1,
                playback: af_contract::media::Playback::Playing,
                track: Some(af_contract::media::Track {
                    title: "Song".into(),
                    artist: String::new(),
                    album: String::new(),
                    artwork_available: false,
                    is_video: false,
                    source_track_id: None,
                    netease_metadata_origin: None,
                }),
                timeline: None,
                commands: vec![],
            },
        ));
        let det_frame = Frame::new(
            Rect {
                x: 400,
                y: 4,
                w: 320,
                h: 40,
            },
            false,
            96,
            Some(&song),
            &det_comp,
        )
        .expect("det frame");
        let expected_lyrics = det_frame.lyrics;
        let det_vis = Visible::new(det_frame, det_comp, Some(song), None, 10);
        let detached = vec![("detached_1".to_owned(), det_vis)];

        let (has_spec, has_metrics, any_lyrics) =
            super::merge_island_media_flags(Some(&main_vis), &detached);
        assert!(has_spec);
        assert!(has_metrics);
        assert_eq!(any_lyrics, expected_lyrics);

        // 模拟 surface_retry_after 提前返回前恢复 live.detached_visibles。
        let mut live = super::LiveHost::default();
        super::restore_detached_visibles(Some(&mut live), detached);
        assert_eq!(live.detached_visibles.len(), 1);
        assert_eq!(live.detached_visibles[0].0, "detached_1");
    }
}
