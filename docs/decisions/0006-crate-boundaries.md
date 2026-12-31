# ADR-0006：crate 边界与增量重排

- 状态：Accepted（由 ADR-0007/0008 扩展）
- 日期：2026-11-14

> 阶段编号说明：本文中的 M1b 等为历史编号；当前活动阶段见 [实施路线图](../ROADMAP.md) 的 M0–M4。预发布重写期的产品层替换见 ADR-0009/0012；平台适配层保护仍按本文执行。

## 背景

当前 `af-runtime` 同时承载协议类型、客户端查询、应用服务、Windows 适配、管道服务端和组合根；三个前端都依赖它，导致编译耦合和误用内部代码的风险。纯领域库已经做到零 `unsafe`，但缺少编译期约束。

## 决策

1. 新增 `af-contract`：线上 DTO、持久化设置模型、版本和错误码常量；不依赖 `windows`/`tokio`，不做 I/O。`LogStatus`/`MemoryStatus`/`Home::Snapshot`/`PruneResult` 等线上类型归 contract；`PAGES`、`display_ids`、Router/Calculator、平台 helper 和纯策略不搬。
2. 新增 `af-wire`：管道名、DACL、framing、连接读写、peer 校验；client 与 runtime 服务端共用。
3. 新增 `af-diagnostics`：日志、崩溃、诊断包、脱敏和事件码。
4. 新增 `af-client`：命名管道连接、query/watch、重试、游标、类型化错误；依赖 contract/wire；不做业务决策，不自动重发写命令。
5. `af-runtime` 保留应用服务、Windows 适配、管道服务端和组合根，依赖 contract/wire/diagnostics，不依赖 client。
6. 前端可依赖 contract/client/diagnostics 和纯领域 crate（`af-taskbar`/`af-audio`/`af-media`/`af-lyrics`），但不依赖 runtime 实现；`af-cli` 作为开发/支持工具可保留离线 runtime 用例，但不作为用户后端。
7. 纯领域库加 `#![forbid(unsafe_code)]`；`unsafe` 只允许出现在 Windows 适配层，并要求 SAFETY 注释。
8. 暂不拆 `af-services`/`af-platform-windows`。触发条件：出现第二平台、无 UI 的服务级测试套件，或 runtime 编译/生命周期成为实测瓶颈。
9. `af-wire` 在 M1b 完成；剩余 server/dispatch/events 只在职责继续混杂时按文件拆，不改变协议。任务栏 presenter 只在有独立失败测试或明显重复时抽。
10. 迁移采用绞杀者模式：runtime 先 `pub use` 兼容旧路径，前端逐个切换，每个 PR 可回滚；不建长期重构分支。

## 后果

- 前端不再链接后端实现；编译边界和依赖方向由 Cargo 强制。
- 协议/DTO 变更集中在一个无 I/O 的 crate，便于契约测试和版本管理。
- 迁移期需要维护 re-export 和两套 import 路径；完成后删除兼容层。
- 不拆 services/platform 意味着 `af-runtime` 仍然较大，但避免为“更纯”付出高迁移成本。

## 被否决的选项

- 一次性拆成 services/platform/client/contract 四层：迁移面大，当前单平台收益不足。
- 把协议继续留在 runtime：前端继续依赖后端，编译和边界问题不解决。
- 把 CLI 完全移出 runtime 依赖：离线服务级夹具需要额外抽象，暂不强制。

## 相关文档

- [架构边界](../architecture.md)
- [实施计划](../ROADMAP.md)
- [组件系统（ADR-0007）](0007-component-system.md)
- [多模式并存（ADR-0008）](0008-modes-and-desktop-card.md)
