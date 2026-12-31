//! 首页和名单在显式刷新时联网，独立保留两份有效数据。

use std::cmp::Reverse;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use af_contract::diagnostics::home::{Contributor, List, Origin, Refresh, Snapshot, Sponsor};
use serde_json::Value;

use crate::http::{self, Client, Url};

const REPOSITORY: &str = af_contract::identity::REPOSITORY_URL;
const UPSTREAM: &str = "https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf";
const CONTRIBUTORS: &[&str] = &[
    "https://api.github.com/repos/af-desktop/AF-Desktop/contributors?per_page=100&anon=0",
    "https://raw.githubusercontent.com/af-desktop/AF-Desktop/release-metadata/release/contributors.json",
    "https://cdn.jsdelivr.net/gh/af-desktop/AF-Desktop@release-metadata/release/contributors.json",
];
const SPONSORS: &[&str] = &[
    "https://raw.githubusercontent.com/af-desktop/AF-Desktop/main/docs/sponsors.json",
    "https://cdn.jsdelivr.net/gh/af-desktop/AF-Desktop@main/docs/sponsors.json",
];
const MAX_BYTES: usize = 256 * 1024;
const ATTEMPT: Duration = Duration::from_secs(4);

#[derive(Default)]
struct Downloaded {
    contributors: Option<Vec<Contributor>>,
    sponsors: Option<Vec<Sponsor>>,
}

pub(crate) struct Service {
    directory: PathBuf,
    current: Snapshot,
    job: Option<tokio::task::JoinHandle<Downloaded>>,
}

impl Service {
    pub fn load(root: &Path) -> Self {
        let directory = root.join("home");
        let current = Snapshot {
            repository: REPOSITORY.into(),
            issues: format!("{REPOSITORY}/issues"),
            upstream_repository: UPSTREAM.into(),
            license: env!("CARGO_PKG_LICENSE").into(),
            refresh: Refresh::NotRequested,
            contributors: load_list(
                &directory.join("contributors.json"),
                include_bytes!("../data/contributors.json"),
                parse_contributors,
            ),
            sponsors: load_list(
                &directory.join("sponsors.json"),
                include_bytes!("../data/sponsors.json"),
                parse_sponsors,
            ),
        };
        Self {
            directory,
            current,
            job: None,
        }
    }

    pub async fn stop(&mut self) {
        if let Some(job) = self.job.take() {
            job.abort();
            let _ = job.await;
        }
    }

    pub async fn inspect(&mut self, refresh: bool) -> Snapshot {
        if self.job.as_ref().is_some_and(|job| job.is_finished()) {
            let result = self.job.take().unwrap().await.unwrap_or_default();
            self.apply(result);
        }
        if refresh && self.job.is_none() {
            self.current.refresh = Refresh::Pending;
            self.job = Some(tokio::spawn(download(self.directory.clone())));
        }
        self.current.clone()
    }

    fn apply(&mut self, result: Downloaded) {
        self.current.refresh = match (result.contributors.is_some(), result.sponsors.is_some()) {
            (true, true) => Refresh::Complete,
            (false, false) => Refresh::Offline,
            _ => Refresh::Partial,
        };
        if let Some(entries) = result.contributors {
            self.current.contributors = List {
                origin: Origin::Online,
                entries,
            };
        }
        if let Some(entries) = result.sponsors {
            self.current.sponsors = List {
                origin: Origin::Online,
                entries,
            };
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.abort();
        }
    }
}

fn shared_client() -> Option<&'static Client> {
    static CLIENT: std::sync::OnceLock<Option<Client>> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| http::client_builder(ATTEMPT).build().ok())
        .as_ref()
}

async fn download(directory: PathBuf) -> Downloaded {
    let Some(client) = shared_client() else {
        return Downloaded::default();
    };
    let (contributors, sponsors) = tokio::join!(
        fetch(client, CONTRIBUTORS, parse_contributors),
        fetch(client, SPONSORS, parse_sponsors),
    );
    if contributors.is_none() && sponsors.is_none() {
        return Downloaded::default();
    }
    tokio::task::spawn_blocking(move || Downloaded {
        contributors: contributors.map(|(entries, bytes)| {
            let _ = persist(&directory, "contributors.json", &bytes);
            entries
        }),
        sponsors: sponsors.map(|(entries, bytes)| {
            let _ = persist(&directory, "sponsors.json", &bytes);
            entries
        }),
    })
    .await
    .unwrap_or_default()
}

