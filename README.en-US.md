<!-- Banner slot: add docs/images/banner.webp and uncomment the block below
<p align="center">
  <img src="docs/images/banner.webp" width="100%" alt="AF-Desktop">
</p>
-->

<div align="center">

# AF-Desktop

A modular, low-footprint native Rust desktop utility suite for Windows 11 (**AFD**)

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue?style=flat-square" alt="License: GPL-3.0-only"></a>
  <a href="https://github.com/af-desktop/AF-Desktop/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/af-desktop/AF-Desktop/ci.yml?style=flat-square&amp;label=CI&amp;branch=main" alt="CI Status"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2011%20x64-0078d4?style=flat-square" alt="Platform: Windows 11 x64">
  <a href="https://github.com/af-desktop/AF-Desktop/releases"><img src="https://img.shields.io/badge/v2.0.0-Coming%20Soon-f59e0b?style=flat-square" alt="v2.0.0: Coming Soon"></a>
  <a href="#download"><img src="https://img.shields.io/badge/Microsoft%20Store-Coming%20Soon-0078d4?style=flat-square" alt="Microsoft Store: Coming Soon"></a>
  <a href="#download"><img src="https://img.shields.io/badge/Steam-Coming%20Soon-1b2838?style=flat-square" alt="Steam: Coming Soon"></a>
</p>

[简体中文](README.md) · English

