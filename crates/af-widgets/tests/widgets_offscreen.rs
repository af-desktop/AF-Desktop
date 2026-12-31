use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use af_render::{
    FontFamily, Frame, Paint, Rect, Renderer, ShaderEffect, TextAlign, TextSpec, offscreen,
};
use af_skin::{BuiltinSkinId, NativeBackdropKind, Skin, SurfaceMaterial};
use af_widgets::{
    CoverBox, CoverFit, SIRI_WAVE_WGSL, SpectrumKind, SpectrumOrientation, SpectrumView,
    SurfaceFrame, TrackText, shape_spectrum_level,
};

fn headless_device() -> (wgpu::Device, wgpu::Queue) {
    let mut instance = wgpu::InstanceDescriptor::new_without_display_handle();
    instance.backends = wgpu::Backends::DX12;
    let instance = wgpu::Instance::new(instance);
    let adapter = af_render::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        ..Default::default()
    }))
    .expect("DX12 adapter");
    af_render::block_on(adapter.request_device(&Default::default())).expect("wgpu device")
}

#[test]
fn surface_frame_cover_and_track_text_layout_contracts() {
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let card = Rect::new(0.0, 0.0, 420.0, 168.0);

    let frame_layout = SurfaceFrame::new(card)
        .native_backdrop(true)
        .corner_radius(8.0)
        .padding(16.0)
        .layout(&skin);
    assert_eq!(frame_layout.outer, card);
    assert_eq!(frame_layout.content, Rect::new(16.0, 16.0, 388.0, 136.0));
    assert_eq!(frame_layout.corner_radius_dip, 8.0);

    // CoverFit::Contain 保持 2:1 宽图原始比例居中，不裁切。
    let cover_bounds = Rect::new(16.0, 24.0, 120.0, 120.0);
    let contain = CoverBox::new(cover_bounds)
        .fit(CoverFit::Contain)
        .source_size([400, 200])
        .layout(&skin);
    assert_eq!(contain.image_rect, Rect::new(16.0, 54.0, 120.0, 60.0));

    // TrackText 行高、垂直居中与整数像素对齐。
    let text_bounds = Rect::new(152.0, 16.0, 252.0, 136.0);
    let text_layout = TrackText::new(text_bounds, "潮汐电台", "午夜航线")
        .caption(Some("Acrylic · 深色磨砂"))
        .title_size(19.0)
        .artist_size(13.5)
        .layout(&skin);
    assert!(text_layout.title_rect.y >= text_bounds.y);
    assert!(text_layout.artist_rect.y > text_layout.title_rect.y);
    let cap = text_layout.caption_rect.expect("caption rect");
    assert!(cap.y > text_layout.artist_rect.y);
    assert_eq!(text_layout.title_rect.y.fract(), 0.0);
    assert_eq!(text_layout.artist_rect.y.fract(), 0.0);
    assert_eq!(cap.y.fract(), 0.0);
}

