//! 跨任务栏、桌面卡片与 GPUI 设置中心的共享皮肤 Token 模型。
#![forbid(unsafe_code)]

mod adaptive;
pub mod brand;
mod builtins;
pub mod hct;
pub mod icons;
pub mod palette;

pub use adaptive::{average_luminance, edge_color, edge_luminance};
pub use hct::{Hct, contrast_ratio, extract_cover_seed, relative_luminance};
pub use icons::{IconId, IconPackId, builtin_icon_svg, resolve_icon_svg};
pub use palette::AccentPalette;

use serde::{Deserialize, Serialize};

/// 直通 sRGB `[r, g, b, a]`，与 `af_render::Color` 内存与语义一致。
pub type Rgba8 = [u8; 4];

/// 外部皮肤 JSON 的 schema 版本号。
pub const SCHEMA: u32 = 1;

/// 任务栏与卡片布局统一量化步长（单位：DIP）。
pub const STEP_DIP: u16 = 40;

/// 全局默认无衬线 UI 字体族（优先中文稳定字形，避免回退日文字体）。
pub const DEFAULT_SANS_FAMILY: &str = "Microsoft YaHei UI";

/// 全局默认等宽字体族。
pub const DEFAULT_MONO_FAMILY: &str = "Cascadia Mono";

/// 跟随系统深浅色的主题标识。
pub const FOLLOW_SYSTEM_ID: &str = "af";

/// 旧版深色主题兼容标识。
pub const LEGACY_DARK_ID: &str = "af-dark";

/// 旧版浅色主题兼容标识。
pub const LEGACY_LIGHT_ID: &str = "af-light";

/// 内置皮肤枚举标识。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltinSkinId {
    DarkFrosted,
    LightMinimal,
    HighContrast,
}

impl BuiltinSkinId {
    pub const ALL: [Self; 3] = [Self::DarkFrosted, Self::LightMinimal, Self::HighContrast];

    /// 返回内置皮肤的稳定 `snake_case` 标识。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DarkFrosted => "dark_frosted",
            Self::LightMinimal => "light_minimal",
            Self::HighContrast => "high_contrast",
        }
    }

    /// 识别内置皮肤正式 ID、PascalCase 名或旧版别名（忽略首尾空白与 ASCII 大小写）。
    pub fn from_id_or_alias(id: &str) -> Option<Self> {
        let trimmed = id.trim();
        if trimmed.eq_ignore_ascii_case("dark_frosted")
            || trimmed.eq_ignore_ascii_case(LEGACY_DARK_ID)
            || trimmed.eq_ignore_ascii_case("darkfrosted")
        {
            Some(Self::DarkFrosted)
        } else if trimmed.eq_ignore_ascii_case("light_minimal")
            || trimmed.eq_ignore_ascii_case(LEGACY_LIGHT_ID)
            || trimmed.eq_ignore_ascii_case("lightminimal")
        {
            Some(Self::LightMinimal)
        } else if trimmed.eq_ignore_ascii_case("high_contrast")
            || trimmed.eq_ignore_ascii_case("highcontrast")
        {
            Some(Self::HighContrast)
        } else {
            None
        }
    }
}

/// 格式化颜色为 `#RRGGBBAA` 大写十六进制字符串（供 GPUI `ThemeConfigColors` 使用）。
pub fn hex_rgba(color: Rgba8) -> String {
    let [r, g, b, a] = color;
    format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
}

/// 解析 `#RRGGBB`（alpha 默认 `255`）或 `#RRGGBBAA` 十六进制颜色字符串。
pub fn parse_hex_rgba(text: &str) -> Result<Rgba8, String> {
    let trimmed = text.trim();
    let Some(hex) = trimmed.strip_prefix('#') else {
        return Err(format!("missing '#' prefix: {trimmed}"));
    };
    if !hex.is_ascii() {
        return Err(format!("non-ASCII hex color: {trimmed}"));
    }
    let parse_byte = |slice: &str| -> Result<u8, String> {
        u8::from_str_radix(slice, 16)
            .map_err(|_| format!("invalid hex byte '{slice}' in '{trimmed}'"))
    };
    match hex.len() {
        6 => Ok([
            parse_byte(&hex[0..2])?,
            parse_byte(&hex[2..4])?,
            parse_byte(&hex[4..6])?,
            255,
        ]),
        8 => Ok([
            parse_byte(&hex[0..2])?,
            parse_byte(&hex[2..4])?,
            parse_byte(&hex[4..6])?,
            parse_byte(&hex[6..8])?,
        ]),
        _ => Err(format!("expected #RRGGBB or #RRGGBBAA: {trimmed}")),
    }
}

/// 跨宿主与控制中心共享的完整皮肤 Token 快照。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skin {
    pub schema: u32,
    pub id: String,
    pub name_key: String,
    pub name_zh: String,
    pub is_dark: bool,
    pub high_contrast: bool,
    pub step_dip: u16,
    pub colors: ColorTokens,
    pub surface_card: SurfaceMaterial,
    pub surface_taskbar: SurfaceMaterial,
    pub bloom: BloomTokens,
    pub radius: RadiusTokens,
    pub spacing: SpacingTokens,
    pub typography: TypographyTokens,
    #[serde(default = "builtins::default_controls")]
    pub controls: ControlTokens,
    #[serde(default)]
    pub icon_pack: IconPackId,
}

/// 语义调色板（直通 sRGB RGBA8）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColorTokens {
    pub background: Rgba8,
    pub foreground: Rgba8,
    pub surface: Rgba8,
    pub card: Rgba8,
    pub card_gradient: [Rgba8; 3],
    pub card_gradient_middle: f32,
    pub popover: Rgba8,
    pub popover_foreground: Rgba8,
    pub muted: Rgba8,
    pub muted_foreground: Rgba8,
    pub primary: Rgba8,
    pub primary_foreground: Rgba8,
    pub secondary: Rgba8,
    pub secondary_foreground: Rgba8,
    pub accent: Rgba8,
    pub accent_foreground: Rgba8,
    pub border: Rgba8,
    pub border_focused: Rgba8,
    pub input: Rgba8,
    pub ring: Rgba8,
    pub selection: Rgba8,
    pub progress_track: Rgba8,
    pub success: Rgba8,
    pub warning: Rgba8,
    pub danger: Rgba8,
    pub info: Rgba8,
}

/// 音频响应背景着色器种类。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioShaderKind {
    Spectrum,
    Ferrofluid,
}

/// Windows 11 DWM 原生背景材质类型。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeBackdropKind {
    /// 亚克力：实时模糊下层壁纸或窗口。
    #[default]
    Acrylic,
    /// 云母：柔和采样桌面壁纸主色。
    Mica,
    /// 深层云母（Tabbed）：比 Mica 更浓郁的壁纸采样底板。
    MicaAlt,
}

/// 可插拔表面背景材质槽位（模糊半径单位：DIP）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SurfaceMaterial {
    NativeGlass {
        #[serde(default)]
        backdrop: NativeBackdropKind,
        blur_dip: f32,
        tint: Rgba8,
    },
    Solid {
        color: Rgba8,
    },
    ImageBackdrop {
        asset_id: String,
        opacity: f32,
        blur_dip: f32,
    },
    AudioShader {
        kind: AudioShaderKind,
        intensity: f32,
    },
}

impl SurfaceMaterial {
    /// 当前表面材质是否为原生磨砂玻璃。
    pub const fn is_glass(&self) -> bool {
        matches!(self, Self::NativeGlass { .. })
    }

    /// 返回原生背景材质种类；非 `NativeGlass` 返回 `None`。
    pub const fn backdrop(&self) -> Option<NativeBackdropKind> {
        match self {
            Self::NativeGlass { backdrop, .. } => Some(*backdrop),
            _ => None,
        }
    }
}

/// 辉光与悬停发光参数（半径单位：DIP）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BloomTokens {
    pub enabled: bool,
    pub radius_dip: f32,
    pub threshold: f32,
    pub intensity: f32,
    pub glow: Rgba8,
    pub hover_glow_alpha: u8,
    pub idle_glow_alpha: u8,
}

/// 圆角与描边线宽层级（单位：DIP）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RadiusTokens {
    pub sm_dip: f32,
    pub md_dip: f32,
    pub lg_dip: f32,
    pub card_dip: f32,
    pub taskbar_dip: f32,
    pub border_width_dip: f32,
    pub focus_border_width_dip: f32,
}

/// 间距层级（单位：DIP）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpacingTokens {
    pub xxs_dip: f32,
    pub xs_dip: f32,
    pub sm_dip: f32,
    pub md_dip: f32,
    pub lg_dip: f32,
    pub xl_dip: f32,
}

/// 语义字重角色，避免业务层硬编码字重数值。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontWeight {
    #[default]
    Regular,
    Medium,
    Semibold,
    Bold,
}

impl FontWeight {
    /// 返回对应的 CSS/OpenType 标准字重数值（`400/500/600/700`）。
    pub const fn as_u16(self) -> u16 {
        match self {
            Self::Regular => 400,
            Self::Medium => 500,
            Self::Semibold => 600,
            Self::Bold => 700,
        }
    }

    /// 按当前皮肤的字重 Token 解析最终字重数值。
    pub const fn resolve(self, skin: &Skin) -> u16 {
        skin.typography.weights.resolve(self)
    }
}

/// 皮肤字重阶梯 Token（值域 `100..=900`）。
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FontWeightTokens {
    pub regular: u16,
    pub medium: u16,
    pub semibold: u16,
    pub bold: u16,
}

impl Default for FontWeightTokens {
    fn default() -> Self {
        Self {
            regular: FontWeight::Regular.as_u16(),
            medium: FontWeight::Medium.as_u16(),
            semibold: FontWeight::Semibold.as_u16(),
            bold: FontWeight::Bold.as_u16(),
        }
    }
}

impl FontWeightTokens {
    pub const fn resolve(&self, weight: FontWeight) -> u16 {
        match weight {
            FontWeight::Regular => self.regular,
            FontWeight::Medium => self.medium,
            FontWeight::Semibold => self.semibold,
            FontWeight::Bold => self.bold,
        }
    }
}

/// 语义字号角色（供声明式 UI 与组件统一引用）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSize {
    TaskbarPrimary,
    TaskbarSecondary,
    CardTitle,
    #[default]
    CardBody,
    Caption,
    ToolbarLabel,
    Tooltip,
    MetricLabel,
    MetricValue,
    PopoverHeading,
    PopoverTitle,
    PopoverBody,
    PopoverCaption,
    LyricDesktop,
}

/// 字体族、字号与字重层级（GPUI 基础字号单位 `_px`，宿主绘制字号单位 `_dip`）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypographyTokens {
    pub sans_family: String,
    pub mono_family: String,
    pub ui_base_px: f32,
    pub mono_px: f32,
    pub taskbar_primary_dip: f32,
    pub taskbar_secondary_dip: f32,
    pub card_title_dip: f32,
    pub card_body_dip: f32,
    pub caption_dip: f32,
    #[serde(default = "builtins::default_toolbar_label_dip")]
    pub toolbar_label_dip: f32,
    #[serde(default = "builtins::default_tooltip_dip")]
    pub tooltip_dip: f32,
    #[serde(default = "builtins::default_metric_label_dip")]
    pub metric_label_dip: f32,
    #[serde(default = "builtins::default_metric_value_dip")]
    pub metric_value_dip: f32,
    #[serde(default = "builtins::default_popover_heading_dip")]
    pub popover_heading_dip: f32,
    #[serde(default = "builtins::default_popover_title_dip")]
    pub popover_title_dip: f32,
    #[serde(default = "builtins::default_popover_body_dip")]
    pub popover_body_dip: f32,
    #[serde(default = "builtins::default_popover_caption_dip")]
    pub popover_caption_dip: f32,
    #[serde(default = "builtins::default_lyric_desktop_dip")]
    pub lyric_desktop_dip: f32,
    #[serde(default)]
    pub weights: FontWeightTokens,
}

impl TypographyTokens {
    /// 桌面歌词默认逻辑字号（DIP）。
    pub const DEFAULT_LYRIC_DESKTOP_DIP: f32 = 18.0;

    /// 按语义字号角色读取当前皮肤字号（DIP）。
    pub const fn size_dip(&self, role: TextSize) -> f32 {
        match role {
            TextSize::TaskbarPrimary => self.taskbar_primary_dip,
            TextSize::TaskbarSecondary => self.taskbar_secondary_dip,
            TextSize::CardTitle => self.card_title_dip,
            TextSize::CardBody => self.card_body_dip,
            TextSize::Caption => self.caption_dip,
            TextSize::ToolbarLabel => self.toolbar_label_dip,
            TextSize::Tooltip => self.tooltip_dip,
            TextSize::MetricLabel => self.metric_label_dip,
            TextSize::MetricValue => self.metric_value_dip,
            TextSize::PopoverHeading => self.popover_heading_dip,
            TextSize::PopoverTitle => self.popover_title_dip,
            TextSize::PopoverBody => self.popover_body_dip,
            TextSize::PopoverCaption => self.popover_caption_dip,
            TextSize::LyricDesktop => self.lyric_desktop_dip,
        }
    }
}

