//! 任务栏编辑态跟随微工具条（统一 `af_widgets::ui` + `backdrop.rs` + `SurfaceFrame`）。
//!
//! - 不抢焦点（`activatable: false, click_through: false`），不纳入 `WH_MOUSE_LL` 外点关闭矩形；
//! - 支持有媒体/无媒体双态布局切换、对齐与自动宽开关、按当前态一键显隐核心模块（至少保留 1 个可见单元）、
//!   高频外观/交互快捷开关、恢复默认与完成编辑；
//! - 接入 `PopupMotion` 轻量开合微动效，全量样式派生自 `af-skin` Token，零硬编码字号/字重/色值。

use std::time::{Duration, Instant};

use af_components::{Block, Layout as ComponentLayout, Mode, Surface as LayoutSurface, Unit};
use af_contract::settings::{CoverHoverMode, HoverControlsMode, SurfaceMode, TaskbarPlacementMode};
use af_render::{FontSystem, Frame, Rect as DipRect};
use af_skin::{FontWeight, Skin, TextSize};
use af_widgets::ui::{
    Element, HitEvent, HitMap, LayoutBounds, LayoutScene, PointerInput, div, h_divider, text,
    v_divider,
};
use windows::{
    Win32::{Foundation::RECT, UI::Input::KeyboardAndMouse::VK_ESCAPE},
    core::w,
};

use super::surface::{
    AnchorAlign, OverlayGpuShared, OverlayInputEvent, OverlayWindow, OverlayWindowOptions,
    PopupAnchor, PopupMotion, PopupPlacement, PresentOutcome, TaskbarEdge, compute_popup_rect,
    draw_overlay_surface_padded, draw_with_popup_opacity, offset_rect, popup_motion_policy,
    slide_offset_for_placement,
};

const TOOLBAR_EDGE_GAP_DIP: f32 = 6.0;
const TOOLBAR_VIEWPORT_MARGIN_DIP: f32 = 8.0;
const TOOLBAR_BUTTON_HEIGHT_DIP: f32 = 24.0;
const TOOLBAR_CHIP_PADDING_X_DIP: f32 = 8.0;
const TOOLBAR_SEGMENT_PADDING_X_DIP: f32 = 6.0;
const BORDER_WIDTH_DIP: f32 = 1.0;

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

/// 任务栏编辑微工具条原地展开分组（默认 `None` 为极简单行主条）。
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
    Metrics,
    QuickLaunch,
    Timer,
    Playback,
    AppVolume,
    InputDevice,
    OutputDevice,
    Queue,
}

impl EditUnitToggle {
    pub(in crate::native) const COUNT: usize = 12;

    pub(in crate::native) const ALL: [Self; Self::COUNT] = [
        Self::Cover,
        Self::TrackText,
        Self::Lyrics,
        Self::Spectrum,
        Self::Metrics,
        Self::QuickLaunch,
        Self::Timer,
        Self::Playback,
        Self::AppVolume,
        Self::InputDevice,
        Self::OutputDevice,
        Self::Queue,
    ];

    /// 无媒体态下允许在媒体控制主岛中独立勾选显示的模块。
    pub(in crate::native) const NO_MEDIA_ALL: [Self; 6] = [
        Self::QuickLaunch,
        Self::Metrics,
        Self::AppVolume,
        Self::InputDevice,
        Self::OutputDevice,
        Self::Timer,
    ];

