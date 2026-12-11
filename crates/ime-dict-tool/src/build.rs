//! YAML 词库 → `RIDX` v1 二进制（格式定义在 [`ime_core::dict`]）。
//!
//! 流程（对应 `docs/phase-2.md` §3）：
//!
//! 1. 逐文件读入并解析 YAML 头部；
//! 2. 逐行按清洗规则 C1–C10 归一化，生成 `Rec`（音节 id 串 + 文本 + 权重 + 来源）；
//! 3. 按 (键 asc, 权重 desc, 文本 asc) 排序 —— 一次排序同时得到「按键分组」「组内降序」
//!    和「相邻重复」，重复的 (键, 文本) 直接去掉；
//! 4. 布局：词条块区 → 拼音 fst → 单字索引 → 简拼引用区 → 简拼 fst；
//! 5. 写 header + 各段（8 字节对齐），算 body CRC32。
//!
//! 分配只发生在构建期；运行期是 mmap + 精确查找。

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use ime_core::dict::{
    crc32, push_entry, Section, FLAG_HAS_INITIALS, FLAG_NO_EXPLICIT_WEIGHT, FLAG_SINGLE_CHAR,
    FORMAT_VERSION, HEADER_LEN, MAX_ENTRY_TEXT_BYTES, MAX_SYL_PER_ENTRY, SECTION_COUNT,
    SEC_CHAR_INDEX, SEC_ENTRIES, SEC_INITIALS_FST, SEC_INITIALS_REFS, SEC_PINYIN_FST,
    SEC_SYLLABLES, SYLLABLE_RECORD_BYTES,
};
use ime_core::syllable::{first_letter, id_of, normalize, SylId, ALL, COUNT, MAX_BYTES};

use crate::bigram::{train, Row, Trained};
use crate::parse::{DictSource, RawLine, Skip};

/// 排序/布局期的一条词条。偏移都指向记录池 `pool`。
#[derive(Clone, Copy, Debug)]
struct Rec {
    entry_off: u32,
    entry_len: u32,
    key_off: u32,
    key_len: u16,
    text_off: u32,
    text_len: u16,
    weight: u32,
    /// 单字的 Unicode 码点；非单字为 0。
    cp: u32,
}

/// 简拼引用候选。
#[derive(Clone, Copy, Debug)]
struct Ini {
    letters: [u8; 8],
    len: u8,
    weight: u32,
    entry_off: u32,
}

/// 丢弃/降级原因，编号与 `docs/phase-2.md` 的清洗规则一一对应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Discard {
    /// C1：整本没有拼音列（tencent.dict.yaml 的 981,543 条）。
    SourceHasNoPinyin,
    /// C2：正文行没有 TAB，只有词。
    MissingPinyinColumn,
    /// C3：拼音列为空串。
    EmptyPinyin,
    /// C4：拼音含音节表切分不出的音节。
    UnknownSyllable,
    /// C5：音节数超过 [`MAX_SYL_PER_ENTRY`](ime_core::dict::MAX_SYL_PER_ENTRY)。
    TooManySyllables,
    /// C6：词语文本为空或超过 96 字节。
    BadText,
    /// C7：权重列不是非负整数。
    BadWeight,
    /// C8：缺权重，按 0 收录并打 `FLAG_NO_EXPLICIT_WEIGHT`（**不丢词条**）。
    WeightDefaulted,
    /// C9：(拼音, 词) 完全重复，保留权重最大的一条。
    DuplicateMerged,
    /// C10：简拼键的引用数超过 64，超出部分不进简拼索引。
    InitialsTrimmed,
}

impl fmt::Display for Discard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::SourceHasNoPinyin => "C1 整本无拼音列（tencent）",
            Self::MissingPinyinColumn => "C2 行内缺拼音列",
            Self::EmptyPinyin => "C3 拼音列为空",
            Self::UnknownSyllable => "C4 拼音不在音节表",
            Self::TooManySyllables => "C5 音节数超限",
            Self::BadText => "C6 文本为空或超长",
            Self::BadWeight => "C7 权重非法",
            Self::WeightDefaulted => "C8 缺权重按 0 收录（未丢弃）",
            Self::DuplicateMerged => "C9 重复条目已合并",
            Self::InitialsTrimmed => "C10 简拼索引裁剪",
        };
        write!(f, "{s}")
    }
}