/// 工具条、提示气泡、监控指标与浮层弹窗的语义控件尺寸与内边距 Token（单位：DIP）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControlTokens {
    pub toolbar_button_dip: f32,
    pub toolbar_icon_dip: f32,
    pub toolbar_padding_x_dip: f32,
    pub toolbar_padding_y_dip: f32,
    pub toolbar_gap_dip: f32,
    pub toolbar_divider_dip: f32,
    #[serde(default = "builtins::default_taskbar_button_dip")]
    pub taskbar_button_dip: f32,
    #[serde(default = "builtins::default_taskbar_button_gap_dip")]
    pub taskbar_button_gap_dip: f32,
    pub tooltip_padding_x_dip: f32,
    pub tooltip_padding_y_dip: f32,
    pub tooltip_min_height_dip: f32,
    pub tooltip_max_width_dip: f32,
    pub metric_min_width_dip: f32,
    pub metric_padding_x_dip: f32,
    pub metric_padding_y_dip: f32,
    pub spectrum_width_dip: f32,
    pub spectrum_min_width_dip: f32,
    pub spectrum_bar_min_width_dip: f32,
    pub spectrum_bar_gap_dip: f32,
    #[serde(default = "builtins::default_spectrum_height_dip")]
    pub spectrum_height_dip: f32,
    pub popover_width_dip: f32,
    pub popover_max_height_dip: f32,
    pub popover_padding_dip: f32,
    pub popover_item_height_dip: f32,
    pub popover_row_height_dip: f32,
    pub popover_item_padding_x_dip: f32,
    pub popover_item_padding_y_dip: f32,
    pub popover_icon_dip: f32,
    pub popover_section_gap_dip: f32,
    pub popover_row_gap_dip: f32,
    pub popover_anchor_gap_dip: f32,
    pub popover_screen_margin_dip: f32,
    pub popover_compact_width_dip: f32,
    pub popover_compact_list_max_height_dip: f32,
    pub popover_volume_width_dip: f32,
    pub popover_volume_slider_height_dip: f32,
    pub popover_audio_width_dip: f32,
    pub popover_audio_apps_height_dip: f32,
    pub popover_dropdown_max_height_dip: f32,
    pub popover_dropdown_height_dip: f32,
    pub popover_app_icon_dip: f32,
    pub popover_accent_bar_width_dip: f32,
    pub popover_accent_bar_inset_dip: f32,
    pub popover_button_sm_dip: f32,
    pub slider_track_height_dip: f32,
    pub slider_thumb_dip: f32,
    pub slider_thumb_lg_dip: f32,
    pub slider_thumb_ring_dip: f32,
    pub slider_thumb_dot_dip: f32,
    pub scrollbar_width_dip: f32,
    pub divider_thickness_dip: f32,
}

impl Default for ControlTokens {
    fn default() -> Self {
        builtins::default_controls()
    }
}

impl ControlTokens {
    /// 按钮主图标最小逻辑尺寸（DIP）。
    pub const BUTTON_ICON_MIN_DIP: f32 = 14.0;
    /// 按钮主图标最大逻辑尺寸（DIP）。
    pub const BUTTON_ICON_MAX_DIP: f32 = 26.0;
    /// 按钮主图标默认逻辑尺寸（DIP）。
    pub const BUTTON_ICON_DEFAULT_DIP: f32 = 20.0;
    /// 辅助图标相对主图标的缩放比例。
    pub const SECONDARY_ICON_RATIO: f32 = 0.80;

    /// 返回归一化后的主按钮图标尺寸（DIP），非有限值回退默认值。
    pub fn button_icon_dip(&self) -> f32 {
        if self.toolbar_icon_dip.is_finite() {
            self.toolbar_icon_dip
                .clamp(Self::BUTTON_ICON_MIN_DIP, Self::BUTTON_ICON_MAX_DIP)
        } else {
            Self::BUTTON_ICON_DEFAULT_DIP
        }
    }

    /// 返回辅助图标尺寸（DIP，按主图标 80% 取整并夹取至 `11..=22`）。
    pub fn secondary_icon_dip(&self) -> f32 {
        (self.button_icon_dip() * Self::SECONDARY_ICON_RATIO)
            .round()
            .clamp(11.0, 22.0)
    }

    /// 返回工具按钮最小命中区尺寸（DIP，下限 `28.0`）。
    pub fn tool_button_hit_dip(&self) -> f32 {
        (self.button_icon_dip() + 8.0).max(28.0)
    }
}

/// 统一 6 态语义交互状态（供工具条、任务栏与弹窗控件共享视觉阶梯）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ControlState {
    #[default]
    Rest,
    Hover,
    Pressed,
    Active,
    Disabled,
    Focus,
}

/// 控件在特定交互状态下的语义视觉样式（背景、描边与前景）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlVisualStyle {
    pub fill: Option<Rgba8>,
    pub border: Option<Rgba8>,
    pub border_width_dip: f32,
    pub foreground: Rgba8,
}

/// 操作系统外观环境快照，由宿主采集后传入纯领域解析。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemEnv {
    pub system_light: bool,
    pub transparency_enabled: bool,
    /// 系统高对比度启用时的 `(foreground, background)`。
    pub system_high_contrast: Option<(Rgba8, Rgba8)>,
    /// Windows DWM 系统强调色（直通 sRGB RGBA8）。
    pub system_accent: Option<Rgba8>,
}

impl Default for SystemEnv {
    fn default() -> Self {
        Self {
            system_light: false,
            transparency_enabled: true,
            system_high_contrast: None,
            system_accent: None,
        }
    }
}

/// 结合用户配置与系统环境解析后的有效皮肤。
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedSkin {
    pub skin: Skin,
    pub fallback_used: bool,
}

impl Skin {
    /// 获取指定内置皮肤。
    pub fn builtin(id: BuiltinSkinId) -> Self {
        builtins::builtin(id)
    }

    /// 返回全部 3 套内置皮肤。
    pub fn builtins() -> [Self; 3] {
        BuiltinSkinId::ALL.map(Self::builtin)
    }

    /// 由种子颜色与深浅模式动态生成满足 WCAG `>= 4.5:1` 对比度的完整皮肤。
    pub fn from_seed(seed: Rgba8, is_dark: bool) -> Self {
        hct::skin_from_seed(seed, is_dark)
    }

    /// 基于 HCT 将种子色精准注入强调色相关 Token（保持 WCAG >= 4.5:1 对比度兜底），
    /// 完整保留中性底色、材质槽位、圆角、间距与排版；高对比度皮肤下跳过注入。
    pub fn apply_accent_seed(&mut self, seed: Rgba8) {
        self.apply_accent_seed_with_bg_luminance(seed, None);
    }

    /// 同 `apply_accent_seed`，并可选传入半透任务栏真实采样背景相对亮度（`0.0..=1.0`，严禁传入独立玻璃表面）
    /// 连续校准强调色与前景色 `Tone` 至 WCAG `>= 4.5:1`。
    pub fn apply_accent_seed_with_bg_luminance(
        &mut self,
        seed: Rgba8,
        sampled_bg_luminance: Option<f64>,
    ) {
        hct::apply_accent_seed_with_bg_luminance(self, seed, sampled_bg_luminance);
    }

    /// 统一应用主按钮图标尺寸（DIP），同步派生辅助图标、工具条按钮与任务栏按钮尺寸。
    pub fn apply_button_icon_size_dip(&mut self, dip: f32) {
        let base = if dip.is_finite() {
            dip.clamp(
                ControlTokens::BUTTON_ICON_MIN_DIP,
                ControlTokens::BUTTON_ICON_MAX_DIP,
            )
            .round()
        } else {
            ControlTokens::BUTTON_ICON_DEFAULT_DIP
        };
        self.controls.toolbar_icon_dip = base;
        self.controls.popover_icon_dip = self.controls.secondary_icon_dip();
        self.controls.toolbar_button_dip = (base + 16.0).max(32.0);
        self.controls.taskbar_button_dip = (base + 8.0).clamp(28.0, 36.0);
    }

    /// 按当前皮肤解析统一 6 态控件的语义背景、描边与前景样式。
    pub fn control_state_style(&self, state: ControlState) -> ControlVisualStyle {
        let hc_fill = if self.colors.progress_track != self.colors.foreground {
            self.colors.progress_track
        } else {
            self.colors.muted
        };

        match state {
            ControlState::Rest => ControlVisualStyle {
                fill: None,
                border: None,
                border_width_dip: 0.0,
                foreground: self.colors.foreground,
            },
            ControlState::Hover => {
                if self.high_contrast {
                    ControlVisualStyle {
                        fill: Some(hc_fill),
                        border: Some(self.colors.border_focused),
                        border_width_dip: self.radius.focus_border_width_dip,
                        foreground: self.colors.foreground,
                    }
                } else {
                    ControlVisualStyle {
                        fill: Some(with_alpha(
                            self.colors.foreground,
                            if self.is_dark { 24 } else { 20 },
                        )),
                        border: Some(with_alpha(
                            self.colors.border,
                            self.colors.border[3].max(32),
                        )),
                        border_width_dip: self.radius.border_width_dip,
                        foreground: self.colors.foreground,
                    }
                }
            }
            ControlState::Pressed => {
                if self.high_contrast {
                    ControlVisualStyle {
                        fill: Some(hc_fill),
                        border: Some(self.colors.border_focused),
                        border_width_dip: self.radius.focus_border_width_dip,
                        foreground: self.colors.foreground,
                    }
                } else {
                    ControlVisualStyle {
                        fill: Some(with_alpha(
                            self.colors.foreground,
                            if self.is_dark { 40 } else { 34 },
                        )),
                        border: Some(with_alpha(
                            self.colors.border,
                            self.colors.border[3].max(48),
                        )),
                        border_width_dip: self.radius.border_width_dip,
                        foreground: self.colors.foreground,
                    }
                }
            }
            ControlState::Active => {
                if self.high_contrast {
                    ControlVisualStyle {
                        fill: Some(hc_fill),
                        border: Some(self.colors.border_focused),
                        border_width_dip: self.radius.focus_border_width_dip,
                        foreground: self.colors.accent,
                    }
                } else {
                    ControlVisualStyle {
                        fill: Some(with_alpha(
                            self.colors.accent,
                            if self.is_dark { 38 } else { 30 },
                        )),
                        border: Some(with_alpha(self.colors.accent, 68)),
                        border_width_dip: self.radius.border_width_dip,
                        foreground: self.colors.accent,
                    }
                }
            }
            ControlState::Disabled => ControlVisualStyle {
                fill: None,
                border: None,
                border_width_dip: 0.0,
                foreground: if self.high_contrast {
                    self.colors.muted_foreground
                } else {
                    with_alpha(self.colors.muted_foreground, 110)
                },
            },
            ControlState::Focus => ControlVisualStyle {
                fill: None,
                border: Some(self.colors.border_focused),
                border_width_dip: self.radius.focus_border_width_dip,
                foreground: self.colors.foreground,
            },
        }
    }

