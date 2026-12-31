//! 按选中媒体身份解析活动输出，COM 对象留在采集线程。

use std::{collections::HashMap, path::Path};

use af_audio::{
    routing::Role,
    volume::{Owner, Process},
};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl, IMMDeviceEnumerator, eRender,
};
use windows::core::{Interface, Result};

use super::super::{
    default_id, endpoint_id, endpoints, read_process_cached, session_owner_cached, visit_sessions,
};
use super::Request;
use crate::media::{independent::ProcessIdentity, source::matches_source};
use crate::process_info;

const AUDIBLE_PEAK: f32 = 0.002;

pub(super) fn endpoint(
    enumerator: &IMMDeviceEnumerator,
    source: &str,
    current: Option<&str>,
    request: &Request<'_>,
) -> Result<Option<String>> {
    let default = default_id(enumerator, eRender, Role::Multimedia)
        .ok()
        .flatten();
    let mut process_cache = HashMap::new();
    let mut candidates = Vec::new();
    scan(
        enumerator,
        source,
        request,
        &mut process_cache,
        |id, _, peak, _| {
            candidates.push((id.to_owned(), peak));
        },
    )?;
    Ok(select(candidates, current, default.as_deref()))
}

pub(super) fn process(
    enumerator: &IMMDeviceEnumerator,
    source: &str,
    current: Option<ProcessIdentity>,
    request: &Request<'_>,
) -> Result<Option<ProcessIdentity>> {
    let processes = process_info::processes()?;
    let parents: HashMap<_, _> = processes
        .iter()
        .map(|row| (row.pid, row.parent_pid))
        .collect();
    let mut process_cache: HashMap<u32, Option<Process>> = HashMap::new();
    let mut candidates = HashMap::new();
    let mut add = |mut process: Process,
                   peak: f32,
                   process_cache: &mut HashMap<u32, Option<Process>>| {
        while request.check().is_ok()
            && let Some(&pid) = parents.get(&process.pid)
            && pid != std::process::id()
            && pid != process.pid
            && let Some(parent) = read_process_cached(pid, process_cache)
        {
            // 创建时间须递减，防止将已退出父进程的复用 PID 当作根。
            if parent.started_at_100ns >= process.started_at_100ns || !owns_source(source, &parent)
            {
                break;
            }
            process = parent;
        }
        let identity = ProcessIdentity {
            pid: process.pid,
            created_at_100ns: process.started_at_100ns,
        };
        candidates
            .entry(identity.pid)
            .and_modify(|entry: &mut (ProcessIdentity, f32)| {
                if entry.0 == identity {
                    entry.1 = entry.1.max(peak);
                } else if entry.0.created_at_100ns < identity.created_at_100ns {
                    *entry = (identity, peak);
                }
            })
            .or_insert((identity, peak));
    };
    let mut matched = false;
    scan(
        enumerator,
        source,
        request,
        &mut process_cache,
        |_, process, peak, process_cache| {
            matched = true;
            add(process, peak, process_cache);
        },
    )?;
    if !matched {
        // 暂停后会话可能消失，仅按已匹配的可执行文件身份查找。
        let name = Path::new(source)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(source);
        for row in processes {
            request.check()?;
            if row.pid != std::process::id()
                && matches_source(name, None, Some(&row.image))
                && let Some(process) = read_process_cached(row.pid, &mut process_cache)
                && owns_source(source, &process)
            {
                add(process, 0.0, &mut process_cache);
            }
        }
    }
    request.check()?;
    Ok(select_process(candidates.into_values(), current))
}

fn select_process(
    candidates: impl Iterator<Item = (ProcessIdentity, f32)>,
    current: Option<ProcessIdentity>,
) -> Option<ProcessIdentity> {
    candidates
        .max_by(|(a, peak_a), (b, peak_b)| {
            (*peak_a >= AUDIBLE_PEAK, Some(*a) == current)
                .cmp(&(*peak_b >= AUDIBLE_PEAK, Some(*b) == current))
                .then_with(|| peak_a.total_cmp(peak_b))
                .then_with(|| b.pid.cmp(&a.pid))
        })
        .map(|(identity, _)| identity)
}

