# AFD 前后端能力速查手册

> 权威契约源码见 [af-contract](../crates/af-contract/src/lib.rs) 与 [af-client](../crates/af-client/src/lib.rs)；插件隔离与挂载见 [plugins.md](design/plugins.md)。

## Part 1：`af-runtime` 后端能力与 IPC 速查

### 1.1 端点、信封与错误码

- **管道命名**（按当前登录用户 SID 隔离，见 `af-wire`）：
  - `{pipe}`：单次请求/响应命令管道（`MAX_IN_FLIGHT=8`，`IO_TIMEOUT=3s`，`ADMISSION_TIMEOUT=200ms`）
  - `{pipe}-events`：只读媒体快照订阅管道（慢客户端合并至最新快照，单次最多 `MAX_MEDIA_EVENTS=8`）
  - `{pipe}-bus`：统一实时事件总线与按需共享数据流（`MAX_SUBSCRIBERS=16`，持有连接即持有引用计数租约）
- **信封约束**：`protocol_version = 1`、`protocol_schema = "schema1"`、必填非 nil `request_id: Uuid`、`#[serde(deny_unknown_fields)]`、单帧上限 `MAX_FRAME_BYTES = 1 MiB`（4 字节 LE 长度头 + JSON）。
- **错误码**：
  - `AF-IPC-001` 版本/schema 不符 · `002` 非法请求/字段 · `003` 超时 · `004` 不可用/锁屏/忙 · `005` 被拒绝（含 `instance_id` 过期） · `006` 响应不匹配
  - `AF-SETTINGS-001` 只读 · `002` 初始化失败 · `003` 参数非法 · `004` 写盘失败 · `005` 修订冲突（乐观锁）
  - `AF-TIMER-001` 参数非法 · `002` 代际冲突

### 1.2 `{pipe}-bus` 按需共享数据服务（引用计数租约）

| Topic (`snake_case`) | 推送通道 | 订阅参数 `SubscriptionOptions` | 启停与聚合策略 |
| --- | --- | --- | --- |
| `timer` | broadcast | 无 | 0 轮询截止时刻驱动；连接首帧推 `reset: true` 基线 |
| `settings` | broadcast | 无 | 仅 `af-runtime` 写盘后广播 `{ revision, theme, plugins_enabled }` |
| `spectrum` | watch（防 lag） | `spectrum_target` / `spectrum_bands` (`9..=32`) / `spectrum_fps` (`5..=30`) | 按 `spectrum::Target` 聚合多目标订阅（`BusDemand::spectrum_demands`，同目标取 `max(bands)`/`max(fps)` 并按端节流重采样）；**0 订阅或锁屏全停**，**媒体暂停仅停 `FollowMedia`/`MediaApplication`（不饿死 `SystemDefault`/`AllApplications`/`Endpoint`）**；频谱流事件与离散 `Broadcast` 序列号解耦 |
| `metrics` | broadcast | `metrics_gpu` (`bool`) | 单条共享采样线程（`1s` 周期，含 CPU/MEM/进程 WS/网速/可选 GPU）；多端 `gpu` 取逻辑或；**0 订阅自动停采释放 PDH** |
| `lyrics` | broadcast | 无 | 状态变更时推送 `{ snapshot, document? }`（总线内嵌文档上限 `2000` 行，超长由 `LyricsDocument` 按需拉取）；**0 订阅取消后台在途取词** |
| `layout_edit` | broadcast | 无 | 广播 `{ active: bool }` 双向同步任务栏/控制中心布局编辑态；连接首帧或晚到自动推当前状态 |

> 连接 `{pipe}-bus` 传 `after: Some(Cursor { instance_id, sequence })` 可断线续订；实例变更或 `sequence` 越界时后端自动发 `reset: true` 最新基线。

### 1.3 `af-contract` 命令与响应矩阵

> 标 `*` 的写命令须校验 `instance_id`（防跨重启误操作）；`SettingsApply` 另需 `revision`。锁屏/休眠时仅保留状态、设置、诊断、更新状态/取消、计时器与插件命令。

