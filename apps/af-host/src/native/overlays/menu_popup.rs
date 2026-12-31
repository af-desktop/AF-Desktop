//! 非阻塞 Win11 Acrylic 自绘菜单（接管 `Context / Tray / QuickLaunch` 等树状菜单）。
//!
//! 支持图标、勾选态、禁用态、分隔线、悬停子菜单与完整键盘导航（Up/Down/Left/Right/Home/End/Enter/Space/Esc）。

use std::time::{Duration, Instant};

use af_render::{Color, FontFamily, FontSystem, Frame, Image, Paint, Rect as DipRect, TextAlign};
use af_skin::{FontWeight, IconId, Skin, TextSize};
use af_widgets::{
    measure_text_width_dip,
    ui::{Element, LayoutBounds, LayoutScene, custom, div, h_divider, icon, text},
};
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        UI::{
            Input::KeyboardAndMouse::{
                VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_UP,
            },
            WindowsAndMessaging::GetCursorPos,
        },
    },
    core::w,
};

use super::surface::{
    OverlayGpuShared, OverlayInputEvent, OverlayWindow, OverlayWindowOptions, PopupAnchor,
    PopupMotion, PopupPlacement, PresentOutcome, compute_popup_rect, draw_overlay_surface,
    draw_with_popup_opacity, monitor_work_area_and_dpi, offset_rect, popup_motion_policy,
    slide_offset_for_placement, with_alpha,
};
use crate::native::menu::{Choice, Entry, Origin};

const MIN_MENU_WIDTH_DIP: f32 = 196.0;
const MAX_MENU_WIDTH_DIP: f32 = 304.0;
const SUBMENU_HOVER_DELAY: Duration = Duration::from_millis(130);
const SUBMENU_OVERLAP_DIP: f32 = 4.0;

fn menu_padding_dip(skin: &Skin) -> f32 {
    skin.spacing.sm_dip
}

fn menu_separator_height_dip(skin: &Skin) -> f32 {
    skin.spacing.sm_dip + skin.controls.divider_thickness_dip
}

fn menu_gutters_dip(skin: &Skin) -> (f32, f32) {
    let xxs = skin.spacing.xxs_dip;
    let xs = skin.spacing.xs_dip;
    let icon_dip = skin.controls.popover_icon_dip;
    let bar_dip = skin.controls.popover_accent_bar_width_dip;
    let left = xxs + bar_dip + xs + icon_dip + xs;
    let right = xs + icon_dip + xs;
    (left, right)
}

fn is_own_menu_window(
    other: Option<HWND>,
    root_hwnd: Option<HWND>,
    sub_hwnd: Option<HWND>,
) -> bool {
    other.is_some_and(|hwnd| Some(hwnd) == root_hwnd || Some(hwnd) == sub_hwnd)
}

/// 计算右键/托盘自绘菜单的屏幕定位矩形：
/// 存在任务栏停靠上下文时贴合任务栏外沿展开（顶栏向下、底栏向上），否则回退至鼠标坐标点。
pub(in crate::native) fn compute_menu_rect(
    point: POINT,
    placement: Option<PopupPlacement>,
    width_px: i32,
    height_px: i32,
    work_area: RECT,
    gap_px: i32,
    margin_px: i32,
) -> RECT {
    let anchor = match placement {
        Some(p) => PopupAnchor::TaskbarEdge {
            placement: p,
            gap_px,
        },
        None => PopupAnchor::Point {
            point,
            gap_px,
            prefer_above: None,
        },
    };
    compute_popup_rect(anchor, width_px, height_px, work_area, margin_px)
}

/// 纯逻辑菜单条目，供实机浮窗与 `--overlay-export` 离屏导出共用。
#[derive(Clone, Debug)]
pub(in crate::native) enum MenuItemModel {
    Command {
        label: String,
        icon: Option<IconId>,
        checked: bool,
    },
    Submenu {
        label: String,
        icon: Option<IconId>,
    },
    Disabled {
        label: String,
        icon: Option<IconId>,
    },
    Separator,
}

impl MenuItemModel {
    pub(super) const fn is_selectable(&self) -> bool {
        matches!(self, Self::Command { .. } | Self::Submenu { .. })
    }

    pub(super) const fn is_submenu(&self) -> bool {
        matches!(self, Self::Submenu { .. })
    }

    pub(super) fn from_entry(entry: &Entry) -> Self {
        match entry {
            Entry::Command {
                label,
                icon,
                checked,
                ..
            } => Self::Command {
                label: label.clone(),
                icon: *icon,
                checked: *checked,
            },
            Entry::Submenu { label, icon, .. } => Self::Submenu {
                label: label.clone(),
                icon: *icon,
            },
            Entry::Disabled { label, icon } => Self::Disabled {
                label: label.clone(),
                icon: *icon,
            },
            Entry::Separator => Self::Separator,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) struct MenuRowLayout {
    pub index: usize,
    pub rect: DipRect,
    pub is_separator: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::native) struct MenuLayout {
    pub width_dip: f32,
    pub height_dip: f32,
    pub padding_dip: f32,
    pub rows: Vec<MenuRowLayout>,
}

impl MenuLayout {
    pub(in crate::native) fn compute(
        items: &[MenuItemModel],
        skin: &Skin,
        fonts: &mut FontSystem,
    ) -> Self {
        let pad = menu_padding_dip(skin);
        let item_h = skin.controls.popover_item_height_dip;
        let sep_h = menu_separator_height_dip(skin);
        let (left_gutter, right_gutter) = menu_gutters_dip(skin);
        let font_size = skin.typography.size_dip(TextSize::PopoverBody);
        let family = FontFamily::Named(&skin.typography.sans_family);
        let mut max_text_w = 0.0_f32;
        for item in items {
            let (label, weight) = match item {
                MenuItemModel::Command { label, checked, .. } => (
                    Some(label.as_str()),
                    if *checked {
                        skin.typography.weights.medium
                    } else {
                        skin.typography.weights.regular
                    },
                ),
                MenuItemModel::Submenu { label, .. } | MenuItemModel::Disabled { label, .. } => {
                    (Some(label.as_str()), skin.typography.weights.regular)
                }
                MenuItemModel::Separator => (None, skin.typography.weights.regular),
            };
            if let Some(text) = label {
                let w = measure_text_width_dip(fonts, text, font_size, weight, family);
                max_text_w = max_text_w.max(w);
            }
        }
        let width_dip = (pad * 2.0 + left_gutter + max_text_w + right_gutter + skin.spacing.md_dip)
            .clamp(MIN_MENU_WIDTH_DIP, MAX_MENU_WIDTH_DIP)
            .round();
        let inner_w = (width_dip - pad * 2.0).max(1.0);
        let mut y = pad;
        let mut rows = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let is_separator = matches!(item, MenuItemModel::Separator);
            let h = if is_separator { sep_h } else { item_h };
            rows.push(MenuRowLayout {
                index,
                rect: DipRect::new(pad, y, inner_w, h),
                is_separator,
            });
            y += h;
        }
        let height_dip = (y + pad).max(item_h + pad * 2.0).round();
        Self {
            width_dip,
            height_dip,
            padding_dip: pad,
            rows,
        }
    }

    pub(in crate::native) fn hit_row(&self, pt_dip: [f32; 2]) -> Option<usize> {
        self.rows.iter().find_map(|row| {
            let r = row.rect;
            (!row.is_separator
                && pt_dip[0] >= r.x
                && pt_dip[0] < r.x + r.w
                && pt_dip[1] >= r.y
                && pt_dip[1] < r.y + r.h)
                .then_some(row.index)
        })
    }
}

/// 键盘导航选择下一项（跳过分隔线与禁用项，支持首尾环绕）。
pub(in crate::native) fn step_selection(
    items: &[MenuItemModel],
    current: Option<usize>,
    delta: isize,
) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let selectable: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| item.is_selectable().then_some(i))
        .collect();
    if selectable.is_empty() {
        return None;
    }
    match current.and_then(|cur| selectable.iter().position(|&idx| idx == cur)) {
        None => {
            if delta >= 0 {
                selectable.first().copied()
            } else {
                selectable.last().copied()
            }
        }
        Some(pos) => {
            let len = selectable.len() as isize;
            let next = (pos as isize + delta).rem_euclid(len) as usize;
            selectable.get(next).copied()
        }
    }
}

