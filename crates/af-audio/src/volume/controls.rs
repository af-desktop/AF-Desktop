//! 按应用串行执行音量与静音请求，拒绝过期写入和回读。

use std::collections::BTreeMap;

use super::{Application, Change};

pub const VOLUME_DELAY_MS: u64 = 100;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Timing {
    Immediate,
    Debounced,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ticket {
    pub application: Application,
    revision: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Apply {
    pub ticket: Ticket,
    pub change: Change,
}

#[derive(Default)]
pub struct Controls {
    next_revision: u64,
    lanes: BTreeMap<Application, Lane>,
    stopped: bool,
}

#[derive(Default)]
struct Lane {
    waiting: Option<Waiting>,
    active: Option<Active>,
}

struct Waiting {
    apply: Apply,
    owner: u64,
    due_ms: u64,
}

struct Active {
    revision: u64,
    owner: u64,
    revoked: bool,
}

impl Controls {
    /// 静音和拖动结束立即就绪。滚动或拖动预览按固定时钟合并。
    pub fn schedule(
        &mut self,
        application: Application,
        owner: u64,
        change: Change,
        timing: Timing,
        now_ms: u64,
    ) -> Option<Ticket> {
        if self.stopped {
            return None;
        }
        self.next_revision = self.next_revision.checked_add(1)?;
        let ticket = Ticket {
            application: application.clone(),
            revision: self.next_revision,
        };
        let delay = match (change, timing) {
            (Change::Volume { .. }, Timing::Debounced) => VOLUME_DELAY_MS,
            _ => 0,
        };
        let lane = self.lanes.entry(application).or_default();
        if let Some(active) = &mut lane.active {
            active.revoked = true;
        }
        lane.waiting = Some(Waiting {
            apply: Apply {
                ticket: ticket.clone(),
                change,
            },
            owner,
            due_ms: now_ms.saturating_add(delay),
        });
        Some(ticket)
    }

    /// 同一应用须等待平台完成上一操作。其他应用独立交付。
    pub fn take_due(&mut self, now_ms: u64) -> Vec<Apply> {
        let mut due = Vec::new();
        for lane in self.lanes.values_mut() {
            if lane.active.is_some() {
                continue;
            }
            let Some(waiting) = lane.waiting.take_if(|waiting| waiting.due_ms <= now_ms) else {
                continue;
            };
            lane.active = Some(Active {
                revision: waiting.apply.ticket.revision,
                owner: waiting.owner,
                revoked: false,
            });
            due.push(waiting.apply);
        }
        due
    }

    /// 每个原生写入前均需重新检查票据。
    pub fn is_current(&self, ticket: &Ticket) -> bool {
        self.lanes
            .get(&ticket.application)
            .and_then(|lane| lane.active.as_ref())
            .is_some_and(|active| active.revision == ticket.revision && !active.revoked)
    }

    /// 释放本代写入槽。仅仍有效的回读可以发布。
    pub fn complete(&mut self, ticket: &Ticket) -> bool {
        let Some(lane) = self.lanes.get_mut(&ticket.application) else {
            return false;
        };
        let Some(active) = lane
            .active
            .as_ref()
            .filter(|active| active.revision == ticket.revision)
        else {
            return false;
        };
        let publish = !active.revoked;
        lane.active = None;
        if lane.waiting.is_none() {
            self.lanes.remove(&ticket.application);
        }
        publish
    }

    pub fn cancel_owner(&mut self, owner: u64) {
        self.lanes.retain(|_, lane| {
            if lane
                .waiting
                .as_ref()
                .is_some_and(|waiting| waiting.owner == owner)
            {
                lane.waiting = None;
            }
            if let Some(active) = &mut lane.active {
                active.revoked |= active.owner == owner;
            }
            lane.waiting.is_some() || lane.active.is_some()
        });
    }

    pub fn stop(&mut self) {
        self.stopped = true;
        self.lanes.retain(|_, lane| {
            lane.waiting = None;
            if let Some(active) = &mut lane.active {
                active.revoked = true;
            }
            lane.active.is_some()
        });
    }
}

#[cfg(test)]
mod tests;
