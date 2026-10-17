//! Spec 阶段 6 任务 7 的 **Mock 前端**：不需要合成器，就能把
//! "合成器事件 → 状态机 → 协议请求"这条整链跑到底。
//!
//! 跟 `state.rs` 里的单元测试分开写，理由有两层：
//! * 那边用 `FakeEngine` 测协议纪律，这边接**真** `PinyinEngine` + **真**词库，
//!   测的是"这条链转得出中文"（`ime-cli` 模块头就写了它与前端的接触面完全一致）。
//! * 集成测试只碰得到 `pub` 面，所以这份同时是"状态机对外 API 够用吗"的检查。
//!
//! 词库产物缺失时打印原因并跳过，不伪造结论（与黄金集同一个口径）。

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use ime_core::buffer::InlineStr;
use ime_core::dict::Dict;
use ime_core::engine::ImeEngine;
use ime_core::engine_impl::PinyinEngine;
use ime_core::input::{BareModifier, Key, KeyEvent, Modifiers};
use ime_core::output::{EngineOutput, Preedit};
use ime_core::prefix::KeyPrefixes;
use ime_core::CandidatePage;

use ime_frontend_wayland::state::{CompositorEvent, ImState, KeyInput, Request};

/// 与 `scripts/ci.sh`、黄金集用的是同一个产物。
fn real_dict() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx");
    p.exists().then_some(p)
}

/// 脚本引擎：字母进组合串、空格整串上屏、其它键直通。
///
/// 比 `state.rs` 里的 `FakeEngine` 多一个外部计数器，是因为这里要断言的是
/// "直通路径上一次都没碰到引擎"（密码框、失焦后、unavailable 之后）——
/// 只看输出序列证不了这件事，而"不进引擎"才是密码框那条红线真正的内容。
/// 计数器挂在 `Rc<Cell<_>>` 上，是为了不为此给状态机加一个"偷看引擎"的公开接口。
struct ScriptedEngine {
    buf: String,
    calls: Rc<Cell<usize>>,
}

impl ImeEngine for ScriptedEngine {
    fn process_key(&mut self, ev: KeyEvent) -> EngineOutput {
        self.calls.set(self.calls.get() + 1);
        match ev.key {
            Key::Letter(c) => {
                self.buf.push(c);
                let mut text = InlineStr::EMPTY;
                assert!(text.set_str(&self.buf), "测试串不该超出 preedit 容量");
                EngineOutput {
                    consumed: true,
                    preedit: Preedit {
                        text,
                        caret_bytes: self.buf.len() as u16,
                    },
                    candidates: CandidatePage::EMPTY,
                    commit: None,
                }
            }
            Key::Space => EngineOutput {
                consumed: true,
                preedit: Preedit::EMPTY,
                candidates: CandidatePage::EMPTY,
                commit: Some(std::mem::take(&mut self.buf)),
            },
            _ => EngineOutput::passthrough(),
        }
    }

    fn reset(&mut self) {
        self.buf.clear();
    }
}

/// 一次模拟会话：状态机 + 收下来的请求账。
struct MockFrontend<E: ImeEngine> {
    state: ImState<E>,
    /// 累计收到的全部请求（按发出顺序）。
    requests: Vec<Request>,
}

impl<E: ImeEngine> MockFrontend<E> {
    fn new(engine: E) -> Self {
        Self {
            state: ImState::new(engine),
            requests: Vec::new(),
        }
    }

    fn event(&mut self, ev: CompositorEvent) {
        self.requests.extend(self.state.on_compositor(ev));
    }

    fn activate(&mut self) {
        self.event(CompositorEvent::Activate);
        self.event(CompositorEvent::Done);
    }

    /// 按下 + 抬起一对，模拟真实键盘。`raw` 由字符推出，用来核对"成对转发"。
    fn tap(&mut self, c: char, time: u32) {
        self.tap_key(Key::from_char(c), raw_of(c), time);
    }

    fn tap_key(&mut self, key: Key, raw: u32, time: u32) {
        self.tap_mods(key, raw, Modifiers::NONE, time);
    }

    /// 带修饰键状态的一对按下/抬起（Shift 自己就要用 mods=SHIFT 按下、mods=NONE 抬起）。
    fn tap_mods(&mut self, key: Key, raw: u32, mods: Modifiers, time: u32) {
        for (pressed, m) in [(true, mods), (false, Modifiers::NONE)] {
            let input = KeyInput {
                time,
                raw,
                pressed,
                key: Some(key),
                mods: m,
            };
            self.requests.extend(self.state.on_key(input));
        }
    }

