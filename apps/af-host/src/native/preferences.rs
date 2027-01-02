use std::{
    collections::BTreeSet,
    sync::{Arc, OnceLock},
    time::Duration,
};

use af_client::{query_async, watch_bus_async};
use af_components::{Block, Layout, Mode, PresetId, STEP_DIP, Surface};
use af_contract::{
    Command, ErrorCode, Reply,
    bus::{Cursor, Payload, Topic},
    plugins::{PluginInstallState, PluginManifest, PluginSettings, builtin_catalog},
    settings::{
        AccentSource, AppearanceSettings, BackdropPreference, BlurredCoverStyle, CoverHoverMode,
        CoverProgressMode, DesktopCardPlacement, DisplaySettings, FloatingBarSettings, FrostTint,
        HoverControlsMode, InteractionSettings, LyricFillStyle, LyricHighlightGranularity,
        LyricMotionStyle, LyricWordEffect, MediaBarVisualSettings, MetricKind, MetricsLayoutMode,
        MetricsSettings, MetricsVisualStyle, NotificationSettings, PluginAccentOverride,
        PluginSurfaceOverride, QuickControlButton, QuickLaunchMode, QuickLaunchSettings,
        SpectrumColorMode, SpectrumSourceMode, SpectrumStyle, SurfaceMode, TaskbarPlacementMode,
        TextAlignMode, TextLayoutMode, TimerSettings, TimerSizeTier,
    },
};
use af_skin::{
    IconPackId, NativeBackdropKind, Rgba8, Skin, SurfaceMaterial, SystemEnv, parse_hex_rgba,
};
use af_taskbar::{Alignment, Anchor, EdgeAlign, Island, Probe, Span, safe_segments};
use tokio::sync::watch;
use windows::Win32::{
    Graphics::Gdi::{COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor},
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{
            SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
        },
    },
};

const BUS_WAIT: Duration = Duration::from_secs(60);

/// 返回当前配置的悬停控制条模式（透传 `Off` / `External` / `InlineBlur`）。
pub(super) const fn effective_hover_controls_mode(mode: HoverControlsMode) -> HoverControlsMode {
    mode
}

/// 返回当前配置的封面悬停模式：将历史 `Off` 收敛为 `Zoom`，其余（`Preview` / `Zoom` / `None`）原样透传。
pub(super) const fn effective_cover_hover_mode(mode: CoverHoverMode) -> CoverHoverMode {
    match mode {
        CoverHoverMode::Off => CoverHoverMode::Zoom,
        other => other,
    }
}

