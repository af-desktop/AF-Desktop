//! 固定 DPI、路径、SVG、位图和透明混合对照。可选参数为 PNG 路径。
use std::{path::PathBuf, time::Duration};

use af_render::{
    Blend, Effect, EffectSource, FillOptions, FontFamily, FontSystem, Frame, Gradient,
    GradientPosition, GradientStop, Label, Layer, Mesh, Paint, Path, Rect, Renderer, ShaderEffect,
    Shape, StrokeOptions, SurfaceState, TextAlign, TextSpec, offscreen,
};

fn main() -> Result<(), String> {
    let mut instance = wgpu::InstanceDescriptor::new_without_display_handle();
    instance.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(instance);
    let adapter = af_render::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())?;
    let (device, queue) = af_render::block_on(adapter.request_device(&Default::default()))
        .map_err(|e| e.to_string())?;
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT)?;
    let mut fonts = af_render::new_font_system();
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" width="32" height="32">
        <defs>
          <linearGradient id="paint"><stop stop-color="#32a8f3"/><stop offset="1" stop-color="#77fdcd"/></linearGradient>
          <clipPath id="cut"><path d="M0 0h16v32H0z"/></clipPath>
        </defs>
        <rect width="32" height="32" fill="url(#paint)" opacity="0.75" clip-path="url(#cut)"/>
        </svg>"##;
    let icon = renderer.svg(&device, &queue, [48, 48], svg)?;
    let sprite = renderer.image(&device, &queue, [2, 1], &[255, 92, 32, 255, 0, 255, 0, 0])?;
    let mut path = Path::builder();
    path.begin([2., 16.].into());
    path.cubic_bezier_to([2., -2.].into(), [30., -2.].into(), [30., 16.].into());
    path.cubic_bezier_to([30., 34.].into(), [2., 34.].into(), [2., 16.].into());
    path.close();
    let path = path.build();
    let fill = Mesh::fill(&path, &FillOptions::default())?;
    let stroke = Mesh::stroke(&path, &StrokeOptions::default().with_line_width(1.5))?;
    let mut frame = Frame::new(144, Duration::from_millis(125));
    frame.quad(Rect::new(8., 8., 38., 32.), 0., [255, 0, 0, 128]);
    frame.clip(Some(Rect::new(22., 14., 36., 19.)));
    frame.quad(Rect::new(14., 8., 46., 32.), 0., [0, 0, 255, 128]);
    frame.clip(None);
    frame.mesh(&fill, [63., 8.], [93, 255, 177, 160]);
    frame.mesh(&stroke, [63., 8.], [210, 254, 238, 255]);
    frame.quad(Rect::new(103., 8., 32., 32.), 0., Paint::Image(&icon));
    frame.quad(Rect::new(143., 8., 32., 32.), 6., Paint::Image(&sprite));
    frame.quad(
        Rect::new(8., 54., 167., 18.),
        6.,
        Paint::Linear {
            from: [0., 0.],
            to: [1., 0.],
            stops: Gradient {
                colors: [
                    [11, 47, 115, 255],
                    [47, 152, 222, 255],
                    [104, 231, 181, 255],
                ],
                middle: 0.45,
            },
        },
    );
    frame.text(Label {
        text: "星光 · 星輝 · Hi · Chào 🌈",
        bounds: Rect::new(12., 55., 158., 17.),
        size: 12.,
        color: [250, 250, 255, 255],
        bold: true,
    });
    let size = [281, 122];
    let target = offscreen::try_target(&device, size)?;
    let draw = renderer.encode(&device, &queue, &target, &frame, &mut fonts)?;
    let mut pixels = offscreen::read(&device, &queue, &target, draw)?;
    let pixel = |x: f32, y: f32| {
        let index = 4 * ((x * 1.5) as usize + (y * 1.5) as usize * size[0] as usize);
        <[u8; 4]>::try_from(&pixels[index..index + 4]).unwrap()
    };
    let samples = [
        ("clear", pixel(4., 3.), [0, 0, 0, 0], 0),
        ("red outside scissor", pixel(19., 20.), [128, 0, 0, 128], 2),
        (
            "linear red-blue over",
            pixel(28., 20.),
            [117, 0, 160, 192],
            3,
        ),
        ("blue inside scissor", pixel(51., 25.), [0, 0, 128, 128], 2),
        ("Bézier fill", pixel(79., 24.), [58, 160, 111, 160], 2),
        ("Bézier stroke", pixel(65., 24.), [210, 254, 238, 255], 2),
        (
            "SVG gradient and opacity",
            pixel(107., 20.),
            [44, 134, 177, 191],
            4,
        ),
        ("SVG clip", pixel(127., 24.), [0, 0, 0, 0], 0),
        (
            "transparent image border",
            pixel(173., 20.),
            [0, 0, 0, 0],
            0,
        ),
    ];
    for (label, actual, expected, tolerance) in samples {
        if !actual
            .into_iter()
            .zip(expected)
            .all(|(a, b)| a.abs_diff(b) <= tolerance)
        {
            return Err(format!(
                "{label}: {actual:?}, expected {expected:?} ±{tolerance}"
            ));
        }
    }
    // 独立验证相同输入重复绘制，避免把上一帧颜色或裁剪泄漏到新帧。
    let second = renderer.encode(&device, &queue, &target, &frame, &mut fonts)?;
    if pixels != offscreen::read(&device, &queue, &target, second)? {
        return Err("identical frame produced different output".into());
    }
    let layer_points = verify_layers(&mut renderer, &device, &queue, &mut fonts)?;
    let effect_points = verify_effects(&mut renderer, &device, &queue, &mut fonts)?;
    let graphics_points = verify_graphics(&mut renderer, &device, &queue, &mut fonts)?;
    let shader_points = verify_shader(&mut renderer, &device, &queue, &mut fonts)?;
    let batch_a2_points =
        verify_surfaces_mesh_and_typography(&mut renderer, &device, &queue, &mut fonts)?;
    verify_redraw(&mut renderer, &device, &queue, &mut fonts)?;
    if let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        offscreen::unpremultiply(&mut pixels);
        image::save_buffer(path, &pixels, size[0], size[1], image::ColorType::Rgba8)
            .map_err(|e| e.to_string())?;
    }
    let info = adapter.get_info();
    println!(
        "{} ({:?}), {} × {}, {} DPI, {} sample points and pixel-identical redraws passed",
        info.name,
        info.backend,
        size[0],
        size[1],
        frame.dpi,
        samples.len()
            + layer_points
            + effect_points
            + graphics_points
            + shader_points
            + batch_a2_points
    );
    Ok(())
}

