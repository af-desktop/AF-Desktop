use af_taskbar::{Anchor, Identity, Probe, Span};
use std::{
    collections::{BTreeMap, HashMap},
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        System::{Com::*, Registry::*, Variant::VARIANT},
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::Interface,
};

const PROBE_WORKER_COOLDOWN: Duration = Duration::from_millis(120);
const OCCUPANCY_QUANTIZE_PX: i32 = 2;
const OVERLAY_QUANTIZE_PX: i32 = 8;
const OVERLAY_HOLD_DURATION: Duration = Duration::from_millis(1000);
const OVERLAY_FULL_SPAN_RATIO: f64 = 0.55;
const OVERLAY_MIN_CROSS_OVERLAP_RATIO: f64 = 0.40;
const OVERLAY_MAX_CROSS_SIZE_RATIO: f64 = 6.0;
const MIN_ELEMENT_PRIMARY_DIP: f64 = 8.0;
const MAX_ELEMENT_PRIMARY_DIP: f64 = 260.0;
const MAX_ELEMENT_PRIMARY_SHARE: f64 = 0.45;
const MIN_ELEMENT_CROSS_OVERLAP_RATIO: f64 = 0.40;
const MAX_ELEMENT_CROSS_SIZE_RATIO: f64 = 2.5;
const POPUP_ADJACENCY_MARGIN_PX: i32 = 32;

pub(super) const PROBE_ERR_MENU_ACTIVE: &str = "probe_err_menu_active";
pub(super) const PROBE_ERR_ZORDER_UNREACHED: &str = "probe_err_zorder_unreached";

/// 识别任务栏 UIA 树中临时出现的右键菜单 / 弹出层 / 轻触遮罩（对齐旧版 `TaskbarOccupiedAreaProbe.cs`）：
/// Windows 11 右键任务栏时 `FromHandle` 可能返回包含菜单项或轻触遮罩的临时子树，必须整次丢弃以保住稳定安全段。
fn is_menu_or_flyout_uia_element(
    control: UIA_CONTROLTYPE_ID,
    id_lower: &str,
    class_lower: &str,
) -> bool {
    if control == UIA_MenuControlTypeId || control == UIA_MenuItemControlTypeId {
        return true;
    }
    const POPUP_TOKENS: &[&str] = &[
        "menuflyout",
        "contextmenu",
        "taskbarextendeduiflyout",
        "lightdismiss",
        "popuphost",
        "xaml_windowedpopupclass",
    ];
    POPUP_TOKENS
        .iter()
        .any(|token| id_lower.contains(token) || class_lower.contains(token))
}

/// 严格校验 UIA 元素横轴落入任务栏带内（非 1px 擦边，且横轴厚度未远超任务栏本身），
/// 防止任务栏上方弹出的右键菜单/XAML 浮层或全屏轻触遮罩擦边污染任务栏锚点与占用区。
fn is_useful_taskbar_cross_band(element_rect: RECT, taskbar_rect: RECT, vertical: bool) -> bool {
    if element_rect.right <= element_rect.left
        || element_rect.bottom <= element_rect.top
        || taskbar_rect.right <= taskbar_rect.left
        || taskbar_rect.bottom <= taskbar_rect.top
    {
        return false;
    }
    let (tb_main0, tb_main1, tb_cross0, tb_cross1) = if vertical {
        (
            taskbar_rect.top,
            taskbar_rect.bottom,
            taskbar_rect.left,
            taskbar_rect.right,
        )
    } else {
        (
            taskbar_rect.left,
            taskbar_rect.right,
            taskbar_rect.top,
            taskbar_rect.bottom,
        )
    };
    let (el_main0, el_main1, el_cross0, el_cross1) = if vertical {
        (
            element_rect.top,
            element_rect.bottom,
            element_rect.left,
            element_rect.right,
        )
    } else {
        (
            element_rect.left,
            element_rect.right,
            element_rect.top,
            element_rect.bottom,
        )
    };
    let main_overlap = el_main1.min(tb_main1) - el_main0.max(tb_main0);
    if main_overlap <= 0 {
        return false;
    }
    let tb_cross = tb_cross1 - tb_cross0;
    let el_cross = el_cross1 - el_cross0;
    let cross_overlap = el_cross1.min(tb_cross1) - el_cross0.max(tb_cross0);
    if cross_overlap <= 0 {
        return false;
    }
    let min_required_cross = f64::from(el_cross.min(tb_cross)) * MIN_ELEMENT_CROSS_OVERLAP_RATIO;
    f64::from(cross_overlap) >= min_required_cross
        && f64::from(el_cross) <= f64::from(tb_cross) * MAX_ELEMENT_CROSS_SIZE_RATIO
}

/// 严格校验可计入占用的任务栏 UIA 交互控件几何（对齐 `TaskbarOccupiedAreaProbe.IsUsefulTaskbarElement`）：
/// 满足 DPI 换算后的主轴尺寸上下限（8..=260 DIP 且 <= 45% 任务栏长）与严格横轴带内重合。
fn is_useful_taskbar_element(
    element_rect: RECT,
    taskbar_rect: RECT,
    vertical: bool,
    dpi: u32,
) -> bool {
    if !is_useful_taskbar_cross_band(element_rect, taskbar_rect, vertical) {
        return false;
    }
    let (tb_main0, tb_main1, el_main0, el_main1) = if vertical {
        (
            taskbar_rect.top,
            taskbar_rect.bottom,
            element_rect.top,
            element_rect.bottom,
        )
    } else {
        (
            taskbar_rect.left,
            taskbar_rect.right,
            element_rect.left,
            element_rect.right,
        )
    };
    let primary_len = (tb_main1 - tb_main0).max(0);
    let el_primary = (el_main1 - el_main0).max(0);
    let main_overlap = (el_main1.min(tb_main1) - el_main0.max(tb_main0)).max(0);
    if primary_len <= 0 || el_primary <= 0 || main_overlap <= 0 {
        return false;
    }
    let scale = f64::from(dpi.max(96)) / 96.0;
    let min_primary = (MIN_ELEMENT_PRIMARY_DIP * scale)
        .round()
        .max(MIN_ELEMENT_PRIMARY_DIP);
    let max_primary = (MAX_ELEMENT_PRIMARY_DIP * scale)
        .round()
        .min(f64::from(primary_len) * MAX_ELEMENT_PRIMARY_SHARE);
    f64::from(el_primary) >= min_primary
        && f64::from(main_overlap) >= min_primary
        && f64::from(el_primary) <= max_primary
}

