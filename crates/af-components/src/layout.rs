use std::collections::BTreeSet;

use af_taskbar::{Anchor, Width};
use serde::{Deserialize, Serialize};

use crate::{Localized, Mode, STEP_DIP, Unit};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub unit: Unit,
    pub visible: bool,
    pub steps: u8,
}

impl Block {
    fn recommended(unit: Unit, mode: Mode, visible: bool) -> Self {
        Self {
            unit,
            visible,
            steps: unit.spec().bounds(mode).unwrap().default,
        }
    }
}

/// 任务栏岛双物种尺寸分类宪法：
/// - `VariableFlow`（物种 A）：变长文本流岛（如媒体栏），保留自动宽阻尼伸缩与手动左右调宽把手；
/// - `FixedStructure`（物种 B）：固定信息结构岛（独立性能监控岛、独立计时器岛），
///   宽度由结构/挡位严丝合缝计算，编辑态隐藏左右无极拉宽把手。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum IslandSizeSpecies {
    VariableFlow,
    FixedStructure,
}

/// 判断给定任务栏岛成员列表是否属于物种 B（纯固定结构插件岛：仅含 `metrics` / `timer`）。
pub fn is_fixed_structure_members(members: &[String]) -> bool {
    !members.is_empty()
        && members
            .iter()
            .all(|m| matches!(m.as_str(), "metrics" | "timer"))
}

