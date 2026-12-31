//! 编辑草稿只在有效释放时替换成员、顺序和几何。

use crate::{Anchor, Identity, Island, Layout, Probe, solve};

pub enum Change {
    Move {
        id: String,
        anchor: Anchor,
        offset_dip: f64,
    },
    MoveAndResize {
        id: String,
        anchor: Anchor,
        offset_dip: f64,
        length_dip: f64,
    },
    Resize {
        id: String,
        length_dip: f64,
    },
    Detach {
        member: String,
        id: String,
        offset_dip: f64,
    },
    Merge {
        id: String,
        index: usize,
    },
}

pub struct Edit {
    identity: Identity,
    original: Vec<Island>,
    draft: Vec<Island>,
}

impl Edit {
    /// 当前预览成员供呈现与命中共用，取消时不影响原始配置。
    pub fn islands(&self) -> &[Island] {
        &self.draft
    }
    pub fn new(identity: Identity, islands: &[Island]) -> Self {
        Self {
            identity,
            original: islands.to_vec(),
            draft: islands.to_vec(),
        }
    }

    /// 每次从原始快照求草稿，避免累计鼠标增量和重复成员。
    pub fn preview(&mut self, change: Change) -> Result<&[Island], String> {
        let mut draft = self.original.clone();
        match change {
            Change::Move {
                id,
                anchor,
                offset_dip,
            } => {
                if id.trim().is_empty() || !offset_dip.is_finite() {
                    return Err("invalid move parameters".into());
                }
                let island = draft
                    .iter_mut()
                    .find(|i| i.id == id)
                    .ok_or("unknown island")?;
                island.anchor = anchor;
                island.offset_dip = offset_dip;
            }
            Change::MoveAndResize {
                id,
                anchor,
                offset_dip,
                length_dip,
            } => {
                if id.trim().is_empty()
                    || !offset_dip.is_finite()
                    || !length_dip.is_finite()
                    || length_dip <= 0.0
                {
                    return Err("invalid move and resize parameters".into());
                }
                let island = draft
                    .iter_mut()
                    .find(|i| i.id == id)
                    .ok_or("unknown island")?;
                island.anchor = anchor;
                island.offset_dip = offset_dip;
                island.preferred_dip = length_dip.max(island.min_dip);
            }
            Change::Resize { id, length_dip } => {
                if id.trim().is_empty() || !length_dip.is_finite() || length_dip <= 0.0 {
                    return Err("invalid resize parameters".into());
                }
                let island = draft
                    .iter_mut()
                    .find(|i| i.id == id)
                    .ok_or("unknown island")?;
                island.preferred_dip = length_dip.max(island.min_dip);
            }
            Change::Detach {
                member,
                id,
                offset_dip,
            } => {
                if id.trim().is_empty() || member.trim().is_empty() || !offset_dip.is_finite() {
                    return Err("invalid detach parameters".into());
                }
                if draft.iter().any(|i| i.id == id) {
                    return Err("duplicate island".into());
                }
                let main = draft.iter_mut().find(|i| i.main).ok_or("missing main")?;
                if main.members.len() < 2 || !main.members.contains(&member) {
                    return Err("cannot detach last member".into());
                }
                main.members.retain(|m| m != &member);
                let mut island = main.clone();
                island.id = id;
                island.main = false;
                island.members = vec![member];
                island.min_dip = 40.0;
                island.preferred_dip = 100.0;
                island.anchor = Anchor::Start;
                island.edge_align = crate::EdgeAlign::Start;
                island.offset_dip = offset_dip;
                draft.push(island);
            }
            Change::Merge { id, index } => {
                if id.trim().is_empty() {
                    return Err("invalid merge parameters".into());
                }
                let n = draft
                    .iter()
                    .position(|i| i.id == id && !i.main)
                    .ok_or("not an independent island")?;
                let island = draft.remove(n);
                let main = draft.iter_mut().find(|i| i.main).ok_or("missing main")?;
                let index = index.min(main.members.len());
                main.members.splice(index..index, island.members);
            }
        }
        self.draft = draft;
        Ok(&self.draft)
    }

