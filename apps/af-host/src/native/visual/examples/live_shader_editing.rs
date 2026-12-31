use std::time::Duration;

use af_render::{Frame, Rect};

use super::{Controls, label, post_effects};

const HELP: [&str; 4] = [
    "保存本地 WGSL 即重载 · Tab 切换输入 · ← / → 强度 · F12 PNG",
    "儲存本機 WGSL 即重載 · Tab 切換輸入 · ← / → 強度 · F12 PNG",
    "Save WGSL to reload · Tab changes input · ← / → strength · F12 PNG",
    "Lưu WGSL để tải lại · Tab đổi lớp · ← / → mức · F12 PNG",
];

pub(super) fn frame(dpi: u32, time: Duration, controls: &Controls) -> Frame<'_> {
    let mut frame = post_effects::scene(dpi, time, controls);
    label(
        &mut frame,
        "LiveShaderEditing",
        Rect::new(25., 21., 660., 36.),
        27.,
    );
    label(
        &mut frame,
        HELP[super::super::system_locale()],
        Rect::new(25., 444., 675., 25.),
        14.,
    );
    frame
}
