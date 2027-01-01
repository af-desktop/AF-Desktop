//! 媒体栏内联编辑条 6 个标签页渲染与预设枚举表（严格每页 ≤ 2 行，宽度 ≤ 640 DIP）。

use std::time::Instant;

use af_contract::notifications::Anchor as NotifyAnchor;
use af_contract::settings::{
    AccentSource, BlurredCoverStyle, CoverHoverMode, CoverProgressMode, FrostTint,
    HoverControlsMode, LyricFillStyle, LyricHighlightGranularity, LyricMotionStyle,
    LyricWordEffect, QuickControlButton, SpectrumColorMode, SpectrumSourceMode, SpectrumStyle,
    SurfaceMode, TaskbarPlacementMode, TextAlignMode, TextLayoutMode,
};
use af_skin::{
    ACCENT_SWATCH_HEXES, BuiltinSkinId, FOLLOW_SYSTEM_ID, FontWeight, LEGACY_DARK_ID,
    LEGACY_LIGHT_ID, Skin,
};
use af_widgets::ui::{
    ColorSwatchRow, CompactSlider, CyclePart, CycleSelector, Element, SegmentedGroup, ToggleChip,
    ValuePulse, div, subtle_button, toolbar_v_divider,
};

use super::{EditModulesScope, EditToolbarHit, EditToolbarState, EditUnitToggle};

#[derive(Clone, Copy)]
pub(super) struct ToolbarPulses<'a> {
    inner: &'a ValuePulse<EditToolbarHit>,
    now: Instant,
}

impl<'a> ToolbarPulses<'a> {
    pub(super) const fn new(inner: &'a ValuePulse<EditToolbarHit>, now: Instant) -> Self {
        Self { inner, now }
    }

    pub(super) fn intensity(&self, hit: EditToolbarHit) -> f32 {
        self.inner.intensity(&hit.canonical_key(), self.now)
    }
}

pub(super) fn pulse_intensity(pulses: Option<ToolbarPulses<'_>>, hit: EditToolbarHit) -> f32 {
    pulses.map_or(0.0, |p| p.intensity(hit))
}

pub(super) fn cycle_part_for(
    hit: Option<EditToolbarHit>,
    matches_fn: impl Fn(EditToolbarHit) -> bool,
) -> Option<CyclePart> {
    hit.filter(|&h| matches_fn(h)).and_then(|h| h.cycle_part())
}

pub(super) const COMPACT_ROW_GAP_DIP: f32 = 3.0;
pub(super) const TIGHT_ROW_GAP_DIP: f32 = 2.0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::native) enum EditThemePreset {
    FollowSystem,
    Dark,
    Light,
    HighContrast,
}

impl EditThemePreset {
    pub(super) const fn theme_id(self) -> &'static str {
        match self {
            Self::FollowSystem => FOLLOW_SYSTEM_ID,
            Self::Dark => LEGACY_DARK_ID,
            Self::Light => LEGACY_LIGHT_ID,
            Self::HighContrast => BuiltinSkinId::HighContrast.as_str(),
        }
    }

    fn from_theme_id(id: &str) -> Self {
        match BuiltinSkinId::from_id_or_alias(id) {
            Some(BuiltinSkinId::DarkFrosted) => Self::Dark,
            Some(BuiltinSkinId::LightMinimal) => Self::Light,
            Some(BuiltinSkinId::HighContrast) => Self::HighContrast,
            None => Self::FollowSystem,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::native) enum EditIconPack {
    FluentRegular,
    FluentFilled,
    Lucide,
}

impl EditIconPack {
    pub(super) const fn pack_id(self) -> &'static str {
        match self {
            Self::FluentRegular => "fluent_regular",
            Self::FluentFilled => "fluent_filled",
            Self::Lucide => "lucide",
        }
    }

    fn from_pack_id(id: &str) -> Self {
        if id.eq_ignore_ascii_case("fluent_filled") {
            Self::FluentFilled
        } else if id.eq_ignore_ascii_case("lucide") {
            Self::Lucide
        } else {
            Self::FluentRegular
        }
    }
}