/// 识别位于任务栏上方且与任务栏相交/紧邻的 Explorer/Shell 右键菜单或 XAML 弹出层顶层窗口。
fn is_active_taskbar_popup_window(
    class_name: &str,
    window_rect: RECT,
    taskbar_rect: RECT,
    vertical: bool,
) -> bool {
    const POPUP_CLASSES: &[&str] = &[
        "#32768",
        "TaskbarExtendedUIFlyout",
        "Xaml_WindowedPopupClass",
        "PopupHost",
        "Shell_LightDismissOverlay",
    ];
    if !POPUP_CLASSES
        .iter()
        .any(|candidate| class_name.eq_ignore_ascii_case(candidate))
    {
        return false;
    }
    let w = window_rect.right.saturating_sub(window_rect.left);
    let h = window_rect.bottom.saturating_sub(window_rect.top);
    if w <= 1 || h <= 1 {
        return false;
    }
    // 仅当菜单/弹出层与当前任务栏相交或紧贴（<= 32px）且在同屏主轴范围内才视作本任务栏菜单活跃。
    let expanded = RECT {
        left: taskbar_rect.left.saturating_sub(if vertical {
            POPUP_ADJACENCY_MARGIN_PX
        } else {
            0
        }),
        top: taskbar_rect.top.saturating_sub(if vertical {
            0
        } else {
            POPUP_ADJACENCY_MARGIN_PX
        }),
        right: taskbar_rect.right.saturating_add(if vertical {
            POPUP_ADJACENCY_MARGIN_PX
        } else {
            0
        }),
        bottom: taskbar_rect.bottom.saturating_add(if vertical {
            0
        } else {
            POPUP_ADJACENCY_MARGIN_PX
        }),
    };
    intersect(window_rect, expanded)
}

/// 同身份探测结果退化保护：右键菜单或 XAML 弹出层切换瞬间若返回残缺锚点（如丢失 Start/Buttons 仅剩 Tray 回退），
/// 保持旧稳定快照，绝不把正常布局冲成回退位置。
pub(super) fn should_preserve_stable_probe(previous: &Probe, candidate: &Probe) -> bool {
    if previous.identity != candidate.identity {
        return false;
    }
    let had_start = previous.anchors.contains_key(&Anchor::Start);
    let had_widgets = previous.anchors.contains_key(&Anchor::Widgets);
    let has_start = candidate.anchors.contains_key(&Anchor::Start);
    let has_widgets = candidate.anchors.contains_key(&Anchor::Widgets);
    let has_buttons = candidate.anchors.contains_key(&Anchor::Buttons);

    if had_start && !has_start && !has_buttons {
        return true;
    }
    if had_widgets && !has_start && !has_widgets && !has_buttons {
        return true;
    }
    let prev_free: i32 = af_taskbar::safe_segments(previous.identity.length_px, &previous.occupied)
        .into_iter()
        .map(Span::len)
        .sum();
    let next_free: i32 =
        af_taskbar::safe_segments(candidate.identity.length_px, &candidate.occupied)
            .into_iter()
            .map(Span::len)
            .sum();
    prev_free >= 200 && next_free < 48 && candidate.anchors.len() < previous.anchors.len()
}

/// 限制外部覆盖窗口探测排除 Windows Shell 体验进程（参考 `TaskbarOverlayOwnerPolicy.cs`），
/// 防止点击开始菜单、控制中心或搜索浮层时误触发媒体栏避让或重建。
fn is_shell_menu_overlay_process(exe_name: &str) -> bool {
    let trimmed = exe_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let stem = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .strip_suffix(".exe")
        .or_else(|| {
            let last = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
            (last.len() > 4 && last[last.len() - 4..].eq_ignore_ascii_case(".exe"))
                .then_some(&last[..last.len() - 4])
        })
        .unwrap_or(trimmed);
    const SHELL_OWNERS: &[&str] = &[
        "explorer",
        "SearchUI",
        "SearchApp",
        "SearchHost",
        "ShellExperienceHost",
        "StartMenuExperienceHost",
        "ShellHost",
        "TextInputHost",
        "Widgets",
        "WidgetBoard",
        "LockApp",
        "PickerHost",
    ];
    SHELL_OWNERS
        .iter()
        .any(|owner| stem.eq_ignore_ascii_case(owner))
}

