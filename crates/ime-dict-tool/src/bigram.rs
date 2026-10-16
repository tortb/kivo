//! bigram 训练器（**只在离线 `build` 里跑**）：词库自训 → `.bgram` 字节。
//!
//! 文件格式与运行时查表在 [`ime_core::bigram`]；本模块只生产它，不读它。
//!
//! # 语料就是词库本身
//!
//! 总 Spec 阶段 3 任务 3：「数据可由词库权重近似训练」。可用的共现证据只有一种 ——
//! 一条多音节词条 `T = W1+W2` 若能**同时**按音节边界（拼音切成两段合法键）和字符边界
//! （文本切成两段）分开，且两半各自都是词库里的词条，那 `T` 就是一次
//! 「`W1` 之后可以接 `W2`」的**带权见证**，计数加的是 `T` 自己的权重（软计数，不是 1）。
//!
//! 例：`火车票`(huo+che+piao) 见证 `(火车→票)` 与 `(火→车票)`；后者要求「火」读 huo
//! 且「车票」成词，切不出来的那些 k 直接跳过，不硬造边。
//!
//! # 为什么存信息增益而不是概率
//!
//! [`ime_core::score::Score::edge_cost`] 已经按词条权重收过一次 unigram 代价。若再减
//! `ln P(R|L)`，高频后件词会被**双重**奖励，搜索退化成"一路挑高频字"。所以存
//!
//! ```text
//! bonus = clamp( ln( (cnt(L,R) / total(L)) / ((weight(R)+1) / (SUM+1)) ), 0, CAP )
//! ```
//!
//! 即"给了前件 L 之后，R 的可能性比它自己的词频高多少倍"。`+1` 是拉普拉斯平滑：
//! 词库里缺权重的词条按 0 收录（清洗规则 C8），不平滑就会让它们的比值成 `inf`、
//! 增益凭空顶到上限。没被见证的 pair **不落盘**，运行时查不到即 0，
//! 也就是完全退回阶段 3 已验收的 unigram 行为（这条由
//! `bigram_never_penalises_unseen_pairs` 钉住）。
//! 量化成 `u32` 的 `bonus × 1000` 存进 `fst::Map` 的值；上限 [`cap`] 的取值理由见
//! [`ime_core::score::DEFAULT_BIGRAM_CAP`] 的文档。
//!
//! # 坐标即主键，所以词库一换就得重训
//!
//! 键是 `(块偏移, 块内序号)` 对，只在训练那份词库里有效，所以 header 里记了词库的
//! `body_crc32`（[`train`] 要求调用方传进来），[`ime_core::bigram::Bigram::open`]
//! 会拒绝不匹配的 bigram。另一条限制：块内序号要塞进 `WordRef::index`（`u8`），
//! **序号 > 255 的词条编不进坐标**，不参与训练 —— 那是同一个拼音下 256 名以后的生僻词，
//! 格子每个跨度只保 16 条边（[`ime_core::lattice::MAX_EDGES_PER_SPAN`]），运行时本来也取不到它们。
//!
//! # 分配
//!
//! 全部发生在离线：排序、聚合、写盘都要分配（937,467 条实测多占几十 MB 峰值内存）。
//! 运行期是 mmap，[`ime_core::bigram::Bigram`] 一行都不往堆里读。

use std::collections::HashMap;
use std::time::Instant;

use fst::Streamer;
use ime_core::bigram::{pair_key, BigramHeader, FORMAT_VERSION, HEADER_LEN, KEY_LEN, QUANT_SCALE};
use ime_core::dict::{crc32, encode_key, Dict, KEY_BYTES, MAX_SYL_PER_ENTRY, SEC_PINYIN_FST};
use ime_core::score::{Cost, WordRef, DEFAULT_BIGRAM_CAP};

use crate::build::{build_fst, BuildFail};

/// 训练用的量化上限（ln 域）：直接取 [`DEFAULT_BIGRAM_CAP`]，不留可调的口子 ——
/// 这个数一旦可调，`.bgram` 就和"当时用的哪个 cap"耦合上了，跨版本没法比。
#[must_use = "取值需要被使用"]
pub const fn cap() -> Cost {
    DEFAULT_BIGRAM_CAP
}

