//! 基准报告：固定格式的百分位结果 + 机器与负载信息（总 Spec 附录 A）。

use serde::Deserialize;
use serde::Serialize;
use std::io;
use std::path::Path;

use crate::gate::RedLines;

/// 一次采样的分位数汇总，单位全部为**纳秒**。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct LatencyStats {
    /// 中位数。
    pub p50_ns: u64,
    /// P90。
    pub p90_ns: u64,
    /// P99（红线主要看它）。
    pub p99_ns: u64,
    /// P999（抖动尾部）。
    pub p999_ns: u64,
    /// 最大样本。
    pub max_ns: u64,
    /// 算术平均，仅作诊断参考，**不作为门禁指标**。
    pub mean_ns: u64,
    /// 参与统计的样本数。
    pub samples: usize,
    /// 记录的总样本数（含被环形缓冲覆盖的）。
    pub total_samples: usize,
    /// 被环形缓冲覆盖掉的样本数。
    pub dropped_samples: usize,
    /// 本次结果由多少次独立重复测量取中位数得到（抑制单次调度噪声）。
    pub reps: usize,
}

/// 对多次独立测量的同一分位数取中位数，`max` 取最大值（保留最坏情况）。
///
/// 单次采样的 P99 在本机可能摆动 ±15%，直接用它会误报回归；
/// 中位数聚合把摆动压到几个百分点，同时不掩盖真实的尾部劣化。
#[must_use = "聚合结果需要写入报告"]
pub fn median_stats(list: &[LatencyStats]) -> Option<LatencyStats> {
    if list.is_empty() {
        return None;
    }
    // `worst == true` 取最大值，否则取中位数。
    let pick = |get: fn(&LatencyStats) -> u64, worst: bool| -> u64 {
        let mut v: Vec<u64> = list.iter().map(get).collect();
        v.sort_unstable();
        if worst {
            *v.last().expect("非空")
        } else {
            v[v.len() / 2]
        }
    };
    Some(LatencyStats {
        p50_ns: pick(|s| s.p50_ns, false),
        p90_ns: pick(|s| s.p90_ns, false),
        p99_ns: pick(|s| s.p99_ns, false),
        p999_ns: pick(|s| s.p999_ns, false),
        max_ns: pick(|s| s.max_ns, true),
        mean_ns: pick(|s| s.mean_ns, false),
        samples: list.iter().map(|s| s.samples).min()?,
        total_samples: list.iter().map(|s| s.total_samples).sum(),
        dropped_samples: list.iter().map(|s| s.dropped_samples).max()?,
        reps: list.len(),
    })
}

/// 测量环境，用于解释结果差异。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct HostInfo {
    /// CPU 型号（`/proc/cpuinfo` 的 model name）。
    pub cpu_model: String,
    /// 逻辑核数。
    pub cores: usize,
    /// 操作系统与架构（如 `linux-x86_64`）。
    pub platform: String,
    /// 编译器版本。
    pub rustc: String,
    /// 采集时的 1/5/15 分钟平均负载。
    pub load_avg: [f64; 3],
    /// 仓库 commit（非 git 环境为 `unknown`）。
    pub commit: String,
}

/// 一份可提交、可对比的基准报告。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct BenchReport {
    /// 报告格式版本，字段变更时递增。
    pub report_version: u32,
    /// 场景名（见 [`crate::gate::SCENARIOS`]）。
    pub scenario: String,
    /// 采集时刻（Unix 秒）。
    pub generated_at_unix_secs: u64,
    /// 测量环境。
    pub host: HostInfo,
    /// 分位数结果。
    pub stats: LatencyStats,
    /// 本次采集时生效的绝对红线（自描述，便于审计历史报告）。
    pub red_lines: RedLines,
    /// 备注，例如 `inject_sleep_us=3000`。
    pub notes: String,
}

impl BenchReport {
    /// 当前报告格式版本。
    pub const VERSION: u32 = 1;

    /// 写成缩进 JSON（父目录必须已存在）。
    pub fn write_json(&self, path: &Path) -> io::Result<()> {
        let body = serde_json::to_vec_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, body)
    }

    /// 读取 JSON 报告。
    pub fn read_json(path: &Path) -> io::Result<Self> {
        let body = std::fs::read(path)?;
        serde_json::from_slice(&body)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{path:?}: {e}")))
    }

    /// 按附录 A 的固定格式渲染：`P50 / P90 / P99 / P999 / max`。
    pub fn render(&self) -> String {
        let s = &self.stats;
        format!(
            "{:<28} P50 {:>9.3}µs | P90 {:>9.3}µs | P99 {:>9.3}µs | P999 {:>9.3}µs | max {:>10.3}µs | n={} reps={}",
            self.scenario,
            us(s.p50_ns),
            us(s.p90_ns),
            us(s.p99_ns),
            us(s.p999_ns),
            us(s.max_ns),
            s.samples,
            s.reps,
        )
    }
}

