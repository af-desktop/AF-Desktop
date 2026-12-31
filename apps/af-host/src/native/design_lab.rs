//! 真引擎交互式视觉规范实验室（`--design-lab`）与同管线离屏导出（`--design-lab-export <dir>`）。

mod scene;
mod window;

use std::{
    f32::consts::PI,
    io::Write as _,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use af_lyrics::{Content as LyricsContent, Document as LyricsDocument, Format, Line, Word};
use af_render::{FontSystem, Renderer, offscreen};
use af_skin::{BuiltinSkinId, IconPackId, NativeBackdropKind, Rgba8, Skin, SurfaceMaterial};
use af_widgets::{LyricStyle, LyricView, MarqueeState};

use super::visual::export::offscreen_device;
use scene::{LabAssets, LabButtonStates, LabCanvas, LabHitMap};

pub(super) const CANVAS_WIDTH_DIP: f32 = 1240.0;
pub(super) const CANVAS_HEIGHT_DIP: f32 = 820.0;
pub(super) const EXPORT_DPI: u32 = 144;
pub(in crate::native) const COVER_PX: u32 = 256;

/// 品牌默认封面明暗变体（深色/高对比用深色图标，浅色用浅色图标）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(in crate::native) enum BrandCoverTheme {
    Dark,
    Light,
}

impl BrandCoverTheme {
    pub(in crate::native) const fn from_skin(skin: &Skin) -> Self {
        if skin.is_dark {
            Self::Dark
        } else {
            Self::Light
        }
    }
}
pub(super) const OUTER_RADII_DIP: [f32; 4] = [4.0, 6.0, 8.0, 12.0];
pub(super) const ICON_RATIOS: [f32; 3] = [0.45, 0.50, 0.55];
pub(super) const OVERLAY_MIN_PCT: u8 = 0;
pub(super) const OVERLAY_MAX_PCT: u8 = 30;
pub(super) const OVERLAY_STEP_PCT: u8 = 5;
pub(in crate::native) const FROZEN_EXPORT_PLAYBACK_MS: f64 = 5600.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum SkinPreset {
    #[default]
    DarkFrosted,
    LightMinimal,
    HighContrast,
    CoverHctDark,
    CoverHctLight,
}

