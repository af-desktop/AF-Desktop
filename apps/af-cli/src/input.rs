use std::ffi::OsStr;
use std::process::ExitCode;

use af_contract::input::{Bindings, Input, Intent};
use af_runtime::input::Router;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    case_id: String,
    #[serde(default)]
    bindings: Bindings,
    events: Vec<Input>,
    expected: Vec<Option<Intent>>,
}

pub(super) fn replay(path: &OsStr) -> ExitCode {
    let fixture: Fixture = match super::read_fixture(path) {
        Ok(fixture) => fixture,
        Err(code) => return code,
    };
    if fixture.case_id.trim().is_empty() || fixture.events.is_empty() || fixture.expected.is_empty()
    {
        eprintln!("Invalid input fixture: missing case, events or expectations");
        return ExitCode::from(2);
    }
    let mut router = Router::new(fixture.bindings);
    let observations: Vec<_> = fixture
        .events
        .into_iter()
        .map(|event| router.apply(event))
        .collect();
    let ok = observations == fixture.expected;
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": af_contract::PROTOCOL_VERSION,
            "case_id": fixture.case_id,
            "status": if ok { "passed" } else { "failed" },
            "ok": ok,
            "observations": observations,
            "expected": (!ok).then_some(fixture.expected),
        })
    );
    ExitCode::from(u8::from(!ok))
}