    /// 预览与提交共用有效性判定；原本已隐藏的岛不阻断其他岛编辑。
    pub fn layout(&self, probe: &Probe) -> Result<Layout, String> {
        if self.identity != probe.identity {
            return Err("host generation changed".into());
        }
        let layout = solve(probe, &self.draft)?;
        let original = solve(probe, &self.original)?;
        if layout.hidden.iter().any(|id| !original.hidden.contains(id)) {
            return Err("drop does not fit".into());
        }
        Ok(layout)
    }

    /// 取消、无效落点、捕获丢失或身份变化时，调用者直接丢弃本事务。
    pub fn commit(self, probe: &Probe) -> Result<Vec<Island>, String> {
        self.layout(probe)?;
        Ok(self.draft)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EdgeAlign, Span, synthetic_islands};
    use std::collections::BTreeMap;

    #[test]
    fn preview_rejects_non_finite_non_positive_and_blank_ids_without_polluting_draft() {
        let identity = Identity {
            hwnd: 1,
            generation: 1,
            dpi: 96,
            length_px: 1920,
            thickness_px: 48,
            vertical: false,
        };
        let initial = synthetic_islands();
        let mut edit = Edit::new(identity, &initial);
        edit.preview(Change::Move {
            id: "clock".into(),
            anchor: Anchor::Tray,
            offset_dip: -120.0,
        })
        .unwrap();
        let expected = edit.islands().to_vec();
        assert_ne!(expected, initial);

        let mut invalid = vec![
            Change::Move {
                id: String::new(),
                anchor: Anchor::Start,
                offset_dip: 10.0,
            },
            Change::Move {
                id: "   ".into(),
                anchor: Anchor::Start,
                offset_dip: 10.0,
            },
            Change::Resize {
                id: String::new(),
                length_dip: 120.0,
            },
            Change::Resize {
                id: "clock".into(),
                length_dip: 0.0,
            },
            Change::Resize {
                id: "clock".into(),
                length_dip: -10.0,
            },
            Change::Detach {
                member: "lyrics".into(),
                id: "   ".into(),
                offset_dip: 100.0,
            },
            Change::Detach {
                member: "   ".into(),
                id: "lyrics_island".into(),
                offset_dip: 100.0,
            },
            Change::Merge {
                id: String::new(),
                index: 0,
            },
            Change::Merge {
                id: "   ".into(),
                index: 0,
            },
        ];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            invalid.push(Change::Move {
                id: "clock".into(),
                anchor: Anchor::Start,
                offset_dip: bad,
            });
            invalid.push(Change::Resize {
                id: "clock".into(),
                length_dip: bad,
            });
            invalid.push(Change::Detach {
                member: "lyrics".into(),
                id: "lyrics_island".into(),
                offset_dip: bad,
            });
        }

