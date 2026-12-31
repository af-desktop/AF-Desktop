//! 一次只推进一个更新动作。文件和网络均由后台工作持有。

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use af_contract::{
    Failure,
    update::{Decision, Manifest, ReadyPackage, Snapshot, State, Version},
};
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::{
    MAX_MANIFEST_BYTES, parse,
    store::{MAX_PACKAGE_BYTES, Store, check_cancel},
};
use crate::http;

mod install;
pub(crate) use install::{Prepared, ensure_handoff_idle};

const MANIFEST_URL: &str = af_contract::identity::UPDATE_MANIFEST_URL;
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
struct Cancellation {
    flag: AtomicBool,
    wake: Notify,
}

impl Cancellation {
    fn stop(&self) {
        self.flag.store(true, Ordering::Release);
        self.wake.notify_one();
    }

    async fn cancelled(&self) {
        if !self.flag.load(Ordering::Acquire) {
            self.wake.notified().await;
        }
    }
}

enum Completed {
    Recovered(Option<ReadyPackage>),
    Checked(Manifest),
    Downloaded(ReadyPackage),
    Prepared(Prepared),
}

struct Job {
    cancel: Arc<Cancellation>,
    result: JoinHandle<io::Result<Completed>>,
}

pub(crate) struct Service {
    root: Store,
    current: Version,
    override_file: Option<PathBuf>,
    snapshot: Snapshot,
    job: Option<Job>,
    prepared: Option<Prepared>,
}

impl Service {
    pub fn new(root: &Path, override_file: Option<PathBuf>) -> Self {
        let current = env!("CARGO_PKG_VERSION")
            .parse::<Version>()
            .expect("Cargo version");
        let installed = install::installed();
        Self {
            root: Store::new(root),
            current,
            override_file,
            snapshot: Snapshot {
                current_version: current.to_string(),
                installed,
                state: State::Idle,
                manifest: None,
                decision: None,
                ready: None,
                error: None,
            },
            job: None,
            prepared: None,
        }
    }

    pub fn recover(&mut self) {
        let root = self.root.clone();
        let current = self.current;
        self.start(State::Recovering, move |cancel| async move {
            tokio::task::spawn_blocking(move || {
                root.recover(current, &cancel.flag)
                    .map(Completed::Recovered)
            })
            .await
            .map_err(io::Error::other)?
        });
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.clone()
    }

    pub fn active(&self) -> bool {
        self.job.is_some()
    }

    pub fn take_prepared(&mut self) -> Option<Prepared> {
        self.prepared.take()
    }

    pub fn check(&mut self) -> Result<(), Failure> {
        self.available()?;
        self.snapshot.manifest = None;
        self.snapshot.decision = None;
        let override_file = self.override_file.clone();
        self.start(State::Checking, move |cancel| async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(interrupted()),
                result = fetch_manifest(override_file) => result.map(Completed::Checked),
            }
        });
        Ok(())
    }

    pub fn download(&mut self, version: &str) -> Result<(), Failure> {
        self.available()?;
        let manifest = self.confirm(version)?;
        let root = self.root.clone();
        let current = self.current;
        self.start(State::Downloading, move |cancel| async move {
            download(root, current, manifest, cancel)
                .await
                .map(Completed::Downloaded)
        });
        Ok(())
    }

    pub fn prepare(&mut self, expected: ReadyPackage) -> Result<(), Failure> {
        self.available()?;
        let manifest = self.confirm(&expected.version)?;
        if self.snapshot.ready.as_ref() != Some(&expected)
            || manifest.packages[0].sha256 != expected.sha256
        {
            return Err(Failure::Rejected(
                "Update package is no longer ready".into(),
            ));
        }
        let root = self.root.clone();
        let current = self.current;
        self.start(State::Preparing, move |cancel| async move {
            tokio::task::spawn_blocking(move || {
                install::prepare(root, current, expected, &cancel.flag).map(Completed::Prepared)
            })
            .await
            .map_err(io::Error::other)?
        });
        Ok(())
    }

    pub fn cancel(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.stop();
        }
        if self.prepared.take().is_some() {
            self.snapshot.state = State::Cancelled;
        }
    }

    pub fn cancel_install(&mut self) {
        if self.snapshot.state == State::Preparing {
            self.cancel();
        }
    }

    pub async fn stop(&mut self) {
        self.cancel();
        if let Some(job) = self.job.take() {
            let _ = job.result.await;
        }
    }

    pub async fn collect(&mut self) {
        if !self
            .job
            .as_ref()
            .is_some_and(|job| job.result.is_finished())
        {
            return;
        }
        let job = self.job.take().unwrap();
        let result = job
            .result
            .await
            .unwrap_or_else(|error| Err(io::Error::other(error)));
        match result {
            Ok(Completed::Recovered(ready)) => {
                self.snapshot.ready = ready;
                self.snapshot.state = if self.snapshot.ready.is_some() {
                    State::Ready
                } else {
                    State::Idle
                };
            }
            Ok(Completed::Checked(manifest)) if !job.cancel.flag.load(Ordering::Acquire) => {
                self.snapshot.decision = manifest
                    .decision(
                        self.current,
                        self.snapshot.installed && self.override_file.is_none(),
                    )
                    .ok();
                self.snapshot.manifest = Some(manifest);
                self.snapshot.state = State::Checked;
            }
            Ok(Completed::Downloaded(ready)) if !job.cancel.flag.load(Ordering::Acquire) => {
                self.snapshot.ready = Some(ready);
                self.snapshot.state = State::Ready;
            }
            Ok(Completed::Prepared(prepared)) if !job.cancel.flag.load(Ordering::Acquire) => {
                self.prepared = Some(prepared);
            }
            Ok(Completed::Checked(_) | Completed::Downloaded(_) | Completed::Prepared(_)) => {
                self.snapshot.state = State::Cancelled;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                self.snapshot.state = State::Cancelled;
            }
            Err(error) => {
                self.snapshot.state = if error.kind() == io::ErrorKind::InvalidData {
                    State::Failed
                } else {
                    State::Unavailable
                };
                self.snapshot.error = Some(error.to_string());
            }
        }
    }

    fn available(&self) -> Result<(), Failure> {
        if self.job.is_some() || self.prepared.is_some() {
            return Err(Failure::Rejected(
                "Update operation is already active".into(),
            ));
        }
        Ok(())
    }

    fn confirm(&self, version: &str) -> Result<Manifest, Failure> {
        if self.snapshot.decision == Some(Decision::Installable)
            && let Some(manifest) = &self.snapshot.manifest
            && manifest.version == version
        {
            return Ok(manifest.clone());
        }
        Err(Failure::Rejected(
            "Check the installed Rust channel for this version first".into(),
        ))
    }

    fn start<F>(&mut self, state: State, work: impl FnOnce(Arc<Cancellation>) -> F)
    where
        F: Future<Output = io::Result<Completed>> + Send + 'static,
    {
        self.snapshot.state = state;
        self.snapshot.error = None;
        let cancel = Arc::new(Cancellation::default());
        let result = tokio::spawn(work(Arc::clone(&cancel)));
        self.job = Some(Job { cancel, result });
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.stop();
        }
    }
}

