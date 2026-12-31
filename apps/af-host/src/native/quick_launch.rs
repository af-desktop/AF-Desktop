use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, SyncSender},
    },
    time::Instant,
};

use accesskit::NodeId;
use af_client::query_async;
use af_contract::{
    Command, Reply,
    settings::{QuickLaunchSettings, quick_launch_name},
};
use af_motion::{Easing, MotionPolicy, Tween};
use windows::{
    Win32::{
        Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS,
            DeleteDC, DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC, HGDIOBJ,
        },
        Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
        System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        },
        UI::{
            Controls::{IImageList, ILD_TRANSPARENT},
            Shell::{
                SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHFILEINFOW,
                SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SYSICONINDEX, SHGetFileInfoW, SHGetImageList,
                SHIL_EXTRALARGE, SHIL_JUMBO, ShellExecuteExW,
            },
            WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO, SW_SHOWNORMAL},
        },
    },
    core::{HSTRING, PCWSTR, w},
};

pub(super) const QUICK_LAUNCH_TOOLTIP_HINT: &str = "双击启动 · 滚轮切换应用 · 单击打开列表";

const ICON_CACHE_CAPACITY: usize = 64;
const ICON_QUEUE_CAPACITY: usize = 32;
const MAX_ICON_EDGE: u32 = 256;
const TARGET_ICON_EDGE: u32 = 64;

const HOVER_DURATION_SECS: f32 = 0.18;
const ROLL_DURATION_SECS: f32 = 0.18;
const PRESS_DURATION_SECS: f32 = 0.12;
const PRESS_MIN_SCALE: f32 = 0.97;

#[derive(Default)]
pub(super) struct Selection {
    target: Option<String>,
    wheel: i32,
}

impl Selection {
    pub fn current<'a>(&self, settings: &'a QuickLaunchSettings) -> Option<&'a str> {
        settings
            .entries
            .iter()
            .find(|entry| Some(*entry) == self.target.as_ref())
            .or_else(|| settings.entries.first())
            .map(String::as_str)
    }

    pub fn scroll(&mut self, settings: &QuickLaunchSettings, delta: i16) -> bool {
        let Some(current) = self.current(settings) else {
            return false;
        };
        let Some(index) = settings.entries.iter().position(|entry| entry == current) else {
            return false;
        };
        self.wheel += i32::from(delta);
        let steps = self.wheel / 120;
        self.wheel %= 120;
        let next = (index as i64 - i64::from(steps)).rem_euclid(settings.entries.len() as i64);
        if index as i64 == next {
            return false;
        }
        self.target = Some(settings.entries[next as usize].clone());
        true
    }
}

pub(super) struct Pending {
    pub node: NodeId,
    pub deadline: Instant,
}

#[derive(Clone)]
pub(super) struct Note {
    pub selected: Option<String>,
    pub visible: Weak<()>,
}

pub(super) struct Launch {
    pub path: String,
    pub note: Option<Weak<()>>,
}

impl Launch {
    fn visible(&self) -> bool {
        self.note
            .as_ref()
            .is_none_or(|token| token.upgrade().is_some())
    }

    pub async fn execute(self) {
        if !self.visible() || quick_launch_name(&self.path).is_none() {
            return;
        }
        if !matches!(query_async(Command::SettingsGet).await,
            Ok(Ok(Reply::SettingsSnapshot { snapshot, .. }))
                if snapshot.current.components.quick_launch.entries.contains(&self.path)
                    && (self.note.is_none() || snapshot.current.display.enabled_modes.contains(&af_components::Mode::Taskbar)))
        {
            return;
        }
        if self.note.is_some()
            && !matches!(query_async(Command::MediaList).await,
            Ok(Ok(Reply::MediaList { snapshot, .. })) if snapshot.selected().is_none())
        {
            return;
        }
        let (tx, rx) = tokio::sync::oneshot::channel::<Option<windows::core::Result<()>>>();
        let spawned = std::thread::Builder::new()
            .name("af-ql-launch".to_owned())
            .spawn(move || {
                let outcome = self.visible().then(|| launch_file(&self.path));
                let _ = tx.send(outcome);
            });
        match spawned {
            Ok(_) => {
                if let Ok(Some(Err(_))) = rx.await {
                    af_diagnostics::warning("AF-HOST-007", "launch_failed");
                }
            }
            Err(_) => {
                af_diagnostics::warning("AF-HOST-007", "launch_thread_spawn_failed");
            }
        }
    }
}

