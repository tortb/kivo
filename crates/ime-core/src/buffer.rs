//! 内联固定容量文本缓冲：热路径零堆分配的基础设施。

use core::fmt;

/// 内联定长 UTF-8 文本，容量 `N` 字节，**永不堆分配**。
///
/// # 不变量
///
/// 1. `0..len` 区间的字节始终是合法 UTF-8；
/// 2. `bytes[len..N]` 的内容无意义（可能为旧数据的残留），只有 `len` 之前的字节属于本字符串；
/// 3. 所有写入路径（[`InlineStr::try_push_str`]、[`InlineStr::try_push_char`]、
///    [`InlineStr::set_str`]、[`InlineStr::push_truncated`]）都会校验容量并维持不变量 1；
///    容量不足时缓冲区**保持原样**并返回 `false`（截断写入除外）。
///
/// 因为本类型不含 `unsafe`，[`InlineStr::as_str`] 每次读取都会重新做 UTF-8 校验。
/// 对于 `N ≤ 128` 的缓冲区，这一代价是纳秒级，可接受。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct InlineStr<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

/// 空缓冲区的常量初始值，可用于 `const` 上下文。
pub const fn empty_str<const N: usize>() -> InlineStr<N> {
    InlineStr {
        bytes: [0; N],
        len: 0,
    }
}

impl<const N: usize> InlineStr<N> {
    /// 空缓冲区。
    pub const EMPTY: Self = empty_str();

    /// 空缓冲区（容量 `N`）。
    pub const fn new() -> Self {
        Self::EMPTY
    }

    /// 容量上限（字节）。
    pub const fn capacity(&self) -> usize {
        N
    }

    /// 当前字节长度。
    pub const fn len(&self) -> usize {
        self.len
    }

    /// 是否为空。
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 当前内容的字节切片（仅含有效部分）。
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    /// 当前内容的 `&str`。
    ///
    /// 若不变量 1 被破坏则 panic；本模块的所有写入路径都保证不会发生，
    /// 单元测试 `invariant_utf8` 覆盖之。
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).expect("ime-core: InlineStr 内部字节必须是合法 UTF-8")
    }

    /// 清空内容（保留容量）。
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// 整体替换内容；容量不足时返回 `false` 且不修改自身。
    pub fn set_str(&mut self, s: &str) -> bool {
        let raw = s.as_bytes();
        if raw.len() > N {
            return false;
        }
        self.bytes[..raw.len()].copy_from_slice(raw);
        self.len = raw.len();
        true
    }

    /// 追加一段文本；容量不足时返回 `false` 且不修改自身。
    pub fn try_push_str(&mut self, s: &str) -> bool {
        let raw = s.as_bytes();
        if self.len + raw.len() > N {
            return false;
        }
        self.bytes[self.len..self.len + raw.len()].copy_from_slice(raw);
        self.len += raw.len();
        true
    }

    /// 追加一个码点；容量不足时返回 `false` 且不修改自身。
    pub fn try_push_char(&mut self, c: char) -> bool {
        let mut tmp = [0u8; 4];
        self.try_push_str(c.encode_utf8(&mut tmp))
    }

    /// 追加最多能容纳的整字前缀，返回实际写入的字节数。
    ///
    /// 截断只会发生在 UTF-8 码点边界上，绝不写入半个汉字。
    pub fn push_truncated(&mut self, s: &str) -> usize {
        let mut written = 0usize;
        for c in s.chars() {
            let size = c.len_utf8();
            if self.len + written + size > N {
                break;
            }
            let mut tmp = [0u8; 4];
            let encoded = c.encode_utf8(&mut tmp).as_bytes();
            let at = self.len + written;
            self.bytes[at..at + size].copy_from_slice(encoded);
            written += size;
        }
        self.len += written;
        written
    }

    /// 删除最后一个码点，返回被删除的字符；空缓冲区返回 `None`。
    pub fn try_pop_char(&mut self) -> Option<char> {
        if self.len == 0 {
            return None;
        }
        // UTF-8 前导字节特征：连续跳过 10xxxxxx（continuation byte）。
        let mut start = self.len - 1;
        while start > 0 && (self.bytes[start] & 0xC0) == 0x80 {
            start -= 1;
        }
        let ch = self.as_str()[start..self.len]
            .chars()
            .next()
            .expect("ime-core: 前导字节到 len 之间必然构成一个合法码点");
        self.len = start;
        Some(ch)
    }

    /// 码点个数（非字节数）。
    pub fn char_count(&self) -> usize {
        self.as_str().chars().count()
    }
}

impl<const N: usize> Default for InlineStr<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> fmt::Debug for InlineStr<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

impl<const N: usize> fmt::Display for InlineStr<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invariant_utf8() {
        let mut b: InlineStr<8> = InlineStr::new();
        assert!(b.try_push_str("你好"));
        assert_eq!(b.as_str(), "你好");
        assert_eq!(b.len(), 6);
        assert_eq!(b.char_count(), 2);
        assert_eq!(b.try_pop_char(), Some('好'));
        assert_eq!(b.as_str(), "你");
        assert_eq!(b.try_pop_char(), Some('你'));
        assert_eq!(b.try_pop_char(), None);
    }

    #[test]
    fn capacity_is_never_exceeded() {
        let mut b: InlineStr<4> = InlineStr::new();
        assert!(b.try_push_str("abc"));
        assert!(!b.try_push_str("de"));
        assert_eq!(b.as_str(), "abc");
        assert!(!b.try_push_char('é'));
        assert_eq!(b.as_str(), "abc");
        assert!(b.try_push_char('d'));
        assert_eq!(b.as_str(), "abcd");
        assert_eq!(b.len(), b.capacity());
    }

    #[test]
    fn truncation_snaps_to_char_boundary() {
        let mut b: InlineStr<7> = InlineStr::new();
        // 容量 7：只能放下 2 个汉字（6 字节），第 3 个放不下。
        assert_eq!(b.push_truncated("哈哈哈"), 6);
        assert_eq!(b.as_str(), "哈哈");
        b.clear();
        assert!(b.is_empty());
    }

    #[test]
    fn set_str_replaces_content() {
        let mut b: InlineStr<8> = InlineStr::new();
        assert!(b.set_str("世界"));
        assert_eq!(b.as_str(), "世界");
        assert!(!b.set_str("超过八个字节的内容测试"));
        assert_eq!(b.as_str(), "世界");
    }
}