fn verify_redraw(
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<(), String> {
    let remote_sample = af_render::block_on(ShaderEffect::compile(
        device,
        "fn effect(uv: vec2f, color: vec4f) -> vec4f {
            return textureLoad(af_texture, vec2i(57, 35), 0);
        }",
    ))?;
    let scene = |position: Option<Rect>, with_shader: bool| {
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.quad(Rect::new(0., 0., 168., 104.), 0., [9, 16, 31, 255]);
        for i in 0..17 {
            frame.quad(
                Rect::new(10. * i as f32, 0., 3., 104.),
                0.,
                [47, 75, 164, 255],
            );
        }
        if let Some(bounds) = position {
            let mut source = Frame::new(96, Duration::ZERO);
            source.ellipse(bounds, [250, 190, 90, 210]);
            let halo = Rect::new(bounds.x - 4., bounds.y - 4., bounds.w + 8., bounds.h + 8.);
            frame.effect(
                Layer::new(halo),
                source,
                None,
                Effect::Bloom {
                    source: EffectSource::Layer,
                    radius_dip: 3.,
                    threshold: 0.26,
                    intensity: 2.,
                },
            );
        }
        for bounds in [Rect::new(32., 15., 52., 45.), Rect::new(68., 29., 52., 47.)] {
            frame.effect(
                Layer::new(bounds),
                Frame::new(96, Duration::ZERO),
                None,
                Effect::Glass {
                    radius_dip: 3.,
                    corner_dip: 12.,
                    tint: [65, 105, 135, 64],
                },
            );
        }
        if with_shader {
            frame.effect(
                Layer::new(Rect::new(127., 36., 18., 24.)),
                Frame::new(96, Duration::ZERO),
                None,
                Effect::Wgsl {
                    source: EffectSource::Backdrop,
                    program: remote_sample.clone(),
                    params: [0.; 4],
                },
            );
        }
        frame
    };
    let target = offscreen::try_target(device, [168, 104])?;
    let old = Rect::new(52., 30., 14., 14.);
    let moved = Rect::new(70., 37., 14., 14.);
    for with_shader in [false, true] {
        let draw = renderer.encode(
            device,
            queue,
            &target,
            &scene(Some(old), with_shader),
            fonts,
        )?;
        let _ = offscreen::read(device, queue, &target, draw)?;
        for (shape, changed) in [(Some(moved), old.union(moved)), (None, moved)] {
            let mut frame = scene(shape, with_shader && shape.is_some());
            frame.damage(changed);
            let draw = renderer.encode(device, queue, &target, &frame, fonts)?;
            let partial = offscreen::read(device, queue, &target, draw)?;
            if renderer.stats().full_redraw {
                return Err("damage fixture did not take the partial path".into());
            }
            let draw = renderer.encode(
                device,
                queue,
                &target,
                &scene(shape, with_shader && shape.is_some()),
                fonts,
            )?;
            let full = offscreen::read(device, queue, &target, draw)?;
            if partial != full {
                let i = partial
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(full.as_chunks::<4>().0)
                    .position(|(a, b)| a != b)
                    .unwrap();
                return Err(format!(
                    "damage differs from full redraw at ({}, {}): {:?} != {:?}",
                    i % 168,
                    i / 168,
                    &partial[i * 4..i * 4 + 4],
                    &full[i * 4..i * 4 + 4]
                ));
            }
        }
    }
    Ok(())
}

