# UI、全表面原生材质、多卡片、计时器与皮肤

AFD 界面、原生材质、深浅色同步与皮肤唯一权威规范；绘制合成见 [rendering.md](rendering.md)，媒体栏交互见 [media-bar-parity.md](media-bar-parity.md)，插件挂载见 [plugins.md](plugins.md)，架构决策见 [ADR-0002](../decisions/0002-dual-ui-stack.md)/[0007](../decisions/0007-component-system.md)/[0008](../decisions/0008-modes-and-desktop-card.md)/[0010](../decisions/0010-wgpu-visual-library.md)/[0012](../decisions/0012-afd-modular-architecture.md)。

## 1. 全表面清单与职责边界

| 类别 | 表面 | 模块 | 窗口/材质底座 | 深浅色真相源 |
| --- | --- | --- | --- | --- |
| 顶层独立玻璃（1） | 任务栏音频轻弹窗 | `overlays/compact_audio.rs` | `backdrop.rs` + `OverlayWindow` + `draw_overlay_surface*` | 显式强制 / 跟随系统 |
| 顶层独立玻璃（2） | 托盘音频控制聚合弹窗 | `overlays/audio_control.rs` | 同上 | 同上 |
| 顶层独立玻璃（3） | 音频设备/路由下拉子层 | `overlays/audio_control.rs`（dropdown） | 同上 | 同上 |
| 顶层独立玻璃（4） | 自绘右键/托盘/快启菜单及子菜单 | `overlays/menu_popup.rs`（root + sub） | 同上 | 同上 |
| 顶层独立玻璃（5） | 切歌/计时到期灵动通知 | `overlays/track_toast.rs` | 同上 | 同上 |
| 顶层独立玻璃（6） | 即时提示气泡 ToolTip | `hover_bar.rs`（tooltip） | 同上 | 同上 |
| 顶层独立玻璃（7） | 封面大图预览卡 | `hover_bar.rs`（cover_preview） | 同上 | 同上 |
| 顶层独立玻璃（8） | 桌面卡片（媒体卡 / 计时器卡） | `desktop_card/` · `timer_card/` | `backdrop.rs` + `DesktopCardShell` + `draw_overlay_surface_padded` | 同上 |
| 顶层独立玻璃（9） | 任务栏编辑态跟随微工具条 | `overlays/edit_toolbar/` | `backdrop.rs` + `OverlayWindow` + `draw_overlay_surface_padded` | 同上 |
| 非玻璃透明表面 | 嵌入式任务栏条（媒体岛 / 计时器岛） | `host.rs` / `render/` | 嵌入任务栏，无顶层玻璃边框 | 跟随系统时叠加局部 `bg_sampler` 亮度采样 |
| 非玻璃透明表面 | 栏外悬停控制条（`External`） | `hover_bar.rs`（`TransparentHoverWindow`） | `WS_EX_NOREDIRECTIONBITMAP` 无系统边框/无 DWM 阴影/透明无壳 + 柔和 8 向对比度护边投影 | 实时区域亮度采样自适应深浅前景（不污染独立玻璃表面） |

> 上表 9 类顶层独立玻璃表面 100% 通过 `backdrop.rs` + `af_widgets::SurfaceFrame`（经 `overlays/surface.rs` `draw_overlay_surface*`）接入；`cover_preview`、`tooltip`（`activatable: false, click_through: true`）与 `edit_toolbar`（`activatable: false, click_through: false`）均严禁纳入 `WH_MOUSE_LL` 外点关闭矩形。

## 2. 统一原生材质与降级规则

