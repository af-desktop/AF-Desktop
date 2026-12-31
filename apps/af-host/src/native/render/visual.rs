//! 合成媒体的布局命令。预览、任务栏和离屏输出共用这里的场景。
use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use af_render::{
    Color, Effect, EffectSource, FillOptions, FontFamily, Frame, Gradient, Image, Label, Layer,
    Mesh, Paint, Path, Rect, Renderer, Shape, TextAlign, TextSpec,
};
use af_skin::{FOLLOW_SYSTEM_ID, Skin, SurfaceMaterial, SystemEnv};

use super::super::visual::{Panel, Scene, Variant};
use super::replica;

const DEMO_PROGRESS: f32 = 0.38;
const SPECTRUM_BANDS: usize = 7;
const COMPACT_SPECTRUM_BANDS: usize = 5;
pub(super) const WEIGHT_REGULAR: u16 = 400;
pub(super) const WEIGHT_SEMIBOLD: u16 = 600;
pub(super) const WEIGHT_BOLD: u16 = 700;
const PAUSE_BAR_HEIGHT_RATIO: f32 = 0.42;
const PAUSE_BAR_WIDTH_RATIO: f32 = 0.14;

pub(in crate::native) struct Artwork {
    record: Image,
    wallpaper: Option<Image>,
    play: Mesh,
    prev: Mesh,
    next: Mesh,
    replica: replica::ReplicaAssets,
}

pub(super) struct PanelCtx<'a> {
    pub(super) scene: &'a Scene,
    pub(super) skin: &'a Skin,
    pub(super) body: Rect,
    pub(super) panel: Panel,
    pub(super) phase: Duration,
    pub(super) ink: Color,
    pub(super) quiet_ink: Color,
    pub(super) accent: Color,
    pub(super) accent_ink: Color,
    pub(super) primary: Color,
    pub(super) primary_ink: Color,
}

impl PanelCtx<'_> {
    pub(super) fn local(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(self.body.x + x, self.body.y + y, w, h)
    }
}

