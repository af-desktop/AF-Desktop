//! 蓝牙/无线外设的 HID 电量第 3 级只读回退查询通道。

use std::mem::{offset_of, size_of};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use af_audio::hid_battery::{self, HidBatteryKind, HidBatteryValue};
use af_audio::migration::physical_container_guid;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDD_ATTRIBUTES, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid, HidD_SetFeature,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPROP_TYPE_GUID, DEVPROPTYPE,
};
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::core::{GUID, HRESULT, PCWSTR};

const MAX_HID_INTERFACES: u32 = 64;
const MAX_DETAIL_BYTES: usize = 8_192;

const VID_LOGITECH: u16 = 0x046D;
const VID_RAZER: u16 = 0x1532;
const VID_ROG: u16 = 0x0B05;
const VID_ATK_PRIMARY: u16 = 0x3554;
const VID_ATK_SECONDARY: u16 = 0x373B;

struct Devices(HDEVINFO);

impl Drop for Devices {
    fn drop(&mut self) {
        // SAFETY: 此处独占 SetupAPI 返回的 HID 设备信息集。
        let _ = unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

pub(super) fn battery(containers: &[GUID], current: &impl Fn() -> bool) -> Option<HidBatteryValue> {
    if !current() {
        return None;
    }
    let valid_containers = filter_physical_containers(containers);
    if valid_containers.is_empty() {
        return None;
    }

    // SAFETY: HidD_GetHidGuid 返回系统定义的 HID 接口类 GUID，无共享状态风险。
    let hid_guid = unsafe { HidD_GetHidGuid() };
    // SAFETY: 枚举当前已连接的 HID 接口类设备，返回句柄交由 Devices RAII 守卫释放。
    let devices = Devices(
        unsafe {
            SetupDiGetClassDevsW(
                Some(&hid_guid),
                PCWSTR::null(),
                None,
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
        }
        .ok()?,
    );

    for index in 0..MAX_HID_INTERFACES {
        if !current() {
            return None;
        }
        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: devices 信息集有效，iface_data 已初始化 cbSize。
        if let Err(error) = unsafe {
            SetupDiEnumDeviceInterfaces(devices.0, None, &hid_guid, index, &mut iface_data)
        } {
            if error.code() == HRESULT::from_win32(ERROR_NO_MORE_ITEMS.0) {
                break;
            }
            continue;
        }

        let Some((device_path, dev_info)) = interface_detail(&devices, &iface_data) else {
            continue;
        };
        if !matches_container(&devices, &dev_info, &valid_containers) {
            continue;
        }
        if !current() {
            return None;
        }
        let Some(handle) = open_hid_handle(&device_path) else {
            continue;
        };
        if !current() {
            return None;
        }
        if let Some(value) = query_handle(&handle, current) {
            return Some(value);
        }
    }

    None
}

fn filter_physical_containers(containers: &[GUID]) -> Vec<GUID> {
    containers
        .iter()
        .copied()
        .filter(|guid| {
            let formatted = format_guid(guid);
            physical_container_guid(Some(&formatted)).is_some()
        })
        .collect()
}

fn format_guid(guid: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7],
    )
}

fn interface_detail(
    devices: &Devices,
    iface_data: &SP_DEVICE_INTERFACE_DATA,
) -> Option<(Vec<u16>, SP_DEVINFO_DATA)> {
    let mut required_size = 0u32;
    // SAFETY: 首次调用传入 None 缓冲区仅查询详情结构所需字节数。
    let _ = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            devices.0,
            iface_data,
            None,
            0,
            Some(&mut required_size),
            None,
        )
    };
    let required = required_size as usize;
    let header_size = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    let path_offset = offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    if required < header_size || required > MAX_DETAIL_BYTES || required <= path_offset {
        return None;
    }

    let mut storage = vec![0u32; required.div_ceil(size_of::<u32>())];
    let detail_ptr = storage
        .as_mut_ptr()
        .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    let mut dev_info = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
        ..Default::default()
    };

    // SAFETY: storage 按 u32 对齐且字节数不小于 required_size；cbSize 为当前架构期望的结构体大小。
    unsafe {
        std::ptr::addr_of_mut!((*detail_ptr).cbSize).write(header_size as u32);
        SetupDiGetDeviceInterfaceDetailW(
            devices.0,
            iface_data,
            Some(detail_ptr),
            required_size,
            None,
            Some(&mut dev_info),
        )
        .ok()?;
    }

    // SAFETY: storage 拥有 required 字节有效初始化内存，按小端 u16 切片提取 NUL 结尾路径避免越界引用。
    let raw_bytes = unsafe { std::slice::from_raw_parts(storage.as_ptr().cast::<u8>(), required) };
    let path_bytes = raw_bytes.get(path_offset..)?;
    let mut wide = Vec::with_capacity(path_bytes.len() / 2 + 1);
    for pair in path_bytes.as_chunks::<2>().0 {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            break;
        }
        wide.push(unit);
    }
    if wide.is_empty() {
        return None;
    }
    wide.push(0);
    Some((wide, dev_info))
}