| 领域 | `Command` 变体 | 主要 `Reply` 变体 | 备注 / 边界 |
| --- | --- | --- | --- |
| 媒体 / SMTC / 网易云 / 酷狗 | `MediaList` / `MediaSelect { target }` / `MediaArtwork { target }` / `MediaControl { target, operation, position_ms? }` / `MediaActivate { target }` | `MediaList` / `MediaSelected` / `MediaArtwork` / `MediaControlled` / `MediaActivated` | SMTC 运行于独立 `--smtc-worker` 子进程（Job Object + 退避熔断）；网易云/酷狗独立内存读数与 SMTC 合并；`Seek` 必带 `position_ms`；`MediaArtwork` Base64 受 1 MiB 帧上限约束 |
| 播放队列 / NONS | `QueueInspect` / `QueueControl { instance_id*, command }` | `Queue` | NONS 伴侣开放 API 优先，离线降级 SMTC 会话；支持 `Jump` / `Shuffle`（校 `queue_revision`） |
| 歌词 | `LyricsInspect` / `LyricsDocument` / `LyricsTestSource { source_id, use_proxy? }` | `LyricsInspected` / `LyricsDocument` / `LyricsSourceTested` | 源：`Netease` / `NeteaseSearch` / `QQMusic` / `Kugou` / `SodaMusic` / `LRCLIB` / 本地，含 `AppleMusic` 曲库探测与两轮原名解析（开启逐字优先时纯 LRC 不提前收口、不截胡高置信 `>=70` 逐字源 QRC/YRC/KRC；无时长未命中不落 6h 负缓存）；`TestSource` 预算 `2.3s` |
| 流式频谱 | `SpectrumInspect { target, band_count }` | `SpectrumInspected` | 常驻流正在采集同一 `target` 且帧新鲜（`<=250ms`）时 `<1ms` 直接重采样返回；否则回退单次探针 |
| 性能指标 | `MetricsInspect { gpu }` | `MetricsInspected` | 单次采样探针（`1s` 返回 3 样本）；常驻消费端改用 `{pipe}-bus` `Topic::Metrics` |
| 音频设备 / 音量 / 路由 / 蓝牙 / 空间 | `AudioDevices` / `AudioSessions` / `AudioApplications` / `AudioSetDefault*` / `AudioApplicationControl*` / `AudioApplicationRoute*` / `AudioBluetoothDevices` / `AudioBluetoothBattery*` / `AudioSpatial*` / `AudioOpenSoundSettings` | `AudioDevices` / `AudioSessions` / `AudioApplications` / `AudioDefaultChanged` / `AudioApplicationControlled` / `AudioApplicationRouted` / `AudioBluetoothDevices` / `AudioBluetoothBattery` / `AudioSpatial` / `AudioSoundSettingsOpened` | 单有界 Core Audio 工作槽；`AudioDevices` 自动触发同名唯一设备迁移写回；蓝牙电量含 HID 第 3 级回退 |
| 计时器 | `TimerStatus` / `TimerControl { instance_id*, expected_generation?, action }` | `Timer` | 支持 `Countdown` / `Stopwatch` / `Pomodoro`（`SetMode` 仅复位就绪态）；`expected_generation` 防并发覆盖 |
| 设置 / 皮肤 | `SettingsGet` / `SettingsApply { instance_id*, revision, mutation }` | `SettingsSnapshot` / `SettingsApplied` | `af-runtime` 为唯一写入者；`appearance.theme` 变更写 `AF-SKIN-001` 并广播 `Topic::Settings` |
| 任务栏 / 布局编辑 / 输入 / 通知 / 显示器 | `TaskbarInspect` / `TaskbarPublish { snapshot }` / `LayoutEditGet` / `LayoutEditSet { instance_id*, active }` / `InputInspect` / `NotificationsInspect` / `DisplaysList` | `TaskbarInspected` / `TaskbarPublished` / `LayoutEdit` / `InputInspected` / `NotificationsInspected` / `Displays` | `TaskbarPublish` 驱动可见性剪枝与鼠标钩子按需启停；`LayoutEditSet` 广播 `Topic::LayoutEdit` |
| 插件 | `PluginsList` / `PluginSetState { instance_id*, plugin_id, installed, enabled }` | `Plugins` | 内置目录见 `af_contract::plugins::builtin_catalog()`；默认仅 `media_bar` 与 `media_card` 启用 |
| 应用 / 自启 / 更新 / 诊断 | `Status` / `Stop` / `StartupGet` / `StartupSet*` / `UpdateStatus` / `UpdateCheck` / `UpdateDownload*` / `UpdateInstall*` / `UpdateCancel*` / `DiagnosticsInspect` / `DiagnosticsMemory*` / `DiagnosticsPrune*` / `HomeInspect { refresh }` | `Status` / `Stopping` / `Startup` / `Update` / `MemoryRequested` / `Diagnostics` / `DiagnosticsPruned` / `Home` | 连续启动崩溃进入零插件安全模式；`DiagnosticsPrune` 释放历史音频/歌词缓存 |

