//! 专用消息线程拥有鼠标 Raw Input 注册及 message-only HWND。

use std::mem::{offset_of, size_of};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use af_contract::{
    Failure,
    input::{DeviceHotkey, Diagnostic, Point},
};
use tokio::sync::{Semaphore, mpsc, oneshot};
use windows::Win32::Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::{
    GetRawInputData, GetRegisteredRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
    RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RAWMOUSE, RID_INPUT, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK,
    RIDEV_REMOVE, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GIDC_REMOVAL, GetCursorPos,
    GetMessagePos, GetMessageW, HWND_MESSAGE, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP, RI_MOUSE_RIGHT_BUTTON_DOWN,
    RI_MOUSE_RIGHT_BUTTON_UP, RI_MOUSE_WHEEL, RegisterClassW, UnregisterClassW, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_HOTKEY, WM_INPUT, WM_INPUT_DEVICE_CHANGE, WM_QUIT, WNDCLASSW,
};
use windows::Win32::UI::{
    HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
    Input::KeyboardAndMouse::{
        GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
        VK_SHIFT,
    },
};
use windows::core::{Error, HSTRING, PCWSTR, Result as WinResult};

const CLASS_NAME: &str = af_contract::identity::WIN32_CLASS_RAW_INPUT;
const TRANSITIONS: u32 = RI_MOUSE_LEFT_BUTTON_DOWN
    | RI_MOUSE_LEFT_BUTTON_UP
    | RI_MOUSE_RIGHT_BUTTON_DOWN
    | RI_MOUSE_RIGHT_BUTTON_UP;
const QUEUE_CAPACITY: usize = 64;
const START_STOP_TIMEOUT: Duration = Duration::from_millis(750);
const SAMPLE_WINDOW: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub(crate) struct Service {
    slot: Arc<Semaphore>,
    generation: Arc<AtomicU64>,
}

