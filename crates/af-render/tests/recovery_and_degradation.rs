use std::time::Duration;

use af_render::{
    Effect, EffectSource, FontFamily, FontSystem, Frame, GlyphSprite, GradientStop, Layer, Paint,
    Rect, Renderer, ShaderEffect, Shape, SurfaceState, TextAlign, TextSpec, offscreen, shape_line,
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

fn render_surface(
    renderer: &mut Renderer,
    surface: &mut SurfaceState,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    frame: &Frame<'_>,
    fonts: &mut FontSystem,
) -> Vec<u8> {
    let enc = renderer
        .encode_surface(surface, device, queue, target, frame, fonts)
        .expect("encode_surface failed");
    offscreen::read(device, queue, target, enc).expect("offscreen read failed")
}

fn pixel(rgba: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    let i = (x + y * width) * 4;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

fn assert_premultiplied(rgba: &[u8]) {
    for &px in rgba.as_chunks::<4>().0 {
        let [r, g, b, a] = px;
        assert!(
            r <= a && g <= a && b <= a,
            "invalid premultiplied pixel: {px:?}"
        );
    }
}

#[test]
fn surface_rebuild_across_repeated_resizes_and_dpi_changes_stays_isolated() {
    let (device, queue) = headless_device();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).expect("renderer");
    let mut fonts = af_render::new_font_system();

    let mut surface_a = SurfaceState::new();
    let mut surface_b = SurfaceState::new();

    let build_scene = |size: [u32; 2], dpi: u32, bg: [u8; 4], dot: Rect, damage: Option<Rect>| {
        let scale = dpi as f32 / 96.;
        let w = size[0] as f32 / scale;
        let h = size[1] as f32 / scale;
        let mut frame = Frame::new(dpi, Duration::ZERO);
        frame.quad(Rect::new(0., 0., w, h), 0., bg);
        frame.quad(
            Rect::new(2., 2., (w - 4.).max(1.), (h * 0.25).max(1.)),
            2.,
            [240, 240, 245, 96],
        );
        frame.ellipse(dot, [255, 220, 90, 255]);
        if let Some(dirty) = damage {
            frame.damage(dirty);
        }
        frame
    };

    // 基线：独立表面 B 使用 96x64 @ 96dpi，后续全程不被 A 的重建干扰。
    let size_b = [96, 64];
    let target_b = offscreen::try_target(&device, size_b).expect("target_b");
    let dot_b0 = Rect::new(56., 24., 10., 10.);
    let dot_b1 = Rect::new(40., 24., 10., 10.);
    let _ = render_surface(
        &mut renderer,
        &mut surface_b,
        &device,
        &queue,
        &target_b,
        &build_scene(size_b, 96, [24, 52, 138, 255], dot_b0, None),
        &mut fonts,
    );
    assert!(surface_b.stats().full_redraw);

    // 连续触发：首次创建 -> 放大+升 DPI -> 同尺寸仅换 DPI -> 缩小 -> 恢复基线尺寸与 DPI。
    // 每步均附带局部 damage，验证重建与 DPI 变更均强制整帧重绘且与干净表面逐像素一致。
    let steps: [([u32; 2], u32, [u8; 4], Rect); 5] = [
        (
            [64, 48],
            96,
            [120, 28, 36, 255],
            Rect::new(10., 18., 8., 8.),
        ),
        (
            [128, 96],
            144,
            [36, 118, 64, 255],
            Rect::new(14., 22., 10., 10.),
        ),
        (
            [128, 96],
            192,
            [132, 82, 24, 255],
            Rect::new(12., 18., 10., 10.),
        ),
        ([48, 32], 192, [84, 34, 128, 255], Rect::new(4., 5., 6., 6.)),
        (
            [96, 64],
            96,
            [138, 26, 48, 255],
            Rect::new(12., 16., 10., 10.),
        ),
    ];

    for (size, dpi, bg, dot) in steps {
        let target = offscreen::try_target(&device, size).expect("target_a");
        let frame = build_scene(size, dpi, bg, dot, Some(Rect::new(2., 2., 8., 8.)));
        let rebuilt = render_surface(
            &mut renderer,
            &mut surface_a,
            &device,
            &queue,
            &target,
            &frame,
            &mut fonts,
        );
        assert!(
            surface_a.stats().full_redraw,
            "expected full redraw for {size:?} @ {dpi}dpi"
        );
        assert_eq!(surface_a.stats().damage_px, [0, 0, size[0], size[1]]);

        let mut clean = SurfaceState::new();
        let expected = render_surface(
            &mut renderer,
            &mut clean,
            &device,
            &queue,
            &target,
            &frame,
            &mut fonts,
        );
        assert_eq!(
            rebuilt, expected,
            "stale pixels leaked across rebuild at {size:?} @ {dpi}dpi"
        );
    }

    // 稳态同尺寸同 DPI 局部更新恢复增量路径。
    let target_a = offscreen::try_target(&device, [96, 64]).expect("target_a steady");
    let dot_a0 = Rect::new(12., 16., 10., 10.);
    let dot_a1 = Rect::new(28., 16., 10., 10.);
    let steady_frame = build_scene(
        [96, 64],
        96,
        [138, 26, 48, 255],
        dot_a1,
        Some(dot_a0.union(dot_a1)),
    );
    let partial_a = render_surface(
        &mut renderer,
        &mut surface_a,
        &device,
        &queue,
        &target_a,
        &steady_frame,
        &mut fonts,
    );
    assert!(!surface_a.stats().full_redraw);
    let mut clean_a = SurfaceState::new();
    let expected_a = render_surface(
        &mut renderer,
        &mut clean_a,
        &device,
        &queue,
        &target_a,
        &steady_frame,
        &mut fonts,
    );
    assert_eq!(partial_a, expected_a);

    // 显式 invalidate 后，即使传入局部 damage 也必须整帧重绘。
    surface_a.invalidate();
    let invalidated_frame = build_scene(
        [96, 64],
        96,
        [138, 26, 48, 255],
        dot_a0,
        Some(dot_a0.union(dot_a1)),
    );
    let after_invalidate = render_surface(
        &mut renderer,
        &mut surface_a,
        &device,
        &queue,
        &target_a,
        &invalidated_frame,
        &mut fonts,
    );
    assert!(surface_a.stats().full_redraw);
    assert_eq!(surface_a.stats().damage_px, [0, 0, 96, 64]);
    let mut clean_inv = SurfaceState::new();
    let expected_inv = render_surface(
        &mut renderer,
        &mut clean_inv,
        &device,
        &queue,
        &target_a,
        &invalidated_frame,
        &mut fonts,
    );
    assert_eq!(after_invalidate, expected_inv);

    // 表面 B 仍保留自身历史，局部更新零串染。
    let partial_b_frame = build_scene(
        size_b,
        96,
        [24, 52, 138, 255],
        dot_b1,
        Some(dot_b0.union(dot_b1)),
    );
    let partial_b = render_surface(
        &mut renderer,
        &mut surface_b,
        &device,
        &queue,
        &target_b,
        &partial_b_frame,
        &mut fonts,
    );
    assert!(!surface_b.stats().full_redraw);
    let mut clean_b = SurfaceState::new();
    let expected_b = render_surface(
        &mut renderer,
        &mut clean_b,
        &device,
        &queue,
        &target_b,
        &partial_b_frame,
        &mut fonts,
    );
    assert_eq!(partial_b, expected_b);

    assert!(
        af_render::block_on(scope.pop()).is_none(),
        "unexpected wgpu validation error during surface rebuilds"
    );
}

#[test]
fn degenerate_frames_clips_effects_and_extreme_dpi_degrade_safely() {
    let (device, queue) = headless_device();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).expect("renderer");
    let mut fonts = af_render::new_font_system();
    let mut surface = SurfaceState::new();
    let size = [64, 48];
    let target = offscreen::try_target(&device, size).expect("target");

    // 1. 非法 DPI 与不兼容纹理格式返回明确错误，不污染 SurfaceState。
    let dpi_err = renderer
        .encode_surface(
            &mut surface,
            &device,
            &queue,
            &target,
            &Frame::new(0, Duration::ZERO),
            &mut fonts,
        )
        .unwrap_err();
    assert!(dpi_err.contains("DPI"), "unexpected DPI error: {dpi_err}");

    let wrong_format = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("incompatible format"),
        size: wgpu::Extent3d {
            width: 32,
            height: 32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let fmt_err = renderer
        .encode_surface(
            &mut surface,
            &device,
            &queue,
            &wrong_format,
            &Frame::new(96, Duration::ZERO),
            &mut fonts,
        )
        .unwrap_err();
    assert!(
        fmt_err.contains("incompatible"),
        "unexpected format error: {fmt_err}"
    );

    // 2. 空帧输出全透明像素。
    let empty_rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &target,
        &Frame::new(96, Duration::ZERO),
        &mut fonts,
    );
    assert!(empty_rgba.iter().all(|&b| b == 0));

    // 3. 退化矩形、裁剪、文字、半径与非有限效果参数均安全降级，且后续正常命令精确绘制。
    let mut frame = Frame::new(96, Duration::ZERO);
    for bad_rect in [
        Rect::new(0., 0., 0., 12.),
        Rect::new(0., 0., 12., 0.),
        Rect::new(4., 4., -8., 12.),
        Rect::new(f32::NAN, 0., 12., 12.),
        Rect::new(0., 0., f32::INFINITY, 12.),
    ] {
        frame.damage(bad_rect);
        frame.quad(bad_rect, 4., [255, 0, 0, 255]);
        frame.ellipse(bad_rect, [0, 255, 0, 255]);
        frame.text_spec(TextSpec {
            text: "bad",
            bounds: bad_rect,
            size_dip: 12.,
            line_height_dip: None,
            color: [255, 255, 255, 255],
            weight: 400,
            family: FontFamily::SansSerif,
            align: TextAlign::Left,
        });
        frame.layer(Layer::new(bad_rect), Frame::new(96, Duration::ZERO), None);
    }
    frame.text_spec(TextSpec {
        text: "bad size",
        bounds: Rect::new(0., 0., 32., 16.),
        size_dip: 0.,
        line_height_dip: Some(-1.),
        color: [255, 255, 255, 255],
        weight: 400,
        family: FontFamily::SansSerif,
        align: TextAlign::Left,
    });
    for bad_clip in [
        Rect::new(0., 0., 0., 20.),
        Rect::new(0., 0., -10., 20.),
        Rect::new(f32::NAN, 0., 20., 20.),
        Rect::new(200., 200., 20., 20.),
    ] {
        frame.clip(Some(bad_clip));
        frame.quad(Rect::new(0., 0., 6., 6.), 0., [255, 0, 255, 255]);
    }
    frame.clip(None);

    frame.shape(
        Rect::new(8., 8., 16., 16.),
        Shape::Rectangle {
            radius_dip: f32::NAN,
        },
        [220, 40, 60, 255],
    );
    frame.shape(
        Rect::new(28., 8., 16., 16.),
        Shape::Rectangle { radius_dip: -6. },
        [40, 140, 220, 255],
    );

    let mut blur_content = Frame::new(96, Duration::ZERO);
    blur_content.quad(Rect::new(8., 28., 16., 16.), 0., [200, 180, 30, 255]);
    frame.effect(
        Layer::new(Rect::new(8., 28., 16., 16.)),
        blur_content,
        None,
        Effect::Blur {
            source: EffectSource::Layer,
            radius_dip: f32::INFINITY,
        },
    );

    let mut bloom_content = Frame::new(96, Duration::ZERO);
    bloom_content.quad(Rect::new(28., 28., 16., 16.), 0., [100, 220, 140, 255]);
    frame.effect(
        Layer::new(Rect::new(28., 28., 16., 16.)),
        bloom_content,
        None,
        Effect::Bloom {
            source: EffectSource::Layer,
            radius_dip: -2.,
            threshold: f32::INFINITY,
            intensity: f32::NAN,
        },
    );

    frame.effect(
        Layer::new(Rect::new(48., 8., 12., 36.)),
        Frame::new(96, Duration::ZERO),
        None,
        Effect::Glass {
            radius_dip: f32::NAN,
            corner_dip: f32::INFINITY,
            tint: [40, 80, 120, 128],
        },
    );

    let deg_rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &target,
        &frame,
        &mut fonts,
    );
    assert_premultiplied(&deg_rgba);
    assert_eq!(pixel(&deg_rgba, 64, 2, 2), [0, 0, 0, 0]);
    assert_eq!(pixel(&deg_rgba, 64, 16, 16), [220, 40, 60, 255]);
    assert_eq!(pixel(&deg_rgba, 64, 36, 16), [40, 140, 220, 255]);
    assert_eq!(pixel(&deg_rgba, 64, 16, 36), [200, 180, 30, 255]);
    assert_eq!(pixel(&deg_rgba, 64, 36, 36), [100, 220, 140, 255]);
    assert!(pixel(&deg_rgba, 64, 54, 26)[3] > 0);

    // 4. 极端 DPI（极低 1 dpi、极高 960 dpi）不崩溃且随后正常帧渲染准确。
    let mut tiny_dpi_frame = Frame::new(1, Duration::ZERO);
    tiny_dpi_frame.quad(Rect::new(4., 4., 10., 10.), 0., [255, 0, 0, 255]);
    let tiny_rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &target,
        &tiny_dpi_frame,
        &mut fonts,
    );
    assert!(tiny_rgba.iter().all(|&b| b == 0));

    let mut tiny_cover_frame = Frame::new(1, Duration::ZERO);
    tiny_cover_frame.quad(Rect::new(0., 0., 6144., 4608.), 0., [80, 120, 200, 255]);
    let tiny_cover_rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &target,
        &tiny_cover_frame,
        &mut fonts,
    );
    assert_eq!(pixel(&tiny_cover_rgba, 64, 32, 24), [80, 120, 200, 255]);

    let mut high_dpi_content = Frame::new(960, Duration::ZERO);
    high_dpi_content.quad(Rect::new(0., 0., 6.4, 4.8), 0., [180, 90, 45, 255]);
    let mut high_dpi_frame = Frame::new(960, Duration::ZERO);
    high_dpi_frame.effect(
        Layer::new(Rect::new(0., 0., 6.4, 4.8)),
        high_dpi_content,
        None,
        Effect::Blur {
            source: EffectSource::Layer,
            radius_dip: 200.,
        },
    );
    let high_rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &target,
        &high_dpi_frame,
        &mut fonts,
    );
    assert_premultiplied(&high_rgba);
    assert!(pixel(&high_rgba, 64, 32, 24)[3] > 0);

    let mut recovery_frame = Frame::new(96, Duration::ZERO);
    recovery_frame.quad(Rect::new(16., 12., 32., 24.), 0., [20, 180, 120, 255]);
    let recovery_rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &target,
        &recovery_frame,
        &mut fonts,
    );
    assert_eq!(pixel(&recovery_rgba, 64, 32, 24), [20, 180, 120, 255]);
    assert_eq!(pixel(&recovery_rgba, 64, 2, 2), [0, 0, 0, 0]);

    assert!(
        af_render::block_on(scope.pop()).is_none(),
        "unexpected wgpu validation error on degenerate frames"
    );
}

