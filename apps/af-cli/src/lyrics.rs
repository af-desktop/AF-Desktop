use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::ExitCode;

use af_lyrics::arbitration::{
    self, LocalEvidence, OnlinePlan, OnlineResult, Selection, Source, SourceSettings,
};
use af_lyrics::{Document, ParseOptions};
use serde::Deserialize;

mod retrieval_replay;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParseFixture {
    case_id: String,
    lyrics: String,
    translation: Option<String>,
    romanization: Option<String>,
    duration_ms: Option<u64>,
    title: Option<String>,
    artist: Option<String>,
    filter_info_lines: Option<bool>,
    #[serde(default)]
    hide_instrumental: bool,
    expected: Document,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArbitrationFixture {
    case_id: String,
    registered: Vec<Source>,
    settings: SourceSettings,
    playback_source: String,
    local: Option<LocalEvidence>,
    completed: Vec<OnlineResult>,
    expected_plan: OnlinePlan,
    expected_online: Option<OnlineResult>,
    expected: Selection,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LrclibFixture {
    case_id: String,
    title: String,
    artist: String,
    album: String,
    duration_ms: Option<u64>,
    lrclib_response: serde_json::Value,
    expected: Option<LrclibExpected>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct LrclibExpected {
    score: u8,
    document: Option<Document>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetEaseFixture {
    case_id: String,
    netease_legacy: Option<serde_json::Value>,
    netease_word_level: Option<serde_json::Value>,
    duration_ms: Option<u64>,
    #[serde(default)]
    hide_instrumental: bool,
    expected: Option<NetEaseExpected>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum NetEaseExpected {
    Available { document: Document },
    ConfirmedNoLyrics,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Fixture {
    Parse(ParseFixture),
    Arbitration(ArbitrationFixture),
    Retrieval(retrieval_replay::Fixture),
    Lrclib(LrclibFixture),
    NetEase(NetEaseFixture),
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let result = match args {
        [inspect, live, json] if inspect == "inspect" && live == "--live" && json == "--json" => {
            return super::live("lyrics-inspect", af_contract::Command::LyricsInspect);
        }
        [document, live, json]
            if document == "document" && live == "--live" && json == "--json" =>
        {
            return super::live("lyrics-document", af_contract::Command::LyricsDocument);
        }
        [test_source, options @ .., live, json]
            if test_source == "test-source" && live == "--live" && json == "--json" =>
        {
            return parse_test_source(options).map_or_else(super::usage_error, |command| {
                super::live("lyrics-test-source", command)
            });
        }
        [replay, flag, path, json]
            if replay == "replay" && flag == "--fixture" && json == "--json" =>
        {
            run_fixture(path)
        }
        [parse, options @ .., json] if parse == "parse" && json == "--json" => run_parse(options),
        [search, options @ .., json] if search == "search" && json == "--json" => {
            run_search(options)
        }
        _ => Err(super::usage_error()),
    };
    result.unwrap_or_else(|code| code)
}

fn run_fixture(path: &OsStr) -> Result<ExitCode, ExitCode> {
    let fixture: Fixture = super::read_fixture(path)?;
    let case_id = match &fixture {
        Fixture::Parse(fixture) => &fixture.case_id,
        Fixture::Arbitration(fixture) => &fixture.case_id,
        Fixture::Retrieval(fixture) => &fixture.case_id,
        Fixture::Lrclib(fixture) => &fixture.case_id,
        Fixture::NetEase(fixture) => &fixture.case_id,
    };
    if case_id.trim().is_empty() {
        eprintln!("Invalid fixture: missing case ID");
        return Err(ExitCode::from(2));
    }
    match fixture {
        Fixture::Parse(fixture) => replay_parse(fixture),
        Fixture::Arbitration(fixture) => Ok(replay_arbitration(&fixture)),
        Fixture::Retrieval(fixture) => retrieval_replay::run(fixture),
        Fixture::Lrclib(fixture) => Ok(replay_lrclib(fixture)),
        Fixture::NetEase(fixture) => Ok(replay_netease(fixture)),
    }
}

fn replay_netease(fixture: NetEaseFixture) -> ExitCode {
    use af_lyrics::retrieval::Resolution;

    let legacy = fixture.netease_legacy.map(|body| body.to_string());
    let word_level = fixture.netease_word_level.map(|body| body.to_string());
    let actual = af_lyrics::netease::resolve(
        legacy.as_deref().map(str::as_bytes),
        word_level.as_deref().map(str::as_bytes),
        ParseOptions {
            duration_ms: fixture.duration_ms,
            hide_instrumental: fixture.hide_instrumental,
            ..ParseOptions::default()
        },
    );
    let ok = match (&actual, &fixture.expected) {
        (Some(Resolution::Available(actual)), Some(NetEaseExpected::Available { document })) => {
            actual.as_ref() == document
        }
        (Some(Resolution::ConfirmedNoLyrics), Some(NetEaseExpected::ConfirmedNoLyrics))
        | (None, None) => true,
        _ => false,
    };
    let result = actual.map(|resolution| match resolution {
        Resolution::Available(document) => serde_json::json!({
            "status": "available", "document": document.as_ref(),
        }),
        Resolution::ConfirmedNoLyrics => serde_json::json!({ "status": "confirmed_no_lyrics" }),
    });
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": 1, "case_id": fixture.case_id, "status": if ok { "passed" } else { "failed" },
            "ok": ok, "result": result, "expected": (!ok).then_some(fixture.expected).flatten(),
        })
    );
    ExitCode::from(u8::from(!ok))
}

fn replay_lrclib(fixture: LrclibFixture) -> ExitCode {
    let body = fixture.lrclib_response.to_string();
    let result = af_lyrics::lrclib::resolve(
        body.as_bytes(),
        &fixture.album,
        ParseOptions {
            title: Some(&fixture.title),
            artist: Some(&fixture.artist),
            duration_ms: fixture.duration_ms,
            ..ParseOptions::default()
        },
    );
    let actual = result.as_ref().map(|matched| {
        let document = match &matched.resolution {
            af_lyrics::retrieval::Resolution::Available(document) => Some(document.as_ref()),
            af_lyrics::retrieval::Resolution::ConfirmedNoLyrics => None,
        };
        (matched.score, document)
    });
    let expected = fixture
        .expected
        .as_ref()
        .map(|matched| (matched.score, matched.document.as_ref()));
    let ok = actual == expected;
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": 1, "case_id": fixture.case_id, "status": if ok { "passed" } else { "failed" },
            "ok": ok, "result": actual.map(|(score, document)| serde_json::json!({ "score": score, "document": document })),
            "expected": (!ok).then_some(fixture.expected).flatten(),
        })
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn replay_arbitration(fixture: &ArbitrationFixture) -> ExitCode {
    let plan = fixture.settings.online_plan(&fixture.registered);
    let online = arbitration::choose_online(&plan, &fixture.completed, &fixture.playback_source);
    let selected = arbitration::choose_result(fixture.settings.local_mode, fixture.local, online);
    let ok = plan == fixture.expected_plan
        && online == fixture.expected_online
        && selected == fixture.expected;
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": 1, "case_id": fixture.case_id, "status": if ok { "passed" } else { "failed" },
            "ok": ok, "plan": plan, "online": online, "selected": selected,
            "expected_plan": (!ok).then_some(&fixture.expected_plan),
            "expected_online": (!ok).then_some(fixture.expected_online).flatten(),
            "expected": (!ok).then_some(fixture.expected),
        })
    );
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn replay_parse(fixture: ParseFixture) -> Result<ExitCode, ExitCode> {
    let actual = parse(
        fixture.lyrics.as_bytes(),
        fixture.translation.as_ref().map(|text| text.as_bytes()),
        fixture.romanization.as_ref().map(|text| text.as_bytes()),
        ParseOptions {
            duration_ms: fixture.duration_ms,
            title: fixture.title.as_deref(),
            artist: fixture.artist.as_deref(),
            filter_info_lines: fixture.filter_info_lines.unwrap_or(true),
            hide_instrumental: fixture.hide_instrumental,
        },
    )?;
    let ok = actual == fixture.expected;
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": 1, "case_id": fixture.case_id, "status": if ok { "passed" } else { "failed" },
            "ok": ok, "document": actual, "expected": (!ok).then_some(fixture.expected),
        })
    );
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn run_parse(args: &[OsString]) -> Result<ExitCode, ExitCode> {
    let mut file = None;
    let mut translation = None;
    let mut romanization = None;
    let mut options = ParseOptions::default();
    let mut seen = HashSet::new();
    let (pairs, remainder) = args.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(super::usage_error());
    }
    for [flag, value] in pairs {
        let flag = flag
            .to_str()
            .filter(|flag| seen.insert(*flag))
            .ok_or_else(super::usage_error)?;
        match flag {
            "--file" => file = Some(value),
            "--translation" => translation = Some(value),
            "--romanization" => romanization = Some(value),
            _ => set_parse_option(&mut options, flag, value)?,
        }
    }
    let file = file.ok_or_else(super::usage_error)?;
    let read =
        |path: &OsString| super::read_file(path, "Lyrics file", af_lyrics::MAX_INPUT_BYTES as u64);
    let input = read(file)?;
    let translation = translation.map(read).transpose()?;
    let romanization = romanization.map(read).transpose()?;
    let document = parse(
        &input,
        translation.as_deref(),
        romanization.as_deref(),
        options,
    )?;
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": 1, "case_id": "lyrics-parse", "status": "passed", "ok": true, "document": document,
        })
    );
    Ok(ExitCode::SUCCESS)
}

