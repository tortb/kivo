//! bigram 语言模型：`.bgram` 文件格式（64 字节头 + `fst::Map` 体）与**运行时只读查找**。
//!
//! # 这个分数是哪来的
//! 训练语料就是词库本身（总 Spec 阶段 3 任务 3：「数据可由词库权重近似训练」）：
//! 一条多音节词条 `T = W1+W2` 若能按音节边界与字符边界同时切成两段、且两半各自也是词库里的
//! 词条，就是一次「`W1` 之后可以接 `W2`」的**带权见证**。计数与归一化在
//! `ime-dict-tool/src/bigram.rs`（离线）完成，本模块只负责读与查。存的是**信息增益**
//! `ln( P(R|L) / P(R) )` 而不是原始概率，避免和 [`crate::score`] 的 unigram 重复计费，
//! 上限见 [`crate::score::DEFAULT_BIGRAM_CAP`]。
//!
//! # 为什么键是「词条坐标」而不是词文本
//! 搜索层能直接拿到的就是 [`crate::score::WordRef`]（`(块偏移, 块内序号)`，见
//! [`crate::dict::Block::base`]），换成文本就要在热路径上查词库、比字符串。坐标定长 5 字节，
//! 一对转移 10 字节，正好是 fst 的键。副作用：**坐标是「词库文件的坐标」而不是词的编号**，
//! 词库重建一次就全变 —— 所以 header 里存了训练所用词库的 `body_crc32`，
//! [`Bigram::open`] 必须传入当前词库的 CRC 并拒绝不匹配的 bigram（防"换了词库忘了重训"，
//! 这是唯一可行的检查；见 `docs/phase-2.md` §2 的格式冻结，RIDX v1 里没有词号）。
//!
//! # 热路径
//! [`Transition`] 的实现里**零堆分配**：把两个坐标拼成 10 字节栈数组，
//! `fst::Map::new(&body).get(&key)` 拿 `Option<u64>`。和 [`crate::dict::Dict`] 一样，
//! `Map` 不存成字段 —— `Map<&'a [u8]>` 要借用自己持有的 `Mmap`，那是自引用结构，
//! 没有 `unsafe` 做不出来（本 crate 的 `unsafe` 只许出现在 `mmap.rs`）。
//! `Map::new` **不是**只读几个定长整数：它要解码 fst 头里的 metadata，一次约 0.5µs。
//! 这条最初被写成"开销可忽略"，是**没实测的断言**，后来被 13 倍延迟直接推翻（见 `docs/phase-3.md` §11.4）；所以现在 `Bigram` 在 `open` 时把 `fst::Map` 句柄准备好一次，热路径只走 `Map::get`；
//! 不用 `stream`/`into_strs`（会分配），口径同 [`crate::dict`] 模块头。
//!
//! # 布局
//! ```text
//! 0x00 magic u32（"BRGM"）
//! 0x04 format_version u32
//! 0x08 pair_count u64          存进 fst 的 pair 条数
//! 0x10 dict_crc32 u32          训练所用词库的 body_crc32
//! 0x14 header_crc32 u32        覆盖本 64 字节（该字段自身记 0）
//! 0x18 body_crc32 u32          覆盖 0x40 之后的全部字节
//! 0x1C..0x40 保留，必须为 0
//! 0x40..      body = fst::Map 字节
//! ```
//! 除 `body_crc32` 之外都是方案定死的字段。`body_crc32` 必须占一个位置才能"open 时校验"，
//! 于是放在保留区开头；剩下的保留字节继续留 0，将来加字段不破坏旧 reader。
//! 全部整数按**小端**读取，一律经 `from_le_bytes`，不构造未对齐引用。

use std::fmt;
use std::fs::File;
use std::io;
use std::path::Path;

use memmap2::Mmap;

use crate::score::{Cost, Transition, WordRef};

