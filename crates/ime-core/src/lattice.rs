//! 音节格（lattice）：把输入串切成"位置 + 带权边"的图，供搜索层做 Viterbi。
//!
//! 节点是**字节偏移**（0..=输入长度）；一条边 = 词库里的一条词条，
//! 覆盖若干连续音节。代价不在这里算：同一句话的分数取决于上下文（语言模型），
//! 边只带权重与词条坐标 `(base, index)`，搜索层自己换算代价。
//!
//! # 为什么能"只扩展最后一列"
//!
//! 总 Spec 阶段 3 第 2 条要求增量构建。关键观察：
//! **追加一个字节不会改变任何终点在更早位置的边** —— 一条边的字节跨度只由
//! `buf[start..end]` 决定。所以新按键只需枚举"终点恰好是新串尾"的跨度；
//! 而这样的跨度，其最后一个音节至多 [`MAX_SYLLABLE_BYTES`] 字节，
//! 前驱状态必然落在末尾那几个位置之内。
//! 于是每次按键**在模糊音关闭时**至多 `7 × (16 + 1) = 119` 次查表，**与输入长度无关** ——
//! 这就是 0.5ms 预算能提前算清而不是事后辩解的原因。
//! 接上模糊音（阶段 4）后每个跨度还要乘 [`crate::fuzzy::MAX_VARIANTS`]（4），
//! 上界变成 `7 × (16 + 8 + 1) × 4 = 700`；最坏情况延迟由 `docs/phase-4.md` 的基准钉住。
//!
//! 退格同样不重建：位置 `p` 的内容只依赖 `buf[..p]`。但"以 pos 为终点"的边
//! 存在于**起点列**里（列号 < pos），所以回退必须精确撤销，不能只回退 `tail`。
//! 每个终点记下"我给哪些起点列贡献了几条边"（[`Mark`]），按终点倒序回退即可 LIFO 撤销。
//! 每终点的可能起点数有硬上界（窗口 7 × (两个预算的状态数 + 1) = 175），
//! 所以 [`MAX_MARKS_PER_POS`] = 192 不可能溢出；真溢出（说明上面推导错了）则置 `dirty`，
//! 下次 extend 整体重建 —— 宁可慢一次，也不带着错的账继续走。
//!
//! # `'`
//!
//! 分隔符不是任何音节的组成部分，因此"跨过分隔符的音节"查表必然失败，
//! 也就不可能产生跨边界的边，不需要额外判断。
//!
//! # 内存
//!
//! 固定容量按区算：边区 `COLUMNS × MAX_EDGES_PER_POS × size_of::<Edge>()`、
//! 前缀状态区**两格预算** `COLUMNS × (MAX_STATES_PER_POS + MAX_FUZZY_STATES_PER_POS) × size_of::<State>()`、
//! 退格账 `COLUMNS × MAX_MARKS_PER_POS × size_of::<Mark>()`。
//! 阶段 4 接线前的实测总数约 220 KB（阶段 3 文档口径），接线后涨了约八成 ——
//! 这是 D20=B「模糊变体不挤标准槽」的明确代价，实数由
//! `crates/ime-dict-tool/tests/lattice.rs::lattice_memory_footprint_is_reported` 打印。
//! 构造后不再增长，所以 `Lattice` 应当放在堆上（`Box::new(Lattice::new())`）。
//! 按键路径上 `extend` 不做任何堆分配。

use crate::dict::Dict;
use crate::fuzzy::{FuzzyTable, Variants};
use crate::output::MAX_PREEDIT_BYTES;
use crate::prefix::KeyPrefixes;
use crate::score::Cost;
use crate::syllable::{self, SylId};
use crate::syllable_table::MAX_SYLLABLE_BYTES;

/// 格子能容纳的最大输入长度（字节），与 `Preedit` 的容量一致。
pub const MAX_INPUT_BYTES: usize = MAX_PREEDIT_BYTES;
/// 列数 = 位置数 = 字节长度 + 1。
pub const COLUMNS: usize = MAX_INPUT_BYTES + 1;

