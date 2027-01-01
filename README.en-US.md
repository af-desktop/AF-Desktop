<p align="center">
  <img src="docs/images/banner.webp" width="100%" alt="AF-Desktop">
</p>

<div align="center">

# AF-Desktop

Lightweight, expressive native taskbar & desktop widgets for Windows *(formerly AF Media Bar)*

Zero-injection · Practical at the core — install media & lyrics, timers, system monitors, and more on demand.

<p>
  <a href="https://github.com/af-desktop/AF-Desktop/releases"><img src="https://img.shields.io/badge/v2.0.0-Coming%20Soon-f59e0b?style=flat-square" alt="v2.0.0 Coming Soon"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/releases"><img src="https://img.shields.io/github/downloads/af-desktop/AF-Desktop/total?style=flat-square&amp;label=Downloads" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue?style=flat-square" alt="License: GPL-3.0-only"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/af-desktop/AF-Desktop/ci.yml?style=flat-square&amp;label=CI&amp;branch=main" alt="CI Status"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/stargazers"><img src="https://img.shields.io/github/stars/af-desktop/AF-Desktop?style=flat-square&amp;label=Stars&amp;color=gold" alt="Stars"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/forks"><img src="https://img.shields.io/github/forks/af-desktop/AF-Desktop?style=flat-square&amp;label=Forks" alt="Forks"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/graphs/contributors"><img src="https://img.shields.io/github/contributors/af-desktop/AF-Desktop?style=flat-square&amp;label=Contributors" alt="Contributors"></a>
  <img src="https://img.shields.io/badge/Windows%2011%20%7C%20Win10%20Planned-x64-0078d4?style=flat-square" alt="Windows 11 | Win10 Planned x64">
</p>

[简体中文](README.md) · English