/// 魔数，字节序为 `B R G M`（bigram 的四个辅音，与 `RIDX` 同构造法）。
pub const MAGIC: u32 = 0x4D47_5242;
/// 本模块实现的文件格式版本。
pub const FORMAT_VERSION: u32 = 1;
/// 文件头定长字节数（40 字节用到 24 字节，其余必须为 0）。
pub const HEADER_LEN: usize = 64;
/// 一对转移的键长：`left.base(4) + left.index(1) + right.base(4) + right.index(1)`。
pub const KEY_LEN: usize = 10;
/// 量化刻度：文件里存的是 `round(bonus * QUANT_SCALE)`。
pub const QUANT_SCALE: u32 = 1000;
/// 一个 `fst::Map` 的最小字节数（与读者内部的下限同值，见 `fst-0.4.7/src/raw/mod.rs:345`）。
pub const MIN_FST_BYTES: usize = 36;

// 头部字段偏移，写者与读者共用。
const VERSION_AT: usize = 0x04;
const PAIR_COUNT_AT: usize = 0x08;
const DICT_CRC_AT: usize = 0x10;
const HEADER_CRC_AT: usize = 0x14;
const BODY_CRC_AT: usize = 0x18;

/// 把一对坐标编成 fst 的键（大端：字节序 = 坐标序，与 [`crate::dict::encode_key`] 同口径）。
///
/// 键的字典序因此等于 `(left.base, left.index, right.base, right.index)` 的数值序，
/// 训练器按这个序排好再灌进 `fst::MapBuilder`。
pub fn pair_key(left: WordRef, right: WordRef, out: &mut [u8; KEY_LEN]) {
    out[0..4].copy_from_slice(&left.base.to_be_bytes());
    out[4] = left.index;
    out[5..9].copy_from_slice(&right.base.to_be_bytes());
    out[9] = right.index;
}

/// 从键里还原两个坐标（[`pair_key`] 的逆，供报告与测试抽查）。
#[must_use = "解码结果需要被使用"]
pub fn pair_from_key(key: &[u8]) -> Option<(WordRef, WordRef)> {
    if key.len() != KEY_LEN {
        return None;
    }
    let left = WordRef {
        base: u32::from_be_bytes([key[0], key[1], key[2], key[3]]),
        index: key[4],
    };
    let right = WordRef {
        base: u32::from_be_bytes([key[5], key[6], key[7], key[8]]),
        index: key[9],
    };
    Some((left, right))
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

/// `.bgram` 文件头。
///
/// [`BigramHeader::write`] 会自己算 [`BigramHeader::header_crc32`]（传入值被忽略），
/// 这样写者和读者不可能因为"忘了填 CRC"而漂移；其余字段由调用方给。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BigramHeader {
    /// 文件格式版本。
    pub format_version: u32,
    /// 存进 fst 的 pair 条数（**不含**增益 ≤ 0 因而没落盘的那些，见训练器注释）。
    pub pair_count: u64,
    /// 训练所用词库的 `RIDX` body CRC32。
    pub dict_crc32: u32,
    /// 覆盖 body（`HEADER_LEN` 之后全部字节）的 CRC32。
    pub body_crc32: u32,
    /// 覆盖这 64 字节的 CRC32（本字段自身按 0 计）。读出后由 [`BigramHeader::parse`] 校验。
    pub header_crc32: u32,
}

/// `.bgram` 加载或格式错误。
#[derive(Debug)]
pub enum BigramError {
    /// 文件读写失败。
    Io(io::Error),
    /// 魔数不符（不是 `.bgram`）。
    BadMagic,
    /// 格式版本不支持。
    UnsupportedVersion {
        /// 文件里的版本。
        found: u32,
    },
    /// 文件比 header 还短。
    TooShort {
        /// 实际字节数。
        len: usize,
    },
    /// header 自身被改坏。
    HeaderCrcMismatch {
        /// header 记录值。
        stored: u32,
        /// 实算值。
        actual: u32,
    },
    /// body 越界（文件被截断）。
    BodyTruncated {
        /// header 声明的 pair 条数。
        pair_count: u64,
        /// header 之后实际剩的字节数。
        body_len: usize,
    },
    /// body CRC 不符。
    BodyCrcMismatch {
        /// header 记录值。
        stored: u32,
        /// 实算值。
        actual: u32,
    },
    /// 词库对不上：这份 bigram 是用**别的**词库训练出来的，必须重训。
    DictMismatch {
        /// 文件里记的训练用词库 CRC。
        trained_on: u32,
        /// 调用方传入的当前词库 CRC。
        expected: u32,
    },
    /// body 不是合法的 `fst::Map`（也涵盖空 body —— 一个 pair 都没训出来时不落这种文件）。
    BadBody,
}

