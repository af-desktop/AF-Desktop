#![allow(dead_code)]
//! 完整大媒体面板底层模块（当前版本暂时下线全部用户入口，保留源码备后续恢复与单测）。

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use af_contract::media::{MediaAction, MediaTarget};
use af_lyrics::Content as LyricsContent;
use af_motion::{FrameRequest, MotionClock, MotionPolicy, PlaybackClock};
use af_render::{
    Color, FontFamily, FontSystem, Frame, Gradient, Image, Paint, Rect as DipRect, Shape,
    TextAlign, TextSpec,
};
use af_skin::{IconId, Skin};
use af_widgets::{
    ButtonMotion, CoverBox, CoverFit, IconButton, SpectrumKind, SpectrumState, SpectrumView,
};
use windows::{
    Win32::{
        Foundation::{POINT, RECT},
        UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_SPACE},
    },
    core::w,
};

use super::{
    surface::{
        OverlayGpuShared, OverlayInputEvent, OverlayWindow, OverlayWindowOptions, PopupAnchor,
        PresentOutcome, compute_popup_rect, draw_overlay_surface, monitor_work_area_and_dpi,
    },
    track_toast::friendly_source_name,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum AudioMixerTab {
    Output,
    Applications,
}
use crate::native::{
    media::{DecodedCover, LyricsPayload, Song},
    win32::animations_enabled,
};

pub(in crate::native) const FULL_PANEL_WIDTH_DIP: f32 = 384.0;
pub(in crate::native) const FULL_PANEL_HEIGHT_DIP: f32 = 512.0;
const OUTER_PAD_DIP: f32 = 14.0;
const COVER_SIDE_DIP: f32 = 104.0;
const ANCHOR_GAP_DIP: f32 = 8.0;
const SCREEN_MARGIN_DIP: f32 = 6.0;
const MAX_SOURCE_CHIPS: usize = 3;
const MAX_QUEUE_PREVIEW: usize = 3;
const TRANSPORT_COUNT: usize = 5;
const SPECTRUM_BANDS: usize = 16;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) struct FullPanelSourceItem {
    pub instance_id: String,
    pub key: String,
    pub generation: u64,
    pub label: String,
    pub selected: bool,
    pub playing: bool,
}

impl FullPanelSourceItem {
    pub(super) fn to_media_target(&self) -> MediaTarget {
        MediaTarget {
            instance_id: self.instance_id.clone(),
            key: self.key.clone(),
            generation: self.generation,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) struct QueueOverviewItem {
    pub title: String,
    pub artist: String,
    pub is_current: bool,
}

/// 面板打开时由后台一次性并行拉取的多音源、音频摘要与队列只读概览快照。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct FullPanelContextSnapshot {
    pub sources: Vec<FullPanelSourceItem>,
    pub default_output_name: Option<String>,
    pub active_volume_label: Option<String>,
    pub queue_player_name: String,
    pub queue_items: Vec<QueueOverviewItem>,
}

/// 面板触发的异步动作（回传 `desktop_loop` 后由后台线程提交 `af-runtime`）。
#[derive(Debug)]
pub(in crate::native) enum FullPanelAction {
    MediaControl(MediaAction),
    SeekMs(i64),
    SelectSource(MediaTarget),
    OpenAudioMixer(AudioMixerTab, POINT),
    OpenSettings,
    RefreshContext,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) enum TransportSlot {
    AudioOutput = 0,
    Previous = 1,
    PlayPause = 2,
    Next = 3,
    AppMixer = 4,
}

impl TransportSlot {
    pub(in crate::native) const ALL: [Self; TRANSPORT_COUNT] = [
        Self::AudioOutput,
        Self::Previous,
        Self::PlayPause,
        Self::Next,
        Self::AppMixer,
    ];
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::native) struct FullPanelLayout {
    pub width_dip: f32,
    pub height_dip: f32,
    pub source_chips: Vec<DipRect>,
    pub settings_btn: DipRect,
    pub close_btn: DipRect,
    pub cover_rect: DipRect,
    pub status_rect: DipRect,
    pub title_rect: DipRect,
    pub artist_rect: DipRect,
    pub spectrum_rect: DipRect,
    pub seek_hit_rect: DipRect,
    pub elapsed_rect: DipRect,
    pub duration_rect: DipRect,
    pub transport_rects: [DipRect; TRANSPORT_COUNT],
    pub lyrics_card: DipRect,
    pub lyric_primary_rect: DipRect,
    pub lyric_secondary_rect: DipRect,
    pub overview_card: DipRect,
    pub audio_row_rect: DipRect,
    pub queue_header_rect: DipRect,
    pub queue_row_rects: [DipRect; MAX_QUEUE_PREVIEW],
}

impl FullPanelLayout {
    pub(in crate::native) fn compute(source_count: usize) -> Self {
        Self::compute_with_cover(source_count, None)
    }

