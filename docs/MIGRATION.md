# 从 AF Media Bar v1.8.1 迁移到 AF-Desktop

欢迎老用户升级到 **AF-Desktop（简称 AFD）`v2.0.0`**！本文档帮助你快速了解从旧版 C# / WPF [AF Media Bar](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf)（`v1.8.1`）切换到新版原生 Rust 桌面工具箱的核心变化、功能对照与常见问题。

## 1. 为什么从 C# / WPF 全面重写到 Rust？

- **更低常驻资源占用与静止 0 帧提交**：彻底告别 .NET / WPF 运行时常驻开销，零 WebView2 依赖。新版基于自研 `af-render`（`wgpu` DX12 + DirectComposition + `glyphon` + `taffy`）按需局部重绘，在静止、暂停、窗口遮挡或全屏游戏/视频遮盖时 **0 新增帧提交**，0 订阅时自动停止性能计数器（PDH）采样；实测 **50 次连续切歌内存门禁仅 `+0.16 / +0.16 MiB`**。
- **零注入、更稳健的原生任务栏体验**：以当前标准用户权限运行，**不注入 `explorer.exe`**、不钩挂或替换 Windows 原生任务栏；全新 `af-taskbar` 安全段求解器支持 4 种对齐、多岛拆分与自动避障，Explorer 重启或显卡驱动重置后均可自动恢复。
- **真正的 Win11 原生玻璃底座**：全表面采用官方 `DWMWA_SYSTEMBACKDROP_TYPE` 原生 Acrylic / Mica 磨砂材质与 `af-skin` 语义设计令牌，支持 HCT 封面动态取色及系统深浅色、高对比度实时热同步。
- **可扩展单文件模块化底座**：从单一任务栏媒体条升级为模块化桌面工具箱（见 [系统架构](architecture.md)、[插件架构](design/plugins.md) 与 [路线图](ROADMAP.md)）。日常交付单个 `AF-Desktop.exe`（任务管理器仅 1 个常驻进程），GPUI 设置中心与扩展插件按需在隔离子进程中运行，并内建零插件安全模式恢复窗。

## 2. 安装、进程与数据目录变化

新版统一为单文件便携交付（解压仅含 `AF-Desktop.exe` 与 `LICENSE`），且数据目录与旧版完全隔离，**不会覆盖或破坏你原有的 `v1.8.1` 配置**：

