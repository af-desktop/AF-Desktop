<p align="center">
  <img src="docs/images/banner.webp" width="100%" alt="AF-Desktop">
</p>

<div align="center">

# AF-Desktop

轻量、有创意的 Windows 原生任务栏与桌面组件（原 AF Media Bar）

零注入 · 注重实用，按需安装媒体歌词、计时器、系统监控等扩展。

<p>
  <a href="https://github.com/af-desktop/AF-Desktop/releases"><img src="https://img.shields.io/badge/v2.0.0-%E5%8D%B3%E5%B0%86%E5%8F%91%E5%B8%83-f59e0b?style=flat-square" alt="v2.0.0 即将发布"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/releases"><img src="https://img.shields.io/github/downloads/af-desktop/AF-Desktop/total?style=flat-square&amp;label=%E4%B8%8B%E8%BD%BD%E9%87%8F" alt="下载量"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/%E8%AE%B8%E5%8F%AF%E8%AF%81-GPL--3.0--only-blue?style=flat-square" alt="许可证: GPL-3.0-only"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/af-desktop/AF-Desktop/ci.yml?style=flat-square&amp;label=CI&amp;branch=main" alt="CI 状态"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/stargazers"><img src="https://img.shields.io/github/stars/af-desktop/AF-Desktop?style=flat-square&amp;label=Stars&amp;color=gold" alt="Stars"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/forks"><img src="https://img.shields.io/github/forks/af-desktop/AF-Desktop?style=flat-square&amp;label=Forks" alt="Forks"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/graphs/contributors"><img src="https://img.shields.io/github/contributors/af-desktop/AF-Desktop?style=flat-square&amp;label=%E8%B4%A1%E7%8C%AE%E8%80%85" alt="贡献者"></a>
  <img src="https://img.shields.io/badge/Windows%2011%20%7C%20Win10%20%E9%80%82%E9%85%8D%E4%B8%AD-x64-0078d4?style=flat-square" alt="Windows 11 | Win10 适配中 x64">
</p>

简体中文 · [English](README.en-US.md)

