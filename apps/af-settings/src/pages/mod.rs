pub(crate) mod appearance;
pub(crate) mod general;
pub(crate) mod media_control;
pub(crate) mod metrics;
pub(crate) mod plugins;
pub(crate) mod shortcuts;
pub(crate) mod timer;

use af_contract::settings::{self, DesktopCardPlacement, Mutation, Scope, SpectrumStyle};
use gpui_kit::{
    AnyElement, App, Entity, IntoElement, SharedString, WeakEntity, Window,
    component::{Disableable as _, IconName, Sizable as _, button::Button, slider::SliderState},
};

use crate::{
    text::{self, Locale, Text},
    ui,
    window::{SettingsWindow, SliderKey, confirm_mutation},
};

pub(crate) const MEDIA_CARD_ID: &str = "media_card";

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum PageId {
    #[default]
    General,
    Appearance,
    Shortcuts,
    Plugins,
    MediaControl,
    Timer,
    Metrics,
}

impl PageId {
    pub(crate) const fn label(self) -> Text {
        match self {
            Self::General => text::PAGE_GENERAL,
            Self::Appearance => text::PAGE_APPEARANCE,
            Self::Shortcuts => text::PAGE_SHORTCUTS,
            Self::Plugins => text::PAGE_PLUGINS,
            Self::MediaControl => text::PAGE_MEDIA_CONTROL,
            Self::Timer => text::PAGE_TIMER,
            Self::Metrics => text::PAGE_METRICS,
        }
    }

    pub(crate) const fn icon(self) -> IconName {
        match self {
            Self::General => IconName::Settings,
            Self::Appearance => IconName::Palette,
            Self::Shortcuts => IconName::Settings2,
            Self::Plugins => IconName::LayoutDashboard,
            Self::MediaControl => IconName::PanelBottom,
            Self::Timer => IconName::Bell,
            Self::Metrics => IconName::Settings2,
        }
    }
}

/// 第一层侧边栏（AF-Desktop 全局外壳）。
pub(crate) const CORE_PAGES: &[PageId] = &[
    PageId::General,
    PageId::Appearance,
    PageId::Shortcuts,
    PageId::Plugins,
];

/// 第二层侧边栏多插件配置挂载契约。
pub(crate) struct PluginConfigMount {
    #[allow(dead_code)]
    pub plugin_id: &'static str,
    pub page: PageId,
    pub label: Text,
    pub icon: IconName,
    pub is_available: fn(&settings::Settings) -> bool,
}

fn is_media_control_available(settings: &settings::Settings) -> bool {
    let disabled = &settings.plugins.disabled_builtins;
    !disabled.contains("media_bar") || !disabled.contains("media_card")
}

fn is_timer_available(settings: &settings::Settings) -> bool {
    settings.application.plugins_enabled
}

fn is_metrics_available(settings: &settings::Settings) -> bool {
    settings.application.plugins_enabled
}

pub(crate) const PLUGIN_CONFIG_MOUNTS: &[PluginConfigMount] = &[
    PluginConfigMount {
        plugin_id: "media_control",
        page: PageId::MediaControl,
        label: text::PAGE_MEDIA_CONTROL,
        icon: IconName::PanelBottom,
        is_available: is_media_control_available,
    },
    PluginConfigMount {
        plugin_id: "timer",
        page: PageId::Timer,
        label: text::PAGE_TIMER,
        icon: IconName::Bell,
        is_available: is_timer_available,
    },
    PluginConfigMount {
        plugin_id: "metrics",
        page: PageId::Metrics,
        label: text::PAGE_METRICS,
        icon: IconName::Settings2,
        is_available: is_metrics_available,
    },
];

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum MediaSubTab {
    #[default]
    Taskbar,
    DesktopCard,
    LyricsAndSources,
    Spectrum,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum GroupId {
    GeneralAbout,
    AppearanceIconsFont,
    AppearanceTaskbarSurface,
    AppearanceCardOverride,
    ShortcutsClicks,
    MediaCoverText,
    MediaQuickLaunch,
    MediaLyricsCustomEffect,
    MediaLyricsSources,
    MediaSourcesToast,
}

pub(crate) struct PageCtx<'a> {
    pub(crate) view: &'a SettingsWindow,
    pub(crate) draft: &'a settings::Settings,
    pub(crate) owner: WeakEntity<SettingsWindow>,
    pub(crate) locale: Locale,
    pub(crate) editable: bool,
    pub(crate) independent_action: bool,
}