impl fmt::Display for BigramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "bigram 文件 IO 失败: {e}"),
            Self::BadMagic => write!(f, "不是 .bgram 文件（魔数不符）"),
            Self::UnsupportedVersion { found } => {
                write!(f, "bigram 格式版本 {found}，本程序支持 {FORMAT_VERSION}")
            }
            Self::TooShort { len } => {
                write!(f, "bigram 文件只有 {len} 字节，不足一个 header（{HEADER_LEN}）")
            }
            Self::HeaderCrcMismatch { stored, actual } => write!(
                f,
                "bigram header CRC 不符：记录={stored:#010x} 实算={actual:#010x}"
            ),
            Self::BodyTruncated { pair_count, body_len } => write!(
                f,
                "bigram 声明 {pair_count} 对转移，body 却只有 {body_len} 字节（不足一个最小 fst）：文件被截断了"
            ),
            Self::BodyCrcMismatch { stored, actual } => write!(
                f,
                "bigram body CRC 不符：记录={stored:#010x} 实算={actual:#010x}"
            ),
            Self::DictMismatch {
                trained_on,
                expected,
            } => write!(
                f,
                "bigram 是拿词库 CRC {trained_on:#010x} 训练的，当前词库是 {expected:#010x}，请重新 ime-dict-tool build"
            ),
            Self::BadBody => write!(f, "bigram body 不是合法的 fst::Map（文件损坏或为空）"),
        }
    }
}

impl std::error::Error for BigramError {}

impl From<io::Error> for BigramError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl BigramHeader {
    /// 解析 64 字节头部并校验魔数、版本与 header 自身 CRC。
    ///
    /// **不**校验 body CRC 与词库 CRC —— 那是 [`Bigram::open`] 的职责（它才知道期望值与 body 字节）。
    pub fn parse(bytes: &[u8]) -> Result<BigramHeader, BigramError> {
        if bytes.len() < HEADER_LEN {
            return Err(BigramError::TooShort { len: bytes.len() });
        }
        if le32(bytes, 0x00) != MAGIC {
            return Err(BigramError::BadMagic);
        }
        let format_version = le32(bytes, VERSION_AT);
        if format_version != FORMAT_VERSION {
            return Err(BigramError::UnsupportedVersion {
                found: format_version,
            });
        }
        let stored = le32(bytes, HEADER_CRC_AT);
        if header_crc(bytes) != stored {
            return Err(BigramError::HeaderCrcMismatch {
                stored,
                actual: header_crc(bytes),
            });
        }
        Ok(BigramHeader {
            format_version,
            pair_count: le64(bytes, PAIR_COUNT_AT),
            dict_crc32: le32(bytes, DICT_CRC_AT),
            header_crc32: stored,
            body_crc32: le32(bytes, BODY_CRC_AT),
        })
    }

    /// 序列化为定长 64 字节头部，并就地算出 `header_crc32`。
    ///
    /// `body_crc32` 与 `pair_count` 必须由调用方**先**填好 —— CRC 覆盖的是最终字节。
    pub fn write(&self, out: &mut Vec<u8>) {
        out.clear();
        out.resize(HEADER_LEN, 0);
        out[0x00..0x04].copy_from_slice(&MAGIC.to_le_bytes());
        out[VERSION_AT..VERSION_AT + 4].copy_from_slice(&self.format_version.to_le_bytes());
        out[PAIR_COUNT_AT..PAIR_COUNT_AT + 8].copy_from_slice(&self.pair_count.to_le_bytes());
        out[DICT_CRC_AT..DICT_CRC_AT + 4].copy_from_slice(&self.dict_crc32.to_le_bytes());
        out[BODY_CRC_AT..BODY_CRC_AT + 4].copy_from_slice(&self.body_crc32.to_le_bytes());
        // header CRC 最后算：该字段自身此时还是 0，读者重算时同样把它当 0。
        let crc = header_crc(out);
        out[HEADER_CRC_AT..HEADER_CRC_AT + 4].copy_from_slice(&crc.to_le_bytes());
    }
}

