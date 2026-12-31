//! 音频频谱可视化积木（零 Win32）：非对称阻尼峰值状态机与 9 种语义化绘制样式（横/竖双方向 + WGSL SiriWave）。

mod params;
mod styles;
#[cfg(test)]
mod tests;

pub use params::{DotsParams, MatrixLedParams, SpectrumRole, SpectrumStyleParams};

use std::f32::consts::TAU;

use af_render::{Color, Frame, Gradient, Paint, Rect, ShaderEffect};
use af_skin::{Hct, Skin};

use crate::{blend_rgb, with_alpha};

/// 单 Pass 解析 SDF `SiriWave` 片元着色器源码（供 `af_render::ShaderEffect::compile` 编译）。
pub const SIRI_WAVE_WGSL: &str = include_str!("../shaders/siri_wave.wgsl");

const MIN_BANDS: usize = 9;
const MAX_BANDS: usize = 32;
/// 瞬升时间常数（约 16ms，抓取鼓点瞬态）。
const TAU_ATTACK_SECS: f32 = 0.016;
/// 快落时间常数（约 68ms，鼓点之间干脆利落回落且不发抖）。
const TAU_RELEASE_SECS: f32 = 0.068;
/// 指数尾段最小下降速率（确保暂停后快速归零停帧）。
const MIN_FALL_PER_SEC: f32 = 0.85;
/// 重力峰值保持时长（160ms）。
const PEAK_HOLD_SECS: f32 = 0.16;
/// 重力峰值加速度（units/s²）。
const PEAK_GRAVITY: f32 = 4.8;
const PEAK_MIN_FALL_PER_SEC: f32 = 0.30;
const PEAK_MAX_FALL_PER_SEC: f32 = 4.2;
/// 软限幅拐点：0..=0.85 线性透传，超出区间通过 tanh 平滑压缩至 <=1.0。
const SOFT_LIMIT_KNEE: f32 = 0.85;
const SOFT_LIMIT_HEADROOM: f32 = 0.15;
const SOFT_LIMIT_SCALE: f32 = 0.25;
/// 频谱动态对比度非线性幂次曲线（拉大强鼓点与弱频段的视觉高差，避免高响度流行乐成平砖墙）。
const CONTRAST_EXPONENT: f32 = 1.50;
/// 瞬态通量起落时间常数（快起抓鼓点、适中回落不发抖）。
const TAU_FLUX_ATTACK_SECS: f32 = 0.018;
const TAU_FLUX_RELEASE_SECS: f32 = 0.110;
/// 静音底线高度（DIP）：播放中静音/轻声前奏保留清晰可见底线。
const SILENCE_BASELINE_DIP: f32 = 2.5;
const SETTLE_EPS: f32 = 1e-3;
const PEAK_GAP_EPS: f32 = 0.025;
const MIN_CURVE_POINTS: usize = 2;

/// 频谱主着色模式（主题强调色 / 单色随前景）。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpectrumColorMode {
    #[default]
    Accent,
    Monochrome,
}

/// 频谱排列与伸展方向。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpectrumOrientation {
    /// 横向任务栏/卡片：频段沿 X 轴排布，幅值沿 Y 轴伸展。
    #[default]
    Horizontal,
    /// 竖向任务栏窄条：频段沿 Y 轴排布，幅值沿 X 轴伸展。
    Vertical,
}

/// 频谱可视化绘制样式。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpectrumKind {
    Area,
    #[default]
    Bars,
    Waveform,
    MirroredBars,
    Dots,
    SiriWave,
    SegmentShadow,
    MatrixLed,
    VfdMeter,
}

impl SpectrumKind {
    /// 全部 9 种频谱绘制样式（按推荐展示顺序排列）。
    pub const ALL: [Self; 9] = [
        Self::Bars,
        Self::Area,
        Self::Waveform,
        Self::MirroredBars,
        Self::Dots,
        Self::SiriWave,
        Self::SegmentShadow,
        Self::MatrixLed,
        Self::VfdMeter,
    ];
}

/// 频谱平滑软限幅：0..=0.85 保持线性，高灵敏度溢出区间经 `tanh` 平滑压至 `[0, 1]`。
pub fn soft_limit_spectrum_level(v: f32) -> f32 {
    if !v.is_finite() || v <= 0.0 {
        return 0.0;
    }
    if v <= SOFT_LIMIT_KNEE {
        v
    } else {
        (SOFT_LIMIT_KNEE + SOFT_LIMIT_HEADROOM * ((v - SOFT_LIMIT_KNEE) / SOFT_LIMIT_SCALE).tanh())
            .clamp(0.0, 1.0)
    }
}

