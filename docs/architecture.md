# AFD 架构边界

决策：[ADR-0001](decisions/0001-daemon-local-ipc.md)、[0002](decisions/0002-dual-ui-stack.md)、[0006](decisions/0006-crate-boundaries.md)、[0010](decisions/0010-wgpu-visual-library.md)、[0011](decisions/0011-prerelease-settings-reset.md)、[0012](decisions/0012-afd-modular-architecture.md)；演进路线见 [ROADMAP.md](ROADMAP.md)。

## 1. 单文件交付、隐藏角色调度与插件隔离

用户侧统一交付**单可执行文件 `AF-Desktop.exe`**（`apps/af-desktop` 汇总入口，编译内嵌品牌图标 `af-desktop.ico` / `icon_dark.png` / `icon_light.png`、`LICENSE` 与 `THIRD-PARTY-NOTICES.md`），便携包仅含 `AF-Desktop.exe` + `LICENSE`。工作区内仍保持 `apps/af-desktop`、`apps/af-runtime`、`apps/af-host`、`apps/af-settings`、`apps/af-cli` 与按需 `plugins/*` 的清晰 crate 模块化边界：

| 入口 / 隐藏角色 | 对应 Crate | 职责与进程模型 | 硬约束 |
| --- | --- | --- | --- |
| `AF-Desktop.exe`（默认无参） | `apps/af-desktop` + `af-runtime` + `af-host` | **单常驻进程**：后台线程内嵌唯一 `af-runtime`（媒体/歌词/音频/频谱/指标/计时器/输入、唯一设置写入者、皮肤分发、插件管控，含 `--smtc-worker` Job Object 隔离子进程）+ 主线程 `af-host`（`af-render` + `af-widgets` 任务栏多岛/桌面卡片/玻璃浮层/单托盘） | 持 `MUTEX_HOST` 单实例锁、无黑框；内嵌 `af-runtime` 仍是唯一 `settings.json` 写入者与命名管道服务端；主线程独占 HWND；禁引 Bevy/GPUI |
| `AF-Desktop.exe --settings` | `apps/af-settings` | **按需短生命周期子进程**：GPUI Kit 控制中心（模块配置、一键换肤、设置、诊断与安全模式入口），关闭窗口后 `<= 1.5s` 自动退出释放内存 | 经 `af-client` 命名管道 `schema1` 读写；精确锁版本；共享皮肤 Token 不共享渲染器 |
| `AF-Desktop.exe --runtime` | `apps/af-runtime` | 独立常驻后端角色（服务安全模式降级、独立调试与 `runtime_process` 黑盒集成测试） | 独立组合根；持原子 `settings.lock` 持久化 |
| `AF-Desktop.exe --cli` | `apps/af-cli` | 离线夹具、实机查询、计时器/布局/皮肤/插件操控与诊断导出 | `--json` 写 stdout，诊断写 stderr；退出码 `0` 过/`1` 业务败/`2` 契约错/`3` 超时或无依赖 |
| `AF-Desktop.exe --licenses` | `apps/af-desktop` | 输出编译内嵌的 `GPL-3.0-only` `LICENSE` 与 `THIRD-PARTY-NOTICES.md` 开源许可声明 | 纯离线只读输出，不依赖安装目录外部文件 |
| `AF-Desktop.exe --safe-mode` | `apps/af-host` / `af-runtime` | 极简零插件原生安全模式恢复窗（禁插件 / 恢复默认并备份 / 导诊断 / 引导下载新版） | 零外部控件/插件依赖，确保恢复入口不崩 |
| `plugins/*`（按需） | 外部独立插件进程 | 图标收纳、轻分屏窗口管理、桌面宠物、Bevy 挂机农场 | 独立按需子进程 + 命名管道 IPC；未启用 0 占用；崩溃隔离不拖垮核心 |

- **双击自举与单实例互斥**：`AF-Desktop.exe` 无参双击无控制台黑框、持 `MUTEX_HOST` 单实例锁防双开，平时任务管理器仅 1 个核心常驻进程；托盘或右键按需以自身拉起 `--settings` 短生命周期子进程。
- **ECS 边界**：Bevy/ECS 仅用于挂机游戏/复杂桌宠插件进程内部；核心底座保持事件驱动（轻量 2D 表面与浮层统一复用 `af-render`）。

## 2. Workspace 与依赖方向