fn verify_shader(
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<usize, String> {
    let program = af_render::block_on(ShaderEffect::compile(
        device,
        "
        fn effect(uv: vec2f, color: vec4f) -> vec4f {
            let amount = clamp(af.params.x + af.time + (af.dpi - 96.0) / 96.0, 0.0, 1.0);
            return mix(color, color.bgra, amount);
        }",
    ))?;
    if af_render::block_on(ShaderEffect::compile(device, "fn effect(")).is_ok() {
        return Err("invalid WGSL passed validation".into());
    }
    if af_render::block_on(ShaderEffect::compile(
        device,
        "fn effect(uv: vec2f, c: vec4f) -> f32 { return c.a; }",
    ))
    .is_ok()
    {
        return Err("WGSL with incompatible signature passed validation".into());
    }
    let time = Duration::from_millis(250);
    let mut frame = Frame::new(96, time);
    let left = Rect::new(0., 0., 8., 8.);
    let right = Rect::new(8., 0., 8., 8.);
    let mut content = Frame::new(96, time);
    content.quad(left, 0., [255, 0, 0, 128]);
    frame.effect(
        Layer::new(left),
        content,
        None,
        Effect::Wgsl {
            source: EffectSource::Layer,
            program: program.clone(),
            params: [0.75, 0., 0., 0.],
        },
    );
    frame.quad(right, 0., [255, 0, 0, 128]);
    frame.effect(
        Layer::new(right),
        Frame::new(96, time),
        None,
        Effect::Wgsl {
            source: EffectSource::Backdrop,
            program,
            params: [0.75, 0., 0., 0.],
        },
    );
    let target = offscreen::try_target(device, [16, 8])?;
    let draw = renderer.encode(device, queue, &target, &frame, fonts)?;
    let rgba = offscreen::read(device, queue, &target, draw)?;
    for x in [4, 12] {
        let i = (x + 4 * 16) * 4;
        if rgba[i..i + 4] != [0, 0, 128, 128] {
            return Err(format!("WGSL source at {x}: {:?}", &rgba[i..i + 4]));
        }
    }
    Ok(2)
}

fn verify_graphics(
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<usize, String> {
    let ramp = renderer.gradient(
        device,
        queue,
        &[
            GradientStop {
                at: 0.,
                color: [255, 0, 0, 255],
            },
            GradientStop {
                at: 0.25,
                color: [255, 255, 0, 255],
            },
            GradientStop {
                at: 0.65,
                color: [0, 255, 0, 255],
            },
            GradientStop {
                at: 1.,
                color: [0, 0, 255, 255],
            },
        ],
    )?;
    let paint = Paint::Ramp {
        ramp: &ramp,
        position: GradientPosition::Linear {
            from: [0., 0.],
            to: [1., 0.],
        },
        dither: false,
    };
    let mut route = Path::builder();
    route.begin([3., 27.].into());
    route.line_to([45., 27.].into());
    route.end(false);
    let dashed = Mesh::dashed_stroke(
        &route.build(),
        &StrokeOptions::default().with_line_width(4.),
        &[5., 6.],
        0.,
    )?;
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24">
      <mask id="m" maskUnits="userSpaceOnUse"><rect width="12" height="24" fill="#fff"/></mask>
      <rect width="24" height="24" fill="#41e9ba" mask="url(#m)"/></svg>"##;
    let _ = renderer.svg(device, queue, [24, 24], svg)?;
    let icon = renderer.svg(device, queue, [24, 24], svg)?;
    let mut frame = Frame::new(96, Duration::ZERO);
    frame.shape(
        Rect::new(0., 0., 20., 20.),
        Shape::Ring { width_dip: 4. },
        [255; 4],
    );
    frame.shape(
        Rect::new(24., 0., 20., 20.),
        Shape::Arc {
            width_dip: 4.,
            start: 0.,
            sweep: 2.8,
            round: false,
        },
        [255; 4],
    );
    frame.shape(
        Rect::new(48., 0., 20., 20.),
        Shape::Superellipse { exponent: 4. },
        paint,
    );
    frame.mesh_paint(&dashed, [0., 0.], paint);
    frame.quad(Rect::new(48., 22., 24., 24.), 0., Paint::Image(&icon));
    frame.text_paint(
        Label {
            text: "AF",
            bounds: Rect::new(0., 35., 44., 19.),
            size: 15.,
            color: [255; 4],
            bold: true,
        },
        paint,
    );
    let target = offscreen::try_target(device, [72, 56])?;
    let draw = renderer.encode(device, queue, &target, &frame, fonts)?;
    let rgba = offscreen::read(device, queue, &target, draw)?;
    let pixel = |x: usize, y: usize| {
        let i = (x + y * 72) * 4;
        &rgba[i..i + 4]
    };
    let tests = [
        (
            "ring keeps a hole",
            pixel(10, 10)[3] == 0 && pixel(18, 10)[3] > 200,
        ),
        (
            "arc direction",
            pixel(34, 1)[3] == 0 && pixel(34, 18)[3] > 200,
        ),
        (
            "superellipse takes a ramp",
            pixel(50, 10)[0] > 230 && pixel(65, 10)[2] > 130,
        ),
        (
            "dashes keep the gap",
            pixel(5, 27)[3] == 255 && pixel(11, 27)[3] == 0 && pixel(15, 27)[3] == 255,
        ),
        (
            "SVG alpha mask",
            pixel(53, 32)[3] == 255 && pixel(66, 32)[3] == 0,
        ),
        (
            "gradient is clipped to glyph coverage",
            pixel(0, 35)[3] == 0 && (37..53).any(|y| (2..24).any(|x| pixel(x, y)[3] > 90)),
        ),
    ];
    for (name, passed) in tests {
        if !passed {
            return Err(format!("graphics fixture failed: {name}"));
        }
    }
    Ok(tests.len())
}

fn verify_effects(
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<usize, String> {
    let mut frame = Frame::new(96, Duration::ZERO);
    frame.quad(Rect::new(0., 0., 64., 40.), 0., [0, 0, 0, 255]);
    frame.quad(Rect::new(16., 0., 16., 20.), 0., [255, 255, 255, 255]);
    frame.effect(
        Layer::new(Rect::new(4., 3., 24., 12.)),
        Frame::new(96, Duration::ZERO),
        None,
        Effect::Glass {
            radius_dip: 8.,
            corner_dip: 5.,
            tint: [0; 4],
        },
    );
    frame.quad(Rect::new(19., 6., 3., 3.), 0., [255, 0, 0, 255]);
    let mut emitters = Frame::new(96, Duration::ZERO);
    emitters.quad(Rect::new(42., 17., 5., 5.), 0., [255; 4]);
    emitters.quad(Rect::new(52., 26., 5., 5.), 0., [80, 80, 80, 255]);
    frame.effect(
        Layer::new(Rect::new(34., 7., 30., 31.)),
        emitters,
        None,
        Effect::Bloom {
            source: EffectSource::Layer,
            radius_dip: 5.,
            threshold: 0.5,
            intensity: 2.,
        },
    );
    let target = offscreen::try_target(device, [64, 40])?;
    let draw = renderer.encode(device, queue, &target, &frame, fonts)?;
    let rgba = offscreen::read(device, queue, &target, draw)?;
    let pixel = |x: usize, y: usize| {
        let index = (x + y * 64) * 4;
        &rgba[index..index + 4]
    };
    let tests = [
        (
            "blur crosses the lower edge",
            pixel(14, 10)[0] > 70 && pixel(14, 10)[0] < 200,
        ),
        ("glass is clipped", pixel(14, 2) == [0, 0, 0, 255]),
        ("foreground is sharp", pixel(20, 7) == [255, 0, 0, 255]),
        ("Bloom lights an adjacent pixel", pixel(41, 19)[0] > 35),
        (
            "threshold excludes dim objects",
            pixel(51, 28) == [0, 0, 0, 255],
        ),
        (
            "effect bounds contain the result",
            pixel(33, 19) == [0, 0, 0, 255],
        ),
    ];
    for (name, passed) in tests {
        if !passed {
            return Err(format!("effect fixture failed: {name}"));
        }
    }
    Ok(tests.len())
}

fn verify_layers(
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<usize, String> {
    let mut frame = Frame::new(96, Duration::ZERO);
    let cases = [
        (
            Blend::Over,
            [0, 255, 0, 255],
            [255, 0, 0, 128],
            [188, 187, 0, 255],
        ),
        (
            Blend::Replace,
            [0, 255, 0, 255],
            [0, 0, 255, 128],
            [0, 0, 128, 128],
        ),
        (
            Blend::Add,
            [0, 255, 0, 255],
            [255, 0, 0, 255],
            [255, 255, 0, 255],
        ),
        (
            Blend::Subtract,
            [255, 255, 0, 255],
            [255, 0, 0, 255],
            [0, 255, 0, 255],
        ),
        (
            Blend::Multiply,
            [255, 255, 0, 255],
            [255, 0, 255, 255],
            [255, 0, 0, 255],
        ),
        (
            Blend::MaskAdd,
            [0, 0, 255, 128],
            [255, 0, 0, 128],
            [0, 0, 192, 192],
        ),
        (
            Blend::MaskRemove,
            [0, 0, 255, 192],
            [255, 0, 0, 64],
            [0, 0, 128, 128],
        ),
        (
            Blend::MaskMultiply,
            [0, 0, 255, 128],
            [255, 0, 0, 128],
            [0, 0, 64, 64],
        ),
    ];
    for (index, (blend, dst, src, _)) in cases.into_iter().enumerate() {
        let bounds = Rect::new(index as f32 * 4., 0., 4., 4.);
        frame.quad(bounds, 0., dst);
        let mut child = Frame::new(96, Duration::ZERO);
        child.quad(bounds, 0., src);
        frame.layer(
            Layer {
                blend,
                ..Layer::new(bounds)
            },
            child,
            None,
        );
    }
    let bounds = Rect::new(0., 5., 8., 3.);
    let mut group = Frame::new(96, Duration::ZERO);
    group.quad(bounds, 0., [255, 0, 0, 255]);
    let mut nested = Frame::new(96, Duration::ZERO);
    nested.quad(Rect::new(2., 5., 6., 3.), 0., [0, 255, 0, 255]);
    group.layer(Layer::new(bounds), nested, None);
    let mut mask = Frame::new(96, Duration::ZERO);
    mask.quad(Rect::new(3., 5., 5., 3.), 0., [255, 255, 255, 128]);
    frame.clip(Some(Rect::new(0., 0., 6., 8.)));
    frame.layer(
        Layer {
            opacity: 0.5,
            ..Layer::new(bounds)
        },
        group,
        Some(mask),
    );
    let target = offscreen::try_target(device, [32, 8])?;
    let draw = renderer.encode(device, queue, &target, &frame, fonts)?;
    let pixels = offscreen::read(device, queue, &target, draw)?;
    let expected = cases
        .into_iter()
        .enumerate()
        .map(|(i, (_, _, _, rgba))| (i * 4 + 2, 2, rgba))
        .chain([(1, 6, [0; 4]), (4, 6, [0, 64, 0, 64]), (6, 6, [0; 4])]);
    let mut points = 0;
    for (x, y, rgba) in expected {
        let offset = (x + y * 32) * 4;
        let actual = &pixels[offset..offset + 4];
        if !actual.iter().zip(rgba).all(|(a, b)| a.abs_diff(b) <= 2) {
            return Err(format!("layer ({x}, {y}): {actual:?}, expected {rgba:?}"));
        }
        points += 1;
    }
    Ok(points)
}

fn verify_surfaces_mesh_and_typography(
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<usize, String> {
    // 1. 两个相同物理尺寸的 SurfaceState 共享单个 Renderer 交替局部重绘，零串帧污染。
    let size = [96, 64];
    let target_a = offscreen::try_target(device, size)?;
    let target_b = offscreen::try_target(device, size)?;
    let mut surface_a = SurfaceState::new();
    let mut surface_b = SurfaceState::new();
    let card_scene = |bg: [u8; 4], stripe: [u8; 4], dot: Rect| {
        let mut frame = Frame::new(96, Duration::ZERO);
        frame.quad(Rect::new(0., 0., 96., 64.), 0., bg);
        for i in 0..8 {
            frame.quad(Rect::new(i as f32 * 12., 0., 4., 64.), 0., stripe);
        }
        frame.effect(
            Layer::new(Rect::new(12., 10., 72., 44.)),
            Frame::new(96, Duration::ZERO),
            None,
            Effect::Glass {
                radius_dip: 3.,
                corner_dip: 8.,
                tint: [255, 255, 255, 36],
            },
        );
        frame.ellipse(dot, [250, 240, 120, 255]);
        frame
    };
    let dot_a0 = Rect::new(16., 24., 12., 12.);
    let dot_a1 = Rect::new(30., 24., 12., 12.);
    let dot_b0 = Rect::new(66., 24., 12., 12.);
    let dot_b1 = Rect::new(52., 24., 12., 12.);

    let enc = renderer.encode_surface(
        &mut surface_a,
        device,
        queue,
        &target_a,
        &card_scene([140, 24, 36, 255], [210, 68, 82, 255], dot_a0),
        fonts,
    )?;
    let _ = offscreen::read(device, queue, &target_a, enc)?;

    let enc = renderer.encode_surface(
        &mut surface_b,
        device,
        queue,
        &target_b,
        &card_scene([18, 48, 142, 255], [46, 118, 224, 255], dot_b0),
        fonts,
    )?;
    let _ = offscreen::read(device, queue, &target_b, enc)?;

    let mut next_a = card_scene([140, 24, 36, 255], [210, 68, 82, 255], dot_a1);
    next_a.damage(dot_a0.union(dot_a1));
    let enc = renderer.encode_surface(&mut surface_a, device, queue, &target_a, &next_a, fonts)?;
    let partial_a = offscreen::read(device, queue, &target_a, enc)?;
    if surface_a.stats().full_redraw {
        return Err("surface_a did not take partial redraw path".into());
    }

    let mut next_b = card_scene([18, 48, 142, 255], [46, 118, 224, 255], dot_b1);
    next_b.damage(dot_b0.union(dot_b1));
    let enc = renderer.encode_surface(&mut surface_b, device, queue, &target_b, &next_b, fonts)?;
    let partial_b = offscreen::read(device, queue, &target_b, enc)?;
    if surface_b.stats().full_redraw {
        return Err("surface_b did not take partial redraw path".into());
    }

    let mut fresh_a = SurfaceState::new();
    let enc = renderer.encode_surface(
        &mut fresh_a,
        device,
        queue,
        &target_a,
        &card_scene([140, 24, 36, 255], [210, 68, 82, 255], dot_a1),
        fonts,
    )?;
    let full_a = offscreen::read(device, queue, &target_a, enc)?;
    if partial_a != full_a {
        return Err("cross-surface pixel bleed detected on surface_a".into());
    }

    let mut fresh_b = SurfaceState::new();
    let enc = renderer.encode_surface(
        &mut fresh_b,
        device,
        queue,
        &target_b,
        &card_scene([18, 48, 142, 255], [46, 118, 224, 255], dot_b1),
        fonts,
    )?;
    let full_b = offscreen::read(device, queue, &target_b, enc)?;
    if partial_b != full_b {
        return Err("cross-surface pixel bleed detected on surface_b".into());
    }

    // 2. Command::Mesh 搭配 Paint::Backdrop 采样有效像素，无除零或 NaN。
    let backdrop = renderer.image(device, queue, [2, 2], &[40, 180, 240, 255].repeat(4))?;
    let mut builder = Path::builder();
    builder.begin([4., 4.].into());
    builder.line_to([28., 4.].into());
    builder.line_to([28., 28.].into());
    builder.line_to([4., 28.].into());
    builder.close();
    let mesh = Mesh::fill(&builder.build(), &FillOptions::default())?;
    let backdrop_paint = Paint::Backdrop {
        source: &backdrop,
        tint: [255, 255, 255, 64],
        blur_dip: 2.0,
    };
    let mut mesh_frame = Frame::new(96, Duration::ZERO);
    mesh_frame.mesh_paint(&mesh, [0., 0.], backdrop_paint);
    mesh_frame.quad(Rect::new(32., 4., 24., 24.), 0., backdrop_paint);
    let mesh_target = offscreen::try_target(device, [64, 32])?;
    let enc = renderer.encode(device, queue, &mesh_target, &mesh_frame, fonts)?;
    let mesh_rgba = offscreen::read(device, queue, &mesh_target, enc)?;
    let mesh_px = &mesh_rgba[(16 + 16 * 64) * 4..(16 + 16 * 64) * 4 + 4];
    let quad_px = &mesh_rgba[(44 + 16 * 64) * 4..(44 + 16 * 64) * 4 + 4];
    if mesh_px[3] != 255
        || !mesh_px
            .iter()
            .zip(quad_px)
            .all(|(a, b)| a.abs_diff(*b) <= 2)
    {
        return Err(format!(
            "Mesh Backdrop pixel {mesh_px:?} did not match reference Quad {quad_px:?}"
        ));
    }

    // 3. TextSpec 等宽字体与居中/右对齐在 bounds.w 内准确落位。
    let mut typo_frame = Frame::new(96, Duration::ZERO);
    for (row, align) in [TextAlign::Left, TextAlign::Center, TextAlign::Right]
        .into_iter()
        .enumerate()
    {
        typo_frame.text_spec(TextSpec {
            text: "05:00",
            bounds: Rect::new(0., 4. + row as f32 * 32., 180., 28.),
            size_dip: 18.,
            line_height_dip: Some(22.),
            color: [255, 255, 255, 255],
            weight: 700,
            family: FontFamily::Monospace,
            align,
        });
    }
    let typo_target = offscreen::try_target(device, [180, 104])?;
    let enc = renderer.encode(device, queue, &typo_target, &typo_frame, fonts)?;
    let typo_rgba = offscreen::read(device, queue, &typo_target, enc)?;
    let row_span = |y_start: usize, y_end: usize| -> Option<(usize, usize)> {
        let mut min_x = usize::MAX;
        let mut max_x = 0usize;
        for y in y_start..y_end {
            for x in 0..180 {
                if typo_rgba[(x + y * 180) * 4 + 3] > 32 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        (min_x <= max_x).then_some((min_x, max_x))
    };
    let (l_min, l_max) = row_span(4, 32).ok_or("missing left-aligned monospace glyphs")?;
    let (c_min, c_max) = row_span(36, 64).ok_or("missing center-aligned monospace glyphs")?;
    let (r_min, r_max) = row_span(68, 96).ok_or("missing right-aligned monospace glyphs")?;
    let center_mid = (c_min + c_max) as f32 * 0.5;
    if !(l_min < 20 && l_max < 95 && (center_mid - 90.0).abs() <= 6.0 && r_min > 85 && r_max > 160)
    {
        return Err(format!(
            "unexpected TextSpec alignment spans: left=({l_min},{l_max}), center=({c_min},{c_max}), right=({r_min},{r_max})"
        ));
    }

    Ok(6)
}
