//! 候选词条与候选页。

use crate::buffer::InlineStr;

/// 单条候选文本的容量上限（字节）。
///
/// 96 字节 = 32 个汉字，足以容纳阶段 3 的整句候选（20 音节整句一般不超过 20 字）。
/// 超出的内容在写入时按整字截断（[`crate::InlineStr::push_truncated`]），
/// 前端渲染时还需按主题再做一次视觉截断（阶段 7）。
pub const MAX_CANDIDATE_BYTES: usize = 96;

/// 候选右侧注释（拼音、词频提示等）的容量上限（字节）。
pub const MAX_COMMENT_BYTES: usize = 24;

/// 一页候选的最大条数。
///
/// 固定为 9：与「数字键 1..9 选词」的按键容量一致（阶段 3），
/// 因此一页候选可以全部用键盘直达，不需要先翻页再选词。
/// 实际显示条数由配置决定（默认 7，阶段 8），本容量只是零分配上界。
pub const MAX_CANDIDATES_PER_PAGE: usize = 9;

/// 候选类型。引擎据此决定排序与前端样式（例如单字带拼音注释）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CandidateKind {
    /// 整句最优转换（阶段 3 的 Viterbi 结果）。
    Sentence,
    /// 词组。
    Phrase,
    /// 单个汉字。
    SingleChar,
    /// 用户词（阶段 5 的学习结果）。
    User,
}

/// 一条候选。
///
/// 生命周期：仅在返回它的这一次 [`EngineOutput`](crate::EngineOutput) 内有效；
/// 下一次按键后内容可能完全改变。前端若需要跨帧保留（例如绘制动画）必须自行克隆。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    /// 候选文本（要上屏的内容）。
    pub text: InlineStr<MAX_CANDIDATE_BYTES>,
    /// 右侧注释：拼音、多音提示等；可以为空。
    pub comment: InlineStr<MAX_COMMENT_BYTES>,
    /// 类型。
    pub kind: CandidateKind,
}

impl Candidate {
    /// 空白候选，用作 [`CandidatePage::items`] 的填充值。
    pub const EMPTY: Self = Self {
        text: InlineStr::EMPTY,
        comment: InlineStr::EMPTY,
        kind: CandidateKind::Phrase,
    };

    /// 构造候选；任一部分超长时按整字截断，绝不丢弃整条候选。
    pub fn new(text: &str, comment: &str, kind: CandidateKind) -> Self {
        let mut c = Self::EMPTY;
        c.kind = kind;
        c.text.push_truncated(text);
        c.comment.push_truncated(comment);
        c
    }
}

impl core::fmt::Debug for Candidate {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "Candidate({:?}, comment={:?}, {:?})",
            self.text.as_str(),
            self.comment.as_str(),
            self.kind
        )
    }
}

/// 一页候选及其分页元数据。
///
/// 定长内联存储（[`MAX_CANDIDATES_PER_PAGE`] 个槽位），因此本类型是 `Copy`，
/// 每次按键返回它只产生一次约 1.1 KB 的栈拷贝，无堆分配。
#[derive(Clone, Copy)]
pub struct CandidatePage {
    /// 槽位数组；只有 `0..len` 有效。
    pub items: [Candidate; MAX_CANDIDATES_PER_PAGE],
    /// 本页有效条数。
    pub len: u8,
    /// 当前页序号，从 0 开始。
    pub page_index: u32,
    /// 候选总数（所有页之和），用于前端翻页指示。
    pub total_candidates: u32,
    /// 是否存在下一页。
    pub has_next: bool,
    /// 是否存在上一页。
    pub has_prev: bool,
    /// 本屏高亮第几项（**页内序号**，0 起）。
    ///
    /// 为什么放在页上而不是 `EngineOutput` 上：高亮本来就是"这一屏"的属性，
    /// 放这里 ⇒ 前端已有的 `candidates` 通路自动带上它，渲染层不需要第二条数据通道；
    /// 也就不用改 `EngineOutput` 那 12 处字面量（决策 **D28=A**）。
    pub selected: u32,
}

