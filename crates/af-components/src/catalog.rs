use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const STEP_DIP: u16 = 40;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Taskbar,
    DesktopCard,
    Floating,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Taskbar, Self::DesktopCard, Self::Floating];
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Cover,
    TrackText,
    Progress,
    Playback,
    Lyrics,
    Clock,
    Metrics,
    Spectrum,
    OutputDevice,
    InputDevice,
    AppVolume,
    QuickLaunch,
    Timer,
    Queue,
}

pub const CATALOG: [ComponentSpec; 14] = [
    spec(
        Unit::Cover,
        ["封面", "封面", "Artwork", "Ảnh bìa"],
        [
            "查看媒体封面",
            "檢視媒體封面",
            "Show media artwork",
            "Hiện ảnh bìa",
        ],
        "image",
        (1, 1, 2),
        (2, 2, 3),
        Data::Media,
        Action::PlayPause,
        &COVER_PROPERTIES,
    ),
    spec(
        Unit::TrackText,
        ["曲目信息", "曲目資訊", "Track", "Bản nhạc"],
        [
            "显示标题和歌手",
            "顯示標題和演出者",
            "Show title and artist",
            "Hiện tiêu đề và nghệ sĩ",
        ],
        "music",
        (2, 3, 5),
        (2, 4, 4),
        Data::Media,
        Action::OpenPlayer,
        &[],
    ),
    spec(
        Unit::Progress,
        ["进度", "進度", "Progress", "Tiến độ"],
        [
            "显示和调整播放进度",
            "顯示與調整播放進度",
            "Show and seek playback position",
            "Hiện và chỉnh vị trí phát",
        ],
        "seek",
        (1, 1, 3),
        (3, 7, 7),
        Data::Media,
        Action::Seek,
        &[],
    ),
    spec(
        Unit::Playback,
        ["播放控制", "播放控制", "Playback", "Phát nhạc"],
        [
            "控制媒体播放",
            "控制媒體播放",
            "Control media playback",
            "Điều khiển phát nhạc",
        ],
        "play",
        (2, 2, 4),
        (3, 3, 3),
        Data::Media,
        Action::PlayPause,
        &[],
    ),
    spec(
        Unit::Lyrics,
        ["歌词", "歌詞", "Lyrics", "Lời bài hát"],
        [
            "显示当前歌词",
            "顯示目前歌詞",
            "Show the current lyric",
            "Hiện lời bài hát hiện tại",
        ],
        "lyrics",
        (2, 5, 6),
        (4, 9, 9),
        Data::Lyrics,
        Action::Details,
        &[],
    ),
    spec(
        Unit::Clock,
        ["时钟", "時鐘", "Clock", "Đồng hồ"],
        [
            "显示时间和日期",
            "顯示時間與日期",
            "Show time and date",
            "Hiện ngày giờ",
        ],
        "clock",
        (1, 2, 3),
        (2, 2, 3),
        Data::Time,
        Action::Details,
        &[],
    ),
    spec(
        Unit::Metrics,
        ["系统指标", "系統指標", "Metrics", "Chỉ số"],
        [
            "查看系统资源",
            "檢視系統資源",
            "Show system resources",
            "Xem tài nguyên hệ thống",
        ],
        "chart",
        (1, 2, 4),
        (4, 9, 9),
        Data::Metrics,
        Action::Details,
        &[],
    ),
    spec(
        Unit::Spectrum,
        ["频谱", "頻譜", "Spectrum", "Phổ âm"],
        [
            "查看声音频谱",
            "檢視聲音頻譜",
            "Show the audio spectrum",
            "Xem phổ âm thanh",
        ],
        "wave",
        (2, 2, 6),
        (4, 9, 9),
        Data::Spectrum,
        Action::Details,
        &[],
    ),
    spec(
        Unit::OutputDevice,
        ["输出设备", "輸出裝置", "Output device", "Thiết bị đầu ra"],
        [
            "切换音频输出设备",
            "切換音訊輸出裝置",
            "Switch audio output",
            "Đổi thiết bị đầu ra",
        ],
        "speaker",
        (1, 1, 2),
        (1, 1, 2),
        Data::Devices,
        Action::ChooseDevice,
        &[],
    ),
    spec(
        Unit::InputDevice,
        ["输入设备", "輸入裝置", "Input device", "Thiết bị đầu vào"],
        [
            "切换音频输入设备",
            "切換音訊輸入裝置",
            "Switch audio input",
            "Đổi thiết bị đầu vào",
        ],
        "mic",
        (1, 1, 2),
        (1, 1, 2),
        Data::Devices,
        Action::ChooseDevice,
        &[],
    ),
    spec(
        Unit::AppVolume,
        [
            "应用音量",
            "應用程式音量",
            "App volume",
            "Âm lượng ứng dụng",
        ],
        [
            "查看应用和音量",
            "檢視應用程式與音量",
            "Show apps and volumes",
            "Xem ứng dụng và âm lượng",
        ],
        "volume",
        (1, 1, 2),
        (1, 1, 2),
        Data::Devices,
        Action::Details,
        &[],
    ),
    spec(
        Unit::QuickLaunch,
        ["快速启动", "快速啟動", "Quick launch", "Khởi chạy nhanh"],
        [
            "打开常用应用",
            "開啟常用應用程式",
            "Open frequently used apps",
            "Mở ứng dụng thường dùng",
        ],
        "apps",
        (1, 1, 2),
        (1, 1, 2),
        Data::LaunchTargets,
        Action::Launch,
        &[],
    ),
    spec(
        Unit::Timer,
        ["计时器", "計時器", "Timer", "Hẹn giờ"],
        [
            "倒计时、番茄钟与正计时",
            "倒數、番茄鐘與正計時",
            "Countdown, Pomodoro and stopwatch",
            "Đếm ngược, Pomodoro và bấm giờ",
        ],
        "timer",
        (2, 2, 4),
        (3, 4, 6),
        Data::Time,
        Action::Details,
        &[],
    ),
    spec(
        Unit::Queue,
        ["播放队列", "播放佇列", "Queue", "Hàng đợi"],
        [
            "查看和切换播放队列",
            "檢視與切換播放佇列",
            "View and switch playback queue",
            "Xem và chuyển hàng đợi phát",
        ],
        "queue",
        (1, 1, 2),
        (1, 1, 2),
        Data::Media,
        Action::Details,
        &[],
    ),
];

