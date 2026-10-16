//! `ime-bench` CLI：跑延迟采集、与基线对比、把当前结果提升为新基线。
//!
//! ```text
//! ime-bench run    [--scenario NAME] [--samples N] [--inject-sleep-us N] [--out DIR]
//! ime-bench gate   [--scenario NAME] [--baseline DIR] [--current DIR]
//! ime-bench promote [--from DIR] [--to DIR]
//! ime-bench list
//! ```

use std::error::Error;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use ime_bench::collector::LatencyCollector;
use ime_bench::dictbench;
use ime_bench::enginebench;
use ime_bench::fixture;
use ime_bench::gate;
use ime_bench::report;
use ime_core::ImeEngine;

const BASELINE_DIR: &str = "bench-results/baseline";
const CURRENT_DIR: &str = "bench-results/current";

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&argv) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("ime-bench: {e}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(argv: &[String]) -> Result<ExitCode, Box<dyn Error>> {
    let Some(cmd) = argv.first() else {
        return Err(usage().into());
    };
    let flags = Flags::parse(&argv[1..]);
    match cmd.as_str() {
        "run" => cmd_run(&flags),
        "gate" => cmd_gate(&flags),
        "promote" => cmd_promote(&flags),
        "list" => {
            cmd_list();
            Ok(ExitCode::SUCCESS)
        }
        "help" | "--help" | "-h" => {
            println!("{}", usage());
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("未知子命令 {other}\n\n{}", usage()).into()),
    }
}

fn usage() -> &'static str {
    "用法: ime-bench <run|gate|promote|list> [选项]，详见 --help"
}

/// 极简 `--key value` 解析，避免为一个内部工具引入 clap。
struct Flags {
    pairs: Vec<(String, String)>,
}

impl Flags {
    fn parse(args: &[String]) -> Self {
        let mut pairs = Vec::new();
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if let Some(key) = a.strip_prefix("--") {
                let mut value = String::new();
                if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                    value = args[i + 1].clone();
                    i += 1;
                }
                pairs.push((key.to_string(), value));
            }
            i += 1;
        }
        Self { pairs }
    }

    fn get(&self, key: &str, default: &str) -> String {
        self.pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| default.to_string())
    }

    fn usize_or(&self, key: &str, default: usize) -> Result<usize, Box<dyn Error>> {
        let raw = self.get(key, &default.to_string());
        raw.parse()
            .map_err(|e| format!("--{key}={raw} 不是数字: {e}").into())
    }

    fn u64_or(&self, key: &str, default: u64) -> Result<u64, Box<dyn Error>> {
        let raw = self.get(key, &default.to_string());
        raw.parse()
            .map_err(|e| format!("--{key}={raw} 不是数字: {e}").into())
    }

    fn path(&self, key: &str, default: &str) -> PathBuf {
        PathBuf::from(self.get(key, default))
    }
}

fn cmd_run(flags: &Flags) -> Result<ExitCode, Box<dyn Error>> {
    let name = flags.get("scenario", gate::SCENARIOS[0].name);
    let spec = gate::scenario(&name).ok_or_else(|| format!("未登记的场景 {name}"))?;
    let samples = flags.usize_or("samples", spec.default_samples)?;
    let inject_us = flags.u64_or("inject-sleep-us", 0)?;
    let out_dir = flags.path("out", CURRENT_DIR);
    std::fs::create_dir_all(&out_dir)?;

    let reps = flags.usize_or("reps", spec.default_reps)?.max(1);
    let mut per_rep = Vec::with_capacity(reps);
    for _ in 0..reps {
        let stats = match spec.name {
            "placeholder_engine_key" => measure_engine(samples, inject_us),
            "latency_collector_overhead" => measure_collector(samples),
            "dict_mmap_open" => dictbench::measure_open(samples),
            "dict_query_cold" => dictbench::measure_query(samples, dictbench::Pass::Cold),
            "dict_query_warm" => dictbench::measure_query(samples, dictbench::Pass::Warm),
            "engine_key" => enginebench::measure_key(samples),
            "engine_key_fuzzy_on" => enginebench::measure_key_fuzzy_on(samples),
            other => return Err(format!("场景 {other} 还没有对应的测量代码").into()),
        }
        .ok_or_else(|| format!("场景 {name} 没有采到样本"))?;
        per_rep.push(stats);
    }
    // 单次 P99 摆动很大，取各次重复的中位数；max 保留最坏值。
    let stats = report::median_stats(&per_rep).expect("至少一次重复");

    let bench = report::BenchReport {
        report_version: report::BenchReport::VERSION,
        scenario: spec.name.to_string(),
        generated_at_unix_secs: report::now_unix_secs(),
        host: report::collect_host_info(),
        stats,
        red_lines: spec.red_lines,
        notes: {
            let is_engine = spec.name.starts_with("engine_key");
            let workload = if spec.name.starts_with("dict_") || is_engine {
                let needs_dict = if is_engine {
                    "引擎按键场景"
                } else {
                    "词库 mmap 场景"
                };
                if dictbench::dict_ready() {
                    let extra = if is_engine {
                        format!("，负载 {}", enginebench::workload())
                    } else {
                        String::new()
                    };
                    format!(
                        "{needs_dict}，词库 {}{extra}",
                        dictbench::dict_path().display()
                    )
                } else {
                    format!(
                        "{needs_dict}，但 {} 不存在（先跑 scripts/fetch-rime-ice.sh 与 ime-dict-tool build）",
                        dictbench::dict_path().display()
                    )
                }
            } else if inject_us == 0 {
                "占位工作负载，无故障注入".to_string()
            } else {
                format!("人为注入 sleep: inject_sleep_us={inject_us}")
            };
            format!("{workload}, reps={reps}")
        },
    };

    let path = out_dir.join(format!("{}.json", bench.scenario));
    bench.write_json(&path)?;
    println!("{}", bench.render());
    println!(
        "  host: {} / {} cores / load {} {} {} / commit {}",
        bench.host.cpu_model,
        bench.host.cores,
        bench.host.load_avg[0],
        bench.host.load_avg[1],
        bench.host.load_avg[2],
        bench.host.commit,
    );
    println!("  → {}", path.display());
    Ok(ExitCode::SUCCESS)
}