impl SkinPreset {
    pub(super) const ALL: [Self; 5] = [
        Self::DarkFrosted,
        Self::LightMinimal,
        Self::HighContrast,
        Self::CoverHctDark,
        Self::CoverHctLight,
    ];

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::DarkFrosted => "dark_frosted",
            Self::LightMinimal => "light_minimal",
            Self::HighContrast => "high_contrast",
            Self::CoverHctDark => "cover_hct_dark",
            Self::CoverHctLight => "cover_hct_light",
        }
    }

    pub(super) const fn label_zh(self) -> &'static str {
        match self {
            Self::DarkFrosted => "深色磨砂",
            Self::LightMinimal => "浅色简约",
            Self::HighContrast => "高对比",
            Self::CoverHctDark => "HCT深",
            Self::CoverHctLight => "HCT浅",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum MaterialPreset {
    #[default]
    Acrylic,
    Mica,
    MicaAlt,
    Solid,
}

impl MaterialPreset {
    pub(super) const ALL: [Self; 4] = [Self::Acrylic, Self::Mica, Self::MicaAlt, Self::Solid];

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Acrylic => "acrylic",
            Self::Mica => "mica",
            Self::MicaAlt => "mica_alt",
            Self::Solid => "solid",
        }
    }

    pub(super) const fn label_zh(self) -> &'static str {
        match self {
            Self::Acrylic => "Acrylic",
            Self::Mica => "Mica",
            Self::MicaAlt => "MicaAlt",
            Self::Solid => "Solid",
        }
    }

    pub(super) const fn native_kind(self) -> Option<NativeBackdropKind> {
        match self {
            Self::Acrylic => Some(NativeBackdropKind::Acrylic),
            Self::Mica => Some(NativeBackdropKind::Mica),
            Self::MicaAlt => Some(NativeBackdropKind::MicaAlt),
            Self::Solid => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum CanvasBackdrop {
    #[default]
    TransparentDesktop,
    PureWhite,
    PureBlack,
    FancyGradient,
}

impl CanvasBackdrop {
    pub(super) const ALL: [Self; 4] = [
        Self::TransparentDesktop,
        Self::PureWhite,
        Self::PureBlack,
        Self::FancyGradient,
    ];

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::TransparentDesktop => "transparent_desktop",
            Self::PureWhite => "pure_white",
            Self::PureBlack => "pure_black",
            Self::FancyGradient => "fancy_gradient",
        }
    }

    pub(super) const fn label_zh(self) -> &'static str {
        match self {
            Self::TransparentDesktop => "透明桌面",
            Self::PureWhite => "纯白",
            Self::PureBlack => "纯黑",
            Self::FancyGradient => "花哨渐变",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::native) enum MockDataPreset {
    #[default]
    Standard,
    LongCjkMixed,
    NoCover,
}

impl MockDataPreset {
    pub(super) const ALL: [Self; 3] = [Self::Standard, Self::LongCjkMixed, Self::NoCover];

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::LongCjkMixed => "long_cjk_mixed",
            Self::NoCover => "no_cover",
        }
    }

    pub(super) const fn label_zh(self) -> &'static str {
        match self {
            Self::Standard => "常规",
            Self::LongCjkMixed => "超长混排",
            Self::NoCover => "无封面",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum ButtonRadiusPreset {
    Small4,
    #[default]
    Medium6,
    Capsule,
}

impl ButtonRadiusPreset {
    pub(super) const ALL: [Self; 3] = [Self::Small4, Self::Medium6, Self::Capsule];

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Small4 => "4",
            Self::Medium6 => "6",
            Self::Capsule => "capsule",
        }
    }

    pub(super) const fn label_zh(self) -> &'static str {
        match self {
            Self::Small4 => "4",
            Self::Medium6 => "6",
            Self::Capsule => "胶囊",
        }
    }

    pub(super) const fn radius_dip(self) -> f32 {
        match self {
            Self::Small4 => 4.0,
            Self::Medium6 => 6.0,
            Self::Capsule => 999.0,
        }
    }

    pub(super) fn step(self, delta: i8) -> Self {
        let idx = match self {
            Self::Small4 => 0i32,
            Self::Medium6 => 1,
            Self::Capsule => 2,
        };
        let next = (idx + delta as i32).clamp(0, (Self::ALL.len() - 1) as i32) as usize;
        Self::ALL[next]
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum SpacingDensity {
    Compact,
    #[default]
    Standard,
    Relaxed,
}

impl SpacingDensity {
    pub(super) const ALL: [Self; 3] = [Self::Compact, Self::Standard, Self::Relaxed];

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Standard => "standard",
            Self::Relaxed => "relaxed",
        }
    }

    pub(super) const fn label_zh(self) -> &'static str {
        match self {
            Self::Compact => "紧凑",
            Self::Standard => "标准",
            Self::Relaxed => "宽松",
        }
    }

    pub(super) const fn factor(self) -> f32 {
        match self {
            Self::Compact => 0.75,
            Self::Standard => 1.0,
            Self::Relaxed => 1.25,
        }
    }

    pub(super) fn step(self, delta: i8) -> Self {
        let idx = match self {
            Self::Compact => 0i32,
            Self::Standard => 1,
            Self::Relaxed => 2,
        };
        let next = (idx + delta as i32).clamp(0, (Self::ALL.len() - 1) as i32) as usize;
        Self::ALL[next]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DesignLabParams {
    pub skin: SkinPreset,
    pub material: MaterialPreset,
    pub backdrop: CanvasBackdrop,
    pub icon_pack: IconPackId,
    pub mock_data: MockDataPreset,
    pub outer_radius_idx: usize,
    pub button_radius: ButtonRadiusPreset,
    pub density: SpacingDensity,
    pub icon_ratio_idx: usize,
    pub overlay_opacity_pct: u8,
}

impl Default for DesignLabParams {
    fn default() -> Self {
        Self {
            skin: SkinPreset::DarkFrosted,
            material: MaterialPreset::Acrylic,
            backdrop: CanvasBackdrop::TransparentDesktop,
            icon_pack: IconPackId::FluentRegular,
            mock_data: MockDataPreset::Standard,
            outer_radius_idx: 2, // 8.0 DIP
            button_radius: ButtonRadiusPreset::Medium6,
            density: SpacingDensity::Standard,
            icon_ratio_idx: 2, // 55%
            overlay_opacity_pct: 10,
        }
    }
}

impl DesignLabParams {
    pub(super) fn outer_radius_dip(self) -> f32 {
        OUTER_RADII_DIP[self.outer_radius_idx.min(OUTER_RADII_DIP.len() - 1)]
    }

    pub(super) fn icon_ratio(self) -> f32 {
        ICON_RATIOS[self.icon_ratio_idx.min(ICON_RATIOS.len() - 1)]
    }

    pub(super) fn overlay_opacity(self) -> f32 {
        f32::from(
            self.overlay_opacity_pct
                .clamp(OVERLAY_MIN_PCT, OVERLAY_MAX_PCT),
        ) / 100.0
    }

    pub(super) fn step_outer_radius(&mut self, delta: i8) {
        let next = (self.outer_radius_idx as i32 + delta as i32)
            .clamp(0, (OUTER_RADII_DIP.len() - 1) as i32) as usize;
        self.outer_radius_idx = next;
    }

    pub(super) fn step_icon_ratio(&mut self, delta: i8) {
        let next = (self.icon_ratio_idx as i32 + delta as i32)
            .clamp(0, (ICON_RATIOS.len() - 1) as i32) as usize;
        self.icon_ratio_idx = next;
    }

    pub(super) fn step_overlay_opacity(&mut self, delta: i8) {
        let next =
            i32::from(self.overlay_opacity_pct) + i32::from(delta) * i32::from(OVERLAY_STEP_PCT);
        self.overlay_opacity_pct =
            next.clamp(i32::from(OVERLAY_MIN_PCT), i32::from(OVERLAY_MAX_PCT)) as u8;
    }

    pub(super) fn with_skin(mut self, skin: SkinPreset) -> Self {
        self.skin = skin;
        self
    }

    pub(super) fn summary_text(self) -> String {
        format!(
            "R{:.0} · 按钮{} · {} · 图标{:.0}% · 磨砂{}%",
            self.outer_radius_dip(),
            self.button_radius.label_zh(),
            self.density.label_zh(),
            self.icon_ratio() * 100.0,
            self.overlay_opacity_pct,
        )
    }
}

pub(in crate::native) struct MockTrack {
    pub title: &'static str,
    pub artist: &'static str,
    pub compact_title: &'static str,
    pub compact_artist: &'static str,
    pub status_caption: &'static str,
}

pub(in crate::native) fn mock_track(preset: MockDataPreset) -> MockTrack {
    match preset {
        MockDataPreset::Standard => MockTrack {
            title: "夜航星辰",
            artist: "林澈 · 午夜漫游 EP",
            compact_title: "夜航星辰",
            compact_artist: "林澈",
            status_caption: "144 DPI · 实机Token实时联动",
        },
        MockDataPreset::LongCjkMixed => MockTrack {
            title: "Midnight Echoes 午夜回声 (Extended Acoustic Live Mix 2026) — 特别纪念版",
            artist: "Sora Takahashi × 晚风电台 · Symphony Orchestra & Friends",
            compact_title: "Midnight Echoes 午夜回声 (Extended Live Mix 2026)",
            compact_artist: "Sora Takahashi × 晚风电台",
            status_caption: "超长中英混排 · 自动省略与跑马灯预览",
        },
        MockDataPreset::NoCover => MockTrack {
            title: "未命名音频流 · 无封面占位",
            artist: "等待专辑封面元数据",
            compact_title: "未命名音频流",
            compact_artist: "无封面占位",
            status_caption: "CoverBox 语义音符回退态",
        },
    }
}

pub(super) fn parse_export_args(args: &[String]) -> Result<&str, String> {
    const USAGE: &str = "Usage: --design-lab-export <directory>";
    match args {
        [directory] if !directory.is_empty() && !directory.starts_with("--") => {
            Ok(directory.as_str())
        }
        _ => Err(USAGE.into()),
    }
}

pub(super) fn run(duration: Option<Duration>) -> Result<(), String> {
    window::run(duration)
}

pub(super) fn export(directory: &Path) -> Result<(), String> {
    let (adapter, device, queue) = offscreen_device()?;
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT)?;
    let mut fonts = af_render::new_font_system();
    let base_params = DesignLabParams::default();
    let images = render_three_skin_pngs(
        directory,
        &mut renderer,
        &device,
        &queue,
        &mut fonts,
        base_params,
    )?;
    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "case_id": "design-lab-export",
            "dpi": EXPORT_DPI,
            "adapter": adapter.name,
            "images": images,
        })
    );
    Ok(())
}

