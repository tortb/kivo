//! 红线门禁：绝对延迟预算 + 相对上一次基线的 P99 劣化上限。

use serde::Deserialize;
use serde::Serialize;

use crate::report::BenchReport;

/// P99 相对基线的最大允许比值（总 Spec 阶段 1 第 4 条：劣化超过 20% 即失败）。
pub const MAX_P99_REGRESSION_RATIO: f64 = 1.20;

/// 一个场景的绝对红线。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct RedLines {
    /// P50 上限（纳秒）。
    pub p50_ns_max: u64,
    /// P99 上限（纳秒）。
    pub p99_ns_max: u64,
    /// 最少样本数（总 Spec 附录 A 要求 ≥ 10000）。
    pub min_samples: usize,
}

impl RedLines {
    /// 引擎单次按键红线（总 Spec 0.2 第 3 条）。
    pub const ENGINE_KEY: Self = Self {
        p50_ns_max: 500_000,
        p99_ns_max: 2_000_000,
        min_samples: 10_000,
    };

    /// 前端「收到按键 → 提交 preedit」红线（总 Spec 0.2 第 3 条，阶段 6 起使用）。
    pub const FRONTEND_PREEDIT: Self = Self {
        p50_ns_max: 1_000_000,
        p99_ns_max: 5_000_000,
        min_samples: 10_000,
    };
}

/// 一个已登记的基准场景。
#[derive(Clone, Copy, Debug)]
pub struct ScenarioSpec {
    /// 场景名，同时是 `bench-results/<dir>/<name>.json` 的文件名。
    pub name: &'static str,
    /// 生效的绝对红线。
    pub red_lines: RedLines,
    /// 默认采样数。
    pub default_samples: usize,
    /// 默认独立重复次数（结果取中位数，见 [`crate::report::median_stats`]）。
    pub default_reps: usize,
    /// 场景说明。
    pub description: &'static str,
}

/// 全部已登记场景。新增基准必须在此登记，否则门禁不会检查它。
pub const SCENARIOS: &[ScenarioSpec] = &[
    ScenarioSpec {
        name: "placeholder_engine_key",
        red_lines: RedLines::ENGINE_KEY,
        default_samples: 20_000,
        default_reps: 5,
        description: "占位引擎的单次按键处理（阶段 1 用于验证度量与门禁机制）",
    },
    // ---- 阶段 2：词库 mmap 加载与查询 ----
    // 下面三条里只有 `dict_query_warm` 用引擎红线：它是每次按键都会走的路径。
    // 另两条是启动期一次性成本，Spec 没给数字，这里定的是**项目自订预算**，
    // 理由与量级记录在 docs/phase-2.md §6，等用户确认。
    ScenarioSpec {
        name: "dict_mmap_open",
        red_lines: RedLines {
            p50_ns_max: 20_000_000,
            p99_ns_max: 80_000_000,
            min_samples: 10_000,
        },
        default_samples: 10_000,
        default_reps: 5,
        description: "Dict::open：mmap 映射 + header 解析 + 音节表核对（36 MiB 词库，启动一次性）",
    },
    ScenarioSpec {
        name: "dict_query_cold",
        red_lines: RedLines {
            p50_ns_max: 1_000_000,
            p99_ns_max: 5_000_000,
            min_samples: 10_000,
        },
        default_samples: 10_000,
        default_reps: 5,
        description: "预热前：新映射第一轮扫 10000 个互不相同的键（含 minor fault）",
    },
    ScenarioSpec {
        name: "dict_query_warm",
        red_lines: RedLines::ENGINE_KEY,
        default_samples: 20_000,
        default_reps: 5,
        description: "预热后：同一批键的第二轮查询（fst + 词条区随机访问），对应稳态按键",
    },
    ScenarioSpec {
        name: "latency_collector_overhead",
        red_lines: RedLines {
            p50_ns_max: 500_000,
            p99_ns_max: 2_000_000,
            min_samples: 10_000,
        },
        default_samples: 20_000,
        default_reps: 5,
        description: "采集器自身的打点开销（保证度量工具不吃掉预算）",
    },
    // ---- 阶段 3：真引擎单次按键（总 Spec 0.2 第 3 条的正面验收）----
    ScenarioSpec {
        name: "engine_key",
        red_lines: RedLines::ENGINE_KEY,
        default_samples: 20_000,
        default_reps: 5,
        description:
            "PinyinEngine::process_key 全路径（切分+增量建格+Viterbi+候选生成），字母与退格各半",
    },
    // ---- 阶段 4：全部模糊音开启的最坏情况（Spec 阶段 4 验收第 3 条）----
    ScenarioSpec {
        name: "engine_key_fuzzy_on",
        red_lines: RedLines::ENGINE_KEY,
        default_samples: 20_000,
        default_reps: 5,
        description:
            "engine_key 的同一份负载，但四组模糊音全开（FuzzyConfig::all_on）：最坏情况仍须守住 0.2 红线",
    },
];

