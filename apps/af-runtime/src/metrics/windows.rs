//! 后台短时指标租约与单个常驻可重配置采样线程，持有 Windows 计数器直至响应或取消。

use std::collections::HashMap;
use std::mem::{MaybeUninit, size_of};
use std::ptr::NonNull;
use std::sync::{
    Arc, Condvar, Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use af_contract::{Failure, metrics::Snapshot};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use windows::Win32::Foundation::{FILETIME, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_ROW2,
    MIB_IF_TABLE2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{GetCurrentProcess, GetSystemTimes};
use windows::core::{PCWSTR, w};

use super::{Calculator, Counters, CpuCounters, InterfaceCounters, percent};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
const LEASE_BUDGET: Duration = Duration::from_millis(2_350);
const GPU_BUDGET: Duration = Duration::from_millis(1_900);
const CANCEL_POLL: Duration = Duration::from_millis(20);
const SAMPLES: usize = 3;
const MAX_GPU_BUFFER_BYTES: u32 = 4 * 1024 * 1024;
const MAX_GPU_ENGINE_KEYS: usize = 256;

const STREAM_INITIAL_DELAY: Duration = Duration::from_millis(500);
const STREAM_INTERVAL: Duration = Duration::from_millis(1_000);
const FRESH_GPU_MAX_AGE: Duration = Duration::from_millis(2_500);
const WAIT_IDLE_TIMEOUT: Duration = Duration::from_millis(800);
const GPU_REOPEN_INTERVAL_SAMPLES: u32 = 10;
const GPU_FAILURE_REOPEN_THRESHOLD: u32 = 3;

type PublishFn = Arc<dyn Fn(Snapshot) + Send + Sync + 'static>;

#[derive(Default)]
struct DesiredState {
    active: bool,
    gpu: bool,
    generation: u64,
    publish: Option<PublishFn>,
    shutdown: bool,
}

#[derive(Default)]
struct StreamRuntime {
    desired: DesiredState,
    latest_gpu: Option<(Instant, u8)>,
    spawned: bool,
    exited: bool,
}

struct SharedWorker {
    state: Mutex<StreamRuntime>,
    wake: Condvar,
    idle: Condvar,
}

impl SharedWorker {
    fn new() -> Self {
        Self {
            state: Mutex::new(StreamRuntime::default()),
            wake: Condvar::new(),
            idle: Condvar::new(),
        }
    }

    fn request_shutdown(&self) {
        let mut guard = lock_state(&self.state);
        guard.desired.active = false;
        guard.desired.gpu = false;
        guard.desired.publish = None;
        guard.desired.shutdown = true;
        guard.desired.generation = guard.desired.generation.wrapping_add(1);
        guard.latest_gpu = None;
        self.wake.notify_all();
    }
}

struct WorkerOwner {
    shared: Arc<SharedWorker>,
    // 锁序：worker.handle -> worker.shared.state。
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for WorkerOwner {
    fn drop(&mut self) {
        self.shared.request_shutdown();
    }
}

#[derive(Clone)]
pub(crate) struct Service {
    slot: Arc<Semaphore>,
    gpu_slot: Arc<Semaphore>,
    worker: Arc<WorkerOwner>,
}

impl Service {
    pub fn new() -> Self {
        Self {
            slot: Arc::new(Semaphore::new(1)),
            gpu_slot: Arc::new(Semaphore::new(1)),
            worker: Arc::new(WorkerOwner {
                shared: Arc::new(SharedWorker::new()),
                handle: Mutex::new(None),
            }),
        }
    }

    pub fn reconcile_stream(&self, active: bool, gpu: bool, publish: PublishFn) {
        if !active {
            self.stop_stream();
            return;
        }
        let mut handle_guard = self
            .worker
            .handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut finished_handle = None;
        let need_spawn = {
            let mut guard = lock_state(&self.worker.shared.state);
            let config_changed =
                !guard.desired.active || guard.desired.gpu != gpu || guard.desired.shutdown;
            guard.desired.shutdown = false;
            guard.desired.active = true;
            guard.desired.gpu = gpu;
            guard.desired.publish = Some(publish);
            if config_changed {
                guard.desired.generation = guard.desired.generation.wrapping_add(1);
                if !gpu {
                    guard.latest_gpu = None;
                }
            }
            let dead = !guard.spawned || guard.exited;
            if dead {
                finished_handle = handle_guard.take();
                guard.spawned = true;
                guard.exited = false;
            }
            self.worker.shared.wake.notify_all();
            dead
        };
        if let Some(old) = finished_handle {
            let _ = old.join();
        }
        if need_spawn {
            let shared = Arc::clone(&self.worker.shared);
            let gpu_slot = Arc::clone(&self.gpu_slot);
            match std::thread::Builder::new()
                .name("af-metrics-stream".into())
                .spawn(move || stream_worker(shared, gpu_slot))
            {
                Ok(handle) => {
                    *handle_guard = Some(handle);
                }
                Err(error) => {
                    let mut guard = lock_state(&self.worker.shared.state);
                    guard.spawned = false;
                    guard.exited = true;
                    tracing::warn!(
                        event = "AF-METRICS-001",
                        result = "metrics_stream_spawn_failed",
                        error = %error
                    );
                }
            }
        }
    }

    pub fn stop_stream(&self) {
        let mut guard = lock_state(&self.worker.shared.state);
        if !guard.desired.active && guard.desired.publish.is_none() && guard.latest_gpu.is_none() {
            return;
        }
        guard.desired.active = false;
        guard.desired.gpu = false;
        guard.desired.publish = None;
        guard.desired.generation = guard.desired.generation.wrapping_add(1);
        guard.latest_gpu = None;
        self.worker.shared.wake.notify_all();
    }

    pub async fn wait_idle(&self) {
        let worker = Arc::clone(&self.worker);
        worker.shared.request_shutdown();
        let drain_worker = tokio::task::spawn_blocking(move || {
            let deadline = Instant::now() + WAIT_IDLE_TIMEOUT;
            let mut guard = lock_state(&worker.shared.state);
            while guard.spawned && !guard.exited {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (next, _) = worker
                    .shared
                    .idle
                    .wait_timeout(guard, remaining)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard = next;
            }
            let exited = !guard.spawned || guard.exited;
            drop(guard);
            if exited {
                let handle = worker
                    .handle
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take();
                if let Some(handle) = handle {
                    let _ = handle.join();
                }
            }
        });
        let (_, _, _) = tokio::join!(drain_worker, self.slot.acquire(), self.gpu_slot.acquire());
    }

    fn fresh_gpu(&self) -> Option<u8> {
        let guard = lock_state(&self.worker.shared.state);
        if !guard.desired.active || !guard.desired.gpu || guard.desired.shutdown {
            return None;
        }
        let (sampled_at, percent) = guard.latest_gpu?;
        (sampled_at.elapsed() < FRESH_GPU_MAX_AGE).then_some(percent)
    }

    pub async fn inspect(&self, gpu: bool) -> Result<Vec<Snapshot>, Failure> {
        let permit = Arc::clone(&self.slot)
            .try_acquire_owned()
            .map_err(|_| Failure::Unavailable("Metrics worker is busy".into()))?;
        let cancellation = CancelOnDrop(Arc::new(AtomicBool::new(false)));
        let stop = Arc::clone(&cancellation.0);
        let start = Instant::now();
        let job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            collect(start, &stop)
        });
        // 常驻流活跃且 GPU 采样新鲜时直接复用，否则持单一 gpu_slot 采样，避免并发打开多个 GPU 查询。
        let gpu = async {
            if !gpu {
                None
            } else if let Some(cached) = self.fresh_gpu() {
                Some([Some(cached); SAMPLES])
            } else {
                self.inspect_gpu(start, Arc::clone(&cancellation.0)).await
            }
        };
        let (result, gpu) = tokio::join!(tokio::time::timeout(LEASE_BUDGET, job), gpu);
        let mut samples = result
            .map_err(|_| Failure::Unavailable("Metrics sampling timed out".into()))?
            .map_err(|error| {
                Failure::Unavailable(format!("Metrics worker failed: {error}").into())
            })??;
        if let Some(gpu) = gpu {
            for (sample, percent) in samples.iter_mut().zip(gpu) {
                sample.gpu_percent = percent;
            }
        }
        if !samples.iter().any(|sample| {
            sample.cpu_percent.is_some()
                || sample.memory_percent.is_some()
                || sample.process_working_set_bytes.is_some()
                || sample.upload_bytes_per_second.is_some()
                || sample.gpu_percent.is_some()
        }) {
            return Err(Failure::Unavailable(
                "Windows metrics are unavailable".into(),
            ));
        }
        Ok(samples)
    }

    async fn inspect_gpu(
        &self,
        start: Instant,
        stop: Arc<AtomicBool>,
    ) -> Option<[Option<u8>; SAMPLES]> {
        let permit = Arc::clone(&self.gpu_slot).try_acquire_owned().ok()?;
        let job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            collect_gpu(start, &stop)
        });
        tokio::time::timeout(GPU_BUDGET, job).await.ok()?.ok()?
    }
}

