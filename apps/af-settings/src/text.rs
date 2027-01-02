use af_contract::settings::Language;

#[derive(Clone, Copy)]
pub(crate) struct Text([&'static str; 4]);

#[derive(Clone, Copy, Default)]
pub(crate) struct Locale(usize);

impl Locale {
    pub(crate) fn resolve(language: Language) -> Self {
        let index = match language {
            Language::System => {
                // SAFETY: 只读当前用户的 Windows 界面语言，无指针参数。
                let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
                match id & 0x03ff {
                    0x04 if matches!(id >> 10, 1 | 3 | 5) => 1,
                    0x04 => 0,
                    0x2a => 3,
                    _ => 2,
                }
            }
            Language::ZhHans => 0,
            Language::ZhHant => 1,
            Language::En => 2,
            Language::Vi => 3,
        };
        Self(index)
    }

    pub(crate) fn get(self, text: Text) -> &'static str {
        text.0[self.0]
    }

    pub(crate) fn kit(self) -> &'static str {
        ["zh-CN", "zh-TW", "en", "vi"][self.0]
    }
}

macro_rules! labels {
    ($($key:ident => $zh:literal, $tw:literal, $en:literal, $vi:literal;)*) => {
        $(pub(crate) const $key: Text = Text([$zh, $tw, $en, $vi]);)*
    };
}

