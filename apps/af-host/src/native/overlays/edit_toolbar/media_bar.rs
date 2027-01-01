//! 媒体栏专属内联编辑条（6 个 2 字短标签：`模块 / 布局 / 外观 / 歌词 / 频谱 / 交互`）。

use af_components::{Block, Layout as ComponentLayout, Mode, Surface as LayoutSurface, Unit};
use af_contract::settings::{
    AccentSource, BlurredCoverStyle, CoverHoverMode, CoverProgressMode, FrostTint,
    HoverControlsMode, LyricFillStyle, LyricHighlightGranularity, LyricMotionStyle,
    MetricsLayoutMode, SpectrumColorMode, SpectrumSourceMode, SurfaceMode, TaskbarPlacementMode,
    TextAlignMode, TextLayoutMode,
};
use af_render::{FontSystem, Rect as DipRect};
use af_skin::Skin;
use af_widgets::ui::{
    CyclePart, LayoutBounds, LayoutScene, ToggleChip, div, h_divider, primary_action_button,
    subtle_button, toolbar_v_divider,
};

use super::{
    EditToolbarAction, EditToolbarHit, EditToolbarState, ToolbarPulses, media_bar_tabs,
    media_bar_tabs_ext,
};

/// 模块分组中当前编辑的媒体显示态（有媒体态 / 无媒体态独立配置主岛显示模块）。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(in crate::native) enum EditModulesScope {
    #[default]
    HasMedia,
    NoMedia,
}

/// 媒体栏编辑微工具条原地展开分组（默认 `None` 为极简单行主条）。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::native) enum EditToolbarGroup {
    Modules,
    Layout,
    Appearance,
    Lyrics,
    Spectrum,
    Interaction,
}

impl EditToolbarGroup {
    pub(in crate::native) const ALL: [Self; 6] = [
        Self::Modules,
        Self::Layout,
        Self::Appearance,
        Self::Lyrics,
        Self::Spectrum,
        Self::Interaction,
    ];

    pub(in crate::native) const fn label_zh(self) -> &'static str {
        match self {
            Self::Modules => "模块",
            Self::Layout => "布局",
            Self::Appearance => "外观",
            Self::Lyrics => "歌词",
            Self::Spectrum => "频谱",
            Self::Interaction => "交互",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::native) enum EditUnitToggle {
    Cover,
    TrackText,
    Lyrics,
    Spectrum,
    QuickLaunch,
    Playback,
    AppVolume,
    InputDevice,
    OutputDevice,
    Queue,
}

impl EditUnitToggle {
    pub(in crate::native) const COUNT: usize = 10;

    pub(in crate::native) const ALL: [Self; Self::COUNT] = [
        Self::Cover,
        Self::TrackText,
        Self::Lyrics,
        Self::Spectrum,
        Self::QuickLaunch,
        Self::Playback,
        Self::AppVolume,
        Self::InputDevice,
        Self::OutputDevice,
        Self::Queue,
    ];

    /// 无媒体态下允许在媒体控制主岛中独立勾选显示的纯媒体栏模块。
    pub(in crate::native) const NO_MEDIA_ALL: [Self; 4] = [
        Self::QuickLaunch,
        Self::AppVolume,
        Self::InputDevice,
        Self::OutputDevice,
    ];

    pub(in crate::native) const fn label_zh(self) -> &'static str {
        match self {
            Self::Cover => "封面",
            Self::TrackText => "曲目",
            Self::Lyrics => "歌词",
            Self::Spectrum => "频谱",
            Self::QuickLaunch => "快启",
            Self::Playback => "播控",
            Self::AppVolume => "音量",
            Self::InputDevice => "麦克风",
            Self::OutputDevice => "扬声器",
            Self::Queue => "队列",
        }
    }

