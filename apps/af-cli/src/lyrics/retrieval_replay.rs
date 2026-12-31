use std::collections::HashMap;
use std::process::ExitCode;

use af_lyrics::retrieval::{Decision, Resolution, Retrieval, TrackKey};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Fixture {
    pub case_id: String,
    retrieval_steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Step {
    Select {
        track: Option<Track>,
    },
    Poll {
        now_ms: u64,
        playing: bool,
        expected: Poll,
    },
    Complete {
        now_ms: u64,
        ticket: String,
        result: Completion,
        accepted: bool,
    },
    ClearCache,
    SettingsChanged,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Track {
    session: String,
    source: String,
    title: String,
    artist: String,
    album: String,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Poll {
    Idle,
    Start { ticket: String },
    Pending,
    Paused,
    CoolingDown { remaining_ms: u64 },
    Exhausted,
    Available { end_ms: u64 },
    ConfirmedNoLyrics,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Completion {
    Available {
        lyrics: String,
        duration_ms: Option<u64>,
    },
    ConfirmedNoLyrics,
    TemporaryFailure,
}

fn invalid(message: &str) -> ExitCode {
    eprintln!("Invalid fixture: {message}");
    ExitCode::from(2)
}

pub(super) fn run(fixture: Fixture) -> Result<ExitCode, ExitCode> {
    if fixture.retrieval_steps.is_empty() {
        return Err(invalid("missing retrieval steps"));
    }
    let mut retrieval = Retrieval::default();
    let mut tickets = HashMap::new();
    let mut mismatch = None;
    for (index, step) in fixture.retrieval_steps.into_iter().enumerate() {
        let difference = match step {
            Step::Select { track } => {
                retrieval.select(track.map(|track| {
                    TrackKey::new(
                        &track.session,
                        &track.source,
                        &track.title,
                        &track.artist,
                        &track.album,
                    )
                }));
                None
            }
            Step::Poll {
                now_ms,
                playing,
                expected,
            } => {
                let actual = match retrieval.poll(now_ms, playing) {
                    Decision::Idle => Poll::Idle,
                    Decision::Start(ticket) => {
                        let label = if let Poll::Start { ticket: label } = &expected {
                            if label.trim().is_empty()
                                || tickets.insert(label.clone(), ticket).is_some()
                            {
                                return Err(invalid("empty or duplicate request ticket"));
                            }
                            label.clone()
                        } else {
                            String::new()
                        };
                        Poll::Start { ticket: label }
                    }
                    Decision::Pending => Poll::Pending,
                    Decision::Paused => Poll::Paused,
                    Decision::CoolingDown { remaining_ms } => Poll::CoolingDown { remaining_ms },
                    Decision::Exhausted => Poll::Exhausted,
                    Decision::Cached(Resolution::Available(document)) => Poll::Available {
                        end_ms: document
                            .lines
                            .last()
                            .expect("available timeline has lines")
                            .end_ms,
                    },
                    Decision::Cached(Resolution::ConfirmedNoLyrics) => Poll::ConfirmedNoLyrics,
                };
                (actual != expected).then(|| json!({ "expected": expected, "actual": actual }))
            }
            Step::Complete {
                now_ms,
                ticket,
                result,
                accepted,
            } => {
                let ticket = tickets
                    .get(&ticket)
                    .ok_or_else(|| invalid("unknown request ticket"))?;
                let result = match result {
                    Completion::Available {
                        lyrics,
                        duration_ms,
                    } => {
                        let document = af_lyrics::parse(lyrics.as_bytes(), None, None, duration_ms)
                            .map_err(|error| invalid(&error.to_string()))?;
                        let Some(resolution @ Resolution::Available(_)) =
                            Resolution::from_document(document)
                        else {
                            return Err(invalid("available result requires a lyric timeline"));
                        };
                        Some(resolution)
                    }
                    Completion::ConfirmedNoLyrics => Some(Resolution::ConfirmedNoLyrics),
                    Completion::TemporaryFailure => None,
                };
                let actual = retrieval.complete(ticket, result, now_ms);
                (actual != accepted)
                    .then(|| json!({ "expected_accepted": accepted, "actual_accepted": actual }))
            }
            Step::ClearCache => {
                retrieval.clear_cache();
                None
            }
            Step::SettingsChanged => {
                retrieval.settings_changed();
                None
            }
        };
        if let Some(difference) = difference {
            mismatch = Some(json!({ "step": index + 1, "difference": difference }));
            break;
        }
    }
    let ok = mismatch.is_none();
    println!(
        "{}",
        json!({
            "protocol_version": 1, "case_id": fixture.case_id,
            "status": if ok { "passed" } else { "failed" }, "ok": ok, "mismatch": mismatch,
        })
    );
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}
