use std::time::Duration;

use af_render::{
    DEFAULT_SANS_FAMILY, Effect, EffectSource, FillOptions, FontFamily, FontSystem, Frame,
    GlyphSprite, Image, Label, Layer, Mesh, Paint, Path, Rect, Renderer, StrokeOptions,
    SurfaceState, TextAlign, TextSpec, offscreen, shape_line,
};

fn headless_device() -> (wgpu::Device, wgpu::Queue) {
    let mut instance = wgpu::InstanceDescriptor::new_without_display_handle();
    instance.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(instance);
    let adapter = af_render::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        ..Default::default()
    }))
    .expect("DX12 adapter");
    af_render::block_on(adapter.request_device(&Default::default())).expect("wgpu device")
}

#[test]
fn same_and_different_size_surfaces_isolate_retained_pixels_and_avoid_thrashing() {
    let (device, queue) = headless_device();
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).unwrap();
    let mut fonts = af_render::new_font_system();

    // 相同像素尺寸的两个表面交替局部重绘，验证零像素串染。
    let same_size = [96, 64];
    let target_a = offscreen::try_target(&device, same_size).unwrap();
    let target_b = offscreen::try_target(&device, same_size).unwrap();
    let mut surface_a = SurfaceState::new();
    let mut surface_b = SurfaceState::new();

    let scene = |w: f32, h: f32, bg: [u8; 4], accent: [u8; 4], dot: Rect| {
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.quad(Rect::new(0., 0., w, h), 0., bg);
        frame.quad(Rect::new(6., 6., w - 12., 10.), 3., accent);
        frame.effect(
            Layer::new(Rect::new(10., 18., w - 20., h - 26.)),
            Frame::new(96, Duration::ZERO),
            None,
            Effect::Glass {
                radius_dip: 3.,
                corner_dip: 8.,
                tint: [255, 255, 255, 40],
            },
        );
        frame.ellipse(dot, [255, 236, 110, 255]);
        frame
    };

    let dot_a0 = Rect::new(16., 26., 12., 12.);
    let dot_a1 = Rect::new(34., 26., 12., 12.);
    let dot_b0 = Rect::new(66., 26., 12., 12.);
    let dot_b1 = Rect::new(48., 26., 12., 12.);

    let enc = renderer
        .encode_surface(
            &mut surface_a,
            &device,
            &queue,
            &target_a,
            &scene(96., 64., [136, 22, 34, 255], [220, 80, 92, 255], dot_a0),
            &mut fonts,
        )
        .unwrap();
    let _ = offscreen::read(&device, &queue, &target_a, enc).unwrap();
    assert!(surface_a.stats().full_redraw);

    let enc = renderer
        .encode_surface(
            &mut surface_b,
            &device,
            &queue,
            &target_b,
            &scene(96., 64., [18, 48, 144, 255], [64, 146, 240, 255], dot_b0),
            &mut fonts,
        )
        .unwrap();
    let _ = offscreen::read(&device, &queue, &target_b, enc).unwrap();
    assert!(surface_b.stats().full_redraw);

    let mut partial_frame_a = scene(96., 64., [136, 22, 34, 255], [220, 80, 92, 255], dot_a1);
    partial_frame_a.damage(dot_a0.union(dot_a1));
    let enc = renderer
        .encode_surface(
            &mut surface_a,
            &device,
            &queue,
            &target_a,
            &partial_frame_a,
            &mut fonts,
        )
        .unwrap();
    let partial_a = offscreen::read(&device, &queue, &target_a, enc).unwrap();
    assert!(!surface_a.stats().full_redraw);

    let mut partial_frame_b = scene(96., 64., [18, 48, 144, 255], [64, 146, 240, 255], dot_b1);
    partial_frame_b.damage(dot_b0.union(dot_b1));
    let enc = renderer
        .encode_surface(
            &mut surface_b,
            &device,
            &queue,
            &target_b,
            &partial_frame_b,
            &mut fonts,
        )
        .unwrap();
    let partial_b = offscreen::read(&device, &queue, &target_b, enc).unwrap();
    assert!(!surface_b.stats().full_redraw);

    let mut clean_a = SurfaceState::new();
    let enc = renderer
        .encode_surface(
            &mut clean_a,
            &device,
            &queue,
            &target_a,
            &scene(96., 64., [136, 22, 34, 255], [220, 80, 92, 255], dot_a1),
            &mut fonts,
        )
        .unwrap();
    let full_a = offscreen::read(&device, &queue, &target_a, enc).unwrap();
    assert_eq!(partial_a, full_a, "surface_a suffered cross-surface bleed");

    let mut clean_b = SurfaceState::new();
    let enc = renderer
        .encode_surface(
            &mut clean_b,
            &device,
            &queue,
            &target_b,
            &scene(96., 64., [18, 48, 144, 255], [64, 146, 240, 255], dot_b1),
            &mut fonts,
        )
        .unwrap();
    let full_b = offscreen::read(&device, &queue, &target_b, enc).unwrap();
    assert_eq!(partial_b, full_b, "surface_b suffered cross-surface bleed");

    // 不同像素尺寸表面交替重绘时，各自保留留存纹理，不会被迫退回整帧重绘。
    let target_wide = offscreen::try_target(&device, [128, 80]).unwrap();
    let mut surface_wide = SurfaceState::new();
    let enc = renderer
        .encode_surface(
            &mut surface_wide,
            &device,
            &queue,
            &target_wide,
            &scene(128., 80., [20, 90, 64, 255], [70, 190, 140, 255], dot_a0),
            &mut fonts,
        )
        .unwrap();
    let _ = offscreen::read(&device, &queue, &target_wide, enc).unwrap();

    // 切回 96x64 的 surface_a 做局部更新，仍走增量路径且像素精确。
    let mut back_to_a = scene(96., 64., [136, 22, 34, 255], [220, 80, 92, 255], dot_a0);
    back_to_a.damage(dot_a0.union(dot_a1));
    let enc = renderer
        .encode_surface(
            &mut surface_a,
            &device,
            &queue,
            &target_a,
            &back_to_a,
            &mut fonts,
        )
        .unwrap();
    let _ = offscreen::read(&device, &queue, &target_a, enc).unwrap();
    assert!(!surface_a.stats().full_redraw);
}