pub(in crate::native) fn first_selectable(items: &[MenuItemModel]) -> Option<usize> {
    items.iter().position(MenuItemModel::is_selectable)
}

pub(in crate::native) fn last_selectable(items: &[MenuItemModel]) -> Option<usize> {
    items.iter().rposition(MenuItemModel::is_selectable)
}

/// 菜单行内静态栅格化图标表（与 `items` 索引对齐；高对比选中项自动切至 `primary_foreground`）。
pub(in crate::native) fn rasterize_menu_icons(
    items: &[MenuItemModel],
    active_index: Option<usize>,
    skin: &Skin,
    dpi: u32,
    mut rasterize: impl FnMut(IconId, u32, Color) -> Option<Image>,
) -> Vec<Option<Image>> {
    let scale = dpi.max(96) as f32 / 96.0;
    let icon_px = (skin.controls.popover_icon_dip * scale).round().max(12.0) as u32;
    items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let hc_selected = skin.high_contrast && active_index == Some(idx);
            match item {
                MenuItemModel::Command {
                    icon: Some(id),
                    checked,
                    ..
                } => {
                    let color = if hc_selected {
                        skin.colors.primary_foreground
                    } else if *checked && !skin.high_contrast {
                        skin.colors.primary
                    } else {
                        skin.colors.popover_foreground
                    };
                    rasterize(*id, icon_px, color)
                }
                MenuItemModel::Submenu { icon: Some(id), .. } => {
                    let color = if hc_selected {
                        skin.colors.primary_foreground
                    } else {
                        skin.colors.popover_foreground
                    };
                    rasterize(*id, icon_px, color)
                }
                MenuItemModel::Disabled { icon: Some(id), .. } => {
                    let c = skin.colors.muted_foreground;
                    let alpha = if skin.high_contrast {
                        c[3]
                    } else {
                        (c[3] / 2).max(96)
                    };
                    rasterize(*id, icon_px, with_alpha(c, alpha))
                }
                _ => None,
            }
        })
        .collect()
}

/// 构造声明式 `af_widgets::ui` 菜单元素树（实机浮窗与离屏导出共用同一份排版）。
pub(in crate::native) fn build_menu_element(
    items: &[MenuItemModel],
    icons: &[Option<Image>],
    active_index: Option<usize>,
    open_submenu_index: Option<usize>,
    width_dip: f32,
    skin: &Skin,
) -> Element<usize> {
    let pad = menu_padding_dip(skin);
    let item_h = skin.controls.popover_item_height_dip;
    let sep_h = menu_separator_height_dip(skin);
    let icon_size = skin.controls.popover_icon_dip;
    let item_radius = skin.radius.md_dip;

    let rows = items.iter().enumerate().map(|(index, item)| {
        if matches!(item, MenuItemModel::Separator) {
            return div()
                .w_full()
                .h(sep_h)
                .px(skin.spacing.sm_dip)
                .justify_center()
                .shrink_0()
                .child(h_divider(skin));
        }

        let is_active = active_index == Some(index);
        let is_sub_open = open_submenu_index == Some(index);
        let is_disabled = matches!(item, MenuItemModel::Disabled { .. });

        let (label, checked, is_submenu) = match item {
            MenuItemModel::Command { label, checked, .. } => (label.as_str(), *checked, false),
            MenuItemModel::Submenu { label, .. } => (label.as_str(), false, true),
            MenuItemModel::Disabled { label, .. } => (label.as_str(), false, false),
            MenuItemModel::Separator => unreachable!(),
        };

        let row_bg = if !is_disabled && (is_active || is_sub_open) {
            Some(if skin.high_contrast {
                skin.colors.selection
            } else if is_active {
                with_alpha(skin.colors.accent, if skin.is_dark { 46 } else { 30 })
            } else {
                with_alpha(skin.colors.muted, if skin.is_dark { 48 } else { 28 })
            })
        } else {
            None
        };
        let hc_outline = skin.high_contrast && !is_disabled && (is_active || is_sub_open);

        let accent_bar = custom(move |rect: DipRect, frame: &mut Frame<'_>, s: &Skin| {
            if !checked {
                return;
            }
            let bar_w = s.controls.popover_accent_bar_width_dip.min(rect.w).max(1.0);
            let bar_h = (rect.h - s.controls.popover_accent_bar_inset_dip * 2.0)
                .max(s.spacing.sm_dip)
                .min(rect.h);
            let bar_x = rect.x + (rect.w - bar_w) * 0.5;
            let bar_y = rect.y + (rect.h - bar_h) * 0.5;
            let color = if s.high_contrast && is_active {
                s.colors.primary_foreground
            } else {
                s.colors.primary
            };
            frame.quad(
                DipRect::new(bar_x, bar_y, bar_w, bar_h),
                bar_w * 0.5,
                Paint::Solid(color),
            );
        })
        .w(skin.controls.popover_accent_bar_width_dip)
        .h_full()
        .shrink_0();

        let check_color = if skin.high_contrast && is_active {
            skin.colors.primary_foreground
        } else {
            skin.colors.primary
        };
        let icon_img = icons.get(index).and_then(Option::as_ref).cloned();
        let has_icon = icon_img.is_some();
        let leading_child = match icon_img {
            Some(img) => Some(icon(img, icon_size)),
            None if checked => Some(
                text("✓")
                    .text_role(TextSize::PopoverBody)
                    .weight(FontWeight::Bold)
                    .color(check_color)
                    .text_align(TextAlign::Center),
            ),
            None => None,
        };
        let leading_slot = div()
            .w(icon_size)
            .h_full()
            .shrink_0()
            .items_center()
            .justify_center()
            .child_opt(leading_child);

        let text_color = if is_disabled {
            let m = skin.colors.muted_foreground;
            if skin.high_contrast {
                m
            } else {
                with_alpha(m, (f32::from(m[3]) * 0.72).round() as u8)
            }
        } else if skin.high_contrast && is_active {
            skin.colors.primary_foreground
        } else {
            skin.colors.popover_foreground
        };
        let label_node = text(label)
            .flex_1()
            .text_role(TextSize::PopoverBody)
            .weight(if checked {
                FontWeight::Medium
            } else {
                FontWeight::Regular
            })
            .color(text_color)
            .text_align(TextAlign::Left);

        let trailing_child = if is_submenu {
            let chevron_color = if skin.high_contrast && is_active {
                skin.colors.primary_foreground
            } else {
                skin.colors.muted_foreground
            };
            Some(
                text("›")
                    .text_role(TextSize::PopoverHeading)
                    .weight(FontWeight::Semibold)
                    .color(chevron_color)
                    .text_align(TextAlign::Center),
            )
        } else if checked && has_icon {
            Some(
                text("✓")
                    .text_role(TextSize::PopoverCaption)
                    .weight(FontWeight::Bold)
                    .color(check_color)
                    .text_align(TextAlign::Center),
            )
        } else {
            None
        };
        let trailing_slot = div()
            .w(icon_size)
            .h_full()
            .shrink_0()
            .items_center()
            .justify_center()
            .child_opt(trailing_child);

        div()
            .flex_row()
            .w_full()
            .h(item_h)
            .shrink_0()
            .items_center()
            .gap(skin.spacing.xs_dip)
            .pl(skin.spacing.xxs_dip)
            .pr(skin.spacing.xs_dip)
            .rounded(item_radius)
            .overflow_hidden()
            .when_some(row_bg, Element::bg)
            .when(hc_outline, |el| {
                el.border(skin.radius.border_width_dip, skin.colors.border_focused)
            })
            .when(item.is_selectable(), |el| el.hit_id(index))
            .child(accent_bar)
            .child(leading_slot)
            .child(label_node)
            .child(trailing_slot)
    });

    div()
        .flex_col()
        .w(width_dip)
        .min_h(item_h + pad * 2.0)
        .p(pad)
        .children(rows)
}

