//! 应用音量按可验证的进程身份跨端点聚合。

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::device::Status;

pub mod controls;

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Application {
    SystemSounds,
    Package { id: String },
    Executable { path: String },
    Process { pid: u32, started_at_100ns: u64 },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Process {
    pub pid: u32,
    /// Windows 进程创建时间，单位为 100 纳秒。
    pub started_at_100ns: u64,
    pub executable: Option<String>,
    pub package: Option<String>,
}

impl Process {
    pub fn application(&self) -> Option<Application> {
        if self.pid == 0 || self.started_at_100ns == 0 {
            return None;
        }
        let application = if let Some(id) = normalize(self.package.as_deref()) {
            Application::Package { id }
        } else if let Some(path) = normalize(self.executable.as_deref()) {
            Application::Executable { path }
        } else {
            Application::Process {
                pid: self.pid,
                started_at_100ns: self.started_at_100ns,
            }
        };
        Some(application)
    }

    pub fn is_same(&self, current: &Self) -> bool {
        self.pid != 0
            && self.started_at_100ns != 0
            && self.pid == current.pid
            && self.started_at_100ns == current.started_at_100ns
            && normalize(self.executable.as_deref()) == normalize(current.executable.as_deref())
            && normalize(self.package.as_deref()) == normalize(current.package.as_deref())
    }
}

fn normalize(value: Option<&str>) -> Option<String> {
    let value = value.filter(|value| !value.is_empty())?;
    Some(
        value
            .chars()
            .map(|character| {
                let mut upper = character.to_uppercase();
                let first = upper.next().unwrap_or(character);
                // 路径标识保持逐字符比较，避免把单个字符扩展成另一个路径的字符序列。
                if upper.next().is_some() {
                    character
                } else {
                    first
                }
            })
            .collect(),
    )
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Owner {
    SystemSounds,
    Process { process: Process },
}

impl Owner {
    fn application(&self) -> Option<Application> {
        match self {
            Self::SystemSounds => Some(Application::SystemSounds),
            Self::Process { process } => process.application(),
        }
    }

    fn is_same(&self, current: &Self) -> bool {
        match (self, current) {
            (Self::SystemSounds, Self::SystemSounds) => true,
            (Self::Process { process }, Self::Process { process: current }) => {
                process.is_same(current)
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionKey {
    pub endpoint: String,
    pub instance: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub key: SessionKey,
    pub owner: Owner,
    pub expired: bool,
    pub level: f32,
    pub muted: bool,
    #[serde(default = "default_true")]
    pub writable: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub application: Application,
    pub volume_percent: u8,
    pub muted: bool,
    pub session_count: usize,
}

#[derive(Default)]
struct Aggregate {
    total: f64,
    count: usize,
    any_unmuted: bool,
}

/// 保留未过期的会话，平均音量，全部静音时才显示聚合静音。
pub fn aggregate(sessions: &[Session]) -> Vec<Snapshot> {
    let mut applications = BTreeMap::<Application, Aggregate>::new();
    for (application, session) in usable(sessions) {
        let group = applications.entry(application).or_default();
        group.total += f64::from(session.level.clamp(0.0, 1.0));
        group.count += 1;
        group.any_unmuted |= !session.muted;
    }
    applications
        .into_iter()
        .map(|(application, group)| Snapshot {
            application,
            volume_percent: (100.0 * group.total / group.count as f64).round_ties_even() as u8,
            muted: !group.any_unmuted,
            session_count: group.count,
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Volume { percent: i32 },
    Mute { muted: bool },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Write {
    pub key: SessionKey,
    pub owner: Owner,
    pub volume_percent: Option<u8>,
    pub muted: Option<bool>,
}

impl Write {
    /// 写入前核对会话实例和进程创建时间，避免 PID 或端点复用。
    pub fn is_current(&self, session: &Session) -> bool {
        !session.expired
            && self
                .key
                .endpoint
                .eq_ignore_ascii_case(&session.key.endpoint)
            && self.key.instance == session.key.instance
            && self.owner.is_same(&session.owner)
    }
}

/// 音量正值解除静音。独立静音操作保留会话音量。
pub fn plan(sessions: &[Session], target: &Application, change: Change) -> Vec<Write> {
    let (volume_percent, muted) = match change {
        Change::Volume { percent } => (
            Some(percent.clamp(0, 100) as u8),
            (percent > 0).then_some(false),
        ),
        Change::Mute { muted } => (None, Some(muted)),
    };
    usable(sessions)
        .filter(|(application, _)| application == target)
        .map(|(_, session)| Write {
            key: session.key.clone(),
            owner: session.owner.clone(),
            volume_percent,
            muted,
        })
        .collect()
}

fn usable(sessions: &[Session]) -> impl Iterator<Item = (Application, &Session)> {
    let mut seen = HashSet::new();
    sessions.iter().filter_map(move |session| {
        if session.expired
            || !session.writable
            || !session.level.is_finite()
            || session.key.endpoint.is_empty()
            || session.key.instance.is_empty()
        {
            return None;
        }
        let application = session.owner.application()?;
        seen.insert((
            session.key.endpoint.to_ascii_lowercase(),
            session.key.instance.as_str(),
        ))
        .then_some((application, session))
    })
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteResult {
    Applied,
    Partial,
    Unchanged,
    Disappeared,
    Failed,
}

/// 汇总真实写入结果。部分成功或取消后的已写入部分保持可见。
pub fn classify(results: &[WriteResult], cancelled: bool) -> Status {
    let partial = results.contains(&WriteResult::Partial);
    let changed = partial || results.contains(&WriteResult::Applied);
    if cancelled {
        return if changed {
            Status::Partial
        } else {
            Status::Cancelled
        };
    }
    let unchanged = results.contains(&WriteResult::Unchanged);
    let failed = partial || results.contains(&WriteResult::Failed);
    if changed || unchanged {
        if failed || results.contains(&WriteResult::Disappeared) {
            Status::Partial
        } else if changed {
            Status::Applied
        } else {
            Status::Unchanged
        }
    } else if failed {
        Status::Failed
    } else {
        Status::Unavailable
    }
}

#[cfg(test)]
mod tests;
