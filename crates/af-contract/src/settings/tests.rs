use super::*;
use af_components::Surface;

#[test]
fn preview_set_behavior_matches_normalize_and_rejects_invalid_options() {
    let mut previewed = Settings::default();
    let mutation = Mutation::SetBehavior {
        unit: Unit::Cover,
        properties: BTreeMap::from([
            (PropertyId::HoverEffect, "zoom".into()),
            (PropertyId::ClickAction, "next".into()),
        ]),
    };
    mutation.preview(&mut previewed).unwrap();

    let mut normalized = Settings::default();
    normalized.components.behavior.insert(
        Unit::Cover,
        BTreeMap::from([
            (PropertyId::HoverEffect, "zoom".into()),
            (PropertyId::ClickAction, "next".into()),
        ]),
    );
    normalized.normalize().unwrap();
    assert_eq!(previewed, normalized);
    assert_eq!(
        previewed.components.behavior[&Unit::Cover],
        BTreeMap::from([(PropertyId::ClickAction, "next".into())])
    );

    let invalid_option = Mutation::SetBehavior {
        unit: Unit::Cover,
        properties: BTreeMap::from([(PropertyId::HoverEffect, "nonexistent".into())]),
    };
    assert_eq!(
        invalid_option.preview(&mut previewed),
        Err("Invalid component behavior")
    );
    assert_eq!(previewed, normalized);

    let invalid_property = Mutation::SetBehavior {
        unit: Unit::Cover,
        properties: BTreeMap::from([(PropertyId::Steps, "2".into())]),
    };
    assert_eq!(
        invalid_property.preview(&mut previewed),
        Err("Invalid component behavior")
    );

    let reset_to_defaults = Mutation::SetBehavior {
        unit: Unit::Cover,
        properties: BTreeMap::from([(PropertyId::ClickAction, "play_pause".into())]),
    };
    reset_to_defaults.preview(&mut previewed).unwrap();
    assert!(!previewed.components.behavior.contains_key(&Unit::Cover));
}

#[test]
fn set_layout_validates_in_preview_without_discarding_prior_valid_layout() {
    let mut settings = Settings::default();
    let valid = PresetId::MediaBar.materialize();
    Mutation::SetLayout {
        mode: Mode::Taskbar,
        display_id: "DISPLAY-1".into(),
        layout: Some(valid),
    }
    .preview(&mut settings)
    .unwrap();
    assert!(
        settings
            .display
            .layout("display-1", Mode::Taskbar)
            .is_some()
    );

    let mut invalid = PresetId::MediaBar.materialize();
    if let Surface::Taskbar { islands } = &mut invalid.surface {
        islands[0].blocks[0].steps = 99;
    }
    assert_eq!(
        Mutation::SetLayout {
            mode: Mode::Taskbar,
            display_id: "DISPLAY-1".into(),
            layout: Some(invalid),
        }
        .preview(&mut settings),
        Err("Invalid component layout")
    );
    assert!(
        settings
            .display
            .layout("display-1", Mode::Taskbar)
            .is_some()
    );

    let legacy_json = r#"{
        "preset": "media_bar",
        "edited": true,
        "surface": {
            "mode": "taskbar",
            "islands": [{
                "id": "main",
                "anchor": "widgets",
                "offset_dip": 0,
                "priority": 0,
                "width": "fixed",
                "blocks": [
                    {"unit": "cover", "visible": true, "steps": 1},
                    {"unit": "track_text", "visible": true, "steps": 2},
                    {"unit": "progress", "visible": true, "steps": 1},
                    {"unit": "playback", "visible": true, "steps": 2}
                ]
            }]
        }
    }"#;
    let legacy: Layout = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(legacy.validate(None), Ok(()));
    Mutation::SetLayout {
        mode: Mode::Taskbar,
        display_id: "LEGACY-1".into(),
        layout: Some(legacy),
    }
    .preview(&mut settings)
    .unwrap();
}