/// 求解指定原点处的菜单声明式布局场景，供实机绘制与离屏导出共享。
#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn build_menu_scene(
    origin_dip: [f32; 2],
    items: &[MenuItemModel],
    icons: &[Option<Image>],
    active_index: Option<usize>,
    open_submenu_index: Option<usize>,
    width_dip: f32,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> LayoutScene<usize> {
    build_menu_element(
        items,
        icons,
        active_index,
        open_submenu_index,
        width_dip,
        skin,
    )
    .layout(
        fonts,
        skin,
        LayoutBounds::width_auto_height(width_dip).at(origin_dip[0], origin_dip[1]),
    )
}

/// 纯绘制函数：先绘 Acrylic 底板与细边，再提交已求解的 `LayoutScene`（零重复绘制逻辑）。
pub(in crate::native) fn draw_menu_into<'a>(
    frame: &mut Frame<'a>,
    scene: &'a LayoutScene<usize>,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    draw_overlay_surface(
        frame,
        scene.root_rect(),
        skin.radius.card_dip,
        skin,
        backdrop_active,
        overlay_opacity,
    );
    scene.paint(frame, skin);
}

pub(in crate::native) enum MenuTickOutcome {
    None,
    Selected {
        choice: Choice,
        origin: Option<Origin>,
    },
    Dismissed,
}

struct OpenMenuLevel {
    entries: Vec<Entry>,
    models: Vec<MenuItemModel>,
    layout: MenuLayout,
    active_index: Option<usize>,
    dirty: bool,
}

impl OpenMenuLevel {
    fn new(entries: Vec<Entry>, skin: &Skin, fonts: &mut FontSystem) -> Self {
        let models: Vec<MenuItemModel> = entries.iter().map(MenuItemModel::from_entry).collect();
        let layout = MenuLayout::compute(&models, skin, fonts);
        Self {
            entries,
            models,
            layout,
            active_index: None,
            dirty: true,
        }
    }

    fn take_choice(&mut self, index: usize) -> Option<Choice> {
        if index >= self.entries.len() {
            return None;
        }
        let slot = std::mem::replace(&mut self.entries[index], Entry::Separator);
        match slot {
            Entry::Command { choice, .. } => Some(choice),
            other => {
                self.entries[index] = other;
                None
            }
        }
    }
}

/// 非阻塞自绘菜单控制器（根浮窗 + 悬停子菜单浮窗）。
pub(super) struct MenuPopupOverlay {
    root_win: OverlayWindow,
    sub_win: OverlayWindow,
    root: Option<OpenMenuLevel>,
    sub: Option<(usize, OpenMenuLevel)>,
    root_motion: PopupMotion,
    sub_motion: PopupMotion,
    root_base_rect: RECT,
    sub_base_rect: RECT,
    sub_slide_dir_x: i32,
    pending_submenu: Option<(usize, Instant)>,
    sub_focused: bool,
    origin: Option<Origin>,
    anchor_point: POINT,
    placement: Option<PopupPlacement>,
    work_area: RECT,
    last_skin: Option<Skin>,
    last_opacity: f32,
    system_appearance_changed: bool,
    event_buf: Vec<OverlayInputEvent>,
}

impl MenuPopupOverlay {
    pub(super) fn new() -> Self {
        Self {
            root_win: OverlayWindow::new(),
            sub_win: OverlayWindow::new(),
            root: None,
            sub: None,
            root_motion: PopupMotion::default(),
            sub_motion: PopupMotion::default(),
            root_base_rect: RECT::default(),
            sub_base_rect: RECT::default(),
            sub_slide_dir_x: -1,
            pending_submenu: None,
            sub_focused: false,
            origin: None,
            anchor_point: POINT::default(),
            placement: None,
            work_area: RECT::default(),
            last_skin: None,
            last_opacity: 0.0,
            system_appearance_changed: false,
            event_buf: Vec::with_capacity(32),
        }
    }

    pub(super) fn take_system_appearance_changed(&mut self) -> bool {
        std::mem::take(&mut self.system_appearance_changed)
    }

    fn handle_settings_changed(&mut self, skin: &Skin) {
        self.root_win.invalidate_backdrop();
        self.root_win
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        if let Some(root) = self.root.as_mut() {
            root.dirty = true;
        }
        if self.sub.is_some() {
            self.sub_win.invalidate_backdrop();
            self.sub_win
                .sync_backdrop(&skin.surface_card, skin.is_dark, true);
            if let Some((_, sub)) = self.sub.as_mut() {
                sub.dirty = true;
            }
        }
        self.system_appearance_changed = true;
    }

    pub(super) const fn is_open(&self) -> bool {
        self.root.is_some() && !self.root_motion.is_closing()
    }

    pub(super) const fn is_closing(&self) -> bool {
        self.root.is_some() && self.root_motion.is_closing()
    }

    pub(super) fn active_rects(&self, out: &mut Vec<RECT>) {
        if self.is_open() && self.root_win.is_visible() {
            out.push(self.root_win.rect());
        }
        if self.sub.is_some() && !self.sub_motion.is_closing() && self.sub_win.is_visible() {
            out.push(self.sub_win.rect());
        }
    }

