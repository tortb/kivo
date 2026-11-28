//! 前端状态机（阶段 6 任务 2 的"纯状态机"）。
//!
//! # 为什么单独一个模块、且不出现任何 wayland 类型
//!
//! Spec 要求"协议代码只负责翻译，不含业务逻辑"。反过来做才成立：把判断全部收在这里，
//! `loop_.rs` 只做"协议事件 → 本模块的枚举 → 协议请求"的搬运。收益是可验证性 ——
//! 本模块的测试**不需要合成器**（`docs/phase-6.md` §2 那条环境事实：当前 GNOME 会话
//! 根本没有 `zwp_input_method_manager_v2` global，能测的东西必须不依赖它）。
//!
//! # 三条从 XML 原文读出来的硬约束（不是凭印象）
//!
//! 1. **两套双缓冲**。合成器侧事件（`activate`/`deactivate`/`surrounding_text`/
//!    `text_change_cause`/`content_type`）改的是 pending，收到 `done` 才原子生效；
//!    我们侧请求（`set_preedit_string`/`commit_string`/`delete_surrounding_text`）
//!    改的也是 pending，由我们自己发 `commit(serial)` 生效。
//! 2. **serial = 已收到的 `done` 条数**。XML 明写：serial 对不上时合成器"照常处理，
//!    但不改 `zwp_input_method_v2` 的当前状态" —— 也就是**静默失效**。所以计数必须在这里
//!    做，并且有反证用例（[`tests::commit_serial_is_the_done_count`]）。
//! 3. **`grab_keyboard` 之后合成器不再处理该事件**（XML："must not further process any
//!    event after it has been forwarded to the grab holder"）。⇒ 我们收到却不消费的键，
//!    **必须**经 virtual-keyboard 原样转发，且按下/抬起成对，否则就是吞键。
//!    这就是 [`ImState::on_key`] 里那套配对账的来处。

use ime_core::engine::ImeEngine;
use ime_core::input::{Key, KeyEvent, Modifiers};
use ime_core::output::EngineOutput;
use ime_core::CandidatePage;

/// `content_purpose` 里必须直通的两种（XML 实测值：password=8、pin=9）。
pub const PURPOSE_PASSWORD: u32 = 8;
/// 数字密码框。
pub const PURPOSE_PIN: u32 = 9;
/// `content_hint` 位标志：字符应被隐藏（0x40）。
pub const HINT_HIDDEN_TEXT: u32 = 0x40;
/// `content_hint` 位标志：输入内容不应被保存（0x80）。
pub const HINT_SENSITIVE_DATA: u32 = 0x80;

/// 合成器 → 输入法的事件，参数已从协议里拆成普通值类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompositorEvent {
    /// 应用请求接管。按 XML 语义，它**重置**上一轮的 surrounding/content_type/change_cause
    /// 以及我们侧未生效的 preedit/commit 状态。
    Activate,
    /// 没有应用需要输入法了（失焦、切换窗口）。
    Deactivate,
    /// 光标附近的文本。
    SurroundingText {
        /// 文本内容。
        text: String,
        /// 光标字节偏移。
        cursor: u32,
        /// 选区锚点字节偏移。
        anchor: u32,
    },
    /// 上一次文本变化的原因（`input_method` = 0，`other` = 1）。
    TextChangeCause {
        /// 原因枚举值。
        cause: u32,
    },
    /// 输入框类型。
    ContentType {
        /// `content_hint` 位标志组合。
        hint: u32,
        /// `content_purpose` 枚举值。
        purpose: u32,
    },
    /// 原子生效点：pending → current，并给 serial 计数 +1。
    Done,
    /// 本座位的输入法不可用；此后一律直通。
    Unavailable,
}

/// 键盘抓取层（`keysyms.rs`，S4）翻译好的一次按键。
///
/// `key` 为 `None` 表示"这不是能交给引擎的键"（功能键、鼠标键、未知 keysym），
/// 状态机对它的处理只有一条：原样转发。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyInput {
    /// 合成器给的时间戳（毫秒）。
    pub time: u32,
    /// 键码原值（`key` 事件的 `key` 参数），转发时要按原值回给 virtual-keyboard。
    pub raw: u32,
    /// 按下 = true，抬起 = false。
    pub pressed: bool,
    /// 翻译后的键；`None` = 不认识。
    pub key: Option<Key>,
    /// 修饰键状态。
    pub mods: Modifiers,
}

