use std::time::Duration;

use af_render::{Effect, Frame, Gradient, Layer, Paint, Rect};

use super::{Controls, label};

const HELP: [&str; 4] = [
    "拖动或方向键移动 · PgUp / PgDn 缩放 · Space 效果 · F8 局部重绘",
    "拖曳或方向鍵移動 · PgUp / PgDn 縮放 · Space 效果 · F8 局部重繪",
    "Drag / arrows move · PgUp / PgDn resize · Space effects · F8 damage redraw",
    "Kéo / phím mũi tên di chuyển · PgUp / PgDn đổi cỡ · Space hiệu ứng · F8 vẽ lại",
];

pub(super) fn frame(dpi: u32, time: Duration, controls: &Controls) -> Frame<'static> {
    let mut frame = Frame::new(dpi, time);
    frame.quad(Rect::new(0., 0., 720., 480.), 0., [20, 27, 51, 255]);
    label(
        &mut frame,
        "BackdropEffects",
        Rect::new(26., 19., 660., 37.),
        27.,
    );
    let stops = Gradient {
        colors: [
            [55, 70, 204, 255],
            [107, 235, 193, 255],
            [234, 112, 167, 255],
        ],
        middle: 0.54,
    };
    for i in 0..14 {
        let x = 20. + (i * 52) as f32;
        let y = 92. + (i * 31 % 249) as f32;
        frame.quad(
            Rect::new(x, y, 31., 94.),
            15.,
            Paint::Linear {
                from: [0., 0.],
                to: [1., 1.],
                stops,
            },
        );
    }
    frame.ellipse(Rect::new(277., 100., 183., 183.), [249, 155, 112, 255]);
    for (index, bounds) in controls.glass.into_iter().enumerate() {
        let mut glass = Frame::new(dpi, time);
        let caption = ["28 DIP", "12 DIP"][index];
        let border = if controls.selected == index {
            [190, 247, 235, 255]
        } else {
            [194, 214, 255, 150]
        };
        glass.quad(
            bounds,
            25.,
            Paint::Outline {
                color: border,
                width_dip: 1.5,
            },
        );
        label(
            &mut glass,
            caption,
            Rect::new(bounds.x + 21., bounds.y + 18., bounds.w - 42., 28.),
            20.,
        );
        if controls.enabled {
            frame.effect(
                Layer::new(bounds),
                glass,
                None,
                Effect::Glass {
                    radius_dip: [28., 12.][index],
                    corner_dip: 25.,
                    tint: [[37, 67, 119, 110], [78, 31, 89, 122]][index],
                },
            );
        } else {
            frame.quad(bounds, 25., [39, 48, 75, 255]);
            frame.layer(Layer::new(bounds), glass, None);
        }
    }
    label(
        &mut frame,
        HELP[super::super::system_locale()],
        Rect::new(27., 447., 666., 25.),
        14.,
    );
    frame
}
