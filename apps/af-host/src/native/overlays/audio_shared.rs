//! 音频弹窗体系（任务栏轻弹窗 + 托盘「音频控制」聚合弹窗）共享数据契约与声明式 UI 积木。

use std::{sync::Arc, time::Duration};

use af_audio::device::{Choice as RouteChoice, Direction};
use af_render::{Color, Frame, Image, Paint, Rect as DipRect, Shape};
use af_skin::{FontWeight, Skin, TextSize};
use af_widgets::ui::{Element, custom, div, icon, text};

use super::surface::with_alpha;

pub(in crate::native) const VOLUME_WHEEL_STEP: i32 = 2;
pub(in crate::native) const SLIDER_DEBOUNCE: Duration = Duration::from_millis(65);
pub(in crate::native) const VOLUME_SETTLE_PROTECT: Duration = Duration::from_millis(600);
pub(in crate::native) const WHEEL_NOTCH: i32 = 120;

const SYSTEM_SOUNDS_APP_ID: &str = "system-sounds";
const BATTERY_LOW_THRESHOLD: u8 = 20;
const BATTERY_ICON_W_DIP: f32 = 14.0;
const BATTERY_ICON_H_DIP: f32 = 8.0;
const BATTERY_SHELL_W_DIP: f32 = 12.0;
const BATTERY_NUB_W_DIP: f32 = 1.5;
const BATTERY_NUB_H_DIP: f32 = 4.0;
const BATTERY_FILL_MAX_W_DIP: f32 = 8.0;
const BATTERY_FILL_H_DIP: f32 = 4.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) struct BatteryBadge {
    pub percent: u8,
    pub charging: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) struct AudioDeviceItem {
    pub id: String,
    pub name: String,
    pub direction: Direction,
    pub is_default: bool,
    pub bluetooth_battery: Option<BatteryBadge>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::native) enum SpatialDisplayState {
    #[default]
    Unavailable,
    Unsupported,
    Off,
    Active(String),
}

