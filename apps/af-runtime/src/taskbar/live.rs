use std::collections::HashSet;

use af_contract::{
    Failure,
    input::{Hit, Point, Surface},
    taskbar::{Host, Snapshot},
};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetParent, GetWindowThreadProcessId, WindowFromPhysicalPoint,
};

pub(crate) const MAX_AGE_MS: u64 = 1_500;
const MAX_HOSTS: usize = 32;
const MAX_REGIONS: usize = 256;

#[derive(Default)]
pub(crate) struct Registry {
    latest: Option<(u32, Snapshot)>,
    invalidated_tick_ms: Option<u64>,
}

impl Registry {
    pub fn invalidate(&mut self) {
        self.latest = None;
        self.invalidated_tick_ms = Some(tick_ms());
    }

    pub fn publish(&mut self, pid: u32, snapshot: Snapshot) -> Result<bool, Failure> {
        self.accept(pid, snapshot, tick_ms(), owns_window)
    }

    pub fn inspect(&self) -> Result<Snapshot, Failure> {
        let (pid, snapshot) = self
            .latest
            .as_ref()
            .filter(|(_, snapshot)| fresh(snapshot, tick_ms()))
            .ok_or_else(|| Failure::Unavailable("No current taskbar host snapshot".into()))?;
        let mut snapshot = snapshot.clone();
        snapshot.hosts.retain(|host| owns_window(*pid, host));
        Ok(snapshot)
    }

    fn input_snapshot(&self) -> Option<&(u32, Snapshot)> {
        self.latest
            .as_ref()
            .filter(|(_, snapshot)| snapshot.input_enabled && fresh(snapshot, tick_ms()))
    }

    pub fn wants_input(&self) -> bool {
        self.input_snapshot()
            .is_some_and(|(pid, snapshot)| snapshot.hosts.iter().any(|host| input_host(*pid, host)))
    }

    pub fn owns_hit(&self, hit: Hit) -> bool {
        self.input_snapshot().is_some_and(|(pid, snapshot)| {
            snapshot.hosts.iter().any(|host| {
                host.hwnd == hit.owner
                    && host.taskbar.generation == hit.generation
                    && input_host(*pid, host)
            })
        })
    }

    pub fn hit(&self, point: Point) -> Option<Hit> {
        let (pid, snapshot) = self.input_snapshot()?;
        // SAFETY: API 以物理像素值查询当前命中的窗口，句柄在使用前复核归属。
        let window = unsafe {
            WindowFromPhysicalPoint(POINT {
                x: point.x_px,
                y: point.y_px,
            })
        };
        let host = snapshot.hosts.iter().find(|host| {
            host.hwnd == window.0 as u64
                && input_host(*pid, host)
                && host
                    .media_regions_px
                    .iter()
                    .any(|rect| rect.contains(point))
        })?;
        Some(Hit {
            owner: host.hwnd,
            generation: host.taskbar.generation,
            surface: Surface::Text,
        })
    }