    pub(in crate::native) fn compute_with_cover(
        source_count: usize,
        cover_size: Option<[u32; 2]>,
    ) -> Self {
        let w = FULL_PANEL_WIDTH_DIP;
        let h = FULL_PANEL_HEIGHT_DIP;
        let x0 = OUTER_PAD_DIP;
        let inner_w = w - OUTER_PAD_DIP * 2.0;

        // 1. 顶部栏（多音源芯片 + 设置/关闭按钮）
        let top_y = OUTER_PAD_DIP;
        let close_btn = DipRect::new(x0 + inner_w - 28.0, top_y, 28.0, 28.0);
        let settings_btn = DipRect::new(close_btn.x - 32.0, top_y, 28.0, 28.0);
        let chips_area_w = (settings_btn.x - x0 - 8.0).max(80.0);
        let chip_count = source_count.min(MAX_SOURCE_CHIPS);
        let mut source_chips = Vec::with_capacity(chip_count);
        if chip_count > 0 {
            let gap = 6.0;
            let max_chip_w = ((chips_area_w - gap * (chip_count - 1) as f32) / chip_count as f32)
                .clamp(68.0, 118.0);
            for i in 0..chip_count {
                source_chips.push(DipRect::new(
                    x0 + i as f32 * (max_chip_w + gap),
                    top_y + 2.0,
                    max_chip_w,
                    24.0,
                ));
            }
        }

        // 2. Hero 区：自适应封面 + 歌名/歌手 + 迷你频谱
        let hero_y = top_y + 38.0;
        let cover_max_w = (COVER_SIDE_DIP * 1.45).min((inner_w - 14.0 - 150.0).max(COVER_SIDE_DIP));
        let [cover_w, cover_h] = af_widgets::adaptive_cover_size(
            cover_size,
            cover_max_w,
            COVER_SIDE_DIP,
            af_widgets::CoverAdaptivePolicy::FullPanel,
        );
        let cover_y = hero_y + ((COVER_SIDE_DIP - cover_h) * 0.5).max(0.0);
        let cover_rect = DipRect::new(x0, cover_y, cover_w, cover_h);
        let info_x = x0 + cover_w + 14.0;
        let info_w = (inner_w - cover_w - 14.0).max(80.0);
        let status_rect = DipRect::new(info_x, hero_y + 2.0, info_w, 16.0);
        let title_rect = DipRect::new(info_x, hero_y + 22.0, info_w, 24.0);
        let artist_rect = DipRect::new(info_x, hero_y + 48.0, info_w, 18.0);
        let spectrum_rect = DipRect::new(info_x, hero_y + 76.0, info_w, 26.0);

        // 3. 进度条（可拖拽 Seek）
        let seek_y = hero_y + COVER_SIDE_DIP + 14.0;
        let seek_hit_rect = DipRect::new(x0, seek_y, inner_w, 20.0);
        let elapsed_rect = DipRect::new(x0, seek_y + 19.0, 72.0, 15.0);
        let duration_rect = DipRect::new(x0 + inner_w - 72.0, seek_y + 19.0, 72.0, 15.0);

        // 4. 完整播控栏
        let ctrl_y = seek_y + 40.0;
        let center_x = x0 + inner_w * 0.5;
        let play_side = 42.0;
        let nav_side = 34.0;
        let side_btn = 32.0;
        let transport_rects = [
            DipRect::new(
                x0 + 4.0,
                ctrl_y + (play_side - side_btn) * 0.5,
                side_btn,
                side_btn,
            ),
            DipRect::new(
                center_x - play_side * 0.5 - 12.0 - nav_side,
                ctrl_y + (play_side - nav_side) * 0.5,
                nav_side,
                nav_side,
            ),
            DipRect::new(center_x - play_side * 0.5, ctrl_y, play_side, play_side),
            DipRect::new(
                center_x + play_side * 0.5 + 12.0,
                ctrl_y + (play_side - nav_side) * 0.5,
                nav_side,
                nav_side,
            ),
            DipRect::new(
                x0 + inner_w - side_btn - 4.0,
                ctrl_y + (play_side - side_btn) * 0.5,
                side_btn,
                side_btn,
            ),
        ];

        // 5. 当前歌词联动卡片
        let lyrics_y = ctrl_y + play_side + 14.0;
        let lyrics_card = DipRect::new(x0, lyrics_y, inner_w, 54.0);
        let lyric_primary_rect = DipRect::new(x0 + 12.0, lyrics_y + 8.0, inner_w - 24.0, 20.0);
        let lyric_secondary_rect = DipRect::new(x0 + 12.0, lyrics_y + 30.0, inner_w - 24.0, 16.0);

        // 6. 音频 & 队列只读概览卡片
        let overview_y = lyrics_y + 64.0;
        let overview_h = (h - overview_y - OUTER_PAD_DIP).max(120.0);
        let overview_card = DipRect::new(x0, overview_y, inner_w, overview_h);
        let audio_row_rect = DipRect::new(x0 + 6.0, overview_y + 6.0, inner_w - 12.0, 32.0);
        let queue_header_rect = DipRect::new(x0 + 12.0, overview_y + 46.0, inner_w - 24.0, 18.0);
        let queue_row_rects = std::array::from_fn(|idx| {
            DipRect::new(
                x0 + 10.0,
                overview_y + 68.0 + idx as f32 * 24.0,
                inner_w - 20.0,
                22.0,
            )
        });

        Self {
            width_dip: w,
            height_dip: h,
            source_chips,
            settings_btn,
            close_btn,
            cover_rect,
            status_rect,
            title_rect,
            artist_rect,
            spectrum_rect,
            seek_hit_rect,
            elapsed_rect,
            duration_rect,
            transport_rects,
            lyrics_card,
            lyric_primary_rect,
            lyric_secondary_rect,
            overview_card,
            audio_row_rect,
            queue_header_rect,
            queue_row_rects,
        }
    }
}

/// 供实机与离屏导出共用的面板动态展示数据（已预处理好全部文本，零帧内借用冲突）。
#[derive(Clone, Debug)]
pub(in crate::native) struct FullPanelViewData {
    pub status_caption: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can_previous: bool,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_seek: bool,
    pub progress_ratio: f32,
    pub elapsed_text: String,
    pub duration_text: String,
    pub lyric_primary: String,
    pub lyric_secondary: String,
    pub audio_device_label: String,
    pub audio_volume_label: String,
    pub queue_header_badge: String,
}

#[derive(Clone, Debug)]
pub(in crate::native) struct FullPanelInteractionState {
    pub hovered_source: Option<usize>,
    pub hovered_settings: bool,
    pub hovered_close: bool,
    pub hovered_seek: bool,
    pub dragging_seek: bool,
    pub hovered_audio_row: bool,
    pub transport_motions: [ButtonMotion; TRANSPORT_COUNT],
}

impl Default for FullPanelInteractionState {
    fn default() -> Self {
        Self {
            hovered_source: None,
            hovered_settings: false,
            hovered_close: false,
            hovered_seek: false,
            dragging_seek: false,
            hovered_audio_row: false,
            transport_motions: [ButtonMotion::new(MotionPolicy::Reduced); TRANSPORT_COUNT],
        }
    }
}

pub(in crate::native) struct FullPanelIcons {
    pub transport: [Option<Image>; TRANSPORT_COUNT],
    pub settings: Option<Image>,
    pub close: Option<Image>,
    pub output_sm: Option<Image>,
    pub volume_sm: Option<Image>,
    pub queue_sm: Option<Image>,
    pub music_note: Option<Image>,
}

pub(in crate::native) fn rasterize_full_panel_icons(
    skin: &Skin,
    dpi: u32,
    playing: bool,
    can_previous: bool,
    can_play_pause: bool,
    can_next: bool,
    mut rasterize: impl FnMut(IconId, u32, Color) -> Option<Image>,
) -> FullPanelIcons {
    let scale = dpi.max(96) as f32 / 96.0;
    let nav_px = (18.0 * scale).round().max(14.0) as u32;
    let play_px = (22.0 * scale).round().max(16.0) as u32;
    let sm_px = (14.0 * scale).round().max(12.0) as u32;
    let note_px = (COVER_SIDE_DIP * 0.48 * scale).round().clamp(16.0, 96.0) as u32;

    let transport = [
        rasterize(
            IconId::OutputDevice,
            nav_px,
            IconButton::icon_color(skin, false, false, false),
        ),
        rasterize(
            IconId::Previous,
            nav_px,
            IconButton::icon_color(skin, false, false, !can_previous),
        ),
        rasterize(
            if playing { IconId::Pause } else { IconId::Play },
            play_px,
            IconButton::icon_color(skin, false, false, !can_play_pause),
        ),
        rasterize(
            IconId::Next,
            nav_px,
            IconButton::icon_color(skin, false, false, !can_next),
        ),
        rasterize(
            IconId::AppVolume,
            nav_px,
            IconButton::icon_color(skin, false, false, false),
        ),
    ];

    let fg = skin.colors.popover_foreground;
    let muted = skin.colors.muted_foreground;
    FullPanelIcons {
        transport,
        settings: rasterize(IconId::Palette, sm_px, muted),
        close: rasterize(IconId::Close, sm_px, muted),
        output_sm: rasterize(IconId::OutputDevice, sm_px, fg),
        volume_sm: rasterize(IconId::VolumeHigh, sm_px, muted),
        queue_sm: rasterize(IconId::Queue, sm_px, muted),
        music_note: rasterize(IconId::MusicNote, note_px, muted),
    }
}

/// 纯绘制函数：绘制完整大媒体面板（实机与离屏导出 100% 共用）。
#[allow(clippy::too_many_arguments)]
pub(in crate::native) fn draw_full_panel_into<'a>(
    frame: &mut Frame<'a>,
    origin_dip: [f32; 2],
    layout: &'a FullPanelLayout,
    view: &'a FullPanelViewData,
    context: &'a FullPanelContextSnapshot,
    cover: Option<&'a Image>,
    spectrum_levels: &'a [f32],
    spectrum_peaks: Option<&'a [f32]>,
    icons: &'a FullPanelIcons,
    interaction: &FullPanelInteractionState,
    skin: &'a Skin,
    backdrop_active: bool,
    overlay_opacity: f32,
) {
    let [ox, oy] = origin_dip;
    let shift = |r: DipRect| DipRect::new(ox + r.x, oy + r.y, r.w, r.h);
    let outer = DipRect::new(ox, oy, layout.width_dip, layout.height_dip);
    let outer_radius = skin.radius.lg_dip.max(12.0);
    draw_overlay_surface(
        frame,
        outer,
        outer_radius,
        skin,
        backdrop_active,
        overlay_opacity,
    );

    // 非高对比模式叠加柔和 HCT 氛围光晕（来自封面动态主色）
    if !skin.high_contrast {
        let p = skin.colors.primary;
        let a = skin.colors.accent;
        let top_alpha = if skin.is_dark { 34 } else { 24 };
        let mid_alpha = if skin.is_dark { 14 } else { 10 };
        frame.quad(
            DipRect::new(ox, oy, layout.width_dip, 210.0),
            outer_radius,
            Paint::Linear {
                from: [ox, oy],
                to: [ox + layout.width_dip * 0.6, oy + 200.0],
                stops: Gradient {
                    colors: [
                        [p[0], p[1], p[2], top_alpha],
                        [a[0], a[1], a[2], mid_alpha],
                        [p[0], p[1], p[2], 0],
                    ],
                    middle: 0.45,
                },
            },
        );
    }

    let family = FontFamily::Named(&skin.typography.sans_family);
    let mono_family = FontFamily::Named(&skin.typography.mono_family);

    // 1. 顶部多 SMTC 音源芯片 + 设置/关闭快捷入口
    if layout.source_chips.is_empty() {
        frame.text_spec(TextSpec {
            text: "AF-Desktop 媒体控制中心",
            bounds: DipRect::new(ox + OUTER_PAD_DIP, oy + OUTER_PAD_DIP + 4.0, 220.0, 18.0),
            size_dip: 12.5,
            line_height_dip: Some(18.0),
            color: skin.colors.muted_foreground,
            weight: 600,
            family,
            align: TextAlign::Left,
        });
    } else {
        for (idx, chip_r) in layout.source_chips.iter().enumerate() {
            let Some(src) = context.sources.get(idx) else {
                continue;
            };
            let r = shift(*chip_r);
            let hovered = interaction.hovered_source == Some(idx);
            let fill = if skin.high_contrast {
                if src.selected || hovered {
                    skin.colors.selection
                } else {
                    skin.colors.surface
                }
            } else if src.selected {
                let p = skin.colors.primary;
                [p[0], p[1], p[2], if skin.is_dark { 66 } else { 40 }]
            } else if hovered {
                let a = skin.colors.accent;
                [a[0], a[1], a[2], if skin.is_dark { 48 } else { 28 }]
            } else {
                let m = skin.colors.muted;
                [m[0], m[1], m[2], if skin.is_dark { 44 } else { 26 }]
            };
            frame.quad(r, 12.0, Paint::Solid(fill));
            if skin.high_contrast || src.selected {
                frame.quad(
                    r,
                    12.0,
                    Paint::Outline {
                        color: if skin.high_contrast {
                            if src.selected {
                                skin.colors.border_focused
                            } else {
                                skin.colors.border
                            }
                        } else {
                            let p = skin.colors.primary;
                            [p[0], p[1], p[2], 128]
                        },
                        width_dip: 1.0,
                    },
                );
            }
            if src.playing {
                frame.quad(
                    DipRect::new(r.x + 8.0, r.y + (r.h - 6.0) * 0.5, 6.0, 6.0),
                    3.0,
                    Paint::Solid(if skin.high_contrast {
                        skin.colors.primary_foreground
                    } else {
                        skin.colors.primary
                    }),
                );
            }
            let text_left = if src.playing { r.x + 18.0 } else { r.x + 9.0 };
            frame.text_spec(TextSpec {
                text: &src.label,
                bounds: DipRect::new(
                    text_left,
                    r.y + (r.h - 15.0) * 0.5,
                    (r.x + r.w - text_left - 8.0).max(16.0),
                    15.0,
                ),
                size_dip: 11.0,
                line_height_dip: Some(15.0),
                color: if (src.selected || hovered) && skin.high_contrast {
                    skin.colors.primary_foreground
                } else {
                    skin.colors.popover_foreground
                },
                weight: if src.selected { 600 } else { 400 },
                family,
                align: TextAlign::Left,
            });
        }
    }

    for (btn_rect, icon, hovered) in [
        (
            layout.settings_btn,
            icons.settings.as_ref(),
            interaction.hovered_settings,
        ),
        (
            layout.close_btn,
            icons.close.as_ref(),
            interaction.hovered_close,
        ),
    ] {
        let r = shift(btn_rect);
        if hovered {
            let bg = if skin.high_contrast {
                skin.colors.selection
            } else {
                let a = skin.colors.accent;
                [a[0], a[1], a[2], if skin.is_dark { 52 } else { 32 }]
            };
            frame.quad(r, skin.radius.sm_dip, Paint::Solid(bg));
        }
        if let Some(img) = icon {
            frame.quad(
                DipRect::new(
                    r.x + (r.w - 14.0) * 0.5,
                    r.y + (r.h - 14.0) * 0.5,
                    14.0,
                    14.0,
                ),
                0.0,
                Paint::Image(img),
            );
        }
    }

    // 2. Hero 大封面 + 文案 + 迷你频谱
    let cover_r = shift(layout.cover_rect);
    let cover_radius = skin.radius.lg_dip.max(10.0);
    CoverBox::new(cover_r)
        .image(cover)
        .placeholder_icon(icons.music_note.as_ref())
        .fit(CoverFit::Fill)
        .radius(cover_radius)
        .draw(frame, skin);
    frame.quad(
        cover_r,
        cover_radius,
        Paint::Outline {
            color: if skin.high_contrast {
                skin.colors.border
            } else {
                [
                    skin.colors.border[0],
                    skin.colors.border[1],
                    skin.colors.border[2],
                    56,
                ]
            },
            width_dip: 1.0,
        },
    );

    frame.text_spec(TextSpec {
        text: &view.status_caption,
        bounds: shift(layout.status_rect),
        size_dip: 11.0,
        line_height_dip: Some(16.0),
        color: if skin.high_contrast {
            skin.colors.foreground
        } else {
            skin.colors.primary
        },
        weight: 600,
        family,
        align: TextAlign::Left,
    });
    frame.text_spec(TextSpec {
        text: &view.title,
        bounds: shift(layout.title_rect),
        size_dip: 16.0,
        line_height_dip: Some(24.0),
        color: skin.colors.popover_foreground,
        weight: 700,
        family,
        align: TextAlign::Left,
    });
    frame.text_spec(TextSpec {
        text: &view.artist,
        bounds: shift(layout.artist_rect),
        size_dip: 12.5,
        line_height_dip: Some(18.0),
        color: skin.colors.muted_foreground,
        weight: 400,
        family,
        align: TextAlign::Left,
    });

    // 迷你频谱
    let spec_r = shift(layout.spectrum_rect);
    let spec_bg = if skin.high_contrast {
        skin.colors.surface
    } else {
        let m = skin.colors.muted;
        [m[0], m[1], m[2], if skin.is_dark { 36 } else { 22 }]
    };
    frame.quad(spec_r, 6.0, Paint::Solid(spec_bg));
    let inner_spec = DipRect::new(
        spec_r.x + 6.0,
        spec_r.y + 4.0,
        (spec_r.w - 12.0).max(8.0),
        (spec_r.h - 8.0).max(6.0),
    );
    SpectrumView::new(
        inner_spec,
        SpectrumKind::Bars,
        spectrum_levels,
        view.playing,
    )
    .peaks(spectrum_peaks)
    .draw(frame, skin);

    // 3. 可拖拽定位进度条（Seek）
    let seek_r = shift(layout.seek_hit_rect);
    let track_h = if interaction.hovered_seek || interaction.dragging_seek {
        5.0
    } else {
        4.0
    };
    let track_y = seek_r.y + (seek_r.h - track_h) * 0.5;
    let track_pad = 6.0;
    let track_x = seek_r.x + track_pad;
    let track_w = (seek_r.w - track_pad * 2.0).max(12.0);
    let track_bg = if skin.high_contrast {
        skin.colors.progress_track
    } else {
        let t = skin.colors.progress_track;
        [t[0], t[1], t[2], t[3].max(80)]
    };
    frame.quad(
        DipRect::new(track_x, track_y, track_w, track_h),
        track_h * 0.5,
        Paint::Solid(track_bg),
    );
    let fill_w = (track_w * view.progress_ratio.clamp(0.0, 1.0)).max(0.0);
    if fill_w > 0.5 {
        frame.quad(
            DipRect::new(track_x, track_y, fill_w, track_h),
            track_h * 0.5,
            Paint::Solid(skin.colors.primary),
        );
    }
    if view.can_seek {
        let thumb_d = if interaction.dragging_seek {
            14.0
        } else if interaction.hovered_seek {
            12.0
        } else {
            10.0
        };
        let cx = track_x + fill_w;
        let cy = seek_r.y + seek_r.h * 0.5;
        let tr = DipRect::new(cx - thumb_d * 0.5, cy - thumb_d * 0.5, thumb_d, thumb_d);
        frame.shape(tr, Shape::Ellipse, Paint::Solid(skin.colors.popover));
        let inner_d = (thumb_d - 4.0).max(4.0);
        frame.shape(
            DipRect::new(cx - inner_d * 0.5, cy - inner_d * 0.5, inner_d, inner_d),
            Shape::Ellipse,
            Paint::Solid(skin.colors.primary),
        );
        frame.shape(
            tr,
            Shape::Ring { width_dip: 1.0 },
            Paint::Solid(if skin.high_contrast {
                skin.colors.border_focused
            } else {
                skin.colors.border
            }),
        );
    }
    frame.text_spec(TextSpec {
        text: &view.elapsed_text,
        bounds: shift(layout.elapsed_rect),
        size_dip: 10.5,
        line_height_dip: Some(15.0),
        color: skin.colors.muted_foreground,
        weight: 500,
        family: mono_family,
        align: TextAlign::Left,
    });
    frame.text_spec(TextSpec {
        text: &view.duration_text,
        bounds: shift(layout.duration_rect),
        size_dip: 10.5,
        line_height_dip: Some(15.0),
        color: skin.colors.muted_foreground,
        weight: 500,
        family: mono_family,
        align: TextAlign::Right,
    });

    // 4. 完整播控栏
    for slot in TransportSlot::ALL {
        let idx = slot as usize;
        let r = shift(layout.transport_rects[idx]);
        let is_play_pause = slot == TransportSlot::PlayPause;
        let disabled = match slot {
            TransportSlot::Previous => !view.can_previous,
            TransportSlot::PlayPause => !view.can_play_pause,
            TransportSlot::Next => !view.can_next,
            _ => false,
        };
        let icon_dip = if is_play_pause { 20.0 } else { 16.0 };
        let radius = if is_play_pause {
            r.h * 0.5
        } else {
            skin.radius.md_dip
        };
        IconButton::new(r)
            .icon(icons.transport[idx].as_ref(), icon_dip)
            .corner_radius(radius)
            .primary(false)
            .disabled(disabled)
            .motion(interaction.transport_motions[idx])
            .draw(frame, skin);
    }

    // 5. 当前歌词联动卡片
    let ly_card = shift(layout.lyrics_card);
    let inner_card_bg = if skin.high_contrast {
        skin.colors.surface
    } else {
        let m = skin.colors.muted;
        [m[0], m[1], m[2], if skin.is_dark { 46 } else { 28 }]
    };
    frame.quad(ly_card, skin.radius.md_dip, Paint::Solid(inner_card_bg));
    if skin.high_contrast {
        frame.quad(
            ly_card,
            skin.radius.md_dip,
            Paint::Outline {
                color: skin.colors.border,
                width_dip: 1.0,
            },
        );
    }
    frame.text_spec(TextSpec {
        text: &view.lyric_primary,
        bounds: shift(layout.lyric_primary_rect),
        size_dip: 13.0,
        line_height_dip: Some(20.0),
        color: skin.colors.popover_foreground,
        weight: 600,
        family,
        align: TextAlign::Center,
    });
    if !view.lyric_secondary.is_empty() {
        frame.text_spec(TextSpec {
            text: &view.lyric_secondary,
            bounds: shift(layout.lyric_secondary_rect),
            size_dip: 11.0,
            line_height_dip: Some(16.0),
            color: skin.colors.muted_foreground,
            weight: 400,
            family,
            align: TextAlign::Center,
        });
    }

    // 6. 音频 & 队列只读概览卡片
    let ov_card = shift(layout.overview_card);
    frame.quad(ov_card, skin.radius.md_dip, Paint::Solid(inner_card_bg));
    if skin.high_contrast {
        frame.quad(
            ov_card,
            skin.radius.md_dip,
            Paint::Outline {
                color: skin.colors.border,
                width_dip: 1.0,
            },
        );
    }

    // 音频摘要行（点击可直达音频/混音浮层）
    let audio_r = shift(layout.audio_row_rect);
    if interaction.hovered_audio_row {
        let bg = if skin.high_contrast {
            skin.colors.selection
        } else {
            let a = skin.colors.accent;
            [a[0], a[1], a[2], if skin.is_dark { 46 } else { 28 }]
        };
        frame.quad(audio_r, skin.radius.sm_dip, Paint::Solid(bg));
    }
    if let Some(img) = icons.output_sm.as_ref() {
        frame.quad(
            DipRect::new(
                audio_r.x + 8.0,
                audio_r.y + (audio_r.h - 14.0) * 0.5,
                14.0,
                14.0,
            ),
            0.0,
            Paint::Image(img),
        );
    }
    let audio_fg = if interaction.hovered_audio_row && skin.high_contrast {
        skin.colors.primary_foreground
    } else {
        skin.colors.popover_foreground
    };
    frame.text_spec(TextSpec {
        text: &view.audio_device_label,
        bounds: DipRect::new(
            audio_r.x + 28.0,
            audio_r.y + (audio_r.h - 16.0) * 0.5,
            (audio_r.w - 116.0).max(40.0),
            16.0,
        ),
        size_dip: 12.0,
        line_height_dip: Some(16.0),
        color: audio_fg,
        weight: 500,
        family,
        align: TextAlign::Left,
    });
    if let Some(img) = icons.volume_sm.as_ref() {
        frame.quad(
            DipRect::new(
                audio_r.x + audio_r.w - 76.0,
                audio_r.y + (audio_r.h - 14.0) * 0.5,
                14.0,
                14.0,
            ),
            0.0,
            Paint::Image(img),
        );
    }
    frame.text_spec(TextSpec {
        text: &view.audio_volume_label,
        bounds: DipRect::new(
            audio_r.x + audio_r.w - 60.0,
            audio_r.y + (audio_r.h - 16.0) * 0.5,
            38.0,
            16.0,
        ),
        size_dip: 11.5,
        line_height_dip: Some(16.0),
        color: skin.colors.muted_foreground,
        weight: 600,
        family: mono_family,
        align: TextAlign::Right,
    });
    frame.text_spec(TextSpec {
        text: "›",
        bounds: DipRect::new(
            audio_r.x + audio_r.w - 18.0,
            audio_r.y + (audio_r.h - 16.0) * 0.5,
            14.0,
            16.0,
        ),
        size_dip: 14.0,
        line_height_dip: Some(16.0),
        color: skin.colors.muted_foreground,
        weight: 600,
        family,
        align: TextAlign::Center,
    });

    // 分隔线
    frame.quad(
        DipRect::new(
            ov_card.x + 10.0,
            audio_r.y + audio_r.h + 4.0,
            ov_card.w - 20.0,
            1.0,
        ),
        0.0,
        Paint::Solid([
            skin.colors.border[0],
            skin.colors.border[1],
            skin.colors.border[2],
            if skin.high_contrast { 255 } else { 42 },
        ]),
    );

    // 队列只读概览头 + 行
    let qh = shift(layout.queue_header_rect);
    if let Some(img) = icons.queue_sm.as_ref() {
        frame.quad(
            DipRect::new(qh.x, qh.y + (qh.h - 13.0) * 0.5, 13.0, 13.0),
            0.0,
            Paint::Image(img),
        );
    }
    frame.text_spec(TextSpec {
        text: "播放队列（只读概览）",
        bounds: DipRect::new(qh.x + 18.0, qh.y, 160.0, qh.h),
        size_dip: 11.0,
        line_height_dip: Some(qh.h),
        color: skin.colors.muted_foreground,
        weight: 600,
        family,
        align: TextAlign::Left,
    });
    frame.text_spec(TextSpec {
        text: &view.queue_header_badge,
        bounds: DipRect::new(qh.x + qh.w - 110.0, qh.y, 110.0, qh.h),
        size_dip: 10.5,
        line_height_dip: Some(qh.h),
        color: skin.colors.muted_foreground,
        weight: 400,
        family,
        align: TextAlign::Right,
    });

    if context.queue_items.is_empty() {
        frame.text_spec(TextSpec {
            text: "当前播放器未提供队列信息",
            bounds: DipRect::new(ov_card.x + 12.0, qh.y + 30.0, ov_card.w - 24.0, 18.0),
            size_dip: 11.5,
            line_height_dip: Some(18.0),
            color: skin.colors.muted_foreground,
            weight: 400,
            family,
            align: TextAlign::Center,
        });
    } else {
        for (idx, row_r) in layout.queue_row_rects.iter().enumerate() {
            let Some(item) = context.queue_items.get(idx) else {
                break;
            };
            let rr = shift(*row_r);
            if item.is_current {
                let bg = if skin.high_contrast {
                    skin.colors.selection
                } else {
                    let p = skin.colors.primary;
                    [p[0], p[1], p[2], if skin.is_dark { 42 } else { 26 }]
                };
                frame.quad(rr, 4.0, Paint::Solid(bg));
            }
            let indicator_color = if item.is_current {
                if skin.high_contrast {
                    skin.colors.primary_foreground
                } else {
                    skin.colors.primary
                }
            } else {
                skin.colors.muted_foreground
            };
            if item.is_current {
                frame.quad(
                    DipRect::new(rr.x + 8.0, rr.y + (rr.h - 10.0) * 0.5, 3.0, 10.0),
                    1.5,
                    Paint::Solid(indicator_color),
                );
            } else {
                frame.quad(
                    DipRect::new(rr.x + 8.0, rr.y + (rr.h - 4.0) * 0.5, 4.0, 4.0),
                    2.0,
                    Paint::Solid(indicator_color),
                );
            }
            frame.text_spec(TextSpec {
                text: &item.title,
                bounds: DipRect::new(rr.x + 20.0, rr.y + 3.0, (rr.w - 114.0).max(40.0), 16.0),
                size_dip: 11.5,
                line_height_dip: Some(16.0),
                color: if item.is_current && skin.high_contrast {
                    skin.colors.primary_foreground
                } else {
                    skin.colors.popover_foreground
                },
                weight: if item.is_current { 600 } else { 400 },
                family,
                align: TextAlign::Left,
            });
            frame.text_spec(TextSpec {
                text: &item.artist,
                bounds: DipRect::new(rr.x + rr.w - 92.0, rr.y + 3.0, 86.0, 16.0),
                size_dip: 10.5,
                line_height_dip: Some(16.0),
                color: if item.is_current && skin.high_contrast {
                    skin.colors.primary_foreground
                } else {
                    skin.colors.muted_foreground
                },
                weight: 400,
                family,
                align: TextAlign::Right,
            });
        }
    }
}