pub(super) fn export_locked_snapshot(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    params: DesignLabParams,
    cover_seed: Rgba8,
) -> Result<PathBuf, String> {
    let specs_dir = PathBuf::from(".local").join("specs");
    // 离屏读回要求 Rgba8Unorm；不得复用交换链 Bgra8Unorm 的 Renderer。
    let mut offscreen_renderer = Renderer::new(device, queue, offscreen::FORMAT)?;
    let images = render_three_skin_pngs(
        &specs_dir,
        &mut offscreen_renderer,
        device,
        queue,
        fonts,
        params,
    )?;

    let resolved_skins = [
        SkinPreset::DarkFrosted,
        SkinPreset::LightMinimal,
        SkinPreset::HighContrast,
    ]
    .map(|preset| build_lab_skin(params.with_skin(preset), cover_seed));

    let snapshot = serde_json::json!({
        "schema": 1,
        "approved_by": "design-lab",
        "params": {
            "skin": params.skin.as_str(),
            "material": params.material.as_str(),
            "backdrop": params.backdrop.as_str(),
            "icon_pack": params.icon_pack.as_str(),
            "mock_data": params.mock_data.as_str(),
            "outer_radius_dip": params.outer_radius_dip(),
            "button_radius_mode": params.button_radius.as_str(),
            "button_radius_dip": params.button_radius.radius_dip(),
            "density": params.density.as_str(),
            "density_factor": params.density.factor(),
            "icon_ratio": params.icon_ratio(),
            "overlay_opacity": params.overlay_opacity(),
            "overlay_opacity_pct": params.overlay_opacity_pct,
        },
        "images": images,
        "skins": {
            "dark_frosted": serde_json::to_value(&resolved_skins[0]).map_err(|e| e.to_string())?,
            "light_minimal": serde_json::to_value(&resolved_skins[1]).map_err(|e| e.to_string())?,
            "high_contrast": serde_json::to_value(&resolved_skins[2]).map_err(|e| e.to_string())?,
        },
    });

    std::fs::create_dir_all(&specs_dir).map_err(|e| e.to_string())?;
    let target_path = specs_dir.join("design-tokens-approved.json");
    let tmp_path = specs_dir.join("design-tokens-approved.json.tmp");
    let payload = serde_json::to_vec_pretty(&snapshot).map_err(|e| e.to_string())?;
    {
        let mut file = std::fs::File::create(&tmp_path).map_err(|e| e.to_string())?;
        file.write_all(&payload)
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
    }
    if target_path.exists() {
        let _ = std::fs::remove_file(&target_path);
    }
    std::fs::rename(&tmp_path, &target_path).map_err(|e| e.to_string())?;
    Ok(target_path)
}