/// 频谱动态对比度整形与灵敏度缩放：
/// - 先对 `[0, 1]` 归一化电平施加 `powf(1.50)` 非线性拉伸，拉开波峰波谷高差；
/// - `sensitivity_percent <= 100` 时直接线性缩放（避免默认 100% 就把强拍顶进 `tanh` 压缩墙）；
/// - `sensitivity_percent > 100` 时经 `soft_limit_spectrum_level` 平滑防削顶。
pub fn shape_spectrum_level(raw: f32, sensitivity_percent: u16) -> f32 {
    if !raw.is_finite() || raw <= 0.0 {
        return 0.0;
    }
    let shaped = raw.clamp(0.0, 1.0).powf(CONTRAST_EXPONENT);
    let factor = f32::from(sensitivity_percent.clamp(10, 400)) / 100.0;
    let scaled = shaped * factor;
    if factor <= 1.0 {
        scaled.clamp(0.0, 1.0)
    } else {
        soft_limit_spectrum_level(scaled)
    }
}

pub(super) fn silence_baseline_dip(cross_span: f32) -> f32 {
    SILENCE_BASELINE_DIP
        .min(cross_span)
        .max(1.0_f32.min(cross_span))
}

/// 频谱非对称阻尼回落、重力峰值保持与真音频相位/瞬态积分状态（支持 9–32 根频段）。
#[derive(Clone, Debug)]
pub struct SpectrumState {
    levels: Vec<f32>,
    peaks: Vec<f32>,
    peak_hold: Vec<f32>,
    peak_vel: Vec<f32>,
    wave_phase: f32,
    onset_flux: f32,
}

impl SpectrumState {
    /// 创建指定频段数量的回落状态（自动夹取到 `9..=32`）。
    pub fn new(bands: usize) -> Self {
        let count = bands.clamp(MIN_BANDS, MAX_BANDS);
        Self {
            levels: vec![0.0; count],
            peaks: vec![0.0; count],
            peak_hold: vec![0.0; count],
            peak_vel: vec![0.0; count],
            wave_phase: 0.0,
            onset_flux: 0.0,
        }
    }

    pub fn band_count(&self) -> usize {
        self.levels.len()
    }

    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    pub fn peaks(&self) -> &[f32] {
        &self.peaks
    }

    /// 由实时音频能量与瞬态通量累积驱动的波纹相位（静音/暂停停止前进）。
    pub fn wave_phase(&self) -> f32 {
        self.wave_phase
    }

    /// 实时频谱瞬态冲击强度（0..=1），用于驱动 `SiriWave` 鼓点爆发。
    pub fn onset_flux(&self) -> f32 {
        self.onset_flux
    }

    /// 是否已完全回落至静止零位。
    pub fn is_idle(&self) -> bool {
        self.levels.iter().all(|&v| v <= SETTLE_EPS)
            && self.peaks.iter().all(|&v| v <= SETTLE_EPS)
            && self.onset_flux <= SETTLE_EPS
    }

    /// 立即清零全部频段、峰值、瞬态与速度。
    pub fn reset(&mut self) {
        self.levels.fill(0.0);
        self.peaks.fill(0.0);
        self.peak_hold.fill(0.0);
        self.peak_vel.fill(0.0);
        self.wave_phase = 0.0;
        self.onset_flux = 0.0;
    }

