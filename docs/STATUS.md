# AFD 活体进度基线（STATUS）

- **版本与阶段**：`v2.0.0` · `M0`、`M1` 已完成 → **M2 核心闭环已就绪，进入发版工程底座与实机签收阶段**（活动路线图与故事见 [ROADMAP.md](ROADMAP.md)，真实模块列表见 `apps/` 与 `crates/`）。
- **核心自动化验证基线**：
  - 发版与门禁：`tools/dev.ps1 -Action Docs` 与 `Check` 全绿 · `token_guard` **`11/11`** · `hygiene_guard` **`3/3`**（纯有效生产行 **SLOC** 统计：自动剥离 `#[cfg(test)]`、注释与空行，新建 ≤ 800 SLOC、存量老文件基线 +150 SLOC 缓冲与重复 `with_alpha`/`WHEEL_NOTCH` 拦截） · `[profile.dist]` 单可执行便携包 `AF-Desktop-v2.0.0-win64-portable.zip` **`24.13 MiB`**（仅含 `AF-Desktop.exe` `65.48 MiB` + `LICENSE`；非 UI 依赖瘦身后 **520** 个外部生产依赖许可证审计通过，`Cargo.lock` `861 -> 830`）
  - 稳定性与黑盒演练：50 次切歌内存门禁 **`+0.14/+0.08 MiB`** · `runtime_process` 黑盒演练 **`6/6`** · `unified_cli` 单二进制黑盒演练 **`3/3`** · 实机单进程冒烟与任务栏三项实机验证通过（Win11 Build 29728 + TranslucentTB：静置透明零黑底、`outsideRgnChangedPixels=0`、开开始菜单持续 1.1s 像素 `15400/15400` 保持且 `generation=1` 零重建、右键任务栏持续 1.1s 零跳动）
  - 任务栏与多岛套件：`multi_island_avoidance_suite` **`5/5`** · `af-taskbar` 含自动隐藏运动状态机 **`15/15`** · `taskbar_suite_tests` **`8/8`**
  - 视觉像素门禁：Release 离屏像素门禁 **`122/122`**（4 确定性 + 113 单因子探针 + 5 无障碍，`layout_ok: true`）；支持 `--acceptance-export <dir> [--section all|oob|taskbar|desktop-card|overlays|spectrum|lyrics|timer] [--verify]` 局部特写切片与频谱真实柱数/亮度波峰结构断言
  - Step 1 体验抛光已落地：频谱 `9–48` 柱（默认 `22`）真生效与 `preferred_width_dip` 定宽动态伸展；歌词 `Char + SoftFeather` 跨字世界坐标连续柔光羽化 + 桌面卡/任务栏双端比例对齐与 `~200ms` 余辉渐隐；8 区域上下文分流右键菜单 + 关闭/恢复组件 + 修复 `Choice::Exit` 孤儿设置进程；独立岛（性能监控/计时器）3 选 1 `PluginSurfaceOverride`（`CoverBackdrop` 自动回退 `Frosted`）
  - Step 2 计时器进化与弹簧过渡已落地：任务栏计时器岛 3 套视觉样式（`MinimalLine`/`MiniRing`/`CapsuleFill`）+ 番茄阶段微胶囊/轮次圆点 + 末 10 秒呼吸脉冲；桌面计时卡无阻塞 `Spring` 缩放变形（缩小精工桌表 ↔ 拉大预设胶囊/自定义任务标签/番茄轮次预览/正计时计次 Lap 列表）+ 完成态呼吸提示 + 灵动到期横幅（`再来一轮 / +5 分钟 / 关闭`）与纯 Rust 合成双音风铃提示音；内联编辑浮卡与音频混音浮层接入共享 `PanelHeightSpring`（近临界零过冲、锚定边 0 像素漂移）；6 条长期架构与设计铁律沉淀至原生设计规范
  - Step 3 桌面媒体卡质感飞跃已落地：可拖拽/点击精致进度条（常态 `2.5 DIP` ↔ 悬停弹簧 `4.5 DIP` + 唱头圆点 + 悬停时间预览 + 等宽刻度 + `Esc`/失捕获取消）；可选柔和封面流光底纹（低频高斯漫射 + `~400ms` 切歌交叉渐变 + 高对比度/无透明安全降级）；可选迷你律动频谱装饰（`SpectrumView` 控制栏右侧留白 + `130%` Fit-to-Box 零重叠 + 暂停/遮挡/隐藏 0 FPS 停绘）；可选沉浸模式（离开 `1.2s` 弹簧淡隐控制栏，移入瞬时浮出）与分区滚轮（歌词区滚歌词 / 封面与底栏区调音量）；全部开关同步接入 `af-contract`、右键菜单与 `af-settings`

