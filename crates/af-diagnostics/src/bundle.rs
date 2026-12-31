//! 有限大小的本地诊断目录。只读取约定日志，并重新筛选已知字段。

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde_json::Value;

use crate::{BUILD_VERSION, Process, clock, os_build, writer};

const LIMIT: usize = 20 * 1024 * 1024;
const MAX_LINE: usize = 8 * 1024;
const MANIFEST_RESERVE: usize = 16 * 1024;

#[derive(Serialize)]
pub struct Export {
    pub schema: u32,
    pub redaction: u32,
    pub generated_at: String,
    pub build: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    pub files: Vec<Entry>,
}

#[derive(Serialize)]
pub struct Entry {
    pub name: String,
    pub bytes: usize,
}

/// 在新目录写入诊断包和 manifest。已有目标保持原样。
pub fn export(logs: &Path, output: &Path) -> io::Result<Export> {
    collect(logs, output, LIMIT)
}

pub fn export_from(logs: &Path) -> io::Result<PathBuf> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let root = logs.with_file_name("diagnostic-exports");
    fs::create_dir_all(&root)?;
    let output = root.join(format!(
        "{}-{}-{}",
        clock::now_unix_secs(),
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed),
    ));
    export(logs, &output)?;
    Ok(output)
}

pub fn export_local() -> io::Result<PathBuf> {
    let logs = crate::directory().ok_or_else(|| io::Error::other("Log directory unavailable"))?;
    export_from(&logs)
}

fn collect(logs: &Path, output: &Path, limit: usize) -> io::Result<Export> {
    fs::create_dir(output)?;
    let mut bundle = Export {
        schema: 1,
        redaction: 1,
        generated_at: clock::now_utc_rfc3339(),
        build: BUILD_VERSION,
        os: os_build(),
        arch: std::env::consts::ARCH,
        files: Vec::new(),
    };
    let mut remaining = limit.saturating_sub(MANIFEST_RESERVE);
    for index in 0..writer::FILE_COUNT {
        for process in Process::ALL {
            if remaining == 0 {
                break;
            }
            let source = writer::path(logs, process.filename(), index);
            let data = match recent_lines(&source, process, remaining) {
                Ok(data) => data,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if data.is_empty() {
                continue;
            }
            let name = source.file_name().unwrap();
            File::create_new(output.join(name))?.write_all(&data)?;
            remaining -= data.len();
            bundle.files.push(Entry {
                name: name.to_string_lossy().into_owned(),
                bytes: data.len(),
            });
        }
    }
    let manifest = serde_json::to_vec_pretty(&bundle).map_err(io::Error::other)?;
    if manifest.len() > limit {
        return Err(io::Error::other(
            "Diagnostic manifest exceeds the byte limit",
        ));
    }
    File::create_new(output.join("manifest.json"))?.write_all(&manifest)?;
    Ok(bundle)
}

fn recent_lines(source: &Path, process: Process, budget: usize) -> io::Result<Vec<u8>> {
    if !fs::symlink_metadata(source)?.file_type().is_file() {
        return Ok(Vec::new());
    }
    let mut file = File::open(source)?;
    let size = file.metadata()?.len();
    let start = size.saturating_sub(budget as u64);
    if start > 0 {
        file.seek(SeekFrom::Start(start - 1))?;
    }
    let mut input = Vec::new();
    file.take(budget as u64 + 1).read_to_end(&mut input)?;
    let mut lines = input.split(|byte| *byte == b'\n');
    if start > 0 {
        lines.next();
    }
    let mut output = Vec::new();
    for line in lines {
        if line.len() > MAX_LINE {
            continue;
        }
        let Ok(mut event) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let Some(fields) = event.as_object_mut() else {
            continue;
        };
        if fields.get("log_schema") != Some(&Value::from(1))
            || fields.get("process").and_then(Value::as_str) != Some(process.name())
        {
            continue;
        }
        fields.retain(|key, value| match key.as_str() {
            "log_schema" | "pid" | "client_pid" | "duration_ms" | "revision" => value.is_u64(),
            "thread" => {
                let Some(raw) = value.as_str() else {
                    return false;
                };
                *value = Value::String(sanitize_thread(raw));
                true
            }
            "ts" | "event" | "level" | "target" | "process" | "instance_id" | "request_id"
            | "command" | "result" | "error_code" | "build" | "os" => {
                value.as_str().is_some_and(safe_token)
            }
            "location" => value.as_str().is_some_and(crate::layer::safe_location),
            "backtrace" => safe_backtrace(value),
            _ => false,
        });
        let message = if fields.get("event").and_then(Value::as_str) == Some("AF-CRASH-001") {
            "Rust panic"
        } else {
            "Application event"
        };
        fields.insert("message".into(), Value::from(message));
        let mut clean = serde_json::to_vec(&event).map_err(io::Error::other)?;
        clean.push(b'\n');
        if output.len() + clean.len() <= budget {
            output.extend(clean);
        }
    }
    Ok(output)
}

fn safe_token(value: &str) -> bool {
    value.len() <= 80
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-.:+{}".contains(&byte))
}

fn sanitize_thread(value: &str) -> String {
    if value.is_empty() {
        return "unnamed".into();
    }
    value
        .bytes()
        .take(80)
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"_-.:+{}".contains(&byte) {
                byte as char
            } else {
                '_'
            }
        })
        .collect()
}

