//! 桌面计时器卡片共享绘制管线（高精度矢量进度环、弹簧变形、预设胶囊、任务标签、番茄轮次与计次列表）。

use std::{
    borrow::Cow,
    f32::consts::{FRAC_PI_2, TAU},
    time::Duration,
};

use af_contract::timer::{Mode, PomodoroPhase, Snapshot};
use af_render::{
    Color, FontFamily, Frame, Image, Paint, Rect as DipRect, Shape, TextAlign, TextSpec, with_alpha,
};
use af_skin::{ControlState, IconPackId, Skin};
use af_widgets::{
    ButtonMotion, IconButton, TimerDisplayData, format_timer_digits, timer_status_color,
};
use windows::Win32::Foundation::HWND;

use super::{
    laps::LapEntry,
    layout::{
        ACTION_COUNT, QUICK_COUNT, TAB_COUNT, TimerCardLayout, TimerCardModeTab, TimerControlSlot,
        TimerQuickSlot,
    },
    motion::TimerMotionSnapshot,
    render_extras::{draw_pomodoro_extra, draw_preset_pills, draw_stopwatch_laps},
};
use crate::native::{
    desktop_card::SnappedEdges,
    gpu_context::{PresentOutcome, SharedGpuContext, SharedSurface},
};

/// 桌面计时器卡片当前帧内容快照。
pub(in crate::native) struct TimerCardContent<'a> {
    pub display: &'a TimerDisplayData,
    pub active_tab: TimerCardModeTab,
    pub pinned: bool,
    pub snapped: SnappedEdges,
    pub task_label: &'a str,
    pub next_phase_preview: Option<&'a str>,
    pub laps: &'a [LapEntry],
    pub laps_scroll_dip: f32,
    pub motion: TimerMotionSnapshot,
    pub hovered_preset: Option<usize>,
    pub hovered_task_label: bool,
    pub hovered_clear_laps: bool,
}

/// 桌面计时器卡片控件视觉状态与已栅格化的图标资源。
pub(in crate::native) struct TimerControlVisuals {
    pub tab_motions: [ButtonMotion; TAB_COUNT],
    pub quick_motions: [ButtonMotion; QUICK_COUNT],
    pub action_motions: [ButtonMotion; ACTION_COUNT],
    pub action_disabled: [bool; ACTION_COUNT],
    pub quick_active: [bool; QUICK_COUNT],
    pub quick_images: [Option<Image>; QUICK_COUNT],
    pub action_images: [Option<Image>; ACTION_COUNT],
}

/// 格式化卡片中部阶段/轮次说明文案。
pub(in crate::native) fn format_timer_caption(display: &TimerDisplayData) -> Cow<'static, str> {
    let base: Cow<'static, str> = if display.is_pomodoro {
        if display.phase_badge == "专注" {
            let round = display.completed_focus_count.saturating_add(1);
            Cow::Owned(format!("专注 · 第 {round} 轮"))
        } else if !display.phase_badge.is_empty() {
            Cow::Borrowed(display.phase_badge)
        } else {
            Cow::Borrowed(display.mode_label)
        }
    } else {
        Cow::Borrowed(display.mode_label)
    };
    if display.is_paused {
        Cow::Owned(format!("{base} · 已暂停"))
    } else if display.is_completed {
        Cow::Owned(format!("{base} · 已完成"))
    } else {
        base
    }
}

/// 为番茄钟生成下一阶段预览文案（如 `下一阶段 · 短休 05:00`）。
pub(in crate::native) fn format_next_phase_preview(snapshot: &Snapshot) -> Option<String> {
    let Mode::Pomodoro(cfg) = snapshot.mode else {
        return None;
    };
    let current = snapshot.phase.unwrap_or(PomodoroPhase::Focus);
    let interval = u32::from(cfg.long_break_every.max(1));
    let completed = if current == PomodoroPhase::Focus {
        snapshot.completed_focus_count.saturating_add(1)
    } else {
        snapshot.completed_focus_count
    };
    let (label, ms) = match current {
        PomodoroPhase::Focus => {
            if completed > 0 && completed.is_multiple_of(interval) {
                ("长休", cfg.long_break_ms)
            } else {
                ("短休", cfg.short_break_ms)
            }
        }
        PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => ("专注", cfg.focus_ms),
    };
    Some(format!("下一阶段 · {label} {}", format_timer_digits(ms)))
}

