//! 按目标隔离设备预览和最终提交。调用方提供单调时钟和端点快照。

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

pub const PREVIEW_DELAY_MS: u64 = 1_200;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Output,
    Input,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub direction: Direction,
    pub application: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Choice {
    Endpoint { id: String },
    FollowDefault,
}

impl Choice {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Endpoint { id: left }, Self::Endpoint { id: right }) => {
                left.eq_ignore_ascii_case(right)
            }
            _ => self == other,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    /// 已通过可用性及配置过滤的端点，按显示顺序排列。
    pub endpoints: Vec<String>,
    /// 端点未设置或多进程路由混合时为空。
    pub current: Option<Choice>,
    pub supported: bool,
}

impl Inventory {
    fn choices(&self, target: &Target) -> Vec<Choice> {
        let mut seen = HashSet::new();
        target
            .application
            .as_ref()
            .map(|_| Choice::FollowDefault)
            .into_iter()
            .chain(
                self.endpoints
                    .iter()
                    .filter(|id| !id.is_empty() && seen.insert(id.to_ascii_lowercase()))
                    .map(|id| Choice::Endpoint { id: id.clone() }),
            )
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Applied,
    Partial,
    Unchanged,
    Cancelled,
    Unavailable,
    Unsupported,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ticket {
    pub target: Target,
    request: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Apply {
    pub ticket: Ticket,
    pub choice: Choice,
}

#[derive(Default)]
pub struct Switches {
    next_request: u64,
    pending: BTreeMap<Target, Pending>,
    stopped: bool,
}

struct Pending {
    request: u64,
    owner: u64,
    stage: Stage,
}

enum Stage {
    Enumerating { base: Option<Choice>, steps: i64 },
    Waiting { choice: Choice, due_ms: u64 },
    Applying { choice: Choice },
}

impl Stage {
    fn choice(&self) -> Option<&Choice> {
        match self {
            Self::Waiting { choice, .. } | Self::Applying { choice } => Some(choice),
            Self::Enumerating { .. } => None,
        }
    }
}

impl Switches {
    /// 合并仍在枚举的滚动步数，并发给调用方新的枚举代际。
    pub fn wheel(&mut self, target: Target, owner: u64, steps: i32) -> Option<Ticket> {
        if steps == 0 {
            return None;
        }
        let steps = i64::from(steps);
        let (base, steps) = match self.pending.get(&target).map(|pending| &pending.stage) {
            Some(Stage::Enumerating { base, steps: prior }) => {
                (base.clone(), prior.saturating_add(steps))
            }
            Some(stage) => (stage.choice().cloned(), steps),
            None => (None, steps),
        };
        self.replace(target, owner, Stage::Enumerating { base, steps })
    }

    /// 接纳本代的设备与路由读数，并从预览显示时刻开始计算提交延迟。
    pub fn complete_lookup(
        &mut self,
        ticket: &Ticket,
        inventory: &Inventory,
        now_ms: u64,
    ) -> Option<Result<Choice, Status>> {
        let pending = self.pending.get_mut(&ticket.target)?;
        if pending.request != ticket.request {
            return None;
        }
        let Stage::Enumerating { base, steps } = &pending.stage else {
            return None;
        };
        let choice = if inventory.supported {
            let choices = inventory.choices(&ticket.target);
            choose(
                &choices,
                base.as_ref().or(inventory.current.as_ref()),
                *steps,
            )
            .cloned()
            .ok_or(Status::Unavailable)
        } else {
            Err(Status::Unsupported)
        };
        match &choice {
            Ok(choice) => {
                pending.stage = Stage::Waiting {
                    choice: choice.clone(),
                    due_ms: now_ms.saturating_add(PREVIEW_DELAY_MS),
                };
            }
            Err(_) => {
                self.pending.remove(&ticket.target);
            }
        }
        Some(choice)
    }

    /// 用显式选择替代同一目标的滚动预览，提交时仍须复核设备。
    pub fn select(
        &mut self,
        target: Target,
        owner: u64,
        choice: Choice,
        now_ms: u64,
    ) -> Option<Ticket> {
        self.replace(
            target,
            owner,
            Stage::Waiting {
                choice,
                due_ms: now_ms,
            },
        )
    }

    /// 每个代际最多交付一次写入意图。新请求、取消和停止均可撤销已取出的意图。
    pub fn take_due(&mut self, now_ms: u64) -> Vec<Apply> {
        let mut due = Vec::new();
        for (target, pending) in &mut self.pending {
            let Stage::Waiting { choice, due_ms } = &pending.stage else {
                continue;
            };
            if now_ms < *due_ms {
                continue;
            }
            let choice = choice.clone();
            pending.stage = Stage::Applying {
                choice: choice.clone(),
            };
            due.push(Apply {
                ticket: Ticket {
                    target: target.clone(),
                    request: pending.request,
                },
                choice,
            });
        }
        due
    }

    /// 平台写入前用最新可用性复核请求，跨端点操作可在每次写入前调用。
    pub fn authorize(&self, apply: &Apply, inventory: &Inventory) -> Result<(), Status> {
        if !self.applying(apply) {
            return Err(Status::Cancelled);
        }
        if !inventory.supported {
            return Err(Status::Unsupported);
        }
        let available = match &apply.choice {
            Choice::FollowDefault => apply.ticket.target.application.is_some(),
            Choice::Endpoint { id } => {
                !id.is_empty()
                    && inventory
                        .endpoints
                        .iter()
                        .any(|candidate| candidate.eq_ignore_ascii_case(id))
            }
        };
        if available {
            Ok(())
        } else {
            Err(Status::Unavailable)
        }
    }

    /// 只结束当前已交付的代际。旧平台结果不得撤销新预览。
    pub fn complete_apply(&mut self, apply: &Apply) -> bool {
        if !self.applying(apply) {
            return false;
        }
        self.pending.remove(&apply.ticket.target);
        true
    }

    pub fn cancel_owner(&mut self, owner: u64) {
        self.pending.retain(|_, pending| pending.owner != owner);
    }

    pub fn cancel_target(&mut self, target: &Target) {
        self.pending.remove(target);
    }

    /// 设备移除只撤销同方向、同端点的已知候选。
    pub fn remove_endpoint(&mut self, direction: Direction, id: &str) {
        self.pending.retain(|target, pending| {
            target.direction != direction
                || !matches!(pending.stage.choice(), Some(Choice::Endpoint { id: selected }) if selected.eq_ignore_ascii_case(id))
        });
    }

    /// 策略重载作废所有请求。普通设备变化用端点移除处理。
    pub fn invalidate(&mut self) {
        self.pending.clear();
    }

    pub fn stop(&mut self) {
        self.stopped = true;
        self.invalidate();
    }

    fn applying(&self, apply: &Apply) -> bool {
        self.pending.get(&apply.ticket.target).is_some_and(|pending| {
            pending.request == apply.ticket.request
                && matches!(&pending.stage, Stage::Applying { choice } if *choice == apply.choice)
        })
    }

    fn replace(&mut self, target: Target, owner: u64, stage: Stage) -> Option<Ticket> {
        if self.stopped {
            return None;
        }
        self.next_request = self.next_request.checked_add(1)?;
        let request = self.next_request;
        self.pending.insert(
            target.clone(),
            Pending {
                request,
                owner,
                stage,
            },
        );
        Some(Ticket { target, request })
    }
}

fn choose<'a>(choices: &'a [Choice], current: Option<&Choice>, steps: i64) -> Option<&'a Choice> {
    if choices.is_empty() {
        return None;
    }
    let count = choices.len() as i64;
    let index = current.and_then(|current| choices.iter().position(|choice| choice.same(current)));
    let base = index.map_or_else(|| if steps > 0 { -1 } else { 0 }, |index| index as i64);
    let index = (base + steps.rem_euclid(count)).rem_euclid(count) as usize;
    choices.get(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(id: &str) -> Choice {
        Choice::Endpoint { id: id.into() }
    }

    fn inventory(endpoints: &[&str], current: Option<Choice>) -> Inventory {
        Inventory {
            endpoints: endpoints.iter().map(|&id| id.into()).collect(),
            current,
            supported: true,
        }
    }

    #[test]
    fn wheel_coalesces_steps_and_commits_after_preview_delay() {
        let mut switches = Switches::default();
        let output = Target {
            direction: Direction::Output,
            application: None,
        };
        assert_eq!(switches.wheel(output.clone(), 1, 0), None);

        let first = switches.wheel(output.clone(), 1, 1).unwrap();
        let second = switches.wheel(output.clone(), 1, 1).unwrap();
        let inv = inventory(&["A", "B", "C"], Some(endpoint("A")));

        assert_eq!(switches.complete_lookup(&first, &inv, 90), None);
        assert_eq!(
            switches.complete_lookup(&second, &inv, 100),
            Some(Ok(endpoint("C")))
        );

        let reverse = switches.wheel(output.clone(), 1, -1).unwrap();
        assert_eq!(
            switches.complete_lookup(&reverse, &inv, 200),
            Some(Ok(endpoint("B")))
        );

        assert!(switches.take_due(200 + PREVIEW_DELAY_MS - 1).is_empty());
        let due = switches.take_due(200 + PREVIEW_DELAY_MS);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].ticket.target, output);
        assert_eq!(due[0].choice, endpoint("B"));
        assert!(switches.take_due(200 + PREVIEW_DELAY_MS + 1).is_empty());

        let case_folded = inventory(&["A", "b", "C"], None);
        assert_eq!(switches.authorize(&due[0], &case_folded), Ok(()));
        assert!(switches.complete_apply(&due[0]));
        assert!(!switches.complete_apply(&due[0]));
    }