/// header CRC：覆盖前 64 字节，但把 `header_crc32` 那一格按 0 计。
fn header_crc(bytes: &[u8]) -> u32 {
    let mut scratch = [0u8; HEADER_LEN];
    let n = bytes.len().min(HEADER_LEN);
    scratch[..n].copy_from_slice(&bytes[..n]);
    scratch[HEADER_CRC_AT..HEADER_CRC_AT + 4].fill(0);
    crate::dict::crc32(&scratch)
}

/// 已加载的 bigram：内部是只读 mmap，运行期不把 pair 表读进堆。
/// mmap 的薄包装，只为了给它实现 `AsRef<[u8]>`：`fst::Map<T>` 要求 `T: AsRef<[u8]>`，
/// 把句柄**存进** `Bigram` 就不再需要每次查表重建 Map（那是 13 倍延迟的来源）。
/// 不做自引用、也不复制表：`Bytes` 是 `Arc<Mmap>` 的包装（`Mmap` 本身不实现 `Clone`），
/// `map` 与 `data` 各持一个引用，指向**同一份映射**。
#[derive(Clone)]
struct Bytes(std::sync::Arc<Mmap>, usize);

impl AsRef<[u8]> for Bytes {
    /// 从 `self.1` 这个偏移看到文件末尾：`Map` 要的是**纯 fst 字节**，
    /// 把偏移带在视图里，就不用为了切一片 &[u8] 而跟 `fst::Map` 的泛型参数较劲。
    fn as_ref(&self) -> &[u8] {
        self.0.get(self.1..).unwrap_or(&[])
    }
}

impl Bytes {
    /// header 之后的全部字节。`open` 已保证边界合法。
    fn body(&self) -> &[u8] {
        debug_assert_eq!(self.1, 0, "body() 只对整文件视图有意义");
        self.0.get(HEADER_LEN..).unwrap_or(&[])
    }
}

/// 已加载的 bigram：只读 mmap 的 pair 表 + 在 `open` 时建好一次的 `fst::Map` 句柄。
/// 运行期不把表读进堆，也不在查表里解码元数据。
pub struct Bigram {
    /// 只为了"映射期间文件描述符一定还活着"这份安心；查询不读它。
    _file: File,
    data: Bytes,
    header: BigramHeader,
    /// 建好一次的查表句柄：热路径每条边都要查上千次，绝不能在查表里解码 metadata。
    map: fst::Map<Bytes>,
}

impl fmt::Debug for Bigram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bigram")
            .field("pairs", &self.header.pair_count)
            .field("dict_crc32", &format!("{:#010x}", self.header.dict_crc32))
            .field("bytes", &self.data.as_ref().len())
            .finish()
    }
}

impl Bigram {
    /// 打开并 mmap 一份 `.bgram`，做全套校验。
    ///
    /// `expect_dict_crc32` 必须是在用的词库的
    /// [`crate::dict::Header::body_crc32`](crate::dict::Header)。坐标只在训练那份词库里
    /// 有意义，所以**词库换了而 bigram 没重训**必须当场失败，而不是静默给出错误排序：
    /// 这是本设计里唯一的防线（RIDX v1 已冻结，里面没有词号或版本号可对齐）。
    /// 任何损坏都返回 `Err`，不 panic。
    pub fn open(path: &Path, expect_dict_crc32: u32) -> Result<Bigram, BigramError> {
        let file = File::open(path)?;
        let data = Bytes(std::sync::Arc::new(crate::mmap::open_readonly(&file)?), 0);
        let header = BigramHeader::parse(data.as_ref())?;
        if header.dict_crc32 != expect_dict_crc32 {
            return Err(BigramError::DictMismatch {
                trained_on: header.dict_crc32,
                expected: expect_dict_crc32,
            });
        }
        let actual = crate::dict::crc32(data.body());
        if actual != header.body_crc32 {
            return Err(BigramError::BodyCrcMismatch {
                stored: header.body_crc32,
                actual,
            });
        }
        // CRC 已经对上，下面的检查只是把"根本没法查"的坏文件提前拦下，给出可读的错误。
        let body = data.body();
        if header.pair_count > 0 && body.len() < MIN_FST_BYTES {
            return Err(BigramError::BodyTruncated {
                pair_count: header.pair_count,
                body_len: body.len(),
            });
        }
        if fst::Map::new(body).is_err() {
            return Err(BigramError::BadBody);
        }
        // 句柄指向 body（跳过 64 字节头）：喂整个文件给 fst 会当场解析失败。
        let map = fst::Map::new(Bytes(std::sync::Arc::clone(&data.0), HEADER_LEN))
            .map_err(|_| BigramError::BadBody)?;
        Ok(Bigram {
            _file: file,
            data,
            header,
            map,
        })
    }