    /// 校验版本、步长、字符串与非负有限浮点，并将材质与辉光参数夹取到安全区间。
    pub fn validate_and_normalize(&mut self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!("unsupported skin schema: {}", self.schema));
        }
        if self.step_dip != STEP_DIP {
            return Err(format!("unsupported step_dip: {}", self.step_dip));
        }

        check_text("id", &mut self.id)?;
        check_text("name_key", &mut self.name_key)?;
        check_text("name_zh", &mut self.name_zh)?;
        check_text("sans_family", &mut self.typography.sans_family)?;
        check_text("mono_family", &mut self.typography.mono_family)?;

        clamp_finite(
            "gradient_middle",
            &mut self.colors.card_gradient_middle,
            0.05,
            0.95,
        )?;
        validate_surface_material("surface_card", &mut self.surface_card)?;
        validate_surface_material("surface_taskbar", &mut self.surface_taskbar)?;
        let b = &mut self.bloom;
        clamp_finite("bloom_radius_dip", &mut b.radius_dip, 0.0, 96.0)?;
        clamp_finite("bloom_threshold", &mut b.threshold, 0.0, 1.0)?;
        clamp_finite("bloom_intensity", &mut b.intensity, 0.0, 8.0)?;

        let r = &self.radius;
        check_non_neg("sm_dip", r.sm_dip)?;
        check_non_neg("md_dip", r.md_dip)?;
        check_non_neg("lg_dip", r.lg_dip)?;
        check_non_neg("card_dip", r.card_dip)?;
        check_non_neg("taskbar_dip", r.taskbar_dip)?;
        check_non_neg("border_width_dip", r.border_width_dip)?;
        check_non_neg("focus_border_width_dip", r.focus_border_width_dip)?;

        let s = &self.spacing;
        check_non_neg("xxs_dip", s.xxs_dip)?;
        check_non_neg("xs_dip", s.xs_dip)?;
        check_non_neg("sm_dip", s.sm_dip)?;
        check_non_neg("md_dip", s.md_dip)?;
        check_non_neg("lg_dip", s.lg_dip)?;
        check_non_neg("xl_dip", s.xl_dip)?;

        let check_pos = |field: &str, v: f32| -> Result<(), String> {
            if !v.is_finite() || v <= 0.0 {
                Err(format!("{field} must be finite and > 0.0, got {v}"))
            } else {
                Ok(())
            }
        };
        let t = &self.typography;
        check_pos("ui_base_px", t.ui_base_px)?;
        check_pos("mono_px", t.mono_px)?;
        check_pos("taskbar_primary_dip", t.taskbar_primary_dip)?;
        check_pos("taskbar_secondary_dip", t.taskbar_secondary_dip)?;
        check_pos("card_title_dip", t.card_title_dip)?;
        check_pos("card_body_dip", t.card_body_dip)?;
        check_pos("caption_dip", t.caption_dip)?;
        check_pos("toolbar_label_dip", t.toolbar_label_dip)?;
        check_pos("tooltip_dip", t.tooltip_dip)?;
        check_pos("metric_label_dip", t.metric_label_dip)?;
        check_pos("metric_value_dip", t.metric_value_dip)?;
        check_pos("popover_heading_dip", t.popover_heading_dip)?;
        check_pos("popover_title_dip", t.popover_title_dip)?;
        check_pos("popover_body_dip", t.popover_body_dip)?;
        check_pos("popover_caption_dip", t.popover_caption_dip)?;
        check_pos("lyric_desktop_dip", t.lyric_desktop_dip)?;

        let check_weight = |field: &str, w: u16| -> Result<(), String> {
            if !(100..=900).contains(&w) {
                Err(format!("{field} must be in 100..=900, got {w}"))
            } else {
                Ok(())
            }
        };
        check_weight("weights.regular", t.weights.regular)?;
        check_weight("weights.medium", t.weights.medium)?;
        check_weight("weights.semibold", t.weights.semibold)?;
        check_weight("weights.bold", t.weights.bold)?;

        let ctrl = &self.controls;
        check_pos("controls.toolbar_button_dip", ctrl.toolbar_button_dip)?;
        check_pos("controls.toolbar_icon_dip", ctrl.toolbar_icon_dip)?;
        check_non_neg("controls.toolbar_padding_x_dip", ctrl.toolbar_padding_x_dip)?;
        check_non_neg("controls.toolbar_padding_y_dip", ctrl.toolbar_padding_y_dip)?;
        check_non_neg("controls.toolbar_gap_dip", ctrl.toolbar_gap_dip)?;
        check_pos("controls.toolbar_divider_dip", ctrl.toolbar_divider_dip)?;
        check_pos("controls.taskbar_button_dip", ctrl.taskbar_button_dip)?;
        check_non_neg(
            "controls.taskbar_button_gap_dip",
            ctrl.taskbar_button_gap_dip,
        )?;
        check_non_neg("controls.tooltip_padding_x_dip", ctrl.tooltip_padding_x_dip)?;
        check_non_neg("controls.tooltip_padding_y_dip", ctrl.tooltip_padding_y_dip)?;
        check_pos(
            "controls.tooltip_min_height_dip",
            ctrl.tooltip_min_height_dip,
        )?;
        check_pos("controls.tooltip_max_width_dip", ctrl.tooltip_max_width_dip)?;
        check_pos("controls.metric_min_width_dip", ctrl.metric_min_width_dip)?;
        check_non_neg("controls.metric_padding_x_dip", ctrl.metric_padding_x_dip)?;
        check_non_neg("controls.metric_padding_y_dip", ctrl.metric_padding_y_dip)?;
        check_pos("controls.spectrum_width_dip", ctrl.spectrum_width_dip)?;
        check_pos(
            "controls.spectrum_min_width_dip",
            ctrl.spectrum_min_width_dip,
        )?;
        check_pos(
            "controls.spectrum_bar_min_width_dip",
            ctrl.spectrum_bar_min_width_dip,
        )?;
        check_non_neg("controls.spectrum_bar_gap_dip", ctrl.spectrum_bar_gap_dip)?;
        check_pos("controls.spectrum_height_dip", ctrl.spectrum_height_dip)?;
        check_pos("controls.popover_width_dip", ctrl.popover_width_dip)?;
        check_pos(
            "controls.popover_max_height_dip",
            ctrl.popover_max_height_dip,
        )?;
        check_non_neg("controls.popover_padding_dip", ctrl.popover_padding_dip)?;
        check_pos(
            "controls.popover_item_height_dip",
            ctrl.popover_item_height_dip,
        )?;
        check_pos(
            "controls.popover_row_height_dip",
            ctrl.popover_row_height_dip,
        )?;
        check_non_neg(
            "controls.popover_item_padding_x_dip",
            ctrl.popover_item_padding_x_dip,
        )?;
        check_non_neg(
            "controls.popover_item_padding_y_dip",
            ctrl.popover_item_padding_y_dip,
        )?;
        check_pos("controls.popover_icon_dip", ctrl.popover_icon_dip)?;
        check_non_neg(
            "controls.popover_section_gap_dip",
            ctrl.popover_section_gap_dip,
        )?;
        check_non_neg("controls.popover_row_gap_dip", ctrl.popover_row_gap_dip)?;
        check_non_neg(
            "controls.popover_anchor_gap_dip",
            ctrl.popover_anchor_gap_dip,
        )?;
        check_non_neg(
            "controls.popover_screen_margin_dip",
            ctrl.popover_screen_margin_dip,
        )?;
        check_pos(
            "controls.popover_compact_width_dip",
            ctrl.popover_compact_width_dip,
        )?;
        check_pos(
            "controls.popover_compact_list_max_height_dip",
            ctrl.popover_compact_list_max_height_dip,
        )?;
        check_pos(
            "controls.popover_volume_width_dip",
            ctrl.popover_volume_width_dip,
        )?;
        check_pos(
            "controls.popover_volume_slider_height_dip",
            ctrl.popover_volume_slider_height_dip,
        )?;
        check_pos(
            "controls.popover_audio_width_dip",
            ctrl.popover_audio_width_dip,
        )?;
        check_pos(
            "controls.popover_audio_apps_height_dip",
            ctrl.popover_audio_apps_height_dip,
        )?;
        check_pos(
            "controls.popover_dropdown_max_height_dip",
            ctrl.popover_dropdown_max_height_dip,
        )?;
        check_pos(
            "controls.popover_dropdown_height_dip",
            ctrl.popover_dropdown_height_dip,
        )?;
        check_pos("controls.popover_app_icon_dip", ctrl.popover_app_icon_dip)?;
        check_pos(
            "controls.popover_accent_bar_width_dip",
            ctrl.popover_accent_bar_width_dip,
        )?;
        check_non_neg(
            "controls.popover_accent_bar_inset_dip",
            ctrl.popover_accent_bar_inset_dip,
        )?;
        check_pos("controls.popover_button_sm_dip", ctrl.popover_button_sm_dip)?;
        check_pos(
            "controls.slider_track_height_dip",
            ctrl.slider_track_height_dip,
        )?;
        check_pos("controls.slider_thumb_dip", ctrl.slider_thumb_dip)?;
        check_pos("controls.slider_thumb_lg_dip", ctrl.slider_thumb_lg_dip)?;
        check_pos("controls.slider_thumb_ring_dip", ctrl.slider_thumb_ring_dip)?;
        check_pos("controls.slider_thumb_dot_dip", ctrl.slider_thumb_dot_dip)?;
        check_pos("controls.scrollbar_width_dip", ctrl.scrollbar_width_dip)?;
        check_pos("controls.divider_thickness_dip", ctrl.divider_thickness_dip)?;

        if self.high_contrast {
            self.degrade_surfaces_to_solid();
            self.bloom.enabled = false;
        }
        Ok(())
    }

    /// 从 JSON 字符串反序列化外部皮肤并执行归一化校验。
    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        let mut skin: Self = serde_json::from_str(raw).map_err(|err| err.to_string())?;
        skin.validate_and_normalize()?;
        Ok(skin)
    }
}

/// 工具条胶囊按钮与主操作按钮的语义配色三元组（统一由 `Skin` 派生，保证深浅色与高对比清晰度）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ToolbarButtonColors {
    pub bg: Rgba8,
    pub fg: Rgba8,
    pub border: Rgba8,
}

/// 工具条/表单滑块的语义配色四元组（轨道、已填轨、圆滑块填充与描边）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ToolbarSliderColors {
    pub track: Rgba8,
    pub fill: Rgba8,
    pub thumb_bg: Rgba8,
    pub thumb_border: Rgba8,
}

/// 预设自定义强调色色板（供内联编辑条与控制中心共享）。
pub const ACCENT_SWATCH_HEXES: [&str; 8] = [
    "#0067C0", "#2563EB", "#7C3AED", "#DB2777", "#E11D48", "#EA580C", "#059669", "#0891B2",
];

/// 预设歌词高亮色色板（供内联编辑条与控制中心共享）。
pub const LYRIC_HIGHLIGHT_SWATCH_HEXES: [&str; 7] = [
    "#7CC0FF", "#38BDF8", "#A78BFA", "#F472B6", "#FB7185", "#FBBF24", "#34D399",
];

impl Skin {
    /// 浮层内嵌卡片次级填充色（深/浅/高对比统一派生）。
    pub const fn card_surface_fill(&self) -> Rgba8 {
        if self.high_contrast {
            self.colors.surface
        } else {
            with_alpha(self.colors.muted, if self.is_dark { 48 } else { 28 })
        }
    }

    /// 列表/选项选中行填充色。
    pub const fn selected_row_fill(&self, hovered: bool) -> Rgba8 {
        if self.high_contrast {
            if hovered {
                self.colors.selection
            } else {
                self.colors.primary
            }
        } else {
            with_alpha(
                self.colors.primary,
                match (self.is_dark, hovered) {
                    (true, true) => 62,
                    (true, false) => 46,
                    (false, true) => 42,
                    (false, false) => 30,
                },
            )
        }
    }

    /// 列表/按钮轻悬停行填充色。
    pub const fn hover_row_fill(&self) -> Rgba8 {
        if self.high_contrast {
            self.colors.selection
        } else {
            with_alpha(self.colors.accent, if self.is_dark { 40 } else { 24 })
        }
    }

    /// 下拉触发器填充色。
    pub const fn dropdown_fill(&self, hovered: bool, open: bool) -> Rgba8 {
        if self.high_contrast {
            if open || hovered {
                self.colors.selection
            } else {
                self.colors.surface
            }
        } else if open {
            with_alpha(self.colors.primary, if self.is_dark { 52 } else { 34 })
        } else if hovered {
            with_alpha(self.colors.accent, if self.is_dark { 40 } else { 24 })
        } else {
            with_alpha(self.colors.muted, if self.is_dark { 48 } else { 28 })
        }
    }

    /// 浮层内嵌卡片与控件柔和描边色。
    pub const fn subtle_border(&self) -> Rgba8 {
        if self.high_contrast {
            self.colors.border
        } else {
            with_alpha(self.colors.border, if self.is_dark { 36 } else { 28 })
        }
    }

    /// 浮层内部分隔线柔和颜色。
    pub const fn divider_color(&self) -> Rgba8 {
        if self.high_contrast {
            self.colors.border
        } else {
            with_alpha(self.colors.border, if self.is_dark { 44 } else { 32 })
        }
    }

    /// 返回当前皮肤默认背景的 WCAG 相对亮度（`0.0..=1.0`）。
    pub fn effective_bg_luminance(&self) -> f64 {
        relative_luminance(self.colors.background)
    }

    /// 浮卡表单标签、未选中分段/芯片与幽灵按钮的高可读次级文字色。
    pub fn toolbar_label_foreground(&self) -> Rgba8 {
        adaptive::toolbar_label_foreground(self)
    }

    /// 为中性凹槽容器（标签栏底槽、分段单选底槽、循环选择器底槽、未选中芯片）派生融入毛玻璃的极淡半透明色阶。
    pub fn toolbar_well_colors(&self, hovered: bool, pressed: bool) -> ToolbarButtonColors {
        if self.high_contrast {
            return ToolbarButtonColors {
                bg: if hovered || pressed {
                    self.colors.selection
                } else {
                    self.colors.surface
                },
                fg: if hovered || pressed {
                    self.colors.accent_foreground
                } else {
                    self.colors.foreground
                },
                border: if hovered || pressed {
                    self.colors.border_focused
                } else {
                    self.colors.border
                },
            };
        }
        let bg = if pressed {
            with_alpha(self.colors.foreground, if self.is_dark { 38 } else { 36 })
        } else if hovered {
            with_alpha(self.colors.foreground, if self.is_dark { 30 } else { 26 })
        } else {
            with_alpha(self.colors.foreground, if self.is_dark { 17 } else { 18 })
        };
        let border = if hovered || pressed {
            with_alpha(self.colors.foreground, 34)
        } else {
            with_alpha(self.colors.foreground, if self.is_dark { 21 } else { 24 })
        };
        let fg = if hovered || pressed {
            self.colors.foreground
        } else {
            self.toolbar_label_foreground()
        };
        ToolbarButtonColors { bg, fg, border }
    }

    /// Win11 柔光高光胶囊色阶（专用于标签栏与分段单选组选中态：浅色清透白配深字，深色柔亮透配白字）。
    pub fn toolbar_fluent_active_colors(
        &self,
        hovered: bool,
        pressed: bool,
    ) -> ToolbarButtonColors {
        if self.high_contrast {
            return ToolbarButtonColors {
                bg: self.colors.selection,
                fg: self.colors.accent_foreground,
                border: self.colors.border_focused,
            };
        }
        let bg = if self.is_dark {
            let alpha = if pressed {
                56
            } else if hovered {
                52
            } else {
                46
            };
            with_alpha(self.colors.foreground, alpha)
        } else {
            let alpha = if pressed {
                220
            } else if hovered {
                242
            } else {
                235
            };
            with_alpha(self.colors.card, alpha)
        };
        let border = if self.is_dark {
            with_alpha(self.colors.foreground, 46)
        } else {
            with_alpha(self.colors.foreground, 26)
        };
        ToolbarButtonColors {
            bg,
            fg: self.colors.foreground,
            border,
        }
    }

    /// 浮卡幽灵动作按钮色阶（如「更多…」「恢复默认」：常态透明，悬停现轻柔中性槽）。
    pub fn toolbar_ghost_button_colors(&self, hovered: bool, pressed: bool) -> ToolbarButtonColors {
        if self.high_contrast {
            return self.toolbar_well_colors(hovered, pressed);
        }
        if hovered || pressed {
            let well = self.toolbar_well_colors(hovered, pressed);
            ToolbarButtonColors {
                bg: well.bg,
                fg: self.colors.foreground,
                border: with_alpha(self.colors.foreground, 0),
            }
        } else {
            ToolbarButtonColors {
                bg: with_alpha(self.colors.foreground, 0),
                fg: self.toolbar_label_foreground(),
                border: with_alpha(self.colors.foreground, 0),
            }
        }
    }

    /// 浮卡条件子面板（缩进柔和底板与极淡描边）。
    pub fn toolbar_sub_panel_colors(&self) -> (Rgba8, Rgba8) {
        let well = self.toolbar_well_colors(false, false);
        (well.bg, well.border)
    }

    /// 浮卡舒展横轨滑块语义色阶（轨道、强调色已填轨、纯白高光圆滑块与强调色描边）。
    pub fn toolbar_slider_colors(
        &self,
        disabled: bool,
        hovered: bool,
        dragging: bool,
    ) -> ToolbarSliderColors {
        if self.high_contrast {
            return ToolbarSliderColors {
                track: self.colors.progress_track,
                fill: if disabled {
                    self.colors.muted_foreground
                } else {
                    self.colors.primary
                },
                thumb_bg: self.colors.foreground,
                thumb_border: self.colors.primary,
            };
        }
        let track = with_alpha(self.colors.foreground, if self.is_dark { 51 } else { 38 });
        let fill = if disabled {
            with_alpha(self.colors.muted_foreground, 140)
        } else {
            self.colors.primary
        };
        let thumb_bg = if self.is_dark {
            self.colors.foreground
        } else {
            with_opaque_alpha(self.colors.card)
        };
        let thumb_border = if disabled {
            self.colors.muted_foreground
        } else if hovered || dragging {
            self.colors.ring
        } else {
            self.colors.primary
        };
        ToolbarSliderColors {
            track,
            fill,
            thumb_bg,
            thumb_border,
        }
    }

