use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROP_TYPE_UINT32,
    DEVPROPTYPE,
};
use windows::Win32::Foundation::{DEVPROPKEY, ERROR_NO_MORE_ITEMS};
use windows::core::{GUID, HRESULT, PCWSTR, Result};

use super::ensure_current;

// 蓝牙驱动可在 PnP 节点公布电量。缺失或不匹配的类型不能当作百分比。
const BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};

struct Devices(HDEVINFO);

impl Drop for Devices {
    fn drop(&mut self) {
        // SAFETY: 此处独占 SetupAPI 返回的设备信息集。
        let _ = unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

pub(super) fn battery(containers: &[GUID], current: &impl Fn() -> bool) -> Result<Option<u8>> {
    if containers.is_empty() {
        return Ok(None);
    }
    ensure_current(current)?;
    // SAFETY: 不带类、枚举器和父窗口，读取已存在设备的独占信息集。
    let devices = Devices(unsafe {
        SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_ALLCLASSES)?
    });
    for index in 0.. {
        ensure_current(current)?;
        let mut info = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: info 使用当前架构的结构大小，信息集仍由 devices 持有。
        if let Err(error) = unsafe { SetupDiEnumDeviceInfo(devices.0, index, &mut info) } {
            if error.code() == HRESULT::from_win32(ERROR_NO_MORE_ITEMS.0) {
                break;
            }
            return Err(error);
        }
        if let Some(level) = read_node(&devices, &info, containers) {
            return Ok(Some(level));
        }
    }
    Ok(None)
}

fn read_node(devices: &Devices, info: &SP_DEVINFO_DATA, containers: &[GUID]) -> Option<u8> {
    let mut instance = [0u16; 512];
    // SAFETY: info 来自此信息集，缓冲区长度由绑定传给 Windows。
    unsafe { SetupDiGetDeviceInstanceIdW(devices.0, info, Some(&mut instance), None) }.ok()?;
    let prefix = String::from_utf16(&instance[..3]).ok()?;
    if !prefix.eq_ignore_ascii_case("BTH") {
        return None;
    }
    let mut bytes = [0; 16];
    let (kind, size) = property(devices, info, &DEVPKEY_Device_ContainerId, &mut bytes)?;
    if kind != DEVPROP_TYPE_GUID
        || size != bytes.len()
        || !containers.contains(&container_guid(bytes))
    {
        return None;
    }
    let (kind, size) = property(devices, info, &BATTERY, &mut bytes)?;
    percent(kind, bytes.get(..size)?)
}

fn container_guid([a, b, c, d, e, f, g, h, tail @ ..]: [u8; 16]) -> GUID {
    GUID::from_values(
        u32::from_le_bytes([a, b, c, d]),
        u16::from_le_bytes([e, f]),
        u16::from_le_bytes([g, h]),
        tail,
    )
}

fn property(
    devices: &Devices,
    info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
    bytes: &mut [u8],
) -> Option<(DEVPROPTYPE, usize)> {
    let mut kind = DEVPROPTYPE::default();
    let mut size = 0;
    // SAFETY: info 属于活动信息集。类型、大小及缓冲区均为可写的本地变量。
    unsafe {
        SetupDiGetDevicePropertyW(
            devices.0,
            info,
            key,
            &mut kind,
            Some(bytes),
            Some(&mut size),
            0,
        )
    }
    .ok()?;
    Some((kind, size as usize))
}

fn percent(kind: DEVPROPTYPE, value: &[u8]) -> Option<u8> {
    let level = match (kind, value) {
        (DEVPROP_TYPE_BYTE, [level]) => u32::from(*level),
        (DEVPROP_TYPE_UINT32, [a, b, c, d]) => u32::from_le_bytes([*a, *b, *c, *d]),
        _ => return None,
    };
    (level <= 100).then_some(level as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_properties_require_the_expected_type_length_and_range() {
        assert_eq!(percent(DEVPROP_TYPE_BYTE, &[0]), Some(0));
        assert_eq!(percent(DEVPROP_TYPE_UINT32, &[100, 0, 0, 0]), Some(100));
        assert_eq!(percent(DEVPROP_TYPE_BYTE, &[101]), None);
        assert_eq!(percent(DEVPROP_TYPE_BYTE, &[60, 0]), None);
        assert_eq!(percent(DEVPROP_TYPE_UINT32, &[0, 1, 0, 0]), None);
        assert_eq!(percent(DEVPROP_TYPE_GUID, &[60]), None);
    }

    #[test]
    fn container_guid_preserves_the_windows_field_byte_order() {
        let bytes = [
            0x19, 0xa3, 0x4e, 0x10, 0xe2, 0x6e, 0x01, 0x47, 0xbd, 0x47, 0x8d, 0xdb, 0xf4, 0x25,
            0xbb, 0xe5,
        ];
        assert_eq!(container_guid(bytes), BATTERY.fmtid);
    }
}