/// 纯函数：将水平指针位置映射到 `0.0..=1.0` 进度比例。
pub(in crate::native) fn seek_ratio_at(seek_rect: DipRect, x_dip: f32) -> f32 {
    let pad = 6.0;
    let track_x = seek_rect.x + pad;
    let track_w = (seek_rect.w - pad * 2.0).max(1.0);
    ((x_dip - track_x) / track_w).clamp(0.0, 1.0)
}

/// 纯函数：格式化毫秒为 `MM:SS` 或 `H:MM:SS`。
pub(in crate::native) fn format_time_ms(ms: u64) -> String {
    let total_sec = ms / 1000;
    let hours = total_sec / 3600;
    let mins = (total_sec % 3600) / 60;
    let secs = total_sec % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// 纯函数：从歌词负载与当前播放毫秒提取两行联动文案。
pub(in crate::native) fn extract_lyric_preview(
    lyrics: &LyricsPayload,
    pos_ms: u64,
    has_song: bool,
) -> (String, String) {
    if !has_song {
        return ("等待播放音乐…".into(), String::new());
    }
    if let Some(doc) = lyrics.document.as_deref()
        && doc.content == LyricsContent::Lyrics
        && !doc.lines.is_empty()
    {
        let mut active_idx = 0_usize;
        for (idx, line) in doc.lines.iter().enumerate() {
            if line.start_ms <= pos_ms {
                active_idx = idx;
            } else {
                break;
            }
        }
        let cur = &doc.lines[active_idx];
        let primary = if cur.text.trim().is_empty() {
            "♪".to_owned()
        } else {
            cur.text.clone()
        };
        let secondary = cur
            .translation
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                doc.lines
                    .get(active_idx + 1)
                    .map(|next| next.text.clone())
                    .filter(|t| !t.trim().is_empty())
            })
            .unwrap_or_default();
        return (primary, secondary);
    }
    match lyrics.state {
        af_contract::lyrics::State::Pending | af_contract::lyrics::State::WorkerBusy => {
            ("正在匹配同步歌词…".into(), String::new())
        }
        af_contract::lyrics::State::Available {
            content: LyricsContent::Instrumental,
            ..
        } => ("纯音乐 · 尽情聆听".into(), String::new()),
        _ => ("暂无同步歌词".into(), String::new()),
    }
}

