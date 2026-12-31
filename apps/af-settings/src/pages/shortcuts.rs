use af_audio::device::Direction;
use af_contract::{
    input::{ClickAction, DeviceHotkey, Modifier, WheelAction},
    settings::Scope,
};
use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _,
    component::{
        Disableable as _, IconName, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use super::{GroupId, PageCtx};
use crate::{text, ui};

const WHEEL: [(WheelAction, text::Text); 6] = [
    (WheelAction::Disabled, text::DISABLED),
    (WheelAction::PreviousNext, text::PREVIOUS_NEXT),
    (WheelAction::CurrentApplicationVolume, text::APP_VOLUME),
    (WheelAction::OutputDevice, text::OUTPUT_DEVICE),
    (WheelAction::InputDevice, text::INPUT_DEVICE),
    (WheelAction::SwitchMediaSource, text::SWITCH_MEDIA),
];

const CLICK: [(ClickAction, text::Text); 10] = [
    (ClickAction::Disabled, text::DISABLED),
    (ClickAction::TogglePlayback, text::PLAY_PAUSE),
    (ClickAction::ActivateSource, text::ACTIVATE_SOURCE),
    (ClickAction::OpenSettings, text::OPEN_SETTINGS),
    (ClickAction::AudioControl, text::AUDIO_CONTROL),
    (ClickAction::ContextMenu, text::CONTEXT_MENU),
    (ClickAction::ApplicationVolume, text::APP_VOLUME),
    (ClickAction::InputDevice, text::INPUT_DEVICE),
    (ClickAction::OutputDevice, text::OUTPUT_DEVICE),
    (ClickAction::QuickLaunch, text::QUICK_LAUNCH),
];

/// 按键录制纯决策结果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HotkeyRecordOutcome {
    Cancel,
    Clear,
    IgnoreModifierOnly,
    RequireModifier,
    UnsupportedKey,
    Bind { key: u16, modifiers: u8 },
}

/// 将 GPUI 修饰键布尔值编码为 Windows 热键修饰位掩码（Alt=1, Ctrl=2, Shift=4, Win=8）。
pub(crate) const fn modifiers_to_mask(control: bool, alt: bool, shift: bool, platform: bool) -> u8 {
    let mut mask = 0u8;
    if alt {
        mask |= 1;
    }
    if control {
        mask |= 2;
    }
    if shift {
        mask |= 4;
    }
    if platform {
        mask |= 8;
    }
    mask
}

/// 判断按键名是否仅为修饰键（录制态下继续等待主键）。
pub(crate) fn is_modifier_only_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "control"
            | "ctrl"
            | "alt"
            | "shift"
            | "platform"
            | "super"
            | "meta"
            | "win"
            | "cmd"
            | "command"
            | "secondary"
            | "function"
    )
}

/// 将 GPUI 小写按键名映射为 Windows Virtual-Key 码（A-Z / 0-9 / F1-F24 / 方向键 / 常用标点）。
pub(crate) fn key_name_to_vk(key: &str) -> Option<u16> {
    let lower = key.trim().to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if bytes.len() == 1 {
        let b = bytes[0];
        if b.is_ascii_lowercase() {
            return Some(u16::from(b.to_ascii_uppercase()));
        }
        if b.is_ascii_digit() {
            return Some(u16::from(b));
        }
    }
    if let Some(rest) = lower.strip_prefix('f')
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = rest.parse::<u16>()
        && (1..=24).contains(&n)
    {
        return Some(0x6F + n);
    }
    match lower.as_str() {
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" => Some(0x21),
        "pagedown" => Some(0x22),
        "insert" => Some(0x2D),
        "space" | " " => Some(0x20),
        "tab" => Some(0x09),
        "enter" | "return" => Some(0x0D),
        ";" | ":" => Some(0xBA),
        "=" | "+" => Some(0xBB),
        "," | "<" => Some(0xBC),
        "-" | "_" => Some(0xBD),
        "." | ">" => Some(0xBE),
        "/" | "?" => Some(0xBF),
        "`" | "~" => Some(0xC0),
        "[" | "{" => Some(0xDB),
        "\\" | "|" => Some(0xDC),
        "]" | "}" => Some(0xDD),
        "'" | "\"" => Some(0xDE),
        _ => None,
    }
}

