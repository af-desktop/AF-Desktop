//! `--acceptance-export <dir> [--section <name>] [--verify]` 局部高清验收切片与频谱结构断言。

use std::{path::Path, sync::Arc, time::Duration};

pub(super) use super::acceptance_export_timer::export_section_timer;

use af_components::{Block, Unit};
use af_contract::settings::{LyricWordEffect, SpectrumStyle, SurfaceMode};
use af_lyrics::Document as LyricsDocument;
use af_render::{
    FontFamily, FontSystem, Frame, Image, Paint, Rect as DipRect, Renderer, TextAlign, TextSpec,
};
use af_skin::{IconId, Skin};
use af_widgets::{
    ButtonMotion, LyricView, MetricSample, SpectrumKind, SpectrumOrientation, SpectrumView,
};

use super::acceptance_export::{
    BAR_H_DIP, BarRenderParams, EXPORT_DPI, MARGIN_DIP, RenderedBar, SheetOutput, dip_size_px,
    render_bar_image, save_sheet,
};
use super::controls::{Composition, FrameOptions};
use super::desktop_card::{self as dc, CardContent, ControlVisuals, SnappedEdges};
use super::export_report::DebugReport;
use super::export_wallpaper::{self as wp, WallpaperTheme};
use super::media::{DecodedCover, Song};
use super::preferences::Preferences;
use super::render::MediaDraw;

const FROZEN_LYRIC_MS: f64 = 2350.0;
const STRIP_H_DIP: f32 = 48.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::native) enum ExportSection {
    #[default]
    All,
    Oob,
    Taskbar,
    DesktopCard,
    Overlays,
    Spectrum,
    Lyrics,
    Timer,
}

impl ExportSection {
    pub(in crate::native) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "oob" => Some(Self::Oob),
            "taskbar" => Some(Self::Taskbar),
            "desktop-card" | "desktop_card" => Some(Self::DesktopCard),
            "overlays" => Some(Self::Overlays),
            "spectrum" => Some(Self::Spectrum),
            "lyrics" => Some(Self::Lyrics),
            "timer" => Some(Self::Timer),
            _ => None,
        }
    }

    pub(in crate::native) const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Oob => "oob",
            Self::Taskbar => "taskbar",
            Self::DesktopCard => "desktop-card",
            Self::Overlays => "overlays",
            Self::Spectrum => "spectrum",
            Self::Lyrics => "lyrics",
            Self::Timer => "timer",
        }
    }
}

/// 验证 4 款代表性离散样式在 `preferred_width_dip` 下的真实柱数严格 `10 < 28 < 48`。
pub(super) fn check_spectrum_column_counts(dead_toggles: &mut Vec<String>) {
    for kind in [
        SpectrumKind::Bars,
        SpectrumKind::SegmentShadow,
        SpectrumKind::MatrixLed,
        SpectrumKind::Dots,
    ] {
        let cols: [usize; 3] = [10, 28, 48].map(|b| {
            let w = SpectrumView::preferred_width_dip(kind, b);
            SpectrumView::resolved_column_count(
                kind,
                DipRect::new(0.0, 0.0, w, 37.0),
                SpectrumOrientation::Horizontal,
                b,
                None,
            )
        });
        if !(cols[0] < cols[1] && cols[1] < cols[2]) {
            dead_toggles.push(format!(
                "spectrum_cols_order:{kind:?}:{},{},{}",
                cols[0], cols[1], cols[2]
            ));
        }
    }
}

/// 统计渲染图 3/4 高度扫描线上的独立亮柱波峰数量（防 Pixel Diff 假绿灯）。
pub(super) fn count_horizontal_peaks(size_px: [u32; 2], pixels: &[u8]) -> usize {
    let [w, h] = size_px;
    let row_start = ((h as usize * 3) / 4) * w as usize * 4;
    let mut peaks = 0_usize;
    let mut in_peak = false;
    for x in 0..w as usize {
        let px = row_start + x * 4;
        let lum = u16::from(pixels[px]) + u16::from(pixels[px + 1]) + u16::from(pixels[px + 2]);
        let bright = pixels[px + 3] > 64 && lum > 140;
        if bright && !in_peak {
            peaks += 1;
        }
        in_peak = bright;
    }
    peaks
}

