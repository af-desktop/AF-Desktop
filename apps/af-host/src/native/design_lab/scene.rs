//! 视觉规范实验室共享渲染与命中映射（零 Win32 依赖）：实机窗口与离屏导出共用同一套绘制管线。

use std::{collections::HashMap, time::Duration};

use af_motion::{FrameRequest, MotionPolicy};
use af_render::{
    Color, Effect, FontFamily, FontSystem, Frame, Gradient, Image, Layer, Paint, Rect, Renderer,
    TextAlign, TextSpec,
};
use af_skin::{IconId, IconPackId, NativeBackdropKind, Skin, contrast_ratio, resolve_icon_svg};
use af_widgets::{
    ButtonMotion, CoverBox, IconButton, LyricView, MarqueeState, MarqueeTrackText, SpectrumKind,
    SpectrumView, SurfaceFrame, TrackLayoutMode, TrackText, measure_text_width_dip,
};

use super::{
    ButtonRadiusPreset, CANVAS_HEIGHT_DIP, CANVAS_WIDTH_DIP, CanvasBackdrop, DesignLabParams,
    MaterialPreset, MockDataPreset, SkinPreset, mock_track,
};

/// 所有支持鼠标悬停与按压弹簧反馈的演示按钮总数。
pub(super) const DEMO_BUTTON_COUNT: usize = 27;

// 演示按钮槽位索引（用于统一驱动 ButtonMotion 与 Tooltip）。
pub(super) const BTN_STATE_NORMAL: usize = 0;
pub(super) const BTN_STATE_PRIMARY: usize = 1;
pub(super) const BTN_STATE_ACTIVE: usize = 2;
pub(super) const BTN_SPRING_PREV: usize = 3;
pub(super) const BTN_SPRING_PLAY: usize = 4;
pub(super) const BTN_SPRING_NEXT: usize = 5;
pub(super) const BTN_SPRING_LYRICS: usize = 6;
pub(super) const BTN_TASKBAR_PREV: usize = 7;
pub(super) const BTN_TASKBAR_PLAY: usize = 8;
pub(super) const BTN_TASKBAR_NEXT: usize = 9;
pub(super) const BTN_QUICK_OUT: usize = 10;
pub(super) const BTN_QUICK_VOL: usize = 11;
pub(super) const BTN_QUICK_LAUNCH: usize = 12;
pub(super) const BTN_HOVER_START: usize = 13; // 8 个：13..=20
pub(super) const BTN_CARD_START: usize = 21; // 5 个：21..=25
pub(super) const BTN_EXTRA_UNUSED: usize = 26;

const HOVER_ACTIONS: [(IconId, &str, bool); 8] = [
    (IconId::Previous, "上一曲", false),
    (IconId::Play, "播放 / 暂停", true),
    (IconId::Next, "下一曲", false),
    (IconId::OutputDevice, "音频输出设备", false),
    (IconId::InputDevice, "音频输入设备", false),
    (IconId::AppVolume, "应用音量混音器", false),
    (IconId::Queue, "播放队列", false),
    (IconId::FullPanel, "展开完整面板", false),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HitTarget {
    SelectSkin(SkinPreset),
    SelectMaterial(MaterialPreset),
    SelectBackdrop(CanvasBackdrop),
    SelectIconPack(IconPackId),
    SelectMockData(MockDataPreset),
    StepOuterRadius(i8),
    StepButtonRadius(i8),
    StepDensity(i8),
    StepIconRatio(i8),
    StepOverlayOpacity(i8),
    LockAndExport,
    CloseWindow,
    DemoButton(usize),
}

#[derive(Default)]
pub(super) struct LabHitMap {
    items: Vec<(Rect, HitTarget)>,
}

impl LabHitMap {
    pub(super) fn clear(&mut self) {
        self.items.clear();
    }

    pub(super) fn push(&mut self, rect: Rect, target: HitTarget) {
        self.items.push((rect, target));
    }

    pub(super) fn hit_test(&self, pt: [f32; 2]) -> Option<HitTarget> {
        let [px, py] = pt;
        self.items.iter().rev().find_map(|(r, t)| {
            (px >= r.x && px <= r.x + r.w && py >= r.y && py <= r.y + r.h).then_some(*t)
        })
    }
}

pub(super) struct LabButtonStates {
    motions: [ButtonMotion; DEMO_BUTTON_COUNT],
}

impl Default for LabButtonStates {
    fn default() -> Self {
        Self {
            motions: [ButtonMotion::new(MotionPolicy::Standard); DEMO_BUTTON_COUNT],
        }
    }
}

impl LabButtonStates {
    pub(super) fn set_policy(&mut self, policy: MotionPolicy) {
        for m in &mut self.motions {
            m.set_policy(policy);
        }
    }

    pub(super) fn step(
        &mut self,
        hovered: Option<HitTarget>,
        pressed: Option<HitTarget>,
        dt_s: f32,
    ) -> bool {
        let mut moving = false;
        for (idx, m) in self.motions.iter_mut().enumerate() {
            let is_hov = hovered == Some(HitTarget::DemoButton(idx));
            let is_prs = pressed == Some(HitTarget::DemoButton(idx));
            if m.step(is_hov, is_prs, dt_s) == FrameRequest::Continue {
                moving = true;
            }
        }
        moving
    }

    pub(super) fn get(&self, idx: usize) -> ButtonMotion {
        self.motions[idx.min(DEMO_BUTTON_COUNT - 1)]
    }

    pub(super) fn max_activity(&self) -> (f32, f32) {
        let mut max_h = 0.0f32;
        let mut max_p = 0.0f32;
        for m in &self.motions {
            max_h = max_h.max(m.hover_t());
            max_p = max_p.max(m.press_t());
        }
        (max_h, max_p)
    }
}

/// 预栅格化并缓存在本帧存活的图标纹理键。
#[derive(Clone, Copy, Eq, PartialEq, Hash)]
struct IconKey {
    id: IconId,
    px: u32,
    color: Color,
}

pub(super) struct LabAssets {
    icons: HashMap<IconKey, Image>,
    pub(super) cover: Option<Image>,
}

impl LabAssets {
    pub(super) fn prepare(
        renderer: &Renderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dpi: u32,
        skin: &Skin,
        params: DesignLabParams,
        cover: Option<Image>,
    ) -> Result<Self, String> {
        let scale = dpi.max(96) as f32 / 96.0;
        let ratio = params.icon_ratio();
        let mut icons = HashMap::new();
        let mut fetch = |id: IconId, dip: f32, color: Color| -> Result<(), String> {
            let px = (dip * scale).round().max(12.0) as u32;
            let key = IconKey { id, px, color };
            if icons.contains_key(&key) {
                return Ok(());
            }
            let svg = resolve_icon_svg(skin.icon_pack, id, None);
            let img = renderer.svg_tinted(device, queue, [px, px], svg.as_bytes(), color)?;
            icons.insert(key, img);
            Ok(())
        };

        let fg = IconButton::icon_color(skin, false, false, false);
        let fg_primary = IconButton::icon_color(skin, true, false, false);
        let fg_accent = IconButton::icon_color(skin, false, true, false);
        let fg_disabled = IconButton::icon_color(skin, false, false, true);

        // 1C 图标网格（32 DIP 单元）
        let spec_icon_dip = (32.0 * ratio).round().clamp(12.0, 24.0);
        for id in IconId::ALL {
            fetch(id, spec_icon_dip, fg)?;
        }
        // 关闭按钮
        fetch(IconId::Close, 12.0, fg)?;

        // 1D 按钮 6 态（48×34，按短边 34 算图标）
        let state_icon_dip = (34.0 * ratio).round().clamp(12.0, 24.0);
        fetch(IconId::Play, state_icon_dip, fg)?;
        fetch(IconId::Play, state_icon_dip, fg_primary)?;
        fetch(IconId::Play, state_icon_dip, fg_disabled)?;
        fetch(IconId::Lyrics, state_icon_dip, fg_accent)?;
        fetch(IconId::Previous, state_icon_dip, fg)?;
        fetch(IconId::Next, state_icon_dip, fg)?;
        fetch(IconId::Pause, state_icon_dip, fg_primary)?;

        // 2A 任务栏按钮（28×28）
        let tb_icon_dip = (28.0 * ratio).round().clamp(12.0, 20.0);
        for id in [
            IconId::Previous,
            IconId::Next,
            IconId::OutputDevice,
            IconId::AppVolume,
            IconId::QuickLaunch,
        ] {
            fetch(id, tb_icon_dip, fg)?;
        }
        fetch(IconId::Pause, tb_icon_dip, fg_primary)?;
        fetch(IconId::Play, tb_icon_dip, fg_primary)?;

        // 2B 悬停控制条（30×30）
        let hb_icon_dip = (30.0 * ratio).round().clamp(12.0, 22.0);
        for (id, _, primary) in HOVER_ACTIONS {
            let color = if primary { fg_primary } else { fg };
            fetch(id, hb_icon_dip, color)?;
            if id == IconId::Play {
                fetch(IconId::Pause, hb_icon_dip, fg_primary)?;
            }
        }

        // 2C 桌面大卡片（34 高度）
        let card_icon_dip = (34.0 * ratio).round().clamp(12.0, 24.0);
        for id in [IconId::Previous, IconId::Next, IconId::Queue] {
            fetch(id, card_icon_dip, fg)?;
        }
        fetch(IconId::Lyrics, card_icon_dip, fg_accent)?;
        fetch(IconId::Play, card_icon_dip, fg_primary)?;
        fetch(IconId::Pause, card_icon_dip, fg_primary)?;

        // 无封面测试预设（2A 32×32 与 2C 58×58 CoverBox 居中音符占位）
        if cover.is_none() {
            for side_dip in [32.0_f32, 58.0_f32] {
                let note_dip = (side_dip * 0.48).round().clamp(12.0, 48.0);
                fetch(IconId::MusicNote, note_dip, skin.colors.muted_foreground)?;
            }
        }

        Ok(Self { icons, cover })
    }

    fn icon(&self, id: IconId, dip: f32, dpi: u32, color: Color) -> Option<&Image> {
        let scale = dpi.max(96) as f32 / 96.0;
        let px = (dip * scale).round().max(12.0) as u32;
        self.icons.get(&IconKey { id, px, color })
    }

    fn cover_placeholder(&self, cover_side_dip: f32, dpi: u32, color: Color) -> Option<&Image> {
        if self.cover.is_some() {
            return None;
        }
        let note_dip = (cover_side_dip * 0.48).round().clamp(12.0, 48.0);
        self.icon(IconId::MusicNote, note_dip, dpi, color)
    }
}

pub(super) struct LabCanvas<'a> {
    pub params: DesignLabParams,
    pub skin: &'a Skin,
    pub assets: &'a LabAssets,
    pub dpi: u32,
    pub native_dwm_active: bool,
    pub is_playing: bool,
    pub hovered_target: Option<HitTarget>,
    pub export_status: Option<&'a str>,
    pub show_close_button: bool,
    pub buttons: &'a LabButtonStates,
    pub marquee: &'a MarqueeState,
    pub spectrum: &'a [f32],
    pub peaks: &'a [f32],
}

