//! `--overlay-export <dir>` 离屏视觉自检导出：
//! 与实机共用完全相同的纯布局与绘制函数，导出视频 2 任务栏音频轻弹窗、
//! 视频 3 托盘「音频控制」聚合弹窗（含展开路由与 Acrylic 下拉子层）、
//! 声明式 `af_widgets::ui` 菜单以及 Token 化切歌通知在 Dark / Light / HighContrast
//! 下的 144 DPI 验收 PNG 与同帧布局诊断 JSON。

use std::{
    collections::{HashMap, hash_map::Entry},
    io::Write as _,
    path::Path,
    time::Duration,
};

use af_audio::device::Direction;
use af_contract::notifications::Anchor;
use af_render::{
    Effect, FontFamily, FontSystem, Frame, Image, Layer, Paint, Rect as DipRect, Renderer,
    TextAlign, TextSpec, offscreen, shape_wrapped_lines,
};
use af_skin::{BuiltinSkinId, FontWeight, IconId, Skin, TextSize};
use af_widgets::measure_text_width_dip;

use super::{
    audio_control::{
        AudioControlDrawState, DropdownTarget, paint_audio_control_scenes, paint_dropdown_scenes,
        rasterize_audio_control_icons, solve_audio_control_layout, solve_dropdown_layout,
    },
    audio_shared::{
        AppMixerItem, AudioControlSnapshot, AudioDeviceItem, BatteryBadge, SpatialDisplayState,
        battery_percent_str,
    },
    compact_audio::{
        CompactAudioMode, CompactDrawState, CompactHit, paint_compact_scenes, solve_compact_layout,
        solve_compact_layout_at,
    },
    edit_toolbar::{
        DockEdge, EditTarget, EditToolbarGroup, EditToolbarHit, EditToolbarState, EditUnitToggle,
        apply_unit_toggle, build_edit_toolbar_scene, draw_edit_toolbar_into,
    },
    menu_popup::{
        MenuItemModel, MenuLayout, build_menu_scene, draw_menu_into, rasterize_menu_icons,
    },
    surface::with_alpha,
    track_toast::{TrackToastContent, TrackToastLayout, draw_track_toast_into},
};
use crate::native::{
    design_lab::{BrandCoverTheme, COVER_PX, MockDataPreset, mock_cover_rgba_for_theme},
    export_report::DebugReport,
    export_wallpaper::{self, WallpaperTheme},
    visual::export::offscreen_device,
};

const EXPORT_DPI: u32 = 144;
const TASKBAR_HEIGHT_DIP: f32 = 48.0;
const BATTERY_ICON_W_DIP: f32 = 14.0;
const SHEET_MARGIN_X_DIP: f32 = 26.0;
const SHEET_GAP_DIP: f32 = 24.0;
const SUB_LABEL_OFFSET_DIP: f32 = 22.0;
const SUB_LABEL_HEIGHT_DIP: f32 = 18.0;
const LONG_CHINESE_MIC_NAME: &str = "麦克风阵列 (适用于数字麦克风的英特尔® 智音技术)";

pub(in crate::native) fn parse_export_args(args: &[String]) -> Result<&str, String> {
    const USAGE: &str = "Usage: --overlay-export <directory>";
    match args {
        [directory] if !directory.is_empty() && !directory.starts_with("--") => {
            Ok(directory.as_str())
        }
        _ => Err(USAGE.into()),
    }
}