[核心能力](#核心能力) · [运行演示](#运行演示) · [下载与获取](#下载与获取) · [旧版迁移](#旧版迁移) · [开发与参与贡献](#开发与参与贡献) · [讨论与求助](https://github.com/af-desktop/AF-Desktop/discussions) · [报告问题](https://github.com/af-desktop/AF-Desktop/issues/new?template=bug_report.yml)

</div>

> [!IMPORTANT]
> **`AF-Desktop v2.0.0` 即将发布**：原生 Rust 重写版正在最终收尾，点右上角 **Star** 与 **Watch → Releases** 获取发版通知，欢迎前往 [Discussions](https://github.com/af-desktop/AF-Desktop/discussions) 交流反馈。
>
> 前代 C# / WPF 版 **AF Media Bar（`v1.8.1`）** 已归档至 [`legacy/v1.8.1-wpf`](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf) 分支，历史安装包可在 [Releases（`v1.8.1`）](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1) 获取。

## 核心能力

- **任务栏媒体控制与歌词**：在任务栏或桌面直接听歌、切歌、控音，支持逐字歌词与音频频谱。
- **独立双形态计时器**：支持倒计时、番茄钟与正计时，可单独常驻任务栏或以桌面卡片形态独立运行。
- **按需扩展与系统监控**：支持独立系统性能监控等按需插件，未启用零后台占用，任务栏多岛自由拆合。
- **零注入单文件原生体验**：单文件运行，不注入也不替换原生任务栏，自动贴合系统深浅色与磨砂材质，静止与完全遮挡时零额外绘制。

## 运行演示

> `v2.0.0` 实机演示动图与介绍视频即将上线，敬请期待。

<!-- Demo slot: add demo assets under docs/images/ and uncomment the block below
<p align="center">
  <img src="docs/images/demo.gif" width="80%" alt="AF-Desktop 实际运行演示">
</p>

[观看 Bilibili 介绍视频](https://www.bilibili.com/video/BVxxxxxxxxxx)
-->

## 下载与获取

开源版与商店版 **100% 功能一致**，绝不阉割开源版，按需选择即可：

| 渠道 | 费用与授权 | 功能范围 | 安装与更新 |
| --- | --- | --- | --- |
| **GitHub 开源版** | 免费开源（[GPL-3.0-only](LICENSE)） | 100% 完整功能 | 发版后在 [GitHub Releases](https://github.com/af-desktop/AF-Desktop/releases) 下载便携包解压即用，手动替换更新 |
| **Microsoft Store / Steam** | 即将上线，一次性买断支持维护 | 100% 完整功能 | 商店一键安装，随平台后台自动更新 |

### 安装、更新与卸载

- **安装**：解压便携包后直接双击单文件 `AF-Desktop.exe` 运行，无需额外运行时，右键组件或托盘图标打开设置。
- **更新**：从系统托盘退出后覆盖新版 `AF-Desktop.exe` 即可，位于 `%LOCALAPPDATA%\AF-Desktop` 的个人配置与缓存自动保留。
- **卸载**：关闭开机自启并退出后删除程序目录即可；如需彻底清理配置与缓存，一并删除 `%LOCALAPPDATA%\AF-Desktop`。

## 旧版迁移

`AF-Desktop v2.0.0` 使用独立的 `%LOCALAPPDATA%\AF-Desktop` 数据目录，不会覆盖旧版 `AF Media Bar` 配置（首次运行前请先退出旧版 `AFMediaBar.exe`）。详细变化对照与版本记录见 [旧版迁移指南](docs/MIGRATION.md) 与 [CHANGELOG.md](CHANGELOG.md)。

## 隐私与安全

- 无遥测、无广告、无账号系统，媒体控制、频谱与计时器均在本机离线运行。
- 仅在启用在线歌词检索或手动检查更新时按需联网，所有在线歌词源均可在设置中单独关闭。
- 以当前标准用户权限运行且不注入系统进程；安全问题请按 [SECURITY.md](SECURITY.md) 私下报告。

## 开发与参与贡献

欢迎阅读 [CONTRIBUTING.md](CONTRIBUTING.md) 参与共建；架构设计、模块边界与当前开发进度见 [docs/architecture.md](docs/architecture.md) 与 [docs/STATUS.md](docs/STATUS.md)。

<details>
<summary>展开查看本地构建命令（Windows 11 x64 + MSVC + PowerShell 7）</summary>

```powershell
# 准备锁定 Rust 工具链（见 rust-toolchain.toml）
pwsh -NoProfile -File .\tools\dev.ps1 -Action Bootstrap

# 日常局部快检与文档链接校验
pwsh -NoProfile -File .\tools\dev.ps1 -Action Quick -Package af-contract
pwsh -NoProfile -File .\tools\dev.ps1 -Action Docs

# 完整检查、全量收口与便携版打包
pwsh -NoProfile -File .\tools\dev.ps1 -Action Check
pwsh -NoProfile -File .\tools\dev.ps1 -Action Full
pwsh -NoProfile -File .\tools\package-release.ps1
```

</details>

## Star 历史

<a href="https://www.star-history.com/?repos=af-desktop%2FAF-Desktop&amp;type=date&amp;legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=af-desktop/AF-Desktop&amp;type=date&amp;theme=dark&amp;legend=top-left">
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=af-desktop/AF-Desktop&amp;type=date&amp;legend=top-left">
    <img src="https://api.star-history.com/chart?repos=af-desktop/AF-Desktop&amp;type=date&amp;legend=top-left" width="100%" alt="AF-Desktop Star 历史">
  </picture>
</a>

## 致谢

### 贡献者

感谢所有参与贡献的开发者。

[![AF-Desktop 贡献者](https://contrib.nn.ci/api?repo=af-desktop/AF-Desktop&cols=12&radius=24&no_bot=true)](https://github.com/af-desktop/AF-Desktop/graphs/contributors)

### 开源项目

本项目以 [GPL-3.0-only](LICENSE) 开源发布，第三方许可声明见 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。感谢以下优秀开源项目的灵感与支持：

- [FluentFlyout](https://github.com/unchihugo/FluentFlyout) · [Lyricify-Lyrics-Helper](https://github.com/WXRIW/Lyricify-Lyrics-Helper) · [TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics) · [Visage](https://github.com/VitalAudio/visage)
- [wgpu](https://github.com/gfx-rs/wgpu) · [GPUI Kit](https://github.com/longbridge/gpui-kit) · [glyphon](https://github.com/grovesNL/glyphon) · [taffy](https://github.com/DioxusLabs/taffy) · [windows-rs](https://github.com/microsoft/windows-rs)

## 赞助

如果 AF-Desktop 对你有帮助，欢迎请作者喝杯咖啡。**大于 10 元的赞助可以进入赞助者名单，请在备注中留下 ID。**

<div align="center">

| 微信 | 支付宝 |
| :---: | :---: |
| <img src="docs/assets/sponsor/wechat-pay.png" alt="微信收款码" width="220"> | <img src="docs/assets/sponsor/alipay-pay.png" alt="支付宝收款码" width="220"> |

</div>
