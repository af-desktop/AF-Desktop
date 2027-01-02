use std::{
    sync::{Arc, mpsc},
    vec::Vec,
};

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, Node, NodeId, Role, Tree, TreeId,
    TreeUpdate,
};
use af_components::{Block, Unit};
use af_contract::{
    media::MediaAction,
    settings::{HoverControlsMode, QuickControlButton},
};
use taffy::prelude::*;
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    Globalization::GetUserDefaultUILanguage,
};

use super::{
    media::{Activation, DecodedCover, Song},
    menu,
};
use crate::presentation::Rect;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Icon {
    Previous,
    Play,
    Pause,
    Next,
    OutputDevice,
    InputDevice,
    ApplicationVolume,
    Queue,
    QuickLaunch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Control {
    Playback(MediaAction),
    Menu(menu::Panel),
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Composition {
    artwork: bool,
    text: bool,
    note: bool,
    units: Vec<Unit>,
}

impl Composition {
    pub fn new(blocks: &[Block], connected: bool) -> Self {
        let units: Vec<_> = blocks
            .iter()
            .filter(|block| {
                block.visible
                    && (connected
                        || matches!(
                            block.unit,
                            Unit::QuickLaunch
                                | Unit::Metrics
                                | Unit::Timer
                                | Unit::OutputDevice
                                | Unit::InputDevice
                                | Unit::AppVolume
                        ))
            })
            .map(|block| block.unit)
            .collect();
        Self {
            artwork: connected && units.contains(&Unit::Cover),
            text: connected && units.contains(&Unit::TrackText),
            note: !connected && units.contains(&Unit::QuickLaunch),
            units,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Button {
    pub rect: Rect,
    pub icon: Icon,
    pub action: Option<Control>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum TaskbarControlId {
    Permanent(usize),
    Inline(usize),
    QuickLaunch,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_button_action_controls(
    buttons: &[Button],
    dpi: u32,
    is_playing: bool,
    output_tip: &str,
    input_tip: &str,
    volume_tip: &str,
    ql_title: &str,
    ql_hint: &str,
    inline: bool,
) -> Vec<af_widgets::ActionControl<TaskbarControlId>> {
    let scale = dpi.max(96) as f32 / 96.0;
    buttons
        .iter()
        .enumerate()
        .map(|(idx, button)| {
            let bounds = af_render::Rect::new(
                button.rect.x as f32 / scale,
                button.rect.y as f32 / scale,
                button.rect.w as f32 / scale,
                button.rect.h as f32 / scale,
            );
            let id = if !inline && button.icon == Icon::QuickLaunch {
                TaskbarControlId::QuickLaunch
            } else if inline {
                TaskbarControlId::Inline(idx)
            } else {
                TaskbarControlId::Permanent(idx)
            };
            let (icon_id, tip, gestures) = match button.icon {
                Icon::Previous => (
                    af_skin::IconId::Previous,
                    af_widgets::HoverTip::new("上一首", "单击切换上一首"),
                    af_widgets::GestureBinding::click_only(),
                ),
                Icon::Play | Icon::Pause => (
                    if button.icon == Icon::Pause {
                        af_skin::IconId::Pause
                    } else {
                        af_skin::IconId::Play
                    },
                    af_widgets::HoverTip::toggle(is_playing, "暂停", "播放", "单击播放或暂停"),
                    af_widgets::GestureBinding::click_only(),
                ),
                Icon::Next => (
                    af_skin::IconId::Next,
                    af_widgets::HoverTip::new("下一首", "单击切换下一首"),
                    af_widgets::GestureBinding::click_only(),
                ),
                Icon::OutputDevice => (
                    af_skin::IconId::OutputDevice,
                    af_widgets::HoverTip::new(output_tip.to_owned(), "滚轮切换 · 单击选择设备"),
                    af_widgets::GestureBinding::click_and_wheel(),
                ),
                Icon::InputDevice => (
                    af_skin::IconId::InputDevice,
                    af_widgets::HoverTip::new(input_tip.to_owned(), "滚轮切换 · 单击选择设备"),
                    af_widgets::GestureBinding::click_and_wheel(),
                ),
                Icon::ApplicationVolume => (
                    af_skin::IconId::AppVolume,
                    af_widgets::HoverTip::new(volume_tip.to_owned(), "滚轮调节音量 · 单击调节音量"),
                    af_widgets::GestureBinding::click_and_wheel(),
                ),
                Icon::Queue => (
                    af_skin::IconId::Queue,
                    af_widgets::HoverTip::new("播放队列", "单击打开播放队列"),
                    af_widgets::GestureBinding::click_only(),
                ),
                Icon::QuickLaunch => (
                    af_skin::IconId::QuickLaunch,
                    af_widgets::HoverTip::new(ql_title.to_owned(), ql_hint.to_owned()),
                    af_widgets::GestureBinding::click_and_wheel().with_double_click(),
                ),
            };
            af_widgets::ActionControl::new(id, bounds, icon_id, tip, gestures)
                .disabled(button.action.is_none())
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HitZone {
    Button(usize),
    Cover,
    Text,
    Lyrics,
    Spectrum,
    Metrics,
    Timer,
    Body,
    None,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct QuickControlConfig {
    pub items: [QuickControlButton; 7],
    pub len: u8,
}

impl Default for QuickControlConfig {
    fn default() -> Self {
        Self {
            items: QuickControlButton::ALL,
            len: QuickControlButton::ALL.len() as u8,
        }
    }
}

impl QuickControlConfig {
    pub(super) fn from_slice(src: &[QuickControlButton]) -> Self {
        if src.is_empty() {
            return Self::default();
        }
        let mut items = [QuickControlButton::PlayPause; 7];
        let mut len = 0_usize;
        for &btn in src {
            if len >= 7 {
                break;
            }
            if !items[..len].contains(&btn) {
                items[len] = btn;
                len += 1;
            }
        }
        if len == 0 {
            Self::default()
        } else {
            Self {
                items,
                len: len as u8,
            }
        }
    }

    pub(super) fn as_slice(&self) -> &[QuickControlButton] {
        &self.items[..(self.len as usize).min(self.items.len())]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FrameOptions {
    pub hide_playback_buttons: bool,
    pub inline_controls: bool,
    pub bottom_progress: bool,
    pub cover_aspect: Option<f32>,
    pub spectrum_pref_dip: f32,
    pub spectrum_min_dip: f32,
    pub metrics_pref_dip: f32,
    pub metrics_min_dip: f32,
    pub timer_pref_dip: f32,
    pub timer_min_dip: f32,
    pub button_dip: f32,
    pub button_gap_dip: f32,
    pub quick_control_buttons: QuickControlConfig,
    pub queue_supported: bool,
}

pub(super) fn inline_controls_min_width_dip(button_dip: f32, button_gap_dip: f32) -> f32 {
    3.0 * button_dip.max(1.0) + 2.0 * button_gap_dip.max(0.0) + 8.0
}

impl FrameOptions {
    /// 由偏好配置、皮肤 Token 与媒体/编辑状态统一构造任务栏 `FrameOptions`，
    /// 供宿主渲染与离屏验收/像素门禁共用，确保 `External` 与 `InlineBlur` 均隐藏常态播放键。
    pub(super) fn from_prefs(
        prefs: &super::preferences::Preferences,
        skin: &af_skin::Skin,
        has_song: bool,
        edit_mode: bool,
        cover_aspect: Option<f32>,
        metrics_count: usize,
    ) -> Self {
        let hover_mode =
            super::preferences::effective_hover_controls_mode(prefs.media_bar.hover_controls_mode);
        let (metrics_pref_dip, metrics_min_dip) = af_widgets::MetricsView::preferred_width_dip(
            metrics_count.max(1),
            super::render::map_metrics_layout(prefs.metrics.mode),
            super::render::map_metrics_style(prefs.metrics.style),
            skin,
        );
        let (timer_pref_dip, timer_min_dip) =
            af_widgets::TaskbarTimerView::preferred_width_dip_for_style(
                prefs.timer.size_tier,
                prefs.timer.visual_style,
                5,
                skin,
            );
        let spectrum_pref_dip = af_widgets::SpectrumView::preferred_width_dip(
            super::render::map_spectrum_style(prefs.media_bar.spectrum_style),
            usize::from(prefs.media_bar.spectrum_bands),
        );
        Self {
            // 100% 所见即所得：常驻播放控制块完全由布局中 `Unit::Playback` 的显隐开关决定，
            // 正常模式与编辑模式保持严格一致，绝不在编辑模式凭空冒出幽灵按钮。
            hide_playback_buttons: false,
            inline_controls: hover_mode == HoverControlsMode::InlineBlur && has_song && !edit_mode,
            bottom_progress: prefs.media_bar.bottom_progress_bar,
            cover_aspect,
            spectrum_pref_dip,
            spectrum_min_dip: skin.controls.spectrum_min_width_dip,
            metrics_pref_dip,
            metrics_min_dip,
            timer_pref_dip,
            timer_min_dip,
            button_dip: skin.controls.taskbar_button_dip,
            button_gap_dip: skin.controls.taskbar_button_gap_dip,
            quick_control_buttons: QuickControlConfig::from_slice(
                &prefs.media_bar.quick_control_buttons,
            ),
            queue_supported: true,
        }
    }
}

impl Default for FrameOptions {
    fn default() -> Self {
        let ctrl = af_skin::ControlTokens::default();
        Self {
            hide_playback_buttons: false,
            inline_controls: false,
            bottom_progress: false,
            cover_aspect: None,
            spectrum_pref_dip: ctrl.spectrum_width_dip,
            spectrum_min_dip: ctrl.spectrum_min_width_dip,
            metrics_pref_dip: ctrl.metric_min_width_dip,
            metrics_min_dip: ctrl.metric_min_width_dip * 0.72,
            timer_pref_dip: 75.0,
            timer_min_dip: 65.0,
            button_dip: ctrl.taskbar_button_dip,
            button_gap_dip: ctrl.taskbar_button_gap_dip,
            quick_control_buttons: QuickControlConfig::default(),
            queue_supported: true,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Frame {
    pub dpi: u32,
    pub vertical: bool,
    pub slot: Rect,
    pub body: Rect,
    pub cover: Option<Rect>,
    pub text: Option<Rect>,
    pub lyrics: Option<Rect>,
    pub spectrum: Option<Rect>,
    pub metrics: Option<Rect>,
    pub timer: Option<Rect>,
    pub bottom_progress: Option<Rect>,
    pub inline_zone: Option<Rect>,
    pub buttons: Vec<Button>,
    pub inline_buttons: Vec<Button>,
}

impl Frame {
    #[cfg(test)]
    pub fn new(
        slot: Rect,
        vertical: bool,
        dpi: u32,
        song: Option<&Song>,
        composition: &Composition,
    ) -> Option<Self> {
        Self::new_with_options(
            slot,
            vertical,
            dpi,
            song,
            composition,
            FrameOptions::default(),
        )
    }

    pub fn new_with_options(
        slot: Rect,
        vertical: bool,
        dpi: u32,
        song: Option<&Song>,
        composition: &Composition,
        options: FrameOptions,
    ) -> Option<Self> {
        let mut body = slot;
        let dip = |n: f32| (n * dpi as f32 / 96.0).round();
        let (main, cross_total) = if vertical {
            (body.h, body.w)
        } else {
            (body.w, body.h)
        };
        let pad_main = dip(2.);
        let pad_cross = dip(0.);
        let gap = dip(3.);
        let bp_thick = if options.bottom_progress && song.is_some() {
            let candidate = dip(2.5).max(1.);
            if cross_total as f32 - 2. * pad_cross - candidate >= dip(12.) {
                candidate
            } else {
                0.
            }
        } else {
            0.
        };
        let cross = cross_total as f32 - 2. * pad_cross;
        let button_size = dip(options.button_dip).min(cross);
        let cover_cross = cross;
        let inline_min = if options.inline_controls && !vertical {
            dip(inline_controls_min_width_dip(
                options.button_dip,
                options.button_gap_dip,
            ))
        } else {
            0.
        };
        let text_min = dip(if vertical { 32. } else { 60. }).max(inline_min);
        let lyrics_min = dip(if vertical { 36. } else { 72. }).max(inline_min);
        let lyrics_pref = dip(if vertical { 48. } else { 160. }).max(lyrics_min);
        let spectrum_pref = dip(if vertical {
            options.spectrum_pref_dip.min(104.)
        } else {
            options.spectrum_pref_dip
        });
        let spectrum_min = dip(if vertical {
            44.
        } else {
            options.spectrum_min_dip
        });
        let metrics_pref = dip(if vertical {
            34.
        } else {
            options.metrics_pref_dip
        });
        let metrics_min = dip(if vertical {
            26.
        } else {
            options.metrics_min_dip
        });
        let timer_pref = dip(if vertical {
            42.
        } else {
            options.timer_pref_dip
        });
        let timer_min = dip(if vertical { 34. } else { options.timer_min_dip });
        let available = main as f32 - 2. * pad_main;
        if cross < dip(12.) || available < dip(14.) {
            return None;
        }
        let [cover_w_pref, cover_h_pref] = if vertical {
            let max_h = (available * 0.32).max(cover_cross);
            af_widgets::adaptive_cover_size_from_aspect(
                options.cover_aspect,
                cover_cross,
                max_h,
                af_widgets::CoverAdaptivePolicy::TaskbarVertical,
            )
        } else {
            let max_w = (available * 0.32).max(cover_cross);
            af_widgets::adaptive_cover_size_from_aspect(
                options.cover_aspect,
                max_w,
                cover_cross,
                af_widgets::CoverAdaptivePolicy::Taskbar,
            )
        };
        let cover_main_pref = if vertical { cover_h_pref } else { cover_w_pref };
        let quick_launch_size = dip(30.).min(cross).min(available);
        let show_play = !options.hide_playback_buttons
            && song.is_some()
            && composition.units.contains(&Unit::Playback)
            && available >= button_size + gap + dip(14.);
        let text_size = composition
            .text
            .then(|| text_min.min(available - if show_play { button_size + gap } else { 0. }));
        let mut budget = available - text_size.unwrap_or(0.);
        let mut count = usize::from(text_size.is_some());
        let reserve = |budget: &mut f32, count: &mut usize, size: f32, items: usize| {
            let gaps = items - usize::from(*count == 0);
            let required = size * items as f32 + gap * gaps as f32;
            if required > *budget {
                return false;
            }
            *budget -= required;
            *count += items;
            true
        };
        let reserve_flex =
            |budget: &mut f32, count: &mut usize, pref: f32, min: f32| -> Option<f32> {
                let gap_cost = if *count == 0 { 0. } else { gap };
                if pref + gap_cost <= *budget {
                    *budget -= pref + gap_cost;
                    *count += 1;
                    Some(pref)
                } else if min + gap_cost <= *budget {
                    *budget -= min + gap_cost;
                    *count += 1;
                    Some(min)
                } else {
                    None
                }
            };
        if show_play {
            reserve(&mut budget, &mut count, button_size, 1);
        }
        let cover_main = if composition.artwork {
            if reserve(&mut budget, &mut count, cover_main_pref, 1) {
                Some(cover_main_pref)
            } else if cover_main_pref > cover_cross
                && reserve(&mut budget, &mut count, cover_cross, 1)
            {
                Some(cover_cross)
            } else {
                None
            }
        } else {
            None
        };
        let show_skips = show_play && reserve(&mut budget, &mut count, button_size, 2);

        enum Planned {
            Lyrics(f32),
            Spectrum(f32),
            Metrics(f32),
            Timer(f32),
            Button(Icon, Option<Control>),
        }

        let mut planned = Vec::new();
        let mut has_lyrics = false;
        let mut has_spectrum = false;
        let mut has_metrics = false;
        let mut has_timer = false;
        let mut has_quick_launch = false;
        let mut has_playback = false;
        let mut has_output_device = false;
        let mut has_input_device = false;
        let mut has_app_volume = false;
        let mut has_queue = false;
        let share_text_lyrics =
            song.is_some() && composition.text && composition.units.contains(&Unit::Lyrics);
        for unit in &composition.units {
            use menu::Panel;
            match unit {
                Unit::QuickLaunch if song.is_none() && !has_quick_launch => {
                    if reserve(&mut budget, &mut count, quick_launch_size, 1) {
                        has_quick_launch = true;
                        planned.push(Planned::Button(
                            Icon::QuickLaunch,
                            Some(Control::Menu(Panel::QuickLaunch)),
                        ));
                    }
                }
                Unit::Playback if show_play && !has_playback => {
                    if let Some(song) = song {
                        has_playback = true;
                        if show_skips {
                            planned.push(Planned::Button(
                                Icon::Previous,
                                song.supports(MediaAction::Previous)
                                    .then_some(Control::Playback(MediaAction::Previous)),
                            ));
                        }
                        planned.push(Planned::Button(
                            if song.playing {
                                Icon::Pause
                            } else {
                                Icon::Play
                            },
                            song.play_button().map(Control::Playback),
                        ));
                        if show_skips {
                            planned.push(Planned::Button(
                                Icon::Next,
                                song.supports(MediaAction::Next)
                                    .then_some(Control::Playback(MediaAction::Next)),
                            ));
                        }
                    }
                }
                Unit::OutputDevice if !has_output_device => {
                    if reserve(&mut budget, &mut count, button_size, 1) {
                        has_output_device = true;
                        planned.push(Planned::Button(
                            Icon::OutputDevice,
                            Some(Control::Menu(Panel::Audio(Some(
                                af_audio::device::Direction::Output,
                            )))),
                        ));
                    }
                }
                Unit::InputDevice if !has_input_device => {
                    if reserve(&mut budget, &mut count, button_size, 1) {
                        has_input_device = true;
                        planned.push(Planned::Button(
                            Icon::InputDevice,
                            Some(Control::Menu(Panel::Audio(Some(
                                af_audio::device::Direction::Input,
                            )))),
                        ));
                    }
                }
                Unit::AppVolume if !has_app_volume => {
                    if reserve(&mut budget, &mut count, button_size, 1) {
                        has_app_volume = true;
                        planned.push(Planned::Button(
                            Icon::ApplicationVolume,
                            Some(Control::Menu(Panel::Applications)),
                        ));
                    }
                }
                Unit::Queue if song.is_some() && !has_queue => {
                    if reserve(&mut budget, &mut count, button_size, 1) {
                        has_queue = true;
                        planned.push(Planned::Button(
                            Icon::Queue,
                            options
                                .queue_supported
                                .then_some(Control::Menu(Panel::Context)),
                        ));
                    }
                }
                Unit::Lyrics if song.is_some() && !has_lyrics && !share_text_lyrics => {
                    if let Some(size) =
                        reserve_flex(&mut budget, &mut count, lyrics_pref, lyrics_min)
                    {
                        has_lyrics = true;
                        planned.push(Planned::Lyrics(size));
                    }
                }
                Unit::Spectrum if song.is_some() && !has_spectrum => {
                    let gap_cost = if count == 0 { 0. } else { gap };
                    if spectrum_min + gap_cost <= budget {
                        let text_comfort_extra = if !vertical {
                            text_size.map_or(0., |ts| (dip(96.) - ts).max(0.))
                        } else {
                            0.
                        };
                        let avail = budget - gap_cost;
                        let max_for_spec =
                            (avail - text_comfort_extra).max(spectrum_min).min(avail);
                        let alloc = spectrum_pref.min(max_for_spec).max(spectrum_min);
                        budget -= alloc + gap_cost;
                        count += 1;
                        has_spectrum = true;
                        planned.push(Planned::Spectrum(alloc));
                    }
                }
                Unit::Metrics if !has_metrics => {
                    if let Some(size) =
                        reserve_flex(&mut budget, &mut count, metrics_pref, metrics_min)
                    {
                        has_metrics = true;
                        planned.push(Planned::Metrics(size));
                    }
                }
                Unit::Timer if !has_timer => {
                    if let Some(size) = reserve_flex(&mut budget, &mut count, timer_pref, timer_min)
                    {
                        has_timer = true;
                        planned.push(Planned::Timer(size));
                    }
                }
                _ => {}
            }
        }
        if count == 0 {
            return None;
        }
        if song.is_none() {
            let length = ((available - budget + 2. * pad_main).round() as i32).clamp(1, main);
            if vertical {
                body.h = length;
            } else {
                body.w = length;
            }
        }
        let size = |w, h| Size {
            width: length(w),
            height: length(h),
        };
        let mut tree = TaffyTree::<()>::new();
        let cover = if let Some(cover_main) = cover_main {
            let (cover_w, cover_h) = if vertical {
                (cover_cross, cover_main)
            } else {
                (cover_main, cover_cross)
            };
            Some(
                tree.new_leaf(Style {
                    size: size(cover_w, cover_h),
                    flex_shrink: 0.,
                    ..Default::default()
                })
                .ok()?,
            )
        } else {
            None
        };
        let text = if let Some(text_size) = text_size {
            let text_min_len = text_size.max(0.);
            Some(
                tree.new_leaf(Style {
                    size: if vertical {
                        size(cross, text_min_len)
                    } else {
                        Size {
                            width: auto(),
                            height: length(cross),
                        }
                    },
                    min_size: if vertical {
                        Size {
                            width: length(cross),
                            height: length(text_min_len),
                        }
                    } else {
                        Size {
                            width: length(text_min_len),
                            height: length(cross),
                        }
                    },
                    flex_grow: if vertical { 0. } else { 1. },
                    ..Default::default()
                })
                .ok()?,
            )
        } else {
            None
        };
        let mut button_nodes = Vec::new();
        let mut lyrics_node = None;
        let mut spectrum_node = None;
        let mut metrics_node = None;
        let mut timer_node = None;
        let lyrics_grow = !vertical && text.is_none() && song.is_some();
        for item in planned {
            match item {
                Planned::Lyrics(len) => {
                    let node = tree
                        .new_leaf(Style {
                            size: if vertical {
                                size(cross, len)
                            } else if lyrics_grow {
                                Size {
                                    width: auto(),
                                    height: length(cross),
                                }
                            } else {
                                size(len, cross)
                            },
                            flex_grow: if lyrics_grow { 1. } else { 0. },
                            flex_shrink: 0.,
                            ..Default::default()
                        })
                        .ok()?;
                    lyrics_node = Some(node);
                }
                Planned::Spectrum(len) => {
                    let node = tree
                        .new_leaf(Style {
                            size: if vertical {
                                size(cross, len)
                            } else {
                                size(len, cross)
                            },
                            flex_shrink: 0.,
                            ..Default::default()
                        })
                        .ok()?;
                    spectrum_node = Some(node);
                }
                Planned::Metrics(len) => {
                    let node = tree
                        .new_leaf(Style {
                            size: if vertical {
                                size(cross, len)
                            } else {
                                size(len, cross)
                            },
                            flex_shrink: 0.,
                            ..Default::default()
                        })
                        .ok()?;
                    metrics_node = Some(node);
                }
                Planned::Timer(len) => {
                    let node = tree
                        .new_leaf(Style {
                            size: if vertical {
                                size(cross, len)
                            } else {
                                size(len, cross)
                            },
                            flex_shrink: 0.,
                            ..Default::default()
                        })
                        .ok()?;
                    timer_node = Some(node);
                }
                Planned::Button(icon, action) => {
                    let slot_size = if song.is_none() && icon == Icon::QuickLaunch {
                        quick_launch_size
                    } else {
                        button_size
                    };
                    let node = tree
                        .new_leaf(Style {
                            size: size(slot_size, slot_size),
                            flex_shrink: 0.,
                            ..Default::default()
                        })
                        .ok()?;
                    button_nodes.push((node, icon, action));
                }
            }
        }
        let mut children = Vec::new();
        let mut ordered_buttons = Vec::with_capacity(button_nodes.len());
        let mut cover_emitted = false;
        let mut shared_slot_emitted = false;
        let mut text_emitted = false;
        let mut lyrics_emitted = false;
        let mut playback_emitted = false;
        let mut output_device_emitted = false;
        let mut input_device_emitted = false;
        let mut app_volume_emitted = false;
        let mut queue_emitted = false;
        let mut quick_launch_emitted = false;
        let mut spectrum_emitted = false;
        let mut metrics_emitted = false;
        let mut timer_emitted = false;
        for unit in &composition.units {
            match unit {
                Unit::Cover if !cover_emitted => {
                    if let Some(node) = cover {
                        cover_emitted = true;
                        children.push(node);
                    }
                }
                Unit::TrackText | Unit::Lyrics if share_text_lyrics && !shared_slot_emitted => {
                    if let Some(node) = text {
                        shared_slot_emitted = true;
                        children.push(node);
                    }
                }
                Unit::TrackText if !share_text_lyrics && !text_emitted => {
                    if let Some(node) = text {
                        text_emitted = true;
                        children.push(node);
                    }
                }
                Unit::Lyrics if !share_text_lyrics && !lyrics_emitted => {
                    if let Some(node) = lyrics_node {
                        lyrics_emitted = true;
                        children.push(node);
                    }
                }
                Unit::Playback if !playback_emitted => {
                    playback_emitted = true;
                    for &(node, icon, action) in &button_nodes {
                        if matches!(icon, Icon::Previous | Icon::Play | Icon::Pause | Icon::Next) {
                            children.push(node);
                            ordered_buttons.push((node, icon, action));
                        }
                    }
                }
                Unit::OutputDevice if !output_device_emitted => {
                    output_device_emitted = true;
                    for &(node, icon, action) in &button_nodes {
                        if icon == Icon::OutputDevice {
                            children.push(node);
                            ordered_buttons.push((node, icon, action));
                        }
                    }
                }
                Unit::InputDevice if !input_device_emitted => {
                    input_device_emitted = true;
                    for &(node, icon, action) in &button_nodes {
                        if icon == Icon::InputDevice {
                            children.push(node);
                            ordered_buttons.push((node, icon, action));
                        }
                    }
                }
                Unit::AppVolume if !app_volume_emitted => {
                    app_volume_emitted = true;
                    for &(node, icon, action) in &button_nodes {
                        if icon == Icon::ApplicationVolume {
                            children.push(node);
                            ordered_buttons.push((node, icon, action));
                        }
                    }
                }
                Unit::Queue if !queue_emitted => {
                    queue_emitted = true;
                    for &(node, icon, action) in &button_nodes {
                        if icon == Icon::Queue {
                            children.push(node);
                            ordered_buttons.push((node, icon, action));
                        }
                    }
                }
                Unit::QuickLaunch if !quick_launch_emitted => {
                    quick_launch_emitted = true;
                    for &(node, icon, action) in &button_nodes {
                        if icon == Icon::QuickLaunch {
                            children.push(node);
                            ordered_buttons.push((node, icon, action));
                        }
                    }
                }
                Unit::Spectrum if !spectrum_emitted => {
                    if let Some(node) = spectrum_node {
                        spectrum_emitted = true;
                        children.push(node);
                    }
                }
                Unit::Metrics if !metrics_emitted => {
                    if let Some(node) = metrics_node {
                        metrics_emitted = true;
                        children.push(node);
                    }
                }
                Unit::Timer if !timer_emitted => {
                    if let Some(node) = timer_node {
                        timer_emitted = true;
                        children.push(node);
                    }
                }
                _ => {}
            }
        }
        let root = tree
            .new_with_children(
                Style {
                    size: size(body.w as f32, body.h as f32),
                    padding: if vertical {
                        taffy::geometry::Rect {
                            left: length(pad_cross),
                            right: length(pad_cross),
                            top: length(pad_main),
                            bottom: length(pad_main),
                        }
                    } else {
                        taffy::geometry::Rect {
                            left: length(pad_main),
                            right: length(pad_main),
                            top: length(pad_cross),
                            bottom: length(pad_cross),
                        }
                    },
                    gap: Size {
                        width: length(gap),
                        height: length(gap),
                    },
                    flex_direction: if vertical {
                        FlexDirection::Column
                    } else {
                        FlexDirection::Row
                    },
                    align_items: AlignItems::CENTER,
                    justify_content: if vertical {
                        JustifyContent::CENTER
                    } else {
                        JustifyContent::FLEX_START
                    },
                    ..Default::default()
                },
                &children,
            )
            .ok()?;
        tree.compute_layout(root, Size::MAX_CONTENT).ok()?;
        let rect = |id| {
            let item = tree.layout(id).ok()?;
            Some(Rect {
                x: body.x + item.location.x.round() as i32,
                y: body.y + item.location.y.round() as i32,
                w: item.size.width.round() as i32,
                h: item.size.height.round() as i32,
            })
        };
        let bottom_progress = if bp_thick > 0. {
            let bp_h = (bp_thick as i32).max(1);
            // 内缩避开 8 DIP 左右圆角（同时避开左端封面圆角）与 1px 外边框。
            let inset = (dip(8.) as i32).min(if vertical { body.h / 4 } else { body.w / 4 });
            let edge_inset = (dip(2.5) as i32).max(1);
            Some(if vertical {
                Rect {
                    x: body.x + edge_inset.min((body.w - bp_h).max(0)),
                    y: body.y + inset,
                    w: bp_h.min(body.w),
                    h: (body.h - inset * 2).max(1),
                }
            } else {
                Rect {
                    x: body.x + inset,
                    y: body.y + (body.h - bp_h - edge_inset).max(0),
                    w: (body.w - inset * 2).max(1),
                    h: bp_h.min(body.h),
                }
            })
        } else {
            None
        };
        let mut buttons = Vec::with_capacity(ordered_buttons.len());
        for (node, icon, action) in ordered_buttons {
            if let Some(button_rect) = rect(node) {
                buttons.push(Button {
                    rect: button_rect,
                    icon,
                    action,
                });
            }
        }
        let text_rect = text.and_then(rect);
        let lyrics_rect = if share_text_lyrics {
            text_rect
        } else {
            lyrics_node.and_then(rect)
        };
        let inline_zone = match (text_rect, lyrics_rect) {
            (Some(t), Some(l)) => Some(union_rect(t, l)),
            (Some(t), None) => Some(t),
            (None, Some(l)) => Some(l),
            (None, None) => None,
        };
        let inline_buttons = if options.inline_controls
            && let Some(zone) = inline_zone
            && let Some(song) = song
        {
            build_inline_buttons(
                zone,
                vertical,
                dpi,
                song,
                options.button_dip,
                options.button_gap_dip,
                options.quick_control_buttons.as_slice(),
                options.queue_supported,
            )
        } else {
            Vec::new()
        };
        Some(Self {
            dpi,
            vertical,
            slot,
            body,
            cover: cover.and_then(rect),
            text: text_rect,
            lyrics: lyrics_rect,
            spectrum: spectrum_node.and_then(rect),
            metrics: metrics_node.and_then(rect),
            timer: timer_node.and_then(rect),
            bottom_progress,
            inline_zone,
            buttons,
            inline_buttons,
        })
    }

    pub fn in_inline_zone(&self, point: POINT) -> bool {
        self.inline_zone
            .is_some_and(|r| r.contains(point.x, point.y))
    }

    pub fn hit_inline_button(&self, point: POINT) -> Option<usize> {
        self.inline_buttons
            .iter()
            .position(|button| button.rect.contains(point.x, point.y))
    }

    pub fn hit_zone(&self, point: POINT) -> HitZone {
        if let Some(index) = self
            .buttons
            .iter()
            .position(|button| button.rect.contains(point.x, point.y))
        {
            return HitZone::Button(index);
        }
        if self.cover.is_some_and(|r| r.contains(point.x, point.y)) {
            return HitZone::Cover;
        }
        if self.metrics.is_some_and(|r| r.contains(point.x, point.y)) {
            return HitZone::Metrics;
        }
        if self.timer.is_some_and(|r| r.contains(point.x, point.y)) {
            return HitZone::Timer;
        }
        if self.lyrics.is_some_and(|r| r.contains(point.x, point.y)) {
            return HitZone::Lyrics;
        }
        if self.text.is_some_and(|r| r.contains(point.x, point.y)) {
            return HitZone::Text;
        }
        if self.spectrum.is_some_and(|r| r.contains(point.x, point.y)) {
            return HitZone::Spectrum;
        }
        if self.body.contains(point.x, point.y) {
            return HitZone::Body;
        }
        HitZone::None
    }

    #[allow(dead_code)]
    pub(super) fn member_rect(&self, member: &str) -> Option<Rect> {
        match member {
            "cover" => self.cover,
            "track_text" | "media" => self.text,
            "lyrics" => self.lyrics,
            "spectrum" => self.spectrum,
            "metrics" => self.metrics,
            "timer" => self.timer,
            "quick_launch" => self
                .buttons
                .iter()
                .find(|b| b.icon == Icon::QuickLaunch)
                .map(|b| b.rect),
            "playback" => {
                let mut acc: Option<Rect> = None;
                for button in &self.buttons {
                    if button.icon != Icon::QuickLaunch {
                        acc = Some(match acc {
                            Some(prev) => union_rect(prev, button.rect),
                            None => button.rect,
                        });
                    }
                }
                acc
            }
            _ => None,
        }
    }
}

pub(super) struct Visible {
    pub frame: Frame,
    pub composition: Composition,
    pub song: Option<Arc<Song>>,
    pub cover: Option<DecodedCover>,
    token: Arc<()>,
    first_button: u64,
}

impl Visible {
    pub fn new(
        frame: Frame,
        composition: Composition,
        song: Option<Arc<Song>>,
        cover: Option<DecodedCover>,
        first_button: u64,
    ) -> Self {
        Self {
            frame,
            composition,
            song,
            cover,
            token: Arc::new(()),
            first_button,
        }
    }

    pub fn hit(&self, point: POINT) -> Option<NodeId> {
        self.frame
            .buttons
            .iter()
            .position(|button| button.action.is_some() && button.rect.contains(point.x, point.y))
            .map(|index| NodeId(self.first_button + index as u64))
    }

    pub fn button(&self, node: NodeId) -> Option<&Button> {
        let index = usize::try_from(node.0.checked_sub(self.first_button)?).ok()?;
        self.frame.buttons.get(index)
    }

    pub fn note(&self) -> Option<Rect> {
        self.frame
            .buttons
            .iter()
            .find(|button| button.icon == Icon::QuickLaunch)
            .map(|button| button.rect)
    }

    pub fn lifetime(&self) -> std::sync::Weak<()> {
        Arc::downgrade(&self.token)
    }

    pub fn activate(&self, node: NodeId) -> Option<Activation> {
        let Control::Playback(action) = self.button(node)?.action? else {
            return None;
        };
        Some(Activation {
            visible: self.lifetime(),
            song: self.song.clone()?,
            action,
            _guard: None,
        })
    }

    pub fn activate_inline(&self, index: usize) -> Option<Activation> {
        let Control::Playback(action) = self.frame.inline_buttons.get(index)?.action? else {
            return None;
        };
        Some(Activation {
            visible: self.lifetime(),
            song: self.song.clone()?,
            action,
            _guard: None,
        })
    }
}

fn union_rect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w).max(b.x + b.w);
    let y1 = (a.y + a.h).max(b.y + b.h);
    Rect {
        x: x0,
        y: y0,
        w: (x1 - x0).max(0),
        h: (y1 - y0).max(0),
    }
}

const fn inline_button_priority(btn: QuickControlButton) -> u8 {
    match btn {
        QuickControlButton::PlayPause => 0,
        QuickControlButton::Previous => 1,
        QuickControlButton::Next => 2,
        QuickControlButton::AppVolume => 3,
        QuickControlButton::OutputDevice => 4,
        QuickControlButton::Queue => 5,
        QuickControlButton::InputDevice => 6,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_inline_buttons(
    zone: Rect,
    vertical: bool,
    dpi: u32,
    song: &Song,
    button_dip: f32,
    button_gap_dip: f32,
    configured: &[QuickControlButton],
    queue_supported: bool,
) -> Vec<Button> {
    let dip = |n: f32| (n * dpi as f32 / 96.0).round();
    let (zone_main, zone_cross) = if vertical {
        (zone.h, zone.w)
    } else {
        (zone.w, zone.h)
    };
    if zone_main <= 0 || zone_cross <= 0 {
        return Vec::new();
    }

    // 与栏外悬停控制条（External）严格共用同一份默认/用户勾选的快捷控制清单。
    let source = if configured.is_empty() {
        QuickControlButton::ALL.as_slice()
    } else {
        configured
    };

    let mut candidates: Vec<(QuickControlButton, Icon, Option<Control>)> =
        Vec::with_capacity(source.len().min(7));
    for &btn in source {
        if candidates.iter().any(|(existing, _, _)| *existing == btn) {
            continue;
        }
        let spec = match btn {
            QuickControlButton::Previous => (
                Icon::Previous,
                song.supports(MediaAction::Previous)
                    .then_some(Control::Playback(MediaAction::Previous)),
            ),
            QuickControlButton::PlayPause => (
                if song.playing {
                    Icon::Pause
                } else {
                    Icon::Play
                },
                song.play_button().map(Control::Playback),
            ),
            QuickControlButton::Next => (
                Icon::Next,
                song.supports(MediaAction::Next)
                    .then_some(Control::Playback(MediaAction::Next)),
            ),
            QuickControlButton::OutputDevice => (
                Icon::OutputDevice,
                Some(Control::Menu(menu::Panel::Audio(Some(
                    af_audio::device::Direction::Output,
                )))),
            ),
            QuickControlButton::InputDevice => (
                Icon::InputDevice,
                Some(Control::Menu(menu::Panel::Audio(Some(
                    af_audio::device::Direction::Input,
                )))),
            ),
            QuickControlButton::AppVolume => (
                Icon::ApplicationVolume,
                Some(Control::Menu(menu::Panel::Applications)),
            ),
            QuickControlButton::Queue => {
                if !queue_supported {
                    continue;
                }
                (Icon::Queue, Some(Control::Menu(menu::Panel::Context)))
            }
        };
        candidates.push((btn, spec.0, spec.1));
    }
    if candidates.is_empty() {
        candidates.push((
            QuickControlButton::PlayPause,
            if song.playing {
                Icon::Pause
            } else {
                Icon::Play
            },
            song.play_button().map(Control::Playback),
        ));
    }

    let mut ib_size = dip(button_dip.max(1.0))
        .min(zone_cross as f32)
        .round()
        .max(1.0) as i32;
    let mut ib_gap = dip(button_gap_dip.max(0.0)).round().max(0.0) as i32;
    let pad = dip(8.).round() as i32;
    let can_fit_full = |n: i32| n * ib_size + (n - 1).max(0) * ib_gap + pad <= zone_main;

    // 宽敞时完整展示全部已配置按钮；窄宽时按优先级自适应裁减并保底保留至少 1 个（优先 PlayPause）。
    let mut max_fit = 1usize;
    for n in 1..=candidates.len() {
        if can_fit_full(n as i32) {
            max_fit = n;
        } else {
            break;
        }
    }
    let specs: Vec<(Icon, Option<Control>)> = if candidates.len() <= max_fit {
        candidates
            .into_iter()
            .map(|(_, icon, action)| (icon, action))
            .collect()
    } else {
        let mut by_priority: Vec<(usize, u8)> = candidates
            .iter()
            .enumerate()
            .map(|(idx, (btn, _, _))| (idx, inline_button_priority(*btn)))
            .collect();
        by_priority.sort_by_key(|&(idx, prio)| (prio, idx));
        let mut keep = vec![false; candidates.len()];
        for &(idx, _) in by_priority.iter().take(max_fit.max(1)) {
            keep[idx] = true;
        }
        candidates
            .into_iter()
            .enumerate()
            .filter_map(|(idx, (_, icon, action))| keep[idx].then_some((icon, action)))
            .collect()
    };

    let count = specs.len() as i32;
    let total_span = |size: i32, gap: i32| size * count + gap * (count - 1);
    if total_span(ib_size, ib_gap) > zone_main {
        let avail_gap = (zone_main - ib_size * count).max(0);
        ib_gap = (avail_gap / (count - 1).max(1)).min(ib_gap);
    }
    if total_span(ib_size, ib_gap) > zone_main {
        let gap_total = ib_gap * (count - 1);
        if zone_main > gap_total {
            ib_size = ((zone_main - gap_total) / count).max(1);
        } else {
            ib_gap = 0;
            ib_size = (zone_main / count).max(1);
        }
    }
    ib_size = ib_size.clamp(1, zone_cross.max(1));

    let span = total_span(ib_size, ib_gap);
    let main_origin = if vertical { zone.y } else { zone.x } + (zone_main - span) / 2;
    let cross_origin = if vertical { zone.x } else { zone.y } + (zone_cross - ib_size) / 2;
    let step = ib_size + ib_gap;

    specs
        .into_iter()
        .enumerate()
        .map(|(index, (icon, action))| {
            let offset = main_origin + index as i32 * step;
            let rect = if vertical {
                Rect {
                    x: cross_origin,
                    y: offset,
                    w: ib_size,
                    h: ib_size,
                }
            } else {
                Rect {
                    x: offset,
                    y: cross_origin,
                    w: ib_size,
                    h: ib_size,
                }
            };
            Button { rect, icon, action }
        })
        .collect()
}

struct Initial(TreeUpdate);

impl ActivationHandler for Initial {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        Some(self.0.clone())
    }
}

struct Actions(mpsc::SyncSender<NodeId>);

impl ActionHandler for Actions {
    fn do_action(&mut self, request: ActionRequest) {
        if request.action == Action::Click && request.target_tree == TreeId::ROOT {
            let _ = self.0.try_send(request.target_node);
        }
    }
}

pub(super) struct Accessible {
    adapter: accesskit_windows::Adapter,
    tree: Initial,
    pub actions: mpsc::Receiver<NodeId>,
    locale: usize,
}

impl Accessible {
    pub fn new(hwnd: HWND) -> Self {
        let (send, actions) = mpsc::sync_channel(8);
        let adapter =
            accesskit_windows::Adapter::new(accesskit_windows::HWND(hwnd.0), false, Actions(send));
        let locale = system_locale();
        Self {
            adapter,
            tree: Initial(tree(None, locale)),
            actions,
            locale,
        }
    }

    pub fn object(
        &mut self,
        w: WPARAM,
        l: LPARAM,
    ) -> Option<impl Into<accesskit_windows::LRESULT> + use<>> {
        self.adapter.handle_wm_getobject(
            accesskit_windows::WPARAM(w.0),
            accesskit_windows::LPARAM(l.0),
            &mut self.tree,
        )
    }

    pub fn update(&mut self, visible: Option<&Visible>) -> Option<accesskit_windows::QueuedEvents> {
        self.tree.0 = tree(visible, self.locale);
        self.adapter.update_if_active(|| self.tree.0.clone())
    }
}

pub(super) fn system_locale() -> usize {
    // SAFETY: 此函数只读取系统界面语言，不接收指针。
    let language = unsafe { GetUserDefaultUILanguage() };
    match language & 0x3ff {
        4 if matches!(language >> 10, 1 | 3 | 5) => 1,
        4 => 0,
        0x2a => 3,
        _ => 2,
    }
}

fn tree(visible: Option<&Visible>, locale: usize) -> TreeUpdate {
    let labels = [
        [
            "媒体栏",
            "上一曲",
            "播放",
            "暂停",
            "下一曲",
            "输出设备",
            "输入设备",
            "应用音量",
            "播放队列",
            "快速启动",
        ],
        [
            "媒體列",
            "上一首",
            "播放",
            "暫停",
            "下一首",
            "輸出裝置",
            "輸入裝置",
            "應用程式音量",
            "播放佇列",
            "快速啟動",
        ],
        [
            "Media bar",
            "Previous track",
            "Play",
            "Pause",
            "Next track",
            "Output device",
            "Input device",
            "Application volume",
            "Playback queue",
            "Quick launch",
        ],
        [
            "Thanh phương tiện",
            "Bài trước",
            "Phát",
            "Tạm dừng",
            "Bài sau",
            "Thiết bị đầu ra",
            "Thiết bị đầu vào",
            "Âm lượng ứng dụng",
            "Hàng đợi phát",
            "Khởi chạy nhanh",
        ],
    ][locale];
    let bounds = |r: Rect| {
        accesskit::Rect::new(
            r.x.into(),
            r.y.into(),
            (r.x + r.w).into(),
            (r.y + r.h).into(),
        )
    };
    let root_id = NodeId(0);
    let mut root = Node::new(Role::Window);
    root.set_label(labels[0]);
    let mut nodes = Vec::new();
    if let Some(visible) = visible {
        if let (Some(song), Some(rect)) = (&visible.song, visible.frame.text) {
            for (i, value) in [&song.title, &song.artist]
                .into_iter()
                .filter(|value| !value.is_empty())
                .enumerate()
            {
                let mut text = Node::new(Role::Label);
                text.set_label(value.as_str());
                text.set_bounds(bounds(rect));
                nodes.push((NodeId(i as u64 + 1), text));
            }
        }
        for (i, button) in visible.frame.buttons.iter().enumerate() {
            let mut node = Node::new(Role::Button);
            node.set_label(
                labels[match button.icon {
                    Icon::Previous => 1,
                    Icon::Play => 2,
                    Icon::Pause => 3,
                    Icon::Next => 4,
                    Icon::OutputDevice => 5,
                    Icon::InputDevice => 6,
                    Icon::ApplicationVolume => 7,
                    Icon::Queue => 8,
                    Icon::QuickLaunch => 9,
                }],
            );
            node.set_bounds(bounds(button.rect));
            if button.action.is_some() {
                node.add_action(Action::Click);
            } else {
                node.set_disabled();
            }
            nodes.push((NodeId(visible.first_button + i as u64), node));
        }
        root.set_bounds(bounds(visible.frame.body));
    }
    root.set_children(nodes.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    nodes.push((root_id, root));
    TreeUpdate {
        nodes,
        tree: Some(Tree::new(root_id)),
        tree_id: TreeId::ROOT,
        focus: root_id,
    }
}

#[cfg(test)]
mod tests {
    use af_audio::device::Direction;
    use af_components::Mode;
    use af_contract::media::{MediaSession, Playback, Track};

    use super::*;

    fn block(unit: Unit) -> Block {
        Block {
            unit,
            visible: true,
            steps: unit.spec().bounds(Mode::Taskbar).expect("bounds").default,
        }
    }

    fn sample_song() -> Song {
        Song::new(
            "test",
            1,
            &MediaSession {
                key: "k".into(),
                source_id: "cloudmusic.exe".into(),
                generation: 1,
                playback: Playback::Playing,
                track: Some(Track {
                    title: "Song".into(),
                    artist: "Artist".into(),
                    album: String::new(),
                    artwork_available: true,
                    is_video: false,
                    source_track_id: None,
                    netease_metadata_origin: None,
                }),
                timeline: None,
                commands: vec![MediaAction::Previous, MediaAction::Pause, MediaAction::Next],
            },
        )
    }

    #[test]
    fn inline_buttons_empty_when_disabled_or_without_song() {
        let song = sample_song();
        let blocks = [
            block(Unit::Cover),
            block(Unit::TrackText),
            block(Unit::Playback),
        ];
        let comp = Composition::new(&blocks, true);
        let slot = Rect {
            x: 0,
            y: 0,
            w: 240,
            h: 40,
        };

        let disabled = Frame::new_with_options(
            slot,
            false,
            96,
            Some(&song),
            &comp,
            FrameOptions {
                inline_controls: false,
                ..Default::default()
            },
        )
        .expect("disabled frame");
        assert!(disabled.inline_buttons.is_empty());

        let idle_comp = Composition::new(&[block(Unit::QuickLaunch)], false);
        let no_song = Frame::new_with_options(
            slot,
            false,
            96,
            None,
            &idle_comp,
            FrameOptions {
                inline_controls: true,
                ..Default::default()
            },
        )
        .expect("no-song frame");
        assert!(no_song.inline_buttons.is_empty());
    }

    #[test]
    fn bottom_progress_does_not_shift_content_rects() {
        let song = sample_song();
        let blocks = [
            block(Unit::Cover),
            block(Unit::TrackText),
            block(Unit::Lyrics),
            block(Unit::Spectrum),
            block(Unit::Metrics),
            block(Unit::Playback),
        ];
        let comp = Composition::new(&blocks, true);

        for (slot, vertical) in [
            (
                Rect {
                    x: 10,
                    y: 20,
                    w: 420,
                    h: 40,
                },
                false,
            ),
            (
                Rect {
                    x: 10,
                    y: 20,
                    w: 40,
                    h: 420,
                },
                true,
            ),
        ] {
            let without = Frame::new_with_options(
                slot,
                vertical,
                96,
                Some(&song),
                &comp,
                FrameOptions {
                    bottom_progress: false,
                    ..Default::default()
                },
            )
            .expect("frame without bottom progress");
            let with = Frame::new_with_options(
                slot,
                vertical,
                96,
                Some(&song),
                &comp,
                FrameOptions {
                    bottom_progress: true,
                    ..Default::default()
                },
            )
            .expect("frame with bottom progress");

            assert!(without.bottom_progress.is_none());
            let bp = with.bottom_progress.expect("bottom progress rect");
            if vertical {
                assert!(bp.x > with.body.x && bp.x + bp.w <= with.body.x + with.body.w);
                assert!(bp.y >= with.body.y + 8 && bp.y + bp.h <= with.body.y + with.body.h - 8);
            } else {
                assert!(bp.y + bp.h < with.body.y + with.body.h && bp.y >= with.body.y);
                assert!(bp.x >= with.body.x + 8 && bp.x + bp.w <= with.body.x + with.body.w - 8);
            }
            assert_eq!(with.cover, without.cover);
            assert_eq!(with.text, without.text);
            assert_eq!(with.lyrics, without.lyrics);
            assert_eq!(with.spectrum, without.spectrum);
            assert_eq!(with.metrics, without.metrics);
            assert_eq!(with.buttons, without.buttons);
        }
    }

    #[test]
    fn inline_buttons_narrow_three_keys_centered_in_inline_zone_with_min_width() {
        let song = sample_song();
        let blocks = [
            block(Unit::Cover),
            block(Unit::TrackText),
            block(Unit::Lyrics),
            block(Unit::Spectrum),
            block(Unit::Metrics),
            block(Unit::Playback),
        ];
        let comp = Composition::new(&blocks, true);
        let slot = Rect {
            x: 10,
            y: 20,
            w: 380,
            h: 40,
        };
        let opts = FrameOptions {
            hide_playback_buttons: true,
            inline_controls: true,
            bottom_progress: true,
            ..Default::default()
        };

        let baseline = Frame::new_with_options(
            slot,
            false,
            96,
            Some(&song),
            &comp,
            FrameOptions {
                inline_controls: false,
                ..opts
            },
        )
        .expect("baseline frame");

        let inline = Frame::new_with_options(slot, false, 96, Some(&song), &comp, opts)
            .expect("inline frame");

        let zone = inline.inline_zone.expect("inline_zone");
        let min_w =
            inline_controls_min_width_dip(opts.button_dip, opts.button_gap_dip).round() as i32;
        assert!(
            zone.w >= min_w,
            "inline_zone width {} should be >= {min_w}",
            zone.w
        );
        assert_eq!(zone, inline.text.expect("text rect"));
        assert_eq!(inline.cover, baseline.cover);
        assert_eq!(inline.spectrum, baseline.spectrum);
        assert_eq!(inline.metrics, baseline.metrics);
        assert_eq!(inline.bottom_progress, baseline.bottom_progress);
        assert_eq!(inline.buttons, baseline.buttons);

        let disjoint = |a: Rect, b: Rect| {
            a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y
        };
        for other in [inline.cover, inline.spectrum, inline.metrics]
            .into_iter()
            .flatten()
            .chain(inline.buttons.iter().map(|b| b.rect))
        {
            assert!(
                disjoint(zone, other),
                "inline_zone {zone:?} must not overlap {other:?}"
            );
        }

        // 常驻音频单元已收口至快捷控制栏，不占用 `buttons` 槽位；栏内按优先级统一展示快捷控制清单。
        assert_eq!(
            inline
                .inline_buttons
                .iter()
                .map(|b| b.icon)
                .collect::<Vec<_>>(),
            vec![
                Icon::Previous,
                Icon::Pause,
                Icon::Next,
                Icon::ApplicationVolume,
            ]
        );
        let expected_size = opts.button_dip.round() as i32;
        assert!(inline.buttons.is_empty());
        for pair in inline.inline_buttons.windows(2) {
            assert!(pair[0].rect.x + pair[0].rect.w <= pair[1].rect.x);
        }
        for button in &inline.inline_buttons {
            assert_eq!(button.rect.w, expected_size);
            assert_eq!(button.rect.h, expected_size);
            assert!(zone.contains(button.rect.x, button.rect.y));
            assert!(zone.contains(
                button.rect.x + button.rect.w - 1,
                button.rect.y + button.rect.h - 1
            ));
        }
        let first = inline.inline_buttons.first().unwrap().rect;
        let last = inline.inline_buttons.last().unwrap().rect;
        let left_margin = first.x - zone.x;
        let right_margin = (zone.x + zone.w) - (last.x + last.w);
        assert!((left_margin - right_margin).abs() <= 1);
        let top_margin = first.y - zone.y;
        let bottom_margin = (zone.y + zone.h) - (first.y + first.h);
        assert!((top_margin - bottom_margin).abs() <= 1);
        assert!(inline.in_inline_zone(POINT {
            x: zone.x + zone.w / 2,
            y: zone.y + zone.h / 2
        }));
        if let Some(cover) = inline.cover {
            assert!(!inline.in_inline_zone(POINT {
                x: cover.x + cover.w / 2,
                y: cover.y + cover.h / 2
            }));
        }

        // 窄栏（160 DIP）下也保证 text/inline_zone 宽度不低于 inline_controls_min_width_dip。
        let narrow = Frame::new_with_options(
            Rect {
                x: 0,
                y: 0,
                w: 160,
                h: 40,
            },
            false,
            96,
            Some(&song),
            &comp,
            opts,
        )
        .expect("narrow inline frame");
        let narrow_zone = narrow.inline_zone.expect("narrow inline_zone");
        assert!(narrow_zone.w >= min_w);
        assert_eq!(narrow.inline_buttons.len(), 3);
        for button in &narrow.inline_buttons {
            assert_eq!(
                (button.rect.w, button.rect.h),
                (expected_size, expected_size)
            );
            assert!(narrow_zone.contains(button.rect.x, button.rect.y));
            assert!(narrow_zone.contains(
                button.rect.x + button.rect.w - 1,
                button.rect.y + button.rect.h - 1
            ));
        }
    }

    #[test]
    fn inline_buttons_wide_five_keys_hit_testing_and_activation() {
        let song = Arc::new(sample_song());
        let blocks = [block(Unit::Cover), block(Unit::TrackText)];
        let comp = Composition::new(&blocks, true);
        let slot = Rect {
            x: 0,
            y: 0,
            w: 240,
            h: 40,
        };
        let opts = FrameOptions {
            inline_controls: true,
            ..Default::default()
        };

        let frame = Frame::new_with_options(slot, false, 96, Some(&song), &comp, opts)
            .expect("wide inline frame");
        let zone = frame.inline_zone.expect("inline_zone");
        let expected_size = opts.button_dip.round() as i32;

        assert_eq!(frame.inline_buttons.len(), 5);
        assert_eq!(
            frame
                .inline_buttons
                .iter()
                .map(|b| (b.icon, b.action))
                .collect::<Vec<_>>(),
            vec![
                (
                    Icon::Previous,
                    Some(Control::Playback(MediaAction::Previous))
                ),
                (Icon::Pause, Some(Control::Playback(MediaAction::Pause))),
                (Icon::Next, Some(Control::Playback(MediaAction::Next))),
                (
                    Icon::OutputDevice,
                    Some(Control::Menu(menu::Panel::Audio(Some(Direction::Output)))),
                ),
                (
                    Icon::ApplicationVolume,
                    Some(Control::Menu(menu::Panel::Applications)),
                ),
            ]
        );
        for (idx, button) in frame.inline_buttons.iter().enumerate() {
            assert_eq!(
                (button.rect.w, button.rect.h),
                (expected_size, expected_size)
            );
            assert!(zone.contains(button.rect.x, button.rect.y));
            assert!(zone.contains(
                button.rect.x + button.rect.w - 1,
                button.rect.y + button.rect.h - 1
            ));
            let center = POINT {
                x: button.rect.x + button.rect.w / 2,
                y: button.rect.y + button.rect.h / 2,
            };
            assert_eq!(frame.hit_inline_button(center), Some(idx));
        }
        assert_eq!(frame.hit_inline_button(POINT { x: -1, y: 20 }), None);
        assert_eq!(frame.hit_inline_button(POINT { x: 0, y: 0 }), None);
        assert_eq!(frame.hit_inline_button(POINT { x: 240, y: 20 }), None);

        let visible = Visible::new(frame, comp, Some(song), None, 3);
        assert_eq!(
            visible.activate_inline(0).map(|a| a.action),
            Some(MediaAction::Previous)
        );
        assert_eq!(
            visible.activate_inline(1).map(|a| a.action),
            Some(MediaAction::Pause)
        );
        assert_eq!(
            visible.activate_inline(2).map(|a| a.action),
            Some(MediaAction::Next)
        );
        assert!(visible.activate_inline(3).is_none());
        assert!(visible.activate_inline(4).is_none());
        assert!(visible.activate_inline(5).is_none());
    }

    #[test]
    fn frame_options_from_prefs_keeps_wysiwyg_permanent_buttons_and_hover_inline() {
        let mut prefs = super::super::preferences::Preferences::default();
        let skin = prefs.resolve_skin(None);

        prefs.media_bar.hover_controls_mode = HoverControlsMode::Off;
        let off = FrameOptions::from_prefs(&prefs, &skin, true, false, None, 2);
        assert!(!off.hide_playback_buttons);
        assert!(!off.inline_controls);

        prefs.media_bar.hover_controls_mode = HoverControlsMode::External;
        let ext = FrameOptions::from_prefs(&prefs, &skin, true, false, None, 2);
        assert!(!ext.hide_playback_buttons);
        assert!(!ext.inline_controls);

        prefs.media_bar.hover_controls_mode = HoverControlsMode::InlineBlur;
        let inline = FrameOptions::from_prefs(&prefs, &skin, true, false, None, 2);
        assert!(!inline.hide_playback_buttons);
        assert!(inline.inline_controls);

        let song = sample_song();
        let blocks = [
            block(Unit::Cover),
            block(Unit::TrackText),
            block(Unit::Playback),
        ];
        let comp = Composition::new(&blocks, true);
        let frame = Frame::new_with_options(
            Rect {
                x: 0,
                y: 0,
                w: 280,
                h: 40,
            },
            false,
            96,
            Some(&song),
            &comp,
            inline,
        )
        .expect("inline frame");
        assert_eq!(frame.buttons.len(), 3);
        assert!(!frame.inline_buttons.is_empty());

        let edit = FrameOptions::from_prefs(&prefs, &skin, true, true, None, 2);
        assert!(!edit.hide_playback_buttons);
        assert!(!edit.inline_controls);

        let idle = FrameOptions::from_prefs(&prefs, &skin, false, false, None, 2);
        assert!(!idle.hide_playback_buttons);
        assert!(!idle.inline_controls);

        // Metrics Split 多项时最小宽保持单槽宽，避免挤没频谱或整块消失。
        prefs.metrics.mode = af_contract::settings::MetricsLayoutMode::Split;
        let split_many = FrameOptions::from_prefs(&prefs, &skin, true, false, None, 5);
        let split_one = FrameOptions::from_prefs(&prefs, &skin, true, false, None, 1);
        assert_eq!(split_many.metrics_min_dip, split_one.metrics_min_dip);
        assert!(split_many.metrics_pref_dip > split_one.metrics_pref_dip);
    }

    #[test]
    fn no_media_keeps_checked_permanent_audio_units_and_exact_block_order() {
        let blocks = [
            block(Unit::Metrics),
            block(Unit::QuickLaunch),
            block(Unit::OutputDevice),
            block(Unit::InputDevice),
            block(Unit::AppVolume),
        ];
        let comp = Composition::new(&blocks, false);
        assert!(comp.note);
        assert!(!comp.artwork);
        assert!(!comp.text);

        let slot = Rect {
            x: 0,
            y: 0,
            w: 320,
            h: 40,
        };
        let frame = Frame::new(slot, false, 96, None, &comp).expect("no-media multi-unit frame");
        let metrics_rect = frame.metrics.expect("no-media metrics rect");
        assert_eq!(
            frame.buttons.iter().map(|b| b.icon).collect::<Vec<_>>(),
            vec![
                Icon::QuickLaunch,
                Icon::OutputDevice,
                Icon::InputDevice,
                Icon::ApplicationVolume,
            ]
        );
        // Metrics 位于 QuickLaunch 与常驻音频按钮左侧，且按用户块序排布。
        assert!(metrics_rect.x + metrics_rect.w <= frame.buttons[0].rect.x);
        assert!(frame.body.w < slot.w);

        // 无 QuickLaunch 时，已勾选的监控与常驻音量按钮仍正常显示。
        let metrics_and_vol =
            Composition::new(&[block(Unit::Metrics), block(Unit::AppVolume)], false);
        assert!(!metrics_and_vol.note);
        let mo_frame =
            Frame::new(slot, false, 96, None, &metrics_and_vol).expect("metrics+vol frame");
        assert!(mo_frame.metrics.is_some());
        assert_eq!(
            mo_frame.buttons.iter().map(|b| b.icon).collect::<Vec<_>>(),
            vec![Icon::ApplicationVolume]
        );
    }

    #[test]
    fn inline_buttons_respect_custom_list_and_trim_by_priority_when_narrow() {
        let song = sample_song();
        let all_7 = QuickControlButton::ALL;
        // 宽敞槽位展示全部 7 键且保持配置顺序。
        let wide = Rect {
            x: 0,
            y: 0,
            w: 360,
            h: 40,
        };
        let wide_buttons = build_inline_buttons(wide, false, 96, &song, 28.0, 4.0, &all_7, true);
        assert_eq!(
            wide_buttons.iter().map(|b| b.icon).collect::<Vec<_>>(),
            vec![
                Icon::Previous,
                Icon::Pause,
                Icon::Next,
                Icon::OutputDevice,
                Icon::InputDevice,
                Icon::ApplicationVolume,
                Icon::Queue,
            ]
        );
        // 队列不可用时自动过滤 Queue。
        let no_queue = build_inline_buttons(wide, false, 96, &song, 28.0, 4.0, &all_7, false);
        assert_eq!(no_queue.len(), 6);
        assert!(no_queue.iter().all(|b| b.icon != Icon::Queue));

        // 窄宽槽位仅能容纳 1 键时，保底保留 Pause/Play。
        let tiny = Rect {
            x: 0,
            y: 0,
            w: 44,
            h: 40,
        };
        let tiny_buttons = build_inline_buttons(tiny, false, 96, &song, 28.0, 4.0, &all_7, true);
        assert_eq!(tiny_buttons.len(), 1);
        assert_eq!(tiny_buttons[0].icon, Icon::Pause);

        // 窄宽槽位能容纳 4 键时，保留 Prev/Pause/Next + AppVolume（优先级高于 Output/Queue/Input）。
        let mid = Rect {
            x: 0,
            y: 0,
            w: 140,
            h: 40,
        };
        let mid_buttons = build_inline_buttons(mid, false, 96, &song, 28.0, 4.0, &all_7, true);
        assert_eq!(
            mid_buttons.iter().map(|b| b.icon).collect::<Vec<_>>(),
            vec![
                Icon::Previous,
                Icon::Pause,
                Icon::Next,
                Icon::ApplicationVolume,
            ]
        );

        // 自定义子集按用户顺序呈现。
        let custom = [
            QuickControlButton::Queue,
            QuickControlButton::PlayPause,
            QuickControlButton::InputDevice,
        ];
        let custom_buttons = build_inline_buttons(wide, false, 96, &song, 28.0, 4.0, &custom, true);
        assert_eq!(
            custom_buttons.iter().map(|b| b.icon).collect::<Vec<_>>(),
            vec![Icon::Queue, Icon::Pause, Icon::InputDevice]
        );
    }

    #[test]
    fn frame_respects_user_block_order_horizontal_and_vertical() {
        fn main_bounds(r: Rect, vertical: bool) -> (i32, i32) {
            if vertical {
                (r.y, r.y + r.h)
            } else {
                (r.x, r.x + r.w)
            }
        }
        fn member_key(unit: Unit) -> &'static str {
            match unit {
                Unit::Cover => "cover",
                Unit::TrackText => "track_text",
                Unit::Lyrics => "lyrics",
                Unit::Playback => "playback",
                Unit::Spectrum => "spectrum",
                Unit::Metrics => "metrics",
                Unit::Timer => "timer",
                Unit::QuickLaunch => "quick_launch",
                other => panic!("unexpected unit {other:?}"),
            }
        }

        let song = sample_song();
        let cases: &[&[Unit]] = &[
            &[Unit::Metrics, Unit::Cover, Unit::TrackText, Unit::Spectrum],
            &[Unit::TrackText, Unit::Cover],
            &[Unit::Spectrum, Unit::TrackText, Unit::Cover],
            &[Unit::Playback, Unit::Cover, Unit::TrackText],
        ];

        for dpi in [96_u32, 144_u32] {
            let scale = dpi / 48;
            let main_px = (240 * scale) as i32;
            let cross_px = (20 * scale) as i32;
            for vertical in [false, true] {
                let slot = if vertical {
                    Rect {
                        x: 8,
                        y: 12,
                        w: cross_px,
                        h: main_px,
                    }
                } else {
                    Rect {
                        x: 8,
                        y: 12,
                        w: main_px,
                        h: cross_px,
                    }
                };

                for units in cases {
                    let blocks: Vec<Block> = units.iter().copied().map(block).collect();
                    let comp = Composition::new(&blocks, true);
                    let frame =
                        Frame::new(slot, vertical, dpi, Some(&song), &comp).expect("ordered");
                    let rects: Vec<Rect> = units
                        .iter()
                        .map(|&unit| frame.member_rect(member_key(unit)).expect("member rect"))
                        .collect();
                    for pair in rects.windows(2) {
                        let (a_start, a_end) = main_bounds(pair[0], vertical);
                        let (b_start, _) = main_bounds(pair[1], vertical);
                        assert!(
                            a_start < b_start && a_end <= b_start,
                            "expected strict main-axis order for {units:?} (dpi={dpi}, vertical={vertical}): {rects:?}"
                        );
                    }
                }

                // 共享槽位 `[Spectrum, Lyrics, TrackText, Cover]`：`lyrics == text` 且位于 Spectrum 之后、Cover 之前。
                let shared_blocks = [
                    block(Unit::Spectrum),
                    block(Unit::Lyrics),
                    block(Unit::TrackText),
                    block(Unit::Cover),
                ];
                let shared_comp = Composition::new(&shared_blocks, true);
                let shared_frame = Frame::new(slot, vertical, dpi, Some(&song), &shared_comp)
                    .expect("shared slot frame");
                let spectrum = shared_frame.spectrum.expect("spectrum rect");
                let text = shared_frame.text.expect("text rect");
                let lyrics = shared_frame.lyrics.expect("lyrics rect");
                let cover = shared_frame.cover.expect("cover rect");
                assert_eq!(lyrics, text);
                let (spec_start, spec_end) = main_bounds(spectrum, vertical);
                let (text_start, text_end) = main_bounds(text, vertical);
                let (cover_start, _) = main_bounds(cover, vertical);
                assert!(
                    spec_start < text_start
                        && spec_end <= text_start
                        && text_start < cover_start
                        && text_end <= cover_start,
                    "shared slot out of order (dpi={dpi}, vertical={vertical}): spectrum={spectrum:?}, text={text:?}, cover={cover:?}"
                );
            }
        }
    }

    #[test]
    fn frame_member_rect_returns_exact_physical_slots_including_playback_union() {
        let song = sample_song();
        let all_blocks = [
            block(Unit::Cover),
            block(Unit::TrackText),
            block(Unit::Lyrics),
            block(Unit::Playback),
            block(Unit::Spectrum),
            block(Unit::Metrics),
            block(Unit::Timer),
        ];
        let comp = Composition::new(&all_blocks, true);
        let slot = Rect {
            x: 12,
            y: 8,
            w: 680,
            h: 40,
        };
        let frame = Frame::new(slot, false, 96, Some(&song), &comp).expect("full frame");

        assert!(frame.cover.is_some());
        assert!(frame.text.is_some());
        assert!(frame.lyrics.is_some());
        assert!(frame.spectrum.is_some());
        assert!(frame.metrics.is_some());
        assert!(frame.timer.is_some());
        assert_eq!(frame.member_rect("cover"), frame.cover);
        assert_eq!(frame.member_rect("track_text"), frame.text);
        assert_eq!(frame.member_rect("media"), frame.text);
        assert_eq!(frame.member_rect("lyrics"), frame.lyrics);
        assert_eq!(frame.member_rect("spectrum"), frame.spectrum);
        assert_eq!(frame.member_rect("metrics"), frame.metrics);
        assert_eq!(frame.member_rect("timer"), frame.timer);
        assert_eq!(frame.member_rect("quick_launch"), None);
        assert_eq!(frame.member_rect("unknown"), None);
        assert_eq!(frame.member_rect(""), None);

        assert_eq!(frame.buttons.len(), 3);
        let expected_playback = union_rect(
            union_rect(frame.buttons[0].rect, frame.buttons[1].rect),
            frame.buttons[2].rect,
        );
        assert_eq!(frame.member_rect("playback"), Some(expected_playback));
        assert_eq!(expected_playback.x, frame.buttons[0].rect.x);
        assert_eq!(
            expected_playback.x + expected_playback.w,
            frame.buttons[2].rect.x + frame.buttons[2].rect.w
        );

        // 独立歌词槽位（不含 TrackText）时 `lyrics` 命中独立矩形，`track_text`/`media` 为 None。
        let lyrics_blocks = [block(Unit::Cover), block(Unit::Lyrics), block(Unit::Timer)];
        let lyrics_only = Composition::new(&lyrics_blocks, true);
        let lyrics_frame =
            Frame::new(slot, false, 96, Some(&song), &lyrics_only).expect("lyrics-only frame");
        assert_eq!(lyrics_frame.member_rect("track_text"), None);
        assert_eq!(lyrics_frame.member_rect("media"), None);
        assert!(lyrics_frame.lyrics.is_some());
        assert_eq!(lyrics_frame.member_rect("lyrics"), lyrics_frame.lyrics);
        assert_eq!(lyrics_frame.member_rect("timer"), lyrics_frame.timer);

        // 空闲态下 `quick_launch` 返回快启按钮矩形，且不会计入 `playback` 并集。
        let idle_blocks = [
            block(Unit::Metrics),
            block(Unit::Timer),
            block(Unit::QuickLaunch),
        ];
        let idle_comp = Composition::new(&idle_blocks, false);
        let idle_slot = Rect {
            x: 0,
            y: 0,
            w: 360,
            h: 40,
        };
        let idle_frame = Frame::new(idle_slot, false, 96, None, &idle_comp).expect("idle frame");
        assert_eq!(idle_frame.buttons.len(), 1);
        assert_eq!(idle_frame.buttons[0].icon, Icon::QuickLaunch);
        assert_eq!(
            idle_frame.member_rect("quick_launch"),
            Some(idle_frame.buttons[0].rect)
        );
        assert_eq!(idle_frame.member_rect("playback"), None);
        assert_eq!(idle_frame.member_rect("metrics"), idle_frame.metrics);
        assert_eq!(idle_frame.member_rect("timer"), idle_frame.timer);
        assert_eq!(idle_frame.member_rect("cover"), None);
    }
}
