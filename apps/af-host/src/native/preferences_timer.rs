//! 计时器内联编辑栏高频快捷补丁（从 `preferences.rs` 拆出以满足 SLOC 棘轮门禁）。

use af_contract::settings::{
    PluginAccentOverride, PluginSurfaceOverride, TimerSettings, TimerSizeTier, TimerVisualStyle,
};
use af_skin::parse_hex_rgba;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct TimerQuickPatch {
    pub size_tier: Option<TimerSizeTier>,
    pub visual_style: Option<TimerVisualStyle>,
    pub focus_minutes: Option<u16>,
    pub short_break_minutes: Option<u16>,
    pub long_break_minutes: Option<u16>,
    pub auto_advance: Option<bool>,
    pub notify_on_complete: Option<bool>,
    pub sound_on_complete: Option<bool>,
    pub task_label: Option<String>,
    pub show_desktop_card: Option<bool>,
    pub accent_override: Option<PluginAccentOverride>,
    pub surface_override: Option<PluginSurfaceOverride>,
}

macro_rules! merge_opt {
    ($dst:expr, $src:expr, $( $field:ident ),+ $(,)?) => {
        $(
            if $src.$field.is_some() {
                $dst.$field = $src.$field;
            }
        )+
    };
}

macro_rules! apply_opt {
    ($dirty:ident; $( $dst:expr => $src:expr ),+ $(,)?) => {
        $(
            if let Some(val) = $src {
                if $dst != val {
                    $dst = val;
                    $dirty = true;
                }
            }
        )+
    };
}

impl TimerQuickPatch {
    pub(in crate::native) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(in crate::native) fn merge(&mut self, other: Self) {
        merge_opt!(
            self,
            other,
            size_tier,
            visual_style,
            focus_minutes,
            short_break_minutes,
            long_break_minutes,
            auto_advance,
            notify_on_complete,
            sound_on_complete,
            task_label,
            show_desktop_card,
            accent_override,
            surface_override,
        );
    }

    pub(in crate::native) fn apply_to(&self, timer: &mut TimerSettings) -> bool {
        let mut dirty = false;
        apply_opt!(dirty;
            timer.size_tier => self.size_tier,
            timer.visual_style => self.visual_style,
            timer.focus_minutes => self.focus_minutes.map(|v| v.clamp(1, 120)),
            timer.short_break_minutes => self.short_break_minutes.map(|v| v.clamp(1, 60)),
            timer.long_break_minutes => self.long_break_minutes.map(|v| v.clamp(1, 90)),
            timer.auto_advance => self.auto_advance,
            timer.notify_on_complete => self.notify_on_complete,
            timer.sound_on_complete => self.sound_on_complete,
            timer.show_desktop_card => self.show_desktop_card,
            timer.surface_override => self.surface_override,
        );
        if let Some(raw_label) = &self.task_label {
            let trimmed: String = raw_label
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect();
            if timer.task_label != trimmed {
                timer.task_label = trimmed;
                dirty = true;
            }
        }
        if let Some(ov) = &self.accent_override
            && is_valid_accent_override(ov)
            && timer.accent_override != *ov
        {
            timer.accent_override = ov.clone();
            dirty = true;
        }
        dirty
    }
}

pub(super) fn is_valid_accent_override(ov: &PluginAccentOverride) -> bool {
    match ov {
        PluginAccentOverride::Custom { hex } => parse_hex_rgba(hex).is_ok(),
        _ => true,
    }
}
