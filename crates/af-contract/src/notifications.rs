use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub source_id: String,
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub source_name: String,
    #[serde(default)]
    pub artwork_available: bool,
}

impl Track {
    pub fn identity(&self) -> (String, String) {
        (
            self.source_id.trim().to_uppercase(),
            self.title.trim().to_uppercase(),
        )
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Show,
    Update,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    BottomLeft,
    TopLeft,
    TopCenter,
    TopRight,
    BottomCenter,
    BottomRight,
}

impl Anchor {
    pub const ALL: [Self; 6] = [
        Self::BottomLeft,
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::BottomCenter,
        Self::BottomRight,
    ];
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x_px: f64,
    pub y_px: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Monitor {
    pub id: String,
    pub work_area_px: crate::input::Rect,
    pub dpi_x: u32,
    pub dpi_y: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Notice {
    pub media_sequence: u64,
    pub session_key: String,
    pub generation: u64,
    pub intent: Intent,
    pub track: Track,
    pub monitor: Monitor,
    pub anchor: Anchor,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Status {
    pub enabled: bool,
    pub settings: crate::settings::NotificationSettings,
    pub latest: Option<Notice>,
}