    pub(in crate::native) const fn units(self) -> &'static [Unit] {
        match self {
            Self::Cover => &[Unit::Cover],
            Self::TrackText => &[Unit::TrackText],
            Self::Lyrics => &[Unit::Lyrics],
            Self::Spectrum => &[Unit::Spectrum],
            Self::QuickLaunch => &[Unit::QuickLaunch],
            Self::Playback => &[Unit::Playback],
            Self::AppVolume => &[Unit::AppVolume],
            Self::InputDevice => &[Unit::InputDevice],
            Self::OutputDevice => &[Unit::OutputDevice],
            Self::Queue => &[Unit::Queue],
        }
    }

    pub(super) const fn index(self) -> usize {
        match self {
            Self::Cover => 0,
            Self::TrackText => 1,
            Self::Lyrics => 2,
            Self::Spectrum => 3,
            Self::QuickLaunch => 4,
            Self::Playback => 5,
            Self::AppVolume => 6,
            Self::InputDevice => 7,
            Self::OutputDevice => 8,
            Self::Queue => 9,
        }
    }
}

pub(super) fn visibility_from_layout(
    layout: &ComponentLayout,
) -> (
    [bool; EditUnitToggle::COUNT],
    [bool; EditUnitToggle::COUNT],
    [bool; EditUnitToggle::COUNT],
    [bool; EditUnitToggle::COUNT],
) {
    let mut visible = [false; EditUnitToggle::COUNT];
    let mut can_disable = [true; EditUnitToggle::COUNT];
    let mut no_media_visible = [false; EditUnitToggle::COUNT];
    let mut no_media_can_disable = [true; EditUnitToggle::COUNT];
    no_media_visible[EditUnitToggle::QuickLaunch.index()] = true;
    no_media_can_disable[EditUnitToggle::QuickLaunch.index()] = false;

    let LayoutSurface::Taskbar { islands } = &layout.surface else {
        return (visible, can_disable, no_media_visible, no_media_can_disable);
    };

    let all_visible_count = islands
        .iter()
        .flat_map(|island| &island.blocks)
        .filter(|block| block.visible)
        .count();

    for toggle in EditUnitToggle::ALL {
        let idx = toggle.index();
        let matching_visible = islands
            .iter()
            .flat_map(|island| &island.blocks)
            .filter(|block| block.visible && toggle.units().contains(&block.unit))
            .count();
        visible[idx] = matching_visible > 0;
        can_disable[idx] = !visible[idx] || all_visible_count > matching_visible;
    }

    (visible, can_disable, no_media_visible, no_media_can_disable)
}

pub(super) fn no_media_visibility(
    units: &[Unit],
) -> ([bool; EditUnitToggle::COUNT], [bool; EditUnitToggle::COUNT]) {
    let mut normalized = units.to_vec();
    af_contract::settings::normalize_no_media_main_units(&mut normalized);
    let mut no_media_visible = [false; EditUnitToggle::COUNT];
    let mut no_media_can_disable = [true; EditUnitToggle::COUNT];
    let total = normalized.len();
    for toggle in EditUnitToggle::NO_MEDIA_ALL {
        let idx = toggle.index();
        let on = toggle.units().iter().any(|u| normalized.contains(u));
        no_media_visible[idx] = on;
        no_media_can_disable[idx] = !on || total > 1;
    }
    (no_media_visible, no_media_can_disable)
}

/// 切换无媒体态媒体主岛可见模块白名单；至少保留 1 个可见模块。
pub(in crate::native) fn apply_no_media_unit_toggle(
    units: &mut Vec<Unit>,
    toggle: EditUnitToggle,
) -> bool {
    let Some(&unit) = toggle.units().first() else {
        return false;
    };
    if !af_contract::settings::NO_MEDIA_ALLOWED_MAIN_UNITS.contains(&unit) {
        return false;
    }
    af_contract::settings::normalize_no_media_main_units(units);
    if let Some(pos) = units.iter().position(|u| *u == unit) {
        if units.len() <= 1 {
            return false;
        }
        units.remove(pos);
    } else {
        units.push(unit);
    }
    af_contract::settings::normalize_no_media_main_units(units);
    true
}

