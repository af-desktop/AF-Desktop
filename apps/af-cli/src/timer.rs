//! 计时器离线确定性重放与实机控制/总线订阅入口。

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::process::ExitCode;
use std::time::Duration;

use af_contract::{
    Command, ErrorCode, Failure, PROTOCOL_VERSION, Schema,
    bus::{
        Cursor as BusCursor, Event as BusEvent, MAX_BUS_EVENTS, Payload as BusPayload,
        Topic as BusTopic,
    },
    timer::{Action, EventKind, Mode, PomodoroConfig, PomodoroPhase, Snapshot, State},
};
use af_runtime::timer::Engine;
use serde::{Deserialize, Serialize};

const DEFAULT_WATCH_TIMEOUT_MS: u64 = 8_000;

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match args {
        [action, fixture, path, json]
            if action == "replay" && fixture == "--fixture" && json == "--json" =>
        {
            replay(path)
        }
        [action, mode, json] if action == "status" && mode == "--live" && json == "--json" => {
            super::live("timer-status", Command::TimerStatus)
        }
        [action, rest @ ..] if action == "start" => live_control("timer-start", parse_start(rest)),
        [action, rest @ ..] if action == "pause" => {
            live_control("timer-pause", parse_simple_control(Action::Pause, rest))
        }
        [action, rest @ ..] if action == "resume" => {
            live_control("timer-resume", parse_simple_control(Action::Resume, rest))
        }
        [action, rest @ ..] if action == "reset" => {
            live_control("timer-reset", parse_simple_control(Action::Reset, rest))
        }
        [action, rest @ ..] if action == "skip" => {
            live_control("timer-skip", parse_simple_control(Action::SkipPhase, rest))
        }
        [action, rest @ ..] if action == "adjust" => {
            live_control("timer-adjust", parse_adjust(rest))
        }
        [action, rest @ ..] if action == "watch" => watch(rest),
        _ => super::usage_error(),
    }
}

fn live_control(case_id: &str, command: Option<Command>) -> ExitCode {
    command.map_or_else(super::usage_error, |command| super::live(case_id, command))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    case_id: String,
    steps: Vec<Step>,
    expected: Vec<ExpectedStep>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Advance {
        mono_ms: u64,
        unix_ms: i64,
    },
    Apply {
        mono_ms: u64,
        unix_ms: i64,
        #[serde(default)]
        expected_generation: Option<u64>,
        action: Action,
    },
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct ExpectedStep {
    state: State,
    phase: Option<PomodoroPhase>,
    completed_focus_count: u32,
    generation: u64,
    elapsed_ms: u64,
    remaining_ms: Option<u64>,
    events: Vec<EventKind>,
    error_code: Option<ErrorCode>,
}

impl ExpectedStep {
    fn from_snapshot(
        snapshot: Snapshot,
        events: Vec<EventKind>,
        error_code: Option<ErrorCode>,
    ) -> Self {
        Self {
            state: snapshot.state,
            phase: snapshot.phase,
            completed_focus_count: snapshot.completed_focus_count,
            generation: snapshot.generation,
            elapsed_ms: snapshot.elapsed_ms,
            remaining_ms: snapshot.remaining_ms,
            events,
            error_code,
        }
    }
}

fn replay(path: &OsStr) -> ExitCode {
    let fixture: Fixture = match super::read_fixture(path) {
        Ok(fixture) => fixture,
        Err(code) => return code,
    };
    if fixture.case_id.trim().is_empty() || fixture.steps.is_empty() || fixture.expected.is_empty()
    {
        eprintln!("Invalid timer fixture: missing case, steps or expectations");
        return ExitCode::from(2);
    }

    let mut engine = Engine::new();
    let mut observations = Vec::with_capacity(fixture.steps.len());
    for step in fixture.steps {
        let observation = match step {
            Step::Advance { mono_ms, unix_ms } => {
                let events = engine
                    .advance_to(mono_ms, unix_ms)
                    .into_iter()
                    .map(|(kind, _)| kind)
                    .collect();
                ExpectedStep::from_snapshot(engine.snapshot(mono_ms, unix_ms), events, None)
            }
            Step::Apply {
                mono_ms,
                unix_ms,
                expected_generation,
                action,
            } => match engine.apply_with_events(action, expected_generation, mono_ms, unix_ms) {
                Ok((emitted, snapshot)) => {
                    let events = emitted.into_iter().map(|(kind, _)| kind).collect();
                    ExpectedStep::from_snapshot(snapshot, events, None)
                }
                Err((code, _)) => ExpectedStep::from_snapshot(
                    engine.snapshot(mono_ms, unix_ms),
                    Vec::new(),
                    Some(code),
                ),
            },
        };
        observations.push(observation);
    }

    let ok = observations == fixture.expected;
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": PROTOCOL_VERSION,
            "case_id": fixture.case_id,
            "status": if ok { "passed" } else { "failed" },
            "ok": ok,
            "observations": observations,
            "expected": (!ok).then_some(fixture.expected),
        })
    );
    ExitCode::from(u8::from(!ok))
}