pub(in crate::native) fn export(directory: &Path) -> Result<(), String> {
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let (adapter, device, queue) = offscreen_device()?;
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT)?;
    let mut fonts = af_render::new_font_system();

    let dark_cover_img = mock_cover_rgba_for_theme(MockDataPreset::Standard, BrandCoverTheme::Dark)
        .map(|rgba| renderer.image(&device, &queue, [COVER_PX, COVER_PX], &rgba))
        .transpose()?;
    let light_cover_img =
        mock_cover_rgba_for_theme(MockDataPreset::Standard, BrandCoverTheme::Light)
            .map(|rgba| renderer.image(&device, &queue, [COVER_PX, COVER_PX], &rgba))
            .transpose()?;

    let mut images = Vec::with_capacity(BuiltinSkinId::ALL.len() * 5);
    let mut reports = Vec::with_capacity(BuiltinSkinId::ALL.len() * 5);
    let mut wallpaper_cache = WallpaperCache::new();

    for skin_id in BuiltinSkinId::ALL {
        let skin = Skin::builtin(skin_id);
        let suffix = skin_id.as_str();

        let (img, rep) = export_compact_audio_sheet(
            directory,
            suffix,
            &skin,
            &mut wallpaper_cache,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
        )?;
        images.push(img);
        reports.push(rep);

        let (img, rep) = export_audio_control_sheet(
            directory,
            suffix,
            &skin,
            &mut wallpaper_cache,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
        )?;
        images.push(img);
        reports.push(rep);

        let (img, rep) = export_menu_sheet(
            directory,
            suffix,
            &skin,
            &mut wallpaper_cache,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
        )?;
        images.push(img);
        reports.push(rep);

        let cover_img = if skin.is_dark {
            dark_cover_img.as_ref()
        } else {
            light_cover_img.as_ref()
        };
        let (img, rep) = export_track_toast_sheet(
            directory,
            suffix,
            &skin,
            cover_img,
            &mut wallpaper_cache,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
        )?;
        images.push(img);
        reports.push(rep);

        let (img, rep) = export_edit_toolbar_sheet(
            directory,
            suffix,
            &skin,
            &mut wallpaper_cache,
            &mut renderer,
            &device,
            &queue,
            &mut fonts,
        )?;
        images.push(img);
        reports.push(rep);
    }

    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::json!({
            "case_id": "overlay-export",
            "dpi": EXPORT_DPI,
            "adapter": adapter.name,
            "images": images,
            "reports": reports,
        })
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn export_edit_toolbar_sheet(
    directory: &Path,
    skin_suffix: &str,
    skin: &Skin,
    wallpaper_cache: &mut WallpaperCache,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<(String, String), String> {
    let mut layout = af_components::PresetId::MediaBar.materialize();
    let _ = apply_unit_toggle(&mut layout, EditUnitToggle::Lyrics);
    let mut media_state = EditToolbarState::from_layout(&layout)
        .with_active_group(Some(EditToolbarGroup::Appearance))
        .with_dock_edge(DockEdge::Bottom);
    media_state.surface_mode = af_contract::settings::SurfaceMode::CoverBackdrop;
    media_state.media_bar_accent = af_contract::settings::PluginAccentOverride::Custom {
        hex: af_skin::ACCENT_SWATCH_HEXES[0].to_owned(),
    };

    let metrics_cfg = af_contract::settings::MetricsSettings {
        enabled: true,
        show_in_taskbar: true,
        mode: af_contract::settings::MetricsLayoutMode::Cycle,
        style: af_contract::settings::MetricsVisualStyle::Ring,
        cycle_interval_secs: 8,
        enabled_metrics: vec![
            af_contract::settings::MetricKind::Cpu,
            af_contract::settings::MetricKind::Memory,
            af_contract::settings::MetricKind::Gpu,
        ],
        accent_override: af_contract::settings::PluginAccentOverride::Custom {
            hex: af_skin::ACCENT_SWATCH_HEXES[6].to_owned(),
        },
        ..af_contract::settings::MetricsSettings::default()
    };
    let metrics_state = EditToolbarState::from_layout(&layout)
        .with_metrics(&metrics_cfg)
        .with_target(EditTarget::Metrics)
        .with_dock_edge(DockEdge::Bottom);

    let timer_cfg = af_contract::settings::TimerSettings {
        enabled: true,
        show_in_taskbar: true,
        size_tier: af_contract::settings::TimerSizeTier::Standard,
        accent_override: af_contract::settings::PluginAccentOverride::Custom {
            hex: af_skin::ACCENT_SWATCH_HEXES[4].to_owned(),
        },
        ..af_contract::settings::TimerSettings::default()
    };
    let timer_state = EditToolbarState::from_layout(&layout)
        .with_timer(&timer_cfg)
        .with_target(EditTarget::Timer)
        .with_dock_edge(DockEdge::Bottom);

    let (m_rect, _) = build_edit_toolbar_scene([0.0, 0.0], &media_state, None, None, skin, fonts);
    let (mt_rect, _) =
        build_edit_toolbar_scene([0.0, 0.0], &metrics_state, None, None, skin, fonts);
    let (tm_rect, _) = build_edit_toolbar_scene([0.0, 0.0], &timer_state, None, None, skin, fonts);

    let card_gap = 20.0_f32;
    let total_w = m_rect.w + mt_rect.w + tm_rect.w + card_gap * 2.0;
    let max_h = m_rect.h.max(mt_rect.h).max(tm_rect.h);
    let sheet_w = (total_w + SHEET_MARGIN_X_DIP * 2.0).ceil();
    let sheet_h = (max_h + TASKBAR_HEIGHT_DIP + 68.0).ceil();
    let taskbar_y = sheet_h - TASKBAR_HEIGHT_DIP;

    let x0 = SHEET_MARGIN_X_DIP;
    let x1 = x0 + m_rect.w + card_gap;
    let x2 = x1 + mt_rect.w + card_gap;
    let y0 = (taskbar_y - 6.0 - m_rect.h).round();
    let y1 = (taskbar_y - 6.0 - mt_rect.h).round();
    let y2 = (taskbar_y - 6.0 - tm_rect.h).round();

    let (placed_media, scene_media) = build_edit_toolbar_scene(
        [x0, y0],
        &media_state,
        Some(EditToolbarHit::TaskbarBorder),
        None,
        skin,
        fonts,
    );
    let (placed_metrics, scene_metrics) =
        build_edit_toolbar_scene([x1, y1], &metrics_state, None, None, skin, fonts);
    let (placed_timer, scene_timer) =
        build_edit_toolbar_scene([x2, y2], &timer_state, None, None, skin, fonts);

    let bg_image = cached_wallpaper(
        wallpaper_cache,
        renderer,
        device,
        queue,
        canvas_px(sheet_w, sheet_h),
        skin,
    )?;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    let heading = format!("AFD 三插件内联编辑浮卡（Win11 混合 · 锁底标签坞）· {skin_suffix}");
    draw_wallpaper_canvas(&mut frame, sheet_w, sheet_h, bg_image, skin, &heading);
    export_wallpaper::draw_taskbar_dock_strip(
        &mut frame,
        DipRect::new(0.0, taskbar_y, sheet_w, TASKBAR_HEIGHT_DIP),
        skin,
    );
    draw_edit_toolbar_into(&mut frame, placed_media, &scene_media, skin, false, 0.0);
    draw_edit_toolbar_into(&mut frame, placed_metrics, &scene_metrics, skin, false, 0.0);
    draw_edit_toolbar_into(&mut frame, placed_timer, &scene_timer, skin, false, 0.0);

    let filename = format!("overlay-edit-toolbar-{skin_suffix}.png");
    let mut report = DebugReport::new(
        format!("overlay-edit-toolbar-{skin_suffix}"),
        &filename,
        EXPORT_DPI,
        [sheet_w, sheet_h],
        canvas_px(sheet_w, sheet_h),
    );
    for (name, placed, scene) in [
        ("edit_toolbar_media", placed_media, &scene_media),
        ("edit_toolbar_metrics", placed_metrics, &scene_metrics),
        ("edit_toolbar_timer", placed_timer, &scene_timer),
    ] {
        report.push_region(name, None, "surface", placed);
        for (id, hit_rect) in scene.hit_map().entries() {
            report.push_region(format!("{id:?}"), Some(name), "edit_toolbar_hit", *hit_rect);
        }
    }
    render_and_save(
        directory, &filename, sheet_w, sheet_h, &frame, report, renderer, device, queue, fonts,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_and_save(
    directory: &Path,
    filename: &str,
    width_dip: f32,
    height_dip: f32,
    frame: &Frame<'_>,
    mut report: DebugReport,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<(String, String), String> {
    let scale = EXPORT_DPI as f32 / 96.0;
    let w_px = (width_dip * scale).round().max(1.0) as u32;
    let h_px = (height_dip * scale).round().max(1.0) as u32;
    let target = offscreen::try_target(device, [w_px, h_px])?;
    let encoder = renderer.encode(device, queue, &target, frame, fonts)?;
    let mut pixels = offscreen::read(device, queue, &target, encoder)?;
    offscreen::unpremultiply(&mut pixels);
    image::save_buffer(
        directory.join(filename),
        &pixels,
        w_px,
        h_px,
        image::ColorType::Rgba8,
    )
    .map_err(|e| e.to_string())?;
    report.canvas_px = [w_px, h_px];
    let report_name = report.write_alongside_png(directory, filename)?;
    Ok((filename.to_owned(), report_name))
}

fn shift_rect(origin: [f32; 2], r: DipRect) -> DipRect {
    DipRect::new(origin[0] + r.x, origin[1] + r.y, r.w, r.h)
}

fn clip_rect(r: DipRect, clip: DipRect) -> Option<DipRect> {
    let x0 = r.x.max(clip.x);
    let y0 = r.y.max(clip.y);
    let x1 = (r.x + r.w).min(clip.x + clip.w);
    let y1 = (r.y + r.h).min(clip.y + clip.h);
    let w = x1 - x0;
    let h = y1 - y0;
    (w > 0.5 && h > 0.5).then_some(DipRect::new(x0, y0, w, h))
}

fn canvas_px(w_dip: f32, h_dip: f32) -> [u32; 2] {
    let scale = EXPORT_DPI as f32 / 96.0;
    [
        (w_dip * scale).round().max(1.0) as u32,
        (h_dip * scale).round().max(1.0) as u32,
    ]
}

fn sample_output_devices() -> Vec<AudioDeviceItem> {
    vec![
        AudioDeviceItem {
            id: "ep-spk".into(),
            name: "扬声器 (Realtek(R) Audio)".into(),
            direction: Direction::Output,
            is_default: true,
            bluetooth_battery: None,
        },
        AudioDeviceItem {
            id: "ep-bt".into(),
            name: "耳机 (WH-1000XM5 Stereo)".into(),
            direction: Direction::Output,
            is_default: false,
            bluetooth_battery: Some(BatteryBadge {
                percent: 84,
                charging: Some(false),
            }),
        },
        AudioDeviceItem {
            id: "ep-low".into(),
            name: "AirPods Pro 2".into(),
            direction: Direction::Output,
            is_default: false,
            bluetooth_battery: Some(BatteryBadge {
                percent: 16,
                charging: Some(true),
            }),
        },
    ]
}

fn sample_input_devices() -> Vec<AudioDeviceItem> {
    vec![
        AudioDeviceItem {
            id: "ep-mic-intel".into(),
            name: LONG_CHINESE_MIC_NAME.into(),
            direction: Direction::Input,
            is_default: true,
            bluetooth_battery: None,
        },
        AudioDeviceItem {
            id: "ep-mic-usb".into(),
            name: "USB 电容麦克风".into(),
            direction: Direction::Input,
            is_default: false,
            bluetooth_battery: None,
        },
    ]
}

fn sample_compact_snapshot() -> AudioControlSnapshot {
    AudioControlSnapshot {
        instance_id: "export-compact".into(),
        output_devices: sample_output_devices(),
        input_devices: sample_input_devices(),
        spatial: SpatialDisplayState::Off,
        applications: vec![AppMixerItem {
            id: "exe:cloudmusic.exe".into(),
            name: "网易云音乐".into(),
            icon: None,
            volume_percent: 68,
            muted: false,
            is_current_media: true,
            routable_output: true,
            routable_input: false,
            routed_output_id: None,
            routed_input_id: None,
            route_status: None,
        }],
    }
}

fn sample_control_snapshot() -> AudioControlSnapshot {
    AudioControlSnapshot {
        instance_id: "export-control".into(),
        output_devices: sample_output_devices(),
        input_devices: sample_input_devices(),
        spatial: SpatialDisplayState::Off,
        applications: vec![
            AppMixerItem {
                id: "exe:cloudmusic.exe".into(),
                name: "网易云音乐".into(),
                icon: None,
                volume_percent: 72,
                muted: false,
                is_current_media: true,
                routable_output: true,
                routable_input: true,
                routed_output_id: None,
                routed_input_id: None,
                route_status: None,
            },
            AppMixerItem {
                id: "exe:msedge.exe".into(),
                name: "Microsoft Edge".into(),
                icon: None,
                volume_percent: 38,
                muted: true,
                is_current_media: false,
                routable_output: true,
                routable_input: false,
                routed_output_id: None,
                routed_input_id: None,
                route_status: None,
            },
            AppMixerItem {
                id: "system-sounds".into(),
                name: "系统声音".into(),
                icon: None,
                volume_percent: 45,
                muted: false,
                is_current_media: false,
                routable_output: false,
                routable_input: false,
                routed_output_id: None,
                routed_input_id: None,
                route_status: None,
            },
        ],
    }
}

type WallpaperCache = HashMap<([u32; 2], WallpaperTheme), Image>;

fn cached_wallpaper<'c>(
    cache: &'c mut WallpaperCache,
    renderer: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size_px: [u32; 2],
    skin: &Skin,
) -> Result<Option<&'c Image>, String> {
    let theme = WallpaperTheme::from_skin(skin);
    if theme == WallpaperTheme::HighContrast {
        return Ok(None);
    }
    let key = (size_px, theme);
    let image = match cache.entry(key) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            let built =
                export_wallpaper::build_wallpaper_image(renderer, device, queue, size_px, theme)?;
            entry.insert(built)
        }
    };
    Ok(Some(image))
}

