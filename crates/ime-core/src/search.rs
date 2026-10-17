//! 搜索：在音节格上做 Viterbi + beam，输出总代价最小的整句路径。
//!
//! # 状态转移
//! `f[pos]` = 到达字节位置 `pos` 的所有路径里代价最小的若干个（按代价升序，至多 `beam` 个）。
//! 位置按升序推进，每条边 `[from..to)` 把 `from` 的每个存活假设扩展成 `to` 的一个候选：
//! `cost = 前驱代价 + 边的 unigram 代价 + 上下文代价`。这就是 Viterbi；
//! 只保 `beam` 个、且每个位置只往下传 `alternatives` 个，就是 beam search
//! （Spec 任务 4：默认 beam=32、每音节备选 ≤6，均可配置）。
//!
//! # `'` 是零代价的 ε 转移
//! 格子里**不会**出现跨 `'` 的边（见 [`crate::lattice`] 模块头），但用户打 `xi'an`
//! 恰恰是要「西安」。所以搜索在推进时允许免费跨过分隔符：位置 `p` 若指向 `'`，
//! `p + 1` 直接继承 `p` 的假设，不加代价。
//!
//! 于是 `xian` → 先 / 西安 都能出（键里没引号，两种切法都在格中）；
//! `xi'an` → 西安 能出（ε 跨过引号），而先 **不能**（没有覆盖 `xi'an` 这 5 字节的边）。
//! 这正是手动分隔符的意义：它不排除合法词，只排除"把两个音节黏成一个音节"的误读。
//!
//! # 每次按键从头算，不做增量 DP
//! 整句 24 键实测只有 275 条边（`docs/phase-3.md` §2.4），一遍 DP 就是几百次加法，
//! 比"增量维护前向变量 + 退格时判断哪些假设失效"简单得多，也不容易悄悄错。
//! 需要增量的是**格子**（任务 2 已做）。搜索的真实开销交给 `engine_key` 基准量，不靠猜。
//!
//! # 内存
//! [`Search`] 固定 129 列 × 32 假设 ≈ 33 KB，构造后不增长；`run` 期间零堆分配。

use crate::buffer::InlineStr;
use crate::candidate::MAX_CANDIDATE_BYTES;
use crate::dict::Dict;
use crate::lattice::{Lattice, COLUMNS, MAX_INPUT_BYTES};
use crate::score::{Cost, Score, Transition, WordRef};

/// 每个位置保留的假设上限（`beam` 的可配上限，Spec 默认值）。
pub const MAX_BEAM: usize = 32;
/// 每个位置往下传的前驱上限（Spec 的"每音节备选 ≤6"）。
pub const MAX_ALTERNATIVES: usize = 6;
/// 一条路径最多几步：每步至少吃一个字节，而输入至多 [`MAX_INPUT_BYTES`] 字节。
pub const MAX_PATH_STEPS: usize = MAX_INPUT_BYTES;

/// 起始假设的回指针哨兵：`slot` 的真实上界是"一行的两格预算之和"
/// （`MAX_EDGES_PER_POS + MAX_FUZZY_EDGES_PER_POS`，阶段 4 起边区拆成了两格），
/// 仍然远小于它。哨兵必须**严格大于**任何合法 `slot`，否则起始假设会被 `word_of`
/// 误读成"来自某条边"，bigram 上下文就凭空多出一跳。
const ROOT: u8 = u8::MAX;

/// 搜索参数。超出上限的值**被夹紧**而不是报错 —— 配置界面应回显夹紧后的有效值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchParams {
    /// 每位置保留的假设数（1..=32）。
    pub beam: usize,
    /// 每位置往下传的前驱数（1..=6）。
    pub alternatives: usize,
}

impl Default for SearchParams {
    fn default() -> Self {
        Self {
            beam: MAX_BEAM,
            alternatives: MAX_ALTERNATIVES,
        }
    }
}

/// 一个假设：到某位置的最小代价路径，加上它最后一步从哪条边来、从哪条**前驱假设**来。
///
/// `parent` 是 `from` 那一列里的下标，不是边的序号：代价带上下文（bigram）时，
/// 同一条边从不同前驱接出来代价不同，只记 `(from, slot)` 就等于把"哪个前驱"丢了，
/// 回溯出来的路径会和记录的价格不一致（无上下文时两者恰好总是一致，所以阶段 3 没暴露）。
#[derive(Clone, Copy)]
struct Hyp {
    cost: Cost,
    from: u8,
    slot: u8,
    parent: u8,
}

const ZERO: Hyp = Hyp {
    cost: 0.0,
    from: 0,
    slot: ROOT,
    parent: ROOT,
};