fn lock_state(mutex: &Mutex<StreamRuntime>) -> MutexGuard<'_, StreamRuntime> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct HeldGpu {
    // 声明顺序保证先关闭 GPU 句柄/查询，再归还 gpu_slot 许可。
    gpu: Gpu,
    _permit: OwnedSemaphorePermit,
}

fn open_held_gpu(gpu_slot: &Arc<Semaphore>, allow_d3dkmt: bool) -> Option<HeldGpu> {
    let permit = Arc::clone(gpu_slot).try_acquire_owned().ok()?;
    let gpu = Gpu::open(allow_d3dkmt)?;
    Some(HeldGpu {
        gpu,
        _permit: permit,
    })
}

fn collect(start: Instant, stop: &AtomicBool) -> Result<Vec<Snapshot>, Failure> {
    let unavailable = || Failure::Unavailable("Metrics sampling cancelled".into());
    let mut calculator = Calculator::default();
    let mut samples = Vec::with_capacity(SAMPLES);
    for index in 0..SAMPLES {
        if !wait_sample(start, index, stop) {
            return Err(unavailable());
        }
        let interfaces = network();
        samples.push(calculator.sample(Counters {
            at_ms: start.elapsed().as_millis() as u64,
            cpu: cpu(),
            memory_percent: memory(),
            process_working_set_bytes: working_set(),
            interfaces,
            gpu: None,
        }));
    }
    if stop.load(Ordering::Acquire) {
        return Err(unavailable());
    }
    Ok(samples)
}