/// 单个源文件的计数。
#[derive(Debug, Clone, Default)]
pub struct FileStat {
    /// 文件名。
    pub file: String,
    /// YAML `name`。
    pub name: String,
    /// YAML `version`。
    pub version: String,
    /// 正文里非空非注释的行数。
    pub body_lines: usize,
    /// 进入最终文件的条数。
    pub kept: usize,
    /// 缺权重条数（C8）。
    pub weight_defaulted: usize,
    /// 有第 4 列及以后、内容被忽略的行数。
    pub extra_columns: usize,
}

/// 构建产物 + 统计报告。
pub struct Built {
    /// 完整文件字节。
    pub bytes: Vec<u8>,
    /// 每个源文件的计数。
    pub files: Vec<FileStat>,
    /// 按原因分类的计数。
    pub discarded: BTreeMap<Discard, usize>,
    /// 空行 + 注释行总数。
    pub skipped_lines: usize,
    /// 最终词条数。
    pub entries: usize,
    /// 唯一拼音键数。
    pub keys: usize,
    /// 简拼键数。
    pub initial_keys: usize,
    /// 单字 (字, 读音) 对数。
    pub char_pairs: usize,
    /// 各段 {offset,len}。
    pub sections: [Section; SECTION_COUNT],
    /// 构建耗时（毫秒）。
    pub elapsed_ms: u128,
    /// 文件总字节数。
    pub file_bytes: usize,
    /// 同一次遍历顺手训出来的 bigram（`.bgram` 完整字节 + 统计）。
    ///
    /// 训练必须在 build 期做：只有这里能同时拿到词条的**最终坐标** `(块偏移, 块内序号)`，
    /// 而坐标就是 `.bgram` 的键。词库落盘之后再算就得反推布局。
    /// `pairs == 0` 时 `bytes` 为空，调用方跳过落盘（合成小词库会走到这一支）。
    pub bigram: Trained,
}

impl Built {
    /// 段名，供报告与 `header` 子命令用。
    #[must_use = "结果需要被使用"]
    pub fn section_name(id: usize) -> &'static str {
        match id {
            SEC_SYLLABLES => "音节表",
            SEC_PINYIN_FST => "拼音 fst",
            SEC_INITIALS_FST => "简拼 fst",
            SEC_ENTRIES => "词条块区",
            SEC_CHAR_INDEX => "单字索引",
            SEC_INITIALS_REFS => "简拼引用",
            _ => "未知段",
        }
    }
}

/// 构建失败。
#[derive(Debug)]
pub enum BuildFail {
    /// 词库文件解析失败。
    Parse(String),
    /// 词条记录非法。
    Record(String),
    /// fst 构建失败。
    Fst(String),
    /// 来源标记放不进 header 的定长字段。
    SourceTag(String),
    /// 读写失败。
    Io(String),
}

impl fmt::Display for BuildFail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(e) => write!(f, "词库解析失败: {e}"),
            Self::Record(e) => write!(f, "词条记录非法: {e}"),
            Self::Fst(e) => write!(f, "索引构建失败: {e}"),
            Self::SourceTag(e) => write!(f, "来源标记非法: {e}"),
            Self::Io(e) => write!(f, "IO 失败: {e}"),
        }
    }
}

impl std::error::Error for BuildFail {}

impl From<crate::parse::ParseError> for BuildFail {
    fn from(e: crate::parse::ParseError) -> Self {
        Self::Parse(e.to_string())
    }
}

impl From<ime_core::dict::DictError> for BuildFail {
    fn from(e: ime_core::dict::DictError) -> Self {
        Self::Parse(e.to_string())
    }
}

/// 源文件 `name` → 写进每条记录的 `source` 字节。
fn source_no(head_name: &str, file_name: &str) -> u8 {
    let key = if head_name.is_empty() {
        file_name.trim_end_matches(".dict.yaml")
    } else {
        head_name
    };
    match key {
        "base" => 0,
        "ext" => 1,
        "41448" => 2,
        "8105" => 3,
        "others" => 4,
        "tencent" => 5,
        _ => 6,
    }
}

