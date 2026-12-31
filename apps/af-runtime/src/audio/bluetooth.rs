//! 已配对设备目录与按需电量读取。

mod gatt;
mod hid;
mod pnp;

use std::time::{Duration, Instant};

use af_contract::audio::{BatteryLevel, BatterySource, BluetoothDevice};
use windows::Devices::Bluetooth::{BluetoothDevice as Classic, BluetoothLEDevice as LowEnergy};
use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind};
use windows::Foundation::IPropertyValue;
use windows::Win32::Foundation::{E_FAIL, ERROR_CANCELLED, ERROR_NOT_FOUND};
use windows::core::{Error, GUID, HRESULT, HSTRING, Interface, Result};
use windows_collections::IIterable;

use crate::winrt;

const CONTAINER: &str = "System.Devices.Aep.ContainerId";
const ADDRESS: &str = "System.Devices.Aep.DeviceAddress";
const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const SOFTWARE_CONTAINER: GUID = GUID::from_u128(0x00000000_0000_0000_ffff_ffffffffffff);

struct Peer {
    id: String,
    name: String,
    container: Option<GUID>,
    address: Option<u64>,
    connected: bool,
    low_energy: bool,
}

impl Peer {
    fn matches(&self, other: &Self) -> bool {
        self.id.eq_ignore_ascii_case(&other.id)
            || (self.container.is_some() && self.container == other.container)
            || (self.address.is_some() && self.address == other.address)
    }
}

struct Group(Vec<Peer>);

impl Group {
    fn device(&self) -> BluetoothDevice {
        let id = self.0[0].id.clone();
        let name = self
            .0
            .iter()
            .find(|peer| !peer.name.trim().is_empty())
            .map_or_else(|| id.clone(), |peer| peer.name.clone());
        BluetoothDevice {
            id,
            name,
            connected: self.0.iter().any(|peer| peer.connected),
        }
    }

    fn connected_le_addresses(&self) -> impl Iterator<Item = u64> + '_ {
        self.0.iter().filter_map(|peer| {
            if peer.low_energy && peer.connected {
                peer.address
            } else {
                None
            }
        })
    }
}

pub(super) fn devices(
    budget: Duration,
    current: impl Fn() -> bool,
) -> Result<Vec<BluetoothDevice>> {
    let _apartment = winrt::Apartment::start()?;
    let groups = catalog(budget, &current)?;
    let mut devices: Vec<_> = groups.iter().map(Group::device).collect();
    devices.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(devices)
}

pub(super) fn battery(
    id: &str,
    catalog_budget: Duration,
    battery_budget: Duration,
    current: impl Fn() -> bool,
) -> Result<(BluetoothDevice, BatteryLevel)> {
    let deadline = Instant::now() + battery_budget;
    let _apartment = winrt::Apartment::start()?;
    let group = catalog(catalog_budget, &current)?
        .into_iter()
        .find(|group| group.0.iter().any(|peer| peer.id.eq_ignore_ascii_case(id)))
        .ok_or_else(|| HRESULT::from_win32(ERROR_NOT_FOUND.0))?;
    let device = group.device();
    let level = if device.connected {
        let containers: Vec<_> = group.0.iter().filter_map(|peer| peer.container).collect();
        let percent = pnp::battery(&containers, &current).ok().flatten();
        ensure_current(&current)?;
        if let Some(percent) = percent {
            BatteryLevel::Available {
                percent,
                source: BatterySource::WindowsProperty,
                charging: None,
            }
        } else {
            let request = gatt::Request {
                deadline,
                current: &current,
            };
            let result = tokio::runtime::Handle::current().block_on(async {
                for address in group.connected_le_addresses() {
                    if let Some(percent) = request.read(address).await {
                        return Some(percent);
                    }
                }
                None
            });
            ensure_current(&current)?;
            if let Some(percent) = result {
                BatteryLevel::Available {
                    percent,
                    source: BatterySource::BleGatt,
                    charging: None,
                }
            } else if let Some(value) = hid::battery(&containers, &current) {
                BatteryLevel::Available {
                    percent: value.percent,
                    source: BatterySource::Hid,
                    charging: value.charging,
                }
            } else {
                BatteryLevel::Unavailable
            }
        }
    } else {
        BatteryLevel::Unavailable
    };
    ensure_current(&current)?;
    Ok((device, level))
}

