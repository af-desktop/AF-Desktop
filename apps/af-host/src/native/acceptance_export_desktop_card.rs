//! Step 3 桌面媒体卡 Matrix Row 7 离屏验收素材（进度条悬停预览 / 深浅封面流光 / 迷你频谱 130% / 沉浸模式隐藏）。

use std::time::Duration;

use af_contract::settings::{AccentSource, BackdropPreference, LyricWordEffect};
use af_lyrics::Document as LyricsDocument;
use af_motion::MotionPolicy;
use af_render::{
    Effect, FontFamily, FontSystem, Frame, Image, Layer, Rect as DipRect, Renderer, with_alpha,
};
use af_skin::{IconId, Skin};
use af_widgets::{ButtonMotion, LyricView, SpectrumColorMode, SpectrumKind, SurfaceFrame};

use super::{
    acceptance_export::{EXPORT_DPI, FROZEN_LYRIC_MS, draw_report_text, make_dark_prefs},
    design_lab::{
        BrandCoverTheme, COVER_PX, FROZEN_EXPORT_PLAYBACK_MS, MockDataPreset,
        mock_cover_rgba_for_theme, mock_track,
    },
    desktop_card::{
        AmbientCoverGlowVisuals, CONTROL_COUNT, CardContent, CardLayout, ControlVisuals,
        LYRICS_HEIGHT_DIP, LYRICS_WIDTH_DIP, MiniSpectrumVisuals, ProgressBarVisuals,
        ProgressDisplayMode, SnappedEdges, compute_layout_at, desktop_lyric_style,
        draw_card_contents_into, draw_card_into, rasterize_control_icons,
        rasterize_placeholder_icon,
    },
    export_report::DebugReport,
    preferences::Preferences,
};
use crate::native::media::DecodedCover;

pub(super) const ROW7_HEADING_Y: f32 = 2592.0;
pub(super) const ROW7_CARD_Y: f32 = 2640.0;
pub(super) const SHEET3_TOTAL_HEIGHT_DIP: f32 = 3116.0;

pub(super) struct CardCaseSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub show_lyrics: bool,
    pub backdrop: BackdropPreference,
    pub accent: AccentSource,
    pub custom_hex: Option<&'static str>,
    pub text_scale_pct: u8,
    pub font_weight: u16,
    pub has_cover: bool,
    pub snapped: SnappedEdges,
    pub translation: bool,
    pub romanization: bool,
    pub simplified: bool,
    pub word_by_word: bool,
    pub word_effect: LyricWordEffect,
    pub auto_color: bool,
    pub custom_hi: Option<&'static str>,
    pub custom_base: Option<&'static str>,
    pub inactive_blur_tenths_px: u8,
    pub card_height_override: Option<f32>,
    pub hovered_lyric_preview: bool,
}

impl Default for CardCaseSpec {
    fn default() -> Self {
        Self {
            id: "",
            label: "",
            show_lyrics: false,
            backdrop: BackdropPreference::Acrylic,
            accent: AccentSource::System,
            custom_hex: None,
            text_scale_pct: 100,
            font_weight: 500,
            has_cover: true,
            snapped: SnappedEdges::default(),
            translation: true,
            romanization: false,
            simplified: false,
            word_by_word: true,
            word_effect: LyricWordEffect::Sweep,
            auto_color: true,
            custom_hi: None,
            custom_base: None,
            inactive_blur_tenths_px: 19,
            card_height_override: None,
            hovered_lyric_preview: false,
        }
    }
}

pub(super) fn sheet3_default_progress(has_cover: bool) -> ProgressBarVisuals {
    ProgressBarVisuals {
        mode: if has_cover {
            ProgressDisplayMode::Seekable {
                position_ms: 84_000,
                duration_ms: 225_000,
            }
        } else {
            ProgressDisplayMode::MinimalLine
        },
        ..Default::default()
    }
}