fn run_search(args: &[OsString]) -> Result<ExitCode, ExitCode> {
    let (pairs, remainder) = args.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(super::usage_error());
    }
    let mut roots = Vec::new();
    let mut options = ParseOptions::default();
    let mut seen = HashSet::new();
    for [flag, value] in pairs {
        let flag = flag.to_str().ok_or_else(super::usage_error)?;
        if flag == "--folder" && !value.is_empty() {
            roots.push(PathBuf::from(value));
        } else if seen.insert(flag) {
            set_parse_option(&mut options, flag, value)?;
        } else {
            return Err(super::usage_error());
        }
    }
    if roots.is_empty() || options.title.is_none_or(|title| title.trim().is_empty()) {
        return Err(super::usage_error());
    }
    let found = af_lyrics::local::search(&roots, options, || false)
        .expect("CLI search is synchronous and has no cancellation probe");
    let found = found.map(|found| {
        serde_json::json!({
            "path": found.path.to_string_lossy(), "score": found.score,
            "confidence": found.confidence, "document": found.document,
        })
    });
    println!(
        "{}",
        serde_json::json!({
            "protocol_version": 1, "case_id": "lyrics-search", "status": "passed", "ok": true,
            "match": found,
        })
    );
    Ok(ExitCode::SUCCESS)
}