    /// 最近一次 `SetPreedit` 的文本。
    fn preedit(&self) -> Option<String> {
        self.requests.iter().rev().find_map(|r| match r {
            Request::SetPreedit { text, .. } => Some(text.clone()),
            _ => None,
        })
    }

    /// 目前为止上屏的全部文本，按顺序拼起来。
    fn committed(&self) -> String {
        self.requests
            .iter()
            .filter_map(|r| match r {
                Request::CommitString { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    /// 每次 `commit(serial)` 带的 serial 序列。
    fn serials(&self) -> Vec<u32> {
        self.requests
            .iter()
            .filter_map(|r| match r {
                Request::Commit { serial } => Some(*serial),
                _ => None,
            })
            .collect()
    }

    /// 某个键码被转发过几次（按下 + 抬起应该正好是 2）。
    fn forward_count(&self, raw: u32) -> usize {
        self.requests
            .iter()
            .filter(|r| match r {
                Request::ForwardKey { raw: r_raw, .. } => *r_raw == raw,
                _ => false,
            })
            .count()
    }
}

/// 测试里给键码用的确定值：只要"同一个字符两次 tap 用同一个 raw"就够了。
fn raw_of(c: char) -> u32 {
    55 + u32::from(c)
}

/// 整句：逐字母进组合串，空格选第一候选，上屏文本与阶段 3 CLI 是同一个口径。
#[test]
fn whole_sentence_commits_through_the_protocol_sequence() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过 Mock 整句用例");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = PinyinEngine::new(&dict, &prefixes);
    // 产品默认档（D24）：简拼开着，与 ime-cli 那行一致。
    engine.attach_initials(true);

    let mut f = MockFrontend::new(engine);
    f.activate();
    for (i, c) in "nihao".chars().enumerate() {
        f.tap(c, 100 + i as u32);
    }
    assert_eq!(f.preedit().as_deref(), Some("nihao"), "组合串要原样呈现");
    // D26=A 的正向证据：候选页确实从引擎走到了前端这一侧（popup 要画的就是它）。
    let page = f.state.candidates();
    assert_eq!(
        page.items[0].text.as_str(),
        "你好",
        "第一条候选就是会上屏的那个"
    );
    assert!(
        page.total_candidates > 1,
        "真实词库不该只给一条候选：{}",
        page.total_candidates
    );
    assert!(
        !f.serials().is_empty(),
        "每次按键都得用一次 commit 收尾，否则挂着的 preedit 永不生效"
    );
    f.tap_key(Key::Space, 57, 110);
    assert_eq!(f.committed(), "你好", "空格选第一候选");
    assert_eq!(f.preedit().as_deref(), Some(""), "上屏后 preedit 必须清空");
    assert_eq!(f.state.candidates().len, 0, "上屏后候选页也要跟着空掉");
    assert!(
        f.forward_count(raw_of('n')) == 0,
        "整句被引擎吃掉，不该有任何键回流"
    );
    assert_eq!(
        f.serials().last(),
        Some(&f.state.done_count()),
        "最后一次 commit 的 serial 必须等于已收到的 done 条数（XML：数错就静默失败）"
    );
    // 简拼那条路也得在协议序列里通：`wd` → 我的。
    f.activate();
    for (i, c) in "wd".chars().enumerate() {
        f.tap(c, 200 + i as u32);
    }
    f.tap_key(Key::Space, 57, 210);
    assert_eq!(
        f.committed(),
        "你好我的",
        "简拼序列走同一条协议路径也要能上屏"
    );
}

/// 乱序/多余的 `done`：serial 来一条加一条，但**不凭空改变激活态**。
#[test]
fn extra_done_events_only_move_the_serial() {
    let mut f = MockFrontend::new(ScriptedEngine {
        buf: String::new(),
        calls: Rc::new(Cell::new(0)),
    });
    f.activate();
    assert!(f.state.is_active());
    let after_activate = f.state.done_count();
    for _ in 0..3 {
        f.event(CompositorEvent::Done);
    }
    assert_eq!(
        f.state.done_count(),
        after_activate + 3,
        "done 是 serial 的唯一计数来源，来一条加一条"
    );
    assert!(f.state.is_active(), "空 done 不该改变激活态");
}

/// 失焦之后仍有按键（用户在别的窗口打字）：必须**全部原样转发**，且不残留组合串，
/// 引擎一次都不许再被调用。
#[test]
fn keys_after_deactivate_are_forwarded_with_pairs() {
    let calls = Rc::new(Cell::new(0));
    let mut f = MockFrontend::new(ScriptedEngine {
        buf: String::new(),
        calls: Rc::clone(&calls),
    });
    f.activate();
    f.tap('n', 10);
    f.event(CompositorEvent::Deactivate);
    f.event(CompositorEvent::Done);
    assert_eq!(f.preedit().as_deref(), Some(""), "失焦要把挂着的组合串清掉");
    let at_defocus = calls.get();
    f.tap('a', 20);
    f.tap('b', 21);
    assert_eq!(calls.get(), at_defocus, "失焦后的按键不该再进引擎");
    for c in ['a', 'b'] {
        assert_eq!(
            f.forward_count(raw_of(c)),
            2,
            "每个键都要按下与抬起成对，否则应用侧的键状态永久卡住"
        );
    }
    assert!(f.committed().is_empty(), "失焦后不该再上屏任何东西");
}

/// 合成器宣布不可用：立刻直通（不等 done），已挂着的组合串要清干净。
#[test]
fn unavailable_switches_to_passthrough_at_once() {
    let calls = Rc::new(Cell::new(0));
    let mut f = MockFrontend::new(ScriptedEngine {
        buf: String::new(),
        calls: Rc::clone(&calls),
    });
    f.activate();
    f.tap('z', 10);
    f.event(CompositorEvent::Unavailable);
    assert!(f.state.is_passthrough(), "unavailable 之后一律直通");
    let at_unavailable = calls.get();
    f.tap('h', 30);
    assert_eq!(calls.get(), at_unavailable, "不可用期间不进引擎");
    assert_eq!(f.forward_count(raw_of('h')), 2, "一个都不许吞");
    assert!(f.committed().is_empty());
}

/// 密码框（`content_type`，purpose=8 是 text-input-v3 的 `password`）：
/// 引擎一次都不该被碰到，也不该产生任何 preedit/commit。
#[test]
fn password_field_never_reaches_the_engine() {
    let calls = Rc::new(Cell::new(0));
    let mut f = MockFrontend::new(ScriptedEngine {
        buf: String::new(),
        calls: Rc::clone(&calls),
    });
    f.activate();
    f.event(CompositorEvent::ContentType {
        hint: 0,
        purpose: 8,
    });
    f.event(CompositorEvent::Done);
    f.tap('a', 10);
    assert_eq!(calls.get(), 0, "密码框里引擎根本不该被调用");
    assert_eq!(f.forward_count(raw_of('a')), 2, "按下与抬起都直通");
    assert!(f.preedit().is_none(), "密码框里绝不呈现 preedit");
    assert!(f.serials().is_empty(), "没有内容可提交，就不该发 commit");
}

/// 单击 Shift 切中英 —— 用户要的"用 shift 切换语言"。
///
/// 这条之前**不可能生效**：状态机在抬起分支里只管转发账就 return，引擎根本看不到松开，
/// 于是阶段 3 那套 press/release 成对的判定永远等不到另一半。用真引擎写在这层，
/// 是因为"切换生效"本质上是前端与引擎的接缝问题，Mock 层才看得见。
#[test]
fn single_shift_tap_switches_between_chinese_and_english() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过 Shift 切换用例");
        return;
    };
    let dict = Dict::open(&path).expect("真实词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = PinyinEngine::new(&dict, &prefixes);
    engine.attach_initials(true);

    let mut f = MockFrontend::new(engine);
    f.activate();
    // 默认中文模式：字母被吃掉，只出组合串。
    f.tap('n', 1);
    assert_eq!(f.preedit().as_deref(), Some("n"), "中文模式该出组合串");
    assert_eq!(
        f.forward_count(raw_of('n')),
        0,
        "中文模式的字母不该交回应用"
    );

    // 单击 Shift：按下时 xkb 实时状态带 SHIFT，抬起后清空。
    let shift = Key::BareModifier(BareModifier::Shift);
    f.tap_mods(shift, 42, Modifiers::SHIFT, 2);
    // 现在该是英文模式：字母必须原样转发（按下 + 抬起都在）。
    f.tap('m', 3);
    assert_eq!(
        f.forward_count(raw_of('m')),
        2,
        "切到英文之后字母该交回应用，一个都不许吞"
    );

    // 再单击一次，切回中文。
    f.tap_mods(shift, 42, Modifiers::SHIFT, 4);
    f.tap('g', 5);
    assert_eq!(
        f.forward_count(raw_of('g')),
        0,
        "再单击 Shift 该切回中文模式"
    );
}
