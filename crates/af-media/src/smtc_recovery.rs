//! SMTC 工作子进程异常退出后的退避重启与滑动窗口熔断策略。

use std::collections::VecDeque;

/// 熔断计数滑动窗口（毫秒）。
pub const FAILURE_WINDOW_MS: u64 = 60_000;
/// 熔断打开后允许半开探测重启的冷却时长（毫秒）。
pub const CIRCUIT_HALF_OPEN_MS: u64 = 30_000;
/// 持续健康运行达到该时长后重置连续退避计数（毫秒）。
pub const HEALTHY_RESET_DURATION_MS: u64 = 30_000;
/// 单个滑动窗口内触发熔断的最大失败次数。
pub const MAX_FAILURES_IN_WINDOW: usize = 5;
/// 连续失败重启退避梯度（毫秒）。
pub const BACKOFF_MS: [u64; 4] = [200, 1_000, 3_000, 10_000];

/// 单次异常退出事件产生的恢复决策。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecoveryDecision {
    pub should_restart: bool,
    pub delay_ms: u64,
    pub failures_in_window: usize,
    pub circuit_opened: bool,
}

/// SMTC 工作进程恢复策略状态机。
#[derive(Clone, Debug, Default)]
pub struct RecoveryPolicy {
    failures: VecDeque<u64>,
    consecutive_failures: usize,
    circuit_open: bool,
    circuit_opened_at_ms: Option<u64>,
    healthy_since_ms: Option<u64>,
}

impl RecoveryPolicy {
    /// 创建初始恢复策略实例。
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回当前熔断器是否已打开。
    pub fn is_circuit_open(&self) -> bool {
        self.circuit_open
    }

    /// 返回当前是否允许尝试重启（熔断未打开，或打开后已满半开探测冷却时长）。
    pub fn can_probe_restart(&self, now_ms: u64) -> bool {
        !self.circuit_open
            || self
                .circuit_opened_at_ms
                .is_some_and(|opened_at| now_ms.saturating_sub(opened_at) >= CIRCUIT_HALF_OPEN_MS)
    }

    /// 记录工作进程进入健康状态的时间点（仅记录首次进入时间）；若处于熔断半开状态则立即闭合熔断。
    pub fn mark_healthy(&mut self, now_ms: u64) {
        if self.circuit_open {
            self.circuit_open = false;
            self.circuit_opened_at_ms = None;
        }
        if self.healthy_since_ms.is_none() {
            self.healthy_since_ms = Some(now_ms);
        }
    }

    /// 清空失败历史并复位熔断器。
    pub fn reset(&mut self) {
        self.failures.clear();
        self.consecutive_failures = 0;
        self.circuit_open = false;
        self.circuit_opened_at_ms = None;
        self.healthy_since_ms = None;
    }

    /// 记录一次工作进程意外退出并返回重启或熔断决策。
    pub fn record_unexpected_exit(&mut self, now_ms: u64) -> RecoveryDecision {
        if let Some(since) = self.healthy_since_ms.take()
            && now_ms.saturating_sub(since) >= HEALTHY_RESET_DURATION_MS
        {
            self.consecutive_failures = 0;
        }

        while self
            .failures
            .front()
            .is_some_and(|&ts| now_ms.saturating_sub(ts) > FAILURE_WINDOW_MS)
        {
            self.failures.pop_front();
        }

        self.failures.push_back(now_ms);
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);

        if self.circuit_open || self.failures.len() >= MAX_FAILURES_IN_WINDOW {
            self.circuit_open = true;
            self.circuit_opened_at_ms = Some(now_ms);
            return RecoveryDecision {
                should_restart: false,
                delay_ms: 0,
                failures_in_window: self.failures.len(),
                circuit_opened: true,
            };
        }