struct ComStaGuard {
    should_uninit: bool,
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: 与本线程返回 S_OK / S_FALSE 的 CoInitializeEx 一一配对。
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// 仅为 `.exe` 提取父目录作为工作目录；`.lnk` 返回 `None` 以保留快捷方式自带工作目录。
fn launch_working_dir(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    let is_exe = p
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    if !is_exe {
        return None;
    }
    p.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.to_string_lossy().into_owned())
}

fn launch_file(path: &str) -> windows::core::Result<()> {
    let wide_path = HSTRING::from(path);
    let wide_dir = launch_working_dir(path).map(HSTRING::from);
    let dir_ptr = wide_dir
        .as_ref()
        .map_or(PCWSTR::null(), |dir| PCWSTR(dir.as_ptr()));
    // SAFETY: 独立短命 STA 线程，wide_path/wide_dir 在同步 Shell 调用期间保持存活。
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = if hr == S_OK || hr == S_FALSE {
            true
        } else if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            return Err(windows::core::Error::from(hr));
        };
        let _com_guard = ComStaGuard { should_uninit };

        let mut primary = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_INVOKEIDLIST,
            lpVerb: PCWSTR::null(),
            lpFile: PCWSTR(wide_path.as_ptr()),
            lpDirectory: dir_ptr,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if ShellExecuteExW(&mut primary).is_ok() {
            return Ok(());
        }

        let mut fallback = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_INVOKEIDLIST,
            lpVerb: w!("open"),
            lpFile: PCWSTR(wide_path.as_ptr()),
            lpDirectory: dir_ptr,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut fallback)
    }
}

/// 后台提取的直通（straight）RGBA8 应用图标像素，可直接交给 `af_render::Renderer::image` 上传。
#[derive(Clone, Debug)]
pub(super) struct ExtractedIcon {
    pub pixels: Arc<[u8]>,
    pub size: [u32; 2],
}

struct IconWorker {
    requests: SyncSender<String>,
    results: Receiver<(String, Option<ExtractedIcon>)>,
}

/// `.exe`/`.lnk` 应用图标的异步后台提取器与有界缓存（UI 线程零阻塞）。
#[derive(Default)]
pub(super) struct IconCache {
    entries: HashMap<String, Option<ExtractedIcon>>,
    order: VecDeque<String>,
    in_flight: HashSet<String>,
    worker: Option<IconWorker>,
}