impl SpatialDisplayState {
    pub(in crate::native) fn label(&self) -> &str {
        match self {
            Self::Unavailable => "暂无默认设备",
            Self::Unsupported => "不支持",
            Self::Off => "关闭",
            Self::Active(s) => s.as_str(),
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::native) struct AppIconBitmap {
    pub pixels: Arc<[u8]>,
    pub size: [u32; 2],
}

impl PartialEq for AppIconBitmap {
    fn eq(&self, other: &Self) -> bool {
        self.size == other.size && Arc::ptr_eq(&self.pixels, &other.pixels)
    }
}

impl Eq for AppIconBitmap {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) struct AppMixerItem {
    pub id: String,
    pub name: String,
    pub icon: Option<AppIconBitmap>,
    pub volume_percent: u8,
    pub muted: bool,
    pub is_current_media: bool,
    pub routable_output: bool,
    pub routable_input: bool,
    pub routed_output_id: Option<String>,
    pub routed_input_id: Option<String>,
    pub route_status: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct AudioControlSnapshot {
    pub instance_id: String,
    pub output_devices: Vec<AudioDeviceItem>,
    pub input_devices: Vec<AudioDeviceItem>,
    pub spatial: SpatialDisplayState,
    pub applications: Vec<AppMixerItem>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) enum AudioAction {
    SetDefaultDevice {
        instance_id: String,
        endpoint_id: String,
        direction: Direction,
    },
    SetAppVolume {
        instance_id: String,
        application_id: String,
        percent: u8,
    },
    SetAppMute {
        instance_id: String,
        application_id: String,
        muted: bool,
    },
    RouteAppDevice {
        instance_id: String,
        application_id: String,
        direction: Direction,
        choice: RouteChoice,
    },
    ReadAppRoutes {
        instance_id: String,
        application_id: String,
    },
    OpenSoundSettings,
    OpenSettings,
    RefreshSnapshot,
}

/// 按忽略大小写的精确匹配优先、子串匹配回退，将蓝牙电量关联到音频端点名称。
pub(in crate::native) fn match_bluetooth_battery(
    endpoint_name: &str,
    bt_levels: &[(String, BatteryBadge)],
) -> Option<BatteryBadge> {
    let ep = endpoint_name.trim().to_ascii_lowercase();
    if ep.is_empty() {
        return None;
    }
    if let Some((_, badge)) = bt_levels.iter().find(|(bt_name, _)| {
        let bt = bt_name.trim().to_ascii_lowercase();
        bt.len() >= 3 && ep == bt
    }) {
        return Some(*badge);
    }
    bt_levels.iter().find_map(|(bt_name, badge)| {
        let bt = bt_name.trim().to_ascii_lowercase();
        if bt.len() < 3 {
            return None;
        }
        (ep.contains(&bt) || bt.contains(&ep)).then_some(*badge)
    })
}

pub(in crate::native) fn percent_str(percent: u8) -> &'static str {
    const TABLE: [&str; 101] = [
        "0%", "1%", "2%", "3%", "4%", "5%", "6%", "7%", "8%", "9%", "10%", "11%", "12%", "13%",
        "14%", "15%", "16%", "17%", "18%", "19%", "20%", "21%", "22%", "23%", "24%", "25%", "26%",
        "27%", "28%", "29%", "30%", "31%", "32%", "33%", "34%", "35%", "36%", "37%", "38%", "39%",
        "40%", "41%", "42%", "43%", "44%", "45%", "46%", "47%", "48%", "49%", "50%", "51%", "52%",
        "53%", "54%", "55%", "56%", "57%", "58%", "59%", "60%", "61%", "62%", "63%", "64%", "65%",
        "66%", "67%", "68%", "69%", "70%", "71%", "72%", "73%", "74%", "75%", "76%", "77%", "78%",
        "79%", "80%", "81%", "82%", "83%", "84%", "85%", "86%", "87%", "88%", "89%", "90%", "91%",
        "92%", "93%", "94%", "95%", "96%", "97%", "98%", "99%", "100%",
    ];
    TABLE[usize::from(percent.min(100))]
}

pub(in crate::native) fn battery_percent_str(percent: u8, _charging: bool) -> &'static str {
    percent_str(percent)
}

/// 将水平指针 X 坐标映射为 `0..=100` 百分比（轨道左右各留 `slider_thumb_lg_dip * 0.5`）。
pub(in crate::native) fn slider_percent_horizontal(rect: DipRect, x_dip: f32, skin: &Skin) -> u8 {
    let pad = skin.controls.slider_thumb_lg_dip * 0.5;
    let track_x = rect.x + pad;
    let track_w = (rect.w - pad * 2.0).max(1.0);
    let ratio = (x_dip - track_x) / track_w;
    if !ratio.is_finite() {
        return 0;
    }
    (ratio.clamp(0.0, 1.0) * 100.0).round() as u8
}

/// 将竖向指针 Y 坐标映射为 `0..=100` 百分比（顶部 `100%`、底部 `0%`，上下各留 `slider_thumb_lg_dip * 0.5`）。
pub(in crate::native) fn slider_percent_vertical(rect: DipRect, y_dip: f32, skin: &Skin) -> u8 {
    let pad = skin.controls.slider_thumb_lg_dip * 0.5;
    let track_top = rect.y + pad;
    let track_h = (rect.h - pad * 2.0).max(1.0);
    let ratio = 1.0 - (y_dip - track_top) / track_h;
    if !ratio.is_finite() {
        return 0;
    }
    (ratio.clamp(0.0, 1.0) * 100.0).round() as u8
}

pub(in crate::native) fn wheel_notches(delta: i16) -> i32 {
    let steps = i32::from(delta) / WHEEL_NOTCH;
    if steps != 0 {
        steps
    } else if delta > 0 {
        1
    } else if delta < 0 {
        -1
    } else {
        0
    }
}

pub(in crate::native) fn card_surface_fill(skin: &Skin) -> Color {
    if skin.high_contrast {
        skin.colors.surface
    } else {
        with_alpha(skin.colors.muted, if skin.is_dark { 48 } else { 28 })
    }
}

pub(in crate::native) fn selected_row_fill(skin: &Skin, hovered: bool) -> Color {
    if skin.high_contrast {
        if hovered {
            skin.colors.selection
        } else {
            skin.colors.primary
        }
    } else {
        with_alpha(
            skin.colors.primary,
            match (skin.is_dark, hovered) {
                (true, true) => 62,
                (true, false) => 46,
                (false, true) => 42,
                (false, false) => 30,
            },
        )
    }
}

pub(in crate::native) fn hover_row_fill(skin: &Skin) -> Color {
    if skin.high_contrast {
        skin.colors.selection
    } else {
        with_alpha(skin.colors.accent, if skin.is_dark { 40 } else { 24 })
    }
}

pub(in crate::native) fn dropdown_fill(skin: &Skin, hovered: bool, open: bool) -> Color {
    if skin.high_contrast {
        if open || hovered {
            skin.colors.selection
        } else {
            skin.colors.surface
        }
    } else if open {
        with_alpha(skin.colors.primary, if skin.is_dark { 52 } else { 34 })
    } else if hovered {
        with_alpha(skin.colors.accent, if skin.is_dark { 40 } else { 24 })
    } else {
        with_alpha(skin.colors.muted, if skin.is_dark { 48 } else { 28 })
    }
}

pub(in crate::native) fn subtle_border(skin: &Skin) -> Color {
    if skin.high_contrast {
        skin.colors.border
    } else {
        with_alpha(skin.colors.border, if skin.is_dark { 36 } else { 28 })
    }
}

pub(in crate::native) fn divider_color(skin: &Skin) -> Color {
    if skin.high_contrast {
        skin.colors.border
    } else {
        with_alpha(skin.colors.border, if skin.is_dark { 44 } else { 32 })
    }
}

pub(in crate::native) fn app_initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "•".to_owned())
}

