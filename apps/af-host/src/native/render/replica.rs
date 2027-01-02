//! 媒体栏复刻变体（`--variant r`）：对齐 `docs/design/media-bar-parity.md` 第 2、3 章的外观绘制。
//!
//! 任务栏横向条与桌面卡片共享同一套布局/绘制 helper，所有颜色、圆角、间距、字号均取自 `af-skin` Token。
use std::f32::consts::{FRAC_PI_2, PI, TAU};

use af_render::{
    Blend, Effect, EffectSource, FillOptions, Frame, Gradient, Image, Layer, LineCap, LineJoin,
    Mesh, Paint, Path, Rect, Renderer, Shape, StrokeOptions,
};
use af_skin::{BuiltinSkinId, Hct, Rgba8, Skin, SurfaceMaterial};

use super::super::visual::{CoverProgressStyle, ReplicaOptions, ReplicaSurfaceMode, Scene};
use super::visual::{
    Artwork, PanelCtx, WEIGHT_BOLD, WEIGHT_REGULAR, WEIGHT_SEMIBOLD, glow, text_line, transparent,
    with_alpha,
};

const WARM_COVER_SIZE: [u32; 2] = [192, 192];
const COOL_COVER_SIZE: [u32; 2] = [240, 150];
const MIN_SPECTRUM_BANDS: usize = 9;
const MAX_SPECTRUM_BANDS: usize = 48;
const ARC_SUBDIVISIONS: usize = 12;
const WAVE_SAMPLES: usize = 28;
const NOTE_OVAL_STEPS: usize = 16;

pub(super) struct CoverAsset {
    pub image: Image,
    pub size: [u32; 2],
    pub dominant_seed: Rgba8,
}

pub(super) struct ReplicaAssets {
    pub warm: CoverAsset,
    pub cool: CoverAsset,
}

impl ReplicaAssets {
    pub fn new(
        (renderer, device, queue): (&Renderer, &wgpu::Device, &wgpu::Queue),
    ) -> Result<Self, String> {
        let warm_rgba = generate_warm_cover(WARM_COVER_SIZE);
        let warm_seed = extract_dominant_seed(&warm_rgba);
        let warm_image = renderer.image(device, queue, WARM_COVER_SIZE, &warm_rgba)?;

        let cool_rgba = generate_cool_cover(COOL_COVER_SIZE);
        let cool_seed = extract_dominant_seed(&cool_rgba);
        let cool_image = renderer.image(device, queue, COOL_COVER_SIZE, &cool_rgba)?;

        Ok(Self {
            warm: CoverAsset {
                image: warm_image,
                size: WARM_COVER_SIZE,
                dominant_seed: warm_seed,
            },
            cool: CoverAsset {
                image: cool_image,
                size: COOL_COVER_SIZE,
                dominant_seed: cool_seed,
            },
        })
    }

    pub fn cover_for(&self, use_cool: bool) -> &CoverAsset {
        if use_cool { &self.cool } else { &self.warm }
    }
}

pub(in crate::native) struct ReplicaMeshes {
    pub(super) panels: [Option<PanelMeshes>; 2],
}

pub(super) struct PanelMeshes {
    area_spectrum: Option<AreaSpectrumMeshes>,
    cover_line: Option<CoverLineMeshes>,
    cover_fill: Option<CoverFillMeshes>,
    note: Option<Mesh>,
}

struct AreaSpectrumMeshes {
    fill: Mesh,
    top_edge: Mesh,
}

struct CoverLineMeshes {
    line: Mesh,
    glow: Mesh,
}

struct CoverFillMeshes {
    back_wave: Mesh,
    front_wave: Mesh,
    waterline: Mesh,
}

#[derive(Clone, Copy, Debug)]
struct ReplicaLayout {
    no_media_note: Option<Rect>,
    cover_slot: Rect,
    cover_image: Rect,
    cover_radius: f32,
    single_line_text: bool,
    title_rect: Rect,
    title_size: f32,
    artist_rect: Option<Rect>,
    artist_size: f32,
    spectrum: Option<Rect>,
    capsule_progress: Option<Rect>,
    bottom_progress: Option<Rect>,
    controls_surface: Option<Rect>,
    controls_radius: f32,
    prev_btn: Option<Rect>,
    play_btn: Option<Rect>,
    next_btn: Option<Rect>,
}

pub(super) fn prepare_meshes(
    scene: &Scene,
    skin: &Skin,
    cover_natural: [u32; 2],
) -> Result<ReplicaMeshes, String> {
    let scale = scene.scale;
    let dip = |px: i32| px as f32 / scale;
    let mut panels: [Option<PanelMeshes>; 2] = [None, None];
    for (index, panel) in scene.panels.iter().copied().enumerate() {
        let Some(panel) = panel else { continue };
        let b = panel.body;
        let body = Rect::new(dip(b.x), dip(b.y), dip(b.w), dip(b.h));
        let layout = compute_layout(body, panel.compact, skin, scene.replica, cover_natural);
        let note = layout
            .no_media_note
            .map(build_music_note_mesh)
            .transpose()?;
        let edge_width = if panel.compact {
            skin.radius.border_width_dip * 1.5
        } else {
            skin.radius.focus_border_width_dip
        };
        let area_spectrum = layout
            .spectrum
            .map(|rect| {
                build_area_spectrum_meshes(
                    rect,
                    scene.replica.spectrum_bands,
                    scene.playing,
                    scene.phase,
                    edge_width,
                )
            })
            .transpose()?
            .flatten();
        let cover_line = if scene.replica.has_media
            && scene.replica.cover_progress == CoverProgressStyle::Line
        {
            let line_w = if panel.compact {
                skin.radius.border_width_dip * 1.75
            } else {
                skin.radius.focus_border_width_dip
            };
            build_cover_line_meshes(
                layout.cover_image,
                layout.cover_radius,
                scene.replica.progress,
                line_w,
                line_w * 2.2,
            )?
        } else {
            None
        };
        let cover_fill = if scene.replica.has_media
            && scene.replica.cover_progress == CoverProgressStyle::Fill
        {
            build_cover_fill_meshes(
                layout.cover_image,
                scene.replica.progress,
                scene.playing,
                scene.phase,
                skin.radius.border_width_dip * 1.5,
            )?
        } else {
            None
        };
        panels[index] = Some(PanelMeshes {
            area_spectrum,
            cover_line,
            cover_fill,
            note,
        });
    }
    Ok(ReplicaMeshes { panels })
}

#[derive(Clone, Copy)]
pub(super) struct PanelStyle {
    pub radius: f32,
    pub focus: bool,
    pub hovered: bool,
    pub has_wallpaper: bool,
}

/// 统一绘制任务栏横向条与桌面卡片：材质栈 → 前景组件（共享 helper）。
pub(super) fn draw_panel<'a>(
    artwork: &'a Artwork,
    frame: &mut Frame<'a>,
    ctx: &PanelCtx<'_>,
    style: PanelStyle,
    meshes: Option<&'a PanelMeshes>,
) {
    let cover = artwork.replica_cover(ctx.scene.replica.use_cool_cover);
    draw_material_stack(frame, ctx, style, cover);

    let layout = compute_layout(
        ctx.body,
        ctx.panel.compact,
        ctx.skin,
        ctx.scene.replica,
        cover.size,
    );
    if let Some(note_rect) = layout.no_media_note {
        draw_no_media_note(frame, ctx, note_rect, meshes.and_then(|m| m.note.as_ref()));
        return;
    }

    draw_cover(frame, ctx, &layout, cover, meshes);
    draw_text(frame, ctx, &layout);
    if let Some(spec_rect) = layout.spectrum {
        draw_area_spectrum(
            frame,
            ctx,
            spec_rect,
            meshes.and_then(|m| m.area_spectrum.as_ref()),
        );
    }
    if let Some(prog_rect) = layout.capsule_progress {
        draw_progress_bar(frame, ctx, prog_rect, ctx.scene.replica.progress);
    }
    if let Some(bp_rect) = layout.bottom_progress {
        draw_progress_bar(frame, ctx, bp_rect, ctx.scene.replica.progress);
    }
    draw_controls(artwork, frame, ctx, &layout);
}

