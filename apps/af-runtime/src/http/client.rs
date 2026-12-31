//! 基于 Windows 原生异步 WinHTTP（`WINHTTP_FLAG_ASYNC`）的 HTTP 客户端。
//!
//! 句柄层级严格维持 `RequestContext -> ConnectHandle -> SessionHandle` 逆序释放：
//! - 所有网络阶段均走 WinHTTP 状态回调驱动异步 Future，不阻塞 Tokio 工作线程或 `spawn_blocking` 池；
//! - 通过 Windows 原生 `CreateThreadpoolTimer` 执行真实单调时钟超时，兼容精确毫秒超时与测试虚拟时钟；
//! - Future/Response 丢弃或超时时立即 `WinHttpCloseHandle` 中断在途 I/O，发送/读取缓冲由 `Arc<RequestContext>`
//!   托管直至 `WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING`，保证零悬垂指针。

use std::ffi::c_void;
use std::fmt;
use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, FILETIME, GetLastError,
};
#[cfg(test)]
use windows::Win32::Networking::WinHttp::WINHTTP_ACCESS_TYPE_NAMED_PROXY;
use windows::Win32::Networking::WinHttp::{
    API_QUERY_DATA_AVAILABLE, API_READ_DATA, API_RECEIVE_RESPONSE, API_SEND_REQUEST,
    API_WRITE_DATA, ERROR_WINHTTP_HEADER_NOT_FOUND, ERROR_WINHTTP_OPERATION_CANCELLED,
    ERROR_WINHTTP_TIMEOUT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
    WINHTTP_ASYNC_RESULT, WINHTTP_CALLBACK_FLAG_DATA_AVAILABLE,
    WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE, WINHTTP_CALLBACK_FLAG_READ_COMPLETE,
    WINHTTP_CALLBACK_FLAG_REQUEST_ERROR, WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE,
    WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE, WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING,
    WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE, WINHTTP_CALLBACK_STATUS_READ_COMPLETE,
    WINHTTP_CALLBACK_STATUS_REQUEST_ERROR, WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE,
    WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_ASYNC, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_OPTION_CONTEXT_VALUE, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_RAW_HEADERS_CRLF, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetStatusCallback, WinHttpSetTimeouts,
};
use windows::Win32::System::Threading::{
    CloseThreadpoolTimer, CreateThreadpoolTimer, PTP_CALLBACK_INSTANCE, PTP_TIMER,
    SetThreadpoolTimer, WaitForThreadpoolTimerCallbacks,
};
use windows_core::PCWSTR;

use super::url::Url;

const READ_CHUNK_BYTES: usize = 32 * 1024;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

const ASYNC_CALLBACK_FLAGS: u32 = WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE
    | WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE
    | WINHTTP_CALLBACK_FLAG_DATA_AVAILABLE
    | WINHTTP_CALLBACK_FLAG_READ_COMPLETE
    | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR
    | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct StatusCode(pub u16);

impl StatusCode {
    pub(crate) const BAD_REQUEST: Self = Self(400);
    pub(crate) const FORBIDDEN: Self = Self(403);
    pub(crate) const NOT_FOUND: Self = Self(404);
    pub(crate) const CONFLICT: Self = Self(409);
    pub(crate) const TOO_MANY_REQUESTS: Self = Self(429);

    pub(crate) fn as_u16(self) -> u16 {
        self.0
    }

    pub(crate) fn is_success(self) -> bool {
        (200..300).contains(&self.0)
    }

    pub(crate) fn is_redirection(self) -> bool {
        matches!(self.0, 301 | 302 | 303 | 307 | 308)
    }
}

impl fmt::Display for StatusCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug)]
pub(crate) enum HttpError {
    InvalidUrl,
    SchemeNotAllowed,
    InvalidHeader,
    BodyTooLarge,
    Init(u32),
    WinHttp {
        op: &'static str,
        code: u32,
    },
    Status(StatusCode),
    Timeout,
    Cancelled,
    #[cfg(test)]
    InvalidUtf8,
}

impl HttpError {
    pub(crate) fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout)
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => f.write_str("invalid URL"),
            Self::SchemeNotAllowed => f.write_str("URL scheme not allowed"),
            Self::InvalidHeader => f.write_str("invalid HTTP header"),
            Self::BodyTooLarge => f.write_str("HTTP body too large"),
            Self::Init(code) => write!(f, "WinHTTP initialization failed ({code})"),
            Self::WinHttp { op, code } => write!(f, "WinHTTP {op} failed ({code})"),
            Self::Status(status) => write!(f, "HTTP status {}", status.as_u16()),
            Self::Timeout => f.write_str("timeout"),
            Self::Cancelled => f.write_str("cancelled"),
            #[cfg(test)]
            Self::InvalidUtf8 => f.write_str("invalid UTF-8 response body"),
        }
    }
}

impl std::error::Error for HttpError {}

#[derive(Clone, Debug, Default)]
pub(crate) enum ProxyPolicy {
    #[default]
    System,
    Direct,
    #[cfg(test)]
    Custom(String),
}

pub(crate) type RedirectPredicate = Arc<dyn Fn(&Url, usize) -> bool + Send + Sync>;

#[derive(Clone, Default)]
pub(crate) enum RedirectPolicy {
    #[default]
    None,
    Custom(RedirectPredicate),
}

