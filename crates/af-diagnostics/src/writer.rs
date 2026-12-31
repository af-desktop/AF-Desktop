//! 有界队列保留最近记录，后台线程独占日志文件。

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::clock::{self, LocalDate};
use crate::{BUILD_VERSION, Fields, Process, os_build};

const CAPACITY: usize = 256;
const FILE_BYTES: u64 = 5 * 1024 * 1024;
pub(crate) const FILE_COUNT: usize = 5;
const FLUSH_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct LogStatus {
    pub queued: usize,
    pub dropped: u64,
    pub written: u64,
    pub write_failures: u64,
}

#[derive(Serialize)]
pub(crate) struct Record {
    log_schema: u8,
    ts: String,
    level: &'static str,
    target: &'static str,
    message: &'static str,
    process: &'static str,
    pid: u32,
    thread: String,
    build: &'static str,
    os: &'static str,
    #[serde(flatten)]
    fields: Fields,
    #[serde(skip)]
    date: LocalDate,
    #[serde(skip)]
    seq: u64,
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Record>,
    status: LogStatus,
    closed: bool,
    enqueued_seq: u64,
    flushed_seq: u64,
}

impl Queue {
    fn push(&mut self, mut record: Record) -> u64 {
        self.enqueued_seq += 1;
        let seq = self.enqueued_seq;
        record.seq = seq;
        if self.pending.len() == CAPACITY {
            self.pending.pop_front();
            self.status.dropped += 1;
        }
        self.pending.push_back(record);
        seq
    }
}

struct Shared {
    directory: PathBuf,
    queue: Mutex<Queue>,
    wake: Condvar,
    flushed: Condvar,
    contended: AtomicU64,
    startup_guard: Mutex<Option<crate::safe_mode::StartupGuard>>,
}

impl Shared {
    fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            flushed: Condvar::new(),
            contended: AtomicU64::new(0),
            startup_guard: Mutex::new(None),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Recorder {
    shared: Arc<Shared>,
    process: Process,
}

impl Recorder {
    fn build_record(
        &self,
        level: &'static str,
        target: &'static str,
        message: &'static str,
        mut fields: Fields,
    ) -> Record {
        let stamp = clock::now_local();
        fields.sanitize();
        fields.event.get_or_insert_with(|| "AF-APP-000".to_owned());
        Record {
            log_schema: 1,
            ts: stamp.rfc3339,
            level,
            target,
            message,
            process: self.process.name(),
            pid: std::process::id(),
            thread: std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_owned(),
            build: BUILD_VERSION,
            os: os_build(),
            fields,
            date: stamp.date,
            seq: 0,
        }
    }