/// 输入法 → 合成器的请求。与协议请求一一对应，Mock 测试断言的就是这个序列。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// `set_preedit_string`。XML 给的是 `cursor_begin`/`cursor_end` 一对，
    /// 而引擎的 [`ime_core::output::Preedit`] 只有一个 `caret_bytes`（光标恒在末尾，
    /// 见 `engine_impl` 模块头），所以映射时 begin = end = 该值。
    SetPreedit {
        /// 组合串，空串表示清掉。
        text: String,
        /// 光标起点（字节）。
        caret_begin: u32,
        /// 光标终点（字节）。
        caret_end: u32,
    },
    /// `commit_string`：要插进应用的文本。
    CommitString {
        /// 上屏文本。
        text: String,
    },
    /// `delete_surrounding_text`。
    DeleteSurrounding {
        /// 光标前要删的字节数。
        before: u32,
        /// 光标后要删的字节数。
        after: u32,
    },
    /// `commit(serial)`：把上面挂起的 preedit/commit/delete 一次性生效。
    Commit {
        /// 必须等于已收到的 `done` 条数（见模块头第 2 条）。
        serial: u32,
    },
    /// 经 `zwp_virtual_keyboard_v1.key` 原样转发（不吞键的那条路）。
    ForwardKey {
        /// 时间戳，原样带回。
        time: u32,
        /// 原始键码。
        raw: u32,
        /// 按下/抬起。
        pressed: bool,
    },
    /// 转发修饰键状态，让合成器维持布局与修饰键一致性。
    SetModifiers {
        /// 按下态掩码。
        depressed: u32,
        /// 锁定暂存掩码。
        latched: u32,
        /// 锁定掩码。
        locked: u32,
        /// 布局组。
        group: u32,
    },
}

/// 合成器告知的自动重复参数（Spec 任务 3：读取 `repeat_info`，**自己**定时重复）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RepeatInfo {
    /// 每秒重复次数；0 = 关闭自动重复。
    pub rate: i32,
    /// 首次重复前的延迟（毫秒）。
    pub delay: i32,
}

/// 合成器的时间戳是**毫秒**粒度（两份 XML 对 `key` 的 summary 都这么写），
/// 引擎的 [`ime_core::KeyEvent`] 要的是微秒，而且只要求"会话内非递减"。
/// 换算放在这里，是为了让"我们喂给引擎的是微秒"这件事只出现一次。
fn ms_to_us(ms: u32) -> u64 {
    u64::from(ms) * 1000
}

/// 一次激活期间的按键账。
#[derive(Clone, Copy, Debug, Default)]
struct Held {
    /// 当前按住待抬起的键。
    input: Option<KeyInput>,
    /// 下一次重复该在什么时刻（毫秒）；`None` = 还没到延迟。
    next_at: Option<u32>,
    /// 我们**已经转发过按下**、因此必须补发抬起的那个键码。
    forwarded_raw: Option<u32>,
}

/// 双缓冲里的一份状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Flags {
    active: bool,
    unavailable: bool,
    hint: u32,
    purpose: u32,
}

/// 光标附近的文本（本阶段只存不用，阶段 5 的学习与删除逻辑要用）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Surrounding {
    /// 文本。
    pub text: String,
    /// 光标字节偏移。
    pub cursor: u32,
    /// 选区锚点。
    pub anchor: u32,
}

/// 前端状态机。
pub struct ImState<E: ImeEngine> {
    engine: E,
    pending: Flags,
    current: Flags,
    done_count: u32,
    pending_surrounding: Option<Surrounding>,
    surrounding: Option<Surrounding>,
    repeat: RepeatInfo,
    held: Held,
    /// 上一次发给应用的 preedit，用来判断"失焦时要不要发清空"。
    last_preedit: String,
    /// 上一次发给引擎的 `time_us`，用来把毫秒回绕夹成非递减。
    last_engine_time: u64,
    /// 当前该呈现的候选页（决策 **D26=A**）。
    ///
    /// 为什么状态机要存这一页：`input-method-v2` **没有**"把候选发给合成器"的请求
    /// —— popup 表面是客户端自己画的（见 `docs/phase-6.md` §8 第 5 条）。所以候选不走
    /// `Request`，而是留在这里由事件循环取去触发重绘。它是 `Copy` 的定长页，
    /// 存一份不额外分配。
    candidates: CandidatePage,
    /// 本次组合里**已经上屏**的片段。
    ///
    /// 部分上屏（逐字选词）时引擎已经把选中的字 commit 给应用了，但输入条上还得显示
    /// "已上屏的部分 + 剩余拼音"，否则用户看不出自己选到哪了（Spec 阶段 9 §3.2）。
    committed: String,
}

impl<E: ImeEngine> ImState<E> {
    /// 用给定引擎建状态机。初始为 inactive（XML："Initially, the input method is in
    /// the inactive state"）。
    pub fn new(engine: E) -> Self {
        Self {
            engine,
            pending: Flags::default(),
            current: Flags::default(),
            done_count: 0,
            pending_surrounding: None,
            surrounding: None,
            repeat: RepeatInfo::default(),
            held: Held::default(),
            last_preedit: String::new(),
            last_engine_time: 0,
            candidates: CandidatePage::EMPTY,
            committed: String::new(),
        }
    }