### 1.4 `af-client` 最小调用示例

```rust
use std::collections::BTreeSet;
use af_client::{connect_bus_async, query_async, watch_media_async};
use af_contract::{
    Command, Reply,
    bus::{Payload, SubscriptionOptions, Topic},
    spectrum::Target,
};

let reply = query_async(Command::Status).await??;
if let Reply::Status { instance_id, .. } = reply { /* 单次查询 */ }

let _events = watch_media_async(None, 1).await??; // 媒体快照流

// 长连接按需共享流（Drop 即自动退租停采）
let topics = BTreeSet::from([Topic::Spectrum, Topic::Metrics, Topic::Lyrics]);
let opts = SubscriptionOptions {
    spectrum_target: Some(Target::FollowMedia),
    spectrum_bands: Some(22),
    spectrum_fps: Some(24),
    metrics_gpu: Some(false),
};
let mut stream = connect_bus_async(topics, Some(opts), None).await?;
while let Ok(Ok(event)) = stream.next().await {
    match event.payload {
        Payload::Spectrum { snapshot } => { let _levels = snapshot.levels; }
        Payload::Metrics { snapshot } => { let _cpu = snapshot.cpu_percent; }
        Payload::Lyrics { snapshot, document } => { let _ = (snapshot, document); }
        _ => {}
    }
}
```

### 1.5 调试与工程底线

- **常用 `af-cli --json` 静默验证**：
  - `af-cli app status --live --json` · `af-cli app stop --live --json`
  - `af-cli media list --live --json` · `af-cli lyrics inspect --live --json` · `af-cli lyrics document --live --json` · `af-cli lyrics test-source --source <id> [--proxy <bool>] --live --json`
  - `af-cli spectrum inspect [--follow-media] [--bands <n>] --live --json` · `af-cli metrics inspect [--gpu] --live --json`
  - `af-cli timer status --live --json` · `af-cli timer watch --live --json` · `af-cli queue inspect --live --json` · `af-cli plugins list --live --json`
  - 离线：`af-cli verify --suite <smoke|parity> --json` · `af-cli lyrics replay --fixture <file> --json`
- **底线**：UI/输入线程禁等 I/O、UIA、网络或音频枚举；`af-runtime` 为唯一设置写入者；生产日志走 `af-diagnostics` JSONL（禁 `println!`/`eprintln!`，脱敏无完整路径/密钥/歌词或媒体标题原文）；写盘失败保留旧有效数据。

---

## Part 2：前端积木与视觉渲染速查

### 2.1 `af-render` 绘制原语与离屏导出

- **核心约束**：`#![forbid(unsafe_code)]`；坐标/圆角/字号全为逻辑 DIP；输入颜色为直通 sRGB `[u8; 4]`（`Color`），统一通过 `af_render::with_alpha(color, alpha)` 调透明与 `DpiScale::from_dpi(dpi)`（`dip_to_px`/`px_to_dip`）做 DPI 换算；中间层与合成器输出遵循预乘 sRGB alpha。
- **`Frame<'a>` 与 `Renderer`**：
  - 提交顺序：`clip(Option<Rect>)`、`damage(Rect)`、`show_damage(bool)`、`quad(rect, radius, paint)`、`shape(rect, Shape, paint)`、`ellipse(rect, paint)`、`mesh_paint(&Mesh, offset, paint)`、`text(Label)` / `text_spec(TextSpec)` / `text_spec_paint(spec, paint)`、`glyph_sprites(&[GlyphSprite])`、`layer(Layer, content, mask)`、`effect(Layer, content, mask, Effect)`。
  - `Shape`：`Rectangle { radius_dip }` · `Ellipse` · `Ring { width_dip }` · `Arc { width_dip, start, sweep, round }` · `Superellipse { exponent }`。
  - `Paint<'a>`：`Solid(Color)` · `Outline { color, width_dip }` · `Linear { from, to, stops: Gradient }` · `Radial { center, radii, stops }` · `Image(&Image)` · `Ramp { ramp, position, dither }` · `Backdrop { source, tint, blur_dip }`。
  - `Effect`：`Blur { source, radius_dip }` · `BlurSaturated { source, radius_dip, saturation }` · `Bloom { source, radius_dip, threshold, intensity }` · `Glass { radius_dip, corner_dip, tint }` · `Wgsl { source, program, params }`；`Blend`：`Over / Replace / Add / Subtract / Multiply / MaskAdd / MaskRemove / MaskMultiply`。
  - **文字塑形与多表面隔离**：`shape_line` / `shape_wrapped_lines` 输出 `ShapedLine`（供 `GlyphSprite` 扫字与慢滚复用）；共享同一 `Renderer` 的多窗口各持独立 `SurfaceState`。