    fn accept(
        &mut self,
        pid: u32,
        snapshot: Snapshot,
        now: u64,
        owned: impl Fn(u32, &Host) -> bool,
    ) -> Result<bool, Failure> {
        if !fresh(&snapshot, now)
            || self
                .invalidated_tick_ms
                .is_some_and(|tick| snapshot.captured_tick_ms <= tick)
        {
            return Err(Failure::Rejected("Taskbar snapshot expired".into()));
        }
        let mut windows = HashSet::new();
        if snapshot.hosts.len() > MAX_HOSTS
            || snapshot.hosts.iter().any(|host| {
                host.hwnd == 0
                    || host.taskbar.hwnd == 0
                    || host.taskbar.generation == 0
                    || !windows.insert(host.hwnd)
                    || host.regions_px.len() > MAX_REGIONS
                    || host.media_regions_px.len() > MAX_REGIONS
                    || host
                        .layout
                        .as_ref()
                        .is_some_and(|layout| layout.identity != host.taskbar)
                    || (!host.visible
                        && (!host.regions_px.is_empty() || !host.media_regions_px.is_empty()))
            })
        {
            return Err(Failure::Contract("Invalid taskbar host snapshot".into()));
        }
        if snapshot.hosts.iter().any(|host| !owned(pid, host)) {
            return Err(Failure::Rejected(
                "Taskbar window is no longer owned by its publisher".into(),
            ));
        }
        if let Some((owner, previous)) = &self.latest {
            if *owner != pid
                && fresh(previous, now)
                && previous.hosts.iter().any(|host| owned(*owner, host))
            {
                return Err(Failure::Rejected(
                    "Another taskbar publisher owns the active hosts".into(),
                ));
            }
            if *owner == pid
                && (previous.captured_tick_ms >= snapshot.captured_tick_ms
                    || snapshot.hosts.iter().any(|host| {
                        previous.hosts.iter().any(|old| {
                            old.hwnd == host.hwnd
                                && old.taskbar.generation > host.taskbar.generation
                        })
                    }))
            {
                return Err(Failure::Rejected(
                    "Taskbar host snapshot is out of date".into(),
                ));
            }
        }
        let changed = self.latest.as_ref().is_none_or(|(owner, previous)| {
            *owner != pid
                || !fresh(previous, now)
                || previous.input_enabled != snapshot.input_enabled
                || previous.hosts.len() != snapshot.hosts.len()
                || previous
                    .hosts
                    .iter()
                    .zip(&snapshot.hosts)
                    .any(|(old, new)| {
                        old.hwnd != new.hwnd
                            || old.taskbar != new.taskbar
                            || old.visible != new.visible
                            || old.moving != new.moving
                            || old.editing != new.editing
                    })
        });
        self.latest = Some((pid, snapshot));
        Ok(changed)
    }
}

fn fresh(snapshot: &Snapshot, now: u64) -> bool {
    now.checked_sub(snapshot.captured_tick_ms)
        .is_some_and(|age| age <= MAX_AGE_MS)
}

pub(crate) fn tick_ms() -> u64 {
    // SAFETY: 无参数的单调系统时钟，同一台机器的进程共享起点。
    unsafe { GetTickCount64() }
}

fn owns_window(pid: u32, host: &Host) -> bool {
    let hwnd = HWND(host.hwnd as usize as _);
    let mut actual = 0;
    // SAFETY: Win32 校验传入的 HWND 令牌，PID 输出指向有效槽位。
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut actual)) != 0
            && actual == pid
            && GetParent(hwnd).ok() == Some(HWND(host.taskbar.hwnd as usize as _))
    }
}

fn input_host(pid: u32, host: &Host) -> bool {
    if !host.visible
        || host.moving
        || host.editing
        || host.media_regions_px.is_empty()
        || !owns_window(pid, host)
    {
        return false;
    }
    let mut class = [0u16; 64];
    // SAFETY: HWND 已验证归属，类名输出写入局部数组。
    let length = unsafe { GetClassNameW(HWND(host.hwnd as usize as _), &mut class) };
    length > 0
        && String::from_utf16_lossy(&class[..length as usize])
            == af_contract::identity::WIN32_CLASS_TASKBAR_HOST
}

#[cfg(test)]
#[test]
fn taskbar_registry_rejects_stale_generations_and_preserves_active_publisher() {
    let mut registry = Registry::default();
    let snapshot = |captured_tick_ms, generation| Snapshot {
        captured_tick_ms,
        input_enabled: false,
        hosts: vec![Host {
            hwnd: 2,
            taskbar: af_taskbar::Identity {
                hwnd: 1,
                generation,
                dpi: 96,
                length_px: 800,
                thickness_px: 48,
                vertical: false,
            },
            display_id: "test".into(),
            moving: false,
            visible: false,
            editing: false,
            presented_frames: 0,
            layout: None,
            regions_px: vec![],
            media_regions_px: vec![],
        }],
    };
    registry
        .accept(10, snapshot(100, 4), 101, |_, _| true)
        .unwrap();
    assert!(
        registry
            .accept(10, snapshot(105, 3), 106, |_, _| true)
            .is_err()
    );
    assert!(
        registry
            .accept(11, snapshot(106, 4), 107, |_, _| true)
            .is_err()
    );
    assert!(
        registry
            .accept(10, snapshot(100, 5), 108, |_, _| true)
            .is_err()
    );
    assert!(
        registry
            .accept(10, snapshot(109, 5), 2_000, |_, _| true)
            .is_err()
    );
    registry
        .accept(11, snapshot(2_000, 1), 2_001, |_, _| true)
        .unwrap();
}
