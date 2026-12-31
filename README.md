<!-- Banner slot: add docs/images/banner.webp and uncomment the block below
<p align="center">
  <img src="docs/images/banner.webp" width="100%" alt="AF-Desktop">
</p>
-->

<div align="center">

# AF-Desktop

面向 Windows 11 的模块化、低占用原生 Rust 桌面工具箱（简称 **AFD**）

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue?style=flat-square" alt="许可证: GPL-3.0-only"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/af-desktop/AF-Desktop/ci.yml?style=flat-square&amp;label=CI&amp;branch=main" alt="CI 状态"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2011%20x64-0078d4?style=flat-square" alt="支持平台: Windows 11 x64">
  <a href="https://github.com/af-desktop/AF-Desktop/releases"><img src="https://img.shields.io/badge/v2.0.0-%E5%8D%B3%E5%B0%86%E5%8F%91%E5%B8%83-f59e0b?style=flat-square" alt="v2.0.0: 即将发布"></a>
  <a href="#下载与获取"><img src="https://img.shields.io/badge/Microsoft%20Store-%E5%8D%B3%E5%B0%86%E4%B8%8A%E7%BA%BF-0078d4?style=flat-square" alt="Microsoft Store: 即将上线"></a>
  <a href="#下载与获取"><img src="https://img.shields.io/badge/Steam-%E5%8D%B3%E5%B0%86%E4%B8%8A%E7%BA%BF-1b2838?style=flat-square" alt="Steam: 即将上线"></a>
</p>

简体中文 · [English](README.en-US.md)