impl IconCache {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn lookup(&mut self, path: &str) -> Option<ExtractedIcon> {
        if path.is_empty() || quick_launch_name(path).is_none() {
            return None;
        }
        let key = path.to_ascii_lowercase();
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }
        if self.in_flight.contains(&key) {
            return None;
        }
        let worker = self.ensure_worker();
        if worker.requests.try_send(path.to_owned()).is_ok() {
            self.in_flight.insert(key);
        }
        None
    }

    pub(super) fn poll(&mut self) -> bool {
        let mut arrived = Vec::new();
        if let Some(worker) = self.worker.as_ref() {
            while let Ok(item) = worker.results.try_recv() {
                arrived.push(item);
            }
        }
        if arrived.is_empty() {
            return false;
        }
        for (key, icon) in arrived {
            self.in_flight.remove(&key);
            self.insert_cached(key, icon);
        }
        true
    }

    fn ensure_worker(&mut self) -> &IconWorker {
        self.worker.get_or_insert_with(|| {
            let (tx, rx) = mpsc::sync_channel::<String>(ICON_QUEUE_CAPACITY);
            let (done, results) = mpsc::channel::<(String, Option<ExtractedIcon>)>();
            let _ = std::thread::Builder::new()
                .name("af-ql-icon".to_owned())
                .spawn(move || {
                    // SAFETY: 后台单线程独占 STA COM apartment 与全部 Shell/GDI 图标句柄。
                    let initialized = unsafe {
                        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
                    };
                    while let Ok(path) = rx.recv() {
                        let key = path.to_ascii_lowercase();
                        let icon = if initialized.is_ok() {
                            extract_icon_rgba(&path)
                        } else {
                            None
                        };
                        if done.send((key, icon)).is_err() {
                            break;
                        }
                    }
                    if initialized.is_ok() {
                        // SAFETY: 与本线程成功的 CoInitializeEx 配对释放。
                        unsafe {
                            CoUninitialize();
                        }
                    }
                });
            IconWorker {
                requests: tx,
                results,
            }
        })
    }

    fn insert_cached(&mut self, key: String, icon: Option<ExtractedIcon>) {
        if let Some(slot) = self.entries.get_mut(&key) {
            *slot = icon;
            return;
        }
        while self.entries.len() >= ICON_CACHE_CAPACITY {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                self.entries.clear();
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, icon);
    }
}

struct OwnedIcon(HICON);

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 句柄由本线程通过 SHGetFileInfoW 独占获取。
            let _ = unsafe { DestroyIcon(self.0) };
        }
    }
}

struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 位图句柄由 GetIconInfo 为本线程独立创建，尚未选入任何 DC。
            let _ = unsafe { DeleteObject(HGDIOBJ(self.0.0)) };
        }
    }
}

struct OwnedMemDc(HDC);

impl Drop for OwnedMemDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 内存 DC 由 CreateCompatibleDC(None) 为本线程创建。
            let _ = unsafe { DeleteDC(self.0) };
        }
    }
}

fn bitmap_dimensions(bitmap: HBITMAP) -> Option<(u32, u32)> {
    let mut info = BITMAP::default();
    // SAFETY: bitmap 为有效位图句柄，info 缓冲区与传入字节数匹配。
    let copied = unsafe {
        GetObjectW(
            HGDIOBJ(bitmap.0),
            size_of::<BITMAP>() as i32,
            Some((&raw mut info).cast()),
        )
    };
    if copied < size_of::<BITMAP>() as i32 {
        return None;
    }
    let width = u32::try_from(info.bmWidth).ok()?;
    let height = u32::try_from(info.bmHeight).ok()?;
    if width == 0 || height == 0 || width > MAX_ICON_EDGE || height > MAX_ICON_EDGE {
        return None;
    }
    Some((width, height))
}

fn read_dib_bgra(dc: HDC, bitmap: HBITMAP, width: u32, height: u32) -> Option<Vec<u8>> {
    let byte_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let mut buffer = vec![0u8; byte_len];
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: dc 与 bitmap 均有效且未绑定，buffer 按 width * height * 4 分配顶行优先 32bpp 空间。
    let lines = unsafe {
        GetDIBits(
            dc,
            bitmap,
            0,
            height,
            Some(buffer.as_mut_ptr().cast()),
            &raw mut bmi,
            DIB_RGB_COLORS,
        )
    };
    (lines > 0).then_some(buffer)
}