fn add(m: &mut BTreeMap<Discard, usize>, k: Discard, n: usize) {
    if n > 0 {
        *m.entry(k).or_default() += n;
    }
}

/// 拼音串 → 音节 id 序列。
fn to_syllables(pinyin: &str) -> Result<Vec<SylId>, Discard> {
    let mut out = Vec::new();
    let mut buf = [0u8; MAX_BYTES];
    for token in pinyin.split_whitespace() {
        let Some(n) = normalize(token, &mut buf) else {
            return Err(Discard::UnknownSyllable);
        };
        let Ok(norm) = core::str::from_utf8(&buf[..n]) else {
            return Err(Discard::UnknownSyllable);
        };
        let Some(id) = id_of(norm) else {
            return Err(Discard::UnknownSyllable);
        };
        out.push(id);
    }
    if out.is_empty() {
        return Err(Discard::EmptyPinyin);
    }
    if out.len() > MAX_SYL_PER_ENTRY {
        return Err(Discard::TooManySyllables);
    }
    Ok(out)
}

/// 解析一行并追加到池里；返回 `Some(原因)` 表示未收录。
#[allow(clippy::too_many_arguments)]
fn ingest(
    raw: &RawLine<'_>,
    source: u8,
    pool: &mut Vec<u8>,
    recs: &mut Vec<Rec>,
    stat: &mut FileStat,
    discarded: &mut BTreeMap<Discard, usize>,
) -> Option<Discard> {
    let text = raw.text.trim();
    if text.is_empty() || text.len() > MAX_ENTRY_TEXT_BYTES {
        return Some(Discard::BadText);
    }
    if raw.pinyin.trim().is_empty() {
        return Some(Discard::EmptyPinyin);
    }
    let syls = match to_syllables(raw.pinyin) {
        Ok(s) => s,
        Err(d) => return Some(d),
    };
    let mut flags = 0u8;
    let weight = match raw.weight {
        Some(w) => match w.trim().parse::<u32>() {
            Ok(v) => v,
            Err(_) => return Some(Discard::BadWeight),
        },
        None => {
            flags |= FLAG_NO_EXPLICIT_WEIGHT;
            stat.weight_defaulted += 1;
            add(discarded, Discard::WeightDefaulted, 1);
            0
        }
    };
    let mut it = text.chars();
    let cp = match (it.next(), it.next()) {
        (Some(c), None) => c as u32,
        _ => 0,
    };
    if cp != 0 {
        flags |= FLAG_SINGLE_CHAR;
    }
    let entry_off = pool.len();
    if push_entry(pool, text.as_bytes(), &syls, weight, flags, source).is_err() {
        pool.truncate(entry_off);
        return Some(Discard::BadText);
    }
    let entry_len = pool.len() - entry_off;
    // 记录布局：len | text | nsyl | 音节 id…| weight | flags | source
    // 所以键（音节 id 串）的起点要跳过 text 之后的 nsyl 那一字节。
    recs.push(Rec {
        entry_off: entry_off as u32,
        entry_len: entry_len as u32,
        key_off: (entry_off + 2 + text.len()) as u32,
        key_len: (syls.len() * 2) as u16,
        text_off: (entry_off + 1) as u32,
        text_len: text.len() as u16,
        weight,
        cp,
    });
    stat.kept += 1;
    None
}

/// 读入多个源文件并生成完整二进制词库。
pub fn build(paths: &[PathBuf], source_tag: &str) -> Result<Built, BuildFail> {
    let mut sources = Vec::with_capacity(paths.len());
    for path in paths {
        sources.push(DictSource::load(path)?);
    }
    assemble(sources, source_tag)
}

