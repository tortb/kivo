//! 拼音切分：把组合缓冲区里的字节切成合法音节序列（总 Spec 阶段 3 第 1 条）。
//!
//! 本模块提供**两个层次**的入口，因为热路径与非热路径的约束不同：
//!
//! * [`edges_at`]：给定缓冲区与位置，返回该位置能起头的音节边（每个长度至多一条，
//!   故上界是 [`MAX_EDGES_AT`]）。这是音节格（阶段 3 第 2 条）逐列扩展用的原语，
//!   **不分配堆内存**，只往调用方给的定长切片里写。
//! * [`segment`]：枚举整串的切分方案。方案数随长度指数增长，所以它需要堆容器
//!   （`Vec`）并有硬上限；只给 CLI、属性测试和黄金集用，不在按键热路径上。
//!
//! ## 匹配方式
//!
//! 对每个长度 `1..=MAX_BYTES` 取子串，用 [`crate::syllable::id_of`] 在已排序的音节表里
//! 二分（表 422 项 ⇒ 约 9 次比较）。这比首字母倒排索引慢一点点，但不需要任何
//! 额外的常驻结构，也就没有「索引先分配、热路径才能用」的启动开销。
//! 子串不是合法 UTF-8（表里唯一的多字节音节是 `ê`，可能跨在半字节处）时跳过，不 panic。
//!
//! ## `'` 是硬边界
//!
//! 用户手打的 `'` 只作为切分边界，**不参与**「`xian` 也能读作 `xi'an`」这类歧义枚举：
//! `xi'an` 只有一条方案。连续的、行首/行尾的 `'` 折叠掉（不报错，因为绝不吞键优先于严格语法）。
//! 分隔符计入 `Sequence::consumed`，所以「切完」的定义是字节全部消耗，含分隔符。

use crate::syllable::{self, SylId, MAX_BYTES};

/// 一个位置上的一条候选音节边。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    /// 音节 id。
    pub syl: SylId,
    /// 该音节消耗的字节数（不是码点数）。
    pub bytes: u8,
}

/// 一个位置上至多这么多条边：每条边对应一个不同的字节长度。
pub const MAX_EDGES_AT: usize = MAX_BYTES;

/// 一条切分方案里最多多少个音节，与二进制词库的单条目音节上限一致 ——
/// 超过这个长度的拼音串本来就不是合法词库键，枚举出来没有意义。
pub const MAX_SYL_PER_SEQ: usize = 32;

/// 一个位置上能起头的音节边，写进 `out` 并返回条数。
///
/// `at` 越界返回 0；调用方必须给长度为 [`MAX_EDGES_AT`] 的切片，否则按可用长度截断
/// （不 panic，因为热路径上截断只意味着少考虑一个长度，而多一个长度本来就罕见）。
#[must_use = "查询结果需要被使用"]
pub fn edges_at(buf: &[u8], at: usize, out: &mut [Edge]) -> usize {
    if at >= buf.len() {
        return 0;
    }
    let room = buf.len() - at;
    let mut n = 0usize;
    for len in 1..=room.min(MAX_BYTES) {
        if n >= out.len() {
            break;
        }
        // 半字节截断会让 from_utf8 失败；那不是错误，只是这个长度不是音节。
        let Ok(text) = core::str::from_utf8(&buf[at..at + len]) else {
            continue;
        };
        if let Some(syl) = syllable::id_of(text) {
            out[n] = Edge {
                syl,
                bytes: len as u8,
            };
            n += 1;
        }
    }
    n
}

/// 一条切分方案。
#[derive(Clone, Debug)]
pub struct Sequence {
    /// 音节 id 序列，前 `len` 个有效。
    pub syls: [SylId; MAX_SYL_PER_SEQ],
    /// 有效音节数。
    pub len: usize,
    /// 消耗的字节数（含 `'` 分隔符）。等于输入长度表示整串切完了。
    pub consumed: usize,
}

impl Sequence {
    /// 是否把输入完整切成了合法音节序列。
    #[must_use = "判定结果需要被使用"]
    pub fn is_complete(&self, input_len: usize) -> bool {
        self.consumed == input_len
    }

    /// 音节 id 切片。
    #[must_use = "查询结果需要被使用"]
    pub fn syl_slice(&self) -> &[SylId] {
        &self.syls[..self.len]
    }
}

/// [`segment`] 的结果统计。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SegStats {
    /// 写进容器的方案数。
    pub sequences: usize,
    /// 其中完整切完的方案数。
    pub complete: usize,
    /// 是否因为触到 `limit` 或 [`MAX_SYL_PER_SEQ`] 而提前停止。
    /// 为 `true` 时**不**表示"没有更多方案"，只表示没继续找。
    pub truncated: bool,
}

