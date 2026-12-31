//! 桌面卡片 Z 序守护与 `Win+D` 免疫模块。
//!
//! 仅通过 `windows::Win32` 查询顶层窗口 Z 序并按需调用 `ShowWindow(SW_SHOWNOACTIVATE)` /
//! `SetWindowPos(...)` 维持受管桌面卡片层级，不创建窗口、不介入绘制或材质管线。

use std::{collections::HashMap, ffi::c_void};

use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GDI_REGION_TYPE, GetWindowRgnBox},
    System::Threading::GetCurrentProcessId,
    UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GW_HWNDPREV, GWL_EXSTYLE, GetClassNameW, GetTopWindow, GetWindow,
        GetWindowLongPtrW, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic,
        IsWindow, IsWindowVisible, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SetWindowPos, ShowWindow, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    },
};

use crate::native::{backdrop, desktop_card::PixelRect, win32};

const MAX_ZORDER_SCAN: usize = 512;

/// 受管桌面卡片的 Z 序守护输入描述。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) struct ManagedDesktopCard {
    pub hwnd: HWND,
    pub pinned: bool,
    pub fullscreen_occluded: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ZOrderWindowSnapshot {
    hwnd: isize,
    visible: bool,
    iconic: bool,
    cloaked: bool,
    is_tool_window: bool,
    is_topmost: bool,
    is_desktop: bool,
    is_taskbar: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ZOrderInsertAfter {
    Topmost,
    Notopmost,
    After(isize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CardZOrderAction {
    hwnd: isize,
    restore_show: bool,
    clear_topmost_first: bool,
    insert_after: ZOrderInsertAfter,
}

fn eq_ascii_utf16(units: &[u16], ascii: &[u8]) -> bool {
    units.len() == ascii.len()
        && units
            .iter()
            .zip(ascii.iter())
            .all(|(&unit, &byte)| unit == u16::from(byte))
}

fn is_desktop_class_utf16(units: &[u16]) -> bool {
    eq_ascii_utf16(units, b"Progman") || eq_ascii_utf16(units, b"WorkerW")
}

fn is_taskbar_class_utf16(units: &[u16]) -> bool {
    eq_ascii_utf16(units, b"Shell_TrayWnd") || eq_ascii_utf16(units, b"Shell_SecondaryTrayWnd")
}

/// 扫描顶层到底层窗口快照（上限 512），判定桌面层是否处于普通应用之上，
/// 以及最底层普通应用窗口句柄与受管卡片当前扫描次序。
fn analyze_desktop_zorder(
    managed_hwnds: &[isize],
    windows: &[ZOrderWindowSnapshot],
) -> (bool, Option<isize>, HashMap<isize, usize>) {
    let mut desktop_is_above_applications = false;
    let mut seen_application = false;
    let mut lowest_application = None;
    let mut order = HashMap::with_capacity(managed_hwnds.len());

    for (inspected, win) in windows.iter().take(MAX_ZORDER_SCAN).enumerate() {
        if managed_hwnds.contains(&win.hwnd) {
            order.insert(win.hwnd, inspected);
            continue;
        }
        if !win.visible || win.iconic || win.cloaked {
            continue;
        }
        if win.is_desktop {
            desktop_is_above_applications = !seen_application;
            break;
        }
        if win.is_taskbar || win.is_tool_window {
            continue;
        }
        seen_application = true;
        lowest_application = Some(win.hwnd);
    }

    (desktop_is_above_applications, lowest_application, order)
}

/// 为单张受管卡片规划 Z 序修正动作；稳态时返回 `None` 以避免冗余 `SetWindowPos`。
fn plan_card_zorder(
    card: &ManagedDesktopCard,
    desktop_is_above_applications: bool,
    lowest_application: Option<isize>,
    card_snap: Option<&ZOrderWindowSnapshot>,
    prev_window_is_non_topmost_unmanaged: bool,
    last_after: Option<ZOrderInsertAfter>,
) -> Option<CardZOrderAction> {
    let hwnd = card.hwnd.0 as isize;
    let restore_show = card_snap.is_some_and(|s| !s.visible || s.iconic);

    if card.pinned {
        let already_topmost = card_snap.is_some_and(|s| s.is_topmost);
        if !restore_show && already_topmost && last_after == Some(ZOrderInsertAfter::Topmost) {
            return None;
        }
        return Some(CardZOrderAction {
            hwnd,
            restore_show,
            clear_topmost_first: false,
            insert_after: ZOrderInsertAfter::Topmost,
        });
    }

    if card.fullscreen_occluded {
        return None;
    }

    let wants_topmost = desktop_is_above_applications;
    let insert_after = if wants_topmost {
        ZOrderInsertAfter::Topmost
    } else {
        match lowest_application {
            Some(app_hwnd) => ZOrderInsertAfter::After(app_hwnd),
            None => ZOrderInsertAfter::Notopmost,
        }
    };
    let clear_topmost_first = !wants_topmost && card_snap.is_some_and(|s| s.is_topmost);
    let needs_desktop_raise = desktop_is_above_applications && prev_window_is_non_topmost_unmanaged;

    if restore_show
        || clear_topmost_first
        || last_after != Some(insert_after)
        || needs_desktop_raise
    {
        Some(CardZOrderAction {
            hwnd,
            restore_show,
            clear_topmost_first,
            insert_after,
        })
    } else {
        None
    }
}

/// 桌面卡片 `Win+D` 免疫与 Z 序稳态守护器。
#[allow(dead_code)]
#[derive(Default)]
pub(in crate::native) struct DesktopCardZOrderGuard {
    last_after: HashMap<isize, ZOrderInsertAfter>,
}

#[allow(dead_code)]
impl DesktopCardZOrderGuard {
    pub(in crate::native) fn new() -> Self {
        Self::default()
    }

    pub(in crate::native) fn refresh(&mut self, cards: &[ManagedDesktopCard]) {
        if cards.is_empty() {
            self.last_after.clear();
            return;
        }

        let managed_hwnds: Vec<isize> = cards
            .iter()
            .filter(|c| !c.hwnd.is_invalid())
            .map(|c| c.hwnd.0 as isize)
            .collect();
        if managed_hwnds.is_empty() {
            self.last_after.clear();
            return;
        }
        self.last_after
            .retain(|hwnd, _| managed_hwnds.contains(hwnd));

        let mut snapshots = Vec::with_capacity(64);
        // SAFETY: 只读遍历顶层窗口链，不持有或修改外部窗口生命周期。
        unsafe {
            let mut current = GetTopWindow(None).ok();
            for _ in 0..MAX_ZORDER_SCAN {
                let Some(win) = current else {
                    break;
                };
                if win.is_invalid() {
                    break;
                }
                current = GetWindow(win, GW_HWNDNEXT).ok();
                let raw = win.0 as isize;
                let is_managed = managed_hwnds.contains(&raw);
                let snap = snapshot_window(win, is_managed);
                let hit_desktop =
                    !is_managed && snap.visible && !snap.iconic && !snap.cloaked && snap.is_desktop;
                snapshots.push(snap);
                if hit_desktop {
                    break;
                }
            }
        }

        let (desktop_is_above_applications, lowest_application, _order) =
            analyze_desktop_zorder(&managed_hwnds, &snapshots);

        let flags = SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        for card in cards {
            if card.hwnd.is_invalid() {
                continue;
            }
            let raw_hwnd = card.hwnd.0 as isize;
            let card_snap = snapshots
                .iter()
                .find(|s| s.hwnd == raw_hwnd)
                .copied()
                .unwrap_or_else(|| {
                    // SAFETY: 对未落在前 512 扫描窗内的受管卡片单独只读查询其可见性与置顶态。
                    unsafe { snapshot_window(card.hwnd, true) }
                });
            let prev_bumped =
                if !card.pinned && !card.fullscreen_occluded && desktop_is_above_applications {
                    // SAFETY: 只读查询当前受管卡片紧邻前驱窗口的可见性与置顶标志。
                    unsafe { prev_window_is_non_topmost_unmanaged(card.hwnd, &managed_hwnds) }
                } else {
                    false
                };

            let Some(action) = plan_card_zorder(
                card,
                desktop_is_above_applications,
                lowest_application,
                Some(&card_snap),
                prev_bumped,
                self.last_after.get(&raw_hwnd).copied(),
            ) else {
                continue;
            };

            // SAFETY: 仅恢复与调整本宿主受管桌面卡片的 Z 序，不抢焦点且不改变几何尺寸。
            let applied_after = unsafe {
                let target_hwnd = HWND(action.hwnd as *mut c_void);
                if action.restore_show {
                    let _ = ShowWindow(target_hwnd, SW_SHOWNOACTIVATE);
                }
                if action.clear_topmost_first {
                    let _ = SetWindowPos(target_hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
                }
                match action.insert_after {
                    ZOrderInsertAfter::Topmost => {
                        SetWindowPos(target_hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags)
                            .is_ok()
                            .then_some(ZOrderInsertAfter::Topmost)
                    }
                    ZOrderInsertAfter::Notopmost => {
                        SetWindowPos(target_hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags)
                            .is_ok()
                            .then_some(ZOrderInsertAfter::Notopmost)
                    }
                    ZOrderInsertAfter::After(after_raw) => {
                        let after_hwnd = HWND(after_raw as *mut c_void);
                        if SetWindowPos(target_hwnd, Some(after_hwnd), 0, 0, 0, 0, flags).is_ok() {
                            Some(ZOrderInsertAfter::After(after_raw))
                        } else if SetWindowPos(target_hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags)
                            .is_ok()
                        {
                            Some(ZOrderInsertAfter::Notopmost)
                        } else {
                            None
                        }
                    }
                }
            };
            if let Some(applied) = applied_after {
                self.last_after.insert(raw_hwnd, applied);
            }
        }
    }
}

unsafe fn snapshot_window(hwnd: HWND, is_managed: bool) -> ZOrderWindowSnapshot {
    // SAFETY: 仅只读查询目标窗口可见性、最小化状态、扩展样式、DWM 隐藏态与类名。
    unsafe {
        let visible = IsWindowVisible(hwnd).as_bool();
        let iconic = IsIconic(hwnd).as_bool();
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let is_topmost = (ex_style & WS_EX_TOPMOST.0) != 0;
        let is_tool_window = (ex_style & WS_EX_TOOLWINDOW.0) != 0;

        if is_managed || !visible || iconic {
            return ZOrderWindowSnapshot {
                hwnd: hwnd.0 as isize,
                visible,
                iconic,
                cloaked: false,
                is_tool_window,
                is_topmost,
                is_desktop: false,
                is_taskbar: false,
            };
        }

        let cloaked = crate::native::win32::is_window_cloaked(hwnd);
        if cloaked {
            return ZOrderWindowSnapshot {
                hwnd: hwnd.0 as isize,
                visible,
                iconic,
                cloaked: true,
                is_tool_window,
                is_topmost,
                is_desktop: false,
                is_taskbar: false,
            };
        }

        let mut class_buf = [0_u16; 64];
        let len = GetClassNameW(hwnd, &mut class_buf);
        let units = if len > 0 {
            &class_buf[..(len as usize).min(class_buf.len())]
        } else {
            &[]
        };

        ZOrderWindowSnapshot {
            hwnd: hwnd.0 as isize,
            visible,
            iconic,
            cloaked: false,
            is_tool_window,
            is_topmost,
            is_desktop: is_desktop_class_utf16(units),
            is_taskbar: is_taskbar_class_utf16(units),
        }
    }
}

unsafe fn prev_window_is_non_topmost_unmanaged(hwnd: HWND, managed_hwnds: &[isize]) -> bool {
    // SAFETY: 只读查询紧邻前驱窗口句柄及其可见性、置顶扩展样式。
    unsafe {
        let Ok(prev) = GetWindow(hwnd, GW_HWNDPREV) else {
            return false;
        };
        if prev.is_invalid() || managed_hwnds.contains(&(prev.0 as isize)) {
            return false;
        }
        if !IsWindowVisible(prev).as_bool() {
            return false;
        }
        let ex_style = GetWindowLongPtrW(prev, GWL_EXSTYLE) as u32;
        (ex_style & WS_EX_TOPMOST.0) == 0
    }
}

/// 判定 `target` 是否被 `occluders` 的并集 100% 覆盖（支持多窗拼接/重叠共同覆盖）。
#[allow(dead_code)]
pub(in crate::native) fn is_rect_fully_covered(target: PixelRect, occluders: &[PixelRect]) -> bool {
    if target.right <= target.left || target.bottom <= target.top {
        return false;
    }

    let mut clipped = Vec::with_capacity(occluders.len());
    for &o in occluders {
        let cl = o.left.max(target.left);
        let ct = o.top.max(target.top);
        let cr = o.right.min(target.right);
        let cb = o.bottom.min(target.bottom);
        if cl >= cr || ct >= cb {
            continue;
        }
        let rect = PixelRect {
            left: cl,
            top: ct,
            right: cr,
            bottom: cb,
        };
        if rect == target {
            return true;
        }
        clipped.push(rect);
    }

    if clipped.is_empty() {
        return false;
    }

    let mut ys = Vec::with_capacity(clipped.len() * 2 + 2);
    ys.push(target.top);
    ys.push(target.bottom);
    for r in &clipped {
        ys.push(r.top);
        ys.push(r.bottom);
    }
    ys.sort_unstable();
    ys.dedup();

    let mut intervals = Vec::with_capacity(clipped.len());
    for strip in ys.windows(2) {
        let y0 = strip[0];
        let y1 = strip[1];
        intervals.clear();
        for r in &clipped {
            if r.top <= y0 && r.bottom >= y1 {
                intervals.push((r.left, r.right));
            }
        }
        if intervals.is_empty() {
            return false;
        }
        intervals.sort_unstable_by_key(|&(l, _)| l);
        let mut covered_x = target.left;
        for &(l, r) in &intervals {
            if l > covered_x {
                return false;
            }
            covered_x = covered_x.max(r);
            if covered_x >= target.right {
                break;
            }
        }
        if covered_x < target.right {
            return false;
        }
    }

    true
}

/// 参与不透明全遮挡判定的候选窗口保守属性快照。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) struct OpaqueWindowAttrs {
    pub visible: bool,
    pub iconic: bool,
    pub cloaked: bool,
    pub own_process: bool,
    pub shell_overlay: bool,
    pub ex_style: u32,
    pub dwm_backdrop_is_acrylic: bool,
    pub has_custom_region: bool,
}

/// 仅当窗口满足全部保守不透明条件时才允许其计入遮挡并集，避免透明/玻璃/异形窗误停绘。
#[allow(dead_code)]
pub(in crate::native) fn is_opaque_occluder(attrs: OpaqueWindowAttrs) -> bool {
    const NON_OPAQUE_EX_STYLE: u32 =
        WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0 | WS_EX_NOREDIRECTIONBITMAP.0;
    attrs.visible
        && !attrs.iconic
        && !attrs.cloaked
        && !attrs.own_process
        && !attrs.shell_overlay
        && !attrs.dwm_backdrop_is_acrylic
        && !attrs.has_custom_region
        && (attrs.ex_style & NON_OPAQUE_EX_STYLE) == 0
}

/// 从非置顶桌面卡片 HWND 沿 Z 序向上遍历不透明普通窗口，判定卡片是否被 100% 遮挡。
/// 保守忽略透明/分层/DComp/Acrylic 玻璃窗与自定义异形区域窗口，避免误停绘。
#[allow(dead_code)]
pub(in crate::native) fn is_card_fully_occluded_by_opaque_windows(card_hwnd: HWND) -> bool {
    if card_hwnd.is_invalid() {
        return false;
    }

    // SAFETY: 只读查询受管卡片及 Z 序上方窗口的可见性、边界、扩展样式、DWM 属性、区域与进程身份。
    unsafe {
        if !IsWindow(Some(card_hwnd)).as_bool()
            || !IsWindowVisible(card_hwnd).as_bool()
            || IsIconic(card_hwnd).as_bool()
        {
            return false;
        }
        let Some(card_rect) = win32::window_visible_rect(card_hwnd).map(PixelRect::from) else {
            return false;
        };
        if card_rect.right <= card_rect.left || card_rect.bottom <= card_rect.top {
            return false;
        }

        let current_pid = GetCurrentProcessId();
        let mut occluders = Vec::new();
        let mut cur = GetWindow(card_hwnd, GW_HWNDPREV).ok();
        for _ in 0..MAX_ZORDER_SCAN {
            let Some(win) = cur else {
                break;
            };
            if win.is_invalid() || win == card_hwnd {
                break;
            }
            cur = GetWindow(win, GW_HWNDPREV).ok();

            let visible = IsWindowVisible(win).as_bool();
            let iconic = IsIconic(win).as_bool();
            if !visible || iconic {
                continue;
            }
            let ex_style = GetWindowLongPtrW(win, GWL_EXSTYLE) as u32;
            if (ex_style & (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0 | WS_EX_NOREDIRECTIONBITMAP.0))
                != 0
            {
                continue;
            }
            let mut pid = 0_u32;
            GetWindowThreadProcessId(win, Some(&mut pid));
            let own_process = pid == current_pid;
            if own_process {
                continue;
            }
            let cloaked = win32::is_window_cloaked(win);
            if cloaked {
                continue;
            }
            let Some(win_rect) = win32::window_visible_rect(win).map(PixelRect::from) else {
                continue;
            };
            if win_rect.right <= card_rect.left
                || win_rect.left >= card_rect.right
                || win_rect.bottom <= card_rect.top
                || win_rect.top >= card_rect.bottom
            {
                continue;
            }

            let dwm_backdrop_is_acrylic = backdrop::is_window_acrylic_backdrop(win);

            let mut rgn_box = RECT::default();
            let rgn_type = GetWindowRgnBox(win, &mut rgn_box);
            let has_custom_region = rgn_type != GDI_REGION_TYPE(0);

            let shell_overlay = win32::is_shell_overlay_window(win);
            if !is_opaque_occluder(OpaqueWindowAttrs {
                visible,
                iconic,
                cloaked,
                own_process,
                shell_overlay,
                ex_style,
                dwm_backdrop_is_acrylic,
                has_custom_region,
            }) {
                continue;
            }

            if win_rect.left <= card_rect.left
                && win_rect.top <= card_rect.top
                && win_rect.right >= card_rect.right
                && win_rect.bottom >= card_rect.bottom
            {
                return true;
            }
            occluders.push(win_rect);
        }

        is_rect_fully_covered(card_rect, &occluders)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_hwnd(raw: isize) -> HWND {
        HWND(raw as *mut c_void)
    }

    fn snap(hwnd: isize) -> ZOrderWindowSnapshot {
        ZOrderWindowSnapshot {
            hwnd,
            visible: true,
            iconic: false,
            cloaked: false,
            is_tool_window: false,
            is_topmost: false,
            is_desktop: false,
            is_taskbar: false,
        }
    }

    fn desktop_snap(hwnd: isize) -> ZOrderWindowSnapshot {
        ZOrderWindowSnapshot {
            is_desktop: true,
            ..snap(hwnd)
        }
    }

    fn taskbar_snap(hwnd: isize) -> ZOrderWindowSnapshot {
        ZOrderWindowSnapshot {
            is_taskbar: true,
            ..snap(hwnd)
        }
    }

    #[test]
    fn win_d_desktop_above_apps_raises_unpinned_card_and_restores_hidden() {
        let card_hwnd = 0x1001;
        let windows = [
            taskbar_snap(0x10),
            ZOrderWindowSnapshot {
                is_tool_window: true,
                ..snap(0x11)
            },
            ZOrderWindowSnapshot {
                cloaked: true,
                ..snap(0x12)
            },
            desktop_snap(0x20),
            snap(0x30),
        ];
        let (desktop_above, lowest_app, order) = analyze_desktop_zorder(&[card_hwnd], &windows);
        assert!(desktop_above);
        assert_eq!(lowest_app, None);
        assert!(order.is_empty());

        let card = ManagedDesktopCard {
            hwnd: fake_hwnd(card_hwnd),
            pinned: false,
            fullscreen_occluded: false,
        };
        let hidden_card_snap = ZOrderWindowSnapshot {
            visible: false,
            iconic: false,
            ..snap(card_hwnd)
        };
        let action = plan_card_zorder(
            &card,
            desktop_above,
            lowest_app,
            Some(&hidden_card_snap),
            false,
            Some(ZOrderInsertAfter::Notopmost),
        );
        assert_eq!(
            action,
            Some(CardZOrderAction {
                hwnd: card_hwnd,
                restore_show: true,
                clear_topmost_first: false,
                insert_after: ZOrderInsertAfter::Topmost,
            })
        );
    }

    #[test]
    fn normal_app_foreground_clears_topmost_and_inserts_after_lowest_app() {
        let card_hwnd = 0x1002;
        let windows = [
            ZOrderWindowSnapshot {
                is_topmost: true,
                ..snap(card_hwnd)
            },
            snap(0x2001),
            ZOrderWindowSnapshot {
                iconic: true,
                ..snap(0x2002)
            },
            snap(0x2003),
            desktop_snap(0x20),
        ];
        let (desktop_above, lowest_app, order) = analyze_desktop_zorder(&[card_hwnd], &windows);
        assert!(!desktop_above);
        assert_eq!(lowest_app, Some(0x2003));
        assert_eq!(order.get(&card_hwnd), Some(&0));

        let card = ManagedDesktopCard {
            hwnd: fake_hwnd(card_hwnd),
            pinned: false,
            fullscreen_occluded: false,
        };
        let action = plan_card_zorder(
            &card,
            desktop_above,
            lowest_app,
            Some(&windows[0]),
            false,
            Some(ZOrderInsertAfter::Topmost),
        );
        assert_eq!(
            action,
            Some(CardZOrderAction {
                hwnd: card_hwnd,
                restore_show: false,
                clear_topmost_first: true,
                insert_after: ZOrderInsertAfter::After(0x2003),
            })
        );
    }

    #[test]
    fn no_regular_applications_falls_back_to_notopmost() {
        let card_hwnd = 0x1003;
        let windows = [
            taskbar_snap(0x10),
            ZOrderWindowSnapshot {
                is_tool_window: true,
                ..snap(0x11)
            },
            ZOrderWindowSnapshot {
                visible: false,
                ..snap(0x12)
            },
        ];
        let (desktop_above, lowest_app, _) = analyze_desktop_zorder(&[card_hwnd], &windows);
        assert!(!desktop_above);
        assert_eq!(lowest_app, None);

        let card = ManagedDesktopCard {
            hwnd: fake_hwnd(card_hwnd),
            pinned: false,
            fullscreen_occluded: false,
        };
        let card_snap = snap(card_hwnd);
        let action = plan_card_zorder(
            &card,
            desktop_above,
            lowest_app,
            Some(&card_snap),
            false,
            None,
        );
        assert_eq!(
            action,
            Some(CardZOrderAction {
                hwnd: card_hwnd,
                restore_show: false,
                clear_topmost_first: false,
                insert_after: ZOrderInsertAfter::Notopmost,
            })
        );
    }

    #[test]
    fn pinned_card_stays_topmost_when_regular_apps_are_active() {
        let card_hwnd = 0x1004;
        let card = ManagedDesktopCard {
            hwnd: fake_hwnd(card_hwnd),
            pinned: true,
            fullscreen_occluded: false,
        };
        let topmost_snap = ZOrderWindowSnapshot {
            is_topmost: true,
            ..snap(card_hwnd)
        };
        // 已是置顶且稳态时零冗余调用。
        assert_eq!(
            plan_card_zorder(
                &card,
                false,
                Some(0x3001),
                Some(&topmost_snap),
                false,
                Some(ZOrderInsertAfter::Topmost),
            ),
            None
        );

        // 若被最小化或失去置顶标志，则立刻恢复置顶，不降层到普通应用后方。
        let minimized_snap = ZOrderWindowSnapshot {
            iconic: true,
            is_topmost: false,
            ..snap(card_hwnd)
        };
        assert_eq!(
            plan_card_zorder(
                &card,
                false,
                Some(0x3001),
                Some(&minimized_snap),
                false,
                Some(ZOrderInsertAfter::Topmost),
            ),
            Some(CardZOrderAction {
                hwnd: card_hwnd,
                restore_show: true,
                clear_topmost_first: false,
                insert_after: ZOrderInsertAfter::Topmost,
            })
        );
    }

    #[test]
    fn fullscreen_occluded_unpinned_card_is_never_raised() {
        let card_hwnd = 0x1005;
        let card = ManagedDesktopCard {
            hwnd: fake_hwnd(card_hwnd),
            pinned: false,
            fullscreen_occluded: true,
        };
        let hidden_snap = ZOrderWindowSnapshot {
            visible: false,
            ..snap(card_hwnd)
        };
        assert_eq!(
            plan_card_zorder(&card, true, None, Some(&hidden_snap), true, None),
            None
        );
    }

    #[test]
    fn steady_state_repeated_planning_returns_none() {
        let card_hwnd = 0x1006;
        let card = ManagedDesktopCard {
            hwnd: fake_hwnd(card_hwnd),
            pinned: false,
            fullscreen_occluded: false,
        };

        // 稳态 1：普通应用在前台，卡片已在最底层应用之后且非置顶。
        let non_topmost_snap = snap(card_hwnd);
        assert_eq!(
            plan_card_zorder(
                &card,
                false,
                Some(0x4001),
                Some(&non_topmost_snap),
                false,
                Some(ZOrderInsertAfter::After(0x4001)),
            ),
            None
        );

        // 稳态 2：Win+D 桌面在上，卡片已置顶且上方无非受管非置顶窗口。
        let topmost_snap = ZOrderWindowSnapshot {
            is_topmost: true,
            ..snap(card_hwnd)
        };
        assert_eq!(
            plan_card_zorder(
                &card,
                true,
                None,
                Some(&topmost_snap),
                false,
                Some(ZOrderInsertAfter::Topmost),
            ),
            None
        );
    }

    #[test]
    fn desktop_above_with_unmanaged_non_topmost_previous_triggers_raise() {
        let card_hwnd = 0x1007;
        let card = ManagedDesktopCard {
            hwnd: fake_hwnd(card_hwnd),
            pinned: false,
            fullscreen_occluded: false,
        };
        let topmost_snap = ZOrderWindowSnapshot {
            is_topmost: true,
            ..snap(card_hwnd)
        };
        let action = plan_card_zorder(
            &card,
            true,
            None,
            Some(&topmost_snap),
            true,
            Some(ZOrderInsertAfter::Topmost),
        );
        assert_eq!(
            action,
            Some(CardZOrderAction {
                hwnd: card_hwnd,
                restore_show: false,
                clear_topmost_first: false,
                insert_after: ZOrderInsertAfter::Topmost,
            })
        );
    }

    #[test]
    fn utf16_class_matchers_identify_desktop_and_taskbar_without_alloc() {
        let to_u16 = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        assert!(is_desktop_class_utf16(&to_u16("Progman")));
        assert!(is_desktop_class_utf16(&to_u16("WorkerW")));
        assert!(!is_desktop_class_utf16(&to_u16("WorkerW2")));
        assert!(is_taskbar_class_utf16(&to_u16("Shell_TrayWnd")));
        assert!(is_taskbar_class_utf16(&to_u16("Shell_SecondaryTrayWnd")));
        assert!(!is_taskbar_class_utf16(&to_u16("Progman")));
    }

    fn px(left: i32, top: i32, right: i32, bottom: i32) -> PixelRect {
        PixelRect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn opaque_attrs() -> OpaqueWindowAttrs {
        OpaqueWindowAttrs {
            visible: true,
            iconic: false,
            cloaked: false,
            own_process: false,
            shell_overlay: false,
            ex_style: 0,
            dwm_backdrop_is_acrylic: false,
            has_custom_region: false,
        }
    }

    #[test]
    fn rect_coverage_handles_single_cover_and_one_pixel_edges() {
        let target = px(100, 100, 500, 300);
        // 完全相等与更大覆盖
        assert!(is_rect_fully_covered(target, &[target]));
        assert!(is_rect_fully_covered(target, &[px(50, 50, 600, 400)]));

        // 左/右/上/下各露出 1px
        assert!(!is_rect_fully_covered(target, &[px(101, 100, 500, 300)]));
        assert!(!is_rect_fully_covered(target, &[px(100, 100, 499, 300)]));
        assert!(!is_rect_fully_covered(target, &[px(100, 101, 500, 300)]));
        assert!(!is_rect_fully_covered(target, &[px(100, 100, 500, 299)]));
    }

    #[test]
    fn rect_coverage_handles_horizontal_and_vertical_two_window_splits() {
        let target = px(0, 0, 200, 100);
        // 水平拼接（紧邻与重叠）及 1px 缝隙
        assert!(is_rect_fully_covered(
            target,
            &[px(-10, -10, 100, 110), px(100, 0, 210, 100)]
        ));
        assert!(is_rect_fully_covered(
            target,
            &[px(0, 0, 120, 100), px(80, 0, 200, 100)]
        ));
        assert!(!is_rect_fully_covered(
            target,
            &[px(0, 0, 99, 100), px(100, 0, 200, 100)]
        ));

        // 垂直拼接（紧邻与重叠）及 1px 缝隙
        assert!(is_rect_fully_covered(
            target,
            &[px(0, 0, 200, 50), px(0, 50, 200, 100)]
        ));
        assert!(is_rect_fully_covered(
            target,
            &[px(0, -5, 200, 60), px(0, 40, 200, 105)]
        ));
        assert!(!is_rect_fully_covered(
            target,
            &[px(0, 0, 200, 49), px(0, 50, 200, 100)]
        ));
    }

    #[test]
    fn rect_coverage_handles_quadrants_l_shape_mosaic_and_pinhole() {
        let target = px(10, 20, 110, 120);
        let q1 = px(10, 20, 60, 70);
        let q2 = px(60, 20, 110, 70);
        let q3 = px(10, 70, 60, 120);
        let q4 = px(60, 70, 110, 120);
        assert!(is_rect_fully_covered(target, &[q4, q1, q3, q2]));
        assert!(!is_rect_fully_covered(target, &[q1, q2, q3]));

        // 3 窗非对称 L 形拼合覆盖
        let left_bar = px(10, 20, 40, 120);
        let top_right = px(40, 20, 110, 65);
        let bottom_right = px(40, 65, 110, 120);
        assert!(is_rect_fully_covered(
            target,
            &[top_right, bottom_right, left_bar]
        ));

        // 内部 1x1 针孔漏洞
        let ring = [
            px(10, 20, 110, 69),  // top
            px(10, 70, 110, 120), // bottom
            px(10, 69, 59, 70),   // middle-left
            px(60, 69, 110, 70),  // middle-right (leaves x=59..60, y=69..70)
        ];
        assert!(!is_rect_fully_covered(target, &ring));
    }

    #[test]
    fn rect_coverage_handles_negative_multimonitor_and_degenerate_inputs() {
        let target = px(-1920, -200, -1500, 16);
        assert!(is_rect_fully_covered(
            target,
            &[px(-2000, -300, -1700, 50), px(-1700, -200, -1400, 16)]
        ));
        assert!(!is_rect_fully_covered(
            target,
            &[px(-2000, -300, -1701, 50), px(-1700, -200, -1400, 16)]
        ));

        // 退化/空目标
        assert!(!is_rect_fully_covered(
            px(10, 10, 10, 50),
            &[px(0, 0, 100, 100)]
        ));
        assert!(!is_rect_fully_covered(
            px(50, 10, 10, 50),
            &[px(0, 0, 100, 100)]
        ));
        assert!(!is_rect_fully_covered(
            px(10, 50, 50, 50),
            &[px(0, 0, 100, 100)]
        ));
        assert!(!is_rect_fully_covered(
            px(10, 60, 50, 50),
            &[px(0, 0, 100, 100)]
        ));

        // 空或反转遮挡矩形
        assert!(!is_rect_fully_covered(target, &[]));
        assert!(!is_rect_fully_covered(
            target,
            &[
                px(-1500, -200, -1920, 16),
                px(-1920, 16, -1500, -200),
                px(-1700, -200, -1700, 16),
                px(-1920, 0, -1500, 0),
                px(0, 0, 100, 100),
            ]
        ));
    }

    #[test]
    fn opaque_occluder_filter_rejects_every_non_opaque_flag() {
        let base = opaque_attrs();
        assert!(is_opaque_occluder(base));

        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            visible: false,
            ..base
        }));
        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            iconic: true,
            ..base
        }));
        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            cloaked: true,
            ..base
        }));
        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            own_process: true,
            ..base
        }));
        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            shell_overlay: true,
            ..base
        }));
        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            ex_style: WS_EX_TRANSPARENT.0,
            ..base
        }));
        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            ex_style: WS_EX_LAYERED.0,
            ..base
        }));
        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            ex_style: WS_EX_NOREDIRECTIONBITMAP.0,
            ..base
        }));
        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            dwm_backdrop_is_acrylic: true,
            ..base
        }));
        assert!(!is_opaque_occluder(OpaqueWindowAttrs {
            has_custom_region: true,
            ..base
        }));
    }
}