- **Win11 官方 API 映射**：统一使用 `DWMWA_SYSTEMBACKDROP_TYPE`（`Acrylic`=`DWMSBT_TRANSIENTWINDOW`、`Mica`=`DWMSBT_MAINWINDOW`、`MicaAlt`=`DWMSBT_TABBEDWINDOW`），严禁在 `apps/af-host/src/native/backdrop.rs` 之外直接调用 `DWMWA_SYSTEMBACKDROP_TYPE` 或 `DwmExtendFrameIntoClientArea`（亦禁回退 `SetWindowCompositionAttribute`）。
- **Win11 22H2–Build 29728 实证无边框玻璃底座**（`backdrop.rs`）：
  1. **窗口样式**：`WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN | WS_CLIPSIBLINGS` + `WS_EX_NOREDIRECTIONBITMAP` + 空画刷（`HBRUSH(null)`）——纯 `WS_POPUP` 即使 `DwmSetWindowAttribute` 返回 `S_OK` 也会退化为不透明灰/白块（Dark `[84,84,84]` / Light `[211,211,211]`）。
  2. **非客户区与零边框**：`WM_NCCALCSIZE`（`wparam != 0`）返回 `0` 消除标题栏与边框内缩；`WM_ERASEBKGND` 返回 `1`；设 `DWMWA_BORDER_COLOR` 与 `DWMWA_CAPTION_COLOR` 为 `DWMWA_COLOR_NONE`、`DWMWA_WINDOW_CORNER_PREFERENCE` 为 `DWMWCP_ROUND`；设 `DwmExtendFrameIntoClientArea(-1)` 后调用 `SetWindowPos(..., SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE)`。
  3. **无焦点/失焦保活**：`WS_EX_NOACTIVATE` 或失焦浮窗在 `SW_SHOWNOACTIVATE` 后不触发 `WM_NCACTIVATE(TRUE, -1)` 亦会退化为不透明灰块（裸返回 `LRESULT(1)` 无效）；必须在 `WM_NCACTIVATE` 转发 `DefWindowProcW(hwnd, msg, WPARAM(1), LPARAM(-1))`，并在 `SW_SHOWNOACTIVATE` 后主动发送 `WM_NCACTIVATE(1, -1)`（不夺取焦点）。
- **自动降级规则**：显式选 `Solid`、Windows 关闭透明效果、高对比度模式，或 Win10/低版本 DWM 拒绝材质时，统一回退 `SurfaceMaterial::Solid` 不透明纯色底板（禁用 Bloom 与顶部微高光线）。

## 3. 深浅色唯一真相源与实时热切换

- **显式主题**（`dark_frosted` / `light_minimal` / `high_contrast` / 自定义皮肤）：全端 100% 强制一致，忽略系统明暗与局部采样。
- **跟随系统**（`af` / `system` / 空）：
  - **全部 9 类顶层独立玻璃表面**：严格只通过 `Preferences::resolve_independent_surface_skin` 读取 `SystemUsesLightTheme`（绝不传入任务栏局部 `sampled_is_light`），彻底消除桌面卡片、弹窗、菜单、微工具条、气泡与预览卡的深浅分裂。
  - **嵌入式任务栏表面**：仅此处（且仅在 `透明` 模式 + 系统透明开启 + 跟随系统主题下）允许叠加 `bg_sampler` 局部底色亮度采样（中值切换阈值 `0.28`，迟滞带 `0.24..0.32`），切换为 `磨砂` / `封面底纹` 或非跟随系统时同步清空过期亮度缓存。
- **实时热切换链路**：启动首帧同步读取系统外观快照避免闪黑；任意顶层窗口收到 `WM_SETTINGCHANGE`（过滤主题/视觉段）、`WM_DWMCOLORIZATIONCOLORCHANGED`、`WM_THEMECHANGED` 时（统一经 `backdrop::is_glass_theme_message` 判定），立即触发系统快照重读、失效 `GlassBackdropState` 缓存并同帧刷新全部已打开表面，不重启、不分裂。

## 4. 统一视觉 Token、描边与换肤规范

