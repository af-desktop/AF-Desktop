# 分领域设计约束

本目录仅保留影响实现边界与稳定性的精炼设计约束。活动路线图与用户故事见 [ROADMAP.md](../ROADMAP.md)，活体进度见 [STATUS.md](../STATUS.md)，架构边界见 [architecture.md](../architecture.md)。

| 领域 | 文档 | 覆盖内容 |
| --- | --- | --- |
| UI、全表面材质与皮肤 | [ui-and-skins.md](ui-and-skins.md) | 全表面原生材质与深浅色同步规范、皮肤 Token、按钮风格、任务栏/多卡片/计时器与编辑契约 |
| 任务栏媒体栏基线与复刻 | [media-bar-parity.md](media-bar-parity.md) | WPF 基线对照、任务栏媒体模块构图、歌词/频谱/音量浮层与共享媒体交互规范 |
| wgpu 视觉库（`af-render`） | [rendering.md](rendering.md) | 2D 图元/路径/SVG、玻璃与 Bloom 效果、自定义 WGSL、局部重绘与离屏验收 |
| 插件隔离与挂载契约 | [plugins.md](plugins.md) | 独立进程插件隔离与熔断、内置目录契约、控制中心 `PLUGIN_CONFIG_MOUNTS` 挂载与 M3/M4 演进 |
| 平台运行、输入与通知 | [platform-runtime.md](platform-runtime.md) | Core Audio/WASAPI、系统指标、频谱租约、Raw Input、通知、电源与会话恢复 |
| 媒体与歌词 | [media-lyrics.md](media-lyrics.md) | SMTC 与独立播放器适配、本地/在线歌词解析、解码与回退 |
| 可诊断性、日志与诊断包 | [observability.md](observability.md) | JSONL 日志 schema、事件码、request_id、脱敏、panic 与诊断包导出 |

公测/发布阶段的安装、签名、更新与四语言要求见 [release-checklist.md](../release-checklist.md)。
