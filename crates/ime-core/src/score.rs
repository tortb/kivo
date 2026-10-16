//! 代价模型：把词条权重换成**可相加的代价**，并为上下文分数预留接口。
//!
//! 为什么用代价而不是概率：搜索是最小化，取负对数之后概率变成加法，
//! 阶段 4 的模糊音/邻键惩罚也能直接加进来（Spec 阶段 4 要求"每组可单独调节惩罚值"）。
//!
//! # 阶段 3 的口径（重要）
//! unigram 只有词库权重可用 —— Spec 明写"数据可由词库权重近似训练"。分母**没有**取语料总权重，
//! 因为阶段 2 已冻结的格式里没有这个统计量，要拿就得扫 937,467 条（见 `docs/phase-3.md` §5 D1）。
//! 于是用经验上界 [`DEFAULT_REFERENCE_WEIGHT`] 做刻度。
//!
//! **只用 unigram 是不够的，这不是调参问题而是数学问题**：路径覆盖的音节数固定时，
//! 拆成两条单字的代价是 `cost(c1)+cost(c2)`，合成一个词是 `cost(W)`，而字频与词频来自
//! 不同量纲（rime-ice 的字表权重到 7.7e7，词表权重最高只到 5.05e5）。真实数据实测：
//! `是(31422712)+见(3460998)=1.431+3.398=4.829` 比 `时间(504677)=5.294` 更便宜，
//! `一+后=4.134` 比 `以后(501238)=5.301` 更便宜 —— 高频虚字作头的词**必然**被拆。
//! 只有上下文（bigram）能翻转这个不等式；在没有共现语料之前，退化成
//! [`Score::boundary_cost`]：给每个切分点固定收费，即"词数最少化"先验。
//! 它的值由黄金集扫描标定（见 `docs/phase-3.md` §8），不是拍的。
//!
//! # 数值
//! 单条边代价 ≤ `ln(1 + 1e8/1) + boundary_cost` ≈ 18.4 + 1.5，路径最多 128 条边
//! ⇒ 累计 ≤ 2556，f32 在这个量级上的相对精度约 1e-7，远高于裁剪判决需要的分辨率。

use crate::lattice::Edge;

/// 代价单位：自然对数域（ln）。越小越好。
pub type Cost = f32;

/// 词库权重的经验上界（rime-ice 里顶级词的权重在千万量级）。
pub const DEFAULT_REFERENCE_WEIGHT: u32 = 100_000_000;

/// 一个切分点的代价（"词数最少化"先验），自然对数域。
///
/// 为什么必须有它：见模块头的实测反例 —— 纯 unigram 下 `是+见` 永远比 `时间` 便宜，
/// 整句会被拆成单字串。取值来自 223 条黄金集的标定扫描（`boundary_cost_scan`，
/// 结论与曲线见 `docs/phase-3.md` §8.5）：格子 8 槽时 0 → 81.6%，2.5 → 93.7%
/// （峰值平台 2.5–3.0），4.0 回落到 93.3%（开始把不该并的词硬并）。
/// 格子提到 16 槽（§8.8）后整条曲线上移但**峰值位置没动**（0 → 83.9%，2.5 → 96.0%），
/// 所以这个常数不需要重标。取**达到峰值的最小值 2.5**，
/// 而不是往平台右端走 —— 再大就靠先验压过词频了。
/// 真 bigram 落地后这一项应被上下文分数取代（`Transition` 签名不变），所以它可以整体摘掉。
pub const DEFAULT_BOUNDARY_COST: Cost = 2.5;

/// 一条词条在词库里的坐标：`base` 是该拼音键的块在词条区的起始偏移，`index` 是块内序号。
///
/// 用坐标而不是词文本，是因为路径要被搜索层反复回溯，而 `Lattice` 不能持有借来的词条。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WordRef {
    /// 块起始偏移（[`crate::dict::Block::base`]）。
    pub base: u32,
    /// 块内序号，0 是该拼音的权重首选。
    pub index: u8,
}