    /// 为编辑微工具条等浮层功能开关芯片（`ToggleChip`）派生 Win11 混合层级色阶：
    /// 激活态走强调色实底 + 自动对比度前景；未激活态走极淡半透中性槽融进毛玻璃。
    pub fn toolbar_chip_colors(
        &self,
        active: bool,
        disabled: bool,
        hovered: bool,
        pressed: bool,
    ) -> ToolbarButtonColors {
        if self.high_contrast {
            let bg = if disabled {
                self.colors.background
            } else if active || hovered {
                self.colors.selection
            } else {
                self.colors.secondary
            };
            let fg = if disabled {
                with_alpha(self.colors.muted_foreground, 140)
            } else if (active || hovered) && !pressed {
                self.colors.accent_foreground
            } else {
                self.colors.foreground
            };
            let border = if active || hovered {
                self.colors.border_focused
            } else {
                self.colors.border
            };
            return ToolbarButtonColors { bg, fg, border };
        }

        if disabled {
            return ToolbarButtonColors {
                bg: with_alpha(self.colors.foreground, if self.is_dark { 10 } else { 9 }),
                fg: with_alpha(self.colors.muted_foreground, 128),
                border: with_alpha(self.colors.foreground, if self.is_dark { 14 } else { 12 }),
            };
        }

        if active {
            let primary = self.toolbar_primary_action_colors(hovered, pressed);
            return ToolbarButtonColors {
                bg: primary.bg,
                fg: primary.fg,
                border: with_alpha(primary.bg, 0),
            };
        }

        self.toolbar_well_colors(hovered, pressed)
    }

    /// 为微工具条「完成编辑」等主确认按钮派生高辨识度主题强调色实底与高对比反色字。
    pub fn toolbar_primary_action_colors(
        &self,
        hovered: bool,
        pressed: bool,
    ) -> ToolbarButtonColors {
        let base = self.colors.primary;
        let shift = |c: u8, delta: i16| -> u8 { (i16::from(c) + delta).clamp(0, 255) as u8 };
        let delta: i16 = if self.high_contrast {
            0
        } else if pressed {
            if self.is_dark { -24 } else { -22 }
        } else if hovered {
            if self.is_dark { 18 } else { 14 }
        } else {
            0
        };
        let bg = [
            shift(base[0], delta),
            shift(base[1], delta),
            shift(base[2], delta),
            255,
        ];
        // 优先使用高对比反白字；若当前主题主色偏亮（如深色模式浅青强调色），自动校验对比度并选出更高对比度的前景色。
        let white = [255, 255, 255, 255];
        let fg = if self.high_contrast {
            self.colors.primary_foreground
        } else if contrast_ratio(white, bg) >= 4.5 {
            white
        } else if contrast_ratio(self.colors.primary_foreground, bg) >= contrast_ratio(white, bg) {
            self.colors.primary_foreground
        } else {
            white
        };
        let border = if self.high_contrast {
            self.colors.border_focused
        } else {
            [
                shift(base[0], if self.is_dark { 28 } else { -24 }),
                shift(base[1], if self.is_dark { 28 } else { -24 }),
                shift(base[2], if self.is_dark { 28 } else { -24 }),
                255,
            ]
        };
        ToolbarButtonColors { bg, fg, border }
    }

    /// 仅在内置皮肤集合中解析当前有效皮肤。
    pub fn resolve(theme_id: &str, env: SystemEnv) -> ResolvedSkin {
        Self::resolve_with_custom(theme_id, &[], env)
    }

    /// 结合自定义皮肤列表与系统环境解析有效皮肤。
    pub fn resolve_with_custom(theme_id: &str, custom: &[Skin], env: SystemEnv) -> ResolvedSkin {
        if let Some((fg, bg)) = env.system_high_contrast {
            let opaque_fg = with_opaque_alpha(fg);
            let opaque_bg = with_opaque_alpha(bg);
            let luma = 0.2126 * f32::from(opaque_bg[0])
                + 0.7152 * f32::from(opaque_bg[1])
                + 0.0722 * f32::from(opaque_bg[2]);
            let mut skin = Self::builtin(BuiltinSkinId::HighContrast);
            skin.is_dark = luma < 128.0;
            skin.colors.background = opaque_bg;
            skin.colors.surface = opaque_bg;
            skin.colors.card = opaque_bg;
            skin.colors.card_gradient = [opaque_bg; 3];
            skin.colors.popover = opaque_bg;
            skin.colors.secondary = opaque_bg;
            skin.colors.muted = opaque_bg;
            skin.colors.input = opaque_fg;
            skin.colors.foreground = opaque_fg;
            skin.colors.popover_foreground = opaque_fg;
            skin.colors.secondary_foreground = opaque_fg;
            skin.colors.muted_foreground = opaque_fg;
            skin.colors.primary = opaque_fg;
            skin.colors.primary_foreground = opaque_bg;
            skin.colors.accent = opaque_fg;
            skin.colors.accent_foreground = opaque_bg;
            skin.colors.ring = opaque_fg;
            skin.colors.border = opaque_fg;
            skin.colors.border_focused = opaque_fg;
            skin.degrade_surfaces_to_solid();
            skin.bloom.enabled = false;
            return ResolvedSkin {
                skin,
                fallback_used: false,
            };
        }

        let trimmed = theme_id.trim();
        let system_builtin = if env.system_light {
            BuiltinSkinId::LightMinimal
        } else {
            BuiltinSkinId::DarkFrosted
        };

        let (mut skin, fallback_used) = if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case(FOLLOW_SYSTEM_ID)
            || trimmed.eq_ignore_ascii_case("system")
        {
            (Self::builtin(system_builtin), false)
        } else if let Some(builtin_id) = BuiltinSkinId::from_id_or_alias(trimmed) {
            (Self::builtin(builtin_id), false)
        } else if let Some(found) = custom
            .iter()
            .find(|item| item.id.trim().eq_ignore_ascii_case(trimmed))
        {
            (found.clone(), false)
        } else {
            (Self::builtin(system_builtin), true)
        };

        if skin.high_contrast {
            skin.degrade_surfaces_to_solid();
            skin.bloom.enabled = false;
        }

        if !env.transparency_enabled {
            skin.bloom.enabled = false;
            skin.colors.surface[3] = 255;
            skin.colors.card[3] = 255;
            skin.colors.popover[3] = 255;
            for stop in &mut skin.colors.card_gradient {
                stop[3] = 255;
            }
            skin.degrade_surfaces_to_solid();
        }

        ResolvedSkin {
            skin,
            fallback_used,
        }
    }

    fn degrade_surfaces_to_solid(&mut self) {
        let solid = SurfaceMaterial::Solid {
            color: with_opaque_alpha(self.colors.card),
        };
        self.surface_card = solid.clone();
        self.surface_taskbar = solid;
    }
}

const fn with_alpha(c: Rgba8, a: u8) -> Rgba8 {
    [c[0], c[1], c[2], a]
}

const fn with_opaque_alpha(color: Rgba8) -> Rgba8 {
    [color[0], color[1], color[2], 255]
}

fn validate_surface_material(slot: &str, material: &mut SurfaceMaterial) -> Result<(), String> {
    match material {
        SurfaceMaterial::NativeGlass { blur_dip, .. } => {
            clamp_finite(&format!("{slot}.blur_dip"), blur_dip, 0.0, 96.0)
        }
        SurfaceMaterial::Solid { .. } => Ok(()),
        SurfaceMaterial::ImageBackdrop {
            asset_id,
            opacity,
            blur_dip,
        } => {
            check_text(&format!("{slot}.asset_id"), asset_id)?;
            clamp_finite(&format!("{slot}.opacity"), opacity, 0.0, 1.0)?;
            clamp_finite(&format!("{slot}.blur_dip"), blur_dip, 0.0, 96.0)
        }
        SurfaceMaterial::AudioShader { intensity, .. } => {
            clamp_finite(&format!("{slot}.intensity"), intensity, 0.0, 1.0)
        }
    }
}

fn check_text(field: &str, value: &mut String) -> Result<(), String> {
    if value.chars().any(char::is_control) {
        return Err(format!("'{field}' contains control characters"));
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("'{field}' must not be empty"));
    }
    if trimmed.len() != value.len() {
        *value = trimmed.to_owned();
    }
    Ok(())
}

fn check_non_neg(field: &str, value: f32) -> Result<(), String> {
    if !value.is_finite() || value < 0.0 {
        return Err(format!("'{field}' must be finite and >= 0"));
    }
    Ok(())
}