fn collect_gpu(start: Instant, stop: &AtomicBool) -> Option<[Option<u8>; SAMPLES]> {
    if stop.load(Ordering::Acquire) {
        return None;
    }
    let mut gpu = Gpu::open(true)?;
    let mut readings = [None; SAMPLES];
    let mut last = None;
    for (index, reading) in readings.iter_mut().enumerate() {
        if !wait_sample(start, index, stop) {
            return None;
        }
        let now = Instant::now();
        if last.is_some_and(|last| now.duration_since(last) < SAMPLE_INTERVAL / 2) {
            continue;
        }
        last = Some(now);
        *reading = match gpu.sample() {
            GpuSample::Ok(value) => value,
            GpuSample::Err => None,
        };
    }
    Some(readings)
}

fn wait_sample(start: Instant, index: usize, stop: &AtomicBool) -> bool {
    let due = start + SAMPLE_INTERVAL * index as u32;
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let delay = due.saturating_duration_since(Instant::now());
        if delay.is_zero() {
            return true;
        }
        std::thread::sleep(delay.min(CANCEL_POLL));
    }
}

fn stream_worker(shared: Arc<SharedWorker>, gpu_slot: Arc<Semaphore>) {
    let mut calculator = Calculator::default();
    let mut held_gpu: Option<HeldGpu> = None;
    let mut gpu_retry_countdown = 0u32;
    let mut gpu_failures = 0u32;
    let mut start = Instant::now();
    let mut active_generation = 0u64;
    let mut active_gpu = false;
    let mut initialized = false;
    let mut next_due = Instant::now();

    loop {
        let (gpu_enabled, generation, need_init) = {
            let mut guard = lock_state(&shared.state);
            loop {
                if guard.desired.shutdown {
                    drop(guard);
                    drop(held_gpu.take());
                    let mut guard = lock_state(&shared.state);
                    guard.exited = true;
                    shared.idle.notify_all();
                    return;
                }
                if !guard.desired.active {
                    guard.latest_gpu = None;
                    drop(guard);
                    // 0 订阅时立即释放 GPU 查询并在 Condvar 上阻塞，消除空闲轮询与句柄驻留。
                    drop(held_gpu.take());
                    calculator = Calculator::default();
                    gpu_retry_countdown = 0;
                    gpu_failures = 0;
                    initialized = false;
                    active_gpu = false;
                    guard = lock_state(&shared.state);
                    shared.idle.notify_all();
                    while !guard.desired.active && !guard.desired.shutdown {
                        guard = shared
                            .wake
                            .wait(guard)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                    }
                    continue;
                }
                if !initialized
                    || guard.desired.generation != active_generation
                    || guard.desired.gpu != active_gpu
                {
                    let gpu_enabled = guard.desired.gpu;
                    let generation = guard.desired.generation;
                    if !gpu_enabled {
                        guard.latest_gpu = None;
                    }
                    break (gpu_enabled, generation, !initialized);
                }
                let remaining = next_due.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break (guard.desired.gpu, guard.desired.generation, false);
                }
                let (next_guard, _) = shared
                    .wake
                    .wait_timeout(guard, remaining)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard = next_guard;
            }
        };

        if !gpu_enabled {
            drop(held_gpu.take());
            gpu_retry_countdown = 0;
            gpu_failures = 0;
        }
        if need_init || generation != active_generation || gpu_enabled != active_gpu {
            let entering = need_init;
            active_generation = generation;
            active_gpu = gpu_enabled;
            initialized = true;
            if entering {
                start = Instant::now();
                calculator = Calculator::default();
                gpu_retry_countdown = 0;
                gpu_failures = 0;
                if gpu_enabled {
                    match open_held_gpu(&gpu_slot, true) {
                        Some(mut opened) => {
                            let _ = opened.gpu.sample();
                            held_gpu = Some(opened);
                        }
                        None => {
                            gpu_retry_countdown = GPU_REOPEN_INTERVAL_SAMPLES;
                        }
                    }
                }
                // 采集基线样本以便首轮差分立即可得 CPU/网络/GPU 百分比。
                let _ = calculator.sample(Counters {
                    at_ms: 0,
                    cpu: cpu(),
                    memory_percent: memory(),
                    process_working_set_bytes: working_set(),
                    interfaces: network(),
                    gpu: None,
                });
                next_due = Instant::now() + STREAM_INITIAL_DELAY;
                continue;
            }
            if gpu_enabled && held_gpu.is_none() {
                gpu_retry_countdown = 0;
            }
        }

        let gpu_reading = if gpu_enabled {
            if let Some(held) = held_gpu.as_mut() {
                match held.gpu.sample() {
                    GpuSample::Ok(value) => {
                        gpu_failures = 0;
                        value
                    }
                    GpuSample::Err => {
                        gpu_failures = gpu_failures.saturating_add(1);
                        if gpu_failures >= GPU_FAILURE_REOPEN_THRESHOLD {
                            let allow_d3dkmt = !held.gpu.is_d3dkmt();
                            drop(held_gpu.take());
                            gpu_failures = 0;
                            let mut guard = lock_state(&shared.state);
                            guard.latest_gpu = None;
                            drop(guard);
                            match open_held_gpu(&gpu_slot, allow_d3dkmt) {
                                Some(mut opened) => {
                                    // 重开后立即采集一次基线样本，供下轮采样计算有效差分百分比。
                                    let _ = opened.gpu.sample();
                                    held_gpu = Some(opened);
                                }
                                None => {
                                    gpu_retry_countdown = GPU_REOPEN_INTERVAL_SAMPLES;
                                }
                            }
                        }
                        None
                    }
                }
            } else if gpu_retry_countdown == 0 {
                match open_held_gpu(&gpu_slot, true) {
                    Some(mut opened) => {
                        let _ = opened.gpu.sample();
                        held_gpu = Some(opened);
                        gpu_failures = 0;
                    }
                    None => {
                        gpu_retry_countdown = GPU_REOPEN_INTERVAL_SAMPLES;
                    }
                }
                None
            } else {
                gpu_retry_countdown -= 1;
                None
            }
        } else {
            None
        };

        let mut snapshot = calculator.sample(Counters {
            at_ms: start.elapsed().as_millis() as u64,
            cpu: cpu(),
            memory_percent: memory(),
            process_working_set_bytes: working_set(),
            interfaces: network(),
            gpu: None,
        });
        snapshot.gpu_percent = gpu_reading;

        let callback = {
            let mut guard = lock_state(&shared.state);
            let still_current = guard.desired.active
                && !guard.desired.shutdown
                && guard.desired.generation == generation;
            if still_current {
                if let Some(percent) = gpu_reading
                    && guard.desired.gpu
                {
                    guard.latest_gpu = Some((Instant::now(), percent));
                }
                guard.desired.publish.clone()
            } else {
                None
            }
        };

        if let Some(publish) = callback
            && (snapshot.cpu_percent.is_some()
                || snapshot.memory_percent.is_some()
                || snapshot.process_working_set_bytes.is_some()
                || snapshot.upload_bytes_per_second.is_some()
                || snapshot.gpu_percent.is_some())
        {
            publish(snapshot);
        }
        next_due = Instant::now() + STREAM_INTERVAL;
    }
}

