//! Windows 11 DWM 原生背景材质与无边框玻璃窗口唯一底座。
//!
//! 实机实证根因（Win11 Build 29728）：
//! 1. 纯 `WS_POPUP`（不含 `WS_THICKFRAME` + `WM_NCCALCSIZE`）下，即使 `DWMWA_SYSTEMBACKDROP_TYPE`
//!    返回 `S_OK`，DWM 仍会将窗口退化为不透明灰/白块（Dark `[84,84,84]` / Light `[211,211,211]`）。
//! 2. `WS_EX_NOACTIVATE` 或未激活浮窗在 `SW_SHOWNOACTIVATE` 后不会收到 `WM_NCACTIVATE(TRUE, -1)`，
//!    即使带 `WS_THICKFRAME` + `WM_NCCALCSIZE` 也会停留在非激活不透明退化色；仅返回 `LRESULT(1)` 亦无效，
//!    必须转发至 `DefWindowProcW(hwnd, WM_NCACTIVATE, WPARAM(1), LPARAM(-1))` 才能保持真实实时毛玻璃。
//! 3. 搭配 `WS_EX_NOREDIRECTIONBITMAP`、空画刷与 `DWMWA_BORDER_COLOR`/`DWMWA_CAPTION_COLOR = DWMWA_COLOR_NONE`，
//!    可同时获得真实原生 Acrylic/Mica、Win11 圆角阴影与零标题栏/零黑框/零白闪。

use std::ffi::c_void;

use af_skin::{NativeBackdropKind, SurfaceMaterial};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::{
            Dwm::{
                DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE, DWMSBT_MAINWINDOW,
                DWMSBT_NONE, DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_BORDER_COLOR,
                DWMWA_CAPTION_COLOR, DWMWA_COLOR_NONE, DWMWA_SYSTEMBACKDROP_TYPE,
                DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
                DWMWCP_ROUND, DwmExtendFrameIntoClientArea, DwmGetWindowAttribute,
                DwmSetWindowAttribute,
            },
            Gdi::HBRUSH,
        },
        UI::{
            Controls::MARGINS,
            WindowsAndMessaging::{
                DefWindowProcW, IsWindowVisible, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetWindowPos, WINDOW_EX_STYLE,
                WINDOW_STYLE, WM_DWMCOLORIZATIONCOLORCHANGED, WM_ERASEBKGND, WM_NCACTIVATE,
                WM_NCCALCSIZE, WM_SETTINGCHANGE, WM_THEMECHANGED, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
                WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_THICKFRAME,
            },
        },
    },
    core::BOOL,
};

/// 顶层独立玻璃窗口统一创建规格。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct GlassWindowSpec {
    pub activatable: bool,
    pub click_through: bool,
    pub topmost: bool,
    pub tool_window: bool,
}

impl Default for GlassWindowSpec {
    fn default() -> Self {
        Self {
            activatable: true,
            click_through: false,
            topmost: true,
            tool_window: true,
        }
    }
}

/// 生成实证可稳定呈现 Win11 原生 Acrylic/Mica 与圆角阴影的无边框顶层窗口样式。
pub(super) fn glass_window_styles(spec: GlassWindowSpec) -> (WINDOW_EX_STYLE, WINDOW_STYLE) {
    let mut ex_style = WS_EX_NOREDIRECTIONBITMAP;
    if spec.tool_window {
        ex_style |= WS_EX_TOOLWINDOW;
    } else {
        ex_style |= WS_EX_APPWINDOW;
    }
    if spec.topmost {
        ex_style |= WS_EX_TOPMOST;
    }
    if !spec.activatable {
        ex_style |= WS_EX_NOACTIVATE;
    }
    if spec.click_through {
        ex_style |= WS_EX_TRANSPARENT;
    }
    let style = WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
    (ex_style, style)
}

/// 玻璃窗口类画刷：配合 `WS_EX_NOREDIRECTIONBITMAP` 使用空画刷，避免 GDI 擦背景闪白/渗边。
pub(super) const fn glass_class_background_brush() -> HBRUSH {
    HBRUSH(std::ptr::null_mut())
}

