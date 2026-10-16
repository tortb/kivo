//! 阶段 3 验收项：真引擎的**单次按键**延迟（总 Spec 0.2 第 3 条：P50 < 0.5ms、P99 < 2ms）。
//!
//! 被测对象是 `PinyinEngine::process_key` 的整体 —— 切分、增量建格、Viterbi、候选池重建、
//! 输出拷贝全在里面。不测"建一格 + 跑一次 DP"的孤立组合，那种量法绕开了候选与输出路径，
//! 会给出误导性的好数字（`docs/phase-3.md` §6.4）。
//!
//! 工作负载 = 逐字母打完整句 → 逐字退干净 → 下一句，如此循环。退格与字母各占一半，
//! 因为退格是真实输入里的一半按键，且它走的是另一条代码路径（LIFO 账本 + 重建，见 D9）。
//! 句子集合见 [`SENTENCES`]，最长串 42 字母 ≈ 15 音节，在 Spec 的"20 个音节以内"之内；
//! 按键数与最长串长度由 [`workload`] 现算并写进报告备注，不手写。
//!
//! 词库缺失、或有句子在词库里查不到候选时返回 `None`：CI 把该场景标成未验证，而不是伪造通过。

use ime_core::candidate::CandidatePage;
use ime_core::dict::Dict;
use ime_core::engine::ImeEngine;
use ime_core::engine_impl::PinyinEngine;
use ime_core::fuzzy::{FuzzyConfig, FuzzyTable};
use ime_core::input::{Key, KeyEvent, Modifiers};
use ime_core::prefix::KeyPrefixes;
use ime_core::EngineOutput;

use crate::collector::LatencyCollector;
use crate::dictbench;
use crate::report::LatencyStats;

/// 负载句子：真实拼音串、无分隔符（模拟正常连打）。
///
/// 只统计字母数（可直接核实），不手写音节数——音节切分是引擎自己的事，
/// 手工标注一旦写错就成了报告里的假数字。按键数与最长串长度由 [`workload`] 现算并写进报告备注。
///
/// **覆盖到 Spec 声明的上界**（D19 于 2026-10-16 定为 B 案）：最后两条是为「整句 20 个音节以内」
/// 补的长串——按预期读法分别是 20 与 16 音节（45/58 字母），补上之前最长只有 42 字母 ≈15 音节，
/// 也就是 16–20 音节这一段从没被门禁采过（`docs/phase-3.md` §13）。
/// 音节数不写进断言，因为那要引擎自己切；这里只保证**长度分布**覆盖到上界，
/// 并由 [`sentences_hit_dict`] 自证每条都能查出候选（查不到就返回 `None`，整条场景标未验证）。
pub const SENTENCES: &[&str] = &[
    "zhongguorenmin",
    "jintianqibucuo",
    "woxihuanchifan",
    "chongqinghangbanka",
    "keyibangwochakan",
    "woxiangqushanghaikanbing",
    "zhegejianshenmeqingkuang",
    "womenxuyaozaijingjishang",
    "jintianxiawomenyiqiqucantingchifan",
    "xiwangninengbangwochakanxiazhouriqideanpai",
    // 以下两条 = 16–20 音节档，专门用来覆盖 Spec 的上界
    "jintianxiawomenyiqiqucantingchifanranhousanbu",
    "xiwangninengbangwochakanxiazhouriqideanpaishangwushijianma",
];

const BACKSPACE: KeyEvent = KeyEvent {
    key: Key::Backspace,
    mods: Modifiers::NONE,
    pressed: true,
    time_us: 0,
};

fn letter(c: char) -> KeyEvent {
    KeyEvent::press(Key::from_char(c), Modifiers::NONE, 0)
}

/// 一次按键要产生多少工作量：把输出里的关键长度揉进 `sink`，防止整条路径被优化掉。
fn account(out: &EngineOutput, sink: &mut usize) {
    let page: &CandidatePage = &out.candidates;
    *sink += usize::from(out.consumed)
        + usize::from(page.len)
        + page.total_candidates as usize
        + out.preedit.text.as_str().len()
        + out.commit.as_deref().map_or(0, str::len);
    std::hint::black_box(out);
}

/// 一串按键跑完（不计时）：预热用。
fn drive_unmeasured(engine: &mut PinyinEngine<'_>, events: &[KeyEvent], sink: &mut usize) {
    for &ev in events {
        let out = engine.process_key(ev);
        account(&out, sink);
    }
}

