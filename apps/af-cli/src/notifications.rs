use std::ffi::OsStr;
use std::process::ExitCode;

use af_contract::notifications::{Anchor, Intent, Point};
use af_runtime::notifications::{Display, Layout, Observation, Placement, TrackChange, display_id};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    case_id: String,
    layout: Layout,
    events: Vec<Event>,
    expected: Vec<Output>,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Track {
        input: Observation,
    },
    Position {
        anchor: Anchor,
        #[serde(default)]
        offset: Point,
    },
    Drag {
        top_left: Point,
        snap_px: f64,
    },
    Display {
        displays: Vec<Display>,
        foreground_id: Option<String>,
        fixed_id: Option<String>,
    },
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Output {
    Track { intent: Option<Intent> },
    Position { point: Option<Point> },
    Drag { placement: Option<Placement> },
    Display { id: Option<String> },
}

pub(super) fn replay(path: &OsStr) -> ExitCode {
    let fixture: Fixture = match super::read_fixture(path) {
        Ok(fixture) => fixture,
        Err(code) => return code,
    };
    if fixture.case_id.trim().is_empty() || fixture.events.is_empty() || fixture.expected.is_empty()
    {
        eprintln!("Invalid notification fixture: missing case, events or expectations");
        return ExitCode::from(2);
    }
    let mut tracks = TrackChange::default();
    let observations: Vec<_> = fixture
        .events
        .into_iter()
        .map(|event| match event {
            Event::Track { input } => Output::Track {
                intent: tracks.observe(input),
            },
            Event::Position { anchor, offset } => Output::Position {
                point: fixture.layout.position(anchor, offset),
            },
            Event::Drag { top_left, snap_px } => Output::Drag {
                placement: fixture.layout.resolve_drag(top_left, snap_px),
            },
            Event::Display {
                displays,
                foreground_id,
                fixed_id,
            } => Output::Display {
                id: display_id(&displays, foreground_id.as_deref(), fixed_id.as_deref())
                    .map(str::to_owned),
            },
        })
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