#[test]
fn malformed_svg_and_missing_resources_degrade_without_breaking_subsequent_draws() {
    let (device, queue) = headless_device();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).expect("renderer");
    let mut fonts = af_render::new_font_system();
    let mut surface = SurfaceState::new();

    // 1. 空、畸形、零尺寸 SVG 与非法图片/渐变参数均返回 Err。
    assert!(renderer.svg(&device, &queue, [16, 16], b"").is_err());
    assert!(
        renderer
            .svg(&device, &queue, [16, 16], b"<svg><broken")
            .is_err()
    );
    assert!(
        renderer
            .svg(
                &device,
                &queue,
                [16, 16],
                br#"<svg xmlns="http://www.w3.org/2000/svg" width="0" height="0"/>"#,
            )
            .is_err()
    );
    assert!(
        renderer
            .svg(
                &device,
                &queue,
                [0, 16],
                br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"/>"#,
            )
            .is_err()
    );
    assert!(
        renderer
            .svg_tinted(&device, &queue, [16, 16], b"<svg><bad", [255, 0, 0, 255])
            .is_err()
    );
    assert!(renderer.image(&device, &queue, [2, 2], &[0; 12]).is_err());
    assert!(
        renderer
            .gradient(
                &device,
                &queue,
                &[GradientStop {
                    at: 0.,
                    color: [255, 255, 255, 255],
                }],
            )
            .is_err()
    );
    assert!(
        renderer
            .gradient(
                &device,
                &queue,
                &[
                    GradientStop {
                        at: 0.8,
                        color: [0, 0, 0, 255],
                    },
                    GradientStop {
                        at: 0.2,
                        color: [255, 255, 255, 255],
                    },
                ],
            )
            .is_err()
    );
    assert!(
        renderer
            .gradient(
                &device,
                &queue,
                &[
                    GradientStop {
                        at: 0.,
                        color: [0, 0, 0, 255],
                    },
                    GradientStop {
                        at: 1.2,
                        color: [255, 255, 255, 255],
                    },
                ],
            )
            .is_err()
    );

    // 2. 外链缺失资源的 SVG 静默跳过外链节点；有效 SVG 命中 LRU 缓存并区分染色键。
    let svg_with_missing_href = br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><image href="https://example.invalid/missing.png" width="8" height="8"/><rect width="16" height="16" fill="white"/></svg>"#;
    let _first = renderer
        .svg_tinted(
            &device,
            &queue,
            [16, 16],
            svg_with_missing_href,
            [255, 64, 32, 255],
        )
        .expect("svg with unresolvable href should skip image");
    let cached_warm = renderer
        .svg_tinted(
            &device,
            &queue,
            [16, 16],
            svg_with_missing_href,
            [255, 64, 32, 255],
        )
        .expect("cached svg_tinted");
    let cool = renderer
        .svg_tinted(
            &device,
            &queue,
            [16, 16],
            svg_with_missing_href,
            [32, 160, 255, 255],
        )
        .expect("re-tinted svg");

    let svg_target = offscreen::try_target(&device, [48, 24]).expect("svg_target");
    let mut svg_frame = Frame::new(96, Duration::ZERO);
    svg_frame.quad(Rect::new(4., 4., 16., 16.), 0., Paint::Image(&cached_warm));
    svg_frame.quad(Rect::new(24., 4., 16., 16.), 0., Paint::Image(&cool));
    let svg_rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &svg_target,
        &svg_frame,
        &mut fonts,
    );
    assert_eq!(pixel(&svg_rgba, 48, 12, 12), [255, 64, 32, 255]);
    assert_eq!(pixel(&svg_rgba, 48, 32, 12), [32, 160, 255, 255]);

    // 3. 退化字形精灵与空切片安全跳过，后续有效字形精灵与图元正常绘制。
    let line = shape_line(&mut fonts, "A", 24., 400, FontFamily::SansSerif);
    let glyph = line.glyphs[0];
    let bad_sprites = [
        GlyphSprite {
            glyph,
            size_dip: 0.,
            max_scale: 1.,
            blur_sigma_dip: 0.,
            anchor_dip: [20., 36.],
            pen_dip: [0., 0.],
            axes: [1., 0., 0., 1.],
            color: [255, 255, 255, 255],
            sweep: [1.0, 0.0, 0.0, 0.0],
        },
        GlyphSprite {
            glyph,
            size_dip: f32::NAN,
            max_scale: 1.,
            blur_sigma_dip: 0.,
            anchor_dip: [20., 36.],
            pen_dip: [0., 0.],
            axes: [1., 0., 0., 1.],
            color: [255, 255, 255, 255],
            sweep: [1.0, 0.0, 0.0, 0.0],
        },
        GlyphSprite {
            glyph,
            size_dip: 24.,
            max_scale: -1.,
            blur_sigma_dip: 0.,
            anchor_dip: [20., 36.],
            pen_dip: [0., 0.],
            axes: [1., 0., 0., 1.],
            color: [255, 255, 255, 255],
            sweep: [1.0, 0.0, 0.0, 0.0],
        },
        GlyphSprite {
            glyph,
            size_dip: 24.,
            max_scale: 1.,
            blur_sigma_dip: f32::NAN,
            anchor_dip: [20., 36.],
            pen_dip: [0., 0.],
            axes: [1., 0., 0., 1.],
            color: [255, 255, 255, 0],
            sweep: [1.0, 0.0, 0.0, 0.0],
        },
    ];
    let glyph_target = offscreen::try_target(&device, [64, 48]).expect("glyph_target");
    let mut empty_glyph_frame = Frame::new(96, Duration::ZERO);
    empty_glyph_frame.glyph_sprites(&[]);
    empty_glyph_frame.glyph_sprites(&bad_sprites);
    let empty_glyph_rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &glyph_target,
        &empty_glyph_frame,
        &mut fonts,
    );
    assert!(empty_glyph_rgba.iter().all(|&b| b == 0));

    let valid_sprites = [GlyphSprite {
        glyph,
        size_dip: 24.,
        max_scale: 1.,
        blur_sigma_dip: 0.,
        anchor_dip: [20., 36.],
        pen_dip: [0., 0.],
        axes: [1., 0., 0., 1.],
        color: [255, 255, 255, 255],
        sweep: [1.0, 0.0, 0.0, 0.0],
    }];
    let mut valid_frame = Frame::new(96, Duration::ZERO);
    valid_frame.glyph_sprites(&valid_sprites);
    valid_frame.quad(Rect::new(44., 12., 14., 14.), 0., [60, 200, 100, 255]);
    let valid_rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &glyph_target,
        &valid_frame,
        &mut fonts,
    );
    assert_premultiplied(&valid_rgba);
    let mut glyph_pixels = 0usize;
    for y in 0..48 {
        for x in 0..42 {
            if pixel(&valid_rgba, 64, x, y)[3] > 128 {
                glyph_pixels += 1;
            }
        }
    }
    assert!(
        glyph_pixels > 10,
        "expected visible glyph pixels, got {glyph_pixels}"
    );
    assert_eq!(pixel(&valid_rgba, 64, 51, 19), [60, 200, 100, 255]);

    assert!(
        af_render::block_on(scope.pop()).is_none(),
        "unexpected wgpu validation error on malformed resource recovery"
    );
}