/// 检测旧式 32/48px 图标被 Shell 塞入 256×256 JUMBO 画布左上角的退化情况。
fn is_sparse_jumbo_corner(icon: &ExtractedIcon) -> bool {
    let [w, h] = icon.size;
    if w < 128 || h < 128 {
        return false;
    }
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut any_opaque = false;
    for y in 0..h {
        let row_off = (y * w * 4) as usize;
        for x in 0..w {
            let alpha = icon.pixels[row_off + (x * 4 + 3) as usize];
            if alpha > 8 {
                any_opaque = true;
                if x > max_x {
                    max_x = x;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }
    !any_opaque || (max_x < w / 2 && max_y < h / 2)
}

fn hicon_to_rgba(raw_icon: HICON) -> Option<ExtractedIcon> {
    if raw_icon.is_invalid() {
        return None;
    }
    let icon = OwnedIcon(raw_icon);

    let mut info = ICONINFO::default();
    // SAFETY: icon.0 为有效 HICON，返回的位图句柄立即交由 OwnedBitmap 托管释放。
    unsafe { GetIconInfo(icon.0, &mut info) }.ok()?;
    let color_bmp = OwnedBitmap(info.hbmColor);
    let mask_bmp = OwnedBitmap(info.hbmMask);

    if color_bmp.0.is_invalid() {
        return None;
    }
    let (width, height) = bitmap_dimensions(color_bmp.0)?;

    // SAFETY: 创建仅用于 GetDIBits 查询的内存 DC，退出作用域自动 DeleteDC。
    let dc = OwnedMemDc(unsafe { CreateCompatibleDC(None) });
    if dc.0.is_invalid() {
        return None;
    }

    let mut pixels = read_dib_bgra(dc.0, color_bmp.0, width, height)?;
    let mut has_alpha = false;
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        if px[3] != 0 {
            has_alpha = true;
        }
    }

    // 兼容旧式非 32bpp 图标：hbmColor 的 alpha 字节全 0 时，用 hbmMask 生成不透明通道。
    if !has_alpha
        && !mask_bmp.0.is_invalid()
        && bitmap_dimensions(mask_bmp.0) == Some((width, height))
        && let Some(mask_pixels) = read_dib_bgra(dc.0, mask_bmp.0, width, height)
    {
        for (px, mask_px) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(mask_pixels.as_chunks::<4>().0.iter())
        {
            let transparent = mask_px[0] != 0 || mask_px[1] != 0 || mask_px[2] != 0;
            px[3] = if transparent { 0 } else { 255 };
        }
    }

    if !pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0) {
        return None;
    }
    Some(ExtractedIcon {
        pixels: Arc::from(pixels),
        size: [width, height],
    })
}

fn try_shell_image_list_icon(icon_index: i32, list_kind: u32) -> Option<ExtractedIcon> {
    // SAFETY: 后台 STA 线程查询系统 ImageList 并提取独立 HICON，立即由 OwnedIcon 接管释放。
    unsafe {
        let image_list: IImageList = SHGetImageList(list_kind as i32).ok()?;
        let hicon = image_list.GetIcon(icon_index, ILD_TRANSPARENT.0).ok()?;
        hicon_to_rgba(hicon)
    }
}

fn downsample_icon_rgba(icon: ExtractedIcon, max_edge: u32) -> ExtractedIcon {
    let [w, h] = icon.size;
    if max_edge == 0 || (w <= max_edge && h <= max_edge) {
        return icon;
    }
    let Some(img) = image::RgbaImage::from_raw(w, h, icon.pixels.to_vec()) else {
        return icon;
    };
    let scale = (max_edge as f32 / w.max(h) as f32).min(1.0);
    let target_w = (w as f32 * scale).round().max(1.0) as u32;
    let target_h = (h as f32 * scale).round().max(1.0) as u32;
    let resized = image::imageops::resize(&img, target_w, target_h, image::imageops::Triangle);
    ExtractedIcon {
        pixels: Arc::from(resized.into_raw()),
        size: [target_w, target_h],
    }
}

pub(super) fn extract_icon_rgba(path: &str) -> Option<ExtractedIcon> {
    let wide = HSTRING::from(path);
    let mut index_info = SHFILEINFOW::default();
    // SAFETY: 仅查询系统图标索引，不加载位图。
    let has_index = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&raw mut index_info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX,
        )
    } != 0;

    if has_index {
        // 优先提取 256×256 JUMBO 并下采样至 64×64；若命中左上角退化小图标则回退至 48×48 EXTRALARGE。
        if let Some(jumbo) = try_shell_image_list_icon(index_info.iIcon, SHIL_JUMBO)
            && !is_sparse_jumbo_corner(&jumbo)
        {
            return Some(downsample_icon_rgba(jumbo, TARGET_ICON_EDGE));
        }
        if let Some(extra_large) = try_shell_image_list_icon(index_info.iIcon, SHIL_EXTRALARGE) {
            return Some(downsample_icon_rgba(extra_large, TARGET_ICON_EDGE));
        }
    }

    let mut shfi = SHFILEINFOW::default();
    // SAFETY: 兜底调用 SHGetFileInfoW 解析 .exe/.lnk 大图标（32×32）。
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_ATTRIBUTE_NORMAL,
            Some(&raw mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if ok == 0 {
        return None;
    }
    hicon_to_rgba(shfi.hIcon).map(|icon| downsample_icon_rgba(icon, TARGET_ICON_EDGE))
}

