# 插件架构、内置目录与挂载契约

本文档依据 [crates/af-contract/src/plugins.rs](../../crates/af-contract/src/plugins.rs) 与 [apps/af-settings/src/pages/mod.rs](../../apps/af-settings/src/pages/mod.rs) 定义 AFD 插件隔离模型、目录现状与 UI 挂载约束；全局进程边界见 [architecture.md](../architecture.md)，视觉红线见 [ui-and-skins.md](ui-and-skins.md)。

## 1. 进程隔离、零占用与熔断架构

- **轻核心 + 重扩展独立进程**：`af-runtime`（唯一常驻后端、设置写入者与插件管理器）、`af-host`（轻量 `af-render` 原生宿主）与 `af-settings`（GPUI 控制中心）保持极简常驻；图标收纳、窗口管理、桌宠与 Bevy 挂机游戏等中重度模块一律作为**独立按需子进程**运行，严禁将 Bevy、GPUI 与 `af-render` 混入同一进程。
- **纯命名管道 IPC**：外部插件仅通过 `af-client` 连接 `{pipe}`（命令/状态）与 `{pipe}-bus`（按需引用计数事件流，如 `settings` / `timer` / `lyrics` / `spectrum`），严禁直写 `settings.json` 或自行实例化音频/媒体后端服务。
- **未启用 0 占用**：处于 `NotInstalled` 或 `InstalledDisabled` 的模块不拉起子进程、不持有 `{pipe}-bus` 订阅租约；关闭全局总开关 `application.plugins_enabled` 时一键停用全部可选扩展（0 后台轮询、0 额外内存）。
- **崩溃隔离与自动熔断（`Quarantined`）**：`af-runtime` 管控外部插件拉起、心跳监测与超时终止。单插件崩溃绝不牵连宿主；连续异常退出达阈值自动打入 `PluginInstallState::Quarantined`（熔断禁用，控制中心标危险态并仅允许卸载清理）。若核心进程自身连续 2 次启动未满 15s 异常退出，则触发零插件 `--safe-mode` 原生恢复窗。

## 2. 清单契约（`PluginManifest`）与状态模型

`af_contract::plugins`（`schema1`，`#[serde(deny_unknown_fields)]`）冻结了 `manifest.json` 结构与生命周期状态：

- **`PluginManifest` 字段**：`id`（稳定 `snake_case`）、`name_zh`、`description_zh`、`version`、`protocol_version`（当前为 `1`）、`category`（`Media | Productivity | Desktop | Entertainment`）、`builtin_default`（是否开箱默认内置启用）、`entry: Option<String>`（外部独立进程可执行入口，宿主内建模块为 `None`）、`permissions: Vec<String>`（事件订阅与控制权限白名单）。
- **`PluginInstallState` 五态**：
  - `BuiltinEnabled`：内置模块默认启用（停用时记入 `PluginSettings.disabled_builtins` 并转为 `InstalledDisabled`）。
  - `NotInstalled`：可选模块默认未安装态。
  - `InstalledDisabled`：已安装但停用（或内置模块被用户手动关闭）。
  - `Enabled`：可选模块已安装且启用（记入 `installed` 与 `enabled` 集合）。
  - `Quarantined`：连续崩溃触发自动熔断隔离。
- **IPC 与 CLI 操控**：通过 `Command::PluginsList` / `Command::PluginSetState { instance_id, plugin_id, installed, enabled }` 读写，支持 `af-cli plugins list --live --json` 静默核验。

## 3. 内置功能模块目录现状（`builtin_catalog()`）

代码真实注册目录共 9 项，仅 `media_bar` 与 `media_card` 默认启用（`builtin_default: true`）：

| `id` | 名称 | 分类 (`PluginCategory`) | 默认态 | 承载方式与当前阶段 |
| --- | --- | --- | --- | --- |
| `media_bar` | 任务栏媒体栏 | `Media` | `BuiltinEnabled` | `af-host` 内建表面（M2 已落地） |
| `media_card` | 桌面媒体卡片 | `Media` | `BuiltinEnabled` | `af-host` 内建表面（M2 已落地） |
| `timer` | 计时器与番茄钟 | `Productivity` | `NotInstalled` | `af-runtime` 状态机 + `af-host` 任务栏独立岛/桌面卡（M2 已落地，安装/启停联动 `timer.enabled`） |
| `metrics` | 性能监控 | `Productivity` | `NotInstalled` | `af-runtime` 按需采样 + `af-host` 任务栏独立岛（M2 已落地，安装/启停联动 `metrics.enabled`，未启用 0 占位与 0 采样） |
| `floating_bar` | 桌面悬浮媒体条 | `Media` | `NotInstalled` | `af-host` 预留表面契约（贴边吸附与横竖排切换，按需后置） |
| `desktop_icons` | 桌面图标收纳盒 | `Desktop` | `NotInstalled` | M3 独立按需插件进程（目录映射与分区折叠） |
| `window_manager` | 轻分屏窗口管理 | `Desktop` | `NotInstalled` | M3 独立按需插件进程（快捷键分屏与窗口停靠 + CLI） |
| `desktop_pet` | 桌面宠物 | `Entertainment` | `NotInstalled` | M4 独立按需插件进程（点击穿透、联动媒体/番茄钟） |
| `idle_farm` | 挂机农场 | `Entertainment` | `NotInstalled` | M4 Bevy/ECS 独立按需插件进程（订阅事件总线、轻量挂机种植） |