impl<'a> LabCanvas<'a> {
    pub(super) fn build_frame(
        &self,
        fonts: &mut FontSystem,
        lyrics: &'a mut LyricView,
        playback_ms: f64,
        dt_s: f32,
        hit_map: &mut LabHitMap,
    ) -> Frame<'a> {
        hit_map.clear();
        let mut frame = Frame::new(self.dpi, Duration::ZERO);
        let skin = self.skin;
        let outer_r = self.params.outer_radius_dip();
        let btn_r = self.params.button_radius.radius_dip();
        let ratio = self.params.icon_ratio();
        let track = mock_track(self.params.mock_data);
        let sans = FontFamily::Named(&skin.typography.sans_family);
        let mono = FontFamily::Named(&skin.typography.mono_family);

        let use_native_transparent = self.params.backdrop == CanvasBackdrop::TransparentDesktop
            && self.native_dwm_active
            && !skin.high_contrast;

        // 1. 底层测试底板
        if !use_native_transparent {
            self.draw_test_backdrop(&mut frame);
        }

        // 2. 顶部控制栏（y=12..108, h=96）
        let top_rect = Rect::new(16.0, 12.0, 1208.0, 96.0);
        self.draw_surface(&mut frame, top_rect, outer_r, false);
        self.draw_top_controls(&mut frame, top_rect, sans, mono, hit_map);

        // 3. 上区：积木标本区（y=118..406, h=288）
        let upper_y = 118.0;
        let upper_h = 288.0;
        let col_gap = 12.0;
        let card_1a = Rect::new(16.0, upper_y, 246.0, upper_h);
        let card_1b = Rect::new(card_1a.x + card_1a.w + col_gap, upper_y, 250.0, upper_h);
        let card_1c = Rect::new(card_1b.x + card_1b.w + col_gap, upper_y, 360.0, upper_h);
        let card_1d = Rect::new(card_1c.x + card_1c.w + col_gap, upper_y, 316.0, upper_h);

        self.draw_spacing_and_concentric(&mut frame, card_1a, outer_r, sans, mono);
        self.draw_typography_and_swatches(&mut frame, card_1b, outer_r, sans, mono);
        self.draw_icon_catalog(&mut frame, card_1c, outer_r, ratio, sans, mono);
        self.draw_button_states(
            &mut frame, card_1d, outer_r, btn_r, ratio, sans, mono, hit_map,
        );

        // 4. 下区：三档组件同框区（y=418..804, h=386）
        let lower_y = 418.0;
        let lower_h = 386.0;
        let left_w = 720.0;
        let panel_2a = Rect::new(16.0, lower_y, left_w, 152.0);
        let panel_2b = Rect::new(16.0, lower_y + 152.0 + 12.0, left_w, 222.0);
        let panel_2c = Rect::new(16.0 + left_w + 12.0, lower_y, 476.0, lower_h);

        self.draw_taskbar_tier(
            &mut frame, fonts, panel_2a, outer_r, btn_r, ratio, &track, sans, hit_map,
        );
        self.draw_hover_bar_tier(&mut frame, panel_2b, outer_r, btn_r, ratio, sans, hit_map);
        self.draw_desktop_card_tier(
            &mut frame,
            fonts,
            lyrics,
            playback_ms,
            dt_s,
            panel_2c,
            outer_r,
            btn_r,
            ratio,
            &track,
            sans,
            hit_map,
        );

