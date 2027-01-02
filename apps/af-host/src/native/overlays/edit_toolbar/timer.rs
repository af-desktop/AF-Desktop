//! 计时器插件专属内联编辑浮卡（468 DIP 整齐表单 + S/M 岛形态挡位 + 独立配色覆写 + 贴边锁位动作坞）。

use af_contract::settings::{PluginSurfaceOverride, TimerSizeTier, TimerVisualStyle};
use af_render::{FontSystem, Rect as DipRect};
use af_skin::{FontWeight, Skin, TextSize};
use af_widgets::ui::{
    LayoutScene, div, form_row, ghost_action_button, h_divider, primary_action_button, text,
};

use super::{
    EditToolbarHit, EditToolbarState, ToolbarPulses,
    media_bar::assemble_edit_card,
    media_bar_tabs::{append_plugin_accent_rows, chip, chips_wrap, seg_full, slider_full},
};

const TIMER_SIZE_TIER_OPTIONS: [(TimerSizeTier, &str); 2] = [
    (TimerSizeTier::Compact, "紧凑挡 (S)"),
    (TimerSizeTier::Standard, "标准挡 (M)"),
];

const TIMER_VISUAL_STYLE_OPTIONS: [(TimerVisualStyle, &str); 3] = [
    (TimerVisualStyle::MinimalLine, "极简线"),
    (TimerVisualStyle::MiniRing, "微圆环"),
    (TimerVisualStyle::CapsuleFill, "胶囊充能"),
];

const SURFACE_OVERRIDE_OPTIONS: [(PluginSurfaceOverride, &str); 3] = [
    (PluginSurfaceOverride::FollowGlobal, "跟随全局"),
    (PluginSurfaceOverride::Transparent, "透明"),
    (PluginSurfaceOverride::Frosted, "磨砂"),
];

pub(super) fn build_scene(
    origin: [f32; 2],
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    let mut rows = vec![
        form_row(
            "岛形态挡",
            seg_full(
                &TIMER_SIZE_TIER_OPTIONS,
                st.timer_size_tier,
                EditToolbarHit::TimerSizeTier,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "外观样式",
            seg_full(
                &TIMER_VISUAL_STYLE_OPTIONS,
                st.timer_visual_style,
                EditToolbarHit::TimerVisualStyle,
                hov,
                prs,
                skin,
            ),
            skin,
        ),
        form_row(
            "番茄专注",
            slider_full(
                EditToolbarHit::TimerFocusMinutes,
                format!("{} 分钟", st.timer_focus_minutes),
                i32::from(st.timer_focus_minutes),
                (1, 120),
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ),
        form_row(
            "短休息",
            slider_full(
                EditToolbarHit::TimerShortBreakMinutes,
                format!("{} 分钟", st.timer_short_break_minutes),
                i32::from(st.timer_short_break_minutes),
                (1, 60),
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ),
        form_row(
            "长休息",
            slider_full(
                EditToolbarHit::TimerLongBreakMinutes,
                format!("{} 分钟", st.timer_long_break_minutes),
                i32::from(st.timer_long_break_minutes),
                (1, 90),
                hov,
                prs,
                pul,
                skin,
            ),
            skin,
        ),
        form_row(
            "附加开关",
            chips_wrap(vec![
                chip(
                    "自动推进",
                    EditToolbarHit::TimerAutoAdvance,
                    st.timer_auto_advance,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "到期提醒",
                    EditToolbarHit::TimerNotifyOnComplete,
                    st.timer_notify_on_complete,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "提示音",
                    EditToolbarHit::TimerSoundOnComplete,
                    st.timer_sound_on_complete,
                    false,
                    hov,
                    prs,
                    skin,
                ),
                chip(
                    "桌面计时卡",
                    EditToolbarHit::TimerShowDesktopCard,
                    st.timer_show_desktop_card,
                    false,
                    hov,
                    prs,
                    skin,
                ),
            ]),
            skin,
        ),
        h_divider(skin),
    ];

    rows.push(form_row(
        "表面材质",
        seg_full(
            &SURFACE_OVERRIDE_OPTIONS,
            st.timer_surface_override,
            EditToolbarHit::TimerSurfaceOverride,
            hov,
            prs,
            skin,
        ),
        skin,
    ));
    append_plugin_accent_rows(
        &mut rows,
        "独立配色",
        &st.timer_accent,
        EditToolbarHit::TimerAccentMode,
        EditToolbarHit::TimerAccentSwatch,
        hov,
        prs,
        skin,
    );

    let dock_bar = div()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .gap(8.0)
        .child(
            text("计时器 · 专属编辑")
                .text_role(TextSize::ToolbarLabel)
                .weight(FontWeight::Semibold)
                .color(skin.colors.foreground)
                .shrink_0(),
        )
        .child(
            div()
                .flex_row()
                .items_center()
                .gap(5.0)
                .shrink_0()
                .child(ghost_action_button(
                    "恢复默认",
                    EditToolbarHit::ResetDefault,
                    hov == Some(EditToolbarHit::ResetDefault),
                    prs == Some(EditToolbarHit::ResetDefault),
                    skin,
                ))
                .child(ghost_action_button(
                    "更多…",
                    EditToolbarHit::MoreSettings,
                    hov == Some(EditToolbarHit::MoreSettings),
                    prs == Some(EditToolbarHit::MoreSettings),
                    skin,
                ))
                .child(primary_action_button(
                    "完成",
                    EditToolbarHit::Done,
                    hov == Some(EditToolbarHit::Done),
                    prs == Some(EditToolbarHit::Done),
                    skin,
                )),
        );

    assemble_edit_card(origin, st.dock_edge, dock_bar, Some(rows), skin, fonts)
}
