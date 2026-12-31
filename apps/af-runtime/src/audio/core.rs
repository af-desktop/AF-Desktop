//! 每次调用在同一 MTA 内枚举并释放所有 Core Audio 对象。

use std::collections::HashMap;
use std::os::windows::io::AsHandle;
use std::{marker::PhantomData, rc::Rc};

mod defaults;
mod loopback;
pub(super) mod notifications;
mod routes;
mod spatial;
pub(super) use defaults::set_default;
pub(crate) use loopback::StreamConfig;
pub(super) use loopback::{inspect_spectrum, stream_spectrum};
pub(super) use routes::{application_route, applications};
pub(super) use spatial::{open_sound_settings, spatial};

use af_audio::device::{Direction, Status};
use af_audio::routing::Role;
use af_audio::volume::{self, Change, Owner, Process, Session, SessionKey, Write, WriteResult};
use af_contract::audio::{
    ApplicationVolume, ControlResult, Device, ReadState, Snapshot, application_id,
};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{E_FAIL, ERROR_NOT_FOUND, S_FALSE, S_OK};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AudioSessionStateExpired, DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED,
    DEVICE_STATE_NOTPRESENT, DEVICE_STATE_UNPLUGGED, EDataFlow, ERole, IAudioSessionControl,
    IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceCollection,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eCapture, eCommunications,
    eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
use windows::core::{Error, HRESULT, Interface, PWSTR, Result};

use crate::process_info;

struct Apartment(PhantomData<Rc<()>>);

impl Apartment {
    fn enter() -> Result<Self> {
        Self::enter_mode(COINIT_MULTITHREADED)
    }

    fn enter_mode(mode: COINIT) -> Result<Self> {
        // SAFETY: 初始化成功后由该线程的守卫配对释放。
        unsafe { CoInitializeEx(None, mode).ok()? };
        Ok(Self(PhantomData))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: 该守卫在初始化它的线程释放，此时 COM 接口已先释放。
        unsafe { CoUninitialize() };
    }
}

