# AFD 双渠道发版与公测签收清单

对齐 `v2.0.0` 双渠道分发策略（源自 [ADR-0004](decisions/0004-installer-signing.md) 2026-12 修订与 [ADR-0012](decisions/0012-afd-modular-architecture.md)，里程碑节奏见 [ROADMAP.md](ROADMAP.md)）：
- **GitHub 开源渠道（`GPL-3.0-only`，免费 100% 全功能）**：当前提供免安装便携包 `AF-Desktop-v<version>-win64-portable.zip` + `SHA256SUMS.txt`（手动解压覆盖更新）；后续按本清单补齐 Authenticode/minisign 签名与 per-user Inno Setup 可更新安装器。
- **商店便利渠道（Microsoft Store MSIX / Steam，即将上线，100% 同功能）**：依托商店原生签名信任、只读安装目录与客户端后台自动更新（全部配置/缓存/日志统一落盘 `%LOCALAPPDATA%\AF-Desktop`）。

## 1. v2.0.0 发版工程底座与商店渠道准备
- [x] **发行配置、内嵌资源与单进程双击闭环**：根 [Cargo.toml](../Cargo.toml) `[profile.dist]`（继承 `release`，`lto = "thin"`、`strip = "symbols"`、`codegen-units = 1`）；统一单可执行文件 `AF-Desktop.exe`（`apps/af-desktop`）编译内嵌品牌图标（`assets/af-desktop.ico`、`icon_dark.png`、`icon_light.png`）、`LICENSE` 与 `THIRD-PARTY-NOTICES.md`（支持 `--licenses`）、Win32 版本资源元数据与 Per-Monitor V2 DPI / ComCtl32 Manifest；无参双击持 `MUTEX_HOST` 单实例锁、进程内嵌 `af-runtime` 后台线程无黑框启动（任务管理器 1 个常驻进程），托盘/右键按需拉起短生命周期 `AF-Desktop.exe --settings`，安装目录 0 写入。
- [x] **极简 2 文件便携包脚本与 GitHub Release 流水线**：[tools/package-release.ps1](../tools/package-release.ps1)（校验全部 5 个核心应用包版本一致与 Tag 对齐、仅构建 `af-desktop`、零子目录白名单校验仅封装 `AF-Desktop.exe` 与 `LICENSE` 两文件为便携 ZIP 并输出 `SHA256SUMS.txt`）及 [.github/workflows/release.yml](../.github/workflows/release.yml)（串联 `Docs` + `Check` 门禁与 GitHub Release 草稿上传）。
- [x] **MSIX 桌面桥清单模板**：[installer/msix/AppxManifest.xml](../installer/msix/AppxManifest.xml)（`Executable="AF-Desktop.exe"`、`Windows.FullTrustApplication` + `runFullTrust`，MSIX 根目录仅需 `AF-Desktop.exe`、`LICENSE` 与商店视觉资产 `Assets\*.png`，适配 `WindowsApps` 只读沙盒安装目录）。
- [ ] **Partner Center 与 Steamworks 上架交付**：替换 Partner Center 分配的 `Identity/@Name` 与 `Publisher`、补齐商店多尺寸视觉资产并通过 MSIX 认证；完成 Steamworks Depot 构建配置与客户端启停/自动更新实机联调。

## 2. 安全模式实机演练
- [x] **崩溃计数状态机与黑盒演练**：连续 2 次启动未满 15s 清零计数或带 `--safe-mode` 自动拉起零插件极简原生恢复窗（禁插件 / 恢复默认并备份 / 导诊断包 / 引导下载新版），已由 `runtime_process` 自动化黑盒演练覆盖。
- [ ] **实机故障注入签收**：在真实 Windows 桌面注入启动 panic、坏配置与连续崩溃外部插件（M3/M4），实测确保恢复入口绝不二次崩溃。

## 3. 发布硬门禁、签名安装包与自动更新交接
- [x] **版本一致性与构建前验证门禁**：`release.yml` 与 `package-release.ps1 -ExpectedVersion` 在 `Docs`/`Check` 未过或全部核心应用包（`af-desktop`/`af-host`/`af-runtime`/`af-settings`/`af-cli`）版本号与 `v*` 标签不一致时硬拒绝打包；便携包强制零子目录且仅含 `AF-Desktop.exe` 与 `LICENSE`。
- [ ] **更新日志硬校验与回滚包保留**：打包脚本强校验 [CHANGELOG.md](../CHANGELOG.md) 版本条目同步；自更新保留上一版配置与安装包，失败可一键回滚重启旧版。
- [ ] **per-user Inno Setup 安装器（GitHub 独立安装渠道）**：构建 `PrivilegesRequired=lowest` 安装包（装至 `%LOCALAPPDATA%\Programs\AF-Desktop`，扩展插件单独装至用户扩展目录），完成清洁安装、升级、取消、坏包、验签失败、回滚、卸载无残留实机矩阵。
- [ ] **Authenticode 与 minisign 签名**：`AF-Desktop.exe`（及外部插件 `.exe`）与安装器接入 Authenticode 签名 + 时间戳（无签名期仅作开源便携包 / `preview` 分发）；自更新 manifest 用 Ed25519/minisign 签名（内置公钥 + key id 轮换），安装前同验 manifest 签名、SHA-256 与 `WinVerifyTrust` 固定证书链。
- [ ] **独立安装版自更新交接**（商店渠道由平台托管更新，免内置自更新）：停核心与插件进程（超时终止）→ 持锁静默安装 → 写结果标记 → 成功启新版 / 失败启旧版，保留 `%LOCALAPPDATA%\AF-Desktop` 配置与日志。

## 4. 多语言与兼容质量
- [ ] **四语言同步**：按预留资源 key 补齐简中 / 繁中 / 英 / 越四语言并加 CI 缺漏检查。
- [ ] **系统兼容矩阵、Fuzz 与性能基准**：实机签收 Win11 与（若声明支持）Win10 2004+/LTSC 2019 矩阵；补协议 / 歌词 / `manifest.json` fuzz 与 FFT / 布局 bench。
- [ ] **`cargo-deny` CI 门禁**：将依赖许可证与安全通告检查固化为 CI 常态化阻断门禁。

## 5. 依赖许可证审计与开源许可待决项
- [x] **生产依赖许可证审计与公告校准**：已基于 `cargo metadata --locked --filter-platform x86_64-pc-windows-msvc` 完成 `v2.0.0` 全部 542 个外部生产依赖包许可证兼容性审计（与 `GPL-3.0-only` 无冲突），并同步校准 [THIRD-PARTY-NOTICES.md](../THIRD-PARTY-NOTICES.md)。
- [ ] **插件 SDK 双许可拍板**：开放第三方外部进程插件生态（见 [design/plugins.md](design/plugins.md)）前，拍板插件 SDK crate（`af-contract` / `af-wire` / `af-client`）是否采用 `MIT OR Apache-2.0` 双许可，便于第三方插件独立分发与生态兼容（主仓库保持 `GPL-3.0-only`）。