/// 第 2 章材质栈：可选模糊封面纹理 → 材质底色（Transparent/Frosted）→ 语义描边 + 顶部微高光线。
/// 高对比或关闭透明时强制降级为纯色 + 清晰边框。
fn draw_material_stack<'a>(
    frame: &mut Frame<'a>,
    ctx: &PanelCtx<'_>,
    style: PanelStyle,
    cover: &'a CoverAsset,
) {
    let PanelStyle {
        radius,
        focus,
        hovered,
        has_wallpaper,
    } = style;
    let skin = ctx.skin;
    let colors = &skin.colors;
    let spacing = &skin.spacing;
    let opts = ctx.scene.replica;
    let body = ctx.body;
    let surface = if ctx.panel.compact {
        &skin.surface_taskbar
    } else {
        &skin.surface_card
    };

    if ctx.scene.backdrop && skin.bloom.enabled {
        let pad = if ctx.panel.compact {
            spacing.lg_dip + spacing.xxs_dip
        } else {
            spacing.xl_dip + spacing.lg_dip
        };
        let spread = ctx.local(-pad, -pad, body.w + 2. * pad, body.h + 2. * pad);
        let strength = if hovered {
            skin.bloom.hover_glow_alpha
        } else {
            skin.bloom.idle_glow_alpha
        };
        if strength > 0 {
            let [r, g, b, _] = skin.bloom.glow;
            glow(frame, spread, [r, g, b, strength]);
        }
    }

    let border = if focus {
        skin.radius.focus_border_width_dip
    } else {
        skin.radius.border_width_dip
    };
    let rim = if focus {
        colors.border_focused
    } else {
        colors.border
    };

    let degraded = skin.high_contrast
        || !ctx.scene.transparency
        || matches!(surface, SurfaceMaterial::Solid { .. });
    if degraded {
        let solid_color = match *surface {
            SurfaceMaterial::Solid { color } => color,
            _ => with_alpha(colors.card, 255),
        };
        frame.quad(body, radius, Paint::Solid(solid_color));
        frame.quad(
            body,
            radius,
            Paint::Outline {
                color: rim,
                width_dip: border,
            },
        );
        return;
    }

    // 0) 磨砂模式且存在桌面背景时，先模糊下层背景（仅模糊，底色留给后续层按规范顺序叠加）。
    if has_wallpaper
        && ctx.scene.glass
        && opts.surface_mode == ReplicaSurfaceMode::Frosted
        && let SurfaceMaterial::NativeGlass { blur_dip, tint, .. } = *surface
    {
        frame.effect(
            Layer::new(body),
            Frame::new(frame.dpi, ctx.phase),
            None,
            Effect::Glass {
                tint: transparent(tint),
                radius_dip: blur_dip,
                corner_dip: radius,
            },
        );
    }

    // 1) 可选模糊封面纹理（等比铺满裁切 + 高斯模糊，经圆角蒙版裁切）。
    if opts.blurred_cover_backdrop && opts.has_media {
        let blur_dip = match *surface {
            SurfaceMaterial::NativeGlass { blur_dip, .. } => blur_dip.max(spacing.lg_dip),
            SurfaceMaterial::ImageBackdrop { blur_dip, .. } => blur_dip.max(spacing.md_dip),
            _ => spacing.lg_dip,
        };
        let layer_bounds = Rect::new(
            body.x - blur_dip,
            body.y - blur_dip,
            body.w + blur_dip * 2.,
            body.h + blur_dip * 2.,
        );
        let fill_rect = aspect_fill_rect(body, cover.size, blur_dip);
        let mut content = Frame::new(frame.dpi, ctx.phase);
        content.quad(fill_rect, 0., Paint::Image(&cover.image));
        let mut mask = Frame::new(frame.dpi, ctx.phase);
        mask.quad(body, radius, colors.foreground);
        let opacity = match opts.surface_mode {
            ReplicaSurfaceMode::Transparent => f32::from(colors.selection[3]) / 255.,
            ReplicaSurfaceMode::Frosted if has_wallpaper => f32::from(colors.ring[3]) / 255.,
            ReplicaSurfaceMode::Frosted => 1.0,
        };
        frame.effect(
            Layer {
                bounds: layer_bounds,
                opacity,
                blend: Blend::Over,
            },
            content,
            Some(mask),
            Effect::Blur {
                source: EffectSource::Layer,
                radius_dip: blur_dip,
            },
        );
    }

    // 2) 材质底色（Transparent / Frosted）。
    match opts.surface_mode {
        ReplicaSurfaceMode::Transparent => {
            frame.quad(
                body,
                radius,
                Paint::Solid(with_alpha(colors.surface, colors.progress_track[3])),
            );
        }
        ReplicaSurfaceMode::Frosted => {
            let paint = match *surface {
                SurfaceMaterial::NativeGlass { tint, .. } if has_wallpaper => Paint::Solid(tint),
                _ => Paint::Linear {
                    from: [0., 0.],
                    to: [0., 1.],
                    stops: Gradient {
                        colors: colors.card_gradient,
                        middle: colors.card_gradient_middle,
                    },
                },
            };
            frame.quad(body, radius, paint);
        }
    }

    // 3) 语义描边 + 顶部微高光线。
    frame.quad(
        body,
        radius,
        Paint::Outline {
            color: rim,
            width_dip: border,
        },
    );
    let highlight_inset = radius.min(body.w * 0.25);
    let highlight_w = (body.w - highlight_inset * 2.).max(0.);
    if highlight_w > 0. {
        let hi_color = if skin.is_dark {
            with_alpha(colors.foreground, colors.border[3].saturating_mul(2))
        } else {
            with_alpha(colors.card, colors.ring[3])
        };
        frame.quad(
            Rect::new(
                body.x + highlight_inset,
                body.y + border,
                highlight_w,
                skin.radius.border_width_dip,
            ),
            0.,
            Paint::Linear {
                from: [0., 0.],
                to: [1., 0.],
                stops: Gradient {
                    colors: [transparent(hi_color), hi_color, transparent(hi_color)],
                    middle: 0.5,
                },
            },
        );
    }
}