#[test]
fn mesh_backdrop_and_dimension_guards_behave_safely() {
    let (device, queue) = headless_device();
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).unwrap();
    let mut fonts = af_render::new_font_system();

    // 尺寸边界拦截：零宽高与超上限返回描述性错误而不触发 wgpu panic。
    let max_dim = device.limits().max_texture_dimension_2d;
    assert!(offscreen::try_target(&device, [0, 32]).is_err());
    assert!(offscreen::try_target(&device, [32, 0]).is_err());
    assert!(offscreen::try_target(&device, [max_dim + 1, 32]).is_err());

    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let zero_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("zero test"),
        size: wgpu::Extent3d {
            width: 0,
            height: 32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: offscreen::FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let _ = af_render::block_on(scope.pop());
    let mut surface = SurfaceState::new();
    let err = renderer
        .encode_surface(
            &mut surface,
            &device,
            &queue,
            &zero_tex,
            &Frame::new(96, Duration::ZERO),
            &mut fonts,
        )
        .unwrap_err();
    assert!(err.contains("dimensions"), "unexpected error: {err}");

    // Mesh + Paint::Backdrop 采样有限有效像素（与同画刷 Quad 一致），退化细线亦不除零。
    let backdrop = renderer
        .image(&device, &queue, [2, 2], &[36, 172, 232, 255].repeat(4))
        .unwrap();
    let mut path = Path::builder();
    path.begin([4., 4.].into());
    path.line_to([28., 4.].into());
    path.line_to([28., 28.].into());
    path.line_to([4., 28.].into());
    path.close();
    let square_mesh = Mesh::fill(&path.build(), &FillOptions::default()).unwrap();

    let mut flat_line = Path::builder();
    flat_line.begin([4., 30.].into());
    flat_line.line_to([28., 30.].into());
    flat_line.end(false);
    let thin_mesh = Mesh::stroke(
        &flat_line.build(),
        &StrokeOptions::default().with_line_width(1.),
    )
    .unwrap();

    let paint = Paint::Backdrop {
        source: &backdrop,
        tint: [255, 255, 255, 64],
        blur_dip: 2.,
    };
    let mut frame = Frame::new(96, Duration::ZERO);
    frame.mesh_paint(&square_mesh, [0., 0.], paint);
    frame.mesh_paint(&thin_mesh, [0., 0.], [255, 255, 255, 255]);
    frame.quad(Rect::new(32., 4., 24., 24.), 0., paint);

    let target = offscreen::try_target(&device, [64, 36]).unwrap();
    let enc = renderer
        .encode(&device, &queue, &target, &frame, &mut fonts)
        .unwrap();
    let rgba = offscreen::read(&device, &queue, &target, enc).unwrap();
    let mesh_px = &rgba[(16 + 16 * 64) * 4..(16 + 16 * 64) * 4 + 4];
    let quad_px = &rgba[(44 + 16 * 64) * 4..(44 + 16 * 64) * 4 + 4];
    assert_eq!(mesh_px[3], 255);
    assert!(
        mesh_px
            .iter()
            .zip(quad_px)
            .all(|(a, b)| a.abs_diff(*b) <= 2),
        "mesh backdrop {mesh_px:?} != quad backdrop {quad_px:?}"
    );
}