- **四层解耦与 HCT 动态取色（`af-skin`）**：骨架（40 DIP 挡位、最小热区）与皮肤 Token（动态取色、材质槽位、圆角、间距、字体）分离；正文对比度 ≥ 4.5:1；禁业务层硬编码色值、字号、字重与魔法数（由 `token_guard` 拦截）。系统强调色优先读取 `DWM\AccentColor`，缺失时回退 `Explorer\Accent\AccentColorMenu`（LE ABGR）。任意种子色（系统 / 封面 / 自定义）统一经 `Hct` 零色相偏移派生 `primary == accent`（暗色 `Tone=72`，保留色度防发灰）与 6 角色 `AccentPalette`（`primary` / `analogous_cool` / `analogous_warm` / `peak_accent` / `bright` / `soft`）；低彩度有色封面保留色相并温和提纯（纯灰仍回退系统色）；极简单色模式峰值格经 `monochrome_peak_color()` 取深底纯白、浅底锐黑、高对比 `primary`。`CoverBackdrop` 按封面亮度动态压底 scrim 并向前景透传合成底面亮度（亮合成底纹歌词适度保彩度并略提亮未唱字）。全部前景进度与指示器（任务栏底部内缩进度条配对比底托与高光端头点、性能监控条/环/折线及告警读数、计时器状态点/微进度条及封面边缘/注水进度）统一复用 `af-skin` `adaptive_indicator_accent` / `adaptive_vivid_indicator_accent` / `adaptive_indicator_color` / `adaptive_progress_track` / `adaptive_progress_bed` / `cover_progress_track` / `adaptive_contrast_halo` 与 `AccentPalette`（封面边缘进度线按外圈 `15%` 采样 `edge_color` / `edge_luminance`，经 `cover_edge_progress_color` 仅依封面边缘自身明暗与色相防撞色选色并铺全周淡底槽，去生硬反色粗护边，仅深色模式叠紧贴微辉光；封面注水进度采用细腻半透液面亮细线，无卡通粗描边），按真实背景或封面亮度在保持皮肤极性与色相的前提下暗底提亮、亮底加深并配轻柔反色护边（过渡带禁翻转为纯黑）。
- **锁版默认 Token 基线**：外圆角 `card_dip = 8.0` / `taskbar_dip = 8.0`（对齐 `DWMWCP_ROUND`；媒体岛封面按 `r_cover = (r_body - pad).max(4.0)` 同心协调，启用封面线进度时隐去冗余封面外描边防左缘重影），控件/按钮圆角 `md_dip = 6.0`（`sm=4 / lg=12`）；4px 间距网格（`2/4/8/12/16/24` DIP）；48 DIP 任务栏岛体净高放宽至 `44 DIP`（对齐 Win11 原生小组件高度）；默认图标包 `FluentRegular`（25 枚 `24×24` 语义 `IconId`，高对比切 `FluentFilled`，可选 `Lucide`）；字重走 `FontWeight` / `typography.weights`（`400/500/600/700`，含汉字文本在微软雅黑仅 `290/400/700` 静态字重下 `Medium`/`Semibold` 禁向上吸附 `700`，仅显式 `Bold` 升 `700`）；字号与控件尺寸走 `TextSize` / `ControlTokens`，文字缩放支持 `80%–130%` 并对任务栏双行歌词/曲目、桌面媒体卡头部与桌面计时卡执行 Fit-to-Box 字号与间距夹取（零削顶、零重叠），交互调参用 `af-host --design-lab` / `--design-lab-export`；图标基准、6 态色阶与无蓝底约束见第 9 节红线 1、3、8。
- **单层微高光与内描边**：全部玻璃底板（含桌面卡片与内联编辑浮卡）由 `SurfaceFrame`（经 `draw_overlay_surface*`）**单次**绘制可选 tint（默认 `0%` 防双重压暗，全程与 `card_overlay_opacity` 0%–100% 实时联动）、顶部 1px 微高光线（高对比关闭）与单层语义圆角外描边（暗色默认最小 alpha `38`；浅色原生毛玻璃外描边柔化至 `≤ 18` 并叠加同心 `1px` 内微高光环以消除贴边与 8 DIP 圆角叠暗，浅色纯色回退保持最小 alpha `32`）；**严禁浮层外再叠第二层重复描边**。
- **内联编辑浮卡 Win11 混合视觉层级与零缩写整齐表单（`overlays/edit_toolbar/`）**：
  - **整齐表单（`468 DIP` 固定宽、0 滚动条）**：玻璃基底与桌面卡片完全一致（直通 `card_overlay_opacity` 0%–100% 实时联动，无硬保底柔雾夹取）；统一采用「左固定宽（主/子标签均 `≥ 64 DIP` 并随高缩放保底 4 字不裁切）完整中文标签 + 右对齐控件」，全面消灭缩写谜语词；标签、未选中分段/芯片与幽灵按钮统一走 `toolbar_label_foreground`（浅色浮卡清晰深炭灰满足 WCAG ≥ 4.5:1）；任务栏表面材质在编辑浮卡与 `af-settings` 统一收口为互斥 3 选 1（`透明` / `磨砂` / `封面底纹`，彻底消除重复开关），条件子项（`磨砂` 展开 `磨砂色调 + 磨砂浓度`、`封面底纹` 展开 `底纹流派 + 底纹浓度`、自定义色板、自动宽最小/最大、动效/辉光/虚化滑块、通知位置）仅在父项开启时于缩进柔和子面板（`74 DIP` 左缩进）展开。
  - **Win11 混合色阶**：功能开关芯片（`ToggleChip`）、主确认按钮（`完成`）与滑块已填轨道走强调色实心填充 + 自动对比度前景；标签坞与分段单选组（`SegmentedGroup`）走 Win11 柔光高光胶囊（浅色清透白配深字、深色柔亮透配白字，绝不暗蓝灰底配黑字），且激活标签底部配 `2 DIP` 极细强调色指示线；未选中控件统一采用极淡半透中性槽融进毛玻璃；`CycleSelector` `< >` 严格走 `af-render` 纯单色细线矢量路径（禁 Unicode `◀`/`▶`）；`CompactSlider` 走独立舒展横轨 + 圆滑块 + 右侧等宽数值读数与脉冲高亮。
  - **贴任务栏锚定边标签坞（0 像素漂移）**：底部任务栏（`TaskbarEdge::Bottom`）标签坞与动作按钮锁死浮卡最底边、正文向上展开；顶/左/右任务栏（`Top`/`Left`/`Right`）标签坞锁死浮卡最顶边（竖向任务栏顶边对齐对应岛顶边）、正文向下展开；切标签或展开/收起条件子项时标签坞屏幕坐标严格 `0px` 漂移。
