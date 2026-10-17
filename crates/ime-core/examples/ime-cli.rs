//! 阶段 3 验收标准第 1 条的 CLI 验证工具：输入拼音串 → 输出前 N 个候选与耗时。
//!
//! 这是**验证工具**，不是产品的一部分（Spec 明写"本阶段只做命令行验证，不接任何前端"），
//! 所以放在 `examples/` 里而不是新开一个 crate —— 见 `docs/phase-3.md` §5 D5。
//! 它与引擎的接触面和前端完全一样：`Dict::open` → `KeyPrefixes::from_dict` →
//! 逐字母 `process_key`。跑在这里能通的按键序列，就该能在任何前端里通。
//!
//! 用法：
//!
//! ```text
//! cargo run -p ime-core --example ime-cli -- <词库.ridx> [-n 条数] <拼音串>...
//! ```
//!
//! 每个拼音串打满之后打印首选与前 N 条候选（含候选类型），末尾打每次按键的延迟分布
//! （`P50/P90/P99/P999/max`，附录 A 口径）。这里的延迟是**当前优化档**的真实值，
//! 与 `ime-bench` 的门禁数字同口径但不等价：那个是绑核 + 采样上万次，这个是人手跑一次的量级。

use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

use ime_core::candidate::CandidateKind;
use ime_core::dict::Dict;
use ime_core::engine::ImeEngine;
use ime_core::engine_impl::PinyinEngine;
use ime_core::input::{Key, KeyEvent, Modifiers};
use ime_core::prefix::KeyPrefixes;

/// 默认打几条候选（Spec 的首页默认值）。
const DEFAULT_TOP_N: usize = 7;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((path, top_n, pinyins)) = parse(&args) else {
        eprintln!(
            "用法: cargo run -p ime-core --example ime-cli -- <词库.ridx> [-n 条数] <拼音串>..."
        );
        std::process::exit(2);
    };
    if pinyins.is_empty() {
        eprintln!("没有拼音串可转");
        std::process::exit(2);
    }

    let dict = match Dict::open(Path::new(&path)) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("词库打开失败（{path}）: {e}");
            std::process::exit(1);
        }
    };
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = PinyinEngine::new(&dict, &prefixes);
    // 简拼打开（决策 D24：能力开关在装配点，默认装配开着）。
    // 这是产品路径的默认值出处：`wd` → 我的、`wo'sd` → 我的，靠的都是这一行。
    engine.attach_initials(true);
    println!(
        "词库 {path}：{} 条词条 / {} 个拼音键",
        dict.header().entry_count,
        dict.header().key_count
    );

    let mut latencies: Vec<u64> = Vec::new();
    let mut failures = 0usize;
    for pinyin in &pinyins {
        match convert(&mut engine, pinyin, top_n, &mut latencies) {
            Some(()) => {}
            None => failures += 1,
        }
    }
    if !latencies.is_empty() {
        print_latency(&latencies);
    }
    // 任一串打不通（组合没建立起来 / 一个候选都没有）就以非 0 退出，方便脚本与 CI 接。
    if failures > 0 {
        std::process::exit(1);
    }
}

/// 解析命令行。词库路径必须是第一个参数；`-n` 之后跟条数；其余都当成拼音串。
fn parse(args: &[String]) -> Option<(String, usize, Vec<String>)> {
    let first = args.first()?;
    let mut top_n = DEFAULT_TOP_N;
    let mut pinyins: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "-n" {
            top_n = args.get(i + 1)?.parse().ok().filter(|n| *n > 0)?;
            i += 2;
            continue;
        }
        pinyins.push(args[i].clone());
        i += 1;
    }
    Some((first.clone(), top_n, pinyins))
}

/// 打满一个拼音串（先清空上一次的组合），打印前 N 条候选。
fn convert(
    engine: &mut PinyinEngine<'_>,
    pinyin: &str,
    top_n: usize,
    latencies: &mut Vec<u64>,
) -> Option<()> {
    engine.reset();
    let mut out = engine.process_key(KeyEvent::press(Key::Escape, Modifiers::NONE, 0));
    for c in pinyin.chars() {
        let start = Instant::now();
        out = engine.process_key(KeyEvent::press(Key::from_char(c), Modifiers::NONE, 0));
        latencies.push(start.elapsed().as_nanos() as u64);
    }
    let page = &out.candidates;
    println!("\n{pinyin}  preedit={}", out.preedit.text.as_str());
    if page.total_candidates == 0 {
        println!("  （没有候选）");
        return None;
    }
    for (i, cand) in page.visible().iter().enumerate().take(top_n) {
        println!(
            "  {:>2}. {:<16} [{}]{}",
            i + 1,
            cand.text.as_str(),
            kind_name(cand.kind),
            if cand.comment.is_empty() {
                String::new()
            } else {
                format!("  «{}»", cand.comment.as_str())
            }
        );
    }
    println!(
        "  —— 共 {} 条候选，首页 {} 条，{}下一页",
        page.total_candidates,
        page.visible().len(),
        if page.has_next { "有" } else { "无" }
    );
    // 让编译器别把整轮按键当死代码删掉：上面只读 page，引擎状态本身也要留在结果里。
    black_box(out.consumed);
    Some(())
}

fn kind_name(kind: CandidateKind) -> &'static str {
    match kind {
        CandidateKind::Sentence => "整句",
        CandidateKind::Phrase => "词组",
        CandidateKind::SingleChar => "单字",
        CandidateKind::User => "用户词",
    }
}

/// 附录 A 的固定格式：`P50/P90/P99/P999/max`，最近秩法（样本少时够用，口径与 ime-bench 一致）。
fn print_latency(samples: &[u64]) {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let at = |q: f64| -> u64 {
        let idx = ((q * (sorted.len() - 1) as f64).round() as usize).min(sorted.len() - 1);
        sorted[idx]
    };
    println!(
        "\n单次按键延迟（{} 次，含退格前的全部字母键）：P50 {}µs / P90 {}µs / P99 {}µs / P999 {}µs / max {}µs",
        sorted.len(),
        us(at(0.50)),
        us(at(0.90)),
        us(at(0.99)),
        us(at(0.999)),
        us(*sorted.last().unwrap_or(&0)),
    );
}

/// 纳秒转微秒，保留 1 位小数以免 0.x 被截成 0。
fn us(ns: u64) -> String {
    format!("{:.1}", ns as f64 / 1000.0)
}