## 4. 控制中心挂载约定与强制 UI / 编辑隔离契约

- **独立插件四件套铁律**：**独立插件必须拥有独立任务栏岛、右键菜单、内联编辑浮卡（`edit_toolbar/` 强类型 `EditTarget` 专属 `468 DIP` 整齐表单壳层）与独立设置页，严禁杂糅进媒体栏**（即便用户手动将插件合并进同一任务栏区域，右键命中该对象仍直达对应插件菜单与专属编辑态，互不串扰）。
- **插件独立配色继承与覆写契约**：媒体栏、性能监控与计时器三插件统一接入 `af_contract::settings::PluginAccentOverride`（`FollowGlobal` / `System` / `FromCover` / `Custom { hex }`，默认 `FollowGlobal`），并在各自内联编辑浮卡与设置页均提供 4 态选择与 8 枚共享预设色点；任一插件生效 `FromCover` 而在无媒体、无封面或无法提取有效 HCT 主色时，自动平滑回退至 Windows DWM 系统强调色。
- **插件任务栏岛双物种尺寸契约**：独立性能监控岛与独立计时器岛归属物种 B（`IslandSizeSpecies::FixedStructure`），编辑态隐藏左右无极拉宽把手，仅保留拖动定位、合岛/拆岛与右键专属编辑；性能监控岛按「6 款样式 × 轮播/并列指标数」严丝合缝算宽，计时器岛按 `TimerSizeTier::{Compact(S), Standard(M)}` × `TimerVisualStyle` 严丝合缝锁宽。
- **独立岛表面自治与右键权限分级**：独立插件岛仅通过极简 3 选 1 `PluginSurfaceOverride`（`FollowGlobal` / `Transparent` / `Frosted`）管理背景，其中 `FollowGlobal` 遇主岛专属材质（`CoverBackdrop`）自动回退 `Frosted` 磨砂（禁给每岛膨胀冗余材质参数）；全局重运维项（重载宿主/重启/诊断/全局退出）仅归系统托盘右键所有，组件右键仅提供当前命中区操作与「关闭当前组件」，触发全局退出时必须 100% 回收所有派生子进程（含 `--settings` 临时设置窗）。
- **双层侧边栏与 `PLUGIN_CONFIG_MOUNTS`**：`apps/af-settings` 第一层固定为全局核心页 `CORE_PAGES`（通用 / 外观 / 快捷键 / 插件管理）；第二层由 `PLUGIN_CONFIG_MOUNTS`（`PluginConfigMount { plugin_id, page, label, icon, is_available }`）动态挂载专属配置页：
  - `media_control` → `PageId::MediaControl`：当 `media_bar` 或 `media_card` 至少一项未被禁用时显示，并在「插件管理」页对应行提供「配置」跳转按钮。
  - `timer` → `PageId::Timer`：当全局 `application.plugins_enabled` 开启时显示，并在「插件管理」页 `timer` 非 `Quarantined` 态提供「配置」跳转按钮。
  - `metrics` → `PageId::Metrics`：当全局 `application.plugins_enabled` 开启时显示，并在「插件管理」页 `metrics` 非 `Quarantined` 态提供「配置」跳转按钮。
- **插件 UI 3 项强制契约**（所有带自绘界面的内置或外部插件必须遵守，详见 [ui-and-skins.md](ui-and-skins.md) 第 9 节）：
  1. **唯一 Token 与 6 态色阶**：100% 消费 `af-skin` 语义 Token（订阅 `Topic::Settings` 实时响应换肤）与 `ControlState` 6 态色阶，严禁硬编码色值、字号、字重或单键高饱和蓝底。
  2. **`ActionControl` 与两级提示**：所有业务交互按钮统一接入 `af_widgets::ActionControl`，编译期强制提供 `HoverTip`（动态 `info_tip` + 可总开关控制的 `action_tip`）与 `GestureBinding`。
  3. **统一玻璃底座与深浅真相源**：所有独立顶层玻璃窗口统一走 `backdrop.rs` + `SurfaceFrame`（Win11 Build 29728 实证无边框玻璃契约），跟随系统主题时严格走独立表面真相源（读取 `SystemUsesLightTheme`，禁传任务栏局部 `sampled_is_light`）。

## 5. M3/M4 演进与开源许可策略

- **M3/M4 扩展分发**：进入 M3（[ROADMAP.md](../ROADMAP.md)）后，外部独立进程插件装入用户扩展目录并通过 `manifest.json` 的 `entry` 与 `permissions` 由 `af-runtime` 按需拉起；Bevy/ECS 依赖严格封闭在 M4 `desktop_pet` / `idle_farm` 插件进程内部。
- **开源许可策略**：AFD 主仓库采用 `GPL-3.0-only`；为便于第三方独立插件合法链接与分发，插件 SDK crate（`af-contract` / `af-wire` / `af-client`）是否采用 `MIT OR Apache-2.0` 双许可作为公测前拍板项追踪于 [release-checklist.md](../release-checklist.md)。
