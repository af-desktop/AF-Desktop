# AFD 协作规则

产品名 **AF-Desktop**（简称 **AFD**，仓库名 `af-desktop/AF-Desktop`），主仓采用 `GPL-3.0-only` 并行双渠道分发（GitHub 开源便携包 + 商店便利渠道，[ADR-0004](docs/decisions/0004-installer-signing.md)），当前处 **`v2.0.0`（M2 核心闭环与便携包分发底座已就绪 → 实机签收与按需独立插件演进）**：预发布期不迁旧版配置（[ADR-0009](docs/decisions/0009-prerelease-clean-rewrite.md)、[0011](docs/decisions/0011-prerelease-settings-reset.md)、[0012](docs/decisions/0012-afd-modular-architecture.md)）；已验证平台层、`af-render` 与按需进程级插件隔离按 [0006](docs/decisions/0006-crate-boundaries.md)/[0010](docs/decisions/0010-wgpu-visual-library.md)/[0012](docs/decisions/0012-afd-modular-architecture.md) 演进。

## 1. 动工前确认
- 先查 `git status`，保留已有修改；非琐碎功能先调研成熟开源/已有能力，优先复用。
- **防坏愿望体检**：新功能/模块先过用户故事（`作为___，想要___，以便___`），核验痛点真实、功能与价值因果成立，并按 `P0/P1/P2` 分级（见 [ROADMAP.md](docs/ROADMAP.md)）；单轮先做 `P0`（至多搭 1 个 `P1`），`P2` 延后，不属于任何一级的直接砍掉。
- 动手前须与维护者确认范围，并用直观语言答清 4 问：**外部变化 / 实现思路与修改范围（含复用与共享组件规划） / 风险与待拍板取舍 / 验收方式**。复杂方案先独立视角挑边界再确认。
- 提交、推送、PR、Issue 均须授权；安全问题按 [SECURITY.md](SECURITY.md) 私下报告。

## 2. 执行、审查与止损
- 复杂任务由主对话拆解（依赖串行、独立可并行派子代理）与把关；收尾复核：**端到端真跑通 / 复用 `af-render`、皮肤 Token 与公共能力（无重复造轮与死代码）/ 清理无价值表面测试**。下线功能直接删除源码与引用，不留死模块。
- **卡壳止损**：同一问题 2～3 轮未解必须暂停，重评根因并报置信度；`<60%` 主动提议换方案或裁剪，不死磕。

## 3. 分层测试与验收
- 局部改跑 `tools/dev.ps1 -Action Quick -Package <crate>`；收尾/合并前跑 `Docs` / `Check` / `Full`；测试选型与拆分遵守 [testing-guidelines.md](docs/testing-guidelines.md)。
- 涉及桌面 UI/宿主/设置端改动待实机验收时，收尾须增量编 `cargo build --release -p af-desktop --locked`（不跑 `dist`）供 `tools/launcher.cmd` 直启；纯文档/底层单测免编。
- 高频调试路径封装进 `af-cli --json` 静默运行；自动化不能替代任务栏、桌面层、DPI、输入、Explorer 重启的真实 Windows 验收，未实机写「待维护者验收」。
- **视觉防复发铁律**：① 离屏自检（如 `--taskbar-export`）必须包含一张真实 `Default::default()` 开箱默认配置渲染图；② 任务栏尺寸与排版以真实 48px（48 DIP）任务栏物理比例为验收参照。
- **视觉投入与特效研发节奏**：基础实用 UI 达 80 分（清晰、耐看、一致）即封板不无止境微调；高观赏性炫酷特效先用单文件 HTML + 参数滑块沙盒交互定调参数，再译入 `af-render`/`af-widgets`；频谱质量、`SpectrumStyleParams` 与 `Widget`/`Backdrop` 规范见 [ui-and-skins.md](docs/design/ui-and-skins.md)。

## 4. 工程底线
- **进程与插件**：`af-runtime`（唯一后端/设置写入者）、`af-host`（`af-render` 轻量宿主）、`af-settings`（GPUI）保持轻量；图标/窗口管理、桌宠、Bevy 挂机游戏走独立按需插件进程 + IPC，崩溃隔离（[ADR-0012](docs/decisions/0012-afd-modular-architecture.md)）。
- **ECS 边界**：Bevy/ECS 仅用于中重度桌宠/挂机游戏插件；核心服务保持事件驱动。
- **唯一样式源**：颜色、材质、圆角、间距、字体、深浅色同步与按钮风格统一走共享皮肤 Token 与 [ui-and-skins.md](docs/design/ui-and-skins.md)（全表面唯一玻璃底座 `backdrop.rs` + `SurfaceFrame`），禁硬编码、魔法数值与单键蓝底；新建纯生产 `.rs` 文件须 `≤ 800` 行，存量超标文件受棘轮门禁只减不增。
- **资源/线程**：HWND/COM/Hook/计时器/订阅所有权明确、停止幂等；异步结果核对取消与代际；UI/输入线程禁等 I/O、UIA、网络或音频枚举；写盘失败留旧有效数据。
- **安全模式**：连续启动崩溃须退回零插件依赖的极简恢复入口（禁插件/恢复默认/导诊断/引导更新）。
- **可诊断性**：生产用 `af-diagnostics` 结构化 JSONL，禁 `println!`/`eprintln!`；IPC 带 `request_id`/耗时/稳定错误码；日志脱敏（无密钥、完整用户路径、媒体标题原文）。
- **原型期延后**：四语言同步、代码签名、Inno 安装器与 Win10 矩阵延至 [release-checklist.md](docs/release-checklist.md)；原型期新增文案仅维简中并留资源 key。

## 5. 文档治理（省上下文原则）
- **高密度精炼**：约束只在一处维护、严控字数、删除冗余解释与重复表格，不丢必要边界。
- **代码文档同步**：改代码必同步修补或删减对应领域过期文档，禁在总览文档手抄易变 crate 数量与代码行数。
- 阶段收口对照代码更新 [STATUS.md](docs/STATUS.md)、跑 `tools/dev.ps1 -Action Docs` 清理死链；踩坑沉淀入 `STATUS.md`；任务记 `.local/tasks/`。

## 入口导航
| 主题 | 文档 |
| --- | --- |
| 活体进度、基线与更新日志 | [docs/STATUS.md](docs/STATUS.md) · [CHANGELOG.md](CHANGELOG.md) |
| 总入口、英文门面与旧版迁移 | [docs/README.md](docs/README.md) · [README.en-US.md](README.en-US.md) · [docs/MIGRATION.md](docs/MIGRATION.md) |
| 产品蓝图 / 路线图与故事地图 | [docs/VISION.md](docs/VISION.md) · [docs/ROADMAP.md](docs/ROADMAP.md) |
| 架构、插件契约与安全模式 | [docs/architecture.md](docs/architecture.md) · [docs/design/plugins.md](docs/design/plugins.md) |
| 前后端能力速查手册 | [docs/dev-reference.md](docs/dev-reference.md) |
| 全表面材质、深浅色与 UI 规范 | [docs/design/ui-and-skins.md](docs/design/ui-and-skins.md) |
| 领域设计 / ADR / 风格 / 测试 / 发布清单 | [design/](docs/design/README.md) · [decisions/](docs/decisions/README.md) · [code-style.md](docs/code-style.md) · [testing-guidelines.md](docs/testing-guidelines.md) · [release-checklist.md](docs/release-checklist.md) |

文风：仓库文档/注释/提交简洁专业，先写结果与约束；日常交流通俗直观。