/// 优先选择当前媒体匹配应用，否则回退首个非系统声音应用。
pub(in crate::native) fn pick_primary_app_index(apps: &[AppMixerItem]) -> Option<usize> {
    apps.iter()
        .position(|app| app.is_current_media)
        .or_else(|| {
            apps.iter()
                .position(|app| !app.id.eq_ignore_ascii_case(SYSTEM_SOUNDS_APP_ID))
        })
}

pub(in crate::native) fn rect_contains(r: DipRect, pt: [f32; 2]) -> bool {
    pt[0] >= r.x && pt[0] < r.x + r.w && pt[1] >= r.y && pt[1] < r.y + r.h
}

/// 仅当 `pt` 位于 `viewport` 内时，返回加上垂直滚动偏移后的内容局部坐标。
#[cfg_attr(not(test), allow(dead_code))]
pub(in crate::native) fn apply_scroll_offset(
    pt: [f32; 2],
    viewport: DipRect,
    scroll_dip: f32,
) -> Option<[f32; 2]> {
    if !rect_contains(viewport, pt) {
        return None;
    }
    Some([pt[0] - viewport.x, pt[1] - viewport.y + scroll_dip])
}

#[derive(Clone, Copy)]
struct Win11SliderTokens {
    percent: u8,
    vertical: bool,
    disabled: bool,
    active: bool,
    track_h: f32,
    thumb_d: f32,
    ring_w: f32,
    dot_d: f32,
    track_color: Color,
    fill_color: Color,
    thumb_outer_fill: Color,
    thumb_ring_color: Color,
    thumb_border_color: Option<Color>,
    thumb_dot_color: Color,
}

