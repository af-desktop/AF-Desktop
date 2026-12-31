use std::process::ExitCode;

use af_audio::device::Status;
use af_audio::volume::{
    Application, Change, Session, SessionKey, Snapshot, WriteResult, aggregate, classify, plan,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Fixture {
    pub case_id: String,
    sessions: Vec<Session>,
    application: Application,
    change: Change,
    write_results: Vec<WriteResult>,
    cancelled: bool,
    readback: Vec<Session>,
    expected: Report,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Report {
    applications: Vec<Snapshot>,
    writes: Vec<SessionWrite>,
    status: Status,
    readback: Option<Snapshot>,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct SessionWrite {
    session: SessionKey,
    volume_percent: Option<u8>,
    muted: Option<bool>,
}

pub(super) fn run(fixture: Fixture) -> ExitCode {
    let writes = plan(&fixture.sessions, &fixture.application, fixture.change);
    let planned = writes.len();
    let results = fixture.write_results.len();
    if results > planned || (!fixture.cancelled && results != planned) {
        eprintln!("Invalid fixture: audio write result count differs from the plan");
        return ExitCode::from(2);
    }
    let actual = Report {
        applications: aggregate(&fixture.sessions),
        writes: writes
            .into_iter()
            .map(|write| SessionWrite {
                session: write.key,
                volume_percent: write.volume_percent,
                muted: write.muted,
            })
            .collect(),
        status: classify(&fixture.write_results, fixture.cancelled),
        readback: aggregate(&fixture.readback)
            .into_iter()
            .find(|snapshot| snapshot.application == fixture.application),
    };
    super::report(fixture.case_id, actual, fixture.expected)
}