fn load_list<T>(path: &Path, bundled: &[u8], parse: fn(&[u8]) -> Option<Vec<T>>) -> List<T> {
    let cached = File::open(path).ok().and_then(|file| {
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() <= MAX_BYTES).then(|| parse(&bytes)).flatten()
    });
    cached.map_or_else(
        || List {
            origin: Origin::Bundled,
            entries: parse(bundled).expect("bundled home data is valid"),
        },
        |entries| List {
            origin: Origin::Cache,
            entries,
        },
    )
}

async fn fetch<T>(
    client: &Client,
    urls: &[&str],
    parse: fn(&[u8]) -> Option<Vec<T>>,
) -> Option<(Vec<T>, Vec<u8>)> {
    for url in urls {
        if let Ok(response) = client.get(*url).send().await
            && let Some(bytes) = http::read_body(response, MAX_BYTES).await
            && let Some(entries) = parse(&bytes)
        {
            return Some((entries, bytes));
        }
    }
    None
}

fn persist(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(directory.join(name))
        .map_err(|error| error.error)?;
    Ok(())
}

fn text(value: &Value, name: &str, max: usize) -> Option<String> {
    let value = value.get(name)?.as_str()?.trim();
    (!value.is_empty() && value.len() <= max && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn url(value: &Value, name: &str, host: Option<&str>) -> Option<String> {
    let url = Url::parse(&text(value, name, 1_024)?).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && host.is_none_or(|host| url.host_str() == Some(host))
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.to_string())
}

fn parse_contributors(bytes: &[u8]) -> Option<Vec<Contributor>> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let entries = value
        .as_array()
        .or_else(|| value.get("contributors")?.as_array())?;
    let mut contributors: Vec<_> = entries
        .iter()
        .filter_map(|entry| {
            let login = text(entry, "login", 64)?;
            let profile_url = url(entry, "html_url", Some("github.com")).or_else(|| {
                login
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                    .then(|| format!("https://github.com/{login}"))
            })?;
            Some(Contributor {
                login,
                contributions: entry
                    .get("contributions")
                    .and_then(Value::as_u64)
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or(0),
                profile_url,
                avatar_url: url(entry, "avatar_url", Some("avatars.githubusercontent.com")),
            })
        })
        .collect();
    contributors.sort_by_cached_key(|entry| {
        (
            Reverse(entry.contributions),
            entry.login.to_ascii_lowercase(),
        )
    });
    contributors.truncate(40);
    (!contributors.is_empty()).then_some(contributors)
}

fn parse_sponsors(bytes: &[u8]) -> Option<Vec<Sponsor>> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    if value
        .get("schemaVersion")
        .is_some_and(|schema| schema.as_u64() != Some(1))
    {
        return None;
    }
    let mut sponsors: Vec<_> = value
        .get("sponsors")?
        .as_array()?
        .iter()
        .filter_map(|entry| {
            Some(Sponsor {
                name: text(entry, "name", 160)?,
                tier: text(entry, "tier", 48),
                note: text(entry, "note", 512),
                url: url(entry, "url", None),
                since: text(entry, "since", 16),
            })
        })
        .collect();
    sponsors.sort_by_cached_key(|entry| {
        let tier = match entry
            .tier
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("gold") => 0,
            Some("silver") => 1,
            Some("bronze") => 2,
            Some("backer") => 5,
            None => 4,
            _ => 3,
        };
        (tier, entry.name.to_lowercase())
    });
    sponsors.truncate(200);
    Some(sponsors)
}

#[cfg(test)]
#[test]
fn bundled_and_empty_cache_survive_an_invalid_list() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("home");
    persist(&directory, "contributors.json", b"[]").unwrap();
    persist(
        &directory,
        "sponsors.json",
        br#"{"schemaVersion":1,"sponsors":[]}"#,
    )
    .unwrap();
    let service = Service::load(root.path());
    let current = &service.current;
    assert_eq!(current.contributors.origin, Origin::Bundled);
    assert!(!current.contributors.entries.is_empty());
    assert_eq!(current.sponsors.origin, Origin::Cache);
    assert!(current.sponsors.entries.is_empty());
    persist(
        &directory,
        "sponsors.json",
        br#"{"schemaVersion":2,"sponsors":[]}"#,
    )
    .unwrap();
    let mut service = Service::load(root.path());
    assert_eq!(service.current.sponsors.origin, Origin::Bundled);
    assert!(!service.current.sponsors.entries.is_empty());
    service.apply(Downloaded {
        sponsors: Some(Vec::new()),
        ..Downloaded::default()
    });
    assert_eq!(service.current.refresh, Refresh::Partial);
    assert_eq!(service.current.contributors.origin, Origin::Bundled);
    assert!(service.current.sponsors.entries.is_empty());
    service.apply(Downloaded::default());
    assert_eq!(service.current.refresh, Refresh::Offline);
    assert_eq!(service.current.sponsors.origin, Origin::Online);
}