    /// 用新引擎替换当前实例（配置热重载：页容量、模糊音、默认模式、标点风格）。
    ///
    /// 旧组合串不能带进新引擎；如果此时正有 preedit 在应用侧显示，返回一条
    /// 「清空 preedit + commit」的请求，调用方发出去即可。没有组合时返回空。
    pub fn replace_engine(&mut self, engine: E) -> Vec<Request> {
        self.engine = engine;
        self.engine.reset();
        self.held = Held::default();
        self.candidates = CandidatePage::EMPTY;
        self.committed.clear();
        self.last_engine_time = 0;
        let had_preedit = !self.last_preedit.is_empty();
        self.last_preedit.clear();
        if !had_preedit || !self.current.active {
            return Vec::new();
        }
        vec![
            Request::SetPreedit {
                text: String::new(),
                caret_begin: 0,
                caret_end: 0,
            },
            Request::Commit {
                serial: self.done_count,
            },
        ]
    }

    /// 已收到的 `done` 条数，也就是下一次 `commit` 要带的 serial。
    #[must_use = "查询结果需要被使用"]
    pub fn done_count(&self) -> u32 {
        self.done_count
    }

    /// 把合成的毫秒时间戳换成引擎要的 `time_us`，并守住引擎那条"会话内非递减"契约：
    /// `u32` 毫秒大约 49 天回绕一次，回绕后不夹住就会给引擎一个倒退的时刻。
    fn engine_time(&mut self, ms: u32) -> u64 {
        let us = ms_to_us(ms);
        self.last_engine_time = self.last_engine_time.max(us);
        self.last_engine_time
    }

    /// 当前是否处于激活态（`done` 生效后的值，不是 pending）。
    #[must_use = "查询结果需要被使用"]
    pub fn is_active(&self) -> bool {
        self.current.active
    }

    /// 是否应当无条件直通（不可用、未激活、或敏感输入）。
    #[must_use = "查询结果需要被使用"]
    pub fn is_passthrough(&self) -> bool {
        !self.current.active
            || self.current.unavailable
            || matches!(self.current.purpose, PURPOSE_PASSWORD | PURPOSE_PIN)
            || self.current.hint & (HINT_HIDDEN_TEXT | HINT_SENSITIVE_DATA) != 0
    }

    /// 合成器给过的自动重复参数。
    #[must_use = "查询结果需要被使用"]
    pub fn repeat_info(&self) -> RepeatInfo {
        self.repeat
    }

    /// 当前该呈现的候选页（决策 **D26=A**：候选不走协议请求，由事件循环取去重绘 popup）。
    ///
    /// 规则只有一条：**没有组合串就没有候选**。所以这里不做"每条直通路径记得清一下"
    /// 那种散落维护（漏一条就是留着旧候选在屏上），而是跟着 `last_preedit` 走 ——
    /// 失焦、unavailable、上屏之后 preedit 一律清空，候选也就跟着消失。
    #[must_use = "查询结果需要被使用"]
    pub fn candidates(&self) -> CandidatePage {
        if self.last_preedit.is_empty() {
            return CandidatePage::EMPTY;
        }
        self.candidates
    }

    /// 下一次自动重复该落在的合成器时刻（毫秒），`None` = 现在没有需要重复的键。
    ///
    /// 循环那边要的是"还要等多久"，而这里的时刻是合成器时钟上的绝对值
    /// （`key` 事件的时间戳只有毫秒粒度，没有基准点），所以只把这个值交出去，
    /// 由拿着 `Instant` 的那一层去做换算。
    #[must_use = "查询结果需要被使用"]
    pub fn next_repeat_at_ms(&self) -> Option<u32> {
        self.held.next_at
    }

    /// 当前呈现给应用的组合串（`""` 表示没有在组合）。
    ///
    /// 渲染层要用它判断"候选窗该不该存在"，所以这里给的是**已生效**的那份，
    /// 不是引擎内部状态 —— 与 `Request::SetPreedit` 发出去的内容一致。
    #[must_use = "查询结果需要被使用"]
    pub fn preedit(&self) -> &str {
        &self.last_preedit
    }

    /// 本次组合里已经上屏的片段（部分上屏后显示在拼音左侧；没有就返回空串）。
    #[must_use = "查询结果需要被使用"]
    pub fn committed(&self) -> &str {
        if self.last_preedit.is_empty() {
            return "";
        }
        &self.committed
    }

    /// 当前输入模式（中/英），候选窗的状态胶囊要它。
    #[must_use = "查询结果需要被使用"]
    pub fn mode(&self) -> ime_core::InputMode {
        self.engine.mode()
    }

    /// 当前生效的光标附近文本。
    #[must_use = "查询结果需要被使用"]
    pub fn surrounding(&self) -> Option<&Surrounding> {
        self.surrounding.as_ref()
    }

