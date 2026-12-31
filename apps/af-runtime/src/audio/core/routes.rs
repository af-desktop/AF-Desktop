//! Windows 应用持久化路由。激活固定基线支持的两个 WinRT 接口。

use std::collections::BTreeMap;
use std::ffi::c_void;

use af_audio::device::Choice;
use af_audio::routing::{self, Observation, Route};
use af_audio::volume::Application;
use windows::Win32::Foundation::{E_NOINTERFACE, REGDB_E_CLASSNOTREG};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows_core::{HSTRING, IInspectable_Vtbl, imp::define_interface};

use af_contract::audio::{RoutableApplication, RouteResult};

use super::*;
use crate::winrt::Apartment as Winrt;

const CLASS: &str = "Windows.Media.Internal.AudioPolicyConfig";

define_interface!(
    ModernPolicy,
    PolicyVtbl,
    0xab3d4648_e242_459f_b02f_541c70306324
);
define_interface!(
    LegacyPolicy,
    PolicyVtbl,
    0x2a59116d_6c4f_45e0_a74f_707e3fef9258
);

#[repr(C)]
pub struct PolicyVtbl {
    base__: IInspectable_Vtbl,
    // 两个已知 IID 的路由方法前保留 19 个 WinRT 方法槽。
    reserved: [usize; 19],
    set: unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut c_void) -> HRESULT,
    get: unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut HSTRING) -> HRESULT,
}

enum Policy {
    Modern(ModernPolicy),
    Legacy(LegacyPolicy),
}

impl Policy {
    fn open(_runtime: &Winrt) -> Result<Self> {
        let class = HSTRING::from(CLASS);
        // SAFETY: 当前线程已初始化 WinRT。仅查询布局已知的 IID。
        unsafe {
            RoGetActivationFactory::<ModernPolicy>(&class)
                .map(Self::Modern)
                .or_else(|_| RoGetActivationFactory::<LegacyPolicy>(&class).map(Self::Legacy))
        }
    }

    fn abi(&self) -> (*mut c_void, &PolicyVtbl) {
        match self {
            Self::Modern(policy) => (policy.as_raw(), policy.vtable()),
            Self::Legacy(policy) => (policy.as_raw(), policy.vtable()),
        }
    }

    fn get(&self, process: &Process, direction: Direction, role: Role) -> Result<Option<String>> {
        let (factory, abi) = self.abi();
        let mut value = HSTRING::new();
        // SAFETY: 已知 IID 的 Get 返回调用方拥有的 HSTRING。输出初始化为空，离开作用域释放。
        let status = unsafe {
            (abi.get)(
                factory,
                process.pid,
                native_flow(direction),
                native_role(role),
                &mut value,
            )
        };
        acknowledged(status)?;
        let value = String::from_utf16(&value).map_err(|_| Error::from(E_FAIL))?;
        Ok(unpack(&value).map(str::to_owned))
    }

    fn set(&self, write: &routing::Write) -> Result<()> {
        let value = write.endpoint.as_deref().map_or_else(HSTRING::new, |id| {
            HSTRING::from(device_interface_id(id, write.direction))
        });
        let (factory, abi) = self.abi();
        // SAFETY: HSTRING 与 ABI 句柄具有相同表示。只借用句柄，值保留到原生调用返回。
        let status = unsafe {
            (abi.set)(
                factory,
                write.process.pid,
                native_flow(write.direction),
                native_role(write.role),
                std::mem::transmute_copy::<HSTRING, *mut c_void>(&value),
            )
        };
        acknowledged(status)
    }
}

fn acknowledged(status: HRESULT) -> Result<()> {
    if status == S_OK {
        Ok(())
    } else {
        status.ok()?;
        Err(E_FAIL.into())
    }
}

fn unpack(value: &str) -> Option<&str> {
    let id = if value
        .get(..ENDPOINT_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(ENDPOINT_PREFIX))
    {
        let endpoint = &value[ENDPOINT_PREFIX.len()..];
        endpoint.rsplit_once("#{").map_or(endpoint, |(id, _)| id)
    } else {
        value
    };
    (!id.is_empty()).then_some(id)
}

#[derive(Default)]
struct Group {
    processes: BTreeMap<u32, Process>,
    output: bool,
    input: bool,
}

type Groups = BTreeMap<Application, Group>;

