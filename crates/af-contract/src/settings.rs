//! 模式启用、每模式每显示器布局和共享组件配置。

use std::collections::{BTreeMap, BTreeSet, HashSet};

use af_components::{Behavior, Layout, PresetId, PropertyId, Unit, normalize_behavior};
use af_lyrics::arbitration::{LocalMode, SourceSettings};
use af_media::{Policy, SelectionMode, source_id};
use serde::{Deserialize, Serialize};

use crate::{
    ErrorCode, Schema,
    input::{Bindings, DeviceHotkey},
    notifications,
};

pub use af_components::Mode;
pub use af_taskbar::PlacementMode as TaskbarPlacementMode;

pub const SCHEMA: u32 = 1;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub display: DisplaySettings,
    pub components: ComponentSettings,
    pub appearance: AppearanceSettings,
    pub lyrics: LyricsSettings,
    pub interaction: InteractionSettings,
    pub media_and_notifications: MediaSettings,
    pub application: ApplicationSettings,
    #[serde(default)]
    pub audio_devices: crate::audio::DeviceSettings,
    #[serde(default)]
    pub plugins: crate::plugins::PluginSettings,
    #[serde(default)]
    pub timer: TimerSettings,
    #[serde(default)]
    pub metrics: MetricsSettings,
}

/// 插件独立强调色覆写（默认继承全局 `AppearanceSettings.accent_source`，按需独立覆写）。
#[derive(Clone, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginAccentOverride {
    #[default]
    FollowGlobal,
    System,
    FromCover,
    Custom {
        hex: String,
    },
}

impl PluginAccentOverride {
    pub const fn is_follow_global(&self) -> bool {
        matches!(self, Self::FollowGlobal)
    }

    pub fn custom_hex(&self) -> Option<&str> {
        match self {
            Self::Custom { hex } => Some(hex.as_str()),
            _ => None,
        }
    }

    /// 结合全局强调色配置解析当前插件最终生效的 `(AccentSource, custom_hex)`。
    pub fn resolve_source<'a>(
        &'a self,
        global_source: AccentSource,
        global_hex: Option<&'a str>,
    ) -> (AccentSource, Option<&'a str>) {
        match self {
            Self::FollowGlobal => (global_source, global_hex),
            Self::System => (AccentSource::System, None),
            Self::FromCover => (AccentSource::FromCover, None),
            Self::Custom { hex } => (AccentSource::Custom, Some(hex.as_str())),
        }
    }

    fn normalize(&mut self) -> Result<(), &'static str> {
        if let Self::Custom { hex } = self {
            normalize_text(hex)?;
            validate_hex_color(hex)?;
        }
        Ok(())
    }
}

/// 独立任务栏岛（性能监控、计时器）表面材质覆写。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSurfaceOverride {
    /// 跟随全局任务栏材质；全局为 `CoverBackdrop` 时自动回退为 `Frosted` 磨砂。
    #[default]
    FollowGlobal,
    Transparent,
    Frosted,
}

impl PluginSurfaceOverride {
    pub const ALL: [Self; 3] = [Self::FollowGlobal, Self::Transparent, Self::Frosted];

    /// 解析独立岛最终生效的 `SurfaceMode`（`FollowGlobal` 下 `CoverBackdrop` 回退 `Frosted`）。
    pub const fn resolve_for_standalone(self, global: SurfaceMode) -> SurfaceMode {
        match self {
            Self::FollowGlobal => match global {
                SurfaceMode::Transparent => SurfaceMode::Transparent,
                SurfaceMode::Frosted | SurfaceMode::CoverBackdrop => SurfaceMode::Frosted,
            },
            Self::Transparent => SurfaceMode::Transparent,
            Self::Frosted => SurfaceMode::Frosted,
        }
    }
}

/// 计时器任务栏独立岛形态挡位（物种 B 固定结构岛：宽度按挡位严丝合缝锁定）。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerSizeTier {
    /// 紧凑挡 (S)：仅展示纯时间数字，零多余留白。
    Compact,
    /// 标准挡 (M)：时间数字 + 状态色点 + 微进度条。
    #[default]
    Standard,
}

/// 任务栏计时器岛视觉样式。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerVisualStyle {
    /// 极简线：精修版 + 细腻平滑底部进度条。
    #[default]
    MinimalLine,
    /// 微圆环：左侧图标位高精度矢量圆环进度弧 + 状态色内核。
    MiniRing,
    /// 胶囊充能：克制的强调色半透明柔光从左向右漫过胶囊底。
    CapsuleFill,
}

impl TimerVisualStyle {
    pub const ALL: [Self; 3] = [Self::MinimalLine, Self::MiniRing, Self::CapsuleFill];
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MetricsSettings {
    pub enabled: bool,
    pub show_in_taskbar: bool,
    pub mode: MetricsLayoutMode,
    pub style: MetricsVisualStyle,
    pub cycle_interval_secs: u8,
    pub enabled_metrics: Vec<MetricKind>,
    #[serde(default)]
    pub accent_override: PluginAccentOverride,
    #[serde(default)]
    pub surface_override: PluginSurfaceOverride,
}

impl Default for MetricsSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            show_in_taskbar: true,
            mode: MetricsLayoutMode::Cycle,
            style: MetricsVisualStyle::Compact,
            cycle_interval_secs: default_metrics_cycle_interval_secs(),
            enabled_metrics: default_metrics_enabled(),
            accent_override: PluginAccentOverride::FollowGlobal,
            surface_override: PluginSurfaceOverride::FollowGlobal,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TimerSettings {
    pub enabled: bool,
    pub show_in_taskbar: bool,
    pub show_desktop_card: bool,
    #[serde(default)]
    pub size_tier: TimerSizeTier,
    #[serde(default)]
    pub visual_style: TimerVisualStyle,
    pub focus_minutes: u16,
    pub short_break_minutes: u16,
    pub long_break_minutes: u16,
    pub long_break_every: u8,
    pub auto_advance: bool,
    pub notify_on_complete: bool,
    #[serde(default = "default_true")]
    pub sound_on_complete: bool,
    #[serde(default)]
    pub task_label: String,
    #[serde(default)]
    pub accent_override: PluginAccentOverride,
    #[serde(default)]
    pub surface_override: PluginSurfaceOverride,
}

impl Default for TimerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            show_in_taskbar: true,
            show_desktop_card: true,
            size_tier: TimerSizeTier::Standard,
            visual_style: TimerVisualStyle::MinimalLine,
            focus_minutes: 25,
            short_break_minutes: 5,
            long_break_minutes: 15,
            long_break_every: 4,
            auto_advance: false,
            notify_on_complete: true,
            sound_on_complete: true,
            task_label: String::new(),
            accent_override: PluginAccentOverride::FollowGlobal,
            surface_override: PluginSurfaceOverride::FollowGlobal,
        }
    }
}