#[test]
fn application_plugins_enabled_defaults_true_and_flows_through_preference_changes() {
    let defaults = ApplicationSettings::default();
    assert_eq!(defaults.language, Language::System);
    assert!(defaults.plugins_enabled);

    let legacy: ApplicationSettings = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
    assert_eq!(legacy.language, Language::En);
    assert!(legacy.plugins_enabled);

    let empty: ApplicationSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(empty, defaults);

    let disabled: ApplicationSettings =
        serde_json::from_str(r#"{"language":"zh_hans","plugins_enabled":false}"#).unwrap();
    assert!(!disabled.plugins_enabled);

    let before = Settings::default();
    assert!(PreferenceChanges::between(&before, &before).is_none());

    let mut after = before.clone();
    after.application.plugins_enabled = false;
    let diff = PreferenceChanges::between(&before, &after).unwrap();
    assert_eq!(diff.plugins_enabled, Some(false));
    assert_eq!(diff.language, None);

    let mut merged = diff;
    merged.merge(PreferenceChanges {
        language: Some(Language::En),
        ..Default::default()
    });
    assert_eq!(merged.plugins_enabled, Some(false));
    assert_eq!(merged.language, Some(Language::En));

    merged.merge(PreferenceChanges {
        plugins_enabled: Some(true),
        ..Default::default()
    });
    assert_eq!(merged.plugins_enabled, Some(true));

    let mut target = Settings::default();
    target.application.plugins_enabled = false;
    merged.apply(&mut target);
    assert!(target.application.plugins_enabled);
    assert_eq!(target.application.language, Language::En);
}

#[test]
fn minimal_json_deserializes_to_defaults_with_taskbar_and_desktop_card_enabled() {
    let mut from_empty: Settings = serde_json::from_str("{}").unwrap();
    let from_nested_empty: Settings = serde_json::from_str(
        r#"{"display":{},"components":{"media_bar":{}},"appearance":{},"lyrics":{},"media_and_notifications":{},"application":{}}"#,
    )
    .unwrap();
    let defaults = Settings::default();
    assert_eq!(from_empty, defaults);
    assert_eq!(from_nested_empty, defaults);
    assert_eq!(
        defaults.display.enabled_modes,
        BTreeSet::from([Mode::Taskbar, Mode::DesktopCard])
    );
    from_empty.normalize().unwrap();
    assert_eq!(from_empty, defaults);

    let mut partial: Settings = serde_json::from_str(
        r#"{"appearance":{"theme":"af-dark"},"components":{"media_bar":{"bottom_progress_bar":true,"spectrum_style":"area"}}}"#,
    )
    .unwrap();
    let expected = Settings {
        appearance: AppearanceSettings {
            theme: "af-dark".into(),
            ..defaults.appearance.clone()
        },
        components: ComponentSettings {
            media_bar: MediaBarVisualSettings {
                bottom_progress_bar: true,
                spectrum_style: SpectrumStyle::Area,
                ..defaults.components.media_bar.clone()
            },
            ..defaults.components.clone()
        },
        ..defaults
    };
    assert_eq!(partial, expected);
    partial.normalize().unwrap();
    let round_trip: Settings =
        serde_json::from_str(&serde_json::to_string(&partial).unwrap()).unwrap();
    assert_eq!(round_trip, expected);

    assert!(serde_json::from_str::<Settings>(r#"{"appearance":{"unknown_token":true}}"#).is_err());

    let expected_names = [
        (SpectrumStyle::Bars, "\"bars\""),
        (SpectrumStyle::Area, "\"area\""),
        (SpectrumStyle::Waveform, "\"waveform\""),
        (SpectrumStyle::MirroredBars, "\"mirrored_bars\""),
        (SpectrumStyle::Dots, "\"dots\""),
        (SpectrumStyle::SiriWave, "\"siri_wave\""),
        (SpectrumStyle::SegmentShadow, "\"segment_shadow\""),
        (SpectrumStyle::MatrixLed, "\"matrix_led\""),
        (SpectrumStyle::VfdMeter, "\"vfd_meter\""),
    ];
    assert_eq!(expected_names.len(), SpectrumStyle::ALL.len());
    for (style, json_name) in expected_names {
        let encoded = serde_json::to_string(&style).unwrap();
        assert_eq!(encoded, json_name);
        let decoded: SpectrumStyle = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, style);
        assert!(SpectrumStyle::ALL.contains(&style));
    }

    // Legacy "pixel_bars" deserializes smoothly into SegmentShadow and re-serializes as "segment_shadow".
    let legacy_json: SpectrumStyle = serde_json::from_str("\"pixel_bars\"").unwrap();
    assert_eq!(legacy_json, SpectrumStyle::SegmentShadow);
    assert_eq!(
        serde_json::to_string(&legacy_json).unwrap(),
        "\"segment_shadow\""
    );
    let legacy_settings: Settings =
        serde_json::from_str(r#"{"components":{"media_bar":{"spectrum_style":"pixel_bars"}}}"#)
            .unwrap();
    assert_eq!(
        legacy_settings.components.media_bar.spectrum_style,
        SpectrumStyle::SegmentShadow
    );
}

#[test]
fn normalize_rejects_out_of_range_values_and_invalid_geometry() {
    let mut valid = Settings::default();
    valid.appearance.custom_accent_hex = Some("#1A2b3C".into());
    valid.appearance.font_family = Some("Segoe UI".into());
    valid
        .display
        .desktop_cards
        .push(DesktopCardPlacement::default());
    valid.normalize().unwrap();

    valid.appearance.custom_accent_hex = Some("#1A2b3CFF".into());
    valid.normalize().unwrap();

    for bad_hex in ["112233", "#12345", "#1234567", "#GGGGGG", ""] {
        let mut s = Settings::default();
        s.appearance.custom_accent_hex = Some(bad_hex.into());
        assert!(s.normalize().is_err(), "expected error for hex {bad_hex:?}");
    }

    let mut s = Settings::default();
    s.appearance.frost_strength = 101;
    assert!(s.normalize().is_err());

    for bad_weight in [0, 50, 550, 950, 1000] {
        let mut s = Settings::default();
        s.appearance.font_weight = bad_weight;
        assert!(s.normalize().is_err());
    }

    for bad_scale in [79, 131] {
        let mut s = Settings::default();
        s.appearance.text_scale_percent = bad_scale;
        assert!(s.normalize().is_err());
    }
    let mut scale_130 = Settings::default();
    scale_130.appearance.text_scale_percent = 130;
    scale_130.normalize().unwrap();

    let mut mode_check = Settings::default();
    assert_eq!(
        mode_check.appearance.effective_surface_mode(),
        SurfaceMode::Transparent
    );
    mode_check.appearance.set_surface_mode(SurfaceMode::Frosted);
    assert!(mode_check.appearance.taskbar_background);
    assert!(!mode_check.appearance.blurred_cover_backdrop);
    assert_eq!(
        mode_check.appearance.effective_surface_mode(),
        SurfaceMode::Frosted
    );
    mode_check
        .appearance
        .set_surface_mode(SurfaceMode::CoverBackdrop);
    assert!(!mode_check.appearance.taskbar_background);
    assert!(mode_check.appearance.blurred_cover_backdrop);
    assert_eq!(
        mode_check.appearance.effective_surface_mode(),
        SurfaceMode::CoverBackdrop
    );
    mode_check
        .appearance
        .set_surface_mode(SurfaceMode::Transparent);
    assert!(!mode_check.appearance.taskbar_background);
    assert!(!mode_check.appearance.blurred_cover_backdrop);
    assert_eq!(
        mode_check.appearance.effective_surface_mode(),
        SurfaceMode::Transparent
    );

    let mut s = Settings::default();
    s.appearance.card_overlay_opacity = 101;
    assert!(s.normalize().is_err());

    let mut s = Settings::default();
    s.appearance.icon_pack = "   ".into();
    assert!(s.normalize().is_err());

    let mut s = Settings::default();
    s.components.media_bar.lyrics_lines = 3;
    assert!(s.normalize().is_err());

    let mut s = Settings::default();
    s.components.media_bar.spectrum_bands = 8;
    assert!(s.normalize().is_err());

    let mut s = Settings::default();
    s.components.media_bar.spectrum_bands = 9;
    assert!(s.normalize().is_ok());

    let mut s = Settings::default();
    s.components.media_bar.spectrum_bands = 48;
    assert!(s.normalize().is_ok());

    let mut s = Settings::default();
    s.components.media_bar.spectrum_bands = 49;
    assert!(s.normalize().is_err());

    let mut s = Settings::default();
    s.components.media_bar.spectrum_fps = 31;
    assert!(s.normalize().is_err());

    let mut s = Settings::default();
    s.components.media_bar.spectrum_sensitivity = 401;
    assert!(s.normalize().is_err());

    let mut s = Settings::default();
    s.components.media_bar.full_panel_hover_delay_ms = 99;
    assert!(s.normalize().is_err());

    for bad_card in [
        DesktopCardPlacement {
            width_dip: 0.0,
            ..Default::default()
        },
        DesktopCardPlacement {
            height_dip: -10.0,
            ..Default::default()
        },
        DesktopCardPlacement {
            x_dip: f32::NAN,
            ..Default::default()
        },
        DesktopCardPlacement {
            y_dip: f32::INFINITY,
            ..Default::default()
        },
        DesktopCardPlacement {
            card_id: String::new(),
            ..Default::default()
        },
    ] {
        let mut s = Settings::default();
        s.display.desktop_cards.push(bad_card);
        assert!(s.normalize().is_err());
    }

    let mut s = Settings::default();
    s.display.floating_bar.x_dip = f32::NAN;
    assert!(s.normalize().is_err());

    let mut s = Settings::default();
    s.display.floating_bar.y_dip = f32::NEG_INFINITY;
    assert!(s.normalize().is_err());
}

#[test]
fn preference_changes_and_reset_cover_extended_settings() {
    let before = Settings::default();
    let mut after = before.clone();
    after.components.media_bar.spectrum_style = SpectrumStyle::Area;
    after
        .audio_devices
        .output_blacklist
        .push(crate::audio::DeviceExclusion {
            endpoint_id: "ep-out".into(),
            display_name: "Hidden".into(),
        });
    after.plugins.installed.insert("timer".into());
    after.plugins.enabled.insert("timer".into());
    after
        .display
        .desktop_cards
        .push(DesktopCardPlacement::default());
    after.display.floating_bar.vertical = true;

    let diff = PreferenceChanges::between(&before, &after).unwrap();
    assert!(diff.media_bar.is_some());
    assert!(diff.audio_devices.is_some());
    assert!(diff.plugins.is_some());
    assert!(diff.desktop_cards.is_some());
    assert!(diff.floating_bar.is_some());

    let mut merged = PreferenceChanges::default();
    merged.merge(diff);
    let mut applied = Settings::default();
    merged.apply(&mut applied);
    assert_eq!(applied, after);

    applied.reset(Scope::MediaAndNotifications, Settings::default());
    assert_eq!(
        applied.audio_devices,
        crate::audio::DeviceSettings::default()
    );
    assert!(!applied.plugins.installed.is_empty());

    applied.reset(Scope::Application, Settings::default());
    assert_eq!(applied.plugins, crate::plugins::PluginSettings::default());
}

#[test]
fn tooltip_hints_enabled_defaults_true_and_round_trips_false() {
    let legacy: MediaBarVisualSettings =
        serde_json::from_str(r#"{"tooltip_enabled":true}"#).unwrap();
    assert!(legacy.tooltip_enabled);
    assert!(legacy.tooltip_hints_enabled);

    let mut custom = MediaBarVisualSettings::default();
    assert!(custom.tooltip_hints_enabled);
    custom.tooltip_hints_enabled = false;
    let json = serde_json::to_string(&custom).unwrap();
    let decoded: MediaBarVisualSettings = serde_json::from_str(&json).unwrap();
    assert!(!decoded.tooltip_hints_enabled);
}

#[test]
fn desktop_card_overrides_default_none_round_trip_and_validate() {
    let legacy: DesktopCardPlacement = serde_json::from_str(
        r#"{"card_id":"media_card","display_id":"primary","x_dip":10,"y_dip":20,"width_dip":360,"height_dip":148,"show_lyrics":true,"pinned":false}"#,
    )
    .unwrap();
    assert_eq!(legacy.theme_override, None);
    assert_eq!(legacy.backdrop_override, None);
    assert_eq!(legacy.accent_override, PluginAccentOverride::FollowGlobal);

    let mut s = Settings::default();
    s.display.desktop_cards.push(DesktopCardPlacement {
        theme_override: Some(" dark_frosted ".into()),
        backdrop_override: Some(BackdropPreference::Mica),
        accent_override: PluginAccentOverride::Custom {
            hex: " #2563eb ".into(),
        },
        ..Default::default()
    });
    s.normalize().unwrap();
    assert_eq!(
        s.display.desktop_cards[0].theme_override.as_deref(),
        Some("dark_frosted")
    );
    assert_eq!(
        s.display.desktop_cards[0].backdrop_override,
        Some(BackdropPreference::Mica)
    );
    assert_eq!(
        s.display.desktop_cards[0].accent_override,
        PluginAccentOverride::Custom {
            hex: "#2563eb".into()
        }
    );

    let json = serde_json::to_string(&s.display.desktop_cards[0]).unwrap();
    let decoded: DesktopCardPlacement = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, s.display.desktop_cards[0]);

    let mut blank = Settings::default();
    blank.display.desktop_cards.push(DesktopCardPlacement {
        theme_override: Some("   ".into()),
        ..Default::default()
    });
    assert!(blank.normalize().is_err());

    let mut bad_accent = Settings::default();
    bad_accent.display.desktop_cards.push(DesktopCardPlacement {
        accent_override: PluginAccentOverride::Custom {
            hex: "not-a-hex".into(),
        },
        ..Default::default()
    });
    assert!(bad_accent.normalize().is_err());
}

#[test]
fn plugin_surface_override_resolves_cover_backdrop_to_frosted_and_defaults_on_legacy() {
    assert_eq!(
        PluginSurfaceOverride::FollowGlobal.resolve_for_standalone(SurfaceMode::Transparent),
        SurfaceMode::Transparent
    );
    assert_eq!(
        PluginSurfaceOverride::FollowGlobal.resolve_for_standalone(SurfaceMode::Frosted),
        SurfaceMode::Frosted
    );
    assert_eq!(
        PluginSurfaceOverride::FollowGlobal.resolve_for_standalone(SurfaceMode::CoverBackdrop),
        SurfaceMode::Frosted
    );
    assert_eq!(
        PluginSurfaceOverride::Transparent.resolve_for_standalone(SurfaceMode::Frosted),
        SurfaceMode::Transparent
    );
    assert_eq!(
        PluginSurfaceOverride::Frosted.resolve_for_standalone(SurfaceMode::Transparent),
        SurfaceMode::Frosted
    );

    let legacy_metrics: MetricsSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(
        legacy_metrics.surface_override,
        PluginSurfaceOverride::FollowGlobal
    );
    let legacy_timer: TimerSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(
        legacy_timer.surface_override,
        PluginSurfaceOverride::FollowGlobal
    );

    let m = MetricsSettings {
        surface_override: PluginSurfaceOverride::Frosted,
        ..Default::default()
    };
    let json = serde_json::to_string(&m).unwrap();
    let back: MetricsSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(back.surface_override, PluginSurfaceOverride::Frosted);
}

#[test]
fn device_hotkeys_reject_bare_keys_and_allow_same_key_with_distinct_modifiers() {
    use af_audio::device::Direction;

    let mut bare = Settings::default();
    bare.interaction.device_hotkeys.push(DeviceHotkey {
        direction: Direction::Output,
        key: u16::from(b'A'),
        modifiers: 0,
    });
    assert!(bare.normalize().is_err());

    let mut same_key_diff_mods = Settings::default();
    same_key_diff_mods
        .interaction
        .device_hotkeys
        .push(DeviceHotkey {
            direction: Direction::Output,
            key: u16::from(b'D'),
            modifiers: 0x03,
        });
    same_key_diff_mods
        .interaction
        .device_hotkeys
        .push(DeviceHotkey {
            direction: Direction::Input,
            key: u16::from(b'D'),
            modifiers: 0x06,
        });
    same_key_diff_mods.normalize().unwrap();

    let mut duplicate = Settings::default();
    duplicate.interaction.device_hotkeys.push(DeviceHotkey {
        direction: Direction::Output,
        key: u16::from(b'D'),
        modifiers: 0x03,
    });
    duplicate.interaction.device_hotkeys.push(DeviceHotkey {
        direction: Direction::Input,
        key: u16::from(b'D'),
        modifiers: 0x03,
    });
    assert!(duplicate.normalize().is_err());
}

#[test]
fn spectrum_source_and_ignore_mute_default_safely_for_legacy_json() {
    let legacy: MediaBarVisualSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(legacy.spectrum_source, SpectrumSourceMode::FollowMedia);
    assert!(!legacy.spectrum_ignore_endpoint_mute);
    assert_eq!(
        legacy.spectrum_source.to_target(),
        crate::spectrum::Target::FollowMedia
    );

    assert_eq!(
        SpectrumSourceMode::MediaApplication.to_target(),
        crate::spectrum::Target::MediaApplication
    );
    assert_eq!(
        SpectrumSourceMode::AllApplications.to_target(),
        crate::spectrum::Target::AllApplications
    );

    let custom = MediaBarVisualSettings {
        spectrum_source: SpectrumSourceMode::AllApplications,
        spectrum_ignore_endpoint_mute: true,
        ..Default::default()
    };
    let json = serde_json::to_string(&custom).unwrap();
    let decoded: MediaBarVisualSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, custom);
}

#[test]
fn taskbar_placement_and_auto_width_default_round_trip_and_validate() {
    for raw in [
        "{}",
        r#"{"tooltip_enabled":true,"bottom_progress_bar":true}"#,
    ] {
        let decoded: MediaBarVisualSettings = serde_json::from_str(raw).unwrap();
        assert_eq!(decoded.taskbar_placement, TaskbarPlacementMode::Auto);
        assert!(!decoded.auto_width);
        assert_eq!(decoded.auto_width_min_dip, 220);
        assert_eq!(decoded.auto_width_max_dip, 680);
    }

    let cases = [
        (TaskbarPlacementMode::Auto, "\"auto\""),
        (TaskbarPlacementMode::Left, "\"left\""),
        (TaskbarPlacementMode::CenterAdjacent, "\"center_adjacent\""),
        (TaskbarPlacementMode::Right, "\"right\""),
    ];
    for (mode, json_name) in cases {
        let encoded = serde_json::to_string(&mode).unwrap();
        assert_eq!(encoded, json_name);
        let decoded: TaskbarPlacementMode = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, mode);
    }

    for (min, max) in [
        (119, 680),
        (220, 119),
        (220, 1601),
        (1601, 1601),
        (500, 400),
    ] {
        let mut s = Settings::default();
        s.components.media_bar.auto_width_min_dip = min;
        s.components.media_bar.auto_width_max_dip = max;
        assert_eq!(
            s.normalize(),
            Err("Invalid auto width bounds"),
            "expected error for bounds ({min}, {max})"
        );
    }

    for (min, max) in [(120, 120), (1600, 1600), (220, 680)] {
        let mut s = Settings::default();
        s.components.media_bar.auto_width_min_dip = min;
        s.components.media_bar.auto_width_max_dip = max;
        s.normalize().unwrap();
    }
}

#[test]
fn unified_taskbar_layout_and_metrics_cycle_interval_validate() {
    let settings = Settings::default();
    assert!(!settings.metrics.enabled);
    assert!(settings.metrics.show_in_taskbar);
    assert_eq!(settings.metrics.mode, MetricsLayoutMode::Cycle);
    assert_eq!(settings.metrics.style, MetricsVisualStyle::Compact);
    assert_eq!(settings.metrics.cycle_interval_secs, 8);
    assert_eq!(
        settings.metrics.enabled_metrics,
        vec![MetricKind::Cpu, MetricKind::Memory]
    );
    assert!(!NO_MEDIA_ALLOWED_MAIN_UNITS.contains(&Unit::Metrics));
    assert!(!NO_MEDIA_ALLOWED_MAIN_UNITS.contains(&Unit::Timer));
    assert_eq!(
        NO_MEDIA_ALLOWED_MAIN_UNITS,
        [
            Unit::QuickLaunch,
            Unit::AppVolume,
            Unit::InputDevice,
            Unit::OutputDevice,
        ]
    );

    let default_layout = settings
        .display
        .effective_layout("DISPLAY-1", Mode::Taskbar);
    assert_eq!(default_layout.validate(None), Ok(()));
    let Surface::Taskbar { islands } = &default_layout.surface else {
        panic!("expected taskbar layout");
    };
    assert_eq!(islands.len(), 1);
    assert!(
        !islands[0]
            .blocks
            .iter()
            .any(|b| matches!(b.unit, Unit::Metrics | Unit::Timer))
    );
    assert!(
        islands[0]
            .blocks
            .iter()
            .any(|b| b.unit == Unit::QuickLaunch && b.visible)
    );

    // Metrics cycle interval bounds: 2..=30
    for bad in [0, 1, 31, 60] {
        let mut s = Settings::default();
        s.metrics.cycle_interval_secs = bad;
        assert_eq!(s.normalize(), Err("Invalid metrics cycle interval"));
    }
    for ok in [2, 8, 15, 30] {
        let mut s = Settings::default();
        s.metrics.cycle_interval_secs = ok;
        s.normalize().unwrap();
    }

    // PreferenceChanges & Scope::Metrics round-trip
    let mut customized = Settings::default();
    customized.metrics.enabled = true;
    customized.metrics.mode = MetricsLayoutMode::Split;
    customized.metrics.style = MetricsVisualStyle::Ring;
    customized.metrics.enabled_metrics = vec![MetricKind::Gpu, MetricKind::Gpu, MetricKind::Cpu];
    customized.normalize().unwrap();
    assert_eq!(
        customized.metrics.enabled_metrics,
        vec![MetricKind::Gpu, MetricKind::Cpu]
    );

    let diff = PreferenceChanges::between(&settings, &customized).expect("metrics diff");
    assert!(diff.metrics.is_some());
    assert!(diff.media_bar.is_none());

    let mut applied = settings.clone();
    Mutation::SetPreferences {
        changes: Box::new(diff),
    }
    .preview(&mut applied)
    .unwrap();
    assert_eq!(applied.metrics, customized.metrics);

    applied.reset(Scope::Metrics, Settings::default());
    assert_eq!(applied.metrics, Settings::default().metrics);
}

#[test]
fn button_icon_size_dip_defaults_round_trips_and_validates_bounds() {
    assert_eq!(AppearanceSettings::default().button_icon_size_dip, 20);
    assert_eq!(Settings::default().appearance.button_icon_size_dip, 20);

    let legacy_appearance: AppearanceSettings =
        serde_json::from_str(r#"{"theme":"af","taskbar_background":false}"#).unwrap();
    assert_eq!(legacy_appearance.button_icon_size_dip, 20);
    let legacy_settings: Settings =
        serde_json::from_str(r#"{"appearance":{"theme":"af"}}"#).unwrap();
    assert_eq!(legacy_settings.appearance.button_icon_size_dip, 20);

    for valid_size in [14, 26] {
        let mut s = Settings::default();
        s.appearance.button_icon_size_dip = valid_size;
        s.normalize().unwrap();

        let json = serde_json::to_string(&s).unwrap();
        let mut decoded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.appearance.button_icon_size_dip, valid_size);
        decoded.normalize().unwrap();
    }

    for invalid_size in [13, 27] {
        let mut s = Settings::default();
        s.appearance.button_icon_size_dip = invalid_size;
        assert_eq!(s.normalize(), Err("Invalid button icon size"));
    }
}

#[test]
fn blurred_cover_style_and_lyric_word_effects_default_round_trip_and_validate() {
    let defaults = Settings::default();
    assert_eq!(
        defaults.appearance.blurred_cover_style,
        BlurredCoverStyle::AmbientMesh
    );
    assert_eq!(
        defaults.components.media_bar.lyrics_word_effect,
        LyricWordEffect::Sweep
    );
    assert_eq!(defaults.components.media_bar.lyrics_glow_radius_px, 23);
    assert_eq!(defaults.components.media_bar.lyrics_glow_strength, 75);
    assert_eq!(
        defaults.components.media_bar.lyrics_inactive_blur_tenths_px,
        19
    );
    assert!(defaults.components.media_bar.lyrics_auto_color);
    assert_eq!(
        defaults.components.media_bar.lyrics_custom_highlight_hex,
        None
    );
    assert_eq!(defaults.components.media_bar.lyrics_custom_base_hex, None);

    // Legacy JSON without new fields deserializes to exact defaults.
    let legacy_settings: Settings = serde_json::from_str(
        r#"{"appearance":{"theme":"af","blurred_cover_backdrop":true},"components":{"media_bar":{"lyrics_word_by_word":true}}}"#,
    )
    .unwrap();
    assert_eq!(
        legacy_settings.appearance.blurred_cover_style,
        BlurredCoverStyle::AmbientMesh
    );
    assert_eq!(
        legacy_settings.components.media_bar.lyrics_word_effect,
        LyricWordEffect::Sweep
    );
    assert_eq!(
        legacy_settings.components.media_bar.lyrics_glow_radius_px,
        23
    );
    assert_eq!(
        legacy_settings.components.media_bar.lyrics_glow_strength,
        75
    );
    assert_eq!(
        legacy_settings
            .components
            .media_bar
            .lyrics_inactive_blur_tenths_px,
        19
    );
    assert!(legacy_settings.components.media_bar.lyrics_auto_color);
    assert_eq!(
        legacy_settings
            .components
            .media_bar
            .lyrics_custom_highlight_hex,
        None
    );
    assert_eq!(
        legacy_settings.components.media_bar.lyrics_custom_base_hex,
        None
    );

    // BlurredCoverStyle snake_case roundtrip.
    for (style, json_name) in [
        (BlurredCoverStyle::AmbientMesh, "\"ambient_mesh\""),
        (BlurredCoverStyle::CrispEdge, "\"crisp_edge\""),
    ] {
        let encoded = serde_json::to_string(&style).unwrap();
        assert_eq!(encoded, json_name);
        let decoded: BlurredCoverStyle = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, style);
    }

    // LyricWordEffect::ALL snake_case roundtrip.
    let expected_effects = [
        (LyricWordEffect::Sweep, "\"sweep\""),
        (LyricWordEffect::Feather, "\"feather\""),
        (LyricWordEffect::SpringLift, "\"spring_lift\""),
        (LyricWordEffect::LuminousGlow, "\"luminous_glow\""),
        (LyricWordEffect::FocusDepth, "\"focus_depth\""),
    ];
    assert_eq!(expected_effects.len(), LyricWordEffect::ALL.len());
    for (effect, json_name) in expected_effects {
        let encoded = serde_json::to_string(&effect).unwrap();
        assert_eq!(encoded, json_name);
        let decoded: LyricWordEffect = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, effect);
        assert!(LyricWordEffect::ALL.contains(&effect));
    }

    // Full Settings roundtrip with non-default styles, boundary values, and custom hex colors.
    let mut custom = Settings::default();
    custom.appearance.blurred_cover_backdrop = true;
    custom.appearance.blurred_cover_style = BlurredCoverStyle::CrispEdge;
    custom.components.media_bar.lyrics_word_effect = LyricWordEffect::LuminousGlow;
    custom.components.media_bar.lyrics_glow_radius_px = 28;
    custom.components.media_bar.lyrics_glow_strength = 100;
    custom.components.media_bar.lyrics_inactive_blur_tenths_px = 40;
    custom.components.media_bar.lyrics_auto_color = false;
    custom.components.media_bar.lyrics_custom_highlight_hex = Some(" #FF8800 ".into());
    custom.components.media_bar.lyrics_custom_base_hex = Some(" #112233CC ".into());
    custom.normalize().unwrap();
    assert_eq!(
        custom
            .components
            .media_bar
            .lyrics_custom_highlight_hex
            .as_deref(),
        Some("#FF8800")
    );
    assert_eq!(
        custom
            .components
            .media_bar
            .lyrics_custom_base_hex
            .as_deref(),
        Some("#112233CC")
    );

    let json = serde_json::to_string(&custom).unwrap();
    let mut decoded: Settings = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, custom);
    decoded.normalize().unwrap();

    // Lower bounds (0) are valid.
    let mut zeros = Settings::default();
    zeros.components.media_bar.lyrics_glow_radius_px = 0;
    zeros.components.media_bar.lyrics_glow_strength = 0;
    zeros.components.media_bar.lyrics_inactive_blur_tenths_px = 0;
    zeros.normalize().unwrap();

    // Out-of-range numeric bounds are rejected.
    let mut bad_radius = Settings::default();
    bad_radius.components.media_bar.lyrics_glow_radius_px = 29;
    assert!(bad_radius.normalize().is_err());

    let mut bad_strength = Settings::default();
    bad_strength.components.media_bar.lyrics_glow_strength = 101;
    assert!(bad_strength.normalize().is_err());

    let mut bad_blur = Settings::default();
    bad_blur.components.media_bar.lyrics_inactive_blur_tenths_px = 41;
    assert!(bad_blur.normalize().is_err());

    // Invalid hex strings are rejected for both custom highlight and base colors.
    for bad_hex in ["112233", "#12345", "#1234567", "#GGGGGG", "", "   "] {
        let mut bad_hi = Settings::default();
        bad_hi.components.media_bar.lyrics_custom_highlight_hex = Some(bad_hex.into());
        assert!(
            bad_hi.normalize().is_err(),
            "expected error for lyrics_custom_highlight_hex {bad_hex:?}"
        );

        let mut bad_base = Settings::default();
        bad_base.components.media_bar.lyrics_custom_base_hex = Some(bad_hex.into());
        assert!(
            bad_base.normalize().is_err(),
            "expected error for lyrics_custom_base_hex {bad_hex:?}"
        );
    }
}

