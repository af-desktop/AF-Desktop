use glyphon::{
    Attrs, Buffer, Cache, Color, ColorMode, Family, FontSystem, Metrics, Resolution, Shaping,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
    cosmic_text::{Align, Ellipsize, EllipsizeHeightLimit},
};

use crate::{FontFamily, TextAlign, TextSpec};

#[derive(Clone, Debug, PartialEq, Eq)]
enum CachedFamily {
    SansSerif,
    Monospace,
    Named(String),
}

#[derive(Clone, PartialEq)]
struct RunLayout {
    size: f32,
    line_height: f32,
    width: f32,
    height: f32,
    weight: u16,
    align: TextAlign,
}

struct Run {
    renderer: TextRenderer,
    buffer: Buffer,
    content: String,
    family: CachedFamily,
    layout: Option<RunLayout>,
}

const SWASH_RESET_INTERVAL: u32 = 120;
const RUN_POOL_SHRINK_FRAMES: u32 = 30;
const MIN_RETAINED_RUNS: usize = 4;
const RETAINED_RUN_CONTENT_SHRINK_THRESHOLD: usize = 256;
const RETAINED_RUN_CONTENT_CAPACITY: usize = 64;

pub(crate) struct Text {
    viewport: Viewport,
    viewport_size: [u32; 2],
    atlas: TextAtlas,
    swash: SwashCache,
    runs: Vec<Run>,
    used: usize,
    end_count: u32,
    idle_run_frames: u32,
}

impl Text {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let cache = Cache::new(device);
        Self {
            viewport: Viewport::new(device, &cache),
            viewport_size: [0, 0],
            atlas: TextAtlas::with_color_mode(device, queue, &cache, format, ColorMode::Web),
            swash: SwashCache::new(),
            runs: Vec::new(),
            used: 0,
            end_count: 0,
            idle_run_frames: 0,
        }
    }

    pub fn begin(&mut self, queue: &wgpu::Queue, [width, height]: [u32; 2]) {
        self.used = 0;
        self.viewport_size = [width, height];
        self.viewport.update(queue, Resolution { width, height });
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        fonts: &mut FontSystem,
        spec: TextSpec<'_>,
        scale: f32,
    ) -> Result<usize, String> {
        let index = self.used;
        self.used += 1;
        if index == self.runs.len() {
            self.runs.push(Run {
                // 每个有序文字命令拥有自己的 glyphon 顶点缓冲和图集共享。
                renderer: TextRenderer::new(&mut self.atlas, device, Default::default(), None),
                buffer: Buffer::new_empty(Metrics::new(12., 15.)),
                content: String::new(),
                family: CachedFamily::SansSerif,
                layout: None,
            });
        }
        let run = &mut self.runs[index];
        let r = spec.bounds;
        let size = (spec.size_dip * scale).max(f32::EPSILON);
        let width = r.w * scale;
        let height = r.h * scale;
        let line_height_dip = spec.line_height_dip.unwrap_or(spec.size_dip * 1.18);
        let line_height = (line_height_dip * scale).max(size).max(f32::EPSILON);
        let buffer_height = height.max(line_height);
        let layout = RunLayout {
            size,
            line_height,
            width,
            height: buffer_height,
            weight: spec.weight,
            align: spec.align,
        };
        if run.layout.as_ref() != Some(&layout)
            || !family_matches(&run.family, spec.family)
            || run.content != spec.text
        {
            run.buffer.set_metrics_and_size(
                Metrics::new(size, line_height),
                Some(width),
                Some(buffer_height),
            );
            run.buffer.set_wrap(Wrap::None);
            run.buffer
                .set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
            let family = match spec.family {
                FontFamily::SansSerif => Family::SansSerif,
                FontFamily::Monospace => Family::Monospace,
                FontFamily::Named(name) => Family::Name(name),
            };
            crate::ensure_fonts_for_text(fonts, spec.family, spec.text);
            crate::ensure_fonts_for_weight(fonts, spec.weight, spec.text);
            let resolved_weight =
                crate::resolve_shaping_weight(fonts, spec.family, spec.text, spec.weight);
            let attrs = Attrs::new().family(family).weight(Weight(resolved_weight));
            let align = match spec.align {
                TextAlign::Left => Align::Left,
                TextAlign::Center => Align::Center,
                TextAlign::Right => Align::Right,
            };
            run.buffer
                .set_text(spec.text, &attrs, Shaping::Advanced, Some(align));
            for line in &mut run.buffer.lines {
                line.set_align(Some(align));
            }
            run.buffer.shape_until_scroll(fonts, false);
            if crate::supplement_missing_glyphs(fonts, &run.buffer) {
                for line in &mut run.buffer.lines {
                    line.reset_shaping();
                }
                run.buffer.shape_until_scroll(fonts, false);
                crate::record_uncovered_glyphs(&run.buffer);
            }
            crate::note_shape_run_and_maybe_trim(fonts);
            run.content.clear();
            run.content.push_str(spec.text);
            run.family = match spec.family {
                FontFamily::SansSerif => CachedFamily::SansSerif,
                FontFamily::Monospace => CachedFamily::Monospace,
                FontFamily::Named(name) => CachedFamily::Named(name.to_owned()),
            };
            run.layout = Some(layout);
        }
        let [red, green, blue, alpha] = spec.color;
        let left = (r.x * scale).round();
        let top = if line_height > height {
            (r.y * scale + (height - line_height) * 0.5).round()
        } else {
            (r.y * scale).round()
        };
        let right = ((r.x + r.w) * scale).round().max(left);
        let bottom = ((r.y + r.h) * scale).round().max(top);
        let v_pad = (size * 0.35).ceil().max(4.0) as i32;
        run.renderer
            .prepare(
                device,
                queue,
                fonts,
                &mut self.atlas,
                &self.viewport,
                [TextArea {
                    buffer: &run.buffer,
                    left,
                    top,
                    scale: 1.,
                    bounds: TextBounds {
                        left: left as i32,
                        top: (top as i32 - v_pad).max(0),
                        right: right as i32,
                        bottom: (bottom as i32 + v_pad).min(self.viewport_size[1] as i32),
                    },
                    default_color: Color::rgba(red, green, blue, alpha),
                    custom_glyphs: &[],
                }],
                &mut self.swash,
            )
            .map_err(|e| e.to_string())?;
        Ok(index)
    }

    pub fn draw(&self, index: usize, pass: &mut wgpu::RenderPass<'_>) -> Result<(), String> {
        self.runs[index]
            .renderer
            .render(&self.atlas, &self.viewport, pass)
            .map_err(|e| e.to_string())
    }

    pub fn trim_on_track_change(&mut self) {
        self.swash = SwashCache::new();
        self.end_count = 0;
        self.idle_run_frames = 0;
        self.runs.truncate(MIN_RETAINED_RUNS);
        self.runs.shrink_to(MIN_RETAINED_RUNS);
        self.used = self.used.min(self.runs.len());
        for run in &mut self.runs {
            if trim_oversized_run_content(&mut run.content, &mut run.layout) {
                run.buffer = Buffer::new_empty(Metrics::new(12., 15.));
            }
        }
        self.atlas.trim();
    }

    pub fn end(&mut self) {
        self.atlas.trim();
        self.end_count = self.end_count.wrapping_add(1);
        if self.end_count >= SWASH_RESET_INTERVAL {
            self.swash = SwashCache::new();
            self.end_count = 0;
        }
        if self.runs.len() > MIN_RETAINED_RUNS && self.used < self.runs.len() {
            self.idle_run_frames = self.idle_run_frames.saturating_add(1);
            if self.idle_run_frames >= RUN_POOL_SHRINK_FRAMES {
                self.runs.truncate(self.used.max(MIN_RETAINED_RUNS));
                self.idle_run_frames = 0;
            }
        } else {
            self.idle_run_frames = 0;
        }
    }
}

