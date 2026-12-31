//! AF-Desktop（AFD）全仓统一应用身份与跨进程命名常量。
//!
//! 避免产品名、仓库地址、命名管道前缀、数据目录、互斥锁名、注册表键、
//! Win32 窗口类名与安装包前缀在多个 crate 与进程之间漂移。

/// 正式产品名称。
pub const PRODUCT_NAME: &str = "AF-Desktop";
/// 产品简称。
pub const PRODUCT_SHORT_NAME: &str = "AFD";

/// 开源仓库所有者。
pub const REPOSITORY_OWNER: &str = "af-desktop";
/// 开源仓库名。
pub const REPOSITORY_NAME: &str = "AF-Desktop";
/// 开源仓库主页地址。
pub const REPOSITORY_URL: &str = "https://github.com/af-desktop/AF-Desktop";
/// GitHub Releases 页面地址。
pub const RELEASES_URL: &str = "https://github.com/af-desktop/AF-Desktop/releases";
/// Release 资产 URL 路径前缀（供更新源校验使用）。
pub const RELEASES_PATH_PREFIX: &str = "/af-desktop/AF-Desktop/releases";
/// 更新清单地址。
pub const UPDATE_MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/af-desktop/AF-Desktop/release-metadata/release/latest.json";

/// HTTP User-Agent 前缀。
pub const USER_AGENT_PREFIX: &str = "AF-Desktop/";
/// 协议不兼容时的统一提示。
pub const PROTOCOL_MISMATCH_MESSAGE: &str =
    "Incompatible runtime protocol. Update or restart AF-Desktop.";
/// 响应不兼容时的统一提示。
pub const RESPONSE_MISMATCH_MESSAGE: &str =
    "Incompatible runtime response. Update or restart AF-Desktop.";
/// 另一常驻后端正在运行时的提示。
pub const RUNTIME_ACTIVE_MESSAGE: &str = "Another AF-Desktop runtime is active";

/// `%LOCALAPPDATA%` 下的应用数据根目录名。
pub const DATA_DIR_NAME: &str = "AF-Desktop";
/// 数据根目录下的日志子目录名。
pub const LOGS_SUBDIR: &str = "logs";

/// Windows 命名管道基础前缀（后接当前用户 SID）。
pub const PIPE_PREFIX: &str = r"\\.\pipe\AF-Desktop-";

/// 安全模式恢复窗口单实例互斥锁名。
pub const MUTEX_SAFE_MODE: &str = r"Local\AF-Desktop.SafeMode";
/// 更新安装单实例互斥锁前缀（后接当前用户 SID）。
pub const MUTEX_UPDATE_INSTALL_PREFIX: &str = r"Local\AF-Desktop.UpdateInstall.";
/// 桌面宿主单实例互斥锁名。
pub const MUTEX_HOST: &str = r"Local\AF-Desktop.Host";

/// 开机自启 `Run` 注册表值名。
pub const STARTUP_VALUE_NAME: &str = "AF-Desktop";
/// Inno Setup 卸载注册表子键。
pub const UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\AF-Desktop_is1";
/// 安装包文件名前缀。
pub const INSTALLER_PREFIX: &str = "AF-Desktop-Setup-v";

/// 原始输入隐藏窗口类名。
pub const WIN32_CLASS_RAW_INPUT: &str = "AFD.RawInput";
/// 电源/会话生命周期隐藏窗口类名。
pub const WIN32_CLASS_LIFECYCLE: &str = "AFD.Lifecycle";
/// 任务栏宿主窗口类名（`af-host` 创建、`af-runtime` 识别避让）。
pub const WIN32_CLASS_TASKBAR_HOST: &str = "AFD.TaskbarHost";
/// 托盘隐藏窗口类名。
pub const WIN32_CLASS_TRAY: &str = "AFD.Tray";
/// 视觉预览窗口类名。
pub const WIN32_CLASS_VISUAL_PREVIEW: &str = "AFD.VisualPreview";

