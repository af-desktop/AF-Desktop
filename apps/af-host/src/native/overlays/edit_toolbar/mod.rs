//! 任务栏编辑态跟随微工具条（插件专属 `EditTarget` 编辑壳层）。
//!
//! - 通过强类型 `EditTarget::{MediaBar, Timer, Metrics}` 隔离各插件专属编辑条，严禁杂糅；
//! - `shell.rs` 承载通用浮窗锚定、开合微动效、滑块拖动捕获、碎步滚轮、脉冲高亮与拖拽数值 HUD；
//! - `media_bar.rs` + `media_bar_tabs.rs` 承载纯净媒体栏 6 标签（每页 ≤ 2 行，≤ 640 DIP）；
//! - `metrics.rs` / `timer.rs` 各自渲染 2 行专属内联编辑条（≤ 640 DIP）；
//! - 不抢焦点（`activatable: false, click_through: false`），不纳入 `WH_MOUSE_LL` 外点关闭矩形。

mod apply;
mod media_bar;
mod media_bar_tabs;
mod media_bar_tabs_ext;
mod metrics;
mod shell;
mod timer;

use af_components::Layout as ComponentLayout;
use af_contract::notifications::Anchor as NotifyAnchor;
use af_contract::settings::{
    AccentSource, AppearanceSettings, BlurredCoverStyle, CoverHoverMode, CoverProgressMode,
    FrostTint, HoverControlsMode, LyricFillStyle, LyricHighlightGranularity, LyricMotionStyle,
    LyricWordEffect, MediaBarVisualSettings, MetricKind, MetricsLayoutMode, MetricsSettings,
    MetricsVisualStyle, NotificationSettings, QuickControlButton, SpectrumColorMode,
    SpectrumSourceMode, SpectrumStyle, SurfaceMode, TaskbarPlacementMode, TextAlignMode,
    TextLayoutMode, TimerSettings,
};
use af_render::{FontSystem, Rect as DipRect};
use af_skin::Skin;
use af_widgets::ui::{CyclePart, LayoutScene};

pub(in crate::native) use apply::{EditToolbarDebouncer, apply_quick_action};
pub(in crate::native) use media_bar::{
    EditModulesScope, EditToolbarGroup, EditUnitToggle, apply_no_media_unit_toggle,
    apply_unit_toggle,
};
use media_bar_tabs::{EditIconPack, EditThemePreset, ToolbarPulses};
pub(in crate::native) use shell::{EditToolbarOverlay, draw_edit_toolbar_into};

#[cfg(test)]
const MAX_TOOLBAR_WIDTH_DIP: f32 = 640.0;

