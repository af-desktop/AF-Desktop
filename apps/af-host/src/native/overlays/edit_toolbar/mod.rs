//! 任务栏编辑态跟随微工具条（插件专属 `EditTarget` 编辑壳层）。
//!
//! - 通过强类型 `EditTarget::{MediaBar, Timer, Metrics}` 隔离各插件专属编辑条，严禁杂糅；
//! - `shell.rs` 承载通用浮窗锚定、开合微动效、拖拽数值 HUD 与动作栏壳层；
//! - `media_bar.rs` / `timer.rs` / `metrics.rs` 各自渲染纯净的专属内联编辑条；
//! - 不抢焦点（`activatable: false, click_through: false`），不纳入 `WH_MOUSE_LL` 外点关闭矩形。

mod media_bar;
mod metrics;
mod shell;
mod timer;

use af_components::Layout as ComponentLayout;
use af_contract::settings::{
    CoverHoverMode, HoverControlsMode, MetricKind, MetricsLayoutMode, MetricsSettings,
    MetricsVisualStyle, SurfaceMode, TaskbarPlacementMode,
};
use af_render::{FontSystem, Rect as DipRect};
use af_skin::Skin;
use af_widgets::ui::LayoutScene;

pub(in crate::native) use media_bar::{
    EditModulesScope, EditToolbarGroup, EditUnitToggle, apply_no_media_unit_toggle,
    apply_unit_toggle,
};
pub(in crate::native) use shell::{EditToolbarOverlay, draw_edit_toolbar_into};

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
    MetricKind(MetricKind),
    MetricsMode(MetricsLayoutMode),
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
            Self::MetricKind(kind) => kind.hash(state),
            Self::MetricsMode(mode) => {
                let tag: u8 = match mode {
                    MetricsLayoutMode::Cycle => 0,
                    MetricsLayoutMode::Split => 1,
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
    ToggleMetricKind(MetricKind),
    SetMetricsMode(MetricsLayoutMode),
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
    pub placement: TaskbarPlacementMode,
    pub auto_width: bool,
    pub surface_mode: SurfaceMode,
    pub blurred_cover_backdrop: bool,
    pub taskbar_border: bool,
    pub bottom_progress_bar: bool,
    pub hover_mode: HoverControlsMode,
    pub cover_hover: CoverHoverMode,
    pub tooltip_enabled: bool,
    pub metrics_mode: MetricsLayoutMode,
    pub metrics_style: MetricsVisualStyle,
    pub metrics_enabled: Vec<MetricKind>,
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
        let (visible, can_disable, no_media_visible, no_media_can_disable) =
            media_bar::visibility_from_layout(layout);
        let default_metrics = MetricsSettings::default();
        Self {
            target: EditTarget::MediaBar,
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
            metrics_mode: default_metrics.mode,
            metrics_style: default_metrics.style,
            metrics_enabled: default_metrics.enabled_metrics,
            drag_hud,
        }
    }

    pub(in crate::native) fn with_no_media_units(mut self, units: &[af_components::Unit]) -> Self {
        let (no_media_visible, no_media_can_disable) = media_bar::no_media_visibility(units);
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

    pub(in crate::native) fn with_metrics(mut self, metrics: &MetricsSettings) -> Self {
        self.metrics_mode = metrics.mode;
        self.metrics_style = metrics.style;
        self.metrics_enabled.clone_from(&metrics.enabled_metrics);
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
}

pub(in crate::native) fn build_edit_toolbar_scene(
    origin: [f32; 2],
    state: &EditToolbarState,
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    // 拖拽/调宽期间统一收起为轻量单行数值 HUD 胶囊，避免遮挡任务栏。
    if let Some(hud) = state.drag_hud.as_deref().filter(|s| !s.is_empty()) {
        return shell::build_drag_hud_scene(origin, hud, skin, fonts);
    }
    match state.target {
        EditTarget::MediaBar => {
            media_bar::build_scene(origin, state, hovered, pressed, skin, fonts)
        }
        EditTarget::Timer => timer::build_scene(origin, hovered, pressed, skin, fonts),
        EditTarget::Metrics => metrics::build_scene(origin, state, hovered, pressed, skin, fonts),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use af_components::{PresetId, Unit};
    use af_motion::MotionPolicy;

    use super::*;
    use crate::native::overlays::surface::PopupMotion;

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
    fn toggle_updates_layout_and_protects_last_visible_unit() {
        let mut layout = PresetId::MediaBar.materialize();
        let initial = EditToolbarState::from_layout(&layout);
        assert!(initial.is_visible(EditUnitToggle::Cover));
        assert!(initial.is_visible(EditUnitToggle::TrackText));
        assert!(!initial.is_visible(EditUnitToggle::Playback));
        assert!(!initial.is_visible(EditUnitToggle::AppVolume));
        assert!(!initial.is_visible(EditUnitToggle::Queue));

        // 确认媒体栏模块开关已彻底剥离 Metrics 与 Timer。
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
        let after_hide = EditToolbarState::from_layout(&layout);
        assert!(!after_hide.is_visible(EditUnitToggle::Cover));
        assert_eq!(layout.validate(None), Ok(()));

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
        assert!(single.is_visible(EditUnitToggle::Cover));
        assert!(!single.can_toggle(EditUnitToggle::Cover));
        assert!(!apply_unit_toggle(&mut layout, EditUnitToggle::Cover));
        assert_eq!(layout.validate(None), Ok(()));
    }

    #[test]
    fn scene_collapses_to_single_row_and_expands_one_group_in_place_without_overlap() {
        let skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();

        let media_layout = PresetId::MediaBar.materialize();
        let collapsed_state = EditToolbarState::from_layout(&media_layout);
        let (collapsed_rect, collapsed_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &collapsed_state, None, None, &skin, &mut fonts);
        assert!(
            collapsed_rect.h < shell::TOOLBAR_BUTTON_HEIGHT_DIP * 2.0,
            "default edit toolbar must stay a sleek single row, got h={}",
            collapsed_rect.h
        );
        assert_eq!(collapsed_scene.hit_map().entries().len(), 6);
        assert_no_hit_overlap(collapsed_scene.hit_map().entries());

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
        assert!(blocked_rect.w > 0.0 && blocked_rect.h >= shell::TOOLBAR_BUTTON_HEIGHT_DIP);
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
        overlay.set_motion_for_test(PopupMotion::new(MotionPolicy::Standard), t0);
        let (mid, animating) = overlay.step_motion_for_test(t0 + Duration::from_millis(60));
        assert!(animating && mid > 0.0 && mid < 1.0);
        let (end, animating) = overlay.step_motion_for_test(t0 + Duration::from_millis(200));
        assert!(!animating && (end - 1.0).abs() < 1e-4);
    }

    #[test]
    fn timer_and_metrics_targets_render_isolated_inline_bars_and_guard_last_metric() {
        let layout = PresetId::MediaBar.materialize();
        let skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();

        // Timer 专属编辑条：仅保留恢复默认与完成。
        let timer_state = EditToolbarState::from_layout(&layout)
            .with_active_group(Some(EditToolbarGroup::Modules))
            .with_target(EditTarget::Timer);
        assert_eq!(timer_state.target, EditTarget::Timer);
        let (timer_rect, timer_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &timer_state, None, None, &skin, &mut fonts);
        assert!(timer_rect.h < shell::TOOLBAR_BUTTON_HEIGHT_DIP * 2.0);
        let timer_hits: Vec<EditToolbarHit> = timer_scene
            .hit_map()
            .entries()
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(
            timer_hits,
            vec![EditToolbarHit::ResetDefault, EditToolbarHit::Done]
        );
        assert_no_hit_overlap(timer_scene.hit_map().entries());

        let mut timer_hud = timer_state;
        timer_hud.drag_hud = Some("96 DIP".to_owned());
        let (_, timer_hud_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &timer_hud, None, None, &skin, &mut fonts);
        assert!(timer_hud_scene.hit_map().entries().is_empty());

        // Metrics 专属编辑条：含 5 项指标开关 + 2 项模式切换 + 恢复默认/更多设置/完成编辑。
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
        assert!(metrics_rect.h < shell::TOOLBAR_BUTTON_HEIGHT_DIP * 2.0);
        assert_eq!(metrics_scene.hit_map().entries().len(), 5 + 2 + 3);
        assert_no_hit_overlap(metrics_scene.hit_map().entries());

        // 仅剩 1 项指标时该芯片禁用保护非空。
        let single_metric_cfg = MetricsSettings {
            enabled_metrics: vec![MetricKind::Cpu],
            ..metrics_cfg
        };
        let single_state = EditToolbarState::from_layout(&layout)
            .with_metrics(&single_metric_cfg)
            .with_target(EditTarget::Metrics);
        let (_, single_scene) =
            build_edit_toolbar_scene([0.0, 0.0], &single_state, None, None, &skin, &mut fonts);
        assert_eq!(single_scene.hit_map().entries().len(), 4 + 2 + 3);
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
    fn no_media_modules_scope_toggles_independently_and_guards_last_unit() {
        let mut units = vec![Unit::QuickLaunch];
        assert!(!apply_no_media_unit_toggle(
            &mut units,
            EditUnitToggle::QuickLaunch
        ));
        assert_eq!(units, vec![Unit::QuickLaunch]);

        assert!(apply_no_media_unit_toggle(
            &mut units,
            EditUnitToggle::AppVolume
        ));
        assert_eq!(units, vec![Unit::QuickLaunch, Unit::AppVolume]);
        assert!(apply_no_media_unit_toggle(
            &mut units,
            EditUnitToggle::QuickLaunch
        ));
        assert_eq!(units, vec![Unit::AppVolume]);

        let layout = PresetId::MediaBar.materialize();
        let skin = Skin::builtin(af_skin::BuiltinSkinId::LightMinimal);
        let mut fonts = af_render::new_font_system();
        let mut state = EditToolbarState::from_layout(&layout)
            .with_no_media_units(&units)
            .with_active_group(Some(EditToolbarGroup::Modules));
        state.modules_scope = EditModulesScope::NoMedia;
        let (_, scene) =
            build_edit_toolbar_scene([0.0, 0.0], &state, None, None, &skin, &mut fonts);
        // 6 主条按钮 + 2 双态切换 + (4 - 1 个被保护禁用的 AppVolume) = 11 个可点击命中区。
        assert_eq!(
            scene.hit_map().entries().len(),
            6 + 2 + EditUnitToggle::NO_MEDIA_ALL.len() - 1
        );
        assert_no_hit_overlap(scene.hit_map().entries());
    }
}