fn enumerator(_apartment: &Apartment) -> Result<IMMDeviceEnumerator> {
    // SAFETY: 当前线程的 MTA 已初始化，枚举器由返回值持有。
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

pub(super) fn devices() -> Result<Snapshot<Device>> {
    let apartment = Apartment::enter()?;
    let enumerator = enumerator(&apartment)?;
    let mut snapshot = Snapshot {
        state: ReadState::Complete,
        items: Vec::new(),
    };
    let mut read = false;
    let mut error = None;
    for direction in [Direction::Output, Direction::Input] {
        let flow = native_flow(direction);
        match endpoints(&enumerator, flow) {
            Ok((devices, count)) => {
                read = true;
                let defaults = default_endpoints(&enumerator, flow, &mut snapshot.state);
                for index in 0..count {
                    // SAFETY: 枚举集合属于当前 apartment，索引取自当前集合计数。
                    let item = unsafe { devices.Item(index) }
                        .and_then(|device| read_device(&device, direction, &defaults));
                    match item {
                        Ok(device) => snapshot.items.push(device),
                        Err(_) => snapshot.state = ReadState::Partial,
                    }
                }
                if defaults.iter().any(|(_, id)| {
                    !snapshot.items.iter().any(|device| {
                        device.direction == direction && device.id.eq_ignore_ascii_case(id)
                    })
                }) {
                    snapshot.state = ReadState::Partial;
                }
            }
            Err(failure) => {
                snapshot.state = ReadState::Partial;
                error = Some(failure);
            }
        }
    }
    if !read {
        return Err(error.unwrap_or_else(|| E_FAIL.into()));
    }
    snapshot.items.sort_by(|left, right| {
        left.direction
            .cmp(&right.direction)
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(snapshot)
}

fn endpoints(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
) -> Result<(IMMDeviceCollection, u32)> {
    // SAFETY: 枚举器在当前 apartment 有效，只枚举活动端点。
    unsafe {
        let devices = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let count = devices.GetCount()?;
        Ok((devices, count))
    }
}

fn default_endpoints(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    state: &mut ReadState,
) -> Vec<(Role, String)> {
    let mut defaults = Vec::new();
    for role in Role::ALL {
        match default_id(enumerator, flow, role) {
            Ok(Some(id)) => defaults.push((role, id)),
            Ok(None) => {}
            Err(_) => *state = ReadState::Partial,
        }
    }
    defaults
}

fn native_flow(direction: Direction) -> EDataFlow {
    match direction {
        Direction::Output => eRender,
        Direction::Input => eCapture,
    }
}

const ENDPOINT_PREFIX: &str = r"\\?\SWD#MMDEVAPI#";

fn device_interface_id(id: &str, direction: Direction) -> String {
    let interface = match direction {
        Direction::Output => "e6327cad-dcec-4949-ae8a-991e976a79d2",
        Direction::Input => "2eef81be-33fa-4800-9670-1cd474972c3f",
    };
    format!("{ENDPOINT_PREFIX}{id}#{{{interface}}}")
}

fn native_role(role: Role) -> ERole {
    match role {
        Role::Console => eConsole,
        Role::Multimedia => eMultimedia,
        Role::Communications => eCommunications,
    }
}

fn default_id(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    role: Role,
) -> Result<Option<String>> {
    // SAFETY: 枚举器在当前 apartment 有效，方向和角色均为受支持的枚举值。
    match unsafe { enumerator.GetDefaultAudioEndpoint(flow, native_role(role)) } {
        Ok(device) => endpoint_id(&device).map(Some),
        Err(error) if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_device(
    device: &IMMDevice,
    direction: Direction,
    defaults: &[(Role, String)],
) -> Result<Device> {
    let id = endpoint_id(device)?;
    let default_roles = defaults
        .iter()
        .filter_map(|(role, endpoint)| endpoint.eq_ignore_ascii_case(&id).then_some(*role))
        .collect();
    // SAFETY: 端点属于当前 apartment，激活端点音量接口不修改设备状态。
    let volume = unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }.ok();
    let volume_percent = volume.as_ref().and_then(|volume| {
        // SAFETY: 音量接口仍在创建它的 apartment 中。
        unsafe { volume.GetMasterVolumeLevelScalar() }
            .ok()
            .filter(|level| level.is_finite())
            .map(|level| (level.clamp(0.0, 1.0) * 100.0).round_ties_even() as u8)
    });
    let muted = volume.and_then(|volume| {
        // SAFETY: 音量接口仍在创建它的 apartment 中。
        unsafe { volume.GetMute() }.ok().map(|mute| mute.as_bool())
    });
    Ok(Device {
        id,
        direction,
        name: endpoint_name(device),
        default_roles,
        volume_percent,
        muted,
    })
}

fn endpoint_id(device: &IMMDevice) -> Result<String> {
    // SAFETY: GetId 成功时转交任务分配器管理的字符串。
    take_string(unsafe { device.GetId()? })
}

fn endpoint_name(device: &IMMDevice) -> Option<String> {
    // SAFETY: 属性存储为只读，PROPVARIANT 在读取结束后清理。
    let raw = unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let mut property = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let raw = PropVariantToStringAlloc(&property);
        let _ = PropVariantClear(&mut property);
        raw.ok()?
    };
    take_string(raw).ok().filter(|name| !name.is_empty())
}

// 与 DEVICE_STATEMASK_ALL (0x0F) 等价，显式组合全部端点状态掩码。
const ALL_DEVICE_STATES: DEVICE_STATE = DEVICE_STATE(
    DEVICE_STATE_ACTIVE.0
        | DEVICE_STATE_DISABLED.0
        | DEVICE_STATE_NOTPRESENT.0
        | DEVICE_STATE_UNPLUGGED.0,
);

pub(crate) fn all_device_snapshots()
-> Result<Vec<(Direction, Vec<af_audio::migration::DeviceSnapshot>)>> {
    let apartment = Apartment::enter()?;
    let enumerator = enumerator(&apartment)?;
    let mut results = Vec::with_capacity(2);
    for direction in [Direction::Output, Direction::Input] {
        // SAFETY: 枚举器在当前 apartment 有效，枚举全部状态端点以支持迁移对账。
        let devices =
            unsafe { enumerator.EnumAudioEndpoints(native_flow(direction), ALL_DEVICE_STATES)? };
        // SAFETY: 集合属于当前 apartment，索引由 GetCount 给出。
        let count = unsafe { devices.GetCount()? };
        let mut snapshots = Vec::with_capacity(count as usize);
        for index in 0..count {
            // SAFETY: 集合有效且索引严格小于 count。
            let Ok(device) = (unsafe { devices.Item(index) }) else {
                continue;
            };
            let Ok(id) = endpoint_id(&device) else {
                continue;
            };
            let trimmed = id.trim();
            if trimmed.is_empty() {
                continue;
            }
            let system_name = endpoint_name(&device).unwrap_or_default();
            snapshots.push(af_audio::migration::DeviceSnapshot {
                endpoint_id: trimmed.to_owned(),
                system_name,
            });
        }
        results.push((direction, snapshots));
    }
    Ok(results)
}

fn take_string(raw: PWSTR) -> Result<String> {
    if raw.is_null() {
        return Err(E_FAIL.into());
    }
    // SAFETY: 只接收 COM 成功返回的 NUL 结尾任务分配器字符串，复制后释放。
    let value = unsafe { raw.to_string() };
    unsafe { CoTaskMemFree(Some(raw.as_ptr().cast())) };
    value.map_err(|_| Error::from(E_FAIL))
}

pub(super) fn sessions() -> Result<Snapshot<ApplicationVolume>> {
    let apartment = Apartment::enter()?;
    let enumerator = enumerator(&apartment)?;
    let scanned = scan_sessions(&enumerator)?;
    Ok(Snapshot {
        state: scanned.state,
        items: volume::aggregate(&scanned.items)
            .into_iter()
            .map(Into::into)
            .collect(),
    })
}

struct NativeSessions {
    local_session: u32,
    state: ReadState,
    items: Vec<Session>,
    controls: Vec<IAudioSessionControl>,
    process_cache: HashMap<u32, Option<Process>>,
}

fn scan_sessions(enumerator: &IMMDeviceEnumerator) -> Result<NativeSessions> {
    let (devices, count) = endpoints(enumerator, eRender)?;
    let local_session =
        process_info::session(std::process::id()).ok_or_else(|| Error::from(E_FAIL))?;
    let mut scanned = NativeSessions {
        local_session,
        state: ReadState::Complete,
        items: Vec::new(),
        controls: Vec::new(),
        process_cache: HashMap::new(),
    };
    let mut read = count == 0;
    let mut error = None;
    for index in 0..count {
        // SAFETY: 枚举集合属于当前 apartment，索引取自当前集合计数。
        let endpoint = unsafe { devices.Item(index) };
        match endpoint.and_then(|device| endpoint_sessions(&device, &mut scanned)) {
            Ok(()) => read = true,
            Err(failure) => {
                scanned.state = ReadState::Partial;
                error = Some(failure);
            }
        }
    }
    if !read {
        return Err(error.unwrap_or_else(|| E_FAIL.into()));
    }
    Ok(scanned)
}

fn endpoint_sessions(device: &IMMDevice, scanned: &mut NativeSessions) -> Result<()> {
    let endpoint = endpoint_id(device)?;
    visit_sessions(device, |control| {
        match control.and_then(|control| {
            read_session(
                &control,
                &endpoint,
                scanned.local_session,
                Some(&mut scanned.process_cache),
            )
            .map(|session| session.map(|(session, _)| (session, control)))
        }) {
            Ok(Some((session, control))) if session.writable => {
                scanned.items.push(session);
                scanned.controls.push(control);
            }
            Ok(_) => {}
            Err(_) => scanned.state = ReadState::Partial,
        }
    })
}

fn visit_sessions(
    device: &IMMDevice,
    mut visit: impl FnMut(Result<IAudioSessionControl>),
) -> Result<()> {
    // SAFETY: 端点、会话管理器和枚举器仅在当前 MTA 内使用。
    let manager = unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)? };
    let sessions = unsafe { manager.GetSessionEnumerator()? };
    let count = unsafe { sessions.GetCount()? };
    for index in 0..count {
        // SAFETY: 枚举器有效，索引来自本次会话计数。拔除或会话退出由 HRESULT 报告。
        visit(unsafe { sessions.GetSession(index) });
    }
    Ok(())
}

fn read_session(
    control: &IAudioSessionControl,
    endpoint: &str,
    local_session: u32,
    process_cache: Option<&mut HashMap<u32, Option<Process>>>,
) -> Result<Option<(Session, bool)>> {
    let Some((identity, owner, writable)) =
        session_owner_cached(control, local_session, process_cache)?
    else {
        return Ok(None);
    };
    // SAFETY: 所有接口均从当前 MTA 的同一会话查询，字符串成功返回后交给 take_string。
    unsafe {
        let volume: ISimpleAudioVolume = control.cast()?;
        let level = volume.GetMasterVolume()?;
        if !level.is_finite() {
            return Err(E_FAIL.into());
        }
        Ok(Some((
            Session {
                key: SessionKey {
                    endpoint: endpoint.to_owned(),
                    instance: take_string(identity.GetSessionInstanceIdentifier()?)?,
                },
                owner,
                expired: false,
                level,
                muted: volume.GetMute()?.as_bool(),
                writable,
            },
            writable,
        )))
    }
}

fn session_owner(
    control: &IAudioSessionControl,
    local_session: u32,
) -> Result<Option<(IAudioSessionControl2, Owner, bool)>> {
    session_owner_cached(control, local_session, None)
}

fn session_owner_cached(
    control: &IAudioSessionControl,
    local_session: u32,
    process_cache: Option<&mut HashMap<u32, Option<Process>>>,
) -> Result<Option<(IAudioSessionControl2, Owner, bool)>> {
    // SAFETY: 会话与 PID 读数均在拥有接口的 MTA 内读取。
    unsafe {
        if control.GetState()? == AudioSessionStateExpired {
            return Ok(None);
        }
        let identity: IAudioSessionControl2 = control.cast()?;
        let (owner, writable) = match identity.IsSystemSoundsSession() {
            S_OK => (Owner::SystemSounds, true),
            S_FALSE => {
                let mut pid = 0;
                // 保留 HRESULT，区分一个进程的会话与仅返回发起 PID 的共享会话。
                let status = (identity.vtable().GetProcessId)(identity.as_raw(), &mut pid);
                status.ok()?;
                if pid == 0
                    || pid == std::process::id()
                    || process_info::session(pid) != Some(local_session)
                {
                    return Ok(None);
                }
                let process = match process_cache {
                    Some(cache) => read_process_cached(pid, cache),
                    None => read_process(pid),
                }
                .ok_or_else(|| Error::from(E_FAIL))?;
                (Owner::Process { process }, status == S_OK)
            }
            failure => {
                failure.ok()?;
                return Err(E_FAIL.into());
            }
        };
        Ok(Some((identity, owner, writable)))
    }
}

pub(super) fn apply_application(
    id: &str,
    change: Change,
    current: impl Fn() -> bool,
) -> Result<ControlResult> {
    if !current() {
        return Ok(ControlResult {
            status: Status::Cancelled,
            readback: None,
        });
    }
    let apartment = Apartment::enter()?;
    let enumerator = enumerator(&apartment)?;
    let scanned = scan_sessions(&enumerator)?;
    let Some(target) = volume::aggregate(&scanned.items)
        .into_iter()
        .find(|item| application_id(&item.application) == id)
    else {
        return Ok(ControlResult {
            status: Status::Unavailable,
            readback: None,
        });
    };
    let writes = volume::plan(&scanned.items, &target.application, change);
    let mut outcomes = Vec::with_capacity(writes.len());
    for write in writes {
        if !current() {
            break;
        }
        let control = scanned
            .items
            .iter()
            .zip(&scanned.controls)
            .find(|(session, _)| session.key == write.key)
            .map(|(_, control)| control);
        let outcome = control.map_or(WriteResult::Disappeared, |control| {
            apply_session(control, &write, scanned.local_session, &current)
        });
        outcomes.push(outcome);
    }
    let mut status = volume::classify(&outcomes, !current());
    if !current() {
        return Ok(ControlResult {
            status,
            readback: None,
        });
    }
    let verified = scan_sessions(&enumerator).ok();
    let complete = scanned.state == ReadState::Complete
        && verified
            .as_ref()
            .is_some_and(|scan| scan.state == ReadState::Complete);
    let readback = verified.and_then(|scan| {
        volume::aggregate(&scan.items)
            .into_iter()
            .find(|item| item.application == target.application)
            .map(Into::into)
    });
    if matches!(status, Status::Applied | Status::Unchanged) && (!complete || readback.is_none()) {
        status = Status::Partial;
    }
    Ok(ControlResult { status, readback })
}

fn apply_session(
    control: &IAudioSessionControl,
    write: &Write,
    local_session: u32,
    current: &impl Fn() -> bool,
) -> WriteResult {
    let snapshot = || {
        read_session(control, &write.key.endpoint, local_session, None)
            .ok()
            .flatten()
            .filter(|(session, _)| write.is_current(session))
    };
    let Some((session, writable)) = snapshot() else {
        return WriteResult::Disappeared;
    };
    if !writable {
        return WriteResult::Failed;
    }
    let Ok(volume) = control.cast::<ISimpleAudioVolume>() else {
        return WriteResult::Disappeared;
    };
    let mut changed = false;
    if let Some(percent) = write.volume_percent {
        let desired = f32::from(percent) / 100.0;
        if (session.level - desired).abs() > 0.0001 {
            if !current() {
                return WriteResult::Disappeared;
            }
            // SAFETY: 本 apartment 的会话身份已复核，标量限制在零到一。
            if unsafe { volume.SetMasterVolume(desired, std::ptr::null()) }.is_err() {
                return WriteResult::Failed;
            }
            changed = true;
        }
    }
    if let Some(muted) = write.muted {
        let result = if changed {
            snapshot()
        } else {
            Some((session, writable))
        };
        let Some((session, true)) = result else {
            return if changed {
                WriteResult::Partial
            } else {
                WriteResult::Disappeared
            };
        };
        if session.muted != muted {
            if !current() {
                return if changed {
                    WriteResult::Partial
                } else {
                    WriteResult::Disappeared
                };
            }
            // SAFETY: 会话代际已复核，事件上下文为可选的空指针。
            if unsafe { volume.SetMute(muted, std::ptr::null()) }.is_err() {
                return if changed {
                    WriteResult::Partial
                } else {
                    WriteResult::Failed
                };
            }
            changed = true;
        }
    }
    if changed {
        WriteResult::Applied
    } else {
        WriteResult::Unchanged
    }
}

fn read_process_cached(pid: u32, cache: &mut HashMap<u32, Option<Process>>) -> Option<Process> {
    cache
        .entry(pid)
        .or_insert_with(|| read_process(pid))
        .clone()
}

fn read_process(pid: u32) -> Option<Process> {
    let handle = process_info::open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?;
    let handle = handle.as_handle();
    let started_at_100ns = process_info::created_at_100ns(handle).ok()?;
    let executable = process_info::image(handle)
        .ok()
        .and_then(|image| image.into_string().ok());
    let package = process_info::package_identity(handle);
    process_info::is_active(handle).then_some(Process {
        pid,
        started_at_100ns,
        executable,
        package,
    })
}
