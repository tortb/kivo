//! 二进制词库格式（`RIDX` v1）与**运行时只读加载器**。
//!
//! 设计说明见 `docs/phase-2.md` §2。要点：
//!
//! * 运行时**不解析 YAML**，只 mmap 本格式（总 Spec 阶段 2 禁止项）。
//! * 查询只暴露**精确键查找**（`fst::Map::get`，返回 `Option<u64>`，签名上不需要分配）。
//!   不用 fst 的 `stream`/`into_strs`：后者文档明写每个键新建一次分配，前者是否分配未经实测，
//!   在没有实测支撑前不把零分配赌在它身上（`docs/phase-2.md` §7.4）。
//!   「输入串 → 音节序列」的枚举是阶段 3 切分的职责。
//! * 全部整数按**小端**读取，一律经 `from_le_bytes`，不构造未对齐引用；
//!   本模块自身不含 `unsafe`，mmap 的 unsafe 收在 [`crate::mmap`] 这一个模块里。
//!
//! # 布局
//!
//! ```text
//! 0x000 header（256 字节定长，含 6 个段的 {offset,len}）
//! 0x100 各段数据（8 字节对齐）
//! ```

use std::fmt;
use std::io;
use std::path::Path;

use crate::syllable::SylId;

/// 魔数，字节序为 `R I D X`。
pub const MAGIC: u32 = 0x5844_4952;
/// 本模块实现的文件格式版本。
pub const FORMAT_VERSION: u32 = 1;
/// 文件头定长字节数。
///
/// 实际用到 0xFC（末尾的 `body_crc32` 在 0xF8..0xFC、保留位 0xFC..0x100），
/// 取 256 对齐到 2 的幂，未用到的区间必须为 0，以便将来加字段时不破坏旧 reader。
pub const HEADER_LEN: usize = 256;
/// 段表长度。
pub const SECTION_COUNT: usize = 6;
/// header 内来源标记字段的字节数。
///
/// 段表（[`SECTION_COUNT`] × 16 字节）紧跟其后，且 `body_crc32` 固定在 0xF8，
/// 所以上限是 0xF8 - 96 - 0x28 = 112 字节。
pub const SOURCE_BYTES: usize = 112;
/// header 内来源标记字段的起始偏移。
const SOURCE_AT: usize = 0x28;
/// header 内段表的起始偏移。
const SECTIONS_AT: usize = 0x98;

/// 段：音节表。
pub const SEC_SYLLABLES: usize = 0;
/// 段：拼音 fst。
pub const SEC_PINYIN_FST: usize = 1;
/// 段：简拼 fst（值是第 [`SEC_INITIALS_REFS`] 段内的引用块偏移）。
pub const SEC_INITIALS_FST: usize = 2;
/// 段：词条块区。
pub const SEC_ENTRIES: usize = 3;
/// 段：单字索引。
pub const SEC_CHAR_INDEX: usize = 4;
/// 段：简拼引用区（`u32` 词条偏移序列，块头是 `u16` 引用数）。
pub const SEC_INITIALS_REFS: usize = 5;

/// header flags：存在简拼索引段。
pub const FLAG_HAS_INITIALS: u32 = 1;
/// entry flags：该词条在源文件中没有显式权重。
pub const FLAG_NO_EXPLICIT_WEIGHT: u8 = 1;
/// entry flags：该词条是单字。
pub const FLAG_SINGLE_CHAR: u8 = 2;

/// 一条词条最多多少个音节（20 音节整句的红线留了余量）。
pub const MAX_SYL_PER_ENTRY: usize = 32;
/// 词语文本字节上限，与 [`crate::candidate::MAX_CANDIDATE_BYTES`](crate::candidate::MAX_CANDIDATE_BYTES) 对齐。
pub const MAX_ENTRY_TEXT_BYTES: usize = 96;
/// 键缓冲字节数（每个音节 id 占 2 字节，大端以保证字节序 = id 序）。
pub const KEY_BYTES: usize = MAX_SYL_PER_ENTRY * 2;
/// 音节表记录定长：1 字节长度 + 7 字节内容。
pub const SYLLABLE_RECORD_BYTES: usize = 8;
/// 单字索引记录定长：码点 u32 + 词条偏移 u32。
pub const CHAR_RECORD_BYTES: usize = 8;

