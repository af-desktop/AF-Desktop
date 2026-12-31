# ADR-0012：升级为 AFD 模块化桌面工具架构

- 状态：Accepted · 日期：2026-11-27
- 修订：[ADR-0004](0004-installer-signing.md)、[0007](0007-component-system.md)、[0008](0008-modes-and-desktop-card.md)、[0009](0009-prerelease-clean-rewrite.md) · 协同：[0010](0010-wgpu-visual-library.md)、[0011](0011-prerelease-settings-reset.md)

## 背景
主干已完成 `af-render`、`af-contract`/`wire`/`client`、`af-components`、`af-diagnostics` 与 `apps/`/`crates/` 分层。产品升级为 **AFD（AF Desktop）** 模块化桌面工具（任务栏 + 多卡片/计时器 + 图标/窗口管理 + 桌宠/Bevy 挂机游戏 + 统一换肤），原单屏单卡固定模板与原型期四语言/签名硬门槛已冲突。

## 决策
1. **更名与路线**：产品名 **AFD**（仓库目录暂不变），活动阶段改 **M0–M4**（[ROADMAP.md](../ROADMAP.md)），优先闭环桌面多卡片 + 计时器 + 换肤。
2. **核心轻量 + 重插件独立进程**：`af-runtime`/`af-host`（`af-render`）/`af-settings`（GPUI）/`af-cli` 构成轻量底座（不引 Bevy）；图标/窗口管理、复杂桌宠与 Bevy 挂机游戏作为按需独立进程插件经 IPC 通信，依赖/主循环/崩溃隔离（轻量 2D 互动可复用 `af-render`）。
3. **ECS 边界**：Bevy/ECS 仅用于挂机游戏与复杂桌宠插件内部；核心服务保持事件驱动。
4. **放开桌面卡片（修订 0007/0008）**：保留任务栏组合岛/40 DIP 挡位/悬停不位移；取消每屏单卡不可拖动限制，支持多卡并存与自由拖动（DIP 保存、越界夹取）。
5. **共享皮肤 Token**：跨 `af-render`、GPUI 与插件唯一视觉源，禁硬编码样式。
6. **安全模式**：连续启动崩溃自动退回零插件极简原生恢复入口。
7. **原型期减负（修订 0004/0009 时机）**：四语言同步、代码签名、Inno 安装器与 Win10 矩阵延至 [release-checklist.md](../release-checklist.md)；原型期新增文案仅维简中并留 key。

## 后果与否决项
- **后果**：复用全部已验证底座与 `af-render` 0% GPU 静置能力；核心免受 Bevy 拖累；旧 ADR 保留正文仅标修订。
- **否决**：单进程混编 `af-render`+GPUI+Bevy（主循环/依赖冲突且崩溃连坐）；全后端强行 ECS 化；Rust `.dll` 热加载（无稳定 ABI）。

## 相关文档
[VISION.md](../VISION.md) · [STATUS.md](../STATUS.md) · [ROADMAP.md](../ROADMAP.md) · [architecture.md](../architecture.md) · [ui-and-skins.md](../design/ui-and-skins.md) · [rendering.md](../design/rendering.md) · [release-checklist.md](../release-checklist.md)
