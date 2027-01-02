use std::sync::Arc;

use super::*;

const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

const fn pt(x: i32, y: i32) -> POINT {
    POINT { x, y }
}

fn rects_overlap(a: DipRect, b: DipRect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

#[test]
fn anchored_rect_places_on_all_four_edges() {
    let bottom_work = rect(0, 0, 1920, 1032);
    let bottom_anchor = rect(500, 1032, 700, 1080);
    assert_eq!(
        compute_anchored_rect(bottom_anchor, 280, 40, 8, bottom_work, TaskbarEdge::Bottom),
        rect(460, 984, 740, 1024)
    );

    let top_work = rect(0, 48, 1920, 1080);
    let top_anchor = rect(500, 0, 700, 48);
    assert_eq!(
        compute_anchored_rect(top_anchor, 280, 40, 8, top_work, TaskbarEdge::Top),
        rect(460, 56, 740, 96)
    );

    let left_work = rect(60, 0, 1920, 1080);
    let left_anchor = rect(0, 400, 60, 600);
    assert_eq!(
        compute_anchored_rect(left_anchor, 44, 280, 8, left_work, TaskbarEdge::Left),
        rect(68, 360, 112, 640)
    );

    let right_work = rect(0, 0, 1860, 1080);
    let right_anchor = rect(1860, 400, 1920, 600);
    assert_eq!(
        compute_anchored_rect(right_anchor, 44, 280, 8, right_work, TaskbarEdge::Right),
        rect(1808, 360, 1852, 640)
    );
}

#[test]
fn anchored_rect_clamps_to_work_area_edges_and_oversized_popup() {
    let work = rect(0, 0, 1920, 1032);

    // 左边缘夹取
    assert_eq!(
        compute_anchored_rect(
            rect(10, 1032, 70, 1080),
            280,
            40,
            8,
            work,
            TaskbarEdge::Bottom
        ),
        rect(0, 984, 280, 1024)
    );
    // 右边缘夹取
    assert_eq!(
        compute_anchored_rect(
            rect(1850, 1032, 1910, 1080),
            280,
            40,
            8,
            work,
            TaskbarEdge::Bottom
        ),
        rect(1640, 984, 1920, 1024)
    );
    // 竖向贴顶夹取
    assert_eq!(
        compute_anchored_rect(
            rect(0, 10, 60, 50),
            44,
            280,
            8,
            rect(60, 0, 1920, 1080),
            TaskbarEdge::Left
        ),
        rect(68, 0, 112, 280)
    );
    // 竖向贴底夹取
    assert_eq!(
        compute_anchored_rect(
            rect(1860, 1020, 1920, 1070),
            44,
            280,
            8,
            rect(0, 0, 1860, 1080),
            TaskbarEdge::Right
        ),
        rect(1808, 800, 1852, 1080)
    );
    // 浮窗超过工作区尺寸时贴左上角且不崩溃
    assert_eq!(
        compute_anchored_rect(
            rect(20, 200, 120, 240),
            500,
            400,
            8,
            rect(10, 20, 310, 220),
            TaskbarEdge::Bottom
        ),
        rect(10, 20, 510, 420)
    );
    // 负间距与零尺寸安全兜底
    assert_eq!(
        compute_anchored_rect(rect(100, 100, 200, 140), 0, -5, -10, work, TaskbarEdge::Top),
        rect(150, 140, 151, 141)
    );
}

#[test]
fn anchored_rect_stays_centered_across_anchor_widths_and_clamps_to_work_area() {
    let bottom_work = rect(0, 0, 1920, 1032);
    let wide_anchor = rect(400, 1032, 900, 1080);

    // 宽媒体栏固定正上方居中，不随光标偏移
    assert_eq!(
        compute_anchored_rect(wide_anchor, 200, 44, 8, bottom_work, TaskbarEdge::Bottom),
        rect(550, 980, 750, 1024)
    );

    // 顶部任务栏固定正下方居中
    let top_work = rect(0, 48, 1920, 1080);
    let top_anchor = rect(400, 0, 900, 48);
    assert_eq!(
        compute_anchored_rect(top_anchor, 200, 44, 8, top_work, TaskbarEdge::Top),
        rect(550, 56, 750, 100)
    );

    // Left / Right 竖向任务栏固定内侧居中
    let left_work = rect(48, 0, 1920, 1080);
    let left_anchor = rect(0, 200, 48, 700);
    assert_eq!(
        compute_anchored_rect(left_anchor, 44, 200, 8, left_work, TaskbarEdge::Left),
        rect(56, 350, 100, 550)
    );
    let right_work = rect(0, 0, 1872, 1080);
    let right_anchor = rect(1872, 200, 1920, 700);
    assert_eq!(
        compute_anchored_rect(right_anchor, 44, 200, 8, right_work, TaskbarEdge::Right),
        rect(1820, 350, 1864, 550)
    );

    // 控制条宽于媒体栏时仍居中于媒体栏
    let narrow_anchor = rect(500, 1032, 660, 1080);
    assert_eq!(
        compute_anchored_rect(narrow_anchor, 300, 44, 8, bottom_work, TaskbarEdge::Bottom),
        rect(430, 980, 730, 1024)
    );

    // 锚定栏超出工作区时最终夹取在工作区内
    let edge_anchor = rect(1700, 1032, 2000, 1080);
    assert_eq!(
        compute_anchored_rect(edge_anchor, 200, 44, 8, bottom_work, TaskbarEdge::Bottom),
        rect(1720, 980, 1920, 1024)
    );
}

#[test]
fn resolve_adaptive_hover_skin_flips_contrast_and_preserves_high_contrast() {
    let dark = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    let light = Skin::builtin(af_skin::BuiltinSkinId::LightMinimal);

    // 深色主题落在浅色背景下：翻转前景墨色、保护光晕、描边并保留色相校准低对比强调色，保留排版与尺寸 Token。
    let adapted_on_light = resolve_adaptive_hover_skin(&dark, Some(true));
    assert!(!adapted_on_light.is_dark);
    assert_eq!(adapted_on_light.colors.foreground, light.colors.foreground);
    assert_eq!(adapted_on_light.colors.background, light.colors.background);
    assert_eq!(adapted_on_light.colors.border, light.colors.border);
    assert_eq!(
        adapted_on_light.colors.primary,
        adapted_on_light.colors.accent
    );
    assert_eq!(adapted_on_light.colors.ring, adapted_on_light.colors.accent);
    assert!(af_skin::contrast_ratio(adapted_on_light.colors.accent, light.colors.popover) >= 3.0);
    let base_hue = af_skin::Hct::from_rgba(dark.colors.accent).hue;
    let adapted_hue = af_skin::Hct::from_rgba(adapted_on_light.colors.accent).hue;
    let hue_diff = (base_hue - adapted_hue)
        .abs()
        .min(360.0 - (base_hue - adapted_hue).abs());
    assert!(
        hue_diff < 12.0,
        "expected hue preserved, got diff {hue_diff}"
    );
    assert_eq!(adapted_on_light.controls, dark.controls);
    assert_eq!(adapted_on_light.radius, dark.radius);
    assert_eq!(adapted_on_light.spacing, dark.spacing);
    assert_eq!(adapted_on_light.typography, dark.typography);
    assert_eq!(adapted_on_light.icon_pack, dark.icon_pack);
    assert_eq!(adapted_on_light.bloom, dark.bloom);

    // 浅色主题落在深色背景下：翻转回亮色墨色与深色光晕，保留用户色相并同步槽位。
    let adapted_on_dark = resolve_adaptive_hover_skin(&light, Some(false));
    assert!(adapted_on_dark.is_dark);
    assert_eq!(adapted_on_dark.colors.foreground, dark.colors.foreground);
    assert_eq!(adapted_on_dark.colors.background, dark.colors.background);
    assert_eq!(adapted_on_dark.colors.border, dark.colors.border);
    assert_eq!(
        adapted_on_dark.colors.primary,
        adapted_on_dark.colors.accent
    );
    assert_eq!(adapted_on_dark.colors.ring, adapted_on_dark.colors.accent);
    assert!(af_skin::contrast_ratio(adapted_on_dark.colors.accent, dark.colors.background) >= 3.0);
    assert_eq!(adapted_on_dark.controls, light.controls);
    assert_eq!(adapted_on_dark.typography, light.typography);

    // 无采样结果时沿用 base_skin 明暗互补逻辑。
    assert!(resolve_adaptive_hover_skin(&dark, None).is_dark);
    assert!(!resolve_adaptive_hover_skin(&light, None).is_dark);

    // 对比度 >= 4.5 的强调色予以保留。
    let mut readable_accent = dark.clone();
    readable_accent.colors.accent = [196, 42, 28, 255];
    let kept = resolve_adaptive_hover_skin(&readable_accent, Some(true));
    assert_eq!(kept.colors.accent, readable_accent.colors.accent);
    assert_eq!(
        &kept.colors.border_focused[..3],
        &readable_accent.colors.accent[..3]
    );

    // 高对比度原样透传。
    let hc = Skin::builtin(af_skin::BuiltinSkinId::HighContrast);
    for sample in [None, Some(true), Some(false)] {
        assert_eq!(resolve_adaptive_hover_skin(&hc, sample), hc);
    }
}

#[test]
fn hover_action_controls_have_mandatory_tips_and_wheel_bindings() {
    let skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    for show_queue in [true, false] {
        let actions = hover_actions(show_queue);
        let layout = compute_hover_layout(TaskbarEdge::Bottom, show_queue, &skin);
        let caps = HoverCapabilities {
            playing: show_queue,
            can_previous: false,
            can_play_pause: true,
            can_next: true,
            show_queue,
            pending_output: true,
            pending_input: false,
            pending_volume: false,
        };
        let controls = hover_action_controls(
            &actions,
            caps,
            &layout.buttons,
            "扬声器".to_owned(),
            "麦克风".to_owned(),
            "音量 68%".to_owned(),
        );
        assert_eq!(controls.len(), actions.len());

        for ctrl in &controls {
            assert!(!ctrl.tip.info_tip.trim().is_empty());
            assert!(!ctrl.tip.action_tip.trim().is_empty());
            assert!(ctrl.tip.resolve(true).1.is_some());
            assert!(ctrl.tip.resolve(false).1.is_none());
            assert!(ctrl.gestures.on_click);
            let expects_wheel = matches!(
                ctrl.id,
                HoverAction::OutputDevice | HoverAction::InputDevice | HoverAction::AppVolume
            );
            assert_eq!(ctrl.gestures.on_wheel, expects_wheel);
        }

        let play_ctrl = controls
            .iter()
            .find(|c| c.id == HoverAction::PlayPause)
            .expect("play/pause control");
        assert_eq!(
            play_ctrl.tip.info_tip.as_ref(),
            if show_queue { "暂停" } else { "播放" }
        );

        let out_rect = layout.buttons[HoverAction::OutputDevice.slot_index()];
        assert_eq!(
            route_wheel(
                &controls,
                [out_rect.x + out_rect.w * 0.5, out_rect.y + out_rect.h * 0.5]
            ),
            WheelRoute::Control(HoverAction::OutputDevice)
        );
        let play_rect = layout.buttons[HoverAction::PlayPause.slot_index()];
        assert_eq!(
            route_wheel(
                &controls,
                [
                    play_rect.x + play_rect.w * 0.5,
                    play_rect.y + play_rect.h * 0.5
                ]
            ),
            WheelRoute::Container
        );
    }
}

#[test]
fn hover_bar_unifies_button_icon_dip_across_14_20_26() {
    let mut fonts = af_render::new_font_system();
    let caps = HoverCapabilities::default();
    let actions = hover_actions(true);
    for dip in [14.0_f32, 20.0, 26.0] {
        let mut skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
        skin.apply_button_icon_size_dip(dip);
        assert_eq!(hover_icon_px(96, &skin), dip as u32);
        assert_eq!(hover_icon_px(144, &skin), (dip * 1.5).round() as u32);

        let h_layout = compute_hover_layout(TaskbarEdge::Bottom, true, &skin);
        let v_layout = compute_hover_layout(TaskbarEdge::Left, true, &skin);
        assert_eq!(h_layout.divider.h, dip);
        assert_eq!(v_layout.divider.w, dip);

        let h_scene = build_hover_controls_element(
            TaskbarEdge::Bottom,
            &actions,
            caps,
            None,
            None,
            &[],
            &skin,
        )
        .layout(&mut fonts, &skin, LayoutBounds::auto());
        assert_eq!(h_scene.size(), [h_layout.width_dip, h_layout.height_dip]);
    }
}

#[test]
fn predicted_hover_rect_matches_layout_and_handles_empty_inputs() {
    let skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    let work = rect(0, 0, 1920, 1032);
    let anchor = rect(500, 1032, 760, 1080);
    let buttons = af_contract::settings::QuickControlButton::default_list();
    assert_eq!(
        predicted_hover_rect(
            RECT::default(),
            work,
            TaskbarEdge::Bottom,
            &buttons,
            true,
            96,
            &skin
        ),
        RECT::default()
    );
    assert_eq!(
        predicted_hover_rect(
            anchor,
            RECT::default(),
            TaskbarEdge::Bottom,
            &buttons,
            true,
            96,
            &skin
        ),
        RECT::default()
    );
    let predicted = predicted_hover_rect(
        anchor,
        work,
        TaskbarEdge::Bottom,
        &buttons,
        true,
        144,
        &skin,
    );
    let layout = compute_hover_layout(TaskbarEdge::Bottom, true, &skin);
    let scale = 1.5_f32;
    assert_eq!(
        predicted.right - predicted.left,
        (layout.width_dip * scale).round() as i32
    );
    assert_eq!(
        predicted.bottom - predicted.top,
        (layout.height_dip * scale).round() as i32
    );
    assert!(predicted.bottom <= anchor.top);
}

#[test]
fn corridor_contains_anchor_popup_gap_and_rejects_outside() {
    let anchor = rect(500, 1032, 700, 1080);
    let popup = rect(460, 984, 740, 1024);

    // 锚定栏内、浮窗内、两栏间走廊与容差边
    assert!(corridor_contains(anchor, popup, pt(600, 1050), 6));
    assert!(corridor_contains(anchor, popup, pt(480, 1000), 6));
    assert!(corridor_contains(anchor, popup, pt(600, 1028), 6));
    assert!(corridor_contains(anchor, popup, pt(470, 1028), 6));
    assert!(corridor_contains(anchor, popup, pt(455, 1000), 6));

    // 外部不命中
    assert!(!corridor_contains(anchor, popup, pt(440, 1000), 6));
    assert!(!corridor_contains(anchor, popup, pt(760, 1000), 6));
    assert!(!corridor_contains(anchor, popup, pt(600, 970), 6));
    assert!(!corridor_contains(anchor, popup, pt(600, 1090), 6));

    // 横向（Left/Right）走廊
    let left_anchor = rect(0, 400, 60, 600);
    let left_popup = rect(68, 360, 112, 640);
    assert!(corridor_contains(left_anchor, left_popup, pt(64, 500), 4));
    assert!(corridor_contains(left_anchor, left_popup, pt(64, 380), 4));
    assert!(!corridor_contains(left_anchor, left_popup, pt(130, 500), 4));
    assert!(!corridor_contains(left_anchor, left_popup, pt(64, 340), 4));

    // 退化空矩形安全拒绝
    assert!(!corridor_contains(
        rect(10, 10, 10, 10),
        rect(20, 20, 20, 20),
        pt(15, 15),
        0
    ));
}

#[test]
fn custom_svgs_and_action_catalog_follow_skin_icon_pack() {
    assert_eq!(HoverAction::ALL.len(), HOVER_ACTION_COUNT);
    let mut skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    for pack in af_skin::IconPackId::ALL {
        skin.icon_pack = pack;
        for action in HoverAction::ALL {
            let (resolved_pack, _) = action_icon_key(action, true, &skin);
            assert_eq!(resolved_pack, pack);
            for playing in [false, true] {
                let svg = action_svg(action, playing, &skin);
                assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));
                assert!(svg.contains("viewBox=\"0 0 24 24\""));
            }
        }
    }
    let cover_a = DecodedCover::from_square(2, Arc::from([1_u8; 16]));
    let cover_b = DecodedCover::from_square(2, Arc::from([1_u8; 16]));
    assert!(same_cover(Some(&cover_a), Some(&cover_a)));
    assert!(!same_cover(Some(&cover_a), Some(&cover_b)));
    assert!(same_cover(None, None));
    assert!(!same_cover(Some(&cover_a), None));
}