impl Unit {
    pub fn spec(self) -> &'static ComponentSpec {
        &CATALOG[self as usize]
    }
}

pub type Localized = [&'static str; 4];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct StepBounds {
    pub min: u8,
    pub default: u8,
    pub max: u8,
}

impl StepBounds {
    const fn from_tuple((min, default, max): (u8, u8, u8)) -> Self {
        Self { min, default, max }
    }

    pub fn contains(self, steps: u8) -> bool {
        (self.min..=self.max).contains(&steps)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Data {
    Media,
    Lyrics,
    Time,
    Metrics,
    Spectrum,
    Devices,
    LaunchTargets,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    PlayPause,
    OpenPlayer,
    Seek,
    Details,
    ChooseDevice,
    Launch,
    Edit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessibleRole {
    Image,
    Text,
    Slider,
    Button,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct ComponentSpec {
    pub id: Unit,
    pub name: Localized,
    pub description: Localized,
    pub icon: &'static str,
    pub taskbar: StepBounds,
    pub desktop_card: StepBounds,
    pub floating: Option<StepBounds>,
    pub data: Data,
    pub action: Action,
    pub context_action: Action,
    pub role: AccessibleRole,
    pub properties: &'static [PropertySpec],
}

impl ComponentSpec {
    pub fn bounds(self, mode: Mode) -> Option<StepBounds> {
        match mode {
            Mode::Taskbar => Some(self.taskbar),
            Mode::DesktopCard => Some(self.desktop_card),
            Mode::Floating => self.floating,
        }
    }
}

#[allow(clippy::too_many_arguments)]
const fn spec(
    id: Unit,
    name: Localized,
    description: Localized,
    icon: &'static str,
    taskbar: (u8, u8, u8),
    desktop_card: (u8, u8, u8),
    data: Data,
    action: Action,
    properties: &'static [PropertySpec],
) -> ComponentSpec {
    let taskbar = StepBounds::from_tuple(taskbar);
    ComponentSpec {
        id,
        name,
        description,
        icon,
        taskbar,
        desktop_card: StepBounds::from_tuple(desktop_card),
        floating: match id {
            Unit::Cover | Unit::TrackText | Unit::Progress | Unit::Playback => Some(taskbar),
            _ => None,
        },
        data,
        action,
        context_action: Action::Edit,
        role: match id {
            Unit::Cover => AccessibleRole::Image,
            Unit::TrackText | Unit::Lyrics | Unit::Clock | Unit::Metrics | Unit::Spectrum => {
                AccessibleRole::Text
            }
            Unit::Progress => AccessibleRole::Slider,
            _ => AccessibleRole::Button,
        },
        properties,
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyId {
    Visible,
    Steps,
    HoverEffect,
    ClickAction,
    CoverProgress,
    Reset,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    ModeLayout,
    GlobalBehavior,
    Component,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct PropertySpec {
    pub id: PropertyId,
    pub name: Localized,
    pub scope: Scope,
    pub kind: PropertyKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PropertyKind {
    Switch,
    Steps,
    Choice {
        default: &'static str,
        options: &'static [Choice],
    },
    Action,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Choice {
    pub id: &'static str,
    pub name: Localized,
}

pub const LAYOUT_PROPERTIES: [PropertySpec; 3] = [
    PropertySpec {
        id: PropertyId::Visible,
        name: ["显示", "顯示", "Visible", "Hiển thị"],
        scope: Scope::ModeLayout,
        kind: PropertyKind::Switch,
    },
    PropertySpec {
        id: PropertyId::Steps,
        name: ["宽度挡位", "寬度檔位", "Width steps", "Bậc chiều rộng"],
        scope: Scope::ModeLayout,
        kind: PropertyKind::Steps,
    },
    PropertySpec {
        id: PropertyId::Reset,
        name: [
            "恢复默认",
            "恢復預設",
            "Reset to default",
            "Khôi phục mặc định",
        ],
        scope: Scope::Component,
        kind: PropertyKind::Action,
    },
];

const NONE: Choice = Choice {
    id: "none",
    name: ["无", "無", "None", "Không"],
};
const PLAY_PAUSE: Choice = Choice {
    id: "play_pause",
    name: [
        "播放或暂停",
        "播放或暫停",
        "Play or pause",
        "Phát hoặc tạm dừng",
    ],
};
const COVER_PROPERTIES: [PropertySpec; 3] = [
    PropertySpec {
        id: PropertyId::HoverEffect,
        name: [
            "悬停效果",
            "懸停效果",
            "Hover effect",
            "Hiệu ứng khi rê chuột",
        ],
        scope: Scope::GlobalBehavior,
        kind: PropertyKind::Choice {
            default: "zoom",
            options: &[
                NONE,
                Choice {
                    id: "zoom",
                    name: ["放大", "放大", "Zoom", "Phóng to"],
                },
                Choice {
                    id: "dim",
                    name: ["变暗", "變暗", "Dim", "Làm tối"],
                },
                Choice {
                    id: "play_pause",
                    name: ["播放按钮", "播放按鈕", "Play button", "Nút phát"],
                },
            ],
        },
    },
    PropertySpec {
        id: PropertyId::ClickAction,
        name: ["点击行为", "點擊行為", "Click action", "Thao tác nhấp"],
        scope: Scope::GlobalBehavior,
        kind: PropertyKind::Choice {
            default: PLAY_PAUSE.id,
            options: &[
                NONE,
                PLAY_PAUSE,
                Choice {
                    id: "open_player",
                    name: ["打开播放器", "開啟播放器", "Open player", "Mở trình phát"],
                },
                Choice {
                    id: "next",
                    name: ["下一首", "下一首", "Next track", "Bài tiếp theo"],
                },
            ],
        },
    },
    PropertySpec {
        id: PropertyId::CoverProgress,
        name: [
            "封面进度",
            "封面進度",
            "Artwork progress",
            "Tiến độ trên ảnh bìa",
        ],
        scope: Scope::GlobalBehavior,
        kind: PropertyKind::Choice {
            default: NONE.id,
            options: &[
                NONE,
                Choice {
                    id: "ring",
                    name: ["环形", "環形", "Ring", "Vòng"],
                },
                Choice {
                    id: "bottom",
                    name: ["底部条", "底部條", "Bottom bar", "Thanh dưới"],
                },
            ],
        },
    },
];

pub type Behavior = BTreeMap<Unit, BTreeMap<PropertyId, String>>;

/// 验证全局覆盖，只保留与内置行为不同的值。
pub fn normalize_behavior(behavior: &mut Behavior) -> Result<(), InvalidProperty> {
    for (&unit, properties) in behavior.iter() {
        for (&id, value) in properties {
            let choice = choice_property(unit, id).ok_or(InvalidProperty { unit, id })?;
            if !choice.1.iter().any(|option| option.id == value) {
                return Err(InvalidProperty { unit, id });
            }
        }
    }
    behavior.retain(|&unit, properties| {
        properties.retain(|&id, value| value != choice_property(unit, id).unwrap().0);
        !properties.is_empty()
    });
    Ok(())
}

fn choice_property(unit: Unit, id: PropertyId) -> Option<(&'static str, &'static [Choice])> {
    let property = unit.spec().properties.iter().find(|p| p.id == id)?;
    let PropertyKind::Choice { default, options } = property.kind else {
        return None;
    };
    Some((default, options))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct InvalidProperty {
    pub unit: Unit,
    pub id: PropertyId,
}
