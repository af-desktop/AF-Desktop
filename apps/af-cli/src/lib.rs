//! 离线验证和实机请求入口。诊断写 stderr，机器报告写 stdout。

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Read};
use std::process::ExitCode;

use af_contract::{
    Command, Failure, PROTOCOL_VERSION, Reply,
    media::{MediaAction, MediaTarget},
};

mod audio_replay;
mod input;
mod layouts;
mod lyrics;
mod media_replay;
mod media_watch;
mod metrics;
mod notifications;
mod parity;
mod plugins;
mod queue;
mod settings;
mod shell;
mod skin;
mod spectrum_replay;
mod timer;
mod update;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const USAGE: &str = "Usage: af-cli [shell | --help | --version | verify --suite <smoke|parity> --json | taskbar replay --fixture <file> --json | media replay --fixture <file> --json | media list --live --json | app <status|stop> --live --json]\n\
    af-cli media <select|artwork> --target <key> --instance <id> --generation <n> --live --json\n\
    af-cli media watch [--count <n>] [--after <n> --instance <id>] --live --json\n\
    af-cli media control <play|pause|toggle|stop|next|previous|seek|cycle-repeat> [--position-ms <n>] --target <key> --instance <id> --generation <n> --live --json\n\
    af-cli lyrics parse --file <file> [--translation <file>] [--romanization <file>] [--duration-ms <n>] [--title <text>] [--artist <text>] [--filter-info-lines <bool>] [--hide-instrumental <bool>] --json\n\
    af-cli lyrics search --folder <dir> [--folder <dir> ...] --title <text> [--artist <text>] [--duration-ms <n>] [--filter-info-lines <bool>] [--hide-instrumental <bool>] --json\n\
    af-cli lyrics replay --fixture <file> --json\n\
    af-cli lyrics inspect --live --json\n\
    af-cli lyrics document --live --json\n\
    af-cli lyrics test-source --source <id> [--proxy <true|false>] --live --json\n\
    af-cli audio replay --fixture <file> --json\n\
    af-cli spectrum replay --fixture <file> --json\n\
    af-cli spectrum inspect [--endpoint <id> --instance <id> | --all-applications | --follow-media | --media-application] [--bands <n>] --live --json\n\
    af-cli metrics replay --fixture <file> --json\n\
    af-cli metrics inspect [--gpu] --live --json\n\
    af-cli input replay --fixture <file> --json\n\
    af-cli input inspect --live --json\n\
    af-cli taskbar inspect --live --json\n\
    af-cli notifications replay --fixture <file> --json\n\
    af-cli notifications inspect --live --json\n\
    af-cli app startup --live --json\n\
    af-cli app startup <enable|disable> --instance <id> --live --json\n\
    af-cli diagnostics inspect --live --json\n\
    af-cli diagnostics export --output <new-directory> [--json]\n\
    af-cli diagnostics prune --instance <id> --live --json\n\
    af-cli diagnostics home [--refresh] --live --json\n\
    af-cli diagnostics memory <standard|deep> --instance <id> --live --json\n\
    af-cli update replay --fixture <file> --json\n\
    af-cli update <status|check> --live --json\n\
    af-cli update download --instance <id> --version <version> --live --json\n\
    af-cli update install --instance <id> --version <version> --sha256 <digest> --live --json\n\
    af-cli update cancel --instance <id> --live --json\n\
    af-cli settings get --live --json\n\
    af-cli settings pages --json\n\
    af-cli settings apply --instance <id> --revision <n> --file <mutation.json> --live --json\n\
    af-cli settings replay --fixture <file> --json\n\
    af-cli components list --json\n\
    af-cli layout presets --json\n\
    af-cli layout validate --file <layout.json> [--capacity <steps>] --json\n\
    af-cli layout replay --fixture <file> --json\n\
    af-cli timer replay --fixture <file> --json\n\
    af-cli timer status --live --json\n\
    af-cli timer start --instance <id> --mode <countdown|stopwatch|pomodoro> [--duration-ms <ms>] [--focus-ms <ms>] [--short-break-ms <ms>] [--long-break-ms <ms>] [--long-break-every <n>] [--auto-advance] --live --json\n\
    af-cli timer <pause|resume|reset|skip> --instance <id> [--generation <n>] --live --json\n\
    af-cli timer adjust --instance <id> --delta-ms <signed_ms> [--generation <n>] --live --json\n\
    af-cli timer watch [--after <instance_id>:<seq>] [--count <1..8>] [--timeout-ms <ms>] --live --json\n\
    af-cli queue inspect --live --json\n\
    af-cli queue jump --instance <id> --revision <n> --track-id <id> --live --json\n\
    af-cli queue shuffle --instance <id> --revision <n> --enabled <bool> --live --json\n\
    af-cli plugins list --live --json\n\
    af-cli plugins set --instance <id> --plugin <id> --installed <bool> --enabled <bool> --live --json\n\
    af-cli skin list --json\n\
    af-cli skin validate --file <skin.json> --json\n\
    af-cli audio <devices|sessions|applications|bluetooth|spatial-settings> --live --json\n\
    af-cli audio battery --device <id> --instance <id> --live --json\n\
    af-cli audio spatial --endpoint <id> --instance <id> --live --json\n\
    af-cli audio volume --application <id> --instance <id> --percent <n> --live --json\n\
    af-cli audio mute --application <id> --instance <id> --muted <bool> --live --json\n\
    af-cli audio set-default <output|input> --endpoint <id> --instance <id> [--communications] --live --json\n\
    af-cli audio route <output|input> --application <id> --instance <id> [--endpoint <id> | --follow-default] --live --json";
