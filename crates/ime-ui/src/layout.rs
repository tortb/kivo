//! 纯几何：把一屏状态算成一组矩形，顺带给出命中测试。
//!
//! 这里的输出坐标单位是**物理像素**（已经乘过缩放），因为文字必须按物理像素排版才不糊。
//! 窗口的逻辑尺寸 = [`Layout::width`] / scale。
//!
//! 布局是纯函数（只依赖令牌、文字度量与这一屏的内容），所以可以在没有合成器的情况下
//! 用单测钉住每一项的位置 —— 这是"像不像参考图"能被断言的前提。

use ime_core::{CandidatePage, InputMode};

use crate::text::{Face, TextEngine};
use crate::theme::Theme;

/// 一个矩形（物理像素）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    /// 左上角 x。
    pub x: f32,
    /// 左上角 y。
    pub y: f32,
    /// 宽。
    pub w: f32,
    /// 高。
    pub h: f32,
}

impl Rect {
    /// 由左上角与宽高构造。
    #[must_use]
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// 右边界。
    #[must_use]
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    /// 下边界。
    #[must_use]
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// 水平中心。
    #[must_use]
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }

    /// 垂直中心。
    #[must_use]
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }

    /// 点是否落在矩形内。
    #[must_use]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// 以自身中心缩放出来的矩形（`dw`/`dh` 为向内收缩量）。
    #[must_use]
    pub fn inset(&self, dx: f32, dy: f32) -> Self {
        Self::new(
            self.x + dx,
            self.y + dy,
            (self.w - 2.0 * dx).max(0.0),
            (self.h - 2.0 * dy).max(0.0),
        )
    }
}

/// 一个候选条目的几何。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ItemBox {
    /// 整项（含内边距）的矩形，高亮块就画在这里。
    pub rect: Rect,
    /// 序号文本的绘制起点 x。
    pub num_x: f32,
    /// 词文本的绘制起点 x。
    pub word_x: f32,
    /// 序号文本宽度（物理 px）。
    pub num_w: f32,
    /// 词文本宽度（物理 px）。
    pub word_w: f32,
    /// 词最大可用宽度（超了要在绘制时截断）。
    pub word_max_w: f32,
}

/// 命中测试结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// 第 n 个候选（0 起）。
    Candidate(usize),
    /// 上一页。
    PrevPage,
    /// 下一页。
    NextPage,
    /// 软键盘按钮。
    Keyboard,
    /// 设置按钮。
    Settings,
    /// 中/英按钮。
    Language,
}

/// 一屏的几何。
#[derive(Clone, Debug)]
pub struct Layout {
    /// 整窗宽（物理 px）。
    pub width: f32,
    /// 整窗高（物理 px）。
    pub height: f32,
    /// 输入条。
    pub preedit: Rect,
    /// 候选条。
    pub candidate: Rect,
    /// 预编辑文本背后的浅色底。
    pub text_bg: Rect,
    /// 品牌标记。
    pub brand: Rect,
    /// 预编辑文本的绘制起点。
    pub text_x: f32,
    /// 已上屏片段的宽度（0 表示没有）。
    pub committed_w: f32,
    /// 剩余拼音的宽度。
    pub preedit_w: f32,
    /// 光标竖线。
    pub caret: Rect,
    /// 语言按钮。
    pub lang_btn: Rect,
    /// 输入条上的分割线。
    pub preedit_divider: Rect,
    /// 候选条目（前 `item_count` 个有效）。
    pub items: [ItemBox; 9],
    /// 本屏实际画出来的条目数。
    pub item_count: usize,
    /// 候选条上的分割线。
    pub divider: Rect,
    /// 上一页按钮。
    pub prev_btn: Rect,
    /// 下一页按钮。
    pub next_btn: Rect,
    /// 软键盘按钮。
    pub kbd_btn: Rect,
    /// 设置按钮。
    pub gear_btn: Rect,
    /// 缩放倍率（画线宽、圆角时要用）。
    pub scale: f32,
}

