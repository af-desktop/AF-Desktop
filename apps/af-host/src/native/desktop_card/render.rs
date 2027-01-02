//! 桌面媒体卡共享绘制管线与共享 DX12 DirectComposition 表面渲染器。

use std::time::Duration;

use af_render::{
    Blend, FontSystem, Frame, Image, Layer, Paint, Rect as DipRect, Renderer, ShaderEffect,
    with_alpha,
};
use af_skin::{IconId, Skin, resolve_icon_svg};
use af_widgets::{
    ButtonMotion, CoverBox, IconButton, LyricView, SpectrumColorMode, SpectrumKind,
    SpectrumOrientation, SpectrumView, TrackText,
};
use windows::Win32::Foundation::HWND;

use super::{
    ambient::{AmbientCoverGlowVisuals, draw_ambient_cover_glow},
    layout::{
        CONTROL_COUNT, CardLayout, ControlSlot, QUICK_ACTION_MAX_COUNT, QuickSlot, SnappedEdges,
    },
    progress::{ProgressBarVisuals, draw_progress_bar},
};
pub(super) use crate::native::gpu_context::{PresentOutcome, SharedGpuContext, SharedSurface};
use crate::native::media::DecodedCover;

fn shift_rect_y(r: DipRect, dy: f32) -> DipRect {
    DipRect::new(r.x, r.y + dy, r.w, r.h)
}

fn shifted_bottom_layout(layout: &CardLayout, dy: f32) -> CardLayout {
    if dy.abs() < 0.001 {
        return *layout;
    }
    let mut shifted = *layout;
    shifted.progress_row_rect = shift_rect_y(layout.progress_row_rect, dy);
    shifted.progress_track_rect = shift_rect_y(layout.progress_track_rect, dy);
    shifted.progress_hit_rect = shift_rect_y(layout.progress_hit_rect, dy);
    shifted.progress_left_time_rect = shift_rect_y(layout.progress_left_time_rect, dy);
    shifted.progress_right_time_rect = shift_rect_y(layout.progress_right_time_rect, dy);
    shifted.control_bar_rect = shift_rect_y(layout.control_bar_rect, dy);
    shifted.mini_spectrum_rect = layout.mini_spectrum_rect.map(|r| shift_rect_y(r, dy));
    for r in &mut shifted.control_rects {
        *r = shift_rect_y(*r, dy);
    }
    shifted
}

fn intersect_clip(outer: Option<DipRect>, inner: DipRect) -> Option<DipRect> {
    if inner.w <= 0.0 || inner.h <= 0.0 {
        return None;
    }
    let Some(o) = outer else {
        return Some(inner);
    };
    let x0 = o.x.max(inner.x);
    let y0 = o.y.max(inner.y);
    let x1 = (o.x + o.w).min(inner.x + inner.w);
    let y1 = (o.y + o.h).min(inner.y + inner.h);
    let w = x1 - x0;
    let h = y1 - y0;
    (w > 0.0 && h > 0.0).then_some(DipRect::new(x0, y0, w, h))
}

pub(in crate::native) struct ControlVisuals {
    pub icons: [IconId; CONTROL_COUNT],
    pub disabled: [bool; CONTROL_COUNT],
    pub active: [bool; CONTROL_COUNT],
    pub motions: [ButtonMotion; CONTROL_COUNT],
}

pub(super) struct CardEditVisuals {
    pub edit_mode: bool,
    pub show_quick_actions: bool,
    pub chrome_alpha: f32,
    pub quick_rects: Vec<(QuickSlot, DipRect)>,
    pub quick_active: [bool; QUICK_ACTION_MAX_COUNT],
    pub quick_motions: [ButtonMotion; QUICK_ACTION_MAX_COUNT],
}

/// 桌面媒体卡可选迷你律动频谱渲染参数。
#[derive(Clone, Copy)]
pub(in crate::native) struct MiniSpectrumVisuals<'a> {
    pub kind: SpectrumKind,
    pub color_mode: SpectrumColorMode,
    pub levels: &'a [f32],
    pub peaks: Option<&'a [f32]>,
    pub playing: bool,
    pub wave_phase: f32,
    pub onset_flux: f32,
    pub siri_shader: Option<&'a ShaderEffect>,
}

