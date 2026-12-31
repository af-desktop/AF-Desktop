use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Version {
    numbers: [u32; 4],
    stable: bool,
    prerelease: [u8; 24],
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

impl FromStr for Version {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let value = value.trim();
        if value.is_empty() || value.bytes().any(|byte| byte.is_ascii_whitespace()) {
            return Err("Invalid update version");
        }
        let value = value.strip_prefix(['v', 'V']).unwrap_or(value);
        let core = match value.split_once('+') {
            Some((core, build)) => {
                if !valid_label(build) {
                    return Err("Invalid update version");
                }
                core
            }
            None => value,
        };
        let mut prerelease = [0u8; 24];
        let (core, stable) = match core.split_once('-') {
            Some((core, pre)) => {
                if !valid_label(pre) {
                    return Err("Invalid update version");
                }
                for (slot, byte) in prerelease.iter_mut().zip(pre.bytes()) {
                    *slot = byte.to_ascii_lowercase();
                }
                (core, false)
            }
            None => (core, true),
        };
        let mut numbers = [0; 4];
        for (index, segment) in core.split('.').enumerate() {
            if segment.is_empty() || !segment.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err("Invalid update version");
            }
            let part = segment
                .parse::<i32>()
                .map_err(|_| "Invalid update version")?;
            *numbers.get_mut(index).ok_or("Invalid update version")? = part as u32;
        }
        Ok(Self {
            numbers,
            stable,
            prerelease,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch, revision] = self.numbers;
        write!(formatter, "{major}.{minor}.{patch}")?;
        if revision != 0 {
            write!(formatter, ".{revision}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub version: String,
    pub title: Option<String>,
    pub changelog: Vec<String>,
    pub minimum_supported_version: Option<String>,
    pub mandatory: bool,
    pub release_page: String,
    pub portable_url: Option<String>,
    pub packages: Vec<Package>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Package {
    pub url: String,
    pub sha256: String,
    pub size: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Current,
    Manual,
    Installable,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReadyPackage {
    pub version: String,
    pub sha256: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Idle,
    Recovering,
    Checking,
    Checked,
    Downloading,
    Ready,
    Preparing,
    Cancelled,
    Unavailable,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    pub current_version: String,
    pub installed: bool,
    pub state: State,
    pub manifest: Option<Manifest>,
    pub decision: Option<Decision>,
    pub ready: Option<ReadyPackage>,
    pub error: Option<String>,
}

impl Manifest {
    /// 比较规范化版本。便携版和缺少合格安装包的版本使用手动入口。
    pub fn decision(&self, current: Version, installed: bool) -> Result<Decision, &'static str> {
        let latest: Version = self.version.parse()?;
        Ok(if latest <= current {
            Decision::Current
        } else if installed && !self.packages.is_empty() {
            Decision::Installable
        } else {
            Decision::Manual
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_orders_prereleases_below_releases_and_ignores_build_metadata() {
        let local: Version = "v0.1.0.0+local".parse().unwrap();
        let preview: Version = "0.2-preview".parse().unwrap();
        let release: Version = "0.2.0".parse().unwrap();
        let with_commit: Version = "v0.2+commit".parse().unwrap();
        let four_part: Version = "0.2.0.0".parse().unwrap();

        assert_eq!(local.to_string(), "0.1.0");
        assert_eq!(preview.to_string(), "0.2.0");
        assert!(preview > local);
        assert!(preview < release);
        assert_eq!(four_part, with_commit);
        assert_eq!("0.1".parse::<Version>().unwrap().to_string(), "0.1.0");
        assert_eq!("1.2.3.4".parse::<Version>().unwrap().to_string(), "1.2.3.4");

        let alpha: Version = "0.2.0-alpha".parse().unwrap();
        let beta: Version = "0.2.0-beta".parse().unwrap();
        let rc1: Version = "0.2.0-rc.1".parse().unwrap();
        let rc2: Version = "0.2.0-rc.2+build-9".parse().unwrap();
        assert!(alpha < beta && beta < rc1 && rc1 < rc2 && rc2 < release);
    }

    #[test]
    fn version_rejects_trailing_garbage_and_malformed_suffixes() {
        for invalid in [
            "",
            "   ",
            "1.2.3 garbage",
            "1.2.3-",
            "1.2.3+",
            "1.2.3-+build",
            "1.2.3+build+extra",
            "1.2.3-pre/bad",
            "1.2.3.4.5",
            "1..2",
        ] {
            assert!(
                invalid.parse::<Version>().is_err(),
                "expected {invalid:?} to fail"
            );
        }
    }
}