fn parse_instance_id(raw: &OsStr) -> Option<String> {
    raw.to_str()
        .filter(|id| !id.is_empty() && id.len() <= 64)
        .map(str::to_owned)
}

fn parse_value<T: std::str::FromStr>(raw: &OsStr) -> Option<T> {
    raw.to_str()?.parse().ok()
}

fn parse_start(args: &[OsString]) -> Option<Command> {
    let [options @ .., live, json] = args else {
        return None;
    };
    if live != "--live" || json != "--json" {
        return None;
    }

    let mut instance_id: Option<String> = None;
    let mut mode_name: Option<&str> = None;
    let mut duration_ms: Option<u64> = None;
    let mut focus_ms: Option<u64> = None;
    let mut short_break_ms: Option<u64> = None;
    let mut long_break_ms: Option<u64> = None;
    let mut long_break_every: Option<u8> = None;
    let mut auto_advance = false;

    let mut idx = 0;
    while idx < options.len() {
        match options[idx].to_str()? {
            "--instance" => {
                if instance_id.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                instance_id = Some(parse_instance_id(&options[idx + 1])?);
                idx += 2;
            }
            "--mode" => {
                if mode_name.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                mode_name = Some(options[idx + 1].to_str()?);
                idx += 2;
            }
            "--duration-ms" => {
                if duration_ms.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                duration_ms = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            "--focus-ms" => {
                if focus_ms.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                focus_ms = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            "--short-break-ms" => {
                if short_break_ms.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                short_break_ms = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            "--long-break-ms" => {
                if long_break_ms.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                long_break_ms = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            "--long-break-every" => {
                if long_break_every.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                long_break_every = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            "--auto-advance" => {
                if auto_advance {
                    return None;
                }
                auto_advance = true;
                idx += 1;
            }
            _ => return None,
        }
    }

    let instance_id = instance_id?;
    let has_pomodoro_opts = focus_ms.is_some()
        || short_break_ms.is_some()
        || long_break_ms.is_some()
        || long_break_every.is_some()
        || auto_advance;

    let mode = match mode_name? {
        "countdown" => {
            if has_pomodoro_opts {
                return None;
            }
            match duration_ms {
                Some(duration_ms) => Mode::Countdown { duration_ms },
                None => Mode::default(),
            }
        }
        "stopwatch" => {
            if duration_ms.is_some() || has_pomodoro_opts {
                return None;
            }
            Mode::Stopwatch
        }
        "pomodoro" => {
            if duration_ms.is_some() {
                return None;
            }
            let mut config = PomodoroConfig::default();
            if let Some(ms) = focus_ms {
                config.focus_ms = ms;
            }
            if let Some(ms) = short_break_ms {
                config.short_break_ms = ms;
            }
            if let Some(ms) = long_break_ms {
                config.long_break_ms = ms;
            }
            if let Some(every) = long_break_every {
                config.long_break_every = every;
            }
            config.auto_advance = auto_advance;
            Mode::Pomodoro(config)
        }
        _ => return None,
    };

    Some(Command::TimerControl {
        instance_id,
        expected_generation: None,
        action: Action::Start { mode },
    })
}

fn parse_simple_control(action: Action, args: &[OsString]) -> Option<Command> {
    let [options @ .., live, json] = args else {
        return None;
    };
    if live != "--live" || json != "--json" {
        return None;
    }

    let mut instance_id: Option<String> = None;
    let mut expected_generation: Option<u64> = None;

    let mut idx = 0;
    while idx < options.len() {
        match options[idx].to_str()? {
            "--instance" => {
                if instance_id.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                instance_id = Some(parse_instance_id(&options[idx + 1])?);
                idx += 2;
            }
            "--generation" => {
                if expected_generation.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                expected_generation = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            _ => return None,
        }
    }

    Some(Command::TimerControl {
        instance_id: instance_id?,
        expected_generation,
        action,
    })
}

fn parse_adjust(args: &[OsString]) -> Option<Command> {
    let [options @ .., live, json] = args else {
        return None;
    };
    if live != "--live" || json != "--json" {
        return None;
    }

    let mut instance_id: Option<String> = None;
    let mut delta_ms: Option<i64> = None;
    let mut expected_generation: Option<u64> = None;

    let mut idx = 0;
    while idx < options.len() {
        match options[idx].to_str()? {
            "--instance" => {
                if instance_id.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                instance_id = Some(parse_instance_id(&options[idx + 1])?);
                idx += 2;
            }
            "--delta-ms" => {
                if delta_ms.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                delta_ms = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            "--generation" => {
                if expected_generation.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                expected_generation = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            _ => return None,
        }
    }

    Some(Command::TimerControl {
        instance_id: instance_id?,
        expected_generation,
        action: Action::AdjustDuration {
            delta_ms: delta_ms?,
        },
    })
}

fn parse_cursor(raw: &OsStr) -> Option<BusCursor> {
    let (instance_id, sequence) = raw.to_str()?.rsplit_once(':')?;
    if instance_id.is_empty() || instance_id.len() > 64 {
        return None;
    }
    let sequence = sequence.parse::<u64>().ok()?;
    Some(BusCursor {
        instance_id: instance_id.to_owned(),
        sequence,
    })
}

fn parse_watch(args: &[OsString]) -> Option<(Option<BusCursor>, usize, Duration)> {
    let [options @ .., live, json] = args else {
        return None;
    };
    if live != "--live" || json != "--json" {
        return None;
    }

    let mut after: Option<BusCursor> = None;
    let mut count: Option<usize> = None;
    let mut timeout_ms: Option<u64> = None;

    let mut idx = 0;
    while idx < options.len() {
        match options[idx].to_str()? {
            "--after" => {
                if after.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                after = Some(parse_cursor(&options[idx + 1])?);
                idx += 2;
            }
            "--count" => {
                if count.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                let parsed = parse_value::<usize>(&options[idx + 1])?;
                if !(1..=MAX_BUS_EVENTS).contains(&parsed) {
                    return None;
                }
                count = Some(parsed);
                idx += 2;
            }
            "--timeout-ms" => {
                if timeout_ms.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                let parsed = parse_value::<u64>(&options[idx + 1])?;
                if parsed == 0 {
                    return None;
                }
                timeout_ms = Some(parsed);
                idx += 2;
            }
            _ => return None,
        }
    }

    Some((
        after,
        count.unwrap_or(1),
        Duration::from_millis(timeout_ms.unwrap_or(DEFAULT_WATCH_TIMEOUT_MS)),
    ))
}

fn is_timer_event(event: &BusEvent) -> bool {
    matches!(event.payload, BusPayload::Timer { .. })
}

fn watch(args: &[OsString]) -> ExitCode {
    let Some((after, count, timeout)) = parse_watch(args) else {
        return super::usage_error();
    };
    let topics = BTreeSet::from([BusTopic::Timer]);
    let (code, status, events, error_code, request_id) =
        match af_client::watch_bus(topics, after, count, timeout) {
            Ok(Ok(events)) if events.len() == count && events.iter().all(is_timer_event) => {
                (0, "passed", events, None, None)
            }
            Ok(Ok(events)) => (3, "unavailable", events, None, None),
            Ok(Err(Failure::Contract(error))) => {
                eprintln!("Timer subscription contract error: {error}");
                return ExitCode::from(2);
            }
            Ok(Err(failure @ Failure::Rejected(_))) => {
                let problem = failure.problem();
                eprintln!("Timer subscription rejected: {problem}");
                (
                    1,
                    "failed",
                    Vec::new(),
                    Some(failure.code()),
                    problem.request_id,
                )
            }
            Ok(Err(failure @ Failure::Unavailable(_))) => {
                let problem = failure.problem();
                eprintln!("Timer subscription unavailable: {problem}");
                (
                    3,
                    "unavailable",
                    Vec::new(),
                    Some(failure.code()),
                    problem.request_id,
                )
            }
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                eprintln!("Timer subscription contract error: {error}");
                return ExitCode::from(2);
            }
            Err(error) => {
                eprintln!("Timer subscription unavailable: {error}");
                (3, "unavailable", Vec::new(), None, None)
            }
        };

    let mut report = serde_json::json!({
        "protocol_version": PROTOCOL_VERSION,
        "protocol_schema": Schema::Schema1,
        "case_id": "timer-watch",
        "status": status,
        "ok": code == 0,
        "events": events,
    });
    if let Some(error_code) = error_code {
        report["error_code"] = serde_json::json!(error_code);
    }
    if let Some(request_id) = request_id {
        report["request_id"] = serde_json::json!(request_id);
    }
    println!("{report}");
    ExitCode::from(code)
}