fn rect_contains(r: DipRect, pt: [f32; 2]) -> bool {
    pt[0] >= r.x && pt[0] < r.x + r.w && pt[1] >= r.y && pt[1] < r.y + r.h
}

struct CachedPanelCover {
    cover: DecodedCover,
    image: Image,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct FullPanelHoverKey {
    source: Option<usize>,
    settings: bool,
    close: bool,
    seek: bool,
    audio_row: bool,
    transport: Option<TransportSlot>,
}

/// 完整大媒体面板非阻塞浮层控制器。
pub(super) struct FullMediaPanelOverlay {
    window: OverlayWindow,
    open: bool,
    context: FullPanelContextSnapshot,
    layout: FullPanelLayout,
    anchor_point: POINT,
    work_area: RECT,
    pointer_dip: Option<[f32; 2]>,
    pressed_transport: Option<TransportSlot>,
    dragging_seek_ratio: Option<f32>,
    transport_motions: [ButtonMotion; TRANSPORT_COUNT],
    spectrum_state: SpectrumState,
    playback_clock: PlaybackClock,
    last_playback_tick: Option<Instant>,
    last_song: Option<Arc<Song>>,
    cover_cache: Option<CachedPanelCover>,
    motion_clock: MotionClock,
    policy: MotionPolicy,
    last_skin: Option<Skin>,
    last_opacity: f32,
    last_render_at: Option<Instant>,
    animating: bool,
    dirty: bool,
    event_buf: Vec<OverlayInputEvent>,
}

impl FullMediaPanelOverlay {
    pub(super) fn new() -> Self {
        let policy = MotionPolicy::Standard;
        Self {
            window: OverlayWindow::new(),
            open: false,
            context: FullPanelContextSnapshot::default(),
            layout: FullPanelLayout::compute(0),
            anchor_point: POINT::default(),
            work_area: RECT::default(),
            pointer_dip: None,
            pressed_transport: None,
            dragging_seek_ratio: None,
            transport_motions: [ButtonMotion::new(policy); TRANSPORT_COUNT],
            spectrum_state: SpectrumState::new(SPECTRUM_BANDS),
            playback_clock: PlaybackClock::new(),
            last_playback_tick: None,
            last_song: None,
            cover_cache: None,
            motion_clock: MotionClock::new(),
            policy,
            last_skin: None,
            last_opacity: 0.0,
            last_render_at: None,
            animating: false,
            dirty: false,
            event_buf: Vec::with_capacity(32),
        }
    }

