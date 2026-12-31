//! 隐藏的顶层窗口负责接收登录会话、电源和注销消息。

use std::cell::RefCell;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::Duration;

use af_contract::LifecycleStatus;
use tokio::sync::{oneshot, watch};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer, MSG,
    PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND, PostThreadMessageW, RegisterClassW, SetTimer,
    UnregisterClassW, WINDOW_EX_STYLE, WM_ENDSESSION, WM_POWERBROADCAST, WM_QUERYENDSESSION,
    WM_QUIT, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_POPUP, WTS_SESSION_LOCK,
    WTS_SESSION_UNLOCK,
};
use windows::core::{Error, HSTRING, PCWSTR};

const CLASS: &str = af_contract::identity::WIN32_CLASS_LIFECYCLE;
const RETRY: usize = 1;
const START_TIMEOUT: Duration = Duration::from_secs(2);
const STOP_TIMEOUT: Duration = Duration::from_millis(1_250);

struct Context {
    status: watch::Sender<LifecycleStatus>,
    shutdown: mpsc::Receiver<()>,
}

thread_local! {
    static CONTEXT: RefCell<Option<Context>> = const { RefCell::new(None) };
}

fn lock_thread_id(mutex: &Mutex<Option<u32>>) -> MutexGuard<'_, Option<u32>> {
    mutex.lock().unwrap_or_else(|poisoned| {
        af_diagnostics::warning("AF-IPC-101", "mutex_poisoned_recovered");
        poisoned.into_inner()
    })
}

pub(crate) struct Monitor {
    thread_id: Arc<Mutex<Option<u32>>>,
    shutdown: mpsc::SyncSender<()>,
    done: oneshot::Receiver<()>,
}

impl Monitor {
    pub async fn start() -> io::Result<(Self, watch::Receiver<LifecycleStatus>)> {
        let (status, updates) = watch::channel(LifecycleStatus::default());
        let (shutdown, completed) = mpsc::sync_channel(1);
        let (ready, started) = oneshot::channel();
        let (done, finished) = oneshot::channel();
        let thread_id = Arc::new(Mutex::new(None));
        let owner = Arc::clone(&thread_id);
        std::thread::Builder::new()
            .name("af-lifecycle".into())
            .spawn(move || {
                CONTEXT.set(Some(Context {
                    status,
                    shutdown: completed,
                }));
                let mut ready = Some(ready);
                let result = run_window(&owner, &mut ready);
                if let Some(ready) = ready {
                    let _ = ready.send(result);
                }
                CONTEXT.set(None);
                let _ = done.send(());
            })?;
        let monitor = Self {
            thread_id,
            shutdown,
            done: finished,
        };
        tokio::time::timeout(START_TIMEOUT, started)
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Lifecycle window startup timed out",
                )
            })?
            .map_err(io::Error::other)??;
        Ok((monitor, updates))
    }

    fn request_stop(&self) {
        let _ = self.shutdown.try_send(());
        if let Some(id) = *lock_thread_id(&self.thread_id) {
            // SAFETY: 只有已建立消息队列的线程会发布 ID，退出前持同一锁清除。
            let _ = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }

    pub async fn stop(mut self) {
        self.request_stop();
        let _ = tokio::time::timeout(STOP_TIMEOUT, &mut self.done).await;
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.request_stop();
    }
}

fn run_window(
    owner: &Mutex<Option<u32>>,
    ready: &mut Option<oneshot::Sender<io::Result<()>>>,
) -> io::Result<()> {
    // SAFETY: 使用当前模块实例，窗口过程和类名在窗口生命周期内有效。
    let module = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let class_name = HSTRING::from(CLASS);
    let class = WNDCLASSW {
        hInstance: module,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        lpfnWndProc: Some(window_proc),
        ..Default::default()
    };
    // SAFETY: 类结构只在注册调用期间借用。
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(Error::from_thread().into());
    }
    let result = run_registered_window(module, PCWSTR(class_name.as_ptr()), owner, ready);
    // SAFETY: 创建的窗口已在所属线程销毁。
    let _ = unsafe { UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(module)) };
    result
}