        let _ = BTN_EXTRA_UNUSED;
        frame
    }

    fn draw_test_backdrop(&self, frame: &mut Frame<'a>) {
        let full = Rect::new(0.0, 0.0, CANVAS_WIDTH_DIP, CANVAS_HEIGHT_DIP);
        let skin = self.skin;
        match self.params.backdrop {
            CanvasBackdrop::PureWhite => {
                frame.quad(full, 0.0, Paint::Solid([255, 255, 255, 255]));
            }
            CanvasBackdrop::PureBlack => {
                frame.quad(full, 0.0, Paint::Solid([0, 0, 0, 255]));
            }
            CanvasBackdrop::FancyGradient => {
                frame.quad(
                    full,
                    0.0,
                    Paint::Linear {
                        from: [0.0, 0.0],
                        to: [1.0, 1.0],
                        stops: Gradient {
                            colors: [[28, 18, 64, 255], [104, 48, 148, 255], [20, 118, 152, 255]],
                            middle: 0.48,
                        },
                    },
                );
                frame.ellipse(
                    Rect::new(80.0, 90.0, 380.0, 380.0),
                    Paint::Solid([255, 107, 107, 180]),
                );
                frame.ellipse(
                    Rect::new(430.0, 290.0, 420.0, 420.0),
                    Paint::Solid([78, 205, 196, 170]),
                );
                frame.ellipse(
                    Rect::new(840.0, 120.0, 360.0, 360.0),
                    Paint::Solid([124, 92, 255, 190]),
                );
            }
            CanvasBackdrop::TransparentDesktop => {
                if skin.high_contrast {
                    frame.quad(full, 0.0, Paint::Solid([0, 0, 0, 255]));
                    return;
                }
                if skin.is_dark {
                    frame.quad(
                        full,
                        0.0,
                        Paint::Linear {
                            from: [0.0, 0.0],
                            to: [1.0, 1.0],
                            stops: Gradient {
                                colors: [[14, 22, 38, 255], [24, 34, 58, 255], [18, 28, 44, 255]],
                                middle: 0.5,
                            },
                        },
                    );
                    frame.ellipse(
                        Rect::new(140.0, 40.0, 480.0, 420.0),
                        Paint::Solid([62, 118, 206, 62]),
                    );
                    frame.ellipse(
                        Rect::new(720.0, 380.0, 520.0, 420.0),
                        Paint::Solid([112, 82, 196, 56]),
                    );
                } else {
                    frame.quad(
                        full,
                        0.0,
                        Paint::Linear {
                            from: [0.0, 0.0],
                            to: [1.0, 1.0],
                            stops: Gradient {
                                colors: [
                                    [218, 232, 248, 255],
                                    [234, 240, 250, 255],
                                    [214, 226, 242, 255],
                                ],
                                middle: 0.52,
                            },
                        },
                    );
                    frame.ellipse(
                        Rect::new(120.0, 60.0, 460.0, 360.0),
                        Paint::Solid([132, 188, 255, 84]),
                    );
                    frame.ellipse(
                        Rect::new(740.0, 360.0, 460.0, 380.0),
                        Paint::Solid([204, 176, 252, 74]),
                    );
                }
                // 极淡参考点阵，用于观察透明玻璃层穿透感。
                let dot = if skin.is_dark {
                    [255, 255, 255, 16]
                } else {
                    [24, 36, 56, 18]
                };
                let mut y = 32.0;
                while y < CANVAS_HEIGHT_DIP {
                    let mut x = 32.0;
                    while x < CANVAS_WIDTH_DIP {
                        frame.quad(Rect::new(x, y, 2.0, 2.0), 1.0, Paint::Solid(dot));
                        x += 48.0;
                    }
                    y += 48.0;
                }
            }
        }
    }

    fn draw_surface(&self, frame: &mut Frame<'a>, rect: Rect, radius: f32, focused: bool) {
        let skin = self.skin;
        let use_native_transparent = self.params.backdrop == CanvasBackdrop::TransparentDesktop
            && self.native_dwm_active
            && !skin.high_contrast;
        let overlay = self.params.overlay_opacity();

        if use_native_transparent && skin.surface_card.is_glass() {
            SurfaceFrame::new(rect)
                .native_backdrop(true)
                .overlay_opacity(overlay)
                .corner_radius(radius)
                .focused(focused)
                .draw(frame, skin);
            return;
        }

        if skin.high_contrast || !skin.surface_card.is_glass() {
            SurfaceFrame::new(rect)
                .native_backdrop(false)
                .corner_radius(radius)
                .focused(focused)
                .draw(frame, skin);
            return;
        }

        // 离屏或测试底板下复用 af-render Effect::Glass 呈现真实折射磨砂。
        let (blur_dip, base_alpha): (f32, u16) = match self.params.material.native_kind() {
            Some(NativeBackdropKind::Acrylic) => (18.0, if skin.is_dark { 150 } else { 172 }),
            Some(NativeBackdropKind::Mica) => (28.0, if skin.is_dark { 178 } else { 196 }),
            Some(NativeBackdropKind::MicaAlt) => (34.0, if skin.is_dark { 190 } else { 206 }),
            None => (0.0, 255),
        };
        let extra = (overlay * 255.0).round() as u16;
        let tint_alpha = (base_alpha + extra / 2).min(245) as u8;
        let base_tint = skin.colors.card;
        let tint = [base_tint[0], base_tint[1], base_tint[2], tint_alpha];

        let mut surface_overlay = Frame::new(self.dpi, Duration::ZERO);
        SurfaceFrame::new(rect)
            .native_backdrop(true)
            .overlay_opacity(0.0)
            .corner_radius(radius)
            .focused(focused)
            .draw(&mut surface_overlay, skin);

        frame.effect(
            Layer::new(rect),
            surface_overlay,
            None,
            Effect::Glass {
                radius_dip: blur_dip,
                corner_dip: radius,
                tint,
            },
        );
    }

    fn draw_top_controls(
        &self,
        frame: &mut Frame<'a>,
        rect: Rect,
        sans: FontFamily<'a>,
        mono: FontFamily<'a>,
        hit_map: &mut LabHitMap,
    ) {
        let skin = self.skin;
        let x0 = rect.x + 12.0;

        // Row 1: 标题 + 参数摘要 + 锁定导出 + 关闭
        let row1_y = rect.y + 8.0;
        frame.text_spec(TextSpec {
            text: "AFD 视觉规范实验室",
            bounds: Rect::new(x0, row1_y, 200.0, 24.0),
            size_dip: 15.0,
            line_height_dip: Some(24.0),
            color: skin.colors.foreground,
            weight: 700,
            family: sans,
            align: TextAlign::Left,
        });

        let summary = self.params.summary_text();
        let pill_rect = Rect::new(x0 + 178.0, row1_y + 1.0, 300.0, 22.0);
        let pill_bg = if skin.high_contrast {
            skin.colors.muted
        } else {
            with_alpha(skin.colors.muted, 180)
        };
        frame.quad(pill_rect, 4.0, Paint::Solid(pill_bg));
        frame.quad(
            pill_rect,
            4.0,
            Paint::Outline {
                color: skin.colors.border,
                width_dip: 1.0,
            },
        );
        // 借用栈外 String 需直接绘制：用静态安全方式，改为在 text_spec 前先构造临时文本不成立 ->
        // Frame<'a> 借用 &'a str，使用 Box::leak? 绝不可泄漏。
        // 改用结构化分片静态标签绘制参数摘要！
        self.draw_summary_pill_static(frame, pill_rect, mono);
        let _ = summary;

        // 右侧按钮组
        let close_w = if self.show_close_button { 26.0 } else { 0.0 };
        let lock_w = 160.0;
        let lock_x = rect.x + rect.w
            - 12.0
            - close_w
            - (if self.show_close_button { 8.0 } else { 0.0 })
            - lock_w;
        let lock_rect = Rect::new(lock_x, row1_y, lock_w, 24.0);
        let lock_hovered = self.hovered_target == Some(HitTarget::LockAndExport);
        let lock_bg = if lock_hovered && !skin.high_contrast {
            with_alpha(skin.colors.primary, 255)
        } else {
            with_alpha(
                skin.colors.primary,
                if skin.high_contrast { 255 } else { 232 },
            )
        };
        frame.quad(lock_rect, 5.0, Paint::Solid(lock_bg));
        if skin.high_contrast {
            frame.quad(
                lock_rect,
                5.0,
                Paint::Outline {
                    color: skin.colors.border_focused,
                    width_dip: 1.5,
                },
            );
        }
        frame.text_spec(TextSpec {
            text: "锁定并导出规范快照",
            bounds: lock_rect,
            size_dip: 11.5,
            line_height_dip: Some(24.0),
            color: skin.colors.primary_foreground,
            weight: 600,
            family: sans,
            align: TextAlign::Center,
        });
        hit_map.push(lock_rect, HitTarget::LockAndExport);

        if let Some(status) = self.export_status {
            frame.text_spec(TextSpec {
                text: status,
                bounds: Rect::new(lock_x - 210.0, row1_y, 200.0, 24.0),
                size_dip: 11.0,
                line_height_dip: Some(24.0),
                color: skin.colors.success,
                weight: 500,
                family: sans,
                align: TextAlign::Right,
            });
        }

        if self.show_close_button {
            let close_rect = Rect::new(rect.x + rect.w - 12.0 - 24.0, row1_y, 24.0, 24.0);
            let fg = IconButton::icon_color(skin, false, false, false);
            let icon = self.assets.icon(IconId::Close, 12.0, self.dpi, fg);
            let hovered = self.hovered_target == Some(HitTarget::CloseWindow);
            let mut bm = ButtonMotion::new(MotionPolicy::Reduced);
            bm.step(hovered, false, 0.0);
            IconButton::new(close_rect)
                .icon(icon, 12.0)
                .corner_radius(4.0)
                .motion(bm)
                .draw(frame, skin);
            hit_map.push(close_rect, HitTarget::CloseWindow);
        }

        // Row 2: 皮肤 / 材质 / 底板 / 图标包
        let row2_y = rect.y + 37.0;
        let mut cx = x0;
        cx = self.draw_group_label(frame, cx, row2_y, "皮肤", sans);
        for preset in SkinPreset::ALL {
            let w = chip_width(preset.label_zh());
            let r = Rect::new(cx, row2_y, w, 22.0);
            self.draw_chip(
                frame,
                r,
                preset.label_zh(),
                self.params.skin == preset,
                HitTarget::SelectSkin(preset),
                sans,
            );
            hit_map.push(r, HitTarget::SelectSkin(preset));
            cx += w + 4.0;
        }
        cx += 10.0;
        cx = self.draw_group_label(frame, cx, row2_y, "材质", sans);
        for mat in MaterialPreset::ALL {
            let w = chip_width(mat.label_zh());
            let r = Rect::new(cx, row2_y, w, 22.0);
            self.draw_chip(
                frame,
                r,
                mat.label_zh(),
                self.params.material == mat,
                HitTarget::SelectMaterial(mat),
                sans,
            );
            hit_map.push(r, HitTarget::SelectMaterial(mat));
            cx += w + 4.0;
        }
        cx += 10.0;
        cx = self.draw_group_label(frame, cx, row2_y, "底板", sans);
        for bd in CanvasBackdrop::ALL {
            let w = chip_width(bd.label_zh());
            let r = Rect::new(cx, row2_y, w, 22.0);
            self.draw_chip(
                frame,
                r,
                bd.label_zh(),
                self.params.backdrop == bd,
                HitTarget::SelectBackdrop(bd),
                sans,
            );
            hit_map.push(r, HitTarget::SelectBackdrop(bd));
            cx += w + 4.0;
        }
        cx += 10.0;
        cx = self.draw_group_label(frame, cx, row2_y, "图标", sans);
        for pack in IconPackId::ALL {
            let label = match pack {
                IconPackId::FluentRegular => "Fluent线",
                IconPackId::FluentFilled => "Fluent实",
                IconPackId::Lucide => "Lucide",
            };
            let w = chip_width(label);
            let r = Rect::new(cx, row2_y, w, 22.0);
            self.draw_chip(
                frame,
                r,
                label,
                self.params.icon_pack == pack,
                HitTarget::SelectIconPack(pack),
                sans,
            );
            hit_map.push(r, HitTarget::SelectIconPack(pack));
            cx += w + 4.0;
        }

        // Row 3: 数据 Mock + 5 个 [-] / [+] 步进微调器
        let row3_y = rect.y + 66.0;
        let mut sx = x0;
        sx = self.draw_group_label(frame, sx, row3_y, "数据", sans);
        for data in MockDataPreset::ALL {
            let w = chip_width(data.label_zh());
            let r = Rect::new(sx, row3_y, w, 22.0);
            self.draw_chip(
                frame,
                r,
                data.label_zh(),
                self.params.mock_data == data,
                HitTarget::SelectMockData(data),
                sans,
            );
            hit_map.push(r, HitTarget::SelectMockData(data));
            sx += w + 4.0;
        }
        sx += 16.0;

        let outer_val = match self.params.outer_radius_idx {
            0 => "4",
            1 => "6",
            2 => "8",
            _ => "12",
        };
        sx = self.draw_stepper(
            frame,
            sx,
            row3_y,
            "外圆角",
            outer_val,
            40.0,
            HitTarget::StepOuterRadius(-1),
            HitTarget::StepOuterRadius(1),
            sans,
            hit_map,
        );
        sx += 12.0;

        sx = self.draw_stepper(
            frame,
            sx,
            row3_y,
            "按钮角",
            self.params.button_radius.label_zh(),
            44.0,
            HitTarget::StepButtonRadius(-1),
            HitTarget::StepButtonRadius(1),
            sans,
            hit_map,
        );
        sx += 12.0;

        sx = self.draw_stepper(
            frame,
            sx,
            row3_y,
            "密度",
            self.params.density.label_zh(),
            44.0,
            HitTarget::StepDensity(-1),
            HitTarget::StepDensity(1),
            sans,
            hit_map,
        );
        sx += 12.0;

        let ratio_val = match self.params.icon_ratio_idx {
            0 => "45%",
            1 => "50%",
            _ => "55%",
        };
        sx = self.draw_stepper(
            frame,
            sx,
            row3_y,
            "图标比",
            ratio_val,
            44.0,
            HitTarget::StepIconRatio(-1),
            HitTarget::StepIconRatio(1),
            sans,
            hit_map,
        );
        sx += 12.0;

        let overlay_val = match self.params.overlay_opacity_pct {
            0 => "0%",
            5 => "5%",
            10 => "10%",
            15 => "15%",
            20 => "20%",
            25 => "25%",
            _ => "30%",
        };
        let _ = self.draw_stepper(
            frame,
            sx,
            row3_y,
            "磨砂",
            overlay_val,
            44.0,
            HitTarget::StepOverlayOpacity(-1),
            HitTarget::StepOverlayOpacity(1),
            sans,
            hit_map,
        );
    }

    fn draw_summary_pill_static(&self, frame: &mut Frame<'a>, rect: Rect, mono: FontFamily<'a>) {
        let color = self.skin.colors.accent;
        let parts: [&'static str; 5] = [
            match self.params.outer_radius_idx {
                0 => "R4",
                1 => "R6",
                2 => "R8",
                _ => "R12",
            },
            match self.params.button_radius {
                ButtonRadiusPreset::Small4 => "按钮4",
                ButtonRadiusPreset::Medium6 => "按钮6",
                ButtonRadiusPreset::Capsule => "按钮胶囊",
            },
            self.params.density.label_zh(),
            match self.params.icon_ratio_idx {
                0 => "图标45%",
                1 => "图标50%",
                _ => "图标55%",
            },
            match self.params.overlay_opacity_pct {
                0 => "磨砂0%",
                5 => "磨砂5%",
                10 => "磨砂10%",
                15 => "磨砂15%",
                20 => "磨砂20%",
                25 => "磨砂25%",
                _ => "磨砂30%",
            },
        ];
        let widths = [32.0, 68.0, 38.0, 62.0, 62.0];
        let mut x = rect.x + 10.0;
        for (i, part) in parts.iter().enumerate() {
            frame.text_spec(TextSpec {
                text: part,
                bounds: Rect::new(x, rect.y, widths[i], rect.h),
                size_dip: 11.0,
                line_height_dip: Some(rect.h),
                color,
                weight: 500,
                family: mono,
                align: TextAlign::Center,
            });
            x += widths[i] + 4.0;
        }
    }

    fn draw_group_label(
        &self,
        frame: &mut Frame<'a>,
        x: f32,
        y: f32,
        label: &'static str,
        sans: FontFamily<'a>,
    ) -> f32 {
        frame.text_spec(TextSpec {
            text: label,
            bounds: Rect::new(x, y, 32.0, 22.0),
            size_dip: 11.0,
            line_height_dip: Some(22.0),
            color: self.skin.colors.muted_foreground,
            weight: 500,
            family: sans,
            align: TextAlign::Left,
        });
        x + 32.0
    }

    fn draw_chip(
        &self,
        frame: &mut Frame<'a>,
        rect: Rect,
        label: &'static str,
        selected: bool,
        target: HitTarget,
        sans: FontFamily<'a>,
    ) {
        let skin = self.skin;
        let hovered = self.hovered_target == Some(target);
        let (bg, fg, border) = if selected {
            (
                skin.colors.primary,
                skin.colors.primary_foreground,
                skin.colors.primary,
            )
        } else if hovered {
            (
                if skin.high_contrast {
                    skin.colors.muted
                } else {
                    with_alpha(skin.colors.foreground, 26)
                },
                skin.colors.foreground,
                skin.colors.border_focused,
            )
        } else {
            (
                if skin.high_contrast {
                    skin.colors.card
                } else {
                    with_alpha(skin.colors.muted, 130)
                },
                skin.colors.foreground,
                skin.colors.border,
            )
        };
        frame.quad(rect, 4.0, Paint::Solid(bg));
        frame.quad(
            rect,
            4.0,
            Paint::Outline {
                color: border,
                width_dip: 1.0,
            },
        );
        frame.text_spec(TextSpec {
            text: label,
            bounds: rect,
            size_dip: 11.0,
            line_height_dip: Some(rect.h),
            color: fg,
            weight: if selected { 600 } else { 400 },
            family: sans,
            align: TextAlign::Center,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_stepper(
        &self,
        frame: &mut Frame<'a>,
        x: f32,
        y: f32,
        label: &'static str,
        value: &'static str,
        val_w: f32,
        minus_target: HitTarget,
        plus_target: HitTarget,
        sans: FontFamily<'a>,
        hit_map: &mut LabHitMap,
    ) -> f32 {
        let skin = self.skin;
        let lw = if label.chars().count() >= 3 {
            42.0
        } else {
            30.0
        };
        frame.text_spec(TextSpec {
            text: label,
            bounds: Rect::new(x, y, lw, 22.0),
            size_dip: 11.0,
            line_height_dip: Some(22.0),
            color: skin.colors.muted_foreground,
            weight: 500,
            family: sans,
            align: TextAlign::Left,
        });
        let mx = x + lw;
        let minus_r = Rect::new(mx, y, 22.0, 22.0);
        self.draw_chip(frame, minus_r, "-", false, minus_target, sans);
        hit_map.push(minus_r, minus_target);

        let val_r = Rect::new(mx + 24.0, y, val_w, 22.0);
        let val_bg = if skin.high_contrast {
            skin.colors.muted
        } else {
            with_alpha(skin.colors.muted, 150)
        };
        frame.quad(val_r, 4.0, Paint::Solid(val_bg));
        frame.text_spec(TextSpec {
            text: value,
            bounds: val_r,
            size_dip: 11.0,
            line_height_dip: Some(22.0),
            color: skin.colors.foreground,
            weight: 600,
            family: sans,
            align: TextAlign::Center,
        });

        let px = mx + 24.0 + val_w + 2.0;
        let plus_r = Rect::new(px, y, 22.0, 22.0);
        self.draw_chip(frame, plus_r, "+", false, plus_target, sans);
        hit_map.push(plus_r, plus_target);
        px + 22.0
    }

    fn draw_card_title(
        &self,
        frame: &mut Frame<'a>,
        card: Rect,
        title: &'static str,
        subtitle: Option<&'static str>,
        sans: FontFamily<'a>,
    ) {
        let skin = self.skin;
        frame.text_spec(TextSpec {
            text: title,
            bounds: Rect::new(card.x + 12.0, card.y + 8.0, card.w - 24.0, 18.0),
            size_dip: 12.5,
            line_height_dip: Some(18.0),
            color: skin.colors.foreground,
            weight: 600,
            family: sans,
            align: TextAlign::Left,
        });
        if let Some(sub) = subtitle {
            frame.text_spec(TextSpec {
                text: sub,
                bounds: Rect::new(card.x + 12.0, card.y + 8.0, card.w - 24.0, 18.0),
                size_dip: 10.5,
                line_height_dip: Some(18.0),
                color: skin.colors.muted_foreground,
                weight: 400,
                family: sans,
                align: TextAlign::Right,
            });
        }
    }

    fn draw_spacing_and_concentric(
        &self,
        frame: &mut Frame<'a>,
        card: Rect,
        outer_r: f32,
        sans: FontFamily<'a>,
        mono: FontFamily<'a>,
    ) {
        let skin = self.skin;
        self.draw_surface(frame, card, outer_r, false);
        self.draw_card_title(frame, card, "间距尺 & 同心圆角", Some("4px 网格"), sans);

        // 4px 间距尺
        let sp = &skin.spacing;
        let rows: [(&'static str, f32, &'static str); 5] = [
            ("xs", sp.xs_dip, "4"),
            ("sm", sp.sm_dip, "8"),
            ("md", sp.md_dip, "12"),
            ("lg", sp.lg_dip, "16"),
            ("xl", sp.xl_dip, "24"),
        ];
        let mut y = card.y + 36.0;
        let bar_x = card.x + 42.0;
        for (name, val, _base) in rows {
            frame.text_spec(TextSpec {
                text: name,
                bounds: Rect::new(card.x + 12.0, y, 26.0, 14.0),
                size_dip: 11.0,
                line_height_dip: Some(14.0),
                color: skin.colors.muted_foreground,
                weight: 500,
                family: mono,
                align: TextAlign::Left,
            });
            let bar_w = (val * 4.2).clamp(4.0, 152.0);
            frame.quad(
                Rect::new(bar_x, y + 2.0, bar_w, 10.0),
                2.0,
                Paint::Solid(skin.colors.accent),
            );
            let val_lbl = match val.round() as i32 {
                2 => "2dp",
                3 => "3dp",
                4 => "4dp",
                5 => "5dp",
                6 => "6dp",
                8 => "8dp",
                9 => "9dp",
                10 => "10dp",
                12 => "12dp",
                15 => "15dp",
                16 => "16dp",
                18 => "18dp",
                20 => "20dp",
                24 => "24dp",
                30 => "30dp",
                _ => "dip",
            };
            frame.text_spec(TextSpec {
                text: val_lbl,
                bounds: Rect::new(bar_x + bar_w + 6.0, y, 42.0, 14.0),
                size_dip: 10.5,
                line_height_dip: Some(14.0),
                color: skin.colors.foreground,
                weight: 500,
                family: mono,
                align: TextAlign::Left,
            });
            y += 20.0;
        }

        // 同心圆角嵌套样本（R_inner = max(2, R_outer - pad)）
        let pad = skin.spacing.sm_dip.clamp(4.0, 12.0);
        let inner_r = (outer_r - pad * 0.5).max(2.0);
        let outer_box = Rect::new(card.x + 12.0, card.y + 150.0, card.w - 24.0, 102.0);
        let inner_box = Rect::new(
            outer_box.x + pad,
            outer_box.y + pad,
            (outer_box.w - pad * 2.0).max(20.0),
            (outer_box.h - pad * 2.0).max(20.0),
        );
        let outer_fill = if skin.high_contrast {
            skin.colors.muted
        } else {
            with_alpha(skin.colors.accent, 34)
        };
        let inner_fill = if skin.high_contrast {
            skin.colors.card
        } else {
            with_alpha(skin.colors.primary, 52)
        };
        frame.quad(outer_box, outer_r, Paint::Solid(outer_fill));
        frame.quad(
            outer_box,
            outer_r,
            Paint::Outline {
                color: skin.colors.accent,
                width_dip: 1.5,
            },
        );
        frame.quad(inner_box, inner_r, Paint::Solid(inner_fill));
        frame.quad(
            inner_box,
            inner_r,
            Paint::Outline {
                color: skin.colors.primary,
                width_dip: 1.25,
            },
        );
        let pair_y = inner_box.y + (inner_box.h - 38.0) * 0.5;
        frame.text_spec(TextSpec {
            text: "同心嵌套样本",
            bounds: Rect::new(inner_box.x, pair_y, inner_box.w, 20.0),
            size_dip: 12.0,
            line_height_dip: Some(20.0),
            color: skin.colors.foreground,
            weight: 600,
            family: sans,
            align: TextAlign::Center,
        });
        let formula = match self.params.outer_radius_idx {
            0 => "外R4 / 内R2",
            1 => "外R6 / 内R3",
            2 => "外R8 / 内R4",
            _ => "外R12 / 内R8",
        };
        frame.text_spec(TextSpec {
            text: formula,
            bounds: Rect::new(inner_box.x, pair_y + 22.0, inner_box.w, 16.0),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: skin.colors.muted_foreground,
            weight: 500,
            family: mono,
            align: TextAlign::Center,
        });
        frame.text_spec(TextSpec {
            text: "R_in = max(2, R_out - pad/2)",
            bounds: Rect::new(card.x + 12.0, card.y + 260.0, card.w - 24.0, 16.0),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: skin.colors.muted_foreground,
            weight: 400,
            family: mono,
            align: TextAlign::Center,
        });
    }

    fn draw_typography_and_swatches(
        &self,
        frame: &mut Frame<'a>,
        card: Rect,
        outer_r: f32,
        sans: FontFamily<'a>,
        mono: FontFamily<'a>,
    ) {
        let skin = self.skin;
        self.draw_surface(frame, card, outer_r, false);
        self.draw_card_title(
            frame,
            card,
            "3 级文字层级 & 语义色",
            Some("WCAG ≥ 4.5"),
            sans,
        );

        let bg = skin.colors.card;
        let c1 = contrast_ratio(skin.colors.foreground, bg);
        let c2 = contrast_ratio(skin.colors.muted_foreground, bg);
        let c3 = contrast_ratio(skin.colors.accent, bg);

        let levels: [(&'static str, &'static str, f32, u16, Color, &'static str); 3] = [
            (
                "L1 主标题 Title",
                "夜航星辰 · Midnight",
                skin.typography.card_title_dip,
                600,
                skin.colors.foreground,
                contrast_badge(c1),
            ),
            (
                "L2 次级正文 Body",
                "林澈 · 午夜漫游 EP 专辑",
                skin.typography.card_body_dip,
                400,
                skin.colors.muted_foreground,
                contrast_badge(c2),
            ),
            (
                "L3 状态说明 Caption",
                "Acrylic · 144 DPI 实机渲染",
                skin.typography.caption_dip,
                500,
                skin.colors.accent,
                contrast_badge(c3),
            ),
        ];

        let mut y = card.y + 38.0;
        for (meta, sample, size, weight, color, cr_label) in levels {
            frame.text_spec(TextSpec {
                text: meta,
                bounds: Rect::new(card.x + 12.0, y, 148.0, 14.0),
                size_dip: 10.0,
                line_height_dip: Some(14.0),
                color: skin.colors.muted_foreground,
                weight: 500,
                family: sans,
                align: TextAlign::Left,
            });
            frame.text_spec(TextSpec {
                text: cr_label,
                bounds: Rect::new(card.x + card.w - 86.0, y, 74.0, 14.0),
                size_dip: 10.0,
                line_height_dip: Some(14.0),
                color: skin.colors.success,
                weight: 600,
                family: mono,
                align: TextAlign::Right,
            });
            frame.text_spec(TextSpec {
                text: sample,
                bounds: Rect::new(card.x + 12.0, y + 16.0, card.w - 24.0, 24.0),
                size_dip: size,
                line_height_dip: Some(24.0),
                color,
                weight,
                family: sans,
                align: TextAlign::Left,
            });
            y += 50.0;
        }

        // 语义色板
        let swatches: [(&'static str, Color); 8] = [
            ("主色", skin.colors.primary),
            ("强调", skin.colors.accent),
            ("底面", skin.colors.surface),
            ("次底", skin.colors.muted),
            ("描边", skin.colors.border),
            ("成功", skin.colors.success),
            ("警示", skin.colors.warning),
            ("危险", skin.colors.danger),
        ];
        frame.text_spec(TextSpec {
            text: "语义 Token 色板",
            bounds: Rect::new(card.x + 12.0, card.y + 194.0, card.w - 24.0, 14.0),
            size_dip: 10.5,
            line_height_dip: Some(14.0),
            color: skin.colors.muted_foreground,
            weight: 500,
            family: sans,
            align: TextAlign::Left,
        });
        let sw_gap = 6.0;
        let sw_w = ((card.w - 24.0 - sw_gap * 3.0) / 4.0).floor();
        for (i, (label, color)) in swatches.iter().enumerate() {
            let col = i % 4;
            let row = i / 4;
            let sx = card.x + 12.0 + col as f32 * (sw_w + sw_gap);
            let sy = card.y + 214.0 + row as f32 * 34.0;
            frame.quad(Rect::new(sx, sy, sw_w, 16.0), 3.0, Paint::Solid(*color));
            frame.quad(
                Rect::new(sx, sy, sw_w, 16.0),
                3.0,
                Paint::Outline {
                    color: skin.colors.border,
                    width_dip: 1.0,
                },
            );
            frame.text_spec(TextSpec {
                text: label,
                bounds: Rect::new(sx, sy + 18.0, sw_w, 12.0),
                size_dip: 9.5,
                line_height_dip: Some(12.0),
                color: skin.colors.muted_foreground,
                weight: 400,
                family: sans,
                align: TextAlign::Center,
            });
        }
    }

    fn draw_icon_catalog(
        &self,
        frame: &mut Frame<'a>,
        card: Rect,
        outer_r: f32,
        ratio: f32,
        sans: FontFamily<'a>,
        mono: FontFamily<'a>,
    ) {
        let skin = self.skin;
        self.draw_surface(frame, card, outer_r, false);
        self.draw_card_title(
            frame,
            card,
            "全套语义图标 (18 枚)",
            Some(skin.icon_pack.label_zh()),
            sans,
        );

        let cols = 6;
        let cell_w = ((card.w - 24.0) / cols as f32).floor();
        let cell_h = 74.0;
        let icon_dip = (32.0 * ratio).round().clamp(12.0, 24.0);
        let fg = IconButton::icon_color(skin, false, false, false);
        let box_bg = if skin.high_contrast {
            skin.colors.muted
        } else {
            with_alpha(skin.colors.muted, 130)
        };

        for (i, id) in IconId::ALL.iter().enumerate() {
            let col = i % cols;
            let row = i / cols;
            let cx = card.x + 12.0 + col as f32 * cell_w;
            let cy = card.y + 38.0 + row as f32 * cell_h;
            let box_r = Rect::new((cx + (cell_w - 34.0) * 0.5).round(), cy + 6.0, 34.0, 34.0);
            frame.quad(box_r, 6.0, Paint::Solid(box_bg));
            frame.quad(
                box_r,
                6.0,
                Paint::Outline {
                    color: with_alpha(skin.colors.border, skin.colors.border[3].max(26)),
                    width_dip: 1.0,
                },
            );
            if let Some(img) = self.assets.icon(*id, icon_dip, self.dpi, fg) {
                let ix = (box_r.x + (box_r.w - icon_dip) * 0.5).round();
                let iy = (box_r.y + (box_r.h - icon_dip) * 0.5).round();
                frame.quad(
                    Rect::new(ix, iy, icon_dip, icon_dip),
                    0.0,
                    Paint::Image(img),
                );
            }
            frame.text_spec(TextSpec {
                text: id.label_zh(),
                bounds: Rect::new(cx, cy + 44.0, cell_w, 16.0),
                size_dip: 10.5,
                line_height_dip: Some(16.0),
                color: skin.colors.muted_foreground,
                weight: 400,
                family: sans,
                align: TextAlign::Center,
            });
        }

        frame.text_spec(TextSpec {
            text: "viewBox 24×24 · 动态 Token 着色 · 3 套内置包",
            bounds: Rect::new(card.x + 12.0, card.y + 260.0, card.w - 24.0, 16.0),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: skin.colors.muted_foreground,
            weight: 400,
            family: mono,
            align: TextAlign::Center,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_button_states(
        &self,
        frame: &mut Frame<'a>,
        card: Rect,
        outer_r: f32,
        btn_r: f32,
        ratio: f32,
        sans: FontFamily<'a>,
        mono: FontFamily<'a>,
        hit_map: &mut LabHitMap,
    ) {
        let skin = self.skin;
        self.draw_surface(frame, card, outer_r, false);
        self.draw_card_title(frame, card, "按钮 6 态", Some("可鼠标试弹簧手感"), sans);

        let icon_dip = (34.0 * ratio).round().clamp(12.0, 24.0);
        let mut pinned_hover = ButtonMotion::new(MotionPolicy::Reduced);
        pinned_hover.step(true, false, 0.0);
        let mut pinned_press = ButtonMotion::new(MotionPolicy::Reduced);
        pinned_press.step(true, true, 0.0);

        struct StateCell {
            label: &'static str,
            icon_id: IconId,
            primary: bool,
            active: bool,
            disabled: bool,
            motion: ButtonMotion,
            slot: Option<usize>,
        }
        let cells = [
            StateCell {
                label: "常态",
                icon_id: IconId::Play,
                primary: false,
                active: false,
                disabled: false,
                motion: self.buttons.get(BTN_STATE_NORMAL),
                slot: Some(BTN_STATE_NORMAL),
            },
            StateCell {
                label: "悬停",
                icon_id: IconId::Play,
                primary: false,
                active: false,
                disabled: false,
                motion: pinned_hover,
                slot: None,
            },
            StateCell {
                label: "按下",
                icon_id: IconId::Play,
                primary: false,
                active: false,
                disabled: false,
                motion: pinned_press,
                slot: None,
            },
            StateCell {
                label: "主高亮",
                icon_id: IconId::Play,
                primary: true,
                active: false,
                disabled: false,
                motion: self.buttons.get(BTN_STATE_PRIMARY),
                slot: Some(BTN_STATE_PRIMARY),
            },
            StateCell {
                label: "激活",
                icon_id: IconId::Lyrics,
                primary: false,
                active: true,
                disabled: false,
                motion: self.buttons.get(BTN_STATE_ACTIVE),
                slot: Some(BTN_STATE_ACTIVE),
            },
            StateCell {
                label: "禁用",
                icon_id: IconId::Play,
                primary: false,
                active: false,
                disabled: true,
                motion: ButtonMotion::new(MotionPolicy::Reduced),
                slot: None,
            },
        ];

        let cell_w = ((card.w - 24.0) / 3.0).floor();
        for (i, cell) in cells.iter().enumerate() {
            let col = i % 3;
            let row = i / 3;
            let cx = card.x + 12.0 + col as f32 * cell_w;
            let cy = card.y + 42.0 + row as f32 * 64.0;
            let br = Rect::new((cx + (cell_w - 50.0) * 0.5).round(), cy, 50.0, 34.0);
            let color = IconButton::icon_color(skin, cell.primary, cell.active, cell.disabled);
            let img = self.assets.icon(cell.icon_id, icon_dip, self.dpi, color);
            IconButton::new(br)
                .icon(img, icon_dip)
                .corner_radius(btn_r)
                .primary(cell.primary)
                .active(cell.active)
                .disabled(cell.disabled)
                .motion(cell.motion)
                .draw(frame, skin);
            if let Some(idx) = cell.slot {
                hit_map.push(br, HitTarget::DemoButton(idx));
            }
            frame.text_spec(TextSpec {
                text: cell.label,
                bounds: Rect::new(cx, cy + 38.0, cell_w, 16.0),
                size_dip: 10.5,
                line_height_dip: Some(16.0),
                color: skin.colors.muted_foreground,
                weight: 400,
                family: sans,
                align: TextAlign::Center,
            });
        }

        // 底部弹簧互动试玩区
        let strip_y = card.y + 184.0;
        let div_color = with_alpha(skin.colors.border, skin.colors.border[3].max(42));
        frame.quad(
            Rect::new(card.x + 12.0, strip_y - 8.0, card.w - 24.0, 1.0),
            0.0,
            Paint::Solid(div_color),
        );
        frame.text_spec(TextSpec {
            text: "实时弹簧试按条",
            bounds: Rect::new(card.x + 12.0, strip_y, 120.0, 16.0),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: skin.colors.muted_foreground,
            weight: 500,
            family: sans,
            align: TextAlign::Left,
        });

        let bar_btns: [(usize, IconId, bool, bool, f32); 4] = [
            (BTN_SPRING_PREV, IconId::Previous, false, false, 44.0),
            (
                BTN_SPRING_PLAY,
                if self.is_playing {
                    IconId::Pause
                } else {
                    IconId::Play
                },
                true,
                false,
                56.0,
            ),
            (BTN_SPRING_NEXT, IconId::Next, false, false, 44.0),
            (BTN_SPRING_LYRICS, IconId::Lyrics, false, true, 44.0),
        ];
        let mut bx = card.x + 12.0 + ((card.w - 24.0) - (44.0 + 56.0 + 44.0 + 44.0 + 30.0)) * 0.5;
        let by = strip_y + 22.0;
        for (idx, icon_id, primary, active, w) in bar_btns {
            let br = Rect::new(bx.round(), by, w, 34.0);
            let color = IconButton::icon_color(skin, primary, active, false);
            let img = self.assets.icon(icon_id, icon_dip, self.dpi, color);
            IconButton::new(br)
                .icon(img, icon_dip)
                .corner_radius(btn_r)
                .primary(primary)
                .active(active)
                .motion(self.buttons.get(idx))
                .draw(frame, skin);
            hit_map.push(br, HitTarget::DemoButton(idx));
            bx += w + 10.0;
        }

        // 弹簧阻尼指示槽（随 hover/press 实时伸展）
        let (max_h, max_p) = self.buttons.max_activity();
        let meter_x = card.x + 12.0;
        let meter_w = card.w - 24.0;
        let track_r = Rect::new(meter_x, card.y + 258.0, meter_w, 6.0);
        frame.quad(track_r, 3.0, Paint::Solid(skin.colors.progress_track));
        if max_h > 0.01 {
            frame.quad(
                Rect::new(meter_x, card.y + 258.0, (meter_w * max_h).max(6.0), 6.0),
                3.0,
                Paint::Solid(with_alpha(skin.colors.accent, 180)),
            );
        }
        if max_p > 0.01 {
            frame.quad(
                Rect::new(meter_x, card.y + 258.0, (meter_w * max_p).max(6.0), 6.0),
                3.0,
                Paint::Solid(skin.colors.primary),
            );
        }
        frame.text_spec(TextSpec {
            text: "hover / press 弹簧阻尼反馈",
            bounds: Rect::new(meter_x, card.y + 266.0, meter_w, 14.0),
            size_dip: 9.5,
            line_height_dip: Some(14.0),
            color: skin.colors.muted_foreground,
            weight: 400,
            family: mono,
            align: TextAlign::Center,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_taskbar_tier(
        &self,
        frame: &mut Frame<'a>,
        fonts: &mut FontSystem,
        panel: Rect,
        outer_r: f32,
        btn_r: f32,
        ratio: f32,
        track: &super::MockTrack,
        sans: FontFamily<'a>,
        hit_map: &mut LabHitMap,
    ) {
        let skin = self.skin;
        self.draw_surface(frame, panel, outer_r, false);
        self.draw_card_title(
            frame,
            panel,
            "紧致态 · 任务栏媒体条",
            Some("CoverBox + MarqueeTrackText + SpectrumView"),
            sans,
        );

        // 模拟 Win11 任务栏底轨
        let rail = Rect::new(panel.x + 12.0, panel.y + 44.0, panel.w - 24.0, 62.0);
        let rail_bg = if skin.high_contrast {
            skin.colors.background
        } else if skin.is_dark {
            [12, 16, 24, 152]
        } else {
            [236, 241, 248, 178]
        };
        frame.quad(rail, outer_r.min(8.0), Paint::Solid(rail_bg));
        frame.quad(
            rail,
            outer_r.min(8.0),
            Paint::Outline {
                color: with_alpha(skin.colors.border, skin.colors.border[3].max(36)),
                width_dip: 1.0,
            },
        );

        let tb_icon_dip = (28.0 * ratio).round().clamp(12.0, 20.0);
        let fg = IconButton::icon_color(skin, false, false, false);
        let fg_primary = IconButton::icon_color(skin, true, false, false);

        // 1) 主任务栏媒体条
        let bar1 = Rect::new(rail.x + 10.0, rail.y + 9.0, 434.0, 44.0);
        let sf1 = SurfaceFrame::new(bar1)
            .material(&skin.surface_taskbar)
            .native_backdrop(true)
            .overlay_opacity(self.params.overlay_opacity().max(0.18))
            .corner_radius(outer_r)
            .padding(6.0)
            .draw(frame, skin);
        let cover1_r = Rect::new(sf1.content.x, sf1.content.y, 32.0, 32.0);
        CoverBox::new(cover1_r)
            .image(self.assets.cover.as_ref())
            .placeholder_icon(self.assets.cover_placeholder(
                32.0,
                self.dpi,
                skin.colors.muted_foreground,
            ))
            .radius((outer_r - 3.0).max(2.0))
            .draw(frame, skin);

        let text1_r = Rect::new(cover1_r.x + 40.0, bar1.y + 4.0, 176.0, 36.0);
        let title_w = measure_text_width_dip(
            fonts,
            track.compact_title,
            skin.typography.taskbar_primary_dip,
            600,
            sans,
        );
        MarqueeTrackText::new(text1_r, track.compact_title, track.compact_artist)
            .layout_mode(TrackLayoutMode::TwoLineAdaptive)
            .compact(true)
            .title_width(title_w)
            .draw(frame, skin, self.marquee);

        let spec_r = Rect::new(text1_r.x + text1_r.w + 10.0, bar1.y + 11.0, 88.0, 22.0);
        SpectrumView::new(
            spec_r,
            SpectrumKind::Bars,
            &self.spectrum[..14],
            self.is_playing,
        )
        .peaks(Some(&self.peaks[..14]))
        .draw(frame, skin);

        let tb_btns: [(usize, IconId, bool); 3] = [
            (BTN_TASKBAR_PREV, IconId::Previous, false),
            (
                BTN_TASKBAR_PLAY,
                if self.is_playing {
                    IconId::Pause
                } else {
                    IconId::Play
                },
                true,
            ),
            (BTN_TASKBAR_NEXT, IconId::Next, false),
        ];
        let mut bx = spec_r.x + spec_r.w + 10.0;
        for (idx, icon_id, primary) in tb_btns {
            let br = Rect::new(bx.round(), bar1.y + 8.0, 28.0, 28.0);
            let color = if primary { fg_primary } else { fg };
            IconButton::new(br)
                .icon(
                    self.assets.icon(icon_id, tb_icon_dip, self.dpi, color),
                    tb_icon_dip,
                )
                .corner_radius(btn_r)
                .primary(primary)
                .motion(self.buttons.get(idx))
                .draw(frame, skin);
            hit_map.push(br, HitTarget::DemoButton(idx));
            bx += 32.0;
        }

        // 2) 紧凑音频快启条（展示新收编的 OutputDevice / AppVolume / QuickLaunch）
        let bar2 = Rect::new(bar1.x + bar1.w + 14.0, rail.y + 9.0, 228.0, 44.0);
        let sf2 = SurfaceFrame::new(bar2)
            .material(&skin.surface_taskbar)
            .native_backdrop(true)
            .overlay_opacity(self.params.overlay_opacity().max(0.18))
            .corner_radius(outer_r)
            .padding(6.0)
            .draw(frame, skin);
        let cover2_r = Rect::new(sf2.content.x, sf2.content.y, 32.0, 32.0);
        CoverBox::new(cover2_r)
            .image(self.assets.cover.as_ref())
            .placeholder_icon(self.assets.cover_placeholder(
                32.0,
                self.dpi,
                skin.colors.muted_foreground,
            ))
            .radius((outer_r - 3.0).max(2.0))
            .draw(frame, skin);
        let text2_r = Rect::new(cover2_r.x + 38.0, bar2.y + 4.0, 74.0, 36.0);
        MarqueeTrackText::new(text2_r, "音频设备", "快速切换")
            .layout_mode(TrackLayoutMode::TwoLineAdaptive)
            .compact(true)
            .draw(frame, skin, self.marquee);
        let quick_btns: [(usize, IconId); 3] = [
            (BTN_QUICK_OUT, IconId::OutputDevice),
            (BTN_QUICK_VOL, IconId::AppVolume),
            (BTN_QUICK_LAUNCH, IconId::QuickLaunch),
        ];
        let mut qx = text2_r.x + text2_r.w + 6.0;
        for (idx, icon_id) in quick_btns {
            let br = Rect::new(qx.round(), bar2.y + 8.0, 28.0, 28.0);
            IconButton::new(br)
                .icon(
                    self.assets.icon(icon_id, tb_icon_dip, self.dpi, fg),
                    tb_icon_dip,
                )
                .corner_radius(btn_r)
                .motion(self.buttons.get(idx))
                .draw(frame, skin);
            hit_map.push(br, HitTarget::DemoButton(idx));
            qx += 32.0;
        }

        frame.text_spec(TextSpec {
            text: "单行/双行自适应 · 同心封面圆角 · 播放态主高亮 · 频谱共用前景 Token",
            bounds: Rect::new(panel.x + 12.0, panel.y + 120.0, panel.w - 24.0, 18.0),
            size_dip: 11.0,
            line_height_dip: Some(18.0),
            color: skin.colors.muted_foreground,
            weight: 400,
            family: sans,
            align: TextAlign::Center,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_hover_bar_tier(
        &self,
        frame: &mut Frame<'a>,
        panel: Rect,
        outer_r: f32,
        btn_r: f32,
        ratio: f32,
        sans: FontFamily<'a>,
        hit_map: &mut LabHitMap,
    ) {
        let skin = self.skin;
        self.draw_surface(frame, panel, outer_r, false);
        self.draw_card_title(
            frame,
            panel,
            "浮层态 · 栏外悬停控制条",
            Some("8 语义动作 + 即时 ToolTip"),
            sans,
        );

        let hb_btn = 32.0;
        let hb_gap = 6.0;
        let hb_pad = skin.spacing.xs_dip.clamp(4.0, 8.0);
        let div_gap = 13.0;
        let total_w = hb_pad * 2.0 + hb_btn * 8.0 + hb_gap * 6.0 + div_gap;
        let hb_h = hb_btn + hb_pad * 2.0;
        let hb_rect = Rect::new(
            (panel.x + (panel.w - total_w) * 0.5).round(),
            panel.y + 44.0,
            total_w.round(),
            hb_h.round(),
        );

        SurfaceFrame::new(hb_rect)
            .material(&skin.surface_card)
            .native_backdrop(true)
            .overlay_opacity(self.params.overlay_opacity().max(0.22))
            .corner_radius(outer_r)
            .padding(hb_pad)
            .draw(frame, skin);

        let hb_icon_dip = (30.0 * ratio).round().clamp(12.0, 22.0);
        let fg = IconButton::icon_color(skin, false, false, false);
        let fg_primary = IconButton::icon_color(skin, true, false, false);
        let mut bx = hb_rect.x + hb_pad;
        let by = hb_rect.y + hb_pad;
        let mut hovered_tip: Option<&'static str> = None;

        for (i, (raw_id, tip, primary)) in HOVER_ACTIONS.iter().enumerate() {
            let slot = BTN_HOVER_START + i;
            if self.hovered_target == Some(HitTarget::DemoButton(slot)) {
                hovered_tip = Some(*tip);
            }
            let icon_id = if *raw_id == IconId::Play && self.is_playing {
                IconId::Pause
            } else {
                *raw_id
            };
            let br = Rect::new(bx.round(), by.round(), hb_btn, hb_btn);
            let color = if *primary { fg_primary } else { fg };
            IconButton::new(br)
                .icon(
                    self.assets.icon(icon_id, hb_icon_dip, self.dpi, color),
                    hb_icon_dip,
                )
                .corner_radius(btn_r)
                .primary(*primary)
                .motion(self.buttons.get(slot))
                .draw(frame, skin);
            hit_map.push(br, HitTarget::DemoButton(slot));
            bx += hb_btn;
            if i == 2 {
                let dx = (bx + 6.0).round();
                frame.quad(
                    Rect::new(dx, by + 6.0, 1.0, hb_btn - 12.0),
                    0.0,
                    Paint::Solid(with_alpha(
                        skin.colors.border,
                        skin.colors.border[3].max(48),
                    )),
                );
                bx += div_gap;
            } else if i < 7 {
                bx += hb_gap;
            }
        }

        // 配套 ToolTip 提示胶囊
        let tip_rect = Rect::new(
            (panel.x + (panel.w - 260.0) * 0.5).round(),
            hb_rect.y + hb_rect.h + 12.0,
            260.0,
            26.0,
        );
        SurfaceFrame::new(tip_rect)
            .material(&skin.surface_card)
            .native_backdrop(true)
            .overlay_opacity(0.26)
            .corner_radius(skin.radius.sm_dip)
            .padding(0.0)
            .draw(frame, skin);
        frame.text_spec(TextSpec {
            text: hovered_tip.unwrap_or("音频输出设备 · 悬停按钮预览提示"),
            bounds: tip_rect,
            size_dip: 11.0,
            line_height_dip: Some(tip_rect.h),
            color: skin.colors.foreground,
            weight: 500,
            family: sans,
            align: TextAlign::Center,
        });

        // 底部平滑面积频谱样本
        let spec_label_y = panel.y + 144.0;
        frame.text_spec(TextSpec {
            text: "SpectrumView · Area 频谱样本（共用 foreground Token）",
            bounds: Rect::new(panel.x + 20.0, spec_label_y, panel.w - 40.0, 16.0),
            size_dip: 10.5,
            line_height_dip: Some(16.0),
            color: skin.colors.muted_foreground,
            weight: 400,
            family: sans,
            align: TextAlign::Left,
        });
        let area_rect = Rect::new(panel.x + 20.0, spec_label_y + 20.0, panel.w - 40.0, 44.0);
        SpectrumView::new(
            area_rect,
            SpectrumKind::Area,
            self.spectrum,
            self.is_playing,
        )
        .draw(frame, skin);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_desktop_card_tier(
        &self,
        frame: &mut Frame<'a>,
        fonts: &mut FontSystem,
        lyrics: &'a mut LyricView,
        playback_ms: f64,
        dt_s: f32,
        panel: Rect,
        outer_r: f32,
        btn_r: f32,
        ratio: f32,
        track: &super::MockTrack,
        sans: FontFamily<'a>,
        hit_map: &mut LabHitMap,
    ) {
        let skin = self.skin;
        self.draw_surface(frame, panel, outer_r, false);
        self.draw_card_title(
            frame,
            panel,
            "舒适态 · 桌面媒体卡",
            Some("desktop_card.rs 基准"),
            sans,
        );

        let card = Rect::new(panel.x + 18.0, panel.y + 36.0, panel.w - 36.0, 336.0);
        let pad = skin.spacing.lg_dip.clamp(10.0, 20.0);
        let sf = SurfaceFrame::new(card)
            .material(&skin.surface_card)
            .native_backdrop(true)
            .overlay_opacity(self.params.overlay_opacity().max(0.22))
            .corner_radius(outer_r)
            .padding(pad)
            .draw(frame, skin);

        let control_bar_h = 44.0;
        let header_h: f32 = 64.0;
        let cover_side: f32 = 58.0;
        let cover_y = sf.content.y + ((header_h - cover_side) * 0.5).max(0.0);
        let cover_r = Rect::new(sf.content.x, cover_y, cover_side, cover_side);
        CoverBox::new(cover_r)
            .image(self.assets.cover.as_ref())
            .placeholder_icon(self.assets.cover_placeholder(
                cover_side,
                self.dpi,
                skin.colors.muted_foreground,
            ))
            .radius((outer_r - 2.0).max(4.0))
            .draw(frame, skin);

        let gap = skin.spacing.md_dip.clamp(8.0, 16.0);
        let text_x = cover_r.x + cover_r.w + gap;
        let text_w = (sf.content.x + sf.content.w - text_x).max(0.0);
        TrackText::new(
            Rect::new(text_x, sf.content.y, text_w, header_h),
            track.title,
            track.artist,
        )
        .caption(Some(track.status_caption))
        .title_size(16.0)
        .artist_size(12.5)
        .draw(frame, skin);

        let div_y = (sf.content.y + header_h + 6.0).round();
        frame.quad(
            Rect::new(sf.content.x, div_y, sf.content.w, 1.0),
            0.0,
            Paint::Solid(with_alpha(
                skin.colors.border,
                skin.colors.border[3].max(48),
            )),
        );

        let lyrics_top = div_y + 6.0;
        let lyrics_bottom = sf.content.y + sf.content.h - control_bar_h - 4.0;
        let lyrics_rect = Rect::new(
            sf.content.x,
            lyrics_top,
            sf.content.w,
            (lyrics_bottom - lyrics_top).max(48.0),
        );
        lyrics.update(
            fonts,
            skin,
            lyrics_rect,
            playback_ms,
            self.is_playing,
            dt_s,
            sans,
        );
        lyrics.paint(frame);

        // 底部 5 键控制条（对齐 desktop_card.rs）
        let widths = [36.0f32, 38.0, 48.0, 38.0, 36.0];
        let btn_h = 34.0f32;
        let btn_gap = 10.0f32;
        let total_w: f32 = widths.iter().sum::<f32>() + btn_gap * 4.0;
        let mut bx = (sf.content.x + (sf.content.w - total_w) * 0.5).round();
        let by = (sf.content.y + sf.content.h - control_bar_h * 0.5 - btn_h * 0.5).round();
        let card_icon_dip = (btn_h * ratio).round().clamp(12.0, 24.0);
        let defs: [(IconId, bool, bool); 5] = [
            (IconId::Lyrics, false, true),
            (IconId::Previous, false, false),
            (
                if self.is_playing {
                    IconId::Pause
                } else {
                    IconId::Play
                },
                true,
                false,
            ),
            (IconId::Next, false, false),
            (IconId::Queue, false, false),
        ];
        for (i, ((icon_id, primary, active), w)) in defs.into_iter().zip(widths).enumerate() {
            let slot = BTN_CARD_START + i;
            let br = Rect::new(bx.round(), by, w, btn_h);
            let color = IconButton::icon_color(skin, primary, active, false);
            IconButton::new(br)
                .icon(
                    self.assets.icon(icon_id, card_icon_dip, self.dpi, color),
                    card_icon_dip,
                )
                .corner_radius(btn_r)
                .primary(primary)
                .active(active)
                .motion(self.buttons.get(slot))
                .draw(frame, skin);
            hit_map.push(br, HitTarget::DemoButton(slot));
            bx += w + btn_gap;
        }
    }
}

fn with_alpha(color: Color, alpha: u8) -> Color {
    [color[0], color[1], color[2], alpha]
}

fn chip_width(label: &str) -> f32 {
    let mut w: f32 = 14.0;
    for ch in label.chars() {
        w += if ch.is_ascii() { 6.6 } else { 11.4 };
    }
    w.max(36.0).round()
}

const fn contrast_badge(ratio: f64) -> &'static str {
    if ratio >= 14.0 {
        "≥14:1 AAA"
    } else if ratio >= 10.0 {
        "≥10:1 AAA"
    } else if ratio >= 7.0 {
        "≥7:1 AAA"
    } else if ratio >= 4.5 {
        "≥4.5:1 AA"
    } else {
        "<4.5:1 !"
    }
}
