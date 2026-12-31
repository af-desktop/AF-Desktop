# ADR-0005：可诊断性优先

- 状态：Accepted
- 日期：2026-11-14

> 阶段编号说明：本文中的 M1/M4 为历史编号；当前活动阶段见 [实施路线图](../ROADMAP.md) 的 M0–M4。

## 背景

旧仓库在用户实机上的运行日志和开发调试日志不完整，缺少请求关联、错误上下文、崩溃转储和用户可导出的诊断材料，导致问题难以定位。新仓库已有有界 JSONL 日志，但字段只有时间、事件和结果，且没有统一接入所有进程。

## 决策

1. 新增 `af-diagnostics` crate，作为所有进程的日志/崩溃/诊断包入口，不含业务逻辑。
2. 使用 `tracing` + `tracing-subscriber`，发布态写 JSONL 文件，开发态增加 console layer；通过 `RUST_LOG`/`--log-level` 控制级别。保留现有有界 writer 的队列、丢弃计数和大小轮转，用 tracing layer 包装，不整体换成 `tracing-appender`。
3. 统一字段：时间、级别、target、event code、message、process、pid、thread、instance_id、request_id、client_pid、command、duration_ms、result、error_code、build、os。
4. 每个 IPC 请求生成 `request_id`，服务端和客户端都记录；错误响应带回 `request_id`。
5. 日志文件按大小/时间轮转并限制总量；非阻塞写入，队列满计数丢弃；退出有界 flush。
6. panic 钩子记录 backtrace；崩溃转储用 out-of-process crash handler 或后置到 M4；进程内 minidump 不作为 M1 门槛。minidump 可能含堆内存，按 filtered/mini dump 类型和大小上限收集。
7. 设置/托盘提供“打开日志目录”和“导出诊断信息”；诊断包包含日志、崩溃转储、应用/OS/架构/显示器/GPU/音频摘要、脱敏设置快照和更新状态；只本地导出，不自动上传。
8. 脱敏：媒体标题、文件路径、用户名、端点 ID 等按白名单/哈希处理；不记录密钥、令牌和完整用户目录。
9. 诊断包和日志 schema 有版本号与 golden 测试；`AGENTS.md` 禁止生产路径使用 `println!`/`eprintln!` 做诊断。

## 后果

- 用户报错时可以附诊断包，维护者能按 request_id/command/error_code 定位。
- 所有进程需要统一初始化 diagnostics；测试和 CLI 需要可注入的 writer。
- 日志带来少量性能和磁盘开销，通过级别、轮转和丢弃计数控制。

## 被否决的选项

- 继续扩展自研日志：跨进程初始化、span、过滤和崩溃处理都要自己维护。
- 引入完整 OpenTelemetry/远程遥测：桌面应用无服务端，涉及隐私和联网范围，暂不需要。
- 只靠开发机日志：无法覆盖用户环境和 Explorer/COM/音频现场。

## 相关文档

- [可诊断性设计](../design/observability.md)
- [实施计划](../ROADMAP.md)
