use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Duration;

use af_audio::device::Direction;
use af_contract::{
    Command, ErrorCode, Failure, Reply, StartupState,
    diagnostics::home,
    input::DeviceHotkey,
    settings::{
        AccentSource, AppearanceSettings, ApplyResult, ApplyStatus, Language, Mode, Mutation,
        PreferenceChanges, Settings, Snapshot,
    },
};
use af_skin::{SystemEnv, parse_hex_rgba};
use gpui_kit::{
    actions,
    component::{
        self, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
        WindowExt as _,
        button::{Button, ButtonVariant, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        scroll::ScrollableElement as _,
        slider::{SliderEvent, SliderState, SliderValue},
        theme::{Theme, ThemeMode},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    ipc, launch_safe_mode,
    pages::{
        self, CORE_PAGES, GroupId, MediaSubTab, PLUGIN_CONFIG_MOUNTS, PageId,
        shortcuts::{
            HotkeyRecordOutcome, evaluate_hotkey_record, hotkey_conflicts_with_other,
            modifiers_to_mask,
        },
    },
    search::{self, InlineToggle, SearchEntry},
    skin_bridge::{self, SkinSignature},
    text::{self, Locale, Text},
    ui,
};

actions!(af_settings, [FocusSearch, ClearSearch]);

pub(crate) fn run() {
    gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.bind_keys([
                KeyBinding::new("ctrl-f", FocusSearch, Some("af-settings")),
                KeyBinding::new("escape", ClearSearch, Some("af-settings")),
            ]);
            let locale = Locale::resolve(Language::System);
            component::set_locale(locale.kit());
            let mut options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1020.), px(700.)),
                    cx,
                ))),
                window_min_size: Some(size(px(740.), px(500.))),
                ..Default::default()
            };
            if let Some(titlebar) = options.titlebar.as_mut() {
                titlebar.title = Some(locale.get(text::TITLE).into());
            }
            if gpui_kit::open_window(options, cx, |window, cx| {
                let handle = window.window_handle();
                let view = cx.new(|cx| {
                    let initial_light = ThemeMode::from(cx.window_appearance()) == ThemeMode::Light;
                    let search_input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(locale.get(text::SEARCH_PLACEHOLDER))
                    });
                    let search_sub =
                        cx.subscribe(&search_input, |view: &mut SettingsWindow, _, event, cx| {
                            if matches!(event, InputEvent::Focus | InputEvent::Change) {
                                view.cancel_hotkey_recording(cx);
                            }
                            if matches!(event, InputEvent::Change) {
                                cx.notify();
                            }
                        });
                    let mut view = SettingsWindow {
                        locale,
                        window: Some(handle),
                        focus_handle: Some(cx.focus_handle()),
                        hotkey_focus_handle: Some(cx.focus_handle()),
                        search_input: Some(search_input),
                        accent_hex_input: None,
                        lyrics_hi_hex_input: None,
                        lyrics_base_hex_input: None,
                        _subscriptions: vec![search_sub],
                        cached_system_env: SystemEnv {
                            system_light: initial_light,
                            ..SystemEnv::default()
                        },
                        ..Default::default()
                    };
                    cx.observe_window_appearance(
                        window,
                        |view: &mut SettingsWindow, window, cx| {
                            view.on_window_appearance_changed(window, cx);
                        },
                    )
                    .detach();
                    cx.observe_window_activation(
                        window,
                        |view: &mut SettingsWindow, window, cx| {
                            if window.is_window_active() {
                                view.refresh_system_env(cx);
                            } else {
                                view.dragging_sliders.clear();
                                view.cancel_hotkey_recording(cx);
                            }
                        },
                    )
                    .detach();
                    view.sync_chrome_in(Some(window), cx);
                    view.refresh_system_env(cx);
                    view.load(cx);
                    view
                });
                let owner = view.clone();
                let window_id = handle.window_id();
                cx.on_window_closed(move |cx, closed| {
                    if closed == window_id {
                        owner.update(cx, |view, cx| {
                            if view.connection.as_ref().is_some_and(|c| {
                                c.draft.appearance.accent_source == AccentSource::Custom
                            }) {
                                view.commit_accent_hex(cx);
                            }
                            if view
                                .connection
                                .as_ref()
                                .is_some_and(|c| !c.draft.components.media_bar.lyrics_auto_color)
                            {
                                view.commit_lyrics_hi_hex(cx);
                                view.commit_lyrics_base_hex(cx);
                            }
                            view.closing = true;
                            view.window = None;
                            if let Some(cancel) = view.bus_cancel.take() {
                                cancel.cancel();
                            }
                            view.bus_watcher = None;
                            view.env_probe_task = None;
                            view.pending_external = None;
                            view.submit_next(cx);
                            view.exit_if_drained(cx);
                        });
                        cx.spawn(async move |cx: &mut AsyncApp| {
                            cx.background_executor()
                                .timer(Duration::from_millis(1_100))
                                .await;
                            cx.update(|cx| cx.quit());
                        })
                        .detach();
                        let _ = std::thread::Builder::new()
                            .name("af-settings-exit-guard".into())
                            .spawn(|| {
                                std::thread::sleep(Duration::from_millis(1_400));
                                std::process::exit(0);
                            });
                    }
                })
                .detach();
                view
            })
            .is_err()
            {
                af_diagnostics::warning("AF-CRASH-006", "settings_window_open_failed");
                cx.quit();
                return;
            }
            cx.activate(true);
        });
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum SliderKey {
    CardOverlayOpacity,
    ButtonIconSizeDip,
    TextScalePercent,
    FrostStrength,
    AutoWidthMinDip,
    AutoWidthMaxDip,
    LyricsSpringLiftTenthsPx,
    LyricsGlowRadiusPx,
    LyricsGlowStrength,
    LyricsInactiveBlurTenthsPx,
    SpectrumBands,
    SpectrumFps,
    SpectrumSensitivity,
    MetricsCycleIntervalSecs,
    TimerFocusMinutes,
    TimerShortBreakMinutes,
    TimerLongBreakMinutes,
}

impl SliderKey {
    pub(crate) const fn spec(self) -> (f32, f32, f32) {
        match self {
            Self::CardOverlayOpacity => (0.0, 50.0, 1.0),
            Self::ButtonIconSizeDip => (14.0, 26.0, 1.0),
            Self::TextScalePercent => (80.0, 130.0, 1.0),
            Self::FrostStrength => (0.0, 100.0, 1.0),
            Self::AutoWidthMinDip => (120.0, 600.0, 10.0),
            Self::AutoWidthMaxDip => (280.0, 1200.0, 10.0),
            Self::LyricsSpringLiftTenthsPx => (10.0, 90.0, 5.0),
            Self::LyricsGlowRadiusPx => (0.0, 28.0, 1.0),
            Self::LyricsGlowStrength => (0.0, 100.0, 5.0),
            Self::LyricsInactiveBlurTenthsPx => (0.0, 40.0, 1.0),
            Self::SpectrumBands => (9.0, 48.0, 1.0),
            Self::SpectrumFps => (5.0, 30.0, 1.0),
            Self::SpectrumSensitivity => (10.0, 400.0, 5.0),
            Self::MetricsCycleIntervalSecs => (2.0, 30.0, 1.0),
            Self::TimerFocusMinutes => (1.0, 90.0, 1.0),
            Self::TimerShortBreakMinutes => (1.0, 30.0, 1.0),
            Self::TimerLongBreakMinutes => (5.0, 60.0, 1.0),
        }
    }

    pub(crate) fn read_from(self, draft: &Settings) -> f32 {
        let (min, max, _) = self.spec();
        let raw = match self {
            Self::CardOverlayOpacity => f32::from(draft.appearance.card_overlay_opacity),
            Self::ButtonIconSizeDip => f32::from(draft.appearance.button_icon_size_dip),
            Self::TextScalePercent => f32::from(draft.appearance.text_scale_percent),
            Self::FrostStrength => f32::from(draft.appearance.frost_strength),
            Self::AutoWidthMinDip => f32::from(draft.components.media_bar.auto_width_min_dip),
            Self::AutoWidthMaxDip => f32::from(draft.components.media_bar.auto_width_max_dip),
            Self::LyricsSpringLiftTenthsPx => {
                f32::from(draft.components.media_bar.lyrics_spring_lift_tenths_px)
            }
            Self::LyricsGlowRadiusPx => f32::from(draft.components.media_bar.lyrics_glow_radius_px),
            Self::LyricsGlowStrength => f32::from(draft.components.media_bar.lyrics_glow_strength),
            Self::LyricsInactiveBlurTenthsPx => {
                f32::from(draft.components.media_bar.lyrics_inactive_blur_tenths_px)
            }
            Self::SpectrumBands => f32::from(draft.components.media_bar.spectrum_bands),
            Self::SpectrumFps => f32::from(draft.components.media_bar.spectrum_fps),
            Self::SpectrumSensitivity => f32::from(draft.components.media_bar.spectrum_sensitivity),
            Self::MetricsCycleIntervalSecs => f32::from(draft.metrics.cycle_interval_secs),
            Self::TimerFocusMinutes => f32::from(draft.timer.focus_minutes),
            Self::TimerShortBreakMinutes => f32::from(draft.timer.short_break_minutes),
            Self::TimerLongBreakMinutes => f32::from(draft.timer.long_break_minutes),
        };
        raw.clamp(min, max)
    }

    pub(crate) fn write_to(self, draft: &mut Settings, raw: f32) -> bool {
        let (min, max, _) = self.spec();
        let clamped = raw.clamp(min, max).round();
        match self {
            Self::CardOverlayOpacity => {
                let next = clamped as u8;
                if draft.appearance.card_overlay_opacity == next {
                    return false;
                }
                draft.appearance.card_overlay_opacity = next;
                true
            }
            Self::ButtonIconSizeDip => {
                let next = clamped as u8;
                if draft.appearance.button_icon_size_dip == next {
                    return false;
                }
                draft.appearance.button_icon_size_dip = next;
                true
            }
            Self::TextScalePercent => {
                let next = clamped as u8;
                if draft.appearance.text_scale_percent == next {
                    return false;
                }
                draft.appearance.text_scale_percent = next;
                true
            }
            Self::FrostStrength => {
                let next = clamped as u8;
                if draft.appearance.frost_strength == next {
                    return false;
                }
                draft.appearance.frost_strength = next;
                true
            }
            Self::AutoWidthMinDip => {
                let next = clamped as u16;
                if draft.components.media_bar.auto_width_min_dip == next {
                    return false;
                }
                draft.components.media_bar.auto_width_min_dip = next;
                if next > draft.components.media_bar.auto_width_max_dip {
                    draft.components.media_bar.auto_width_max_dip = next;
                }
                true
            }
            Self::AutoWidthMaxDip => {
                let next = clamped as u16;
                if draft.components.media_bar.auto_width_max_dip == next {
                    return false;
                }
                draft.components.media_bar.auto_width_max_dip = next;
                if next < draft.components.media_bar.auto_width_min_dip {
                    draft.components.media_bar.auto_width_min_dip = next;
                }
                true
            }
            Self::LyricsSpringLiftTenthsPx => {
                let next = clamped as u8;
                if draft.components.media_bar.lyrics_spring_lift_tenths_px == next {
                    return false;
                }
                draft.components.media_bar.lyrics_spring_lift_tenths_px = next;
                true
            }
            Self::LyricsGlowRadiusPx => {
                let next = clamped as u8;
                if draft.components.media_bar.lyrics_glow_radius_px == next {
                    return false;
                }
                draft.components.media_bar.lyrics_glow_radius_px = next;
                true
            }
            Self::LyricsGlowStrength => {
                let next = clamped as u8;
                if draft.components.media_bar.lyrics_glow_strength == next {
                    return false;
                }
                draft.components.media_bar.lyrics_glow_strength = next;
                true
            }
            Self::LyricsInactiveBlurTenthsPx => {
                let next = clamped as u8;
                if draft.components.media_bar.lyrics_inactive_blur_tenths_px == next {
                    return false;
                }
                draft.components.media_bar.lyrics_inactive_blur_tenths_px = next;
                true
            }
            Self::SpectrumBands => {
                let next = clamped as u8;
                if draft.components.media_bar.spectrum_bands == next {
                    return false;
                }
                draft.components.media_bar.spectrum_bands = next;
                true
            }
            Self::SpectrumFps => {
                let next = clamped as u8;
                if draft.components.media_bar.spectrum_fps == next {
                    return false;
                }
                draft.components.media_bar.spectrum_fps = next;
                true
            }
            Self::SpectrumSensitivity => {
                let next = clamped as u16;
                if draft.components.media_bar.spectrum_sensitivity == next {
                    return false;
                }
                draft.components.media_bar.spectrum_sensitivity = next;
                true
            }
            Self::MetricsCycleIntervalSecs => {
                let next = clamped as u8;
                if draft.metrics.cycle_interval_secs == next {
                    return false;
                }
                draft.metrics.cycle_interval_secs = next;
                true
            }
            Self::TimerFocusMinutes => {
                let next = clamped as u16;
                if draft.timer.focus_minutes == next {
                    return false;
                }
                draft.timer.focus_minutes = next;
                true
            }
            Self::TimerShortBreakMinutes => {
                let next = clamped as u16;
                if draft.timer.short_break_minutes == next {
                    return false;
                }
                draft.timer.short_break_minutes = next;
                true
            }
            Self::TimerLongBreakMinutes => {
                let next = clamped as u16;
                if draft.timer.long_break_minutes == next {
                    return false;
                }
                draft.timer.long_break_minutes = next;
                true
            }
        }
    }
}