const MAX_FIXTURE_BYTES: u64 = 1_048_576;

pub fn run_from_args(args: &[OsString]) -> ExitCode {
    let _log = af_diagnostics::init(af_diagnostics::Process::Cli);
    let shell_requested = matches!(args, [option] if option == "shell");
    if args.is_empty() || shell_requested {
        let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
        if interactive || shell_requested {
            return shell::run(interactive);
        }
    }
    dispatch(args)
}

fn read_file(path: &OsStr, label: &str, max_bytes: u64) -> Result<Vec<u8>, ExitCode> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(max_bytes + 1).read_to_end(&mut bytes))
        .map_err(|error| {
            eprintln!("{label} unavailable: {error}");
            ExitCode::from(3)
        })?;
    if bytes.len() as u64 > max_bytes {
        eprintln!("{label} exceeds 1 MiB");
        return Err(ExitCode::from(2));
    }
    Ok(bytes)
}

fn read_fixture<T: serde::de::DeserializeOwned>(path: &OsStr) -> Result<T, ExitCode> {
    serde_json::from_slice(&read_file(path, "Fixture", MAX_FIXTURE_BYTES)?).map_err(|error| {
        eprintln!("Invalid fixture: {error}");
        ExitCode::from(2)
    })
}

fn live(case_id: &str, command: Command) -> ExitCode {
    let protocol_version = PROTOCOL_VERSION;
    let protocol_schema = af_contract::Schema::Schema1;
    let unavailable = |error: &dyn std::fmt::Display| {
        eprintln!("Runtime unavailable: {error}");
        println!(
            "{}",
            serde_json::json!({"protocol_version": protocol_version, "protocol_schema": protocol_schema, "case_id": case_id, "status": "unavailable", "ok": false})
        );
        ExitCode::from(3)
    };
    match af_client::query(command) {
        Ok(Ok(result)) => {
            let (status, code) = match &result {
                Reply::AudioApplicationControlled { result } => audio_status(result.status),
                Reply::AudioDefaultChanged { result } => audio_status(result.status),
                Reply::AudioApplicationRouted { result } => audio_status(result.status),
                Reply::SettingsApplied { result, .. }
                    if result.status == af_contract::settings::ApplyStatus::Conflict =>
                {
                    ("failed", 1)
                }
                Reply::Update { snapshot, .. } => match snapshot.state {
                    af_contract::update::State::Unavailable => ("unavailable", 3),
                    af_contract::update::State::Failed => ("failed", 1),
                    _ => ("passed", 0),
                },
                _ => ("passed", 0),
            };
            println!(
                "{}",
                serde_json::json!({"protocol_version": protocol_version, "protocol_schema": protocol_schema, "case_id": case_id, "status": status, "ok": code == 0, "result": result})
            );
            ExitCode::from(code)
        }
        Ok(Err(Failure::Contract(error))) => {
            eprintln!("Runtime contract error: {error}");
            ExitCode::from(2)
        }
        Ok(Err(failure)) => {
            let problem = failure.problem();
            let unavailable = matches!(&failure, Failure::Unavailable(_));
            let status = if unavailable { "unavailable" } else { "failed" };
            eprintln!("Runtime request failed: {problem}");
            println!(
                "{}",
                serde_json::json!({"protocol_version": protocol_version, "protocol_schema": protocol_schema, "case_id": case_id,
                    "status": status, "ok": false, "error_code": failure.code(), "request_id": problem.request_id})
            );
            ExitCode::from(if unavailable { 3 } else { 1 })
        }
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            eprintln!("Runtime contract error: {error}");
            ExitCode::from(2)
        }
        Err(error) => unavailable(&error),
    }
}

