//! 音频频谱内部美学参数结构体（附安全默认值），为后续单样式 Schema 自定义与双角色预留接口。

/// 频谱使用角色：独立/任务栏小组件或低扰动背景层。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpectrumRole {
    #[default]
    Widget,
    Backdrop,
}

/// 条形柱状（`Bars`）参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarsParams {
    pub target_bar_width_dip: f32,
    pub min_bar_width_dip: f32,
    pub gap_dip: f32,
    pub min_cols: usize,
    pub max_cols: usize,
    pub top_radius_dip: f32,
    /// 是否显示悬浮峰值帽（吸收原版 AFMB 经验：任务栏默认关闭避免显得碎）。
    pub show_peak_caps: bool,
    pub peak_height_dip: f32,
    pub peak_radius_dip: f32,
    pub idle_height_dip: f32,
    pub body_alpha_top: u8,
    pub body_alpha_bottom: u8,
    pub idle_alpha: u8,
}

impl Default for BarsParams {
    fn default() -> Self {
        Self {
            target_bar_width_dip: 2.8,
            min_bar_width_dip: 1.8,
            gap_dip: 1.7,
            min_cols: 9,
            max_cols: 24,
            top_radius_dip: 1.35,
            show_peak_caps: false,
            peak_height_dip: 1.3,
            peak_radius_dip: 0.65,
            idle_height_dip: 2.2,
            body_alpha_top: 246,
            body_alpha_bottom: 214,
            idle_alpha: 120,
        }
    }
}

/// 中心波形（`Waveform`）参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaveformParams {
    pub target_bar_width_dip: f32,
    pub min_bar_width_dip: f32,
    pub gap_dip: f32,
    pub min_cols: usize,
    pub max_cols: usize,
    pub corner_radius_dip: f32,
    pub baseline_width_dip: f32,
    pub active_alpha: u8,
    pub idle_alpha: u8,
    pub baseline_alpha: u8,
}

impl Default for WaveformParams {
    fn default() -> Self {
        Self {
            target_bar_width_dip: 2.7,
            min_bar_width_dip: 1.8,
            gap_dip: 1.7,
            min_cols: 9,
            max_cols: 24,
            corner_radius_dip: 1.3,
            baseline_width_dip: 1.0,
            active_alpha: 240,
            idle_alpha: 112,
            baseline_alpha: 32,
        }
    }
}

/// 镜像对称柱（`MirroredBars`）参数（无末端圆球，余弦柔和收束，铺满槽位）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MirroredBarsParams {
    pub target_bar_width_dip: f32,
    pub min_bar_width_dip: f32,
    pub gap_dip: f32,
    pub min_cols: usize,
    pub max_cols: usize,
    pub corner_radius_dip: f32,
    pub edge_taper_floor: f32,
    pub edge_taper_power: f32,
    pub center_alpha: u8,
    pub edge_alpha: u8,
    pub idle_alpha: u8,
}

impl Default for MirroredBarsParams {
    fn default() -> Self {
        Self {
            target_bar_width_dip: 2.7,
            min_bar_width_dip: 1.8,
            gap_dip: 1.7,
            min_cols: 9,
            max_cols: 24,
            corner_radius_dip: 1.3,
            edge_taper_floor: 0.36,
            edge_taper_power: 0.82,
            center_alpha: 246,
            edge_alpha: 212,
            idle_alpha: 112,
        }
    }
}

/// EP-133 暗影段码（`SegmentShadow`）参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentShadowParams {
    pub min_cols: usize,
    pub max_cols: usize,
    pub gap_x_dip: f32,
    pub gap_y_dip: f32,
    pub corner_radius_dip: f32,
    pub max_aspect_ratio: f32,
    pub min_rows: usize,
    pub max_rows: usize,
    pub unlit_alpha_dark: u8,
    pub unlit_alpha_light: u8,
    pub lit_alpha_dark: u8,
    pub lit_alpha_light: u8,
    pub quiet_alpha: u8,
}

impl Default for SegmentShadowParams {
    fn default() -> Self {
        Self {
            min_cols: 12,
            max_cols: 16,
            gap_x_dip: 1.8,
            gap_y_dip: 1.6,
            corner_radius_dip: 0.65,
            max_aspect_ratio: 1.30,
            min_rows: 4,
            max_rows: 8,
            // 物理底纹严格控制在 5–6%（14/255 ≈ 5.5%）。
            unlit_alpha_dark: 14,
            unlit_alpha_light: 14,
            lit_alpha_dark: 238,
            lit_alpha_light: 218,
            quiet_alpha: 118,
        }
    }
}

/// VFD 复古荧光（`VfdMeter`）参数（宽扁修长横向灯片，无逐列脏光斑，三段清透色阶）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VfdMeterParams {
    pub min_cols: usize,
    pub max_cols: usize,
    pub gap_x_dip: f32,
    pub gap_y_dip: f32,
    pub corner_radius_dip: f32,
    pub max_aspect_ratio: f32,
    pub min_rows: usize,
    pub max_rows: usize,
    pub unlit_alpha_dark: u8,
    pub unlit_alpha_light: u8,
    pub quiet_alpha: u8,
    pub cyan_ratio_end: f32,
    pub amber_ratio_end: f32,
}

