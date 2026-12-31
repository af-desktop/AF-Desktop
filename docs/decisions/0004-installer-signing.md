# ADR-0004：只发安装包与代码签名

- 状态：Accepted（执行时机由 [ADR-0012](0012-afd-modular-architecture.md) 延至公测前清单）
- 日期：2026-11-14

> **修订注记（2026-12，双渠道分发演进）**：自 `v2.0.0` 起演进为双渠道分发——① **GitHub 开源渠道**（`GPL-3.0-only`）提供免费全功能便携压缩包 `AF-Desktop-v<version>-win64-portable.zip`（附 `SHA256SUMS.txt`）供手动下载与更新（后续按清单补齐签名安装包）；② **商店便利渠道**（Microsoft Store MSIX 与 Steam）利用平台原生信任、安装与自动更新，不向只读安装目录写入配置/缓存/日志。原文第 1～9 条决策上下文完整保留作历史记录。

## 背景

应用需要开机启动、任务栏宿主、COM、设置端和自动更新。便携包需要用户手动替换、无法可靠处理进程停止/文件占用/回滚，也难以建立发布者信任。项目已有 SignPath OSS 组织申请，但新仓库是否覆盖尚未确认。

## 决策

1. 正式分发只提供**可更新安装包**；不再发布便携包。开发构建和 CI 产物不属于用户分发。
2. 采用 per-user 安装到 `%LOCALAPPDATA%\Programs\AFMediaBar`，默认不要求管理员权限。
3. 安装包包含 `af-runtime`、任务栏宿主和 `af-settings`；`af-cli` 作为可选诊断工具，不依赖用户运行。
4. 安装器采用 **Inno Setup**（与现有 `_is1`/`InstallLocation`、per-user、Restart Manager 最契合）；MSIX 只有在验证任务栏宿主、COM、启动项和更新行为后才考虑。
5. 宿主和设置端提供关闭入口/事件，安装/更新在超时后可终止；安装器使用静默参数、退出码、日志和结果标记，成功/失败都要可判断。
6. 代码签名：
   - 发布版安装器和所有 `.exe` 使用 Authenticode 签名并时间戳。
   - 更新 manifest 使用独立的 Ed25519/minisign 签名，客户端内置公钥并支持 key id 轮换。
   - 下载后、安装前同时校验 manifest 签名、SHA-256 和 Authenticode；任一失败拒绝安装。
   - 使用 `WinVerifyTrust` 并固定 SignPath 发布者/证书链或 thumbprint；只校验“存在有效签名”会接受任意证书。
7. 签名来源：
   - 优先把新仓库加入现有 SignPath OSS 组织；不购买证书。
   - SignPath Foundation 的免费证书签发给 SignPath Foundation，Windows 显示的发布者是 SignPath Foundation，不是 AF Media Bar；发布说明使用其要求的署名。若必须显示自有发布者名称，才购买 OV/EV 证书。
   - 若现有证书/项目不覆盖新仓库，向 SignPath 申请新的 OSS 项目（同一组织下新增项目或 artifact configuration），或购买 OV/EV 代码签名证书。
   - 私有密钥不进仓库；minisign 私钥离线或硬件令牌保管，CI 只负责构建；Authenticode 由 SignPath 或受保护的签名服务负责。
8. 更新流程：检查签名 manifest → 下载 → 验签/哈希/Authenticode → 停 runtime/宿主/设置（超时终止）→ `Local\`/文件安装锁 → 静默安装 → 安装器写结果/退出码/日志 → 成功重启新版本，失败重启旧版。设置与配置保留；保留上一版安装包用于回滚。
9. 没有 Authenticode 时只能发布明确标注的 preview，不得标为稳定版。

## 后果

- 用户安装/升级路径统一，减少便携替换造成的文件占用和配置损坏。
- 签名和更新链路成为发布阻断项；证书审批可能影响时间表。
- 需要维护签名密钥、manifest 公钥轮换和安装回滚测试。

## 被否决的选项

- 继续发便携包：更新/回滚/文件占用不可控，支持成本高。
- 只校验 SHA-256：无法抵御发布渠道被篡改。
- 用自签证书充当正式签名：用户仍会看到未知发布者，不能建立信任。

## 相关文档

- [公测发布清单](../release-checklist.md)
- [实施路线图](../ROADMAP.md)
- [SignPath Foundation 条款](https://signpath.org/terms.html)
- [SignPath 项目配置](https://docs.signpath.io/projects)
