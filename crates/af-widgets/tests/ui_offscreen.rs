//! `af-widgets::ui` 布局、命中分发与 144 DPI 离屏渲染自检。
//!
//! 设环境变量 `AF_UI_EXPORT_DIR=<dir>` 时，将渲染结果去预乘后导出 PNG 供视觉核对。

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use af_render::{Frame, Renderer, offscreen};
use af_skin::{BuiltinSkinId, IconId, Skin, builtin_icon_svg};
use af_widgets::ui::examples::{
    AppVolumeRow, AudioDeviceRow, AudioPopoverHit, AudioPopoverIcons, AudioPopoverState,
    HoverBarHit, HoverBarIcons, HoverBarState, audio_popover_card, hover_control_bar,
    tooltip_bubble,
};
use af_widgets::ui::{HitEvent, LayoutBounds, PointerInput};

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

fn load_icon(
    renderer: &Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    skin: &Skin,
    id: IconId,
    size_px: u32,
    tint: [u8; 4],
) -> af_render::Image {
    let svg = builtin_icon_svg(skin.icon_pack, id);
    renderer
        .svg_tinted(device, queue, [size_px, size_px], svg.as_bytes(), tint)
        .expect("rasterize icon svg")
}

fn sample_popover_state(expanded: bool) -> AudioPopoverState {
    AudioPopoverState {
        active_tab: 0,
        hovered: Some(AudioPopoverHit::Device(1)),
        advanced_expanded: expanded,
        devices: vec![
            AudioDeviceRow {
                name: "WH-1000XM5 无线降噪耳机".into(),
                subtitle: "蓝牙立体声 · 当前默认输出".into(),
                is_default: true,
                battery_percent: Some(82),
            },
            AudioDeviceRow {
                name: "Studio Display Speakers (USB Audio 2.0 超长设备名防溢出测试)".into(),
                subtitle: "扬声器 · 48 kHz / 24-bit".into(),
                is_default: false,
                battery_percent: Some(100),
            },
            AudioDeviceRow {
                name: "Realtek(R) Audio 扬声器".into(),
                subtitle: "板载模拟输出".into(),
                is_default: false,
                battery_percent: None,
            },
        ],
        apps: vec![
            AppVolumeRow {
                name: "网易云音乐".into(),
                volume_percent: 72,
                muted: false,
            },
            AppVolumeRow {
                name: "Microsoft Edge 浏览器".into(),
                volume_percent: 38,
                muted: true,
            },
        ],
    }
}

#[test]
fn hover_control_bar_layout_and_hit_dispatch_are_exact() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let state = HoverBarState {
        playing: true,
        hovered: Some(HoverBarHit::PlayPause),
        active_panel: Some(HoverBarHit::OutputDevice),
    };
    let scene = hover_control_bar(&state, &HoverBarIcons::default(), &skin).layout(
        &mut fonts,
        &skin,
        LayoutBounds::auto(),
    );
    let hits = scene.hit_map();
    assert_eq!(hits.len(), 7);

    let ordered = [
        HoverBarHit::Previous,
        HoverBarHit::PlayPause,
        HoverBarHit::Next,
        HoverBarHit::OutputDevice,
        HoverBarHit::AppVolume,
        HoverBarHit::Queue,
        HoverBarHit::FullPanel,
    ];

    let mut prev_right = -1.0_f32;
    let mut expected_y = None;
    let mut expected_h = None;
    for id in ordered {
        let rect = hits.rect_of(&id).expect("button hit rect");
        assert_eq!(rect.w, skin.controls.toolbar_button_dip);
        assert_eq!(rect.h, skin.controls.toolbar_button_dip);
        assert!(
            rect.x >= prev_right,
            "{id:?} overlapped previous button: {} < {prev_right}",
            rect.x
        );
        prev_right = rect.x + rect.w;
        assert_eq!(*expected_y.get_or_insert(rect.y), rect.y);
        assert_eq!(*expected_h.get_or_insert(rect.h), rect.h);

        let center = [rect.x + rect.w * 0.5, rect.y + rect.h * 0.5];
        assert_eq!(hits.hit_test(center), Some(id));
        assert_eq!(
            hits.dispatch(PointerInput::Move(center)),
            Some(HitEvent::Hover { id, pos: center })
        );
        assert_eq!(
            hits.dispatch(PointerInput::LeftUp(center)),
            Some(HitEvent::Click { id, pos: center })
        );
        assert_eq!(
            hits.dispatch(PointerInput::Wheel {
                pos: center,
                delta: 120.0,
            }),
            Some(HitEvent::Wheel {
                id,
                pos: center,
                delta: 120.0,
            })
        );
    }

    assert_eq!(hits.hit_test([-4.0, -4.0]), None);
    let root = scene.root_rect();
    assert!(root.w > 7.0 * skin.controls.toolbar_button_dip);
    assert!(root.h >= skin.controls.toolbar_button_dip);
}