/// 快捷启动单槽图标的动效快照（供宿主绘制音符↔应用图标淡变、滚轮垂直翻滚与按下微缩）。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct QuickLaunchVisualFrame {
    pub hover_t: f32,
    pub press_scale: f32,
    pub roll_t: f32,
    pub roll_dir: f32,
    pub current_path: Option<String>,
    pub outgoing_path: Option<String>,
}

/// 快捷启动图标纯动效状态机（复用 `af_motion::Tween`，服从 `MotionPolicy::Reduced`）。
pub(super) struct QuickLaunchVisualState {
    policy: MotionPolicy,
    hover_tween: Tween,
    press_tween: Tween,
    roll_tween: Tween,
    roll_dir: f32,
    current_path: Option<String>,
    outgoing_path: Option<String>,
    last_hovered: bool,
    last_pressed: bool,
}

fn settled_tween(value: f32, duration: f32, policy: MotionPolicy) -> Tween {
    let mut tween = Tween::with_policy(value, value, duration, Easing::EaseOutCubic, policy);
    tween.elapsed = tween.duration;
    tween
}

impl QuickLaunchVisualState {
    pub(super) fn new(policy: MotionPolicy) -> Self {
        Self {
            policy,
            hover_tween: settled_tween(0.0, HOVER_DURATION_SECS, policy),
            press_tween: settled_tween(0.0, PRESS_DURATION_SECS, policy),
            roll_tween: settled_tween(1.0, ROLL_DURATION_SECS, policy),
            roll_dir: 1.0,
            current_path: None,
            outgoing_path: None,
            last_hovered: false,
            last_pressed: false,
        }
    }

    pub(super) fn set_policy(&mut self, policy: MotionPolicy) {
        if self.policy == policy {
            return;
        }
        self.policy = policy;
        self.hover_tween.policy = policy;
        self.press_tween.policy = policy;
        self.roll_tween.policy = policy;
        if policy == MotionPolicy::Reduced {
            self.hover_tween.from = self.hover_tween.to;
            self.hover_tween.elapsed = self.hover_tween.duration;
            self.press_tween.from = self.press_tween.to;
            self.press_tween.elapsed = self.press_tween.duration;
            self.roll_tween.from = self.roll_tween.to;
            self.roll_tween.elapsed = self.roll_tween.duration;
            self.outgoing_path = None;
        }
    }

    pub(super) fn sync_target(&mut self, next: Option<&str>) {
        if !self.roll_tween.is_settled() {
            return;
        }
        if self.current_path.as_deref() != next {
            self.current_path = next.map(str::to_owned);
            self.outgoing_path = None;
        }
    }