/// 从已解析的源文件生成词库。
///
/// `name: tencent` 的源整本按 C1 丢弃（它只有词 + 权重、没有拼音列）。
pub fn assemble(sources: Vec<DictSource>, source_tag: &str) -> Result<Built, BuildFail> {
    if source_tag.len() > ime_core::dict::SOURCE_BYTES {
        return Err(BuildFail::SourceTag(format!(
            "要 {} 字节，header 只留了 {} 字节；用 --tag 给个更短的标记",
            source_tag.len(),
            ime_core::dict::SOURCE_BYTES
        )));
    }
    let started = Instant::now();
    let mut pool: Vec<u8> = Vec::new();
    let mut recs: Vec<Rec> = Vec::new();
    let mut files = Vec::new();
    let mut discarded: BTreeMap<Discard, usize> = BTreeMap::new();
    let mut skipped_lines = 0usize;

    for src in &sources {
        let no = source_no(&src.head.name, &src.file_name);
        let mut stat = FileStat {
            file: src.file_name.clone(),
            name: src.head.name.clone(),
            version: src.head.version.clone(),
            ..FileStat::default()
        };
        for line in src.lines() {
            let raw = match line {
                Ok(r) => r,
                Err(Skip::Blank | Skip::Comment) => {
                    skipped_lines += 1;
                    continue;
                }
                Err(Skip::NoPinyin) => {
                    stat.body_lines += 1;
                    add(&mut discarded, Discard::MissingPinyinColumn, 1);
                    continue;
                }
            };
            stat.body_lines += 1;
            if raw.has_extra_columns {
                stat.extra_columns += 1;
            }
            if no == 5 {
                add(&mut discarded, Discard::SourceHasNoPinyin, 1);
                continue;
            }
            if let Some(reason) = ingest(&raw, no, &mut pool, &mut recs, &mut stat, &mut discarded)
            {
                add(&mut discarded, reason, 1);
            }
        }
        files.push(stat);
    }

    recs.sort_unstable_by(|a, b| {
        let ka = range(&pool, a.key_off, u32::from(a.key_len));
        let kb = range(&pool, b.key_off, u32::from(b.key_len));
        ka.cmp(kb).then(b.weight.cmp(&a.weight)).then_with(|| {
            range(&pool, a.text_off, u32::from(a.text_len)).cmp(range(
                &pool,
                b.text_off,
                u32::from(b.text_len),
            ))
        })
    });

    // C9：相邻同 (键, 文本) 只留第一条（权重最大）。
    let mut kept: Vec<Rec> = Vec::with_capacity(recs.len());
    let mut dups = 0usize;
    for r in recs {
        let same = kept.last().is_some_and(|p| {
            p.key_len == r.key_len
                && p.text_len == r.text_len
                && range(&pool, p.key_off, u32::from(p.key_len))
                    == range(&pool, r.key_off, u32::from(r.key_len))
                && range(&pool, p.text_off, u32::from(p.text_len))
                    == range(&pool, r.text_off, u32::from(r.text_len))
        });
        if same {
            dups += 1;
        } else {
            kept.push(r);
        }
    }
    add(&mut discarded, Discard::DuplicateMerged, dups);

    layout(
        &kept,
        &pool,
        source_tag,
        started,
        discarded,
        skipped_lines,
        files,
    )
}

fn range(pool: &[u8], off: u32, len: u32) -> &[u8] {
    &pool[off as usize..(off + len) as usize]
}