/// 核心进程标识名。
pub const PROCESS_RUNTIME: &str = "af-runtime";
pub const PROCESS_HOST: &str = "af-host";
pub const PROCESS_SETTINGS: &str = "af-settings";
pub const PROCESS_CLI: &str = "af-cli";
/// 统一发行单可执行文件名。
pub const EXECUTABLE_NAME: &str = "AF-Desktop.exe";
/// 统一入口隐藏角色参数。
pub const ROLE_SETTINGS_ARG: &str = "--settings";
pub const ROLE_RUNTIME_ARG: &str = "--runtime";
pub const ROLE_CLI_ARG: &str = "--cli";
pub const ROLE_LICENSES_ARG: &str = "--licenses";
/// 宿主进程日志文件名（不含扩展名）。
pub const LOG_NAME_HOST: &str = "host";

/// 判断给定可执行路径是否为统一入口 `AF-Desktop.exe`（非独立拆分的遗留开发二进制）。
pub fn is_unified_executable(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(EXECUTABLE_NAME))
}

/// 日志目录覆盖环境变量。
pub const ENV_LOG_DIR: &str = "AFD_LOG_DIR";
/// 禁用安全模式原生弹窗环境变量（供自动化测试使用）。
pub const ENV_DISABLE_SAFE_MODE_UI: &str = "AFD_DISABLE_SAFE_MODE_UI";
/// 快捷启动 QA 目标程序环境变量。
pub const ENV_QUICK_LAUNCH_QA_TARGET: &str = "AFD_QUICK_LAUNCH_QA_TARGET";
/// 隔离集成测试命名空间环境变量（仅接受 1..=64 位 `[A-Za-z0-9_-]`，用于并发测试隔离管道与测试交接锁）。
pub const ENV_TEST_NAMESPACE: &str = "AFD_TEST_NAMESPACE";

/// 校验隔离测试命名空间标识（拒绝路径分隔符、空白与过长输入，防止越出受控前缀）。
pub fn parse_test_namespace(raw: &str) -> Option<&str> {
    if raw.is_empty() || raw.len() > 64 {
        return None;
    }
    raw.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        .then_some(raw)
}

/// 读取当前进程生效的隔离测试命名空间；未设置或非法时返回 `None`（走默认生产命名空间）。
pub fn active_test_namespace() -> Option<String> {
    let raw = std::env::var(ENV_TEST_NAMESPACE).ok()?;
    parse_test_namespace(&raw).map(str::to_owned)
}

/// 构造指定登录会话的更新交接互斥锁名称；传入有效测试命名空间时附带独立后缀。
pub fn update_install_mutex_name(sid: &str, namespace: Option<&str>) -> String {
    match namespace.and_then(parse_test_namespace) {
        Some(ns) => format!("{MUTEX_UPDATE_INSTALL_PREFIX}{sid}.{ns}"),
        None => format!("{MUTEX_UPDATE_INSTALL_PREFIX}{sid}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_namespace_validation_accepts_safe_tokens_and_rejects_escapes() {
        assert_eq!(parse_test_namespace("rt-1234_a"), Some("rt-1234_a"));
        assert_eq!(parse_test_namespace(""), None);
        assert_eq!(parse_test_namespace("a".repeat(65).as_str()), None);
        assert_eq!(
            parse_test_namespace("a".repeat(64).as_str()).map(str::len),
            Some(64)
        );
        assert_eq!(parse_test_namespace(r"..\escape"), None);
        assert_eq!(parse_test_namespace("has space"), None);
        assert_eq!(parse_test_namespace("has.dot"), None);
        assert_eq!(parse_test_namespace("a/b"), None);
    }

    #[test]
    fn update_install_mutex_name_preserves_production_prefix_and_optional_scope() {
        let sid = "S-1-5-21-1000";
        assert_eq!(
            update_install_mutex_name(sid, None),
            format!("{MUTEX_UPDATE_INSTALL_PREFIX}{sid}")
        );
        assert_eq!(
            update_install_mutex_name(sid, Some("rt-1")),
            format!("{MUTEX_UPDATE_INSTALL_PREFIX}{sid}.rt-1")
        );
        assert_eq!(
            update_install_mutex_name(sid, Some(r"bad\ns")),
            format!("{MUTEX_UPDATE_INSTALL_PREFIX}{sid}")
        );
    }
}