- **`af_render::offscreen`（仅开发/测试，禁入 UI 线程）**：`FORMAT`（`Rgba8Unorm`）· `try_target(&device, [w, h])` · `read(&device, &queue, &tex, encoder)` · `unpremultiply(&mut pixels)`（转 PNG 前必调）。

### 2.2 `af-skin` 语义 Token、HCT 取色与 `IconId`

- **基础常量与皮肤解析**：`SCHEMA = 1` · `STEP_DIP = 40` · `FOLLOW_SYSTEM_ID = "af"`（兼容别名 `af-dark` / `af-light`）；内置 `BuiltinSkinId::{DarkFrosted, LightMinimal, HighContrast}`。`Skin::resolve(theme_id, SystemEnv)` 处理别名、回退、关透明与高对比度强降级；`Skin::from_seed(Rgba8, is_dark)` 按 HCT 动态派生 WCAG `>= 4.5:1` 色板；`Skin::apply_accent_seed(&mut self, Rgba8)` 注入强调色并保留中性底色与材质（高对比度跳过）。
- **`Skin` 字段组与派生填充**：`colors`（`background/foreground/surface/card/card_gradient/card_gradient_middle/popover/popover_foreground/muted/muted_foreground/primary/primary_foreground/secondary/secondary_foreground/accent/accent_foreground/border/border_focused/input/ring/selection/progress_track/success/warning/danger/info`）· `surface_card` / `surface_taskbar`（`SurfaceMaterial::{NativeGlass, Solid, ImageBackdrop, AudioShader}`）· `bloom` · `radius` · `spacing`（`xxs..xl_dip`）· `typography`（`size_dip(TextSize)` + `weights: FontWeightTokens`）· `controls`（`ControlTokens`）· `icon_pack`；公共派生色方法 `card_surface_fill`/`selected_row_fill`/`hover_row_fill`/`dropdown_fill`/`subtle_border`/`divider_color` 与预设色板 `ACCENT_SWATCH_HEXES`/`LYRIC_HIGHLIGHT_SWATCH_HEXES`。
- **图标包 (`IconPackId`)**：`FluentRegular`（`fluent_regular`，默认）· `FluentFilled`（`fluent_filled`，高对比默认）· `Lucide`（`lucide`）；`resolve_icon_svg(pack, id, custom_dir)` 按「外部皮肤 `<dir>/<id>.svg` → 内置包」二级解析（统一 `24×24` viewBox、`#FFFFFF` 单色动态染色）。

| `IconId` | `as_str()` | 中文 | `IconId` | `as_str()` | 中文 | `IconId` | `as_str()` | 中文 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `Play` | `play` | 播放 | `VolumeHigh` | `volume_high` | 音量 | `OutputDevice` | `output_device` | 输出 |
| `Pause` | `pause` | 暂停 | `VolumeMute` | `volume_mute` | 静音 | `InputDevice` | `input_device` | 输入 |
| `Previous` | `previous` | 上一曲 | `Timer` | `timer` | 计时器 | `AppVolume` | `app_volume` | 混音 |
| `Next` | `next` | 下一曲 | `Palette` | `palette` | 调色板 | `Queue` | `queue` | 队列 |
| `Lyrics` | `lyrics` | 歌词 | `Layers` | `layers` | 图层 | `FullPanel` | `full_panel` | 面板 |
| `Repeat` | `repeat` | 循环 | `Close` | `close` | 关闭 | `QuickLaunch` | `quick_launch` | 快启 |
| `Refresh` | `refresh` | 刷新 | `Settings` | `settings` | 设置 | `OpenExternal` | `open_external` | 外链 |
| `ChevronDown` | `chevron_down` | 展开 | `ChevronUp` | `chevron_up` | 收起 | `MusicNote` | `music_note` | 音符 |
| `Pin` | `pin` | 置顶 | | | | | | |