impl<'a> PageCtx<'a> {
    pub(crate) fn tr(&self, label: Text) -> &'static str {
        self.locale.get(label)
    }

    pub(crate) fn is_expanded(&self, group: GroupId) -> bool {
        self.view.is_group_expanded(group)
    }

    pub(crate) fn toggle_group_cb(
        &self,
        group: GroupId,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let owner = self.owner.clone();
        move |_, cx| {
            let _ = owner.update(cx, |view, cx| view.toggle_group(group, cx));
        }
    }

    pub(crate) fn slider_state(&self, key: SliderKey) -> Option<&Entity<SliderState>> {
        self.view.slider_state(key)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn slider_row(
        &self,
        id: &'static str,
        title: Text,
        description: Option<SharedString>,
        key: SliderKey,
        value_label: impl Into<SharedString>,
        disabled: bool,
        cx: &App,
    ) -> AnyElement {
        let label = value_label.into();
        if let Some(state) = self.slider_state(key) {
            ui::slider_row(id, self.tr(title), description, state, label, disabled, cx)
        } else {
            ui::setting_row(self.tr(title), description, label, None, cx)
        }
    }

    pub(crate) fn reset_button(&self, scope: Scope, label: Text) -> AnyElement {
        let id = reset_button_id(scope);
        let locale = self.locale;
        let owner = self.owner.clone();
        let enabled = self.independent_action;
        Button::new(id)
            .outline()
            .small()
            .label(locale.get(label))
            .disabled(!enabled)
            .on_click(move |_, window, cx| {
                confirm_mutation(
                    locale,
                    label,
                    text::RESET_HINT,
                    text::RESET_ACTION,
                    true,
                    move || Mutation::Reset { scope },
                    window,
                    cx,
                    owner.clone(),
                );
            })
            .into_any_element()
    }
}

pub(crate) fn render_active_page(
    view: &SettingsWindow,
    draft: &settings::Settings,
    owner: Entity<SettingsWindow>,
    cx: &App,
) -> AnyElement {
    let pctx = PageCtx {
        view,
        draft,
        owner: owner.downgrade(),
        locale: view.locale,
        editable: view.editable(),
        independent_action: view.can_start_independent_action(),
    };
    match view.active_page() {
        PageId::General => general::render(&pctx, cx),
        PageId::Appearance => appearance::render(&pctx, cx),
        PageId::Shortcuts => shortcuts::render(&pctx, cx),
        PageId::Plugins => plugins::render(&pctx, cx),
        PageId::MediaControl => media_control::render(&pctx, cx),
        PageId::Timer => timer::render(&pctx, cx),
        PageId::Metrics => metrics::render(&pctx, cx),
    }
}

pub(crate) fn active_card_by_id<'a>(
    draft: &'a settings::Settings,
    card_id: &str,
) -> Option<&'a DesktopCardPlacement> {
    draft
        .display
        .desktop_cards
        .iter()
        .find(|card| card.card_id == card_id && card.display_id.eq_ignore_ascii_case("primary"))
        .or_else(|| {
            draft
                .display
                .desktop_cards
                .iter()
                .find(|card| card.card_id == card_id)
        })
}

pub(crate) fn mutate_card_by_id(
    draft: &mut settings::Settings,
    card_id: &str,
    default_fn: impl FnOnce() -> DesktopCardPlacement,
    mut edit: impl FnMut(&mut DesktopCardPlacement),
) {
    let cards = &mut draft.display.desktop_cards;
    let mut matched = false;
    for card in cards.iter_mut().filter(|card| card.card_id == card_id) {
        edit(card);
        matched = true;
    }
    if !matched {
        let mut card = default_fn();
        edit(&mut card);
        cards.push(card);
    }
}

pub(crate) fn active_card(draft: &settings::Settings) -> Option<&DesktopCardPlacement> {
    active_card_by_id(draft, MEDIA_CARD_ID)
}