/// 评估录制态按键事件，返回取消/清空/等待/拒收或有效 Windows 热键绑定。
pub(crate) fn evaluate_hotkey_record(key: &str, modifiers_mask: u8) -> HotkeyRecordOutcome {
    let lower = key.trim().to_ascii_lowercase();
    if lower == "escape" {
        return HotkeyRecordOutcome::Cancel;
    }
    if lower == "backspace" || lower == "delete" {
        return HotkeyRecordOutcome::Clear;
    }
    if lower.is_empty() || is_modifier_only_key(&lower) {
        return HotkeyRecordOutcome::IgnoreModifierOnly;
    }
    if modifiers_mask == 0 || modifiers_mask > 0x0f {
        return HotkeyRecordOutcome::RequireModifier;
    }
    match key_name_to_vk(&lower) {
        Some(vk) => HotkeyRecordOutcome::Bind {
            key: vk,
            modifiers: modifiers_mask,
        },
        None => HotkeyRecordOutcome::UnsupportedKey,
    }
}

pub(crate) fn format_vk(vk: u16) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x2D => "Insert".into(),
        0x20 => "Space".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "`".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "'".into(),
        _ => format!("VK 0x{vk:02X}"),
    }
}

pub(crate) fn format_hotkey(binding: &DeviceHotkey) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if binding.modifiers & 2 != 0 {
        parts.push("Ctrl".into());
    }
    if binding.modifiers & 1 != 0 {
        parts.push("Alt".into());
    }
    if binding.modifiers & 4 != 0 {
        parts.push("Shift".into());
    }
    if binding.modifiers & 8 != 0 {
        parts.push("Win".into());
    }
    parts.push(format_vk(binding.key));
    parts.join(" + ")
}

pub(crate) fn has_hotkey_conflict(hotkeys: &[DeviceHotkey]) -> bool {
    for (i, left) in hotkeys.iter().enumerate() {
        if hotkeys
            .iter()
            .skip(i + 1)
            .any(|right| left.key == right.key && left.modifiers == right.modifiers)
        {
            return true;
        }
    }
    false
}

pub(crate) fn hotkey_conflicts_with_other(
    hotkeys: &[DeviceHotkey],
    direction: Direction,
    key: u16,
    modifiers: u8,
) -> bool {
    hotkeys
        .iter()
        .any(|b| b.direction != direction && b.key == key && b.modifiers == modifiers)
}

