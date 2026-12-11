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
//! 固定容量按区算：边区 `COLUMNS × EDGE_ROW × size_of::<Edge>()`（一行里前
//! [`MAX_EDGES_PER_POS`] 槽标准、后 [`MAX_FUZZY_EDGES_PER_POS`] 槽模糊，D21 = B）、
//! 前缀状态区**两格预算** `COLUMNS × (MAX_STATES_PER_POS + MAX_FUZZY_STATES_PER_POS) × size_of::<State>()`、
//! 退格账 `COLUMNS × MAX_MARKS_PER_POS × size_of::<Mark>()`。
//! 阶段 4 接线前的实测总数约 220 KB（阶段 3 文档口径），现在约 **484 KB**
//! （`crates/ime-dict-tool/tests/lattice.rs` 的容量用例打印实数）。
//! 涨的两笔分别就是 D20=B（状态两格预算）与 D21=B（边两格预算）的明确代价 ——
//! 两次都选了"用固定内存换标准拼音的预算不被挤占"，因为它们各自都有实测掉幅数字。
//! 构造后不再增长，所以 `Lattice` 应当放在堆上（`Box::new(Lattice::new())`）。
//! 按键路径上 `extend` 不做任何堆分配。

use crate::dict::{Dict, Entry};
use crate::fuzzy::{FuzzyTable, Variants};
use crate::output::MAX_PREEDIT_BYTES;
use crate::prefix::KeyPrefixes;
use crate::score::Cost;
use crate::syllable::{self, SylId};
use crate::syllable_table::MAX_SYLLABLE_BYTES;
use crate::typo::{TypoTable, MAX_CORRECTIONS};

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
/// 单个起点保留的**标准拼音**出边数。
///
/// **这一格容量就是阶段 3 已签字的那一份**：模糊变体不进这里（决策 D21 = B，
/// 见 `docs/phase-4.md` §7）。为什么必须分开：边桶按**起点**归档，而构建循环是
/// `for end` 升序 ⇒ 跨度最长的边（整词）永远最后追加；模糊 fan-out 把桶提前装满，
/// 最先被挤掉的正是整词边 —— 实测 `shangwu→上午`、`shangban→上班`、`chengshi→城市`
/// 在开模糊音后**整条边从格子里消失**（`dropped_edges` 0→2/5/7，起点 0 的边 30/31→64 满），
/// 于是标准拼音首选正确率掉 7–14pp，且加大惩罚分只能收窄一点点（[0,4] 全区间都救不回来）。
pub const MAX_EDGES_PER_POS: usize = 64;
/// 同一起点给**非标准路径**的专用出边预算（与上面那 64 个**分开**，互不挤占）：
/// 模糊变体（[`FuzzyTable`]）与简拼跨度（[`Dict::initials_refs`]，决策 D24）都进这一格。
///
/// 为什么是 32：一个起点最多有 `MAX_SYLLABLE_BYTES=7` 个跨度，每个跨度取
/// [`MAX_EDGES_PER_SPAN`]=8 条词条，理论 56；但一个跨度的变体至多 [`crate::fuzzy::MAX_VARIANTS`]
/// =4 条键、而绝大多数键在词库里不存在（被前缀集合直接挡掉），32 给的是"末尾几个跨度都带变体"
/// 的余量。撞上限按 [`ExtendStats::dropped_edges`] 记账，绝不挤占标准槽位。
///
/// 分成两格还顺手保证了**历史无关**：增量构建与整体重建里，每个区内部的到达顺序
/// 都是"终点升序"，所以桶满时两边丢掉的是同一批边 —— 这是
/// `incremental_build_is_identical_to_rebuild` 那条已签字属性的前提。
pub const MAX_FUZZY_EDGES_PER_POS: usize = 32;
/// 一个拼音键只取权重最高的前这么多条词条进格（块本身已按权重降序）。
pub const MAX_EDGES_PER_SPAN: usize = 8;
/// 简拼键的最长字母数，与 [`Dict::initials_refs`] 那侧的 8 字节上界一致。
pub const MAX_INITIALS_KEY_BYTES: usize = 8;
/// 简拼惩罚：**每个字母** 1.5（自然对数域）。
///
/// 按字母数而不是按跨度收一笔固定的，是因为简拼每多一个字母就多背一个"这个字母其实是
/// 别的音节开头"的歧义：`wd` 两个字母对应一个 2 音节词，而 `women` 五个字母能撞进一整页
/// 同首字母的词。每字母 1.5 让短简拼有机会赢过拆分路径、长简拼几乎不可能压过全拼。
///
/// **这是先验，不是标定值**：标定要的是"简拼打开时标准侧 223 条掉幅 ≤1pp"的那条扫描，
/// 本轮只跑了开关对照（见 `docs/phase-4.md` §10），没扫这个系数。
pub const INITIALS_PENALTY_PER_LETTER: Cost = 1.5;
/// 见模块头：`MAX_SYLLABLE_BYTES × (两个预算的状态数 + 1)` 的 ceil
/// = `7 × (16 + 8 + 1)` = 175。
pub const MAX_MARKS_PER_POS: usize = 192;
/// 一个起点的出边行长度 = 标准区 + 模糊区（见 [`Lattice::edges`]）。
const EDGE_ROW: usize = MAX_EDGES_PER_POS + MAX_FUZZY_EDGES_PER_POS;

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