fn layout(
    kept: &[Rec],
    pool: &[u8],
    source_tag: &str,
    started: Instant,
    mut discarded: BTreeMap<Discard, usize>,
    skipped_lines: usize,
    files: Vec<FileStat>,
) -> Result<Built, BuildFail> {
    // ---- 词条块区 ----
    let mut entries: Vec<u8> = Vec::with_capacity(pool.len() + kept.len() * 2);
    let mut blocks: Vec<(u32, u16, usize)> = Vec::new();
    let mut char_rows: Vec<(u32, u32, u32)> = Vec::new();
    let mut ini_rows: Vec<Ini> = Vec::new();
    // 与 `kept` **同序**的词条坐标表：写第 n 条记录时把它的 `(base, 块内序号)` 记下来，
    // bigram 训练要用最终坐标当键（见 `Built::bigram`）。分组循环天然是"按 kept 顺序"走的，
    // 所以直接 push 就能对齐，末尾有长度自检。
    let mut coords: Vec<Row> = Vec::with_capacity(kept.len());

    let mut i = 0usize;
    while i < kept.len() {
        let start = i;
        let (key_off, key_len) = (kept[i].key_off, kept[i].key_len);
        let head_key = range(pool, key_off, u32::from(key_len));
        // 按**键字节**分组：同一个音节的每条记录都把键存在自己记录里，偏移各不相同，
        // 比偏移会把每条记录当成独立的一块，导致拼音 fst 里出现重复键。
        while i < kept.len() && range(pool, kept[i].key_off, u32::from(kept[i].key_len)) == head_key
        {
            i += 1;
        }
        let group = &kept[start..i];
        if group.len() > u16::MAX as usize {
            return Err(BuildFail::Record(format!(
                "单个拼音键有 {} 条，超过块头 u16 上限",
                group.len()
            )));
        }
        let block_offset = entries.len();
        let Ok(block_base) = u32::try_from(block_offset) else {
            return Err(BuildFail::Record(format!(
                "词条区到了 {} 字节，超出块偏移的 u32 上限",
                block_offset
            )));
        };
        entries.extend_from_slice(&(group.len() as u16).to_le_bytes());
        for (pos, r) in group.iter().enumerate() {
            let off = entries.len();
            entries.extend_from_slice(range(pool, r.entry_off, r.entry_len));
            coords.push(Row {
                key_off: r.key_off,
                key_len: r.key_len,
                text_off: r.text_off,
                text_len: r.text_len,
                weight: r.weight,
                base: block_base,
                index: pos as u32,
            });
            if r.cp != 0 {
                char_rows.push((r.cp, r.weight, off as u32));
            }
            if let Some(row) = initials_of(pool, r) {
                ini_rows.push(Ini {
                    entry_off: off as u32,
                    ..row
                });
            }
        }
        blocks.push((key_off, key_len, block_offset));
    }
    if coords.len() != kept.len() {
        return Err(BuildFail::Record(format!(
            "坐标表 {} 条与词条 {} 条不齐，训练结果不可信",
            coords.len(),
            kept.len()
        )));
    }

    // ---- 简拼引用区 ----
    ini_rows.sort_unstable_by(|a, b| {
        let la = &a.letters[..a.len as usize];
        let lb = &b.letters[..b.len as usize];
        la.cmp(lb).then(b.weight.cmp(&a.weight))
    });
    let mut refs: Vec<u8> = Vec::new();
    let mut ini_keys: Vec<(Vec<u8>, usize)> = Vec::new();
    let mut j = 0usize;
    while j < ini_rows.len() {
        let start = j;
        let head = &ini_rows[j];
        while j < ini_rows.len()
            && ini_rows[j].letters[..ini_rows[j].len as usize] == head.letters[..head.len as usize]
        {
            j += 1;
        }
        let group = &ini_rows[start..j];
        let take = group.len().min(ime_core::dict::MAX_INITIALS_PER_KEY);
        add(&mut discarded, Discard::InitialsTrimmed, group.len() - take);
        let offset = refs.len();
        refs.extend_from_slice(&(take as u16).to_le_bytes());
        for r in &group[..take] {
            refs.extend_from_slice(&r.entry_off.to_le_bytes());
        }
        ini_keys.push((head.letters[..head.len as usize].to_vec(), offset));
    }

    let pinyin_fst = build_fst(
        blocks
            .iter()
            .map(|(off, len, base)| (range(pool, *off, u32::from(*len)), *base)),
    )?;
    let initials_fst = if ini_keys.is_empty() {
        Vec::new()
    } else {
        build_fst(ini_keys.iter().map(|(k, base)| (k.as_slice(), *base)))?
    };

    // ---- 音节表段 ----
    let mut syllables = vec![0u8; COUNT * SYLLABLE_RECORD_BYTES];
    for (idx, s) in ALL.iter().enumerate() {
        let at = idx * SYLLABLE_RECORD_BYTES;
        syllables[at] = s.len() as u8;
        syllables[at + 1..at + 1 + s.len()].copy_from_slice(s.as_bytes());
    }

    // ---- 单字索引段 ----
    char_rows.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut char_index = Vec::with_capacity(char_rows.len() * 8);
    for (cp, _, off) in &char_rows {
        char_index.extend_from_slice(&cp.to_le_bytes());
        char_index.extend_from_slice(&off.to_le_bytes());
    }

    // ---- 拼文件：先留 header 位，再依次写段 ----
    let mut body: Vec<u8> = vec![0u8; HEADER_LEN];
    let mut sections = [Section::default(); SECTION_COUNT];
    sections[SEC_SYLLABLES] = write_section(&mut body, &syllables);
    sections[SEC_PINYIN_FST] = write_section(&mut body, &pinyin_fst);
    sections[SEC_INITIALS_FST] = write_section(&mut body, &initials_fst);
    sections[SEC_ENTRIES] = write_section(&mut body, &entries);
    sections[SEC_CHAR_INDEX] = write_section(&mut body, &char_index);
    sections[SEC_INITIALS_REFS] = write_section(&mut body, &refs);

    let mut source = [0u8; ime_core::dict::SOURCE_BYTES];
    source[..source_tag.len()].copy_from_slice(source_tag.as_bytes());
    let body_crc = crc32(&body[HEADER_LEN..]);
    let header = ime_core::dict::Header {
        format_version: FORMAT_VERSION,
        flags: if initials_fst.is_empty() {
            0
        } else {
            FLAG_HAS_INITIALS
        },
        syllable_count: COUNT as u32,
        entry_count: kept.len() as u32,
        key_count: blocks.len() as u32,
        initial_key_count: ini_keys.len() as u32,
        char_pair_count: char_rows.len() as u32,
        generated_at_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        source,
        body_crc32: body_crc,
        sections,
    };
    let mut file = Vec::with_capacity(body.len());
    header.write(&mut file);
    file.extend_from_slice(&body[HEADER_LEN..]);

    // bigram：拿**同一批**坐标与同一个 body CRC 训练，运行期才能对上号。
    let bigram = train(pool, &coords, body_crc)?;

    Ok(Built {
        file_bytes: file.len(),
        bytes: file,
        files,
        discarded,
        skipped_lines,
        entries: kept.len(),
        keys: blocks.len(),
        initial_keys: ini_keys.len(),
        char_pairs: char_rows.len(),
        sections,
        elapsed_ms: started.elapsed().as_millis(),
        bigram,
    })
}