#[test]
fn hover_gate_enforces_open_delay_leave_grace_and_force_hide() {
    let now = Instant::now();
    let mut gate = HoverGateState::default();

    // 120ms 弹出延迟。
    assert_eq!(
        gate.step(false, false, true, false, now),
        (HoverGateDecision::StayHidden, true)
    );
    assert_eq!(
        gate.step(false, false, true, false, now + Duration::from_millis(119)),
        (HoverGateDecision::StayHidden, true)
    );
    assert_eq!(
        gate.step(false, false, true, false, now + Duration::from_millis(120)),
        (HoverGateDecision::Show, false)
    );

    // 120ms 内移出或进入封面取消待弹出。
    assert_eq!(
        gate.step(false, false, true, false, now + Duration::from_millis(200)),
        (HoverGateDecision::StayHidden, true)
    );
    assert_eq!(
        gate.step(false, false, false, false, now + Duration::from_millis(250)),
        (HoverGateDecision::StayHidden, false)
    );
    assert!(gate.open_since.is_none());

    // 已可见离开安全走廊后 220ms 宽限。
    let t_leave = now + Duration::from_millis(500);
    assert_eq!(
        gate.step(true, false, false, false, t_leave),
        (HoverGateDecision::KeepVisible, true)
    );
    assert_eq!(
        gate.step(
            true,
            false,
            false,
            false,
            t_leave + Duration::from_millis(219)
        ),
        (HoverGateDecision::KeepVisible, true)
    );
    assert_eq!(
        gate.step(
            true,
            false,
            false,
            true,
            t_leave + Duration::from_millis(219)
        ),
        (HoverGateDecision::KeepVisible, false)
    );
    assert!(gate.leave_since.is_none());
    assert_eq!(
        gate.step(
            true,
            false,
            false,
            false,
            t_leave + Duration::from_millis(300)
        ),
        (HoverGateDecision::KeepVisible, true)
    );
    assert_eq!(
        gate.step(
            true,
            false,
            false,
            false,
            t_leave + Duration::from_millis(520)
        ),
        (HoverGateDecision::Hide, false)
    );

    // force_hide 立即收起。
    assert_eq!(
        gate.step(true, true, true, true, t_leave + Duration::from_millis(600)),
        (HoverGateDecision::Hide, false)
    );
}