    pub(super) fn dismiss_from_outside_click(&mut self) {
        self.begin_close();
    }

    pub(super) fn wants_tick(&self) -> bool {
        self.root.is_some()
            && (self.pending_submenu.is_some()
                || self.any_dirty()
                || self.root_motion.is_animating()
                || self.sub_motion.is_animating())
    }

    fn any_dirty(&self) -> bool {
        self.root.as_ref().is_some_and(|r| r.dirty)
            || self.sub.as_ref().is_some_and(|(_, s)| s.dirty)
    }

    pub(super) fn destroy(&mut self) {
        self.close();
        self.sub_win.destroy();
        self.root_win.destroy();
    }

    pub(super) fn trim_hidden(&mut self, now: Instant, max_idle: Duration) {
        if self.root.is_none() {
            self.root_win.maybe_destroy_if_hidden(now, max_idle);
        }
        if self.sub.is_none() {
            self.sub_win.maybe_destroy_if_hidden(now, max_idle);
        }
    }

    pub(super) fn close(&mut self) {
        self.sub_win.hide();
        self.root_win.hide();
        self.root = None;
        self.sub = None;
        self.root_motion.reset_hidden();
        self.sub_motion.reset_hidden();
        self.pending_submenu = None;
        self.sub_focused = false;
        self.origin = None;
        self.placement = None;
    }

    fn begin_close(&mut self) {
        if self.root.is_none() || self.root_motion.is_closing() {
            return;
        }
        self.pending_submenu = None;
        self.sub_focused = false;
        let policy = popup_motion_policy();
        self.root_motion.set_policy(policy);
        self.root_motion.close();
        if self.sub.is_some() {
            self.sub_motion.set_policy(policy);
            self.sub_motion.close();
        }
        if self.root_motion.is_hidden() {
            self.close();
            return;
        }
        if let Some(root) = self.root.as_mut() {
            root.dirty = true;
        }
        if let Some((_, sub)) = self.sub.as_mut() {
            sub.dirty = true;
        }
    }

    fn root_animated_rect(&self, dpi: u32) -> RECT {
        let scale = dpi.max(96) as f32 / 96.0;
        let offset = self
            .root_motion
            .slide_offset_px(self.root_motion.current_slide_dip(), scale);
        let (dx, dy) = slide_offset_for_placement(
            self.placement,
            self.root_base_rect,
            self.anchor_point.y,
            offset,
        );
        offset_rect(self.root_base_rect, dx, dy)
    }