pub(in crate::native) struct CardContent<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub caption: Option<&'a str>,
    pub overlay_opacity: f32,
    pub show_lyrics: bool,
    pub backdrop_active: bool,
    pub snapped_edges: SnappedEdges,
    pub hovered_lyric_rect: Option<DipRect>,
    pub progress: ProgressBarVisuals,
    pub ambient: AmbientCoverGlowVisuals<'a>,
    pub mini_spectrum: Option<MiniSpectrumVisuals<'a>>,
    pub chrome_alpha: f32,
    pub chrome_offset_y: f32,
    pub controls: &'a ControlVisuals,
}

/// 按当前 DPI 与皮肤图标包 1:1 物理像素栅格化 4 枚控制按钮图标。
pub(in crate::native) fn rasterize_control_icons(
    canvas: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    dpi: u32,
    icon_size_dip: f32,
    skin: &Skin,
    controls: &ControlVisuals,
) -> [Option<Image>; CONTROL_COUNT] {
    let scale = dpi.max(96) as f32 / 96.0;
    let px = (icon_size_dip * scale).round().max(12.0) as u32;
    std::array::from_fn(|idx| {
        let color =
            IconButton::icon_color(skin, false, controls.active[idx], controls.disabled[idx]);
        let svg = resolve_icon_svg(skin.icon_pack, controls.icons[idx], None);
        canvas
            .svg_tinted(device, queue, [px, px], svg.as_bytes(), color)
            .ok()
    })
}

fn placeholder_icon_px(dpi: u32, cover_rect: DipRect) -> u32 {
    let scale = dpi.max(96) as f32 / 96.0;
    (cover_rect.w.min(cover_rect.h) * 0.48 * scale)
        .round()
        .clamp(16.0, 96.0) as u32
}

/// 按当前 DPI 与皮肤图标包栅格化封面无媒体占位 `IconId::MusicNote` SVG。
pub(in crate::native) fn rasterize_placeholder_icon(
    canvas: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    dpi: u32,
    cover_rect: DipRect,
    skin: &Skin,
) -> Option<Image> {
    let px = placeholder_icon_px(dpi, cover_rect);
    let svg = resolve_icon_svg(skin.icon_pack, IconId::MusicNote, None);
    canvas
        .svg_tinted(
            device,
            queue,
            [px, px],
            svg.as_bytes(),
            skin.colors.muted_foreground,
        )
        .ok()
}

/// 将正式桌面媒体卡绘制到任意 `Frame`（实机、演示窗口与离屏导出共用同一份实现）。
#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn draw_card_into<'a>(
    frame: &mut Frame<'a>,
    layout: &CardLayout,
    skin: &'a Skin,
    params: &CardContent<'a>,
    cover: Option<&'a Image>,
    icon_images: &'a [Option<Image>; CONTROL_COUNT],
    lyrics: &'a LyricView,
    placeholder_icon: Option<&'a Image>,
) {
    crate::native::overlays::surface::draw_overlay_surface_padded(
        frame,
        layout.outer,
        layout.outer_radius_dip,
        skin.spacing.lg_dip,
        skin,
        params.backdrop_active,
        params.overlay_opacity,
    );

    draw_card_contents_into(
        frame,
        layout,
        skin,
        params,
        cover,
        icon_images,
        lyrics,
        placeholder_icon,
    );
}