/// 一条边最多跨多少个音节，与词库单条目上限一致（更长的键根本不存在）。
pub const MAX_SPAN_SYLLABLES: usize = crate::dict::MAX_SYL_PER_ENTRY;
/// 单个位置保留的前缀状态数，决定每键查表次数。
///
/// 一列里的状态数**恰好等于还能往这儿起头的起点数**（一个起点在一列上至多一个状态：
/// `[start..end)` 的音节序列是唯一确定的）。所以这个数就是"多长的输入会被截断"：
/// 24 字母 / 12 音节的句子在末尾几列需要 10 个以上的起点，旧的 8 必然丢
/// （实测 `woxiangqushanghaikanbing` 在 8 槽下丢 38 个前缀，见 `docs/phase-3.md` §6.6）。
/// 16 覆盖到 32 字母输入的全部起点，且每键查表上界只从 63 涨到 119（仍是常数级）。
/// 再往上不值：**16→32 只多救回 1 条黄金集样例（96.0% → 96.4%），代价是 P99 +21.6%（343→417µs）
/// 并且直接把相对门禁顶到 1.22x 红** —— 见 `docs/phase-3.md` §15。这也顺手否掉了
/// 「槽满时按代价择优保留」那条待办：32 槽保留的起点集合是 16 槽的**超集**，
/// 连超集都只值 1 条，16 槽内怎么重新挑选都不可能超过这个上限。
///
/// **这 16 个槽是"标准拼音专用"的**：阶段 4 的模糊变体走 [`MAX_FUZZY_STATES_PER_POS`]
/// 那一份独立预算（决策 D20 = B，见 `docs/phase-4.md` §3）。理由就写在上面那句话里 ——
/// 起点覆盖直接决定首选正确率，让模糊变体来挤就是拿已签字的 96.0% 去换覆盖率。
pub const MAX_STATES_PER_POS: usize = 16;
/// 同一列里给模糊变体的专用槽位（与上面那 16 个**分开**，互不挤占）。
///
/// 为什么只要 8：一个起点在一列上至多贡献 1 个标准状态，而它的模糊派生状态是"同起点、
/// 不同键"的少数几条；[`crate::fuzzy::MAX_VARIANTS`] = 4 已经限住了每个音节的展开宽度，
/// 8 给的是"末尾几个起点同时都带变体"的余量。撞上限就按 [`ExtendStats::dropped_states`]
/// 记账，不偷偷挤掉标准槽。
pub const MAX_FUZZY_STATES_PER_POS: usize = 8;
/// 单个起点保留的出边数。
pub const MAX_EDGES_PER_POS: usize = 64;
/// 一个拼音键只取权重最高的前这么多条词条进格（块本身已按权重降序）。
pub const MAX_EDGES_PER_SPAN: usize = 8;
/// 见模块头：`MAX_SYLLABLE_BYTES × (两个预算的状态数 + 1)` 的 ceil
/// = `7 × (16 + 8 + 1)` = 175。
pub const MAX_MARKS_PER_POS: usize = 192;

/// 一条边：从某起点到 `to`，指向词库 `(块偏移, 块内序号)` 处的一条词条。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    /// 终点（字节偏移）。
    pub to: u8,
    /// 词条区（段 3）内该键的块起始偏移。
    pub base: u32,
    /// 块内序号，0 是该键的权重首选。
    pub index: u8,
    /// 词条权重原值。
    pub weight: u32,
    /// 这条边跨了几个音节。
    pub syllables: u8,
    /// 这条键里**模糊变体**的累计惩罚分（自然对数域）。
    ///
    /// 标准拼音恒为 0，所以关掉模糊音时所有代价与阶段 3 逐比特一致。
    /// 它记在边上而不是只在状态里，是因为搜索层读的是边：`Score::edge_cost` 直接把它
    /// 加进代价，"标准路径 > 模糊路径 > 容错路径"这个 Spec 排序原则就有了数值出处。
    pub penalty: Cost,
}