    pub fn send(
        &self,
        level: &'static str,
        target: &'static str,
        message: &'static str,
        fields: Fields,
    ) {
        let record = self.build_record(level, target, message, fields);
        match self.shared.queue.try_lock() {
            Ok(mut queue) if queue.closed => queue.status.dropped += 1,
            Ok(mut queue) => {
                queue.push(record);
                self.shared.wake.notify_one();
            }
            Err(_) => {
                self.shared.contended.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn send_panic(
        &self,
        level: &'static str,
        target: &'static str,
        message: &'static str,
        fields: Fields,
    ) {
        let record = self.build_record(level, target, message, fields);
        let mut queue = self
            .shared
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.closed {
            drop(queue);
            let _ = write(
                &self.shared.directory,
                self.process.filename(),
                &record,
                FILE_BYTES,
            );
            return;
        }
        let target_seq = queue.push(record);
        self.shared.wake.notify_one();
        self.wait_flushed(queue, target_seq, FLUSH_TIMEOUT);
    }

    pub(crate) fn record_startup_panic(&self) {
        let guard = self
            .shared
            .startup_guard
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(guard) = guard {
            guard.record_panic();
        }
    }

    #[allow(dead_code)]
    pub fn flush(&self, timeout: Duration) {
        let queue = self
            .shared
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.closed {
            return;
        }
        let target_seq = queue.enqueued_seq;
        self.shared.wake.notify_one();
        self.wait_flushed(queue, target_seq, timeout);
    }

    fn wait_flushed(&self, mut queue: MutexGuard<'_, Queue>, target_seq: u64, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while queue.flushed_seq < target_seq && !queue.closed {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            queue = match self.shared.flushed.wait_timeout(queue, remaining) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }
}

pub struct Log {
    recorder: Recorder,
    done: Option<mpsc::Receiver<()>>,
}

impl Log {
    pub fn new(directory: PathBuf) -> Self {
        Self::for_process(directory, Process::Runtime)
    }

    pub fn for_process(directory: PathBuf, process: Process) -> Self {
        let shared = Arc::new(Shared::new(directory));
        let owner = Arc::clone(&shared);
        let console = cfg!(debug_assertions) && std::io::IsTerminal::is_terminal(&io::stderr());
        let (finished, done) = mpsc::sync_channel(1);
        let _ = os_build();
        if std::thread::Builder::new()
            .name("af-log".into())
            .spawn(move || {
                write_queue(&owner, process.filename(), console);
                let _ = finished.send(());
            })
            .is_err()
        {
            let mut queue = shared.queue.lock().unwrap();
            queue.closed = true;
            queue.status.write_failures += 1;
        }
        Self {
            recorder: Recorder { shared, process },
            done: Some(done),
        }
    }

    pub fn record(&self, event: &'static str, result: &'static str) {
        self.event(event, result, Fields::default());
    }

    pub fn event(&self, event: &'static str, result: &'static str, mut fields: Fields) {
        fields.event = Some(event.to_owned());
        fields.result = Some(result.to_owned());
        let level = if fields.error_code.is_some() {
            "WARN"
        } else {
            "INFO"
        };
        self.recorder
            .send(level, "af_diagnostics", "Application event", fields);
    }

    pub fn attach_startup_guard(&self, guard: Option<crate::safe_mode::StartupGuard>) {
        *self
            .recorder
            .shared
            .startup_guard
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = guard;
    }

    pub(crate) fn recorder(&self) -> Recorder {
        self.recorder.clone()
    }

    pub fn status(&self) -> LogStatus {
        let queue = self
            .recorder
            .shared
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        LogStatus {
            queued: queue.pending.len(),
            dropped: queue.status.dropped + self.recorder.shared.contended.load(Ordering::Relaxed),
            ..queue.status.clone()
        }
    }

    pub fn stop(&mut self) {
        if let Some(done) = self.done.take() {
            self.recorder
                .shared
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .closed = true;
            self.recorder.shared.wake.notify_one();
            let _ = done.recv_timeout(FLUSH_TIMEOUT);
        }
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        self.stop();
    }
}

fn write_queue(shared: &Shared, process: &str, console: bool) {
    loop {
        let record = {
            let queue = shared
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut queue = match shared
                .wake
                .wait_while(queue, |queue| queue.pending.is_empty() && !queue.closed)
            {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            queue.pending.pop_front()
        };
        let Some(record) = record else {
            let mut queue = shared
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.flushed_seq = queue.enqueued_seq;
            shared.flushed.notify_all();
            return;
        };
        if console {
            let color = match record.level {
                "ERROR" => 31,
                "WARN" => 33,
                "INFO" => 32,
                _ => 36,
            };
            let _ = writeln!(
                io::stderr(),
                "\x1b[{color}m{}\x1b[0m {} {}",
                record.level,
                record.ts,
                record.fields.event.as_deref().unwrap_or(record.target)
            );
        }
        let result = write(&shared.directory, process, &record, FILE_BYTES);
        let mut queue = shared
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if result.is_ok() {
            queue.status.written += 1;
        } else {
            queue.status.write_failures += 1;
        }
        queue.flushed_seq = queue.flushed_seq.max(record.seq);
        shared.flushed.notify_all();
    }
}

pub(crate) fn path(directory: &Path, process: &str, index: usize) -> PathBuf {
    if index == 0 {
        directory.join(format!("{process}.jsonl"))
    } else {
        directory.join(format!("{process}.{index}.jsonl"))
    }
}

fn write(directory: &Path, process: &str, record: &Record, limit: u64) -> io::Result<()> {
    let mut line = serde_json::to_vec(record).map_err(io::Error::other)?;
    line.push(b'\n');
    fs::create_dir_all(directory)?;
    let current = path(directory, process, 0);
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&current)?;
    let metadata = file.metadata()?;
    let previous_day = metadata
        .modified()
        .ok()
        .and_then(clock::system_time_local_date);
    if metadata.len() > 0
        && (metadata.len() + line.len() as u64 > limit
            || previous_day.is_some_and(|day| day != record.date))
    {
        drop(file);
        for index in (1..FILE_COUNT).rev() {
            match fs::rename(
                path(directory, process, index - 1),
                path(directory, process, index),
            ) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        file = OpenOptions::new().create(true).append(true).open(current)?;
    }
    file.write_all(&line)
}

#[cfg(test)]
#[test]
fn log_preserves_newest_records_and_bounds_files() {
    let mut queue = Queue::default();
    for event in 0..=CAPACITY {
        let stamp = clock::now_local();
        queue.push(Record {
            log_schema: 1,
            ts: stamp.rfc3339,
            level: "INFO",
            target: "tests",
            message: "Recording",
            process: "af-runtime",
            pid: 1,
            thread: "test".into(),
            build: BUILD_VERSION,
            os: "10.0.26200",
            fields: Fields {
                duration_ms: Some(event as u64),
                ..Default::default()
            },
            date: stamp.date,
            seq: 0,
        });
    }
    assert_eq!(queue.pending.len(), CAPACITY);
    assert_eq!(queue.pending.front().unwrap().fields.duration_ms, Some(1));
    assert_eq!(queue.status.dropped, 1);
    let directory = tempfile::tempdir().unwrap();
    let limit = 330;
    for record in queue.pending.iter().take(FILE_COUNT + 2) {
        write(directory.path(), "runtime", record, limit).unwrap();
    }
    let entries = fs::read_dir(directory.path())
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(entries.len(), FILE_COUNT);
    assert!(
        entries
            .iter()
            .all(|entry| entry.metadata().unwrap().len() <= limit)
    );
    let newest = fs::read_to_string(path(directory.path(), "runtime", 0)).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&newest).unwrap()["duration_ms"],
        FILE_COUNT + 2
    );
}