[核心亮点](#核心亮点) · [下载与获取](#下载与获取) · [安装与卸载](#安装与卸载) · [旧版迁移](#旧版迁移) · [本地构建](#本地构建) · [隐私与安全](#隐私与安全) · [更新日志](CHANGELOG.md) · [参与贡献](CONTRIBUTING.md) · [报告问题](https://github.com/af-desktop/AF-Desktop/issues/new?template=bug_report.yml)

</div>

> [!IMPORTANT]
> **重构版 AF-Desktop（`v2.0.0`）即将发布！**
>
> 原仓库 **AF-Media-Bar** 已更名为 **AF-Desktop**，当前正在进行 `v2.0.0` 全面原生 Rust 重写版的最终实机签收（预编译安装包尚未发布）。
> - 点右上角 **Star** 与 **Watch → Custom → Releases** 第一时间获取 `v2.0.0` 发版通知，或前往 [Discussions](https://github.com/af-desktop/AF-Desktop/discussions) 交流与投票插件优先级。
> - 开发者现可按下方 [本地构建](#本地构建) 指引先行编译体验 `v2.0.0`。
> - 前代 C# / WPF 版 **AF Media Bar（`v1.8.1`）** 已归档在同仓库 [`legacy/v1.8.1-wpf`](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf) 分支，历史安装包仍可在 [Releases（`v1.8.1`）](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1) 下载。

**AF-Desktop（AFD）** 是原 [AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf) 的全面原生 Rust 重写与模块化升级（`v2.0.0`），基于 `wgpu`（DX12 + DirectComposition）+ `glyphon` + `taffy` + `GPUI Kit` 构建。项目以**单可执行文件 `AF-Desktop.exe`** 交付，采用“**单常驻轻核心 + 按需短生命周期设置/插件子进程**”架构，在不注入系统进程、静止零帧提交的前提下，将任务栏组件、桌面多卡片、独立双形态计时器与共享皮肤设计令牌（Design Token）统一到同一套事件驱动底座上。

## 核心亮点

- **原生低占用与可验证基线**：桌面与任务栏表面基于自研 `af-render`（`wgpu` DX12 + DirectComposition + `glyphon` + `taffy`）按需局部重绘；**静止、暂停、遮挡或全屏应用覆盖时 0 新增帧提交**（按需共享流与可见性租约，0 订阅自动停采并释放 PDH 计数器）。工程门禁实测：**50 次连续切歌内存门禁 `+0.05 / +0.04 MiB`**，Release 离屏像素门禁 **`89/89`**（4 确定性 + 81 探针 + 4 无障碍，`layout_ok: true`）。
- **零注入、不替换原生任务栏**：以当前标准用户权限运行，**不注入 `explorer.exe`**、不替换或钩挂 Windows 原生任务栏；支持多屏 DPI、4 种对齐自动避障让位与 Explorer 重启自恢复；所有配置、缓存与脱敏日志统一写入 `%LOCALAPPDATA%\AF-Desktop`（完整兼容只读安装目录）。
- **双核心实用模块与统一原生材质**：
  - **媒体控制工具（任务栏媒体栏 ↔ 桌面媒体卡）**：SMTC 隔离进程与本地主流播放器会话/队列接管、多源渐进匹配逐字歌词（字形级扫字/柔光羽化/辉光、译文/音译与零依赖繁转简）、WASAPI 频谱（9 款单 Pass 样式）与系统性能指标（6 款样式 + 外设 HID 电量）、栏内/栏外悬停控制与封面预览。
  - **独立计时器工具（任务栏计时器 ↔ 桌面计时器卡）**：独立于媒体栏常驻（无媒体或隐藏媒体栏时不连带隐藏），支持倒计时、番茄钟与正计时，鼠标点击启停、滚轮快速调时与原生 Acrylic 到期提醒。
  - **多岛拆合与多卡协同**：任务栏支持 `Shift` + 拖拽拆分为多独立岛与物理槽位换序；桌面多卡片支持 `Win+D` 显示桌面保持可见、边缘/中心线吸附与置顶锁；全表面与 `GPUI Kit` 设置中心共享唯一 `af-skin` 设计令牌、Win11 原生 Acrylic / Mica 磨砂材质、HCT 封面动态取色与系统深浅色/高对比实时热同步。
- **单文件交付、进程隔离与内建安全模式**：日常运行仅需双击单个 `AF-Desktop.exe`，平时任务管理器仅驻留 **1 个核心进程**（进程内后台线程托管唯一后端 `af-runtime`，主线程承载 `af-host` 渲染宿主）；GPUI 设置中心（`--settings`）按需拉起并在关闭窗口后自动退出，外部扩展插件（见 [插件架构](docs/design/plugins.md)）进程级隔离、未启用零占用；连续启动崩溃自动退回零插件依赖的原生安全模式恢复窗（禁用插件、备份并恢复默认配置、一键导出诊断包）。

## 下载与获取

AF-Desktop 坚持透明真诚的双渠道策略：**GitHub 开源版与商店版功能 100% 一致，绝不人为设卡或阉割开源版**。你可以完全免费使用 GitHub 发行版或自行编译，也可以在商店版上线后按需选择省心自动更新渠道支持项目持续维护。

| 维度 | GitHub 开源版 | 商店便利版（Microsoft Store / Steam） |
| --- | --- | --- |
| **价格与授权** | **免费开源**（[GPL-3.0-only](LICENSE)） | 付费便利版（**即将上线**，支持独立开发者长期维护） |
| **功能范围** | **100% 完整功能**（无任何功能限制或阉割） | **100% 完整功能**（与 GitHub 版完全一致） |
| **获取与安装** | **即将发布**：发版后从 [GitHub Releases](https://github.com/af-desktop/AF-Desktop/releases) 下载 `AF-Desktop-v2.0.0-win64-portable.zip`（附 `SHA256SUMS.txt`）解压即用；当前 Releases 仍提供归档版 [`v1.8.1`](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1)，也可先从源码构建 `v2.0.0` | 平台一键安装，享有商店原生签名信任与沙箱/目录管理 |
| **更新方式** | 检查更新后跳转 GitHub Releases 手动下载替换 | 跟随 Microsoft Store / Steam 客户端后台自动更新 |

## 安装与卸载

- **开箱即用（`v2.0.0` 即将发布）**：发版后下载 `AF-Desktop-v2.0.0-win64-portable.zip` 并校验 `SHA256SUMS.txt`（便携包极简仅含 **`AF-Desktop.exe`** 与 **`LICENSE`**，品牌图标与第三方开源声明均已编译内嵌，可通过 `AF-Desktop.exe --licenses` 查看；当前可先下载归档版 [`v1.8.1`](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1) 或从源码构建 `v2.0.0`）。解压到任意目录后**直接双击 `AF-Desktop.exe` 即可使用**——无控制台黑框、内建单实例互斥锁，平时任务管理器仅驻留 **1 个 `AF-Desktop.exe` 进程**；右键任务栏组件或系统托盘图标按需拉起设置中心（`--settings` 短生命周期子进程，关闭后自动释放退出）；进阶/排障还提供 `--runtime`、`--cli`、`--licenses`、`--safe-mode` 隐藏角色。
- **手动更新（GitHub 便携版）**：在系统托盘右键退出 AF-Desktop，将新版便携包中的 `AF-Desktop.exe` 与 `LICENSE` 解压覆盖原目录后重新运行 `AF-Desktop.exe`。存放在 `%LOCALAPPDATA%\AF-Desktop` 的个人配置与歌词缓存会自动保留。
- **干净卸载**：若开启了开机自启，先在设置中心关闭开机自启并从托盘退出程序；随后删除程序解压目录即可。如需彻底清除个人设置、缓存与诊断日志，一并删除 `%LOCALAPPDATA%\AF-Desktop` 目录，无系统文件污染。

## 旧版迁移

前代 C# / WPF 版 [AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf)（`v1.8.1`）已归档至本仓库 `legacy/v1.8.1-wpf` 分支（历史安装包保留在 [Releases](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1)）。`AF-Desktop v2.0.0` 使用独立的 `%LOCALAPPDATA%\AF-Desktop` 数据目录，**不会读取、覆盖或破坏**旧版 `%LOCALAPPDATA%\AFMediaBar` 配置（首次体验新版前建议先退出旧版 `AFMediaBar.exe`，避免任务栏视觉叠加）。

进程变化、功能对照与常见问题请查阅 **[旧版迁移指南（docs/MIGRATION.md）](docs/MIGRATION.md)**，完整版本演进记录见 **[CHANGELOG.md](CHANGELOG.md)**。

## 本地构建

### 架构概览

完整模块边界、路线图与工程基线详见 [docs/architecture.md](docs/architecture.md)、[docs/ROADMAP.md](docs/ROADMAP.md)、[docs/STATUS.md](docs/STATUS.md) 与 [docs/decisions/README.md](docs/decisions/README.md)：

```text
apps/     统一交付入口 af-desktop（输出单文件 AF-Desktop.exe，内置默认单进程及 --settings/--runtime/--cli/--licenses/--safe-mode 隐藏角色）与模块化应用包（af-runtime / af-host / af-settings / af-cli）
crates/   共享库：纯领域库（audio/media/lyrics/taskbar/components/skin/motion）、视觉库（af-render/af-widgets）、协议通信（af-contract/af-wire/af-client）、诊断（af-diagnostics）
tools/    工具链环境、分层门禁校验与发行打包脚本（rust-env.ps1 / dev.ps1 / package-release.ps1）
docs/     架构设计、迁移指南、路线图、ADR 与测试/发布规范
```

### 环境与构建命令

- **系统与工具链**：Windows 11 x64、PowerShell 7、Visual Studio Build Tools 2022/2026（含 MSVC x64 组件）、Windows 11 SDK（`10.0.22000.0` 及以上）
- **Rust 版本**：锁定于 [rust-toolchain.toml](rust-toolchain.toml)

```powershell
# 1. 首次准备/校验锁定 Rust 工具链（含 clippy / rustfmt）
pwsh -NoProfile -File .\tools\dev.ps1 -Action Bootstrap

# 2. 日常局部快检与文档链接检查
pwsh -NoProfile -File .\tools\dev.ps1 -Action Quick -Package af-contract
pwsh -NoProfile -File .\tools\dev.ps1 -Action Docs

# 3. 完整门禁检查与全量收口（执行 Full 前请先退出正在运行的宿主与后端）
pwsh -NoProfile -File .\tools\dev.ps1 -Action Check
pwsh -NoProfile -File .\tools\dev.ps1 -Action Full

# 4. 打包便携发行版（输出便携 zip 与 SHA256SUMS.txt）
pwsh -NoProfile -File .\tools\package-release.ps1
```

手工执行 `cargo` 命令前可先运行 `. .\tools\rust-env.ps1` 自动加载 MSVC、Windows SDK 与锁定工具链环境。

## 隐私与安全

- **无遥测、无广告、无账号系统**：媒体控制、WASAPI 音频捕获、频谱计算与计时器均在本机离线运行。
- **按需透明联网**：仅在启用在线歌词检索、Apple Music 原名回查或手动检查更新元数据时发起网络请求；各在线歌词源与代理均可独立开关配置。
- **白名单日志脱敏**：生产日志统一走 `af-diagnostics` 结构化 JSONL，不落盘密钥、完整用户目录路径或媒体标题原文（详见 [docs/design/observability.md](docs/design/observability.md)）。
- **最小权限与漏洞响应**：以当前用户权限运行，不注入 `explorer.exe`。如发现安全隐患，请按 [SECURITY.md](SECURITY.md) 私下报告。

## 参与贡献

欢迎阅读 [CONTRIBUTING.md](CONTRIBUTING.md)、[docs/testing-guidelines.md](docs/testing-guidelines.md) 与 [docs/release-checklist.md](docs/release-checklist.md)，也欢迎通过 [Bug 反馈](https://github.com/af-desktop/AF-Desktop/issues/new?template=bug_report.yml) 或 [功能建议](https://github.com/af-desktop/AF-Desktop/issues/new?template=feature_request.yml) 参与共建。

## 开源许可与致谢

主仓库自 Rust 重写 `v2.0.0` 起以 **[GPL-3.0-only](LICENSE)** 许可证发布（前代 C# / WPF 版 [AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf) `v1.8.1` 已归档至本仓库 `legacy/v1.8.1-wpf` 分支，保留原 MIT 许可证）。第三方依赖与设计参考声明详见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。

感谢以下开源项目提供的灵感与生态支持：

- [AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf)：前代 WPF 实现与媒体/歌词交互体验基线。
- [Lyricify-Lyrics-Helper](https://github.com/WXRIW/Lyricify-Lyrics-Helper)：歌词格式解析与容器解码参考。
- [Visage](https://github.com/VitalAudio/visage)：`af-render` 2D 渲染管线与视觉效果核对参考。
- [wgpu](https://github.com/gfx-rs/wgpu)、[GPUI Kit](https://github.com/longbridge/gpui-kit)、[glyphon](https://github.com/grovesNL/glyphon)、[taffy](https://github.com/DioxusLabs/taffy)、[windows-rs](https://github.com/microsoft/windows-rs) 等优秀的 Rust 开源生态项目。