fn export_diagnostics(path: &OsStr, json: bool) -> ExitCode {
    let Some(logs) = af_diagnostics::directory() else {
        return ExitCode::from(3);
    };
    match af_diagnostics::export(&logs, std::path::Path::new(path)) {
        Ok(report) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({"protocol_version": PROTOCOL_VERSION, "case_id": "diagnostics-export", "status": "passed", "ok": true, "result": report})
                );
            } else {
                println!("Diagnostic files exported: {}", report.files.len());
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Diagnostic export failed: {error}");
            if json {
                println!(
                    "{}",
                    serde_json::json!({"protocol_version": PROTOCOL_VERSION, "case_id": "diagnostics-export", "status": "failed", "ok": false})
                );
            }
            ExitCode::from(1)
        }
    }
}

fn audio_status(status: af_audio::device::Status) -> (&'static str, u8) {
    use af_audio::device::Status;
    match status {
        Status::Applied | Status::Unchanged => ("passed", 0),
        Status::Unavailable | Status::Unsupported => ("unavailable", 3),
        _ => ("failed", 1),
    }
}

fn media_target(args: &[OsString]) -> Option<MediaTarget> {
    let [
        target_flag,
        key,
        instance_flag,
        instance_id,
        generation_flag,
        generation,
        live,
        json,
    ] = args
    else {
        return None;
    };
    if target_flag != "--target"
        || instance_flag != "--instance"
        || generation_flag != "--generation"
        || live != "--live"
        || json != "--json"
        || key.is_empty()
        || instance_id.is_empty()
    {
        return None;
    }
    Some(MediaTarget {
        key: key.to_str()?.into(),
        instance_id: instance_id.to_str()?.into(),
        generation: generation.to_str()?.parse().ok()?,
    })
}

fn media_control(operation: &OsStr, args: &[OsString]) -> Option<Command> {
    let operation = match operation.to_str()? {
        "play" => MediaAction::Play,
        "pause" => MediaAction::Pause,
        "toggle" => MediaAction::Toggle,
        "stop" => MediaAction::Stop,
        "next" => MediaAction::Next,
        "previous" => MediaAction::Previous,
        "seek" => MediaAction::Seek,
        "cycle-repeat" => MediaAction::CycleRepeat,
        _ => return None,
    };
    let (position_ms, args) = if operation == MediaAction::Seek {
        let [flag, value, tail @ ..] = args else {
            return None;
        };
        if flag != "--position-ms" {
            return None;
        }
        (Some(value.to_str()?.parse().ok()?), tail)
    } else {
        (None, args)
    };
    Some(Command::MediaControl {
        target: media_target(args)?,
        operation,
        position_ms,
    })
}

fn usage_error() -> ExitCode {
    eprintln!("Unsupported arguments. {USAGE}");
    ExitCode::from(2)
}

