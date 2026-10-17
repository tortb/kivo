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

/// 一屏候选渲染所需的最小信息：候选页 + 是否需要拼音注释。
///
/// 阶段 1 只提供类型接线检查，绘制逻辑在阶段 7。
#[derive(Clone, Copy, Debug)]
pub struct LayoutRequest {
    /// 要显示的候选页。
    pub page: CandidatePage,
    /// 是否绘制拼音注释（阶段 7 的可选项）。
    pub show_comment: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_request_carries_a_copyable_page() {
        let req = LayoutRequest {
            page: CandidatePage::EMPTY,
            show_comment: true,
        };
        let same = req;
        assert_eq!(same.page.len, 0);
        assert!(same.show_comment);
    }
}