#[test]
fn audio_popover_card_collapses_expands_and_handles_long_cjk_names() {
    let mut fonts = af_render::new_font_system();

    for skin in Skin::builtins() {
        let collapsed = audio_popover_card(
            &sample_popover_state(false),
            &AudioPopoverIcons::default(),
            &skin,
        )
        .layout(
            &mut fonts,
            &skin,
            LayoutBounds::width_auto_height(skin.controls.popover_width_dip),
        );
        let expanded = audio_popover_card(
            &sample_popover_state(true),
            &AudioPopoverIcons::default(),
            &skin,
        )
        .layout(
            &mut fonts,
            &skin,
            LayoutBounds::width_auto_height(skin.controls.popover_width_dip),
        );

        assert_eq!(collapsed.root_rect().w, skin.controls.popover_width_dip);
        assert_eq!(expanded.root_rect().w, skin.controls.popover_width_dip);
        assert!(
            expanded.root_rect().h > collapsed.root_rect().h + 60.0,
            "expanded popover should be taller than collapsed: {} vs {}",
            expanded.root_rect().h,
            collapsed.root_rect().h
        );

        // 折叠态不含滑块/静音热区，展开态全部出现且严格落在卡片宽度内。
        assert!(
            collapsed
                .hit_map()
                .rect_of(&AudioPopoverHit::AppSlider(0))
                .is_none()
        );
        assert!(
            collapsed
                .hit_map()
                .rect_of(&AudioPopoverHit::AppMute(0))
                .is_none()
        );
        for idx in 0..2 {
            let mute = expanded
                .hit_map()
                .rect_of(&AudioPopoverHit::AppMute(idx))
                .expect("app mute rect");
            let slider = expanded
                .hit_map()
                .rect_of(&AudioPopoverHit::AppSlider(idx))
                .expect("app slider rect");
            assert!(mute.x + mute.w <= slider.x);
            assert!(slider.x + slider.w <= expanded.root_rect().w);
        }

        // 顶部三个标签页严格无重叠且位于同一水平行。
        let t0 = expanded
            .hit_map()
            .rect_of(&AudioPopoverHit::TabOutput)
            .expect("tab 0");
        let t1 = expanded
            .hit_map()
            .rect_of(&AudioPopoverHit::TabInput)
            .expect("tab 1");
        let t2 = expanded
            .hit_map()
            .rect_of(&AudioPopoverHit::TabApps)
            .expect("tab 2");
        assert!(t0.x + t0.w <= t1.x && t1.x + t1.w <= t2.x);
        assert_eq!(t0.y, t1.y);
        assert_eq!(t1.y, t2.y);

        // 全部设备行严格位于卡片边界内。
        let d0 = expanded
            .hit_map()
            .rect_of(&AudioPopoverHit::Device(0))
            .expect("device 0");
        let d1 = expanded
            .hit_map()
            .rect_of(&AudioPopoverHit::Device(1))
            .expect("device 1");
        assert!(d0.y + d0.h <= d1.y);
        assert!(d1.x + d1.w <= expanded.root_rect().w);
    }
}

