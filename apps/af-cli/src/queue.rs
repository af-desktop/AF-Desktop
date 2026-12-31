//! 媒体播放队列实机查询与控制入口。

use std::ffi::{OsStr, OsString};
use std::process::ExitCode;

use af_contract::{Command, queue::QueueCommand};

pub(super) fn run(args: &[OsString]) -> ExitCode {
    match args {
        [action, mode, json] if action == "inspect" && mode == "--live" && json == "--json" => {
            super::live("queue-inspect", Command::QueueInspect)
        }
        [action, rest @ ..] if action == "jump" => live_control("queue-jump", parse_jump(rest)),
        [action, rest @ ..] if action == "shuffle" => {
            live_control("queue-shuffle", parse_shuffle(rest))
        }
        _ => super::usage_error(),
    }
}

fn live_control(case_id: &str, command: Option<Command>) -> ExitCode {
    command.map_or_else(super::usage_error, |command| super::live(case_id, command))
}

fn parse_instance_id(raw: &OsStr) -> Option<String> {
    raw.to_str()
        .filter(|id| !id.is_empty() && id.len() <= 64)
        .map(str::to_owned)
}

fn parse_non_empty(raw: &OsStr) -> Option<String> {
    raw.to_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn parse_value<T: std::str::FromStr>(raw: &OsStr) -> Option<T> {
    raw.to_str()?.parse().ok()
}

fn parse_jump(args: &[OsString]) -> Option<Command> {
    let [options @ .., live, json] = args else {
        return None;
    };
    if live != "--live" || json != "--json" {
        return None;
    }

    let mut instance_id: Option<String> = None;
    let mut queue_revision: Option<i64> = None;
    let mut track_id: Option<String> = None;

    let mut idx = 0;
    while idx < options.len() {
        match options[idx].to_str()? {
            "--instance" => {
                if instance_id.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                instance_id = Some(parse_instance_id(&options[idx + 1])?);
                idx += 2;
            }
            "--revision" => {
                if queue_revision.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                queue_revision = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            "--track-id" => {
                if track_id.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                track_id = Some(parse_non_empty(&options[idx + 1])?);
                idx += 2;
            }
            _ => return None,
        }
    }

    Some(Command::QueueControl {
        instance_id: instance_id?,
        command: QueueCommand::Jump {
            queue_revision: queue_revision?,
            track_id: track_id?,
        },
    })
}

fn parse_shuffle(args: &[OsString]) -> Option<Command> {
    let [options @ .., live, json] = args else {
        return None;
    };
    if live != "--live" || json != "--json" {
        return None;
    }

    let mut instance_id: Option<String> = None;
    let mut queue_revision: Option<i64> = None;
    let mut shuffle: Option<bool> = None;

    let mut idx = 0;
    while idx < options.len() {
        match options[idx].to_str()? {
            "--instance" => {
                if instance_id.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                instance_id = Some(parse_instance_id(&options[idx + 1])?);
                idx += 2;
            }
            "--revision" => {
                if queue_revision.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                queue_revision = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            "--enabled" => {
                if shuffle.is_some() || idx + 1 >= options.len() {
                    return None;
                }
                shuffle = Some(parse_value(&options[idx + 1])?);
                idx += 2;
            }
            _ => return None,
        }
    }

    Some(Command::QueueControl {
        instance_id: instance_id?,
        command: QueueCommand::SetShuffle {
            queue_revision: queue_revision?,
            shuffle: shuffle?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os_args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn parse_jump_handles_valid_and_invalid_arguments() {
        let command = parse_jump(&os_args(&[
            "--instance",
            "inst-1",
            "--revision",
            "7",
            "--track-id",
            "track-9",
            "--live",
            "--json",
        ]))
        .expect("valid jump args");
        assert!(matches!(
            command,
            Command::QueueControl {
                ref instance_id,
                command: QueueCommand::Jump {
                    queue_revision: 7,
                    ref track_id,
                },
            } if instance_id == "inst-1" && track_id == "track-9"
        ));

        assert!(
            parse_jump(&os_args(&[
                "--instance",
                "inst-1",
                "--revision",
                "not-a-number",
                "--track-id",
                "track-9",
                "--live",
                "--json",
            ]))
            .is_none()
        );
        assert!(
            parse_jump(&os_args(&[
                "--instance",
                "inst-1",
                "--revision",
                "7",
                "--live",
                "--json",
            ]))
            .is_none()
        );
        assert!(
            parse_jump(&os_args(&[
                "--instance",
                "inst-1",
                "--revision",
                "7",
                "--track-id",
                "",
                "--live",
                "--json",
            ]))
            .is_none()
        );
    }

    #[test]
    fn parse_shuffle_handles_valid_and_invalid_arguments() {
        let command = parse_shuffle(&os_args(&[
            "--enabled",
            "true",
            "--revision",
            "3",
            "--instance",
            "inst-2",
            "--live",
            "--json",
        ]))
        .expect("valid shuffle args");
        assert!(matches!(
            command,
            Command::QueueControl {
                ref instance_id,
                command: QueueCommand::SetShuffle {
                    queue_revision: 3,
                    shuffle: true,
                },
            } if instance_id == "inst-2"
        ));

        assert!(
            parse_shuffle(&os_args(&[
                "--instance",
                "inst-2",
                "--revision",
                "3",
                "--enabled",
                "yes",
                "--live",
                "--json",
            ]))
            .is_none()
        );
        assert!(
            parse_shuffle(&os_args(&[
                "--instance",
                "inst-2",
                "--revision",
                "3",
                "--enabled",
                "false",
                "--json",
            ]))
            .is_none()
        );
    }
}
