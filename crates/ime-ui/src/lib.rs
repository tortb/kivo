//! # ime-ui —— 候选窗的视图层：主题 token、布局、绘制。
//!
//! 职责边界只有一句：**把"这一屏该显示什么"画成像素**，不做任何输入决策。
//!
//! ```text
//! Snapshot（拼音 / 模式 / 候选页）
//!    → layout()  纯几何，单位是物理像素，可单测、可命中测试
//!    → Renderer::draw()  tiny-skia + cosmic-text，缓存排版与图标
//!    → Pixmap（预乘 RGBA，可直接送 wl_shm）
//! ```
//!
//! 三个前端（Wayland `input_popup_surface`、X11 自绘窗、IBus 面板）共用这一层，
//! 因此这里**不依赖任何协议 crate**，也**不读配置文件**（IO 在 `ime-config`）。
//!
//! 唯一反向依赖是 [`ime_core`] 的 `CandidatePage` / `InputMode`（纯数据）。

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod icons;
pub mod layout;
pub mod render;
pub mod svg;
pub mod text;
pub mod theme;

pub use layout::{Hit, ItemBox, Layout, Rect, Snapshot};
pub use render::Renderer;
pub use theme::{Colors, Fonts, Geometry, Motion, Rgba, Shadow, Theme, ThemeFile};

/// 从候选文本里截出一段能放进宽度的前缀（绘制层用，带省略号）。
///
/// 单独导出是因为 X11/IBus 两个前端也要同一套截断规则，避免"同一个词在两处被截得不一样"。
#[must_use]
pub fn truncate_for_width(text: &str, max_w: f32, size_px: f32) -> String {
    if max_w <= 0.0 {
        return String::new();
    }
    let mut width = 0.0f32;
    let mut out = String::new();
    // 省略号自己也要占位置：先给它留一个字宽，否则截完再加省略号会溢出去。
    let ellipsis = size_px * 0.6;
    for ch in text.chars() {
        let adv = if ch.is_ascii() {
            size_px * 0.6
        } else {
            size_px
        };
        if width + adv + ellipsis > max_w && !out.is_empty() {
            out.push('…');
            return out;
        }
        width += adv;
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_keeps_the_prefix_and_adds_an_ellipsis() {
        let out = truncate_for_width("中华人民共和国万岁", 40.0, 20.0);
        assert_eq!(out, "中…", "20px 的字，40px 只放得下一个再加省略号");
        assert_eq!(
            truncate_for_width("你好", 100.0, 20.0),
            "你好",
            "放得下就别动"
        );
        assert_eq!(truncate_for_width("abc", 0.0, 20.0), "");
    }
}