    /// 收到合成器事件。返回值是需要立刻发给应用的请求（多数事件没有）。
    pub fn on_compositor(&mut self, ev: CompositorEvent) -> Vec<Request> {
        match ev {
            CompositorEvent::Activate => {
                // XML：activate 重置上一轮 surrounding / change_cause / content_type，
                // 以及我们侧未生效的 preedit/commit 状态 ⇒ pending 从干净的一份开始。
                self.pending = Flags {
                    active: true,
                    ..Flags::default()
                };
                self.pending_surrounding = None;
                Vec::new()
            }
            CompositorEvent::Deactivate => {
                self.pending.active = false;
                Vec::new()
            }
            CompositorEvent::SurroundingText {
                text,
                cursor,
                anchor,
            } => {
                self.pending_surrounding = Some(Surrounding {
                    text,
                    cursor,
                    anchor,
                });
                Vec::new()
            }
            CompositorEvent::TextChangeCause { .. } => Vec::new(),
            CompositorEvent::ContentType { hint, purpose } => {
                self.pending.hint = hint;
                self.pending.purpose = purpose;
                Vec::new()
            }
            CompositorEvent::Done => {
                self.done_count = self.done_count.wrapping_add(1);
                let was_active = self.current.active;
                self.current = self.pending;
                self.surrounding = self.pending_surrounding.clone();
                let mut out = Vec::new();
                if !was_active && self.current.active {
                    // 新激活：上一轮的组合串不能带进来。
                    self.engine.reset();
                    self.held = Held::default();
                    self.committed.clear();
                }
                if was_active && !self.current.active && !self.last_preedit.is_empty() {
                    // 失焦清空 preedit（Spec 任务 4）：发一次空 preedit 并生效。
                    out.push(Request::SetPreedit {
                        text: String::new(),
                        caret_begin: 0,
                        caret_end: 0,
                    });
                    out.push(Request::Commit {
                        serial: self.done_count,
                    });
                    self.last_preedit.clear();
                }
                if !self.current.active {
                    self.engine.reset();
                    self.committed.clear();
                }
                out
            }
            CompositorEvent::Unavailable => {
                // XML 没把 unavailable 写成 double-buffered，这里立即生效：
                // 多等一个 done 就可能吞掉用户按键，而"绝不吞键"是 0.2 的第一条。
                self.pending.unavailable = true;
                self.current.unavailable = true;
                self.committed.clear();
                let mut out = Vec::new();
                if !self.last_preedit.is_empty() {
                    out.push(Request::SetPreedit {
                        text: String::new(),
                        caret_begin: 0,
                        caret_end: 0,
                    });
                    out.push(Request::Commit {
                        serial: self.done_count,
                    });
                    self.last_preedit.clear();
                }
                out
            }
        }
    }

    /// 收到 `repeat_info` 事件。
    pub fn on_repeat_info(&mut self, rate: i32, delay: i32) {
        self.repeat = RepeatInfo { rate, delay };
    }

    /// 收到一次按键（按下或抬起）。
    pub fn on_key(&mut self, input: KeyInput) -> Vec<Request> {
        let mut out = Vec::new();
        // 直通条件命中：按下与抬起都原样转发，一个都不留。
        // `has_action_modifier` 是引擎层已经定义好的判定（它的文档注释点的就是
        // Spec 阶段 6 第 3 条），这里不再自己写一遍 Ctrl/Alt/Super 的位组合。
        if self.is_passthrough() || input.mods.has_action_modifier() || input.key.is_none() {
            out.push(Request::ForwardKey {
                time: input.time,
                raw: input.raw,
                pressed: input.pressed,
            });
            if !input.pressed {
                self.held.forwarded_raw = None;
                self.held.input = None;
            } else {
                self.held.forwarded_raw = Some(input.raw);
                self.arm_repeat(&input);
            }
            return out;
        }

        if !input.pressed {
            // 抬起**也要进引擎**：阶段 3 的"单击 Shift 切中英"靠的就是 press/release 成对
            // （`ime-core/src/engine.rs` 的契约原话是"同一组合内的 press/release 成对出现"）。
            // 这里原本只管转发账就 return，后果是 Shift 被整对吃掉、切换永远不触发 ——
            // 用户反馈的"没有中英切换"就是这一条。
            //
            // 上面那条直通分支已经处理过 `key == None`；这里再兜一次而不是 expect/unwrap：
            // 按键路径上 panic 是 0.2 第一条红线不允许的，宁可退回转发。
            let Some(key) = input.key else {
                if self.held.forwarded_raw == Some(input.raw) {
                    out.push(Request::ForwardKey {
                        time: input.time,
                        raw: input.raw,
                        pressed: false,
                    });
                }
                self.held.forwarded_raw = None;
                self.held.input = None;
                self.held.next_at = None;
                return out;
            };
            let time_us = self.engine_time(input.time);
            let ev = KeyEvent::release(key, input.mods, time_us);
            let engine_out = self.engine.process_key(ev);
            self.apply_engine_output(&engine_out, input, &mut out);
            return out;
        }

        // 上面那条直通分支已经处理过 `key == None`；这里再兜一次而不是 expect/unwrap：
        // 按键路径上 panic 是 0.2 第一条红线不允许的，宁可退回转发。
        let Some(key) = input.key else {
            out.push(Request::ForwardKey {
                time: input.time,
                raw: input.raw,
                pressed: input.pressed,
            });
            return out;
        };
        let time_us = self.engine_time(input.time);
        let ev = KeyEvent::press(key, input.mods, time_us);
        let engine_out = self.engine.process_key(ev);
        self.apply_engine_output(&engine_out, input, &mut out);
        out
    }

