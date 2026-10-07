//! 阶段 1 的占位工作负载。
//!
//! **这不是拼音引擎，也不含任何拼音逻辑**（阶段 1 禁止项）。
//! 它实现 [`ime_core::ImeEngine`]，做固定容量的字节追加 + 定长候选拷贝，
//! 用途只有两个：
//!
//! 1. 让延迟采集与 CI 门禁在真实调用路径上被验证（阶段 1 验收标准第 2 条）；
//! 2. 给阶段 3 的真引擎提供一个「比直通贵、比真引擎便宜」的量级参照。
//!
//! `inject_sleep` 是红线验证用的故障注入开关：把它设为非零，
//! 门禁必须失败。这是故意的、可控的失败，用来证明门禁不是摆设。

use std::time::Duration;

use ime_core::Candidate;
use ime_core::CandidateKind;
use ime_core::EngineOutput;
use ime_core::ImeEngine;
use ime_core::Key;
use ime_core::KeyEvent;

/// 占位引擎内部拼音缓冲的容量（字节）。
pub const PLACEHOLDER_INPUT_CAP: usize = 32;

/// 一组合成候选词，刻意与中文无关，避免被误认为拼音逻辑。
const SYNTHETIC_WORDS: [&str; 9] = [
    "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india",
];

/// 占位引擎。
pub struct PlaceholderEngine {
    buf: [u8; PLACEHOLDER_INPUT_CAP],
    len: usize,
    page_size: usize,
    inject_sleep: Duration,
}

impl PlaceholderEngine {
    /// 创建占位引擎，`page_size` 为一页返回的候选条数（1..=9）。
    pub fn new(page_size: usize) -> Self {
        Self {
            buf: [0; PLACEHOLDER_INPUT_CAP],
            len: 0,
            page_size: page_size.clamp(1, 9),
            inject_sleep: Duration::ZERO,
        }
    }

    /// 设置故障注入：每次按键先睡眠 `d`，用于证明 CI 红线会真的失败。
    pub fn with_sleep(mut self, d: Duration) -> Self {
        self.inject_sleep = d;
        self
    }

    /// 当前缓冲长度，供测试断言。
    pub fn input_len(&self) -> usize {
        self.len
    }

    fn rebuild(&self, score: u64) -> EngineOutput {
        let mut out = EngineOutput::passthrough();
        out.consumed = true;
        // 缓冲区只写入 ASCII 小写字母，转换必然成功。
        let text = std::str::from_utf8(&self.buf[..self.len]).expect("占位引擎只写入 ASCII");
        out.preedit.set_text_at_end(text);

        for slot in 0..self.page_size {
            let idx = (slot + score as usize) % SYNTHETIC_WORDS.len();
            let word = SYNTHETIC_WORDS[idx];
            let kind = if slot == 0 {
                CandidateKind::Sentence
            } else if word.len() <= 4 {
                CandidateKind::SingleChar
            } else {
                CandidateKind::Phrase
            };
            out.candidates.push(Candidate::new(word, "syn", kind));
        }
        out.candidates
            .set_paging(0, self.page_size as u32 + 5, true, false);
        out
    }
}

impl ImeEngine for PlaceholderEngine {
    fn process_key(&mut self, ev: KeyEvent) -> EngineOutput {
        if !self.inject_sleep.is_zero() {
            std::thread::sleep(self.inject_sleep);
        }
        // 松开事件与不认识的按键一律直通（总 Spec 0.2 第 1 条）。
        if !ev.pressed {
            return EngineOutput::passthrough();
        }
        match ev.key {
            Key::Letter(c) => {
                let mut tmp = [0u8; 4];
                for byte in c.encode_utf8(&mut tmp).as_bytes() {
                    if self.len < PLACEHOLDER_INPUT_CAP {
                        self.buf[self.len] = *byte;
                        self.len += 1;
                    }
                }
                let score: u64 = self.buf[..self.len].iter().map(|x| u64::from(*x)).sum();
                self.rebuild(score)
            }
            Key::Backspace => {
                self.len = self.len.saturating_sub(1);
                self.rebuild(self.len as u64)
            }
            _ => EngineOutput::passthrough(),
        }
    }

