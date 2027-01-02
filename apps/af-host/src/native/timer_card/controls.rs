//! 桌面计时器卡片 `ActionControl` 元数据与双级悬停提示构建（从 `layout.rs` 拆出以满足 SLOC 门禁）。

use af_skin::IconId;
use af_widgets::{ActionControl, GestureBinding, HoverTip, TimerDisplayData};

use super::{
    laps::{QUICK_PRESET_COUNT, QUICK_PRESET_LABELS},
    layout::{
        ACTION_COUNT, QUICK_COUNT, TAB_COUNT, TimerCardControlId, TimerCardLayout,
        TimerCardModeTab, TimerControlSlot, TimerQuickSlot,
    },
};

/// 构建桌面计时器卡片全部 `ActionControl` 元数据与动态双级 `HoverTip`。
pub(in crate::native) fn build_timer_card_controls(
    layout: &TimerCardLayout,
    active_tab: TimerCardModeTab,
    pinned: bool,
    display: &TimerDisplayData,
) -> Vec<ActionControl<TimerCardControlId>> {
    let mut controls =
        Vec::with_capacity(TAB_COUNT + QUICK_COUNT + ACTION_COUNT + QUICK_PRESET_COUNT + 2);

    if !layout.compact_watch {
        for tab in TimerCardModeTab::ALL {
            let is_active = tab == active_tab;
            let tip = match tab {
                TimerCardModeTab::Countdown => HoverTip::toggle(
                    is_active,
                    "倒计时（当前模式）",
                    "切换至倒计时",
                    "单击切换倒计时模式",
                ),
                TimerCardModeTab::Pomodoro => HoverTip::toggle(
                    is_active,
                    "番茄钟（当前模式）",
                    "切换至番茄钟",
                    "单击切换番茄钟模式",
                ),
                TimerCardModeTab::Stopwatch => HoverTip::toggle(
                    is_active,
                    "正计时（当前模式）",
                    "切换至正计时",
                    "单击切换正计时模式",
                ),
            };
            controls.push(
                ActionControl::new(
                    TimerCardControlId::Tab(tab),
                    layout.tab_rects[tab.index()],
                    tab.icon(),
                    tip,
                    GestureBinding::click_only(),
                )
                .active(is_active),
            );
        }
    }

    for slot in TimerQuickSlot::ALL {
        let (tip, active) = match slot {
            TimerQuickSlot::Pin => (
                HoverTip::toggle(pinned, "取消置顶", "置顶卡片", "单击切换窗口置顶"),
                pinned,
            ),
            TimerQuickSlot::Close => (
                HoverTip::new("关闭计时器卡片", "单击隐藏卡片，可在设置或右键重新开启"),
                false,
            ),
        };
        controls.push(
            ActionControl::new(
                TimerCardControlId::Quick(slot),
                layout.quick_rects[slot.index()],
                slot.icon(),
                tip,
                GestureBinding::click_only(),
            )
            .active(active),
        );
    }

    if let Some(lbl_rect) = layout.task_label_rect {
        controls.push(ActionControl::new(
            TimerCardControlId::TaskLabel,
            lbl_rect,
            IconId::Timer,
            HoverTip::new("任务标签", "单击循环切换预设标签（专注/休息/会议/泡茶）"),
            GestureBinding::click_only(),
        ));
    }

    for slot in TimerControlSlot::ALL {
        let rect = layout.action_rects[slot.index()];
        if rect.w <= 0.0 || rect.h <= 0.0 {
            continue;
        }
        let (tip, gestures, disabled) = match slot {
            TimerControlSlot::Reset => (
                HoverTip::new("重置计时", "单击重置当前计时器与计次记录"),
                GestureBinding::click_only(),
                false,
            ),
            TimerControlSlot::ToggleRun => {
                if display.is_stopwatch {
                    (
                        HoverTip::toggle(
                            display.is_running,
                            "暂停正计时",
                            "开始正计时",
                            "单击开始或暂停正计时",
                        ),
                        GestureBinding::click_only(),
                        false,
                    )
                } else {
                    (
                        HoverTip::toggle(
                            display.is_running,
                            "暂停计时",
                            "开始计时",
                            "单击开始/暂停 · 滚轮 ±1 分钟",
                        ),
                        GestureBinding::click_and_wheel(),
                        false,
                    )
                }
            }
            TimerControlSlot::SkipOrLap => {
                if display.is_stopwatch {
                    (
                        HoverTip::new("记录计次（Lap）", "运行中单击记录当前单圈时间"),
                        GestureBinding::click_only(),
                        !display.is_running,
                    )
                } else if display.is_pomodoro {
                    (
                        HoverTip::new("跳过当前阶段", "单击进入下一番茄钟阶段"),
                        GestureBinding::click_only(),
                        false,
                    )
                } else {
                    (
                        HoverTip::new("跳过阶段（仅番茄钟）", "切换到番茄钟模式后可用"),
                        GestureBinding::click_only(),
                        true,
                    )
                }
            }
            TimerControlSlot::Presets => (
                HoverTip::new("预设与菜单", "单击打开预设时长与计时器选项"),
                GestureBinding::click_only(),
                false,
            ),
        };
        controls.push(
            ActionControl::new(
                TimerCardControlId::Action(slot),
                rect,
                slot.icon(display.is_running, display.is_stopwatch),
                tip,
                gestures,
            )
            .disabled(disabled),
        );
    }

    if layout.show_presets {
        for (idx, rect) in layout.preset_rects.iter().enumerate() {
            controls.push(ActionControl::new(
                TimerCardControlId::Preset(idx),
                *rect,
                IconId::Timer,
                HoverTip::new(
                    format!("快速开始 {}", QUICK_PRESET_LABELS[idx]),
                    "单击立即以该时长开始倒计时",
                ),
                GestureBinding::click_only(),
            ));
        }
    }

    if let Some(clear_rect) = layout.clear_laps_rect {
        controls.push(ActionControl::new(
            TimerCardControlId::ClearLaps,
            clear_rect,
            IconId::Close,
            HoverTip::new("清空计次", "单击清除全部已记录单圈"),
            GestureBinding::click_only(),
        ));
    }

    controls
}