/// Win11 双层圆钮滑块（水平或竖向）。`disabled` 仅淡化滑块圆钮，轨道与填充保持清晰。
pub(in crate::native) fn win11_slider<Id>(
    percent: u8,
    vertical: bool,
    muted: bool,
    disabled: bool,
    active: bool,
    skin: &Skin,
) -> Element<Id> {
    let track_h = skin.controls.slider_track_height_dip.max(2.0);
    let thumb_d = skin.controls.slider_thumb_lg_dip.max(track_h + 2.0);
    let ring_w = skin.controls.slider_thumb_ring_dip.max(1.0);
    let dot_d = skin.controls.slider_thumb_dot_dip.max(2.0);

    let track_color = if skin.high_contrast {
        skin.colors.progress_track
    } else {
        let min_alpha = if skin.is_dark { 84 } else { 64 };
        with_alpha(
            skin.colors.progress_track,
            skin.colors.progress_track[3].max(min_alpha),
        )
    };
    let fill_color = if muted {
        skin.colors.muted_foreground
    } else {
        skin.colors.primary
    };
    let thumb_alpha = if disabled { 110 } else { 255 };
    let thumb_outer_fill = if skin.high_contrast {
        skin.colors.surface
    } else {
        with_alpha(skin.colors.popover, thumb_alpha)
    };
    let thumb_ring_color = if skin.high_contrast {
        if disabled {
            skin.colors.muted_foreground
        } else if active {
            skin.colors.accent
        } else {
            skin.colors.border_focused
        }
    } else if skin.is_dark {
        with_alpha(skin.colors.foreground, if disabled { 36 } else { 64 })
    } else {
        with_alpha(skin.colors.surface, thumb_alpha)
    };
    let thumb_border_color = (!skin.high_contrast && !skin.is_dark)
        .then(|| with_alpha(skin.colors.border, if disabled { 20 } else { 42 }));
    let thumb_dot_color = if skin.high_contrast {
        if disabled {
            skin.colors.muted_foreground
        } else {
            fill_color
        }
    } else {
        with_alpha(fill_color, thumb_alpha)
    };

    let tokens = Win11SliderTokens {
        percent: percent.min(100),
        vertical,
        disabled,
        active,
        track_h,
        thumb_d,
        ring_w,
        dot_d,
        track_color,
        fill_color,
        thumb_outer_fill,
        thumb_ring_color,
        thumb_border_color,
        thumb_dot_color,
    };

    let node = custom(move |rect: DipRect, frame: &mut Frame<'_>, _skin: &Skin| {
        let t = tokens;
        let pad = t.thumb_d * 0.5;
        let ratio = f32::from(t.percent) / 100.0;
        let radius = t.track_h * 0.5;

        let (thumb_cx, thumb_cy) = if t.vertical {
            let track_top = rect.y + pad;
            let track_len = (rect.h - pad * 2.0).max(1.0);
            let track_x = rect.x + (rect.w - t.track_h) * 0.5;
            frame.quad(
                DipRect::new(track_x, track_top, t.track_h, track_len),
                radius,
                Paint::Solid(t.track_color),
            );
            let fill_h = track_len * ratio;
            let fill_top = track_top + track_len - fill_h;
            if fill_h > 0.5 {
                frame.quad(
                    DipRect::new(track_x, fill_top, t.track_h, fill_h),
                    radius,
                    Paint::Solid(t.fill_color),
                );
            }
            (rect.x + rect.w * 0.5, fill_top)
        } else {
            let track_left = rect.x + pad;
            let track_len = (rect.w - pad * 2.0).max(1.0);
            let track_y = rect.y + (rect.h - t.track_h) * 0.5;
            frame.quad(
                DipRect::new(track_left, track_y, track_len, t.track_h),
                radius,
                Paint::Solid(t.track_color),
            );
            let fill_w = track_len * ratio;
            if fill_w > 0.5 {
                frame.quad(
                    DipRect::new(track_left, track_y, fill_w, t.track_h),
                    radius,
                    Paint::Solid(t.fill_color),
                );
            }
            (track_left + fill_w, rect.y + rect.h * 0.5)
        };

        let thumb_rect = DipRect::new(
            thumb_cx - t.thumb_d * 0.5,
            thumb_cy - t.thumb_d * 0.5,
            t.thumb_d,
            t.thumb_d,
        );
        frame.shape(thumb_rect, Shape::Ellipse, Paint::Solid(t.thumb_outer_fill));
        frame.shape(
            thumb_rect,
            Shape::Ring {
                width_dip: t.ring_w,
            },
            Paint::Solid(t.thumb_ring_color),
        );
        if let Some(border_color) = t.thumb_border_color {
            frame.shape(
                thumb_rect,
                Shape::Ring { width_dip: 1.0 },
                Paint::Solid(border_color),
            );
        }

        let max_dot = (t.thumb_d - t.ring_w * 2.0).max(t.dot_d);
        let dot_d = if t.active && !t.disabled {
            (t.dot_d + 2.0).min(max_dot)
        } else {
            t.dot_d.min(t.thumb_d)
        };
        frame.shape(
            DipRect::new(thumb_cx - dot_d * 0.5, thumb_cy - dot_d * 0.5, dot_d, dot_d),
            Shape::Ellipse,
            Paint::Solid(t.thumb_dot_color),
        );
    });

    if vertical {
        node.w(thumb_d)
            .h(skin.controls.popover_volume_slider_height_dip)
            .shrink_0()
    } else {
        node.h(thumb_d).min_w(thumb_d)
    }
}