impl WordRef {
    /// 从格子上的一条边取坐标。
    #[must_use = "坐标需要被使用"]
    pub const fn of(edge: &Edge) -> Self {
        Self {
            base: edge.base,
            index: edge.index,
        }
    }
}

/// bigram 上下文奖励的上限（自然对数域），由 [`crate::bigram`] 在训练期裁剪、运行期只做查表。
///
/// 为什么是 4.0：
/// * 换算是 `e^4 ≈ 54.6`，即"这个后件词在前件之后的似然比最多算 55 倍"。词库自训的共现
///   证据（一条多音节词条见证一次）远没有这么强，不封顶时几乎每对被见证的 pair 都会
///   饱和到同一个巨大值，模型退化成"是否被见证"的二值信号，信息增益的排序意义全丢。
/// * 下界要高于一个切分点的余量 [`DEFAULT_BOUNDARY_COST`] = 2.5，否则奖励永远翻不动
///   "拆成两个词"和"整块一个词"的判决，等于白接。
/// * 上界要小于**两个音节**的全局余量（约 `2 × 2.5 = 5`）：单条边的 unigram 代价量级是
///   `ln(1 + 1e8/w)` ≈ 5–18，一次转换若能给到 5 以上，就可能把一条毫不相干的高频单字
///   硬拽进路径里（等于让上下文项凌驾于词频之上）。4.0 留了 1.0 的余量。
/// * 与 octagram 对照：librime 的未命中惩罚是 `ln(1e-6) ≈ -13.8`，量级大一个数量级 ——
///   那是"命中即免罚"的口径，我们是"命中即加分"，两者不可直接比。见 `docs/phase-3.md` §3.5 第 3 条。
pub const DEFAULT_BIGRAM_CAP: Cost = 4.0;

/// 权重 → unigram 代价：`ln(1 + reference / (weight + 1))`。
///
/// 单调递减、恒为正、`weight = 0` 不炸也不产生 `inf`（缺权重的词条在上游按 0 收录，
/// 它们就该排到最后，而不是让整条路径变成 NaN）。
#[must_use = "代价需要被使用"]
pub fn unigram_cost(weight: u32, reference: u32) -> Cost {
    let w = f64::from(weight) + 1.0;
    let r = f64::from(reference).max(1.0);
    (1.0 + r / w).ln() as Cost
}

/// 只依赖边自身的代价（unigram + 切分点代价；阶段 4 的惩罚分加在这里）。
#[derive(Clone, Copy, Debug)]
pub struct Score {
    /// [`unigram_cost`] 的分母刻度。
    pub reference_weight: u32,
    /// 每多一个切分点加收的代价，见 [`DEFAULT_BOUNDARY_COST`]。
    pub boundary_cost: Cost,
}

impl Default for Score {
    fn default() -> Self {
        Self {
            reference_weight: DEFAULT_REFERENCE_WEIGHT,
            boundary_cost: DEFAULT_BOUNDARY_COST,
        }
    }
}

impl Score {
    /// 一条边的代价。
    ///
    /// 每条边都收一次 [`Score::boundary_cost`]：同一条路径覆盖的音节数固定，
    /// 所以"按边数收费"等价于"按切分点数收费"，作用就是奖励长词、惩罚碎拆。
    ///
    /// `edge.penalty` 是阶段 4 的模糊/容错惩罚分（标准拼音为 0）。它加在这里，
    /// Spec 的"标准路径 > 模糊路径 > 容错路径"就是这一行：模糊边要赢，
    /// 必须在 unigram（以及将来的上下文项）上便宜过惩罚分，否则出不了头。
    #[must_use = "代价需要被使用"]
    pub fn edge_cost(&self, edge: &Edge) -> Cost {
        unigram_cost(edge.weight, self.reference_weight) + self.boundary_cost + edge.penalty
    }
}

