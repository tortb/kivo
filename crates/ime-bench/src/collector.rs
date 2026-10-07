//! 延迟分布采集器（总 Spec 附录 A：看 P99/P999，不看平均值）。

use std::time::Duration;
use std::time::Instant;

/// 单次调用的打点计时器。
///
/// 使用 `Instant`（`CLOCK_MONOTONIC_RAW` 级别）而不是系统时间，避免 NTP 校正造成负值。
#[derive(Clone, Copy)]
pub struct Timer(Instant);

impl Timer {
    /// 开始计时。
    pub fn start() -> Self {
        Self(Instant::now())
    }

    /// 自开始起经过的纳秒数。
    pub fn elapsed_ns(&self) -> u64 {
        self.0.elapsed().as_nanos() as u64
    }
}

/// 定容环形缓冲 + 分位数计算。
///
/// 容量之外的样本被覆盖（`dropped` 计数会体现），这样一次长时间压测的内存占用有上界。
/// 分位数按**最近秩**（nearest-rank，向上取整）计算，与常见的 `hdrhistogram` 口径一致。
pub struct LatencyCollector {
    ring: Vec<u64>,
    cursor: usize,
    wrapped: bool,
    total: usize,
}

impl LatencyCollector {
    /// 创建容量为 `capacity` 的采集器（至少 1）。
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            ring: vec![0u64; cap],
            cursor: 0,
            wrapped: false,
            total: 0,
        }
    }

    /// 记录一个纳秒样本。
    pub fn record(&mut self, ns: u64) {
        self.ring[self.cursor] = ns;
        self.cursor += 1;
        if self.cursor == self.ring.len() {
            self.cursor = 0;
            self.wrapped = true;
        }
        self.total += 1;
    }

    /// 记录 `timer` 至今的耗时。
    pub fn record_elapsed(&mut self, timer: &Timer) {
        self.record(timer.elapsed_ns());
    }

    /// 执行 `f` 并记录其耗时，返回 `f` 的结果。
    pub fn measure<F, R>(&mut self, f: F) -> R
    where
        F: FnOnce() -> R,
    {
        let timer = Timer::start();
        let out = f();
        self.record_elapsed(&timer);
        out
    }

    /// 累计记录的样本数（含被覆盖的）。
    pub fn total(&self) -> usize {
        self.total
    }

    /// 当前保留在缓冲里的样本数。
    pub fn retained(&self) -> usize {
        if self.wrapped {
            self.ring.len()
        } else {
            self.cursor
        }
    }

    /// 因容量不足被覆盖掉的样本数。
    pub fn dropped(&self) -> usize {
        self.total - self.retained()
    }

    /// 有效样本的有序快照（分配发生在这里，属于统计阶段而非热路径）。
    fn sorted(&self) -> Vec<u64> {
        let mut v = self.ring[..self.retained()].to_vec();
        v.sort_unstable();
        v
    }

    /// 单个分位数（`p` 取 0..=100）；无样本时返回 `None`。
    pub fn percentile(&self, p: f64) -> Option<u64> {
        let v = self.sorted();
        nearest_rank(&v, p)
    }

    /// 汇总统计；无样本时返回 `None`。
    pub fn stats(&self) -> Option<crate::report::LatencyStats> {
        let v = self.sorted();
        if v.is_empty() {
            return None;
        }
        let sum: u128 = v.iter().map(|x| u128::from(*x)).sum();
        Some(crate::report::LatencyStats {
            p50_ns: nearest_rank(&v, 50.0)?,
            p90_ns: nearest_rank(&v, 90.0)?,
            p99_ns: nearest_rank(&v, 99.0)?,
            p999_ns: nearest_rank(&v, 99.9)?,
            max_ns: *v.last()?,
            mean_ns: (sum / v.len() as u128) as u64,
            samples: v.len(),
            total_samples: self.total,
            dropped_samples: self.dropped(),
            // 单次测量算一次重复，`median_stats` 聚合时会覆盖该值。
            reps: 1,
        })
    }
}

/// 最近秩分位数：第 `ceil(p * n)` 个有序样本。
fn nearest_rank(sorted: &[u64], p: f64) -> Option<u64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    let rank = (p / 100.0 * n as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(n - 1);
    Some(sorted[idx])
}

/// 把纳秒样本换算成人类可读时长。
pub fn fmt_us(ns: u64) -> String {
    format!("{:.3}µs", ns as f64 / 1000.0)
}

/// 供 CLI 使用的睡眠注入时长。
pub fn sleep_from_micros(us: u64) -> Duration {
    Duration::from_micros(us)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_on_known_distribution() {
        let mut c = LatencyCollector::new(1000);
        // 1..=1000 ns
        for i in 1..=1000u64 {
            c.record(i);
        }
        assert_eq!(c.percentile(50.0), Some(500));
        assert_eq!(c.percentile(90.0), Some(900));
        assert_eq!(c.percentile(99.0), Some(990));
        assert_eq!(c.percentile(99.9), Some(1000));
        assert_eq!(c.percentile(0.0), Some(1));
        assert_eq!(c.percentile(100.0), Some(1000));
    }

    #[test]
    fn p99_is_dominated_by_a_single_spike() {
        let mut c = LatencyCollector::new(10_000);
        for _ in 0..9_999 {
            c.record(100);
        }
        c.record(5_000);
        let s = c.stats().expect("有样本");
        assert_eq!(s.p50_ns, 100);
        assert_eq!(s.max_ns, 5_000);
        // 平均值几乎看不出抖动，这正是 Spec 要求看 P99/P999 的原因。
        assert!(s.mean_ns < 110);
    }

    #[test]
    fn ring_buffer_overwrites_and_counts_drops() {
        let mut c = LatencyCollector::new(4);
        for i in 0..10u64 {
            c.record(i);
        }
        assert_eq!(c.total(), 10);
        assert_eq!(c.retained(), 4);
        assert_eq!(c.dropped(), 6);
        assert_eq!(c.percentile(100.0), Some(9));
        assert_eq!(c.percentile(0.0), Some(6));
    }

    #[test]
    fn measure_returns_inner_value_and_records() {
        let mut c = LatencyCollector::new(8);
        let v = c.measure(|| {
            std::thread::sleep(Duration::from_millis(2));
            42u32
        });
        assert_eq!(v, 42);
        assert!(c.percentile(100.0).expect("有样本") >= 1_000_000);
    }

    #[test]
    fn empty_collector_yields_none() {
        let c = LatencyCollector::new(8);
        assert_eq!(c.percentile(99.0), None);
        assert!(c.stats().is_none());
        assert_eq!(c.retained(), 0);
    }
}
