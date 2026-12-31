use std::ffi::OsStr;
use std::process::ExitCode;

use af_media::netease::{TrackMetadata, resolve_track};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(untagged)]
enum Fixture {
    Directory(af_media::replay::Fixture),
    NetEase(NetEaseFixture),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetEaseFixture {
    case_id: String,
    metadata_checks: Vec<MetadataCheck>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MetadataCheck {
    playing_list: Option<String>,
    fm_queue: Option<String>,
    identity: String,
    expected_title: Option<String>,
    expected: Option<TrackMetadata>,
}

#[derive(Serialize)]
struct MetadataMismatch<'a> {
    step: usize,
    expected: &'a Option<TrackMetadata>,
    actual: Option<TrackMetadata>,
}

pub(super) fn run(path: &OsStr) -> ExitCode {
    match super::read_fixture(path) {
        Ok(Fixture::Directory(fixture)) => {
            let case_id = fixture.case_id.clone();
            report(&case_id, af_media::replay::run(fixture))
        }
        Ok(Fixture::NetEase(fixture)) => report(&fixture.case_id, fixture.run()),
        Err(code) => code,
    }
}

impl NetEaseFixture {
    fn run(&self) -> Result<Vec<MetadataMismatch<'_>>, &'static str> {
        if self.case_id.trim().is_empty() || self.metadata_checks.is_empty() {
            return Err("fixture needs a case ID and at least one metadata check");
        }
        Ok(self
            .metadata_checks
            .iter()
            .enumerate()
            .filter_map(|(index, check)| {
                let actual = resolve_track(
                    check.playing_list.as_deref().map(str::as_bytes),
                    check.fm_queue.as_deref().map(str::as_bytes),
                    &check.identity,
                    check.expected_title.as_deref(),
                );
                (actual != check.expected).then_some(MetadataMismatch {
                    step: index + 1,
                    expected: &check.expected,
                    actual,
                })
            })
            .collect())
    }
}

fn report(case_id: &str, mismatches: Result<Vec<impl Serialize>, &'static str>) -> ExitCode {
    let mismatches = match mismatches {
        Ok(mismatches) => mismatches,
        Err(error) => {
            eprintln!("Invalid fixture: {error}");
            return ExitCode::from(2);
        }
    };
    let ok = mismatches.is_empty();
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": 1, "case_id": case_id, "status": if ok { "passed" } else { "failed" },
            "ok": ok, "mismatches": mismatches,
        })
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