fn safe_backtrace(value: &Value) -> bool {
    value.as_array().is_some_and(|frames| {
        frames.len() <= 16
            && frames.iter().all(|frame| {
                frame.as_str().is_some_and(|symbol| {
                    !symbol.is_empty()
                        && symbol.len() <= 192
                        && symbol.bytes().all(|byte| {
                            (b' '..=b'~').contains(&byte) && !matches!(byte, b'/' | b'\\')
                        })
                })
            })
    })
}

#[cfg(test)]
#[test]
fn export_has_manifest_redacts_old_payloads_and_refuses_existing_destination() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("cli.jsonl"),
        "{\"log_schema\":1,\"process\":\"af-cli\",\"event\":\"AF-IPC-001\",\"message\":\"C:\\\\Users\\\\name\",\"token\":\"secret\"}\n",
    ).unwrap();
    fs::write(root.path().join("settings.json"), "User preferences").unwrap();
    let output = root.path().join("bundle");
    let report = export(root.path(), &output).unwrap();
    assert_eq!(report.files.len(), 1);
    let log = fs::read_to_string(output.join("cli.jsonl")).unwrap();
    assert!(log.contains("AF-IPC-001"));
    assert!(!log.contains("Users") && !log.contains("secret"));
    assert!(output.join("manifest.json").is_file());
    assert_eq!(
        export(root.path(), &output).err().unwrap().kind(),
        io::ErrorKind::AlreadyExists
    );
    let limited = root.path().join("limited");
    let report = collect(root.path(), &limited, MANIFEST_RESERVE).unwrap();
    assert!(report.files.is_empty());
}

#[cfg(test)]
#[test]
fn export_from_creates_sibling_diagnostic_exports_directory() {
    let root = tempfile::tempdir().unwrap();
    let logs = root.path().join("logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("runtime.jsonl"),
        "{\"log_schema\":1,\"process\":\"af-runtime\",\"event\":\"AF-APP-001\",\"token\":\"secret\"}\n",
    )
    .unwrap();

    let first = export_from(&logs).unwrap();
    let second = export_from(&logs).unwrap();
    assert_ne!(first, second);
    assert_eq!(
        first.parent(),
        Some(root.path().join("diagnostic-exports").as_path())
    );
    assert!(first.join("manifest.json").is_file());
    let exported = fs::read_to_string(first.join("runtime.jsonl")).unwrap();
    assert!(exported.contains("AF-APP-001"));
    assert!(!exported.contains("secret"));
}