/// 整串切分枚举：把所有方案追加到 `out`，最多 `limit` 条。
///
/// 顺序确定（每个位置按音节长度升序深度优先），便于测试与 CLI 复现。
/// 走投无路的位置会作为**部分方案**留下（`consumed < 输入长度`）——
/// 正在打字的串本来就可能没切完，丢掉这些就没法显示 preedit。
/// 首字节就无路时不产出任何方案，[`SegStats::sequences`] 为 0。
pub fn segment(buf: &[u8], limit: usize, out: &mut Vec<Sequence>) -> SegStats {
    out.clear();
    let mut syls = [0u16; MAX_SYL_PER_SEQ];
    let mut stats = SegStats::default();
    walk(buf, 0, 0, &mut syls, limit, out, &mut stats);
    stats.sequences = out.len();
    stats
}

fn walk(
    buf: &[u8],
    mut at: usize,
    depth: usize,
    syls: &mut [u16; MAX_SYL_PER_SEQ],
    limit: usize,
    out: &mut Vec<Sequence>,
    stats: &mut SegStats,
) {
    let mut stop = at;
    while stop < buf.len() && buf[stop] == b'\'' {
        stop += 1;
    }
    if stop > at {
        // 连续分隔符只吃一次；尾随分隔符直接判定切完。
        if stop == buf.len() {
            push(buf, stop, depth, syls, out, stats);
            return;
        }
        at = stop;
    }

    let mut edges = [Edge { syl: 0, bytes: 0 }; MAX_EDGES_AT];
    // 不把方案跨过用户手打的硬边界。
    let hard = next_boundary(buf, at);
    let n = edges_at(buf, at, &mut edges);
    let mut any = false;
    for edge in edges.iter().take(n) {
        if depth + 1 > MAX_SYL_PER_SEQ {
            stats.truncated = true;
            break;
        }
        let next = at + usize::from(edge.bytes);
        if next > hard {
            continue;
        }
        any = true;
        syls[depth] = edge.syl;
        if next == buf.len() {
            push(buf, next, depth + 1, syls, out, stats);
        } else {
            walk(buf, next, depth + 1, syls, limit, out, stats);
        }
        if out.len() >= limit {
            stats.truncated = true;
            return;
        }
    }
    if !any {
        // 死路：留下已切出的前缀作为部分方案（空前缀则什么都不留）。
        if depth > 0 {
            push(buf, at, depth, syls, out, stats);
        }
    }
}

fn next_boundary(buf: &[u8], at: usize) -> usize {
    let mut i = at;
    while i < buf.len() && buf[i] != b'\'' {
        i += 1;
    }
    i
}