#[test]
fn spectrum_color_mode_defaults_accent_and_round_trips() {
    assert_eq!(
        Settings::default().components.media_bar.spectrum_color_mode,
        SpectrumColorMode::Accent
    );
    let legacy: Settings =
        serde_json::from_str(r#"{"components":{"media_bar":{"spectrum_style":"bars"}}}"#).unwrap();
    assert_eq!(
        legacy.components.media_bar.spectrum_color_mode,
        SpectrumColorMode::Accent
    );
    for (mode, json) in [
        (SpectrumColorMode::Accent, "\"accent\""),
        (SpectrumColorMode::Monochrome, "\"monochrome\""),
    ] {
        assert_eq!(serde_json::to_string(&mode).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<SpectrumColorMode>(json).unwrap(),
            mode
        );
    }
}

#[test]
fn timer_settings_defaults_validate_preference_changes_and_reset() {
    let defaults = Settings::default();
    assert!(!defaults.timer.enabled);
    assert!(defaults.timer.show_in_taskbar);
    assert!(defaults.timer.show_desktop_card);
    assert_eq!(defaults.timer.focus_minutes, 25);
    assert_eq!(defaults.timer.short_break_minutes, 5);
    assert_eq!(defaults.timer.long_break_minutes, 15);
    assert_eq!(defaults.timer.long_break_every, 4);
    assert!(!defaults.timer.auto_advance);
    assert!(defaults.timer.notify_on_complete);
    assert!(defaults.timer.sound_on_complete);
    assert_eq!(defaults.timer.visual_style, TimerVisualStyle::MinimalLine);
    assert!(defaults.timer.task_label.is_empty());
    defaults.timer.pomodoro_config().validate().unwrap();

    let legacy: Settings = serde_json::from_str("{}").unwrap();
    assert_eq!(legacy.timer, TimerSettings::default());

    let mut custom = defaults.clone();
    custom.timer.enabled = true;
    custom.timer.visual_style = TimerVisualStyle::CapsuleFill;
    custom.timer.focus_minutes = 50;
    custom.timer.short_break_minutes = 10;
    custom.timer.long_break_minutes = 20;
    custom.timer.long_break_every = 3;
    custom.timer.auto_advance = true;
    custom.timer.notify_on_complete = false;
    custom.timer.sound_on_complete = false;
    custom.timer.task_label = " 会议 ".into();
    custom.normalize().unwrap();
    assert_eq!(custom.timer.task_label, "会议");

    let diff = PreferenceChanges::between(&defaults, &custom).expect("timer diff");
    assert_eq!(diff.timer.as_ref(), Some(&custom.timer));
    let mut preview = defaults.clone();
    Mutation::SetPreferences {
        changes: Box::new(diff),
    }
    .preview(&mut preview)
    .unwrap();
    assert_eq!(preview.timer, custom.timer);

    preview.reset(Scope::Timer, defaults.clone());
    assert_eq!(preview.timer, defaults.timer);

    for bad in [
        TimerSettings {
            focus_minutes: 0,
            ..Default::default()
        },
        TimerSettings {
            focus_minutes: 121,
            ..Default::default()
        },
        TimerSettings {
            short_break_minutes: 61,
            ..Default::default()
        },
        TimerSettings {
            long_break_minutes: 91,
            ..Default::default()
        },
        TimerSettings {
            long_break_every: 0,
            ..Default::default()
        },
        TimerSettings {
            long_break_every: 13,
            ..Default::default()
        },
        TimerSettings {
            task_label: "a".repeat(65),
            ..Default::default()
        },
    ] {
        let mut s = Settings {
            timer: bad,
            ..Default::default()
        };
        assert!(s.normalize().is_err());
    }
}

#[test]
fn quick_control_buttons_default_round_trip_and_deduplicate() {
    let defaults = Settings::default();
    assert_eq!(
        defaults.components.media_bar.quick_control_buttons,
        QuickControlButton::default_list()
    );
    let legacy: Settings = serde_json::from_str(
        r#"{"components":{"media_bar":{"hover_controls_mode":"inline_blur"}}}"#,
    )
    .unwrap();
    assert_eq!(
        legacy.components.media_bar.quick_control_buttons,
        QuickControlButton::default_list()
    );

    let mut custom = defaults.clone();
    custom.components.media_bar.quick_control_buttons = vec![
        QuickControlButton::Previous,
        QuickControlButton::PlayPause,
        QuickControlButton::Previous,
        QuickControlButton::Queue,
        QuickControlButton::InputDevice,
        QuickControlButton::Queue,
    ];
    custom.normalize().unwrap();
    assert_eq!(
        custom.components.media_bar.quick_control_buttons,
        vec![
            QuickControlButton::Previous,
            QuickControlButton::PlayPause,
            QuickControlButton::Queue,
            QuickControlButton::InputDevice,
        ]
    );

    let encoded = serde_json::to_string(&custom).unwrap();
    let decoded: Settings = serde_json::from_str(&encoded).unwrap();
    assert_eq!(
        decoded.components.media_bar.quick_control_buttons,
        custom.components.media_bar.quick_control_buttons
    );
}

#[test]
fn default_taskbar_layout_omits_unchecked_permanent_quick_controls() {
    let layout = DisplaySettings::default().effective_layout("primary", Mode::Taskbar);
    let af_components::Surface::Taskbar { islands } = layout.surface else {
        panic!("expected taskbar layout");
    };
    let units: Vec<Unit> = islands[0].blocks.iter().map(|b| b.unit).collect();
    assert!(!units.contains(&Unit::Playback));
    assert!(!units.contains(&Unit::OutputDevice));
    assert!(!units.contains(&Unit::InputDevice));
    assert!(!units.contains(&Unit::AppVolume));
    assert!(!units.contains(&Unit::Queue));
    assert!(units.contains(&Unit::QuickLaunch));
}

#[test]
fn lyric_effect_four_axes_presets_custom_mix_and_validation() {
    let mut mb = MediaBarVisualSettings::default();
    assert_eq!(
        mb.matching_lyric_effect_preset(),
        Some(LyricWordEffect::Sweep)
    );

    for preset in LyricWordEffect::ALL {
        mb.apply_lyric_effect_preset(preset);
        assert_eq!(mb.matching_lyric_effect_preset(), Some(preset));
        let axes = mb.resolved_lyric_effect_axes();
        let (g, f, m, glow, defocus) = preset.preset_axes();
        assert_eq!(
            (
                axes.granularity,
                axes.fill,
                axes.motion,
                axes.word_glow,
                axes.unsung_defocus
            ),
            (g, f, m, glow, defocus)
        );
    }

    // 自由混搭组合不应误匹配任何预设。
    mb.lyrics_effect_customized = true;
    mb.lyrics_highlight_granularity = LyricHighlightGranularity::Word;
    mb.lyrics_fill_style = LyricFillStyle::SoftFeather;
    mb.lyrics_motion_style = LyricMotionStyle::SpringLift;
    mb.lyrics_word_glow = true;
    mb.lyrics_unsung_defocus = true;
    mb.lyrics_spring_lift_tenths_px = 70;
    assert_eq!(mb.matching_lyric_effect_preset(), None);
    let axes = mb.resolved_lyric_effect_axes();
    assert_eq!(axes.granularity, LyricHighlightGranularity::Word);
    assert_eq!(axes.fill, LyricFillStyle::SoftFeather);
    assert_eq!(axes.motion, LyricMotionStyle::SpringLift);
    assert_eq!(axes.spring_lift_tenths_px, 70);
    assert!(axes.word_glow);
    assert!(axes.unsung_defocus);

    // 关闭逐字开关时粒度收敛为整行。
    mb.lyrics_word_by_word = false;
    assert_eq!(
        mb.resolved_lyric_effect_axes().granularity,
        LyricHighlightGranularity::Line
    );

    // 旧 JSON 缺省反序列化兼容。
    let legacy: Settings = serde_json::from_str(
        r#"{"components":{"media_bar":{"lyrics_word_effect":"luminous_glow"}}}"#,
    )
    .unwrap();
    let legacy_axes = legacy.components.media_bar.resolved_lyric_effect_axes();
    assert!(legacy_axes.word_glow);
    assert_eq!(
        legacy.components.media_bar.matching_lyric_effect_preset(),
        Some(LyricWordEffect::LuminousGlow)
    );

    // 滑块边界校验。
    let mut bad = Settings::default();
    bad.components.media_bar.lyrics_spring_lift_tenths_px = 5;
    assert!(bad.normalize().is_err());
    bad.components.media_bar.lyrics_spring_lift_tenths_px = 95;
    assert!(bad.normalize().is_err());
}

#[test]
fn desktop_card_placement_legacy_json_defaults_step3_flags_to_false() {
    let legacy = r#"{
        "card_id": "media_card",
        "display_id": "primary",
        "x_dip": 48.0,
        "y_dip": 64.0,
        "width_dip": 460.0,
        "height_dip": 428.0,
        "show_lyrics": true,
        "pinned": true
    }"#;
    let parsed: DesktopCardPlacement = serde_json::from_str(legacy).unwrap();
    assert!(!parsed.ambient_cover_glow);
    assert!(!parsed.show_mini_spectrum);
    assert!(!parsed.immersive_mode);
    assert!(parsed.show_lyrics);
    assert!(parsed.pinned);
}