- **框架内换肤与扩展**：切肤（纯色/贴图/音频响应频谱与磁流体 WGSL，静音 0% GPU）仅替换背景槽位与 Token，经 `af-runtime` 落盘并跨进程实时广播。
- **插件与桌面卡片独立配色继承覆写与封面回退**：通过 `PluginAccentOverride`（`FollowGlobal` / `System` / `FromCover` / `Custom { hex }`，默认 `FollowGlobal`）为任务栏三岛（媒体栏、性能监控、计时器）及每张桌面卡片（`DesktopCardPlacement.accent_override`，与任务栏三岛完全解耦）各自提供独立强调色覆写；任一表面生效 `FromCover` 但当前无媒体、无封面或无法从封面提取有效 HCT 主色时，统一自动平滑回退至 Windows DWM 系统强调色。

### 4.1 组件复用一致性、去 AI 味 6 条硬规与设置页分层换肤

- **唯一积木强制复用**：`af-host` 侧统一走 `af_widgets::ui` + `SurfaceFrame`（经 `draw_overlay_surface*`）+ `backdrop.rs`；`af-settings` 侧统一收口至 `apps/af-settings/src/ui.rs` 标准原语（`page_container` / `card_group` / `setting_row` / `toggle_row` / `action_row` / `stacked_row` / `content_row` / `collapsible_card` / `choice_pills` / `dropdown_select` / `skeleton_page`），禁业务页私拼卡片、胶囊、行容器与样式。
- **去 AI 味 6 条硬规**：
  1. 禁彩色左边框、泛滥光晕/渐变与多余顶部小标签。
  2. 禁假在线绿点、虚构指标与编造占位数据。
  3. 禁 Emoji 替代图标与奇怪装饰符号（统一走 `IconId` / `IconName`）。
  4. 字号与字重严控在 `af-skin` 语义阶梯内，滚动条保持克制细样式。
  5. 徽章仅留异常/特殊态（`已覆写全局`、`热键冲突`、`离线`、`只读`、`自启被拦截`、`编辑中`）。
  6. 零弹窗套弹窗：次级项原地折叠，仅破坏性重置弹确认框。
- **信息减法与交互直觉**：大白话但专业文风；标题自解释不写多余副标题；按钮写清具体动作（禁孤立模糊的「打开/应用/刷新/清除」）；整行可点击（子控件阻断冒泡防双触发）；加载与离线占位与真实单列设置行几何一致零跳动。
- **设置页分层跟随全局换肤**：同步深浅/高对比、系统或自定义 HCT 强调色、字体与字号缩放（`80%–130%`）及安全条件下的原生 `Mica`/`MicaAlt`；隔离重装饰动态背景与任务栏/桌面卡局部覆写；`AccentSource::FromCover`（及缺失/无效 `Custom` 色值）不对设置窗高频闪烁，统一平滑回退至 Windows DWM 系统强调色（与 `af-host` 一致）。

## 5. 频谱质量与参数 Schema 规范

