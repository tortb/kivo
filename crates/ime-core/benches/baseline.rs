//! 阶段 0 基线：一条命令复现审计里引用的核心数据。
//!
//! ```sh
//! cargo bench -p ime-core
//! ```
//!
//! 需要先构建词库（`scripts/fetch-rime-ice.sh` + `cargo run -p ime-dict-tool -- build`），
//! 或用 `RUST_IME_DICT` 指向任意 `.ridx`。输出：词库体积、冷启动加载时间、
//! 单次按键 P50/P99/P99.9、常驻内存。
//!
//! 与 `ime-bench` 的分工：那边是带门禁比值的回归工具（键盘场景、基线 JSON），
//! 这里是**不依赖历史基线**的绝对数，供审计与对外报告引用。

#![forbid(unsafe_code)]

use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ime_core::fuzzy::{FuzzyConfig, FuzzyTable};
use ime_core::prefix::KeyPrefixes;
use ime_core::{Dict, ImeEngine, Key, KeyEvent, Modifiers, PinyinEngine};

/// 覆盖 1–20 音节、含简拼与长句的输入负载；长度上界对应总 Spec 的 20 音节。
const SENTENCES: &[&str] = &[
    "n",
    "ni",
    "nihao",
    "shijian",
    "woaibeijing",
    "jintiantianqizenmeyang",
    "womenyiqiqugongyuanba",
    "zhegewentijiejuelema",
    "zhongguorenminyinhang",
    "xinhuashejizhebaodao",
    "shoujikaifazhegongju",
    "tianqiyubaoshuomingtian",
    "yuyanmoxingxunlian",
    "zhongwenshurufashiyong",
    "pingguoyinggaizenmexie",
    "qingkongyixiachongxinshuru",
    "jisuanjikexueyujishu",
    "renniyongzuohaodefangshi",
    "xuexiyuanlizhidaoshijian",
    "zhuangkuai",
];

/// 每句重复多少轮；轮数 × 总字母数就是样本量。
const ROUNDS: usize = 200;

