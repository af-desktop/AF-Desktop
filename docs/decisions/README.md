# 架构与交付决策（ADR）

本目录记录影响长期维护的关键架构决策。变更决策时新增 ADR 并在旧 ADR 顶部标注 `Amended`/`Superseded`，不篡改历史正文。

| 编号 | 决策 | 状态 |
| --- | --- | --- |
| [0001](0001-daemon-local-ipc.md) | 常驻后端、本地 IPC 与精确协议版本 | Accepted |
| [0002](0002-dual-ui-stack.md) | 双 UI 栈长期保留 | Accepted（由 0010/0012 扩展） |
| [0003](0003-settings-schema.md) | 设置 schema 单向迁移 | Accepted（预发布期由 0009/0011 豁免） |
| [0004](0004-installer-signing.md) | 只发安装包与代码签名 | Accepted（2026-12 补双渠道修订注记，见正文） |
| [0005](0005-observability.md) | 可诊断性优先 | Accepted |
| [0006](0006-crate-boundaries.md) | crate 边界与保护已验证平台层 | Accepted |
| [0007](0007-component-system.md) | 组件系统、组合岛与表面模型 | Amended by [0012](0012-afd-modular-architecture.md)（任务栏保留，桌面卡片放开） |
| [0008](0008-modes-and-desktop-card.md) | 多模式并存与桌面卡片 | Amended by [0012](0012-afd-modular-architecture.md)（放开多卡片与自由拖动） |
| [0009](0009-prerelease-clean-rewrite.md) | 预发布干净重写与无兼容 | Amended by [0011](0011-prerelease-settings-reset.md)、[0012](0012-afd-modular-architecture.md) |
| [0010](0010-wgpu-visual-library.md) | 共享 wgpu 视觉库（`af-render`）与原型优先 | Accepted |
| [0011](0011-prerelease-settings-reset.md) | 重置已知的预发布配置（`schema1`） | Accepted |
| [0012](0012-afd-modular-architecture.md) | 升级为 AFD 模块化桌面工具架构（插件隔离/ECS 边界/安全模式/原型期减负） | **Accepted（当前总纲）** |

## 新增 ADR 规则

- 影响进程边界、插件协议、持久化格式、安全模式或发布策略的变更必须新增 ADR。
- 写清背景、决策、后果与被否决选项；阶段进度维护在 [STATUS.md](../STATUS.md) 与 [ROADMAP.md](../ROADMAP.md)。
