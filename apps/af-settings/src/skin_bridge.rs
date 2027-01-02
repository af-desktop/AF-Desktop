//! `af-skin` 共享皮肤到 GPUI `Theme` 的唯一适配边界。

use std::rc::Rc;

use af_contract::settings::{AccentSource, AppearanceSettings, BackdropPreference};
use af_skin::{Rgba8, Skin, SurfaceMaterial, SystemEnv, hex_rgba, parse_hex_rgba};
use gpui_kit::{
    App, SharedString, WindowBackgroundAppearance,
    component::theme::{Theme, ThemeConfig, ThemeConfigColors, ThemeMode},
    px,
};

/// 已应用皮肤的缓存指纹，用于避免 `sync_chrome` 冗余刷新。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkinSignature {
    theme_id: String,
    native_backdrop: BackdropPreference,
    accent_source: AccentSource,
    custom_accent_hex: Option<String>,
    font_family: Option<String>,
    text_scale_percent: u8,
    system_light: bool,
    transparency_enabled: bool,
    system_high_contrast: Option<(Rgba8, Rgba8)>,
    system_accent: Option<Rgba8>,
}

pub(crate) fn skin_signature(appearance: &AppearanceSettings, env: SystemEnv) -> SkinSignature {
    let accent_source = appearance.accent_source;
    let custom_accent_hex = (accent_source == AccentSource::Custom)
        .then(|| {
            appearance
                .custom_accent_hex
                .as_deref()
                .map(str::trim)
                .filter(|hex| !hex.is_empty())
                .map(str::to_ascii_lowercase)
        })
        .flatten();
    let uses_valid_custom = custom_accent_hex
        .as_deref()
        .is_some_and(|hex| parse_hex_rgba(hex).is_ok());
    let tracks_system_accent = env.system_high_contrast.is_none()
        && (accent_source != AccentSource::Custom || !uses_valid_custom);
    SkinSignature {
        theme_id: appearance.theme.trim().to_ascii_lowercase(),
        native_backdrop: appearance.native_backdrop,
        accent_source,
        custom_accent_hex,
        font_family: appearance
            .font_family
            .as_deref()
            .map(str::trim)
            .filter(|family| !family.is_empty())
            .map(str::to_owned),
        text_scale_percent: appearance.text_scale_percent,
        system_light: env.system_light,
        transparency_enabled: env.transparency_enabled,
        system_high_contrast: env.system_high_contrast,
        system_accent: tracks_system_accent.then_some(env.system_accent).flatten(),
    }
}

/// 结合 `AppearanceSettings` 与当前系统外观环境解析完整共享 `Skin`（与 `af-host` 语义对齐）。
pub(crate) fn resolve_appearance_skin(appearance: &AppearanceSettings, env: SystemEnv) -> Skin {
    let mut skin = Skin::resolve(&appearance.theme, env).skin;

    if !skin.high_contrast {
        let seed = match appearance.accent_source {
            AccentSource::System | AccentSource::FromCover => env.system_accent,
            AccentSource::Custom => appearance
                .custom_accent_hex
                .as_deref()
                .and_then(|hex| parse_hex_rgba(hex).ok())
                .or(env.system_accent),
        };
        if let Some(seed) = seed {
            skin.apply_accent_seed(seed);
        }
    }

    if let Some(family) = appearance
        .font_family
        .as_deref()
        .map(str::trim)
        .filter(|family| !family.is_empty())
    {
        skin.typography.sans_family = family.to_owned();
    }

    let clamped_scale = appearance.text_scale_percent.clamp(80, 130);
    if clamped_scale != 100 {
        let scale = f32::from(clamped_scale) / 100.0;
        skin.typography.ui_base_px *= scale;
        skin.typography.mono_px *= scale;
        skin.typography.taskbar_primary_dip *= scale;
        skin.typography.taskbar_secondary_dip *= scale;
        skin.typography.card_title_dip *= scale;
        skin.typography.card_body_dip *= scale;
        skin.typography.caption_dip *= scale;
    }

    if skin.high_contrast || !env.transparency_enabled {
        skin.bloom.enabled = false;
        if !env.transparency_enabled {
            skin.colors.surface[3] = 255;
            skin.colors.card[3] = 255;
            skin.colors.popover[3] = 255;
            for stop in &mut skin.colors.card_gradient {
                stop[3] = 255;
            }
        }
        let solid = SurfaceMaterial::Solid {
            color: [
                skin.colors.card[0],
                skin.colors.card[1],
                skin.colors.card[2],
                255,
            ],
        };
        skin.surface_card = solid.clone();
        skin.surface_taskbar = solid;
    }

    skin
}

/// 在后台线程探测完整 Windows 系统外观环境（深浅、透明开关、高对比、系统强调色）。
/// 严禁在 UI 线程直接调用。
pub(crate) fn probe_system_env(fallback_light: bool) -> SystemEnv {
    SystemEnv {
        system_light: system_light_theme().unwrap_or(fallback_light),
        transparency_enabled: transparency_enabled(),
        system_high_contrast: system_high_contrast(),
        system_accent: system_accent_color(),
    }
}

const fn opaque_rgba(color: Rgba8) -> Rgba8 {
    [color[0], color[1], color[2], 255]
}

