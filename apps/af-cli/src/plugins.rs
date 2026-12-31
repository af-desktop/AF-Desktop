//! 插件目录查询与安装启用状态实机控制入口。

use std::ffi::{OsStr, OsString};
use std::process::ExitCode;

use af_contract::Command;

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match args {
        [action, mode, json] if action == "list" && mode == "--live" && json == "--json" => {
            super::live("plugins-list", Command::PluginsList)
        }
        [action, rest @ ..] if action == "set" => live_control("plugins-set", parse_set(rest)),
        _ => super::usage_error(),
    }
}

fn live_control(case_id: &str, command: Option<Command>) -> ExitCode {
    command.map_or_else(super::usage_error, |command| super::live(case_id, command))
}

fn parse_identifier(raw: &OsStr) -> Option<String> {
    raw.to_str()
        .filter(|id| !id.is_empty() && id.len() <= 64)
        .map(str::to_owned)
}

fn parse_value<T: std::str::FromStr>(raw: &OsStr) -> Option<T> {
    raw.to_str()?.parse().ok()
}

fn parse_set(args: &[OsString]) -> Option<Command> {
    let [options @ .., live, json] = args else {
        return None;
    };
    if live != "--live" || json != "--json" {
        return None;
    }

    let mut instance_id: Option<String> = None;
    let mut plugin_id: Option<String> = None;
    let mut installed: Option<bool> = None;
    let mut enabled: Option<bool> = None;

    let mut idx = 0;
    while idx < options.len() {
        match options[idx].to_str()? {
            "--instance" => {
                if instance_id.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                instance_id = Some(parse_identifier(&options[idx + 1])?);
                idx += 2;
            }
            "--plugin" => {
                if plugin_id.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                plugin_id = Some(parse_identifier(&options[idx + 1])?);
                idx += 2;
            }
            "--installed" => {
                if installed.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                installed = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            "--enabled" => {
                if enabled.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                enabled = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            _ => return None,
        }
    }

    Some(Command::PluginSetState {
        instance_id: instance_id?,
        plugin_id: plugin_id?,
        installed: installed?,
        enabled: enabled?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os_args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn parse_set_handles_valid_and_invalid_arguments() {
        let command = parse_set(&os_args(&[
            "--instance",
            "inst-1",
            "--plugin",
            "timer",
            "--installed",
            "true",
            "--enabled",
            "false",
            "--live",
            "--json",
        ]))
        .expect("valid plugins set args");
        assert!(matches!(
            command,
            Command::PluginSetState {
                ref instance_id,
                ref plugin_id,
                installed: true,
                enabled: false,
            } if instance_id == "inst-1" && plugin_id == "timer"
        ));

        assert!(
            parse_set(&os_args(&[
                "--instance",
                "inst-1",
                "--plugin",
                "timer",
                "--installed",
                "true",
                "--live",
                "--json",
            ]))
            .is_none()
        );
        assert!(
            parse_set(&os_args(&[
                "--instance",
                "inst-1",
                "--plugin",
                "",
                "--installed",
                "true",
                "--enabled",
                "true",
                "--live",
                "--json",
            ]))
            .is_none()
        );
        assert!(
            parse_set(&os_args(&[
                "--instance",
                "inst-1",
                "--plugin",
                "timer",
                "--installed",
                "1",
                "--enabled",
                "true",
                "--live",
                "--json",
            ]))
            .is_none()
        );
    }
}
