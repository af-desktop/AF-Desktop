//! 内联编辑浮卡单击命中 → 强类型动作映射表。

use af_skin::{ACCENT_SWATCH_HEXES, LYRIC_HIGHLIGHT_SWATCH_HEXES};
use af_widgets::ui::CyclePart;

use super::{
    EditToolbarAction, EditToolbarHit, EditToolbarState, media_bar_tabs_ext::cycle_step_action,
};

pub(super) fn click_action(
    st: &EditToolbarState,
    hit: EditToolbarHit,
) -> Option<EditToolbarAction> {
    use EditToolbarAction as A;
    use EditToolbarHit as H;
    Some(match hit {
        H::Placement(v) => A::SetPlacement(v),
        H::AutoWidth => A::ToggleAutoWidth,
        H::TextLayout(v) => A::SetTextLayout(v),
        H::TextAlign(v) => A::SetTextAlign(v),
        H::MarqueeEnabled => A::ToggleMarqueeEnabled,
        H::CoverProgress(v) => A::SetCoverProgress(v),
        H::CoverCompact => A::ToggleCoverCompact,
        H::Toggle(v) => A::ToggleUnit(v),
        H::NoMediaToggle(v) => A::ToggleNoMediaUnit(v),
        H::ThemePreset(p) => A::SetTheme(p.theme_id()),
        H::SurfaceMode(v) => A::SetSurfaceMode(v),
        H::FrostTint(v) => A::SetFrostTint(v),
        H::BlurredCoverStyle(v) => A::SetBlurredCoverStyle(v),
        H::TaskbarBorder => A::ToggleTaskbarBorder,
        H::BottomProgressBar => A::ToggleBottomProgressBar,
        H::MediaBarAccentMode(m) => A::SetMediaBarAccentMode(m),
        H::AccentSwatch(i) => A::SetMediaBarAccentHex(ACCENT_SWATCH_HEXES.get(i as usize)?),
        H::IconPack(p) => A::SetIconPack(p.pack_id()),
        H::LyricsLines(v) => A::SetLyricsLines(v),
        H::LyricsWordByWord => A::ToggleLyricsWordByWord,
        H::LyricsTranslation => A::ToggleLyricsTranslation,
        H::LyricsRomanization => A::ToggleLyricsRomanization,
        H::LyricsSimplified => A::ToggleLyricsSimplified,
        H::LyricsAutoColor => A::ToggleLyricsAutoColor,
        H::LyricsHighlightSwatch(i) => {
            A::SetLyricsCustomHighlightHex(LYRIC_HIGHLIGHT_SWATCH_HEXES.get(i as usize)?)
        }
        H::LyricsGranularity(v) => A::SetLyricsGranularity(v),
        H::LyricsFill(v) => A::SetLyricsFill(v),
        H::LyricsMotion(v) => A::SetLyricsMotion(v),
        H::LyricsWordGlow => A::ToggleLyricsWordGlow,
        H::LyricsUnsungDefocus => A::ToggleLyricsUnsungDefocus,
        H::SpectrumColorMode(v) => A::SetSpectrumColorMode(v),
        H::SpectrumSourceMode(v) => A::SetSpectrumSourceMode(v),
        H::SpectrumIgnoreMute => A::ToggleSpectrumIgnoreEndpointMute,
        H::HoverMode(v) => A::SetHoverControlsMode(v),
        H::CoverHover(v) => A::SetCoverHoverMode(v),
        H::TooltipEnabled => A::ToggleTooltipEnabled,
        H::TrackToastEnabled => A::ToggleTrackToastEnabled,
        H::QuickControl(v) => A::ToggleQuickControlButton(v),
        H::MetricKind(v) => A::ToggleMetricKind(v),
        H::MetricsMode(v) => A::SetMetricsMode(v),
        H::MetricsAccentMode(m) => A::SetMetricsAccentMode(m),
        H::MetricsAccentSwatch(i) => A::SetMetricsAccentHex(ACCENT_SWATCH_HEXES.get(i as usize)?),
        H::MetricsSurfaceOverride(ov) => A::SetMetricsSurfaceOverride(ov),
        H::TimerSizeTier(t) => A::SetTimerSizeTier(t),
        H::TimerVisualStyle(s) => A::SetTimerVisualStyle(s),
        H::TimerAutoAdvance => A::ToggleTimerAutoAdvance,
        H::TimerNotifyOnComplete => A::ToggleTimerNotifyOnComplete,
        H::TimerSoundOnComplete => A::ToggleTimerSoundOnComplete,
        H::TimerShowDesktopCard => A::ToggleTimerShowDesktopCard,
        H::TimerAccentMode(m) => A::SetTimerAccentMode(m),
        H::TimerAccentSwatch(i) => A::SetTimerAccentHex(ACCENT_SWATCH_HEXES.get(i as usize)?),
        H::TimerSurfaceOverride(ov) => A::SetTimerSurfaceOverride(ov),
        H::ResetDefault => A::ResetDefault,
        H::MoreSettings => A::OpenMoreSettings,
        H::Done => A::Done,
        c if c.is_cycle() => cycle_step_action(
            st,
            c,
            if c.cycle_part() == Some(CyclePart::Prev) {
                -1
            } else {
                1
            },
        )?,
        _ => return None,
    })
}