/// [`Search::run`] 的工作量度量：候选质量与延迟同源，不能只看"跑通了"。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchStats {
    /// 考察过的边数（= 扩展次数）。
    pub visits: usize,
    /// 因宽度上限被丢掉、且没进任何列的假设数。
    pub pruned: usize,
    /// 至少有 1 个假设的位置数（含位置 0）。到不了 `tail` 就说明串接不上。
    pub reached: usize,
}

/// 最小代价路径：一串词条坐标，按输入顺序排列。
#[derive(Clone)]
pub struct BestPath {
    steps: [WordRef; MAX_PATH_STEPS],
    len: usize,
    cost: Cost,
}

impl Default for BestPath {
    fn default() -> Self {
        Self {
            steps: [WordRef { base: 0, index: 0 }; MAX_PATH_STEPS],
            len: 0,
            cost: 0.0,
        }
    }
}

impl BestPath {
    /// 路径上的词条，从输入头到尾。
    #[must_use = "查询结果需要被使用"]
    pub fn steps(&self) -> &[WordRef] {
        &self.steps[..self.len]
    }

    /// 总代价。
    #[must_use = "代价需要被使用"]
    pub fn cost(&self) -> Cost {
        self.cost
    }

    /// 路径上的词条数。
    #[must_use = "查询结果需要被使用"]
    pub fn len(&self) -> usize {
        self.len
    }

    /// 空路径（只有零长度输入才可能出现）。
    #[must_use = "查询结果需要被使用"]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 把路径拼成词文本写进 `buf`。
    ///
    /// 返回 `false` 表示**放不下**（`MAX_CANDIDATE_BYTES` 只有 96 字节，长句会超）：
    /// 此时 `buf` 保留已写入的前缀，截断策略本身是阶段 7 的候选窗议题。
    /// 任何一步查不到词条也返回 `false` —— 边必须与词库自洽，查不到就是不变量破了。
    pub fn text_into(&self, dict: &Dict, buf: &mut InlineStr<MAX_CANDIDATE_BYTES>) -> bool {
        buf.clear();
        for step in self.steps() {
            let Some(entry) = crate::lattice::entry_of(dict, step.base, step.index) else {
                return false;
            };
            if !buf.try_push_str(entry.text) {
                return false;
            }
        }
        true
    }
}

/// beam 表。复用同一个实例即可保持零分配。
#[derive(Clone)]
pub struct Search {
    hyps: [[Hyp; MAX_BEAM]; COLUMNS],
    count: [u8; COLUMNS],
    beam: usize,
}

impl Default for Search {
    fn default() -> Self {
        Self::new()
    }
}

impl Search {
    /// 建一个空搜索表（约 33 KB，调用方放堆上或引擎里）。
    #[must_use = "搜索表需要被使用"]
    pub fn new() -> Self {
        Self {
            hyps: [[ZERO; MAX_BEAM]; COLUMNS],
            count: [0; COLUMNS],
            beam: MAX_BEAM,
        }
    }

    /// 在格子上跑一次搜索。`input` 是构建格子时用的同一串字节（ε 转移要看 `'`）。
    ///
    /// 只填表；最优路径用 [`Self::best_path`] 取出。位置 `0..=tail` 之外的列不被触碰，
    /// 但每次 `run` 都会把计数清零重来，所以同一个实例可以跨按键复用。
    pub fn run<T: Transition>(
        &mut self,
        lat: &Lattice,
        input: &[u8],
        score: &Score,
        ctx: &T,
        params: &SearchParams,
    ) -> SearchStats {
        self.beam = params.beam.clamp(1, MAX_BEAM);
        let alt = params.alternatives.clamp(1, MAX_ALTERNATIVES);
        self.count = [0; COLUMNS];
        self.hyps[0][0] = ZERO;
        self.count[0] = 1;
        let mut stats = SearchStats {
            reached: 1,
            ..SearchStats::default()
        };
        for from in 0..lat.tail() {
            self.skip_quote(input, from, alt, &mut stats);
            let n = (usize::from(self.count[from])).min(alt);
            if n == 0 {
                continue;
            }
            // 先整段拷出来：`push` 会写别的列，而这里的读与写都是 `self` 的可变借用。
            let mut live = [ZERO; MAX_ALTERNATIVES];
            live[..n].copy_from_slice(&self.hyps[from][..n]);
            for (parent, h) in live[..n].iter().copied().enumerate() {
                let prev = self.word_of(lat, &h);
                let parent = parent as u8;
                // 两格预算都要考察：只走标准区的话，模糊边虽然建进了格子，
                // 却永远进不了排序 —— 阶段 4 的模糊音就等于没接。
                // `all_edges_from` 先标准后模糊，`slot` 的下标语义与格子的行布局一致。
                for (slot, edge) in lat.all_edges_from(from).enumerate() {
                    stats.visits += 1;
                    let cost = h.cost
                        + score.edge_cost(edge)
                        + ctx.transition_cost(prev, WordRef::of(edge));
                    let to = usize::from(edge.to);
                    let was_empty = self.count[to] == 0;
                    let step = Hyp {
                        cost,
                        from: from as u8,
                        slot: slot as u8,
                        parent,
                    };
                    if self.push(to, step) {
                        if was_empty {
                            stats.reached += 1;
                        }
                    } else {
                        stats.pruned += 1;
                    }
                }
            }
        }
        stats
    }