/// 一个"还可能继续变长"的音节前缀。
#[derive(Clone, Copy)]
struct State {
    /// 这条候选词的起始位置。
    start: u8,
    /// 已累积的音节数。
    nsyl: u8,
    /// 这条键里模糊变体的累计惩罚分；0 表示纯标准拼音。
    penalty: Cost,
    syls: [SylId; MAX_SPAN_SYLLABLES],
}

impl State {
    /// 空状态：不占音节，只表示"词可以从这里起"。
    const EMPTY: Self = Self {
        start: 0,
        nsyl: 0,
        penalty: 0.0,
        syls: [0; MAX_SPAN_SYLLABLES],
    };
}

/// 退格账：某个终点的构建给起点列 `start` 追加了 `n` 条边。
#[derive(Clone, Copy)]
struct Mark {
    start: u8,
    n: u8,
}

/// 构建所需的只读上下文，打包成一次传参（也让 `expand` 的参数个数待在 clippy 限制内）。
struct Ctxt<'a> {
    dict: &'a Dict,
    prefixes: &'a KeyPrefixes,
    /// 模糊变体表；`None` = 模糊音关闭，此时每个跨度只做一次查表，
    /// 所有边的 `penalty` 恒为 0 —— 这就是 Spec"关掉模糊音必须逐条等于阶段 3"的实现口径。
    fuzzy: Option<&'a FuzzyTable>,
}

/// 一个待展开的候选跨度：`[start..end)`，由前缀 `prev` 之后接上音节 `last` 拼成。
#[derive(Clone, Copy)]
struct Span {
    start: u8,
    end: usize,
    prev: State,
    /// 这一格要试的音节 id：可以是打出来的原样，也可以是它的模糊变体。
    last: SylId,
    /// `prev` 已累计的惩罚 + 本次变体的惩罚；0 表示这条键全是标准拼音。
    penalty: Cost,
}

const NO_MARK: Mark = Mark { start: 0, n: 0 };

/// [`Lattice::extend`] 的度量。溢出计数是**可观测**的：
/// 格子被裁掉多少直接决定候选质量，不能只靠"看起来能跑"。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtendStats {
    /// 本次真正发出的词库查表次数。
    pub lookups: usize,
    /// **预算容量**丢掉的前缀数：跨度音节数超上限、或该位置 `MAX_STATES_PER_POS` 个槽位已满。
    /// 这才是候选质量的直接损失，与下面的 `prefix_rejects` 不是一回事。
    pub dropped_states: usize,
    /// 前缀集合判定"再接下去也不可能成词"而停下的次数。
    /// 这是**省掉一次查表的收益**，不是丢弃候选：以前它和 `dropped_states` 混在一个
    /// 计数里，导致 §6.6 那句"dropped_states 非零说明容量这条路被走过"其实不成立。
    pub prefix_rejects: usize,
    /// 因每键/每列出边上限被丢掉的词条数。
    pub dropped_edges: usize,
    /// 本次是纯退格（只撤销，没重算）。
    pub rolled_back: bool,
    /// 本次退化成整体重建（`dirty` 生效，或长度回退后又变长）。
    pub rebuilt: bool,
}

/// 音节格。固定容量，构造之后不再增长。
#[derive(Clone)]
pub struct Lattice {
    edges: [[Edge; MAX_EDGES_PER_POS]; COLUMNS],
    edge_count: [u16; COLUMNS],
    /// 标准拼音的状态预算（D20=B：模糊变体永远不进这一格）。
    states: [[State; MAX_STATES_PER_POS]; COLUMNS],
    state_count: [u8; COLUMNS],
    /// 带模糊惩罚的状态另给一格预算，与上面互不挤占。
    fuzzy_states: [[State; MAX_FUZZY_STATES_PER_POS]; COLUMNS],
    fuzzy_state_count: [u8; COLUMNS],
    marks: [[Mark; MAX_MARKS_PER_POS]; COLUMNS],
    mark_count: [u8; COLUMNS],
    dirty: bool,
    tail: usize,
}