#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn rasterize_timer_control_icons(
    canvas: &af_render::Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    dpi: u32,
    layout: &TimerCardLayout,
    skin: &Skin,
    is_running: bool,
    is_pomodoro: bool,
    is_stopwatch: bool,
    pinned: bool,
) -> ([Option<Image>; QUICK_COUNT], [Option<Image>; ACTION_COUNT]) {
    let scale = dpi.max(96) as f32 / 96.0;
    let quick_px = (layout.quick_icon_dip * scale).round().max(12.0) as u32;
    let action_px = (layout.action_icon_dip * scale).round().max(12.0) as u32;
    let quick_images = std::array::from_fn(|idx| {
        let slot = TimerQuickSlot::ALL[idx];
        let active = slot == TimerQuickSlot::Pin && pinned;
        let color = IconButton::icon_color(skin, false, active, false);
        let svg = af_skin::resolve_icon_svg(skin.icon_pack, slot.icon(), None);
        canvas
            .svg_tinted(device, queue, [quick_px, quick_px], svg.as_bytes(), color)
            .ok()
    });
    let action_images = std::array::from_fn(|idx| {
        let slot = TimerControlSlot::ALL[idx];
        let disabled = match slot {
            TimerControlSlot::SkipOrLap => {
                if is_stopwatch {
                    !is_running
                } else {
                    !is_pomodoro
                }
            }
            _ => false,
        };
        let color = IconButton::icon_color(skin, false, false, disabled);
        let svg =
            af_skin::resolve_icon_svg(skin.icon_pack, slot.icon(is_running, is_stopwatch), None);
        canvas
            .svg_tinted(device, queue, [action_px, action_px], svg.as_bytes(), color)
            .ok()
    });
    (quick_images, action_images)
}

pub(super) fn scale_alpha(color: Color, factor: f32) -> Color {
    let f = if factor.is_finite() {
        factor.clamp(0.0, 1.0)
    } else {
        0.0
    };
    with_alpha(
        color,
        (f32::from(color[3]) * f).round().clamp(0.0, 255.0) as u8,
    )
}