    /// 取覆盖整串的最小代价路径；接不到末尾返回 `None`。
    ///
    /// 回溯要按 `parent` 逐跳走：尾巴列取最优假设 `hyps[tail][0]`，此后每一跳都必须落在
    /// 上一条假设**记录的那个前驱槽位**上，而不是"那一列的最优"。带上下文的代价里
    /// 两者不是同一个东西（见 [`Hyp`] 的注释），照"列最优"走会拼出一条价格对不上的路径。
    pub fn best_path(&self, lat: &Lattice, out: &mut BestPath) -> Option<Cost> {
        let tail = lat.tail();
        if tail == 0 || usize::from(self.count[tail]) == 0 {
            return None;
        }
        out.len = 0;
        let mut pos = tail;
        let mut slot = 0usize;
        while pos > 0 {
            let h = *self.hyps[pos].get(slot)?;
            // `slot` 是 `run` 里按 `all_edges_from` 的到达顺序记下的下标，回溯就必须用
            // **同一个顺序**取边：两格预算在内存里不连续，切片下标在这里不再可用，
            // `nth` 是它的等价写法（一列至多两格预算之和条，取第 slot 条是常数级）。
            let edge = lat
                .all_edges_from(usize::from(h.from))
                .nth(usize::from(h.slot))?;
            if out.len >= MAX_PATH_STEPS {
                return None;
            }
            out.steps[out.len] = WordRef::of(edge);
            out.len += 1;
            pos = usize::from(h.from);
            slot = usize::from(h.parent);
        }
        out.cost = self.hyps[tail][0].cost;
        out.steps[..out.len].reverse();
        Some(out.cost)
    }

    /// `'` 的 ε 转移：本位置是分隔符时，把本列假设原样送到下一列（不加代价）。
    ///
    /// 格子里没有跨 `'` 的边，所以「西安」这种跨引号的词全靠这一步接上。
    fn skip_quote(&mut self, input: &[u8], from: usize, alt: usize, stats: &mut SearchStats) {
        if input.get(from) != Some(&b'\'') {
            return;
        }
        let next = from + 1;
        let n = (usize::from(self.count[from])).min(alt);
        if n == 0 {
            return;
        }
        let mut live = [ZERO; MAX_ALTERNATIVES];
        live[..n].copy_from_slice(&self.hyps[from][..n]);
        for h in live[..n].iter().copied() {
            let was_empty = self.count[next] == 0;
            if self.push(next, h) && was_empty {
                stats.reached += 1;
            }
        }
    }

    /// 假设所来自的词条；起始假设没有前驱。
    ///
    /// 取边同样走 `all_edges_from`：这一列的第 `slot` 条可能是模糊边，
    /// 只查标准区就会把模糊前驱当成"没有前驱"，bigram 于是在最关键的那一跳上失效。
    fn word_of(&self, lat: &Lattice, h: &Hyp) -> Option<WordRef> {
        if h.slot == ROOT {
            return None;
        }
        lat.all_edges_from(usize::from(h.from))
            .nth(usize::from(h.slot))
            .map(WordRef::of)
    }

    /// 插进 `pos` 列并保持代价升序，超出 `beam` 就丢最差的那个。返回是否进了表。
    fn push(&mut self, pos: usize, hyp: Hyp) -> bool {
        let cap = self.beam;
        let list = &mut self.hyps[pos];
        let n = usize::from(self.count[pos]).min(cap);
        if n >= cap && hyp.cost >= list[cap - 1].cost {
            return false;
        }
        let mut i = n;
        while i > 0 && list[i - 1].cost > hyp.cost {
            i -= 1;
        }
        let mut k = if n >= cap { cap - 1 } else { n };
        while k > i {
            list[k] = list[k - 1];
            k -= 1;
        }
        list[i] = hyp;
        self.count[pos] = (n + 1).min(cap) as u8;
        true
    }
}