impl Default for Lattice {
    fn default() -> Self {
        Self::new()
    }
}

impl Lattice {
    /// 建一个空格子。固定容量几百 KB，调用方应放在堆上。
    #[must_use = "格子需要被使用"]
    pub fn new() -> Self {
        Self {
            edges: [[Edge {
                to: 0,
                base: 0,
                index: 0,
                weight: 0,
                syllables: 0,
                penalty: 0.0,
            }; MAX_EDGES_PER_POS]; COLUMNS],
            edge_count: [0; COLUMNS],
            states: [[State::EMPTY; MAX_STATES_PER_POS]; COLUMNS],
            state_count: [0; COLUMNS],
            fuzzy_states: [[State::EMPTY; MAX_FUZZY_STATES_PER_POS]; COLUMNS],
            fuzzy_state_count: [0; COLUMNS],
            marks: [[NO_MARK; MAX_MARKS_PER_POS]; COLUMNS],
            mark_count: [0; COLUMNS],
            dirty: false,
            tail: 0,
        }
    }

    /// 已构建到的字节长度（= 输入长度，可能被 [`MAX_INPUT_BYTES`] 截断）。
    #[must_use = "查询结果需要被使用"]
    pub fn tail(&self) -> usize {
        self.tail
    }

    /// 从位置 `from` 出发的边；`from` 越界返回空切片。
    #[must_use = "查询结果需要被使用"]
    pub fn edges_from(&self, from: usize) -> &[Edge] {
        match self.edge_count.get(from) {
            Some(n) => &self.edges[from][..usize::from(*n)],
            None => &[],
        }
    }

    /// 回到新建状态。
    pub fn clear(&mut self) {
        self.edge_count = [0; COLUMNS];
        self.state_count = [0; COLUMNS];
        self.fuzzy_state_count = [0; COLUMNS];
        self.mark_count = [0; COLUMNS];
        self.dirty = false;
        self.tail = 0;
    }

    /// 全量重建（首帧、粘贴、以及 `dirty` 兜底）。
    pub fn rebuild(
        &mut self,
        dict: &Dict,
        prefixes: &KeyPrefixes,
        buf: &[u8],
        fuzzy: Option<&FuzzyTable>,
    ) -> ExtendStats {
        self.clear();
        let mut stats = self.extend(dict, prefixes, buf, fuzzy);
        stats.rebuilt = true;
        stats
    }