- **柱数范围与定宽动态伸展（`9–48` 柱，默认 `22` 柱）**：全链路（`af-audio`/`af-contract`/`af-runtime`/`af-widgets`/`af-host`/`af-settings`）上限统一为 `48`；7 款离散样式（`Bars`/`Waveform`/`MirroredBars`/`SegmentShadow`/`VfdMeter`/`MatrixLed`/`Dots`）真实按 `requested` 柱数渲染，并通过 `SpectrumView::preferred_width_dip(kind, bands)` 在 `auto_width` 下按恒定单柱物理尺寸平滑伸展槽宽（窄槽或定宽下安全钳制至 `max_fit` 保护歌词与歌名）。
- **物理比例与槽位基准**：以真实 48 DIP 任务栏满高槽位（横/竖双方向）为验收参照；在对应理想槽宽下柱状类须铺满 `≥ 95%` 槽宽。
- **动态响应与零空转**：非对称阻尼（快起 `~16–20ms` 抓鼓点 / 快落 `~68–72ms` 干脆回落）+ 重力峰值保持 + 非线性对比整形与高灵敏度软限幅；播放静音保 `2.5 DIP` 底线，暂停归零返回 `false`（0 FPS 停帧）；Shader 波纹相位与振幅严格由音频能量与瞬态通量积分驱动，禁虚高常数底或屏保自转。
- **独立几何形态，禁纯换皮**：9 款样式各具独立几何形态与物理隐喻（`Bars` / `Area` 真多边形折峰 / `Waveform` / `MirroredBars` / `Dots` / `SiriWave` 单 Pass SDF / `SegmentShadow` / `MatrixLed` / `VfdMeter`），严禁仅改配色或透明度的重复换皮；颜色 100% 派生自 `af-skin` Token（暗/浅/高对比三态达标）。
- **参数 Schema 与双角色接口**：美学参数统一收口于 `af_widgets::SpectrumStyleParams`（单样式独立子结构 + 安全默认值）；通过 `SpectrumRole::{Widget, Backdrop}` 区分前景小组件与低扰动背景层（`Backdrop` 默认收敛透明度与辉光）。

## 6. 任务栏多岛模块与桌面多卡片 / 双形态计时器

- **任务栏岛双物种尺寸宪法（`af-components::IslandSizeSpecies`）**：
  - **物种 A（变长文本流岛：媒体栏）**：保留 `自动宽` 阻尼伸缩与编辑态左右手动调宽把手。
  - **物种 B（固定信息结构岛：独立性能监控岛、独立计时器岛）**：彻底废除 40 DIP 粗挡位与无极空拉宽度，编辑态隐藏左右无极拉宽把手（保留位置拖动、合岛/拆岛与专属右键编辑）；性能监控岛宽度严格由「6 款仪表样式单格宽 ×（轮播 = 1 格 / 并列 = 已勾指标数 + 槽间距）」严丝合缝计算（独立岛或外层有框时取消内部 `Paint::Outline` 外描边、`Split` 改用极淡内部竖分隔线根除「框套框」，`Bar` 样式单格宽与头部标签留足 3 字母不截断）；计时器岛提供 `紧凑挡 (S)`（纯时间数字）与 `标准挡 (M)`（时间数字 + 状态色点 + 微进度条）两档精选形态（`TimerSizeTier`），宽度按挡位严丝合缝锁定。