impl RedirectPolicy {
    pub(crate) fn none() -> Self {
        Self::None
    }

    pub(crate) fn custom<F>(predicate: F) -> Self
    where
        F: Fn(&Url, usize) -> bool + Send + Sync + 'static,
    {
        Self::Custom(Arc::new(predicate))
    }
}

pub(crate) trait IntoUrl {
    fn into_url(self) -> Result<Url, HttpError>;
}

impl IntoUrl for Url {
    fn into_url(self) -> Result<Url, HttpError> {
        Ok(self)
    }
}

impl IntoUrl for &Url {
    fn into_url(self) -> Result<Url, HttpError> {
        Ok(self.clone())
    }
}

impl IntoUrl for &str {
    fn into_url(self) -> Result<Url, HttpError> {
        Url::parse(self).map_err(|_| HttpError::InvalidUrl)
    }
}

impl IntoUrl for String {
    fn into_url(self) -> Result<Url, HttpError> {
        Url::parse(&self).map_err(|_| HttpError::InvalidUrl)
    }
}

struct RawHandle(*mut c_void);

// SAFETY: WinHTTP HINTERNET 句柄跨线程安全；通过所有者类型保证 WinHttpCloseHandle 仅调用一次。
unsafe impl Send for RawHandle {}
// SAFETY: 同上；异步模式下允许从超时/取消线程关闭句柄以立即中止挂起操作。
unsafe impl Sync for RawHandle {}

struct OwnedHandle(RawHandle);

impl OwnedHandle {
    fn new(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then_some(Self(RawHandle(raw)))
    }

    fn as_raw(&self) -> *mut c_void {
        self.0.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: self.0.0 非空且由 OwnedHandle 独占，Drop 仅执行一次。
        unsafe {
            let _ = WinHttpCloseHandle(self.0.0);
        }
    }
}

struct SessionHandle(OwnedHandle);

struct ConnectHandle {
    handle: OwnedHandle,
    _session: Arc<SessionHandle>,
}

#[derive(Debug)]
enum AsyncEvent {
    SendComplete,
    HeadersAvailable,
    DataAvailable(u32),
    ReadComplete(usize),
    Error { op: &'static str, code: u32 },
    Closing,
}

#[derive(Default)]
struct RequestState {
    event: Option<AsyncEvent>,
    waker: Option<Waker>,
    /// 在途发送请求体缓冲，确保取消/丢弃后在 `HANDLE_CLOSING` 前内存保持有效。
    send_body: Option<Vec<u8>>,
    /// 在途读取响应体缓冲，确保取消/丢弃后在 `HANDLE_CLOSING` 前内存保持有效。
    read_buf: Option<Vec<u8>>,
    closing: bool,
}

struct RequestContext {
    handle: Mutex<Option<RawHandle>>,
    aborted: AtomicBool,
    timed_out: AtomicBool,
    state: Mutex<RequestState>,
    _connect: Arc<ConnectHandle>,
}

impl RequestContext {
    fn open(connect: Arc<ConnectHandle>, verb: &str, url: &Url) -> Result<Arc<Self>, HttpError> {
        let verb_wide = to_wide_nul(verb)?;
        let target_wide = to_wide_nul(url.target())?;
        let flags = if url.scheme() == "https" {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };

        // SAFETY: connect 句柄有效，verb_wide 与 target_wide 均以 NUL 结尾。
        let request_raw = unsafe {
            WinHttpOpenRequest(
                connect.handle.as_raw(),
                PCWSTR(verb_wide.as_ptr()),
                PCWSTR(target_wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            )
        };
        if request_raw.is_null() {
            return Err(HttpError::WinHttp {
                op: "open_request",
                code: last_error(),
            });
        }

        let ctx = Arc::new(Self {
            handle: Mutex::new(Some(RawHandle(request_raw))),
            aborted: AtomicBool::new(false),
            timed_out: AtomicBool::new(false),
            state: Mutex::new(RequestState::default()),
            _connect: connect,
        });

        let ctx_ptr = Arc::into_raw(Arc::clone(&ctx)) as usize;
        let ctx_bytes = ctx_ptr.to_ne_bytes();
        // SAFETY: request_raw 刚创建且有效，ctx_bytes 长度与 DWORD_PTR 一致。
        if let Err(err) = unsafe {
            WinHttpSetOption(
                Some(request_raw.cast_const()),
                WINHTTP_OPTION_CONTEXT_VALUE,
                Some(&ctx_bytes),
            )
        } {
            // 回调尚未安装，先回收 ctx_ptr 再关闭句柄。
            // SAFETY: ctx_ptr 刚由 Arc::into_raw 生成且尚未交给 WinHTTP 回调释放。
            unsafe {
                drop(Arc::from_raw(ctx_ptr as *const Self));
            }
            ctx.abort();
            return Err(HttpError::WinHttp {
                op: "set_context",
                code: win32_code(&err),
            });
        }

        // SAFETY: request_raw 有效且上下文已绑定；回调会在 HANDLE_CLOSING 时释放上述 Arc。
        let prev = unsafe {
            WinHttpSetStatusCallback(request_raw, Some(winhttp_callback), ASYNC_CALLBACK_FLAGS, 0)
        };
        if prev.is_some_and(|func| func as usize == usize::MAX) {
            let code = last_error();
            // SAFETY: 回调注册失败，WinHTTP 不会触发 HANDLE_CLOSING，立即回收 Arc。
            unsafe {
                drop(Arc::from_raw(ctx_ptr as *const Self));
            }
            ctx.abort();
            return Err(HttpError::WinHttp {
                op: "set_callback",
                code,
            });
        }

        Ok(ctx)
    }

    fn context_value(self: &Arc<Self>) -> usize {
        Arc::as_ptr(self) as usize
    }

    fn raw(&self) -> Result<*mut c_void, HttpError> {
        if self.timed_out.load(Ordering::Acquire) {
            return Err(HttpError::Timeout);
        }
        if self.aborted.load(Ordering::Acquire) {
            return Err(HttpError::Cancelled);
        }
        self.handle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|handle| handle.0)
            .ok_or_else(|| self.terminal_error())
    }