#[test]
fn hover_controls_element_sizes_hit_map_and_compat_layout_match() {
    let skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    let mut fonts = af_render::new_font_system();
    let caps = HoverCapabilities {
        playing: true,
        can_previous: false,
        can_play_pause: true,
        can_next: true,
        show_queue: true,
        pending_output: true,
        pending_input: false,
        pending_volume: false,
    };

    for show_queue in [true, false] {
        let actions = hover_actions(show_queue);
        let expected_len = if show_queue { 7 } else { 6 };
        assert_eq!(actions.len(), expected_len);
        assert_eq!(actions.contains(&HoverAction::Queue), show_queue);

        let scene = build_hover_controls_element(
            TaskbarEdge::Bottom,
            &actions,
            caps,
            Some(HoverAction::PlayPause),
            None,
            &[],
            &skin,
        )
        .layout(&mut fonts, &skin, LayoutBounds::auto());
        let compat = compute_hover_layout(TaskbarEdge::Bottom, show_queue, &skin);
        assert_eq!(scene.size(), [compat.width_dip, compat.height_dip]);

        let hit_map = scene.hit_map();
        assert_eq!(hit_map.len(), expected_len);
        let mut rects = Vec::with_capacity(expected_len);
        for (idx, &action) in actions.iter().enumerate() {
            let r = hit_map.rect_of(&action).expect("button hit rect");
            assert_eq!(r.w, skin.controls.toolbar_button_dip);
            assert_eq!(r.h, skin.controls.toolbar_button_dip);
            assert_eq!(r, compat.buttons[idx]);
            let center = [r.x + r.w * 0.5, r.y + r.h * 0.5];
            assert_eq!(
                hit_map.dispatch(PointerInput::Move(center)),
                Some(HitEvent::Hover {
                    id: action,
                    pos: center,
                })
            );
            assert_eq!(
                hit_map.dispatch(PointerInput::LeftDown(center)),
                Some(HitEvent::Press {
                    id: action,
                    pos: center,
                })
            );
            assert_eq!(
                hit_map.dispatch(PointerInput::LeftUp(center)),
                Some(HitEvent::Click {
                    id: action,
                    pos: center,
                })
            );
            assert_eq!(
                hit_map.dispatch(PointerInput::Wheel {
                    pos: center,
                    delta: 120.0,
                }),
                Some(HitEvent::Wheel {
                    id: action,
                    pos: center,
                    delta: 120.0,
                })
            );
            for &prev in &rects {
                assert!(!rects_overlap(prev, r));
            }
            rects.push(r);
        }
    }

    assert!(caps.is_disabled(HoverAction::Previous));
    assert!(!caps.is_disabled(HoverAction::PlayPause));
    assert!(!caps.is_disabled(HoverAction::Next));
    assert!(caps.is_active(HoverAction::OutputDevice));
    assert!(!caps.is_active(HoverAction::InputDevice));
}

