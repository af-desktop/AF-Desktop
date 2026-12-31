use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicUuids, GattCommunicationStatus, GattDeviceService, GattServiceUuids,
};
use windows::Devices::Bluetooth::{
    BluetoothCacheMode, BluetoothConnectionStatus, BluetoothLEDevice,
};
use windows::Devices::Enumeration::DeviceAccessStatus;
use windows::Storage::Streams::DataReader;
use windows::core::{Result, RuntimeType};
use windows_collections::IVectorView;
use windows_future::IAsyncOperation;

use crate::winrt;

struct Device(BluetoothLEDevice);

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

struct Services(IVectorView<GattDeviceService>);

impl Drop for Services {
    fn drop(&mut self) {
        for index in 0..self.0.Size().unwrap_or_default() {
            if let Ok(service) = self.0.GetAt(index) {
                let _ = service.Close();
            }
        }
    }
}

pub(super) struct Request<'a> {
    pub deadline: Instant,
    pub current: &'a dyn Fn() -> bool,
}

impl Request<'_> {
    pub(super) async fn read(&self, address: u64) -> Option<u8> {
        // 配对目录已筛选连接状态。按地址打开引用可以在工作线程使用。
        let device = Device(
            self.run(|| BluetoothLEDevice::FromBluetoothAddressAsync(address))
                .await?,
        );
        if device.0.BluetoothAddress().ok()? != address {
            return None;
        }
        let pairing = device.0.DeviceInformation().ok()?.Pairing().ok()?;
        let access = device.0.DeviceAccessInformation().ok()?;
        let ready = || {
            self.remaining().is_some()
                && pairing.IsPaired() == Ok(true)
                && access.CurrentStatus().is_ok_and(|status| {
                    !matches!(
                        status,
                        DeviceAccessStatus::DeniedByUser | DeviceAccessStatus::DeniedBySystem
                    )
                })
                && device.0.ConnectionStatus() == Ok(BluetoothConnectionStatus::Connected)
        };
        if !ready() {
            return None;
        }
        let service_id = GattServiceUuids::Battery().ok()?;
        let characteristic_id = GattCharacteristicUuids::BatteryLevel().ok()?;
        let found = self
            .run(|| {
                device.0.GetGattServicesForUuidWithCacheModeAsync(
                    service_id,
                    BluetoothCacheMode::Cached,
                )
            })
            .await?;
        let services = Services(found.Services().ok()?);
        if found.Status().ok()? != GattCommunicationStatus::Success {
            return None;
        }
        for index in 0..services.0.Size().ok()? {
            if !ready() {
                return None;
            }
            let Ok(service) = services.0.GetAt(index) else {
                continue;
            };
            let Some(found) = self
                .run(|| {
                    service.GetCharacteristicsForUuidWithCacheModeAsync(
                        characteristic_id,
                        BluetoothCacheMode::Cached,
                    )
                })
                .await
            else {
                continue;
            };
            if found.Status().ok() != Some(GattCommunicationStatus::Success) {
                continue;
            }
            let Ok(characteristics) = found.Characteristics() else {
                continue;
            };
            for index in 0..characteristics.Size().unwrap_or_default() {
                if !ready() {
                    return None;
                }
                let Ok(characteristic) = characteristics.GetAt(index) else {
                    continue;
                };
                let Some(reading) = self
                    .run(|| {
                        characteristic.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
                    })
                    .await
                else {
                    continue;
                };
                if !ready() {
                    return None;
                }
                if reading.Status().ok() != Some(GattCommunicationStatus::Success) {
                    continue;
                }
                let Ok(value) = reading.Value() else {
                    continue;
                };
                let Ok(length) = value.Length() else {
                    continue;
                };
                if let Some(percent) = parse_percent(length, || {
                    let reader = DataReader::FromBuffer(&value).ok()?;
                    let byte = reader.ReadByte().ok();
                    let _ = reader.Close();
                    byte
                }) {
                    return Some(percent);
                }
            }
        }
        None
    }

    fn remaining(&self) -> Option<Duration> {
        let budget = self.deadline.saturating_duration_since(Instant::now());
        ((self.current)() && !budget.is_zero()).then_some(budget)
    }

    async fn run<T: RuntimeType + 'static>(
        &self,
        start: impl FnOnce() -> Result<IAsyncOperation<T>>,
    ) -> Option<T> {
        self.remaining()?;
        let operation = start().ok()?;
        let budget = self.deadline.saturating_duration_since(Instant::now());
        winrt::wait(operation, budget).await.ok()
    }
}

fn parse_percent(length: u32, read: impl FnOnce() -> Option<u8>) -> Option<u8> {
    if length != 1 {
        return None;
    }
    read().filter(|&percent| percent <= 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_level_requires_one_byte_in_range() {
        assert_eq!(parse_percent(1, || Some(0)), Some(0));
        assert_eq!(parse_percent(1, || Some(100)), Some(100));
        assert_eq!(parse_percent(1, || Some(101)), None);
        assert_eq!(parse_percent(1, || None), None);
        assert_eq!(
            parse_percent(2, || panic!("Invalid length must not be read")),
            None
        );
    }

    #[tokio::test]
    async fn cancelled_or_expired_requests_never_start_operations() {
        for request in [
            Request {
                deadline: Instant::now(),
                current: &|| true,
            },
            Request {
                deadline: Instant::now() + Duration::from_secs(1),
                current: &|| false,
            },
        ] {
            let result: Option<u32> = request.run(|| panic!("Operation must not start")).await;
            assert_eq!(result, None);
        }
    }
}
