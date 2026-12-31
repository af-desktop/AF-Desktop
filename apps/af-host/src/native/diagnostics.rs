use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use af_contract::{Command, input, taskbar};
use windows::Win32::{
    System::SystemInformation::GetTickCount64, UI::WindowsAndMessaging::IsWindowVisible,
};

use super::Host;

pub(super) struct Publisher {
    latest: Arc<Mutex<Option<taskbar::Snapshot>>>,
    wake: mpsc::SyncSender<()>,
    next: Instant,
    input_enabled: bool,
}

impl Publisher {
    pub fn start(input_enabled: bool) -> std::io::Result<Self> {
        let latest = Arc::new(Mutex::new(None));
        let worker_latest = Arc::clone(&latest);
        let (wake, pending) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("af-taskbar-diagnostics".into())
            .spawn(move || {
                while pending.recv().is_ok() {
                    let snapshot = worker_latest
                        .lock()
                        .unwrap_or_else(|poisoned| {
                            af_diagnostics::warning("AF-HOST-001", "mutex_poisoned_recovered");
                            poisoned.into_inner()
                        })
                        .take();
                    if let Some(snapshot) = snapshot {
                        let _ = af_client::query(Command::TaskbarPublish { snapshot });
                    }
                }
            })?;
        Ok(Self {
            latest,
            wake,
            next: Instant::now(),
            input_enabled,
        })
    }

    pub fn publish(&mut self, hosts: &[Host]) {
        let now = Instant::now();
        if now < self.next {
            return;
        }
        self.next = now + Duration::from_millis(250);
        // SAFETY: 系统时钟无参数，同一机器的后台用它拒绝超龄快照。
        let captured_tick_ms = unsafe { GetTickCount64() };
        let snapshot = taskbar::Snapshot {
            captured_tick_ms,
            input_enabled: self.input_enabled,
            hosts: hosts.iter().map(snapshot_host).collect(),
        };
        let latest = match self.latest.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                af_diagnostics::warning("AF-HOST-001", "mutex_poisoned_recovered");
                Some(poisoned.into_inner())
            }
            Err(std::sync::TryLockError::WouldBlock) => None,
        };
        if let Some(mut latest) = latest {
            *latest = Some(snapshot);
            let _ = self.wake.try_send(());
        }
    }
}

fn snapshot_host(host: &Host) -> taskbar::Host {
    // SAFETY: 发布发生在创建该 HWND 的窗口线程上。
    let visible = host.enabled && !host.moving && unsafe { IsWindowVisible(host.hwnd).as_bool() };
    let rect = |r: &super::Rect| input::Rect {
        left_px: host.screen.left + r.x,
        top_px: host.screen.top + r.y,
        right_px: host.screen.left + r.x + r.w,
        bottom_px: host.screen.top + r.y + r.h,
    };
    taskbar::Host {
        hwnd: host.hwnd.0 as u64,
        taskbar: host.identity.clone(),
        display_id: host.display.clone(),
        moving: host.moving,
        visible,
        editing: host.edit_mode,
        presented_frames: host.renderer.as_ref().map_or(0, |r| r.frames),
        layout: host
            .layout
            .as_ref()
            .filter(|layout| layout.identity == host.identity)
            .cloned(),
        regions_px: if visible {
            host.region_rects.iter().map(rect).collect()
        } else {
            vec![]
        },
        media_regions_px: if !visible {
            vec![]
        } else if let Some(live) = &host.live {
            live.visible
                .iter()
                .map(|visible| rect(&visible.frame.body))
                .collect()
        } else {
            host.views
                .iter()
                .flat_map(|view| &view.components)
                .filter(|component| component.member == "media")
                .map(|component| rect(&component.rect))
                .collect()
        },
    }
}
