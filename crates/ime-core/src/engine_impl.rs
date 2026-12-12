//! 拼音引擎：把格子 + 搜索接进 [`ImeEngine`]，含候选生成、分页、按键行为与 panic 兜底。
//!
//! # 状态只有一个组合串
//!
//! `input` 是用户实际打的 ASCII 字节（拼音 + `'`），光标恒在末尾 —— 本阶段的按键清单里
//! 没有"左右键移动光标"，所以不需要维护插入点。选词砍掉前缀后格子**整体重建**：
//! 选词是低频事件，重建比给格子做"前缀删除"便宜且不容易错（增量的只在按键路径上用）。
//!
//! # 热路径零分配
//!
//! [`PinyinEngine::new`] 一次性把格子、搜索表、候选池放堆上；此后 `process_key` 不分配。
//! **唯一例外**是 `commit`：它是 Spec 阶段 1 定下的 `Option<String>`（`docs/phase-3.md` §5 D2），
//! 计数分配器的测试口径同样按"不发生上屏"划定。装上 bigram 后仍然成立 ——
//! [`crate::bigram::Bigram`] 是 mmap + 定长栈键查表，见 `ime-dict-tool/tests/no_alloc.rs`。
//!
//! # 上下文是可选项，默认关
//!
//! [`PinyinEngine::attach_bigram`] 是唯一的装配点：不调用（或传 `None`）时搜索用的
//! 就是 [`NoContext`]，代价与阶段 3 已验收的行为**逐字节一致**（阶段 4 的回归纪律：
//! 关掉新东西必须完全一致）。接法只换 [`crate::score::Transition`] 的实现，搜索算法不动。
//!
//! # 绝不吞键（总 Spec 0.2 第 1 条）
//!
//! 每一个"引擎做不了/不该做"的分支都返回 [`EngineOutput::passthrough`]：
//! 英文模式、带 Ctrl/Alt/Super 的组合、组合串已满、数字键越界、无候选时的退格、
//! 未映射的符号，以及 panic 兜底。

use std::panic::{self, AssertUnwindSafe};

use crate::bigram::Bigram;
use crate::buffer::InlineStr;
use crate::candidate::{
    Candidate, CandidateKind, CandidatePage, MAX_CANDIDATES_PER_PAGE, MAX_CANDIDATE_BYTES,
};
use crate::dict::Dict;
use crate::engine::{ImeEngine, InputMode};
use crate::fuzzy::FuzzyTable;
use crate::input::{Arrow, BareModifier, Key, KeyEvent};
use crate::lattice::{syllable_of, Lattice, MAX_EDGES_PER_POS, MAX_INPUT_BYTES};
use crate::output::{EngineOutput, Preedit};
use crate::prefix::KeyPrefixes;
use crate::score::{NoContext, Score};
use crate::search::{BestPath, Search, SearchParams};
use crate::typo::TypoTable;

/// 候选池容量：整句最优一条 + 位置 0 出发的全部边（格子的硬上限）。
pub const MAX_CANDIDATES: usize = MAX_EDGES_PER_POS + 1;
/// 首页默认条数（Spec 任务 5）。
pub const DEFAULT_PAGE_SIZE: usize = 7;

/// 表示"这条候选吃掉整个组合串"的哨兵（整句最优用它）。
const WHOLE_INPUT: u32 = u32::MAX;

/// 对外入口的 panic 兜底（总 Spec 阶段 3 任务 8）。
///
/// `Some` 原样返回闭包结果；`None` 表示闭包 panic 了。调用方收到 `None` **必须**
/// 复位状态并返回 [`EngineOutput::passthrough`]，这样任何内部错误都不会吞键。
///
/// 单独成为一个函数，是为了让"panic ⇒ 直通 + 复位"这条契约能脱离真实引擎、
/// 用一个必定 panic 的假引擎单独验证（见本模块 `tests`）。
pub fn guard<T, F: FnOnce() -> T>(f: F) -> Option<T> {
    panic::catch_unwind(AssertUnwindSafe(f)).ok()
}

/// 引擎可调参数。越界值**夹到上限**而不是报错，口径与 [`SearchParams`] 一致。
#[derive(Clone, Copy, Debug)]
pub struct EngineConfig {
    /// 一页几条候选（1..=9）。
    pub page_size: usize,
    /// 搜索宽度。
    pub search: SearchParams,
    /// 代价模型参数（切分点代价等）。
    pub score: Score,
    /// 组合中按标点时，先把当前高亮候选上屏再跟标点（Spec §3.1）。
    pub punctuation_commits_candidate: bool,
    /// 启动时直接进入英文模式（配置 `[input].default_mode = "english"`）。
    pub start_english: bool,
    /// 标点按半角原样上屏（默认全角转换；引号配对只在全角下做）。
    pub halfwidth_punctuation: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            page_size: DEFAULT_PAGE_SIZE,
            search: SearchParams::default(),
            score: Score::default(),
            punctuation_commits_candidate: true,
            start_english: false,
            halfwidth_punctuation: false,
        }
    }
}