/// 仅绘制卡片内容层（封面、文案、分隔线、歌词与 4 键控制条），供离屏 `Effect::Glass` 分层合成使用。
#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn draw_card_contents_into<'a>(
    frame: &mut Frame<'a>,
    layout: &CardLayout,
    skin: &'a Skin,
    params: &CardContent<'a>,
    cover: Option<&'a Image>,
    icon_images: &'a [Option<Image>; CONTROL_COUNT],
    lyrics: &'a LyricView,
    placeholder_icon: Option<&'a Image>,
) {
    let _ = draw_ambient_cover_glow(
        frame,
        layout.outer,
        layout.outer_radius_dip,
        skin,
        &params.ambient,
    );

    CoverBox::new(layout.cover_rect)
        .image(cover)
        .placeholder_icon(placeholder_icon)
        .radius(layout.cover_radius_dip)
        .draw(frame, skin);

    let prev_clip = frame.current_clip();
    if let Some(text_clip) = intersect_clip(prev_clip, layout.text_rect) {
        frame.clip(Some(text_clip));
        TrackText::new(layout.text_rect, params.title, params.artist)
            .caption(params.caption)
            .title_size(layout.title_size_dip)
            .artist_size(layout.artist_size_dip)
            .draw(frame, skin);
        frame.clip(prev_clip);
    }

    if params.show_lyrics {
        if let Some(div_y) = layout.divider_y {
            let div_alpha = if skin.high_contrast {
                skin.colors.border[3]
            } else {
                skin.colors.border[3].max(48)
            };
            let div_color = [
                skin.colors.border[0],
                skin.colors.border[1],
                skin.colors.border[2],
                div_alpha,
            ];
            frame.quad(
                DipRect::new(layout.content.x, div_y, layout.content.w, 1.0),
                0.0,
                Paint::Solid(div_color),
            );
        }
        if let (Some(hover_rect), Some(lyrics_rect)) =
            (params.hovered_lyric_rect, layout.lyrics_rect)
            && hover_rect.w > 0.0
            && hover_rect.h > 0.0
            && let Some(lyrics_clip) = intersect_clip(prev_clip, lyrics_rect)
        {
            frame.clip(Some(lyrics_clip));
            let hover_style = skin.control_state_style(af_skin::ControlState::Hover);
            let hover_radius = skin.radius.md_dip.min(hover_rect.h * 0.5).max(0.0);
            let fill = if skin.high_contrast {
                hover_style.fill
            } else {
                Some(with_alpha(
                    skin.colors.selection,
                    skin.colors.selection[3].max(if skin.is_dark { 56 } else { 44 }),
                ))
            };
            if let Some(fill) = fill {
                frame.quad(hover_rect, hover_radius, Paint::Solid(fill));
            }
            let border = if skin.high_contrast {
                hover_style.border
            } else {
                Some(with_alpha(
                    skin.colors.ring,
                    if skin.is_dark { 96 } else { 88 },
                ))
            };
            if let Some(border) = border {
                let border_w = hover_style
                    .border_width_dip
                    .max(skin.radius.border_width_dip);
                if border_w > 0.0 {
                    frame.quad(
                        hover_rect,
                        hover_radius,
                        Paint::Outline {
                            color: border,
                            width_dip: border_w,
                        },
                    );
                }
            }
            frame.clip(prev_clip);
        }
        lyrics.paint(frame);
    }

    let alpha = if params.chrome_alpha.is_finite() {
        params.chrome_alpha.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let dy = if params.chrome_offset_y.is_finite() {
        params.chrome_offset_y
    } else {
        0.0
    };
    if alpha > 0.001 {
        let bottom_layout = shifted_bottom_layout(layout, dy);
        let draw_bottom = |target: &mut Frame<'a>, lay: &CardLayout| {
            draw_progress_bar(target, lay, skin, &params.progress);
            let controls = params.controls;
            for slot in ControlSlot::ALL {
                let idx = slot as usize;
                IconButton::new(lay.control_rects[idx])
                    .icon(icon_images[idx].as_ref(), lay.icon_size_dip)
                    .corner_radius(lay.button_radius_dip)
                    .primary(false)
                    .active(controls.active[idx])
                    .disabled(controls.disabled[idx])
                    .motion(controls.motions[idx])
                    .draw(target, skin);
            }
            if let (Some(spec_rect), Some(spec)) = (lay.mini_spectrum_rect, params.mini_spectrum) {
                let prev = target.current_clip();
                if let Some(clip) = intersect_clip(prev, spec_rect) {
                    target.clip(Some(clip));
                    SpectrumView::new(spec_rect, spec.kind, spec.levels, spec.playing)
                        .color_mode(spec.color_mode)
                        .orientation(SpectrumOrientation::Horizontal)
                        .peaks(spec.peaks)
                        .wave_phase(spec.wave_phase)
                        .onset_flux(spec.onset_flux)
                        .siri_shader(spec.siri_shader)
                        .draw(target, skin);
                    target.clip(prev);
                }
            }
        };
        if alpha >= 0.999 && dy.abs() < 0.01 {
            draw_bottom(frame, layout);
        } else {
            let pill_room = (skin.typography.caption_dip * 2.0 + skin.spacing.md_dip).max(28.0);
            let top = (layout.progress_row_rect.y - pill_room).max(layout.outer.y);
            let bounds = DipRect::new(
                layout.outer.x,
                top,
                layout.outer.w,
                (layout.outer.y + layout.outer.h - top).max(0.0),
            );
            let mut child = Frame::new(frame.dpi, frame.time);
            draw_bottom(&mut child, &bottom_layout);
            frame.layer(
                Layer {
                    bounds,
                    opacity: alpha,
                    blend: Blend::Over,
                },
                child,
                None,
            );
        }
    }

    crate::native::desktop_card_shell::draw_snapped_edge_glow(
        frame,
        layout.outer,
        layout.outer_radius_dip,
        params.snapped_edges,
        skin,
    );
}