labels! {
    TITLE => "AFD 设置", "AFD 設定", "AFD Settings", "Cài đặt AFD";

    // Sidebar sections (two layers)
    SECTION_APP => "AF-Desktop", "AF-Desktop", "AF-Desktop", "AF-Desktop";
    SECTION_PLUGIN_CONFIGS => "插件配置", "外掛設定", "Plugin Settings", "Cài đặt tiện ích";

    // Top-level & plugin pages
    PAGE_GENERAL => "通用", "一般", "General", "Chung";
    PAGE_APPEARANCE => "外观与材质", "外觀與材質", "Appearance & Material", "Giao diện & chất liệu";
    PAGE_SHORTCUTS => "快捷键", "快速鍵", "Shortcuts", "Phím tắt";
    PAGE_PLUGINS => "插件管理", "外掛管理", "Plugins", "Quản lý tiện ích";
    PAGE_MEDIA_CONTROL => "媒体控制", "媒體控制", "Media Control", "Điều khiển phương tiện";
    PAGE_TIMER => "计时器", "計時器", "Timer", "Hẹn giờ";
    PAGE_METRICS => "性能监控", "效能監控", "Performance Metrics", "Giám sát hiệu năng";

    // Media Control subtabs
    SUBTAB_TASKBAR => "任务栏", "工作列", "Taskbar", "Thanh tác vụ";
    SUBTAB_DESKTOP_CARD => "桌面卡片", "桌面卡片", "Desktop Card", "Thẻ desktop";
    SUBTAB_LYRICS_SOURCES => "歌词与音源", "歌詞與音源", "Lyrics & Sources", "Lời & nguồn phát";
    SUBTAB_SPECTRUM => "频谱", "頻譜", "Spectrum", "Phổ âm";

    // Search
    SEARCH_PLACEHOLDER => "搜索设置… (Ctrl+F)", "搜尋設定… (Ctrl+F)", "Search settings… (Ctrl+F)", "Tìm cài đặt… (Ctrl+F)";
    SEARCH_EMPTY_TITLE => "未找到匹配的设置项", "找不到相符的設定項", "No matching settings", "Không tìm thấy cài đặt";
    SEARCH_CLEAR => "清除搜索", "清除搜尋", "Clear search", "Xóa tìm kiếm";
    SEARCH_LOCATE => "前往设置", "前往設定", "Go to setting", "Đi tới cài đặt";

    // Status tags (abnormal / special only)
    TAG_OVERRIDDEN => "已覆写全局", "已覆寫全域", "Overridden", "Đã ghi đè";
    TAG_HOTKEY_CONFLICT => "热键冲突", "快速鍵衝突", "Conflict", "Xung đột";
    TAG_OFFLINE => "离线", "離線", "Offline", "Ngoại tuyến";
    TAG_READ_ONLY => "只读", "唯讀", "Read-only", "Chỉ đọc";
    TAG_STARTUP_BLOCKED => "自启被拦截", "自啟被攔截", "Blocked", "Bị chặn";
    TAG_EDITING => "编辑中", "編輯中", "Editing", "Đang chỉnh sửa";
    TAG_RECORDING => "录制中", "錄製中", "Recording", "Đang ghi";

    // Status bar / connection messages
    CONNECTING => "正在读取设置…", "正在讀取設定…", "Loading settings…", "Đang tải cài đặt…";
    BUSY => "正在处理…", "正在處理…", "Working…", "Đang xử lý…";
    OFFLINE => "无法连接后端。请启动 AFD 后重新读取。", "無法連線到後端。請啟動 AFD 後重新讀取。", "Could not connect. Start AFD and reload.", "Không thể kết nối. Hãy khởi động AFD rồi tải lại.";
    READ_ONLY => "此配置暂时只读，原文件已保留。", "此設定暫時唯讀，原始檔案已保留。", "Settings are read-only. The original file is preserved.", "Cài đặt chỉ đọc. Tệp gốc được giữ nguyên.";
    INCOMPATIBLE => "后端协议不兼容，请更新或重启 AFD。", "後端協定不相容，請更新或重新啟動 AFD。", "Runtime protocol mismatch. Update or restart AFD.", "Giao thức không tương thích. Hãy cập nhật hoặc khởi động lại AFD.";
    FAILURE => "操作失败，已保留当前编辑。", "操作失敗，已保留目前編輯。", "The operation failed. Your edits are still here.", "Thao tác thất bại. Các chỉnh sửa vẫn được giữ.";
    SAVE_UNCONFIRMED => "未能确认设置是否保存，请核对当前值。", "無法確認設定是否已儲存，請核對目前值。", "Could not confirm whether changes were saved. Check current settings.", "Không thể xác nhận đã lưu. Hãy kiểm tra cài đặt hiện tại.";
    CONFLICT => "设置已在其他地方更新，请核对后重试未保存更改。", "設定已在其他地方更新，請核對後重試未儲存變更。", "Settings changed elsewhere. Review current values and retry.", "Cài đặt đã thay đổi ở nơi khác. Hãy kiểm tra lại.";
    SAVED => "设置已保存", "設定已儲存", "Saved", "Đã lưu";
    INVALID => "设置值无效，请检查输入后重试。", "設定值無效，請檢查輸入後重試。", "Invalid setting value. Check your input and try again.", "Giá trị không hợp lệ. Hãy kiểm tra lại.";
    RECONNECT => "重新连接", "重新連線", "Reconnect", "Kết nối lại";
    APPLY_ACCENT_HEX => "应用色值", "套用色值", "Apply Color", "Áp dụng màu";
    CANCEL => "取消", "取消", "Cancel", "Hủy";
    REFRESH_PLAYERS => "刷新列表", "重新整理清單", "Refresh List", "Làm mới danh sách";
    MOVE_UP => "上移", "上移", "Move Up", "Lên";
    MOVE_DOWN => "下移", "下移", "Move Down", "Xuống";
    REMOVE => "移除", "移除", "Remove", "Xóa";

    // Resets & defaults
    RESET_APPEARANCE => "重置外观…", "重設外觀…", "Reset Appearance…", "Đặt lại giao diện…";
    RESET_LAYOUT => "重置模式、布局与卡片…", "重設模式、配置與卡片…", "Reset Modes, Layout & Cards…", "Đặt lại chế độ, bố cục & thẻ…";
    RESET_INTERACTION => "重置快捷键与交互…", "重設快速鍵與互動…", "Reset Shortcuts…", "Đặt lại phím tắt…";
    RESET_SCOPE_MENU => "按分组重置…", "依群組重設…", "Reset Group…", "Đặt lại nhóm…";
    RESET_COMPONENTS => "重置组件与排版…", "重設元件與排版…", "Reset Components…", "Đặt lại thành phần…";
    RESET_APPLICATION => "重置应用与插件…", "重設應用與外掛…", "Reset App & Plugins…", "Đặt lại ứng dụng & tiện ích…";
    RESET_TIMER => "重置计时器…", "重設計時器…", "Reset Timer…", "Đặt lại hẹn giờ…";
    RESET_METRICS => "重置性能监控…", "重設效能監控…", "Reset Metrics…", "Đặt lại giám sát…";
    RESET_LYRICS => "重置歌词设置…", "重設歌詞設定…", "Reset Lyrics…", "Đặt lại lời bài hát…";
    RESET_MEDIA => "重置媒体与通知…", "重設媒體與通知…", "Reset Media & Notices…", "Đặt lại phương tiện…";
    RESET_ALL_TITLE => "恢复初始配置", "還原初始設定", "Restore Initial Settings", "Khôi phục cài đặt gốc";
    RESET_ALL => "重置所有设置…", "重設所有設定…", "Reset All Settings…", "Đặt lại tất cả…";
    RESET_ACTION => "确认重置", "確認重設", "Confirm Reset", "Xác nhận đặt lại";
    RESET_HINT => "存在个人默认值时将恢复至个人默认值。", "存在個人預設值時將還原至個人預設值。", "Restores personal defaults when saved.", "Khôi phục mặc định cá nhân nếu đã lưu.";
    PERSONAL_DEFAULTS_TITLE => "个人默认基线", "個人預設基線", "Personal Defaults", "Mặc định cá nhân";
    SAVE_DEFAULTS => "保存当前为默认", "儲存目前為預設", "Save as Defaults", "Lưu làm mặc định";
    SAVE_DEFAULTS_HINT => "供后续重置操作作为目标基线。", "供後續重設操作作為目標基線。", "Used as baseline for future resets.", "Dùng làm cơ sở cho các lần đặt lại sau.";
    CLEAR_DEFAULTS_TITLE => "已存个人默认", "已存個人預設", "Saved Personal Defaults", "Mặc định cá nhân đã lưu";
    CLEAR_DEFAULTS => "清除个人默认…", "清除個人預設…", "Clear Defaults…", "Xóa mặc định…";
    CLEAR_DEFAULTS_ACTION => "确认清除", "確認清除", "Confirm Clear", "Xác nhận xóa";
    CLEAR_DEFAULTS_HINT => "后续重置将恢复为应用内置默认值。", "後續重設將還原為應用內建預設值。", "Future resets will restore built-in defaults.", "Đặt lại sau sẽ dùng mặc định gốc.";

    // Appearance & Material
    THEME => "主题模式", "主題模式", "Theme Mode", "Chế độ chủ đề";
    SYSTEM => "跟随系统", "跟隨系統", "Follow system", "Theo hệ thống";
    FOLLOW_GLOBAL => "跟随全局", "跟隨全域", "Follow global", "Theo toàn cục";
    SKIN_DARK_FROSTED => "深色磨砂", "深色磨砂", "Dark Frosted", "Tối mờ";
    SKIN_LIGHT_MINIMAL => "浅色极简", "淺色極簡", "Light Minimal", "Sáng tối giản";
    SKIN_HIGH_CONTRAST => "高对比度", "高對比度", "High Contrast", "Tương phản cao";
    NATIVE_BACKDROP => "窗口磨砂材质", "視窗磨砂材質", "Window Glass Material", "Chất liệu kính cửa sổ";
    BACKDROP_ACRYLIC => "亚克力（实时模糊）", "壓克力（即時模糊）", "Acrylic (live blur)", "Acrylic (làm mờ trực tiếp)";
    BACKDROP_MICA => "云母（柔和采壁纸）", "雲母（柔和採桌布）", "Mica (soft wallpaper tint)", "Mica (tông hình nền)";
    BACKDROP_MICA_ALT => "深层云母", "深層雲母", "Mica Alt", "Mica Alt";
    BACKDROP_SOLID => "纯色不透明", "純色不透明", "Solid opaque", "Màu đặc";
    ACCENT_SOURCE => "强调色源", "強調色來源", "Accent Source", "Nguồn màu nhấn";
    ACCENT_SYSTEM => "系统", "系統", "System", "Hệ thống";
    ACCENT_COVER => "封面", "封面", "Cover", "Ảnh bìa";
    ACCENT_CUSTOM => "自定义", "自訂", "Custom", "Tùy chỉnh";
    PLUGIN_ACCENT_OVERRIDE => "独立强调色", "獨立強調色", "Plugin Accent Color", "Màu nhấn riêng";
    PLUGIN_ACCENT_OVERRIDE_HINT => "默认跟随全局强调色；选择封面取色在无媒体或无封面时自动回退至系统强调色。", "預設跟隨全域強調色；選擇封面取色在無媒體或無封面時自動退回系統強調色。", "Follows global accent by default; Cover falls back to system accent when no media or artwork is available.", "Mặc định theo màu nhấn toàn cục; Ảnh bìa tự lùi về màu hệ thống khi không có phương tiện hoặc ảnh bìa.";
    PLUGIN_SURFACE_OVERRIDE => "任务栏表面材质", "工作列表面材質", "Taskbar Surface Material", "Chất liệu bề mặt thanh tác vụ";
    PLUGIN_SURFACE_OVERRIDE_HINT => "跟随全局时，若全局为「封面底纹」则独立岛自动回退为「磨砂」。", "跟隨全域時，若全域為「封面底紋」則獨立島自動回退為「磨砂」。", "Follows global surface; Cover Backdrop falls back to Frosted for standalone islands.", "Khi theo toàn cục, nền ảnh bìa tự lùi về kính mờ cho đảo độc lập.";
    PLUGIN_ACCENT_FOLLOW_GLOBAL => "跟随全局", "跟隨全域", "Follow Global", "Theo toàn cục";
    PLUGIN_ACCENT_CUSTOM_SWATCH => "自定义预设色", "自訂預設色", "Custom Preset Color", "Màu tùy chỉnh có sẵn";
    ACCENT_HEX_INVALID => "请输入 #RRGGBB 或 #RRGGBBAA", "請輸入 #RRGGBB 或 #RRGGBBAA", "Use #RRGGBB or #RRGGBBAA", "Dùng #RRGGBB hoặc #RRGGBBAA";
    GROUP_ICONS_FONT => "图标与字体", "圖示與字型", "Icons & Typography", "Biểu tượng & phông chữ";
    ICON_PACK => "图标包", "圖示包", "Icon Pack", "Bộ biểu tượng";
    ICON_FLUENT_REGULAR => "Fluent 线性", "Fluent 線性", "Fluent Regular", "Fluent Regular";
    ICON_FLUENT_FILLED => "Fluent 实心", "Fluent 實心", "Fluent Filled", "Fluent Filled";
    ICON_LUCIDE => "Lucide 极简", "Lucide 極簡", "Lucide", "Lucide";
    BUTTON_ICON_SIZE => "按钮图标大小", "按鈕圖示大小", "Button Icon Size", "Kích thước biểu tượng nút";
    BUTTON_ICON_SIZE_HINT => "统一调整任务栏、悬停条与桌面卡片按钮图标基准（14–26 DIP）", "統一調整工作列、懸停列與桌面卡片按鈕圖示基準（14–26 DIP）", "Adjust the base button icon size across taskbar, hover bar, and desktop cards (14–26 DIP)", "Điều chỉnh kích thước chuẩn biểu tượng nút trên thanh tác vụ, thanh rê và thẻ desktop (14–26 DIP)";
    FONT_FAMILY => "界面字体", "介面字型", "UI Font", "Phông chữ giao diện";
    FONT_DEFAULT => "默认（Microsoft YaHei UI）", "預設（Microsoft YaHei UI）", "Default (Microsoft YaHei UI)", "Mặc định";
    TEXT_SCALE => "字号缩放", "字級縮放", "Text Scale", "Tỷ lệ chữ";
    FONT_WEIGHT => "界面字重", "介面字重", "Font Weight", "Độ đậm chữ";
    CARD_OVERLAY_OPACITY => "卡片叠加层透明度", "卡片疊加層透明度", "Card Overlay Tint", "Độ đậm nền kính mờ";
    CARD_OVERLAY_OPACITY_HINT => "0% 最通透，数值越高底板越深", "0% 最通透，數值越高底板越深", "0% clearest, higher values tint the surface deeper", "0% trong nhất, giá trị càng cao nền càng đậm";
    GROUP_TASKBAR_SURFACE => "任务栏外观与材质", "工作列外觀與材質", "Taskbar Surface & Material", "Giao diện & chất liệu thanh tác vụ";
    TASKBAR_SURFACE_MODE => "任务栏背景模式", "工作列背景模式", "Taskbar Background", "Nền thanh tác vụ";
    SURFACE_TRANSPARENT => "透明", "透明", "Transparent", "Trong suốt";
    SURFACE_FROSTED => "磨砂", "磨砂", "Frosted", "Kính mờ";
    SURFACE_COVER_BACKDROP => "封面底纹", "封面底紋", "Cover Backdrop", "Nền ảnh bìa";
    TASKBAR_BORDER => "细边框", "細邊框", "Taskbar Border", "Viền thanh tác vụ";
    FROST_TINT => "磨砂色调", "磨砂色調", "Frost Tint", "Tông kính mờ";
    TINT_NEUTRAL => "中性", "中性", "Neutral", "Trung tính";
    TINT_COOL => "冷调", "冷調", "Cool", "Lạnh";
    TINT_WARM => "暖调", "暖調", "Warm", "Ấm";
    FROST_STRENGTH => "磨砂浓度", "磨砂濃度", "Frost Strength", "Độ mờ kính";
    COVER_BACKDROP_STRENGTH => "底纹浓度", "底紋濃度", "Backdrop Strength", "Độ đậm nền bìa";
    BLURRED_COVER_STYLE => "底纹流派", "底紋流派", "Cover Backdrop Style", "Kiểu nền bìa mờ";
    BLUR_STYLE_AMBIENT_MESH => "环境流光", "環境流光", "Ambient Mesh", "Tán xạ dịu";
    BLUR_STYLE_CRISP_EDGE => "清晰边缘", "清晰邊緣", "Crisp Edge", "Viền sáng trong";
    NO_MEDIA_BACKGROUND => "无媒体时保留背景", "無媒體時保留背景", "Keep Background Without Media", "Giữ nền khi không phát";
    TASKBAR_OVERRIDE_RESET_TITLE => "任务栏外观覆写", "工作列外觀覆寫", "Taskbar Appearance Overrides", "Ghi đè giao diện thanh tác vụ";
    RESTORE_TASKBAR_DEFAULT => "恢复任务栏默认", "恢復工作列預設", "Restore Taskbar Defaults", "Khôi phục mặc định thanh tác vụ";
    GROUP_CARD_OVERRIDE => "桌面卡片外观覆写", "桌面卡片外觀覆寫", "Desktop Card Appearance Overrides", "Ghi đè giao diện thẻ desktop";
    CARD_THEME_OVERRIDE => "主题覆写", "主題覆寫", "Theme Override", "Ghi đè chủ đề";
    CARD_BACKDROP_OVERRIDE => "材质覆写", "材質覆寫", "Material Override", "Ghi đè chất liệu";
    CARD_ACCENT_OVERRIDE => "强调色覆写", "強調色覆寫", "Accent Override", "Ghi đè màu nhấn";
    CARD_OVERRIDE_RESET_TITLE => "卡片外观覆写", "卡片外觀覆寫", "Card Appearance Overrides", "Ghi đè giao diện thẻ";
    RESTORE_GLOBAL => "恢复继承全局", "恢復繼承全域", "Inherit Global", "Kế thừa toàn cục";

    // Plugins page
    PLUGINS_ENABLED => "扩展插件总开关", "擴充外掛總開關", "Extension Plugins", "Tiện ích mở rộng";
    PLUGINS_ENABLED_HINT => "允许加载计时器、桌宠、分屏等独立扩展进程。", "允許載入計時器、桌寵、分屏等獨立擴充程序。", "Allow isolated extension processes such as timers or pets.", "Cho phép chạy tiến trình tiện ích độc lập.";
    PLUGINS_BUILTIN_TITLE => "内置核心插件", "內建核心外掛", "Built-in Core Plugins", "Tiện ích cốt lõi tích hợp";
    PLUGINS_OPTIONAL_TITLE => "按需扩展插件", "按需擴充外掛", "Optional Extensions", "Tiện ích mở rộng theo nhu cầu";
    PLUGIN_STATE_BUILTIN_ENABLED => "内置已启用", "內建已啟用", "Built-in", "Tích hợp";
    PLUGIN_STATE_ENABLED => "已启用", "已啟用", "Enabled", "Đang bật";
    PLUGIN_STATE_DISABLED => "已停用", "已停用", "Disabled", "Đã tắt";
    PLUGIN_STATE_NOT_INSTALLED => "未安装", "未安裝", "Not installed", "Chưa cài";
    PLUGIN_STATE_QUARANTINED => "已隔离", "已隔離", "Quarantined", "Đã cách ly";
    PLUGIN_CONFIGURE => "前往配置", "前往設定", "Configure", "Cấu hình";
    PLUGIN_INSTALL => "安装插件", "安裝外掛", "Install Plugin", "Cài tiện ích";
    PLUGIN_UNINSTALL => "卸载插件", "解除安裝", "Uninstall", "Gỡ cài đặt";
    PLUGIN_ENABLE => "启用插件", "啟用外掛", "Enable", "Bật";
    PLUGIN_DISABLE => "停用插件", "停用外掛", "Disable", "Tắt";

    // Timer page
    TIMER_SECTION_RHYTHM => "番茄钟节奏", "番茄鐘節奏", "Pomodoro Rhythm", "Nhịp Pomodoro";
    TIMER_SECTION_REMINDERS => "提醒", "提醒", "Reminders", "Nhắc nhở";
    TIMER_ENABLED => "启用计时器", "啟用計時器", "Enable Timer", "Bật hẹn giờ";
    TIMER_ENABLED_HINT => "开启后可运行倒计时、正计时与番茄专注节奏。", "開啟後可執行倒數計時、正計時與番茄專注節奏。", "Run countdown, stopwatch, and Pomodoro focus sessions.", "Chạy đếm ngược, bấm giờ và phiên tập trung Pomodoro.";
    TIMER_SHOW_TASKBAR => "任务栏计时模块", "工作列計時模組", "Taskbar Timer Module", "Mô-đun hẹn giờ trên thanh tác vụ";
    TIMER_SIZE_TIER => "任务栏岛形态", "工作列島形態", "Taskbar Island Form", "Kiểu đảo thanh tác vụ";
    TIMER_SIZE_TIER_HINT => "紧凑挡仅展示纯时间数字；标准挡包含状态色点与微进度条。", "緊湊檔僅顯示純時間數字；標準檔包含狀態色點與微進度條。", "Compact shows only time digits; Standard adds a status dot and micro progress bar.", "Gọn chỉ hiện số thời gian; Tiêu chuẩn thêm chấm trạng thái và thanh tiến độ nhỏ.";
    TIMER_SIZE_COMPACT => "紧凑挡 (S)", "緊湊檔 (S)", "Compact (S)", "Gọn (S)";
    TIMER_SIZE_STANDARD => "标准挡 (M)", "標準檔 (M)", "Standard (M)", "Tiêu chuẩn (M)";
    TIMER_VISUAL_STYLE => "任务栏视觉样式", "工作列視覺樣式", "Taskbar Visual Style", "Kiểu hiển thị thanh tác vụ";
    TIMER_STYLE_MINIMAL_LINE => "极简线", "極簡線", "Minimal Line", "Đường tối giản";
    TIMER_STYLE_MINI_RING => "微圆环", "微圓環", "Mini Ring", "Vòng nhỏ";
    TIMER_STYLE_CAPSULE_FILL => "胶囊充能", "膠囊充能", "Capsule Fill", "Đổ đầy viên nang";
    TIMER_SHOW_DESKTOP_CARD => "桌面计时器卡片", "桌面計時器卡片", "Desktop Timer Card", "Thẻ hẹn giờ desktop";
    TIMER_TASKBAR_ACCENT_OVERRIDE => "任务栏岛强调色", "工作列島強調色", "Taskbar Island Accent", "Màu nhấn đảo thanh tác vụ";
    TIMER_CARD_ACCENT_OVERRIDE => "桌面卡片强调色", "桌面卡片強調色", "Desktop Card Accent", "Màu nhấn thẻ desktop";
    TIMER_FOCUS_MINUTES => "专注时长", "專注時長", "Focus Duration", "Thời gian tập trung";
    TIMER_SHORT_BREAK_MINUTES => "短休息时长", "短休息時長", "Short Break", "Nghỉ ngắn";
    TIMER_LONG_BREAK_MINUTES => "长休息时长", "長休息時長", "Long Break", "Nghỉ dài";
    TIMER_AUTO_ADVANCE => "自动进入下一阶段", "自動進入下一階段", "Auto-advance Phases", "Tự động chuyển giai đoạn";
    TIMER_NOTIFY_COMPLETE => "到期柔和提醒", "到期柔和提醒", "Gentle Completion Alert", "Nhắc nhẹ khi hết giờ";
    TIMER_SOUND_COMPLETE => "到期清脆提示音", "到期清脆提示音", "Completion Chime", "Âm báo khi hết giờ";

    // Media Control: Taskbar & Desktop Card
    VISUAL_LAYOUT_EDIT => "可视化布局编辑", "視覺化配置編輯", "Visual Layout Editing", "Chỉnh sửa bố cục trực quan";
    VISUAL_LAYOUT_EDIT_HINT => "在任务栏直接拖拽排序、拆岛合并与切换单元，按 Esc 退出。", "在工作列直接拖曳排序、拆島合併與切換單元，按 Esc 退出。", "Drag, split/merge islands, and toggle units on the taskbar. Press Esc to exit.", "Kéo thả, tách/gộp đảo và bật tắt đơn vị trực tiếp trên thanh tác vụ.";
    ENTER_VISUAL_LAYOUT_EDIT => "进入可视化布局编辑", "進入視覺化配置編輯", "Enter Visual Layout Editing", "Vào chỉnh sửa bố cục";
    EXIT_VISUAL_LAYOUT_EDIT => "退出布局编辑", "退出配置編輯", "Exit Layout Editing", "Thoát chỉnh sửa bố cục";
    TASKBAR => "任务栏媒体栏", "工作列媒體列", "Taskbar Media Bar", "Thanh phương tiện tác vụ";
    TASKBAR_PLACEMENT => "任务栏位置对齐", "工作列位置對齊", "Taskbar Placement", "Vị trí thanh tác vụ";
    PLACEMENT_AUTO => "自动避让", "自動避讓", "Auto", "Tự động";
    PLACEMENT_LEFT => "靠左", "靠左", "Left", "Trái";
    PLACEMENT_CENTER_ADJACENT => "居中图标旁", "置中圖示旁", "Next to center icons", "Cạnh biểu tượng giữa";
    PLACEMENT_RIGHT => "靠右", "靠右", "Right", "Phải";
    TASKBAR_AUTO_WIDTH => "随歌词与歌名自动调整宽度", "隨歌詞與歌名自動調整寬度", "Auto-resize width with lyrics & title", "Tự đổi rộng theo lời & tên bài";
    AUTO_WIDTH_MIN => "最小宽度", "最小寬度", "Minimum Width", "Rộng tối thiểu";
    AUTO_WIDTH_MAX => "最大宽度", "最大寬度", "Maximum Width", "Rộng tối đa";
    ACTIVE_LAYOUT_RESET_TITLE => "任务栏布局", "工作列配置", "Taskbar Layout", "Bố cục thanh tác vụ";
    ACTIVE_LAYOUT_RESET_ACTION => "重置任务栏布局", "重設工作列配置", "Reset Taskbar Layout", "Đặt lại bố cục";
    LAYOUT_STATE_CUSTOM => "已保存自定义组件排布", "已儲存自訂元件排布", "Custom module arrangement saved", "Đã lưu bố cục tùy chỉnh";
    LAYOUT_STATE_DEFAULT => "当前使用内置默认排布", "目前使用內建預設排布", "Using built-in default arrangement", "Đang dùng bố cục mặc định";
    LAYOUT_RESET_CONFIRM_HINT => "将清除当前主屏幕的自定义排布并恢复为默认组件布局。", "將清除目前主螢幕的自訂排布並恢復為預設元件配置。", "Clears custom arrangement on the primary display and restores default layout.", "Xóa bố cục tùy chỉnh trên màn hình chính và khôi phục mặc định.";
    DESKTOP_CARD => "桌面媒体卡片", "桌面媒體卡片", "Desktop Media Card", "Thẻ phương tiện desktop";
    CARD_SHOW_LYRICS => "显示歌词", "顯示歌詞", "Show Lyrics", "Hiện lời bài hát";
    CARD_PINNED => "窗口置顶锁定", "視窗置頂鎖定", "Always on Top", "Luôn nổi trên cùng";
    CARD_AMBIENT_GLOW => "柔和封面流光底纹", "柔和封面流光底紋", "Ambient Cover Glow", "Hào quang ảnh bìa dịu nhẹ";
    CARD_MINI_SPECTRUM => "迷你律动频谱", "迷你律動頻譜", "Mini Spectrum Visualizer", "Phổ âm thanh mini";
    CARD_IMMERSIVE_MODE => "沉浸模式（悬停显隐控制栏）", "沉浸模式（懸停顯隱控制列）", "Immersive Mode (Auto-hide Controls)", "Chế độ đắm chìm (tự ẩn nút)";
    CARD_IMMERSIVE_MODE_HINT => "鼠标离开卡片约 1.2 秒后淡隐进度条与控制按钮，移入时平滑浮出", "滑鼠離開卡片約 1.2 秒後淡隱進度列與控制按鈕，移入時平滑浮出", "Fades out progress bar and controls ~1.2s after pointer leaves; springs back on hover", "Tự làm mờ thanh tiến độ & nút sau 1.2s khi rời chuột; hiện lại mượt khi rê vào";
    CARD_GEOMETRY_TITLE => "尺寸与屏幕位置", "尺寸與螢幕位置", "Card Size & Position", "Kích thước & vị trí thẻ";
    CARD_RESET_GEOMETRY => "恢复默认尺寸位置", "恢復預設尺寸位置", "Reset Size & Position", "Khôi phục kích thước & vị trí";

    // Media Control: Cover, Text, Hover, Tooltip, Quick Launch
    GROUP_COVER_TEXT => "封面、文字与悬停交互", "封面、文字與懸停互動", "Cover, Text & Hover Controls", "Ảnh bìa, văn bản & tương tác rê";
    COVER_PROGRESS => "封面进度", "封面進度", "Cover Progress", "Tiến độ ảnh bìa";
    COVER_PROGRESS_NONE => "关闭", "關閉", "Off", "Tắt";
    COVER_PROGRESS_LINE => "底边细线", "底邊細線", "Bottom line", "Đường đáy";
    COVER_PROGRESS_FILL => "底部填充", "底部填充", "Fill", "Đổ nền";
    COVER_HOVER => "封面悬停", "封面懸停", "Cover Hover", "Rê chuột ảnh bìa";
    COVER_HOVER_ZOOM => "轻度放大", "輕度放大", "Subtle zoom", "Phóng nhẹ";
    COVER_HOVER_PREVIEW => "大图预览", "大圖預覽", "Large preview", "Xem trước lớn";
    COVER_COMPACT => "紧凑封面", "緊湊封面", "Compact Cover", "Ảnh bìa gọn";
    TEXT_LAYOUT => "歌名与歌手行数", "歌名與歌手行數", "Title & Artist Lines", "Số dòng tên bài & ca sĩ";
    TEXT_TWO_LINE_ADAPTIVE => "自动双行（空间不足退单行）", "自動雙行（空間不足退單行）", "Auto two lines (fallback to one)", "Tự động 2 dòng (lùi 1 dòng khi hẹp)";
    TEXT_SINGLE_LINE => "仅显示歌名", "僅顯示歌名", "Title only", "Chỉ tên bài";
    TEXT_TWO_LINE_CENTER => "始终双行（歌名 + 歌手）", "始終雙行（歌名 + 歌手）", "Always two lines (title + artist)", "Luôn 2 dòng (tên + ca sĩ)";
    TEXT_ALIGN => "文本对齐", "文字對齊", "Text Alignment", "Căn lề chữ";
    ALIGN_LEFT => "左对齐", "靠左", "Left", "Trái";
    ALIGN_CENTER => "居中", "置中", "Center", "Giữa";
    ALIGN_RIGHT => "右对齐", "靠右", "Right", "Phải";
    MARQUEE_ENABLED => "长标题滚动", "長標題捲動", "Marquee Scrolling", "Cuộn tiêu đề dài";
    BOTTOM_PROGRESS_BAR => "底部进度条", "底部進度列", "Bottom Progress Bar", "Thanh tiến độ đáy";
    HOVER_CONTROLS_MODE => "悬停控制条", "懸停控制列", "Hover Controls", "Thanh điều khiển khi rê";
    HOVER_EXTERNAL => "栏外悬浮", "列外懸浮", "External float", "Nổi bên ngoài";
    HOVER_INLINE_BLUR => "栏内虚化", "列內虛化", "Inline blur", "Làm mờ nội tuyến";
    TOOLTIP_ENABLED => "悬停提示气泡", "懸停提示氣泡", "Hover Tooltips", "Chú giải khi di chuột";
    TOOLTIP_HINTS => "显示悬停操作提示", "顯示懸停操作提示", "Show Hover Action Tips", "Hiện gợi ý thao tác khi rê chuột";
    GROUP_QUICK_LAUNCH => "快速启动", "快速啟動", "Quick Launch", "Khởi chạy nhanh";
    LAUNCH_FILES => "快启程序列表", "快啟程式清單", "Quick Launch Apps", "Ứng dụng khởi chạy nhanh";
    ADD_LAUNCH_FILE => "添加程序…", "新增程式…", "Add App…", "Thêm ứng dụng…";
    INVALID_LAUNCH_FILE => "请选择本机的 .exe 或 .lnk 文件。", "請選擇本機的 .exe 或 .lnk 檔案。", "Choose a local .exe or .lnk file.", "Chọn tệp .exe hoặc .lnk.";

    // Media Control: Lyrics & Sources
    LYRICS_LINES => "任务栏歌词行数", "工作列歌詞行數", "Taskbar Lyric Lines", "Số dòng lời bài hát";
    LYRICS_ONE_LINE => "1 行", "1 行", "1 line", "1 dòng";
    LYRICS_TWO_LINES => "2 行", "2 行", "2 lines", "2 dòng";
    LYRICS_WORD_BY_WORD => "歌词逐字高亮", "歌詞逐字高亮", "Word-by-Word Lyrics", "Lời bài hát từng chữ";
    LYRICS_WORD_EFFECT => "逐字歌词特效", "逐字歌詞特效", "Word-by-Word Effect", "Hiệu ứng từng chữ";
    LYRIC_EFFECT_SWEEP => "精准扫字", "精準掃字", "Sweep", "Quét chữ";
    LYRIC_EFFECT_FEATHER => "丝滑羽化", "絲滑羽化", "Feather", "Chuyển mượt";
    LYRIC_EFFECT_SPRING_LIFT => "弹性浮跃", "彈性浮躍", "Spring Lift", "Nảy nhẹ";
    LYRIC_EFFECT_LUMINOUS_GLOW => "呼吸辉光", "呼吸輝光", "Luminous Glow", "Phát sáng";
    LYRIC_EFFECT_FOCUS_DEPTH => "景深聚光", "景深聚光", "Focus Depth", "Độ sâu tiêu điểm";
    GROUP_LYRICS_CUSTOM_EFFECT => "自定义特效组合", "自訂特效組合", "Custom Effect Mix", "Tùy chỉnh hiệu ứng";
    GROUP_LYRICS_CUSTOM_EFFECT_HINT => "自由混搭高亮粒度、填充方式、动态形变与光影景深", "自由混搭高亮粒度、填充方式、動態形變與光影景深", "Mix granularity, fill style, motion, and depth", "Kết hợp độ chi tiết, kiểu tô, chuyển động và chiều sâu";
    LYRICS_EFFECT_CUSTOM_TAG => "自定义", "自訂", "Custom", "Tùy chỉnh";
    LYRICS_AXIS_GRANULARITY => "高亮粒度", "高亮粒度", "Highlight Granularity", "Độ chi tiết tô sáng";
    LYRICS_GRANULARITY_CHAR => "逐字", "逐字", "Character", "Từng chữ";
    LYRICS_GRANULARITY_WORD => "逐词", "逐詞", "Word", "Từng từ";
    LYRICS_GRANULARITY_LINE => "整行", "整行", "Line", "Cả dòng";
    LYRICS_AXIS_FILL => "扫字填充方式", "掃字填充方式", "Sweep Fill Style", "Kiểu tô quét chữ";
    LYRICS_FILL_SHARP => "精准推进", "精準推進", "Sharp Sweep", "Quét sắc nét";
    LYRICS_FILL_FEATHER => "柔和羽化", "柔和羽化", "Soft Feather", "Mềm mượt";
    LYRICS_FILL_WORD_FADE => "整词渐显", "整詞漸顯", "Word Fade", "Hiện dần theo từ";
    LYRICS_AXIS_MOTION => "动态形变", "動態形變", "Motion Style", "Hiệu ứng chuyển động";
    LYRICS_MOTION_NONE => "无", "無", "None", "Không";
    LYRICS_MOTION_SPRING_LIFT => "弹性浮跃", "彈性浮躍", "Spring Lift", "Nảy nhẹ";
    LYRICS_MOTION_GENTLE_SCALE => "轻缩放聚焦", "輕縮放聚焦", "Gentle Scale", "Thu phóng nhẹ";
    LYRICS_SPRING_LIFT_HEIGHT => "浮跃高度", "浮躍高度", "Spring Lift Height", "Độ cao nảy";
    LYRICS_WORD_GLOW => "逐字辉光", "逐字輝光", "Word Glow", "Phát sáng từng chữ";
    LYRICS_UNSUNG_DEFOCUS => "未唱失焦", "未唱失焦", "Unsung Defocus", "Làm mờ chữ chưa hát";
    LYRICS_GLOW_RADIUS => "逐字辉光半径", "逐字輝光半徑", "Word Glow Radius", "Bán kính phát sáng";
    LYRICS_GLOW_STRENGTH => "逐字辉光强度", "逐字輝光強度", "Word Glow Strength", "Cường độ phát sáng";
    LYRICS_INACTIVE_BLUR => "非活跃行景深模糊", "非活躍行景深模糊", "Inactive Line Blur", "Làm mờ dòng phụ";
    LYRICS_AUTO_COLOR => "自动歌词配色", "自動歌詞配色", "Auto Lyrics Colors", "Tự động màu lời";
    LYRICS_AUTO_COLOR_HINT => "跟随系统与封面对比度；关闭后可自定义高亮与常规双色", "跟隨系統與封面對比度；關閉後可自訂高亮與常規雙色", "Follow system and cover contrast; turn off to customize highlight and base colors", "Theo độ tương phản hệ thống và ảnh bìa; tắt để tùy chỉnh hai màu";
    LYRICS_CUSTOM_HIGHLIGHT => "已唱高亮色", "已唱高亮色", "Sung Highlight Color", "Màu chữ đã hát";
    LYRICS_CUSTOM_BASE => "未唱常规色", "未唱常規色", "Unsung Base Color", "Màu chữ chưa hát";
    GROUP_LYRICS_SOURCES => "本地与在线歌词来源", "本機與線上歌詞來源", "Local & Online Lyrics Sources", "Nguồn lời cục bộ & trực tuyến";
    LYRICS_TRANSLATION => "显示译文", "顯示譯文", "Show Translation", "Hiện bản dịch";
    LYRICS_ROMANIZATION => "显示音译 / 罗马音", "顯示音譯 / 羅馬音", "Show Romanization", "Hiện phiên âm";
    LYRICS_ROMANIZATION_HINT => "任务栏空间紧凑，双开时优先显示译文；桌面卡可同时显示译文与罗马音", "工作列空間緊湊，雙開時優先顯示譯文；桌面卡可同時顯示譯文與羅馬音", "Taskbar prefers translation when both are on; desktop card shows both", "Thanh tác vụ ưu tiên bản dịch khi bật cả hai; thẻ desktop hiện cả hai";
    LYRICS_SIMPLIFIED => "转为简体中文", "轉為簡體中文", "Convert to Simplified Chinese", "Chuyển sang giản thể";
    APPLE_MUSIC_ORIGINAL_NAME => "Apple Music 原名解析", "Apple Music 原名解析", "Apple Music Original Name", "Tên gốc Apple Music";
    LOCAL_MODE => "本地歌词文件优先策略", "本機歌詞檔案優先策略", "Local Lyrics Priority", "Ưu tiên tệp lời cục bộ";
    LOCAL_FIRST => "优先读取本地歌词", "優先讀取本機歌詞", "Local files first", "Ưu tiên tệp cục bộ";
    LOCAL_FALLBACK => "仅在线找不到时使用", "僅線上找不到時使用", "Only if online misses", "Chỉ khi trực tuyến không thấy";
    FOLDERS => "本地歌词文件夹", "本機歌詞資料夾", "Lyrics Folders", "Thư mục lời bài hát";
    ADD_FOLDER => "添加文件夹…", "新增資料夾…", "Add Folder…", "Thêm thư mục…";
    ONLINE_RULE => "在线查找策略", "線上查找策略", "Online Lookup Rule", "Quy tắc tìm trực tuyến";
    AUTOMATIC => "自动", "自動", "Automatic", "Tự động";
    SEQUENTIAL => "按顺序查找", "依序查找", "Sequential", "Tuần tự";
    PARALLEL_ORDERED => "并行查找（按优先级）", "並行查找（依優先順序）", "Parallel (ordered)", "Song song (ưu tiên)";
    PARALLEL_FASTEST => "并行查找（首个结果）", "並行查找（首個結果）", "Parallel (first hit)", "Song song (đầu tiên)";
    ALL_PROVIDERS => "启用全部在线来源", "啟用全部線上來源", "Use All Online Providers", "Dùng mọi nguồn trực tuyến";
    LYRICS_PRIORITY => "在线来源优先级", "線上來源優先順序", "Provider Priority", "Ưu tiên nguồn";
    LYRICS_PRIORITY_AUTO_HINT => "自动模式下由系统智能调度，切换为按顺序或并行按优先级后可自定义排序。", "自動模式下由系統智慧排程，切換為依序或並行依優先順序後可自訂排序。", "Managed automatically in Automatic mode. Switch to Sequential or Parallel (ordered) to reorder.", "Tự động quản lý ở chế độ Tự động. Đổi sang Tuần tự hoặc Song song (ưu tiên) để sắp xếp.";
    NETEASE_LYRICS => "网易云音乐直取", "網易雲音樂直取", "NetEase Direct", "NetEase trực tiếp";
    NETEASE_SEARCH => "网易云音乐搜索", "網易雲音樂搜尋", "NetEase Search", "Tìm NetEase";
    LRCLIB => "LRCLIB", "LRCLIB", "LRCLIB", "LRCLIB";
    QQ_MUSIC => "QQ 音乐", "QQ 音樂", "QQ Music", "QQ Music";
    KUGOU_LYRICS => "酷狗音乐", "酷狗音樂", "KuGou Music", "KuGou Music";
    SODA_MUSIC => "汽水音乐", "汽水音樂", "Soda Music", "Soda Music";

    GROUP_MEDIA_TOAST => "播放器音源与切歌灵动通知", "播放器音源與切歌靈動通知", "Player Sources & Track Notifications", "Nguồn phát & thông báo đổi bài";
    NOTIFICATIONS_ON => "切歌时显示灵动通知", "切歌時顯示靈動通知", "Track Change Notification", "Thông báo khi đổi bài";
    SELECTION => "优先播放器", "優先播放器", "Preferred Player", "Trình phát ưu tiên";
    LATEST_MEDIA => "最近会话", "最近工作階段", "Most recent session", "Phiên gần nhất";
    NETEASE => "网易云音乐独立来源", "網易雲音樂獨立來源", "NetEase Cloud Music Source", "Nguồn NetEase";
    KUGOU => "酷狗音乐独立来源", "酷狗音樂獨立來源", "KuGou Music Source", "Nguồn KuGou";
    NETEASE_NAME => "网易云音乐", "網易雲音樂", "NetEase Cloud Music", "NetEase Cloud Music";
    FILTER_ENABLED => "仅使用勾选的来源", "僅使用勾選的來源", "Only Selected Sources", "Chỉ dùng nguồn đã chọn";
    FILTER_HINT => "开启后若未勾选任何来源，将不显示媒体。", "開啟後若未勾選任何來源，將不顯示媒體。", "When on, selecting none hides all players.", "Khi bật, bỏ chọn hết sẽ ẩn mọi trình phát.";
    FULLSCREEN => "全屏时显示通知", "全螢幕時顯示通知", "Show in Fullscreen", "Hiện khi toàn màn hình";
    NOTIFICATION_DISPLAY => "通知显示器", "通知顯示器", "Notification Display", "Màn hình thông báo";
    FOREGROUND_DISPLAY => "跟随前台窗口", "跟隨前景視窗", "Follow foreground window", "Theo cửa sổ hiện tại";
    NOTIFICATION_POSITION => "通知位置", "通知位置", "Notification Position", "Vị trí thông báo";
    TOP_LEFT => "左上", "左上", "Top left", "Trên trái";
    TOP_CENTER => "顶部居中", "頂部置中", "Top center", "Trên giữa";
    TOP_RIGHT => "右上", "右上", "Top right", "Trên phải";
    BOTTOM_LEFT => "左下", "左下", "Bottom left", "Dưới trái";
    BOTTOM_CENTER => "底部居中", "底部置中", "Bottom center", "Dưới giữa";
    BOTTOM_RIGHT => "右下", "右下", "Bottom right", "Dưới phải";

    // Media Control: Spectrum & System Metrics
    SPECTRUM_STYLE => "频谱样式", "頻譜樣式", "Spectrum Style", "Kiểu phổ âm thanh";
    SPECTRUM_BARS => "条形", "條形", "Bars", "Cột";
    SPECTRUM_AREA => "平滑面积", "平滑面積", "Area", "Vùng";
    SPECTRUM_WAVEFORM => "中心波形", "中心波形", "Waveform", "Dạng sóng";
    SPECTRUM_MIRRORED_BARS => "镜像柱", "鏡像柱", "Mirrored Bars", "Cột đối xứng";
    SPECTRUM_DOTS => "跳动圆点", "跳動圓點", "Dots", "Chấm nhảy";
    SPECTRUM_SIRI_WAVE => "Siri 丝绸波纹", "Siri 絲綢波紋", "Siri Wave", "Sóng lụa Siri";
    SPECTRUM_SEGMENT_SHADOW => "EP-133 暗影段码", "EP-133 暗影段碼", "EP-133 Segments", "Đoạn bóng EP-133";
    SPECTRUM_MATRIX_LED => "Nothing 点阵 LED", "Nothing 點陣 LED", "Nothing Matrix LED", "LED ma trận Nothing";
    SPECTRUM_VFD_METER => "VFD 复古荧光", "VFD 復古螢光", "VFD Meter", "Đèn huỳnh quang VFD";
    SPECTRUM_COLOR_MODE => "频谱配色", "頻譜配色", "Spectrum Color", "Màu phổ âm";
    SPECTRUM_COLOR_ACCENT => "跟随强调色", "跟隨強調色", "Follow accent", "Theo màu nhấn";
    SPECTRUM_COLOR_MONO => "中性单色", "中性單色", "Monochrome", "Đơn sắc trung tính";
    SPECTRUM_BANDS => "频段数量", "頻段數量", "Frequency Bands", "Số dải tần";
    SPECTRUM_FPS => "刷新帧率", "重新整理影格率", "Frame Rate", "Tốc độ khung hình";
    SPECTRUM_SENSITIVITY => "灵敏度", "靈敏度", "Sensitivity", "Độ nhạy";
    SPECTRUM_SOURCE => "声音来源", "聲音來源", "Audio Source", "Nguồn âm thanh";
    SPECTRUM_SOURCE_FOLLOW => "跟随播放器", "跟隨播放器", "Follow player", "Theo trình phát";
    SPECTRUM_SOURCE_MEDIA_APP => "仅当前播放器", "僅目前播放器", "Current player only", "Chỉ trình phát hiện tại";
    SPECTRUM_SOURCE_ALL_APPS => "全部系统声音", "全部系統聲音", "All system audio", "Toàn bộ âm thanh hệ thống";
    SPECTRUM_IGNORE_MUTE => "静音时仍显示频谱", "靜音時仍顯示頻譜", "Show Spectrum When Muted", "Hiện phổ âm khi tắt tiếng";
    SPECTRUM_IGNORE_MUTE_HINT => "远程控制或系统静音时继续显示跳动，不会取消静音", "遠端控制或系統靜音時繼續顯示跳動，不會取消靜音", "Keep animating while muted or in a remote session without unmuting", "Tiếp tục hiển thị nhịp khi tắt tiếng hoặc điều khiển từ xa mà không bật lại tiếng";

    METRICS_ENABLED => "启用性能监控", "啟用效能監控", "Enable Performance Metrics", "Bật giám sát hiệu năng";
    METRICS_ENABLED_HINT => "开启后在任务栏独立岛实时展示 CPU、内存、GPU 与网络占用。", "開啟後在工作列獨立島即時顯示 CPU、記憶體、GPU 與網路使用率。", "Show CPU, memory, GPU, and network usage in an independent taskbar island.", "Hiện mức sử dụng CPU, bộ nhớ, GPU và mạng trên đảo thanh tác vụ độc lập.";
    METRICS_SHOW_TASKBAR => "任务栏性能监控模块", "工作列效能監控模組", "Taskbar Metrics Module", "Mô-đun giám sát trên thanh tác vụ";
    METRICS_SECTION_DISPLAY => "显示与外观", "顯示與外觀", "Display & Style", "Hiển thị & kiểu dáng";
    METRICS_ITEMS => "显示指标", "顯示指標", "Enabled Metrics", "Chỉ số hiển thị";
    METRICS_MODE => "指标布局", "指標配置", "Metrics Layout", "Bố cục chỉ số";
    METRICS_CYCLE => "轮播", "輪播", "Cycle", "Xoay vòng";
    METRICS_SPLIT => "分栏", "分欄", "Split", "Chia cột";
    METRICS_STYLE => "外观样式", "外觀樣式", "Visual Style", "Kiểu hiển thị";
    METRICS_COMPACT => "紧凑", "緊湊", "Compact", "Gọn";
    METRICS_FULL => "完整", "完整", "Full", "Đầy đủ";
    METRICS_BAR => "条形", "條形", "Bar", "Thanh";
    METRICS_RING => "环形", "環形", "Ring", "Vòng";
    METRICS_LINE => "折线", "折線", "Line", "Đường";
    METRICS_AREA => "面积", "面積", "Area", "Vùng";
    METRICS_CYCLE_INTERVAL => "轮转间隔", "輪轉間隔", "Cycle Interval", "Chu kỳ xoay vòng";
    METRICS_CYCLE_INTERVAL_HINT => "轮播布局下每隔指定秒数自动切换下一项指标", "輪播配置下每隔指定秒數自動切換下一項指標", "Seconds between cycling metrics in Cycle layout", "Số giây tự chuyển chỉ số ở chế độ xoay vòng";
    METRIC_CPU => "CPU", "CPU", "CPU", "CPU";
    METRIC_MEMORY => "内存", "記憶體", "Memory", "Bộ nhớ";
    METRIC_GPU => "GPU", "GPU", "GPU", "GPU";
    METRIC_PROCESS_MEM => "进程内存", "程序記憶體", "Process Memory", "Bộ nhớ tiến trình";
    METRIC_NETWORK => "网络", "網路", "Network", "Mạng";
    QUICK_CONTROL_BUTTONS => "快捷控制按钮", "快捷控制按鈕", "Quick Control Buttons", "Nút điều khiển nhanh";
    QUICK_CONTROL_BUTTONS_HINT => "栏外悬停与栏内虚化共用此列表（窄宽时按优先级自适应裁减）", "欄外懸停與欄內虛化共用此清單（窄寬時按優先級自適應裁減）", "Shared by external hover bar and inline blur controls (trimmed by priority when narrow)", "Dùng chung cho thanh ngoài và lớp mờ trong (tự rút gọn theo ưu tiên khi hẹp)";
    QUICK_BTN_PREVIOUS => "上一曲", "上一首", "Previous", "Bài trước";
    QUICK_BTN_PLAY_PAUSE => "播放/暂停", "播放/暫停", "Play / Pause", "Phát / Tạm dừng";
    QUICK_BTN_NEXT => "下一曲", "下一首", "Next", "Bài sau";
    QUICK_BTN_QUEUE => "队列", "佇列", "Queue", "Hàng đợi";

    // Shortcuts & Interaction
    OUTPUT_HOTKEY => "切换输出设备", "切換輸出裝置", "Switch Output Device", "Đổi thiết bị đầu ra";
    INPUT_HOTKEY => "切换输入设备", "切換輸入裝置", "Switch Input Device", "Đổi thiết bị đầu vào";
    HOTKEY_UNBOUND => "未设置（点击录制）", "未設定（點擊錄製）", "Not set (click to record)", "Chưa đặt (nhấp để ghi)";
    HOTKEY_RECORDING_BTN => "请按下组合键…", "請按下組合鍵…", "Press shortcut…", "Nhấn tổ hợp phím…";
    HOTKEY_RECORDING_HINT => "请按下组合键（Esc 取消，Backspace 清空）", "請按下組合鍵（Esc 取消，Backspace 清空）", "Press a key combination (Esc to cancel, Backspace to clear)", "Nhấn tổ hợp phím (Esc để hủy, Backspace để xóa)";
    HOTKEY_MOD_HINT => "需要至少一个修饰键（Ctrl / Alt / Shift / Win），不支持裸单键。", "需要至少一個修飾鍵（Ctrl / Alt / Shift / Win），不支援裸單鍵。", "Include at least one modifier key (Ctrl / Alt / Shift / Win).", "Cần ít nhất một phím bổ trợ (Ctrl / Alt / Shift / Win).";
    HOTKEY_UNSUPPORTED_KEY => "不支持该按键，请使用字母、数字、功能键 F1–F24、方向键或常用标点。", "不支援該按鍵，請使用字母、數字、功能鍵 F1–F24、方向鍵或常用標點。", "Unsupported key. Use letters, digits, F1–F24, arrows, or punctuation.", "Phím không được hỗ trợ. Dùng chữ, số, F1–F24, mũi tên hoặc dấu câu.";
    HOTKEY_CONFLICT_HINT => "该组合键已被另一设备方向占用，请按下其他组合键。", "該組合鍵已被另一裝置方向佔用，請按下其他組合鍵。", "Already assigned to the other direction. Press another shortcut.", "Tổ hợp phím đã được dùng cho hướng còn lại. Hãy chọn phím khác.";
    HOTKEY_CLEAR_BTN => "清空热键", "清空快速鍵", "Clear Hotkey", "Xóa phím tắt";
    MODIFIER => "滚轮组合修饰键", "滾輪組合修飾鍵", "Wheel Gesture Modifier", "Phím bổ trợ con lăn";
    MEDIA_WHEEL => "媒体栏滚轮", "媒體列滾輪", "Media Bar Wheel", "Con lăn thanh phương tiện";
    MEDIA_CHORD => "媒体栏按住组合键滚轮", "媒體列按住組合鍵滾輪", "Media Bar Combo Wheel", "Cuộn kèm phím giữ trên thanh phương tiện";
    TRAY_WHEEL => "托盘滚轮", "系統匣滾輪", "Tray Wheel", "Con lăn khay hệ thống";
    TRAY_CHORD => "托盘组合滚轮", "系統匣組合滾輪", "Tray Modified Wheel", "Tổ hợp con lăn khay hệ thống";
    GROUP_CLICKS => "单击动作", "單擊動作", "Click Actions", "Thao tác nhấp";
    ARTWORK_CLICK => "点击封面", "點擊封面", "Artwork Click", "Nhấp ảnh bìa";
    TEXT_CLICK => "点击文本", "點擊文字", "Text Click", "Nhấp văn bản";
    TRAY_CLICK => "点击托盘图标", "點擊系統匣圖示", "Tray Icon Click", "Nhấp biểu tượng khay";
    SHIFT => "Shift", "Shift", "Shift", "Shift";
    LEFT_BUTTON => "鼠标左键", "滑鼠左鍵", "Left button", "Chuột trái";
    RIGHT_BUTTON => "鼠标右键", "滑鼠右鍵", "Right button", "Chuột phải";
    DISABLED => "关闭", "關閉", "Disabled", "Tắt";
    PREVIOUS_NEXT => "上一曲 / 下一曲", "上一首 / 下一首", "Previous / next track", "Bài trước / sau";
    APP_VOLUME => "应用音量", "應用程式音量", "App volume", "Âm lượng ứng dụng";
    OUTPUT_DEVICE => "输出设备", "輸出裝置", "Output device", "Thiết bị đầu ra";
    INPUT_DEVICE => "输入设备", "輸入裝置", "Input device", "Thiết bị đầu vào";
    SWITCH_MEDIA => "切换媒体来源", "切換媒體來源", "Switch media source", "Chuyển nguồn";
    PLAY_PAUSE => "播放 / 暂停", "播放 / 暫停", "Play / pause", "Phát / tạm dừng";
    ACTIVATE_SOURCE => "打开播放器", "開啟播放器", "Open player", "Mở trình phát";
    OPEN_SETTINGS => "打开设置", "開啟設定", "Open settings", "Mở cài đặt";
    AUDIO_CONTROL => "打开音频控制", "開啟音訊控制", "Audio controls", "Điều khiển âm thanh";
    CONTEXT_MENU => "打开快捷菜单", "開啟快顯選單", "Context menu", "Menu ngữ cảnh";
    QUICK_LAUNCH => "快速启动", "快速啟動", "Quick launch", "Khởi chạy nhanh";

    // General & Diagnostics
    LANGUAGE => "界面语言", "介面語言", "Display Language", "Ngôn ngữ hiển thị";
    ZH_HANS => "简体中文", "简体中文", "简体中文", "简体中文";
    ZH_HANT => "繁體中文", "繁體中文", "繁體中文", "繁體中文";
    EN => "English", "English", "English", "English";
    VI => "Tiếng Việt", "Tiếng Việt", "Tiếng Việt", "Tiếng Việt";
    STARTUP => "开机自启", "開機自啟", "Launch at Sign-in", "Khởi động cùng Windows";
    STARTUP_BLOCKED => "已在 Windows 启动应用中停用。", "已在 Windows 啟動應用程式中停用。", "Disabled in Windows Startup Apps.", "Đã tắt trong Ứng dụng khởi động.";
    STARTUP_OTHER => "Windows 中已登记不同路径的启动命令。", "Windows 中已登記不同路徑的啟動命令。", "Windows has a different startup command.", "Windows có lệnh khởi động khác.";
    STARTUP_UNKNOWN => "暂无法读取 Windows 启动登记状态。", "暫無法讀取 Windows 啟動登錄狀態。", "Could not read startup status.", "Không đọc được trạng thái khởi động.";
    DIAGNOSTICS_LOGS => "日志目录", "日誌目錄", "Logs Folder", "Thư mục nhật ký";
    OPEN_LOGS_DIR => "打开日志目录", "開啟日誌目錄", "Open Logs Folder", "Mở thư mục nhật ký";
    DIAGNOSTICS_EXPORT => "导出诊断包", "匯出診斷包", "Export Diagnostics", "Xuất gói chẩn đoán";
    DIAGNOSTICS_SAVED => "诊断包已保存", "診斷包已儲存", "Diagnostics saved", "Đã lưu chẩn đoán";
    SAFE_MODE => "安全模式", "安全模式", "Safe Mode", "Chế độ an toàn";
    OPEN_SAFE_MODE => "重启至安全模式", "重啟至安全模式", "Open Safe Mode", "Mở chế độ an toàn";
    GROUP_ABOUT => "关于 AF-Desktop", "關於 AF-Desktop", "About AF-Desktop", "Giới thiệu AF-Desktop";
    VERSION => "版本", "版本", "Version", "Phiên bản";
    REPOSITORY => "源代码仓库", "原始碼儲存庫", "Source Code", "Mã nguồn";
    OPEN_REPOSITORY => "访问仓库", "造訪儲存庫", "View Repository", "Xem kho mã";
    ISSUES => "问题反馈", "問題回報", "Issue Tracker", "Theo dõi lỗi";
    OPEN_ISSUES => "提交反馈", "提交回報", "Report Issue", "Báo lỗi";
    CONTRIBUTORS => "贡献者", "貢獻者", "Contributors", "Người đóng góp";
    OPEN_SOURCE_LICENSES => "开源许可", "開源授權", "Open-source licenses", "Giấy phép mã nguồn mở";
    VIEW_LICENSE => "GPL-3.0 许可证", "GPL-3.0 授權條款", "GPL-3.0 license", "Giấy phép GPL-3.0";
    VIEW_THIRD_PARTY_NOTICES => "第三方开源声明", "第三方開源聲明", "Third-party notices", "Thông báo bên thứ ba";
    CLOSE => "关闭", "關閉", "Close", "Đóng";
    LICENSE_DIALOG_TITLE => "GNU 通用公共许可证 v3.0（GPL-3.0-only）", "GNU 通用公共授權條款 v3.0（GPL-3.0-only）", "GNU General Public License v3.0 (GPL-3.0-only)", "Giấy phép Công cộng GNU v3.0 (GPL-3.0-only)";
    NOTICES_DIALOG_TITLE => "第三方开源声明", "第三方開源聲明", "Third-party open-source notices", "Thông báo mã nguồn mở bên thứ ba";
}
