//! 系统指标快照与可重放的计数差分。

use std::collections::HashMap;

use af_contract::metrics::Snapshot;
use serde::Deserialize;

#[cfg(windows)]
pub(crate) mod windows;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CpuCounters {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterfaceCounters {
    pub id: u64,
    pub sent: u64,
    pub received: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GpuCounter {
    pub instance: String,
    pub percent: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counters {
    pub at_ms: u64,
    pub cpu: Option<CpuCounters>,
    pub memory_percent: Option<u8>,
    pub process_working_set_bytes: Option<u64>,
    pub interfaces: Option<Vec<InterfaceCounters>>,
    pub gpu: Option<Vec<GpuCounter>>,
}

#[derive(Default)]
pub struct Calculator {
    cpu: Option<CpuCounters>,
    interfaces: Option<(u64, HashMap<u64, InterfaceCounters>)>,
}

impl Calculator {
    /// 首样本、不可用计数与回退计数返回空值，并从下一有效样本重新计算。
    pub fn sample(&mut self, counters: Counters) -> Snapshot {
        let cpu_percent = match (self.cpu, counters.cpu) {
            (Some(previous), Some(current)) => cpu_percent(previous, current),
            _ => None,
        };
        self.cpu = counters.cpu;

        let next = counters.interfaces.map(|interfaces| {
            (
                counters.at_ms,
                interfaces.into_iter().map(|row| (row.id, row)).collect(),
            )
        });
        let rates = match (&self.interfaces, &next) {
            (Some((before, old)), Some((after, new))) => after
                .checked_sub(*before)
                .filter(|elapsed| *elapsed != 0)
                .and_then(|elapsed| rates(old, new, elapsed)),
            _ => None,
        };
        self.interfaces = next;
        Snapshot {
            at_ms: counters.at_ms,
            cpu_percent,
            memory_percent: counters.memory_percent.filter(|percent| *percent <= 100),
            process_working_set_bytes: counters.process_working_set_bytes,
            upload_bytes_per_second: rates.map(|(up, _)| up),
            download_bytes_per_second: rates.map(|(_, down)| down),
            gpu_percent: counters.gpu.and_then(gpu_percent),
        }
    }
}

fn cpu_percent(previous: CpuCounters, current: CpuCounters) -> Option<u8> {
    let idle = current.idle.checked_sub(previous.idle)? as f64;
    let total = current.kernel.checked_sub(previous.kernel)? as f64
        + current.user.checked_sub(previous.user)? as f64;
    (total > 0.0 && idle <= total).then(|| percent((total - idle) * 100.0 / total))
}

fn rates(
    old: &HashMap<u64, InterfaceCounters>,
    new: &HashMap<u64, InterfaceCounters>,
    elapsed_ms: u64,
) -> Option<(f64, f64)> {
    let mut comparable = new.is_empty();
    let mut sent = 0.0;
    let mut received = 0.0;
    for (&id, current) in new {
        if let Some(previous) = old.get(&id)
            && let Some(up) = current.sent.checked_sub(previous.sent)
            && let Some(down) = current.received.checked_sub(previous.received)
        {
            comparable = true;
            sent += up as f64;
            received += down as f64;
        }
    }
    let seconds = elapsed_ms as f64 / 1000.0;
    comparable.then_some((sent / seconds, received / seconds))
}

fn gpu_percent(counters: Vec<GpuCounter>) -> Option<u8> {
    let mut engines = HashMap::<String, f64>::new();
    for counter in counters {
        if counter.instance.is_empty() || !counter.percent.is_finite() {
            continue;
        }
        // PDH 为每个进程返回一项，同一适配器和引擎的负载需相加。
        let name = counter.instance.to_ascii_lowercase();
        let engine = name
            .split_once("luid_")
            .map_or(name.as_str(), |(_, suffix)| suffix);
        *engines.entry(engine.to_owned()).or_default() += counter.percent.max(0.0);
    }
    engines.into_values().max_by(f64::total_cmp).map(percent)
}

pub(crate) fn d3dkmt_gpu_percent(
    prev: &[(u64, u32, u64)],
    curr: &[(u64, u32, u64)],
    elapsed_100ns: u64,
) -> Option<u8> {
    if prev.is_empty() || curr.is_empty() || elapsed_100ns == 0 {
        return None;
    }
    let mut max_usage: Option<f64> = None;
    for &(luid, node_ordinal, running_curr) in curr {
        let Some(&(_, _, running_prev)) = prev
            .iter()
            .find(|&&(p_luid, p_node, _)| p_luid == luid && p_node == node_ordinal)
        else {
            continue;
        };
        let Some(delta) = running_curr.checked_sub(running_prev) else {
            continue;
        };
        let usage = (delta as f64 / elapsed_100ns as f64) * 100.0;
        if !usage.is_finite() {
            continue;
        }
        max_usage = Some(max_usage.map_or(usage, |best| best.max(usage)));
    }
    max_usage.map(percent)
}

fn percent(value: f64) -> u8 {
    value.round_ties_even().clamp(0.0, 100.0) as u8
}

#[cfg(test)]
mod tests {
    use super::d3dkmt_gpu_percent;

    #[test]
    fn d3dkmt_gpu_percent_handles_baseline_delta_rollback_and_clamp() {
        let curr = [(1, 0, 500), (1, 1, 2_500), (2, 0, 9_000)];
        // 首样本或零时间间隔返回 None。
        assert_eq!(d3dkmt_gpu_percent(&[], &curr, 1_000), None);
        assert_eq!(d3dkmt_gpu_percent(&curr, &[], 1_000), None);
        assert_eq!(d3dkmt_gpu_percent(&curr, &curr, 0), None);

        // 正常差分取匹配 (luid, node_ordinal) 中的最大值，忽略新增节点 (2, 0)。
        let prev = [(1, 0, 300), (1, 1, 1_800)];
        assert_eq!(d3dkmt_gpu_percent(&prev, &curr, 1_000), Some(70));

        // 全部节点回退重置返回 None；仅部分节点回退时保留其余有效节点读数。
        assert_eq!(
            d3dkmt_gpu_percent(&[(1, 0, 600), (1, 1, 3_000)], &curr[..2], 1_000),
            None
        );
        assert_eq!(
            d3dkmt_gpu_percent(&[(1, 0, 900), (1, 1, 2_000)], &curr[..2], 1_000),
            Some(50)
        );

        // 超过 100% 时夹取到 100%。
        assert_eq!(
            d3dkmt_gpu_percent(&[(1, 0, 0)], &[(1, 0, 2_000)], 1_000),
            Some(100)
        );
    }
}
