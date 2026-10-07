//! 词库键的**前缀集合**：判断"某段音节序列还长得出词吗"。
//!
//! ## 为什么需要它
//!
//! 音节格要在每个起始位置上枚举"由若干连续音节组成的词"。词库只支持**精确键查找**
//! （`docs/phase-2.md` §2.2 的决定，为了让按键路径零分配），于是"是否存在以 `zhong` 开头的长键"
//! 这类问题没法直接问 fst。少了这个判定，枚举就是深度为 8、每位置最多 7 条边的**指数 DFS**
//! （7^8 ≈ 570 万次查表），必然打不进 0.5ms 的按键预算。
//!
//! ## 做法与代价
//!
//! 进程启动时遍历一遍拼音 fst 的**全部键**（一次性、允许分配），抽出两种前缀：
//!
//! * 长度 1 的前缀 → 位图（422 个音节，7 个 u64）；
//! * 长度 2 的前缀 → 排序去重的 `u32` 数组，`(s1 << 16) | s2`。
//!
//! 运行时判定只做一次位测试或一次二分，**不分配**。语义是**必要条件、无假阴性**：
//! `has_pair(a, b) == false` 时一定没有任何键以 `[a, b]` 开头，可以立刻剪掉整棵子树；
//! 返回 `true` 不代表存在更长的键（可能就是键本身），所以深度 ≥2 仍然要靠精确查表。
//!
//! 为什么是 2 元而不是 3 元：真实词库实测二元前缀只有 **83,661 条（约 335 KB）**
//! （`docs/phase-3.md` §1.5.3），比担心的"百万级"小一个数量级，2 层已经够剪；
//! 3 元表要十几 MB 常驻，先不做。[`KeyPrefixes::pair_count`] 把这条量级暴露出来，
//! 换词库时如果它涨到百万级，这个决定要重做。
//!
//! ## 不做的事
//!
//! 不改词库二进制格式（不加段、不动 `FORMAT_VERSION`）—— 这份结构**完全在运行时构建**，
//! 词库文件仍然是阶段 2 冻结的样子。

use fst::{Map, Streamer as _};

use crate::dict::{Dict, SEC_PINYIN_FST};
use crate::syllable::{SylId, COUNT as SYLLABLE_COUNT};

/// 位图所需的 u64 个数。
const BIT_WORDS: usize = SYLLABLE_COUNT.div_ceil(64);

/// 一个键在 fst 里的最小字节数（单音节）。
const SYL_BYTES: usize = 2;

/// 词库键的前缀集合。
#[derive(Debug)]
pub struct KeyPrefixes {
    first: [u64; BIT_WORDS],
    pairs: Vec<u32>,
    keys: usize,
}

impl KeyPrefixes {
    /// 从拼音 fst 段构建。段损坏或不是合法 fst 时返回 `None`，由调用方决定降级策略
    /// （引擎的降级是：不做前缀剪枝，退回精确查表，宁可慢也不出错）。
    pub fn from_dict(dict: &Dict) -> Option<Self> {
        let map = Map::new(dict.section(SEC_PINYIN_FST)).ok()?;
        // fst 的 Stream 实现的是 Streamer（手写的 next），不是 Iterator —— 因为它不保证
        // 也不该要求 `&mut self` 之外的生命周期形状。这里只在启动时遍历一次，分配都发生在此。
        let mut acc = Accum::new();
        let mut stream = map.stream();
        while let Some((key, _value)) = stream.next() {
            acc.add(key);
        }
        Some(acc.finish())
    }

    /// 从键的字节序列构建（键 = 音节 id 的大端串联，见 `docs/phase-2.md` §2.1）。
    pub fn build<'a, I: Iterator<Item = &'a [u8]>>(keys: I) -> Self {
        let mut acc = Accum::new();
        for key in keys {
            acc.add(key);
        }
        acc.finish()
    }

    /// 是否存在以单个音节开头的键。
    #[must_use = "判定结果需要被使用"]
    pub fn has_single(&self, s1: SylId) -> bool {
        usize::from(s1) < SYLLABLE_COUNT
            && (self.first[usize::from(s1) / 64] >> (u32::from(s1) % 64)) & 1 == 1
    }

    /// 是否存在以 `[s1, s2]` 开头的键（必要条件，见模块头）。
    #[must_use = "判定结果需要被使用"]
    pub fn has_pair(&self, s1: SylId, s2: SylId) -> bool {
        let want = (u32::from(s1) << 16) | u32::from(s2);
        self.pairs.binary_search(&want).is_ok()
    }

    /// 一段音节序列**是否还值得继续延长**。只看到前两音节；长度 1 的序列查位图。
    #[must_use = "判定结果需要被使用"]
    pub fn extendable(&self, syls: &[SylId]) -> bool {
        match syls {
            [] => false,
            [a] => self.has_single(*a),
            [a, b, ..] => self.has_pair(*a, *b),
        }
    }