fn sample_spectrum() -> Vec<f32> {
    (0..22)
        .map(|i| {
            let u = i as f32 / 22.0;
            let wave = (u * std::f32::consts::PI * 2.8 + 0.4).sin().abs();
            let env = 0.25 + 0.75 * (u * std::f32::consts::PI).sin().max(0.0);
            (env * (0.45 + 0.55 * wave)).clamp(0.18, 0.96)
        })
        .collect()
}

struct Row7Spec {
    id: &'static str,
    label: &'static str,
    use_light_cover: bool,
    ambient_glow: bool,
    mini_spectrum: bool,
    progress: ProgressBarVisuals,
    chrome_alpha: f32,
    cover_seed: Option<[u8; 4]>,
    cover_lum: Option<f64>,
}

/// 预构建的 Row 7 资产集合（保证图像、图标与频谱切片生命周期覆盖整个 `Frame` 编码期）。
pub(super) struct PreparedRow7 {
    light_cover_img: Option<Image>,
    spec_levels: Vec<f32>,
    spec_peaks: Vec<f32>,
    specs: Vec<Row7Spec>,
    skins: Vec<Skin>,
    lyrics: Vec<LyricView>,
    icons: Vec<[Option<Image>; CONTROL_COUNT]>,
    placeholders: Vec<Option<Image>>,
    layouts: Vec<CardLayout>,
    controls: ControlVisuals,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_step3_row7_cards(
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    pad: f32,
    col_w: f32,
    col_gap: f32,
    dark_cover: Option<&DecodedCover>,
    lyric_doc: &LyricsDocument,
) -> Result<PreparedRow7, String> {
    let light_cover_bytes =
        mock_cover_rgba_for_theme(MockDataPreset::Standard, BrandCoverTheme::Light);
    let light_cover_img = match &light_cover_bytes {
        Some(bytes) => Some(renderer.image(device, queue, [COVER_PX, COVER_PX], bytes)?),
        None => None,
    };
    let dark_cover_seed = dark_cover.and_then(|c| Preferences::dominant_cover_seed(&c.pixels));
    let dark_cover_lum = dark_cover.and_then(|c| af_skin::average_luminance(&c.pixels));
    let light_cover_seed = light_cover_bytes
        .as_deref()
        .and_then(Preferences::dominant_cover_seed);
    let light_cover_lum = light_cover_bytes
        .as_deref()
        .and_then(af_skin::average_luminance);

    let spec_levels = sample_spectrum();
    let spec_peaks: Vec<f32> = spec_levels.iter().map(|v| (v + 0.10).min(1.0)).collect();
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

    let configs = [
        (
            Row7Spec {
                id: "r7_progress_hover",
                label: "进度条悬停展开 4.5 DIP + 预览时间 02:10",
                use_light_cover: false,
                ambient_glow: false,
                mini_spectrum: false,
                progress: ProgressBarVisuals {
                    mode: ProgressDisplayMode::Seekable {
                        position_ms: 84_000,
                        duration_ms: 225_000,
                    },
                    hover_t: 1.0,
                    hover_ratio: Some(0.578),
                    dragging: false,
                    drag_ratio: None,
                    bg_luminance: None,
                },
                chrome_alpha: 1.0,
                cover_seed: dark_cover_seed,
                cover_lum: dark_cover_lum,
            },
            false,
            100_u8,
        ),
        (
            Row7Spec {
                id: "r7_ambient_dark_spec",
                label: "深色封面流光底纹 + 迷你频谱 (Bars) + 常态 2.5 DIP",
                use_light_cover: false,
                ambient_glow: true,
                mini_spectrum: true,
                progress: ProgressBarVisuals {
                    mode: ProgressDisplayMode::Seekable {
                        position_ms: 84_000,
                        duration_ms: 225_000,
                    },
                    bg_luminance: dark_cover_lum,
                    ..Default::default()
                },
                chrome_alpha: 1.0,
                cover_seed: dark_cover_seed,
                cover_lum: dark_cover_lum,
            },
            false,
            100_u8,
        ),
        (
            Row7Spec {
                id: "r7_ambient_light_130",
                label: "浅色封面流光底纹 + 迷你频谱 + 130% 高缩放 Fit-to-Box",
                use_light_cover: true,
                ambient_glow: true,
                mini_spectrum: true,
                progress: ProgressBarVisuals {
                    mode: ProgressDisplayMode::Seekable {
                        position_ms: 84_000,
                        duration_ms: 225_000,
                    },
                    bg_luminance: light_cover_lum,
                    ..Default::default()
                },
                chrome_alpha: 1.0,
                cover_seed: light_cover_seed,
                cover_lum: light_cover_lum,
            },
            true,
            130_u8,
        ),
        (
            Row7Spec {
                id: "r7_immersive_hidden",
                label: "沉浸模式隐藏态（chrome_alpha = 0 · 纯封面与景深歌词）",
                use_light_cover: false,
                ambient_glow: true,
                mini_spectrum: false,
                progress: ProgressBarVisuals {
                    mode: ProgressDisplayMode::Seekable {
                        position_ms: 84_000,
                        duration_ms: 225_000,
                    },
                    ..Default::default()
                },
                chrome_alpha: 0.0,
                cover_seed: dark_cover_seed,
                cover_lum: dark_cover_lum,
            },
            false,
            100_u8,
        ),
    ];

    let mut specs = Vec::with_capacity(configs.len());
    let mut skins = Vec::with_capacity(configs.len());
    let mut lyrics = Vec::with_capacity(configs.len());
    let mut icons = Vec::with_capacity(configs.len());
    let mut placeholders = Vec::with_capacity(configs.len());
    let mut layouts = Vec::with_capacity(configs.len());

    for (col, (spec, is_light, scale_pct)) in configs.into_iter().enumerate() {
        let mut p = make_dark_prefs();
        if is_light {
            p.appearance.theme = "af-light".into();
            p.system_light = true;
        }
        p.appearance.native_backdrop = BackdropPreference::Acrylic;
        p.appearance.text_scale_percent = scale_pct;
        let skin = p.resolve_skin(None);
        let x = pad + col as f32 * (col_w + col_gap) + (col_w - LYRICS_WIDTH_DIP) * 0.5;
        let layout = compute_layout_at(
            [x, ROW7_CARD_Y],
            [LYRICS_WIDTH_DIP, LYRICS_HEIGHT_DIP],
            true,
            &skin,
        );
        let mut lv = LyricView::new(desktop_lyric_style(&skin, &p.media_bar));
        lv.set_policy(MotionPolicy::Standard);
        lv.set_document(Some(lyric_doc.clone()), "");
        if let Some(lr) = layout.lyrics_rect {
            lv.update(
                fonts,
                &skin,
                lr,
                FROZEN_LYRIC_MS.max(FROZEN_EXPORT_PLAYBACK_MS * 0.42),
                true,
                0.0,
                FontFamily::Named(&skin.typography.sans_family),
            );
        }
        icons.push(rasterize_control_icons(
            renderer,
            device,
            queue,
            EXPORT_DPI,
            layout.icon_size_dip,
            &skin,
            &controls,
        ));
        placeholders.push(rasterize_placeholder_icon(
            renderer,
            device,
            queue,
            EXPORT_DPI,
            layout.cover_rect,
            &skin,
        ));
        specs.push(spec);
        skins.push(skin);
        lyrics.push(lv);
        layouts.push(layout);
    }

    Ok(PreparedRow7 {
        light_cover_img,
        spec_levels,
        spec_peaks,
        specs,
        skins,
        lyrics,
        icons,
        placeholders,
        layouts,
        controls,
    })
}

impl PreparedRow7 {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw<'a>(
        &'a self,
        frame: &mut Frame<'a>,
        report: &mut DebugReport,
        fonts: &mut FontSystem,
        dark_skin: &'a Skin,
        pad: f32,
        col_w: f32,
        col_gap: f32,
        inner_w: f32,
        dark_cover_img: Option<&'a Image>,
    ) {
        let track = mock_track(MockDataPreset::Standard);
        draw_report_text(
            frame,
            report,
            fonts,
            "row_head.6",
            None,
            "Row 7 · Step 3 质感飞跃（可拖拽进度条悬停预览 / 深浅封面流光底纹 / 迷你律动频谱 130% / 沉浸模式淡隐）",
            DipRect::new(pad, ROW7_HEADING_Y, inner_w, 18.0),
            12.5,
            dark_skin.typography.weights.semibold,
            dark_skin.colors.foreground,
            dark_skin,
        );

        for (col, spec) in self.specs.iter().enumerate() {
            let skin = &self.skins[col];
            let layout = &self.layouts[col];
            let lv = &self.lyrics[col];
            let slot_x = pad + col as f32 * (col_w + col_gap);
            draw_report_text(
                frame,
                report,
                fonts,
                format!("{}.label", spec.id),
                None,
                spec.label,
                DipRect::new(slot_x, ROW7_CARD_Y - 22.0, col_w, 16.0),
                10.5,
                dark_skin.typography.weights.regular,
                dark_skin.colors.muted_foreground,
                dark_skin,
            );

            let cover_img = if spec.use_light_cover {
                self.light_cover_img.as_ref()
            } else {
                dark_cover_img
            };
            let backdrop_active = !skin.high_contrast && skin.surface_card.is_glass();
            let params = CardContent {
                title: track.title,
                artist: track.artist,
                caption: None,
                overlay_opacity: 0.0,
                show_lyrics: true,
                backdrop_active,
                snapped_edges: SnappedEdges::default(),
                hovered_lyric_rect: None,
                progress: spec.progress,
                ambient: AmbientCoverGlowVisuals {
                    enabled: spec.ambient_glow,
                    system_transparency: true,
                    current_cover: cover_img.map(|img| (img, [COVER_PX, COVER_PX])),
                    prev_cover: None,
                    crossfade_t: 1.0,
                    cover_seed: spec.cover_seed,
                    cover_luminance: spec.cover_lum,
                },
                mini_spectrum: spec.mini_spectrum.then_some(MiniSpectrumVisuals {
                    kind: SpectrumKind::Bars,
                    color_mode: SpectrumColorMode::Accent,
                    levels: &self.spec_levels,
                    peaks: Some(&self.spec_peaks),
                    playing: true,
                    wave_phase: 0.0,
                    onset_flux: 0.0,
                    siri_shader: None,
                }),
                chrome_alpha: spec.chrome_alpha,
                chrome_offset_y: if spec.chrome_alpha < 0.01 { 4.0 } else { 0.0 },
                controls: &self.controls,
            };
            if backdrop_active {
                let tint = with_alpha(skin.colors.card, if skin.is_dark { 148 } else { 172 });
                let mut surface_overlay = Frame::new(EXPORT_DPI, Duration::ZERO);
                SurfaceFrame::new(layout.outer)
                    .native_backdrop(true)
                    .overlay_opacity(0.0)
                    .corner_radius(layout.outer_radius_dip)
                    .padding(skin.spacing.lg_dip)
                    .draw(&mut surface_overlay, skin);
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
                    frame,
                    layout,
                    skin,
                    &params,
                    cover_img,
                    &self.icons[col],
                    lv,
                    self.placeholders[col].as_ref(),
                );
            } else {
                draw_card_into(
                    frame,
                    layout,
                    skin,
                    &params,
                    cover_img,
                    &self.icons[col],
                    lv,
                    self.placeholders[col].as_ref(),
                );
            }
            report.push_region(spec.id, None, "surface", layout.outer);
            report.push_region(
                format!("{}.progress", spec.id),
                Some(spec.id),
                "progress",
                layout.progress_row_rect,
            );
            if let Some(sr) = layout.mini_spectrum_rect {
                report.push_region(
                    format!("{}.mini_spectrum", spec.id),
                    Some(spec.id),
                    "spectrum",
                    sr,
                );
            }
        }
    }
}