fn scan(
    enumerator: &IMMDeviceEnumerator,
    source: &str,
    request: &Request<'_>,
    process_cache: &mut HashMap<u32, Option<Process>>,
    mut visit: impl FnMut(&str, Process, f32, &mut HashMap<u32, Option<Process>>),
) -> Result<()> {
    let local_session = process_info::session(std::process::id()).ok_or(E_FAIL)?;
    let (devices, count) = endpoints(enumerator, eRender)?;
    for index in 0..count {
        request.check()?;
        // SAFETY: 枚举器属于当前 MTA，索引取自同一集合。
        let Ok(device) = (unsafe { devices.Item(index) }) else {
            continue;
        };
        let Ok(id) = endpoint_id(&device) else {
            continue;
        };
        // 单个端点可能在扫描时拔除，继续读取其余活动端点。
        let _ = visit_sessions(&device, |control| {
            if request.check().is_ok()
                && let Ok(control) = control
                && let Some((process, peak)) =
                    matched_peak(&control, source, local_session, process_cache)
            {
                visit(&id, process, peak, process_cache);
            }
        });
    }
    request.check()
}

fn matched_peak(
    control: &IAudioSessionControl,
    source: &str,
    local_session: u32,
    process_cache: &mut HashMap<u32, Option<Process>>,
) -> Option<(Process, f32)> {
    let (_, Owner::Process { process }, _) =
        session_owner_cached(control, local_session, Some(process_cache)).ok()??
    else {
        return None;
    };
    if !owns_source(source, &process) {
        return None;
    }
    // SAFETY: 控件与查询到的会话级电平表均在所属 MTA 内使用。
    let peak = unsafe {
        if control.GetState().ok()? == AudioSessionStateActive {
            control
                .cast::<IAudioMeterInformation>()
                .and_then(|meter| meter.GetPeakValue())
                .unwrap_or_default()
        } else {
            0.0
        }
    };
    Some((process, peak.max(0.0)))
}

fn owns_source(source: &str, process: &Process) -> bool {
    matches_source(
        source,
        process.package.as_deref(),
        process.executable.as_deref(),
    )
}

fn select(
    candidates: Vec<(String, f32)>,
    current: Option<&str>,
    default: Option<&str>,
) -> Option<String> {
    let rank = |(id, peak): &(String, f32)| {
        (
            *peak >= AUDIBLE_PEAK,
            current.is_some_and(|current| id.eq_ignore_ascii_case(current)),
            default.is_some_and(|default| id.eq_ignore_ascii_case(default)),
        )
    };
    candidates
        .into_iter()
        .max_by(|a, b| {
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.1.total_cmp(&b.1))
                .then_with(|| b.0.cmp(&a.0))
        })
        .map(|(id, _)| id)
}

#[cfg(test)]
#[test]
fn spectrum_follow_media_prefers_audible_matches_and_keeps_current_in_a_tie() {
    assert!(matches_source(
        "chrome",
        None,
        Some(r"C:\Chrome\chrome.exe")
    ));
    assert!(matches_source(
        "player_abc!app",
        Some("Player_abc!App"),
        None
    ));
    assert!(!matches_source(
        "other",
        None,
        Some(r"C:\Chrome\chrome.exe")
    ));
    let candidates =
        |default_peak| vec![("speakers".into(), default_peak), ("headset".into(), 0.3)];
    assert_eq!(
        select(candidates(0.0), Some("SPEAKERS"), Some("speakers")).as_deref(),
        Some("headset")
    );
    assert_eq!(
        select(candidates(0.4), Some("HEADSET"), Some("speakers")).as_deref(),
        Some("headset")
    );
    assert_eq!(
        select(candidates(0.2), None, Some("speakers")).as_deref(),
        Some("speakers")
    );
    assert_eq!(select(Vec::new(), Some("headset"), Some("speakers")), None);
}

#[cfg(test)]
#[test]
fn spectrum_media_application_prefers_audible_roots_and_rejects_old_identity() {
    let a = ProcessIdentity {
        pid: 10,
        created_at_100ns: 1,
    };
    let b = ProcessIdentity {
        pid: 20,
        created_at_100ns: 1,
    };
    let restarted = ProcessIdentity {
        created_at_100ns: 2,
        ..a
    };
    assert_eq!(
        select_process([(a, 0.0), (b, 0.3)].into_iter(), Some(a)),
        Some(b)
    );
    assert_eq!(
        select_process([(a, 0.1), (b, 0.3)].into_iter(), Some(a)),
        Some(a)
    );
    assert_eq!(
        select_process([(restarted, 0.1), (b, 0.3)].into_iter(), Some(a)),
        Some(b)
    );
    assert!(
        process_info::processes()
            .unwrap()
            .iter()
            .any(|row| row.pid == std::process::id())
    );
}