fn run_registered_window(
    module: HINSTANCE,
    class_name: PCWSTR,
    owner: &Mutex<Option<u32>>,
    ready: &mut Option<oneshot::Sender<io::Result<()>>>,
) -> io::Result<()> {
    // SAFETY: 类和模块由当前线程持有。顶层窗口保持隐藏以接收广播。
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module),
            None,
        )?
    };
    if !register_session(window) {
        // SAFETY: 当前线程拥有窗口。计时器用于等待登录早期的终端服务。
        let _ = unsafe { SetTimer(Some(window), RETRY, 1_000, None) };
    }
    // SAFETY: 窗口创建成功后，当前线程的消息队列已存在。
    *lock_thread_id(owner) = Some(unsafe { GetCurrentThreadId() });
    let result = match ready.take() {
        Some(sender) => {
            if sender.send(Ok(())).is_ok() {
                pump()
            } else {
                Ok(())
            }
        }
        None => Err(io::Error::other("Lifecycle startup channel missing")),
    };
    *lock_thread_id(owner) = None;
    let registered = CONTEXT.with_borrow(|context| {
        context
            .as_ref()
            .is_some_and(|context| context.status.borrow().session_notifications)
    });
    // SAFETY: 在所有者线程先注销会话与计时器，然后销毁窗口。
    unsafe {
        if registered {
            let _ = WTSUnRegisterSessionNotification(window);
        }
        let _ = KillTimer(Some(window), RETRY);
        let _ = DestroyWindow(window);
    }
    result
}

fn pump() -> io::Result<()> {
    let mut message = MSG::default();
    loop {
        // SAFETY: 当前线程持有队列，消息缓冲区在调用期间有效。
        match unsafe { GetMessageW(&mut message, None, 0, 0) }.0 {
            0 => return Ok(()),
            -1 => return Err(Error::from_thread().into()),
            _ => {}
        }
        // SAFETY: 消息由当前队列读取，分派到对应窗口过程。
        unsafe { DispatchMessageW(&message) };
    }
}

fn register_session(window: HWND) -> bool {
    // SAFETY: 注册当前线程持有的窗口，仅接收当前登录会话。
    let registered =
        unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) }.is_ok();
    if registered {
        CONTEXT.with_borrow(|context| {
            if let Some(context) = context.as_ref() {
                context
                    .status
                    .send_modify(|status| status.session_notifications = true);
            }
        });
    }
    registered
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_TIMER if wparam.0 == RETRY => {
            if register_session(window) {
                // SAFETY: 当前窗口与计时器由此线程持有。
                let _ = unsafe { KillTimer(Some(window), RETRY) };
            }
            return LRESULT(0);
        }
        WM_WTSSESSION_CHANGE | WM_POWERBROADCAST | WM_ENDSESSION => {
            CONTEXT.with_borrow(|context| {
                let Some(context) = context.as_ref() else {
                    return;
                };
                let changed = context.status.send_if_modified(|status| {
                    let next = transition(*status, message, wparam.0 as u32);
                    let changed = *status != next;
                    *status = next;
                    changed
                });
                if changed && message == WM_ENDSESSION {
                    // 等待常驻进程清理，避免系统在窗口返回后立即结束进程。
                    let _ = context.shutdown.recv_timeout(STOP_TIMEOUT);
                }
            });
            return LRESULT(isize::from(message == WM_POWERBROADCAST));
        }
        _ => {}
    }
    // SAFETY: 将 Windows 提供的窗口和消息参数原样交给默认过程。
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn transition(mut status: LifecycleStatus, message: u32, value: u32) -> LifecycleStatus {
    let previous = status;
    match (message, value) {
        (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => status.locked = true,
        (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => status.locked = false,
        (WM_POWERBROADCAST, PBT_APMSUSPEND) => status.suspended = true,
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC) => status.suspended = false,
        (WM_ENDSESSION, 1..) => status.ending = true,
        _ => {}
    }
    if previous != status {
        status.generation += 1;
    }
    status
}

#[cfg(test)]
#[test]
fn lock_and_suspend_are_independent() {
    let active = LifecycleStatus::default();
    let locked = transition(active, WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK);
    let suspended = transition(locked, WM_POWERBROADCAST, PBT_APMSUSPEND);
    let resumed = transition(suspended, WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC);
    assert!(!resumed.active());
    let unlocked = transition(resumed, WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK);
    assert!(unlocked.active());
    assert_eq!(unlocked.generation, 4);
    assert_eq!(transition(unlocked, WM_ENDSESSION, 0), unlocked);
    assert!(!transition(unlocked, WM_ENDSESSION, 1).active());
}