fn audio_application_control(action: &OsStr, args: &[OsString]) -> Option<Command> {
    use af_audio::volume::Change;

    let [
        application,
        id,
        instance,
        instance_id,
        setting,
        value,
        mode,
        json,
    ] = args
    else {
        return None;
    };
    if application != "--application"
        || id.is_empty()
        || instance != "--instance"
        || instance_id.is_empty()
        || mode != "--live"
        || json != "--json"
    {
        return None;
    }
    let change = match action.to_str()? {
        "volume" if setting == "--percent" => Change::Volume {
            percent: value.to_str()?.parse().ok()?,
        },
        "mute" if setting == "--muted" => Change::Mute {
            muted: value.to_str()?.parse().ok()?,
        },
        _ => return None,
    };
    Some(Command::AudioApplicationControl {
        instance_id: instance_id.to_str()?.into(),
        application_id: id.to_str()?.into(),
        change,
    })
}

fn audio_set_default(args: &[OsString]) -> Option<Command> {
    let [flow, endpoint, id, instance, instance_id, flags @ ..] = args else {
        return None;
    };
    if endpoint != "--endpoint"
        || id.is_empty()
        || instance != "--instance"
        || instance_id.is_empty()
    {
        return None;
    }
    let direction = audio_direction(flow)?;
    let communications = match flags {
        [live, json] if live == "--live" && json == "--json" => false,
        [flag, live, json]
            if flag == "--communications" && live == "--live" && json == "--json" =>
        {
            true
        }
        _ => return None,
    };
    Some(Command::AudioSetDefault {
        instance_id: instance_id.to_str()?.into(),
        endpoint_id: id.to_str()?.into(),
        direction,
        communications,
    })
}

fn audio_direction(flow: &OsStr) -> Option<af_audio::device::Direction> {
    use af_audio::device::Direction;
    match flow.to_str()? {
        "output" => Some(Direction::Output),
        "input" => Some(Direction::Input),
        _ => None,
    }
}

fn audio_route(args: &[OsString]) -> Option<Command> {
    use af_audio::device::Choice;

    let [flow, application, id, instance, instance_id, flags @ ..] = args else {
        return None;
    };
    if application != "--application"
        || id.is_empty()
        || instance != "--instance"
        || instance_id.is_empty()
    {
        return None;
    }
    let choice = match flags {
        [live, json] if live == "--live" && json == "--json" => None,
        [flag, live, json]
            if flag == "--follow-default" && live == "--live" && json == "--json" =>
        {
            Some(Choice::FollowDefault)
        }
        [flag, endpoint, live, json]
            if flag == "--endpoint"
                && !endpoint.is_empty()
                && live == "--live"
                && json == "--json" =>
        {
            Some(Choice::Endpoint {
                id: endpoint.to_str()?.into(),
            })
        }
        _ => return None,
    };
    Some(Command::AudioApplicationRoute {
        instance_id: instance_id.to_str()?.into(),
        application_id: id.to_str()?.into(),
        direction: audio_direction(flow)?,
        choice,
    })
}

fn spectrum_inspect(args: &[OsString]) -> Option<Command> {
    use af_audio::spectrum::DEFAULT_BANDS;
    use af_contract::spectrum::Target;

    let [options @ .., mode, json] = args else {
        return None;
    };
    if mode != "--live" || json != "--json" {
        return None;
    }
    let (options, band_count) = match options {
        [target @ .., flag, count] if flag == "--bands" => (target, count.to_str()?.parse().ok()?),
        _ => (options, DEFAULT_BANDS),
    };
    let target = match options {
        [] => Target::SystemDefault,
        [option] if option == "--all-applications" => Target::AllApplications,
        [option] if option == "--follow-media" => Target::FollowMedia,
        [option] if option == "--media-application" => Target::MediaApplication,
        [endpoint, id, instance, instance_id]
            if endpoint == "--endpoint" && instance == "--instance" =>
        {
            Target::Endpoint {
                instance_id: instance_id.to_str()?.into(),
                endpoint_id: id.to_str()?.into(),
            }
        }
        _ => return None,
    };
    Some(Command::SpectrumInspect { target, band_count })
}