#[test]
fn tooltip_element_handles_single_dual_and_wrapping_bounds() {
    let skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    let mut fonts = af_render::new_font_system();

    let single_scene = build_tooltip_element("Spotify", None, &skin, false).layout(
        &mut fonts,
        &skin,
        LayoutBounds::auto(),
    );
    let blank_scene = build_tooltip_element("Spotify", Some("   "), &skin, false).layout(
        &mut fonts,
        &skin,
        LayoutBounds::auto(),
    );
    let [sw, sh] = single_scene.size();
    assert_eq!(blank_scene.size(), [sw, sh]);
    assert!(sh >= skin.controls.tooltip_min_height_dip);
    assert!(sw <= skin.controls.tooltip_max_width_dip);

    let sub = "滚轮切换 · 单击启动 · 右键菜单";
    let dual_scene = build_tooltip_element("Spotify", Some(sub), &skin, false).layout(
        &mut fonts,
        &skin,
        LayoutBounds::auto(),
    );
    let [dw, dh] = dual_scene.size();
    assert!(dw > sw && dw <= skin.controls.tooltip_max_width_dip);
    assert!(dh > sh);

    let huge = "超长应用说明文本 Validation ".repeat(12);
    let wrap_scene = build_tooltip_element("Spotify", Some(&huge), &skin, false).layout(
        &mut fonts,
        &skin,
        LayoutBounds::auto(),
    );
    let [ww, wh] = wrap_scene.size();
    assert!(ww <= skin.controls.tooltip_max_width_dip);
    assert!(wh > dh);

    // 兼容测量函数与声明式布局一致，字号/间距全部来自皮肤 Token。
    let single = measure_tooltip_lines_dip("Spotify", None, &skin, &mut fonts);
    let dual = measure_tooltip_lines_dip("Spotify", Some(sub), &skin, &mut fonts);
    assert_eq!([single.width_dip, single.height_dip], [sw, sh]);
    assert_eq!([dual.width_dip, dual.height_dip], [dw, dh]);
    assert_eq!(
        single.primary_font_dip,
        skin.typography.size_dip(TextSize::Tooltip)
    );
    assert_eq!(
        dual.secondary_font_dip,
        skin.typography.size_dip(TextSize::PopoverCaption)
    );
    assert_eq!(dual.pad_x, skin.controls.tooltip_padding_x_dip);
    assert_eq!(dual.line_gap_dip, skin.spacing.xxs_dip);
    assert_eq!(
        tooltip_corner_radius(&skin, single.height_dip),
        skin.radius.md_dip
    );
    assert_eq!(
        measure_tooltip_dip("Spotify", &skin, &mut fonts),
        (
            single.width_dip,
            single.height_dip,
            single.pad_x,
            single.primary_h_dip,
            single.primary_font_dip,
        )
    );
}