/// 键编码：音节 id 序列 → 大端字节串，返回长度。
///
/// 音节数超上限、或 id 不在 `[0, syl_count)` 内时返回 `None`。
#[must_use = "编码结果需要被使用"]
pub fn encode_key(syls: &[SylId], out: &mut [u8; KEY_BYTES]) -> Option<usize> {
    if syls.is_empty() || syls.len() > MAX_SYL_PER_ENTRY {
        return None;
    }
    for (i, s) in syls.iter().enumerate() {
        out[i * 2] = (s >> 8) as u8;
        out[i * 2 + 1] = *s as u8;
    }
    Some(syls.len() * 2)
}

/// CRC32（IEEE 802.3 多项式，无新依赖）。仅离线 `verify` 使用。
#[must_use = "校验和需要被写入或比对"]
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// 一段数据的位置。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Section {
    /// 相对文件起点的偏移。
    pub offset: u64,
    /// 字节长度。
    pub len: u64,
}

/// 文件头。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    /// 文件格式版本。
    pub format_version: u32,
    /// 见 `FLAG_*`。
    pub flags: u32,
    /// 音节表条数，必须等于 [`crate::syllable::COUNT`](crate::syllable::COUNT)。
    pub syllable_count: u32,
    /// 词条记录总数。
    pub entry_count: u32,
    /// 拼音键（词条块）数。
    pub key_count: u32,
    /// 简拼键数。
    pub initial_key_count: u32,
    /// 单字 (字, 读音) 对数。
    pub char_pair_count: u32,
    /// 构建时刻（Unix 秒）。
    pub generated_at_unix: u64,
    /// 来源标记，例 `rime-ice base=2026-09-20,…`。构建时超过 [`SOURCE_BYTES`] 会报错，不静默截断。
    pub source: [u8; SOURCE_BYTES],
    /// 覆盖 header 之后全部字节的 CRC32。
    pub body_crc32: u32,
    /// 段表。
    pub sections: [Section; SECTION_COUNT],
}

impl Default for Header {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            flags: 0,
            syllable_count: 0,
            entry_count: 0,
            key_count: 0,
            initial_key_count: 0,
            char_pair_count: 0,
            generated_at_unix: 0,
            source: [0; SOURCE_BYTES],
            body_crc32: 0,
            sections: [Section::default(); SECTION_COUNT],
        }
    }
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes([
        b[at],
        b[at + 1],
        b[at + 2],
        b[at + 3],
        b[at + 4],
        b[at + 5],
        b[at + 6],
        b[at + 7],
    ])
}

/// 加载或格式错误。
#[derive(Debug)]
pub enum DictError {
    /// 文件读写失败。
    Io(io::Error),
    /// 魔数不符。
    BadMagic,
    /// 格式版本不支持。
    UnsupportedVersion {
        /// 文件中读到的版本。
        found: u32,
    },
    /// 文件比 header 还短。
    TooShort {
        /// 实际字节数。
        len: usize,
    },
    /// 段越界（文件被截断或写坏）。
    SectionOutOfBounds {
        /// 段编号。
        section: usize,
    },
    /// 音节表数量与本 crate 内置表不一致（词库需重建）。
    SyllableTableMismatch {
        /// 词库里的数量。
        in_file: u32,
        /// 代码里的数量。
        in_code: usize,
    },
    /// body CRC 不符（仅 `verify` 会返回）。
    CrcMismatch {
        /// header 记录值。
        stored: u32,
        /// 实算值。
        actual: u32,
    },
}

