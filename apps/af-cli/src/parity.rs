//! 汇总登记用例，沿用各领域的独立 CLI 入口和报告契约。

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    domain: String,
    fixture: PathBuf,
    artifact: String,
}

#[derive(Serialize)]
struct ResultCase {
    id: String,
    artifact: String,
    status: &'static str,
    report: Option<Value>,
}

pub(super) fn run() -> ExitCode {
    let registered: Vec<Case> = serde_json::from_str(include_str!("../fixtures/parity-cases.json"))
        .expect("parity case registry must be valid JSON");
    let executable = std::env::current_exe();
    let root = executable
        .as_deref()
        .ok()
        .and_then(Path::parent)
        .map(|directory| directory.join("parity-fixtures"))
        .filter(|directory| directory.is_dir())
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let mut ids = HashSet::new();
    let mut artifacts = HashSet::new();
    let mut cases = Vec::with_capacity(registered.len());
    for case in registered {
        let (status, report) =
            if !ids.insert(case.id.clone()) || !artifacts.insert(case.artifact.clone()) {
                eprintln!("Duplicate required parity case or artifact {}", case.id);
                ("failed", None)
            } else if let Ok(executable) = &executable {
                run_case(executable, &root, &case)
            } else {
                ("unavailable", None)
            };
        cases.push(ResultCase {
            id: case.id,
            artifact: case.artifact,
            status,
            report,
        });
    }
    let (status, code) = if cases.is_empty() || cases.iter().any(|case| case.status == "failed") {
        ("failed", 1)
    } else if cases.iter().any(|case| case.status == "unavailable") {
        ("unavailable", 3)
    } else {
        ("passed", 0)
    };
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": af_contract::PROTOCOL_VERSION,
            "case_id": "parity",
            "suite": "parity",
            "status": status,
            "ok": code == 0,
            "cases": cases,
        })
    );
    ExitCode::from(code)
}

fn run_case(executable: &Path, root: &Path, case: &Case) -> (&'static str, Option<Value>) {
    let fixture = root.join(&case.fixture);
    match std::fs::metadata(&fixture) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return ("failed", None),
        Err(error) => {
            eprintln!("Parity fixture {} unavailable: {error}", case.id);
            return if error.kind() == io::ErrorKind::NotFound {
                ("failed", None)
            } else {
                ("unavailable", None)
            };
        }
    }
    let output = Command::new(executable)
        .args(case_args(executable, &case.domain, &fixture))
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            eprintln!("Parity case {} could not start: {error}", case.id);
            return ("unavailable", None);
        }
    };
    let report = serde_json::from_slice::<Value>(&output.stdout).ok();
    if output.status.success()
        && report.as_ref().is_some_and(|report| {
            report["protocol_version"].as_u64() == Some(u64::from(af_contract::PROTOCOL_VERSION))
                && report["case_id"].as_str() == Some(case.id.as_str())
                && report["status"].as_str() == Some("passed")
                && report["ok"].as_bool() == Some(true)
        })
    {
        return ("passed", report);
    }
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    eprintln!(
        "Parity case {} returned {} {}",
        case.id,
        output.status,
        diagnostic.trim()
    );
    let status = if output.status.code() == Some(3) {
        "unavailable"
    } else {
        "failed"
    };
    (status, report)
}

fn case_args<'a>(executable: &Path, domain: &'a str, fixture: &'a Path) -> Vec<&'a OsStr> {
    let mut args = Vec::with_capacity(6);
    if af_contract::identity::is_unified_executable(executable) {
        args.push(OsStr::new(af_contract::identity::ROLE_CLI_ARG));
    }
    args.extend([
        OsStr::new(domain),
        OsStr::new("replay"),
        OsStr::new("--fixture"),
        fixture.as_os_str(),
        OsStr::new("--json"),
    ]);
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_args_prepends_cli_role_only_for_unified_executable() {
        let fixture = Path::new("fixture.json");
        assert_eq!(
            case_args(Path::new(r"C:\app\AF-Desktop.exe"), "media", fixture),
            vec![
                OsStr::new("--cli"),
                OsStr::new("media"),
                OsStr::new("replay"),
                OsStr::new("--fixture"),
                OsStr::new("fixture.json"),
                OsStr::new("--json"),
            ]
        );
        assert_eq!(
            case_args(Path::new(r"C:\app\af-cli.exe"), "media", fixture),
            vec![
                OsStr::new("media"),
                OsStr::new("replay"),
                OsStr::new("--fixture"),
                OsStr::new("fixture.json"),
                OsStr::new("--json"),
            ]
        );
    }
}