/// 几何过滤任务栏带状外部覆盖窗口（对齐 `TaskbarOverlayRangePolicy.cs`），
/// 防止高大的开始菜单/控制中心/通知中心即使无法读取进程名也被误算为任务栏障碍。
fn is_taskbar_band_overlay(window_rect: RECT, taskbar_rect: RECT, vertical: bool) -> bool {
    let (tb_main0, tb_main1, tb_cross0, tb_cross1) = if vertical {
        (
            taskbar_rect.top,
            taskbar_rect.bottom,
            taskbar_rect.left,
            taskbar_rect.right,
        )
    } else {
        (
            taskbar_rect.left,
            taskbar_rect.right,
            taskbar_rect.top,
            taskbar_rect.bottom,
        )
    };
    let tb_len = (tb_main1 - tb_main0).max(0);
    let tb_cross = (tb_cross1 - tb_cross0).max(0);
    if tb_len <= 0 || tb_cross <= 0 {
        return false;
    }
    let (w_main0, w_main1, w_cross0, w_cross1) = if vertical {
        (
            window_rect.top,
            window_rect.bottom,
            window_rect.left,
            window_rect.right,
        )
    } else {
        (
            window_rect.left,
            window_rect.right,
            window_rect.top,
            window_rect.bottom,
        )
    };
    let cross_overlap = w_cross1.min(tb_cross1) - w_cross0.max(tb_cross0);
    if f64::from(cross_overlap) < f64::from(tb_cross) * OVERLAY_MIN_CROSS_OVERLAP_RATIO {
        return false;
    }
    let w_cross_size = (w_cross1 - w_cross0).max(0);
    if f64::from(w_cross_size) > f64::from(tb_cross) * OVERLAY_MAX_CROSS_SIZE_RATIO {
        return false;
    }
    let main_overlap = (w_main1.min(tb_main1) - w_main0.max(tb_main0)).max(0);
    main_overlap > 0 && f64::from(main_overlap) <= f64::from(tb_len) * OVERLAY_FULL_SPAN_RATIO
}

#[derive(Default)]
struct OverlayTrack {
    stable: Option<Span>,
    pending_confirm: Option<(Span, u8)>,
    missing_since: Option<Instant>,
}

/// 外部覆盖窗占用防震荡器：8px 量化抖动抑制 + 2 次确认防闪现 + 1s 消失保持防乒乓。
#[derive(Default)]
struct OverlayStabilizer {
    by_taskbar: HashMap<u64, OverlayTrack>,
}

impl OverlayStabilizer {
    fn stabilize(&mut self, hwnd: u64, raw: Option<Span>, now: Instant) -> Option<Span> {
        let track = self.by_taskbar.entry(hwnd).or_default();
        if let Some(span) = raw {
            track.missing_since = None;
            let quantized = quantize_span(span);
            if let Some(stable) = track.stable {
                let jitter = (span.start - stable.start).abs() <= OVERLAY_QUANTIZE_PX
                    && (span.end - stable.end).abs() <= OVERLAY_QUANTIZE_PX;
                if jitter {
                    track.pending_confirm = None;
                    return Some(stable);
                }
            }
            if let Some((pending, count)) = track.pending_confirm {
                let same_pending = (quantized.start - pending.start).abs() <= OVERLAY_QUANTIZE_PX
                    && (quantized.end - pending.end).abs() <= OVERLAY_QUANTIZE_PX;
                if same_pending {
                    let next_count = count.saturating_add(1);
                    if next_count >= 2 {
                        track.stable = Some(quantized);
                        track.pending_confirm = None;
                        return Some(quantized);
                    }
                    track.pending_confirm = Some((pending, next_count));
                } else {
                    track.pending_confirm = Some((quantized, 1));
                }
            } else {
                track.pending_confirm = Some((quantized, 1));
            }
            track.stable
        } else {
            track.pending_confirm = None;
            if let Some(stable) = track.stable {
                let since = *track.missing_since.get_or_insert(now);
                if now.saturating_duration_since(since) < OVERLAY_HOLD_DURATION {
                    return Some(stable);
                }
                track.stable = None;
                track.missing_since = None;
            }
            None
        }
    }
}

fn control_margin_px(dpi: u32) -> i32 {
    (4.0 * f64::from(dpi.max(96)) / 96.0).round() as i32
}

fn union_span(existing: Option<Span>, next: Span) -> Span {
    match existing {
        Some(prev) => Span {
            start: prev.start.min(next.start),
            end: prev.end.max(next.end),
        },
        None => next,
    }
}

fn quantize_occupancy_span(span: Span, length_px: i32) -> Span {
    let limit = length_px.max(0);
    let start = span.start.clamp(0, limit);
    let end = span.end.clamp(0, limit);
    if end <= start {
        return Span { start, end };
    }
    let q = OCCUPANCY_QUANTIZE_PX;
    Span {
        start: ((start / q) * q).clamp(0, limit),
        end: ((end.saturating_add(q - 1) / q) * q).clamp(0, limit),
    }
}

fn finalize_occupied(raw: Vec<Span>, length_px: i32) -> Vec<Span> {
    let mut spans: Vec<Span> = raw
        .into_iter()
        .map(|span| quantize_occupancy_span(span, length_px))
        .filter(|span| !span.is_empty())
        .collect();
    spans.sort_by_key(|span| (span.start, span.end));
    let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(last) = merged.last_mut()
            && span.start <= last.end
        {
            last.end = last.end.max(span.end);
        } else {
            merged.push(span);
        }
    }
    merged
}

fn quantize_span(span: Span) -> Span {
    let q = OVERLAY_QUANTIZE_PX;
    let start = (span.start / q) * q;
    let end = ((span.end + q - 1) / q) * q;
    Span { start, end }
}

fn merge_external_overlay_span(spans: &[Span]) -> Option<Span> {
    if spans.is_empty() {
        return None;
    }
    let start = spans.iter().map(|s| s.start).min()?;
    let end = spans.iter().map(|s| s.end).max()?;
    (end > start).then_some(Span { start, end })
}

fn is_full_taskbar_overlay(span: Span, taskbar_length_px: i32) -> bool {
    if taskbar_length_px <= 0 {
        return true;
    }
    let len = (span.end - span.start).max(0);
    f64::from(len) >= f64::from(taskbar_length_px) * OVERLAY_FULL_SPAN_RATIO
}

pub struct Request {
    pub identity: Identity,
    pub at_ms: u64,
    pub rect: RECT,
}
pub struct Worker {
    pub requests: SyncSender<Request>,
    pub results: Receiver<Result<Probe, String>>,
}