fn manifest_client() -> io::Result<&'static http::Client> {
    static CLIENT: std::sync::OnceLock<http::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let client = http::client_builder(CHECK_TIMEOUT)
        .build()
        .map_err(io::Error::other)?;
    Ok(CLIENT.get_or_init(|| client))
}

fn download_client() -> io::Result<&'static http::Client> {
    static CLIENT: std::sync::OnceLock<http::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let policy = http::RedirectPolicy::custom(|url, previous_count| {
        previous_count < 5
            && url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && matches!(
                url.host_str(),
                Some(
                    "release-assets.githubusercontent.com"
                        | "objects.githubusercontent.com"
                        | "github-releases.githubusercontent.com"
                )
            )
    });
    let client = http::client_builder(DOWNLOAD_TIMEOUT)
        .redirect(policy)
        .build()
        .map_err(io::Error::other)?;
    Ok(CLIENT.get_or_init(|| client))
}

async fn fetch_manifest(path: Option<PathBuf>) -> io::Result<Manifest> {
    let bytes = if let Some(path) = path {
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        tokio::fs::File::open(path)
            .await?
            .take(MAX_MANIFEST_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        bytes
    } else {
        let client = manifest_client()?;
        let response = client
            .get(MANIFEST_URL)
            .send()
            .await
            .map_err(io::Error::other)?;
        http::read_body(response, MAX_MANIFEST_BYTES)
            .await
            .ok_or_else(|| io::Error::other("Rust channel manifest is unavailable"))?
    };
    parse(&bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

async fn download(
    root: Store,
    current: Version,
    manifest: Manifest,
    cancel: Arc<Cancellation>,
) -> io::Result<ReadyPackage> {
    let client = download_client()?;
    fetch_packages(client, root, current, manifest, cancel).await
}

async fn fetch_packages(
    client: &http::Client,
    root: Store,
    current: Version,
    manifest: Manifest,
    cancel: Arc<Cancellation>,
) -> io::Result<ReadyPackage> {
    let ready = ReadyPackage {
        version: manifest.version,
        sha256: manifest.packages[0].sha256.clone(),
    };
    let mut failure = io::Error::other("Rust update package is unavailable");
    for package in manifest.packages {
        check_cancel(&cancel.flag)?;
        if package
            .size
            .is_some_and(|size| size == 0 || size > MAX_PACKAGE_BYTES)
        {
            failure = io::Error::new(
                io::ErrorKind::InvalidData,
                "Update package size out of bounds",
            );
            continue;
        }
        let store = root.clone();
        let staged = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(interrupted()),
            result = stage(&store, client, &package.url, package.size) => result,
        };
        match staged {
            Ok(staged) => {
                let expected = ready.clone();
                let token = Arc::clone(&cancel);
                match tokio::task::spawn_blocking(move || {
                    store.publish(staged, &expected, current, &token.flag)
                })
                .await
                .map_err(io::Error::other)?
                {
                    Ok(()) => return Ok(ready),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                    Err(error) => failure = error,
                }
            }
            Err(error) => failure = error,
        }
        check_cancel(&cancel.flag)?;
    }
    Err(failure)
}

async fn stage(
    store: &Store,
    client: &http::Client,
    url: &str,
    expected_size: Option<u64>,
) -> io::Result<tempfile::TempPath> {
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(http::Response::error_for_status)
        .map_err(io::Error::other)?;
    if !response.status().is_success() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Update download rejected",
        ));
    }
    if response
        .content_length()
        .zip(expected_size)
        .is_some_and(|(length, expected)| length != expected)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Update package size mismatch",
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_PACKAGE_BYTES)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Update download rejected",
        ));
    }
    let store = store.clone();
    let (file, path) = tokio::task::spawn_blocking(move || store.stage())
        .await
        .map_err(io::Error::other)??
        .into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut length = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
        length += chunk.len() as u64;
        if length > MAX_PACKAGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Update package exceeds size limit",
            ));
        }
        if expected_size.is_some_and(|expected| length > expected) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Update package size mismatch",
            ));
        }
        file.write_all(&chunk).await?;
    }
    if expected_size.is_some_and(|expected| length != expected) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Update package size mismatch",
        ));
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    Ok(path)
}

fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Update cancelled")
}

#[cfg(test)]
mod tests;