fn set_parse_option<'a>(
    options: &mut ParseOptions<'a>,
    flag: &str,
    value: &'a OsStr,
) -> Result<(), ExitCode> {
    let value = value.to_str().ok_or_else(super::usage_error)?;
    match flag {
        "--title" => options.title = Some(value),
        "--artist" => options.artist = Some(value),
        "--duration-ms" => {
            options.duration_ms = Some(value.parse().map_err(|_| super::usage_error())?)
        }
        "--filter-info-lines" => {
            options.filter_info_lines = value.parse().map_err(|_| super::usage_error())?
        }
        "--hide-instrumental" => {
            options.hide_instrumental = value.parse().map_err(|_| super::usage_error())?
        }
        _ => return Err(super::usage_error()),
    }
    Ok(())
}

fn parse(
    lyrics: &[u8],
    translation: Option<&[u8]>,
    romanization: Option<&[u8]>,
    options: ParseOptions<'_>,
) -> Result<Document, ExitCode> {
    af_lyrics::parse_with_options(lyrics, translation, romanization, options).map_err(|error| {
        eprintln!("Invalid lyrics: {error}");
        ExitCode::from(2)
    })
}

fn parse_test_source(args: &[OsString]) -> Option<af_contract::Command> {
    let (pairs, remainder) = args.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut source_id: Option<String> = None;
    let mut use_proxy: Option<Option<bool>> = None;
    for [flag, value] in pairs {
        let flag = flag.to_str()?;
        let value = value.to_str()?;
        match flag {
            "--source" if source_id.is_none() => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    return None;
                }
                source_id = Some(trimmed.to_owned());
            }
            "--proxy" if use_proxy.is_none() => {
                use_proxy = Some(Some(value.parse().ok()?));
            }
            _ => return None,
        }
    }
    Some(af_contract::Command::LyricsTestSource {
        source_id: source_id?,
        use_proxy: use_proxy.flatten(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_test_source_with_optional_proxy_override() {
        assert!(matches!(
            parse_test_source(&os(&["--source", "LRCLIB"])),
            Some(af_contract::Command::LyricsTestSource {
                source_id,
                use_proxy: None,
            }) if source_id == "LRCLIB"
        ));
        assert!(matches!(
            parse_test_source(&os(&["--proxy", "false", "--source", "AppleMusic"])),
            Some(af_contract::Command::LyricsTestSource {
                source_id,
                use_proxy: Some(false),
            }) if source_id == "AppleMusic"
        ));
        assert!(matches!(
            parse_test_source(&os(&["--source", "QQMusic", "--proxy", "true"])),
            Some(af_contract::Command::LyricsTestSource {
                source_id,
                use_proxy: Some(true),
            }) if source_id == "QQMusic"
        ));
        assert!(parse_test_source(&os(&[])).is_none());
        assert!(parse_test_source(&os(&["--source", "   "])).is_none());
        assert!(parse_test_source(&os(&["--source", "LRCLIB", "--proxy", "invalid"])).is_none());
        assert!(parse_test_source(&os(&["--source", "LRCLIB", "--source", "QQMusic"])).is_none());
    }
}