### 2.3 `af-widgets` 纯积木 API 与使用边界

> `#![forbid(unsafe_code)]`，零 Win32；只消费 `af-skin::Skin` 与 `af-render::Frame`。

| 积木 / 状态 | 核心签名与用法 | 关键边界 |
| --- | --- | --- |
| `SurfaceFrame` | `SurfaceFrame::new(rect).material(&m).native_backdrop(bool).overlay_opacity(f32).corner_radius(f32).padding(f32).focused(bool).draw(frame, skin)` | 原生玻璃默认 `0%` 覆盖防双重压暗；高对比/关透明自动回退 `Solid` |
| `CoverBox` & 进度辅助 | `CoverBox::new(rect).image(opt).source_size([w, h]).fit(Contain\|Fill).placeholder_icon(opt).radius(r).draw(frame, skin)`；`draw_cover_progress_fill` / `draw_cover_progress_line` / `draw_pause_scrim` / `draw_hover_off_overlay` / `draw_no_media_note` | 无封面时勿叠 `draw_pause_scrim`；水波纹暂停自动冻结 |
| `TrackText` / `MarqueeTrackText` | `TrackText::new(rect, title, artist).caption(opt).align(align).draw(frame, skin)`；`MarqueeState::update(dt, title_w, vp_w, hovered, auto, reduced)` + `MarqueeTrackText::new(rect, title, artist)...` | `measure_text_width_dip` 仅在文本变更时更新缓存；`Reduced` 禁用滚动 |
| `LyricView` | `LyricView::new(style)` / `LyricView::new_taskbar(TaskbarLyricTune)`；`set_style` / `set_policy` / `set_document` / `active_content_width_dip` / `update(...) -> FrameRequest` / `paint(frame)` | 任务栏逐字 65% 唱头弹簧跟滚；普通超长 LRC 在 `Standard` 下头尾留 12% 停顿慢滚，`Reduced` 回落省略号 |
| `SpectrumState` / `SpectrumView` | `SpectrumState::new(bands)`（`9..=32`）+ `update(bands, dt, playing) -> bool`；`SpectrumView::new(rect, kind, levels, playing).role(Widget\|Backdrop).params(&p).peaks(opt).draw(frame, skin)`；`soft_limit_spectrum_level` | 9 款单 Pass 样式（`Bars`/`Area`/`Waveform`/`MirroredBars`/`Dots`/`SiriWave`/`SegmentShadow`/`MatrixLed`/`VfdMeter`，旧 `"pixel_bars"` 映射 `SegmentShadow`）；暂停归零返回 `false`（0 FPS）；颜色全走 Token |
| `MetricsView` | `MetricsView::new(rect, samples).layout_mode(Cycle\|Split).style(Compact\|Full\|Bar\|Ring\|Line\|Area).active_index(i).draw(frame, skin) -> Vec<(MetricItemKind, Rect)>` | 非高对比 `Compact` 透明无灰框，单字母 `C/M/G/A/N` + 等宽数字；常规负载 `accent`，非网络 `>=75%` 警示、`>=90%` 危险色 |
| `TaskbarTimerView` | `TaskbarTimerView`（承载 `Unit::Timer`） | 等宽防抖数字、阶段状态色、细微进度指示与 `ActionControl` 两级提示 |
| `ActionControl` / `IconButton` | 业务按钮走 `ActionControl`（强制 `HoverTip { info_tip, action_tip }` + `GestureBinding`）；底层渲染走 `IconButton` + `ButtonMotion` | 图标尺寸统一读 `skin.controls.button_icon_dip()`（`14–26 DIP`），严禁按容器隐式缩放或单键加 `primary` 蓝底 |

### 2.4 `af-components`、`af-motion` 与 `af-host` 窗口约定