impl Artwork {
    pub fn new(
        (renderer, device, queue): (&Renderer, &wgpu::Device, &wgpu::Queue),
        with_wallpaper: bool,
    ) -> Result<Self, String> {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Synthetic media artwork"),
            source: wgpu::ShaderSource::Wgsl(include_str!("visual.wgsl").into()),
        });
        let asset = |entry: &str, [width, height]: [u32; 2]| {
            let format = wgpu::TextureFormat::Rgba8Unorm;
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
            let image = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(entry),
                format,
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = image.create_view(&Default::default());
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
                pass.draw(0..3, 0..1);
            }
            queue.submit([encoder.finish()]);
            renderer.texture_image(device, &image)
        };
        let mut path = Path::builder();
        path.begin([-3., -5.].into());
        path.line_to([5., 0.].into());
        path.line_to([-3., 5.].into());
        path.close();
        let mut prev_path = Path::builder();
        prev_path.begin([-4.5, -4.].into());
        prev_path.line_to([-3., -4.].into());
        prev_path.line_to([-3., 4.].into());
        prev_path.line_to([-4.5, 4.].into());
        prev_path.close();
        prev_path.begin([-2.5, 0.].into());
        prev_path.line_to([4.5, -4.].into());
        prev_path.line_to([4.5, 4.].into());
        prev_path.close();
        let mut next_path = Path::builder();
        next_path.begin([-4.5, -4.].into());
        next_path.line_to([2.5, 0.].into());
        next_path.line_to([-4.5, 4.].into());
        next_path.close();
        next_path.begin([3., -4.].into());
        next_path.line_to([4.5, -4.].into());
        next_path.line_to([4.5, 4.].into());
        next_path.line_to([3., 4.].into());
        next_path.close();
        let replica = replica::ReplicaAssets::new((renderer, device, queue))?;
        Ok(Self {
            record: asset("record", [192, 192])?,
            wallpaper: with_wallpaper
                .then(|| asset("wallpaper", [1000, 600]))
                .transpose()?,
            play: Mesh::fill(&path.build(), &FillOptions::default())?,
            prev: Mesh::fill(&prev_path.build(), &FillOptions::default())?,
            next: Mesh::fill(&next_path.build(), &FillOptions::default())?,
            replica,
        })
    }

    pub fn warm_cover_seed(&self) -> [u8; 4] {
        self.replica.warm.dominant_seed
    }

    pub fn cool_cover_seed(&self) -> [u8; 4] {
        self.replica.cool.dominant_seed
    }

    pub(super) fn replica_cover(&self, use_cool: bool) -> &replica::CoverAsset {
        self.replica.cover_for(use_cool)
    }

    pub(super) fn prev_mesh(&self) -> &Mesh {
        &self.prev
    }

    pub(super) fn next_mesh(&self) -> &Mesh {
        &self.next
    }

    pub fn prepare_replica_meshes(
        &self,
        scene: &Scene,
        skin: &Skin,
    ) -> Result<replica::ReplicaMeshes, String> {
        let cover = self.replica.cover_for(scene.replica.use_cool_cover);
        replica::prepare_meshes(scene, skin, cover.size)
    }

    pub fn frame(&self, scene: &Scene) -> Frame<'_> {
        self.frame_with_skin(scene, FOLLOW_SYSTEM_ID, false)
    }

    pub fn frame_with_skin(&self, scene: &Scene, theme_id: &str, system_light: bool) -> Frame<'_> {
        let resolved = Skin::resolve(
            theme_id,
            SystemEnv {
                system_light,
                transparency_enabled: scene.transparency,
                system_high_contrast: scene
                    .contrast
                    .map(|([r, g, b], [sr, sg, sb])| ([r, g, b, 255], [sr, sg, sb, 255])),
                system_accent: None,
            },
        );
        self.render_frame(scene, &resolved.skin, None)
    }

    pub fn frame_for_skin<'a>(
        &'a self,
        scene: &Scene,
        skin: &Skin,
        meshes: &'a replica::ReplicaMeshes,
    ) -> Frame<'a> {
        self.render_frame(scene, skin, Some(meshes))
    }

    fn render_frame<'a>(
        &'a self,
        scene: &Scene,
        skin: &Skin,
        replica_meshes: Option<&'a replica::ReplicaMeshes>,
    ) -> Frame<'a> {
        let scale = scene.scale;
        let dip = |px: i32| px as f32 / scale;
        let width = scene.size.0 as f32 / scale;
        let height = scene.size.1 as f32 / scale;
        let phase = Duration::from_secs_f32(scene.phase);
        let mut frame = Frame::new((scale * 96.).round() as u32, phase);
        let colors = &skin.colors;
        let typography = &skin.typography;
        let ink = colors.foreground;
        let quiet_ink = if scene.contrast.is_some() {
            colors.foreground
        } else {
            colors.muted_foreground
        };
        let (accent, accent_ink) = if scene.contrast.is_some() {
            (colors.foreground, colors.background)
        } else {
            (colors.accent, colors.accent_foreground)
        };
        let (primary, primary_ink) = if scene.contrast.is_some() {
            (colors.foreground, colors.background)
        } else {
            (colors.primary, colors.primary_foreground)
        };
        let full = Rect::new(0., 0., width, height);
        let wallpaper = self
            .wallpaper
            .as_ref()
            .filter(|_| scene.backdrop && !skin.high_contrast);
        if scene.backdrop {
            frame.quad(
                full,
                0.,
                wallpaper.map_or(Paint::Solid(colors.background), Paint::Image),
            );
            let shelf_y = height * 0.876;
            if wallpaper.is_some() && !skin.is_dark {
                let [r, g, b, _] = colors.background;
                frame.quad(full, 0., Paint::Solid([r, g, b, colors.card[3]]));
                frame.quad(
                    Rect::new(0., shelf_y, width, height - shelf_y),
                    0.,
                    Paint::Solid(colors.surface),
                );
                frame.quad(
                    Rect::new(0., shelf_y, width, skin.radius.border_width_dip),
                    0.,
                    Paint::Solid(colors.border),
                );
            } else if skin.high_contrast {
                frame.quad(
                    Rect::new(0., shelf_y, width, skin.radius.border_width_dip),
                    0.,
                    Paint::Solid(colors.border),
                );
            }
            label(
                &mut frame,
                scene.labels.card,
                Rect::new(32., 30., width - 64., 37.),
                typography.ui_base_px * 1.75,
                ink,
                true,
            );
            label(
                &mut frame,
                scene.labels.help,
                Rect::new(32., 74., width - 64., 22.),
                typography.card_body_dip,
                quiet_ink,
                false,
            );
            label(
                &mut frame,
                scene.labels.taskbar,
                Rect::new(32., height - 86., width - 64., 24.),
                typography.ui_base_px,
                ink,
                true,
            );
        }
        for (index, panel) in scene.panels.iter().copied().enumerate() {
            let Some(panel) = panel else { continue };
            let b = panel.body;
            let body = Rect::new(dip(b.x), dip(b.y), dip(b.w), dip(b.h));
            let local = |x, y, w, h| Rect::new(body.x + x, body.y + y, w, h);
            let radius = if panel.compact {
                if scene.backdrop || scene.variant == Variant::Replica {
                    skin.radius.taskbar_dip
                } else {
                    skin.radius.taskbar_dip.max(dip(b.radius()))
                }
            } else {
                skin.radius.card_dip
            };
            let focus = scene.focus == Some(index);
            let ctx = PanelCtx {
                scene,
                skin,
                body,
                panel,
                phase,
                ink,
                quiet_ink,
                accent,
                accent_ink,
                primary,
                primary_ink,
            };
            if scene.variant == Variant::Replica {
                replica::draw_panel(
                    self,
                    &mut frame,
                    &ctx,
                    replica::PanelStyle {
                        radius,
                        focus,
                        hovered: scene.hover == Some(index),
                        has_wallpaper: wallpaper.is_some(),
                    },
                    replica_meshes.and_then(|m| m.panels[index].as_ref()),
                );
                continue;
            }
            if scene.backdrop && skin.bloom.enabled {
                let pad = if panel.compact {
                    skin.spacing.lg_dip + skin.spacing.xxs_dip
                } else {
                    skin.spacing.xl_dip + skin.spacing.lg_dip
                };
                let spread = local(-pad, -pad, body.w + 2. * pad, body.h + 2. * pad);
                let strength = if scene.hover == Some(index) {
                    skin.bloom.hover_glow_alpha
                } else {
                    skin.bloom.idle_glow_alpha
                };
                if strength > 0 {
                    let [r, g, b, _] = skin.bloom.glow;
                    glow(&mut frame, spread, [r, g, b, strength]);
                }
            }
            let surface = if panel.compact {
                &skin.surface_taskbar
            } else {
                &skin.surface_card
            };
            match *surface {
                SurfaceMaterial::NativeGlass { blur_dip, tint, .. }
                    if wallpaper.is_some() && scene.glass =>
                {
                    frame.effect(
                        Layer::new(body),
                        Frame::new(frame.dpi, phase),
                        None,
                        Effect::Glass {
                            tint,
                            radius_dip: blur_dip,
                            corner_dip: radius,
                        },
                    );
                }
                SurfaceMaterial::Solid { color } => {
                    frame.quad(body, radius, Paint::Solid(color));
                }
                SurfaceMaterial::NativeGlass { .. }
                | SurfaceMaterial::ImageBackdrop { .. }
                | SurfaceMaterial::AudioShader { .. } => {
                    let material = if !skin.high_contrast && scene.transparency {
                        Paint::Linear {
                            from: [0., 0.],
                            to: [0., 1.],
                            stops: Gradient {
                                colors: colors.card_gradient,
                                middle: colors.card_gradient_middle,
                            },
                        }
                    } else {
                        Paint::Solid(colors.card)
                    };
                    frame.quad(body, radius, material);
                }
            }
            if scene.variant == Variant::CardImmersive && !skin.high_contrast {
                let sheen_top = with_alpha(primary, skin.bloom.idle_glow_alpha / 2);
                let sheen_mid = with_alpha(colors.border, colors.border[3] / 2);
                frame.quad(
                    body,
                    radius,
                    Paint::Linear {
                        from: [0., 0.],
                        to: [1., 1.],
                        stops: Gradient {
                            colors: [sheen_top, sheen_mid, transparent(colors.card)],
                            middle: colors.card_gradient_middle,
                        },
                    },
                );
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
            if scene.variant == Variant::CardImmersive && !skin.high_contrast && !focus {
                let mut rim_fill = Frame::new(frame.dpi, phase);
                rim_fill.quad(
                    body,
                    radius,
                    Paint::Linear {
                        from: [0., 0.],
                        to: [1., 1.],
                        stops: Gradient {
                            colors: [
                                with_alpha(colors.foreground, colors.selection[3]),
                                with_alpha(primary, skin.bloom.hover_glow_alpha),
                                colors.border,
                            ],
                            middle: colors.card_gradient_middle,
                        },
                    },
                );
                let mut rim_mask = Frame::new(frame.dpi, phase);
                rim_mask.quad(
                    body,
                    radius,
                    Paint::Outline {
                        color: colors.foreground,
                        width_dip: border,
                    },
                );
                frame.layer(Layer::new(body), rim_fill, Some(rim_mask));
            } else {
                frame.quad(
                    body,
                    radius,
                    Paint::Outline {
                        color: rim,
                        width_dip: border,
                    },
                );
            }
            match scene.variant {
                Variant::Default => self.draw_panel_default(&mut frame, &ctx),
                Variant::CompactMinimal => self.draw_panel_compact_minimal(&mut frame, &ctx),
                Variant::CardImmersive => self.draw_panel_card_immersive(&mut frame, &ctx),
                Variant::ProgressRing => self.draw_panel_progress_ring(&mut frame, &ctx),
                Variant::Replica => unreachable!("handled by replica::draw_panel"),
            }
        }
        frame
    }

    fn draw_panel_default<'a>(&'a self, frame: &mut Frame<'a>, ctx: &PanelCtx<'_>) {
        let skin = ctx.skin;
        let colors = &skin.colors;
        let typography = &skin.typography;
        let scale = ctx.scene.scale;
        let dip = |px: i32| px as f32 / scale;
        let play_px = ctx.panel.play(scale);
        let play = Rect::new(
            dip(play_px.x),
            dip(play_px.y),
            dip(play_px.w),
            dip(play_px.h),
        );
        let (cover, spectrum) = if ctx.panel.compact {
            let cover = ctx.body.h - 6.;
            let left = cover + 11.;
            let tw = play.x - ctx.body.x - left - 6.;
            let middle = (ctx.body.h - 29.) / 2.;
            label(
                frame,
                ctx.scene.labels.title,
                ctx.local(left, middle, tw, 16.),
                typography.taskbar_primary_dip,
                ctx.ink,
                true,
            );
            label(
                frame,
                ctx.scene.labels.artist,
                ctx.local(left, middle + 15., tw, 14.),
                typography.taskbar_secondary_dip,
                ctx.quiet_ink,
                false,
            );
            (
                ctx.local(3., 3., cover, cover),
                ctx.local(ctx.body.w - 42., (ctx.body.h - 18.) / 2., 31., 18.),
            )
        } else {
            label(
                frame,
                ctx.scene.labels.title,
                ctx.local(156., 22., 197., 31.),
                (typography.card_title_dip * 1.6).max(typography.card_title_dip),
                ctx.ink,
                true,
            );
            label(
                frame,
                ctx.scene.labels.artist,
                ctx.local(156., 53., 144., 22.),
                typography.card_body_dip,
                ctx.quiet_ink,
                false,
            );
            let progress_radius = (skin.radius.sm_dip * 0.5).min(2.);
            frame.quad(
                ctx.local(156., 126., 198., 4.),
                progress_radius,
                colors.progress_track,
            );
            frame.quad(ctx.local(156., 126., 75., 4.), progress_radius, ctx.accent);
            (
                ctx.local(18., 20., 120., 120.),
                ctx.local(246., 88., 56., 23.),
            )
        };
        let cover_radius = if ctx.panel.compact {
            skin.radius.sm_dip.min(cover.h * 0.25)
        } else {
            skin.radius.lg_dip.min(cover.h * 0.25)
        };
        frame.quad(cover, cover_radius, Paint::Image(&self.record));
        draw_spectrum(frame, ctx, spectrum, SPECTRUM_BANDS, ctx.accent);
        frame.ellipse(
            Rect::new(play.x + 2., play.y + 2., play.w - 4., play.h - 4.),
            ctx.accent,
        );
        let center = [play.x + play.w * 0.5, play.y + play.h * 0.5];
        if ctx.scene.playing {
            for offset in [-3.5, 1.] {
                frame.quad(
                    Rect::new(center[0] + offset, center[1] - 5., 2.5, 10.),
                    1.,
                    ctx.accent_ink,
                );
            }
        } else {
            frame.mesh(&self.play, center, ctx.accent_ink);
        }
    }

    /// 变体 A「紧凑简约」：大圆角封面、拉开两行字号层级、描边圆暂停、精简右置频谱、底边细进度线。
    fn draw_panel_compact_minimal<'a>(&'a self, frame: &mut Frame<'a>, ctx: &PanelCtx<'_>) {
        let skin = ctx.skin;
        let colors = &skin.colors;
        let spacing = &skin.spacing;
        let radius = &skin.radius;
        let typography = &skin.typography;
        let progress_h = spacing.xxs_dip;
        let progress_r = progress_h * 0.5;
        let progress_inset = if ctx.panel.compact {
            radius.taskbar_dip
        } else {
            radius.card_dip
        };
        let progress_w = (ctx.body.w - progress_inset * 2.).max(0.);
        let progress_y = ctx.body.h - progress_h;
        frame.quad(
            ctx.local(progress_inset, progress_y, progress_w, progress_h),
            progress_r,
            colors.progress_track,
        );
        frame.quad(
            ctx.local(
                progress_inset,
                progress_y,
                progress_w * DEMO_PROGRESS,
                progress_h,
            ),
            progress_r,
            ctx.primary,
        );
        let content_h = (ctx.body.h - progress_h).max(0.);
        if ctx.panel.compact {
            let pad = spacing.xs_dip;
            let gap = spacing.sm_dip;
            let cover_s = (content_h - pad * 2.).max(0.);
            let cover = ctx.local(pad, (content_h - cover_s) * 0.5, cover_s, cover_s);
            let cover_r = radius.md_dip.min(cover_s * 0.5);
            frame.quad(cover, cover_r, Paint::Image(&self.record));

            let spec_w = spacing.lg_dip + spacing.xs_dip;
            let spec_h = spacing.md_dip;
            let spec_x = ctx.body.w - gap - spec_w;
            let spectrum = ctx.local(spec_x, (content_h - spec_h) * 0.5, spec_w, spec_h);
            draw_spectrum(frame, ctx, spectrum, COMPACT_SPECTRUM_BANDS, ctx.accent);

            let btn_s = spacing.xl_dip.min(content_h - spacing.xxs_dip * 2.);
            let btn_x = spec_x - gap - btn_s;
            let btn = ctx.local(btn_x, (content_h - btn_s) * 0.5, btn_s, btn_s);
            self.draw_outlined_play_button(frame, ctx, btn);

            let text_x = cover.x - ctx.body.x + cover.w + gap;
            let text_w = (btn_x - text_x - gap).max(0.);
            let title_size = typography.card_title_dip;
            let artist_size = typography.taskbar_secondary_dip;
            let title_h = title_size + spacing.xxs_dip;
            let artist_h = artist_size + spacing.xxs_dip;
            let top = (content_h - (title_h + artist_h)) * 0.5;
            text_line(
                frame,
                ctx.scene.labels.title,
                ctx.local(text_x, top, text_w, title_h),
                title_size,
                ctx.ink,
                WEIGHT_BOLD,
            );
            text_line(
                frame,
                ctx.scene.labels.artist,
                ctx.local(text_x, top + title_h, text_w, artist_h),
                artist_size,
                ctx.quiet_ink,
                WEIGHT_REGULAR,
            );
        } else {
            let pad = spacing.lg_dip;
            let gap = spacing.lg_dip;
            let cover_s = (content_h - pad * 2.).max(0.);
            let cover = ctx.local(pad, pad, cover_s, cover_s);
            let cover_r = (radius.card_dip + radius.md_dip).min(cover_s * 0.5);
            frame.quad(cover, cover_r, Paint::Image(&self.record));

            let col_x = pad + cover_s + gap;
            let col_w = (ctx.body.w - pad - col_x).max(0.);
            let title_size = typography.ui_base_px + spacing.sm_dip;
            let title_h = title_size + spacing.sm_dip;
            let title_y = pad + spacing.xs_dip;
            text_line(
                frame,
                ctx.scene.labels.title,
                ctx.local(col_x, title_y, col_w, title_h),
                title_size,
                ctx.ink,
                WEIGHT_BOLD,
            );
            let artist_size = typography.caption_dip;
            let artist_h = artist_size + spacing.xs_dip;
            let artist_y = title_y + title_h + spacing.xxs_dip;
            text_line(
                frame,
                ctx.scene.labels.artist,
                ctx.local(col_x, artist_y, col_w, artist_h),
                artist_size,
                ctx.quiet_ink,
                WEIGHT_REGULAR,
            );

            let btn_s = spacing.xl_dip + spacing.md_dip;
            let btn_y = pad + cover_s - btn_s;
            let btn = ctx.local(col_x, btn_y, btn_s, btn_s);
            self.draw_outlined_play_button(frame, ctx, btn);

            let spec_w = spacing.xl_dip + spacing.md_dip;
            let spec_h = spacing.lg_dip;
            let spec_x = ctx.body.w - pad - spec_w;
            let spec_y = btn_y + (btn_s - spec_h) * 0.5;
            let spectrum = ctx.local(spec_x, spec_y, spec_w, spec_h);
            draw_spectrum(frame, ctx, spectrum, COMPACT_SPECTRUM_BANDS, ctx.accent);
        }
    }

    /// 变体 B「卡片沉浸」：封面主色柔光描边、胶囊进度条、居右均匀按钮组、渐变高光边。
    fn draw_panel_card_immersive<'a>(&'a self, frame: &mut Frame<'a>, ctx: &PanelCtx<'_>) {
        let skin = ctx.skin;
        let colors = &skin.colors;
        let spacing = &skin.spacing;
        let radius = &skin.radius;
        let typography = &skin.typography;
        if ctx.panel.compact {
            let pad = spacing.xs_dip;
            let gap = spacing.sm_dip;
            let btn_gap = spacing.xs_dip;
            let cover_s = (ctx.body.h - pad * 2.).max(0.);
            let cover = ctx.local(pad, pad, cover_s, cover_s);
            let cover_r = radius.md_dip.min(cover_s * 0.5);
            self.draw_glow_cover(
                frame,
                ctx,
                cover,
                cover_r,
                spacing.xs_dip,
                radius.border_width_dip,
            );

            let btn_s = spacing.xl_dip.min(ctx.body.h - pad * 2.);
            let group_w = btn_s * 3. + btn_gap * 2.;
            let group_x = ctx.body.w - gap - group_w;
            let btn_y = (ctx.body.h - btn_s) * 0.5;
            self.draw_secondary_icon_button(
                frame,
                ctx,
                ctx.local(group_x, btn_y, btn_s, btn_s),
                &self.prev,
            );
            let play_btn = ctx.local(group_x + btn_s + btn_gap, btn_y, btn_s, btn_s);
            frame.ellipse(play_btn, ctx.primary);
            self.draw_play_pause_glyph(frame, ctx, play_btn, ctx.primary_ink);
            self.draw_secondary_icon_button(
                frame,
                ctx,
                ctx.local(group_x + (btn_s + btn_gap) * 2., btn_y, btn_s, btn_s),
                &self.next,
            );

            let col_x = pad + cover_s + gap;
            let col_w = (group_x - col_x - gap).max(0.);
            let title_size = typography.taskbar_primary_dip;
            let title_h = title_size + spacing.xxs_dip;
            let title_y = spacing.xxs_dip;
            text_line(
                frame,
                ctx.scene.labels.title,
                ctx.local(col_x, title_y, col_w, title_h),
                title_size,
                ctx.ink,
                WEIGHT_SEMIBOLD,
            );
            let artist_size = typography.taskbar_secondary_dip;
            let artist_h = artist_size + spacing.xxs_dip;
            let artist_y = title_y + title_h - spacing.xxs_dip * 0.5;
            text_line(
                frame,
                ctx.scene.labels.artist,
                ctx.local(col_x, artist_y, col_w, artist_h),
                artist_size,
                ctx.quiet_ink,
                WEIGHT_REGULAR,
            );

            let prog_h = spacing.xs_dip;
            let prog_r = prog_h * 0.5;
            let prog_y = ctx.body.h - prog_h - spacing.xxs_dip;
            frame.quad(
                ctx.local(col_x, prog_y, col_w, prog_h),
                prog_r,
                colors.progress_track,
            );
            frame.quad(
                ctx.local(col_x, prog_y, col_w * DEMO_PROGRESS, prog_h),
                prog_r,
                ctx.primary,
            );
        } else {
            let pad = spacing.lg_dip;
            let gap = spacing.lg_dip;
            let cover_s = (ctx.body.h - pad * 2. - spacing.sm_dip).max(0.);
            let cover_x = pad + spacing.xs_dip;
            let cover_y = (ctx.body.h - cover_s) * 0.5;
            let cover = ctx.local(cover_x, cover_y, cover_s, cover_s);
            let cover_r = radius.lg_dip.min(cover_s * 0.5);
            self.draw_glow_cover(
                frame,
                ctx,
                cover,
                cover_r,
                spacing.sm_dip,
                radius.focus_border_width_dip,
            );

            let col_x = cover_x + cover_s + gap;
            let col_w = (ctx.body.w - pad - col_x).max(0.);
            let title_size = typography.ui_base_px + spacing.xs_dip;
            let title_h = title_size + spacing.sm_dip;
            let title_y = cover_y + spacing.xxs_dip;
            text_line(
                frame,
                ctx.scene.labels.title,
                ctx.local(col_x, title_y, col_w, title_h),
                title_size,
                ctx.ink,
                WEIGHT_BOLD,
            );
            let artist_size = typography.card_body_dip;
            let artist_h = artist_size + spacing.xs_dip;
            let artist_y = title_y + title_h + spacing.xxs_dip;
            text_line(
                frame,
                ctx.scene.labels.artist,
                ctx.local(col_x, artist_y, col_w, artist_h),
                artist_size,
                ctx.quiet_ink,
                WEIGHT_REGULAR,
            );

            let prog_h = spacing.sm_dip;
            let prog_r = prog_h * 0.5;
            let prog_y = artist_y + artist_h + spacing.md_dip;
            frame.quad(
                ctx.local(col_x, prog_y, col_w, prog_h),
                prog_r,
                colors.progress_track,
            );
            frame.quad(
                ctx.local(col_x, prog_y, col_w * DEMO_PROGRESS, prog_h),
                prog_r,
                ctx.primary,
            );

            let sec_s = spacing.xl_dip + spacing.sm_dip;
            let play_s = spacing.xl_dip + spacing.lg_dip;
            let btn_gap = spacing.sm_dip;
            let group_w = sec_s * 2. + play_s + btn_gap * 2.;
            let group_x = ctx.body.w - pad - group_w;
            let center_y = cover_y + cover_s - play_s * 0.5;
            self.draw_secondary_icon_button(
                frame,
                ctx,
                ctx.local(group_x, center_y - sec_s * 0.5, sec_s, sec_s),
                &self.prev,
            );
            let play_btn = ctx.local(
                group_x + sec_s + btn_gap,
                center_y - play_s * 0.5,
                play_s,
                play_s,
            );
            frame.ellipse(play_btn, ctx.primary);
            self.draw_play_pause_glyph(frame, ctx, play_btn, ctx.primary_ink);
            self.draw_secondary_icon_button(
                frame,
                ctx,
                ctx.local(
                    group_x + sec_s + play_s + btn_gap * 2.,
                    center_y - sec_s * 0.5,
                    sec_s,
                    sec_s,
                ),
                &self.next,
            );
        }
    }

    /// 变体 C「环形进度」：暂停外圈环形进度（Ring/Arc），移除频谱，单行省略文本。
    fn draw_panel_progress_ring<'a>(&'a self, frame: &mut Frame<'a>, ctx: &PanelCtx<'_>) {
        let skin = ctx.skin;
        let spacing = &skin.spacing;
        let radius = &skin.radius;
        let typography = &skin.typography;
        if ctx.panel.compact {
            let pad = spacing.xs_dip;
            let gap = spacing.sm_dip;
            let cover_s = (ctx.body.h - pad * 2.).max(0.);
            let cover = ctx.local(pad, pad, cover_s, cover_s);
            let cover_r = radius.md_dip.min(cover_s * 0.25);
            frame.quad(cover, cover_r, Paint::Image(&self.record));

            let ring_s = (ctx.body.h - pad * 2.).max(0.);
            let ring_w = spacing.xxs_dip + radius.border_width_dip;
            let ring_x = ctx.body.w - gap - ring_s;
            let ring_rect = ctx.local(ring_x, pad, ring_s, ring_s);
            self.draw_progress_ring(frame, ctx, ring_rect, ring_w, spacing.xxs_dip);

            let text_x = pad + cover_s + gap;
            let text_w = (ring_x - text_x - gap).max(0.);
            let text_size = typography.card_body_dip;
            let text_h = (text_size + spacing.xs_dip).min(ctx.body.h);
            let text_y = (ctx.body.h - text_h) * 0.5;
            text_line(
                frame,
                ctx.scene.labels.single_line,
                ctx.local(text_x, text_y, text_w, text_h),
                text_size,
                ctx.ink,
                WEIGHT_SEMIBOLD,
            );
        } else {
            let pad = spacing.lg_dip;
            let gap = spacing.md_dip;
            let cover_s = (ctx.body.h - pad * 2. - spacing.sm_dip).max(0.);
            let cover_y = (ctx.body.h - cover_s) * 0.5;
            let cover = ctx.local(pad, cover_y, cover_s, cover_s);
            let cover_r = radius.lg_dip.min(cover_s * 0.5);
            frame.quad(cover, cover_r, Paint::Image(&self.record));

            let ring_s = spacing.xl_dip * 2. + spacing.xs_dip;
            let ring_w = spacing.xs_dip;
            let ring_x = ctx.body.w - pad - ring_s;
            let ring_rect = ctx.local(ring_x, (ctx.body.h - ring_s) * 0.5, ring_s, ring_s);
            self.draw_progress_ring(frame, ctx, ring_rect, ring_w, spacing.xs_dip);

            let text_x = pad + cover_s + gap;
            let text_w = (ring_x - text_x - gap).max(0.);
            let text_size = typography.card_title_dip;
            let text_h = text_size + spacing.sm_dip;
            let text_y = (ctx.body.h - text_h) * 0.5;
            text_line(
                frame,
                ctx.scene.labels.single_line,
                ctx.local(text_x, text_y, text_w, text_h),
                text_size,
                ctx.ink,
                WEIGHT_SEMIBOLD,
            );
        }
    }

    fn draw_outlined_play_button<'a>(
        &'a self,
        frame: &mut Frame<'a>,
        ctx: &PanelCtx<'_>,
        rect: Rect,
    ) {
        frame.shape(
            rect,
            Shape::Ring {
                width_dip: ctx.skin.radius.border_width_dip,
            },
            ctx.quiet_ink,
        );
        self.draw_play_pause_glyph(frame, ctx, rect, ctx.ink);
    }

    fn draw_secondary_icon_button<'a>(
        &'a self,
        frame: &mut Frame<'a>,
        ctx: &PanelCtx<'_>,
        rect: Rect,
        icon: &'a Mesh,
    ) {
        let colors = &ctx.skin.colors;
        frame.ellipse(rect, colors.secondary);
        frame.shape(
            rect,
            Shape::Ring {
                width_dip: ctx.skin.radius.border_width_dip,
            },
            colors.border,
        );
        let center = [rect.x + rect.w * 0.5, rect.y + rect.h * 0.5];
        frame.mesh(icon, center, colors.secondary_foreground);
    }

    fn draw_glow_cover<'a>(
        &'a self,
        frame: &mut Frame<'a>,
        ctx: &PanelCtx<'_>,
        cover: Rect,
        cover_radius: f32,
        blur_dip: f32,
        stroke_dip: f32,
    ) {
        let skin = ctx.skin;
        let colors = &skin.colors;
        if !skin.high_contrast && blur_dip > 0. {
            let expand = skin.radius.border_width_dip;
            let halo = Rect::new(
                cover.x - expand,
                cover.y - expand,
                cover.w + expand * 2.,
                cover.h + expand * 2.,
            );
            let pad = blur_dip * 2.;
            let bounds = Rect::new(
                cover.x - pad,
                cover.y - pad,
                cover.w + pad * 2.,
                cover.h + pad * 2.,
            );
            let alpha = skin.bloom.hover_glow_alpha.max(colors.selection[3]);
            let mut glow_frame = Frame::new(frame.dpi, ctx.phase);
            glow_frame.quad(halo, cover_radius + expand, with_alpha(ctx.primary, alpha));
            frame.clip(Some(ctx.body));
            frame.effect(
                Layer::new(bounds),
                glow_frame,
                None,
                Effect::Blur {
                    source: EffectSource::Layer,
                    radius_dip: blur_dip,
                },
            );
            frame.clip(None);
        }
        frame.quad(cover, cover_radius, Paint::Image(&self.record));
        let stroke_color = if skin.high_contrast {
            ctx.primary
        } else {
            with_alpha(ctx.primary, colors.ring[3])
        };
        frame.quad(
            cover,
            cover_radius,
            Paint::Outline {
                color: stroke_color,
                width_dip: stroke_dip,
            },
        );
    }

    fn draw_progress_ring<'a>(
        &'a self,
        frame: &mut Frame<'a>,
        ctx: &PanelCtx<'_>,
        ring_rect: Rect,
        ring_width: f32,
        gap_dip: f32,
    ) {
        let colors = &ctx.skin.colors;
        frame.shape(
            ring_rect,
            Shape::Ring {
                width_dip: ring_width,
            },
            colors.progress_track,
        );
        frame.shape(
            ring_rect,
            Shape::Arc {
                width_dip: ring_width,
                start: -FRAC_PI_2,
                sweep: TAU * DEMO_PROGRESS,
                round: true,
            },
            ctx.primary,
        );
        let inset = ring_width + gap_dip;
        let inner = Rect::new(
            ring_rect.x + inset,
            ring_rect.y + inset,
            (ring_rect.w - inset * 2.).max(0.),
            (ring_rect.h - inset * 2.).max(0.),
        );
        frame.ellipse(inner, colors.secondary);
        frame.shape(
            inner,
            Shape::Ring {
                width_dip: ctx.skin.radius.border_width_dip,
            },
            colors.border,
        );
        self.draw_play_pause_glyph(frame, ctx, inner, colors.secondary_foreground);
    }

    pub(super) fn draw_play_pause_glyph<'a>(
        &'a self,
        frame: &mut Frame<'a>,
        ctx: &PanelCtx<'_>,
        rect: Rect,
        color: Color,
    ) {
        let spacing = &ctx.skin.spacing;
        let radius = &ctx.skin.radius;
        let center = [rect.x + rect.w * 0.5, rect.y + rect.h * 0.5];
        if ctx.scene.playing {
            let bar_h = (rect.h * PAUSE_BAR_HEIGHT_RATIO).clamp(spacing.sm_dip, spacing.md_dip);
            let bar_w = (spacing.xxs_dip + radius.border_width_dip * 0.5)
                .min(rect.w * PAUSE_BAR_WIDTH_RATIO)
                .max(spacing.xxs_dip);
            let gap = spacing.xxs_dip;
            let bar_r = radius.border_width_dip;
            let top = center[1] - bar_h * 0.5;
            frame.quad(
                Rect::new(center[0] - gap * 0.5 - bar_w, top, bar_w, bar_h),
                bar_r,
                color,
            );
            frame.quad(
                Rect::new(center[0] + gap * 0.5, top, bar_w, bar_h),
                bar_r,
                color,
            );
        } else {
            frame.mesh(&self.play, center, color);
        }
    }
}

