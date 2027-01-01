//! 计时器插件专属内联编辑条（2 行，宽度 ≤ 640 DIP）。

use af_render::{FontSystem, Rect as DipRect};
use af_skin::Skin;
use af_widgets::ui::{
    LayoutBounds, LayoutScene, div, group_label, h_divider, primary_action_button, subtle_button,
    toolbar_v_divider,
};

use super::{
    EditToolbarHit, EditToolbarState, ToolbarPulses,
    media_bar_tabs::{chip, slider},
};

pub(super) fn build_scene(
    origin: [f32; 2],
    st: &EditToolbarState,
    hov: Option<EditToolbarHit>,
    prs: Option<EditToolbarHit>,
    pul: Option<ToolbarPulses<'_>>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    let item_gap = skin.spacing.xs_dip;
    let group_gap = skin.spacing.sm_dip;
    let bounds = LayoutBounds::auto().at(origin[0], origin[1]);

    // 第 1 行：计时器 | 专注(1..=120m) + 短休(1..=60m) + 长休(1..=90m)
    let row1 = div()
        .flex_row()
        .items_center()
        .gap(group_gap)
        .child(group_label("计时器", skin))
        .child(toolbar_v_divider(skin))
        .child(
            div()
                .flex_row()
                .items_center()
                .gap(item_gap)
                .shrink_0()
                .child(slider(
                    EditToolbarHit::TimerFocusMinutes,
                    "专注",
                    format!("{}m", st.timer_focus_minutes),
                    i32::from(st.timer_focus_minutes),
                    (1, 120),
                    92.0,
                    hov,
                    prs,
                    pul,
                    skin,
                ))
                .child(slider(
                    EditToolbarHit::TimerShortBreakMinutes,
                    "短休",
                    format!("{}m", st.timer_short_break_minutes),
                    i32::from(st.timer_short_break_minutes),
                    (1, 60),
                    92.0,
                    hov,
                    prs,
                    pul,
                    skin,
                ))
                .child(slider(
                    EditToolbarHit::TimerLongBreakMinutes,
                    "长休",
                    format!("{}m", st.timer_long_break_minutes),
                    i32::from(st.timer_long_break_minutes),
                    (1, 90),
                    92.0,
                    hov,
                    prs,
                    pul,
                    skin,
                )),
        );

    // 第 2 行：自动推进 + 到期提醒 + 桌面计时卡 | 恢复默认 + 完成编辑
    let row2 = div()
        .flex_row()
        .items_center()
        .gap(group_gap)
        .child(
            div()
                .flex_row()
                .items_center()
                .gap(item_gap)
                .shrink_0()
                .child(chip(
                    "自动推进",
                    EditToolbarHit::TimerAutoAdvance,
                    st.timer_auto_advance,
                    false,
                    hov,
                    prs,
                    skin,
                ))
                .child(chip(
                    "到期提醒",
                    EditToolbarHit::TimerNotifyOnComplete,
                    st.timer_notify_on_complete,
                    false,
                    hov,
                    prs,
                    skin,
                ))
                .child(chip(
                    "桌面计时卡",
                    EditToolbarHit::TimerShowDesktopCard,
                    st.timer_show_desktop_card,
                    false,
                    hov,
                    prs,
                    skin,
                )),
        )
        .child(toolbar_v_divider(skin))
        .child(
            div()
                .flex_row()
                .items_center()
                .gap(item_gap)
                .shrink_0()
                .child(subtle_button(
                    "恢复默认",
                    EditToolbarHit::ResetDefault,
                    hov == Some(EditToolbarHit::ResetDefault),
                    prs == Some(EditToolbarHit::ResetDefault),
                    skin,
                ))
                .child(primary_action_button(
                    "完成编辑",
                    EditToolbarHit::Done,
                    hov == Some(EditToolbarHit::Done),
                    prs == Some(EditToolbarHit::Done),
                    skin,
                )),
        );

    let root = div()
        .flex_col()
        .gap(item_gap)
        .px(skin.spacing.sm_dip)
        .py(skin.spacing.sm_dip)
        .child(row1)
        .child(h_divider(skin))
        .child(row2);

    let scene = root.layout(fonts, skin, bounds);
    let rect = scene.root_rect();
    (rect, scene)
}