    /// 训练所用词库的 CRC（[`BigramHeader::dict_crc32`]）。
    #[must_use = "查询结果需要被使用"]
    pub fn dict_crc32(&self) -> u32 {
        self.header.dict_crc32
    }

    /// 文件里存了多少对转移。
    #[must_use = "查询结果需要被使用"]
    pub fn pairs(&self) -> u64 {
        self.header.pair_count
    }

    /// 文件字节数。
    #[must_use = "查询结果需要被使用"]
    pub fn file_len(&self) -> usize {
        self.data.as_ref().len()
    }

    /// 查一对转移存了多少量化增益（`bonus × [`QUANT_SCALE`] 取整）；没存过返回 `None`。
    ///
    /// 这是 [`Transition`] 的底层实现，也是给测试与 `ime-dict-tool` 抽查用的"看得见的查表"。
    #[must_use = "查询结果需要被使用"]
    pub fn quantized_bonus(&self, left: WordRef, right: WordRef) -> Option<u32> {
        let mut key = [0u8; KEY_LEN];
        pair_key(left, right, &mut key);
        let raw = self.map.get(key)?;
        u32::try_from(raw).ok()
    }
}

impl Transition for Bigram {
    /// 存了多少增益就减多少代价（**负代价 = 奖励**）；没被见证的 pair 一律 0，
    /// 即"退回阶段 3 已验收的 unigram 行为"，绝不因为缺数据而惩罚一条边。
    ///
    /// 零堆分配：10 字节键在栈上拼，`Map::get` 返回 `Option<u64>`。
    fn transition_cost(&self, prev: Option<WordRef>, cur: WordRef) -> Cost {
        let Some(prev) = prev else {
            return 0.0;
        };
        // 量化值是 `bonus * QUANT_SCALE` 的整数，还原回 ln 域就是一次除法。
        // 不套 [`Bigram::quantized_bonus`] 是为了让"拼键 + 取表"留在同一个内联单元里，
        // 少一层 Option 与一次多余的 u64→u32 往返。
        let mut key = [0u8; KEY_LEN];
        pair_key(prev, cur, &mut key);
        let Some(raw) = self.map.get(key) else {
            return 0.0;
        };
        // 超出 u32 只可能是坏文件（`open` 已验 CRC，到这里不可能发生），按 0 处理而不是 panic。
        let Ok(quantized) = u32::try_from(raw) else {
            return 0.0;
        };
        -(f64::from(quantized) / f64::from(QUANT_SCALE)) as Cost
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dict::crc32;

    const DICT_CRC: u32 = 0x1234_5678;

    /// `((左 base, 左序号), (右 base, 右序号), 量化增益)`。
    type Pair = ((u32, u8), (u32, u8), u32);

    /// 造一份最小 `.bgram`：pairs = `((左坐标, 右坐标), 量化增益)`。
    ///
    /// 训练器在 `ime-dict-tool`（运行时不链接它），所以这里手写文件，
    /// 顺带把 [`BigramHeader::write`] 与 [`pair_key`] 这两处格式定义单独钉住。
    fn write_bgram(name: &str, pairs: &[Pair]) -> std::path::PathBuf {
        let mut rows: Vec<([u8; KEY_LEN], u64)> = pairs
            .iter()
            .map(|((lb, li), (rb, ri), v)| {
                let mut key = [0u8; KEY_LEN];
                pair_key(
                    WordRef {
                        base: *lb,
                        index: *li,
                    },
                    WordRef {
                        base: *rb,
                        index: *ri,
                    },
                    &mut key,
                );
                (key, u64::from(*v))
            })
            .collect();
        rows.sort_unstable();
        let mut builder = fst::MapBuilder::memory();
        for (key, value) in &rows {
            builder
                .insert(key.as_slice(), *value)
                .expect("键已排序且不重复");
        }
        let body = builder.into_map().into_fst().as_bytes().to_vec();
        let header = BigramHeader {
            format_version: FORMAT_VERSION,
            pair_count: rows.len() as u64,
            dict_crc32: DICT_CRC,
            body_crc32: crc32(&body),
            header_crc32: 0,
        };
        let path =
            std::env::temp_dir().join(format!("ime-bigram-{}-{name}.bgram", std::process::id()));
        let mut file = vec![0u8; HEADER_LEN];
        header.write(&mut file);
        file.extend_from_slice(&body);
        std::fs::write(&path, &file).expect("临时 bigram 可写");
        path
    }

    fn wr(base: u32, index: u8) -> WordRef {
        WordRef { base, index }
    }

    #[test]
    fn header_roundtrip_and_rejects_tampering() {
        let body = vec![7u8; 64];
        let header = BigramHeader {
            format_version: FORMAT_VERSION,
            pair_count: 512,
            dict_crc32: DICT_CRC,
            body_crc32: crc32(&body),
            header_crc32: 0,
        };
        let mut bytes = Vec::new();
        header.write(&mut bytes);
        assert_eq!(bytes.len(), HEADER_LEN);
        let back = BigramHeader::parse(&bytes).expect("可解析");
        assert_eq!(back.pair_count, 512);
        assert_eq!(back.dict_crc32, DICT_CRC);
        assert_eq!(back.body_crc32, header.body_crc32);
        assert_ne!(back.header_crc32, 0, "write 必须自己把 header CRC 填上");

        // 改一个字节（哪怕在 CRC 之后）就必须被 header CRC 拦住。
        for at in [0x08, 0x10, 0x18, 0x30] {
            let mut bad = bytes.clone();
            bad[at] ^= 0x01;
            assert!(
                BigramHeader::parse(&bad).is_err(),
                "偏移 {at} 被改动后 header CRC 竟然还通过"
            );
        }
        let mut bad = bytes.clone();
        bad[0x00] ^= 0xFF;
        assert!(matches!(
            BigramHeader::parse(&bad),
            Err(BigramError::BadMagic)
        ));
        let mut bad = bytes.clone();
        bad[VERSION_AT..VERSION_AT + 4].copy_from_slice(&9u32.to_le_bytes());
        assert!(matches!(
            BigramHeader::parse(&bad),
            Err(BigramError::UnsupportedVersion { found: 9 })
        ));
        assert!(matches!(
            BigramHeader::parse(&bytes[..40]),
            Err(BigramError::TooShort { len: 40 })
        ));
    }

    #[test]
    fn open_rejects_wrong_dict_other_crc_and_missing_file() {
        let path = write_bgram("open", &[((1, 0), (2, 0), 1_234)]);
        let bytes = std::fs::read(&path).expect("可读");
        let bg = Bigram::open(&path, DICT_CRC).expect("同 CRC 应能打开");
        assert_eq!(bg.pairs(), 1);
        assert_eq!(bg.dict_crc32(), DICT_CRC);
        assert_eq!(bg.file_len(), bytes.len());
        drop(bg);

        // 词库换了、bigram 没重训：必须拒绝，不能静默给错误排序。
        assert!(matches!(
            Bigram::open(&path, 0xDEAD_BEEF),
            Err(BigramError::DictMismatch {
                trained_on: DICT_CRC,
                expected: 0xDEAD_BEEF
            })
        ));

        // body 被改一个字节：body CRC 拦住。
        let tampered =
            std::env::temp_dir().join(format!("ime-bigram-tamper-{}.bgram", std::process::id()));
        let mut bad = bytes.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0x01;
        std::fs::write(&tampered, &bad).expect("可写");
        assert!(matches!(
            Bigram::open(&tampered, DICT_CRC),
            Err(BigramError::BodyCrcMismatch { .. })
        ));

        // 只有 header、body 空但 CRC 全对：pair_count>0 而 body 不足一个最小 fst ⇒ 截断。
        let empty =
            std::env::temp_dir().join(format!("ime-bigram-empty-{}.bgram", std::process::id()));
        let mut header_only = vec![0u8; HEADER_LEN];
        BigramHeader {
            format_version: FORMAT_VERSION,
            pair_count: 3,
            dict_crc32: DICT_CRC,
            body_crc32: crc32(&[]),
            header_crc32: 0,
        }
        .write(&mut header_only);
        std::fs::write(&empty, &header_only).expect("可写");
        assert!(
            matches!(
                Bigram::open(&empty, DICT_CRC),
                Err(BigramError::BodyTruncated { .. })
            ),
            "空 body 必须报错而不是留到按键路径上"
        );

        // 文件不存在：IO 错误，不 panic。
        assert!(matches!(
            Bigram::open(Path::new("/nonexistent/ime-bgram.bgram"), DICT_CRC),
            Err(BigramError::Io(_))
        ));
        std::fs::remove_file(&path).expect("临时文件可删");
        std::fs::remove_file(&tampered).expect("临时文件可删");
        std::fs::remove_file(&empty).expect("临时文件可删");
    }

    /// 方案要求的红线用例：**没被见证的 pair 必须等于 0**，也就是完全退回今天的
    /// unigram 行为。任何"缺数据就惩罚"的实现都会在这里红。
    #[test]
    fn bigram_never_penalises_unseen_pairs() {
        let path = write_bgram(
            "unseen",
            &[
                ((10, 0), (20, 3), 1),
                ((10, 0), (20, 4), 4_000),
                ((11, 255), (0, 0), 900),
            ],
        );
        let bg = Bigram::open(&path, DICT_CRC).expect("可打开");
        let cur = wr(99, 9);
        // 句首没有前驱：一律 0。
        assert_eq!(bg.transition_cost(None, cur), 0.0);
        // 完全没见过的 (左, 右)：0，既不加也不减。
        assert_eq!(bg.transition_cost(Some(wr(1, 1)), cur), 0.0);
        assert_eq!(bg.transition_cost(Some(cur), wr(1, 1)), 0.0);
        // 左半边见过、右半边换了：仍然 0（pair 是精确匹配，不做前缀回退）。
        assert_eq!(
            bg.transition_cost(Some(wr(10, 0)), wr(20, 9)),
            0.0,
            "同一 left 下的未知 right 必须回退到 0"
        );
        // 见过的 pair 只可能是奖励（≤ 0），且不超过 [`crate::score::DEFAULT_BIGRAM_CAP`]。
        for (left, right, want) in [
            (wr(10, 0), wr(20, 3), 1u32),
            (wr(10, 0), wr(20, 4), 4_000),
            (wr(11, 255), wr(0, 0), 900),
        ] {
            let got = bg.transition_cost(Some(left), right);
            assert!(got <= 0.0, "见过的 pair 绝不能是正代价：{got}");
            assert!(
                got >= -crate::score::DEFAULT_BIGRAM_CAP,
                "{got} 超出了 bigram 奖励上限 {}",
                crate::score::DEFAULT_BIGRAM_CAP
            );
            assert_eq!(bg.quantized_bonus(left, right), Some(want));
        }
        drop(bg);
        std::fs::remove_file(&path).expect("临时文件可删");
    }

    #[test]
    fn pair_key_ordering_is_the_numeric_order_of_coordinates() {
        // fst 要求键严格递增；训练器靠"按坐标数值序排"来保证，这条把约定钉住。
        let mut a = [0u8; KEY_LEN];
        let mut b = [0u8; KEY_LEN];
        pair_key(wr(1, 0), wr(0, 255), &mut a);
        pair_key(wr(1, 1), wr(0, 0), &mut b);
        assert!(a < b, "left.index 的权重必须高于 right 的任何字段");
        pair_key(wr(2, 0), wr(0, 0), &mut b);
        assert!(a < b, "left.base 是最高位");
        assert_eq!(
            pair_from_key(&a),
            Some((wr(1, 0), wr(0, 255))),
            "编解码必须互逆"
        );
        assert_eq!(pair_from_key(&a[..9]), None, "键长不对要返回 None");
    }
}