/// 封面绘制（任务栏条与桌面卡片共用）：原比例留白不裁切、Token 圆角、Fill 注水、暂停语义遮罩、Line 轮廓进度。
fn draw_cover<'a>(
    frame: &mut Frame<'a>,
    ctx: &PanelCtx<'_>,
    layout: &ReplicaLayout,
    cover: &'a CoverAsset,
    meshes: Option<&'a PanelMeshes>,
) {
    let skin = ctx.skin;
    let colors = &skin.colors;
    let opts = ctx.scene.replica;
    let slot = layout.cover_slot;
    let img = layout.cover_image;
    let r = layout.cover_radius;

    // 若封面非 1:1 留白，先绘制柔和语义底槽以体现等比留白不裁切。
    let letterboxed = (img.w - slot.w).abs() > 0.5 || (img.h - slot.h).abs() > 0.5;
    if letterboxed {
        let slot_r = if ctx.panel.compact {
            skin.radius.sm_dip.min(slot.w.min(slot.h) * 0.25)
        } else {
            skin.radius.lg_dip.min(slot.w.min(slot.h) * 0.25)
        };
        let matte = if skin.high_contrast {
            colors.muted
        } else {
            with_alpha(colors.muted, colors.progress_track[3])
        };
        frame.quad(slot, slot_r, Paint::Solid(matte));
        frame.quad(
            slot,
            slot_r,
            Paint::Outline {
                color: colors.border,
                width_dip: skin.radius.border_width_dip,
            },
        );
    }

    frame.quad(img, r, Paint::Image(&cover.image));

    // Fill 封面进度：自下而上注水，双层错相位正弦水面 + 水位线（圆角蒙版内裁切）。
    if opts.cover_progress == CoverProgressStyle::Fill
        && let Some(fill) = meshes.and_then(|m| m.cover_fill.as_ref())
    {
        let mut wave_layer = Frame::new(frame.dpi, ctx.phase);
        let back_alpha = if skin.high_contrast {
            colors.progress_track[3]
        } else {
            colors.selection[3].max(colors.border[3].saturating_mul(2))
        };
        let front_top_alpha = if skin.high_contrast {
            colors.ring[3]
        } else {
            colors.ring[3] / 2
        };
        let front_bot_alpha = if skin.high_contrast {
            colors.ring[3]
        } else {
            colors.ring[3].saturating_sub(colors.border[3])
        };
        wave_layer.mesh(
            &fill.back_wave,
            [0., 0.],
            with_alpha(ctx.accent, back_alpha),
        );
        wave_layer.mesh_paint(
            &fill.front_wave,
            [0., 0.],
            Paint::Linear {
                from: [0., 0.],
                to: [0., 1.],
                stops: Gradient {
                    colors: [
                        with_alpha(ctx.accent, front_top_alpha),
                        with_alpha(
                            ctx.primary,
                            u8::try_from(
                                (u16::from(front_top_alpha) + u16::from(front_bot_alpha)) / 2,
                            )
                            .unwrap_or(u8::MAX),
                        ),
                        with_alpha(ctx.primary, front_bot_alpha),
                    ],
                    middle: 0.5,
                },
            },
        );
        let line_color = if skin.high_contrast {
            ctx.ink
        } else {
            with_alpha(ctx.ink, colors.border_focused[3])
        };
        wave_layer.mesh(&fill.waterline, [0., 0.], line_color);

        let mut mask = Frame::new(frame.dpi, ctx.phase);
        mask.quad(img, r, colors.foreground);
        frame.layer(Layer::new(img), wave_layer, Some(mask));
    }

    // 暂停遮罩：半透明语义明暗遮罩叠于封面上、状态符号叠于遮罩之上。
    if !ctx.scene.playing {
        let scrim_alpha = if skin.high_contrast {
            255
        } else {
            colors.card[3].saturating_sub(colors.border[3])
        };
        frame.quad(
            img,
            r,
            Paint::Solid(with_alpha(colors.background, scrim_alpha)),
        );
        draw_cover_pause_symbol(frame, ctx, img);
    }

    // Line 封面进度：沿圆角轮廓自顶部中点顺时针的强调色细线 + 细外晕（无底轨）。
    if opts.cover_progress == CoverProgressStyle::Line
        && let Some(line) = meshes.and_then(|m| m.cover_line.as_ref())
    {
        if !skin.high_contrast {
            let blur = skin.spacing.xs_dip;
            let pad = blur * 2.;
            let bounds = Rect::new(img.x - pad, img.y - pad, img.w + pad * 2., img.h + pad * 2.);
            let glow_alpha = skin.bloom.hover_glow_alpha.max(colors.ring[3] / 2);
            let mut glow_frame = Frame::new(frame.dpi, ctx.phase);
            glow_frame.mesh(&line.glow, [0., 0.], with_alpha(ctx.accent, glow_alpha));
            frame.clip(Some(ctx.body));
            frame.effect(
                Layer::new(bounds),
                glow_frame,
                None,
                Effect::Blur {
                    source: EffectSource::Layer,
                    radius_dip: blur,
                },
            );
            frame.clip(None);
        }
        frame.mesh(&line.line, [0., 0.], ctx.accent);
    } else {
        frame.quad(
            img,
            r,
            Paint::Outline {
                color: colors.border,
                width_dip: skin.radius.border_width_dip,
            },
        );
    }
}

fn draw_cover_pause_symbol(frame: &mut Frame<'_>, ctx: &PanelCtx<'_>, cover: Rect) {
    let spacing = &ctx.skin.spacing;
    let radius = &ctx.skin.radius;
    let side = cover.w.min(cover.h);
    let bar_h = (side * 0.36).clamp(spacing.sm_dip, spacing.xl_dip + spacing.sm_dip);
    let bar_w = (bar_h * 0.26).max(spacing.xxs_dip + radius.border_width_dip);
    let gap = bar_w * 1.1;
    let bar_r = (bar_w * 0.45).min(radius.sm_dip);
    let cx = cover.x + cover.w * 0.5;
    let top = cover.y + (cover.h - bar_h) * 0.5;
    frame.quad(
        Rect::new(cx - gap * 0.5 - bar_w, top, bar_w, bar_h),
        bar_r,
        ctx.ink,
    );
    frame.quad(Rect::new(cx + gap * 0.5, top, bar_w, bar_h), bar_r, ctx.ink);
}

/// 无媒体音符：图标颜色随强调色 Token。
fn draw_no_media_note<'a>(
    frame: &mut Frame<'a>,
    ctx: &PanelCtx<'_>,
    note_rect: Rect,
    note_mesh: Option<&'a Mesh>,
) {
    let skin = ctx.skin;
    let colors = &skin.colors;
    let badge_r = skin.radius.md_dip.min(note_rect.w.min(note_rect.h) * 0.5);
    let badge_bg = if skin.high_contrast {
        colors.secondary
    } else {
        with_alpha(ctx.accent, colors.selection[3] / 2)
    };
    frame.quad(note_rect, badge_r, Paint::Solid(badge_bg));
    if let Some(mesh) = note_mesh {
        if !skin.high_contrast && skin.bloom.enabled && skin.bloom.radius_dip > 0. {
            let blur = skin.spacing.xs_dip;
            let pad = blur * 2.;
            let bounds = Rect::new(
                note_rect.x - pad,
                note_rect.y - pad,
                note_rect.w + pad * 2.,
                note_rect.h + pad * 2.,
            );
            let mut halo = Frame::new(frame.dpi, ctx.phase);
            halo.mesh(
                mesh,
                [0., 0.],
                with_alpha(ctx.accent, skin.bloom.hover_glow_alpha),
            );
            frame.clip(Some(ctx.body));
            frame.effect(
                Layer::new(bounds),
                halo,
                None,
                Effect::Blur {
                    source: EffectSource::Layer,
                    radius_dip: blur,
                },
            );
            frame.clip(None);
        }
        frame.mesh(mesh, [0., 0.], ctx.accent);
    }
}

/// 文字区绘制（双行自适应：标题 + 歌手次级透明度；窄高度自动退化单行）。
fn draw_text<'a>(frame: &mut Frame<'a>, ctx: &PanelCtx<'_>, layout: &ReplicaLayout) {
    let title_weight = if ctx.panel.compact {
        WEIGHT_SEMIBOLD
    } else {
        WEIGHT_BOLD
    };
    if layout.single_line_text {
        text_line(
            frame,
            ctx.scene.labels.single_line,
            layout.title_rect,
            layout.title_size,
            ctx.ink,
            title_weight,
        );
        return;
    }
    text_line(
        frame,
        ctx.scene.labels.title,
        layout.title_rect,
        layout.title_size,
        ctx.ink,
        title_weight,
    );
    if let Some(artist_rect) = layout.artist_rect {
        let artist_color = if ctx.skin.high_contrast {
            ctx.quiet_ink
        } else {
            with_alpha(ctx.quiet_ink, ctx.skin.colors.card[3])
        };
        text_line(
            frame,
            ctx.scene.labels.artist,
            artist_rect,
            layout.artist_size,
            artist_color,
            WEIGHT_REGULAR,
        );
    }
}

