use std::ffi::{OsStr, OsString};
use std::process::ExitCode;

use af_contract::{
    Command,
    update::{Decision, ReadyPackage, Version},
};
use af_runtime::update;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(super) fn live_command(args: &[OsString]) -> Option<(&'static str, Command)> {
    let [command @ .., mode, json] = args else {
        return None;
    };
    if mode != "--live" || json != "--json" {
        return None;
    }
    let instance = |value: &OsStr| {
        value
            .to_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let version = |value: &OsStr| {
        value
            .to_str()?
            .parse::<Version>()
            .ok()
            .map(|value| value.to_string())
    };
    match command {
        [action] if action == "status" => Some(("update-status", Command::UpdateStatus)),
        [action] if action == "check" => Some(("update-check", Command::UpdateCheck)),
        [action, flag, id] if action == "cancel" && flag == "--instance" => Some((
            "update-cancel",
            Command::UpdateCancel {
                instance_id: instance(id)?,
            },
        )),
        [action, flag, id, version_flag, target]
            if action == "download" && flag == "--instance" && version_flag == "--version" =>
        {
            Some((
                "update-download",
                Command::UpdateDownload {
                    instance_id: instance(id)?,
                    version: version(target)?,
                },
            ))
        }
        [action, flag, id, version_flag, target, hash_flag, digest]
            if action == "install"
                && flag == "--instance"
                && version_flag == "--version"
                && hash_flag == "--sha256" =>
        {
            let digest = digest.to_str()?;
            if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            Some((
                "update-install",
                Command::UpdateInstall {
                    instance_id: instance(id)?,
                    package: ReadyPackage {
                        version: version(target)?,
                        sha256: digest.to_ascii_lowercase(),
                    },
                },
            ))
        }
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    case_id: String,
    scenarios: Vec<Scenario>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    current: String,
    installed: bool,
    manifest: Value,
    expected: Output,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum Output {
    Invalid,
    Checked {
        version: String,
        decision: Decision,
        packages: usize,
        declared_size: Option<u64>,
    },
}

pub(super) fn replay(path: &OsStr) -> ExitCode {
    let fixture: Fixture = match super::read_fixture(path) {
        Ok(fixture) => fixture,
        Err(code) => return code,
    };
    if fixture.case_id.trim().is_empty() || fixture.scenarios.is_empty() {
        eprintln!("Invalid update fixture: missing case or scenarios");
        return ExitCode::from(2);
    }
    let mut ok = true;
    let mut observations = Vec::with_capacity(fixture.scenarios.len());
    for scenario in fixture.scenarios {
        let Ok(current) = scenario.current.parse::<Version>() else {
            eprintln!("Invalid update fixture current version");
            return ExitCode::from(2);
        };
        let observed =
            update::parse_value(&scenario.manifest).map_or(Output::Invalid, |manifest| {
                let decision = manifest
                    .decision(current, scenario.installed)
                    .expect("parsed manifest version");
                Output::Checked {
                    version: manifest.version,
                    decision,
                    packages: manifest.packages.len(),
                    declared_size: manifest.packages.iter().find_map(|package| package.size),
                }
            });
        ok &= observed == scenario.expected;
        observations.push(observed);
    }
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": af_contract::PROTOCOL_VERSION,
            "case_id": fixture.case_id,
            "status": if ok { "passed" } else { "failed" },
            "ok": ok,
            "observations": observations,
        })
    );
    ExitCode::from(u8::from(!ok))
}