/// 一条词条在字节池里的位置 + 它的词条坐标。
///
/// 用偏移而不是引用，是因为两条喂入路径的"池"不同：`build` 用构建期的池（零拷贝），
/// [`collect`] 用自有的 [`OwnedCorpus`]（从 mmap 词库拷出来，只在离线跑）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// 键（每音节 2 字节大端，口径同 [`encode_key`]）在池里的偏移。
    pub key_off: u32,
    /// 键字节数。
    pub key_len: u16,
    /// 词语文本在池里的偏移。
    pub text_off: u32,
    /// 词语文本字节数。
    pub text_len: u16,
    /// 词条权重（源文件原值，`0` = 缺权重）。
    pub weight: u32,
    /// 块偏移，即 [`ime_core::dict::Block::base`]。
    pub base: u32,
    /// 块内序号；超过 `u8::MAX` 的编不进 [`WordRef`]，不参与训练。
    pub index: u32,
}

impl Row {
    fn key<'a>(&self, pool: &'a [u8]) -> &'a [u8] {
        let (a, b) = (
            self.key_off as usize,
            (self.key_off + self.key_len as u32) as usize,
        );
        pool.get(a..b).unwrap_or(&[])
    }

    fn text<'a>(&self, pool: &'a [u8]) -> &'a [u8] {
        let (a, b) = (
            self.text_off as usize,
            (self.text_off + self.text_len as u32) as usize,
        );
        pool.get(a..b).unwrap_or(&[])
    }
}

/// 离线自有字节池 + 指向它的 [`Row`]：让"从 mmap 词库训练"这条路径不必处理自引用。
#[derive(Clone, Default)]
pub struct OwnedCorpus {
    pool: Vec<u8>,
    rows: Vec<Row>,
}

impl OwnedCorpus {
    /// 追加一条词条（`key`/`text` 被拷进自有池）。
    pub fn push(&mut self, key: &[u8], text: &[u8], weight: u32, base: u32, index: u32) {
        let key_off = self.pool.len() as u32;
        self.pool.extend_from_slice(key);
        let text_off = self.pool.len() as u32;
        self.pool.extend_from_slice(text);
        self.rows.push(Row {
            key_off,
            key_len: u16::try_from(key.len()).unwrap_or(u16::MAX),
            text_off,
            text_len: u16::try_from(text.len()).unwrap_or(u16::MAX),
            weight,
            base,
            index,
        });
    }

    /// 词条条数。
    #[must_use = "查询结果需要被使用"]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// 空语料。`train` 对它返回 0 条 pair，调用方据此跳过落盘。
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// 字节池。
    #[must_use = "查询结果需要被使用"]
    pub fn pool(&self) -> &[u8] {
        &self.pool
    }

    /// 词条列表。
    #[must_use = "查询结果需要被使用"]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
}

/// 训练结果：`.bgram` 字节 + 全套统计（数字全部现算，报告与测试都读这里）。
#[derive(Clone, Debug, Default)]
pub struct Trained {
    /// 完整 `.bgram` 文件字节；**0 条 pair 时是空 Vec**（不产出没法查的文件）。
    pub bytes: Vec<u8>,
    /// 落盘的 pair 条数（= header 的 `pair_count`）。
    pub pairs: usize,
    /// 有效见证次数（一条词条的一个切分点算一次）。
    pub witnesses: usize,
    /// 至少有一条**落盘**出边的左词数：上下文覆盖到"多少个词之后"。
    pub left_words: usize,
    /// 结构上不可能切的词条数：单音节（空键/奇数键长的异常行也归到这里）。
    pub single_syllable: usize,
    /// 因"字符数 ≠ 音节数"被跳过的多音节词条数（缩略语、中英混写、数字…）。
    pub char_mismatch: usize,
    /// 因块内序号 > 255（编不进坐标）而不参与训练的词条数。
    pub beyond_index_cap: usize,
    /// 被见证过、但增益 ≤ 0 因而没落盘的 pair 数（"这个后件本来就常见"）。
    pub zero_gain: usize,
    /// 文件字节数（`bytes.len()`；没产出时是 0）。
    pub file_bytes: usize,
    /// 训练耗时（毫秒）。
    pub elapsed_ms: u128,
}