/// 强类型任务栏内联编辑目标：各独立插件拥有专属编辑态，互不杂糅。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(in crate::native) enum EditTarget {
    #[default]
    MediaBar,
    Timer,
    Metrics,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum EditToolbarHit {
    Group(EditToolbarGroup),
    ModulesScope(EditModulesScope),
    // 布局
    Placement(TaskbarPlacementMode),
    AutoWidth,
    AutoWidthMin,
    AutoWidthMax,
    TextLayout(TextLayoutMode),
    TextAlign(TextAlignMode),
    MarqueeEnabled,
    CoverProgress(CoverProgressMode),
    CoverCompact,
    // 模块
    Toggle(EditUnitToggle),
    NoMediaToggle(EditUnitToggle),
    // 外观
    ThemePreset(EditThemePreset),
    SurfaceMode(SurfaceMode),
    FrostTint(FrostTint),
    FrostStrength,
    BlurredCoverBackdrop,
    BlurredCoverStyle(BlurredCoverStyle),
    TaskbarBorder,
    BottomProgressBar,
    AccentSource(AccentSource),
    AccentSwatch(u8),
    IconPack(EditIconPack),
    ButtonIconSize,
    FontFamilyCycle(CyclePart),
    FontWeightCycle(CyclePart),
    TextScale,
    // 歌词
    LyricsLines(u8),
    LyricsWordByWord,
    LyricsPresetCycle(CyclePart),
    LyricsTranslation,
    LyricsRomanization,
    LyricsSimplified,
    LyricsAutoColor,
    LyricsHighlightSwatch(u8),
    LyricsGranularity(LyricHighlightGranularity),
    LyricsFill(LyricFillStyle),
    LyricsMotion(LyricMotionStyle),
    LyricsSpringLift,
    LyricsWordGlow,
    LyricsGlowStrength,
    LyricsUnsungDefocus,
    LyricsInactiveBlur,
    // 频谱
    SpectrumStyleCycle(CyclePart),
    SpectrumColorMode(SpectrumColorMode),
    SpectrumSourceMode(SpectrumSourceMode),
    SpectrumIgnoreMute,
    SpectrumBands,
    SpectrumFps,
    SpectrumSensitivity,
    // 交互
    HoverMode(HoverControlsMode),
    CoverHover(CoverHoverMode),
    TooltipEnabled,
    TrackToastEnabled,
    TrackToastAnchorCycle(CyclePart),
    QuickControl(QuickControlButton),
    // 性能监控
    MetricKind(MetricKind),
    MetricsMode(MetricsLayoutMode),
    MetricsStyleCycle(CyclePart),
    MetricsCycleInterval,
    // 计时器
    TimerFocusMinutes,
    TimerShortBreakMinutes,
    TimerLongBreakMinutes,
    TimerAutoAdvance,
    TimerNotifyOnComplete,
    TimerShowDesktopCard,
    // 通用动作
    ResetDefault,
    MoreSettings,
    Done,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum EditToolbarAction {
    // 布局
    SetPlacement(TaskbarPlacementMode),
    ToggleAutoWidth,
    SetAutoWidthMinDip(u16),
    SetAutoWidthMaxDip(u16),
    SetTextLayout(TextLayoutMode),
    SetTextAlign(TextAlignMode),
    ToggleMarqueeEnabled,
    SetCoverProgress(CoverProgressMode),
    ToggleCoverCompact,
    // 模块
    ToggleUnit(EditUnitToggle),
    ToggleNoMediaUnit(EditUnitToggle),
    // 外观
    SetTheme(&'static str),
    SetSurfaceMode(SurfaceMode),
    SetFrostTint(FrostTint),
    SetFrostStrength(u8),
    ToggleBlurredCoverBackdrop,
    SetBlurredCoverStyle(BlurredCoverStyle),
    ToggleTaskbarBorder,
    ToggleBottomProgressBar,
    SetAccentSource(AccentSource),
    SetCustomAccentHex(&'static str),
    SetIconPack(&'static str),
    SetButtonIconSizeDip(u8),
    SetFontFamily(Option<&'static str>),
    SetFontWeight(u16),
    SetTextScalePercent(u8),
    // 歌词
    SetLyricsLines(u8),
    ToggleLyricsWordByWord,
    ApplyLyricsPreset(LyricWordEffect),
    ToggleLyricsTranslation,
    ToggleLyricsRomanization,
    ToggleLyricsSimplified,
    ToggleLyricsAutoColor,
    SetLyricsCustomHighlightHex(&'static str),
    SetLyricsGranularity(LyricHighlightGranularity),
    SetLyricsFill(LyricFillStyle),
    SetLyricsMotion(LyricMotionStyle),
    SetLyricsSpringLiftTenthsPx(u8),
    ToggleLyricsWordGlow,
    SetLyricsGlowStrength(u8),
    ToggleLyricsUnsungDefocus,
    SetLyricsInactiveBlurTenthsPx(u8),
    // 频谱
    SetSpectrumStyle(SpectrumStyle),
    SetSpectrumColorMode(SpectrumColorMode),
    SetSpectrumSourceMode(SpectrumSourceMode),
    ToggleSpectrumIgnoreEndpointMute,
    SetSpectrumBands(u8),
    SetSpectrumFps(u8),
    SetSpectrumSensitivity(u16),
    // 交互
    SetHoverControlsMode(HoverControlsMode),
    SetCoverHoverMode(CoverHoverMode),
    ToggleTooltipEnabled,
    ToggleTrackToastEnabled,
    SetTrackToastAnchor(NotifyAnchor),
    ToggleQuickControlButton(QuickControlButton),
    // 性能监控
    ToggleMetricKind(MetricKind),
    SetMetricsMode(MetricsLayoutMode),
    SetMetricsStyle(MetricsVisualStyle),
    SetMetricsCycleIntervalSecs(u8),
    // 计时器
    SetTimerFocusMinutes(u16),
    SetTimerShortBreakMinutes(u16),
    SetTimerLongBreakMinutes(u16),
    ToggleTimerAutoAdvance,
    ToggleTimerNotifyOnComplete,
    ToggleTimerShowDesktopCard,
    // 通用动作与防抖刷盘
    FlushPending,
    ResetDefault,
    OpenMoreSettings,
    Done,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) struct EditToolbarState {
    pub target: EditTarget,
    pub active_group: Option<EditToolbarGroup>,
    pub modules_scope: EditModulesScope,
    pub visible: [bool; EditUnitToggle::COUNT],
    pub can_disable: [bool; EditUnitToggle::COUNT],
    pub no_media_visible: [bool; EditUnitToggle::COUNT],
    pub no_media_can_disable: [bool; EditUnitToggle::COUNT],
    // 布局
    pub placement: TaskbarPlacementMode,
    pub auto_width: bool,
    pub auto_width_min_dip: u16,
    pub auto_width_max_dip: u16,
    pub text_layout: TextLayoutMode,
    pub text_align: TextAlignMode,
    pub marquee_enabled: bool,
    pub cover_progress: CoverProgressMode,
    pub cover_compact: bool,
    // 外观
    pub theme: String,
    pub surface_mode: SurfaceMode,
    pub frost_tint: FrostTint,
    pub frost_strength: u8,
    pub blurred_cover_backdrop: bool,
    pub blurred_cover_style: BlurredCoverStyle,
    pub taskbar_border: bool,
    pub bottom_progress_bar: bool,
    pub accent_source: AccentSource,
    pub custom_accent_hex: Option<String>,
    pub icon_pack: String,
    pub button_icon_size_dip: u8,
    pub font_family: Option<String>,
    pub font_weight: u16,
    pub text_scale_percent: u8,
    // 歌词
    pub lyrics_lines: u8,
    pub lyrics_word_by_word: bool,
    pub lyrics_word_effect: LyricWordEffect,
    pub lyrics_effect_customized: bool,
    pub lyrics_highlight_granularity: LyricHighlightGranularity,
    pub lyrics_fill_style: LyricFillStyle,
    pub lyrics_motion_style: LyricMotionStyle,
    pub lyrics_spring_lift_tenths_px: u8,
    pub lyrics_word_glow: bool,
    pub lyrics_glow_strength: u8,
    pub lyrics_unsung_defocus: bool,
    pub lyrics_inactive_blur_tenths_px: u8,
    pub lyrics_translation: bool,
    pub lyrics_romanization: bool,
    pub lyrics_simplified: bool,
    pub lyrics_auto_color: bool,
    pub lyrics_custom_highlight_hex: Option<String>,
    // 频谱
    pub spectrum_style: SpectrumStyle,
    pub spectrum_color_mode: SpectrumColorMode,
    pub spectrum_source: SpectrumSourceMode,
    pub spectrum_ignore_endpoint_mute: bool,
    pub spectrum_bands: u8,
    pub spectrum_fps: u8,
    pub spectrum_sensitivity: u16,
    // 交互
    pub hover_mode: HoverControlsMode,
    pub cover_hover: CoverHoverMode,
    pub tooltip_enabled: bool,
    pub track_toast_enabled: bool,
    pub track_toast_anchor: NotifyAnchor,
    pub quick_control_buttons: Vec<QuickControlButton>,
    // 性能监控
    pub metrics_mode: MetricsLayoutMode,
    pub metrics_style: MetricsVisualStyle,
    pub metrics_cycle_interval_secs: u8,
    pub metrics_enabled: Vec<MetricKind>,
    // 计时器
    pub timer_focus_minutes: u16,
    pub timer_short_break_minutes: u16,
    pub timer_long_break_minutes: u16,
    pub timer_auto_advance: bool,
    pub timer_notify_on_complete: bool,
    pub timer_show_desktop_card: bool,
    /// 拖拽/调宽期间非空时收起为轻量数值 HUD 胶囊（如 `"380 DIP"`）。
    pub drag_hud: Option<String>,
}

impl EditToolbarState {
    pub(in crate::native) fn from_layout(layout: &ComponentLayout) -> Self {
        Self::from_layout_and_prefs(
            layout,
            TaskbarPlacementMode::Auto,
            false,
            SurfaceMode::Transparent,
            HoverControlsMode::External,
            None,
        )
    }

    pub(in crate::native) fn from_layout_and_prefs(
        layout: &ComponentLayout,
        placement: TaskbarPlacementMode,
        auto_width: bool,
        surface_mode: SurfaceMode,
        hover_mode: HoverControlsMode,
        drag_hud: Option<String>,
    ) -> Self {
        let media_bar = MediaBarVisualSettings {
            taskbar_placement: placement,
            auto_width,
            hover_controls_mode: hover_mode,
            ..MediaBarVisualSettings::default()
        };
        let appearance = AppearanceSettings {
            surface_mode,
            ..AppearanceSettings::default()
        };
        Self::from_full_state(
            layout,
            &appearance,
            &media_bar,
            &NotificationSettings::default(),
            &MetricsSettings::default(),
            &TimerSettings::default(),
            drag_hud,
        )
    }

    pub(in crate::native) fn from_full_state(
        layout: &ComponentLayout,
        appearance: &AppearanceSettings,
        media_bar: &MediaBarVisualSettings,
        notifications: &NotificationSettings,
        metrics: &MetricsSettings,
        timer: &TimerSettings,
        drag_hud: Option<String>,
    ) -> Self {
        let (visible, can_disable, no_media_visible, no_media_can_disable) =
            media_bar::visibility_from_layout(layout);
        Self {
            target: EditTarget::MediaBar,
            active_group: None,
            modules_scope: EditModulesScope::HasMedia,
            visible,
            can_disable,
            no_media_visible,
            no_media_can_disable,
            placement: TaskbarPlacementMode::Auto,
            auto_width: false,
            auto_width_min_dip: 220,
            auto_width_max_dip: 680,
            text_layout: TextLayoutMode::TwoLineAdaptive,
            text_align: TextAlignMode::Left,
            marquee_enabled: true,
            cover_progress: CoverProgressMode::None,
            cover_compact: false,
            theme: String::new(),
            surface_mode: SurfaceMode::Transparent,
            frost_tint: FrostTint::Neutral,
            frost_strength: 50,
            blurred_cover_backdrop: false,
            blurred_cover_style: BlurredCoverStyle::AmbientMesh,
            taskbar_border: false,
            bottom_progress_bar: false,
            accent_source: AccentSource::System,
            custom_accent_hex: None,
            icon_pack: String::new(),
            button_icon_size_dip: 20,
            font_family: None,
            font_weight: 500,
            text_scale_percent: 100,
            lyrics_lines: 2,
            lyrics_word_by_word: true,
            lyrics_word_effect: LyricWordEffect::Sweep,
            lyrics_effect_customized: false,
            lyrics_highlight_granularity: LyricHighlightGranularity::Char,
            lyrics_fill_style: LyricFillStyle::SharpSweep,
            lyrics_motion_style: LyricMotionStyle::None,
            lyrics_spring_lift_tenths_px: 50,
            lyrics_word_glow: false,
            lyrics_glow_strength: 75,
            lyrics_unsung_defocus: false,
            lyrics_inactive_blur_tenths_px: 19,
            lyrics_translation: true,
            lyrics_romanization: false,
            lyrics_simplified: false,
            lyrics_auto_color: true,
            lyrics_custom_highlight_hex: None,
            spectrum_style: SpectrumStyle::Bars,
            spectrum_color_mode: SpectrumColorMode::Accent,
            spectrum_source: SpectrumSourceMode::FollowMedia,
            spectrum_ignore_endpoint_mute: false,
            spectrum_bands: 22,
            spectrum_fps: 24,
            spectrum_sensitivity: 100,
            hover_mode: HoverControlsMode::External,
            cover_hover: CoverHoverMode::Zoom,
            tooltip_enabled: true,
            track_toast_enabled: false,
            track_toast_anchor: NotifyAnchor::TopCenter,
            quick_control_buttons: Vec::new(),
            metrics_mode: MetricsLayoutMode::Cycle,
            metrics_style: MetricsVisualStyle::Compact,
            metrics_cycle_interval_secs: 8,
            metrics_enabled: Vec::new(),
            timer_focus_minutes: 25,
            timer_short_break_minutes: 5,
            timer_long_break_minutes: 15,
            timer_auto_advance: false,
            timer_notify_on_complete: true,
            timer_show_desktop_card: true,
            drag_hud,
        }
        .with_appearance(appearance)
        .with_media_bar(media_bar)
        .with_notifications(notifications)
        .with_metrics(metrics)
        .with_timer(timer)
    }

    #[cfg(test)]
    pub(in crate::native) fn with_no_media_units(mut self, units: &[af_components::Unit]) -> Self {
        (self.no_media_visible, self.no_media_can_disable) = media_bar::no_media_visibility(units);
        self
    }

    pub(in crate::native) fn with_appearance(mut self, a: &AppearanceSettings) -> Self {
        self.theme.clone_from(&a.theme);
        self.surface_mode = a.surface_mode;
        self.frost_tint = a.frost_tint;
        self.frost_strength = a.frost_strength;
        self.blurred_cover_backdrop = a.blurred_cover_backdrop;
        self.blurred_cover_style = a.blurred_cover_style;
        self.taskbar_border = a.taskbar_border;
        self.accent_source = a.accent_source;
        self.custom_accent_hex.clone_from(&a.custom_accent_hex);
        self.icon_pack.clone_from(&a.icon_pack);
        self.button_icon_size_dip = a.button_icon_size_dip;
        self.font_family.clone_from(&a.font_family);
        self.font_weight = a.font_weight;
        self.text_scale_percent = a.text_scale_percent;
        self
    }

    pub(in crate::native) fn with_media_bar(mut self, m: &MediaBarVisualSettings) -> Self {
        (self.no_media_visible, self.no_media_can_disable) =
            media_bar::no_media_visibility(&m.no_media_main_units);
        self.placement = m.taskbar_placement;
        self.auto_width = m.auto_width;
        self.auto_width_min_dip = m.auto_width_min_dip;
        self.auto_width_max_dip = m.auto_width_max_dip;
        self.text_layout = m.text_layout;
        self.text_align = m.text_align;
        self.marquee_enabled = m.marquee_enabled;
        self.cover_progress = m.cover_progress;
        self.cover_compact = m.cover_compact;
        self.bottom_progress_bar = m.bottom_progress_bar;
        self.lyrics_lines = m.lyrics_lines;
        self.lyrics_word_by_word = m.lyrics_word_by_word;
        self.lyrics_word_effect = m.lyrics_word_effect;
        self.lyrics_effect_customized = m.lyrics_effect_customized;
        self.lyrics_highlight_granularity = m.lyrics_highlight_granularity;
        self.lyrics_fill_style = m.lyrics_fill_style;
        self.lyrics_motion_style = m.lyrics_motion_style;
        self.lyrics_spring_lift_tenths_px = m.lyrics_spring_lift_tenths_px;
        self.lyrics_word_glow = m.lyrics_word_glow;
        self.lyrics_glow_strength = m.lyrics_glow_strength;
        self.lyrics_unsung_defocus = m.lyrics_unsung_defocus;
        self.lyrics_inactive_blur_tenths_px = m.lyrics_inactive_blur_tenths_px;
        self.lyrics_translation = m.lyrics_translation;
        self.lyrics_romanization = m.lyrics_romanization;
        self.lyrics_simplified = m.lyrics_simplified;
        self.lyrics_auto_color = m.lyrics_auto_color;
        self.lyrics_custom_highlight_hex
            .clone_from(&m.lyrics_custom_highlight_hex);
        self.spectrum_style = m.spectrum_style;
        self.spectrum_color_mode = m.spectrum_color_mode;
        self.spectrum_source = m.spectrum_source;
        self.spectrum_ignore_endpoint_mute = m.spectrum_ignore_endpoint_mute;
        self.spectrum_bands = m.spectrum_bands;
        self.spectrum_fps = m.spectrum_fps;
        self.spectrum_sensitivity = m.spectrum_sensitivity;
        self.hover_mode = m.hover_controls_mode;
        self.cover_hover = normalize_cover_hover(m.cover_hover);
        self.tooltip_enabled = m.tooltip_enabled;
        self.quick_control_buttons
            .clone_from(&m.quick_control_buttons);
        self
    }

    pub(in crate::native) fn with_notifications(mut self, n: &NotificationSettings) -> Self {
        self.track_toast_enabled = n.enabled;
        self.track_toast_anchor = n.anchor;
        self
    }

    pub(in crate::native) fn with_metrics(mut self, m: &MetricsSettings) -> Self {
        self.metrics_mode = m.mode;
        self.metrics_style = m.style;
        self.metrics_cycle_interval_secs = m.cycle_interval_secs;
        self.metrics_enabled.clone_from(&m.enabled_metrics);
        self
    }

    pub(in crate::native) const fn with_timer(mut self, t: &TimerSettings) -> Self {
        self.timer_focus_minutes = t.focus_minutes;
        self.timer_short_break_minutes = t.short_break_minutes;
        self.timer_long_break_minutes = t.long_break_minutes;
        self.timer_auto_advance = t.auto_advance;
        self.timer_notify_on_complete = t.notify_on_complete;
        self.timer_show_desktop_card = t.show_desktop_card;
        self
    }

    pub(in crate::native) const fn with_active_group(
        mut self,
        group: Option<EditToolbarGroup>,
    ) -> Self {
        self.active_group = group;
        self
    }

    pub(in crate::native) const fn with_target(mut self, target: EditTarget) -> Self {
        self.target = target;
        self
    }

    pub(in crate::native) const fn is_visible(&self, toggle: EditUnitToggle) -> bool {
        self.visible[toggle.index()]
    }

    pub(in crate::native) const fn can_toggle(&self, toggle: EditUnitToggle) -> bool {
        !self.visible[toggle.index()] || self.can_disable[toggle.index()]
    }

    pub(in crate::native) const fn is_no_media_visible(&self, toggle: EditUnitToggle) -> bool {
        self.no_media_visible[toggle.index()]
    }

    pub(in crate::native) const fn can_toggle_no_media(&self, toggle: EditUnitToggle) -> bool {
        !self.no_media_visible[toggle.index()] || self.no_media_can_disable[toggle.index()]
    }

    /// 返回当前生效的歌词 4 轴参数（未自定义时从预设派生，尊重整行模式）。
    pub(super) const fn resolved_lyric_axes(
        &self,
    ) -> (
        LyricHighlightGranularity,
        LyricFillStyle,
        LyricMotionStyle,
        bool,
        bool,
    ) {
        let (mut g, f, m, glow, defocus) = if self.lyrics_effect_customized {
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
            g = LyricHighlightGranularity::Line;
        }
        (g, f, m, glow, defocus)
    }

    pub(super) fn matching_lyric_preset(&self) -> Option<LyricWordEffect> {
        let (g, f, m, glow, defocus) = self.resolved_lyric_axes();
        LyricWordEffect::ALL.into_iter().find(|&p| {
            let (pg, pf, pm, pglow, pdefocus) = p.preset_axes();
            g == pg && f == pf && m == pm && glow == pglow && defocus == pdefocus
        })
    }
}

const fn normalize_cover_hover(mode: CoverHoverMode) -> CoverHoverMode {
    match mode {
        CoverHoverMode::Off => CoverHoverMode::Zoom,
        other => other,
    }
}

pub(in crate::native) fn build_edit_toolbar_scene(
    origin: [f32; 2],
    state: &EditToolbarState,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    build_edit_toolbar_scene_with_pulses(origin, state, hovered, pressed, None, skin, fonts)
}

fn build_edit_toolbar_scene_with_pulses(
    origin: [f32; 2],
    state: &EditToolbarState,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    pulses: Option<ToolbarPulses<'_>>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    if let Some(hud) = state.drag_hud.as_deref().filter(|s| !s.is_empty()) {
        return shell::build_drag_hud_scene(origin, hud, skin, fonts);
    }
    match state.target {
        EditTarget::MediaBar => {
            media_bar::build_scene(origin, state, hovered, pressed, pulses, skin, fonts)
        }
        EditTarget::Timer => {
            timer::build_scene(origin, state, hovered, pressed, pulses, skin, fonts)
        }
        EditTarget::Metrics => {
            metrics::build_scene(origin, state, hovered, pressed, pulses, skin, fonts)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use af_components::{PresetId, Unit};
    use af_motion::MotionPolicy;
    use af_skin::BuiltinSkinId;
    use af_widgets::ui::TOOLBAR_CONTROL_HEIGHT_DIP;

    use super::*;
    use crate::native::overlays::surface::{OverlayInputEvent, PopupMotion};

    fn assert_no_hit_overlap(entries: &[(EditToolbarHit, DipRect)]) {
        for (i, (id_a, a)) in entries.iter().enumerate() {
            for (id_b, b) in &entries[i + 1..] {
                let ox = a.x < b.x + b.w && a.x + a.w > b.x;
                let oy = a.y < b.y + b.h && a.y + a.h > b.y;
                assert!(!(ox && oy), "overlap: {id_a:?} vs {id_b:?}");
            }
        }
    }

    fn center_of(r: DipRect) -> [f32; 2] {
        [r.x + r.w * 0.5, r.y + r.h * 0.5]
    }

    #[test]
    fn toggle_updates_layout_and_protects_last_visible_unit() {
        let mut layout = PresetId::MediaBar.materialize();
        let initial = EditToolbarState::from_layout(&layout);
        assert!(initial.is_visible(EditUnitToggle::Cover));
        assert!(initial.is_visible(EditUnitToggle::TrackText));
        assert!(!initial.is_visible(EditUnitToggle::Playback));
        assert!(!initial.is_visible(EditUnitToggle::AppVolume));
        assert!(!initial.is_visible(EditUnitToggle::Queue));
        assert_eq!(EditUnitToggle::COUNT, 10);
        assert_eq!(EditUnitToggle::NO_MEDIA_ALL.len(), 4);
        assert!(
            EditUnitToggle::ALL
                .iter()
                .all(|t| !t.units().contains(&Unit::Metrics) && !t.units().contains(&Unit::Timer))
        );

        for quick in [
            EditUnitToggle::Playback,
            EditUnitToggle::AppVolume,
            EditUnitToggle::InputDevice,
            EditUnitToggle::OutputDevice,
            EditUnitToggle::Queue,
        ] {
            assert!(apply_unit_toggle(&mut layout, quick));
            assert!(EditToolbarState::from_layout(&layout).is_visible(quick));
            assert!(apply_unit_toggle(&mut layout, quick));
            assert!(!EditToolbarState::from_layout(&layout).is_visible(quick));
        }
        assert!(apply_unit_toggle(&mut layout, EditUnitToggle::Cover));
        assert!(!EditToolbarState::from_layout(&layout).is_visible(EditUnitToggle::Cover));
        assert!(apply_unit_toggle(&mut layout, EditUnitToggle::Cover));
        for toggle in [
            EditUnitToggle::TrackText,
            EditUnitToggle::Lyrics,
            EditUnitToggle::Spectrum,
            EditUnitToggle::QuickLaunch,
        ] {
            if EditToolbarState::from_layout(&layout).is_visible(toggle) {
                assert!(apply_unit_toggle(&mut layout, toggle));
            }
        }
        let single = EditToolbarState::from_layout(&layout);
        assert!(!single.can_toggle(EditUnitToggle::Cover));
        assert!(!apply_unit_toggle(&mut layout, EditUnitToggle::Cover));
        assert_eq!(layout.validate(None), Ok(()));
    }

    #[test]
    fn all_media_bar_tabs_fit_within_640_dip_without_overlap_even_in_widest_branch() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();
        let layout = PresetId::MediaBar.materialize();
        let base = EditToolbarState::from_layout(&layout);
        let (collapsed_rect, collapsed_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &base, None, None, &skin, &mut fonts);
        assert!(collapsed_rect.h < TOOLBAR_CONTROL_HEIGHT_DIP * 2.0);
        assert!(collapsed_rect.w <= MAX_TOOLBAR_WIDTH_DIP);
        assert_eq!(collapsed_scene.hit_map().entries().len(), 6 + 2);
        assert_no_hit_overlap(collapsed_scene.hit_map().entries());

        let mut widest = base;
        widest.auto_width = true;
        widest.surface_mode = SurfaceMode::Frosted;
        widest.blurred_cover_backdrop = true;
        widest.accent_source = AccentSource::Custom;
        widest.custom_accent_hex = Some(af_skin::ACCENT_SWATCH_HEXES[2].to_owned());
        widest.font_family = Some("Segoe UI Variable".to_owned());
        widest.lyrics_auto_color = false;
        widest.lyrics_custom_highlight_hex =
            Some(af_skin::LYRIC_HIGHLIGHT_SWATCH_HEXES[1].to_owned());
        widest.lyrics_effect_customized = true;
        widest.lyrics_motion_style = LyricMotionStyle::SpringLift;
        widest.lyrics_word_glow = true;
        widest.lyrics_unsung_defocus = true;
        widest.spectrum_style = SpectrumStyle::SiriWave;
        widest.track_toast_enabled = true;

        for group in EditToolbarGroup::ALL {
            let state = widest.clone().with_active_group(Some(group));
            let (rect, scene) =
                build_edit_toolbar_scene([0.0, 0.0], &state, None, None, &skin, &mut fonts);
            assert!(
                rect.w <= MAX_TOOLBAR_WIDTH_DIP,
                "group {group:?} width {} > {MAX_TOOLBAR_WIDTH_DIP}",
                rect.w
            );
            assert!(rect.h > collapsed_rect.h && rect.h <= 116.0);
            assert_no_hit_overlap(scene.hit_map().entries());
        }
    }

    #[test]
    fn metrics_and_timer_targets_fit_within_640_dip_and_guard_last_metric() {
        let layout = PresetId::MediaBar.materialize();
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();

        let timer_state = EditToolbarState::from_layout(&layout)
            .with_timer(&TimerSettings::default())
            .with_active_group(Some(EditToolbarGroup::Modules))
            .with_target(EditTarget::Timer);
        let (timer_rect, timer_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &timer_state, None, None, &skin, &mut fonts);
        assert!(timer_rect.w <= MAX_TOOLBAR_WIDTH_DIP);
        assert!(timer_rect.h > TOOLBAR_CONTROL_HEIGHT_DIP * 2.0);
        assert_eq!(timer_scene.hit_map().entries().len(), 3 + 3 + 2);
        assert_no_hit_overlap(timer_scene.hit_map().entries());

        let mut timer_hud = timer_state;
        timer_hud.drag_hud = Some("96 DIP".to_owned());
        let (_, timer_hud_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &timer_hud, None, None, &skin, &mut fonts);
        assert!(timer_hud_scene.hit_map().entries().is_empty());

        let metrics_cfg = MetricsSettings {
            enabled: true,
            show_in_taskbar: true,
            mode: MetricsLayoutMode::Cycle,
            style: MetricsVisualStyle::Compact,
            cycle_interval_secs: 8,
            enabled_metrics: vec![MetricKind::Cpu, MetricKind::Memory],
        };
        let metrics_state = EditToolbarState::from_layout(&layout)
            .with_metrics(&metrics_cfg)
            .with_target(EditTarget::Metrics);
        let (metrics_rect, metrics_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &metrics_state, None, None, &skin, &mut fonts);
        assert!(metrics_rect.w <= MAX_TOOLBAR_WIDTH_DIP);
        assert_eq!(metrics_scene.hit_map().entries().len(), 5 + 2 + 3 + 1 + 3);
        assert_no_hit_overlap(metrics_scene.hit_map().entries());

        let single_cfg = MetricsSettings {
            enabled_metrics: vec![MetricKind::Cpu],
            ..metrics_cfg
        };
        let single_state = EditToolbarState::from_layout(&layout)
            .with_metrics(&single_cfg)
            .with_target(EditTarget::Metrics);
        let (_, single_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &single_state, None, None, &skin, &mut fonts);
        assert_eq!(single_scene.hit_map().entries().len(), 4 + 2 + 3 + 1 + 3);
        assert!(
            !single_scene
                .hit_map()
                .entries()
                .iter()
                .any(|(hit, _)| *hit == EditToolbarHit::MetricKind(MetricKind::Cpu))
        );
        assert_no_hit_overlap(single_scene.hit_map().entries());
    }

    #[test]
    fn slider_drag_wheel_pulse_and_cycle_selector_wrap_cleanly() {
        let layout = PresetId::MediaBar.materialize();
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();

        let spec_state = EditToolbarState::from_layout(&layout)
            .with_active_group(Some(EditToolbarGroup::Spectrum));
        let (_, spec_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &spec_state, None, None, &skin, &mut fonts);
        let bands_rect = spec_scene
            .hit_map()
            .rect_of(&EditToolbarHit::SpectrumBands)
            .expect("SpectrumBands hit rect");
        let prev_rect = spec_scene
            .hit_map()
            .rect_of(&EditToolbarHit::SpectrumStyleCycle(CyclePart::Prev))
            .expect("SpectrumStyleCycle Prev rect");

        let mut overlay = EditToolbarOverlay::new();
        overlay.seed_interaction_for_test(spec_state, spec_scene.into_hit_map());
        let t0 = Instant::now();
        let mut actions = Vec::new();

        overlay.handle_input_event(
            OverlayInputEvent::MouseDown([bands_rect.x + 1.0, bands_rect.y + bands_rect.h * 0.5]),
            t0,
            &mut actions,
        );
        assert_eq!(actions, vec![EditToolbarAction::SetSpectrumBands(9)]);
        assert!(overlay.pulse_active_at_for_test(t0));

        actions.clear();
        overlay.handle_input_event(
            OverlayInputEvent::PointerMove([
                bands_rect.x + bands_rect.w - 1.0,
                bands_rect.y + bands_rect.h * 0.5,
            ]),
            t0 + Duration::from_millis(20),
            &mut actions,
        );
        assert_eq!(actions, vec![EditToolbarAction::SetSpectrumBands(32)]);

        actions.clear();
        overlay.handle_input_event(
            OverlayInputEvent::MouseUp([
                bands_rect.x + bands_rect.w - 1.0,
                bands_rect.y + bands_rect.h * 0.5,
            ]),
            t0 + Duration::from_millis(40),
            &mut actions,
        );
        assert_eq!(actions, vec![EditToolbarAction::FlushPending]);

        // 精密碎步滚轮（-60 + -60 = -120）仅对精确命中的控件生效。
        actions.clear();
        overlay.handle_input_event(
            OverlayInputEvent::Wheel {
                point_dip: center_of(bands_rect),
                delta: -60,
            },
            t0 + Duration::from_millis(50),
            &mut actions,
        );
        assert!(actions.is_empty());
        overlay.handle_input_event(
            OverlayInputEvent::Wheel {
                point_dip: center_of(bands_rect),
                delta: -60,
            },
            t0 + Duration::from_millis(60),
            &mut actions,
        );
        assert_eq!(actions, vec![EditToolbarAction::SetSpectrumBands(31)]);

        // 空白区滚轮绝不误触其他控件。
        actions.clear();
        overlay.handle_input_event(
            OverlayInputEvent::Wheel {
                point_dip: [1.0, 1.0],
                delta: 120,
            },
            t0 + Duration::from_millis(70),
            &mut actions,
        );
        assert!(actions.is_empty());

        // 循环选择器双向环绕。
        actions.clear();
        overlay.handle_input_event(
            OverlayInputEvent::MouseDown(center_of(prev_rect)),
            t0 + Duration::from_millis(80),
            &mut actions,
        );
        overlay.handle_input_event(
            OverlayInputEvent::MouseUp(center_of(prev_rect)),
            t0 + Duration::from_millis(90),
            &mut actions,
        );
        assert_eq!(
            actions,
            vec![EditToolbarAction::SetSpectrumStyle(SpectrumStyle::VfdMeter)]
        );
        actions.clear();
        overlay.handle_input_event(
            OverlayInputEvent::Wheel {
                point_dip: center_of(prev_rect),
                delta: 120,
            },
            t0 + Duration::from_millis(100),
            &mut actions,
        );
        assert_eq!(
            actions,
            vec![EditToolbarAction::SetSpectrumStyle(SpectrumStyle::Bars)]
        );
        assert!(!overlay.pulse_active_at_for_test(t0 + Duration::from_millis(500)));
    }

    #[test]
    fn color_swatches_emit_expected_hex_actions_for_accent_and_lyrics() {
        let layout = PresetId::MediaBar.materialize();
        let skin = Skin::builtin(BuiltinSkinId::LightMinimal);
        let mut fonts = af_render::new_font_system();

        let mut app_state = EditToolbarState::from_layout(&layout)
            .with_active_group(Some(EditToolbarGroup::Appearance));
        app_state.accent_source = AccentSource::Custom;
        let (_, app_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &app_state, None, None, &skin, &mut fonts);
        let rect = app_scene
            .hit_map()
            .rect_of(&EditToolbarHit::AccentSwatch(3))
            .expect("AccentSwatch(3)");
        let mut overlay = EditToolbarOverlay::new();
        overlay.seed_interaction_for_test(app_state, app_scene.into_hit_map());
        let t0 = Instant::now();
        let mut actions = Vec::new();
        overlay.handle_input_event(
            OverlayInputEvent::MouseDown(center_of(rect)),
            t0,
            &mut actions,
        );
        overlay.handle_input_event(
            OverlayInputEvent::MouseUp(center_of(rect)),
            t0,
            &mut actions,
        );
        assert_eq!(
            actions,
            vec![EditToolbarAction::SetCustomAccentHex(
                af_skin::ACCENT_SWATCH_HEXES[3]
            )]
        );

        let mut lyric_state = EditToolbarState::from_layout(&layout)
            .with_active_group(Some(EditToolbarGroup::Lyrics));
        lyric_state.lyrics_auto_color = false;
        let (_, lyric_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &lyric_state, None, None, &skin, &mut fonts);
        let lyr_rect = lyric_scene
            .hit_map()
            .rect_of(&EditToolbarHit::LyricsHighlightSwatch(5))
            .expect("LyricsHighlightSwatch(5)");
        overlay.seed_interaction_for_test(lyric_state, lyric_scene.into_hit_map());
        actions.clear();
        overlay.handle_input_event(
            OverlayInputEvent::MouseDown(center_of(lyr_rect)),
            t0,
            &mut actions,
        );
        overlay.handle_input_event(
            OverlayInputEvent::MouseUp(center_of(lyr_rect)),
            t0,
            &mut actions,
        );
        assert_eq!(
            actions,
            vec![EditToolbarAction::SetLyricsCustomHighlightHex(
                af_skin::LYRIC_HIGHLIGHT_SWATCH_HEXES[5]
            )]
        );
    }

    #[test]
    fn drag_hud_and_motion_and_no_media_scope_behave_cleanly() {
        let layout = PresetId::MediaBar.materialize();
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();

        let normal = EditToolbarState::from_layout(&layout);
        let (normal_rect, _) =
            build_edit_toolbar_scene([0.0, 0.0], &normal, None, None, &skin, &mut fonts);
        let hud = EditToolbarState::from_layout_and_prefs(
            &layout,
            TaskbarPlacementMode::Auto,
            false,
            SurfaceMode::Transparent,
            HoverControlsMode::External,
            Some("380 DIP".to_owned()),
        );
        let (hud_rect, hud_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &hud, None, None, &skin, &mut fonts);
        assert!(hud_scene.hit_map().entries().is_empty());
        assert!(hud_rect.w < normal_rect.w && hud_rect.h < normal_rect.h);

        let mut overlay = EditToolbarOverlay::new();
        assert!(!overlay.wants_tick());
        let t0 = Instant::now();
        overlay.set_motion_for_test(PopupMotion::new(MotionPolicy::Standard), t0);
        let (mid, animating) = overlay.step_motion_for_test(t0 + Duration::from_millis(60));
        assert!(animating && mid > 0.0 && mid < 1.0);
        let (end, animating) = overlay.step_motion_for_test(t0 + Duration::from_millis(200));
        assert!(!animating && (end - 1.0).abs() < 1e-4);

        let mut units = vec![Unit::QuickLaunch];
        assert!(!apply_no_media_unit_toggle(
            &mut units,
            EditUnitToggle::QuickLaunch
        ));
        assert!(apply_no_media_unit_toggle(
            &mut units,
            EditUnitToggle::AppVolume
        ));
        assert!(apply_no_media_unit_toggle(
            &mut units,
            EditUnitToggle::QuickLaunch
        ));
        assert_eq!(units, vec![Unit::AppVolume]);

        let mut nm_state = EditToolbarState::from_layout(&layout)
            .with_no_media_units(&units)
            .with_active_group(Some(EditToolbarGroup::Modules));
        nm_state.modules_scope = EditModulesScope::NoMedia;
        let (nm_rect, nm_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &nm_state, None, None, &skin, &mut fonts);
        assert!(nm_rect.w <= MAX_TOOLBAR_WIDTH_DIP);
        assert_eq!(
            nm_scene.hit_map().entries().len(),
            6 + 2 + 2 + EditUnitToggle::NO_MEDIA_ALL.len() - 1
        );
        assert_no_hit_overlap(nm_scene.hit_map().entries());
    }
}