    pub(super) fn trigger_roll(
        &mut self,
        outgoing: Option<String>,
        incoming: Option<String>,
        direction: f32,
    ) {
        self.current_path = incoming;
        self.roll_dir = if direction >= 0.0 { 1.0 } else { -1.0 };
        if self.policy == MotionPolicy::Reduced {
            self.outgoing_path = None;
            self.roll_tween = settled_tween(1.0, ROLL_DURATION_SECS, self.policy);
        } else {
            self.outgoing_path = outgoing;
            self.roll_tween = Tween::with_policy(
                0.0,
                1.0,
                ROLL_DURATION_SECS,
                Easing::EaseOutCubic,
                self.policy,
            );
        }
    }

    pub(super) fn step(&mut self, hovered: bool, pressed: bool, dt_s: f32) -> bool {
        if hovered != self.last_hovered {
            self.last_hovered = hovered;
            self.hover_tween.retarget(if hovered { 1.0 } else { 0.0 });
        }
        if pressed != self.last_pressed {
            self.last_pressed = pressed;
            self.press_tween.retarget(if pressed { 1.0 } else { 0.0 });
        }
        self.hover_tween.step(dt_s);
        self.press_tween.step(dt_s);
        self.roll_tween.step(dt_s);
        if self.roll_tween.is_settled() {
            self.outgoing_path = None;
        }
        !self.hover_tween.is_settled()
            || !self.press_tween.is_settled()
            || !self.roll_tween.is_settled()
    }

    pub(super) fn snapshot(&self) -> QuickLaunchVisualFrame {
        QuickLaunchVisualFrame {
            hover_t: self.hover_tween.value(),
            press_scale: 1.0 - (1.0 - PRESS_MIN_SCALE) * self.press_tween.value(),
            roll_t: self.roll_tween.value(),
            roll_dir: self.roll_dir,
            current_path: self.current_path.clone(),
            outgoing_path: self.outgoing_path.clone(),
        }
    }

    pub(super) fn reset_interaction(&mut self) {
        self.last_hovered = false;
        self.last_pressed = false;
        self.hover_tween = settled_tween(0.0, HOVER_DURATION_SECS, self.policy);
        self.press_tween = settled_tween(0.0, PRESS_DURATION_SECS, self.policy);
        self.roll_tween = settled_tween(1.0, ROLL_DURATION_SECS, self.policy);
        self.roll_dir = 1.0;
        self.outgoing_path = None;
    }
}

#[cfg(test)]
mod tests {
    use af_contract::settings::QuickLaunchMode;

    use super::*;

    #[test]
    #[ignore = "需要由联调脚本生成的 Windows 启动夹具"]
    fn shell_launches_local_test_target() {
        let path = std::env::var(af_contract::identity::ENV_QUICK_LAUNCH_QA_TARGET).unwrap();
        assert!(quick_launch_name(&path).is_some());
        launch_file(&path).unwrap();
    }

    #[test]
    fn note_wheel_accumulates_partial_deltas_and_wraps() {
        let mut select = Selection::default();
        let mut settings = QuickLaunchSettings {
            mode: QuickLaunchMode::SelectThenLaunch,
            entries: [r"C:\Player.exe", r"C:\播放器.lnk"]
                .map(str::to_owned)
                .to_vec(),
        };
        assert_eq!(select.current(&settings), Some(r"C:\Player.exe"));
        assert!(!select.scroll(&settings, 60));
        assert!(select.scroll(&settings, 60));
        assert_eq!(select.current(&settings), Some(r"C:\播放器.lnk"));
        settings.entries.pop();
        assert_eq!(select.current(&settings), Some(r"C:\Player.exe"));
        assert!(!select.scroll(&settings, -120));

        // 即使持久化字段仍为 List，运行期也统一按 SelectThenLaunch 收敛。
        let mut list_select = Selection::default();
        settings.entries.push(r"C:\播放器.lnk".to_owned());
        settings.mode = QuickLaunchMode::List;
        assert_eq!(list_select.current(&settings), Some(r"C:\Player.exe"));
        assert!(list_select.scroll(&settings, -120));
        assert_eq!(list_select.current(&settings), Some(r"C:\播放器.lnk"));

        settings.entries.clear();
        assert!(list_select.current(&settings).is_none());
        assert!(!list_select.scroll(&settings, 120));
    }