        for change in invalid {
            assert!(edit.preview(change).is_err());
            assert_eq!(edit.islands(), expected.as_slice());
        }
    }

    #[test]
    fn move_and_resize_validates_clamps_and_commits_atomically() {
        let identity = Identity {
            hwnd: 1,
            generation: 1,
            dpi: 96,
            length_px: 1920,
            thickness_px: 48,
            vertical: false,
        };
        let probe = Probe {
            identity: identity.clone(),
            at_ms: 0,
            occupied: Vec::new(),
            anchors: BTreeMap::from([
                (Anchor::Start, 0),
                (Anchor::Widgets, 0),
                (Anchor::Tray, 1920),
            ]),
            anchor_spans: BTreeMap::new(),
            alignment: None,
        };
        let initial = synthetic_islands();
        let mut edit = Edit::new(identity, &initial);

        // 小于最小宽度时夹取到 min_dip，同时更新锚点与偏移。
        let clamped = edit
            .preview(Change::MoveAndResize {
                id: "clock".into(),
                anchor: Anchor::Tray,
                offset_dip: -200.0,
                length_dip: 10.0,
            })
            .unwrap();
        let clock = clamped.iter().find(|i| i.id == "clock").unwrap();
        assert_eq!(clock.anchor, Anchor::Tray);
        assert_eq!(clock.offset_dip, -200.0);
        assert_eq!(clock.preferred_dip, clock.min_dip);
        let expected = edit.islands().to_vec();

        let mut invalid = vec![
            Change::MoveAndResize {
                id: String::new(),
                anchor: Anchor::Start,
                offset_dip: 10.0,
                length_dip: 120.0,
            },
            Change::MoveAndResize {
                id: "   ".into(),
                anchor: Anchor::Start,
                offset_dip: 10.0,
                length_dip: 120.0,
            },
            Change::MoveAndResize {
                id: "missing".into(),
                anchor: Anchor::Start,
                offset_dip: 10.0,
                length_dip: 120.0,
            },
            Change::MoveAndResize {
                id: "clock".into(),
                anchor: Anchor::Start,
                offset_dip: 10.0,
                length_dip: 0.0,
            },
            Change::MoveAndResize {
                id: "clock".into(),
                anchor: Anchor::Start,
                offset_dip: 10.0,
                length_dip: -10.0,
            },
        ];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            invalid.push(Change::MoveAndResize {
                id: "clock".into(),
                anchor: Anchor::Start,
                offset_dip: bad,
                length_dip: 120.0,
            });
            invalid.push(Change::MoveAndResize {
                id: "clock".into(),
                anchor: Anchor::Start,
                offset_dip: 10.0,
                length_dip: bad,
            });
        }
        for change in invalid {
            assert!(edit.preview(change).is_err());
            assert_eq!(edit.islands(), expected.as_slice());
        }

        let preview = edit
            .preview(Change::MoveAndResize {
                id: "clock".into(),
                anchor: Anchor::Tray,
                offset_dip: -240.0,
                length_dip: 140.0,
            })
            .unwrap()
            .to_vec();
        let clock = preview.iter().find(|i| i.id == "clock").unwrap();
        assert_eq!(clock.anchor, Anchor::Tray);
        assert_eq!(clock.offset_dip, -240.0);
        assert_eq!(clock.preferred_dip, 140.0);

        let layout = edit.layout(&probe).unwrap();
        assert!(layout.hidden.is_empty());
        let placed = layout.islands.iter().find(|p| p.id == "clock").unwrap();
        assert_eq!(
            placed.span,
            Span {
                start: 1680,
                end: 1820
            }
        );

        let committed = edit.commit(&probe).unwrap();
        assert_eq!(committed, preview);
    }

    #[test]
    fn detach_from_end_aligned_main_forces_start_edge_align_and_commits() {
        let identity = Identity {
            hwnd: 1,
            generation: 1,
            dpi: 96,
            length_px: 1920,
            thickness_px: 48,
            vertical: false,
        };
        let probe = Probe {
            identity: identity.clone(),
            at_ms: 0,
            occupied: Vec::new(),
            anchors: BTreeMap::from([
                (Anchor::Start, 0),
                (Anchor::Widgets, 0),
                (Anchor::Tray, 1920),
            ]),
            anchor_spans: BTreeMap::new(),
            alignment: None,
        };
        let initial = vec![Island {
            id: "main".into(),
            main: true,
            anchor: Anchor::Tray,
            edge_align: EdgeAlign::End,
            offset_dip: -16.0,
            min_dip: 104.0,
            preferred_dip: 320.0,
            width: crate::Width::Fixed,
            weight: 1,
            priority: 0,
            members: vec!["cover".into(), "track_text".into(), "metrics".into()],
        }];
        let mut edit = Edit::new(identity, &initial);
        let draft = edit
            .preview(Change::Detach {
                member: "metrics".into(),
                id: "detached-metrics".into(),
                offset_dip: 120.0,
            })
            .unwrap();
        assert_eq!(draft.len(), 2);
        let detached = draft.iter().find(|i| i.id == "detached-metrics").unwrap();
        assert!(!detached.main);
        assert_eq!(detached.anchor, Anchor::Start);
        assert_eq!(detached.edge_align, EdgeAlign::Start);
        assert_eq!(detached.members, vec!["metrics"]);
        let main = draft.iter().find(|i| i.main).unwrap();
        assert_eq!(main.members, vec!["cover", "track_text"]);
        assert!(main.min_dip <= main.preferred_dip);

        let committed = edit.commit(&probe).unwrap();
        assert_eq!(committed.len(), 2);
        assert!(committed.iter().any(|i| i.id == "detached-metrics"));
    }
}
