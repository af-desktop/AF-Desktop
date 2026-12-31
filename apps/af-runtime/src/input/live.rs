//! 将消息线程的鼠标包交给共享策略，执行前复核实际宿主命中。

use af_contract::input::{
    Bindings, Button, DeviceHotkey, Diagnostic, Event, Hit, Input, Intent, Modifiers, Point,
};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::{
    GetPhysicalCursorPos, GetSystemMetrics, RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP,
    RI_MOUSE_RIGHT_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_UP, RI_MOUSE_WHEEL, SM_CXDRAG, SM_CYDRAG,
};

use super::{
    Router,
    presses::Presses,
    raw::{Packet, Service as Raw, WheelSource, Worker},
};
use crate::taskbar::live::{Registry, tick_ms};

const MAX_EVENT_AGE_MS: u32 = 750;

/// 托盘悬停滚轮跨源（RawInput / HoverHook）1:1 对称去重器。
struct TrayWheelDeduplicator {
    entries: Vec<(WheelSource, i16, u32)>,
}

impl TrayWheelDeduplicator {
    const CAPACITY: usize = 16;
    const WINDOW_MS: i32 = 50;

    fn new() -> Self {
        Self {
            entries: Vec::with_capacity(Self::CAPACITY),
        }
    }

    fn accept(&mut self, source: WheelSource, delta: i16, time: u32) -> bool {
        if delta == 0 {
            return false;
        }
        let mut idx = self.entries.len();
        while idx > 0 {
            idx -= 1;
            let elapsed = time.wrapping_sub(self.entries[idx].2) as i32;
            if !(-Self::WINDOW_MS..=Self::WINDOW_MS).contains(&elapsed) {
                self.entries.remove(idx);
            }
        }
        if let Some(pos) = self
            .entries
            .iter()
            .position(|&(entry_source, entry_delta, _)| {
                entry_source != source && entry_delta == delta
            })
        {
            self.entries.remove(pos);
            return false;
        }
        if self.entries.len() >= Self::CAPACITY {
            self.entries.remove(0);
        }
        self.entries.push((source, delta, time));
        true
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

pub(crate) struct Service {
    raw: Raw,
    worker: Option<(u64, Worker)>,
    router: Router,
    wheel_dedup: TrayWheelDeduplicator,
    left: Option<Press>,
    right: Option<Press>,
    dropped: u64,
    hotkeys: Vec<DeviceHotkey>,
    active_config: (bool, Vec<DeviceHotkey>),
}

#[derive(Clone, Copy)]
struct Press {
    device: usize,
    tick: u32,
    point: Point,
    hit: Option<Hit>,
}

pub(crate) struct Routed {
    pub hit: Hit,
    pub intent: Intent,
    tick: u32,
}

impl Routed {
    pub fn current(&self, registry: &Registry) -> bool {
        fresh(self.tick, tick_ms()) && current_hit(registry) == Some(self.hit)
    }
}

impl Service {
    pub fn new() -> Self {
        Self {
            raw: Raw::new(),
            worker: None,
            router: Router::new(Bindings::default()),
            wheel_dedup: TrayWheelDeduplicator::new(),
            left: None,
            right: None,
            dropped: 0,
            hotkeys: Vec::new(),
            active_config: (false, Vec::new()),
        }
    }

    pub fn prepare_inspect(&self) -> (Bindings, Result<Diagnostic, Raw>) {
        let diagnostic = match &self.worker {
            Some((generation, worker)) => Ok(worker.diagnostic(*generation, false)),
            None => Err(self.raw.clone()),
        };
        (self.router.bindings, diagnostic)
    }

    pub fn active(&self) -> bool {
        self.worker.is_some()
    }

    pub fn mouse_active(&self) -> bool {
        self.active_config.0
    }

    pub fn pending(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|(_, worker)| worker.pending())
    }

    pub fn configure(&mut self, bindings: Bindings, hotkeys: &[DeviceHotkey]) -> bool {
        let changed = self.router.bindings != bindings || self.hotkeys != hotkeys;
        if changed {
            self.router.bindings = bindings;
            self.router.reset();
            self.wheel_dedup.clear();
            self.left = None;
            self.right = None;
            self.hotkeys = hotkeys.to_vec();
        }
        changed
    }

    pub fn wants_hotkeys(&self) -> bool {
        !self.hotkeys.is_empty()
    }

    pub fn hotkey_generation(&self) -> Option<u64> {
        self.worker
            .as_ref()
            .filter(|(_, worker)| {
                !self.active_config.1.is_empty()
                    && worker.diagnostic(0, false).hotkeys_registered > 0
            })
            .map(|(generation, _)| *generation)
    }

    pub async fn reconcile(&mut self, mouse: bool) {
        if self.active_config.0 != mouse || self.active_config.1 != self.hotkeys {
            self.stop().await;
        }
        if (mouse || self.wants_hotkeys())
            && self.worker.is_none()
            && let Ok((generation, worker)) = self.raw.open(mouse, self.hotkeys.clone()).await
        {
            self.router.apply(Input {
                generation,
                event: Event::Start,
            });
            self.worker = Some((generation, worker));
            self.active_config = (mouse, self.hotkeys.clone());
            self.dropped = 0;
        }
    }

    pub async fn stop(&mut self) {
        if let Some((generation, mut worker)) = self.worker.take() {
            self.router.apply(Input {
                generation,
                event: Event::Stop,
            });
            self.left = None;
            self.right = None;
            let _ = worker.stop().await;
        }
        self.wheel_dedup.clear();
        self.active_config = (false, Vec::new());
    }

    pub async fn next(&mut self) -> Option<Packet> {
        match &mut self.worker {
            Some((_, worker)) => worker.next().await,
            None => std::future::pending().await,
        }
    }

    pub fn route(&mut self, packet: Packet, registry: &Registry) -> Vec<Routed> {
        let Some((generation, worker)) = &self.worker else {
            return vec![];
        };
        let generation = *generation;
        let dropped = worker.diagnostic(generation, false).dropped_packets;
        if self.dropped != dropped {
            self.clear_press(Button::Left);
            self.clear_press(Button::Right);
            self.dropped = dropped;
        }
        let Packet::Mouse {
            flags,
            wheel,
            wheel_source,
            tick,
            cursor,
            shift,
            device,
        } = packet
        else {
            if let Packet::Removed { device } = packet {
                for button in [Button::Left, Button::Right] {
                    if self
                        .press(button)
                        .is_some_and(|press| press.device == device)
                    {
                        self.clear_press(button);
                    }
                }
            }
            return vec![];
        };
        let now = tick_ms();
        if !fresh(tick, now) {
            self.clear_press(Button::Left);
            self.clear_press(Button::Right);
            return vec![];
        }
        let hit = registry.hit(cursor);
        let current = current_hit(registry);
        let mut routed = Vec::new();
        let buttons = [
            (
                Button::Left,
                RI_MOUSE_LEFT_BUTTON_DOWN,
                RI_MOUSE_LEFT_BUTTON_UP,
            ),
            (
                Button::Right,
                RI_MOUSE_RIGHT_BUTTON_DOWN,
                RI_MOUSE_RIGHT_BUTTON_UP,
            ),
        ];
        for (button, down, _) in buttons {
            if flags & down != 0 && self.press(button).is_none() {
                *self.press(button) = Some(Press {
                    device,
                    tick,
                    point: cursor,
                    hit,
                });
                self.router.apply(Input {
                    generation,
                    event: Event::Button {
                        button,
                        down: true,
                        tick,
                    },
                });
            }
        }
        if flags & RI_MOUSE_WHEEL != 0
            && wheel != 0
            && self.wheel_dedup.accept(wheel_source, wheel, tick)
            && let Some(hit) = hit
        {
            let event = Event::Wheel {
                tick,
                at_ms: now,
                delta: i32::from(wheel),
                hit,
                current_hit: current,
                modifiers: Modifiers {
                    shift,
                    left: self.left.is_some(),
                    right: self.right.is_some(),
                },
            };
            if let Some(intent) = self.router.apply(Input { generation, event }) {
                routed.push(Routed { hit, intent, tick });
            }
        }
        for (button, _, up) in buttons {
            if flags & up == 0
                || self
                    .press(button)
                    .is_none_or(|press| press.device != device)
            {
                continue;
            }
            let press = self.press(button).take().unwrap();
            self.router.apply(Input {
                generation,
                event: Event::Button {
                    button,
                    down: false,
                    tick,
                },
            });
            if let Some(hit) =
                hit.filter(|hit| Some(*hit) == press.hit && within_drag(press.point, cursor))
            {
                let event = Event::Click {
                    button,
                    tick,
                    press_start: Some(press.tick),
                    hit,
                    current_hit: current,
                    cursor,
                    bounds: None,
                };
                if let Some(intent) = self.router.apply(Input { generation, event }) {
                    routed.push(Routed { hit, intent, tick });
                }
            }
        }
        routed
    }

    pub fn complete(&mut self, intent: Intent) {
        if let Intent::Skip { ticket, .. } = intent
            && let Some((generation, _)) = &self.worker
        {
            self.router.apply(Input {
                generation: *generation,
                event: Event::SkipCompleted { ticket },
            });
        }
    }

    fn press(&mut self, button: Button) -> &mut Option<Press> {
        match button {
            Button::Left => &mut self.left,
            Button::Right => &mut self.right,
        }
    }

    fn clear_press(&mut self, button: Button) {
        *self.press(button) = None;
        *self.router.presses(button) = Presses::default();
    }
}

fn current_hit(registry: &Registry) -> Option<Hit> {
    let mut point = POINT::default();
    // SAFETY: 输出槽在调用期间有效，返回值为屏幕物理像素。
    unsafe { GetPhysicalCursorPos(&mut point) }.ok()?;
    registry.hit(Point {
        x_px: point.x,
        y_px: point.y,
    })
}

fn within_drag(a: Point, b: Point) -> bool {
    // SAFETY: 查询当前桌面的系统拖动阈值，无借用的窗口或缓冲区。
    let (x, y) = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
    a.x_px.abs_diff(b.x_px) < x.max(1) as u32 && a.y_px.abs_diff(b.y_px) < y.max(1) as u32
}

pub(crate) fn fresh(event_tick: u32, now: u64) -> bool {
    (now as u32).wrapping_sub(event_tick) <= MAX_EVENT_AGE_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_input_drops_delayed_packets_and_accepts_a_wrapped_message_tick() {
        assert!(fresh(u32::MAX - 20, u64::from(u32::MAX) + 25));
        assert!(!fresh(1, 1000));
        assert!(!fresh(1001, 1000));
    }

    #[test]
    fn tray_wheel_dedup_cancels_cross_source_one_to_one() {
        let mut dedup = TrayWheelDeduplicator::new();
        assert!(!dedup.accept(WheelSource::RawInput, 0, 100));
        assert!(dedup.accept(WheelSource::RawInput, 120, 100));
        assert!(!dedup.accept(WheelSource::HoverHook, 120, 110));
        // 对称抵消完成后，新的同向滚轮事件应放行。
        assert!(dedup.accept(WheelSource::HoverHook, 120, 120));
        assert!(!dedup.accept(WheelSource::RawInput, 120, 125));
        // 反向 delta 不互抵。
        assert!(dedup.accept(WheelSource::RawInput, 120, 200));
        assert!(dedup.accept(WheelSource::HoverHook, -120, 205));
    }

    #[test]
    fn tray_wheel_dedup_keeps_same_source_bursts() {
        let mut dedup = TrayWheelDeduplicator::new();
        assert!(dedup.accept(WheelSource::RawInput, 120, 100));
        assert!(dedup.accept(WheelSource::RawInput, 120, 102));
        assert!(dedup.accept(WheelSource::RawInput, 120, 104));
        // 另一源到达 3 格逐一抵消，第 4 格保留放行。
        assert!(!dedup.accept(WheelSource::HoverHook, 120, 105));
        assert!(!dedup.accept(WheelSource::HoverHook, 120, 106));
        assert!(!dedup.accept(WheelSource::HoverHook, 120, 107));
        assert!(dedup.accept(WheelSource::HoverHook, 120, 108));
    }

    #[test]
    fn tray_wheel_dedup_respects_window_and_wrapping_ticks() {
        let mut dedup = TrayWheelDeduplicator::new();
        assert!(dedup.accept(WheelSource::RawInput, 120, 100));
        assert!(dedup.accept(WheelSource::HoverHook, 120, 151));
        assert!(dedup.accept(WheelSource::RawInput, -120, 200));
        assert!(!dedup.accept(WheelSource::HoverHook, -120, 250));

        // 跨 u32 回绕窗口内抵消，超窗放行。
        assert!(dedup.accept(WheelSource::RawInput, 120, u32::MAX - 10));
        assert!(!dedup.accept(WheelSource::HoverHook, 120, 20));
        assert!(dedup.accept(WheelSource::RawInput, 120, u32::MAX - 30));
        assert!(dedup.accept(WheelSource::HoverHook, 120, 30));
        // 反向时间差（乱序）仍在 50ms 内抵消，超窗放行。
        assert!(dedup.accept(WheelSource::RawInput, 240, 1_000));
        assert!(!dedup.accept(WheelSource::HoverHook, 240, 950));
        assert!(dedup.accept(WheelSource::RawInput, 240, 1_000));
        assert!(dedup.accept(WheelSource::HoverHook, 240, 949));
    }

    #[test]
    fn tray_wheel_dedup_evicts_oldest_when_full_and_clears() {
        let mut dedup = TrayWheelDeduplicator::new();
        for delta in 1..=(TrayWheelDeduplicator::CAPACITY as i16 + 1) {
            assert!(dedup.accept(WheelSource::RawInput, delta, 1_000));
        }
        // 容量 16：delta=1 已被淘汰，delta=2 仍在队列中；先抵消 delta=2 再确认 delta=1 不误吞。
        assert!(!dedup.accept(WheelSource::HoverHook, 2, 1_005));
        assert!(dedup.accept(WheelSource::HoverHook, 1, 1_005));

        dedup.clear();
        assert!(dedup.accept(WheelSource::HoverHook, 3, 1_006));
    }
}