fn roster(enumerator: &IMMDeviceEnumerator) -> Result<(Groups, ReadState)> {
    let local_session =
        process_info::session(std::process::id()).ok_or_else(|| Error::from(E_FAIL))?;
    let mut groups = Groups::new();
    let mut state = ReadState::Complete;
    let mut scanned = false;
    for direction in [Direction::Output, Direction::Input] {
        let Ok((devices, count)) = endpoints(enumerator, native_flow(direction)) else {
            state = ReadState::Partial;
            continue;
        };
        scanned = true;
        for index in 0..count {
            // SAFETY: 索引来自当前 MTA 中有效的端点集合。
            let result = unsafe { devices.Item(index) }.and_then(|device| {
                visit_sessions(&device, |control| {
                    match control.and_then(|control| session_owner(&control, local_session)) {
                        Ok(Some((_, Owner::Process { process }, true))) => {
                            if let Some(application) = process.application() {
                                let group = groups.entry(application).or_default();
                                group.processes.insert(process.pid, process);
                                group.output |= direction == Direction::Output;
                                group.input |= direction == Direction::Input;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => state = ReadState::Partial,
                    }
                })
            });
            if result.is_err() {
                state = ReadState::Partial;
            }
        }
    }
    if !scanned {
        return Err(E_FAIL.into());
    }
    Ok((groups, state))
}

pub(in crate::audio) fn applications() -> Result<Snapshot<RoutableApplication>> {
    let apartment = Apartment::enter()?;
    let enumerator = enumerator(&apartment)?;
    let (groups, state) = roster(&enumerator)?;
    Ok(Snapshot {
        state,
        items: groups
            .into_iter()
            .map(|(application, group)| RoutableApplication {
                id: application_id(&application),
                application,
                output: group.output,
                input: group.input,
                process_count: group.processes.len(),
            })
            .collect(),
    })
}

pub(in crate::audio) fn application_route(
    id: &str,
    direction: Direction,
    choice: Option<Choice>,
    current: impl Fn() -> bool,
) -> Result<RouteResult> {
    let apartment = Apartment::enter()?;
    let enumerator = enumerator(&apartment)?;
    let (groups, state) = roster(&enumerator)?;
    let Some((_, group)) = groups
        .into_iter()
        .find(|(app, _)| application_id(app) == id)
    else {
        return Ok(no_route(Status::Unavailable));
    };
    let expected: Vec<_> = group.processes.into_values().collect();
    if !current() {
        return Ok(no_route(Status::Cancelled));
    }
    let runtime = Winrt::start()?;
    let policy = match Policy::open(&runtime) {
        Ok(policy) => policy,
        Err(error)
            if matches!(error.code(), E_NOINTERFACE | REGDB_E_CLASSNOTREG)
                || error.code() == HRESULT(0x8000000f_u32 as i32) =>
        {
            return Ok(no_route(Status::Unsupported));
        }
        Err(error) => return Err(error),
    };
    let Some(choice) = choice else {
        let route = read_route(&policy, &expected, direction);
        return Ok(match route {
            Ok(route) => RouteResult {
                status: Status::Unchanged,
                route: Some(route),
            },
            Err(status) => no_route(status),
        });
    };
    let latest: Vec<_> = expected
        .iter()
        .filter_map(|process| read_process(process.pid))
        .collect();
    let writes = match routing::plan(&expected, &latest, direction, &choice) {
        Ok(writes) => writes,
        Err(status) => return Ok(no_route(status)),
    };
    let target = if let Choice::Endpoint { id } = &choice {
        let id = HSTRING::from(id);
        // SAFETY: ID 在 IPC 边界验证为无 NUL 字符串，枚举器属于当前线程。
        let device = unsafe { enumerator.GetDevice(&id) }.ok();
        let Some(device) = device.filter(|device| defaults::active(device, native_flow(direction)))
        else {
            return Ok(no_route(Status::Unavailable));
        };
        Some(device)
    } else {
        None
    };
    let mut outcomes = Vec::with_capacity(writes.len());
    for write in writes {
        if !current() {
            break;
        }
        if !process_current(&write.process)
            || target
                .as_ref()
                .is_some_and(|device| !defaults::active(device, native_flow(direction)))
        {
            outcomes.push(WriteResult::Disappeared);
            break;
        }
        let Ok(previous) = policy.get(&write.process, direction, write.role) else {
            outcomes.push(WriteResult::Failed);
            continue;
        };
        if routing::same_endpoint(previous.as_deref(), write.endpoint.as_deref()) {
            outcomes.push(WriteResult::Unchanged);
            continue;
        }
        if !process_current(&write.process)
            || target
                .as_ref()
                .is_some_and(|device| !defaults::active(device, native_flow(direction)))
            || !current()
        {
            outcomes.push(WriteResult::Disappeared);
            break;
        }
        outcomes.push(if policy.set(&write).is_ok() {
            WriteResult::Applied
        } else {
            WriteResult::Failed
        });
    }
    let mut status = volume::classify(&outcomes, !current());
    let route = current()
        .then(|| read_route(&policy, &expected, direction).ok())
        .flatten();
    if matches!(status, Status::Applied | Status::Unchanged)
        && (state != ReadState::Complete
            || !route
                .as_ref()
                .is_some_and(|route| matches_choice(route, &choice)))
    {
        status = Status::Partial;
    }
    Ok(RouteResult { status, route })
}

fn matches_choice(route: &Route, choice: &Choice) -> bool {
    match (route, choice) {
        (Route::FollowDefault, Choice::FollowDefault) => true,
        (Route::Endpoint { id }, Choice::Endpoint { id: target }) => {
            id.eq_ignore_ascii_case(target)
        }
        _ => false,
    }
}

fn process_current(process: &Process) -> bool {
    read_process(process.pid).is_some_and(|latest| process.is_same(&latest))
}

fn read_route(
    policy: &Policy,
    expected: &[Process],
    direction: Direction,
) -> std::result::Result<Route, Status> {
    let mut observations = Vec::new();
    for process in expected {
        if !process_current(process) {
            return Err(Status::Unavailable);
        }
        for role in Role::ALL {
            let endpoint = policy
                .get(process, direction, role)
                .map_err(|_| Status::Failed)?;
            observations.push(Observation {
                process: process.clone(),
                role,
                endpoint,
            });
        }
        if !process_current(process) {
            return Err(Status::Unavailable);
        }
    }
    routing::summarize(expected, &observations)
}

fn no_route(status: Status) -> RouteResult {
    RouteResult {
        status,
        route: None,
    }
}

#[cfg(test)]
mod tests;