struct Connection {
    instance_id: String,
    saved: Snapshot,
    draft: Settings,
}

#[derive(Default)]
pub(crate) struct SettingsWindow {
    pub(crate) locale: Locale,
    window: Option<AnyWindowHandle>,
    focus_handle: Option<FocusHandle>,
    hotkey_focus_handle: Option<FocusHandle>,
    search_input: Option<Entity<InputState>>,
    accent_hex_input: Option<Entity<InputState>>,
    lyrics_hi_hex_input: Option<Entity<InputState>>,
    lyrics_base_hex_input: Option<Entity<InputState>>,
    sliders: HashMap<SliderKey, Entity<SliderState>>,
    dragging_sliders: HashSet<SliderKey>,
    sliders_sync_pending: bool,
    _subscriptions: Vec<Subscription>,
    active_page: PageId,
    media_subtab: MediaSubTab,
    expanded_groups: BTreeSet<GroupId>,
    recording_hotkey: Option<Direction>,
    hotkey_record_hint: Option<Text>,
    connection: Option<Connection>,
    pub(crate) startup: Option<StartupState>,
    pub(crate) home: Option<home::Snapshot>,
    pub(crate) media_sources: Vec<String>,
    pub(crate) displays: Vec<String>,
    pub(crate) layout_edit_active: bool,
    busy: bool,
    pub(crate) exporting: bool,
    queued: VecDeque<Mutation>,
    in_flight: Option<(Mutation, bool)>,
    closing: bool,
    status: Option<Text>,
    diagnostic_id: Option<String>,
    exported: Option<std::path::PathBuf>,
    last_title: Option<&'static str>,
    cached_system_env: SystemEnv,
    env_probe_generation: u64,
    env_probe_task: Option<Task<()>>,
    last_skin_signature: Option<SkinSignature>,
    last_window_bg: Option<WindowBackgroundAppearance>,
    bus_cancel: Option<ipc::BusCancelToken>,
    bus_watcher: Option<Task<()>>,
    pending_external: Option<(String, u64)>,
}

#[cfg(test)]
impl SettingsWindow {
    pub(crate) fn test_stub() -> Self {
        Self::default()
    }
}

/// 规范化 Windows 文件夹路径并执行大小写不敏感去重（core/P2-16）。
pub(crate) fn normalize_folder_key(path: &str) -> String {
    let trimmed = path.trim().replace('/', "\\");
    let stripped = if trimmed.len() > 3 && trimmed.as_bytes().get(1) == Some(&b':') {
        trimmed.trim_end_matches('\\')
    } else {
        trimmed.as_str()
    };
    stripped.to_ascii_lowercase()
}

pub(crate) fn merge_lyrics_folders(
    existing: &mut Vec<String>,
    incoming: impl IntoIterator<Item = String>,
) {
    for raw in incoming {
        let trimmed = raw.trim().to_owned();
        if trimmed.is_empty() {
            continue;
        }
        let key = normalize_folder_key(&trimmed);
        if !existing
            .iter()
            .any(|item| normalize_folder_key(item) == key)
        {
            existing.push(trimmed);
        }
    }
}

impl SettingsWindow {
    pub(crate) fn active_page(&self) -> PageId {
        self.active_page
    }

    pub(crate) fn open_page(&mut self, page: PageId, cx: &mut Context<Self>) {
        self.active_page = page;
        self.dragging_sliders.clear();
        if page != PageId::Shortcuts {
            self.recording_hotkey = None;
            self.hotkey_record_hint = None;
        }
        cx.notify();
    }

    pub(crate) fn media_subtab(&self) -> MediaSubTab {
        self.media_subtab
    }

    pub(crate) fn set_media_subtab(&mut self, subtab: MediaSubTab, cx: &mut Context<Self>) {
        if self.media_subtab != subtab {
            self.media_subtab = subtab;
            self.dragging_sliders.clear();
            cx.notify();
        }
    }

    pub(crate) fn slider_state(&self, key: SliderKey) -> Option<&Entity<SliderState>> {
        self.sliders.get(&key)
    }

    pub(crate) fn recording_hotkey(&self) -> Option<Direction> {
        self.recording_hotkey
    }

    pub(crate) fn hotkey_record_hint(&self) -> Option<Text> {
        self.hotkey_record_hint
    }

    pub(crate) fn hotkey_focus_handle(&self) -> Option<&FocusHandle> {
        self.hotkey_focus_handle.as_ref()
    }