fn synthetic_spectrum(bands: usize) -> Vec<f32> {
    (0..bands)
        .map(|i| {
            let u = i as f32 / bands.max(1) as f32;
            let wave = (u * std::f32::consts::PI * 2.5 + 0.6).sin().abs();
            let env = 0.28 + 0.72 * (u * std::f32::consts::PI).sin().max(0.0);
            (env * (0.45 + 0.55 * wave)).clamp(0.18, 0.99)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bar_row_params<'a>(
    skin: &'a Skin,
    prefs: &'a Preferences,
    song: Option<&'a Arc<Song>>,
    cover: Option<&'a DecodedCover>,
    comp: &'a Composition,
    lyrics_doc: Option<&'a LyricsDocument>,
    spectrum: Option<&'a [f32]>,
    peaks: Option<&'a [f32]>,
    metrics: &'a [MetricSample],
    width_dip: f32,
) -> BarRenderParams<'a> {
    let options = FrameOptions::from_prefs(prefs, skin, song.is_some(), false, None, 2);
    let playback_ms = if lyrics_doc.is_some() {
        FROZEN_LYRIC_MS
    } else {
        0.0
    };
    BarRenderParams {
        skin,
        prefs,
        song,
        cover,
        composition: comp,
        options,
        lyrics_doc,
        playback_ms,
        spectrum,
        peaks,
        metrics,
        quick_launch: None,
        progress: song.map(|_| 0.45),
        cover_hover_zoom_t: 0.0,
        inline_blur_t: 0.0,
        edit_mode: false,
        edit_visual: None,
        width_dip,
        height_dip: BAR_H_DIP,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_heading<'a>(
    frame: &mut Frame<'a>,
    text: &'a str,
    x: f32,
    y: f32,
    w: f32,
    size_dip: f32,
    skin: &'a Skin,
) {
    let h = (size_dip * 1.6).max(16.0);
    frame.text_spec(TextSpec {
        text,
        bounds: DipRect::new(x, y, w, h),
        size_dip,
        line_height_dip: Some(h),
        color: skin.colors.foreground,
        weight: 600,
        family: FontFamily::Named(&skin.typography.sans_family),
        align: TextAlign::Left,
    });
}

pub(super) fn draw_bar_on_strip<'a>(
    frame: &mut Frame<'a>,
    rendered: &'a RenderedBar,
    x: f32,
    y: f32,
    skin: &Skin,
) {
    wp::draw_taskbar_dock_strip(
        frame,
        DipRect::new(x - 10.0, y, rendered.width_dip + 20.0, STRIP_H_DIP),
        skin,
    );
    frame.quad(
        DipRect::new(
            x - rendered.pad_dip,
            y + (STRIP_H_DIP - BAR_H_DIP) * 0.5 - rendered.pad_dip,
            rendered.width_dip + rendered.pad_dip * 2.0,
            BAR_H_DIP + rendered.pad_dip * 2.0,
        ),
        0.0,
        Paint::Image(&rendered.image),
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn save_section(
    dir: &Path,
    name: &str,
    size_dip: [f32; 2],
    frame: &Frame<'_>,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<SheetOutput, String> {
    let fname = format!("{name}.png");
    let px = dip_size_px(size_dip[0], size_dip[1]);
    let report = DebugReport::new(name, &fname, EXPORT_DPI, size_dip, px);
    save_sheet(
        dir,
        &fname,
        size_dip[0],
        size_dip[1],
        frame,
        report,
        renderer,
        device,
        queue,
        fonts,
    )
}

pub(super) fn comp_of(units: &[Unit], connected: bool) -> Composition {
    let blocks: Vec<Block> = units
        .iter()
        .map(|&unit| Block {
            unit,
            visible: true,
            steps: 1,
        })
        .collect();
    Composition::new(&blocks, connected)
}

pub(super) fn dark_frosted_prefs() -> Preferences {
    let mut p = Preferences::default();
    p.appearance.theme = "af-dark".into();
    p.appearance.set_surface_mode(SurfaceMode::Frosted);
    p
}

#[allow(clippy::too_many_arguments)]
pub(super) fn export_section_spectrum(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    playing_song: &Arc<Song>,
    dark_cover: Option<&DecodedCover>,
    light_cover: Option<&DecodedCover>,
    metrics: &[MetricSample],
) -> Result<SheetOutput, String> {
    let dark_prefs = dark_frosted_prefs();
    let mut light_prefs = Preferences::default();
    light_prefs.appearance.theme = "af-light".into();
    light_prefs
        .appearance
        .set_surface_mode(SurfaceMode::Frosted);
    let dark_skin = dark_prefs.resolve_skin(dark_cover.map(|c| c.pixels.as_ref()));
    let light_skin = light_prefs.resolve_skin(light_cover.map(|c| c.pixels.as_ref()));

    let bands_list = [10_usize, 22, 32, 48];
    let styles = [
        (SpectrumStyle::Bars, SpectrumKind::Bars, "Bars"),
        (
            SpectrumStyle::SegmentShadow,
            SpectrumKind::SegmentShadow,
            "SegmentShadow",
        ),
        (SpectrumStyle::VfdMeter, SpectrumKind::VfdMeter, "VfdMeter"),
        (
            SpectrumStyle::MatrixLed,
            SpectrumKind::MatrixLed,
            "MatrixLed",
        ),
        (SpectrumStyle::Dots, SpectrumKind::Dots, "Dots"),
    ];
    let comp = comp_of(&[Unit::Cover, Unit::TrackText, Unit::Spectrum], true);

    let mut rows = Vec::new();
    for (style, kind, name) in styles {
        for bands in bands_list {
            let mut prefs = dark_prefs.clone();
            prefs.media_bar.spectrum_style = style;
            prefs.media_bar.spectrum_bands = bands as u8;
            let pref_w = SpectrumView::preferred_width_dip(kind, bands);
            let spec = synthetic_spectrum(bands);
            let peaks: Vec<f32> = spec.iter().map(|v| (v + 0.12).min(1.0)).collect();
            let p = bar_row_params(
                &dark_skin,
                &prefs,
                Some(playing_song),
                dark_cover,
                &comp,
                None,
                Some(&spec),
                Some(&peaks),
                metrics,
                (pref_w + 170.0).max(260.0),
            );
            rows.push((
                format!("{name} · {bands} 柱 ({pref_w:.0} DIP)"),
                render_bar_image(bar_draw, renderer, device, queue, fonts, p)?,
            ));
        }
    }

    let mut narrow_prefs = dark_prefs.clone();
    narrow_prefs.media_bar.spectrum_style = SpectrumStyle::Bars;
    narrow_prefs.media_bar.spectrum_bands = 48;
    let narrow_spec = synthetic_spectrum(48);
    let narrow_bar = render_bar_image(
        bar_draw,
        renderer,
        device,
        queue,
        fonts,
        bar_row_params(
            &dark_skin,
            &narrow_prefs,
            Some(playing_song),
            dark_cover,
            &comp,
            None,
            Some(&narrow_spec),
            None,
            metrics,
            230.0,
        ),
    )?;

    let mut l_prefs = light_prefs.clone();
    l_prefs.media_bar.spectrum_style = SpectrumStyle::Bars;
    l_prefs.media_bar.spectrum_bands = 32;
    let l_spec = synthetic_spectrum(32);
    let light_bar = render_bar_image(
        bar_draw,
        renderer,
        device,
        queue,
        fonts,
        bar_row_params(
            &light_skin,
            &l_prefs,
            Some(playing_song),
            light_cover,
            &comp,
            None,
            Some(&l_spec),
            None,
            metrics,
            330.0,
        ),
    )?;

    let width_dip = 1120.0_f32;
    let row_step = 76.0_f32;
    let height_dip = 88.0 + (styles.len() as f32) * 2.0 * row_step + 110.0;
    let canvas_px = dip_size_px(width_dip, height_dip);
    let wp_img =
        wp::build_wallpaper_image(renderer, device, queue, canvas_px, WallpaperTheme::Dark)?;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    wp::draw_wallpaper(
        &mut frame,
        DipRect::new(0.0, 0.0, width_dip, height_dip),
        Some(&wp_img),
        &dark_skin,
    );
    draw_heading(
        &mut frame,
        "Step 1.1 · 频谱柱数真生效与定宽动态伸展（10 / 22 / 32 / 48 柱 + 窄槽钳制）",
        MARGIN_DIP,
        MARGIN_DIP,
        width_dip - MARGIN_DIP * 2.0,
        15.0,
        &dark_skin,
    );
    let mut y = 64.0_f32;
    for pair in rows.chunks(2) {
        let mut x = MARGIN_DIP + 10.0;
        for (label, bar) in pair {
            draw_heading(&mut frame, label, x, y, 480.0, 10.5, &dark_skin);
            draw_bar_on_strip(&mut frame, bar, x, y + 20.0, &dark_skin);
            x += (bar.width_dip + 48.0).max(520.0);
        }
        y += row_step;
    }
    draw_heading(
        &mut frame,
        "Bars · 48 柱窄槽安全钳制 (230 DIP)",
        MARGIN_DIP + 10.0,
        y,
        420.0,
        10.5,
        &dark_skin,
    );
    draw_bar_on_strip(
        &mut frame,
        &narrow_bar,
        MARGIN_DIP + 10.0,
        y + 20.0,
        &dark_skin,
    );
    draw_heading(
        &mut frame,
        "Bars · 32 柱浅色对照",
        MARGIN_DIP + 530.0,
        y,
        420.0,
        10.5,
        &dark_skin,
    );
    draw_bar_on_strip(
        &mut frame,
        &light_bar,
        MARGIN_DIP + 530.0,
        y + 20.0,
        &light_skin,
    );
    save_section(
        directory,
        "section-spectrum",
        [width_dip, height_dip],
        &frame,
        renderer,
        device,
        queue,
        fonts,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn export_section_lyrics(
    directory: &Path,
    bar_draw: &mut MediaDraw,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    playing_song: &Arc<Song>,
    dark_cover: Option<&DecodedCover>,
    dark_cover_img: Option<&Image>,
    lyric_doc: &LyricsDocument,
    metrics: &[MetricSample],
) -> Result<SheetOutput, String> {
    let base_prefs = dark_frosted_prefs();
    let skin = base_prefs.resolve_skin(dark_cover.map(|c| c.pixels.as_ref()));
    let effects = [
        (LyricWordEffect::Sweep, "Sweep（精准刀切对比）"),
        (
            LyricWordEffect::Feather,
            "SoftFeather（跨字 2.25em 连续柔光羽化）",
        ),
        (LyricWordEffect::SpringLift, "SpringLift（双端比例对齐）"),
        (
            LyricWordEffect::LuminousGlow,
            "LuminousGlow（统一门控 + em 辉光）",
        ),
        (LyricWordEffect::FocusDepth, "FocusDepth（逐词 + 未唱失焦）"),
    ];
    let comp = comp_of(&[Unit::Cover, Unit::Lyrics], true);
    let mut tb_bars = Vec::new();
    for (eff, label) in effects {
        let mut prefs = base_prefs.clone();
        prefs.media_bar.apply_lyric_effect_preset(eff);
        prefs.media_bar.lyrics_lines = 2;
        let p = bar_row_params(
            &skin,
            &prefs,
            Some(playing_song),
            dark_cover,
            &comp,
            Some(lyric_doc),
            None,
            None,
            metrics,
            440.0,
        );
        tb_bars.push((
            label,
            render_bar_image(bar_draw, renderer, device, queue, fonts, p)?,
        ));
    }

    let card_w = 410.0_f32;
    let card_h = 310.0_f32;
    let visuals = ControlVisuals {
        icons: [
            IconId::Previous,
            IconId::Pause,
            IconId::Next,
            IconId::AppVolume,
        ],
        disabled: [false; dc::CONTROL_COUNT],
        active: [false; dc::CONTROL_COUNT],
        motions: [ButtonMotion::default(); dc::CONTROL_COUNT],
    };
    let card_icons =
        dc::rasterize_control_icons(renderer, device, queue, EXPORT_DPI, 20.0, &skin, &visuals);
    let placeholder = dc::rasterize_placeholder_icon(
        renderer,
        device,
        queue,
        EXPORT_DPI,
        DipRect::new(0.0, 0.0, 64.0, 64.0),
        &skin,
    );
    let build_card_lv = |eff: LyricWordEffect, lr: Option<DipRect>, fonts: &mut FontSystem| {
        let mut p = base_prefs.clone();
        p.media_bar.apply_lyric_effect_preset(eff);
        let mut lv = LyricView::new(dc::desktop_lyric_style(&skin, &p.media_bar));
        lv.set_document(Some(lyric_doc.clone()), "");
        if let Some(rect) = lr {
            lv.update(
                fonts,
                &skin,
                rect,
                FROZEN_LYRIC_MS,
                true,
                0.0,
                FontFamily::Named(&skin.typography.sans_family),
            );
        }
        lv
    };
    let sweep_layout =
        dc::compute_layout_at([MARGIN_DIP + 10.0, 478.0], [card_w, card_h], true, &skin);
    let feather_layout =
        dc::compute_layout_at([MARGIN_DIP + 460.0, 478.0], [card_w, card_h], true, &skin);
    let sweep_lv = build_card_lv(LyricWordEffect::Sweep, sweep_layout.lyrics_rect, fonts);
    let feather_lv = build_card_lv(LyricWordEffect::Feather, feather_layout.lyrics_rect, fonts);
    let card_content = CardContent {
        title: "夜航星辰",
        artist: "林澈 · 午夜漫游",
        caption: None,
        overlay_opacity: 0.45,
        show_lyrics: true,
        backdrop_active: true,
        snapped_edges: SnappedEdges::default(),
        hovered_lyric_rect: None,
        progress: dc::ProgressBarVisuals {
            mode: dc::ProgressDisplayMode::Seekable {
                position_ms: 84_000,
                duration_ms: 225_000,
            },
            ..Default::default()
        },
        ambient: dc::AmbientCoverGlowVisuals::default(),
        mini_spectrum: None,
        chrome_alpha: 1.0,
        chrome_offset_y: 0.0,
        controls: &visuals,
    };

    let width_dip = 980.0_f32;
    let height_dip = 860.0_f32;
    let canvas_px = dip_size_px(width_dip, height_dip);
    let wp_img =
        wp::build_wallpaper_image(renderer, device, queue, canvas_px, WallpaperTheme::Dark)?;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    wp::draw_wallpaper(
        &mut frame,
        DipRect::new(0.0, 0.0, width_dip, height_dip),
        Some(&wp_img),
        &skin,
    );
    draw_heading(
        &mut frame,
        "Step 1.2 · 歌词跨字柔光羽化（SoftFeather）与任务栏 / 桌面卡双端观感对齐",
        MARGIN_DIP,
        MARGIN_DIP,
        width_dip - MARGIN_DIP * 2.0,
        15.0,
        &skin,
    );
    let mut y = 64.0_f32;
    for (label, bar) in &tb_bars {
        draw_heading(&mut frame, label, MARGIN_DIP + 10.0, y, 600.0, 10.5, &skin);
        draw_bar_on_strip(&mut frame, bar, MARGIN_DIP + 10.0, y + 20.0, &skin);
        y += 78.0;
    }
    for (label, x, layout, lv) in [
        (
            "桌面卡 · SharpSweep（刀切对比）",
            MARGIN_DIP + 10.0,
            &sweep_layout,
            &sweep_lv,
        ),
        (
            "桌面卡 · SoftFeather（跨字柔光带）",
            MARGIN_DIP + 460.0,
            &feather_layout,
            &feather_lv,
        ),
    ] {
        draw_heading(&mut frame, label, x, 458.0, card_w, 10.5, &skin);
        dc::draw_card_into(
            &mut frame,
            layout,
            &skin,
            &card_content,
            dark_cover_img,
            &card_icons,
            lv,
            placeholder.as_ref(),
        );
    }
    save_section(
        directory,
        "section-lyrics",
        [width_dip, height_dip],
        &frame,
        renderer,
        device,
        queue,
        fonts,
    )
}

#[cfg(test)]
mod tests {
    use super::ExportSection;
    use crate::native::acceptance_export::parse_export_args;

    #[test]
    fn parse_export_args_supports_sections_and_verify_in_any_order() {
        assert_eq!(
            parse_export_args(&["out".into()]).unwrap(),
            ("out", ExportSection::All, false)
        );
        assert_eq!(
            parse_export_args(&["out".into(), "--verify".into()]).unwrap(),
            ("out", ExportSection::All, true)
        );
        assert_eq!(
            parse_export_args(&["out".into(), "--section".into(), "spectrum".into()]).unwrap(),
            ("out", ExportSection::Spectrum, false)
        );
        assert_eq!(
            parse_export_args(&["--verify".into(), "out".into(), "--section=lyrics".into()])
                .unwrap(),
            ("out", ExportSection::Lyrics, true)
        );
        assert_eq!(
            parse_export_args(&[
                "out".into(),
                "--section".into(),
                "timer".into(),
                "--verify".into()
            ])
            .unwrap(),
            ("out", ExportSection::Timer, true)
        );
        assert!(parse_export_args(&["out".into(), "--section".into(), "bogus".into()]).is_err());
    }
}