impl Edge {
    /// 简拼边的 `index` 哨兵：块内序号的实际上界是 [`MAX_EDGES_PER_SPAN`]（8），
    /// `u8::MAX` 永远不可能是合法序号，所以拿它标记"这条边的 `base` 是**词条绝对偏移**，
    /// 不是块起点"。
    ///
    /// 为什么用哨兵而不给 `Edge` 加一个 `kind` 字段：加那个 `u8` 会让行的填充从 16 字节
    /// 涨到 20 字节，整张格子从约 484 KB 涨到约 600 KB，而这件事一个取值就能说完。
    /// 代价是**所有**按 `(base, index)` 取词条的地方都必须走 [`entry_of`]，
    /// 不能再直接调 `Dict::entry_in_block` —— 搜索层与候选生成层各一处，编译期就会提醒。
    pub const INITIALS_INDEX: u8 = u8::MAX;

    /// 这条边是不是简拼边。
    #[must_use = "判定结果需要被使用"]
    pub fn is_initials(&self) -> bool {
        self.index == Self::INITIALS_INDEX
    }
}

/// 按边记的坐标取回词条：标准/模糊边走块寻址，简拼边走绝对偏移。
///
/// 单独一个函数而不是两处各写一遍 `if`：这两条寻址规则一旦分头维护，
/// 漏掉那处就会把简拼的偏移当块起点去解析 `u16` 条数头，得到一个**看起来像词**的错条目。
#[must_use = "查询结果需要被使用"]
pub fn entry_of(dict: &Dict, base: u32, index: u8) -> Option<Entry<'_>> {
    if index == Edge::INITIALS_INDEX {
        dict.entry_at(usize::try_from(base).ok()?)
    } else {
        dict.entry_in_block(base, index)
    }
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

/// 退格账：某个终点的构建给起点列 `start` 追加了多少条边，**两格预算各记一个数**。
///
/// 为什么必须拆开：undo 只做 `count -= n`，前提是每个区都是纯追加。合并成一个 `n`
/// 就没法知道该从哪一格退回去；而"覆盖一个已经在桶里的槽位"那种写法会让账本
/// 与桶内容脱节（阶段 3 §6.6 停手时点明的正是这个耦合）。
#[derive(Clone, Copy)]
struct Mark {
    start: u8,
    /// 标准拼音区追加的条数。
    n: u8,
    /// 模糊变体区追加的条数。
    nf: u8,
}

