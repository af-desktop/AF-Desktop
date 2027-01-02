//! 任务栏编辑微工具条动作分发与防抖合批落盘（内存态即时预览 + 120ms `DebouncedCommit`）。

use std::time::{Duration, Instant};

use af_contract::settings::{PluginAccentOverride, QuickControlButton};
use af_widgets::ui::{DEFAULT_UI_DEBOUNCE, DebouncedCommit};

use super::{EditToolbarAction, apply_no_media_unit_toggle};
use crate::native::{
    media::Client as MediaClient,
    preferences::{MediaBarQuickPatch, MetricsQuickPatch, Preferences, TimerQuickPatch},
};

/// 跨三插件的编辑微工具条待持久化合批载荷。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::native) struct EditToolbarPersistBatch {
    pub media_bar: MediaBarQuickPatch,
    pub metrics: MetricsQuickPatch,
    pub timer: TimerQuickPatch,
}

impl EditToolbarPersistBatch {
    pub(in crate::native) fn is_empty(&self) -> bool {
        self.media_bar.is_empty() && self.metrics.is_empty() && self.timer.is_empty()
    }

    pub(in crate::native) fn merge(&mut self, other: Self) {
        self.media_bar.merge(other.media_bar);
        self.metrics.merge(other.metrics);
        self.timer.merge(other.timer);
    }

    pub(in crate::native) fn dispatch(self, media_client: &MediaClient) {
        if !self.media_bar.is_empty() {
            media_client.save_media_bar_quick_patch(self.media_bar);
        }
        if !self.metrics.is_empty() {
            media_client.save_metrics_quick_patch(self.metrics);
        }
        if !self.timer.is_empty() {
            media_client.save_timer_quick_patch(self.timer);
        }
    }
}

/// 包装 `af_widgets::ui::DebouncedCommit`，负责高频滑块/滚轮防抖合批落盘与即时刷盘。
pub(in crate::native) struct EditToolbarDebouncer {
    commit: DebouncedCommit<EditToolbarPersistBatch>,
}

impl Default for EditToolbarDebouncer {
    fn default() -> Self {
        Self::new()
    }
}

impl EditToolbarDebouncer {
    pub(in crate::native) const fn new() -> Self {
        Self {
            commit: DebouncedCommit::new(DEFAULT_UI_DEBOUNCE),
        }
    }

    pub(in crate::native) fn enqueue(
        &mut self,
        batch: EditToolbarPersistBatch,
        debounced: bool,
        now: Instant,
        media_client: &MediaClient,
    ) {
        if batch.is_empty() {
            return;
        }
        self.commit.schedule_with(now, |prev| {
            let mut merged = prev.unwrap_or_default();
            merged.merge(batch);
            merged
        });
        if !debounced {
            self.flush_now(media_client);
        }
    }

    pub(in crate::native) fn poll_flush(&mut self, now: Instant, media_client: &MediaClient) {
        if let Some(batch) = self.commit.poll_ready(now) {
            batch.dispatch(media_client);
        }
    }

    pub(in crate::native) fn flush_now(&mut self, media_client: &MediaClient) {
        if let Some(batch) = self.commit.flush() {
            batch.dispatch(media_client);
        }
    }

    pub(in crate::native) fn remaining(&self, now: Instant) -> Option<Duration> {
        self.commit.remaining(now)
    }
}

/// 快捷编辑动作的内存态即时应用结果。
pub(in crate::native) struct QuickApplyOutcome {
    pub updated: Preferences,
    pub batch: EditToolbarPersistBatch,
    pub debounced: bool,
    pub sync_islands: bool,
    pub mark_hosts_dirty: bool,
}