#[test]
fn desktop_card_widgets_render_offscreen_cleanly_across_materials() {
    let (device, queue) = headless_device();
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).unwrap();
    let mut fonts = af_render::new_font_system();
    let target = offscreen::try_target(&device, [420, 168]).unwrap();

    // 上传一张简单的 4x4 封面测试图。
    let cover_rgba: Vec<u8> = (0..16)
        .flat_map(|i| [40 + (i as u8) * 10, 120, 220, 255])
        .collect();
    let cover_img = renderer
        .image(&device, &queue, [4, 4], &cover_rgba)
        .unwrap();

    // 1) 原生 Acrylic 透明覆盖（默认 0% 额外遮罩，保持 Win11 DWM 原生通透度）+ 封面 + 文字。
    let mut dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
    dark.surface_card = SurfaceMaterial::NativeGlass {
        backdrop: NativeBackdropKind::Acrylic,
        blur_dip: 16.0,
        tint: [28, 34, 48, 168],
    };
    let mut frame = Frame::new(96, Duration::ZERO);
    let sf = SurfaceFrame::new(Rect::new(0.0, 0.0, 420.0, 168.0))
        .native_backdrop(true)
        .corner_radius(8.0)
        .padding(18.0)
        .draw(&mut frame, &dark);
    let cover_rect = Rect::new(sf.content.x, sf.content.y + 6.0, 120.0, 120.0);
    CoverBox::new(cover_rect)
        .image(Some(&cover_img))
        .draw(&mut frame, &dark);
    let text_rect = Rect::new(
        cover_rect.x + cover_rect.w + 16.0,
        sf.content.y,
        sf.content.w - cover_rect.w - 16.0,
        sf.content.h,
    );
    TrackText::new(
        text_rect,
        "一段超长的曲目标题用于验证单行省略号截断逻辑",
        "AFD 桌面乐队",
    )
    .caption(Some("Acrylic · 深色磨砂"))
    .title_size(19.0)
    .draw(&mut frame, &dark);

    let enc = renderer
        .encode(&device, &queue, &target, &frame, &mut fonts)
        .unwrap();
    let acrylic_px = offscreen::read(&device, &queue, &target, enc).unwrap();
    // 封面中心应为不透明封面像素，空白背景区默认 0% 额外遮罩让 DWM 原生材质完整透出。
    let cover_center = &acrylic_px[(78 + 84 * 420) * 4..(78 + 84 * 420) * 4 + 4];
    assert_eq!(cover_center[3], 255);
    let bg_sample = &acrylic_px[(390 + 140 * 420) * 4..(390 + 140 * 420) * 4 + 4];
    assert_eq!(
        bg_sample[3], 0,
        "default native Acrylic overlay should be 0% transparent for DWM backdrop: {bg_sample:?}"
    );

    // 显式指定 overlay_opacity 时应叠加对应半透明染色层。
    let mut tinted_frame = Frame::new(96, Duration::ZERO);
    SurfaceFrame::new(Rect::new(0.0, 0.0, 420.0, 168.0))
        .native_backdrop(true)
        .overlay_opacity(0.25)
        .corner_radius(8.0)
        .draw(&mut tinted_frame, &dark);
    let enc = renderer
        .encode(&device, &queue, &target, &tinted_frame, &mut fonts)
        .unwrap();
    let tinted_px = offscreen::read(&device, &queue, &target, enc).unwrap();
    let tinted_bg = &tinted_px[(390 + 140 * 420) * 4..(390 + 140 * 420) * 4 + 4];
    assert!(
        (58..=70).contains(&tinted_bg[3]),
        "25% tint overlay alpha should be ~64, got {tinted_bg:?}"
    );

    // 2) 无封面占位 + 浅色 Solid 回退。
    let mut light = Skin::builtin(BuiltinSkinId::LightMinimal);
    light.surface_card = SurfaceMaterial::Solid {
        color: [248, 250, 253, 255],
    };
    let mut solid_frame = Frame::new(96, Duration::ZERO);
    let sf2 = SurfaceFrame::new(Rect::new(0.0, 0.0, 420.0, 168.0))
        .native_backdrop(false)
        .draw(&mut solid_frame, &light);
    CoverBox::new(Rect::new(sf2.content.x, sf2.content.y + 6.0, 120.0, 120.0))
        .draw(&mut solid_frame, &light);
    TrackText::new(text_rect, "暂无媒体播放", "等待 SMTC 会话")
        .caption(Some("Solid · 浅色简约"))
        .draw(&mut solid_frame, &light);

    let enc = renderer
        .encode(&device, &queue, &target, &solid_frame, &mut fonts)
        .unwrap();
    let solid_px = offscreen::read(&device, &queue, &target, enc).unwrap();
    let solid_bg = &solid_px[(390 + 140 * 420) * 4..(390 + 140 * 420) * 4 + 4];
    assert_eq!(solid_bg[3], 255, "solid fallback must be opaque");
}

fn spectrum_style_label(kind: SpectrumKind) -> &'static str {
    match kind {
        SpectrumKind::Bars => "Bars（默认条形）",
        SpectrumKind::Area => "Area（真多边形面积）",
        SpectrumKind::Waveform => "Waveform（中心波形）",
        SpectrumKind::MirroredBars => "MirroredBars（镜像柱）",
        SpectrumKind::Dots => "Dots（跳动圆点）",
        SpectrumKind::SiriWave => "SiriWave（色散丝绸）",
        SpectrumKind::SegmentShadow => "SegmentShadow（EP-133 暗影段码）",
        SpectrumKind::MatrixLed => "MatrixLed（Nothing 点阵 LED）",
        SpectrumKind::VfdMeter => "VfdMeter（VFD 横向荧光）",
    }
}

fn count_visible_region_pixels(rgba: &[u8], img_w: u32, rect_px: [u32; 4], bg: [u8; 4]) -> usize {
    let [rx, ry, rw, rh] = rect_px;
    let mut visible = 0usize;
    for y in ry..(ry + rh) {
        let row_base = (y * img_w) as usize;
        for x in rx..(rx + rw) {
            let idx = (row_base + x as usize) * 4;
            let dr = rgba[idx].abs_diff(bg[0]);
            let dg = rgba[idx + 1].abs_diff(bg[1]);
            let db = rgba[idx + 2].abs_diff(bg[2]);
            let da = rgba[idx + 3].abs_diff(bg[3]);
            if dr > 8 || dg > 8 || db > 8 || da > 8 {
                visible += 1;
            }
        }
    }
    visible
}

