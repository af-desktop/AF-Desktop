use std::f64::consts::TAU;
use std::ffi::OsStr;
use std::num::NonZeroU32;
use std::process::ExitCode;

use af_audio::spectrum::presentation::{self, Layout, Settings, Shape, Style};
use af_audio::spectrum::{Analyzer, MAX_BANDS, MIN_BANDS, fft_size};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    case_id: String,
    band_count: usize,
    runs: Vec<Run>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    sample_rate_hz: NonZeroU32,
    expected_fft_size: usize,
    frames: Vec<Frame>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    at_ms: u64,
    #[serde(default)]
    input: Input,
    expected: Expected,
    #[serde(default)]
    projections: Vec<Projection>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Projection {
    style: Style,
    #[serde(default)]
    settings: Settings,
    expected_width_dip: f64,
    expected_height_dip: f64,
    expected_elements: usize,
}

#[derive(Default, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    #[default]
    None,
    Tone {
        frequency_hz: f64,
        amplitude: f64,
        samples: usize,
    },
    Reset,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Expected {
    Silent,
    Signal {
        peak_band: usize,
        minimum_level: f32,
    },
}

#[derive(Serialize)]
struct RunReport {
    sample_rate_hz: NonZeroU32,
    fft_size: usize,
    expected_fft_size: usize,
    frames: Vec<FrameReport>,
    ok: bool,
}

#[derive(Serialize)]
struct FrameReport {
    at_ms: u64,
    peak_band: Option<usize>,
    peak_level: f32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    projections: Vec<ProjectionReport>,
    ok: bool,
}

#[derive(Serialize)]
struct ProjectionReport {
    style: Style,
    layout: Layout,
    ok: bool,
}

pub(super) fn run(path: &OsStr) -> ExitCode {
    let fixture: Fixture = match super::read_fixture(path) {
        Ok(fixture) => fixture,
        Err(exit) => return exit,
    };
    if fixture.case_id.trim().is_empty() || fixture.runs.is_empty() {
        eprintln!("Invalid spectrum fixture: expected case ID and at least one run");
        return ExitCode::from(2);
    }
    let band_count = fixture.band_count.clamp(MIN_BANDS, MAX_BANDS);
    let runs: Result<Vec<_>, _> = fixture
        .runs
        .into_iter()
        .map(|run| evaluate(run, band_count))
        .collect();
    let runs = match runs {
        Ok(runs) => runs,
        Err(error) => {
            eprintln!("Invalid spectrum fixture: {error}");
            return ExitCode::from(2);
        }
    };
    let ok = runs.iter().all(|run| run.ok);
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": af_contract::PROTOCOL_VERSION,
            "case_id": fixture.case_id,
            "status": if ok { "passed" } else { "failed" },
            "ok": ok,
            "band_count": band_count,
            "runs": runs,
        })
    );
    ExitCode::from(u8::from(!ok))
}

fn evaluate(run: Run, band_count: usize) -> Result<RunReport, &'static str> {
    let rate = f64::from(run.sample_rate_hz.get());
    let size = fft_size(run.sample_rate_hz);
    let mut analyzer = Analyzer::new(run.sample_rate_hz, band_count);
    let mut last_ms = 0;
    let mut frames = Vec::with_capacity(run.frames.len());
    if run.frames.is_empty() {
        return Err("expected at least one frame per run");
    }
    for frame in run.frames {
        if frame.at_ms < last_ms {
            return Err("frame timestamps must be monotonic");
        }
        last_ms = frame.at_ms;
        match frame.input {
            Input::None => {}
            Input::Reset => analyzer.reset(),
            Input::Tone {
                frequency_hz,
                amplitude,
                samples,
            } => {
                if !(frequency_hz > 0.0 && frequency_hz < rate / 2.0)
                    || !(0.0..=1.0).contains(&amplitude)
                    || !(1..=size * 4).contains(&samples)
                {
                    return Err("tone frequency, amplitude or sample count is out of range");
                }
                let step = TAU * frequency_hz / rate;
                let samples: Vec<_> = (0..samples)
                    .map(|index| (amplitude * (step * index as f64).sin()) as f32)
                    .collect();
                analyzer.push(&samples, frame.at_ms);
            }
        }
        let levels = analyzer.frame(frame.at_ms);
        let (band, peak_level) = levels
            .iter()
            .copied()
            .enumerate()
            .max_by(|left, right| left.1.total_cmp(&right.1))
            .unwrap_or_default();
        let peak_band = (peak_level > 0.0).then_some(band);
        let ok = match frame.expected {
            Expected::Silent => peak_band.is_none(),
            Expected::Signal {
                peak_band: expected,
                minimum_level,
            } => {
                if expected >= band_count || !(0.0..=1.0).contains(&minimum_level) {
                    return Err("expected band or level is out of range");
                }
                peak_band == Some(expected) && peak_level >= minimum_level
            }
        };
        let projections: Vec<_> = frame
            .projections
            .into_iter()
            .map(|projection| {
                let layout = presentation::layout(projection.style, levels, projection.settings);
                let count = match &layout.shape {
                    Shape::Rectangles(rectangles) => rectangles.len(),
                    Shape::Outline(points) => points.len(),
                };
                ProjectionReport {
                    style: projection.style,
                    ok: layout.width_dip == projection.expected_width_dip
                        && layout.height_dip == projection.expected_height_dip
                        && count == projection.expected_elements,
                    layout,
                }
            })
            .collect();
        frames.push(FrameReport {
            at_ms: frame.at_ms,
            peak_band,
            peak_level,
            ok: ok && projections.iter().all(|projection| projection.ok),
            projections,
        });
    }
    let ok = size == run.expected_fft_size && frames.iter().all(|frame| frame.ok);
    Ok(RunReport {
        sample_rate_hz: run.sample_rate_hz,
        fft_size: size,
        expected_fft_size: run.expected_fft_size,
        frames,
        ok,
    })
}