    /// 把格子推进（或回退）到 `buf` 的当前长度。
    ///
    /// 只处理**追加**与**缩短**两种变化；中途改字符在输入法里不存在，
    /// 真出现（例如外部改写组合串）请调 [`Self::rebuild`]。
    ///
    /// `fuzzy` 传 `None` 就是"模糊音关闭"：每个跨度只做一次查表、所有边的惩罚恒为 0，
    /// 因此格子与代价与阶段 3 逐比特一致（Spec 阶段 4 的回归红线口径）。
    pub fn extend(
        &mut self,
        dict: &Dict,
        prefixes: &KeyPrefixes,
        buf: &[u8],
        fuzzy: Option<&FuzzyTable>,
    ) -> ExtendStats {
        if self.dirty {
            return self.rebuild(dict, prefixes, buf, fuzzy);
        }
        let ctx = Ctxt {
            dict,
            prefixes,
            fuzzy,
        };
        let target = buf.len().min(MAX_INPUT_BYTES);
        let mut stats = ExtendStats::default();
        if target < self.tail {
            self.undo(target);
            stats.rolled_back = true;
            return stats;
        }
        // 终点从 old tail + 1 到 target：新增的一个字节只带来"终点恰好落在新串里"的跨度。
        // 终点 0 不可能有边（跨度非空），所以循环天然从 1 起。
        for end in (self.tail + 1)..=target {
            self.state_count[end] = 0;
            self.fuzzy_state_count[end] = 0;
            self.mark_count[end] = 0;
            debug_assert_eq!(
                self.edge_count[end], 0,
                "终点 {end} 的起点列应当还是空的：它只能由更晚的终点填充"
            );
            for len in 1..=MAX_SYLLABLE_BYTES.min(end) {
                let p = end - len;
                let Some(typed) = syllable_of(&buf[p..end]) else {
                    continue;
                };
                // p 处的空状态：词可以从这里白手起家。
                self.expand(
                    &ctx,
                    Span {
                        start: p as u8,
                        end,
                        prev: State::EMPTY,
                        last: typed,
                        penalty: 0.0,
                    },
                    &mut stats,
                );
                // p 处已有的前缀状态：先整列拷出来，避免边写边读同一列。
                // 两个预算都要拷 —— 模糊派生的前缀接上原样音节之后仍然可能是词。
                let std_n = usize::from(self.state_count[p]);
                let fz_n = usize::from(self.fuzzy_state_count[p]);
                let mut preds = [State::EMPTY; MAX_STATES_PER_POS + MAX_FUZZY_STATES_PER_POS];
                preds[..std_n].copy_from_slice(&self.states[p][..std_n]);
                preds[std_n..std_n + fz_n].copy_from_slice(&self.fuzzy_states[p][..fz_n]);
                for prev in preds[..std_n + fz_n].iter().copied() {
                    self.expand(
                        &ctx,
                        Span {
                            start: prev.start,
                            end,
                            prev,
                            last: typed,
                            penalty: 0.0,
                        },
                        &mut stats,
                    );
                }
            }
        }
        self.tail = target;
        stats
    }

    /// 撤销 `(target, 旧 tail]` 这些终点的贡献，倒序，LIFO。
    fn undo(&mut self, target: usize) {
        for end in (target + 1..=self.tail).rev() {
            for slot in 0..usize::from(self.mark_count[end]) {
                let mark = self.marks[end][slot];
                let col = &mut self.edge_count[usize::from(mark.start)];
                match usize::from(*col).checked_sub(usize::from(mark.n)) {
                    Some(rest) => *col = u16::try_from(rest).unwrap_or(u16::MAX),
                    // 账对不上说明上面"每终点的起点数有界"的推导错了。
                    // 宁可标记 dirty 让下一次整体重建，也不带着错的账继续走。
                    None => self.dirty = true,
                }
            }
            self.mark_count[end] = 0;
            self.state_count[end] = 0;
            self.fuzzy_state_count[end] = 0;
        }
        self.tail = target;
    }

    /// 记录"终点 `end` 给起点列 `start` 追加了 `n` 条边"。
    fn mark(&mut self, end: usize, start: u8, n: u8) {
        let used = usize::from(self.mark_count[end]);
        debug_assert!(
            used < MAX_MARKS_PER_POS,
            "每终点的起点数上界被打破，模块头的推导不成立"
        );
        if used >= MAX_MARKS_PER_POS {
            self.dirty = true;
            return;
        }
        for slot in &mut self.marks[end][..used] {
            if slot.start == start {
                slot.n += n;
                return;
            }
        }
        self.marks[end][used] = Mark { start, n };
        self.mark_count[end] += 1;
    }

    /// 在「前驱 `prev` 之后接一个音节，构成跨度 `[start..end)`」上产边、留状态。
    ///
    /// 这一步是模糊音唯一的生效位置：同一个打字音节先试原样、再试表里的变体，
    /// 每个变体是一次**独立的查表**（词库键仍是标准拼音，所以词库一个字节都不用改）。
    fn expand(&mut self, ctx: &Ctxt<'_>, span: Span, stats: &mut ExtendStats) {
        let variants = match ctx.fuzzy {
            Some(table) => *table.variants(span.last),
            None => Variants::identity(span.last),
        };
        for i in 0..variants.count() {
            let (last, extra) = variants.get(i);
            // 前驱已累计的惩罚跟着走：`[zhong(标准), guo(变体)]` 这条键只收一次变体分。
            let penalty = span.prev.penalty + extra;
            self.expand_one(
                ctx,
                Span {
                    start: span.start,
                    end: span.end,
                    prev: span.prev,
                    last,
                    penalty,
                },
                stats,
            );
        }
    }