    /// 定时器到点：如果还按着键且 `rate > 0`，重放一次该键。
    ///
    /// Spec 任务 3 要求"读取合成器 `repeat_info`，自己定时重复" —— 合成器把键交给我们之后
    /// 就不会再发重复事件了，不自己做就是"按住不放只出一个字"。
    pub fn on_repeat_tick(&mut self, now: u32) -> Vec<Request> {
        let Some(held) = self.held.input else {
            return Vec::new();
        };
        let Some(next) = self.held.next_at else {
            return Vec::new();
        };
        if now < next {
            return Vec::new();
        }
        let mut out = Vec::new();
        // 重复的键与直接按键走同一条路，只是时间戳换成当前、且不再重新 arm 延迟。
        let repeated = KeyInput { time: now, ..held };
        if self.is_passthrough() || repeated.mods.has_action_modifier() || repeated.key.is_none() {
            out.push(Request::ForwardKey {
                time: now,
                raw: repeated.raw,
                pressed: true,
            });
        } else {
            let Some(key) = repeated.key else {
                return out;
            };
            let time_us = self.engine_time(now);
            let ev = KeyEvent::press(key, repeated.mods, time_us);
            let engine_out = self.engine.process_key(ev);
            self.apply_engine_output(&engine_out, repeated, &mut out);
        }
        if self.repeat.rate > 0 {
            self.held.next_at = now.checked_add(self.repeat_step());
        }
        out
    }

    /// 把引擎输出翻成协议请求。按下与重复两条路共用，避免"两处翻译不一致"。
    fn apply_engine_output(
        &mut self,
        engine_out: &EngineOutput,
        input: KeyInput,
        out: &mut Vec<Request>,
    ) {
        if let Some(commit) = &engine_out.commit {
            out.push(Request::CommitString {
                text: commit.clone(),
            });
            // 部分上屏：还有剩余拼音就是"这串组合的一部分"，累计起来给输入条看；
            // 组合结束（preedit 空了）则归零，下一轮重新开始。
            if engine_out.preedit.is_active() {
                self.committed.push_str(commit);
            } else {
                self.committed.clear();
            }
        }
        self.candidates = engine_out.candidates;
        let caret = u32::from(engine_out.preedit.caret_bytes);
        let text = engine_out.preedit.text.as_str().to_string();
        // 引擎在"不改变状态"的键上（典型就是抬起：`on_release` 原样重发当前组合）会给回
        // 同一份 preedit ⇒ 那就别再发一遍，也不凭空多一次 commit 生效周期。
        let refresh_only = engine_out.commit.is_none() && text == self.last_preedit;
        if !refresh_only {
            out.push(Request::SetPreedit {
                text: text.clone(),
                caret_begin: caret,
                caret_end: caret,
            });
            out.push(Request::Commit {
                serial: self.done_count,
            });
        }
        self.last_preedit = text;
        if !engine_out.consumed {
            // 引擎没吃：交还应用。按下在这里转发并记账；抬起**只有这根键的按下确实转发过**
            // 才补，否则一个平空多出来的抬起会变成第二次转发（应用侧就是两根抬起）。
            let already_forwarded = self.held.forwarded_raw == Some(input.raw);
            if input.pressed || already_forwarded {
                out.push(Request::ForwardKey {
                    time: input.time,
                    raw: input.raw,
                    pressed: input.pressed,
                });
            }
            self.held.forwarded_raw = if input.pressed { Some(input.raw) } else { None };
            self.held.input = None;
            self.held.next_at = None;
            return;
        }
        if !input.pressed && self.held.forwarded_raw == Some(input.raw) {
            // 第三种组合：**按下我们转发了、抬起却被引擎吃掉**。这时候必须补这一次转发抬起，
            // 否则应用侧那根键就永久卡住了（arrow 键在中文模式下正是这一类）。
            out.push(Request::ForwardKey {
                time: input.time,
                raw: input.raw,
                pressed: false,
            });
        }
        self.held.forwarded_raw = None;
        if input.pressed {
            self.arm_repeat(&input);
        } else {
            // 抬起不该重新装重复：否则一次"松开"被当成还在按住，下一次 tick 会把它的按下重放一遍。
            self.held.input = None;
            self.held.next_at = None;
        }
    }

    /// 重复间隔（毫秒）。`rate` 是合成器给的 i32，这里一次收敛成算术用得上的 u32。
    fn repeat_step(&self) -> u32 {
        u32::try_from((1000 / self.repeat.rate).max(1)).unwrap_or(1)
    }