const THEME_PRESETS: [(EditThemePreset, &str); 4] = [
    (EditThemePreset::FollowSystem, "跟随"),
    (EditThemePreset::Dark, "深"),
    (EditThemePreset::Light, "浅"),
    (EditThemePreset::HighContrast, "高对"),
];
const ICON_PACK_PRESETS: [(EditIconPack, &str); 3] = [
    (EditIconPack::FluentRegular, "线"),
    (EditIconPack::FluentFilled, "面"),
    (EditIconPack::Lucide, "Lucide"),
];
pub(super) const FONT_PRESETS: [(Option<&'static str>, &str); 5] = [
    (None, "默认"),
    (Some("Microsoft YaHei UI"), "雅黑"),
    (Some("Segoe UI Variable"), "Segoe"),
    (Some("Sarasa UI SC"), "更纱"),
    (Some("LXGW WenKai"), "霞鹜"),
];
pub(super) const FONT_WEIGHT_PRESETS: [u16; 4] = [
    FontWeight::Regular.as_u16(),
    FontWeight::Medium.as_u16(),
    FontWeight::Semibold.as_u16(),
    FontWeight::Bold.as_u16(),
];
pub(super) const LYRIC_PRESETS: [(LyricWordEffect, &str); 5] = [
    (LyricWordEffect::Sweep, "扫字"),
    (LyricWordEffect::Feather, "羽化"),
    (LyricWordEffect::SpringLift, "轻浮"),
    (LyricWordEffect::LuminousGlow, "辉光"),
    (LyricWordEffect::FocusDepth, "景深"),
];
pub(super) const SPECTRUM_STYLE_PRESETS: [(SpectrumStyle, &str); 9] = [
    (SpectrumStyle::Bars, "柱状"),
    (SpectrumStyle::Area, "面积"),
    (SpectrumStyle::Waveform, "波形"),
    (SpectrumStyle::MirroredBars, "镜像"),
    (SpectrumStyle::Dots, "点阵"),
    (SpectrumStyle::SiriWave, "Siri波"),
    (SpectrumStyle::SegmentShadow, "段影"),
    (SpectrumStyle::MatrixLed, "LED阵"),
    (SpectrumStyle::VfdMeter, "VFD表"),
];
pub(super) const ANCHOR_PRESETS: [(NotifyAnchor, &str); 6] = [
    (NotifyAnchor::BottomLeft, "左下"),
    (NotifyAnchor::TopLeft, "左上"),
    (NotifyAnchor::TopCenter, "顶中"),
    (NotifyAnchor::TopRight, "右上"),
    (NotifyAnchor::BottomCenter, "底中"),
    (NotifyAnchor::BottomRight, "右下"),
];
const PLACEMENT_OPTIONS: [(TaskbarPlacementMode, &str); 4] = [
    (TaskbarPlacementMode::Auto, "自动"),
    (TaskbarPlacementMode::Left, "左"),
    (TaskbarPlacementMode::CenterAdjacent, "中"),
    (TaskbarPlacementMode::Right, "右"),
];
const TEXT_LAYOUT_OPTIONS: [(TextLayoutMode, &str); 3] = [
    (TextLayoutMode::TwoLineAdaptive, "自适应"),
    (TextLayoutMode::SingleLine, "单行"),
    (TextLayoutMode::TwoLineCenter, "居中"),
];
const TEXT_ALIGN_OPTIONS: [(TextAlignMode, &str); 3] = [
    (TextAlignMode::Left, "左"),
    (TextAlignMode::Center, "中"),
    (TextAlignMode::Right, "右"),
];
const COVER_PROGRESS_OPTIONS: [(CoverProgressMode, &str); 3] = [
    (CoverProgressMode::None, "无"),
    (CoverProgressMode::Line, "线"),
    (CoverProgressMode::Fill, "填"),
];
const SURFACE_MODE_OPTIONS: [(SurfaceMode, &str); 2] = [
    (SurfaceMode::Transparent, "透明"),
    (SurfaceMode::Frosted, "磨砂"),
];
const FROST_TINT_OPTIONS: [(FrostTint, &str); 3] = [
    (FrostTint::Neutral, "中性"),
    (FrostTint::Cool, "冷"),
    (FrostTint::Warm, "暖"),
];
const COVER_STYLE_OPTIONS: [(BlurredCoverStyle, &str); 2] = [
    (BlurredCoverStyle::AmbientMesh, "流光"),
    (BlurredCoverStyle::CrispEdge, "清晰"),
];
const ACCENT_SOURCE_OPTIONS: [(AccentSource, &str); 3] = [
    (AccentSource::System, "系统"),
    (AccentSource::FromCover, "封面"),
    (AccentSource::Custom, "自定"),
];
pub(super) const LYRIC_GRANULARITY_OPTIONS: [(LyricHighlightGranularity, &str); 3] = [
    (LyricHighlightGranularity::Char, "字"),
    (LyricHighlightGranularity::Word, "词"),
    (LyricHighlightGranularity::Line, "行"),
];
pub(super) const LYRIC_FILL_OPTIONS: [(LyricFillStyle, &str); 3] = [
    (LyricFillStyle::SharpSweep, "锐"),
    (LyricFillStyle::SoftFeather, "羽"),
    (LyricFillStyle::WordFade, "淡"),
];
pub(super) const LYRIC_MOTION_OPTIONS: [(LyricMotionStyle, &str); 3] = [
    (LyricMotionStyle::None, "无"),
    (LyricMotionStyle::SpringLift, "浮"),
    (LyricMotionStyle::GentleScale, "放"),
];
pub(super) const SPECTRUM_COLOR_OPTIONS: [(SpectrumColorMode, &str); 2] = [
    (SpectrumColorMode::Accent, "强调"),
    (SpectrumColorMode::Monochrome, "单色"),
];
pub(super) const SPECTRUM_SOURCE_OPTIONS: [(SpectrumSourceMode, &str); 3] = [
    (SpectrumSourceMode::FollowMedia, "跟随"),
    (SpectrumSourceMode::MediaApplication, "应用"),
    (SpectrumSourceMode::AllApplications, "全局"),
];
pub(super) const HOVER_MODE_OPTIONS: [(HoverControlsMode, &str); 3] = [
    (HoverControlsMode::External, "栏外"),
    (HoverControlsMode::InlineBlur, "栏内"),
    (HoverControlsMode::Off, "关"),
];
pub(super) const COVER_HOVER_OPTIONS: [(CoverHoverMode, &str); 3] = [
    (CoverHoverMode::Zoom, "放大"),
    (CoverHoverMode::Preview, "预览"),
    (CoverHoverMode::None, "无"),
];
pub(super) const QUICK_CONTROL_OPTIONS: [(QuickControlButton, &str); 7] = [
    (QuickControlButton::Previous, "上一曲"),
    (QuickControlButton::PlayPause, "播停"),
    (QuickControlButton::Next, "下一曲"),
    (QuickControlButton::OutputDevice, "扬声器"),
    (QuickControlButton::InputDevice, "麦克风"),
    (QuickControlButton::AppVolume, "音量"),
    (QuickControlButton::Queue, "队列"),
];

pub(super) fn font_family_index(family: Option<&str>) -> usize {
    let target = family.map(str::trim).filter(|s| !s.is_empty());
    FONT_PRESETS
        .iter()
        .position(|(opt, _)| match (opt, target) {
            (None, None) => true,
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        })
        .unwrap_or(0)
}
pub(super) fn font_weight_index(weight: u16) -> usize {
    FONT_WEIGHT_PRESETS
        .iter()
        .position(|&w| w == weight)
        .unwrap_or(1)
}
pub(super) fn lyric_preset_index(st: &EditToolbarState) -> Option<usize> {
    let matched = st.matching_lyric_preset()?;
    LYRIC_PRESETS.iter().position(|(p, _)| *p == matched)
}
pub(super) fn spectrum_style_index(style: SpectrumStyle) -> usize {
    SPECTRUM_STYLE_PRESETS
        .iter()
        .position(|(s, _)| *s == style)
        .unwrap_or(0)
}
pub(super) fn anchor_index(anchor: NotifyAnchor) -> usize {
    ANCHOR_PRESETS
        .iter()
        .position(|(a, _)| *a == anchor)
        .unwrap_or(0)
}
fn hex_matches(selected: Option<&str>, candidate: &str) -> bool {
    selected.is_some_and(|cur| cur.trim().eq_ignore_ascii_case(candidate))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn chip(
    label: &'static str,
    hit: EditToolbarHit,
    active: bool,
    disabled: bool,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    ToggleChip::new(label, hit)
        .active(active)
        .disabled(disabled)
        .hovered(hovered == Some(hit))
        .pressed(pressed == Some(hit))
        .compact(true)
        .build(skin)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn seg<T: Copy + Eq>(
    label: Option<&'static str>,
    options: &[(T, &'static str)],
    current: T,
    make_hit: impl Fn(T) -> EditToolbarHit,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let mut g = SegmentedGroup::new();
    if let Some(l) = label {
        g = g.label(l);
    }
    for &(val, text) in options {
        let hit = make_hit(val);
        g = g.item(
            text,
            hit,
            current == val,
            hovered == Some(hit),
            pressed == Some(hit),
        );
    }
    g.build(skin)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn slider(
    hit: EditToolbarHit,
    label: &'static str,
    value_text: String,
    value: i32,
    range: (i32, i32),
    width_dip: f32,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    pulses: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    CompactSlider::new(hit, label, value_text, value, range.0, range.1)
        .width_dip(width_dip)
        .hovered(hovered == Some(hit))
        .dragging(pressed == Some(hit))
        .pulse(pulse_intensity(pulses, hit))
        .build(skin)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn cycle(
    prefix: Option<&'static str>,
    current: &str,
    make_hit: impl Fn(CyclePart) -> EditToolbarHit,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    pulses: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let body = make_hit(CyclePart::Body);
    let matches = |h: EditToolbarHit| h.canonical_key() == body;
    let mut c = CycleSelector::new(
        current,
        make_hit(CyclePart::Prev),
        body,
        make_hit(CyclePart::Next),
    )
    .hovered(cycle_part_for(hovered, matches))
    .pressed(cycle_part_for(pressed, matches))
    .pulse(pulse_intensity(pulses, body));
    if let Some(p) = prefix {
        c = c.prefix(p);
    }
    c.build(skin)
}

pub(super) fn swatch_row(
    hexes: &[&str],
    selected: Option<&str>,
    make_hit: impl Fn(u8) -> EditToolbarHit,
    hovered: Option<EditToolbarHit>,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let mut row = ColorSwatchRow::new();
    for (idx, hex) in hexes.iter().take(6).enumerate() {
        let hit = make_hit(idx as u8);
        row = row.swatch_hex(
            hex,
            hit,
            hex_matches(selected, hex),
            hovered == Some(hit),
            skin,
        );
    }
    row.build(skin)
}

/// 1) `模块`：有媒体态 2 行（10 枚模块），无媒体态 1 行（4 枚模块）。
pub(super) fn build_modules_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let gap = skin.spacing.xs_dip;
    let scope_opts = [
        (EditModulesScope::HasMedia, "有媒体"),
        (EditModulesScope::NoMedia, "无媒体"),
    ];
    let scope = seg(
        None,
        &scope_opts,
        st.modules_scope,
        EditToolbarHit::ModulesScope,
        hov,
        prs,
        skin,
    );
    match st.modules_scope {
        EditModulesScope::HasMedia => {
            let mut r1 = div()
                .flex_row()
                .items_center()
                .gap(gap)
                .child(scope)
                .child(toolbar_v_divider(skin));
            for &t in &EditUnitToggle::ALL[..5] {
                r1 = r1.child(chip(
                    t.label_zh(),
                    EditToolbarHit::Toggle(t),
                    st.is_visible(t),
                    !st.can_toggle(t),
                    hov,
                    prs,
                    skin,
                ));
            }
            let mut r2 = div().flex_row().items_center().gap(gap);
            for &t in &EditUnitToggle::ALL[5..] {
                r2 = r2.child(chip(
                    t.label_zh(),
                    EditToolbarHit::Toggle(t),
                    st.is_visible(t),
                    !st.can_toggle(t),
                    hov,
                    prs,
                    skin,
                ));
            }
            vec![r1, r2]
        }
        EditModulesScope::NoMedia => {
            let mut r1 = div()
                .flex_row()
                .items_center()
                .gap(gap)
                .child(scope)
                .child(toolbar_v_divider(skin));
            for &t in &EditUnitToggle::NO_MEDIA_ALL {
                r1 = r1.child(chip(
                    t.label_zh(),
                    EditToolbarHit::NoMediaToggle(t),
                    st.is_no_media_visible(t),
                    !st.can_toggle_no_media(t),
                    hov,
                    prs,
                    skin,
                ));
            }
            vec![r1]
        }
    }
}

/// 2) `布局`（2 行）。
pub(super) fn build_layout_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let gap = skin.spacing.xs_dip;
    let mut r1 = div()
        .flex_row()
        .items_center()
        .gap(gap)
        .child(seg(
            Some("对齐"),
            &PLACEMENT_OPTIONS,
            st.placement,
            EditToolbarHit::Placement,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "自动宽",
            EditToolbarHit::AutoWidth,
            st.auto_width,
            false,
            hov,
            prs,
            skin,
        ));
    if st.auto_width {
        r1 = r1
            .child(slider(
                EditToolbarHit::AutoWidthMin,
                "最小",
                format!("{}", st.auto_width_min_dip),
                i32::from(st.auto_width_min_dip),
                (120, 1600),
                82.0,
                hov,
                prs,
                pul,
                skin,
            ))
            .child(slider(
                EditToolbarHit::AutoWidthMax,
                "最大",
                format!("{}", st.auto_width_max_dip),
                i32::from(st.auto_width_max_dip),
                (120, 1600),
                82.0,
                hov,
                prs,
                pul,
                skin,
            ));
    }
    r1 = r1.child(toolbar_v_divider(skin)).child(subtle_button(
        "恢复默认",
        EditToolbarHit::ResetDefault,
        hov == Some(EditToolbarHit::ResetDefault),
        prs == Some(EditToolbarHit::ResetDefault),
        skin,
    ));
    let r2 = div()
        .flex_row()
        .items_center()
        .gap(gap)
        .child(seg(
            Some("排布"),
            &TEXT_LAYOUT_OPTIONS,
            st.text_layout,
            EditToolbarHit::TextLayout,
            hov,
            prs,
            skin,
        ))
        .child(seg(
            Some("对齐"),
            &TEXT_ALIGN_OPTIONS,
            st.text_align,
            EditToolbarHit::TextAlign,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "跑马灯",
            EditToolbarHit::MarqueeEnabled,
            st.marquee_enabled,
            false,
            hov,
            prs,
            skin,
        ))
        .child(seg(
            Some("进度"),
            &COVER_PROGRESS_OPTIONS,
            st.cover_progress,
            EditToolbarHit::CoverProgress,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "紧凑封面",
            EditToolbarHit::CoverCompact,
            st.cover_compact,
            false,
            hov,
            prs,
            skin,
        ));
    vec![r1, r2]
}

/// 3) `外观`（2 行，磨砂+封面底纹与自定义强调色全开时仍严格 ≤ 640 DIP）。
pub(super) fn build_appearance_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let mut r1 = div()
        .flex_row()
        .items_center()
        .gap(COMPACT_ROW_GAP_DIP)
        .child(seg(
            None,
            &THEME_PRESETS,
            EditThemePreset::from_theme_id(&st.theme),
            EditToolbarHit::ThemePreset,
            hov,
            prs,
            skin,
        ))
        .child(seg(
            None,
            &SURFACE_MODE_OPTIONS,
            st.surface_mode,
            EditToolbarHit::SurfaceMode,
            hov,
            prs,
            skin,
        ));
    if st.surface_mode == SurfaceMode::Frosted {
        r1 = r1
            .child(seg(
                None,
                &FROST_TINT_OPTIONS,
                st.frost_tint,
                EditToolbarHit::FrostTint,
                hov,
                prs,
                skin,
            ))
            .child(slider(
                EditToolbarHit::FrostStrength,
                "浓度",
                format!("{}%", st.frost_strength),
                i32::from(st.frost_strength),
                (0, 100),
                72.0,
                hov,
                prs,
                pul,
                skin,
            ));
    }
    r1 = r1.child(chip(
        "底纹",
        EditToolbarHit::BlurredCoverBackdrop,
        st.blurred_cover_backdrop,
        false,
        hov,
        prs,
        skin,
    ));
    if st.blurred_cover_backdrop {
        r1 = r1.child(seg(
            None,
            &COVER_STYLE_OPTIONS,
            st.blurred_cover_style,
            EditToolbarHit::BlurredCoverStyle,
            hov,
            prs,
            skin,
        ));
    }
    r1 = r1
        .child(chip(
            "边框",
            EditToolbarHit::TaskbarBorder,
            st.taskbar_border,
            false,
            hov,
            prs,
            skin,
        ))
        .child(chip(
            "底进度",
            EditToolbarHit::BottomProgressBar,
            st.bottom_progress_bar,
            false,
            hov,
            prs,
            skin,
        ));

    let mut r2 = div()
        .flex_row()
        .items_center()
        .gap(COMPACT_ROW_GAP_DIP)
        .child(seg(
            None,
            &ACCENT_SOURCE_OPTIONS,
            st.accent_source,
            EditToolbarHit::AccentSource,
            hov,
            prs,
            skin,
        ));
    if st.accent_source == AccentSource::Custom {
        r2 = r2.child(swatch_row(
            &ACCENT_SWATCH_HEXES,
            st.custom_accent_hex.as_deref(),
            EditToolbarHit::AccentSwatch,
            hov,
            skin,
        ));
    }
    let font_label = FONT_PRESETS[font_family_index(st.font_family.as_deref())].1;
    let weight_text = format!("{}", FONT_WEIGHT_PRESETS[font_weight_index(st.font_weight)]);
    r2 = r2
        .child(seg(
            None,
            &ICON_PACK_PRESETS,
            EditIconPack::from_pack_id(&st.icon_pack),
            EditToolbarHit::IconPack,
            hov,
            prs,
            skin,
        ))
        .child(slider(
            EditToolbarHit::ButtonIconSize,
            "图标",
            format!("{}", st.button_icon_size_dip),
            i32::from(st.button_icon_size_dip),
            (14, 26),
            56.0,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(cycle(
            None,
            font_label,
            EditToolbarHit::FontFamilyCycle,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(cycle(
            None,
            &weight_text,
            EditToolbarHit::FontWeightCycle,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(slider(
            EditToolbarHit::TextScale,
            "字",
            format!("{}%", st.text_scale_percent),
            i32::from(st.text_scale_percent),
            (80, 125),
            62.0,
            hov,
            prs,
            pul,
            skin,
        ));
    vec![r1, r2]
}
