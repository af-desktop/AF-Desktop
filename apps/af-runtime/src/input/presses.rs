//! 保存最近按压，按消息时间配对 Raw Input 与迟到的本地滚轮。

use std::collections::VecDeque;

const CAPACITY: usize = 16;
const CLICK_WINDOW_MS: u32 = 750;

#[derive(Default)]
pub(super) struct Presses {
    items: VecDeque<Press>,
    last_transition: Option<u32>,
}

struct Press {
    started: u32,
    released: Option<u32>,
    suppress: bool,
    consumed: bool,
}

impl Presses {
    pub fn transition(&mut self, down: bool, at: u32) {
        if self
            .last_transition
            .is_some_and(|last| !at_or_before(last, at))
        {
            return;
        }
        self.last_transition = Some(at);
        let active = self
            .items
            .back_mut()
            .filter(|press| press.released.is_none());
        match (down, active) {
            (true, None) => {
                if self.items.len() == CAPACITY {
                    self.items.pop_front();
                }
                self.items.push_back(Press {
                    started: at,
                    released: None,
                    suppress: false,
                    consumed: false,
                });
            }
            (false, Some(press)) => press.released = Some(at),
            _ => {}
        }
    }

    pub fn mark_gesture(&mut self, at: u32) {
        if let Some(press) = self.items.iter_mut().rev().find(|press| {
            at_or_before(press.started, at)
                && press.released.is_none_or(|end| at_or_before(at, end))
        }) {
            press.suppress = true;
        }
    }

    pub fn consume(&mut self, at: u32, local_start: Option<u32>) -> bool {
        let Some(press) = self
            .items
            .iter_mut()
            .rev()
            .find(|press| at_or_before(press.started, at))
        else {
            return false;
        };
        if press.consumed
            || !press.suppress
            || press
                .released
                .is_none_or(|released| at.wrapping_sub(released) > CLICK_WINDOW_MS)
            || local_start.is_some_and(|start| !at_or_before(start, press.started))
        {
            return false;
        }
        press.consumed = true;
        true
    }
}

fn at_or_before(first: u32, second: u32) -> bool {
    (second.wrapping_sub(first) as i32) >= 0
}
