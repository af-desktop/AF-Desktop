//! 纯确定性计时器状态机，支持后端 0 轮询调度与离线事件重放。
#![forbid(unsafe_code)]

use af_contract::ErrorCode;
pub use af_contract::timer::*;

pub type EmittedEvent = (EventKind, Snapshot);
pub type TimerError = (ErrorCode, &'static str);

const MAX_ADVANCE_STEPS: usize = 32;

#[derive(Clone, Debug, Eq, PartialEq)]
struct SlotState {
    mode: Mode,
    state: State,
    phase: Option<PomodoroPhase>,
    completed_focus_count: u32,
    elapsed_ms: u64,
    run_started_mono_ms: Option<u64>,
    anchor_unix_ms: Option<i64>,
}

impl SlotState {
    fn new(kind: ModeKind) -> Self {
        match kind {
            ModeKind::Countdown => Self {
                mode: Mode::default(),
                state: State::Idle,
                phase: None,
                completed_focus_count: 0,
                elapsed_ms: 0,
                run_started_mono_ms: None,
                anchor_unix_ms: None,
            },
            ModeKind::Stopwatch => Self {
                mode: Mode::Stopwatch,
                state: State::Idle,
                phase: None,
                completed_focus_count: 0,
                elapsed_ms: 0,
                run_started_mono_ms: None,
                anchor_unix_ms: None,
            },
            ModeKind::Pomodoro => Self {
                mode: Mode::Pomodoro(PomodoroConfig::default()),
                state: State::Idle,
                phase: Some(PomodoroPhase::Focus),
                completed_focus_count: 0,
                elapsed_ms: 0,
                run_started_mono_ms: None,
                anchor_unix_ms: None,
            },
        }
    }

    fn target_ms(&self) -> Option<u64> {
        match self.mode {
            Mode::Countdown { duration_ms } => Some(duration_ms),
            Mode::Stopwatch => None,
            Mode::Pomodoro(cfg) => Some(match self.phase.unwrap_or(PomodoroPhase::Focus) {
                PomodoroPhase::Focus => cfg.focus_ms,
                PomodoroPhase::ShortBreak => cfg.short_break_ms,
                PomodoroPhase::LongBreak => cfg.long_break_ms,
            }),
        }
    }

    fn live_elapsed_ms(&self, mono_ms: u64) -> u64 {
        if self.state != State::Running {
            return self.elapsed_ms;
        }
        let delta = self
            .run_started_mono_ms
            .map_or(0, |start| mono_ms.saturating_sub(start));
        let raw = self.elapsed_ms.saturating_add(delta);
        match self.target_ms() {
            Some(target) => raw.min(target),
            None => raw,
        }
    }

    fn next_deadline_mono_ms(&self) -> Option<u64> {
        if self.state != State::Running {
            return None;
        }
        let target = self.target_ms()?;
        let started = self.run_started_mono_ms?;
        let remaining = target.saturating_sub(self.elapsed_ms);
        Some(started.saturating_add(remaining))
    }

    fn snapshot(&self, mono_ms: u64, unix_ms: i64) -> ModeSlotSnapshot {
        let target_ms = self.target_ms();
        let (elapsed_ms, anchor_unix_ms) = if self.state == State::Running {
            let live = self.live_elapsed_ms(mono_ms);
            (live, Some(unix_ms))
        } else {
            (self.elapsed_ms, None)
        };
        let remaining_ms = target_ms.map(|target| target.saturating_sub(elapsed_ms));
        ModeSlotSnapshot {
            mode: self.mode,
            state: self.state,
            phase: self.phase,
            completed_focus_count: self.completed_focus_count,
            elapsed_ms,
            target_ms,
            remaining_ms,
            anchor_unix_ms,
        }
    }

    fn complete_one_step(&mut self, deadline_mono: u64, step_unix: i64) -> Option<EventKind> {
        let target = self.target_ms()?;
        match self.mode {
            Mode::Countdown { .. } => {
                self.state = State::Completed;
                self.elapsed_ms = target;
                self.run_started_mono_ms = None;
                self.anchor_unix_ms = None;
                Some(EventKind::Completed {
                    phase: None,
                    completed_focus_count: self.completed_focus_count,
                })
            }
            Mode::Pomodoro(cfg) => {
                let finished_phase = self.phase.unwrap_or(PomodoroPhase::Focus);
                if finished_phase == PomodoroPhase::Focus {
                    self.completed_focus_count = self.completed_focus_count.saturating_add(1);
                }
                let kind = EventKind::Completed {
                    phase: Some(finished_phase),
                    completed_focus_count: self.completed_focus_count,
                };
                if cfg.auto_advance {
                    let next_phase = next_phase_after_completion(
                        finished_phase,
                        self.completed_focus_count,
                        cfg.long_break_every,
                    );
                    self.phase = Some(next_phase);
                    self.state = State::Running;
                    self.elapsed_ms = 0;
                    self.run_started_mono_ms = Some(deadline_mono);
                    self.anchor_unix_ms = Some(step_unix);
                } else {
                    self.state = State::Completed;
                    self.elapsed_ms = target;
                    self.run_started_mono_ms = None;
                    self.anchor_unix_ms = None;
                }
                Some(kind)
            }
            Mode::Stopwatch => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Engine {
    active: ModeKind,
    countdown: SlotState,
    stopwatch: SlotState,
    pomodoro: SlotState,
    sequence: u64,
    generation: u64,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Self {
        Self {
            active: ModeKind::Countdown,
            countdown: SlotState::new(ModeKind::Countdown),
            stopwatch: SlotState::new(ModeKind::Stopwatch),
            pomodoro: SlotState::new(ModeKind::Pomodoro),
            sequence: 0,
            generation: 0,
        }
    }

    fn slot(&self, kind: ModeKind) -> &SlotState {
        match kind {
            ModeKind::Countdown => &self.countdown,
            ModeKind::Stopwatch => &self.stopwatch,
            ModeKind::Pomodoro => &self.pomodoro,
        }
    }

    fn slot_mut(&mut self, kind: ModeKind) -> &mut SlotState {
        match kind {
            ModeKind::Countdown => &mut self.countdown,
            ModeKind::Stopwatch => &mut self.stopwatch,
            ModeKind::Pomodoro => &mut self.pomodoro,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn state(&self) -> State {
        self.slot(self.active).state
    }

    pub fn mode(&self) -> Mode {
        self.slot(self.active).mode
    }

    pub fn active_kind(&self) -> ModeKind {
        self.active
    }

    pub fn snapshot(&self, mono_ms: u64, unix_ms: i64) -> Snapshot {
        let slots = ModeSlots {
            countdown: self.countdown.snapshot(mono_ms, unix_ms),
            stopwatch: self.stopwatch.snapshot(mono_ms, unix_ms),
            pomodoro: self.pomodoro.snapshot(mono_ms, unix_ms),
        };
        let active_slot = *slots.slot(self.active);
        Snapshot {
            sequence: self.sequence,
            generation: self.generation,
            mode: active_slot.mode,
            state: active_slot.state,
            phase: active_slot.phase,
            completed_focus_count: active_slot.completed_focus_count,
            elapsed_ms: active_slot.elapsed_ms,
            target_ms: active_slot.target_ms,
            remaining_ms: active_slot.remaining_ms,
            anchor_unix_ms: active_slot.anchor_unix_ms,
            active_kind: self.active,
            slots,
        }
    }

    /// 返回全部运行中有目标时长槽位（倒计时、番茄钟）中最早的精确到期时刻。
    pub fn next_deadline_mono_ms(&self) -> Option<u64> {
        [
            self.countdown.next_deadline_mono_ms(),
            self.pomodoro.next_deadline_mono_ms(),
            self.stopwatch.next_deadline_mono_ms(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// 结算 `mono_ms` 之前所有槽位已到期阶段，严格按时间先后顺序返回事件与快照。
    pub fn advance_to(&mut self, mono_ms: u64, unix_ms: i64) -> Vec<(EventKind, Snapshot)> {
        let mut events = Vec::new();
        let mut steps = 0usize;

        while steps < MAX_ADVANCE_STEPS {
            let next_due = [ModeKind::Countdown, ModeKind::Pomodoro]
                .into_iter()
                .filter_map(|kind| {
                    let slot = self.slot(kind);
                    let started = slot.run_started_mono_ms?;
                    if mono_ms < started {
                        return None;
                    }
                    let deadline = slot.next_deadline_mono_ms()?;
                    (deadline <= mono_ms).then_some((deadline, kind))
                })
                .min_by_key(|&(deadline, kind)| (deadline, kind));

            let Some((deadline_mono, kind)) = next_due else {
                break;
            };
            steps += 1;
            let behind_ms =
                i64::try_from(mono_ms.saturating_sub(deadline_mono)).unwrap_or(i64::MAX);
            let step_unix = unix_ms.saturating_sub(behind_ms);
            self.sequence = self.sequence.saturating_add(1);
            if let Some(event_kind) = self
                .slot_mut(kind)
                .complete_one_step(deadline_mono, step_unix)
            {
                events.push((event_kind, self.snapshot(deadline_mono, step_unix)));
            }
        }

        if steps == MAX_ADVANCE_STEPS {
            // 极端长休眠触及单次推进上限时，将仍落后于 mono_ms 的自动前进槽位对齐到当前时刻。
            let mut clamped_any = false;
            for kind in [ModeKind::Countdown, ModeKind::Pomodoro] {
                let slot = self.slot_mut(kind);
                if slot.state == State::Running
                    && slot
                        .next_deadline_mono_ms()
                        .is_some_and(|deadline| deadline <= mono_ms)
                {
                    slot.elapsed_ms = 0;
                    slot.run_started_mono_ms = Some(mono_ms);
                    slot.anchor_unix_ms = Some(unix_ms);
                    clamped_any = true;
                }
            }
            if clamped_any && let Some((_, last_snapshot)) = events.last_mut() {
                *last_snapshot = self.snapshot(mono_ms, unix_ms);
            }
        }

        events
    }

    pub fn apply(
        &mut self,
        action: Action,
        expected_generation: Option<u64>,
        mono_ms: u64,
        unix_ms: i64,
    ) -> Result<EmittedEvent, TimerError> {
        let (mut events, snapshot) =
            self.apply_with_events(action, expected_generation, mono_ms, unix_ms)?;
        let (kind, _) = events
            .pop()
            .expect("apply_with_events always produces at least one event");
        Ok((kind, snapshot))
    }

    /// 先结算全部槽位已到期截止时刻，再执行控制动作；返回本步产生的全部事件与最终快照。
    pub fn apply_with_events(
        &mut self,
        action: Action,
        expected_generation: Option<u64>,
        mono_ms: u64,
        unix_ms: i64,
    ) -> Result<(Vec<EmittedEvent>, Snapshot), TimerError> {
        let mut events = self.advance_to(mono_ms, unix_ms);
        if let Some(expected) = expected_generation
            && expected != self.generation
        {
            return Err((ErrorCode::TimerConflict, "Timer generation changed"));
        }

        match action {
            Action::Start { mode } => {
                mode.validate()
                    .map_err(|reason| (ErrorCode::TimerInvalid, reason))?;
                let kind = mode.kind();
                self.active = kind;
                self.generation = self.generation.saturating_add(1);
                self.sequence = self.sequence.saturating_add(1);
                let slot = self.slot_mut(kind);
                slot.mode = mode;
                slot.state = State::Running;
                slot.phase = matches!(mode, Mode::Pomodoro(_)).then_some(PomodoroPhase::Focus);
                slot.completed_focus_count = 0;
                slot.elapsed_ms = 0;
                slot.run_started_mono_ms = Some(mono_ms);
                slot.anchor_unix_ms = Some(unix_ms);
                let snapshot = self.snapshot(mono_ms, unix_ms);
                events.push((EventKind::Started, snapshot.clone()));
                Ok((events, snapshot))
            }
            Action::SetMode { mode } => {
                mode.validate()
                    .map_err(|reason| (ErrorCode::TimerInvalid, reason))?;
                let kind = mode.kind();
                let switched = self.active != kind;
                self.active = kind;
                self.generation = self.generation.saturating_add(1);
                self.sequence = self.sequence.saturating_add(1);
                let slot = self.slot_mut(kind);
                // 若目标槽位正在运行或暂停：
                // - 跨模式切回它时，绝对保留其运行/暂停状态与进度，不停止不重置；
                // - 同模式下显式改配置（例如右键选倒计时新预设），仅在参数变化时更新并复位该槽位。
                let preserve_active_task = matches!(slot.state, State::Running | State::Paused)
                    && (switched || slot.mode == mode);
                if !preserve_active_task {
                    slot.mode = mode;
                    slot.state = State::Idle;
                    slot.phase = matches!(mode, Mode::Pomodoro(_)).then_some(PomodoroPhase::Focus);
                    slot.completed_focus_count = 0;
                    slot.elapsed_ms = 0;
                    slot.run_started_mono_ms = None;
                    slot.anchor_unix_ms = None;
                }
                let snapshot = self.snapshot(mono_ms, unix_ms);
                events.push((EventKind::ModeChanged, snapshot.clone()));
                Ok((events, snapshot))
            }
            Action::Pause => {
                let active = self.active;
                let slot = self.slot_mut(active);
                if slot.state != State::Running {
                    return Err((ErrorCode::TimerConflict, "Timer is not running"));
                }
                slot.elapsed_ms = slot.live_elapsed_ms(mono_ms);
                slot.state = State::Paused;
                slot.run_started_mono_ms = None;
                slot.anchor_unix_ms = None;
                self.sequence = self.sequence.saturating_add(1);
                let snapshot = self.snapshot(mono_ms, unix_ms);
                events.push((EventKind::Paused, snapshot.clone()));
                Ok((events, snapshot))
            }
            Action::Resume => {
                let active = self.active;
                let slot_state = self.slot(active).state;
                match slot_state {
                    State::Paused => {
                        let slot = self.slot_mut(active);
                        slot.state = State::Running;
                        slot.run_started_mono_ms = Some(mono_ms);
                        slot.anchor_unix_ms = Some(unix_ms);
                        let should_complete = slot
                            .target_ms()
                            .is_some_and(|target| target <= slot.elapsed_ms);
                        self.sequence = self.sequence.saturating_add(1);
                        let snapshot = self.snapshot(mono_ms, unix_ms);
                        events.push((EventKind::Resumed, snapshot));
                        if should_complete {
                            events.extend(self.advance_to(mono_ms, unix_ms));
                        }
                        let final_snapshot = self.snapshot(mono_ms, unix_ms);
                        Ok((events, final_snapshot))
                    }
                    State::Completed => {
                        let Mode::Pomodoro(cfg) = self.slot(active).mode else {
                            return Err((
                                ErrorCode::TimerConflict,
                                "Completed timer can only resume in pomodoro mode",
                            ));
                        };
                        let slot = self.slot_mut(active);
                        let finished = slot.phase.unwrap_or(PomodoroPhase::Focus);
                        slot.phase = Some(next_phase_after_completion(
                            finished,
                            slot.completed_focus_count,
                            cfg.long_break_every,
                        ));
                        slot.elapsed_ms = 0;
                        slot.state = State::Running;
                        slot.run_started_mono_ms = Some(mono_ms);
                        slot.anchor_unix_ms = Some(unix_ms);
                        self.sequence = self.sequence.saturating_add(1);
                        let snapshot = self.snapshot(mono_ms, unix_ms);
                        events.push((EventKind::Resumed, snapshot.clone()));
                        Ok((events, snapshot))
                    }
                    State::Idle
                        if matches!(self.slot(active).mode, Mode::Pomodoro(_))
                            && self.slot(active).phase.is_some() =>
                    {
                        let slot = self.slot_mut(active);
                        slot.state = State::Running;
                        slot.run_started_mono_ms = Some(mono_ms);
                        slot.anchor_unix_ms = Some(unix_ms);
                        self.sequence = self.sequence.saturating_add(1);
                        let snapshot = self.snapshot(mono_ms, unix_ms);
                        events.push((EventKind::Resumed, snapshot.clone()));
                        Ok((events, snapshot))
                    }
                    State::Idle | State::Running => {
                        Err((ErrorCode::TimerConflict, "Timer cannot be resumed"))
                    }
                }
            }
            Action::Reset => {
                let active = self.active;
                self.generation = self.generation.saturating_add(1);
                self.sequence = self.sequence.saturating_add(1);
                let slot = self.slot_mut(active);
                slot.state = State::Idle;
                slot.phase = matches!(slot.mode, Mode::Pomodoro(_)).then_some(PomodoroPhase::Focus);
                slot.completed_focus_count = 0;
                slot.elapsed_ms = 0;
                slot.run_started_mono_ms = None;
                slot.anchor_unix_ms = None;
                let snapshot = self.snapshot(mono_ms, unix_ms);
                events.push((EventKind::Reset, snapshot.clone()));
                Ok((events, snapshot))
            }
            Action::SkipPhase => {
                let active = self.active;
                let Mode::Pomodoro(cfg) = self.slot(active).mode else {
                    return Err((
                        ErrorCode::TimerInvalid,
                        "SkipPhase is only valid in pomodoro mode",
                    ));
                };
                let slot = self.slot_mut(active);
                let current = slot.phase.unwrap_or(PomodoroPhase::Focus);
                let next_phase = if slot.state == State::Completed {
                    next_phase_after_completion(
                        current,
                        slot.completed_focus_count,
                        cfg.long_break_every,
                    )
                } else {
                    match current {
                        PomodoroPhase::Focus => PomodoroPhase::ShortBreak,
                        PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => {
                            PomodoroPhase::Focus
                        }
                    }
                };
                let was_running = slot.state == State::Running;
                slot.phase = Some(next_phase);
                slot.elapsed_ms = 0;
                if was_running {
                    slot.state = State::Running;
                    slot.run_started_mono_ms = Some(mono_ms);
                    slot.anchor_unix_ms = Some(unix_ms);
                } else {
                    slot.state = State::Idle;
                    slot.run_started_mono_ms = None;
                    slot.anchor_unix_ms = None;
                }
                self.generation = self.generation.saturating_add(1);
                self.sequence = self.sequence.saturating_add(1);
                let snapshot = self.snapshot(mono_ms, unix_ms);
                events.push((EventKind::PhaseSkipped, snapshot.clone()));
                Ok((events, snapshot))
            }
            Action::AdjustDuration { delta_ms } => {
                let active = self.active;
                if matches!(self.slot(active).mode, Mode::Stopwatch) {
                    return Err((
                        ErrorCode::TimerInvalid,
                        "Stopwatch does not have a target duration",
                    ));
                }
                let slot = self.slot_mut(active);
                if slot.state == State::Running {
                    slot.elapsed_ms = slot.live_elapsed_ms(mono_ms);
                    slot.run_started_mono_ms = Some(mono_ms);
                    slot.anchor_unix_ms = Some(unix_ms);
                }
                let new_target = match &mut slot.mode {
                    Mode::Countdown { duration_ms } => {
                        *duration_ms = adjust_ms(*duration_ms, delta_ms);
                        *duration_ms
                    }
                    Mode::Pomodoro(cfg) => {
                        let phase = slot.phase.unwrap_or(PomodoroPhase::Focus);
                        let field = match phase {
                            PomodoroPhase::Focus => &mut cfg.focus_ms,
                            PomodoroPhase::ShortBreak => &mut cfg.short_break_ms,
                            PomodoroPhase::LongBreak => &mut cfg.long_break_ms,
                        };
                        *field = adjust_ms(*field, delta_ms);
                        *field
                    }
                    Mode::Stopwatch => unreachable!(),
                };
                if slot.state != State::Running {
                    slot.elapsed_ms = slot.elapsed_ms.min(new_target);
                }
                let should_complete = slot.state == State::Running && new_target <= slot.elapsed_ms;
                self.sequence = self.sequence.saturating_add(1);
                let adjusted_snapshot = self.snapshot(mono_ms, unix_ms);
                events.push((EventKind::DurationAdjusted, adjusted_snapshot));
                if should_complete {
                    events.extend(self.advance_to(mono_ms, unix_ms));
                }
                let final_snapshot = self.snapshot(mono_ms, unix_ms);
                Ok((events, final_snapshot))
            }
        }
    }
}

fn next_phase_after_completion(
    finished: PomodoroPhase,
    completed_focus_count: u32,
    long_break_every: u8,
) -> PomodoroPhase {
    match finished {
        PomodoroPhase::Focus => {
            let interval = u32::from(long_break_every.max(1));
            if completed_focus_count > 0 && completed_focus_count.is_multiple_of(interval) {
                PomodoroPhase::LongBreak
            } else {
                PomodoroPhase::ShortBreak
            }
        }
        PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => PomodoroPhase::Focus,
    }
}

fn adjust_ms(current: u64, delta_ms: i64) -> u64 {
    let next = if delta_ms >= 0 {
        current.saturating_add(delta_ms as u64)
    } else {
        current.saturating_sub(delta_ms.unsigned_abs())
    };
    next.clamp(MIN_DURATION_MS, MAX_DURATION_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_lifecycle_pause_resume_and_zero_polling_deadlines() {
        let mut engine = Engine::new();
        assert_eq!(engine.snapshot(0, 1_000), Snapshot::default());
        assert_eq!(engine.next_deadline_mono_ms(), None);

        let (kind, snap) = engine
            .apply(
                Action::Start {
                    mode: Mode::Countdown {
                        duration_ms: 10_000,
                    },
                },
                None,
                1_000,
                100_000,
            )
            .unwrap();
        assert_eq!(kind, EventKind::Started);
        assert_eq!(snap.state, State::Running);
        assert_eq!(snap.generation, 1);
        assert_eq!(snap.remaining_ms, Some(10_000));
        assert_eq!(snap.anchor_unix_ms, Some(100_000));
        assert_eq!(engine.next_deadline_mono_ms(), Some(11_000));

        // 4 秒后暂停
        let (kind, snap) = engine
            .apply(Action::Pause, Some(1), 5_000, 104_000)
            .unwrap();
        assert_eq!(kind, EventKind::Paused);
        assert_eq!(snap.state, State::Paused);
        assert_eq!(snap.elapsed_ms, 4_000);
        assert_eq!(snap.remaining_ms, Some(6_000));
        assert_eq!(snap.anchor_unix_ms, None);
        assert_eq!(engine.next_deadline_mono_ms(), None);

        // 停顿 10 秒后恢复
        let (kind, snap) = engine
            .apply(Action::Resume, Some(1), 15_000, 114_000)
            .unwrap();
        assert_eq!(kind, EventKind::Resumed);
        assert_eq!(snap.state, State::Running);
        assert_eq!(snap.elapsed_ms, 4_000);
        assert_eq!(snap.remaining_ms, Some(6_000));
        assert_eq!(engine.next_deadline_mono_ms(), Some(21_000));

        // 到点结算
        assert!(engine.advance_to(20_999, 119_999).is_empty());
        let events = engine.advance_to(21_000, 120_000);
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].0,
            EventKind::Completed {
                phase: None,
                completed_focus_count: 0,
            }
        );
        assert_eq!(events[0].1.state, State::Completed);
        assert_eq!(events[0].1.remaining_ms, Some(0));
        assert_eq!(events[0].1.anchor_unix_ms, None);
        assert_eq!(engine.next_deadline_mono_ms(), None);

        // 倒计时完成后不可 Resume
        assert_eq!(
            engine
                .apply(Action::Resume, None, 22_000, 121_000)
                .unwrap_err()
                .0,
            ErrorCode::TimerConflict
        );
    }

    #[test]
    fn stopwatch_never_schedules_deadlines_and_rejects_duration_adjust() {
        let mut engine = Engine::new();
        let (_, snap) = engine
            .apply(
                Action::Start {
                    mode: Mode::Stopwatch,
                },
                None,
                100,
                50_000,
            )
            .unwrap();
        assert_eq!(snap.state, State::Running);
        assert_eq!(snap.target_ms, None);
        assert_eq!(snap.remaining_ms, None);
        assert_eq!(engine.next_deadline_mono_ms(), None);

        let mid = engine.snapshot(3_600, 53_500);
        assert_eq!(mid.elapsed_ms, 3_500);
        assert_eq!(mid.interpolate(55_000), (5_000, None));

        assert_eq!(
            engine
                .apply(
                    Action::AdjustDuration { delta_ms: 5_000 },
                    None,
                    3_600,
                    53_500
                )
                .unwrap_err()
                .0,
            ErrorCode::TimerInvalid
        );
        assert_eq!(
            engine
                .apply(Action::SkipPhase, None, 3_600, 53_500)
                .unwrap_err()
                .0,
            ErrorCode::TimerInvalid
        );
    }

    #[test]
    fn pomodoro_manual_advance_cycles_short_and_long_breaks() {
        let cfg = PomodoroConfig {
            focus_ms: 2_000,
            short_break_ms: 1_000,
            long_break_ms: 3_000,
            long_break_every: 2,
            auto_advance: false,
        };
        let mut engine = Engine::new();
        engine
            .apply(
                Action::Start {
                    mode: Mode::Pomodoro(cfg),
                },
                None,
                0,
                10_000,
            )
            .unwrap();

        // Focus #1 完成，停在 Completed
        let events = engine.advance_to(2_000, 12_000);
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].0,
            EventKind::Completed {
                phase: Some(PomodoroPhase::Focus),
                completed_focus_count: 1,
            }
        );
        assert_eq!(events[0].1.state, State::Completed);
        assert_eq!(events[0].1.phase, Some(PomodoroPhase::Focus));
        assert_eq!(engine.next_deadline_mono_ms(), None);

        // Resume 进入 ShortBreak
        let (_, snap) = engine.apply(Action::Resume, None, 3_000, 13_000).unwrap();
        assert_eq!(snap.state, State::Running);
        assert_eq!(snap.phase, Some(PomodoroPhase::ShortBreak));
        assert_eq!(snap.target_ms, Some(1_000));
        assert_eq!(engine.next_deadline_mono_ms(), Some(4_000));

        // ShortBreak 完成 -> Resume 进入 Focus #2
        let events = engine.advance_to(4_000, 14_000);
        assert_eq!(
            events[0].0,
            EventKind::Completed {
                phase: Some(PomodoroPhase::ShortBreak),
                completed_focus_count: 1,
            }
        );
        let (_, snap) = engine.apply(Action::Resume, None, 4_500, 14_500).unwrap();
        assert_eq!(snap.phase, Some(PomodoroPhase::Focus));

        // Focus #2 完成 -> completed_focus_count == 2 -> Resume 进入 LongBreak
        let events = engine.advance_to(6_500, 16_500);
        assert_eq!(
            events[0].0,
            EventKind::Completed {
                phase: Some(PomodoroPhase::Focus),
                completed_focus_count: 2,
            }
        );
        let (_, snap) = engine.apply(Action::Resume, None, 7_000, 17_000).unwrap();
        assert_eq!(snap.phase, Some(PomodoroPhase::LongBreak));
        assert_eq!(snap.target_ms, Some(3_000));
    }

    #[test]
    fn pomodoro_auto_advance_and_sleep_wakeup_across_multiple_phases() {
        let cfg = PomodoroConfig {
            focus_ms: 2_000,
            short_break_ms: 1_000,
            long_break_ms: 3_000,
            long_break_every: 2,
            auto_advance: true,
        };
        let mut engine = Engine::new();
        engine
            .apply(
                Action::Start {
                    mode: Mode::Pomodoro(cfg),
                },
                None,
                0,
                1_000,
            )
            .unwrap();

        // 休眠跨越 Focus#1(2s) + ShortBreak(1s) + Focus#2(2s) + 500ms 进入 LongBreak
        let events = engine.advance_to(5_500, 6_500);
        assert_eq!(events.len(), 3);
        assert_eq!(
            events[0].0,
            EventKind::Completed {
                phase: Some(PomodoroPhase::Focus),
                completed_focus_count: 1,
            }
        );
        assert_eq!(events[0].1.phase, Some(PomodoroPhase::ShortBreak));
        assert_eq!(events[0].1.state, State::Running);

        assert_eq!(
            events[1].0,
            EventKind::Completed {
                phase: Some(PomodoroPhase::ShortBreak),
                completed_focus_count: 1,
            }
        );
        assert_eq!(events[1].1.phase, Some(PomodoroPhase::Focus));

        assert_eq!(
            events[2].0,
            EventKind::Completed {
                phase: Some(PomodoroPhase::Focus),
                completed_focus_count: 2,
            }
        );
        assert_eq!(events[2].1.phase, Some(PomodoroPhase::LongBreak));

        let snap = engine.snapshot(5_500, 6_500);
        assert_eq!(snap.state, State::Running);
        assert_eq!(snap.phase, Some(PomodoroPhase::LongBreak));
        assert_eq!(snap.elapsed_ms, 500);
        assert_eq!(snap.remaining_ms, Some(2_500));
        assert_eq!(engine.next_deadline_mono_ms(), Some(8_000));
    }

    #[test]
    fn adjust_duration_clamps_and_triggers_immediate_completion_when_shrunk() {
        let mut engine = Engine::new();
        engine
            .apply(
                Action::Start {
                    mode: Mode::Countdown {
                        duration_ms: 10_000,
                    },
                },
                None,
                0,
                1_000,
            )
            .unwrap();

        // 已过 6 秒，缩短 5 秒 -> 新目标 5 秒 <= 已过 6 秒，立即触发完成
        let (events, final_snap) = engine
            .apply_with_events(
                Action::AdjustDuration { delta_ms: -5_000 },
                Some(1),
                6_000,
                7_000,
            )
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, EventKind::DurationAdjusted);
        assert_eq!(
            events[1].0,
            EventKind::Completed {
                phase: None,
                completed_focus_count: 0,
            }
        );
        assert_eq!(final_snap.state, State::Completed);
        assert_eq!(final_snap.target_ms, Some(5_000));
        assert_eq!(final_snap.remaining_ms, Some(0));

        // 极限负值钳位到 MIN_DURATION_MS，极限正值钳位到 MAX_DURATION_MS
        let (_, min_snap) = engine
            .apply(
                Action::AdjustDuration { delta_ms: i64::MIN },
                None,
                7_000,
                8_000,
            )
            .unwrap();
        assert_eq!(min_snap.target_ms, Some(MIN_DURATION_MS));
        let (_, max_snap) = engine
            .apply(
                Action::AdjustDuration { delta_ms: i64::MAX },
                None,
                7_000,
                8_000,
            )
            .unwrap();
        assert_eq!(max_snap.target_ms, Some(MAX_DURATION_MS));
    }

    #[test]
    fn skip_phase_reset_and_generation_conflict_behave_deterministically() {
        let cfg = PomodoroConfig {
            focus_ms: 5_000,
            short_break_ms: 2_000,
            long_break_ms: 4_000,
            long_break_every: 2,
            auto_advance: false,
        };
        let mut engine = Engine::new();
        engine
            .apply(
                Action::Start {
                    mode: Mode::Pomodoro(cfg),
                },
                None,
                0,
                1_000,
            )
            .unwrap();
        assert_eq!(engine.generation(), 1);

        // 过期 generation 被拒绝
        assert_eq!(
            engine
                .apply(Action::Pause, Some(99), 1_000, 2_000)
                .unwrap_err()
                .0,
            ErrorCode::TimerConflict
        );

        // 跳过运行中的 Focus：不增加完成次数，进入 ShortBreak 并保持 Running
        let (kind, snap) = engine
            .apply(Action::SkipPhase, Some(1), 1_000, 2_000)
            .unwrap();
        assert_eq!(kind, EventKind::PhaseSkipped);
        assert_eq!(snap.generation, 2);
        assert_eq!(snap.phase, Some(PomodoroPhase::ShortBreak));
        assert_eq!(snap.state, State::Running);
        assert_eq!(snap.completed_focus_count, 0);

        // 暂停后 SkipPhase：停在新阶段 Idle
        engine.apply(Action::Pause, Some(2), 1_500, 2_500).unwrap();
        let (_, snap) = engine
            .apply(Action::SkipPhase, Some(2), 1_500, 2_500)
            .unwrap();
        assert_eq!(snap.generation, 3);
        assert_eq!(snap.phase, Some(PomodoroPhase::Focus));
        assert_eq!(snap.state, State::Idle);

        // Reset 递增 generation 并保留模式
        let (kind, snap) = engine.apply(Action::Reset, Some(3), 2_000, 3_000).unwrap();
        assert_eq!(kind, EventKind::Reset);
        assert_eq!(snap.generation, 4);
        assert_eq!(snap.mode, Mode::Pomodoro(cfg));
        assert_eq!(snap.state, State::Idle);
        assert_eq!(snap.phase, Some(PomodoroPhase::Focus));
    }

    #[test]
    fn pomodoro_non_running_skip_phase_can_resume_next_phase() {
        let cfg = PomodoroConfig {
            focus_ms: 5_000,
            short_break_ms: 2_000,
            long_break_ms: 4_000,
            long_break_every: 2,
            auto_advance: false,
        };
        let mut engine = Engine::new();
        engine
            .apply(
                Action::Start {
                    mode: Mode::Pomodoro(cfg),
                },
                None,
                0,
                10_000,
            )
            .unwrap();

        // Paused -> SkipPhase -> Resume
        engine.apply(Action::Pause, Some(1), 1_000, 11_000).unwrap();
        let (kind, skipped) = engine
            .apply(Action::SkipPhase, Some(1), 1_500, 11_500)
            .unwrap();
        assert_eq!(kind, EventKind::PhaseSkipped);
        assert_eq!(skipped.state, State::Idle);
        assert_eq!(skipped.phase, Some(PomodoroPhase::ShortBreak));
        assert_eq!(skipped.elapsed_ms, 0);
        assert_eq!(skipped.generation, 2);

        let (kind, resumed) = engine
            .apply(Action::Resume, Some(2), 2_000, 12_000)
            .unwrap();
        assert_eq!(kind, EventKind::Resumed);
        assert_eq!(resumed.state, State::Running);
        assert_eq!(resumed.phase, Some(PomodoroPhase::ShortBreak));
        assert_eq!(resumed.elapsed_ms, 0);
        assert_eq!(resumed.anchor_unix_ms, Some(12_000));
        assert_eq!(engine.next_deadline_mono_ms(), Some(4_000));

        // Completed -> SkipPhase -> Resume
        let completed = engine.advance_to(4_000, 14_000);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].1.state, State::Completed);
        assert_eq!(completed[0].1.phase, Some(PomodoroPhase::ShortBreak));

        let (kind, skipped) = engine
            .apply(Action::SkipPhase, Some(2), 4_500, 14_500)
            .unwrap();
        assert_eq!(kind, EventKind::PhaseSkipped);
        assert_eq!(skipped.state, State::Idle);
        assert_eq!(skipped.phase, Some(PomodoroPhase::Focus));
        assert_eq!(skipped.elapsed_ms, 0);
        assert_eq!(skipped.generation, 3);

        let (kind, resumed) = engine
            .apply(Action::Resume, Some(3), 5_000, 15_000)
            .unwrap();
        assert_eq!(kind, EventKind::Resumed);
        assert_eq!(resumed.state, State::Running);
        assert_eq!(resumed.phase, Some(PomodoroPhase::Focus));
        assert_eq!(resumed.elapsed_ms, 0);
        assert_eq!(resumed.anchor_unix_ms, Some(15_000));
        assert_eq!(engine.next_deadline_mono_ms(), Some(10_000));
    }

    #[test]
    fn set_mode_resets_to_idle_across_all_states_without_auto_ticking_until_started() {
        let pomo = PomodoroConfig {
            focus_ms: 3_000,
            short_break_ms: 1_000,
            long_break_ms: 2_000,
            long_break_every: 2,
            auto_advance: false,
        };
        let mut engine = Engine::new();

        // 1) Idle -> SetMode(Pomodoro)：进入 Idle 就绪态，不自动走表、无到期计划。
        let (kind, snap) = engine
            .apply(
                Action::SetMode {
                    mode: Mode::Pomodoro(pomo),
                },
                Some(0),
                1_000,
                10_000,
            )
            .unwrap();
        assert_eq!(kind, EventKind::ModeChanged);
        assert_eq!(snap.generation, 1);
        assert_eq!(snap.mode, Mode::Pomodoro(pomo));
        assert_eq!(snap.state, State::Idle);
        assert_eq!(snap.phase, Some(PomodoroPhase::Focus));
        assert_eq!(snap.completed_focus_count, 0);
        assert_eq!(snap.elapsed_ms, 0);
        assert_eq!(snap.target_ms, Some(3_000));
        assert_eq!(snap.remaining_ms, Some(3_000));
        assert_eq!(snap.anchor_unix_ms, None);
        assert_eq!(engine.next_deadline_mono_ms(), None);
        assert!(engine.advance_to(10_000, 19_000).is_empty());
        assert_eq!(engine.snapshot(10_000, 19_000).elapsed_ms, 0);

        // 显式 Start 后正常运行并累计完成次数，再从 Running 切换至 Stopwatch。
        engine
            .apply(
                Action::Start {
                    mode: Mode::Pomodoro(pomo),
                },
                Some(1),
                10_000,
                19_000,
            )
            .unwrap();
        let completed = engine.advance_to(13_000, 22_000);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].1.completed_focus_count, 1);
        engine
            .apply(Action::Resume, Some(2), 13_100, 22_100)
            .unwrap();
        assert_eq!(engine.state(), State::Running);

        // 2) Running -> SetMode(Stopwatch)：新切换的秒表为 Idle 且不自动走表，
        //    但原番茄钟后台继续运行并在 t=14100 到期，互不打断！
        let (kind, snap) = engine
            .apply(
                Action::SetMode {
                    mode: Mode::Stopwatch,
                },
                Some(2),
                13_500,
                22_500,
            )
            .unwrap();
        assert_eq!(kind, EventKind::ModeChanged);
        assert_eq!(snap.generation, 3);
        assert_eq!(snap.mode, Mode::Stopwatch);
        assert_eq!(snap.state, State::Idle);
        assert_eq!(snap.phase, None);
        assert_eq!(snap.completed_focus_count, 0);
        assert_eq!(snap.elapsed_ms, 0);
        assert_eq!(snap.target_ms, None);
        assert_eq!(snap.remaining_ms, None);
        assert_eq!(snap.anchor_unix_ms, None);
        assert_eq!(snap.slots.pomodoro.state, State::Running);
        assert_eq!(engine.next_deadline_mono_ms(), Some(14_100));
        let bg_events = engine.advance_to(25_000, 34_000);
        assert_eq!(bg_events.len(), 1);
        assert_eq!(
            bg_events[0].0,
            EventKind::Completed {
                phase: Some(PomodoroPhase::ShortBreak),
                completed_focus_count: 1,
            }
        );
        assert_eq!(engine.snapshot(25_000, 34_000).elapsed_ms, 0);

        // 3) Paused -> SetMode(Countdown)：从暂停态切换倒计时并重置为 Idle。
        engine
            .apply(
                Action::Start {
                    mode: Mode::Stopwatch,
                },
                Some(3),
                25_000,
                34_000,
            )
            .unwrap();
        engine
            .apply(Action::Pause, Some(4), 28_000, 37_000)
            .unwrap();
        assert_eq!(engine.state(), State::Paused);

        let countdown = Mode::Countdown { duration_ms: 4_000 };
        let (kind, snap) = engine
            .apply(Action::SetMode { mode: countdown }, Some(4), 29_000, 38_000)
            .unwrap();
        assert_eq!(kind, EventKind::ModeChanged);
        assert_eq!(snap.generation, 5);
        assert_eq!(snap.mode, countdown);
        assert_eq!(snap.state, State::Idle);
        assert_eq!(snap.phase, None);
        assert_eq!(snap.elapsed_ms, 0);
        assert_eq!(snap.target_ms, Some(4_000));
        assert_eq!(snap.remaining_ms, Some(4_000));
        assert_eq!(engine.next_deadline_mono_ms(), None);
        assert!(engine.advance_to(40_000, 49_000).is_empty());
        assert_eq!(engine.snapshot(40_000, 49_000).elapsed_ms, 0);

        // 显式 Start 后按预期运行并到期产出 Completed。
        engine
            .apply(Action::Start { mode: countdown }, Some(5), 40_000, 49_000)
            .unwrap();
        assert_eq!(engine.next_deadline_mono_ms(), Some(44_000));
        let done = engine.advance_to(44_000, 53_000);
        assert_eq!(done.len(), 1);
        assert_eq!(
            done[0].0,
            EventKind::Completed {
                phase: None,
                completed_focus_count: 0,
            }
        );
        assert_eq!(engine.state(), State::Completed);

        // 4) Completed -> SetMode(Pomodoro)：从完成态切换回番茄钟 Idle，推进时间不触发事件。
        let (kind, snap) = engine
            .apply(
                Action::SetMode {
                    mode: Mode::Pomodoro(pomo),
                },
                Some(6),
                45_000,
                54_000,
            )
            .unwrap();
        assert_eq!(kind, EventKind::ModeChanged);
        assert_eq!(snap.generation, 7);
        assert_eq!(snap.state, State::Idle);
        assert_eq!(snap.phase, Some(PomodoroPhase::Focus));
        assert_eq!(snap.elapsed_ms, 0);
        assert_eq!(engine.next_deadline_mono_ms(), None);
        assert!(engine.advance_to(60_000, 69_000).is_empty());
        assert_eq!(engine.snapshot(60_000, 69_000).elapsed_ms, 0);

        // 5) 切模式前若已越过原到期时刻：先补发历史 Completed，最终快照仍为 Idle 且无到期计划。
        engine
            .apply(Action::Start { mode: countdown }, Some(7), 60_000, 69_000)
            .unwrap();
        let (events, final_snap) = engine
            .apply_with_events(
                Action::SetMode {
                    mode: Mode::Stopwatch,
                },
                Some(8),
                65_000,
                74_000,
            )
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0].0,
            EventKind::Completed {
                phase: None,
                completed_focus_count: 0,
            }
        );
        assert_eq!(events[1].0, EventKind::ModeChanged);
        // 秒表槽位在步骤 3 停在 Paused (3_000ms)，切回时完整保留暂停进度而不被打断重置
        assert_eq!(final_snap.state, State::Paused);
        assert_eq!(final_snap.mode, Mode::Stopwatch);
        assert_eq!(final_snap.elapsed_ms, 3_000);
        assert_eq!(engine.next_deadline_mono_ms(), None);
    }

    #[test]
    fn set_mode_rejects_invalid_mode_and_stale_generation_without_mutating_state() {
        let mut engine = Engine::new();
        let initial_mode = Mode::Countdown {
            duration_ms: 10_000,
        };
        engine
            .apply(Action::Start { mode: initial_mode }, None, 1_000, 11_000)
            .unwrap();
        let before_snap = engine.snapshot(2_000, 12_000);
        let before_deadline = engine.next_deadline_mono_ms();

        for invalid in [
            Mode::Countdown { duration_ms: 0 },
            Mode::Pomodoro(PomodoroConfig {
                focus_ms: 0,
                ..Default::default()
            }),
        ] {
            let err = engine
                .apply(Action::SetMode { mode: invalid }, Some(1), 2_000, 12_000)
                .unwrap_err();
            assert_eq!(err.0, ErrorCode::TimerInvalid);
            assert_eq!(engine.snapshot(2_000, 12_000), before_snap);
            assert_eq!(engine.next_deadline_mono_ms(), before_deadline);
        }

        let err = engine
            .apply(
                Action::SetMode {
                    mode: Mode::Stopwatch,
                },
                Some(99),
                2_000,
                12_000,
            )
            .unwrap_err();
        assert_eq!(err.0, ErrorCode::TimerConflict);
        assert_eq!(engine.snapshot(2_000, 12_000), before_snap);
        assert_eq!(engine.next_deadline_mono_ms(), before_deadline);
    }

    #[test]
    fn three_modes_run_in_parallel_without_interrupting_each_other() {
        let mut engine = Engine::new();
        let pomo_cfg = PomodoroConfig {
            focus_ms: 8_000,
            short_break_ms: 3_000,
            long_break_ms: 5_000,
            long_break_every: 2,
            auto_advance: false,
        };

        // 1. t=0 启动 5s 倒计时
        let (_, snap) = engine
            .apply(
                Action::Start {
                    mode: Mode::Countdown { duration_ms: 5_000 },
                },
                None,
                0,
                100_000,
            )
            .unwrap();
        assert_eq!(snap.active_kind, ModeKind::Countdown);
        assert_eq!(engine.next_deadline_mono_ms(), Some(5_000));

        // 2. t=1000 切到秒表并启动，倒计时必须继续运行
        let (_, snap) = engine
            .apply(
                Action::Start {
                    mode: Mode::Stopwatch,
                },
                None,
                1_000,
                101_000,
            )
            .unwrap();
        assert_eq!(snap.active_kind, ModeKind::Stopwatch);
        assert_eq!(snap.state, State::Running);
        assert_eq!(snap.slots.countdown.state, State::Running);
        assert_eq!(snap.slots.countdown.remaining_ms, Some(4_000));
        assert!(snap.has_other_running());
        assert_eq!(snap.other_running_kinds(), vec![ModeKind::Countdown]);
        assert_eq!(engine.next_deadline_mono_ms(), Some(5_000));

        // 3. t=2000 切到番茄钟并启动（8s，截止 t=10000），倒计时与秒表同时运行
        let (_, snap) = engine
            .apply(
                Action::Start {
                    mode: Mode::Pomodoro(pomo_cfg),
                },
                None,
                2_000,
                102_000,
            )
            .unwrap();
        assert_eq!(snap.active_kind, ModeKind::Pomodoro);
        assert_eq!(snap.state, State::Running);
        assert_eq!(snap.slots.countdown.state, State::Running);
        assert_eq!(snap.slots.stopwatch.state, State::Running);
        assert_eq!(snap.slots.stopwatch.elapsed_ms, 1_000);
        assert_eq!(
            snap.other_running_kinds(),
            vec![ModeKind::Countdown, ModeKind::Stopwatch]
        );
        // 最早截止时刻仍然是倒计时的 t=5000
        assert_eq!(engine.next_deadline_mono_ms(), Some(5_000));

        // 4. t=3000 暂停当前番茄钟，绝不影响倒计时与秒表
        let (_, snap) = engine.apply(Action::Pause, None, 3_000, 103_000).unwrap();
        assert_eq!(snap.state, State::Paused);
        assert_eq!(snap.slots.countdown.state, State::Running);
        assert_eq!(snap.slots.stopwatch.state, State::Running);

        // 5. t=3500 用 SetMode 切回倒计时，保留其运行进度；再切回番茄钟，保留其暂停状态
        let (_, snap) = engine
            .apply(
                Action::SetMode {
                    mode: Mode::Countdown {
                        duration_ms: 25 * 60 * 1_000,
                    },
                },
                None,
                3_500,
                103_500,
            )
            .unwrap();
        assert_eq!(snap.active_kind, ModeKind::Countdown);
        assert_eq!(snap.state, State::Running);
        assert_eq!(snap.remaining_ms, Some(1_500));

        let (_, snap) = engine
            .apply(
                Action::SetMode {
                    mode: Mode::Pomodoro(pomo_cfg),
                },
                None,
                3_500,
                103_500,
            )
            .unwrap();
        assert_eq!(snap.active_kind, ModeKind::Pomodoro);
        assert_eq!(snap.state, State::Paused);
        assert_eq!(snap.elapsed_ms, 1_000);

        // 6. 在番茄钟暂停视图下，t=5000 后台倒计时照常到期并触发 Completed 事件
        let events = engine.advance_to(5_000, 105_000);
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].0,
            EventKind::Completed {
                phase: None,
                completed_focus_count: 0,
            }
        );
        assert_eq!(events[0].1.slots.countdown.state, State::Completed);
        assert_eq!(events[0].1.slots.pomodoro.state, State::Paused);
        assert_eq!(events[0].1.slots.stopwatch.state, State::Running);
        assert_eq!(events[0].1.slots.stopwatch.elapsed_ms, 4_000);
        assert_eq!(engine.next_deadline_mono_ms(), None);

        // 7. 重置当前番茄钟，绝不重置正在运行的秒表
        let (_, snap) = engine.apply(Action::Reset, None, 6_000, 106_000).unwrap();
        assert_eq!(snap.state, State::Idle);
        assert_eq!(snap.slots.stopwatch.state, State::Running);
        assert_eq!(snap.slots.stopwatch.elapsed_ms, 5_000);
    }
}
