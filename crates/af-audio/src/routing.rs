//! 汇总应用路由回读，并为每个进程和角色生成写入目标。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::device::{Choice, Direction, Status};
use crate::volume::Process;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Console,
    Multimedia,
    Communications,
}

impl Role {
    pub const ALL: [Self; 3] = [Self::Console, Self::Multimedia, Self::Communications];
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Route {
    FollowDefault,
    Endpoint { id: String },
    Mixed,
}

pub struct Observation {
    pub process: Process,
    pub role: Role,
    pub endpoint: Option<String>,
}

/// 必须取得每个已知进程的三种角色。读数缺失或进程变化时保留未知。
pub fn summarize(expected: &[Process], observed: &[Observation]) -> Result<Route, Status> {
    if !valid_roster(expected) {
        return Err(Status::Unavailable);
    }
    let mut seen = HashSet::new();
    let mut selected: Option<&Observation> = None;
    let mut mixed = false;
    for reading in observed {
        if !expected
            .iter()
            .any(|process| process.is_same(&reading.process))
        {
            continue;
        }
        if !seen.insert((reading.process.pid, reading.role))
            || reading.endpoint.as_ref().is_some_and(String::is_empty)
        {
            return Err(Status::Failed);
        }
        if let Some(first) = selected {
            mixed |= !same_endpoint(first.endpoint.as_deref(), reading.endpoint.as_deref());
        } else {
            selected = Some(reading);
        }
    }
    if seen.len() != expected.len() * Role::ALL.len() {
        return Err(Status::Unavailable);
    }
    if mixed {
        return Ok(Route::Mixed);
    }
    Ok(
        match selected.and_then(|reading| reading.endpoint.clone()) {
            Some(id) => Route::Endpoint { id },
            None => Route::FollowDefault,
        },
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Write {
    pub process: Process,
    pub direction: Direction,
    pub role: Role,
    /// 空值清除该应用的持久化端点，恢复跟随系统。
    pub endpoint: Option<String>,
}

/// 枚举后先验证完整目标，写入前再逐条复核进程与端点。
pub fn plan(
    expected: &[Process],
    current: &[Process],
    direction: Direction,
    choice: &Choice,
) -> Result<Vec<Write>, Status> {
    if !valid_roster(expected)
        || !expected
            .iter()
            .all(|process| current.iter().any(|current| process.is_same(current)))
    {
        return Err(Status::Unavailable);
    }
    let endpoint = match choice {
        Choice::FollowDefault => None,
        Choice::Endpoint { id } if !id.is_empty() => Some(id),
        Choice::Endpoint { .. } => return Err(Status::Unavailable),
    };
    Ok(expected
        .iter()
        .flat_map(|process| {
            Role::ALL.into_iter().map(move |role| Write {
                process: process.clone(),
                direction,
                role,
                endpoint: endpoint.cloned(),
            })
        })
        .collect())
}

fn valid_roster(processes: &[Process]) -> bool {
    let mut seen = HashSet::new();
    !processes.is_empty()
        && processes.iter().all(|process| {
            process.pid != 0 && process.started_at_100ns != 0 && seen.insert(process.pid)
        })
}

pub fn same_endpoint(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.eq_ignore_ascii_case(right),
        (None, None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests;