    /// 推进一帧非对称起落阻尼、重力峰值回落及真音频能量相位/瞬态通量积分。
    ///
    /// 当暂停或静音且全部频段与峰值已回落至零位时返回 `false`，避免空转续帧（0 FPS）。
    pub fn update(&mut self, bands: &[f32], dt_secs: f32, playing: bool) -> bool {
        let dt = if dt_secs.is_finite() && dt_secs > 0.0 {
            dt_secs.min(1.0)
        } else {
            0.0
        };
        let count = self.levels.len();
        let mut target_buf = [0.0_f32; MAX_BANDS];
        let any_input_active = if playing {
            resample_bands(bands, count, &mut target_buf[..count]);
            target_buf[..count].iter().any(|&v| v > SETTLE_EPS)
        } else {
            false
        };

        if dt > 0.0 {
            let attack_alpha = 1.0 - (-dt / TAU_ATTACK_SECS).exp();
            let release_alpha = 1.0 - (-dt / TAU_RELEASE_SECS).exp();
            let mut flux_sum = 0.0_f32;
            let mut energy_sum = 0.0_f32;
            for (i, &raw_target) in target_buf[..count].iter().enumerate() {
                let target = if playing { raw_target } else { 0.0 };
                let cur = self.levels[i];
                let delta = target.powf(1.4) - cur.powf(1.4);
                if playing && delta > 0.0 {
                    flux_sum += delta;
                }
                let level = if target >= cur {
                    let next = cur + (target - cur) * attack_alpha;
                    if (target - next).abs() <= SETTLE_EPS {
                        target
                    } else {
                        next
                    }
                } else {
                    let exp_next = cur + (target - cur) * release_alpha;
                    let lin_next = cur - MIN_FALL_PER_SEC * dt;
                    exp_next.min(lin_next).max(target)
                };
                self.levels[i] = if target <= SETTLE_EPS && level <= SETTLE_EPS {
                    0.0
                } else {
                    level
                };
                energy_sum += self.levels[i];

                if self.levels[i] >= self.peaks[i] {
                    self.peaks[i] = self.levels[i];
                    self.peak_vel[i] = 0.0;
                    self.peak_hold[i] = if self.levels[i] > SETTLE_EPS {
                        PEAK_HOLD_SECS
                    } else {
                        0.0
                    };
                } else if self.peak_hold[i] > 0.0 {
                    self.peak_hold[i] = (self.peak_hold[i] - dt).max(0.0);
                } else {
                    self.peak_vel[i] =
                        (self.peak_vel[i] + PEAK_GRAVITY * dt).min(PEAK_MAX_FALL_PER_SEC);
                    let fall_step = (self.peak_vel[i] + PEAK_MIN_FALL_PER_SEC) * dt;
                    let decayed = (self.peaks[i] - fall_step).max(self.levels[i]);
                    if decayed <= self.levels[i] + SETTLE_EPS {
                        self.peak_vel[i] = 0.0;
                    }
                    if target <= SETTLE_EPS && decayed <= SETTLE_EPS {
                        self.peaks[i] = 0.0;
                        self.peak_vel[i] = 0.0;
                    } else {
                        self.peaks[i] = decayed;
                    }
                }
            }

            let mean_energy = energy_sum / count.max(1) as f32;
            let raw_flux = if playing {
                (flux_sum / count.max(1) as f32 * 3.8).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let flux_alpha = if raw_flux >= self.onset_flux {
                1.0 - (-dt / TAU_FLUX_ATTACK_SECS).exp()
            } else {
                1.0 - (-dt / TAU_FLUX_RELEASE_SECS).exp()
            };
            let next_flux = self.onset_flux + (raw_flux - self.onset_flux) * flux_alpha;
            self.onset_flux = if raw_flux <= SETTLE_EPS && next_flux <= SETTLE_EPS {
                0.0
            } else {
                next_flux.clamp(0.0, 1.0)
            };

            // 相位完全由真实音频能量与瞬态通量积分驱动，静音/暂停时严格冻结不滑行。
            if playing && mean_energy > SETTLE_EPS {
                let speed =
                    0.35 * mean_energy + 4.4 * mean_energy.powf(1.3) + 8.0 * self.onset_flux;
                self.wave_phase = (self.wave_phase + speed * dt).rem_euclid(TAU * 64.0);
            }
        }

        any_input_active || !self.is_idle()
    }
}

/// 纯绘制频谱积木：全色值源自 `skin.colors` 与 `Hct` 语义派生，支持横/竖双方向与单 Pass WGSL。
#[derive(Clone, Copy, Debug)]
pub struct SpectrumView<'a> {
    pub rect: Rect,
    pub kind: SpectrumKind,
    pub orientation: SpectrumOrientation,
    pub color_mode: SpectrumColorMode,
    pub bands: &'a [f32],
    pub peaks: Option<&'a [f32]>,
    pub playing: bool,
    pub params: Option<&'a SpectrumStyleParams>,
    pub siri_shader: Option<&'a ShaderEffect>,
    pub wave_phase: f32,
    pub onset_flux: f32,
}

impl<'a> SpectrumView<'a> {
    pub const fn new(rect: Rect, kind: SpectrumKind, bands: &'a [f32], playing: bool) -> Self {
        Self {
            rect,
            kind,
            orientation: SpectrumOrientation::Horizontal,
            color_mode: SpectrumColorMode::Accent,
            bands,
            peaks: None,
            playing,
            params: None,
            siri_shader: None,
            wave_phase: 0.0,
            onset_flux: 0.0,
        }
    }

    pub const fn peaks(mut self, peaks: Option<&'a [f32]>) -> Self {
        self.peaks = peaks;
        self
    }

    pub const fn orientation(mut self, orientation: SpectrumOrientation) -> Self {
        self.orientation = orientation;
        self
    }

    pub const fn color_mode(mut self, color_mode: SpectrumColorMode) -> Self {
        self.color_mode = color_mode;
        self
    }

    pub const fn params(mut self, params: Option<&'a SpectrumStyleParams>) -> Self {
        self.params = params;
        self
    }

    pub const fn siri_shader(mut self, shader: Option<&'a ShaderEffect>) -> Self {
        self.siri_shader = shader;
        self
    }

    pub const fn wave_phase(mut self, wave_phase: f32) -> Self {
        self.wave_phase = wave_phase;
        self
    }

    pub const fn onset_flux(mut self, onset_flux: f32) -> Self {
        self.onset_flux = onset_flux;
        self
    }

