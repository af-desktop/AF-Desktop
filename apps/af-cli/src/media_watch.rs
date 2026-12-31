use std::ffi::OsString;
use std::process::ExitCode;

use af_contract::{Failure, MAX_MEDIA_EVENTS, media::Cursor};

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let [options @ .., live, json] = args else {
        return super::usage_error();
    };
    if live != "--live" || json != "--json" {
        return super::usage_error();
    }
    let (count, options) = match options {
        [flag, value, rest @ ..] if flag == "--count" => {
            let Some(count) = value
                .to_str()
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|count| (1..=MAX_MEDIA_EVENTS).contains(count))
            else {
                return super::usage_error();
            };
            (count, rest)
        }
        _ => (1, options),
    };
    let cursor = match options {
        [] => None,
        [after, sequence, instance, id] if after == "--after" && instance == "--instance" => {
            let Some(sequence) = sequence.to_str().and_then(|value| value.parse().ok()) else {
                return super::usage_error();
            };
            let Some(instance_id) = id.to_str().filter(|id| !id.is_empty() && id.len() <= 64)
            else {
                return super::usage_error();
            };
            Some(Cursor {
                instance_id: instance_id.to_owned(),
                sequence,
            })
        }
        _ => return super::usage_error(),
    };
    let (code, status, events) = match af_client::watch_media(cursor, count) {
        Ok(Ok(events))
            if events.len() == count && events.iter().all(|event| event.snapshot.is_some()) =>
        {
            (0, "passed", events)
        }
        Ok(Ok(events)) => (3, "unavailable", events),
        Ok(Err(Failure::Contract(error))) => {
            eprintln!("Media subscription contract error: {error}");
            return ExitCode::from(2);
        }
        Ok(Err(Failure::Rejected(error))) => {
            eprintln!("Media subscription rejected: {error}");
            (1, "failed", Vec::new())
        }
        Ok(Err(Failure::Unavailable(error))) => {
            eprintln!("Media subscription unavailable: {error}");
            (3, "unavailable", Vec::new())
        }
        Err(error) => {
            eprintln!("Media subscription unavailable: {error}");
            (3, "unavailable", Vec::new())
        }
    };
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": af_contract::PROTOCOL_VERSION,
            "case_id": "media-watch",
            "status": status,
            "ok": code == 0,
            "events": events,
        })
    );
    ExitCode::from(code)
}