/// 蓝牙电量胶囊：圆角底 + 矢量电池槽（含充电态几何标识）+ 等宽百分比文字。
pub(in crate::native) fn battery_badge_el<Id>(badge: BatteryBadge, skin: &Skin) -> Element<Id> {
    let is_charging = badge.charging == Some(true);
    let accent = if is_charging {
        skin.colors.info
    } else if badge.percent <= BATTERY_LOW_THRESHOLD {
        skin.colors.warning
    } else {
        skin.colors.success
    };
    let bg = if skin.high_contrast {
        skin.colors.surface
    } else {
        with_alpha(accent, if skin.is_dark { 48 } else { 34 })
    };
    let cell_color = if skin.high_contrast {
        skin.colors.foreground
    } else {
        accent
    };
    let charge_cutout = if skin.high_contrast {
        skin.colors.background
    } else {
        skin.colors.popover
    };
    let fg = if skin.high_contrast {
        skin.colors.foreground
    } else {
        skin.colors.popover_foreground
    };
    let percent = badge.percent.min(100);
    let label = battery_percent_str(percent, is_charging);

    let glyph =
        custom(move |rect: DipRect, frame: &mut Frame<'_>, _skin: &Skin| {
            let cell_x = rect.x;
            let cell_y = rect.y + (rect.h - BATTERY_ICON_H_DIP) * 0.5;
            frame.quad(
                DipRect::new(cell_x, cell_y, BATTERY_SHELL_W_DIP, BATTERY_ICON_H_DIP),
                1.5,
                Paint::Outline {
                    color: cell_color,
                    width_dip: 1.0,
                },
            );
            frame.quad(
                DipRect::new(
                    cell_x + BATTERY_SHELL_W_DIP + 0.5,
                    cell_y + 2.0,
                    BATTERY_NUB_W_DIP,
                    BATTERY_NUB_H_DIP,
                ),
                0.5,
                Paint::Solid(cell_color),
            );
            let fill_w = (BATTERY_FILL_MAX_W_DIP * f32::from(percent) / 100.0)
                .max(if percent > 0 { 1.0 } else { 0.0 });
            if fill_w > 0.0 {
                frame.quad(
                    DipRect::new(cell_x + 2.0, cell_y + 2.0, fill_w, BATTERY_FILL_H_DIP),
                    0.5,
                    Paint::Solid(cell_color),
                );
            }
            if is_charging {
                let plus_cx = cell_x + BATTERY_SHELL_W_DIP * 0.5;
                let plus_cy = cell_y + BATTERY_ICON_H_DIP * 0.5;
                let plus_color = if fill_w >= 4.5 {
                    charge_cutout
                } else {
                    cell_color
                };
                frame.quad(
                    DipRect::new(plus_cx - 2.0, plus_cy - 0.5, 4.0, 1.0),
                    0.5,
                    Paint::Solid(plus_color),
                );
                frame.quad(
                    DipRect::new(plus_cx - 0.5, plus_cy - 2.0, 1.0, 4.0),
                    0.5,
                    Paint::Solid(plus_color),
                );
            }
        })
        .size_wh(BATTERY_ICON_W_DIP, BATTERY_ICON_H_DIP)
        .shrink_0();

    div()
        .flex_row()
        .items_center()
        .gap(skin.spacing.xs_dip)
        .px(skin.spacing.xs_dip + skin.spacing.xxs_dip)
        .py(skin.spacing.xxs_dip)
        .rounded_full()
        .shrink_0()
        .bg(bg)
        .when(skin.high_contrast, |el| {
            el.border(skin.radius.border_width_dip, skin.colors.border)
        })
        .child(glyph)
        .child(
            text(label)
                .text_role(TextSize::PopoverCaption)
                .weight(FontWeight::Semibold)
                .mono()
                .color(fg)
                .shrink_0(),
        )
}