/// 切换任务栏布局中的某个媒体栏核心单元分组；保护至少保留 1 个可见块。
pub(in crate::native) fn apply_unit_toggle(
    layout: &mut ComponentLayout,
    toggle: EditUnitToggle,
) -> bool {
    let LayoutSurface::Taskbar { islands } = &mut layout.surface else {
        return false;
    };
    let units = toggle.units();
    let total_visible = islands
        .iter()
        .flat_map(|island| &island.blocks)
        .filter(|block| block.visible)
        .count();
    let matching_visible = islands
        .iter()
        .flat_map(|island| &island.blocks)
        .filter(|block| block.visible && units.contains(&block.unit))
        .count();

    if matching_visible > 0 {
        if total_visible <= matching_visible {
            return false;
        }
        let mut reclaimed = Vec::new();
        let mut island_idx = 1;
        while island_idx < islands.len() {
            let should_remove = islands[island_idx]
                .blocks
                .iter()
                .any(|block| units.contains(&block.unit));
            if should_remove {
                let removed = islands.remove(island_idx);
                for mut block in removed.blocks {
                    if units.contains(&block.unit) {
                        block.visible = false;
                    }
                    reclaimed.push(block);
                }
            } else {
                island_idx += 1;
            }
        }
        if let Some(main) = islands.first_mut() {
            for block in &mut main.blocks {
                if units.contains(&block.unit) {
                    block.visible = false;
                }
            }
            for block in reclaimed {
                if !main
                    .blocks
                    .iter()
                    .any(|existing| existing.unit == block.unit)
                {
                    main.blocks.push(block);
                }
            }
        }
        layout.edited = true;
        return layout.validate(None).is_ok();
    }

    let mut restored = false;
    for island in islands.iter_mut() {
        for block in &mut island.blocks {
            if units.contains(&block.unit) {
                block.visible = true;
                restored = true;
            }
        }
    }
    if let Some(main) = islands.first_mut() {
        for &unit in units {
            let exists = main.blocks.iter().any(|b| b.unit == unit);
            if !exists && let Some(bounds) = unit.spec().bounds(Mode::Taskbar) {
                main.blocks.push(Block {
                    unit,
                    visible: true,
                    steps: bounds.default,
                });
                restored = true;
            }
        }
    }
    if restored {
        layout.edited = true;
        layout.validate(None).is_ok()
    } else {
        false
    }
}

pub(super) fn build_scene(
    origin: [f32; 2],
    state: &EditToolbarState,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    pulses: Option<ToolbarPulses<'_>>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    let item_gap = skin.spacing.xs_dip;
    let group_gap = skin.spacing.sm_dip;
    let bounds = LayoutBounds::auto().at(origin[0], origin[1]);

    // 极简单行主条：[模块][布局][外观][歌词][频谱][交互] | [更多设置…][完成编辑]
    let mut group_tabs = div()
        .flex_row()
        .items_center()
        .gap(skin.spacing.xxs_dip)
        .shrink_0();
    for group in EditToolbarGroup::ALL {
        let hit = EditToolbarHit::Group(group);
        group_tabs = group_tabs.child(
            ToggleChip::new(group.label_zh(), hit)
                .active(state.active_group == Some(group))
                .hovered(hovered == Some(hit))
                .pressed(pressed == Some(hit))
                .compact(true)
                .build(skin),
        );
    }

    let actions_group = div()
        .flex_row()
        .items_center()
        .gap(item_gap)
        .shrink_0()
        .child(subtle_button(
            "更多设置…",
            EditToolbarHit::MoreSettings,
            hovered == Some(EditToolbarHit::MoreSettings),
            pressed == Some(EditToolbarHit::MoreSettings),
            skin,
        ))
        .child(primary_action_button(
            "完成编辑",
            EditToolbarHit::Done,
            hovered == Some(EditToolbarHit::Done),
            pressed == Some(EditToolbarHit::Done),
            skin,
        ));

    let main_row = div()
        .flex_row()
        .items_center()
        .gap(group_gap)
        .child(group_tabs)
        .child(toolbar_v_divider(skin))
        .child(actions_group);

    let mut root = div()
        .flex_col()
        .gap(item_gap)
        .px(skin.spacing.sm_dip)
        .py(skin.spacing.sm_dip)
        .child(main_row);

    if let Some(active_group) = state.active_group {
        let rows = match active_group {
            EditToolbarGroup::Modules => {
                media_bar_tabs::build_modules_rows(state, hovered, pressed, skin)
            }
            EditToolbarGroup::Layout => {
                media_bar_tabs::build_layout_rows(state, hovered, pressed, pulses, skin)
            }
            EditToolbarGroup::Appearance => {
                media_bar_tabs::build_appearance_rows(state, hovered, pressed, pulses, skin)
            }
            EditToolbarGroup::Lyrics => {
                media_bar_tabs_ext::build_lyrics_rows(state, hovered, pressed, pulses, skin)
            }
            EditToolbarGroup::Spectrum => {
                media_bar_tabs_ext::build_spectrum_rows(state, hovered, pressed, pulses, skin)
            }
            EditToolbarGroup::Interaction => {
                media_bar_tabs_ext::build_interaction_rows(state, hovered, pressed, pulses, skin)
            }
        };
        let mut panel = div().flex_col().gap(item_gap);
        for row in rows {
            panel = panel.child(row);
        }
        root = root.child(h_divider(skin)).child(panel);
    }

    let scene = root.layout(fonts, skin, bounds);
    let rect = scene.root_rect();
    (rect, scene)
}