    /// 向 `frame` 提交当前样式的频谱绘制命令。
    pub fn draw(&self, frame: &mut Frame<'_>, skin: &Skin) {
        let rect = self.rect;
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 1.0
            || rect.h <= 1.0
        {
            return;
        }

        let default_params = SpectrumStyleParams::default();
        let params = self.params.unwrap_or(&default_params);
        let axis = AxisCanvas::new(rect, self.orientation);
        let requested = self.bands.len().clamp(MIN_BANDS, MAX_BANDS);

        let count = match self.kind {
            SpectrumKind::Area | SpectrumKind::SiriWave => requested,
            SpectrumKind::Bars => {
                dense_bar_metrics(
                    axis.main,
                    requested,
                    params.bars.target_bar_width_dip,
                    params.bars.min_bar_width_dip,
                    params.bars.gap_dip,
                    params.bars.min_cols,
                    params.bars.max_cols,
                )
                .0
            }
            SpectrumKind::Waveform => {
                dense_bar_metrics(
                    axis.main,
                    requested,
                    params.waveform.target_bar_width_dip,
                    params.waveform.min_bar_width_dip,
                    params.waveform.gap_dip,
                    params.waveform.min_cols,
                    params.waveform.max_cols,
                )
                .0
            }
            SpectrumKind::MirroredBars => {
                dense_bar_metrics(
                    axis.main,
                    requested,
                    params.mirrored_bars.target_bar_width_dip,
                    params.mirrored_bars.min_bar_width_dip,
                    params.mirrored_bars.gap_dip,
                    params.mirrored_bars.min_cols,
                    params.mirrored_bars.max_cols,
                )
                .0
            }
            SpectrumKind::SegmentShadow => {
                block_grid_metrics(
                    axis.main,
                    axis.cross,
                    requested,
                    params.segment_shadow.min_cols,
                    params.segment_shadow.max_cols,
                    params.segment_shadow.gap_x_dip,
                    params.segment_shadow.gap_y_dip,
                    params.segment_shadow.max_aspect_ratio,
                    params.segment_shadow.min_rows,
                    params.segment_shadow.max_rows,
                )
                .cols
            }
            SpectrumKind::VfdMeter => {
                block_grid_metrics(
                    axis.main,
                    axis.cross,
                    requested,
                    params.vfd_meter.min_cols,
                    params.vfd_meter.max_cols,
                    params.vfd_meter.gap_x_dip,
                    params.vfd_meter.gap_y_dip,
                    params.vfd_meter.max_aspect_ratio,
                    params.vfd_meter.min_rows,
                    params.vfd_meter.max_rows,
                )
                .cols
            }
            SpectrumKind::MatrixLed => matrix_metrics(axis, requested, &params.matrix_led).cols,
            SpectrumKind::Dots => dots_metrics(axis.main, requested, &params.dots).0,
        };
        if count == 0 {
            return;
        }

        let mut level_buf = [0.0_f32; MAX_BANDS];
        resample_bands(self.bands, count, &mut level_buf[..count]);
        let levels = &level_buf[..count];

        let mut peak_buf = [0.0_f32; MAX_BANDS];
        let peaks = self.peaks.map(|raw| {
            resample_bands(raw, count, &mut peak_buf[..count]);
            &peak_buf[..count]
        });

        match self.kind {
            SpectrumKind::Area => self.draw_area(frame, skin, axis, levels, &params.area),
            SpectrumKind::Bars => self.draw_bars(frame, skin, axis, levels, peaks, &params.bars),
            SpectrumKind::Waveform => {
                self.draw_waveform(frame, skin, axis, levels, &params.waveform)
            }
            SpectrumKind::MirroredBars => {
                self.draw_mirrored_bars(frame, skin, axis, levels, &params.mirrored_bars)
            }
            SpectrumKind::Dots => self.draw_dots(frame, skin, axis, levels, &params.dots),
            SpectrumKind::SiriWave => {
                self.draw_siri_wave(frame, skin, axis, levels, &params.siri_wave)
            }
            SpectrumKind::SegmentShadow => {
                self.draw_segment_shadow(frame, skin, axis, levels, peaks, &params.segment_shadow)
            }
            SpectrumKind::MatrixLed => {
                self.draw_matrix_led(frame, skin, axis, levels, peaks, &params.matrix_led)
            }
            SpectrumKind::VfdMeter => {
                self.draw_vfd_meter(frame, skin, axis, levels, peaks, &params.vfd_meter)
            }
        }
    }
}

/// 统一横/竖方向的逻辑轴坐标系：
/// - `Horizontal`: 主轴沿 X（左→右），交叉轴从底边向上增长（`0` 在底）。
/// - `Vertical`:   主轴沿 Y（上→下），交叉轴从左边向右增长（`0` 在左）。
#[derive(Clone, Copy, Debug)]
pub(super) struct AxisCanvas {
    pub(super) rect: Rect,
    pub(super) orientation: SpectrumOrientation,
    pub(super) main: f32,
    pub(super) cross: f32,
}

impl AxisCanvas {
    pub(super) fn new(rect: Rect, orientation: SpectrumOrientation) -> Self {
        let (main, cross) = match orientation {
            SpectrumOrientation::Horizontal => (rect.w, rect.h),
            SpectrumOrientation::Vertical => (rect.h, rect.w),
        };
        Self {
            rect,
            orientation,
            main,
            cross,
        }
    }

    pub(super) const fn is_vertical(self) -> bool {
        matches!(self.orientation, SpectrumOrientation::Vertical)
    }

    /// 由（主轴起点、主轴长度、距基线偏移、交叉轴厚度）映射到屏幕矩形。
    pub(super) fn rect_from_base(
        self,
        main_pos: f32,
        main_len: f32,
        cross_from_base: f32,
        cross_len: f32,
    ) -> Rect {
        match self.orientation {
            SpectrumOrientation::Horizontal => Rect::new(
                self.rect.x + main_pos,
                self.rect.y + self.rect.h - cross_from_base - cross_len,
                main_len,
                cross_len,
            ),
            SpectrumOrientation::Vertical => Rect::new(
                self.rect.x + cross_from_base,
                self.rect.y + main_pos,
                cross_len,
                main_len,
            ),
        }
    }