#[test]
fn text_spec_monospace_alignment_and_run_cache_invalidation() {
    let (device, queue) = headless_device();
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).unwrap();
    let mut fonts = af_render::new_font_system();

    // Label -> TextSpec 转换保持向后兼容语义。
    let label = Label {
        text: "AF",
        bounds: Rect::new(2., 4., 40., 20.),
        size: 14.,
        color: [240, 245, 255, 255],
        bold: true,
    };
    let converted = TextSpec::from(label);
    assert_eq!(converted.weight, 600);
    assert_eq!(converted.family, FontFamily::SansSerif);
    assert_eq!(converted.align, TextAlign::Left);
    assert_eq!(converted.line_height_dip, None);
    assert_eq!(converted.size_dip, 14.);

    // 同一 Run 槽位连续两帧仅改变对齐方式（Left -> Right），验证 Run 缓存正确失效重排。
    let target = offscreen::try_target(&device, [180, 40]).unwrap();
    let span_x = |rgba: &[u8]| -> (usize, usize) {
        let mut min_x = usize::MAX;
        let mut max_x = 0usize;
        for y in 0..40 {
            for x in 0..180 {
                if rgba[(x + y * 180) * 4 + 3] > 32 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        assert!(min_x <= max_x, "expected visible glyph pixels");
        (min_x, max_x)
    };

    let render_aligned = |renderer: &mut Renderer, fonts: &mut FontSystem, align: TextAlign| {
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.text_spec(TextSpec {
            text: "05:00",
            bounds: Rect::new(0., 4., 180., 32.),
            size_dip: 18.,
            line_height_dip: Some(24.),
            color: [255, 255, 255, 255],
            weight: 700,
            family: FontFamily::Monospace,
            align,
        });
        let enc = renderer
            .encode(&device, &queue, &target, &frame, fonts)
            .unwrap();
        offscreen::read(&device, &queue, &target, enc).unwrap()
    };

    let (l_min, l_max) = span_x(&render_aligned(&mut renderer, &mut fonts, TextAlign::Left));
    let (c_min, c_max) = span_x(&render_aligned(
        &mut renderer,
        &mut fonts,
        TextAlign::Center,
    ));
    let (r_min, r_max) = span_x(&render_aligned(&mut renderer, &mut fonts, TextAlign::Right));

    assert!(l_min < 20 && l_max < 95, "left span=({l_min}, {l_max})");
    let center = (c_min + c_max) as f32 * 0.5;
    assert!(
        (center - 90.0).abs() <= 6.0,
        "center midpoint={center} from ({c_min}, {c_max})"
    );
    assert!(r_min > 85 && r_max > 160, "right span=({r_min}, {r_max})");
}

#[test]
fn transparent_black_text_and_thin_lines_have_no_white_halo() {
    let (device, queue) = headless_device();
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).unwrap();
    let mut fonts = af_render::new_font_system();

    // 透明底（alpha = 0）绘制纯黑文字与 1px 细线，抗锯齿边缘不得产生任何白色光晕。
    let target = offscreen::try_target(&device, [180, 72]).unwrap();
    let mut frame = Frame::new(96, Duration::ZERO);
    frame.text_spec(TextSpec {
        text: "AFD 清晰文字",
        bounds: Rect::new(8., 8., 164., 32.),
        size_dip: 20.,
        line_height_dip: Some(26.),
        color: [0, 0, 0, 255],
        weight: 600,
        family: FontFamily::SansSerif,
        align: TextAlign::Left,
    });
    let mut line = Path::builder();
    line.begin([10., 52.].into());
    line.line_to([170., 58.].into());
    line.end(false);
    let thin_line =
        Mesh::stroke(&line.build(), &StrokeOptions::default().with_line_width(1.)).unwrap();
    frame.mesh(&thin_line, [0., 0.], [0, 0, 0, 255]);

    let enc = renderer
        .encode(&device, &queue, &target, &frame, &mut fonts)
        .unwrap();
    let rgba = offscreen::read(&device, &queue, &target, enc).unwrap();

    let mut aa_pixels = 0usize;
    let mut solid_pixels = 0usize;
    for &px in rgba.as_chunks::<4>().0 {
        let [r, g, b, a] = px;
        assert!(
            r <= a && g <= a && b <= a,
            "premultiplied invariant violated: {px:?}"
        );
        assert_eq!(
            [r, g, b],
            [0, 0, 0],
            "black text/line on transparent bg produced non-black halo pixel: {px:?}"
        );
        if a > 0 && a < 255 {
            aa_pixels += 1;
        } else if a == 255 {
            solid_pixels += 1;
        }
    }
    assert!(
        aa_pixels > 20,
        "expected anti-aliased edge pixels, got {aa_pixels}"
    );
    assert!(
        solid_pixels > 20,
        "expected solid glyph pixels, got {solid_pixels}"
    );

    // 透明底绘制深灰文字（如 LightMinimal 前景色），边缘通道不得超过前景比例的预乘上界。
    let mut dark_frame = Frame::new(96, Duration::ZERO);
    dark_frame.text_spec(TextSpec {
        text: "Midnight Route",
        bounds: Rect::new(8., 8., 164., 32.),
        size_dip: 18.,
        line_height_dip: Some(24.),
        color: [24, 28, 36, 255],
        weight: 500,
        family: FontFamily::SansSerif,
        align: TextAlign::Left,
    });
    let enc = renderer
        .encode(&device, &queue, &target, &dark_frame, &mut fonts)
        .unwrap();
    let dark_rgba = offscreen::read(&device, &queue, &target, enc).unwrap();
    let mut dark_aa = 0usize;
    for &px in dark_rgba.as_chunks::<4>().0 {
        let [r, g, b, a] = px;
        assert!(r <= a && g <= a && b <= a, "invalid premul: {px:?}");
        let max_r = (24u16 * u16::from(a)).div_ceil(255) as u8 + 1;
        let max_g = (28u16 * u16::from(a)).div_ceil(255) as u8 + 1;
        let max_b = (36u16 * u16::from(a)).div_ceil(255) as u8 + 1;
        assert!(
            r <= max_r && g <= max_g && b <= max_b,
            "dark text anti-aliased edge exceeded premultiplied bound: {px:?} > [{max_r}, {max_g}, {max_b}]"
        );
        if a > 0 && a < 255 {
            dark_aa += 1;
        }
    }
    assert!(dark_aa > 20, "expected dark text AA pixels, got {dark_aa}");

    // 深色磨砂底叠加柔和 1px 白色高光描边，预乘 sRGB 混合不应被线性 gamma 拉成刺眼白边。
    let mut border_frame = Frame::new(96, Duration::ZERO);
    border_frame.quad(Rect::new(0., 0., 180., 72.), 0., [28, 34, 48, 168]);
    border_frame.quad(Rect::new(0., 0., 180., 72.), 0., [255, 255, 255, 28]);
    let enc = renderer
        .encode(&device, &queue, &target, &border_frame, &mut fonts)
        .unwrap();
    let border_rgba = offscreen::read(&device, &queue, &target, enc).unwrap();
    let center = &border_rgba[(90 + 36 * 180) * 4..(90 + 36 * 180) * 4 + 4];
    assert!(
        center[0] < 55 && center[1] < 60 && center[2] < 70,
        "subtle white tint over dark card bloomed too bright (linear-space halo): {center:?}"
    );
}