impl CandidatePage {
    /// 空页。
    pub const EMPTY: Self = Self {
        items: [Candidate::EMPTY; MAX_CANDIDATES_PER_PAGE],
        len: 0,
        page_index: 0,
        total_candidates: 0,
        has_next: false,
        has_prev: false,
        selected: 0,
    };

    /// 清空候选内容（分页元数据一并复位）。
    pub fn clear(&mut self) {
        *self = Self::EMPTY;
    }

    /// 可见候选切片。
    pub fn visible(&self) -> &[Candidate] {
        &self.items[..usize::from(self.len)]
    }

    /// 追加一条候选；槽位已满时返回 `false` 且不修改自身。
    pub fn push(&mut self, c: Candidate) -> bool {
        let n = usize::from(self.len);
        if n >= MAX_CANDIDATES_PER_PAGE {
            return false;
        }
        self.items[n] = c;
        self.len = (n + 1) as u8;
        true
    }

    /// 设置分页元数据。
    pub fn set_paging(&mut self, page_index: u32, total: u32, has_next: bool, has_prev: bool) {
        self.page_index = page_index;
        self.total_candidates = total;
        self.has_next = has_next;
        self.has_prev = has_prev;
    }
}

impl Default for CandidatePage {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl core::fmt::Debug for CandidatePage {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CandidatePage")
            .field("items", &self.visible())
            .field("page_index", &self.page_index)
            .field("total_candidates", &self.total_candidates)
            .field("has_next", &self.has_next)
            .field("has_prev", &self.has_prev)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_and_visible() {
        let mut page = CandidatePage::EMPTY;
        assert!(page.push(Candidate::new("你好", "ni hao", CandidateKind::Phrase)));
        assert_eq!(page.visible().len(), 1);
        assert_eq!(page.visible()[0].text.as_str(), "你好");
        assert_eq!(page.visible()[0].comment.as_str(), "ni hao");
        for _ in 0..(MAX_CANDIDATES_PER_PAGE - 1) {
            assert!(page.push(Candidate::new("你", "ni", CandidateKind::SingleChar)));
        }
        assert_eq!(page.visible().len(), MAX_CANDIDATES_PER_PAGE);
        assert!(!page.push(Candidate::new("满", "", CandidateKind::Phrase)));
        assert_eq!(page.visible().len(), MAX_CANDIDATES_PER_PAGE);
    }

    #[test]
    fn long_candidate_is_truncated_not_dropped() {
        let long =
            "这个候选文本非常长远远超过了九十六个字节所以一定会被截断掉这是必然的结果因为容量有限";
        let c = Candidate::new(long, "超长的注释内容同样会被截断", CandidateKind::Sentence);
        assert_eq!(c.text.len(), MAX_CANDIDATE_BYTES);
        assert_eq!(c.comment.len(), MAX_COMMENT_BYTES);
        // 截断必须落在码点边界上。
        assert!(core::str::from_utf8(c.text.as_bytes()).is_ok());
        assert!(core::str::from_utf8(c.comment.as_bytes()).is_ok());
        assert!(long.starts_with(c.text.as_str()));
    }

    #[test]
    fn paging_metadata() {
        let mut page = CandidatePage::EMPTY;
        page.set_paging(2, 41, true, true);
        assert_eq!(page.page_index, 2);
        assert_eq!(page.total_candidates, 41);
        assert!(page.has_next && page.has_prev);
        page.clear();
        assert_eq!(page.len, 0);
        assert!(!page.has_next);
    }

    #[test]
    fn page_is_copy_and_stays_on_the_stack() {
        fn takes_copy<T: Copy>(_: T) {}
        takes_copy(CandidatePage::EMPTY);
    }
}