fn render_three_skin_pngs(
    directory: &Path,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
    base_params: DesignLabParams,
) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let scale = EXPORT_DPI as f32 / 96.0;
    let w_px = (CANVAS_WIDTH_DIP * scale).round() as u32;
    let h_px = (CANVAS_HEIGHT_DIP * scale).round() as u32;
    let dark_cover_pixels = mock_cover_rgba_for_theme(base_params.mock_data, BrandCoverTheme::Dark);
    let light_cover_pixels =
        mock_cover_rgba_for_theme(base_params.mock_data, BrandCoverTheme::Light);
    let dark_cover_image = match &dark_cover_pixels {
        Some(px) => Some(renderer.image(device, queue, [COVER_PX, COVER_PX], px)?),
        None => None,
    };
    let light_cover_image = match &light_cover_pixels {
        Some(px) => Some(renderer.image(device, queue, [COVER_PX, COVER_PX], px)?),
        None => None,
    };
    let dark_cover_seed = dark_cover_pixels
        .as_deref()
        .map(extract_cover_seed)
        .unwrap_or([96, 168, 255, 255]);
    let light_cover_seed = light_cover_pixels
        .as_deref()
        .map(extract_cover_seed)
        .unwrap_or([96, 168, 255, 255]);
    let doc = mock_lyrics();
    let spectrum = mock_spectrum(18, 0.4);
    let peaks: Vec<f32> = spectrum.iter().map(|v| (v + 0.14).min(1.0)).collect();
    let marquee = MarqueeState::new();
    let buttons = LabButtonStates::default();
    let mut images = Vec::with_capacity(3);

    for preset in [
        SkinPreset::DarkFrosted,
        SkinPreset::LightMinimal,
        SkinPreset::HighContrast,
    ] {
        let params = base_params.with_skin(preset);
        let is_light = matches!(preset, SkinPreset::LightMinimal | SkinPreset::CoverHctLight);
        let cover_seed = if is_light {
            light_cover_seed
        } else {
            dark_cover_seed
        };
        let skin = build_lab_skin(params, cover_seed);
        let cover_image = match BrandCoverTheme::from_skin(&skin) {
            BrandCoverTheme::Dark => dark_cover_image.clone(),
            BrandCoverTheme::Light => light_cover_image.clone(),
        };
        let mut lyrics = LyricView::new(LyricStyle {
            font_size_dip: 15.5,
            translation_scale: 0.74,
            line_gap_dip: 10.0,
            translation_gap_dip: 2.0,
            horizontal_padding_dip: 10.0,
            weight: 600,
            translation_weight: 400,
            ..LyricStyle::default()
        });
        lyrics.set_policy(af_motion::MotionPolicy::Reduced);
        lyrics.set_document(Some(doc.clone()), "");
        let assets = LabAssets::prepare(
            renderer,
            device,
            queue,
            EXPORT_DPI,
            &skin,
            params,
            cover_image.clone(),
        )?;
        let mut hit_map = LabHitMap::default();
        let canvas = LabCanvas {
            params,
            skin: &skin,
            assets: &assets,
            dpi: EXPORT_DPI,
            native_dwm_active: false,
            is_playing: true,
            hovered_target: None,
            export_status: None,
            show_close_button: false,
            buttons: &buttons,
            marquee: &marquee,
            spectrum: &spectrum,
            peaks: &peaks,
        };
        let frame = canvas.build_frame(
            fonts,
            &mut lyrics,
            FROZEN_EXPORT_PLAYBACK_MS,
            0.0,
            &mut hit_map,
        );
        let target = offscreen::try_target(device, [w_px, h_px])?;
        let encoder = renderer.encode(device, queue, &target, &frame, fonts)?;
        let mut pixels = offscreen::read(device, queue, &target, encoder)?;
        offscreen::unpremultiply(&mut pixels);
        let name = format!("design-lab-{}.png", preset.as_str());
        image::save_buffer(
            directory.join(&name),
            &pixels,
            w_px,
            h_px,
            image::ColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
        images.push(name);
    }
    Ok(images)
}