        let delay_idx = self
            .consecutive_failures
            .saturating_sub(1)
            .min(BACKOFF_MS.len() - 1);
        RecoveryDecision {
            should_restart: true,
            delay_ms: BACKOFF_MS[delay_idx],
            failures_in_window: self.failures.len(),
            circuit_opened: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escalates_backoff_and_opens_circuit_on_fifth_failure_in_window() {
        let mut policy = RecoveryPolicy::new();
        assert!(!policy.is_circuit_open());

        let expected_delays = [200, 1_000, 3_000, 10_000];
        for (i, &delay_ms) in expected_delays.iter().enumerate() {
            let decision = policy.record_unexpected_exit(1_000 + (i as u64) * 5_000);
            assert_eq!(
                decision,
                RecoveryDecision {
                    should_restart: true,
                    delay_ms,
                    failures_in_window: i + 1,
                    circuit_opened: false,
                }
            );
            assert!(!policy.is_circuit_open());
        }

        let fifth = policy.record_unexpected_exit(25_000);
        assert_eq!(
            fifth,
            RecoveryDecision {
                should_restart: false,
                delay_ms: 0,
                failures_in_window: MAX_FAILURES_IN_WINDOW,
                circuit_opened: true,
            }
        );
        assert!(policy.is_circuit_open());
    }

    #[test]
    fn healthy_duration_resets_backoff_only_at_or_above_threshold() {
        let mut policy = RecoveryPolicy::new();
        assert_eq!(policy.record_unexpected_exit(1_000).delay_ms, 200);
        assert_eq!(policy.record_unexpected_exit(2_000).delay_ms, 1_000);

        // 健康不足 30 秒，退避继续递增。
        policy.mark_healthy(3_000);
        policy.mark_healthy(20_000);
        assert_eq!(policy.record_unexpected_exit(32_999).delay_ms, 3_000);

        // 连续健康满 30 秒（重复 mark_healthy 不覆盖起点），退避回落到 200ms。
        policy.mark_healthy(40_000);
        policy.mark_healthy(65_000);
        assert_eq!(policy.record_unexpected_exit(70_000).delay_ms, 200);
    }

    #[test]
    fn sliding_window_evicts_expired_failures_and_avoids_circuit_break() {
        let mut policy = RecoveryPolicy::new();
        assert_eq!(policy.record_unexpected_exit(1_000).failures_in_window, 1);
        assert_eq!(policy.record_unexpected_exit(20_000).failures_in_window, 2);
        assert_eq!(policy.record_unexpected_exit(40_000).failures_in_window, 3);
        assert_eq!(policy.record_unexpected_exit(60_000).failures_in_window, 4);

        // 61_001ms 时 1_000ms 刚好滑出 60_000ms 窗口，窗口内仍为 4 次，不熔断且退避封顶 10_000ms。
        let decision = policy.record_unexpected_exit(61_001);
        assert_eq!(
            decision,
            RecoveryDecision {
                should_restart: true,
                delay_ms: 10_000,
                failures_in_window: 4,
                circuit_opened: false,
            }
        );
        assert!(!policy.is_circuit_open());
    }

    #[test]
    fn reset_clears_circuit_and_failure_state() {
        let mut policy = RecoveryPolicy::new();
        for step in 0..MAX_FAILURES_IN_WINDOW {
            policy.record_unexpected_exit(1_000 + step as u64 * 1_000);
        }
        assert!(policy.is_circuit_open());

        policy.reset();
        assert!(!policy.is_circuit_open());
        assert!(policy.can_probe_restart(10_000));
        assert_eq!(
            policy.record_unexpected_exit(10_000),
            RecoveryDecision {
                should_restart: true,
                delay_ms: 200,
                failures_in_window: 1,
                circuit_opened: false,
            }
        );
    }

    #[test]
    fn half_open_probe_waits_cooldown_reopens_on_failure_and_closes_on_healthy() {
        let mut policy = RecoveryPolicy::new();
        assert!(policy.can_probe_restart(0));

        for step in 0..MAX_FAILURES_IN_WINDOW {
            policy.record_unexpected_exit(1_000 + step as u64 * 1_000);
        }
        let opened_at = 1_000 + (MAX_FAILURES_IN_WINDOW as u64 - 1) * 1_000;
        assert!(policy.is_circuit_open());
        assert!(!policy.can_probe_restart(opened_at));
        assert!(!policy.can_probe_restart(opened_at + CIRCUIT_HALF_OPEN_MS - 1));
        assert!(policy.can_probe_restart(opened_at + CIRCUIT_HALF_OPEN_MS));

        // 半开探测再次失败应刷新冷却起点并继续保持熔断。
        let first_probe_at = opened_at + CIRCUIT_HALF_OPEN_MS;
        let failed_probe = policy.record_unexpected_exit(first_probe_at);
        assert!(failed_probe.circuit_opened);
        assert!(!failed_probe.should_restart);
        assert!(policy.is_circuit_open());
        assert!(!policy.can_probe_restart(first_probe_at + CIRCUIT_HALF_OPEN_MS - 1));
        assert!(policy.can_probe_restart(first_probe_at + CIRCUIT_HALF_OPEN_MS));

        // 即使历史失败已滑出 60s 窗口，半开探测失败仍应重新进入 30s 冷却。
        let late_probe_at = first_probe_at + FAILURE_WINDOW_MS + CIRCUIT_HALF_OPEN_MS;
        assert!(policy.can_probe_restart(late_probe_at));
        let late_failed = policy.record_unexpected_exit(late_probe_at);
        assert!(late_failed.circuit_opened);
        assert!(!late_failed.should_restart);
        assert!(policy.is_circuit_open());
        assert!(!policy.can_probe_restart(late_probe_at + CIRCUIT_HALF_OPEN_MS - 1));
        assert!(policy.can_probe_restart(late_probe_at + CIRCUIT_HALF_OPEN_MS));

        // 半开探测成功后 mark_healthy 立即闭合熔断。
        let recovered_at = late_probe_at + CIRCUIT_HALF_OPEN_MS;
        policy.mark_healthy(recovered_at);
        assert!(!policy.is_circuit_open());
        assert!(policy.can_probe_restart(recovered_at));
    }
}
