//! 复用设备预览策略，将有效候选延迟提交给 Core Audio。

use std::collections::BTreeMap;

use af_audio::{
    device::{Choice, Direction, Inventory, Switches, Target},
    routing::Role,
};
use af_contract::{
    Failure,
    audio::{Device, ReadState, Snapshot},
    input::Hit,
};
use af_diagnostics::Log;

use crate::{
    audio::service::Service as Audio,
    input::live::{Routed, fresh},
    taskbar::live::{Registry, tick_ms},
};

#[derive(Default)]
pub(super) struct Service {
    switches: Switches,
    owners: BTreeMap<Direction, Owner>,
}

#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Host(Hit),
    Hotkey(u64),
}

impl Owner {
    fn current(self, hosts: &Registry, hotkey: Option<u64>) -> bool {
        match self {
            Self::Host(hit) => hosts.owns_hit(hit),
            Self::Hotkey(generation) => hotkey == Some(generation),
        }
    }
}

impl Service {
    pub fn pending(&self) -> bool {
        !self.owners.is_empty()
    }

    pub fn clear(&mut self) {
        self.switches.invalidate();
        self.owners.clear();
    }

    pub fn cancel(&mut self, direction: Direction) {
        self.switches.cancel_target(&target(direction));
        self.owners.remove(&direction);
    }

    pub async fn preview(
        &mut self,
        direction: Direction,
        steps: i32,
        event: &Routed,
        audio: &mut Audio,
        hosts: &Registry,
    ) -> Result<(), Failure> {
        if !event.current(hosts) {
            return Ok(());
        }
        let devices = audio.devices().await?;
        if !event.current(hosts) {
            return Ok(());
        }
        self.select(direction, steps, Owner::Host(event.hit), devices);
        Ok(())
    }

    pub async fn hotkey(
        &mut self,
        direction: Direction,
        generation: u64,
        tick: u32,
        audio: &mut Audio,
    ) -> Result<(), Failure> {
        if fresh(tick, tick_ms()) {
            let devices = audio.devices().await?;
            if fresh(tick, tick_ms()) {
                self.select(direction, 1, Owner::Hotkey(generation), devices);
            }
        }
        Ok(())
    }

    fn select(
        &mut self,
        direction: Direction,
        steps: i32,
        owner: Owner,
        devices: Snapshot<Device>,
    ) {
        if self
            .owners
            .get(&direction)
            .is_some_and(|previous| *previous != owner)
        {
            self.cancel(direction);
        }
        let identity = match owner {
            Owner::Host(hit) => hit.owner,
            Owner::Hotkey(generation) => generation,
        };
        let Some(ticket) = self.switches.wheel(target(direction), identity, steps) else {
            return;
        };
        match self
            .switches
            .complete_lookup(&ticket, &inventory(devices, direction), tick_ms())
        {
            Some(Ok(_)) => {
                self.owners.insert(direction, owner);
            }
            _ => self.cancel(direction),
        }
    }

    pub async fn commit_due(
        &mut self,
        audio: &mut Audio,
        hosts: &Registry,
        hotkey: Option<u64>,
        log: &Log,
    ) {
        self.owners.retain(|&direction, owner| {
            if owner.current(hosts, hotkey) {
                true
            } else {
                self.switches.cancel_target(&target(direction));
                false
            }
        });
        for apply in self.switches.take_due(tick_ms()) {
            let direction = apply.ticket.target.direction;
            let owner = self.owners.remove(&direction);
            if let Choice::Endpoint { id } = &apply.choice
                && let Ok(devices) = audio.devices().await
                && owner.is_some_and(|owner| owner.current(hosts, hotkey))
                && self
                    .switches
                    .authorize(&apply, &inventory(devices, direction))
                    .is_ok()
            {
                let result = audio.set_default(id.clone(), direction, false).await;
                log.record(
                    "AF-AUDIO-100",
                    result.map_or("unavailable", |result| super::audio_outcome(result.status)),
                );
            }
            self.switches.complete_apply(&apply);
        }
    }
}

fn target(direction: Direction) -> Target {
    Target {
        direction,
        application: None,
    }
}

fn inventory(snapshot: Snapshot<Device>, direction: Direction) -> Inventory {
    let mut current = None;
    let mut endpoints = Vec::new();
    for device in snapshot
        .items
        .into_iter()
        .filter(|device| device.direction == direction)
    {
        if device.default_roles.contains(&Role::Multimedia) {
            current = Some(Choice::Endpoint {
                id: device.id.clone(),
            });
        }
        endpoints.push(device.id);
    }
    Inventory {
        endpoints,
        current,
        supported: snapshot.state == ReadState::Complete,
    }
}