## 1. 核心已落地资产摘要

| 领域 | 已落地能力与关键证据 |
| --- | --- |
| `af-render` | wgpu 2D 视觉库（[rendering.md](design/rendering.md)）：图元/路径/SVG、真多边形闭合填充、`Effect::BlurSaturated`（单 Pass 饱和高斯模糊）、`GlyphSprite` R8 水平扫字羽化与模糊图集、按 Unicode 区块按需补单字体文件与 `reset_shaping`、汉字静态字重向下吸附防误粗、整数物理像素对齐、预乘 sRGB 无泛白、`SurfaceState` 多表面局部重绘（移除 `pollster`）、公共 `with_alpha` 与 `DpiScale`（`dip_to_px`/`px_to_dip`）；Iris Xe 静止 0% GPU、拖动/频谱 17.1ms p95 |
| `af-skin` / `af-widgets` | `#![forbid(unsafe_code)]` 唯一 Design Token（HCT 封面取色、纯无状态前景指示器自适应 `adaptive_indicator_accent`/`adaptive_progress_track`/`adaptive_contrast_halo` 与高对比 `toolbar_label_foreground`、`NativeBackdropKind`、25 枚 `IconId` 三套 24×24 SVG 包、`ControlState` 6 态、`ToolbarButtonColors`、6 组浮层派生填充/描边色与预设强调/歌词色板）与零 Win32 积木层：`SurfaceFrame`（暗色外描边最小 alpha `38`，浅色原生毛玻璃外描边柔化 `≤ 18` + 同心 `1px` 内微高光环防 8 DIP 圆角叠暗）、`CoverBox`/`adaptive_cover_size` 统一 SMTC 多尺寸封面自适应接口（`Taskbar`/`DesktopCard`/`TrackToast`/`FullPanel`/`PreviewHalo`）与自适应封面线/注水进度、`TrackText`/`MarqueeTrackText`（80–130% Fit-to-Box 高度收缩）、`LyricView`（逐字/译文/音译/繁转简与 44 DIP 高缩放零削顶夹取）、`SpectrumView`（9 款单 Pass 样式 + `SpectrumStyleParams` + `Widget/Backdrop`）、`MetricsView`（6 样式 + `Cycle/Split` + `outer_framed` 去双竖框 + `Bar` 82 DIP 防截断）、`TaskbarTimerView`（多模式后台指示点 + HCT 适应）、`ActionControl`（强制两级提示）、`taffy` 无状态声明式 `af_widgets::ui` 共享微控件（64 DIP 子标签防截断、`CompactSlider`、`CycleSelector`、`ToggleChip`、`SegmentedGroup`、`ColorSwatchRow`、`WheelAccumulator`/`WHEEL_NOTCH`、`DebouncedCommit`、`ValuePulse`）与 `token_guard` / `hygiene_guard` 门禁 |
| `af-contract` / `wire` / `client` / `diagnostics` | `schema1` 强校验契约、`{pipe}`/`{pipe}-events`/`{pipe}-bus` 引用计数按需共享流、布局编辑 `Topic::LayoutEdit`、NONS/SMTC 队列契约、9 项内置插件目录契约（新增默认 `NotInstalled` 可选 `metrics` 性能监控插件、顶层 `Settings.metrics` 与 `Scope::Metrics`，[plugins.md](design/plugins.md)）；四进程 JSONL 白名单脱敏日志（`af-diagnostics` 移除 `time`，改用 Win32 时钟）、`request_id`、崩溃栈有界刷盘、`safe-mode.json` 启动计数状态机与诊断包导出 |
| 纯领域库（`audio` / `lyrics` / `media` / `taskbar` / `components` / `motion`） | 其余库 `#![forbid(unsafe_code)]`，`af-lyrics` 设为 `#![deny(unsafe_code)]`（仅 `encoding.rs` 调 Win32 编码，移除 `base64`/`encoding_rs`/`html-escape`/`lyrics-core`/`lyrics-parsers`/`regex`）：8192 FFT 频谱与物理容器同名端点自动迁移、9 种 HID 外设电量；多源歌词渐进上屏/逐字升级/原位缓存更新/零依赖繁转简；酷狗 `kugou.dll` x64 特征码反解、SMTC 30s 半开熔断自愈、QQ 音乐辅助窗过滤；任务栏 4 对齐模式安全段避障求解、40 DIP 挡位与物理槽位拆岛换序、自动隐藏任务栏运动与显隐纯状态机（`af_taskbar::motion`，4px 边缘带/2 样本稳定/同安全区三次缓出回位）；160–220ms 零过冲弹簧与静止 0 FPS 收敛 |
| `af-desktop`（单可执行入口） | 统一发行入口 `AF-Desktop.exe`（嵌入品牌 `.ico`/PNG、`VERSIONINFO`、`PerMonitorV2` 清单、`LICENSE` 与 `THIRD-PARTY-NOTICES.md`、Release 无黑框）；无参双击单进程运行（后台线程内嵌 `af-runtime` + 独立线程 SMTC 隔离 + 主线程 `af-host`），支持 `--settings`（关窗 `<=1.5s` 退出）、`--runtime`、`--cli`、`--licenses`、`--safe-mode` 隐藏角色与异常退避自愈 |
| `af-runtime` / `af-cli` | 唯一设置写入者；原生异步 WinHTTP 客户端与 `WinHttpCrackUrl`（移除 `reqwest`/`url`/`base64`/`futures-util`）；按 `Target` 聚合频谱与暂停/静音门控、共享 PDH/GPU 指标流（受 `metrics` 插件启停门控，未安装/禁用 0 采样）、Apple Music 两轮原名解析、SMTC 隔离恢复（独立守护走 `--smtc-worker` Job Object 子进程、单进程内嵌走独立线程管道隔离，大图 `4096/64 MiB` 限额与 `2500ms` 冷启动超时保护）、NONS 伴侣队列、三模式并行 0 轮询计时器引擎（倒计时/秒表/番茄钟独立槽位互不打断、多槽位最早截止调度）、零插件安全模式；`af-cli --json` 全链路静默操控与离线夹具 |
| `af-host` / `af-settings` | 9 类 `backdrop.rs` 原生玻璃表面 + 嵌入式任务栏条（48 DIP 任务栏 44 DIP 岛体净高、底部进度条圆角/外框内缩与封面同心圆角防左缘重影、`WS_CHILD \| WS_EX_LAYERED` 保留 DWM 重定向表面 + `af-render` 离屏预乘 BGRA8 `UpdateLayeredWindow` 提交与区域内 `alpha>=1` 命中保底、`FindWindowW` 补漏防沉浸 band 误删、UIA 菜单/弹出层/尺寸边界过滤与残缺锚点快照保持、自动隐藏横轴滑出跟随与边缘 2px 穿透隐藏） + 栏外透明护边悬停条；统一唯一岛坐标布局与**任务栏岛双物种尺寸宪法**（物种 A 媒体栏保留 `auto_width` 与左右拉宽把手；物种 B 独立性能监控岛与计时器岛隐藏左右无极拉宽把手，性能监控按 6 款样式 × 轮播/并列指标数严丝合缝算宽，计时器提供 `紧凑挡 (S)` / `标准挡 (M)` 两档精选锁宽）并为媒体主岛提供有媒体/无媒体独立显隐；任务栏表面材质收口为互斥 3 选 1（`透明`/`磨砂`/`封面底纹`）零假开关；三岛全面接入 `PluginAccentOverride` 独立强调色继承覆写（`FromCover` 无封面或无有效主色自动平滑回退 Windows DWM 系统强调色）；`edit_toolbar/` 以 `468 DIP` 固定宽 Win11 混合层级零缩写整齐表单（与桌面卡片一致的原生玻璃基底及 `card_overlay_opacity` 0–100% 实时联动 + 80–130% 缩放）+ 条件缩进子面板 + 纯单色矢量 `< >` 箭头 + 贴边锁位标签坞驱动 `EditTarget::{MediaBar, Timer, Metrics}` 三插件专属编辑浮卡；桌面媒体卡与计时器卡 80–130% Fit-to-Box 零重叠零裁切；统一公共 `AdaptiveLuminanceService` 与共享 `DesktopCardShell` 底座；GPUI 双层侧边栏控制中心（媒体/性能监控/计时器三页均接入共享独立强调色行与计时器 S/M 挡切换）、实时换肤、乐观锁冲突重试与「关于 / 开源许可」内嵌全文查阅 |