    #[test]
    fn visual_state_handles_hover_press_roll_overwrite_and_reduced_motion() {
        let mut state = QuickLaunchVisualState::new(MotionPolicy::Standard);
        assert!(!state.step(false, false, 0.016));
        let initial = state.snapshot();
        assert_eq!(initial.hover_t, 0.0);
        assert_eq!(initial.press_scale, 1.0);
        assert_eq!(initial.roll_t, 1.0);
        assert!(initial.outgoing_path.is_none());

        state.sync_target(Some(r"C:\A.exe"));
        assert_eq!(state.snapshot().current_path.as_deref(), Some(r"C:\A.exe"));

        // 180ms 悬停缓动
        assert!(state.step(true, false, 0.09));
        let mid_hover = state.snapshot();
        assert!(mid_hover.hover_t > 0.5 && mid_hover.hover_t < 1.0);
        assert!(!state.step(true, false, 0.09));
        assert!((state.snapshot().hover_t - 1.0).abs() < 1e-5);

        // 120ms 按下微缩至 0.97
        assert!(state.step(true, true, 0.06));
        let mid_press = state.snapshot();
        assert!(mid_press.press_scale > PRESS_MIN_SCALE && mid_press.press_scale < 1.0);
        assert!(!state.step(true, true, 0.06));
        assert!((state.snapshot().press_scale - PRESS_MIN_SCALE).abs() < 1e-5);

        // 滚轮 180ms 垂直翻滚，连续滚轮立即覆写目标不排队
        state.trigger_roll(
            Some(r"C:\A.exe".to_owned()),
            Some(r"C:\B.exe".to_owned()),
            1.0,
        );
        assert!(state.step(true, true, 0.06));
        let rolling = state.snapshot();
        assert_eq!(rolling.current_path.as_deref(), Some(r"C:\B.exe"));
        assert_eq!(rolling.outgoing_path.as_deref(), Some(r"C:\A.exe"));
        assert_eq!(rolling.roll_dir, 1.0);
        assert!(rolling.roll_t > 0.0 && rolling.roll_t < 1.0);

        // 翻滚中外部同步不覆盖正在进行的目标
        state.sync_target(Some(r"C:\Ignored.exe"));
        assert_eq!(state.snapshot().current_path.as_deref(), Some(r"C:\B.exe"));

        state.trigger_roll(
            Some(r"C:\B.exe".to_owned()),
            Some(r"C:\C.exe".to_owned()),
            -1.0,
        );
        let overwritten = state.snapshot();
        assert_eq!(overwritten.current_path.as_deref(), Some(r"C:\C.exe"));
        assert_eq!(overwritten.outgoing_path.as_deref(), Some(r"C:\B.exe"));
        assert_eq!(overwritten.roll_dir, -1.0);
        assert_eq!(overwritten.roll_t, 0.0);

        assert!(!state.step(true, true, ROLL_DURATION_SECS));
        let settled_roll = state.snapshot();
        assert_eq!(settled_roll.roll_t, 1.0);
        assert!(settled_roll.outgoing_path.is_none());
        assert_eq!(settled_roll.current_path.as_deref(), Some(r"C:\C.exe"));

        // 失焦/隐藏复位交互态但保留当前目标
        state.reset_interaction();
        let reset = state.snapshot();
        assert_eq!(reset.hover_t, 0.0);
        assert_eq!(reset.press_scale, 1.0);
        assert_eq!(reset.roll_t, 1.0);
        assert!(reset.outgoing_path.is_none());
        assert_eq!(reset.current_path.as_deref(), Some(r"C:\C.exe"));

        // MotionPolicy::Reduced 全部瞬跳且不留 outgoing_path
        state.set_policy(MotionPolicy::Reduced);
        assert!(!state.step(true, true, 0.0));
        let reduced = state.snapshot();
        assert_eq!(reduced.hover_t, 1.0);
        assert!((reduced.press_scale - PRESS_MIN_SCALE).abs() < 1e-5);

        state.trigger_roll(
            Some(r"C:\C.exe".to_owned()),
            Some(r"C:\D.exe".to_owned()),
            1.0,
        );
        let reduced_roll = state.snapshot();
        assert_eq!(reduced_roll.roll_t, 1.0);
        assert!(reduced_roll.outgoing_path.is_none());
        assert_eq!(reduced_roll.current_path.as_deref(), Some(r"C:\D.exe"));
        assert!(!state.step(true, true, 0.0));
    }

