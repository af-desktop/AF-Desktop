//! 回放与实机共用同一媒体目录，夹具提供事件和逐步断言。

use serde::{Deserialize, Serialize};

use crate::{Directory, Observation, Policy, Selection};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixture {
    pub case_id: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    input: Event,
    expected: Outcome,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Event {
    Observe {
        observation: Observation,
        policy: Option<Policy>,
    },
    Select {
        key: String,
    },
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
struct Outcome {
    accepted: bool,
    selection: Selection,
}

#[derive(Serialize)]
pub struct Mismatch {
    step: usize,
    expected: Outcome,
    actual: Outcome,
}

pub fn run(fixture: Fixture) -> Result<Vec<Mismatch>, &'static str> {
    if fixture.case_id.trim().is_empty() || fixture.steps.is_empty() {
        return Err("fixture needs a case ID and at least one step");
    }
    let mut directory = Directory::default();
    let mut policy = Policy::default();
    let mut mismatches = Vec::new();
    for (index, step) in fixture.steps.into_iter().enumerate() {
        let accepted = match step.input {
            Event::Observe {
                observation,
                policy: next,
            } => {
                let next = next.unwrap_or_else(|| policy.clone());
                let accepted = directory.observe(observation, next.clone())?;
                if accepted {
                    policy = next;
                }
                accepted
            }
            Event::Select { key } => directory.select(&key),
        };
        let actual = Outcome {
            accepted,
            selection: directory.selection(),
        };
        if actual != step.expected {
            mismatches.push(Mismatch {
                step: index + 1,
                expected: step.expected,
                actual,
            });
        }
    }
    Ok(mismatches)
}
