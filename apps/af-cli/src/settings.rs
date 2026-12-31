use std::{ffi::OsString, process::ExitCode};

use af_contract::{Command, settings::Scope};

const PAGE_SCOPES: [Scope; 8] = [
    Scope::Display,
    Scope::Components,
    Scope::Appearance,
    Scope::Lyrics,
    Scope::Interaction,
    Scope::MediaAndNotifications,
    Scope::Application,
    Scope::Timer,
];

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match args {
        [action, json] if action == "pages" && json == "--json" => {
            let mut pages = vec![serde_json::json!({"id":"quick_start","reset_scope":null})];
            pages.extend(
                PAGE_SCOPES
                    .into_iter()
                    .map(|scope| serde_json::json!({"id":scope,"reset_scope":scope})),
            );
            println!(
                "{}",
                serde_json::json!({
                    "protocol_version": af_contract::PROTOCOL_VERSION, "case_id": "settings-pages",
                    "status": "passed", "ok": true, "pages": pages,
                })
            );
            ExitCode::SUCCESS
        }
        [action, mode, json] if action == "get" && mode == "--live" && json == "--json" => {
            super::live("settings-get", Command::SettingsGet)
        }
        [
            action,
            instance_flag,
            instance,
            revision_flag,
            revision,
            file,
            path,
            mode,
            json,
        ] if action == "apply"
            && instance_flag == "--instance"
            && revision_flag == "--revision"
            && file == "--file"
            && mode == "--live"
            && json == "--json" =>
        {
            let (Some(instance_id), Some(revision)) = (
                instance.to_str().filter(|id| !id.is_empty()),
                revision.to_str().and_then(|value| value.parse().ok()),
            ) else {
                return super::usage_error();
            };
            let mutation = match super::read_fixture(path) {
                Ok(mutation) => mutation,
                Err(code) => return code,
            };
            super::live(
                "settings-apply",
                Command::SettingsApply {
                    instance_id: instance_id.into(),
                    revision,
                    mutation,
                },
            )
        }
        [action, fixture, path, json]
            if action == "replay" && fixture == "--fixture" && json == "--json" =>
        {
            replay(path)
        }
        _ => super::usage_error(),
    }
}

#[cfg(windows)]
fn replay(path: &std::ffi::OsStr) -> ExitCode {
    use af_contract::settings::{ApplyStatus, Mutation, Origin, Snapshot};
    use af_runtime::settings::store::Store;
    use serde::{Deserialize, Serialize};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Fixture {
        case_id: String,
        events: Vec<Event>,
        expected: Vec<Observation>,
    }
    #[derive(Deserialize)]
    #[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
    enum Event {
        Apply { revision: u64, mutation: Mutation },
        Reopen,
        CorruptPrimary,
    }
    #[derive(Deserialize, PartialEq, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Observation {
        status: Option<ApplyStatus>,
        revision: u64,
        origin: Origin,
        theme: String,
        has_personal_defaults: bool,
    }
    impl Observation {
        fn new(status: Option<ApplyStatus>, snapshot: Snapshot) -> Self {
            Self {
                status,
                revision: snapshot.revision,
                origin: snapshot.origin,
                theme: snapshot.current.appearance.theme,
                has_personal_defaults: snapshot.has_personal_defaults,
            }
        }
    }
    fn exercise(events: Vec<Event>) -> std::io::Result<Vec<Observation>> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path().into())?;
        let mut observed = Vec::new();
        for event in events {
            match event {
                Event::Apply { revision, mutation } => {
                    let result = store.apply(revision, mutation)?;
                    observed.push(Observation::new(Some(result.status), result.snapshot));
                }
                Event::Reopen | Event::CorruptPrimary => {
                    drop(store);
                    if matches!(event, Event::CorruptPrimary) {
                        std::fs::write(dir.path().join("settings.json"), b"corrupt")?;
                    }
                    store = Store::open(dir.path().into())?;
                    observed.push(Observation::new(None, store.snapshot()));
                }
            }
        }
        Ok(observed)
    }
    let fixture: Fixture = match super::read_fixture(path) {
        Ok(fixture) => fixture,
        Err(code) => return code,
    };
    if fixture.case_id.trim().is_empty() || fixture.events.is_empty() || fixture.expected.is_empty()
    {
        eprintln!("Invalid settings fixture: missing case, events or expectations");
        return ExitCode::from(2);
    }
    let observed = match exercise(fixture.events) {
        Ok(observed) => observed,
        Err(error) => {
            eprintln!("Settings replay failed: {error}");
            return ExitCode::from(if error.kind() == std::io::ErrorKind::InvalidInput {
                2
            } else {
                3
            });
        }
    };
    let ok = observed == fixture.expected;
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": af_contract::PROTOCOL_VERSION, "case_id": fixture.case_id,
            "status": if ok { "passed" } else { "failed" }, "ok": ok,
            "observations": observed, "expected": (!ok).then_some(fixture.expected),
        })
    );
    ExitCode::from(u8::from(!ok))
}

#[cfg(not(windows))]
fn replay(_: &std::ffi::OsStr) -> ExitCode {
    eprintln!("Settings replay requires Windows");
    ExitCode::from(3)
}
