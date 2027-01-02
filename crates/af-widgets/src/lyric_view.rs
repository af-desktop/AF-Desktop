//! 丝滑歌词积木（零 Win32）：支持桌面多行景深模糊与任务栏紧凑双行 GPU 逐字滚动。

use std::f32::consts::PI;

use af_lyrics::{Document, Line};
use af_motion::{FrameRequest, MotionPolicy, Spring, SpringSpec};
use af_render::{
    Color, FontFamily, FontSystem, Frame, GlyphSprite, Rect, ShapedLine,
    TextAlign as RenderTextAlign, TextSpec, shape_line, shape_wrapped_lines,
};
use af_skin::{FontWeight, Skin, TypographyTokens};

use crate::marquee_text::TrackAlign;
use crate::{blend_rgb, scale_alpha};

const MAX_GLYPH_SCALE: f32 = 1.25;
const DESKTOP_TEXT_SCALE_GAIN: f32 = 1.5;
const DESKTOP_MIN_FONT_SIZE_DIP: f32 = 12.0;
const DESKTOP_MAX_FONT_SIZE_DIP: f32 = 28.0;
const DESKTOP_MIN_SECONDARY_SIZE_DIP: f32 = 9.0;
const TASKBAR_VERTICAL_BLEED_DIP: f32 = 6.0;
const TASKBAR_GLYPH_MAX_SCALE: f32 = 1.0;
const ACTIVE_SCALE: f32 = 1.10;
const NEAR_SCALE: f32 = 0.94;
const FAR_SCALE: f32 = 0.86;
const OVERFLOW_EPSILON_DIP: f32 = 0.5;
const MIN_WEIGHT: u16 = 100;
const MAX_WEIGHT: u16 = 900;
const TASKBAR_LEAVING_BLUR_DIP: f32 = 1.0;
const DEFAULT_TASKBAR_SCROLL_SPEC: SpringSpec = SpringSpec::new(165.0, 25.5, 1.0);
const DEFAULT_TASKBAR_HORIZONTAL_SPEC: SpringSpec = SpringSpec::new(140.0, 24.0, 1.0);
const MIN_WAKE_DELAY_MS: u32 = 16;
const MAX_WAKE_DELAY_MS: u32 = 60_000;
/// 桌面卡片滚轮自由浏览停滚后自动回弹延迟（秒）。
pub const BROWSE_RETURN_DELAY_SECS: f32 = 3.5;

/// 歌词逐字特效轴 1：高亮推进粒度。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LyricHighlightGranularity {
    #[default]
    Char,
    Word,
    Line,
}

/// 歌词逐字特效轴 2：扫字填充方式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LyricFillStyle {
    #[default]
    SharpSweep,
    SoftFeather,
    WordFade,
}

/// 歌词逐字特效轴 3：动态形变。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LyricMotionStyle {
    #[default]
    None,
    SpringLift,
    GentleScale,
}

/// 4 轴正交歌词特效组合配置（与现有 WGSL / `GlyphSprite` 管线直接对应）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LyricEffectConfig {
    pub granularity: LyricHighlightGranularity,
    pub fill: LyricFillStyle,
    pub motion: LyricMotionStyle,
    pub spring_lift_dip: f32,
    pub word_glow: bool,
    pub glow_radius_dip: f32,
    pub glow_strength: f32,
    pub unsung_defocus: bool,
    pub inactive_blur_dip: f32,
}

impl Default for LyricEffectConfig {
    fn default() -> Self {
        Self::from_preset(LyricWordEffectKind::Sweep)
    }
}

impl LyricEffectConfig {
    pub const fn from_preset(preset: LyricWordEffectKind) -> Self {
        let (granularity, fill, motion, word_glow, unsung_defocus) = match preset {
            LyricWordEffectKind::Sweep => (
                LyricHighlightGranularity::Char,
                LyricFillStyle::SharpSweep,
                LyricMotionStyle::None,
                false,
                false,
            ),
            LyricWordEffectKind::Feather => (
                LyricHighlightGranularity::Char,
                LyricFillStyle::SoftFeather,
                LyricMotionStyle::None,
                false,
                false,
            ),
            LyricWordEffectKind::SpringLift => (
                LyricHighlightGranularity::Char,
                LyricFillStyle::SharpSweep,
                LyricMotionStyle::SpringLift,
                false,
                false,
            ),
            LyricWordEffectKind::LuminousGlow => (
                LyricHighlightGranularity::Char,
                LyricFillStyle::SharpSweep,
                LyricMotionStyle::None,
                true,
                false,
            ),
            LyricWordEffectKind::FocusDepth => (
                LyricHighlightGranularity::Word,
                LyricFillStyle::WordFade,
                LyricMotionStyle::GentleScale,
                false,
                true,
            ),
        };
        Self {
            granularity,
            fill,
            motion,
            spring_lift_dip: 5.0,
            word_glow,
            glow_radius_dip: 23.0,
            glow_strength: 0.75,
            unsung_defocus,
            inactive_blur_dip: 1.9,
        }
    }
}

/// 逐字歌词视觉特效类型（同步支持桌面卡片与任务栏模式）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LyricWordEffectKind {
    #[default]
    Sweep,
    Feather,
    SpringLift,
    LuminousGlow,
    FocusDepth,
}

/// 桌面卡片可见歌词行命中测试结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LyricLineHit {
    pub index: usize,
    pub start_ms: u64,
    pub rect: Rect,
}

/// 按皮肤对比度或双色槽自定义配置解析 `(highlight, base, glow)` 歌词颜色。
pub fn resolve_lyric_colors(
    skin: &Skin,
    auto_color: bool,
    custom_hi: Option<Color>,
    custom_base: Option<Color>,
) -> (Color, Color, Color) {
    resolve_lyric_colors_on_bg(skin, None, auto_color, custom_hi, custom_base)
}

/// 同 `resolve_lyric_colors`，并支持传入真实合成底面亮度（如 `CoverBackdrop` 合成亮度）避免亮底纹冲灰文字。
pub fn resolve_lyric_colors_on_bg(
    skin: &Skin,
    bg_luminance: Option<f64>,
    auto_color: bool,
    custom_hi: Option<Color>,
    custom_base: Option<Color>,
) -> (Color, Color, Color) {
    if skin.high_contrast {
        let fg = skin.colors.foreground;
        return (fg, fg, fg);
    }
    if auto_color {
        let surface_lum = bg_luminance
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| af_skin::relative_luminance(skin.colors.surface));
        let target_contrast = if skin.is_dark && surface_lum > 0.10 {
            3.5
        } else {
            4.5
        };
        let hi = skin.adaptive_vivid_indicator_accent(Some(surface_lum), target_contrast);
        let base = if skin.is_dark && surface_lum > 0.12 {
            blend_rgb(skin.colors.muted_foreground, skin.colors.foreground, 0.35)
        } else {
            skin.colors.muted_foreground
        };
        let glow = skin.accent_palette_on_bg(Some(surface_lum)).bright;
        (hi, base, glow)
    } else {
        let hi = custom_hi.unwrap_or(skin.colors.accent);
        let base = custom_base.unwrap_or(skin.colors.muted_foreground);
        (hi, base, hi)
    }
}

/// 歌词视觉排版参数（全部为逻辑像素 DIP）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LyricStyle {
    pub font_size_dip: f32,
    pub translation_scale: f32,
    pub line_gap_dip: f32,
    pub translation_gap_dip: f32,
    pub horizontal_padding_dip: f32,
    pub weight: u16,
    pub translation_weight: u16,
    pub show_translation: bool,
    pub show_romanization: bool,
    pub word_by_word: bool,
    pub simplified: bool,
    pub word_effect: LyricWordEffectKind,
    pub effect: Option<LyricEffectConfig>,
    pub glow_radius_dip: f32,
    pub glow_strength: f32,
    pub spring_lift_dip: f32,
    pub inactive_blur_dip: f32,
    pub auto_color: bool,
    pub custom_highlight: Option<Color>,
    pub custom_base: Option<Color>,
    pub bg_luminance: Option<f64>,
}

impl LyricStyle {
    /// 返回当前生效的 4 轴歌词特效配置（显式 `effect` 优先，否则由 `word_effect` + 滑块派生）。
    pub fn resolved_effect(&self) -> LyricEffectConfig {
        let mut cfg = self
            .effect
            .unwrap_or_else(|| LyricEffectConfig::from_preset(self.word_effect));
        if self.effect.is_none() {
            cfg.glow_radius_dip = self.glow_radius_dip;
            cfg.glow_strength = self.glow_strength;
            cfg.spring_lift_dip = self.spring_lift_dip;
            cfg.inactive_blur_dip = self.inactive_blur_dip;
        }
        if !self.word_by_word {
            cfg.granularity = LyricHighlightGranularity::Line;
        }
        cfg
    }
}

impl Default for LyricStyle {
    fn default() -> Self {
        Self {
            font_size_dip: TypographyTokens::DEFAULT_LYRIC_DESKTOP_DIP,
            translation_scale: 0.72,
            line_gap_dip: 14.0,
            translation_gap_dip: 3.0,
            horizontal_padding_dip: 16.0,
            weight: FontWeight::Semibold.as_u16(),
            translation_weight: FontWeight::Regular.as_u16(),
            show_translation: true,
            show_romanization: false,
            word_by_word: true,
            simplified: false,
            word_effect: LyricWordEffectKind::Sweep,
            effect: None,
            glow_radius_dip: 23.0,
            glow_strength: 0.75,
            spring_lift_dip: 5.0,
            inactive_blur_dip: 1.9,
            auto_color: true,
            custom_highlight: None,
            custom_base: None,
            bg_luminance: None,
        }
    }
}

/// 任务栏紧凑双行 GPU 逐字歌词调优参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TaskbarLyricTune {
    pub max_visible_lines: u8,
    pub show_translation: bool,
    pub show_romanization: bool,
    pub word_by_word: bool,
    pub simplified: bool,
    pub align: TrackAlign,
    pub weight: u16,
    pub translation_weight: u16,
    pub scroll_stiffness: f32,
    pub scroll_damping: f32,
    pub line_gap_dip: Option<f32>,
    pub active_scale: f32,
    pub leaving_scale: f32,
    pub enable_depth_blur: bool,
    pub unsung_alpha: f32,
    pub word_lift_dip: f32,
    pub word_zoom: f32,
    pub word_glow_enabled: bool,
    pub tail_glow_ms: f32,
    pub horizontal_anchor_ratio: f32,
    pub horizontal_scroll_stiffness: f32,
    pub horizontal_scroll_damping: f32,
    pub word_effect: LyricWordEffectKind,
    pub effect: Option<LyricEffectConfig>,
    pub glow_radius_dip: f32,
    pub glow_strength: f32,
    pub spring_lift_dip: f32,
    pub inactive_blur_dip: f32,
    pub auto_color: bool,
    pub custom_highlight: Option<Color>,
    pub custom_base: Option<Color>,
    pub bg_luminance: Option<f64>,
}

impl TaskbarLyricTune {
    /// 返回当前生效的 4 轴歌词特效配置（显式 `effect` 优先，否则由 `word_effect` + 滑块派生）。
    pub fn resolved_effect(&self) -> LyricEffectConfig {
        let mut cfg = self
            .effect
            .unwrap_or_else(|| LyricEffectConfig::from_preset(self.word_effect));
        if self.effect.is_none() {
            cfg.glow_radius_dip = self.glow_radius_dip;
            cfg.glow_strength = self.glow_strength;
            cfg.spring_lift_dip = self.spring_lift_dip;
            cfg.inactive_blur_dip = self.inactive_blur_dip;
        }
        if !self.word_by_word {
            cfg.granularity = LyricHighlightGranularity::Line;
        }
        cfg
    }
}