    /// 重新计算下一次重复的时刻。
    fn arm_repeat(&mut self, input: &KeyInput) {
        if self.repeat.rate <= 0 {
            self.held.input = None;
            self.held.next_at = None;
            return;
        }
        self.held.input = Some(*input);
        let step = self.repeat_step();
        self.held.next_at = input
            .time
            .checked_add(u32::try_from(self.repeat.delay.max(0)).unwrap_or(u32::MAX));
        // 延迟之后按 step 步进：把"下一次"落在 now 之后的第一个整点。
        if let Some(base) = self.held.next_at {
            let mut t = base;
            let now = input.time;
            while t <= now {
                t = t.saturating_add(step);
            }
            self.held.next_at = Some(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ime_core::buffer::InlineStr;
    use ime_core::input::BareModifier;
    use ime_core::output::Preedit;
    use ime_core::CandidatePage;

    /// 假引擎：字母累积成 preedit，空格提交整串，其它键不消费。
    ///
    /// 用它测状态机，是因为真引擎要词库、要文件，而这里要验的是**协议纪律**
    /// （serial、双缓冲、成对转发），不是转换质量。
    struct FakeEngine {
        buf: String,
        /// 引擎实际看到的 `time_us` 序列，用来核对"非递减"这条契约。
        seen: Vec<u64>,
        /// 引擎看到的 `(键, 是否按下)` 序列：用来证明"松开也进来了"。
        pairs: Vec<(Key, bool)>,
    }

    fn preedit(s: &str) -> Preedit {
        let mut text = InlineStr::EMPTY;
        assert!(text.set_str(s), "测试串不该超出 preedit 容量");
        Preedit {
            text,
            caret_bytes: s.len() as u16,
        }
    }

    impl ImeEngine for FakeEngine {
        fn process_key(&mut self, ev: KeyEvent) -> EngineOutput {
            self.seen.push(ev.time_us);
            self.pairs.push((ev.key, ev.pressed));
            match ev.key {
                Key::Letter(c) => {
                    self.buf.push(c);
                    EngineOutput {
                        consumed: true,
                        preedit: preedit(&self.buf.clone()),
                        // 假一个"每条字母多一个候选"的页，够用来断言 D26 那条呈现规则。
                        candidates: CandidatePage {
                            len: self.buf.len() as u8,
                            ..CandidatePage::EMPTY
                        },
                        commit: None,
                    }
                }
                Key::Space => {
                    let text = std::mem::take(&mut self.buf);
                    EngineOutput {
                        consumed: true,
                        preedit: Preedit::EMPTY,
                        candidates: CandidatePage::EMPTY,
                        commit: Some(text),
                    }
                }
                _ => EngineOutput::passthrough(),
            }
        }

        fn reset(&mut self) {
            self.buf.clear();
        }
    }

    fn new_state() -> ImState<FakeEngine> {
        ImState::new(FakeEngine {
            buf: String::new(),
            seen: Vec::new(),
            pairs: Vec::new(),
        })
    }

    fn activate_and_settle(s: &mut ImState<FakeEngine>) {
        s.on_compositor(CompositorEvent::Activate);
        s.on_compositor(CompositorEvent::Done);
    }

    fn press_key(key: Key, time: u32) -> KeyInput {
        KeyInput {
            time,
            raw: 0,
            pressed: true,
            key: Some(key),
            mods: Modifiers::NONE,
        }
    }

    fn release_key(key: Key, time: u32) -> KeyInput {
        KeyInput {
            pressed: false,
            ..press_key(key, time)
        }
    }

    fn press(c: char, time: u32) -> KeyInput {
        press_key(Key::from_char(c), time)
    }

    fn release(c: char, time: u32) -> KeyInput {
        KeyInput {
            time,
            raw: 0,
            pressed: false,
            key: Some(Key::from_char(c)),
            mods: Modifiers::NONE,
        }
    }

    fn forwards(reqs: &[Request]) -> Vec<bool> {
        reqs.iter()
            .filter_map(|r| match r {
                Request::ForwardKey { pressed, .. } => Some(*pressed),
                _ => None,
            })
            .collect()
    }

    fn preedit_of(reqs: &[Request]) -> Option<String> {
        reqs.iter().find_map(|r| match r {
            Request::SetPreedit { text, .. } => Some(text.clone()),
            _ => None,
        })
    }

    fn serial_of(reqs: &[Request]) -> Option<u32> {
        reqs.iter().find_map(|r| match r {
            Request::Commit { serial } => Some(*serial),
            _ => None,
        })
    }

    #[test]
    fn keys_are_forwarded_until_done_applies_activation() {
        let mut s = new_state();
        // Activate 只是 pending，必须等 done 才生效（XML 的 double-buffered 语义）。
        s.on_compositor(CompositorEvent::Activate);
        assert!(!s.is_active(), "activate 未经 done 不该生效");
        assert_eq!(
            s.on_key(press('n', 1)),
            vec![Request::ForwardKey {
                time: 1,
                raw: 0,
                pressed: true
            }],
            "未激活时必须原样转发，绝不吞键"
        );
        s.on_compositor(CompositorEvent::Done);
        assert!(s.is_active());
        assert_eq!(preedit_of(&s.on_key(press('n', 2))).as_deref(), Some("n"));
    }

    #[test]
    fn commit_serial_is_the_done_count() {
        let mut s = new_state();
        assert_eq!(s.done_count(), 0);
        activate_and_settle(&mut s);
        assert_eq!(s.done_count(), 1, "一个 done 之后 serial 应为 1");
        assert_eq!(serial_of(&s.on_key(press('a', 3))), Some(1));
        s.on_compositor(CompositorEvent::Done);
        assert_eq!(serial_of(&s.on_key(press('b', 4))), Some(2));
    }

    /// 反证用例（§9 的 S2 判据）：**只有 `done` 进 serial 计数**。
    ///
    /// 若把 `activate`/`unavailable` 也当成一次生效点去加计数（看着"反正都改了状态"），
    /// 这里拿到的就是 2 或 3 而不是 1；XML 说的是"已发出的 `done` 条数"，
    /// 数错的那一方合成器**静默不报错**，所以这条只能在单测里拦。
    #[test]
    fn only_done_bumps_the_serial() {
        let mut s = new_state();
        s.on_compositor(CompositorEvent::Activate);
        assert_eq!(s.done_count(), 0, "activate 是挂起，不是 done");
        s.on_compositor(CompositorEvent::Done);
        s.on_compositor(CompositorEvent::Unavailable);
        assert_eq!(s.done_count(), 1, "unavailable 立即生效，但它不是一次 done");
        assert!(s.is_passthrough(), "unavailable 之后一律直通");
        assert_eq!(
            serial_of(&s.on_key(press('a', 3))),
            None,
            "直通路径不产 commit，也就不该凭空冒出 serial"
        );
    }

    #[test]
    fn password_and_pin_fields_pass_everything_through() {
        for purpose in [PURPOSE_PASSWORD, PURPOSE_PIN] {
            let mut s = new_state();
            activate_and_settle(&mut s);
            s.on_compositor(CompositorEvent::ContentType { hint: 0, purpose });
            s.on_compositor(CompositorEvent::Done);
            assert!(s.is_passthrough(), "purpose={purpose} 应当直通");
            assert_eq!(forwards(&s.on_key(press('a', 5))), vec![true]);
            assert_eq!(
                forwards(&s.on_key(release('a', 6))),
                vec![false],
                "密码框里抬起也必须转发，否则应用收到的是不成对的键"
            );
        }
    }

    #[test]
    fn sensitive_hints_also_pass_through() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_compositor(CompositorEvent::ContentType {
            hint: HINT_SENSITIVE_DATA,
            purpose: 0,
        });
        s.on_compositor(CompositorEvent::Done);
        assert!(s.is_passthrough(), "sensitive_data 提示要直通");
    }

    #[test]
    fn modifier_combinations_are_never_consumed() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        let mut c = press('c', 7);
        c.mods = Modifiers::CTRL;
        assert_eq!(
            s.on_key(c),
            vec![Request::ForwardKey {
                time: 7,
                raw: 0,
                pressed: true
            }],
            "Ctrl 组合必须原样转发"
        );
    }

    #[test]
    fn unconsumed_key_is_forwarded_and_release_is_paired() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        // 假引擎不消费数字键 ⇒ 转发按下；随后的抬起必须补成对，且不能重复转发。
        assert_eq!(forwards(&s.on_key(press('1', 8))), vec![true]);
        assert_eq!(forwards(&s.on_key(release('1', 9))), vec![false]);
        // 已经抬起过，再来一次抬起不该凭空产生转发。
        assert!(s.on_key(release('1', 10)).is_empty());
    }