    pub(super) const fn is_open(&self) -> bool {
        self.open
    }

    pub(super) const fn wants_spectrum(&self) -> bool {
        self.open
    }

    pub(super) const fn wants_lyrics(&self) -> bool {
        self.open
    }

    pub(super) fn wants_tick(&self) -> bool {
        self.open && (self.dirty || self.animating || self.dragging_seek_ratio.is_some())
    }

    pub(super) fn destroy(&mut self) {
        self.close();
        self.cover_cache = None;
        self.window.destroy();
    }

    pub(super) fn close(&mut self) {
        self.window.hide();
        self.open = false;
        self.pointer_dip = None;
        self.pressed_transport = None;
        self.dragging_seek_ratio = None;
        self.last_song = None;
        self.cover_cache = None;
        self.spectrum_state.reset();
        self.motion_clock.reset();
        self.last_playback_tick = None;
        self.last_render_at = None;
        self.animating = false;
        self.dirty = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open(
        &mut self,
        gpu: &mut OverlayGpuShared,
        point: POINT,
        context: FullPanelContextSnapshot,
        song: Option<&Arc<Song>>,
        cover: Option<&DecodedCover>,
        lyrics: &LyricsPayload,
        spectrum: Option<&[f32]>,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> bool {
        self.close();
        let options = OverlayWindowOptions {
            activatable: true,
            click_through: false,
            topmost: true,
        };
        if !self
            .window
            .ensure_ready(gpu, options, w!("AFD Full Media Panel"))
        {
            return false;
        }
        self.policy = if animations_enabled() {
            MotionPolicy::Standard
        } else {
            MotionPolicy::Reduced
        };
        for m in &mut self.transport_motions {
            m.set_policy(self.policy);
        }
        let (_mon, work_area, dpi) = monitor_work_area_and_dpi(point);
        self.context = context;
        self.layout =
            FullPanelLayout::compute_with_cover(self.context.sources.len(), cover.map(|c| c.size));
        self.anchor_point = point;
        self.work_area = work_area;
        let scale = dpi.max(96) as f32 / 96.0;
        let w_px = (self.layout.width_dip * scale).round().max(1.0) as i32;
        let h_px = (self.layout.height_dip * scale).round().max(1.0) as i32;
        let gap_px = (ANCHOR_GAP_DIP * scale).round() as i32;
        let margin_px = (SCREEN_MARGIN_DIP * scale).round() as i32;
        let target = compute_popup_rect(
            PopupAnchor::Point {
                point,
                gap_px,
                prefer_above: None,
            },
            w_px,
            h_px,
            work_area,
            margin_px,
        );

        self.window
            .sync_backdrop(&skin.surface_card, skin.is_dark, true);
        self.window.place(gpu, target, dpi);
        self.last_skin = Some(skin.clone());
        self.last_opacity = overlay_opacity;
        self.sync_song(song, Instant::now());
        self.sync_cover(gpu, cover);
        self.open = true;
        self.dirty = true;
        if !self.render(
            gpu,
            song,
            lyrics,
            spectrum,
            skin,
            overlay_opacity,
            fonts,
            Instant::now(),
        ) {
            self.close();
            return false;
        }
        self.window.show_activated();
        true
    }

    pub(super) fn update_context(&mut self, context: FullPanelContextSnapshot) {
        if !self.open {
            return;
        }
        self.context = context;
        let cover_size = self.cover_cache.as_ref().map(|c| c.cover.size);
        self.layout = FullPanelLayout::compute_with_cover(self.context.sources.len(), cover_size);
        self.dirty = true;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn tick(
        &mut self,
        gpu: &mut OverlayGpuShared,
        song: Option<&Arc<Song>>,
        cover: Option<&DecodedCover>,
        lyrics: &LyricsPayload,
        spectrum: Option<&[f32]>,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
    ) -> Vec<FullPanelAction> {
        let mut actions = Vec::new();
        if !self.open {
            return actions;
        }
        if !self.window.is_alive() {
            self.close();
            return actions;
        }

        let now = Instant::now();
        let song_changed = self.sync_song(song, now);
        let cover_changed = self.sync_cover(gpu, cover);
        if song_changed {
            actions.push(FullPanelAction::RefreshContext);
            self.dirty = true;
        }
        if cover_changed {
            self.dirty = true;
        }
        if self.last_skin.as_ref() != Some(skin)
            || (self.last_opacity - overlay_opacity).abs() > f32::EPSILON
        {
            self.last_skin = Some(skin.clone());
            self.last_opacity = overlay_opacity;
            self.window
                .sync_backdrop(&skin.surface_card, skin.is_dark, true);
            self.dirty = true;
        }

        let mut events = std::mem::take(&mut self.event_buf);
        self.window.drain_events(&mut events);
        let mut dismiss = false;
        let can_seek = song.is_some_and(|s| s.supports(MediaAction::Seek))
            && song
                .and_then(|s| s.live_position_ms())
                .and_then(|(_, d)| d)
                .is_some();

        for ev in events.drain(..) {
            match ev {
                OverlayInputEvent::Deactivated(_)
                | OverlayInputEvent::CloseRequested
                | OverlayInputEvent::Destroyed => {
                    dismiss = true;
                }
                OverlayInputEvent::Paint => {
                    self.dirty = true;
                }
                OverlayInputEvent::KeyDown(vk) => {
                    if vk == VK_ESCAPE.0 {
                        dismiss = true;
                    } else if vk == VK_SPACE.0 {
                        if let Some(track) = song
                            && let Some(op) = track.play_button()
                        {
                            actions.push(FullPanelAction::MediaControl(op));
                        }
                    } else if (vk == VK_LEFT.0 || vk == VK_RIGHT.0)
                        && let Some(track) = song
                    {
                        if can_seek && let Some((_, Some(dur))) = track.live_position_ms() {
                            let cur = self.playback_clock.position_ms().max(0.0).round() as u64;
                            let next = if vk == VK_LEFT.0 {
                                cur.saturating_sub(5_000)
                            } else {
                                cur.saturating_add(5_000).min(dur)
                            };
                            actions.push(FullPanelAction::SeekMs(next as i64));
                        } else {
                            let op = if vk == VK_LEFT.0 {
                                MediaAction::Previous
                            } else {
                                MediaAction::Next
                            };
                            if track.supports(op) {
                                actions.push(FullPanelAction::MediaControl(op));
                            }
                        }
                    }
                }
                OverlayInputEvent::PointerMove(pt) => {
                    let prev_hover = self.hover_key_at(self.pointer_dip);
                    self.pointer_dip = Some(pt);
                    if self.dragging_seek_ratio.is_some() {
                        self.dragging_seek_ratio =
                            Some(seek_ratio_at(self.layout.seek_hit_rect, pt[0]));
                        self.dirty = true;
                    } else if self.hover_key_at(Some(pt)) != prev_hover {
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::PointerLeave => {
                    if self.dragging_seek_ratio.is_none() {
                        self.pointer_dip = None;
                        self.pressed_transport = None;
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::MouseDown(pt) => {
                    self.pointer_dip = Some(pt);
                    if can_seek && rect_contains(self.layout.seek_hit_rect, pt) {
                        self.dragging_seek_ratio =
                            Some(seek_ratio_at(self.layout.seek_hit_rect, pt[0]));
                        self.window.set_capture();
                        self.dirty = true;
                    } else {
                        self.pressed_transport = self.hit_transport(pt);
                        self.dirty = true;
                    }
                }
                OverlayInputEvent::MouseUp(pt) => {
                    self.pointer_dip = Some(pt);
                    if let Some(ratio) = self.dragging_seek_ratio.take() {
                        self.window.release_capture();
                        let final_ratio = seek_ratio_at(self.layout.seek_hit_rect, pt[0]);
                        let effective = if final_ratio.is_finite() {
                            final_ratio
                        } else {
                            ratio
                        };
                        if let Some(track) = song
                            && let Some((_, Some(dur))) = track.live_position_ms()
                        {
                            let target_ms = (dur as f64 * f64::from(effective)).round() as u64;
                            let start_offset = track.timeline.map_or(0, |t| t.start_ms);
                            self.playback_clock
                                .sync(target_ms, track.playing, Some(dur));
                            actions.push(FullPanelAction::SeekMs(
                                start_offset.saturating_add(target_ms as i64),
                            ));
                        }
                        self.dirty = true;
                        continue;
                    }
                    let pressed = self.pressed_transport.take();
                    if rect_contains(self.layout.close_btn, pt) {
                        dismiss = true;
                        continue;
                    }
                    if rect_contains(self.layout.settings_btn, pt) {
                        actions.push(FullPanelAction::OpenSettings);
                        dismiss = true;
                        continue;
                    }
                    if let Some(idx) = self
                        .layout
                        .source_chips
                        .iter()
                        .position(|r| rect_contains(*r, pt))
                        && let Some(src) = self.context.sources.get(idx)
                    {
                        actions.push(FullPanelAction::SelectSource(src.to_media_target()));
                        continue;
                    }
                    if rect_contains(self.layout.audio_row_rect, pt) {
                        actions.push(FullPanelAction::OpenAudioMixer(
                            AudioMixerTab::Output,
                            self.anchor_point,
                        ));
                        dismiss = true;
                        continue;
                    }
                    if let Some(slot) = self.hit_transport(pt)
                        && pressed == Some(slot)
                    {
                        match slot {
                            TransportSlot::AudioOutput => {
                                actions.push(FullPanelAction::OpenAudioMixer(
                                    AudioMixerTab::Output,
                                    self.anchor_point,
                                ));
                                dismiss = true;
                            }
                            TransportSlot::AppMixer => {
                                actions.push(FullPanelAction::OpenAudioMixer(
                                    AudioMixerTab::Applications,
                                    self.anchor_point,
                                ));
                                dismiss = true;
                            }
                            TransportSlot::Previous => {
                                if song.is_some_and(|s| s.supports(MediaAction::Previous)) {
                                    actions
                                        .push(FullPanelAction::MediaControl(MediaAction::Previous));
                                }
                            }
                            TransportSlot::PlayPause => {
                                if let Some(op) = song.and_then(|s| s.play_button()) {
                                    actions.push(FullPanelAction::MediaControl(op));
                                }
                            }
                            TransportSlot::Next => {
                                if song.is_some_and(|s| s.supports(MediaAction::Next)) {
                                    actions.push(FullPanelAction::MediaControl(MediaAction::Next));
                                }
                            }
                        }
                    }
                }
                OverlayInputEvent::CaptureLost => {
                    self.dragging_seek_ratio = None;
                    self.pressed_transport = None;
                    self.dirty = true;
                }
                _ => {}
            }
        }
        self.event_buf = events;

        if dismiss {
            self.close();
            return actions;
        }

        let is_playing = song.is_some_and(|s| s.playing);
        let dt = self.motion_clock.tick(now);
        let spec_active = self.spectrum_state.update(
            spectrum.unwrap_or(&[]),
            dt,
            is_playing && spectrum.is_some(),
        );
        let hovered_slot = self.pointer_dip.and_then(|pt| self.hit_transport(pt));
        let mut buttons_animating = false;
        for slot in TransportSlot::ALL {
            let idx = slot as usize;
            let req = self.transport_motions[idx].step(
                hovered_slot == Some(slot),
                self.pressed_transport == Some(slot),
                dt,
            );
            if req == FrameRequest::Continue {
                buttons_animating = true;
            }
        }
        let clock_refresh_due = is_playing
            && self
                .last_render_at
                .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(120));
        self.animating = spec_active || buttons_animating;

        if self.dirty || spec_active || buttons_animating || clock_refresh_due {
            let _ = self.render(
                gpu,
                song,
                lyrics,
                spectrum,
                skin,
                overlay_opacity,
                fonts,
                now,
            );
        }

        actions
    }

    fn hover_key_at(&self, pt: Option<[f32; 2]>) -> FullPanelHoverKey {
        let Some(p) = pt else {
            return FullPanelHoverKey::default();
        };
        FullPanelHoverKey {
            source: self
                .layout
                .source_chips
                .iter()
                .position(|r| rect_contains(*r, p)),
            settings: rect_contains(self.layout.settings_btn, p),
            close: rect_contains(self.layout.close_btn, p),
            seek: rect_contains(self.layout.seek_hit_rect, p),
            audio_row: rect_contains(self.layout.audio_row_rect, p),
            transport: self.hit_transport(p),
        }
    }

    fn hit_transport(&self, pt: [f32; 2]) -> Option<TransportSlot> {
        TransportSlot::ALL
            .into_iter()
            .find(|slot| rect_contains(self.layout.transport_rects[*slot as usize], pt))
    }

    fn sync_song(&mut self, song: Option<&Arc<Song>>, now: Instant) -> bool {
        let changed = match (&self.last_song, song) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a.as_ref() != b.as_ref(),
            (None, None) => false,
            _ => true,
        };
        if changed {
            let switched = match (&self.last_song, song) {
                (Some(a), Some(b)) => !a.same_track(b),
                (None, None) => false,
                _ => true,
            };
            if switched {
                self.playback_clock.reset();
                self.last_playback_tick = None;
                self.dragging_seek_ratio = None;
            }
            if let Some(track) = song {
                if let Some((pos, dur)) = track.live_position_ms() {
                    self.playback_clock.sync(pos, track.playing, dur);
                } else {
                    self.playback_clock.sync(0, track.playing, None);
                }
                self.last_playback_tick = Some(now);
            } else {
                self.playback_clock.reset();
                self.last_playback_tick = None;
            }
            self.last_song = song.cloned();
        }
        changed
    }

    fn sync_cover(&mut self, gpu: &OverlayGpuShared, cover: Option<&DecodedCover>) -> bool {
        let Some(cover) = cover else {
            return self.cover_cache.take().is_some();
        };
        if self
            .cover_cache
            .as_ref()
            .is_some_and(|c| c.cover.ptr_eq(cover))
        {
            return false;
        }
        let expected = (cover.size[0] as usize)
            .checked_mul(cover.size[1] as usize)
            .and_then(|n| n.checked_mul(4));
        if cover.size[0] == 0 || cover.size[1] == 0 || expected != Some(cover.pixels.len()) {
            return self.cover_cache.take().is_some();
        }
        match gpu.upload_rgba(cover.size, &cover.pixels) {
            Ok(image) => {
                self.cover_cache = Some(CachedPanelCover {
                    cover: cover.clone(),
                    image,
                });
                true
            }
            Err(_) => self.cover_cache.take().is_some(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        &mut self,
        gpu: &mut OverlayGpuShared,
        song: Option<&Arc<Song>>,
        lyrics: &LyricsPayload,
        _spectrum: Option<&[f32]>,
        skin: &Skin,
        overlay_opacity: f32,
        fonts: &mut FontSystem,
        now: Instant,
    ) -> bool {
        let playback_dt = self.last_playback_tick.replace(now).map_or(0.0, |prev| {
            now.saturating_duration_since(prev).as_secs_f64()
        });
        let live_pos_ms = self.playback_clock.advance_elapsed(playback_dt);
        let live_pos_u64 = live_pos_ms.max(0.0).round() as u64;
        let duration_ms = song.and_then(|s| s.live_position_ms()).and_then(|(_, d)| d);
        let (effective_pos_ms, progress_ratio) = match (self.dragging_seek_ratio, duration_ms) {
            (Some(ratio), Some(dur)) if dur > 0 => {
                ((dur as f64 * f64::from(ratio)).round() as u64, ratio)
            }
            (None, Some(dur)) if dur > 0 => (
                live_pos_u64.min(dur),
                (live_pos_ms / dur as f64).clamp(0.0, 1.0) as f32,
            ),
            _ => (0, 0.0),
        };

        let (lyric_primary, lyric_secondary) =
            extract_lyric_preview(lyrics, effective_pos_ms, song.is_some());
        let playing = song.is_some_and(|s| s.playing);
        let status_caption = match song {
            Some(track) => format!(
                "{} · {}",
                if track.playing {
                    "正在播放"
                } else {
                    "已暂停"
                },
                friendly_source_name(track.source_id())
            ),
            None => "当前未播放媒体".into(),
        };
        let view = FullPanelViewData {
            status_caption,
            title: song.map_or_else(|| "暂无正在播放的曲目".into(), |s| s.title.clone()),
            artist: song
                .map(|s| {
                    if s.artist.trim().is_empty() {
                        "未知艺术家".into()
                    } else {
                        s.artist.clone()
                    }
                })
                .unwrap_or_else(|| "打开播放器后自动同步封面、歌词与频谱".into()),
            playing,
            can_previous: song.is_some_and(|s| s.supports(MediaAction::Previous)),
            can_play_pause: song.and_then(|s| s.play_button()).is_some(),
            can_next: song.is_some_and(|s| s.supports(MediaAction::Next)),
            can_seek: song.is_some_and(|s| s.supports(MediaAction::Seek)) && duration_ms.is_some(),
            progress_ratio,
            elapsed_text: if duration_ms.is_some() {
                format_time_ms(effective_pos_ms)
            } else {
                "--:--".into()
            },
            duration_text: duration_ms.map_or_else(|| "--:--".into(), format_time_ms),
            lyric_primary,
            lyric_secondary,
            audio_device_label: self
                .context
                .default_output_name
                .clone()
                .unwrap_or_else(|| "默认输出设备".into()),
            audio_volume_label: self
                .context
                .active_volume_label
                .clone()
                .unwrap_or_else(|| "--%".into()),
            queue_header_badge: if self.context.queue_items.is_empty() {
                "离线".into()
            } else if self.context.queue_player_name.is_empty() {
                format!("{} 首", self.context.queue_items.len())
            } else {
                format!(
                    "{} · {} 首",
                    self.context.queue_player_name,
                    self.context.queue_items.len()
                )
            },
        };

        let pt = self.pointer_dip;
        let interaction = FullPanelInteractionState {
            hovered_source: pt.and_then(|p| {
                self.layout
                    .source_chips
                    .iter()
                    .position(|r| rect_contains(*r, p))
            }),
            hovered_settings: pt.is_some_and(|p| rect_contains(self.layout.settings_btn, p)),
            hovered_close: pt.is_some_and(|p| rect_contains(self.layout.close_btn, p)),
            hovered_seek: pt.is_some_and(|p| rect_contains(self.layout.seek_hit_rect, p)),
            dragging_seek: self.dragging_seek_ratio.is_some(),
            hovered_audio_row: pt.is_some_and(|p| rect_contains(self.layout.audio_row_rect, p)),
            transport_motions: self.transport_motions,
        };

        let dpi = self.window.dpi().max(96);
        let backdrop_active = self.window.backdrop_active();
        let icons = rasterize_full_panel_icons(
            skin,
            dpi,
            view.playing,
            view.can_previous,
            view.can_play_pause,
            view.can_next,
            |id, px, color| gpu.rasterize_icon(skin.icon_pack, id, px, color),
        );
        let cover_img = self.cover_cache.as_ref().map(|c| &c.image);
        let mut frame = Frame::new(dpi, Duration::ZERO);
        draw_full_panel_into(
            &mut frame,
            [0.0, 0.0],
            &self.layout,
            &view,
            &self.context,
            cover_img,
            self.spectrum_state.levels(),
            Some(self.spectrum_state.peaks()),
            &icons,
            &interaction,
            skin,
            backdrop_active,
            overlay_opacity,
        );
        match self.window.present(gpu, &frame, fonts) {
            Ok(PresentOutcome::Presented) => {
                self.dirty = false;
                self.last_render_at = Some(now);
                true
            }
            Ok(PresentOutcome::RetryLater | PresentOutcome::Occluded) => true,
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_lyrics::{Document, Format, Line};

    #[test]
    fn format_time_ms_handles_minutes_and_hours() {
        assert_eq!(format_time_ms(0), "00:00");
        assert_eq!(format_time_ms(65_000), "01:05");
        assert_eq!(format_time_ms(3_661_000), "1:01:01");
    }

    #[test]
    fn seek_ratio_clamps_to_unit_interval() {
        let rect = DipRect::new(14.0, 170.0, 356.0, 20.0);
        assert_eq!(seek_ratio_at(rect, 0.0), 0.0);
        assert_eq!(seek_ratio_at(rect, 20.0), 0.0);
        assert!((seek_ratio_at(rect, 192.0) - 0.5).abs() < 0.01);
        assert_eq!(seek_ratio_at(rect, 999.0), 1.0);
    }

    #[test]
    fn extract_lyric_preview_tracks_active_line_and_translation() {
        let doc = Document {
            format: Format::Lrc,
            content: LyricsContent::Lyrics,
            lines: vec![
                Line {
                    start_ms: 1000,
                    end_ms: 4000,
                    text: "Starlight drifts across the bay".into(),
                    translation: Some("星光掠过海湾".into()),
                    romanization: None,
                    words: Vec::new(),
                    is_background: false,
                },
                Line {
                    start_ms: 4500,
                    end_ms: 8000,
                    text: "Hold the silence until dawn".into(),
                    translation: None,
                    romanization: None,
                    words: Vec::new(),
                    is_background: false,
                },
            ],
        };
        let payload = LyricsPayload {
            state: af_contract::lyrics::State::Available {
                format: Format::Lrc,
                content: LyricsContent::Lyrics,
                line_count: 2,
            },
            document: Some(Arc::new(doc)),
        };
        assert_eq!(
            extract_lyric_preview(&payload, 2200, true),
            (
                "Starlight drifts across the bay".into(),
                "星光掠过海湾".into()
            )
        );
        assert_eq!(
            extract_lyric_preview(&payload, 5000, true),
            ("Hold the silence until dawn".into(), String::new())
        );
    }
}
