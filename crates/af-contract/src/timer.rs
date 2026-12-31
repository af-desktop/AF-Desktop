//! 计时器模式、状态快照、控制动作与事件契约。

use serde::{Deserialize, Serialize};

pub const MIN_DURATION_MS: u64 = 1_000;
pub const MAX_DURATION_MS: u64 = 86_400_000; // 24 小时

const DEFAULT_FOCUS_MS: u64 = 25 * 60 * 1_000;
const DEFAULT_SHORT_BREAK_MS: u64 = 5 * 60 * 1_000;
const DEFAULT_LONG_BREAK_MS: u64 = 15 * 60 * 1_000;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PomodoroConfig {
    pub focus_ms: u64,
    pub short_break_ms: u64,
    pub long_break_ms: u64,
    pub long_break_every: u8,
    pub auto_advance: bool,
}

impl Default for PomodoroConfig {
    fn default() -> Self {
        Self {
            focus_ms: DEFAULT_FOCUS_MS,
            short_break_ms: DEFAULT_SHORT_BREAK_MS,
            long_break_ms: DEFAULT_LONG_BREAK_MS,
            long_break_every: 4,
            auto_advance: false,
        }
    }
}

impl PomodoroConfig {
    pub fn validate(&self) -> Result<(), &'static str> {
        let valid_duration = MIN_DURATION_MS..=MAX_DURATION_MS;
        if !valid_duration.contains(&self.focus_ms)
            || !valid_duration.contains(&self.short_break_ms)
            || !valid_duration.contains(&self.long_break_ms)
        {
            return Err("Pomodoro duration must be between 1 second and 24 hours");
        }
        if !(1..=12).contains(&self.long_break_every) {
            return Err("Pomodoro long break interval must be between 1 and 12");
        }
        Ok(())
    }
}

#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ModeKind {
    #[default]
    Countdown,
    Stopwatch,
    Pomodoro,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Mode {
    Countdown { duration_ms: u64 },
    Stopwatch,
    Pomodoro(PomodoroConfig),
}

impl Default for Mode {
    fn default() -> Self {
        Self::Countdown {
            duration_ms: DEFAULT_FOCUS_MS,
        }
    }
}