/// 一串按键跑完并逐个计时。
fn drive_measured(
    engine: &mut PinyinEngine<'_>,
    events: &[KeyEvent],
    collector: &mut LatencyCollector,
    sink: &mut usize,
) {
    for &ev in events {
        let out = collector.measure(|| engine.process_key(ev));
        account(&out, sink);
    }
}

/// 一轮的按键序列：每句 = 逐字母 + 逐字退格。
fn schedule() -> Vec<KeyEvent> {
    let mut ev = Vec::new();
    for sentence in SENTENCES {
        ev.extend(sentence.chars().map(letter));
        ev.extend(std::iter::repeat_n(BACKSPACE, sentence.chars().count()));
    }
    ev
}

/// 每句打满之后必须至少有一个候选，否则这条句子对引擎来说是空转，量出来的延迟不算数。
fn sentences_hit_dict(dict: &Dict, prefixes: &KeyPrefixes) -> Vec<&'static str> {
    let mut missing = Vec::new();
    for sentence in SENTENCES {
        let mut engine = PinyinEngine::new(dict, prefixes);
        let mut last = EngineOutput::passthrough();
        let mut sink = 0usize;
        for c in sentence.chars() {
            last = engine.process_key(letter(c));
            account(&last, &mut sink);
        }
        std::hint::black_box(sink);
        if !last.consumed || last.candidates.total_candidates == 0 {
            missing.push(*sentence);
        }
    }
    missing
}

/// 单次按键延迟分布：先预热一整轮（分支预测、页错误、词库首访都会污染 P50），再采样。
///
/// `fuzzy_table` 是引擎挂的模糊音表：传 `None` 就是阶段 3 已验收的那条路径，
/// 传 `Some(all_on)` 就是 Spec 阶段 4 要的"全部模糊音开启的最坏情况"。
/// 两个场景必须共用同一份负载与同一套采样代码，否则"最坏情况"和基线就不是可比的了。
pub fn measure_key(samples: usize) -> Option<LatencyStats> {
    measure_key_with(samples, None)
}

/// 最坏情况档：四组模糊音全开（`FuzzyConfig::all_on`），其余与 [`measure_key`] 完全一致。
#[must_use = "返回的是延迟分布，None 表示没采到样本"]
pub fn measure_key_fuzzy_on(samples: usize) -> Option<LatencyStats> {
    let table = FuzzyTable::new(&FuzzyConfig::all_on());
    measure_key_with(samples, Some(&table))
}

fn measure_key_with(samples: usize, fuzzy_table: Option<&FuzzyTable>) -> Option<LatencyStats> {
    if !dictbench::dict_ready() || samples == 0 {
        return None;
    }
    let dict = Dict::open(&dictbench::dict_path()).ok()?;
    let prefixes = KeyPrefixes::from_dict(&dict)?;
    let missing = sentences_hit_dict(&dict, &prefixes);
    if !missing.is_empty() {
        eprintln!(
            "enginebench: 负载句子在词库里查不到候选，延迟数字没有意义：{}",
            missing.join(", ")
        );
        return None;
    }

    let events = schedule();
    let mut engine = PinyinEngine::new(&dict, &prefixes);
    engine.attach_fuzzy(fuzzy_table);
    let mut sink = 0usize;
    drive_unmeasured(&mut engine, &events, &mut sink);

    // 一轮产出的样本数固定，按轮取整到 >= samples；环形缓冲按实际记录数开容量，
    // 这样 `dropped_samples` 恒为 0，报告里的 samples 就是真实样本数。
    let rounds = samples.div_ceil(events.len()).max(1);
    let recorded = rounds * events.len();
    let mut collector = LatencyCollector::new(recorded);
    for _ in 0..rounds {
        drive_measured(&mut engine, &events, &mut collector, &mut sink);
        engine.reset();
    }
    std::hint::black_box(sink);
    collector.stats()
}

/// 负载规模，写进报告备注（字母数与按键数由 [`SENTENCES`] 现算，不手写）。
#[must_use = "返回的是要显示的工作量"]
pub fn workload() -> String {
    let keys = schedule().len();
    let longest = SENTENCES.iter().map(|s| s.len()).max().unwrap_or(0);
    format!(
        "{} 句 / 每轮 {keys} 键（字母与退格各半），最长串 {longest} 字母",
        SENTENCES.len(),
    )
}
