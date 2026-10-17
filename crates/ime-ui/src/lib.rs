//! # ime-ui —— 候选窗渲染（骨架）
//!
//! 阶段 7 填充：`wl_shm` 缓冲、`tiny-skia` 绘制、`cosmic-text` 排字、字形缓存、
//! 双缓冲与 damage 提交、分数缩放、亮/暗主题。
//!
//! 这里只消费 [`ime_core`] 的输出类型，不做任何输入决策；
//! 允许被 Wayland 前端复用，**禁止**被 `ime-core` 反向依赖。

#![forbid(unsafe_code)]

use ime_core::CandidatePage;

/// 渲染层（阶段 7）。当前只有 R1 spike：证明排出来的字形像素真的进了 `Pixmap`。
pub mod render;
/// 主题与几何：数值全部来自 `docs/phase-6.md` §3 对参考图的实测。
pub mod theme;

/// 一屏候选渲染所需的最小信息：组合串 + 候选页 + 是否带拼音注释。
#[derive(Clone, Copy, Debug)]
pub struct LayoutRequest<'a> {
    /// 要显示的候选页。**高亮项在页上**（`page.selected`）：D28=A 之后它是引擎状态，
    /// 跟着候选页一起到渲染层，这里不再单独放一份，免得出现两个真相。
    pub page: CandidatePage,
    /// 当前组合串（preedit 胶囊里的那段文本）。
    pub preedit: &'a str,
    /// 是否绘制拼音注释（Spec 阶段 7 任务 5 的可选项）。
    pub show_comment: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_request_carries_a_copyable_page() {
        let req = LayoutRequest {
            page: CandidatePage::EMPTY,
            preedit: "",
            show_comment: true,
        };
        let same = req;
        assert_eq!(same.page.len, 0);
        assert!(same.show_comment);
    }
}