impl fmt::Display for DictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "词库 IO 失败: {e}"),
            Self::BadMagic => write!(f, "不是 RIDX 词库文件（魔数不符）"),
            Self::UnsupportedVersion { found } => {
                write!(f, "词库格式版本 {found}，本程序支持 {FORMAT_VERSION}")
            }
            Self::TooShort { len } => {
                write!(f, "文件只有 {len} 字节，不足一个 header（{HEADER_LEN}）")
            }
            Self::SectionOutOfBounds { section } => {
                write!(f, "第 {section} 段越界：文件被截断或损坏")
            }
            Self::SyllableTableMismatch { in_file, in_code } => write!(
                f,
                "词库音节表 {in_file} 条与代码内置 {in_code} 条不一致，请重新 ime-dict-tool build"
            ),
            Self::CrcMismatch { stored, actual } => write!(
                f,
                "body CRC 不符：header={stored:#010x} 实算={actual:#010x}"
            ),
        }
    }
}

impl std::error::Error for DictError {}

impl From<io::Error> for DictError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl Header {
    /// 解析并做 O(1) 的结构检查（不做全文件 CRC，见 `docs/phase-2.md` §2.3）。
    pub fn parse(bytes: &[u8]) -> Result<Header, DictError> {
        if bytes.len() < HEADER_LEN {
            return Err(DictError::TooShort { len: bytes.len() });
        }
        if le32(bytes, 0x00) != MAGIC {
            return Err(DictError::BadMagic);
        }
        let format_version = le32(bytes, 0x04);
        if format_version != FORMAT_VERSION {
            return Err(DictError::UnsupportedVersion {
                found: format_version,
            });
        }
        let mut source = [0u8; SOURCE_BYTES];
        source.copy_from_slice(&bytes[SOURCE_AT..SOURCE_AT + SOURCE_BYTES]);
        let mut sections = [Section::default(); SECTION_COUNT];
        for (i, s) in sections.iter_mut().enumerate() {
            let at = SECTIONS_AT + i * 16;
            *s = Section {
                offset: le64(bytes, at),
                len: le64(bytes, at + 8),
            };
        }
        let header = Header {
            format_version,
            flags: le32(bytes, 0x08),
            syllable_count: le32(bytes, 0x0C),
            entry_count: le32(bytes, 0x10),
            key_count: le32(bytes, 0x14),
            initial_key_count: le32(bytes, 0x18),
            char_pair_count: le32(bytes, 0x1C),
            generated_at_unix: le64(bytes, 0x20),
            source,
            body_crc32: le32(bytes, 0xF8),
            sections,
        };
        let file_len = bytes.len() as u64;
        for (i, s) in header.sections.iter().enumerate() {
            if s.len == 0 {
                continue;
            }
            let end = s
                .offset
                .checked_add(s.len)
                .ok_or(DictError::SectionOutOfBounds { section: i })?;
            if s.offset < HEADER_LEN as u64 || end > file_len {
                return Err(DictError::SectionOutOfBounds { section: i });
            }
        }
        if header.syllable_count as usize != crate::syllable::COUNT {
            return Err(DictError::SyllableTableMismatch {
                in_file: header.syllable_count,
                in_code: crate::syllable::COUNT,
            });
        }
        Ok(header)
    }

