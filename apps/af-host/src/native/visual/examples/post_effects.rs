use std::time::Duration;

use af_render::{Effect, EffectSource, Frame, Gradient, Layer, Paint, Rect};

use super::{Controls, label};

const HELP: [&str; 4] = [
    "Tab 切换取样层 · ← / → 强度 · Space 开关 · F12 保存 PNG",
    "Tab 切換取樣層 · ← / → 強度 · Space 開關 · F12 儲存 PNG",
    "Tab switches input · ← / → strength · Space toggles · F12 saves PNG",
    "Tab đổi lớp · ← / → mức · Space bật/tắt · F12 lưu PNG",
];

pub(super) fn frame(dpi: u32, time: Duration, controls: &Controls) -> Frame<'_> {
    let mut frame = scene(dpi, time, controls);
    label(
        &mut frame,
        "PostEffects",
        Rect::new(25., 21., 660., 36.),
        27.,
    );
    label(
        &mut frame,
        HELP[super::super::system_locale()],
        Rect::new(25., 444., 665., 24.),
        14.,
    );
    frame
}

pub(super) fn scene(dpi: u32, time: Duration, controls: &Controls) -> Frame<'_> {
    let mut frame = Frame::new(dpi, time);
    frame.quad(Rect::new(0., 0., 720., 480.), 0., [14, 20, 41, 255]);
    let region = Rect::new(177., 119., 426., 249.);
    let spectrum = Gradient {
        colors: [
            [76, 112, 239, 255],
            [88, 237, 209, 255],
            [247, 109, 173, 255],
        ],
        middle: 0.46,
    };
    for n in 0..14 {
        let x = 38. + 48. * n as f32;
        frame.quad(
            Rect::new(x, 89. + (n * 47 % 113) as f32, 24., 216.),
            12.,
            Paint::Linear {
                from: [0., 0.],
                to: [1., 1.],
                stops: spectrum,
            },
        );
    }
    let mut shapes = Frame::new(dpi, time);
    shapes.ellipse(Rect::new(279., 163., 145., 145.), [239, 163, 119, 255]);
    shapes.quad(Rect::new(381., 211., 145., 87.), 21., [110, 235, 209, 255]);
    if controls.enabled
        && let Some(program) = &controls.shader
    {
        frame.effect(
            Layer::new(region),
            shapes,
            None,
            Effect::Wgsl {
                source: controls.shader_source,
                program: program.clone(),
                params: [controls.intensity / 4., 0., 0., 0.],
            },
        );
    } else {
        frame.layer(Layer::new(region), shapes, None);
    }
    frame.quad(
        region,
        0.,
        Paint::Outline {
            color: [187, 215, 255, 222],
            width_dip: 1.8,
        },
    );
    label(
        &mut frame,
        match controls.shader_source {
            EffectSource::Layer => "Input · Layer",
            EffectSource::Backdrop => "Input · Backdrop",
        },
        Rect::new(26., 390., 265., 27.),
        17.,
    );
    label(
        &mut frame,
        &controls.shader_status,
        Rect::new(282., 390., 420., 27.),
        14.,
    );
    frame
}
