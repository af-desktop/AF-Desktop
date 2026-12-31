//! 从归一化频段投影四种频谱样式的内容区几何。

use serde::{Deserialize, Serialize};

use super::MAX_BANDS;

const BAR_WIDTH_DIP: f64 = 2.0;
const BAR_PITCH_DIP: f64 = 4.0;
const MIN_BAR_HEIGHT_DIP: f64 = 3.0;
const DOT_HEIGHT_DIP: f64 = 2.0;
const DOT_PITCH_DIP: f64 = 3.0;
const WAVEFORM_SEGMENTS_PER_GAP: usize = 6;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    Bars,
    Waveform,
    PixelBars,
    MirroredBars,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub content_height_dip: f64,
    pub sensitivity_percent: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            content_height_dip: 26.0,
            sensitivity_percent: 100,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Point {
    pub x_dip: f64,
    pub y_dip: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Rectangle {
    pub x_dip: f64,
    pub y_dip: f64,
    pub width_dip: f64,
    pub height_dip: f64,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", content = "elements", rename_all = "snake_case")]
pub enum Shape {
    Rectangles(Vec<Rectangle>),
    Outline(Vec<Point>),
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Layout {
    pub width_dip: f64,
    pub height_dip: f64,
    pub shape: Shape,
}

/// 计算相对内容区左上角的几何。样式使用同一份已归一化的频段。
pub fn layout(style: Style, bands: &[f32], settings: Settings) -> Layout {
    let bands = &bands[..bands.len().min(MAX_BANDS)];
    let height = if settings.content_height_dip.is_finite() {
        ((settings.content_height_dip / 2.0).round() * 2.0).clamp(14.0, 34.0)
    } else {
        Settings::default().content_height_dip
    };
    let sensitivity = (f64::from(settings.sensitivity_percent) / 10.0)
        .round()
        .clamp(1.0, 40.0)
        / 10.0;
    let mut levels = [0.0; MAX_BANDS];
    let levels = &mut levels[..bands.len()];
    for (level, &band) in levels.iter_mut().zip(bands) {
        *level = if band.is_finite() {
            (f64::from(band) * sensitivity).clamp(0.0, 1.0)
        } else {
            0.0
        };
    }
    let width = bands.len() as f64 * BAR_WIDTH_DIP
        + bands.len().saturating_sub(1) as f64 * (BAR_PITCH_DIP - BAR_WIDTH_DIP);
    let shape = match style {
        Style::Waveform => Shape::Outline(waveform(levels, width, height)),
        Style::PixelBars => Shape::Rectangles(pixel_bars(levels, height)),
        Style::Bars | Style::MirroredBars => {
            Shape::Rectangles(bars(levels, height, style == Style::MirroredBars))
        }
    };
    Layout {
        width_dip: width,
        height_dip: height,
        shape,
    }
}

fn bars(levels: &[f64], height: f64, mirrored: bool) -> Vec<Rectangle> {
    levels
        .iter()
        .enumerate()
        .map(|(index, &level)| {
            let bar_height = MIN_BAR_HEIGHT_DIP + level * (height - MIN_BAR_HEIGHT_DIP);
            let remaining = height - bar_height;
            Rectangle {
                x_dip: index as f64 * BAR_PITCH_DIP,
                y_dip: if mirrored { remaining / 2.0 } else { remaining },
                width_dip: BAR_WIDTH_DIP,
                height_dip: bar_height,
            }
        })
        .collect()
}

fn pixel_bars(levels: &[f64], height: f64) -> Vec<Rectangle> {
    let dot_gap = DOT_PITCH_DIP - DOT_HEIGHT_DIP;
    let count = ((height + dot_gap) / DOT_PITCH_DIP).floor() as usize;
    let column_height = count as f64 * DOT_PITCH_DIP - dot_gap;
    let top = (height - column_height) / 2.0;
    let mut rectangles = Vec::with_capacity(levels.len() * count);
    for (column, &level) in levels.iter().enumerate() {
        let lit = ((level * count as f64).round() as usize).clamp(1, count);
        for dot in 0..lit {
            rectangles.push(Rectangle {
                x_dip: column as f64 * BAR_PITCH_DIP,
                y_dip: top + (count - 1 - dot) as f64 * DOT_PITCH_DIP,
                width_dip: BAR_WIDTH_DIP,
                height_dip: DOT_HEIGHT_DIP,
            });
        }
    }
    rectangles
}

fn waveform(levels: &[f64], width: f64, height: f64) -> Vec<Point> {
    if levels.len() < 2 {
        return Vec::new();
    }
    let last = levels.len() - 1;
    let segments = WAVEFORM_SEGMENTS_PER_GAP * last;
    let centre = height / 2.0;
    let max_amplitude = (height - 1.0) / 2.0;
    let mut outline = vec![
        Point {
            x_dip: 0.0,
            y_dip: 0.0
        };
        2 * (segments + 1)
    ];
    for index in 0..=segments {
        let segment = (index / WAVEFORM_SEGMENTS_PER_GAP).min(last - 1);
        let fraction =
            (index - segment * WAVEFORM_SEGMENTS_PER_GAP) as f64 / WAVEFORM_SEGMENTS_PER_GAP as f64;
        let amplitude = catmull_rom(
            levels[segment.saturating_sub(1)],
            levels[segment],
            levels[segment + 1],
            levels[(segment + 2).min(last)],
            fraction,
        )
        .clamp(0.0, 1.0)
            * max_amplitude;
        let x_dip = width * index as f64 / segments as f64;
        let opposite = outline.len() - 1 - index;
        outline[index] = Point {
            x_dip,
            y_dip: centre - amplitude,
        };
        outline[opposite] = Point {
            x_dip,
            y_dip: centre + amplitude,
        };
    }
    outline
}

fn catmull_rom(before: f64, from: f64, to: f64, after: f64, t: f64) -> f64 {
    let linear = to - before;
    let quadratic = 2.0 * before - 5.0 * from + 4.0 * to - after;
    let cubic = -before + 3.0 * from - 3.0 * to + after;
    from + 0.5 * t * (linear + t * (quadratic + t * cubic))
}

#[cfg(test)]
mod tests;