pub(super) fn build_lab_skin(params: DesignLabParams, cover_seed: Rgba8) -> Skin {
    let mut skin = match params.skin {
        SkinPreset::DarkFrosted => Skin::builtin(BuiltinSkinId::DarkFrosted),
        SkinPreset::LightMinimal => Skin::builtin(BuiltinSkinId::LightMinimal),
        SkinPreset::HighContrast => Skin::builtin(BuiltinSkinId::HighContrast),
        SkinPreset::CoverHctDark => Skin::from_seed(cover_seed, true),
        SkinPreset::CoverHctLight => Skin::from_seed(cover_seed, false),
    };
    skin.icon_pack = params.icon_pack;

    let outer_r = params.outer_radius_dip();
    skin.radius.card_dip = outer_r;
    skin.radius.taskbar_dip = outer_r;
    skin.radius.md_dip = params.button_radius.radius_dip().min(16.0);

    let f = params.density.factor();
    let scale_sp = |v: f32| (v * f * 2.0).round() * 0.5;
    skin.spacing.xxs_dip = scale_sp(skin.spacing.xxs_dip).max(1.0);
    skin.spacing.xs_dip = scale_sp(skin.spacing.xs_dip).max(2.0);
    skin.spacing.sm_dip = scale_sp(skin.spacing.sm_dip).max(4.0);
    skin.spacing.md_dip = scale_sp(skin.spacing.md_dip).max(6.0);
    skin.spacing.lg_dip = scale_sp(skin.spacing.lg_dip).max(8.0);
    skin.spacing.xl_dip = scale_sp(skin.spacing.xl_dip).max(12.0);

    if skin.high_contrast {
        let solid = SurfaceMaterial::Solid {
            color: [
                skin.colors.card[0],
                skin.colors.card[1],
                skin.colors.card[2],
                255,
            ],
        };
        skin.surface_card = solid.clone();
        skin.surface_taskbar = solid;
        return skin;
    }

    match params.material.native_kind() {
        Some(kind) => {
            let tint = match skin.surface_card {
                SurfaceMaterial::NativeGlass { tint, .. } => tint,
                _ => skin.colors.card,
            };
            let blur = match kind {
                NativeBackdropKind::Acrylic => 18.0,
                NativeBackdropKind::Mica => 28.0,
                NativeBackdropKind::MicaAlt => 34.0,
            };
            let mat = SurfaceMaterial::NativeGlass {
                backdrop: kind,
                blur_dip: blur,
                tint,
            };
            skin.surface_card = mat.clone();
            skin.surface_taskbar = mat;
        }
        None => {
            let solid = SurfaceMaterial::Solid {
                color: [
                    skin.colors.card[0],
                    skin.colors.card[1],
                    skin.colors.card[2],
                    255,
                ],
            };
            skin.surface_card = solid.clone();
            skin.surface_taskbar = solid;
        }
    }
    skin
}

