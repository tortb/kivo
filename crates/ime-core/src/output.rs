//! 引擎输出：preedit、候选页与上屏文本。

use crate::buffer::InlineStr;
use crate::candidate::CandidatePage;

/// preedit（待确认拼音串）的最大字节数。
///
/// 128 字节足够容纳 20 个音节的连续输入（`zhuangkuai` 这类长音节 10 字节，
/// 20 × 10 = 200 > 128，因此实际以「拼音串」而非「键串」存放：
/// 分隔音节用单引号，均值约 6 字节/音节）。超出上限时引擎应拒绝继续追加按键
/// 并保持当前状态（阶段 3 决定具体策略）。
pub const MAX_PREEDIT_BYTES: usize = 128;

/// 组合中的拼音串显示状态。
#[derive(Clone, Copy, Debug, Default)]
pub struct Preedit {
    /// preedit 文本；无组合时为空。
    pub text: InlineStr<MAX_PREEDIT_BYTES>,
    /// 光标位置，单位**字节**（相对 `text` 起点，0..=text.len()）。
    ///
    /// 选字节而非码点：引擎的编辑操作都按字节推进，避免热路径上的 `chars().count()`。
    /// 需要码点下标时用 [`Preedit::caret_chars`]（仅前端绘制路径调用）。
    pub caret_bytes: u16,
}

impl Preedit {
    /// 空 preedit。
    pub const EMPTY: Self = Self {
        text: InlineStr::EMPTY,
        caret_bytes: 0,
    };

    /// 是否处于组合输入状态。
    pub fn is_active(&self) -> bool {
        !self.text.is_empty()
    }

    /// 整体替换文本并把光标移到末尾；超长时返回 `false` 且状态不变。
    pub fn set_text_at_end(&mut self, s: &str) -> bool {
        if self.text.set_str(s) {
            self.caret_bytes = s.len() as u16;
            true
        } else {
            false
        }
    }

    /// 光标的码点下标（供候选窗绘制使用）。
    pub fn caret_chars(&self) -> usize {
        let cut = (self.caret_bytes as usize).min(self.text.len());
        self.text.as_str()[..cut].chars().count()
    }
}

/// 一次 [`ImeEngine::process_key`](crate::ImeEngine::process_key) 的结果。
///
/// 结构整体约 1.3 KB，全部内联，返回时只有栈拷贝、没有堆分配
/// （[`EngineOutput::commit`] 例外，见该字段文档）。
#[derive(Clone, Debug)]
pub struct EngineOutput {
    /// 引擎是否消费本次按键。
    ///
    /// `false` 表示**直通**：前端必须把按键原样交还应用（总 Spec 0.2 第 1 条）。
    /// 任何内部错误、超时、不认识按键都必须走 `false`，绝不允许吞键。
    pub consumed: bool,
    /// 当前 preedit 状态；`consumed == false` 时必须为 [`Preedit::EMPTY`]。
    pub preedit: Preedit,
    /// 当前首页候选；`consumed == false` 时必须为空页。
    ///
    /// 一次按键只刷新首页（阶段 3），翻页时再计算后续页。
    pub candidates: CandidatePage,
    /// 需要上屏的文本；`Some` 时前端必须**恰好提交一次**（阶段 6 第 5 条）。
    ///
    /// 生命周期：本次调用内有效，提交后即失效。
    ///
    /// # 关于堆分配
    ///
    /// 本字段是 `Option<String>`（总 Spec 阶段 1 接口原样），因此选词/上屏那一次调用
    /// 会有一次堆分配。稳态连打（不选词）时本字段恒为 `None`，不产生分配，
    /// 阶段 3 的「稳态零分配」断言以此为测量口径；若要把上屏也做成零分配，
    /// 需要把本字段改成定长内联缓冲，那是对 Spec 接口的改动，已在
    /// `docs/phase-1.md` 的「已知问题」中登记等待确认。
    pub commit: Option<String>,
}

impl EngineOutput {
    /// 直通输出：不消费按键、无 preedit、无候选、无上屏。
    ///
    /// 这是所有降级路径（不认识按键、内部错误、panic 兜底）的**唯一**合法返回值。
    pub fn passthrough() -> Self {
        Self {
            consumed: false,
            preedit: Preedit::EMPTY,
            candidates: CandidatePage::EMPTY,
            commit: None,
        }
    }

    /// 已消费按键但无任何显示变化（例如吞掉一个松开事件）。
    pub fn consumed_noop() -> Self {
        Self {
            consumed: true,
            ..Self::passthrough()
        }
    }
}

impl Default for EngineOutput {
    fn default() -> Self {
        Self::passthrough()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::candidate::{Candidate, CandidateKind};
    use core::mem::size_of;

    #[test]
    fn passthrough_never_consumes() {
        let out = EngineOutput::passthrough();
        assert!(!out.consumed);
        assert!(!out.preedit.is_active());
        assert!(out.candidates.visible().is_empty());
        assert!(out.commit.is_none());
        assert!(
            size_of::<EngineOutput>() < 4096,
            "EngineOutput 必须是可整份拷贝的小结构"
        );
    }

    #[test]
    fn preedit_caret_units() {
        let mut p = Preedit::EMPTY;
        // "nü" 里 ü 占两个字节，用 ASCII 便于断言。
        assert!(p.set_text_at_end("ni hao"));
        assert_eq!(p.caret_bytes as usize, 6);
        assert_eq!(p.caret_chars(), 6);
        p.text.set_str("你好");
        p.caret_bytes = 3;
        assert_eq!(p.caret_chars(), 1);
        p.caret_bytes = 999;
        assert_eq!(p.caret_chars(), 2);
    }

    #[test]
    fn output_roundtrip_with_candidates() {
        let mut out = EngineOutput::passthrough();
        out.consumed = true;
        out.preedit.set_text_at_end("nihao");
        out.candidates
            .push(Candidate::new("你好", "ni hao", CandidateKind::Phrase));
        out.candidates.set_paging(0, 12, true, false);
        assert_eq!(out.candidates.visible().len(), 1);
        assert!(out.candidates.has_next);
        assert_eq!(out.preedit.text.as_str(), "nihao");
    }

    #[test]
    fn oversized_preedit_is_refused() {
        let mut p = Preedit::EMPTY;
        let too_long = "a".repeat(MAX_PREEDIT_BYTES + 1);
        assert!(!p.set_text_at_end(&too_long));
        assert_eq!(p.caret_bytes, 0);
        assert!(p.text.is_empty());
    }
}