fn push(
    buf: &[u8],
    consumed: usize,
    depth: usize,
    syls: &[u16; MAX_SYL_PER_SEQ],
    out: &mut Vec<Sequence>,
    stats: &mut SegStats,
) {
    let mut seq = Sequence {
        syls: [0; MAX_SYL_PER_SEQ],
        len: depth,
        consumed,
    };
    seq.syls[..depth].copy_from_slice(&syls[..depth]);
    if consumed == buf.len() {
        stats.complete += 1;
    }
    out.push(seq);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(s: &str) -> SylId {
        syllable::id_of(s).expect("测试用的音节必须在表内")
    }

    fn seg(s: &str) -> Vec<Sequence> {
        let mut out = Vec::new();
        segment(s.as_bytes(), 64, &mut out);
        out
    }

    /// 把方案渲染成 `xi'an` 这样的串，便于断言可读。
    fn render(seq: &Sequence) -> String {
        seq.syl_slice()
            .iter()
            .map(|i| syllable::text_of(*i).expect("id 有效"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn sorted_renders(s: &str) -> Vec<String> {
        let mut v = seg(s).iter().map(render).collect::<Vec<_>>();
        v.sort();
        v
    }

    #[test]
    fn edges_at_lists_every_matching_length_once() {
        let buf = b"xian";
        let mut out = [Edge { syl: 0, bytes: 0 }; MAX_EDGES_AT];
        // xi(2)、xia(3)、xian(4) 是三种长度，因此三条边。
        let n = edges_at(buf, 0, &mut out);
        assert_eq!(n, 3);
        assert_eq!(
            out[..n],
            [
                Edge {
                    syl: ids("xi"),
                    bytes: 2
                },
                Edge {
                    syl: ids("xia"),
                    bytes: 3
                },
                Edge {
                    syl: ids("xian"),
                    bytes: 4
                }
            ]
        );
        // 位置越界、切片不够长都不能 panic。
        assert_eq!(edges_at(buf, 4, &mut out), 0);
        let mut one = [Edge { syl: 0, bytes: 0 }; 1];
        assert_eq!(edges_at(buf, 0, &mut one), 1);
    }

    /// 每个方案的音节拼回去必须等于去掉 `'` 的输入 —— 枚举器自证一致性。
    #[test]
    fn every_sequence_reconstructs_the_input() {
        for s in [
            "xian", "xi'an", "nihao", "nan", "zhongg", "lvs", "shouji", "ngan", "mmm", "xian'ge",
        ] {
            for q in seg(s) {
                let joined = render(&q).replace(' ', "");
                assert_eq!(
                    joined,
                    s[..q.consumed].replace('\'', ""),
                    "{s} 的方案 {q:?} 拼接不回输入"
                );
                assert!(q.len <= q.consumed, "一个音节至少占一个字节");
                for id in q.syl_slice() {
                    assert!(syllable::text_of(*id).is_some(), "{s} 含非法 id {id}");
                }
            }
        }
    }

    #[test]
    fn ambiguity_xian_enumerates_every_structural_reading() {
        // a/n/xi/xia/an/xian 都在表内，所以纯结构上 "xian" 有 4 种切法。
        // 这就是阶段 3 必须做频度惩罚与「每音节备选 ≤6」的原因，不是切分层的缺陷。
        let got = sorted_renders("xian");
        assert_eq!(got, ["xi a n", "xi an", "xia n", "xian"]);
    }

    #[test]
    fn apostrophe_is_a_hard_boundary() {
        let got = sorted_renders("xi'an");
        assert_eq!(
            got,
            ["xi a n", "xi an"],
            "有显式分隔符时不得再给出跨边界的 xian"
        );
    }

    #[test]
    fn redundant_apostrophes_are_folded_not_rejected() {
        for s in ["'xian", "xian'", "xi''an", "xi'an'"] {
            let out = seg(s);
            assert!(
                out.iter().any(|q| q.is_complete(s.len()) && q.len == 2),
                "{s} 应当仍能切成 xi an 且吃掉分隔符，得到 {out:?}"
            );
        }
    }

    #[test]
    fn unambiguous_input_has_one_complete_reading() {
        assert_eq!(sorted_renders("shouji"), vec!["shou ji".to_string()]);
    }

    #[test]
    fn single_letter_syllables_create_extra_readings() {
        // 表里有 a / n / na / an / nan，所以 "nan" 有 4 种切法；
        // 阶段 2 §7.3 记录的正是这个风险，切分层如实枚举，排序交给搜索层。
        let got = sorted_renders("nan");
        assert_eq!(got, ["n a n", "n an", "na n", "nan"]);
    }

    #[test]
    fn v_written_umlaut_is_a_syllable() {
        assert_eq!(sorted_renders("lv"), vec!["lv".to_string()]);
        // n / nv / e 都是合法音节，所以 "nve" 有三种结构解，其中 "n" 只是前缀（没切完）。
        assert_eq!(sorted_renders("nve"), ["n", "nv e", "nve"]);
        // lv 后面挂个打不出音节的 s：留下 lv 作为部分方案。
        let out = seg("lvs");
        assert_eq!(out.len(), 1);
        assert!(!out[0].is_complete(3));
        assert_eq!(out[0].consumed, 2);
    }

    #[test]
    fn partial_tail_is_kept_for_preedit() {
        let out = seg("zhongg");
        assert_eq!(
            out.iter().filter(|q| q.is_complete(6)).count(),
            0,
            "末尾的 g 切不出音节"
        );
        assert!(
            out.iter()
                .any(|q| q.consumed == 5 && q.syl_slice() == [ids("zhong")]),
            "{out:?}"
        );
    }

    #[test]
    fn dead_end_at_position_zero_yields_nothing() {
        // 没有任何音节以 x + h 开头，且单字节 x 不是音节。
        let out = seg("xhm");
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn non_ascii_and_empty_input_are_not_errors() {
        assert!(seg("").is_empty());
        // 中文直接进缓冲区（理论上不会发生，但绝不能 panic）
        assert!(seg("你好").is_empty());
    }

    #[test]
    fn enumeration_is_bounded_and_terminates_on_blowup() {
        // 40 个 "xian" 连打，切分方案数远超上限；必须靠 limit 收敛而不是算到底。
        let s = "xian".repeat(40);
        let mut out = Vec::new();
        let stats = segment(s.as_bytes(), 128, &mut out);
        assert_eq!(stats.sequences, 128);
        assert!(stats.truncated, "撞到上限必须如实报告，不能假装枚举完了");
        assert!(out.iter().all(|q| q.len <= MAX_SYL_PER_SEQ));
    }

    #[test]
    fn depth_cap_blocks_absurd_length() {
        // 128 个单字节音节 a…a：音节数超过 MAX_SYL_PER_SEQ，必须被截而不是无限深。
        let s = "a".repeat(64);
        let mut out = Vec::new();
        let stats = segment(s.as_bytes(), 8, &mut out);
        assert!(stats.truncated || stats.complete > 0, "{stats:?}");
        assert!(out.iter().all(|q| q.len <= MAX_SYL_PER_SEQ));
    }
}