fn decode_brand_cover(png_bytes: &[u8], fallback_colors: ([u8; 3], [u8; 3], [u8; 3])) -> Vec<u8> {
    if let Ok(decoded) = image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png) {
        let rgba = decoded.into_rgba8();
        if rgba.width() == COVER_PX && rgba.height() == COVER_PX {
            return rgba.into_raw();
        }
        return image::imageops::resize(
            &rgba,
            COVER_PX,
            COVER_PX,
            image::imageops::FilterType::Lanczos3,
        )
        .into_raw();
    }
    generate_cover_art(fallback_colors.0, fallback_colors.1, fallback_colors.2)
}

/// 返回缓存的 `COVER_PX × COVER_PX` 品牌深/浅图标 RGBA8 像素。
pub(in crate::native) fn mock_brand_cover_rgba(theme: BrandCoverTheme) -> Vec<u8> {
    static DARK_CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    static LIGHT_CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    match theme {
        BrandCoverTheme::Dark => DARK_CACHE
            .get_or_init(|| {
                decode_brand_cover(
                    af_skin::brand::ICON_DARK_PNG,
                    ([255, 118, 92], [116, 76, 224], [28, 42, 96]),
                )
            })
            .clone(),
        BrandCoverTheme::Light => LIGHT_CACHE
            .get_or_init(|| {
                decode_brand_cover(
                    af_skin::brand::ICON_LIGHT_PNG,
                    ([42, 214, 198], [68, 128, 255], [20, 26, 72]),
                )
            })
            .clone(),
    }
}