    /// 序列化为定长 header。
    pub fn write(&self, out: &mut Vec<u8>) {
        out.clear();
        out.resize(HEADER_LEN, 0);
        out[0x00..0x04].copy_from_slice(&MAGIC.to_le_bytes());
        out[0x04..0x08].copy_from_slice(&self.format_version.to_le_bytes());
        out[0x08..0x0C].copy_from_slice(&self.flags.to_le_bytes());
        out[0x0C..0x10].copy_from_slice(&self.syllable_count.to_le_bytes());
        out[0x10..0x14].copy_from_slice(&self.entry_count.to_le_bytes());
        out[0x14..0x18].copy_from_slice(&self.key_count.to_le_bytes());
        out[0x18..0x1C].copy_from_slice(&self.initial_key_count.to_le_bytes());
        out[0x1C..0x20].copy_from_slice(&self.char_pair_count.to_le_bytes());
        out[0x20..0x28].copy_from_slice(&self.generated_at_unix.to_le_bytes());
        out[SOURCE_AT..SOURCE_AT + SOURCE_BYTES].copy_from_slice(&self.source);
        for (i, s) in self.sections.iter().enumerate() {
            let at = SECTIONS_AT + i * 16;
            out[at..at + 8].copy_from_slice(&s.offset.to_le_bytes());
            out[at + 8..at + 16].copy_from_slice(&s.len.to_le_bytes());
        }
        out[0xF8..0xFC].copy_from_slice(&self.body_crc32.to_le_bytes());
    }

    /// `source` 标记的字符串形式。
    pub fn source_tag(&self) -> &str {
        let end = self
            .source
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(SOURCE_BYTES);
        core::str::from_utf8(&self.source[..end]).unwrap_or("<非法 UTF-8>")
    }
}

/// 已加载的词库。内部是只读 mmap，所有查询结果都借用它。
pub struct Dict {
    data: memmap2::Mmap,
    header: Header,
}

impl fmt::Debug for Dict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dict")
            .field("source", &self.header.source_tag())
            .field("entries", &self.header.entry_count)
            .field("keys", &self.header.key_count)
            .field("bytes", &self.data.len())
            .finish()
    }
}

/// 一个词条块：同一条拼音键下的若干词条，已按权重降序。
pub struct Block<'a> {
    raw: &'a [u8],
    base: u32,
    count: usize,
}

impl<'a> Block<'a> {
    /// 块在词条区（段 3）内的起始偏移。
    ///
    /// 引擎的音节格需要把"某条边指向哪个词条"压缩成两个整数存进定长池里，
    /// `(base, 块内序号)` 就是这个坐标；不暴露它的话，格只能持有借用词库的引用，
    /// 而 `Lattice` 与 `Dict` 同住一个引擎结构体会形成自引用。
    #[must_use = "查询结果需要被使用"]
    pub fn base(&self) -> u32 {
        self.base
    }

    /// 块内词条数。
    pub fn len(&self) -> usize {
        self.count
    }

    /// 块是否为空（构建时不会产生空块）。
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// 顺序迭代，权重降序。
    pub fn iter(&self) -> BlockIter<'a> {
        BlockIter {
            raw: &self.raw[2..],
            left: self.count,
        }
    }
}

/// 词条块迭代器（零分配）。
pub struct BlockIter<'a> {
    raw: &'a [u8],
    left: usize,
}

impl<'a> Iterator for BlockIter<'a> {
    type Item = Entry<'a>;

    fn next(&mut self) -> Option<Entry<'a>> {
        if self.left == 0 {
            return None;
        }
        let e = parse_entry(self.raw)?;
        self.left -= 1;
        self.raw = &self.raw[e.consumed..];
        Some(e.entry)
    }
}

/// 一条词条记录。文本借用词库内存，生命周期与 [`Dict`] 一致。
#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    /// 词语文本。
    pub text: &'a str,
    /// 权重（源文件原值；`flags` 标记它是否为缺省）。
    pub weight: u32,
    /// 见 `FLAG_*`。
    pub flags: u8,
    /// 源文件编号，见 `docs/phase-2.md` 清洗规则。
    pub source: u8,
    nsyl: u8,
    syl_at: usize,
    raw: &'a [u8],
}

impl<'a> Entry<'a> {
    /// 第 `i` 个音节 id。
    pub fn syllable(&self, i: usize) -> Option<SylId> {
        if i >= usize::from(self.nsyl) {
            return None;
        }
        let at = self.syl_at + i * 2;
        Some(u16::from_be_bytes([self.raw[at], self.raw[at + 1]]))
    }

    /// 音节数。
    pub fn syllable_count(&self) -> usize {
        usize::from(self.nsyl)
    }

