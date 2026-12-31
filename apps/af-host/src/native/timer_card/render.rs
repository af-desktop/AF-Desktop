//! 桌面计时器卡片共享绘制管线与 DX12 DirectComposition 表面渲染器。

use std::{borrow::Cow, time::Duration};

use af_render::{
    Color, FontFamily, FontSystem, Frame, Image, Paint, Rect as DipRect, Renderer, TextAlign,
    TextSpec,
};
use af_skin::{ControlState, IconPackId, Skin, resolve_icon_svg};
use af_widgets::{ButtonMotion, IconButton, TimerDisplayData, timer_status_color};
use windows::Win32::Foundation::HWND;

use super::layout::{
    ACTION_COUNT, QUICK_COUNT, TAB_COUNT, TimerCardLayout, TimerCardModeTab, TimerControlSlot,
    TimerQuickSlot,
};
use crate::native::{
    desktop_card::SnappedEdges,
    gpu_context::{PresentOutcome, SharedGpuContext, SharedSurface},
};

const fn with_alpha(color: Color, alpha: u8) -> Color {
    [color[0], color[1], color[2], alpha]
}

/// 桌面计时器卡片当前帧内容快照。
pub(in crate::native) struct TimerCardContent<'a> {
    pub display: &'a TimerDisplayData,
    pub active_tab: TimerCardModeTab,
    pub pinned: bool,
    pub snapped: SnappedEdges,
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

/// 按当前 DPI 与皮肤图标包栅格化桌面计时器卡片全部快捷按钮与控制按钮图标。
#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn rasterize_timer_control_icons(
    canvas: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    dpi: u32,
    layout: &TimerCardLayout,
    skin: &Skin,
    is_running: bool,
    is_pomodoro: bool,
    pinned: bool,
) -> ([Option<Image>; QUICK_COUNT], [Option<Image>; ACTION_COUNT]) {
    let scale = dpi.max(96) as f32 / 96.0;
    let quick_px = (layout.quick_icon_dip * scale).round().max(12.0) as u32;
    let action_px = (layout.action_icon_dip * scale).round().max(12.0) as u32;
    let quick_images = std::array::from_fn(|idx| {
        let slot = TimerQuickSlot::ALL[idx];
        let active = slot == TimerQuickSlot::Pin && pinned;
        let color = IconButton::icon_color(skin, false, active, false);
        let svg = resolve_icon_svg(skin.icon_pack, slot.icon(), None);
        canvas
            .svg_tinted(device, queue, [quick_px, quick_px], svg.as_bytes(), color)
            .ok()
    });
    let action_images = std::array::from_fn(|idx| {
        let slot = TimerControlSlot::ALL[idx];
        let disabled = slot == TimerControlSlot::SkipPhase && !is_pomodoro;
        let color = IconButton::icon_color(skin, false, false, disabled);
        let svg = resolve_icon_svg(skin.icon_pack, slot.icon(is_running), None);
        canvas
            .svg_tinted(device, queue, [action_px, action_px], svg.as_bytes(), color)
            .ok()
    });
    (quick_images, action_images)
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

    let sans = FontFamily::Named(&skin.typography.sans_family);
    let mono = FontFamily::Named(&skin.typography.mono_family);

    // 顶部左侧模式切换标签（透明无外壳，遵循 6 态语义色阶）。
    for tab in TimerCardModeTab::ALL {
        let idx = tab.index();
        let rect = layout.tab_rects[idx];
        if rect.w <= 0.0 || rect.h <= 0.0 {
            continue;
        }
        let is_active = tab == content.active_tab;
        let motion = visuals.tab_motions[idx];
        let hover_t = motion.hover_t();
        let press_t = motion.press_t();
        let state = if is_active {
            ControlState::Active
        } else if press_t > 0.01 {
            ControlState::Pressed
        } else if hover_t > 0.01 {
            ControlState::Hover
        } else {
            ControlState::Rest
        };
        let style = skin.control_state_style(state);
        let tab_radius = layout.control_radius_dip.min(rect.h * 0.5).max(0.0);
        if let Some(fill) = style.fill {
            let draw_fill = if !is_active && !skin.high_contrast {
                let factor = press_t.max(hover_t).clamp(0.0, 1.0);
                with_alpha(fill, (f32::from(fill[3]) * factor).round() as u8)
            } else {
                fill
            };
            frame.quad(rect, tab_radius, Paint::Solid(draw_fill));
        }
        if let Some(border) = style.border
            && style.border_width_dip > 0.0
        {
            let draw_border = if !is_active && !skin.high_contrast {
                let factor = press_t.max(hover_t).clamp(0.0, 1.0);
                with_alpha(border, (f32::from(border[3]) * factor).round() as u8)
            } else {
                border
            };
            frame.quad(
                rect,
                tab_radius,
                Paint::Outline {
                    color: draw_border,
                    width_dip: style.border_width_dip,
                },
            );
        }
        frame.text_spec(TextSpec {
            text: tab.label(),
            bounds: rect,
            size_dip: layout.tab_font_dip,
            line_height_dip: Some(rect.h),
            color: style.foreground,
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
            let dot_rect = DipRect::new(
                (rect.x + rect.w - dot_size - 3.0).round(),
                (rect.y + 3.0).round(),
                dot_size,
                dot_size,
            );
            frame.quad(dot_rect, dot_size * 0.5, Paint::Solid(dot_color));
        }
    }

    // 顶部右侧透明快捷按钮（Pin / Close，次级 0.80x 图标比例）。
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

    // 中部阶段/轮次说明文案。
    let status_color = timer_status_color(content.display, skin);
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
        color: caption_color,
        weight: skin.typography.weights.medium,
        family: sans,
        align: TextAlign::Center,
    });

    // 中部等宽大数字读数（防水平跳动）。
    frame.text_spec(TextSpec {
        text: content.display.digits.as_str(),
        bounds: layout.digits_rect,
        size_dip: layout.digits_font_dip,
        line_height_dip: Some(layout.digits_rect.h),
        color: skin.colors.foreground,
        weight: skin.typography.weights.semibold,
        family: mono,
        align: TextAlign::Center,
    });

    // 中部 4 DIP 圆角进度条（轨道使用 progress_track，填充使用 timer_status_color）。
    let track = layout.progress_rect;
    let track_r = track.h * 0.5;
    if track.w > 0.0 && track.h > 0.0 {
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

    // 底部 4 枚均匀分布透明操作按钮（零蓝底）。
    for slot in TimerControlSlot::ALL {
        let idx = slot.index();
        IconButton::new(layout.action_rects[idx])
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CachedIconKey {
    gpu_gen: u64,
    icon_pack: IconPackId,
    quick_px: u32,
    action_px: u32,
    is_running: bool,
    is_pomodoro: bool,
    pinned: bool,
    rest_color: Color,
    active_color: Color,
    disabled_color: Color,
}

/// 绑定顶层 HWND 的桌面计时器卡片共享表面渲染器。
/// 调用方必须先释放 `TimerCardRenderer`，再清零 `GWLP_USERDATA` 并 `DestroyWindow`。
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
        fonts: &mut FontSystem,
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
                let disabled = slot == TimerControlSlot::SkipPhase && !content.display.is_pomodoro;
                let color = if disabled { disabled_color } else { rest_color };
                gpu.rasterize_icon(
                    skin.icon_pack,
                    slot.icon(content.display.is_running),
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
            action_disabled: TimerControlSlot::ALL
                .map(|slot| slot == TimerControlSlot::SkipPhase && !content.display.is_pomodoro),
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