    #[test]
    fn targets_stay_isolated_and_owner_cancellation_revokes_inflight_apply() {
        let mut switches = Switches::default();
        let input = Target {
            direction: Direction::Input,
            application: None,
        };
        let app_a = Target {
            direction: Direction::Output,
            application: Some("app-a".into()),
        };
        let app_b = Target {
            direction: Direction::Output,
            application: Some("app-b".into()),
        };

        let input_ticket = switches.wheel(input.clone(), 1, -1).unwrap();
        assert_eq!(
            switches.complete_lookup(&input_ticket, &inventory(&["A", "B"], None), 10),
            Some(Ok(endpoint("B")))
        );

        let app_wheel = switches.wheel(app_a.clone(), 2, 1).unwrap();
        assert_eq!(
            switches.complete_lookup(
                &app_wheel,
                &inventory(&["A", "B"], Some(Choice::FollowDefault)),
                20
            ),
            Some(Ok(endpoint("A")))
        );
        switches
            .select(app_a.clone(), 2, Choice::FollowDefault, 30)
            .unwrap();
        switches.select(app_b, 3, endpoint("B"), 30).unwrap();

        switches.remove_endpoint(Direction::Output, "b");
        let route_reset = switches.take_due(30);
        assert_eq!(route_reset.len(), 1);
        assert_eq!(route_reset[0].ticket.target, app_a);
        assert_eq!(route_reset[0].choice, Choice::FollowDefault);

        let empty_output = inventory(&[], None);
        assert_eq!(switches.authorize(&route_reset[0], &empty_output), Ok(()));
        switches.cancel_owner(2);
        assert_eq!(
            switches.authorize(&route_reset[0], &empty_output),
            Err(Status::Cancelled)
        );
        assert!(!switches.complete_apply(&route_reset[0]));

        let input_due = switches.take_due(10 + PREVIEW_DELAY_MS);
        assert_eq!(input_due.len(), 1);
        assert_eq!(input_due[0].ticket.target, input);
        assert_eq!(input_due[0].choice, endpoint("B"));
        assert_eq!(
            switches.authorize(&input_due[0], &inventory(&["A"], None)),
            Err(Status::Unavailable)
        );

        switches.invalidate();
        assert!(!switches.complete_apply(&input_due[0]));
        switches.stop();
        assert_eq!(switches.wheel(input, 1, 1), None);
    }
}
