//! 一次 IBus 引擎激活期间的按键会话：按键翻译 → 引擎 → 信号计划。
//!
//! 这里是 Wayland 前端 `state.rs` 的**语义镜像**，但有一处协议差异必须显式处理：
//! Wayland 前端的「不吞键」是前端**主动转发**按键；IBus 的
//! [`ProcessKeyEvent`](https://github.com/ibus/ibus) 返回值 `false` 就等于转发
//! （应用自己会收到这个键），没有单独的转发请求。
//!
//! 于是有了本模块唯一的记账：**按下返回 `false` 的键，它的松开必须也返回 `false`**，
//! 否则应用收到按下却收不到松开（修饰键会「卡住」）。引擎对松开事件通常返回
//! `consumed == true`（`composition_output`，见 `ime-core/src/engine_impl.rs`），
//! 所以不能直接拿引擎的 `consumed` 当返回值。
//!
//! 按键没有时间戳可用，`time_us` 取进程内的单调时钟；引擎只把它用于单击 Shift
//! 的窗口启发式，不参与正确性判定（`ime-core/src/input.rs` 的契约）。
//!
//! 热路径纪律：本模块不做 IO、不打日志；配置热重载由 service 层在按键前轮询。

use std::time::Instant;

use ime_core::candidate::CandidatePage;
use ime_core::input::{Key, KeyEvent, Modifiers};
use ime_core::{EngineOutput, ImeEngine, InputMode};

use crate::keymap;

/// 同时按住且「按下已放行」的键上限。
///
/// 修饰键组合（Ctrl+C）需要记住 Ctrl 与 C 两个 keycode 的松开，单槽记账会丢掉先按下的
/// 那个，应用侧就是「Ctrl 卡住」。8 个同时按住的放行键已远超正常打字。
const MAX_FORWARDED: usize = 8;

/// 需要发给 IBus daemon / 应用侧的信号计划。
///
/// session 只**算**，发射（async）由 service 层在解锁之后做：
/// 引擎热路径不加锁、不 await。
// 候选页是定长内联的 `Copy` 结构（约 1.1 KB，见 `CandidatePage` 的设计说明）；
// 为了免去每次翻页的堆分配，这里接受枚举体积偏大。
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum SignalOut {
    /// 上屏文本（`CommitText`）。
    CommitText(String),
    /// preedit 更新（`UpdatePreeditText`）；`visible == false` 时为空串清屏。
    UpdatePreeditText {
        /// 组合串。
        text: String,
        /// 光标（字符数，IBus 的 `cursor_pos` 单位）。
        caret: u32,
        /// 是否显示。
        visible: bool,
    },
    /// 候选表更新（`UpdateLookupTable`）；`visible == false` 时隐藏。
    UpdateLookupTable {
        /// 候选页；隐藏时为空页。
        page: CandidatePage,
        /// 是否显示。
        visible: bool,
    },
    /// 状态提示（`UpdateAuxiliaryText`）：中英切换时闪一下「中文/英文」。
    UpdateAuxiliaryText {
        /// 提示文本；`visible == false` 时为空串。
        text: String,
        /// 是否显示。
        visible: bool,
    },
}

/// 一次 `ProcessKeyEvent` 的结果。
#[derive(Clone, Debug)]
pub struct KeyReply {
    /// 返回给 IBus daemon：`true` = 已处理，应用看不到这个键。
    pub handled: bool,
    /// 本键产生的信号。
    pub signals: Vec<SignalOut>,
}

/// 引擎会话。
pub struct Session {
    engine: Box<dyn ImeEngine + Send>,
    /// 上一次发给应用的 preedit，用于跳过无变化的刷新。
    last_preedit: String,
    /// 上一次发出的候选页与可见性，用于只在有变化时发 lookup 信号
    /// （翻页时 preedit 不变，但候选变了）。
    last_page: CandidatePage,
    last_lookup_visible: bool,
    /// 上一次看到的输入模式，用来发现 Shift 切中英。
    last_mode: InputMode,
    /// 「中文/英文」气泡是否还挂在面板上。
    aux_visible: bool,
    /// 按下时返回了 `false` 的 keycode（应用已经收到按下）。
    forwarded: [u32; MAX_FORWARDED],
    forwarded_len: usize,
    /// 进程启动后的单调时钟基准。
    base: Instant,
    /// 上一次喂给引擎的时间，保证非递减。
    last_engine_time: u64,
}