/// 按名查找场景。
pub fn scenario(name: &str) -> Option<&'static ScenarioSpec> {
    SCENARIOS.iter().find(|s| s.name == name)
}

/// 门禁失败原因。
#[derive(Clone, Debug, PartialEq)]
pub enum Violation {
    /// 找不到基线报告。
    MissingBaseline {
        /// 场景名。
        scenario: String,
    },
    /// 找不到本次报告。
    MissingCurrent {
        /// 场景名。
        scenario: String,
    },
    /// 基线与本次场景名不一致（报告拿错）。
    ScenarioMismatch {
        /// 期望场景名。
        expected: String,
        /// 实际场景名。
        got: String,
    },
    /// 样本数不足，结果不可信。
    TooFewSamples {
        /// 实际样本数。
        got: usize,
        /// 要求的最少样本数。
        need: usize,
    },
    /// P50 超绝对红线。
    AbsoluteP50 {
        /// 实际值（纳秒）。
        actual_ns: u64,
        /// 上限（纳秒）。
        limit_ns: u64,
    },
    /// P99 超绝对红线。
    AbsoluteP99 {
        /// 实际值（纳秒）。
        actual_ns: u64,
        /// 上限（纳秒）。
        limit_ns: u64,
    },
    /// P99 相对基线劣化超过上限。
    P99Regression {
        /// 基线 P99（纳秒）。
        baseline_ns: u64,
        /// 本次 P99（纳秒）。
        current_ns: u64,
        /// 实际比值。
        ratio: f64,
        /// 允许的最大比值。
        limit: f64,
    },
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingBaseline { scenario } => {
                write!(f, "缺少基线报告 {scenario}（用 `ime-bench promote` 生成）")
            }
            Self::MissingCurrent { scenario } => write!(f, "缺少本次基准报告 {scenario}"),
            Self::ScenarioMismatch { expected, got } => {
                write!(f, "报告场景不一致：期望 {expected}，实际 {got}")
            }
            Self::TooFewSamples { got, need } => {
                write!(f, "样本数不足：{got} < {need}（附录 A 要求 ≥ 10000）")
            }
            Self::AbsoluteP50 {
                actual_ns,
                limit_ns,
            } => write!(
                f,
                "P50 超绝对红线：{:.3}µs ≥ {:.3}µs",
                *actual_ns as f64 / 1000.0,
                *limit_ns as f64 / 1000.0
            ),
            Self::AbsoluteP99 {
                actual_ns,
                limit_ns,
            } => write!(
                f,
                "P99 超绝对红线：{:.3}µs ≥ {:.3}µs",
                *actual_ns as f64 / 1000.0,
                *limit_ns as f64 / 1000.0
            ),
            Self::P99Regression {
                baseline_ns,
                current_ns,
                ratio,
                limit,
            } => write!(
                f,
                "P99 相对基线劣化 {:.1}%：{:.3}µs → {:.3}µs（上限 {:.0}%）",
                (ratio - 1.0) * 100.0,
                *baseline_ns as f64 / 1000.0,
                *current_ns as f64 / 1000.0,
                (limit - 1.0) * 100.0,
            ),
        }
    }
}

/// 评估一个场景；返回空表示通过。
///
/// 顺序：先查可信度（样本数、场景一致），再查绝对红线，最后查相对劣化。
pub fn evaluate(
    spec: &ScenarioSpec,
    baseline: Option<&BenchReport>,
    current: &BenchReport,
) -> Vec<Violation> {
    let mut out = Vec::new();
    if current.scenario != spec.name {
        out.push(Violation::ScenarioMismatch {
            expected: spec.name.to_string(),
            got: current.scenario.clone(),
        });
    }
    if current.stats.samples < spec.red_lines.min_samples {
        out.push(Violation::TooFewSamples {
            got: current.stats.samples,
            need: spec.red_lines.min_samples,
        });
    }
    if current.stats.p50_ns >= spec.red_lines.p50_ns_max {
        out.push(Violation::AbsoluteP50 {
            actual_ns: current.stats.p50_ns,
            limit_ns: spec.red_lines.p50_ns_max,
        });
    }
    if current.stats.p99_ns >= spec.red_lines.p99_ns_max {
        out.push(Violation::AbsoluteP99 {
            actual_ns: current.stats.p99_ns,
            limit_ns: spec.red_lines.p99_ns_max,
        });
    }
    if let Some(b) = baseline {
        if b.scenario == current.scenario {
            let base = b.stats.p99_ns.max(1);
            let ratio = current.stats.p99_ns as f64 / base as f64;
            if ratio > MAX_P99_REGRESSION_RATIO {
                out.push(Violation::P99Regression {
                    baseline_ns: b.stats.p99_ns,
                    current_ns: current.stats.p99_ns,
                    ratio,
                    limit: MAX_P99_REGRESSION_RATIO,
                });
            }
        }
    }
    out
}

