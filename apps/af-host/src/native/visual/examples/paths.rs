use std::time::Duration;

use af_render::{FillOptions, Frame, LineCap, LineJoin, Mesh, Path, Rect, StrokeOptions};

use super::label;

pub(super) struct Assets {
    fill: Mesh,
    stroke: Mesh,
    dashed: Mesh,
}

impl Assets {
    pub(super) fn new() -> Result<Self, String> {
        let mut p = Path::builder();
        p.begin([15., 144.].into());
        p.cubic_bezier_to([20., 15.].into(), [155., 25.].into(), [168., 110.].into());
        p.line_to([82., 178.].into());
        p.line_to([150., 228.].into());
        p.line_to([32., 228.].into());
        p.close();
        let path = p.build();
        let stroke = StrokeOptions::default()
            .with_line_width(8.)
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round);
        Ok(Self {
            fill: Mesh::fill(&path, &FillOptions::default())?,
            stroke: Mesh::stroke(&path, &stroke)?,
            dashed: Mesh::dashed_stroke(
                &path,
                &stroke.with_line_cap(LineCap::Square),
                &[22., 11., 4., 11.],
                -9.,
            )?,
        })
    }
}

pub(super) fn frame(dpi: u32, time: Duration, assets: &Assets) -> Frame<'_> {
    let mut frame = Frame::new(dpi, time);
    frame.quad(Rect::new(0., 0., 720., 480.), 0., [13, 21, 42, 255]);
    label(&mut frame, "Paths", Rect::new(26., 22., 640., 37.), 28.);
    for (i, (title, mesh, color)) in [
        ("Bézier fill", &assets.fill, [109, 226, 211, 255]),
        ("Round stroke", &assets.stroke, [149, 162, 255, 255]),
        ("Square dash", &assets.dashed, [252, 145, 185, 255]),
    ]
    .into_iter()
    .enumerate()
    {
        let x = 26. + 225. * i as f32;
        frame.quad(Rect::new(x, 92., 206., 305.), 18., [33, 45, 74, 255]);
        frame.mesh(mesh, [x + 18., 103.], color);
        label(&mut frame, title, Rect::new(x + 17., 360., 175., 30.), 17.);
    }
    frame
}