- **任务栏计时器岛 3 套视觉样式（`TimerVisualStyle`）与番茄/末 10 秒强化**：`Standard(M)` 形态支持 `MinimalLine`（极简线 + 运行态末端微亮点）、`MiniRing`（左侧高精度矢量圆环进度弧 + 状态色内核，宽度自动预留额外空间）、`CapsuleFill`（强调色/状态色克制半透明柔光漫过胶囊底，不占额外高度）；番茄钟在充足高度下呈现双层阶段微胶囊（`专注 / 短休 / 长休`）与已完成专注轮次圆点（`●●○○`）；倒计时剩余 `≤ 10s` 且运行中时触发柔和克制呼吸脉冲高亮（`MotionPolicy::Reduced` 静默）。
- **桌面计时卡片弹簧缩放变形与到期提醒**：复用 `af_motion::Spring` 连续驱动数字、进度环/槽、快捷时长胶囊（`5m / 15m / 25m / 45m`）、自定义任务标签（点击循环预设 `专注/休息/会议/泡茶`）、番茄轮次预览及正计时计次（Lap）滚动列表（边缘 `smoothstep` 柔隐）；缩小态为精工桌表，拉大态功能随空间平滑浮现；完成态柔性呼吸且交互即停。到期复用 `track_toast` 磨砂浮层弹入带「再来一轮 / +5 分钟 / 关闭」的灵动横幅，并可选纯 Rust 合成清脆双音风铃提示音（无设备静默降级、后台线程播放不阻塞 UI）。
- **可变高度浮层弹簧过渡（`PanelHeightSpring`）**：内联编辑浮卡切标签页与音频设备/应用混音浮层展开变化时，统一复用 `SpringSpec::taskbar_restrained()`（`k=960, c=62.5`，`~160–220ms` 零过冲落定）平滑过渡高度并保持贴任务栏锚定边 0 像素漂移；`MotionPolicy::Reduced` 瞬切，收敛后停止驱动（静止 0% GPU）。
- **独立岛表面覆写（`PluginSurfaceOverride`）**：任务栏独立性能监控岛与独立计时器岛支持互斥 3 选 1 表面材质覆写（`FollowGlobal` / `Transparent` / `Frosted`，默认 `FollowGlobal`）；`FollowGlobal` 在全局 `CoverBackdrop` 下自动回退为 `Frosted` 磨砂，同步接入内联编辑浮卡与设置页。
- **8 区域右键上下文分流与进程清理**：系统托盘右键为唯一全局重运维入口（重载宿主/重启/诊断/退出）；媒体栏按频谱区/歌词区/封面信息空白区分流，计时器岛、性能监控岛、桌面媒体卡、桌面计时卡各自仅展示专属操作 + 通用编辑/设置 + 底部「关闭当前组件」（托盘提供一键恢复），`Choice::Exit`/`Restart` 主动关闭或终止关联 `settings_window` 子进程。
- **歌词跨字连续羽化与双端观感对齐**：保留英文 `Char`/`Word` 双档原样语义；`Char + SoftFeather` 升级为 `glyph.wgsl` 世界坐标跨字连续柔光带（带宽 `2.0–2.5 * font_size_dip`）；桌面卡与任务栏对齐 `SpringLift`（任务栏结合 `TASKBAR_VERTICAL_BLEED_DIP` 单行上限 `3.2 DIP`/双行 `2.5 DIP`、`word_scale` `1.07`、`TASKBAR_GLYPH_MAX_SCALE` `1.15`）、统一 `glow_allowed` 门控并按字号缩放光晕半径、收窄未唱字透明度至 `0.48–0.50`、任务栏离场行响应 `inactive_blur_dip`，并补齐 `~200ms` 唱完/切行余辉渐隐。
- **任务栏工具模块**：复用 `af-components` 与 `af-taskbar`，按 40 DIP 挡位（物种 A）或固定结构精确宽（物种 B）支持 Shift+拆岛/合并、重排与安全段避让；**常态展示、悬停零位移**，快捷交互默认置栏外透明悬停层（留鼠标走廊、不抢焦点、编辑态禁用）。单元涵盖封面、曲目、进度、播放控制、歌词、时钟、指标、频谱、音频设备、应用音量、快启及默认独立岛驻留的计时器。
- **桌面多卡片与自由拖动**：媒体卡与计时器卡共享 `DesktopCardShell` 底座，同屏允许多卡与任务栏并存，各持独立 ID/类型/显隐/显示器身份与 DIP 坐标；默认驻留桌面层（`Win+D` 保持可见、切回普通应用自然退回底层）、不抢焦点、自由拖动与 8 向缩放均支持工作区/兄弟卡对齐、12 DIP 留白与 0px 紧贴吸附（`Alt` 临时禁吸，命中同步点亮 `snapped_edges` 反馈）；非置顶卡片在全屏或被普通不透明窗口（含多窗拼接，保守忽略透明/玻璃窗）100% 遮挡时暂停 GPU 绘制与动画/歌词/计时唤醒（保留 HWND 与 SwapChain），露出任意像素经 WinEvent 瞬时重绘。空白区/暂停区点击穿透，`Esc`/失焦/最小化自动交还焦点。
- **桌面媒体卡质感与交互（Step 3）**：
  - **可拖拽/点击精致进度条**：置于歌词区（或紧凑主区域）与底部控制栏之间，配两端等宽时间刻度（`MM:SS` / `H:MM:SS`）；常态 `2.5 DIP` 极细圆角进度槽（走 `af-skin` HCT 自适应对比色），悬停经 `af_motion::Spring` 平滑涨至 `4.5 DIP` 并浮出唱头圆点与指针处预览时间胶囊；左键点击/拖拽实时预览并下发 SMTC `Seek`（不误触发窗口移动或 8 向缩放，支持 `Esc`/失捕获取消回滚）；无时长流媒体退化为只读细线，无媒体优雅隐藏。
  - **柔和封面流光底纹（`ambient_cover_glow`，默认关）**：复用已有封面纹理在玻璃底层叠加低频漫射大半径高斯模糊（`34 DIP`、克制饱和度与亮度自适应透明度/压底蒙版），切歌时 `~400ms` 平滑交叉渐变并在收敛后释放旧纹理；高对比度与系统关闭透明时自动安全降级（0 绘制开销）；接入右上快捷栏、右键菜单「卡片外观与流光底纹」与设置页一键开关。
  - **迷你律动频谱（`show_mini_spectrum`，默认关）**：复用 `af_widgets::SpectrumView` 置于底部控制栏右侧留白区（跟随当前频谱样式/配色，窄卡或 `130%` 高缩放 Fit-to-Box 零挤压零重叠）；仅开启且可见、未全遮挡、控制栏未全隐且播放中时订阅并消费频谱，暂停/遮挡自动 0 FPS 停绘。
  - **沉浸模式（`immersive_mode`，默认关）与分区滚轮**：开启后鼠标离开卡片约 `1.2s`（且未拖拽进度条、未编辑、未打开右键菜单/浮层）时，顶部快捷按钮与底部进度条/控制栏经 `Spring` 柔和淡隐，仅保留封面/歌名与多行景深歌词（`MotionPolicy::Reduced` 瞬切），移入瞬间弹簧浮出；歌词区内滚轮浏览全曲歌词，封面区与底部进度条/控制栏区滚轮顺手调节媒体音量（复用 `WHEEL_NOTCH` 防回弹节流并给悬停反馈）。