/// 按权重降序的临时收集器（插入排序，容量到了就丢最差的一条）。
struct Ranked {
    items: [Candidate; MAX_CANDIDATES],
    spans: [u32; MAX_CANDIDATES],
    weights: [u32; MAX_CANDIDATES],
    len: usize,
}

impl Default for Ranked {
    fn default() -> Self {
        Self {
            items: [Candidate::EMPTY; MAX_CANDIDATES],
            spans: [0; MAX_CANDIDATES],
            weights: [0; MAX_CANDIDATES],
            len: 0,
        }
    }
}

impl Ranked {
    fn clear(&mut self) {
        self.len = 0;
    }

    /// 同文本同类型的重复项直接丢掉：同一个字常有多个读音键，候选窗里不需要出现两次。
    fn insert(&mut self, c: Candidate, span_end: u32, weight: u32) {
        if self.items[..self.len]
            .iter()
            .any(|e| e.kind == c.kind && e.text == c.text)
        {
            return;
        }
        let full = self.len >= MAX_CANDIDATES;
        let cap = if full { MAX_CANDIDATES } else { self.len };
        // 满池时连"和末位一样差"的也不要：`i` 从 cap 起向上找位，
        // 权重不大于末位就没有容身处（早先只挡了 `>=`，漏了更小的那种，
        // 插入下标会顶到数组外——单音节补池把池子喂满后它才暴露）。
        if full && weight <= self.weights[MAX_CANDIDATES - 1] {
            return;
        }
        let mut i = cap;
        while i > 0 && self.weights[i - 1] < weight {
            i -= 1;
        }
        let mut k = if full { MAX_CANDIDATES - 1 } else { self.len };
        while k > i {
            self.items[k] = self.items[k - 1];
            self.spans[k] = self.spans[k - 1];
            self.weights[k] = self.weights[k - 1];
            k -= 1;
        }
        self.items[i] = c;
        self.spans[i] = span_end;
        self.weights[i] = weight;
        if !full {
            self.len += 1;
        }
    }
}

/// 最终候选列表：整句最优 → 词组 → 单字（Spec「词组优先于单字」）。
struct Pool {
    items: [Candidate; MAX_CANDIDATES],
    spans: [u32; MAX_CANDIDATES],
    len: usize,
}

impl Default for Pool {
    fn default() -> Self {
        Self {
            items: [Candidate::EMPTY; MAX_CANDIDATES],
            spans: [0; MAX_CANDIDATES],
            len: 0,
        }
    }
}

impl Pool {
    fn clear(&mut self) {
        self.len = 0;
    }

    fn push(&mut self, c: Candidate, span_end: u32) {
        if self.len >= MAX_CANDIDATES {
            return;
        }
        self.items[self.len] = c;
        self.spans[self.len] = span_end;
        self.len += 1;
    }

    /// 追加一组已排序候选；`skip` 非空时文本与之相同的条目丢弃。
    ///
    /// 用途：整句最优与词组首选常常是同一个词（打 `nihao` 时「你好」既是整句又是词组），
    /// 候选窗里出现两次同一词是纯浪费 —— 少一个可点的候选。
    fn append_ranked(&mut self, r: &Ranked, skip: Option<&str>) {
        for i in 0..r.len {
            if let Some(s) = skip {
                if r.items[i].text.as_str() == s {
                    continue;
                }
            }
            self.push(r.items[i], r.spans[i]);
        }
    }
}

/// 拼音引擎。两个生命周期参数指向词库与键前缀索引：都在进程启动时一次装配，
/// 热路径不做加载、不做校验。
pub struct PinyinEngine<'a> {
    dict: &'a Dict,
    prefixes: &'a KeyPrefixes,
    /// 上下文分数来源；`None` = [`NoContext`]（unigram-only，阶段 3 的已验收行为）。
    bigram: Option<&'a Bigram>,
    /// 模糊音表；`None` = 模糊音关闭（每个跨度只查一次表，所有边惩罚为 0）。
    /// 这是 Spec 阶段 4 回归红线的开关：摘掉表就必须逐比特回到阶段 3 的行为。
    fuzzy: Option<&'a FuzzyTable>,
    /// 容错表；`None` = 容错关闭（切不出音节的跨度直接跳过）。
    /// 口径与 `fuzzy` 同构：新能力一律 attach 门控（决策 D22 + D24）。
    typo: Option<&'a TypoTable>,
    cfg: EngineConfig,
    score: Score,
    input: InlineStr<MAX_INPUT_BYTES>,
    lattice: Box<Lattice>,
    search: Box<Search>,
    path: BestPath,
    phrases: Ranked,
    singles: Ranked,
    pool: Pool,
    page: u32,
    /// 本屏高亮项（页内序号，0 起）。方向键移动它，空格/回车按它选。
    selected: u32,
    chinese_mode: bool,
    /// 裸 Shift 按下且期间没有别的键，放开时切中英（Spec「单击判定」）。
    shift_alone: bool,
    /// 引号配对：`true` 表示下一个出开引号。
    double_open: bool,
    single_open: bool,
}