[Features](#features) · [Demo](#demo) · [Download](#download) · [Migration](#migration) · [Development & Contributing](#development-and-contributing) · [Discussions](https://github.com/af-desktop/AF-Desktop/discussions) · [Report Issue](https://github.com/af-desktop/AF-Desktop/issues/new?template=bug_report.yml)

</div>

> [!IMPORTANT]
> **`AF-Desktop v2.0.0` is coming soon**: the native Rust rewrite is in final polish. Click **Star** and **Watch → Releases** to get notified on launch, or join [Discussions](https://github.com/af-desktop/AF-Desktop/discussions) to share feedback.
>
> The legacy C# / WPF **AF Media Bar (`v1.8.1`)** is archived on the [`legacy/v1.8.1-wpf`](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf) branch, with historical binaries available at [Releases (`v1.8.1`)](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1).

## Features

- **Taskbar Media Controls & Lyrics**: Play, control volume, follow word-by-word lyrics, and view audio spectrums right from your taskbar or desktop.
- **Standalone Dual-Form Timer**: Countdown, Pomodoro, and stopwatch modes that live independently on the taskbar or as a desktop card.
- **On-Demand Extensions & System Monitor**: Install modular plugins like the standalone system monitor only when needed—zero background overhead when disabled, with detachable multi-island taskbar layouts.
- **Zero-Injection Single-File Native Craft**: Runs as a single executable without replacing or injecting into the native taskbar, automatically following system themes and frosted materials with zero extra drawing when idle or fully occluded.

## Demo

> `v2.0.0` live demo GIFs and walkthrough video are coming soon.

<!-- Demo slot: add demo assets under docs/images/ and uncomment the block below
<p align="center">
  <img src="docs/images/demo.gif" width="80%" alt="AF-Desktop Live Demo">
</p>

[Watch walkthrough video on Bilibili](https://www.bilibili.com/video/BVxxxxxxxxxx)
-->

## Download

The open-source and Store editions are **100% identical in features**—zero paywalls or artificial limits:

| Channel | Pricing & License | Features | Install & Updates |
| --- | --- | --- | --- |
| **GitHub Open-Source** | Free & Open Source ([GPL-3.0-only](LICENSE)) | 100% full features | Download the portable archive from [GitHub Releases](https://github.com/af-desktop/AF-Desktop/releases) once released; update manually |
| **Microsoft Store / Steam** | Coming soon, one-time purchase to support maintenance | 100% full features | One-click Store install with automatic background updates |

### Install, Update & Uninstall

- **Install**: Extract the portable archive and double-click the single `AF-Desktop.exe`—no extra runtime required; right-click any component or the tray icon to open Settings.
- **Update**: Exit from the system tray and replace `AF-Desktop.exe` with the new version; your settings and caches in `%LOCALAPPDATA%\AF-Desktop` stay intact.
- **Uninstall**: Disable auto-start if enabled, exit from the tray, and delete the app folder; delete `%LOCALAPPDATA%\AF-Desktop` as well to remove all data.

## Migration

`AF-Desktop v2.0.0` uses its own `%LOCALAPPDATA%\AF-Desktop` data directory and never overwrites legacy `AF Media Bar` settings (please exit legacy `AFMediaBar.exe` before first launch). See the [Migration Guide](docs/MIGRATION.md) and [CHANGELOG.md](CHANGELOG.md) for details.

## Privacy & Security

- Zero telemetry, zero ads, and no accounts—media controls, audio spectrums, and timers run locally offline.
- Network requests are opt-in only for online lyric lookup or manual update checks, and every lyric provider can be toggled off individually.
- Runs with standard user privileges without injecting into system processes; report vulnerabilities privately via [SECURITY.md](SECURITY.md).

## Development and Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) to get involved, and see [docs/architecture.md](docs/architecture.md) and [docs/STATUS.md](docs/STATUS.md) for architecture boundaries and live progress.

<details>
<summary>Show local build commands (Windows 11 x64 + MSVC + PowerShell 7)</summary>

```powershell
# Prepare the pinned Rust toolchain (see rust-toolchain.toml)
pwsh -NoProfile -File .\tools\dev.ps1 -Action Bootstrap

# Fast package check and documentation link check
pwsh -NoProfile -File .\tools\dev.ps1 -Action Quick -Package af-contract
pwsh -NoProfile -File .\tools\dev.ps1 -Action Docs

# Full validation, release gate, and portable packaging
pwsh -NoProfile -File .\tools\dev.ps1 -Action Check
pwsh -NoProfile -File .\tools\dev.ps1 -Action Full
pwsh -NoProfile -File .\tools\package-release.ps1
```

</details>

## Star History

<a href="https://www.star-history.com/?repos=af-desktop%2FAF-Desktop&amp;type=date&amp;legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=af-desktop/AF-Desktop&amp;type=date&amp;theme=dark&amp;legend=top-left">
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=af-desktop/AF-Desktop&amp;type=date&amp;legend=top-left">
    <img src="https://api.star-history.com/chart?repos=af-desktop/AF-Desktop&amp;type=date&amp;legend=top-left" width="100%" alt="AF-Desktop Star History">
  </picture>
</a>

## Acknowledgements

### Contributors

Thanks to everyone who has contributed to this project.

[![AF-Desktop Contributors](https://contrib.nn.ci/api?repo=af-desktop/AF-Desktop&cols=12&radius=24&no_bot=true)](https://github.com/af-desktop/AF-Desktop/graphs/contributors)

### Open-Source Projects

Licensed under [GPL-3.0-only](LICENSE); third-party notices are listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). Thanks to these open-source projects for inspiration and ecosystem support:

- [FluentFlyout](https://github.com/unchihugo/FluentFlyout) · [Lyricify-Lyrics-Helper](https://github.com/WXRIW/Lyricify-Lyrics-Helper) · [TaskbarLyrics](https://github.com/ANYNC/TaskbarLyrics) · [Visage](https://github.com/VitalAudio/visage)
- [wgpu](https://github.com/gfx-rs/wgpu) · [GPUI Kit](https://github.com/longbridge/gpui-kit) · [glyphon](https://github.com/grovesNL/glyphon) · [taffy](https://github.com/DioxusLabs/taffy) · [windows-rs](https://github.com/microsoft/windows-rs)

## Sponsor

If AF-Desktop helps you, feel free to buy the author a coffee. **Sponsors over 10 CNY can be listed in the sponsor list—please include your ID in the note.**

<div align="center">

| WeChat Pay | Alipay |
| :---: | :---: |
| <img src="docs/assets/sponsor/wechat-pay.png" alt="WeChat Pay QR Code" width="220"> | <img src="docs/assets/sponsor/alipay-pay.png" alt="Alipay QR Code" width="220"> |

</div>