fn matches_container(devices: &Devices, info: &SP_DEVINFO_DATA, containers: &[GUID]) -> bool {
    let mut kind = DEVPROPTYPE::default();
    let mut bytes = [0u8; 16];
    let mut size = 0u32;
    // SAFETY: info 属于活动 devices 信息集，输出参数均为有效本地缓冲。
    let read_ok = unsafe {
        SetupDiGetDevicePropertyW(
            devices.0,
            info,
            &DEVPKEY_Device_ContainerId,
            &mut kind,
            Some(&mut bytes),
            Some(&mut size),
            0,
        )
    }
    .is_ok();
    if !read_ok || kind != DEVPROP_TYPE_GUID || size as usize != bytes.len() {
        return false;
    }
    containers.contains(&container_guid(bytes))
}

fn container_guid([a, b, c, d, e, f, g, h, tail @ ..]: [u8; 16]) -> GUID {
    GUID::from_values(
        u32::from_le_bytes([a, b, c, d]),
        u16::from_le_bytes([e, f]),
        u16::from_le_bytes([g, h]),
        tail,
    )
}

fn open_hid_handle(path_wide: &[u16]) -> Option<OwnedHandle> {
    let path = PCWSTR(path_wide.as_ptr());
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    for access in [GENERIC_READ.0 | GENERIC_WRITE.0, GENERIC_READ.0, 0] {
        // SAFETY: path 为 NUL 结尾 UTF-16 设备接口路径；成功返回的句柄交由 OwnedHandle RAII 释放。
        let opened = unsafe {
            CreateFileW(
                path,
                access,
                share,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        if let Ok(handle) = opened
            && !handle.is_invalid()
        {
            // SAFETY: CreateFileW 返回了调用方独占的有效内核句柄。
            return Some(unsafe { OwnedHandle::from_raw_handle(handle.0) });
        }
    }
    None
}

fn query_handle(handle: &OwnedHandle, current: &impl Fn() -> bool) -> Option<HidBatteryValue> {
    let raw = HANDLE(handle.as_raw_handle());
    let mut attrs = HIDD_ATTRIBUTES {
        Size: size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    // SAFETY: raw 指向当前有效的 HID 句柄，attrs 已设置 Size 字段。
    if !unsafe { HidD_GetAttributes(raw, &mut attrs) } {
        return None;
    }
    if !current() {
        return None;
    }

    if attrs.VendorID == VID_LOGITECH {
        return query_logitech_feature(raw, current);
    }

    for &(kind, sequence, field) in vendor_profiles(attrs.VendorID) {
        if !current() {
            return None;
        }
        if let Some(value) = query_vendor_feature(raw, kind, sequence, field, current) {
            return Some(value);
        }
    }

    None
}

fn vendor_profiles(vendor_id: u16) -> &'static [(HidBatteryKind, u8, u8)] {
    match vendor_id {
        VID_RAZER => &[
            (HidBatteryKind::RazerHeadset, 1, 0x21),
            (HidBatteryKind::RazerMouse, 0x1F, 0x80),
        ],
        VID_ROG => &[(HidBatteryKind::Rog, 1, 0x21)],
        VID_ATK_PRIMARY | VID_ATK_SECONDARY => &[
            (HidBatteryKind::AtkHeadset, 1, 0x21),
            (HidBatteryKind::AtkMouse, 1, 0x21),
            (HidBatteryKind::Mchose, 1, 0x21),
        ],
        _ => &[],
    }
}

fn query_logitech_feature(handle: HANDLE, current: &impl Fn() -> bool) -> Option<HidBatteryValue> {
    if !current() {
        return None;
    }
    let mut frame = [0u8; 20];
    frame[0] = 0x11;
    // SAFETY: handle 为当前有效的非重叠 HID 句柄，frame 长度与传入字节数一致。
    if !unsafe { HidD_GetFeature(handle, frame.as_mut_ptr().cast(), frame.len() as u32) } {
        return None;
    }
    parse_logitech_feature(&frame)
}

fn parse_logitech_feature(frame: &[u8]) -> Option<HidBatteryValue> {
    if frame.len() != 20 || frame[0] != 0x11 {
        return None;
    }
    let slot = frame[1];
    let feature = frame[2];
    hid_battery::parse_logitech(frame, slot, feature, true)
        .or_else(|| hid_battery::parse_logitech(frame, slot, feature, false))
}

fn query_vendor_feature(
    handle: HANDLE,
    kind: HidBatteryKind,
    sequence: u8,
    field: u8,
    current: &impl Fn() -> bool,
) -> Option<HidBatteryValue> {
    let query_frame = hid_battery::query(kind, sequence, field)?;
    let report_id = *query_frame.first()?;

    let mut response = vec![0u8; query_frame.len()];
    response[0] = report_id;
    // SAFETY: handle 为有效 HID 句柄，response 缓冲区可写且长度匹配。
    if unsafe { HidD_GetFeature(handle, response.as_mut_ptr().cast(), response.len() as u32) }
        && let Some(value) = hid_battery::parse(kind, &response, sequence, field)
    {
        return Some(value);
    }

    if !current() {
        return None;
    }
    // SAFETY: handle 为有效 HID 句柄，query_frame 长度匹配只读查询报文。
    if !unsafe {
        HidD_SetFeature(
            handle,
            query_frame.as_ptr().cast(),
            query_frame.len() as u32,
        )
    } {
        return None;
    }

    if !current() {
        return None;
    }
    response.fill(0);
    response[0] = report_id;
    // SAFETY: handle 为有效 HID 句柄，response 缓冲区可写且长度匹配。
    if !unsafe { HidD_GetFeature(handle, response.as_mut_ptr().cast(), response.len() as u32) } {
        return None;
    }
    hid_battery::parse(kind, &response, sequence, field)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOFTWARE_CONTAINER: GUID = GUID::from_u128(0x00000000_0000_0000_ffff_ffffffffffff);

    #[test]
    fn filter_physical_containers_drops_zero_and_software_placeholders() {
        let physical = GUID::from_u128(0xaabbccdd_1122_3344_5566_77889900aabb);
        let filtered = filter_physical_containers(&[GUID::zeroed(), SOFTWARE_CONTAINER, physical]);
        assert_eq!(filtered, vec![physical]);
    }

    #[test]
    fn battery_short_circuits_when_cancelled_or_no_physical_containers() {
        let physical = GUID::from_u128(0xaabbccdd_1122_3344_5566_77889900aabb);
        assert_eq!(battery(&[], &|| true), None);
        assert_eq!(
            battery(&[GUID::zeroed(), SOFTWARE_CONTAINER], &|| true),
            None
        );
        assert_eq!(battery(&[physical], &|| false), None);
    }

    #[test]
    fn vendor_profiles_cover_known_vendors_and_skip_unknown() {
        assert!(!vendor_profiles(VID_RAZER).is_empty());
        assert!(!vendor_profiles(VID_ROG).is_empty());
        assert!(!vendor_profiles(VID_ATK_PRIMARY).is_empty());
        assert!(!vendor_profiles(VID_ATK_SECONDARY).is_empty());
        assert!(vendor_profiles(0x0000).is_empty());
        assert!(vendor_profiles(0xFFFF).is_empty());
    }

    #[test]
    fn parse_logitech_feature_accepts_unified_and_legacy_frames() {
        let mut unified = [0u8; 20];
        unified[0] = 0x11;
        unified[1] = 0x02;
        unified[2] = 0x07;
        unified[3] = 0x1E;
        unified[4] = 88;
        unified[6] = 1;
        assert_eq!(
            parse_logitech_feature(&unified),
            Some(HidBatteryValue {
                percent: 88,
                charging: Some(true),
            })
        );

        let mut legacy = [0u8; 20];
        legacy[0] = 0x11;
        legacy[1] = 0x01;
        legacy[2] = 0x05;
        legacy[3] = 0x0E;
        legacy[4] = 42;
        legacy[6] = 0;
        assert_eq!(
            parse_logitech_feature(&legacy),
            Some(HidBatteryValue {
                percent: 42,
                charging: Some(false),
            })
        );

        legacy[4] = 101;
        assert_eq!(parse_logitech_feature(&legacy), None);
    }

    #[test]
    fn container_guid_matches_windows_byte_order() {
        let bytes = [
            0x06, 0xd2, 0x7e, 0x8c, 0x8a, 0x3f, 0x27, 0x48, 0xb3, 0xab, 0xae, 0x9e, 0x1f, 0xae,
            0xfc, 0x6c,
        ];
        assert_eq!(
            format_guid(&container_guid(bytes)),
            "8c7ed206-3f8a-4827-b3ab-ae9e1faefc6c"
        );
    }
}