- **网格与默认槽位（`af-components`）**：`STEP_DIP = 40`；任务栏默认媒体主岛 **10 挡（400 DIP）** = `Cover(1) + max(TrackText(3), Lyrics(5)) + Spectrum(2) + Metrics(2)`（`TrackText` 与 `Lyrics` 同槽共享，`QuickLaunch` 仅无媒体时呈现，`Unit::Timer` 默认独立 `id: "timer"` 岛）。
- **动效收敛（`af-motion`）**：`Spring` / `SpringSpec` / `PlaybackClock` / `MotionPolicy::{Standard, Reduced}`；收敛且暂停时返回 `FrameRequest::Idle`，宿主回落 `250ms` 休眠（动画中 `16ms`）。
- **`af-host` 表面与租约约定**：
  - 任务栏子窗贴合 **48 DIP** 物理任务栏高度（媒体条居中 **40 DIP**）；表面隐藏或停用时立即 Drop `BusStream` 退租释放 WASAPI/PDH，**媒体暂停时仅 `FollowMedia`/`MediaApplication` 频谱停流退租，指标与歌词保持连接**。
  - `HoverControlsMode::External` 采用 `af_widgets::ui` + `WS_EX_NOREDIRECTIONBITMAP` 栏外**真透明无壳**悬停条（8 向柔和护边投影、全按钮无蓝底）；嵌入式任务栏跟随系统时由后台 `bg_sampler` 低频采样底色明暗。
  - 桌面卡片（`desktop_card` / `timer_card`）惰性创建 HWND/wgpu，销毁顺序严格固定为「释放渲染器 → 清空 `GWLP_USERDATA` → `DestroyWindow`」。
  - **离屏自检**：`af-host.exe --taskbar-export <dir>`（144 DPI）须包含三套皮肤对照图与真实 `Default::default()` 开箱态 1:1 截图 `taskbar-default-oob.png`。

### 2.5 `af-widgets::ui` 声明式 UI + Token 速查

> 无状态单帧 `taffy` Flexbox 声明式层（`#![forbid(unsafe_code)]`，无 `'a` 生命周期、无 `Rc<RefCell>`）。共享紧凑微控件位于 [controls.rs](../crates/af-widgets/src/ui/controls.rs)、[selectors.rs](../crates/af-widgets/src/ui/selectors.rs) 与 [interaction.rs](../crates/af-widgets/src/ui/interaction.rs)（`CompactSlider`、`CycleSelector`、`ToggleChip`、`SegmentedGroup`、`ColorSwatchRow`、`WheelAccumulator`/`WHEEL_NOTCH`、`DebouncedCommit`、`ValuePulse`）；范例见 [examples.rs](../crates/af-widgets/src/ui/examples.rs)，离屏测试见 [ui_offscreen.rs](../crates/af-widgets/tests/ui_offscreen.rs)（设 `AF_UI_EXPORT_DIR=<dir>` 导出 PNG），门禁见 [token_guard.rs](../crates/af-widgets/tests/token_guard.rs) 与 [hygiene_guard.rs](../crates/af-widgets/tests/hygiene_guard.rs)。

- **三步闭环**：① 按当前状态与 `&Skin` 构造 `Element<MyHit>` → ② `let scene = tree.layout(&mut fonts, &skin, LayoutBounds::auto());`（或 `width_auto_height` / `fixed` / `from_rect` / `.at`） → ③ `scene.paint(&mut frame, &skin)` + `scene.hit_map().dispatch(PointerInput::*) -> Option<HitEvent<MyHit>>`。
- **语义 Token 速查**：
  - `FontWeight`：`Regular(400)` · `Medium(500)` · `Semibold(600)` · `Bold(700)`。**汉字吸附铁律**：含汉字文本在缺失对应静态字重字体（如微软雅黑仅 `290/400/700`）下请求 `Medium/Semibold` 时向下取 `<= requested`（`600 -> 400`），仅显式 `Bold(700)` 升粗黑。
  - `TextSize`（默认 DIP）：`TaskbarPrimary(14.5)` · `TaskbarSecondary(12)` · `CardTitle(15)` · `CardBody(13)` · `Caption(11.5)` · `ToolbarLabel(12)` · `Tooltip(12)` · `MetricLabel(14)` · `MetricValue(14)` · `PopoverHeading(16)` · `PopoverTitle(14)` · `PopoverBody(13)` · `PopoverCaption(11.5)` · `LyricDesktop(18)`。
  - `ControlTokens`（`skin.controls`，DIP）：工具条 `toolbar_{button(36), icon(20), padding_x(6), padding_y(4), gap(4), divider(1)}_dip`；气泡 `tooltip_{padding_x(8), padding_y(4), min_height(24), max_width(320)}_dip`；指标 `metric_{min_width(68), padding_x(4), padding_y(2)}_dip`；频谱 `spectrum_{width(92), min_width(48), bar_min_width(3.5), bar_gap(2)}_dip`；浮层 `popover_{width(340), max_height(448), padding(10), item_height(34), row_height(44), item_padding_x(10), item_padding_y(6), icon(16), section_gap(8), row_gap(4), anchor_gap(6), screen_margin(6), compact_width(320), compact_list_max_height(280), volume_width(132), volume_slider_height(150), audio_width(320), audio_apps_height(176), dropdown_max_height(220), dropdown_height(32), app_icon(20), accent_bar_width(3), accent_bar_inset(8), button_sm(28)}_dip`；滑块与分隔 `slider_{track_height(4), thumb(14), thumb_lg(18), thumb_ring(3), thumb_dot(8)}_dip` · `scrollbar_width_dip(4)` · `divider_thickness_dip(1)`。
  - `token_guard` 拦截 `af-widgets/src/`、`hover_bar.rs`、`desktop_card/render.rs`、`timer_card/{host,render}.rs`、`overlays/*` 中的裸字号/裸字重/裸 `[r, g, b, a]`、绕过 `backdrop.rs`/`SurfaceFrame`、独立表面误传 `sampled_is_light` 及播放键 `primary` 蓝底。