impl std::fmt::Display for Trained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} 对转移 / {} 次见证 / {} 个左词有出边；跳过 {} 条单音节、{} 条字符数≠音节数、{} 条序号超界；{} 对增益≤0 未落盘；{} 字节 / {} ms",
            self.pairs,
            self.witnesses,
            self.left_words,
            self.single_syllable,
            self.char_mismatch,
            self.beyond_index_cap,
            self.zero_gain,
            self.file_bytes,
            self.elapsed_ms,
        )
    }
}

/// 从已 mmap 的词库收集训练语料。**离线专用**：它会枚举每个拼音键。
///
/// 与 `build` 内部那条路径等价（同一份 ENTRIES 布局、同一套坐标），所以真实产物的
/// 训练结果可以凭 `build/zh-rime-ice.ridx` 单独复核，不必重跑 YAML。
/// 这里用的 `stream()` 每键借用 fst 内部缓冲（`fst-0.4.7/src/map.rs:713`），
/// 但枚举全部键本身就不是按键路径该干的事 —— [`ime_core::dict`] 模块头的禁令照旧生效。
pub fn collect(dict: &Dict) -> Result<OwnedCorpus, BuildFail> {
    let map = fst::Map::new(dict.section(SEC_PINYIN_FST))
        .map_err(|e| BuildFail::Fst(format!("拼音索引读不出: {e:?}")))?;
    let mut corpus = OwnedCorpus::default();
    let mut stream = map.stream();
    let mut key = [0u8; KEY_BYTES];
    while let Some((bytes, _)) = stream.next() {
        let Some(block) = dict.block_by_key(bytes) else {
            return Err(BuildFail::Record(
                "拼音索引指向的词条块不存在（词库损坏，先跑 ime-dict-tool verify）".to_string(),
            ));
        };
        let base = block.base();
        for (index, entry) in block.iter().enumerate() {
            let Ok(index) = u32::try_from(index) else {
                return Err(BuildFail::Record(format!(
                    "块 {base} 的序号超出 u32，词库异常"
                )));
            };
            let syls: Vec<u16> = (0..entry.syllable_count())
                .filter_map(|i| entry.syllable(i))
                .collect();
            if entry.syllable_count() != syls.len() {
                return Err(BuildFail::Record(format!(
                    "{} 的音节序列读不全",
                    entry.text
                )));
            }
            let Some(n) = encode_key(&syls, &mut key) else {
                return Err(BuildFail::Record(format!(
                    "{} 的音节序列编不出键",
                    entry.text
                )));
            };
            if bytes != &key[..n] {
                return Err(BuildFail::Record(format!(
                    "{} 的键与记录里的音节序列不一致（词库损坏）",
                    entry.text
                )));
            }
            corpus.push(bytes, entry.text.as_bytes(), entry.weight, base, index);
        }
    }
    Ok(corpus)
}

/// 坐标打包成 `u64`（`(base << 8) | index`）：排序与聚合都用它，
/// 最后再经 [`pair_key`] 编成 10 字节的 fst 键。
#[must_use = "打包结果需要被使用"]
fn pack(w: WordRef) -> u64 {
    (u64::from(w.base) << 8) | u64::from(w.index)
}

#[must_use = "解包结果需要被使用"]
fn unpack(v: u64) -> WordRef {
    WordRef {
        base: u32::try_from(v >> 8).unwrap_or(u32::MAX),
        index: (v & 0xFF) as u8,
    }
}