/// 在可滚动视口右侧绘制细滚动条指示器。
pub(in crate::native) fn draw_scrollbar(
    frame: &mut Frame<'_>,
    viewport: DipRect,
    content_h: f32,
    scroll_dip: f32,
    skin: &Skin,
) {
    let max_scroll = content_h - viewport.h;
    if max_scroll <= 1.0 || content_h <= 1.0 || viewport.h <= 1.0 {
        return;
    }
    let width = skin.controls.scrollbar_width_dip.max(2.0);
    let thumb_ratio = (viewport.h / content_h).clamp(0.15, 1.0);
    let thumb_h = (viewport.h * thumb_ratio).clamp(20.0, viewport.h);
    let scroll_t = (scroll_dip / max_scroll).clamp(0.0, 1.0);
    let thumb_y = viewport.y + (viewport.h - thumb_h) * scroll_t;
    let color = with_alpha(
        skin.colors.muted_foreground,
        if skin.high_contrast { 220 } else { 96 },
    );
    frame.quad(
        DipRect::new(
            viewport.x + viewport.w - width - 1.0,
            thumb_y,
            width,
            thumb_h,
        ),
        width * 0.5,
        Paint::Solid(color),
    );
}

/// 设备/路由选项行：左侧选中指示竖条 + 圆角高亮 + 自动换行标签 + 可选蓝牙电量胶囊。
pub(in crate::native) fn device_option_row<Id>(
    label: &str,
    selected: bool,
    hovered: bool,
    battery: Option<BatteryBadge>,
    max_lines: usize,
    skin: &Skin,
) -> Element<Id> {
    let fg = if skin.high_contrast && selected {
        if hovered {
            skin.colors.accent_foreground
        } else {
            skin.colors.primary_foreground
        }
    } else if skin.high_contrast && hovered {
        skin.colors.accent_foreground
    } else {
        skin.colors.popover_foreground
    };
    let bar_color = if skin.high_contrast {
        fg
    } else {
        skin.colors.primary
    };
    let bg = if selected {
        Some(selected_row_fill(skin, hovered))
    } else if hovered {
        Some(hover_row_fill(skin))
    } else {
        None
    };

    let bar_w = skin.controls.popover_accent_bar_width_dip;
    let bar_inset = skin.controls.popover_accent_bar_inset_dip;
    let accent_slot = div()
        .w(bar_w)
        .self_stretch()
        .ml(skin.spacing.xxs_dip)
        .my(bar_inset)
        .rounded_full()
        .shrink_0()
        .when(selected, |el| el.bg(bar_color));

    let pad_x = skin.controls.popover_item_padding_x_dip;
    let inner_left_pad = (pad_x - bar_w - skin.spacing.xxs_dip).max(skin.spacing.xs_dip);

    let content = div()
        .flex_1()
        .flex_row()
        .items_center()
        .gap(skin.spacing.sm_dip)
        .pl(inner_left_pad)
        .pr(pad_x)
        .py(skin.controls.popover_item_padding_y_dip)
        .child(
            text(label)
                .flex_1()
                .text_role(TextSize::PopoverBody)
                .weight(if selected {
                    FontWeight::Medium
                } else {
                    FontWeight::Regular
                })
                .color(fg)
                .wrap()
                .max_lines(max_lines.max(1)),
        )
        .child_opt(battery.map(|badge| battery_badge_el(badge, skin)));

    div()
        .flex_row()
        .items_stretch()
        .min_h(skin.controls.popover_item_height_dip)
        .rounded(skin.radius.md_dip)
        .when_some(bg, |el, color| el.bg(color))
        .when(skin.high_contrast && (selected || hovered), |el| {
            el.border(
                skin.radius.focus_border_width_dip,
                skin.colors.border_focused,
            )
        })
        .child(accent_slot)
        .child(content)
}