/// 将不涉及布局增删的快捷编辑动作即时应用到内存态 `Preferences`，并生成对应持久化补丁。
///
/// 返回 `None` 表示动作未引起变化或应由宿主外壳处理（如布局重置/完成编辑/对齐切换）。
pub(in crate::native) fn apply_quick_action(
    prefs: &Preferences,
    action: EditToolbarAction,
) -> Option<QuickApplyOutcome> {
    let mut mb = MediaBarQuickPatch::default();
    let mut mt = MetricsQuickPatch::default();
    let mut tm = TimerQuickPatch::default();
    let mut debounced = false;
    let mut sync_islands = false;
    let mut mark_hosts_dirty = true;

    match action {
        // 布局（高频参数）
        EditToolbarAction::SetAutoWidthMinDip(v) => {
            mb.auto_width_min_dip = Some(v);
            debounced = true;
            sync_islands = prefs.media_bar.auto_width;
        }
        EditToolbarAction::SetAutoWidthMaxDip(v) => {
            mb.auto_width_max_dip = Some(v);
            debounced = true;
            sync_islands = prefs.media_bar.auto_width;
        }
        EditToolbarAction::SetTextLayout(v) => mb.text_layout = Some(v),
        EditToolbarAction::SetTextAlign(v) => mb.text_align = Some(v),
        EditToolbarAction::ToggleMarqueeEnabled => {
            mb.marquee_enabled = Some(!prefs.media_bar.marquee_enabled);
        }
        EditToolbarAction::SetCoverProgress(v) => mb.cover_progress = Some(v),
        EditToolbarAction::ToggleCoverCompact => {
            mb.cover_compact = Some(!prefs.media_bar.cover_compact);
        }
        EditToolbarAction::ToggleNoMediaUnit(toggle) => {
            let mut next_units = prefs.media_bar.no_media_main_units.clone();
            if !apply_no_media_unit_toggle(&mut next_units, toggle) {
                return None;
            }
            mb.no_media_main_units = Some(next_units);
            sync_islands = true;
        }
        // 外观
        EditToolbarAction::SetTheme(theme) => mb.theme = Some(theme.to_owned()),
        EditToolbarAction::SetSurfaceMode(mode) => mb.surface_mode = Some(mode),
        EditToolbarAction::SetFrostTint(tint) => mb.frost_tint = Some(tint),
        EditToolbarAction::SetFrostStrength(v) => {
            mb.frost_strength = Some(v);
            debounced = true;
        }
        EditToolbarAction::SetBlurredCoverStyle(style) => mb.blurred_cover_style = Some(style),
        EditToolbarAction::ToggleTaskbarBorder => {
            mb.taskbar_border = Some(!prefs.appearance.taskbar_border);
        }
        EditToolbarAction::ToggleBottomProgressBar => {
            mb.bottom_progress_bar = Some(!prefs.media_bar.bottom_progress_bar);
        }
        EditToolbarAction::SetMediaBarAccentMode(mode) => {
            mb.accent_override = Some(
                mode.into_override(
                    prefs
                        .media_bar
                        .accent_override
                        .custom_hex()
                        .or(prefs.appearance.custom_accent_hex.as_deref()),
                ),
            );
        }
        EditToolbarAction::SetMediaBarAccentHex(hex) => {
            mb.accent_override = Some(PluginAccentOverride::Custom {
                hex: hex.to_owned(),
            });
        }
        EditToolbarAction::SetIconPack(pack) => mb.icon_pack = Some(pack.to_owned()),
        EditToolbarAction::SetButtonIconSizeDip(v) => {
            mb.button_icon_size_dip = Some(v);
            debounced = true;
        }
        EditToolbarAction::SetFontFamily(fam) => {
            mb.font_family = Some(fam.map(str::to_owned));
            debounced = true;
        }
        EditToolbarAction::SetFontWeight(w) => {
            mb.font_weight = Some(w);
            debounced = true;
        }
        EditToolbarAction::SetTextScalePercent(v) => {
            mb.text_scale_percent = Some(v);
            debounced = true;
        }
        // 歌词
        EditToolbarAction::SetLyricsLines(n) => mb.lyrics_lines = Some(n),
        EditToolbarAction::ToggleLyricsWordByWord => {
            mb.lyrics_word_by_word = Some(!prefs.media_bar.lyrics_word_by_word);
        }
        EditToolbarAction::ApplyLyricsPreset(preset) => {
            mb.lyrics_word_effect_preset = Some(preset);
            debounced = true;
        }
        EditToolbarAction::ToggleLyricsTranslation => {
            mb.lyrics_translation = Some(!prefs.media_bar.lyrics_translation);
        }
        EditToolbarAction::ToggleLyricsRomanization => {
            mb.lyrics_romanization = Some(!prefs.media_bar.lyrics_romanization);
        }
        EditToolbarAction::ToggleLyricsSimplified => {
            mb.lyrics_simplified = Some(!prefs.media_bar.lyrics_simplified);
        }
        EditToolbarAction::ToggleLyricsAutoColor => {
            let next_auto = !prefs.media_bar.lyrics_auto_color;
            mb.lyrics_auto_color = Some(next_auto);
            if !next_auto && prefs.media_bar.lyrics_custom_highlight_hex.is_none() {
                mb.lyrics_custom_highlight_hex =
                    Some(Some(af_skin::LYRIC_HIGHLIGHT_SWATCH_HEXES[0].to_owned()));
            }
        }
        EditToolbarAction::SetLyricsCustomHighlightHex(hex) => {
            mb.lyrics_auto_color = Some(false);
            mb.lyrics_custom_highlight_hex = Some(Some(hex.to_owned()));
        }
        EditToolbarAction::SetLyricsGranularity(g) => mb.lyrics_highlight_granularity = Some(g),
        EditToolbarAction::SetLyricsFill(f) => mb.lyrics_fill_style = Some(f),
        EditToolbarAction::SetLyricsMotion(m) => mb.lyrics_motion_style = Some(m),
        EditToolbarAction::SetLyricsSpringLiftTenthsPx(v) => {
            mb.lyrics_spring_lift_tenths_px = Some(v);
            debounced = true;
        }
        EditToolbarAction::ToggleLyricsWordGlow => {
            mb.lyrics_word_glow = Some(!prefs.media_bar.lyrics_word_glow);
        }
        EditToolbarAction::SetLyricsGlowStrength(v) => {
            mb.lyrics_glow_strength = Some(v);
            debounced = true;
        }
        EditToolbarAction::ToggleLyricsUnsungDefocus => {
            mb.lyrics_unsung_defocus = Some(!prefs.media_bar.lyrics_unsung_defocus);
        }
        EditToolbarAction::SetLyricsInactiveBlurTenthsPx(v) => {
            mb.lyrics_inactive_blur_tenths_px = Some(v);
            debounced = true;
        }
        // 频谱
        EditToolbarAction::SetSpectrumStyle(style) => {
            mb.spectrum_style = Some(style);
            debounced = true;
            sync_islands = true;
        }
        EditToolbarAction::SetSpectrumColorMode(mode) => mb.spectrum_color_mode = Some(mode),
        EditToolbarAction::SetSpectrumSourceMode(src) => mb.spectrum_source = Some(src),
        EditToolbarAction::ToggleSpectrumIgnoreEndpointMute => {
            mb.spectrum_ignore_endpoint_mute = Some(!prefs.media_bar.spectrum_ignore_endpoint_mute);
        }
        EditToolbarAction::SetSpectrumBands(v) => {
            mb.spectrum_bands = Some(v);
            debounced = true;
            sync_islands = true;
        }
        EditToolbarAction::SetSpectrumFps(v) => {
            mb.spectrum_fps = Some(v);
            debounced = true;
        }
        EditToolbarAction::SetSpectrumSensitivity(v) => {
            mb.spectrum_sensitivity = Some(v);
            debounced = true;
        }
        // 交互与通知
        EditToolbarAction::SetHoverControlsMode(mode) => mb.hover_mode = Some(mode),
        EditToolbarAction::SetCoverHoverMode(mode) => mb.cover_hover = Some(mode),
        EditToolbarAction::ToggleTooltipEnabled => {
            mb.tooltip_enabled = Some(!prefs.media_bar.tooltip_enabled);
            mark_hosts_dirty = false;
        }
        EditToolbarAction::ToggleTrackToastEnabled => {
            mb.notifications_enabled = Some(!prefs.notifications.enabled);
            mark_hosts_dirty = false;
        }
        EditToolbarAction::SetTrackToastAnchor(anchor) => {
            mb.notifications_anchor = Some(anchor);
            debounced = true;
            mark_hosts_dirty = false;
        }
        EditToolbarAction::ToggleQuickControlButton(btn) => {
            let mut next = prefs.media_bar.quick_control_buttons.clone();
            if let Some(pos) = next.iter().position(|&b| b == btn) {
                next.remove(pos);
            } else {
                next.push(btn);
            }
            let ordered: Vec<QuickControlButton> = QuickControlButton::ALL
                .into_iter()
                .filter(|b| next.contains(b))
                .collect();
            mb.quick_control_buttons = Some(ordered);
        }
        // 性能监控（物种 B：指标增减、轮播/并列、样式变化立即重算严丝合缝岛宽）
        EditToolbarAction::ToggleMetricKind(kind) => {
            let mut next = prefs.metrics.enabled_metrics.clone();
            if let Some(pos) = next.iter().position(|&k| k == kind) {
                if next.len() <= 1 {
                    return None;
                }
                next.remove(pos);
            } else {
                next.push(kind);
            }
            mt.enabled_metrics = Some(next);
            sync_islands = true;
        }
        EditToolbarAction::SetMetricsMode(mode) => {
            mt.mode = Some(mode);
            sync_islands = true;
        }
        EditToolbarAction::SetMetricsStyle(style) => {
            mt.style = Some(style);
            debounced = true;
            sync_islands = true;
        }
        EditToolbarAction::SetMetricsCycleIntervalSecs(secs) => {
            mt.cycle_interval_secs = Some(secs);
            debounced = true;
        }
        EditToolbarAction::SetMetricsAccentMode(mode) => {
            mt.accent_override = Some(
                mode.into_override(
                    prefs
                        .metrics
                        .accent_override
                        .custom_hex()
                        .or(prefs.appearance.custom_accent_hex.as_deref()),
                ),
            );
        }
        EditToolbarAction::SetMetricsAccentHex(hex) => {
            mt.accent_override = Some(PluginAccentOverride::Custom {
                hex: hex.to_owned(),
            });
        }
        EditToolbarAction::SetMetricsSurfaceOverride(ov) => {
            mt.surface_override = Some(ov);
        }
        // 计时器（物种 B：挡位切换立即重算严丝合缝岛宽）
        EditToolbarAction::SetTimerSizeTier(tier) => {
            tm.size_tier = Some(tier);
            sync_islands = true;
        }
        EditToolbarAction::SetTimerVisualStyle(style) => {
            tm.visual_style = Some(style);
            sync_islands = true;
        }
        EditToolbarAction::SetTimerFocusMinutes(m) => {
            tm.focus_minutes = Some(m);
            debounced = true;
            mark_hosts_dirty = false;
        }
        EditToolbarAction::SetTimerShortBreakMinutes(m) => {
            tm.short_break_minutes = Some(m);
            debounced = true;
            mark_hosts_dirty = false;
        }
        EditToolbarAction::SetTimerLongBreakMinutes(m) => {
            tm.long_break_minutes = Some(m);
            debounced = true;
            mark_hosts_dirty = false;
        }
        EditToolbarAction::ToggleTimerAutoAdvance => {
            tm.auto_advance = Some(!prefs.timer.auto_advance);
            mark_hosts_dirty = false;
        }
        EditToolbarAction::ToggleTimerNotifyOnComplete => {
            tm.notify_on_complete = Some(!prefs.timer.notify_on_complete);
            mark_hosts_dirty = false;
        }
        EditToolbarAction::ToggleTimerSoundOnComplete => {
            tm.sound_on_complete = Some(!prefs.timer.sound_on_complete);
            mark_hosts_dirty = false;
        }
        EditToolbarAction::ToggleTimerShowDesktopCard => {
            tm.show_desktop_card = Some(!prefs.timer.show_desktop_card);
            mark_hosts_dirty = false;
        }
        EditToolbarAction::SetTimerAccentMode(mode) => {
            tm.accent_override = Some(
                mode.into_override(
                    prefs
                        .timer
                        .accent_override
                        .custom_hex()
                        .or(prefs.appearance.custom_accent_hex.as_deref()),
                ),
            );
        }
        EditToolbarAction::SetTimerAccentHex(hex) => {
            tm.accent_override = Some(PluginAccentOverride::Custom {
                hex: hex.to_owned(),
            });
        }
        EditToolbarAction::SetTimerSurfaceOverride(ov) => {
            tm.surface_override = Some(ov);
        }
        // 宿主外壳负责的动作
        EditToolbarAction::SetPlacement(_)
        | EditToolbarAction::ToggleAutoWidth
        | EditToolbarAction::ToggleUnit(_)
        | EditToolbarAction::FlushPending
        | EditToolbarAction::ResetDefault
        | EditToolbarAction::OpenMoreSettings
        | EditToolbarAction::Done => return None,
    }

    let mut updated = prefs.clone();
    if !mb.is_empty() {
        updated = updated.with_media_bar_quick_patch(&mb);
    }
    if !mt.is_empty() {
        updated = updated.with_metrics_quick_patch(&mt);
    }
    if !tm.is_empty() {
        updated = updated.with_timer_quick_patch(&tm);
    }
    let changed = updated.appearance != prefs.appearance
        || updated.media_bar != prefs.media_bar
        || updated.notifications != prefs.notifications
        || updated.metrics != prefs.metrics
        || updated.timer != prefs.timer;
    if !changed {
        return None;
    }

    Some(QuickApplyOutcome {
        updated,
        batch: EditToolbarPersistBatch {
            media_bar: mb,
            metrics: mt,
            timer: tm,
        },
        debounced,
        sync_islands,
        mark_hosts_dirty,
    })
}