    /// 是否单字。
    pub fn is_single_char(&self) -> bool {
        self.flags & FLAG_SINGLE_CHAR != 0
    }

    /// 源文件里是否给了显式权重。
    pub fn has_explicit_weight(&self) -> bool {
        self.flags & FLAG_NO_EXPLICIT_WEIGHT == 0
    }
}

struct ParsedEntry<'a> {
    entry: Entry<'a>,
    consumed: usize,
}

fn parse_entry(raw: &[u8]) -> Option<ParsedEntry<'_>> {
    let text_len = usize::from(*raw.first()?);
    if text_len == 0 || text_len > MAX_ENTRY_TEXT_BYTES {
        return None;
    }
    let text_at = 1;
    let count_at = text_at + text_len;
    let nsyl = *raw.get(count_at)?;
    if nsyl == 0 || nsyl as usize > MAX_SYL_PER_ENTRY {
        return None;
    }
    // 记录体：文本 → 音节数 → 音节 id（大端）→ 权重(4) + flags(1) + source(1)
    const TAIL_BYTES: usize = 6;
    let syls_at = count_at + 1;
    let weight_at = syls_at + usize::from(nsyl) * 2;
    if raw.len() < weight_at + TAIL_BYTES {
        return None;
    }
    let text = core::str::from_utf8(&raw[text_at..count_at]).ok()?;
    Some(ParsedEntry {
        consumed: weight_at + TAIL_BYTES,
        entry: Entry {
            text,
            weight: u32::from_le_bytes([
                raw[weight_at],
                raw[weight_at + 1],
                raw[weight_at + 2],
                raw[weight_at + 3],
            ]),
            flags: raw[weight_at + 4],
            source: raw[weight_at + 5],
            nsyl,
            syl_at: syls_at,
            raw,
        },
    })
}

/// 把一条词条追加进构建缓冲。写者与读者共用，避免格式漂移。
pub fn push_entry(
    out: &mut Vec<u8>,
    text: &[u8],
    syls: &[SylId],
    weight: u32,
    flags: u8,
    source: u8,
) -> Result<(), BuildError> {
    if text.is_empty() || text.len() > MAX_ENTRY_TEXT_BYTES {
        return Err(BuildError::TextTooLong { len: text.len() });
    }
    if syls.is_empty() || syls.len() > MAX_SYL_PER_ENTRY {
        return Err(BuildError::SyllableCount { count: syls.len() });
    }
    out.push(text.len() as u8);
    out.extend_from_slice(text);
    out.push(syls.len() as u8);
    for s in syls {
        out.extend_from_slice(&s.to_be_bytes());
    }
    out.extend_from_slice(&weight.to_le_bytes());
    out.push(flags);
    out.push(source);
    Ok(())
}

/// 构建期错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// 词语文本超长（0 或 > 上限）。
    TextTooLong {
        /// 实际字节数。
        len: usize,
    },
    /// 音节数超限（0 或 > 32）。
    SyllableCount {
        /// 实际音节数。
        count: usize,
    },
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TextTooLong { len } => write!(
                f,
                "词语文本 {len} 字节，超出 1..={MAX_ENTRY_TEXT_BYTES} 的范围"
            ),
            Self::SyllableCount { count } => {
                write!(f, "音节数 {count} 超出 1..={MAX_SYL_PER_ENTRY} 的范围")
            }
        }
    }
}

impl std::error::Error for BuildError {}

/// 单个简拼键最多保留多少条引用（构建期裁剪，见 `docs/phase-2.md` 清洗规则 C7）。
pub const MAX_INITIALS_PER_KEY: usize = 64;

/// 简拼引用的零分配迭代器：逐项把 `u32` 偏移解析成词条。
pub struct InitialEntries<'a> {
    dict: &'a Dict,
    raw: &'a [u8],
    left: usize,
}

impl<'a> Iterator for InitialEntries<'a> {
    type Item = Entry<'a>;

