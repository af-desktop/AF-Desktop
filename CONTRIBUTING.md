# 为 AF-Desktop 做贡献

感谢你参与改进 **AF-Desktop（AFD）**。当前版本为 `v2.0.0`，主仓库采用 [GPL-3.0-only](LICENSE) 许可证；阶段规划与用户故事见 [docs/ROADMAP.md](docs/ROADMAP.md)。开放的 Issue 是问题记录或方案讨论，不代表所有提案都已获准直接合并。

## 开始之前

- 如果使用 AI 辅助开发，请先阅读根目录的 [AGENTS.md](AGENTS.md)，了解工程底线、文档治理规则与协作流程。
- 提交前先搜索现有文档（总入口见 [docs/README.md](docs/README.md)）、Issue 与 PR，避免重复工作：缺陷与建议请使用仓库的 Issue 表单。
- 以下改动须先在 Issue 讨论方案、兼容性、隐私与验收边界后再大规模开发：新显示模式或插件架构变更（见 [docs/design/plugins.md](docs/design/plugins.md)）、IPC/设置协议不兼容改动、新的联网/遥测行为、第三方私有接口接入、跨多个 crate 的重构。
- 安全问题严禁公开提 Issue，请按 [SECURITY.md](SECURITY.md) 私下报告。

## 开发与验证

需要 Windows 11 x64、PowerShell 7、Visual Studio Build Tools 2022/2026（MSVC x64）与 Windows 11 SDK（`10.0.22000.0` 及以上）。工具链版本锁定在 [rust-toolchain.toml](rust-toolchain.toml)。

```powershell
git clone https://github.com/af-desktop/AF-Desktop.git
cd AF-Desktop
pwsh -NoProfile -File .\tools\dev.ps1 -Action Bootstrap
pwsh -NoProfile -File .\tools\dev.ps1 -Action Check
```

分层检查入口：

- 一键启动台：`.\tools\launcher.cmd`（或 `pwsh -NoProfile -File .\tools\launcher.ps1 [-Mode Release|Debug]`）；复用 `tools/rust-env.ps1`，隔离配置与离屏验收图统一落在 `artifacts/launcher/`
- 局部改动：`.\tools\dev.ps1 -Action Quick -Package <crate>`
- 文档改动：`.\tools\dev.ps1 -Action Docs`（校验顶层门面文档与 `docs/` 相对链接）
- 合并前：`.\tools\dev.ps1 -Action Check`（文档链接 + `fmt` + workspace Clippy `-D warnings` + 测试 + CLI `smoke`/`parity`）
- 里程碑收口：`.\tools\dev.ps1 -Action Full`（含 `--ignored` 集成测试与 Release 构建；运行前请先退出常驻后端与宿主防文件锁）
- 便携包封装：`pwsh -NoProfile -File .\tools\package-release.ps1`（按 `dist`/`release` 配置构建并封装 Windows x64 免安装便携包 ZIP 与 `SHA256SUMS.txt`）

自动化测试**不能替代**任务栏定位、桌面层层级、多屏/混合 DPI、系统透明度/高对比度切换、音频设备热插拔与 Explorer 重启的真实 Windows 验收；没有实机环境时请在 PR 中明确注明「待维护者验收」。

## 改动边界与规范

- **代码风格**：见 [docs/code-style.md](docs/code-style.md)；纯领域 crate 维持 `#![forbid(unsafe_code)]`，生产日志统一走 `af-diagnostics` / `tracing` 结构化字段（禁 `println!`/`eprintln!`）。
- **测试规范**：新增或修改测试前阅读 [docs/testing-guidelines.md](docs/testing-guidelines.md)，避免低价值水测试。
- **架构边界**：保持进程与插件崩溃隔离（见 [docs/architecture.md](docs/architecture.md) 与 [docs/design/plugins.md](docs/design/plugins.md)），不将 `af-render`、GPUI 或 Bevy 塞入同一个进程；共享颜色/间距/材质/字体统一走 `af-skin` Design Token。
- **文档同步**：修改代码行为、模块职责或 CLI/IPC 契约时，必须同步修补或删减对应领域文档中的过期内容，禁止在总览文档手抄易变的 crate 数量与代码行数。
- **文案与本地化**：当前版本为 `v2.0.0`，主仓库采用 `GPL-3.0-only`；新增 UI 文案维护简体中文并预留稳定资源键，多语言补齐统一追踪于 [docs/release-checklist.md](docs/release-checklist.md)。

## Pull Request

- 提交与 PR 标题采用 `type(scope): 简短说明`（`scope` 可选；常用类型：`feat`、`fix`、`docs`、`style`、`refactor`、`perf`、`test`、`build`、`ci`、`chore`、`revert`）。
- PR 描述写清 **变更与影响 / 实际验证 / 契约与文档同步**；不要粘贴未经核实的 AI 总结，也不要声称执行过未运行的实机测试。
- 关联进行中的 Issue 用 `Refs #123`；完整解决才用 `Closes #123`。
- 界面或任务栏行为改动请尽量附截图或短录屏；提交前确认 `git diff --check` 无空白或冲突问题。
