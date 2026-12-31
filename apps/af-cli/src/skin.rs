//! 共享皮肤列表查询与外部皮肤 JSON 校验入口。

use std::ffi::{OsStr, OsString};
use std::process::ExitCode;

use af_contract::PROTOCOL_VERSION;
use af_skin::{FOLLOW_SYSTEM_ID, Skin};
use serde::Serialize;

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match args {
        [action, json] if action == "list" && json == "--json" => list(),
        [action, file, path, json]
            if action == "validate" && file == "--file" && !path.is_empty() && json == "--json" =>
        {
            validate(path)
        }
        _ => super::usage_error(),
    }
}

#[derive(Serialize)]
struct BuiltinSummary {
    id: String,
    name_key: String,
    name_zh: String,
    is_dark: bool,
    high_contrast: bool,
    step_dip: u16,
}

impl From<Skin> for BuiltinSummary {
    fn from(skin: Skin) -> Self {
        Self {
            id: skin.id,
            name_key: skin.name_key,
            name_zh: skin.name_zh,
            is_dark: skin.is_dark,
            high_contrast: skin.high_contrast,
            step_dip: skin.step_dip,
        }
    }
}

fn list() -> ExitCode {
    let skins: Vec<BuiltinSummary> = Skin::builtins()
        .into_iter()
        .map(BuiltinSummary::from)
        .collect();
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": PROTOCOL_VERSION,
            "case_id": "skin-list",
            "status": "passed",
            "ok": true,
            "default_id": FOLLOW_SYSTEM_ID,
            "skins": skins,
        })
    );
    ExitCode::SUCCESS
}

fn validate(path: &OsStr) -> ExitCode {
    let bytes = match super::read_file(path, "Skin", super::MAX_FIXTURE_BYTES) {
        Ok(bytes) => bytes,
        Err(code) => return code,
    };
    let raw = match String::from_utf8(bytes) {
        Ok(raw) => raw,
        Err(error) => {
            println!(
                "{}",
                serde_json::json!({
                    "protocol_version": PROTOCOL_VERSION,
                    "case_id": "skin-validate",
                    "status": "failed",
                    "ok": false,
                    "error": format!("Skin file is not valid UTF-8: {error}"),
                })
            );
            return ExitCode::from(1);
        }
    };
    match Skin::from_json_str(&raw) {
        Ok(skin) => {
            let glass_enabled = skin.surface_card.is_glass() || skin.surface_taskbar.is_glass();
            println!(
                "{}",
                serde_json::json!({
                    "protocol_version": PROTOCOL_VERSION,
                    "case_id": "skin-validate",
                    "status": "passed",
                    "ok": true,
                    "skin": {
                        "schema": skin.schema,
                        "id": skin.id,
                        "name_key": skin.name_key,
                        "name_zh": skin.name_zh,
                        "is_dark": skin.is_dark,
                        "high_contrast": skin.high_contrast,
                        "step_dip": skin.step_dip,
                        "glass_enabled": glass_enabled,
                        "bloom_enabled": skin.bloom.enabled,
                    },
                })
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!(
                "{}",
                serde_json::json!({
                    "protocol_version": PROTOCOL_VERSION,
                    "case_id": "skin-validate",
                    "status": "failed",
                    "ok": false,
                    "error": error,
                })
            );
            ExitCode::from(1)
        }
    }
}
