use std::time::Duration;

use af_render::{Frame, Rect};

pub(super) fn frame(dpi: u32, time: Duration) -> Frame<'static> {
    let mut frame = Frame::new(dpi, time);
    frame.quad(Rect::new(0., 0., 720., 480.), 0., [17, 26, 49, 255]);
    frame.quad(Rect::new(220., 115., 280., 250.), 56., [57, 101, 224, 255]);
    frame.ellipse(Rect::new(285., 165., 150., 150.), [126, 245, 219, 255]);
    frame
}
