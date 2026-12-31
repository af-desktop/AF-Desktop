//! 内置皮肤预设，对齐 Windows 11 Fluent 统一克制外观。

use crate::{
    BloomTokens, BuiltinSkinId, ColorTokens, ControlTokens, DEFAULT_MONO_FAMILY,
    DEFAULT_SANS_FAMILY, FontWeightTokens, IconPackId, NativeBackdropKind, RadiusTokens, SCHEMA,
    STEP_DIP, Skin, SpacingTokens, SurfaceMaterial, TypographyTokens,
};

pub(crate) fn builtin(id: BuiltinSkinId) -> Skin {
    match id {
        BuiltinSkinId::DarkFrosted => dark_frosted(),
        BuiltinSkinId::LightMinimal => light_minimal(),
        BuiltinSkinId::HighContrast => high_contrast(),
    }
}

pub(crate) fn default_radius() -> RadiusTokens {
    RadiusTokens {
        sm_dip: 4.0,
        md_dip: 6.0,
        lg_dip: 12.0,
        card_dip: 8.0,
        taskbar_dip: 8.0,
        border_width_dip: 1.0,
        focus_border_width_dip: 2.0,
    }
}

pub(crate) fn default_spacing() -> SpacingTokens {
    SpacingTokens {
        xxs_dip: 2.0,
        xs_dip: 4.0,
        sm_dip: 8.0,
        md_dip: 12.0,
        lg_dip: 16.0,
        xl_dip: 24.0,
    }
}

pub(crate) const fn default_toolbar_label_dip() -> f32 {
    12.0
}
pub(crate) const fn default_tooltip_dip() -> f32 {
    12.0
}
pub(crate) const fn default_metric_label_dip() -> f32 {
    14.0
}
pub(crate) const fn default_metric_value_dip() -> f32 {
    14.0
}
pub(crate) const fn default_popover_heading_dip() -> f32 {
    16.0
}
pub(crate) const fn default_popover_title_dip() -> f32 {
    14.0
}
pub(crate) const fn default_popover_body_dip() -> f32 {
    13.0
}
pub(crate) const fn default_popover_caption_dip() -> f32 {
    11.5
}
pub(crate) const fn default_lyric_desktop_dip() -> f32 {
    TypographyTokens::DEFAULT_LYRIC_DESKTOP_DIP
}
pub(crate) const fn default_spectrum_height_dip() -> f32 {
    36.0
}
pub(crate) const fn default_taskbar_button_dip() -> f32 {
    28.0
}
pub(crate) const fn default_taskbar_button_gap_dip() -> f32 {
    4.0
}

pub(crate) fn default_controls() -> ControlTokens {
    ControlTokens {
        toolbar_button_dip: 36.0,
        toolbar_icon_dip: ControlTokens::BUTTON_ICON_DEFAULT_DIP,
        toolbar_padding_x_dip: 6.0,
        toolbar_padding_y_dip: 4.0,
        toolbar_gap_dip: 4.0,
        toolbar_divider_dip: 1.0,
        taskbar_button_dip: default_taskbar_button_dip(),
        taskbar_button_gap_dip: default_taskbar_button_gap_dip(),
        tooltip_padding_x_dip: 8.0,
        tooltip_padding_y_dip: 4.0,
        tooltip_min_height_dip: 24.0,
        tooltip_max_width_dip: 320.0,
        metric_min_width_dip: 68.0,
        metric_padding_x_dip: 4.0,
        metric_padding_y_dip: 2.0,
        spectrum_width_dip: 112.0,
        spectrum_min_width_dip: 56.0,
        spectrum_bar_min_width_dip: 2.2,
        spectrum_bar_gap_dip: 1.6,
        spectrum_height_dip: default_spectrum_height_dip(),
        popover_width_dip: 340.0,
        popover_max_height_dip: 448.0,
        popover_padding_dip: 10.0,
        popover_item_height_dip: 34.0,
        popover_row_height_dip: 44.0,
        popover_item_padding_x_dip: 10.0,
        popover_item_padding_y_dip: 6.0,
        popover_icon_dip: 16.0,
        popover_section_gap_dip: 8.0,
        popover_row_gap_dip: 4.0,
        popover_anchor_gap_dip: 6.0,
        popover_screen_margin_dip: 6.0,
        popover_compact_width_dip: 320.0,
        popover_compact_list_max_height_dip: 280.0,
        popover_volume_width_dip: 132.0,
        popover_volume_slider_height_dip: 150.0,
        popover_audio_width_dip: 320.0,
        popover_audio_apps_height_dip: 176.0,
        popover_dropdown_max_height_dip: 220.0,
        popover_dropdown_height_dip: 32.0,
        popover_app_icon_dip: 20.0,
        popover_accent_bar_width_dip: 3.0,
        popover_accent_bar_inset_dip: 8.0,
        popover_button_sm_dip: 28.0,
        slider_track_height_dip: 4.0,
        slider_thumb_dip: 14.0,
        slider_thumb_lg_dip: 18.0,
        slider_thumb_ring_dip: 3.0,
        slider_thumb_dot_dip: 8.0,
        scrollbar_width_dip: 4.0,
        divider_thickness_dip: 1.0,
    }
}