    pub(in crate::native) const fn label_zh(self) -> &'static str {
        match self {
            Self::Cover => "封面",
            Self::TrackText => "曲目",
            Self::Lyrics => "歌词",
            Self::Spectrum => "频谱",
            Self::Metrics => "监控",
            Self::QuickLaunch => "快启",
            Self::Timer => "计时",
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
            Self::Metrics => &[Unit::Metrics],
            Self::QuickLaunch => &[Unit::QuickLaunch],
            Self::Timer => &[Unit::Timer],
            Self::Playback => &[Unit::Playback],
            Self::AppVolume => &[Unit::AppVolume],
            Self::InputDevice => &[Unit::InputDevice],
            Self::OutputDevice => &[Unit::OutputDevice],
            Self::Queue => &[Unit::Queue],
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Cover => 0,
            Self::TrackText => 1,
            Self::Lyrics => 2,
            Self::Spectrum => 3,
            Self::Metrics => 4,
            Self::QuickLaunch => 5,
            Self::Timer => 6,
            Self::Playback => 7,
            Self::AppVolume => 8,
            Self::InputDevice => 9,
            Self::OutputDevice => 10,
            Self::Queue => 11,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum EditToolbarHit {
    Group(EditToolbarGroup),
    ModulesScope(EditModulesScope),
    Placement(TaskbarPlacementMode),
    AutoWidth,
    Toggle(EditUnitToggle),
    NoMediaToggle(EditUnitToggle),
    SurfaceMode(SurfaceMode),
    BlurredCoverBackdrop,
    TaskbarBorder,
    BottomProgressBar,
    HoverMode(HoverControlsMode),
    CoverHover(CoverHoverMode),
    TooltipEnabled,
    ResetDefault,
    MoreSettings,
    Done,
}

impl std::hash::Hash for EditToolbarHit {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match *self {
            Self::Group(group) => group.hash(state),
            Self::ModulesScope(scope) => scope.hash(state),
            Self::Placement(mode) => {
                let tag: u8 = match mode {
                    TaskbarPlacementMode::Auto => 0,
                    TaskbarPlacementMode::Left => 1,
                    TaskbarPlacementMode::CenterAdjacent => 2,
                    TaskbarPlacementMode::Right => 3,
                };
                tag.hash(state);
            }
            Self::SurfaceMode(mode) => {
                let tag: u8 = match mode {
                    SurfaceMode::Transparent => 0,
                    SurfaceMode::Frosted => 1,
                };
                tag.hash(state);
            }
            Self::HoverMode(mode) => {
                let tag: u8 = match mode {
                    HoverControlsMode::External => 0,
                    HoverControlsMode::InlineBlur => 1,
                    HoverControlsMode::Off => 2,
                };
                tag.hash(state);
            }
            Self::CoverHover(mode) => {
                let tag: u8 = match mode {
                    CoverHoverMode::Off => 0,
                    CoverHoverMode::None => 1,
                    CoverHoverMode::Zoom => 2,
                    CoverHoverMode::Preview => 3,
                };
                tag.hash(state);
            }
            Self::AutoWidth
            | Self::BlurredCoverBackdrop
            | Self::TaskbarBorder
            | Self::BottomProgressBar
            | Self::TooltipEnabled
            | Self::ResetDefault
            | Self::MoreSettings
            | Self::Done => {}
            Self::Toggle(u) | Self::NoMediaToggle(u) => u.hash(state),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum EditToolbarAction {
    SetPlacement(TaskbarPlacementMode),
    ToggleAutoWidth,
    ToggleUnit(EditUnitToggle),
    ToggleNoMediaUnit(EditUnitToggle),
    SetSurfaceMode(SurfaceMode),
    ToggleBlurredCoverBackdrop,
    ToggleTaskbarBorder,
    ToggleBottomProgressBar,
    SetHoverControlsMode(HoverControlsMode),
    SetCoverHoverMode(CoverHoverMode),
    ToggleTooltipEnabled,
    ResetDefault,
    OpenMoreSettings,
    Done,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) struct EditToolbarState {
    pub active_group: Option<EditToolbarGroup>,
    pub modules_scope: EditModulesScope,
    pub visible: [bool; EditUnitToggle::COUNT],
    pub can_disable: [bool; EditUnitToggle::COUNT],
    pub no_media_visible: [bool; EditUnitToggle::COUNT],
    pub no_media_can_disable: [bool; EditUnitToggle::COUNT],
    pub placement: TaskbarPlacementMode,
    pub auto_width: bool,
    pub surface_mode: SurfaceMode,
    pub blurred_cover_backdrop: bool,
    pub taskbar_border: bool,
    pub bottom_progress_bar: bool,
    pub hover_mode: HoverControlsMode,
    pub cover_hover: CoverHoverMode,
    pub tooltip_enabled: bool,
    /// 拖拽/调宽期间非空时收起为轻量数值 HUD 胶囊（如 `"380 DIP"`）。
    pub drag_hud: Option<String>,
    /// 仅编辑任务栏计时器岛位置时收起为极简计时器位置条，不展示媒体栏专属分组。
    pub timer_only: bool,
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
        let mut visible = [false; EditUnitToggle::COUNT];
        let mut can_disable = [true; EditUnitToggle::COUNT];
        let mut no_media_visible = [false; EditUnitToggle::COUNT];
        let mut no_media_can_disable = [true; EditUnitToggle::COUNT];
        no_media_visible[EditUnitToggle::QuickLaunch.index()] = true;
        no_media_can_disable[EditUnitToggle::QuickLaunch.index()] = false;
        let LayoutSurface::Taskbar { islands } = &layout.surface else {
            return Self {
                active_group: None,
                modules_scope: EditModulesScope::HasMedia,
                visible,
                can_disable,
                no_media_visible,
                no_media_can_disable,
                placement,
                auto_width,
                surface_mode,
                blurred_cover_backdrop: false,
                taskbar_border: false,
                bottom_progress_bar: false,
                hover_mode,
                cover_hover: CoverHoverMode::Zoom,
                tooltip_enabled: true,
                drag_hud,
                timer_only: false,
            };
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
            // 若关闭该分组会导致整栏无任何可见单元，则禁用关闭操作，保证 Layout::validate 不变量。
            can_disable[idx] = !visible[idx] || all_visible_count > matching_visible;
        }

        Self {
            active_group: None,
            modules_scope: EditModulesScope::HasMedia,
            visible,
            can_disable,
            no_media_visible,
            no_media_can_disable,
            placement,
            auto_width,
            surface_mode,
            blurred_cover_backdrop: false,
            taskbar_border: false,
            bottom_progress_bar: false,
            hover_mode,
            cover_hover: CoverHoverMode::Zoom,
            tooltip_enabled: true,
            drag_hud,
            timer_only: false,
        }
    }

    pub(in crate::native) fn with_no_media_units(mut self, units: &[Unit]) -> Self {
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
        self.no_media_visible = no_media_visible;
        self.no_media_can_disable = no_media_can_disable;
        self
    }

    pub(in crate::native) fn with_extra_prefs(
        mut self,
        blurred_cover_backdrop: bool,
        taskbar_border: bool,
        bottom_progress_bar: bool,
        cover_hover: CoverHoverMode,
        tooltip_enabled: bool,
    ) -> Self {
        self.blurred_cover_backdrop = blurred_cover_backdrop;
        self.taskbar_border = taskbar_border;
        self.bottom_progress_bar = bottom_progress_bar;
        self.cover_hover = match cover_hover {
            CoverHoverMode::Off => CoverHoverMode::Zoom,
            other => other,
        };
        self.tooltip_enabled = tooltip_enabled;
        self
    }

    pub(in crate::native) const fn with_active_group(
        mut self,
        group: Option<EditToolbarGroup>,
    ) -> Self {
        self.active_group = group;
        self
    }

    pub(in crate::native) const fn with_timer_only(mut self, timer_only: bool) -> Self {
        self.timer_only = timer_only;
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

/// 切换任务栏布局中的某个核心单元分组；保护至少保留 1 个可见块。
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

#[derive(Clone, Copy)]
struct ChipStyle {
    active: bool,
    disabled: bool,
    hovered: bool,
    pressed: bool,
    padding_x_dip: f32,
}

fn build_chip(
    label: &'static str,
    hit: EditToolbarHit,
    style: ChipStyle,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let colors =
        skin.toolbar_chip_colors(style.active, style.disabled, style.hovered, style.pressed);
    let mut node = div()
        .flex_row()
        .h(TOOLBAR_BUTTON_HEIGHT_DIP)
        .px(style.padding_x_dip)
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .border(BORDER_WIDTH_DIP, colors.border)
        .bg(colors.bg)
        .shrink_0();
    if !style.disabled {
        node = node.hit_id(hit);
    }
    node.child(
        text(label)
            .text_role(TextSize::PopoverCaption)
            .weight(if style.active {
                FontWeight::Medium
            } else {
                FontWeight::Regular
            })
            .color(colors.fg),
    )
}

fn toolbar_v_divider(skin: &Skin, gap: f32) -> Element<EditToolbarHit> {
    div()
        .h(TOOLBAR_BUTTON_HEIGHT_DIP - gap)
        .px(skin.spacing.xxs_dip)
        .py(skin.spacing.xxs_dip)
        .shrink_0()
        .child(v_divider(skin))
}

fn build_group_label(label: &'static str, skin: &Skin) -> Element<EditToolbarHit> {
    text(label)
        .text_role(TextSize::PopoverCaption)
        .weight(FontWeight::Medium)
        .color(skin.colors.foreground)
}

fn build_subtle_text_button(
    label: &'static str,
    hit: EditToolbarHit,
    hovered: bool,
    pressed: bool,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let colors = skin.toolbar_chip_colors(false, false, hovered, pressed);
    div()
        .flex_row()
        .h(TOOLBAR_BUTTON_HEIGHT_DIP)
        .px(TOOLBAR_CHIP_PADDING_X_DIP)
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .border(BORDER_WIDTH_DIP, colors.border)
        .bg(colors.bg)
        .shrink_0()
        .hit_id(hit)
        .child(
            text(label)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Regular)
                .color(colors.fg),
        )
}

fn build_action_button(
    label: &'static str,
    hit: EditToolbarHit,
    hovered: bool,
    pressed: bool,
    skin: &Skin,
) -> Element<EditToolbarHit> {
    let colors = skin.toolbar_primary_action_colors(hovered, pressed);
    div()
        .flex_row()
        .h(TOOLBAR_BUTTON_HEIGHT_DIP)
        .px(TOOLBAR_CHIP_PADDING_X_DIP + 2.0)
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .border(BORDER_WIDTH_DIP, colors.border)
        .bg(colors.bg)
        .shrink_0()
        .hit_id(hit)
        .child(
            text(label)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Semibold)
                .color(colors.fg),
        )
}

pub(in crate::native) fn build_edit_toolbar_scene(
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

    // 拖拽/调宽期间收起为轻量单行数值 HUD 胶囊，避免遮挡任务栏。
    if let Some(hud) = state.drag_hud.as_deref().filter(|s| !s.is_empty()) {
        let color = if hud.contains("不可") {
            skin.colors.danger
        } else {
            skin.colors.foreground
        };
        let root = div()
            .flex_row()
            .items_center()
            .justify_center()
            .min_h(TOOLBAR_BUTTON_HEIGHT_DIP + skin.spacing.xs_dip)
            .px(skin.spacing.md_dip)
            .py(skin.spacing.xs_dip)
            .child(
                text(hud)
                    .text_role(TextSize::PopoverCaption)
                    .weight(FontWeight::Semibold)
                    .color(color),
            );
        let scene = root.layout(fonts, skin, bounds);
        let rect = scene.root_rect();
        return (rect, scene);
    }

    // 任务栏计时器岛对象级局部编辑：仅渲染极简计时器位置编辑条，不展示媒体栏专属分组。
    if state.timer_only {
        let timer_label = text("计时器位置")
            .text_role(TextSize::PopoverCaption)
            .weight(FontWeight::Medium)
            .color(skin.colors.foreground);
        let actions_group = div()
            .flex_row()
            .items_center()
            .gap(item_gap)
            .shrink_0()
            .child(build_subtle_text_button(
                "恢复默认",
                EditToolbarHit::ResetDefault,
                hovered == Some(EditToolbarHit::ResetDefault),
                pressed == Some(EditToolbarHit::ResetDefault),
                skin,
            ))
            .child(build_action_button(
                "完成",
                EditToolbarHit::Done,
                hovered == Some(EditToolbarHit::Done),
                pressed == Some(EditToolbarHit::Done),
                skin,
            ));
        let root = div()
            .flex_row()
            .items_center()
            .gap(group_gap)
            .px(skin.spacing.md_dip)
            .py(skin.spacing.sm_dip)
            .child(timer_label)
            .child(toolbar_v_divider(skin, item_gap))
            .child(actions_group);
        let scene = root.layout(fonts, skin, bounds);
        let rect = scene.root_rect();
        return (rect, scene);
    }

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

    // 按当前激活分组在原地展开 4~6 项高频配置，不堆叠两排大面板也不弹窗套弹窗。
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

pub(in crate::native) fn draw_edit_toolbar_into<'a>(
    frame: &mut Frame<'a>,
    bounds: DipRect,
    scene: &'a LayoutScene<EditToolbarHit>,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    let _ = draw_overlay_surface_padded(
        frame,
        bounds,
        skin.radius.card_dip,
        0.0,
        skin,
        backdrop_active,
        overlay_opacity,
    );
    scene.paint(frame, skin);
}

pub(in crate::native) struct EditToolbarOverlay {
    window: OverlayWindow,
    motion: PopupMotion,
    active_group: Option<EditToolbarGroup>,
    modules_scope: EditModulesScope,
    base_rect: RECT,
    last_motion_opacity: f32,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    hits: HitMap<EditToolbarHit>,
    events: Vec<OverlayInputEvent>,
    dirty: bool,
    present_retry_after: Option<Instant>,
    last_state: Option<EditToolbarState>,
    last_anchor_rect: RECT,
    last_taskbar_rect: RECT,
    last_work_area: RECT,
    last_edge: Option<TaskbarEdge>,
    last_dpi: u32,
    last_skin: Option<Skin>,
    last_opacity: f32,
    system_appearance_changed: bool,
}

impl Default for EditToolbarOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl EditToolbarOverlay {
    pub(in crate::native) fn new() -> Self {
        Self {
            window: OverlayWindow::new(),
            motion: PopupMotion::new(popup_motion_policy()),
            active_group: None,
            modules_scope: EditModulesScope::HasMedia,
            base_rect: RECT::default(),
            last_motion_opacity: 0.0,
            hovered: None,
            pressed: None,
            hits: HitMap::default(),
            events: Vec::new(),
            dirty: false,
            present_retry_after: None,
            last_state: None,
            last_anchor_rect: RECT::default(),
            last_taskbar_rect: RECT::default(),
            last_work_area: RECT::default(),
            last_edge: None,
            last_dpi: 0,
            last_skin: None,
            last_opacity: -1.0,
            system_appearance_changed: false,
        }
    }

    pub(in crate::native) fn wants_tick(&self) -> bool {
        self.present_retry_after
            .is_none_or(|until| Instant::now() >= until)
            && (self.dirty || self.motion.is_animating())
            && (self.window.is_visible() || self.window.hwnd().is_some())
    }

    pub(in crate::native) fn window_rect(&self) -> Option<RECT> {
        (self.window.is_visible() && !self.motion.is_closing()).then(|| self.window.rect())
    }

    pub(in crate::native) fn take_system_appearance_changed(&mut self) -> bool {
        std::mem::take(&mut self.system_appearance_changed)
    }

    pub(in crate::native) fn hide(&mut self) {
        self.motion.reset_hidden();
        self.active_group = None;
        self.modules_scope = EditModulesScope::HasMedia;
        self.base_rect = RECT::default();
        self.last_motion_opacity = 0.0;
        self.hovered = None;
        self.pressed = None;
        self.hits = HitMap::default();
        self.dirty = false;
        self.present_retry_after = None;
        self.last_state = None;
        self.last_edge = None;
        self.window.hide();
    }

    pub(in crate::native) fn destroy(&mut self) {
        self.motion.reset_hidden();
        self.active_group = None;
        self.modules_scope = EditModulesScope::HasMedia;
        self.base_rect = RECT::default();
        self.last_motion_opacity = 0.0;
        self.hovered = None;
        self.pressed = None;
        self.hits = HitMap::default();
        self.dirty = false;
        self.present_retry_after = None;
        self.last_state = None;
        self.last_edge = None;
        self.window.destroy();
    }

    pub(in crate::native) fn trim_hidden(&mut self, now: Instant, max_idle: Duration) {
        self.window.maybe_destroy_if_hidden(now, max_idle);
    }

    /// 消费微工具条窗口输入、悬停/按压状态与系统外观变化事件，返回本帧产生的动作列表（不做渲染提交）。
    pub(in crate::native) fn poll_actions(&mut self) -> Vec<EditToolbarAction> {
        let mut actions = Vec::new();
        let mut events = std::mem::take(&mut self.events);
        self.window.drain_events(&mut events);
        for ev in events.drain(..) {
            match ev {
                OverlayInputEvent::PointerMove(pt) => {
                    let next_hover = match self.hits.dispatch(PointerInput::Move(pt)) {
                        Some(HitEvent::Hover { id, .. }) => Some(id),
                        _ => None,
                    };
                    if self.hovered != next_hover {
                        self.hovered = next_hover;
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::PointerLeave => {
                    if self.hovered.take().is_some() {
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::MouseDown(pt) => {
                    if let Some(HitEvent::Press { id, .. }) =
                        self.hits.dispatch(PointerInput::LeftDown(pt))
                    {
                        self.pressed = Some(id);
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::MouseUp(pt) => {
                    let was_pressed = self.pressed.take();
                    if was_pressed.is_some() {
                        self.dirty = true;
                    }
                    if let Some(HitEvent::Click { id, .. }) =
                        self.hits.dispatch(PointerInput::LeftUp(pt))
                        && Some(id) == was_pressed
                    {
                        match id {
                            EditToolbarHit::Group(group) => {
                                self.active_group = if self.active_group == Some(group) {
                                    None
                                } else {
                                    Some(group)
                                };
                                self.dirty = true;
                            }
                            EditToolbarHit::ModulesScope(scope) => {
                                if self.modules_scope != scope {
                                    self.modules_scope = scope;
                                    self.dirty = true;
                                }
                            }
                            EditToolbarHit::Placement(mode) => {
                                actions.push(EditToolbarAction::SetPlacement(mode));
                            }
                            EditToolbarHit::AutoWidth => {
                                actions.push(EditToolbarAction::ToggleAutoWidth);
                            }
                            EditToolbarHit::Toggle(toggle) => {
                                actions.push(EditToolbarAction::ToggleUnit(toggle));
                            }
                            EditToolbarHit::NoMediaToggle(toggle) => {
                                actions.push(EditToolbarAction::ToggleNoMediaUnit(toggle));
                            }
                            EditToolbarHit::SurfaceMode(mode) => {
                                actions.push(EditToolbarAction::SetSurfaceMode(mode));
                            }
                            EditToolbarHit::BlurredCoverBackdrop => {
                                actions.push(EditToolbarAction::ToggleBlurredCoverBackdrop);
                            }
                            EditToolbarHit::TaskbarBorder => {
                                actions.push(EditToolbarAction::ToggleTaskbarBorder);
                            }
                            EditToolbarHit::BottomProgressBar => {
                                actions.push(EditToolbarAction::ToggleBottomProgressBar);
                            }
                            EditToolbarHit::HoverMode(mode) => {
                                actions.push(EditToolbarAction::SetHoverControlsMode(mode));
                            }
                            EditToolbarHit::CoverHover(mode) => {
                                actions.push(EditToolbarAction::SetCoverHoverMode(mode));
                            }
                            EditToolbarHit::TooltipEnabled => {
                                actions.push(EditToolbarAction::ToggleTooltipEnabled);
                            }
                            EditToolbarHit::ResetDefault => {
                                actions.push(EditToolbarAction::ResetDefault);
                            }
                            EditToolbarHit::MoreSettings => {
                                actions.push(EditToolbarAction::OpenMoreSettings);
                            }
                            EditToolbarHit::Done => {
                                actions.push(EditToolbarAction::Done);
                            }
                        }
                    }
                }
                OverlayInputEvent::KeyDown(vk) => {
                    if vk == VK_ESCAPE.0 {
                        actions.push(EditToolbarAction::Done);
                    }
                }
                OverlayInputEvent::CaptureLost => {
                    if self.pressed.take().is_some() {
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::SettingsChanged => {
                    self.window.invalidate_backdrop();
                    self.system_appearance_changed = true;
                    self.dirty = true;
                }
                OverlayInputEvent::DpiChanged(_) | OverlayInputEvent::Paint => {
                    self.dirty = true;
                }
                OverlayInputEvent::CloseRequested | OverlayInputEvent::Destroyed => {
                    self.hide();
                    actions.push(EditToolbarAction::Done);
                    break;
                }
                OverlayInputEvent::RightUp(_)
                | OverlayInputEvent::Wheel { .. }
                | OverlayInputEvent::Deactivated(_) => {}
            }
        }
        self.events = events;
        actions
    }

    /// 推进微工具条退场动画并在完成后隐藏窗口。
    pub(in crate::native) fn close_step(
        &mut self,
        gpu: &mut OverlayGpuShared,
        fonts: &mut FontSystem,
    ) {
        if !self.window.is_visible() {
            if self.dirty || !self.motion.is_hidden() {
                self.hide();
            }
            return;
        }
        let now = Instant::now();
        if self.present_retry_after.is_some_and(|until| now < until) {
            return;
        }
        self.motion.set_policy(popup_motion_policy());
        if !self.motion.is_closing() {
            self.hovered = None;
            self.pressed = None;
            self.hits = HitMap::default();
            self.motion.close_at(now);
        }
        let (motion_opacity, animating) = self.motion.step(now);
        if self.motion.is_hidden() || motion_opacity <= 0.001 {
            self.hide();
            return;
        }
        let (Some(closing_state), Some(closing_skin), Some(closing_edge)) = (
            self.last_state.clone(),
            self.last_skin.clone(),
            self.last_edge,
        ) else {
            self.hide();
            return;
        };
        let effective_dpi = self.last_dpi.max(96);
        let scale = effective_dpi as f32 / 96.0;
        let (rect, scene) =
            build_edit_toolbar_scene([0.0, 0.0], &closing_state, None, None, &closing_skin, fonts);
        let w_px = (rect.w * scale).round().max(1.0) as i32;
        let h_px = (rect.h * scale).round().max(1.0) as i32;
        let placement = PopupPlacement {
            trigger_rect: self.last_anchor_rect,
            taskbar_rect: self.last_taskbar_rect,
            edge: closing_edge,
            align: AnchorAlign::Center,
        };
        let offset_px = self
            .motion
            .slide_offset_px(self.motion.current_slide_dip(), scale);
        let (dx, dy) = slide_offset_for_placement(
            Some(placement),
            self.base_rect,
            self.last_anchor_rect.top,
            offset_px,
        );
        let draw_rect = offset_rect(self.base_rect, dx, dy);
        self.window.prepare_surface(gpu, w_px, h_px, effective_dpi);
        let backdrop_active = self.window.backdrop_active();
        let mut frame = Frame::new(effective_dpi, Duration::ZERO);
        draw_with_popup_opacity(&mut frame, rect, motion_opacity, |f| {
            draw_edit_toolbar_into(
                f,
                rect,
                &scene,
                &closing_skin,
                backdrop_active,
                self.last_opacity.max(0.0),
            );
        });
        match self.window.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.present_retry_after = None;
                self.window.apply_bounds(draw_rect);
                self.last_motion_opacity = motion_opacity;
                self.dirty = animating;
            }
            Ok(PresentOutcome::Occluded | PresentOutcome::RetryLater) | Err(_) => {
                self.present_retry_after = Some(now + Duration::from_millis(120));
                self.dirty = true;
            }
        }
    }

    /// 仅做微工具条布局锚定、开合微动效推进、脏检与渲染呈现
    /// （先重配表面与提交新帧，再同步窗口几何与显隐防拉伸闪烁）。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::native) fn sync_present(
        &mut self,
        gpu: &mut OverlayGpuShared,
        mut state: EditToolbarState,
        trigger_rect: RECT,
        taskbar_rect: RECT,
        work_area: RECT,
        edge: TaskbarEdge,
        dpi: u32,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) {
        state.active_group = if state.timer_only {
            None
        } else {
            self.active_group
        };
        state.modules_scope = self.modules_scope;
        let now = Instant::now();
        if self.present_retry_after.is_some_and(|until| now < until) {
            return;
        }
        self.motion.set_policy(popup_motion_policy());

        let options = OverlayWindowOptions {
            activatable: false,
            click_through: false,
            topmost: true,
        };
        if !self
            .window
            .ensure_ready(gpu, options, w!("AFD Edit Toolbar"))
        {
            return;
        }

        if self.motion.is_hidden() || self.motion.is_closing() {
            self.motion.open_at(now);
        }
        let (motion_opacity, animating) = self.motion.step(now);

        let effective_dpi = dpi.max(96);
        let prev_backdrop = self.window.backdrop_active();
        let next_backdrop = self
            .window
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        let backdrop_changed = next_backdrop != prev_backdrop;
        let motion_changed = animating || (self.last_motion_opacity - motion_opacity).abs() > 1e-4;
        let needs_redraw = self.dirty
            || !self.window.is_visible()
            || backdrop_changed
            || motion_changed
            || self.last_state.as_ref() != Some(&state)
            || self.last_anchor_rect != trigger_rect
            || self.last_taskbar_rect != taskbar_rect
            || self.last_work_area != work_area
            || self.last_edge != Some(edge)
            || self.last_dpi != effective_dpi
            || self.last_skin.as_ref() != Some(skin)
            || (self.last_opacity - overlay_opacity).abs() > f32::EPSILON;

        if !needs_redraw {
            return;
        }

        let (rect, scene) =
            build_edit_toolbar_scene([0.0, 0.0], &state, self.hovered, self.pressed, skin, fonts);
        let scale = effective_dpi as f32 / 96.0;
        let w_px = (rect.w * scale).round().max(1.0) as i32;
        let h_px = (rect.h * scale).round().max(1.0) as i32;
        let gap_px = (TOOLBAR_EDGE_GAP_DIP * scale).round() as i32;
        let margin_px = (TOOLBAR_VIEWPORT_MARGIN_DIP * scale).round() as i32;
        let placement = PopupPlacement {
            trigger_rect,
            taskbar_rect,
            edge,
            align: AnchorAlign::Center,
        };
        let popup_rect = compute_popup_rect(
            PopupAnchor::TaskbarEdge { placement, gap_px },
            w_px,
            h_px,
            work_area,
            margin_px,
        );
        let offset_px = self
            .motion
            .slide_offset_px(self.motion.current_slide_dip(), scale);
        let (dx, dy) =
            slide_offset_for_placement(Some(placement), popup_rect, trigger_rect.top, offset_px);
        let draw_rect = offset_rect(popup_rect, dx, dy);

        // 先按新尺寸重配交换链并提交渲染帧，确认 `Presented` 后再更新窗口几何与显隐，消除先拉伸旧帧或闪黑。
        self.window.prepare_surface(gpu, w_px, h_px, effective_dpi);

        let backdrop_active = self.window.backdrop_active();
        let mut frame = Frame::new(effective_dpi, Duration::ZERO);
        draw_with_popup_opacity(&mut frame, rect, motion_opacity, |f| {
            draw_edit_toolbar_into(f, rect, &scene, skin, backdrop_active, overlay_opacity);
        });
        match self.window.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.present_retry_after = None;
                self.window.apply_bounds(draw_rect);
                self.window.show_no_activate();
                self.hits = scene.into_hit_map();
                self.base_rect = popup_rect;
                self.last_motion_opacity = motion_opacity;
                self.dirty = animating;
                self.last_state = Some(state);
                self.last_anchor_rect = trigger_rect;
                self.last_taskbar_rect = taskbar_rect;
                self.last_work_area = work_area;
                self.last_edge = Some(edge);
                self.last_dpi = effective_dpi;
                self.last_skin = Some(skin.clone());
                self.last_opacity = overlay_opacity;
            }
            Ok(PresentOutcome::Occluded | PresentOutcome::RetryLater) | Err(_) => {
                self.present_retry_after = Some(now + Duration::from_millis(120));
                self.dirty = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_components::PresetId;
    use af_motion::MotionPolicy;

    #[test]
    fn toggle_updates_layout_and_protects_last_visible_unit() {
        let mut layout = PresetId::MediaBar.materialize();
        let initial = EditToolbarState::from_layout(&layout);
        assert!(initial.is_visible(EditUnitToggle::Cover));
        assert!(initial.is_visible(EditUnitToggle::TrackText));
        assert!(!initial.is_visible(EditUnitToggle::Playback));
        assert!(!initial.is_visible(EditUnitToggle::AppVolume));
        assert!(!initial.is_visible(EditUnitToggle::Queue));

        // 开启常驻快捷按钮（播控/音量/队列）并验证校验通过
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

        // 隐藏封面成功，且校验通过。
        assert!(apply_unit_toggle(&mut layout, EditUnitToggle::Cover));
        let after_hide = EditToolbarState::from_layout(&layout);
        assert!(!after_hide.is_visible(EditUnitToggle::Cover));
        assert_eq!(layout.validate(None), Ok(()));

        // 重新打开封面，随后逐个关闭其余分组直到仅剩封面。
        assert!(apply_unit_toggle(&mut layout, EditUnitToggle::Cover));
        for toggle in [
            EditUnitToggle::TrackText,
            EditUnitToggle::Lyrics,
            EditUnitToggle::Spectrum,
            EditUnitToggle::Metrics,
            EditUnitToggle::QuickLaunch,
        ] {
            if EditToolbarState::from_layout(&layout).is_visible(toggle) {
                assert!(apply_unit_toggle(&mut layout, toggle));
            }
        }
        let single = EditToolbarState::from_layout(&layout);
        assert!(single.is_visible(EditUnitToggle::Cover));
        assert!(!single.can_toggle(EditUnitToggle::Cover));
        assert!(!apply_unit_toggle(&mut layout, EditUnitToggle::Cover));
        assert_eq!(layout.validate(None), Ok(()));
    }

    fn assert_no_hit_overlap(entries: &[(EditToolbarHit, DipRect)]) {
        for (i, (id_a, rect_a)) in entries.iter().enumerate() {
            for (id_b, rect_b) in &entries[i + 1..] {
                let overlap_x = rect_a.x < rect_b.x + rect_b.w && rect_a.x + rect_a.w > rect_b.x;
                let overlap_y = rect_a.y < rect_b.y + rect_b.h && rect_a.y + rect_a.h > rect_b.y;
                assert!(
                    !(overlap_x && overlap_y),
                    "overlapping toolbar hit rects: {id_a:?} vs {id_b:?}"
                );
            }
        }
    }

    #[test]
    fn scene_collapses_to_single_row_and_expands_one_group_in_place_without_overlap() {
        let skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();

        // 默认收起：极简单行主条（4 分组 + 更多设置 + 完成编辑 = 6 个热区）
        let media_layout = PresetId::MediaBar.materialize();
        let collapsed_state = EditToolbarState::from_layout(&media_layout);
        let (collapsed_rect, collapsed_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &collapsed_state, None, None, &skin, &mut fonts);
        assert!(
            collapsed_rect.h < TOOLBAR_BUTTON_HEIGHT_DIP * 2.0,
            "default edit toolbar must stay a sleek single row, got h={}",
            collapsed_rect.h
        );
        assert_eq!(collapsed_scene.hit_map().entries().len(), 6);
        assert_no_hit_overlap(collapsed_scene.hit_map().entries());

        // 依次按组原地展开：仅增加当前激活分组的高频项，无热区重叠。
        // Modules 分组包含 [有媒体/无媒体] 双态切换（2 个命中区）+ 当前态模块按钮。
        let expected_counts = [
            (EditToolbarGroup::Modules, 6 + 2 + EditUnitToggle::COUNT),
            (EditToolbarGroup::Layout, 6 + 4 + 1 + 1),
            (EditToolbarGroup::Appearance, 6 + 2 + 3),
            (EditToolbarGroup::Interaction, 6 + 3 + 3 + 1),
        ];
        for (group, expected_len) in expected_counts {
            let expanded_state = collapsed_state.clone().with_active_group(Some(group));
            let (rect, scene) = build_edit_toolbar_scene(
                [0.0, 0.0],
                &expanded_state,
                None,
                None,
                &skin,
                &mut fonts,
            );
            assert!(rect.h > collapsed_rect.h);
            assert_eq!(
                scene.hit_map().entries().len(),
                expected_len,
                "unexpected hit count for group {group:?}"
            );
            assert_no_hit_overlap(scene.hit_map().entries());
        }
    }

    #[test]
    fn drag_hud_collapses_to_single_capsule_without_hit_targets() {
        let layout = PresetId::MediaBar.materialize();
        let skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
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
        assert!(hud_rect.w < normal_rect.w);
        assert!(hud_rect.h < normal_rect.h);

        let blocked_hud = EditToolbarState::from_layout_and_prefs(
            &layout,
            TaskbarPlacementMode::Auto,
            false,
            SurfaceMode::Transparent,
            HoverControlsMode::External,
            Some("不可放置".to_owned()),
        );
        let (blocked_rect, blocked_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &blocked_hud, None, None, &skin, &mut fonts);
        assert!(blocked_scene.hit_map().entries().is_empty());
        assert!(blocked_rect.w > 0.0 && blocked_rect.h >= TOOLBAR_BUTTON_HEIGHT_DIP);
    }

    #[test]
    fn overlay_wants_tick_stays_false_when_idle_or_hidden() {
        let mut overlay = EditToolbarOverlay::new();
        assert!(!overlay.wants_tick());
        assert!(overlay.poll_actions().is_empty());
        assert!(!overlay.wants_tick());
        overlay.hide();
        assert!(!overlay.wants_tick());

        let t0 = Instant::now();
        overlay.motion = PopupMotion::new(MotionPolicy::Standard);
        overlay.motion.open_at(t0);
        let (mid, animating) = overlay.motion.step(t0 + Duration::from_millis(60));
        assert!(animating && mid > 0.0 && mid < 1.0);
        let (end, animating) = overlay.motion.step(t0 + Duration::from_millis(200));
        assert!(!animating && (end - 1.0).abs() < 1e-4);
    }

    #[test]
    fn timer_only_toolbar_renders_minimal_actions_and_keeps_drag_hud() {
        let layout = PresetId::MediaBar.materialize();
        let skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();

        let default_state = EditToolbarState::from_layout(&layout);
        assert!(!default_state.timer_only);

        let timer_state = default_state
            .with_active_group(Some(EditToolbarGroup::Modules))
            .with_timer_only(true);
        assert!(timer_state.timer_only);

        let (rect, scene) =
            build_edit_toolbar_scene([0.0, 0.0], &timer_state, None, None, &skin, &mut fonts);
        assert!(rect.h < TOOLBAR_BUTTON_HEIGHT_DIP * 2.0);
        let hits: Vec<EditToolbarHit> = scene
            .hit_map()
            .entries()
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(
            hits,
            vec![EditToolbarHit::ResetDefault, EditToolbarHit::Done]
        );
        assert_no_hit_overlap(scene.hit_map().entries());

        let mut hud_state = timer_state;
        hud_state.drag_hud = Some("96 DIP".to_owned());
        let (_, hud_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &hud_state, None, None, &skin, &mut fonts);
        assert!(hud_scene.hit_map().entries().is_empty());
    }

    #[test]
    fn no_media_modules_scope_toggles_independently_and_guards_last_unit() {
        let mut units = vec![Unit::QuickLaunch];
        // 仅剩 1 个可见模块时禁止关闭。
        assert!(!apply_no_media_unit_toggle(
            &mut units,
            EditUnitToggle::QuickLaunch
        ));
        assert_eq!(units, vec![Unit::QuickLaunch]);

        // 开启监控后再关闭快启应成功。
        assert!(apply_no_media_unit_toggle(
            &mut units,
            EditUnitToggle::Metrics
        ));
        assert_eq!(units, vec![Unit::QuickLaunch, Unit::Metrics]);
        assert!(apply_no_media_unit_toggle(
            &mut units,
            EditUnitToggle::QuickLaunch
        ));
        assert_eq!(units, vec![Unit::Metrics]);

        // 无媒体模块分组渲染命中数与无重叠校验。
        let layout = PresetId::MediaBar.materialize();
        let skin = Skin::builtin(af_skin::BuiltinSkinId::LightMinimal);
        let mut fonts = af_render::new_font_system();
        let mut state = EditToolbarState::from_layout(&layout)
            .with_no_media_units(&units)
            .with_active_group(Some(EditToolbarGroup::Modules));
        state.modules_scope = EditModulesScope::NoMedia;
        let (_, scene) =
            build_edit_toolbar_scene([0.0, 0.0], &state, None, None, &skin, &mut fonts);
        // 6 主条按钮 + 2 双态切换 + (6 - 1 个被保护禁用的 Metrics) = 13 个可点击命中区。
        assert_eq!(
            scene.hit_map().entries().len(),
            6 + 2 + EditUnitToggle::NO_MEDIA_ALL.len() - 1
        );
        assert_no_hit_overlap(scene.hit_map().entries());
    }
}