#[test]
fn hover_bar_centers_over_media_bar_without_follow_axis() {
    let mut skin = Skin::builtin(af_skin::BuiltinSkinId::DarkFrosted);
    for pack in af_skin::IconPackId::ALL {
        skin.icon_pack = pack;
        for playing in [false, true] {
            let expected_id = if playing { IconId::Pause } else { IconId::Play };
            assert_eq!(
                action_icon_key(HoverAction::PlayPause, playing, &skin),
                (pack, expected_id)
            );
            assert_eq!(
                action_svg(HoverAction::PlayPause, playing, &skin).as_ref(),
                af_skin::builtin_icon_svg(pack, expected_id)
            );
        }
    }
    let anchor = rect(400, 1036, 760, 1076);
    let popup = compute_anchored_rect(
        anchor,
        260,
        44,
        8,
        rect(0, 0, 1920, 1032),
        TaskbarEdge::Bottom,
    );
    let anchor_cx = (anchor.left + anchor.right) / 2;
    let popup_cx = (popup.left + popup.right) / 2;
    assert_eq!(popup_cx, anchor_cx);
}

#[test]
fn hover_motion_eases_open_and_close_with_6_dip_edge_slide() {
    let t0 = Instant::now();
    let mut motion = HoverMotion::new(MotionPolicy::Standard);
    assert!(motion.is_hidden());
    assert!(!motion.is_animating());

    // 140ms ease-out 打开：中段单调递增，满 140ms 稳定在 1.0 且位移归零。
    motion.open_at(t0);
    assert!(motion.is_animating());
    let (p_mid, anim_mid) = motion.step(t0 + Duration::from_millis(70));
    assert!(anim_mid);
    assert!(p_mid > 0.5 && p_mid < 1.0, "ease-out midpoint={p_mid}");
    let offset_mid = motion.slide_offset_px(1.5);
    assert!(offset_mid > 0 && offset_mid < 9);

    let (p_end, anim_end) = motion.step(t0 + HOVER_MOTION_OPEN_DURATION);
    assert!(!anim_end);
    assert_eq!(p_end, 1.0);
    assert_eq!(motion.slide_offset_px(1.5), 0);

    // 110ms ease-in 关闭：中段保持 > 0 直到满 110ms 才到达 0.0 并进入 Hidden。
    let t_close = t0 + Duration::from_millis(300);
    motion.close_at(t_close);
    assert!(motion.is_closing());
    assert!(motion.is_animating());
    let (c_mid, c_anim) = motion.step(t_close + Duration::from_millis(55));
    assert!(c_anim);
    assert!(c_mid > 0.5 && c_mid < 1.0, "ease-in close midpoint={c_mid}");
    assert!(!motion.is_hidden());

    let (c_end, c_end_anim) = motion.step(t_close + HOVER_MOTION_CLOSE_DURATION);
    assert!(!c_end_anim);
    assert_eq!(c_end, 0.0);
    assert!(motion.is_hidden());
    assert_eq!(motion.slide_offset_px(1.0), 6);

    // 四边位移方向校验：均从任务栏边缘向外浮出、关闭时向任务栏方向收回。
    assert_eq!(slide_offset_for_edge(TaskbarEdge::Bottom, 6), (0, 6));
    assert_eq!(slide_offset_for_edge(TaskbarEdge::Top, 6), (0, -6));
    assert_eq!(slide_offset_for_edge(TaskbarEdge::Left, 6), (-6, 0));
    assert_eq!(slide_offset_for_edge(TaskbarEdge::Right, 6), (6, 0));
}