/// 下拉触发器：固定控件高度、圆角、`subtle_border` 细边、单行文本 + 右侧 `ChevronDown`。
pub(in crate::native) fn combo_trigger<Id>(
    label: &str,
    chevron_img: Option<Image>,
    open: bool,
    hovered: bool,
    enabled: bool,
    skin: &Skin,
) -> Element<Id> {
    let active_hover = hovered && enabled;
    let active_open = open && enabled;
    let fg = if !enabled {
        skin.colors.muted_foreground
    } else if skin.high_contrast && (active_open || active_hover) {
        skin.colors.accent_foreground
    } else {
        skin.colors.popover_foreground
    };
    let border_w = if skin.high_contrast && (active_open || active_hover) {
        skin.radius.focus_border_width_dip
    } else {
        skin.radius.border_width_dip
    };
    let border_color = if skin.high_contrast && (active_open || active_hover) {
        skin.colors.border_focused
    } else if active_open {
        with_alpha(skin.colors.primary, if skin.is_dark { 160 } else { 140 })
    } else {
        subtle_border(skin)
    };

    div()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(skin.spacing.xs_dip)
        .h(skin.controls.popover_dropdown_height_dip)
        .px(skin.controls.popover_item_padding_x_dip)
        .rounded(skin.radius.md_dip)
        .bg(dropdown_fill(skin, active_hover, active_open))
        .border(border_w, border_color)
        .overflow_hidden()
        .child(
            text(label)
                .flex_1()
                .text_role(TextSize::PopoverBody)
                .weight(FontWeight::Regular)
                .color(fg),
        )
        .child_opt(chevron_img.map(|img| icon(img, skin.controls.popover_icon_dip)))
}

/// 紧凑幽灵图标按钮（刷新 / 设置）。
pub(in crate::native) fn icon_ghost_button<Id>(
    img: Option<Image>,
    fallback: &str,
    hovered: bool,
    skin: &Skin,
) -> Element<Id> {
    let fg = if skin.high_contrast && hovered {
        skin.colors.accent_foreground
    } else {
        skin.colors.popover_foreground
    };
    let inner = match img {
        Some(image) => icon(image, skin.controls.popover_icon_dip),
        None => text(fallback)
            .text_role(TextSize::PopoverBody)
            .weight(FontWeight::Regular)
            .color(fg),
    };
    div()
        .size(skin.controls.popover_button_sm_dip)
        .shrink_0()
        .items_center()
        .justify_center()
        .rounded(skin.radius.md_dip)
        .when(hovered, |el| {
            el.bg(hover_row_fill(skin)).when(skin.high_contrast, |el| {
                el.border(skin.radius.border_width_dip, skin.colors.border_focused)
            })
        })
        .child(inner)
}

#[cfg(test)]
mod tests {
    use af_skin::BuiltinSkinId;

    use super::*;

    fn dark_skin() -> Skin {
        Skin::builtin(BuiltinSkinId::DarkFrosted)
    }

    fn make_app(id: &str, is_current_media: bool) -> AppMixerItem {
        AppMixerItem {
            id: id.to_owned(),
            name: id.to_owned(),
            icon: None,
            volume_percent: 50,
            muted: false,
            is_current_media,
            routable_output: true,
            routable_input: false,
            routed_output_id: None,
            routed_input_id: None,
            route_status: None,
        }
    }

    #[test]
    fn slider_percent_horizontal_boundaries_and_midpoint() {
        let skin = dark_skin();
        let pad = skin.controls.slider_thumb_lg_dip * 0.5;
        let rect = DipRect::new(10.0, 20.0, 100.0 + pad * 2.0, 18.0);
        assert_eq!(slider_percent_horizontal(rect, 0.0, &skin), 0);
        assert_eq!(slider_percent_horizontal(rect, rect.x + pad, &skin), 0);
        assert_eq!(
            slider_percent_horizontal(rect, rect.x + pad + 50.0, &skin),
            50
        );
        assert_eq!(
            slider_percent_horizontal(rect, rect.x + rect.w - pad, &skin),
            100
        );
        assert_eq!(
            slider_percent_horizontal(rect, rect.x + rect.w + 30.0, &skin),
            100
        );
        assert_eq!(slider_percent_horizontal(rect, f32::NAN, &skin), 0);

        let tiny = DipRect::new(0.0, 0.0, 4.0, 18.0);
        assert_eq!(slider_percent_horizontal(tiny, -10.0, &skin), 0);
        assert_eq!(slider_percent_horizontal(tiny, 100.0, &skin), 100);
    }

    #[test]
    fn slider_percent_vertical_boundaries_and_midpoint() {
        let skin = dark_skin();
        let pad = skin.controls.slider_thumb_lg_dip * 0.5;
        let rect = DipRect::new(0.0, 10.0, 18.0, 100.0 + pad * 2.0);
        assert_eq!(slider_percent_vertical(rect, 0.0, &skin), 100);
        assert_eq!(slider_percent_vertical(rect, rect.y + pad, &skin), 100);
        assert_eq!(
            slider_percent_vertical(rect, rect.y + pad + 50.0, &skin),
            50
        );
        assert_eq!(
            slider_percent_vertical(rect, rect.y + rect.h - pad, &skin),
            0
        );
        assert_eq!(
            slider_percent_vertical(rect, rect.y + rect.h + 40.0, &skin),
            0
        );
        assert_eq!(slider_percent_vertical(rect, f32::NAN, &skin), 0);
    }