impl Mode {
    pub const fn kind(self) -> ModeKind {
        match self {
            Self::Countdown { .. } => ModeKind::Countdown,
            Self::Stopwatch => ModeKind::Stopwatch,
            Self::Pomodoro(_) => ModeKind::Pomodoro,
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Countdown { duration_ms } => {
                if !(MIN_DURATION_MS..=MAX_DURATION_MS).contains(duration_ms) {
                    return Err("Countdown duration must be between 1 second and 24 hours");
                }
                Ok(())
            }
            Self::Stopwatch => Ok(()),
            Self::Pomodoro(config) => config.validate(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PomodoroPhase {
    Focus,
    ShortBreak,
    LongBreak,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Idle,
    Running,
    Paused,
    Completed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModeSlotSnapshot {
    pub mode: Mode,
    pub state: State,
    pub phase: Option<PomodoroPhase>,
    pub completed_focus_count: u32,
    pub elapsed_ms: u64,
    pub target_ms: Option<u64>,
    pub remaining_ms: Option<u64>,
    pub anchor_unix_ms: Option<i64>,
}

impl ModeSlotSnapshot {
    pub fn default_for(kind: ModeKind) -> Self {
        match kind {
            ModeKind::Countdown => Self {
                mode: Mode::Countdown {
                    duration_ms: DEFAULT_FOCUS_MS,
                },
                state: State::Idle,
                phase: None,
                completed_focus_count: 0,
                elapsed_ms: 0,
                target_ms: Some(DEFAULT_FOCUS_MS),
                remaining_ms: Some(DEFAULT_FOCUS_MS),
                anchor_unix_ms: None,
            },
            ModeKind::Stopwatch => Self {
                mode: Mode::Stopwatch,
                state: State::Idle,
                phase: None,
                completed_focus_count: 0,
                elapsed_ms: 0,
                target_ms: None,
                remaining_ms: None,
                anchor_unix_ms: None,
            },
            ModeKind::Pomodoro => Self {
                mode: Mode::Pomodoro(PomodoroConfig::default()),
                state: State::Idle,
                phase: Some(PomodoroPhase::Focus),
                completed_focus_count: 0,
                elapsed_ms: 0,
                target_ms: Some(DEFAULT_FOCUS_MS),
                remaining_ms: Some(DEFAULT_FOCUS_MS),
                anchor_unix_ms: None,
            },
        }
    }

    pub fn interpolate(&self, now_unix_ms: i64) -> (u64, Option<u64>) {
        let Some(anchor) = self.anchor_unix_ms.filter(|_| self.state == State::Running) else {
            return (self.elapsed_ms, self.remaining_ms);
        };
        let delta = u64::try_from(now_unix_ms.saturating_sub(anchor)).unwrap_or(0);
        let raw_elapsed = self.elapsed_ms.saturating_add(delta);
        match self.target_ms {
            Some(target) => {
                let live_elapsed = raw_elapsed.min(target);
                (live_elapsed, Some(target.saturating_sub(live_elapsed)))
            }
            None => (raw_elapsed, None),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModeSlots {
    pub countdown: ModeSlotSnapshot,
    pub stopwatch: ModeSlotSnapshot,
    pub pomodoro: ModeSlotSnapshot,
}

impl Default for ModeSlots {
    fn default() -> Self {
        Self {
            countdown: ModeSlotSnapshot::default_for(ModeKind::Countdown),
            stopwatch: ModeSlotSnapshot::default_for(ModeKind::Stopwatch),
            pomodoro: ModeSlotSnapshot::default_for(ModeKind::Pomodoro),
        }
    }
}

impl ModeSlots {
    pub const fn slot(&self, kind: ModeKind) -> &ModeSlotSnapshot {
        match kind {
            ModeKind::Countdown => &self.countdown,
            ModeKind::Stopwatch => &self.stopwatch,
            ModeKind::Pomodoro => &self.pomodoro,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub sequence: u64,
    pub generation: u64,
    pub mode: Mode,
    pub state: State,
    pub phase: Option<PomodoroPhase>,
    pub completed_focus_count: u32,
    pub elapsed_ms: u64,
    pub target_ms: Option<u64>,
    pub remaining_ms: Option<u64>,
    pub anchor_unix_ms: Option<i64>,
    #[serde(default)]
    pub active_kind: ModeKind,
    #[serde(default)]
    pub slots: ModeSlots,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            sequence: 0,
            generation: 0,
            mode: Mode::default(),
            state: State::Idle,
            phase: None,
            completed_focus_count: 0,
            elapsed_ms: 0,
            target_ms: Some(DEFAULT_FOCUS_MS),
            remaining_ms: Some(DEFAULT_FOCUS_MS),
            anchor_unix_ms: None,
            active_kind: ModeKind::Countdown,
            slots: ModeSlots::default(),
        }
    }
}

impl Snapshot {
    pub const fn slot(&self, kind: ModeKind) -> &ModeSlotSnapshot {
        self.slots.slot(kind)
    }

    /// 返回除当前激活模式外，所有正在运行中的模式列表。
    pub fn other_running_kinds(&self) -> Vec<ModeKind> {
        [ModeKind::Countdown, ModeKind::Pomodoro, ModeKind::Stopwatch]
            .into_iter()
            .filter(|&kind| {
                kind != self.active_kind && self.slots.slot(kind).state == State::Running
            })
            .collect()
    }

    pub fn has_other_running(&self) -> bool {
        [ModeKind::Countdown, ModeKind::Pomodoro, ModeKind::Stopwatch]
            .into_iter()
            .any(|kind| kind != self.active_kind && self.slots.slot(kind).state == State::Running)
    }

    /// 按当前时间戳做零轮询进度插值，返回 `(live_elapsed, live_remaining)`。
    pub fn interpolate(&self, now_unix_ms: i64) -> (u64, Option<u64>) {
        let Some(anchor) = self.anchor_unix_ms.filter(|_| self.state == State::Running) else {
            return (self.elapsed_ms, self.remaining_ms);
        };
        let delta = u64::try_from(now_unix_ms.saturating_sub(anchor)).unwrap_or(0);
        let raw_elapsed = self.elapsed_ms.saturating_add(delta);
        match self.target_ms {
            Some(target) => {
                let live_elapsed = raw_elapsed.min(target);
                (live_elapsed, Some(target.saturating_sub(live_elapsed)))
            }
            None => (raw_elapsed, None),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Start { mode: Mode },
    SetMode { mode: Mode },
    Pause,
    Resume,
    Reset,
    SkipPhase,
    AdjustDuration { delta_ms: i64 },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventKind {
    Started,
    ModeChanged,
    Paused,
    Resumed,
    Reset,
    PhaseSkipped,
    DurationAdjusted,
    Completed {
        phase: Option<PomodoroPhase>,
        completed_focus_count: u32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pomodoro_and_mode_validate_boundaries() {
        let default_pomodoro = PomodoroConfig::default();
        assert_eq!(default_pomodoro.focus_ms, 25 * 60 * 1_000);
        assert_eq!(default_pomodoro.short_break_ms, 5 * 60 * 1_000);
        assert_eq!(default_pomodoro.long_break_ms, 15 * 60 * 1_000);
        assert_eq!(default_pomodoro.long_break_every, 4);
        assert!(!default_pomodoro.auto_advance);
        assert!(default_pomodoro.validate().is_ok());

        let min_pomodoro = PomodoroConfig {
            focus_ms: MIN_DURATION_MS,
            short_break_ms: MIN_DURATION_MS,
            long_break_ms: MIN_DURATION_MS,
            long_break_every: 1,
            auto_advance: true,
        };
        assert!(min_pomodoro.validate().is_ok());

        let max_pomodoro = PomodoroConfig {
            focus_ms: MAX_DURATION_MS,
            short_break_ms: MAX_DURATION_MS,
            long_break_ms: MAX_DURATION_MS,
            long_break_every: 12,
            auto_advance: false,
        };
        assert!(max_pomodoro.validate().is_ok());

        for invalid in [
            PomodoroConfig {
                focus_ms: MIN_DURATION_MS - 1,
                ..default_pomodoro
            },
            PomodoroConfig {
                short_break_ms: MAX_DURATION_MS + 1,
                ..default_pomodoro
            },
            PomodoroConfig {
                long_break_ms: 0,
                ..default_pomodoro
            },
            PomodoroConfig {
                long_break_every: 0,
                ..default_pomodoro
            },
            PomodoroConfig {
                long_break_every: 13,
                ..default_pomodoro
            },
        ] {
            assert!(invalid.validate().is_err());
            assert!(Mode::Pomodoro(invalid).validate().is_err());
        }

        assert!(Mode::default().validate().is_ok());
        assert!(Mode::Stopwatch.validate().is_ok());
        assert!(
            Mode::Countdown {
                duration_ms: MIN_DURATION_MS
            }
            .validate()
            .is_ok()
        );
        assert!(
            Mode::Countdown {
                duration_ms: MAX_DURATION_MS
            }
            .validate()
            .is_ok()
        );
        assert!(
            Mode::Countdown {
                duration_ms: MIN_DURATION_MS - 1
            }
            .validate()
            .is_err()
        );
        assert!(
            Mode::Countdown {
                duration_ms: MAX_DURATION_MS + 1
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn snapshot_interpolate_handles_running_clamp_skew_and_non_running_states() {
        let default_snapshot = Snapshot::default();
        assert_eq!(default_snapshot.state, State::Idle);
        assert_eq!(default_snapshot.target_ms, Some(25 * 60 * 1_000));
        assert_eq!(default_snapshot.remaining_ms, Some(25 * 60 * 1_000));
        assert_eq!(
            default_snapshot.interpolate(99_999),
            (0, Some(25 * 60 * 1_000))
        );

        let paused = Snapshot {
            state: State::Paused,
            elapsed_ms: 10_000,
            target_ms: Some(60_000),
            remaining_ms: Some(50_000),
            anchor_unix_ms: Some(1_000),
            ..Default::default()
        };
        assert_eq!(paused.interpolate(50_000), (10_000, Some(50_000)));

        let no_anchor = Snapshot {
            state: State::Running,
            elapsed_ms: 10_000,
            target_ms: Some(60_000),
            remaining_ms: Some(50_000),
            anchor_unix_ms: None,
            ..Default::default()
        };
        assert_eq!(no_anchor.interpolate(50_000), (10_000, Some(50_000)));

        let running_countdown = Snapshot {
            state: State::Running,
            elapsed_ms: 10_000,
            target_ms: Some(60_000),
            remaining_ms: Some(50_000),
            anchor_unix_ms: Some(1_000),
            ..Default::default()
        };
        assert_eq!(
            running_countdown.interpolate(16_000),
            (25_000, Some(35_000))
        );
        assert_eq!(running_countdown.interpolate(500), (10_000, Some(50_000)));
        assert_eq!(running_countdown.interpolate(200_000), (60_000, Some(0)));

        let running_stopwatch = Snapshot {
            mode: Mode::Stopwatch,
            state: State::Running,
            elapsed_ms: 5_000,
            target_ms: None,
            remaining_ms: None,
            anchor_unix_ms: Some(2_000),
            ..Default::default()
        };
        assert_eq!(running_stopwatch.interpolate(9_500), (12_500, None));
        assert_eq!(running_stopwatch.interpolate(1_000), (5_000, None));

        let extreme = Snapshot {
            mode: Mode::Stopwatch,
            state: State::Running,
            elapsed_ms: u64::MAX - 10,
            target_ms: None,
            remaining_ms: None,
            anchor_unix_ms: Some(i64::MIN),
            ..Default::default()
        };
        assert_eq!(extreme.interpolate(i64::MAX), (u64::MAX, None));
    }

    #[test]
    fn timer_types_round_trip_and_reject_unknown_fields() {
        for mode in [
            Mode::Countdown {
                duration_ms: 60_000,
            },
            Mode::Stopwatch,
            Mode::Pomodoro(PomodoroConfig::default()),
        ] {
            let mut value = serde_json::to_value(mode).unwrap();
            let decoded: Mode = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(decoded, mode);
            if !matches!(mode, Mode::Stopwatch) {
                value["extra"] = true.into();
                assert!(serde_json::from_value::<Mode>(value).is_err());
            }
        }

        let action = Action::Start {
            mode: Mode::Pomodoro(PomodoroConfig::default()),
        };
        let mut action_value = serde_json::to_value(action).unwrap();
        assert_eq!(action_value["op"], "start");
        assert_eq!(
            serde_json::from_value::<Action>(action_value.clone()).unwrap(),
            action
        );
        action_value["extra"] = 1.into();
        assert!(serde_json::from_value::<Action>(action_value).is_err());

        let set_mode = Action::SetMode {
            mode: Mode::Countdown {
                duration_ms: 5 * 60 * 1_000,
            },
        };
        let mut set_mode_value = serde_json::to_value(set_mode).unwrap();
        assert_eq!(set_mode_value["op"], "set_mode");
        assert_eq!(
            serde_json::from_value::<Action>(set_mode_value.clone()).unwrap(),
            set_mode
        );
        set_mode_value["extra"] = 1.into();
        assert!(serde_json::from_value::<Action>(set_mode_value).is_err());

        let mode_changed = EventKind::ModeChanged;
        let mode_changed_value = serde_json::to_value(mode_changed).unwrap();
        assert_eq!(mode_changed_value["type"], "mode_changed");
        assert_eq!(
            serde_json::from_value::<EventKind>(mode_changed_value).unwrap(),
            mode_changed
        );

        let event_kind = EventKind::Completed {
            phase: Some(PomodoroPhase::Focus),
            completed_focus_count: 2,
        };
        let mut kind_value = serde_json::to_value(event_kind).unwrap();
        assert_eq!(kind_value["type"], "completed");
        assert_eq!(
            serde_json::from_value::<EventKind>(kind_value.clone()).unwrap(),
            event_kind
        );
        kind_value["extra"] = "bad".into();
        assert!(serde_json::from_value::<EventKind>(kind_value).is_err());
    }
}