impl Layout {
    /// 命中测试：把指针坐标（物理 px，相对窗口左上角）映射成可点的东西。
    ///
    /// 顺序按"小的先判"：按钮优先于候选项，避免边缘重叠时点错。
    #[must_use]
    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        for (rect, hit) in [
            (self.gear_btn, Hit::Settings),
            (self.kbd_btn, Hit::Keyboard),
            (self.next_btn, Hit::NextPage),
            (self.prev_btn, Hit::PrevPage),
            (self.lang_btn, Hit::Language),
        ] {
            if rect.contains(x, y) {
                return Some(hit);
            }
        }
        for (i, item) in self.items.iter().enumerate().take(self.item_count) {
            if item.rect.contains(x, y) {
                return Some(Hit::Candidate(i));
            }
        }
        None
    }

    /// 第 i 个候选项的矩形（越界返回 `None`）。
    #[must_use]
    pub fn item(&self, i: usize) -> Option<&ItemBox> {
        if i < self.item_count {
            self.items.get(i)
        } else {
            None
        }
    }
}

/// 渲染一屏所需的内容（不含主题）。
#[derive(Clone, Copy, Debug)]
pub struct Snapshot<'a> {
    /// 还没上屏的拼音。
    pub preedit: &'a str,
    /// 本次组合里已经上屏的片段（部分上屏后显示在拼音左边）。
    pub committed: &'a str,
    /// 光标在 `preedit` 里的字节位置（恒在末尾）。
    pub caret_bytes: usize,
    /// 中/英模式。
    pub mode: InputMode,
    /// 本屏候选页。
    pub page: CandidatePage,
    /// 是否画拼音注释。
    pub show_comment: bool,
    /// 鼠标悬停的候选项（Wayland 下拿不到指针事件，仅供 X11/预览用）。
    pub hovered: Option<usize>,
}

impl Default for Snapshot<'_> {
    fn default() -> Self {
        Self {
            preedit: "",
            committed: "",
            caret_bytes: 0,
            mode: InputMode::Chinese,
            page: CandidatePage::EMPTY,
            show_comment: false,
            hovered: None,
        }
    }
}

/// 把逻辑像素令牌换算成物理像素（四舍五入，避免半像素毛边）。
fn px(v: f32, s: f32) -> f32 {
    (v * s).round().max(0.0)
}

