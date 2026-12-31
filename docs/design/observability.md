# 可诊断性、日志与诊断包

决策见 [ADR-0005](../decisions/0005-observability.md)/[0012](../decisions/0012-afd-modular-architecture.md)，入口为 `crates/af-diagnostics`（四核心进程组合根初始化，外部插件遵循同约定）。

## 日志与事件码
- 进程独立 JSONL：`runtime`/`host`/`settings`/`cli.jsonl` 及 `plugin-<id>.jsonl`（默认 `%LOCALAPPDATA%\AF-Desktop\logs`，可用 `AFD_LOG_DIR` 覆盖）；有界非阻塞写入、丢弃计数、按大小/时间轮转、退出有界 flush；UI/COM 线程禁阻塞；发布默认 `INFO`，开发配合 `RUST_LOG` 输出 console，禁逐帧/逐音频包打 `INFO`。
- 固定字段（`log_schema = 1`）：`ts`、`level`、`target`、`event`、`message`、`process`、`pid`、`thread`、`instance_id?`、`request_id?`、`client_pid?`、`command?`、`duration_ms?`、`result?`、`error_code?`、`build`、`os`。
- 稳定事件码前缀：`AF-APP`、`AF-IPC`、`AF-AUDIO`、`AF-MEDIA`、`AF-LYRICS`、`AF-TIMER`、`AF-SETTINGS`、`AF-SKIN`、`AF-HOST`、`AF-PLUGIN`、`AF-UPDATE`、`AF-CRASH`。

## 关联、崩溃与诊断包
- IPC 请求带 `request_id` 贯穿服务端 span 并在错包回传。
- Panic hook 记录位置/backtrace/span 并累加启动崩溃计数触发安全模式（[architecture.md](../architecture.md)）；进程内不写 minidump（防死锁），需要时用独立崩溃进程收集有上限 filtered dump 并在导出前告知。
- 导出入口：控制中心/安全模式窗口与 `af-cli diagnostics export --output <path>`；含裁剪日志、环境/硬件摘要、脱敏设置/模块清单与 `manifest.json`（总上限 20 MiB）。
- 隐私与测试：纯本地不联网上传；日志与元数据不含密钥、令牌、完整用户路径或媒体标题原文；单测用内存 writer 或临时目录。