impl<'a> PinyinEngine<'a> {
    /// 装配引擎。格子、搜索表、候选池在这里一次分配（`Lattice` 一个实例实测 262 KB，别放栈上）。
    #[must_use = "引擎需要被使用"]
    pub fn new(dict: &'a Dict, prefixes: &'a KeyPrefixes) -> Self {
        Self::with_config(dict, prefixes, EngineConfig::default())
    }

    /// 同上，但可配参数。**不装 bigram**（上下文一律走 [`NoContext`]）。
    #[must_use = "引擎需要被使用"]
    pub fn with_config(dict: &'a Dict, prefixes: &'a KeyPrefixes, cfg: EngineConfig) -> Self {
        Self {
            dict,
            prefixes,
            bigram: None,
            fuzzy: None,
            typo: None,
            cfg,
            score: cfg.score,
            input: InlineStr::EMPTY,
            lattice: Box::new(Lattice::new()),
            search: Box::new(Search::new()),
            path: BestPath::default(),
            phrases: Ranked::default(),
            singles: Ranked::default(),
            pool: Pool::default(),
            page: 0,
            selected: 0,
            chinese_mode: !cfg.start_english,
            shift_alone: false,
            double_open: true,
            single_open: true,
        }
    }

    /// 装上（或摘掉）bigram 语言模型：阶段 3 任务 3 的装配点。
    ///
    /// 传 `None` 立刻回到 unigram-only，**不需要重建引擎**（格子、搜索表、候选池都不动）。
    /// `Bigram` 必须是用 `self.dict` 同一份词库训练出来的，否则 [`Bigram::open`] 早就拒绝了；
    /// 装配本身不做校验，热路径上一行 CRC 比对都不该有。
    pub fn attach_bigram(&mut self, bigram: Option<&'a Bigram>) {
        self.bigram = bigram;
    }

    /// 当前是否装了上下文模型（前端/测试用来确认装配真的生效了）。
    #[must_use = "查询结果需要被使用"]
    pub fn bigram(&self) -> Option<&Bigram> {
        self.bigram
    }

    /// 装上（或摘掉）模糊音表：阶段 4 任务 1 的装配点，口径与 [`Self::attach_bigram`] 一致。
    ///
    /// 表在**引擎构造期**建好（[`crate::fuzzy::FuzzyTable::new`]），装配只是存一个引用；
    /// 传 `None` 立刻回到"每个跨度只查一次表"的阶段 3 行为，不需要重建引擎。
    pub fn attach_fuzzy(&mut self, fuzzy: Option<&'a FuzzyTable>) {
        self.fuzzy = fuzzy;
    }

    /// 当前是否装了模糊音表。
    #[must_use = "查询结果需要被使用"]
    pub fn fuzzy(&self) -> Option<&FuzzyTable> {
        self.fuzzy
    }

    /// 装上（或摘掉）容错表：阶段 4 任务 3 的装配点，口径与 [`Self::attach_fuzzy`] 一致。
    ///
    /// 表在构造期建好（[`crate::typo::TypoTable::new`]），装配只是存一个引用。
    /// `None` 时切不出音节的跨度照旧跳过 ⇒ 与接线前逐比特一致。
    pub fn attach_typo(&mut self, typo: Option<&'a TypoTable>) {
        self.typo = typo;
    }

    /// 当前是否装了容错表。
    #[must_use = "查询结果需要被使用"]
    pub fn typo(&self) -> Option<&TypoTable> {
        self.typo
    }

    /// 装上简拼跨度（阶段 4 任务 4 的装配点，决策 D24 = attach 门控）。
    ///
    /// 与模糊音不同，这里只给**开关**不给表：简拼的表就是词库自带的 `INITIALS_REFS` 段，
    /// 构造期不需要算任何东西。关着的时候格子一个简拼查表都不发，所以
    /// "关掉模糊音 + 关掉简拼 ⇒ 逐比特等于阶段 3"这条已签字红线的口径不变。
    /// 必须在按第一个键之前调用（见 [`crate::lattice::Lattice::set_initials`]）。
    pub fn attach_initials(&mut self, on: bool) {
        self.lattice.set_initials(on);
    }

    /// 是否中文模式（前端状态指示灯）。
    #[must_use = "查询结果需要被使用"]
    pub fn chinese_mode(&self) -> bool {
        self.chinese_mode
    }

