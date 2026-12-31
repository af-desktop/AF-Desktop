use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;

use super::super::animations_enabled;
use crate::presentation::Rect;

pub(super) const MOTION: Duration = Duration::from_millis(420);
pub(super) const FRAME: Duration = Duration::from_millis(16);

pub(in crate::native) struct Labels {
    pub window: &'static str,
    pub card: &'static str,
    pub taskbar: &'static str,
    pub help: &'static str,
    pub title: &'static str,
    pub artist: &'static str,
    pub single_line: &'static str,
}

pub(super) const LABELS: [Labels; 4] = [
    Labels {
        window: "AF-Desktop 视觉原型",
        card: "桌面媒体卡片",
        taskbar: "模拟任务栏",
        help: "鼠标拖动 · Tab 选择 · Enter 移动/确认 · 方向键调整 · Esc 取消 · 空格播放 · F2 玻璃",
        title: "潮汐电台",
        artist: "午夜航线",
        single_line: "潮汐电台 · 午夜航线",
    },
    Labels {
        window: "AF-Desktop 視覺原型",
        card: "桌面媒體卡片",
        taskbar: "模擬工作列",
        help: "滑鼠拖曳 · Tab 選擇 · Enter 移動/確認 · 方向鍵調整 · Esc 取消 · 空白鍵播放 · F2 玻璃",
        title: "潮汐電台",
        artist: "午夜航線",
        single_line: "潮汐電台 · 午夜航線",
    },
    Labels {
        window: "AF-Desktop Visual Prototype",
        card: "Desktop media card",
        taskbar: "Simulated taskbar",
        help: "Drag · Tab selects · Enter moves/saves · Arrows adjust · Esc cancels · Space plays · F2 glass",
        title: "Tidal Radio",
        artist: "Midnight Route",
        single_line: "Tidal Radio · Midnight Route",
    },
    Labels {
        window: "Nguyên mẫu giao diện AF-Desktop",
        card: "Thẻ nhạc trên màn hình",
        taskbar: "Thanh tác vụ mô phỏng",
        help: "Kéo · Tab chọn · Enter di chuyển/lưu · Mũi tên chỉnh · Esc hủy · Space phát · F2 đổi kính",
        title: "Đài Thủy Triều",
        artist: "Đường bay đêm",
        single_line: "Đài Thủy Triều · Đường bay đêm",
    },
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::native) enum Variant {
    #[default]
    Default,
    /// A「紧凑简约」
    CompactMinimal,
    /// B「卡片沉浸」
    CardImmersive,
    /// C「环形进度」
    ProgressRing,
    /// R「媒体栏复刻」
    Replica,
}

impl Variant {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "a" => Some(Self::CompactMinimal),
            "b" => Some(Self::CardImmersive),
            "c" => Some(Self::ProgressRing),
            "r" | "replica" => Some(Self::Replica),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::CompactMinimal => "a",
            Self::CardImmersive => "b",
            Self::ProgressRing => "c",
            Self::Replica => "r",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::native) enum CoverProgressStyle {
    #[default]
    None,
    Line,
    Fill,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::native) enum ReplicaSurfaceMode {
    #[default]
    Frosted,
    Transparent,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) struct ReplicaOptions {
    pub has_media: bool,
    pub cover_progress: CoverProgressStyle,
    pub bottom_progress: bool,
    pub blurred_cover_backdrop: bool,
    pub surface_mode: ReplicaSurfaceMode,
    pub progress: f32,
    pub spectrum_bands: usize,
    pub use_cool_cover: bool,
}

