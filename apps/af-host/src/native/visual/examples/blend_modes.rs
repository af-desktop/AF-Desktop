use std::time::Duration;

use af_render::{Blend, Frame, Layer, Rect};

use super::label;

pub(super) fn frame(dpi: u32, time: Duration) -> Frame<'static> {
    let mut frame = Frame::new(dpi, time);
    frame.quad(Rect::new(0., 0., 720., 480.), 0., [14, 21, 39, 255]);
    label(
        &mut frame,
        "BlendModes",
        Rect::new(24., 16., 660., 36.),
        26.,
    );
    for (index, (name, blend, opacity)) in [
        ("Over", Blend::Over, 1.),
        ("Replace", Blend::Replace, 1.),
        ("Add", Blend::Add, 1.),
        ("Subtract", Blend::Subtract, 1.),
        ("Multiply", Blend::Multiply, 1.),
        ("Group opacity", Blend::Over, 0.5),
        ("Alpha mask", Blend::Over, 1.),
        ("Mask remove", Blend::MaskRemove, 1.),
    ]
    .into_iter()
    .enumerate()
    {
        let x = 24. + 174. * (index % 4) as f32;
        let y = 65. + 200. * (index / 4) as f32;
        let panel = Rect::new(x, y, 150., 174.);
        frame.quad(panel, 15., [41, 52, 80, 255]);
        let region = Rect::new(x + 8., y + 8., 134., 118.);
        frame.ellipse(Rect::new(x + 30., y + 22., 80., 80.), [96, 110, 246, 255]);
        let mut shapes = Frame::new(dpi, time);
        shapes.ellipse(Rect::new(x + 60., y + 30., 65., 65.), [76, 238, 209, 238]);
        shapes.ellipse(Rect::new(x + 29., y + 57., 58., 58.), [244, 126, 185, 239]);
        let mask = (index == 6).then(|| {
            let mut mask = Frame::new(dpi, time);
            mask.ellipse(Rect::new(x + 45., y + 32., 70., 70.), [255; 4]);
            mask
        });
        frame.layer(
            Layer {
                bounds: region,
                blend,
                opacity,
            },
            shapes,
            mask,
        );
        label(
            &mut frame,
            name,
            Rect::new(x + 12., y + 132., 129., 23.),
            15.,
        );
    }
    frame
}