fn draw_wallpaper_canvas<'a>(
    frame: &mut Frame<'a>,
    w: f32,
    h: f32,
    bg_image: Option<&'a Image>,
    skin: &'a Skin,
    heading: &'a str,
) {
    export_wallpaper::draw_wallpaper(frame, DipRect::new(0.0, 0.0, w, h), bg_image, skin);
    let family = FontFamily::Named(&skin.typography.sans_family);
    frame.text_spec(TextSpec {
        text: heading,
        bounds: DipRect::new(24.0, 14.0, w - 48.0, 20.0),
        size_dip: skin.typography.size_dip(TextSize::PopoverBody),
        line_height_dip: Some(20.0),
        color: skin.colors.foreground,
        weight: skin.typography.weights.semibold,
        family,
        align: TextAlign::Left,
    });
}

fn draw_sub_label<'a>(
    frame: &mut Frame<'a>,
    label: &'a str,
    x: f32,
    y: f32,
    w: f32,
    skin: &'a Skin,
) -> DipRect {
    let rect = DipRect::new(x, y, w, SUB_LABEL_HEIGHT_DIP);
    frame.text_spec(TextSpec {
        text: label,
        bounds: rect,
        size_dip: skin.typography.size_dip(TextSize::PopoverCaption),
        line_height_dip: Some(SUB_LABEL_HEIGHT_DIP),
        color: if skin.high_contrast {
            skin.colors.foreground
        } else {
            skin.colors.muted_foreground
        },
        weight: skin.typography.weights.medium,
        family: FontFamily::Named(&skin.typography.sans_family),
        align: TextAlign::Left,
    });
    rect
}