impl EditToolbarHit {
    /// 将 `CycleSelector` 的 `Prev`/`Body`/`Next` 归一化为同一轮询与脉冲键。
    pub(super) const fn canonical_key(self) -> Self {
        match self {
            Self::FontFamilyCycle(_) => Self::FontFamilyCycle(CyclePart::Body),
            Self::FontWeightCycle(_) => Self::FontWeightCycle(CyclePart::Body),
            Self::LyricsPresetCycle(_) => Self::LyricsPresetCycle(CyclePart::Body),
            Self::SpectrumStyleCycle(_) => Self::SpectrumStyleCycle(CyclePart::Body),
            Self::TrackToastAnchorCycle(_) => Self::TrackToastAnchorCycle(CyclePart::Body),
            Self::MetricsStyleCycle(_) => Self::MetricsStyleCycle(CyclePart::Body),
            other => other,
        }
    }

    pub(super) const fn cycle_part(self) -> Option<CyclePart> {
        match self {
            Self::FontFamilyCycle(p)
            | Self::FontWeightCycle(p)
            | Self::LyricsPresetCycle(p)
            | Self::SpectrumStyleCycle(p)
            | Self::TrackToastAnchorCycle(p)
            | Self::MetricsStyleCycle(p) => Some(p),
            _ => None,
        }
    }

    pub(super) const fn is_cycle(self) -> bool {
        self.cycle_part().is_some()
    }
}