#[test]
fn hover_motion_reverses_seamlessly_when_rehovered_mid_close() {
    let t0 = Instant::now();
    let mut motion = HoverMotion::new(MotionPolicy::Standard);
    motion.open_at(t0);
    let _ = motion.step(t0 + HOVER_MOTION_OPEN_DURATION);
    assert_eq!(motion.progress(), 1.0);

    // 关闭到约 70% 时中途反向重新打开：从当前进度无缝衔接，不跳回 0.0。
    let t_close = t0 + Duration::from_millis(200);
    motion.close_at(t_close);
    let (mid_close, anim) = motion.step(t_close + Duration::from_millis(75));
    assert!(anim && mid_close > 0.1 && mid_close < 0.9);

    let t_reopen = t_close + Duration::from_millis(75);
    motion.open_at(t_reopen);
    assert!(!motion.is_closing());
    assert!(motion.is_animating());
    let (after_reopen, _) = motion.step(t_reopen + Duration::from_millis(10));
    assert!(
        after_reopen >= mid_close,
        "reopen should continue upward from {mid_close}, got {after_reopen}"
    );
    let (settled, anim_done) = motion.step(t_reopen + HOVER_MOTION_OPEN_DURATION);
    assert!(!anim_done);
    assert_eq!(settled, 1.0);
}

#[test]
fn hover_motion_reduced_policy_snaps_immediately() {
    let t0 = Instant::now();
    let mut motion = HoverMotion::new(MotionPolicy::Reduced);

    motion.open_at(t0);
    assert!(!motion.is_animating());
    assert_eq!(motion.step(t0), (1.0, false));
    assert_eq!(motion.slide_offset_px(2.0), 0);

    motion.close_at(t0 + Duration::from_millis(10));
    assert!(!motion.is_animating());
    assert!(motion.is_hidden());
    assert_eq!(motion.step(t0 + Duration::from_millis(10)), (0.0, false));

    // 运行中切换至 Reduced 立即吸附到终态。
    motion.set_policy(MotionPolicy::Standard);
    motion.open_at(t0 + Duration::from_millis(20));
    assert!(motion.is_animating());
    motion.set_policy(MotionPolicy::Reduced);
    assert!(!motion.is_animating());
    assert_eq!(motion.progress(), 1.0);
}