    pub(crate) fn start_hotkey_recording(
        &mut self,
        direction: Direction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.editable() {
            return;
        }
        self.recording_hotkey = Some(direction);
        self.hotkey_record_hint = None;
        if let Some(handle) = &self.hotkey_focus_handle {
            window.focus(handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn cancel_hotkey_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording_hotkey.take().is_some() || self.hotkey_record_hint.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn clear_hotkey(&mut self, direction: Direction, cx: &mut Context<Self>) {
        self.recording_hotkey = None;
        self.hotkey_record_hint = None;
        self.edit(cx, |draft| {
            draft
                .interaction
                .device_hotkeys
                .retain(|b| b.direction != direction);
        });
    }

    fn on_hotkey_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(direction) = self.recording_hotkey else {
            return;
        };
        let focused = self
            .hotkey_focus_handle
            .as_ref()
            .is_some_and(|h| h.is_focused(window));
        if !focused {
            self.cancel_hotkey_recording(cx);
            return;
        }
        cx.stop_propagation();
        let mods = &event.keystroke.modifiers;
        let mask = modifiers_to_mask(mods.control, mods.alt, mods.shift, mods.platform);
        match evaluate_hotkey_record(&event.keystroke.key, mask) {
            HotkeyRecordOutcome::Cancel => {
                self.cancel_hotkey_recording(cx);
            }
            HotkeyRecordOutcome::Clear => {
                self.clear_hotkey(direction, cx);
            }
            HotkeyRecordOutcome::IgnoreModifierOnly => {}
            HotkeyRecordOutcome::RequireModifier => {
                self.hotkey_record_hint = Some(text::HOTKEY_MOD_HINT);
                cx.notify();
            }
            HotkeyRecordOutcome::UnsupportedKey => {
                self.hotkey_record_hint = Some(text::HOTKEY_UNSUPPORTED_KEY);
                cx.notify();
            }
            HotkeyRecordOutcome::Bind { key, modifiers } => {
                let conflict = self.connection.as_ref().is_some_and(|c| {
                    hotkey_conflicts_with_other(
                        &c.draft.interaction.device_hotkeys,
                        direction,
                        key,
                        modifiers,
                    )
                });
                if conflict {
                    self.hotkey_record_hint = Some(text::HOTKEY_CONFLICT_HINT);
                    cx.notify();
                    return;
                }
                self.recording_hotkey = None;
                self.hotkey_record_hint = None;
                self.edit(cx, |draft| {
                    let list = &mut draft.interaction.device_hotkeys;
                    if let Some(existing) = list.iter_mut().find(|b| b.direction == direction) {
                        existing.key = key;
                        existing.modifiers = modifiers;
                    } else {
                        list.push(DeviceHotkey {
                            direction,
                            key,
                            modifiers,
                        });
                    }
                });
            }
        }
    }

    fn ensure_sliders_for_active_page(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.connection.as_ref().map(|c| c.draft.clone()) else {
            return;
        };
        let keys: &[SliderKey] = match self.active_page {
            PageId::Appearance => &[
                SliderKey::CardOverlayOpacity,
                SliderKey::ButtonIconSizeDip,
                SliderKey::TextScalePercent,
                SliderKey::FrostStrength,
            ],
            PageId::MediaControl => match self.media_subtab {
                MediaSubTab::Taskbar => &[SliderKey::AutoWidthMinDip, SliderKey::AutoWidthMaxDip],
                MediaSubTab::LyricsAndSources => &[
                    SliderKey::LyricsSpringLiftTenthsPx,
                    SliderKey::LyricsGlowRadiusPx,
                    SliderKey::LyricsGlowStrength,
                    SliderKey::LyricsInactiveBlurTenthsPx,
                ],
                MediaSubTab::Spectrum => &[
                    SliderKey::SpectrumBands,
                    SliderKey::SpectrumFps,
                    SliderKey::SpectrumSensitivity,
                ],
                MediaSubTab::DesktopCard => &[],
            },
            PageId::Timer => &[
                SliderKey::TimerFocusMinutes,
                SliderKey::TimerShortBreakMinutes,
                SliderKey::TimerLongBreakMinutes,
            ],
            PageId::Metrics => &[SliderKey::MetricsCycleIntervalSecs],
            PageId::General | PageId::Shortcuts | PageId::Plugins => &[],
        };
        for &key in keys {
            if self.sliders.contains_key(&key) {
                continue;
            }
            let (min, max, step) = key.spec();
            let initial = key.read_from(&draft);
            let state = cx.new(|_| {
                SliderState::new()
                    .min(min)
                    .max(max)
                    .step(step)
                    .default_value(SliderValue::Single(initial))
            });
            let sub = cx.subscribe(&state, move |view: &mut SettingsWindow, _, event, cx| {
                view.on_slider_event(key, event, cx);
            });
            self.sliders.insert(key, state);
            self._subscriptions.push(sub);
        }
    }

    fn on_slider_event(&mut self, key: SliderKey, event: &SliderEvent, cx: &mut Context<Self>) {
        let (raw, released) = match event {
            SliderEvent::Change(val) => (val.end(), false),
            SliderEvent::Release(val) => (val.end(), true),
        };
        if released {
            self.dragging_sliders.remove(&key);
        }
        if !self.editable() {
            return;
        }
        let changed = self.connection.as_ref().is_some_and(|c| {
            let mut probe = c.draft.clone();
            key.write_to(&mut probe, raw)
        });
        if changed {
            if !released {
                self.dragging_sliders.insert(key);
            }
            self.edit(cx, |draft| {
                key.write_to(draft, raw);
            });
            if matches!(key, SliderKey::AutoWidthMinDip | SliderKey::AutoWidthMaxDip) {
                self.sync_sliders_from_draft(cx);
            }
        }
    }

    fn sync_sliders_from_draft(&mut self, cx: &mut Context<Self>) {
        self.sync_sliders_from_draft_in(None, cx);
    }

    fn sync_sliders_from_draft_in(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(draft) = self.connection.as_ref().map(|c| c.draft.clone()) else {
            self.sliders_sync_pending = false;
            return;
        };
        let updates: Vec<(Entity<SliderState>, f32)> = self
            .sliders
            .iter()
            .filter(|(key, _)| !self.dragging_sliders.contains(key))
            .filter_map(|(&key, state)| {
                let target = key.read_from(&draft);
                let current = state.read(cx).value().end();
                ((current - target).abs() > 0.001).then(|| (state.clone(), target))
            })
            .collect();
        if updates.is_empty() {
            self.sliders_sync_pending = false;
            return;
        }
        if let Some(window) = window {
            for (state, target) in updates {
                state.update(cx, |s, cx| {
                    s.set_value(SliderValue::Single(target), window, cx);
                });
            }
            self.sliders_sync_pending = false;
            return;
        }
        let Some(handle) = self.window else {
            self.sliders_sync_pending = true;
            return;
        };
        self.sliders_sync_pending = !handle
            .update(cx, |_, window, cx| {
                for (state, target) in updates {
                    state.update(cx, |s, cx| {
                        s.set_value(SliderValue::Single(target), window, cx);
                    });
                }
            })
            .is_ok();
    }

    pub(crate) fn is_group_expanded(&self, group: GroupId) -> bool {
        self.expanded_groups.contains(&group)
    }

    pub(crate) fn toggle_group(&mut self, group: GroupId, cx: &mut Context<Self>) {
        if !self.expanded_groups.insert(group) {
            self.expanded_groups.remove(&group);
        }
        cx.notify();
    }

    pub(crate) fn accent_hex_input(&self) -> Option<&Entity<InputState>> {
        self.accent_hex_input.as_ref()
    }

    pub(crate) fn accent_hex_value(&self, cx: &App) -> String {
        self.accent_hex_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn ensure_accent_hex_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.accent_hex_input.is_some() {
            return;
        }
        let initial = self
            .connection
            .as_ref()
            .and_then(|c| c.draft.appearance.custom_accent_hex.clone());
        let accent_hex_input = cx.new(|cx| InputState::new(window, cx).placeholder("#0067C0"));
        if let Some(hex) = initial {
            accent_hex_input.update(cx, |state, cx| state.set_value(hex, window, cx));
        }
        let accent_sub = cx.subscribe(
            &accent_hex_input,
            |view: &mut SettingsWindow, _, event, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    view.commit_accent_hex(cx);
                } else if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        self.accent_hex_input = Some(accent_hex_input);
        self._subscriptions.push(accent_sub);
    }

    pub(crate) fn set_custom_accent_hex(
        &mut self,
        hex: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_accent_hex_input(window, cx);
        if let Some(input) = &self.accent_hex_input {
            input.update(cx, |state, cx| state.set_value(hex.clone(), window, cx));
        }
        self.edit(cx, |draft| {
            draft.appearance.accent_source = AccentSource::Custom;
            draft.appearance.custom_accent_hex = Some(hex);
        });
    }

    pub(crate) fn commit_accent_hex(&mut self, cx: &mut Context<Self>) {
        let Some(input) = &self.accent_hex_input else {
            return;
        };
        let raw = input.read(cx).value().trim().to_owned();
        if raw.is_empty() {
            return;
        }
        if parse_hex_rgba(&raw).is_err() {
            cx.notify();
            return;
        }
        let normalized = raw.to_ascii_uppercase();
        if self
            .connection
            .as_ref()
            .and_then(|c| c.draft.appearance.custom_accent_hex.as_deref())
            .is_some_and(|cur| cur.eq_ignore_ascii_case(&normalized))
        {
            return;
        }
        self.edit(cx, |draft| {
            draft.appearance.accent_source = AccentSource::Custom;
            draft.appearance.custom_accent_hex = Some(normalized);
        });
    }

    fn sync_single_hex_input(
        handle: AnyWindowHandle,
        input: &Entity<InputState>,
        desired: String,
        cx: &mut Context<Self>,
    ) {
        let input_for_focus = input.clone();
        let is_focused = handle
            .update(cx, |_, window, cx| {
                input_for_focus.read(cx).focus_handle(cx).is_focused(window)
            })
            .unwrap_or(false);
        if is_focused {
            return;
        }
        if !input.read(cx).value().eq_ignore_ascii_case(&desired) {
            let input_for_set = input.clone();
            let _ = handle.update(cx, |_, window, cx| {
                input_for_set.update(cx, |state, cx| state.set_value(desired, window, cx));
            });
        }
    }

    fn sync_accent_hex_input(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.window else {
            return;
        };
        let Some(input) = self.accent_hex_input.clone() else {
            return;
        };
        let Some(connection) = &self.connection else {
            return;
        };
        let desired = connection
            .draft
            .appearance
            .custom_accent_hex
            .clone()
            .unwrap_or_else(|| "#0067C0".into());
        Self::sync_single_hex_input(handle, &input, desired, cx);
    }

    pub(crate) fn lyrics_hi_hex_input(&self) -> Option<&Entity<InputState>> {
        self.lyrics_hi_hex_input.as_ref()
    }

    pub(crate) fn lyrics_hi_hex_value(&self, cx: &App) -> String {
        self.lyrics_hi_hex_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn ensure_lyrics_hi_hex_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lyrics_hi_hex_input.is_some() {
            return;
        }
        let initial = self
            .connection
            .as_ref()
            .and_then(|c| {
                c.draft
                    .components
                    .media_bar
                    .lyrics_custom_highlight_hex
                    .clone()
            })
            .unwrap_or_else(|| "#7CC0FF".into());
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("#7CC0FF"));
        input.update(cx, |state, cx| state.set_value(initial, window, cx));
        let sub = cx.subscribe(&input, |view: &mut SettingsWindow, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                view.commit_lyrics_hi_hex(cx);
            } else if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.lyrics_hi_hex_input = Some(input);
        self._subscriptions.push(sub);
    }

    pub(crate) fn set_lyrics_hi_hex(
        &mut self,
        hex: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_lyrics_hi_hex_input(window, cx);
        if let Some(input) = &self.lyrics_hi_hex_input {
            input.update(cx, |state, cx| state.set_value(hex.clone(), window, cx));
        }
        self.edit(cx, |draft| {
            draft.components.media_bar.lyrics_auto_color = false;
            draft.components.media_bar.lyrics_custom_highlight_hex = Some(hex);
        });
    }

    pub(crate) fn commit_lyrics_hi_hex(&mut self, cx: &mut Context<Self>) {
        let Some(input) = &self.lyrics_hi_hex_input else {
            return;
        };
        let raw = input.read(cx).value().trim().to_owned();
        if raw.is_empty() {
            return;
        }
        if parse_hex_rgba(&raw).is_err() {
            cx.notify();
            return;
        }
        let normalized = raw.to_ascii_uppercase();
        if self
            .connection
            .as_ref()
            .and_then(|c| {
                c.draft
                    .components
                    .media_bar
                    .lyrics_custom_highlight_hex
                    .as_deref()
            })
            .is_some_and(|cur| cur.eq_ignore_ascii_case(&normalized))
        {
            return;
        }
        self.edit(cx, |draft| {
            draft.components.media_bar.lyrics_auto_color = false;
            draft.components.media_bar.lyrics_custom_highlight_hex = Some(normalized);
        });
    }

    pub(crate) fn lyrics_base_hex_input(&self) -> Option<&Entity<InputState>> {
        self.lyrics_base_hex_input.as_ref()
    }

    pub(crate) fn lyrics_base_hex_value(&self, cx: &App) -> String {
        self.lyrics_base_hex_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn ensure_lyrics_base_hex_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lyrics_base_hex_input.is_some() {
            return;
        }
        let initial = self
            .connection
            .as_ref()
            .and_then(|c| c.draft.components.media_bar.lyrics_custom_base_hex.clone())
            .unwrap_or_else(|| "#9AA6BC".into());
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("#9AA6BC"));
        input.update(cx, |state, cx| state.set_value(initial, window, cx));
        let sub = cx.subscribe(&input, |view: &mut SettingsWindow, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                view.commit_lyrics_base_hex(cx);
            } else if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.lyrics_base_hex_input = Some(input);
        self._subscriptions.push(sub);
    }

    pub(crate) fn set_lyrics_base_hex(
        &mut self,
        hex: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_lyrics_base_hex_input(window, cx);
        if let Some(input) = &self.lyrics_base_hex_input {
            input.update(cx, |state, cx| state.set_value(hex.clone(), window, cx));
        }
        self.edit(cx, |draft| {
            draft.components.media_bar.lyrics_auto_color = false;
            draft.components.media_bar.lyrics_custom_base_hex = Some(hex);
        });
    }

    pub(crate) fn commit_lyrics_base_hex(&mut self, cx: &mut Context<Self>) {
        let Some(input) = &self.lyrics_base_hex_input else {
            return;
        };
        let raw = input.read(cx).value().trim().to_owned();
        if raw.is_empty() {
            return;
        }
        if parse_hex_rgba(&raw).is_err() {
            cx.notify();
            return;
        }
        let normalized = raw.to_ascii_uppercase();
        if self
            .connection
            .as_ref()
            .and_then(|c| {
                c.draft
                    .components
                    .media_bar
                    .lyrics_custom_base_hex
                    .as_deref()
            })
            .is_some_and(|cur| cur.eq_ignore_ascii_case(&normalized))
        {
            return;
        }
        self.edit(cx, |draft| {
            draft.components.media_bar.lyrics_auto_color = false;
            draft.components.media_bar.lyrics_custom_base_hex = Some(normalized);
        });
    }

