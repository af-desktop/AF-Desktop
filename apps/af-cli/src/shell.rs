//! 在终端内按行分派已有命令。

use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

pub(super) fn run(interactive: bool) -> ExitCode {
    match session(interactive) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Terminal unavailable: {error}");
            ExitCode::from(3)
        }
    }
}

fn session(interactive: bool) -> io::Result<ExitCode> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    if interactive {
        writeln!(stdout, "af-cli {}  |  help  |  exit", super::VERSION)?;
    }
    let mut status = ExitCode::SUCCESS;
    let mut line = String::new();
    loop {
        if interactive {
            write!(stdout, "af> ")?;
            stdout.flush()?;
        }
        line.clear();
        if stdin.read_line(&mut line)? == 0 {
            return Ok(status);
        }
        let Some(args) = arguments(line.trim_end_matches(['\r', '\n'])) else {
            eprintln!("Unclosed double quote.");
            status = ExitCode::from(2);
            continue;
        };
        match args.as_slice() {
            [] => {}
            [command] if command == "exit" => return Ok(status),
            [command] if command == "help" => {
                println!("{}", super::USAGE);
                status = ExitCode::SUCCESS;
            }
            _ => {
                status = super::dispatch(&args);
            }
        }
    }
}

fn arguments(line: &str) -> Option<Vec<OsString>> {
    let mut args = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.next_if_eq(&'"').is_some() => word.push('"'),
            '"' => {
                quoted = !quoted;
                started = true;
            }
            ch if ch.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut word).into());
                    started = false;
                }
            }
            ch => {
                word.push(ch);
                started = true;
            }
        }
    }
    if quoted {
        return None;
    }
    if started {
        args.push(word.into());
    }
    Some(args)
}

#[cfg(test)]
mod tests {
    use super::arguments;

    #[test]
    fn parses_quoted_windows_paths_and_preserves_empty_arguments() {
        assert_eq!(
            arguments(
                r#"lyrics search --folder "C:\Music Library\" --title "A ""B""" --artist """#
            )
            .unwrap(),
            [
                "lyrics",
                "search",
                "--folder",
                r"C:\Music Library\",
                "--title",
                r#"A "B""#,
                "--artist",
                "",
            ]
        );
        assert!(arguments(r#"lyrics search --folder "C:\Music Library"#).is_none());
    }
}