fn trim_oversized_run_content(content: &mut String, layout: &mut Option<RunLayout>) -> bool {
    if content.capacity() > RETAINED_RUN_CONTENT_SHRINK_THRESHOLD {
        content.clear();
        content.shrink_to(RETAINED_RUN_CONTENT_CAPACITY);
        *layout = None;
        true
    } else {
        false
    }
}

fn family_matches(cached: &CachedFamily, family: FontFamily<'_>) -> bool {
    match (cached, family) {
        (CachedFamily::SansSerif, FontFamily::SansSerif)
        | (CachedFamily::Monospace, FontFamily::Monospace) => true,
        (CachedFamily::Named(a), FontFamily::Named(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_layout() -> RunLayout {
        RunLayout {
            size: 14.0,
            line_height: 18.0,
            width: 120.0,
            height: 20.0,
            weight: 400,
            align: TextAlign::Left,
        }
    }

    #[test]
    fn trim_oversized_run_content_only_resets_runs_above_capacity_threshold() {
        let mut short = String::from("01:23 / 04:56");
        let mut short_layout = Some(sample_layout());
        assert!(!trim_oversized_run_content(&mut short, &mut short_layout));
        assert_eq!(short, "01:23 / 04:56");
        assert!(short_layout.is_some());

        let mut large = String::with_capacity(512);
        large.push_str(&"a".repeat(300));
        let mut large_layout = Some(sample_layout());
        assert!(trim_oversized_run_content(&mut large, &mut large_layout));
        assert!(large.is_empty());
        assert!(large.capacity() <= RETAINED_RUN_CONTENT_SHRINK_THRESHOLD);
        assert!(large_layout.is_none());
    }
}