pub(in crate::native) fn mock_cover_rgba_for_theme(
    preset: MockDataPreset,
    theme: BrandCoverTheme,
) -> Option<Vec<u8>> {
    match preset {
        MockDataPreset::NoCover => None,
        MockDataPreset::Standard | MockDataPreset::LongCjkMixed => {
            Some(mock_brand_cover_rgba(theme))
        }
    }
}

pub(in crate::native) fn mock_cover_rgba(preset: MockDataPreset) -> Option<Vec<u8>> {
    mock_cover_rgba_for_theme(preset, BrandCoverTheme::Dark)
}

fn generate_cover_art(c0: [u8; 3], c1: [u8; 3], c2: [u8; 3]) -> Vec<u8> {
    let side = COVER_PX as usize;
    let mut pixels = vec![0u8; side * side * 4];
    let center = (side as f32 - 1.0) * 0.5;
    for y in 0..side {
        for x in 0..side {
            let u = x as f32 / (side - 1) as f32;
            let v = y as f32 / (side - 1) as f32;
            let t = (u * 0.62 + v * 0.58).clamp(0.0, 1.0);
            let mix = |a: u8, b: u8, k: f32| -> f32 { f32::from(a) * (1.0 - k) + f32::from(b) * k };
            let (mut r, mut g, mut b) = if t < 0.55 {
                let k = t / 0.55;
                (
                    mix(c0[0], c1[0], k),
                    mix(c0[1], c1[1], k),
                    mix(c0[2], c1[2], k),
                )
            } else {
                let k = (t - 0.55) / 0.45;
                (
                    mix(c1[0], c2[0], k),
                    mix(c1[1], c2[1], k),
                    mix(c1[2], c2[2], k),
                )
            };
            let dx = x as f32 - center * 0.92;
            let dy = y as f32 - center * 0.88;
            let dist = dx.hypot(dy) / (side as f32 * 0.5);
            // 叠加柔和的唱片圆环高光，方便观察封面圆角裁切与质感。
            let glow = ((0.58 - dist).max(0.0) * 1.4).min(1.0);
            r = (r + glow * 42.0).min(255.0);
            g = (g + glow * 38.0).min(255.0);
            b = (b + glow * 52.0).min(255.0);
            if (0.28..0.32).contains(&dist) || (0.48..0.51).contains(&dist) {
                r *= 0.84;
                g *= 0.84;
                b *= 0.88;
            }
            if dist < 0.14 {
                r = r * 0.35 + 220.0 * 0.65;
                g = g * 0.35 + 228.0 * 0.65;
                b = b * 0.35 + 245.0 * 0.65;
            }
            let idx = (y * side + x) * 4;
            pixels[idx] = r.round() as u8;
            pixels[idx + 1] = g.round() as u8;
            pixels[idx + 2] = b.round() as u8;
            pixels[idx + 3] = 255;
        }
    }
    pixels
}

pub(super) fn extract_cover_seed(rgba: &[u8]) -> Rgba8 {
    let mut sum_r = 0u64;
    let mut sum_g = 0u64;
    let mut sum_b = 0u64;
    let mut weight_sum = 0u64;
    for &[r, g, b, a] in rgba.as_chunks::<4>().0.iter().step_by(4) {
        if a < 128 {
            continue;
        }
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let sat = u64::from(max_c - min_c);
        let w = 1 + (sat * sat) / 64;
        sum_r += u64::from(r) * w;
        sum_g += u64::from(g) * w;
        sum_b += u64::from(b) * w;
        weight_sum += w;
    }
    if weight_sum == 0 {
        return [96, 168, 255, 255];
    }
    [
        (sum_r / weight_sum) as u8,
        (sum_g / weight_sum) as u8,
        (sum_b / weight_sum) as u8,
        255,
    ]
}

