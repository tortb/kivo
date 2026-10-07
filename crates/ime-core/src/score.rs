//! 代价模型：把词条权重换成**可相加的代价**，并为上下文分数预留接口。
//!
//! 为什么用代价而不是概率：搜索是最小化，取负对数之后概率变成加法，
//! 阶段 4 的模糊音/邻键惩罚也能直接加进来（Spec 阶段 4 要求"每组可单独调节惩罚值"）。
//!
//! # 阶段 3 的口径（重要）
//! unigram 只有词库权重可用 —— Spec 明写"数据可由词库权重近似训练"。分母**没有**取语料总权重，
//! 因为阶段 2 已冻结的格式里没有这个统计量，要拿就得扫 937,467 条（见 `docs/phase-3.md` §5 D1）。
//! 于是用经验上界 [`DEFAULT_REFERENCE_WEIGHT`] 做刻度。它只影响绝对值大小，
//! 不影响"同一键内谁排前面"，但**会影响"拆成两个词 vs 合成一个词"的分界**；
//! 真 LM 落地后换成对数域真实 unigram，这个接口的形状不变。
//!
//! # 数值
//! 单条边代价 ≤ `ln(1 + 1e8/1)` ≈ 18.4，路径最多 128 条边 ⇒ 累计 ≤ 2356，
//! f32 在这个量级上的相对精度约 1e-7，远高于裁剪判决需要的分辨率。

use crate::lattice::Edge;

/// 代价单位：自然对数域（ln）。越小越好。
pub type Cost = f32;

/// 词库权重的经验上界（rime-ice 里顶级词的权重在千万量级）。
pub const DEFAULT_REFERENCE_WEIGHT: u32 = 100_000_000;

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

/// 只依赖边自身的代价（unigram；阶段 4 的惩罚分加在这里）。
#[derive(Clone, Copy, Debug)]
pub struct Score {
    /// [`unigram_cost`] 的分母刻度。
    pub reference_weight: u32,
}

impl Default for Score {
    fn default() -> Self {
        Self {
            reference_weight: DEFAULT_REFERENCE_WEIGHT,
        }
    }
}

impl Score {
    /// 一条边的代价。
    #[must_use = "代价需要被使用"]
    pub fn edge_cost(&self, edge: &Edge) -> Cost {
        unigram_cost(edge.weight, self.reference_weight)
    }
}

/// 上下文分数的预留接口（bigram 起步，将来换成 rime-ice 的 octagram 也不动签名）。
///
/// Spec 任务 3 要求"预留接口以便后续接入更强的 n-gram"：搜索层只认这个 trait，
/// 在 `lm.rs` 的数据来源定下来之前，用零实现 [`NoContext`] 跑 unigram-only。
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
        };
        let phrase = s.edge_cost(&edge(900_000)); // 你好
        let split = s.edge_cost(&edge(500_000)) + s.edge_cost(&edge(400_000)); // 你 + 好
        assert!(phrase < split, "词组 {phrase} 必须比拆开 {split} 便宜");
    }

    #[test]
    fn no_context_adds_nothing() {
        let cur = WordRef { base: 7, index: 2 };
        assert_eq!(NoContext.transition_cost(None, cur), 0.0);
        assert_eq!(NoContext.transition_cost(Some(cur), cur), 0.0);
    }
}
