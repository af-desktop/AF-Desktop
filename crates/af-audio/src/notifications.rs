//! 音频端点属性通知过滤与突发合并策略。

/// 标识一个 Windows 音频端点属性键。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PropertyKey {
    pub format_id: u128,
    pub property_id: u32,
}

/// WASAPI 环回采集启停时对所有端点发出的未公开生命周期属性格式 ID。
pub const CAPTURE_STATE_FORMAT_ID: u128 = 0xc4f6b0fa_fd32_4c99_8050_8f8a193a7e48;

/// 与 [`CAPTURE_STATE_FORMAT_ID`] 配对的属性序号。
pub const CAPTURE_STATE_PROPERTY_ID: u32 = 3;

/// 属性通知突发合并窗口（毫秒）。
pub const PROPERTY_COALESCE_WINDOW_MS: u64 = 200;

/// 该属性通知是否由环回采集启停自身产生、应被忽略。
pub fn is_capture_state(key: PropertyKey) -> bool {
    key.format_id == CAPTURE_STATE_FORMAT_ID && key.property_id == CAPTURE_STATE_PROPERTY_ID
}

/// 该属性变化是否需要让音频平台触发重新解析。
pub fn should_invalidate(key: PropertyKey) -> bool {
    !is_capture_state(key)
}

/// 一次待处理的平台失效事件。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Invalidation {
    pub version: u64,
    pub cancel_pending: bool,
}

/// 合并同一突发内的属性通知；显式端点事件立即发布并清除挂起窗口。
#[derive(Debug, Default)]
pub struct Coalescer {
    raw_version: u64,
    published_version: u64,
    pending_deadline_ms: Option<u64>,
}

impl Coalescer {
    /// 已接收到的最近一次有效通知代际（包含尚未跨出合并窗口的属性变化）。
    pub fn raw_version(&self) -> u64 {
        self.raw_version
    }

    /// 最近一次已对外发布的代际。
    pub fn published_version(&self) -> u64 {
        self.published_version
    }

    /// 若存在挂起的合并窗口，返回其到期的单调时钟毫秒数。
    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.pending_deadline_ms
    }

    /// 显式失效（设备增删/状态/默认变化）不合并，立即发布并取消旧属性合并定时器。
    pub fn invalidate(&mut self, cancel_pending: bool) -> Invalidation {
        self.raw_version = self.raw_version.wrapping_add(1);
        self.pending_deadline_ms = None;
        self.published_version = self.raw_version;
        Invalidation {
            version: self.published_version,
            cancel_pending,
        }
    }

    /// 记录一次属性变化；采集生命周期属性被忽略，其余属性按固定 200 ms 窗口合并。
    /// 返回本次挂起窗口的到期时间（已存在窗口时保持原有到期时间）。
    pub fn property_changed(&mut self, key: PropertyKey, now_ms: u64) -> Option<u64> {
        if !should_invalidate(key) {
            return None;
        }
        self.raw_version = self.raw_version.wrapping_add(1);
        if self.pending_deadline_ms.is_none() {
            self.pending_deadline_ms = Some(now_ms.saturating_add(PROPERTY_COALESCE_WINDOW_MS));
        }
        self.pending_deadline_ms
    }

    /// 到期后取出合并后的失效发布；未到期或无挂起属性变化时返回 `None`。
    pub fn take_due(&mut self, now_ms: u64) -> Option<Invalidation> {
        let deadline = self.pending_deadline_ms?;
        if now_ms < deadline {
            return None;
        }
        self.pending_deadline_ms = None;
        self.published_version = self.raw_version;
        Some(Invalidation {
            version: self.published_version,
            cancel_pending: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHER_FORMAT_ID: u128 = 0x11111111_2222_3333_4444_555555555555;

    #[test]
    fn capture_lifecycle_property_is_ignored() {
        let key = PropertyKey {
            format_id: CAPTURE_STATE_FORMAT_ID,
            property_id: CAPTURE_STATE_PROPERTY_ID,
        };
        assert!(is_capture_state(key));
        assert!(!should_invalidate(key));
    }

    #[test]
    fn other_endpoint_property_still_invalidates() {
        let same_format_other_id = PropertyKey {
            format_id: CAPTURE_STATE_FORMAT_ID,
            property_id: 2,
        };
        let other_format = PropertyKey {
            format_id: OTHER_FORMAT_ID,
            property_id: CAPTURE_STATE_PROPERTY_ID,
        };
        assert!(!is_capture_state(same_format_other_id));
        assert!(should_invalidate(same_format_other_id));
        assert!(should_invalidate(other_format));
    }

    #[test]
    fn property_notifications_coalesce_within_fixed_window_and_skip_capture_state() {
        let mut coalescer = Coalescer::default();
        let capture_key = PropertyKey {
            format_id: CAPTURE_STATE_FORMAT_ID,
            property_id: CAPTURE_STATE_PROPERTY_ID,
        };
        let prop_key = PropertyKey {
            format_id: OTHER_FORMAT_ID,
            property_id: 1,
        };

        assert_eq!(coalescer.property_changed(capture_key, 100), None);
        assert_eq!(coalescer.raw_version(), 0);
        assert_eq!(coalescer.published_version(), 0);
        assert_eq!(coalescer.next_deadline_ms(), None);

        // 突发内多条属性通知递增版本，但固定窗口保持在首条通知后 200 ms。
        assert_eq!(coalescer.property_changed(prop_key, 100), Some(300));
        assert_eq!(coalescer.property_changed(prop_key, 150), Some(300));
        assert_eq!(coalescer.property_changed(capture_key, 160), None);
        assert_eq!(coalescer.property_changed(prop_key, 290), Some(300));
        assert_eq!(coalescer.raw_version(), 3);
        assert_eq!(coalescer.published_version(), 0);
        assert_eq!(coalescer.take_due(299), None);

        assert_eq!(
            coalescer.take_due(300),
            Some(Invalidation {
                version: 3,
                cancel_pending: false,
            })
        );
        assert_eq!(coalescer.published_version(), 3);
        assert_eq!(coalescer.next_deadline_ms(), None);
        assert_eq!(coalescer.take_due(400), None);
    }

    #[test]
    fn explicit_invalidation_publishes_immediately_and_cancels_pending_coalesce() {
        let mut coalescer = Coalescer::default();
        let prop_key = PropertyKey {
            format_id: OTHER_FORMAT_ID,
            property_id: 7,
        };

        assert_eq!(coalescer.property_changed(prop_key, 1_000), Some(1_200));
        assert_eq!(
            coalescer.invalidate(true),
            Invalidation {
                version: 2,
                cancel_pending: true,
            }
        );
        assert_eq!(coalescer.published_version(), 2);
        assert_eq!(coalescer.next_deadline_ms(), None);
        assert_eq!(coalescer.take_due(1_200), None);
    }
}