impl Default for ReplicaOptions {
    fn default() -> Self {
        Self {
            has_media: true,
            cover_progress: CoverProgressStyle::None,
            bottom_progress: false,
            blurred_cover_backdrop: true,
            surface_mode: ReplicaSurfaceMode::Frosted,
            progress: 0.42,
            spectrum_bands: 14,
            use_cool_cover: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::native) struct Panel {
    pub body: Rect,
    pub compact: bool,
}

impl Panel {
    pub fn play(self, scale: f32) -> Rect {
        let dip = |n: f32| (n * scale).round() as i32;
        let size = if self.compact {
            self.body.h - dip(6.)
        } else {
            dip(44.)
        };
        Rect {
            x: self.body.x + self.body.w - dip(if self.compact { 49. } else { 18. }) - size,
            y: self.body.y
                + if self.compact {
                    (self.body.h - size) / 2
                } else {
                    dip(60.)
                },
            w: size,
            h: size,
        }
    }

    pub(in crate::native) fn contains(self, p: POINT) -> bool {
        let b = self.body;
        let r = b.radius() as f32;
        let dx = (p.x as f32 + 0.5 - (b.x as f32 + b.w as f32 * 0.5)).abs() - b.w as f32 * 0.5 + r;
        let dy = (p.y as f32 + 0.5 - (b.y as f32 + b.h as f32 * 0.5)).abs() - b.h as f32 * 0.5 + r;
        b.contains(p.x, p.y) && dx.max(0.).hypot(dy.max(0.)) <= r
    }
}

pub(in crate::native) struct Scene {
    pub size: (u32, u32),
    pub scale: f32,
    pub panels: [Option<Panel>; 2],
    pub backdrop: bool,
    pub glass: bool,
    pub transparency: bool,
    pub playing: bool,
    pub hover: Option<usize>,
    pub focus: Option<usize>,
    pub phase: f32,
    pub labels: &'static Labels,
    pub contrast: Option<([u8; 3], [u8; 3])>,
    pub variant: Variant,
    pub replica: ReplicaOptions,
}

pub(in crate::native) struct Gesture {
    pub index: usize,
    pub origin: (i32, i32),
    pub kind: GestureKind,
}

pub(in crate::native) enum GestureKind {
    Drag(POINT),
    Play,
    Keyboard,
}

pub(in crate::native) struct Preview {
    pub offsets: [(i32, i32); 2],
    pub gesture: Option<Gesture>,
    pub hover: Option<usize>,
    pub focus: Option<usize>,
    pub playing: bool,
    pub glass: bool,
    pub motion_start: Option<Instant>,
    pub reduced_motion: bool,
    pub cancelled: u64,
    pub moves: u64,
    pub hovers: u64,
}

impl Preview {
    pub(in crate::native) fn new() -> Self {
        Self {
            offsets: [(0, 0); 2],
            gesture: None,
            hover: None,
            focus: None,
            playing: true,
            glass: true,
            motion_start: None,
            reduced_motion: !animations_enabled(),
            cancelled: 0,
            moves: 0,
            hovers: 0,
        }
    }

    pub(in crate::native) fn panels(&self, size: (u32, u32), scale: f32) -> [Panel; 2] {
        let dip = |n: i32| (n as f32 * scale).round() as i32;
        let shape = |index: usize, w: i32, h, x: i32, y: i32, min_y: i32, max_y: i32| {
            let (dx, dy) = self.offsets[index];
            Panel {
                body: Rect {
                    x: (x + dx).clamp(dip(12), (size.0 as i32 - w - dip(12)).max(dip(12))),
                    y: (y + dy).clamp(min_y, max_y.max(min_y)),
                    w,
                    h,
                },
                compact: index == 1,
            }
        };
        let bar_y = size.1 as i32 - dip(50);
        [
            shape(
                0,
                dip(372),
                dip(160),
                dip(136),
                dip(128),
                dip(92),
                bar_y - dip(212),
            ),
            shape(1, dip(270), dip(36), dip(350), bar_y, bar_y, bar_y),
        ]
    }

    pub(in crate::native) fn hit(panels: [Panel; 2], p: POINT) -> Option<usize> {
        panels.iter().rposition(|panel| panel.contains(p))
    }

    pub(super) fn animate(&mut self, now: Instant) {
        self.motion_start = (!self.reduced_motion).then_some(now);
    }

    pub(super) fn phase(&self, now: Instant) -> f32 {
        self.motion_start.map_or(1., |start| {
            (now.duration_since(start).as_secs_f32() / MOTION.as_secs_f32()).min(1.)
        })
    }

    pub(in crate::native) fn cancel(&mut self) -> bool {
        let Some(gesture) = self.gesture.take() else {
            return false;
        };
        self.offsets[gesture.index] = gesture.origin;
        self.cancelled += u64::from(!matches!(gesture.kind, GestureKind::Play));
        true
    }

    pub(in crate::native) fn shift(
        &mut self,
        index: usize,
        delta: (i32, i32),
        size: (u32, u32),
        scale: f32,
    ) {
        let before = self.panels(size, scale)[index].body;
        self.offsets[index].0 += delta.0;
        self.offsets[index].1 += delta.1;
        let after = self.panels(size, scale)[index].body;
        self.offsets[index].0 += after.x - before.x - delta.0;
        self.offsets[index].1 += after.y - before.y - delta.1;
    }
}
