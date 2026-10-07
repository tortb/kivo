//! 验收标准第 4 条：随机按键序列 10 万次不 panic、不死循环。
//!
//! 这里能断言的是"不 panic"（panic 会让测试失败）与"输出契约不破"
//! （直通必须干净、串长不越界、一页不超过 9 条）；"不死循环"由超时兜底 ——
//! 序列里每 4096 键强制 `reset()` 一次，把组合串长度压回去，
//! 否则一次卡死会拖住整个测试。
//!
//! 种子是固定的 LCG，不是 `rand`：挂了能按同一种子原样复现。

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use ime_core::candidate::MAX_CANDIDATES_PER_PAGE;
use ime_core::dict::Dict;
use ime_core::engine::ImeEngine;
use ime_core::engine_impl::PinyinEngine;
use ime_core::input::{Arrow, BareModifier, Key, KeyEvent, Modifiers};
use ime_core::lattice::MAX_INPUT_BYTES;
use ime_core::prefix::KeyPrefixes;

const CORPUS: &str = concat!(
    "你\tni\t500000\n",
    "好\thao\t400000\n",
    "你好\tni hao\t900000\n",
    "中\tzhong\t800000\n",
    "国\tguo\t700000\n",
    "中国\tzhong guo\t600000\n",
    "人\tren\t200000\n",
    "民\tmin\t300000\n",
    "人民\tren min\t500000\n",
    "的\tde\t950000\n",
    "我\two\t900000\n",
    "是\tshi\t880000\n",
);

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn fix() -> (PathBuf, Dict, KeyPrefixes) {
    let body = "---\nname: fuzz\nversion: \"1.0\"\nsort: by_weight\n...\n";
    let src = ime_dict_tool::DictSource::from_text(
        "fuzz.dict.yaml".to_string(),
        format!("{body}{CORPUS}"),
    )
    .expect("合成词库可解析");
    let built = ime_dict_tool::assemble(vec![src], "fuzz-test").expect("合成词库可构建");
    let path = std::env::temp_dir().join(format!(
        "ime-fuzz-{}-{}.ridx",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, &built.bytes).expect("临时词库可写");
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    (path, dict, prefixes)
}

/// 确定性 LCG（`SplitMix64` 的乘数）：够乱、可复现、零依赖。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const SYMBOLS: &[char] = &[
    '\'', ',', '.', '?', '!', ';', ':', '(', ')', '<', '>', '-', '=', '@', '#', '$', '~', '`', '\\',
];
const MODS: [Modifiers; 7] = [
    Modifiers::NONE,
    Modifiers::SHIFT,
    Modifiers::CTRL,
    Modifiers::ALT,
    Modifiers::SUPER,
    Modifiers::CAPS_LOCK,
    Modifiers::NUM_LOCK,
];
const BARES: [BareModifier; 5] = [
    BareModifier::Shift,
    BareModifier::Control,
    BareModifier::Alt,
    BareModifier::Super,
    BareModifier::CapsLock,
];
const ARROWS: [Arrow; 4] = [Arrow::Left, Arrow::Right, Arrow::Up, Arrow::Down];

/// 造一个按键事件：字母/数字/符号/控制键/裸修饰键/松开事件都覆盖到。
fn rand_event(rng: &mut Rng, time_us: u64) -> KeyEvent {
    let mods = MODS[usize::try_from(rng.below(MODS.len() as u64)).unwrap()];
    let pressed = rng.below(10) < 8;
    let key = match rng.below(100) {
        0..=54 => {
            Key::Letter(LETTERS[usize::try_from(rng.below(LETTERS.len() as u64)).unwrap()] as char)
        }
        55..=64 => Key::Digit(u8::try_from(rng.below(10)).unwrap()),
        65..=79 => Key::Symbol(SYMBOLS[usize::try_from(rng.below(SYMBOLS.len() as u64)).unwrap()]),
        80 => Key::Space,
        81 => Key::Enter,
        82 => Key::Escape,
        83 => Key::Backspace,
        84 => Key::Delete,
        85 => Key::Tab,
        86 => Key::PageUp,
        87 => Key::PageDown,
        88 => Key::Home,
        89 => Key::End,
        90..=94 => Key::Arrow(ARROWS[usize::try_from(rng.below(ARROWS.len() as u64)).unwrap()]),
        95..=97 => {
            Key::BareModifier(BARES[usize::try_from(rng.below(BARES.len() as u64)).unwrap()])
        }
        98 => Key::Function(u8::try_from(rng.below(13)).unwrap()),
        _ => Key::Unknown,
    };
    KeyEvent {
        key,
        mods,
        pressed,
        time_us,
    }
}

#[test]
fn one_hundred_thousand_random_keys_never_panic_nor_break_the_output_contract() {
    let (path, dict, prefixes) = fix();
    let mut e = PinyinEngine::new(&dict, &prefixes);
    let mut rng = Rng(0x5EED_2026_1007);
    let (mut consumed, mut passthrough, mut commits) = (0usize, 0usize, 0usize);

    for i in 0..100_000u64 {
        let ev = rand_event(&mut rng, i);
        let out = e.process_key(ev);
        if out.consumed {
            consumed += 1;
            assert!(
                usize::from(out.preedit.caret_bytes) <= out.preedit.text.len(),
                "{ev:?} 给出光标越界的 preedit"
            );
            assert!(
                usize::from(out.candidates.len) <= MAX_CANDIDATES_PER_PAGE,
                "{ev:?} 一页候选数越界"
            );
            assert!(
                usize::from(out.candidates.len) <= out.candidates.total_candidates as usize,
                "{ev:?} 本页条数大于总数"
            );
            if out.commit.is_some() {
                commits += 1;
            }
        } else {
            passthrough += 1;
            // 阶段 1 定死的契约：直通 = 什么都不带，前端才敢原样把键交还应用。
            assert!(
                out.preedit.text.is_empty()
                    && out.candidates.visible().is_empty()
                    && out.commit.is_none(),
                "{ev:?} 直通却夹带了显示状态，等于吞键"
            );
        }
        assert!(
            out.preedit.text.len() <= MAX_INPUT_BYTES,
            "{ev:?} 组合串越界"
        );
        if i % 4096 == 4095 {
            e.reset();
        }
    }

    assert!(consumed > 0, "10 万键里一个都没消费，说明状态机没被走到");
    assert!(passthrough > 0, "10 万键全都吞了，说明直通分支没被走到");
    assert!(commits > 0, "10 万键里没选过一次词，选词路径没被覆盖");
    println!("随机按键 10 万次：消费 {consumed}、直通 {passthrough}、上屏 {commits}，无 panic");
    std::fs::remove_file(&path).expect("临时词库可删");
}
