# AFD 文档入口

实时进度看 [STATUS.md](STATUS.md)，产品蓝图看 [VISION.md](VISION.md)，路线图与用户故事看 [ROADMAP.md](ROADMAP.md)，版本变更看 [CHANGELOG.md](../CHANGELOG.md)，旧版迁移看 [MIGRATION.md](MIGRATION.md)（英文门面见 [README.en-US.md](../README.en-US.md)）。

## 本地开发与分层命令

环境：Windows x64、PowerShell 7、VS 2022/2026 Build Tools（MSVC x64）、Windows 11 SDK（`10.0.22000.0` 及以上）；自定义工具链目录可设 `AFD_RUST_DEV_ROOT`；`.cargo/config.toml` 已统一 `rust-lld`，裸 `cargo` 与 `tools/dev.ps1` 默认共享同一热缓存；调试配置见 [.vscode/launch.json](../.vscode/launch.json)（`Quick`/`Check` 默认不同步产物，需要更新 `artifacts/debug/` 时加 `-SyncVscode` 或直接跑 `tools/vscode.ps1`）。

| 命令 | 作用 | 时机 |
| --- | --- | --- |
| `.\tools\dev.ps1 -Action Bootstrap` | 安装锁定 Rust 工具链（clippy/rustfmt） | 首次初始化 |
| `.\tools\dev.ps1 -Action Quick [-Package <crate>] [-SyncVscode]` | 格式 + 单 crate Clippy/单测（或全量快测） | 日常小改 |
| `.\tools\dev.ps1 -Action Docs` | 扫描顶层门面文档（含 `AGENTS.md`、`README.md`、`README.en-US.md`、`CHANGELOG.md`、`CONTRIBUTING.md`、`SECURITY.md`、`THIRD-PARTY-NOTICES.md`）与 `docs/` 相对链接 | 改文档后 |
| `.\tools\dev.ps1 -Action Check [-SyncVscode]` | `Docs` + fmt + 全量 Clippy/测试 + CLI `smoke`/`parity` | 功能收尾/合并前 |
| `.\tools\dev.ps1 -Action Full` | `Check` + `--ignored` 集成测试 + Release 构建 | 里程碑收口（先退后端/宿主） |
| `.\tools\package-release.ps1 [-Profile dist\|release] [-SkipBuild]` | 构建并封装 Windows x64 免安装便携包 ZIP 与 `SHA256SUMS.txt` | 便携包打包/发版校验 |
| `.\tools\launcher.cmd` / `.\tools\launcher.ps1` | 一键启停全家桶、打开设置中心、离屏导出与日志追踪（隔离在 `artifacts/launcher/`） | 本地交互联调与实机验收 |

目录：可执行程序 [apps/](../apps/)、共享库 [crates/](../crates/)、脚本 [tools/](../tools/)、产物 `artifacts/`、任务记录 `.local/tasks/`。

## 文档地图

| 文档 | 职责 |
| --- | --- |
| [STATUS.md](STATUS.md) | 活体进度基线、自动化门禁证据、实机验收清单与历史坑点 |
| [VISION.md](VISION.md) | AFD 定位、差异化原则与模块全景 |
| [ROADMAP.md](ROADMAP.md) | 唯一活动路线图（M0–M4）、当期用户故事（P0/P1/P2）与验收标准 |
| [architecture.md](architecture.md) | 进程职责、crate 依赖、独立插件、皮肤与安全模式 |
| [dev-reference.md](dev-reference.md) | 前后端能力速查（已完整覆盖 Part 1 后端 IPC/按需共享流与 Part 2 前端渲染/皮肤/积木/宿主约定） |
| [design/README.md](design/README.md) | 分领域约束索引：[ui-and-skins.md](design/ui-and-skins.md)（全表面材质与设计红线）、[media-bar-parity.md](design/media-bar-parity.md)（任务栏媒体基线与复刻规范）、[plugins.md](design/plugins.md)（插件隔离、内置目录与 `PLUGIN_CONFIG_MOUNTS` 挂载）等 |
| [decisions/README.md](decisions/README.md) | 架构与交付决策（ADR-0001～0012） |
| [MIGRATION.md](MIGRATION.md) | 从旧版 C# / WPF `AF Media Bar` v1.8.1 迁移指南 |
| [release-checklist.md](release-checklist.md) | 正式/公测发布前清单（签名/安装器/多语言/安全模式实机） |
| [../CHANGELOG.md](../CHANGELOG.md) · [../README.en-US.md](../README.en-US.md) | 版本更新日志（含许可证与归档说明）与英文开源门面 |
| [code-style.md](code-style.md) · [testing-guidelines.md](testing-guidelines.md) | 代码风格与分层测试规范 |

## 术语与维护

- **核心底座**：`af-runtime`、`af-host`、`af-settings`、`af-cli` 与 `crates/*`；**表面（Surface）**：任务栏组合岛/独立岛、桌面卡片、透明浮层；**挡位（Step）**：宽度单位（1 挡 = 40 DIP）；**插件**：按需独立进程模块；**设计令牌（Design Token）**：跨渲染栈共享皮肤配置；**安全模式**：连续启动崩溃后的零插件恢复入口。
- 原则：文档高密度精炼、一处维护；重大边界变更增 ADR（旧 ADR 仅标修订）；阶段收口跑 `-Action Docs` 保 0 死链。