impl TimerSettings {
    pub const fn pomodoro_config(&self) -> crate::timer::PomodoroConfig {
        crate::timer::PomodoroConfig {
            focus_ms: self.focus_minutes as u64 * 60 * 1_000,
            short_break_ms: self.short_break_minutes as u64 * 60 * 1_000,
            long_break_ms: self.long_break_minutes as u64 * 60 * 1_000,
            long_break_every: self.long_break_every,
            auto_advance: self.auto_advance,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplaySettings {
    pub enabled_modes: BTreeSet<Mode>,
    pub layouts: Vec<DisplayLayout>,
    #[serde(default)]
    pub desktop_cards: Vec<DesktopCardPlacement>,
    #[serde(default)]
    pub floating_bar: FloatingBarSettings,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            enabled_modes: BTreeSet::from([Mode::Taskbar, Mode::DesktopCard]),
            layouts: Vec::new(),
            desktop_cards: Vec::new(),
            floating_bar: FloatingBarSettings::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DesktopCardPlacement {
    pub card_id: String,
    pub display_id: String,
    pub x_dip: f32,
    pub y_dip: f32,
    pub width_dip: f32,
    pub height_dip: f32,
    pub show_lyrics: bool,
    pub pinned: bool,
    #[serde(default)]
    pub theme_override: Option<String>,
    #[serde(default)]
    pub backdrop_override: Option<BackdropPreference>,
    #[serde(default)]
    pub accent_override: PluginAccentOverride,
}

impl Default for DesktopCardPlacement {
    fn default() -> Self {
        Self {
            card_id: "media_card".into(),
            display_id: "primary".into(),
            x_dip: 24.0,
            y_dip: 24.0,
            width_dip: 460.0,
            height_dip: 428.0,
            show_lyrics: true,
            pinned: false,
            theme_override: None,
            backdrop_override: None,
            accent_override: PluginAccentOverride::FollowGlobal,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FloatingAnchorEdge {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FloatingBarSettings {
    pub edge_collapse: bool,
    pub anchor_edge: FloatingAnchorEdge,
    pub vertical: bool,
    pub x_dip: f32,
    pub y_dip: f32,
}

impl DisplaySettings {
    pub fn layout(&self, display_id: &str, mode: Mode) -> Option<&Layout> {
        self.layouts
            .iter()
            .find(|entry| {
                entry.layout.surface.mode() == mode
                    && entry.display_id.eq_ignore_ascii_case(display_id)
            })
            .map(|entry| &entry.layout)
    }

    pub fn effective_layout(&self, display_id: &str, mode: Mode) -> Layout {
        self.layout(display_id, mode)
            .cloned()
            .unwrap_or_else(|| PresetId::recommended(mode).materialize())
    }

    pub fn set_layout(
        &mut self,
        display_id: String,
        mode: Mode,
        layout: Option<Layout>,
    ) -> Result<(), &'static str> {
        let mut display_id = display_id;
        normalize_text(&mut display_id)?;
        let validated = match layout {
            Some(mut layout) => {
                if layout.surface.mode() != mode {
                    return Err("Display layout does not match its mode");
                }
                layout.edited = true;
                layout.normalize().map_err(|_| "Invalid component layout")?;
                layout
                    .validate(None)
                    .map_err(|_| "Invalid component layout")?;
                Some(layout)
            }
            None => None,
        };
        self.layouts.retain(|entry| {
            entry.layout.surface.mode() != mode
                || !entry.display_id.eq_ignore_ascii_case(&display_id)
        });
        if let Some(layout) = validated {
            self.layouts.push(DisplayLayout { display_id, layout });
            self.layouts.sort_by(|left, right| {
                left.layout
                    .surface
                    .mode()
                    .cmp(&right.layout.surface.mode())
                    .then(left.display_id.cmp(&right.display_id))
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayLayout {
    pub display_id: String,
    pub layout: Layout,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ComponentSettings {
    pub behavior: Behavior,
    pub quick_launch: QuickLaunchSettings,
    #[serde(default)]
    pub media_bar: MediaBarVisualSettings,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverProgressMode {
    #[default]
    None,
    Line,
    Fill,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverHoverMode {
    Off,
    None,
    #[default]
    Zoom,
    Preview,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextLayoutMode {
    #[default]
    TwoLineAdaptive,
    SingleLine,
    TwoLineCenter,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlignMode {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpectrumColorMode {
    #[default]
    Accent,
    Monochrome,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpectrumStyle {
    Area,
    #[default]
    Bars,
    Waveform,
    MirroredBars,
    Dots,
    SiriWave,
    #[serde(alias = "pixel_bars")]
    SegmentShadow,
    MatrixLed,
    VfdMeter,
}

impl SpectrumStyle {
    pub const ALL: [Self; 9] = [
        Self::Bars,
        Self::Area,
        Self::Waveform,
        Self::MirroredBars,
        Self::Dots,
        Self::SiriWave,
        Self::SegmentShadow,
        Self::MatrixLed,
        Self::VfdMeter,
    ];
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricsLayoutMode {
    #[default]
    Cycle,
    Split,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricsVisualStyle {
    #[default]
    Compact,
    Full,
    Bar,
    Ring,
    Line,
    Area,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
    Cpu,
    Memory,
    Gpu,
    ProcessMemory,
    Network,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HoverControlsMode {
    #[default]
    External,
    InlineBlur,
    Off,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickControlButton {
    Previous,
    PlayPause,
    Next,
    OutputDevice,
    InputDevice,
    AppVolume,
    Queue,
}

impl QuickControlButton {
    pub const ALL: [Self; 7] = [
        Self::Previous,
        Self::PlayPause,
        Self::Next,
        Self::OutputDevice,
        Self::InputDevice,
        Self::AppVolume,
        Self::Queue,
    ];

    pub fn default_list() -> Vec<Self> {
        Self::ALL.to_vec()
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FullPanelTrigger {
    #[default]
    Click,
    Hover,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpectrumSourceMode {
    #[default]
    FollowMedia,
    MediaApplication,
    AllApplications,
}

impl SpectrumSourceMode {
    pub const ALL: [Self; 3] = [
        Self::FollowMedia,
        Self::MediaApplication,
        Self::AllApplications,
    ];

    pub const fn to_target(self) -> crate::spectrum::Target {
        match self {
            Self::FollowMedia => crate::spectrum::Target::FollowMedia,
            Self::MediaApplication => crate::spectrum::Target::MediaApplication,
            Self::AllApplications => crate::spectrum::Target::AllApplications,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricHighlightGranularity {
    #[default]
    Char,
    Word,
    Line,
}

impl LyricHighlightGranularity {
    pub const ALL: [Self; 3] = [Self::Char, Self::Word, Self::Line];
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricFillStyle {
    #[default]
    SharpSweep,
    SoftFeather,
    WordFade,
}

impl LyricFillStyle {
    pub const ALL: [Self; 3] = [Self::SharpSweep, Self::SoftFeather, Self::WordFade];
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricMotionStyle {
    #[default]
    None,
    SpringLift,
    GentleScale,
}

impl LyricMotionStyle {
    pub const ALL: [Self; 3] = [Self::None, Self::SpringLift, Self::GentleScale];
}

/// 4 个正交歌词特效组合轴的解析快照。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LyricEffectAxes {
    pub granularity: LyricHighlightGranularity,
    pub fill: LyricFillStyle,
    pub motion: LyricMotionStyle,
    pub spring_lift_tenths_px: u8,
    pub word_glow: bool,
    pub glow_radius_px: u8,
    pub glow_strength: u8,
    pub unsung_defocus: bool,
    pub inactive_blur_tenths_px: u8,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricWordEffect {
    #[default]
    Sweep,
    Feather,
    SpringLift,
    LuminousGlow,
    FocusDepth,
}

impl LyricWordEffect {
    pub const ALL: [Self; 5] = [
        Self::Sweep,
        Self::Feather,
        Self::SpringLift,
        Self::LuminousGlow,
        Self::FocusDepth,
    ];

    /// 返回该快捷预设对应的 4 轴组合默认值。
    pub const fn preset_axes(
        self,
    ) -> (
        LyricHighlightGranularity,
        LyricFillStyle,
        LyricMotionStyle,
        bool,
        bool,
    ) {
        match self {
            Self::Sweep => (
                LyricHighlightGranularity::Char,
                LyricFillStyle::SharpSweep,
                LyricMotionStyle::None,
                false,
                false,
            ),
            Self::Feather => (
                LyricHighlightGranularity::Char,
                LyricFillStyle::SoftFeather,
                LyricMotionStyle::None,
                false,
                false,
            ),
            Self::SpringLift => (
                LyricHighlightGranularity::Char,
                LyricFillStyle::SharpSweep,
                LyricMotionStyle::SpringLift,
                false,
                false,
            ),
            Self::LuminousGlow => (
                LyricHighlightGranularity::Char,
                LyricFillStyle::SharpSweep,
                LyricMotionStyle::None,
                true,
                false,
            ),
            Self::FocusDepth => (
                LyricHighlightGranularity::Word,
                LyricFillStyle::WordFade,
                LyricMotionStyle::GentleScale,
                false,
                true,
            ),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MediaBarVisualSettings {
    #[serde(default)]
    pub cover_progress: CoverProgressMode,
    #[serde(default)]
    pub cover_hover: CoverHoverMode,
    #[serde(default)]
    pub cover_compact: bool,
    #[serde(default)]
    pub text_layout: TextLayoutMode,
    #[serde(default)]
    pub text_align: TextAlignMode,
    #[serde(default = "default_true")]
    pub marquee_enabled: bool,
    #[serde(default)]
    pub bottom_progress_bar: bool,
    #[serde(default = "default_lyrics_lines")]
    pub lyrics_lines: u8,
    #[serde(default = "default_true")]
    pub lyrics_translation: bool,
    #[serde(default)]
    pub lyrics_romanization: bool,
    #[serde(default)]
    pub lyrics_simplified: bool,
    #[serde(default = "default_true")]
    pub lyrics_word_by_word: bool,
    #[serde(default)]
    pub lyrics_word_effect: LyricWordEffect,
    #[serde(default)]
    pub lyrics_highlight_granularity: LyricHighlightGranularity,
    #[serde(default)]
    pub lyrics_fill_style: LyricFillStyle,
    #[serde(default)]
    pub lyrics_motion_style: LyricMotionStyle,
    #[serde(default = "default_lyrics_spring_lift_tenths_px")]
    pub lyrics_spring_lift_tenths_px: u8,
    #[serde(default)]
    pub lyrics_word_glow: bool,
    #[serde(default)]
    pub lyrics_unsung_defocus: bool,
    #[serde(default)]
    pub lyrics_effect_customized: bool,
    #[serde(default = "default_lyrics_glow_radius_px")]
    pub lyrics_glow_radius_px: u8,
    #[serde(default = "default_lyrics_glow_strength")]
    pub lyrics_glow_strength: u8,
    #[serde(default = "default_lyrics_inactive_blur_tenths_px")]
    pub lyrics_inactive_blur_tenths_px: u8,
    #[serde(default = "default_true")]
    pub lyrics_auto_color: bool,
    #[serde(default)]
    pub lyrics_custom_highlight_hex: Option<String>,
    #[serde(default)]
    pub lyrics_custom_base_hex: Option<String>,
    #[serde(default)]
    pub spectrum_style: SpectrumStyle,
    #[serde(default)]
    pub spectrum_color_mode: SpectrumColorMode,
    #[serde(default = "default_spectrum_bands")]
    pub spectrum_bands: u8,
    #[serde(default = "default_spectrum_fps")]
    pub spectrum_fps: u8,
    #[serde(default = "default_spectrum_sensitivity")]
    pub spectrum_sensitivity: u16,
    #[serde(default)]
    pub spectrum_source: SpectrumSourceMode,
    #[serde(default)]
    pub spectrum_ignore_endpoint_mute: bool,
    #[serde(default)]
    pub hover_controls_mode: HoverControlsMode,
    #[serde(default = "default_quick_control_buttons")]
    pub quick_control_buttons: Vec<QuickControlButton>,
    #[serde(default)]
    pub full_panel_trigger: FullPanelTrigger,
    #[serde(default = "default_full_panel_hover_delay_ms")]
    pub full_panel_hover_delay_ms: u16,
    #[serde(default = "default_true")]
    pub tooltip_enabled: bool,
    #[serde(default = "default_true")]
    pub tooltip_hints_enabled: bool,
    #[serde(default)]
    pub taskbar_placement: TaskbarPlacementMode,
    #[serde(default)]
    pub auto_width: bool,
    #[serde(default = "default_auto_width_min_dip")]
    pub auto_width_min_dip: u16,
    #[serde(default = "default_auto_width_max_dip")]
    pub auto_width_max_dip: u16,
    /// 无媒体态下媒体控制主岛显示的模块白名单（默认仅显示快速启动小音符，隐藏性能监测等非必需项）。
    #[serde(default = "default_no_media_main_units")]
    pub no_media_main_units: Vec<Unit>,
    /// 媒体栏独立强调色覆写（默认跟随全局）。
    #[serde(default)]
    pub accent_override: PluginAccentOverride,
}

impl Default for MediaBarVisualSettings {
    fn default() -> Self {
        Self {
            cover_progress: CoverProgressMode::None,
            cover_hover: CoverHoverMode::Zoom,
            cover_compact: false,
            text_layout: TextLayoutMode::TwoLineAdaptive,
            text_align: TextAlignMode::Left,
            marquee_enabled: true,
            bottom_progress_bar: false,
            lyrics_lines: default_lyrics_lines(),
            lyrics_translation: true,
            lyrics_romanization: false,
            lyrics_simplified: false,
            lyrics_word_by_word: true,
            lyrics_word_effect: LyricWordEffect::Sweep,
            lyrics_highlight_granularity: LyricHighlightGranularity::Char,
            lyrics_fill_style: LyricFillStyle::SharpSweep,
            lyrics_motion_style: LyricMotionStyle::None,
            lyrics_spring_lift_tenths_px: default_lyrics_spring_lift_tenths_px(),
            lyrics_word_glow: false,
            lyrics_unsung_defocus: false,
            lyrics_effect_customized: false,
            lyrics_glow_radius_px: default_lyrics_glow_radius_px(),
            lyrics_glow_strength: default_lyrics_glow_strength(),
            lyrics_inactive_blur_tenths_px: default_lyrics_inactive_blur_tenths_px(),
            lyrics_auto_color: true,
            lyrics_custom_highlight_hex: None,
            lyrics_custom_base_hex: None,
            spectrum_style: SpectrumStyle::Bars,
            spectrum_color_mode: SpectrumColorMode::Accent,
            spectrum_bands: default_spectrum_bands(),
            spectrum_fps: default_spectrum_fps(),
            spectrum_sensitivity: default_spectrum_sensitivity(),
            spectrum_source: SpectrumSourceMode::FollowMedia,
            spectrum_ignore_endpoint_mute: false,
            hover_controls_mode: HoverControlsMode::External,
            quick_control_buttons: default_quick_control_buttons(),
            full_panel_trigger: FullPanelTrigger::Click,
            full_panel_hover_delay_ms: default_full_panel_hover_delay_ms(),
            tooltip_enabled: true,
            tooltip_hints_enabled: true,
            taskbar_placement: TaskbarPlacementMode::Auto,
            auto_width: false,
            auto_width_min_dip: default_auto_width_min_dip(),
            auto_width_max_dip: default_auto_width_max_dip(),
            no_media_main_units: default_no_media_main_units(),
            accent_override: PluginAccentOverride::FollowGlobal,
        }
    }
}

impl MediaBarVisualSettings {
    /// 应用 5 个一键快捷预设之一并填充对应的 4 轴正交组合参数。
    pub fn apply_lyric_effect_preset(&mut self, preset: LyricWordEffect) {
        let (granularity, fill, motion, word_glow, unsung_defocus) = preset.preset_axes();
        self.lyrics_word_effect = preset;
        self.lyrics_highlight_granularity = granularity;
        self.lyrics_fill_style = fill;
        self.lyrics_motion_style = motion;
        self.lyrics_word_glow = word_glow;
        self.lyrics_unsung_defocus = unsung_defocus;
        self.lyrics_effect_customized = false;
        self.lyrics_word_by_word = granularity != LyricHighlightGranularity::Line;
    }

    /// 解析当前生效的 4 轴歌词特效配置（未自定义时按预设派生，始终尊重滑块数值与整行开关）。
    pub fn resolved_lyric_effect_axes(&self) -> LyricEffectAxes {
        let (mut granularity, fill, motion, word_glow, unsung_defocus) =
            if self.lyrics_effect_customized {
                (
                    self.lyrics_highlight_granularity,
                    self.lyrics_fill_style,
                    self.lyrics_motion_style,
                    self.lyrics_word_glow,
                    self.lyrics_unsung_defocus,
                )
            } else {
                self.lyrics_word_effect.preset_axes()
            };
        if !self.lyrics_word_by_word {
            granularity = LyricHighlightGranularity::Line;
        }
        LyricEffectAxes {
            granularity,
            fill,
            motion,
            spring_lift_tenths_px: self.lyrics_spring_lift_tenths_px.clamp(10, 90),
            word_glow,
            glow_radius_px: self.lyrics_glow_radius_px.min(28),
            glow_strength: self.lyrics_glow_strength.min(100),
            unsung_defocus,
            inactive_blur_tenths_px: self.lyrics_inactive_blur_tenths_px.min(40),
        }
    }

    /// 若当前有效 4 轴组合精确匹配 5 个快捷预设之一则返回对应预设，否则返回 `None`。
    pub fn matching_lyric_effect_preset(&self) -> Option<LyricWordEffect> {
        let axes = self.resolved_lyric_effect_axes();
        LyricWordEffect::ALL.into_iter().find(|&preset| {
            let (g, f, m, glow, defocus) = preset.preset_axes();
            axes.granularity == g
                && axes.fill == f
                && axes.motion == m
                && axes.word_glow == glow
                && axes.unsung_defocus == defocus
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuickLaunchSettings {
    pub mode: QuickLaunchMode,
    pub entries: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickLaunchMode {
    #[default]
    List,
    SelectThenLaunch,
}

/// 返回本地可执行文件或快捷方式的显示名，不访问文件系统。
pub fn quick_launch_name(path: &str) -> Option<&str> {
    let [drive, b':', b'\\' | b'/', rest @ ..] = path.as_bytes() else {
        return None;
    };
    if !drive.is_ascii_alphabetic() || rest.contains(&b':') || path.chars().any(char::is_control) {
        return None;
    }
    let (name, extension) = path.rsplit(['\\', '/']).next()?.rsplit_once('.')?;
    (!name.trim().is_empty()
        && (extension.eq_ignore_ascii_case("exe") || extension.eq_ignore_ascii_case("lnk")))
    .then_some(name)
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceMode {
    #[default]
    Transparent,
    Frosted,
    CoverBackdrop,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FrostTint {
    #[default]
    Neutral,
    Cool,
    Warm,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentSource {
    #[default]
    System,
    FromCover,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BackdropPreference {
    #[default]
    Acrylic,
    Mica,
    MicaAlt,
    Solid,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlurredCoverStyle {
    #[default]
    AmbientMesh,
    CrispEdge,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppearanceSettings {
    pub theme: String,
    pub taskbar_background: bool,
    #[serde(default = "default_icon_pack")]
    pub icon_pack: String,
    #[serde(default)]
    pub surface_mode: SurfaceMode,
    #[serde(default)]
    pub frost_tint: FrostTint,
    #[serde(default = "default_frost_strength")]
    pub frost_strength: u8,
    #[serde(default)]
    pub blurred_cover_backdrop: bool,
    #[serde(default)]
    pub blurred_cover_style: BlurredCoverStyle,
    #[serde(default)]
    pub taskbar_border: bool,
    #[serde(default)]
    pub no_media_background: bool,
    #[serde(default)]
    pub accent_source: AccentSource,
    #[serde(default)]
    pub custom_accent_hex: Option<String>,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default = "default_font_weight")]
    pub font_weight: u16,
    #[serde(default = "default_text_scale_percent")]
    pub text_scale_percent: u8,
    #[serde(default)]
    pub native_backdrop: BackdropPreference,
    #[serde(default)]
    pub card_overlay_opacity: u8,
    #[serde(default = "default_button_icon_size_dip")]
    pub button_icon_size_dip: u8,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: "af".into(),
            taskbar_background: false,
            icon_pack: default_icon_pack(),
            surface_mode: SurfaceMode::Transparent,
            frost_tint: FrostTint::Neutral,
            frost_strength: default_frost_strength(),
            blurred_cover_backdrop: false,
            blurred_cover_style: BlurredCoverStyle::AmbientMesh,
            taskbar_border: false,
            no_media_background: false,
            accent_source: AccentSource::System,
            custom_accent_hex: None,
            font_family: None,
            font_weight: default_font_weight(),
            text_scale_percent: default_text_scale_percent(),
            native_backdrop: BackdropPreference::Acrylic,
            card_overlay_opacity: 0,
            button_icon_size_dip: default_button_icon_size_dip(),
        }
    }
}

impl AppearanceSettings {
    pub const LIGHT_THEME: &str = "af-light";
    pub const DARK_THEME: &str = "af-dark";

    pub fn light_theme_override(&self) -> Option<bool> {
        match self.theme.as_str() {
            Self::LIGHT_THEME => Some(true),
            Self::DARK_THEME => Some(false),
            _ => None,
        }
    }

    /// 解析互斥 3 选 1 的最终有效任务栏表面材质（兼容旧字段写法的单向收敛）。
    pub const fn effective_surface_mode(&self) -> SurfaceMode {
        match self.surface_mode {
            SurfaceMode::CoverBackdrop => SurfaceMode::CoverBackdrop,
            SurfaceMode::Frosted => {
                if self.blurred_cover_backdrop {
                    SurfaceMode::CoverBackdrop
                } else {
                    SurfaceMode::Frosted
                }
            }
            SurfaceMode::Transparent => {
                if self.blurred_cover_backdrop {
                    SurfaceMode::CoverBackdrop
                } else if self.taskbar_background {
                    SurfaceMode::Frosted
                } else {
                    SurfaceMode::Transparent
                }
            }
        }
    }

    /// 以互斥 3 选 1 语义设置任务栏表面材质，同步收敛旧布尔字段避免出现假开关或短路冲突。
    pub fn set_surface_mode(&mut self, mode: SurfaceMode) {
        self.surface_mode = mode;
        self.taskbar_background = mode == SurfaceMode::Frosted;
        self.blurred_cover_backdrop = mode == SurfaceMode::CoverBackdrop;
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LyricsSettings {
    pub folders: Vec<String>,
    pub sources: SourceSettings,
    #[serde(default = "default_true")]
    pub apple_music_original_name: bool,
    #[serde(default)]
    pub source_proxy: BTreeMap<String, bool>,
}

impl Default for LyricsSettings {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            sources: SourceSettings {
                enabled_source_ids: None,
                local_mode: LocalMode::First,
                ..Default::default()
            },
            apple_music_original_name: true,
            source_proxy: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct InteractionSettings {
    pub bindings: Bindings,
    pub device_hotkeys: Vec<DeviceHotkey>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MediaSettings {
    pub policy: Policy,
    #[serde(default = "default_true")]
    pub netease_source: bool,
    #[serde(default = "default_true")]
    pub kugou_source: bool,
    pub notifications: NotificationSettings,
}

impl Default for MediaSettings {
    fn default() -> Self {
        Self {
            policy: Policy::default(),
            netease_source: true,
            kugou_source: true,
            notifications: NotificationSettings::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotificationSettings {
    pub enabled: bool,
    pub show_when_fullscreen: bool,
    pub fixed_display: Option<String>,
    pub anchor: notifications::Anchor,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            show_when_fullscreen: false,
            fixed_display: None,
            anchor: notifications::Anchor::TopCenter,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    ZhHans,
    ZhHant,
    En,
    Vi,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApplicationSettings {
    pub language: Language,
    #[serde(default = "default_true")]
    pub plugins_enabled: bool,
}

impl Default for ApplicationSettings {
    fn default() -> Self {
        Self {
            language: Language::System,
            plugins_enabled: true,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_icon_pack() -> String {
    "fluent_regular".into()
}

fn default_frost_strength() -> u8 {
    50
}

fn default_font_weight() -> u16 {
    500
}

fn default_text_scale_percent() -> u8 {
    100
}

fn default_button_icon_size_dip() -> u8 {
    20
}

fn default_lyrics_lines() -> u8 {
    2
}

fn default_lyrics_spring_lift_tenths_px() -> u8 {
    50
}

fn default_lyrics_glow_radius_px() -> u8 {
    23
}

fn default_lyrics_glow_strength() -> u8 {
    75
}

fn default_lyrics_inactive_blur_tenths_px() -> u8 {
    19
}

fn default_spectrum_bands() -> u8 {
    22
}

fn default_spectrum_fps() -> u8 {
    24
}

fn default_spectrum_sensitivity() -> u16 {
    100
}

fn default_metrics_cycle_interval_secs() -> u8 {
    8
}

fn default_metrics_enabled() -> Vec<MetricKind> {
    vec![MetricKind::Cpu, MetricKind::Memory]
}

fn default_quick_control_buttons() -> Vec<QuickControlButton> {
    QuickControlButton::default_list()
}

fn default_full_panel_hover_delay_ms() -> u16 {
    300
}

fn default_auto_width_min_dip() -> u16 {
    220
}

fn default_auto_width_max_dip() -> u16 {
    680
}

/// 无媒体态下媒体控制主岛允许勾选显示的模块集合。
pub const NO_MEDIA_ALLOWED_MAIN_UNITS: [Unit; 4] = [
    Unit::QuickLaunch,
    Unit::AppVolume,
    Unit::InputDevice,
    Unit::OutputDevice,
];

/// 无媒体态默认主岛可见模块：仅展示快速启动小音符。
pub fn default_no_media_main_units() -> Vec<Unit> {
    vec![Unit::QuickLaunch]
}

/// 归一化无媒体主岛模块列表：过滤非法项、去重保序，空列表回退为 `[Unit::QuickLaunch]`。
pub fn normalize_no_media_main_units(units: &mut Vec<Unit>) {
    let mut seen = Vec::with_capacity(units.len());
    units.retain(|unit| {
        if NO_MEDIA_ALLOWED_MAIN_UNITS.contains(unit) && !seen.contains(unit) {
            seen.push(*unit);
            true
        } else {
            false
        }
    });
    if units.is_empty() {
        units.push(Unit::QuickLaunch);
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    All,
    Display,
    Components,
    Appearance,
    Lyrics,
    Interaction,
    MediaAndNotifications,
    Application,
    Timer,
    Metrics,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mutation {
    SetMode {
        mode: Mode,
        enabled: bool,
    },
    SetLayout {
        mode: Mode,
        display_id: String,
        layout: Option<Layout>,
    },
    SetBehavior {
        unit: Unit,
        properties: BTreeMap<PropertyId, String>,
    },
    SetPreferences {
        changes: Box<PreferenceChanges>,
    },
    SaveDefaults,
    ClearDefaults,
    Reset {
        scope: Scope,
    },
}

impl Mutation {
    /// 应用可预览的字段，默认值和重置仍由持久化写入者决定。
    pub fn preview(&self, settings: &mut Settings) -> Result<(), &'static str> {
        match self {
            Self::SetMode { mode, enabled } => {
                if *enabled {
                    settings.display.enabled_modes.insert(*mode);
                } else {
                    settings.display.enabled_modes.remove(mode);
                }
            }
            Self::SetLayout {
                mode,
                display_id,
                layout,
            } => {
                settings
                    .display
                    .set_layout(display_id.clone(), *mode, layout.clone())?;
            }
            Self::SetBehavior { unit, properties } => {
                let mut candidate = Behavior::from([(*unit, properties.clone())]);
                normalize_behavior(&mut candidate).map_err(|_| "Invalid component behavior")?;
                if let Some(normalized) = candidate.remove(unit) {
                    settings.components.behavior.insert(*unit, normalized);
                } else {
                    settings.components.behavior.remove(unit);
                }
            }
            Self::SetPreferences { changes } => (**changes).clone().apply(settings),
            Self::SaveDefaults | Self::ClearDefaults | Self::Reset { .. } => {}
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PreferenceChanges {
    pub appearance: Option<AppearanceSettings>,
    pub lyrics: Option<LyricsSettings>,
    pub interaction: Option<InteractionSettings>,
    pub media_and_notifications: Option<MediaSettings>,
    pub language: Option<Language>,
    pub plugins_enabled: Option<bool>,
    pub quick_launch: Option<QuickLaunchSettings>,
    pub media_bar: Option<MediaBarVisualSettings>,
    pub audio_devices: Option<crate::audio::DeviceSettings>,
    pub plugins: Option<crate::plugins::PluginSettings>,
    pub timer: Option<TimerSettings>,
    pub metrics: Option<MetricsSettings>,
    pub desktop_cards: Option<Vec<DesktopCardPlacement>>,
    pub floating_bar: Option<FloatingBarSettings>,
}

impl PreferenceChanges {
    pub fn merge(&mut self, next: Self) {
        self.appearance = next.appearance.or(self.appearance.take());
        self.lyrics = next.lyrics.or(self.lyrics.take());
        self.interaction = next.interaction.or(self.interaction.take());
        self.media_and_notifications = next
            .media_and_notifications
            .or(self.media_and_notifications.take());
        self.language = next.language.or(self.language);
        self.plugins_enabled = next.plugins_enabled.or(self.plugins_enabled);
        self.quick_launch = next.quick_launch.or(self.quick_launch.take());
        self.media_bar = next.media_bar.or(self.media_bar.take());
        self.audio_devices = next.audio_devices.or(self.audio_devices.take());
        self.plugins = next.plugins.or(self.plugins.take());
        self.timer = next.timer.or(self.timer.take());
        self.metrics = next.metrics.or(self.metrics.take());
        self.desktop_cards = next.desktop_cards.or(self.desktop_cards.take());
        self.floating_bar = next.floating_bar.or(self.floating_bar.take());
    }

    pub fn between(before: &Settings, after: &Settings) -> Option<Self> {
        let changes = Self {
            appearance: (before.appearance != after.appearance).then(|| after.appearance.clone()),
            lyrics: (before.lyrics != after.lyrics).then(|| after.lyrics.clone()),
            interaction: (before.interaction != after.interaction)
                .then(|| after.interaction.clone()),
            media_and_notifications: (before.media_and_notifications
                != after.media_and_notifications)
                .then(|| after.media_and_notifications.clone()),
            language: (before.application.language != after.application.language)
                .then_some(after.application.language),
            plugins_enabled: (before.application.plugins_enabled
                != after.application.plugins_enabled)
                .then_some(after.application.plugins_enabled),
            quick_launch: (before.components.quick_launch != after.components.quick_launch)
                .then(|| after.components.quick_launch.clone()),
            media_bar: (before.components.media_bar != after.components.media_bar)
                .then(|| after.components.media_bar.clone()),
            audio_devices: (before.audio_devices != after.audio_devices)
                .then(|| after.audio_devices.clone()),
            plugins: (before.plugins != after.plugins).then(|| after.plugins.clone()),
            timer: (before.timer != after.timer).then(|| after.timer.clone()),
            metrics: (before.metrics != after.metrics).then(|| after.metrics.clone()),
            desktop_cards: (before.display.desktop_cards != after.display.desktop_cards)
                .then(|| after.display.desktop_cards.clone()),
            floating_bar: (before.display.floating_bar != after.display.floating_bar)
                .then(|| after.display.floating_bar.clone()),
        };
        (changes.appearance.is_some()
            || changes.lyrics.is_some()
            || changes.interaction.is_some()
            || changes.media_and_notifications.is_some()
            || changes.language.is_some()
            || changes.plugins_enabled.is_some()
            || changes.quick_launch.is_some()
            || changes.media_bar.is_some()
            || changes.audio_devices.is_some()
            || changes.plugins.is_some()
            || changes.timer.is_some()
            || changes.metrics.is_some()
            || changes.desktop_cards.is_some()
            || changes.floating_bar.is_some())
        .then_some(changes)
    }

    fn apply(self, settings: &mut Settings) {
        if let Some(value) = self.appearance {
            settings.appearance = value;
        }
        if let Some(value) = self.lyrics {
            settings.lyrics = value;
        }
        if let Some(value) = self.interaction {
            settings.interaction = value;
        }
        if let Some(value) = self.media_and_notifications {
            settings.media_and_notifications = value;
        }
        if let Some(value) = self.language {
            settings.application.language = value;
        }
        if let Some(value) = self.plugins_enabled {
            settings.application.plugins_enabled = value;
        }
        if let Some(value) = self.quick_launch {
            settings.components.quick_launch = value;
        }
        if let Some(value) = self.media_bar {
            settings.components.media_bar = value;
        }
        if let Some(value) = self.audio_devices {
            settings.audio_devices = value;
        }
        if let Some(value) = self.plugins {
            settings.plugins = value;
        }
        if let Some(value) = self.timer {
            settings.timer = value;
        }
        if let Some(value) = self.metrics {
            settings.metrics = value;
        }
        if let Some(value) = self.desktop_cards {
            settings.display.desktop_cards = value;
        }
        if let Some(value) = self.floating_bar {
            settings.display.floating_bar = value;
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    BuiltIn,
    Primary,
    Backup,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub schema: u32,
    pub format: Schema,
    pub revision: u64,
    pub origin: Origin,
    pub current: Settings,
    pub has_personal_defaults: bool,
    pub read_only: bool,
    pub source_schema: Option<u32>,
    pub read_only_reason: Option<ErrorCode>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyStatus {
    Applied,
    Unchanged,
    Conflict,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyResult {
    pub status: ApplyStatus,
    pub snapshot: Snapshot,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub schema: u32,
    pub format: Schema,
    pub revision: u64,
    pub current: Settings,
    pub personal_defaults: Option<Settings>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            format: Schema::Schema1,
            revision: 0,
            current: Settings::default(),
            personal_defaults: None,
        }
    }
}

impl Settings {
    pub fn normalize(&mut self) -> Result<(), &'static str> {
        normalize_text(&mut self.appearance.theme)?;
        normalize_text(&mut self.appearance.icon_pack)?;
        if self.appearance.frost_strength > 100 {
            return Err("Invalid frost strength");
        }
        if !(100..=900).contains(&self.appearance.font_weight)
            || !self.appearance.font_weight.is_multiple_of(100)
        {
            return Err("Invalid font weight");
        }
        if !(80..=130).contains(&self.appearance.text_scale_percent) {
            return Err("Invalid text scale percent");
        }
        if self.appearance.card_overlay_opacity > 100 {
            return Err("Invalid card overlay opacity");
        }
        if !(14..=26).contains(&self.appearance.button_icon_size_dip) {
            return Err("Invalid button icon size");
        }
        if let Some(hex) = &mut self.appearance.custom_accent_hex {
            normalize_text(hex)?;
            validate_hex_color(hex)?;
        }
        if let Some(font) = &mut self.appearance.font_family {
            normalize_text(font)?;
        }

        let mut displays = BTreeSet::new();
        for entry in &mut self.display.layouts {
            normalize_text(&mut entry.display_id)?;
            let key = (
                entry.layout.surface.mode(),
                entry.display_id.to_ascii_lowercase(),
            );
            if !displays.insert(key) {
                return Err("Duplicate display layout");
            }
            entry
                .layout
                .normalize()
                .map_err(|_| "Invalid component layout")?;
        }
        self.display.layouts.sort_by(|left, right| {
            left.layout
                .surface
                .mode()
                .cmp(&right.layout.surface.mode())
                .then(left.display_id.cmp(&right.display_id))
        });
        for card in &mut self.display.desktop_cards {
            normalize_text(&mut card.card_id)?;
            normalize_text(&mut card.display_id)?;
            if let Some(theme) = &mut card.theme_override {
                normalize_text(theme)?;
            }
            card.accent_override.normalize()?;
            if !card.x_dip.is_finite()
                || !card.y_dip.is_finite()
                || !card.width_dip.is_finite()
                || !card.height_dip.is_finite()
                || card.width_dip <= 0.0
                || card.height_dip <= 0.0
            {
                return Err("Invalid desktop card geometry");
            }
        }
        if !self.display.floating_bar.x_dip.is_finite()
            || !self.display.floating_bar.y_dip.is_finite()
        {
            return Err("Invalid floating bar coordinates");
        }

        normalize_behavior(&mut self.components.behavior)
            .map_err(|_| "Invalid component behavior")?;
        let mut targets = HashSet::new();
        for path in &mut self.components.quick_launch.entries {
            normalize_text(path)?;
            if quick_launch_name(path).is_none() || !targets.insert(path.to_lowercase()) {
                return Err("Invalid or duplicate quick launch target");
            }
        }
        if !(1..=2).contains(&self.components.media_bar.lyrics_lines) {
            return Err("Invalid lyrics line count");
        }
        if self.components.media_bar.lyrics_glow_radius_px > 28 {
            return Err("Invalid lyrics glow radius");
        }
        if !(10..=90).contains(&self.components.media_bar.lyrics_spring_lift_tenths_px) {
            return Err("Invalid lyrics spring lift");
        }
        if self.components.media_bar.lyrics_glow_strength > 100 {
            return Err("Invalid lyrics glow strength");
        }
        if self.components.media_bar.lyrics_inactive_blur_tenths_px > 40 {
            return Err("Invalid lyrics inactive blur");
        }
        if let Some(hex) = &mut self.components.media_bar.lyrics_custom_highlight_hex {
            normalize_text(hex)?;
            validate_hex_color(hex)?;
        }
        if let Some(hex) = &mut self.components.media_bar.lyrics_custom_base_hex {
            normalize_text(hex)?;
            validate_hex_color(hex)?;
        }
        if !(9..=48).contains(&self.components.media_bar.spectrum_bands) {
            return Err("Invalid spectrum band count");
        }
        if !(5..=30).contains(&self.components.media_bar.spectrum_fps) {
            return Err("Invalid spectrum fps");
        }
        if !(10..=400).contains(&self.components.media_bar.spectrum_sensitivity) {
            return Err("Invalid spectrum sensitivity");
        }
        if !(100..=1000).contains(&self.components.media_bar.full_panel_hover_delay_ms) {
            return Err("Invalid full panel hover delay");
        }
        let min = self.components.media_bar.auto_width_min_dip;
        let max = self.components.media_bar.auto_width_max_dip;
        if !(120..=1600).contains(&min) || !(120..=1600).contains(&max) || min > max {
            return Err("Invalid auto width bounds");
        }
        if !(2..=30).contains(&self.metrics.cycle_interval_secs) {
            return Err("Invalid metrics cycle interval");
        }
        self.metrics.accent_override.normalize()?;
        self.components.media_bar.accent_override.normalize()?;
        let mut seen_metrics = HashSet::new();
        self.metrics
            .enabled_metrics
            .retain(|kind| seen_metrics.insert(*kind));
        let mut seen_quick_buttons = HashSet::new();
        self.components
            .media_bar
            .quick_control_buttons
            .retain(|btn| seen_quick_buttons.insert(*btn));
        normalize_no_media_main_units(&mut self.components.media_bar.no_media_main_units);

        normalize_list(&mut self.lyrics.folders, false)?;
        normalize_list(&mut self.lyrics.sources.priority_source_ids, false)?;
        if let Some(ids) = &mut self.lyrics.sources.enabled_source_ids {
            normalize_list(ids, false)?;
        }
        if let Some(ids) = &mut self.media_and_notifications.policy.allowed_sources {
            normalize_list(ids, true)?;
        }
        if let SelectionMode::PreferredApplication { source_id: id } =
            &mut self.media_and_notifications.policy.selection
        {
            normalize_text(id)?;
            *id = source_id(id);
        }
        if let Some(id) = &mut self.media_and_notifications.notifications.fixed_display {
            normalize_text(id)?;
        }
        let mut directions = BTreeSet::new();
        let mut chords = HashSet::new();
        if self.interaction.device_hotkeys.iter().any(|binding| {
            !(1..=0xfe).contains(&binding.key)
                || binding.modifiers == 0
                || binding.modifiers > 0x0f
                || !directions.insert(binding.direction)
                || !chords.insert((binding.key, binding.modifiers))
        }) {
            return Err("Invalid or duplicate audio device hotkey");
        }

        for preference in &mut self.audio_devices.preferences {
            normalize_text(&mut preference.endpoint_id)?;
            normalize_optional_text(&mut preference.last_known_name)?;
            normalize_optional_text(&mut preference.alias)?;
        }
        for exclusion in &mut self.audio_devices.output_blacklist {
            normalize_text(&mut exclusion.endpoint_id)?;
            normalize_optional_text(&mut exclusion.display_name)?;
        }
        for exclusion in &mut self.audio_devices.input_blacklist {
            normalize_text(&mut exclusion.endpoint_id)?;
            normalize_optional_text(&mut exclusion.display_name)?;
        }
        for id in self
            .plugins
            .installed
            .iter()
            .chain(self.plugins.enabled.iter())
            .chain(self.plugins.disabled_builtins.iter())
        {
            validate_non_empty_text(id)?;
        }
        if !(1..=120).contains(&self.timer.focus_minutes) {
            return Err("Invalid timer focus minutes");
        }
        if !(1..=60).contains(&self.timer.short_break_minutes) {
            return Err("Invalid timer short break minutes");
        }
        if !(1..=90).contains(&self.timer.long_break_minutes) {
            return Err("Invalid timer long break minutes");
        }
        if !(1..=12).contains(&self.timer.long_break_every) {
            return Err("Invalid timer long break interval");
        }
        normalize_optional_text(&mut self.timer.task_label)?;
        if self.timer.task_label.chars().count() > 64 {
            return Err("Invalid timer task label");
        }
        self.timer.accent_override.normalize()?;
        Ok(())
    }

    pub fn reset(&mut self, scope: Scope, defaults: Self) {
        match scope {
            Scope::All => *self = defaults,
            Scope::Display => self.display = defaults.display,
            Scope::Components => self.components = defaults.components,
            Scope::Appearance => self.appearance = defaults.appearance,
            Scope::Lyrics => self.lyrics = defaults.lyrics,
            Scope::Interaction => self.interaction = defaults.interaction,
            Scope::MediaAndNotifications => {
                self.media_and_notifications = defaults.media_and_notifications;
                self.audio_devices = defaults.audio_devices;
            }
            Scope::Application => {
                self.application = defaults.application;
                self.plugins = defaults.plugins;
            }
            Scope::Timer => {
                self.timer = defaults.timer;
            }
            Scope::Metrics => {
                self.metrics = defaults.metrics;
            }
        }
    }
}

fn normalize_text(text: &mut String) -> Result<(), &'static str> {
    let value = text.trim();
    validate_non_empty_text(value)?;
    if value.len() != text.len() {
        *text = value.to_owned();
    }
    Ok(())
}

fn validate_non_empty_text(value: &str) -> Result<(), &'static str> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 32_768 || value.chars().any(char::is_control) {
        return Err("Invalid empty, oversized or control-containing setting");
    }
    Ok(())
}

fn normalize_optional_text(text: &mut String) -> Result<(), &'static str> {
    let value = text.trim();
    if value.len() > 32_768 || value.chars().any(char::is_control) {
        return Err("Invalid oversized or control-containing setting");
    }
    if value.len() != text.len() {
        *text = value.to_owned();
    }
    Ok(())
}

fn validate_hex_color(hex: &str) -> Result<(), &'static str> {
    let Some(digits) = hex.strip_prefix('#') else {
        return Err("Invalid custom accent hex color");
    };
    if (digits.len() != 6 && digits.len() != 8)
        || !digits.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("Invalid custom accent hex color");
    }
    Ok(())
}

fn normalize_list(values: &mut Vec<String>, canonical_sources: bool) -> Result<(), &'static str> {
    for value in values.iter_mut() {
        normalize_text(value)?;
        if canonical_sources {
            *value = source_id(value);
        }
    }
    let mut seen = HashSet::new();
    values.retain(|value| seen.insert(value.clone()));
    Ok(())
}

#[cfg(test)]
mod tests;
