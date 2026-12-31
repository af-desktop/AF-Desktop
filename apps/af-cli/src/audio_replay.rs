use std::collections::HashMap;
use std::ffi::OsStr;
use std::process::ExitCode;

use af_audio::device::{Apply, Choice, Direction, Inventory, Status, Switches, Target, Ticket};
use serde::{Deserialize, Serialize};

mod volume;

#[derive(Deserialize)]
#[serde(untagged)]
enum Fixture {
    Device(DeviceFixture),
    Volume(volume::Fixture),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceFixture {
    case_id: String,
    events: Vec<Event>,
    expected: Vec<Observation>,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Wheel {
        target: Target,
        owner: u64,
        steps: i32,
        save_as: String,
    },
    Lookup {
        ticket: String,
        inventory: Inventory,
        at_ms: u64,
    },
    Select {
        target: Target,
        owner: u64,
        choice: Choice,
        at_ms: u64,
    },
    Poll {
        at_ms: u64,
        save_as: String,
    },
    Authorize {
        batch: String,
        index: usize,
        inventory: Inventory,
    },
    Complete {
        batch: String,
        index: usize,
    },
    CancelOwner {
        owner: u64,
    },
    RemoveEndpoint {
        direction: Direction,
        id: String,
    },
    Invalidate,
    Stop,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum Observation {
    Preview { choice: Choice },
    Rejected { status: Status },
    Stale,
    Due { choices: Vec<Selection> },
    Authorized,
    Completed,
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    target: Target,
    choice: Choice,
}

pub(super) fn run(path: &OsStr) -> ExitCode {
    let fixture: Fixture = match super::read_fixture(path) {
        Ok(fixture) => fixture,
        Err(code) => return code,
    };
    let case_id = match &fixture {
        Fixture::Device(fixture) => &fixture.case_id,
        Fixture::Volume(fixture) => &fixture.case_id,
    };
    if case_id.trim().is_empty() {
        eprintln!("Invalid fixture: missing case ID");
        return ExitCode::from(2);
    }
    match fixture {
        Fixture::Device(fixture) => replay_devices(fixture),
        Fixture::Volume(fixture) => volume::run(fixture),
    }
}

fn replay_devices(fixture: DeviceFixture) -> ExitCode {
    let Some(actual) = replay(fixture.events) else {
        eprintln!("Invalid fixture: missing or duplicate audio request reference");
        return ExitCode::from(2);
    };
    report(fixture.case_id, actual, fixture.expected)
}

fn report<T: PartialEq + Serialize>(case_id: String, actual: T, expected: T) -> ExitCode {
    let ok = actual == expected;
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": 1, "case_id": case_id, "status": if ok { "passed" } else { "failed" },
            "ok": ok, "observations": actual, "expected": (!ok).then_some(expected),
        })
    );
    ExitCode::from(u8::from(!ok))
}

fn replay(events: Vec<Event>) -> Option<Vec<Observation>> {
    let mut switches = Switches::default();
    let mut lookups: HashMap<String, Option<Ticket>> = HashMap::new();
    let mut batches: HashMap<String, Vec<Apply>> = HashMap::new();
    let mut observed = Vec::new();
    for event in events {
        match event {
            Event::Wheel {
                target,
                owner,
                steps,
                save_as,
            } => {
                let ticket = switches.wheel(target, owner, steps);
                if lookups.insert(save_as, ticket).is_some() {
                    return None;
                }
            }
            Event::Lookup {
                ticket,
                inventory,
                at_ms,
            } => {
                let outcome = lookups
                    .get(&ticket)?
                    .as_ref()
                    .and_then(|ticket| switches.complete_lookup(ticket, &inventory, at_ms));
                observed.push(match outcome {
                    Some(Ok(choice)) => Observation::Preview { choice },
                    Some(Err(status)) => Observation::Rejected { status },
                    None => Observation::Stale,
                });
            }
            Event::Select {
                target,
                owner,
                choice,
                at_ms,
            } => {
                switches.select(target, owner, choice, at_ms);
            }
            Event::Poll { at_ms, save_as } => {
                let batch = switches.take_due(at_ms);
                observed.push(Observation::Due {
                    choices: batch
                        .iter()
                        .map(|apply| Selection {
                            target: apply.ticket.target.clone(),
                            choice: apply.choice.clone(),
                        })
                        .collect(),
                });
                if batches.insert(save_as, batch).is_some() {
                    return None;
                }
            }
            Event::Authorize {
                batch,
                index,
                inventory,
            } => {
                let apply = batches.get(&batch)?.get(index)?;
                observed.push(match switches.authorize(apply, &inventory) {
                    Ok(()) => Observation::Authorized,
                    Err(status) => Observation::Rejected { status },
                });
            }
            Event::Complete { batch, index } => {
                let apply = batches.get(&batch)?.get(index)?;
                observed.push(if switches.complete_apply(apply) {
                    Observation::Completed
                } else {
                    Observation::Stale
                });
            }
            Event::CancelOwner { owner } => switches.cancel_owner(owner),
            Event::RemoveEndpoint { direction, id } => switches.remove_endpoint(direction, &id),
            Event::Invalidate => switches.invalidate(),
            Event::Stop => switches.stop(),
        }
    }
    Some(observed)
}