#[test]
fn tooltip_bubble_autosizes_and_wraps_long_text() {
    let mut fonts = af_render::new_font_system();
    let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);

    let short_scene =
        tooltip_bubble("主音量 68%", &skin).layout(&mut fonts, &skin, LayoutBounds::auto());
    let long_scene = tooltip_bubble(
        "主音量 68% · 正在播放《午夜航线》—— 这是一段用于验证提示气泡最大宽度限制和中文自动换行排版行为的长文案说明",
        &skin,
    )
    .layout(&mut fonts, &skin, LayoutBounds::auto());

    assert!(short_scene.root_rect().w < skin.controls.tooltip_max_width_dip);
    assert!(short_scene.root_rect().h >= skin.controls.tooltip_min_height_dip);
    assert!(long_scene.root_rect().w <= skin.controls.tooltip_max_width_dip + 0.5);
    assert!(
        long_scene.root_rect().h > short_scene.root_rect().h + 10.0,
        "long tooltip should wrap onto multiple lines: {} vs {}",
        long_scene.root_rect().h,
        short_scene.root_rect().h
    );
}

#[test]
fn golden_examples_render_offscreen_and_optionally_export_png() {
    const DPI: u32 = 144;
    const SCALE: f32 = DPI as f32 / 96.0;
    let export_dir = std::env::var_os("AF_UI_EXPORT_DIR").map(PathBuf::from);
    if let Some(dir) = &export_dir {
        fs::create_dir_all(dir).expect("create AF_UI_EXPORT_DIR");
    }

    let (device, queue) = headless_device();
    let mut renderer = Renderer::new(&device, &queue, offscreen::FORMAT).expect("renderer");
    let mut fonts = af_render::new_font_system();

    let render_scene = |renderer: &mut Renderer,
                        fonts: &mut af_render::FontSystem,
                        name: &str,
                        frame: &Frame<'_>,
                        scene_size: [f32; 2]| {
        let w_px = (scene_size[0] * SCALE).ceil().max(1.0) as u32;
        let h_px = (scene_size[1] * SCALE).ceil().max(1.0) as u32;
        let target = offscreen::try_target(&device, [w_px, h_px]).expect("offscreen target");
        let enc = renderer
            .encode(&device, &queue, &target, frame, fonts)
            .expect("encode scene");
        let mut rgba = offscreen::read(&device, &queue, &target, enc).expect("read target");

        let mut opaque_pixels = 0usize;
        for &px in rgba.as_chunks::<4>().0 {
            let [r, g, b, a] = px;
            assert!(
                r <= a && g <= a && b <= a,
                "{name}: premultiplied invariant violated: {px:?}"
            );
            if a > 200 {
                opaque_pixels += 1;
            }
        }
        assert!(
            opaque_pixels > 100,
            "{name}: expected non-empty rendered pixels, got {opaque_pixels}"
        );

        if let Some(dir) = &export_dir {
            offscreen::unpremultiply(&mut rgba);
            image::save_buffer(
                dir.join(format!("{name}.png")),
                &rgba,
                w_px,
                h_px,
                image::ColorType::Rgba8,
            )
            .expect("save png");
        }
    };

    let make_hover_icons = |skin: &Skin, renderer: &Renderer| -> HoverBarIcons {
        let px = (skin.controls.toolbar_icon_dip * SCALE).round().max(16.0) as u32;
        let fg = skin.colors.foreground;
        let ac = skin.colors.accent;
        HoverBarIcons {
            previous: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::Previous,
                px,
                fg,
            )),
            play: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::Play,
                px,
                fg,
            )),
            pause: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::Pause,
                px,
                fg,
            )),
            next: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::Next,
                px,
                fg,
            )),
            output_device: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::OutputDevice,
                px,
                ac,
            )),
            app_volume: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::AppVolume,
                px,
                fg,
            )),
            queue: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::Queue,
                px,
                fg,
            )),
            full_panel: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::FullPanel,
                px,
                fg,
            )),
        }
    };

    let make_popover_icons = |skin: &Skin, renderer: &Renderer| -> AudioPopoverIcons {
        let px = (skin.controls.popover_icon_dip * SCALE).round().max(16.0) as u32;
        AudioPopoverIcons {
            output_device: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::OutputDevice,
                px,
                skin.colors.foreground,
            )),
            volume_high: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::VolumeHigh,
                px,
                skin.colors.foreground,
            )),
            volume_mute: Some(load_icon(
                renderer,
                &device,
                &queue,
                skin,
                IconId::VolumeMute,
                px,
                skin.colors.danger,
            )),
        }
    };

    // 1. 悬停控制条（深色 + 浅色）
    let hover_state = HoverBarState {
        playing: true,
        hovered: Some(HoverBarHit::PlayPause),
        active_panel: Some(HoverBarHit::OutputDevice),
    };
    for (suffix, skin_id) in [
        ("hover-bar-dark", BuiltinSkinId::DarkFrosted),
        ("hover-bar-light", BuiltinSkinId::LightMinimal),
    ] {
        let skin = Skin::builtin(skin_id);
        let icons = make_hover_icons(&skin, &renderer);
        let scene = hover_control_bar(&hover_state, &icons, &skin).layout(
            &mut fonts,
            &skin,
            LayoutBounds::auto(),
        );
        let mut frame = Frame::new(DPI, Duration::ZERO);
        scene.paint(&mut frame, &skin);
        render_scene(&mut renderer, &mut fonts, suffix, &frame, scene.size());
    }

    // 2. 轻量弹窗卡片（折叠深色 / 展开深色 / 展开浅色 / 高对比度）
    for (name, skin_id, expanded) in [
        ("popover-collapsed-dark", BuiltinSkinId::DarkFrosted, false),
        ("popover-expanded-dark", BuiltinSkinId::DarkFrosted, true),
        ("popover-expanded-light", BuiltinSkinId::LightMinimal, true),
        ("popover-expanded-hc", BuiltinSkinId::HighContrast, true),
    ] {
        let skin = Skin::builtin(skin_id);
        let icons = make_popover_icons(&skin, &renderer);
        let scene = audio_popover_card(&sample_popover_state(expanded), &icons, &skin).layout(
            &mut fonts,
            &skin,
            LayoutBounds::width_auto_height(skin.controls.popover_width_dip),
        );
        let mut frame = Frame::new(DPI, Duration::ZERO);
        scene.paint(&mut frame, &skin);
        render_scene(&mut renderer, &mut fonts, name, &frame, scene.size());
    }

    // 3. 提示气泡（中文常规字重自检）
    let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
    let tip_scene = tooltip_bubble("主音量 68% · 正在播放 午夜航线", &dark).layout(
        &mut fonts,
        &dark,
        LayoutBounds::auto(),
    );
    let mut tip_frame = Frame::new(DPI, Duration::ZERO);
    tip_scene.paint(&mut tip_frame, &dark);
    render_scene(
        &mut renderer,
        &mut fonts,
        "tooltip-dark",
        &tip_frame,
        tip_scene.size(),
    );

    let wrap_scene = tooltip_bubble(
        "主音量 68% · 正在播放《午夜航线》—— 验证提示气泡最大宽度与中文自动换行排版效果",
        &dark,
    )
    .layout(&mut fonts, &dark, LayoutBounds::auto());
    let mut wrap_frame = Frame::new(DPI, Duration::ZERO);
    wrap_scene.paint(&mut wrap_frame, &dark);
    render_scene(
        &mut renderer,
        &mut fonts,
        "tooltip-wrap-dark",
        &wrap_frame,
        wrap_scene.size(),
    );
}