impl Default for TaskbarLyricTune {
    fn default() -> Self {
        Self {
            max_visible_lines: 2,
            show_translation: true,
            show_romanization: true,
            word_by_word: true,
            simplified: false,
            align: TrackAlign::Left,
            weight: FontWeight::Semibold.as_u16(),
            translation_weight: FontWeight::Regular.as_u16(),
            scroll_stiffness: 165.0,
            scroll_damping: 25.5,
            line_gap_dip: None,
            active_scale: 1.0,
            leaving_scale: 0.97,
            enable_depth_blur: false,
            unsung_alpha: 0.32,
            word_lift_dip: -1.0,
            word_zoom: 1.02,
            word_glow_enabled: true,
            tail_glow_ms: 280.0,
            horizontal_anchor_ratio: 0.65,
            horizontal_scroll_stiffness: 140.0,
            horizontal_scroll_damping: 24.0,
            word_effect: LyricWordEffectKind::Sweep,
            effect: None,
            glow_radius_dip: 23.0,
            glow_strength: 0.75,
            spring_lift_dip: 5.0,
            inactive_blur_dip: 1.9,
            auto_color: true,
            custom_highlight: None,
            custom_base: None,
            bg_luminance: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum LyricMode {
    Desktop,
    Taskbar(TaskbarLyricTune),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TaskbarShapeKey {
    font_key: String,
    primary_size_quarter_dip: u32,
    secondary_size_quarter_dip: u32,
    weight: u16,
    translation_weight: u16,
    show_translation: bool,
    show_romanization: bool,
    max_visible_lines: u8,
}

impl TaskbarShapeKey {
    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        font_family: FontFamily<'_>,
        primary_size_quarter_dip: u32,
        secondary_size_quarter_dip: u32,
        weight: u16,
        translation_weight: u16,
        show_translation: bool,
        show_romanization: bool,
        max_visible_lines: u8,
    ) -> bool {
        font_family_matches_key(&self.font_key, font_family)
            && self.primary_size_quarter_dip == primary_size_quarter_dip
            && self.secondary_size_quarter_dip == secondary_size_quarter_dip
            && self.weight == weight
            && self.translation_weight == translation_weight
            && self.show_translation == show_translation
            && self.show_romanization == show_romanization
            && self.max_visible_lines == max_visible_lines
    }
}

#[derive(Clone, Debug)]
struct TaskbarTextRun {
    text: String,
    bounds: Rect,
    size_dip: f32,
    line_height_dip: f32,
    color: Color,
    weight: u16,
    family: String,
    align: RenderTextAlign,
}

#[derive(Clone, Copy, Debug)]
struct TaskbarRowMetrics {
    content_top: f32,
    usable_h: f32,
    primary_lh: f32,
    secondary_lh: f32,
    effective_gap: f32,
    fits_two_rows: bool,
    secondary_ratio: f32,
    row1_y: f32,
    row2_y: f32,
    above_y: f32,
    below_y: f32,
}

#[derive(Clone, Copy)]
struct TaskbarEmitCtx<'a> {
    tune: TaskbarLyricTune,
    bounds: Rect,
    inner_x: f32,
    inner_w: f32,
    primary_size: f32,
    secondary_size: f32,
    weight: u16,
    translation_weight: u16,
    max_visible_lines: u8,
    run_family: &'a str,
    metrics: TaskbarRowMetrics,
    unsung_alpha: f32,
    rolling_two_line: bool,
}

#[derive(Clone, Copy)]
struct WordEffectEmitParams {
    effect: LyricEffectConfig,
    is_taskbar: bool,
    is_dark: bool,
    high_contrast: bool,
    glow_allowed: bool,
    policy: MotionPolicy,
    highlight_rgb: Color,
    base_rgb: Color,
    glow_rgb: Color,
    core_rgb: Color,
    base_alpha_factor: f32,
    body_max_scale: f32,
}

/// 媒体栏第二行歌词中性半透文字色（不跟随高饱和强调色；亮底纹上略抬升不透明度）。
fn taskbar_secondary_lyric_color(skin: &Skin, bg_luminance: Option<f64>) -> Color {
    if skin.high_contrast {
        skin.colors.foreground
    } else if skin.is_dark {
        let alpha = if bg_luminance.is_some_and(|lum| lum.is_finite() && lum > 0.12) {
            0.78
        } else {
            0.68
        };
        scale_alpha(skin.colors.foreground, alpha)
    } else {
        scale_alpha(skin.colors.foreground, 0.66)
    }
}

fn sanitize_unsung_alpha(unsung_alpha: f32, high_contrast: bool) -> f32 {
    let mut alpha = if unsung_alpha.is_finite() {
        unsung_alpha.clamp(0.1, 0.95)
    } else {
        0.32
    };
    if high_contrast {
        alpha = alpha.max(0.55);
    }
    alpha
}

#[derive(Clone, Debug)]
struct WordSpan {
    byte_start: usize,
    byte_end: usize,
    start_ms: f64,
    end_ms: f64,
}

struct LineAnim {
    y: Spring,
    scale: Spring,
    opacity: Spring,
    blur: Spring,
    glow: Spring,
    focus: Spring,
    primary: Vec<ShapedLine>,
    translation: Vec<ShapedLine>,
    romanization: Vec<ShapedLine>,
    secondary_shaped: Option<ShapedLine>,
    paired_secondary: Option<String>,
    word_spans: Vec<WordSpan>,
    height_dip: f32,
    last_scroll_x: f32,
}

impl LineAnim {
    fn new(policy: MotionPolicy) -> Self {
        Self {
            y: Spring::with_policy(SpringSpec::lyric_scroll(), 0.0, 0.0, policy),
            scale: Spring::with_policy(SpringSpec::lyric_focus(), NEAR_SCALE, NEAR_SCALE, policy),
            opacity: Spring::with_policy(SpringSpec::lyric_focus(), 0.0, 0.0, policy),
            blur: Spring::with_policy(SpringSpec::lyric_scroll(), 2.0, 2.0, policy),
            glow: Spring::with_policy(SpringSpec::lyric_focus(), 0.0, 0.0, policy),
            focus: Spring::with_policy(SpringSpec::lyric_focus(), 0.0, 0.0, policy),
            primary: Vec::new(),
            translation: Vec::new(),
            romanization: Vec::new(),
            secondary_shaped: None,
            paired_secondary: None,
            word_spans: Vec::new(),
            height_dip: 24.0,
            last_scroll_x: 0.0,
        }
    }

    fn set_policy(&mut self, policy: MotionPolicy) {
        self.y.policy = policy;
        self.scale.policy = policy;
        self.opacity.policy = policy;
        self.blur.policy = policy;
        self.glow.policy = policy;
        self.focus.policy = policy;
        if policy == MotionPolicy::Reduced {
            self.y.snap_to(self.y.target);
            self.scale.snap_to(self.scale.target);
            self.opacity.snap_to(self.opacity.target);
            self.blur.snap_to(self.blur.target);
            self.glow.snap_to(self.glow.target);
            self.focus.snap_to(self.focus.target);
        }
    }

    fn snap_all(&mut self, y: f32, scale: f32, opacity: f32, blur: f32, glow: f32, focus: f32) {
        self.y.snap_to(y);
        self.scale.snap_to(scale);
        self.opacity.snap_to(opacity);
        self.blur.snap_to(blur);
        self.glow.snap_to(glow);
        self.focus.snap_to(focus);
    }

    fn step(&mut self, dt_s: f32) {
        self.y.step(dt_s);
        self.scale.step(dt_s);
        self.opacity.step(dt_s);
        self.blur.step(dt_s);
        self.glow.step(dt_s);
        self.focus.step(dt_s);
    }

    fn is_settled(&self) -> bool {
        self.y.is_settled()
            && self.scale.is_settled()
            && self.opacity.is_settled()
            && self.blur.is_settled()
            && self.glow.is_settled()
            && self.focus.is_settled()
    }
}

/// 可复用歌词渲染积木：持有文档、塑形缓存、每行弹簧与当帧精灵/文字运行列表。
pub struct LyricView {
    mode: LyricMode,
    style: LyricStyle,
    policy: MotionPolicy,
    raw_document: Option<Document>,
    document: Option<Document>,
    status_text: String,
    status_lines: Vec<ShapedLine>,
    lines: Vec<LineAnim>,
    shaped_width_px: u32,
    shaped_desktop_size_quarter_dip: u32,
    shaped_font_key: String,
    taskbar_shape_key: Option<TaskbarShapeKey>,
    initialized_positions: bool,
    last_active: Option<usize>,
    horizontal_scroll: Spring,
    browse_offset_y: Spring,
    browse_target_y: f32,
    browse_active: bool,
    browse_idle_secs: f32,
    hovered_line: Option<usize>,
    rendered_line_rects: Vec<LyricLineHit>,
    bounds: Rect,
    target_ys: Vec<f32>,
    sprites: Vec<GlyphSprite>,
    text_runs: Vec<TaskbarTextRun>,
    next_wake_delay_ms: Option<u32>,
}

impl Default for LyricView {
    fn default() -> Self {
        Self::new(LyricStyle::default())
    }
}

impl LyricView {
    pub fn new(style: LyricStyle) -> Self {
        Self {
            mode: LyricMode::Desktop,
            style,
            policy: MotionPolicy::Standard,
            raw_document: None,
            document: None,
            status_text: String::new(),
            status_lines: Vec::new(),
            lines: Vec::new(),
            shaped_width_px: 0,
            shaped_desktop_size_quarter_dip: 0,
            shaped_font_key: String::new(),
            taskbar_shape_key: None,
            initialized_positions: false,
            last_active: None,
            horizontal_scroll: Spring::with_policy(
                DEFAULT_TASKBAR_HORIZONTAL_SPEC,
                0.0,
                0.0,
                MotionPolicy::Standard,
            ),
            browse_offset_y: Spring::with_policy(
                SpringSpec::lyric_scroll(),
                0.0,
                0.0,
                MotionPolicy::Standard,
            ),
            browse_target_y: 0.0,
            browse_active: false,
            browse_idle_secs: 0.0,
            hovered_line: None,
            rendered_line_rects: Vec::new(),
            bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
            target_ys: Vec::new(),
            sprites: Vec::new(),
            text_runs: Vec::new(),
            next_wake_delay_ms: None,
        }
    }

    fn effective_simplified(&self) -> bool {
        match self.mode {
            LyricMode::Desktop => self.style.simplified,
            LyricMode::Taskbar(tune) => tune.simplified,
        }
    }

    fn materialize_document(raw: &Document, simplified: bool) -> Document {
        if simplified {
            af_lyrics::simplified::simplify_document(raw)
        } else {
            raw.clone()
        }
    }

    fn shrink_retained_buffers(&mut self) {
        if self.lines.capacity() > self.lines.len().saturating_mul(2).max(32) {
            self.lines.shrink_to_fit();
        }
        if self.target_ys.capacity() > self.target_ys.len().saturating_mul(2).max(32) {
            self.target_ys.shrink_to_fit();
        }
        if self.sprites.capacity() > 256 && self.sprites.len() <= 256 {
            self.sprites.shrink_to(256);
        }
        if self.text_runs.capacity() > 16 && self.text_runs.len() <= 16 {
            self.text_runs.shrink_to(16);
        }
        if self.rendered_line_rects.capacity() > 64 && self.rendered_line_rects.len() <= 64 {
            self.rendered_line_rects.shrink_to(64);
        }
    }

    fn clear_browse_and_hover(&mut self) {
        self.browse_offset_y.snap_to(0.0);
        self.browse_target_y = 0.0;
        self.browse_active = false;
        self.browse_idle_secs = 0.0;
        self.hovered_line = None;
        self.rendered_line_rects.clear();
    }

    fn desktop_browse_bounds(&self) -> (f32, f32) {
        if self.target_ys.is_empty() {
            return (0.0, 0.0);
        }
        let active_idx = self.last_active.unwrap_or(0).min(self.target_ys.len() - 1);
        let center_y = self.target_ys[active_idx];
        let first_y = self.target_ys[0];
        let last_y = *self.target_ys.last().unwrap_or(&center_y);
        let min_offset = (center_y - last_y).min(0.0);
        let max_offset = (center_y - first_y).max(0.0);
        (min_offset, max_offset)
    }

    /// 返回当前是否已加载至少一行歌词。
    pub fn has_lines(&self) -> bool {
        self.document.as_ref().is_some_and(|d| !d.lines.is_empty())
    }

    /// 返回桌面卡片当前是否处于用户自由滚轮浏览态。
    pub fn is_browsing(&self) -> bool {
        self.browse_active
    }

    /// 桌面卡片鼠标滚轮自由浏览全曲歌词（`delta_dip` 为纵向偏移增量，首末行钳制至视觉中心）。
    pub fn scroll_desktop(&mut self, delta_dip: f32) {
        if !delta_dip.is_finite() || !self.has_lines() || self.target_ys.is_empty() {
            return;
        }
        let (min_offset, max_offset) = self.desktop_browse_bounds();
        self.browse_target_y = (self.browse_target_y + delta_dip).clamp(min_offset, max_offset);
        self.browse_active = true;
        self.browse_idle_secs = 0.0;
        for line in &mut self.lines {
            line.blur.snap_to(0.0);
        }
        if self.policy == MotionPolicy::Reduced {
            self.browse_offset_y.snap_to(self.browse_target_y);
        } else {
            self.browse_offset_y.set_target(self.browse_target_y);
        }
    }

    /// 主动退出浏览态并平滑回弹到当前活跃歌词行。
    pub fn reset_browse(&mut self) {
        self.browse_active = false;
        self.browse_target_y = 0.0;
        self.browse_idle_secs = 0.0;
        if self.policy == MotionPolicy::Reduced {
            self.browse_offset_y.snap_to(0.0);
        } else {
            self.browse_offset_y.set_target(0.0);
        }
    }

    /// 设置当前鼠标悬停的歌词行索引（越界时自动归一化为 `None`）。
    pub fn set_hovered_line(&mut self, index: Option<usize>) {
        self.hovered_line = index.filter(|&i| i < self.lines.len());
    }

    /// 命中测试桌面卡片内的可见歌词行（点坐标落在 `bounds` 外时恒返回 `None`）。
    pub fn hit_test_line(&self, point_dip: [f32; 2]) -> Option<LyricLineHit> {
        if !point_dip[0].is_finite()
            || !point_dip[1].is_finite()
            || !rect_contains(self.bounds, point_dip)
        {
            return None;
        }
        self.rendered_line_rects
            .iter()
            .copied()
            .find(|hit| rect_contains(hit.rect, point_dip))
    }

    /// 返回当前悬停歌词行裁剪至 `bounds` 后的矩形（供宿主绘制统一分块 Hover 底板）。
    pub fn hovered_line_rect(&self) -> Option<Rect> {
        let idx = self.hovered_line?;
        let hit = self.rendered_line_rects.iter().find(|h| h.index == idx)?;
        intersect_rect(hit.rect, self.bounds)
    }

    fn rebuild_document_from_raw(&mut self) {
        self.shaped_width_px = 0;
        self.shaped_desktop_size_quarter_dip = 0;
        self.taskbar_shape_key = None;
        self.status_lines.clear();
        let Some(raw) = &self.raw_document else {
            self.document = None;
            self.lines.clear();
            self.target_ys.clear();
            self.initialized_positions = false;
            self.last_active = None;
            self.horizontal_scroll.snap_to(0.0);
            self.clear_browse_and_hover();
            self.shrink_retained_buffers();
            return;
        };
        let doc = Self::materialize_document(raw, self.effective_simplified());
        if self.lines.len() == doc.lines.len() {
            for (anim, line) in self.lines.iter_mut().zip(&doc.lines) {
                anim.primary.clear();
                anim.translation.clear();
                anim.romanization.clear();
                anim.secondary_shaped = None;
                anim.paired_secondary = None;
                anim.word_spans = build_word_spans(line);
            }
        } else {
            self.lines = doc
                .lines
                .iter()
                .map(|line| {
                    let mut anim = LineAnim::new(self.policy);
                    anim.word_spans = build_word_spans(line);
                    anim
                })
                .collect();
            self.target_ys.clear();
            self.initialized_positions = false;
            self.last_active = None;
            self.horizontal_scroll.snap_to(0.0);
            self.clear_browse_and_hover();
        }
        self.document = Some(doc);
        self.shrink_retained_buffers();
    }

    /// 更新桌面模式排版样式；参数变化时仅失效塑形缓存，繁简开关切换时按原始文档无损重建。
    pub fn set_style(&mut self, style: LyricStyle) {
        if self.style == style {
            return;
        }
        let simplified_changed = self.style.simplified != style.simplified;
        self.style = style;
        self.shaped_width_px = 0;
        self.shaped_desktop_size_quarter_dip = 0;
        self.status_lines.clear();
        if matches!(self.mode, LyricMode::Desktop) && simplified_changed {
            self.rebuild_document_from_raw();
        }
    }

    /// 返回当前处于 `FrameRequest::Idle` 时距离下一次歌词行/字切换的建议唤醒延迟（毫秒）。
    pub fn next_wake_delay_ms(&self) -> Option<u32> {
        self.next_wake_delay_ms
    }

    /// 返回当前活动歌词主行与副行（若处于双行模式）的真实排版宽度（DIP，不含外部内边距）。
    pub fn active_content_width_dip(&self) -> f32 {
        let has_lines = self.document.as_ref().is_some_and(|d| !d.lines.is_empty());
        if !has_lines {
            return self
                .status_lines
                .iter()
                .map(|s| sanitize_width_dip(s.width_dip))
                .fold(0.0, f32::max);
        }
        let Some(active_idx) = self.last_active else {
            return 0.0;
        };
        let Some(active) = self.lines.get(active_idx) else {
            return 0.0;
        };
        match self.mode {
            LyricMode::Taskbar(tune) => {
                let active_scale = if tune.active_scale.is_finite() {
                    tune.active_scale.clamp(0.5, MAX_GLYPH_SCALE)
                } else {
                    1.0
                };
                let primary_w = active
                    .primary
                    .iter()
                    .map(|s| sanitize_width_dip(s.width_dip * active_scale))
                    .fold(0.0, f32::max);
                let secondary_w = if tune.max_visible_lines.clamp(1, 2) >= 2 {
                    if active
                        .paired_secondary
                        .as_deref()
                        .is_some_and(|s| !s.is_empty())
                    {
                        active
                            .translation
                            .iter()
                            .map(|s| sanitize_width_dip(s.width_dip))
                            .fold(0.0, f32::max)
                    } else if self.lines.len() >= 2
                        && let Some(next) = self.lines.get(active_idx + 1)
                    {
                        next.secondary_shaped
                            .as_ref()
                            .or_else(|| next.primary.first())
                            .map_or(0.0, |s| sanitize_width_dip(s.width_dip))
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                primary_w.max(secondary_w)
            }
            LyricMode::Desktop => active
                .primary
                .iter()
                .chain(&active.translation)
                .chain(&active.romanization)
                .map(|s| sanitize_width_dip(s.width_dip))
                .fold(0.0, f32::max),
        }
    }

    /// 创建任务栏紧凑双行 GPU 逐字歌词视图。
    pub fn new_taskbar(tune: TaskbarLyricTune) -> Self {
        let mut view = Self::new(LyricStyle::default());
        view.mode = LyricMode::Taskbar(tune);
        view.horizontal_scroll = Spring::with_policy(
            sanitize_spring_spec(
                tune.horizontal_scroll_stiffness,
                tune.horizontal_scroll_damping,
                DEFAULT_TASKBAR_HORIZONTAL_SPEC,
            ),
            0.0,
            0.0,
            view.policy,
        );
        view
    }

    /// 更新任务栏调优参数；参数变化时仅失效塑形缓存，不无故重置行弹簧位置。
    pub fn set_taskbar_tune(&mut self, tune: TaskbarLyricTune) {
        let prev_simplified = self.effective_simplified();
        let (was_desktop, changed) = match self.mode {
            LyricMode::Desktop => (true, true),
            LyricMode::Taskbar(prev) => (false, prev != tune),
        };
        self.mode = LyricMode::Taskbar(tune);
        self.horizontal_scroll.spec = sanitize_spring_spec(
            tune.horizontal_scroll_stiffness,
            tune.horizontal_scroll_damping,
            DEFAULT_TASKBAR_HORIZONTAL_SPEC,
        );
        if changed {
            self.taskbar_shape_key = None;
            self.status_lines.clear();
        }
        if prev_simplified != self.effective_simplified() {
            self.rebuild_document_from_raw();
        }
        if was_desktop {
            self.initialized_positions = false;
            self.last_active = None;
            self.horizontal_scroll.snap_to(0.0);
            self.clear_browse_and_hover();
        }
    }

    pub fn set_policy(&mut self, policy: MotionPolicy) {
        if self.policy == policy {
            return;
        }
        self.policy = policy;
        for line in &mut self.lines {
            line.set_policy(policy);
        }
        self.horizontal_scroll.policy = policy;
        self.browse_offset_y.policy = policy;
        if policy == MotionPolicy::Reduced {
            self.horizontal_scroll
                .snap_to(self.horizontal_scroll.target);
            self.browse_offset_y.snap_to(self.browse_offset_y.target);
        }
    }

    /// 切换歌词文档或状态提示（切歌/加载中/纯音乐时调用）。
    pub fn set_document(&mut self, document: Option<Document>, status_text: impl Into<String>) {
        self.next_wake_delay_ms = None;
        let status_text = status_text.into();
        let same_doc = self.raw_document == document;
        if same_doc && self.status_text == status_text {
            return;
        }
        self.status_text = status_text;
        self.status_lines.clear();
        if !same_doc {
            let simplified = self.effective_simplified();
            let materialized = document
                .as_ref()
                .map(|raw| Self::materialize_document(raw, simplified));
            self.raw_document = document;
            self.document = materialized;
            self.lines.clear();
            self.target_ys.clear();
            self.shaped_width_px = 0;
            self.shaped_desktop_size_quarter_dip = 0;
            self.taskbar_shape_key = None;
            self.initialized_positions = false;
            self.last_active = None;
            self.horizontal_scroll.snap_to(0.0);
            self.clear_browse_and_hover();
            if let Some(doc) = &self.document {
                self.lines = doc
                    .lines
                    .iter()
                    .map(|line| {
                        let mut anim = LineAnim::new(self.policy);
                        anim.word_spans = build_word_spans(line);
                        anim
                    })
                    .collect();
            }
            self.shrink_retained_buffers();
        }
    }

    /// 推进一帧动画并生成当前帧的精灵/文字命令；静止且无需逐帧驱动时返回 `FrameRequest::Idle`（播放态可通过 `next_wake_delay_ms()` 获取下次唤醒延迟）。
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        fonts: &mut FontSystem,
        skin: &Skin,
        bounds: Rect,
        playback_ms: f64,
        is_playing: bool,
        dt_s: f32,
        font_family: FontFamily<'_>,
    ) -> FrameRequest {
        self.next_wake_delay_ms = None;
        self.bounds = bounds;
        self.sprites.clear();
        self.text_runs.clear();
        self.rendered_line_rects.clear();

        match self.mode {
            LyricMode::Desktop => self.update_desktop(
                fonts,
                skin,
                bounds,
                playback_ms,
                is_playing,
                dt_s,
                font_family,
            ),
            LyricMode::Taskbar(tune) => self.update_taskbar(
                tune,
                fonts,
                skin,
                bounds,
                playback_ms,
                is_playing,
                dt_s,
                font_family,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn update_desktop(
        &mut self,
        fonts: &mut FontSystem,
        skin: &Skin,
        bounds: Rect,
        playback_ms: f64,
        is_playing: bool,
        dt_s: f32,
        font_family: FontFamily<'_>,
    ) -> FrameRequest {
        let inner_w = (bounds.w - self.style.horizontal_padding_dip * 2.0).max(40.0);
        // 留出放大余量，防止当前行 1.1x 放大后左右贴边裁剪。
        let wrap_w = (inner_w / ACTIVE_SCALE).max(40.0);
        let width_key = wrap_w.round() as u32;
        let main_size = resolve_desktop_font_size_dip(self.style.font_size_dip, skin);
        let size_key = size_quarter_dip(main_size);
        let (line_gap_dip, trans_gap_dip) = desktop_gaps(self.style, main_size);

        let has_lines = self.document.as_ref().is_some_and(|d| !d.lines.is_empty());
        if !has_lines {
            self.ensure_status_shaped(fonts, main_size, wrap_w, width_key, size_key, font_family);
            self.emit_status_sprites(skin, bounds);
            return FrameRequest::Idle;
        }

        if self.shaped_width_px != width_key
            || self.shaped_desktop_size_quarter_dip != size_key
            || !font_family_matches_key(&self.shaped_font_key, font_family)
        {
            self.reshape_all(fonts, main_size, trans_gap_dip, wrap_w, font_family);
            self.shaped_width_px = width_key;
            self.shaped_desktop_size_quarter_dip = size_key;
            self.shaped_font_key = font_family_key(font_family);
        }

        let Some(active_idx) = self
            .document
            .as_ref()
            .filter(|d| !d.lines.is_empty())
            .map(|d| active_line_index(&d.lines, playback_ms))
        else {
            return FrameRequest::Idle;
        };
        let dt = if dt_s.is_finite() && dt_s > 0.0 {
            dt_s
        } else {
            0.0
        };
        let mut browse_just_returned = false;
        if self.browse_active {
            self.browse_idle_secs += dt;
            if self.browse_idle_secs >= BROWSE_RETURN_DELAY_SECS {
                self.browse_active = false;
                self.browse_target_y = 0.0;
                self.browse_idle_secs = 0.0;
                browse_just_returned = true;
            }
        }

        self.fill_target_ys(active_idx, bounds, line_gap_dip);
        self.last_active = Some(active_idx);
        if self.browse_active {
            let (min_offset, max_offset) = self.desktop_browse_bounds();
            self.browse_target_y = self.browse_target_y.clamp(min_offset, max_offset);
        }

        let snap_all = !self.initialized_positions || self.policy == MotionPolicy::Reduced;
        if snap_all {
            self.browse_offset_y.snap_to(self.browse_target_y);
        } else {
            self.browse_offset_y.set_target(self.browse_target_y);
            let browse_dt = if browse_just_returned {
                dt.min(1.0 / 60.0)
            } else {
                dt
            };
            self.browse_offset_y.step(browse_dt);
        }

        let base_blur = if self.style.inactive_blur_dip.is_finite() {
            self.style.inactive_blur_dip.clamp(0.0, 4.0)
        } else {
            1.9
        };

        for (i, (line, &target_y)) in self.lines.iter_mut().zip(&self.target_ys).enumerate() {
            let delta = i as isize - active_idx as isize;
            let dist = delta.unsigned_abs();
            let (target_scale, mut target_opacity, target_glow): (f32, f32, f32) = match dist {
                0 => (ACTIVE_SCALE, 1.0, 1.0),
                1 => (NEAR_SCALE, 0.62, 0.0),
                2 => (FAR_SCALE, 0.44, 0.0),
                _ => (FAR_SCALE, 0.34, 0.0),
            };
            if self.browse_active && dist > 0 {
                target_opacity = target_opacity.max(0.82);
            }
            let mut target_blur = if base_blur <= 0.01 || dist == 0 || self.browse_active {
                0.0
            } else {
                match dist {
                    1 => base_blur * 0.72,
                    2 => base_blur * 1.15,
                    _ => base_blur * 1.5,
                }
            };
            if self.hovered_line == Some(i) {
                target_blur = 0.0;
                target_opacity = 1.0;
            }
            let target_focus = if dist == 0 { 1.0 } else { 0.0 };
            if snap_all {
                line.snap_all(
                    target_y,
                    target_scale,
                    target_opacity,
                    target_blur,
                    target_glow,
                    target_focus,
                );
            } else {
                // 根据距当前行的距离微调刚度，产生丝滑的液态波浪跟随感。
                let stagger = (dist.min(4) as f32) * 14.0;
                line.y.spec = SpringSpec::new(
                    (SpringSpec::lyric_scroll().stiffness - stagger).max(85.0),
                    SpringSpec::lyric_scroll().damping,
                    1.0,
                );
                line.y.set_target(target_y);
                line.scale.set_target(target_scale);
                line.opacity.set_target(target_opacity);
                if self.browse_active {
                    line.blur.snap_to(0.0);
                } else {
                    line.blur.set_target(target_blur);
                }
                line.glow.set_target(target_glow);
                line.focus.set_target(target_focus);
                line.step(dt);
            }
        }
        self.initialized_positions = true;

        self.emit_lyric_sprites(
            skin,
            bounds,
            playback_ms,
            active_idx,
            line_gap_dip,
            trans_gap_dip,
        );

        let vis_top = bounds.y - 48.0;
        let vis_bot = bounds.y + bounds.h + 48.0;
        let cur_browse = self.browse_offset_y.value;
        let tgt_browse = self.browse_target_y;
        let lines_settled = self.lines.iter().zip(&self.target_ys).all(|(l, &ty)| {
            let half_h = l.height_dip * ACTIVE_SCALE * 0.5;
            let cur_y = l.y.value + cur_browse;
            let tgt_y = ty + tgt_browse;
            let cur_vis = cur_y + half_h >= vis_top && cur_y - half_h <= vis_bot;
            let tgt_vis = tgt_y + half_h >= vis_top && tgt_y - half_h <= vis_bot;
            (!cur_vis && !tgt_vis) || l.is_settled()
        });
        let all_settled = lines_settled && self.browse_offset_y.is_settled();
        if !all_settled {
            return FrameRequest::Continue;
        }
        let browse_wake_ms = if self.browse_active {
            let rem_ms =
                ((BROWSE_RETURN_DELAY_SECS - self.browse_idle_secs).max(0.0) * 1000.0).ceil();
            Some(rem_ms.clamp(MIN_WAKE_DELAY_MS as f32, MAX_WAKE_DELAY_MS as f32) as u32)
        } else {
            None
        };
        if !is_playing {
            self.next_wake_delay_ms = browse_wake_ms;
            return FrameRequest::Idle;
        }
        let effect_cfg = self.style.resolved_effect();
        let word_sweep_active = has_active_word_sweep(
            &self.lines[active_idx].word_spans,
            playback_ms,
            self.policy,
            effect_cfg.granularity != LyricHighlightGranularity::Line,
        );
        if word_sweep_active {
            FrameRequest::Continue
        } else {
            let word_first_start_ms = (self.policy != MotionPolicy::Reduced
                && effect_cfg.granularity != LyricHighlightGranularity::Line)
                .then(|| first_word_start_ms(&self.lines[active_idx].word_spans))
                .flatten();
            let lyric_wake_ms = self.document.as_ref().and_then(|doc| {
                compute_next_wake_delay_ms(
                    &doc.lines,
                    active_idx,
                    playback_ms,
                    word_first_start_ms,
                    None,
                )
            });
            self.next_wake_delay_ms = match (lyric_wake_ms, browse_wake_ms) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            FrameRequest::Idle
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn update_taskbar(
        &mut self,
        tune: TaskbarLyricTune,
        fonts: &mut FontSystem,
        skin: &Skin,
        bounds: Rect,
        playback_ms: f64,
        is_playing: bool,
        dt_s: f32,
        font_family: FontFamily<'_>,
    ) -> FrameRequest {
        if !bounds.w.is_finite() || !bounds.h.is_finite() || bounds.w <= 0.0 || bounds.h <= 0.0 {
            self.horizontal_scroll.snap_to(0.0);
            return FrameRequest::Idle;
        }

        let weight = tune.weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
        let translation_weight = tune.translation_weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
        let max_visible_lines = tune.max_visible_lines.clamp(1, 2);
        let gap = tune
            .line_gap_dip
            .filter(|v| v.is_finite())
            .unwrap_or(skin.spacing.xxs_dip)
            .max(0.0);
        let (primary_size, secondary_size) = clamp_taskbar_lyric_sizes(
            bounds.h,
            skin.typography.taskbar_primary_dip,
            skin.typography.taskbar_secondary_dip,
            max_visible_lines,
            gap,
        );
        let inner_pad = skin.spacing.xs_dip.max(0.0).min(bounds.w * 0.08);
        let inner_x = bounds.x + inner_pad;
        let inner_w = (bounds.w - inner_pad * 2.0).max(0.0);

        let primary_size_quarter_dip = size_quarter_dip(primary_size);
        let secondary_size_quarter_dip = size_quarter_dip(secondary_size);
        let shape_key_matches = self.taskbar_shape_key.as_ref().is_some_and(|key| {
            key.matches(
                font_family,
                primary_size_quarter_dip,
                secondary_size_quarter_dip,
                weight,
                translation_weight,
                tune.show_translation,
                tune.show_romanization,
                max_visible_lines,
            )
        });
        let run_family = resolve_run_family(font_family, skin);
        let unsung_alpha = sanitize_unsung_alpha(tune.unsung_alpha, skin.high_contrast);

        let has_lines = self.document.as_ref().is_some_and(|d| !d.lines.is_empty());
        if !has_lines {
            self.horizontal_scroll.snap_to(0.0);
            let trimmed = self.status_text.trim();
            if trimmed.is_empty() || inner_w <= 0.0 {
                return FrameRequest::Idle;
            }
            if self.status_lines.is_empty() || !shape_key_matches {
                self.status_lines = vec![shape_line(
                    fonts,
                    trimmed,
                    primary_size,
                    translation_weight,
                    font_family,
                )];
                self.taskbar_shape_key = Some(TaskbarShapeKey {
                    font_key: font_family_key(font_family),
                    primary_size_quarter_dip,
                    secondary_size_quarter_dip,
                    weight,
                    translation_weight,
                    show_translation: tune.show_translation,
                    show_romanization: tune.show_romanization,
                    max_visible_lines,
                });
            }
            let shaped_h = self
                .status_lines
                .first()
                .map_or(primary_size * 1.3, |s| s.height_dip);
            let status_metrics = compute_taskbar_row_metrics(
                bounds,
                primary_size,
                secondary_size,
                gap,
                shaped_h,
                secondary_size * 1.3,
                tune,
                MotionPolicy::Reduced,
            );
            let line_h = shaped_h
                .max((primary_size * 1.24).ceil())
                .min(status_metrics.usable_h);
            let top = status_metrics.content_top + (status_metrics.usable_h - line_h) * 0.5;
            self.text_runs.push(TaskbarTextRun {
                text: trimmed.to_owned(),
                bounds: Rect::new(inner_x, top, inner_w, line_h),
                size_dip: primary_size,
                line_height_dip: line_h,
                color: skin.colors.muted_foreground,
                weight: translation_weight,
                family: run_family.to_owned(),
                align: tune.align.to_render_align(),
            });
            return FrameRequest::Idle;
        }

        if !shape_key_matches {
            self.reshape_taskbar_all(
                fonts,
                primary_size,
                secondary_size,
                weight,
                translation_weight,
                tune,
                font_family,
            );
            self.taskbar_shape_key = Some(TaskbarShapeKey {
                font_key: font_family_key(font_family),
                primary_size_quarter_dip,
                secondary_size_quarter_dip,
                weight,
                translation_weight,
                show_translation: tune.show_translation,
                show_romanization: tune.show_romanization,
                max_visible_lines,
            });
        }

        let Some((active_idx, line_count)) = self
            .document
            .as_ref()
            .filter(|d| !d.lines.is_empty())
            .map(|d| (active_line_index(&d.lines, playback_ms), d.lines.len()))
        else {
            self.horizontal_scroll.snap_to(0.0);
            return FrameRequest::Idle;
        };
        let active_changed = self.last_active != Some(active_idx);
        let jumped = self
            .last_active
            .is_some_and(|prev| prev != active_idx && prev + 1 != active_idx);
        let snap_all =
            !self.initialized_positions || self.policy == MotionPolicy::Reduced || jumped;

        let scroll_spec = sanitize_spring_spec(
            tune.scroll_stiffness,
            tune.scroll_damping,
            DEFAULT_TASKBAR_SCROLL_SPEC,
        );
        let active_scale = if tune.active_scale.is_finite() {
            tune.active_scale.clamp(0.5, MAX_GLYPH_SCALE)
        } else {
            1.0
        };
        let leaving_scale = if tune.leaving_scale.is_finite() {
            tune.leaving_scale.clamp(0.5, MAX_GLYPH_SCALE)
        } else {
            0.97
        };
        let leaving_blur = if tune.enable_depth_blur && self.policy != MotionPolicy::Reduced {
            TASKBAR_LEAVING_BLUR_DIP
        } else {
            0.0
        };
        let active_glow = if tune.word_glow_enabled && self.policy != MotionPolicy::Reduced {
            1.0
        } else {
            0.0
        };

        let shaped_primary_h = self.lines[active_idx]
            .primary
            .first()
            .map_or(primary_size * 1.3, |s| s.height_dip);
        let shaped_secondary_h = self.lines[active_idx]
            .translation
            .first()
            .map_or(secondary_size * 1.3, |s| s.height_dip);
        let metrics = compute_taskbar_row_metrics(
            bounds,
            primary_size,
            secondary_size,
            gap,
            shaped_primary_h,
            shaped_secondary_h,
            tune,
            self.policy,
        );
        let active_has_paired_secondary = max_visible_lines >= 2
            && metrics.fits_two_rows
            && self.lines[active_idx]
                .paired_secondary
                .as_deref()
                .is_some_and(|s| !s.is_empty());
        let rolling_two_line = max_visible_lines >= 2
            && line_count >= 2
            && metrics.fits_two_rows
            && !active_has_paired_secondary;

        if rolling_two_line {
            let row1_y = metrics.row1_y;
            let row2_y = metrics.row2_y;
            let above_y = metrics.above_y;
            let below_y = metrics.below_y;
            let secondary_ratio = metrics.secondary_ratio;

            for (i, line) in self.lines.iter_mut().enumerate() {
                if i == active_idx {
                    if snap_all {
                        line.snap_all(row1_y, active_scale, 1.0, 0.0, active_glow, 1.0);
                    } else {
                        line.y.spec = scroll_spec;
                        line.blur.spec = scroll_spec;
                        line.y.set_target(row1_y);
                        line.scale.set_target(active_scale);
                        line.opacity.set_target(1.0);
                        line.blur.set_target(0.0);
                        line.glow.set_target(active_glow);
                        line.focus.set_target(1.0);
                        line.step(dt_s);
                    }
                } else if active_idx > 0 && i == active_idx - 1 {
                    if snap_all || line.opacity.value <= 0.01 {
                        line.snap_all(above_y, leaving_scale, 0.0, leaving_blur, 0.0, 0.0);
                        line.last_scroll_x = 0.0;
                    } else {
                        line.y.spec = scroll_spec;
                        line.blur.spec = scroll_spec;
                        line.y.set_target(above_y);
                        line.scale.set_target(leaving_scale);
                        line.opacity.set_target(0.0);
                        line.blur.set_target(leaving_blur);
                        line.glow.set_target(0.0);
                        line.focus.set_target(0.0);
                        line.step(dt_s);
                    }
                } else if i == active_idx + 1 {
                    if snap_all {
                        line.snap_all(row2_y, secondary_ratio, 1.0, 0.0, 0.0, 0.0);
                        line.last_scroll_x = 0.0;
                    } else {
                        line.y.spec = scroll_spec;
                        line.blur.spec = scroll_spec;
                        line.y.set_target(row2_y);
                        line.scale.set_target(secondary_ratio);
                        line.opacity.set_target(1.0);
                        line.blur.set_target(0.0);
                        line.glow.set_target(0.0);
                        line.focus.set_target(0.0);
                        line.step(dt_s);
                        line.last_scroll_x = 0.0;
                    }
                } else if i < active_idx {
                    line.snap_all(above_y, leaving_scale, 0.0, leaving_blur, 0.0, 0.0);
                    line.last_scroll_x = 0.0;
                } else {
                    line.snap_all(below_y, secondary_ratio, 0.0, 0.0, 0.0, 0.0);
                    line.last_scroll_x = 0.0;
                }
            }
        } else {
            let active_y = metrics.content_top + metrics.usable_h * 0.5;
            let leaving_above_y = metrics.content_top - metrics.usable_h * 0.5;
            let entering_below_y = metrics.content_top + metrics.usable_h * 1.5;

            for (i, line) in self.lines.iter_mut().enumerate() {
                if i == active_idx {
                    if snap_all {
                        line.snap_all(active_y, active_scale, 1.0, 0.0, active_glow, 1.0);
                    } else {
                        line.y.spec = scroll_spec;
                        line.blur.spec = scroll_spec;
                        line.y.set_target(active_y);
                        line.scale.set_target(active_scale);
                        line.opacity.set_target(1.0);
                        line.blur.set_target(0.0);
                        line.glow.set_target(active_glow);
                        line.focus.set_target(1.0);
                        line.step(dt_s);
                    }
                } else if active_idx > 0 && i == active_idx - 1 {
                    if snap_all || line.opacity.value <= 0.01 {
                        line.snap_all(leaving_above_y, leaving_scale, 0.0, leaving_blur, 0.0, 0.0);
                        line.last_scroll_x = 0.0;
                    } else {
                        line.y.spec = scroll_spec;
                        line.blur.spec = scroll_spec;
                        line.y.set_target(leaving_above_y);
                        line.scale.set_target(leaving_scale);
                        line.opacity.set_target(0.0);
                        line.blur.set_target(leaving_blur);
                        line.glow.set_target(0.0);
                        line.focus.set_target(0.0);
                        line.step(dt_s);
                    }
                } else if i == active_idx + 1 {
                    if snap_all || line.opacity.value <= 0.01 {
                        line.snap_all(entering_below_y, leaving_scale, 0.0, leaving_blur, 0.0, 0.0);
                        line.last_scroll_x = 0.0;
                    } else {
                        line.y.spec = scroll_spec;
                        line.blur.spec = scroll_spec;
                        line.y.set_target(entering_below_y);
                        line.scale.set_target(leaving_scale);
                        line.opacity.set_target(0.0);
                        line.blur.set_target(leaving_blur);
                        line.glow.set_target(0.0);
                        line.focus.set_target(0.0);
                        line.step(dt_s);
                    }
                } else {
                    let hidden_y = if i < active_idx {
                        leaving_above_y
                    } else {
                        entering_below_y
                    };
                    line.snap_all(hidden_y, leaving_scale, 0.0, leaving_blur, 0.0, 0.0);
                    line.last_scroll_x = 0.0;
                }
            }
        }

        let active_anim = &self.lines[active_idx];
        let active_primary = active_anim.primary.first();
        let active_overflow = active_primary.map_or(0.0, |shaped| {
            (shaped.width_dip * active_scale - inner_w).max(0.0)
        });
        let has_word_scroll = tune.word_by_word && !active_anim.word_spans.is_empty();
        let plain_lrc_pan = !has_word_scroll
            && active_overflow > OVERFLOW_EPSILON_DIP
            && self.policy != MotionPolicy::Reduced;
        let horizontal_active = (has_word_scroll || plain_lrc_pan)
            && active_overflow > OVERFLOW_EPSILON_DIP
            && self.policy != MotionPolicy::Reduced;

        if let Some(shaped) = active_primary
            && horizontal_active
        {
            let target_scroll = if has_word_scroll {
                let playhead_x =
                    playhead_x_dip(shaped, &active_anim.word_spans, playback_ms) * active_scale;
                let anchor_ratio = if tune.horizontal_anchor_ratio.is_finite() {
                    tune.horizontal_anchor_ratio.clamp(0.5, 0.8)
                } else {
                    0.65
                };
                let anchor_x = inner_w * anchor_ratio;
                (playhead_x - anchor_x).clamp(0.0, active_overflow)
            } else {
                let progress = self.document.as_ref().map_or(0.0, |doc| {
                    plain_lrc_scroll_progress(&doc.lines, active_idx, playback_ms)
                });
                (active_overflow * progress).clamp(0.0, active_overflow)
            };
            if !self.initialized_positions || active_changed || self.policy == MotionPolicy::Reduced
            {
                self.horizontal_scroll.snap_to(target_scroll);
            } else {
                self.horizontal_scroll.spec = sanitize_spring_spec(
                    tune.horizontal_scroll_stiffness,
                    tune.horizontal_scroll_damping,
                    DEFAULT_TASKBAR_HORIZONTAL_SPEC,
                );
                self.horizontal_scroll.set_target(target_scroll);
                self.horizontal_scroll.step(dt_s);
            }
            self.lines[active_idx].last_scroll_x =
                self.horizontal_scroll.value.clamp(0.0, active_overflow);
        } else {
            self.horizontal_scroll.snap_to(0.0);
            self.lines[active_idx].last_scroll_x = 0.0;
        }

        self.initialized_positions = true;
        self.last_active = Some(active_idx);

        let emit_ctx = TaskbarEmitCtx {
            tune,
            bounds,
            inner_x,
            inner_w,
            primary_size,
            secondary_size,
            weight,
            translation_weight,
            max_visible_lines,
            run_family,
            metrics,
            unsung_alpha,
            rolling_two_line,
        };
        self.emit_taskbar_content(skin, emit_ctx, playback_ms, active_idx);

        let visible_start = active_idx.saturating_sub(1);
        let visible_end = (active_idx + 1).min(self.lines.len() - 1);
        let visible_lines_settled = self.lines[visible_start..=visible_end]
            .iter()
            .all(LineAnim::is_settled);
        let all_settled = visible_lines_settled && self.horizontal_scroll.is_settled();

        if !all_settled {
            return FrameRequest::Continue;
        }
        if !is_playing {
            return FrameRequest::Idle;
        }
        let word_sweep_active = has_active_word_sweep(
            &self.lines[active_idx].word_spans,
            playback_ms,
            self.policy,
            tune.word_by_word,
        );
        let plain_lrc_pan_active = plain_lrc_pan
            && playback_ms.is_finite()
            && self.document.as_ref().is_some_and(|doc| {
                doc.lines.get(active_idx).is_some_and(|line| {
                    playback_ms >= line.start_ms as f64
                        && playback_ms <= plain_lrc_effective_end_ms(&doc.lines, active_idx)
                })
            });
        if word_sweep_active || plain_lrc_pan_active {
            FrameRequest::Continue
        } else {
            let word_first_start_ms = (self.policy != MotionPolicy::Reduced && tune.word_by_word)
                .then(|| first_word_start_ms(&self.lines[active_idx].word_spans))
                .flatten();
            self.next_wake_delay_ms = self.document.as_ref().and_then(|doc| {
                let pan_start_ms = plain_lrc_pan
                    .then(|| doc.lines.get(active_idx).map(|line| line.start_ms as f64))
                    .flatten();
                compute_next_wake_delay_ms(
                    &doc.lines,
                    active_idx,
                    playback_ms,
                    word_first_start_ms,
                    pan_start_ms,
                )
            });
            FrameRequest::Idle
        }
    }

    fn paint_clip_rect(&self) -> Rect {
        match self.mode {
            LyricMode::Taskbar(_) => Rect::new(
                self.bounds.x,
                self.bounds.y - TASKBAR_VERTICAL_BLEED_DIP,
                self.bounds.w,
                self.bounds.h + TASKBAR_VERTICAL_BLEED_DIP * 2.0,
            ),
            LyricMode::Desktop => self.bounds,
        }
    }

    /// 将当前帧生成的字形精灵与单行文本提交到 `af_render::Frame`（任务栏模式纵向保留安全外扩余量）。
    pub fn paint<'a>(&'a self, frame: &mut Frame<'a>) {
        if self.sprites.is_empty() && self.text_runs.is_empty() {
            return;
        }
        frame.clip(Some(self.paint_clip_rect()));
        frame.glyph_sprites(&self.sprites);
        for run in &self.text_runs {
            let family = if run.family.is_empty() {
                FontFamily::SansSerif
            } else {
                FontFamily::Named(&run.family)
            };
            frame.text_spec(TextSpec {
                text: &run.text,
                bounds: run.bounds,
                size_dip: run.size_dip,
                line_height_dip: Some(run.line_height_dip),
                color: run.color,
                weight: run.weight,
                family,
                align: run.align,
            });
        }
        frame.clip(None);
    }

    fn ensure_status_shaped(
        &mut self,
        fonts: &mut FontSystem,
        main_size: f32,
        wrap_w: f32,
        width_key: u32,
        size_key: u32,
        font_family: FontFamily<'_>,
    ) {
        if !self.status_lines.is_empty()
            && self.shaped_width_px == width_key
            && self.shaped_desktop_size_quarter_dip == size_key
            && font_family_matches_key(&self.shaped_font_key, font_family)
        {
            return;
        }
        self.status_lines = shape_wrapped_lines(
            fonts,
            &self.status_text,
            main_size * 0.9,
            wrap_w,
            self.style.translation_weight.clamp(MIN_WEIGHT, MAX_WEIGHT),
            font_family,
        );
        self.shaped_width_px = width_key;
        self.shaped_desktop_size_quarter_dip = size_key;
        self.shaped_font_key = font_family_key(font_family);
    }

    fn reshape_all(
        &mut self,
        fonts: &mut FontSystem,
        main_size: f32,
        trans_gap_dip: f32,
        wrap_w: f32,
        font_family: FontFamily<'_>,
    ) {
        let Some(doc) = &self.document else {
            return;
        };
        let trans_size =
            (main_size * self.style.translation_scale).max(DESKTOP_MIN_SECONDARY_SIZE_DIP);
        let main_weight = self.style.weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
        let trans_weight = self.style.translation_weight.clamp(MIN_WEIGHT, MAX_WEIGHT);
        for (anim, line) in self.lines.iter_mut().zip(&doc.lines) {
            anim.primary = shape_wrapped_lines(
                fonts,
                &line.text,
                main_size,
                wrap_w,
                main_weight,
                font_family,
            );
            anim.translation = if self.style.show_translation
                && let Some(trans) = line
                    .translation
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                shape_wrapped_lines(fonts, trans, trans_size, wrap_w, trans_weight, font_family)
            } else {
                Vec::new()
            };
            anim.romanization = if self.style.show_romanization
                && let Some(roman) = line
                    .romanization
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                shape_wrapped_lines(fonts, roman, trans_size, wrap_w, trans_weight, font_family)
            } else {
                Vec::new()
            };
            anim.secondary_shaped = None;
            anim.paired_secondary = None;
            let primary_h: f32 = anim.primary.iter().map(|l| l.height_dip).sum();
            let trans_h: f32 = anim.translation.iter().map(|l| l.height_dip).sum();
            let roman_h: f32 = anim.romanization.iter().map(|l| l.height_dip).sum();
            let mut total_h = primary_h;
            if trans_h > 0.0 {
                total_h += trans_gap_dip + trans_h;
            }
            if roman_h > 0.0 {
                total_h += trans_gap_dip + roman_h;
            }
            anim.height_dip = total_h.max(main_size * 1.2);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reshape_taskbar_all(
        &mut self,
        fonts: &mut FontSystem,
        primary_size: f32,
        secondary_size: f32,
        weight: u16,
        translation_weight: u16,
        tune: TaskbarLyricTune,
        font_family: FontFamily<'_>,
    ) {
        let Some(doc) = &self.document else {
            return;
        };
        for (anim, line) in self.lines.iter_mut().zip(&doc.lines) {
            let primary = shape_line(fonts, &line.text, primary_size, weight, font_family);
            let primary_h = primary.height_dip;
            anim.primary.clear();
            anim.primary.push(primary);
            anim.romanization.clear();

            let paired_secondary = resolve_taskbar_paired_secondary(line, tune);
            anim.translation.clear();
            if let Some(ref text) = paired_secondary {
                anim.translation.push(shape_line(
                    fonts,
                    text,
                    secondary_size,
                    translation_weight,
                    font_family,
                ));
                anim.secondary_shaped = None;
            } else {
                anim.secondary_shaped = Some(shape_line(
                    fonts,
                    &line.text,
                    secondary_size,
                    translation_weight,
                    font_family,
                ));
            }
            anim.paired_secondary = paired_secondary;
            anim.height_dip = primary_h.max(primary_size * 1.2);
        }
    }

    fn fill_target_ys(&mut self, active_idx: usize, bounds: Rect, line_gap_dip: f32) {
        let n = self.lines.len();
        self.target_ys.resize(n, 0.0);
        if n == 0 {
            return;
        }
        // 当前行居于略偏视觉中心上方一点，给后续将唱行留出呼吸空间。
        let center_y = bounds.y + bounds.h * 0.46;
        self.target_ys[active_idx] = center_y;

        // 向上排布历史行
        let mut cursor = center_y - self.lines[active_idx].height_dip * ACTIVE_SCALE * 0.5;
        for i in (0..active_idx).rev() {
            let h = self.lines[i].height_dip * NEAR_SCALE;
            cursor -= line_gap_dip + h * 0.5;
            self.target_ys[i] = cursor;
            cursor -= h * 0.5;
        }

        // 向下排布后续行
        let mut cursor = center_y + self.lines[active_idx].height_dip * ACTIVE_SCALE * 0.5;
        for (slot, line) in self.target_ys[active_idx + 1..]
            .iter_mut()
            .zip(&self.lines[active_idx + 1..])
        {
            let h = line.height_dip * NEAR_SCALE;
            cursor += line_gap_dip + h * 0.5;
            *slot = cursor;
            cursor += h * 0.5;
        }
    }

    fn emit_status_sprites(&mut self, skin: &Skin, bounds: Rect) {
        if self.status_lines.is_empty() {
            return;
        }
        let total_h: f32 = self.status_lines.iter().map(|l| l.height_dip).sum();
        let mut y = bounds.y + (bounds.h - total_h) * 0.5;
        let cx = bounds.x + bounds.w * 0.5;
        let color = skin.colors.muted_foreground;
        for shaped in &self.status_lines {
            let line_cy = y + shaped.height_dip * 0.5;
            let origin_x = -shaped.width_dip * 0.5;
            for glyph in &shaped.glyphs {
                self.sprites.push(GlyphSprite {
                    glyph: *glyph,
                    size_dip: shaped.size_dip,
                    max_scale: 1.0,
                    blur_sigma_dip: 0.0,
                    anchor_dip: [cx, line_cy],
                    pen_dip: [origin_x + glyph.x, shaped.baseline_offset_dip + glyph.y],
                    axes: [1.0, 0.0, 0.0, 1.0],
                    color,
                    sweep: [1.0, 0.0],
                });
            }
            y += shaped.height_dip;
        }
    }

    fn emit_lyric_sprites(
        &mut self,
        skin: &Skin,
        bounds: Rect,
        playback_ms: f64,
        active_idx: usize,
        line_gap_dip: f32,
        trans_gap_dip: f32,
    ) {
        let Some(doc) = &self.document else {
            return;
        };
        let cx = bounds.x + bounds.w * 0.5;
        let (highlight_rgb, base_rgb, glow_rgb) = resolve_lyric_colors(
            skin,
            self.style.auto_color,
            self.style.custom_highlight,
            self.style.custom_base,
        );
        let desktop_base_alpha = if !self.style.auto_color && !skin.high_contrast {
            1.0
        } else if skin.high_contrast {
            0.60
        } else {
            0.58
        };
        let effect_cfg = self.style.resolved_effect();
        let base_blur = if effect_cfg.inactive_blur_dip.is_finite() {
            effect_cfg.inactive_blur_dip.clamp(0.0, 4.0)
        } else {
            1.9
        };
        let fade_h = (bounds.h * 0.22).clamp(24.0, 56.0);
        let browse_y = self.browse_offset_y.value;
        let hit_pad_x = (self.style.horizontal_padding_dip * 0.5)
            .clamp(4.0, 12.0)
            .min(bounds.w * 0.25);
        let hit_x = bounds.x + hit_pad_x;
        let hit_w = (bounds.w - hit_pad_x * 2.0).max(0.0);
        let hit_pad_y = (line_gap_dip * 0.4).min(6.0);
        let core_rgb = if skin.is_dark {
            blend_rgb(glow_rgb, skin.colors.foreground, 0.45)
        } else {
            glow_rgb
        };
        let effect_params = WordEffectEmitParams {
            effect: effect_cfg,
            is_taskbar: false,
            is_dark: skin.is_dark,
            high_contrast: skin.high_contrast,
            glow_allowed: !skin.high_contrast,
            policy: self.policy,
            highlight_rgb,
            base_rgb,
            glow_rgb,
            core_rgb,
            base_alpha_factor: desktop_base_alpha,
            body_max_scale: MAX_GLYPH_SCALE,
        };

        for i in 0..self.lines.len() {
            let anim = &self.lines[i];
            let line_y = anim.y.value + browse_y;
            let scale = anim.scale.value.clamp(0.5, MAX_GLYPH_SCALE);
            // 动态按卡片视口边界裁剪，彻底移除固定可见行数截断
            let half_h = anim.height_dip * scale * 0.5;
            if line_y + half_h < bounds.y - 24.0 || line_y - half_h > bounds.y + bounds.h + 24.0 {
                continue;
            }
            let is_hovered = self.hovered_line == Some(i);
            let mut opacity = anim.opacity.value.clamp(0.0, 1.0);
            if is_hovered {
                opacity = 1.0;
            }
            let edge_fade = smoothstep(0.0, fade_h, line_y - bounds.y)
                * smoothstep(0.0, fade_h, (bounds.y + bounds.h) - line_y);
            let effective_opacity = opacity * edge_fade;
            if effective_opacity <= 0.01 {
                continue;
            }

            let line_data = &doc.lines[i];
            let raw_hit = Rect::new(
                hit_x,
                line_y - half_h - hit_pad_y,
                hit_w,
                (half_h + hit_pad_y) * 2.0,
            );
            if let Some(clipped) = intersect_rect(raw_hit, bounds) {
                self.rendered_line_rects.push(LyricLineHit {
                    index: i,
                    start_ms: line_data.start_ms,
                    rect: clipped,
                });
            }

            let blur_sigma = if self.policy == MotionPolicy::Reduced
                || base_blur <= 0.01
                || is_hovered
                || self.browse_active
            {
                0.0
            } else {
                anim.blur.value.max(0.0)
            };
            let line_glow = anim.glow.value.clamp(0.0, 1.0);
            let is_active = i == active_idx;
            let has_words = effect_cfg.granularity != LyricHighlightGranularity::Line
                && !anim.word_spans.is_empty();

            let mut local_y = -anim.height_dip * 0.5;
            for shaped in &anim.primary {
                let row_cy = local_y + shaped.height_dip * 0.5;
                let origin_x = -shaped.width_dip * 0.5;

                for (glyph_idx, glyph) in shaped.glyphs.iter().enumerate() {
                    if is_active && has_words {
                        let (glyph_p, word_p) =
                            eval_glyph_progress(shaped, glyph_idx, &anim.word_spans, playback_ms);
                        let anchor = [cx + (origin_x + glyph.x) * scale, line_y + row_cy * scale];
                        let base_pen = [0.0, shaped.baseline_offset_dip + glyph.y];
                        emit_word_effect_glyph(
                            &mut self.sprites,
                            *glyph,
                            shaped.size_dip,
                            anchor,
                            base_pen,
                            scale,
                            effective_opacity,
                            blur_sigma,
                            glyph_p,
                            word_p,
                            effect_params,
                        );
                    } else {
                        let anchor = [cx, line_y];
                        let pen = [
                            origin_x + glyph.x,
                            row_cy + shaped.baseline_offset_dip + glyph.y,
                        ];
                        let axes = [scale, 0.0, 0.0, scale];

                        if is_active
                            && effect_cfg.word_glow
                            && self.policy == MotionPolicy::Standard
                            && !skin.high_contrast
                            && blur_sigma < 0.2
                            && effect_cfg.glow_strength > 0.01
                            && effect_cfg.glow_radius_dip > 0.5
                        {
                            let line_dur = (line_data.end_ms.saturating_sub(line_data.start_ms))
                                .max(300) as f64;
                            let p = ((playback_ms - line_data.start_ms as f64) / line_dur)
                                .clamp(0.0, 1.0) as f32;
                            let pulse = 0.80 + 0.35 * (p * PI).sin();
                            let glow_strength = effect_cfg.glow_strength.clamp(0.0, 2.0);
                            let outer_sigma = (effect_cfg.glow_radius_dip
                                * (0.48 + 0.22 * (p * PI).sin()))
                            .clamp(3.0, 16.0);
                            let outer_factor = if skin.is_dark { 0.95 } else { 0.72 };
                            let outer_color = scale_alpha(
                                glow_rgb,
                                (effective_opacity
                                    * line_glow
                                    * pulse
                                    * glow_strength
                                    * outer_factor)
                                    .clamp(0.0, 1.0),
                            );
                            if outer_color[3] > 2 {
                                self.sprites.push(GlyphSprite {
                                    glyph: *glyph,
                                    size_dip: shaped.size_dip,
                                    max_scale: MAX_GLYPH_SCALE,
                                    blur_sigma_dip: outer_sigma,
                                    anchor_dip: anchor,
                                    pen_dip: pen,
                                    axes,
                                    color: outer_color,
                                    sweep: [1.0, 0.0],
                                });
                            }
                            let inner_sigma = (effect_cfg.glow_radius_dip * 0.16).clamp(1.2, 4.5);
                            let inner_factor = if skin.is_dark { 1.0 } else { 0.88 };
                            let inner_color = scale_alpha(
                                core_rgb,
                                (effective_opacity
                                    * line_glow
                                    * pulse
                                    * glow_strength
                                    * inner_factor)
                                    .clamp(0.0, 1.0),
                            );
                            if inner_color[3] > 2 {
                                self.sprites.push(GlyphSprite {
                                    glyph: *glyph,
                                    size_dip: shaped.size_dip,
                                    max_scale: MAX_GLYPH_SCALE,
                                    blur_sigma_dip: inner_sigma,
                                    anchor_dip: anchor,
                                    pen_dip: pen,
                                    axes,
                                    color: inner_color,
                                    sweep: [1.0, 0.0],
                                });
                            }
                        }

                        let fg = if is_active {
                            scale_alpha(highlight_rgb, effective_opacity)
                        } else if is_hovered {
                            scale_alpha(
                                blend_rgb(base_rgb, skin.colors.foreground, 0.72),
                                effective_opacity,
                            )
                        } else {
                            scale_alpha(base_rgb, effective_opacity)
                        };
                        self.sprites.push(GlyphSprite {
                            glyph: *glyph,
                            size_dip: shaped.size_dip,
                            max_scale: MAX_GLYPH_SCALE,
                            blur_sigma_dip: blur_sigma,
                            anchor_dip: anchor,
                            pen_dip: pen,
                            axes,
                            color: fg,
                            sweep: [1.0, 0.0],
                        });
                    }
                }
                local_y += shaped.height_dip;
            }

            // 翻译副行
            if !anim.translation.is_empty() {
                local_y += trans_gap_dip;
                let trans_color = scale_alpha(base_rgb, effective_opacity * 0.78);
                for shaped in &anim.translation {
                    let row_cy = local_y + shaped.height_dip * 0.5;
                    let origin_x = -shaped.width_dip * 0.5;
                    let axes = [scale, 0.0, 0.0, scale];
                    for glyph in &shaped.glyphs {
                        self.sprites.push(GlyphSprite {
                            glyph: *glyph,
                            size_dip: shaped.size_dip,
                            max_scale: MAX_GLYPH_SCALE,
                            blur_sigma_dip: blur_sigma,
                            anchor_dip: [cx, line_y],
                            pen_dip: [
                                origin_x + glyph.x,
                                row_cy + shaped.baseline_offset_dip + glyph.y,
                            ],
                            axes,
                            color: trans_color,
                            sweep: [1.0, 0.0],
                        });
                    }
                    local_y += shaped.height_dip;
                }
            }

            // 罗马音/音译副行（桌面卡同时开启译文与罗马音时独立成行渲染）
            if !anim.romanization.is_empty() {
                local_y += trans_gap_dip;
                let roman_factor = if anim.translation.is_empty() {
                    0.78
                } else {
                    0.66
                };
                let roman_color = scale_alpha(base_rgb, effective_opacity * roman_factor);
                for shaped in &anim.romanization {
                    let row_cy = local_y + shaped.height_dip * 0.5;
                    let origin_x = -shaped.width_dip * 0.5;
                    let axes = [scale, 0.0, 0.0, scale];
                    for glyph in &shaped.glyphs {
                        self.sprites.push(GlyphSprite {
                            glyph: *glyph,
                            size_dip: shaped.size_dip,
                            max_scale: MAX_GLYPH_SCALE,
                            blur_sigma_dip: blur_sigma,
                            anchor_dip: [cx, line_y],
                            pen_dip: [
                                origin_x + glyph.x,
                                row_cy + shaped.baseline_offset_dip + glyph.y,
                            ],
                            axes,
                            color: roman_color,
                            sweep: [1.0, 0.0],
                        });
                    }
                    local_y += shaped.height_dip;
                }
            }
        }
    }

    fn emit_taskbar_content(
        &mut self,
        skin: &Skin,
        ctx: TaskbarEmitCtx<'_>,
        playback_ms: f64,
        active_idx: usize,
    ) {
        let Some(doc) = &self.document else {
            return;
        };
        let (highlight_rgb, base_rgb, glow_rgb) = resolve_lyric_colors_on_bg(
            skin,
            ctx.tune.bg_luminance,
            ctx.tune.auto_color,
            ctx.tune.custom_highlight,
            ctx.tune.custom_base,
        );
        let secondary_line_rgb = taskbar_secondary_lyric_color(skin, ctx.tune.bg_luminance);
        let effect_cfg = ctx.tune.resolved_effect();
        let skin_glow_allowed =
            !skin.high_contrast && skin.bloom.enabled && ctx.tune.word_glow_enabled;
        let render_align = ctx.tune.align.to_render_align();
        let metrics = ctx.metrics;

        let start = active_idx.saturating_sub(1);
        let end = (active_idx + 2).min(self.lines.len());

        for i in start..end {
            let anim = &self.lines[i];
            let opacity = anim.opacity.value.clamp(0.0, 1.0);
            if opacity <= 0.01 {
                continue;
            }
            let Some(primary_shaped) = anim.primary.first() else {
                continue;
            };
            let line_data = &doc.lines[i];
            let line_y = anim.y.value;
            let scale = anim.scale.value.clamp(0.5, MAX_GLYPH_SCALE);
            let blur_sigma = if self.policy == MotionPolicy::Reduced || !ctx.tune.enable_depth_blur
            {
                0.0
            } else {
                anim.blur.value.max(0.0)
            };
            let is_active = i == active_idx;
            let has_words = effect_cfg.granularity != LyricHighlightGranularity::Line
                && !anim.word_spans.is_empty();
            let scaled_w = primary_shaped.width_dip * scale;
            let overflow = (scaled_w - ctx.inner_w).max(0.0);

            if ctx.rolling_two_line {
                let half_h = metrics.primary_lh * scale * 0.5;
                if line_y + half_h < ctx.bounds.y - 8.0
                    || line_y - half_h > ctx.bounds.y + ctx.bounds.h + 8.0
                {
                    continue;
                }
                let focus = anim.focus.value.clamp(0.0, 1.0);
                let use_static_run = self.policy == MotionPolicy::Reduced
                    && (!is_active || !has_words || overflow > OVERFLOW_EPSILON_DIP);
                if use_static_run {
                    if !line_data.text.trim().is_empty() && ctx.inner_w > 0.0 {
                        let (size_dip, box_h, weight, base_color) = if is_active {
                            (
                                ctx.primary_size,
                                metrics.primary_lh,
                                ctx.weight,
                                highlight_rgb,
                            )
                        } else {
                            (
                                ctx.secondary_size,
                                metrics.secondary_lh,
                                ctx.translation_weight,
                                secondary_line_rgb,
                            )
                        };
                        if box_h > 0.0 {
                            self.text_runs.push(TaskbarTextRun {
                                text: line_data.text.clone(),
                                bounds: Rect::new(
                                    ctx.inner_x,
                                    line_y - box_h * 0.5,
                                    ctx.inner_w,
                                    box_h,
                                ),
                                size_dip,
                                line_height_dip: box_h,
                                color: scale_alpha(base_color, opacity),
                                weight,
                                family: ctx.run_family.to_owned(),
                                align: render_align,
                            });
                        }
                    }
                } else if i > active_idx
                    && let Some(ref secondary_shaped) = anim.secondary_shaped
                {
                    let secondary_scale =
                        (scale / metrics.secondary_ratio).clamp(0.5, MAX_GLYPH_SCALE);
                    emit_taskbar_glyph_line(
                        &mut self.sprites,
                        secondary_shaped,
                        &anim.word_spans,
                        TaskbarGlyphLineArgs {
                            ctx,
                            policy: self.policy,
                            is_active: false,
                            has_words: false,
                            playback_ms,
                            row_center_y: line_y,
                            scale: secondary_scale,
                            opacity,
                            focus: 0.0,
                            blur_sigma,
                            scroll_x: 0.0,
                            highlight_rgb: secondary_line_rgb,
                            base_rgb: secondary_line_rgb,
                            glow_rgb,
                            is_dark: skin.is_dark,
                            high_contrast: skin.high_contrast,
                            skin_glow_allowed,
                        },
                    );
                } else {
                    let line_base_rgb = if i > active_idx {
                        secondary_line_rgb
                    } else {
                        base_rgb
                    };
                    emit_taskbar_glyph_line(
                        &mut self.sprites,
                        primary_shaped,
                        &anim.word_spans,
                        TaskbarGlyphLineArgs {
                            ctx,
                            policy: self.policy,
                            is_active,
                            has_words,
                            playback_ms,
                            row_center_y: line_y,
                            scale,
                            opacity,
                            focus,
                            blur_sigma,
                            scroll_x: if is_active {
                                self.horizontal_scroll.value
                            } else {
                                anim.last_scroll_x
                            },
                            highlight_rgb,
                            base_rgb: line_base_rgb,
                            glow_rgb,
                            is_dark: skin.is_dark,
                            high_contrast: skin.high_contrast,
                            skin_glow_allowed,
                        },
                    );
                }
                continue;
            }

            let primary_lh = metrics.primary_lh;
            let secondary_lh = metrics.secondary_lh;
            let effective_gap = metrics.effective_gap;
            let has_secondary = ctx.max_visible_lines >= 2
                && metrics.fits_two_rows
                && anim.paired_secondary.is_some();

            let total_h = if has_secondary {
                primary_lh + effective_gap + secondary_lh
            } else {
                primary_lh.min(metrics.usable_h)
            };
            let half_h = total_h * scale * 0.5;
            if line_y + half_h < ctx.bounds.y - 8.0
                || line_y - half_h > ctx.bounds.y + ctx.bounds.h + 8.0
            {
                continue;
            }

            let (primary_row_cy, primary_top, primary_box_h, secondary_top) = if has_secondary {
                let block_top = line_y - total_h * 0.5;
                let primary_cy = -total_h * 0.5 + primary_lh * 0.5;
                (
                    primary_cy,
                    block_top,
                    primary_lh,
                    Some(block_top + primary_lh + effective_gap),
                )
            } else {
                let clamped_h = primary_lh.min(metrics.usable_h);
                (0.0, line_y - clamped_h * 0.5, clamped_h, None)
            };

            let plain_lrc_pan = !has_words
                && overflow > OVERFLOW_EPSILON_DIP
                && self.policy != MotionPolicy::Reduced;
            let force_luminous_sprites = is_active
                && effect_cfg.word_glow
                && skin_glow_allowed
                && self.policy != MotionPolicy::Reduced
                && effect_cfg.glow_strength > 0.01
                && effect_cfg.glow_radius_dip > 0.5;
            let primary_uses_text_run = !force_luminous_sprites
                && ((!has_words && !plain_lrc_pan)
                    || (self.policy == MotionPolicy::Reduced && overflow > OVERFLOW_EPSILON_DIP));

            if primary_uses_text_run {
                if !line_data.text.trim().is_empty() && ctx.inner_w > 0.0 && primary_box_h > 0.0 {
                    let base_color = if is_active { highlight_rgb } else { base_rgb };
                    self.text_runs.push(TaskbarTextRun {
                        text: line_data.text.clone(),
                        bounds: Rect::new(ctx.inner_x, primary_top, ctx.inner_w, primary_box_h),
                        size_dip: ctx.primary_size,
                        line_height_dip: primary_box_h,
                        color: scale_alpha(base_color, opacity),
                        weight: ctx.weight,
                        family: ctx.run_family.to_owned(),
                        align: render_align,
                    });
                }
            } else {
                emit_taskbar_glyph_line(
                    &mut self.sprites,
                    primary_shaped,
                    &anim.word_spans,
                    TaskbarGlyphLineArgs {
                        ctx,
                        policy: self.policy,
                        is_active,
                        has_words,
                        playback_ms,
                        row_center_y: line_y + primary_row_cy * scale,
                        scale,
                        opacity,
                        focus: if is_active { 1.0 } else { 0.0 },
                        blur_sigma,
                        scroll_x: if is_active {
                            self.horizontal_scroll.value
                        } else {
                            anim.last_scroll_x
                        },
                        highlight_rgb,
                        base_rgb,
                        glow_rgb,
                        is_dark: skin.is_dark,
                        high_contrast: skin.high_contrast,
                        skin_glow_allowed,
                    },
                );
            }

            if let (Some(sec_top), Some(sec_text)) =
                (secondary_top, anim.paired_secondary.as_deref())
                && !sec_text.is_empty()
                && ctx.inner_w > 0.0
                && secondary_lh > 0.0
            {
                self.text_runs.push(TaskbarTextRun {
                    text: sec_text.to_owned(),
                    bounds: Rect::new(ctx.inner_x, sec_top, ctx.inner_w, secondary_lh),
                    size_dip: ctx.secondary_size,
                    line_height_dip: secondary_lh,
                    color: scale_alpha(secondary_line_rgb, opacity),
                    weight: ctx.translation_weight,
                    family: ctx.run_family.to_owned(),
                    align: render_align,
                });
            }
        }
    }
}

/// 放大桌面卡歌词对 `text_scale_percent`（80%–125%）的体感响应，同时避免重复缩放与越界。
fn resolve_desktop_font_size_dip(style_size: f32, skin: &Skin) -> f32 {
    let default_base = TypographyTokens::DEFAULT_LYRIC_DESKTOP_DIP;
    let skin_size = if skin.typography.lyric_desktop_dip.is_finite()
        && skin.typography.lyric_desktop_dip > 0.0
    {
        skin.typography.lyric_desktop_dip
    } else {
        default_base
    };
    let style_size = if style_size.is_finite() && style_size > 0.0 {
        style_size
    } else {
        default_base
    };
    let skin_scale = skin_size / default_base;
    if (skin_scale - 1.0).abs() <= 1e-4 {
        return style_size.clamp(DESKTOP_MIN_FONT_SIZE_DIP, DESKTOP_MAX_FONT_SIZE_DIP);
    }
    // 调用方若直接透传 `skin.typography.lyric_desktop_dip` 给 `style.font_size_dip`，以默认基线计算避免二次叠加。
    let base = if (style_size - skin_size).abs() <= 0.05 {
        default_base
    } else {
        style_size
    };
    let amplified_scale = (1.0 + (skin_scale - 1.0) * DESKTOP_TEXT_SCALE_GAIN).clamp(0.65, 1.55);
    (base * amplified_scale).clamp(DESKTOP_MIN_FONT_SIZE_DIP, DESKTOP_MAX_FONT_SIZE_DIP)
}

fn desktop_gaps(style: LyricStyle, main_size: f32) -> (f32, f32) {
    let ratio = (main_size / TypographyTokens::DEFAULT_LYRIC_DESKTOP_DIP).clamp(0.75, 1.35);
    (
        (style.line_gap_dip * ratio).max(4.0),
        (style.translation_gap_dip * ratio).max(1.5),
    )
}

fn active_line_index(lines: &[Line], playback_ms: f64) -> usize {
    let mut active = 0usize;
    for (i, line) in lines.iter().enumerate() {
        if (line.start_ms as f64) <= playback_ms {
            active = i;
        } else {
            break;
        }
    }
    active
}

fn first_word_start_ms(spans: &[WordSpan]) -> Option<f64> {
    spans.iter().map(|span| span.start_ms).reduce(f64::min)
}

fn has_active_word_sweep(
    spans: &[WordSpan],
    playback_ms: f64,
    policy: MotionPolicy,
    word_by_word_enabled: bool,
) -> bool {
    if policy == MotionPolicy::Reduced
        || !word_by_word_enabled
        || !playback_ms.is_finite()
        || spans.is_empty()
    {
        return false;
    }
    let Some(first) = spans.first() else {
        return false;
    };
    let min_start_ms = spans
        .iter()
        .fold(first.start_ms, |acc, span| acc.min(span.start_ms));
    let max_end_ms = spans
        .iter()
        .fold(first.end_ms, |acc, span| acc.max(span.end_ms));
    playback_ms >= min_start_ms && playback_ms <= max_end_ms
}

fn compute_next_wake_delay_ms(
    lines: &[Line],
    active_idx: usize,
    playback_ms: f64,
    word_first_start_ms: Option<f64>,
    pan_start_ms: Option<f64>,
) -> Option<u32> {
    if !playback_ms.is_finite() {
        return None;
    }
    let mut min_delta_ms: Option<f64> = None;
    let mut consider = |target_ms: f64| {
        if target_ms.is_finite() && target_ms > playback_ms {
            let delta = target_ms - playback_ms;
            min_delta_ms = Some(match min_delta_ms {
                Some(prev) => prev.min(delta),
                None => delta,
            });
        }
    };

    if let Some(word_start_ms) = word_first_start_ms {
        consider(word_start_ms);
    }
    if let Some(pan_start_ms) = pan_start_ms {
        consider(pan_start_ms);
    }
    if let Some(next_line) = lines.get(active_idx + 1) {
        consider(next_line.start_ms as f64);
    }

    min_delta_ms.map(|delta| {
        let rounded = delta.ceil();
        if !rounded.is_finite() {
            MAX_WAKE_DELAY_MS
        } else {
            rounded.clamp(f64::from(MIN_WAKE_DELAY_MS), f64::from(MAX_WAKE_DELAY_MS)) as u32
        }
    })
}

fn plain_lrc_duration_ms(lines: &[Line], index: usize) -> f64 {
    let Some(line) = lines.get(index) else {
        return 5000.0;
    };
    let raw_dur = if line.end_ms > line.start_ms {
        (line.end_ms - line.start_ms) as f64
    } else if let Some(next) = lines.get(index + 1)
        && next.start_ms > line.start_ms
    {
        (next.start_ms - line.start_ms) as f64
    } else {
        5000.0
    };
    raw_dur.clamp(1200.0, 20_000.0)
}

fn plain_lrc_effective_end_ms(lines: &[Line], index: usize) -> f64 {
    let Some(line) = lines.get(index) else {
        return 0.0;
    };
    line.start_ms as f64 + plain_lrc_duration_ms(lines, index)
}

/// 按当前行时长计算普通 LRC 超长行横向慢滚进度（头尾各留 12% 停顿并平滑缓动）。
fn plain_lrc_scroll_progress(lines: &[Line], index: usize, playback_ms: f64) -> f32 {
    let Some(line) = lines.get(index) else {
        return 0.0;
    };
    let dur_ms = plain_lrc_duration_ms(lines, index);
    let p = ((playback_ms - line.start_ms as f64) / dur_ms).clamp(0.0, 1.0) as f32;
    let t = ((p - 0.12) / (0.88 - 0.12)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[derive(Clone, Copy)]
struct TaskbarGlyphLineArgs<'a> {
    ctx: TaskbarEmitCtx<'a>,
    policy: MotionPolicy,
    is_active: bool,
    has_words: bool,
    playback_ms: f64,
    row_center_y: f32,
    scale: f32,
    opacity: f32,
    focus: f32,
    blur_sigma: f32,
    scroll_x: f32,
    highlight_rgb: Color,
    base_rgb: Color,
    glow_rgb: Color,
    is_dark: bool,
    high_contrast: bool,
    skin_glow_allowed: bool,
}

fn emit_taskbar_glyph_line(
    sprites: &mut Vec<GlyphSprite>,
    shaped: &ShapedLine,
    word_spans: &[WordSpan],
    args: TaskbarGlyphLineArgs<'_>,
) {
    let scaled_w = shaped.width_dip * args.scale;
    let overflow = (scaled_w - args.ctx.inner_w).max(0.0);
    let scroll_x = if overflow > OVERFLOW_EPSILON_DIP && args.policy != MotionPolicy::Reduced {
        args.scroll_x.clamp(0.0, overflow)
    } else {
        0.0
    };
    let line_origin_x = if overflow > OVERFLOW_EPSILON_DIP {
        args.ctx.inner_x - scroll_x
    } else {
        aligned_origin_x(
            args.ctx.inner_x,
            args.ctx.inner_w,
            scaled_w,
            args.ctx.tune.align,
        )
    };
    let focus_hi = if args.focus >= 0.999 {
        args.highlight_rgb
    } else if args.focus <= 0.001 {
        args.base_rgb
    } else {
        blend_rgb(args.base_rgb, args.highlight_rgb, args.focus)
    };
    let base_alpha_factor = if !args.ctx.tune.auto_color && !args.high_contrast {
        1.0
    } else {
        1.0 + (args.ctx.unsung_alpha - 1.0) * args.focus
    };
    let core_rgb = if args.is_dark {
        blend_rgb(args.glow_rgb, args.highlight_rgb, 0.45)
    } else {
        args.glow_rgb
    };
    let effect_cfg = args.ctx.tune.resolved_effect();
    let effect_params = WordEffectEmitParams {
        effect: effect_cfg,
        is_taskbar: true,
        is_dark: args.is_dark,
        high_contrast: args.high_contrast,
        glow_allowed: args.skin_glow_allowed,
        policy: args.policy,
        highlight_rgb: focus_hi,
        base_rgb: args.base_rgb,
        glow_rgb: args.glow_rgb,
        core_rgb,
        base_alpha_factor,
        body_max_scale: TASKBAR_GLYPH_MAX_SCALE,
    };

    for (glyph_idx, glyph) in shaped.glyphs.iter().enumerate() {
        // 行缩放作用于字距，单字微缩放以自身 X 与当前行中心为锚点，兼顾比例自然与无横漂。
        let anchor = [line_origin_x + glyph.x * args.scale, args.row_center_y];
        let base_pen = [0.0, shaped.baseline_offset_dip + glyph.y];
        if args.is_active && args.has_words {
            let (glyph_p, word_p) =
                eval_glyph_progress(shaped, glyph_idx, word_spans, args.playback_ms);
            emit_word_effect_glyph(
                sprites,
                *glyph,
                shaped.size_dip,
                anchor,
                base_pen,
                args.scale,
                args.opacity,
                args.blur_sigma,
                glyph_p,
                word_p,
                effect_params,
            );
        } else {
            let axes = [args.scale, 0.0, 0.0, args.scale];
            if args.is_active
                && effect_cfg.word_glow
                && args.policy != MotionPolicy::Reduced
                && !args.high_contrast
                && args.skin_glow_allowed
                && args.blur_sigma < 0.2
                && effect_cfg.glow_strength > 0.01
                && effect_cfg.glow_radius_dip > 0.5
            {
                let glow_radius = if effect_cfg.glow_radius_dip.is_finite() {
                    effect_cfg.glow_radius_dip.max(0.0)
                } else {
                    23.0
                };
                let glow_strength = if effect_cfg.glow_strength.is_finite() {
                    effect_cfg.glow_strength.clamp(0.0, 2.0)
                } else {
                    0.75
                };
                let glow_weight = 0.85;
                let outer_sigma = (glow_radius * 0.52).clamp(3.0, 16.0);
                let outer_factor = if args.is_dark { 0.95 } else { 0.72 };
                let outer_color = scale_alpha(
                    args.glow_rgb,
                    (args.opacity * glow_weight * glow_strength * outer_factor).clamp(0.0, 1.0),
                );
                if outer_color[3] > 2 {
                    sprites.push(GlyphSprite {
                        glyph: *glyph,
                        size_dip: shaped.size_dip,
                        max_scale: MAX_GLYPH_SCALE,
                        blur_sigma_dip: outer_sigma,
                        anchor_dip: anchor,
                        pen_dip: base_pen,
                        axes,
                        color: outer_color,
                        sweep: [1.0, 0.0],
                    });
                }
                let inner_sigma = (glow_radius * 0.16).clamp(1.2, 4.5);
                let inner_factor = if args.is_dark { 1.0 } else { 0.88 };
                let inner_color = scale_alpha(
                    core_rgb,
                    (args.opacity * glow_weight * glow_strength * inner_factor).clamp(0.0, 1.0),
                );
                if inner_color[3] > 2 {
                    sprites.push(GlyphSprite {
                        glyph: *glyph,
                        size_dip: shaped.size_dip,
                        max_scale: MAX_GLYPH_SCALE,
                        blur_sigma_dip: inner_sigma,
                        anchor_dip: anchor,
                        pen_dip: base_pen,
                        axes,
                        color: inner_color,
                        sweep: [1.0, 0.0],
                    });
                }
            }
            sprites.push(GlyphSprite {
                glyph: *glyph,
                size_dip: shaped.size_dip,
                max_scale: TASKBAR_GLYPH_MAX_SCALE,
                blur_sigma_dip: args.blur_sigma,
                anchor_dip: anchor,
                pen_dip: base_pen,
                axes,
                color: scale_alpha(focus_hi, args.opacity),
                sweep: [1.0, 0.0],
            });
        }
    }
}

/// 按任务栏真实槽位净高做 Fit-to-Height 字号上限夹取，
/// 确保 40–44 DIP（48 DIP 任务栏）在 100%–130% 缩放下 0 削顶、0 边缘硬切；
/// 高度低于 30 DIP 的极矮槽位不强行压成双行蚂蚁字，交由 `compute_taskbar_row_metrics` 退化为单行居中。
fn clamp_taskbar_lyric_sizes(
    bounds_h: f32,
    raw_primary: f32,
    raw_secondary: f32,
    max_visible_lines: u8,
    gap: f32,
) -> (f32, f32) {
    let usable_h = (bounds_h - 3.0).max(12.0);
    if max_visible_lines <= 1 || bounds_h < 30.0 {
        let max_p = (usable_h / 1.30).max(9.5);
        let p = raw_primary.min(max_p);
        let s = raw_secondary.min(p);
        return (p, s);
    }
    let ratio = if raw_primary > 0.0 {
        (raw_secondary / raw_primary).clamp(0.72, 1.0)
    } else {
        0.82
    };
    let min_gap = gap.min(1.5);
    let max_sum = (usable_h - min_gap).max(14.0) / 1.28;
    let max_p = (max_sum / (1.0 + ratio)).max(9.5);
    let p = raw_primary.min(max_p);
    let s = raw_secondary.min(p * ratio);
    (p, s)
}

#[allow(clippy::too_many_arguments)]
fn compute_taskbar_row_metrics(
    bounds: Rect,
    primary_size: f32,
    secondary_size: f32,
    gap: f32,
    shaped_primary_h: f32,
    shaped_secondary_h: f32,
    _tune: TaskbarLyricTune,
    _policy: MotionPolicy,
) -> TaskbarRowMetrics {
    // 任务栏矮槽内所有特效共用固定轻量留白，禁止按特效额外扣减双行高度预算。
    let top_safe_pad = 2.0;
    let bottom_safe_pad = 1.0;
    let content_top = bounds.y + top_safe_pad;
    let usable_h = (bounds.h - top_safe_pad - bottom_safe_pad).max(1.0);

    let compact_primary_lh = (primary_size * 1.24).ceil();
    let compact_secondary_lh = (secondary_size * 1.24).ceil();
    let min_primary_lh = primary_size * 1.10;
    let min_secondary_lh = secondary_size * 1.10;
    let nat_primary_lh = shaped_primary_h.max(compact_primary_lh);
    let nat_secondary_lh = shaped_secondary_h.max(compact_secondary_lh);

    let (primary_lh, secondary_lh, effective_gap, fits_two_rows) =
        if nat_primary_lh + gap + nat_secondary_lh <= usable_h {
            (nat_primary_lh, nat_secondary_lh, gap, true)
        } else if nat_primary_lh + nat_secondary_lh <= usable_h {
            let g = (usable_h - nat_primary_lh - nat_secondary_lh).clamp(0.0, gap);
            (nat_primary_lh, nat_secondary_lh, g, true)
        } else if min_primary_lh + min_secondary_lh <= usable_h {
            let nat_sum = nat_primary_lh + nat_secondary_lh;
            let min_sum = min_primary_lh + min_secondary_lh;
            let t = if nat_sum > min_sum + 1e-4 {
                ((usable_h - min_sum) / (nat_sum - min_sum)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (
                min_primary_lh + (nat_primary_lh - min_primary_lh) * t,
                min_secondary_lh + (nat_secondary_lh - min_secondary_lh) * t,
                0.0,
                true,
            )
        } else {
            (nat_primary_lh.min(usable_h), min_secondary_lh, 0.0, false)
        };

    let secondary_ratio = if primary_size > 0.0 {
        (secondary_size / primary_size).clamp(0.72, 1.0)
    } else {
        0.82
    };
    let two_row_total = primary_lh + effective_gap + secondary_lh;
    let block_top = content_top + (usable_h - two_row_total).max(0.0) * 0.5;
    let min_row1_y = bounds.y + primary_lh * 0.5;
    let max_row2_y = bounds.y + bounds.h - secondary_lh * 0.5;
    let row1_y = (block_top + primary_lh * 0.5)
        .round()
        .clamp(min_row1_y, max_row2_y.max(min_row1_y));
    let raw_row2_y = block_top + primary_lh + effective_gap + secondary_lh * 0.5;
    let row2_y = if fits_two_rows {
        let min_row2_y = row1_y + (primary_lh + secondary_lh) * 0.5;
        let lo = min_row2_y.ceil();
        let hi = max_row2_y.floor();
        if lo <= hi {
            raw_row2_y.round().clamp(lo, hi)
        } else {
            raw_row2_y.clamp(min_row2_y.min(max_row2_y), max_row2_y.max(min_row2_y))
        }
    } else {
        raw_row2_y.round()
    };
    let row_step = (row2_y - row1_y).max(primary_size);
    let above_y = row1_y - row_step;
    let below_y = row2_y + row_step;

    TaskbarRowMetrics {
        content_top,
        usable_h,
        primary_lh,
        secondary_lh,
        effective_gap,
        fits_two_rows,
        secondary_ratio,
        row1_y,
        row2_y,
        above_y,
        below_y,
    }
}

fn secondary_line_text(
    line: &Line,
    show_translation: bool,
    show_romanization: bool,
) -> Option<String> {
    if show_translation
        && let Some(trans) = line.translation.as_deref().map(str::trim)
        && !trans.is_empty()
    {
        return Some(trans.to_owned());
    }
    if show_romanization
        && let Some(roman) = line.romanization.as_deref().map(str::trim)
        && !roman.is_empty()
    {
        return Some(roman.to_owned());
    }
    None
}

fn resolve_taskbar_paired_secondary(line: &Line, tune: TaskbarLyricTune) -> Option<String> {
    if tune.max_visible_lines.clamp(1, 2) < 2 {
        return None;
    }
    secondary_line_text(line, tune.show_translation, tune.show_romanization)
}

fn aligned_origin_x(inner_x: f32, inner_w: f32, text_w: f32, align: TrackAlign) -> f32 {
    match align {
        TrackAlign::Left => inner_x,
        TrackAlign::Center => inner_x + (inner_w - text_w) * 0.5,
        TrackAlign::Right => inner_x + (inner_w - text_w),
    }
}

fn span_x_range(shaped: &ShapedLine, span: &WordSpan) -> Option<(f32, f32)> {
    let mut first_idx = None;
    let mut last_idx = None;
    for (idx, glyph) in shaped.glyphs.iter().enumerate() {
        if glyph.cluster >= span.byte_start && glyph.cluster < span.byte_end {
            if first_idx.is_none() {
                first_idx = Some(idx);
            }
            last_idx = Some(idx);
        }
    }
    let first = first_idx?;
    let last = last_idx?;
    let start_x = shaped.glyphs[first].x.clamp(0.0, shaped.width_dip);
    let raw_end_x = shaped
        .glyphs
        .get(last + 1)
        .map_or(shaped.width_dip, |next| next.x);
    let end_x = raw_end_x.max(start_x).clamp(0.0, shaped.width_dip);
    Some((start_x, end_x))
}

/// 按当前播放时间计算唱头相对行左边界的逻辑 X 位置（DIP）。
fn playhead_x_dip(shaped: &ShapedLine, spans: &[WordSpan], playback_ms: f64) -> f32 {
    if shaped.glyphs.is_empty()
        || spans.is_empty()
        || !shaped.width_dip.is_finite()
        || shaped.width_dip <= 0.0
        || !playback_ms.is_finite()
    {
        return 0.0;
    }
    let mut last_end_x = 0.0f32;
    for span in spans {
        if playback_ms < span.start_ms {
            return last_end_x.clamp(0.0, shaped.width_dip);
        }
        if playback_ms <= span.end_ms {
            if let Some((start_x, end_x)) = span_x_range(shaped, span) {
                let dur = (span.end_ms - span.start_ms).max(1.0);
                let t = ((playback_ms - span.start_ms) / dur).clamp(0.0, 1.0) as f32;
                return (start_x + (end_x - start_x) * t).clamp(0.0, shaped.width_dip);
            }
            return last_end_x.clamp(0.0, shaped.width_dip);
        }
        if let Some((_, end_x)) = span_x_range(shaped, span) {
            last_end_x = last_end_x.max(end_x);
        }
    }
    last_end_x.clamp(0.0, shaped.width_dip)
}

fn build_word_spans(line: &Line) -> Vec<WordSpan> {
    if line.words.is_empty() || line.text.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::with_capacity(line.words.len());
    let mut cursor = 0usize;
    for word in &line.words {
        if word.text.is_empty() || cursor >= line.text.len() {
            continue;
        }
        let pos = line.text[cursor..]
            .find(&word.text)
            .map(|offset| cursor + offset)
            .unwrap_or(cursor);
        let raw_end = pos.saturating_add(word.text.len()).min(line.text.len());
        let end = line.text.ceil_char_boundary(raw_end);
        spans.push(WordSpan {
            byte_start: pos,
            byte_end: end,
            start_ms: word.start_ms as f64,
            end_ms: word.end_ms.max(word.start_ms.saturating_add(80)) as f64,
        });
        cursor = end;
    }
    spans
}

/// 计算单个字形在其所属词段中的 `(glyph_progress, word_progress)`，均落在 `0.0..=1.0`。
fn eval_glyph_progress(
    shaped: &ShapedLine,
    glyph_idx: usize,
    spans: &[WordSpan],
    playback_ms: f64,
) -> (f32, f32) {
    if spans.is_empty() || !playback_ms.is_finite() {
        return (1.0, 1.0);
    }
    let glyph = shaped.glyphs[glyph_idx];
    if let Some(span) = spans
        .iter()
        .find(|s| glyph.cluster >= s.byte_start && glyph.cluster < s.byte_end)
    {
        if playback_ms <= span.start_ms {
            return (0.0, 0.0);
        }
        if playback_ms >= span.end_ms {
            return (1.0, 1.0);
        }
        let dur = (span.end_ms - span.start_ms).max(1.0);
        let word_p = ((playback_ms - span.start_ms) / dur).clamp(0.0, 1.0) as f32;
        let Some((word_x0, word_x1)) = span_x_range(shaped, span) else {
            return (word_p, word_p);
        };
        let word_w = word_x1 - word_x0;
        if word_w <= 1e-3 {
            return (word_p, word_p);
        }
        let g_x0 = glyph.x.clamp(word_x0, word_x1);
        let g_x1 = shaped
            .glyphs
            .get(glyph_idx + 1)
            .map_or(word_x1, |next| next.x)
            .clamp(g_x0, word_x1);
        let g_w = g_x1 - g_x0;
        let head_x = word_x0 + word_w * word_p;
        let glyph_p = if g_w > 1e-3 {
            ((head_x - g_x0) / g_w).clamp(0.0, 1.0)
        } else if head_x >= g_x0 {
            1.0
        } else {
            0.0
        };
        return (glyph_p, word_p);
    }
    let prev_finished = spans
        .iter()
        .rev()
        .find(|s| s.byte_end <= glyph.cluster)
        .is_some_and(|s| playback_ms >= s.end_ms);
    if prev_finished {
        (1.0, 1.0)
    } else {
        (0.0, 0.0)
    }
}

/// 按 4 轴正交歌词特效配置发射单字形的一个或多个 `GlyphSprite`（过渡态双层扫字，纯未唱/已唱零多余 draw）。
#[allow(clippy::too_many_arguments)]
fn emit_word_effect_glyph(
    sprites: &mut Vec<GlyphSprite>,
    glyph: af_render::ShapedGlyph,
    size_dip: f32,
    anchor_dip: [f32; 2],
    base_pen_dip: [f32; 2],
    line_scale: f32,
    line_opacity: f32,
    line_blur: f32,
    glyph_p: f32,
    word_p: f32,
    params: WordEffectEmitParams,
) {
    let effect = params.effect;
    let glow_radius = if effect.glow_radius_dip.is_finite() {
        effect.glow_radius_dip.max(0.0)
    } else {
        23.0
    };
    let glow_strength = if effect.glow_strength.is_finite() {
        effect.glow_strength.clamp(0.0, 2.0)
    } else {
        0.75
    };
    let spring_lift = if effect.spring_lift_dip.is_finite() {
        effect.spring_lift_dip
    } else {
        5.0
    };
    let can_glow = params.policy != MotionPolicy::Reduced
        && !params.high_contrast
        && params.glow_allowed
        && glow_strength > 0.01
        && glow_radius > 0.5
        && line_blur < 0.2;

    // 轴 1：高亮推进粒度（Char / Word / Line）。
    let p = match effect.granularity {
        LyricHighlightGranularity::Char => glyph_p.clamp(0.0, 1.0),
        LyricHighlightGranularity::Word => word_p.clamp(0.0, 1.0),
        LyricHighlightGranularity::Line => 1.0,
    };

    // 轴 3：动态形变（None / SpringLift / GentleScale）。
    let (dy, word_scale) = if params.policy == MotionPolicy::Reduced {
        (0.0, 1.0)
    } else {
        match effect.motion {
            LyricMotionStyle::None => (0.0, 1.0),
            LyricMotionStyle::SpringLift => {
                let arch = (p * PI).sin();
                let hold = if p >= 0.999 {
                    if params.is_taskbar { 0.18 } else { 0.22 }
                } else {
                    0.0
                };
                let lift = if params.is_taskbar {
                    (spring_lift * 0.36).clamp(0.8, 2.0)
                } else {
                    spring_lift.clamp(1.0, 9.0)
                };
                let dy = -(arch * lift + hold * lift);
                let scale = if params.is_taskbar {
                    1.0 + arch * 0.045
                } else {
                    1.0 + arch * 0.09
                };
                (dy, scale)
            }
            LyricMotionStyle::GentleScale => {
                let scale = if p <= 0.001 {
                    0.94
                } else if p < 0.999 {
                    if params.is_taskbar { 1.06 } else { 1.11 }
                } else {
                    1.0
                };
                (0.0, scale)
            }
        }
    };

    // 轴 4：未唱失焦（独立开关，可与任意扫字/形变/辉光自由混搭）。
    let (defocus_blur, defocus_opacity) =
        if effect.unsung_defocus && params.policy != MotionPolicy::Reduced {
            if p <= 0.001 {
                (if params.is_taskbar { 1.4 } else { 2.1 }, 0.52)
            } else if p < 0.999 {
                (0.0, 1.0)
            } else {
                (if params.is_taskbar { 0.2 } else { 0.35 }, 0.90)
            }
        } else {
            (0.0, 1.0)
        };

    let pen = [base_pen_dip[0], base_pen_dip[1] + dy];
    let final_scale = (line_scale * word_scale).min(MAX_GLYPH_SCALE);
    let axes = [final_scale, 0.0, 0.0, final_scale];
    let effective_blur = line_blur.max(defocus_blur);
    let body_max_scale = if effective_blur > 0.15 {
        MAX_GLYPH_SCALE
    } else {
        params.body_max_scale
    };

    let emit_glow = |sprites: &mut Vec<GlyphSprite>, sweep: [f32; 2]| {
        if !(effect.word_glow && can_glow && defocus_blur <= 0.01) {
            return;
        }
        let active = p > 0.001 && p < 0.999;
        let glow_weight = if active {
            0.85 + 0.35 * (p * PI).sin()
        } else if p >= 0.999 {
            0.72
        } else {
            0.0
        };
        if glow_weight <= 0.02 {
            return;
        }
        let outer_sigma = (glow_radius * (0.48 + 0.22 * (p * PI).sin())).clamp(3.0, 16.0);
        let outer_factor = if params.is_dark { 0.95 } else { 0.72 };
        let outer_color = scale_alpha(
            params.glow_rgb,
            (line_opacity * defocus_opacity * glow_weight * glow_strength * outer_factor)
                .clamp(0.0, 1.0),
        );
        if outer_color[3] > 2 {
            sprites.push(GlyphSprite {
                glyph,
                size_dip,
                max_scale: MAX_GLYPH_SCALE,
                blur_sigma_dip: outer_sigma,
                anchor_dip,
                pen_dip: pen,
                axes,
                color: outer_color,
                sweep,
            });
        }
        let inner_sigma = (glow_radius * 0.16).clamp(1.2, 4.5);
        let inner_factor = if params.is_dark { 1.0 } else { 0.88 };
        let inner_color = scale_alpha(
            params.core_rgb,
            (line_opacity * defocus_opacity * glow_weight * glow_strength * inner_factor)
                .clamp(0.0, 1.0),
        );
        if inner_color[3] > 2 {
            sprites.push(GlyphSprite {
                glyph,
                size_dip,
                max_scale: MAX_GLYPH_SCALE,
                blur_sigma_dip: inner_sigma,
                anchor_dip,
                pen_dip: pen,
                axes,
                color: inner_color,
                sweep,
            });
        }
    };

    // 轴 2：扫字填充方式（SharpSweep / SoftFeather / WordFade）。
    if effect.fill == LyricFillStyle::WordFade {
        let rgb = if p <= 0.001 {
            params.base_rgb
        } else if p >= 0.999 {
            params.highlight_rgb
        } else {
            blend_rgb(params.base_rgb, params.highlight_rgb, p)
        };
        let fade_alpha = if effect.unsung_defocus && params.policy != MotionPolicy::Reduced {
            defocus_opacity
        } else if p <= 0.001 {
            params.base_alpha_factor
        } else {
            1.0
        };
        emit_glow(sprites, [1.0, 0.0]);
        sprites.push(GlyphSprite {
            glyph,
            size_dip,
            max_scale: body_max_scale,
            blur_sigma_dip: effective_blur,
            anchor_dip,
            pen_dip: pen,
            axes,
            color: scale_alpha(rgb, line_opacity * fade_alpha),
            sweep: [1.0, 0.0],
        });
        return;
    }

    let feather = if effect.fill == LyricFillStyle::SoftFeather {
        0.45
    } else {
        0.0
    };
    let sweep = if p >= 0.999 { [1.0, 0.0] } else { [p, feather] };

    // 底层未唱 base 精灵：完全唱完时跳过，零多余 draw。
    if p < 0.999 {
        sprites.push(GlyphSprite {
            glyph,
            size_dip,
            max_scale: body_max_scale,
            blur_sigma_dip: effective_blur,
            anchor_dip,
            pen_dip: pen,
            axes,
            color: scale_alpha(
                params.base_rgb,
                line_opacity * params.base_alpha_factor * defocus_opacity,
            ),
            sweep: [1.0, 0.0],
        });
    }

    emit_glow(sprites, sweep);

    // 顶层已唱 highlight 精灵：完全未唱时跳过，零多余 draw。
    if p > 0.001 {
        sprites.push(GlyphSprite {
            glyph,
            size_dip,
            max_scale: body_max_scale,
            blur_sigma_dip: line_blur,
            anchor_dip,
            pen_dip: pen,
            axes,
            color: scale_alpha(params.highlight_rgb, line_opacity * defocus_opacity),
            sweep,
        });
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() <= 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn rect_contains(rect: Rect, point: [f32; 2]) -> bool {
    rect.w > 0.0
        && rect.h > 0.0
        && point[0] >= rect.x
        && point[0] <= rect.x + rect.w
        && point[1] >= rect.y
        && point[1] <= rect.y + rect.h
}

fn intersect_rect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    let w = x1 - x0;
    let h = y1 - y0;
    (w > 0.0 && h > 0.0).then_some(Rect::new(x0, y0, w, h))
}

fn sanitize_width_dip(width: f32) -> f32 {
    if width.is_finite() && width > 0.0 {
        width
    } else {
        0.0
    }
}

fn sanitize_spring_spec(stiffness: f32, damping: f32, default: SpringSpec) -> SpringSpec {
    let k = if stiffness.is_finite() && stiffness > 0.0 {
        stiffness
    } else {
        default.stiffness
    };
    let c = if damping.is_finite() && damping >= 0.0 {
        damping
    } else {
        default.damping
    };
    SpringSpec::new(k, c, 1.0)
}

fn size_quarter_dip(size_dip: f32) -> u32 {
    if size_dip.is_finite() && size_dip > 0.0 {
        (size_dip * 4.0).round().max(1.0) as u32
    } else {
        0
    }
}

fn resolve_run_family<'a>(family: FontFamily<'a>, skin: &'a Skin) -> &'a str {
    match family {
        FontFamily::SansSerif => skin.typography.sans_family.as_str(),
        FontFamily::Monospace => skin.typography.mono_family.as_str(),
        FontFamily::Named(name) => name,
    }
}

fn font_family_matches_key(key: &str, family: FontFamily<'_>) -> bool {
    match family {
        FontFamily::SansSerif => key == "sans",
        FontFamily::Monospace => key == "mono",
        FontFamily::Named(name) => key.strip_prefix("named:") == Some(name),
    }
}

fn font_family_key(family: FontFamily<'_>) -> String {
    match family {
        FontFamily::SansSerif => "sans".into(),
        FontFamily::Monospace => "mono".into(),
        FontFamily::Named(name) => format!("named:{name}"),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod style_and_simplified_tests {
    use af_lyrics::{Content, Format, Word};
    use af_skin::BuiltinSkinId;

    use super::*;

    fn bilingual_word_doc() -> Document {
        Document {
            format: Format::Yrc,
            content: Content::Lyrics,
            lines: vec![
                Line {
                    start_ms: 0,
                    end_ms: 3000,
                    text: "Hello world".into(),
                    translation: Some("你好世界".into()),
                    romanization: Some("ni hao shi jie".into()),
                    words: vec![
                        Word {
                            start_ms: 0,
                            end_ms: 1500,
                            text: "Hello".into(),
                        },
                        Word {
                            start_ms: 1500,
                            end_ms: 3000,
                            text: "world".into(),
                        },
                    ],
                    is_background: false,
                },
                Line {
                    start_ms: 3000,
                    end_ms: 6000,
                    text: "Second line".into(),
                    translation: None,
                    romanization: None,
                    words: Vec::new(),
                    is_background: false,
                },
            ],
        }
    }

    fn traditional_doc() -> Document {
        Document {
            format: Format::Yrc,
            content: Content::Lyrics,
            lines: vec![Line {
                start_ms: 0,
                end_ms: 4000,
                text: "繁體音樂夢".into(),
                translation: Some("聽見風聲譯文".into()),
                romanization: Some("fan ti yin yue meng".into()),
                words: vec![
                    Word {
                        start_ms: 0,
                        end_ms: 2000,
                        text: "繁體".into(),
                    },
                    Word {
                        start_ms: 2000,
                        end_ms: 4000,
                        text: "音樂夢".into(),
                    },
                ],
                is_background: false,
            }],
        }
    }

    #[test]
    fn set_style_updates_shaping_and_word_by_word_without_resetting_springs() {
        let mut fonts = af_render::new_font_system();
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let bounds = Rect::new(0.0, 0.0, 400.0, 220.0);

        let mut view = LyricView::default();
        view.set_document(Some(bilingual_word_doc()), "");
        let req_words_on = view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            true,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert_eq!(req_words_on, FrameRequest::Continue);
        assert!(view.initialized_positions);
        assert_eq!(view.last_active, Some(0));
        let shaped_width_before = view.shaped_width_px;
        assert!(shaped_width_before > 0);
        let y_before = view.lines[0].y.value;

        // 传入相同样式不应失效塑形缓存。
        view.set_style(LyricStyle::default());
        assert_eq!(view.shaped_width_px, shaped_width_before);

        // 修改字号、字重与关闭逐字：失效塑形缓存但保留弹簧状态与活跃行。
        let updated = LyricStyle {
            font_size_dip: 26.0,
            weight: FontWeight::Bold.as_u16(),
            translation_weight: FontWeight::Medium.as_u16(),
            word_by_word: false,
            ..LyricStyle::default()
        };
        view.set_style(updated);
        assert_eq!(view.shaped_width_px, 0);
        assert!(view.initialized_positions);
        assert_eq!(view.last_active, Some(0));
        assert_eq!(view.lines[0].y.value, y_before);

        // 关闭逐字后：播放中行内高度微调弹簧收敛后应归 Idle 并给出下一行唤醒延迟，主行字号采用新样式。
        let mut req_words_off = FrameRequest::Continue;
        for _ in 0..180 {
            req_words_off = view.update(
                &mut fonts,
                &skin,
                bounds,
                500.0,
                true,
                1.0 / 60.0,
                FontFamily::SansSerif,
            );
            if req_words_off == FrameRequest::Idle {
                break;
            }
        }
        assert_eq!(req_words_off, FrameRequest::Idle);
        assert_eq!(view.next_wake_delay_ms(), Some(2500));
        assert!(
            view.sprites
                .iter()
                .any(|s| (s.size_dip - 26.0).abs() < 1e-4)
        );
    }

    #[test]
    fn desktop_secondary_line_toggles_translation_romanization_and_none() {
        let mut fonts = af_render::new_font_system();
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let bounds = Rect::new(0.0, 0.0, 400.0, 220.0);

        let mut view = LyricView::default();
        view.set_policy(MotionPolicy::Reduced);
        view.set_document(Some(bilingual_word_doc()), "");

        // 默认：显示译文。
        view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert!(!view.lines[0].translation.is_empty());
        let trans_size = (view.style.font_size_dip * view.style.translation_scale).max(10.0);
        let trans_sprite_count = view
            .sprites
            .iter()
            .filter(|s| (s.size_dip - trans_size).abs() < 1e-4)
            .count();
        assert!(trans_sprite_count > 0);

        // 关闭译文、开启音译：显示音译且生成副行精灵（音译字符数远大于 4 字中文译文）。
        view.set_style(LyricStyle {
            show_translation: false,
            show_romanization: true,
            ..LyricStyle::default()
        });
        view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert!(view.lines[0].translation.is_empty());
        assert!(!view.lines[0].romanization.is_empty());
        let roman_sprite_count = view
            .sprites
            .iter()
            .filter(|s| (s.size_dip - trans_size).abs() < 1e-4)
            .count();
        assert!(roman_sprite_count > trans_sprite_count);

        // 同时开启译文与音译：桌面卡分别渲染两行独立副行，且罗马音位于译文下方不重叠。
        view.set_style(LyricStyle {
            show_translation: true,
            show_romanization: true,
            ..LyricStyle::default()
        });
        view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert!(!view.lines[0].translation.is_empty());
        assert!(!view.lines[0].romanization.is_empty());
        let dual_secondary: Vec<_> = view
            .sprites
            .iter()
            .filter(|s| (s.size_dip - trans_size).abs() < 1e-4)
            .collect();
        assert_eq!(
            dual_secondary.len(),
            trans_sprite_count + roman_sprite_count
        );
        let trans_max_y = dual_secondary[..trans_sprite_count]
            .iter()
            .map(|s| s.pen_dip[1])
            .fold(f32::NEG_INFINITY, f32::max);
        let roman_min_y = dual_secondary[trans_sprite_count..]
            .iter()
            .map(|s| s.pen_dip[1])
            .fold(f32::INFINITY, f32::min);
        assert!(
            roman_min_y > trans_max_y + 4.0,
            "expected romanization row below translation row: roman_min_y={roman_min_y}, trans_max_y={trans_max_y}"
        );

        // 译文与音译都关闭：不生成任何副行精灵。
        view.set_style(LyricStyle {
            show_translation: false,
            show_romanization: false,
            ..LyricStyle::default()
        });
        view.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert!(view.lines[0].translation.is_empty());
        assert!(view.lines[0].romanization.is_empty());
        assert!(
            view.sprites
                .iter()
                .all(|s| (s.size_dip - trans_size).abs() >= 1e-4)
        );
    }

    #[test]
    fn desktop_simplified_converts_all_context_lines_and_reshapes_non_active_rows() {
        let mut fonts = af_render::new_font_system();
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let bounds = Rect::new(0.0, 0.0, 420.0, 260.0);
        let multi_trad = Document {
            format: Format::Yrc,
            content: Content::Lyrics,
            lines: vec![
                Line {
                    start_ms: 0,
                    end_ms: 2000,
                    text: "聽見風聲與夢境".into(),
                    translation: Some("聽見遠方的聲音".into()),
                    romanization: Some("ting jian feng sheng".into()),
                    words: vec![Word {
                        start_ms: 0,
                        end_ms: 2000,
                        text: "聽見風聲與夢境".into(),
                    }],
                    is_background: false,
                },
                Line {
                    start_ms: 2000,
                    end_ms: 4000,
                    text: "愛妳的雙眼堅定".into(),
                    translation: Some("望著彼此的畫面".into()),
                    romanization: Some("ai ni de shuang yan".into()),
                    words: vec![Word {
                        start_ms: 2000,
                        end_ms: 4000,
                        text: "愛妳的雙眼堅定".into(),
                    }],
                    is_background: false,
                },
                Line {
                    start_ms: 4000,
                    end_ms: 6000,
                    text: "這世界那麼廣闊".into(),
                    translation: Some("歲月流轉與回憶".into()),
                    romanization: Some("zhe shi jie na me guang kuo".into()),
                    words: vec![Word {
                        start_ms: 4000,
                        end_ms: 6000,
                        text: "這世界那麼廣闊".into(),
                    }],
                    is_background: false,
                },
            ],
        };

        let mut view = LyricView::default();
        view.set_policy(MotionPolicy::Reduced);
        view.set_document(Some(multi_trad), "");
        // 激活中间行（索引 1），此时索引 0 与 2 为非当前上下文次行。
        view.update(
            &mut fonts,
            &skin,
            bounds,
            2500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let trad_ctx0_glyphs: Vec<u16> = view.lines[0].primary[0]
            .glyphs
            .iter()
            .map(af_render::ShapedGlyph::glyph_id)
            .collect();
        let trad_ctx2_glyphs: Vec<u16> = view.lines[2].primary[0]
            .glyphs
            .iter()
            .map(af_render::ShapedGlyph::glyph_id)
            .collect();

        view.set_style(LyricStyle {
            simplified: true,
            ..LyricStyle::default()
        });
        view.update(
            &mut fonts,
            &skin,
            bounds,
            2500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );

        let doc = view.document.as_ref().expect("simplified doc");
        assert_eq!(doc.lines[0].text, "听见风声与梦境");
        assert_eq!(doc.lines[0].translation.as_deref(), Some("听见远方的声音"));
        assert_eq!(doc.lines[0].words[0].text, "听见风声与梦境");
        assert_eq!(doc.lines[1].text, "爱你的双眼坚定");
        assert_eq!(doc.lines[1].translation.as_deref(), Some("望着彼此的画面"));
        assert_eq!(doc.lines[2].text, "这世界那么广阔");
        assert_eq!(doc.lines[2].translation.as_deref(), Some("岁月流转与回忆"));
        assert_eq!(doc.lines[2].words[0].text, "这世界那么广阔");

        // 确认非当前上下文行也已重新塑形为简体字形。
        let simp_ctx0_glyphs: Vec<u16> = view.lines[0].primary[0]
            .glyphs
            .iter()
            .map(af_render::ShapedGlyph::glyph_id)
            .collect();
        let simp_ctx2_glyphs: Vec<u16> = view.lines[2].primary[0]
            .glyphs
            .iter()
            .map(af_render::ShapedGlyph::glyph_id)
            .collect();
        assert_ne!(simp_ctx0_glyphs, trad_ctx0_glyphs);
        assert_ne!(simp_ctx2_glyphs, trad_ctx2_glyphs);
    }

    #[test]
    fn desktop_font_size_scales_monotonically_and_vividly_across_80_to_125_percent() {
        let mut fonts = af_render::new_font_system();
        let bounds = Rect::new(0.0, 0.0, 420.0, 260.0);
        let scaled_skin = |percent: u8| {
            let mut skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
            skin.typography.lyric_desktop_dip =
                TypographyTokens::DEFAULT_LYRIC_DESKTOP_DIP * f32::from(percent) / 100.0;
            skin
        };

        let s80 = scaled_skin(80);
        let s100 = scaled_skin(100);
        let s125 = scaled_skin(125);

        // 1) 桌面卡透传 `style.font_size_dip = skin.typography.lyric_desktop_dip` 场景：单调递增且幅度明显（无二次缩放）。
        let mut sizes_passthrough = Vec::new();
        for skin in [&s80, &s100, &s125] {
            let mut view = LyricView::new(LyricStyle {
                font_size_dip: skin.typography.lyric_desktop_dip,
                ..LyricStyle::default()
            });
            view.set_policy(MotionPolicy::Reduced);
            view.set_document(Some(bilingual_word_doc()), "");
            view.update(
                &mut fonts,
                skin,
                bounds,
                500.0,
                false,
                1.0 / 60.0,
                FontFamily::SansSerif,
            );
            let main_size = view.lines[0].primary[0].size_dip;
            assert!(
                (DESKTOP_MIN_FONT_SIZE_DIP..=DESKTOP_MAX_FONT_SIZE_DIP).contains(&main_size),
                "size {main_size} out of bounds"
            );
            sizes_passthrough.push(main_size);
        }
        assert!(sizes_passthrough[0] < sizes_passthrough[1]);
        assert!(sizes_passthrough[1] < sizes_passthrough[2]);
        assert!((sizes_passthrough[1] - TypographyTokens::DEFAULT_LYRIC_DESKTOP_DIP).abs() < 1e-4);
        assert!(
            sizes_passthrough[2] - sizes_passthrough[0] >= 11.0,
            "expected vivid 80%->125% spread >= 11 DIP, got {:?}",
            sizes_passthrough
        );

        // 2) 未调用 set_style、仅更新 Skin 场景：同样自动失效重塑并产生一致字号。
        let mut view = LyricView::default();
        view.set_policy(MotionPolicy::Reduced);
        view.set_document(Some(bilingual_word_doc()), "");
        for (idx, skin) in [&s80, &s100, &s125].into_iter().enumerate() {
            view.update(
                &mut fonts,
                skin,
                bounds,
                500.0,
                false,
                1.0 / 60.0,
                FontFamily::SansSerif,
            );
            assert!(
                (view.lines[0].primary[0].size_dip - sizes_passthrough[idx]).abs() < 1e-4,
                "skin-only update should match passthrough size at index {idx}"
            );
        }
    }

    #[test]
    fn simplified_toggle_converts_and_restores_losslessly_in_desktop_and_taskbar() {
        let mut fonts = af_render::new_font_system();
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let raw = traditional_doc();
        let expected_text = af_lyrics::simplified::to_simplified(&raw.lines[0].text).into_owned();
        let expected_trans = af_lyrics::simplified::to_simplified(
            raw.lines[0].translation.as_deref().unwrap_or_default(),
        )
        .into_owned();
        let expected_word0 =
            af_lyrics::simplified::to_simplified(&raw.lines[0].words[0].text).into_owned();
        assert_ne!(expected_text, raw.lines[0].text);
        assert_ne!(expected_trans, "聽見風聲譯文");

        // 桌面模式：实时切简体、重复传相同原始文档不重置状态、关闭后无损恢复繁体。
        let desktop_bounds = Rect::new(0.0, 0.0, 400.0, 220.0);
        let mut desktop = LyricView::default();
        desktop.set_document(Some(raw.clone()), "");
        desktop.update(
            &mut fonts,
            &skin,
            desktop_bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert_eq!(desktop.document.as_ref(), Some(&raw));

        desktop.set_style(LyricStyle {
            simplified: true,
            ..LyricStyle::default()
        });
        let doc_sc = desktop.document.as_ref().expect("simplified desktop doc");
        assert_eq!(doc_sc.lines[0].text, expected_text);
        assert_eq!(
            doc_sc.lines[0].translation.as_deref(),
            Some(expected_trans.as_str())
        );
        assert_eq!(doc_sc.lines[0].words[0].text, expected_word0);
        assert_eq!(desktop.lines[0].word_spans.len(), 2);
        for span in &desktop.lines[0].word_spans {
            assert!(doc_sc.lines[0].text.is_char_boundary(span.byte_start));
            assert!(doc_sc.lines[0].text.is_char_boundary(span.byte_end));
        }

        // 相同原始文档重复下发时应命中 raw_document 去重，不重置已初始化弹簧状态。
        desktop.set_document(Some(raw.clone()), "");
        assert!(desktop.initialized_positions);
        desktop.update(
            &mut fonts,
            &skin,
            desktop_bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert!(!desktop.sprites.is_empty());

        desktop.set_style(LyricStyle {
            simplified: false,
            ..LyricStyle::default()
        });
        assert_eq!(desktop.document.as_ref(), Some(&raw));

        // 任务栏模式：实时切简体并反映到译文运行与主行文档，关闭后无损恢复繁体。
        let taskbar_bounds = Rect::new(0.0, 0.0, 220.0, 40.0);
        let mut taskbar = LyricView::new_taskbar(TaskbarLyricTune::default());
        taskbar.set_document(Some(raw.clone()), "");
        taskbar.update(
            &mut fonts,
            &skin,
            taskbar_bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert_eq!(taskbar.text_runs.len(), 1);
        assert_eq!(taskbar.text_runs[0].text, "聽見風聲譯文");

        taskbar.set_taskbar_tune(TaskbarLyricTune {
            simplified: true,
            ..TaskbarLyricTune::default()
        });
        taskbar.update(
            &mut fonts,
            &skin,
            taskbar_bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert_eq!(
            taskbar.document.as_ref().unwrap().lines[0].text,
            expected_text
        );
        assert_eq!(taskbar.text_runs.len(), 1);
        assert_eq!(taskbar.text_runs[0].text, expected_trans);

        taskbar.set_taskbar_tune(TaskbarLyricTune {
            simplified: false,
            ..TaskbarLyricTune::default()
        });
        taskbar.update(
            &mut fonts,
            &skin,
            taskbar_bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        assert_eq!(taskbar.document.as_ref(), Some(&raw));
        assert_eq!(taskbar.text_runs[0].text, "聽見風聲譯文");
    }

    #[test]
    fn active_content_width_dip_covers_empty_unupdated_and_taskbar_modes() {
        let mut fonts = af_render::new_font_system();
        let skin = Skin::builtin(BuiltinSkinId::DarkFrosted);
        let bounds = Rect::new(0.0, 0.0, 220.0, 40.0);

        // 未设置歌词且无状态文本返回 0.0；状态文本塑形后返回最大宽度，非法宽归零。
        let empty = LyricView::new_taskbar(TaskbarLyricTune::default());
        assert_eq!(empty.active_content_width_dip(), 0.0);

        let mut status_view = LyricView::new_taskbar(TaskbarLyricTune::default());
        status_view.set_document(None, "Loading lyrics");
        assert_eq!(status_view.active_content_width_dip(), 0.0);
        status_view.update(
            &mut fonts,
            &skin,
            bounds,
            0.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let status_w = status_view.status_lines[0].width_dip;
        assert!(status_w > 0.0);
        assert_eq!(status_view.active_content_width_dip(), status_w);
        for bad in [f32::NAN, f32::INFINITY, -12.0] {
            status_view.status_lines[0].width_dip = bad;
            assert_eq!(status_view.active_content_width_dip(), 0.0);
        }

        // 设置文档后但未 update() 前返回 0.0。
        let mut unupdated = LyricView::new_taskbar(TaskbarLyricTune::default());
        unupdated.set_document(Some(bilingual_word_doc()), "");
        assert_eq!(unupdated.active_content_width_dip(), 0.0);

        // 任务栏单行模式返回主行宽。
        let single_tune = TaskbarLyricTune {
            max_visible_lines: 1,
            ..TaskbarLyricTune::default()
        };
        let mut single = LyricView::new_taskbar(single_tune);
        single.set_document(Some(bilingual_word_doc()), "");
        single.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let single_primary_w = single.lines[0].primary[0].width_dip;
        assert!(single_primary_w > 0.0);
        assert_eq!(single.active_content_width_dip(), single_primary_w);

        // 任务栏双行配对译文返回 max(主行, 译文)，含译文比主行宽及主行比译文宽。
        let paired_doc = Document {
            format: Format::Lrc,
            content: Content::Lyrics,
            lines: vec![
                Line {
                    start_ms: 0,
                    end_ms: 3000,
                    text: "Hi".into(),
                    translation: Some(
                        "This translation line is deliberately much wider than primary".into(),
                    ),
                    romanization: None,
                    words: Vec::new(),
                    is_background: false,
                },
                Line {
                    start_ms: 3000,
                    end_ms: 6000,
                    text: "This primary line is deliberately much wider than short note".into(),
                    translation: Some("Note".into()),
                    romanization: None,
                    words: Vec::new(),
                    is_background: false,
                },
            ],
        };
        let mut paired = LyricView::new_taskbar(TaskbarLyricTune::default());
        paired.set_document(Some(paired_doc), "");
        paired.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let paired_primary_0 = paired.lines[0].primary[0].width_dip;
        let paired_trans_0 = paired.lines[0].translation[0].width_dip;
        assert!(paired_trans_0 > paired_primary_0);
        assert_eq!(paired.active_content_width_dip(), paired_trans_0);

        paired.update(
            &mut fonts,
            &skin,
            bounds,
            3500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let paired_primary_1 = paired.lines[1].primary[0].width_dip;
        let paired_trans_1 = paired.lines[1].translation[0].width_dip;
        assert!(paired_primary_1 > paired_trans_1);
        assert_eq!(paired.active_content_width_dip(), paired_primary_1);

        // 任务栏双行无译文滚动模式返回 max(当前主行, 下一行次行塑形宽)。
        let rolling_doc = Document {
            format: Format::Lrc,
            content: Content::Lyrics,
            lines: vec![
                Line {
                    start_ms: 0,
                    end_ms: 3000,
                    text: "Short".into(),
                    translation: None,
                    romanization: None,
                    words: Vec::new(),
                    is_background: false,
                },
                Line {
                    start_ms: 3000,
                    end_ms: 6000,
                    text: "This next rolling preview line is much wider".into(),
                    translation: None,
                    romanization: None,
                    words: Vec::new(),
                    is_background: false,
                },
            ],
        };
        let rolling_tune = TaskbarLyricTune {
            show_translation: false,
            show_romanization: false,
            ..TaskbarLyricTune::default()
        };
        let mut rolling = LyricView::new_taskbar(rolling_tune);
        rolling.set_document(Some(rolling_doc), "");
        rolling.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let rolling_primary_0 = rolling.lines[0].primary[0].width_dip;
        let next_secondary_w = rolling.lines[1]
            .secondary_shaped
            .as_ref()
            .expect("next secondary shaped line")
            .width_dip;
        assert!(next_secondary_w > rolling_primary_0);
        assert_eq!(rolling.active_content_width_dip(), next_secondary_w);

        rolling.update(
            &mut fonts,
            &skin,
            bounds,
            3500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let rolling_primary_1 = rolling.lines[1].primary[0].width_dip;
        assert_eq!(rolling.active_content_width_dip(), rolling_primary_1);

        // 任务栏双行音译（romanization）模式当第二行更长时也取 max(原词, 音译)。
        let roma_doc = Document {
            format: Format::Lrc,
            content: Content::Lyrics,
            lines: vec![Line {
                start_ms: 0,
                end_ms: 4000,
                text: "星空".into(),
                translation: None,
                romanization: Some("hoshizora no mukou ni hirogaru mirai".into()),
                words: Vec::new(),
                is_background: false,
            }],
        };
        let roma_tune = TaskbarLyricTune {
            max_visible_lines: 2,
            show_translation: false,
            show_romanization: true,
            ..TaskbarLyricTune::default()
        };
        let mut roma = LyricView::new_taskbar(roma_tune);
        roma.set_document(Some(roma_doc), "");
        roma.update(
            &mut fonts,
            &skin,
            bounds,
            500.0,
            false,
            1.0 / 60.0,
            FontFamily::SansSerif,
        );
        let roma_primary_w = roma.lines[0].primary[0].width_dip;
        let roma_secondary_w = roma.lines[0].translation[0].width_dip;
        assert!(roma_secondary_w > roma_primary_w);
        assert_eq!(roma.active_content_width_dip(), roma_secondary_w);
    }

    #[test]
    fn clearing_document_shrinks_oversized_retained_buffers() {
        let mut view = LyricView::default();
        view.lines.reserve(128);
        view.target_ys.reserve(128);
        view.sprites.reserve(512);
        view.text_runs.reserve(64);
        let doc = Document {
            format: Format::Lrc,
            content: Content::Lyrics,
            lines: (0..4)
                .map(|i| Line {
                    start_ms: i * 1000,
                    end_ms: (i + 1) * 1000,
                    text: format!("line {i}"),
                    translation: None,
                    romanization: None,
                    words: Vec::new(),
                    is_background: false,
                })
                .collect(),
        };
        view.set_document(Some(doc), "");
        assert!(view.lines.capacity() <= 32);
        assert!(view.target_ys.capacity() <= 32);
        assert!(view.sprites.capacity() <= 256);
        assert!(view.text_runs.capacity() <= 16);

        view.lines.reserve(128);
        view.target_ys.reserve(128);
        view.rebuild_document_from_raw();
        assert!(view.lines.capacity() <= 32);
        assert!(view.target_ys.capacity() <= 32);
    }
}