fn clamp_finite(field: &str, value: &mut f32, min: f32, max: f32) -> Result<(), String> {
    if !value.is_finite() {
        return Err(format!("'{field}' must be finite"));
    }
    *value = value.clamp(min, max);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_skin_wcag_contrast(skin: &Skin, label: &str) {
        let c = &skin.colors;
        type Named = (&'static str, Rgba8);
        type Pair<'a> = (&'static str, Rgba8, &'a [Named]);
        let check_pairs: &[Pair<'_>] = &[
            (
                "foreground",
                c.foreground,
                &[
                    ("background", c.background),
                    ("surface", c.surface),
                    ("card", c.card),
                    ("card_gradient[0]", c.card_gradient[0]),
                    ("card_gradient[1]", c.card_gradient[1]),
                    ("card_gradient[2]", c.card_gradient[2]),
                    ("input", c.input),
                ],
            ),
            (
                "popover_foreground",
                c.popover_foreground,
                &[("popover", c.popover)],
            ),
            (
                "muted_foreground",
                c.muted_foreground,
                &[
                    ("muted", c.muted),
                    ("background", c.background),
                    ("surface", c.surface),
                    ("card", c.card),
                    ("card_gradient[0]", c.card_gradient[0]),
                    ("card_gradient[1]", c.card_gradient[1]),
                    ("card_gradient[2]", c.card_gradient[2]),
                ],
            ),
            (
                "primary_foreground",
                c.primary_foreground,
                &[("primary", c.primary)],
            ),
            (
                "secondary_foreground",
                c.secondary_foreground,
                &[("secondary", c.secondary)],
            ),
            (
                "accent_foreground",
                c.accent_foreground,
                &[("accent", c.accent)],
            ),
            (
                "primary",
                c.primary,
                &[("background", c.background), ("card", c.card)],
            ),
            (
                "accent",
                c.accent,
                &[("background", c.background), ("card", c.card)],
            ),
            (
                "success",
                c.success,
                &[("background", c.background), ("card", c.card)],
            ),
            (
                "warning",
                c.warning,
                &[("background", c.background), ("card", c.card)],
            ),
            (
                "danger",
                c.danger,
                &[("background", c.background), ("card", c.card)],
            ),
            (
                "info",
                c.info,
                &[("background", c.background), ("card", c.card)],
            ),
        ];

        for &(fg_name, fg, bgs) in check_pairs {
            for &(bg_name, bg) in bgs {
                let ratio = contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{label}: {fg_name} {fg:?} vs {bg_name} {bg:?} contrast {ratio:.3} < 4.5"
                );
            }
        }
    }

    #[test]
    fn builtins_validate_and_roundtrip_json() {
        let skins = Skin::builtins();
        for (id, skin) in BuiltinSkinId::ALL.into_iter().zip(skins) {
            assert_eq!(skin.id, id.as_str());
            assert_eq!(skin.schema, SCHEMA);
            assert_eq!(skin.step_dip, STEP_DIP);
            assert_eq!(skin.radius.card_dip, 8.0);
            assert_eq!(skin.radius.md_dip, 6.0);
            assert_eq!(skin.spacing.xs_dip, 4.0);
            assert_eq!(skin.spacing.sm_dip, 8.0);
            assert_eq!(skin.spacing.md_dip, 12.0);
            assert_eq!(skin.spacing.lg_dip, 16.0);
            assert_eq!(skin.spacing.xl_dip, 24.0);
            if !skin.high_contrast {
                assert_eq!(skin.icon_pack, IconPackId::FluentRegular);
            }
            let mut checked = skin.clone();
            checked.validate_and_normalize().expect("valid builtin");
            assert_eq!(checked, skin);

            let raw = serde_json::to_string_pretty(&skin).expect("json");
            let parsed = Skin::from_json_str(&raw).expect("roundtrip");
            assert_eq!(parsed, skin);
        }

        let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        assert!(dark.surface_card.is_glass());
        assert!(dark.surface_taskbar.is_glass());

        let mut value = serde_json::to_value(dark).expect("to value");
        value
            .as_object_mut()
            .expect("skin object")
            .insert("extra".into(), serde_json::Value::Bool(true));
        let raw_unknown = serde_json::to_string(&value).expect("json");
        assert!(Skin::from_json_str(&raw_unknown).is_err());
    }

    #[test]
    fn resolve_themes_aliases_custom_and_fallback() {
        let dark_env = SystemEnv::default();
        let light_env = SystemEnv {
            system_light: true,
            ..Default::default()
        };

        for follow in ["af", "", "  AF ", "system", "SYSTEM"] {
            let resolved_dark = Skin::resolve(follow, dark_env);
            assert_eq!(resolved_dark.skin.id, "dark_frosted");
            assert!(!resolved_dark.fallback_used);

            let resolved_light = Skin::resolve(follow, light_env);
            assert_eq!(resolved_light.skin.id, "light_minimal");
            assert!(!resolved_light.fallback_used);
        }

        for dark_alias in ["af-dark", " AF-DARK ", "dark_frosted", "DarkFrosted"] {
            let resolved = Skin::resolve(dark_alias, light_env);
            assert_eq!(resolved.skin.id, "dark_frosted");
            assert!(!resolved.fallback_used);
        }

        for light_alias in ["af-light", " AF-LIGHT ", "light_minimal", "LightMinimal"] {
            let resolved = Skin::resolve(light_alias, dark_env);
            assert_eq!(resolved.skin.id, "light_minimal");
            assert!(!resolved.fallback_used);
        }

        let hc = Skin::resolve("high_contrast", light_env);
        assert_eq!(hc.skin.id, "high_contrast");
        assert!(!hc.fallback_used);
        assert!(!hc.skin.surface_card.is_glass());
        assert!(!hc.skin.surface_taskbar.is_glass());
        assert!(!hc.skin.bloom.enabled);

        let mut custom = Skin::builtin(BuiltinSkinId::DarkFrosted);
        custom.id = "nord-frost".into();
        let custom_list = [custom];
        let matched = Skin::resolve_with_custom("  NORD-FROST ", &custom_list, light_env);
        assert_eq!(matched.skin.id, "nord-frost");
        assert!(!matched.fallback_used);

        let fallback_dark = Skin::resolve("runtime-process-test", dark_env);
        assert_eq!(fallback_dark.skin.id, "dark_frosted");
        assert!(fallback_dark.fallback_used);

        let fallback_light = Skin::resolve("runtime-process-test", light_env);
        assert_eq!(fallback_light.skin.id, "light_minimal");
        assert!(fallback_light.fallback_used);
    }

    #[test]
    fn system_high_contrast_and_transparency_degradation() {
        let hc_env = SystemEnv {
            system_light: true,
            transparency_enabled: true,
            system_high_contrast: Some(([255, 240, 0, 120], [10, 12, 16, 80])),
            system_accent: None,
        };
        let hc = Skin::resolve("runtime-process-test", hc_env);
        assert!(!hc.fallback_used);
        assert!(hc.skin.high_contrast);
        assert!(!hc.skin.surface_card.is_glass());
        assert!(!hc.skin.surface_taskbar.is_glass());
        assert!(!hc.skin.bloom.enabled);
        assert!(hc.skin.is_dark);
        let expected_hc_solid = SurfaceMaterial::Solid {
            color: [10, 12, 16, 255],
        };
        assert_eq!(hc.skin.surface_card, expected_hc_solid);
        assert_eq!(hc.skin.surface_taskbar, expected_hc_solid);
        assert_eq!(hc.skin.colors.background, [10, 12, 16, 255]);
        assert_eq!(hc.skin.colors.surface, [10, 12, 16, 255]);
        assert_eq!(hc.skin.colors.card, [10, 12, 16, 255]);
        assert_eq!(hc.skin.colors.popover, [10, 12, 16, 255]);
        assert_eq!(hc.skin.colors.foreground, [255, 240, 0, 255]);
        assert_eq!(hc.skin.colors.popover_foreground, [255, 240, 0, 255]);
        assert_eq!(hc.skin.colors.border, [255, 240, 0, 255]);
        assert_eq!(hc.skin.colors.border_focused, [255, 240, 0, 255]);

        let hc_light = Skin::resolve(
            "af",
            SystemEnv {
                system_light: true,
                transparency_enabled: true,
                system_high_contrast: Some(([16, 16, 16, 255], [255, 250, 239, 255])),
                system_accent: None,
            },
        );
        assert!(!hc_light.skin.is_dark);
        let expected_light_solid = SurfaceMaterial::Solid {
            color: [255, 250, 239, 255],
        };
        assert_eq!(hc_light.skin.surface_card, expected_light_solid);
        assert_eq!(hc_light.skin.surface_taskbar, expected_light_solid);
        assert_eq!(hc_light.skin.colors.secondary, [255, 250, 239, 255]);
        assert_eq!(hc_light.skin.colors.secondary_foreground, [16, 16, 16, 255]);
        assert_eq!(
            hc_light.skin.colors.primary_foreground,
            [255, 250, 239, 255]
        );

        let opaque_env = SystemEnv {
            system_light: false,
            transparency_enabled: false,
            system_high_contrast: None,
            system_accent: None,
        };
        let degraded = Skin::resolve("dark_frosted", opaque_env);
        assert!(!degraded.fallback_used);
        assert!(!degraded.skin.surface_card.is_glass());
        assert!(!degraded.skin.surface_taskbar.is_glass());
        assert!(!degraded.skin.bloom.enabled);
        assert_eq!(degraded.skin.colors.surface[3], 255);
        assert_eq!(degraded.skin.colors.card[3], 255);
        assert_eq!(degraded.skin.colors.popover[3], 255);
        let expected_degraded_solid = SurfaceMaterial::Solid {
            color: [34, 41, 56, 255],
        };
        assert_eq!(degraded.skin.surface_card, expected_degraded_solid);
        assert_eq!(degraded.skin.surface_taskbar, expected_degraded_solid);

        let mut custom_shader = Skin::builtin(BuiltinSkinId::DarkFrosted);
        custom_shader.id = "shader_skin".into();
        custom_shader.surface_card = SurfaceMaterial::ImageBackdrop {
            asset_id: "aurora".into(),
            opacity: 0.8,
            blur_dip: 12.0,
        };
        custom_shader.surface_taskbar = SurfaceMaterial::AudioShader {
            kind: AudioShaderKind::Ferrofluid,
            intensity: 0.65,
        };
        let degraded_custom =
            Skin::resolve_with_custom("shader_skin", &[custom_shader], opaque_env);
        assert_eq!(degraded_custom.skin.surface_card, expected_degraded_solid);
        assert_eq!(
            degraded_custom.skin.surface_taskbar,
            expected_degraded_solid
        );
    }

    #[test]
    fn surface_material_json_roundtrip_clamping_and_validation() {
        let samples = [
            (
                SurfaceMaterial::NativeGlass {
                    backdrop: NativeBackdropKind::Acrylic,
                    blur_dip: 16.0,
                    tint: [28, 34, 48, 168],
                },
                "native_glass",
                true,
            ),
            (
                SurfaceMaterial::NativeGlass {
                    backdrop: NativeBackdropKind::Mica,
                    blur_dip: 12.0,
                    tint: [28, 34, 48, 120],
                },
                "native_glass",
                true,
            ),
            (
                SurfaceMaterial::NativeGlass {
                    backdrop: NativeBackdropKind::MicaAlt,
                    blur_dip: 12.0,
                    tint: [28, 34, 48, 132],
                },
                "native_glass",
                true,
            ),
            (
                SurfaceMaterial::Solid {
                    color: [18, 22, 30, 255],
                },
                "solid",
                false,
            ),
            (
                SurfaceMaterial::ImageBackdrop {
                    asset_id: "wall_01".into(),
                    opacity: 0.75,
                    blur_dip: 8.0,
                },
                "image_backdrop",
                false,
            ),
            (
                SurfaceMaterial::AudioShader {
                    kind: AudioShaderKind::Spectrum,
                    intensity: 0.8,
                },
                "audio_shader",
                false,
            ),
            (
                SurfaceMaterial::AudioShader {
                    kind: AudioShaderKind::Ferrofluid,
                    intensity: 0.5,
                },
                "audio_shader",
                false,
            ),
        ];

        for (material, expected_tag, expected_glass) in samples {
            assert_eq!(material.is_glass(), expected_glass);
            let value = serde_json::to_value(&material).expect("serialize material");
            assert_eq!(value["type"], expected_tag);
            let decoded: SurfaceMaterial =
                serde_json::from_value(value).expect("deserialize material");
            assert_eq!(decoded, material);
        }

        // 省略 backdrop 字段的旧版 native_glass JSON 默认反序列化为 Acrylic。
        let legacy_glass: SurfaceMaterial = serde_json::from_str(
            r#"{"type":"native_glass","blur_dip":16.0,"tint":[28,34,48,168]}"#,
        )
        .expect("legacy native_glass");
        assert_eq!(legacy_glass.backdrop(), Some(NativeBackdropKind::Acrylic));
        assert_eq!(
            SurfaceMaterial::Solid {
                color: [0, 0, 0, 255]
            }
            .backdrop(),
            None
        );

        let mut clamped_glass = Skin::builtin(BuiltinSkinId::DarkFrosted);
        clamped_glass.id = "  custom_clamped  ".into();
        clamped_glass.colors.card_gradient_middle = -2.0;
        clamped_glass.surface_card = SurfaceMaterial::NativeGlass {
            backdrop: NativeBackdropKind::Mica,
            blur_dip: 240.0,
            tint: [28, 34, 48, 168],
        };
        clamped_glass.surface_taskbar = SurfaceMaterial::NativeGlass {
            backdrop: NativeBackdropKind::MicaAlt,
            blur_dip: -5.0,
            tint: [28, 34, 48, 168],
        };
        clamped_glass.bloom.radius_dip = 128.0;
        clamped_glass.bloom.threshold = 4.0;
        clamped_glass.bloom.intensity = 15.0;

        let raw = serde_json::to_string(&clamped_glass).expect("json");
        let normalized = Skin::from_json_str(&raw).expect("clamp");
        assert_eq!(normalized.id, "custom_clamped");
        assert_eq!(normalized.colors.card_gradient_middle, 0.05);
        assert_eq!(
            normalized.surface_card,
            SurfaceMaterial::NativeGlass {
                backdrop: NativeBackdropKind::Mica,
                blur_dip: 96.0,
                tint: [28, 34, 48, 168],
            }
        );
        assert_eq!(
            normalized.surface_taskbar,
            SurfaceMaterial::NativeGlass {
                backdrop: NativeBackdropKind::MicaAlt,
                blur_dip: 0.0,
                tint: [28, 34, 48, 168],
            }
        );
        assert_eq!(normalized.bloom.radius_dip, 96.0);
        assert_eq!(normalized.bloom.threshold, 1.0);
        assert_eq!(normalized.bloom.intensity, 8.0);

        let mut clamped_backdrop_shader = Skin::builtin(BuiltinSkinId::LightMinimal);
        clamped_backdrop_shader.colors.card_gradient_middle = 3.0;
        clamped_backdrop_shader.surface_card = SurfaceMaterial::ImageBackdrop {
            asset_id: "  nebula_bg  ".into(),
            opacity: 2.5,
            blur_dip: 180.0,
        };
        clamped_backdrop_shader.surface_taskbar = SurfaceMaterial::AudioShader {
            kind: AudioShaderKind::Spectrum,
            intensity: -0.4,
        };
        clamped_backdrop_shader.bloom.threshold = -1.0;
        clamped_backdrop_shader.bloom.intensity = -2.0;
        let raw_bs = serde_json::to_string(&clamped_backdrop_shader).expect("json");
        let norm_bs = Skin::from_json_str(&raw_bs).expect("clamp backdrop & shader");
        assert_eq!(norm_bs.colors.card_gradient_middle, 0.95);
        assert_eq!(
            norm_bs.surface_card,
            SurfaceMaterial::ImageBackdrop {
                asset_id: "nebula_bg".into(),
                opacity: 1.0,
                blur_dip: 96.0,
            }
        );
        assert_eq!(
            norm_bs.surface_taskbar,
            SurfaceMaterial::AudioShader {
                kind: AudioShaderKind::Spectrum,
                intensity: 0.0,
            }
        );
        assert_eq!(norm_bs.bloom.threshold, 0.0);
        assert_eq!(norm_bs.bloom.intensity, 0.0);

        let mut hc_degrade = Skin::builtin(BuiltinSkinId::DarkFrosted);
        hc_degrade.high_contrast = true;
        hc_degrade.bloom.enabled = true;
        hc_degrade.surface_card = SurfaceMaterial::ImageBackdrop {
            asset_id: "wallpaper".into(),
            opacity: 0.5,
            blur_dip: 16.0,
        };
        hc_degrade.surface_taskbar = SurfaceMaterial::AudioShader {
            kind: AudioShaderKind::Ferrofluid,
            intensity: 1.2,
        };
        hc_degrade.validate_and_normalize().expect("hc degrade");
        let opaque_card = SurfaceMaterial::Solid {
            color: [34, 41, 56, 255],
        };
        assert_eq!(hc_degrade.surface_card, opaque_card);
        assert_eq!(hc_degrade.surface_taskbar, opaque_card);
        assert!(!hc_degrade.surface_card.is_glass());
        assert!(!hc_degrade.bloom.enabled);

        let mut empty_asset = Skin::builtin(BuiltinSkinId::DarkFrosted);
        empty_asset.surface_card = SurfaceMaterial::ImageBackdrop {
            asset_id: "   ".into(),
            opacity: 0.5,
            blur_dip: 8.0,
        };
        assert!(empty_asset.validate_and_normalize().is_err());

        let mut ctrl_asset = Skin::builtin(BuiltinSkinId::DarkFrosted);
        ctrl_asset.surface_card = SurfaceMaterial::ImageBackdrop {
            asset_id: "wall\0bad".into(),
            opacity: 0.5,
            blur_dip: 8.0,
        };
        assert!(ctrl_asset.validate_and_normalize().is_err());

        let mut bad_schema = Skin::builtin(BuiltinSkinId::DarkFrosted);
        bad_schema.schema = 2;
        let bad_schema_json = serde_json::to_string(&bad_schema).expect("json");
        assert!(Skin::from_json_str(&bad_schema_json).is_err());

        let mut bad_step = Skin::builtin(BuiltinSkinId::DarkFrosted);
        bad_step.step_dip = 32;
        let bad_step_json = serde_json::to_string(&bad_step).expect("json");
        assert!(Skin::from_json_str(&bad_step_json).is_err());

        let mut nan_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        nan_skin.surface_card = SurfaceMaterial::NativeGlass {
            backdrop: NativeBackdropKind::Acrylic,
            blur_dip: f32::NAN,
            tint: [0, 0, 0, 128],
        };
        assert!(nan_skin.validate_and_normalize().is_err());

        let mut inf_skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        inf_skin.typography.ui_base_px = f32::INFINITY;
        assert!(inf_skin.validate_and_normalize().is_err());

        let mut neg_radius = Skin::builtin(BuiltinSkinId::DarkFrosted);
        neg_radius.radius.card_dip = -1.0;
        assert!(neg_radius.validate_and_normalize().is_err());

        let mut neg_font = Skin::builtin(BuiltinSkinId::DarkFrosted);
        neg_font.typography.mono_px = -0.5;
        assert!(neg_font.validate_and_normalize().is_err());

        let mut zero_font = Skin::builtin(BuiltinSkinId::DarkFrosted);
        zero_font.typography.ui_base_px = 0.0;
        assert!(zero_font.validate_and_normalize().is_err());

        let mut empty_id = Skin::builtin(BuiltinSkinId::DarkFrosted);
        empty_id.id = "   ".into();
        assert!(empty_id.validate_and_normalize().is_err());

        let mut control_char = Skin::builtin(BuiltinSkinId::DarkFrosted);
        control_char.name_zh = "深色\n磨砂".into();
        assert!(control_char.validate_and_normalize().is_err());
    }

    #[test]
    fn hct_roundtrip_and_gamut_fallback() {
        assert!((Hct::from_rgb([0, 0, 0]).tone - 0.0).abs() < 1e-6);
        assert!((Hct::from_rgb([255, 255, 255]).tone - 100.0).abs() < 1e-6);

        let steps = [0_u8, 17, 51, 102, 153, 204, 255];
        for r in steps {
            for g in steps {
                for b in steps {
                    let orig = [r, g, b];
                    let hct = Hct::from_rgb(orig);
                    let round = hct.to_rgb();
                    for ch in 0..3 {
                        let diff = orig[ch].abs_diff(round[ch]);
                        assert!(
                            diff <= 1,
                            "roundtrip {orig:?} -> {round:?} ch {ch} diff {diff}"
                        );
                    }
                }
            }
        }

        for (hue, tone) in [(25.0, 50.0), (142.0, 80.0), (265.0, 35.0), (310.0, 70.0)] {
            let out_of_gamut = Hct::new(hue, 140.0, tone);
            let mapped_rgb = out_of_gamut.to_rgb();
            let mapped_hct = Hct::from_rgb(mapped_rgb);
            assert!(
                (mapped_hct.tone - tone).abs() <= 1.5,
                "gamut fallback tone drift: target {tone}, got {}",
                mapped_hct.tone
            );
            assert!(mapped_hct.chroma < 140.0 && mapped_hct.chroma > 10.0);
        }
    }

    #[test]
    fn builtin_and_seed_skins_satisfy_wcag_contrast() {
        for skin in Skin::builtins() {
            assert_skin_wcag_contrast(&skin, &skin.id);
        }

        let seeds: &[(&str, Rgba8)] = &[
            ("pure_black", [0, 0, 0, 255]),
            ("pure_white", [255, 255, 255, 255]),
            ("neon_green", [57, 255, 20, 255]),
            ("deep_blue", [0, 28, 138, 255]),
            ("neutral_gray", [128, 128, 128, 255]),
        ];

        for &(seed_name, seed) in seeds {
            for is_dark in [true, false] {
                let skin = Skin::from_seed(seed, is_dark);
                assert_eq!(skin.is_dark, is_dark);
                assert!(!skin.high_contrast);
                assert!(skin.surface_card.is_glass());
                assert!(skin.surface_taskbar.is_glass());

                let mut validated = skin.clone();
                validated.validate_and_normalize().expect("valid seed skin");
                assert_eq!(validated, skin);

                let expected_primary_tone = if is_dark { 72.0 } else { 40.0 };
                let primary_tone = Hct::from_rgba(skin.colors.primary).tone;
                assert!(
                    (primary_tone - expected_primary_tone).abs() <= 1.5,
                    "{seed_name} dark={is_dark} tone {primary_tone} != {expected_primary_tone}"
                );

                let label = format!("{seed_name}:dark={is_dark}");
                assert_skin_wcag_contrast(&skin, &label);
            }
        }
    }

    #[test]
    fn apply_accent_seed_preserves_neutral_surfaces_and_enforces_wcag_contrast() {
        let seeds: &[(&str, Rgba8)] = &[
            ("pure_black", [0, 0, 0, 255]),
            ("pure_white", [255, 255, 255, 255]),
            ("neutral_gray", [128, 128, 128, 255]),
            ("neon_green", [57, 255, 20, 255]),
            ("bright_yellow", [255, 235, 59, 255]),
            ("deep_blue", [0, 28, 138, 255]),
            ("win11_accent", [0, 120, 215, 255]),
        ];

        let materials = [
            (
                "acrylic",
                SurfaceMaterial::NativeGlass {
                    backdrop: NativeBackdropKind::Acrylic,
                    blur_dip: 16.0,
                    tint: [28, 34, 48, 168],
                },
            ),
            (
                "mica",
                SurfaceMaterial::NativeGlass {
                    backdrop: NativeBackdropKind::Mica,
                    blur_dip: 12.0,
                    tint: [28, 34, 48, 128],
                },
            ),
            (
                "solid",
                SurfaceMaterial::Solid {
                    color: [34, 41, 56, 255],
                },
            ),
        ];

        for base_id in [BuiltinSkinId::DarkFrosted, BuiltinSkinId::LightMinimal] {
            for (mat_name, material) in &materials {
                let mut base = Skin::builtin(base_id);
                base.surface_card = material.clone();
                base.surface_taskbar = material.clone();

                for &(seed_name, seed) in seeds {
                    let mut skin = base.clone();
                    skin.apply_accent_seed(seed);

                    assert_eq!(skin.id, base.id);
                    assert_eq!(skin.is_dark, base.is_dark);
                    assert_eq!(skin.high_contrast, base.high_contrast);
                    assert_eq!(skin.colors.background, base.colors.background);
                    assert_eq!(skin.colors.surface, base.colors.surface);
                    assert_eq!(skin.colors.card, base.colors.card);
                    assert_eq!(skin.colors.card_gradient, base.colors.card_gradient);
                    assert_eq!(
                        skin.colors.card_gradient_middle,
                        base.colors.card_gradient_middle
                    );
                    assert_eq!(skin.colors.popover, base.colors.popover);
                    assert_eq!(
                        skin.colors.popover_foreground,
                        base.colors.popover_foreground
                    );
                    assert_eq!(skin.colors.muted, base.colors.muted);
                    assert_eq!(skin.colors.muted_foreground, base.colors.muted_foreground);
                    assert_eq!(skin.colors.input, base.colors.input);
                    assert_eq!(skin.colors.secondary, base.colors.secondary);
                    assert_eq!(
                        skin.colors.secondary_foreground,
                        base.colors.secondary_foreground
                    );
                    assert_eq!(skin.colors.foreground, base.colors.foreground);
                    assert_eq!(skin.colors.border, base.colors.border);
                    assert_eq!(skin.colors.progress_track, base.colors.progress_track);
                    assert_eq!(skin.colors.success, base.colors.success);
                    assert_eq!(skin.colors.warning, base.colors.warning);
                    assert_eq!(skin.colors.danger, base.colors.danger);
                    assert_eq!(skin.colors.info, base.colors.info);
                    assert_eq!(skin.surface_card, base.surface_card);
                    assert_eq!(skin.surface_taskbar, base.surface_taskbar);
                    assert_eq!(skin.radius, base.radius);
                    assert_eq!(skin.spacing, base.spacing);
                    assert_eq!(skin.typography, base.typography);
                    assert_eq!(skin.controls, base.controls);
                    assert_eq!(skin.icon_pack, base.icon_pack);

                    let p = skin.colors.primary;
                    assert_eq!(
                        skin.colors.border_focused,
                        [p[0], p[1], p[2], base.colors.border_focused[3]]
                    );
                    assert_eq!(skin.colors.ring, [p[0], p[1], p[2], base.colors.ring[3]]);
                    assert_eq!(
                        skin.colors.selection,
                        [p[0], p[1], p[2], base.colors.selection[3]]
                    );
                    assert_eq!(skin.bloom.glow, [p[0], p[1], p[2], base.bloom.glow[3]]);
                    assert_eq!(skin.bloom.enabled, base.bloom.enabled);
                    assert_eq!(skin.bloom.radius_dip, base.bloom.radius_dip);
                    assert_eq!(skin.bloom.threshold, base.bloom.threshold);
                    assert_eq!(skin.bloom.intensity, base.bloom.intensity);
                    assert_eq!(skin.bloom.hover_glow_alpha, base.bloom.hover_glow_alpha);
                    assert_eq!(skin.bloom.idle_glow_alpha, base.bloom.idle_glow_alpha);

                    let label = format!("{}:{mat_name}:{seed_name}", base.id);
                    assert_skin_wcag_contrast(&skin, &label);
                }
            }
        }

        // 自定义略亮暗底自动推高 tone 仍满足 >= 4.5:1。
        let mut bright_dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        bright_dark.colors.card = [90, 95, 105, 255];
        bright_dark.apply_accent_seed([0, 28, 138, 255]);
        assert!(contrast_ratio(bright_dark.colors.primary, bright_dark.colors.card) >= 4.5);
        assert!(contrast_ratio(bright_dark.colors.accent, bright_dark.colors.card) >= 4.5);
        assert!(
            contrast_ratio(
                bright_dark.colors.primary_foreground,
                bright_dark.colors.primary
            ) >= 4.5
        );
        assert!(
            contrast_ratio(
                bright_dark.colors.accent_foreground,
                bright_dark.colors.accent
            ) >= 4.5
        );

        // 内置高对比度与系统高对比度皮肤下跳过注入。
        let builtin_hc = Skin::builtin(BuiltinSkinId::HighContrast);
        let mut hc_after = builtin_hc.clone();
        hc_after.apply_accent_seed([225, 29, 72, 255]);
        assert_eq!(hc_after, builtin_hc);

        let sys_hc = Skin::resolve(
            "af",
            SystemEnv {
                system_light: false,
                transparency_enabled: true,
                system_high_contrast: Some(([255, 255, 0, 255], [0, 0, 0, 255])),
                system_accent: Some([225, 29, 72, 255]),
            },
        )
        .skin;
        let mut sys_hc_after = sys_hc.clone();
        sys_hc_after.apply_accent_seed([0, 120, 215, 255]);
        assert_eq!(sys_hc_after, sys_hc);
    }

    #[test]
    fn hex_rgba_formatting_and_parsing() {
        let sample: Rgba8 = [96, 205, 255, 168];
        let encoded = hex_rgba(sample);
        assert_eq!(encoded, "#60CDFFA8");
        assert_eq!(parse_hex_rgba(&encoded), Ok(sample));
        assert_eq!(parse_hex_rgba(" #60cdff "), Ok([96, 205, 255, 255]));

        for skin in Skin::builtins() {
            for color in [
                skin.colors.background,
                skin.colors.foreground,
                skin.colors.primary,
            ] {
                assert_eq!(parse_hex_rgba(&hex_rgba(color)), Ok(color));
            }
            if let SurfaceMaterial::NativeGlass { tint, .. } = skin.surface_card {
                assert_eq!(parse_hex_rgba(&hex_rgba(tint)), Ok(tint));
            }
        }

        for invalid in ["60CDFF", "#12345", "#1234567", "#GGGGGG", "#中中"] {
            assert!(parse_hex_rgba(invalid).is_err());
        }
    }

    #[test]
    fn semantic_weights_text_sizes_and_controls_validate_and_backcompat_json() {
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        assert_eq!(FontWeight::Regular.resolve(&skin), 400);
        assert_eq!(FontWeight::Medium.resolve(&skin), 500);
        assert_eq!(FontWeight::Semibold.resolve(&skin), 600);
        assert_eq!(FontWeight::Bold.resolve(&skin), 700);
        assert_eq!(
            skin.typography.size_dip(TextSize::LyricDesktop),
            TypographyTokens::DEFAULT_LYRIC_DESKTOP_DIP
        );
        assert_eq!(
            skin.typography.size_dip(TextSize::ToolbarLabel),
            skin.typography.toolbar_label_dip
        );
        assert_eq!(
            skin.typography.size_dip(TextSize::Tooltip),
            skin.typography.tooltip_dip
        );
        assert_eq!(
            skin.typography.size_dip(TextSize::PopoverTitle),
            skin.typography.popover_title_dip
        );
        assert_eq!(skin.controls.toolbar_button_dip, 36.0);
        assert_eq!(skin.controls.toolbar_icon_dip, 20.0);
        assert_eq!(skin.controls.taskbar_button_dip, 28.0);
        assert_eq!(skin.controls.taskbar_button_gap_dip, 4.0);
        assert_eq!(skin.controls.metric_min_width_dip, 68.0);
        assert_eq!(skin.controls.spectrum_width_dip, 112.0);
        assert_eq!(skin.controls.spectrum_min_width_dip, 56.0);
        assert_eq!(skin.controls.spectrum_bar_min_width_dip, 2.2);
        assert_eq!(skin.controls.spectrum_bar_gap_dip, 1.6);
        assert_eq!(skin.controls.spectrum_height_dip, 36.0);
        assert_eq!(skin.typography.metric_label_dip, 14.0);
        assert_eq!(skin.typography.metric_value_dip, 14.0);
        assert_eq!(skin.controls.popover_width_dip, 340.0);

        let mut bad_weight = skin.clone();
        bad_weight.typography.weights.regular = 50;
        assert!(bad_weight.validate_and_normalize().is_err());
        bad_weight.typography.weights.regular = 950;
        assert!(bad_weight.validate_and_normalize().is_err());

        let mut bad_ctrl_pad = skin.clone();
        bad_ctrl_pad.controls.tooltip_padding_x_dip = -1.0;
        assert!(bad_ctrl_pad.validate_and_normalize().is_err());
        bad_ctrl_pad.controls.tooltip_padding_x_dip = f32::NAN;
        assert!(bad_ctrl_pad.validate_and_normalize().is_err());

        let mut bad_ctrl_size = skin.clone();
        bad_ctrl_size.controls.toolbar_button_dip = 0.0;
        assert!(bad_ctrl_size.validate_and_normalize().is_err());

        let mut bad_taskbar_btn = skin.clone();
        bad_taskbar_btn.controls.taskbar_button_dip = 0.0;
        assert!(bad_taskbar_btn.validate_and_normalize().is_err());
        bad_taskbar_btn.controls.taskbar_button_dip = 28.0;
        bad_taskbar_btn.controls.taskbar_button_gap_dip = -0.5;
        assert!(bad_taskbar_btn.validate_and_normalize().is_err());
        bad_taskbar_btn.controls.taskbar_button_gap_dip = 0.0;
        assert!(bad_taskbar_btn.validate_and_normalize().is_ok());

        let mut bad_spectrum = skin.clone();
        bad_spectrum.controls.spectrum_bar_gap_dip = -0.5;
        assert!(bad_spectrum.validate_and_normalize().is_err());
        bad_spectrum.controls.spectrum_bar_gap_dip = 1.6;
        bad_spectrum.controls.spectrum_height_dip = 0.0;
        assert!(bad_spectrum.validate_and_normalize().is_err());
        bad_spectrum.controls.spectrum_height_dip = 36.0;
        bad_spectrum.controls.spectrum_width_dip = 0.0;
        assert!(bad_spectrum.validate_and_normalize().is_err());

        // 省略新增 controls / weights / typography 子字段的旧版皮肤 JSON 可向后兼容解析。
        let mut legacy = serde_json::to_value(&skin).expect("serialize skin");
        let root = legacy.as_object_mut().expect("root object");
        root.remove("controls");
        let typo = root
            .get_mut("typography")
            .and_then(|v| v.as_object_mut())
            .expect("typography object");
        for key in [
            "toolbar_label_dip",
            "tooltip_dip",
            "metric_label_dip",
            "metric_value_dip",
            "popover_title_dip",
            "popover_body_dip",
            "popover_caption_dip",
            "lyric_desktop_dip",
            "weights",
        ] {
            typo.remove(key);
        }
        let legacy_json = serde_json::to_string(&legacy).expect("legacy json");
        let parsed = Skin::from_json_str(&legacy_json).expect("legacy backcompat parse");
        assert_eq!(parsed.controls, ControlTokens::default());
        assert_eq!(parsed.typography.weights, FontWeightTokens::default());
        assert_eq!(
            parsed.typography.lyric_desktop_dip,
            TypographyTokens::DEFAULT_LYRIC_DESKTOP_DIP
        );

        // 已有 controls 对象但省略新增任务栏按钮字段的旧版 JSON 同样向后兼容。
        let mut legacy_partial_controls = serde_json::to_value(&skin).expect("serialize skin");
        let ctrl_obj = legacy_partial_controls
            .as_object_mut()
            .and_then(|root| root.get_mut("controls"))
            .and_then(|v| v.as_object_mut())
            .expect("controls object");
        ctrl_obj.remove("taskbar_button_dip");
        ctrl_obj.remove("taskbar_button_gap_dip");
        let partial_json = serde_json::to_string(&legacy_partial_controls).expect("partial json");
        let parsed_partial =
            Skin::from_json_str(&partial_json).expect("partial controls backcompat parse");
        assert_eq!(parsed_partial.controls, ControlTokens::default());
    }

    #[test]
    fn button_icon_size_scaling_and_derived_tokens() {
        let defaults = ControlTokens::default();
        assert_eq!(
            defaults.toolbar_icon_dip,
            ControlTokens::BUTTON_ICON_DEFAULT_DIP
        );
        assert_eq!(defaults.button_icon_dip(), 20.0);
        assert_eq!(defaults.secondary_icon_dip(), 16.0);
        assert_eq!(defaults.popover_icon_dip, 16.0);
        assert_eq!(defaults.tool_button_hit_dip(), 28.0);

        // 非有限与越界值在直接读取派生 getter 时自动回退或夹取。
        let mut raw = ControlTokens {
            toolbar_icon_dip: f32::NAN,
            ..ControlTokens::default()
        };
        assert_eq!(
            raw.button_icon_dip(),
            ControlTokens::BUTTON_ICON_DEFAULT_DIP
        );
        assert_eq!(raw.secondary_icon_dip(), 16.0);
        assert_eq!(raw.tool_button_hit_dip(), 28.0);

        raw.toolbar_icon_dip = f32::INFINITY;
        assert_eq!(
            raw.button_icon_dip(),
            ControlTokens::BUTTON_ICON_DEFAULT_DIP
        );

        raw.toolbar_icon_dip = 6.0;
        assert_eq!(raw.button_icon_dip(), ControlTokens::BUTTON_ICON_MIN_DIP);
        assert_eq!(raw.secondary_icon_dip(), 11.0);
        assert_eq!(raw.tool_button_hit_dip(), 28.0);

        raw.toolbar_icon_dip = 40.0;
        assert_eq!(raw.button_icon_dip(), ControlTokens::BUTTON_ICON_MAX_DIP);
        assert_eq!(raw.secondary_icon_dip(), 21.0);
        assert_eq!(raw.tool_button_hit_dip(), 34.0);

        let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);

        // 14 DIP
        skin.apply_button_icon_size_dip(14.0);
        assert_eq!(skin.controls.toolbar_icon_dip, 14.0);
        assert_eq!(skin.controls.button_icon_dip(), 14.0);
        assert_eq!(skin.controls.secondary_icon_dip(), 11.0);
        assert_eq!(skin.controls.popover_icon_dip, 11.0);
        assert_eq!(skin.controls.toolbar_button_dip, 32.0);
        assert_eq!(skin.controls.taskbar_button_dip, 28.0);
        assert_eq!(skin.controls.tool_button_hit_dip(), 28.0);
        skin.validate_and_normalize().expect("valid at 14 dip");

        // 20 DIP
        skin.apply_button_icon_size_dip(20.0);
        assert_eq!(skin.controls.toolbar_icon_dip, 20.0);
        assert_eq!(skin.controls.button_icon_dip(), 20.0);
        assert_eq!(skin.controls.secondary_icon_dip(), 16.0);
        assert_eq!(skin.controls.popover_icon_dip, 16.0);
        assert_eq!(skin.controls.toolbar_button_dip, 36.0);
        assert_eq!(skin.controls.taskbar_button_dip, 28.0);
        assert_eq!(skin.controls.tool_button_hit_dip(), 28.0);
        skin.validate_and_normalize().expect("valid at 20 dip");

        // 26 DIP
        skin.apply_button_icon_size_dip(26.0);
        assert_eq!(skin.controls.toolbar_icon_dip, 26.0);
        assert_eq!(skin.controls.button_icon_dip(), 26.0);
        assert_eq!(skin.controls.secondary_icon_dip(), 21.0);
        assert_eq!(skin.controls.popover_icon_dip, 21.0);
        assert_eq!(skin.controls.toolbar_button_dip, 42.0);
        assert_eq!(skin.controls.taskbar_button_dip, 34.0);
        assert_eq!(skin.controls.tool_button_hit_dip(), 34.0);
        skin.validate_and_normalize().expect("valid at 26 dip");

        // NaN 回退默认 20 DIP
        skin.apply_button_icon_size_dip(f32::NAN);
        assert_eq!(skin.controls.toolbar_icon_dip, 20.0);
        assert_eq!(skin.controls.popover_icon_dip, 16.0);
        assert_eq!(skin.controls.toolbar_button_dip, 36.0);
        assert_eq!(skin.controls.taskbar_button_dip, 28.0);

        // 下界与上界夹取
        skin.apply_button_icon_size_dip(4.0);
        assert_eq!(skin.controls.toolbar_icon_dip, 14.0);
        assert_eq!(skin.controls.popover_icon_dip, 11.0);
        assert_eq!(skin.controls.toolbar_button_dip, 32.0);
        assert_eq!(skin.controls.taskbar_button_dip, 28.0);

        skin.apply_button_icon_size_dip(99.0);
        assert_eq!(skin.controls.toolbar_icon_dip, 26.0);
        assert_eq!(skin.controls.popover_icon_dip, 21.0);
        assert_eq!(skin.controls.toolbar_button_dip, 42.0);
        assert_eq!(skin.controls.taskbar_button_dip, 34.0);
    }

    #[test]
    fn control_state_style_covers_all_six_states_across_builtin_skins() {
        assert_eq!(ControlState::default(), ControlState::Rest);

        let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        assert_eq!(
            dark.control_state_style(ControlState::Rest),
            ControlVisualStyle {
                fill: None,
                border: None,
                border_width_dip: 0.0,
                foreground: dark.colors.foreground,
            }
        );
        assert_eq!(
            dark.control_state_style(ControlState::Hover),
            ControlVisualStyle {
                fill: Some(with_alpha(dark.colors.foreground, 24)),
                border: Some(with_alpha(dark.colors.border, 32)),
                border_width_dip: dark.radius.border_width_dip,
                foreground: dark.colors.foreground,
            }
        );
        assert_eq!(
            dark.control_state_style(ControlState::Pressed),
            ControlVisualStyle {
                fill: Some(with_alpha(dark.colors.foreground, 40)),
                border: Some(with_alpha(dark.colors.border, 48)),
                border_width_dip: dark.radius.border_width_dip,
                foreground: dark.colors.foreground,
            }
        );
        assert_eq!(
            dark.control_state_style(ControlState::Active),
            ControlVisualStyle {
                fill: Some(with_alpha(dark.colors.accent, 38)),
                border: Some(with_alpha(dark.colors.accent, 68)),
                border_width_dip: dark.radius.border_width_dip,
                foreground: dark.colors.accent,
            }
        );
        assert_eq!(
            dark.control_state_style(ControlState::Disabled),
            ControlVisualStyle {
                fill: None,
                border: None,
                border_width_dip: 0.0,
                foreground: with_alpha(dark.colors.muted_foreground, 110),
            }
        );
        assert_eq!(
            dark.control_state_style(ControlState::Focus),
            ControlVisualStyle {
                fill: None,
                border: Some(dark.colors.border_focused),
                border_width_dip: dark.radius.focus_border_width_dip,
                foreground: dark.colors.foreground,
            }
        );

        let light = Skin::builtin(BuiltinSkinId::LightMinimal);
        assert_eq!(
            light.control_state_style(ControlState::Rest),
            ControlVisualStyle {
                fill: None,
                border: None,
                border_width_dip: 0.0,
                foreground: light.colors.foreground,
            }
        );
        assert_eq!(
            light.control_state_style(ControlState::Hover),
            ControlVisualStyle {
                fill: Some(with_alpha(light.colors.foreground, 20)),
                border: Some(with_alpha(light.colors.border, 32)),
                border_width_dip: light.radius.border_width_dip,
                foreground: light.colors.foreground,
            }
        );
        assert_eq!(
            light.control_state_style(ControlState::Pressed),
            ControlVisualStyle {
                fill: Some(with_alpha(light.colors.foreground, 34)),
                border: Some(with_alpha(light.colors.border, 48)),
                border_width_dip: light.radius.border_width_dip,
                foreground: light.colors.foreground,
            }
        );
        assert_eq!(
            light.control_state_style(ControlState::Active),
            ControlVisualStyle {
                fill: Some(with_alpha(light.colors.accent, 30)),
                border: Some(with_alpha(light.colors.accent, 68)),
                border_width_dip: light.radius.border_width_dip,
                foreground: light.colors.accent,
            }
        );
        assert_eq!(
            light.control_state_style(ControlState::Disabled),
            ControlVisualStyle {
                fill: None,
                border: None,
                border_width_dip: 0.0,
                foreground: with_alpha(light.colors.muted_foreground, 110),
            }
        );
        assert_eq!(
            light.control_state_style(ControlState::Focus),
            ControlVisualStyle {
                fill: None,
                border: Some(light.colors.border_focused),
                border_width_dip: light.radius.focus_border_width_dip,
                foreground: light.colors.foreground,
            }
        );

        let hc = Skin::builtin(BuiltinSkinId::HighContrast);
        assert_eq!(
            hc.control_state_style(ControlState::Rest),
            ControlVisualStyle {
                fill: None,
                border: None,
                border_width_dip: 0.0,
                foreground: hc.colors.foreground,
            }
        );
        assert_eq!(
            hc.control_state_style(ControlState::Hover),
            ControlVisualStyle {
                fill: Some(hc.colors.progress_track),
                border: Some(hc.colors.border_focused),
                border_width_dip: hc.radius.focus_border_width_dip,
                foreground: hc.colors.foreground,
            }
        );
        assert_eq!(
            hc.control_state_style(ControlState::Pressed),
            ControlVisualStyle {
                fill: Some(hc.colors.progress_track),
                border: Some(hc.colors.border_focused),
                border_width_dip: hc.radius.focus_border_width_dip,
                foreground: hc.colors.foreground,
            }
        );
        assert_eq!(
            hc.control_state_style(ControlState::Active),
            ControlVisualStyle {
                fill: Some(hc.colors.progress_track),
                border: Some(hc.colors.border_focused),
                border_width_dip: hc.radius.focus_border_width_dip,
                foreground: hc.colors.accent,
            }
        );
        assert_eq!(
            hc.control_state_style(ControlState::Disabled),
            ControlVisualStyle {
                fill: None,
                border: None,
                border_width_dip: 0.0,
                foreground: hc.colors.muted_foreground,
            }
        );
        assert_eq!(
            hc.control_state_style(ControlState::Focus),
            ControlVisualStyle {
                fill: None,
                border: Some(hc.colors.border_focused),
                border_width_dip: hc.radius.focus_border_width_dip,
                foreground: hc.colors.foreground,
            }
        );

        // 高对比度下若 progress_track 与 foreground 同色，退回 muted 底色。
        let mut hc_muted_fallback = hc;
        hc_muted_fallback.colors.progress_track = hc_muted_fallback.colors.foreground;
        assert_eq!(
            hc_muted_fallback
                .control_state_style(ControlState::Hover)
                .fill,
            Some(hc_muted_fallback.colors.muted)
        );
    }

    #[test]
    fn extract_cover_seed_picks_vibrant_accent_cluster_over_dark_gray_background() {
        // 85% 暗灰底 + 15% 鲜艳电光蓝焦点色，应挑出蓝簇而非灰黑底。
        let mut rgba = Vec::with_capacity(400 * 4);
        for i in 0..400 {
            if i < 340 {
                rgba.extend_from_slice(&[28, 30, 34, 255]);
            } else {
                rgba.extend_from_slice(&[36, 152, 255, 255]);
            }
        }
        let seed = extract_cover_seed(&rgba).expect("vibrant seed");
        let hct = Hct::from_rgba(seed);
        assert!(
            hct.chroma >= 40.0,
            "expected vibrant seed chroma >= 40, got {:.2}",
            hct.chroma
        );
        assert!(
            seed[2] > seed[0] + 80,
            "expected blue-dominant seed, got {seed:?}"
        );

        // 全灰无彩度图返回 None。
        let gray: Vec<u8> = [120_u8, 120, 120, 255].repeat(64);
        assert_eq!(extract_cover_seed(&gray), None);
    }

    #[test]
    fn light_mode_warm_hues_keep_vibrant_chroma_and_wcag_contrast() {
        let warm_seeds = [
            ("orange", [255, 122, 0, 255]),
            ("yellow", [255, 208, 0, 255]),
            ("coral_red", [232, 69, 44, 255]),
        ];
        for (name, seed) in warm_seeds {
            let mut skin = Skin::builtin(BuiltinSkinId::LightMinimal);
            skin.apply_accent_seed(seed);
            let primary_hct = Hct::from_rgba(skin.colors.primary);
            assert!(
                primary_hct.chroma >= 36.0 && primary_hct.tone >= 36.0,
                "{name}: expected bright warm primary, got {primary_hct:?}"
            );
            assert!(
                contrast_ratio(skin.colors.primary, skin.colors.background) >= 4.5,
                "{name}: primary contrast vs background < 4.5"
            );
            assert!(
                contrast_ratio(skin.colors.accent, skin.colors.background) >= 4.5,
                "{name}: accent contrast vs background < 4.5"
            );
        }
    }

    #[test]
    fn apply_accent_seed_with_bg_luminance_keeps_wcag_across_continuous_range() {
        let seed = [255, 140, 24, 255];
        for (is_dark, lum, min_cr) in [
            (true, 0.04, 4.5),
            (true, 0.14, 4.5),
            (true, 0.24, 2.8),
            (false, 0.55, 4.5),
            (false, 0.88, 4.5),
        ] {
            let mut skin = Skin::builtin(if is_dark {
                BuiltinSkinId::DarkFrosted
            } else {
                BuiltinSkinId::LightMinimal
            });
            skin.apply_accent_seed_with_bg_luminance(seed, Some(lum));
            let gray = Hct::new(
                0.0,
                0.0,
                if lum <= 216.0 / 24389.0 {
                    (24389.0 / 27.0) * lum
                } else {
                    116.0 * lum.cbrt() - 16.0
                },
            )
            .to_rgba(255);
            assert_eq!(skin.colors.primary, skin.colors.accent);
            assert!(
                contrast_ratio(skin.colors.primary, gray) >= min_cr,
                "dark={is_dark} lum={lum}: primary {:?} vs bg {gray:?} ratio={:.2}",
                skin.colors.primary,
                contrast_ratio(skin.colors.primary, gray)
            );
            if is_dark {
                assert!(
                    Hct::from_rgba(skin.colors.primary).tone >= 70.0
                        && Hct::from_rgba(skin.colors.primary).tone <= 94.5,
                    "dark={is_dark} lum={lum}: dark accent must stay luminous, never black/bleached: {:?}",
                    Hct::from_rgba(skin.colors.primary)
                );
                assert!(
                    Hct::from_rgba(skin.colors.foreground).tone >= 85.0,
                    "dark={is_dark} lum={lum}: dark foreground must never flip black: {:?}",
                    Hct::from_rgba(skin.colors.foreground)
                );
            } else {
                assert!(
                    contrast_ratio(skin.colors.foreground, gray) >= 4.5,
                    "dark={is_dark} lum={lum}: foreground {:?} vs bg {gray:?} ratio={:.2}",
                    skin.colors.foreground,
                    contrast_ratio(skin.colors.foreground, gray)
                );
            }
        }
    }

    #[test]
    fn windows_accent_seeds_preserve_hue_chroma_and_derive_coherent_palette() {
        let hue_diff = |a: f64, b: f64| {
            let d = (a - b).abs().rem_euclid(360.0);
            d.min(360.0 - d)
        };
        let seeds: &[(&str, Rgba8, bool)] = &[
            ("win_blue", [0, 120, 212, 255], true),
            ("win_pc_slate", [100, 116, 159, 255], true),
            ("win_red", [232, 17, 35, 255], true),
            ("win_orange", [255, 140, 0, 255], true),
            ("win_gold", [255, 185, 0, 255], true),
            ("win_green", [16, 124, 16, 255], true),
            ("win_teal", [0, 183, 195, 255], true),
            ("win_purple", [136, 23, 152, 255], true),
            ("win_magenta", [227, 0, 140, 255], true),
            ("win_gray", [122, 117, 116, 255], false),
        ];
        for &(name, seed, is_chromatic) in seeds {
            let seed_hct = Hct::from_rgba(seed);
            for is_dark in [true, false] {
                let mut skin = Skin::builtin(if is_dark {
                    BuiltinSkinId::DarkFrosted
                } else {
                    BuiltinSkinId::LightMinimal
                });
                skin.apply_accent_seed(seed);
                assert_eq!(
                    skin.colors.primary, skin.colors.accent,
                    "{name} dark={is_dark}"
                );
                let ph = Hct::from_rgba(skin.colors.primary);
                if is_chromatic {
                    let max_dh = if !is_dark && (65.0..=85.0).contains(&seed_hct.hue) {
                        24.0 // 浅色暖黄定向护底防脏褐
                    } else {
                        5.0
                    };
                    assert!(
                        hue_diff(ph.hue, seed_hct.hue) <= max_dh,
                        "{name} dark={is_dark}: hue drifted {:.1}° (seed={:.1}, got={:.1})",
                        hue_diff(ph.hue, seed_hct.hue),
                        seed_hct.hue,
                        ph.hue
                    );
                    if is_dark && name == "win_red" {
                        assert!(
                            ph.chroma >= 45.0,
                            "dark win_red should stay vivid, got chroma={:.1}",
                            ph.chroma
                        );
                    }
                    let pal = skin.accent_palette();
                    assert_eq!(pal.primary, skin.colors.primary);
                    let cool_h = Hct::from_rgba(pal.analogous_cool).hue;
                    let warm_h = Hct::from_rgba(pal.analogous_warm).hue;
                    let peak_h = Hct::from_rgba(pal.peak_accent).hue;
                    assert!(
                        hue_diff(cool_h, ph.hue) >= 15.0,
                        "{name} dark={is_dark} cool"
                    );
                    assert!(
                        hue_diff(warm_h, ph.hue) >= 10.0,
                        "{name} dark={is_dark} warm"
                    );
                    assert!(
                        hue_diff(peak_h, ph.hue) >= 90.0,
                        "{name} dark={is_dark} peak"
                    );
                } else {
                    let pal = skin.accent_palette();
                    assert!(Hct::from_rgba(pal.analogous_cool).chroma < 8.0);
                    assert!(Hct::from_rgba(pal.analogous_warm).chroma < 8.0);
                    assert_eq!(pal.peak_accent, skin.monochrome_peak_color());
                }
            }
        }
        let dark_hc = Skin::builtin(BuiltinSkinId::HighContrast);
        let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let light = Skin::builtin(BuiltinSkinId::LightMinimal);
        assert_eq!(dark_hc.monochrome_peak_color(), dark_hc.colors.primary);
        assert_eq!(dark.monochrome_peak_color(), [255, 255, 255, 255]);
        assert!(relative_luminance(light.monochrome_peak_color()) < 0.03);
    }

    #[test]
    fn toolbar_button_tokens_provide_visible_pill_and_high_contrast_primary_action() {
        for id in BuiltinSkinId::ALL {
            let skin = Skin::builtin(id);
            let rest = skin.toolbar_chip_colors(false, false, false, false);
            assert!(
                rest.bg[3] > 0,
                "{id:?} normal chip must have visible translucent pill bg"
            );
            let active = skin.toolbar_chip_colors(true, false, false, false);
            assert!(active.bg[3] > 0);
            let primary = skin.toolbar_primary_action_colors(false, false);
            assert_eq!(
                primary.bg[3], 255,
                "{id:?} primary action must be solid accent"
            );
            assert!(
                contrast_ratio(primary.fg, primary.bg) >= 4.5,
                "{id:?} primary action contrast too low: {:.2}",
                contrast_ratio(primary.fg, primary.bg)
            );
        }
    }

    #[test]
    fn light_toolbar_label_and_controls_maintain_high_contrast() {
        let light = Skin::builtin(BuiltinSkinId::LightMinimal);
        let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let hc = Skin::builtin(BuiltinSkinId::HighContrast);

        // 浅色浮卡标签、未选中分段/芯片与幽灵按钮在亮底及最坏中灰玻璃合成底 `[191, 191, 191]` 下均需满足 WCAG >= 4.5:1。
        let worst_glass_bg = [191, 191, 191, 255];
        let label_fg = light.toolbar_label_foreground();
        let well_fg = light.toolbar_well_colors(false, false).fg;
        let ghost_fg = light.toolbar_ghost_button_colors(false, false).fg;
        for (name, fg) in [
            ("label_fg", label_fg),
            ("well_fg", well_fg),
            ("ghost_fg", ghost_fg),
        ] {
            let ratio = contrast_ratio(fg, worst_glass_bg);
            assert!(
                ratio >= 4.5,
                "light toolbar {name} {fg:?} vs glass bg contrast {ratio:.2} < 4.5"
            );
            let card_ratio = contrast_ratio(fg, light.colors.card);
            assert!(
                card_ratio >= 4.5,
                "light toolbar {name} {fg:?} vs card bg contrast {card_ratio:.2} < 4.5"
            );
        }

        // 深色与高对比浮卡标签同样需保持高可读。
        assert!(contrast_ratio(dark.toolbar_label_foreground(), dark.colors.card) >= 4.5);
        assert_eq!(hc.toolbar_label_foreground(), hc.colors.foreground);
    }

    #[test]
    fn adaptive_indicator_accent_and_track_guarantee_readability_on_black_and_white() {
        let dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let light = Skin::builtin(BuiltinSkinId::LightMinimal);
        let black = [0, 0, 0, 255];
        let white = [255, 255, 255, 255];

        for skin in [&dark, &light] {
            let on_black = skin.adaptive_indicator_accent(Some(0.0), 3.5);
            let on_white = skin.adaptive_indicator_accent(Some(1.0), 3.5);
            assert!(
                contrast_ratio(on_black, black) >= 3.5,
                "{}: on_black {:?} ratio {:.2}",
                skin.id,
                on_black,
                contrast_ratio(on_black, black)
            );
            assert!(
                contrast_ratio(on_white, white) >= 3.5,
                "{}: on_white {:?} ratio {:.2}",
                skin.id,
                on_white,
                contrast_ratio(on_white, white)
            );
            // 暗底应比亮底明显更亮（HCT Tone 自适应）
            assert!(
                Hct::from_rgba(on_black).tone > Hct::from_rgba(on_white).tone + 15.0,
                "{}: expected brighter accent on dark bg",
                skin.id
            );

            let track_dark = skin.adaptive_progress_track(Some(0.02));
            let track_light = skin.adaptive_progress_track(Some(0.90));
            assert!(track_dark[3] >= 64 && relative_luminance(track_dark) > 0.8);
            assert!(track_light[3] >= 54 && relative_luminance(track_light) < 0.2);

            let halo_bright = skin.adaptive_contrast_halo(white);
            let halo_dark = skin.adaptive_contrast_halo(black);
            assert!(relative_luminance(halo_bright) < 0.1);
            assert!(relative_luminance(halo_dark) > 0.9);
        }

        // average_luminance 校验
        let white_px = [255u8; 64];
        let black_px = [0u8, 0, 0, 255].repeat(16);
        assert!(average_luminance(&white_px).unwrap() > 0.99);
        assert!(average_luminance(&black_px).unwrap() < 0.01);

        // edge_luminance 区分外白内黑与外黑内白
        let (w, h) = (20u32, 20u32);
        let mut white_border = vec![0u8; (w * h * 4) as usize];
        let mut dark_border = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let on_edge = x < 3 || x >= w - 3 || y < 3 || y >= h - 3;
                let idx = ((y * w + x) * 4) as usize;
                let wb = if on_edge { 255 } else { 0 };
                let db = if on_edge { 0 } else { 255 };
                white_border[idx..idx + 4].copy_from_slice(&[wb, wb, wb, 255]);
                dark_border[idx..idx + 4].copy_from_slice(&[db, db, db, 255]);
            }
        }
        assert!(edge_luminance(&white_border, w, h).unwrap() > 0.85);
        assert!(average_luminance(&white_border).unwrap() < 0.65);
        assert!(edge_luminance(&dark_border, w, h).unwrap() < 0.15);

        // 低彩度淡紫白封面保留色相并柔和提纯彩度，纯灰仍返回 None
        let pale_lavender = [216u8, 200, 236, 255].repeat(64);
        let boosted = extract_cover_seed(&pale_lavender).expect("pale lavender seed");
        let boosted_hct = Hct::from_rgba(boosted);
        assert!(
            boosted_hct.chroma >= 34.0,
            "expected boosted chroma >= 34, got {:.2}",
            boosted_hct.chroma
        );
        let pure_gray = [120u8, 120, 120, 255].repeat(64);
        assert_eq!(extract_cover_seed(&pure_gray), None);

        // adaptive_vivid_indicator_accent / adaptive_progress_bed / cover_progress_track
        let mut muted_dark = Skin::builtin(BuiltinSkinId::DarkFrosted);
        muted_dark.colors.accent = [190, 185, 208, 255];
        let vivid_on_light = muted_dark.adaptive_vivid_indicator_accent(Some(0.88), 4.2);
        assert!(
            Hct::from_rgba(vivid_on_light).chroma >= 40.0,
            "expected vivid chroma >= 40, got {:.2}",
            Hct::from_rgba(vivid_on_light).chroma
        );
        assert!(contrast_ratio(vivid_on_light, [240, 240, 240, 255]) >= 3.8);
        assert!(muted_dark.adaptive_progress_bed(Some(0.10))[3] > 0);
        assert!(relative_luminance(muted_dark.adaptive_progress_bed(Some(0.10))) < 0.05);
        assert!(relative_luminance(muted_dark.adaptive_progress_bed(Some(0.80))) > 0.90);
        assert!(relative_luminance(muted_dark.cover_progress_track(Some(0.85))) < 0.1);
        assert!(relative_luminance(muted_dark.cover_progress_track(Some(0.10))) > 0.9);

        // edge_color 与 cover_edge_progress_color：外圈暗橙 + 内部纯白时提取暗橙，
        // 浅色皮肤遇暗橙封面边仍应输出亮色且避开橙色撞色。
        let mut dark_orange_border = vec![255u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                if x < 3 || x >= w - 3 || y < 3 || y >= h - 3 {
                    let idx = ((y * w + x) * 4) as usize;
                    dark_orange_border[idx..idx + 4].copy_from_slice(&[138, 62, 18, 255]);
                }
            }
        }
        let ec = edge_color(&dark_orange_border, w, h).expect("edge color");
        assert!(ec[0] > ec[2] + 80 && relative_luminance(ec) < 0.25);
        let mut light_orange = Skin::builtin(BuiltinSkinId::LightMinimal);
        light_orange.apply_accent_seed([234, 88, 12, 255]);
        let picked = light_orange
            .cover_edge_progress_color(Some(ec), edge_luminance(&dark_orange_border, w, h));
        assert!(
            relative_luminance(picked) > relative_luminance(ec) + 0.20,
            "expected bright edge progress on dark-orange border, got {picked:?} vs {ec:?}"
        );
        assert!(
            contrast_ratio(picked, ec) >= 3.2,
            "expected readable contrast on dark-orange border, got {:.2}",
            contrast_ratio(picked, ec)
        );
    }
}