## 2. 待维护者实机验收清单

- **任务栏与多岛编辑**：4 种对齐模式切左/中/右/自动立即可见不消失与 `auto_width` 迟滞伸缩/避障；统一单布局无媒体局部折叠（独立/合并计时器与性能监控岛纹丝不动）；全套快捷按钮常驻/栏内/栏外配置与编辑态 100% 所见即所得；Shift+拖出独立岛重启保留与 160–220ms 弹簧落位；右键对象级局部编辑微工具条（媒体栏 / 计时器 / 性能监控各自独立菜单与专属编辑条，合岛右键命中仍直达对应插件编辑态，合岛恢复默认拆回独立 `Tray` 岛）。
- **性能监控独立插件**：默认未安装零占位与零后台采样；在「插件管理」安装启用后以独立任务栏岛常驻（不随媒体播放状态折叠）；独立「性能监控」设置页指标勾选、轮播/分栏、6 款外观样式与轮转间隔实时同步，禁用/卸载后立即零占位停采。
- **桌面多卡与 `Win+D`/吸附**：媒体卡与计时器卡彻底解耦同屏并存、自适应封面比例不挤爆歌名、8 向缩放与置顶锁；边缘/中心线/12 DIP 互吸（`Alt` 临时禁用）与新开防完全重叠；按 `Win+D` 卡片稳留桌面可见且切回普通应用自然退回底层；显卡驱动重置自动恢复。
- **双形态计时器与到期提醒**：默认独立 `timer` 岛在无媒体/隐藏媒体栏时常驻，支持左键启停、滚轮 ±1 分钟、右键预设与独立精简编辑态；倒计时/番茄钟/正计时三模式并行运行互不打断，卡片标签与任务栏展示后台运行指示点；任一槽位归零默认配置下稳定弹出原生 Acrylic 柔和提醒浮窗。
- **原生玻璃材质与深浅热切换**：9 类顶层玻璃表面实机 Acrylic/Mica 模糊、圆角阴影与首帧零闪黑；系统深浅/透明开关/高对比实时热切换零分裂；中暗蓝/紫半透任务栏紧邻采样与复杂壁纸下栏外悬停条护边可读性。
- **频谱、封面悬停、逐字歌词与控制中心**：32 段 9 款频谱瞬态回落与静音/暂停 0% GPU；封面 `Zoom`（`1.38x / -3 dip`）与自适应比例 `FloatingHalo` 预览卡；5 款逐字歌词预设 + 4 轴自定义混搭与繁转简双端同步；桌面卡滚轮浏览 3.5s 回弹与点击跳进度；`af-settings` 图标大小 `14–26 dip`、两级悬停提示开关、快捷键录制与分组重置实时生效。
- **多屏/混合 DPI、容灾与便携体验**：跨屏混合 DPI 拖拽与浮层锚定、双显卡核显稳锁与高频切歌 `PrivateWS`/`Commit` 平稳度、RDP/物理静音频谱门控、Explorer 重启与无 `Shell_TrayWnd` 降级、连续崩溃 `--safe-mode` 恢复窗交互，以及双击即用与便携包实机体验。