/// 绘制桌面媒体卡编辑态边框/四角缩放指示点，以及悬停/编辑态右上角极简快捷操作条。
pub(super) fn draw_card_edit_overlay<'a>(
    frame: &mut Frame<'a>,
    layout: &CardLayout,
    skin: &'a Skin,
    edit: &CardEditVisuals,
    quick_images: &'a [Option<Image>; QUICK_ACTION_MAX_COUNT],
) {
    if edit.edit_mode {
        let outer = layout.outer;
        let ring_color = if skin.high_contrast {
            skin.colors.border_focused
        } else {
            with_alpha(skin.colors.ring, 184)
        };
        let ring_width = skin.radius.focus_border_width_dip.max(1.5);
        frame.quad(
            outer,
            layout.outer_radius_dip,
            Paint::Outline {
                color: ring_color,
                width_dip: ring_width,
            },
        );

        let dot = (skin.spacing.xs_dip + 2.0).clamp(5.0, 7.0);
        let inset = (skin.radius.card_dip * 0.5).max(3.0);
        let dot_color = if skin.high_contrast {
            skin.colors.border_focused
        } else {
            skin.colors.accent
        };
        let dot_outline = if skin.high_contrast {
            skin.colors.background
        } else {
            with_alpha(skin.colors.card, 224)
        };
        let corners = [
            [outer.x + inset, outer.y + inset],
            [outer.x + outer.w - inset - dot, outer.y + inset],
            [outer.x + inset, outer.y + outer.h - inset - dot],
            [
                outer.x + outer.w - inset - dot,
                outer.y + outer.h - inset - dot,
            ],
        ];
        for [cx, cy] in corners {
            let r = DipRect::new(cx.round(), cy.round(), dot, dot);
            frame.quad(r, dot * 0.5, Paint::Solid(dot_color));
            frame.quad(
                r,
                dot * 0.5,
                Paint::Outline {
                    color: dot_outline,
                    width_dip: skin.radius.border_width_dip,
                },
            );
        }
    }

    if edit.show_quick_actions && !edit.quick_rects.is_empty() {
        let alpha = if edit.chrome_alpha.is_finite() {
            edit.chrome_alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if alpha > 0.001 {
            let quick_icon_dip = skin.controls.button_icon_dip();
            let draw_quick = |target: &mut Frame<'a>| {
                for &(slot, rect) in &edit.quick_rects {
                    let idx = slot.index();
                    IconButton::new(rect)
                        .icon(quick_images[idx].as_ref(), quick_icon_dip)
                        .corner_radius(skin.radius.sm_dip)
                        .primary(false)
                        .active(edit.quick_active[idx])
                        .disabled(false)
                        .motion(edit.quick_motions[idx])
                        .draw(target, skin);
                }
            };
            if alpha >= 0.999 {
                draw_quick(frame);
            } else {
                let mut child = Frame::new(frame.dpi, frame.time);
                draw_quick(&mut child);
                frame.layer(
                    Layer {
                        bounds: layout.outer,
                        opacity: alpha,
                        blend: Blend::Over,
                    },
                    child,
                    None,
                );
            }
        }
    }
}