/// 统一处理无边框玻璃窗口的非客户区与背景消息。
///
/// - `WM_NCCALCSIZE`（`wparam != 0`）：返回 `0`，消除 `WS_THICKFRAME` 默认边框与标题栏内缩；
/// - `WM_ERASEBKGND`：返回 `1`，交由 DirectComposition / `wgpu` 预乘透明表面绘制；
/// - `WM_NCACTIVATE`：当 `keep_active_backdrop == true` 时转发 `(1, -1)` 至 `DefWindowProcW`，
///   让无焦点或失焦浮窗保持实时原生 Acrylic/Mica 而不退化为灰块。
pub(super) fn handle_glass_nc_message(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    _lparam: LPARAM,
    keep_active_backdrop: bool,
) -> Option<LRESULT> {
    match msg {
        WM_NCCALCSIZE if wparam.0 != 0 => Some(LRESULT(0)),
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_NCACTIVATE if keep_active_backdrop => {
            // SAFETY: 将 `WM_NCACTIVATE(TRUE, -1)` 转发给默认窗口过程以维持 DWM 激活态材质，
            // 不改变窗口实际键盘焦点。
            Some(unsafe { DefWindowProcW(hwnd, msg, WPARAM(1), LPARAM(-1)) })
        }
        _ => None,
    }
}

/// 判断窗口消息是否可能影响系统深浅色、强调色、透明开关或高对比度状态。
pub(super) fn is_glass_theme_message(msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    match msg {
        WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => true,
        WM_SETTINGCHANGE => super::win32::is_theme_or_visual_setting_change(wparam, lparam),
        _ => false,
    }
}

/// 在窗口以 `SW_SHOWNOACTIVATE` 显示后主动同步 DWM 激活态材质标志（不抢键盘焦点）。
pub(super) fn notify_glass_backdrop_active(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    // SAFETY: 仅通知自有玻璃窗口更新非客户区激活态以点亮原生 Acrylic/Mica，不夺取焦点。
    unsafe {
        let _ = SendMessageW(hwnd, WM_NCACTIVATE, Some(WPARAM(1)), Some(LPARAM(-1)));
    }
}

/// 缓存并按需同步单个顶层玻璃窗口的 DWM 材质与深浅色状态。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct GlassBackdropState {
    last_key: Option<(Option<NativeBackdropKind>, bool, bool)>,
    active: bool,
}

impl GlassBackdropState {
    pub(super) const fn is_active(&self) -> bool {
        self.active
    }

    pub(super) fn invalidate(&mut self) {
        self.last_key = None;
    }

    pub(super) fn reset(&mut self) {
        self.last_key = None;
        self.active = false;
    }

    pub(super) fn sync(
        &mut self,
        hwnd: HWND,
        material: &SurfaceMaterial,
        is_dark: bool,
        corner_round: bool,
        force: bool,
    ) -> bool {
        if hwnd.is_invalid() {
            self.active = false;
            return false;
        }
        let key = (material.backdrop(), is_dark, corner_round);
        if force || self.last_key != Some(key) {
            self.active = apply_window_backdrop(hwnd, key.0, key.1, key.2);
            self.last_key = Some(key);
        }
        self.active
    }
}

/// 为顶层窗口应用 Windows 11 官方 `DWMWA_SYSTEMBACKDROP_TYPE`、深浅色模式、系统圆角与透明边框。
///
/// 当 `kind` 为 `Some(_)` 且 DWM 成功接受时返回 `true`；
/// 在 Win10 / 低版本 Win11 或显式切至 `None`（纯色）时静默返回 `false`，交由 `SurfaceFrame` 自动回退。
pub(super) fn apply_window_backdrop(
    hwnd: HWND,
    kind: Option<NativeBackdropKind>,
    is_dark: bool,
    corner_round: bool,
) -> bool {
    let dark_mode = BOOL::from(is_dark);
    // SAFETY: 传入 4 字节 `BOOL` 指针与精确字节长度设置 DWM 深浅色属性。
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark_mode).cast::<c_void>(),
            size_of::<BOOL>() as u32,
        )
    };

    let corner: DWM_WINDOW_CORNER_PREFERENCE = if corner_round {
        DWMWCP_ROUND
    } else {
        DWMWCP_DONOTROUND
    };
    // SAFETY: 传入 `DWM_WINDOW_CORNER_PREFERENCE` 指针与精确字节长度设置 Win11 系统圆角。
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast::<c_void>(),
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        )
    };

    let no_color = DWMWA_COLOR_NONE;
    // SAFETY: 传入 `COLORREF` 长度的 `DWMWA_COLOR_NONE` 以移除多余框架线/标题栏色带。
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const no_color).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    // SAFETY: 同上，消除潜在标题栏色带。
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&raw const no_color).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };

    let backdrop: DWM_SYSTEMBACKDROP_TYPE = match kind {
        Some(NativeBackdropKind::Acrylic) => DWMSBT_TRANSIENTWINDOW,
        Some(NativeBackdropKind::Mica) => DWMSBT_MAINWINDOW,
        Some(NativeBackdropKind::MicaAlt) => DWMSBT_TABBEDWINDOW,
        None => DWMSBT_NONE,
    };
    // SAFETY: 传入 `DWM_SYSTEMBACKDROP_TYPE` 指针与精确字节长度设置原生材质。
    let backdrop_ok = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast::<c_void>(),
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
    }
    .is_ok();

    let enable_frame = kind.is_some() && backdrop_ok;
    let margins = if enable_frame {
        MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        }
    } else {
        MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 0,
            cyBottomHeight: 0,
        }
    };

    // SAFETY: `hwnd` 为当前窗口线程持有的有效顶层窗口句柄，`margins` 为只读栈结构体。
    let frame_ok = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) }.is_ok();
    if enable_frame && !frame_ok {
        let none = DWMSBT_NONE;
        // SAFETY: 扩展框架失败时回滚原生材质为 `DWMSBT_NONE`，避免窗口陷入半启用态。
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const none).cast::<c_void>(),
                size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
            )
        };
        return false;
    }

    // SAFETY: 通知窗口管理器重算框架并即时刷新深浅色/材质属性，不改变位置尺寸与焦点。
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        if enable_frame && frame_ok && IsWindowVisible(hwnd).as_bool() {
            let _ = SendMessageW(hwnd, WM_NCACTIVATE, Some(WPARAM(1)), Some(LPARAM(-1)));
        }
    }

    enable_frame && frame_ok
}