fn draw_spectrum(
    frame: &mut Frame<'_>,
    ctx: &PanelCtx<'_>,
    spectrum: Rect,
    band_count: usize,
    color: Color,
) {
    let skin = ctx.skin;
    let mut bars = Frame::new(frame.dpi, ctx.phase);
    let bloom = skin.bloom.enabled
        && ctx.scene.playing
        && skin.bloom.intensity > 0.
        && skin.bloom.radius_dip > 0.;
    let phase = frame.time.as_secs_f32();
    let bands = if bloom { &mut bars } else { &mut *frame };
    let band_width = spectrum.w / band_count as f32;
    for band in 0..band_count {
        let b = band as f32;
        let idle = 0.45 + 0.30 * (b * 1.37 + 0.36).sin() + 0.17 * (b * 2.21).cos();
        let pulse = (1. - phase) * (0.6 * b + 16. * phase).sin() * 0.22;
        let ratio = if ctx.scene.playing {
            (idle + pulse).clamp(0.18, 0.98)
        } else {
            0.17
        };
        let h = ratio * spectrum.h;
        bands.quad(
            Rect::new(
                spectrum.x + (b + 0.26) * band_width,
                spectrum.y + (spectrum.h - h) * 0.5,
                band_width * 0.48,
                h,
            ),
            band_width * 0.24,
            color,
        );
    }
    if bloom {
        let pad_x = skin.bloom.radius_dip + 1.;
        let pad_y = skin.bloom.radius_dip;
        let bounds = Rect::new(
            spectrum.x - pad_x,
            spectrum.y - pad_y,
            spectrum.w + pad_x * 2.,
            spectrum.h + pad_y * 2.,
        );
        frame.effect(
            Layer::new(bounds),
            bars,
            None,
            Effect::Bloom {
                source: EffectSource::Layer,
                radius_dip: skin.bloom.radius_dip,
                threshold: skin.bloom.threshold,
                intensity: skin.bloom.intensity,
            },
        );
    }
}