## 3. 历史重大坑点与工程铁律

- **进程与渲染栈隔离**：严禁在同一运行进程内同时初始化 `af-render`、GPUI 与 Bevy（统一 `AF-Desktop.exe` 通过无参单进程 + `--settings` 临时子进程与外部插件进程保持渲染栈进程级隔离）；`Full`/全量重建前须先退出常驻 `AF-Desktop.exe` 防 `.exe` 文件锁。
- **PowerShell 同步调用 GUI 子系统二进制**：`AF-Desktop.exe` 在 Release/Dist 启用 `windows_subsystem = "windows"`，PowerShell 中裸调用不会等待退出码或捕获 stdout，脚本调用 `--cli`/`--licenses`/`--acceptance-export` 须经管道（`| Out-Null` / `| Out-String` / `| Out-Host`）强制同步。
- **WinEvent 作用域**：`EVENT_OBJECT_LOCATIONCHANGE` 必按 Explorer 任务栏 PID 安装，严禁全局 `idProcess = 0`（打开 `cmd`/全屏应用会触发事件风暴与卡顿）。
- **DX12 交换链帧延迟**：多窗共享 DX12 宿主交换链必须设 `desired_maximum_frame_latency = 2` 防主线程阻塞。
- **极简安全模式恢复窗**：无 ComCtl32 v6 清单的恢复窗严禁调用 `TaskDialogIndirect`（入口即崩），须用标准 `STATIC`/`BUTTON` 配合 `GetDpiForWindow` 缩放。
- **无黑框子进程拉起**：GUI 进程拉起 `af-runtime` 必加 `CREATE_NO_WINDOW`。
- **Win11 原生磨砂禁用私有旧 API**：统一用官方 `DWMWA_SYSTEMBACKDROP_TYPE` + 0% 默认叠加层，严禁回退 `SetWindowCompositionAttribute`（在 Win11 26200 浅色模式会退化为不透明灰板）。
- **Win11 Build 29728 任务栏开始菜单与右键菜单双坑**：① 激活开始菜单时系统将 `Shell_TrayWnd` 提升至沉浸 band，`EnumWindows` 暂时跳过该句柄（曾触发 `AF-HOST-025` 误删宿主），且 DWM 重投影会丢弃 `WS_EX_NOREDIRECTIONBITMAP` 跨进程 DComp 子窗；必须用 `FindWindowW`/`FindWindowExW` + 类名复核维持父窗列表，并对任务栏子窗采用 `WS_CHILD | WS_EX_LAYERED`（无 `WS_EX_NOREDIRECTIONBITMAP`）+ `UpdateLayeredWindow` 预乘 BGRA8（交互区域内写 `alpha >= 1` 保底命中）以兼顾透明无黑底、开始菜单常显与静止 0% GPU；② 右键任务栏弹出 XAML 菜单（`TaskbarExtendedUIFlyout` / `MenuItem` / 轻触遮罩）时 `FromHandle` 可能返回菜单或残缺子树，必须过滤菜单控件/顶层弹出层、校验横轴带内与 `8..=260 DIP` 尺寸并在锚点退化时保留旧稳定快照。
- **Win11 Build 29728 无边框玻璃陷阱**：实证纯 `WS_POPUP` 即使 `DwmSetWindowAttribute` 返回 `S_OK` 也会退化为不透明灰/白块（Dark `[84,84,84]` / Light `[211,211,211]`），`WS_EX_NOACTIVATE`/失焦浮窗亦然。必须统一经 `backdrop.rs` 配置：`WS_POPUP | WS_THICKFRAME` + `WS_EX_NOREDIRECTIONBITMAP` + 空画刷 + `WM_NCCALCSIZE -> 0` + `DWMWA_BORDER_COLOR/CAPTION_COLOR = DWMWA_COLOR_NONE` + `SWP_FRAMECHANGED` + `WM_NCACTIVATE` 转发 `DefWindowProcW(1, -1)` 并在 `SW_SHOWNOACTIVATE` 后主动发送 `WM_NCACTIVATE(1, -1)`（裸返回 `LRESULT(1)` 无效）。
- **Windows SDK DXC 断言陷阱**：SDK `10.0.28000.0` 自带 DXC `1.9.2602.17` 编译 `glyphon 0.12.0` 顶点着色器触发内部断言，须切 SDK `10.0.26100.0`（DXC `1.8.2502.11`）。
- **黑盒集成测试互斥锁**：`runtime_process` 集成测试共享全局更新互斥锁，并行执行会互相抢锁，必须加 `--test-threads=1`。

## 4. 后续结构演进与参考开源仓

- **延后结构演进留意点**：超千行核心大文件按子模块渐进拆分（`P2-14`/`P2-15`）；`MediaApplication` 频谱对 Electron/浏览器音频子进程迁移对账（`P2-08`）；计时器 P1 联动动作与专注时长统计按需补齐（见 [ROADMAP.md](ROADMAP.md)）。
- **参考开源仓**：`komorebi`（Rust 窗口管理+CLI）、`ZenDesktop` / `DeskBox`（桌面图标收纳）、`Seelen-UI` / `zebar` / `VPet`。