fn dispatch(args: &[OsString]) -> ExitCode {
    match args {
        [] => println!("{USAGE}"),
        [option] if option == "--help" || option == "-h" => println!("{USAGE}"),
        [option] if option == "--version" || option == "-V" => println!("af-cli {VERSION}"),
        [audio, action, mode, json] if audio == "audio" && mode == "--live" && json == "--json" => {
            return match action.to_str() {
                Some("devices") => live("audio-devices", Command::AudioDevices),
                Some("sessions") => live("audio-sessions", Command::AudioSessions),
                Some("applications") => live("audio-applications", Command::AudioApplications),
                Some("bluetooth") => live("audio-bluetooth", Command::AudioBluetoothDevices),
                Some("spatial-settings") => {
                    live("audio-spatial-settings", Command::AudioOpenSoundSettings)
                }
                _ => usage_error(),
            };
        }
        [audio, action, target, id, instance, instance_id, mode, json]
            if audio == "audio"
                && instance == "--instance"
                && mode == "--live"
                && json == "--json" =>
        {
            let (Some(id), Some(instance_id)) = (id.to_str(), instance_id.to_str()) else {
                return usage_error();
            };
            if id.is_empty() || instance_id.is_empty() {
                return usage_error();
            }
            return match (action.to_str(), target.to_str()) {
                (Some("spatial"), Some("--endpoint")) => live(
                    "audio-spatial",
                    Command::AudioSpatial {
                        instance_id: instance_id.into(),
                        endpoint_id: id.into(),
                    },
                ),
                (Some("battery"), Some("--device")) => live(
                    "audio-battery",
                    Command::AudioBluetoothBattery {
                        instance_id: instance_id.into(),
                        device_id: id.into(),
                    },
                ),
                _ => usage_error(),
            };
        }
        [audio, action, args @ ..]
            if audio == "audio" && (action == "volume" || action == "mute") =>
        {
            return audio_application_control(action, args).map_or_else(usage_error, |command| {
                live("audio-application-control", command)
            });
        }
        [audio, action, args @ ..] if audio == "audio" && action == "set-default" => {
            return audio_set_default(args)
                .map_or_else(usage_error, |command| live("audio-set-default", command));
        }
        [audio, action, args @ ..] if audio == "audio" && action == "route" => {
            return audio_route(args)
                .map_or_else(usage_error, |command| live("audio-route", command));
        }
        [audio, replay, fixture, path, json]
            if audio == "audio"
                && replay == "replay"
                && fixture == "--fixture"
                && json == "--json" =>
        {
            return audio_replay::run(path);
        }
        [domain, args @ ..] if domain == "lyrics" => return lyrics::run(args),
        [domain, args @ ..] if domain == "metrics" => return metrics::run(args),
        [domain, args @ ..] if domain == "plugins" => return plugins::run(args),
        [domain, args @ ..] if domain == "queue" => return queue::run(args),
        [domain, args @ ..] if domain == "settings" => return settings::run(args),
        [domain, args @ ..] if domain == "skin" => return skin::run(args),
        [domain, args @ ..] if domain == "timer" => return timer::run(args),
        [domain, action, json]
            if domain == "components" && action == "list" && json == "--json" =>
        {
            return layouts::components();
        }
        [domain, args @ ..] if domain == "layout" => return layouts::run(args),
        [domain, action, fixture, path, json]
            if domain == "input"
                && action == "replay"
                && fixture == "--fixture"
                && json == "--json" =>
        {
            return input::replay(path);
        }
        [domain, action, mode, json]
            if domain == "input" && action == "inspect" && mode == "--live" && json == "--json" =>
        {
            return live("input-inspect", Command::InputInspect);
        }
        [domain, action, fixture, path, json]
            if domain == "update"
                && action == "replay"
                && fixture == "--fixture"
                && json == "--json" =>
        {
            return update::replay(path);
        }
        [domain, args @ ..] if domain == "update" => {
            return update::live_command(args)
                .map_or_else(usage_error, |(id, command)| live(id, command));
        }
        [domain, action, fixture, path, json]
            if domain == "notifications"
                && action == "replay"
                && fixture == "--fixture"
                && json == "--json" =>
        {
            return notifications::replay(path);
        }
        [domain, action, mode, json]
            if domain == "notifications"
                && action == "inspect"
                && mode == "--live"
                && json == "--json" =>
        {
            return live("notifications-inspect", Command::NotificationsInspect);
        }
        [spectrum, inspect, args @ ..] if spectrum == "spectrum" && inspect == "inspect" => {
            return spectrum_inspect(args)
                .map_or_else(usage_error, |command| live("spectrum-inspect", command));
        }
        [spectrum, replay, fixture, path, json]
            if spectrum == "spectrum"
                && replay == "replay"
                && fixture == "--fixture"
                && json == "--json" =>
        {
            return spectrum_replay::run(path);
        }
        [media, list, mode, json]
            if media == "media" && list == "list" && mode == "--live" && json == "--json" =>
        {
            return live("media-list", Command::MediaList);
        }
        [media, select, args @ ..] if media == "media" && select == "select" => {
            return media_target(args).map_or_else(usage_error, |target| {
                live("media-select", Command::MediaSelect { target })
            });
        }
        [media, watch, args @ ..] if media == "media" && watch == "watch" => {
            return media_watch::run(args);
        }
        [media, control, operation, args @ ..] if media == "media" && control == "control" => {
            return media_control(operation, args)
                .map_or_else(usage_error, |command| live("media-control", command));
        }
        [media, artwork, args @ ..] if media == "media" && artwork == "artwork" => {
            return media_target(args).map_or_else(usage_error, |target| {
                live("media-artwork", Command::MediaArtwork { target })
            });
        }
        [app, action, mode, json] if app == "app" && mode == "--live" && json == "--json" => {
            if action == "status" {
                return live("app-status", Command::Status);
            }
            if action == "stop" {
                return live("app-stop", Command::Stop);
            }
            if action == "startup" {
                return live("app-startup", Command::StartupGet);
            }
            return usage_error();
        }
        [diagnostics, inspect, mode, json]
            if diagnostics == "diagnostics"
                && inspect == "inspect"
                && mode == "--live"
                && json == "--json" =>
        {
            return live("diagnostics-inspect", Command::DiagnosticsInspect);
        }
        [diagnostics, export, output, path, rest @ ..]
            if diagnostics == "diagnostics"
                && export == "export"
                && output == "--output"
                && !path.is_empty() =>
        {
            return match rest {
                [] => export_diagnostics(path, false),
                [json] if json == "--json" => export_diagnostics(path, true),
                _ => usage_error(),
            };
        }
        [diagnostics, home, rest @ ..] if diagnostics == "diagnostics" && home == "home" => {
            let refresh = match rest {
                [mode, json] if mode == "--live" && json == "--json" => false,
                [flag, mode, json]
                    if flag == "--refresh" && mode == "--live" && json == "--json" =>
                {
                    true
                }
                _ => return usage_error(),
            };
            return live("diagnostics-home", Command::HomeInspect { refresh });
        }
        [diagnostics, memory, level, flag, id, mode, json]
            if diagnostics == "diagnostics"
                && memory == "memory"
                && flag == "--instance"
                && mode == "--live"
                && json == "--json" =>
        {
            let Some(instance_id) = id.to_str().filter(|id| !id.is_empty()) else {
                return usage_error();
            };
            let level = match level.to_str() {
                Some("standard") => af_contract::diagnostics::MemoryLevel::Standard,
                Some("deep") => af_contract::diagnostics::MemoryLevel::Deep,
                _ => return usage_error(),
            };
            return live(
                "diagnostics-memory",
                Command::DiagnosticsMemory {
                    instance_id: instance_id.to_owned(),
                    level,
                },
            );
        }
        [diagnostics, prune, flag, id, mode, json]
            if diagnostics == "diagnostics"
                && prune == "prune"
                && flag == "--instance"
                && mode == "--live"
                && json == "--json" =>
        {
            let Some(instance_id) = id.to_str().filter(|id| !id.is_empty()) else {
                return usage_error();
            };
            return live(
                "diagnostics-prune",
                Command::DiagnosticsPrune {
                    instance_id: instance_id.to_owned(),
                },
            );
        }
        [app, startup, action, flag, id, mode, json]
            if app == "app"
                && startup == "startup"
                && flag == "--instance"
                && mode == "--live"
                && json == "--json" =>
        {
            let Some(instance_id) = id.to_str().filter(|id| !id.is_empty()) else {
                return usage_error();
            };
            let enabled = match action.to_str() {
                Some("enable") => true,
                Some("disable") => false,
                _ => return usage_error(),
            };
            return live(
                "app-startup-set",
                Command::StartupSet {
                    instance_id: instance_id.to_owned(),
                    enabled,
                },
            );
        }
        [media, replay, fixture, path, json]
            if media == "media"
                && replay == "replay"
                && fixture == "--fixture"
                && json == "--json" =>
        {
            return media_replay::run(path);
        }
        [taskbar, inspect, mode, json]
            if taskbar == "taskbar"
                && inspect == "inspect"
                && mode == "--live"
                && json == "--json" =>
        {
            return live("taskbar-inspect", Command::TaskbarInspect);
        }
        [taskbar, replay, fixture, path, json]
            if taskbar == "taskbar"
                && replay == "replay"
                && fixture == "--fixture"
                && json == "--json" =>
        {
            let fixture: af_taskbar::Fixture = match read_fixture(path) {
                Ok(fixture) => fixture,
                Err(code) => return code,
            };
            let result = af_taskbar::replay(&fixture);
            println!(
                "{}",
                serde_json::json!({"protocol_version":1,"case_id":"taskbar-replay","status":if result.is_ok() {"passed"} else {"failed"},"ok":result.is_ok(),"layout":result.as_ref().ok(),"error":result.as_ref().err()})
            );
            if result.is_err() {
                return ExitCode::from(1);
            }
        }
        [verify, suite, smoke, json]
            if verify == "verify" && suite == "--suite" && smoke == "smoke" && json == "--json" =>
        {
            return run_smoke();
        }
        [verify, suite, parity, json]
            if verify == "verify"
                && suite == "--suite"
                && parity == "parity"
                && json == "--json" =>
        {
            return parity::run();
        }
        _ => return usage_error(),
    }
    ExitCode::SUCCESS
}