| 对比项 | 旧版 AF Media Bar (`v1.8.1`) | 新版 AF-Desktop (`v2.0.0`) |
| --- | --- | --- |
| **技术栈** | C# / WPF 单进程 | Rust + `wgpu` DX12 + DirectComposition + `GPUI Kit`（单文件交付 + 按需子进程隔离） |
| **日常启动入口** | `AFMediaBar.exe` | **`AF-Desktop.exe`**（双击即用、无黑框、单实例互斥锁，平时任务管理器仅 1 个常驻进程；图标与开源声明编译内嵌） |
| **后台与隐藏角色** | 单可执行文件包揽全部职责 | 默认进程内嵌 `af-runtime` 后台线程（唯一配置写入者）；隐藏角色按需调度：`--settings`（短生命周期 GPUI 设置中心，关窗自动退出）、`--runtime`（独立后端/安全模式/黑盒测试）、`--cli`（诊断与自动化 CLI）、`--licenses`（开源许可声明） |
| **用户数据与日志目录** | `%LOCALAPPDATA%\AFMediaBar` | **`%LOCALAPPDATA%\AF-Desktop`**（程序安装/解压目录保持只读零写入） |
| **仓库与开源许可** | [af-desktop/AF-Desktop (`legacy/v1.8.1-wpf` 分支归档，保留历史 Releases)](https://github.com/af-desktop/AF-Desktop/tree/legacy/v1.8.1-wpf) | [af-desktop/AF-Desktop](https://github.com/af-desktop/AF-Desktop)，主仓库采用 **[GPL-3.0-only](../LICENSE)** |

## 3. 功能对照表

媒体栏详细视觉与交互对标规范可参阅 [媒体栏复刻规范](design/media-bar-parity.md)，版本完整记录见 [CHANGELOG.md](../CHANGELOG.md)。

| 功能领域 | 旧版 `v1.8.1` | 新版 `AF-Desktop v2.0.0` |
| --- | --- | --- |
| **任务栏媒体栏** | 单条任务栏媒体栏与基础避让 | 支持 4 种对齐动态伸缩避障、**`Shift` + 拖拽拆分为多独立岛**、岛内物理槽位换序与对象级微工具条编辑 |
| **歌词与逐字渲染** | 本地与在线歌词、逐字高亮 | 多源渐进匹配（LRC 秒出 + 逐字源平滑升级）、`GlyphSprite` 字形级扫字/羽化/双层辉光/景深模糊、译文/音译过滤、零依赖繁转简 |
| **音频、频谱与指标** | WASAPI 频谱与基础系统监控 | WASAPI 端点自动迁移、9 款单 Pass 频谱（默认跟随 HCT 强调色、暂停归零停帧）、6 款 CPU/内存/GPU/网络指标与 9 种外设 HID 电量 |
| **悬停与快捷控制** | 悬停控制按钮、音量调节 | 栏内景深模糊控制 / 栏外自适应悬停控制条、封面悬停缩放或浮光预览卡、音频端点切换浮层、切歌通知浮窗 |
| **桌面卡片** | 基础桌面歌词/媒体展示 | 桌面媒体卡支持 8 向缩放、置顶锁、**`Win+D` 显示桌面保持可见**、多卡边缘/中心线吸附、滚轮浏览歌词并点击跳进度 |
| **独立双形态计时器** | 无 | **全新新增**：任务栏独立计时器岛 + 桌面计时器卡并存，支持倒计时/番茄钟/正计时、滚轮调时与原生 Acrylic 到期提醒 |
| **设置中心** | 内嵌 WPF 设置窗口 | 按需独立子进程 `AF-Desktop.exe --settings`（`GPUI Kit`），关闭后自动退出不占内存，修改跨进程实时热生效并支持分组重置 |
| **皮肤与深浅色同步** | 主题配色与模糊背景 | 唯一 `af-skin` Design Token、Win11 原生 Acrylic/Mica 底座、HCT 封面取色、系统深浅色与高对比实时同步 |
| **安全模式与排障** | 手动清理配置与查看日志 | **全新新增**：连续启动崩溃自动退回零插件极简原生恢复窗（禁插件 / 备份并恢复默认 / 一键导出白名单脱敏诊断包） |
| **卸载与无损回退** | 卸载程序并手动清理用户目录 | 退出后删除解压目录与 `%LOCALAPPDATA%\AF-Desktop` 即净卸载；原 `%LOCALAPPDATA%\AFMediaBar` 完好保留，随时可回退 |

## 4. 常见问题（FAQ）

### Q1：旧版 `v1.8.1` 的配置文件会自动导入新版吗？

**暂不自动导入。** 由于新版引入了任务栏多岛布局、双形态组件与跨进程共享皮肤令牌，配置结构已全面重构，按 [ADR-0011](decisions/0011-prerelease-settings-reset.md) 采用全新 `schema1` 格式在 `%LOCALAPPDATA%\AF-Desktop` 干净启动。旧版 `%LOCALAPPDATA%\AFMediaBar` 中的所有文件均原封不动保留，你可以对照旧版习惯在 `af-settings` 中快速完成配置。

### Q2：体验新版时可以和旧版同时运行吗？

两个版本的单实例互斥锁与数据目录彼此独立，不会损坏任何数据；但**建议在启动 `AF-Desktop.exe` 前先退出旧版 `AFMediaBar.exe`（并在旧版中关闭开机自启）**，避免新旧两套任务栏窗口在系统任务栏同一区域叠加，或同时采集 WASAPI 音频与 SMTC 媒体会话。

### Q3：解压后只有 `AF-Desktop.exe` 和 `LICENSE`，图标、设置中心和命令行工具在哪里？

日常使用、固定快捷方式只需运行 **`AF-Desktop.exe`**（详情见 [主文档安装说明](../README.md#安装与卸载)）：
- 品牌图标、许可协议与第三方开源声明均已直接编译内嵌在 `AF-Desktop.exe` 中（便携包不再散落 `assets/` 或多余 `.exe`）；
- 无参启动平时在任务管理器仅驻留 **1 个 `AF-Desktop.exe` 进程**（内嵌唯一后台线程与渲染宿主）；
- 右键任务栏组件或托盘图标会自动拉起 `AF-Desktop.exe --settings` 设置中心（关闭窗口后自动退出释放内存）；
- 排障或开发者场景可通过隐藏角色调用 `AF-Desktop.exe --cli`、`--runtime`、`--licenses` 与 `--safe-mode`，普通用户无需手动输入参数。

### Q4：GitHub 开源便携版与即将上线的 Microsoft Store / Steam 版功能一样吗？

**100% 完全一致。** GitHub 开源版（`GPL-3.0-only`）永久免费且包含全部功能，绝不人为设卡或阉割；即将上线的商店版仅提供平台原生信任安装与后台自动更新便利，适合希望省心省力并支持独立开发者持续维护的用户。
