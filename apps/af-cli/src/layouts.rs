use std::{ffi::OsString, process::ExitCode};

use af_components::{
    CATALOG, LAYOUT_PROPERTIES, Layout, LayoutError, PresetId, STEP_DIP, Surface, card_geometry,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn components() -> ExitCode {
    report(
        "components-list",
        true,
        json!({
            "step_dip": STEP_DIP, "units": CATALOG, "layout_properties": LAYOUT_PROPERTIES,
            "languages": ["zh-Hans", "zh-Hant", "en", "vi"],
        }),
    )
}

pub fn run(args: &[OsString]) -> ExitCode {
    match args {
        [action, json] if action == "presets" && json == "--json" => {
            let presets = PresetId::ALL.map(|preset| json!({
                "id": preset, "mode": preset.mode(), "name": preset.name(), "layout": preset.materialize(),
            }));
            report("layout-presets", true, json!({ "presets": presets }))
        }
        [action, flag, file, rest @ ..] if action == "validate" && flag == "--file" => {
            let capacity = match rest {
                [json] if json == "--json" => None,
                [flag, value, json] if flag == "--capacity" && json == "--json" => {
                    match value.to_str().and_then(|value| value.parse::<u16>().ok()) {
                        Some(value) => Some(value),
                        None => return super::usage_error(),
                    }
                }
                _ => return super::usage_error(),
            };
            let mut layout: Layout = match super::read_fixture(file) {
                Ok(layout) => layout,
                Err(code) => return code,
            };
            if let Err(error) = layout.normalize().and_then(|()| layout.validate(capacity)) {
                return report("layout-validate", false, json!({ "error": error }));
            }
            let geometry = match &layout.surface {
                Surface::DesktopCard { slots } => card_geometry(slots).ok(),
                _ => None,
            };
            report(
                "layout-validate",
                true,
                json!({ "layout": layout, "card_geometry": geometry }),
            )
        }
        [action, flag, file, json]
            if action == "replay" && flag == "--fixture" && json == "--json" =>
        {
            match super::read_fixture(file) {
                Ok(fixture) => replay(fixture),
                Err(code) => code,
            }
        }
        _ => super::usage_error(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    case_id: String,
    initial: Layout,
    steps: Vec<Step>,
    expected_layout: Layout,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    candidate: Layout,
    available_steps: Option<u16>,
    expected_error: Option<LayoutError>,
}

fn replay(fixture: Fixture) -> ExitCode {
    let Fixture {
        case_id,
        initial: mut current,
        steps,
        expected_layout,
    } = fixture;
    if case_id.trim().is_empty() || steps.is_empty() || current.normalize().is_err() {
        return super::usage_error();
    }
    let mut ok = true;
    let mut outcomes = Vec::with_capacity(steps.len());
    for Step {
        mut candidate,
        available_steps,
        expected_error,
    } in steps
    {
        let error = if candidate.surface.mode() == current.surface.mode() {
            candidate
                .normalize()
                .and_then(|()| candidate.validate(available_steps))
                .err()
        } else {
            Some(LayoutError::PresetMode)
        };
        ok &= error == expected_error;
        if error.is_none() {
            current = candidate;
        }
        outcomes.push(error);
    }
    ok &= current == expected_layout;
    report(
        &case_id,
        ok,
        json!({ "outcomes": outcomes, "layout": current }),
    )
}

fn report(case_id: &str, ok: bool, result: Value) -> ExitCode {
    println!(
        "{}",
        json!({
            "protocol_version": af_contract::PROTOCOL_VERSION, "protocol_schema": af_contract::Schema::Schema1,
            "case_id": case_id, "status": if ok {"passed"} else {"failed"}, "ok": ok, "result": result,
        })
    );
    ExitCode::from(u8::from(!ok))
}