fn catalog(budget: Duration, current: &impl Fn() -> bool) -> Result<Vec<Group>> {
    ensure_current(current)?;
    let classic = Classic::GetDeviceSelectorFromPairingState(true)?;
    let ble = LowEnergy::GetDeviceSelectorFromPairingState(true)?;
    // 仅在后台工作槽等待，计时器和管道仍由常驻运行时驱动。
    let (classic, ble) = tokio::runtime::Handle::current().block_on(async {
        tokio::try_join!(peers(&classic, false, budget), peers(&ble, true, budget))
    })?;
    ensure_current(current)?;
    Ok(group_peers(classic.into_iter().chain(ble)))
}

async fn peers(selector: &HSTRING, low_energy: bool, budget: Duration) -> Result<Vec<Peer>> {
    let names: IIterable<HSTRING> = vec![
        HSTRING::from(CONTAINER),
        HSTRING::from(ADDRESS),
        HSTRING::from(CONNECTED),
    ]
    .into();
    let operation = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        selector,
        &names,
        DeviceInformationKind::AssociationEndpoint,
    )?;
    let devices = winrt::wait(operation, budget).await?;
    (0..devices.Size()?)
        .map(|index| read_peer(devices.GetAt(index)?, low_energy))
        .collect()
}

fn read_peer(device: DeviceInformation, low_energy: bool) -> Result<Peer> {
    let properties = device.Properties()?;
    let property = |name| {
        properties
            .Lookup(&HSTRING::from(name))
            .ok()?
            .cast::<IPropertyValue>()
            .ok()
    };
    let container = property(CONTAINER)
        .and_then(|value| value.GetGuid().ok())
        .filter(|id| *id != GUID::zeroed() && *id != SOFTWARE_CONTAINER);
    let address = property(ADDRESS)
        .and_then(|value| value.GetString().ok())
        .and_then(|value| normalize_address(&value.to_string_lossy()));
    let connected = property(CONNECTED)
        .and_then(|value| value.GetBoolean().ok())
        .unwrap_or(false);
    Ok(Peer {
        id: String::from_utf16(&device.Id()?).map_err(|_| Error::from(E_FAIL))?,
        name: device.Name()?.to_string_lossy(),
        container,
        address,
        connected,
        low_energy,
    })
}

fn normalize_address(address: &str) -> Option<u64> {
    let address = address.replace([':', '-'], "");
    if address.len() != 12 || !address.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(&address, 16)
        .ok()
        .filter(|&value| value != 0)
}

fn group_peers(peers: impl IntoIterator<Item = Peer>) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for peer in peers {
        let mut group = Group(Vec::new());
        // 某个端点可同时携带容器和地址，把先前分开的两个记录合并。
        groups.retain_mut(|existing| {
            if existing.0.iter().any(|member| member.matches(&peer)) {
                group.0.append(&mut existing.0);
                false
            } else {
                true
            }
        });
        group.0.push(peer);
        groups.push(group);
    }
    for group in &mut groups {
        group.0.sort_unstable_by(|left, right| {
            left.low_energy
                .cmp(&right.low_energy)
                .then_with(|| left.id.cmp(&right.id))
        });
    }
    groups
}

fn ensure_current(current: &impl Fn() -> bool) -> Result<()> {
    if current() {
        Ok(())
    } else {
        Err(HRESULT::from_win32(ERROR_CANCELLED.0).into())
    }
}

#[cfg(test)]
mod tests;
