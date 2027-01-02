//! 桌面计时卡片快捷预设、自定义任务标签循环与正计时计次（Lap）记录器（零 Win32 依赖）。

pub(in crate::native) const QUICK_PRESET_COUNT: usize = 4;
pub(in crate::native) const QUICK_PRESET_MINUTES: [u16; QUICK_PRESET_COUNT] = [5, 15, 25, 45];
pub(in crate::native) const QUICK_PRESET_LABELS: [&str; QUICK_PRESET_COUNT] =
    ["5m", "15m", "25m", "45m"];

/// 预设自定义任务标签（首项为空，表示清除标签）。
pub(in crate::native) const PRESET_TASK_LABELS: [&str; 5] = ["", "专注", "休息", "会议", "泡茶"];

const MAX_LAPS: usize = 100;

/// 循环切换下一个预设任务标签；若当前为自定义文本则从首个非空预设开始。
pub(in crate::native) fn next_task_label(current: &str) -> &'static str {
    let trimmed = current.trim();
    match PRESET_TASK_LABELS.iter().position(|&l| l == trimmed) {
        Some(idx) => PRESET_TASK_LABELS[(idx + 1) % PRESET_TASK_LABELS.len()],
        None => PRESET_TASK_LABELS[1],
    }
}

/// 格式化单圈/总时间（低于 1 小时显示 `MM:SS.d`，超过 1 小时显示 `H:MM:SS`）。
pub(in crate::native) fn format_lap_time(ms: u64) -> String {
    let total_tenths = ms / 100;
    let total_secs = total_tenths / 10;
    if total_secs < 3_600 {
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        let tenths = total_tenths % 10;
        format!("{mins:02}:{secs:02}.{tenths}")
    } else {
        let hours = total_secs / 3_600;
        let mins = (total_secs % 3_600) / 60;
        let secs = total_secs % 60;
        format!("{hours}:{mins:02}:{secs:02}")
    }
}

/// 单条计次记录（最新计次排在列表最前渲染，预格式化文本避免每帧分配）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) struct LapEntry {
    pub index: u32,
    pub total_ms: u64,
    pub split_ms: u64,
    pub index_text: String,
    pub total_text: String,
    pub split_text: String,
}

impl LapEntry {
    pub(in crate::native) fn new(index: u32, total_ms: u64, split_ms: u64) -> Self {
        Self {
            index,
            total_ms,
            split_ms,
            index_text: format!("#{index:02}"),
            total_text: format_lap_time(total_ms),
            split_text: format!("+{}", format_lap_time(split_ms)),
        }
    }
}

/// 桌面计时卡片正计时计次状态机。
#[derive(Clone, Debug, Default)]
pub(in crate::native) struct LapRecorder {
    entries: Vec<LapEntry>,
    scroll_dip: f32,
    max_scroll_dip: f32,
}

impl LapRecorder {
    pub(in crate::native) fn record(&mut self, live_elapsed_ms: u64) -> LapEntry {
        let prev_total = self.entries.first().map_or(0, |e| e.total_ms);
        let split_ms = live_elapsed_ms.saturating_sub(prev_total);
        let index = self
            .entries
            .first()
            .map_or(1, |e| e.index.saturating_add(1));
        let entry = LapEntry::new(index, live_elapsed_ms, split_ms);
        self.entries.insert(0, entry.clone());
        if self.entries.len() > MAX_LAPS {
            self.entries.truncate(MAX_LAPS);
        }
        // 记录新圈后平滑回到顶部看到最新记录。
        self.scroll_dip = 0.0;
        entry
    }

    pub(in crate::native) fn clear(&mut self) {
        self.entries.clear();
        self.scroll_dip = 0.0;
        self.max_scroll_dip = 0.0;
    }

    pub(in crate::native) fn entries(&self) -> &[LapEntry] {
        &self.entries
    }

    #[cfg(test)]
    pub(in crate::native) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(in crate::native) const fn scroll_dip(&self) -> f32 {
        self.scroll_dip
    }

    pub(in crate::native) fn set_max_scroll_dip(&mut self, max_scroll: f32) {
        self.max_scroll_dip = if max_scroll.is_finite() {
            max_scroll.max(0.0)
        } else {
            0.0
        };
        self.scroll_dip = self.scroll_dip.clamp(0.0, self.max_scroll_dip);
    }

    pub(in crate::native) fn scroll_by(&mut self, delta_dip: f32) -> bool {
        if !delta_dip.is_finite() || self.max_scroll_dip <= 0.0 {
            return false;
        }
        let next = (self.scroll_dip + delta_dip).clamp(0.0, self.max_scroll_dip);
        if (next - self.scroll_dip).abs() > 0.25 {
            self.scroll_dip = next;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lap_recorder_computes_splits_newest_first_clamps_and_clears() {
        let mut rec = LapRecorder::default();
        assert!(rec.is_empty());

        let first = rec.record(12_340);
        assert_eq!(first.index, 1);
        assert_eq!(first.total_ms, 12_340);
        assert_eq!(first.split_ms, 12_340);

        let second = rec.record(27_890);
        assert_eq!(second.index, 2);
        assert_eq!(second.total_ms, 27_890);
        assert_eq!(second.split_ms, 15_550);
        assert_eq!(rec.entries()[0], second);
        assert_eq!(rec.entries()[1], first);

        // 防止单调时钟回退时下溢
        let third = rec.record(20_000);
        assert_eq!(third.split_ms, 0);

        rec.set_max_scroll_dip(48.0);
        assert!(rec.scroll_by(24.0));
        assert_eq!(rec.scroll_dip(), 24.0);
        assert!(rec.scroll_by(100.0));
        assert_eq!(rec.scroll_dip(), 48.0);
        assert!(!rec.scroll_by(10.0));

        rec.clear();
        assert!(rec.is_empty());
        assert_eq!(rec.scroll_dip(), 0.0);
    }

    #[test]
    fn format_lap_time_and_task_label_cycle() {
        assert_eq!(format_lap_time(0), "00:00.0");
        assert_eq!(format_lap_time(12_340), "00:12.3");
        assert_eq!(format_lap_time(3_599_900), "59:59.9");
        assert_eq!(format_lap_time(3_600_000), "1:00:00");

        assert_eq!(next_task_label(""), "专注");
        assert_eq!(next_task_label("专注"), "休息");
        assert_eq!(next_task_label("泡茶"), "");
        assert_eq!(next_task_label("自定义"), "专注");
    }
}