impl std::hash::Hash for EditToolbarHit {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match *self {
            Self::Group(v) => v.hash(state),
            Self::ModulesScope(v) => v.hash(state),
            Self::Toggle(v) | Self::NoMediaToggle(v) => v.hash(state),
            Self::ThemePreset(v) => v.hash(state),
            Self::IconPack(v) => v.hash(state),
            Self::QuickControl(v) => v.hash(state),
            Self::MetricKind(v) => v.hash(state),
            Self::AccentSwatch(v) | Self::LyricsHighlightSwatch(v) | Self::LyricsLines(v) => {
                v.hash(state);
            }
            Self::FontFamilyCycle(p)
            | Self::FontWeightCycle(p)
            | Self::LyricsPresetCycle(p)
            | Self::SpectrumStyleCycle(p)
            | Self::TrackToastAnchorCycle(p)
            | Self::MetricsStyleCycle(p) => p.hash(state),
            Self::Placement(v) => match v {
                TaskbarPlacementMode::Auto => 0u8,
                TaskbarPlacementMode::Left => 1,
                TaskbarPlacementMode::CenterAdjacent => 2,
                TaskbarPlacementMode::Right => 3,
            }
            .hash(state),
            Self::TextLayout(v) => match v {
                TextLayoutMode::TwoLineAdaptive => 0u8,
                TextLayoutMode::SingleLine => 1,
                TextLayoutMode::TwoLineCenter => 2,
            }
            .hash(state),
            Self::TextAlign(v) => match v {
                TextAlignMode::Left => 0u8,
                TextAlignMode::Center => 1,
                TextAlignMode::Right => 2,
            }
            .hash(state),
            Self::CoverProgress(v) => match v {
                CoverProgressMode::None => 0u8,
                CoverProgressMode::Line => 1,
                CoverProgressMode::Fill => 2,
            }
            .hash(state),
            Self::SurfaceMode(v) => matches!(v, SurfaceMode::Frosted).hash(state),
            Self::FrostTint(v) => match v {
                FrostTint::Neutral => 0u8,
                FrostTint::Cool => 1,
                FrostTint::Warm => 2,
            }
            .hash(state),
            Self::BlurredCoverStyle(v) => matches!(v, BlurredCoverStyle::CrispEdge).hash(state),
            Self::AccentSource(v) => match v {
                AccentSource::System => 0u8,
                AccentSource::FromCover => 1,
                AccentSource::Custom => 2,
            }
            .hash(state),
            Self::LyricsGranularity(v) => match v {
                LyricHighlightGranularity::Char => 0u8,
                LyricHighlightGranularity::Word => 1,
                LyricHighlightGranularity::Line => 2,
            }
            .hash(state),
            Self::LyricsFill(v) => match v {
                LyricFillStyle::SharpSweep => 0u8,
                LyricFillStyle::SoftFeather => 1,
                LyricFillStyle::WordFade => 2,
            }
            .hash(state),
            Self::LyricsMotion(v) => match v {
                LyricMotionStyle::None => 0u8,
                LyricMotionStyle::SpringLift => 1,
                LyricMotionStyle::GentleScale => 2,
            }
            .hash(state),
            Self::SpectrumColorMode(v) => matches!(v, SpectrumColorMode::Monochrome).hash(state),
            Self::SpectrumSourceMode(v) => match v {
                SpectrumSourceMode::FollowMedia => 0u8,
                SpectrumSourceMode::MediaApplication => 1,
                SpectrumSourceMode::AllApplications => 2,
            }
            .hash(state),
            Self::HoverMode(v) => match v {
                HoverControlsMode::External => 0u8,
                HoverControlsMode::InlineBlur => 1,
                HoverControlsMode::Off => 2,
            }
            .hash(state),
            Self::CoverHover(v) => match v {
                CoverHoverMode::Off => 0u8,
                CoverHoverMode::None => 1,
                CoverHoverMode::Zoom => 2,
                CoverHoverMode::Preview => 3,
            }
            .hash(state),
            Self::MetricsMode(v) => matches!(v, MetricsLayoutMode::Split).hash(state),
            Self::AutoWidth
            | Self::AutoWidthMin
            | Self::AutoWidthMax
            | Self::MarqueeEnabled
            | Self::CoverCompact
            | Self::FrostStrength
            | Self::BlurredCoverBackdrop
            | Self::TaskbarBorder
            | Self::BottomProgressBar
            | Self::ButtonIconSize
            | Self::TextScale
            | Self::LyricsWordByWord
            | Self::LyricsTranslation
            | Self::LyricsRomanization
            | Self::LyricsSimplified
            | Self::LyricsAutoColor
            | Self::LyricsSpringLift
            | Self::LyricsWordGlow
            | Self::LyricsGlowStrength
            | Self::LyricsUnsungDefocus
            | Self::LyricsInactiveBlur
            | Self::SpectrumIgnoreMute
            | Self::SpectrumBands
            | Self::SpectrumFps
            | Self::SpectrumSensitivity
            | Self::TooltipEnabled
            | Self::TrackToastEnabled
            | Self::MetricsCycleInterval
            | Self::TimerFocusMinutes
            | Self::TimerShortBreakMinutes
            | Self::TimerLongBreakMinutes
            | Self::TimerAutoAdvance
            | Self::TimerNotifyOnComplete
            | Self::TimerShowDesktopCard
            | Self::ResetDefault
            | Self::MoreSettings
            | Self::Done => {}
        }
    }
}