#[test]
fn custom_wgsl_compile_failure_returns_diagnostic_and_keeps_previous_effect() {
    let (device, queue) = headless_device();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).expect("renderer");
    let mut fonts = af_render::new_font_system();
    let mut surface = SurfaceState::new();
    let target = offscreen::try_target(&device, [32, 32]).expect("target");

    let valid = af_render::block_on(ShaderEffect::compile(
        &device,
        "fn effect(uv: vec2f, color: vec4f) -> vec4f { return vec4f(af.params.rgb * color.a, color.a); }",
    ))
    .expect("valid WGSL effect");

    let err = af_render::block_on(ShaderEffect::compile(
        &device,
        "fn effect(uv: vec2f, color: vec4f) -> vec4f { return missing_symbol; }",
    ))
    .expect_err("invalid WGSL must return error");
    assert!(!err.trim().is_empty(), "expected non-empty WGSL diagnostic");

    let render_with_params = |renderer: &mut Renderer,
                              surface: &mut SurfaceState,
                              fonts: &mut FontSystem,
                              params: [f32; 4]| {
        let mut content = Frame::new(96, Duration::ZERO);
        content.quad(Rect::new(0., 0., 32., 32.), 0., [255, 255, 255, 255]);
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.effect(
            Layer::new(Rect::new(0., 0., 32., 32.)),
            content,
            None,
            Effect::Wgsl {
                source: EffectSource::Layer,
                program: valid.clone(),
                params,
            },
        );
        render_surface(renderer, surface, &device, &queue, &target, &frame, fonts)
    };

    // 非有限参数按 0 清洗，且编译失败后旧有效 ShaderEffect 仍可正常渲染。
    let sanitized = render_with_params(
        &mut renderer,
        &mut surface,
        &mut fonts,
        [f32::NAN, 1.0, 0.5, 1.0],
    );
    let p0 = pixel(&sanitized, 32, 16, 16);
    assert!(
        p0[0] == 0 && p0[1] >= 250 && p0[2] >= 120 && p0[3] == 255,
        "got {p0:?}"
    );

    let tinted = render_with_params(
        &mut renderer,
        &mut surface,
        &mut fonts,
        [1.0, 0.0, 0.25, 1.0],
    );
    let p1 = pixel(&tinted, 32, 16, 16);
    assert!(
        p1[0] >= 250 && p1[1] == 0 && p1[2] >= 60 && p1[3] == 255,
        "got {p1:?}"
    );

    assert!(
        af_render::block_on(scope.pop()).is_none(),
        "unexpected wgpu validation error after WGSL compile failure"
    );
}

