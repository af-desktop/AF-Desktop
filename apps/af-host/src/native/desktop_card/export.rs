//! `--desktop-card-export <dir>` 同管线离屏 PNG 导出（供视觉自检与回归）。

use std::{
    collections::{HashMap, hash_map::Entry},
    io::Write as _,
    path::Path,
    time::Duration,
};

use af_motion::MotionPolicy;
use af_render::{Effect, FontFamily, Frame, Image, Layer, Rect as DipRect, Renderer, offscreen};
use af_skin::{BuiltinSkinId, IconId, Skin};
use af_widgets::{ButtonMotion, LyricStyle, LyricView, SurfaceFrame, TrackText};

use super::{
    layout::{
        COMPACT_HEIGHT_DIP, COMPACT_WIDTH_DIP, CONTROL_COUNT, LYRICS_HEIGHT_DIP, LYRICS_WIDTH_DIP,
        compute_layout_at,
    },
    render::{
        CardContent, ControlVisuals, draw_card_contents_into, draw_card_into,
        rasterize_control_icons, rasterize_placeholder_icon,
    },
};
use crate::native::{
    design_lab::{
        BrandCoverTheme, COVER_PX, FROZEN_EXPORT_PLAYBACK_MS, MockDataPreset,
        mock_cover_rgba_for_theme, mock_lyrics, mock_track,
    },
    export_report::DebugReport,
    export_wallpaper::{self, WallpaperTheme},
    preferences::Preferences,
    visual::export::offscreen_device,
};

const EXPORT_DPI: u32 = 144;
const MARGIN_DIP: f32 = 24.0;
const DEFAULT_SEED: [u8; 4] = [96, 168, 255, 255];

struct ExportCase {
    name: &'static str,
    theme: ExportTheme,
    mock: MockDataPreset,
}

#[derive(Clone, Copy)]
enum ExportTheme {
    DarkFrosted,
    LightMinimal,
    HighContrast,
    CoverHctDark,
}

const CASES: &[ExportCase] = &[
    ExportCase {
        name: "dark_frosted",
        theme: ExportTheme::DarkFrosted,
        mock: MockDataPreset::Standard,
    },
    ExportCase {
        name: "light_minimal",
        theme: ExportTheme::LightMinimal,
        mock: MockDataPreset::Standard,
    },
    ExportCase {
        name: "high_contrast",
        theme: ExportTheme::HighContrast,
        mock: MockDataPreset::Standard,
    },
    ExportCase {
        name: "cover_hct_dark",
        theme: ExportTheme::CoverHctDark,
        mock: MockDataPreset::Standard,
    },
    ExportCase {
        name: "long_cjk_mixed",
        theme: ExportTheme::DarkFrosted,
        mock: MockDataPreset::LongCjkMixed,
    },
    ExportCase {
        name: "no_cover",
        theme: ExportTheme::DarkFrosted,
        mock: MockDataPreset::NoCover,
    },
];

pub(in crate::native) fn parse_export_args(args: &[String]) -> Result<&str, String> {
    const USAGE: &str = "Usage: --desktop-card-export <directory>";
    match args {
        [directory] if !directory.is_empty() && !directory.starts_with("--") => {
            Ok(directory.as_str())
        }
        _ => Err(USAGE.into()),
    }
}

