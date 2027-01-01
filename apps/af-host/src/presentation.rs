//! 同一帧的岛体、外置手柄和组件示意几何；坐标为宿主客户区物理像素。

use af_taskbar::{Island, Layout};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn radius(self) -> i32 {
        self.w.min(self.h) / 4
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Component {
    pub member: String,
    pub rect: Rect,
    pub kind: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub id: String,
    pub body: Rect,
    pub move_handle: Option<Rect>,
    pub resize_handle: Option<Rect>,
    pub components: Vec<Component>,
    vertical: bool,
}

impl View {
    /// 手柄的透明连接区允许鼠标从岛体移到手柄，不改变主轴分配。
    pub fn regions(&self) -> Vec<Rect> {
        let mut regions = vec![self.body];
        if let Some(mut handle) = self.move_handle {
            if self.vertical {
                handle.w = self.body.x - handle.x + 1;
            } else {
                handle.h = self.body.y - handle.y + 1;
            }
            regions.push(handle);
        }
        if let Some(mut handle) = self.resize_handle {
            if self.vertical {
                handle.w += handle.x - (self.body.x + self.body.w) + 1;
                handle.x = self.body.x + self.body.w - 1;
            } else {
                handle.h += handle.y - (self.body.y + self.body.h) + 1;
                handle.y = self.body.y + self.body.h - 1;
            }
            regions.push(handle);
        }
        regions
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.regions().iter().any(|r| r.contains(x, y))
    }
}

pub fn views(layout: &Layout, islands: &[Island], hovered: Option<&str>) -> Vec<View> {
    let scale = f64::from(layout.identity.dpi) / 96.0;
    let dip = |v: f64| (v * scale).round() as i32;
    let cross = layout.identity.thickness_px;
    let thickness = dip(40.0).min((cross - dip(6.0)).max(4));
    let inset = (cross - thickness) / 2;
    let vertical = layout.identity.vertical;
    let rect = |start, end, c0, c1| {
        if vertical {
            Rect {
                x: c0,
                y: start,
                w: c1 - c0,
                h: end - start,
            }
        } else {
            Rect {
                x: start,
                y: c0,
                w: end - start,
                h: c1 - c0,
            }
        }
    };
    layout
        .islands
        .iter()
        .filter_map(|placement| {
            let spec = islands.iter().find(|i| i.id == placement.id)?;
            let pad = dip(4.0).min((placement.span.len() - 1) / 2).max(0);
            let start = placement.span.start + pad;
            let end = placement.span.end - pad;
            let body = rect(start, end, inset, inset + thickness);
            let grip_width = dip(24.0).min(end - start);
            let grip_height = dip(7.0).min((inset - 1).max(0));
            let center = (start + end) / 2;
            let show = hovered == Some(spec.id.as_str()) && grip_height > 0;
            let resizable = !af_components::is_fixed_structure_members(&spec.members);
            let move_handle = show.then(|| {
                rect(
                    center - grip_width / 2,
                    center - grip_width / 2 + grip_width,
                    inset - grip_height - 1,
                    inset - 1,
                )
            });
            let resize_handle = (show && resizable).then(|| {
                rect(
                    end - grip_width,
                    end,
                    inset + thickness + 1,
                    inset + thickness + 1 + grip_height,
                )
            });
            let weights: Vec<_> = spec
                .members
                .iter()
                .map(|m| match m.as_str() {
                    "media" => 3,
                    "lyrics" => 2,
                    _ => 2,
                })
                .collect();
            let total = weights.iter().sum::<i32>().max(1);
            let content_start = start + dip(5.0).min((end - start) / 4);
            let content_end = end - dip(5.0).min((end - start) / 4);
            let mut cursor = content_start;
            let mut used = 0;
            let components = spec
                .members
                .iter()
                .zip(weights)
                .map(|(member, weight)| {
                    used += weight;
                    let next = content_start + (content_end - content_start) * used / total;
                    let component = Component {
                        member: member.clone(),
                        rect: rect(cursor, next, inset + dip(3.0), inset + thickness - dip(3.0)),
                        kind: match member.as_str() {
                            "media" => 3,
                            "lyrics" => 4,
                            "clock" => 5,
                            "metrics" => 6,
                            _ => 4,
                        },
                    };
                    cursor = next;
                    component
                })
                .collect();
            Some(View {
                id: spec.id.clone(),
                body,
                move_handle,
                resize_handle,
                components,
                vertical,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hovering_does_not_reserve_content_space_and_handles_remain_outside() {
        let fixture: af_taskbar::Fixture = serde_json::from_str(include_str!(
            "../../../crates/af-taskbar/fixtures/fragmented.json"
        ))
        .unwrap();
        let mut layout = af_taskbar::replay(&fixture).unwrap();
        for dpi in [96, 120, 144, 192] {
            for vertical in [false, true] {
                layout.identity.dpi = dpi;
                layout.identity.thickness_px = 48 * dpi as i32 / 96;
                layout.identity.vertical = vertical;
                let idle = views(&layout, &fixture.islands, None);
                let active = views(&layout, &fixture.islands, Some("main"));
                for (a, b) in idle.iter().zip(&active) {
                    assert_eq!(a.body, b.body);
                    assert_eq!(a.components, b.components);
                    if a.id != "main" {
                        assert!(b.move_handle.is_none());
                        continue;
                    }
                    let grip = b.move_handle.unwrap();
                    assert!(!a.body.contains(grip.x + grip.w / 2, grip.y + grip.h / 2));
                    let placement = layout.islands.iter().find(|p| p.id == a.id).unwrap();
                    for region in b.regions() {
                        let (start, end, cross_start, cross_end) = if vertical {
                            (region.y, region.y + region.h, region.x, region.x + region.w)
                        } else {
                            (region.x, region.x + region.w, region.y, region.y + region.h)
                        };
                        assert!(start >= placement.span.start && end <= placement.span.end);
                        assert!(cross_start >= 0 && cross_end <= layout.identity.thickness_px);
                    }
                }
            }
        }
        let mut edit =
            af_taskbar::edit::Edit::new(fixture.probe.identity.clone(), &fixture.islands);
        edit.preview(af_taskbar::edit::Change::Merge {
            id: "clock".into(),
            index: 1,
        })
        .unwrap();
        let merged = edit.layout(&fixture.probe).unwrap();
        let merged_views = views(&merged, edit.islands(), None);
        assert_eq!(merged_views.len(), 2);
        let main = merged_views.iter().find(|v| v.id == "main").unwrap();
        assert_eq!(
            main.components
                .iter()
                .map(|c| c.member.as_str())
                .collect::<Vec<_>>(),
            vec!["media", "clock", "lyrics"]
        );
    }
}