impl Service {
    pub fn new() -> Self {
        Self {
            slot: Arc::new(Semaphore::new(1)),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub async fn inspect(&self) -> Result<Diagnostic, Failure> {
        let (generation, mut worker) = self.open(true, Vec::new()).await?;
        let deadline = tokio::time::Instant::now() + SAMPLE_WINDOW;
        loop {
            match tokio::time::timeout_at(deadline, worker.next()).await {
                Ok(Some(_)) => {}
                Ok(None) => {
                    worker.stop().await?;
                    return Err(Failure::Unavailable(
                        "Raw Input stopped during sampling".into(),
                    ));
                }
                Err(_) => break,
            }
        }
        worker.stop().await?;
        Ok(worker.diagnostic(generation, true))
    }

    pub(super) async fn open(
        &self,
        mouse: bool,
        hotkeys: Vec<DeviceHotkey>,
    ) -> Result<(u64, Worker), Failure> {
        let worker = Worker::start(&self.slot, mouse, hotkeys).await?;
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        Ok((generation, worker))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WheelSource {
    RawInput,
    // 预留给托盘悬停低级滚轮钩子路径，供跨源 1:1 去重使用。
    #[allow(dead_code)]
    HoverHook,
}

pub(crate) enum Packet {
    Mouse {
        flags: u32,
        wheel: i16,
        wheel_source: WheelSource,
        tick: u32,
        cursor: Point,
        shift: bool,
        device: usize,
    },
    Removed {
        device: usize,
    },
    Hotkey {
        binding: DeviceHotkey,
        tick: u32,
    },
}

#[derive(Default)]
struct Control {
    stopping: AtomicBool,
    thread_id: Mutex<Option<u32>>,
    dropped: AtomicU64,
    errors: AtomicU64,
    transitions: AtomicU64,
    wheels: AtomicU64,
    removed: AtomicU64,
    hotkeys_registered: AtomicU64,
    hotkeys_unavailable: AtomicU64,
}

impl Control {
    fn stop(&self) {
        if self.stopping.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(id) = *self.thread_id.lock().unwrap() {
            // SAFETY: 工作者先创建消息队列，再发布线程 ID，退出前在同一锁内清除。
            let _ = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }
}

pub(super) struct Worker {
    control: Arc<Control>,
    packets: mpsc::Receiver<Packet>,
    done: Option<oneshot::Receiver<WinResult<()>>>,
    mouse: bool,
}

impl Worker {
    async fn start(
        slot: &Arc<Semaphore>,
        mouse: bool,
        hotkeys: Vec<DeviceHotkey>,
    ) -> Result<Self, Failure> {
        let permit = Arc::clone(slot)
            .try_acquire_owned()
            .map_err(|_| Failure::Unavailable("Raw Input worker is busy".into()))?;
        let control = Arc::new(Control::default());
        let thread_control = Arc::clone(&control);
        let (packets, receiver) = mpsc::channel(QUEUE_CAPACITY);
        let (ready, started) = oneshot::channel();
        let (done, finished) = oneshot::channel();
        std::thread::Builder::new()
            .name("af-raw-input".into())
            .spawn(move || {
                let result = thread_main(&thread_control, ready, &packets, mouse, &hotkeys);
                *thread_control.thread_id.lock().unwrap() = None;
                drop(permit);
                let _ = done.send(result);
            })
            .map_err(|error| {
                Failure::Unavailable(format!("Raw Input thread could not start: {error}").into())
            })?;
        let mut worker = Self {
            control,
            packets: receiver,
            done: Some(finished),
            mouse,
        };
        match tokio::time::timeout(START_STOP_TIMEOUT, started).await {
            Ok(Ok(())) => Ok(worker),
            Ok(Err(_)) => {
                worker.stop().await?;
                Err(Failure::Unavailable(
                    "Raw Input stopped before registration".into(),
                ))
            }
            Err(_) => Err(Failure::Unavailable(
                "Raw Input registration timed out".into(),
            )),
        }
    }

    pub(super) async fn next(&mut self) -> Option<Packet> {
        self.packets.recv().await
    }

    pub(super) fn pending(&self) -> bool {
        !self.packets.is_empty()
    }

    pub(super) fn diagnostic(&self, generation: u64, unregistered: bool) -> Diagnostic {
        Diagnostic {
            generation,
            registered: self.mouse,
            unregistered: self.mouse && unregistered,
            button_transitions: self.control.transitions.load(Ordering::Relaxed),
            wheel_packets: self.control.wheels.load(Ordering::Relaxed),
            devices_removed: self.control.removed.load(Ordering::Relaxed),
            dropped_packets: self.control.dropped.load(Ordering::Relaxed),
            packet_errors: self.control.errors.load(Ordering::Relaxed),
            hotkeys_registered: self.control.hotkeys_registered.load(Ordering::Relaxed) as usize,
            hotkeys_unavailable: self.control.hotkeys_unavailable.load(Ordering::Relaxed) as usize,
        }
    }

    pub(super) async fn stop(&mut self) -> Result<(), Failure> {
        self.control.stop();
        let Some(done) = self.done.as_mut() else {
            return Ok(());
        };
        let result = tokio::time::timeout(START_STOP_TIMEOUT, done)
            .await
            .map_err(|_| Failure::Unavailable("Raw Input shutdown timed out".into()))?;
        self.done = None;
        result
            .map_err(|_| Failure::Unavailable("Raw Input thread did not report shutdown".into()))?
            .map_err(|error| Failure::Unavailable(format!("Raw Input failed: {error}").into()))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.control.stop();
    }
}

fn thread_main(
    control: &Control,
    ready: oneshot::Sender<()>,
    packets: &mpsc::Sender<Packet>,
    mouse: bool,
    hotkeys: &[DeviceHotkey],
) -> WinResult<()> {
    let mut msg = MSG::default();
    // SAFETY: 当前专用消息线程采用物理像素坐标，线程结束后该上下文销毁。
    let _ = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    // SAFETY: PeekMessage 初始化当前线程的消息队列，输出结构体有效。
    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
    *control.thread_id.lock().unwrap() = Some(unsafe { GetCurrentThreadId() });
    if control.stopping.load(Ordering::Acquire) {
        return Ok(());
    }
    if mouse && registrations()?.iter().any(is_mouse) {
        return Err(Error::new(
            E_FAIL,
            "The process already has a Raw Input mouse receiver",
        ));
    }
    let class = WindowClass::new()?;
    let window = class.window()?;
    if mouse {
        register(window.0, RIDEV_INPUTSINK | RIDEV_DEVNOTIFY)?;
    }
    let mut registered = Vec::new();
    for (index, &binding) in hotkeys.iter().enumerate() {
        let id = index as i32 + 1;
        let flags = HOT_KEY_MODIFIERS(u32::from(binding.modifiers)) | MOD_NOREPEAT;
        // SAFETY: 消息窗口由当前线程持有，ID 在该 HWND 内唯一。
        if unsafe { RegisterHotKey(Some(window.0), id, flags, u32::from(binding.key)) }.is_ok() {
            registered.push((id, binding));
        }
    }
    control
        .hotkeys_registered
        .store(registered.len() as u64, Ordering::Relaxed);
    control
        .hotkeys_unavailable
        .store((hotkeys.len() - registered.len()) as u64, Ordering::Relaxed);
    let result = if ready.send(()).is_ok() {
        pump(control, window.0, packets, &registered)
    } else {
        Ok(())
    };
    for (id, _) in registered {
        // SAFETY: 仅注销本线程成功注册的 HWND 与 ID。
        let _ = unsafe { UnregisterHotKey(Some(window.0), id) };
    }
    if !mouse {
        return result;
    }
    // 其它组件若替换了接收窗口，只关闭本线程持有的 HWND。
    let unregister = registrations().and_then(|devices| {
        if devices
            .iter()
            .any(|device| is_mouse(device) && device.hwndTarget == window.0)
        {
            register(HWND::default(), RIDEV_REMOVE)
        } else {
            Ok(())
        }
    });
    result.and(unregister)
}

fn pump(
    control: &Control,
    window: HWND,
    packets: &mpsc::Sender<Packet>,
    hotkeys: &[(i32, DeviceHotkey)],
) -> WinResult<()> {
    let mut msg = MSG::default();
    while !control.stopping.load(Ordering::Acquire) {
        // SAFETY: 当前线程拥有消息队列，msg 在调用期间可写。
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            0 => return Ok(()),
            -1 => return Err(Error::from_thread()),
            _ => {}
        }
        let packet = match (msg.hwnd == window, msg.message) {
            (true, WM_INPUT) => read_mouse(&msg)
                .inspect_err(|_| {
                    control.errors.fetch_add(1, Ordering::Relaxed);
                })
                .ok()
                .flatten(),
            (true, WM_INPUT_DEVICE_CHANGE) if msg.wParam.0 == GIDC_REMOVAL as usize => {
                Some(Packet::Removed {
                    device: msg.lParam.0 as usize,
                })
            }
            (true, WM_HOTKEY) => hotkeys.iter().find_map(|&(id, binding)| {
                let chord = (u32::from(binding.key) << 16) | u32::from(binding.modifiers);
                (msg.wParam.0 == id as usize && (msg.lParam.0 as u32 & !MOD_NOREPEAT.0) == chord)
                    .then_some(Packet::Hotkey {
                        binding,
                        tick: msg.time,
                    })
            }),
            _ => None,
        };
        // SAFETY: 将本队列取出的消息交给默认窗口过程，包含前台 WM_INPUT 的清理。
        unsafe { DispatchMessageW(&msg) };
        if let Some(packet) = packet
            && !control.stopping.load(Ordering::Acquire)
        {
            match packet {
                Packet::Mouse { flags, .. } => {
                    control.transitions.fetch_add(
                        u64::from((flags & TRANSITIONS).count_ones()),
                        Ordering::Relaxed,
                    );
                    control
                        .wheels
                        .fetch_add(u64::from(flags & RI_MOUSE_WHEEL != 0), Ordering::Relaxed);
                }
                Packet::Removed { .. } => {
                    control.removed.fetch_add(1, Ordering::Relaxed);
                }
                Packet::Hotkey { .. } => {}
            }
            if matches!(
                packets.try_send(packet),
                Err(mpsc::error::TrySendError::Full(_))
            ) {
                control.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    Ok(())
}

fn read_mouse(msg: &MSG) -> WinResult<Option<Packet>> {
    let mut raw = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    // SAFETY: HRAWINPUT 来自当前 WM_INPUT。缓冲区具备 RAWINPUT 大小和对齐。
    let copied = unsafe {
        GetRawInputData(
            HRAWINPUT(msg.lParam.0 as _),
            RID_INPUT,
            Some((&raw mut raw).cast()),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if copied == u32::MAX {
        return Err(Error::from_thread());
    }
    if copied as usize >= offset_of!(RAWINPUT, data) + size_of::<RAWMOUSE>()
        && raw.header.dwType == RIM_TYPEMOUSE.0
    {
        // SAFETY: 大小和类型已确认，系统填写了鼠标联合体成员。
        let buttons = unsafe { raw.data.mouse.Anonymous.Anonymous };
        let flags = u32::from(buttons.usButtonFlags);
        if flags & (TRANSITIONS | RI_MOUSE_WHEEL) != 0 {
            // SAFETY: 只读取 Shift 的当前状态，供滚轮组合键仲裁。
            let shift = flags & RI_MOUSE_WHEEL != 0
                && unsafe { GetAsyncKeyState(i32::from(VK_SHIFT.0)) } < 0;
            return Ok(Some(Packet::Mouse {
                flags,
                wheel: buttons.usButtonData as i16,
                wheel_source: WheelSource::RawInput,
                tick: msg.time,
                cursor: cursor_position(),
                shift,
                device: raw.header.hDevice.0 as usize,
            }));
        }
    }
    Ok(None)
}

fn cursor_position() -> Point {
    let mut cursor = POINT::default();
    // SAFETY: 输出槽在调用期间有效；本线程启用 Per-Monitor DPI v2，坐标与 Shell_NotifyIconGetRect 一致。
    if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
        Point {
            x_px: cursor.x,
            y_px: cursor.y,
        }
    } else {
        // SAFETY: 读取当前线程最近取出消息的光标屏幕坐标，高低 16 位按有符号像素解包。
        let packed = unsafe { GetMessagePos() };
        Point {
            x_px: (packed & 0xFFFF) as i16 as i32,
            y_px: ((packed >> 16) & 0xFFFF) as i16 as i32,
        }
    }
}

fn is_mouse(device: &RAWINPUTDEVICE) -> bool {
    device.usUsagePage == 1 && device.usUsage == 2
}

fn register(window: HWND, flags: RAWINPUTDEVICE_FLAGS) -> WinResult<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 2,
        dwFlags: flags,
        hwndTarget: window,
    };
    // SAFETY: 注册使用当前线程有效的 HWND，注销时窗口参数为空。
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
}

fn registrations() -> WinResult<Vec<RAWINPUTDEVICE>> {
    let mut count = 0;
    let size = size_of::<RAWINPUTDEVICE>() as u32;
    // SAFETY: 空数组只查询所需条数。
    if unsafe { GetRegisteredRawInputDevices(None, &mut count, size) } == u32::MAX {
        return Err(Error::from_thread());
    }
    let mut devices = vec![RAWINPUTDEVICE::default(); count as usize];
    if count != 0 {
        // SAFETY: 数组可写且容量与传入条数一致。表增大时 API 返回失败。
        let read =
            unsafe { GetRegisteredRawInputDevices(Some(devices.as_mut_ptr()), &mut count, size) };
        if read == u32::MAX {
            return Err(Error::from_thread());
        }
        devices.truncate(read as usize);
    }
    Ok(devices)
}

struct WindowClass {
    instance: HINSTANCE,
    name: HSTRING,
}

impl WindowClass {
    fn new() -> WinResult<Self> {
        // SAFETY: 空模块名返回本进程的模块句柄，无需释放。
        let instance = HINSTANCE(unsafe { GetModuleHandleW(PCWSTR::null()) }?.0);
        let name = HSTRING::from(CLASS_NAME);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: PCWSTR(name.as_ptr()),
            ..Default::default()
        };
        // SAFETY: 类名在调用期间有效，窗口过程具有静态生命周期。
        if unsafe { RegisterClassW(&class) } == 0 {
            return Err(Error::from_thread());
        }
        Ok(Self { instance, name })
    }

    fn window(&self) -> WinResult<Window> {
        // SAFETY: 使用本线程注册的窗口类。HWND_MESSAGE 创建不可见的纯消息窗口。
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(self.name.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(self.instance),
                None,
            )
        }
        .map(Window)
    }
}

impl Drop for WindowClass {
    fn drop(&mut self) {
        // SAFETY: 本类由当前线程注册，所属窗口已先销毁。
        let _ = unsafe { UnregisterClassW(PCWSTR(self.name.as_ptr()), Some(self.instance)) };
    }
}

struct Window(HWND);

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: 当前线程是该 HWND 的创建者和唯一所有者。
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: 原样传递系统调用窗口过程时提供的有效参数。
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires Windows Raw Input registration"]
async fn raw_mouse_registration_keeps_its_owner_and_stops_idempotently() {
    let slot = Arc::new(Semaphore::new(2));
    assert!(!registrations().unwrap().iter().any(is_mouse));
    let mut first = Worker::start(&slot, true, Vec::new()).await.unwrap();
    let current = registrations().unwrap().into_iter().find(is_mouse).unwrap();
    assert!(Worker::start(&slot, true, Vec::new()).await.is_err());
    assert_eq!(
        registrations().unwrap().into_iter().find(is_mouse),
        Some(current)
    );
    first.stop().await.unwrap();
    first.stop().await.unwrap();
    assert!(!registrations().unwrap().iter().any(is_mouse));
}
