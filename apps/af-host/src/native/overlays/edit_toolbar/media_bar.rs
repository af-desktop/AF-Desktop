//! 媒体栏专属内联编辑条（纯净 `模块 / 布局 / 外观 / 交互`，已彻底剥离监控与计时器）。

use af_components::{Block, Layout as ComponentLayout, Mode, Surface as LayoutSurface, Unit};
use af_contract::settings::{CoverHoverMode, HoverControlsMode, SurfaceMode, TaskbarPlacementMode};
use af_render::{FontSystem, Rect as DipRect};
use af_skin::Skin;
use af_widgets::ui::{LayoutBounds, LayoutScene, div, h_divider};

use super::{
    EditToolbarHit, EditToolbarState,
    shell::{
        ChipStyle, TOOLBAR_CHIP_PADDING_X_DIP, TOOLBAR_SEGMENT_PADDING_X_DIP, build_action_button,
        build_chip, build_group_label, build_subtle_text_button, toolbar_v_divider,
    },
};

const PLACEMENT_OPTIONS: [(TaskbarPlacementMode, &str); 4] = [
    (TaskbarPlacementMode::Auto, "自动"),
    (TaskbarPlacementMode::Left, "左"),
    (TaskbarPlacementMode::CenterAdjacent, "中"),
    (TaskbarPlacementMode::Right, "右"),
];

const SURFACE_MODE_OPTIONS: [(SurfaceMode, &str); 2] = [
    (SurfaceMode::Transparent, "透明"),
    (SurfaceMode::Frosted, "磨砂"),
];

const HOVER_MODE_OPTIONS: [(HoverControlsMode, &str); 3] = [
    (HoverControlsMode::External, "栏外"),
    (HoverControlsMode::InlineBlur, "栏内"),
    (HoverControlsMode::Off, "关"),
];

const COVER_HOVER_OPTIONS: [(CoverHoverMode, &str); 3] = [
    (CoverHoverMode::Zoom, "放大"),
    (CoverHoverMode::Preview, "预览"),
    (CoverHoverMode::None, "无"),
];

/// 模块分组中当前编辑的媒体显示态（有媒体态 / 无媒体态独立配置主岛显示模块）。
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(in crate::native) enum EditModulesScope {
    #[default]
    HasMedia,
    NoMedia,
}

impl EditModulesScope {
    pub(in crate::native) const ALL: [Self; 2] = [Self::HasMedia, Self::NoMedia];

    pub(in crate::native) const fn label_zh(self) -> &'static str {
        match self {
            Self::HasMedia => "有媒体",
            Self::NoMedia => "无媒体",
        }
    }
}

/// 媒体栏编辑微工具条原地展开分组（默认 `None` 为极简单行主条）。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::native) enum EditToolbarGroup {
    Modules,
    Layout,
    Appearance,
    Interaction,
}

impl EditToolbarGroup {
    pub(in crate::native) const ALL: [Self; 4] = [
        Self::Modules,
        Self::Layout,
        Self::Appearance,
        Self::Interaction,
    ];