fn cpu() -> Option<CpuCounters> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: 三个 FILETIME 输出均在调用期间可写。
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    Some(CpuCounters {
        idle: ticks(idle),
        kernel: ticks(kernel),
        user: ticks(user),
    })
}

fn memory() -> Option<u8> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: 输出结构体已初始化长度。
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    let used = status.ullTotalPhys.checked_sub(status.ullAvailPhys)?;
    (status.ullTotalPhys != 0).then(|| percent(used as f64 * 100.0 / status.ullTotalPhys as f64))
}

fn working_set() -> Option<u64> {
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // SAFETY: 使用当前进程的伪句柄，输出结构体大小与传入长度相符。
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }
        .ok()
        .ok()?;
    Some(counters.WorkingSetSize as u64)
}

struct IfTable(NonNull<MIB_IF_TABLE2>);

impl Drop for IfTable {
    fn drop(&mut self) {
        // SAFETY: 表指针由成功的 GetIfTable2 返回，仅此所有者释放。
        unsafe { FreeMibTable(self.0.as_ptr().cast()) };
    }
}

fn network() -> Option<Vec<InterfaceCounters>> {
    let mut table = std::ptr::null_mut();
    // SAFETY: 输出位置有效，成功后由 IfTable 接管。
    if unsafe { GetIfTable2(&mut table) } != NO_ERROR {
        return None;
    }
    let table = IfTable(NonNull::new(table)?);
    let raw = table.0.as_ptr();
    // SAFETY: 系统返回以 NumEntries 为长度的可变长数组，表在切片读取期间存活。
    let rows: &[MIB_IF_ROW2] = unsafe {
        std::slice::from_raw_parts((&raw const (*raw).Table).cast(), (*raw).NumEntries as usize)
    };
    Some(
        rows.iter()
            .filter(|row| {
                // 低两位依次为 HardwareInterface 和 FilterInterface。
                row.OperStatus == IfOperStatusUp
                    && !matches!(row.Type, IF_TYPE_SOFTWARE_LOOPBACK | IF_TYPE_TUNNEL)
                    && row.InterfaceAndOperStatusFlags._bitfield & 3 == 1
            })
            .map(|row| InterfaceCounters {
                // SAFETY: LUID 在该 API 返回的联合体中作为 64 位值读取。
                id: unsafe { row.InterfaceLuid.Value },
                sent: row.OutOctets,
                received: row.InOctets,
            })
            .collect(),
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GpuSample {
    Ok(Option<u8>),
    Err,
}

enum Gpu {
    #[cfg(target_pointer_width = "64")]
    D3dkmt(d3dkmt::Backend),
    Pdh(PdhGpu),
}

impl Gpu {
    fn open(allow_d3dkmt: bool) -> Option<Self> {
        #[cfg(target_pointer_width = "64")]
        if allow_d3dkmt && let Some(backend) = d3dkmt::Backend::open() {
            return Some(Self::D3dkmt(backend));
        }
        let _ = allow_d3dkmt;
        PdhGpu::open().map(Self::Pdh)
    }

    fn is_d3dkmt(&self) -> bool {
        #[cfg(target_pointer_width = "64")]
        {
            matches!(self, Self::D3dkmt(_))
        }
        #[cfg(not(target_pointer_width = "64"))]
        {
            false
        }
    }

    fn sample(&mut self) -> GpuSample {
        match self {
            #[cfg(target_pointer_width = "64")]
            Self::D3dkmt(backend) => backend.sample(),
            Self::Pdh(pdh) => pdh.sample(),
        }
    }
}

#[cfg(target_pointer_width = "64")]
mod d3dkmt {
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of};
    use std::time::Instant;

    use windows::Win32::Foundation::LUID;

    use super::GpuSample;
    use crate::metrics::d3dkmt_gpu_percent;

    const D3DKMT_QUERYSTATISTICS_ADAPTER: u32 = 0;
    const D3DKMT_QUERYSTATISTICS_NODE: u32 = 5;
    const MAX_ADAPTERS: usize = 64;
    const MAX_NODES_PER_ADAPTER: u32 = 256;
    const MAX_TOTAL_NODES: usize = 512;
    const MIN_ELAPSED_100NS: u64 = 500_000;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct D3dkmtAdapterInfo {
        h_adapter: u32,
        adapter_luid: LUID,
        _num_of_sources: u32,
        _b_precise_present_regions_preferred: i32,
    }

    #[repr(C)]
    struct D3dkmtEnumAdapters2 {
        num_adapters: u32,
        p_adapters: *mut D3dkmtAdapterInfo,
    }

    #[repr(C)]
    struct D3dkmtCloseAdapter {
        h_adapter: u32,
    }

    #[repr(C)]
    struct D3dkmtQueryStatistics {
        query_type: u32,
        adapter_luid: LUID,
        _pad0: u32,
        _process: *mut c_void,
        query_result: [u64; 97],
        query_node_id: u32,
        _pad1: u32,
    }

    const _: () = {
        assert!(size_of::<D3dkmtAdapterInfo>() == 20);
        assert!(size_of::<D3dkmtEnumAdapters2>() == 16);
        assert!(size_of::<D3dkmtCloseAdapter>() == 4);
        assert!(size_of::<D3dkmtQueryStatistics>() == 0x328);
        assert!(offset_of!(D3dkmtQueryStatistics, _process) == 0x10);
        assert!(offset_of!(D3dkmtQueryStatistics, query_result) == 0x18);
        assert!(offset_of!(D3dkmtQueryStatistics, query_node_id) == 0x320);
    };

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn D3DKMTEnumAdapters2(params: *mut D3dkmtEnumAdapters2) -> i32;
        fn D3DKMTCloseAdapter(params: *const D3dkmtCloseAdapter) -> i32;
        fn D3DKMTQueryStatistics(params: *mut D3dkmtQueryStatistics) -> i32;
    }

    struct AdapterHandles(Vec<D3dkmtAdapterInfo>);

    impl Drop for AdapterHandles {
        fn drop(&mut self) {
            for info in &self.0 {
                if info.h_adapter != 0 {
                    let close = D3dkmtCloseAdapter {
                        h_adapter: info.h_adapter,
                    };
                    // SAFETY: h_adapter 由 D3DKMTEnumAdapters2 返回，仅此守卫释放一次。
                    let _ = unsafe { D3DKMTCloseAdapter(&close) };
                }
            }
        }
    }

    fn new_query(query_type: u32, adapter_luid: LUID, query_node_id: u32) -> D3dkmtQueryStatistics {
        D3dkmtQueryStatistics {
            query_type,
            adapter_luid,
            _pad0: 0,
            _process: std::ptr::null_mut(),
            query_result: [0; 97],
            query_node_id,
            _pad1: 0,
        }
    }

    fn luid_key(luid: LUID) -> u64 {
        (u64::from(luid.HighPart as u32) << 32) | u64::from(luid.LowPart)
    }

    fn query_node_running_100ns(adapter_luid: LUID, node_ordinal: u32) -> Option<u64> {
        let mut query = new_query(D3DKMT_QUERYSTATISTICS_NODE, adapter_luid, node_ordinal);
        // SAFETY: 结构体按 x64 WDDM d3dkmthk.h 布局对齐且已全部初始化，仅在采样线程调用。
        if unsafe { D3DKMTQueryStatistics(&mut query) } < 0 {
            return None;
        }
        let running = query.query_result[0] as i64;
        (running >= 0).then_some(running as u64)
    }

    pub(super) struct Backend {
        nodes: Vec<(LUID, u32)>,
        prev: Vec<(u64, u32, u64)>,
        curr: Vec<(u64, u32, u64)>,
        last_at: Option<Instant>,
    }

    impl Backend {
        pub(super) fn open() -> Option<Self> {
            let mut params = D3dkmtEnumAdapters2 {
                num_adapters: 0,
                p_adapters: std::ptr::null_mut(),
            };
            // SAFETY: 空指针首调仅查询适配器数量。
            if unsafe { D3DKMTEnumAdapters2(&mut params) } < 0 {
                return None;
            }
            let count = params.num_adapters as usize;
            if count == 0 || count > MAX_ADAPTERS {
                return None;
            }
            let mut adapters = AdapterHandles(vec![D3dkmtAdapterInfo::default(); count]);
            params.num_adapters = count as u32;
            params.p_adapters = adapters.0.as_mut_ptr();
            // SAFETY: p_adapters 指向已初始化且容量至少为 num_adapters 的数组，句柄由 AdapterHandles 释放。
            if unsafe { D3DKMTEnumAdapters2(&mut params) } < 0 {
                return None;
            }
            let valid = (params.num_adapters as usize).min(adapters.0.len());
            let mut seen_luids = Vec::with_capacity(valid);
            let mut nodes = Vec::new();
            let mut prev = Vec::new();
            for info in &adapters.0[..valid] {
                let key = luid_key(info.adapter_luid);
                if seen_luids.contains(&key) {
                    continue;
                }
                seen_luids.push(key);
                let mut query = new_query(D3DKMT_QUERYSTATISTICS_ADAPTER, info.adapter_luid, 0);
                // SAFETY: 结构体布局与 d3dkmthk.h 对齐，仅按 LUID 读取节点总数。
                if unsafe { D3DKMTQueryStatistics(&mut query) } < 0 {
                    continue;
                }
                let node_count = (query.query_result[0] >> 32) as u32;
                if node_count > MAX_NODES_PER_ADAPTER {
                    return None;
                }
                for node_ordinal in 0..node_count {
                    if nodes.len() >= MAX_TOTAL_NODES {
                        return None;
                    }
                    // 部分软件/虚拟适配器（如 Basic Render Driver）会返回 STATUS_NOT_SUPPORTED，跳过即可。
                    let Some(running) = query_node_running_100ns(info.adapter_luid, node_ordinal)
                    else {
                        continue;
                    };
                    nodes.push((info.adapter_luid, node_ordinal));
                    prev.push((key, node_ordinal, running));
                }
            }
            if nodes.is_empty() {
                return None;
            }
            let cap = nodes.len();
            Some(Self {
                nodes,
                prev,
                curr: Vec::with_capacity(cap),
                last_at: Some(Instant::now()),
            })
        }

        pub(super) fn sample(&mut self) -> GpuSample {
            let now = Instant::now();
            let elapsed_100ns = match self.last_at {
                Some(last) => u64::try_from(now.duration_since(last).as_nanos() / 100).unwrap_or(0),
                None => 0,
            };
            if self.last_at.is_some() && elapsed_100ns < MIN_ELAPSED_100NS {
                return GpuSample::Ok(None);
            }
            self.curr.clear();
            for &(luid, node_ordinal) in &self.nodes {
                let Some(running) = query_node_running_100ns(luid, node_ordinal) else {
                    return GpuSample::Err;
                };
                self.curr.push((luid_key(luid), node_ordinal, running));
            }
            let reading = (elapsed_100ns > 0 && !self.prev.is_empty())
                .then(|| d3dkmt_gpu_percent(&self.prev, &self.curr, elapsed_100ns))
                .flatten();
            std::mem::swap(&mut self.prev, &mut self.curr);
            self.last_at = Some(now);
            GpuSample::Ok(reading)
        }
    }
}