    fn sync_lyrics_hex_inputs(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.window else {
            return;
        };
        let Some((desired_hi, desired_base)) = self.connection.as_ref().map(|c| {
            let mb = &c.draft.components.media_bar;
            (
                mb.lyrics_custom_highlight_hex
                    .clone()
                    .unwrap_or_else(|| "#7CC0FF".into()),
                mb.lyrics_custom_base_hex
                    .clone()
                    .unwrap_or_else(|| "#9AA6BC".into()),
            )
        }) else {
            return;
        };
        if let Some(hi) = self.lyrics_hi_hex_input.clone() {
            Self::sync_single_hex_input(handle, &hi, desired_hi, cx);
        }
        if let Some(base) = self.lyrics_base_hex_input.clone() {
            Self::sync_single_hex_input(handle, &base, desired_base, cx);
        }
    }

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_hotkey_recording(cx);
        if let Some(input) = &self.search_input {
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    fn on_clear_search(&mut self, _: &ClearSearch, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording_hotkey.is_some() {
            self.cancel_hotkey_recording(cx);
            return;
        }
        let Some(input) = &self.search_input else {
            cx.propagate();
            return;
        };
        if input.read(cx).value().is_empty() {
            cx.propagate();
            return;
        }
        input.update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    fn locate_search_entry(
        &mut self,
        entry: &'static SearchEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_page = entry.page;
        if let Some(subtab) = entry.subtab {
            self.media_subtab = subtab;
        }
        if let Some(group) = entry.group {
            self.expanded_groups.insert(group);
        }
        self.recording_hotkey = None;
        self.hotkey_record_hint = None;
        self.dragging_sliders.clear();
        if let Some(input) = &self.search_input {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        cx.notify();
    }

    fn inline_toggle_state(&self, draft: &Settings, kind: InlineToggle) -> (bool, bool) {
        let editable = self.editable();
        match kind {
            InlineToggle::TaskbarMode => (
                draft.display.enabled_modes.contains(&Mode::Taskbar),
                !editable,
            ),
            InlineToggle::AutoWidth => (draft.components.media_bar.auto_width, !editable),
            InlineToggle::DesktopCardMode => (
                draft.display.enabled_modes.contains(&Mode::DesktopCard),
                !editable,
            ),
            InlineToggle::PluginsEnabled => (draft.application.plugins_enabled, !editable),
            InlineToggle::CardLyrics => (
                pages::active_card(draft).is_none_or(|c| c.show_lyrics),
                !editable,
            ),
            InlineToggle::CardPinned => (
                pages::active_card(draft).is_some_and(|c| c.pinned),
                !editable,
            ),
            InlineToggle::TrackToast => (
                draft.media_and_notifications.notifications.enabled,
                !editable,
            ),
            InlineToggle::LyricsWordByWord => {
                (draft.components.media_bar.lyrics_word_by_word, !editable)
            }
            InlineToggle::Marquee => (draft.components.media_bar.marquee_enabled, !editable),
            InlineToggle::BottomProgress => {
                (draft.components.media_bar.bottom_progress_bar, !editable)
            }
            InlineToggle::TooltipEnabled => (draft.components.media_bar.tooltip_enabled, !editable),
            InlineToggle::LyricsTranslation => {
                (draft.components.media_bar.lyrics_translation, !editable)
            }
            InlineToggle::LyricsRomanization => {
                (draft.components.media_bar.lyrics_romanization, !editable)
            }
            InlineToggle::LyricsSimplified => {
                (draft.components.media_bar.lyrics_simplified, !editable)
            }
            InlineToggle::SpectrumIgnoreEndpointMute => (
                draft.components.media_bar.spectrum_ignore_endpoint_mute,
                !editable,
            ),
            InlineToggle::NeteaseSource => {
                (draft.media_and_notifications.netease_source, !editable)
            }
            InlineToggle::KugouSource => (draft.media_and_notifications.kugou_source, !editable),
            InlineToggle::Startup => (
                self.startup == Some(StartupState::Enabled),
                !self.can_start_independent_action()
                    || !matches!(
                        self.startup,
                        Some(StartupState::Disabled | StartupState::Enabled)
                    ),
            ),
        }
    }

    fn apply_inline_toggle(&mut self, kind: InlineToggle, value: bool, cx: &mut Context<Self>) {
        match kind {
            InlineToggle::TaskbarMode => self.apply(
                Mutation::SetMode {
                    mode: Mode::Taskbar,
                    enabled: value,
                },
                cx,
            ),
            InlineToggle::AutoWidth => self.edit(cx, |d| d.components.media_bar.auto_width = value),
            InlineToggle::DesktopCardMode => self.apply(
                Mutation::SetMode {
                    mode: Mode::DesktopCard,
                    enabled: value,
                },
                cx,
            ),
            InlineToggle::PluginsEnabled => {
                self.edit(cx, |d| d.application.plugins_enabled = value)
            }
            InlineToggle::CardLyrics => self.edit(cx, |d| {
                pages::mutate_card(d, |c| c.show_lyrics = value);
            }),
            InlineToggle::CardPinned => self.edit(cx, |d| {
                pages::mutate_card(d, |c| c.pinned = value);
            }),
            InlineToggle::TrackToast => self.edit(cx, |d| {
                d.media_and_notifications.notifications.enabled = value
            }),
            InlineToggle::LyricsWordByWord => {
                self.edit(cx, |d| d.components.media_bar.lyrics_word_by_word = value)
            }
            InlineToggle::Marquee => {
                self.edit(cx, |d| d.components.media_bar.marquee_enabled = value)
            }
            InlineToggle::BottomProgress => {
                self.edit(cx, |d| d.components.media_bar.bottom_progress_bar = value)
            }
            InlineToggle::TooltipEnabled => {
                self.edit(cx, |d| d.components.media_bar.tooltip_enabled = value)
            }
            InlineToggle::LyricsTranslation => {
                self.edit(cx, |d| d.components.media_bar.lyrics_translation = value)
            }
            InlineToggle::LyricsRomanization => {
                self.edit(cx, |d| d.components.media_bar.lyrics_romanization = value)
            }
            InlineToggle::LyricsSimplified => {
                self.edit(cx, |d| d.components.media_bar.lyrics_simplified = value)
            }
            InlineToggle::SpectrumIgnoreEndpointMute => self.edit(cx, |d| {
                d.components.media_bar.spectrum_ignore_endpoint_mute = value
            }),
            InlineToggle::NeteaseSource => {
                self.edit(cx, |d| d.media_and_notifications.netease_source = value)
            }
            InlineToggle::KugouSource => {
                self.edit(cx, |d| d.media_and_notifications.kugou_source = value)
            }
            InlineToggle::Startup => self.set_startup(value, cx),
        }
    }

    pub(crate) fn toggle_layout_edit(&mut self, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let Some(instance_id) = self.connection.as_ref().map(|c| c.instance_id.clone()) else {
            self.status = Some(text::OFFLINE);
            cx.notify();
            return;
        };
        let target_active = !self.layout_edit_active;
        let task = cx.background_executor().spawn(async move {
            ipc::query_single(Command::LayoutEditSet {
                instance_id,
                active: target_active,
            })
        });
        cx.spawn(async move |owner, cx| {
            let result = task.await;
            let _ = owner.update(cx, |view, cx| {
                match result {
                    Ok(Ok(Reply::LayoutEdit {
                        instance_id,
                        active,
                    })) if view
                        .connection
                        .as_ref()
                        .is_some_and(|c| c.instance_id == instance_id) =>
                    {
                        view.layout_edit_active = active;
                        view.status = None;
                    }
                    _ => {
                        view.status = Some(text::FAILURE);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_safe_mode(&mut self, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async { launch_safe_mode().is_ok() });
        cx.spawn(async move |owner, cx| {
            let launched = task.await;
            if !launched {
                af_diagnostics::warning("AF-CRASH-006", "launch_failed");
                let _ = owner.update(cx, |view, cx| {
                    view.status = Some(text::FAILURE);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn open_logs(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async {
            match af_diagnostics::directory() {
                Some(path) => af_diagnostics::open_directory(&path).is_ok(),
                None => false,
            }
        });
        cx.spawn(async move |owner, cx| {
            let opened = task.await;
            if !opened {
                af_diagnostics::warning("AF-CRASH-003", "open_failed");
                let _ = owner.update(cx, |view, cx| {
                    view.status = Some(text::FAILURE);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn export_diagnostics(&mut self, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        self.exporting = true;
        self.status = None;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async { af_diagnostics::export_local() });
        cx.spawn(async move |owner, cx| {
            let result = task.await;
            let _ = owner.update(cx, |view, cx| {
                view.exporting = false;
                match result {
                    Ok(path) => {
                        view.exported = Some(path);
                        view.status = Some(text::DIAGNOSTICS_SAVED);
                    }
                    Err(_) => {
                        af_diagnostics::warning("AF-CRASH-002", "export_failed");
                        view.status = Some(text::FAILURE);
                    }
                }
                view.exit_if_drained(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn choose_quick_launch_files(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_independent_action() {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.locale.get(text::ADD_LAUNCH_FILE).into()),
        });
        self.busy = true;
        cx.spawn(async move |owner, cx| {
            let selection = picker.await;
            let _ = owner.update(cx, |view, cx| {
                view.busy = false;
                match selection {
                    Ok(Ok(Some(paths))) => {
                        let mut invalid = false;
                        view.edit(cx, |draft| {
                            let entries = &mut draft.components.quick_launch.entries;
                            for path in paths {
                                if let Ok(path) = path.into_os_string().into_string()
                                    && af_contract::settings::quick_launch_name(&path).is_some()
                                {
                                    if !entries
                                        .iter()
                                        .any(|entry| entry.eq_ignore_ascii_case(&path))
                                    {
                                        entries.push(path);
                                    }
                                } else {
                                    invalid = true;
                                }
                            }
                        });
                        if invalid {
                            view.status = Some(text::INVALID_LAUNCH_FILE);
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => view.status = Some(text::FAILURE),
                }
                view.exit_if_drained(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn choose_folders(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_independent_action() {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some(self.locale.get(text::ADD_FOLDER).into()),
        });
        self.busy = true;
        cx.spawn(async move |owner, cx| {
            let selection = picker.await;
            let _ = owner.update(cx, |view, cx| {
                view.busy = false;
                match selection {
                    Ok(Ok(Some(paths))) => view.edit(cx, |draft| {
                        let incoming = paths
                            .into_iter()
                            .filter_map(|p| p.into_os_string().into_string().ok());
                        merge_lyrics_folders(&mut draft.lyrics.folders, incoming);
                    }),
                    Ok(Ok(None)) => {}
                    _ => view.status = Some(text::FAILURE),
                }
                view.exit_if_drained(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn edit(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Settings)) {
        if !self.editable() {
            return;
        }
        if let Some(connection) = &self.connection {
            let mut next = connection.draft.clone();
            edit(&mut next);
            if let Some(changes) = PreferenceChanges::between(&connection.draft, &next) {
                self.apply(
                    Mutation::SetPreferences {
                        changes: Box::new(changes),
                    },
                    cx,
                );
            }
        }
    }

    pub(crate) fn editable(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| !connection.saved.read_only)
            && (!self.busy || self.in_flight.is_some())
    }

    pub(crate) fn has_defaults(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.saved.has_personal_defaults)
    }

    pub(crate) fn can_start_independent_action(&self) -> bool {
        self.editable() && !self.busy && self.queued.is_empty()
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.load_snapshot(false, cx);
    }

    /// `refresh_only = true` 仅重拉设置快照并保留已有启动项/项目信息/显示器列表，避免闪烁抖动（core/P2-15）。
    fn load_snapshot(&mut self, refresh_only: bool, cx: &mut Context<Self>) {
        self.request(Command::SettingsGet, !refresh_only, cx);
    }

    pub(crate) fn refresh_media(&mut self, cx: &mut Context<Self>) {
        if self.can_start_independent_action() {
            self.request(Command::MediaList, false, cx);
        }
    }

    /// 本地先做 `preview` + `normalize`，校验失败直接拒收而不破坏草稿与后续队列（core/P1-25）。
    fn stage_mutation(&mut self, mutation: Mutation) -> Result<(), Text> {
        if !self.editable() {
            return Err(text::READ_ONLY);
        }
        let Some(connection) = &mut self.connection else {
            return Err(text::OFFLINE);
        };
        let mut candidate = connection.draft.clone();
        if mutation.preview(&mut candidate).is_err() || candidate.normalize().is_err() {
            self.status = Some(text::INVALID);
            return Err(text::INVALID);
        }
        connection.draft = candidate;
        if let Mutation::SetPreferences { changes: newer } = &mutation
            && let Some(Mutation::SetPreferences { changes }) = self.queued.back_mut()
        {
            changes.merge((**newer).clone());
        } else {
            self.queued.push_back(mutation);
        }
        Ok(())
    }

    pub(crate) fn apply(&mut self, mutation: Mutation, cx: &mut Context<Self>) {
        if matches!(mutation, Mutation::Reset { .. }) {
            self.dragging_sliders.clear();
            self.sliders_sync_pending = true;
        }
        if self.stage_mutation(mutation).is_err() {
            cx.notify();
            return;
        }
        self.submit_next(cx);
        self.sync_chrome(cx);
        cx.notify();
    }

    fn submit_next(&mut self, cx: &mut Context<Self>) {
        if self.closing && !self.editable() {
            self.queued.clear();
            return;
        }
        if !self.busy
            && self.editable()
            && let Some(mutation) = self.queued.pop_front()
        {
            self.submit(mutation, false, cx);
        }
    }

    fn ready_to_exit(&self) -> bool {
        self.closing
            && !self.busy
            && !self.exporting
            && self.in_flight.is_none()
            && self.queued.is_empty()
    }

    fn exit_if_drained(&self, cx: &mut Context<Self>) {
        if self.ready_to_exit() {
            cx.quit();
        }
    }

    fn submit(&mut self, mutation: Mutation, retried: bool, cx: &mut Context<Self>) {
        let Some(connection) = &self.connection else {
            return;
        };
        let command = Command::SettingsApply {
            instance_id: connection.instance_id.clone(),
            revision: connection.saved.revision,
            mutation: mutation.clone(),
        };
        self.in_flight = Some((mutation, retried));
        self.request(command, false, cx);
    }

    pub(crate) fn set_startup(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.can_start_independent_action()
            && let Some(connection) = &self.connection
        {
            self.request(
                Command::StartupSet {
                    instance_id: connection.instance_id.clone(),
                    enabled,
                },
                false,
                cx,
            );
        }
    }

    fn handle_apply_failure(&mut self, code: Option<ErrorCode>) -> (bool, Text) {
        self.in_flight = None;
        match code {
            // 仅丢弃当前非法项，保留后续合法队列（core/P1-25）。
            Some(ErrorCode::SettingsInvalid) => {
                self.rebuild_draft();
                (false, text::INVALID)
            }
            Some(ErrorCode::WireVersion | ErrorCode::ResponseMismatch) => {
                self.queued.clear();
                self.rebuild_draft();
                (false, text::INCOMPATIBLE)
            }
            Some(ErrorCode::SettingsReadOnly | ErrorCode::SettingsInitialize) => {
                self.queued.clear();
                self.rebuild_draft();
                (false, text::READ_ONLY)
            }
            _ => {
                self.queued.clear();
                self.rebuild_draft();
                (true, text::SAVE_UNCONFIRMED)
            }
        }
    }

    fn request(&mut self, command: Command, include_related: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let loading = matches!(command, Command::SettingsGet);
        let applying = matches!(command, Command::SettingsApply { .. });
        self.busy = true;
        self.status = None;
        let task = cx.background_executor().spawn(async move {
            let (result, related) = if loading {
                let bundle = ipc::fetch_snapshot(include_related);
                (bundle.result, bundle.related)
            } else {
                (ipc::query_single(command), Vec::new())
            };
            let recover = applying
                && (result.is_err()
                    || matches!(
                        &result,
                        Ok(Err(Failure::Rejected(_))) | Ok(Err(Failure::Unavailable(_)))
                    ));
            let failure = match &result {
                Ok(Err(error)) => Some((
                    error.code(),
                    error.problem().request_id.map(|id| id.to_string()),
                )),
                _ => None,
            };
            let reply = result.ok().and_then(Result::ok);
            (reply, related, recover, failure)
        });
        cx.spawn(async move |owner, cx| {
            let (reply, related, recover, failure) = task.await;
            let _ = owner.update(cx, |view, cx| {
                view.busy = false;
                match reply {
                    Some(Reply::SettingsSnapshot {
                        instance_id,
                        snapshot,
                    }) => {
                        if include_related {
                            view.startup = None;
                            view.home = None;
                            view.media_sources.clear();
                            view.displays.clear();
                            view.layout_edit_active = false;
                        }
                        if view.pending_external.as_ref().is_some_and(|(id, rev)| {
                            id != &instance_id || snapshot.revision >= *rev
                        }) {
                            view.pending_external = None;
                        }
                        view.accept(instance_id, snapshot);
                        for reply in related {
                            view.accept_related(reply);
                        }
                        view.dragging_sliders.clear();
                        view.sync_accent_hex_input(cx);
                        view.sync_lyrics_hex_inputs(cx);
                        view.sync_sliders_from_draft(cx);
                        view.ensure_bus_watcher(cx);
                    }
                    Some(Reply::SettingsApplied {
                        instance_id,
                        result,
                    }) => {
                        if let Some(mutation) = view.finish_apply(instance_id, result) {
                            view.submit(mutation, true, cx);
                        }
                        view.rebuild_draft();
                        view.sync_accent_hex_input(cx);
                        view.sync_lyrics_hex_inputs(cx);
                        view.sync_sliders_from_draft(cx);
                    }
                    Some(
                        reply @ (Reply::Startup { .. }
                        | Reply::MediaList { .. }
                        | Reply::LayoutEdit { .. }),
                    ) => {
                        let startup = matches!(reply, Reply::Startup { .. });
                        let layout_edit = matches!(reply, Reply::LayoutEdit { .. });
                        if view.accept_related(reply) {
                            view.status = startup.then_some(text::SAVED);
                        } else if !layout_edit {
                            view.status = Some(text::FAILURE);
                        }
                    }
                    _ => {
                        view.diagnostic_id = failure.as_ref().and_then(|(_, id)| id.clone());
                        let code = failure.map(|(c, _)| c);
                        let (should_reload, status) = if applying {
                            view.handle_apply_failure(code)
                        } else {
                            if loading && include_related {
                                view.connection = None;
                            }
                            let status = match code {
                                Some(ErrorCode::WireVersion | ErrorCode::ResponseMismatch) => {
                                    text::INCOMPATIBLE
                                }
                                Some(ErrorCode::SettingsInvalid) => text::INVALID,
                                Some(
                                    ErrorCode::SettingsReadOnly | ErrorCode::SettingsInitialize,
                                ) => text::READ_ONLY,
                                _ if loading => text::OFFLINE,
                                _ if recover => text::SAVE_UNCONFIRMED,
                                _ => text::FAILURE,
                            };
                            (recover, status)
                        };
                        if view.closing {
                            if applying || should_reload {
                                view.queued.clear();
                            }
                        } else if should_reload {
                            view.load_snapshot(true, cx);
                        }
                        view.status = Some(status);
                    }
                }
                view.submit_next(cx);
                if !view.busy
                    && !view.closing
                    && view.in_flight.is_none()
                    && view.queued.is_empty()
                    && let Some((ext_instance, ext_revision)) = view.pending_external.take()
                    && view.is_external_newer(&ext_instance, ext_revision)
                {
                    view.load_snapshot(true, cx);
                }
                view.sync_chrome(cx);
                view.exit_if_drained(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn accept(&mut self, instance_id: String, saved: Snapshot) {
        self.locale = Locale::resolve(saved.current.application.language);
        component::set_locale(self.locale.kit());
        if saved.read_only {
            self.queued.clear();
            self.status = Some(text::READ_ONLY);
        }
        self.connection = Some(Connection {
            instance_id,
            draft: saved.current.clone(),
            saved,
        });
    }

    fn finish_apply(&mut self, instance_id: String, result: ApplyResult) -> Option<Mutation> {
        let attempt = self.in_flight.take();
        let conflict = result.status == ApplyStatus::Conflict;
        let writable = !result.snapshot.read_only;
        let mut retry = None;
        if conflict {
            if writable
                && let Some((mutation, false)) = attempt
                && let Some(connection) = &self.connection
                && connection.instance_id == instance_id
                && std::iter::once(&mutation)
                    .chain(&self.queued)
                    .all(|pending| {
                        scope_unchanged(
                            pending,
                            &connection.saved.current,
                            &result.snapshot.current,
                        )
                    })
            {
                retry = Some(mutation);
            } else {
                self.queued.clear();
            }
        }
        self.accept(instance_id, result.snapshot);
        if writable {
            self.status = Some(if conflict {
                text::CONFLICT
            } else {
                text::SAVED
            });
        }
        retry
    }

    fn rebuild_draft(&mut self) {
        if let Some(connection) = &mut self.connection {
            connection.draft.clone_from(&connection.saved.current);
            for mutation in self
                .in_flight
                .iter()
                .map(|(mutation, _)| mutation)
                .chain(&self.queued)
            {
                let _ = mutation.preview(&mut connection.draft);
            }
        }
    }

    fn accept_related(&mut self, reply: Reply) -> bool {
        let Some(connection) = &self.connection else {
            return false;
        };
        match reply {
            Reply::Startup { instance_id, state } if instance_id == connection.instance_id => {
                self.startup = Some(state)
            }
            Reply::Home {
                instance_id,
                snapshot,
            } if instance_id == connection.instance_id => self.home = Some(snapshot),
            Reply::Displays {
                instance_id,
                display_ids,
            } if instance_id == connection.instance_id => {
                self.displays = display_ids;
            }
            Reply::LayoutEdit {
                instance_id,
                active,
            } if instance_id == connection.instance_id => {
                self.layout_edit_active = active;
            }
            Reply::MediaList {
                instance_id,
                snapshot,
            } if instance_id == connection.instance_id => {
                self.media_sources = snapshot
                    .sessions
                    .into_iter()
                    .map(|session| session.source_id)
                    .collect();
                self.media_sources.sort_unstable();
                self.media_sources.dedup();
            }
            _ => return false,
        }
        true
    }

    fn ensure_bus_watcher(&mut self, cx: &mut Context<Self>) {
        if self.closing || self.bus_watcher.is_some() {
            return;
        }
        let (cancel, cancel_rx) = ipc::BusCancelToken::new();
        self.bus_cancel = Some(cancel);
        let task = cx.spawn(async move |owner, cx| {
            let mut bus = ipc::PersistentBus::new();
            loop {
                let step = cx
                    .background_executor()
                    .spawn({
                        let mut rx = cancel_rx.clone();
                        // Run single step on shared runtime; cancel token interrupts immediately.
                        async move {
                            let step = bus.next_event(&mut rx);
                            (bus, step)
                        }
                    })
                    .await;
                bus = step.0;
                let event = step.1;
                let mut backoff = None;
                let mut external: Option<(String, u64)> = None;
                let mut layout_edit_changed: Option<bool> = None;
                match event {
                    ipc::BusStep::Cancelled => break,
                    ipc::BusStep::SettingsChanged {
                        instance_id,
                        revision,
                    } => {
                        external = Some((instance_id, revision));
                    }
                    ipc::BusStep::LayoutEditChanged { active } => {
                        layout_edit_changed = Some(active);
                    }
                    ipc::BusStep::Error => {
                        backoff = Some(Duration::from_secs(1));
                    }
                }
                let keep_running = owner
                    .update(cx, |view, cx| {
                        if view.closing {
                            return false;
                        }
                        if let Some((instance_id, revision)) = external {
                            view.handle_external_settings_event(&instance_id, revision, cx);
                        }
                        if let Some(active) = layout_edit_changed
                            && view.layout_edit_active != active
                        {
                            view.layout_edit_active = active;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_running {
                    break;
                }
                if let Some(delay) = backoff {
                    if *cancel_rx.borrow() {
                        break;
                    }
                    cx.background_executor().timer(delay).await;
                }
            }
        });
        self.bus_watcher = Some(task);
    }

    fn handle_external_settings_event(
        &mut self,
        instance_id: &str,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        if self.record_external_event(instance_id, revision) {
            self.load_snapshot(true, cx);
        }
    }

    fn record_external_event(&mut self, instance_id: &str, revision: u64) -> bool {
        if !self.is_external_newer(instance_id, revision) {
            return false;
        }
        if self.busy || self.in_flight.is_some() || !self.queued.is_empty() {
            let should_replace = match &self.pending_external {
                Some((prev_id, prev_rev)) => prev_id != instance_id || revision > *prev_rev,
                None => true,
            };
            if should_replace {
                self.pending_external = Some((instance_id.to_owned(), revision));
            }
            return false;
        }
        self.pending_external = None;
        true
    }

    fn is_external_newer(&self, instance_id: &str, revision: u64) -> bool {
        if self.closing {
            return false;
        }
        match &self.connection {
            Some(connection) => {
                connection.instance_id != instance_id || revision > connection.saved.revision
            }
            None => true,
        }
    }

    #[cfg(test)]
    fn should_refresh_for_external(&self, instance_id: &str, revision: u64) -> bool {
        self.is_external_newer(instance_id, revision)
            && self.in_flight.is_none()
            && self.queued.is_empty()
    }

    fn on_window_appearance_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cached_system_env.system_light =
            ThemeMode::from(cx.window_appearance()) == ThemeMode::Light;
        self.sync_chrome_in(Some(window), cx);
        self.refresh_system_env(cx);
    }

    fn refresh_system_env(&mut self, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.env_probe_generation = self.env_probe_generation.wrapping_add(1);
        let generation = self.env_probe_generation;
        let fallback_light = ThemeMode::from(cx.window_appearance()) == ThemeMode::Light;
        let probe = cx
            .background_executor()
            .spawn(async move { skin_bridge::probe_system_env(fallback_light) });
        self.env_probe_task = Some(cx.spawn(async move |owner, cx| {
            let env = probe.await;
            let _ = owner.update(cx, |view, cx| {
                if view.apply_system_env_probe(generation, env) {
                    view.sync_chrome(cx);
                    cx.notify();
                }
            });
        }));
    }

    fn apply_system_env_probe(&mut self, generation: u64, env: SystemEnv) -> bool {
        if self.closing || generation != self.env_probe_generation || self.cached_system_env == env
        {
            return false;
        }
        self.cached_system_env = env;
        true
    }

    fn sync_chrome(&mut self, cx: &mut Context<Self>) {
        self.sync_chrome_in(None, cx);
    }

    fn sync_chrome_in(&mut self, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(connection) = &self.connection {
            self.locale = Locale::resolve(connection.draft.application.language);
            component::set_locale(self.locale.kit());
        }
        let title = self.locale.get(text::TITLE);
        if self.last_title != Some(title) {
            if let Some(w) = window.as_deref_mut() {
                w.set_window_title(title);
                self.last_title = Some(title);
            } else if let Some(handle) = self.window
                && handle
                    .update(cx, |_, w, _| w.set_window_title(title))
                    .is_ok()
            {
                self.last_title = Some(title);
            }
        }
        let default_appearance = AppearanceSettings::default();
        let appearance = self
            .connection
            .as_ref()
            .map_or(&default_appearance, |connection| {
                &connection.draft.appearance
            });
        let env = self.cached_system_env;
        let signature = skin_bridge::skin_signature(appearance, env);
        let skin = skin_bridge::resolve_appearance_skin(appearance, env);
        let desired_bg = skin_bridge::resolve_window_background(appearance, &skin, env);
        if !cx.has_global::<Theme>() || self.last_skin_signature.as_ref() != Some(&signature) {
            skin_bridge::apply_skin_to_gpui(&skin, cx);
            self.last_skin_signature = Some(signature);
        }
        if self.last_window_bg != Some(desired_bg) {
            if let Some(w) = window {
                w.set_background_appearance(desired_bg);
                self.last_window_bg = Some(desired_bg);
            } else if let Some(handle) = self.window
                && handle
                    .update(cx, |_, w, _| w.set_background_appearance(desired_bg))
                    .is_ok()
            {
                self.last_window_bg = Some(desired_bg);
            }
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mica_active = self
            .last_window_bg
            .is_some_and(|bg| bg != WindowBackgroundAppearance::Opaque);
        let sidebar_bg = if mica_active {
            theme.sidebar.opacity(0.45)
        } else {
            theme.sidebar
        };

        let mut nav = v_flex()
            .w(rems(13.5))
            .flex_shrink_0()
            .h_full()
            .bg(sidebar_bg)
            .border_r_1()
            .border_color(theme.border)
            .px_2p5()
            .py_3()
            .gap_3();

        let search_empty = self
            .search_input
            .as_ref()
            .is_none_or(|input| input.read(cx).value().trim().is_empty());

        let render_nav_item = |page: PageId, label: Text, icon: IconName, selected: bool| {
            div()
                .id(("nav-page", page as usize))
                .w_full()
                .px_2()
                .py_1p5()
                .rounded(theme.radius)
                .when(selected, |this| {
                    this.bg(theme.sidebar_accent)
                        .text_color(theme.sidebar_accent_foreground)
                        .font_medium()
                })
                .when(!selected, |this| {
                    this.text_color(theme.muted_foreground).hover(|s| {
                        s.bg(theme.muted.opacity(0.55))
                            .text_color(theme.sidebar_foreground)
                    })
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.active_page = page;
                    if page != PageId::Shortcuts {
                        this.recording_hotkey = None;
                        this.hotkey_record_hint = None;
                    }
                    if let Some(input) = &this.search_input
                        && !input.read(cx).value().is_empty()
                    {
                        input.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .w(px(3.))
                                .h(rems(1.0))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(if selected {
                                    theme.primary
                                } else {
                                    theme.transparent
                                }),
                        )
                        .child(Icon::new(icon).small())
                        .child(div().text_sm().truncate().child(self.locale.get(label))),
                )
        };

        // 第一层：AF-Desktop 全局外壳
        let mut core_group = v_flex().w_full().gap_0p5().child(
            div()
                .px_2p5()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(self.locale.get(text::SECTION_APP)),
        );
        for &page in CORE_PAGES {
            let selected = self.active_page == page && search_empty;
            core_group =
                core_group.child(render_nav_item(page, page.label(), page.icon(), selected));
        }
        nav = nav.child(core_group);

        // 第二层：多插件配置挂载区
        let default_settings = Settings::default();
        let settings_ref = self
            .connection
            .as_ref()
            .map_or(&default_settings, |c| &c.draft);
        let available_mounts: Vec<_> = PLUGIN_CONFIG_MOUNTS
            .iter()
            .filter(|mount| (mount.is_available)(settings_ref))
            .collect();
        if !available_mounts.is_empty() {
            let mut plugin_group = v_flex().w_full().gap_0p5().child(
                div()
                    .px_2p5()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.locale.get(text::SECTION_PLUGIN_CONFIGS)),
            );
            for mount in available_mounts {
                let selected = self.active_page == mount.page && search_empty;
                plugin_group = plugin_group.child(render_nav_item(
                    mount.page,
                    mount.label,
                    mount.icon.clone(),
                    selected,
                ));
            }
            nav = nav.child(plugin_group);
        }
        nav
    }

    fn render_search_results(
        &self,
        query: &str,
        draft: &Settings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let results = search::search_entries(query);
        let clear_btn = Button::new("clear-search-results")
            .ghost()
            .small()
            .label(self.locale.get(text::SEARCH_CLEAR))
            .on_click(cx.listener(|this, _, window, cx| {
                if let Some(input) = &this.search_input {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                }
                cx.notify();
            }))
            .into_any_element();

        let container = ui::page_container(format!("“{query}”"), Some(clear_btn));
        if results.is_empty() {
            return container
                .child(ui::card_group(
                    vec![ui::setting_row(
                        self.locale.get(text::SEARCH_EMPTY_TITLE),
                        None,
                        "",
                        None,
                        cx,
                    )],
                    cx,
                ))
                .into_any_element();
        }

        let owner = cx.entity().downgrade();
        let mut rows = Vec::with_capacity(results.len());
        for entry in results {
            let locate_owner = owner.clone();
            let locate = Button::new((ElementId::from("locate"), SharedString::from(entry.id)))
                .outline()
                .small()
                .label(self.locale.get(text::SEARCH_LOCATE))
                .on_click(move |_, window, cx| {
                    let _ = locate_owner.update(cx, |view, cx| {
                        view.locate_search_entry(entry, window, cx);
                    });
                });

            let row = if let Some(kind) = entry.inline_toggle {
                let (checked, disabled) = self.inline_toggle_state(draft, kind);
                let toggle_owner = owner.clone();
                ui::toggle_row(
                    (ElementId::from("search-row"), SharedString::from(entry.id)),
                    entry.title,
                    Some(SharedString::from(entry.section_path)),
                    checked,
                    disabled,
                    Some(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(locate)
                            .into_any_element(),
                    ),
                    move |next, _, cx| {
                        let _ = toggle_owner.update(cx, |view, cx| {
                            view.apply_inline_toggle(kind, next, cx);
                        });
                    },
                    cx,
                )
            } else {
                let locate_owner = owner.clone();
                ui::action_row(
                    (ElementId::from("search-row"), SharedString::from(entry.id)),
                    entry.title,
                    Some(SharedString::from(entry.section_path)),
                    locate,
                    None,
                    move |window, cx| {
                        let _ = locate_owner.update(cx, |view, cx| {
                            view.locate_search_entry(entry, window, cx);
                        });
                    },
                    cx,
                )
            };
            rows.push(row);
        }

        container.child(ui::card_group(rows, cx)).into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn confirm_mutation(
    locale: Locale,
    title: Text,
    description: Text,
    ok_text: Text,
    danger: bool,
    mutation: impl Fn() -> Mutation + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
    owner: WeakEntity<SettingsWindow>,
) {
    confirm_mutations(
        locale,
        title,
        description,
        ok_text,
        danger,
        move || vec![mutation()],
        window,
        cx,
        owner,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn confirm_mutations(
    locale: Locale,
    title: Text,
    description: Text,
    ok_text: Text,
    danger: bool,
    mutations: impl Fn() -> Vec<Mutation> + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
    owner: WeakEntity<SettingsWindow>,
) {
    let variant = if danger {
        ButtonVariant::Danger
    } else {
        ButtonVariant::Primary
    };
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let owner = owner.clone();
        let mutations = mutations.clone();
        dialog
            .confirm()
            .title(locale.get(title))
            .description(locale.get(description))
            .ok_text(locale.get(ok_text))
            .ok_variant(variant)
            .cancel_text(locale.get(text::CANCEL))
            .on_ok(move |_, _, cx| {
                let _ = owner.update(cx, |view, cx| {
                    if view.can_start_independent_action() {
                        for mutation in mutations() {
                            view.apply(mutation, cx);
                        }
                    }
                });
                true
            })
    });
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_chrome_in(Some(window), cx);
        if self.active_page == PageId::Appearance
            && self
                .connection
                .as_ref()
                .is_some_and(|c| c.draft.appearance.accent_source == AccentSource::Custom)
        {
            self.ensure_accent_hex_input(window, cx);
        }
        if self.active_page == PageId::MediaControl
            && self.media_subtab == MediaSubTab::LyricsAndSources
            && self
                .connection
                .as_ref()
                .is_some_and(|c| !c.draft.components.media_bar.lyrics_auto_color)
        {
            self.ensure_lyrics_hi_hex_input(window, cx);
            self.ensure_lyrics_base_hex_input(window, cx);
        }
        self.ensure_sliders_for_active_page(cx);
        if self.sliders_sync_pending {
            self.sync_sliders_from_draft_in(Some(window), cx);
        }
        let locale = self.locale;
        let query = self
            .search_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let mica_active = self
            .last_window_bg
            .is_some_and(|bg| bg != WindowBackgroundAppearance::Opaque);

        let status = if self.busy {
            Some(if self.connection.is_none() {
                text::CONNECTING
            } else {
                text::BUSY
            })
        } else {
            self.status
        };
        let message = status.map(|text| locale.get(text)).unwrap_or_default();
        let is_read_only = self.connection.as_ref().is_some_and(|c| c.saved.read_only);
        let is_offline = self.connection.is_none() && !self.busy;

        let root_bg = {
            let bg = cx.theme().background;
            if mica_active { bg.opacity(0.68) } else { bg }
        };
        let fg = cx.theme().foreground;
        let border = cx.theme().border;
        let muted_fg = cx.theme().muted_foreground;

        // 顶部常驻搜索栏
        let topbar = h_flex()
            .w_full()
            .flex_shrink_0()
            .h(rems(3.25))
            .px_4()
            .gap_3()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .w(rems(12.5))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(fg)
                            .child(locale.get(text::TITLE)),
                    )
                    .when(is_offline, |this| {
                        this.child(ui::danger_tag(locale.get(text::TAG_OFFLINE)))
                    })
                    .when(is_read_only, |this| {
                        this.child(ui::status_tag(locale.get(text::TAG_READ_ONLY), true))
                    }),
            )
            .child(div().flex_1().max_w(rems(28.)).when_some(
                self.search_input.as_ref(),
                |this, input| {
                    this.child(
                        Input::new(input)
                            .small()
                            .cleanable(true)
                            .prefix(IconName::Search),
                    )
                },
            ))
            .child(div().w(rems(4.)).flex_shrink_0());

        // 中部三段式侧边栏 + 稳定单列滚动区
        let content_inner: AnyElement = if let Some(connection) = &self.connection {
            if !query.is_empty() {
                self.render_search_results(&query, &connection.draft, cx)
            } else {
                pages::render_active_page(self, &connection.draft, cx.entity(), cx)
            }
        } else if self.busy {
            ui::skeleton_page(cx)
        } else {
            // 离线状态保持同样单列卡片骨架，避免跳动
            ui::page_container(locale.get(text::TITLE), None)
                .child(ui::card_group(
                    vec![ui::setting_row(
                        locale.get(text::OFFLINE),
                        None,
                        Button::new("reconnect-inline")
                            .outline()
                            .small()
                            .label(locale.get(text::RECONNECT))
                            .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                        Some(ui::danger_tag(locale.get(text::TAG_OFFLINE))),
                        cx,
                    )],
                    cx,
                ))
                .into_any_element()
        };

        let body = h_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_stretch()
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(v_flex().w_full().px_6().py_5().child(content_inner)),
            );

        // 底部固定高度状态条
        let footer = h_flex()
            .flex_shrink_0()
            .h(rems(2.25))
            .gap_3()
            .px_4()
            .items_center()
            .border_t_1()
            .border_color(border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(muted_fg)
                    .truncate()
                    .children((!message.is_empty()).then(|| {
                        div()
                            .id("save-status")
                            .role(Role::Status)
                            .aria_label(message)
                            .child(message)
                    })),
            )
            .children(
                self.diagnostic_id
                    .as_ref()
                    .map(|id| div().text_xs().text_color(muted_fg).child(id.clone())),
            )
            .children(self.exported.as_ref().map(|path| {
                div()
                    .text_xs()
                    .text_color(muted_fg)
                    .truncate()
                    .child(path.to_string_lossy().into_owned())
            }))
            .children(self.connection.is_none().then(|| {
                Button::new("reconnect")
                    .ghost()
                    .xsmall()
                    .label(locale.get(text::RECONNECT))
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.load(cx)))
            }));

        v_flex()
            .size_full()
            .key_context("af-settings")
            .when_some(self.focus_handle.as_ref(), |this, handle| {
                this.track_focus(handle)
            })
            .on_key_down(cx.listener(Self::on_hotkey_key_down))
            .on_action(cx.listener(Self::on_focus_search))
            .on_action(cx.listener(Self::on_clear_search))
            .bg(root_bg)
            .text_color(fg)
            .child(topbar)
            .child(body)
            .child(footer)
    }
}

fn scope_unchanged(mutation: &Mutation, before: &Settings, latest: &Settings) -> bool {
    match mutation {
        Mutation::SetMode { mode, .. } => {
            before.display.enabled_modes.contains(mode)
                == latest.display.enabled_modes.contains(mode)
        }
        Mutation::SetLayout {
            mode, display_id, ..
        } => {
            before.display.layout(display_id.trim(), *mode)
                == latest.display.layout(display_id.trim(), *mode)
        }
        Mutation::SetBehavior { unit, .. } => {
            before.components.behavior.get(unit) == latest.components.behavior.get(unit)
        }
        Mutation::SetPreferences { changes } => {
            let PreferenceChanges {
                appearance,
                lyrics,
                interaction,
                media_and_notifications,
                language,
                plugins_enabled,
                quick_launch,
                media_bar,
                audio_devices,
                plugins,
                timer,
                metrics,
                desktop_cards,
                floating_bar,
            } = &**changes;
            (appearance.is_none() || before.appearance == latest.appearance)
                && (lyrics.is_none() || before.lyrics == latest.lyrics)
                && (interaction.is_none() || before.interaction == latest.interaction)
                && (media_and_notifications.is_none()
                    || before.media_and_notifications == latest.media_and_notifications)
                && (language.is_none()
                    || before.application.language == latest.application.language)
                && (plugins_enabled.is_none()
                    || before.application.plugins_enabled == latest.application.plugins_enabled)
                && (quick_launch.is_none()
                    || before.components.quick_launch == latest.components.quick_launch)
                && (media_bar.is_none()
                    || before.components.media_bar == latest.components.media_bar)
                && (audio_devices.is_none() || before.audio_devices == latest.audio_devices)
                && (plugins.is_none() || before.plugins == latest.plugins)
                && (timer.is_none() || before.timer == latest.timer)
                && (metrics.is_none() || before.metrics == latest.metrics)
                && (desktop_cards.is_none()
                    || before.display.desktop_cards == latest.display.desktop_cards)
                && (floating_bar.is_none()
                    || before.display.floating_bar == latest.display.floating_bar)
        }
        Mutation::SaveDefaults | Mutation::ClearDefaults | Mutation::Reset { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{SettingsWindow, merge_lyrics_folders};
    use af_contract::{
        ErrorCode, Schema,
        settings::{
            AppearanceSettings, ApplyResult, ApplyStatus, Mode, Mutation, Origin,
            PreferenceChanges, SCHEMA, Settings, Snapshot,
        },
    };

    fn snapshot(revision: u64) -> Snapshot {
        Snapshot {
            schema: SCHEMA,
            format: Schema::Schema1,
            revision,
            origin: Origin::Primary,
            current: Settings::default(),
            has_personal_defaults: false,
            read_only: false,
            source_schema: None,
            read_only_reason: None,
        }
    }

    #[test]
    fn in_flight_write_allows_queued_edits_but_blocks_independent_actions() {
        let mut view = SettingsWindow::test_stub();
        view.accept("runtime".into(), snapshot(0));
        assert!(view.can_start_independent_action());

        view.busy = true;
        view.in_flight = Some((Mutation::SaveDefaults, false));
        assert!(view.editable());
        assert!(!view.can_start_independent_action());
    }

    #[test]
    fn conflicting_write_replays_once_and_keeps_the_authoritative_snapshot() {
        let mut view = SettingsWindow::test_stub();
        view.accept("runtime".into(), snapshot(0));
        let mut latest = snapshot(2);
        latest.current.appearance.taskbar_background = true;
        let action = Mutation::SetMode {
            mode: Mode::Floating,
            enabled: true,
        };
        view.in_flight = Some((action, false));
        let retry = view.finish_apply(
            "runtime".into(),
            ApplyResult {
                status: ApplyStatus::Conflict,
                snapshot: latest,
            },
        );
        let saved = &view.connection.as_ref().unwrap().saved;
        assert_eq!(saved.revision, 2);
        assert!(saved.current.appearance.taskbar_background);
        view.in_flight = Some((retry.expect("first conflict must retry"), true));
        view.rebuild_draft();
        assert!(
            view.connection
                .as_ref()
                .unwrap()
                .draft
                .display
                .enabled_modes
                .contains(&Mode::Floating)
        );
        assert!(
            view.finish_apply(
                "runtime".into(),
                ApplyResult {
                    status: ApplyStatus::Conflict,
                    snapshot: snapshot(3)
                }
            )
            .is_none()
        );
        view.rebuild_draft();
        assert!(
            !view
                .connection
                .as_ref()
                .unwrap()
                .draft
                .display
                .enabled_modes
                .contains(&Mode::Floating)
        );
    }

    #[test]
    fn changed_preference_group_cancels_stale_in_flight_and_queued_edits() {
        for queued in [false, true] {
            let mut view = SettingsWindow::test_stub();
            view.accept("runtime".into(), snapshot(0));
            let change = Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    appearance: Some(AppearanceSettings {
                        theme: AppearanceSettings::DARK_THEME.into(),
                        ..AppearanceSettings::default()
                    }),
                    ..PreferenceChanges::default()
                }),
            };
            view.in_flight = if queued {
                view.queued.push_back(change);
                Some((
                    Mutation::SetMode {
                        mode: Mode::DesktopCard,
                        enabled: true,
                    },
                    false,
                ))
            } else {
                Some((change, false))
            };
            let mut latest = snapshot(1);
            latest.current.appearance.taskbar_background = true;
            assert!(
                view.finish_apply(
                    "runtime".into(),
                    ApplyResult {
                        status: ApplyStatus::Conflict,
                        snapshot: latest,
                    }
                )
                .is_none()
            );
            assert!(view.queued.is_empty());
            view.rebuild_draft();
            let draft = &view.connection.as_ref().unwrap().draft;
            assert!(draft.appearance.taskbar_background);
            assert_eq!(draft.appearance.theme, AppearanceSettings::default().theme);
        }
    }

    #[test]
    fn settings_invalid_drops_only_current_item_and_preserves_valid_queue() {
        let mut view = SettingsWindow::test_stub();
        view.accept("runtime".into(), snapshot(0));

        // 1. 本地 normalize 拦下非法修改，不破坏现有草稿与队列
        let valid_mode = Mutation::SetMode {
            mode: Mode::Floating,
            enabled: true,
        };
        assert!(view.stage_mutation(valid_mode).is_ok());
        assert_eq!(view.queued.len(), 1);

        let invalid_pref = Mutation::SetPreferences {
            changes: Box::new(PreferenceChanges {
                appearance: Some(AppearanceSettings {
                    frost_strength: 150,
                    ..AppearanceSettings::default()
                }),
                ..Default::default()
            }),
        };
        assert!(view.stage_mutation(invalid_pref).is_err());
        assert_eq!(view.queued.len(), 1);
        assert_eq!(
            view.connection
                .as_ref()
                .unwrap()
                .draft
                .appearance
                .frost_strength,
            50
        );

        // 2. 服务端返回 SettingsInvalid 时仅丢 in_flight，保留 queued 中的合法项
        view.in_flight = Some((
            Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    appearance: Some(AppearanceSettings {
                        theme: "bad-remote".into(),
                        ..AppearanceSettings::default()
                    }),
                    ..Default::default()
                }),
            },
            false,
        ));
        let (reload, _) = view.handle_apply_failure(Some(ErrorCode::SettingsInvalid));
        assert!(!reload);
        assert!(view.in_flight.is_none());
        assert_eq!(view.queued.len(), 1);
        assert!(
            view.connection
                .as_ref()
                .unwrap()
                .draft
                .display
                .enabled_modes
                .contains(&Mode::Floating)
        );
    }

    #[test]
    fn merge_lyrics_folders_deduplicates_case_insensitively_and_normalizes_slashes() {
        let mut folders = vec![r"D:\Music\Lyrics\".to_owned()];
        merge_lyrics_folders(
            &mut folders,
            [
                r"d:/music/lyrics".to_owned(),
                r"D:\MUSIC\LYRICS\".to_owned(),
                r"E:\Lrc".to_owned(),
                "   ".to_owned(),
            ],
        );
        assert_eq!(folders, vec![r"D:\Music\Lyrics\", r"E:\Lrc"]);
    }

    #[test]
    fn each_settings_page_scope_uses_distinct_reset_element_id() {
        use af_contract::settings::Scope;
        use std::collections::BTreeSet;

        let scopes = [
            Scope::Display,
            Scope::Components,
            Scope::Appearance,
            Scope::Lyrics,
            Scope::Interaction,
            Scope::MediaAndNotifications,
            Scope::Application,
            Scope::Timer,
            Scope::All,
        ];
        let ids: BTreeSet<&str> = scopes
            .into_iter()
            .map(crate::pages::reset_button_id)
            .collect();
        assert_eq!(ids.len(), scopes.len());
    }

    #[test]
    fn external_settings_event_refreshes_only_newer_revisions_without_local_edits() {
        let mut view = SettingsWindow::test_stub();
        assert!(view.should_refresh_for_external("runtime-1", 0));

        view.accept("runtime-1".into(), snapshot(5));
        assert!(!view.should_refresh_for_external("runtime-1", 5));
        assert!(!view.should_refresh_for_external("runtime-1", 4));
        assert!(view.should_refresh_for_external("runtime-1", 6));
        assert!(view.should_refresh_for_external("runtime-2", 0));

        view.in_flight = Some((Mutation::SaveDefaults, false));
        assert!(!view.should_refresh_for_external("runtime-1", 7));
        view.in_flight = None;

        view.queued.push_back(Mutation::SaveDefaults);
        assert!(!view.should_refresh_for_external("runtime-1", 7));
        view.queued.clear();

        view.closing = true;
        assert!(!view.should_refresh_for_external("runtime-1", 7));
    }

    #[test]
    fn theme_dropdown_canonicalizes_legacy_aliases_and_preserves_custom_ids() {
        use crate::pages::canonical_theme_choice;

        assert_eq!(canonical_theme_choice("af"), "af");
        assert_eq!(canonical_theme_choice("system"), "af");
        assert_eq!(canonical_theme_choice("af-dark"), "dark_frosted");
        assert_eq!(canonical_theme_choice("af-light"), "light_minimal");
        assert_eq!(canonical_theme_choice("dark_frosted"), "dark_frosted");
        assert_eq!(canonical_theme_choice("light_minimal"), "light_minimal");
        assert_eq!(canonical_theme_choice("high_contrast"), "high_contrast");
        assert_eq!(canonical_theme_choice("nord-frost"), "nord-frost");
    }

    #[test]
    fn scope_unchanged_detects_conflicts_in_all_preference_fields() {
        use super::scope_unchanged;
        use af_contract::{
            audio::DeviceSettings,
            plugins::PluginSettings,
            settings::{DesktopCardPlacement, FloatingBarSettings, MediaBarVisualSettings},
        };

        let before = Settings::default();
        let mut after_bar = before.clone();
        after_bar.components.media_bar.tooltip_enabled =
            !after_bar.components.media_bar.tooltip_enabled;
        assert!(!scope_unchanged(
            &Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    media_bar: Some(MediaBarVisualSettings::default()),
                    ..Default::default()
                }),
            },
            &before,
            &after_bar,
        ));

        let mut after_audio = before.clone();
        after_audio
            .audio_devices
            .output_blacklist
            .push(af_contract::audio::DeviceExclusion {
                endpoint_id: "ep-1".into(),
                display_name: "Test".into(),
            });
        assert!(!scope_unchanged(
            &Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    audio_devices: Some(DeviceSettings::default()),
                    ..Default::default()
                }),
            },
            &before,
            &after_audio,
        ));

        let mut after_plugins = before.clone();
        after_plugins
            .plugins
            .disabled_builtins
            .insert("floating_bar".into());
        assert!(!scope_unchanged(
            &Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    plugins: Some(PluginSettings::default()),
                    ..Default::default()
                }),
            },
            &before,
            &after_plugins,
        ));

        let mut after_cards = before.clone();
        after_cards
            .display
            .desktop_cards
            .push(DesktopCardPlacement::default());
        assert!(!scope_unchanged(
            &Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    desktop_cards: Some(Vec::new()),
                    ..Default::default()
                }),
            },
            &before,
            &after_cards,
        ));

        let mut after_float = before.clone();
        after_float.display.floating_bar.x_dip = 123.0;
        assert!(!scope_unchanged(
            &Mutation::SetPreferences {
                changes: Box::new(PreferenceChanges {
                    floating_bar: Some(FloatingBarSettings::default()),
                    ..Default::default()
                }),
            },
            &before,
            &after_float,
        ));
    }

    #[test]
    fn external_event_during_in_flight_write_is_retained_until_drain() {
        let mut view = SettingsWindow::test_stub();
        view.accept("runtime-1".into(), snapshot(5));
        view.in_flight = Some((Mutation::SaveDefaults, false));

        assert!(!view.record_external_event("runtime-1", 7));
        assert_eq!(view.pending_external, Some(("runtime-1".to_owned(), 7)));
        assert!(!view.record_external_event("runtime-1", 6));
        assert_eq!(view.pending_external, Some(("runtime-1".to_owned(), 7)));

        view.in_flight = None;
        view.accept("runtime-1".into(), snapshot(6));
        let pending = view
            .pending_external
            .take()
            .expect("pending external event");
        assert!(view.is_external_newer(&pending.0, pending.1));
    }

    #[test]
    fn apply_system_env_probe_guards_generation_closing_and_deduplicates() {
        use af_skin::SystemEnv;

        let mut view = SettingsWindow::test_stub();
        view.env_probe_generation = 2;

        let next = SystemEnv {
            system_light: true,
            transparency_enabled: false,
            system_high_contrast: None,
            system_accent: Some([0x64, 0x74, 0x9F, 255]),
        };

        assert!(!view.apply_system_env_probe(1, next));
        assert_eq!(view.cached_system_env, SystemEnv::default());
        assert!(view.apply_system_env_probe(2, next));
        assert_eq!(view.cached_system_env, next);
        assert!(!view.apply_system_env_probe(2, next));

        let accent_changed = SystemEnv {
            system_accent: Some([0xE1, 0x1D, 0x48, 255]),
            ..next
        };
        assert!(view.apply_system_env_probe(2, accent_changed));
        assert_eq!(view.cached_system_env, accent_changed);

        view.closing = true;
        let hc = SystemEnv {
            system_high_contrast: Some(([255, 255, 0, 255], [0, 0, 0, 255])),
            ..accent_changed
        };
        assert!(!view.apply_system_env_probe(2, hc));
        assert_eq!(view.cached_system_env, accent_changed);
    }

    #[test]
    fn accept_related_syncs_layout_edit_only_for_matching_instance() {
        use af_contract::Reply;

        let mut view = SettingsWindow::test_stub();
        view.accept("runtime-1".into(), snapshot(1));
        assert!(!view.layout_edit_active);

        // 旧实例回报必须忽略
        assert!(!view.accept_related(Reply::LayoutEdit {
            instance_id: "runtime-old".into(),
            active: true,
        }));
        assert!(!view.layout_edit_active);

        // 当前实例回报精确同步
        assert!(view.accept_related(Reply::LayoutEdit {
            instance_id: "runtime-1".into(),
            active: true,
        }));
        assert!(view.layout_edit_active);
        assert!(view.accept_related(Reply::LayoutEdit {
            instance_id: "runtime-1".into(),
            active: false,
        }));
        assert!(!view.layout_edit_active);
    }

    #[test]
    fn ready_to_exit_waits_for_busy_exporting_in_flight_and_queued() {
        let mut view = SettingsWindow::test_stub();
        assert!(!view.ready_to_exit());

        view.closing = true;
        assert!(view.ready_to_exit());

        view.busy = true;
        assert!(!view.ready_to_exit());
        view.busy = false;

        view.exporting = true;
        assert!(!view.ready_to_exit());
        view.exporting = false;

        view.in_flight = Some((Mutation::SaveDefaults, false));
        assert!(!view.ready_to_exit());
        view.in_flight = None;

        view.queued.push_back(Mutation::SaveDefaults);
        assert!(!view.ready_to_exit());
        view.queued.clear();

        assert!(view.ready_to_exit());
    }

    #[test]
    fn closing_conflict_still_permits_single_safe_replay() {
        let mut view = SettingsWindow::test_stub();
        view.accept("runtime".into(), snapshot(0));
        view.closing = true;

        let mut latest = snapshot(1);
        latest.current.appearance.taskbar_background = true;
        let action = Mutation::SetMode {
            mode: Mode::Floating,
            enabled: true,
        };
        view.in_flight = Some((action, false));
        let retry = view.finish_apply(
            "runtime".into(),
            ApplyResult {
                status: ApplyStatus::Conflict,
                snapshot: latest,
            },
        );
        assert!(
            retry.is_some(),
            "non-overlapping conflict during closing must replay once"
        );

        view.in_flight = Some((retry.unwrap(), true));
        assert!(
            view.finish_apply(
                "runtime".into(),
                ApplyResult {
                    status: ApplyStatus::Conflict,
                    snapshot: snapshot(2),
                },
            )
            .is_none(),
            "second conflict must not loop"
        );
    }

    #[test]
    fn inline_toggle_card_state_reuses_active_card_primary_preference() {
        use crate::search::InlineToggle;
        use af_contract::settings::DesktopCardPlacement;

        let mut view = SettingsWindow::test_stub();
        let mut snap = snapshot(1);
        snap.current.display.desktop_cards = vec![
            DesktopCardPlacement {
                card_id: "media_card".into(),
                display_id: "secondary".into(),
                show_lyrics: false,
                pinned: true,
                ..Default::default()
            },
            DesktopCardPlacement {
                card_id: "media_card".into(),
                display_id: "primary".into(),
                show_lyrics: true,
                pinned: false,
                ..Default::default()
            },
        ];
        view.accept("runtime".into(), snap);
        let draft = &view.connection.as_ref().unwrap().draft;
        assert_eq!(
            view.inline_toggle_state(draft, InlineToggle::CardLyrics),
            (true, false)
        );
        assert_eq!(
            view.inline_toggle_state(draft, InlineToggle::CardPinned),
            (false, false)
        );
        assert_eq!(
            view.inline_toggle_state(draft, InlineToggle::SpectrumIgnoreEndpointMute),
            (false, false)
        );
    }

    #[test]
    fn slider_key_round_trips_and_enforces_auto_width_bounds() {
        use super::SliderKey;

        let mut draft = Settings::default();
        assert!(SliderKey::CardOverlayOpacity.write_to(&mut draft, 35.4));
        assert_eq!(draft.appearance.card_overlay_opacity, 35);
        assert!(!SliderKey::CardOverlayOpacity.write_to(&mut draft, 35.0));

        assert_eq!(SliderKey::ButtonIconSizeDip.read_from(&draft), 20.0);
        assert!(SliderKey::ButtonIconSizeDip.write_to(&mut draft, 22.4));
        assert_eq!(draft.appearance.button_icon_size_dip, 22);
        assert!(!SliderKey::ButtonIconSizeDip.write_to(&mut draft, 22.0));
        assert!(SliderKey::ButtonIconSizeDip.write_to(&mut draft, 8.0));
        assert_eq!(draft.appearance.button_icon_size_dip, 14);
        assert!(SliderKey::ButtonIconSizeDip.write_to(&mut draft, 40.0));
        assert_eq!(draft.appearance.button_icon_size_dip, 26);

        assert!(SliderKey::TextScalePercent.write_to(&mut draft, 140.0));
        assert_eq!(draft.appearance.text_scale_percent, 130);

        assert!(SliderKey::FrostStrength.write_to(&mut draft, 78.0));
        assert_eq!(draft.appearance.frost_strength, 78);

        // 最小宽度超过最大宽度时自动推高最大宽度，反向亦然
        draft.components.media_bar.auto_width_min_dip = 220;
        draft.components.media_bar.auto_width_max_dip = 400;
        assert!(SliderKey::AutoWidthMinDip.write_to(&mut draft, 500.0));
        assert_eq!(draft.components.media_bar.auto_width_min_dip, 500);
        assert_eq!(draft.components.media_bar.auto_width_max_dip, 500);
        assert!(SliderKey::AutoWidthMaxDip.write_to(&mut draft, 320.0));
        assert_eq!(draft.components.media_bar.auto_width_max_dip, 320);
        assert_eq!(draft.components.media_bar.auto_width_min_dip, 320);

        assert!(SliderKey::LyricsSpringLiftTenthsPx.write_to(&mut draft, 99.0));
        assert_eq!(draft.components.media_bar.lyrics_spring_lift_tenths_px, 90);
        assert_eq!(SliderKey::LyricsSpringLiftTenthsPx.read_from(&draft), 90.0);
        assert!(SliderKey::LyricsSpringLiftTenthsPx.write_to(&mut draft, 35.0));
        assert_eq!(draft.components.media_bar.lyrics_spring_lift_tenths_px, 35);
        assert_eq!(SliderKey::LyricsSpringLiftTenthsPx.read_from(&draft), 35.0);

        assert!(SliderKey::LyricsGlowRadiusPx.write_to(&mut draft, 32.0));
        assert_eq!(draft.components.media_bar.lyrics_glow_radius_px, 28);
        assert_eq!(SliderKey::LyricsGlowRadiusPx.read_from(&draft), 28.0);
        assert!(SliderKey::LyricsGlowStrength.write_to(&mut draft, 85.0));
        assert_eq!(draft.components.media_bar.lyrics_glow_strength, 85);
        assert_eq!(SliderKey::LyricsGlowStrength.read_from(&draft), 85.0);
        assert!(SliderKey::LyricsInactiveBlurTenthsPx.write_to(&mut draft, 24.0));
        assert_eq!(
            draft.components.media_bar.lyrics_inactive_blur_tenths_px,
            24
        );
        assert_eq!(
            SliderKey::LyricsInactiveBlurTenthsPx.read_from(&draft),
            24.0
        );

        assert!(SliderKey::SpectrumBands.write_to(&mut draft, 48.0));
        assert_eq!(draft.components.media_bar.spectrum_bands, 48);
        assert!(SliderKey::SpectrumBands.write_to(&mut draft, 28.0));
        assert_eq!(draft.components.media_bar.spectrum_bands, 28);
        assert!(SliderKey::SpectrumFps.write_to(&mut draft, 30.0));
        assert_eq!(draft.components.media_bar.spectrum_fps, 30);
        assert!(SliderKey::SpectrumSensitivity.write_to(&mut draft, 185.0));
        assert_eq!(draft.components.media_bar.spectrum_sensitivity, 185);
        assert!(SliderKey::MetricsCycleIntervalSecs.write_to(&mut draft, 15.0));
        assert_eq!(draft.metrics.cycle_interval_secs, 15);

        assert!(SliderKey::TimerFocusMinutes.write_to(&mut draft, 120.0));
        assert_eq!(draft.timer.focus_minutes, 90);
        assert!(SliderKey::TimerFocusMinutes.write_to(&mut draft, 0.0));
        assert_eq!(draft.timer.focus_minutes, 1);
        assert_eq!(SliderKey::TimerFocusMinutes.read_from(&draft), 1.0);
        assert!(SliderKey::TimerFocusMinutes.write_to(&mut draft, 30.0));
        assert!(!SliderKey::TimerFocusMinutes.write_to(&mut draft, 30.0));

        assert!(SliderKey::TimerShortBreakMinutes.write_to(&mut draft, 45.0));
        assert_eq!(draft.timer.short_break_minutes, 30);
        assert!(SliderKey::TimerShortBreakMinutes.write_to(&mut draft, 0.0));
        assert_eq!(draft.timer.short_break_minutes, 1);
        assert_eq!(SliderKey::TimerShortBreakMinutes.read_from(&draft), 1.0);

        assert!(SliderKey::TimerLongBreakMinutes.write_to(&mut draft, 90.0));
        assert_eq!(draft.timer.long_break_minutes, 60);
        assert!(SliderKey::TimerLongBreakMinutes.write_to(&mut draft, 2.0));
        assert_eq!(draft.timer.long_break_minutes, 5);
        assert_eq!(SliderKey::TimerLongBreakMinutes.read_from(&draft), 5.0);

        assert!(draft.normalize().is_ok());
    }

    #[test]
    fn custom_taskbar_layout_reset_targets_real_display_ids() {
        use af_components::PresetId;

        let display_id = r"\\.\DISPLAY1".to_owned();
        let mut settings = Settings::default();
        let layout = PresetId::MediaBar.materialize();
        settings
            .display
            .set_layout(display_id.clone(), Mode::Taskbar, Some(layout))
            .unwrap();

        let active_ids: Vec<String> = settings
            .display
            .layouts
            .iter()
            .filter(|entry| entry.layout.surface.mode() == Mode::Taskbar)
            .map(|entry| entry.display_id.clone())
            .collect();
        assert_eq!(active_ids, vec![display_id]);

        for id in active_ids {
            Mutation::SetLayout {
                mode: Mode::Taskbar,
                display_id: id,
                layout: None,
            }
            .preview(&mut settings)
            .unwrap();
        }
        assert!(
            settings
                .display
                .layouts
                .iter()
                .all(|entry| entry.layout.surface.mode() != Mode::Taskbar)
        );
    }
}