[Highlights](#highlights) · [Download](#download) · [Usage & Uninstall](#usage-and-uninstall) · [Migration](#migrating-from-v181) · [Build from Source](#building-from-source) · [Privacy & Security](#privacy-and-security) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Report Issue](https://github.com/af-desktop/AF-Desktop/issues/new?template=bug_report.yml)

</div>

> [!IMPORTANT]
> **The ground-up Rust rewrite `AF-Desktop v2.0.0` is coming soon!**
>
> This repository has been renamed from **AF-Media-Bar** to **AF-Desktop**. `v2.0.0` is currently in final real-machine sign-off (prebuilt binaries are not published yet).
> - Click **Star** and **Watch → Custom → Releases** to get notified when `v2.0.0` drops, or join [Discussions](https://github.com/af-desktop/AF-Desktop/discussions) to share feedback and vote on plugin priorities.
> - Developers can already build `v2.0.0` from source using the [Building from Source](#building-from-source) guide below.
> - The legacy C# / WPF **AF Media Bar (`v1.8.1`)** is archived on the [`legacy/v1.8.1-wpf`](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf) branch, and its releases remain available at [GitHub Releases (`v1.8.1`)](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1).

**AF-Desktop (AFD)** is a ground-up native Rust rewrite and modular evolution (`v2.0.0`) of [AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf), built with `wgpu` (DX12 + DirectComposition), `glyphon`, `taffy`, and `GPUI Kit`. Delivered as a **single executable (`AF-Desktop.exe`)** with a **"single resident core + on-demand short-lived settings/plugin child processes"** architecture, AFD unifies taskbar islands, multi-card desktop widgets, a dual-form timer, and shared design tokens on a single event-driven foundation—without process injection and with zero frame submissions when idle.

## Highlights

- **Low Footprint & Verified Engineering Baselines**: Taskbar and desktop surfaces are powered by `af-render` (`wgpu` DX12 + DirectComposition + `glyphon` + `taffy`) with dirty-region partial redraws. **0 new frame submissions when idle, paused, occluded, or covered by fullscreen apps** (demand-driven shared streams and visibility leases automatically stop sampling and release PDH counters when subscriber count hits zero). Verified baselines: **`+0.05 / +0.04 MiB` across the 50-track-switch memory gate** and **`89/89` on the Release offscreen pixel gate** (4 deterministic + 81 probe + 4 accessibility checks, `layout_ok: true`).
- **Zero Injection, Native Taskbar Friendly**: Runs with standard current-user privileges, **never injects into `explorer.exe`**, and never replaces the native Windows taskbar. Supports per-monitor DPI, 4 alignment modes with automatic obstacle avoidance, and automatic recovery across Explorer restarts. All settings, lyric caches, and redacted logs live under `%LOCALAPPDATA%\AF-Desktop` (fully compatible with read-only installation directories).
- **Two Core Utility Modules & Unified Native Materials**:
  - **Media Controls (Taskbar Media Bar ↔ Desktop Media Card)**: Isolated SMTC worker and local player session/queue integration, progressive multi-source word-by-word lyrics (per-glyph sweep, feathering, glow, translation/romanization, and zero-dependency Traditional-to-Simplified Chinese conversion), WASAPI audio spectrum (9 single-pass styles), system metrics (6 styles + peripheral HID battery levels), inline/external hover controls, and cover art preview.
  - **Standalone Timer (Taskbar Timer ↔ Desktop Timer Card)**: Runs independently of the Media Bar (stays visible even when no media is playing or the media island is hidden), supporting countdown, Pomodoro, and stopwatch modes with click/wheel shortcuts and native Acrylic completion alerts.
  - **Multi-Island & Multi-Card Synergy**: `Shift` + drag on the taskbar to split modules into independent islands or reorder physical slots; desktop cards stay visible across `Win+D` (Show Desktop), snap to edges/centerlines, and support pin-on-top. Every surface—including the `GPUI Kit` Settings Center—shares `af-skin` tokens, native Windows 11 Acrylic/Mica backdrops, HCT cover-art dynamic theming, and real-time light/dark/high-contrast sync.
- **Single-Executable Delivery, Isolation & Built-in Safe Mode**: Ships as a single `AF-Desktop.exe` keeping just **1 resident process** in Task Manager (embedded `af-runtime` background thread as sole settings writer + `af-host` render host); the GPUI Settings Center (`--settings`) launches on demand and exits cleanly after closing, while external plugins (see [Plugin Architecture](docs/design/plugins.md)) run in isolated processes with zero overhead when disabled. Consecutive startup crashes automatically fall back to a zero-plugin native Safe Mode recovery dialog (disable plugins, back up & reset defaults, or export diagnostic bundles).

## Download

AF-Desktop follows an honest, no-paywall dual-channel model: **the open-source GitHub edition and the upcoming Store editions have 100% identical features—zero feature gating or artificial restrictions**. Choose the free GitHub portable release (or build from source), or pick a Store edition once available for one-click convenience and automatic updates while supporting ongoing independent development.

| Dimension | GitHub Open-Source Edition | Store Convenience Edition (Microsoft Store / Steam) |
| --- | --- | --- |
| **Pricing & License** | **Free & Open Source** ([GPL-3.0-only](LICENSE)) | Paid convenience option (**Coming Soon**, supports long-term maintenance) |
| **Feature Set** | **100% Full Features** (no artificial limits or paywalls) | **100% Full Features** (identical to the GitHub edition) |
| **Installation** | **Coming Soon**: Once released, download `AF-Desktop-v2.0.0-win64-portable.zip` (with `SHA256SUMS.txt`) from [GitHub Releases](https://github.com/af-desktop/AF-Desktop/releases); archived [`v1.8.1`](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1) remains available there, or build `v2.0.0` from source | One-click install with native platform trust and managed directories |
| **Updates** | Update check opens GitHub Releases for manual download | Seamless background auto-updates via Microsoft Store / Steam |

## Usage and Uninstall

- **Out-of-the-Box Launch (`v2.0.0` Coming Soon)**: Once released, download `AF-Desktop-v2.0.0-win64-portable.zip` and verify `SHA256SUMS.txt` (the portable archive contains only **`AF-Desktop.exe`** and **`LICENSE`**; brand icons and third-party notices are compiled in and viewable via `AF-Desktop.exe --licenses`; until then, download archived [`v1.8.1`](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1) or build `v2.0.0` from source). Extract to any folder and **double-click `AF-Desktop.exe`**. It runs without a console window, enforces a single-instance mutex, and keeps just **1 resident process** in Task Manager. Right-click a taskbar island or the system tray icon to launch the short-lived `--settings` window on demand (which exits automatically after closing); hidden roles `--runtime`, `--cli`, `--licenses`, and `--safe-mode` remain available for diagnostics and recovery.
- **Manual Update (GitHub Portable)**: Exit AF-Desktop from the system tray, extract the new `AF-Desktop.exe` and `LICENSE` over your application folder, and launch `AF-Desktop.exe` again. Your settings and caches in `%LOCALAPPDATA%\AF-Desktop` remain intact.
- **Clean Uninstall**: Disable "Launch at startup" in Settings if enabled, exit AF-Desktop from the system tray, and delete the extracted folder. To remove all personal configurations, caches, and logs as well, delete `%LOCALAPPDATA%\AF-Desktop`.

## Migrating from v1.8.1

The legacy C# / WPF [AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf) (`v1.8.1`) is archived on this repository's `legacy/v1.8.1-wpf` branch (historical releases remain available at [GitHub Releases](https://github.com/af-desktop/AF-Desktop/releases/tag/v1.8.1)). `AF-Desktop v2.0.0` stores its data exclusively under `%LOCALAPPDATA%\AF-Desktop` and **never overwrites or modifies** your existing `%LOCALAPPDATA%\AFMediaBar` folder (please exit legacy `AFMediaBar.exe` before launching `AF-Desktop` so both bars do not overlap on the taskbar).

See the **[Migration Guide (docs/MIGRATION.md)](docs/MIGRATION.md)** for process changes, feature parity tables, and FAQs, and **[CHANGELOG.md](CHANGELOG.md)** for release notes.

## Building from Source

### Repository Layout

For detailed module boundaries, roadmap, and live engineering status, see [docs/architecture.md](docs/architecture.md), [docs/ROADMAP.md](docs/ROADMAP.md), [docs/STATUS.md](docs/STATUS.md), and [docs/decisions/README.md](docs/decisions/README.md):

```text
apps/     Unified entry af-desktop (produces single AF-Desktop.exe with default single-process mode and hidden --settings/--runtime/--cli/--licenses/--safe-mode roles) plus modular app crates (af-runtime / af-host / af-settings / af-cli)
crates/   Shared crates: pure domain crates (audio/media/lyrics/taskbar/components/skin/motion), visuals (af-render/af-widgets), IPC contracts (af-contract/af-wire/af-client), diagnostics (af-diagnostics)
tools/    Toolchain setup, layered quality gates, and release packaging scripts (rust-env.ps1 / dev.ps1 / package-release.ps1)
docs/     Architecture, migration guide, roadmap, ADRs, and testing/release guidelines
```

### Prerequisites & Commands

- **Environment**: Windows 11 x64, PowerShell 7, Visual Studio Build Tools 2022/2026 (MSVC x64 workload), Windows 11 SDK (`10.0.22000.0` or newer)
- **Rust Toolchain**: Pinned in [rust-toolchain.toml](rust-toolchain.toml)

```powershell
# 1. Install or verify the pinned Rust toolchain (including clippy and rustfmt)
pwsh -NoProfile -File .\tools\dev.ps1 -Action Bootstrap

# 2. Fast package check and documentation link check
pwsh -NoProfile -File .\tools\dev.ps1 -Action Quick -Package af-contract
pwsh -NoProfile -File .\tools\dev.ps1 -Action Docs

# 3. Full pre-merge checks and release gate (exit running host/runtime before Full)
pwsh -NoProfile -File .\tools\dev.ps1 -Action Check
pwsh -NoProfile -File .\tools\dev.ps1 -Action Full

# 4. Build the portable distribution archive (produces zip + SHA256SUMS.txt)
pwsh -NoProfile -File .\tools\package-release.ps1
```

Before invoking `cargo` manually in a shell, dot-source `. .\tools\rust-env.ps1` to configure MSVC, Windows SDK, and Cargo paths.

## Privacy and Security

- **Zero Telemetry, Zero Ads, No Accounts**: Media control, WASAPI audio capture, FFT spectrum processing, and timers run locally on your machine.
- **Opt-In Network Access Only**: Network requests occur only when online lyric providers, Apple Music original-title lookup, or manual update checks are used; lyric sources and proxy settings can be toggled individually.
- **Allowlist-Redacted Diagnostics**: Structured JSONL logs via `af-diagnostics` strip secrets, full user directory paths, and raw media titles before writing to disk (see [docs/design/observability.md](docs/design/observability.md)).
- **Least Privilege & Vulnerability Disclosure**: Runs under standard user privileges without injecting into `explorer.exe`. Please report security issues privately according to [SECURITY.md](SECURITY.md).

## Contributing

Please read [CONTRIBUTING.md](CONTRIBUTING.md), [docs/testing-guidelines.md](docs/testing-guidelines.md), and [docs/release-checklist.md](docs/release-checklist.md) before opening a pull request, or share feedback via [Bug Report](https://github.com/af-desktop/AF-Desktop/issues/new?template=bug_report.yml) and [Feature Request](https://github.com/af-desktop/AF-Desktop/issues/new?template=feature_request.yml).

## License & Acknowledgements

Starting with the `v2.0.0` Rust rewrite, this repository is licensed under **[GPL-3.0-only](LICENSE)** (the legacy C# / WPF [AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf) `v1.8.1` is archived on the `legacy/v1.8.1-wpf` branch and retains its MIT license). Third-party dependency notices and design references are documented in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Special thanks to the following projects and communities:

- [AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf): Predecessor WPF implementation and media/lyric interaction baseline.
- [Lyricify-Lyrics-Helper](https://github.com/WXRIW/Lyricify-Lyrics-Helper): Lyric format specifications and container decoding reference.
- [Visage](https://github.com/VitalAudio/visage): 2D rendering pipeline and visual effects reference for `af-render`.
- [wgpu](https://github.com/gfx-rs/wgpu), [GPUI Kit](https://github.com/longbridge/gpui-kit), [glyphon](https://github.com/grovesNL/glyphon), [taffy](https://github.com/DioxusLabs/taffy), [windows-rs](https://github.com/microsoft/windows-rs), and the broader Rust open-source ecosystem.