pub fn worker() -> Worker {
    let (tx, rx) = mpsc::sync_channel::<Request>(1);
    let (done, results) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        // SAFETY: 本线程独占 COM apartment 和全部 UIA 接口，接口不跨线程。
        unsafe {
            let initialized = CoInitializeEx(None, COINIT_MULTITHREADED);
            let automation: Result<IUIAutomation, _> = initialized
                .ok()
                .and_then(|_| CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER));
            if let Ok(client) = &automation
                && let Ok(client2) = client.cast::<IUIAutomation2>()
            {
                let _ = client2.SetConnectionTimeout(800);
                let _ = client2.SetTransactionTimeout(800);
            }
            let cache_request = match &automation {
                Ok(client) => create_cache_request(client),
                Err(e) => Err(e.to_string()),
            };
            let mut cached_condition: Option<(u32, IUIAutomationCondition)> = None;
            let mut last_probe_at: HashMap<u64, Instant> = HashMap::new();
            let mut stabilizer = OverlayStabilizer::default();
            while let Ok(request) = rx.recv() {
                if let Some(prev) = last_probe_at.get(&request.identity.hwnd) {
                    let elapsed = prev.elapsed();
                    if elapsed < PROBE_WORKER_COOLDOWN {
                        std::thread::sleep(PROBE_WORKER_COOLDOWN - elapsed);
                    }
                }
                let hwnd_key = request.identity.hwnd;
                last_probe_at.insert(hwnd_key, Instant::now());
                let result = automation
                    .as_ref()
                    .map_err(|e| e.to_string())
                    .and_then(|client| {
                        inspect(
                            client,
                            cache_request.as_ref(),
                            &mut cached_condition,
                            request,
                            &mut stabilizer,
                        )
                    });
                if done.send(result).is_err() {
                    break;
                }
            }
            drop(cached_condition);
            drop(cache_request);
            drop(automation);
            if initialized.is_ok() {
                CoUninitialize();
            }
        }
    });
    Worker {
        requests: tx,
        results,
    }
}

fn intersect(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn overlay_hit(bounds: RECT, visible: Option<RECT>, taskbar: RECT) -> Option<(RECT, POINT)> {
    let rect = visible
        .filter(|r| r.left < r.right && r.top < r.bottom)
        .unwrap_or(bounds);
    intersect(rect, taskbar).then(|| {
        (
            rect,
            POINT {
                x: (rect.left.max(taskbar.left) + rect.right.min(taskbar.right)) / 2,
                y: (rect.top.max(taskbar.top) + rect.bottom.min(taskbar.bottom)) / 2,
            },
        )
    })
}

fn span(rect: RECT, request: &Request) -> Span {
    if request.identity.vertical {
        Span {
            start: rect.top - request.rect.top,
            end: rect.bottom - request.rect.top,
        }
    } else {
        Span {
            start: rect.left - request.rect.left,
            end: rect.right - request.rect.left,
        }
    }
}

unsafe fn create_cache_request(
    client: &IUIAutomation,
) -> Result<IUIAutomationCacheRequest, String> {
    // SAFETY: 调用方位于独占 COM MTA 线程，且 `client` 有效；仅缓存快照属性，不创建跨进程活代理。
    unsafe {
        let cache = client.CreateCacheRequest().map_err(|e| e.to_string())?;
        cache
            .SetAutomationElementMode(AutomationElementMode_None)
            .map_err(|e| e.to_string())?;
        for property in [
            UIA_ProcessIdPropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_AutomationIdPropertyId,
            UIA_ClassNamePropertyId,
            UIA_ControlTypePropertyId,
            UIA_IsOffscreenPropertyId,
        ] {
            cache.AddProperty(property).map_err(|e| e.to_string())?;
        }
        Ok(cache)
    }
}

unsafe fn build_taskbar_condition(
    client: &IUIAutomation,
    explorer_pid: u32,
) -> Result<IUIAutomationCondition, String> {
    // SAFETY: 调用方位于独占 COM MTA 线程，且 `client` 有效；收窄至 Explorer 进程可见核心控件。
    unsafe {
        let pid_cond = client
            .CreatePropertyCondition(UIA_ProcessIdPropertyId, &VARIANT::from(explorer_pid as i32))
            .map_err(|e| e.to_string())?;
        let onscreen_cond = client
            .CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))
            .map_err(|e| e.to_string())?;
        let control_types = [
            UIA_ButtonControlTypeId,
            UIA_SplitButtonControlTypeId,
            UIA_ListItemControlTypeId,
            UIA_MenuControlTypeId,
            UIA_MenuItemControlTypeId,
            UIA_PaneControlTypeId,
            UIA_GroupControlTypeId,
            UIA_ToolBarControlTypeId,
            UIA_CustomControlTypeId,
        ];
        let mut type_cond: Option<IUIAutomationCondition> = None;
        for control_type in control_types {
            let next = client
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(control_type.0))
                .map_err(|e| e.to_string())?;
            type_cond = Some(match type_cond {
                Some(acc) => client
                    .CreateOrCondition(&acc, &next)
                    .map_err(|e| e.to_string())?,
                None => next,
            });
        }
        let type_cond = type_cond.ok_or_else(|| "empty UIA control type filter".to_string())?;
        let onscreen_and_type = client
            .CreateAndCondition(&onscreen_cond, &type_cond)
            .map_err(|e| e.to_string())?;
        client
            .CreateAndCondition(&pid_cond, &onscreen_and_type)
            .map_err(|e| e.to_string())
    }
}