fn us(ns: u64) -> f64 {
    ns as f64 / 1000.0
}

/// 采集当前机器信息。会读取 `/proc` 并调用 `rustc`/`git`，只允许在基准收尾阶段使用。
pub fn collect_host_info() -> HostInfo {
    let cpu_model = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("model name"))
                // 形如 "\t : Intel(R) Core(TM) ..."，先把制表符与冒号去掉。
                .map(|rest| rest.trim().trim_start_matches(':').trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown-cpu".to_string());

    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);

    let load_avg = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| {
            let mut it = s.split_whitespace();
            Some([
                it.next()?.parse().ok()?,
                it.next()?.parse().ok()?,
                it.next()?.parse().ok()?,
            ])
        })
        .unwrap_or([0.0, 0.0, 0.0]);

    HostInfo {
        cpu_model,
        cores,
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        rustc: first_line(command_output("rustc", &["--version"]))
            .unwrap_or("unknown-rustc".into()),
        commit: command_output("git", &["rev-parse", "--short", "HEAD"])
            .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
            .unwrap_or_else(|| "unknown-commit".to_string()),
        load_avg,
    }
}

fn command_output(prog: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(prog).args(args).output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        None
    }
}

fn first_line(s: Option<String>) -> Option<String> {
    s.map(|body| body.lines().next().unwrap_or_default().trim().to_string())
}

/// Unix 秒时间戳。
pub fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> BenchReport {
        BenchReport {
            report_version: BenchReport::VERSION,
            scenario: "unit_test".into(),
            generated_at_unix_secs: 1_700_000_000,
            host: HostInfo {
                cpu_model: "test-cpu".into(),
                cores: 4,
                platform: "linux-x86_64".into(),
                rustc: "rustc 0.0.0".into(),
                load_avg: [1.0, 0.5, 0.25],
                commit: "abcdef0".into(),
            },
            stats: LatencyStats {
                p50_ns: 10,
                p90_ns: 20,
                p99_ns: 30,
                p999_ns: 40,
                max_ns: 50,
                mean_ns: 12,
                samples: 10_000,
                total_samples: 10_000,
                dropped_samples: 0,
                reps: 3,
            },
            red_lines: RedLines::ENGINE_KEY,
            notes: String::new(),
        }
    }

    #[test]
    fn json_roundtrip_is_lossless() {
        let dir = std::env::temp_dir().join(format!("ime-bench-report-{}", now_unix_secs()));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join("r.json");
        let r = sample();
        r.write_json(&path).expect("写入");
        let back = BenchReport::read_json(&path).expect("读取");
        assert_eq!(r, back);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn render_has_fixed_percentile_fields() {
        let line = sample().render();
        for field in ["P50", "P90", "P99", "P999", "max", "n=10000"] {
            assert!(line.contains(field), "缺少字段 {field}: {line}");
        }
        assert!(line.contains("0.010µs"), "P50 应换算为微秒: {line}");
    }

    #[test]
    fn host_info_is_populated_on_linux() {
        let h = collect_host_info();
        assert!(h.cores > 0);
        assert!(h.platform.contains("linux"));
    }

    #[test]
    fn median_stats_damps_a_single_noisy_rep_but_keeps_the_worst_max() {
        let reps = [
            stats(100, 1_000, 9_000),
            // 一次被调度打断的离谱重复：不能把 P99 拖飞。
            stats(110, 9_000, 90_000),
            stats(105, 1_100, 9_500),
        ];
        let m = median_stats(&reps).expect("有重复测量");
        assert_eq!(m.p50_ns, 105);
        assert_eq!(m.p99_ns, 1_100);
        assert_eq!(m.p999_ns, 9_500);
        assert_eq!(m.max_ns, 90_000, "max 必须保留最坏情况");
        assert_eq!(m.reps, 3);
        assert_eq!(m.total_samples, 30_000);
        assert_eq!(median_stats(&[]), None);
    }

    fn stats(p50: u64, p99: u64, p999: u64) -> LatencyStats {
        LatencyStats {
            p50_ns: p50,
            p90_ns: p99,
            p99_ns: p99,
            p999_ns: p999,
            max_ns: p999,
            mean_ns: p50,
            samples: 10_000,
            total_samples: 10_000,
            dropped_samples: 0,
            reps: 1,
        }
    }
}
