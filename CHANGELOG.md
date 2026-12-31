# 更新日志 (Changelog)

本文件记录 **AF-Desktop（AFD）** 的重要版本变更，格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)。

> **许可证与历史归档说明**：
> - 前代 C# / WPF 版 **[AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf)**（截至 `v1.8.1`）已归档在本仓库 `legacy/v1.8.1-wpf` 分支，历史 Releases 原样保留，仍沿用原 MIT 许可证。
> - 主仓库 **[af-desktop/AF-Desktop](https://github.com/af-desktop/AF-Desktop)** 自 `v2.0.0` 全面原生 Rust 重写起采用 **[GPL-3.0-only](LICENSE)** 许可证发布。旧版用户迁移指引请阅读 [docs/MIGRATION.md](docs/MIGRATION.md)。

## [2.0.0] - 即将发布（Unreleased）

面向 Windows 11 的首次原生 Rust + `wgpu`（DX12 + DirectComposition）+ `glyphon` + `taffy` + `GPUI Kit` 全面重写与统一单可执行文件（`AF-Desktop.exe`）模块化架构升级。

### 新增 (Added)

- **零注入任务栏宿主与多岛编辑（`af-host` / `af-taskbar`）**：
  - 不注入 `explorer.exe`、不替换系统原生任务栏，支持 4 种任务栏对齐模式（自动、靠左、居中紧邻、靠右）、安全段避障求解与动态宽度伸缩；
  - 支持 `Shift` + 拖拽将模块拆分为多个独立任务栏岛、岛内真实物理槽位换序、对象级局部编辑微工具条，以及 `160～220ms` 零过冲弹簧落位动效；
  - 支持多显示器独立布局、高 DPI 热切换与 Explorer 重建后自动恢复。
- **Win11 原生玻璃底座与统一皮肤令牌（`af-render` / `af-skin`）**：
  - 全表面统一接入 Windows 11 官方 `DWMWA_SYSTEMBACKDROP_TYPE` 原生 Acrylic / Mica / MicaAlt 材质，实时同步系统深浅色、高对比度与关闭透明效果降级；
  - 内置 `af-skin` 唯一语义 Design Token 与 HCT 封面动态取色，跨任务栏、浮层、桌面卡片与 `GPUI Kit` 设置中心保持一致视觉质感。
- **媒体控制、逐字歌词、音频频谱与系统指标**：
  - **媒体与队列**：独立 `--smtc-worker` 子进程（Job Object 托管 + 退避熔断自愈）与主流本地播放器时间轴/伴侣队列接管、播放器主窗智能激活与切歌通知浮窗；
  - **渐进逐字歌词**：优先源高分 LRC 快速上屏 + 逐字源平滑无感升级，`GlyphSprite` R8 字形级水平扫字、柔光羽化、双层辉光、非活跃景深模糊，内置平台占位译文过滤与零依赖常用繁转简；
  - **音频、频谱与指标**：WASAPI 捕获与同名物理端点自动迁移、9 款单 Pass 频谱样式（默认跟随 HCT 强调色、暂停归零 0 FPS 停帧）、6 款系统性能指标（CPU / 内存 / GPU / 网络，支持 Cycle / Split）及 9 种外设 HID 电量读取。
- **独立双形态计时器（任务栏计时器 ↔ 桌面计时器卡）**：
  - 独立于媒体栏常驻（无媒体或媒体岛隐藏时不连带消失），支持倒计时、番茄钟与正计时（切换模式仅复位至就绪态不误走表）；
  - 支持左键启停、滚轮快速调时、右键快捷预设、独立精简编辑态与原生 Acrylic 到期提醒浮窗。
- **桌面多卡片协同**：
  - 桌面媒体卡与桌面计时器卡同屏并存，支持 `Win+D` 显示桌面免疫（稳留桌面可见，普通窗口回前台后自然退回底层）；
  - 支持双向边缘/中心线/12 DIP 间距吸附（按住 `Alt` 临时禁用）、新开防完全重叠偏移、8 向缩放、置顶锁定，以及桌面媒体卡滚轮浏览全行歌词并点击跳转进度。
- **单文件交付、进程隔离、安全模式与可诊断性**：
  - 统一交付单可执行文件 `AF-Desktop.exe`（默认单常驻进程内嵌 `af-runtime` 后台线程与 `af-host` 渲染宿主；隐藏角色按需调度 `--settings` 短生命周期 GPUI 控制中心、`--runtime` 独立后端、`--cli` `--json` 诊断 CLI、`--licenses` 内置开源许可声明与 `--safe-mode` 恢复入口），工作区内仍保持 `af-runtime`/`af-host`/`af-settings`/`af-cli` 与按需外部插件的模块化 crate 边界，具体架构见 [docs/architecture.md](docs/architecture.md)；
  - 连续启动崩溃自动退回零插件依赖的极简原生安全模式恢复窗（禁用插件、备份并恢复默认配置、导出白名单脱敏 JSONL 诊断包）。

### 分发与兼容性变更 (Changed)

- **单文件开箱即用与极简便携包闭环**：双击 `AF-Desktop.exe` 即用（编译内嵌品牌图标与开源许可声明、无控制台黑框、单实例互斥锁、任务管理器仅 1 个常驻进程）；新增 `[profile.dist]` 与极简 2 文件便携发行包 `AF-Desktop-v2.0.0-win64-portable.zip`（仅含 `AF-Desktop.exe` 与 `LICENSE`，附 `SHA256SUMS.txt`）。
- **只读安装目录与独立用户数据目录**：配置、歌词缓存与诊断日志统一写入 `%LOCALAPPDATA%\AF-Desktop`（不再读写程序所在目录，亦不触碰旧版 `%LOCALAPPDATA%\AFMediaBar`），同时适配 GitHub 开源便携分发与未来 Microsoft Store / Steam 商店渠道。

### 性能与质量基线 (Verified)

- **内存稳定性门禁**：50 次连续切歌内存门禁实测 `+0.05 / +0.04 MiB`。
- **静止零帧提交**：静止、暂停、窗口遮挡或全屏应用遮盖时 `0` 新增帧提交；按需共享流在 `0` 订阅时自动停采并释放 PDH 计数器。
- **离屏像素门禁**：Release 离屏像素门禁 `89/89` 全通过（4 确定性 + 81 探针 + 4 无障碍，`layout_ok: true`，详见 [docs/STATUS.md](docs/STATUS.md)）。