pub(in crate::native) fn mock_lyrics() -> LyricsDocument {
    LyricsDocument {
        format: Format::Yrc,
        content: LyricsContent::Lyrics,
        lines: vec![
            Line {
                start_ms: 0,
                end_ms: 3800,
                text: "城市灯海落进半透明的窗".into(),
                translation: Some("City lights drift across the frosted glass".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 3800,
                end_ms: 8200,
                text: "星光沿着边缘轻声流淌".into(),
                translation: Some("Starlight softly traces every rounded edge".into()),
                romanization: None,
                words: vec![
                    Word {
                        start_ms: 3800,
                        end_ms: 5000,
                        text: "星光".into(),
                    },
                    Word {
                        start_ms: 5000,
                        end_ms: 6100,
                        text: "沿着".into(),
                    },
                    Word {
                        start_ms: 6100,
                        end_ms: 7100,
                        text: "边缘".into(),
                    },
                    Word {
                        start_ms: 7100,
                        end_ms: 8200,
                        text: "轻声流淌".into(),
                    },
                ],
                is_background: false,
            },
            Line {
                start_ms: 8200,
                end_ms: 12400,
                text: "把噪点留在夜晚之外".into(),
                translation: Some("Leave all the noise outside the quiet night".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
            Line {
                start_ms: 12400,
                end_ms: 16500,
                text: "每一帧都保持克制与通透".into(),
                translation: Some("Every single frame stays calm and clear".into()),
                romanization: None,
                words: vec![],
                is_background: false,
            },
        ],
    }
}

pub(super) fn mock_spectrum(bands: usize, phase: f32) -> Vec<f32> {
    (0..bands)
        .map(|i| {
            let u = i as f32 / bands.max(1) as f32;
            (0.16 + 0.72 * (u * PI).sin() * (0.58 + 0.42 * (i as f32 * 0.85 + phase).sin()))
                .clamp(0.08, 0.96)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::preferences::Preferences;

    #[test]
    fn brand_cover_rgba_is_deterministic_distinct_and_yields_hct_seed() {
        let expected_len = (COVER_PX * COVER_PX * 4) as usize;
        let dark_a = mock_brand_cover_rgba(BrandCoverTheme::Dark);
        let dark_b = mock_brand_cover_rgba(BrandCoverTheme::Dark);
        let light_a = mock_brand_cover_rgba(BrandCoverTheme::Light);
        let light_b = mock_brand_cover_rgba(BrandCoverTheme::Light);

        assert_eq!(dark_a.len(), expected_len);
        assert_eq!(light_a.len(), expected_len);
        assert_eq!(dark_a, dark_b);
        assert_eq!(light_a, light_b);
        assert_ne!(dark_a, light_a);
        assert!(Preferences::dominant_cover_seed(&dark_a).is_some());
        assert!(Preferences::dominant_cover_seed(&light_a).is_some());
    }

    #[test]
    fn mock_cover_rgba_for_theme_preserves_no_cover_none() {
        assert!(
            mock_cover_rgba_for_theme(MockDataPreset::NoCover, BrandCoverTheme::Dark).is_none()
        );
        assert!(
            mock_cover_rgba_for_theme(MockDataPreset::NoCover, BrandCoverTheme::Light).is_none()
        );
        assert!(
            mock_cover_rgba_for_theme(MockDataPreset::Standard, BrandCoverTheme::Dark).is_some()
        );
        assert!(
            mock_cover_rgba_for_theme(MockDataPreset::Standard, BrandCoverTheme::Light).is_some()
        );
    }

    #[test]
    fn brand_cover_theme_maps_skin_polarity() {
        assert_eq!(
            BrandCoverTheme::from_skin(&Skin::builtin(BuiltinSkinId::DarkFrosted)),
            BrandCoverTheme::Dark
        );
        assert_eq!(
            BrandCoverTheme::from_skin(&Skin::builtin(BuiltinSkinId::HighContrast)),
            BrandCoverTheme::Dark
        );
        assert_eq!(
            BrandCoverTheme::from_skin(&Skin::builtin(BuiltinSkinId::LightMinimal)),
            BrandCoverTheme::Light
        );
    }
}