    fn next(&mut self) -> Option<Entry<'a>> {
        if self.left == 0 {
            return None;
        }
        let off = u32::from_le_bytes([
            *self.raw.first()?,
            *self.raw.get(1)?,
            *self.raw.get(2)?,
            *self.raw.get(3)?,
        ]);
        self.raw = &self.raw[4..];
        self.left -= 1;
        self.dict.entry_at(usize::try_from(off).ok()?)
    }
}

/// 单字读音迭代器（零分配）。
pub struct CharEntries<'a> {
    dict: &'a Dict,
    index: usize,
    cp: u32,
}

impl<'a> Iterator for CharEntries<'a> {
    type Item = Entry<'a>;

    fn next(&mut self) -> Option<Entry<'a>> {
        let raw = self.dict.section(SEC_CHAR_INDEX);
        let at = self.index.checked_mul(CHAR_RECORD_BYTES)?;
        if at + CHAR_RECORD_BYTES > raw.len() {
            return None;
        }
        let cp = u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]);
        if cp != self.cp {
            return None;
        }
        let off = u32::from_le_bytes([raw[at + 4], raw[at + 5], raw[at + 6], raw[at + 7]]);
        self.index += 1;
        self.dict.entry_at(usize::try_from(off).ok()?)
    }
}

impl Dict {
    /// 打开并 mmap 词库；只做 O(1) 结构校验。
    pub fn open(path: &Path) -> Result<Dict, DictError> {
        let file = std::fs::File::open(path)?;
        let data = crate::mmap::open_readonly(&file)?;
        let header = Header::parse(&data)?;
        Ok(Dict { data, header })
    }

    /// 文件头（含各段计数与来源标记）。
    #[must_use = "结果需要被使用"]
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// 文件字节数。
    #[must_use = "结果需要被使用"]
    pub fn file_len(&self) -> usize {
        self.data.len()
    }

    /// 取某段的原始字节；越界返回空切片（`open` 已校验过边界）。
    #[must_use = "结果需要被使用"]
    pub fn section(&self, id: usize) -> &[u8] {
        let s = match self.header.sections.get(id) {
            Some(s) => *s,
            None => return &[],
        };
        let (start, end) = (s.offset as usize, (s.offset + s.len) as usize);
        self.data.get(start..end).unwrap_or(&[])
    }

