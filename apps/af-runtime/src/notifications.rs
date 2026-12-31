//! 曲目通知触发、显示器选择与工作区定位策略。

use af_contract::notifications::{Anchor, Intent, Point, Track};
use serde::{Deserialize, Serialize};

#[cfg(windows)]
pub(crate) mod live;

/// IDs from the same Windows monitor enumeration used for fixed notifications.
#[cfg(windows)]
pub fn display_ids() -> Vec<String> {
    live::monitors()
        .into_iter()
        .filter_map(live::monitor_info)
        .map(|info| live::monitor_id(&info))
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub track: Option<Track>,
    pub playing: bool,
    pub enabled: bool,
    #[serde(default)]
    pub fullscreen: bool,
    #[serde(default)]
    pub show_when_fullscreen: bool,
}

#[derive(Default)]
pub struct TrackChange {
    current: Option<(String, String)>,
    pending: bool,
    presented: Option<Track>,
}

impl TrackChange {
    /// 首个有效曲目只建基线。暂停切曲等待首次播放，信息补全只更新已显示内容。
    pub fn observe(&mut self, input: Observation) -> Option<Intent> {
        self.observe_with(
            input.track,
            input.playing,
            input.enabled,
            input.show_when_fullscreen,
            || input.fullscreen,
        )
    }

    pub(crate) fn observe_with(
        &mut self,
        track: Option<Track>,
        playing: bool,
        enabled: bool,
        show_when_fullscreen: bool,
        fullscreen: impl FnOnce() -> bool,
    ) -> Option<Intent> {
        if !enabled {
            self.presented = None;
        }
        let Some(track) = track.filter(|track| !track.title.trim().is_empty()) else {
            self.presented = None;
            return None;
        };
        let key = track.identity();
        if self.current.as_ref() != Some(&key) {
            self.pending = self.current.replace(key).is_some();
            self.presented = None;
        }
        if self.pending && playing {
            self.pending = false;
            if enabled && (show_when_fullscreen || !fullscreen()) {
                self.presented = Some(track);
                return Some(Intent::Show);
            }
            return None;
        }
        if self
            .presented
            .as_ref()
            .is_some_and(|previous| *previous != track)
        {
            self.presented = Some(track);
            return Some(Intent::Update);
        }
        None
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Display {
    pub id: String,
    #[serde(default)]
    pub primary: bool,
}

/// 固定模式省略前台 ID，前台模式依次回退到固定、主屏与首屏。
pub fn display_id<'a>(
    displays: &'a [Display],
    foreground_id: Option<&str>,
    fixed_id: Option<&str>,
) -> Option<&'a str> {
    let find = |id: &str| {
        displays
            .iter()
            .find(|display| !id.trim().is_empty() && display.id.eq_ignore_ascii_case(id))
    };
    foreground_id
        .and_then(find)
        .or_else(|| fixed_id.and_then(find))
        .or_else(|| displays.iter().find(|display| display.primary))
        .or_else(|| displays.first())
        .map(|display| display.id.as_str())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub left_px: i32,
    pub top_px: i32,
    pub right_px: i32,
    pub bottom_px: i32,
    pub width_dip: f64,
    pub height_dip: f64,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub margin_px: f64,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub anchor: Anchor,
    pub offset: Point,
}

impl Layout {
    /// 从工作区和目标屏 DPI 得出窗口左上角，结果为物理像素。
    pub fn position(&self, anchor: Anchor, offset: Point) -> Option<Point> {
        let [left, top, right, bottom] =
            [self.left_px, self.top_px, self.right_px, self.bottom_px].map(f64::from);
        if right <= left || bottom <= top {
            return None;
        }
        let width = pixels(self.width_dip, self.dpi_x);
        let height = pixels(self.height_dip, self.dpi_y);
        let margin = finite(self.margin_px).max(0.0);
        let min_x = left + margin.min(right - left);
        let min_y = top + margin.min(bottom - top);
        let max_x = (right - margin - width).max(min_x);
        let max_y = (bottom - margin - height).max(min_y);
        let x = match anchor {
            Anchor::TopCenter | Anchor::BottomCenter => left + (right - left - width) / 2.0,
            Anchor::TopRight | Anchor::BottomRight => max_x,
            Anchor::TopLeft | Anchor::BottomLeft => min_x,
        };
        let y = match anchor {
            Anchor::TopLeft | Anchor::TopCenter | Anchor::TopRight => min_y,
            Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight => max_y,
        };
        Some(Point {
            x_px: (x + finite(offset.x_px)).clamp(min_x, max_x),
            y_px: (y + finite(offset.y_px)).clamp(min_y, max_y),
        })
    }

    /// 把工作区内落点保存成最近锚点及其相对偏移。
    pub fn resolve_drag(&self, top_left: Point, snap_px: f64) -> Option<Placement> {
        let origin = self.position(Anchor::TopLeft, Point::default())?;
        let point = self.position(Anchor::TopLeft, difference(top_left, origin))?;
        let (anchor, offset, distance) = Anchor::ALL
            .into_iter()
            .filter_map(|anchor| {
                let position = self.position(anchor, Point::default())?;
                let offset = difference(point, position);
                Some((anchor, offset, offset.x_px.hypot(offset.y_px)))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))?;
        let snapped = snap_px.is_finite() && distance <= snap_px.max(0.0);
        Some(Placement {
            anchor,
            offset: if snapped { Point::default() } else { offset },
        })
    }
}

fn difference(a: Point, b: Point) -> Point {
    Point {
        x_px: a.x_px - b.x_px,
        y_px: a.y_px - b.y_px,
    }
}

fn pixels(dip: f64, dpi: u32) -> f64 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    (finite(dip).max(0.0) * (f64::from(dpi) / 96.0)).ceil()
}

fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}