- `crates/`：纯领域库（`#![forbid(unsafe_code)]`：`af-audio`、`af-media`、`af-lyrics`、`af-taskbar`、`af-components`、`af-skin`、`af-motion`）；视觉与积木库（`af-render`、`af-widgets`）；协议与通信（`af-contract` 无 Windows/I/O、`af-wire`、`af-client`）；诊断（`af-diagnostics`）。
- 依赖铁律：`domain <- af-contract <- af-wire <- af-client <- apps/plugins`；前端与插件**禁依** `apps/af-runtime`（`af-cli` 离线夹具除外）；核心进程统一接 `af-diagnostics`。

## 3. 皮肤、插件契约与安全模式

- **皮肤 Token 与双物种尺寸/卫生门禁**：`af-skin`/`af-contract` 为唯一样式源（颜色/玻璃材质/圆角/间距/字体/图标），全表面顶层玻璃统一走 `backdrop.rs` + `SurfaceFrame`（见 [design/ui-and-skins.md](design/ui-and-skins.md)）；三插件支持 `PluginAccentOverride` 独立强调色继承覆写（`FromCover` 无有效封面主色时自动回退 DWM 系统强调色），任务栏岛遵循 `IslandSizeSpecies` 双物种尺寸宪法（媒体栏可伸缩拉宽，独立性能监控/计时器岛严丝合缝算宽并隐藏拉宽把手）。工程卫生门禁（`hygiene_guard.rs`）以纯有效生产行 **SLOC**（剥离 `#[cfg(test)]`、注释与空行）度量：新建纯生产 `.rs` 文件 `≤ 800` SLOC，存量超标老文件按基线表只减不增（`+150` SLOC 缓冲）。组件禁硬编码，切肤经 `af-runtime` 广播跨进程实时刷新。
- **插件契约与挂载（[design/plugins.md](design/plugins.md)）**：`af_contract::plugins` 冻结 `PluginManifest`（ID、版本、`protocol_version`、分类、外部入口 `entry`、权限白名单）与 `PluginInstallState` 五态。**独立插件必须拥有独立任务栏岛、右键菜单、内联编辑栏（`edit_toolbar/` 强类型 `EditTarget` 壳层）与设置页，严禁杂糅进媒体栏。** 当前 `builtin_catalog()` 中，`media_bar`/`media_card`（默认启用）与可选 `timer`/`metrics`/`floating_bar` 由核心宿主内建承载（未安装/禁用 0 占位与 0 后台采样），并在 `apps/af-settings` 经 `PLUGIN_CONFIG_MOUNTS` 动态挂载专属配置页；M3/M4 的 `desktop_icons`、`window_manager`、`desktop_pet`、`idle_farm` 作为外部独立进程插件由 `af-runtime` 管控拉起/心跳/超时终止，经 `af-client` 订阅 `{pipe}`/`{pipe}-bus`（未启用 0 进程/0 占用），连续异常退出达阈值自动打入 `Quarantined` 熔断隔离。
- **安全模式（Safe Mode）**：启动写标记、稳跑满 15s 清零；连续 2 次未清零或带 `--safe-mode` 启极简零插件原生恢复窗（禁插件 / 恢复默认并备份 / 导诊断 / 引导下载新版），入口自身零外部控件依赖确保不崩。

## 4. 线程、省电、持久化与只读安装目录兼容

- 窗口线程独占 HWND 与 `af-render` 表面；任务栏探测在串行 MTA 线程；UI/输入线程禁等 I/O、UIA、网络或音频枚举；异步结果核对取消与代际。
- 静止、暂停、遮挡或全屏覆盖时停连续提交（0 新增帧）；指标/频谱与 `{pipe}-bus` 事件流走引用计数可见性租约（0 订阅自动停采）。
- **只读安装目录兼容**：默认数据、设置（`settings.json`）、缓存与脱敏诊断日志全部落盘 `%LOCALAPPDATA%\AF-Desktop`（与旧版 `%LOCALAPPDATA%\AFMediaBar` 隔离），运行时绝不向程序安装目录写入任何文件；`AF-Desktop.exe` 单可执行文件内嵌图标与许可资源、持 `MUTEX_HOST` 单实例锁并按需拉起自身 `--settings` 子进程，100% 兼容极简 2 文件 GitHub 便携目录、Microsoft Store MSIX（`WindowsApps` 沙盒）与 Steam 只读安装目录。
- **原子持久化**：设置由 `af-runtime` 持 `settings.lock` 原子替换并留 `.bak`；修订号防并发覆盖；写超时查状态不盲重发；预发布旧配置按 [ADR-0011](decisions/0011-prerelease-settings-reset.md) 处置。