    /// 按音节序列精确查找词条块。
    #[must_use = "查询结果需要被使用"]
    pub fn block(&self, syls: &[SylId]) -> Option<Block<'_>> {
        let mut key = [0u8; KEY_BYTES];
        let n = encode_key(syls, &mut key)?;
        self.block_by_key(&key[..n])
    }

    /// 用已编码的键查找。
    #[must_use = "查询结果需要被使用"]
    pub fn block_by_key(&self, key: &[u8]) -> Option<Block<'_>> {
        let offset = fst::Map::new(self.section(SEC_PINYIN_FST)).ok()?.get(key)?;
        self.block_at(usize::try_from(offset).ok()?)
    }

    /// 简拼查找（`wsde` 这类输入）：返回该首字母序列下按权重降序的词条。
    ///
    /// 简拼索引存的是**偏移引用**而不是词条副本，所以同一词条不会在文件里出现两遍。
    #[must_use = "查询结果需要被使用"]
    pub fn initials_entries(&self, key: &[u8]) -> Option<InitialEntries<'_>> {
        let body = self.initials_refs(key)?;
        Some(InitialEntries {
            dict: self,
            raw: &body[2..],
            left: usize::from(u16::from_le_bytes([body[0], body[1]])),
        })
    }

    /// 简拼引用块的**原始字节**：`[u16 条数][条数 × u32 词条偏移]`。
    ///
    /// 单分出来一个口子，是因为格子的边记的是"到哪儿取词条"而不是词条本身：
    /// [`Self::initials_entries`] 已经替调用方解析成 [`Entry`] 了，而热路径要把
    /// 偏移原样存进 `Edge`，读的时候再解析一次。键长上界 8 字节由 fst 那侧定死。
    #[must_use = "查询结果需要被使用"]
    pub fn initials_refs(&self, key: &[u8]) -> Option<&[u8]> {
        if self.header.flags & FLAG_HAS_INITIALS == 0 || key.is_empty() || key.len() > 8 {
            return None;
        }
        let offset = fst::Map::new(self.section(SEC_INITIALS_FST))
            .ok()?
            .get(key)?;
        let start = usize::try_from(offset).ok()?;
        let body = self.section(SEC_INITIALS_REFS).get(start..)?;
        if body.len() < 2 {
            return None;
        }
        Some(body)
    }

    /// 某字的**全部读音**词条，同一字内按权重降序（多音字靠这个顺序排候选）。
    #[must_use = "查询结果需要被使用"]
    pub fn char_entries(&self, c: char) -> Option<CharEntries<'_>> {
        let raw = self.section(SEC_CHAR_INDEX);
        let total = raw.len() / CHAR_RECORD_BYTES;
        let cp = c as u32;
        let (mut lo, mut hi) = (0usize, total);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let at = mid * CHAR_RECORD_BYTES;
            let v = u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]);
            if v < cp {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= total {
            return None;
        }
        let at = lo * CHAR_RECORD_BYTES;
        if u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]) != cp {
            return None;
        }
        Some(CharEntries {
            dict: self,
            index: lo,
            cp,
        })
    }

    /// 按 `(块偏移, 块内序号)` 取回词条：格子的边就是用这对坐标引用词条的。
    ///
    /// 块内记录是变长的，只能顺序走到第 `index` 条。`index` 的实际上界是
    /// [`crate::lattice::MAX_EDGES_PER_SPAN`]（个位数），不构成按键路径负担。
    #[must_use = "查询结果需要被使用"]
    pub fn entry_in_block(&self, base: u32, index: u8) -> Option<Entry<'_>> {
        self.block_at(usize::try_from(base).ok()?)?
            .iter()
            .nth(usize::from(index))
    }

    /// 词条块（`u16` 条数 + 记录）。
    #[must_use = "查询结果需要被使用"]
    pub fn block_at(&self, offset: usize) -> Option<Block<'_>> {
        let raw = self.section(SEC_ENTRIES);
        let body = raw.get(offset..)?;
        if body.len() < 2 {
            return None;
        }
        let count = u16::from_le_bytes([body[0], body[1]]);
        Some(Block {
            raw: body,
            base: u32::try_from(offset).ok()?,
            count: usize::from(count),
        })
    }

    /// 单条词条（供单字索引与调试用）。
    #[must_use = "查询结果需要被使用"]
    pub fn entry_at(&self, offset: usize) -> Option<Entry<'_>> {
        parse_entry(self.section(SEC_ENTRIES).get(offset..)?).map(|p| p.entry)
    }

    /// 全量 CRC 校验。只在 `ime-dict-tool verify` 与 CI 里调，不在按键路径上。
    pub fn verify_crc(&self) -> Result<(), DictError> {
        let actual = crc32(&self.data[HEADER_LEN..]);
        if actual != self.header.body_crc32 {
            return Err(DictError::CrcMismatch {
                stored: self.header.body_crc32,
                actual,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_encoding_is_order_preserving() {
        let mut a = [0u8; KEY_BYTES];
        let mut b = [0u8; KEY_BYTES];
        let na = encode_key(&[1, 2, 258], &mut a).expect("合法");
        let nb = encode_key(&[1, 3], &mut b).expect("合法");
        assert_eq!(&a[..na], &[0, 1, 0, 2, 1, 2]);
        assert!(a[..na] < b[..nb], "大端编码应保持 id 序");
        assert!(encode_key(&[], &mut a).is_none());
        let too_many = [0u16; MAX_SYL_PER_ENTRY + 1];
        assert!(encode_key(&too_many, &mut a).is_none());
    }

    #[test]
    fn crc32_matches_known_vectors() {
        // 只用公开可查的标准向量，不自造期望值。
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(
            crc32(b"The quick brown fox jumps over the lazy dog"),
            0x414F_A339
        );
    }

    #[test]
    fn entry_push_and_parse_roundtrip() {
        let mut buf = Vec::new();
        push_entry(
            &mut buf,
            "你好".as_bytes(),
            &[160, 250],
            332_885,
            FLAG_NO_EXPLICIT_WEIGHT,
            0,
        )
        .expect("合法词条");
        let p = parse_entry(&buf).expect("可解析");
        assert_eq!(p.entry.text, "你好");
        assert_eq!(p.entry.weight, 332_885);
        assert_eq!(p.entry.syllable_count(), 2);
        assert_eq!(p.entry.syllable(0), Some(160));
        assert_eq!(p.entry.syllable(2), None);
        assert!(!p.entry.is_single_char());
        assert!(!p.entry.has_explicit_weight());
        assert_eq!(p.consumed, buf.len());
    }

    #[test]
    fn entry_rejects_oversize_and_zero() {
        let mut buf = Vec::new();
        assert_eq!(
            push_entry(&mut buf, "".as_bytes(), &[1], 1, 0, 0),
            Err(BuildError::TextTooLong { len: 0 })
        );
        let long = vec![b'a'; MAX_ENTRY_TEXT_BYTES + 1];
        assert_eq!(
            push_entry(&mut buf, &long, &[1], 1, 0, 0),
            Err(BuildError::TextTooLong {
                len: MAX_ENTRY_TEXT_BYTES + 1
            })
        );
        assert_eq!(
            push_entry(&mut buf, "中".as_bytes(), &[], 1, 0, 0).err(),
            Some(BuildError::SyllableCount { count: 0 })
        );
        assert_eq!(
            push_entry(
                &mut buf,
                "中".as_bytes(),
                &[0; MAX_SYL_PER_ENTRY + 1],
                1,
                0,
                0
            )
            .err(),
            Some(BuildError::SyllableCount {
                count: MAX_SYL_PER_ENTRY + 1
            })
        );
        // 截断的记录不可解析，且不 panic
        buf.clear();
        push_entry(&mut buf, "好".as_bytes(), &[1], 1, 0, 0).expect("ok");
        for cut in 0..buf.len() {
            assert!(
                parse_entry(&buf[..cut]).is_none(),
                "前 {cut} 字节不应解析成功"
            );
        }
    }

    #[test]
    fn header_write_parse_roundtrip_and_rejects_bad_input() {
        let mut h = Header {
            syllable_count: crate::syllable::COUNT as u32,
            entry_count: 7,
            key_count: 3,
            initial_key_count: 2,
            char_pair_count: 5,
            generated_at_unix: 1_700_000_000,
            flags: FLAG_HAS_INITIALS,
            body_crc32: 0xABCD_1234,
            sections: [Section::default(); SECTION_COUNT],
            ..Header::default()
        };
        h.source[..8].copy_from_slice(b"rime-ice");
        let mut bytes = Vec::new();
        h.write(&mut bytes);
        assert_eq!(bytes.len(), HEADER_LEN);
        let back = Header::parse(&bytes).expect("可解析");
        assert_eq!(back, h);
        assert_eq!(back.source_tag(), "rime-ice");

        let mut bad = bytes.clone();
        bad[0] ^= 0xFF;
        assert!(matches!(Header::parse(&bad), Err(DictError::BadMagic)));
        let mut bad = bytes.clone();
        bad[0x0C..0x10].copy_from_slice(&99u32.to_le_bytes());
        assert!(matches!(
            Header::parse(&bad),
            Err(DictError::SyllableTableMismatch { .. })
        ));
        assert!(matches!(
            Header::parse(&bytes[..100]),
            Err(DictError::TooShort { len: 100 })
        ));
    }
}