    /// 当前组合串内容（`ime-cli`、测试、候选窗都读它）。
    #[must_use = "查询结果需要被使用"]
    pub fn composition(&self) -> &str {
        self.input.as_str()
    }

    /// 当前页候选（按键之外的只读视图，前端重绘用）。
    #[must_use = "查询结果需要被使用"]
    pub fn page(&self) -> CandidatePage {
        self.render_page()
    }

    fn page_size(&self) -> usize {
        self.cfg.page_size.clamp(1, MAX_CANDIDATES_PER_PAGE)
    }
}

impl ImeEngine for PinyinEngine<'_> {
    /// 对外唯一入口：`guard` 包住全部逻辑，panic 降级为直通并复位（Spec 任务 8）。
    fn process_key(&mut self, ev: KeyEvent) -> EngineOutput {
        match guard(|| self.handle_key(ev)) {
            Some(out) => out,
            None => {
                self.reset();
                EngineOutput::passthrough()
            }
        }
    }

    fn reset(&mut self) {
        self.input.clear();
        self.lattice.clear();
        self.pool.clear();
        self.phrases.clear();
        self.singles.clear();
        self.path = BestPath::default();
        self.page = 0;
        self.selected = 0;
    }

    fn mode(&self) -> InputMode {
        if self.chinese_mode {
            InputMode::Chinese
        } else {
            InputMode::English
        }
    }
}