impl Default for VfdMeterParams {
    fn default() -> Self {
        Self {
            min_cols: 8,
            max_cols: 10,
            gap_x_dip: 2.6,
            gap_y_dip: 1.35,
            corner_radius_dip: 0.45,
            max_aspect_ratio: 4.20,
            min_rows: 5,
            max_rows: 10,
            unlit_alpha_dark: 18,
            unlit_alpha_light: 14,
            quiet_alpha: 150,
            cyan_ratio_end: 0.58,
            amber_ratio_end: 0.82,
        }
    }
}

/// Nothing 点阵 LED（`MatrixLed`）参数（单色纯净圆孔等距矩阵 + 深色微光 + 顶格信号红过载）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MatrixLedParams {
    pub min_rows: usize,
    pub max_rows: usize,
    pub target_pitch_dip: f32,
    pub dot_fill_ratio: f32,
    pub unlit_alpha_dark: u8,
    pub unlit_alpha_light: u8,
    pub halo_scale: f32,
    pub halo_peak_alpha_dark: u8,
    pub overload_threshold: f32,
}

impl Default for MatrixLedParams {
    fn default() -> Self {
        Self {
            min_rows: 3,
            max_rows: 6,
            target_pitch_dip: 6.2,
            dot_fill_ratio: 0.55,
            unlit_alpha_dark: 18,
            unlit_alpha_light: 18,
            halo_scale: 1.55,
            halo_peak_alpha_dark: 38,
            overload_threshold: 0.72,
        }
    }
}

/// 跳动圆点（`Dots`）参数（等大细腻圆珠 + 极淡垂直微尾迹，无杂乱残影小点）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DotsParams {
    pub min_cols: usize,
    pub max_cols: usize,
    pub target_dot_dip: f32,
    pub gap_dip: f32,
    pub tail_width_dip: f32,
    pub tail_max_alpha: u8,
    pub active_alpha: u8,
    pub idle_alpha: u8,
}

impl Default for DotsParams {
    fn default() -> Self {
        Self {
            min_cols: 9,
            max_cols: 22,
            target_dot_dip: 3.0,
            gap_dip: 1.8,
            tail_width_dip: 1.0,
            tail_max_alpha: 48,
            active_alpha: 242,
            idle_alpha: 120,
        }
    }
}

/// 面积曲线（`Area`）参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaParams {
    /// 是否保留尖锐鼓点折峰（吸收原版 AFMB `AreaSegmentsPerGap = 1` 优点，不被 Catmull-Rom 抹圆）。
    pub sharp_peaks: bool,
    pub min_samples: usize,
    pub max_samples: usize,
    pub edge_width_dip: f32,
    pub fill_top_alpha: u8,
    pub fill_mid_alpha: u8,
    pub fill_bottom_alpha: u8,
    pub fill_middle_stop: f32,
    /// 暂停归零静止基线透明度（对齐 `Bars` 的 `idle_alpha`）。
    pub idle_alpha: u8,
}

impl Default for AreaParams {
    fn default() -> Self {
        Self {
            sharp_peaks: true,
            min_samples: 24,
            max_samples: 96,
            edge_width_dip: 1.5,
            fill_top_alpha: 118,
            fill_mid_alpha: 58,
            fill_bottom_alpha: 10,
            fill_middle_stop: 0.55,
            idle_alpha: 120,
        }
    }
}

/// SiriWave 单 Pass WGSL 真音频驱动解析 SDF 丝带参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SiriWaveParams {
    pub ribbon_half_dip: f32,
    pub dispersion_dip: f32,
    pub glow_intensity: f32,
    pub env_tightness: f32,
    pub idle_line_dip: f32,
}

impl Default for SiriWaveParams {
    fn default() -> Self {
        Self {
            ribbon_half_dip: 1.25,
            dispersion_dip: 0.90,
            glow_intensity: 0.88,
            env_tightness: 2.35,
            idle_line_dip: 1.25,
        }
    }
}

/// 全部 9 款频谱样式的统一内部美学参数包（支持按 `role` 区分前景控件与低扰动背景）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpectrumStyleParams {
    pub role: SpectrumRole,
    pub bars: BarsParams,
    pub waveform: WaveformParams,
    pub mirrored_bars: MirroredBarsParams,
    pub segment_shadow: SegmentShadowParams,
    pub vfd_meter: VfdMeterParams,
    pub matrix_led: MatrixLedParams,
    pub dots: DotsParams,
    pub area: AreaParams,
    pub siri_wave: SiriWaveParams,
}

impl SpectrumStyleParams {
    /// 获取面向低扰动背景层（`Backdrop`）的安全默认参数。
    pub fn backdrop_default() -> Self {
        Self {
            role: SpectrumRole::Backdrop,
            bars: BarsParams {
                body_alpha_top: 120,
                body_alpha_bottom: 64,
                ..BarsParams::default()
            },
            siri_wave: SiriWaveParams {
                glow_intensity: 0.45,
                ..SiriWaveParams::default()
            },
            ..Self::default()
        }
    }
}