pub(crate) fn default_typography() -> TypographyTokens {
    TypographyTokens {
        sans_family: DEFAULT_SANS_FAMILY.to_string(),
        mono_family: DEFAULT_MONO_FAMILY.to_string(),
        ui_base_px: 16.0,
        mono_px: 13.0,
        taskbar_primary_dip: 14.5,
        taskbar_secondary_dip: 12.0,
        card_title_dip: 15.0,
        card_body_dip: 13.0,
        caption_dip: 11.5,
        toolbar_label_dip: default_toolbar_label_dip(),
        tooltip_dip: default_tooltip_dip(),
        metric_label_dip: default_metric_label_dip(),
        metric_value_dip: default_metric_value_dip(),
        popover_heading_dip: default_popover_heading_dip(),
        popover_title_dip: default_popover_title_dip(),
        popover_body_dip: default_popover_body_dip(),
        popover_caption_dip: default_popover_caption_dip(),
        lyric_desktop_dip: default_lyric_desktop_dip(),
        weights: FontWeightTokens::default(),
    }
}

fn dark_frosted() -> Skin {
    let tint = [28, 34, 48, 168];
    Skin {
        schema: SCHEMA,
        id: BuiltinSkinId::DarkFrosted.as_str().to_string(),
        name_key: "skin.dark_frosted".to_string(),
        name_zh: "深色磨砂".to_string(),
        is_dark: true,
        high_contrast: false,
        step_dip: STEP_DIP,
        colors: ColorTokens {
            background: [24, 28, 38, 255],
            foreground: [244, 247, 252, 255],
            surface: [30, 36, 48, 224],
            card: [34, 41, 56, 208],
            card_gradient: [[44, 53, 72, 218], [32, 39, 53, 212], [24, 29, 41, 220]],
            card_gradient_middle: 0.45,
            popover: [32, 38, 52, 242],
            popover_foreground: [244, 247, 252, 255],
            muted: [42, 49, 66, 255],
            muted_foreground: [176, 186, 204, 255],
            primary: [96, 205, 255, 255],
            primary_foreground: [14, 22, 34, 255],
            secondary: [46, 54, 72, 255],
            secondary_foreground: [236, 241, 249, 255],
            accent: [96, 205, 255, 255],
            accent_foreground: [14, 22, 34, 255],
            border: [255, 255, 255, 28],
            border_focused: [96, 205, 255, 220],
            input: [38, 45, 61, 255],
            ring: [96, 205, 255, 196],
            selection: [96, 205, 255, 68],
            progress_track: [255, 255, 255, 36],
            success: [108, 203, 95, 255],
            warning: [252, 225, 0, 255],
            danger: [255, 153, 164, 255],
            info: [96, 205, 255, 255],
        },
        surface_card: SurfaceMaterial::NativeGlass {
            backdrop: NativeBackdropKind::Acrylic,
            blur_dip: 16.0,
            tint,
        },
        surface_taskbar: SurfaceMaterial::NativeGlass {
            backdrop: NativeBackdropKind::Acrylic,
            blur_dip: 6.0,
            tint,
        },
        bloom: BloomTokens {
            enabled: true,
            radius_dip: 7.0,
            threshold: 0.40,
            intensity: 1.25,
            glow: [96, 205, 255, 255],
            hover_glow_alpha: 88,
            idle_glow_alpha: 36,
        },
        radius: default_radius(),
        spacing: default_spacing(),
        typography: default_typography(),
        controls: default_controls(),
        icon_pack: IconPackId::FluentRegular,
    }
}