- **双形态媒体与计时器**：媒体（媒体栏 ↔ 桌面媒体卡）与计时器（任务栏独立计时器岛 ↔ 桌面计时器卡）均为同源双形态组件；计时器由 `af-runtime` 统一维护状态机、事件广播、到期提醒浮窗及联动扩展契约（详见 [plugins.md](plugins.md)）。

## 7. 半自由鼠标组件编辑与设置契约

- **唯一写入者**：所有修改经 `af-runtime` 校验、修订号防冲突并原子写盘（[ADR-0011](../decisions/0011-prerelease-settings-reset.md)）。
- **`af-settings`（GPUI）**：即时生效 + 单飞提交 + 连续输入防抖，冲突最多重放一次，失败回退提示。
- **`af-host` 对象级编辑会话**：入口涵盖任务栏/托盘右键菜单与 `af-settings` 布局编辑按钮，经 `af-runtime`（`LayoutEditGet`/`LayoutEditSet`）与 `{pipe}-bus`（`Topic::LayoutEdit`）双向同步唤醒/退出（单次仅锁定一个表面对象如媒体栏或独立计时器岛，不拉长原宽，禁用正常点击与悬停层）。进入编辑态自动浮出贴合任务栏顶边的跟随微工具条（`overlays/edit_toolbar/`，`EditTarget::{MediaBar, Timer, Metrics}` 专属编辑壳层，不入外点关闭矩形），支持分组切换单元显隐（保护至少保留 1 个可见单元）、恢复默认布局、「完成编辑」或 `Esc` 退出落盘，与鼠标拖拽换序、拆岛/合并协同；`Esc` / 失去捕获安全回滚不卡死。
- **原型期文案**：统一走资源 key，当前仅维护简中；四语言同步延至 [release-checklist.md](../release-checklist.md)。

## 8. 验收与离屏导出素材规范

- **自动化门禁**：HCT/OKLCH 对比度与 Token、`token_guard`、`backdrop` 样式与消息过滤单测、`preferences` 深浅色唯一真相源与降级单测；离屏截图核对 `--acceptance-export <dir> [--section all|oob|taskbar|desktop-card|overlays|spectrum|lyrics|timer] [--verify]`（含频谱 10/28/48 真实柱数与水平亮度波峰结构断言及独立岛表面覆写对比探针）/ `--overlay-export` / `--desktop-card-export` / `--taskbar-export`（含 `Default::default()` 开箱态 1:1 48 DIP 任务栏图，Dark / Light / HighContrast 与 144 DPI 零告警）。
- **离屏导出默认素材规范**：模拟歌曲封面统一使用仓库品牌图标（深色/高对比用 `assets/icon_dark.png`，浅色用 `assets/icon_light.png`，并保持无封面 `IconId::MusicNote` 占位及 `FromCover` HCT 取色门禁通过）；画布背景在运行期优先只读加载本机 Windows 11 官方壁纸（Dark 读 `%SystemRoot%\Web\Wallpaper\Windows\img19.jpg`，Light 读 `%SystemRoot%\Web\Wallpaper\Windows\img0.jpg`，等比裁切铺满并轻度缩放采样；HighContrast 维持纯黑；**禁止将微软壁纸提交进 Git**），文件缺失或解码失败时自动回退至程序化 Mesh Gradient 抽象壁纸。
- **实机验收（待维护者签收）**：见 [STATUS.md](../STATUS.md) 待维护者实机验收清单。

## 9. 前端设计系统宪法与反返工红线

全端界面、浮层与后续插件一律执行以下 9 条硬红线（违者由 `token_guard` 或评审直接退回）：