    /// 长度 2 的前缀条数（内存与剪枝效果的度量，见模块头）。
    #[must_use = "统计结果需要被使用"]
    pub fn pair_count(&self) -> usize {
        self.pairs.len()
    }

    /// 参与构建的键总数。
    #[must_use = "统计结果需要被使用"]
    pub fn key_count(&self) -> usize {
        self.keys
    }
}

/// 构建累加器。单独拆出来是因为两条构建路径（fst Stream 与测试用迭代器）
/// 要走完全相同的累加与去重逻辑，否则测过的和跑的不是同一件事。
struct Accum {
    first: [u64; BIT_WORDS],
    pairs: Vec<u32>,
    keys: usize,
}

impl Accum {
    fn new() -> Self {
        Self {
            first: [0; BIT_WORDS],
            pairs: Vec::new(),
            keys: 0,
        }
    }

    fn add(&mut self, key: &[u8]) {
        self.keys += 1;
        let Some(head) = read_syllable(key, 0) else {
            return;
        };
        self.first[usize::from(head) / 64] |= 1u64 << (u32::from(head) % 64);
        if let Some(tail) = read_syllable(key, 1) {
            self.pairs.push((u32::from(head) << 16) | u32::from(tail));
        }
    }

    fn finish(mut self) -> KeyPrefixes {
        self.pairs.sort_unstable();
        self.pairs.dedup();
        KeyPrefixes {
            first: self.first,
            pairs: self.pairs,
            keys: self.keys,
        }
    }
}

/// 取键里第 `i` 个音节 id；越界或不是整音节返回 `None`。
fn read_syllable(key: &[u8], i: usize) -> Option<SylId> {
    let at = i * SYL_BYTES;
    let bytes = key.get(at..at + SYL_BYTES)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 手工造键：音节 id 大端串联，与词库的编码约定一致。
    fn key(syls: &[SylId]) -> Vec<u8> {
        let mut v = Vec::new();
        for s in syls {
            v.extend_from_slice(&s.to_be_bytes());
        }
        v
    }

    fn prefixes(syl_lists: &[&[SylId]]) -> KeyPrefixes {
        let owned: Vec<Vec<u8>> = syl_lists.iter().map(|k| key(k)).collect();
        KeyPrefixes::build(owned.iter().map(Vec::as_slice))
    }

    #[test]
    fn bit_and_pair_sets_are_exact_necessary_conditions() {
        // 键集：[1]、[1,2]、[1,3,9]、[4,5]
        let p = prefixes(&[&[1], &[1, 2], &[1, 3, 9], &[4, 5]]);
        assert_eq!(p.key_count(), 4);
        assert!(p.has_single(1) && p.has_single(4));
        assert!(!p.has_single(2), "2 只作为第二个音节出现，没有以它开头的键");
        assert!(p.has_pair(1, 2) && p.has_pair(1, 3) && p.has_pair(4, 5));
        assert!(
            !p.has_pair(1, 5),
            "[1,5] 不是任何键的前缀，必须被剪掉（允许假阳性，不允许假阴性）"
        );
        // 422 音节用不满 u16，越界 id 不能 panic 也不能算命中
        assert!(!p.has_single(60_000));
    }

    #[test]
    fn dedup_and_sorting_keep_membership_stable() {
        let p = prefixes(&[&[7, 8], &[7, 8], &[7, 8], &[7, 9]]);
        assert_eq!(p.pair_count(), 2, "重复前缀必须合并");
        assert!(p.has_pair(7, 8) && p.has_pair(7, 9));
        assert!(!p.has_pair(8, 7));
    }

    #[test]
    fn extendable_reads_the_first_two_syllables() {
        let p = prefixes(&[&[2, 3, 4]]);
        assert!(p.extendable(&[2]));
        assert!(p.extendable(&[2, 3]));
        assert!(p.extendable(&[2, 3, 999]), "只看前两音节：更深处由查表决定");
        assert!(!p.extendable(&[3]));
        assert!(!p.extendable(&[]));
    }

    #[test]
    fn malformed_key_bytes_are_skipped_not_fatal() {
        let k0 = key(&[1, 2]);
        let k1 = vec![0u8, 1, 2]; // 3 字节：第二个音节凑不成
        let k2: Vec<u8> = Vec::new();
        let p = KeyPrefixes::build([&k0, &k1, &k2].into_iter().map(Vec::as_slice));
        assert_eq!(p.key_count(), 3, "坏键也计数，供报告核对遍历量");
        assert_eq!(p.pair_count(), 1);
        assert!(p.has_single(1) && p.has_pair(1, 2));
    }
}