/// 报告文件缺失时构造的违规。
pub fn missing_report(
    spec: &ScenarioSpec,
    baseline: Option<&BenchReport>,
    current: Option<&BenchReport>,
) -> Vec<Violation> {
    let mut out = Vec::new();
    if baseline.is_none() {
        out.push(Violation::MissingBaseline {
            scenario: spec.name.to_string(),
        });
    }
    if current.is_none() {
        out.push(Violation::MissingCurrent {
            scenario: spec.name.to_string(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::HostInfo;
    use crate::report::LatencyStats;

    fn report(p50: u64, p99: u64, samples: usize) -> BenchReport {
        BenchReport {
            report_version: BenchReport::VERSION,
            scenario: "placeholder_engine_key".into(),
            generated_at_unix_secs: 0,
            host: HostInfo {
                cpu_model: "t".into(),
                cores: 1,
                platform: "linux-x86_64".into(),
                rustc: "t".into(),
                load_avg: [0.0, 0.0, 0.0],
                commit: "t".into(),
            },
            stats: LatencyStats {
                p50_ns: p50,
                p90_ns: p99,
                p99_ns: p99,
                p999_ns: p99,
                max_ns: p99,
                mean_ns: p50,
                samples,
                total_samples: samples,
                dropped_samples: 0,
                reps: 1,
            },
            red_lines: RedLines::ENGINE_KEY,
            notes: String::new(),
        }
    }

    fn spec() -> ScenarioSpec {
        *scenario("placeholder_engine_key").expect("已登记")
    }

    #[test]
    fn exactly_20_percent_regression_passes() {
        let base = report(100_000, 1_000_000, 20_000);
        let cur = report(100_000, 1_200_000, 20_000);
        assert!(evaluate(&spec(), Some(&base), &cur).is_empty());
    }

    #[test]
    fn regression_above_20_percent_fails() {
        let base = report(100_000, 1_000_000, 20_000);
        let cur = report(100_000, 1_250_000, 20_000);
        let v = evaluate(&spec(), Some(&base), &cur);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(matches!(v[0], Violation::P99Regression { .. }));
        assert!(v[0].to_string().contains("劣化"));
    }

    #[test]
    fn injected_sleep_breaks_absolute_red_line() {
        // 模拟人为注入 3ms sleep：P50/P99 都超红线。
        let base = report(100_000, 1_000_000, 20_000);
        let cur = report(3_100_000, 3_400_000, 20_000);
        let v = evaluate(&spec(), Some(&base), &cur);
        assert!(v.iter().any(|x| matches!(x, Violation::AbsoluteP50 { .. })));
        assert!(v.iter().any(|x| matches!(x, Violation::AbsoluteP99 { .. })));
        assert!(v
            .iter()
            .any(|x| matches!(x, Violation::P99Regression { .. })));
    }

    #[test]
    fn too_few_samples_is_rejected() {
        let cur = report(100, 200, 9_999);
        let v = evaluate(&spec(), Some(&cur), &cur);
        assert!(matches!(v[0], Violation::TooFewSamples { got: 9_999, .. }));
    }

    #[test]
    fn mismatched_scenario_is_caught() {
        let mut cur = report(100, 200, 20_000);
        cur.scenario = "other".into();
        let v = evaluate(&spec(), None, &cur);
        assert!(matches!(v[0], Violation::ScenarioMismatch { .. }));
    }

    #[test]
    fn missing_reports_are_reported_not_silently_passed() {
        let v = missing_report(&spec(), None, None);
        assert_eq!(v.len(), 2);
        assert!(matches!(v[0], Violation::MissingBaseline { .. }));
        assert!(matches!(v[1], Violation::MissingCurrent { .. }));
    }

    #[test]
    fn every_registered_scenario_meets_the_sample_floor() {
        for s in SCENARIOS {
            assert!(s.default_samples >= s.red_lines.min_samples, "{}", s.name);
            assert!(
                s.red_lines.p50_ns_max < s.red_lines.p99_ns_max,
                "{}",
                s.name
            );
        }
        assert_eq!(MAX_P99_REGRESSION_RATIO, 1.20);
    }
}