struct PdhGpu {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
    baseline: bool,
    buffer: Vec<MaybeUninit<PDH_FMT_COUNTERVALUE_ITEM_W>>,
    engines: HashMap<Vec<u16>, f64>,
    key_scratch: Vec<u16>,
}

impl PdhGpu {
    fn open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: 输出位置有效。空数据源表示当前机器的实时计数器。
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut gpu = Self {
            query,
            counter: PDH_HCOUNTER::default(),
            baseline: false,
            buffer: Vec::new(),
            engines: HashMap::new(),
            key_scratch: Vec::new(),
        };
        // SAFETY: 查询已打开。静态路径以 NUL 结尾，计数器随查询关闭。
        (unsafe {
            PdhAddEnglishCounterW(
                gpu.query,
                w!(r"\GPU Engine(*)\Utilization Percentage"),
                0,
                &mut gpu.counter,
            )
        } == 0)
            .then_some(gpu)
    }

    fn sample(&mut self) -> GpuSample {
        // SAFETY: 查询与计数器只在采样线程上使用。
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            self.baseline = false;
            return GpuSample::Err;
        }
        if !std::mem::replace(&mut self.baseline, true) {
            return GpuSample::Ok(None);
        }
        let item_size = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        let mut count = 0u32;
        let mut written_bytes = 0usize;
        let mut ready = false;
        for _ in 0..3 {
            let capacity_bytes = self.buffer.len().saturating_mul(item_size);
            let mut bytes = u32::try_from(capacity_bytes).unwrap_or(MAX_GPU_BUFFER_BYTES);
            let buffer_ptr = if self.buffer.is_empty() {
                bytes = 0;
                None
            } else {
                Some(self.buffer.as_mut_ptr().cast())
            };
            // SAFETY: 缓冲区按结构体对齐，容量不少于 bytes，PDH 在成功后写入 count 个项目。
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut bytes,
                    &mut count,
                    buffer_ptr,
                )
            };
            if status == 0 {
                written_bytes = (bytes as usize).min(capacity_bytes);
                ready = true;
                break;
            }
            if status != PDH_MORE_DATA || bytes == 0 || bytes > MAX_GPU_BUFFER_BYTES {
                return GpuSample::Err;
            }
            let needed = (bytes as usize).div_ceil(item_size);
            if needed <= self.buffer.len() {
                return GpuSample::Err;
            }
            self.buffer.resize_with(needed, MaybeUninit::zeroed);
        }
        if !ready || count as usize > self.buffer.len() {
            return GpuSample::Err;
        }

        let buf_start = self.buffer.as_ptr() as usize;
        let buf_end = buf_start.saturating_add(written_bytes);
        self.engines.clear();
        for item in &self.buffer[..count as usize] {
            // SAFETY: PDH 已初始化项目及缓冲区内的 NUL 结尾字符串，数值格式为 double。
            let item = unsafe { item.assume_init_ref() };
            if !matches!(
                item.FmtValue.CStatus,
                PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
            ) || item.szName.is_null()
            {
                continue;
            }
            let value = unsafe { item.FmtValue.Anonymous.doubleValue };
            if !value.is_finite() {
                continue;
            }
            let ptr = item.szName.0 as usize;
            if ptr < buf_start || ptr >= buf_end || !item.szName.0.is_aligned() {
                continue;
            }
            let max_units = (buf_end - ptr) / 2;
            // SAFETY: szName 位于 self.buffer 范围内且按 u16 对齐，读取长度受 buf_end 约束。
            let raw_units = unsafe { std::slice::from_raw_parts(item.szName.0, max_units) };
            let Some(nul) = raw_units.iter().position(|&unit| unit == 0) else {
                continue;
            };
            let name = &raw_units[..nul];
            if name.is_empty() {
                continue;
            }
            // PDH 为每个进程返回一项，直接在 UTF-16 切片上剥离 pid 前缀并累加同一引擎负载。
            let suffix = engine_suffix_utf16(name);
            self.key_scratch.clear();
            self.key_scratch
                .extend(suffix.iter().copied().map(utf16_ascii_lower));
            let clamped = value.max(0.0);
            if let Some(total) = self.engines.get_mut(&self.key_scratch) {
                *total += clamped;
            } else if self.engines.len() < MAX_GPU_ENGINE_KEYS {
                self.engines.insert(self.key_scratch.clone(), clamped);
            }
        }
        GpuSample::Ok(
            self.engines
                .values()
                .copied()
                .max_by(f64::total_cmp)
                .map(percent),
        )
    }
}

