//! 常驻进程从选中媒体快照发布通知意图与目标屏幕。

use std::mem::size_of;

use af_contract::{
    input::Rect,
    media::{MediaSnapshot, Playback},
    notifications::{Intent, Monitor, Notice, Status, Track},
    settings::NotificationSettings,
};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::{
    Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
    Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
        MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
    },
};
use windows::Win32::UI::{
    HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
    WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible,
    },
};
use windows::core::BOOL;

use super::{Observation, TrackChange};

pub(crate) struct Service {
    settings: NotificationSettings,
    tracks: TrackChange,
    latest: Option<Notice>,
}

impl Service {
    pub fn new(enabled: bool) -> Self {
        Self {
            settings: NotificationSettings {
                enabled,
                ..Default::default()
            },
            tracks: TrackChange::default(),
            latest: None,
        }
    }

    pub fn enabled(&self) -> bool {
        self.settings.enabled
    }

    pub fn configure(&mut self, settings: NotificationSettings) {
        if self.settings != settings {
            self.settings = settings;
            self.tracks = TrackChange::default();
            self.latest = None;
        }
    }

    pub fn observe(&mut self, snapshot: &MediaSnapshot) {
        if self.enabled() {
            let fixed = self.settings.fixed_display.clone();
            self.apply(snapshot, || display_context(fixed.as_deref()));
        }
    }

    pub fn clear(&mut self) {
        self.latest = None;
        self.tracks.observe(Observation {
            track: None,
            playing: false,
            enabled: self.enabled(),
            fullscreen: false,
            show_when_fullscreen: false,
        });
    }

    pub fn status(&self) -> Status {
        Status {
            enabled: self.enabled(),
            settings: self.settings.clone(),
            latest: self.latest.clone(),
        }
    }

    fn apply(
        &mut self,
        snapshot: &MediaSnapshot,
        context: impl FnOnce() -> (Option<Monitor>, bool),
    ) {
        let Some((session, track)) = snapshot.selected().and_then(|session| {
            session.track.as_ref().map(|track| {
                (
                    session,
                    Track {
                        source_id: session.source_id.clone(),
                        source_name: session.source_id.clone(),
                        title: track.title.clone(),
                        artist: track.artist.clone(),
                        artwork_available: track.artwork_available,
                    },
                )
            })
        }) else {
            self.clear();
            return;
        };
        if self.latest.as_ref().is_some_and(|notice| {
            notice.track.identity() != track.identity() || notice.session_key != session.key
        }) {
            self.latest = None;
        }
        let mut queried = None;
        let mut context = Some(context);
        let Some(intent) = self.tracks.observe_with(
            Some(track.clone()),
            session.playback == Playback::Playing,
            self.enabled(),
            self.settings.show_when_fullscreen,
            || {
                queried
                    .get_or_insert_with(|| context.take().expect("display context queried once")())
                    .1
            },
        ) else {
            return;
        };
        let monitor = match intent {
            Intent::Show => queried
                .get_or_insert_with(|| context.take().expect("display context queried once")())
                .0
                .take(),
            Intent::Update => self.latest.take().map(|notice| notice.monitor),
        };
        self.latest = monitor.map(|monitor| Notice {
            media_sequence: snapshot.sequence,
            session_key: session.key.clone(),
            generation: session.generation,
            intent,
            track,
            monitor,
            anchor: self.settings.anchor,
        });
    }
}

fn display_context(fixed: Option<&str>) -> (Option<Monitor>, bool) {
    // SAFETY: 查询当前桌面的窗口和显示器，所有 Win32 输出均写到局部变量。
    unsafe {
        let hwnd = GetForegroundWindow();
        let primary = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let foreground = if hwnd.is_invalid() {
            primary
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY)
        };
        let fullscreen = monitor_info(foreground)
            .is_some_and(|info| is_fullscreen(hwnd, info.monitorInfo.rcMonitor));
        let target = if let Some(id) = fixed {
            find_monitor(id).unwrap_or(primary)
        } else {
            foreground
        };
        (read_monitor(target), fullscreen)
    }
}

pub(super) fn monitor_info(monitor: HMONITOR) -> Option<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: MONITORINFOEXW 带有正确的长度，API 校验显示器句柄。
    unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) }
        .as_bool()
        .then_some(info)
}

pub(super) fn monitor_id(info: &MONITORINFOEXW) -> String {
    let end = info
        .szDevice
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(info.szDevice.len());
    String::from_utf16_lossy(&info.szDevice[..end])
}

fn read_monitor(monitor: HMONITOR) -> Option<Monitor> {
    let info = monitor_info(monitor)?;
    let area = info.monitorInfo.rcWork;
    let (dpi_x, dpi_y) = dpi(monitor);
    Some(Monitor {
        id: monitor_id(&info),
        work_area_px: Rect {
            left_px: area.left,
            top_px: area.top,
            right_px: area.right,
            bottom_px: area.bottom,
        },
        dpi_x,
        dpi_y,
    })
}

