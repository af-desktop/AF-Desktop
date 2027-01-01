//! 媒体栏内联编辑浮卡前 3 个标签页（`模块 / 布局 / 外观`）与共享整齐表单控件构建器（零缩写完整中文）。

use std::time::Instant;

use af_contract::notifications::Anchor as NotifyAnchor;
use af_contract::settings::{
    BlurredCoverStyle, CoverHoverMode, CoverProgressMode, FrostTint, HoverControlsMode,
    LyricFillStyle, LyricHighlightGranularity, LyricMotionStyle, LyricWordEffect,
    PluginAccentOverride, QuickControlButton, SpectrumColorMode, SpectrumSourceMode, SpectrumStyle,
    SurfaceMode, TaskbarPlacementMode, TextAlignMode, TextLayoutMode,
};
use af_skin::{
    ACCENT_SWATCH_HEXES, BuiltinSkinId, FOLLOW_SYSTEM_ID, FontWeight, LEGACY_DARK_ID,
    LEGACY_LIGHT_ID, Skin, TextSize,
};
use af_widgets::ui::{
    ColorSwatchRow, CompactSlider, CyclePart, CycleSelector, Element, SegmentedGroup, ToggleChip,
    ValuePulse, div, form_row, form_sub_panel, form_sub_row, ghost_action_button, h_divider, text,
};

