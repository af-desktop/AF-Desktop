use std::ffi::{OsStr, OsString};
use std::process::ExitCode;

use af_contract::{Command, metrics::Snapshot};
use af_runtime::metrics::{Calculator, Counters};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    case_id: String,
    samples: Vec<Counters>,
    expected: Vec<Snapshot>,
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match args {
        [action, fixture, path, json]
            if action == "replay" && fixture == "--fixture" && json == "--json" =>
        {
            replay(path)
        }
        [action, options @ .., mode, json]
            if action == "inspect" && mode == "--live" && json == "--json" =>
        {
            let gpu = match options {
                [] => false,
                [flag] if flag == "--gpu" => true,
                _ => return super::usage_error(),
            };
            super::live("metrics-inspect", Command::MetricsInspect { gpu })
        }
        _ => super::usage_error(),
    }
}

fn replay(path: &OsStr) -> ExitCode {
    let fixture: Fixture = match super::read_fixture(path) {
        Ok(fixture) => fixture,
        Err(code) => return code,
    };
    if fixture.case_id.trim().is_empty()
        || fixture.samples.is_empty()
        || fixture.expected.is_empty()
    {
        eprintln!("Invalid metrics fixture: missing case, samples or expectations");
        return ExitCode::from(2);
    }
    let mut calculator = Calculator::default();
    let samples: Vec<_> = fixture
        .samples
        .into_iter()
        .map(|sample| calculator.sample(sample))
        .collect();
    let ok = samples == fixture.expected;
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": af_contract::PROTOCOL_VERSION,
            "case_id": fixture.case_id,
            "status": if ok { "passed" } else { "failed" },
            "ok": ok,
            "samples": samples,
            "expected": (!ok).then_some(fixture.expected),
        })
    );
    ExitCode::from(u8::from(!ok))
}