fn find_monitor(id: &str) -> Option<HMONITOR> {
    monitors().into_iter().find(|&monitor| {
        monitor_info(monitor).is_some_and(|info| monitor_id(&info).eq_ignore_ascii_case(id))
    })
}

pub(super) fn monitors() -> Vec<HMONITOR> {
    let mut monitors = Vec::<HMONITOR>::new();
    // SAFETY: 枚举同步进行，回调只在此调用期间向本地列表写入句柄。
    if !unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitors),
            LPARAM((&raw mut monitors) as isize),
        )
    }
    .as_bool()
    {
        monitors.clear();
    }
    monitors
}

unsafe extern "system" fn collect_monitors(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    state: LPARAM,
) -> BOOL {
    // SAFETY: state 是同步枚举期间有效的 Vec 地址。
    unsafe { (*(state.0 as *mut Vec<HMONITOR>)).push(monitor) };
    true.into()
}

fn dpi(monitor: HMONITOR) -> (u32, u32) {
    let (mut x, mut y) = (96, 96);
    // SAFETY: 显示器来自当前桌面枚举，两个 DPI 槽位在调用中可写。
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.is_ok()
        && x != 0
        && y != 0
    {
        (x, y)
    } else {
        (96, 96)
    }
}

fn is_fullscreen(hwnd: HWND, monitor: RECT) -> bool {
    // SAFETY: Win32 校验可能已失效的前台 HWND，输出缓冲区大小固定。
    unsafe {
        if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0;
        if GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0 || pid == std::process::id() {
            return false;
        }
        let mut class = [0u16; 128];
        let count = GetClassNameW(hwnd, &mut class);
        if count <= 0
            || matches!(
                String::from_utf16_lossy(&class[..count as usize]).as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            )
        {
            return false;
        }
        let mut bounds = RECT::default();
        let got_bounds = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut bounds).cast(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
            || GetWindowRect(hwnd, &mut bounds).is_ok();
        got_bounds && covers(bounds, monitor)
    }
}

fn covers(window: RECT, monitor: RECT) -> bool {
    window.left < window.right
        && window.top < window.bottom
        && monitor.left < monitor.right
        && monitor.top < monitor.bottom
        && window.left <= monitor.left.saturating_add(2)
        && window.top <= monitor.top.saturating_add(2)
        && window.right >= monitor.right.saturating_sub(2)
        && window.bottom >= monitor.bottom.saturating_sub(2)
}

#[cfg(test)]
#[test]
fn live_notifications_use_selected_generation_and_keep_monitor_on_content_update() {
    use af_contract::media::{MediaSession, Track as MediaTrack};
    use std::cell::Cell;

    let mut service = Service::new(true);
    let context_calls = Cell::new(0usize);
    let monitor = Monitor {
        id: "first".into(),
        work_area_px: Rect {
            left_px: 0,
            top_px: 0,
            right_px: 1280,
            bottom_px: 720,
        },
        dpi_x: 96,
        dpi_y: 96,
    };
    let mut snapshot = MediaSnapshot {
        sequence: 1,
        selection: af_media::Selection {
            key: Some("session".into()),
            ..Default::default()
        },
        sessions: vec![MediaSession {
            key: "session".into(),
            source_id: "player".into(),
            generation: 1,
            playback: Playback::Playing,
            timeline: None,
            commands: vec![],
            track: Some(MediaTrack {
                title: "One".into(),
                artist: String::new(),
                album: String::new(),
                artwork_available: false,
                is_video: false,
                source_track_id: None,
                netease_metadata_origin: None,
            }),
        }],
        netease: None,
        kugou: None,
    };
    service.apply(&snapshot, || {
        context_calls.set(context_calls.get() + 1);
        (Some(monitor.clone()), false)
    });
    assert_eq!(context_calls.get(), 0);
    assert!(service.status().latest.is_none());
    snapshot.sessions[0].track.as_mut().unwrap().title = "Two".into();
    snapshot.sessions[0].generation = 2;
    snapshot.sequence = 2;
    service.apply(&snapshot, || {
        context_calls.set(context_calls.get() + 1);
        (Some(monitor.clone()), false)
    });
    assert_eq!(context_calls.get(), 1);
    assert_eq!(service.status().latest.unwrap().intent, Intent::Show);
    // Steady playback on the same track must not query Win32 display context.
    snapshot.sequence = 3;
    service.apply(&snapshot, || {
        panic!("display_context must not run on steady playback");
    });
    snapshot.sessions[0].track.as_mut().unwrap().artist = "Artist".into();
    snapshot.sequence = 4;
    service.apply(&snapshot, || {
        panic!("display_context must not run on metadata update");
    });
    let updated = service.status().latest.unwrap();
    assert_eq!(
        (updated.intent, updated.generation, updated.monitor.id),
        (Intent::Update, 2, monitor.id)
    );
    snapshot.selection.recovering = true;
    service.apply(&snapshot, || {
        panic!("display_context must not run when recovering");
    });
    assert!(service.status().latest.is_none());
}