/// 绑定顶层 HWND 的共享 DX12 DirectComposition 预乘透明表面渲染器。
/// 调用方必须先释放 `CardSurfaceRenderer`，再清零 `GWLP_USERDATA` 并 `DestroyWindow`。
pub(super) struct CardSurfaceRenderer {
    surface: SharedSurface,
    cover: Option<(u64, Image, [u32; 2])>,
    prev_cover: Option<(u64, Image, [u32; 2])>,
}

impl CardSurfaceRenderer {
    pub(super) fn new(
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let surface = gpu.create_surface(hwnd, width, height)?;
        Ok(Self {
            surface,
            cover: None,
            prev_cover: None,
        })
    }

    pub(super) fn size_px(&self) -> [u32; 2] {
        self.surface.size_px()
    }

    pub(super) const fn device_generation(&self) -> u64 {
        self.surface.device_generation()
    }

    pub(super) fn resize(&mut self, gpu: &SharedGpuContext, width: u32, height: u32) {
        gpu.resize_surface(&mut self.surface, width, height);
    }

    pub(super) fn release_targets(&mut self) {
        self.surface.release_targets();
    }

    pub(super) fn release_scratch(&mut self) {
        self.surface.release_scratch();
    }

    pub(super) fn sync_cover_with_ambient(
        &mut self,
        gpu: &mut SharedGpuContext,
        cover: Option<&DecodedCover>,
        preserve_prev: bool,
    ) -> Result<(), String> {
        let old = self.cover.take();
        self.prev_cover = if preserve_prev { old } else { None };
        self.cover = match cover {
            Some(cover) => Some((gpu.generation(), gpu.cover_image(cover)?, cover.size)),
            None => None,
        };
        Ok(())
    }