/// 按任务栏岛可见模块判定其双物种尺寸分类。
pub fn island_size_species(blocks: &[Block]) -> IslandSizeSpecies {
    let mut has_visible = false;
    let mut all_fixed = true;
    for block in blocks.iter().filter(|b| b.visible) {
        has_visible = true;
        if !matches!(block.unit, Unit::Metrics | Unit::Timer) {
            all_fixed = false;
            break;
        }
    }
    if has_visible && all_fixed {
        IslandSizeSpecies::FixedStructure
    } else {
        IslandSizeSpecies::VariableFlow
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Island {
    pub id: String,
    pub anchor: Anchor,
    pub offset_dip: i32,
    pub priority: i32,
    pub width: Width,
    pub blocks: Vec<Block>,
}

impl Island {
    pub fn width_dip(&self) -> u32 {
        visible_width(&self.blocks) * u32::from(STEP_DIP)
    }

    pub fn size_species(&self) -> IslandSizeSpecies {
        island_size_species(&self.blocks)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Surface {
    Taskbar { islands: Vec<Island> },
    DesktopCard { slots: Vec<Block> },
    Floating { slots: Vec<Block> },
}

impl Surface {
    pub fn mode(&self) -> Mode {
        match self {
            Self::Taskbar { .. } => Mode::Taskbar,
            Self::DesktopCard { .. } => Mode::DesktopCard,
            Self::Floating { .. } => Mode::Floating,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub preset: PresetId,
    pub edited: bool,
    pub surface: Surface,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetId {
    MediaBar,
    MediaCard,
    FloatingMediaBar,
}

impl PresetId {
    pub const ALL: [Self; 3] = [Self::MediaBar, Self::MediaCard, Self::FloatingMediaBar];

    pub const fn recommended(mode: Mode) -> Self {
        match mode {
            Mode::Taskbar => Self::MediaBar,
            Mode::DesktopCard => Self::MediaCard,
            Mode::Floating => Self::FloatingMediaBar,
        }
    }

    pub const fn mode(self) -> Mode {
        match self {
            Self::MediaBar => Mode::Taskbar,
            Self::MediaCard => Mode::DesktopCard,
            Self::FloatingMediaBar => Mode::Floating,
        }
    }

    pub const fn name(self) -> Localized {
        match self {
            Self::MediaBar => ["媒体栏", "媒體列", "Media bar", "Thanh phát nhạc"],
            Self::MediaCard => ["媒体卡", "媒體卡", "Media card", "Thẻ phát nhạc"],
            Self::FloatingMediaBar => [
                "悬浮媒体栏",
                "浮動媒體列",
                "Floating media bar",
                "Thanh phát nổi",
            ],
        }
    }

    pub fn materialize(self) -> Layout {
        let mode = self.mode();
        let taskbar_blocks = || {
            TASKBAR_MEDIA_BAR
                .iter()
                .map(|&unit| Block::recommended(unit, mode, true))
                .collect()
        };
        let floating_blocks = || {
            FLOATING_MEDIA_BAR
                .iter()
                .map(|&unit| Block::recommended(unit, mode, true))
                .collect()
        };
        let surface = match self {
            Self::MediaBar => Surface::Taskbar {
                islands: vec![Island {
                    id: "main".into(),
                    anchor: Anchor::Widgets,
                    offset_dip: 0,
                    priority: 0,
                    width: Width::Fixed,
                    blocks: taskbar_blocks(),
                }],
            },
            Self::MediaCard => Surface::DesktopCard {
                slots: CARD_SLOTS
                    .iter()
                    .map(|&(unit, _, _, visible)| Block::recommended(unit, mode, visible))
                    .collect(),
            },
            Self::FloatingMediaBar => Surface::Floating {
                slots: floating_blocks(),
            },
        };
        Layout {
            preset: self,
            edited: false,
            surface,
        }
    }
}

const TASKBAR_MEDIA_BAR: [Unit; 5] = [
    Unit::Cover,
    Unit::TrackText,
    Unit::Lyrics,
    Unit::Spectrum,
    Unit::QuickLaunch,
];
const FLOATING_MEDIA_BAR: [Unit; 4] =
    [Unit::Cover, Unit::TrackText, Unit::Progress, Unit::Playback];
const CARD_WIDTH: u8 = 9;
// 单元、起始行、占用行数、默认显隐。列按同一行的挡位顺序计算。
const CARD_SLOTS: [(Unit, u8, u8, bool); 7] = [
    (Unit::Cover, 0, 2, true),
    (Unit::TrackText, 0, 2, true),
    (Unit::Playback, 0, 2, true),
    (Unit::Clock, 2, 1, false),
    (Unit::Progress, 2, 1, true),
    (Unit::Lyrics, 3, 1, false),
    (Unit::Metrics, 4, 1, false),
];

/// 根据固定槽位和挡位计算桌面卡片几何。
pub fn card_geometry(slots: &[Block]) -> Result<CardGeometry, LayoutError> {
    exact_slots(slots, CARD_SLOTS.map(|slot| slot.0), Mode::DesktopCard)?;
    let mut width_by_row = [0; 5];
    let mut geometry = CardGeometry {
        width: CARD_WIDTH,
        height: 0,
        slots: Vec::new(),
    };
    for (block, &(_, row, rows, _)) in slots.iter().zip(&CARD_SLOTS) {
        let col = &mut width_by_row[usize::from(row)];
        if block.visible {
            if *col + block.steps > CARD_WIDTH {
                return Err(LayoutError::Capacity);
            }
            geometry.height = geometry.height.max(row + rows);
            geometry.slots.push(SlotGeometry {
                unit: block.unit,
                col: *col,
                row,
                steps: block.steps,
                rows,
            });
        }
        // 隐藏槽位保留横向位置。整行隐藏时不增加高度。
        *col += block.steps;
    }
    Ok(geometry)
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct CardGeometry {
    pub width: u8,
    pub height: u8,
    pub slots: Vec<SlotGeometry>,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct SlotGeometry {
    pub unit: Unit,
    pub col: u8,
    pub row: u8,
    pub steps: u8,
    pub rows: u8,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutError {
    PresetMode,
    Islands,
    Slots,
    UnsupportedUnit,
    DuplicateUnit,
    StepBounds,
    NoVisibleBlock,
    Capacity,
}

impl Layout {
    /// 运行时可以额外传入当前的可用安全段容量。静态设置不受瞬时窗口尺寸影响。
    pub fn validate(&self, available_steps: Option<u16>) -> Result<(), LayoutError> {
        if self.preset.mode() != self.surface.mode() {
            return Err(LayoutError::PresetMode);
        }
        match &self.surface {
            Surface::Taskbar { islands } => validate_islands(islands, available_steps),
            Surface::DesktopCard { slots } => card_geometry(slots).map(|_| ()),
            Surface::Floating { slots } => exact_slots(slots, FLOATING_MEDIA_BAR, Mode::Floating),
        }
    }

    pub fn normalize(&mut self) -> Result<(), LayoutError> {
        self.validate(None)?;
        if !self.edited {
            *self = self.preset.materialize();
        }
        Ok(())
    }
}

fn validate_islands(islands: &[Island], available_steps: Option<u16>) -> Result<(), LayoutError> {
    if islands.first().is_none_or(|island| island.id != "main") {
        return Err(LayoutError::Islands);
    }
    let mut ids = BTreeSet::new();
    for (index, island) in islands.iter().enumerate() {
        if island.id.is_empty()
            || island.id.len() > 64
            || !island
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || !ids.insert(&island.id)
            || !(-32768..=32768).contains(&island.offset_dip)
            || (index != 0 && island.blocks.len() != 1)
        {
            return Err(LayoutError::Islands);
        }
    }
    validate_blocks(
        islands.iter().flat_map(|island| &island.blocks),
        Mode::Taskbar,
    )?;
    if let Some(available) = available_steps
        && islands
            .iter()
            .any(|island| visible_width(&island.blocks) > u32::from(available))
    {
        return Err(LayoutError::Capacity);
    }
    Ok(())
}

fn visible_width(blocks: &[Block]) -> u32 {
    let mut media_width = 0u32;
    let mut shared_text_lyrics = 0u32;
    let mut quick_launch_width = 0u32;
    for block in blocks.iter().filter(|block| block.visible) {
        let steps = u32::from(block.steps);
        match block.unit {
            // 曲目信息与逐字歌词共享同一块主文字槽位，按较宽者计宽避免双倍占位。
            Unit::TrackText | Unit::Lyrics => {
                shared_text_lyrics = shared_text_lyrics.max(steps);
            }
            // 无媒体快启仅在空闲态呈现，不与播放态组件叠加宽度。
            Unit::QuickLaunch => {
                quick_launch_width = quick_launch_width.max(steps);
            }
            _ => {
                media_width += steps;
            }
        }
    }
    (media_width + shared_text_lyrics).max(quick_launch_width)
}

fn exact_slots(
    slots: &[Block],
    order: impl IntoIterator<Item = Unit>,
    mode: Mode,
) -> Result<(), LayoutError> {
    if slots.iter().map(|block| block.unit).ne(order) {
        return Err(LayoutError::Slots);
    }
    validate_blocks(slots, mode)
}

fn validate_blocks<'a>(
    blocks: impl IntoIterator<Item = &'a Block>,
    mode: Mode,
) -> Result<(), LayoutError> {
    let mut seen = BTreeSet::new();
    let mut visible = false;
    for block in blocks {
        let bounds = block
            .unit
            .spec()
            .bounds(mode)
            .ok_or(LayoutError::UnsupportedUnit)?;
        if !bounds.contains(block.steps) {
            return Err(LayoutError::StepBounds);
        }
        if !seen.insert(block.unit) {
            return Err(LayoutError::DuplicateUnit);
        }
        visible |= block.visible;
    }
    if visible {
        Ok(())
    } else {
        Err(LayoutError::NoVisibleBlock)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{Behavior, CATALOG, PropertyId, PropertyKind, normalize_behavior};

    #[test]
    fn catalog_and_presets_cover_modes_bounds_and_languages() {
        let mut ids = BTreeSet::new();
        for spec in CATALOG {
            assert_eq!(spec, *spec.id.spec());
            assert!(ids.insert(spec.id));
            assert!(!spec.icon.is_empty());
            assert!(
                spec.name
                    .iter()
                    .chain(&spec.description)
                    .all(|s| !s.is_empty())
            );
            for bounds in Mode::ALL.into_iter().filter_map(|mode| spec.bounds(mode)) {
                assert!(bounds.min > 0 && bounds.contains(bounds.default));
            }
            for property in spec.properties {
                assert!(property.name.iter().all(|name| !name.is_empty()));
                if let PropertyKind::Choice { default, options } = property.kind {
                    assert!(options.iter().any(|option| option.id == default));
                    assert!(
                        options
                            .iter()
                            .flat_map(|option| option.name)
                            .all(|name| !name.is_empty())
                    );
                }
            }
        }
        for preset in PresetId::ALL {
            assert_eq!(preset.materialize().validate(None), Ok(()));
            assert!(preset.name().iter().all(|name| !name.is_empty()));
        }
    }

    #[test]
    fn taskbar_detach_keeps_unique_blocks_and_checks_capacity() {
        let mut layout = PresetId::MediaBar.materialize();
        let Surface::Taskbar { islands } = &mut layout.surface else {
            unreachable!()
        };
        assert_eq!(islands[0].width_dip(), 320);
        let mut detached = islands[0].clone();
        detached.id = "spectrum".into();
        // 移除 Spectrum（默认 2 挡）独立成岛，主岛 6 挡，副岛 2 挡。
        let spectrum_idx = islands[0]
            .blocks
            .iter()
            .position(|b| b.unit == Unit::Spectrum)
            .unwrap();
        detached.blocks = vec![islands[0].blocks.remove(spectrum_idx)];
        islands.push(detached);
        assert_eq!(layout.validate(Some(6)), Ok(()));
        assert_eq!(layout.validate(Some(5)), Err(LayoutError::Capacity));
        let Surface::Taskbar { islands } = &mut layout.surface else {
            unreachable!()
        };
        let duplicate = islands[1].blocks[0];
        islands[0].blocks.push(duplicate);
        assert_eq!(layout.validate(None), Err(LayoutError::DuplicateUnit));
    }

    #[test]
    fn legacy_four_block_taskbar_layout_remains_valid() {
        let legacy = Layout {
            preset: PresetId::MediaBar,
            edited: true,
            surface: Surface::Taskbar {
                islands: vec![Island {
                    id: "main".into(),
                    anchor: Anchor::Widgets,
                    offset_dip: 0,
                    priority: 0,
                    width: Width::Fixed,
                    blocks: vec![
                        Block::recommended(Unit::Cover, Mode::Taskbar, true),
                        Block::recommended(Unit::TrackText, Mode::Taskbar, true),
                        Block::recommended(Unit::Progress, Mode::Taskbar, true),
                        Block::recommended(Unit::Playback, Mode::Taskbar, true),
                    ],
                }],
            },
        };
        assert_eq!(legacy.validate(None), Ok(()));
        let Surface::Taskbar { islands } = &legacy.surface else {
            unreachable!()
        };
        assert_eq!(islands[0].width_dip(), 280);
    }

    #[test]
    fn idle_only_quick_launch_keeps_its_own_width() {
        let island = Island {
            id: "main".into(),
            anchor: Anchor::Widgets,
            offset_dip: 0,
            priority: 0,
            width: Width::Fixed,
            blocks: vec![Block::recommended(Unit::QuickLaunch, Mode::Taskbar, true)],
        };
        assert_eq!(island.width_dip(), 40);
    }

    #[test]
    fn card_reflows_width_and_height_inside_fixed_rows() {
        let Surface::DesktopCard { mut slots } = PresetId::MediaCard.materialize().surface else {
            unreachable!()
        };
        let geometry = card_geometry(&slots).unwrap();
        assert_eq!(
            (geometry.width, geometry.height, geometry.slots.len()),
            (9, 3, 4)
        );
        slots[0].steps = 3;
        assert_eq!(card_geometry(&slots), Err(LayoutError::Capacity));
        slots[1].steps = 3;
        slots[6].visible = true;
        let geometry = card_geometry(&slots).unwrap();
        assert_eq!(geometry.slots[1].col, 3);
        assert_eq!(geometry.height, 5);
        slots.swap(0, 1);
        assert_eq!(card_geometry(&slots), Err(LayoutError::Slots));
    }

    #[test]
    fn behavior_validates_before_removing_explicit_defaults() {
        let mut behavior = Behavior::from([(
            Unit::Cover,
            BTreeMap::from([
                (PropertyId::HoverEffect, "zoom".into()),
                (PropertyId::ClickAction, "next".into()),
            ]),
        )]);
        normalize_behavior(&mut behavior).unwrap();
        assert_eq!(behavior[&Unit::Cover].len(), 1);
        behavior
            .get_mut(&Unit::Cover)
            .unwrap()
            .insert(PropertyId::Steps, "2".into());
        assert!(normalize_behavior(&mut behavior).is_err());
    }
}