fn light_minimal() -> Skin {
    let tint = [255, 255, 255, 196];
    Skin {
        schema: SCHEMA,
        id: BuiltinSkinId::LightMinimal.as_str().to_string(),
        name_key: "skin.light_minimal".to_string(),
        name_zh: "浅色简约".to_string(),
        is_dark: false,
        high_contrast: false,
        step_dip: STEP_DIP,
        colors: ColorTokens {
            background: [246, 248, 252, 255],
            foreground: [24, 28, 36, 255],
            surface: [252, 253, 255, 236],
            card: [255, 255, 255, 224],
            card_gradient: [
                [255, 255, 255, 238],
                [248, 250, 254, 230],
                [241, 245, 251, 234],
            ],
            card_gradient_middle: 0.50,
            popover: [255, 255, 255, 248],
            popover_foreground: [24, 28, 36, 255],
            muted: [235, 239, 246, 255],
            muted_foreground: [92, 102, 118, 255],
            primary: [0, 103, 192, 255],
            primary_foreground: [255, 255, 255, 255],
            secondary: [237, 241, 248, 255],
            secondary_foreground: [24, 28, 36, 255],
            accent: [0, 103, 192, 255],
            accent_foreground: [255, 255, 255, 255],
            border: [24, 28, 36, 24],
            border_focused: [0, 103, 192, 220],
            input: [255, 255, 255, 255],
            ring: [0, 103, 192, 176],
            selection: [0, 103, 192, 42],
            progress_track: [24, 28, 36, 28],
            success: [15, 123, 15, 255],
            warning: [157, 93, 0, 255],
            danger: [196, 43, 28, 255],
            info: [0, 103, 192, 255],
        },
        surface_card: SurfaceMaterial::NativeGlass {
            backdrop: NativeBackdropKind::Acrylic,
            blur_dip: 14.0,
            tint,
        },
        surface_taskbar: SurfaceMaterial::NativeGlass {
            backdrop: NativeBackdropKind::Acrylic,
            blur_dip: 5.0,
            tint,
        },
        bloom: BloomTokens {
            enabled: true,
            radius_dip: 5.0,
            threshold: 0.65,
            intensity: 0.45,
            glow: [0, 103, 192, 255],
            hover_glow_alpha: 48,
            idle_glow_alpha: 16,
        },
        radius: default_radius(),
        spacing: default_spacing(),
        typography: default_typography(),
        controls: default_controls(),
        icon_pack: IconPackId::FluentRegular,
    }
}

fn high_contrast() -> Skin {
    let mut radius = default_radius();
    radius.border_width_dip = 1.5;
    radius.focus_border_width_dip = 2.5;
    let solid = SurfaceMaterial::Solid {
        color: [0, 0, 0, 255],
    };

    Skin {
        schema: SCHEMA,
        id: BuiltinSkinId::HighContrast.as_str().to_string(),
        name_key: "skin.high_contrast".to_string(),
        name_zh: "高对比度".to_string(),
        is_dark: true,
        high_contrast: true,
        step_dip: STEP_DIP,
        colors: ColorTokens {
            background: [0, 0, 0, 255],
            foreground: [255, 255, 255, 255],
            surface: [0, 0, 0, 255],
            card: [0, 0, 0, 255],
            card_gradient: [[0, 0, 0, 255]; 3],
            card_gradient_middle: 0.50,
            popover: [0, 0, 0, 255],
            popover_foreground: [255, 255, 255, 255],
            muted: [16, 16, 16, 255],
            muted_foreground: [230, 230, 230, 255],
            primary: [255, 235, 59, 255],
            primary_foreground: [0, 0, 0, 255],
            secondary: [0, 0, 0, 255],
            secondary_foreground: [255, 255, 255, 255],
            accent: [0, 255, 255, 255],
            accent_foreground: [0, 0, 0, 255],
            border: [255, 255, 255, 255],
            border_focused: [255, 235, 59, 255],
            input: [0, 0, 0, 255],
            ring: [255, 235, 59, 255],
            selection: [0, 255, 255, 255],
            progress_track: [128, 128, 128, 255],
            success: [0, 255, 128, 255],
            warning: [255, 235, 59, 255],
            danger: [255, 82, 82, 255],
            info: [0, 255, 255, 255],
        },
        surface_card: solid.clone(),
        surface_taskbar: solid,
        bloom: BloomTokens {
            enabled: false,
            radius_dip: 0.0,
            threshold: 1.0,
            intensity: 0.0,
            glow: [255, 235, 59, 255],
            hover_glow_alpha: 0,
            idle_glow_alpha: 0,
        },
        radius,
        spacing: default_spacing(),
        typography: default_typography(),
        controls: default_controls(),
        icon_pack: IconPackId::FluentFilled,
    }
}