/// 构建所需的只读上下文，打包成一次传参（也让 `expand` 的参数个数待在 clippy 限制内）。
struct Ctxt<'a> {
    dict: &'a Dict,
    prefixes: &'a KeyPrefixes,
    /// 模糊变体表；`None` = 模糊音关闭，此时每个跨度只做一次查表，
    /// 所有边的 `penalty` 恒为 0 —— 这就是 Spec"关掉模糊音必须逐条等于阶段 3"的实现口径。
    fuzzy: Option<&'a FuzzyTable>,
    /// 容错表（决策 D22 = 受限编辑距离）；`None` = 容错关闭，此时**切不出音节的跨度直接跳过**，
    /// 与接线前逐比特一致。口径与 `fuzzy` 同构：新能力一律 attach 门控（决策 D24 定下的通则）。
    typo: Option<&'a TypoTable>,
}

/// 一个待展开的候选跨度：`[start..end)`，由前缀 `prev` 之后接上音节 `last` 拼成。
#[derive(Clone, Copy)]
struct Span {
    start: u8,
    end: usize,
    prev: State,
    /// 这一格要试的音节 id：可以是打出来的原样，也可以是它的模糊变体或容错纠正结果。
    last: SylId,
    /// **本跨度**的额外惩罚：标准与模糊都是 0，容错纠正是换位/邻键/漏打那一档的分数。
    /// `expand` 把它与 `prev` 已累计的、以及模糊变体分一起加成最终 `Edge.penalty`。
    penalty: Cost,
}

