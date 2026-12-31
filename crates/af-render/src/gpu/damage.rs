use crate::{Command, Effect, Frame, Rect};

use super::Scissor;

#[derive(Clone, Copy)]
pub(super) struct History {
    dpi: u32,
    reach: u32,
    unbounded: Option<Rect>,
}

impl History {
    pub(super) fn new(frame: &Frame<'_>, scale: f32) -> Self {
        let mut history = Self {
            dpi: frame.dpi,
            reach: 0,
            unbounded: None,
        };
        for (_, cmd) in &frame.commands {
            if let Command::Layer(layer, child, mask, effect) = cmd {
                let child = Self::new(child, scale);
                let mask = mask.as_ref().map(|mask| Self::new(mask, scale));
                let radius = effect_reach(effect.as_deref(), scale);
                history.reach = history
                    .reach
                    .saturating_add(child.reach)
                    .saturating_add(mask.as_ref().map_or(0, |mask| mask.reach))
                    .saturating_add(radius.unwrap_or_default());
                if radius.is_none()
                    || child.unbounded.is_some()
                    || mask.is_some_and(|mask| mask.unbounded.is_some())
                {
                    history.unbounded = Some(
                        history
                            .unbounded
                            .map_or(layer.bounds, |previous| previous.union(layer.bounds)),
                    );
                }
            }
        }
        history
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DamagePlan {
    Full,
    Empty,
    Partial { write: Scissor, read: Scissor },
}

/// 返回需更新的像素和重建时需要的周围区域。
pub(super) fn regions(
    frame: &Frame<'_>,
    size: [u32; 2],
    old: Option<History>,
    now: History,
) -> DamagePlan {
    let Some(old) = old.filter(|old| old.dpi == now.dpi) else {
        return DamagePlan::Full;
    };
    let Some(mut dirty) = frame.damage else {
        return DamagePlan::Full;
    };
    let reach = old.reach.max(now.reach);
    for bounds in old.unbounded.into_iter().chain(now.unbounded) {
        dirty = dirty.union(bounds);
    }
    let scale = frame.dpi as f32 / 96.;
    let [w, h] = size;
    let x = (dirty.x * scale).floor().clamp(0., w as f32) as u32;
    let y = (dirty.y * scale).floor().clamp(0., h as f32) as u32;
    let right = ((dirty.x + dirty.w) * scale).ceil().clamp(0., w as f32) as u32;
    let bottom = ((dirty.y + dirty.h) * scale).ceil().clamp(0., h as f32) as u32;
    if right <= x || bottom <= y {
        return DamagePlan::Empty;
    }
    let write = expand([x, y, right - x, bottom - y], reach.max(2), size);
    if write == [0, 0, w, h] {
        return DamagePlan::Full;
    }
    // 自定义着色器允许在整个输入纹理取样，输出仍受图层边界约束。
    let read = if now.unbounded.is_some() {
        [0, 0, w, h]
    } else {
        expand(write, reach, size)
    };
    DamagePlan::Partial { write, read }
}

pub(super) fn expand([x, y, w, h]: Scissor, reach: u32, [width, height]: [u32; 2]) -> Scissor {
    let left = x.saturating_sub(reach);
    let top = y.saturating_sub(reach);
    let right = (x + w).saturating_add(reach).min(width);
    let bottom = (y + h).saturating_add(reach).min(height);
    [left, top, right - left, bottom - top]
}

pub(super) fn effect_reach(effect: Option<&Effect>, scale: f32) -> Option<u32> {
    match effect {
        Some(
            Effect::Glass { radius_dip, .. }
            | Effect::Blur { radius_dip, .. }
            | Effect::BlurSaturated { radius_dip, .. }
            | Effect::Bloom { radius_dip, .. },
        ) => {
            let radius = if radius_dip.is_finite() {
                radius_dip.clamp(0., 96.)
            } else {
                0.
            };
            Some(((radius * scale).ceil() as u32).saturating_add(1))
        }
        Some(Effect::Wgsl { .. } | Effect::WgslWithData { .. }) => None,
        None => Some(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;

    #[test]
    fn damage_includes_previous_radius_and_rebuilds_after_dpi_change() {
        let mut frame = Frame::new(96, std::time::Duration::ZERO);
        frame.damage(Rect::new(32., 20., 8., 10.));
        let old = History {
            dpi: 96,
            reach: 7,
            unbounded: None,
        };
        let now = History { reach: 3, ..old };
        let size = [160, 100];
        assert_eq!(
            regions(&frame, size, Some(old), now),
            DamagePlan::Partial {
                write: [25, 13, 22, 24],
                read: [18, 6, 36, 38],
            }
        );
        assert_eq!(
            regions(&frame, size, Some(old), History { dpi: 144, ..now }),
            DamagePlan::Full
        );
        assert_eq!(
            regions(
                &frame,
                size,
                Some(old),
                History {
                    unbounded: Some(Rect::new(80., 20., 8., 10.)),
                    ..now
                },
            ),
            DamagePlan::Partial {
                write: [25, 13, 70, 24],
                read: [0, 0, 160, 100],
            }
        );
    }

    #[test]
    fn off_viewport_damage_returns_empty_plan() {
        let old = History {
            dpi: 96,
            reach: 4,
            unbounded: None,
        };
        let size = [160, 100];

        let mut beyond_right = Frame::new(96, std::time::Duration::ZERO);
        beyond_right.damage(Rect::new(200., 20., 16., 12.));
        assert_eq!(
            regions(&beyond_right, size, Some(old), old),
            DamagePlan::Empty
        );

        let mut before_left = Frame::new(96, std::time::Duration::ZERO);
        before_left.damage(Rect::new(-40., 20., 16., 12.));
        assert_eq!(
            regions(&before_left, size, Some(old), old),
            DamagePlan::Empty
        );
    }
}