/// 测量占位引擎的单次按键延迟。
fn measure_engine(samples: usize, inject_us: u64) -> Option<ime_bench::report::LatencyStats> {
    let mut collector = LatencyCollector::new(samples);
    let mut engine =
        fixture::PlaceholderEngine::new(7).with_sleep(Duration::from_micros(inject_us));
    // 预热不计入样本：分支预测与页错误会污染 P50。
    let warmup = (samples / 10).max(100);
    for i in 0..warmup {
        let out = engine.process_key(fixture::sample_event(i));
        std::hint::black_box(&out);
    }
    ime_core::ImeEngine::reset(&mut engine);

    let mut sink = 0usize;
    for i in 0..samples {
        let ev = std::hint::black_box(fixture::sample_event(i));
        let out = collector.measure(|| engine.process_key(ev));
        sink += usize::from(out.consumed) + out.candidates.visible().len();
        std::hint::black_box(&out);
    }
    std::hint::black_box(sink);
    collector.stats()
}

/// 只测采集器自身的打点开销（度量工具不能吃掉预算）。
fn measure_collector(samples: usize) -> Option<ime_bench::report::LatencyStats> {
    let mut collector = LatencyCollector::new(samples);
    let mut sink = 0u64;
    for i in 0..samples {
        sink = sink.wrapping_add(collector.measure(|| std::hint::black_box(i as u64)));
    }
    std::hint::black_box(sink);
    collector.stats()
}

fn cmd_gate(flags: &Flags) -> Result<ExitCode, Box<dyn Error>> {
    let baseline_dir = flags.path("baseline", BASELINE_DIR);
    let current_dir = flags.path("current", CURRENT_DIR);
    let only = flags.get("scenario", "");
    let mut failed = false;

    for spec in gate::SCENARIOS {
        if !only.is_empty() && only != spec.name {
            continue;
        }
        let baseline = load(&baseline_dir, spec.name);
        let current = load(&current_dir, spec.name);
        let mut violations = gate::missing_report(spec, baseline.as_ref(), current.as_ref());
        if let Some(cur) = current.as_ref() {
            violations.extend(gate::evaluate(spec, baseline.as_ref(), cur));
        }
        if violations.is_empty() {
            let cur = current.expect("已确认存在");
            let base = baseline.expect("已确认存在");
            println!(
                "PASS {} (P99 {:.3}µs, 基线 {:.3}µs, 比值 {:.2}x, 上限 {:.2}x)",
                spec.name,
                cur.stats.p99_ns as f64 / 1000.0,
                base.stats.p99_ns as f64 / 1000.0,
                cur.stats.p99_ns as f64 / base.stats.p99_ns.max(1) as f64,
                gate::MAX_P99_REGRESSION_RATIO,
            );
        } else {
            failed = true;
            println!("FAIL {}", spec.name);
            for v in violations {
                println!("     ✗ {v}");
            }
        }
    }

    if only.is_empty() {
        println!(
            "门禁汇总：{} 个场景，P99 相对劣化上限 {:.0}%",
            gate::SCENARIOS.len(),
            (gate::MAX_P99_REGRESSION_RATIO - 1.0) * 100.0,
        );
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn load(dir: &Path, name: &str) -> Option<report::BenchReport> {
    let path = dir.join(format!("{name}.json"));
    match report::BenchReport::read_json(&path) {
        Ok(r) => Some(r),
        Err(e) => {
            eprintln!("  (读取 {} 失败: {e})", path.display());
            None
        }
    }
}

fn cmd_promote(flags: &Flags) -> Result<ExitCode, Box<dyn Error>> {
    let from = flags.path("from", CURRENT_DIR);
    let to = flags.path("to", BASELINE_DIR);
    std::fs::create_dir_all(&to)?;
    let mut count = 0;
    for spec in gate::SCENARIOS {
        let src = from.join(format!("{}.json", spec.name));
        if src.is_file() {
            let dst = to.join(format!("{}.json", spec.name));
            std::fs::copy(&src, &dst)?;
            println!("基线更新: {}", dst.display());
            count += 1;
        } else {
            eprintln!("跳过 {}（{} 不存在）", spec.name, src.display());
        }
    }
    if count == 0 {
        return Err("没有任何当前结果可提升为基线，先运行 `ime-bench run`".into());
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_list() {
    for spec in gate::SCENARIOS {
        println!(
            "{:<32} samples={} P50<{}µs P99<{}µs min_n={}  — {}",
            spec.name,
            spec.default_samples,
            spec.red_lines.p50_ns_max / 1000,
            spec.red_lines.p99_ns_max / 1000,
            spec.red_lines.min_samples,
            spec.description,
        );
    }
}