fn run_smoke() -> ExitCode {
    #[derive(serde::Serialize)]
    struct SmokeCase {
        id: &'static str,
        status: &'static str,
    }
    #[derive(serde::Serialize)]
    struct SmokeReport {
        protocol_version: u32,
        suite: &'static str,
        ok: bool,
        cases: [SmokeCase; 1],
        cli_version: &'static str,
    }

    let ok = smoke_contract_round_trip();
    let report = SmokeReport {
        protocol_version: PROTOCOL_VERSION,
        suite: "smoke",
        ok,
        cases: [SmokeCase {
            id: "cli-launch",
            status: if ok { "passed" } else { "failed" },
        }],
        cli_version: VERSION,
    };
    println!(
        "{}",
        serde_json::to_string(&report).expect("smoke report serializes")
    );
    ExitCode::from(u8::from(!ok))
}

fn smoke_contract_round_trip() -> bool {
    let sample = serde_json::json!({
        "protocol_version": PROTOCOL_VERSION,
        "protocol_schema": af_contract::Schema::Schema1,
        "request_id": "00000000-0000-4000-8000-000000000001",
        "command": Command::Status,
    });
    let Ok(request_bytes) = serde_json::to_vec(&sample) else {
        return false;
    };
    let Ok((id, decoded)) = af_contract::decode_request::<af_contract::Request>(&request_bytes)
    else {
        return false;
    };
    if !matches!(decoded.command, Command::Status) {
        return false;
    }
    let response = af_contract::Response::new(
        Some(id),
        Ok(Reply::Status {
            instance_id: "smoke".into(),
            runtime_version: VERSION.into(),
            protocol_version: PROTOCOL_VERSION,
            protocol_schema: af_contract::Schema::Schema1,
            build_version: af_diagnostics::BUILD_VERSION.into(),
            lifecycle: af_contract::LifecycleStatus::default(),
        }),
    );
    let Ok(response_bytes) = serde_json::to_vec(&response) else {
        return false;
    };
    let Ok(round_trip) = serde_json::from_slice::<af_contract::Response<Reply>>(&response_bytes)
    else {
        return false;
    };
    round_trip.protocol_version == PROTOCOL_VERSION
        && round_trip.protocol_schema == af_contract::Schema::Schema1
        && round_trip.request_id == Some(id)
        && matches!(
            round_trip.result,
            Ok(Reply::Status { ref instance_id, .. }) if instance_id == "smoke"
        )
}
