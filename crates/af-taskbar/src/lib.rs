//! P1 的主轴布局与快照接纳策略；不调用平台 API，坐标均为物理像素。
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub mod edit;
pub mod motion;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: i32,
    pub end: i32,
}

impl Span {
    pub fn len(self) -> i32 {
        self.end.saturating_sub(self.start).max(0)
    }
    pub fn is_empty(self) -> bool {
        self.end <= self.start
    }
    pub fn contains(self, other: Self) -> bool {
        self.start <= other.start && other.end <= self.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    Start,
    Widgets,
    Buttons,
    Tray,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Width {
    Rigid,
    Fixed,
    Stretch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeAlign {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlacementMode {
    #[default]
    Auto,
    Left,
    CenterAdjacent,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Alignment {
    Left,
    Centered,
}

pub fn alignment(taskbar_al: Option<u32>, start_px: Option<i32>, length_px: i32) -> Alignment {
    match taskbar_al {
        Some(0) => Alignment::Left,
        Some(1) => Alignment::Centered,
        _ if start_px.is_some_and(|x| x < length_px / 4) => Alignment::Left,
        _ => Alignment::Centered,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Island {
    pub id: String,
    pub main: bool,
    pub anchor: Anchor,
    pub offset_dip: f64,
    #[serde(default)]
    pub edge_align: EdgeAlign,
    pub min_dip: f64,
    pub preferred_dip: f64,
    pub width: Width,
    pub weight: u32,
    pub priority: i32,
    pub members: Vec<String>,
}

/// HWND 只作身份令牌，不可在纯策略中解引用。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub hwnd: u64,
    pub generation: u64,
    pub dpi: u32,
    pub length_px: i32,
    pub thickness_px: i32,
    pub vertical: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Probe {
    pub identity: Identity,
    pub at_ms: u64,
    pub occupied: Vec<Span>,
    pub anchors: BTreeMap<Anchor, i32>,
    #[serde(default)]
    pub anchor_spans: BTreeMap<Anchor, Span>,
    #[serde(default)]
    pub alignment: Option<Alignment>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    pub id: String,
    pub span: Span,
    pub safe: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub identity: Identity,
    pub safe: Vec<Span>,
    pub islands: Vec<Placement>,
    pub hidden: Vec<String>,
}

/// 裁剪并合并占用区，返回互不相交的安全段。
pub fn safe_segments(length_px: i32, occupied: &[Span]) -> Vec<Span> {
    if length_px <= 0 {
        return Vec::new();
    }
    let mut occupied: Vec<_> = occupied
        .iter()
        .map(|s| Span {
            start: s.start.clamp(0, length_px),
            end: s.end.clamp(0, length_px),
        })
        .filter(|s| !s.is_empty())
        .collect();
    occupied.sort_by_key(|s| (s.start, s.end));
    let mut result = Vec::new();
    let mut cursor = 0;
    for span in occupied {
        if span.start > cursor {
            result.push(Span {
                start: cursor,
                end: span.start,
            });
        }
        cursor = cursor.max(span.end);
    }
    if cursor < length_px {
        result.push(Span {
            start: cursor,
            end: length_px,
        });
    }
    result
}

fn px(dip: f64, dpi: u32) -> i32 {
    (dip * f64::from(dpi) / 96.0).round() as i32
}

fn min_px(island: &Island, dpi: u32) -> i32 {
    px(
        if island.width == Width::Rigid {
            island.preferred_dip
        } else {
            island.min_dip
        },
        dpi,
    )
    .max(1)
}

fn preferred_px(island: &Island, dpi: u32) -> i32 {
    px(island.preferred_dip, dpi).max(min_px(island, dpi))
}

impl Probe {
    pub fn anchor(&self, anchor: Anchor) -> i32 {
        self.anchors.get(&anchor).copied().unwrap_or(match anchor {
            Anchor::Start | Anchor::Widgets => 0,
            Anchor::Buttons => self.identity.length_px / 2,
            Anchor::Tray => self.identity.length_px,
        })
    }

    pub fn anchor_span(&self, anchor: Anchor) -> Option<Span> {
        self.anchor_spans.get(&anchor).copied()
    }
}

/// 无效输入返回错误，不接受重复 ID、多个主岛或越界尺寸。
pub fn solve(probe: &Probe, islands: &[Island]) -> Result<Layout, String> {
    let identity = &probe.identity;
    if probe.occupied.len() > 4096
        || !(1..=100_000).contains(&identity.length_px)
        || !(1..=10_000).contains(&identity.thickness_px)
        || !(48..=960).contains(&identity.dpi)
    {
        return Err("invalid host geometry".into());
    }
    let mut ids = BTreeSet::new();
    let mut members = BTreeSet::new();
    if islands.len() > 128 || islands.iter().filter(|i| i.main).count() != 1 {
        return Err("expected one main island and at most 128 islands".into());
    }
    for i in islands {
        if i.id.is_empty()
            || !ids.insert(&i.id)
            || i.members.is_empty()
            || (!i.main && i.members.len() != 1)
            || i.members.iter().any(|m| m.is_empty() || !members.insert(m))
            || !i.offset_dip.is_finite()
            || i.offset_dip.abs() > 100_000.0
            || !i.min_dip.is_finite()
            || !i.preferred_dip.is_finite()
            || i.min_dip <= 0.0
            || i.preferred_dip < i.min_dip
            || i.preferred_dip > 100_000.0
            || i.weight == 0
        {
            return Err(format!("invalid island: {}", i.id));
        }
    }
    let safe = safe_segments(identity.length_px, &probe.occupied);
    let mut groups: Vec<Vec<&Island>> = vec![Vec::new(); safe.len()];
    let mut ordered: Vec<_> = islands.iter().collect();
    ordered.sort_by(|a, b| {
        b.main
            .cmp(&a.main)
            .then(b.priority.cmp(&a.priority))
            .then(a.id.cmp(&b.id))
    });
    let min = |i: &Island| min_px(i, identity.dpi);
    let preferred = |i: &Island| preferred_px(i, identity.dpi);
    // 锚点与偏移相加后再夹取到安全段，保留主轴外的目标顺序。
    let anchor_target =
        |i: &Island| i64::from(probe.anchor(i.anchor)) + i64::from(px(i.offset_dip, identity.dpi));
    let requested_start = |i: &Island, len: i32| match i.edge_align {
        EdgeAlign::Start => anchor_target(i),
        EdgeAlign::Center => anchor_target(i) - i64::from(len) / 2,
        EdgeAlign::End => anchor_target(i) - i64::from(len),
    };
    let mut hidden = Vec::new();
    for island in ordered {
        let requested = anchor_target(island);
        let nearest = safe
            .iter()
            .enumerate()
            .filter(|(index, span)| {
                groups[*index].iter().map(|i| min(i)).sum::<i32>() + min(island) <= span.len()
            })
            .min_by_key(|(_, span)| {
                requested.abs_diff(requested.clamp(i64::from(span.start), i64::from(span.end)))
            });
        if let Some((index, _)) = nearest {
            groups[index].push(island);
        } else {
            hidden.push(island.id.clone());
        }
    }
    let mut placements = Vec::new();
    for (segment, mut group) in safe.iter().zip(groups) {
        group.sort_by(|a, b| {
            requested_start(a, preferred(a).min(segment.len()))
                .cmp(&requested_start(b, preferred(b).min(segment.len())))
                .then_with(|| a.id.cmp(&b.id))
        });
        let mut lengths: Vec<_> = group.iter().map(|i| min(i)).collect();
        let mut extra = segment.len() - lengths.iter().sum::<i32>();
        // Fixed 只分享达到首选值所需的空间，Stretch 最后分配剩余量。
        let fixed: Vec<_> = group
            .iter()
            .enumerate()
            .filter(|(_, i)| i.width == Width::Fixed)
            .map(|(n, _)| n)
            .collect();
        while extra > 0 {
            let active: Vec<_> = fixed
                .iter()
                .copied()
                .filter(|&n| lengths[n] < preferred(group[n]))
                .collect();
            if active.is_empty() {
                break;
            }
            let total: i64 = active.iter().map(|&n| i64::from(preferred(group[n]))).sum();
            let budget = extra;
            for n in active {
                let grant = ((i64::from(budget) * i64::from(preferred(group[n])) / total) as i32)
                    .max(1)
                    .min(preferred(group[n]) - lengths[n])
                    .min(extra);
                lengths[n] += grant;
                extra -= grant;
            }
        }
        let stretch: Vec<_> = group
            .iter()
            .enumerate()
            .filter(|(_, i)| i.width == Width::Stretch)
            .map(|(n, _)| n)
            .collect();
        let mut weight: u64 = stretch.iter().map(|&n| u64::from(group[n].weight)).sum();
        for n in stretch {
            let grant =
                (u64::try_from(extra).unwrap() * u64::from(group[n].weight) / weight) as i32;
            lengths[n] += grant;
            extra -= grant;
            weight -= u64::from(group[n].weight);
        }
        let mut cursor = segment.start;
        let mut remaining = lengths.iter().sum::<i32>();
        for (island, length) in group.into_iter().zip(lengths) {
            let start = requested_start(island, length)
                .clamp(i64::from(cursor), i64::from(segment.end - remaining))
                as i32;
            let span = Span {
                start,
                end: start + length,
            };
            placements.push(Placement {
                id: island.id.clone(),
                span,
                safe: *segment,
            });
            cursor = span.end;
            remaining -= length;
        }
    }
    placements.sort_by(|a, b| a.id.cmp(&b.id));
    hidden.sort();
    Ok(Layout {
        identity: identity.clone(),
        safe,
        islands: placements,
        hidden,
    })
}

fn anchor_held_span(target: Span, safe: Span, old_len: i32, edge_align: EdgeAlign) -> Span {
    let clamped_len = old_len.clamp(0, safe.len());
    if clamped_len <= 0 {
        return Span {
            start: target.start,
            end: target.start,
        };
    }
    let max_start = safe.end.saturating_sub(clamped_len).max(safe.start);
    let desired_start = match edge_align {
        EdgeAlign::Start => i64::from(target.start),
        EdgeAlign::Center => {
            (i64::from(target.start) + i64::from(target.end) - i64::from(clamped_len)) / 2
        }
        EdgeAlign::End => i64::from(target.end) - i64::from(clamped_len),
    };
    let start = desired_start.clamp(i64::from(safe.start), i64::from(max_start)) as i32;
    Span {
        start,
        end: start.saturating_add(clamped_len).min(safe.end),
    }
}

/// 每岛独立确认扩张；调用者提供单调时钟和当前宿主身份。
#[derive(Default)]
pub struct Acceptance {
    accepted: Option<Layout>,
    pending: BTreeMap<String, (Span, u64)>,
    last_preferred_px: BTreeMap<String, i32>,
    last_success_ms: u64,
}

impl Acceptance {
    /// 显式用户布局/对齐变更（切左/中/右/自动、增删模块、重置布局等）后立即清空扩张防抖记忆，
    /// 避免在 `probe.at_ms` 未推进时把新安全段内的岛回退或压缩成空 span 隐藏。
    pub fn reset_for_explicit_change(&mut self) {
        self.accepted = None;
        self.pending.clear();
        self.last_preferred_px.clear();
        self.last_success_ms = 0;
    }

    pub fn update(
        &mut self,
        current: &Identity,
        probe: &Probe,
        islands: &[Island],
    ) -> Result<Option<Layout>, String> {
        if &probe.identity != current {
            return Ok(None);
        }
        let mut next = solve(probe, islands)?;
        if self
            .accepted
            .as_ref()
            .is_some_and(|a| &a.identity != current)
        {
            self.accepted = None;
            self.pending.clear();
            self.last_preferred_px.clear();
        }
        if probe.at_ms < self.last_success_ms {
            return Ok(None);
        }
        if let Some(old) = &self.accepted {
            for placement in &mut next.islands {
                let island = islands.iter().find(|i| i.id == placement.id);
                let cur_pref = island
                    .map(|i| preferred_px(i, current.dpi))
                    .unwrap_or_default();
                let edge_align = island.map(|i| i.edge_align).unwrap_or_default();
                let previous = old.islands.iter().find(|p| p.id == placement.id);
                let expansion = previous.is_none_or(|p| placement.span.len() > p.span.len());
                if expansion {
                    let prev_pref = self.last_preferred_px.get(&placement.id).copied();
                    // 同安全段内因内容增长触发扩张时直接放行并清除 pending 防抖状态。
                    let same_safe_content_expansion = previous.is_some_and(|p| {
                        p.safe == placement.safe && prev_pref.is_some_and(|prev| cur_pref > prev)
                    });
                    let shifted_safe_content_expansion = !self.pending.contains_key(&placement.id)
                        && previous.is_some_and(|p| {
                            p.safe.contains(placement.span)
                                && placement.safe.contains(p.span)
                                && prev_pref.is_some_and(|prev| {
                                    cur_pref > prev
                                        && placement.span.len() - p.span.len() <= cur_pref - prev
                                })
                        });
                    let content_expansion =
                        same_safe_content_expansion || shifted_safe_content_expansion;
                    let confirmed = content_expansion
                        || self.pending.get(&placement.id).is_some_and(|(span, at)| {
                            *span == placement.span && probe.at_ms.saturating_sub(*at) >= 200
                        });
                    if confirmed {
                        self.pending.remove(&placement.id);
                    } else {
                        self.pending
                            .entry(placement.id.clone())
                            .and_modify(|(span, at)| {
                                if *span != placement.span {
                                    *span = placement.span;
                                    *at = probe.at_ms;
                                }
                            })
                            .or_insert((placement.span, probe.at_ms));
                        if let Some(p) = previous {
                            if let Some(safe) = next
                                .safe
                                .iter()
                                .find(|s| **s != placement.safe && s.contains(p.span))
                            {
                                *placement = p.clone();
                                placement.safe = *safe;
                            } else if !placement.span.is_empty() {
                                placement.span = anchor_held_span(
                                    placement.span,
                                    placement.safe,
                                    p.span.len(),
                                    edge_align,
                                );
                            } else {
                                placement.span.end = placement.span.start;
                            }
                        } else {
                            placement.span.end = placement.span.start;
                        }
                    }
                } else {
                    self.pending.remove(&placement.id);
                }
            }
            // 延迟扩张后的旧位置仍可能与其他岛冲突；宁可隐藏，也不保留不安全区域。
            let mut used = Vec::<Span>::new();
            next.islands.sort_by_key(|p| {
                let island = islands.iter().find(|i| i.id == p.id).unwrap();
                (
                    std::cmp::Reverse(island.main),
                    std::cmp::Reverse(island.priority),
                    island.id.clone(),
                )
            });
            for p in &mut next.islands {
                if used
                    .iter()
                    .any(|s| s.start < p.span.end && p.span.start < s.end)
                {
                    p.span.end = p.span.start;
                } else {
                    used.push(p.span);
                }
            }
            next.islands.sort_by(|a, b| a.id.cmp(&b.id));
        }
        next.islands.retain(|p| {
            if p.span.is_empty() {
                next.hidden.push(p.id.clone());
                false
            } else {
                true
            }
        });
        for p in &next.islands {
            if let Some(island) = islands.iter().find(|i| i.id == p.id) {
                self.last_preferred_px
                    .insert(p.id.clone(), preferred_px(island, current.dpi));
            }
        }
        self.pending
            .retain(|id, _| next.islands.iter().any(|p| &p.id == id) || next.hidden.contains(id));
        self.last_preferred_px
            .retain(|id, _| next.islands.iter().any(|p| &p.id == id) || next.hidden.contains(id));
        next.hidden.sort();
        next.hidden.dedup();
        self.last_success_ms = probe.at_ms;
        self.accepted = Some(next.clone());
        Ok(Some(next))
    }

    /// 失败冷却 1 s，仅允许身份完全相同的最后有效布局。
    pub fn failure(&mut self, current: &Identity, now_ms: u64) -> Option<Layout> {
        self.pending.clear();
        self.accepted
            .as_ref()
            .filter(|a| {
                &a.identity == current && now_ms.saturating_sub(self.last_success_ms) <= 1_000
            })
            .cloned()
    }
}

/// 插值限于同一安全段；收缩或跨障碍立即落位。
pub fn animate(previous: Span, target: Span, safe: Span, progress: f64) -> Span {
    if previous.start > previous.end
        || target.start > target.end
        || safe.start > safe.end
        || target.len() < previous.len()
        || !safe.contains(previous)
        || !safe.contains(target)
        || !progress.is_finite()
    {
        return target;
    }
    let t = 1.0 - (1.0 - progress.clamp(0.0, 1.0)).powi(3);
    let lerp = |from: i32, to: i32| {
        let v = (f64::from(from) + (f64::from(to) - f64::from(from)) * t).round() as i32;
        v.clamp(safe.start, safe.end)
    };
    let start = lerp(previous.start, target.start);
    Span {
        start,
        end: lerp(previous.end, target.end).max(start),
    }
}

/// 由当前绘制快照插值到目标；不允许岛相互穿越或跨越新占用区。
pub fn animate_layout(previous: &Layout, target: &Layout, progress: f64) -> Layout {
    if previous.identity != target.identity {
        return target.clone();
    }
    let mut frame = target.clone();
    for island in &mut frame.islands {
        if let Some(old) = previous.islands.iter().find(|p| p.id == island.id) {
            island.span = animate(old.span, island.span, island.safe, progress);
        }
    }
    if frame.islands.iter().enumerate().any(|(n, a)| {
        frame.islands[n + 1..]
            .iter()
            .any(|b| a.span.start < b.span.end && b.span.start < a.span.end)
    }) {
        return target.clone();
    }
    frame
}

pub fn synthetic_islands() -> Vec<Island> {
    [
        ("main", true, 240.0, vec!["media", "lyrics"]),
        ("clock", false, 80.0, vec!["clock"]),
        ("metrics", false, 100.0, vec!["metrics"]),
    ]
    .into_iter()
    .enumerate()
    .map(|(n, (id, main, size, members))| Island {
        id: id.into(),
        main,
        anchor: if main { Anchor::Widgets } else { Anchor::Start },
        offset_dip: 200.0 + n as f64 * 280.0,
        edge_align: EdgeAlign::Start,
        min_dip: size / 2.0,
        preferred_dip: size,
        width: Width::Fixed,
        weight: 1,
        priority: 10 - n as i32,
        members: members.into_iter().map(String::from).collect(),
    })
    .collect()
}

#[derive(Serialize, Deserialize)]
pub struct Fixture {
    pub probe: Probe,
    pub islands: Vec<Island>,
    pub expected: Vec<Placement>,
    pub hidden: Vec<String>,
}

/// 重放夹具必须携带期望输出；成功求解本身不等于通过验收。
pub fn replay(fixture: &Fixture) -> Result<Layout, String> {
    let layout = solve(&fixture.probe, &fixture.islands)?;
    if layout.islands != fixture.expected || layout.hidden != fixture.hidden {
        return Err(format!(
            "layout mismatch: {}",
            serde_json::to_string(&layout).unwrap()
        ));
    }
    Ok(layout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_identity() -> Identity {
        Identity {
            hwnd: 1,
            generation: 1,
            dpi: 96,
            length_px: 1920,
            thickness_px: 48,
            vertical: false,
        }
    }

    fn test_island() -> Island {
        Island {
            id: "main".into(),
            main: true,
            anchor: Anchor::Start,
            offset_dip: 100.0,
            edge_align: EdgeAlign::Start,
            min_dip: 80.0,
            preferred_dip: 400.0,
            width: Width::Fixed,
            weight: 1,
            priority: 10,
            members: vec!["media".into()],
        }
    }

    fn test_probe(at_ms: u64, safe_start: i32, safe_end: i32) -> Probe {
        Probe {
            identity: test_identity(),
            at_ms,
            occupied: vec![
                Span {
                    start: 0,
                    end: safe_start,
                },
                Span {
                    start: safe_end,
                    end: 1920,
                },
            ],
            anchors: BTreeMap::from([(Anchor::Start, 0), (Anchor::Tray, safe_end)]),
            anchor_spans: BTreeMap::new(),
            alignment: Some(Alignment::Left),
        }
    }

    #[test]
    fn expansion_debounce_clamps_shifted_safe_segment_instead_of_hiding() {
        let id = test_identity();
        let islands = [test_island()];
        let mut gate = Acceptance::default();

        // 初始安全段 [100, 300]，主岛占据 [100, 300]。
        let first = gate
            .update(&id, &test_probe(0, 100, 300), &islands)
            .unwrap()
            .unwrap();
        assert_eq!(
            first.islands[0].span,
            Span {
                start: 100,
                end: 300
            }
        );

        // 安全段右移 10px 并变宽至 [110, 500]：防抖期内不应清空隐藏，而应按旧宽 200 夹取在新安全段内。
        let pending = gate
            .update(&id, &test_probe(50, 110, 500), &islands)
            .unwrap()
            .unwrap();
        assert!(pending.hidden.is_empty(), "main island must not hide");
        assert_eq!(
            pending.islands[0].span,
            Span {
                start: 110,
                end: 310
            }
        );
    }

    #[test]
    fn safe_segment_jitter_does_not_reset_expansion_debounce_timer() {
        let id = test_identity();
        let islands = [test_island()];
        let mut gate = Acceptance::default();

        // 初始 [100, 300]。
        let _ = gate
            .update(&id, &test_probe(0, 100, 300), &islands)
            .unwrap()
            .unwrap();

        // t=100ms 扩张目标变为 [100, 500]（受 offset_dip=100 与 preferred_dip=400 限制）。
        let p1 = gate
            .update(&id, &test_probe(100, 100, 600), &islands)
            .unwrap()
            .unwrap();
        assert_eq!(
            p1.islands[0].span,
            Span {
                start: 100,
                end: 300
            }
        );

        // t=200ms 安全段右边界 1px 抖动（600 -> 601），目标 span 仍是 [100, 500]，不应重置计时器。
        let p2 = gate
            .update(&id, &test_probe(200, 100, 601), &islands)
            .unwrap()
            .unwrap();
        assert_eq!(
            p2.islands[0].span,
            Span {
                start: 100,
                end: 300
            }
        );

        // t=300ms 距首次 t=100ms 已满 200ms，尽管 safe 又变到 602，仍应如期放行扩张至 [100, 500]。
        let p3 = gate
            .update(&id, &test_probe(300, 100, 602), &islands)
            .unwrap()
            .unwrap();
        assert_eq!(
            p3.islands[0].span,
            Span {
                start: 100,
                end: 500
            }
        );
    }

    #[test]
    fn span_len_saturates_at_i32_extremes() {
        let full = Span {
            start: i32::MIN,
            end: i32::MAX,
        };
        let inverted = Span {
            start: i32::MAX,
            end: i32::MIN,
        };
        assert_eq!(full.len(), i32::MAX);
        assert_eq!(inverted.len(), 0);
    }

    #[test]
    fn animate_snaps_outside_safe_and_interpolates_i32_extremes_safely() {
        let safe = Span {
            start: 100,
            end: 500,
        };
        let prev = Span {
            start: 120,
            end: 220,
        };
        let out_of_safe = Span {
            start: 400,
            end: 550,
        };
        assert_eq!(animate(prev, out_of_safe, safe, 0.25), out_of_safe);

        let full_safe = Span {
            start: i32::MIN,
            end: i32::MAX,
        };
        let extreme_prev = Span {
            start: i32::MIN,
            end: i32::MIN + 100,
        };
        let extreme_target = Span {
            start: i32::MAX - 200,
            end: i32::MAX,
        };
        let mid = animate(extreme_prev, extreme_target, full_safe, 0.5);
        assert!(full_safe.contains(mid));
        assert!(mid.start <= mid.end);
        assert!(mid.start > extreme_prev.start && mid.end < extreme_target.end);

        let half_left = Span {
            start: i32::MIN,
            end: 0,
        };
        let half_right = Span {
            start: 0,
            end: i32::MAX,
        };
        let mid_half = animate(half_left, half_right, full_safe, 0.5);
        assert!(full_safe.contains(mid_half));
        assert!(mid_half.start <= mid_half.end);
    }

    #[test]
    fn same_safe_content_expansion_passes_through_and_clears_pending() {
        let id = test_identity();
        let mut island = test_island();
        island.preferred_dip = 300.0;
        let mut gate = Acceptance::default();

        // 初始安全段 [100, 300]，主岛占据 [100, 300]。
        let initial = gate
            .update(&id, &test_probe(0, 100, 300), std::slice::from_ref(&island))
            .unwrap()
            .unwrap();
        assert_eq!(
            initial.islands[0].span,
            Span {
                start: 100,
                end: 300
            }
        );

        // t=50ms 安全段扩大至 [100, 600]，因 preferred 未增大而进入防抖并写入 pending。
        let debouncing = gate
            .update(
                &id,
                &test_probe(50, 100, 600),
                std::slice::from_ref(&island),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            debouncing.islands[0].span,
            Span {
                start: 100,
                end: 300
            }
        );
        assert!(gate.pending.contains_key("main"));

        // t=100ms（仍在 200ms 内）同安全段 [100, 600] 下动态内容增宽至 360 DIP：
        // 必须直接放行扩张并清除 pending，不再被旧 pending 卡住。
        island.preferred_dip = 360.0;
        let expanded = gate
            .update(
                &id,
                &test_probe(100, 100, 600),
                std::slice::from_ref(&island),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            expanded.islands[0].span,
            Span {
                start: 100,
                end: 460
            }
        );
        assert!(!gate.pending.contains_key("main"));
    }

    #[test]
    fn expansion_debounce_anchors_end_center_and_start_without_floating() {
        let id = test_identity();

        // 1) Right / EdgeAlign::End：托盘右退 50px（safe [1300, 1700] -> [1300, 1750]），
        // 防抖期必须锁紧右边界 1750，杜绝脱边悬空。
        let mut right_island = test_island();
        right_island.anchor = Anchor::Tray;
        right_island.offset_dip = 0.0;
        right_island.edge_align = EdgeAlign::End;
        right_island.preferred_dip = 500.0;
        let mut right_gate = Acceptance::default();

        let r0 = right_gate
            .update(
                &id,
                &test_probe(0, 1300, 1700),
                std::slice::from_ref(&right_island),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            r0.islands[0].span,
            Span {
                start: 1300,
                end: 1700
            }
        );

        let r_pending = right_gate
            .update(
                &id,
                &test_probe(50, 1300, 1750),
                std::slice::from_ref(&right_island),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            r_pending.islands[0].span,
            Span {
                start: 1350,
                end: 1750
            },
            "Right-aligned island must stay flush to tray edge 1750 during debounce"
        );

        let r_done = right_gate
            .update(
                &id,
                &test_probe(250, 1300, 1750),
                std::slice::from_ref(&right_island),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            r_done.islands[0].span,
            Span {
                start: 1300,
                end: 1750
            }
        );

        // 2) Center / EdgeAlign::Center：防抖期保持旧宽并锁定目标中心。
        let mut center_island = test_island();
        center_island.anchor = Anchor::Buttons;
        center_island.offset_dip = 0.0;
        center_island.edge_align = EdgeAlign::Center;
        center_island.preferred_dip = 400.0;
        let mut center_gate = Acceptance::default();

        let mut c_probe0 = test_probe(0, 400, 600);
        c_probe0.anchors.insert(Anchor::Buttons, 500);
        let c0 = center_gate
            .update(&id, &c_probe0, std::slice::from_ref(&center_island))
            .unwrap()
            .unwrap();
        assert_eq!(
            c0.islands[0].span,
            Span {
                start: 400,
                end: 600
            }
        );

        let mut c_probe1 = test_probe(50, 320, 720);
        c_probe1.anchors.insert(Anchor::Buttons, 520);
        let c_pending = center_gate
            .update(&id, &c_probe1, std::slice::from_ref(&center_island))
            .unwrap()
            .unwrap();
        assert_eq!(
            c_pending.islands[0].span,
            Span {
                start: 420,
                end: 620
            },
            "Center-aligned island must track target center 520 during debounce"
        );

        // 3) Left / EdgeAlign::Start：安全段左扩时防抖期保持旧宽并锁定左边界。
        let mut start_island = test_island();
        start_island.anchor = Anchor::Start;
        start_island.offset_dip = 100.0;
        start_island.edge_align = EdgeAlign::Start;
        start_island.preferred_dip = 400.0;
        let mut start_gate = Acceptance::default();

        let s0 = start_gate
            .update(
                &id,
                &test_probe(0, 200, 400),
                std::slice::from_ref(&start_island),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            s0.islands[0].span,
            Span {
                start: 200,
                end: 400
            }
        );

        let s_pending = start_gate
            .update(
                &id,
                &test_probe(50, 100, 500),
                std::slice::from_ref(&start_island),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            s_pending.islands[0].span,
            Span {
                start: 100,
                end: 300
            },
            "Start-aligned island must lock left edge to target start 100 during debounce"
        );
    }

    #[test]
    fn switching_alignment_across_segments_with_unchanged_probe_never_hides_main() {
        let id = Identity {
            hwnd: 7,
            generation: 1,
            dpi: 96,
            length_px: 1920,
            thickness_px: 48,
            vertical: false,
        };
        // 左侧安全段较窄（0..280），右侧安全段较宽（1160..1760）
        let probe = Probe {
            identity: id.clone(),
            at_ms: 500,
            occupied: vec![
                Span {
                    start: 280,
                    end: 1160,
                },
                Span {
                    start: 1760,
                    end: 1920,
                },
            ],
            anchors: BTreeMap::from([
                (Anchor::Start, 0),
                (Anchor::Widgets, 0),
                (Anchor::Buttons, 720),
                (Anchor::Tray, 1760),
            ]),
            anchor_spans: BTreeMap::from([(
                Anchor::Buttons,
                Span {
                    start: 280,
                    end: 1160,
                },
            )]),
            alignment: Some(Alignment::Centered),
        };
        let make_main = |anchor: Anchor, edge_align: EdgeAlign| Island {
            id: "main".into(),
            main: true,
            anchor,
            edge_align,
            offset_dip: 0.0,
            min_dip: 104.0,
            preferred_dip: 420.0,
            width: Width::Fixed,
            weight: 1,
            priority: 10,
            members: vec!["cover".into(), "track_text".into()],
        };
        let timer = Island {
            id: "timer".into(),
            main: false,
            anchor: Anchor::Tray,
            edge_align: EdgeAlign::Start,
            offset_dip: -120.0,
            min_dip: 40.0,
            preferred_dip: 100.0,
            width: Width::Fixed,
            weight: 1,
            priority: 1,
            members: vec!["timer".into()],
        };

        let mut gate = Acceptance::default();
        // 1. 初始在左侧窄安全段（被压缩到 280px）
        let left_layout = gate
            .update(
                &id,
                &probe,
                &[make_main(Anchor::Widgets, EdgeAlign::Start), timer.clone()],
            )
            .unwrap()
            .unwrap();
        assert!(left_layout.hidden.is_empty());
        assert_eq!(
            left_layout
                .islands
                .iter()
                .find(|p| p.id == "main")
                .unwrap()
                .span
                .len(),
            280
        );

        // 2. 切到右侧宽安全段，probe.at_ms 保持 500 不变；调用 reset_for_explicit_change 后立即可见且不消失
        gate.reset_for_explicit_change();
        let right_layout = gate
            .update(
                &id,
                &probe,
                &[make_main(Anchor::Tray, EdgeAlign::End), timer.clone()],
            )
            .unwrap()
            .unwrap();
        assert!(
            !right_layout.hidden.contains(&"main".to_owned()),
            "main must never become hidden when switching to right alignment"
        );
        let right_main = right_layout
            .islands
            .iter()
            .find(|p| p.id == "main")
            .unwrap();
        assert!(right_main.span.start >= 1160 && right_main.span.end <= 1760);

        // 3. 连续切回左侧（模拟编辑微工具条再次切换对齐），同样调用 reset_for_explicit_change 立即可见绝不消失
        gate.reset_for_explicit_change();
        let back_left = gate
            .update(
                &id,
                &probe,
                &[make_main(Anchor::Widgets, EdgeAlign::Start), timer],
            )
            .unwrap()
            .unwrap();
        assert!(!back_left.hidden.contains(&"main".to_owned()));
        let back_main = back_left.islands.iter().find(|p| p.id == "main").unwrap();
        assert_eq!(back_main.span.start, 0);
    }
}