fn draw_frosted_backdrop(
    frame: &mut Frame<'_>,
    rect: DipRect,
    radius: f32,
    skin: &Skin,
    backdrop_active: bool,
) {
    if !backdrop_active || skin.high_contrast {
        return;
    }
    let tint = with_alpha(skin.colors.popover, if skin.is_dark { 196 } else { 212 });
    frame.effect(
        Layer::new(rect),
        Frame::new(frame.dpi, frame.time),
        None,
        Effect::Glass {
            radius_dip: 18.0,
            corner_dip: radius,
            tint,
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn push_wrapped_device_row_region(
    report: &mut DebugReport,
    row_id: String,
    parent_id: &str,
    row_rect: DipRect,
    dev: &AudioDeviceItem,
    max_lines: usize,
    skin: &Skin,
    fonts: &mut FontSystem,
) {
    let bar_w = skin.controls.popover_accent_bar_width_dip;
    let pad_x = skin.controls.popover_item_padding_x_dip;
    let inner_left_pad = (pad_x - bar_w - skin.spacing.xxs_dip).max(skin.spacing.xs_dip);
    let battery_w = match dev.bluetooth_battery {
        Some(badge) => {
            let label = battery_percent_str(badge.percent, badge.charging == Some(true));
            let label_w = measure_text_width_dip(
                fonts,
                label,
                skin.typography.size_dip(TextSize::PopoverCaption),
                FontWeight::Semibold.resolve(skin),
                FontFamily::Named(&skin.typography.mono_family),
            );
            skin.spacing.sm_dip
                + (skin.spacing.xs_dip + skin.spacing.xxs_dip) * 2.0
                + BATTERY_ICON_W_DIP
                + skin.spacing.xs_dip
                + label_w
                + 2.0
        }
        None => 0.0,
    };
    let avail_w =
        (row_rect.w - skin.spacing.xxs_dip - bar_w - inner_left_pad - pad_x - battery_w).max(1.0);
    let size_dip = skin.typography.size_dip(TextSize::PopoverBody);
    let weight = if dev.is_default {
        skin.typography.weights.medium
    } else {
        skin.typography.weights.regular
    };
    let family = FontFamily::Named(&skin.typography.sans_family);
    let wrapped = shape_wrapped_lines(fonts, &dev.name, size_dip, avail_w, weight, family);
    let lines_fit =
        wrapped.len() <= max_lines.max(1) && wrapped.iter().all(|l| l.width_dip <= avail_w + 1.0);
    if wrapped.len() <= 1 || !lines_fit {
        report.push_text_region(
            row_id,
            Some(parent_id),
            "device_row",
            row_rect,
            &dev.name,
            size_dip,
            weight,
            family,
            avail_w,
            fonts,
        );
    } else {
        report.push_region(row_id, Some(parent_id), "device_row", row_rect);
    }
}

#[allow(clippy::too_many_arguments)]
fn export_compact_audio_sheet(
    directory: &Path,
    suffix: &str,
    skin: &Skin,
    wallpaper_cache: &mut WallpaperCache,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<(String, String), String> {
    let snapshot = sample_compact_snapshot();
    let out_state = CompactDrawState {
        hovered_device: Some(1),
        ..Default::default()
    };
    let in_state = CompactDrawState::default();
    let vol_state = CompactDrawState {
        slider_hovered: true,
        ..Default::default()
    };

    let out_measure = solve_compact_layout(
        CompactAudioMode::OutputDevice,
        &snapshot,
        &out_state,
        skin,
        fonts,
    );
    let in_measure = solve_compact_layout(
        CompactAudioMode::InputDevice,
        &snapshot,
        &in_state,
        skin,
        fonts,
    );
    let vol_measure = solve_compact_layout(
        CompactAudioMode::AppVolume,
        &snapshot,
        &vol_state,
        skin,
        fonts,
    );

    let panel_top = 74.0;
    let max_h = out_measure.total_size_dip[1]
        .max(in_measure.total_size_dip[1])
        .max(vol_measure.total_size_dip[1]);
    let gap_dip = skin.controls.popover_anchor_gap_dip;
    let taskbar_top_y = panel_top + max_h + gap_dip;

    let out_pos = [
        SHEET_MARGIN_X_DIP,
        taskbar_top_y - gap_dip - out_measure.total_size_dip[1],
    ];
    let in_pos = [
        out_pos[0] + out_measure.total_size_dip[0] + SHEET_GAP_DIP,
        taskbar_top_y - gap_dip - in_measure.total_size_dip[1],
    ];
    let vol_pos = [
        in_pos[0] + in_measure.total_size_dip[0] + SHEET_GAP_DIP,
        taskbar_top_y - gap_dip - vol_measure.total_size_dip[1],
    ];

    let sheet_w = vol_pos[0] + vol_measure.total_size_dip[0] + SHEET_MARGIN_X_DIP;
    let sheet_h = taskbar_top_y + TASKBAR_HEIGHT_DIP + 20.0;
    let backdrop_active = !skin.high_contrast && skin.surface_card.is_glass();

    let out_scenes = solve_compact_layout_at(
        out_pos,
        CompactAudioMode::OutputDevice,
        &snapshot,
        &out_state,
        skin,
        fonts,
    );
    let in_scenes = solve_compact_layout_at(
        in_pos,
        CompactAudioMode::InputDevice,
        &snapshot,
        &in_state,
        skin,
        fonts,
    );
    let vol_scenes = solve_compact_layout_at(
        vol_pos,
        CompactAudioMode::AppVolume,
        &snapshot,
        &vol_state,
        skin,
        fonts,
    );

    let heading = format!(
        "视频 2 · 任务栏音频轻弹窗（输出 / 输入长名换行 / 竖向应用音量 · {}）",
        skin.name_zh
    );
    let out_label = "输出设备 · 蓝牙电量";
    let in_label = "输入设备 · 长中文名称换行";
    let vol_label = "应用音量 · 68%";
    let taskbar_caption = format!(
        "任务栏 {TASKBAR_HEIGHT_DIP:.0} DIP · 贴边间距 {gap_dip:.0} DIP（popover_anchor_gap_dip）"
    );
    let taskbar_rect = DipRect::new(16.0, taskbar_top_y, sheet_w - 32.0, TASKBAR_HEIGHT_DIP);

    let bg_image = cached_wallpaper(
        wallpaper_cache,
        renderer,
        device,
        queue,
        canvas_px(sheet_w, sheet_h),
        skin,
    )?;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    draw_wallpaper_canvas(&mut frame, sheet_w, sheet_h, bg_image, skin, &heading);

    let out_label_r = draw_sub_label(
        &mut frame,
        out_label,
        out_pos[0],
        out_pos[1] - SUB_LABEL_OFFSET_DIP,
        out_scenes.total_size_dip[0],
        skin,
    );
    let in_label_r = draw_sub_label(
        &mut frame,
        in_label,
        in_pos[0],
        in_pos[1] - SUB_LABEL_OFFSET_DIP,
        in_scenes.total_size_dip[0],
        skin,
    );
    let vol_label_r = draw_sub_label(
        &mut frame,
        vol_label,
        vol_pos[0],
        vol_pos[1] - SUB_LABEL_OFFSET_DIP,
        vol_scenes.total_size_dip[0],
        skin,
    );

    for (pos, scenes) in [
        (out_pos, &out_scenes),
        (in_pos, &in_scenes),
        (vol_pos, &vol_scenes),
    ] {
        draw_frosted_backdrop(
            &mut frame,
            DipRect::new(
                pos[0],
                pos[1],
                scenes.total_size_dip[0],
                scenes.total_size_dip[1],
            ),
            skin.radius.card_dip,
            skin,
            backdrop_active,
        );
        paint_compact_scenes(&mut frame, pos, scenes, 0.0, skin, backdrop_active, 0.0);
    }

    // 底部 48 DIP 任务栏参照条与贴边间距标尺
    let taskbar_fill = if skin.high_contrast {
        skin.colors.surface
    } else {
        with_alpha(skin.colors.surface, if skin.is_dark { 184 } else { 210 })
    };
    frame.quad(
        taskbar_rect,
        skin.radius.taskbar_dip,
        Paint::Solid(taskbar_fill),
    );
    frame.quad(
        taskbar_rect,
        skin.radius.taskbar_dip,
        Paint::Outline {
            color: skin.colors.border,
            width_dip: skin.radius.border_width_dip,
        },
    );
    let tick_color = if skin.high_contrast {
        skin.colors.border_focused
    } else {
        with_alpha(skin.colors.primary, 180)
    };
    for (pos, scenes) in [
        (out_pos, &out_scenes),
        (in_pos, &in_scenes),
        (vol_pos, &vol_scenes),
    ] {
        let cx = pos[0] + scenes.total_size_dip[0] * 0.5;
        frame.quad(
            DipRect::new(
                cx - 1.0,
                taskbar_top_y - gap_dip + 1.0,
                2.0,
                (gap_dip - 2.0).max(1.0),
            ),
            1.0,
            Paint::Solid(tick_color),
        );
    }
    let taskbar_label_r = DipRect::new(
        taskbar_rect.x + skin.spacing.md_dip,
        taskbar_rect.y + (taskbar_rect.h - 18.0) * 0.5,
        taskbar_rect.w - skin.spacing.md_dip * 2.0,
        18.0,
    );
    frame.text_spec(TextSpec {
        text: &taskbar_caption,
        bounds: taskbar_label_r,
        size_dip: skin.typography.size_dip(TextSize::PopoverCaption),
        line_height_dip: Some(18.0),
        color: if skin.high_contrast {
            skin.colors.foreground
        } else {
            skin.colors.muted_foreground
        },
        weight: skin.typography.weights.medium,
        family: FontFamily::Named(&skin.typography.sans_family),
        align: TextAlign::Center,
    });

    let filename = format!("overlay-compact-audio-{suffix}.png");
    let mut report = DebugReport::new(
        "overlay-export",
        &filename,
        EXPORT_DPI,
        [sheet_w, sheet_h],
        canvas_px(sheet_w, sheet_h),
    );
    let family = FontFamily::Named(&skin.typography.sans_family);
    let caption_size = skin.typography.size_dip(TextSize::PopoverCaption);
    report.push_region(
        "heading",
        None,
        "text",
        DipRect::new(24.0, 14.0, sheet_w - 48.0, 20.0),
    );

    for (id, label_r, label_text, pos, scenes, devices) in [
        (
            "compact.output",
            out_label_r,
            out_label,
            out_pos,
            &out_scenes,
            Some(snapshot.output_devices.as_slice()),
        ),
        (
            "compact.input",
            in_label_r,
            in_label,
            in_pos,
            &in_scenes,
            Some(snapshot.input_devices.as_slice()),
        ),
        (
            "compact.volume",
            vol_label_r,
            vol_label,
            vol_pos,
            &vol_scenes,
            None,
        ),
    ] {
        report.push_text_region(
            format!("{id}.label"),
            None,
            "text",
            label_r,
            label_text,
            caption_size,
            skin.typography.weights.medium,
            family,
            label_r.w,
            fonts,
        );
        report.push_region(
            id,
            None,
            "panel",
            DipRect::new(
                pos[0],
                pos[1],
                scenes.total_size_dip[0],
                scenes.total_size_dip[1],
            ),
        );
        let header_id = format!("{id}.header");
        report.push_region(
            &header_id,
            Some(id),
            "header",
            scenes.header_scene.root_rect(),
        );
        if let Some(slider_r) = scenes.slider_hit_rect {
            report.push_region(
                format!("{id}.slider"),
                Some(&header_id),
                "control",
                slider_r,
            );
        }
        if let (Some(vp), Some(list_scene), Some(devs)) =
            (scenes.list_viewport, scenes.list_scene.as_ref(), devices)
        {
            let list_id = format!("{id}.list");
            report.push_region(&list_id, Some(id), "container", vp);
            for (hit, rect) in list_scene.hit_map().entries() {
                if let CompactHit::Device(idx) = *hit
                    && let Some(dev) = devs.get(idx)
                    && let Some(visible_r) = clip_rect(*rect, vp)
                {
                    push_wrapped_device_row_region(
                        &mut report,
                        format!("{list_id}.device.{idx}"),
                        &list_id,
                        visible_r,
                        dev,
                        2,
                        skin,
                        fonts,
                    );
                }
            }
        }
    }

    report.push_region("taskbar_strip", None, "reference", taskbar_rect);
    report.push_text_region(
        "taskbar_strip.label",
        Some("taskbar_strip"),
        "text",
        taskbar_label_r,
        &taskbar_caption,
        caption_size,
        skin.typography.weights.medium,
        family,
        taskbar_label_r.w,
        fonts,
    );

    render_and_save(
        directory, &filename, sheet_w, sheet_h, &frame, report, renderer, device, queue, fonts,
    )
}

#[allow(clippy::too_many_arguments)]
fn export_audio_control_sheet(
    directory: &Path,
    suffix: &str,
    skin: &Skin,
    wallpaper_cache: &mut WallpaperCache,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<(String, String), String> {
    let snapshot = sample_control_snapshot();
    let app_images: Vec<Option<Image>> = vec![None; snapshot.applications.len()];
    let icons = rasterize_audio_control_icons(skin, EXPORT_DPI, |id, px, color| {
        let svg = af_skin::resolve_icon_svg(skin.icon_pack, id, None);
        renderer
            .svg_tinted(device, queue, [px, px], svg.as_bytes(), color)
            .ok()
    });

    let collapsed_state = AudioControlDrawState::default();
    let expanded_state = AudioControlDrawState {
        expanded_app: Some(0),
        open_dropdown: Some(DropdownTarget::AppOutput(0)),
        dropdown_hovered: Some(2),
        ..Default::default()
    };

    let left_pos = [SHEET_MARGIN_X_DIP, 74.0];
    let left_scenes = solve_audio_control_layout(
        left_pos,
        &snapshot,
        &collapsed_state,
        &icons,
        &app_images,
        skin,
        fonts,
    );

    let right_pos = [
        left_pos[0] + left_scenes.total_size_dip[0] + SHEET_GAP_DIP,
        74.0,
    ];
    let right_scenes = solve_audio_control_layout(
        right_pos,
        &snapshot,
        &expanded_state,
        &icons,
        &app_images,
        skin,
        fonts,
    );

    let trigger_rect = right_scenes
        .combo_rects
        .iter()
        .find(|(t, _)| *t == DropdownTarget::AppOutput(0))
        .map(|(_, r)| *r)
        .ok_or_else(|| "missing AppOutput(0) combo rect in audio control export".to_owned())?;

    let dd_pos = [
        right_pos[0] + right_scenes.total_size_dip[0] + SHEET_GAP_DIP,
        trigger_rect.y,
    ];
    let dd_scenes = solve_dropdown_layout(
        dd_pos,
        trigger_rect.w,
        DropdownTarget::AppOutput(0),
        &snapshot,
        &expanded_state,
        skin,
        fonts,
    );

    let sheet_w = dd_pos[0] + dd_scenes.total_size_dip[0] + SHEET_MARGIN_X_DIP;
    let max_bottom = (left_pos[1] + left_scenes.total_size_dip[1])
        .max(right_pos[1] + right_scenes.total_size_dip[1])
        .max(dd_pos[1] + dd_scenes.total_size_dip[1]);
    let sheet_h = max_bottom + 28.0;
    let backdrop_active = !skin.high_contrast && skin.surface_card.is_glass();

    let heading = format!(
        "视频 3 · 托盘「音频控制」聚合弹窗（收起态 / 展开路由 + Acrylic 下拉子层 · {}）",
        skin.name_zh
    );
    let left_label = "收起态（静音徽标 / 当前媒体 72% / 系统声音）";
    let right_label = "展开态（应用输出与输入路由）";
    let dd_label = "下拉子层（跟随系统默认 + 输出设备）";

    let bg_image = cached_wallpaper(
        wallpaper_cache,
        renderer,
        device,
        queue,
        canvas_px(sheet_w, sheet_h),
        skin,
    )?;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    draw_wallpaper_canvas(&mut frame, sheet_w, sheet_h, bg_image, skin, &heading);

    let left_label_r = draw_sub_label(
        &mut frame,
        left_label,
        left_pos[0],
        left_pos[1] - SUB_LABEL_OFFSET_DIP,
        left_scenes.total_size_dip[0],
        skin,
    );
    let right_label_r = draw_sub_label(
        &mut frame,
        right_label,
        right_pos[0],
        right_pos[1] - SUB_LABEL_OFFSET_DIP,
        right_scenes.total_size_dip[0],
        skin,
    );
    let dd_label_r = draw_sub_label(
        &mut frame,
        dd_label,
        dd_pos[0],
        (dd_pos[1] - SUB_LABEL_OFFSET_DIP).max(52.0),
        dd_scenes.total_size_dip[0],
        skin,
    );

    draw_frosted_backdrop(
        &mut frame,
        DipRect::new(
            left_pos[0],
            left_pos[1],
            left_scenes.total_size_dip[0],
            left_scenes.total_size_dip[1],
        ),
        skin.radius.card_dip,
        skin,
        backdrop_active,
    );
    paint_audio_control_scenes(
        &mut frame,
        left_pos,
        &left_scenes,
        0.0,
        skin,
        backdrop_active,
        0.0,
    );

    draw_frosted_backdrop(
        &mut frame,
        DipRect::new(
            right_pos[0],
            right_pos[1],
            right_scenes.total_size_dip[0],
            right_scenes.total_size_dip[1],
        ),
        skin.radius.card_dip,
        skin,
        backdrop_active,
    );
    paint_audio_control_scenes(
        &mut frame,
        right_pos,
        &right_scenes,
        0.0,
        skin,
        backdrop_active,
        0.0,
    );

    // 连接线示意右侧浮动下拉子层归属于已打开的「输出设备」下拉触发器
    let conn_x0 = right_pos[0] + right_scenes.total_size_dip[0] + 2.0;
    let conn_x1 = dd_pos[0] - 2.0;
    let conn_y = trigger_rect.y + trigger_rect.h * 0.5;
    let conn_color = if skin.high_contrast {
        skin.colors.border_focused
    } else {
        with_alpha(skin.colors.primary, 192)
    };
    frame.quad(
        DipRect::new(conn_x0, conn_y - 1.0, (conn_x1 - conn_x0).max(1.0), 2.0),
        1.0,
        Paint::Solid(conn_color),
    );
    frame.ellipse(
        DipRect::new(conn_x1 - 5.0, conn_y - 3.5, 7.0, 7.0),
        Paint::Solid(conn_color),
    );

    draw_frosted_backdrop(
        &mut frame,
        DipRect::new(
            dd_pos[0],
            dd_pos[1],
            dd_scenes.total_size_dip[0],
            dd_scenes.total_size_dip[1],
        ),
        skin.radius.card_dip,
        skin,
        backdrop_active,
    );
    paint_dropdown_scenes(
        &mut frame,
        dd_pos,
        &dd_scenes,
        0.0,
        skin,
        backdrop_active,
        0.0,
    );

    let filename = format!("overlay-audio-control-{suffix}.png");
    let mut report = DebugReport::new(
        "overlay-export",
        &filename,
        EXPORT_DPI,
        [sheet_w, sheet_h],
        canvas_px(sheet_w, sheet_h),
    );
    let family = FontFamily::Named(&skin.typography.sans_family);
    let caption_size = skin.typography.size_dip(TextSize::PopoverCaption);
    report.push_region(
        "heading",
        None,
        "text",
        DipRect::new(24.0, 14.0, sheet_w - 48.0, 20.0),
    );

    for (id, label_r, label_text, pos, scenes) in [
        (
            "control.collapsed",
            left_label_r,
            left_label,
            left_pos,
            &left_scenes,
        ),
        (
            "control.expanded",
            right_label_r,
            right_label,
            right_pos,
            &right_scenes,
        ),
    ] {
        report.push_text_region(
            format!("{id}.label"),
            None,
            "text",
            label_r,
            label_text,
            caption_size,
            skin.typography.weights.medium,
            family,
            label_r.w,
            fonts,
        );
        report.push_region(
            id,
            None,
            "panel",
            DipRect::new(
                pos[0],
                pos[1],
                scenes.total_size_dip[0],
                scenes.total_size_dip[1],
            ),
        );
        let header_id = format!("{id}.header");
        report.push_region(
            &header_id,
            Some(id),
            "header",
            scenes.header_scene.root_rect(),
        );
        for (idx, (hit, rect)) in scenes.header_scene.hit_map().entries().iter().enumerate() {
            report.push_region(
                format!("{header_id}.{idx}.{hit:?}"),
                Some(&header_id),
                "control",
                *rect,
            );
        }
        let apps_id = format!("{id}.apps");
        report.push_region(&apps_id, Some(id), "container", scenes.apps_viewport);
        for (idx, (hit, rect)) in scenes.apps_scene.hit_map().entries().iter().enumerate() {
            if let Some(visible_r) = clip_rect(*rect, scenes.apps_viewport) {
                report.push_region(
                    format!("{apps_id}.{idx}.{hit:?}"),
                    Some(&apps_id),
                    "control",
                    visible_r,
                );
            }
        }
    }

    report.push_text_region(
        "control.dropdown.label",
        None,
        "text",
        dd_label_r,
        dd_label,
        caption_size,
        skin.typography.weights.medium,
        family,
        dd_label_r.w,
        fonts,
    );
    let dd_id = "control.dropdown";
    report.push_region(
        dd_id,
        None,
        "panel",
        DipRect::new(
            dd_pos[0],
            dd_pos[1],
            dd_scenes.total_size_dip[0],
            dd_scenes.total_size_dip[1],
        ),
    );
    let dd_list_id = "control.dropdown.list";
    report.push_region(
        dd_list_id,
        Some(dd_id),
        "container",
        dd_scenes.list_viewport,
    );
    for (hit, rect) in dd_scenes.list_scene.hit_map().entries() {
        if let Some(visible_r) = clip_rect(*rect, dd_scenes.list_viewport) {
            let opt_idx = hit.0;
            if opt_idx == 0 {
                let row_label = dd_scenes
                    .options
                    .get(opt_idx)
                    .map(|(_, s)| s.as_str())
                    .unwrap_or("跟随系统默认");
                let bar_w = skin.controls.popover_accent_bar_width_dip;
                let pad_x = skin.controls.popover_item_padding_x_dip;
                let inner_left_pad =
                    (pad_x - bar_w - skin.spacing.xxs_dip).max(skin.spacing.xs_dip);
                let avail_w =
                    (visible_r.w - skin.spacing.xxs_dip - bar_w - inner_left_pad - pad_x).max(1.0);
                report.push_text_region(
                    format!("{dd_list_id}.option.{opt_idx}"),
                    Some(dd_list_id),
                    "option",
                    visible_r,
                    row_label,
                    skin.typography.size_dip(TextSize::PopoverBody),
                    skin.typography.weights.medium,
                    family,
                    avail_w,
                    fonts,
                );
            } else if let Some(dev) = snapshot.output_devices.get(opt_idx - 1) {
                push_wrapped_device_row_region(
                    &mut report,
                    format!("{dd_list_id}.option.{opt_idx}"),
                    dd_list_id,
                    visible_r,
                    dev,
                    2,
                    skin,
                    fonts,
                );
            } else {
                report.push_region(
                    format!("{dd_list_id}.option.{opt_idx}"),
                    Some(dd_list_id),
                    "option",
                    visible_r,
                );
            }
        }
    }

    render_and_save(
        directory, &filename, sheet_w, sheet_h, &frame, report, renderer, device, queue, fonts,
    )
}

#[allow(clippy::too_many_arguments)]
fn push_menu_report_regions(
    report: &mut DebugReport,
    menu_id: &str,
    origin: [f32; 2],
    scene_rect: DipRect,
    layout: &MenuLayout,
    items: &[MenuItemModel],
    allow_overlap: bool,
    skin: &Skin,
    fonts: &mut FontSystem,
) {
    if allow_overlap {
        report.push_region_allow_overlap(menu_id, None, "menu", scene_rect);
    } else {
        report.push_region(menu_id, None, "menu", scene_rect);
    }
    let font_size = skin.typography.size_dip(TextSize::PopoverBody);
    let family = FontFamily::Named(&skin.typography.sans_family);
    let row_overhead = skin.spacing.xxs_dip
        + skin.controls.popover_accent_bar_width_dip
        + skin.controls.popover_icon_dip * 2.0
        + skin.spacing.xs_dip * 4.0;
    for row in &layout.rows {
        let row_id = format!("{menu_id}.row.{}", row.index);
        let row_rect = shift_rect(origin, row.rect);
        let meta = items.get(row.index).and_then(|item| match item {
            MenuItemModel::Command { label, checked, .. } => Some((
                label.as_str(),
                if *checked {
                    skin.typography.weights.medium
                } else {
                    skin.typography.weights.regular
                },
            )),
            MenuItemModel::Submenu { label, .. } | MenuItemModel::Disabled { label, .. } => {
                Some((label.as_str(), skin.typography.weights.regular))
            }
            MenuItemModel::Separator => None,
        });
        if let Some((text, weight)) = meta {
            let avail_w = (row.rect.w - row_overhead).max(0.0);
            report.push_text_region(
                row_id,
                Some(menu_id),
                "menu_row",
                row_rect,
                text,
                font_size,
                weight,
                family,
                avail_w,
                fonts,
            );
        } else {
            report.push_region(row_id, Some(menu_id), "separator", row_rect);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn export_menu_sheet(
    directory: &Path,
    suffix: &str,
    skin: &Skin,
    wallpaper_cache: &mut WallpaperCache,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<(String, String), String> {
    let root_items = vec![
        MenuItemModel::Submenu {
            label: "切换媒体来源".into(),
            icon: Some(IconId::Layers),
        },
        MenuItemModel::Submenu {
            label: "快速启动".into(),
            icon: Some(IconId::QuickLaunch),
        },
        MenuItemModel::Separator,
        MenuItemModel::Command {
            label: "重载任务栏宿主".into(),
            icon: Some(IconId::Repeat),
            checked: false,
        },
        MenuItemModel::Command {
            label: "设置".into(),
            icon: Some(IconId::Settings),
            checked: false,
        },
        MenuItemModel::Disabled {
            label: "脱敏日志，上限 20 MiB".into(),
            icon: None,
        },
        MenuItemModel::Separator,
        MenuItemModel::Command {
            label: "退出".into(),
            icon: Some(IconId::Close),
            checked: false,
        },
    ];
    let sub_items = vec![
        MenuItemModel::Command {
            label: "夜航星辰 · 网易云音乐".into(),
            icon: None,
            checked: true,
        },
        MenuItemModel::Command {
            label: "Starlight · Spotify".into(),
            icon: None,
            checked: false,
        },
        MenuItemModel::Command {
            label: "Bilibili · Microsoft Edge".into(),
            icon: None,
            checked: false,
        },
    ];

    let root_layout = MenuLayout::compute(&root_items, skin, fonts);
    let sub_layout = MenuLayout::compute(&sub_items, skin, fonts);

    let sheet_w = (root_layout.width_dip + sub_layout.width_dip + 72.0).max(560.0);
    let sheet_h = (root_layout.height_dip + 84.0).max(340.0);
    let backdrop_active = !skin.high_contrast && skin.surface_card.is_glass();

    let root_icons =
        rasterize_menu_icons(&root_items, Some(0), skin, EXPORT_DPI, |id, px, color| {
            let svg = af_skin::resolve_icon_svg(skin.icon_pack, id, None);
            renderer
                .svg_tinted(device, queue, [px, px], svg.as_bytes(), color)
                .ok()
        });
    let sub_icons = rasterize_menu_icons(&sub_items, Some(0), skin, EXPORT_DPI, |id, px, color| {
        let svg = af_skin::resolve_icon_svg(skin.icon_pack, id, None);
        renderer
            .svg_tinted(device, queue, [px, px], svg.as_bytes(), color)
            .ok()
    });

    let root_pos = [28.0, 52.0];
    let sub_pos = [
        root_pos[0] + root_layout.width_dip - 4.0,
        root_pos[1] + root_layout.rows[0].rect.y - 4.0,
    ];

    let root_scene = build_menu_scene(
        root_pos,
        &root_items,
        &root_icons,
        Some(0),
        Some(0),
        root_layout.width_dip,
        skin,
        fonts,
    );
    let sub_scene = build_menu_scene(
        sub_pos,
        &sub_items,
        &sub_icons,
        Some(0),
        None,
        sub_layout.width_dip,
        skin,
        fonts,
    );

    let heading = format!(
        "声明式 Acrylic 菜单与悬停子菜单（af_widgets::ui · {}）",
        skin.name_zh
    );
    let bg_image = cached_wallpaper(
        wallpaper_cache,
        renderer,
        device,
        queue,
        canvas_px(sheet_w, sheet_h),
        skin,
    )?;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    draw_wallpaper_canvas(&mut frame, sheet_w, sheet_h, bg_image, skin, &heading);

    draw_frosted_backdrop(
        &mut frame,
        root_scene.root_rect(),
        skin.radius.card_dip,
        skin,
        backdrop_active,
    );
    draw_menu_into(&mut frame, &root_scene, skin, backdrop_active, 0.0);

    draw_frosted_backdrop(
        &mut frame,
        sub_scene.root_rect(),
        skin.radius.card_dip,
        skin,
        backdrop_active,
    );
    draw_menu_into(&mut frame, &sub_scene, skin, backdrop_active, 0.0);

    let filename = format!("overlay-menu-{suffix}.png");
    let mut report = DebugReport::new(
        "overlay-export",
        &filename,
        EXPORT_DPI,
        [sheet_w, sheet_h],
        canvas_px(sheet_w, sheet_h),
    );
    report.push_region(
        "heading",
        None,
        "text",
        DipRect::new(24.0, 14.0, sheet_w - 48.0, 20.0),
    );
    push_menu_report_regions(
        &mut report,
        "menu.root",
        root_pos,
        root_scene.root_rect(),
        &root_layout,
        &root_items,
        false,
        skin,
        fonts,
    );
    push_menu_report_regions(
        &mut report,
        "menu.submenu",
        sub_pos,
        sub_scene.root_rect(),
        &sub_layout,
        &sub_items,
        true,
        skin,
        fonts,
    );
    render_and_save(
        directory, &filename, sheet_w, sheet_h, &frame, report, renderer, device, queue, fonts,
    )
}

#[allow(clippy::too_many_arguments)]
fn export_track_toast_sheet(
    directory: &Path,
    suffix: &str,
    skin: &Skin,
    cover: Option<&Image>,
    wallpaper_cache: &mut WallpaperCache,
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    fonts: &mut FontSystem,
) -> Result<(String, String), String> {
    let layout = TrackToastLayout::compute_for_skin(skin);
    let content_a = TrackToastContent {
        title: "夜航星辰".into(),
        artist: "林澈 · 午夜漫游".into(),
        source_label: "网易云音乐".into(),
        icon_override: None,
        timer_actions: None,
    };
    let content_b = TrackToastContent {
        title: "Starlight Reverie (Live)".into(),
        artist: "Aoi & The Horizon".into(),
        source_label: "Apple Music".into(),
        icon_override: None,
        timer_actions: None,
    };

    let sheet_w = layout.width_dip * 2.0 + 76.0;
    let sheet_h = layout.height_dip + 220.0;
    let backdrop_active = !skin.high_contrast && skin.surface_card.is_glass();
    let radius = skin.radius.card_dip;

    let export_scale = EXPORT_DPI as f32 / 96.0;
    let note_px = (layout.cover_rect.w.min(layout.cover_rect.h) * 0.48 * export_scale)
        .round()
        .clamp(16.0, 96.0) as u32;
    let note_svg = af_skin::resolve_icon_svg(skin.icon_pack, IconId::MusicNote, None);
    let placeholder_icon = renderer
        .svg_tinted(
            device,
            queue,
            [note_px, note_px],
            note_svg.as_bytes(),
            skin.colors.muted_foreground,
        )
        .ok();

    let heading = format!(
        "切歌灵动通知（常规 / 悬停保活 / 6 锚点示意 · {}）",
        skin.name_zh
    );
    let bg_image = cached_wallpaper(
        wallpaper_cache,
        renderer,
        device,
        queue,
        canvas_px(sheet_w, sheet_h),
        skin,
    )?;
    let mut frame = Frame::new(EXPORT_DPI, Duration::ZERO);
    draw_wallpaper_canvas(&mut frame, sheet_w, sheet_h, bg_image, skin, &heading);

    let pos_a = [26.0, 52.0];
    let pos_b = [pos_a[0] + layout.width_dip + 24.0, 52.0];

    draw_frosted_backdrop(
        &mut frame,
        DipRect::new(pos_a[0], pos_a[1], layout.width_dip, layout.height_dip),
        radius,
        skin,
        backdrop_active,
    );
    draw_track_toast_into(
        &mut frame,
        pos_a,
        &layout,
        &content_a,
        cover,
        placeholder_icon.as_ref(),
        false,
        skin,
        backdrop_active,
        0.0,
    );

    draw_frosted_backdrop(
        &mut frame,
        DipRect::new(pos_b[0], pos_b[1], layout.width_dip, layout.height_dip),
        radius,
        skin,
        backdrop_active,
    );
    draw_track_toast_into(
        &mut frame,
        pos_b,
        &layout,
        &content_b,
        cover,
        placeholder_icon.as_ref(),
        true,
        skin,
        backdrop_active,
        0.0,
    );

    // 底部 6 锚点屏幕定位示意图
    let screen_y = pos_a[1] + layout.height_dip + 24.0;
    let screen_r = DipRect::new(26.0, screen_y, sheet_w - 52.0, 118.0);
    let screen_fill = if skin.high_contrast {
        skin.colors.surface
    } else {
        with_alpha(skin.colors.surface, if skin.is_dark { 112 } else { 148 })
    };
    frame.quad(screen_r, 8.0, Paint::Solid(screen_fill));
    frame.quad(
        screen_r,
        8.0,
        Paint::Outline {
            color: skin.colors.border,
            width_dip: skin.radius.border_width_dip,
        },
    );
    let family = FontFamily::Named(&skin.typography.sans_family);
    let pill_w = 108.0;
    let pill_h = 26.0;
    let pad = 12.0;
    for anchor in Anchor::ALL {
        let (x, y, label) = match anchor {
            Anchor::TopLeft => (screen_r.x + pad, screen_r.y + pad, "TopLeft"),
            Anchor::TopCenter => (
                screen_r.x + (screen_r.w - pill_w) * 0.5,
                screen_r.y + pad,
                "TopCenter ★",
            ),
            Anchor::TopRight => (
                screen_r.x + screen_r.w - pad - pill_w,
                screen_r.y + pad,
                "TopRight",
            ),
            Anchor::BottomLeft => (
                screen_r.x + pad,
                screen_r.y + screen_r.h - pad - pill_h,
                "BottomLeft",
            ),
            Anchor::BottomCenter => (
                screen_r.x + (screen_r.w - pill_w) * 0.5,
                screen_r.y + screen_r.h - pad - pill_h,
                "BottomCenter",
            ),
            Anchor::BottomRight => (
                screen_r.x + screen_r.w - pad - pill_w,
                screen_r.y + screen_r.h - pad - pill_h,
                "BottomRight",
            ),
        };
        let r = DipRect::new(x, y, pill_w, pill_h);
        let is_default = anchor == Anchor::TopCenter;
        let fill = if is_default {
            skin.colors.primary
        } else if skin.high_contrast {
            skin.colors.background
        } else {
            with_alpha(skin.colors.popover, 190)
        };
        frame.quad(r, skin.radius.md_dip, Paint::Solid(fill));
        frame.quad(
            r,
            skin.radius.md_dip,
            Paint::Outline {
                color: if is_default {
                    skin.colors.primary
                } else {
                    skin.colors.border
                },
                width_dip: skin.radius.border_width_dip,
            },
        );
        frame.text_spec(TextSpec {
            text: label,
            bounds: DipRect::new(r.x + 4.0, r.y + 5.0, r.w - 8.0, 16.0),
            size_dip: skin.typography.size_dip(TextSize::PopoverCaption),
            line_height_dip: Some(16.0),
            color: if is_default {
                skin.colors.primary_foreground
            } else {
                skin.colors.popover_foreground
            },
            weight: if is_default {
                skin.typography.weights.semibold
            } else {
                skin.typography.weights.regular
            },
            family,
            align: TextAlign::Center,
        });
    }

    let filename = format!("overlay-track-toast-{suffix}.png");
    let mut report = DebugReport::new(
        "overlay-export",
        &filename,
        EXPORT_DPI,
        [sheet_w, sheet_h],
        canvas_px(sheet_w, sheet_h),
    );
    report.push_region(
        "heading",
        None,
        "text",
        DipRect::new(24.0, 14.0, sheet_w - 48.0, 20.0),
    );
    for (toast_id, origin, content) in [
        ("toast.normal", pos_a, &content_a),
        ("toast.hovered", pos_b, &content_b),
    ] {
        report.push_region(
            toast_id,
            None,
            "toast",
            DipRect::new(origin[0], origin[1], layout.width_dip, layout.height_dip),
        );
        report.push_region(
            format!("{toast_id}.cover"),
            Some(toast_id),
            "image",
            shift_rect(origin, layout.cover_rect),
        );
        report.push_region(
            format!("{toast_id}.badge"),
            Some(toast_id),
            "badge",
            shift_rect(origin, layout.badge_rect),
        );
        let title_r = shift_rect(origin, layout.title_rect);
        report.push_text_region(
            format!("{toast_id}.title"),
            Some(toast_id),
            "text",
            title_r,
            &content.title,
            skin.typography.size_dip(TextSize::PopoverTitle),
            skin.typography.weights.semibold,
            family,
            title_r.w,
            fonts,
        );
        let artist_r = shift_rect(origin, layout.artist_rect);
        report.push_text_region(
            format!("{toast_id}.artist"),
            Some(toast_id),
            "text",
            artist_r,
            &content.artist,
            skin.typography.size_dip(TextSize::PopoverCaption),
            skin.typography.weights.regular,
            family,
            artist_r.w,
            fonts,
        );
    }
    report.push_region("anchor_preview", None, "container", screen_r);
    for anchor in Anchor::ALL {
        let (x, y, id_suffix) = match anchor {
            Anchor::TopLeft => (screen_r.x + pad, screen_r.y + pad, "top_left"),
            Anchor::TopCenter => (
                screen_r.x + (screen_r.w - pill_w) * 0.5,
                screen_r.y + pad,
                "top_center",
            ),
            Anchor::TopRight => (
                screen_r.x + screen_r.w - pad - pill_w,
                screen_r.y + pad,
                "top_right",
            ),
            Anchor::BottomLeft => (
                screen_r.x + pad,
                screen_r.y + screen_r.h - pad - pill_h,
                "bottom_left",
            ),
            Anchor::BottomCenter => (
                screen_r.x + (screen_r.w - pill_w) * 0.5,
                screen_r.y + screen_r.h - pad - pill_h,
                "bottom_center",
            ),
            Anchor::BottomRight => (
                screen_r.x + screen_r.w - pad - pill_w,
                screen_r.y + screen_r.h - pad - pill_h,
                "bottom_right",
            ),
        };
        report.push_region(
            format!("anchor.{id_suffix}"),
            Some("anchor_preview"),
            "pill",
            DipRect::new(x, y, pill_w, pill_h),
        );
    }
    render_and_save(
        directory, &filename, sheet_w, sheet_h, &frame, report, renderer, device, queue, fonts,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_export_args_accepts_directory_and_rejects_flags() {
        assert_eq!(
            parse_export_args(&[".local/wave3-preview".into()]).unwrap(),
            ".local/wave3-preview"
        );
        assert!(parse_export_args(&[]).is_err());
        assert!(parse_export_args(&["--help".into()]).is_err());
        assert!(parse_export_args(&["a".into(), "b".into()]).is_err());
    }
}