/// 将正式桌面计时器卡片绘制到任意 `Frame`（实机宿主与离屏导出共用同一份实现）。
#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn draw_timer_card_into<'a>(
    frame: &mut Frame<'a>,
    layout: &TimerCardLayout,
    skin: &'a Skin,
    content: &'a TimerCardContent<'a>,
    caption: &'a str,
    visuals: &'a TimerControlVisuals,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    crate::native::overlays::surface::draw_overlay_surface_padded(
        frame,
        layout.outer,
        layout.outer_radius_dip,
        skin.spacing.md_dip,
        skin,
        backdrop_active,
        overlay_opacity,
    );

    let status_color = timer_status_color(content.display, skin);
    let sans = FontFamily::Named(&skin.typography.sans_family);
    let mono = FontFamily::Named(&skin.typography.mono_family);
    let motion = content.motion;

    // 完成态柔和呼吸提示光晕与描边（任意用户交互即停，Reduced 策略静默）
    if motion.completed_pulse > 0.005 {
        let p = motion.completed_pulse;
        let pulse_color = if skin.high_contrast {
            skin.colors.foreground
        } else {
            status_color
        };
        if !skin.high_contrast {
            frame.quad(
                layout.outer,
                layout.outer_radius_dip,
                Paint::Solid(with_alpha(pulse_color, (12.0 + p * 26.0).round() as u8)),
            );
        }
        frame.quad(
            layout.outer,
            layout.outer_radius_dip,
            Paint::Outline {
                color: with_alpha(pulse_color, (64.0 + p * 140.0).round() as u8),
                width_dip: skin.radius.focus_border_width_dip,
            },
        );
    }

    // 顶部模式切换标签（缩小态隐藏，随 spring chrome_alpha 柔隐）
    if !layout.compact_watch {
        draw_mode_tabs(
            frame,
            layout,
            skin,
            content,
            visuals,
            sans,
            motion.chrome_alpha,
        );
    }

    // 顶部右侧透明快捷按钮（Pin / Close）
    for slot in TimerQuickSlot::ALL {
        let idx = slot.index();
        IconButton::new(layout.quick_rects[idx])
            .icon(visuals.quick_images[idx].as_ref(), layout.quick_icon_dip)
            .corner_radius(layout.control_radius_dip)
            .primary(false)
            .active(visuals.quick_active[idx])
            .disabled(false)
            .motion(visuals.quick_motions[idx])
            .draw(frame, skin);
    }

    // 顶部轻雅任务标签胶囊（可点击循环切换预设标签）
    if let Some(lbl_rect) = layout.task_label_rect {
        let is_empty = content.task_label.trim().is_empty();
        let display_label = if is_empty {
            "添加标签"
        } else {
            content.task_label
        };
        let fill_a = if content.hovered_task_label {
            if skin.is_dark { 42 } else { 28 }
        } else if is_empty {
            if skin.is_dark { 16 } else { 12 }
        } else if skin.is_dark {
            30
        } else {
            22
        };
        let pill_fill = if is_empty {
            with_alpha(skin.colors.foreground, fill_a)
        } else {
            with_alpha(status_color, fill_a)
        };
        frame.quad(
            lbl_rect,
            lbl_rect.h * 0.5,
            Paint::Solid(scale_alpha(pill_fill, motion.chrome_alpha)),
        );
        frame.text_spec(TextSpec {
            text: display_label,
            bounds: lbl_rect,
            size_dip: skin.typography.caption_dip.min(11.5),
            line_height_dip: Some(lbl_rect.h),
            color: scale_alpha(
                if is_empty {
                    skin.colors.muted_foreground
                } else {
                    status_color
                },
                motion.chrome_alpha,
            ),
            weight: skin.typography.weights.medium,
            family: sans,
            align: TextAlign::Center,
        });
    }

    // 中部高精度矢量进度环（空间允许时）
    if let Some(ring_rect) = layout.ring_rect
        && motion.ring_alpha > 0.01
    {
        let stroke =
            (ring_rect.w * if layout.compact_watch { 0.048 } else { 0.052 }).clamp(3.0, 5.5);
        frame.shape(
            ring_rect,
            Shape::Ring { width_dip: stroke },
            Paint::Solid(scale_alpha(skin.colors.progress_track, motion.ring_alpha)),
        );
        let p = content
            .display
            .progress
            .map(|v| {
                if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .unwrap_or(if content.display.is_running { 1.0 } else { 0.0 });
        if p > 0.001 {
            let sweep_alpha = if content.display.progress.is_none() {
                motion.ring_alpha * 0.28
            } else {
                motion.ring_alpha
            };
            frame.shape(
                ring_rect,
                Shape::Arc {
                    width_dip: stroke,
                    start: -FRAC_PI_2,
                    sweep: p * TAU,
                    round: true,
                },
                Paint::Solid(scale_alpha(status_color, sweep_alpha)),
            );
        }
    }

    // 阶段/轮次说明文案
    if !layout.compact_watch && layout.caption_rect.h > 1.0 {
        let caption_color = if content.display.is_running || content.display.is_completed {
            status_color
        } else {
            skin.colors.muted_foreground
        };
        frame.text_spec(TextSpec {
            text: caption,
            bounds: layout.caption_rect,
            size_dip: layout.caption_font_dip,
            line_height_dip: Some(layout.caption_rect.h),
            color: scale_alpha(caption_color, motion.chrome_alpha),
            weight: skin.typography.weights.medium,
            family: sans,
            align: TextAlign::Center,
        });
    }

    // 超大等宽数字读数（由弹簧驱动平滑缩放与位置）
    let digits_rect = DipRect::new(
        layout.digits_rect.x,
        motion.digits_y,
        layout.digits_rect.w,
        layout.digits_rect.h,
    );
    frame.text_spec(TextSpec {
        text: content.display.digits.as_str(),
        bounds: digits_rect,
        size_dip: motion.digits_size.clamp(10.0, 54.0),
        line_height_dip: Some(digits_rect.h),
        color: skin.colors.foreground,
        weight: skin.typography.weights.semibold,
        family: mono,
        align: TextAlign::Center,
    });

    // 无圆环态下的精工圆角线性进度槽
    if layout.progress_rect.h > 0.5 && layout.progress_rect.w > 0.0 {
        let track = layout.progress_rect;
        let track_r = track.h * 0.5;
        frame.quad(track, track_r, Paint::Solid(skin.colors.progress_track));
        if let Some(raw_progress) = content.display.progress {
            let p = if raw_progress.is_finite() {
                raw_progress.clamp(0.0, 1.0)
            } else {
                0.0
            };
            if p > 0.001 {
                let fill_w = (track.w * p).max(track.h).min(track.w);
                frame.quad(
                    DipRect::new(track.x, track.y, fill_w, track.h),
                    track_r,
                    Paint::Solid(status_color),
                );
            }
        }
    }

    // 快捷时长一键胶囊（5m / 15m / 25m / 45m，随空间平滑浮现）
    if layout.show_presets && motion.presets_alpha > 0.01 {
        draw_preset_pills(frame, layout, skin, content, status_color, sans);
    }

    // 扩展面板（番茄轮次点 + 下一阶段预览 / 正计时可滚动计次列表）
    if let Some(extra_rect) = layout.extra_rect
        && motion.extra_alpha > 0.01
    {
        let shifted = DipRect::new(
            extra_rect.x,
            extra_rect.y + motion.extra_offset_y,
            extra_rect.w,
            extra_rect.h,
        );
        match content.active_tab {
            TimerCardModeTab::Pomodoro => {
                draw_pomodoro_extra(frame, shifted, skin, content, status_color, sans);
            }
            TimerCardModeTab::Stopwatch => {
                draw_stopwatch_laps(frame, layout, shifted, skin, content, sans, mono);
            }
            TimerCardModeTab::Countdown => {}
        }
    }

    // 底部操作按钮（零蓝底）
    for slot in TimerControlSlot::ALL {
        let idx = slot.index();
        let rect = layout.action_rects[idx];
        if rect.w <= 0.0 || rect.h <= 0.0 {
            continue;
        }
        IconButton::new(rect)
            .icon(visuals.action_images[idx].as_ref(), layout.action_icon_dip)
            .corner_radius(layout.control_radius_dip)
            .primary(false)
            .active(false)
            .disabled(visuals.action_disabled[idx])
            .motion(visuals.action_motions[idx])
            .draw(frame, skin);
    }

    crate::native::desktop_card_shell::draw_snapped_edge_glow(
        frame,
        layout.outer,
        layout.outer_radius_dip,
        content.snapped,
        skin,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_mode_tabs<'a>(
    frame: &mut Frame<'a>,
    layout: &TimerCardLayout,
    skin: &'a Skin,
    content: &'a TimerCardContent<'a>,
    visuals: &'a TimerControlVisuals,
    sans: FontFamily<'a>,
    alpha: f32,
) {
    for tab in TimerCardModeTab::ALL {
        let idx = tab.index();
        let rect = layout.tab_rects[idx];
        if rect.w <= 0.0 || rect.h <= 0.0 {
            continue;
        }
        let is_active = tab == content.active_tab;
        let motion = visuals.tab_motions[idx];
        let state = if is_active {
            ControlState::Active
        } else if motion.press_t() > 0.01 {
            ControlState::Pressed
        } else if motion.hover_t() > 0.01 {
            ControlState::Hover
        } else {
            ControlState::Rest
        };
        let style = skin.control_state_style(state);
        let tab_radius = layout.control_radius_dip.min(rect.h * 0.5).max(0.0);
        if let Some(fill) = style.fill {
            let draw_fill = if !is_active && !skin.high_contrast {
                scale_alpha(fill, motion.press_t().max(motion.hover_t()))
            } else {
                fill
            };
            frame.quad(
                rect,
                tab_radius,
                Paint::Solid(scale_alpha(draw_fill, alpha)),
            );
        }
        if let Some(border) = style.border
            && style.border_width_dip > 0.0
        {
            let draw_border = if !is_active && !skin.high_contrast {
                scale_alpha(border, motion.press_t().max(motion.hover_t()))
            } else {
                border
            };
            frame.quad(
                rect,
                tab_radius,
                Paint::Outline {
                    color: scale_alpha(draw_border, alpha),
                    width_dip: style.border_width_dip,
                },
            );
        }
        frame.text_spec(TextSpec {
            text: tab.label(),
            bounds: rect,
            size_dip: layout.tab_font_dip,
            line_height_dip: Some(rect.h),
            color: scale_alpha(style.foreground, alpha),
            weight: if is_active {
                skin.typography.weights.medium
            } else {
                skin.typography.weights.regular
            },
            family: sans,
            align: TextAlign::Center,
        });
        let tab_slot_state = match tab {
            TimerCardModeTab::Countdown => content.display.countdown_state,
            TimerCardModeTab::Pomodoro => content.display.pomodoro_state,
            TimerCardModeTab::Stopwatch => content.display.stopwatch_state,
        };
        if !is_active
            && matches!(
                tab_slot_state,
                af_contract::timer::State::Running | af_contract::timer::State::Paused
            )
        {
            let dot_size = 5.0_f32;
            let dot_color = if skin.high_contrast {
                skin.colors.foreground
            } else if tab_slot_state == af_contract::timer::State::Running {
                skin.colors.accent
            } else {
                skin.colors.warning
            };
            frame.quad(
                DipRect::new(
                    (rect.x + rect.w - dot_size - 3.0).round(),
                    (rect.y + 3.0).round(),
                    dot_size,
                    dot_size,
                ),
                dot_size * 0.5,
                Paint::Solid(scale_alpha(dot_color, alpha)),
            );
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CachedIconKey {
    gpu_gen: u64,
    icon_pack: IconPackId,
    quick_px: u32,
    action_px: u32,
    is_running: bool,
    is_pomodoro: bool,
    is_stopwatch: bool,
    pinned: bool,
    rest_color: Color,
    active_color: Color,
    disabled_color: Color,
}

/// 绑定顶层 HWND 的桌面计时器卡片共享表面渲染器。
pub(in crate::native) struct TimerCardRenderer {
    surface: SharedSurface,
    icon_cache_key: Option<CachedIconKey>,
    quick_images: [Option<Image>; QUICK_COUNT],
    action_images: [Option<Image>; ACTION_COUNT],
}

impl TimerCardRenderer {
    pub(in crate::native) fn new(
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let surface = gpu.create_surface(hwnd, width, height)?;
        Ok(Self {
            surface,
            icon_cache_key: None,
            quick_images: std::array::from_fn(|_| None),
            action_images: std::array::from_fn(|_| None),
        })
    }

    pub(in crate::native) const fn size_px(&self) -> [u32; 2] {
        self.surface.size_px()
    }

    pub(in crate::native) const fn device_generation(&self) -> u64 {
        self.surface.device_generation()
    }

    pub(in crate::native) fn resize(&mut self, gpu: &SharedGpuContext, width: u32, height: u32) {
        gpu.resize_surface(&mut self.surface, width, height);
    }

    pub(in crate::native) fn release_targets(&mut self) {
        self.surface.release_targets();
    }

    pub(in crate::native) fn release_scratch(&mut self) {
        self.surface.release_scratch();
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn present_timer_card(
        &mut self,
        gpu: &mut SharedGpuContext,
        dpi: u32,
        skin: &Skin,
        layout: &TimerCardLayout,
        content: &TimerCardContent<'_>,
        tab_motions: [ButtonMotion; TAB_COUNT],
        quick_motions: [ButtonMotion; QUICK_COUNT],
        action_motions: [ButtonMotion; ACTION_COUNT],
        backdrop_active: bool,
        overlay_opacity: f32,
        fonts: &mut af_render::FontSystem,
    ) -> Result<PresentOutcome, String> {
        let scale = dpi.max(96) as f32 / 96.0;
        let quick_px = (layout.quick_icon_dip * scale).round().max(12.0) as u32;
        let action_px = (layout.action_icon_dip * scale).round().max(12.0) as u32;
        let rest_color = IconButton::icon_color(skin, false, false, false);
        let active_color = IconButton::icon_color(skin, false, true, false);
        let disabled_color = IconButton::icon_color(skin, false, false, true);
        let key = CachedIconKey {
            gpu_gen: gpu.generation(),
            icon_pack: skin.icon_pack,
            quick_px,
            action_px,
            is_running: content.display.is_running,
            is_pomodoro: content.display.is_pomodoro,
            is_stopwatch: content.display.is_stopwatch,
            pinned: content.pinned,
            rest_color,
            active_color,
            disabled_color,
        };
        if self.icon_cache_key != Some(key) {
            self.quick_images = std::array::from_fn(|idx| {
                let slot = TimerQuickSlot::ALL[idx];
                let color = if slot == TimerQuickSlot::Pin && content.pinned {
                    active_color
                } else {
                    rest_color
                };
                gpu.rasterize_icon(skin.icon_pack, slot.icon(), quick_px, color)
            });
            self.action_images = std::array::from_fn(|idx| {
                let slot = TimerControlSlot::ALL[idx];
                let disabled = match slot {
                    TimerControlSlot::SkipOrLap => {
                        if content.display.is_stopwatch {
                            !content.display.is_running
                        } else {
                            !content.display.is_pomodoro
                        }
                    }
                    _ => false,
                };
                let color = if disabled { disabled_color } else { rest_color };
                gpu.rasterize_icon(
                    skin.icon_pack,
                    slot.icon(content.display.is_running, content.display.is_stopwatch),
                    action_px,
                    color,
                )
            });
            self.icon_cache_key = Some(key);
        }

        let visuals = TimerControlVisuals {
            tab_motions,
            quick_motions,
            action_motions,
            action_disabled: TimerControlSlot::ALL.map(|slot| match slot {
                TimerControlSlot::SkipOrLap => {
                    if content.display.is_stopwatch {
                        !content.display.is_running
                    } else {
                        !content.display.is_pomodoro
                    }
                }
                _ => false,
            }),
            quick_active: TimerQuickSlot::ALL
                .map(|slot| slot == TimerQuickSlot::Pin && content.pinned),
            quick_images: self.quick_images.clone(),
            action_images: self.action_images.clone(),
        };

        let caption = format_timer_caption(content.display);
        let mut frame = Frame::new(dpi.max(96), Duration::ZERO);
        draw_timer_card_into(
            &mut frame,
            layout,
            skin,
            content,
            caption.as_ref(),
            &visuals,
            backdrop_active,
            overlay_opacity,
        );
        gpu.present(&mut self.surface, &frame, fonts)
    }
}

impl crate::native::desktop_card_shell::CardRenderer for TimerCardRenderer {
    fn create(
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        Self::new(gpu, hwnd, width, height)
    }

    fn size_px(&self) -> [u32; 2] {
        TimerCardRenderer::size_px(self)
    }

    fn device_generation(&self) -> u64 {
        TimerCardRenderer::device_generation(self)
    }

    fn resize(&mut self, gpu: &SharedGpuContext, width: u32, height: u32) {
        TimerCardRenderer::resize(self, gpu, width, height);
    }

    fn release_targets(&mut self) {
        TimerCardRenderer::release_targets(self);
    }

    fn release_scratch(&mut self) {
        TimerCardRenderer::release_scratch(self);
    }
}