pub(super) const fn with_alpha(color: Color, alpha: u8) -> Color {
    [color[0], color[1], color[2], alpha]
}

pub(super) const fn transparent(color: Color) -> Color {
    with_alpha(color, 0)
}

pub(super) fn glow(frame: &mut Frame<'_>, rect: Rect, primary: Color) {
    let mut edge = primary;
    edge[3] /= 3;
    let outer = transparent(primary);
    frame.ellipse(
        rect,
        Paint::Radial {
            center: [0.5, 0.5],
            radii: [0.5, 0.5],
            stops: Gradient {
                colors: [primary, edge, outer],
                middle: 0.72,
            },
        },
    );
}

fn label<'a>(
    frame: &mut Frame<'a>,
    text: &'a str,
    bounds: Rect,
    size: f32,
    color: Color,
    bold: bool,
) {
    frame.text(Label {
        text,
        bounds,
        size,
        color,
        bold,
    });
}

pub(super) fn text_line<'a>(
    frame: &mut Frame<'a>,
    text: &'a str,
    bounds: Rect,
    size_dip: f32,
    color: Color,
    weight: u16,
) {
    frame.text_spec(TextSpec {
        text,
        bounds,
        size_dip,
        line_height_dip: Some(bounds.h),
        color,
        weight,
        family: FontFamily::SansSerif,
        align: TextAlign::Left,
    });
}