    fn terminal_error(&self) -> HttpError {
        if self.timed_out.load(Ordering::Acquire) {
            HttpError::Timeout
        } else {
            HttpError::Cancelled
        }
    }

    fn abort(&self) {
        self.aborted.store(true, Ordering::Release);
        let raw = self.handle.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(raw) = raw {
            // SAFETY: Mutex::take 保证 WinHttpCloseHandle 对每个句柄恰好执行一次。
            unsafe {
                let _ = WinHttpCloseHandle(raw.0);
            }
        }
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if state.event.is_none() {
                state.event = Some(AsyncEvent::Closing);
            }
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn timeout_abort(&self) {
        self.timed_out.store(true, Ordering::Release);
        self.abort();
    }

    fn clear_event(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.event = None;
    }

    fn deliver_event(&self, event: AsyncEvent) {
        let waker = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            match event {
                AsyncEvent::Closing => {
                    state.closing = true;
                    if state.event.is_none() {
                        state.event = Some(AsyncEvent::Closing);
                    }
                }
                other => {
                    state.event = Some(other);
                }
            }
            state.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    async fn next_event(&self) -> AsyncEvent {
        poll_fn(|cx| {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(event) = state.event.take() {
                return Poll::Ready(event);
            }
            if state.closing || self.aborted.load(Ordering::Acquire) {
                return Poll::Ready(AsyncEvent::Closing);
            }
            state.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }

    fn map_sync_error(&self, op: &'static str, err: &windows_core::Error) -> HttpError {
        if self.timed_out.load(Ordering::Acquire) {
            return HttpError::Timeout;
        }
        if self.aborted.load(Ordering::Acquire) {
            return HttpError::Cancelled;
        }
        let code = win32_code(err);
        map_error_code(op, code)
    }

    fn map_async_error(&self, op: &'static str, code: u32) -> HttpError {
        if self.timed_out.load(Ordering::Acquire) {
            return HttpError::Timeout;
        }
        if self.aborted.load(Ordering::Acquire) || code == ERROR_WINHTTP_OPERATION_CANCELLED {
            return HttpError::Cancelled;
        }
        map_error_code(op, code)
    }
}

impl Drop for RequestContext {
    fn drop(&mut self) {
        self.abort();
    }
}

unsafe extern "system" fn winhttp_callback(
    _hinternet: *mut c_void,
    dwcontext: usize,
    dwinternetstatus: u32,
    lpvstatusinformation: *mut c_void,
    dwstatusinformationlength: u32,
) {
    if dwcontext == 0 {
        return;
    }
    let ctx_ptr = dwcontext as *const RequestContext;
    if dwinternetstatus == WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING {
        // SAFETY: 句柄关闭时 WinHTTP 保证此后不再调用回调；回收开句柄时保留的 Arc。
        let ctx = unsafe { Arc::from_raw(ctx_ptr) };
        ctx.deliver_event(AsyncEvent::Closing);
        // 清理缓冲并释放句柄关联上下文。
        let mut state = ctx.state.lock().unwrap_or_else(|p| p.into_inner());
        state.send_body = None;
        state.read_buf = None;
        drop(state);
        drop(ctx);
        return;
    }

    // SAFETY: 在收到 HANDLE_CLOSING 前，开句柄时保留的 Arc 始终有效。
    let ctx = unsafe { &*ctx_ptr };
    match dwinternetstatus {
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE => {
            ctx.deliver_event(AsyncEvent::SendComplete);
        }
        WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => {
            ctx.deliver_event(AsyncEvent::HeadersAvailable);
        }
        WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE => {
            let available = if !lpvstatusinformation.is_null()
                && dwstatusinformationlength as usize >= std::mem::size_of::<u32>()
            {
                // SAFETY: WinHTTP 保证 lpvstatusinformation 指向有效 DWORD。
                unsafe { *(lpvstatusinformation as *const u32) }
            } else {
                0
            };
            ctx.deliver_event(AsyncEvent::DataAvailable(available));
        }
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => {
            ctx.deliver_event(AsyncEvent::ReadComplete(dwstatusinformationlength as usize));
        }
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            let (op, code) = if !lpvstatusinformation.is_null()
                && dwstatusinformationlength as usize >= std::mem::size_of::<WINHTTP_ASYNC_RESULT>()
            {
                // SAFETY: WinHTTP 保证 lpvstatusinformation 指向有效 WINHTTP_ASYNC_RESULT。
                let result = unsafe { &*(lpvstatusinformation as *const WINHTTP_ASYNC_RESULT) };
                (async_api_name(result.dwResult as u32), result.dwError)
            } else {
                ("request", ERROR_WINHTTP_OPERATION_CANCELLED)
            };
            ctx.deliver_event(AsyncEvent::Error { op, code });
        }
        _ => {}
    }
}

fn async_api_name(api: u32) -> &'static str {
    match api {
        API_RECEIVE_RESPONSE => "receive_response",
        API_QUERY_DATA_AVAILABLE => "query_data",
        API_READ_DATA => "read",
        API_WRITE_DATA => "write",
        API_SEND_REQUEST => "send",
        _ => "request",
    }
}

/// 基于 Windows 线程池定时器的真实单调时钟超时器。
struct DeadlineTimer {
    timer: PTP_TIMER,
    ctx_ptr: *const RequestContext,
}

// SAFETY: PTP_TIMER 与 Arc<RequestContext> 均跨线程安全，Drop 同步等待回调退出后释放。
unsafe impl Send for DeadlineTimer {}

impl DeadlineTimer {
    fn arm(ctx: &Arc<RequestContext>, duration: Duration) -> Result<Self, HttpError> {
        let ctx_ptr = Arc::into_raw(Arc::clone(ctx));
        // SAFETY: deadline_timer_callback 仅在 Drop 调用 WaitForThreadpoolTimerCallbacks 前借用 ctx_ptr。
        let timer = unsafe {
            CreateThreadpoolTimer(
                Some(deadline_timer_callback),
                Some(ctx_ptr as *mut c_void),
                None,
            )
        }
        .map_err(|err| {
            // SAFETY: CreateThreadpoolTimer 失败，立即回收 Arc。
            unsafe {
                drop(Arc::from_raw(ctx_ptr));
            }
            HttpError::WinHttp {
                op: "create_timer",
                code: win32_code(&err),
            }
        })?;

        let due = relative_filetime(duration);
        // SAFETY: timer 刚创建且有效，due 为相对 100ns 负偏移 FILETIME。
        unsafe {
            SetThreadpoolTimer(timer, Some(&due), 0, Some(0));
        }
        Ok(Self { timer, ctx_ptr })
    }
}

impl Drop for DeadlineTimer {
    fn drop(&mut self) {
        // SAFETY: self.timer 有效且仅在 Drop 中销毁一次；等待所有在途回调完成后再释放 ctx_ptr。
        unsafe {
            SetThreadpoolTimer(self.timer, None, 0, None);
            WaitForThreadpoolTimerCallbacks(self.timer, true);
            CloseThreadpoolTimer(self.timer);
            drop(Arc::from_raw(self.ctx_ptr));
        }
    }
}

unsafe extern "system" fn deadline_timer_callback(
    _instance: PTP_CALLBACK_INSTANCE,
    context: *mut c_void,
    _timer: PTP_TIMER,
) {
    if context.is_null() {
        return;
    }
    // SAFETY: DeadlineTimer::drop 在释放 ctx_ptr 前调用 WaitForThreadpoolTimerCallbacks，保证指针存活。
    let ctx = unsafe { &*(context as *const RequestContext) };
    ctx.timeout_abort();
}

fn relative_filetime(duration: Duration) -> FILETIME {
    // 至少 100ns，负值表示相对到期时间（单位 100ns）。
    let ticks_u128 = (duration.as_nanos() / 100).max(1).min(i64::MAX as u128);
    let relative = -(ticks_u128 as i64) as u64;
    FILETIME {
        dwLowDateTime: relative as u32,
        dwHighDateTime: (relative >> 32) as u32,
    }
}

struct AbortOnDrop {
    ctx: Arc<RequestContext>,
    armed: bool,
}

impl AbortOnDrop {
    fn new(ctx: Arc<RequestContext>) -> Self {
        Self { ctx, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.ctx.abort();
        }
    }
}

struct ClientInner {
    session: Arc<SessionHandle>,
    connect_timeout: Duration,
    timeout: Duration,
    https_only: bool,
    redirect: RedirectPolicy,
}

#[derive(Clone)]
pub(crate) struct Client {
    inner: Arc<ClientInner>,
}

impl Client {
    pub(crate) fn builder() -> ClientBuilder {
        ClientBuilder {
            user_agent: String::new(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            timeout: DEFAULT_TIMEOUT,
            proxy: ProxyPolicy::System,
            https_only: false,
            redirect: RedirectPolicy::None,
        }
    }

    pub(crate) fn get(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request("GET", url)
    }

    pub(crate) fn post(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request("POST", url)
    }

    fn request(&self, method: &'static str, url: impl IntoUrl) -> RequestBuilder {
        RequestBuilder {
            client: self.clone(),
            method,
            url: url.into_url(),
            headers: Vec::new(),
            body: Vec::new(),
            timeout: None,
        }
    }
}

pub(crate) struct ClientBuilder {
    user_agent: String,
    connect_timeout: Duration,
    timeout: Duration,
    proxy: ProxyPolicy,
    https_only: bool,
    redirect: RedirectPolicy,
}

impl ClientBuilder {
    pub(crate) fn user_agent(mut self, value: impl Into<String>) -> Self {
        self.user_agent = value.into();
        self
    }

    pub(crate) fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub(crate) fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub(crate) fn no_proxy(mut self) -> Self {
        self.proxy = ProxyPolicy::Direct;
        self
    }

    #[cfg(test)]
    pub(crate) fn proxy(mut self, value: impl Into<String>) -> Self {
        self.proxy = ProxyPolicy::Custom(value.into());
        self
    }

    pub(crate) fn https_only(mut self, enabled: bool) -> Self {
        self.https_only = enabled;
        self
    }

    pub(crate) fn redirect(mut self, policy: RedirectPolicy) -> Self {
        self.redirect = policy;
        self
    }

    pub(crate) fn build(self) -> Result<Client, HttpError> {
        let session = open_session(&self.user_agent, &self.proxy)?;
        // 统一禁用 WinHTTP 自动重定向，避免绕过自定义策略或隐式跨源跳转。
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
        // SAFETY: session 句柄刚创建且有效，policy 为 4 字节 DWORD 切片。
        let _ = unsafe {
            WinHttpSetOption(
                Some(session.as_raw().cast_const()),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&policy),
            )
        };
        Ok(Client {
            inner: Arc::new(ClientInner {
                session: Arc::new(SessionHandle(session)),
                connect_timeout: self.connect_timeout,
                timeout: self.timeout,
                https_only: self.https_only,
                redirect: self.redirect,
            }),
        })
    }
}

pub(crate) struct RequestBuilder {
    client: Client,
    method: &'static str,
    url: Result<Url, HttpError>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    timeout: Option<Duration>,
}

impl RequestBuilder {
    pub(crate) fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    pub(crate) fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    pub(crate) fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub(crate) async fn send(self) -> Result<Response, HttpError> {
        let mut current_url = self.url?;
        if self.client.inner.https_only && current_url.scheme() != "https" {
            return Err(HttpError::SchemeNotAllowed);
        }
        for (name, value) in &self.headers {
            validate_header(name, value)?;
        }

        let total_timeout = self.timeout.unwrap_or(self.client.inner.timeout);
        let connect_timeout = self.client.inner.connect_timeout.min(total_timeout);
        let deadline = Instant::now() + total_timeout;
        let inner = self.client.inner;
        let mut current_method = self.method;
        let mut headers = self.headers;
        let mut body = self.body;
        let mut redirects = 0usize;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(HttpError::Timeout);
            }

            let host = current_url.host_str().ok_or(HttpError::InvalidUrl)?;
            let port = current_url.effective_port();
            let host_wide = to_wide_nul(host)?;

            // SAFETY: inner.session 句柄有效，host_wide 以 NUL 结尾；WinHttpConnect 不执行网络 I/O。
            let connect_raw = unsafe {
                WinHttpConnect(
                    inner.session.0.as_raw(),
                    PCWSTR(host_wide.as_ptr()),
                    port,
                    0,
                )
            };
            let connect_owned =
                OwnedHandle::new(connect_raw).ok_or_else(|| HttpError::WinHttp {
                    op: "connect",
                    code: last_error(),
                })?;
            let connect = Arc::new(ConnectHandle {
                handle: connect_owned,
                _session: Arc::clone(&inner.session),
            });

            let ctx = RequestContext::open(connect, current_method, &current_url)?;
            let mut abort_guard = AbortOnDrop::new(Arc::clone(&ctx));
            let timer = DeadlineTimer::arm(&ctx, remaining)?;

            let raw = ctx.raw()?;
            apply_timeouts(raw, connect_timeout, total_timeout, remaining)?;

            // 禁用自动 Cookie 与自动重定向，确保匿名请求与自定义跳转策略严格生效。
            let redirect_never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
            // SAFETY: raw 有效，redirect_never 为 4 字节 DWORD。
            let _ = unsafe {
                WinHttpSetOption(
                    Some(raw.cast_const()),
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    Some(&redirect_never),
                )
            };
            let disable_features = WINHTTP_DISABLE_COOKIES.to_ne_bytes();
            // SAFETY: 同上。
            let _ = unsafe {
                WinHttpSetOption(
                    Some(raw.cast_const()),
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    Some(&disable_features),
                )
            };

            for (name, value) in &headers {
                let line = format!("{name}: {value}\r\n");
                let line_wide: Vec<u16> = line.encode_utf16().collect();
                let raw = ctx.raw()?;
                // SAFETY: raw 有效，line_wide 为 UTF-16 切片（按长度传递）。
                unsafe {
                    WinHttpAddRequestHeaders(
                        raw,
                        &line_wide,
                        WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                    )
                }
                .map_err(|err| ctx.map_sync_error("add_header", &err))?;
            }

            let body_len = u32::try_from(body.len()).map_err(|_| HttpError::BodyTooLarge)?;
            let body_ptr = if body_len > 0 {
                let mut state = ctx.state.lock().unwrap_or_else(|p| p.into_inner());
                state.send_body = Some(body.clone());
                state
                    .send_body
                    .as_ref()
                    .map(|buf| buf.as_ptr().cast::<c_void>())
            } else {
                None
            };

            ctx.clear_event();
            let raw = ctx.raw()?;
            // SAFETY: raw 有效；若 body_ptr 非空，其底层 Vec 托管在 ctx.state.send_body 内，
            // 在 SENDREQUEST_COMPLETE / HANDLE_CLOSING 前不会被移动或释放。
            unsafe {
                WinHttpSendRequest(raw, None, body_ptr, body_len, body_len, ctx.context_value())
            }
            .map_err(|err| ctx.map_sync_error("send", &err))?;

            match ctx.next_event().await {
                AsyncEvent::SendComplete => {
                    ctx.state
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .send_body = None;
                }
                AsyncEvent::Error { op, code } => return Err(ctx.map_async_error(op, code)),
                AsyncEvent::Closing => return Err(ctx.terminal_error()),
                other => {
                    return Err(HttpError::WinHttp {
                        op: unexpected_event_op(&other),
                        code: ERROR_WINHTTP_OPERATION_CANCELLED,
                    });
                }
            }

            ctx.clear_event();
            let raw = ctx.raw()?;
            // SAFETY: raw 有效，WinHttpSendRequest 已完成。
            unsafe { WinHttpReceiveResponse(raw, std::ptr::null_mut()) }
                .map_err(|err| ctx.map_sync_error("receive_response", &err))?;

            match ctx.next_event().await {
                AsyncEvent::HeadersAvailable => {}
                AsyncEvent::Error { op, code } => return Err(ctx.map_async_error(op, code)),
                AsyncEvent::Closing => return Err(ctx.terminal_error()),
                other => {
                    return Err(HttpError::WinHttp {
                        op: unexpected_event_op(&other),
                        code: ERROR_WINHTTP_OPERATION_CANCELLED,
                    });
                }
            }

            let raw = ctx.raw()?;
            let status = query_status_code(raw, &ctx)?;
            let response_headers = query_raw_headers(raw, &ctx)?;
            let content_length = parse_content_length(&response_headers);

            if status.is_redirection()
                && let RedirectPolicy::Custom(ref predicate) = inner.redirect
                && let Some(location) = find_header(&response_headers, "location")
                && let Ok(next_url) = current_url.join(location)
            {
                if inner.https_only && next_url.scheme() != "https" {
                    abort_guard.disarm();
                    return Ok(Response {
                        status,
                        headers: response_headers,
                        content_length,
                        _timer: Some(timer),
                        ctx: Some(ctx),
                        deadline,
                    });
                }
                if predicate(&next_url, redirects) {
                    drop(timer);
                    ctx.abort();
                    abort_guard.disarm();
                    if status.0 == 303
                        || (matches!(status.0, 301 | 302) && current_method == "POST")
                    {
                        current_method = "GET";
                        body.clear();
                        headers.retain(|(name, _)| {
                            !name.eq_ignore_ascii_case("content-type")
                                && !name.eq_ignore_ascii_case("content-length")
                        });
                    }
                    if !same_origin(&current_url, &next_url) {
                        headers.retain(|(name, _)| {
                            !name.eq_ignore_ascii_case("authorization")
                                && !name.eq_ignore_ascii_case("cookie")
                        });
                    }
                    current_url = next_url;
                    redirects += 1;
                    continue;
                }
            }

            abort_guard.disarm();
            return Ok(Response {
                status,
                headers: response_headers,
                content_length,
                _timer: Some(timer),
                ctx: Some(ctx),
                deadline,
            });
        }
    }
}

pub(crate) struct Response {
    status: StatusCode,
    headers: Vec<(String, String)>,
    content_length: Option<u64>,
    // 定时器先于 ctx 销毁，保证 Drop 阶段不会再触发超时回调。
    _timer: Option<DeadlineTimer>,
    ctx: Option<Arc<RequestContext>>,
    deadline: Instant,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("content_length", &self.content_length)
            .finish()
    }
}