fn measure_visible_bbox(
    rgba: &[u8],
    img_w: u32,
    rect_px: [u32; 4],
    bg: [u8; 4],
) -> Option<[u32; 4]> {
    let [rx, ry, rw, rh] = rect_px;
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for y in ry..(ry + rh) {
        let row_base = (y * img_w) as usize;
        for x in rx..(rx + rw) {
            let idx = (row_base + x as usize) * 4;
            let dr = rgba[idx].abs_diff(bg[0]);
            let dg = rgba[idx + 1].abs_diff(bg[1]);
            let db = rgba[idx + 2].abs_diff(bg[2]);
            let da = rgba[idx + 3].abs_diff(bg[3]);
            if dr > 8 || dg > 8 || db > 8 || da > 8 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x <= max_x && min_y <= max_y {
        Some([min_x, min_y, max_x - min_x + 1, max_y - min_y + 1])
    } else {
        None
    }
}

#[test]
fn spectrum_gallery_renders_all_styles_across_skins() {
    const DPI: u32 = 144;
    const SCALE: f32 = DPI as f32 / 96.0;
    const SHEET_W: f32 = 760.0;
    const HEADER_H: f32 = 58.0;
    const ROW_H: f32 = 54.0;
    const PAD_X: f32 = 20.0;
    const LABEL_W: f32 = 248.0;
    const SLOT_W: f32 = 136.0;
    const SLOT_H: f32 = 40.0;
    const SLOT_GAP: f32 = 18.0;
    const EFF_W: f32 = 112.0;
    const EFF_H: f32 = 37.0;
    const SHEET_H: f32 = HEADER_H + SpectrumKind::ALL.len() as f32 * ROW_H + 20.0;

    let export_dir = std::env::var_os("AF_SPECTRUM_EXPORT_DIR").map(PathBuf::from);
    if let Some(dir) = &export_dir {
        fs::create_dir_all(dir).expect("create AF_SPECTRUM_EXPORT_DIR");
    }

    let (device, queue) = headless_device();
    let siri_shader =
        af_render::block_on(ShaderEffect::compile(&device, SIRI_WAVE_WGSL)).expect("siri shader");
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).expect("renderer");
    let mut fonts = af_render::new_font_system();
    let w_px = (SHEET_W * SCALE).ceil() as u32;
    let h_px = (SHEET_H * SCALE).ceil() as u32;
    let target = offscreen::try_target(&device, [w_px, h_px]).expect("offscreen target");

    // 接近真实高响度流行乐相对 dB 分布（原始值集中在 0.42..=0.99），经 shape_spectrum_level 拉大高差。
    let raw_pop = [
        0.48_f32, 0.72, 0.99, 0.86, 0.62, 0.96, 0.78, 0.46, 0.68, 0.92, 0.70, 0.44, 0.80, 0.98,
        0.64, 0.45, 0.76, 0.58, 0.42, 0.66, 0.48, 0.36,
    ];
    let active_bands: [f32; 22] = raw_pop.map(|v| shape_spectrum_level(v, 100));
    let active_peaks: [f32; 22] = raw_pop.map(|v| shape_spectrum_level((v + 0.08).min(1.0), 100));
    let quiet_bands = [0.0_f32; 22];

    for (slug, skin_id) in [
        ("dark", BuiltinSkinId::DarkFrosted),
        ("light", BuiltinSkinId::LightMinimal),
        ("hc", BuiltinSkinId::HighContrast),
    ] {
        let skin = Skin::builtin(skin_id);
        let bg = skin.colors.background;
        let slot_bg = if skin.high_contrast {
            skin.colors.surface
        } else if skin.is_dark {
            skin.colors.muted
        } else {
            skin.colors.card
        };
        let family = FontFamily::Named(&skin.typography.sans_family);
        let mut frame = Frame::new(DPI, Duration::from_millis(620));
        frame.quad(Rect::new(0.0, 0.0, SHEET_W, SHEET_H), 0.0, Paint::Solid(bg));

        let header = format!(
            "AFD Spectrum Gallery v2 (144 DPI / 112×37 DIP full-height slot) · {}",
            skin.name_zh
        );
        frame.text_spec(TextSpec {
            text: &header,
            bounds: Rect::new(PAD_X, 12.0, SHEET_W - PAD_X * 2.0, 20.0),
            size_dip: 13.0,
            line_height_dip: Some(20.0),
            color: skin.colors.foreground,
            weight: skin.typography.weights.semibold,
            family,
            align: TextAlign::Left,
        });

        let col_titles = [
            "活跃播放（高响度流行乐）",
            "静音底线（playing）",
            "暂停归零（paused）",
        ];
        let x_start = PAD_X + LABEL_W;
        for (col, title) in col_titles.iter().enumerate() {
            let cx = x_start + col as f32 * (SLOT_W + SLOT_GAP);
            frame.text_spec(TextSpec {
                text: title,
                bounds: Rect::new(cx, 36.0, SLOT_W, 16.0),
                size_dip: 10.5,
                line_height_dip: Some(16.0),
                color: skin.colors.muted_foreground,
                weight: skin.typography.weights.regular,
                family,
                align: TextAlign::Center,
            });
        }

        let mut active_regions = Vec::new();
        let mut quiet_regions = Vec::new();
        let mut area_paused_rect = None;
        for (row, kind) in SpectrumKind::ALL.into_iter().enumerate() {
            let ry = HEADER_H + row as f32 * ROW_H;
            frame.text_spec(TextSpec {
                text: spectrum_style_label(kind),
                bounds: Rect::new(PAD_X, ry + 10.0, LABEL_W - 10.0, 34.0),
                size_dip: 11.5,
                line_height_dip: Some(34.0),
                color: skin.colors.foreground,
                weight: skin.typography.weights.medium,
                family,
                align: TextAlign::Left,
            });

            for col in 0..3 {
                let sx = x_start + col as f32 * (SLOT_W + SLOT_GAP);
                let sy = ry + (ROW_H - SLOT_H) * 0.5;
                let outer = Rect::new(sx, sy, SLOT_W, SLOT_H);
                frame.quad(outer, 6.0, Paint::Solid(slot_bg));
                frame.quad(
                    outer,
                    6.0,
                    Paint::Outline {
                        color: skin.colors.border,
                        width_dip: 1.0,
                    },
                );
                let inner = Rect::new(
                    sx + (SLOT_W - EFF_W) * 0.5,
                    sy + (SLOT_H - EFF_H) * 0.5,
                    EFF_W,
                    EFF_H,
                );
                frame.clip(Some(inner));
                match col {
                    0 => {
                        SpectrumView::new(inner, kind, &active_bands, true)
                            .peaks(Some(&active_peaks))
                            .wave_phase(2.4)
                            .onset_flux(0.68)
                            .siri_shader(Some(&siri_shader))
                            .draw(&mut frame, &skin);
                    }
                    1 => {
                        SpectrumView::new(inner, kind, &quiet_bands, true)
                            .siri_shader(Some(&siri_shader))
                            .draw(&mut frame, &skin);
                    }
                    _ => {
                        SpectrumView::new(inner, kind, &quiet_bands, false)
                            .siri_shader(Some(&siri_shader))
                            .draw(&mut frame, &skin);
                    }
                }
                frame.clip(None);

                let px_rect = [
                    (inner.x * SCALE).floor() as u32,
                    (inner.y * SCALE).floor() as u32,
                    (inner.w * SCALE).ceil().max(1.0) as u32,
                    (inner.h * SCALE).ceil().max(1.0) as u32,
                ];
                if col == 0 {
                    active_regions.push((kind, px_rect));
                } else if col == 1 {
                    quiet_regions.push((kind, px_rect));
                } else if kind == SpectrumKind::Area {
                    area_paused_rect = Some(px_rect);
                }
            }
        }

        let enc = renderer
            .encode(&device, &queue, &target, &frame, &mut fonts)
            .expect("encode spectrum gallery");
        let mut rgba = offscreen::read(&device, &queue, &target, enc).expect("read gallery");
        offscreen::unpremultiply(&mut rgba);

        for (kind, rect_px) in active_regions {
            let visible = count_visible_region_pixels(&rgba, w_px, rect_px, slot_bg);
            assert!(
                visible > 40,
                "active {kind:?} on {slug} rendered too few visible pixels: {visible}"
            );
            // 防缩水门禁：默认 Bars 必须真实铺满槽位（宽 >= 92%，高 >= 85%）。
            if kind == SpectrumKind::Bars {
                let bbox =
                    measure_visible_bbox(&rgba, w_px, rect_px, slot_bg).expect("Bars bbox missing");
                let fill_w = bbox[2] as f32 / rect_px[2] as f32;
                let fill_h = bbox[3] as f32 / rect_px[3] as f32;
                assert!(
                    fill_w >= 0.92 && fill_h >= 0.85,
                    "Bars on {slug} failed full-slot fill check: w={fill_w:.2}, h={fill_h:.2}, bbox={bbox:?}, slot={rect_px:?}"
                );
            }
        }
        for (kind, rect_px) in quiet_regions {
            let visible = count_visible_region_pixels(&rgba, w_px, rect_px, slot_bg);
            assert!(
                visible > 4,
                "quiet silence baseline for {kind:?} on {slug} vanished: {visible} px"
            );
        }
        if let Some(paused_rect) = area_paused_rect {
            let visible = count_visible_region_pixels(&rgba, w_px, paused_rect, slot_bg);
            assert!(
                visible > 80,
                "Area paused idle baseline on {slug} vanished or clipped: {visible} px"
            );
        }

        if let Some(dir) = &export_dir {
            image::save_buffer(
                dir.join(format!("spectrum-gallery-{slug}.png")),
                &rgba,
                w_px,
                h_px,
                image::ColorType::Rgba8,
            )
            .expect("save spectrum gallery png");
        }
    }

    // 竖向任务栏频谱对照画廊（40 DIP 宽窄条内居中 37 × 104 DIP，深/浅/高对比）。
    const V_W: f32 = 820.0;
    const V_HEADER_H: f32 = 52.0;
    const V_COL_W: f32 = 76.0;
    const V_SLOT_W: f32 = 40.0;
    const V_SLOT_H: f32 = 112.0;
    const V_EFF_W: f32 = 37.0;
    const V_EFF_H: f32 = 104.0;
    const V_BLOCK_H: f32 = V_SLOT_H + 48.0;
    const V_H: f32 = V_HEADER_H + 3.0 * V_BLOCK_H + 16.0;

    let vw_px = (V_W * SCALE).ceil() as u32;
    let vh_px = (V_H * SCALE).ceil() as u32;
    let v_target = offscreen::try_target(&device, [vw_px, vh_px]).expect("vertical target");
    let mut v_frame = Frame::new(DPI, Duration::from_millis(620));
    let mut v_checks = Vec::new();
    let dark_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    v_frame.quad(
        Rect::new(0.0, 0.0, V_W, V_HEADER_H),
        0.0,
        Paint::Solid(dark_skin.colors.background),
    );
    v_frame.text_spec(TextSpec {
        text: "AFD Vertical Taskbar Spectrum Gallery v2 (144 DPI / 37×104 DIP full-width in 40 DIP strip)",
        bounds: Rect::new(20.0, 14.0, V_W - 40.0, 22.0),
        size_dip: 13.0,
        line_height_dip: Some(22.0),
        color: dark_skin.colors.foreground,
        weight: dark_skin.typography.weights.semibold,
        family: FontFamily::Named(&dark_skin.typography.sans_family),
        align: TextAlign::Left,
    });

    let v_short_labels = [
        "Bars", "Area", "Wave", "Mirror", "Dots", "Siri", "Seg", "Matrix", "VFD",
    ];
    let v_skins: Vec<Skin> = BuiltinSkinId::ALL.into_iter().map(Skin::builtin).collect();
    for (s_idx, (skin_id, skin)) in BuiltinSkinId::ALL.into_iter().zip(&v_skins).enumerate() {
        let slot_bg = if skin.high_contrast {
            skin.colors.surface
        } else if skin.is_dark {
            skin.colors.muted
        } else {
            skin.colors.card
        };
        let by = V_HEADER_H + s_idx as f32 * V_BLOCK_H;
        v_frame.quad(
            Rect::new(0.0, by, V_W, V_BLOCK_H),
            0.0,
            Paint::Solid(skin.colors.background),
        );
        v_frame.text_spec(TextSpec {
            text: &skin.name_zh,
            bounds: Rect::new(20.0, by + 6.0, 200.0, 18.0),
            size_dip: 11.5,
            line_height_dip: Some(18.0),
            color: skin.colors.foreground,
            weight: skin.typography.weights.semibold,
            family: FontFamily::Named(&skin.typography.sans_family),
            align: TextAlign::Left,
        });
        for (c_idx, kind) in SpectrumKind::ALL.into_iter().enumerate() {
            let cx = 24.0 + c_idx as f32 * V_COL_W;
            let sx = cx + (V_COL_W - V_SLOT_W) * 0.5;
            let sy = by + 26.0;
            let outer = Rect::new(sx, sy, V_SLOT_W, V_SLOT_H);
            v_frame.quad(outer, 6.0, Paint::Solid(slot_bg));
            v_frame.quad(
                outer,
                6.0,
                Paint::Outline {
                    color: skin.colors.border,
                    width_dip: 1.0,
                },
            );
            let inner = Rect::new(
                sx + (V_SLOT_W - V_EFF_W) * 0.5,
                sy + (V_SLOT_H - V_EFF_H) * 0.5,
                V_EFF_W,
                V_EFF_H,
            );
            v_frame.clip(Some(inner));
            SpectrumView::new(inner, kind, &active_bands, true)
                .orientation(SpectrumOrientation::Vertical)
                .peaks(Some(&active_peaks))
                .wave_phase(2.4)
                .onset_flux(0.68)
                .siri_shader(Some(&siri_shader))
                .draw(&mut v_frame, skin);
            v_frame.clip(None);
            v_frame.text_spec(TextSpec {
                text: v_short_labels[c_idx],
                bounds: Rect::new(cx, sy + V_SLOT_H + 2.0, V_COL_W, 14.0),
                size_dip: 10.0,
                line_height_dip: Some(14.0),
                color: skin.colors.muted_foreground,
                weight: skin.typography.weights.regular,
                family: FontFamily::Named(&skin.typography.sans_family),
                align: TextAlign::Center,
            });
            v_checks.push((
                skin_id,
                kind,
                slot_bg,
                [
                    (inner.x * SCALE).floor() as u32,
                    (inner.y * SCALE).floor() as u32,
                    (inner.w * SCALE).ceil().max(1.0) as u32,
                    (inner.h * SCALE).ceil().max(1.0) as u32,
                ],
            ));
        }
    }

    let enc = renderer
        .encode(&device, &queue, &v_target, &v_frame, &mut fonts)
        .expect("encode vertical spectrum gallery");
    let mut v_rgba = offscreen::read(&device, &queue, &v_target, enc).expect("read vertical");
    offscreen::unpremultiply(&mut v_rgba);
    for (skin_id, kind, slot_bg, rect_px) in v_checks {
        let visible = count_visible_region_pixels(&v_rgba, vw_px, rect_px, slot_bg);
        assert!(
            visible > 40,
            "vertical {kind:?} on {skin_id:?} rendered too few pixels: {visible}"
        );
    }
    if let Some(dir) = &export_dir {
        image::save_buffer(
            dir.join("spectrum-gallery-vertical.png"),
            &v_rgba,
            vw_px,
            vh_px,
            image::ColorType::Rgba8,
        )
        .expect("save vertical spectrum gallery png");
    }

    // SiriWave 四态真音频响应对比图（静音 / 弱音 / 强鼓点 / 全频高潮）。
    const SW_W: f32 = 600.0;
    const SW_H: f32 = 160.0;
    const SW_SLOT_W: f32 = 128.0;
    const SW_SLOT_H: f32 = 40.0;
    let sw_w_px = (SW_W * SCALE).ceil() as u32;
    let sw_h_px = (SW_H * SCALE).ceil() as u32;
    let sw_target = offscreen::try_target(&device, [sw_w_px, sw_h_px]).expect("siri target");
    let mut sw_frame = Frame::new(DPI, Duration::ZERO);
    let slot_bg = dark_skin.colors.muted;
    sw_frame.quad(
        Rect::new(0.0, 0.0, SW_W, SW_H),
        0.0,
        Paint::Solid(dark_skin.colors.background),
    );
    sw_frame.text_spec(TextSpec {
        text: "SiriWave 真音频响应四态（无常数底 / 相位与振幅由音频能量 + flux 实时驱动）",
        bounds: Rect::new(20.0, 14.0, SW_W - 40.0, 20.0),
        size_dip: 12.0,
        line_height_dip: Some(20.0),
        color: dark_skin.colors.foreground,
        weight: dark_skin.typography.weights.semibold,
        family: FontFamily::Named(&dark_skin.typography.sans_family),
        align: TextAlign::Left,
    });
    let silence = [0.0_f32; 22];
    let whisper = [0.18_f32; 22];
    let kick_burst: [f32; 22] = [
        0.96, 1.0, 0.92, 0.78, 0.54, 0.36, 0.28, 0.22, 0.18, 0.20, 0.24, 0.18, 0.14, 0.16, 0.12,
        0.10, 0.12, 0.14, 0.10, 0.08, 0.06, 0.04,
    ];
    let chorus = active_bands;
    let states: [(&str, &[f32], f32, f32); 4] = [
        ("① 静音 (0.0)", &silence, 0.0, 0.0),
        ("② 弱音 (~0.18)", &whisper, 0.8, 0.05),
        ("③ 强鼓点爆发", &kick_burst, 2.2, 0.85),
        ("④ 全频高潮", &chorus, 4.1, 0.65),
    ];
    let mut sw_boxes = Vec::new();
    for (idx, (label, bands, wp, flux)) in states.iter().enumerate() {
        let sx = 20.0 + idx as f32 * (SW_SLOT_W + 16.0);
        let sy = 64.0;
        let outer = Rect::new(sx, sy, SW_SLOT_W, SW_SLOT_H);
        sw_frame.quad(outer, 6.0, Paint::Solid(slot_bg));
        sw_frame.quad(
            outer,
            6.0,
            Paint::Outline {
                color: dark_skin.colors.border,
                width_dip: 1.0,
            },
        );
        let inner = Rect::new(sx + 8.0, sy + 1.5, SW_SLOT_W - 16.0, SW_SLOT_H - 3.0);
        sw_frame.clip(Some(inner));
        SpectrumView::new(inner, SpectrumKind::SiriWave, bands, true)
            .wave_phase(*wp)
            .onset_flux(*flux)
            .siri_shader(Some(&siri_shader))
            .draw(&mut sw_frame, &dark_skin);
        sw_frame.clip(None);
        sw_frame.text_spec(TextSpec {
            text: label,
            bounds: Rect::new(sx, sy + SW_SLOT_H + 8.0, SW_SLOT_W, 18.0),
            size_dip: 10.5,
            line_height_dip: Some(18.0),
            color: dark_skin.colors.muted_foreground,
            weight: dark_skin.typography.weights.regular,
            family: FontFamily::Named(&dark_skin.typography.sans_family),
            align: TextAlign::Center,
        });
        sw_boxes.push([
            (inner.x * SCALE).floor() as u32,
            (inner.y * SCALE).floor() as u32,
            (inner.w * SCALE).ceil().max(1.0) as u32,
            (inner.h * SCALE).ceil().max(1.0) as u32,
        ]);
    }
    let sw_enc = renderer
        .encode(&device, &queue, &sw_target, &sw_frame, &mut fonts)
        .expect("encode siri response");
    let mut sw_rgba = offscreen::read(&device, &queue, &sw_target, sw_enc).expect("read siri");
    offscreen::unpremultiply(&mut sw_rgba);
    let heights: Vec<f32> = sw_boxes
        .iter()
        .map(|&r| {
            let b = measure_visible_bbox(&sw_rgba, sw_w_px, r, slot_bg)
                .expect("siri state bbox missing");
            b[3] as f32 / r[3] as f32
        })
        .collect();
    assert!(
        heights[0] < 0.18,
        "silent SiriWave should collapse to thin filament, got {:.2}",
        heights[0]
    );
    assert!(
        heights[1] > heights[0] && heights[1] < 0.55,
        "whisper SiriWave should stay modest, got {:?}",
        heights
    );
    assert!(
        heights[2] >= 0.55 && heights[3] >= 0.70,
        "kick/chorus SiriWave must surge boldly, got {:?}",
        heights
    );
    if let Some(dir) = &export_dir {
        image::save_buffer(
            dir.join("siri-wave-response.png"),
            &sw_rgba,
            sw_w_px,
            sw_h_px,
            image::ColorType::Rgba8,
        )
        .expect("save siri-wave-response.png");
    }

    // Area 专检图：横/竖 × 深/浅 × 播放/静音/暂停 12 格特写（144 DPI）。
    const AC_W: f32 = 560.0;
    const AC_H: f32 = 340.0;
    let ac_w_px = (AC_W * SCALE).ceil() as u32;
    let ac_h_px = (AC_H * SCALE).ceil() as u32;
    let ac_target = offscreen::try_target(&device, [ac_w_px, ac_h_px]).expect("area check target");
    let mut ac_frame = Frame::new(DPI, Duration::from_millis(620));
    let mut ac_checks = Vec::new();
    ac_frame.quad(
        Rect::new(0.0, 0.0, AC_W, AC_H),
        0.0,
        Paint::Solid(dark_skin.colors.background),
    );
    ac_frame.text_spec(TextSpec {
        text: "Area 真多边形填充与静音/暂停基线特写（横/竖 × 深/浅 × 播放/静音/暂停 / 144 DPI）",
        bounds: Rect::new(20.0, 12.0, AC_W - 40.0, 18.0),
        size_dip: 11.5,
        line_height_dip: Some(18.0),
        color: dark_skin.colors.foreground,
        weight: dark_skin.typography.weights.semibold,
        family: FontFamily::Named(&dark_skin.typography.sans_family),
        align: TextAlign::Left,
    });
    let state_cols = [
        ("播放活跃", true, &active_bands[..]),
        ("播放静音 (2.5 DIP)", true, &quiet_bands[..]),
        ("暂停归零 (idle)", false, &quiet_bands[..]),
    ];
    let ac_skins = [
        ("dark", Skin::builtin(BuiltinSkinId::DarkFrosted)),
        ("light", Skin::builtin(BuiltinSkinId::LightMinimal)),
    ];
    let mut y_off = 40.0_f32;
    for (skin_slug, skin) in &ac_skins {
        let sbg = if skin.is_dark {
            skin.colors.muted
        } else {
            skin.colors.card
        };
        ac_frame.quad(
            Rect::new(0.0, y_off, AC_W, 148.0),
            0.0,
            Paint::Solid(skin.colors.background),
        );
        ac_frame.text_spec(TextSpec {
            text: &skin.name_zh,
            bounds: Rect::new(20.0, y_off + 6.0, 200.0, 16.0),
            size_dip: 11.0,
            line_height_dip: Some(16.0),
            color: skin.colors.foreground,
            weight: skin.typography.weights.semibold,
            family: FontFamily::Named(&skin.typography.sans_family),
            align: TextAlign::Left,
        });
        for (c_idx, (st_label, playing, bands)) in state_cols.iter().enumerate() {
            let sx = 20.0 + c_idx as f32 * 138.0;
            let sy = y_off + 30.0;
            let outer = Rect::new(sx, sy, 124.0, 40.0);
            ac_frame.quad(outer, 6.0, Paint::Solid(sbg));
            ac_frame.quad(
                outer,
                6.0,
                Paint::Outline {
                    color: skin.colors.border,
                    width_dip: 1.0,
                },
            );
            let inner = Rect::new(sx + 6.0, sy + 1.5, 112.0, 37.0);
            ac_frame.clip(Some(inner));
            SpectrumView::new(inner, SpectrumKind::Area, bands, *playing).draw(&mut ac_frame, skin);
            ac_frame.clip(None);
            ac_frame.text_spec(TextSpec {
                text: st_label,
                bounds: Rect::new(sx, sy + 44.0, 124.0, 16.0),
                size_dip: 9.5,
                line_height_dip: Some(16.0),
                color: skin.colors.muted_foreground,
                weight: skin.typography.weights.regular,
                family: FontFamily::Named(&skin.typography.sans_family),
                align: TextAlign::Center,
            });
            ac_checks.push((
                format!("{skin_slug}.h.{c_idx}"),
                sbg,
                [
                    (inner.x * SCALE).floor() as u32,
                    (inner.y * SCALE).floor() as u32,
                    (inner.w * SCALE).ceil().max(1.0) as u32,
                    (inner.h * SCALE).ceil().max(1.0) as u32,
                ],
            ));

            // 右侧 3 列放竖向 37 × 104 DIP（3 态并排）
            let vx = 436.0 + c_idx as f32 * 40.0;
            let vy = y_off + 24.0;
            let v_outer = Rect::new(vx, vy, 38.0, 108.0);
            ac_frame.quad(v_outer, 6.0, Paint::Solid(sbg));
            ac_frame.quad(
                v_outer,
                6.0,
                Paint::Outline {
                    color: skin.colors.border,
                    width_dip: 1.0,
                },
            );
            let v_inner = Rect::new(vx + 0.5, vy + 2.0, 37.0, 104.0);
            ac_frame.clip(Some(v_inner));
            SpectrumView::new(v_inner, SpectrumKind::Area, bands, *playing)
                .orientation(SpectrumOrientation::Vertical)
                .draw(&mut ac_frame, skin);
            ac_frame.clip(None);
            ac_checks.push((
                format!("{skin_slug}.v.{c_idx}"),
                sbg,
                [
                    (v_inner.x * SCALE).floor() as u32,
                    (v_inner.y * SCALE).floor() as u32,
                    (v_inner.w * SCALE).ceil().max(1.0) as u32,
                    (v_inner.h * SCALE).ceil().max(1.0) as u32,
                ],
            ));
        }
        ac_frame.text_spec(TextSpec {
            text: "竖向：播 / 静 / 停",
            bounds: Rect::new(432.0, y_off + 134.0, 120.0, 14.0),
            size_dip: 9.0,
            line_height_dip: Some(14.0),
            color: skin.colors.muted_foreground,
            weight: skin.typography.weights.regular,
            family: FontFamily::Named(&skin.typography.sans_family),
            align: TextAlign::Center,
        });
        y_off += 148.0;
    }
    let ac_enc = renderer
        .encode(&device, &queue, &ac_target, &ac_frame, &mut fonts)
        .expect("encode area states check");
    let mut ac_rgba =
        offscreen::read(&device, &queue, &ac_target, ac_enc).expect("read area check");
    offscreen::unpremultiply(&mut ac_rgba);
    for (tag, sbg, r) in ac_checks {
        let visible = count_visible_region_pixels(&ac_rgba, ac_w_px, r, sbg);
        assert!(
            visible > 60,
            "Area state check {tag} rendered too few pixels: {visible}"
        );
    }
    if let Some(dir) = &export_dir {
        image::save_buffer(
            dir.join("area-states-check.png"),
            &ac_rgba,
            ac_w_px,
            ac_h_px,
            image::ColorType::Rgba8,
        )
        .expect("save area-states-check.png");
    }
}