    #[test]
    fn match_bluetooth_battery_handles_exact_and_substring_matches() {
        let b_short = BatteryBadge {
            percent: 10,
            charging: None,
        };
        let b_base = BatteryBadge {
            percent: 55,
            charging: Some(false),
        };
        let b_pro = BatteryBadge {
            percent: 88,
            charging: Some(true),
        };
        let levels = vec![
            ("ab".to_owned(), b_short),
            ("AirPods".to_owned(), b_base),
            ("AirPods Pro".to_owned(), b_pro),
        ];

        assert_eq!(match_bluetooth_battery("", &levels), None);
        assert_eq!(match_bluetooth_battery("ab", &levels), None);
        assert_eq!(
            match_bluetooth_battery("  airpods pro  ", &levels),
            Some(b_pro)
        );
        assert_eq!(
            match_bluetooth_battery("耳机 (AirPods Stereo)", &levels),
            Some(b_base)
        );
        assert_eq!(match_bluetooth_battery("Speakers", &levels), None);
    }

    #[test]
    fn pick_primary_app_index_prefers_current_media_and_skips_system_sounds() {
        assert_eq!(pick_primary_app_index(&[]), None);
        assert_eq!(
            pick_primary_app_index(&[make_app("system-sounds", false)]),
            None
        );
        assert_eq!(
            pick_primary_app_index(&[make_app("system-sounds", false), make_app("exe:a", false)]),
            Some(1)
        );
        assert_eq!(
            pick_primary_app_index(&[
                make_app("system-sounds", false),
                make_app("exe:a", false),
                make_app("exe:b", true),
            ]),
            Some(2)
        );
    }

    #[test]
    fn wheel_notches_handles_full_and_sub_notch_deltas() {
        assert_eq!(wheel_notches(0), 0);
        assert_eq!(wheel_notches(120), 1);
        assert_eq!(wheel_notches(-120), -1);
        assert_eq!(wheel_notches(240), 2);
        assert_eq!(wheel_notches(-360), -3);
        assert_eq!(wheel_notches(30), 1);
        assert_eq!(wheel_notches(-30), -1);
    }

    #[test]
    fn apply_scroll_offset_checks_viewport_bounds_and_adds_scroll() {
        let viewport = DipRect::new(10.0, 20.0, 100.0, 50.0);
        assert_eq!(apply_scroll_offset([9.9, 25.0], viewport, 12.0), None);
        assert_eq!(apply_scroll_offset([110.0, 25.0], viewport, 12.0), None);
        assert_eq!(apply_scroll_offset([20.0, 19.9], viewport, 12.0), None);
        assert_eq!(apply_scroll_offset([20.0, 70.0], viewport, 12.0), None);
        assert_eq!(
            apply_scroll_offset([10.0, 20.0], viewport, 0.0),
            Some([0.0, 0.0])
        );
        assert_eq!(
            apply_scroll_offset([35.0, 45.0], viewport, 30.0),
            Some([25.0, 55.0])
        );
    }

    #[test]
    fn app_icon_bitmap_eq_uses_size_and_arc_identity() {
        let raw: Arc<[u8]> = Arc::from([1u8, 2, 3, 4]);
        let a = AppIconBitmap {
            pixels: Arc::clone(&raw),
            size: [1, 1],
        };
        let b = AppIconBitmap {
            pixels: raw,
            size: [1, 1],
        };
        let c = AppIconBitmap {
            pixels: Arc::from([1u8, 2, 3, 4]),
            size: [1, 1],
        };
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn battery_percent_str_uses_plain_percent_without_emoji() {
        for p in [0u8, 16, 50, 100, 120] {
            let expected = percent_str(p);
            assert_eq!(battery_percent_str(p, false), expected);
            assert_eq!(battery_percent_str(p, true), expected);
            assert!(battery_percent_str(p, true).is_ascii());
        }
    }
}