    fn reset(&mut self) {
        self.len = 0;
        self.buf = [0; PLACEHOLDER_INPUT_CAP];
    }
}

/// 生成确定性的按键序列：11 次字母、1 次不认识的键、12 次退格为一个小节，
/// 模拟连打与删除交替，覆盖消费与直通两条路径。
pub fn sample_event(i: usize) -> KeyEvent {
    const CYCLE: usize = 24;
    let key = match i % CYCLE {
        0..=10 => Key::Letter((b'a' + (i % 26) as u8) as char),
        11 => Key::Other(0xff00_0000),
        _ => Key::Backspace,
    };
    ime_core::KeyEvent {
        key,
        mods: ime_core::Modifiers::NONE,
        pressed: true,
        time_us: (i as u64) * 66_666,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ime_core::Modifiers;

    fn press(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            mods: Modifiers::NONE,
            pressed: true,
            time_us: 1,
        }
    }

    #[test]
    fn letters_are_consumed_and_build_a_page() {
        let mut e = PlaceholderEngine::new(7);
        let out = e.process_key(press(Key::Letter('n')));
        assert!(out.consumed);
        assert_eq!(out.preedit.text.as_str(), "n");
        assert_eq!(out.candidates.visible().len(), 7);
        assert!(out.commit.is_none(), "稳态按键路径不得产生上屏");
        assert!(out.candidates.has_next);
    }

    #[test]
    fn unknown_keys_and_releases_pass_through() {
        let mut e = PlaceholderEngine::new(7);
        for key in [
            Key::Other(0x1234),
            Key::Unknown,
            Key::Enter,
            Key::Symbol('\''),
        ] {
            let out = e.process_key(press(key));
            assert!(!out.consumed, "{key:?} 必须直通");
            assert!(out.preedit.text.is_empty());
            assert!(out.candidates.visible().is_empty());
        }
        let out = e.process_key(KeyEvent {
            key: Key::Letter('a'),
            mods: Modifiers::NONE,
            pressed: false,
            time_us: 2,
        });
        assert!(!out.consumed);
    }

    #[test]
    fn backspace_and_reset_match_fresh_state() {
        let mut e = PlaceholderEngine::new(7);
        for c in "nihao".chars() {
            e.process_key(press(Key::Letter(c)));
        }
        assert_eq!(e.input_len(), 5);
        for _ in 0..5 {
            e.process_key(press(Key::Backspace));
        }
        assert_eq!(e.input_len(), 0);
        let after_backspaces = e.process_key(press(Key::Letter('x')));
        e.reset();
        let after_reset = e.process_key(press(Key::Letter('x')));
        assert_eq!(
            after_backspaces.preedit.text.len(),
            after_reset.preedit.text.len()
        );
        // 缓冲溢出也不 panic。
        for i in 0..1000 {
            e.process_key(press(Key::Letter((b'a' + (i % 26) as u8) as char)));
        }
        assert_eq!(e.input_len(), PLACEHOLDER_INPUT_CAP);
    }

    #[test]
    fn injected_sleep_reaches_the_measured_latency() {
        // 红线机制的证据：注入的 sleep 必须体现在采集到的延迟里。
        let mut e = PlaceholderEngine::new(9).with_sleep(Duration::from_millis(3));
        let mut c = crate::collector::LatencyCollector::new(16);
        for _ in 0..4 {
            let ev = press(Key::Letter('a'));
            c.measure(|| e.process_key(ev));
        }
        assert!(c.percentile(50.0).expect("有样本") > 2_000_000);
    }

    #[test]
    fn page_size_is_clamped_into_the_keyboard_reachable_range() {
        for (raw, want) in [(0, 1), (1, 1), (9, 9), (99, 9)] {
            let mut e = PlaceholderEngine::new(raw);
            let out = e.process_key(press(Key::Letter('a')));
            assert_eq!(out.candidates.visible().len(), want, "page_size={raw}");
        }
    }
}