macro_rules! slider_table {
    ($( $hit:ident => ($field:ident : $ty:ty, $act:ident, $min:expr, $max:expr, $step:expr) ),+ $(,)?) => {
        pub(super) const fn slider_spec(hit: EditToolbarHit) -> Option<(i32, i32, i32)> {
            match hit { $( EditToolbarHit::$hit => Some(($min, $max, $step)), )+ _ => None }
        }
        pub(super) fn slider_value(st: &EditToolbarState, hit: EditToolbarHit) -> Option<i32> {
            match hit { $( EditToolbarHit::$hit => Some(i32::from(st.$field)), )+ _ => None }
        }
        pub(super) fn slider_action(hit: EditToolbarHit, v: i32) -> Option<EditToolbarAction> {
            match hit { $( EditToolbarHit::$hit => Some(EditToolbarAction::$act(v as $ty)), )+ _ => None }
        }
        pub(super) fn apply_slider_preview(st: &mut EditToolbarState, action: EditToolbarAction) -> bool {
            match action { $( EditToolbarAction::$act(v) => { st.$field = v; true } )+ _ => false }
        }
    };
}

slider_table! {
    AutoWidthMin => (auto_width_min_dip: u16, SetAutoWidthMinDip, 120, 1600, 20),
    AutoWidthMax => (auto_width_max_dip: u16, SetAutoWidthMaxDip, 120, 1600, 20),
    FrostStrength => (frost_strength: u8, SetFrostStrength, 0, 100, 5),
    ButtonIconSize => (button_icon_size_dip: u8, SetButtonIconSizeDip, 14, 26, 1),
    TextScale => (text_scale_percent: u8, SetTextScalePercent, 80, 125, 5),
    LyricsSpringLift => (lyrics_spring_lift_tenths_px: u8, SetLyricsSpringLiftTenthsPx, 10, 90, 5),
    LyricsGlowStrength => (lyrics_glow_strength: u8, SetLyricsGlowStrength, 0, 100, 5),
    LyricsInactiveBlur => (lyrics_inactive_blur_tenths_px: u8, SetLyricsInactiveBlurTenthsPx, 0, 40, 2),
    SpectrumBands => (spectrum_bands: u8, SetSpectrumBands, 9, 32, 1),
    SpectrumFps => (spectrum_fps: u8, SetSpectrumFps, 5, 30, 1),
    SpectrumSensitivity => (spectrum_sensitivity: u16, SetSpectrumSensitivity, 10, 400, 10),
    MetricsCycleInterval => (metrics_cycle_interval_secs: u8, SetMetricsCycleIntervalSecs, 2, 30, 1),
    TimerFocusMinutes => (timer_focus_minutes: u16, SetTimerFocusMinutes, 1, 120, 1),
    TimerShortBreakMinutes => (timer_short_break_minutes: u16, SetTimerShortBreakMinutes, 1, 60, 1),
    TimerLongBreakMinutes => (timer_long_break_minutes: u16, SetTimerLongBreakMinutes, 1, 90, 1),
}

pub(super) fn clamp_slider(st: &EditToolbarState, hit: EditToolbarHit, raw: i32) -> i32 {
    match hit {
        EditToolbarHit::AutoWidthMin => raw.min(i32::from(st.auto_width_max_dip)),
        EditToolbarHit::AutoWidthMax => raw.max(i32::from(st.auto_width_min_dip)),
        _ => raw,
    }
}