pub(in crate::native) fn export(directory: &Path) -> Result<(), String> {
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let (adapter, device, queue) = offscreen_device()?;
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT)?;
    let mut fonts = af_render::new_font_system();
    let doc = mock_lyrics();
    let scale = EXPORT_DPI as f32 / 96.0;
    let mut images = Vec::with_capacity(CASES.len() * 2);
    let mut reports = Vec::with_capacity(CASES.len() * 2);
    let mut wallpaper_cache: HashMap<([u32; 2], WallpaperTheme), Image> = HashMap::new();

    for case in CASES {
        let cover_theme = match case.theme {
            ExportTheme::LightMinimal => BrandCoverTheme::Light,
            ExportTheme::DarkFrosted | ExportTheme::HighContrast | ExportTheme::CoverHctDark => {
                BrandCoverTheme::Dark
            }
        };
        let cover_pixels = mock_cover_rgba_for_theme(case.mock, cover_theme);
        let cover_seed = cover_pixels
            .as_deref()
            .and_then(Preferences::dominant_cover_seed)
            .unwrap_or(DEFAULT_SEED);
        let cover_image = match &cover_pixels {
            Some(px) => Some(renderer.image(&device, &queue, [COVER_PX, COVER_PX], px)?),
            None => None,
        };
        let skin = match case.theme {
            ExportTheme::DarkFrosted => Skin::builtin(BuiltinSkinId::DarkFrosted),
            ExportTheme::LightMinimal => Skin::builtin(BuiltinSkinId::LightMinimal),
            ExportTheme::HighContrast => Skin::builtin(BuiltinSkinId::HighContrast),
            ExportTheme::CoverHctDark => Skin::from_seed(cover_seed, true),
        };
        let track = mock_track(case.mock);

        for show_lyrics in [false, true] {
            let (card_w, card_h) = if show_lyrics {
                (LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP)
            } else {
                (COMPACT_WIDTH_DIP, COMPACT_HEIGHT_DIP)
            };
            let canvas_w_dip = card_w + MARGIN_DIP * 2.0;
            let canvas_h_dip = card_h + MARGIN_DIP * 2.0;
            let w_px = (canvas_w_dip * scale).round() as u32;
            let h_px = (canvas_h_dip * scale).round() as u32;

            let layout = compute_layout_at(
                [MARGIN_DIP, MARGIN_DIP],
                [card_w, card_h],
                show_lyrics,
                &skin,
            );
            let mut lyrics = LyricView::new(LyricStyle::default());
            // 常规皮肤用 Standard 政策以便首帧快照真实呈现景深模糊与逐字辉光；高对比度保持 Reduced。
            lyrics.set_policy(if skin.high_contrast {
                MotionPolicy::Reduced
            } else {
                MotionPolicy::Standard
            });
            if show_lyrics {
                lyrics.set_document(Some(doc.clone()), "");
                if let Some(lyrics_rect) = layout.lyrics_rect {
                    lyrics.update(
                        &mut fonts,
                        &skin,
                        lyrics_rect,
                        FROZEN_EXPORT_PLAYBACK_MS,
                        true,
                        0.0,
                        FontFamily::Named(&skin.typography.sans_family),
                    );
                }
            }

            let controls = ControlVisuals {
                icons: [
                    IconId::Previous,
                    IconId::Pause,
                    IconId::Next,
                    IconId::AppVolume,
                ],
                disabled: [false; CONTROL_COUNT],
                active: [false; CONTROL_COUNT],
                motions: [ButtonMotion::new(MotionPolicy::Reduced); CONTROL_COUNT],
            };
            let icon_images = rasterize_control_icons(
                &renderer,
                &device,
                &queue,
                EXPORT_DPI,
                layout.icon_size_dip,
                &skin,
                &controls,
            );
            let placeholder_icon = rasterize_placeholder_icon(
                &renderer,
                &device,
                &queue,
                EXPORT_DPI,
                layout.cover_rect,
                &skin,
            );
            let params = CardContent {
                title: track.title,
                artist: track.artist,
                caption: matches!(case.mock, MockDataPreset::NoCover).then_some("无封面占位态"),
                overlay_opacity: 0.0,
                show_lyrics,
                backdrop_active: !skin.high_contrast && skin.surface_card.is_glass(),
                snapped_edges: super::layout::SnappedEdges::default(),
                hovered_lyric_rect: None,
                progress: super::progress::ProgressBarVisuals {
                    mode: if matches!(case.mock, MockDataPreset::NoCover) {
                        super::progress::ProgressDisplayMode::MinimalLine
                    } else {
                        super::progress::ProgressDisplayMode::Seekable {
                            position_ms: 84_000,
                            duration_ms: 225_000,
                        }
                    },
                    ..Default::default()
                },
                ambient: super::ambient::AmbientCoverGlowVisuals::default(),
                mini_spectrum: None,
                chrome_alpha: 1.0,
                chrome_offset_y: 0.0,
                controls: &controls,
            };

            let bg_image = cached_wallpaper(
                &mut wallpaper_cache,
                &renderer,
                &device,
                &queue,
                [w_px, h_px],
                &skin,
            )?;
            let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
            export_wallpaper::draw_wallpaper(
                &mut frame,
                DipRect::new(0.0, 0.0, canvas_w_dip, canvas_h_dip),
                bg_image,
                &skin,
            );

            if params.backdrop_active {
                let base_tint = skin.colors.card;
                let glass_alpha = if skin.is_dark { 150 } else { 172 };
                let tint = [base_tint[0], base_tint[1], base_tint[2], glass_alpha];
                let mut surface_overlay = Frame::new(EXPORT_DPI, Duration::ZERO);
                SurfaceFrame::new(layout.outer)
                    .native_backdrop(true)
                    .overlay_opacity(0.0)
                    .corner_radius(layout.outer_radius_dip)
                    .padding(skin.spacing.lg_dip)
                    .draw(&mut surface_overlay, &skin);
                frame.effect(
                    Layer::new(layout.outer),
                    surface_overlay,
                    None,
                    Effect::Glass {
                        radius_dip: 18.0,
                        corner_dip: layout.outer_radius_dip,
                        tint,
                    },
                );
                draw_card_contents_into(
                    &mut frame,
                    &layout,
                    &skin,
                    &params,
                    cover_image.as_ref(),
                    &icon_images,
                    &lyrics,
                    placeholder_icon.as_ref(),
                );
            } else {
                draw_card_into(
                    &mut frame,
                    &layout,
                    &skin,
                    &params,
                    cover_image.as_ref(),
                    &icon_images,
                    &lyrics,
                    placeholder_icon.as_ref(),
                );
            }

            let target = offscreen::try_target(&device, [w_px, h_px])?;
            let encoder = renderer.encode(&device, &queue, &target, &frame, &mut fonts)?;
            let mut pixels = offscreen::read(&device, &queue, &target, encoder)?;
            offscreen::unpremultiply(&mut pixels);

            let mode = if show_lyrics { "lyrics" } else { "compact" };
            let filename = format!("card-{}-{mode}.png", case.name);
            image::save_buffer(
                directory.join(&filename),
                &pixels,
                w_px,
                h_px,
                image::ColorType::Rgba8,
            )
            .map_err(|e| e.to_string())?;

            let mut report = DebugReport::new(
                "desktop-card-export",
                &filename,
                EXPORT_DPI,
                [canvas_w_dip, canvas_h_dip],
                [w_px, h_px],
            );
            report.push_region("card", None, "surface", layout.outer);
            report.push_region("card.content", Some("card"), "container", layout.content);
            report.push_region(
                "card.cover",
                Some("card.content"),
                "image",
                layout.cover_rect,
            );
            report.push_region(
                "card.text",
                Some("card.content"),
                "container",
                layout.text_rect,
            );
            let text_layout = TrackText::new(layout.text_rect, params.title, params.artist)
                .caption(params.caption)
                .title_size(layout.title_size_dip)
                .artist_size(layout.artist_size_dip)
                .layout(&skin);
            let family = FontFamily::Named(&skin.typography.sans_family);
            report.push_text_region(
                "card.title",
                Some("card.text"),
                "text",
                text_layout.title_rect,
                params.title,
                layout.title_size_dip,
                600,
                family,
                text_layout.title_rect.w,
                &mut fonts,
            );
            report.push_text_region(
                "card.artist",
                Some("card.text"),
                "text",
                text_layout.artist_rect,
                params.artist,
                layout.artist_size_dip,
                400,
                family,
                text_layout.artist_rect.w,
                &mut fonts,
            );
            if let (Some(caption_rect), Some(caption)) = (text_layout.caption_rect, params.caption)
            {
                report.push_text_region(
                    "card.caption",
                    Some("card.text"),
                    "text",
                    caption_rect,
                    caption,
                    skin.typography.caption_dip,
                    400,
                    family,
                    caption_rect.w,
                    &mut fonts,
                );
            }
            if let Some(div_y) = layout.divider_y {
                report.push_region(
                    "card.divider",
                    Some("card.content"),
                    "divider",
                    DipRect::new(layout.content.x, div_y, layout.content.w, 1.0),
                );
            }
            if let Some(lyrics_rect) = layout.lyrics_rect {
                report.push_region("card.lyrics", Some("card.content"), "lyrics", lyrics_rect);
            }
            const CONTROL_NAMES: [&str; CONTROL_COUNT] =
                ["previous", "play_pause", "next", "app_volume"];
            for (idx, name) in CONTROL_NAMES.iter().enumerate() {
                report.push_region(
                    format!("card.control.{name}"),
                    Some("card.content"),
                    "control",
                    layout.control_rects[idx],
                );
            }
            reports.push(report.write_alongside_png(directory, &filename)?);
            images.push(filename);
        }
    }

    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "case_id": "desktop-card-export",
            "dpi": EXPORT_DPI,
            "adapter": adapter.name,
            "images": images,
            "reports": reports,
        })
    );
    Ok(())
}

fn cached_wallpaper<'c>(
    cache: &'c mut HashMap<([u32; 2], WallpaperTheme), Image>,
    renderer: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size_px: [u32; 2],
    skin: &Skin,
) -> Result<Option<&'c Image>, String> {
    let theme = WallpaperTheme::from_skin(skin);
    if theme == WallpaperTheme::HighContrast {
        return Ok(None);
    }
    let key = (size_px, theme);
    let image = match cache.entry(key) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            let built =
                export_wallpaper::build_wallpaper_image(renderer, device, queue, size_px, theme)?;
            entry.insert(built)
        }
    };
    Ok(Some(image))
}