/// Area 频谱绘制（平滑面积曲线 + 高亮顶缘，与文字共用前景 Token）。
fn draw_area_spectrum<'a>(
    frame: &mut Frame<'a>,
    ctx: &PanelCtx<'_>,
    rect: Rect,
    meshes: Option<&'a AreaSpectrumMeshes>,
) {
    let Some(spec) = meshes else { return };
    let skin = ctx.skin;
    let colors = &skin.colors;
    let fg = ctx.ink;

    if skin.high_contrast {
        frame.mesh(
            &spec.fill,
            [0., 0.],
            with_alpha(fg, colors.progress_track[3]),
        );
        frame.mesh(&spec.top_edge, [0., 0.], fg);
        return;
    }

    let top_alpha = colors.ring[3] / 2;
    let mid_alpha = colors.selection[3];
    let bot_alpha = colors.border[3];
    frame.mesh_paint(
        &spec.fill,
        [0., 0.],
        Paint::Linear {
            from: [0., 0.],
            to: [0., 1.],
            stops: Gradient {
                colors: [
                    with_alpha(fg, top_alpha),
                    with_alpha(fg, mid_alpha),
                    with_alpha(fg, bot_alpha),
                ],
                middle: 0.55,
            },
        },
    );

    let bloom = skin.bloom.enabled
        && ctx.scene.playing
        && skin.bloom.intensity > 0.
        && skin.bloom.radius_dip > 0.;
    if bloom {
        let pad = skin.spacing.xs_dip;
        let bounds = Rect::new(
            rect.x - pad,
            rect.y - pad,
            rect.w + pad * 2.,
            rect.h + pad * 2.,
        );
        let mut edge_frame = Frame::new(frame.dpi, ctx.phase);
        edge_frame.mesh(&spec.top_edge, [0., 0.], fg);
        frame.clip(Some(ctx.body));
        frame.effect(
            Layer::new(bounds),
            edge_frame,
            None,
            Effect::Bloom {
                source: EffectSource::Layer,
                radius_dip: skin.spacing.xs_dip,
                threshold: skin.bloom.threshold,
                intensity: skin.bloom.intensity * 0.65,
            },
        );
        frame.clip(None);
    } else {
        frame.mesh(&spec.top_edge, [0., 0.], fg);
    }
}

/// 胶囊进度条与可选静置底部进度细条共用绘制。
fn draw_progress_bar(frame: &mut Frame<'_>, ctx: &PanelCtx<'_>, rect: Rect, progress: f32) {
    let p = progress.clamp(0., 1.);
    let r = rect.h * 0.5;
    frame.quad(rect, r, ctx.skin.colors.progress_track);
    if p > 0. && rect.w > 0. {
        let fill_w = (rect.w * p).clamp(rect.h.min(rect.w), rect.w);
        frame.quad(Rect::new(rect.x, rect.y, fill_w, rect.h), r, ctx.accent);
    }
}

/// 常驻控制组：交互表面 Token（圆角 + 语义底色 + 微高光）包圆形图标按钮（上一首/播停/下一首）。
fn draw_controls<'a>(
    artwork: &'a Artwork,
    frame: &mut Frame<'a>,
    ctx: &PanelCtx<'_>,
    layout: &ReplicaLayout,
) {
    let Some(surface) = layout.controls_surface else {
        return;
    };
    let skin = ctx.skin;
    let colors = &skin.colors;
    let r = layout.controls_radius;

    let surface_fill = if skin.high_contrast {
        colors.secondary
    } else {
        with_alpha(colors.secondary, colors.card[3])
    };
    frame.quad(surface, r, Paint::Solid(surface_fill));
    frame.quad(
        surface,
        r,
        Paint::Outline {
            color: colors.border,
            width_dip: skin.radius.border_width_dip,
        },
    );
    if !skin.high_contrast {
        let inset = r.min(surface.w * 0.25);
        let hi_w = (surface.w - inset * 2.).max(0.);
        if hi_w > 0. {
            let hi = if skin.is_dark {
                with_alpha(colors.foreground, colors.border[3])
            } else {
                with_alpha(colors.card, colors.ring[3])
            };
            frame.quad(
                Rect::new(
                    surface.x + inset,
                    surface.y + skin.radius.border_width_dip,
                    hi_w,
                    skin.radius.border_width_dip,
                ),
                0.,
                Paint::Linear {
                    from: [0., 0.],
                    to: [1., 0.],
                    stops: Gradient {
                        colors: [transparent(hi), hi, transparent(hi)],
                        middle: 0.5,
                    },
                },
            );
        }
    }

    if let Some(prev) = layout.prev_btn {
        draw_circle_icon_button(frame, ctx, prev, artwork.prev_mesh());
    }
    if let Some(play) = layout.play_btn {
        frame.ellipse(play, ctx.primary);
        artwork.draw_play_pause_glyph(frame, ctx, play, ctx.primary_ink);
    }
    if let Some(next) = layout.next_btn {
        draw_circle_icon_button(frame, ctx, next, artwork.next_mesh());
    }
}

fn draw_circle_icon_button<'a>(
    frame: &mut Frame<'a>,
    ctx: &PanelCtx<'_>,
    rect: Rect,
    icon: &'a Mesh,
) {
    let skin = ctx.skin;
    let colors = &skin.colors;
    let fill = if skin.high_contrast {
        colors.muted
    } else {
        with_alpha(colors.muted, colors.selection[3])
    };
    frame.ellipse(rect, fill);
    frame.shape(
        rect,
        Shape::Ring {
            width_dip: skin.radius.border_width_dip,
        },
        colors.border,
    );
    let center = [rect.x + rect.w * 0.5, rect.y + rect.h * 0.5];
    frame.mesh(icon, center, colors.secondary_foreground);
}