fn main() {
    let path = dict_path();
    println!("== ime-core baseline ==");
    println!("dict: {}", path.display());

    let bytes = std::fs::metadata(&path)
        .map(|m| m.len())
        .unwrap_or_else(|e| fail(&format!("读不到词库元数据 {}: {e}", path.display())));
    println!("dict size: {} B ({:.1} MB)", bytes, bytes as f64 / 1e6);

    let t0 = Instant::now();
    let dict = Dict::open(&path).unwrap_or_else(|e| fail(&format!("打不开词库: {e}")));
    let open = t0.elapsed();
    let t1 = Instant::now();
    let prefixes =
        KeyPrefixes::from_dict(&dict).unwrap_or_else(|| fail("前缀集合建不出来（词库结构不对）"));
    let prefix_build = t1.elapsed();
    println!("cold open: {} µs（含 mmap + 头校验）", open.as_micros());
    println!("prefix build: {} µs", prefix_build.as_micros());
    println!(
        "entries: {}, dict keys: {}, prefix keys: {}, prefix pairs: {}",
        dict.header().entry_count,
        dict.header().key_count,
        prefixes.key_count(),
        prefixes.pair_count()
    );

    let mut engine = PinyinEngine::new(&dict, &prefixes);
    engine.attach_initials(true);

    // 第一下按键可能踩到词库冷页；单独记，不混进稳态分位数。
    let first = time_one(&mut engine, Key::Letter('n'));
    println!("first key (cold page): {:.1} µs", first.as_secs_f64() * 1e6);
    engine.reset();

    // 预热：把 20 句各跑一遍，避免把缺页算进稳态。
    for sentence in SENTENCES {
        type_sentence(&mut engine, sentence);
        engine.reset();
    }

    let mut samples: Vec<Duration> = Vec::with_capacity(4096);
    let mut commit_samples: Vec<Duration> = Vec::with_capacity(512);
    let start = Instant::now();
    for _ in 0..ROUNDS {
        for sentence in SENTENCES {
            for c in sentence.chars() {
                samples.push(time_one(&mut engine, Key::from_char(c)));
            }
            commit_samples.push(time_one(&mut engine, Key::Space));
            engine.reset();
        }
    }
    let elapsed = start.elapsed();

    let keys = summarize(&mut samples);
    let commits = summarize(&mut commit_samples);
    println!(
        "keys: n={} P50 {:.1} µs / P99 {:.1} µs / P99.9 {:.1} µs / max {:.1} µs",
        keys.n, keys.p50, keys.p99, keys.p999, keys.max
    );
    println!(
        "commit(space): n={} P50 {:.1} µs / P99 {:.1} µs / max {:.1} µs",
        commits.n, commits.p50, commits.p99, commits.max
    );
    println!(
        "throughput: {} keys in {:.2} ms ({:.0} keys/s)",
        keys.n + commits.n,
        elapsed.as_secs_f64() * 1e3,
        (keys.n + commits.n) as f64 / elapsed.as_secs_f64()
    );

    // 产品默认档：前后鼻音 + 平翘舌都开。单独跑一组，别把成本藏在"可选功能"里。
    let fuzzy = FuzzyTable::new(&FuzzyConfig::default());
    let mut engine = PinyinEngine::new(&dict, &prefixes);
    engine.attach_initials(true);
    engine.attach_fuzzy(Some(&fuzzy));
    let (fuzzy_keys, fuzzy_commits) = run_load(&mut engine);
    println!(
        "fuzzy(default) keys: P50 {:.1} µs / P99 {:.1} µs / P99.9 {:.1} µs (×{:.2} P99) / commit P99 {:.1} µs",
        fuzzy_keys.p50,
        fuzzy_keys.p99,
        fuzzy_keys.p999,
        fuzzy_keys.p99 / keys.p99,
        fuzzy_commits.p99
    );
    println!(
        "rss: {} MB",
        rss_kb().map_or_else(|| "?".into(), |kb| format!("{:.1}", kb as f64 / 1024.0))
    );
    println!(
        "load average: {}",
        std::fs::read_to_string("/proc/loadavg")
            .map(|s| s.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
            .unwrap_or_else(|_| "?".into())
    );
}

fn dict_path() -> PathBuf {
    if let Some(path) = std::env::var_os("RUST_IME_DICT") {
        return PathBuf::from(path);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx")
}

fn type_sentence(engine: &mut PinyinEngine<'_>, sentence: &str) {
    for c in sentence.chars() {
        let key = Key::from_char(c);
        let _ = engine.process_key(KeyEvent::press(key, Modifiers::NONE, 0));
    }
}

fn time_one(engine: &mut PinyinEngine<'_>, key: Key) -> Duration {
    let t = Instant::now();
    let out = engine.process_key(KeyEvent::press(key, Modifiers::NONE, 0));
    black_box(&out);
    t.elapsed()
}

struct Summary {
    n: usize,
    p50: f64,
    p99: f64,
    p999: f64,
    max: f64,
}

fn summarize(samples: &mut [Duration]) -> Summary {
    samples.sort_unstable();
    let n = samples.len();
    let at = |q: f64| -> f64 {
        if n == 0 {
            return f64::NAN;
        }
        let idx = ((n as f64 - 1.0) * q).round() as usize;
        samples[idx].as_secs_f64() * 1e6
    };
    Summary {
        n,
        p50: at(0.50),
        p99: at(0.99),
        p999: at(0.999),
        max: samples.last().map_or(f64::NAN, |d| d.as_secs_f64() * 1e6),
    }
}

fn rss_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    eprintln!(
        "先构建词库：scripts/fetch-rime-ice.sh && cargo run -p ime-dict-tool -- build \
         --report build/zh-rime-ice-report.txt"
    );
    std::process::exit(1)
}

/// 跑一遍与主负载相同的按键流，返回 (按键分位数, 空格分位数)。
fn run_load(engine: &mut PinyinEngine<'_>) -> (Summary, Summary) {
    for sentence in SENTENCES {
        type_sentence(engine, sentence);
        engine.reset();
    }
    let mut keys = Vec::with_capacity(4096);
    let mut commits = Vec::with_capacity(512);
    for _ in 0..ROUNDS {
        for sentence in SENTENCES {
            for c in sentence.chars() {
                keys.push(time_one(engine, Key::from_char(c)));
            }
            commits.push(time_one(engine, Key::Space));
            engine.reset();
        }
    }
    (summarize(&mut keys), summarize(&mut commits))
}
