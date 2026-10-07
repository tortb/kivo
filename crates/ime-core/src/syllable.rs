//! 拼音音节表与规范化（总 Spec 阶段 2 第 3 条：独立常量模块，供阶段 3 切分使用）。
//!
//! 表内容由 `scripts/gen_syllable_table.py` 从 rime-ice 的实测音节集合生成，
//! 再补上数据里没有、但 Spec 点名的边缘音节 `ê`、`hng`。
//!
//! 书写约定：rime-ice 用 `v` 表示 `ü`（`lv`、`nve`），本表沿用该写法；
//! [`normalize`] 负责把用户或外部数据里的 `lü/lǖ/nǚ/nue` 等变体折叠到表内形式，
//! 因此阶段 3 的切分只需要处理 ASCII。

use crate::syllable_table::{MAX_SYLLABLE_BYTES, SYLLABLES};

/// 音节 id。`u16` 足够（当前 418 个），且会被写进二进制词库；
/// 换表必须重新构建词库文件（[`crate::dict::Dict::open`] 会校验音节数量）。
pub type SylId = u16;

/// 全部合法音节，按字典序排列，下标即 [`SylId`]。
pub const ALL: &[&str] = SYLLABLES;

/// 音节总数。
pub const COUNT: usize = SYLLABLES.len();

/// 单个音节的字节上限。
pub const MAX_BYTES: usize = MAX_SYLLABLE_BYTES;

/// id → 音节文本。
#[must_use = "查询结果需要被使用"]
pub fn text_of(id: SylId) -> Option<&'static str> {
    ALL.get(usize::from(id)).copied()
}

/// 规范化写法 → id。表已按字典序排列（由测试固定），故用二分查找。
#[must_use = "查询结果需要被使用"]
pub fn id_of(syllable: &str) -> Option<SylId> {
    ALL.binary_search(&syllable)
        .ok()
        .and_then(|i| u16::try_from(i).ok())
}

/// 是否合法音节（含 `ü` 变体写法）。
#[must_use = "判定结果需要被使用"]
pub fn is_valid(raw: &str) -> bool {
    let mut buf = [0u8; MAX_BYTES];
    normalize(raw, &mut buf)
        .and_then(|n| core::str::from_utf8(&buf[..n]).ok())
        .and_then(id_of)
        .is_some()
}

/// 音节的第一个字母，供简拼索引使用（表内音节都是小写 ASCII，`ê` 例外按首字节）。
#[must_use = "查询结果需要被使用"]
pub fn first_letter(id: SylId) -> Option<u8> {
    text_of(id).and_then(|s| s.as_bytes().first().copied())
}

/// 把一个码点折叠成表内 ASCII 字节；`None` 表示不折叠（原样保留 UTF-8）。
///
/// 覆盖带调元音（`ǖ/ē/ī/ō/ū` 及声调变体）与大小写；`ê` **故意不折叠**，
/// 因为它是表内独立的音节。
fn fold_char(c: char) -> Option<u8> {
    if c.is_ascii_alphabetic() {
        return Some(c.to_ascii_lowercase() as u8);
    }
    match c {
        // ü 的一切写法都归到 v（rime-ice 约定）
        'ü' | 'Ü' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' | 'Ǖ' | 'Ǘ' | 'Ǚ' | 'Ǜ' => Some(b'v'),
        'ā' | 'á' | 'ǎ' | 'à' => Some(b'a'),
        'ē' | 'é' | 'ě' | 'è' => Some(b'e'),
        'ī' | 'í' | 'ǐ' | 'ì' => Some(b'i'),
        'ō' | 'ó' | 'ǒ' | 'ò' => Some(b'o'),
        'ū' | 'ú' | 'ǔ' | 'ù' => Some(b'u'),
        _ => None,
    }
}

/// 把外部写法规范化成表内字节形式，写入 `out` 并返回长度。
///
/// 规则见 [`fold_char`]；其他码点（如 `ê`）保留原 UTF-8 字节。
/// 空输入或超出 [`MAX_BYTES`] 返回 `None`，且 `out` 内容无意义。
pub fn normalize(raw: &str, out: &mut [u8; MAX_BYTES]) -> Option<usize> {
    for b in out.iter_mut() {
        *b = 0;
    }
    let mut n = 0usize;
    for ch in raw.chars() {
        if let Some(byte) = fold_char(ch) {
            if n >= MAX_BYTES {
                return None;
            }
            out[n] = byte;
            n += 1;
            continue;
        }
        let mut tmp = [0u8; 4];
        let bytes = ch.encode_utf8(&mut tmp).as_bytes();
        if n + bytes.len() > MAX_BYTES {
            return None;
        }
        out[n..n + bytes.len()].copy_from_slice(bytes);
        n += bytes.len();
    }
    if n == 0 {
        return None;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norm(s: &str) -> Option<String> {
        let mut buf = [0u8; MAX_BYTES];
        normalize(s, &mut buf)
            .map(|n| String::from_utf8(buf[..n].to_vec()).expect("规范化结果是 UTF-8"))
    }

    #[test]
    fn table_is_sorted_and_ascii_except_edge_cases() {
        assert!(
            ALL.windows(2).all(|w| w[0] < w[1]),
            "音节表必须有序，否则 id_of 的二分失效"
        );
        assert!(ALL.iter().all(|s| !s.is_empty() && s.len() <= MAX_BYTES));
        // Spec 点名的边缘情况
        for need in ["ng", "ê", "hng", "lv", "nv", "lve", "nve", "hm", "m", "n"] {
            assert!(ALL.contains(&need), "音节表缺少 {need}");
        }
    }

    #[test]
    fn id_roundtrip_is_bijective() {
        for (i, s) in ALL.iter().enumerate() {
            let id = u16::try_from(i).expect("id 落在 u16 内");
            assert_eq!(text_of(id), Some(*s));
            assert_eq!(id_of(s), Some(id), "{s} 应当反查回同一个 id");
        }
        assert_eq!(id_of("bzhuang"), None);
        assert_eq!(text_of(60_000), None);
    }

    #[test]
    fn normalize_folds_umlaut_and_case() {
        assert_eq!(norm("lü").as_deref(), Some("lv"));
        assert_eq!(norm("LÜ").as_deref(), Some("lv"));
        assert_eq!(norm("nǖe").as_deref(), Some("nve"));
        assert_eq!(norm("ZHONG").as_deref(), Some("zhong"));
        assert_eq!(norm("ê").as_deref(), Some("ê"));
        assert_eq!(norm(""), None);
        assert_eq!(norm("zhuang"), Some("zhuang".to_string()));
        // 超过 7 字节的输入必须拒绝而不是截断
        assert_eq!(norm("lv.lv.lv"), None);
    }

    #[test]
    fn normalized_forms_resolve_to_ids() {
        for raw in ["lü", "LV", "nǖe", "nv"] {
            assert!(is_valid(raw), "{raw} 应当是合法音节的变体写法");
        }
        assert!(!is_valid("ngg"));
        assert!(!is_valid("q"));
    }

    #[test]
    fn first_letter_for_initials() {
        assert_eq!(first_letter(id_of("zhong").unwrap()), Some(b'z'));
        assert_eq!(first_letter(id_of("lv").unwrap()), Some(b'l'));
        assert_eq!(first_letter(id_of("ai").unwrap()), Some(b'a'));
        assert_eq!(first_letter(60_000), None);
    }
}