fn compute_layout(
    body: Rect,
    compact: bool,
    skin: &Skin,
    opts: ReplicaOptions,
    cover_natural: [u32; 2],
) -> ReplicaLayout {
    let spacing = &skin.spacing;
    let radius = &skin.radius;
    let typography = &skin.typography;
    let local = |x, y, w, h| Rect::new(body.x + x, body.y + y, w, h);

    if !opts.has_media {
        let pad = if compact {
            spacing.xs_dip
        } else {
            spacing.lg_dip
        };
        let side = (body.h - pad * 2.).min(body.w - pad * 2.).max(0.);
        let note = local((body.w - side) * 0.5, (body.h - side) * 0.5, side, side);
        return ReplicaLayout {
            no_media_note: Some(note),
            cover_slot: note,
            cover_image: note,
            cover_radius: radius.sm_dip,
            single_line_text: true,
            title_rect: Rect::new(body.x, body.y, 0., 0.),
            title_size: typography.taskbar_primary_dip,
            artist_rect: None,
            artist_size: typography.taskbar_secondary_dip,
            spectrum: None,
            capsule_progress: None,
            bottom_progress: None,
            controls_surface: None,
            controls_radius: 0.,
            prev_btn: None,
            play_btn: None,
            next_btn: None,
        };
    }

    if compact {
        let pad = spacing.xs_dip;
        let gap = spacing.sm_dip;
        let bottom_progress = opts.bottom_progress.then(|| {
            let bp_h = spacing.xxs_dip;
            let bp_inset = radius.taskbar_dip.min(body.w * 0.25);
            local(
                bp_inset,
                body.h - bp_h,
                (body.w - bp_inset * 2.).max(0.),
                bp_h,
            )
        });
        let content_h = if opts.bottom_progress {
            (body.h - spacing.xxs_dip).max(0.)
        } else {
            body.h
        };
        let cover_s = (content_h - pad * 2.).max(0.);
        let cover_slot = local(pad, (content_h - cover_s) * 0.5, cover_s, cover_s);
        let cover_image = fit_aspect_ratio(cover_slot, cover_natural);
        let cover_radius = radius.sm_dip.min(cover_image.w.min(cover_image.h) * 0.25);

        let ctrl_pad = spacing.xxs_dip;
        let btn_gap = spacing.xxs_dip;
        let max_btn = (content_h - pad * 2. - ctrl_pad * 2.).max(spacing.md_dip);
        let play_s = (spacing.xl_dip + spacing.xxs_dip).min(max_btn);
        let btn_s = spacing.xl_dip.min(play_s);
        let ctrl_w = btn_s * 2. + play_s + btn_gap * 2. + ctrl_pad * 2.;
        let ctrl_h = play_s + ctrl_pad * 2.;
        let ctrl_x = body.w - pad - ctrl_w;
        let ctrl_y = (content_h - ctrl_h) * 0.5;
        let controls_surface = Some(local(ctrl_x, ctrl_y, ctrl_w, ctrl_h));
        let prev_btn = Some(local(
            ctrl_x + ctrl_pad,
            ctrl_y + (ctrl_h - btn_s) * 0.5,
            btn_s,
            btn_s,
        ));
        let play_btn = Some(local(
            ctrl_x + ctrl_pad + btn_s + btn_gap,
            ctrl_y + ctrl_pad,
            play_s,
            play_s,
        ));
        let next_btn = Some(local(
            ctrl_x + ctrl_pad + btn_s + play_s + btn_gap * 2.,
            ctrl_y + (ctrl_h - btn_s) * 0.5,
            btn_s,
            btn_s,
        ));

        let spec_w = spacing.xl_dip * 2. + spacing.sm_dip;
        let spec_h = (spacing.lg_dip + spacing.xs_dip).min((content_h - pad * 2.).max(0.));
        let spec_x = ctrl_x - gap - spec_w;
        let spec_y = (content_h - spec_h) * 0.5;
        let text_x = pad + cover_s + gap;
        let show_spectrum = spec_h > spacing.xs_dip && spec_x > text_x + spacing.xl_dip * 2.;
        let spectrum = show_spectrum.then(|| local(spec_x, spec_y, spec_w, spec_h));
        let right_edge = if show_spectrum {
            spec_x - gap
        } else {
            ctrl_x - gap
        };
        let text_w = (right_edge - text_x).max(0.);

        let title_size = typography.taskbar_primary_dip;
        let artist_size = typography.taskbar_secondary_dip;
        let title_h = title_size + spacing.xxs_dip;
        let artist_h = artist_size + spacing.xxs_dip;
        let line_gap = spacing.xxs_dip;
        let two_line_h = title_h + line_gap + artist_h;
        let (single_line_text, title_rect, artist_rect) =
            if content_h >= two_line_h + spacing.xs_dip {
                let top = (content_h - two_line_h) * 0.5;
                (
                    false,
                    local(text_x, top, text_w, title_h),
                    Some(local(text_x, top + title_h + line_gap, text_w, artist_h)),
                )
            } else {
                let single_h = title_h.min(content_h);
                (
                    true,
                    local(text_x, (content_h - single_h) * 0.5, text_w, single_h),
                    None,
                )
            };

        ReplicaLayout {
            no_media_note: None,
            cover_slot,
            cover_image,
            cover_radius,
            single_line_text,
            title_rect,
            title_size,
            artist_rect,
            artist_size,
            spectrum,
            capsule_progress: None,
            bottom_progress,
            controls_surface,
            controls_radius: ctrl_h * 0.5,
            prev_btn,
            play_btn,
            next_btn,
        }
    } else {
        let pad = spacing.lg_dip;
        let gap = spacing.md_dip;
        let cover_s = (body.h - pad * 2.).max(0.);
        let cover_slot = local(pad, pad, cover_s, cover_s);
        let cover_image = fit_aspect_ratio(cover_slot, cover_natural);
        let cover_radius = radius.lg_dip.min(cover_image.w.min(cover_image.h) * 0.25);

        let col_x = pad + cover_s + gap;
        let col_w = (body.w - pad - col_x).max(0.);
        let title_size = typography.card_title_dip + spacing.xs_dip;
        let title_h = title_size + spacing.xs_dip;
        let title_y = pad;
        let title_rect = local(col_x, title_y, col_w, title_h);

        let artist_size = typography.card_body_dip;
        let artist_h = artist_size + spacing.xs_dip;
        let artist_y = title_y + title_h + spacing.xxs_dip;
        let artist_rect = Some(local(col_x, artist_y, col_w, artist_h));

        let prog_h = spacing.xs_dip + spacing.xxs_dip;
        let prog_y = artist_y + artist_h + spacing.sm_dip;
        let capsule_progress = Some(local(col_x, prog_y, col_w, prog_h));

        let ctrl_pad = spacing.xs_dip;
        let btn_gap = spacing.xs_dip;
        let btn_s = spacing.xl_dip + spacing.xs_dip;
        let play_s = spacing.xl_dip + spacing.sm_dip;
        let ctrl_w = btn_s * 2. + play_s + btn_gap * 2. + ctrl_pad * 2.;
        let ctrl_h = play_s + ctrl_pad * 2.;
        let ctrl_x = body.w - pad - ctrl_w;
        let ctrl_y = pad + cover_s - ctrl_h;
        let controls_surface = Some(local(ctrl_x, ctrl_y, ctrl_w, ctrl_h));
        let prev_btn = Some(local(
            ctrl_x + ctrl_pad,
            ctrl_y + (ctrl_h - btn_s) * 0.5,
            btn_s,
            btn_s,
        ));
        let play_btn = Some(local(
            ctrl_x + ctrl_pad + btn_s + btn_gap,
            ctrl_y + ctrl_pad,
            play_s,
            play_s,
        ));
        let next_btn = Some(local(
            ctrl_x + ctrl_pad + btn_s + play_s + btn_gap * 2.,
            ctrl_y + (ctrl_h - btn_s) * 0.5,
            btn_s,
            btn_s,
        ));

        let spec_x = col_x;
        let spec_w = (ctrl_x - gap - spec_x).max(0.);
        let spec_h = spacing.xl_dip + spacing.xs_dip;
        let spec_y = ctrl_y + (ctrl_h - spec_h) * 0.5;
        let spectrum = (spec_w > spacing.md_dip).then(|| local(spec_x, spec_y, spec_w, spec_h));

        ReplicaLayout {
            no_media_note: None,
            cover_slot,
            cover_image,
            cover_radius,
            single_line_text: false,
            title_rect,
            title_size,
            artist_rect,
            artist_size,
            spectrum,
            capsule_progress,
            bottom_progress: None,
            controls_surface,
            controls_radius: ctrl_h * 0.5,
            prev_btn,
            play_btn,
            next_btn,
        }
    }
}