impl Session {
    /// 用给定引擎建会话。
    #[must_use]
    pub fn new(engine: Box<dyn ImeEngine + Send>) -> Self {
        let last_mode = engine.mode();
        Self {
            engine,
            last_preedit: String::new(),
            last_page: CandidatePage::EMPTY,
            last_lookup_visible: false,
            last_mode,
            aux_visible: false,
            forwarded: [0; MAX_FORWARDED],
            forwarded_len: 0,
            base: Instant::now(),
            last_engine_time: 0,
        }
    }

    /// 当前输入模式（中/英）。
    #[must_use]
    pub fn mode(&self) -> InputMode {
        self.engine.mode()
    }

    /// 处理一次 IBus `ProcessKeyEvent(keyval, keycode, state)`，时间取进程单调时钟。
    pub fn process_key(&mut self, keyval: u32, keycode: u32, state: u32) -> KeyReply {
        let now = u64::try_from(self.base.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.process_at(keyval, keycode, state, now)
    }

    /// 同 [`Self::process_key`]，时间由调用方给（测试用）。
    pub fn process_at(&mut self, keyval: u32, keycode: u32, state: u32, time_us: u64) -> KeyReply {
        let t = keymap::translate(keyval, state);
        let engine_time = self.last_engine_time.max(time_us);
        self.last_engine_time = engine_time;
        let ev = if t.pressed {
            KeyEvent::press(t.key, t.mods, engine_time)
        } else {
            KeyEvent::release(t.key, t.mods, engine_time)
        };
        let out = self.engine.process_key(ev);
        let signals = self.apply_output(&out);
        let handled = self.settle_forwarded(keycode, t.pressed, out.consumed);
        KeyReply { handled, signals }
    }

    /// 面板/鼠标来源的合成按键：只有按下，不参与「按下放行 → 松开放行」的记账。
    ///
    /// IBus 的 `PageUp`/`PageDown`/`CursorUp`/`CursorDown` 方法没有 keycode，也不该
    /// 转发给应用；这些动作在引擎里都是一次性状态变更，不依赖配对松开。
    pub fn process_synthetic(&mut self, key: Key) -> Vec<SignalOut> {
        let now = u64::try_from(self.base.elapsed().as_micros()).unwrap_or(u64::MAX);
        let engine_time = self.last_engine_time.max(now);
        self.last_engine_time = engine_time;
        let out = self
            .engine
            .process_key(KeyEvent::press(key, Modifiers::NONE, engine_time));
        self.apply_output(&out)
    }

    /// 面板点选候选（`CandidateClicked` 的 0 基页内下标）：转成数字键，
    /// 与键盘选词同一口径（标签 1..=9，页容量上限也是 9）。
    pub fn click_candidate(&mut self, index: u32) -> Vec<SignalOut> {
        let digit = match u8::try_from(index) {
            Ok(d) if d < 9 => d + 1,
            _ => return Vec::new(),
        };
        self.process_synthetic(Key::Digit(digit))
    }

    /// 重置组合（失焦、`Reset`/`Disable`）：引擎回空闲，应用侧的 preedit/候选清掉。
    pub fn reset(&mut self) -> Vec<SignalOut> {
        self.engine.reset();
        self.forwarded_len = 0;
        self.last_engine_time = 0;
        self.clear_display()
    }

    /// 配置热重载：换引擎并把应用侧的 preedit/候选清掉。
    ///
    /// 保留「按下已放行」的记账：用户可能正按着 Ctrl，换引擎不能让它卡住。
    pub fn replace_engine(&mut self, engine: Box<dyn ImeEngine + Send>) -> Vec<SignalOut> {
        self.engine = engine;
        self.engine.reset();
        self.last_mode = self.engine.mode();
        self.last_engine_time = 0;
        self.clear_display()
    }

    /// 把引擎输出翻成信号计划（语义与 Wayland `state.rs::apply_engine_output` 一致）。
    fn apply_output(&mut self, out: &EngineOutput) -> Vec<SignalOut> {
        let mut signals = Vec::new();
        // 中英切换的气泡提示：切过去闪一下「中文/英文」，下一次按键收掉
        // （面板的 aux 区只有一行，不能当常驻状态条用）。
        let mode = self.engine.mode();
        if mode != self.last_mode {
            self.last_mode = mode;
            self.aux_visible = true;
            signals.push(SignalOut::UpdateAuxiliaryText {
                text: mode_label(mode).to_string(),
                visible: true,
            });
        } else if self.aux_visible {
            self.aux_visible = false;
            signals.push(SignalOut::UpdateAuxiliaryText {
                text: String::new(),
                visible: false,
            });
        }
        // 未消费的键不改变组合：引擎的直通输出是空 preedit/候选，若照抄会把
        // 应用侧还在显示的 preedit 擦掉（Wayland 前端的直通分支同样跳过输出应用）。
        // 气泡的收起不受影响：英文模式下打的每个字都直通，正是要在这里收。
        if !out.consumed {
            return signals;
        }
        if let Some(commit) = &out.commit {
            signals.push(SignalOut::CommitText(commit.clone()));
        }
        let text = out.preedit.text.as_str().to_string();
        // 抬起等「不改变状态」的键会原样重发当前 preedit，不必再发一遍。
        let refresh_only = out.commit.is_none() && text == self.last_preedit;
        if !refresh_only {
            let caret = u32::try_from(out.preedit.caret_chars()).unwrap_or(u32::MAX);
            signals.push(SignalOut::UpdatePreeditText {
                visible: !text.is_empty(),
                text: text.clone(),
                caret,
            });
        }
        self.last_preedit = text;

        // 没有组合串就没有候选（与 state.rs 的 `candidates()` 规则一致）；
        // preedit 没变但翻页/移动高亮的键只靠这一条产生信号。
        let (page, visible) = if self.last_preedit.is_empty() {
            (CandidatePage::EMPTY, false)
        } else {
            let page = out.candidates;
            (page, !page.visible().is_empty())
        };
        if visible != self.last_lookup_visible || !page_eq(&page, &self.last_page) {
            signals.push(SignalOut::UpdateLookupTable { page, visible });
            self.last_page = page;
            self.last_lookup_visible = visible;
        }
        signals
    }

    /// 发出「清空 preedit + 隐藏候选」的信号（只在应用侧真有东西时）。
    fn clear_display(&mut self) -> Vec<SignalOut> {
        let mut signals = Vec::new();
        if self.aux_visible {
            self.aux_visible = false;
            signals.push(SignalOut::UpdateAuxiliaryText {
                text: String::new(),
                visible: false,
            });
        }
        if !self.last_preedit.is_empty() {
            signals.push(SignalOut::UpdatePreeditText {
                text: String::new(),
                caret: 0,
                visible: false,
            });
            self.last_preedit.clear();
        }
        if self.last_lookup_visible || !page_eq(&self.last_page, &CandidatePage::EMPTY) {
            signals.push(SignalOut::UpdateLookupTable {
                page: CandidatePage::EMPTY,
                visible: false,
            });
            self.last_page = CandidatePage::EMPTY;
            self.last_lookup_visible = false;
        }
        signals
    }

    /// 维护「按下放行 → 松开也必须放行」的记账，返回本次 `ProcessKeyEvent` 的返回值。
    fn settle_forwarded(&mut self, keycode: u32, pressed: bool, consumed: bool) -> bool {
        if pressed {
            if !consumed {
                self.remember_forwarded(keycode);
            }
            return consumed;
        }
        if self.forget_forwarded(keycode) {
            // 应用收到过按下：无论引擎是否吃掉松开，都必须把松开交还应用。
            return false;
        }
        consumed
    }

    fn remember_forwarded(&mut self, keycode: u32) {
        if self.forwarded[..self.forwarded_len].contains(&keycode) {
            return;
        }
        if self.forwarded_len < MAX_FORWARDED {
            self.forwarded[self.forwarded_len] = keycode;
            self.forwarded_len += 1;
        }
    }

    /// 移除并报告该 keycode 是否记过账。
    fn forget_forwarded(&mut self, keycode: u32) -> bool {
        let slots = &mut self.forwarded[..self.forwarded_len];
        let Some(pos) = slots.iter().position(|&k| k == keycode) else {
            return false;
        };
        slots[pos] = slots[self.forwarded_len - 1];
        self.forwarded_len -= 1;
        true
    }
}

/// 中英提示的短标签（面板 aux 区只有一行）。
fn mode_label(mode: InputMode) -> &'static str {
    match mode {
        InputMode::Chinese => "中文",
        InputMode::English => "英文",
    }
}