    /// 由（主轴中心、交叉轴中心、主轴尺寸、交叉轴尺寸）映射到屏幕矩形。
    pub(super) fn rect_centered(
        self,
        main_center: f32,
        cross_center: f32,
        main_len: f32,
        cross_len: f32,
    ) -> Rect {
        self.rect_from_base(
            main_center - main_len * 0.5,
            main_len,
            cross_center - cross_len * 0.5,
            cross_len,
        )
    }

    /// 生成由顶（高幅值）到底（基线）方向的线性渐变起止点。
    pub(super) const fn grad_top_to_base(self) -> ([f32; 2], [f32; 2]) {
        match self.orientation {
            SpectrumOrientation::Horizontal => ([0.0, 0.0], [0.0, 1.0]),
            SpectrumOrientation::Vertical => ([1.0, 0.0], [0.0, 0.0]),
        }
    }

    /// 生成对称轴垂直方向的线性渐变起止点。
    pub(super) const fn grad_symmetric(self) -> ([f32; 2], [f32; 2]) {
        match self.orientation {
            SpectrumOrientation::Horizontal => ([0.0, 0.0], [0.0, 1.0]),
            SpectrumOrientation::Vertical => ([0.0, 0.0], [1.0, 0.0]),
        }
    }
}

/// 满槽纤细柱状度量计算：直接按槽位主轴宽度铺满（不因旧配置频段数少而缩水留两侧大空边）。
pub(super) fn dense_bar_metrics(
    total_main: f32,
    _requested: usize,
    target_w: f32,
    min_w: f32,
    pref_gap: f32,
    min_cols: usize,
    max_cols: usize,
) -> (usize, f32, f32) {
    if !total_main.is_finite() || total_main <= 0.0 {
        return (0, 0.0, 0.0);
    }
    let gap = pref_gap.max(0.0);
    let min_bar = min_w.max(1.0);
    let target = target_w.max(min_bar);
    let ideal_fit = ((total_main + gap) / (target + gap)).floor().max(1.0) as usize;
    let max_fit = ((total_main + gap) / (min_bar + gap)).floor().max(1.0) as usize;
    let mut eff_count = ideal_fit
        .clamp(min_cols.min(max_fit), max_cols)
        .min(max_fit)
        .max(1);
    while eff_count > 1
        && eff_count as f32 * min_bar + (eff_count - 1) as f32 * gap > total_main + 1e-4
    {
        eff_count -= 1;
    }
    if eff_count == 1 {
        return (1, total_main, 0.0);
    }
    let n = eff_count as f32;
    let eff_gap = gap.min(((total_main - n * min_bar) / (n - 1.0)).max(0.0));
    let bar_w = ((total_main - eff_gap * (n - 1.0)) / n).max(min_bar);
    (eff_count, bar_w, eff_gap)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct BlockGrid {
    pub(super) cols: usize,
    pub(super) rows: usize,
    pub(super) cell_w: f32,
    pub(super) cell_h: f32,
    pub(super) gap_x: f32,
    pub(super) gap_y: f32,
    pub(super) origin_main: f32,
}

impl BlockGrid {
    #[cfg(test)]
    pub(super) fn aspect_ratio(self) -> f32 {
        if self.cell_h <= 0.0 {
            0.0
        } else {
            self.cell_w / self.cell_h
        }
    }
}

/// 满槽精工方块/微扁段码网格计算：按槽位主轴铺满，保证列数充足且单格宽高比 `<= max_aspect_ratio`。
#[allow(clippy::too_many_arguments)]
pub(super) fn block_grid_metrics(
    total_main: f32,
    total_cross: f32,
    _requested: usize,
    min_cols: usize,
    max_cols: usize,
    gap_x: f32,
    gap_y: f32,
    max_aspect_ratio: f32,
    min_rows: usize,
    max_rows: usize,
) -> BlockGrid {
    if !total_main.is_finite()
        || !total_cross.is_finite()
        || total_main <= 1.0
        || total_cross <= 1.0
    {
        return BlockGrid {
            cols: 0,
            rows: 0,
            cell_w: 0.0,
            cell_h: 0.0,
            gap_x: 0.0,
            gap_y: 0.0,
            origin_main: 0.0,
        };
    }

    let gx = gap_x.max(0.0);
    let gy = gap_y.max(0.0);
    let max_ratio = max_aspect_ratio.max(1.0);
    let min_col_w = 2.0_f32;
    let max_fit_cols = ((total_main + gx) / (min_col_w + gx)).floor().max(1.0) as usize;
    let cols = if total_main >= 48.0 {
        max_cols.clamp(min_cols, max_fit_cols).max(1)
    } else {
        ((total_main + gx) / (3.8 + gx))
            .floor()
            .max(1.0)
            .min(max_cols as f32) as usize
    }
    .min(max_fit_cols)
    .max(1);
    let n = cols as f32;
    let eff_gx = if cols > 1 {
        gx.min(((total_main - n * min_col_w) / (n - 1.0)).max(0.0))
    } else {
        0.0
    };
    let cell_w = ((total_main - eff_gx * (n - 1.0)) / n).max(1.0);

    // 动态选择行数：尽可能多排，但保证 cell_w / cell_h <= max_aspect_ratio。
    let mut rows = max_rows.max(min_rows).max(1);
    let min_r = min_rows.max(1);
    let mut cell_h = total_cross;
    let mut eff_gy = gy;
    while rows >= min_r {
        eff_gy = if rows > 1 {
            gy.min((total_cross * 0.10).max(0.5))
        } else {
            0.0
        };
        let candidate_h = (total_cross - eff_gy * (rows.saturating_sub(1)) as f32) / rows as f32;
        if candidate_h >= 1.5 && cell_w / candidate_h <= max_ratio {
            cell_h = candidate_h;
            break;
        }
        if rows == min_r {
            cell_h = candidate_h.max(1.0);
            break;
        }
        rows -= 1;
    }

    let used_main = n * cell_w + eff_gx * (n - 1.0);
    let origin_main = (total_main - used_main).max(0.0) * 0.5;
    BlockGrid {
        cols,
        rows,
        cell_w,
        cell_h,
        gap_x: eff_gx,
        gap_y: eff_gy,
        origin_main,
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MatrixGrid {
    pub(super) cols: usize,
    pub(super) rows: usize,
    pub(super) pitch: f32,
    pub(super) dot_d: f32,
    pub(super) origin_main: f32,
    pub(super) origin_cross: f32,
}

pub(super) fn matrix_metrics(
    axis: AxisCanvas,
    _requested_cols: usize,
    params: &MatrixLedParams,
) -> MatrixGrid {
    if !axis.main.is_finite() || !axis.cross.is_finite() || axis.main <= 1.0 || axis.cross <= 1.0 {
        return MatrixGrid {
            cols: 0,
            rows: 0,
            pitch: 0.0,
            dot_d: 0.0,
            origin_main: 0.0,
            origin_cross: 0.0,
        };
    }
    let min_r = params.min_rows.max(1);
    let max_r = params.max_rows.max(min_r);
    let rows = if axis.cross >= 18.0 {
        (axis.cross / params.target_pitch_dip.max(2.5))
            .round()
            .clamp(min_r as f32, max_r as f32) as usize
    } else {
        (axis.cross / 3.6).floor().clamp(1.0, 4.0) as usize
    };
    let pitch = axis.cross / rows as f32;
    let dot_d = (pitch * params.dot_fill_ratio.clamp(0.35, 0.72))
        .clamp(1.4_f32.min(pitch), (pitch - 1.4).max(1.0_f32.min(pitch)))
        .min(axis.main);
    let gap = (pitch - dot_d).max(0.0);
    let max_cols = ((axis.main + gap) / pitch).floor().max(1.0) as usize;
    let cols = max_cols.clamp(1, MAX_BANDS);
    let grid_main = cols as f32 * pitch;
    let grid_cross = rows as f32 * pitch;
    MatrixGrid {
        cols,
        rows,
        pitch,
        dot_d,
        origin_main: (axis.main - grid_main) * 0.5,
        origin_cross: (axis.cross - grid_cross) * 0.5,
    }
}

pub(super) fn dots_metrics(
    total_main: f32,
    _requested: usize,
    params: &DotsParams,
) -> (usize, f32, f32) {
    if !total_main.is_finite() || total_main <= 0.0 {
        return (0, 0.0, 0.0);
    }
    let gap = params.gap_dip.max(0.8);
    let target_d = params.target_dot_dip.max(1.6);
    let max_fit = ((total_main + gap) / (target_d + gap)).floor().max(1.0) as usize;
    let cols = max_fit.clamp(params.min_cols.min(max_fit), params.max_cols);
    if cols == 1 {
        return (1, target_d.min(total_main), 0.0);
    }
    let n = cols as f32;
    let pitch = total_main / n;
    let dot_d = target_d.min((pitch - gap * 0.6).max(1.5));
    let eff_gap = (total_main - n * dot_d) / (n - 1.0);
    (cols, dot_d, eff_gap.max(0.0))
}

/// 纯净 Teenage Engineering 信号橙（源自 `skin.colors.danger/warning`，高色度不发褐不发粉）。
pub(super) fn te_signal_orange(skin: &Skin) -> Color {
    if skin.high_contrast {
        return skin.colors.danger;
    }
    let mixed = blend_rgb(skin.colors.danger, skin.colors.warning, 0.44);
    let hct = Hct::from_rgba(mixed);
    let hue = if (18.0..=48.0).contains(&hct.hue) {
        hct.hue
    } else {
        32.0
    };
    let chroma = hct.chroma.clamp(88.0, 108.0);
    let tone = if skin.is_dark { 62.0 } else { 55.0 };
    Hct::new(hue, chroma, tone).to_rgba(255)
}

/// 纯净 Nothing 信号红（源自 `skin.colors.danger`，杜绝粉红/猪肝红）。
pub(super) fn pure_signal_red(skin: &Skin) -> Color {
    if skin.high_contrast {
        return skin.colors.danger;
    }
    let base = Hct::from_rgba(skin.colors.danger);
    let chroma = base.chroma.clamp(90.0, 110.0);
    let tone = if skin.is_dark { 56.0 } else { 48.0 };
    Hct::new(26.0, chroma, tone).to_rgba(255)
}

/// VFD 清透荧光三段色阶（青 / 琥珀 / 朱红），全部基于 `skin.colors` HCT 净化。
pub(super) fn vfd_zone_colors(skin: &Skin) -> (Color, Color, Color) {
    if skin.high_contrast {
        return (skin.colors.accent, skin.colors.warning, skin.colors.danger);
    }
    let cyan_seed = Hct::from_rgba(blend_rgb(skin.colors.info, skin.colors.success, 0.45));
    let cyan = Hct::new(
        if (155.0..=210.0).contains(&cyan_seed.hue) {
            cyan_seed.hue
        } else {
            188.0
        },
        cyan_seed.chroma.clamp(52.0, 72.0),
        if skin.is_dark { 78.0 } else { 52.0 },
    )
    .to_rgba(255);

    let amber_seed = Hct::from_rgba(blend_rgb(skin.colors.warning, skin.colors.danger, 0.25));
    let amber = Hct::new(
        if (52.0..=82.0).contains(&amber_seed.hue) {
            amber_seed.hue
        } else {
            68.0
        },
        amber_seed.chroma.clamp(74.0, 92.0),
        if skin.is_dark { 78.0 } else { 56.0 },
    )
    .to_rgba(255);

    let vermilion = Hct::new(28.0, 96.0, if skin.is_dark { 60.0 } else { 48.0 }).to_rgba(255);
    (cyan, amber, vermilion)
}

/// 供 `metrics_view::Area` 复用的无接缝平滑面积与高亮顶缘绘制。
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_smooth_area<'a>(
    frame: &mut Frame<'a>,
    rect: Rect,
    points: &[[f32; 2]],
    fill_paint: Paint<'a>,
    edge_color: Color,
    edge_w: f32,
    skin: &Skin,
    enable_bloom: bool,
) {
    draw_smooth_area_oriented(
        frame,
        AxisCanvas::new(rect, SpectrumOrientation::Horizontal),
        points,
        fill_paint,
        edge_color,
        edge_w,
        skin,
        enable_bloom,
        true,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_smooth_area_oriented<'a>(
    frame: &mut Frame<'a>,
    axis: AxisCanvas,
    points: &[[f32; 2]],
    fill_paint: Paint<'a>,
    edge_color: Color,
    edge_w: f32,
    skin: &Skin,
    enable_bloom: bool,
    fill_area: bool,
) {
    let rect = axis.rect;
    if points.len() < MIN_CURVE_POINTS || rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }

    if fill_area {
        let mut poly = Vec::with_capacity(points.len() + 2);
        poly.extend_from_slice(points);
        let first = points[0];
        let last = points[points.len() - 1];
        if axis.is_vertical() {
            poly.push([rect.x, last[1]]);
            poly.push([rect.x, first[1]]);
        } else {
            let bottom = rect.y + rect.h;
            poly.push([last[0], bottom]);
            poly.push([first[0], bottom]);
        }
        frame.fill_polygon_in_bounds(&poly, rect, fill_paint);
    }

    let use_bloom = enable_bloom
        && !skin.high_contrast
        && skin.bloom.enabled
        && skin.bloom.intensity > 0.0
        && skin.bloom.radius_dip > 0.0;
    if use_bloom {
        let prev_clip = frame.current_clip();
        let pad = skin.spacing.xs_dip;
        let bounds = Rect::new(
            rect.x - pad,
            rect.y - pad,
            rect.w + pad * 2.0,
            rect.h + pad * 2.0,
        );
        let mut edge_frame = Frame::new(frame.dpi, frame.time);
        draw_polyline(&mut edge_frame, rect, points, edge_color, edge_w, skin);
        frame.clip(Some(bounds));
        frame.effect(
            af_render::Layer::new(bounds),
            edge_frame,
            None,
            af_render::Effect::Bloom {
                source: af_render::EffectSource::Layer,
                radius_dip: skin.spacing.xs_dip,
                threshold: skin.bloom.threshold,
                intensity: skin.bloom.intensity * 0.55,
            },
        );
        frame.clip(prev_clip);
    } else {
        draw_polyline(frame, rect, points, edge_color, edge_w, skin);
    }
}

/// 供 `metrics_view::Line` 复用的连续圆头折线绘制。
pub(crate) fn draw_polyline(
    frame: &mut Frame<'_>,
    rect: Rect,
    points: &[[f32; 2]],
    color: Color,
    width_dip: f32,
    skin: &Skin,
) {
    if points.len() < MIN_CURVE_POINTS || width_dip <= 0.0 {
        return;
    }
    let mask_color = with_alpha(skin.colors.foreground, 255);
    let r = width_dip * 0.5;
    let mut mask = Frame::new(frame.dpi, frame.time);
    for seg in points.windows(2) {
        let [x0, y0] = seg[0];
        let [x1, y1] = seg[1];
        let dist = (x1 - x0).hypot(y1 - y0);
        let sub_steps = ((dist / (width_dip * 0.45).max(0.5)).ceil() as usize).clamp(1, 24);
        for s in 0..=sub_steps {
            let t = s as f32 / sub_steps as f32;
            let px = x0 + (x1 - x0) * t;
            let py = y0 + (y1 - y0) * t;
            mask.ellipse(
                Rect::new(px - r, py - r, width_dip, width_dip),
                Paint::Solid(mask_color),
            );
        }
    }
    let mut fill = Frame::new(frame.dpi, frame.time);
    fill.quad(rect, 0.0, Paint::Solid(color));
    frame.layer(af_render::Layer::new(rect), fill, Some(mask));
}

pub(super) fn resample_bands(src: &[f32], target_count: usize, dst: &mut [f32]) {
    if target_count == 0 || src.is_empty() {
        dst.fill(0.0);
        return;
    }
    if src.len() == target_count {
        for (out, &v) in dst.iter_mut().zip(src.iter()) {
            *out = sanitize_unit(v);
        }
        return;
    }
    if src.len() == 1 {
        dst.fill(sanitize_unit(src[0]));
        return;
    }
    let src_last = (src.len() - 1) as f32;
    let dst_last = (target_count - 1).max(1) as f32;
    for (i, out) in dst.iter_mut().enumerate() {
        let pos = (i as f32 / dst_last) * src_last;
        let idx0 = pos.floor() as usize;
        let idx1 = (idx0 + 1).min(src.len() - 1);
        let frac = pos - idx0 as f32;
        let a = sanitize_unit(src[idx0]);
        let b = sanitize_unit(src[idx1]);
        *out = a + (b - a) * frac;
    }
}

pub(crate) fn sample_smooth_curve(
    rect: Rect,
    values: &[f32],
    _top_min: f32,
    _bottom: f32,
    usable_h: f32,
    samples: usize,
) -> Vec<[f32; 2]> {
    sample_smooth_curve_oriented(
        AxisCanvas::new(rect, SpectrumOrientation::Horizontal),
        values,
        0.0,
        usable_h,
        samples,
    )
}

pub(super) fn sample_smooth_curve_oriented(
    axis: AxisCanvas,
    values: &[f32],
    base_pad: f32,
    usable_cross: f32,
    samples: usize,
) -> Vec<[f32; 2]> {
    let rect = axis.rect;
    let n = values.len();
    let pad = base_pad.max(0.0);
    if n == 0 {
        return match axis.orientation {
            SpectrumOrientation::Horizontal => {
                let base_y = (rect.y + rect.h - pad).max(rect.y);
                vec![[rect.x, base_y], [rect.x + rect.w, base_y]]
            }
            SpectrumOrientation::Vertical => {
                let base_x = (rect.x + pad).min(rect.x + rect.w);
                vec![[base_x, rect.y], [base_x, rect.y + rect.h]]
            }
        };
    }
    let count = samples.max(MIN_CURVE_POINTS);
    let last_v = (n - 1) as f32;
    (0..count)
        .map(|s| {
            let u = s as f32 / (count - 1) as f32;
            let ratio = if n == 1 {
                sanitize_unit(values[0])
            } else {
                let pos = u * last_v;
                let idx = (pos.floor() as usize).min(n - 1);
                let t = pos - idx as f32;
                let p0 = sanitize_unit(values[idx.saturating_sub(1)]);
                let p1 = sanitize_unit(values[idx]);
                let p2 = sanitize_unit(values[(idx + 1).min(n - 1)]);
                let p3 = sanitize_unit(values[(idx + 2).min(n - 1)]);
                catmull_rom(p0, p1, p2, p3, t).clamp(0.0, 1.0)
            };
            match axis.orientation {
                SpectrumOrientation::Horizontal => {
                    let bottom = (rect.y + rect.h - pad).max(rect.y);
                    let top_min = (bottom - usable_cross).max(rect.y).min(bottom);
                    [
                        rect.x + rect.w * u,
                        (bottom - usable_cross * ratio).clamp(top_min, bottom),
                    ]
                }
                SpectrumOrientation::Vertical => {
                    let left = (rect.x + pad).min(rect.x + rect.w);
                    let right_max = (left + usable_cross).min(rect.x + rect.w).max(left);
                    [
                        (left + usable_cross * ratio).clamp(left, right_max),
                        rect.y + rect.h * u,
                    ]
                }
            }
        })
        .collect()
}

fn catmull_rom(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

pub(crate) fn sanitize_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(super) fn straight_to_rgb_f32(color: Color) -> [f32; 3] {
    [
        f32::from(color[0]) / 255.0,
        f32::from(color[1]) / 255.0,
        f32::from(color[2]) / 255.0,
    ]
}

pub(super) fn three_stop_gradient(colors: [Color; 3], middle: f32) -> Gradient {
    Gradient { colors, middle }
}