/// 运行期收敛无媒体小音符快启模式：统一收敛至 `SelectThenLaunch`（滚轮仅切换不自动冷启）。
pub(super) const fn effective_quick_launch_mode(_mode: QuickLaunchMode) -> QuickLaunchMode {
    QuickLaunchMode::SelectThenLaunch
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Palette {
    pub ink: [u8; 3],
    pub surface: [u8; 3],
    pub background: bool,
    pub high_contrast: bool,
}

impl Palette {
    fn resolve(appearance: &AppearanceSettings, system: SystemAppearance) -> Self {
        let env = SystemEnv {
            system_light: system.light,
            transparency_enabled: system.transparency,
            system_high_contrast: system
                .contrast
                .map(|([r, g, b], [sr, sg, sb])| ([r, g, b, 255], [sr, sg, sb, 255])),
            system_accent: system.accent,
        };
        let resolved = Skin::resolve(&appearance.theme, env);
        let [ir, ig, ib, _] = resolved.skin.colors.foreground;
        let [sr, sg, sb, _] = resolved.skin.colors.surface;
        Self {
            ink: [ir, ig, ib],
            surface: [sr, sg, sb],
            background: appearance.taskbar_background,
            high_contrast: resolved.skin.high_contrast,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SystemAppearanceSnapshot {
    pub light: bool,
    pub transparency: bool,
    pub contrast: Option<([u8; 3], [u8; 3])>,
    pub accent: Option<Rgba8>,
}

impl SystemAppearanceSnapshot {
    pub(super) fn read() -> Self {
        Self {
            light: super::menu::system_light_theme().unwrap_or(false),
            transparency: super::menu::system_transparency(),
            contrast: system_contrast(),
            accent: super::menu::system_accent_color(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SystemAppearance {
    light: bool,
    transparency: bool,
    contrast: Option<([u8; 3], [u8; 3])>,
    accent: Option<Rgba8>,
}

impl Default for SystemAppearance {
    fn default() -> Self {
        Self {
            light: false,
            transparency: true,
            contrast: None,
            accent: None,
        }
    }
}

impl SystemAppearance {
    fn read() -> Self {
        let snap = SystemAppearanceSnapshot::read();
        Self {
            light: snap.light,
            transparency: snap.transparency,
            contrast: snap.contrast,
            accent: snap.accent,
        }
    }
}

pub(super) fn system_contrast() -> Option<([u8; 3], [u8; 3])> {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: 只读系统外观，HIGHCONTRASTW 在调用完成前有效。
    unsafe {
        (SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some((&raw mut contrast).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && contrast.dwFlags.contains(HCF_HIGHCONTRASTON))
        .then(|| {
            let rgb = |color: u32| {
                let [r, g, b, _] = color.to_le_bytes();
                [r, g, b]
            };
            (
                rgb(GetSysColor(COLOR_WINDOWTEXT)),
                rgb(GetSysColor(COLOR_WINDOW)),
            )
        })
    }
}

#[derive(Clone)]
pub(super) struct Preferences {
    display: DisplaySettings,
    pub palette: Palette,
    pub quick_launch: QuickLaunchSettings,
    pub appearance: AppearanceSettings,
    pub media_bar: MediaBarVisualSettings,
    pub interaction: InteractionSettings,
    pub notifications: NotificationSettings,
    pub plugins: PluginSettings,
    pub timer: TimerSettings,
    pub metrics: MetricsSettings,
    pub plugins_enabled: bool,
    pub desktop_cards: Vec<DesktopCardPlacement>,
    pub floating_bar: FloatingBarSettings,
    pub system_light: bool,
    pub system_transparency: bool,
    pub system_contrast: Option<([u8; 3], [u8; 3])>,
    pub system_accent: Option<Rgba8>,
}

impl Default for Preferences {
    fn default() -> Self {
        let display = DisplaySettings::default();
        let appearance = AppearanceSettings::default();
        let system = SystemAppearance::default();
        let desktop_cards = display.desktop_cards.clone();
        let floating_bar = display.floating_bar.clone();
        Self {
            display,
            palette: Palette::resolve(&appearance, system),
            quick_launch: QuickLaunchSettings::default(),
            appearance,
            media_bar: MediaBarVisualSettings::default(),
            interaction: InteractionSettings::default(),
            notifications: NotificationSettings::default(),
            plugins: PluginSettings::default(),
            timer: TimerSettings::default(),
            metrics: MetricsSettings::default(),
            plugins_enabled: true,
            desktop_cards,
            floating_bar,
            system_light: system.light,
            system_transparency: system.transparency,
            system_contrast: system.contrast,
            system_accent: system.accent,
        }
    }
}

/// `CenterAdjacent` 贴靠居中按钮区时的选边迟滞带宽度（单位：DIP）。
pub(super) const CENTER_ADJACENT_HYSTERESIS_DIP: f64 = 48.0;

/// `CenterAdjacent` 贴靠居中任务栏按钮区时的选边记忆（配合 48 DIP 迟滞带防左右乒乓横跳）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CenterAdjacentSide {
    Left,
    Right,
}

/// 结合用户对齐模式与当前任务栏探测快照推导主岛锚点、对齐边及基础偏移（DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PlacementSpec {
    pub anchor: Anchor,
    pub edge_align: EdgeAlign,
    pub base_offset_dip: f64,
}

fn left_anchor(probe: Option<&Probe>) -> Anchor {
    if probe.is_some_and(|p| {
        p.anchor_spans.contains_key(&Anchor::Widgets) || p.anchors.contains_key(&Anchor::Widgets)
    }) {
        Anchor::Widgets
    } else {
        Anchor::Start
    }
}

fn leftmost_placement(probe: Option<&Probe>) -> PlacementSpec {
    let anchor = left_anchor(probe);
    let base_offset_dip = probe.map_or(0.0, |p| {
        let anchor_px = p.anchor(anchor);
        if anchor_px == 0 {
            0.0
        } else {
            -f64::from(anchor_px) * 96.0 / f64::from(p.identity.dpi.max(96))
        }
    });
    PlacementSpec {
        anchor,
        edge_align: EdgeAlign::Start,
        base_offset_dip,
    }
}

fn side_spaces(probe: &Probe, left_edge: i32, right_edge: i32) -> (i32, i32) {
    let safe = safe_segments(probe.identity.length_px, &probe.occupied);
    let left_space = safe
        .iter()
        .filter(|seg| seg.start < left_edge)
        .map(|seg| seg.end.min(left_edge).saturating_sub(seg.start).max(0))
        .max()
        .unwrap_or(0);
    let right_space = safe
        .iter()
        .filter(|seg| seg.end > right_edge)
        .map(|seg| seg.end.saturating_sub(seg.start.max(right_edge)).max(0))
        .max()
        .unwrap_or(0);
    (left_space, right_space)
}

fn buttons_span_of(probe: &Probe) -> Option<Span> {
    probe.anchor_span(Anchor::Buttons).or_else(|| {
        probe
            .anchors
            .get(&Anchor::Buttons)
            .map(|&s| Span { start: s, end: s })
    })
}

#[cfg(test)]
pub(super) fn resolve_taskbar_placement(
    mode: TaskbarPlacementMode,
    probe: Option<&Probe>,
    min_width_dip: f64,
) -> PlacementSpec {
    let mut side = None;
    resolve_taskbar_placement_with_side(mode, probe, min_width_dip, &mut side)
}

pub(super) fn resolve_taskbar_placement_with_side(
    mode: TaskbarPlacementMode,
    probe: Option<&Probe>,
    min_width_dip: f64,
    last_side: &mut Option<CenterAdjacentSide>,
) -> PlacementSpec {
    if mode != TaskbarPlacementMode::CenterAdjacent {
        *last_side = None;
    }
    match mode {
        TaskbarPlacementMode::Left => leftmost_placement(probe),
        TaskbarPlacementMode::Right => PlacementSpec {
            anchor: Anchor::Tray,
            edge_align: EdgeAlign::End,
            base_offset_dip: 0.0,
        },
        TaskbarPlacementMode::CenterAdjacent => {
            let Some(probe) = probe else {
                return PlacementSpec {
                    anchor: Anchor::Buttons,
                    edge_align: EdgeAlign::End,
                    base_offset_dip: 0.0,
                };
            };
            let Some(buttons_span) = buttons_span_of(probe) else {
                return PlacementSpec {
                    anchor: Anchor::Buttons,
                    edge_align: EdgeAlign::End,
                    base_offset_dip: 0.0,
                };
            };
            let (left_space, right_space) =
                side_spaces(probe, buttons_span.start, buttons_span.end);
            let buttons_anchor = probe.anchor(Anchor::Buttons);
            let dpi = f64::from(probe.identity.dpi.max(96));
            let hysteresis_px = (CENTER_ADJACENT_HYSTERESIS_DIP * dpi / 96.0).round() as i32;
            let side = match *last_side {
                Some(CenterAdjacentSide::Left) => {
                    if right_space > left_space.saturating_add(hysteresis_px) {
                        CenterAdjacentSide::Right
                    } else {
                        CenterAdjacentSide::Left
                    }
                }
                Some(CenterAdjacentSide::Right) => {
                    if left_space > right_space.saturating_add(hysteresis_px) {
                        CenterAdjacentSide::Left
                    } else {
                        CenterAdjacentSide::Right
                    }
                }
                None => {
                    if right_space > left_space {
                        CenterAdjacentSide::Right
                    } else {
                        CenterAdjacentSide::Left
                    }
                }
            };
            *last_side = Some(side);
            match side {
                CenterAdjacentSide::Right => PlacementSpec {
                    anchor: Anchor::Buttons,
                    edge_align: EdgeAlign::Start,
                    base_offset_dip: f64::from(buttons_span.end - buttons_anchor) * 96.0 / dpi,
                },
                CenterAdjacentSide::Left => PlacementSpec {
                    anchor: Anchor::Buttons,
                    edge_align: EdgeAlign::End,
                    base_offset_dip: f64::from(buttons_span.start - buttons_anchor) * 96.0 / dpi,
                },
            }
        }
        TaskbarPlacementMode::Auto => {
            let Some(probe) = probe else {
                return leftmost_placement(None);
            };
            if probe.alignment == Some(Alignment::Left) {
                return PlacementSpec {
                    anchor: Anchor::Tray,
                    edge_align: EdgeAlign::End,
                    base_offset_dip: 0.0,
                };
            }
            let mid = probe.identity.length_px / 2;
            let (left_edge, right_edge) =
                buttons_span_of(probe).map_or((mid, mid), |s| (s.start, s.end));
            let (left_space, right_space) = side_spaces(probe, left_edge, right_edge);
            let min_px =
                (min_width_dip * f64::from(probe.identity.dpi.max(96)) / 96.0).round() as i32;
            if left_space >= min_px || left_space >= right_space {
                leftmost_placement(Some(probe))
            } else {
                PlacementSpec {
                    anchor: Anchor::Tray,
                    edge_align: EdgeAlign::End,
                    base_offset_dip: 0.0,
                }
            }
        }
    }
}

impl Preferences {
    pub(super) fn with_system_appearance(&self, snap: SystemAppearanceSnapshot) -> Self {
        let system = SystemAppearance {
            light: snap.light,
            transparency: snap.transparency,
            contrast: snap.contrast,
            accent: snap.accent,
        };
        let mut next = self.clone();
        next.palette = Palette::resolve(&next.appearance, system);
        next.system_light = snap.light;
        next.system_transparency = snap.transparency;
        next.system_contrast = snap.contrast;
        next.system_accent = snap.accent;
        next
    }

    fn plugin_state(&self, plugin_id: &str) -> Option<PluginInstallState> {
        static CATALOG: OnceLock<Vec<PluginManifest>> = OnceLock::new();
        CATALOG
            .get_or_init(builtin_catalog)
            .iter()
            .find(|manifest| manifest.id == plugin_id)
            .map(|manifest| self.plugins.resolve_state(manifest))
    }

    pub fn timer_plugin_enabled(&self) -> bool {
        self.plugins_enabled
            && (self.timer.enabled
                || self.plugin_state("timer") == Some(PluginInstallState::Enabled))
            && !matches!(
                self.plugin_state("timer"),
                Some(PluginInstallState::InstalledDisabled | PluginInstallState::Quarantined)
            )
    }

    pub fn timer_taskbar_enabled(&self) -> bool {
        self.timer_plugin_enabled() && self.timer.show_in_taskbar
    }

    pub fn timer_desktop_card_enabled(&self) -> bool {
        self.timer_plugin_enabled() && self.timer.show_desktop_card
    }

    pub fn metrics_plugin_enabled(&self) -> bool {
        self.plugins_enabled
            && (self.metrics.enabled
                || self.plugin_state("metrics") == Some(PluginInstallState::Enabled))
            && !matches!(
                self.plugin_state("metrics"),
                Some(PluginInstallState::InstalledDisabled | PluginInstallState::Quarantined)
            )
    }

    pub fn metrics_taskbar_enabled(&self) -> bool {
        self.metrics_plugin_enabled() && self.metrics.show_in_taskbar
    }

    pub const fn timer_pomodoro_config(&self) -> af_contract::timer::PomodoroConfig {
        self.timer.pomodoro_config()
    }

    pub fn media_taskbar_enabled(&self) -> bool {
        self.display.enabled_modes.contains(&Mode::Taskbar)
            && !matches!(
                self.plugin_state("media_bar"),
                Some(PluginInstallState::InstalledDisabled | PluginInstallState::Quarantined)
            )
    }

    pub fn taskbar_enabled(&self) -> bool {
        self.media_taskbar_enabled()
            || self.timer_taskbar_enabled()
            || self.metrics_taskbar_enabled()
    }

    pub fn desktop_card_enabled(&self) -> bool {
        self.display.enabled_modes.contains(&Mode::DesktopCard)
            && !matches!(
                self.plugin_state("media_card"),
                Some(PluginInstallState::InstalledDisabled | PluginInstallState::Quarantined)
            )
    }

    #[cfg(test)]
    pub(super) fn floating_bar_enabled(&self) -> bool {
        self.display.enabled_modes.contains(&Mode::Floating)
            && self.plugin_state("floating_bar") == Some(PluginInstallState::Enabled)
    }

    pub fn desktop_card_placement(
        &self,
        card_id: &str,
        display_id: &str,
    ) -> Option<&DesktopCardPlacement> {
        self.desktop_cards.iter().find(|entry| {
            entry.card_id == card_id && entry.display_id.eq_ignore_ascii_case(display_id)
        })
    }

    /// 采样 RGBA8 像素并提取多候选鲜艳主色簇（统一复用 `af_skin::extract_cover_seed`）。
    pub fn dominant_cover_seed(rgba: &[u8]) -> Option<Rgba8> {
        af_skin::extract_cover_seed(rgba)
    }

    /// 判断当前主题配置是否跟随系统（或真实任务栏采样亮度）切换深浅色。
    pub fn theme_follows_system(&self) -> bool {
        if self.system_contrast.is_some() {
            return false;
        }
        let trimmed = self.appearance.theme.trim();
        trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case(af_skin::FOLLOW_SYSTEM_ID)
            || trimmed.eq_ignore_ascii_case("system")
            || af_skin::BuiltinSkinId::from_id_or_alias(trimmed).is_none()
    }

    /// 结合外观设置、封面取色与系统环境构建完整共享 `Skin`（含 `appearance.font_weight` 推导后的 `typography.weights`）。
    pub fn resolve_skin(&self, cover_pixels: Option<&[u8]>) -> Skin {
        self.resolve_skin_with_light(cover_pixels, None)
    }

    /// 解析全部顶层独立玻璃表面（桌面卡片、弹窗、菜单、气泡、预览卡、切歌通知）的唯一共享皮肤。
    /// 跟随系统模式下严格仅依据 `SystemUsesLightTheme`，禁止传入任务栏局部 `sampled_is_light`。
    pub fn resolve_independent_surface_skin(&self, cover_pixels: Option<&[u8]>) -> Skin {
        self.resolve_skin_with_light(cover_pixels, None)
    }

    /// 解析桌面卡片皮肤：默认继承全局外观；若卡片存在局部主题、材质或强调色覆写则仅覆写对应字段，
    /// 与任务栏三岛完全解耦。跟随系统模式下严格仅依据 `SystemUsesLightTheme`，禁止传入任务栏局部 `sampled_is_light`。
    pub fn resolve_desktop_card_skin(
        &self,
        card_id: &str,
        display_id: &str,
        cover_pixels: Option<&[u8]>,
    ) -> Skin {
        let placement = self
            .desktop_card_placement(card_id, display_id)
            .or_else(|| self.desktop_card_placement(card_id, "primary"))
            .or_else(|| {
                self.desktop_cards
                    .iter()
                    .find(|entry| entry.card_id == card_id)
            });
        let Some(placement) = placement else {
            return self.resolve_independent_surface_skin(cover_pixels);
        };
        if placement.theme_override.is_none()
            && placement.backdrop_override.is_none()
            && placement.accent_override.is_follow_global()
        {
            return self.resolve_independent_surface_skin(cover_pixels);
        }
        let mut appearance = self.appearance.clone();
        if let Some(theme) = placement
            .theme_override
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            appearance.theme = theme.to_owned();
        }
        if let Some(backdrop) = placement.backdrop_override {
            appearance.native_backdrop = backdrop;
        }
        let accent_override =
            (!placement.accent_override.is_follow_global()).then_some(&placement.accent_override);
        self.resolve_skin_for_appearance_and_accent(
            &appearance,
            accent_override,
            cover_pixels,
            None,
            None,
        )
    }

    /// 解析插件独立顶层玻璃表面（如专属编辑浮卡、计时器桌面卡）皮肤：叠加插件独立强调色覆写，
    /// 且严格不传入任务栏局部亮度采样。
    pub fn resolve_plugin_independent_skin(
        &self,
        accent_override: &PluginAccentOverride,
        cover_pixels: Option<&[u8]>,
    ) -> Skin {
        if accent_override.is_follow_global() {
            return self.resolve_independent_surface_skin(cover_pixels);
        }
        self.resolve_skin_for_appearance_and_accent(
            &self.appearance,
            Some(accent_override),
            cover_pixels,
            None,
            None,
        )
    }

    /// 专用于嵌入式半透任务栏插件岛：叠加插件独立强调色覆写与任务栏局部采样亮度校准。
    pub fn resolve_plugin_skin_with_taskbar_sample(
        &self,
        accent_override: &PluginAccentOverride,
        cover_pixels: Option<&[u8]>,
        light_override: Option<bool>,
        bg_luminance: Option<f64>,
    ) -> Skin {
        self.resolve_skin_for_appearance_and_accent(
            &self.appearance,
            (!accent_override.is_follow_global()).then_some(accent_override),
            cover_pixels,
            light_override,
            bg_luminance,
        )
    }

    /// 同 `resolve_skin`，并允许在主题跟随系统时以任务栏真实采样明暗覆盖 `SystemUsesLightTheme`。
    pub fn resolve_skin_with_light(
        &self,
        cover_pixels: Option<&[u8]>,
        light_override: Option<bool>,
    ) -> Skin {
        self.resolve_skin_for_appearance_and_accent(
            &self.appearance,
            None,
            cover_pixels,
            light_override,
            None,
        )
    }

    fn resolve_skin_for_appearance_and_accent(
        &self,
        appearance: &AppearanceSettings,
        accent_override: Option<&PluginAccentOverride>,
        cover_pixels: Option<&[u8]>,
        light_override: Option<bool>,
        bg_luminance: Option<f64>,
    ) -> Skin {
        let follows_system = self.system_contrast.is_none() && {
            let trimmed = appearance.theme.trim();
            trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case(af_skin::FOLLOW_SYSTEM_ID)
                || trimmed.eq_ignore_ascii_case("system")
                || af_skin::BuiltinSkinId::from_id_or_alias(trimmed).is_none()
        };
        let effective_light = if follows_system {
            light_override.unwrap_or(self.system_light)
        } else {
            self.system_light
        };
        let env = SystemEnv {
            system_light: effective_light,
            transparency_enabled: self.system_transparency,
            system_high_contrast: self
                .system_contrast
                .map(|([r, g, b], [sr, sg, sb])| ([r, g, b, 255], [sr, sg, sb, 255])),
            system_accent: self.system_accent,
        };
        let mut skin = Skin::resolve(&appearance.theme, env).skin;

        if !skin.high_contrast {
            let (effective_source, effective_hex) = match accent_override {
                Some(ov) => ov.resolve_source(
                    appearance.accent_source,
                    appearance.custom_accent_hex.as_deref(),
                ),
                None => (
                    appearance.accent_source,
                    appearance.custom_accent_hex.as_deref(),
                ),
            };
            // 统一封面取色回退策略：无媒体、无封面或无法提取有效 HCT 主色时，平滑回退至 Windows DWM 系统强调色。
            let seed = match effective_source {
                AccentSource::System => env.system_accent,
                AccentSource::FromCover => cover_pixels
                    .and_then(Self::dominant_cover_seed)
                    .or(env.system_accent),
                AccentSource::Custom => effective_hex
                    .and_then(|hex| parse_hex_rgba(hex).ok())
                    .or(env.system_accent),
            };
            if let Some(seed) = seed {
                let lum_opt = if follows_system { bg_luminance } else { None };
                skin.apply_accent_seed_with_bg_luminance(seed, lum_opt);
            }
        }

        if let Some(pack) = IconPackId::from_id(&appearance.icon_pack) {
            skin.icon_pack = pack;
        }
        if let Some(family) = appearance
            .font_family
            .as_deref()
            .map(str::trim)
            .filter(|family| !family.is_empty())
        {
            skin.typography.sans_family = family.to_owned();
        }
        let scale = f32::from(appearance.text_scale_percent.clamp(80, 130)) / 100.0;
        if (scale - 1.0).abs() > f32::EPSILON {
            skin.typography.ui_base_px *= scale;
            skin.typography.mono_px *= scale;
            skin.typography.taskbar_primary_dip *= scale;
            skin.typography.taskbar_secondary_dip *= scale;
            skin.typography.card_title_dip *= scale;
            skin.typography.card_body_dip *= scale;
            skin.typography.caption_dip *= scale;
            skin.typography.toolbar_label_dip *= scale;
            skin.typography.tooltip_dip *= scale;
            skin.typography.popover_heading_dip *= scale;
            skin.typography.popover_title_dip *= scale;
            skin.typography.popover_body_dip *= scale;
            skin.typography.popover_caption_dip *= scale;
            skin.typography.lyric_desktop_dip *= scale;
            skin.typography.metric_label_dip *= scale;
            skin.typography.metric_value_dip *= scale;
        }
        let target_weight = appearance.font_weight.clamp(100, 900);
        let weight_delta = i32::from(target_weight) - 500;
        if weight_delta != 0 {
            let shift = |base: u16| (i32::from(base) + weight_delta).clamp(100, 900) as u16;
            skin.typography.weights.regular = shift(skin.typography.weights.regular);
            skin.typography.weights.medium = shift(skin.typography.weights.medium);
            let shifted_semi = shift(skin.typography.weights.semibold);
            // 未显式选择 Bold (>= 700) 时限制 semibold 在 640 以下，避免微软雅黑汉字误吸 700。
            skin.typography.weights.semibold = if target_weight < 700 {
                shifted_semi.min(640)
            } else {
                shifted_semi
            };
            skin.typography.weights.bold = shift(skin.typography.weights.bold);
        }

        skin.apply_button_icon_size_dip(f32::from(appearance.button_icon_size_dip));

        if skin.high_contrast || !env.transparency_enabled {
            skin.bloom.enabled = false;
            if !env.transparency_enabled {
                skin.colors.surface[3] = 255;
                skin.colors.card[3] = 255;
                skin.colors.popover[3] = 255;
                for stop in &mut skin.colors.card_gradient {
                    stop[3] = 255;
                }
            }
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
        } else {
            let backdrop_kind = match appearance.native_backdrop {
                BackdropPreference::Acrylic => Some(NativeBackdropKind::Acrylic),
                BackdropPreference::Mica => Some(NativeBackdropKind::Mica),
                BackdropPreference::MicaAlt => Some(NativeBackdropKind::MicaAlt),
                BackdropPreference::Solid => None,
            };
            match backdrop_kind {
                Some(backdrop) => {
                    let strength_scale =
                        0.5 + f32::from(appearance.frost_strength.min(100)) / 100.0;
                    let apply_material = |material: &mut SurfaceMaterial, fallback_blur: f32| {
                        let (base_blur, base_tint) = match *material {
                            SurfaceMaterial::NativeGlass { blur_dip, tint, .. } => (blur_dip, tint),
                            _ => (fallback_blur, skin.colors.card),
                        };
                        *material = SurfaceMaterial::NativeGlass {
                            backdrop,
                            blur_dip: (base_blur * strength_scale).clamp(0.0, 96.0),
                            tint: apply_frost_tint(base_tint, appearance.frost_tint),
                        };
                    };
                    apply_material(&mut skin.surface_card, 16.0);
                    apply_material(&mut skin.surface_taskbar, 6.0);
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
        }
        skin
    }

    fn main_position(&self, display: &str) -> &af_components::Island {
        static DEFAULT_MEDIA: OnceLock<Layout> = OnceLock::new();
        let layout = self
            .display
            .layout(display, Mode::Taskbar)
            .unwrap_or_else(|| DEFAULT_MEDIA.get_or_init(|| PresetId::MediaBar.materialize()));
        let Surface::Taskbar { islands } = &layout.surface else {
            unreachable!()
        };
        &islands[0]
    }

    pub fn taskbar_layout(&self, display: &str) -> Layout {
        self.display
            .layout(display, Mode::Taskbar)
            .cloned()
            .unwrap_or_else(|| PresetId::MediaBar.materialize())
    }

    /// 返回单套统一的任务栏有效布局：计时器/性能监控等独立插件开启即默认独立成岛，与媒体状态彻底解耦。
    pub fn effective_taskbar_layout(&self, display_id: &str) -> Layout {
        let mut layout = self.taskbar_layout(display_id);
        if let Surface::Taskbar { islands } = &mut layout.surface {
            let show_timer = self.timer_taskbar_enabled();
            let show_metrics = self.metrics_taskbar_enabled();
            let has_timer = islands
                .iter()
                .flat_map(|i| i.blocks.iter())
                .any(|b| b.unit == af_components::Unit::Timer);
            if show_timer {
                if !has_timer {
                    let timer_id = if islands.iter().any(|i| i.id == "timer") {
                        "detached-timer".into()
                    } else {
                        "timer".into()
                    };
                    islands.push(af_components::Island {
                        id: timer_id,
                        anchor: Anchor::Tray,
                        offset_dip: -16,
                        priority: 1,
                        width: af_taskbar::Width::Fixed,
                        blocks: vec![Block {
                            unit: af_components::Unit::Timer,
                            visible: true,
                            steps: af_components::Unit::Timer
                                .spec()
                                .bounds(Mode::Taskbar)
                                .map_or(3, |b| b.default.max(3).min(b.max)),
                        }],
                    });
                } else {
                    for island in islands.iter_mut() {
                        for block in island.blocks.iter_mut() {
                            if block.unit == af_components::Unit::Timer {
                                block.visible = true;
                            }
                        }
                    }
                }
            } else if has_timer {
                islands.retain(|island| {
                    island.id == "main"
                        || island
                            .blocks
                            .iter()
                            .any(|block| block.unit != af_components::Unit::Timer)
                });
                for island in islands.iter_mut() {
                    for block in island.blocks.iter_mut() {
                        if block.unit == af_components::Unit::Timer {
                            block.visible = false;
                        }
                    }
                }
            }

            let has_metrics = islands
                .iter()
                .flat_map(|i| i.blocks.iter())
                .any(|b| b.unit == af_components::Unit::Metrics);
            if show_metrics {
                if !has_metrics {
                    let metrics_id = if islands.iter().any(|i| i.id == "metrics") {
                        "detached-metrics".into()
                    } else {
                        "metrics".into()
                    };
                    islands.push(af_components::Island {
                        id: metrics_id,
                        anchor: Anchor::Tray,
                        offset_dip: -160,
                        priority: 0,
                        width: af_taskbar::Width::Fixed,
                        blocks: vec![Block {
                            unit: af_components::Unit::Metrics,
                            visible: true,
                            steps: af_components::Unit::Metrics
                                .spec()
                                .bounds(Mode::Taskbar)
                                .map_or(2, |b| b.default),
                        }],
                    });
                } else {
                    for island in islands.iter_mut() {
                        for block in island.blocks.iter_mut() {
                            if block.unit == af_components::Unit::Metrics {
                                block.visible = true;
                            }
                        }
                    }
                }
            } else if has_metrics {
                islands.retain(|island| {
                    island.id == "main"
                        || island
                            .blocks
                            .iter()
                            .any(|block| block.unit != af_components::Unit::Metrics)
                });
                for island in islands.iter_mut() {
                    for block in island.blocks.iter_mut() {
                        if block.unit == af_components::Unit::Metrics {
                            block.visible = false;
                        }
                    }
                }
            }

            if !self.media_taskbar_enabled() {
                for island in islands.iter_mut() {
                    for block in island.blocks.iter_mut() {
                        let keep_timer = block.unit == af_components::Unit::Timer && show_timer;
                        let keep_metrics =
                            block.unit == af_components::Unit::Metrics && show_metrics;
                        if !keep_timer && !keep_metrics {
                            block.visible = false;
                        }
                    }
                }
            }
        }
        layout
    }

    pub fn with_taskbar_layout(&self, display: &str, layout: Option<Layout>) -> Self {
        let mut next = self.clone();
        let _ = next
            .display
            .set_layout(display.to_owned(), Mode::Taskbar, layout);
        next
    }
}

macro_rules! merge_opts {
    ($dst:expr, $src:expr, $($field:ident),+ $(,)?) => {
        $(if let Some(val) = $src.$field {
            $dst.$field = Some(val);
        })+
    };
}

macro_rules! apply_fields {
    ($dirty:expr; $($dst:expr => $val:expr),+ $(,)?) => {
        $(apply_opt(&mut $dst, $val, &mut $dirty);)+
    };
}

fn apply_opt<T: PartialEq>(dst: &mut T, value: Option<T>, dirty: &mut bool) {
    if let Some(v) = value
        && *dst != v
    {
        *dst = v;
        *dirty = true;
    }
}

fn apply_trimmed_text(dst: &mut String, value: Option<&str>, dirty: &mut bool) {
    if let Some(raw) = value {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !trimmed.chars().any(char::is_control) && dst.as_str() != trimmed
        {
            *dst = trimmed.to_owned();
            *dirty = true;
        }
    }
}

fn apply_opt_hex(dst: &mut Option<String>, value: &Option<Option<String>>, dirty: &mut bool) {
    let Some(inner) = value else { return };
    let next = match inner.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(hex)
            if hex.strip_prefix('#').is_some_and(|d| {
                (d.len() == 6 || d.len() == 8) && d.bytes().all(|b| b.is_ascii_hexdigit())
            }) =>
        {
            Some(hex.to_owned())
        }
        Some(_) => return,
    };
    if *dst != next {
        *dst = next;
        *dirty = true;
    }
}

fn apply_opt_text(dst: &mut Option<String>, value: &Option<Option<String>>, dirty: &mut bool) {
    let Some(inner) = value else { return };
    let next = match inner.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(s) if !s.chars().any(char::is_control) => Some(s.to_owned()),
        Some(_) => return,
    };
    if *dst != next {
        *dst = next;
        *dirty = true;
    }
}

/// 媒体栏内联编辑栏高频快捷补丁（覆盖布局/外观/歌词/频谱/交互/切歌通知 6 标签）。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct MediaBarQuickPatch {
    // 布局
    pub taskbar_placement: Option<TaskbarPlacementMode>,
    pub auto_width: Option<bool>,
    pub auto_width_min_dip: Option<u16>,
    pub auto_width_max_dip: Option<u16>,
    pub text_layout: Option<TextLayoutMode>,
    pub text_align: Option<TextAlignMode>,
    pub marquee_enabled: Option<bool>,
    pub cover_progress: Option<CoverProgressMode>,
    pub cover_compact: Option<bool>,
    pub no_media_main_units: Option<Vec<af_components::Unit>>,
    // 外观
    pub theme: Option<String>,
    pub surface_mode: Option<SurfaceMode>,
    pub frost_tint: Option<FrostTint>,
    pub frost_strength: Option<u8>,
    pub blurred_cover_backdrop: Option<bool>,
    pub blurred_cover_style: Option<BlurredCoverStyle>,
    pub taskbar_border: Option<bool>,
    pub bottom_progress_bar: Option<bool>,
    pub accent_source: Option<AccentSource>,
    pub custom_accent_hex: Option<Option<String>>,
    pub accent_override: Option<PluginAccentOverride>,
    pub icon_pack: Option<String>,
    pub button_icon_size_dip: Option<u8>,
    pub font_family: Option<Option<String>>,
    pub font_weight: Option<u16>,
    pub text_scale_percent: Option<u8>,
    // 歌词
    pub lyrics_lines: Option<u8>,
    pub lyrics_word_by_word: Option<bool>,
    pub lyrics_word_effect_preset: Option<LyricWordEffect>,
    pub lyrics_translation: Option<bool>,
    pub lyrics_romanization: Option<bool>,
    pub lyrics_simplified: Option<bool>,
    pub lyrics_auto_color: Option<bool>,
    pub lyrics_custom_highlight_hex: Option<Option<String>>,
    pub lyrics_highlight_granularity: Option<LyricHighlightGranularity>,
    pub lyrics_fill_style: Option<LyricFillStyle>,
    pub lyrics_motion_style: Option<LyricMotionStyle>,
    pub lyrics_spring_lift_tenths_px: Option<u8>,
    pub lyrics_word_glow: Option<bool>,
    pub lyrics_glow_strength: Option<u8>,
    pub lyrics_unsung_defocus: Option<bool>,
    pub lyrics_inactive_blur_tenths_px: Option<u8>,
    // 频谱
    pub spectrum_style: Option<SpectrumStyle>,
    pub spectrum_color_mode: Option<SpectrumColorMode>,
    pub spectrum_source: Option<SpectrumSourceMode>,
    pub spectrum_ignore_endpoint_mute: Option<bool>,
    pub spectrum_bands: Option<u8>,
    pub spectrum_fps: Option<u8>,
    pub spectrum_sensitivity: Option<u16>,
    // 交互与切歌通知
    pub hover_mode: Option<HoverControlsMode>,
    pub cover_hover: Option<CoverHoverMode>,
    pub tooltip_enabled: Option<bool>,
    pub quick_control_buttons: Option<Vec<QuickControlButton>>,
    pub notifications_enabled: Option<bool>,
    pub notifications_anchor: Option<af_contract::notifications::Anchor>,
}

impl MediaBarQuickPatch {
    pub(in crate::native) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// 按字段 later-wins 合并补丁；歌词预设与单轴覆盖互斥。
    pub(in crate::native) fn merge(&mut self, other: Self) {
        let other_has_axis = other.lyrics_highlight_granularity.is_some()
            || other.lyrics_fill_style.is_some()
            || other.lyrics_motion_style.is_some()
            || other.lyrics_word_glow.is_some()
            || other.lyrics_unsung_defocus.is_some();
        if other.lyrics_word_effect_preset.is_some() {
            self.lyrics_highlight_granularity = None;
            self.lyrics_fill_style = None;
            self.lyrics_motion_style = None;
            self.lyrics_word_glow = None;
            self.lyrics_unsung_defocus = None;
            self.lyrics_word_by_word = None;
        } else if other_has_axis {
            self.lyrics_word_effect_preset = None;
        }
        merge_opts!(
            self,
            other,
            taskbar_placement,
            auto_width,
            auto_width_min_dip,
            auto_width_max_dip,
            text_layout,
            text_align,
            marquee_enabled,
            cover_progress,
            cover_compact,
            no_media_main_units,
            theme,
            surface_mode,
            frost_tint,
            frost_strength,
            blurred_cover_backdrop,
            blurred_cover_style,
            taskbar_border,
            bottom_progress_bar,
            accent_source,
            custom_accent_hex,
            accent_override,
            icon_pack,
            button_icon_size_dip,
            font_family,
            font_weight,
            text_scale_percent,
            lyrics_lines,
            lyrics_word_by_word,
            lyrics_word_effect_preset,
            lyrics_translation,
            lyrics_romanization,
            lyrics_simplified,
            lyrics_auto_color,
            lyrics_custom_highlight_hex,
            lyrics_highlight_granularity,
            lyrics_fill_style,
            lyrics_motion_style,
            lyrics_spring_lift_tenths_px,
            lyrics_word_glow,
            lyrics_glow_strength,
            lyrics_unsung_defocus,
            lyrics_inactive_blur_tenths_px,
            spectrum_style,
            spectrum_color_mode,
            spectrum_source,
            spectrum_ignore_endpoint_mute,
            spectrum_bands,
            spectrum_fps,
            spectrum_sensitivity,
            hover_mode,
            cover_hover,
            tooltip_enabled,
            quick_control_buttons,
            notifications_enabled,
            notifications_anchor,
        );
    }

    /// 统一将补丁应用并夹紧到目标设置，返回 `(appearance_dirty, media_bar_dirty, notifications_dirty)`。
    pub(in crate::native) fn apply_to(
        &self,
        appearance: &mut AppearanceSettings,
        media_bar: &mut MediaBarVisualSettings,
        notifications: &mut NotificationSettings,
    ) -> (bool, bool, bool) {
        let (mut app_dirty, mut mb_dirty, mut notif_dirty) = (false, false, false);

        // 外观
        apply_trimmed_text(&mut appearance.theme, self.theme.as_deref(), &mut app_dirty);
        apply_trimmed_text(
            &mut appearance.icon_pack,
            self.icon_pack.as_deref(),
            &mut app_dirty,
        );
        apply_opt_hex(
            &mut appearance.custom_accent_hex,
            &self.custom_accent_hex,
            &mut app_dirty,
        );
        apply_opt_text(
            &mut appearance.font_family,
            &self.font_family,
            &mut app_dirty,
        );
        let next_mode = self.surface_mode.or_else(|| {
            self.blurred_cover_backdrop.map(|on| {
                if on {
                    SurfaceMode::CoverBackdrop
                } else if appearance.effective_surface_mode() == SurfaceMode::CoverBackdrop {
                    SurfaceMode::Transparent
                } else {
                    appearance.effective_surface_mode()
                }
            })
        });
        if let Some(mode) = next_mode {
            let before = (
                appearance.surface_mode,
                appearance.taskbar_background,
                appearance.blurred_cover_backdrop,
            );
            appearance.set_surface_mode(mode);
            app_dirty |= (
                appearance.surface_mode,
                appearance.taskbar_background,
                appearance.blurred_cover_backdrop,
            ) != before;
        }
        apply_fields!(app_dirty;
            appearance.frost_tint => self.frost_tint,
            appearance.frost_strength => self.frost_strength.map(|v| v.min(100)),
            appearance.blurred_cover_style => self.blurred_cover_style,
            appearance.taskbar_border => self.taskbar_border,
            appearance.accent_source => self.accent_source,
            appearance.button_icon_size_dip => self.button_icon_size_dip.map(|v| v.clamp(14, 26)),
            appearance.font_weight => self.font_weight.filter(|w| matches!(*w, 400 | 500 | 600 | 700)),
            appearance.text_scale_percent => self.text_scale_percent.map(|v| v.clamp(80, 130)),
        );

        // 布局 + 频谱 + 交互
        apply_fields!(mb_dirty;
            media_bar.taskbar_placement => self.taskbar_placement,
            media_bar.auto_width => self.auto_width,
            media_bar.text_layout => self.text_layout,
            media_bar.text_align => self.text_align,
            media_bar.marquee_enabled => self.marquee_enabled,
            media_bar.cover_progress => self.cover_progress,
            media_bar.cover_compact => self.cover_compact,
            media_bar.bottom_progress_bar => self.bottom_progress_bar,
            media_bar.lyrics_lines => self.lyrics_lines.map(|v| v.clamp(1, 2)),
            media_bar.lyrics_translation => self.lyrics_translation,
            media_bar.lyrics_romanization => self.lyrics_romanization,
            media_bar.lyrics_simplified => self.lyrics_simplified,
            media_bar.lyrics_auto_color => self.lyrics_auto_color,
            media_bar.lyrics_spring_lift_tenths_px => self.lyrics_spring_lift_tenths_px.map(|v| v.clamp(10, 90)),
            media_bar.lyrics_glow_strength => self.lyrics_glow_strength.map(|v| v.min(100)),
            media_bar.lyrics_inactive_blur_tenths_px => self.lyrics_inactive_blur_tenths_px.map(|v| v.min(40)),
            media_bar.spectrum_style => self.spectrum_style,
            media_bar.spectrum_color_mode => self.spectrum_color_mode,
            media_bar.spectrum_source => self.spectrum_source,
            media_bar.spectrum_ignore_endpoint_mute => self.spectrum_ignore_endpoint_mute,
            media_bar.spectrum_bands => self.spectrum_bands.map(|v| v.clamp(9, 48)),
            media_bar.spectrum_fps => self.spectrum_fps.map(|v| v.clamp(5, 30)),
            media_bar.spectrum_sensitivity => self.spectrum_sensitivity.map(|v| v.clamp(10, 400)),
            media_bar.hover_controls_mode => self.hover_mode,
            media_bar.cover_hover => self.cover_hover,
            media_bar.tooltip_enabled => self.tooltip_enabled,
        );
        if let Some(ov) = &self.accent_override
            && is_valid_accent_override(ov)
            && media_bar.accent_override != *ov
        {
            media_bar.accent_override = ov.clone();
            mb_dirty = true;
        }
        if self.auto_width_min_dip.is_some() || self.auto_width_max_dip.is_some() {
            let mut next_min = self
                .auto_width_min_dip
                .map_or(media_bar.auto_width_min_dip, |v| v.clamp(120, 1600));
            let mut next_max = self
                .auto_width_max_dip
                .map_or(media_bar.auto_width_max_dip, |v| v.clamp(120, 1600));
            if next_min > next_max {
                if self.auto_width_min_dip.is_some() {
                    next_max = next_min;
                } else {
                    next_min = next_max;
                }
            }
            if media_bar.auto_width_min_dip != next_min || media_bar.auto_width_max_dip != next_max
            {
                media_bar.auto_width_min_dip = next_min;
                media_bar.auto_width_max_dip = next_max;
                mb_dirty = true;
            }
        }
        if let Some(units) = &self.no_media_main_units {
            let mut normalized = units.clone();
            af_contract::settings::normalize_no_media_main_units(&mut normalized);
            if media_bar.no_media_main_units != normalized {
                media_bar.no_media_main_units = normalized;
                mb_dirty = true;
            }
        }
        apply_opt_hex(
            &mut media_bar.lyrics_custom_highlight_hex,
            &self.lyrics_custom_highlight_hex,
            &mut mb_dirty,
        );
        if let Some(preset) = self.lyrics_word_effect_preset {
            let snap = |mb: &MediaBarVisualSettings| {
                (
                    mb.lyrics_word_effect,
                    mb.lyrics_highlight_granularity,
                    mb.lyrics_fill_style,
                    mb.lyrics_motion_style,
                    mb.lyrics_word_glow,
                    mb.lyrics_unsung_defocus,
                    mb.lyrics_effect_customized,
                    mb.lyrics_word_by_word,
                )
            };
            let before = snap(media_bar);
            media_bar.apply_lyric_effect_preset(preset);
            if snap(media_bar) != before {
                mb_dirty = true;
            }
        }
        apply_opt(
            &mut media_bar.lyrics_word_by_word,
            self.lyrics_word_by_word,
            &mut mb_dirty,
        );
        let has_axis = self.lyrics_highlight_granularity.is_some()
            || self.lyrics_fill_style.is_some()
            || self.lyrics_motion_style.is_some()
            || self.lyrics_word_glow.is_some()
            || self.lyrics_unsung_defocus.is_some();
        if has_axis {
            if !media_bar.lyrics_effect_customized {
                let (g, f, m, glow, defocus) = media_bar.lyrics_word_effect.preset_axes();
                media_bar.lyrics_highlight_granularity = g;
                media_bar.lyrics_fill_style = f;
                media_bar.lyrics_motion_style = m;
                media_bar.lyrics_word_glow = glow;
                media_bar.lyrics_unsung_defocus = defocus;
                media_bar.lyrics_effect_customized = true;
                mb_dirty = true;
            }
            if let Some(g) = self.lyrics_highlight_granularity {
                let wbw = g != LyricHighlightGranularity::Line;
                if media_bar.lyrics_highlight_granularity != g
                    || media_bar.lyrics_word_by_word != wbw
                {
                    media_bar.lyrics_highlight_granularity = g;
                    media_bar.lyrics_word_by_word = wbw;
                    mb_dirty = true;
                }
            }
            apply_fields!(mb_dirty;
                media_bar.lyrics_fill_style => self.lyrics_fill_style,
                media_bar.lyrics_motion_style => self.lyrics_motion_style,
                media_bar.lyrics_word_glow => self.lyrics_word_glow,
                media_bar.lyrics_unsung_defocus => self.lyrics_unsung_defocus,
            );
        }
        if let Some(buttons) = &self.quick_control_buttons {
            let mut dedup = Vec::with_capacity(buttons.len());
            for &btn in buttons {
                if !dedup.contains(&btn) {
                    dedup.push(btn);
                }
            }
            if media_bar.quick_control_buttons != dedup {
                media_bar.quick_control_buttons = dedup;
                mb_dirty = true;
            }
        }

        // 切歌通知
        apply_fields!(notif_dirty;
            notifications.enabled => self.notifications_enabled,
            notifications.anchor => self.notifications_anchor,
        );

        (app_dirty, mb_dirty, notif_dirty)
    }
}

/// 性能监控编辑微工具条一键快捷补丁。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct MetricsQuickPatch {
    pub mode: Option<MetricsLayoutMode>,
    pub style: Option<MetricsVisualStyle>,
    pub cycle_interval_secs: Option<u8>,
    pub enabled_metrics: Option<Vec<MetricKind>>,
    pub accent_override: Option<PluginAccentOverride>,
    pub surface_override: Option<PluginSurfaceOverride>,
}

impl MetricsQuickPatch {
    pub(in crate::native) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(in crate::native) fn merge(&mut self, other: Self) {
        merge_opts!(
            self,
            other,
            mode,
            style,
            cycle_interval_secs,
            enabled_metrics,
            accent_override,
            surface_override,
        );
    }

    pub(in crate::native) fn apply_to(&self, metrics: &mut MetricsSettings) -> bool {
        let mut dirty = false;
        apply_opt(&mut metrics.mode, self.mode, &mut dirty);
        apply_opt(&mut metrics.style, self.style, &mut dirty);
        apply_opt(
            &mut metrics.surface_override,
            self.surface_override,
            &mut dirty,
        );
        apply_opt(
            &mut metrics.cycle_interval_secs,
            self.cycle_interval_secs.map(|v| v.clamp(2, 30)),
            &mut dirty,
        );
        if let Some(enabled) = &self.enabled_metrics {
            let mut dedup = Vec::with_capacity(enabled.len());
            for &kind in enabled {
                if !dedup.contains(&kind) {
                    dedup.push(kind);
                }
            }
            if !dedup.is_empty() && metrics.enabled_metrics != dedup {
                metrics.enabled_metrics = dedup;
                dirty = true;
            }
        }
        if let Some(ov) = &self.accent_override
            && is_valid_accent_override(ov)
            && metrics.accent_override != *ov
        {
            metrics.accent_override = ov.clone();
            dirty = true;
        }
        dirty
    }
}

/// 计时器内联编辑栏高频快捷补丁。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct TimerQuickPatch {
    pub size_tier: Option<TimerSizeTier>,
    pub focus_minutes: Option<u16>,
    pub short_break_minutes: Option<u16>,
    pub long_break_minutes: Option<u16>,
    pub auto_advance: Option<bool>,
    pub notify_on_complete: Option<bool>,
    pub show_desktop_card: Option<bool>,
    pub accent_override: Option<PluginAccentOverride>,
    pub surface_override: Option<PluginSurfaceOverride>,
}

impl TimerQuickPatch {
    pub(in crate::native) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(in crate::native) fn merge(&mut self, other: Self) {
        merge_opts!(
            self,
            other,
            size_tier,
            focus_minutes,
            short_break_minutes,
            long_break_minutes,
            auto_advance,
            notify_on_complete,
            show_desktop_card,
            accent_override,
            surface_override,
        );
    }

    pub(in crate::native) fn apply_to(&self, timer: &mut TimerSettings) -> bool {
        let mut dirty = false;
        apply_fields!(dirty;
            timer.size_tier => self.size_tier,
            timer.focus_minutes => self.focus_minutes.map(|v| v.clamp(1, 120)),
            timer.short_break_minutes => self.short_break_minutes.map(|v| v.clamp(1, 60)),
            timer.long_break_minutes => self.long_break_minutes.map(|v| v.clamp(1, 90)),
            timer.auto_advance => self.auto_advance,
            timer.notify_on_complete => self.notify_on_complete,
            timer.show_desktop_card => self.show_desktop_card,
            timer.surface_override => self.surface_override,
        );
        if let Some(ov) = &self.accent_override
            && is_valid_accent_override(ov)
            && timer.accent_override != *ov
        {
            timer.accent_override = ov.clone();
            dirty = true;
        }
        dirty
    }
}

fn is_valid_accent_override(ov: &PluginAccentOverride) -> bool {
    match ov {
        PluginAccentOverride::Custom { hex } => parse_hex_rgba(hex).is_ok(),
        _ => true,
    }
}

impl Preferences {
    /// 应用性能监控快捷补丁（供实时预览与持久化闭环共享）。
    pub(in crate::native) fn with_metrics_quick_patch(&self, patch: &MetricsQuickPatch) -> Self {
        let mut next = self.clone();
        patch.apply_to(&mut next.metrics);
        next
    }

    /// 替换当前性能监控配置（用于重置或单次更新）。
    pub(in crate::native) fn with_metrics_settings(&self, metrics: MetricsSettings) -> Self {
        let mut next = self.clone();
        next.metrics = metrics;
        next
    }

    /// 应用计时器快捷补丁（供实时预览与持久化闭环共享）。
    pub(in crate::native) fn with_timer_quick_patch(&self, patch: &TimerQuickPatch) -> Self {
        let mut next = self.clone();
        patch.apply_to(&mut next.timer);
        next
    }

    /// 应用微工具条快捷补丁（供实时预览与持久化闭环共享）。
    pub(in crate::native) fn with_media_bar_quick_patch(&self, patch: &MediaBarQuickPatch) -> Self {
        let mut next = self.clone();
        let (app_dirty, _, _) = patch.apply_to(
            &mut next.appearance,
            &mut next.media_bar,
            &mut next.notifications,
        );
        if app_dirty {
            next.palette = Palette::resolve(
                &next.appearance,
                SystemAppearance {
                    light: next.system_light,
                    transparency: next.system_transparency,
                    contrast: next.system_contrast,
                    accent: next.system_accent,
                },
            );
        }
        next
    }

    /// 局部更新任务栏外观模式与悬停控制模式（供编辑微工具条一键切换）。
    #[cfg(test)]
    pub fn with_media_bar_quick(
        &self,
        surface_mode: Option<SurfaceMode>,
        hover_mode: Option<HoverControlsMode>,
    ) -> Self {
        self.with_media_bar_quick_patch(&MediaBarQuickPatch {
            surface_mode,
            hover_mode,
            ..Default::default()
        })
    }

    /// 局部更新任务栏对齐模式与动态宽度开关，其余字段保持不变。
    pub fn with_media_bar_placement(
        &self,
        placement: Option<TaskbarPlacementMode>,
        auto_width: Option<bool>,
    ) -> Self {
        let mut next = self.clone();
        if let Some(p) = placement {
            next.media_bar.taskbar_placement = p;
        }
        if let Some(v) = auto_width {
            next.media_bar.auto_width = v;
        }
        next
    }

    pub(super) fn all_taskbar_island_blocks(&self, display: &str) -> Vec<(String, Vec<Block>)> {
        let layout = self.effective_taskbar_layout(display);
        match layout.surface {
            Surface::Taskbar { islands } => islands
                .into_iter()
                .filter(|island| island.blocks.iter().any(|b| b.visible))
                .map(|island| (island.id, island.blocks))
                .collect(),
            _ => Vec::new(),
        }
    }

    pub(super) fn all_visible_units(&self, display: &str) -> Vec<af_components::Unit> {
        let layout = self.effective_taskbar_layout(display);
        match layout.surface {
            Surface::Taskbar { islands } => islands
                .into_iter()
                .flat_map(|island| island.blocks)
                .filter(|block| block.visible)
                .map(|block| block.unit)
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn blocks(&self, display: &str) -> &[Block] {
        &self.main_position(display).blocks
    }

    /// 按媒体播放态返回媒体控制主岛的有效块列表：
    /// - 有媒体态：直接使用有效布局中的 `"main"` 岛块显隐与顺序；
    /// - 无媒体态：保持主岛块序，按 `media_bar.no_media_main_units` 独立过滤媒体栏模块显隐（默认仅快启音符），
    ///   同时保留已手动合并入 `"main"` 岛且已启用的独立插件块（计时器 / 性能监控），确保独立插件与媒体播放状态彻底解耦。
    pub(super) fn main_blocks_for_media_state(&self, display: &str, has_media: bool) -> Vec<Block> {
        let layout = self.effective_taskbar_layout(display);
        let base: Vec<Block> = match layout.surface {
            Surface::Taskbar { islands } => islands
                .into_iter()
                .find(|island| island.id == "main")
                .map(|island| island.blocks)
                .unwrap_or_default(),
            _ => self.blocks(display).to_vec(),
        };
        if has_media {
            return base;
        }
        let mut allowed = self.media_bar.no_media_main_units.clone();
        af_contract::settings::normalize_no_media_main_units(&mut allowed);
        let timer_on = self.timer_taskbar_enabled();
        let metrics_on = self.metrics_taskbar_enabled();
        let mut out: Vec<Block> = base
            .iter()
            .map(|block| {
                let keep_plugin = (block.unit == af_components::Unit::Timer
                    && block.visible
                    && timer_on)
                    || (block.unit == af_components::Unit::Metrics && block.visible && metrics_on);
                let visible =
                    (self.media_taskbar_enabled() && allowed.contains(&block.unit)) || keep_plugin;
                Block {
                    unit: block.unit,
                    visible,
                    steps: block.steps,
                }
            })
            .collect();
        if self.media_taskbar_enabled() {
            for unit in allowed {
                if !out.iter().any(|b| b.unit == unit)
                    && let Some(bounds) = unit.spec().bounds(Mode::Taskbar)
                {
                    out.push(Block {
                        unit,
                        visible: true,
                        steps: bounds.default,
                    });
                }
            }
        }
        out
    }

    /// 精确判定指定显示器是否存在可见的性能监控模块（完全解耦于媒体播放状态）。
    pub(super) fn effective_taskbar_wants_metrics(&self, display: &str) -> bool {
        if !self.metrics_taskbar_enabled() || self.metrics.enabled_metrics.is_empty() {
            return false;
        }
        let layout = self.effective_taskbar_layout(display);
        let Surface::Taskbar { islands } = layout.surface else {
            return false;
        };
        islands
            .iter()
            .flat_map(|island| island.blocks.iter())
            .any(|b| b.visible && b.unit == af_components::Unit::Metrics)
    }

    fn resolve_main_placement(
        &self,
        edited: bool,
        position: &af_components::Island,
        probe: Option<&Probe>,
        min_dip: f64,
        center_adjacent_side: &mut Option<CenterAdjacentSide>,
    ) -> (Anchor, EdgeAlign, f64) {
        let has_explicit_position = position.offset_dip != 0 || position.anchor != Anchor::Widgets;
        if self.media_bar.taskbar_placement == TaskbarPlacementMode::Auto
            && edited
            && has_explicit_position
        {
            *center_adjacent_side = None;
            (
                position.anchor,
                EdgeAlign::Start,
                f64::from(position.offset_dip),
            )
        } else {
            let spec = resolve_taskbar_placement_with_side(
                self.media_bar.taskbar_placement,
                probe,
                min_dip,
                center_adjacent_side,
            );
            (
                spec.anchor,
                spec.edge_align,
                spec.base_offset_dip + f64::from(position.offset_dip),
            )
        }
    }

    pub(super) fn taskbar_islands_with_probe_stateful(
        &self,
        display: &str,
        probe: Option<&Probe>,
        last_side: &mut Option<CenterAdjacentSide>,
    ) -> Vec<Island> {
        let layout = self.effective_taskbar_layout(display);
        let Surface::Taskbar { islands } = &layout.surface else {
            return vec![self.main_island_with_probe_stateful(display, probe, last_side)];
        };
        let active_islands: Vec<&af_components::Island> = islands
            .iter()
            .filter(|island| island.blocks.iter().any(|block| block.visible))
            .collect();
        if active_islands.is_empty() {
            return Vec::new();
        }
        const ISLAND_CHROME_PAD_DIP: f64 = 12.0; // presentation::views 4*2 + controls::Frame 2*2
        let has_main_id = active_islands.iter().any(|island| island.id == "main");
        let sizing_skin = active_islands
            .iter()
            .any(|island| island.size_species() == af_components::IslandSizeSpecies::FixedStructure)
            .then(|| self.resolve_skin(None));
        active_islands
            .iter()
            .enumerate()
            .map(|(index, position)| {
                let is_main = if has_main_id {
                    position.id == "main"
                } else {
                    index == 0
                };
                let is_real_main = is_main && position.id == "main";
                let is_fixed_species =
                    position.size_species() == af_components::IslandSizeSpecies::FixedStructure;
                let (preferred, min_dip) =
                    if is_fixed_species && let Some(skin) = sizing_skin.as_ref() {
                        let mut pref_sum = 0.0_f64;
                        let mut fixed_count = 0usize;
                        for block in position.blocks.iter().filter(|b| b.visible) {
                            match block.unit {
                                af_components::Unit::Metrics => {
                                    let (p, _) = af_widgets::MetricsView::preferred_width_dip(
                                        self.metrics.enabled_metrics.len().max(1),
                                        super::render::map_metrics_layout(self.metrics.mode),
                                        super::render::map_metrics_style(self.metrics.style),
                                        skin,
                                    );
                                    pref_sum += f64::from(p);
                                    fixed_count += 1;
                                }
                                af_components::Unit::Timer => {
                                    let (p, _) =
                                        af_widgets::TaskbarTimerView::preferred_width_dip_for_tier(
                                            self.timer.size_tier,
                                            5,
                                            skin,
                                        );
                                    pref_sum += f64::from(p);
                                    fixed_count += 1;
                                }
                                _ => {}
                            }
                        }
                        let inter_gap = 3.0 * fixed_count.saturating_sub(1) as f64;
                        let pref = (pref_sum + inter_gap + ISLAND_CHROME_PAD_DIP)
                            .round()
                            .max(f64::from(STEP_DIP));
                        let min = 40.0_f64.min(pref);
                        (pref, min)
                    } else {
                        let pref = f64::from(position.width_dip().max(u32::from(STEP_DIP)));
                        let min = if is_real_main {
                            104.0_f64.min(pref)
                        } else {
                            f64::from(STEP_DIP).min(pref)
                        };
                        (pref, min)
                    };
                let (anchor, edge_align, offset_dip) = if is_real_main {
                    self.resolve_main_placement(layout.edited, position, probe, min_dip, last_side)
                } else {
                    (
                        position.anchor,
                        EdgeAlign::Start,
                        f64::from(position.offset_dip),
                    )
                };
                let mut members: Vec<String> = position
                    .blocks
                    .iter()
                    .filter(|block| block.visible)
                    .map(|block| unit_member_id(block.unit).to_owned())
                    .collect();
                if !is_main && members.len() > 1 {
                    members.truncate(1);
                }
                Island {
                    id: position.id.clone(),
                    main: is_main,
                    anchor,
                    edge_align,
                    offset_dip,
                    min_dip,
                    preferred_dip: preferred,
                    width: position.width,
                    weight: 1,
                    priority: position.priority,
                    members,
                }
            })
            .collect()
    }

    pub(super) fn taskbar_islands_with_probe(
        &self,
        display: &str,
        probe: Option<&Probe>,
    ) -> Vec<Island> {
        let mut side = None;
        self.taskbar_islands_with_probe_stateful(display, probe, &mut side)
    }

    pub fn taskbar_islands(&self, display: &str) -> Vec<Island> {
        self.taskbar_islands_with_probe(display, None)
    }

    fn main_island_with_probe_stateful(
        &self,
        display: &str,
        probe: Option<&Probe>,
        center_adjacent_side: &mut Option<CenterAdjacentSide>,
    ) -> Island {
        let layout = self.taskbar_layout(display);
        let Surface::Taskbar { islands } = &layout.surface else {
            unreachable!()
        };
        let position = &islands[0];
        let preferred = f64::from(position.width_dip().max(u32::from(STEP_DIP)));
        let min_dip = 104.0_f64.min(preferred);
        let (anchor, edge_align, offset_dip) = self.resolve_main_placement(
            layout.edited,
            position,
            probe,
            min_dip,
            center_adjacent_side,
        );
        Island {
            id: position.id.clone(),
            main: true,
            anchor,
            edge_align,
            offset_dip,
            min_dip,
            preferred_dip: preferred,
            width: position.width,
            weight: 1,
            priority: position.priority,
            members: vec!["media".into()],
        }
    }

    pub(super) fn main_island_with_probe(&self, display: &str, probe: Option<&Probe>) -> Island {
        let mut side = None;
        self.main_island_with_probe_stateful(display, probe, &mut side)
    }

    pub fn main_island(&self, display: &str) -> Island {
        self.main_island_with_probe(display, None)
    }
}

pub(super) const fn unit_member_id(unit: af_components::Unit) -> &'static str {
    use af_components::Unit;
    match unit {
        Unit::Cover => "cover",
        Unit::TrackText => "track_text",
        Unit::Progress => "progress",
        Unit::Playback => "playback",
        Unit::Lyrics => "lyrics",
        Unit::Clock => "clock",
        Unit::Metrics => "metrics",
        Unit::Spectrum => "spectrum",
        Unit::OutputDevice => "output_device",
        Unit::InputDevice => "input_device",
        Unit::AppVolume => "app_volume",
        Unit::QuickLaunch => "quick_launch",
        Unit::Timer => "timer",
        Unit::Queue => "queue",
    }
}

fn apply_frost_tint(tint: Rgba8, mode: FrostTint) -> Rgba8 {
    match mode {
        FrostTint::Neutral => tint,
        FrostTint::Cool => [
            tint[0].saturating_sub(6),
            tint[1],
            tint[2].saturating_add(10),
            tint[3],
        ],
        FrostTint::Warm => [
            tint[0].saturating_add(10),
            tint[1],
            tint[2].saturating_sub(6),
            tint[3],
        ],
    }
}

#[derive(Default)]
struct Synced {
    display: DisplaySettings,
    appearance: AppearanceSettings,
    quick_launch: QuickLaunchSettings,
    media_bar: MediaBarVisualSettings,
    interaction: InteractionSettings,
    notifications: NotificationSettings,
    plugins: PluginSettings,
    timer: TimerSettings,
    metrics: MetricsSettings,
    plugins_enabled: bool,
    system: SystemAppearance,
}

fn publish(output: &watch::Sender<Arc<Preferences>>, synced: &Synced) {
    let palette = Palette::resolve(&synced.appearance, synced.system);
    let desktop_cards = &synced.display.desktop_cards;
    let floating_bar = &synced.display.floating_bar;
    output.send_if_modified(|previous| {
        if previous.display == synced.display
            && previous.palette == palette
            && previous.quick_launch == synced.quick_launch
            && previous.appearance == synced.appearance
            && previous.media_bar == synced.media_bar
            && previous.interaction == synced.interaction
            && previous.notifications == synced.notifications
            && previous.plugins == synced.plugins
            && previous.timer == synced.timer
            && previous.metrics == synced.metrics
            && previous.plugins_enabled == synced.plugins_enabled
            && previous.desktop_cards == *desktop_cards
            && previous.floating_bar == *floating_bar
            && previous.system_light == synced.system.light
            && previous.system_transparency == synced.system.transparency
            && previous.system_contrast == synced.system.contrast
            && previous.system_accent == synced.system.accent
        {
            return false;
        }
        *previous = Arc::new(Preferences {
            display: synced.display.clone(),
            palette,
            quick_launch: synced.quick_launch.clone(),
            appearance: synced.appearance.clone(),
            media_bar: synced.media_bar.clone(),
            interaction: synced.interaction.clone(),
            notifications: synced.notifications.clone(),
            plugins: synced.plugins.clone(),
            timer: synced.timer.clone(),
            metrics: synced.metrics.clone(),
            plugins_enabled: synced.plugins_enabled,
            desktop_cards: synced.display.desktop_cards.clone(),
            floating_bar: synced.display.floating_bar.clone(),
            system_light: synced.system.light,
            system_transparency: synced.system.transparency,
            system_contrast: synced.system.contrast,
            system_accent: synced.system.accent,
        });
        true
    });
}

async fn refresh_snapshot(synced: &mut Synced) -> bool {
    if let Ok(Ok(Reply::SettingsSnapshot { snapshot, .. })) =
        query_async(Command::SettingsGet).await
    {
        synced.display = snapshot.current.display;
        synced.appearance = snapshot.current.appearance;
        synced.quick_launch = snapshot.current.components.quick_launch;
        synced.media_bar = snapshot.current.components.media_bar;
        synced.interaction = snapshot.current.interaction;
        synced.notifications = snapshot.current.media_and_notifications.notifications;
        synced.plugins = snapshot.current.plugins;
        synced.timer = snapshot.current.timer;
        synced.metrics = snapshot.current.metrics;
        synced.plugins_enabled = snapshot.current.application.plugins_enabled;
        true
    } else {
        false
    }
}

pub(super) async fn poll(output: watch::Sender<Arc<Preferences>>) {
    let mut synced = Synced::default();
    let mut cursor: Option<Cursor> = None;
    let mut delay = Duration::from_secs(1);
    let topics = BTreeSet::from([Topic::Settings]);

    if let Ok(read) = tokio::task::spawn_blocking(SystemAppearance::read).await {
        synced.system = read;
    }
    let _ = refresh_snapshot(&mut synced).await;
    publish(&output, &synced);

    loop {
        match watch_bus_async(topics.clone(), cursor.clone(), 1, BUS_WAIT).await {
            Ok(Ok(mut events)) => {
                if let Some(event) = events.pop() {
                    let had_cursor = cursor.is_some();
                    cursor = Some(event.cursor);
                    delay = Duration::from_secs(1);
                    if let Payload::Settings { theme, .. } = event.payload {
                        let theme_changed = synced.appearance.theme != theme;
                        if theme_changed {
                            synced.appearance.theme = theme;
                            publish(&output, &synced);
                        }
                        if !event.reset || had_cursor || theme_changed {
                            if let Ok(read) =
                                tokio::task::spawn_blocking(SystemAppearance::read).await
                            {
                                synced.system = read;
                            }
                            let _ = refresh_snapshot(&mut synced).await;
                            publish(&output, &synced);
                        }
                    }
                    continue;
                }
            }
            Ok(Err(failure)) if failure.code() == ErrorCode::Timeout => {
                if let Ok(read) = tokio::task::spawn_blocking(SystemAppearance::read).await
                    && read != synced.system
                {
                    synced.system = read;
                    publish(&output, &synced);
                }
                delay = Duration::from_secs(1);
                continue;
            }
            Ok(Err(_)) | Err(_) => {
                cursor = None;
            }
        }
        if let Ok(read) = tokio::task::spawn_blocking(SystemAppearance::read).await {
            synced.system = read;
        }
        if refresh_snapshot(&mut synced).await {
            delay = Duration::from_secs(1);
        } else {
            delay = (delay * 2).min(Duration::from_secs(4));
        }
        publish(&output, &synced);
        tokio::time::sleep(delay).await;
    }
}

#[cfg(test)]
mod tests {
    use af_taskbar::{Anchor, Identity, Probe, Span, Width, solve};

    use super::*;

    #[test]
    fn position_is_display_local_and_scaled_on_either_axis() {
        let mut prefs = Preferences::default();
        let mut layout = PresetId::MediaBar.materialize();
        let Surface::Taskbar { islands } = &mut layout.surface else {
            unreachable!()
        };
        let saved = &mut islands[0];
        saved.anchor = Anchor::Tray;
        saved.offset_dip = -120;
        saved.blocks.truncate(2);
        saved.width = Width::Rigid;
        prefs
            .display
            .set_layout("display-1".into(), Mode::Taskbar, Some(layout))
            .unwrap();
        assert_eq!(prefs.main_island("display-2").preferred_dip, 320.);

        for vertical in [false, true] {
            let probe = Probe {
                identity: Identity {
                    hwnd: 1,
                    generation: 1,
                    dpi: 144,
                    length_px: 600,
                    thickness_px: 60,
                    vertical,
                },
                at_ms: 0,
                occupied: vec![Span {
                    start: 540,
                    end: 600,
                }],
                anchors: [(Anchor::Tray, 600)].into(),
                anchor_spans: Default::default(),
                alignment: None,
            };
            let layout = solve(&probe, &[prefs.main_island("DISPLAY-1")]).unwrap();
            assert_eq!(
                layout.islands[0].span,
                Span {
                    start: 300,
                    end: 540
                }
            );
        }
    }

    #[test]
    fn palette_tracks_theme_background_and_high_contrast() {
        let mut appearance = AppearanceSettings::default();
        let mut system = SystemAppearance {
            light: true,
            ..Default::default()
        };
        let light = Palette::resolve(&appearance, system);
        assert!(!light.background);
        assert!(!light.high_contrast);
        assert!(light.ink[0] < light.surface[0]);
        appearance.theme = AppearanceSettings::DARK_THEME.into();
        appearance.taskbar_background = true;
        let dark = Palette::resolve(&appearance, system);
        assert!(dark.background);
        assert!(!dark.high_contrast);
        assert!(dark.ink[0] > dark.surface[0]);
        appearance.theme = af_skin::BuiltinSkinId::HighContrast.as_str().into();
        let builtin_hc = Palette::resolve(&appearance, system);
        assert!(builtin_hc.high_contrast);
        assert_eq!(builtin_hc.ink, [255, 255, 255]);
        assert_eq!(builtin_hc.surface, [0, 0, 0]);
        system.contrast = Some(([1, 2, 3], [4, 5, 6]));
        let contrast = Palette::resolve(&appearance, system);
        assert_eq!((contrast.ink, contrast.surface), system.contrast.unwrap());
        assert!(contrast.high_contrast);
    }

    #[test]
    fn dominant_cover_seed_ignores_transparent_and_neutral_pixels() {
        assert_eq!(Preferences::dominant_cover_seed(&[]), None);
        assert_eq!(Preferences::dominant_cover_seed(&[255, 0, 0, 127]), None);
        assert_eq!(
            Preferences::dominant_cover_seed(&[240, 240, 240, 255, 12, 12, 12, 255]),
            None
        );

        let mut pixels = Vec::new();
        for _ in 0..8 {
            pixels.extend_from_slice(&[250, 250, 250, 255]);
        }
        for _ in 0..3 {
            pixels.extend_from_slice(&[220, 40, 60, 255]);
        }
        pixels.extend_from_slice(&[30, 120, 230, 255]);
        assert_eq!(
            Preferences::dominant_cover_seed(&pixels),
            Some([220, 40, 60, 255])
        );
    }

    #[test]
    fn taskbar_islands_preserves_main_visible_members_and_detached_islands() {
        let mut prefs = Preferences::default();
        let mut layout = PresetId::MediaBar.materialize();
        let Surface::Taskbar { islands } = &mut layout.surface else {
            unreachable!()
        };
        if let Some(lyrics) = islands[0]
            .blocks
            .iter_mut()
            .find(|b| b.unit == af_components::Unit::Lyrics)
        {
            lyrics.visible = false;
        }
        let spectrum_idx = islands[0]
            .blocks
            .iter()
            .position(|b| b.unit == af_components::Unit::Spectrum)
            .unwrap();
        let spectrum_block = islands[0].blocks.remove(spectrum_idx);
        islands.push(af_components::Island {
            id: "spectrum".into(),
            anchor: Anchor::Tray,
            offset_dip: -16,
            priority: 1,
            width: Width::Fixed,
            blocks: vec![spectrum_block],
        });
        prefs
            .display
            .set_layout("display-1".into(), Mode::Taskbar, Some(layout))
            .unwrap();

        let resolved = prefs.taskbar_islands("display-1");
        assert_eq!(resolved.len(), 2);
        assert!(resolved[0].main);
        assert!(resolved[0].members.contains(&"cover".to_owned()));
        assert!(!resolved[0].members.contains(&"lyrics".to_owned()));
        assert!(!resolved[0].members.contains(&"spectrum".to_owned()));
        assert!(!resolved[1].main);
        assert_eq!(resolved[1].id, "spectrum");
        assert_eq!(resolved[1].members, vec!["spectrum".to_owned()]);
    }

    #[test]
    fn resolve_skin_applies_accent_font_icon_pack_backdrop_and_degradations() {
        let mut prefs = Preferences::default();
        assert_eq!(
            prefs.resolve_skin(None).typography.sans_family,
            af_skin::DEFAULT_SANS_FAMILY
        );
        prefs.appearance.font_family = Some("   ".into());
        assert_eq!(
            prefs.resolve_skin(None).typography.sans_family,
            af_skin::DEFAULT_SANS_FAMILY
        );

        prefs.appearance.theme = AppearanceSettings::DARK_THEME.into();
        prefs.appearance.icon_pack = "lucide".into();
        prefs.appearance.native_backdrop = BackdropPreference::MicaAlt;
        prefs.appearance.font_family = Some("Sarasa UI SC".into());
        prefs.appearance.text_scale_percent = 120;
        prefs.appearance.accent_source = AccentSource::Custom;
        prefs.appearance.custom_accent_hex = Some("#E11D48".into());
        let base_dark = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);

        let custom = prefs.resolve_skin(None);
        assert!(custom.is_dark);
        assert_eq!(custom.icon_pack, IconPackId::Lucide);
        assert_eq!(custom.typography.sans_family, "Sarasa UI SC");
        assert!(custom.typography.card_title_dip > base_dark.typography.card_title_dip);
        assert!(custom.typography.toolbar_label_dip > base_dark.typography.toolbar_label_dip);
        assert!(custom.typography.tooltip_dip > base_dark.typography.tooltip_dip);
        assert!(custom.typography.metric_label_dip > base_dark.typography.metric_label_dip);
        assert!(custom.typography.metric_value_dip > base_dark.typography.metric_value_dip);
        assert_eq!(
            custom.surface_card.backdrop(),
            Some(NativeBackdropKind::MicaAlt)
        );
        assert_eq!(
            custom.surface_taskbar.backdrop(),
            Some(NativeBackdropKind::MicaAlt)
        );
        assert_ne!(custom.colors.primary, base_dark.colors.primary);

        prefs.appearance.accent_source = AccentSource::FromCover;
        let cover = [30, 200, 110, 255].repeat(4);
        let from_cover = prefs.resolve_skin(Some(&cover));
        assert_ne!(from_cover.colors.primary, base_dark.colors.primary);
        assert_ne!(from_cover.colors.primary, custom.colors.primary);

        prefs.appearance.native_backdrop = BackdropPreference::Solid;
        let solid = prefs.resolve_skin(Some(&cover));
        assert!(!solid.surface_card.is_glass());
        assert!(!solid.surface_taskbar.is_glass());

        prefs.appearance.native_backdrop = BackdropPreference::Acrylic;
        prefs.system_transparency = false;
        let opaque = prefs.resolve_skin(Some(&cover));
        assert!(!opaque.surface_card.is_glass());
        assert!(!opaque.bloom.enabled);
        assert_eq!(opaque.colors.card[3], 255);

        prefs.system_transparency = true;
        prefs.system_contrast = Some(([255, 255, 0], [0, 0, 0]));
        let hc = prefs.resolve_skin(Some(&cover));
        assert!(hc.high_contrast);
        assert!(!hc.surface_card.is_glass());
        assert!(!hc.bloom.enabled);
        assert_eq!(hc.colors.foreground, [255, 255, 0, 255]);
        assert_eq!(hc.colors.background, [0, 0, 0, 255]);
    }

    #[test]
    fn plugin_switches_and_desktop_card_lookup_follow_contract_state() {
        let mut prefs = Preferences::default();
        assert!(prefs.taskbar_enabled());
        assert!(prefs.desktop_card_enabled());
        assert!(!prefs.floating_bar_enabled());

        prefs.plugins.disabled_builtins.insert("media_bar".into());
        prefs.plugins.disabled_builtins.insert("media_card".into());
        assert!(!prefs.taskbar_enabled());
        assert!(!prefs.desktop_card_enabled());

        prefs.display.enabled_modes.insert(Mode::Floating);
        assert!(!prefs.floating_bar_enabled());
        prefs.plugins.installed.insert("floating_bar".into());
        assert!(!prefs.floating_bar_enabled());
        prefs.plugins.enabled.insert("floating_bar".into());
        assert!(prefs.floating_bar_enabled());

        let placement = DesktopCardPlacement {
            card_id: "media_card".into(),
            display_id: "DISPLAY-1".into(),
            x_dip: 100.0,
            y_dip: 80.0,
            ..Default::default()
        };
        prefs.desktop_cards.push(placement.clone());
        assert_eq!(
            prefs.desktop_card_placement("media_card", "display-1"),
            Some(&placement)
        );
        assert_eq!(prefs.desktop_card_placement("timer", "display-1"), None);
    }

    #[test]
    fn independent_surface_skin_follows_system_not_taskbar_sample() {
        let mut prefs = Preferences::default();
        prefs.appearance.theme = af_skin::FOLLOW_SYSTEM_ID.into();
        prefs.appearance.native_backdrop = BackdropPreference::Acrylic;

        prefs.system_light = true;
        let light_skin = prefs.resolve_independent_surface_skin(None);
        assert!(!light_skin.is_dark);
        assert!(prefs.resolve_skin_with_light(None, Some(false)).is_dark);

        prefs.system_light = false;
        let dark_skin = prefs.resolve_independent_surface_skin(None);
        assert!(dark_skin.is_dark);
        assert!(!prefs.resolve_skin_with_light(None, Some(true)).is_dark);

        prefs.appearance.theme = "dark_frosted".into();
        prefs.system_light = true;
        assert!(prefs.resolve_independent_surface_skin(None).is_dark);

        prefs.appearance.theme = "light_minimal".into();
        prefs.system_light = false;
        assert!(!prefs.resolve_independent_surface_skin(None).is_dark);

        prefs.system_transparency = false;
        let opaque = prefs.resolve_independent_surface_skin(None);
        assert!(matches!(opaque.surface_card, SurfaceMaterial::Solid { .. }));
        assert!(matches!(
            opaque.surface_taskbar,
            SurfaceMaterial::Solid { .. }
        ));
        assert!(!opaque.bloom.enabled);

        prefs.system_transparency = true;
        prefs.system_contrast = Some(([255, 255, 0], [0, 0, 0]));
        let hc = prefs.resolve_independent_surface_skin(None);
        assert!(hc.high_contrast);
        assert!(matches!(hc.surface_card, SurfaceMaterial::Solid { .. }));
        assert!(matches!(hc.surface_taskbar, SurfaceMaterial::Solid { .. }));
        assert!(!hc.bloom.enabled);
    }

    #[test]
    fn with_system_appearance_propagates_all_flags_and_scales_popover_typography() {
        let mut base = Preferences::default();
        base.appearance.theme = af_skin::FOLLOW_SYSTEM_ID.into();
        base.appearance.text_scale_percent = 100;
        let unscaled = base
            .with_system_appearance(SystemAppearanceSnapshot {
                light: true,
                transparency: true,
                contrast: None,
                accent: Some([0x64, 0x74, 0x9F, 255]),
            })
            .resolve_independent_surface_skin(None);

        base.appearance.text_scale_percent = 120;
        let light_opaque = base.with_system_appearance(SystemAppearanceSnapshot {
            light: true,
            transparency: false,
            contrast: None,
            accent: Some([0x64, 0x74, 0x9F, 255]),
        });
        assert!(light_opaque.system_light);
        assert!(!light_opaque.system_transparency);
        assert_eq!(light_opaque.system_contrast, None);
        assert_eq!(light_opaque.system_accent, Some([0x64, 0x74, 0x9F, 255]));
        assert!(!light_opaque.palette.high_contrast);
        assert!(light_opaque.palette.ink[0] < light_opaque.palette.surface[0]);

        let scaled = light_opaque.resolve_independent_surface_skin(None);
        assert!(!scaled.is_dark);
        assert!(matches!(scaled.surface_card, SurfaceMaterial::Solid { .. }));
        assert!(!scaled.bloom.enabled);
        let assert_scaled = |got: f32, expected: f32| {
            assert!(
                (got - expected).abs() < 1e-4,
                "expected {expected}, got {got}"
            );
        };
        assert_scaled(
            scaled.typography.popover_heading_dip,
            unscaled.typography.popover_heading_dip * 1.2,
        );
        assert_scaled(
            scaled.typography.popover_title_dip,
            unscaled.typography.popover_title_dip * 1.2,
        );
        assert_scaled(
            scaled.typography.popover_body_dip,
            unscaled.typography.popover_body_dip * 1.2,
        );
        assert_scaled(
            scaled.typography.popover_caption_dip,
            unscaled.typography.popover_caption_dip * 1.2,
        );
        assert_scaled(
            scaled.typography.lyric_desktop_dip,
            unscaled.typography.lyric_desktop_dip * 1.2,
        );

        let contrast_snap = SystemAppearanceSnapshot {
            light: false,
            transparency: true,
            contrast: Some(([255, 255, 0], [0, 0, 0])),
            accent: Some([225, 29, 72, 255]),
        };
        let hc = light_opaque.with_system_appearance(contrast_snap);
        assert!(!hc.system_light);
        assert!(hc.system_transparency);
        assert_eq!(hc.system_contrast, contrast_snap.contrast);
        assert_eq!(hc.system_accent, contrast_snap.accent);
        assert!(hc.palette.high_contrast);
        assert_eq!(hc.palette.ink, [255, 255, 0]);
        assert_eq!(hc.palette.surface, [0, 0, 0]);
    }

    #[test]
    fn resolve_skin_injects_accent_without_clobbering_neutrals_or_materials() {
        let cover = [30, 200, 110, 255].repeat(4);
        let sys_accent: Rgba8 = [0x64, 0x74, 0x9F, 255];

        let assert_neutrals_kept = |skin: &Skin, base: &Skin| {
            assert_eq!(skin.colors.background, base.colors.background);
            assert_eq!(skin.colors.surface, base.colors.surface);
            assert_eq!(skin.colors.card, base.colors.card);
            assert_eq!(skin.colors.card_gradient, base.colors.card_gradient);
            assert_eq!(skin.colors.popover, base.colors.popover);
            assert_eq!(skin.colors.muted, base.colors.muted);
            assert_eq!(skin.colors.input, base.colors.input);
            assert_eq!(skin.colors.secondary, base.colors.secondary);
            let p = skin.colors.primary;
            assert_eq!(
                [
                    skin.colors.border_focused[0],
                    skin.colors.border_focused[1],
                    skin.colors.border_focused[2]
                ],
                [p[0], p[1], p[2]]
            );
            assert_eq!(
                [
                    skin.colors.ring[0],
                    skin.colors.ring[1],
                    skin.colors.ring[2]
                ],
                [p[0], p[1], p[2]]
            );
            assert_eq!(
                [
                    skin.colors.selection[0],
                    skin.colors.selection[1],
                    skin.colors.selection[2]
                ],
                [p[0], p[1], p[2]]
            );
            assert_eq!(
                [skin.bloom.glow[0], skin.bloom.glow[1], skin.bloom.glow[2]],
                [p[0], p[1], p[2]]
            );
            assert!(af_skin::contrast_ratio(skin.colors.primary, skin.colors.background) >= 4.5);
            assert!(af_skin::contrast_ratio(skin.colors.primary, skin.colors.card) >= 4.5);
            assert!(
                af_skin::contrast_ratio(skin.colors.primary_foreground, skin.colors.primary) >= 4.5
            );
            assert!(af_skin::contrast_ratio(skin.colors.accent, skin.colors.background) >= 4.5);
            assert!(
                af_skin::contrast_ratio(skin.colors.accent_foreground, skin.colors.accent) >= 4.5
            );
        };

        for (theme, base_id, expect_dark) in [
            (
                AppearanceSettings::DARK_THEME,
                af_skin::BuiltinSkinId::DarkFrosted,
                true,
            ),
            (
                AppearanceSettings::LIGHT_THEME,
                af_skin::BuiltinSkinId::LightMinimal,
                false,
            ),
        ] {
            let base = Skin::builtin(base_id);
            for (backdrop_pref, expect_backdrop) in [
                (
                    BackdropPreference::Acrylic,
                    Some(NativeBackdropKind::Acrylic),
                ),
                (BackdropPreference::Mica, Some(NativeBackdropKind::Mica)),
                (
                    BackdropPreference::MicaAlt,
                    Some(NativeBackdropKind::MicaAlt),
                ),
                (BackdropPreference::Solid, None),
            ] {
                let mut prefs = Preferences::default();
                prefs.appearance.theme = theme.into();
                prefs.appearance.native_backdrop = backdrop_pref;
                prefs.system_accent = None;

                // System 且无强调色时保持默认皮肤强调色。
                prefs.appearance.accent_source = AccentSource::System;
                let default_sys = prefs.resolve_skin(Some(&cover));
                assert_eq!(default_sys.is_dark, expect_dark);
                assert_eq!(default_sys.colors.primary, base.colors.primary);
                assert_eq!(default_sys.surface_card.backdrop(), expect_backdrop);
                assert_eq!(default_sys.surface_taskbar.backdrop(), expect_backdrop);

                // System 接通真实 DWM 强调色。
                prefs.system_accent = Some(sys_accent);
                let with_sys = prefs.resolve_skin(Some(&cover));
                assert_ne!(with_sys.colors.primary, base.colors.primary);
                assert_eq!(with_sys.surface_card.backdrop(), expect_backdrop);
                assert_eq!(with_sys.surface_taskbar.backdrop(), expect_backdrop);
                assert_neutrals_kept(&with_sys, &base);

                // FromCover 精准注入且不破坏材质与中性底色。
                prefs.appearance.accent_source = AccentSource::FromCover;
                let with_cover = prefs.resolve_skin(Some(&cover));
                assert_ne!(with_cover.colors.primary, base.colors.primary);
                assert_ne!(with_cover.colors.primary, with_sys.colors.primary);
                assert_eq!(with_cover.surface_card.backdrop(), expect_backdrop);
                assert_eq!(with_cover.surface_taskbar.backdrop(), expect_backdrop);
                assert_neutrals_kept(&with_cover, &base);

                // Custom 精准注入且不破坏材质与中性底色。
                prefs.appearance.accent_source = AccentSource::Custom;
                prefs.appearance.custom_accent_hex = Some("#E11D48".into());
                let with_custom = prefs.resolve_skin(Some(&cover));
                assert_ne!(with_custom.colors.primary, base.colors.primary);
                assert_ne!(with_custom.colors.primary, with_cover.colors.primary);
                assert_eq!(with_custom.surface_card.backdrop(), expect_backdrop);
                assert_eq!(with_custom.surface_taskbar.backdrop(), expect_backdrop);
                assert_neutrals_kept(&with_custom, &base);
            }
        }

        // 高对比度（内置与系统）均跳过强调色注入。
        let mut hc_prefs = Preferences::default();
        hc_prefs.appearance.theme = af_skin::BuiltinSkinId::HighContrast.as_str().into();
        hc_prefs.appearance.accent_source = AccentSource::Custom;
        hc_prefs.appearance.custom_accent_hex = Some("#E11D48".into());
        hc_prefs.system_accent = Some(sys_accent);
        let builtin_hc = Skin::builtin(af_skin::BuiltinSkinId::HighContrast);
        assert_eq!(
            hc_prefs.resolve_skin(Some(&cover)).colors,
            builtin_hc.colors
        );

        hc_prefs.appearance.theme = af_skin::FOLLOW_SYSTEM_ID.into();
        hc_prefs.system_contrast = Some(([255, 255, 0], [0, 0, 0]));
        let sys_hc = hc_prefs.resolve_skin(Some(&cover));
        assert!(sys_hc.high_contrast);
        assert_eq!(sys_hc.colors.primary, [255, 255, 0, 255]);
        assert_eq!(sys_hc.colors.accent, [255, 255, 0, 255]);
        assert!(!sys_hc.surface_card.is_glass());
    }

    #[test]
    fn resolve_desktop_card_skin_inherits_or_overrides_and_respects_degradations() {
        let mut prefs = Preferences::default();
        prefs.appearance.theme = "light_minimal".into();
        prefs.appearance.native_backdrop = BackdropPreference::Acrylic;
        prefs.system_light = true;
        prefs.system_transparency = true;

        // 无覆写时完全继承全局独立表面皮肤
        assert_eq!(
            prefs.resolve_desktop_card_skin("media_card", "primary", None),
            prefs.resolve_independent_surface_skin(None)
        );

        // 仅覆写主题或材质
        prefs.desktop_cards.push(DesktopCardPlacement {
            theme_override: Some("dark_frosted".into()),
            backdrop_override: Some(BackdropPreference::Mica),
            ..Default::default()
        });
        let overridden = prefs.resolve_desktop_card_skin("media_card", "primary", None);
        assert!(overridden.is_dark);
        assert_eq!(
            overridden.surface_card.backdrop(),
            Some(NativeBackdropKind::Mica)
        );

        // 关闭透明效果或系统高对比度仍强制降级为 Solid
        prefs.system_transparency = false;
        let opaque = prefs.resolve_desktop_card_skin("media_card", "primary", None);
        assert!(!opaque.surface_card.is_glass());

        prefs.system_transparency = true;
        prefs.system_contrast = Some(([255, 255, 0], [0, 0, 0]));
        let hc = prefs.resolve_desktop_card_skin("media_card", "primary", None);
        assert!(hc.high_contrast);
        assert!(!hc.surface_card.is_glass());

        // 桌面卡片配色覆写与任务栏插件岛完全解耦：互不串色。
        let mut isolated = Preferences::default();
        isolated.appearance.theme = "dark_frosted".into();
        isolated.appearance.accent_source = AccentSource::Custom;
        isolated.appearance.custom_accent_hex = Some("#0078D4".into());
        isolated.system_accent = Some([0x10, 0x7C, 0x10, 255]);
        isolated.media_bar.accent_override = PluginAccentOverride::Custom {
            hex: "#E11D48".into(),
        };
        isolated.timer.accent_override = PluginAccentOverride::Custom {
            hex: "#EA580C".into(),
        };
        let global_skin = isolated.resolve_independent_surface_skin(None);
        // 未配置卡片覆写时，media_card 与 timer_card 均继承全局，不受任务栏三岛覆写影响。
        assert_eq!(
            isolated
                .resolve_desktop_card_skin("media_card", "primary", None)
                .colors
                .primary,
            global_skin.colors.primary
        );
        assert_eq!(
            isolated
                .resolve_desktop_card_skin("timer_card", "primary", None)
                .colors
                .primary,
            global_skin.colors.primary
        );
        let vivid_cover = [0x25u8, 0x63, 0xEB, 255].repeat(16);
        isolated.desktop_cards.push(DesktopCardPlacement {
            card_id: "media_card".into(),
            display_id: "primary".into(),
            accent_override: PluginAccentOverride::System,
            ..Default::default()
        });
        isolated.desktop_cards.push(DesktopCardPlacement {
            card_id: "timer_card".into(),
            display_id: "primary".into(),
            accent_override: PluginAccentOverride::FromCover,
            ..Default::default()
        });
        let media_card_sys =
            isolated.resolve_desktop_card_skin("media_card", "primary", Some(&vivid_cover));
        let timer_card_cover =
            isolated.resolve_desktop_card_skin("timer_card", "primary", Some(&vivid_cover));
        let timer_card_no_cover = isolated.resolve_desktop_card_skin("timer_card", "primary", None);
        assert_ne!(media_card_sys.colors.primary, global_skin.colors.primary);
        assert_ne!(
            timer_card_cover.colors.primary,
            media_card_sys.colors.primary
        );
        // FromCover 无封面时回退系统强调色。
        assert_eq!(
            timer_card_no_cover.colors.primary,
            media_card_sys.colors.primary
        );
        // 卡片 Custom 覆写生效。
        isolated.desktop_cards[1].accent_override = PluginAccentOverride::Custom {
            hex: "#881798".into(),
        };
        let timer_card_custom =
            isolated.resolve_desktop_card_skin("timer_card", "primary", Some(&vivid_cover));
        assert_ne!(
            timer_card_custom.colors.primary,
            timer_card_cover.colors.primary
        );
        assert_ne!(
            timer_card_custom.colors.primary,
            isolated
                .resolve_plugin_independent_skin(&isolated.timer.accent_override, None)
                .colors
                .primary
        );
    }

    #[test]
    fn effective_hover_and_cover_modes_pass_through_all_variants() {
        assert_eq!(
            effective_hover_controls_mode(HoverControlsMode::Off),
            HoverControlsMode::Off
        );
        assert_eq!(
            effective_hover_controls_mode(HoverControlsMode::External),
            HoverControlsMode::External
        );
        assert_eq!(
            effective_hover_controls_mode(HoverControlsMode::InlineBlur),
            HoverControlsMode::InlineBlur
        );

        assert_eq!(
            effective_cover_hover_mode(CoverHoverMode::Off),
            CoverHoverMode::Zoom
        );
        assert_eq!(
            effective_cover_hover_mode(CoverHoverMode::Preview),
            CoverHoverMode::Preview
        );
        assert_eq!(
            effective_cover_hover_mode(CoverHoverMode::Zoom),
            CoverHoverMode::Zoom
        );
        assert_eq!(
            effective_cover_hover_mode(CoverHoverMode::None),
            CoverHoverMode::None
        );
    }

    #[test]
    fn resolve_skin_derives_font_weights_with_cjk_semibold_guard() {
        let mut prefs = Preferences::default();

        prefs.appearance.font_weight = 400;
        let w400 = prefs.resolve_skin(None).typography.weights;
        assert_eq!(
            (w400.regular, w400.medium, w400.semibold, w400.bold),
            (300, 400, 500, 600)
        );

        prefs.appearance.font_weight = 500;
        let w500 = prefs.resolve_skin(None).typography.weights;
        assert_eq!(
            (w500.regular, w500.medium, w500.semibold, w500.bold),
            (400, 500, 600, 700)
        );

        prefs.appearance.font_weight = 600;
        let w600 = prefs.resolve_skin(None).typography.weights;
        assert!(w600.semibold <= 640);
        assert_eq!(
            (w600.regular, w600.medium, w600.semibold, w600.bold),
            (500, 600, 640, 800)
        );

        prefs.appearance.font_weight = 700;
        let w700 = prefs.resolve_skin(None).typography.weights;
        assert!(w700.semibold >= 700);
        assert_eq!(
            (w700.regular, w700.medium, w700.semibold, w700.bold),
            (600, 700, 800, 900)
        );
    }

    fn test_probe(
        dpi: u32,
        length_px: i32,
        occupied: Vec<Span>,
        anchors: Vec<(Anchor, i32)>,
        anchor_spans: Vec<(Anchor, Span)>,
        alignment: Option<Alignment>,
    ) -> Probe {
        Probe {
            identity: Identity {
                hwnd: 1,
                generation: 1,
                dpi,
                length_px,
                thickness_px: 48,
                vertical: false,
            },
            at_ms: 0,
            occupied,
            anchors: anchors.into_iter().collect(),
            anchor_spans: anchor_spans.into_iter().collect(),
            alignment,
        }
    }

    #[test]
    fn placement_modes_left_right_center_adjacent_and_auto_resolve_correctly() {
        // Left：有 Widgets 锚点选 Widgets，否则回退 Start，base_offset_dip 抵消锚点坐标使贴紧最左侧。
        let with_widgets = test_probe(
            96,
            1920,
            vec![],
            vec![(Anchor::Start, 0), (Anchor::Widgets, 160)],
            vec![],
            Some(Alignment::Centered),
        );
        assert_eq!(
            resolve_taskbar_placement(TaskbarPlacementMode::Left, Some(&with_widgets), 104.0),
            PlacementSpec {
                anchor: Anchor::Widgets,
                edge_align: EdgeAlign::Start,
                base_offset_dip: -160.0,
            }
        );
        let without_widgets = test_probe(
            96,
            1920,
            vec![],
            vec![(Anchor::Start, 0), (Anchor::Tray, 1700)],
            vec![],
            Some(Alignment::Centered),
        );
        assert_eq!(
            resolve_taskbar_placement(TaskbarPlacementMode::Left, Some(&without_widgets), 104.0),
            PlacementSpec {
                anchor: Anchor::Start,
                edge_align: EdgeAlign::Start,
                base_offset_dip: 0.0,
            }
        );

        // Right：Tray + EdgeAlign::End，叠加 offset_dip 且伸缩时右边界零漂移。
        let tray_probe = test_probe(
            96,
            1920,
            vec![
                Span { start: 0, end: 160 },
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            vec![(Anchor::Widgets, 160), (Anchor::Tray, 1700)],
            vec![],
            Some(Alignment::Centered),
        );
        let mut right_layout = PresetId::MediaBar.materialize();
        let Surface::Taskbar { islands } = &mut right_layout.surface else {
            unreachable!()
        };
        islands[0].offset_dip = -16;
        let mut right_prefs =
            Preferences::default().with_taskbar_layout("primary", Some(right_layout));
        right_prefs.media_bar.taskbar_placement = TaskbarPlacementMode::Right;
        let mut narrow = right_prefs.main_island_with_probe("primary", Some(&tray_probe));
        assert_eq!(narrow.anchor, Anchor::Tray);
        assert_eq!(narrow.edge_align, EdgeAlign::End);
        assert_eq!(narrow.offset_dip, -16.0);
        narrow.preferred_dip = 240.0;
        let mut wide = narrow.clone();
        wide.preferred_dip = 400.0;
        let narrow_solved = solve(&tray_probe, &[narrow]).unwrap();
        let wide_solved = solve(&tray_probe, &[wide]).unwrap();
        assert_eq!(narrow_solved.islands[0].span.end, 1684);
        assert_eq!(
            narrow_solved.islands[0].span.end,
            wide_solved.islands[0].span.end
        );

        // CenterAdjacent：左宽右窄贴左侧（End），左窄右宽贴右侧（Start + base_offset_dip），均叠加 offset_dip。
        let buttons_span = Span {
            start: 800,
            end: 1120,
        };
        let left_wide = test_probe(
            96,
            1920,
            vec![
                Span { start: 0, end: 160 },
                buttons_span,
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            vec![
                (Anchor::Widgets, 160),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ],
            vec![(Anchor::Buttons, buttons_span)],
            Some(Alignment::Centered),
        );
        let mut ca_left_layout = PresetId::MediaBar.materialize();
        let Surface::Taskbar { islands } = &mut ca_left_layout.surface else {
            unreachable!()
        };
        islands[0].offset_dip = -8;
        let mut ca_left_prefs =
            Preferences::default().with_taskbar_layout("primary", Some(ca_left_layout));
        ca_left_prefs.media_bar.taskbar_placement = TaskbarPlacementMode::CenterAdjacent;
        let ca_left_island = ca_left_prefs.main_island_with_probe("primary", Some(&left_wide));
        assert_eq!(ca_left_island.anchor, Anchor::Buttons);
        assert_eq!(ca_left_island.edge_align, EdgeAlign::End);
        assert_eq!(ca_left_island.offset_dip, -168.0);
        assert_eq!(
            solve(&left_wide, &[ca_left_island]).unwrap().islands[0]
                .span
                .end,
            792
        );

        let right_wide = test_probe(
            96,
            1920,
            vec![
                Span { start: 0, end: 600 },
                buttons_span,
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            vec![
                (Anchor::Widgets, 160),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ],
            vec![(Anchor::Buttons, buttons_span)],
            Some(Alignment::Centered),
        );
        let mut ca_right_layout = PresetId::MediaBar.materialize();
        let Surface::Taskbar { islands } = &mut ca_right_layout.surface else {
            unreachable!()
        };
        islands[0].offset_dip = 12;
        let mut ca_right_prefs =
            Preferences::default().with_taskbar_layout("primary", Some(ca_right_layout));
        ca_right_prefs.media_bar.taskbar_placement = TaskbarPlacementMode::CenterAdjacent;
        let ca_right_island = ca_right_prefs.main_island_with_probe("primary", Some(&right_wide));
        assert_eq!(ca_right_island.anchor, Anchor::Buttons);
        assert_eq!(ca_right_island.edge_align, EdgeAlign::Start);
        assert_eq!(ca_right_island.offset_dip, 172.0);
        assert_eq!(
            solve(&right_wide, &[ca_right_island]).unwrap().islands[0]
                .span
                .start,
            1132
        );

        // Auto：Centered 充裕靠左，左侧拥挤自动靠右，Left 对齐靠右；edited=true 保留旧锚点与偏移。
        assert_eq!(
            resolve_taskbar_placement(TaskbarPlacementMode::Auto, Some(&left_wide), 104.0),
            PlacementSpec {
                anchor: Anchor::Widgets,
                edge_align: EdgeAlign::Start,
                base_offset_dip: -160.0,
            }
        );
        let left_crowded = test_probe(
            96,
            1920,
            vec![
                Span { start: 0, end: 720 },
                buttons_span,
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            vec![
                (Anchor::Widgets, 160),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ],
            vec![(Anchor::Buttons, buttons_span)],
            Some(Alignment::Centered),
        );
        assert_eq!(
            resolve_taskbar_placement(TaskbarPlacementMode::Auto, Some(&left_crowded), 104.0),
            PlacementSpec {
                anchor: Anchor::Tray,
                edge_align: EdgeAlign::End,
                base_offset_dip: 0.0,
            }
        );
        let win_left = test_probe(
            96,
            1920,
            vec![],
            vec![(Anchor::Widgets, 160), (Anchor::Tray, 1700)],
            vec![],
            Some(Alignment::Left),
        );
        assert_eq!(
            resolve_taskbar_placement(TaskbarPlacementMode::Auto, Some(&win_left), 104.0),
            PlacementSpec {
                anchor: Anchor::Tray,
                edge_align: EdgeAlign::End,
                base_offset_dip: 0.0,
            }
        );
        let mut edited_layout = PresetId::MediaBar.materialize();
        let Surface::Taskbar { islands } = &mut edited_layout.surface else {
            unreachable!()
        };
        islands[0].anchor = Anchor::Buttons;
        islands[0].offset_dip = -42;
        let edited_prefs =
            Preferences::default().with_taskbar_layout("primary", Some(edited_layout));
        let preserved = edited_prefs.main_island_with_probe("primary", Some(&win_left));
        assert_eq!(preserved.anchor, Anchor::Buttons);
        assert_eq!(preserved.edge_align, EdgeAlign::Start);
        assert_eq!(preserved.offset_dip, -42.0);
    }

    #[test]
    fn center_adjacent_hysteresis_prevents_ping_pong_within_48_dip() {
        let make_probe = |dpi, left_end, btn_start, btn_end, tray_start| {
            let btn_span = Span {
                start: btn_start,
                end: btn_end,
            };
            let length_px = tray_start + 200;
            test_probe(
                dpi,
                length_px,
                vec![
                    Span {
                        start: 0,
                        end: left_end,
                    },
                    btn_span,
                    Span {
                        start: tray_start,
                        end: length_px,
                    },
                ],
                vec![
                    (Anchor::Widgets, left_end),
                    (Anchor::Buttons, (btn_start + btn_end) / 2),
                    (Anchor::Tray, tray_start),
                ],
                vec![(Anchor::Buttons, btn_span)],
                Some(Alignment::Centered),
            )
        };

        // 96 DPI：迟滞带为 48 px。初次对称选 Left，右侧多 48 px 内保持 Left，多 49 px 才切 Right。
        let mut side = None;
        let sym = make_probe(96, 200, 800, 1100, 1700); // left=600, right=600
        let spec = resolve_taskbar_placement_with_side(
            TaskbarPlacementMode::CenterAdjacent,
            Some(&sym),
            104.0,
            &mut side,
        );
        assert_eq!(side, Some(CenterAdjacentSide::Left));
        assert_eq!(spec.edge_align, EdgeAlign::End);

        let right_within = make_probe(96, 200, 800, 1100, 1748); // left=600, right=648 (+48)
        let spec = resolve_taskbar_placement_with_side(
            TaskbarPlacementMode::CenterAdjacent,
            Some(&right_within),
            104.0,
            &mut side,
        );
        assert_eq!(side, Some(CenterAdjacentSide::Left));
        assert_eq!(spec.edge_align, EdgeAlign::End);

        let right_exceed = make_probe(96, 200, 800, 1100, 1749); // left=600, right=649 (+49)
        let spec = resolve_taskbar_placement_with_side(
            TaskbarPlacementMode::CenterAdjacent,
            Some(&right_exceed),
            104.0,
            &mut side,
        );
        assert_eq!(side, Some(CenterAdjacentSide::Right));
        assert_eq!(spec.edge_align, EdgeAlign::Start);

        // 反向波动 48 px 内保持 Right，超过 48 px 才切回 Left。
        let left_within = make_probe(96, 152, 800, 1100, 1700); // left=648, right=600 (+48)
        let spec = resolve_taskbar_placement_with_side(
            TaskbarPlacementMode::CenterAdjacent,
            Some(&left_within),
            104.0,
            &mut side,
        );
        assert_eq!(side, Some(CenterAdjacentSide::Right));
        assert_eq!(spec.edge_align, EdgeAlign::Start);

        let left_exceed = make_probe(96, 151, 800, 1100, 1700); // left=649, right=600 (+49)
        let spec = resolve_taskbar_placement_with_side(
            TaskbarPlacementMode::CenterAdjacent,
            Some(&left_exceed),
            104.0,
            &mut side,
        );
        assert_eq!(side, Some(CenterAdjacentSide::Left));
        assert_eq!(spec.edge_align, EdgeAlign::End);

        // 144 DPI：48 DIP = 72 px 迟滞带。
        let hi_within = make_probe(144, 300, 1200, 1650, 2622); // left=900, right=972 (+72)
        let _ = resolve_taskbar_placement_with_side(
            TaskbarPlacementMode::CenterAdjacent,
            Some(&hi_within),
            104.0,
            &mut side,
        );
        assert_eq!(side, Some(CenterAdjacentSide::Left));

        let hi_exceed = make_probe(144, 300, 1200, 1650, 2623); // left=900, right=973 (+73)
        let _ = resolve_taskbar_placement_with_side(
            TaskbarPlacementMode::CenterAdjacent,
            Some(&hi_exceed),
            104.0,
            &mut side,
        );
        assert_eq!(side, Some(CenterAdjacentSide::Right));

        // 切离 CenterAdjacent 模式时清空记忆。
        let _ = resolve_taskbar_placement_with_side(
            TaskbarPlacementMode::Left,
            Some(&hi_exceed),
            104.0,
            &mut side,
        );
        assert_eq!(side, None);
    }

    #[test]
    fn left_placement_pins_to_screen_zero_when_centered_without_widgets() {
        // Win11 居中任务栏且关闭 Widgets：Anchor::Start = 700，安全段 [0, 696]。
        let probe = test_probe(
            96,
            1920,
            vec![
                Span {
                    start: 696,
                    end: 1224,
                },
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            vec![
                (Anchor::Start, 700),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ],
            vec![(
                Anchor::Buttons,
                Span {
                    start: 700,
                    end: 1224,
                },
            )],
            Some(Alignment::Centered),
        );
        let mut prefs = Preferences::default();
        prefs.media_bar.taskbar_placement = TaskbarPlacementMode::Left;
        let island = prefs.main_island_with_probe("primary", Some(&probe));
        assert_eq!(island.anchor, Anchor::Start);
        assert_eq!(island.edge_align, EdgeAlign::Start);
        assert_eq!(island.offset_dip, -700.0);
        let solved = solve(&probe, &[island]).expect("solve left placement");
        assert_eq!(solved.islands[0].span.start, 0);
    }

    #[test]
    fn unified_layout_and_quick_toggle_work_independently() {
        let base = Preferences::default();
        assert!(
            base.blocks("primary")
                .iter()
                .any(|b| b.visible && b.unit == af_components::Unit::QuickLaunch)
        );

        let mut custom = base.effective_taskbar_layout("primary");
        let Surface::Taskbar { islands } = &mut custom.surface else {
            unreachable!()
        };
        if let Some(spectrum) = islands[0]
            .blocks
            .iter_mut()
            .find(|b| b.unit == af_components::Unit::Spectrum)
        {
            spectrum.visible = false;
        }
        let updated = base.with_taskbar_layout("primary", Some(custom));
        assert!(
            !updated
                .blocks("primary")
                .iter()
                .any(|b| b.visible && b.unit == af_components::Unit::Spectrum)
        );

        let reset = updated.with_taskbar_layout("primary", None);
        assert!(
            reset
                .blocks("primary")
                .iter()
                .any(|b| b.visible && b.unit == af_components::Unit::Spectrum)
        );

        let quick = base.with_media_bar_quick(
            Some(SurfaceMode::Frosted),
            Some(HoverControlsMode::InlineBlur),
        );
        assert_eq!(quick.appearance.surface_mode, SurfaceMode::Frosted);
        assert!(quick.appearance.taskbar_background);
        assert!(quick.palette.background);
        assert_eq!(
            quick.media_bar.hover_controls_mode,
            HoverControlsMode::InlineBlur
        );

        let transparent = quick.with_media_bar_quick(Some(SurfaceMode::Transparent), None);
        assert_eq!(
            transparent.appearance.surface_mode,
            SurfaceMode::Transparent
        );
        assert!(!transparent.appearance.taskbar_background);
        assert!(!transparent.palette.background);
        assert_eq!(
            transparent.media_bar.hover_controls_mode,
            HoverControlsMode::InlineBlur
        );
    }

    #[test]
    fn auto_placement_ignores_edited_flag_without_explicit_position_override() {
        use af_components::PresetId;

        let left_probe = test_probe(
            96,
            1920,
            vec![
                Span {
                    start: 48,
                    end: 360,
                },
                Span {
                    start: 1680,
                    end: 1920,
                },
            ],
            vec![
                (Anchor::Start, 0),
                (Anchor::Buttons, 200),
                (Anchor::Tray, 1680),
            ],
            vec![(
                Anchor::Buttons,
                Span {
                    start: 48,
                    end: 360,
                },
            )],
            Some(Alignment::Left),
        );
        let mut prefs = Preferences::default();
        prefs.media_bar.taskbar_placement = TaskbarPlacementMode::Auto;

        // 仅切换模块显隐产生的 edited=true + 默认 (Widgets, 0) 不得破坏 Auto 自动对齐。
        let mut toggled = PresetId::MediaBar.materialize();
        toggled.edited = true;
        if let af_components::Surface::Taskbar { islands } = &mut toggled.surface {
            islands[0].anchor = Anchor::Widgets;
            islands[0].offset_dip = 0;
        }
        let prefs_toggled = prefs.with_taskbar_layout("primary", Some(toggled.clone()));
        let mut side = None;
        let auto_islands = prefs_toggled.taskbar_islands_with_probe_stateful(
            "primary",
            Some(&left_probe),
            &mut side,
        );
        assert_eq!(auto_islands[0].anchor, Anchor::Tray);
        assert_eq!(auto_islands[0].edge_align, EdgeAlign::End);

        // 显式拖动到 (Tray, 24) 后保留用户自定义位置。
        let mut dragged = toggled.clone();
        if let af_components::Surface::Taskbar { islands } = &mut dragged.surface {
            islands[0].anchor = Anchor::Tray;
            islands[0].offset_dip = 24;
        }
        let prefs_dragged = prefs.with_taskbar_layout("primary", Some(dragged));
        let mut side = None;
        let dragged_islands = prefs_dragged.taskbar_islands_with_probe_stateful(
            "primary",
            Some(&left_probe),
            &mut side,
        );
        assert_eq!(dragged_islands[0].anchor, Anchor::Tray);
        assert_eq!(dragged_islands[0].edge_align, EdgeAlign::Start);
        assert_eq!(dragged_islands[0].offset_dip, 24.0);

        // 恢复默认 (Widgets, 0) 后重新回到 Auto 自动对齐。
        let mut reset_pos = toggled;
        if let af_components::Surface::Taskbar { islands } = &mut reset_pos.surface {
            islands[0].anchor = Anchor::Widgets;
            islands[0].offset_dip = 0;
        }
        let prefs_reset = prefs.with_taskbar_layout("primary", Some(reset_pos));
        let mut side = None;
        let reset_islands = prefs_reset.taskbar_islands_with_probe_stateful(
            "primary",
            Some(&left_probe),
            &mut side,
        );
        assert_eq!(reset_islands[0].anchor, Anchor::Tray);
        assert_eq!(reset_islands[0].edge_align, EdgeAlign::End);
    }

    #[test]
    fn quick_patch_and_custom_buttons_persist_and_reload_without_bounce() {
        use af_contract::settings::{
            CoverHoverMode, HoverControlsMode, Mutation, PreferenceChanges, QuickControlButton,
            Settings, SurfaceMode,
        };

        let mut stored = Settings::default();
        let before = stored.clone();
        let base_prefs = Preferences::default();
        let patch = MediaBarQuickPatch {
            surface_mode: Some(SurfaceMode::CoverBackdrop),
            taskbar_border: Some(true),
            bottom_progress_bar: Some(true),
            hover_mode: Some(HoverControlsMode::InlineBlur),
            cover_hover: Some(CoverHoverMode::Preview),
            tooltip_enabled: Some(false),
            no_media_main_units: None,
            ..Default::default()
        };
        let patched_prefs = base_prefs.with_media_bar_quick_patch(&patch);

        let mut candidate = stored.clone();
        candidate.appearance = patched_prefs.appearance.clone();
        candidate.components.media_bar = patched_prefs.media_bar.clone();
        candidate.components.media_bar.quick_control_buttons = vec![
            QuickControlButton::Previous,
            QuickControlButton::PlayPause,
            QuickControlButton::Next,
            QuickControlButton::Queue,
            QuickControlButton::InputDevice,
        ];
        let diff = PreferenceChanges::between(&before, &candidate).expect("expected diff");
        Mutation::SetPreferences {
            changes: Box::new(diff),
        }
        .preview(&mut stored)
        .expect("preview should succeed");
        stored.normalize().expect("normalize should succeed");

        let json = serde_json::to_string(&stored).expect("serialize");
        let reloaded: Settings = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(reloaded.appearance.surface_mode, SurfaceMode::CoverBackdrop);
        assert_eq!(
            reloaded.appearance.effective_surface_mode(),
            SurfaceMode::CoverBackdrop
        );
        assert!(!reloaded.appearance.taskbar_background);
        assert!(reloaded.appearance.blurred_cover_backdrop);
        assert!(reloaded.appearance.taskbar_border);
        assert!(reloaded.components.media_bar.bottom_progress_bar);
        assert_eq!(
            reloaded.components.media_bar.hover_controls_mode,
            HoverControlsMode::InlineBlur
        );
        assert_eq!(
            reloaded.components.media_bar.cover_hover,
            CoverHoverMode::Preview
        );
        assert!(!reloaded.components.media_bar.tooltip_enabled);
        assert_eq!(
            reloaded.components.media_bar.quick_control_buttons,
            vec![
                QuickControlButton::Previous,
                QuickControlButton::PlayPause,
                QuickControlButton::Next,
                QuickControlButton::Queue,
                QuickControlButton::InputDevice,
            ]
        );
    }

    #[test]
    fn timer_defaults_to_independent_island_and_survives_media_bar_hide() {
        let probe = test_probe(
            96,
            1920,
            vec![
                Span { start: 0, end: 160 },
                Span {
                    start: 800,
                    end: 1120,
                },
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            vec![
                (Anchor::Start, 0),
                (Anchor::Widgets, 160),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ],
            vec![(
                Anchor::Buttons,
                Span {
                    start: 800,
                    end: 1120,
                },
            )],
            Some(Alignment::Centered),
        );

        // 1) 开启 timer 插件后，默认同时产出 "main" 与 "timer" 两个独立任务栏岛，校验与求解均通过。
        let mut prefs = Preferences::default();
        prefs.timer.enabled = true;
        prefs.timer.show_in_taskbar = true;
        prefs.media_bar.taskbar_placement = TaskbarPlacementMode::Left;

        let layout = prefs.effective_taskbar_layout("primary");
        assert_eq!(layout.validate(None), Ok(()));
        let Surface::Taskbar { islands: raw } = &layout.surface else {
            unreachable!()
        };
        assert_eq!(raw.len(), 2);
        assert_eq!(raw[0].id, "main");
        assert!(
            !raw[0]
                .blocks
                .iter()
                .any(|b| b.unit == af_components::Unit::Timer)
        );
        assert_eq!(raw[1].id, "timer");
        assert_eq!(raw[1].blocks.len(), 1);
        assert_eq!(raw[1].blocks[0].unit, af_components::Unit::Timer);
        assert!(raw[1].blocks[0].visible);

        let mut side = None;
        let solved_islands =
            prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side);
        assert_eq!(solved_islands.len(), 2);
        assert_eq!(solved_islands[0].id, "main");
        assert!(solved_islands[0].main);
        assert_eq!(solved_islands[1].id, "timer");
        assert!(!solved_islands[1].main);
        assert_eq!(solved_islands[1].members, vec!["timer".to_owned()]);
        assert_eq!(solved_islands[1].min_dip, 40.0);
        let solved_both = solve(&probe, &solved_islands).expect("solve main + timer");
        assert!(solved_both.hidden.is_empty());
        assert_eq!(solved_both.islands.len(), 2);

        // 2) 禁用 media_bar 后："timer" 仍独立存活且保留其 Tray 定位，不被媒体栏 Left 对齐劫持。
        prefs.plugins.disabled_builtins.insert("media_bar".into());
        assert!(!prefs.media_taskbar_enabled());
        assert!(prefs.taskbar_enabled());
        let blocks_only_timer = prefs.all_taskbar_island_blocks("primary");
        assert_eq!(blocks_only_timer.len(), 1);
        assert_eq!(blocks_only_timer[0].0, "timer");
        assert_eq!(
            prefs.all_visible_units("primary"),
            vec![af_components::Unit::Timer]
        );

        let mut side2 = None;
        let timer_only =
            prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side2);
        assert_eq!(timer_only.len(), 1);
        assert_eq!(timer_only[0].id, "timer");
        assert!(timer_only[0].main);
        assert_eq!(timer_only[0].anchor, Anchor::Tray);
        assert_eq!(timer_only[0].edge_align, EdgeAlign::Start);
        assert_eq!(timer_only[0].offset_dip, -16.0);
        assert_eq!(timer_only[0].min_dip, 40.0);
        assert_eq!(timer_only[0].members, vec!["timer".to_owned()]);
        let solved_timer_only = solve(&probe, &timer_only).expect("solve timer only");
        assert!(solved_timer_only.hidden.is_empty());
        assert_eq!(solved_timer_only.islands.len(), 1);
        assert_eq!(solved_timer_only.islands[0].id, "timer");
        assert!(solved_timer_only.islands[0].span.end <= 1700);
        assert!(solved_timer_only.islands[0].span.start >= 1120);

        // 3) 恢复 media_bar，隐藏主岛所有块后："timer" 仍独立存活并保持用户拖拽位置，不跳回右侧。
        prefs.plugins.disabled_builtins.remove("media_bar");
        let mut custom_layout = prefs.effective_taskbar_layout("primary");
        if let Surface::Taskbar { islands } = &mut custom_layout.surface {
            for block in &mut islands[0].blocks {
                block.visible = false;
            }
            if let Some(timer_island) = islands.iter_mut().find(|i| i.id == "timer") {
                timer_island.anchor = Anchor::Start;
                timer_island.offset_dip = 180;
            }
        }
        assert_eq!(custom_layout.validate(None), Ok(()));
        let custom_prefs = prefs.with_taskbar_layout("primary", Some(custom_layout));
        let mut side3 = None;
        let only_timer_islands =
            custom_prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side3);
        assert_eq!(only_timer_islands.len(), 1);
        assert_eq!(only_timer_islands[0].id, "timer");
        assert_eq!(only_timer_islands[0].anchor, Anchor::Start);
        assert_eq!(only_timer_islands[0].offset_dip, 180.0);
        let solved_idle = solve(&probe, &only_timer_islands).expect("solve moved timer only");
        assert!(solved_idle.hidden.is_empty());
        assert_eq!(solved_idle.islands[0].id, "timer");
    }

    #[test]
    fn no_media_main_visibility_is_independent_and_stops_metrics_lease_when_hidden() {
        let prefs = Preferences::default();
        // 默认未安装 metrics 插件：有媒体/无媒体均零占位、零采样。
        assert!(!prefs.metrics_plugin_enabled());
        assert!(!prefs.effective_taskbar_wants_metrics("primary"));
        let idle_blocks = prefs.main_blocks_for_media_state("primary", false);
        let idle_visible: Vec<af_components::Unit> = idle_blocks
            .iter()
            .filter(|b| b.visible)
            .map(|b| b.unit)
            .collect();
        assert_eq!(idle_visible, vec![af_components::Unit::QuickLaunch]);

        // 无媒体态显式勾选 AppVolume（纯媒体栏辅助按钮）正常生效。
        let with_idle_vol = prefs.with_media_bar_quick_patch(&MediaBarQuickPatch {
            no_media_main_units: Some(vec![
                af_components::Unit::QuickLaunch,
                af_components::Unit::AppVolume,
            ]),
            ..Default::default()
        });
        let idle_blocks_with_vol = with_idle_vol.main_blocks_for_media_state("primary", false);
        assert!(
            idle_blocks_with_vol
                .iter()
                .any(|b| b.visible && b.unit == af_components::Unit::AppVolume)
        );
        assert!(!with_idle_vol.effective_taskbar_wants_metrics("primary"));
    }

    #[test]
    fn metrics_defaults_to_not_installed_zero_footprint_and_independent_island_when_enabled() {
        let probe = test_probe(
            96,
            1920,
            vec![
                Span { start: 0, end: 160 },
                Span {
                    start: 800,
                    end: 1120,
                },
                Span {
                    start: 1700,
                    end: 1920,
                },
            ],
            vec![
                (Anchor::Start, 0),
                (Anchor::Widgets, 160),
                (Anchor::Buttons, 960),
                (Anchor::Tray, 1700),
            ],
            vec![(
                Anchor::Buttons,
                Span {
                    start: 800,
                    end: 1120,
                },
            )],
            Some(Alignment::Centered),
        );

        // 1) 默认未安装：无 metrics 岛且零采样。
        let mut prefs = Preferences::default();
        assert!(!prefs.metrics_plugin_enabled());
        assert!(!prefs.effective_taskbar_wants_metrics("primary"));
        assert!(
            !prefs
                .all_visible_units("primary")
                .contains(&af_components::Unit::Metrics)
        );

        // 2) 开启 metrics 插件：默认独立生成 "metrics" 岛，与媒体栏彻底解耦。
        prefs.metrics.enabled = true;
        prefs.metrics.show_in_taskbar = true;
        assert!(prefs.metrics_plugin_enabled());
        assert!(prefs.effective_taskbar_wants_metrics("primary"));
        let layout = prefs.effective_taskbar_layout("primary");
        let Surface::Taskbar { islands } = &layout.surface else {
            unreachable!()
        };
        assert_eq!(islands.len(), 2);
        assert_eq!(islands[0].id, "main");
        assert!(
            !islands[0]
                .blocks
                .iter()
                .any(|b| b.unit == af_components::Unit::Metrics)
        );
        assert_eq!(islands[1].id, "metrics");
        assert_eq!(islands[1].blocks[0].unit, af_components::Unit::Metrics);
        assert!(islands[1].blocks[0].visible);

        // 3) 禁用 media_bar 后："metrics" 独立岛存活并保持采样。
        prefs.plugins.disabled_builtins.insert("media_bar".into());
        assert!(!prefs.media_taskbar_enabled());
        assert!(prefs.taskbar_enabled());
        assert!(prefs.effective_taskbar_wants_metrics("primary"));
        let mut side = None;
        let only_metrics =
            prefs.taskbar_islands_with_probe_stateful("primary", Some(&probe), &mut side);
        assert_eq!(only_metrics.len(), 1);
        assert_eq!(only_metrics[0].id, "metrics");
        assert_eq!(only_metrics[0].anchor, Anchor::Tray);
        assert_eq!(only_metrics[0].min_dip, 40.0);

        // 4) 手动合并进 main 后：无媒体态下仍保持可见与采样；禁用插件后立即零占位且停采。
        prefs.plugins.disabled_builtins.remove("media_bar");
        let mut merged = prefs.taskbar_layout("primary");
        if let Surface::Taskbar { islands } = &mut merged.surface {
            islands[0].blocks.push(Block {
                unit: af_components::Unit::Metrics,
                visible: true,
                steps: 2,
            });
        }
        let merged_prefs = prefs.with_taskbar_layout("primary", Some(merged));
        assert!(
            merged_prefs
                .main_blocks_for_media_state("primary", false)
                .iter()
                .any(|b| b.visible && b.unit == af_components::Unit::Metrics)
        );
        assert!(merged_prefs.effective_taskbar_wants_metrics("primary"));

        let mut disabled_prefs = merged_prefs;
        disabled_prefs.metrics.enabled = false;
        assert!(!disabled_prefs.metrics_plugin_enabled());
        assert!(!disabled_prefs.effective_taskbar_wants_metrics("primary"));
        assert!(
            !disabled_prefs
                .main_blocks_for_media_state("primary", false)
                .iter()
                .any(|b| b.visible && b.unit == af_components::Unit::Metrics)
        );
    }

    #[test]
    fn media_bar_quick_patch_merge_and_apply_to_clamps_and_syncs_lyric_axes() {
        let mut p1 = MediaBarQuickPatch {
            theme: Some(" af-dark ".into()),
            frost_strength: Some(150),
            button_icon_size_dip: Some(40),
            text_scale_percent: Some(60),
            font_weight: Some(600),
            custom_accent_hex: Some(Some(" #E11D48 ".into())),
            font_family: Some(Some(" Sarasa UI SC ".into())),
            auto_width_min_dip: Some(900),
            auto_width_max_dip: Some(400),
            lyrics_lines: Some(9),
            lyrics_word_effect_preset: Some(LyricWordEffect::FocusDepth),
            lyrics_spring_lift_tenths_px: Some(5),
            lyrics_glow_strength: Some(180),
            lyrics_inactive_blur_tenths_px: Some(99),
            spectrum_bands: Some(2),
            spectrum_fps: Some(60),
            spectrum_sensitivity: Some(999),
            quick_control_buttons: Some(vec![
                QuickControlButton::PlayPause,
                QuickControlButton::Next,
                QuickControlButton::PlayPause,
            ]),
            notifications_enabled: Some(true),
            notifications_anchor: Some(af_contract::notifications::Anchor::BottomRight),
            ..Default::default()
        };
        assert!(!p1.is_empty());

        // 单轴覆盖合并到含预设的补丁时，必须清掉旧 preset。
        p1.merge(MediaBarQuickPatch {
            font_weight: Some(550), // 非法字重（仅接受 400/500/600/700）在 apply_to 时应忽略
            lyrics_highlight_granularity: Some(LyricHighlightGranularity::Line),
            lyrics_word_glow: Some(true),
            ..Default::default()
        });
        assert_eq!(p1.lyrics_word_effect_preset, None);
        assert_eq!(
            p1.lyrics_highlight_granularity,
            Some(LyricHighlightGranularity::Line)
        );
        assert_eq!(p1.lyrics_word_glow, Some(true));

        let mut settings = af_contract::settings::Settings::default();
        let (app_dirty, mb_dirty, notif_dirty) = p1.apply_to(
            &mut settings.appearance,
            &mut settings.components.media_bar,
            &mut settings.media_and_notifications.notifications,
        );
        assert_eq!((app_dirty, mb_dirty, notif_dirty), (true, true, true));
        assert_eq!(settings.appearance.theme, "af-dark");
        assert_eq!(settings.appearance.frost_strength, 100);
        assert_eq!(settings.appearance.button_icon_size_dip, 26);
        assert_eq!(settings.appearance.text_scale_percent, 80);
        assert_eq!(settings.appearance.font_weight, 500); // 550 被忽略，保留默认 500
        assert_eq!(
            settings.appearance.custom_accent_hex.as_deref(),
            Some("#E11D48")
        );
        assert_eq!(
            settings.appearance.font_family.as_deref(),
            Some("Sarasa UI SC")
        );
        assert_eq!(settings.components.media_bar.auto_width_min_dip, 900);
        assert_eq!(settings.components.media_bar.auto_width_max_dip, 900);
        assert_eq!(settings.components.media_bar.lyrics_lines, 2);
        assert!(settings.components.media_bar.lyrics_effect_customized);
        assert_eq!(
            settings.components.media_bar.lyrics_highlight_granularity,
            LyricHighlightGranularity::Line
        );
        assert!(!settings.components.media_bar.lyrics_word_by_word);
        assert!(settings.components.media_bar.lyrics_word_glow);
        assert_eq!(
            settings.components.media_bar.lyrics_spring_lift_tenths_px,
            10
        );
        assert_eq!(settings.components.media_bar.lyrics_glow_strength, 100);
        assert_eq!(
            settings.components.media_bar.lyrics_inactive_blur_tenths_px,
            40
        );
        assert_eq!(settings.components.media_bar.spectrum_bands, 9);
        assert_eq!(settings.components.media_bar.spectrum_fps, 30);
        assert_eq!(settings.components.media_bar.spectrum_sensitivity, 400);
        assert_eq!(
            settings.components.media_bar.quick_control_buttons,
            vec![QuickControlButton::PlayPause, QuickControlButton::Next]
        );
        assert!(settings.media_and_notifications.notifications.enabled);
        assert_eq!(
            settings.media_and_notifications.notifications.anchor,
            af_contract::notifications::Anchor::BottomRight
        );
        assert_eq!(settings.normalize(), Ok(()));

        // 预设覆盖合并到含单轴的补丁时，必须清掉单轴覆盖并重新应用预设。
        let mut p2 = MediaBarQuickPatch {
            lyrics_fill_style: Some(LyricFillStyle::SoftFeather),
            lyrics_word_glow: Some(true),
            lyrics_word_by_word: Some(false),
            ..Default::default()
        };
        p2.merge(MediaBarQuickPatch {
            lyrics_word_effect_preset: Some(LyricWordEffect::SpringLift),
            custom_accent_hex: Some(None),
            font_family: Some(Some("   ".into())),
            ..Default::default()
        });
        assert_eq!(p2.lyrics_fill_style, None);
        assert_eq!(p2.lyrics_word_glow, None);
        assert_eq!(p2.lyrics_word_by_word, None);
        assert_eq!(
            p2.lyrics_word_effect_preset,
            Some(LyricWordEffect::SpringLift)
        );
        let (app_dirty, mb_dirty, notif_dirty) = p2.apply_to(
            &mut settings.appearance,
            &mut settings.components.media_bar,
            &mut settings.media_and_notifications.notifications,
        );
        assert_eq!((app_dirty, mb_dirty, notif_dirty), (true, true, false));
        assert_eq!(settings.appearance.custom_accent_hex, None);
        assert_eq!(settings.appearance.font_family, None);
        assert!(!settings.components.media_bar.lyrics_effect_customized);
        assert_eq!(
            settings.components.media_bar.lyrics_motion_style,
            LyricMotionStyle::SpringLift
        );
        assert!(settings.components.media_bar.lyrics_word_by_word);
        assert!(!settings.components.media_bar.lyrics_word_glow);
        assert_eq!(settings.normalize(), Ok(()));
    }

    #[test]
    fn metrics_and_timer_quick_patches_merge_clamp_and_update_preferences() {
        let mut mp = MetricsQuickPatch {
            mode: Some(MetricsLayoutMode::Split),
            cycle_interval_secs: Some(1),
            enabled_metrics: Some(vec![MetricKind::Cpu, MetricKind::Gpu, MetricKind::Cpu]),
            ..Default::default()
        };
        mp.merge(MetricsQuickPatch {
            style: Some(MetricsVisualStyle::Ring),
            cycle_interval_secs: Some(99),
            ..Default::default()
        });
        assert!(!mp.is_empty());
        let mut metrics = MetricsSettings::default();
        assert!(mp.apply_to(&mut metrics));
        assert_eq!(metrics.mode, MetricsLayoutMode::Split);
        assert_eq!(metrics.style, MetricsVisualStyle::Ring);
        assert_eq!(metrics.cycle_interval_secs, 30);
        assert_eq!(
            metrics.enabled_metrics,
            vec![MetricKind::Cpu, MetricKind::Gpu]
        );
        // 空列表不清空已有指标且不标脏。
        let empty_list = MetricsQuickPatch {
            enabled_metrics: Some(Vec::new()),
            ..Default::default()
        };
        assert!(!empty_list.apply_to(&mut metrics));
        assert_eq!(metrics.enabled_metrics.len(), 2);

        let mut tp = TimerQuickPatch {
            focus_minutes: Some(0),
            short_break_minutes: Some(99),
            long_break_minutes: Some(200),
            auto_advance: Some(true),
            ..Default::default()
        };
        tp.merge(TimerQuickPatch {
            focus_minutes: Some(45),
            notify_on_complete: Some(false),
            show_desktop_card: Some(false),
            ..Default::default()
        });
        assert!(!tp.is_empty());
        let prefs = Preferences::default()
            .with_metrics_quick_patch(&mp)
            .with_timer_quick_patch(&tp);
        assert_eq!(prefs.metrics.cycle_interval_secs, 30);
        assert_eq!(prefs.timer.focus_minutes, 45);
        assert_eq!(prefs.timer.short_break_minutes, 60);
        assert_eq!(prefs.timer.long_break_minutes, 90);
        assert!(prefs.timer.auto_advance);
        assert!(!prefs.timer.notify_on_complete);
        assert!(!prefs.timer.show_desktop_card);
    }

    #[test]
    fn from_cover_falls_back_to_dwm_system_accent_and_three_islands_override_independently() {
        let mut prefs = Preferences::default();
        prefs.appearance.theme = af_skin::BuiltinSkinId::DarkFrosted.as_str().into();
        prefs.appearance.accent_source = AccentSource::FromCover;
        let dwm_sys = [0xD9, 0x77, 0x06, 255]; // 琥珀色系统强调色
        prefs.system_accent = Some(dwm_sys);

        let sys_expected = {
            let mut p = prefs.clone();
            p.appearance.accent_source = AccentSource::System;
            p.resolve_skin(None)
        };
        // 1) 无媒体/无封面时 FromCover 平滑回退至 DWM 系统强调色。
        let no_cover = prefs.resolve_skin(None);
        assert_eq!(no_cover.colors.primary, sys_expected.colors.primary);

        // 2) 纯灰无彩度封面（无法提取有效 HCT 主色）同样回退至 DWM 系统强调色。
        let gray_cover = [128u8, 128, 128, 255].repeat(16);
        let unextractable = prefs.resolve_skin(Some(&gray_cover));
        assert_eq!(unextractable.colors.primary, sys_expected.colors.primary);

        // 3) 三岛独立覆写互不干扰：媒体栏跟随封面，性能监控自定义绿，计时器自定义玫红。
        let vivid_cover = [0x25u8, 0x63, 0xEB, 255].repeat(16);
        prefs.media_bar.accent_override = PluginAccentOverride::FromCover;
        prefs.metrics.accent_override = PluginAccentOverride::Custom {
            hex: "#059669".into(),
        };
        prefs.timer.accent_override = PluginAccentOverride::Custom {
            hex: "#E11D48".into(),
        };
        let media_skin = prefs.resolve_plugin_skin_with_taskbar_sample(
            &prefs.media_bar.accent_override,
            Some(&vivid_cover),
            None,
            None,
        );
        let metrics_skin = prefs.resolve_plugin_skin_with_taskbar_sample(
            &prefs.metrics.accent_override,
            Some(&vivid_cover),
            None,
            None,
        );
        let timer_skin = prefs.resolve_plugin_skin_with_taskbar_sample(
            &prefs.timer.accent_override,
            Some(&vivid_cover),
            None,
            None,
        );
        assert_ne!(media_skin.colors.primary, metrics_skin.colors.primary);
        assert_ne!(media_skin.colors.primary, timer_skin.colors.primary);
        assert_ne!(metrics_skin.colors.primary, timer_skin.colors.primary);
        // 性能监控若也设 FromCover 但无封面，回退至系统强调色。
        let metrics_fallback = prefs.resolve_plugin_skin_with_taskbar_sample(
            &PluginAccentOverride::FromCover,
            None,
            None,
            None,
        );
        assert_eq!(metrics_fallback.colors.primary, sys_expected.colors.primary);
    }

    #[test]
    fn species_b_islands_lock_exact_snug_widths_and_hide_resize_handles() {
        let mut prefs = Preferences::default();
        prefs.metrics.enabled = true;
        prefs.metrics.show_in_taskbar = true;
        prefs.metrics.mode = MetricsLayoutMode::Cycle;
        prefs.metrics.style = MetricsVisualStyle::Compact;
        prefs.metrics.enabled_metrics = vec![MetricKind::Cpu, MetricKind::Memory, MetricKind::Gpu];
        prefs.timer.enabled = true;
        prefs.timer.show_in_taskbar = true;
        prefs.timer.size_tier = TimerSizeTier::Compact;
        for id in ["metrics", "timer"] {
            if let Some(m) = builtin_catalog().into_iter().find(|m| m.id == id) {
                prefs.plugins.set_state(&m, true, true);
            }
        }

        let islands_s = prefs.taskbar_islands("primary");
        let timer_s = islands_s.iter().find(|i| i.id == "timer").expect("timer");
        let metrics_cycle = islands_s
            .iter()
            .find(|i| i.id == "metrics")
            .expect("metrics");
        assert!(af_components::is_fixed_structure_members(&timer_s.members));
        assert!(af_components::is_fixed_structure_members(
            &metrics_cycle.members
        ));
        assert!(!af_components::is_fixed_structure_members(
            &islands_s[0].members
        ));

        // 计时器 S 挡严格窄于 M 挡。
        prefs.timer.size_tier = TimerSizeTier::Standard;
        let islands_m = prefs.taskbar_islands("primary");
        let timer_m = islands_m.iter().find(|i| i.id == "timer").expect("timer");
        assert!(timer_s.preferred_dip < timer_m.preferred_dip);

        // 性能监控并列(3项)严格宽于轮播(1项)，且环形仪表宽于极简紧凑。
        prefs.metrics.mode = MetricsLayoutMode::Split;
        let islands_split = prefs.taskbar_islands("primary");
        let metrics_split = islands_split
            .iter()
            .find(|i| i.id == "metrics")
            .expect("metrics");
        assert!(metrics_split.preferred_dip > metrics_cycle.preferred_dip * 2.0);

        prefs.metrics.mode = MetricsLayoutMode::Cycle;
        prefs.metrics.style = MetricsVisualStyle::Ring;
        let islands_ring = prefs.taskbar_islands("primary");
        let metrics_ring = islands_ring
            .iter()
            .find(|i| i.id == "metrics")
            .expect("metrics");
        assert!(metrics_ring.preferred_dip > metrics_cycle.preferred_dip);
    }
}