| 类别 | `Element<Id>` 常用构造与链式方法 |
| --- | --- |
| 构造 | `div()`（默认纵排）· `text(s)`（默认 `CardBody` + `Regular` + 单行省略）· `icon(img, size)` · `image(img)` · `custom(Fn(Rect, &mut Frame, &Skin))` · `spacer()` · `h_divider(&skin)` · `v_divider(&skin)` |
| Flexbox | `flex_row()` · `flex_col()` · `flex_wrap()` · `flex_1()`（自动 `min=0`）· `flex_grow/shrink` · `flex_none()` · `shrink_0()` · `items_{start,center,end,stretch}()` · `justify_{start,center,end,between,around,evenly}()` · `self_*()` |
| 尺寸/边距 | `w/h/size/size_wh` · `w_full/h_full/w_auto/h_auto` · `min_w/min_h/max_w/max_h` · `gap/gap_x/gap_y` · `p/px/py/pt/pr/pb/pl` · `m/mx/my/mt/mr/mb/ml` · `overflow_hidden()` |
| 视觉/文本 | `bg(color)` · `rounded(r)` · `rounded_full()` · `border(w, color)` · `opacity(a)` · `text_role(TextSize)` · `weight(FontWeight)` · `color(c)` · `mono()` · `text_align(TextAlign)` · `line_height(lh)` · `wrap()` · `max_lines(n)` |
| 组装/交互 | `hit_id(id)` · `child(el)` · `child_opt(opt)` · `children(iter)` · `when(cond, f)` · `when_some(opt, f)` |

```rust
use af_skin::{FontWeight, Skin, TextSize};
use af_widgets::ui::{LayoutBounds, PointerInput, custom, div, h_divider, icon, text};

let ctrl = &skin.controls;
let card = div()
    .flex_col().w(ctrl.popover_width_dip).p(ctrl.popover_padding_dip)
    .gap(ctrl.popover_section_gap_dip).bg(skin.colors.popover)
    .rounded(skin.radius.card_dip).border(skin.radius.border_width_dip, skin.colors.border)
    .child(
        div().flex_row().items_center().gap(skin.spacing.sm_dip)
            .min_h(ctrl.popover_row_height_dip).hit_id(PopHit::Device(0))
            .child(text("无线耳机").flex_1().text_role(TextSize::PopoverBody).weight(FontWeight::Regular))
            .child(text("82%").mono().text_role(TextSize::PopoverCaption)),
    )
    .child(h_divider(&skin))
    .child_opt(expanded.then(|| custom(|rect, frame, s| {
        frame.quad(rect, s.controls.slider_track_height_dip * 0.5, s.colors.progress_track);
    }).w_full().h(ctrl.popover_icon_dip).hit_id(PopHit::Slider(0))));

let scene = card.layout(&mut fonts, &skin, LayoutBounds::width_auto_height(ctrl.popover_width_dip));
scene.paint(&mut frame, &skin);
let _event = scene.hit_map().dispatch(PointerInput::LeftUp([120.0, 28.0]));
```