/// 两张候选页是否等价（`CandidatePage` 没实现 `PartialEq`，这里按字段比）。
fn page_eq(a: &CandidatePage, b: &CandidatePage) -> bool {
    a.page_index == b.page_index
        && a.total_candidates == b.total_candidates
        && a.has_next == b.has_next
        && a.has_prev == b.has_prev
        && a.selected == b.selected
        && a.visible() == b.visible()
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use ime_core::input::{Key, Modifiers};
    use ime_core::{Candidate, CandidateKind};

    use super::*;

    /// 按脚本逐次返回预先造好的引擎输出；脚本空了就直通。
    struct ScriptedEngine {
        outputs: VecDeque<EngineOutput>,
        /// 每次按键前弹出一个模式（模拟引擎内部切中英）。
        modes: VecDeque<InputMode>,
        mode: InputMode,
    }

    impl ScriptedEngine {
        fn new(outputs: impl IntoIterator<Item = EngineOutput>) -> Self {
            Self {
                outputs: outputs.into_iter().collect(),
                modes: VecDeque::new(),
                mode: InputMode::Chinese,
            }
        }
    }

    impl ImeEngine for ScriptedEngine {
        fn process_key(&mut self, _ev: KeyEvent) -> EngineOutput {
            if let Some(mode) = self.modes.pop_front() {
                self.mode = mode;
            }
            self.outputs
                .pop_front()
                .unwrap_or_else(EngineOutput::passthrough)
        }

        fn reset(&mut self) {}

        fn mode(&self) -> InputMode {
            self.mode
        }
    }

    /// 记录每次按键事件，用于验证 keymap 与时间戳。
    struct RecordingEngine {
        seen: Arc<Mutex<Vec<KeyEvent>>>,
    }

    impl ImeEngine for RecordingEngine {
        fn process_key(&mut self, ev: KeyEvent) -> EngineOutput {
            self.seen.lock().expect("测试锁").push(ev);
            EngineOutput::passthrough()
        }

        fn reset(&mut self) {}
    }

    fn session(engine: ScriptedEngine) -> Session {
        Session::new(Box::new(engine))
    }

    fn composing(text: &str, selected: u32) -> EngineOutput {
        let mut page = CandidatePage::EMPTY;
        page.push(Candidate::new("你", "ni", CandidateKind::SingleChar));
        page.push(Candidate::new("拟", "ni", CandidateKind::SingleChar));
        page.set_paging(0, 2, false, false);
        page.selected = selected;
        let mut out = EngineOutput::passthrough();
        out.consumed = true;
        assert!(out.preedit.set_text_at_end(text));
        out.candidates = page;
        out
    }

    fn commit(text: &str) -> EngineOutput {
        let mut out = EngineOutput::passthrough();
        out.consumed = true;
        out.commit = Some(text.to_string());
        out
    }

    const KEY_N: u32 = 0x6e;
    const KEY_A: u32 = 0x61;
    const KEY_SPACE: u32 = 0x20;
    const KEY_F5: u32 = 0xffc2;
    const KEY_CTRL_L: u32 = 0xffe3;
    const KEY_SHIFT_L: u32 = 0xffe1;
    const KEY_C: u32 = 0x63;
    const RELEASE: u32 = 1 << 30;
    /// IBus 修饰位：Control。
    const CONTROL_MASK: u32 = 1 << 2;

    #[test]
    fn composing_key_updates_preedit_and_lookup() {
        let mut s = session(ScriptedEngine::new([
            composing("n", 0),
            composing("n", 0), // 松开：引擎原样重发
        ]));
        let reply = s.process_at(KEY_N, 24, 0, 1_000);
        assert!(reply.handled);
        assert_eq!(reply.signals.len(), 2, "{:?}", reply.signals);
        match &reply.signals[0] {
            SignalOut::UpdatePreeditText {
                text,
                caret,
                visible,
            } => {
                assert_eq!(text, "n");
                assert_eq!(*caret, 1);
                assert!(visible);
            }
            other => panic!("第一个信号应该是 preedit，实际 {other:?}"),
        }
        match &reply.signals[1] {
            SignalOut::UpdateLookupTable { page, visible } => {
                assert!(visible);
                assert_eq!(page.visible().len(), 2);
                assert_eq!(page.selected, 0);
            }
            other => panic!("第二个信号应该是候选表，实际 {other:?}"),
        }

        let release = s.process_at(KEY_N, 24, RELEASE, 2_000);
        assert!(release.handled, "引擎吃掉了组合中的松开");
        assert!(
            release.signals.is_empty(),
            "刷新而无变化时不发信号: {:?}",
            release.signals
        );
    }

    #[test]
    fn commit_clears_preedit_and_hides_table() {
        let mut s = session(ScriptedEngine::new([composing("ni", 0), commit("你")]));
        s.process_at(KEY_N, 24, 0, 1_000);
        let reply = s.process_at(KEY_SPACE, 65, 0, 2_000);
        assert!(reply.handled);
        let signals = &reply.signals;
        assert!(
            matches!(&signals[0], SignalOut::CommitText(t) if t == "你"),
            "{signals:?}"
        );
        assert!(
            matches!(&signals[1], SignalOut::UpdatePreeditText { text, visible, .. } if text.is_empty() && !visible),
            "{signals:?}"
        );
        assert!(
            matches!(&signals[2], SignalOut::UpdateLookupTable { visible, .. } if !visible),
            "上屏后候选表要收起: {signals:?}"
        );
    }

    /// 核心回归：按下没被引擎处理（应用收到了），松开即使被引擎「吃掉」也必须放行。
    #[test]
    fn forwarded_press_forces_release_unhandled() {
        let mut s = session(ScriptedEngine::new([
            EngineOutput::passthrough(),
            EngineOutput::consumed_noop(), // 引擎对松开的典型返回
        ]));
        let press = s.process_at(KEY_F5, 71, 0, 1_000);
        assert!(!press.handled);
        let release = s.process_at(KEY_F5, 71, RELEASE, 2_000);
        assert!(!release.handled, "应用收到按下就必须收到松开");
    }

    /// Ctrl+C：两个键的按下都放行了，两次松开都必须放行（单槽记账会漏掉 Ctrl）。
    #[test]
    fn chord_releases_are_all_forwarded() {
        let mut s = session(ScriptedEngine::new([
            EngineOutput::passthrough(),   // Ctrl 按下
            EngineOutput::passthrough(),   // C 按下
            EngineOutput::consumed_noop(), // C 松开
            EngineOutput::consumed_noop(), // Ctrl 松开
        ]));
        assert!(!s.process_at(KEY_CTRL_L, 37, CONTROL_MASK, 1_000).handled);
        assert!(!s.process_at(KEY_C, 54, CONTROL_MASK, 1_100).handled);
        assert!(
            !s.process_at(KEY_C, 54, RELEASE | CONTROL_MASK, 1_200)
                .handled
        );
        assert!(
            !s.process_at(KEY_CTRL_L, 37, RELEASE | CONTROL_MASK, 1_300)
                .handled
        );
    }

    #[test]
    fn page_flip_emits_only_lookup() {
        let mut s = session(ScriptedEngine::new([
            composing("ni", 0),
            composing("ni", 1),
        ]));
        s.process_at(KEY_N, 24, 0, 1_000);
        let reply = s.process_at(0xff53, 114, 0, 2_000); // Right
        assert_eq!(reply.signals.len(), 1, "{:?}", reply.signals);
        match &reply.signals[0] {
            SignalOut::UpdateLookupTable { page, visible } => {
                assert!(visible);
                assert_eq!(page.selected, 1);
            }
            other => panic!("翻页只应更新候选表，实际 {other:?}"),
        }
    }

    #[test]
    fn reset_clears_display_only_when_needed() {
        let mut s = session(ScriptedEngine::new([composing("ni", 0)]));
        assert!(s.reset().is_empty(), "没有组合时不该发清屏信号");
        s.process_at(KEY_N, 24, 0, 1_000);
        let signals = s.reset();
        assert_eq!(signals.len(), 2, "{signals:?}");
        assert!(matches!(
            &signals[0],
            SignalOut::UpdatePreeditText { text, visible, .. } if text.is_empty() && !visible
        ));
        assert!(matches!(
            &signals[1],
            SignalOut::UpdateLookupTable { visible, .. } if !visible
        ));
        assert!(s.reset().is_empty(), "重复 reset 不应再发信号");
    }

    #[test]
    fn replace_engine_keeps_forwarded_keys_and_clears_display() {
        let mut s = session(ScriptedEngine::new([
            composing("ni", 0),
            EngineOutput::passthrough(), // Ctrl 按下（放行）
        ]));
        s.process_at(KEY_N, 24, 0, 1_000);
        s.process_at(KEY_CTRL_L, 37, CONTROL_MASK, 1_100);
        let mut replacement = ScriptedEngine::new([EngineOutput::consumed_noop()]);
        replacement.mode = InputMode::English;
        let signals = s.replace_engine(Box::new(replacement));
        assert_eq!(signals.len(), 2, "{signals:?}");
        assert_eq!(s.mode(), InputMode::English);
        // Ctrl 的记账保留：新引擎吃掉它的松开也不能让应用卡住。
        let release = s.process_at(KEY_CTRL_L, 37, RELEASE | CONTROL_MASK, 1_200);
        assert!(!release.handled);
    }

    #[test]
    fn keymap_translation_and_monotonic_time_reach_the_engine() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut s = Session::new(Box::new(RecordingEngine {
            seen: Arc::clone(&seen),
        }));
        // '@'（shift 已应用）+ SHIFT：必须还原成 Digit(2)。
        s.process_at(0x40, 11, 1, 5_000);
        // 时间倒退：引擎看到的必须被夹成非递减。
        s.process_at(0x6e, 49, 0, 1_000);
        let seen = seen.lock().expect("测试锁");
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].key, Key::Digit(2));
        assert_eq!(seen[0].mods, Modifiers::SHIFT);
        assert_eq!(seen[1].key, Key::Letter('n'));
        assert_eq!(seen[1].mods, Modifiers::NONE);
        assert_eq!(seen[0].time_us, 5_000);
        assert_eq!(seen[1].time_us, 5_000, "时间戳必须非递减");
        assert!(seen[0].pressed && seen[1].pressed);
    }

    #[test]
    fn synthetic_keys_enter_engine_as_plain_presses() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut s = Session::new(Box::new(RecordingEngine {
            seen: Arc::clone(&seen),
        }));
        s.process_synthetic(Key::PageDown);
        s.click_candidate(1);
        s.click_candidate(9); // 页容量上限 9：0 基下标 9 不存在
        let seen = seen.lock().expect("测试锁");
        assert_eq!(seen.len(), 2, "越界下标不该进引擎: {seen:?}");
        assert_eq!(seen[0].key, Key::PageDown);
        assert_eq!(seen[1].key, Key::Digit(2));
        assert_eq!(seen[1].mods, Modifiers::NONE);
        assert!(seen[0].pressed && seen[1].pressed);
    }

    #[test]
    fn click_candidate_commits_through_the_engine() {
        let mut s = session(ScriptedEngine::new([composing("ni", 0), commit("你")]));
        s.process_at(KEY_N, 24, 0, 1_000);
        let signals = s.click_candidate(0);
        assert!(
            matches!(&signals[0], SignalOut::CommitText(t) if t == "你"),
            "{signals:?}"
        );
        assert!(
            matches!(signals.last(), Some(SignalOut::UpdateLookupTable { visible, .. }) if !visible),
            "点选后候选表要收起: {signals:?}"
        );
    }

    /// Shift 单击切英文：先闪「英文」气泡，再把原拼音上屏；下一次按键收起气泡
    /// （英文模式下按键直通也照样收）。
    #[test]
    fn shift_switch_shows_mode_badge_and_next_key_hides_it() {
        let mut engine = ScriptedEngine::new([commit("nih"), EngineOutput::passthrough()]);
        engine.modes = VecDeque::from([InputMode::English, InputMode::English]);
        let mut s = session(engine);

        let reply = s.process_at(KEY_SHIFT_L, 50, RELEASE, 1_000);
        assert!(reply.handled);
        assert!(
            matches!(&reply.signals[0], SignalOut::UpdateAuxiliaryText { text, visible } if text == "英文" && *visible),
            "切换后的第一个信号应是「英文」气泡: {:?}",
            reply.signals
        );
        assert!(
            reply
                .signals
                .iter()
                .any(|sig| matches!(sig, SignalOut::CommitText(t) if t == "nih")),
            "切换必须把原拼音上屏: {:?}",
            reply.signals
        );

        // 英文模式敲 a：键交还应用，气泡同时收起。
        let reply = s.process_at(KEY_A, 38, 0, 2_000);
        assert!(!reply.handled, "英文模式的字母必须直通");
        assert_eq!(reply.signals.len(), 1, "{:?}", reply.signals);
        assert!(
            matches!(&reply.signals[0], SignalOut::UpdateAuxiliaryText { text, visible } if text.is_empty() && !visible),
            "下一次按键要把气泡收掉: {:?}",
            reply.signals
        );

        // 已收起后不再重复发气泡信号。
        let reply = s.process_at(KEY_A, 38, 0, 3_000);
        assert!(reply.signals.is_empty(), "{:?}", reply.signals);
    }
}
