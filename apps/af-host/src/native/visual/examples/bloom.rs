use std::time::Duration;

use af_render::{Effect, EffectSource, Frame, Layer, Rect};

use super::{Controls, label};

const HELP: [&str; 4] = [
    "← / → 阈值 · ↑ / ↓ 强度 · Space 切换",
    "← / → 閾值 · ↑ / ↓ 強度 · Space 切換",
    "← / → threshold · ↑ / ↓ intensity · Space toggles",
    "← / → ngưỡng · ↑ / ↓ cường độ · Space bật/tắt",
];

pub(super) fn frame(dpi: u32, time: Duration, controls: &Controls) -> Frame<'static> {
    let bounds = Rect::new(0., 0., 720., 480.);
    let mut frame = Frame::new(dpi, time);
    frame.quad(bounds, 0., [14, 19, 39, 255]);
    label(&mut frame, "Bloom", Rect::new(26., 19., 660., 37.), 27.);
    let scene = Rect::new(18., 70., 686., 307.);
    let mut shapes = Frame::new(dpi, time);
    for (n, color) in [
        [86, 112, 183, 255],
        [92, 164, 232, 255],
        [129, 243, 218, 255],
        [255, 168, 124, 255],
        [255, 235, 222, 255],
    ]
    .into_iter()
    .enumerate()
    {
        let x = 84. + n as f32 * 119.;
        shapes.ellipse(Rect::new(x, 169., 64., 64.), color);
        shapes.quad(Rect::new(x + 23., 251., 18., 39.), 8., color);
    }
    if controls.enabled {
        frame.effect(
            Layer::new(scene),
            shapes,
            None,
            Effect::Bloom {
                source: EffectSource::Layer,
                radius_dip: 30.,
                threshold: controls.threshold,
                intensity: controls.intensity,
            },
        );
    } else {
        frame.layer(Layer::new(scene), shapes, None);
    }
    for (y, fraction) in [(380., controls.threshold), (399., controls.intensity / 4.)] {
        frame.quad(Rect::new(27., y, 250., 5.), 2.5, [50, 62, 92, 255]);
        frame.quad(
            Rect::new(27., y, 250. * fraction, 5.),
            2.5,
            [128, 243, 218, 255],
        );
    }
    label(
        &mut frame,
        HELP[super::super::system_locale()],
        Rect::new(27., 444., 665., 25.),
        14.,
    );
    frame
}