    pub(super) fn clear_prev_cover(&mut self) {
        self.prev_cover = None;
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn sync_cover(
        &mut self,
        gpu: &mut SharedGpuContext,
        cover: Option<&DecodedCover>,
    ) -> Result<(), String> {
        self.sync_cover_with_ambient(gpu, cover, false)
    }

    /// 返回提交结果，避免 `Outdated`/`Lost`/`Timeout`/`Occluded` 吞掉脏标记或死循环重配。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn present_card(
        &mut self,
        gpu: &mut SharedGpuContext,
        dpi: u32,
        skin: &Skin,
        layout: &CardLayout,
        content: &CardContent<'_>,
        lyrics: &LyricView,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, String> {
        self.present_card_with_edit(gpu, dpi, skin, layout, content, lyrics, None, fonts)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn present_card_with_edit(
        &mut self,
        gpu: &mut SharedGpuContext,
        dpi: u32,
        skin: &Skin,
        layout: &CardLayout,
        content: &CardContent<'_>,
        lyrics: &LyricView,
        edit: Option<&CardEditVisuals>,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, String> {
        let scale = dpi.max(96) as f32 / 96.0;
        let px = (layout.icon_size_dip * scale).round().max(12.0) as u32;
        let icon_images: [Option<Image>; CONTROL_COUNT] = std::array::from_fn(|idx| {
            let color = IconButton::icon_color(
                skin,
                false,
                content.controls.active[idx],
                content.controls.disabled[idx],
            );
            gpu.rasterize_icon(skin.icon_pack, content.controls.icons[idx], px, color)
        });
        let quick_images: [Option<Image>; QUICK_ACTION_MAX_COUNT] = match edit {
            Some(edit) if edit.show_quick_actions && !edit.quick_rects.is_empty() => {
                let quick_icon_dip = skin.controls.button_icon_dip();
                let quick_px = (quick_icon_dip * scale).round().max(12.0) as u32;
                std::array::from_fn(|idx| {
                    let slot = QuickSlot::ALL[idx];
                    let shown = edit.quick_rects.iter().any(|(s, _)| *s == slot);
                    if !shown {
                        return None;
                    }
                    let color = IconButton::icon_color(skin, false, edit.quick_active[idx], false);
                    gpu.rasterize_icon(skin.icon_pack, slot.icon(), quick_px, color)
                })
            }
            _ => std::array::from_fn(|_| None),
        };
        let gpu_gen = gpu.generation();
        let cover_entry = self
            .cover
            .as_ref()
            .filter(|(g, _, _)| *g == gpu_gen)
            .map(|(_, img, nat)| (img, *nat));
        let prev_cover_entry = self
            .prev_cover
            .as_ref()
            .filter(|(g, _, _)| *g == gpu_gen)
            .map(|(_, img, nat)| (img, *nat));
        let cover = cover_entry.map(|(img, _)| img);
        let siri_shader = match content.mini_spectrum {
            Some(spec) if spec.kind == SpectrumKind::SiriWave => gpu.siri_wave_shader().ok(),
            _ => None,
        };
        let resolved_content = CardContent {
            title: content.title,
            artist: content.artist,
            caption: content.caption,
            overlay_opacity: content.overlay_opacity,
            show_lyrics: content.show_lyrics,
            backdrop_active: content.backdrop_active,
            snapped_edges: content.snapped_edges,
            hovered_lyric_rect: content.hovered_lyric_rect,
            progress: content.progress,
            ambient: AmbientCoverGlowVisuals {
                current_cover: cover_entry,
                prev_cover: prev_cover_entry,
                ..content.ambient
            },
            mini_spectrum: content.mini_spectrum.map(|spec| MiniSpectrumVisuals {
                siri_shader: siri_shader.as_ref(),
                ..spec
            }),
            chrome_alpha: content.chrome_alpha,
            chrome_offset_y: content.chrome_offset_y,
            controls: content.controls,
        };
        let placeholder_icon = if cover.is_none() {
            let placeholder_px = placeholder_icon_px(dpi, layout.cover_rect);
            gpu.rasterize_icon(
                skin.icon_pack,
                IconId::MusicNote,
                placeholder_px,
                skin.colors.muted_foreground,
            )
        } else {
            None
        };
        let mut frame = Frame::new(dpi.max(96), Duration::ZERO);
        draw_card_into(
            &mut frame,
            layout,
            skin,
            &resolved_content,
            cover,
            &icon_images,
            lyrics,
            placeholder_icon.as_ref(),
        );
        if let Some(edit) = edit {
            draw_card_edit_overlay(&mut frame, layout, skin, edit, &quick_images);
        }
        gpu.present(&mut self.surface, &frame, fonts)
    }
}

impl crate::native::desktop_card_shell::CardRenderer for CardSurfaceRenderer {
    fn create(
        gpu: &mut SharedGpuContext,
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        Self::new(gpu, hwnd, width, height)
    }

    fn size_px(&self) -> [u32; 2] {
        CardSurfaceRenderer::size_px(self)
    }

    fn device_generation(&self) -> u64 {
        CardSurfaceRenderer::device_generation(self)
    }

    fn resize(&mut self, gpu: &SharedGpuContext, width: u32, height: u32) {
        CardSurfaceRenderer::resize(self, gpu, width, height);
    }

    fn release_targets(&mut self) {
        CardSurfaceRenderer::release_targets(self);
    }

    fn release_scratch(&mut self) {
        CardSurfaceRenderer::release_scratch(self);
    }
}

#[cfg(test)]
mod tests {
    use af_motion::MotionPolicy;
    use af_skin::BuiltinSkinId;

    use super::*;
    use crate::native::{
        desktop_card::layout::{LYRICS_HEIGHT_DIP, LYRICS_WIDTH_DIP, compute_layout_at},
        desktop_card_shell::snapped_edge_rects,
    };

    #[test]
    fn snapped_edge_rects_clear_card_corner_radius_and_avoid_corner_overlap() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let outer = DipRect::new(24.0, 32.0, LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP);
        let r = skin.radius.card_dip;
        let line_w = skin.radius.focus_border_width_dip;
        let all_edges = SnappedEdges {
            left: true,
            top: true,
            right: true,
            bottom: true,
        };
        let [left, right, top, bottom] = snapped_edge_rects(outer, r, line_w, all_edges);
        let left = left.expect("left edge");
        let right = right.expect("right edge");
        let top = top.expect("top edge");
        let bottom = bottom.expect("bottom edge");

        // 四条边均向内退让 card_dip 圆角，避免在四角形成直角折线。
        assert_eq!(left.y, outer.y + r);
        assert_eq!(left.y + left.h, outer.y + outer.h - r);
        assert_eq!(right.y, outer.y + r);
        assert_eq!(right.y + right.h, outer.y + outer.h - r);
        assert_eq!(top.x, outer.x + r);
        assert_eq!(top.x + top.w, outer.x + outer.w - r);
        assert_eq!(bottom.x, outer.x + r);
        assert_eq!(bottom.x + bottom.w, outer.x + outer.w - r);

        // 相邻边（如左上）互不重叠。
        assert!(top.y + top.h <= left.y);
        assert!(left.x + left.w <= top.x);
    }

    #[test]
    fn draw_card_contents_restores_outer_clip_after_text_rect_clip() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let layout = compute_layout_at(
            [12.0, 16.0],
            [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
            false,
            &skin,
        );
        let controls = ControlVisuals {
            icons: [
                IconId::Previous,
                IconId::Pause,
                IconId::Next,
                IconId::AppVolume,
            ],
            disabled: [false; CONTROL_COUNT],
            active: [false; CONTROL_COUNT],
            motions: [ButtonMotion::new(MotionPolicy::Reduced); CONTROL_COUNT],
        };
        let params = CardContent {
            title: "测试主标题",
            artist: "测试歌手",
            caption: Some("离线状态"),
            overlay_opacity: 0.0,
            show_lyrics: false,
            backdrop_active: false,
            snapped_edges: SnappedEdges {
                left: true,
                top: true,
                right: false,
                bottom: false,
            },
            hovered_lyric_rect: None,
            progress: ProgressBarVisuals::default(),
            ambient: AmbientCoverGlowVisuals::default(),
            mini_spectrum: None,
            chrome_alpha: 1.0,
            chrome_offset_y: 0.0,
            controls: &controls,
        };
        let icon_images: [Option<Image>; CONTROL_COUNT] = [None, None, None, None];
        let lyrics = LyricView::default();

        let outer_clip = DipRect::new(0.0, 0.0, 600.0, 500.0);
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.clip(Some(outer_clip));
        draw_card_contents_into(
            &mut frame,
            &layout,
            &skin,
            &params,
            None,
            &icon_images,
            &lyrics,
            None,
        );
        assert_eq!(frame.current_clip(), Some(outer_clip));
    }

    #[test]
    fn draw_card_contents_restores_outer_clip_after_lyric_hover_backdrop() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let layout = compute_layout_at(
            [12.0, 16.0],
            [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
            true,
            &skin,
        );
        let lyrics_rect = layout.lyrics_rect.expect("lyrics rect");
        let controls = ControlVisuals {
            icons: [
                IconId::Previous,
                IconId::Pause,
                IconId::Next,
                IconId::AppVolume,
            ],
            disabled: [false; CONTROL_COUNT],
            active: [false; CONTROL_COUNT],
            motions: [ButtonMotion::new(MotionPolicy::Reduced); CONTROL_COUNT],
        };
        let params = CardContent {
            title: "测试主标题",
            artist: "测试歌手",
            caption: None,
            overlay_opacity: 0.0,
            show_lyrics: true,
            backdrop_active: false,
            snapped_edges: SnappedEdges::default(),
            hovered_lyric_rect: Some(DipRect::new(
                lyrics_rect.x + 8.0,
                lyrics_rect.y + 12.0,
                lyrics_rect.w - 16.0,
                28.0,
            )),
            progress: ProgressBarVisuals::default(),
            ambient: AmbientCoverGlowVisuals::default(),
            mini_spectrum: None,
            chrome_alpha: 1.0,
            chrome_offset_y: 0.0,
            controls: &controls,
        };
        let icon_images: [Option<Image>; CONTROL_COUNT] = [None, None, None, None];
        let lyrics = LyricView::default();

        let outer_clip = DipRect::new(0.0, 0.0, 600.0, 500.0);
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.clip(Some(outer_clip));
        draw_card_contents_into(
            &mut frame,
            &layout,
            &skin,
            &params,
            None,
            &icon_images,
            &lyrics,
            None,
        );
        assert_eq!(frame.current_clip(), Some(outer_clip));
    }
}