fn inspect(
    client: &IUIAutomation,
    cache_request: Result<&IUIAutomationCacheRequest, &String>,
    cached_condition: &mut Option<(u32, IUIAutomationCondition)>,
    request: Request,
    stabilizer: &mut OverlayStabilizer,
) -> Result<Probe, String> {
    // SAFETY: HWND 是当前代的只读探测令牌。所有返回矩形先与任务栏相交，再转换客户区主轴。
    unsafe {
        let cache = cache_request.map_err(Clone::clone)?;
        let hwnd = HWND(request.identity.hwnd as *mut _);
        if !IsWindow(Some(hwnd)).as_bool() {
            return Err("probe_err_hwnd_expired".into());
        }
        let mut explorer_pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut explorer_pid));
        if explorer_pid == 0 {
            return Err("probe_err_pid_zero".into());
        }
        if !matches!(cached_condition, Some((pid, _)) if *pid == explorer_pid) {
            let built = build_taskbar_condition(client, explorer_pid)?;
            *cached_condition = Some((explorer_pid, built));
        }
        let (_, condition) = cached_condition
            .as_ref()
            .ok_or_else(|| "probe_err_uia_condition".to_string())?;
        let root = client
            .ElementFromHandle(hwnd)
            .map_err(|_| "probe_err_uia_root".to_string())?;
        let elements = root
            .FindAllBuildCache(TreeScope_Descendants, condition, cache)
            .map_err(|_| "probe_err_uia_find".to_string())?;
        let count = elements
            .Length()
            .map_err(|_| "probe_err_uia_len".to_string())?;
        if count > 4096 {
            return Err("probe_err_uia_budget".into());
        }
        let mut occupied = Vec::new();
        let mut anchors = BTreeMap::new();
        let mut anchor_spans: BTreeMap<Anchor, Span> = BTreeMap::new();
        let margin = control_margin_px(request.identity.dpi);
        for n in 0..count {
            let Ok(element) = elements.GetElement(n) else {
                continue;
            };
            if element.CachedProcessId().ok() != Some(explorer_pid as i32)
                || element.CachedIsOffscreen().is_ok_and(|v| v.as_bool())
            {
                continue;
            }
            let Ok(rect) = element.CachedBoundingRectangle() else {
                continue;
            };
            let id = element
                .CachedAutomationId()
                .unwrap_or_default()
                .to_string()
                .to_ascii_lowercase();
            let class = element
                .CachedClassName()
                .unwrap_or_default()
                .to_string()
                .to_ascii_lowercase();
            let control = element.CachedControlType().unwrap_or_default();
            if is_menu_or_flyout_uia_element(control, &id, &class) {
                return Err(PROBE_ERR_MENU_ACTIVE.into());
            }
            if !is_useful_taskbar_cross_band(rect, request.rect, request.identity.vertical) {
                continue;
            }
            let axis = span(rect, &request);
            let anchor = if id.contains("start") || class == "start" {
                Some(Anchor::Start)
            } else if id.contains("widget") {
                Some(Anchor::Widgets)
            } else if id.contains("systemtray") || class.contains("traynotify") {
                Some(Anchor::Tray)
            } else if id.contains("tasklist") || class.contains("mstasklist") {
                Some(Anchor::Buttons)
            } else {
                None
            };
            if let Some(anchor) = anchor {
                let quantized = quantize_occupancy_span(axis, request.identity.length_px);
                if !quantized.is_empty() {
                    let merged = union_span(anchor_spans.get(&anchor).copied(), quantized);
                    anchor_spans.insert(anchor, merged);
                    anchors.insert(anchor, merged.start);
                }
            }
            let is_interactive = control == UIA_ButtonControlTypeId
                || control == UIA_SplitButtonControlTypeId
                || control == UIA_ListItemControlTypeId;
            let count_as_occupied = (is_interactive
                && is_useful_taskbar_element(
                    rect,
                    request.rect,
                    request.identity.vertical,
                    request.identity.dpi,
                ))
                || (matches!(anchor, Some(Anchor::Tray))
                    && axis.len() <= (request.identity.length_px / 2).max(1));
            if count_as_occupied {
                occupied.push(Span {
                    start: axis.start - margin,
                    end: axis.end + margin,
                });
            }
        }
        // Shell 通知区回退。不能以整个任务按钮容器代替真实按钮占用。
        if let Ok(tray) = FindWindowExW(Some(hwnd), None, windows::core::w!("TrayNotifyWnd"), None)
        {
            let mut rect = RECT::default();
            if GetWindowRect(tray, &mut rect).is_ok() {
                let axis = span(rect, &request);
                let quantized = quantize_occupancy_span(axis, request.identity.length_px);
                if !quantized.is_empty() {
                    let merged = union_span(anchor_spans.get(&Anchor::Tray).copied(), quantized);
                    anchor_spans.insert(Anchor::Tray, merged);
                    anchors.insert(Anchor::Tray, merged.start);
                    occupied.push(quantized);
                }
            }
        }
        // 只接纳位于任务栏上方、可见、非穿透、非 Shell 菜单进程、非整栏覆盖且中心点命中的外部窗口；
        // 若发现位于任务栏上方且紧贴任务栏的 Explorer/Shell 右键菜单或 XAML 弹出层，直接中止本次快照以保持稳定定位。
        let mut current = GetTopWindow(None).ok();
        let own_pid = windows::Win32::System::Threading::GetCurrentProcessId();
        let mut pid_exe_cache: HashMap<u32, Option<String>> = HashMap::new();
        let mut external_spans = Vec::new();
        let mut reached_taskbar = false;
        let mut class_buf = [0u16; 96];
        for _ in 0..4096 {
            let Some(window) = current else { break };
            if window == hwnd {
                reached_taskbar = true;
                break;
            }
            current = GetWindow(window, GW_HWNDNEXT).ok();
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            if pid == own_pid || !IsWindowVisible(window).as_bool() {
                continue;
            }
            // 跳过穿透覆盖层（如 TranslucentTB / 美化蒙层）与 cloaked 隐藏窗。
            let ex_style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
            if (ex_style & WS_EX_TRANSPARENT.0) != 0 {
                continue;
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                window,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                std::mem::size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                continue;
            }
            let is_shell_owner = pid == explorer_pid
                || pid_exe_cache
                    .entry(pid)
                    .or_insert_with(|| super::win32::process_exe_basename_lower(pid))
                    .as_deref()
                    .is_some_and(is_shell_menu_overlay_process);
            if is_shell_owner {
                let len = GetClassNameW(window, &mut class_buf);
                if len > 0 {
                    let cls = String::from_utf16_lossy(&class_buf[..len as usize]);
                    let mut popup_rect = RECT::default();
                    if GetWindowRect(window, &mut popup_rect).is_ok()
                        && is_active_taskbar_popup_window(
                            &cls,
                            popup_rect,
                            request.rect,
                            request.identity.vertical,
                        )
                    {
                        return Err(PROBE_ERR_MENU_ACTIVE.into());
                    }
                }
                continue;
            }
            let mut rect = RECT::default();
            if GetWindowRect(window, &mut rect).is_err() || !intersect(rect, request.rect) {
                continue;
            }
            // GetWindowRect 含不可见的调宽边缘，最大化窗口会因此误占整条任务栏。
            let mut visible = RECT::default();
            let frame = DwmGetWindowAttribute(
                window,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut visible).cast(),
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok()
            .then_some(visible);
            let Some((rect, point)) = overlay_hit(rect, frame, request.rect) else {
                continue;
            };
            if !is_taskbar_band_overlay(rect, request.rect, request.identity.vertical) {
                continue;
            }
            let candidate_span = span(rect, &request);
            if is_full_taskbar_overlay(candidate_span, request.identity.length_px) {
                continue;
            }
            let hit = WindowFromPoint(point);
            if hit == window || IsChild(window, hit).as_bool() {
                external_spans.push(candidate_span);
            }
        }
        if !reached_taskbar {
            return Err(PROBE_ERR_ZORDER_UNREACHED.into());
        }
        let raw_external = merge_external_overlay_span(&external_spans);
        if let Some(stable_span) =
            stabilizer.stabilize(request.identity.hwnd, raw_external, Instant::now())
        {
            occupied.push(stable_span);
        }
        let occupied = finalize_occupied(occupied, request.identity.length_px);
        if occupied.is_empty() {
            return Err("probe_err_empty_occ".into());
        }
        let mut taskbar_al = 0u32;
        let mut bytes = 4u32;
        let found = RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            windows::core::w!("TaskbarAl"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut taskbar_al as *mut u32).cast()),
            Some(&mut bytes),
        )
        .is_ok();
        let alignment = af_taskbar::alignment(
            found.then_some(taskbar_al),
            anchors.get(&Anchor::Start).copied(),
            request.identity.length_px,
        );
        Ok(Probe {
            alignment: Some(alignment),
            identity: request.identity,
            at_ms: request.at_ms,
            occupied,
            anchors,
            anchor_spans,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invisible_resize_border_does_not_cover_the_taskbar() {
        let taskbar = RECT {
            left: 0,
            top: 1020,
            right: 1920,
            bottom: 1080,
        };
        let bounds = RECT {
            left: -9,
            top: -9,
            right: 1929,
            bottom: 1029,
        };
        let visible = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1020,
        };
        assert!(overlay_hit(bounds, Some(visible), taskbar).is_none());
        assert!(overlay_hit(bounds, None, taskbar).is_some());
        let (_, point) = overlay_hit(
            bounds,
            Some(RECT {
                bottom: 1040,
                ..visible
            }),
            taskbar,
        )
        .unwrap();
        assert_eq!((point.x, point.y), (960, 1030));
    }

    #[test]
    fn overlay_stabilizer_filters_popups_jitter_and_flicker() {
        let mut stab = OverlayStabilizer::default();
        let t0 = Instant::now();
        let span_a = Span {
            start: 101,
            end: 299,
        };

        // 单帧闪现弹窗不应立即写入稳定占用。
        assert_eq!(stab.stabilize(1, Some(span_a), t0), None);
        // 消失后清零候选。
        assert_eq!(
            stab.stabilize(1, None, t0 + Duration::from_millis(50)),
            None
        );

        // 连续两次一致观测确认接纳并按 8px 量化。
        assert_eq!(
            stab.stabilize(1, Some(span_a), t0 + Duration::from_millis(100)),
            None
        );
        let confirmed = stab
            .stabilize(1, Some(span_a), t0 + Duration::from_millis(400))
            .expect("confirmed span");
        assert_eq!(confirmed, quantize_span(span_a));

        // ≤ 8px 抖动维持原稳定区间。
        let jittered = Span {
            start: confirmed.start + 4,
            end: confirmed.end - 4,
        };
        assert_eq!(
            stab.stabilize(1, Some(jittered), t0 + Duration::from_millis(700)),
            Some(confirmed)
        );

        // 短暂消失在 1000ms 内保持，超过 1000ms 后释放。
        let t_gone = t0 + Duration::from_millis(1000);
        assert_eq!(stab.stabilize(1, None, t_gone), Some(confirmed));
        assert_eq!(
            stab.stabilize(1, None, t_gone + Duration::from_millis(900)),
            Some(confirmed)
        );
        assert_eq!(
            stab.stabilize(1, None, t_gone + Duration::from_millis(1050)),
            None
        );
    }

    #[test]
    fn full_taskbar_overlay_detection_ignores_background_spanning_bars() {
        assert!(is_full_taskbar_overlay(
            Span {
                start: 0,
                end: 1920
            },
            1920
        ));
        assert!(is_full_taskbar_overlay(
            Span {
                start: 50,
                end: 1850
            },
            1920
        ));
        assert!(!is_full_taskbar_overlay(
            Span {
                start: 200,
                end: 560
            },
            1920
        ));
    }

    #[test]
    fn control_margin_scales_with_dpi() {
        assert_eq!(control_margin_px(72), 4);
        assert_eq!(control_margin_px(96), 4);
        assert_eq!(control_margin_px(144), 6);
        assert_eq!(control_margin_px(192), 8);
    }

    #[test]
    fn quantize_occupancy_span_aligns_outward_and_clamps() {
        assert_eq!(
            quantize_occupancy_span(
                Span {
                    start: 101,
                    end: 119
                },
                1920
            ),
            Span {
                start: 100,
                end: 120
            }
        );
        assert_eq!(
            quantize_occupancy_span(
                Span {
                    start: -5,
                    end: 1925
                },
                1920
            ),
            Span {
                start: 0,
                end: 1920
            }
        );
        assert_eq!(
            quantize_occupancy_span(
                Span {
                    start: 1800,
                    end: 1919
                },
                1919
            ),
            Span {
                start: 1800,
                end: 1919
            }
        );
        assert_eq!(
            quantize_occupancy_span(Span { start: 50, end: 50 }, 1920),
            Span { start: 50, end: 50 }
        );
        assert_eq!(
            quantize_occupancy_span(Span { start: 60, end: 50 }, 1920),
            Span { start: 60, end: 50 }
        );
        assert_eq!(
            quantize_occupancy_span(
                Span {
                    start: 100,
                    end: 200
                },
                0
            ),
            Span { start: 0, end: 0 }
        );
    }

    #[test]
    fn finalize_occupied_absorbs_clock_jitter_reorders_and_merges() {
        let jitter_a = finalize_occupied(
            vec![Span {
                start: 1800,
                end: 1919,
            }],
            1920,
        );
        let jitter_b = finalize_occupied(
            vec![Span {
                start: 1800,
                end: 1920,
            }],
            1920,
        );
        assert_eq!(jitter_a, jitter_b);
        assert_eq!(
            jitter_a,
            vec![Span {
                start: 1800,
                end: 1920,
            }]
        );

        let merged = finalize_occupied(
            vec![
                Span {
                    start: 118,
                    end: 140,
                },
                Span { start: 60, end: 60 },
                Span {
                    start: 100,
                    end: 120,
                },
                Span {
                    start: 140,
                    end: 150,
                },
            ],
            1920,
        );
        assert_eq!(
            merged,
            vec![Span {
                start: 100,
                end: 150,
            }]
        );
        assert_eq!(
            finalize_occupied(
                vec![
                    Span {
                        start: 100,
                        end: 120,
                    },
                    Span {
                        start: 118,
                        end: 140,
                    },
                ],
                1920
            ),
            vec![Span {
                start: 100,
                end: 140,
            }]
        );
    }

    #[test]
    fn shell_menu_overlay_process_excludes_windows_shell_hosts_and_allows_regular_apps() {
        for name in [
            "explorer",
            "explorer.exe",
            "SearchUI",
            "searchui.exe",
            "SearchApp.exe",
            "SearchHost.EXE",
            "ShellExperienceHost.exe",
            "StartMenuExperienceHost.exe",
            "ShellHost.exe",
            "TextInputHost.exe",
            "Widgets.exe",
        ] {
            assert!(
                is_shell_menu_overlay_process(name),
                "expected shell process {name} to be excluded"
            );
        }
        for regular in [
            "",
            "chrome.exe",
            "obs64.exe",
            "ShareX.exe",
            "my-searchhost.exe",
            "translucenttb.exe",
        ] {
            assert!(
                !is_shell_menu_overlay_process(regular),
                "expected regular app {regular} not to be excluded"
            );
        }
    }

    #[test]
    fn taskbar_band_overlay_rejects_tall_flyouts_and_accepts_compact_overlays() {
        let taskbar = RECT {
            left: 0,
            top: 1032,
            right: 1920,
            bottom: 1080,
        };
        // 高大的开始菜单 / 控制中心超过 6x 任务栏高度，不得算作任务栏带状障碍。
        let start_menu = RECT {
            left: 640,
            top: 300,
            right: 1280,
            bottom: 1036,
        };
        assert!(!is_taskbar_band_overlay(start_menu, taskbar, false));

        // 控制中心浮层高 600px，同时交叉重叠不足，必须忽略。
        let control_center = RECT {
            left: 1520,
            top: 480,
            right: 1908,
            bottom: 1020,
        };
        assert!(!is_taskbar_band_overlay(control_center, taskbar, false));

        // 覆盖超过 55% 宽度的长条背景窗口不得吞噬整条任务栏。
        let wide_strip = RECT {
            left: 100,
            top: 1032,
            right: 1600,
            bottom: 1080,
        };
        assert!(!is_taskbar_band_overlay(wide_strip, taskbar, false));

        // 紧凑型任务栏高度外部挂件（如天气/网速条）仍正常避让。
        let widget = RECT {
            left: 20,
            top: 1034,
            right: 180,
            bottom: 1078,
        };
        assert!(is_taskbar_band_overlay(widget, taskbar, false));
    }

    #[test]
    fn uia_menu_and_flyout_elements_are_rejected_as_menu_active() {
        assert!(is_menu_or_flyout_uia_element(
            UIA_MenuItemControlTypeId,
            "taskbarsettings",
            "menuflyoutitem"
        ));
        assert!(is_menu_or_flyout_uia_element(
            UIA_MenuControlTypeId,
            "",
            "popup"
        ));
        assert!(is_menu_or_flyout_uia_element(
            UIA_PaneControlTypeId,
            "lightdismisslayer",
            "border"
        ));
        assert!(is_menu_or_flyout_uia_element(
            UIA_CustomControlTypeId,
            "",
            "taskbarextendeduiflyout"
        ));
        assert!(!is_menu_or_flyout_uia_element(
            UIA_ButtonControlTypeId,
            "startbutton",
            "togglebutton"
        ));
        assert!(!is_menu_or_flyout_uia_element(
            UIA_PaneControlTypeId,
            "systemtrayicon",
            "traynotifywnd"
        ));
    }

    #[test]
    fn useful_taskbar_element_filters_size_bounds_and_cross_axis_grazing() {
        let taskbar = RECT {
            left: 0,
            top: 1392,
            right: 2560,
            bottom: 1440,
        };
        // 正常任务栏按钮（40x40）通过。
        assert!(is_useful_taskbar_element(
            RECT {
                left: 900,
                top: 1396,
                right: 940,
                bottom: 1436,
            },
            taskbar,
            false,
            96,
        ));
        // 过窄元素（< 8px 分隔线）过滤。
        assert!(!is_useful_taskbar_element(
            RECT {
                left: 900,
                top: 1396,
                right: 904,
                bottom: 1436,
            },
            taskbar,
            false,
            96,
        ));
        // 过宽元素（> 260px @ 96 DPI，如容器/全栏遮罩）过滤。
        assert!(!is_useful_taskbar_element(
            RECT {
                left: 0,
                top: 1392,
                right: 600,
                bottom: 1440,
            },
            taskbar,
            false,
            96,
        ));
        // 任务栏上方右键菜单仅 2px 擦边相交，且高度 180px (> 2.5x 任务栏高)，必须过滤。
        assert!(!is_useful_taskbar_element(
            RECT {
                left: 400,
                top: 1214,
                right: 580,
                bottom: 1394,
            },
            taskbar,
            false,
            96,
        ));
        // 150% DPI 下 220 DIP 搜索框（330px <= 390px）仍正常接纳。
        assert!(is_useful_taskbar_element(
            RECT {
                left: 960,
                top: 1396,
                right: 1290,
                bottom: 1436,
            },
            taskbar,
            false,
            144,
        ));
    }

    #[test]
    fn active_taskbar_popup_window_detects_context_menu_and_ignores_distant_windows() {
        let taskbar = RECT {
            left: 0,
            top: 1392,
            right: 2560,
            bottom: 1440,
        };
        // 紧贴任务栏上方弹出的右键菜单（TaskbarExtendedUIFlyout / Xaml_WindowedPopupClass / #32768）
        let menu_rect = RECT {
            left: 300,
            top: 1280,
            right: 520,
            bottom: 1388,
        };
        assert!(is_active_taskbar_popup_window(
            "TaskbarExtendedUIFlyout",
            menu_rect,
            taskbar,
            false
        ));
        assert!(is_active_taskbar_popup_window(
            "Xaml_WindowedPopupClass",
            menu_rect,
            taskbar,
            false
        ));
        assert!(is_active_taskbar_popup_window(
            "#32768", menu_rect, taskbar, false
        ));

        // 1x1 隐藏占位窗或远离任务栏的弹窗不应误判。
        assert!(!is_active_taskbar_popup_window(
            "Xaml_WindowedPopupClass",
            RECT {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            },
            taskbar,
            false
        ));
        assert!(!is_active_taskbar_popup_window(
            "Xaml_WindowedPopupClass",
            RECT {
                left: 200,
                top: 200,
                right: 500,
                bottom: 600,
            },
            taskbar,
            false
        ));
        assert!(!is_active_taskbar_popup_window(
            "ThumbnailDeviceHelperWnd",
            menu_rect,
            taskbar,
            false
        ));
    }

    #[test]
    fn preserve_stable_probe_keeps_previous_anchors_when_menu_degrades_snapshot() {
        let id = Identity {
            hwnd: 1,
            generation: 1,
            dpi: 96,
            length_px: 2560,
            thickness_px: 48,
            vertical: false,
        };
        let stable = Probe {
            identity: id.clone(),
            at_ms: 1000,
            occupied: vec![
                Span { start: 0, end: 180 },
                Span {
                    start: 900,
                    end: 1600,
                },
                Span {
                    start: 2300,
                    end: 2560,
                },
            ],
            anchors: BTreeMap::from([
                (Anchor::Widgets, 0),
                (Anchor::Start, 900),
                (Anchor::Buttons, 948),
                (Anchor::Tray, 2300),
            ]),
            anchor_spans: BTreeMap::new(),
            alignment: Some(af_taskbar::Alignment::Centered),
        };
        // 右键菜单弹出导致只剩 TrayNotifyWnd 回退、Start 与 Buttons 全失：必须保留旧快照。
        let degraded = Probe {
            identity: id.clone(),
            at_ms: 1200,
            occupied: vec![Span {
                start: 2300,
                end: 2560,
            }],
            anchors: BTreeMap::from([(Anchor::Tray, 2300)]),
            anchor_spans: BTreeMap::new(),
            alignment: Some(af_taskbar::Alignment::Centered),
        };
        assert!(should_preserve_stable_probe(&stable, &degraded));

        // 正常关闭全部窗口时 Start 仍在，应正常接纳新快照。
        let all_apps_closed = Probe {
            identity: id,
            at_ms: 1300,
            occupied: vec![
                Span { start: 0, end: 180 },
                Span {
                    start: 1240,
                    end: 1320,
                },
                Span {
                    start: 2300,
                    end: 2560,
                },
            ],
            anchors: BTreeMap::from([
                (Anchor::Widgets, 0),
                (Anchor::Start, 1240),
                (Anchor::Tray, 2300),
            ]),
            anchor_spans: BTreeMap::new(),
            alignment: Some(af_taskbar::Alignment::Centered),
        };
        assert!(!should_preserve_stable_probe(&stable, &all_apps_closed));
    }
}
