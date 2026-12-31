use std::time::Duration;

use af_render::{Frame, Image, Paint, Rect, Shape};

use super::{Canvas, label};

const MARK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128">
 <defs><mask id="cut" maskUnits="userSpaceOnUse" x="0" y="0" width="128" height="128">
 <rect width="128" height="128" fill="#fff"/><circle cx="83" cy="43" r="30" fill="#000"/></mask></defs>
 <circle cx="64" cy="64" r="52" fill="#71efcc" mask="url(#cut)"/>
 <path fill="#6a8aff" d="M45 87l32-58 17 22-27 53z"/></svg>"##;

pub(super) struct Assets {
    icon: Image,
    bitmap: Image,
}

impl Assets {
    pub(super) fn new((renderer, device, queue): Canvas<'_>, dpi: u32) -> Result<Self, String> {
        let pixels = (128. * dpi as f32 / 96.).round() as u32;
        let tile = [
            [172, 140, 248, 255],
            [78, 239, 198, 255],
            [33, 56, 94, 255],
            [85, 126, 242, 255],
        ];
        let data: Vec<_> = (0..16)
            .flat_map(|i| tile[(i / 4 + i % 4 * 3) % tile.len()])
            .collect();
        Ok(Self {
            icon: renderer.svg(device, queue, [pixels, pixels], MARK)?,
            bitmap: renderer.image(device, queue, [4, 4], &data)?,
        })
    }
}

const HELP: [&str; 4] = [
    "拖动 / 方向键移动超椭圆 · Del 移除 · Enter 恢复 · F8 切换局部重绘",
    "拖曳 / 方向鍵移動超橢圓 · Del 移除 · Enter 恢復 · F8 切換局部重繪",
    "Drag / arrows move the superellipse · Del removes · Enter restores · F8 toggles damage redraw",
    "Kéo / phím mũi tên di chuyển · Del xóa · Enter phục hồi · F8 đổi chế độ vẽ",
];

pub(super) fn frame(dpi: u32, time: Duration, moving: Option<Rect>, assets: &Assets) -> Frame<'_> {
    let mut frame = Frame::new(dpi, time);
    frame.quad(Rect::new(0., 0., 720., 480.), 0., [15, 22, 42, 255]);
    label(&mut frame, "Showcase", Rect::new(26., 19., 620., 40.), 28.);
    for (index, (caption, shape, color)) in [
        ("Ring", Shape::Ring { width_dip: 17. }, [123, 241, 217, 255]),
        (
            "Arc",
            Shape::Arc {
                width_dip: 18.,
                start: -std::f32::consts::FRAC_PI_2,
                sweep: 4.4,
                round: true,
            },
            [112, 150, 255, 255],
        ),
        (
            "Superellipse",
            Shape::Superellipse { exponent: 4.2 },
            [237, 135, 191, 255],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let x = 36. + 226. * index as f32;
        frame.quad(Rect::new(x, 75., 198., 173.), 18., [35, 46, 76, 255]);
        if index < 2 {
            frame.shape(Rect::new(x + 47., 91., 104., 104.), shape, color);
        }
        label(
            &mut frame,
            caption,
            Rect::new(x + 16., 211., 180., 25.),
            16.,
        );
    }
    label(&mut frame, "SVG mask", Rect::new(46., 276., 185., 25.), 16.);
    label(&mut frame, "Bitmap", Rect::new(250., 276., 185., 25.), 16.);
    frame.quad(
        Rect::new(45., 313., 112., 112.),
        15.,
        Paint::Image(&assets.icon),
    );
    frame.quad(
        Rect::new(253., 313., 112., 112.),
        15.,
        Paint::Image(&assets.bitmap),
    );
    label(
        &mut frame,
        "星光 · 星輝",
        Rect::new(433., 323., 250., 35.),
        24.,
    );
    label(
        &mut frame,
        "Hello · Chào 🌈",
        Rect::new(433., 367., 250., 42.),
        24.,
    );
    if let Some(bounds) = moving {
        frame.shape(
            bounds,
            Shape::Superellipse { exponent: 4.2 },
            [237, 135, 191, 255],
        );
    }
    label(
        &mut frame,
        HELP[super::super::system_locale()],
        Rect::new(26., 446., 670., 26.),
        13.,
    );
    frame
}