    pub(in crate::native) const fn label_zh(self) -> &'static str {
        match self {
            Self::Modules => "模块",
            Self::Layout => "布局",
            Self::Appearance => "外观",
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
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    let item_gap = skin.spacing.xs_dip;
    let group_gap = skin.spacing.sm_dip;
    let bounds = LayoutBounds::auto().at(origin[0], origin[1]);

    // 极简单行主条：[模块] [布局] [外观] [交互] | [更多设置…] [完成编辑]
    let mut group_tabs = div()
        .flex_row()
        .items_center()
        .gap(skin.spacing.xxs_dip)
        .shrink_0();
    for group in EditToolbarGroup::ALL {
        let hit = EditToolbarHit::Group(group);
        group_tabs = group_tabs.child(build_chip(
            group.label_zh(),
            hit,
            ChipStyle {
                active: state.active_group == Some(group),
                disabled: false,
                hovered: hovered == Some(hit),
                pressed: pressed == Some(hit),
                padding_x_dip: TOOLBAR_CHIP_PADDING_X_DIP,
            },
            skin,
        ));
    }

    let actions_group = div()
        .flex_row()
        .items_center()
        .gap(item_gap)
        .shrink_0()
        .child(build_subtle_text_button(
            "更多设置…",
            EditToolbarHit::MoreSettings,
            hovered == Some(EditToolbarHit::MoreSettings),
            pressed == Some(EditToolbarHit::MoreSettings),
            skin,
        ))
        .child(build_action_button(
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
        .child(toolbar_v_divider(skin, item_gap))
        .child(actions_group);

    let mut root = div()
        .flex_col()
        .gap(item_gap)
        .px(skin.spacing.md_dip)
        .py(skin.spacing.sm_dip)
        .child(main_row);

    if let Some(active_group) = state.active_group {
        let expanded_row = match active_group {
            EditToolbarGroup::Modules => {
                let mut scope_group = div()
                    .flex_row()
                    .items_center()
                    .gap(skin.spacing.xxs_dip)
                    .shrink_0();
                for scope in EditModulesScope::ALL {
                    let hit = EditToolbarHit::ModulesScope(scope);
                    scope_group = scope_group.child(build_chip(
                        scope.label_zh(),
                        hit,
                        ChipStyle {
                            active: state.modules_scope == scope,
                            disabled: false,
                            hovered: hovered == Some(hit),
                            pressed: pressed == Some(hit),
                            padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
                        },
                        skin,
                    ));
                }
                let mut units_group = div().flex_row().items_center().gap(item_gap).shrink_0();
                match state.modules_scope {
                    EditModulesScope::HasMedia => {
                        for &toggle in &EditUnitToggle::ALL {
                            let hit = EditToolbarHit::Toggle(toggle);
                            units_group = units_group.child(build_chip(
                                toggle.label_zh(),
                                hit,
                                ChipStyle {
                                    active: state.is_visible(toggle),
                                    disabled: !state.can_toggle(toggle),
                                    hovered: hovered == Some(hit),
                                    pressed: pressed == Some(hit),
                                    padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
                                },
                                skin,
                            ));
                        }
                    }
                    EditModulesScope::NoMedia => {
                        for &toggle in &EditUnitToggle::NO_MEDIA_ALL {
                            let hit = EditToolbarHit::NoMediaToggle(toggle);
                            units_group = units_group.child(build_chip(
                                toggle.label_zh(),
                                hit,
                                ChipStyle {
                                    active: state.is_no_media_visible(toggle),
                                    disabled: !state.can_toggle_no_media(toggle),
                                    hovered: hovered == Some(hit),
                                    pressed: pressed == Some(hit),
                                    padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
                                },
                                skin,
                            ));
                        }
                    }
                }
                div()
                    .flex_row()
                    .items_center()
                    .gap(item_gap)
                    .child(scope_group)
                    .child(toolbar_v_divider(skin, item_gap))
                    .child(units_group)
            }
            EditToolbarGroup::Layout => {
                let mut placement_group = div()
                    .flex_row()
                    .items_center()
                    .gap(skin.spacing.xxs_dip)
                    .shrink_0()
                    .child(build_group_label("对齐", skin));
                for (mode, label) in PLACEMENT_OPTIONS {
                    let hit = EditToolbarHit::Placement(mode);
                    placement_group = placement_group.child(build_chip(
                        label,
                        hit,
                        ChipStyle {
                            active: state.placement == mode,
                            disabled: false,
                            hovered: hovered == Some(hit),
                            pressed: pressed == Some(hit),
                            padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
                        },
                        skin,
                    ));
                }
                let auto_hit = EditToolbarHit::AutoWidth;
                div()
                    .flex_row()
                    .items_center()
                    .gap(group_gap)
                    .child(placement_group)
                    .child(build_chip(
                        "自动宽",
                        auto_hit,
                        ChipStyle {
                            active: state.auto_width,
                            disabled: false,
                            hovered: hovered == Some(auto_hit),
                            pressed: pressed == Some(auto_hit),
                            padding_x_dip: TOOLBAR_CHIP_PADDING_X_DIP,
                        },
                        skin,
                    ))
                    .child(toolbar_v_divider(skin, item_gap))
                    .child(build_subtle_text_button(
                        "恢复默认",
                        EditToolbarHit::ResetDefault,
                        hovered == Some(EditToolbarHit::ResetDefault),
                        pressed == Some(EditToolbarHit::ResetDefault),
                        skin,
                    ))
            }
            EditToolbarGroup::Appearance => {
                let mut surface_group = div()
                    .flex_row()
                    .items_center()
                    .gap(skin.spacing.xxs_dip)
                    .shrink_0()
                    .child(build_group_label("材质", skin));
                for (mode, label) in SURFACE_MODE_OPTIONS {
                    let hit = EditToolbarHit::SurfaceMode(mode);
                    surface_group = surface_group.child(build_chip(
                        label,
                        hit,
                        ChipStyle {
                            active: state.surface_mode == mode,
                            disabled: false,
                            hovered: hovered == Some(hit),
                            pressed: pressed == Some(hit),
                            padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
                        },
                        skin,
                    ));
                }
                let bg_hit = EditToolbarHit::BlurredCoverBackdrop;
                let border_hit = EditToolbarHit::TaskbarBorder;
                let bp_hit = EditToolbarHit::BottomProgressBar;
                div()
                    .flex_row()
                    .items_center()
                    .gap(item_gap)
                    .child(surface_group)
                    .child(toolbar_v_divider(skin, item_gap))
                    .child(build_chip(
                        "封面底纹",
                        bg_hit,
                        ChipStyle {
                            active: state.blurred_cover_backdrop,
                            disabled: false,
                            hovered: hovered == Some(bg_hit),
                            pressed: pressed == Some(bg_hit),
                            padding_x_dip: TOOLBAR_CHIP_PADDING_X_DIP,
                        },
                        skin,
                    ))
                    .child(build_chip(
                        "边框",
                        border_hit,
                        ChipStyle {
                            active: state.taskbar_border,
                            disabled: false,
                            hovered: hovered == Some(border_hit),
                            pressed: pressed == Some(border_hit),
                            padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
                        },
                        skin,
                    ))
                    .child(build_chip(
                        "底进度条",
                        bp_hit,
                        ChipStyle {
                            active: state.bottom_progress_bar,
                            disabled: false,
                            hovered: hovered == Some(bp_hit),
                            pressed: pressed == Some(bp_hit),
                            padding_x_dip: TOOLBAR_CHIP_PADDING_X_DIP,
                        },
                        skin,
                    ))
            }
            EditToolbarGroup::Interaction => {
                let mut hover_group = div()
                    .flex_row()
                    .items_center()
                    .gap(skin.spacing.xxs_dip)
                    .shrink_0()
                    .child(build_group_label("控制", skin));
                for (mode, label) in HOVER_MODE_OPTIONS {
                    let hit = EditToolbarHit::HoverMode(mode);
                    hover_group = hover_group.child(build_chip(
                        label,
                        hit,
                        ChipStyle {
                            active: state.hover_mode == mode,
                            disabled: false,
                            hovered: hovered == Some(hit),
                            pressed: pressed == Some(hit),
                            padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
                        },
                        skin,
                    ));
                }
                let mut cover_group = div()
                    .flex_row()
                    .items_center()
                    .gap(skin.spacing.xxs_dip)
                    .shrink_0()
                    .child(build_group_label("封面", skin));
                for (mode, label) in COVER_HOVER_OPTIONS {
                    let hit = EditToolbarHit::CoverHover(mode);
                    cover_group = cover_group.child(build_chip(
                        label,
                        hit,
                        ChipStyle {
                            active: state.cover_hover == mode,
                            disabled: false,
                            hovered: hovered == Some(hit),
                            pressed: pressed == Some(hit),
                            padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
                        },
                        skin,
                    ));
                }
                let tip_hit = EditToolbarHit::TooltipEnabled;
                div()
                    .flex_row()
                    .items_center()
                    .gap(group_gap)
                    .child(hover_group)
                    .child(toolbar_v_divider(skin, item_gap))
                    .child(cover_group)
                    .child(build_chip(
                        "提示",
                        tip_hit,
                        ChipStyle {
                            active: state.tooltip_enabled,
                            disabled: false,
                            hovered: hovered == Some(tip_hit),
                            pressed: pressed == Some(tip_hit),
                            padding_x_dip: TOOLBAR_SEGMENT_PADDING_X_DIP,
                        },
                        skin,
                    ))
            }
        };
        root = root.child(h_divider(skin)).child(expanded_row);
    }

    let scene = root.layout(fonts, skin, bounds);
    let rect = scene.root_rect();
    (rect, scene)
}