fn write_section(out: &mut Vec<u8>, data: &[u8]) -> Section {
    while out.len() % 8 != 0 {
        out.push(0);
    }
    let offset = out.len();
    out.extend_from_slice(data);
    Section {
        offset: offset as u64,
        len: data.len() as u64,
    }
}

/// 一条记录的简拼键（首字母序列：单字 1 个字母、多字词 2..=8 个、总长 ≤8）。
///
/// 1 字母键不会进格子（`lattice` 侧显式跳过），只供引擎的单字母候选补池：
/// 输入 `d` 时按它列出所有 d 开头的高频单字（rime 的单字母习惯）。
fn initials_of(pool: &[u8], r: &Rec) -> Option<Ini> {
    let key = range(pool, r.key_off, u32::from(r.key_len));
    let n = key.len() / 2;
    if !(1..=8).contains(&n) {
        return None;
    }
    let mut letters = [0u8; 8];
    for i in 0..n {
        let id = u16::from_be_bytes([key[i * 2], key[i * 2 + 1]]);
        let c = first_letter(id)?;
        if !c.is_ascii_lowercase() {
            return None;
        }
        letters[i] = c;
    }
    Some(Ini {
        letters,
        len: n as u8,
        weight: r.weight,
        entry_off: 0,
    })
}

/// 有序唯一键 → `fst::Map` 字节。
///
/// 对键的要求（**严格递增且不重复**）由 fst 自己把关：不满足就返回 `Err`，不静默丢。
/// bigram 训练器共用这一条，所以两种索引的失败口径一致。
pub(crate) fn build_fst<I, K>(pairs: I) -> Result<Vec<u8>, BuildFail>
where
    I: Iterator<Item = (K, usize)>,
    K: AsRef<[u8]>,
{
    let mut b = fst::MapBuilder::memory();
    for (k, v) in pairs {
        let kb = k.as_ref();
        b.insert(kb, v as u64)
            .map_err(|e| BuildFail::Fst(format!("{e:?} 键={kb:?} 值={v}")))?;
    }
    Ok(b.into_map().into_fst().as_bytes().to_vec())
}