impl Drop for PdhGpu {
    fn drop(&mut self) {
        // SAFETY: 查询由本对象独占，关闭时 PDH 一并释放计数器。
        unsafe { PdhCloseQuery(self.query) };
    }
}

fn utf16_ascii_lower(unit: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
        unit + 32
    } else {
        unit
    }
}

fn engine_suffix_utf16(name: &[u16]) -> &[u16] {
    const NEEDLE: [u16; 5] = [
        b'l' as u16,
        b'u' as u16,
        b'i' as u16,
        b'd' as u16,
        b'_' as u16,
    ];
    name.windows(NEEDLE.len())
        .position(|window| {
            window
                .iter()
                .zip(NEEDLE.iter())
                .all(|(&a, &b)| utf16_ascii_lower(a) == b)
        })
        .map_or(name, |index| &name[index + NEEDLE.len()..])
}

#[cfg(test)]
mod tests {
    use super::engine_suffix_utf16;

    #[test]
    fn engine_suffix_utf16_matches_luid_case_insensitively() {
        let name: Vec<u16> = "pid_1234_LUID_0x00_phys_0_eng_0_engtype_3D"
            .encode_utf16()
            .collect();
        let expected: Vec<u16> = "0x00_phys_0_eng_0_engtype_3D".encode_utf16().collect();
        assert_eq!(engine_suffix_utf16(&name), expected.as_slice());

        let no_prefix: Vec<u16> = "eng_0_3d".encode_utf16().collect();
        assert_eq!(engine_suffix_utf16(&no_prefix), no_prefix.as_slice());
    }
}