pub(crate) fn render(ctx: &PageCtx<'_>, cx: &App) -> AnyElement {
    let bindings = ctx.draft.interaction.bindings;
    let conflict = has_hotkey_conflict(&ctx.draft.interaction.device_hotkeys);

    let hotkey_card = div()
        .id("shortcuts-hotkey-capture")
        .w_full()
        .when_some(ctx.view.hotkey_focus_handle(), |this, handle| {
            this.track_focus(handle)
        })
        .child(ui::card_group(
            vec![
                hotkey_row(ctx, Direction::Output, text::OUTPUT_HOTKEY, conflict, cx),
                hotkey_row(ctx, Direction::Input, text::INPUT_HOTKEY, conflict, cx),
            ],
            cx,
        ));

    let wheel_options = |ctx: &PageCtx<'_>| -> Vec<(WheelAction, SharedString)> {
        WHEEL
            .into_iter()
            .map(|(v, label)| (v, ctx.tr(label).into()))
            .collect()
    };
    let click_options = |ctx: &PageCtx<'_>| -> Vec<(ClickAction, SharedString)> {
        CLICK
            .into_iter()
            .map(|(v, label)| (v, ctx.tr(label).into()))
            .collect()
    };

    let o_mod = ctx.owner.clone();
    let o_mp = ctx.owner.clone();
    let o_mc = ctx.owner.clone();
    let o_tp = ctx.owner.clone();
    let o_tc = ctx.owner.clone();

    let wheel_card = ui::card_group(
        vec![
            ui::setting_row(
                ctx.tr(text::MODIFIER),
                None,
                ui::choice_pills(
                    "shortcuts-modifier",
                    bindings.modifier,
                    vec![
                        (Modifier::Shift, ctx.tr(text::SHIFT).into()),
                        (Modifier::LeftMouseButton, ctx.tr(text::LEFT_BUTTON).into()),
                        (
                            Modifier::RightMouseButton,
                            ctx.tr(text::RIGHT_BUTTON).into(),
                        ),
                    ],
                    !ctx.editable,
                    move |v, _, cx| {
                        let _ = o_mod.update(cx, |view, cx| {
                            view.edit(cx, |d| d.interaction.bindings.modifier = v);
                        });
                    },
                    cx,
                ),
                None,
                cx,
            ),
            ui::setting_row(
                ctx.tr(text::MEDIA_WHEEL),
                None,
                ui::dropdown_select(
                    "shortcuts-media-wheel",
                    bindings.media.primary,
                    wheel_options(ctx),
                    !ctx.editable,
                    false,
                    move |v, _, cx| {
                        let _ = o_mp.update(cx, |view, cx| {
                            view.edit(cx, |d| d.interaction.bindings.media.primary = v);
                        });
                    },
                ),
                None,
                cx,
            ),
            ui::setting_row(
                ctx.tr(text::MEDIA_CHORD),
                None,
                ui::dropdown_select(
                    "shortcuts-media-chord",
                    bindings.media.chord,
                    wheel_options(ctx),
                    !ctx.editable,
                    false,
                    move |v, _, cx| {
                        let _ = o_mc.update(cx, |view, cx| {
                            view.edit(cx, |d| d.interaction.bindings.media.chord = v);
                        });
                    },
                ),
                None,
                cx,
            ),
            ui::setting_row(
                ctx.tr(text::TRAY_WHEEL),
                None,
                ui::dropdown_select(
                    "shortcuts-tray-wheel",
                    bindings.tray.primary,
                    wheel_options(ctx),
                    !ctx.editable,
                    false,
                    move |v, _, cx| {
                        let _ = o_tp.update(cx, |view, cx| {
                            view.edit(cx, |d| d.interaction.bindings.tray.primary = v);
                        });
                    },
                ),
                None,
                cx,
            ),
            ui::setting_row(
                ctx.tr(text::TRAY_CHORD),
                None,
                ui::dropdown_select(
                    "shortcuts-tray-chord",
                    bindings.tray.chord,
                    wheel_options(ctx),
                    !ctx.editable,
                    false,
                    move |v, _, cx| {
                        let _ = o_tc.update(cx, |view, cx| {
                            view.edit(cx, |d| d.interaction.bindings.tray.chord = v);
                        });
                    },
                ),
                None,
                cx,
            ),
        ],
        cx,
    );

    let o_ac = ctx.owner.clone();
    let o_txc = ctx.owner.clone();
    let o_trc = ctx.owner.clone();
    let clicks_card = ui::collapsible_card(
        "group-shortcuts-clicks",
        IconName::Settings2,
        ctx.tr(text::GROUP_CLICKS),
        None,
        None,
        ctx.is_expanded(GroupId::ShortcutsClicks),
        ctx.toggle_group_cb(GroupId::ShortcutsClicks),
        vec![
            ui::setting_row(
                ctx.tr(text::ARTWORK_CLICK),
                None,
                ui::dropdown_select(
                    "shortcuts-artwork-click",
                    bindings.artwork_click,
                    click_options(ctx),
                    !ctx.editable,
                    false,
                    move |v, _, cx| {
                        let _ = o_ac.update(cx, |view, cx| {
                            view.edit(cx, |d| d.interaction.bindings.artwork_click = v);
                        });
                    },
                ),
                None,
                cx,
            ),
            ui::setting_row(
                ctx.tr(text::TEXT_CLICK),
                None,
                ui::dropdown_select(
                    "shortcuts-text-click",
                    bindings.text_click,
                    click_options(ctx),
                    !ctx.editable,
                    false,
                    move |v, _, cx| {
                        let _ = o_txc.update(cx, |view, cx| {
                            view.edit(cx, |d| d.interaction.bindings.text_click = v);
                        });
                    },
                ),
                None,
                cx,
            ),
            ui::setting_row(
                ctx.tr(text::TRAY_CLICK),
                None,
                ui::dropdown_select(
                    "shortcuts-tray-click",
                    bindings.tray_click,
                    click_options(ctx),
                    !ctx.editable,
                    false,
                    move |v, _, cx| {
                        let _ = o_trc.update(cx, |view, cx| {
                            view.edit(cx, |d| d.interaction.bindings.tray_click = v);
                        });
                    },
                ),
                None,
                cx,
            ),
        ],
        cx,
    );

    ui::page_container(
        ctx.tr(text::PAGE_SHORTCUTS),
        Some(ctx.reset_button(Scope::Interaction, text::RESET_INTERACTION)),
    )
    .child(hotkey_card)
    .child(wheel_card)
    .child(clicks_card)
    .into_any_element()
}