/// 等比完整缩放（contain），居中留白不裁切。
pub(super) fn fit_aspect_ratio(slot: Rect, natural: [u32; 2]) -> Rect {
    if slot.w <= 0. || slot.h <= 0. || natural[0] == 0 || natural[1] == 0 {
        return slot;
    }
    let nw = natural[0] as f32;
    let nh = natural[1] as f32;
    let scale = (slot.w / nw).min(slot.h / nh);
    let w = nw * scale;
    let h = nh * scale;
    Rect::new(
        slot.x + (slot.w - w) * 0.5,
        slot.y + (slot.h - h) * 0.5,
        w,
        h,
    )
}

/// 等比铺满裁切（cover），用于高斯模糊封面背景纹理。
fn aspect_fill_rect(bounds: Rect, natural: [u32; 2], expand: f32) -> Rect {
    let target = Rect::new(
        bounds.x - expand,
        bounds.y - expand,
        bounds.w + expand * 2.,
        bounds.h + expand * 2.,
    );
    if target.w <= 0. || target.h <= 0. || natural[0] == 0 || natural[1] == 0 {
        return target;
    }
    let nw = natural[0] as f32;
    let nh = natural[1] as f32;
    let scale = (target.w / nw).max(target.h / nh);
    let w = nw * scale;
    let h = nh * scale;
    Rect::new(
        target.x + (target.w - w) * 0.5,
        target.y + (target.h - h) * 0.5,
        w,
        h,
    )
}

/// 构建 Area 频谱的平滑面积网格与高亮顶缘描边网格（Catmull-Rom 转三次 Bézier）。
fn build_area_spectrum_meshes(
    rect: Rect,
    band_count: usize,
    playing: bool,
    phase_secs: f32,
    edge_width: f32,
) -> Result<Option<AreaSpectrumMeshes>, String> {
    if rect.w <= 1. || rect.h <= 1. {
        return Ok(None);
    }
    let bands = band_count.clamp(MIN_SPECTRUM_BANDS, MAX_SPECTRUM_BANDS);
    let top_min = rect.y + edge_width * 0.5;
    let bottom = rect.y + rect.h;
    let usable_h = (bottom - top_min).max(1.);
    let points: Vec<[f32; 2]> = (0..bands)
        .map(|i| {
            let u = i as f32 / (bands - 1) as f32;
            let x = rect.x + rect.w * u;
            let ratio = if playing {
                let env = 0.24 + 0.76 * (u * PI).sin().max(0.).powf(0.65);
                let h1 = 0.28 * (i as f32 * 0.85 + phase_secs * 2.4 + 0.4).sin();
                let h2 = 0.16 * (i as f32 * 1.72 - phase_secs * 3.8 + 1.1).cos();
                (env * (0.64 + h1 + h2)).clamp(0.14, 0.94)
            } else {
                0.08
            };
            [x, bottom - usable_h * ratio]
        })
        .collect();

    let mut top_builder = Path::builder();
    let mut fill_builder = Path::builder();
    top_builder.begin(points[0].into());
    fill_builder.begin(points[0].into());
    for i in 0..(points.len() - 1) {
        let p0 = points[i.saturating_sub(1)];
        let p1 = points[i];
        let p2 = points[i + 1];
        let p3 = points[(i + 2).min(points.len() - 1)];
        let c1 = [
            p1[0] + (p2[0] - p0[0]) / 6.,
            (p1[1] + (p2[1] - p0[1]) / 6.).clamp(top_min, bottom),
        ];
        let c2 = [
            p2[0] - (p3[0] - p1[0]) / 6.,
            (p2[1] - (p3[1] - p1[1]) / 6.).clamp(top_min, bottom),
        ];
        top_builder.cubic_bezier_to(c1.into(), c2.into(), p2.into());
        fill_builder.cubic_bezier_to(c1.into(), c2.into(), p2.into());
    }
    top_builder.end(false);
    fill_builder.line_to([rect.x + rect.w, bottom].into());
    fill_builder.line_to([rect.x, bottom].into());
    fill_builder.close();

    let fill = Mesh::fill(&fill_builder.build(), &FillOptions::default())?;
    let top_edge = Mesh::stroke(
        &top_builder.build(),
        &StrokeOptions::default()
            .with_line_width(edge_width)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round),
    )?;
    Ok(Some(AreaSpectrumMeshes { fill, top_edge }))
}

/// 沿圆角矩形轮廓自顶部中点顺时针采样 `progress` 比例路径点（供封面 `Line` 进度使用）。
fn sample_rounded_rect_clockwise(rect: Rect, radius: f32, progress: f32) -> Vec<[f32; 2]> {
    let p = progress.clamp(0., 1.);
    if p <= 0.001 || rect.w <= 0. || rect.h <= 0. {
        return Vec::new();
    }
    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + rect.w;
    let y1 = rect.y + rect.h;
    let cx = x0 + rect.w * 0.5;
    let r = radius.clamp(0., rect.w.min(rect.h) * 0.5);
    let top_half = (rect.w * 0.5 - r).max(0.);
    let horiz = (rect.w - 2. * r).max(0.);
    let vert = (rect.h - 2. * r).max(0.);
    let arc_len = FRAC_PI_2 * r;
    let perimeter = top_half * 2. + horiz + vert * 2. + arc_len * 4.;
    if perimeter <= 1e-4 {
        return Vec::new();
    }

    let mut remaining = perimeter * p;
    let mut pts = vec![[cx, y0]];
    push_segment_line(&mut pts, &mut remaining, [cx, y0], [x1 - r, y0], top_half);
    push_segment_arc(
        &mut pts,
        &mut remaining,
        [x1 - r, y0 + r],
        r,
        arc_len,
        -FRAC_PI_2,
        0.,
    );
    push_segment_line(&mut pts, &mut remaining, [x1, y0 + r], [x1, y1 - r], vert);
    push_segment_arc(
        &mut pts,
        &mut remaining,
        [x1 - r, y1 - r],
        r,
        arc_len,
        0.,
        FRAC_PI_2,
    );
    push_segment_line(&mut pts, &mut remaining, [x1 - r, y1], [x0 + r, y1], horiz);
    push_segment_arc(
        &mut pts,
        &mut remaining,
        [x0 + r, y1 - r],
        r,
        arc_len,
        FRAC_PI_2,
        PI,
    );
    push_segment_line(&mut pts, &mut remaining, [x0, y1 - r], [x0, y0 + r], vert);
    push_segment_arc(
        &mut pts,
        &mut remaining,
        [x0 + r, y0 + r],
        r,
        arc_len,
        PI,
        PI + FRAC_PI_2,
    );
    push_segment_line(&mut pts, &mut remaining, [x0 + r, y0], [cx, y0], top_half);
    pts
}

fn push_segment_line(
    pts: &mut Vec<[f32; 2]>,
    remaining: &mut f32,
    [ax, ay]: [f32; 2],
    [bx, by]: [f32; 2],
    len: f32,
) {
    if *remaining <= 1e-4 || len <= 1e-4 {
        return;
    }
    if *remaining >= len {
        pts.push([bx, by]);
        *remaining -= len;
    } else {
        let t = *remaining / len;
        pts.push([ax + (bx - ax) * t, ay + (by - ay) * t]);
        *remaining = 0.;
    }
}

fn push_segment_arc(
    pts: &mut Vec<[f32; 2]>,
    remaining: &mut f32,
    [acx, acy]: [f32; 2],
    r: f32,
    arc_len: f32,
    a0: f32,
    a1: f32,
) {
    if *remaining <= 1e-4 || arc_len <= 1e-4 {
        return;
    }
    let frac = (*remaining / arc_len).min(1.);
    let steps = ((frac * ARC_SUBDIVISIONS as f32).ceil() as usize).max(2);
    for s in 1..=steps {
        let a = a0 + (a1 - a0) * frac * (s as f32 / steps as f32);
        pts.push([acx + r * a.cos(), acy + r * a.sin()]);
    }
    *remaining = (*remaining - arc_len).max(0.);
}