fn shift_rgb(color: Rgba8, delta: i16) -> Rgba8 {
    [
        (i16::from(color[0]) + delta).clamp(0, 255) as u8,
        (i16::from(color[1]) + delta).clamp(0, 255) as u8,
        (i16::from(color[2]) + delta).clamp(0, 255) as u8,
        color[3],
    ]
}

/// 纯参数将 `af_skin::Skin` 转换为 GPUI `ThemeConfig`，便于无头单元测试。
///
/// 补齐全部强调色与侧边栏/滑块/开关/分组卡片槽位；`group_box` 强制不透明纯色底
/// 以保障 DirectX ClearType 字体在 Mica/MicaAlt 上依然 100% 锐利无发虚，
/// 并在 `Opaque` 降级时自然形成 `background` / `sidebar` / `group_box` 三层原生分层纯色材质。
pub(crate) fn build_theme_config(skin: &Skin) -> Rc<ThemeConfig> {
    let mut colors = ThemeConfigColors::default();
    let background = opaque_rgba(skin.colors.background);
    let sidebar = opaque_rgba(skin.colors.surface);
    let group_box = opaque_rgba(skin.colors.card);
    let primary_hover = if skin.high_contrast {
        skin.colors.primary
    } else if skin.is_dark {
        shift_rgb(skin.colors.primary, 14)
    } else {
        shift_rgb(skin.colors.primary, -14)
    };
    let primary_active = if skin.high_contrast {
        skin.colors.primary
    } else if skin.is_dark {
        shift_rgb(skin.colors.primary, -16)
    } else {
        shift_rgb(skin.colors.primary, -28)
    };
    let sidebar_accent = if skin.high_contrast {
        skin.colors.secondary
    } else {
        skin.colors.selection
    };

    colors.background = Some(hex_rgba(background).into());
    colors.foreground = Some(hex_rgba(skin.colors.foreground).into());
    colors.border = Some(hex_rgba(skin.colors.border).into());
    colors.accent = Some(hex_rgba(skin.colors.accent).into());
    colors.accent_foreground = Some(hex_rgba(skin.colors.accent_foreground).into());
    colors.primary = Some(hex_rgba(skin.colors.primary).into());
    colors.primary_foreground = Some(hex_rgba(skin.colors.primary_foreground).into());
    colors.primary_hover = Some(hex_rgba(primary_hover).into());
    colors.primary_active = Some(hex_rgba(primary_active).into());
    colors.secondary = Some(hex_rgba(skin.colors.secondary).into());
    colors.secondary_foreground = Some(hex_rgba(skin.colors.secondary_foreground).into());
    colors.muted = Some(hex_rgba(skin.colors.muted).into());
    colors.muted_foreground = Some(hex_rgba(skin.colors.muted_foreground).into());
    colors.popover = Some(hex_rgba(skin.colors.popover).into());
    colors.popover_foreground = Some(hex_rgba(skin.colors.popover_foreground).into());
    let (input_bg, button_bg, button_fg, button_hover_bg, button_active_bg) = if skin.high_contrast
    {
        (
            skin.colors.background,
            skin.colors.background,
            skin.colors.foreground,
            skin.colors.surface,
            skin.colors.background,
        )
    } else {
        (
            skin.colors.input,
            skin.colors.secondary,
            skin.colors.secondary_foreground,
            skin.colors.muted,
            skin.colors.input,
        )
    };
    colors.input = Some(hex_rgba(input_bg).into());
    colors.button = Some(hex_rgba(button_bg).into());
    colors.button_foreground = Some(hex_rgba(button_fg).into());
    colors.button_hover = Some(hex_rgba(button_hover_bg).into());
    colors.button_active = Some(hex_rgba(button_active_bg).into());
    colors.switch = Some(hex_rgba(skin.colors.border).into());
    colors.switch_thumb = Some(hex_rgba(skin.colors.primary_foreground).into());
    colors.slider_bar = Some(hex_rgba(skin.colors.primary).into());
    colors.slider_thumb = Some(hex_rgba(skin.colors.primary).into());
    colors.ring = Some(hex_rgba(skin.colors.ring).into());
    colors.selection = Some(hex_rgba(skin.colors.selection).into());
    colors.success = Some(hex_rgba(skin.colors.success).into());
    colors.warning = Some(hex_rgba(skin.colors.warning).into());
    colors.danger = Some(hex_rgba(skin.colors.danger).into());
    colors.info = Some(hex_rgba(skin.colors.info).into());
    colors.group_box = Some(hex_rgba(group_box).into());
    colors.group_box_foreground = Some(hex_rgba(skin.colors.foreground).into());
    colors.group_box_title_foreground = Some(hex_rgba(skin.colors.muted_foreground).into());
    colors.sidebar = Some(hex_rgba(sidebar).into());
    colors.sidebar_foreground = Some(hex_rgba(skin.colors.foreground).into());
    colors.sidebar_border = Some(hex_rgba(skin.colors.border).into());
    colors.sidebar_primary = Some(hex_rgba(skin.colors.primary).into());
    colors.sidebar_primary_foreground = Some(hex_rgba(skin.colors.primary_foreground).into());
    colors.sidebar_accent = Some(hex_rgba(sidebar_accent).into());
    colors.sidebar_accent_foreground = Some(hex_rgba(skin.colors.foreground).into());
    colors.title_bar = Some(hex_rgba(background).into());

    let mut config = ThemeConfig::default();
    config.name = SharedString::from(skin.id.clone());
    config.mode = if skin.is_dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    config.is_default = false;
    config.font_size = Some(skin.typography.ui_base_px);
    config.font_family = Some(skin.typography.sans_family.clone().into());
    config.mono_font_size = Some(skin.typography.mono_px);
    config.mono_font_family = Some(skin.typography.mono_family.clone().into());
    config.colors = colors;
    Rc::new(config)
}