pub(crate) fn mutate_card(
    draft: &mut settings::Settings,
    edit: impl FnMut(&mut DesktopCardPlacement),
) {
    mutate_card_by_id(draft, MEDIA_CARD_ID, DesktopCardPlacement::default, edit);
}

pub(crate) fn reset_button_id(scope: Scope) -> &'static str {
    match scope {
        Scope::Display => "reset-display",
        Scope::Components => "reset-components",
        Scope::Appearance => "reset-appearance",
        Scope::Lyrics => "reset-lyrics",
        Scope::Interaction => "reset-interaction",
        Scope::MediaAndNotifications => "reset-media",
        Scope::Application => "reset-application",
        Scope::Timer => "reset-timer",
        Scope::Metrics => "reset-metrics",
        Scope::All => "reset-all-scope",
    }
}

pub(crate) fn canonical_theme_choice(theme: &str) -> String {
    let trimmed = theme.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case(af_skin::FOLLOW_SYSTEM_ID)
        || trimmed.eq_ignore_ascii_case("system")
    {
        af_skin::FOLLOW_SYSTEM_ID.to_owned()
    } else if let Some(builtin) = af_skin::BuiltinSkinId::from_id_or_alias(trimmed) {
        builtin.as_str().to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn spectrum_label(style: SpectrumStyle) -> Text {
    match style {
        SpectrumStyle::Bars => text::SPECTRUM_BARS,
        SpectrumStyle::Area => text::SPECTRUM_AREA,
        SpectrumStyle::Waveform => text::SPECTRUM_WAVEFORM,
        SpectrumStyle::MirroredBars => text::SPECTRUM_MIRRORED_BARS,
        SpectrumStyle::Dots => text::SPECTRUM_DOTS,
        SpectrumStyle::SiriWave => text::SPECTRUM_SIRI_WAVE,
        SpectrumStyle::SegmentShadow => text::SPECTRUM_SEGMENT_SHADOW,
        SpectrumStyle::MatrixLed => text::SPECTRUM_MATRIX_LED,
        SpectrumStyle::VfdMeter => text::SPECTRUM_VFD_METER,
    }
}

pub(crate) fn spectrum_chip_grid(
    id_prefix: &'static str,
    current: SpectrumStyle,
    editable: bool,
    locale: Locale,
    owner: WeakEntity<SettingsWindow>,
    cx: &App,
) -> AnyElement {
    let options = SpectrumStyle::ALL
        .into_iter()
        .map(|style| (style, SharedString::from(locale.get(spectrum_label(style)))))
        .collect();
    ui::choice_pills(
        id_prefix,
        current,
        options,
        !editable,
        move |style, _, cx| {
            let _ = owner.update(cx, |view, cx| {
                view.edit(cx, |draft| {
                    draft.components.media_bar.spectrum_style = style;
                });
            });
        },
        cx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_config_mounts_include_media_control_timer_and_metrics() {
        let ids: Vec<&str> = PLUGIN_CONFIG_MOUNTS.iter().map(|m| m.plugin_id).collect();
        assert!(ids.contains(&"media_control"));
        assert!(ids.contains(&"timer"));
        assert!(ids.contains(&"metrics"));

        let media = PLUGIN_CONFIG_MOUNTS
            .iter()
            .find(|m| m.plugin_id == "media_control")
            .expect("media_control mount");
        let timer = PLUGIN_CONFIG_MOUNTS
            .iter()
            .find(|m| m.plugin_id == "timer")
            .expect("timer mount");
        let metrics = PLUGIN_CONFIG_MOUNTS
            .iter()
            .find(|m| m.plugin_id == "metrics")
            .expect("metrics mount");

        let mut settings = settings::Settings::default();
        assert!((media.is_available)(&settings));
        assert!((timer.is_available)(&settings));
        assert!((metrics.is_available)(&settings));

        settings
            .plugins
            .disabled_builtins
            .insert("media_bar".into());
        assert!((media.is_available)(&settings));

        settings
            .plugins
            .disabled_builtins
            .insert("media_card".into());
        assert!(!(media.is_available)(&settings));

        settings.application.plugins_enabled = false;
        assert!(!(timer.is_available)(&settings));
        assert!(!(metrics.is_available)(&settings));
    }
}