/// 账本空槽的填充值。`undo` 只走 `0..mark_count[end]`，空槽永不被读，
/// 所以它不需要哨兵 —— 填两个 0 只是为了让 `Mark` 能当 const 数组初值用。
const NO_MARK: Mark = Mark {
    start: 0,
    n: 0,
    nf: 0,
};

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
    /// 每个起点的出边行：**前 [`MAX_EDGES_PER_POS`] 槽是标准拼音专用区，
    /// 后面 [`MAX_FUZZY_EDGES_PER_POS`] 槽是模糊变体专用区**（决策 D21 = B）。
    /// 一个数组两段，是为了让 `Edge` 的布局与退格账本都保持"每区纯追加"。
    edges: [[Edge; EDGE_ROW]; COLUMNS],
    /// 标准区已用槽数（从行首往后长）。
    edge_count: [u16; COLUMNS],
    /// 模糊区已用槽数（从 `MAX_EDGES_PER_POS` 往后长）。
    fuzzy_edge_count: [u16; COLUMNS],
    /// 标准拼音的状态预算（D20=B：模糊变体永远不进这一格）。
    states: [[State; MAX_STATES_PER_POS]; COLUMNS],
    state_count: [u8; COLUMNS],
    /// 带模糊惩罚的状态另给一格预算，与上面互不挤占。
    fuzzy_states: [[State; MAX_FUZZY_STATES_PER_POS]; COLUMNS],
    fuzzy_state_count: [u8; COLUMNS],
    marks: [[Mark; MAX_MARKS_PER_POS]; COLUMNS],
    mark_count: [u8; COLUMNS],
    /// 简拼跨度开关（决策 D24 = attach 门控）：关 ⇒ 一个简拼查表都不发，
    /// 格子与阶段 3 逐比特一致；开 ⇒ 简拼边只进**模糊区**，标准区那 64 槽一个都不让。
    initials: bool,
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
            }; EDGE_ROW]; COLUMNS],
            edge_count: [0; COLUMNS],
            fuzzy_edge_count: [0; COLUMNS],
            states: [[State::EMPTY; MAX_STATES_PER_POS]; COLUMNS],
            state_count: [0; COLUMNS],
            fuzzy_states: [[State::EMPTY; MAX_FUZZY_STATES_PER_POS]; COLUMNS],
            fuzzy_state_count: [0; COLUMNS],
            marks: [[NO_MARK; MAX_MARKS_PER_POS]; COLUMNS],
            mark_count: [0; COLUMNS],
            initials: false,
            dirty: false,
            tail: 0,
        }
    }

    /// 已构建到的字节长度（= 输入长度，可能被 [`MAX_INPUT_BYTES`] 截断）。
    #[must_use = "查询结果需要被使用"]
    pub fn tail(&self) -> usize {
        self.tail
    }

    /// 打开或关掉简拼跨度（决策 D24）。
    ///
    /// 只能在上屏任何按键之前调：改了要整体重建才对，所以引擎侧的用法是"装配时设一次"。
    /// 这里刻意不做 `dirty = true`，因为那会让"开关一翻就悄悄重算整串"变成按键路径上的
    /// 隐性开销 —— 调用方必须自己保证是在空串上设置。
    pub fn set_initials(&mut self, on: bool) {
        debug_assert_eq!(
            self.tail, 0,
            "简拼开关只能在空格子上翻动，否则已建好的列里没有简拼边"
        );
        self.initials = on;
    }

    /// 从位置 `from` 出发的**标准拼音**边；`from` 越界返回空切片。
    ///
    /// 刻意只返回标准区那一段：阶段 3 那批已签字断言（以及"每列 ≤ `MAX_EDGES_PER_POS`"
    /// 这类容量口径）说的就是这一格预算的形状，把它改成"两段合一"等于让回归红线
    /// 失去可对照的对象。要看全量请走 [`Self::all_edges_from`]。
    #[must_use = "查询结果需要被使用"]
    pub fn edges_from(&self, from: usize) -> &[Edge] {
        match self.edge_count.get(from) {
            Some(n) => &self.edges[from][..usize::from(*n)],
            None => &[],
        }
    }

    /// 从位置 `from` 出发的**模糊变体**边；`from` 越界返回空切片。
    ///
    /// 单列出来而不并进 `edges_from`，是因为搜索层要按区给代价与可观测性口径：
    /// "标准预算被变体挤掉"这件事必须能一眼量出来（`docs/phase-4.md` §7.2 就是这么定位到的）。
    #[must_use = "查询结果需要被使用"]
    pub fn fuzzy_edges_from(&self, from: usize) -> &[Edge] {
        match self.fuzzy_edge_count.get(from) {
            Some(n) => {
                let n = usize::from(*n);
                &self.edges[from][MAX_EDGES_PER_POS..MAX_EDGES_PER_POS + n]
            }
            None => &[],
        }
    }

    /// 从位置 `from` 出发的**全部**边：先标准区、后模糊区。
    ///
    /// 生产消费方（搜索、候选池）要用它 —— 只读标准区会让模糊候选在格子里存在、
    /// 却永远进不了排序。返回迭代器而不是切片，是因为两格预算在内存里不连续；
    /// `chain` 是零分配的（边本身仍在 `self.edges` 里原地读）。
    /// 顺序稳定（标准段在前）同时保证 [`Self::edges_from`] 的下标语义：
    /// 搜索层的回指下标 `slot` 在增量与重建两条路上指到同一条边。
    #[must_use = "查询结果需要被使用"]
    pub fn all_edges_from(&self, from: usize) -> impl Iterator<Item = &Edge> + '_ {
        self.edges_from(from)
            .iter()
            .chain(self.fuzzy_edges_from(from))
    }

    /// 回到新建状态。
    pub fn clear(&mut self) {
        self.edge_count = [0; COLUMNS];
        self.fuzzy_edge_count = [0; COLUMNS];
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
        typo: Option<&TypoTable>,
    ) -> ExtendStats {
        self.clear();
        let mut stats = self.extend(dict, prefixes, buf, fuzzy, typo);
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
        typo: Option<&TypoTable>,
    ) -> ExtendStats {
        if self.dirty {
            return self.rebuild(dict, prefixes, buf, fuzzy, typo);
        }
        let ctx = Ctxt {
            dict,
            prefixes,
            fuzzy,
            typo,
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
            // "起点列还得是空的"这个不变量对两区各自成立，所以两遍都要查：只查标准区的话，
            // 模糊区的残留就是**静默**的 —— 计数从非 0 起长，最坏情况把写位推过行尾。
            debug_assert_eq!(
                self.edge_count[end], 0,
                "终点 {end} 的起点列应当还是空的：它只能由更晚的终点填充"
            );
            debug_assert_eq!(
                self.fuzzy_edge_count[end], 0,
                "终点 {end} 的起点列应当还是空的：它只能由更晚的终点填充"
            );
            // 归零放在断言之后：先归零等于把上面那条自检拆掉。
            // 标准区没有这一行不是漏写 —— 它的"必为 0"由 `clear` 与 `undo` 两个入口共同保证，
            // 阶段 3 已按这个口径签字；模糊区是新加的一格，还没有等量的实测证据，
            // 于是留一次数组写兜底：真有残留时槽位被**覆写**，而不是往后顶。
            self.fuzzy_edge_count[end] = 0;
            for len in 1..=MAX_SYLLABLE_BYTES.min(end) {
                let p = end - len;
                // 这一段先按**合法音节**算；切不出来时才轮到容错（决策 D22 = 受限编辑距离）：
                // 至多带 [`MAX_CORRECTIONS`] 条"一处编辑之内的合法音节"，选哪条上屏交给搜索层
                // 按代价判，格子不替词库拍板。定长数组放栈上 ⇒ 按键路径仍然零堆分配。
                let mut offers = [(0u16, 0.0f32); MAX_CORRECTIONS];
                let n = match syllable_of(&buf[p..end]) {
                    Some(id) => {
                        offers[0] = (id, 0.0);
                        1
                    }
                    None => match ctx.typo {
                        Some(table) => {
                            let c = table.corrections(&buf[p..end]);
                            offers[..c.count()].copy_from_slice(c.items());
                            c.count()
                        }
                        // 容错没 attach ⇒ 与接线前逐比特一致：这一格直接跳过，一次查表都不发。
                        None => 0,
                    },
                };
                for &(typed, extra) in &offers[..n] {
                    // p 处的空状态：词可以从这里白手起家。
                    self.expand(
                        &ctx,
                        Span {
                            start: p as u8,
                            end,
                            prev: State::EMPTY,
                            last: typed,
                            penalty: extra,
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
                                penalty: extra,
                            },
                            &mut stats,
                        );
                    }
                }
            }
            // 简拼跨度（决策 D24 = attach 门控）：把 `[p..end)` 这段**字母**当首字母序列查引用区。
            // 这条路必须开在格子里，而不是在候选层补几条候选：`wd` 一个合法音节都切不出来，
            // 没有边就没有路径；而 `wo'd` 里 `wo` 之后的那半截要能接在同一条路径上才出得来「我的」。
            // 放在音节循环**之后**、两区各自纯追加 ⇒ 增量与重建的到达顺序仍然都是终点升序。
            if self.initials {
                for back in 1..=MAX_INITIALS_KEY_BYTES.min(end) {
                    // 1 字母简拼键只供候选层补池（`engine_impl::refresh` 的单字母分支）。
                    // 一旦在这里建边，`n` 的简拼边会一直活到 `ni` 里，把「你」的 span
                    // 记成 1：空格只上屏「你」、残留 "i"，已签字的 ni→你 被打破。
                    if back == 1 {
                        continue;
                    }
                    let p = end - back;
                    let key = &buf[p..end];
                    if !key.iter().all(u8::is_ascii_lowercase) {
                        continue;
                    }
                    self.expand_initials(&ctx, key, p as u8, end, &mut stats);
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
                let start = usize::from(mark.start);
                // 两格预算各退各的：账本合并成一个数就不知道该从哪一格退回去，
                // 而退错格是**悄悄**的错（少退留残边，多退吃掉后来者）。
                // 任一格对不上都只置 dirty、不 panic：账对不上说明模块头"每终点的起点数有界"
                // 的推导破了，宁可下一次整体重建，也不带着错的账继续走 —— 按键路径上
                // 崩一次比慢一次严重得多。
                if !Self::roll_back(&mut self.edge_count, start, mark.n) {
                    self.dirty = true;
                }
                if !Self::roll_back(&mut self.fuzzy_edge_count, start, mark.nf) {
                    self.dirty = true;
                }
            }
            self.mark_count[end] = 0;
            self.state_count[end] = 0;
            self.fuzzy_state_count[end] = 0;
        }
        self.tail = target;
    }

    /// 把起点列 `start` 的边计数退回 `n` 条；返回 `false` = 账对不上。
    ///
    /// 为什么单独抽出来：两区共用同一条"只做减法"的规则，写两遍必然一路改漏。
    /// 退回的是**计数**而不是槽位内容，前提是每个区都纯追加 —— 这也是 [`Mark`] 拆两个字段的原因。
    fn roll_back(counts: &mut [u16; COLUMNS], start: usize, n: u8) -> bool {
        match usize::from(counts[start]).checked_sub(usize::from(n)) {
            Some(rest) => {
                // 夹紧而不溢出：`usize` 退回来的数在正常路径上必然 ≤ u16::MAX，
                // 走 `unwrap_or` 那一支时账已经不可信了，宁可留个大数让容量断言去发现。
                counts[start] = u16::try_from(rest).unwrap_or(u16::MAX);
                true
            }
            None => false,
        }
    }

    /// 记录"终点 `end` 给起点列 `start` 追加了 `n` 条标准边、`nf` 条模糊边"。
    ///
    /// 两个数必须分开传：见 [`Mark`] 的注释 —— 合并就退不回正确的格子。
    fn mark(&mut self, end: usize, start: u8, n: u8, nf: u8) {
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
                // saturating 而不是 `+=`：账本是 u8，一旦回绕就记成了一个**小数**，
                // undo 于是退不干净，残边会一路活到下一轮 —— 这种错比撞上限更难查。
                slot.n = slot.n.saturating_add(n);
                slot.nf = slot.nf.saturating_add(nf);
                return;
            }
        }
        self.marks[end][used] = Mark { start, n, nf };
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
            let (last, var_extra) = variants.get(i);
            // 三段叠加：前驱已累计的 + 本跨度的容错分 + 本次模糊变体分。
            // `[zhong(标准), guo(变体)]` 只收一次变体分，`shneg`(换位) 接 `huo`(标准)
            // 只收一次换位分 —— Spec「标准 > 模糊 > 容错」的排序原则就是这一行加法。
            let penalty = span.prev.penalty + span.penalty + var_extra;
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
        // 这个跨度的边进哪一格，由 `penalty` 在循环外一次定死：`expand` 给同一块词条用的
        // 是同一个惩罚（前驱累计 + 本次变体），所以同一个 `expand_one` 里的边是**同质**的。
        // 分成两格（决策 D21 = B）就是为了长短跨度不再抢同一份预算：整词边永远最后追加，
        // 共享桶时它正是第一个被变体挤掉的那条 —— `docs/phase-4.md` §7.2 的实测病灶。
        let fuzzy = penalty > 0.0;
        // 注意口径：分区**只看惩罚**，不看"这条键是不是变体查出来的"。
        // 所以把惩罚配成 0 就等于自愿退回共享桶（`fuzzy_penalty_scan_on_standard_golden`
        // 里 penalty=0 那一档仍是 −14.3pp，就是这个原因）：要保住标准整词边，
        // 惩罚必须 > 0，而不是靠格子替它兜底。
        // 模糊区的行内基准下标：两格预算共处一行、互不重叠，所以变体写得再满也碰不到标准槽。
        let row_base = if fuzzy { MAX_EDGES_PER_POS } else { 0 };
        let cap = if fuzzy {
            MAX_FUZZY_EDGES_PER_POS
        } else {
            MAX_EDGES_PER_POS
        };
        let mut pushed = 0u8;
        if let Some(block) = ctx.dict.block(key) {
            let base = block.base();
            for (index, entry) in block.iter().enumerate().take(MAX_EDGES_PER_SPAN) {
                let col = if fuzzy {
                    &mut self.fuzzy_edge_count[usize::from(start)]
                } else {
                    &mut self.edge_count[usize::from(start)]
                };
                // 超上限的条目照旧进 `dropped_edges`：这个数字是"候选质量被容量吃掉多少"
                // 的唯一可观测出口，分不分格都不许把它藏起来。
                if usize::from(*col) >= cap {
                    stats.dropped_edges += 1;
                    break;
                }
                self.edges[usize::from(start)][row_base + usize::from(*col)] = Edge {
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
            // 记进对应的那一格：`undo` 只会做减法，把模糊边记到标准账上就退错格
            // （另一格则永远退不干净，残边活到下一轮）。
            self.mark(
                end,
                start,
                if fuzzy { 0 } else { pushed },
                if fuzzy { pushed } else { 0 },
            );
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

    /// 简拼跨度产边：把 `[start..end)` 这几个字母当**首字母序列**去查引用区。
    ///
    /// 三条口径放在一起，是因为它们各自都关系到"别把已签字的东西赔进去"：
    /// ① 只进**模糊区**（行内下标从 `MAX_EDGES_PER_POS` 起），标准那 64 槽一个不让 ——
    /// 这就是 D21=B 学到的：新能力挤旧预算的账，最后都会变成标准首选掉幅。
    /// ② **不 push 状态**：简拼词的键就是这几个字母本身，后面再接音节不会长成一个新的简拼键，
    /// 所以 D20=B 那份 16 槽标准状态预算也一个不让。
    /// ③ 惩罚按字母数收（[`INITIALS_PENALTY_PER_LETTER`]）⇒ 恒 > 0，于是"标准路径 > 简拼路径"
    /// 由 `Score::edge_cost` 直接兑现，不需要搜索层再特判。
    fn expand_initials(
        &mut self,
        ctx: &Ctxt<'_>,
        key: &[u8],
        start: u8,
        end: usize,
        stats: &mut ExtendStats,
    ) {
        let Some(body) = ctx.dict.initials_refs(key) else {
            return;
        };
        stats.lookups += 1;
        let penalty = INITIALS_PENALTY_PER_LETTER * key.len() as Cost;
        let count = usize::from(u16::from_le_bytes([body[0], body[1]])).min(MAX_EDGES_PER_SPAN);
        let mut pushed = 0u8;
        for i in 0..count {
            let at = 2 + i * 4;
            // 引用块尾部被截断时宁可少给候选，也不猜一个偏移去读词条区。
            let Some(raw) = body.get(at..at + 4) else {
                break;
            };
            let base = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            let offset = match usize::try_from(base) {
                Ok(v) => v,
                Err(_) => break,
            };
            let Some(entry) = ctx.dict.entry_at(offset) else {
                continue;
            };
            let col = &mut self.fuzzy_edge_count[usize::from(start)];
            if usize::from(*col) >= MAX_FUZZY_EDGES_PER_POS {
                stats.dropped_edges += 1;
                break;
            }
            self.edges[usize::from(start)][MAX_EDGES_PER_POS + usize::from(*col)] = Edge {
                to: end as u8,
                base,
                index: Edge::INITIALS_INDEX,
                weight: entry.weight,
                syllables: entry.syllable_count() as u8,
                penalty,
            };
            *col += 1;
            pushed += 1;
        }
        if pushed > 0 {
            // 记到模糊那一格（第三个参数 = 标准区追加数，这里恒为 0）。
            self.mark(end, start, 0, pushed);
        }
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
pub(crate) fn syllable_of(bytes: &[u8]) -> Option<SylId> {
    let text = core::str::from_utf8(bytes).ok()?;
    syllable::id_of(text)
}