/// 上下文分数的预留接口（bigram 起步，将来换成 rime-ice 的 octagram 也不动签名）。
///
/// Spec 任务 3 要求"预留接口以便后续接入更强的 n-gram"：搜索层只认这个 trait。
/// 两个实现：零实现 [`NoContext`]（unigram-only）与词库自训的
/// [`crate::bigram::Bigram`]（mmap + fst 精确查表，返回**负代价 = 奖励**）。
/// 不传 bigram 时引擎一律用 [`NoContext`]，代价与阶段 3 已验收的行为逐字节一致。
pub trait Transition {
    /// 从句中的 `prev` 接到 `cur` 的额外代价；`prev = None` 表示句首。
    fn transition_cost(&self, prev: Option<WordRef>, cur: WordRef) -> Cost;
}

/// 零上下文实现：代价恒为 0，等于"只用 unigram"。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoContext;

impl Transition for NoContext {
    fn transition_cost(&self, _prev: Option<WordRef>, _cur: WordRef) -> Cost {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_decreases_as_weight_increases() {
        let mut prev = Cost::MAX;
        for w in [0u32, 1, 10, 1_000, 100_000, 10_000_000, u32::MAX] {
            let c = unigram_cost(w, DEFAULT_REFERENCE_WEIGHT);
            assert!(c.is_finite(), "权重 {w} 算出非有限代价 {c}");
            assert!(c > 0.0, "代价必须为正，否则路径越短越优会被反转");
            assert!(c < prev, "权重 {w} 的代价 {c} 没有比上一档更小");
            prev = c;
        }
    }

    #[test]
    fn phrase_is_cheaper_than_its_two_halves() {
        // 这是"词组优先于单字"的数值来源：整块的 unigram 代价必须低于拆开相加，
        // 否则 Viterbi 会把每个词都拆成单字。用阶段 2 实测的量级填权重。
        let s = Score::default();
        let edge = |w: u32| Edge {
            to: 0,
            base: 0,
            index: 0,
            weight: w,
            syllables: 1,
            penalty: 0.0,
        };
        let phrase = s.edge_cost(&edge(900_000)); // 你好
        let split = s.edge_cost(&edge(500_000)) + s.edge_cost(&edge(400_000)); // 你 + 好
        assert!(phrase < split, "词组 {phrase} 必须比拆开 {split} 便宜");
    }

    /// 阶段 3 的实测教训，钉成回归用例：权重刻度**跨源**时必须留一个切分点代价。
    ///
    /// 三条权重都是 `ime-dict-tool inspect build/zh-rime-ice.ridx` 量到的真值：
    /// 时间 504677、是 31422712、见 3460998。
    #[test]
    fn boundary_cost_rescues_words_from_being_split() {
        let edge = |w: u32| Edge {
            to: 0,
            base: 0,
            index: 0,
            weight: w,
            syllables: 1,
            penalty: 0.0,
        };
        let plain = Score {
            boundary_cost: 0.0,
            ..Score::default()
        };
        let word = plain.edge_cost(&edge(504_677));
        let split = plain.edge_cost(&edge(31_422_712)) + plain.edge_cost(&edge(3_460_998));
        assert!(
            word > split,
            "先确认病灶：β=0 时纯 unigram 确实把「时间」拆成「是见」（{word} > {split}）"
        );

        let s = Score::default();
        let word = s.edge_cost(&edge(504_677));
        let split = s.edge_cost(&edge(31_422_712)) + s.edge_cost(&edge(3_460_998));
        assert!(
            word < split,
            "默认 β 必须让「时间」赢回拆分（{word} vs {split}）"
        );
    }

    #[test]
    fn no_context_adds_nothing() {
        let cur = WordRef { base: 7, index: 2 };
        assert_eq!(NoContext.transition_cost(None, cur), 0.0);
        assert_eq!(NoContext.transition_cost(Some(cur), cur), 0.0);
    }
}