/// 根据全局外观、已解析皮肤与系统环境决定 GPUI 窗口原生背景材质。
/// 锁定版 `gpui-kit 0.9.1`（`gpui-pre-windows 0.3.12`）支持 `MicaBackdrop`/`MicaAltBackdrop`，
/// 但其标题栏深浅跟随 OS，因此当应用显式主题与系统明暗相反、高对比、关闭透明或选 `Solid` 时回退 `Opaque`。
pub(crate) fn resolve_window_background(
    appearance: &AppearanceSettings,
    skin: &Skin,
    env: SystemEnv,
) -> WindowBackgroundAppearance {
    let system_is_dark = !env.system_light;
    if skin.high_contrast
        || !env.transparency_enabled
        || appearance.native_backdrop == BackdropPreference::Solid
        || skin.is_dark != system_is_dark
    {
        return WindowBackgroundAppearance::Opaque;
    }
    match appearance.native_backdrop {
        BackdropPreference::MicaAlt => WindowBackgroundAppearance::MicaAltBackdrop,
        BackdropPreference::Mica | BackdropPreference::Acrylic => {
            WindowBackgroundAppearance::MicaBackdrop
        }
        BackdropPreference::Solid => WindowBackgroundAppearance::Opaque,
    }
}

/// 将解析后的 `af_skin::Skin` 应用到 GPUI 全局主题并同步刷新窗口。
pub(crate) fn apply_skin_to_gpui(skin: &Skin, cx: &mut App) {
    let config = build_theme_config(skin);
    if !cx.has_global::<Theme>() {
        Theme::change(config.mode, None, cx);
    }
    Theme::update(cx, |theme| {
        theme.apply_config(&config);
        theme.radius = px(skin.radius.md_dip);
        theme.radius_lg = px(skin.radius.card_dip);
        theme.font_size = px(skin.typography.ui_base_px);
        theme.mono_font_size = px(skin.typography.mono_px);
        theme.shadow = !skin.high_contrast;
    });
}

fn read_personalize_dword(name: windows::core::PCWSTR) -> Option<u32> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    let mut bytes = [0u8; 4];
    let mut len = bytes.len() as u32;
    // SAFETY: 预定义根键与静态 NUL 结尾宽字符串有效，缓冲区长度与传入指针一致。
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some(bytes.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    (code.0 == 0 && len as usize == bytes.len()).then(|| u32::from_le_bytes(bytes))
}

fn system_light_theme() -> Option<bool> {
    read_personalize_dword(windows::core::w!("SystemUsesLightTheme")).map(|value| value != 0)
}

fn transparency_enabled() -> bool {
    read_personalize_dword(windows::core::w!("EnableTransparency")).is_none_or(|value| value != 0)
}

/// 将 Windows DWM `AccentColor`（`0xAABBGGRR` / 小端 `ABGR`）转换为不透明直通 sRGB `Rgba8`。
pub(crate) const fn dwm_accent_abgr_to_rgba(abgr: u32) -> Rgba8 {
    let [r, g, b, _] = abgr.to_le_bytes();
    [r, g, b, 255]
}

fn system_accent_color() -> Option<Rgba8> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::{PCWSTR, w};

    fn read_dword(subkey: PCWSTR, name: PCWSTR) -> Option<u32> {
        let mut bytes = [0u8; 4];
        let mut len = bytes.len() as u32;
        // SAFETY: 预定义根键与静态 NUL 结尾宽字符串有效，缓冲区长度与传入指针一致。
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey,
                name,
                RRF_RT_REG_DWORD,
                None,
                Some(bytes.as_mut_ptr().cast()),
                Some(&mut len),
            )
        };
        (code.0 == 0 && len as usize == bytes.len()).then(|| u32::from_le_bytes(bytes))
    }

    read_dword(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"))
        .or_else(|| {
            read_dword(
                w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"),
                w!("AccentColorMenu"),
            )
        })
        .map(dwm_accent_abgr_to_rgba)
}

