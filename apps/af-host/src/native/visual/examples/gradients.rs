use std::time::Duration;

use af_render::{
    FillOptions, Frame, GradientPosition, GradientRamp, GradientStop, Label, Mesh, Paint, Path,
    Rect,
};

use super::{Canvas, label};

pub(super) struct Assets {
    ramp: GradientRamp,
    mesh: Mesh,
}

impl Assets {
    pub(super) fn new((renderer, device, queue): Canvas<'_>) -> Result<Self, String> {
        let stops = [
            GradientStop {
                at: 0.,
                color: [99, 102, 249, 255],
            },
            GradientStop {
                at: 0.25,
                color: [61, 193, 241, 255],
            },
            GradientStop {
                at: 0.54,
                color: [124, 243, 177, 255],
            },
            GradientStop {
                at: 0.77,
                color: [253, 190, 139, 255],
            },
            GradientStop {
                at: 1.,
                color: [235, 117, 192, 255],
            },
        ];
        let mut p = Path::builder();
        p.begin([4., 81.].into());
        p.cubic_bezier_to([34., 15.].into(), [82., 0.].into(), [121., 56.].into());
        p.cubic_bezier_to([146., 97.].into(), [179., 56.].into(), [202., 31.].into());
        p.cubic_bezier_to([202., 120.].into(), [45., 172.].into(), [4., 81.].into());
        p.close();
        Ok(Self {
            ramp: renderer.gradient(device, queue, &stops)?,
            mesh: Mesh::fill(&p.build(), &FillOptions::default())?,
        })
    }
}

pub(super) fn frame(dpi: u32, time: Duration, dither: bool, assets: &Assets) -> Frame<'_> {
    let mut frame = Frame::new(dpi, time);
    frame.quad(Rect::new(0., 0., 720., 480.), 0., [15, 23, 46, 255]);
    label(&mut frame, "Gradients", Rect::new(26., 22., 620., 39.), 28.);
    let linear = Paint::Ramp {
        ramp: &assets.ramp,
        position: GradientPosition::Linear {
            from: [0., 0.],
            to: [1., 0.],
        },
        dither,
    };
    frame.quad(Rect::new(31., 87., 657., 37.), 18., linear);
    frame.ellipse(
        Rect::new(69., 168., 192., 192.),
        Paint::Ramp {
            ramp: &assets.ramp,
            position: GradientPosition::Radial {
                center: [0.43, 0.40],
                radii: [0.55; 2],
            },
            dither,
        },
    );
    frame.mesh_paint(&assets.mesh, [334., 194.], linear);
    frame.text_paint(
        Label {
            text: "星光 · Spectrum · Cầu vồng",
            bounds: Rect::new(30., 395., 642., 55.),
            size: 36.,
            color: [255; 4],
            bold: true,
        },
        linear,
    );
    label(
        &mut frame,
        if dither {
            "Space · Dither ON"
        } else {
            "Space · Dither OFF"
        },
        Rect::new(30., 451., 655., 24.),
        14.,
    );
    frame
}