/// 字符边界：`ends[k]` = 第 `k` 个字符的起始字节，`ends[want]` = 文本长度。
///
/// 返回 `false` 表示**字符数 ≠ 音节数**（调用方必须整条跳过 —— 否则切分点会落在字符中间，
/// 切出半个 UTF-8 序列）。字符数超出上限、或文本不是合法 UTF-8 也都算不符。
fn char_ends(text: &[u8], want: usize, ends: &mut [u32; MAX_SYL_PER_ENTRY + 1]) -> bool {
    if want == 0 || want > MAX_SYL_PER_ENTRY {
        return false;
    }
    // 按字符切必须先有 `&str`；词库记录里的文本本来就是从 YAML 的 `&str` 写进来的，
    // 解析失败只可能是文件损坏 —— 整条跳过，不 panic。
    let Ok(s) = core::str::from_utf8(text) else {
        return false;
    };
    let mut count = 0usize;
    for (at, _) in s.char_indices() {
        if count == want {
            // 已经取满 want 个字符却还有剩余 ⇒ 字符数多了，切不开。
            return false;
        }
        ends[count] = at as u32;
        count += 1;
    }
    if count != want {
        return false;
    }
    ends[want] = text.len() as u32;
    true
}

/// 一个键下的词条槽位：文本 + 坐标 + 权重。
#[derive(Clone, Copy, Debug)]
struct Slot<'a> {
    text: &'a [u8],
    word: WordRef,
    weight: u32,
}

