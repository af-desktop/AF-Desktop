//! 计时器插件专属极简位置编辑条。

use af_render::{FontSystem, Rect as DipRect};
use af_skin::Skin;
use af_widgets::ui::{LayoutBounds, LayoutScene, div};

use super::{
    EditToolbarHit,
    shell::{build_action_button, build_group_label, build_subtle_text_button, toolbar_v_divider},
};

pub(super) fn build_scene(
    origin: [f32; 2],
    hovered: Option<EditToolbarHit>,
    pressed: Option<EditToolbarHit>,
    skin: &Skin,
    fonts: &mut FontSystem,
) -> (DipRect, LayoutScene<EditToolbarHit>) {
    let item_gap = skin.spacing.xs_dip;
    let group_gap = skin.spacing.sm_dip;
    let bounds = LayoutBounds::auto().at(origin[0], origin[1]);

    let actions_group = div()
        .flex_row()
        .items_center()
        .gap(item_gap)
        .shrink_0()
        .child(build_subtle_text_button(
            "恢复默认",
            EditToolbarHit::ResetDefault,
            hovered == Some(EditToolbarHit::ResetDefault),
            pressed == Some(EditToolbarHit::ResetDefault),
            skin,
        ))
        .child(build_action_button(
            "完成",
            EditToolbarHit::Done,
            hovered == Some(EditToolbarHit::Done),
            pressed == Some(EditToolbarHit::Done),
            skin,
        ));
    let root = div()
        .flex_row()
        .items_center()
        .gap(group_gap)
        .px(skin.spacing.md_dip)
        .py(skin.spacing.sm_dip)
        .child(build_group_label("计时器位置", skin))
        .child(toolbar_v_divider(skin, item_gap))
        .child(actions_group);

    let scene = root.layout(fonts, skin, bounds);
    let rect = scene.root_rect();
    (rect, scene)
}