impl PinyinEngine<'_> {
    fn handle_key(&mut self, ev: KeyEvent) -> EngineOutput {
        // 任何非 Shift 键（按下或抬起）都说明这次 Shift 处于组合路径上：
        // 按住 Shift 打大写英文、Ctrl+Shift 快捷键，松开时都不能误切中英。
        if !matches!(ev.key, Key::BareModifier(BareModifier::Shift)) {
            self.shift_alone = false;
        }
        // 带动作修饰键的组合、以及英文模式，一概交还应用。
        if ev.mods.has_action_modifier() {
            return EngineOutput::passthrough();
        }
        if !ev.pressed {
            return self.on_release(ev);
        }
        if let Key::BareModifier(bare) = ev.key {
            return self.on_bare_modifier(bare);
        }
        if !self.chinese_mode {
            return EngineOutput::passthrough();
        }
        let composing = !self.input.is_empty();
        match ev.key {
            Key::Letter(c) => self.push_letter(c),
            Key::Symbol('\'') => self.on_apostrophe(),
            Key::Digit(d) => self.on_digit(d),
            Key::Space => self.on_space(),
            Key::Enter => self.on_enter(),
            Key::Escape => self.on_escape(),
            Key::Backspace => self.on_backspace(),
            Key::PageUp => self.on_page(-1),
            Key::PageDown => self.on_page(1),
            // 左右翻页、上下/Tab 移高亮：Spec 阶段 9 的键位表。
            Key::Arrow(Arrow::Left) => self.on_page(-1),
            Key::Arrow(Arrow::Right) => self.on_page(1),
            Key::Tab => self.on_move(1),
            Key::Arrow(Arrow::Down) => self.on_move(1),
            Key::Arrow(Arrow::Up) => self.on_move(-1),
            // `-`/`,` 上一页、`=`/`.` 下一页：只在组合中生效，否则它们还是标点。
            Key::Symbol('-') | Key::Symbol(',') if composing => self.on_page(-1),
            Key::Symbol('=') | Key::Symbol('.') if composing => self.on_page(1),
            Key::Symbol(s) => self.on_punctuation(s),
            _ => EngineOutput::passthrough(),
        }
    }

    /// 抬起：只有裸 Shift 的"单击"有语义。
    ///
    /// 返回值一律带上当前组合：这些键**不改变**状态，但前端需要重新拿到一份真实
    /// 的 preedit/候选，否则一个 `consumed_noop`（preedit 为空）会把还在组合的拼音擦掉。
    ///
    /// 单击 Shift 切中英时，挂着的组合必须当场了结：已敲的拼音**原样上屏**
    /// （rime 惯例，不吞键）。否则切到英文后字母键全部直通，preedit 再也没有
    /// 清理时机，拼音会一直卡在屏幕上。
    fn on_release(&mut self, ev: KeyEvent) -> EngineOutput {
        if matches!(ev.key, Key::BareModifier(BareModifier::Shift)) && self.shift_alone {
            self.shift_alone = false;
            self.chinese_mode = !self.chinese_mode;
            if !self.input.is_empty() {
                let raw = self.input.as_str().to_owned();
                self.reset();
                return EngineOutput {
                    consumed: true,
                    preedit: Preedit::EMPTY,
                    candidates: CandidatePage::EMPTY,
                    commit: Some(raw),
                };
            }
        }
        self.composition_output(true)
    }

    /// 裸修饰键按下：只有 Shift 有语义（中英切换的"单击"起点）。
    ///
    /// 其余（CapsLock/NumLock）交还应用与 xkb —— 引擎吃掉它们会破坏大小写指示灯，
    /// 属于吞键。Ctrl/Alt/Super 单独按下时 `has_action_modifier()` 已经先一步直通。
    fn on_bare_modifier(&mut self, bare: BareModifier) -> EngineOutput {
        if matches!(bare, BareModifier::Shift) {
            self.shift_alone = true;
            return self.composition_output(true);
        }
        EngineOutput::passthrough()
    }

    fn push_letter(&mut self, c: char) -> EngineOutput {
        // 组合串满了：把键交还应用，绝不"吃掉"用户的一次敲击。
        if !self.input.try_push_char(c.to_ascii_lowercase()) {
            return EngineOutput::passthrough();
        }
        self.extend_and_refresh();
        self.composition_output(true)
    }

    /// `'` 在组合中是分隔符；没在组合时它是引号（走配对）。
    fn on_apostrophe(&mut self) -> EngineOutput {
        if self.input.is_empty() {
            if self.cfg.halfwidth_punctuation {
                return self.commit_char('\'');
            }
            let quote = self.take_single_quote();
            return self.commit_char(quote);
        }
        if self.input.as_bytes().last() == Some(&b'\'') {
            return self.composition_output(true);
        }
        if !self.input.try_push_char('\'') {
            return EngineOutput::passthrough();
        }
        self.extend_and_refresh();
        self.composition_output(true)
    }

    /// 数字键选词。
    ///
    /// 组合中**一律消费**：超出本页条目但仍在页容量内的数字既不能选词，也绝不能漏到应用里
    /// （否则用户按 `8` 会往输入框里打一个 `8`）。组合之外才交还应用。
    fn on_digit(&mut self, d: u8) -> EngineOutput {
        if self.input.is_empty() {
            return EngineOutput::passthrough();
        }
        if d == 0 || d as usize > self.page_size() {
            return self.composition_output(true);
        }
        let idx =
            usize::try_from(self.page).expect("u32→usize") * self.page_size() + usize::from(d) - 1;
        if idx >= self.pool.len {
            return self.composition_output(true);
        }
        self.select(idx)
    }

    fn on_space(&mut self) -> EngineOutput {
        if self.pool.len == 0 {
            return EngineOutput::passthrough();
        }
        // 空格选的是**高亮那一项**，不再写死第一项：D28=A 之后高亮是引擎的状态，
        // 没移动过方向键时它恒为 0，所以"空格=第一候选"的老行为保持不变。
        let idx = usize::try_from(self.page).expect("u32→usize") * self.page_size()
            + usize::try_from(self.selected).expect("u32→usize");
        self.select(idx.min(self.pool.len.saturating_sub(1)))
    }

    /// Enter：上屏**原拼音**（Spec 任务 7），不是候选。
    fn on_enter(&mut self) -> EngineOutput {
        if self.input.is_empty() {
            return EngineOutput::passthrough();
        }
        let raw = self.input.as_str().to_owned();
        self.reset();
        EngineOutput {
            consumed: true,
            preedit: Preedit::EMPTY,
            candidates: CandidatePage::EMPTY,
            commit: Some(raw),
        }
    }

    fn on_escape(&mut self) -> EngineOutput {
        if self.input.is_empty() {
            return EngineOutput::passthrough();
        }
        self.reset();
        EngineOutput {
            consumed: true,
            preedit: Preedit::EMPTY,
            candidates: CandidatePage::EMPTY,
            commit: None,
        }
    }

    fn on_backspace(&mut self) -> EngineOutput {
        if self.input.is_empty() {
            // 组合为空时退格属于应用（删它自己的文本），不能吞。
            return EngineOutput::passthrough();
        }
        if self.input.try_pop_char().is_none() {
            return EngineOutput::passthrough();
        }
        self.extend_and_refresh();
        self.composition_output(true)
    }

    fn on_page(&mut self, dir: i32) -> EngineOutput {
        if self.pool.len == 0 {
            return EngineOutput::passthrough();
        }
        let size = u32::try_from(self.page_size()).expect("容量在 u32 内");
        let pages = u32::try_from(self.pool.len)
            .expect("容量在 u32 内")
            .div_ceil(size);
        let next = if dir < 0 {
            self.page.saturating_sub(1)
        } else {
            (self.page + 1).min(pages.saturating_sub(1))
        };
        if next == self.page {
            return self.composition_output(true);
        }
        self.page = next;
        // 用 `-`/`=` 或 PgUp/PgDn 主动翻页时，高亮回到新页第一项：跨页保留"第 3 项亮着"
        // 这种语义在参考图的横排条上没有对应物，反而会让用户找不到光标在哪。
        self.selected = 0;
        self.composition_output(true)
    }

    /// 方向键/Tab 移动高亮项；跨过页边界时顺带翻页，让高亮始终在**看得见**的那一屏上。
    ///
    /// 走到两端时**循环**（Spec 阶段 9 §3.2："移动高亮（循环）"）。
    ///
    /// 已经在两端也不越界、也不直通给应用：组合中途的方向键是我们的，把它交回去会让
    /// 应用的光标乱跳；而 `passthrough` 还会连带把 preedit 清空（契约要求 `consumed==false`
    /// 时 preedit 为空），那才是真的丢用户输入。所以这里是"吃掉但不改状态"。
    fn on_move(&mut self, dir: i32) -> EngineOutput {
        if self.pool.len == 0 {
            return EngineOutput::passthrough();
        }
        let size = self.page_size();
        let page_start = usize::try_from(self.page).expect("u32→usize") * size;
        let abs = page_start + usize::try_from(self.selected).expect("u32→usize");
        let last = self.pool.len - 1;
        let next = if dir > 0 {
            if abs >= last {
                0
            } else {
                abs + 1
            }
        } else if abs == 0 {
            last
        } else {
            abs - 1
        };
        if next == abs {
            return self.composition_output(true);
        }
        self.page = u32::try_from(next / size).expect("页序号在 u32 内");
        self.selected = u32::try_from(next % size).expect("页内序号在 u32 内");
        self.composition_output(true)
    }

    /// 标点：转全角，引号配对。未映射的符号交还应用 —— 宁可漏转换，也不能吞键。
    fn on_punctuation(&mut self, s: char) -> EngineOutput {
        // 半角模式：字符原样，但「先上屏候选再跟标点」的语义不变。
        let full = if self.cfg.halfwidth_punctuation {
            s
        } else {
            match s {
                ',' => '，',
                '.' => '。',
                '?' => '？',
                '!' => '！',
                ';' => '；',
                ':' => '：',
                '(' => '（',
                ')' => '）',
                '<' => '《',
                '>' => '》',
                '"' => self.take_double_quote(),
                '\'' => self.take_single_quote(),
                _ => return EngineOutput::passthrough(),
            }
        };
        if self.cfg.punctuation_commits_candidate && !self.input.is_empty() {
            return self.commit_candidate_then(full);
        }
        self.commit_char(full)
    }

    /// 组合中按标点：先上屏候选，再把标点接在**同一条 commit** 里
    /// （阶段 6 §5 的一键一条 commit 仍然成立），组合随之清空。
    ///
    /// 候选必须覆盖整个组合串才上屏；只剩前缀的候选不能拿来提交，
    /// 否则剩下的拼音会被静默吞掉 —— 这时退回原始拼音，和 Enter 同一口径。
    fn commit_candidate_then(&mut self, punct: char) -> EngineOutput {
        let text = self
            .punctuation_candidate()
            .map_or_else(|| self.input.as_str().to_owned(), |s| s.to_owned());
        self.reset();
        let mut commit = text;
        commit.push(punct);
        EngineOutput {
            consumed: true,
            preedit: Preedit::EMPTY,
            candidates: CandidatePage::EMPTY,
            commit: Some(commit),
        }
    }

    /// 标点前要上屏的候选：高亮项覆盖整个组合串就用它，否则用整句最优；都没有返回 `None`。
    fn punctuation_candidate(&self) -> Option<&str> {
        if self.pool.len == 0 {
            return None;
        }
        let size = self.page_size();
        let abs = usize::try_from(self.page).expect("u32→usize") * size
            + usize::try_from(self.selected).expect("u32→usize");
        let abs = abs.min(self.pool.len - 1);
        let covers_all =
            |span: u32| usize::try_from(span).unwrap_or(usize::MAX) >= self.input.len();
        if covers_all(self.pool.spans[abs]) {
            return Some(self.pool.items[abs].text.as_str());
        }
        if covers_all(self.pool.spans[0]) {
            return Some(self.pool.items[0].text.as_str());
        }
        None
    }

    fn take_double_quote(&mut self) -> char {
        let c = if self.double_open { '“' } else { '”' };
        self.double_open = !self.double_open;
        c
    }

    fn take_single_quote(&mut self) -> char {
        let c = if self.single_open { '‘' } else { '’' };
        self.single_open = !self.single_open;
        c
    }

    /// 只提交一个字符、组合串保持原样。
    ///
    /// 这只剩两条路径：组合之外打标点，或 `ui.punctuation_commits_candidate = false`。
    /// 默认路径见 [`Self::commit_candidate_then`]。
    fn commit_char(&mut self, c: char) -> EngineOutput {
        let mut out = self.composition_output(true);
        out.commit = Some(c.to_string());
        out
    }

    fn select(&mut self, idx: usize) -> EngineOutput {
        if idx >= self.pool.len {
            return EngineOutput::passthrough();
        }
        let cand = self.pool.items[idx];
        let span_end = self.pool.spans[idx];
        let text = cand.text.as_str().to_owned();
        self.consume_prefix(usize::try_from(span_end).unwrap_or(usize::MAX));
        EngineOutput {
            consumed: true,
            preedit: if self.input.is_empty() {
                Preedit::EMPTY
            } else {
                Preedit {
                    text: self.input,
                    caret_bytes: self.input.len() as u16,
                }
            },
            candidates: self.render_page(),
            commit: Some(text),
        }
    }

    /// 砍掉已上屏的那段拼音；剩下的继续组合。
    fn consume_prefix(&mut self, cut: usize) {
        if cut >= self.input.len() {
            self.reset();
            return;
        }
        // 走栈上副本：组合串恒为 ASCII，`set_str` 需要 `&str`，但不能借用 self.input
        // （同一时刻要清空它）。
        let mut local = [0u8; MAX_INPUT_BYTES];
        let rest = &self.input.as_bytes()[cut..];
        local[..rest.len()].copy_from_slice(rest);
        let n = rest.len();
        self.input.clear();
        if let Ok(s) = core::str::from_utf8(&local[..n]) {
            if self.input.set_str(s) {
                let (dict, prefixes, fuzzy, typo) =
                    (self.dict, self.prefixes, self.fuzzy, self.typo);
                self.lattice
                    .rebuild(dict, prefixes, self.input.as_bytes(), fuzzy, typo);
                self.refresh();
            }
        }
    }

    fn extend_and_refresh(&mut self) {
        let (dict, prefixes, fuzzy, typo) = (self.dict, self.prefixes, self.fuzzy, self.typo);
        self.lattice
            .extend(dict, prefixes, self.input.as_bytes(), fuzzy, typo);
        self.refresh();
    }

    /// 重跑搜索 + 重建候选列表，页码回到 0（串变了，旧页码没有意义）。
    fn refresh(&mut self) {
        self.page = 0;
        // 候选池重建 ⇒ 旧的高亮位置指向的已经不是同一个词了，回到第一项。
        self.selected = 0;
        self.pool.clear();
        self.phrases.clear();
        self.singles.clear();
        if self.input.is_empty() {
            return;
        }
        // 拷到栈上：注释要借用这段字节，而下面要同时改写候选池。
        // 组合串只可能是 ASCII（字母 + `'`），from_utf8 必然成功，失败时注释留空。
        let mut local = [0u8; MAX_INPUT_BYTES];
        let n = self.input.len();
        local[..n].copy_from_slice(self.input.as_bytes());
        let dict = self.dict;
        // 分两条单态化路径：没装 bigram 时必须和阶段 3 已验收的行为**逐字节一致**，
        // 所以这里不是"传一个返回 0 的实现"，而是原样走 [`NoContext`]。
        match self.bigram {
            Some(bigram) => self.search.run(
                &self.lattice,
                &local[..n],
                &self.score,
                bigram,
                &self.cfg.search,
            ),
            None => self.search.run(
                &self.lattice,
                &local[..n],
                &self.score,
                &NoContext,
                &self.cfg.search,
            ),
        };
        let mut buf: InlineStr<MAX_CANDIDATE_BYTES> = InlineStr::EMPTY;
        let mut sentence: Option<&str> = None;
        if self
            .search
            .best_path(&self.lattice, &mut self.path)
            .is_some()
            && self.path.text_into(dict, &mut buf)
        {
            self.pool.push(
                Candidate::new(buf.as_str(), "", CandidateKind::Sentence),
                WHOLE_INPUT,
            );
            sentence = Some(buf.as_str());
        }
        // 候选池要看到**两格预算**的出边：模糊边只在搜索路径里出现的话，
        // 用户能整句选中它、却翻不到它，"逐条可点"就破了。
        for edge in self.lattice.all_edges_from(0) {
            let Some(entry) = crate::lattice::entry_of(dict, edge.base, edge.index) else {
                continue;
            };
            let end = usize::from(edge.to).min(n);
            let comment = core::str::from_utf8(&local[..end]).unwrap_or("");
            let kind = if edge.syllables >= 2 {
                CandidateKind::Phrase
            } else {
                CandidateKind::SingleChar
            };
            let cand = Candidate::new(entry.text, comment, kind);
            let span_end = u32::try_from(end).expect("容量在 u32 内");
            if matches!(kind, CandidateKind::Phrase) {
                self.phrases.insert(cand, span_end, edge.weight);
            } else {
                self.singles.insert(cand, span_end, edge.weight);
            }
        }
        // —— 单音节整串（`yi`/`shi`/`zhong`…）：格子每个跨度只收前
        // `MAX_EDGES_PER_SPAN` 条词条，958 条同音字只剩 7 条可见、一页都翻不满。
        // 这里直接按音节块把同音词条补进候选池——只动候选展示，不动格子与搜索，
        // 已签字的整句路径逐字节不变。
        if !self.input.as_bytes().contains(&b'\'') {
            if let Some(id) = syllable_of(&local[..n]) {
                if let Some(block) = self.dict.block(&[id]) {
                    let comment = core::str::from_utf8(&local[..n]).unwrap_or("");
                    let span_end = u32::try_from(n).expect("容量在 u32 内");
                    for entry in block.iter().take(MAX_CANDIDATES - 1) {
                        if entry.syllable_count() != 1 {
                            continue;
                        }
                        let cand = Candidate::new(entry.text, comment, CandidateKind::SingleChar);
                        self.singles.insert(cand, span_end, entry.weight);
                    }
                }
            }
        }
        // —— 单字母（`d`）：rime 的单字母行为是直接列出该首字母的高频单字。
        // 1 字母简拼键不进格子（见 `lattice::Lattice::extend` 里的跳过注释），
        // 在候选层查引用区补池，按权重降序，可逐页翻。
        if n == 1 && local[0].is_ascii_lowercase() {
            if let Some(entries) = self.dict.initials_entries(&local[..1]) {
                let comment = core::str::from_utf8(&local[..1]).unwrap_or("");
                for entry in entries.take(MAX_CANDIDATES - 1) {
                    if entry.syllable_count() != 1 {
                        continue;
                    }
                    let cand = Candidate::new(entry.text, comment, CandidateKind::SingleChar);
                    self.singles.insert(cand, 1, entry.weight);
                }
            }
        }
        self.pool.append_ranked(&self.phrases, sentence);
        self.pool.append_ranked(&self.singles, sentence);
    }

    fn composition_output(&mut self, consumed: bool) -> EngineOutput {
        EngineOutput {
            consumed,
            preedit: if self.input.is_empty() {
                Preedit::EMPTY
            } else {
                Preedit {
                    text: self.input,
                    caret_bytes: self.input.len() as u16,
                }
            },
            candidates: self.render_page(),
            commit: None,
        }
    }

    fn render_page(&self) -> CandidatePage {
        let size = self.page_size();
        let start = usize::try_from(self.page).expect("u32→usize") * size;
        let mut page = CandidatePage::EMPTY;
        for i in 0..size {
            let idx = start + i;
            if idx >= self.pool.len {
                break;
            }
            page.push(self.pool.items[idx]);
        }
        let total = u32::try_from(self.pool.len).expect("容量在 u32 内");
        let size_u = u32::try_from(size).expect("容量在 u32 内");
        let pages = total.div_ceil(size_u);
        page.set_paging(self.page, total, self.page + 1 < pages, self.page > 0);
        // 高亮跟着页一起出去：渲染层拿到的就是"这一屏第几项亮着"。
        page.selected = self.selected.min(u32::from(page.len).saturating_sub(1));
        page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Modifiers;

    /// 必定 panic 的假引擎：单独验证「panic ⇒ 直通 + 复位」这条契约（任务 8）。
    ///
    /// 真实 `PinyinEngine::handle_key` 里没有 panic 分支，无法从外部定点触发；
    /// 它的不 panic 性质由 `ime-dict-tool/tests/fuzz_keys.rs`（10 万次随机按键）覆盖。
    /// 这里测的是**兜底机制本身**，不是真实引擎的某个崩溃点。
    struct Boom {
        keys_seen: usize,
        dirty: bool,
    }

    impl ImeEngine for Boom {
        fn process_key(&mut self, ev: KeyEvent) -> EngineOutput {
            match guard(|| {
                if matches!(ev.key, Key::Letter('z')) {
                    self.dirty = true;
                    panic!("注入的 panic");
                }
                self.keys_seen += 1;
                EngineOutput::consumed_noop()
            }) {
                Some(out) => out,
                None => {
                    self.reset();
                    EngineOutput::passthrough()
                }
            }
        }

        fn reset(&mut self) {
            self.dirty = false;
        }
    }

    #[test]
    fn a_panicking_engine_returns_passthrough_and_resets() {
        let mut e = Boom {
            keys_seen: 0,
            dirty: false,
        };
        let out = e.process_key(KeyEvent::press(Key::Letter('z'), Modifiers::NONE, 0));
        assert!(!out.consumed, "panic 之后绝不能吞键（总 Spec 0.2 第 1 条）");
        assert!(out.preedit.text.is_empty());
        assert!(out.candidates.visible().is_empty());
        assert!(out.commit.is_none());
        assert!(!e.dirty, "兜底分支必须把状态复位");
        // 崩溃过一次，下一次按键仍要正常工作。
        let ok = e.process_key(KeyEvent::press(Key::Letter('a'), Modifiers::NONE, 1));
        assert!(ok.consumed);
        assert_eq!(e.keys_seen, 1);
    }

    #[test]
    fn guard_keeps_the_value_when_nothing_panics() {
        assert_eq!(guard(|| 7), Some(7));
    }
}