    fn expand_one(&mut self, ctx: &Ctxt<'_>, span: Span, stats: &mut ExtendStats) {
        let Span {
            start,
            end,
            prev,
            last,
            penalty,
        } = span;
        let nsyl = usize::from(prev.nsyl) + 1;
        if nsyl > MAX_SPAN_SYLLABLES {
            stats.dropped_states += 1;
            return;
        }
        let mut syls = [0u16; MAX_SPAN_SYLLABLES];
        syls[..nsyl - 1].copy_from_slice(&prev.syls[..nsyl - 1]);
        syls[nsyl - 1] = last;
        let key = &syls[..nsyl];

        // 前缀集合是**必要条件**：它说不可能时精确查表一定也没有，直接省一次查表。
        // 模糊变体在这里被大量剪掉——变体键根本不存在于词库时连查表都不发生。
        if !ctx.prefixes.extendable(key) {
            stats.prefix_rejects += 1;
            return;
        }
        stats.lookups += 1;
        let mut pushed = 0u8;
        if let Some(block) = ctx.dict.block(key) {
            let base = block.base();
            for (index, entry) in block.iter().enumerate().take(MAX_EDGES_PER_SPAN) {
                let col = &mut self.edge_count[usize::from(start)];
                if usize::from(*col) >= MAX_EDGES_PER_POS {
                    stats.dropped_edges += 1;
                    break;
                }
                self.edges[usize::from(start)][usize::from(*col)] = Edge {
                    to: end as u8,
                    base,
                    index: u8::try_from(index).unwrap_or(u8::MAX),
                    weight: entry.weight,
                    syllables: entry.syllable_count() as u8,
                    penalty,
                };
                *col += 1;
                pushed += 1;
            }
        }
        if pushed > 0 {
            self.mark(end, start, pushed);
        }
        // 没命中也保留状态：`[zhong, guo]` 既本身是词、又可能是更长词的前缀，
        // 在这里丢掉就再也接不回去。二元前缀集只保证"可能有更长的键"，
        // 所以会有假阳性（多花一次查表），但不会有假阴性（漏词）。
        self.push_state(
            end,
            State {
                start,
                nsyl: nsyl as u8,
                penalty,
                syls,
            },
            stats,
        );
    }

    /// 状态落格：惩罚为 0 进标准预算，否则进模糊专用预算。两格互不挤占（决策 D20 = B）。
    ///
    /// 为什么要分开：标准预算的槽位数直接决定"末尾还有多少个起点能起头"，
    /// 阶段 3 实测过它的价值（8→16 槽 = 93.7%→96.0%）。让变体来挤就是拿这个换覆盖率。
    fn push_state(&mut self, end: usize, state: State, stats: &mut ExtendStats) {
        let fuzzy = state.penalty > 0.0;
        let slot = usize::from(if fuzzy {
            self.fuzzy_state_count[end]
        } else {
            self.state_count[end]
        });
        let cap = if fuzzy {
            MAX_FUZZY_STATES_PER_POS
        } else {
            MAX_STATES_PER_POS
        };
        if slot >= cap {
            stats.dropped_states += 1;
            return;
        }
        if fuzzy {
            self.fuzzy_states[end][slot] = state;
            self.fuzzy_state_count[end] += 1;
        } else {
            self.states[end][slot] = state;
            self.state_count[end] += 1;
        }
    }
}

/// 这段字节恰好是一个音节吗；不是（含跨半字节的多字节字符）返回 `None`。
fn syllable_of(bytes: &[u8]) -> Option<SylId> {
    let text = core::str::from_utf8(bytes).ok()?;
    syllable::id_of(text)
}