/// `(键, 文本)` 精确查坐标 + 权重。查不到 = 这一半不是词库里的词 = 这条切分不构成见证。
///
/// 两步：先按键查组（哈希，见 [`train`] 里建表的注释），再在组内按文本二分。
/// 组内平均只有 1.2 条（788,491 个键 / 937,467 条词条），所以第二步几乎免费。
///
/// **同文本有重复时取块内序号最小的那条**：清洗规则 C9 只并"排序后相邻"的
/// `(键, 文本)` 重复，而排序是 `(键 asc, 权重 desc, 文本 asc)` —— 权重不同的同键同文本
/// 词条并不相邻，所以词库里确实可能有两行一模一样的 `(键, 文本)`。序号小 = 权重大 =
/// 唯一可能被格子那 16 个槽位取到的那条，所以坐标必须取它；不取最小就会让训练用的坐标
/// 和运行时的坐标对不上，`.bgram` 变成随机查不中的表。
#[must_use = "查询结果需要被使用"]
fn find(
    by_key: &HashMap<&[u8], usize>,
    groups: &[(&[u8], usize)],
    slots: &[Slot<'_>],
    key: &[u8],
    text: &[u8],
) -> Option<(WordRef, u32)> {
    let g = *by_key.get(key)?;
    let start = groups[g].1;
    let end = groups.get(g + 1).map_or(slots.len(), |&(_, at)| at);
    let group = &slots[start..end];
    // `partition_point` 给的是**第一个** `text >= 目标` 的位置；组内按 (文本, 序号) 升序排过，
    // 那就是同文本里序号最小的槽位。`binary_search_by` 不行：同键值时它返回哪一个不限。
    let at = group.partition_point(|slot| slot.text < text);
    let slot = *group.get(at).filter(|slot| slot.text == text)?;
    Some((slot.word, slot.weight))
}

/// 训练：语料 → `.bgram` 字节 + 统计，量化上限用方案的 [`cap`]。
///
/// `dict_crc32` 必须是这份词库的 [`ime_core::dict::Header::body_crc32`]
/// （`build` 里就地算；[`collect`] 路径用 `dict.header().body_crc32`）。
pub fn train(pool: &[u8], rows: &[Row], dict_crc32: u32) -> Result<Trained, BuildFail> {
    train_with_cap(pool, rows, dict_crc32, cap())
}

/// 同上，但显式给量化上限。
///
/// **存在的理由只有一个**：`DEFAULT_BIGRAM_CAP` 该取多少是标定问题（和
/// `Score::boundary_cost` 一样要拿黄金集扫出来），而扫的时候不能改默认值 ——
/// 见 `ime-dict-tool/tests/golden.rs` 的 `bigram_cap_scan`。`build` 永远走 [`train`]，
/// 所以产物里不存在"当时用了哪个 cap"这种隐式状态。
pub fn train_with_cap(
    pool: &[u8],
    rows: &[Row],
    dict_crc32: u32,
    max_bonus: Cost,
) -> Result<Trained, BuildFail> {
    let started = Instant::now();
    let mut stats = Trained::default();

    // SUM：全部词条的权重和（信息增益的分母口径）。u64 + saturating：
    // 937,467 条 × u32 上限也远不到 u64 上限，夹住只是防脏输入。
    let mut sum = 0u64;
    for r in rows {
        sum = sum.saturating_add(u64::from(r.weight));
    }

    // 查找表：`(键, 文本) → 坐标 + 权重`。
    //
    // 两条喂入路径都保证 `rows` **按键升序且同键连续**（`build` 的 `kept` 排过序、
    // [`collect`] 按 fst 流的序走），所以这里不需要对 937,467 条做一次全量
    // (键,文本) 排序 —— 顺着扫一遍就能分组，只把组内按文本排（组平均 1.2 条）。
    // 顺序不对就直接报错，不静默给出一张查不到的表。
    let mut slots: Vec<Slot<'_>> = Vec::with_capacity(rows.len());
    let mut groups: Vec<(&[u8], usize)> = Vec::new();
    for r in rows {
        let key = r.key(pool);
        if key.is_empty() || key.len() % 2 != 0 {
            continue;
        }
        if r.index > u32::from(u8::MAX) {
            stats.beyond_index_cap += 1;
            continue;
        }
        match groups.last() {
            None => groups.push((key, slots.len())),
            Some((last, _)) => {
                if *last == key {
                    // 同一组，接着往下塞。
                } else if *last < key {
                    groups.push((key, slots.len()));
                } else {
                    return Err(BuildFail::Record(format!(
                        "训练语料的键没有升序（块 {base}）：分组查表建不出来",
                        base = r.base
                    )));
                }
            }
        }
        slots.push(Slot {
            text: r.text(pool),
            word: WordRef {
                base: r.base,
                index: r.index as u8,
            },
            weight: r.weight,
        });
    }
    let mut g = 0usize;
    while g < groups.len() {
        let start = groups[g].1;
        let end = groups.get(g + 1).map_or(slots.len(), |&(_, at)| at);
        // 组内按 (文本, 块内序号) 升序：文本给 `partition_point` 用，序号当平局裁判，
        // 保证"同文本重复时取权重最大（序号最小）的那条"（见 [`find`] 的说明）。
        slots[start..end].sort_unstable_by(|a, b| {
            a.text
                .cmp(b.text)
                .then_with(|| a.word.index.cmp(&b.word.index))
        });
        g += 1;
    }
    // 键 → 组号。每条见证的两半都要查一次，两路合计约 170 万次：二分要 ~20 次跨 19 MB 的
    // 随机探测，哈希一次就到（真实词库实测整段训练 6.2s → 4.7s，两条路的输出逐字节相同）。
    // 表的键是 `groups` 里的那些切片，不复制内容；表本身每键 8 字节槽 + 哈希开销。
    let by_key: HashMap<&[u8], usize> = groups
        .iter()
        .enumerate()
        .map(|(i, &(key, _start))| (key, i))
        .collect();

    // 枚举见证：每条 nsyl≥2 且字符数 == 音节数的词条，对每个切分点 k 查左右两半。
    let mut seen: Vec<(u64, u64, u64, u32)> = Vec::new();
    let mut ends = [0u32; MAX_SYL_PER_ENTRY + 1];
    for r in rows {
        let key = r.key(pool);
        if key.is_empty() || key.len() % 2 != 0 {
            stats.single_syllable += 1;
            continue;
        }
        let nsyl = key.len() / 2;
        if nsyl < 2 {
            stats.single_syllable += 1;
            continue;
        }
        let text = r.text(pool);
        if !char_ends(text, nsyl, &mut ends) {
            stats.char_mismatch += 1;
            continue;
        }
        // `ends[1..nsyl]` 就是所有合法切分点的字节偏移；下标 +1 还原成"前 k 个字符"。
        for (k, &cut) in ends[1..nsyl].iter().enumerate() {
            let k = k + 1;
            let (lkey, rkey) = key.split_at(k * 2);
            let (ltext, rtext) = text.split_at(cut as usize);
            let Some(left) = find(&by_key, &groups, &slots, lkey, ltext) else {
                continue;
            };
            let Some(right) = find(&by_key, &groups, &slots, rkey, rtext) else {
                continue;
            };
            seen.push((pack(left.0), pack(right.0), u64::from(r.weight), right.1));
            stats.witnesses += 1;
        }
    }

    // 聚合成 cnt(L,R)：`seen` 已按 (L,R) 升序，相邻即同对。
    seen.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut merged: Vec<(u64, u64, u64, u32)> = Vec::with_capacity(seen.len());
    for row in seen {
        match merged.last_mut() {
            // 同 (L,R)：软计数累加。saturating 防"同一个 pair 被几十万条词条见证"。
            Some(last) if last.0 == row.0 && last.1 == row.1 => {
                last.2 = last.2.saturating_add(row.2);
            }
            _ => merged.push(row),
        }
    }

    // 归一化成信息增益并量化。
    let cap = f64::from(max_bonus);
    let mut scored: Vec<(u64, u64, u32)> = Vec::with_capacity(merged.len());
    let mut i = 0usize;
    while i < merged.len() {
        let left = merged[i].0;
        let mut j = i;
        let mut total = 0u64;
        while j < merged.len() && merged[j].0 == left {
            total = total.saturating_add(merged[j].2);
            j += 1;
        }
        for m in &merged[i..j] {
            let p_cond = m.2 as f64 / total.max(1) as f64;
            let p_prior = (f64::from(m.3) + 1.0) / (sum as f64 + 1.0);
            let gain = (p_cond / p_prior).ln();
            let bonus = gain.clamp(0.0, cap);
            let quantized = (bonus * f64::from(QUANT_SCALE)).round();
            if quantized <= 0.0 {
                stats.zero_gain += 1;
                continue;
            }
            let quantized = u32::try_from(quantized as i64).unwrap_or(u32::MAX);
            scored.push((left, m.1, quantized));
        }
        i = j;
    }
    // scored 已按 (L,R) 升序 ⇒ 左词换档的次数就是左词数。
    stats.left_words = scored
        .iter()
        .scan(u64::MAX, |prev, row| {
            let fresh = *prev != row.0;
            *prev = row.0;
            Some(fresh)
        })
        .filter(|fresh| *fresh)
        .count();

    // 编成 fst 键。[`pair_key`] 是大端坐标，键的字典序 = (L,R) 的数值序，
    // 而 `scored` 已按 (L,R) 升序且同对已合并 ⇒ 严格递增、不重复。
    // 再排一次是便宜的保险；真正的兜底是 [`build_fst`] —— 键序不对它当场报错。
    let mut keyed: Vec<([u8; KEY_LEN], usize)> = Vec::with_capacity(scored.len());
    for (l, r, quantized) in &scored {
        let mut key = [0u8; KEY_LEN];
        pair_key(unpack(*l), unpack(*r), &mut key);
        let Ok(value) = usize::try_from(*quantized) else {
            return Err(BuildFail::Record(format!(
                "量化增益 {quantized} 超出 usize，训练数值异常"
            )));
        };
        keyed.push((key, value));
    }
    keyed.sort_unstable_by_key(|(key, _)| *key);

    stats.pairs = keyed.len();
    stats.elapsed_ms = started.elapsed().as_millis();
    if keyed.is_empty() {
        // 一个 pair 都没训出来（语料太小或全是单音节）：不产出没法查的文件。
        return Ok(stats);
    }
    let body = build_fst(keyed.iter().map(|(k, v)| (k.as_slice(), *v)))?;
    let header = BigramHeader {
        format_version: FORMAT_VERSION,
        pair_count: keyed.len() as u64,
        dict_crc32,
        body_crc32: crc32(&body),
        header_crc32: 0,
    };
    let mut bytes = vec![0u8; HEADER_LEN];
    header.write(&mut bytes);
    bytes.extend_from_slice(&body);
    stats.file_bytes = bytes.len();
    stats.bytes = bytes;
    Ok(stats)
}
