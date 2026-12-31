use std::backtrace::Backtrace;
use std::panic::PanicHookInfo;

use serde::Serialize;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Subscriber};
use tracing_subscriber::{Layer, layer::Context, registry::LookupSpan};

use crate::writer::Recorder;

#[derive(Default, Serialize)]
pub struct Fields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) location: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) backtrace: Vec<String>,
}

impl Fields {
    pub(crate) fn sanitize(&mut self) {
        for item in [
            &mut self.event,
            &mut self.command,
            &mut self.result,
            &mut self.error_code,
        ] {
            item.take_if(|value| !identifier(value));
        }
        for item in [&mut self.instance_id, &mut self.request_id] {
            item.take_if(|value| !uuid(value));
        }
        self.location.take_if(|value| !safe_location(value));
        self.backtrace.retain(|symbol| {
            !symbol.is_empty()
                && symbol.len() <= 192
                && symbol
                    .bytes()
                    .all(|byte| (b' '..=b'~').contains(&byte) && !matches!(byte, b'/' | b'\\'))
        });
        self.backtrace.truncate(16);
    }

    fn inherit(&mut self, parent: &Self) {
        if self.instance_id.is_none() {
            self.instance_id.clone_from(&parent.instance_id);
        }
        if self.request_id.is_none() {
            self.request_id.clone_from(&parent.request_id);
        }
        if self.command.is_none() {
            self.command.clone_from(&parent.command);
        }
        self.client_pid = self.client_pid.or(parent.client_pid);
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

fn uuid(value: &str) -> bool {
    let value = value.trim_matches(['{', '}']);
    value.len() == 36
        && value.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        // 只接纳已声明的诊断字段，不记录 message、参数及任意 Debug 数据。
        let item = match field.name() {
            "event" => &mut self.event,
            "instance_id" => &mut self.instance_id,
            "request_id" => &mut self.request_id,
            "command" => &mut self.command,
            "result" => &mut self.result,
            "error_code" => &mut self.error_code,
            _ => return,
        };
        if value.len() <= 64 {
            *item = Some(value.to_owned());
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "client_pid" => self.client_pid = u32::try_from(value).ok(),
            "duration_ms" => self.duration_ms = Some(value),
            "revision" => self.revision = Some(value),
            _ => {}
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        if let Ok(v) = u64::try_from(value) {
            self.record_u64(field, v);
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Recorder {
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        if let Some(span) = ctx.span(id) {
            let mut fields = Fields::default();
            attrs.record(&mut fields);
            fields.sanitize();
            span.extensions_mut().insert(fields);
        }
    }

    fn on_record(&self, id: &Id, record: &Record<'_>, ctx: Context<'_, S>) {
        if let Some(span) = ctx.span(id)
            && let Some(fields) = span.extensions_mut().get_mut::<Fields>()
        {
            record.record(fields);
            fields.sanitize();
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let target = event.metadata().target();
        if !(target.starts_with("af_") || target.starts_with("afd_")) {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        fields.sanitize();
        if let Some(scope) = ctx.event_scope(event) {
            for span in scope {
                if let Some(parent) = span.extensions().get::<Fields>() {
                    fields.inherit(parent);
                }
            }
        }
        fields.event.get_or_insert_with(|| "AF-APP-000".to_owned());
        self.send(
            event.metadata().level().as_str(),
            target,
            "Application event",
            fields,
        );
    }
}

pub(crate) fn safe_location(value: &str) -> bool {
    if value.is_empty() || value.len() > 80 || value.contains(['/', '\\']) {
        return false;
    }
    let mut parts = value.rsplitn(3, ':');
    let (Some(col), Some(line), Some(file)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !file.is_empty()
        && !line.is_empty()
        && !col.is_empty()
        && line.bytes().all(|b| b.is_ascii_digit())
        && col.bytes().all(|b| b.is_ascii_digit())
        && file.bytes().any(|b| b.is_ascii_alphanumeric())
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn parse_backtrace(raw: &str) -> Vec<String> {
    raw.lines()
        .filter_map(|line| line.trim().split_once(": ").map(|(_, symbol)| symbol))
        .filter(|symbol| {
            (symbol.starts_with("af_") || symbol.contains("af_") || symbol.contains("afd_"))
                && !symbol.contains(['/', '\\'])
                && symbol.len() <= 192
                && symbol.bytes().all(|byte| (b' '..=b'~').contains(&byte))
        })
        .take(16)
        .map(str::to_owned)
        .collect()
}

impl Recorder {
    pub fn panic(&self, info: &PanicHookInfo<'_>) {
        self.record_startup_panic();
        let location = info.location().and_then(|loc| {
            let file = loc.file().rsplit(['/', '\\']).next()?;
            let formatted = format!("{file}:{}:{}", loc.line(), loc.column());
            safe_location(&formatted).then_some(formatted)
        });
        let backtrace = parse_backtrace(&Backtrace::force_capture().to_string());
        let mut fields = Fields {
            event: Some("AF-CRASH-001".into()),
            result: Some("failed".into()),
            location,
            backtrace,
            ..Fields::default()
        };
        tracing::dispatcher::get_default(|dispatch| {
            if let Some(registry) = dispatch.downcast_ref::<tracing_subscriber::Registry>()
                && let Some(id) = dispatch.current_span().id()
                && let Some(span) = registry.span(id)
            {
                for parent_span in span.scope() {
                    if let Some(parent) = parent_span.extensions().get::<Fields>() {
                        fields.inherit(parent);
                    }
                }
            }
        });
        self.send_panic("ERROR", "af_diagnostics", "Rust panic", fields);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::{Log, Process, export};
    use tracing_subscriber::filter::Targets;
    use tracing_subscriber::prelude::*;

    // `tracing::subscriber::with_default` mutates process-global `MAX_LEVEL` on guard drop.
    static SUBSCRIBER_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn layer_records_request_context_signed_ints_afd_targets_and_drops_untrusted_values() {
        let _guard = SUBSCRIBER_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let root = tempfile::tempdir().unwrap();
        let mut log = Log::for_process(root.path().into(), Process::Cli);
        let subscriber = tracing_subscriber::registry().with(log.recorder());
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!(
                "request",
                request_id = "13f895e5-6372-4b4f-9642-eff34e746285",
                command = "status"
            );
            span.in_scope(|| {
                tracing::warn!(
                    target: "afd_plugin_timer",
                    event = "AF-IPC-003",
                    duration_ms = 12,
                    error_code = "AF-IPC-003",
                    path = "C:\\Users\\Private",
                    title = "Personal title",
                    "opaque error: C:\\Users\\Private"
                );
            });
        });
        log.stop();
        let data = std::fs::read_to_string(root.path().join("cli.jsonl")).unwrap();
        let line: serde_json::Value = serde_json::from_str(&data).unwrap();
        assert_eq!(line["log_schema"], 1);
        assert_eq!(line["target"], "afd_plugin_timer");
        assert_eq!(line["event"], "AF-IPC-003");
        assert_eq!(line["request_id"], "13f895e5-6372-4b4f-9642-eff34e746285");
        assert_eq!(line["duration_ms"], 12);
        assert!(!data.contains("Private") && !data.contains("Personal title"));
    }

    #[test]
    fn panic_flushes_and_export_preserves_backtrace_basename_location_and_sanitized_thread() {
        let _guard = SUBSCRIBER_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        mod af_runtime {
            pub struct Foo;
            pub trait Trait {
                fn bar(&self);
            }
            impl Trait for Foo {
                #[inline(never)]
                fn bar(&self) {
                    std::hint::black_box(self);
                    panic!("C:\\Users\\secret\\crash");
                }
            }
        }

        let frames = parse_backtrace(
            "   0: std::panicking::begin_panic_handler\n   1: <af_runtime::Foo as Trait>::bar\n   2: C:\\Users\\secret\\af_runtime.rs\n",
        );
        assert_eq!(frames, vec!["<af_runtime::Foo as Trait>::bar"]);

        let root = tempfile::tempdir().unwrap();
        let log = Log::for_process(root.path().into(), Process::Runtime);
        let recorder = log.recorder();

        let previous_hook = std::panic::take_hook();
        let hook_recorder = recorder.clone();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().name() == Some("Worker (1)") {
                hook_recorder.panic(info);
            }
        }));

        let worker = std::thread::Builder::new()
            .name("Worker (1)".into())
            .spawn(move || {
                let filter: Targets = "info".parse().unwrap();
                let subscriber = tracing_subscriber::registry().with(recorder.with_filter(filter));
                tracing::subscriber::with_default(subscriber, || {
                    let span = tracing::info_span!(
                        "crash_ctx",
                        request_id = "13f895e5-6372-4b4f-9642-eff34e746285",
                        command = "apply_settings"
                    );
                    span.in_scope(|| {
                        let _ = std::panic::catch_unwind(|| {
                            <af_runtime::Foo as af_runtime::Trait>::bar(&af_runtime::Foo);
                        });
                    });
                });
            })
            .unwrap();
        let join_res = worker.join();
        std::panic::set_hook(previous_hook);
        join_res.unwrap();

        // Export BEFORE `log.stop()` to verify `Recorder::panic` synchronously flushed to disk.
        let bundle_dir = root.path().join("exported");
        let report = export(root.path(), &bundle_dir).unwrap();
        assert_eq!(report.files.len(), 1);
        let exported = std::fs::read_to_string(bundle_dir.join("runtime.jsonl")).unwrap();
        assert!(!exported.contains("secret") && !exported.contains("Users"));
        let crash: serde_json::Value = serde_json::from_str(exported.trim()).unwrap();
        assert_eq!(crash["event"], "AF-CRASH-001");
        assert_eq!(crash["message"], "Rust panic");
        assert_eq!(crash["thread"], "Worker__1_");
        assert_eq!(crash["request_id"], "13f895e5-6372-4b4f-9642-eff34e746285");
        assert_eq!(crash["command"], "apply_settings");

        let location = crash["location"].as_str().unwrap();
        assert!(
            location.starts_with("layer.rs:"),
            "unexpected location: {location}"
        );
        assert!(!location.contains(['/', '\\']));

        let bt = crash["backtrace"].as_array().unwrap();
        assert!(
            bt.iter()
                .filter_map(|v| v.as_str())
                .any(|sym| sym.contains("af_runtime") && sym.contains("bar")),
            "expected trait impl frame in backtrace, got: {bt:?}"
        );
    }

    #[test]
    fn panic_hook_records_startup_failure_without_double_counting() {
        use crate::safe_mode::{self, DEFAULT_FAILURE_THRESHOLD, StartupDisposition, StartupGuard};

        fn trigger_recorder_panic(log: &Log, thread_name: &'static str) {
            let hook_recorder = log.recorder();
            let previous_hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                if std::thread::current().name() == Some(thread_name) {
                    hook_recorder.panic(info);
                }
            }));
            let worker = std::thread::Builder::new()
                .name(thread_name.into())
                .spawn(|| {
                    let _ = std::panic::catch_unwind(|| {
                        panic!("simulated startup crash");
                    });
                })
                .unwrap();
            let join_res = worker.join();
            std::panic::set_hook(previous_hook);
            join_res.unwrap();
        }

        let _guard = SUBSCRIBER_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let state_root = tempfile::tempdir().unwrap();
        let log_root = tempfile::tempdir().unwrap();

        let StartupDisposition::Normal(guard1) =
            StartupGuard::begin(state_root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("first startup should be normal");
        };
        let log1 = Log::for_process(log_root.path().into(), Process::Runtime);
        log1.attach_startup_guard(Some(guard1.clone()));
        trigger_recorder_panic(&log1, "safe-mode-panic-1");

        let after_first = safe_mode::load(state_root.path());
        assert!(!after_first.starting);
        assert_eq!(after_first.consecutive_failures, 1);
        assert!(after_first.last_failure_unix_ms.is_some());

        // Subsequent settle attempts on the panicked guard must not clear failure state.
        guard1.mark_clean_shutdown().unwrap();
        guard1.mark_steady().unwrap();
        assert_eq!(safe_mode::load(state_root.path()), after_first);

        // Next begin must not double-count the already-recorded panic.
        let StartupDisposition::Normal(guard2) =
            StartupGuard::begin(state_root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("second startup should still be normal");
        };
        let during_second = safe_mode::load(state_root.path());
        assert!(during_second.starting);
        assert_eq!(during_second.consecutive_failures, 1);

        let log2 = Log::for_process(log_root.path().into(), Process::Runtime);
        log2.attach_startup_guard(Some(guard2));
        trigger_recorder_panic(&log2, "safe-mode-panic-2");

        let after_second = safe_mode::load(state_root.path());
        assert!(!after_second.starting);
        assert_eq!(after_second.consecutive_failures, 2);

        let StartupDisposition::EnterSafeMode(final_state) =
            StartupGuard::begin(state_root.path(), DEFAULT_FAILURE_THRESHOLD).unwrap()
        else {
            panic!("third startup should enter safe mode");
        };
        assert!(!final_state.starting);
        assert_eq!(final_state.consecutive_failures, 2);
        assert!(final_state.last_failure_unix_ms.is_some());
    }
}