use super::{EditModulesScope, EditToolbarHit, EditToolbarState, EditUnitToggle, PluginAccentMode};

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
    (EditThemePreset::FollowSystem, "跟随系统"),
    (EditThemePreset::Dark, "深色"),
    (EditThemePreset::Light, "浅色"),
    (EditThemePreset::HighContrast, "高对比"),
];
const ICON_PACK_PRESETS: [(EditIconPack, &str); 3] = [
    (EditIconPack::FluentRegular, "线框"),
    (EditIconPack::FluentFilled, "实心"),
    (EditIconPack::Lucide, "Lucide"),
];
pub(super) const PLUGIN_ACCENT_OPTIONS: [(PluginAccentMode, &str); 4] = [
    (PluginAccentMode::FollowGlobal, "跟随全局"),
    (PluginAccentMode::System, "系统色"),
    (PluginAccentMode::FromCover, "封面取色"),
    (PluginAccentMode::Custom, "自定义"),
];
pub(super) const FONT_PRESETS: [(Option<&'static str>, &str); 5] = [
    (None, "系统默认"),
    (Some("Microsoft YaHei UI"), "微软雅黑 UI"),
    (Some("Segoe UI Variable"), "Segoe UI"),
    (Some("Sarasa UI SC"), "更纱黑体"),
    (Some("LXGW WenKai"), "霞鹜文楷"),
];
pub(super) const FONT_WEIGHT_PRESETS: [(u16, &str); 4] = [
    (FontWeight::Regular.as_u16(), "400 常规"),
    (FontWeight::Medium.as_u16(), "500 中等"),
    (FontWeight::Semibold.as_u16(), "600 半粗"),
    (FontWeight::Bold.as_u16(), "700 粗体"),
];
pub(super) const LYRIC_PRESETS: [(LyricWordEffect, &str); 5] = [
    (LyricWordEffect::Sweep, "经典扫光"),
    (LyricWordEffect::Feather, "柔和羽化"),
    (LyricWordEffect::SpringLift, "弹簧上浮"),
    (LyricWordEffect::LuminousGlow, "星芒流光"),
    (LyricWordEffect::FocusDepth, "景深柔焦"),
];
pub(super) const SPECTRUM_STYLE_PRESETS: [(SpectrumStyle, &str); 9] = [
    (SpectrumStyle::Bars, "经典柱状"),
    (SpectrumStyle::Area, "面积填充"),
    (SpectrumStyle::Waveform, "示波波形"),
    (SpectrumStyle::MirroredBars, "对称镜像"),
    (SpectrumStyle::Dots, "律动圆点"),
    (SpectrumStyle::SiriWave, "流光波浪 (SiriWave)"),
    (SpectrumStyle::SegmentShadow, "分段残影"),
    (SpectrumStyle::MatrixLed, "点阵 LED"),
    (SpectrumStyle::VfdMeter, "复古 VFD"),
];
pub(super) const ANCHOR_PRESETS: [(NotifyAnchor, &str); 6] = [
    (NotifyAnchor::TopCenter, "顶部居中"),
    (NotifyAnchor::TopLeft, "顶部靠左"),
    (NotifyAnchor::TopRight, "顶部靠右"),
    (NotifyAnchor::BottomCenter, "底部居中"),
    (NotifyAnchor::BottomLeft, "底部靠左"),
    (NotifyAnchor::BottomRight, "底部靠右"),
];
const PLACEMENT_OPTIONS: [(TaskbarPlacementMode, &str); 4] = [
    (TaskbarPlacementMode::Auto, "自动避让"),
    (TaskbarPlacementMode::Left, "靠左"),
    (TaskbarPlacementMode::CenterAdjacent, "居中旁"),
    (TaskbarPlacementMode::Right, "靠右"),
];
const TEXT_LAYOUT_OPTIONS: [(TextLayoutMode, &str); 3] = [
    (TextLayoutMode::TwoLineAdaptive, "双行自适应"),
    (TextLayoutMode::SingleLine, "单行紧凑"),
    (TextLayoutMode::TwoLineCenter, "双行居中"),
];
const TEXT_ALIGN_OPTIONS: [(TextAlignMode, &str); 3] = [
    (TextAlignMode::Left, "左对齐"),
    (TextAlignMode::Center, "居中"),
    (TextAlignMode::Right, "右对齐"),
];
const COVER_PROGRESS_OPTIONS: [(CoverProgressMode, &str); 3] = [
    (CoverProgressMode::None, "关闭"),
    (CoverProgressMode::Line, "底部细线"),
    (CoverProgressMode::Fill, "柔和填充"),
];
const SURFACE_MODE_OPTIONS: [(SurfaceMode, &str); 3] = [
    (SurfaceMode::Transparent, "透明"),
    (SurfaceMode::Frosted, "磨砂"),
    (SurfaceMode::CoverBackdrop, "封面底纹"),
];
const FROST_TINT_OPTIONS: [(FrostTint, &str); 3] = [
    (FrostTint::Neutral, "中性"),
    (FrostTint::Cool, "冷调"),
    (FrostTint::Warm, "暖调"),
];
const COVER_STYLE_OPTIONS: [(BlurredCoverStyle, &str); 2] = [
    (BlurredCoverStyle::AmbientMesh, "环境流光"),
    (BlurredCoverStyle::CrispEdge, "清晰边缘"),
];
pub(super) const LYRIC_GRANULARITY_OPTIONS: [(LyricHighlightGranularity, &str); 3] = [
    (LyricHighlightGranularity::Char, "逐字"),
    (LyricHighlightGranularity::Word, "逐词"),
    (LyricHighlightGranularity::Line, "整行"),
];
pub(super) const LYRIC_FILL_OPTIONS: [(LyricFillStyle, &str); 3] = [
    (LyricFillStyle::SharpSweep, "锐利扫光"),
    (LyricFillStyle::SoftFeather, "柔和羽化"),
    (LyricFillStyle::WordFade, "逐词淡入"),
];
pub(super) const LYRIC_MOTION_OPTIONS: [(LyricMotionStyle, &str); 3] = [
    (LyricMotionStyle::None, "关闭"),
    (LyricMotionStyle::SpringLift, "弹簧上浮"),
    (LyricMotionStyle::GentleScale, "轻微缩放"),
];
pub(super) const SPECTRUM_COLOR_OPTIONS: [(SpectrumColorMode, &str); 2] = [
    (SpectrumColorMode::Accent, "跟随强调色"),
    (SpectrumColorMode::Monochrome, "极简单色"),
];
pub(super) const SPECTRUM_SOURCE_OPTIONS: [(SpectrumSourceMode, &str); 3] = [
    (SpectrumSourceMode::FollowMedia, "跟随媒体"),
    (SpectrumSourceMode::MediaApplication, "媒体进程"),
    (SpectrumSourceMode::AllApplications, "全部声音"),
];
pub(super) const HOVER_MODE_OPTIONS: [(HoverControlsMode, &str); 3] = [
    (HoverControlsMode::External, "栏外悬浮条"),
    (HoverControlsMode::InlineBlur, "栏内虚化"),
    (HoverControlsMode::Off, "关闭"),
];
pub(super) const COVER_HOVER_OPTIONS: [(CoverHoverMode, &str); 3] = [
    (CoverHoverMode::Zoom, "缩放微动"),
    (CoverHoverMode::Preview, "浮光预览"),
    (CoverHoverMode::None, "关闭"),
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
        .position(|&(w, _)| w == weight)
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
        .build(skin)
}

/// 等宽铺满表单控件列的分段单选组（Win11 柔光高光胶囊）。
pub(super) fn seg_full<T: Copy + Eq>(
    options: &[(T, &'static str)],
    current: T,
    make_hit: impl Fn(T) -> EditToolbarHit,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let mut g = SegmentedGroup::new().stretch(true);
    for &(val, label) in options {
        let hit = make_hit(val);
        g = g.item(
            label,
            hit,
            current == val,
            hovered == Some(hit),
            pressed == Some(hit),
        );
    }
    g.build(skin)
}

/// 铺满表单控件列的独立舒展横轨滑块。
#[allow(clippy::too_many_arguments)]
pub(super) fn slider_full(
    hit: EditToolbarHit,
    value_text: String,
    value: i32,
    range: (i32, i32),
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    pulses: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    CompactSlider::new(hit, "", value_text, value, range.0, range.1)
        .full_width(true)
        .hovered(hovered == Some(hit))
        .dragging(pressed == Some(hit))
        .pulse(pulse_intensity(pulses, hit))
        .build(skin)
}

/// 铺满表单控件列的纯单色矢量箭头循环选择器。
pub(super) fn cycle_full(
    current: &str,
    make_hit: impl Fn(CyclePart) -> EditToolbarHit,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    pulses: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let body = make_hit(CyclePart::Body);
    let matches = |h: EditToolbarHit| h.canonical_key() == body;
    CycleSelector::new(
        current,
        make_hit(CyclePart::Prev),
        body,
        make_hit(CyclePart::Next),
    )
    .full_width(true)
    .hovered(cycle_part_for(hovered, matches))
    .pressed(cycle_part_for(pressed, matches))
    .pulse(pulse_intensity(pulses, body))
    .build(skin)
}

pub(super) fn swatch_row(
    hexes: &[&str],
    selected: Option<&str>,
    make_hit: impl Fn(u8) -> EditToolbarHit,
    hovered: Option<EditToolbarHit>,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let mut row = ColorSwatchRow::new();
    for (idx, hex) in hexes.iter().enumerate() {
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

/// 三插件共享的「独立配色」行 + 条件「预设色板」缩进子面板构建器。
#[allow(clippy::too_many_arguments)]
pub(super) fn append_plugin_accent_rows(
    rows: &mut Vec<Element<EditToolbarHit>>,
    label: &str,
    current: &PluginAccentOverride,
    make_mode_hit: impl Fn(PluginAccentMode) -> EditToolbarHit,
    make_swatch_hit: impl Fn(u8) -> EditToolbarHit,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    skin: &Skin,
) {
    let mode = PluginAccentMode::from_override(current);
    rows.push(form_row(
        label,
        seg_full(&PLUGIN_ACCENT_OPTIONS, mode, make_mode_hit, hov, prs, skin),
        skin,
    ));
    if mode == PluginAccentMode::Custom {
        let swatches = swatch_row(
            &ACCENT_SWATCH_HEXES,
            current.custom_hex(),
            make_swatch_hit,
            hov,
            skin,
        );
        rows.push(form_sub_panel(
            vec![form_sub_row("预设色板", swatches, skin)],
            skin,
        ));
    }
}

pub(super) fn chips_wrap(items: Vec<Element<EditToolbarHit>>) -> Element<EditToolbarHit> {
    div()
        .flex_row()
        .flex_wrap()
        .items_center()
        .w_full()
        .gap(5.0)
        .children(items)
}

/// 1) `模块`：生效状态 + 可换行完整中文模块芯片。
pub(super) fn build_modules_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let scope_opts = [
        (EditModulesScope::HasMedia, "有媒体播放"),
        (EditModulesScope::NoMedia, "无媒体待机"),
    ];
    let scope_row = form_row(
        "生效状态",
        seg_full(
            &scope_opts,
            st.modules_scope,
            EditToolbarHit::ModulesScope,
            hov,
            prs,
            skin,
        ),
        skin,
    );
    let chips = match st.modules_scope {
        EditModulesScope::HasMedia => EditUnitToggle::ALL
            .iter()
            .map(|&t| {
                chip(
                    t.label_zh(),
                    EditToolbarHit::Toggle(t),
                    st.is_visible(t),
                    !st.can_toggle(t),
                    hov,
                    prs,
                    skin,
                )
            })
            .collect(),
        EditModulesScope::NoMedia => EditUnitToggle::NO_MEDIA_ALL
            .iter()
            .map(|&t| {
                chip(
                    t.label_zh(),
                    EditToolbarHit::NoMediaToggle(t),
                    st.is_no_media_visible(t),
                    !st.can_toggle_no_media(t),
                    hov,
                    prs,
                    skin,
                )
            })
            .collect(),
    };
    vec![scope_row, form_row("显示模块", chips_wrap(chips), skin)]
}

/// 2) `布局`：位置对齐、宽度模式（含条件最小/最大宽子面板）、曲目排布、文字对齐、封面进度与恢复默认。
pub(super) fn build_layout_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let mut rows = vec![
        form_row(
            "位置对齐",
            seg_full(
                &PLACEMENT_OPTIONS,
                st.placement,
                EditToolbarHit::Placement,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "宽度模式",
            chips_wrap(vec![
                chip(
                    "自动伸缩宽度",
                    EditToolbarHit::AutoWidth,
                    st.auto_width,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "跑马灯滚动",
                    EditToolbarHit::MarqueeEnabled,
                    st.marquee_enabled,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "紧凑封面",
                    EditToolbarHit::CoverCompact,
                    st.cover_compact,
                    false,
                    hov,
                    prs,
                    skin,
                ),
            ]),
            skin,
        ),
    ];

    if st.auto_width {
        rows.push(form_sub_panel(
            vec![
                form_sub_row(
                    "最小宽",
                    slider_full(
                        EditToolbarHit::AutoWidthMin,
                        format!("{} DIP", st.auto_width_min_dip),
                        i32::from(st.auto_width_min_dip),
                        (120, 1600),
                        hov,
                        prs,
                        pul,
                        skin,
                    ),
                    skin,
                ),
                form_sub_row(
                    "最大宽",
                    slider_full(
                        EditToolbarHit::AutoWidthMax,
                        format!("{} DIP", st.auto_width_max_dip),
                        i32::from(st.auto_width_max_dip),
                        (120, 1600),
                        hov,
                        prs,
                        pul,
                        skin,
                    ),
                    skin,
                ),
            ],
            skin,
        ));
    }

    rows.push(form_row(
        "曲目排布",
        seg_full(
            &TEXT_LAYOUT_OPTIONS,
            st.text_layout,
            EditToolbarHit::TextLayout,
            hov,
            prs,
            skin,
        ),
        skin,
    ));
    rows.push(form_row(
        "文字对齐",
        seg_full(
            &TEXT_ALIGN_OPTIONS,
            st.text_align,
            EditToolbarHit::TextAlign,
            hov,
            prs,
            skin,
        ),
        skin,
    ));
    rows.push(form_row(
        "封面进度",
        seg_full(
            &COVER_PROGRESS_OPTIONS,
            st.cover_progress,
            EditToolbarHit::CoverProgress,
            hov,
            prs,
            skin,
        ),
        skin,
    ));
    rows.push(form_row(
        "布局操作",
        ghost_action_button(
            "恢复默认布局",
            EditToolbarHit::ResetDefault,
            hov == Some(EditToolbarHit::ResetDefault),
            prs == Some(EditToolbarHit::ResetDefault),
            skin,
        ),
        skin,
    ));
    rows
}

/// 3) `外观`：主题、材质/装饰条件子面板、独立配色、图标与字体排版。
pub(super) fn build_appearance_rows(
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
) -> Vec<Element<EditToolbarHit>> {
    let mut rows = vec![
        form_row(
            "主题风格",
            seg_full(
                &THEME_PRESETS,
                EditThemePreset::from_theme_id(&st.theme),
                EditToolbarHit::ThemePreset,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "表面材质",
            seg_full(
                &SURFACE_MODE_OPTIONS,
                st.surface_mode,
                EditToolbarHit::SurfaceMode,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "装饰开关",
            chips_wrap(vec![
                chip(
                    "细边框",
                    EditToolbarHit::TaskbarBorder,
                    st.taskbar_border,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "底部进度条",
                    EditToolbarHit::BottomProgressBar,
                    st.bottom_progress_bar,
                    false,
                    hov,
                    prs,
                    skin,
                ),
            ]),
            skin,
        ),
    ];

    match st.surface_mode {
        SurfaceMode::Transparent => {}
        SurfaceMode::Frosted => {
            rows.push(form_sub_panel(
                vec![
                    form_sub_row(
                        "磨砂色调",
                        seg_full(
                            &FROST_TINT_OPTIONS,
                            st.frost_tint,
                            EditToolbarHit::FrostTint,
                            hov,
                            prs,
                            skin,
                        ),
                        skin,
                    ),
                    form_sub_row(
                        "磨砂浓度",
                        slider_full(
                            EditToolbarHit::FrostStrength,
                            format!("{}%", st.frost_strength),
                            i32::from(st.frost_strength),
                            (0, 100),
                            hov,
                            prs,
                            pul,
                            skin,
                        ),
                        skin,
                    ),
                ],
                skin,
            ));
        }
        SurfaceMode::CoverBackdrop => {
            rows.push(form_sub_panel(
                vec![
                    form_sub_row(
                        "底纹流派",
                        seg_full(
                            &COVER_STYLE_OPTIONS,
                            st.blurred_cover_style,
                            EditToolbarHit::BlurredCoverStyle,
                            hov,
                            prs,
                            skin,
                        ),
                        skin,
                    ),
                    form_sub_row(
                        "底纹浓度",
                        slider_full(
                            EditToolbarHit::FrostStrength,
                            format!("{}%", st.frost_strength),
                            i32::from(st.frost_strength),
                            (0, 100),
                            hov,
                            prs,
                            pul,
                            skin,
                        ),
                        skin,
                    ),
                ],
                skin,
            ));
        }
    }

    rows.push(h_divider(skin));
    append_plugin_accent_rows(
        &mut rows,
        "独立配色",
        &st.media_bar_accent,
        EditToolbarHit::MediaBarAccentMode,
        EditToolbarHit::AccentSwatch,
        hov,
        prs,
        skin,
    );

    rows.push(form_row(
        "图标风格",
        seg_full(
            &ICON_PACK_PRESETS,
            EditIconPack::from_pack_id(&st.icon_pack),
            EditToolbarHit::IconPack,
            hov,
            prs,
            skin,
        ),
        skin,
    ));
    rows.push(form_row(
        "图标大小",
        slider_full(
            EditToolbarHit::ButtonIconSize,
            format!("{} DIP", st.button_icon_size_dip),
            i32::from(st.button_icon_size_dip),
            (14, 26),
            hov,
            prs,
            pul,
            skin,
        ),
        skin,
    ));

    let font_label = FONT_PRESETS[font_family_index(st.font_family.as_deref())].1;
    let weight_label = FONT_WEIGHT_PRESETS[font_weight_index(st.font_weight)].1;
    let font_pair = div()
        .flex_row()
        .items_center()
        .w_full()
        .gap(8.0)
        .child(cycle_full(
            font_label,
            EditToolbarHit::FontFamilyCycle,
            hov,
            prs,
            pul,
            skin,
        ))
        .child(
            text("字重")
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Medium)
                .color(skin.toolbar_label_foreground())
                .shrink_0(),
        )
        .child(cycle_full(
            weight_label,
            EditToolbarHit::FontWeightCycle,
            hov,
            prs,
            pul,
            skin,
        ));
    rows.push(form_row("字体排版", font_pair, skin));

    rows.push(form_row(
        "文字缩放",
        slider_full(
            EditToolbarHit::TextScale,
            format!("{}%", st.text_scale_percent),
            i32::from(st.text_scale_percent),
            (80, 130),
            hov,
            prs,
            pul,
            skin,
        ),
        skin,
    ));

    rows
}