fn system_high_contrast() -> Option<(Rgba8, Rgba8)> {
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor};
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    let size = size_of::<HIGHCONTRASTW>() as u32;
    let mut info = HIGHCONTRASTW {
        cbSize: size,
        ..Default::default()
    };
    // SAFETY: `info` 已按 Win32 要求填写 `cbSize`，指针在同步查询调用期间有效。
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            size,
            Some((&mut info as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    if !ok || (info.dwFlags.0 & HCF_HIGHCONTRASTON.0) == 0 {
        return None;
    }
    // SAFETY: `GetSysColor` 仅读取当前系统主题颜色表，无指针与状态副作用。
    let fg = colorref_to_rgba(unsafe { GetSysColor(COLOR_WINDOWTEXT) });
    let bg = colorref_to_rgba(unsafe { GetSysColor(COLOR_WINDOW) });
    Some((fg, bg))
}

const fn colorref_to_rgba(colorref: u32) -> Rgba8 {
    [
        (colorref & 0xff) as u8,
        ((colorref >> 8) & 0xff) as u8,
        ((colorref >> 16) & 0xff) as u8,
        255,
    ]
}

#[cfg(test)]
mod tests {
    use af_contract::settings::{AccentSource, AppearanceSettings};
    use af_skin::{BuiltinSkinId, DEFAULT_SANS_FAMILY, Skin, SystemEnv, hex_rgba, parse_hex_rgba};
    use gpui_kit::component::theme::ThemeMode;

    use super::{
        build_theme_config, colorref_to_rgba, dwm_accent_abgr_to_rgba, resolve_appearance_skin,
        skin_signature,
    };

    #[test]
    fn builtin_skins_produce_complete_and_valid_theme_configs() {
        for (id, expected_mode) in [
            (BuiltinSkinId::DarkFrosted, ThemeMode::Dark),
            (BuiltinSkinId::LightMinimal, ThemeMode::Light),
            (BuiltinSkinId::HighContrast, ThemeMode::Dark),
        ] {
            let skin = Skin::builtin(id);
            let config = build_theme_config(&skin);
            assert_eq!(&*config.name, skin.id.as_str());
            assert_eq!(config.mode, expected_mode);
            assert!(!config.is_default);
            assert_eq!(config.font_size, Some(skin.typography.ui_base_px));
            assert_eq!(
                config.font_family.as_deref(),
                Some(skin.typography.sans_family.as_str())
            );
            assert_eq!(config.mono_font_size, Some(skin.typography.mono_px));
            assert_eq!(
                config.mono_font_family.as_deref(),
                Some(skin.typography.mono_family.as_str())
            );

            let c = &config.colors;
            let pairs = [
                (
                    "background",
                    c.background.as_deref(),
                    skin.colors.background,
                ),
                (
                    "foreground",
                    c.foreground.as_deref(),
                    skin.colors.foreground,
                ),
                ("border", c.border.as_deref(), skin.colors.border),
                ("accent", c.accent.as_deref(), skin.colors.accent),
                (
                    "accent_foreground",
                    c.accent_foreground.as_deref(),
                    skin.colors.accent_foreground,
                ),
                ("primary", c.primary.as_deref(), skin.colors.primary),
                (
                    "primary_foreground",
                    c.primary_foreground.as_deref(),
                    skin.colors.primary_foreground,
                ),
                ("secondary", c.secondary.as_deref(), skin.colors.secondary),
                (
                    "secondary_foreground",
                    c.secondary_foreground.as_deref(),
                    skin.colors.secondary_foreground,
                ),
                ("muted", c.muted.as_deref(), skin.colors.muted),
                (
                    "muted_foreground",
                    c.muted_foreground.as_deref(),
                    skin.colors.muted_foreground,
                ),
                ("popover", c.popover.as_deref(), skin.colors.popover),
                (
                    "popover_foreground",
                    c.popover_foreground.as_deref(),
                    skin.colors.popover_foreground,
                ),
                (
                    "input",
                    c.input.as_deref(),
                    if skin.high_contrast {
                        skin.colors.background
                    } else {
                        skin.colors.input
                    },
                ),
                (
                    "button",
                    c.button.as_deref(),
                    if skin.high_contrast {
                        skin.colors.background
                    } else {
                        skin.colors.secondary
                    },
                ),
                (
                    "button_foreground",
                    c.button_foreground.as_deref(),
                    if skin.high_contrast {
                        skin.colors.foreground
                    } else {
                        skin.colors.secondary_foreground
                    },
                ),
                (
                    "button_hover",
                    c.button_hover.as_deref(),
                    if skin.high_contrast {
                        skin.colors.surface
                    } else {
                        skin.colors.muted
                    },
                ),
                (
                    "button_active",
                    c.button_active.as_deref(),
                    if skin.high_contrast {
                        skin.colors.background
                    } else {
                        skin.colors.input
                    },
                ),
                ("switch", c.switch.as_deref(), skin.colors.border),
                (
                    "switch_thumb",
                    c.switch_thumb.as_deref(),
                    skin.colors.primary_foreground,
                ),
                ("slider_bar", c.slider_bar.as_deref(), skin.colors.primary),
                (
                    "slider_thumb",
                    c.slider_thumb.as_deref(),
                    skin.colors.primary,
                ),
                ("ring", c.ring.as_deref(), skin.colors.ring),
                ("selection", c.selection.as_deref(), skin.colors.selection),
                ("success", c.success.as_deref(), skin.colors.success),
                ("warning", c.warning.as_deref(), skin.colors.warning),
                ("danger", c.danger.as_deref(), skin.colors.danger),
                ("info", c.info.as_deref(), skin.colors.info),
                (
                    "group_box",
                    c.group_box.as_deref(),
                    super::opaque_rgba(skin.colors.card),
                ),
                (
                    "group_box_foreground",
                    c.group_box_foreground.as_deref(),
                    skin.colors.foreground,
                ),
                (
                    "group_box_title_foreground",
                    c.group_box_title_foreground.as_deref(),
                    skin.colors.muted_foreground,
                ),
                (
                    "sidebar",
                    c.sidebar.as_deref(),
                    super::opaque_rgba(skin.colors.surface),
                ),
                (
                    "sidebar_foreground",
                    c.sidebar_foreground.as_deref(),
                    skin.colors.foreground,
                ),
                (
                    "sidebar_border",
                    c.sidebar_border.as_deref(),
                    skin.colors.border,
                ),
                (
                    "sidebar_primary",
                    c.sidebar_primary.as_deref(),
                    skin.colors.primary,
                ),
                (
                    "sidebar_primary_foreground",
                    c.sidebar_primary_foreground.as_deref(),
                    skin.colors.primary_foreground,
                ),
                (
                    "sidebar_accent",
                    c.sidebar_accent.as_deref(),
                    if skin.high_contrast {
                        skin.colors.secondary
                    } else {
                        skin.colors.selection
                    },
                ),
                (
                    "sidebar_accent_foreground",
                    c.sidebar_accent_foreground.as_deref(),
                    skin.colors.foreground,
                ),
                (
                    "title_bar",
                    c.title_bar.as_deref(),
                    super::opaque_rgba(skin.colors.background),
                ),
            ];
            for (field, actual, expected) in pairs {
                let text = actual.unwrap_or_else(|| panic!("missing ThemeConfigColors.{field}"));
                assert_eq!(text, hex_rgba(expected).as_str(), "mismatch on {field}");
                assert_eq!(parse_hex_rgba(text), Ok(expected), "invalid hex on {field}");
            }
            assert!(c.primary_hover.is_some(), "missing primary_hover");
            assert!(c.primary_active.is_some(), "missing primary_active");
            if !skin.high_contrast {
                // 三层原生分层纯色材质：`background` / `sidebar` / `group_box` 互异且均 100% 不透明。
                assert_ne!(c.background, c.sidebar);
                assert_ne!(c.sidebar, c.group_box);
                assert_eq!(
                    parse_hex_rgba(c.group_box.as_deref().unwrap()).unwrap()[3],
                    255
                );
                assert_eq!(
                    parse_hex_rgba(c.sidebar.as_deref().unwrap()).unwrap()[3],
                    255
                );
            }
        }
    }

    #[test]
    fn high_contrast_system_env_overrides_theme_config_colors() {
        let env = SystemEnv {
            system_light: true,
            transparency_enabled: true,
            system_high_contrast: Some(([255, 255, 0, 255], [0, 0, 0, 255])),
            system_accent: None,
        };
        let resolved = Skin::resolve("light_minimal", env);
        let config = build_theme_config(&resolved.skin);
        assert_eq!(config.mode, ThemeMode::Dark);
        assert_eq!(config.colors.background.as_deref(), Some("#000000FF"));
        assert_eq!(config.colors.foreground.as_deref(), Some("#FFFF00FF"));
        assert_eq!(config.colors.group_box.as_deref(), Some("#000000FF"));
        assert_eq!(config.colors.sidebar.as_deref(), Some("#000000FF"));
        assert_eq!(config.colors.title_bar.as_deref(), Some("#000000FF"));
        assert_eq!(config.colors.input.as_deref(), Some("#000000FF"));
        assert_ne!(config.colors.button, config.colors.button_foreground);
        assert_ne!(config.colors.switch, config.colors.switch_thumb);
    }

    #[test]
    fn colorref_decodes_bgr_order_to_opaque_rgba() {
        assert_eq!(colorref_to_rgba(0x0011_2233), [0x33, 0x22, 0x11, 255]);
        assert_eq!(colorref_to_rgba(0x00FF_8000), [0x00, 0x80, 0xFF, 255]);
    }

    #[test]
    fn dwm_accent_decodes_abgr_order_to_opaque_rgba() {
        assert_eq!(
            dwm_accent_abgr_to_rgba(0xFF_D7_78_00),
            [0x00, 0x78, 0xD7, 255]
        );
        assert_eq!(
            dwm_accent_abgr_to_rgba(0xFF9F_7464),
            [0x64, 0x74, 0x9F, 255]
        );
        assert_eq!(
            dwm_accent_abgr_to_rgba(0x00_11_22_33),
            [0x33, 0x22, 0x11, 255]
        );
    }

    #[test]
    fn resolve_appearance_skin_defaults_to_yahei_and_syncs_typography_and_accent() {
        let env = SystemEnv::default();
        let default_appearance = AppearanceSettings::default();
        let default_skin = resolve_appearance_skin(&default_appearance, env);
        assert_eq!(default_skin.typography.sans_family, DEFAULT_SANS_FAMILY);
        assert_eq!(default_skin.typography.sans_family, "Microsoft YaHei UI");
        let default_config = build_theme_config(&default_skin);
        assert_eq!(
            default_config.font_family.as_deref(),
            Some(DEFAULT_SANS_FAMILY)
        );
        assert_eq!(
            default_config.font_size,
            Some(default_skin.typography.ui_base_px)
        );
        assert_eq!(
            default_config.mono_font_size,
            Some(default_skin.typography.mono_px)
        );

        let blank_font = AppearanceSettings {
            font_family: Some("   ".into()),
            ..AppearanceSettings::default()
        };
        assert_eq!(
            resolve_appearance_skin(&blank_font, env)
                .typography
                .sans_family,
            DEFAULT_SANS_FAMILY
        );

        let custom = AppearanceSettings {
            theme: "dark_frosted".into(),
            accent_source: AccentSource::Custom,
            custom_accent_hex: Some("#E11D48".into()),
            font_family: Some("  LXGW WenKai  ".into()),
            text_scale_percent: 120,
            ..AppearanceSettings::default()
        };
        let custom_skin = resolve_appearance_skin(&custom, env);
        assert_eq!(custom_skin.typography.sans_family, "LXGW WenKai");
        assert!(
            (custom_skin.typography.ui_base_px - default_skin.typography.ui_base_px * 1.2).abs()
                < 1e-4
        );
        assert!(
            (custom_skin.typography.mono_px - default_skin.typography.mono_px * 1.2).abs() < 1e-4
        );
        assert!(
            (custom_skin.typography.taskbar_primary_dip
                - default_skin.typography.taskbar_primary_dip * 1.2)
                .abs()
                < 1e-4
        );
        assert!(
            (custom_skin.typography.card_title_dip - default_skin.typography.card_title_dip * 1.2)
                .abs()
                < 1e-4
        );
        assert_ne!(custom_skin.colors.primary, default_skin.colors.primary);

        let custom_config = build_theme_config(&custom_skin);
        assert_eq!(custom_config.font_family.as_deref(), Some("LXGW WenKai"));
        assert_eq!(
            custom_config.font_size,
            Some(custom_skin.typography.ui_base_px)
        );
        assert_eq!(
            custom_config.mono_font_size,
            Some(custom_skin.typography.mono_px)
        );

        let clamped_low = resolve_appearance_skin(
            &AppearanceSettings {
                text_scale_percent: 50,
                ..AppearanceSettings::default()
            },
            env,
        );
        assert!(
            (clamped_low.typography.ui_base_px - default_skin.typography.ui_base_px * 0.8).abs()
                < 1e-4
        );
        let clamped_high = resolve_appearance_skin(
            &AppearanceSettings {
                text_scale_percent: 180,
                ..AppearanceSettings::default()
            },
            env,
        );
        assert!(
            (clamped_high.typography.ui_base_px - default_skin.typography.ui_base_px * 1.30).abs()
                < 1e-4
        );

        let opaque_custom = resolve_appearance_skin(
            &custom,
            SystemEnv {
                transparency_enabled: false,
                ..env
            },
        );
        assert!(!opaque_custom.surface_card.is_glass());
        assert!(!opaque_custom.bloom.enabled);
        assert_eq!(opaque_custom.colors.surface[3], 255);
        assert_eq!(opaque_custom.colors.card[3], 255);
        assert_eq!(opaque_custom.colors.popover[3], 255);
    }

    #[test]
    fn skin_signature_tracks_theme_appearance_fields_and_env_changes() {
        let base_env = SystemEnv::default();
        let base = AppearanceSettings {
            theme: "dark_frosted".into(),
            ..AppearanceSettings::default()
        };
        assert_eq!(
            skin_signature(&base, base_env),
            skin_signature(
                &AppearanceSettings {
                    theme: "  DARK_FROSTED ".into(),
                    font_family: Some("   ".into()),
                    custom_accent_hex: Some("   ".into()),
                    ..base.clone()
                },
                base_env,
            )
        );
        assert_ne!(
            skin_signature(&base, base_env),
            skin_signature(
                &AppearanceSettings {
                    theme: "light_minimal".into(),
                    ..base.clone()
                },
                base_env,
            )
        );
        assert_ne!(
            skin_signature(&base, base_env),
            skin_signature(
                &AppearanceSettings {
                    native_backdrop: af_contract::settings::BackdropPreference::MicaAlt,
                    ..base.clone()
                },
                base_env,
            )
        );
        assert_ne!(
            skin_signature(&base, base_env),
            skin_signature(
                &AppearanceSettings {
                    font_family: Some("LXGW WenKai".into()),
                    ..base.clone()
                },
                base_env,
            )
        );
        assert_eq!(
            skin_signature(
                &AppearanceSettings {
                    font_family: Some("  LXGW WenKai ".into()),
                    ..base.clone()
                },
                base_env,
            ),
            skin_signature(
                &AppearanceSettings {
                    font_family: Some("LXGW WenKai".into()),
                    ..base.clone()
                },
                base_env,
            )
        );
        assert_ne!(
            skin_signature(&base, base_env),
            skin_signature(
                &AppearanceSettings {
                    text_scale_percent: 115,
                    ..base.clone()
                },
                base_env,
            )
        );
        assert_ne!(
            skin_signature(&base, base_env),
            skin_signature(
                &AppearanceSettings {
                    accent_source: AccentSource::Custom,
                    ..base.clone()
                },
                base_env,
            )
        );
        assert_eq!(
            skin_signature(
                &AppearanceSettings {
                    accent_source: AccentSource::Custom,
                    custom_accent_hex: Some(" #E11D48 ".into()),
                    ..base.clone()
                },
                base_env,
            ),
            skin_signature(
                &AppearanceSettings {
                    accent_source: AccentSource::Custom,
                    custom_accent_hex: Some("#e11d48".into()),
                    ..base.clone()
                },
                base_env,
            )
        );
        assert_ne!(
            skin_signature(
                &AppearanceSettings {
                    accent_source: AccentSource::Custom,
                    custom_accent_hex: Some("#e11d48".into()),
                    ..base.clone()
                },
                base_env,
            ),
            skin_signature(
                &AppearanceSettings {
                    accent_source: AccentSource::Custom,
                    custom_accent_hex: Some("#0ea5e9".into()),
                    ..base.clone()
                },
                base_env,
            )
        );
        assert_ne!(
            skin_signature(&base, base_env),
            skin_signature(
                &base,
                SystemEnv {
                    system_light: true,
                    ..base_env
                }
            )
        );
        assert_ne!(
            skin_signature(&base, base_env),
            skin_signature(
                &base,
                SystemEnv {
                    transparency_enabled: false,
                    ..base_env
                }
            )
        );
        assert_ne!(
            skin_signature(&base, base_env),
            skin_signature(
                &base,
                SystemEnv {
                    system_high_contrast: Some(([255, 255, 0, 255], [0, 0, 0, 255])),
                    ..base_env
                }
            )
        );
        assert_ne!(
            skin_signature(&base, base_env),
            skin_signature(
                &base,
                SystemEnv {
                    system_accent: Some([0x64, 0x74, 0x9F, 255]),
                    ..base_env
                }
            )
        );
    }

    #[test]
    fn from_cover_accent_falls_back_to_system_accent_and_tracks_env() {
        let sys_accent = [0xE1, 0x1D, 0x48, 255];
        let base_env = SystemEnv {
            system_accent: Some(sys_accent),
            ..SystemEnv::default()
        };
        let cover = AppearanceSettings {
            theme: "dark_frosted".into(),
            accent_source: AccentSource::FromCover,
            ..AppearanceSettings::default()
        };
        let sys_expected = resolve_appearance_skin(
            &AppearanceSettings {
                accent_source: AccentSource::System,
                ..cover.clone()
            },
            base_env,
        );
        let resolved = resolve_appearance_skin(&cover, base_env);
        assert_eq!(resolved.colors.primary, sys_expected.colors.primary);
        assert_eq!(resolved.colors.accent, sys_expected.colors.accent);

        // 无封面时回退至系统强调色，因此指纹须跟随 system_accent 变化，但忽略无关的 custom_accent_hex。
        let sig = skin_signature(&cover, base_env);
        assert_ne!(
            sig,
            skin_signature(
                &cover,
                SystemEnv {
                    system_accent: Some([0x05, 0x96, 0x69, 255]),
                    ..base_env
                }
            )
        );
        assert_eq!(
            sig,
            skin_signature(
                &AppearanceSettings {
                    custom_accent_hex: Some("#2563EB".into()),
                    ..cover.clone()
                },
                base_env
            )
        );

        // Custom 缺失或无效十六进制时同样回退系统强调色并追踪 env.system_accent。
        let custom_empty = AppearanceSettings {
            theme: "dark_frosted".into(),
            accent_source: AccentSource::Custom,
            custom_accent_hex: None,
            ..AppearanceSettings::default()
        };
        assert_eq!(
            resolve_appearance_skin(&custom_empty, base_env)
                .colors
                .primary,
            sys_expected.colors.primary
        );
        assert_ne!(
            skin_signature(&custom_empty, base_env),
            skin_signature(
                &custom_empty,
                SystemEnv {
                    system_accent: Some([0x25, 0x63, 0xEB, 255]),
                    ..base_env
                }
            )
        );
    }

    #[test]
    fn local_surface_overrides_do_not_affect_settings_skin_signature_or_theme() {
        use af_contract::settings::{FrostTint, SurfaceMode};

        let env = SystemEnv::default();
        let base = AppearanceSettings {
            theme: "dark_frosted".into(),
            ..AppearanceSettings::default()
        };
        let overridden = AppearanceSettings {
            taskbar_background: true,
            surface_mode: SurfaceMode::Frosted,
            taskbar_border: true,
            frost_tint: FrostTint::Warm,
            frost_strength: 95,
            blurred_cover_backdrop: true,
            no_media_background: true,
            card_overlay_opacity: 40,
            // `font_weight` 仅作用于 `af-host` 渲染端，GPUI `Theme` 无全局字重槽位，不触发设置窗冗余换肤。
            font_weight: 700,
            ..base.clone()
        };
        assert_eq!(skin_signature(&base, env), skin_signature(&overridden, env));
        assert_eq!(
            resolve_appearance_skin(&base, env),
            resolve_appearance_skin(&overridden, env)
        );
    }

    #[test]
    fn resolve_appearance_skin_injects_system_and_custom_accent_preserving_neutrals_and_material() {
        let sys_accent = [0x64, 0x74, 0x9F, 255];
        for (theme, base_id) in [
            ("dark_frosted", BuiltinSkinId::DarkFrosted),
            ("light_minimal", BuiltinSkinId::LightMinimal),
        ] {
            let base = Skin::builtin(base_id);
            let env_with_accent = SystemEnv {
                system_accent: Some(sys_accent),
                ..SystemEnv::default()
            };

            let sys_appearance = AppearanceSettings {
                theme: theme.into(),
                accent_source: AccentSource::System,
                ..AppearanceSettings::default()
            };
            let sys_skin = resolve_appearance_skin(&sys_appearance, env_with_accent);
            assert_ne!(sys_skin.colors.primary, base.colors.primary);
            assert_eq!(sys_skin.colors.background, base.colors.background);
            assert_eq!(sys_skin.colors.surface, base.colors.surface);
            assert_eq!(sys_skin.colors.card, base.colors.card);
            assert_eq!(sys_skin.colors.popover, base.colors.popover);
            assert_eq!(sys_skin.colors.muted, base.colors.muted);
            assert_eq!(sys_skin.colors.input, base.colors.input);
            assert_eq!(sys_skin.colors.secondary, base.colors.secondary);
            assert_eq!(sys_skin.surface_card, base.surface_card);
            assert_eq!(sys_skin.surface_taskbar, base.surface_taskbar);
            assert!(
                af_skin::contrast_ratio(sys_skin.colors.primary, sys_skin.colors.background) >= 4.5
            );
            assert!(
                af_skin::contrast_ratio(
                    sys_skin.colors.primary_foreground,
                    sys_skin.colors.primary
                ) >= 4.5
            );

            let custom_appearance = AppearanceSettings {
                theme: theme.into(),
                accent_source: AccentSource::Custom,
                custom_accent_hex: Some("#E11D48".into()),
                ..AppearanceSettings::default()
            };
            let custom_skin = resolve_appearance_skin(&custom_appearance, env_with_accent);
            assert_ne!(custom_skin.colors.primary, base.colors.primary);
            assert_ne!(custom_skin.colors.primary, sys_skin.colors.primary);
            assert_eq!(custom_skin.colors.background, base.colors.background);
            assert_eq!(custom_skin.colors.card, base.colors.card);
            assert_eq!(custom_skin.surface_card, base.surface_card);
            assert_eq!(custom_skin.surface_taskbar, base.surface_taskbar);
            assert!(
                af_skin::contrast_ratio(custom_skin.colors.primary, custom_skin.colors.background)
                    >= 4.5
            );
            assert!(
                af_skin::contrast_ratio(
                    custom_skin.colors.primary_foreground,
                    custom_skin.colors.primary
                ) >= 4.5
            );
        }

        let hc_env = SystemEnv {
            system_high_contrast: Some(([255, 255, 0, 255], [0, 0, 0, 255])),
            system_accent: Some(sys_accent),
            ..SystemEnv::default()
        };
        let hc_skin = resolve_appearance_skin(
            &AppearanceSettings {
                theme: "dark_frosted".into(),
                accent_source: AccentSource::Custom,
                custom_accent_hex: Some("#E11D48".into()),
                ..AppearanceSettings::default()
            },
            hc_env,
        );
        assert!(hc_skin.high_contrast);
        assert_eq!(hc_skin.colors.primary, [255, 255, 0, 255]);
        assert!(!hc_skin.surface_card.is_glass());
    }

    #[test]
    fn resolve_window_background_respects_mica_support_and_safe_opaque_fallbacks() {
        use super::resolve_window_background;
        use af_contract::settings::BackdropPreference;
        use gpui_kit::WindowBackgroundAppearance;

        let dark_env = SystemEnv {
            system_light: false,
            transparency_enabled: true,
            ..SystemEnv::default()
        };
        let light_env = SystemEnv {
            system_light: true,
            transparency_enabled: true,
            ..SystemEnv::default()
        };

        let mica = AppearanceSettings {
            theme: "dark_frosted".into(),
            native_backdrop: BackdropPreference::Mica,
            ..AppearanceSettings::default()
        };
        let mica_skin = resolve_appearance_skin(&mica, dark_env);
        assert_eq!(
            resolve_window_background(&mica, &mica_skin, dark_env),
            WindowBackgroundAppearance::MicaBackdrop
        );

        let mica_alt = AppearanceSettings {
            theme: "light_minimal".into(),
            native_backdrop: BackdropPreference::MicaAlt,
            ..AppearanceSettings::default()
        };
        let mica_alt_skin = resolve_appearance_skin(&mica_alt, light_env);
        assert_eq!(
            resolve_window_background(&mica_alt, &mica_alt_skin, light_env),
            WindowBackgroundAppearance::MicaAltBackdrop
        );

        // 显式深浅色与系统明暗不一致时回退 Opaque，避免 DWM 标题栏与内容反差撕裂。
        assert_eq!(
            resolve_window_background(&mica, &mica_skin, light_env),
            WindowBackgroundAppearance::Opaque
        );

        let solid = AppearanceSettings {
            native_backdrop: BackdropPreference::Solid,
            ..mica.clone()
        };
        let solid_skin = resolve_appearance_skin(&solid, dark_env);
        assert_eq!(
            resolve_window_background(&solid, &solid_skin, dark_env),
            WindowBackgroundAppearance::Opaque
        );

        let no_trans_env = SystemEnv {
            transparency_enabled: false,
            ..dark_env
        };
        let no_trans_skin = resolve_appearance_skin(&mica, no_trans_env);
        assert_eq!(
            resolve_window_background(&mica, &no_trans_skin, no_trans_env),
            WindowBackgroundAppearance::Opaque
        );

        let hc = AppearanceSettings {
            theme: "high_contrast".into(),
            ..mica
        };
        let hc_skin = resolve_appearance_skin(&hc, dark_env);
        assert_eq!(
            resolve_window_background(&hc, &hc_skin, dark_env),
            WindowBackgroundAppearance::Opaque
        );
    }
}