    fn sub_animated_rect(&self, dpi: u32) -> RECT {
        let scale = dpi.max(96) as f32 / 96.0;
        let offset = self
            .sub_motion
            .slide_offset_px(self.sub_motion.current_slide_dip(), scale);
        offset_rect(
            self.sub_base_rect,
            offset.saturating_mul(self.sub_slide_dir_x),
            0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open(
        &mut self,
        gpu: &mut OverlayGpuShared,
        point: POINT,
        placement: Option<PopupPlacement>,
        entries: Vec<Entry>,
        origin: Option<Origin>,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> bool {
        self.close();
        if entries.is_empty() {
            return false;
        }
        let options = OverlayWindowOptions {
            activatable: true,
            click_through: false,
            topmost: true,
        };
        if !self.root_win.ensure_ready(gpu, options, w!("AFD Menu")) {
            return false;
        }
        let (_mon, work_area, dpi) = monitor_work_area_and_dpi(point);
        let scale = dpi as f32 / 96.0;
        let level = OpenMenuLevel::new(entries, skin, fonts);
        let w_px = (level.layout.width_dip * scale).round().max(1.0) as i32;
        let h_px = (level.layout.height_dip * scale).round().max(1.0) as i32;
        let gap_px = (skin.controls.popover_anchor_gap_dip * scale).round() as i32;
        let margin_px = (skin.controls.popover_screen_margin_dip * scale).round() as i32;
        let target = compute_menu_rect(point, placement, w_px, h_px, work_area, gap_px, margin_px);

        self.root_base_rect = target;
        self.anchor_point = point;
        self.placement = placement;
        self.work_area = work_area;
        self.root_motion = PopupMotion::new(popup_motion_policy());
        self.root_motion.open();
        let initial_rect = self.root_animated_rect(dpi);

        self.root_win
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        self.root_win.place(gpu, initial_rect, dpi);
        self.root = Some(level);
        self.origin = origin;
        self.last_skin = Some(skin.clone());
        self.last_opacity = overlay_opacity;

        if self.render_root(gpu, skin, overlay_opacity, fonts).is_err() {
            self.close();
            return false;
        }
        true
    }

    pub(super) fn tick(
        &mut self,
        gpu: &mut OverlayGpuShared,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> MenuTickOutcome {
        if self.root.is_none() {
            return MenuTickOutcome::None;
        }
        if !self.root_win.is_alive() {
            self.close();
            return MenuTickOutcome::Dismissed;
        }

        let now = Instant::now();
        if self.root_motion.is_animating() {
            let _ = self.root_motion.step(now);
            if self.root_motion.is_hidden() {
                self.close();
                return MenuTickOutcome::None;
            }
            let dpi = self.root_win.dpi().max(96);
            self.root_win.apply_bounds(self.root_animated_rect(dpi));
            if let Some(root) = self.root.as_mut() {
                root.dirty = true;
            }
        }
        if self.sub.is_some() && self.sub_motion.is_animating() {
            let _ = self.sub_motion.step(now);
            if self.sub_motion.is_hidden() {
                self.close_submenu();
            } else {
                let sub_dpi = self.sub_win.dpi().max(96);
                self.sub_win.apply_bounds(self.sub_animated_rect(sub_dpi));
                if let Some((_, sub)) = self.sub.as_mut() {
                    sub.dirty = true;
                }
            }
        }

        if self.root_motion.is_closing() {
            let mut scratch = std::mem::take(&mut self.event_buf);
            self.root_win.drain_events(&mut scratch);
            if self.sub.is_some() {
                self.sub_win.drain_events(&mut scratch);
            }
            scratch.clear();
            self.event_buf = scratch;
            if self.root.as_ref().is_some_and(|r| r.dirty) {
                let _ = self.render_root(gpu, skin, overlay_opacity, fonts);
            }
            if self.sub.as_ref().is_some_and(|(_, s)| s.dirty) {
                let _ = self.render_sub(gpu, skin, overlay_opacity, fonts);
            }
            return MenuTickOutcome::None;
        }

        let skin_changed = self.last_skin.as_ref() != Some(skin);
        let opacity_changed = (self.last_opacity - overlay_opacity).abs() > f32::EPSILON;
        if skin_changed || opacity_changed {
            self.last_skin = Some(skin.clone());
            self.last_opacity = overlay_opacity;
            self.root_win
                .sync_backdrop(&skin.surface_card, skin.is_dark, true);
            if skin_changed {
                let dpi = self.root_win.dpi().max(96);
                let scale = dpi as f32 / 96.0;
                let margin_px = (skin.controls.popover_screen_margin_dip * scale).round() as i32;
                let mut parent_row_layout = None;
                let mut next_root_target = None;
                if let Some(root) = self.root.as_mut() {
                    root.layout = MenuLayout::compute(&root.models, skin, fonts);
                    let w_px = (root.layout.width_dip * scale).round().max(1.0) as i32;
                    let h_px = (root.layout.height_dip * scale).round().max(1.0) as i32;
                    let gap_px = (skin.controls.popover_anchor_gap_dip * scale).round() as i32;
                    next_root_target = Some(compute_menu_rect(
                        self.anchor_point,
                        self.placement,
                        w_px,
                        h_px,
                        self.work_area,
                        gap_px,
                        margin_px,
                    ));
                    root.dirty = true;
                    if let Some((parent_idx, _)) = self.sub.as_ref() {
                        parent_row_layout = root.layout.rows.get(*parent_idx).copied();
                    }
                }
                if let Some(target) = next_root_target {
                    self.root_base_rect = target;
                    let placed = self.root_animated_rect(dpi);
                    self.root_win.place(gpu, placed, dpi);
                }
                let mut next_sub_target = None;
                if let Some((_, sub)) = self.sub.as_mut() {
                    self.sub_win
                        .sync_backdrop(&skin.surface_card, skin.is_dark, true);
                    sub.layout = MenuLayout::compute(&sub.models, skin, fonts);
                    if let Some(row_layout) = parent_row_layout {
                        let root_rect = self.root_base_rect;
                        let parent_item_rect = RECT {
                            left: root_rect.left + (row_layout.rect.x * scale).round() as i32,
                            top: root_rect.top + (row_layout.rect.y * scale).round() as i32,
                            right: root_rect.left
                                + ((row_layout.rect.x + row_layout.rect.w) * scale).round() as i32,
                            bottom: root_rect.top
                                + ((row_layout.rect.y + row_layout.rect.h) * scale).round() as i32,
                        };
                        let w_px = (sub.layout.width_dip * scale).round().max(1.0) as i32;
                        let h_px = (sub.layout.height_dip * scale).round().max(1.0) as i32;
                        let overlap_px = (SUBMENU_OVERLAP_DIP * scale).round() as i32;
                        next_sub_target = Some((
                            parent_item_rect,
                            compute_popup_rect(
                                PopupAnchor::Submenu {
                                    parent_item_rect,
                                    overlap_px,
                                },
                                w_px,
                                h_px,
                                self.work_area,
                                margin_px,
                            ),
                        ));
                    }
                    sub.dirty = true;
                }
                if let Some((parent_item_rect, sub_target)) = next_sub_target {
                    self.sub_base_rect = sub_target;
                    self.sub_slide_dir_x = if sub_target.left >= parent_item_rect.left {
                        -1
                    } else {
                        1
                    };
                    let placed = self.sub_animated_rect(dpi);
                    self.sub_win.place(gpu, placed, dpi);
                }
            } else {
                if let Some(root) = self.root.as_mut() {
                    root.dirty = true;
                }
                if self.sub.is_some() {
                    self.sub_win
                        .sync_backdrop(&skin.surface_card, skin.is_dark, true);
                    if let Some((_, sub)) = self.sub.as_mut() {
                        sub.dirty = true;
                    }
                }
            }
        }

        let sub_hwnd = self.sub_win.hwnd();
        let root_hwnd = self.root_win.hwnd();

        // 1. 先处理子菜单窗口输入（子菜单采用 NOACTIVATE，点击不会让根窗失焦）
        if self.sub.is_some() && !self.sub_motion.is_closing() {
            let mut sub_events = std::mem::take(&mut self.event_buf);
            self.sub_win.drain_events(&mut sub_events);
            let mut sub_selected: Option<usize> = None;
            let mut dismiss = false;
            for ev in sub_events.drain(..) {
                match ev {
                    OverlayInputEvent::PointerMove(pt) => {
                        if let Some((_, sub)) = self.sub.as_mut() {
                            let hit = sub.layout.hit_row(pt).filter(|&i| {
                                sub.models.get(i).is_some_and(MenuItemModel::is_selectable)
                            });
                            if sub.active_index != hit {
                                sub.active_index = hit;
                                sub.dirty = true;
                            }
                            self.sub_focused = hit.is_some();
                        }
                    }
                    OverlayInputEvent::PointerLeave => {
                        if let Some((_, sub)) = self.sub.as_mut()
                            && sub.active_index.is_some()
                        {
                            sub.active_index = None;
                            sub.dirty = true;
                        }
                    }
                    OverlayInputEvent::MouseUp(pt) => {
                        if let Some((_, sub)) = self.sub.as_ref()
                            && let Some(idx) = sub.layout.hit_row(pt)
                            && matches!(sub.models.get(idx), Some(MenuItemModel::Command { .. }))
                        {
                            sub_selected = Some(idx);
                        }
                    }
                    OverlayInputEvent::Paint | OverlayInputEvent::DpiChanged(_) => {
                        if let Some((_, sub)) = self.sub.as_mut() {
                            sub.dirty = true;
                        }
                    }
                    OverlayInputEvent::SettingsChanged => {
                        self.handle_settings_changed(skin);
                    }
                    OverlayInputEvent::CloseRequested | OverlayInputEvent::Destroyed => {
                        dismiss = true;
                    }
                    _ => {}
                }
            }
            self.event_buf = sub_events;
            if let Some(idx) = sub_selected {
                let choice = self.sub.as_mut().and_then(|(_, sub)| sub.take_choice(idx));
                let origin = self.origin.take();
                self.begin_close();
                if let Some(choice) = choice {
                    return MenuTickOutcome::Selected { choice, origin };
                }
                return MenuTickOutcome::Dismissed;
            }
            if dismiss {
                self.begin_close_submenu();
            }
        } else if self.sub.is_some() {
            let mut scratch = std::mem::take(&mut self.event_buf);
            self.sub_win.drain_events(&mut scratch);
            scratch.clear();
            self.event_buf = scratch;
        }

        // 2. 处理根菜单窗口输入（包括全部键盘导航与失焦检测）
        let mut root_events = std::mem::take(&mut self.event_buf);
        self.root_win.drain_events(&mut root_events);
        let mut root_selected: Option<usize> = None;
        let mut sub_key_selected: Option<usize> = None;
        let mut open_sub_now: Option<(usize, bool)> = None;
        let mut close_sub_now = false;
        let mut dismiss_all = false;

        for ev in root_events.drain(..) {
            match ev {
                OverlayInputEvent::Deactivated(other) => {
                    if !is_own_menu_window(other, root_hwnd, sub_hwnd) {
                        dismiss_all = true;
                    }
                }
                OverlayInputEvent::CloseRequested | OverlayInputEvent::Destroyed => {
                    dismiss_all = true;
                }
                OverlayInputEvent::Paint => {
                    if let Some(root) = self.root.as_mut() {
                        root.dirty = true;
                    }
                }
                OverlayInputEvent::SettingsChanged => {
                    self.handle_settings_changed(skin);
                }
                OverlayInputEvent::PointerMove(pt) => {
                    self.sub_focused = false;
                    if let Some(root) = self.root.as_mut() {
                        let hit = root.layout.hit_row(pt).filter(|&i| {
                            root.models.get(i).is_some_and(MenuItemModel::is_selectable)
                        });
                        if root.active_index != hit {
                            root.active_index = hit;
                            root.dirty = true;
                        }
                        match hit {
                            Some(idx)
                                if root.models.get(idx).is_some_and(MenuItemModel::is_submenu) =>
                            {
                                if self.sub.as_ref().map(|(pi, _)| *pi) != Some(idx) {
                                    if self.sub.is_some() {
                                        open_sub_now = Some((idx, false));
                                        self.pending_submenu = None;
                                    } else {
                                        self.pending_submenu =
                                            Some((idx, Instant::now() + SUBMENU_HOVER_DELAY));
                                    }
                                }
                            }
                            Some(_) => {
                                self.pending_submenu = None;
                                if self.sub.is_some() {
                                    close_sub_now = true;
                                }
                            }
                            None => {
                                self.pending_submenu = None;
                            }
                        }
                    }
                }
                OverlayInputEvent::PointerLeave => {
                    self.pending_submenu = None;
                    let in_sub = self.sub_win.is_visible() && cursor_in_rect(self.sub_win.rect());
                    if !in_sub
                        && let Some(root) = self.root.as_mut()
                        && root.active_index.is_some()
                    {
                        root.active_index = None;
                        root.dirty = true;
                    }
                }
                OverlayInputEvent::MouseUp(pt) => {
                    if let Some(root) = self.root.as_ref()
                        && let Some(idx) = root.layout.hit_row(pt)
                    {
                        match root.models.get(idx) {
                            Some(MenuItemModel::Command { .. }) => {
                                root_selected = Some(idx);
                            }
                            Some(MenuItemModel::Submenu { .. }) => {
                                open_sub_now = Some((idx, false));
                            }
                            _ => {}
                        }
                    }
                }
                OverlayInputEvent::KeyDown(vk) => {
                    if vk == VK_ESCAPE.0 {
                        if self.sub.is_some() {
                            close_sub_now = true;
                        } else {
                            dismiss_all = true;
                        }
                    } else if self.sub_focused && self.sub.is_some() {
                        if vk == VK_LEFT.0 {
                            close_sub_now = true;
                        } else if vk == VK_UP.0 || vk == VK_DOWN.0 {
                            let delta = if vk == VK_UP.0 { -1 } else { 1 };
                            if let Some((_, sub)) = self.sub.as_mut() {
                                sub.active_index =
                                    step_selection(&sub.models, sub.active_index, delta);
                                sub.dirty = true;
                            }
                        } else if vk == VK_HOME.0 {
                            if let Some((_, sub)) = self.sub.as_mut() {
                                sub.active_index = first_selectable(&sub.models);
                                sub.dirty = true;
                            }
                        } else if vk == VK_END.0 {
                            if let Some((_, sub)) = self.sub.as_mut() {
                                sub.active_index = last_selectable(&sub.models);
                                sub.dirty = true;
                            }
                        } else if (vk == VK_RETURN.0 || vk == VK_SPACE.0)
                            && let Some((_, sub)) = self.sub.as_ref()
                            && let Some(idx) = sub.active_index
                            && matches!(sub.models.get(idx), Some(MenuItemModel::Command { .. }))
                        {
                            sub_key_selected = Some(idx);
                        }
                    } else if let Some(root) = self.root.as_mut() {
                        if vk == VK_UP.0 || vk == VK_DOWN.0 {
                            let delta = if vk == VK_UP.0 { -1 } else { 1 };
                            root.active_index =
                                step_selection(&root.models, root.active_index, delta);
                            root.dirty = true;
                            self.pending_submenu = None;
                            if self.sub.is_some()
                                && self.sub.as_ref().map(|(pi, _)| *pi) != root.active_index
                            {
                                close_sub_now = true;
                            }
                        } else if vk == VK_HOME.0 {
                            root.active_index = first_selectable(&root.models);
                            root.dirty = true;
                        } else if vk == VK_END.0 {
                            root.active_index = last_selectable(&root.models);
                            root.dirty = true;
                        } else if vk == VK_RIGHT.0 {
                            if let Some(idx) = root.active_index
                                && root.models.get(idx).is_some_and(MenuItemModel::is_submenu)
                            {
                                open_sub_now = Some((idx, true));
                            }
                        } else if (vk == VK_RETURN.0 || vk == VK_SPACE.0)
                            && let Some(idx) = root.active_index
                        {
                            match root.models.get(idx) {
                                Some(MenuItemModel::Command { .. }) => root_selected = Some(idx),
                                Some(MenuItemModel::Submenu { .. }) => {
                                    open_sub_now = Some((idx, true));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.event_buf = root_events;

        if dismiss_all {
            self.begin_close();
            return MenuTickOutcome::Dismissed;
        }
        if let Some(idx) = sub_key_selected {
            let choice = self.sub.as_mut().and_then(|(_, sub)| sub.take_choice(idx));
            let origin = self.origin.take();
            self.begin_close();
            if let Some(choice) = choice {
                return MenuTickOutcome::Selected { choice, origin };
            }
            return MenuTickOutcome::Dismissed;
        }
        if let Some(idx) = root_selected {
            let choice = self.root.as_mut().and_then(|root| root.take_choice(idx));
            let origin = self.origin.take();
            self.begin_close();
            if let Some(choice) = choice {
                return MenuTickOutcome::Selected { choice, origin };
            }
            return MenuTickOutcome::Dismissed;
        }
        if close_sub_now {
            self.begin_close_submenu();
        }
        if open_sub_now.is_none()
            && let Some((idx, due)) = self.pending_submenu
            && Instant::now() >= due
        {
            self.pending_submenu = None;
            open_sub_now = Some((idx, false));
        }
        if let Some((parent_idx, focus_first)) = open_sub_now {
            self.open_submenu(gpu, parent_idx, focus_first, skin, overlay_opacity, fonts);
        }

        if self.root.as_ref().is_some_and(|r| r.dirty)
            && self.render_root(gpu, skin, overlay_opacity, fonts).is_err()
            && !self.root_win.is_visible()
        {
            self.close();
            return MenuTickOutcome::Dismissed;
        }
        if self.sub.as_ref().is_some_and(|(_, s)| s.dirty)
            && self.render_sub(gpu, skin, overlay_opacity, fonts).is_err()
            && !self.sub_win.is_visible()
        {
            self.close_submenu();
        }
        MenuTickOutcome::None
    }

    fn begin_close_submenu(&mut self) {
        if self.sub.is_none() || self.sub_motion.is_closing() {
            return;
        }
        self.sub_focused = false;
        self.pending_submenu = None;
        self.sub_motion.set_policy(popup_motion_policy());
        self.sub_motion.close();
        if self.sub_motion.is_hidden() {
            self.close_submenu();
            return;
        }
        if let Some((_, sub)) = self.sub.as_mut() {
            sub.dirty = true;
        }
        if let Some(root) = self.root.as_mut() {
            root.dirty = true;
        }
    }

    fn close_submenu(&mut self) {
        self.sub_win.hide();
        self.sub_motion.reset_hidden();
        if let Some((parent_idx, sub_level)) = self.sub.take()
            && let Some(root) = self.root.as_mut()
            && let Some(Entry::Submenu { entries, .. }) = root.entries.get_mut(parent_idx)
        {
            *entries = sub_level.entries;
        }
        self.sub_focused = false;
        self.pending_submenu = None;
        if let Some(root) = self.root.as_mut() {
            root.dirty = true;
        }
    }

    fn open_submenu(
        &mut self,
        gpu: &mut OverlayGpuShared,
        parent_idx: usize,
        focus_first: bool,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) {
        if self.sub.as_ref().map(|(pi, _)| *pi) == Some(parent_idx) {
            if self.sub_motion.is_closing() {
                self.sub_motion.set_policy(popup_motion_policy());
                self.sub_motion.open();
                if let Some((_, sub)) = self.sub.as_mut() {
                    sub.dirty = true;
                }
            }
            if focus_first {
                self.sub_focused = true;
                if let Some((_, sub)) = self.sub.as_mut()
                    && sub.active_index.is_none()
                {
                    sub.active_index = first_selectable(&sub.models);
                    sub.dirty = true;
                }
            }
            return;
        }
        self.close_submenu();
        let Some(root) = self.root.as_mut() else {
            return;
        };
        let Some(row_layout) = root.layout.rows.get(parent_idx).copied() else {
            return;
        };
        let Some(Entry::Submenu { entries, .. }) = root.entries.get_mut(parent_idx) else {
            return;
        };
        let child_entries = std::mem::take(entries);
        let options = OverlayWindowOptions {
            activatable: false,
            click_through: false,
            topmost: true,
        };
        if !self.sub_win.ensure_ready(gpu, options, w!("AFD Submenu")) {
            if let Some(Entry::Submenu { entries, .. }) = root.entries.get_mut(parent_idx) {
                *entries = child_entries;
            }
            return;
        }
        let dpi = self.root_win.dpi().max(96);
        let scale = dpi as f32 / 96.0;
        let root_rect = self.root_base_rect;
        let parent_item_rect = RECT {
            left: root_rect.left + (row_layout.rect.x * scale).round() as i32,
            top: root_rect.top + (row_layout.rect.y * scale).round() as i32,
            right: root_rect.left
                + ((row_layout.rect.x + row_layout.rect.w) * scale).round() as i32,
            bottom: root_rect.top
                + ((row_layout.rect.y + row_layout.rect.h) * scale).round() as i32,
        };
        let mut sub_level = OpenMenuLevel::new(child_entries, skin, fonts);
        if focus_first {
            sub_level.active_index = first_selectable(&sub_level.models);
        }
        let w_px = (sub_level.layout.width_dip * scale).round().max(1.0) as i32;
        let h_px = (sub_level.layout.height_dip * scale).round().max(1.0) as i32;
        let overlap_px = (SUBMENU_OVERLAP_DIP * scale).round() as i32;
        let margin_px = (skin.controls.popover_screen_margin_dip * scale).round() as i32;
        let target = compute_popup_rect(
            PopupAnchor::Submenu {
                parent_item_rect,
                overlap_px,
            },
            w_px,
            h_px,
            self.work_area,
            margin_px,
        );

        self.sub_base_rect = target;
        self.sub_slide_dir_x = if target.left >= parent_item_rect.left {
            -1
        } else {
            1
        };
        self.sub_motion = PopupMotion::new(popup_motion_policy());
        self.sub_motion.open();
        let initial_rect = self.sub_animated_rect(dpi);

        self.sub_win
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        self.sub_win.place(gpu, initial_rect, dpi);
        self.sub = Some((parent_idx, sub_level));
        self.sub_focused = focus_first;
        if let Some(root) = self.root.as_mut() {
            root.dirty = true;
        }
        if self.render_sub(gpu, skin, overlay_opacity, fonts).is_err() {
            self.close_submenu();
        }
    }

    fn render_root(
        &mut self,
        gpu: &mut OverlayGpuShared,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, ()> {
        let Some(root) = self.root.as_mut() else {
            return Err(());
        };
        let dpi = self.root_win.dpi().max(96);
        let backdrop_active = self.root_win.backdrop_active();
        let icons = rasterize_menu_icons(
            &root.models,
            root.active_index,
            skin,
            dpi,
            |id, px, color| gpu.rasterize_icon(skin.icon_pack, id, px, color),
        );
        let open_sub = self
            .sub
            .as_ref()
            .filter(|_| !self.sub_motion.is_closing())
            .map(|(pi, _)| *pi);
        let scene = build_menu_scene(
            [0.0, 0.0],
            &root.models,
            &icons,
            root.active_index,
            open_sub,
            root.layout.width_dip,
            skin,
            fonts,
        );
        let alpha = self.root_motion.progress();
        let mut frame = Frame::new(dpi, Duration::ZERO);
        draw_with_popup_opacity(&mut frame, scene.root_rect(), alpha, |target_frame| {
            draw_menu_into(target_frame, &scene, skin, backdrop_active, overlay_opacity);
        });
        match self.root_win.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                root.dirty = false;
                if !self.root_win.is_visible() && !self.root_motion.is_closing() {
                    self.root_win.show_activated();
                }
                Ok(PresentOutcome::Presented)
            }
            Ok(outcome @ (PresentOutcome::RetryLater | PresentOutcome::Occluded)) => {
                root.dirty = true;
                Ok(outcome)
            }
            Err(_) => Err(()),
        }
    }

    fn render_sub(
        &mut self,
        gpu: &mut OverlayGpuShared,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Result<PresentOutcome, ()> {
        let Some((_, sub)) = self.sub.as_mut() else {
            return Err(());
        };
        let dpi = self.sub_win.dpi().max(96);
        let backdrop_active = self.sub_win.backdrop_active();
        let icons =
            rasterize_menu_icons(&sub.models, sub.active_index, skin, dpi, |id, px, color| {
                gpu.rasterize_icon(skin.icon_pack, id, px, color)
            });
        let scene = build_menu_scene(
            [0.0, 0.0],
            &sub.models,
            &icons,
            sub.active_index,
            None,
            sub.layout.width_dip,
            skin,
            fonts,
        );
        let alpha = self.sub_motion.progress();
        let mut frame = Frame::new(dpi, Duration::ZERO);
        draw_with_popup_opacity(&mut frame, scene.root_rect(), alpha, |target_frame| {
            draw_menu_into(target_frame, &scene, skin, backdrop_active, overlay_opacity);
        });
        match self.sub_win.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                sub.dirty = false;
                if !self.sub_win.is_visible() && !self.sub_motion.is_closing() {
                    self.sub_win.show_no_activate();
                }
                Ok(PresentOutcome::Presented)
            }
            Ok(outcome @ (PresentOutcome::RetryLater | PresentOutcome::Occluded)) => {
                sub.dirty = true;
                Ok(outcome)
            }
            Err(_) => Err(()),
        }
    }
}

fn cursor_in_rect(rect: RECT) -> bool {
    let mut pt = POINT::default();
    // SAFETY: 仅读取当前光标屏幕坐标判定是否停留在子菜单矩形内。
    let ok = unsafe { GetCursorPos(&raw mut pt).is_ok() };
    ok && pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_skin::BuiltinSkinId;

    fn sample_items() -> Vec<MenuItemModel> {
        vec![
            MenuItemModel::Submenu {
                label: "切换媒体来源".into(),
                icon: Some(IconId::Layers),
            },
            MenuItemModel::Separator,
            MenuItemModel::Disabled {
                label: "暂无可用项目".into(),
                icon: None,
            },
            MenuItemModel::Command {
                label: "设置".into(),
                icon: Some(IconId::Palette),
                checked: false,
            },
            MenuItemModel::Command {
                label: "退出".into(),
                icon: Some(IconId::Close),
                checked: false,
            },
        ]
    }

    #[test]
    fn keyboard_navigation_skips_separators_and_disabled_items_and_wraps() {
        let items = sample_items();
        assert_eq!(first_selectable(&items), Some(0));
        assert_eq!(last_selectable(&items), Some(4));
        assert_eq!(step_selection(&items, None, 1), Some(0));
        assert_eq!(step_selection(&items, None, -1), Some(4));
        assert_eq!(step_selection(&items, Some(0), 1), Some(3));
        assert_eq!(step_selection(&items, Some(3), 1), Some(4));
        assert_eq!(step_selection(&items, Some(4), 1), Some(0));
        assert_eq!(step_selection(&items, Some(0), -1), Some(4));
        assert_eq!(step_selection(&items, Some(3), -1), Some(0));
    }

    #[test]
    fn layout_measures_rows_and_hit_tests_skip_separators() {
        let items = sample_items();
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let mut fonts = af_render::new_font_system();
        let layout = MenuLayout::compute(&items, &skin, &mut fonts);
        assert_eq!(layout.rows.len(), items.len());
        assert!(layout.width_dip >= MIN_MENU_WIDTH_DIP);
        assert!(layout.width_dip <= MAX_MENU_WIDTH_DIP);

        let first = layout.rows[0].rect;
        assert_eq!(layout.hit_row([first.x + 12.0, first.y + 8.0]), Some(0));

        let sep = layout.rows[1].rect;
        assert_eq!(layout.hit_row([sep.x + 12.0, sep.y + 4.0]), None);

        let last = layout.rows[4].rect;
        assert_eq!(layout.hit_row([last.x + 12.0, last.y + 8.0]), Some(4));
    }

    #[test]
    fn declarative_scene_matches_menu_layout_and_skips_non_selectable_rows() {
        let items = sample_items();
        let icons = vec![None; items.len()];
        let mut fonts = af_render::new_font_system();
        for id in BuiltinSkinId::ALL {
            let skin = Skin::builtin(id);
            let layout = MenuLayout::compute(&items, &skin, &mut fonts);
            let scene = build_menu_scene(
                [0.0, 0.0],
                &items,
                &icons,
                Some(3),
                Some(0),
                layout.width_dip,
                &skin,
                &mut fonts,
            );
            assert_eq!(scene.size(), [layout.width_dip, layout.height_dip]);
            assert_eq!(scene.hit_map().len(), 3);
            for (idx, row) in layout.rows.iter().enumerate() {
                let expected = items[idx].is_selectable().then_some(idx);
                assert_eq!(
                    scene
                        .hit_map()
                        .hit_test([row.rect.x + 12.0, row.rect.y + 4.0]),
                    expected
                );
            }
        }
    }

    #[test]
    fn compute_menu_rect_expands_from_top_and_bottom_taskbar_and_falls_back_to_point() {
        use super::super::surface::{AnchorAlign, TaskbarEdge};

        let gap_px = 6;
        let margin_px = 4;

        // 顶部任务栏：菜单从 taskbar_rect.bottom + gap 向下展开且不遮挡顶栏
        let top_taskbar = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 48,
        };
        let top_work = RECT {
            left: 0,
            top: 48,
            right: 1920,
            bottom: 1080,
        };
        let top_trigger = RECT {
            left: 600,
            top: 4,
            right: 640,
            bottom: 44,
        };
        let top_rect = compute_menu_rect(
            POINT { x: 620, y: 24 },
            Some(PopupPlacement {
                trigger_rect: top_trigger,
                taskbar_rect: top_taskbar,
                edge: TaskbarEdge::Top,
                align: AnchorAlign::Cursor,
            }),
            220,
            200,
            top_work,
            gap_px,
            margin_px,
        );
        assert_eq!(top_rect.top, top_taskbar.bottom + gap_px);
        assert_eq!(top_rect.bottom, top_rect.top + 200);
        assert!(top_rect.top >= top_taskbar.bottom);

        // 顶部自动隐藏任务栏（taskbar_rect 回退到 trigger_rect）：仍从 trigger_rect.bottom + gap 向下展开
        let full_work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let auto_top_rect = compute_menu_rect(
            POINT { x: 620, y: 24 },
            Some(PopupPlacement {
                trigger_rect: top_trigger,
                taskbar_rect: top_trigger,
                edge: TaskbarEdge::Top,
                align: AnchorAlign::Cursor,
            }),
            220,
            200,
            full_work,
            gap_px,
            margin_px,
        );
        assert_eq!(auto_top_rect.top, top_trigger.bottom + gap_px);
        assert!(auto_top_rect.top >= top_trigger.bottom);

        // 底部任务栏：菜单从 taskbar_rect.top - gap 向上展开且不遮挡底栏
        let bottom_taskbar = RECT {
            left: 0,
            top: 1032,
            right: 1920,
            bottom: 1080,
        };
        let bottom_work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let bottom_trigger = RECT {
            left: 600,
            top: 1036,
            right: 640,
            bottom: 1076,
        };
        let bottom_rect = compute_menu_rect(
            POINT { x: 620, y: 1056 },
            Some(PopupPlacement {
                trigger_rect: bottom_trigger,
                taskbar_rect: bottom_taskbar,
                edge: TaskbarEdge::Bottom,
                align: AnchorAlign::Cursor,
            }),
            220,
            200,
            bottom_work,
            gap_px,
            margin_px,
        );
        assert_eq!(bottom_rect.bottom, bottom_taskbar.top - gap_px);
        assert_eq!(bottom_rect.top, bottom_rect.bottom - 200);
        assert!(bottom_rect.bottom <= bottom_taskbar.top);

        // None 回退到 Point 锚定
        let fallback_upper = compute_menu_rect(
            POINT { x: 400, y: 200 },
            None,
            220,
            200,
            bottom_work,
            gap_px,
            margin_px,
        );
        assert_eq!(fallback_upper.left, 400);
        assert_eq!(fallback_upper.top, 200 + gap_px);

        let fallback_lower = compute_menu_rect(
            POINT { x: 400, y: 900 },
            None,
            220,
            200,
            bottom_work,
            gap_px,
            margin_px,
        );
        assert_eq!(fallback_lower.left, 400);
        assert_eq!(fallback_lower.bottom, 900 - gap_px);
    }
}