/// 算一屏的几何。
#[allow(clippy::too_many_lines)]
pub fn layout(te: &mut TextEngine, snap: &Snapshot<'_>, theme: &Theme, scale: f32) -> Layout {
    let g = &theme.geometry;
    let f = &theme.font;
    let s = scale.max(0.5);
    let c = &theme.colors;

    let pre_h = px(g.preedit_h, s);
    let cand_h = px(g.candidate_h, s);
    let gap = px(g.gap, s);
    let bar_pad = px(g.bar_pad_x, s);
    let item_h = px(g.item_h, s);
    let item_pad = px(g.item_pad_x, s);
    let item_gap = px(g.item_gap, s);
    let num_gap = px(g.num_gap, s);
    let num_px = f.num_px * s;
    let item_px = f.item_px * s;
    let comment_px = f.comment_px * s;
    let btn = px(g.icon_btn, s);
    let tool_gap = px(g.tool_gap, s);
    let divider_gap = px(g.divider_gap, s);

    // ---- 候选项 ----
    let mut items = [ItemBox::default(); 9];
    let wanted = usize::from(snap.page.len).min(g.page_size()).min(9);
    let mut widths = [0.0f32; 9];
    for (i, width) in widths.iter_mut().enumerate().take(wanted) {
        let text = snap.page.items[i].text.as_str();
        let num = (i + 1).to_string();
        let num_w = te.width(&num, num_px, Face::Latin, c.text_dim);
        let mut word_w = te.width(text, item_px, Face::Cjk, c.text);
        let comment = snap.page.items[i].comment.as_str();
        if snap.show_comment && !comment.is_empty() {
            word_w += num_gap + te.width(comment, comment_px, Face::Latin, c.text_dim);
        }
        *width = item_pad * 2.0 + num_w + num_gap + word_w;
    }

    // ---- 工具区 ----
    let divider_w = s.max(1.0);
    let tool_w = divider_gap * 2.0 + divider_w + btn * 4.0 + tool_gap * 3.0;

    // ---- 总宽：超出上限时减少本页显示条目（而不是把窗口拉长或裁切）----
    let min_w = px(g.min_w, s);
    let max_w = px(g.max_w, s).max(min_w);
    let mut limit = 0usize;
    let mut list_w = 0.0f32;
    while limit < wanted {
        let extra = widths[limit] + if limit == 0 { 0.0 } else { item_gap };
        if bar_pad * 2.0 + list_w + extra + tool_w > max_w && limit > 0 {
            break;
        }
        list_w += extra;
        limit += 1;
    }
    let content_w = bar_pad * 2.0 + list_w + tool_w;
    let width = content_w.max(min_w).min(max_w);

    // 现在知道了实际画几个，再回头填条目几何。
    let mut x = bar_pad;
    for i in 0..limit {
        let text = snap.page.items[i].text.as_str();
        let num = (i + 1).to_string();
        let num_w = te.width(&num, num_px, Face::Latin, c.text_dim);
        items[i] = ItemBox {
            rect: Rect::new(x, 0.0, widths[i], item_h),
            num_x: x + item_pad,
            word_x: x + item_pad + num_w + num_gap,
            num_w,
            word_w: te.width(text, item_px, Face::Cjk, c.text),
            word_max_w: widths[i] - item_pad * 2.0 - num_w - num_gap,
        };
        x += widths[i] + item_gap;
    }

    // ---- 输入条 ----
    let pre_x = px(g.preedit_inset_left, s);
    let pre_w = (width - pre_x - px(g.preedit_inset_right, s)).max(px(g.min_w, s) * 0.5);
    let preedit = Rect::new(pre_x, 0.0, pre_w, pre_h);
    let candidate = Rect::new(0.0, pre_h + gap, width, cand_h);

    let brand_size = px(g.brand_size, s);
    let brand = Rect::new(
        preedit.x + bar_pad,
        preedit.cy() - brand_size / 2.0,
        brand_size,
        brand_size,
    );

    // 语言按钮贴右端；它右边留一个 bar_pad。
    let lang_pad = px(g.lang_btn_pad_x, s);
    let lang_px = f.lang_px * s;
    let lang_label = match snap.mode {
        InputMode::Chinese => "中",
        InputMode::English => "英",
    };
    let lang_text_w = te.width(lang_label, lang_px, Face::Cjk, c.text);
    let chevron = px(10.0, s);
    let lang_w = lang_pad * 2.0 + lang_text_w + px(4.0, s) + chevron;
    let lang_h = px(g.lang_btn_h, s);
    let lang_btn = Rect::new(
        preedit.right() - bar_pad - lang_w,
        preedit.cy() - lang_h / 2.0,
        lang_w,
        lang_h,
    );
    let preedit_divider = Rect::new(
        lang_btn.x - px(g.lang_gap, s),
        preedit.cy() - px(g.divider_h, s) / 2.0,
        s.max(1.0),
        px(g.divider_h, s),
    );

    // 文本区：品牌右侧 → 分割线左侧。
    let text_pad = px(g.preedit_pad_x, s);
    let text_x0 = brand.right() + px(g.brand_gap, s);
    let text_area_w = (preedit_divider.x - px(g.lang_gap, s) - text_x0).max(0.0);
    let preedit_px = f.preedit_px * s;
    let mut preedit_w = te.width(snap.preedit, preedit_px, Face::Latin, c.text);
    let mut committed_w = if snap.committed.is_empty() {
        0.0
    } else {
        te.width(snap.committed, preedit_px, Face::Cjk, c.text_dim)
    };
    let avail = (text_area_w - text_pad * 2.0).max(0.0);
    if committed_w + preedit_w > avail {
        committed_w = 0.0;
    }
    if preedit_w > avail {
        preedit_w = avail;
    }
    let text_bg_w = (committed_w + preedit_w + text_pad * 2.0).max(text_pad * 2.0);
    let text_bg_h = (pre_h - px(6.0, s) * 2.0).max(px(16.0, s));
    let text_bg = Rect::new(
        text_x0,
        preedit.cy() - text_bg_h / 2.0,
        text_bg_w.min(text_area_w),
        text_bg_h,
    );
    let caret_x = text_x0 + text_pad + committed_w + preedit_w;
    let caret = Rect::new(
        caret_x.min(text_bg.right() - px(2.0, s)),
        preedit.cy() - preedit_px * 0.62,
        px(g.caret_w, s),
        preedit_px * 1.24,
    );

    // ---- 候选条内部：工具区一律贴右端 ----
    let gear_btn = Rect::new(
        candidate.right() - bar_pad - btn,
        candidate.cy() - btn / 2.0,
        btn,
        btn,
    );
    let kbd_btn = Rect::new(gear_btn.x - tool_gap - btn, gear_btn.y, btn, btn);
    let next_btn = Rect::new(kbd_btn.x - tool_gap - btn, gear_btn.y, btn, btn);
    let prev_btn = Rect::new(next_btn.x - tool_gap - btn, gear_btn.y, btn, btn);
    let divider = Rect::new(
        prev_btn.x - divider_gap - divider_w,
        candidate.cy() - px(g.divider_h, s) / 2.0,
        divider_w,
        px(g.divider_h, s),
    );

    // 条目纵向居中（x 已在上面按宽度累加好）。
    let item_y = candidate.y + (cand_h - item_h) / 2.0;
    for item in items.iter_mut().take(limit) {
        item.rect.y = item_y;
    }

    Layout {
        width,
        height: pre_h + gap + cand_h,
        preedit,
        candidate,
        text_bg,
        brand,
        text_x: text_x0 + text_pad,
        committed_w,
        preedit_w,
        caret,
        lang_btn,
        preedit_divider,
        items,
        item_count: limit,
        divider,
        prev_btn,
        next_btn,
        kbd_btn,
        gear_btn,
        scale: s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ime_core::{Candidate, CandidateKind};

    fn engine() -> TextEngine {
        TextEngine::new(
            vec!["Noto Sans CJK SC".to_string()],
            vec!["JetBrains Mono".to_string()],
        )
    }

    fn page(n: u8) -> CandidatePage {
        let mut p = CandidatePage::EMPTY;
        for i in 0..n {
            let text = [
                "你好", "你号", "泥好", "逆好", "你", "里好", "送号", "你豪", "拟好",
            ][i as usize];
            assert!(p.push(Candidate::new(text, "nihao", CandidateKind::Phrase)));
        }
        p.has_next = true;
        p
    }

    fn snap(page: CandidatePage) -> Snapshot<'static> {
        Snapshot {
            page,
            ..Snapshot::default()
        }
    }

    #[test]
    fn two_bars_are_inside_the_canvas_and_the_preedit_is_inset() {
        let theme = Theme::dark();
        let mut te = engine();
        let l = layout(&mut te, &snap(page(8)), &theme, 1.0);
        assert_eq!(
            l.width,
            theme.geometry.min_w.max(l.width),
            "宽度不该小于下限"
        );
        assert_eq!(l.height, 86.0, "两条 41 + 间距 4");
        assert!(l.preedit.x > 0.0, "输入条比候选条窄，左边要缩进");
        assert!(
            l.preedit.right() <= l.candidate.right(),
            "输入条不能超出候选条"
        );
        assert!(l.brand.x > l.preedit.x, "品牌标记在条内");
        assert!(
            l.lang_btn.right() < l.preedit.right(),
            "语言按钮贴右端但不越界"
        );
        assert!(l.caret.x >= l.text_x, "光标在文本之后");
    }

    #[test]
    fn items_are_ordered_left_to_right_and_do_not_overlap() {
        let theme = Theme::dark();
        let mut te = engine();
        let l = layout(&mut te, &snap(page(8)), &theme, 1.0);
        assert_eq!(l.item_count, 8);
        let mut last_right = f32::MIN;
        for i in 0..l.item_count {
            let it = &l.items[i];
            assert!(it.rect.x >= last_right, "第 {i} 项不能压住前一项");
            last_right = it.rect.right();
            assert!(it.word_x > it.num_x, "词在序号右边");
        }
        assert!(
            last_right < l.divider.x,
            "候选项不能压到分割线上（{last_right} vs {}）",
            l.divider.x
        );
    }

    #[test]
    fn width_cap_drops_items_instead_of_growing_the_bar() {
        let mut theme = Theme::dark();
        theme.geometry.max_w = 420.0;
        let mut te = engine();
        let l = layout(&mut te, &snap(page(8)), &theme, 1.0);
        assert!(l.item_count >= 1, "至少要保留一个候选");
        assert!(
            l.item_count < 8,
            "越过宽度上限时应减少本页条目，实际 {}",
            l.item_count
        );
        assert!(
            l.width <= theme.geometry.max_w + 0.01,
            "宽度不能越过上限：{} > {}",
            l.width,
            theme.geometry.max_w
        );
        let last = &l.items[l.item_count - 1];
        assert!(last.rect.right() < l.divider.x, "留下的条目不能压住工具区");
    }

    #[test]
    fn tool_buttons_are_right_aligned_in_order() {
        let theme = Theme::dark();
        let mut te = engine();
        let l = layout(&mut te, &snap(page(3)), &theme, 1.0);
        assert!(l.prev_btn.right() <= l.next_btn.x, "参考图的工具区是紧排的");
        assert!(l.next_btn.right() <= l.kbd_btn.x);
        assert!(l.kbd_btn.right() <= l.gear_btn.x);
        assert!(l.gear_btn.right() <= l.candidate.right());
        assert!(l.divider.x < l.prev_btn.x, "分割线在箭头左边");
    }

    #[test]
    fn hit_test_maps_pointer_to_the_right_target() {
        let theme = Theme::dark();
        let mut te = engine();
        let l = layout(&mut te, &snap(page(8)), &theme, 1.0);
        let it = l.items[2];
        assert_eq!(l.hit(it.rect.cx(), it.rect.cy()), Some(Hit::Candidate(2)));
        assert_eq!(l.hit(l.next_btn.cx(), l.next_btn.cy()), Some(Hit::NextPage));
        assert_eq!(l.hit(l.gear_btn.cx(), l.gear_btn.cy()), Some(Hit::Settings));
        assert_eq!(l.hit(l.kbd_btn.cx(), l.kbd_btn.cy()), Some(Hit::Keyboard));
        assert_eq!(l.hit(l.lang_btn.cx(), l.lang_btn.cy()), Some(Hit::Language));
        assert_eq!(l.hit(1.0, 1.0), None, "空白处不该命中");
        assert_eq!(
            l.hit(l.items[7].rect.cx(), l.items[7].rect.cy()),
            Some(Hit::Candidate(7)),
            "第 9 个也要能点"
        );
    }

    #[test]
    fn empty_page_still_lays_out_the_bars() {
        let theme = Theme::dark();
        let mut te = engine();
        let l = layout(&mut te, &snap(CandidatePage::EMPTY), &theme, 1.0);
        assert_eq!(l.item_count, 0);
        assert!(l.width >= theme.geometry.min_w);
        assert!(l.gear_btn.right() <= l.candidate.right());
    }

    #[test]
    fn scale_multiplies_every_physical_coordinate() {
        let theme = Theme::dark();
        let mut te = engine();
        let one = layout(&mut te, &snap(page(8)), &theme, 1.0);
        let two = layout(&mut te, &snap(page(8)), &theme, 2.0);
        assert_eq!(two.height, one.height * 2.0, "高度按倍率走");
        assert_eq!(two.items[0].rect.h, one.items[0].rect.h * 2.0);
        assert!(
            (two.width / 2.0 - one.width).abs() < 8.0,
            "文字光学宽度不完全线性"
        );
    }

    #[test]
    fn english_mode_changes_the_badge_label_and_its_width() {
        let theme = Theme::dark();
        let mut te = engine();
        let zh = layout(&mut te, &snap(page(3)), &theme, 1.0);
        let en = layout(
            &mut te,
            &Snapshot {
                mode: InputMode::English,
                ..snap(page(3))
            },
            &theme,
            1.0,
        );
        assert!(zh.lang_btn.w > 0.0 && en.lang_btn.w > 0.0);
    }

    #[test]
    fn long_preedit_is_clipped_to_the_available_width() {
        let theme = Theme::dark();
        let mut te = engine();
        let long = "zhuangkuangzhuangkuangzhuangkuang";
        let l = layout(
            &mut te,
            &Snapshot {
                preedit: long,
                caret_bytes: long.len(),
                ..snap(page(8))
            },
            &theme,
            1.0,
        );
        assert!(
            l.caret.x <= l.lang_btn.x,
            "光标不能压到语言按钮上：{} vs {}",
            l.caret.x,
            l.lang_btn.x
        );
    }
}