fn build_cover_line_meshes(
    rect: Rect,
    radius: f32,
    progress: f32,
    line_width: f32,
    glow_width: f32,
) -> Result<Option<CoverLineMeshes>, String> {
    let inset = line_width * 0.5;
    let inner = Rect::new(
        rect.x + inset,
        rect.y + inset,
        (rect.w - line_width).max(0.),
        (rect.h - line_width).max(0.),
    );
    let inner_r = (radius - inset).max(0.);
    let pts = sample_rounded_rect_clockwise(inner, inner_r, progress);
    if pts.len() < 2 {
        return Ok(None);
    }
    let closed = progress >= 0.999;
    let end = if closed { pts.len() - 1 } else { pts.len() };
    let mut builder = Path::builder();
    builder.begin(pts[0].into());
    for &pt in &pts[1..end] {
        builder.line_to(pt.into());
    }
    if closed {
        builder.close();
    } else {
        builder.end(false);
    }
    let path = builder.build();
    let line = Mesh::stroke(
        &path,
        &StrokeOptions::default()
            .with_line_width(line_width)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round),
    )?;
    let glow = Mesh::stroke(
        &path,
        &StrokeOptions::default()
            .with_line_width(glow_width)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round),
    )?;
    Ok(Some(CoverLineMeshes { line, glow }))
}

/// 构建封面 `Fill` 双层错相位正弦水面与水位线网格；暂停时相位冻结。
fn build_cover_fill_meshes(
    rect: Rect,
    progress: f32,
    playing: bool,
    phase_secs: f32,
    waterline_width: f32,
) -> Result<Option<CoverFillMeshes>, String> {
    let p = progress.clamp(0., 1.);
    if p <= 0.001 || rect.w <= 2. || rect.h <= 2. {
        return Ok(None);
    }
    let base_y = rect.y + rect.h * (1. - p);
    let bottom = rect.y + rect.h + 1.;
    let left = rect.x - 1.;
    let right = rect.x + rect.w + 1.;
    let amp = (rect.h * 0.055).clamp(1.2, 4.5);
    let front_phase = if playing {
        phase_secs * TAU * 0.75 + 0.6
    } else {
        0.6
    };
    let back_phase = front_phase + PI * 0.78;

    let build_wave = |wave_y: &dyn Fn(f32) -> f32| -> Vec<[f32; 2]> {
        (0..=WAVE_SAMPLES)
            .map(|i| {
                let u = i as f32 / WAVE_SAMPLES as f32;
                let x = left + (right - left) * u;
                [x, wave_y(u).clamp(rect.y, rect.y + rect.h)]
            })
            .collect()
    };

    let back_pts =
        build_wave(&|u| base_y - amp * 0.35 + amp * 0.85 * (u * TAU * 1.35 + back_phase).sin());
    let front_pts = build_wave(&|u| base_y + amp * (u * TAU * 1.15 + front_phase).sin());

    let fill_polygon = |pts: &[[f32; 2]]| -> Result<Mesh, String> {
        let mut b = Path::builder();
        b.begin(pts[0].into());
        for &pt in &pts[1..] {
            b.line_to(pt.into());
        }
        b.line_to([right, bottom].into());
        b.line_to([left, bottom].into());
        b.close();
        Mesh::fill(&b.build(), &FillOptions::default())
    };

    let back_wave = fill_polygon(&back_pts)?;
    let front_wave = fill_polygon(&front_pts)?;

    let mut line_b = Path::builder();
    line_b.begin(front_pts[0].into());
    for &pt in &front_pts[1..] {
        line_b.line_to(pt.into());
    }
    line_b.end(false);
    let waterline = Mesh::stroke(
        &line_b.build(),
        &StrokeOptions::default()
            .with_line_width(waterline_width)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round),
    )?;
    Ok(Some(CoverFillMeshes {
        back_wave,
        front_wave,
        waterline,
    }))
}

/// 构建无媒体态双八分音符矢量网格。
fn build_music_note_mesh(rect: Rect) -> Result<Mesh, String> {
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    let s = rect.w.min(rect.h);
    let pt = |nx: f32, ny: f32| -> [f32; 2] { [cx + (nx + 0.025) * s, cy + ny * s] };

    let mut builder = Path::builder();
    // 左右音符头
    for (ox, oy) in [(-0.23_f32, 0.24_f32), (0.18, 0.16)] {
        for i in 0..NOTE_OVAL_STEPS {
            let a = TAU * (i as f32 / NOTE_OVAL_STEPS as f32);
            let p = pt(ox + 0.135 * a.cos(), oy + 0.105 * a.sin());
            if i == 0 {
                builder.begin(p.into());
            } else {
                builder.line_to(p.into());
            }
        }
        builder.close();
    }
    // 左右符干与顶部斜连音梁
    for quad in [
        [
            pt(-0.16, -0.24),
            pt(-0.095, -0.24),
            pt(-0.095, 0.24),
            pt(-0.16, 0.24),
        ],
        [
            pt(0.25, -0.32),
            pt(0.315, -0.32),
            pt(0.315, 0.16),
            pt(0.25, 0.16),
        ],
        [
            pt(-0.16, -0.24),
            pt(0.315, -0.32),
            pt(0.315, -0.21),
            pt(-0.16, -0.13),
        ],
    ] {
        builder.begin(quad[0].into());
        builder.line_to(quad[1].into());
        builder.line_to(quad[2].into());
        builder.line_to(quad[3].into());
        builder.close();
    }

    Mesh::fill(&builder.build(), &FillOptions::default())
}

/// 从封面像素中提取高色度主色作为 `Skin::from_seed` 种子。
pub(super) fn extract_dominant_seed(rgba: &[u8]) -> Rgba8 {
    const BUCKETS: usize = 36;
    let mut bucket_weight = [0.0_f64; BUCKETS];
    let mut bucket_rgb = [[0.0_f64; 3]; BUCKETS];
    let mut fallback_rgb = [0.0_f64; 3];
    let mut fallback_count = 0.0_f64;

    for chunk in rgba.as_chunks::<4>().0.iter().step_by(4) {
        if chunk[3] < 128 {
            continue;
        }
        let rgb = [chunk[0], chunk[1], chunk[2]];
        fallback_rgb[0] += f64::from(rgb[0]);
        fallback_rgb[1] += f64::from(rgb[1]);
        fallback_rgb[2] += f64::from(rgb[2]);
        fallback_count += 1.0;

        let hct = Hct::from_rgb(rgb);
        if hct.chroma < 12.0 || hct.tone < 12.0 || hct.tone > 92.0 {
            continue;
        }
        let idx = ((hct.hue / 10.0).floor() as usize) % BUCKETS;
        let tone_factor = 1.0 - ((hct.tone - 52.0).abs() / 52.0).min(0.8);
        let weight = hct.chroma * (0.35 + 0.65 * tone_factor);
        bucket_weight[idx] += weight;
        bucket_rgb[idx][0] += f64::from(rgb[0]) * weight;
        bucket_rgb[idx][1] += f64::from(rgb[1]) * weight;
        bucket_rgb[idx][2] += f64::from(rgb[2]) * weight;
    }

    if let Some((best, &w)) = bucket_weight
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        && w > 0.0
    {
        let rgb = bucket_rgb[best];
        return [
            (rgb[0] / w).round().clamp(0.0, 255.0) as u8,
            (rgb[1] / w).round().clamp(0.0, 255.0) as u8,
            (rgb[2] / w).round().clamp(0.0, 255.0) as u8,
            255,
        ];
    }

    if fallback_count > 0.0 {
        return [
            (fallback_rgb[0] / fallback_count).round().clamp(0.0, 255.0) as u8,
            (fallback_rgb[1] / fallback_count).round().clamp(0.0, 255.0) as u8,
            (fallback_rgb[2] / fallback_count).round().clamp(0.0, 255.0) as u8,
            255,
        ];
    }

    Skin::builtin(BuiltinSkinId::DarkFrosted).colors.primary
}

fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0., 1.);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// 合成暖色 1:1 专辑封面（落日珊瑚/琥珀唱片海面）。
fn generate_warm_cover([width, height]: [u32; 2]) -> Vec<u8> {
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let v = (y as f32 + 0.5) / height as f32;
        for x in 0..width {
            let u = (x as f32 + 0.5) / width as f32;
            let sky_top = [46., 20., 46.];
            let sky_mid = [192., 74., 62.];
            let sky_low = [248., 158., 78.];
            let mut rgb = if v < 0.52 {
                lerp_rgb(sky_top, sky_mid, v / 0.52)
            } else {
                lerp_rgb(sky_mid, sky_low, (v - 0.52) / 0.48)
            };

            // 中心落日圆盘与微光环
            let dist = (u - 0.52).hypot(v - 0.44);
            let glow = (-dist * dist * 7.5).exp();
            rgb = lerp_rgb(rgb, [255., 212., 128.], glow * 0.55);
            let sun = 1. - smoothstep(0.195, 0.205, dist);
            let sun_col = lerp_rgb([255., 234., 168.], [246., 120., 72.], (v - 0.24) / 0.4);
            rgb = lerp_rgb(rgb, sun_col, sun);

            // 下半部层叠暖棕浪峰
            let wave1 = 0.67 + 0.045 * (u * TAU * 1.4 + 0.4).sin();
            if v > wave1 {
                let m = smoothstep(wave1, wave1 + 0.015, v);
                let shimmer =
                    (0.5 + 0.5 * (u * 26. + v * 12.).sin()) * (-(u - 0.52).abs() * 4.).exp();
                let water = lerp_rgb([92., 28., 44.], [224., 116., 70.], shimmer * 0.65);
                rgb = lerp_rgb(rgb, water, m);
            }
            let wave2 = 0.80 + 0.035 * (u * TAU * 2.1 - 0.9).cos();
            if v > wave2 {
                let m = smoothstep(wave2, wave2 + 0.015, v);
                rgb = lerp_rgb(rgb, [44., 16., 32.], m);
            }

            out.extend_from_slice(&[
                rgb[0].round().clamp(0., 255.) as u8,
                rgb[1].round().clamp(0., 255.) as u8,
                rgb[2].round().clamp(0., 255.) as u8,
                255,
            ]);
        }
    }
    out
}

/// 合成冷色 16:10 封面（冰川极光/青蓝海面，同时验证非 1:1 留白不裁切与冷色 HCT 种子）。
fn generate_cool_cover([width, height]: [u32; 2]) -> Vec<u8> {
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let v = (y as f32 + 0.5) / height as f32;
        for x in 0..width {
            let u = (x as f32 + 0.5) / width as f32;
            let mut rgb = lerp_rgb([10., 24., 54.], [24., 114., 166.], v * 0.9 + u * 0.18);

            // 斜向极光带
            let ribbon = v - (0.38 + 0.11 * (u * TAU * 1.15 - 0.6).sin() - 0.14 * (u - 0.5));
            let band1 = (-ribbon.abs() * 14.0).exp();
            let band2 = (-(ribbon + 0.10).abs() * 22.0).exp();
            rgb = lerp_rgb(rgb, [68., 224., 238.], band1 * 0.82);
            rgb = lerp_rgb(rgb, [118., 178., 255.], band2 * 0.55);

            // 底部冷蓝山影与倒影
            let ridge = 0.68 + 0.07 * (u * TAU * 1.6 + 0.3).cos().abs();
            if v > ridge {
                let m = smoothstep(ridge, ridge + 0.02, v);
                let refl = lerp_rgb([14., 38., 72.], [42., 164., 208.], (1. - v) * 1.6);
                rgb = lerp_rgb(rgb, refl, m);
            }

            out.extend_from_slice(&[
                rgb[0].round().clamp(0., 255.) as u8,
                rgb[1].round().clamp(0., 255.) as u8,
                rgb[2].round().clamp(0., 255.) as u8,
                255,
            ]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_skin::contrast_ratio;

    #[test]
    fn fit_aspect_ratio_preserves_ratio_without_cropping() {
        let slot = Rect::new(10., 10., 40., 40.);
        let wide = fit_aspect_ratio(slot, [240, 150]);
        assert!((wide.w - 40.).abs() < 1e-4);
        assert!((wide.h - 25.).abs() < 1e-4);
        assert!((wide.y - 17.5).abs() < 1e-4);

        let tall = fit_aspect_ratio(slot, [120, 240]);
        assert!((tall.h - 40.).abs() < 1e-4);
        assert!((tall.w - 20.).abs() < 1e-4);
        assert!((tall.x - 20.).abs() < 1e-4);
    }

    #[test]
    fn compact_layout_degrades_to_single_line_when_narrow() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let opts = ReplicaOptions::default();

        let normal = compute_layout(Rect::new(0., 0., 360., 44.), true, &skin, opts, [192, 192]);
        assert!(!normal.single_line_text);
        assert!(normal.artist_rect.is_some());
        assert!(normal.spectrum.is_some());

        let narrow = compute_layout(Rect::new(0., 0., 360., 28.), true, &skin, opts, [192, 192]);
        assert!(narrow.single_line_text);
        assert!(narrow.artist_rect.is_none());
    }

    #[test]
    fn dominant_cover_seeds_generate_distinct_wcag_compliant_skins() {
        let warm_seed = extract_dominant_seed(&generate_warm_cover(WARM_COVER_SIZE));
        let cool_seed = extract_dominant_seed(&generate_cool_cover(COOL_COVER_SIZE));
        let warm_hct = Hct::from_rgba(warm_seed);
        let cool_hct = Hct::from_rgba(cool_seed);
        let hue_diff = (warm_hct.hue - cool_hct.hue).abs();
        let circular_diff = hue_diff.min(360.0 - hue_diff);
        assert!(
            circular_diff > 90.0,
            "warm hue {:.1} and cool hue {:.1} should be clearly separated",
            warm_hct.hue,
            cool_hct.hue
        );

        for seed in [warm_seed, cool_seed] {
            let skin = Skin::from_seed(seed, true);
            assert!(contrast_ratio(skin.colors.foreground, skin.colors.card) >= 4.5);
            assert!(contrast_ratio(skin.colors.muted_foreground, skin.colors.card) >= 4.5);
        }
    }

    #[test]
    fn rounded_rect_progress_starts_at_top_center_and_moves_clockwise() {
        let rect = Rect::new(10., 20., 40., 40.);
        let pts = sample_rounded_rect_clockwise(rect, 6., 0.25);
        assert!(pts.len() >= 3);
        assert!((pts[0][0] - 30.).abs() < 1e-4);
        assert!((pts[0][1] - 20.).abs() < 1e-4);
        // 顺时针前行 1/4 周长应落于右缘中点 (50, 40)
        let last = *pts.last().unwrap();
        assert!((last[0] - 50.).abs() < 0.5, "last x = {}", last[0]);
        assert!((last[1] - 40.).abs() < 0.5, "last y = {}", last[1]);
    }
}