#[test]
fn wgsl_with_data_passes_layer_px_and_sanitizes_extra_uniforms() {
    let (device, queue) = headless_device();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).expect("renderer");
    let mut fonts = af_render::new_font_system();
    let mut surface = SurfaceState::new();
    let target = offscreen::try_target(&device, [64, 48]).expect("target");

    let shader = af_render::block_on(ShaderEffect::compile(
        &device,
        "fn effect(uv: vec2f, color: vec4f) -> vec4f {
            let local = (uv * af.size_px - af.layer_px.xy) / max(af.layer_px.zw, vec2f(1.0));
            if local.x < 0.0 || local.x > 1.0 || local.y < 0.0 || local.y > 1.0 {
                return vec4f(0.0);
            }
            let c = select(af.extra[0].rgb, af.extra[5].rgb, local.x >= 0.5);
            return vec4f(c, 1.0);
        }",
    ))
    .expect("compile WgslWithData shader");

    let mut frame = Frame::new(96, Duration::ZERO);
    let layer_rect = Rect::new(10., 8., 40., 24.);
    let mut extra = [[0.0_f32; 4]; 6];
    extra[0] = [f32::NAN, 1.0, 0.25, 1.0];
    extra[5] = [1.0, 0.5, f32::INFINITY, 1.0];
    frame.effect(
        Layer::new(layer_rect),
        Frame::new(96, Duration::ZERO),
        None,
        Effect::WgslWithData {
            source: EffectSource::Layer,
            program: shader,
            params: [0.0; 4],
            extra,
        },
    );

    let rgba = render_surface(
        &mut renderer,
        &mut surface,
        &device,
        &queue,
        &target,
        &frame,
        &mut fonts,
    );
    // 左半部：extra[0] = [0 (NaN sanitized), 1.0, 0.25]
    let left = pixel(&rgba, 64, 18, 20);
    assert!(
        left[0] == 0 && left[1] >= 250 && (60..=68).contains(&left[2]) && left[3] == 255,
        "unexpected left pixel: {left:?}"
    );
    // 右半部：extra[5] = [1.0, 0.5, 0 (Inf sanitized)]
    let right = pixel(&rgba, 64, 42, 20);
    assert!(
        right[0] >= 250 && (122..=132).contains(&right[1]) && right[2] == 0 && right[3] == 255,
        "unexpected right pixel: {right:?}"
    );
    // 图层外应保持透明。
    assert_eq!(pixel(&rgba, 64, 2, 2)[3], 0);

    assert!(
        af_render::block_on(scope.pop()).is_none(),
        "unexpected wgpu validation error for WgslWithData"
    );
}