impl Response {
    pub(crate) fn status(&self) -> StatusCode {
        self.status
    }

    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    pub(crate) fn error_for_status(self) -> Result<Self, HttpError> {
        if self.status.is_success() {
            Ok(self)
        } else {
            Err(HttpError::Status(self.status))
        }
    }

    pub(crate) async fn chunk(&mut self) -> Result<Option<Vec<u8>>, HttpError> {
        let Some(ctx) = self.ctx.as_ref().map(Arc::clone) else {
            return Ok(None);
        };
        if self
            .deadline
            .saturating_duration_since(Instant::now())
            .is_zero()
        {
            self.close();
            return Err(HttpError::Timeout);
        }

        let mut abort_guard = AbortOnDrop::new(Arc::clone(&ctx));
        let result = read_chunk_async(&ctx).await;
        abort_guard.disarm();

        match result {
            Ok(Some(chunk)) => Ok(Some(chunk)),
            Ok(None) => {
                self.close();
                Ok(None)
            }
            Err(err) => {
                self.close();
                Err(err)
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn text(mut self) -> Result<String, HttpError> {
        let mut body = Vec::new();
        while let Some(chunk) = self.chunk().await? {
            body.extend_from_slice(&chunk);
        }
        String::from_utf8(body).map_err(|_| HttpError::InvalidUtf8)
    }

    fn close(&mut self) {
        self._timer = None;
        if let Some(ctx) = self.ctx.take() {
            ctx.abort();
        }
    }
}

impl Drop for Response {
    fn drop(&mut self) {
        self.close();
    }
}

async fn read_chunk_async(ctx: &Arc<RequestContext>) -> Result<Option<Vec<u8>>, HttpError> {
    loop {
        ctx.clear_event();
        let raw = ctx.raw()?;
        // SAFETY: 异步模式下 lpdwNumberOfBytesAvailable 必须为空指针，结果通过 DATA_AVAILABLE 回调返回。
        unsafe { WinHttpQueryDataAvailable(raw, std::ptr::null_mut()) }
            .map_err(|err| ctx.map_sync_error("query_data", &err))?;

        let available = match ctx.next_event().await {
            AsyncEvent::DataAvailable(0) => return Ok(None),
            AsyncEvent::DataAvailable(size) => size as usize,
            AsyncEvent::Error { op, code } => return Err(ctx.map_async_error(op, code)),
            AsyncEvent::Closing => return Err(ctx.terminal_error()),
            other => {
                return Err(HttpError::WinHttp {
                    op: unexpected_event_op(&other),
                    code: ERROR_WINHTTP_OPERATION_CANCELLED,
                });
            }
        };

        let to_read = available.min(READ_CHUNK_BYTES);
        let buf_ptr = {
            let mut state = ctx.state.lock().unwrap_or_else(|p| p.into_inner());
            state.read_buf = Some(vec![0u8; to_read]);
            state
                .read_buf
                .as_mut()
                .expect("read_buf just initialized")
                .as_mut_ptr()
                .cast::<c_void>()
        };

        ctx.clear_event();
        let raw = ctx.raw()?;
        // SAFETY: 异步模式下 lpdwNumberOfBytesRead 必须为空指针；buf_ptr 底层堆缓冲托管在
        // ctx.state.read_buf 中，在 READ_COMPLETE / HANDLE_CLOSING 前不会被移动或释放。
        unsafe { WinHttpReadData(raw, buf_ptr, to_read as u32, std::ptr::null_mut()) }
            .map_err(|err| ctx.map_sync_error("read", &err))?;

        match ctx.next_event().await {
            AsyncEvent::ReadComplete(0) => {
                ctx.state.lock().unwrap_or_else(|p| p.into_inner()).read_buf = None;
                continue;
            }
            AsyncEvent::ReadComplete(bytes_read) => {
                let mut buf = ctx
                    .state
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .read_buf
                    .take()
                    .unwrap_or_default();
                buf.truncate(bytes_read.min(buf.len()));
                return Ok(Some(buf));
            }
            AsyncEvent::Error { op, code } => return Err(ctx.map_async_error(op, code)),
            AsyncEvent::Closing => return Err(ctx.terminal_error()),
            other => {
                return Err(HttpError::WinHttp {
                    op: unexpected_event_op(&other),
                    code: ERROR_WINHTTP_OPERATION_CANCELLED,
                });
            }
        }
    }
}

fn unexpected_event_op(event: &AsyncEvent) -> &'static str {
    match event {
        AsyncEvent::SendComplete => "unexpected_send_complete",
        AsyncEvent::HeadersAvailable => "unexpected_headers_available",
        AsyncEvent::DataAvailable(_) => "unexpected_data_available",
        AsyncEvent::ReadComplete(_) => "unexpected_read_complete",
        AsyncEvent::Error { op, .. } => op,
        AsyncEvent::Closing => "closing",
    }
}

fn open_session(user_agent: &str, proxy: &ProxyPolicy) -> Result<OwnedHandle, HttpError> {
    let agent_wide = to_wide_nul(user_agent)?;
    let agent = PCWSTR(agent_wide.as_ptr());
    let raw = match proxy {
        ProxyPolicy::System => {
            // SAFETY: agent 以 NUL 结尾，代理参数为空，启用异步模式。
            let primary = unsafe {
                WinHttpOpen(
                    agent,
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    WINHTTP_FLAG_ASYNC,
                )
            };
            if !primary.is_null() {
                primary
            } else if last_error() == ERROR_INVALID_PARAMETER.0 {
                // SAFETY: 兼容不支持 AUTOMATIC_PROXY 的旧系统，回退默认代理配置。
                unsafe {
                    WinHttpOpen(
                        agent,
                        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                        PCWSTR::null(),
                        PCWSTR::null(),
                        WINHTTP_FLAG_ASYNC,
                    )
                }
            } else {
                std::ptr::null_mut()
            }
        }
        ProxyPolicy::Direct => {
            // SAFETY: agent 以 NUL 结尾，明确绕过所有代理。
            unsafe {
                WinHttpOpen(
                    agent,
                    WINHTTP_ACCESS_TYPE_NO_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    WINHTTP_FLAG_ASYNC,
                )
            }
        }
        #[cfg(test)]
        ProxyPolicy::Custom(raw_proxy) => {
            let normalized = normalize_proxy_server(raw_proxy);
            let proxy_wide = to_wide_nul(&normalized)?;
            // WinHTTP 原生固定绕过回环地址（127.0.0.1/localhost/[::1]），此处不传绕过列表。
            // SAFETY: agent 与 proxy_wide 均以 NUL 结尾。
            unsafe {
                WinHttpOpen(
                    agent,
                    WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                    PCWSTR(proxy_wide.as_ptr()),
                    PCWSTR::null(),
                    WINHTTP_FLAG_ASYNC,
                )
            }
        }
    };
    OwnedHandle::new(raw).ok_or_else(|| HttpError::Init(last_error()))
}

#[cfg(test)]
fn normalize_proxy_server(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(url) = Url::parse(trimmed)
        && let Some(host) = url.host_str()
    {
        return format!("{host}:{}", url.effective_port());
    }
    trimmed.to_owned()
}

fn apply_timeouts(
    raw: *mut c_void,
    connect_timeout: Duration,
    total_timeout: Duration,
    remaining: Duration,
) -> Result<(), HttpError> {
    let resolve_ms = timeout_ms(connect_timeout.min(remaining));
    let connect_ms = timeout_ms(connect_timeout.min(remaining));
    let send_ms = timeout_ms(total_timeout.min(remaining));
    let receive_ms = timeout_ms(total_timeout.min(remaining));
    // SAFETY: raw 有效，四个超时值均已钳位在 1..=i32::MAX。
    unsafe { WinHttpSetTimeouts(raw, resolve_ms, connect_ms, send_ms, receive_ms) }.map_err(|err| {
        HttpError::WinHttp {
            op: "set_timeouts",
            code: win32_code(&err),
        }
    })
}

fn timeout_ms(duration: Duration) -> i32 {
    let ms = duration.as_millis();
    if ms == 0 {
        1
    } else {
        ms.min(i32::MAX as u128) as i32
    }
}

fn query_status_code(raw: *mut c_void, ctx: &RequestContext) -> Result<StatusCode, HttpError> {
    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    let mut index: u32 = 0;
    // SAFETY: raw 有效，status 为 4 字节 DWORD，len 匹配其字节数。
    unsafe {
        WinHttpQueryHeaders(
            raw,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut len,
            &mut index,
        )
    }
    .map_err(|err| ctx.map_sync_error("query_status", &err))?;
    Ok(StatusCode(status as u16))
}

fn query_raw_headers(
    raw: *mut c_void,
    ctx: &RequestContext,
) -> Result<Vec<(String, String)>, HttpError> {
    let mut byte_len: u32 = 0;
    let mut index: u32 = 0;
    // SAFETY: 传入 None 缓冲区查询所需字节长度。
    let probe = unsafe {
        WinHttpQueryHeaders(
            raw,
            WINHTTP_QUERY_RAW_HEADERS_CRLF,
            PCWSTR::null(),
            None,
            &mut byte_len,
            &mut index,
        )
    };
    match probe {
        Ok(()) => return Ok(Vec::new()),
        Err(err) => {
            let code = win32_code(&err);
            if code == ERROR_WINHTTP_HEADER_NOT_FOUND {
                return Ok(Vec::new());
            }
            if code != ERROR_INSUFFICIENT_BUFFER.0 {
                return Err(ctx.map_sync_error("query_headers_size", &err));
            }
        }
    }
    if byte_len == 0 {
        return Ok(Vec::new());
    }
    let units = (byte_len as usize).div_ceil(2);
    let mut buffer = vec![0u16; units];
    let mut written_bytes = (buffer.len() * 2) as u32;
    index = 0;
    // SAFETY: raw 有效，buffer 可容纳 written_bytes 字节。
    unsafe {
        WinHttpQueryHeaders(
            raw,
            WINHTTP_QUERY_RAW_HEADERS_CRLF,
            PCWSTR::null(),
            Some(buffer.as_mut_ptr().cast()),
            &mut written_bytes,
            &mut index,
        )
    }
    .map_err(|err| ctx.map_sync_error("query_headers", &err))?;
    let unit_len = (written_bytes as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..unit_len]);
    let text = text.trim_end_matches('\0');
    let mut headers = Vec::new();
    for line in text.split("\r\n").skip(1) {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    Ok(headers)
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn parse_content_length(headers: &[(String, String)]) -> Option<u64> {
    let mut parsed: Option<u64> = None;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-length") {
            let candidate = value.trim().parse::<u64>().ok()?;
            if let Some(previous) = parsed
                && previous != candidate
            {
                return None;
            }
            parsed = Some(candidate);
        }
    }
    parsed
}

fn same_origin(left: &Url, right: &Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.effective_port() == right.effective_port()
}

fn validate_header(name: &str, value: &str) -> Result<(), HttpError> {
    if name.is_empty()
        || name.bytes().any(|b| b <= b' ' || b == 0x7F || b == b':')
        || value.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0'))
    {
        return Err(HttpError::InvalidHeader);
    }
    Ok(())
}

fn to_wide_nul(text: &str) -> Result<Vec<u16>, HttpError> {
    if text.contains('\0') {
        return Err(HttpError::InvalidUrl);
    }
    Ok(text.encode_utf16().chain(std::iter::once(0)).collect())
}

fn map_error_code(op: &'static str, code: u32) -> HttpError {
    if code == ERROR_WINHTTP_TIMEOUT {
        HttpError::Timeout
    } else if code == ERROR_WINHTTP_OPERATION_CANCELLED {
        HttpError::Cancelled
    } else {
        HttpError::WinHttp { op, code }
    }
}

fn win32_code(err: &windows_core::Error) -> u32 {
    let hr = err.code().0 as u32;
    if (hr & 0xFFFF_0000) == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}

fn last_error() -> u32 {
    // SAFETY: GetLastError 无前置条件，直接读取当前线程最近错误码。
    unsafe { GetLastError().0 }
}