/// 离线全量校验：CRC + 音节表 + 逐条记录扫描 + 计数一致。
pub fn verify(bytes: &[u8]) -> Result<String, BuildFail> {
    let header = ime_core::dict::Header::parse(bytes)?;
    let crc = crc32(&bytes[HEADER_LEN..]);
    if crc != header.body_crc32 {
        return Err(BuildFail::Parse(format!(
            "body CRC 不符：header={:08x} 实算={:08x}",
            header.body_crc32, crc
        )));
    }
    let sec = |id: usize| -> &[u8] {
        let s = header.sections[id];
        &bytes[s.offset as usize..(s.offset + s.len) as usize]
    };
    let syl = sec(SEC_SYLLABLES);
    for (idx, s) in ALL.iter().enumerate() {
        let at = idx * SYLLABLE_RECORD_BYTES;
        let len = usize::from(syl[at]);
        // 损坏文件可能写出超过单条容量的长度，先夹住再切片，避免 verify 自身 panic
        if len > MAX_BYTES {
            return Err(BuildFail::Record(format!(
                "音节表第 {idx} 条长度 {len} 超过单条上限 {MAX_BYTES}"
            )));
        }
        let got = core::str::from_utf8(&syl[at + 1..at + 1 + len])
            .map_err(|e| BuildFail::Record(format!("音节表第 {idx} 条非 UTF-8: {e}")))?;
        if got != *s {
            return Err(BuildFail::Record(format!(
                "音节表第 {idx} 条不符：文件 {got} 代码 {s}"
            )));
        }
    }
    let ent = sec(SEC_ENTRIES);
    let mut scanned = 0usize;
    let mut at = 0usize;
    while at < ent.len() {
        let two = need(ent, at, 2)?;
        let count = u16::from_le_bytes([two[0], two[1]]);
        at += 2;
        for _ in 0..count {
            let len = usize::from(need(ent, at, 1)?[0]);
            let nsyl_at = at + 1 + len;
            let nsyl = usize::from(need(ent, nsyl_at, 1)?[0]);
            let end = nsyl_at + 1 + nsyl * 2 + 6;
            if end > ent.len() {
                return Err(BuildFail::Record(format!(
                    "第 {scanned} 条记录越过段尾（{end} > {}）",
                    ent.len()
                )));
            }
            at = end;
            scanned += 1;
        }
    }
    if scanned != header.entry_count as usize {
        return Err(BuildFail::Record(format!(
            "词条数不符：扫到 {scanned} 条，header 记 {}",
            header.entry_count
        )));
    }
    Ok(format!(
        "校验通过：{} 条词条、{} 个拼音键、{} 个简拼键、{} 个单字读音对，body CRC {:08x}",
        header.entry_count,
        header.key_count,
        header.initial_key_count,
        header.char_pair_count,
        header.body_crc32
    ))
}

fn need(buf: &[u8], at: usize, n: usize) -> Result<&[u8], BuildFail> {
    buf.get(at..at + n).ok_or_else(|| {
        BuildFail::Record(format!(
            "偏移 {at} 处需要 {n} 字节，但只剩 {}，词库被截断",
            buf.len().saturating_sub(at)
        ))
    })
}

/// 落盘：先写同名 `.tmp` 再 rename，避免留下半个产物。
///
/// 临时名用「原文件名 + `.tmp`」而不是写死 `.ridx.tmp` —— `build` 现在要落两个产物
/// （`.ridx` 与 `.bgram`），两者不能共用同一个临时名。
pub fn write_out(path: &Path, bytes: &[u8]) -> Result<(), BuildFail> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| BuildFail::Io(e.to_string()))?;
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes).map_err(|e| BuildFail::Io(e.to_string()))?;
    std::fs::rename(&tmp, path).map_err(|e| BuildFail::Io(e.to_string()))?;
    Ok(())
}