#[test]
fn cjk_shaping_across_weights_and_families_produces_all_glyphs() {
    let mut fonts = af_render::new_font_system();
    let text = "暂无媒体播放";
    let families = [
        FontFamily::Named(DEFAULT_SANS_FAMILY),
        FontFamily::Named("Segoe UI Variable Text"),
        FontFamily::SansSerif,
    ];

    for family in families {
        for weight in [400u16, 500, 600, 700] {
            let line = shape_line(&mut fonts, text, 14.0, weight, family);
            assert_eq!(
                line.glyphs.len(),
                6,
                "expected 6 shaped glyphs for family={family:?}, weight={weight}"
            );
            assert!(
                line.width_dip > 0.0,
                "expected positive line width for family={family:?}, weight={weight}"
            );
        }
    }
}

#[test]
fn multi_island_scrolling_lyrics_preserves_detached_island_without_flicker_or_bleed() {
    let (device, queue) = headless_device();
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).unwrap();
    let mut fonts = af_render::new_font_system();

    let width = 960usize;
    let height = 48usize;
    let size = [width as u32, height as u32];
    let target = offscreen::try_target(&device, size).unwrap();
    let mut surface = SurfaceState::new();

    let main_rect = Rect::new(20., 4., 360., 40.);
    let detached_rect = Rect::new(560., 4., 120., 40.);

    // 程序生成彩色渐变封面纹理作为主岛 BlurSaturated 背景源。
    let cover_w = 64u32;
    let cover_h = 64u32;
    let mut cover_rgba = Vec::with_capacity((cover_w * cover_h * 4) as usize);
    for y in 0..cover_h {
        for x in 0..cover_w {
            let r = (36 + (x * 204 / (cover_w - 1))) as u8;
            let g = (28 + (y * 172 / (cover_h - 1))) as u8;
            let b = (224 - (x * 144 / (cover_w - 1))) as u8;
            cover_rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    let cover = renderer
        .image(&device, &queue, [cover_w, cover_h], &cover_rgba)
        .unwrap();

    let sharp_line = shape_line(
        &mut fonts,
        "夜色漫过窗台 Midnight Route",
        14.0,
        600,
        FontFamily::Named(DEFAULT_SANS_FAMILY),
    );
    let blurred_line = shape_line(
        &mut fonts,
        "下一句歌词轻轻浮现 Next Line",
        12.0,
        400,
        FontFamily::Named(DEFAULT_SANS_FAMILY),
    );
    assert!(!sharp_line.glyphs.is_empty(), "expected sharp lyric glyphs");
    assert!(
        !blurred_line.glyphs.is_empty(),
        "expected blurred lyric glyphs"
    );

    let build_sprites = |frame_idx: usize| -> Vec<GlyphSprite> {
        let t = frame_idx as f32 / 11.0;
        let scroll_y = -6.0 * t;
        let sharp_count = sharp_line.glyphs.len().max(1) as f32;
        let sweep_head = ((frame_idx + 1) as f32 / 12.0) * sharp_count;
        let mut sprites = Vec::with_capacity(sharp_line.glyphs.len() + blurred_line.glyphs.len());

        for (idx, &glyph) in sharp_line.glyphs.iter().enumerate() {
            let progress = (sweep_head - idx as f32).clamp(0.0, 1.0);
            sprites.push(GlyphSprite {
                glyph,
                size_dip: sharp_line.size_dip,
                max_scale: 1.25,
                blur_sigma_dip: 0.0,
                anchor_dip: [main_rect.x + 14.0, main_rect.y + 22.0 + scroll_y],
                pen_dip: [glyph.x, glyph.y],
                axes: [1.0, 0.0, 0.0, 1.0],
                color: [248, 250, 255, 255],
                sweep: [progress, 0.15, 0.0, 0.0],
            });
        }

        for &glyph in &blurred_line.glyphs {
            sprites.push(GlyphSprite {
                glyph,
                size_dip: blurred_line.size_dip,
                max_scale: 1.25,
                blur_sigma_dip: 1.5,
                anchor_dip: [main_rect.x + 14.0, main_rect.y + 38.0 + scroll_y],
                pen_dip: [glyph.x, glyph.y],
                axes: [1.0, 0.0, 0.0, 1.0],
                color: [215, 224, 240, 175],
                sweep: [1.0, 0.0, 0.0, 0.0],
            });
        }

        sprites
    };

    fn build_frame<'a>(
        cover: &'a Image,
        main_rect: Rect,
        detached_rect: Rect,
        frame_idx: usize,
        sprites: &'a [GlyphSprite],
        partial_damage: bool,
    ) -> Frame<'a> {
        let time = Duration::from_millis(frame_idx as u64 * 16);
        let mut frame = Frame::new(96, time);
        if partial_damage {
            frame.damage(main_rect);
        }

        // 主岛：BlurSaturated 封面背景 + 滚动/扫字 GlyphSprites 歌词。
        let mut bg_content = Frame::new(96, time);
        bg_content.quad(main_rect, 12.0, Paint::Image(cover));
        bg_content.quad(main_rect, 12.0, [14, 18, 28, 124]);
        let mut bg_mask = Frame::new(96, time);
        bg_mask.quad(main_rect, 12.0, [255, 255, 255, 255]);
        frame.effect(
            Layer::new(main_rect),
            bg_content,
            Some(bg_mask),
            Effect::BlurSaturated {
                source: EffectSource::Layer,
                radius_dip: 12.0,
                saturation: 1.35,
            },
        );
        frame.quad(
            main_rect,
            12.0,
            Paint::Outline {
                color: [255, 255, 255, 36],
                width_dip: 1.0,
            },
        );
        frame.clip(Some(main_rect));
        frame.glyph_sprites(sprites);
        frame.clip(None);

        // 拆出独立岛：半透磨砂圆角底 + Command::Text "25:00" + 强调色底条（静态不变）。
        frame.quad(detached_rect, 12.0, [26, 32, 46, 204]);
        frame.quad(
            detached_rect,
            12.0,
            Paint::Outline {
                color: [255, 255, 255, 34],
                width_dip: 1.0,
            },
        );
        frame.text_spec(TextSpec {
            text: "25:00",
            bounds: Rect::new(
                detached_rect.x + 8.0,
                detached_rect.y + 6.0,
                detached_rect.w - 16.0,
                24.0,
            ),
            size_dip: 16.0,
            line_height_dip: Some(22.0),
            color: [244, 247, 255, 255],
            weight: 600,
            family: FontFamily::Monospace,
            align: TextAlign::Center,
        });
        frame.quad(
            Rect::new(
                detached_rect.x + 14.0,
                detached_rect.y + detached_rect.h - 5.0,
                detached_rect.w - 28.0,
                2.5,
            ),
            1.25,
            [88, 176, 255, 240],
        );

        frame
    }

    let extract_rect = |rgba: &[u8], x0: usize, x1: usize, y0: usize, y1: usize| -> Vec<u8> {
        let mut out = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
        for y in y0..y1 {
            let start = (y * width + x0) * 4;
            let end = (y * width + x1) * 4;
            out.extend_from_slice(&rgba[start..end]);
        }
        out
    };

    // 第 0 帧全帧渲染基准。
    let sprites_0 = build_sprites(0);
    let frame_0 = build_frame(&cover, main_rect, detached_rect, 0, &sprites_0, false);
    let enc = renderer
        .encode_surface(&mut surface, &device, &queue, &target, &frame_0, &mut fonts)
        .unwrap();
    let baseline = offscreen::read(&device, &queue, &target, enc).unwrap();
    assert!(surface.stats().full_redraw);

    let baseline_detached = extract_rect(&baseline, 560, 680, 4, 44);
    let baseline_guard = extract_rect(&baseline, 550, 690, 0, 48);
    let baseline_main = extract_rect(&baseline, 20, 380, 4, 44);
    assert!(
        baseline_detached
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[3] > 200),
        "expected visible pixels inside detached island"
    );

    let mut mid_main = Vec::new();
    let mut last_main = Vec::new();
    for frame_idx in 1..12 {
        let partial = frame_idx % 2 == 1;
        let sprites = build_sprites(frame_idx);
        let frame = build_frame(
            &cover,
            main_rect,
            detached_rect,
            frame_idx,
            &sprites,
            partial,
        );
        let enc = renderer
            .encode_surface(&mut surface, &device, &queue, &target, &frame, &mut fonts)
            .unwrap();
        let rgba = offscreen::read(&device, &queue, &target, enc).unwrap();
        if partial {
            assert!(
                !surface.stats().full_redraw,
                "frame {frame_idx} expected partial damage redraw"
            );
        } else {
            assert!(
                surface.stats().full_redraw,
                "frame {frame_idx} expected full redraw"
            );
        }

        let detached_px = extract_rect(&rgba, 560, 680, 4, 44);
        assert_eq!(
            detached_px, baseline_detached,
            "frame {frame_idx} detached island pixels drifted"
        );
        let guard_px = extract_rect(&rgba, 550, 690, 0, 48);
        assert_eq!(
            guard_px, baseline_guard,
            "frame {frame_idx} detached island guard band pixels drifted"
        );

        if frame_idx == 6 {
            mid_main = extract_rect(&rgba, 20, 380, 4, 44);
        } else if frame_idx == 11 {
            last_main = extract_rect(&rgba, 20, 380, 4, 44);
        }
    }

    // 与干净独立 SurfaceState 参考帧逐像素比对。
    let mut clean_surface = SurfaceState::new();
    let ref_sprites = build_sprites(11);
    let ref_frame = build_frame(&cover, main_rect, detached_rect, 11, &ref_sprites, false);
    let enc = renderer
        .encode_surface(
            &mut clean_surface,
            &device,
            &queue,
            &target,
            &ref_frame,
            &mut fonts,
        )
        .unwrap();
    let clean_rgba = offscreen::read(&device, &queue, &target, enc).unwrap();
    assert!(clean_surface.stats().full_redraw);
    assert_eq!(
        extract_rect(&clean_rgba, 560, 680, 4, 44),
        baseline_detached,
        "detached island differed from clean reference SurfaceState"
    );
    assert_eq!(
        extract_rect(&clean_rgba, 550, 690, 0, 48),
        baseline_guard,
        "detached guard band differed from clean reference SurfaceState"
    );
    assert_eq!(
        last_main,
        extract_rect(&clean_rgba, 20, 380, 4, 44),
        "partial-redraw main island differed from clean reference SurfaceState"
    );

    // 确认主岛歌词在滚动/扫字过程中像素确实发生变化。
    assert_ne!(
        mid_main, baseline_main,
        "expected main island lyric pixels to change by mid frame"
    );
    assert_ne!(
        last_main, baseline_main,
        "expected main island lyric pixels to change by final frame"
    );
    assert_ne!(
        last_main, mid_main,
        "expected main island lyric pixels to continue changing between mid and final frame"
    );
}