/// 只读查询外部窗口是否启用了 Win11 原生 Acrylic（`DWMSBT_TRANSIENTWINDOW`）半透明背景材质。
/// 由 `backdrop.rs` 统一收敛 `DWMWA_SYSTEMBACKDROP_TYPE` 访问权限。
pub(super) fn is_window_acrylic_backdrop(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut backdrop = DWM_SYSTEMBACKDROP_TYPE(0);
    // SAFETY: 只读查询目标窗口的 DWM 背景材质枚举，缓冲长度与类型精确匹配。
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw mut backdrop).cast::<c_void>(),
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
        .is_ok()
            && backdrop == DWMSBT_TRANSIENTWINDOW
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::SPI_SETWORKAREA;

    use super::*;

    #[test]
    fn glass_window_styles_always_include_noredir_and_thickframe() {
        let tool_noact = glass_window_styles(GlassWindowSpec {
            activatable: false,
            click_through: true,
            topmost: true,
            tool_window: true,
        });
        assert!(tool_noact.0.contains(WS_EX_NOREDIRECTIONBITMAP));
        assert!(tool_noact.0.contains(WS_EX_TOOLWINDOW));
        assert!(tool_noact.0.contains(WS_EX_TOPMOST));
        assert!(tool_noact.0.contains(WS_EX_NOACTIVATE));
        assert!(tool_noact.0.contains(WS_EX_TRANSPARENT));
        assert!(tool_noact.1.contains(WS_POPUP));
        assert!(tool_noact.1.contains(WS_THICKFRAME));

        let app_act = glass_window_styles(GlassWindowSpec {
            activatable: true,
            click_through: false,
            topmost: false,
            tool_window: false,
        });
        assert!(app_act.0.contains(WS_EX_NOREDIRECTIONBITMAP));
        assert!(app_act.0.contains(WS_EX_APPWINDOW));
        assert!(!app_act.0.contains(WS_EX_TOOLWINDOW));
        assert!(!app_act.0.contains(WS_EX_TOPMOST));
        assert!(!app_act.0.contains(WS_EX_NOACTIVATE));
        assert!(!app_act.0.contains(WS_EX_TRANSPARENT));
        assert!(app_act.1.contains(WS_THICKFRAME));
        assert!(glass_class_background_brush().0.is_null());
    }

    #[test]
    fn glass_theme_message_covers_theme_dwm_and_filtered_setting_changes() {
        assert!(is_glass_theme_message(
            WM_THEMECHANGED,
            WPARAM(0),
            LPARAM(0)
        ));
        assert!(is_glass_theme_message(
            WM_DWMCOLORIZATIONCOLORCHANGED,
            WPARAM(0),
            LPARAM(0)
        ));
        let theme: Vec<u16> = "ImmersiveColorSet\0".encode_utf16().collect();
        assert!(is_glass_theme_message(
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(theme.as_ptr() as isize)
        ));
        assert!(!is_glass_theme_message(
            WM_SETTINGCHANGE,
            WPARAM(SPI_SETWORKAREA.0 as usize),
            LPARAM(0)
        ));
    }

    #[test]
    fn backdrop_state_invalidates_and_resets_cleanly() {
        let mut state = GlassBackdropState::default();
        assert!(!state.is_active());
        state.last_key = Some((Some(NativeBackdropKind::Acrylic), true, true));
        state.active = true;
        state.invalidate();
        assert_eq!(state.last_key, None);
        assert!(state.is_active());
        state.reset();
        assert_eq!(state.last_key, None);
        assert!(!state.is_active());
    }
}