    #[test]
    fn icon_cache_rejects_invalid_paths_without_blocking() {
        let mut cache = IconCache::new();
        assert!(cache.lookup("").is_none());
        assert!(cache.lookup("   ").is_none());
        assert!(cache.lookup(r"C:\notes.txt").is_none());
        assert!(cache.lookup("https://example.com/player.exe").is_none());
        assert!(!cache.poll());
        assert!(cache.worker.is_none());
        assert!(cache.in_flight.is_empty());
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn sparse_jumbo_corner_detector_rejects_tiny_top_left_and_accepts_hd() {
        let side = 256u32;
        let mut corner = vec![0u8; (side * side * 4) as usize];
        for y in 0..48u32 {
            for x in 0..48u32 {
                let i = ((y * side + x) * 4) as usize;
                corner[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        assert!(is_sparse_jumbo_corner(&ExtractedIcon {
            pixels: Arc::from(corner),
            size: [side, side],
        }));

        let mut full = vec![0u8; (side * side * 4) as usize];
        for y in 16..240u32 {
            for x in 16..240u32 {
                let i = ((y * side + x) * 4) as usize;
                full[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        assert!(!is_sparse_jumbo_corner(&ExtractedIcon {
            pixels: Arc::from(full),
            size: [side, side],
        }));
    }

    #[test]
    fn launch_working_dir_extracts_parent_only_for_exe() {
        assert_eq!(
            launch_working_dir(r"C:\Apps\CloudMusic\cloudmusic.exe").as_deref(),
            Some(r"C:\Apps\CloudMusic")
        );
        assert_eq!(
            launch_working_dir(r"C:\Apps\Player.EXE").as_deref(),
            Some(r"C:\Apps")
        );
        assert_eq!(launch_working_dir("player.exe"), None);
        assert_eq!(launch_working_dir(r"C:\Users\Demo\Desktop\Nons.lnk"), None);
        assert_eq!(launch_working_dir(r"C:\Users\Demo\Desktop\App.LNK"), None);
    }

    #[test]
    fn downsample_icon_rgba_caps_max_edge_and_preserves_aspect_ratio() {
        let large = ExtractedIcon {
            pixels: Arc::from(vec![200u8; 256 * 256 * 4]),
            size: [256, 256],
        };
        let shrunk = downsample_icon_rgba(large, TARGET_ICON_EDGE);
        assert_eq!(shrunk.size, [64, 64]);
        assert_eq!(shrunk.pixels.len(), 64 * 64 * 4);

        let small = ExtractedIcon {
            pixels: Arc::from(vec![128u8; 48 * 48 * 4]),
            size: [48, 48],
        };
        let kept = downsample_icon_rgba(small, TARGET_ICON_EDGE);
        assert_eq!(kept.size, [48, 48]);
        assert_eq!(kept.pixels.len(), 48 * 48 * 4);

        let wide = ExtractedIcon {
            pixels: Arc::from(vec![100u8; 200 * 100 * 4]),
            size: [200, 100],
        };
        let wide_out = downsample_icon_rgba(wide, TARGET_ICON_EDGE);
        assert_eq!(wide_out.size, [64, 32]);
        assert_eq!(wide_out.pixels.len(), 64 * 32 * 4);
    }
}
