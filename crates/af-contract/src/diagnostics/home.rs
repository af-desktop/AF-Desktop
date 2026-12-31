use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Bundled,
    Cache,
    Online,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Refresh {
    NotRequested,
    Pending,
    Complete,
    Partial,
    Offline,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct List<T> {
    pub origin: Origin,
    pub entries: Vec<T>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    pub repository: String,
    pub issues: String,
    pub upstream_repository: String,
    pub license: String,
    pub refresh: Refresh,
    pub contributors: List<Contributor>,
    pub sponsors: List<Sponsor>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Contributor {
    pub login: String,
    pub contributions: u32,
    pub profile_url: String,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Sponsor {
    pub name: String,
    pub tier: Option<String>,
    pub note: Option<String>,
    pub url: Option<String>,
    pub since: Option<String>,
}