1. **唯一图标尺寸源与比例派生**：全表面工具按钮图标（任务栏常驻 / 栏内虚化 / 栏外悬停条 / 桌面卡片顶底栏）统一读取 `af-skin` `button_icon_dip()`（`ControlTokens::BUTTON_ICON_DEFAULT_DIP = 20.0`，设置项 `appearance.button_icon_size_dip` 支持 `14–26 DIP` 连续可调），次级小图标按 `0.80×` 固定派生（默认 `16 DIP`）；严禁按容器尺寸隐式缩放（`token_guard` 拦截）。
2. **`ActionControl` 契约与编译期必填两级悬停提示**：所有带业务交互的按钮统一接入 `af_widgets::ActionControl`（与纯渲染积木 `IconButton` 分层）；构造期强制携带 `HoverTip`（`info_tip` 必要信息提示随二态动态更新，如「置顶卡片 / 取消置顶」；`action_tip` 详细操作提示）与 `GestureBinding`。设置页保留总开关「显示悬停操作提示」：关闭后隐藏 `action_tip`，始终保留 `info_tip`。
3. **全站 6 态语义色阶与禁异色不透明壳**：统一使用 `af_skin::ControlState` 的 `Rest / Hover / Pressed / Active / Disabled / Focus` 6 态色阶（`Rest` 默认透明，禁用态绝不响应 Hover/Press 反馈）；禁为工具条或卡片快捷栏套纯白/异色不透明外壳，禁为单颗播放键加高饱和 `primary` 实心蓝底（`token_guard` 拦截）。
4. **滑块与进度条统一规范**：轨道高 `4 DIP`，圆滑块直径与点击热区走 `ControlTokens`；数值读数固定最小宽并右对齐等宽字体；拖动期间单飞/防抖提交，并在失捕获时安全结算。
5. **菜单/弹窗停靠、多屏钳位与关闭契约**：统一经 `backdrop.rs` + `SurfaceFrame` 渲染，并按 `popover_anchor_gap_dip` / `popover_screen_margin_dip` 锚定与多屏工作区钳位；交互弹窗支持外点与 `Esc` 关闭，非交互穿透层（提示气泡 / 预览卡 / 编辑微工具条）严禁纳入外点关闭矩形。
6. **文本零半字硬裁切、等宽数字防抖与统一空态**：文字行高留足纵向安全余量并配合末尾省略或跑马灯，严禁半字硬裁切；时间、百分比、性能数值等跳动位强制等宽字体 + 定宽右对齐防水平抖动；空态/加载/离线统一采用语义图标与克制文案，不编造假数据。
7. **3 档动效节奏、零布局抖动与静止 0% GPU**：微交互 `~110–140ms`、状态切换 `~180–220ms`、布局过渡遵守 `MotionPolicy`（`Reduced` 瞬切）；悬停/状态切换禁位移抖动，静止、暂停或遮挡时零后台重绘、0% GPU。
8. **最小热区、滚轮归属优先级与拖拽失捕获回滚**：可点热区 `≥ (icon + 8).max(28) DIP`；指针命中非禁用且声明 `on_wheel` 的控件时由该控件独占消费滚轮事件，严禁冒泡双触发容器滚轮；拖拽/缩放遇 `Esc` 或失捕获必须安全回滚或提交并释放捕获。
9. **裸图标/裸文字自适应对比护边与多插件 3 项强制 UI 契约**：透明无壳表面上的裸图标/裸文字必须依据局部实时亮度自适应深浅前景，并配柔和对比度护边投影（深/浅/复杂壁纸均清晰可读）。所有新增插件 UI 必须遵守 3 项硬契约：① 消费 `af-skin` 唯一 Token 与 6 态色阶；② 交互按钮走 `ActionControl` + 必填两级提示；③ 独立玻璃窗走 `backdrop.rs` 并遵循独立表面深浅色唯一真相源。
10. **跨载体 `em` 归一化、精工定宽与弹簧动量连续性**：① 任务栏与桌面卡共享同一特效语义（羽化带、辉光半径、弹跳高度、未唱底字对比度）时，以 `font_size_dip` 相对比例为主轴并统一功能门控，禁单端暗加隐形门控；② 频谱柱、监控块等固定节拍组件增减数量时保持单元素物理宽/间隙恒定，优先配合 `auto_width` 伸展，窄槽或定宽下按 `requested.min(max_fit)` 降级防摩尔纹；③ 缩放卡片与可变高浮层更新目标值时**严禁重置弹簧当前位置与速度**，视口边缘优先 `smoothstep` 柔隐；动效严格分级——桌面卡允许波浪交错与景深，浮层/任务栏仅用近临界零过冲克制弹簧（`~160–200ms`），菜单与普通表单禁加滞后动画，全端遵守 `MotionPolicy::Reduced`。