fn hotkey_row(
    ctx: &PageCtx<'_>,
    direction: Direction,
    title: text::Text,
    conflict: bool,
    cx: &App,
) -> AnyElement {
    let hotkeys = &ctx.draft.interaction.device_hotkeys;
    let binding = hotkeys.iter().find(|b| b.direction == direction);
    let is_recording = ctx.view.recording_hotkey() == Some(direction);
    let dir_tag = match direction {
        Direction::Output => "out",
        Direction::Input => "in",
    };

    let button_label: SharedString = if is_recording {
        ctx.tr(text::HOTKEY_RECORDING_BTN).into()
    } else if let Some(b) = binding {
        format_hotkey(b).into()
    } else {
        ctx.tr(text::HOTKEY_UNBOUND).into()
    };

    let owner_rec = ctx.owner.clone();
    let rec_btn = Button::new((
        ElementId::from("hotkey-record"),
        SharedString::from(dir_tag),
    ))
    .small()
    .when(is_recording, |btn| btn.primary())
    .when(!is_recording, |btn| btn.outline())
    .label(button_label)
    .disabled(!ctx.editable)
    .on_click(move |_, window, cx| {
        let _ = owner_rec.update(cx, |view, cx| {
            if view.recording_hotkey() == Some(direction) {
                view.cancel_hotkey_recording(cx);
            } else {
                view.start_hotkey_recording(direction, window, cx);
            }
        });
    });

    let mut controls = h_flex().gap_2().items_center().child(rec_btn);
    if binding.is_some() && !is_recording {
        let owner_clear = ctx.owner.clone();
        controls = controls.child(
            Button::new((ElementId::from("hotkey-clear"), SharedString::from(dir_tag)))
                .ghost()
                .small()
                .label(ctx.tr(text::HOTKEY_CLEAR_BTN))
                .disabled(!ctx.editable)
                .on_click(move |_, _, cx| {
                    let _ = owner_clear.update(cx, |view, cx| view.clear_hotkey(direction, cx));
                }),
        );
    }

    let desc: Option<SharedString> = if is_recording {
        let hint = ctx
            .view
            .hotkey_record_hint()
            .unwrap_or(text::HOTKEY_RECORDING_HINT);
        Some(ctx.tr(hint).into())
    } else {
        None
    };

    let extra_tag = if is_recording {
        Some(ui::status_tag(ctx.tr(text::TAG_RECORDING), false))
    } else if conflict && binding.is_some() {
        Some(ui::status_tag(ctx.tr(text::TAG_HOTKEY_CONFLICT), true))
    } else {
        None
    };

    ui::setting_row(ctx.tr(title), desc, controls, extra_tag, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_gpui_keystrokes_to_windows_vk_and_modifier_masks() {
        assert_eq!(modifiers_to_mask(false, true, false, false), 1);
        assert_eq!(modifiers_to_mask(true, false, false, false), 2);
        assert_eq!(modifiers_to_mask(false, false, true, false), 4);
        assert_eq!(modifiers_to_mask(false, false, false, true), 8);
        assert_eq!(modifiers_to_mask(true, true, true, true), 0x0F);

        assert_eq!(key_name_to_vk("a"), Some(u16::from(b'A')));
        assert_eq!(key_name_to_vk("Z"), Some(u16::from(b'Z')));
        assert_eq!(key_name_to_vk("0"), Some(u16::from(b'0')));
        assert_eq!(key_name_to_vk("f1"), Some(0x70));
        assert_eq!(key_name_to_vk("f24"), Some(0x87));
        assert_eq!(key_name_to_vk("f0"), None);
        assert_eq!(key_name_to_vk("f25"), None);
        assert_eq!(key_name_to_vk("left"), Some(0x25));
        assert_eq!(key_name_to_vk("up"), Some(0x26));
        assert_eq!(key_name_to_vk("right"), Some(0x27));
        assert_eq!(key_name_to_vk("down"), Some(0x28));
        assert_eq!(key_name_to_vk(";"), Some(0xBA));
        assert_eq!(key_name_to_vk("["), Some(0xDB));
        assert_eq!(key_name_to_vk("unknown-key"), None);
    }

    #[test]
    fn evaluate_hotkey_record_handles_cancel_clear_modifiers_bare_keys_and_chords() {
        assert_eq!(
            evaluate_hotkey_record("escape", 0),
            HotkeyRecordOutcome::Cancel
        );
        assert_eq!(
            evaluate_hotkey_record("backspace", 0),
            HotkeyRecordOutcome::Clear
        );
        assert_eq!(
            evaluate_hotkey_record("delete", 0),
            HotkeyRecordOutcome::Clear
        );
        assert_eq!(
            evaluate_hotkey_record("control", 2),
            HotkeyRecordOutcome::IgnoreModifierOnly
        );
        assert_eq!(
            evaluate_hotkey_record("shift", 4),
            HotkeyRecordOutcome::IgnoreModifierOnly
        );
        assert_eq!(
            evaluate_hotkey_record("platform", 8),
            HotkeyRecordOutcome::IgnoreModifierOnly
        );
        // 裸单键必须拒绝
        assert_eq!(
            evaluate_hotkey_record("d", 0),
            HotkeyRecordOutcome::RequireModifier
        );
        assert_eq!(
            evaluate_hotkey_record("f8", 0),
            HotkeyRecordOutcome::RequireModifier
        );
        // 修饰键 + 有效主键立即返回绑定
        assert_eq!(
            evaluate_hotkey_record("d", modifiers_to_mask(true, true, false, false)),
            HotkeyRecordOutcome::Bind {
                key: u16::from(b'D'),
                modifiers: 0x03,
            }
        );
        assert_eq!(
            evaluate_hotkey_record("right", modifiers_to_mask(false, false, true, true)),
            HotkeyRecordOutcome::Bind {
                key: 0x27,
                modifiers: 0x0C,
            }
        );
        assert_eq!(
            evaluate_hotkey_record("unsupported", 2),
            HotkeyRecordOutcome::UnsupportedKey
        );
    }

    #[test]
    fn format_hotkey_and_conflict_detection_match_expected_semantics() {
        let out = DeviceHotkey {
            direction: Direction::Output,
            key: u16::from(b'D'),
            modifiers: 0x03,
        };
        assert_eq!(format_hotkey(&out), "Ctrl + Alt + D");

        let inp = DeviceHotkey {
            direction: Direction::Input,
            key: 0x77,
            modifiers: 0x0C,
        };
        assert_eq!(format_hotkey(&inp), "Shift + Win + F8");

        assert!(!has_hotkey_conflict(&[out, inp]));
        assert!(!hotkey_conflicts_with_other(
            &[out],
            Direction::Output,
            u16::from(b'D'),
            0x03
        ));
        assert!(hotkey_conflicts_with_other(
            &[out],
            Direction::Input,
            u16::from(b'D'),
            0x03
        ));

        let collision = vec![
            out,
            DeviceHotkey {
                direction: Direction::Input,
                key: u16::from(b'D'),
                modifiers: 0x03,
            },
        ];
        assert!(has_hotkey_conflict(&collision));
    }
}