    #[test]
    fn one_key_produces_exactly_one_commit() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_key(press('n', 1));
        let commits = s
            .on_key(press('i', 2))
            .iter()
            .filter(|r| matches!(r, Request::Commit { .. }))
            .count();
        assert_eq!(commits, 1, "Spec 任务 5：一次按键最多一次 commit");
    }

    #[test]
    fn space_commits_the_composition_and_clears_preedit() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_key(press('n', 1));
        let out = s.on_key(press_key(Key::Space, 2));
        assert!(out
            .iter()
            .any(|r| matches!(r, Request::CommitString { text } if text == "n")));
        assert_eq!(preedit_of(&out).as_deref(), Some(""));
        assert_eq!(
            forwards(&out),
            Vec::<bool>::new(),
            "引擎吃掉了空格，不该再转发"
        );
    }

    #[test]
    fn deactivate_clears_the_preedit() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_key(press('n', 1));
        assert!(!s.last_preedit.is_empty(), "先要有 preedit");
        s.on_compositor(CompositorEvent::Deactivate);
        let out = s.on_compositor(CompositorEvent::Done);
        assert_eq!(preedit_of(&out).as_deref(), Some(""));
        assert!(s.last_preedit.is_empty(), "清空后账要归零");
    }

    #[test]
    fn activate_resets_previous_surrounding() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_key(press('n', 1));
        s.on_compositor(CompositorEvent::SurroundingText {
            text: "旧文本".to_string(),
            cursor: 3,
            anchor: 3,
        });
        s.on_compositor(CompositorEvent::Done);
        assert!(s.surrounding().is_some());
        s.on_compositor(CompositorEvent::Activate);
        s.on_compositor(CompositorEvent::Done);
        assert!(
            s.surrounding().is_none(),
            "XML：activate 重置上一轮 surrounding"
        );
    }

    #[test]
    fn held_key_repeats_after_the_reported_delay() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_repeat_info(25, 400); // 400ms 后每 40ms 一次
        assert_eq!(preedit_of(&s.on_key(press('a', 0))).as_deref(), Some("a"));
        assert!(s.on_repeat_tick(100).is_empty(), "延迟未到不该重复");
        let r = s.on_repeat_tick(401);
        assert_eq!(
            preedit_of(&r).as_deref(),
            Some("aa"),
            "过延迟后应重复一次：{r:?}"
        );
        assert_eq!(s.repeat_info().rate, 25);
    }

    #[test]
    fn rate_zero_disables_auto_repeat() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_repeat_info(0, 0);
        s.on_key(press('a', 0));
        assert!(s.on_repeat_tick(10_000).is_empty(), "rate=0 就是关掉重复");
    }

    #[test]
    fn engine_time_is_microseconds_and_never_goes_backwards() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        // 合成器的 time 是 u32 毫秒（XML："timestamp with millisecond granularity"），
        // 约 49 天回绕一次；引擎那边要的是微秒且"会话内非递减"。
        s.on_key(press('a', 4_294_967_200));
        s.on_key(press('b', 10));
        assert_eq!(
            s.engine.seen,
            [4_294_967_200_000, 4_294_967_200_000],
            "毫秒要换算成微秒，回绕后还不许给引擎一个倒退的时刻"
        );
    }

    #[test]
    fn unavailable_takes_effect_immediately_and_clears_preedit() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_key(press('a', 1));
        let out = s.on_compositor(CompositorEvent::Unavailable);
        assert!(s.is_passthrough(), "unavailable 要立刻直通，不等 done");
        assert_eq!(preedit_of(&out).as_deref(), Some(""));
        assert_eq!(forwards(&s.on_key(press('b', 2))), vec![true]);
    }

    /// D26=A：候选不走协议请求，留在状态机里给事件循环取。
    #[test]
    fn candidates_come_from_the_engine_while_composing() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        assert_eq!(s.candidates().len, 0, "没打字之前不该有候选");
        s.on_key(press('n', 1));
        assert_eq!(s.candidates().len, 1, "组合串在长，候选页就得跟着更新");
        s.on_key(press('i', 2));
        assert_eq!(s.candidates().len, 2);
    }

    #[test]
    fn candidates_disappear_with_the_composition() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_key(press('n', 1));
        assert_eq!(s.candidates().len, 1);
        // 上屏：preedit 清空 ⇒ 这一页不该继续留在屏上（旧候选挂在屏上是可见的错）。
        s.on_key(KeyInput {
            time: 2,
            raw: 57,
            pressed: true,
            key: Some(Key::Space),
            mods: Modifiers::NONE,
        });
        assert_eq!(s.candidates().len, 0, "上屏之后候选要跟着空掉");
        // 失焦是同一条规则的另一边。
        s.on_key(press('a', 3));
        assert_eq!(s.candidates().len, 1);
        s.on_compositor(CompositorEvent::Deactivate);
        s.on_compositor(CompositorEvent::Done);
        assert_eq!(s.candidates().len, 0, "失焦之后不留候选");
    }

    /// 用户反馈"没有中英切换"的回归用例：**松开也必须进引擎**。
    ///
    /// 阶段 3 的单击 Shift 判定要看到 press+release 这一对（`engine.rs` 的契约原话），
    /// 而状态机原来在抬起分支里只管转发账就 return —— 于是 Shift 被整对吃掉，
    /// `shift_alone` 永远停在 true，切换一次都不会发生。
    #[test]
    fn releases_reach_the_engine_in_pairs() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        let shift = Key::BareModifier(BareModifier::Shift);
        s.on_key(press_key(shift, 1));
        s.on_key(release_key(shift, 2));
        assert_eq!(
            s.engine.pairs,
            vec![(shift, true), (shift, false)],
            "少一半就永远不切中英"
        );
    }

    #[test]
    fn unknown_key_is_forwarded_not_eaten() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        let mut f = press('a', 1);
        f.key = None; // 翻译不出来的键（功能键、未知 keysym）
        assert_eq!(
            s.on_key(f),
            vec![Request::ForwardKey {
                time: 1,
                raw: 0,
                pressed: true
            }]
        );
    }

    #[test]
    fn replacing_the_engine_clears_the_composition_and_notifies_the_app_once() {
        let mut s = new_state();
        activate_and_settle(&mut s);
        s.on_key(press('n', 1));
        s.on_key(press('i', 2));
        assert_eq!(s.preedit(), "ni");

        let fresh = || FakeEngine {
            buf: String::new(),
            seen: Vec::new(),
            pairs: Vec::new(),
        };
        let reqs = s.replace_engine(fresh());
        assert_eq!(
            preedit_of(&reqs).as_deref(),
            Some(""),
            "应用侧还显示着旧 preedit，必须发一条清空"
        );
        assert_eq!(serial_of(&reqs), Some(s.done_count()));
        assert_eq!(s.preedit(), "", "状态机自己的 preedit 也要清");
        assert!(s.candidates().visible().is_empty());

        let again = s.replace_engine(fresh());
        assert!(again.is_empty(), "已经没有组合时不该再发 commit");
    }
}
