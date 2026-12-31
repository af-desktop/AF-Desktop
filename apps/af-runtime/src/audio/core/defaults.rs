//! 默认端点切换通过 WPF 固定基线使用的 PolicyConfig ABI。

use std::ffi::c_void;

use windows::Win32::Foundation::{E_NOINTERFACE, REGDB_E_CLASSNOTREG};
use windows::Win32::Media::Audio::IMMEndpoint;
use windows_core::{GUID, HSTRING, IUnknown_Vtbl, PCWSTR, imp::define_interface};

use af_contract::audio::DefaultResult;

use super::*;

const POLICY_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

define_interface!(
    PolicyConfig,
    PolicyConfigVtbl,
    0xf8679f50_850a_41cf_9c72_430f290290c8
);

#[repr(C)]
pub struct PolicyConfigVtbl {
    base__: IUnknown_Vtbl,
    // 基线 IPolicyConfig 在 SetDefaultEndpoint 之前定义十个方法。
    unused: [usize; 10],
    set_default_endpoint: unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT,
}

pub(in crate::audio) fn set_default(
    id: &str,
    direction: Direction,
    communications: bool,
    current: impl Fn() -> bool,
) -> Result<DefaultResult> {
    let apartment = Apartment::enter()?;
    let enumerator = enumerator(&apartment)?;
    let device_id = HSTRING::from(id);
    let flow = native_flow(direction);
    // SAFETY: 端点 ID 是此请求的无 NUL UTF-16 字符串，枚举器属于当前 MTA。
    let Ok(device) = (unsafe { enumerator.GetDevice(&device_id) }) else {
        return Ok(DefaultResult {
            status: Status::Unavailable,
            readback: None,
        });
    };
    if !active(&device, flow) {
        return Ok(DefaultResult {
            status: Status::Unavailable,
            readback: None,
        });
    }
    let roles = &Role::ALL[..if communications { 3 } else { 2 }];
    let mut changes = Vec::with_capacity(roles.len());
    for &role in roles {
        let matched = default_id(&enumerator, flow, role)?
            .is_some_and(|previous| previous.eq_ignore_ascii_case(id));
        changes.push((role, matched));
    }
    if !current() {
        return Ok(DefaultResult {
            status: Status::Cancelled,
            readback: None,
        });
    }
    let mut status = if changes.iter().all(|(_, matched)| *matched) {
        Status::Unchanged
    } else {
        // SAFETY: 使用固定基线的 CLSID 与 IID，在同一 MTA 激活并释放对象。
        let policy: PolicyConfig =
            match unsafe { CoCreateInstance(&POLICY_CLIENT, None, CLSCTX_ALL) } {
                Ok(policy) => policy,
                Err(error) if matches!(error.code(), E_NOINTERFACE | REGDB_E_CLASSNOTREG) => {
                    return Ok(DefaultResult {
                        status: Status::Unsupported,
                        readback: None,
                    });
                }
                Err(error) => return Err(error),
            };
        apply_roles(&changes, &current, |role| {
            if !active(&device, flow) {
                return WriteResult::Disappeared;
            }
            if !current() {
                return WriteResult::Disappeared;
            }
            // SAFETY: 角色与端点已复核。调用对应 IID 的固定 ABI 槽位。
            let result = unsafe {
                (policy.vtable().set_default_endpoint)(
                    policy.as_raw(),
                    PCWSTR(device_id.as_ptr()),
                    native_role(role),
                )
            };
            if result.is_ok() {
                WriteResult::Applied
            } else {
                WriteResult::Failed
            }
        })
    };
    let mut state = ReadState::Complete;
    let defaults = default_endpoints(&enumerator, flow, &mut state);
    let readback = read_device(&device, direction, &defaults).ok();
    if matches!(status, Status::Applied | Status::Unchanged)
        && (state != ReadState::Complete
            || !readback
                .as_ref()
                .is_some_and(|device| roles.iter().all(|role| device.default_roles.contains(role))))
    {
        status = Status::Partial;
    }
    Ok(DefaultResult { status, readback })
}

pub(super) fn active(device: &IMMDevice, flow: EDataFlow) -> bool {
    // SAFETY: 端点属于当前 MTA，状态和方向均为只读。
    unsafe {
        device
            .GetState()
            .is_ok_and(|state| state == DEVICE_STATE_ACTIVE)
            && device
                .cast::<IMMEndpoint>()
                .and_then(|endpoint| endpoint.GetDataFlow())
                .is_ok_and(|direction| direction == flow)
    }
}

fn apply_roles(
    changes: &[(Role, bool)],
    current: impl Fn() -> bool,
    mut write: impl FnMut(Role) -> WriteResult,
) -> Status {
    let mut results = Vec::with_capacity(changes.len());
    for &(role, matched) in changes {
        if !current() {
            break;
        }
        if matched {
            results.push(WriteResult::Unchanged);
            continue;
        }
        let result = write(role);
        results.push(result);
        if result != WriteResult::Applied {
            break;
        }
    }
    volume::classify(&results, !current())
}

#[cfg(test)]
mod tests;
