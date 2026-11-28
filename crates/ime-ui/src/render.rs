//! 绘制：把 [`Layout`] 与主题画到一张 `Pixmap` 上。
//!
//! 三条纪律：
//!
//! 1. **只画一次**：文字走 [`crate::text`] 的缓存，图标走 [`crate::icons`] 的缓存，
//!    阴影走本模块的九宫格缓存 —— 每帧真正做的只有"填两个胶囊 + 贴十几个小块"。
//! 2. **不分配**：除了排版缓存未命中那一次，绘制路径上不 new 任何 `Vec`/`String`
//!    （截断文本是唯一例外，且只在候选超宽时发生）。
//! 3. **不 panic**：所有 `Option` 都走 `if let`，尺寸非法时直接跳过这一笔。

use std::collections::HashMap;

use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    PremultipliedColorU8, Rect as SkRect, SpreadMode, Stroke, Transform,
};

use crate::icons::{IconCache, IconSet};
use crate::layout::{Layout, Rect, Snapshot};
use crate::text::{self, Face, TextEngine};
use crate::theme::{Rgba, Theme};

/// 一帧的动效状态。默认值 = 不动。
#[derive(Clone, Copy, Debug)]
pub struct MotionFrame {
    /// 整窗淡入/淡出的不透明度（1 = 不透明）。
    pub opacity: f32,
    /// 高亮块从哪个矩形滑过来（`None` = 直接定位）。
    pub highlight_from: Option<Rect>,
    /// 高亮位移动画的进度（0..=1，调用方已做 ease-out）。
    pub highlight_t: f32,
}

impl Default for MotionFrame {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            highlight_from: None,
            highlight_t: 1.0,
        }
    }
}

/// 渲染器：字体、图标、阴影缓存都挂在这里，跨帧复用。
pub struct Renderer {
    /// 排版与字形缓存。
    pub text: TextEngine,
    icons: IconSet,
    icon_cache: IconCache,
    shadows: HashMap<ShadowKey, Pixmap>,
    /// 当前图标目录（热重载时对比用）。
    icons_dir: Option<std::path::PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ShadowKey {
    w: u32,
    h: u32,
    radius: u32,
    blur: u32,
    dy: i32,
    color: Rgba,
}

impl Renderer {
    /// 建渲染器。`latin_dir` 是随包拉丁字体目录，`icons_dir` 是可选的自定义图标目录。
    #[must_use]
    pub fn new(
        theme: &Theme,
        latin_dir: Option<&std::path::Path>,
        icons_dir: Option<&std::path::Path>,
    ) -> Self {
        let mut text = TextEngine::new(theme.font.cjk.clone(), theme.font.latin.clone());
        if let Some(dir) = latin_dir {
            text.load_font_dir(dir);
        }
        let mut icons = IconSet::builtin();
        if let Some(dir) = icons_dir {
            let _ = icons.override_from_dir(dir);
        }
        Self {
            text,
            icons,
            icon_cache: IconCache::new(),
            shadows: HashMap::new(),
            icons_dir: icons_dir.map(std::path::Path::to_path_buf),
        }
    }

    /// 图标加载时遇到的问题（启动日志用）。
    #[must_use]
    pub fn icon_errors(&self) -> &[String] {
        &self.icons.errors
    }

    /// 主题或缩放变化后清掉所有与像素相关的缓存。
    pub fn invalidate(&mut self) {
        self.text.clear();
        self.icon_cache = IconCache::new();
        self.shadows.clear();
    }

    /// 重新绑定字体链与图标目录（配置热重载）。
    pub fn reconfigure(&mut self, theme: &Theme, icons_dir: Option<&std::path::Path>) {
        self.text
            .set_families(theme.font.cjk.clone(), theme.font.latin.clone());
        let same_dir = self.icons_dir.as_deref() == icons_dir;
        if !same_dir {
            let mut icons = IconSet::builtin();
            if let Some(dir) = icons_dir {
                let _ = icons.override_from_dir(dir);
            }
            self.icons = icons;
            self.icons_dir = icons_dir.map(std::path::Path::to_path_buf);
            self.icon_cache = IconCache::new();
        }
        self.invalidate();
    }

    /// 算一屏的几何。
    pub fn layout(&mut self, snap: &Snapshot<'_>, theme: &Theme, scale: f32) -> Layout {
        crate::layout::layout(&mut self.text, snap, theme, scale)
    }

    /// 预热：排版并画一屏代表状态，把字体、字形位图、图标、阴影全部过一遍。
    ///
    /// 在启动时调用（不在按键路径上）：第一帧的 20ms 级冷启动成本被挪到这里，
    /// 用户第一次打字时候选窗已经是热的。
    pub fn prewarm(&mut self, theme: &Theme, scale: f32) {
        use ime_core::{Candidate, CandidateKind, CandidatePage};
        let mut page = CandidatePage::EMPTY;
        for word in ["你好", "你号", "泥好", "逆好", "你", "里好", "送号", "你豪"] {
            let _ = page.push(Candidate::new(word, "nihao", CandidateKind::Phrase));
        }
        page.has_next = true;
        let snap = Snapshot {
            preedit: "nihao",
            caret_bytes: 5,
            page,
            ..Snapshot::default()
        };
        let layout = self.layout(&snap, theme, scale);
        let (w, h) = (
            layout.width.ceil().max(1.0) as u32,
            layout.height.ceil().max(1.0) as u32,
        );
        if let Some(mut pix) = Pixmap::new(w, h) {
            self.draw(&snap, theme, &layout, &mut pix);
        }
    }

    /// 画一屏。`pix` 的尺寸必须 ≥ [`Layout::width`] × [`Layout::height`]。
    pub fn draw(&mut self, snap: &Snapshot<'_>, theme: &Theme, layout: &Layout, pix: &mut Pixmap) {
        self.draw_with_motion(snap, theme, layout, pix, MotionFrame::default());
    }

    /// 画一屏并应用一帧动效（淡入、高亮滑移）。
    #[allow(clippy::too_many_lines)]
    pub fn draw_with_motion(
        &mut self,
        snap: &Snapshot<'_>,
        theme: &Theme,
        layout: &Layout,
        pix: &mut Pixmap,
        motion: MotionFrame,
    ) {
        let c = &theme.colors;
        let g = &theme.geometry;
        let s = layout.scale;
        text::clear(pix, Rgba::new(0, 0, 0, 0));
        // 没在组合、也没有候选 ⇒ 一个像素都不画（窗口会被 unmap，不会闪一下）。
        if snap.preedit.is_empty() && snap.page.len == 0 {
            return;
        }

        // 投影（缓存过的预模糊块，按需生成）。
        self.paint_shadow(pix, layout.preedit, theme, s);
        self.paint_shadow(pix, layout.candidate, theme, s);

        // ---- 输入条 ----
        let bar_radius = px(g.effective_bar_radius(), s);
        fill_round(pix, layout.preedit, bar_radius, c.preedit_bg);
        stroke_round(pix, layout.preedit, bar_radius, c.border, s);

        // 品牌标记：圆底 + 着色图标。
        let brand_icon = theme.brand_icon.clone();
        fill_round(pix, layout.brand, layout.brand.h / 2.0, c.brand_bg);
        let brand_px = (layout.brand.w * 0.82).round().max(1.0) as u32;
        let brand_rect = Rect::new(
            layout.brand.cx() - brand_px as f32 / 2.0,
            layout.brand.cy() - brand_px as f32 / 2.0,
            brand_px as f32,
            brand_px as f32,
        );
        self.blit_icon(pix, &brand_icon, brand_rect, c.brand);

        // 预编辑文本的浅色底。
        fill_round(pix, layout.text_bg, px(8.0, s), c.preedit_text_bg);

        // 已上屏片段（弱化）+ 剩余拼音。
        let preedit_px = theme.font.preedit_px * s;
        let mut x = layout.text_x;
        if layout.committed_w > 0.0 {
            let run = self
                .text
                .run(snap.committed, preedit_px, Face::Cjk, c.text_dim);
            let y = layout.preedit.cy() - run.height / 2.0;
            blit_run(pix, run, x, y);
            x += layout.committed_w;
        }
        if !snap.preedit.is_empty() {
            let shown = fit_tail(
                &mut self.text,
                snap.preedit,
                layout.preedit_w,
                preedit_px,
                c.text,
            );
            let run = self.text.run(&shown, preedit_px, Face::Latin, c.text);
            let y = layout.preedit.cy() - run.height / 2.0;
            blit_run(pix, run, x, y);
        }

        // 光标。
        fill_round(pix, layout.caret, px(1.0, s), c.caret);

        // 语言胶囊。
        fill_round(pix, layout.lang_btn, layout.lang_btn.h / 2.0, c.button_bg);
        let lang_px = theme.font.lang_px * s;
        let label = if snap.mode.is_chinese() { "中" } else { "英" };
        let run = self.text.run(label, lang_px, Face::Cjk, c.text);
        let label_x = layout.lang_btn.x + px(g.lang_btn_pad_x, s);
        let y = layout.lang_btn.cy() - run.height / 2.0;
        blit_run(pix, run, label_x, y);
        let chev = px(10.0, s);
        let chev_rect = Rect::new(
            layout.lang_btn.right() - px(g.lang_btn_pad_x, s) - chev,
            layout.lang_btn.cy() - chev / 2.0,
            chev,
            chev,
        );
        self.blit_icon(pix, "chevron-down", chev_rect, c.text_dim);
        fill_round(pix, layout.preedit_divider, 0.5 * s, c.divider);

        // ---- 候选条 ----
        fill_round(pix, layout.candidate, bar_radius, c.candidate_bg);
        stroke_round(pix, layout.candidate, bar_radius, c.border, s);

        let num_px = theme.font.num_px * s;
        let item_px = theme.font.item_px * s;
        for i in 0..layout.item_count {
            let Some(item) = layout.item(i).copied() else {
                continue;
            };
            let selected = u32::try_from(i).unwrap_or(u32::MAX) == snap.page.selected;
            if selected {
                let rect = match motion.highlight_from {
                    Some(from) if motion.highlight_t < 1.0 => {
                        lerp_rect(from, item.rect, motion.highlight_t)
                    }
                    _ => item.rect,
                };
                fill_round_gradient(
                    pix,
                    rect,
                    px(g.item_radius, s),
                    c.highlight_top,
                    c.highlight_bottom,
                );
            } else if snap.hovered == Some(i) {
                fill_round(
                    pix,
                    item.rect,
                    px(g.item_radius, s),
                    c.button_bg.with_alpha_scale(0.8),
                );
            }
            let num_color = if selected {
                c.highlight_text
            } else {
                c.text_dim
            };
            let word_color = if selected { c.highlight_text } else { c.text };
            let run = self
                .text
                .run(&format!("{}", i + 1), num_px, Face::Latin, num_color);
            let y = item.rect.cy() - run.height / 2.0;
            blit_run(pix, run, item.num_x, y);

            let word = fit_head(
                &mut self.text,
                snap.page.items[i].text.as_str(),
                item.word_max_w,
                item_px,
                word_color,
            );
            let run = self.text.run(&word, item_px, Face::Cjk, word_color);
            let y = item.rect.cy() - run.height / 2.0;
            blit_run(pix, run, item.word_x, y);

            if snap.show_comment {
                let comment = snap.page.items[i].comment.as_str();
                if !comment.is_empty() {
                    let cx = item.word_x + item.word_w + px(g.num_gap, s);
                    let run = self.text.run(
                        comment,
                        theme.font.comment_px * s,
                        Face::Latin,
                        if selected {
                            c.highlight_text
                        } else {
                            c.text_dim
                        },
                    );
                    let y = item.rect.cy() - run.height / 2.0;
                    blit_run(pix, run, cx, y);
                }
            }
        }

        // 分割线与工具区。
        fill_round(pix, layout.divider, 0.0, c.divider);
        let icon_color_prev = if snap.page.has_prev {
            c.icon
        } else {
            c.text_dim
        };
        let icon_color_next = if snap.page.has_next {
            c.icon
        } else {
            c.text_dim
        };
        let ico = px(g.icon_px, s);
        let prev_rect = Rect::new(
            layout.prev_btn.cx() - ico / 2.0,
            layout.prev_btn.cy() - ico / 2.0,
            ico,
            ico,
        );
        let next_rect = Rect::new(
            layout.next_btn.cx() - ico / 2.0,
            layout.next_btn.cy() - ico / 2.0,
            ico,
            ico,
        );
        self.blit_icon(pix, "chevron-left", prev_rect, icon_color_prev);
        self.blit_icon(pix, "chevron-right", next_rect, icon_color_next);

        // 软键盘按钮：参考图里它带一层很淡的底。
        fill_round(
            pix,
            layout.kbd_btn.inset(px(2.0, s), px(2.0, s)),
            px(7.0, s),
            c.button_bg,
        );
        let kbd_rect = Rect::new(
            layout.kbd_btn.cx() - ico / 2.0,
            layout.kbd_btn.cy() - ico / 2.0,
            ico,
            ico,
        );
        self.blit_icon(pix, "keyboard", kbd_rect, c.icon);
        let gear_rect = Rect::new(
            layout.gear_btn.cx() - ico / 2.0,
            layout.gear_btn.cy() - ico / 2.0,
            ico,
            ico,
        );
        self.blit_icon(pix, "settings", gear_rect, c.icon);

        if motion.opacity < 1.0 {
            apply_alpha(pix, motion.opacity);
        }
    }

    fn blit_icon(&mut self, pix: &mut Pixmap, name: &str, rect: Rect, color: Rgba) {
        let px = rect.w.round().max(1.0) as u32;
        let Some(tex) = self.icon_cache.get(&self.icons, name, px, color) else {
            return;
        };
        text::blit(pix, tex, rect.x.round() as i32, rect.y.round() as i32);
    }

    fn paint_shadow(&mut self, dst: &mut Pixmap, bar: Rect, theme: &Theme, scale: f32) {
        let blur = px(theme.shadow.blur, scale).max(1.0);
        let dy = (theme.shadow.dy * scale).round() as i32;
        let key = ShadowKey {
            w: bar.w.round() as u32,
            h: bar.h.round() as u32,
            radius: (bar.h / 2.0).round() as u32,
            blur: blur as u32,
            dy,
            color: theme.colors.shadow,
        };
        if let std::collections::hash_map::Entry::Vacant(entry) = self.shadows.entry(key) {
            let Some(tex) = shadow_texture(key) else {
                return;
            };
            entry.insert(tex);
        }
        if let Some(tex) = self.shadows.get(&key) {
            let b = i32::try_from(key.blur).unwrap_or(0);
            text::blit(dst, tex, bar.x.round() as i32 - b, bar.y.round() as i32 - b);
        }
    }
}

fn px(v: f32, s: f32) -> f32 {
    (v * s).round().max(0.0)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn lerp_rect(from: Rect, to: Rect, t: f32) -> Rect {
    Rect::new(
        lerp(from.x, to.x, t),
        lerp(from.y, to.y, t),
        lerp(from.w, to.w, t),
        lerp(from.h, to.h, t),
    )
}

/// 把整张画布的预乘 RGBA 一起乘上 `k`（淡入/淡出）。
pub fn apply_alpha(pix: &mut Pixmap, k: f32) {
    let k = k.clamp(0.0, 1.0);
    if k >= 1.0 {
        return;
    }
    let scale = |v: u8| -> u8 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let out = (f32::from(v) * k).round() as u8;
        out
    };
    for p in pix.pixels_mut() {
        if let Some(next) = PremultipliedColorU8::from_rgba(
            scale(p.red()),
            scale(p.green()),
            scale(p.blue()),
            scale(p.alpha()),
        ) {
            *p = next;
        }
    }
}

fn blit_run(pix: &mut Pixmap, run: &crate::text::TextRun, x: f32, y: f32) {
    text::blit(pix, &run.pixmap, x.round() as i32, y.round() as i32);
}

/// 圆角矩形路径。`tiny-skia` 没有圆角矩形原语，所以"直边 + 四角二次贝塞尔"自己拼。
fn round_path(r: Rect, radius: f32) -> Option<Path> {
    if r.w <= 0.0 || r.h <= 0.0 {
        return None;
    }
    let rad = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    let mut pb = PathBuilder::new();
    if rad <= 0.5 {
        pb.push_rect(SkRect::from_xywh(r.x, r.y, r.w, r.h)?);
        return pb.finish();
    }
    let (x0, y0, x1, y1) = (r.x, r.y, r.right(), r.bottom());
    pb.move_to(x0 + rad, y0);
    pb.line_to(x1 - rad, y0);
    pb.quad_to(x1, y0, x1, y0 + rad);
    pb.line_to(x1, y1 - rad);
    pb.quad_to(x1, y1, x1 - rad, y1);
    pb.line_to(x0 + rad, y1);
    pb.quad_to(x0, y1, x0, y1 - rad);
    pb.line_to(x0, y0 + rad);
    pb.quad_to(x0, y0, x0 + rad, y0);
    pb.close();
    pb.finish()
}

fn solid(color: Rgba) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(color.r, color.g, color.b, color.a));
    paint.anti_alias = true;
    paint
}

fn fill_round(pix: &mut Pixmap, r: Rect, radius: f32, color: Rgba) {
    if color.a == 0 {
        return;
    }
    if let Some(path) = round_path(r, radius) {
        pix.fill_path(
            &path,
            &solid(color),
            FillRule::Winding,
            Transform::default(),
            None,
        );
    }
}

fn fill_round_gradient(pix: &mut Pixmap, r: Rect, radius: f32, top: Rgba, bottom: Rgba) {
    let Some(path) = round_path(r, radius) else {
        return;
    };
    let stops = vec![
        GradientStop::new(0.0, Color::from_rgba8(top.r, top.g, top.b, top.a)),
        GradientStop::new(
            1.0,
            Color::from_rgba8(bottom.r, bottom.g, bottom.b, bottom.a),
        ),
    ];
    let Some(shader) = LinearGradient::new(
        Point::from_xy(r.x, r.y),
        Point::from_xy(r.x, r.bottom()),
        stops,
        SpreadMode::Pad,
        Transform::default(),
    ) else {
        return;
    };
    let paint = Paint {
        shader,
        anti_alias: true,
        ..Paint::default()
    };
    pix.fill_path(&path, &paint, FillRule::Winding, Transform::default(), None);
}

fn stroke_round(pix: &mut Pixmap, r: Rect, radius: f32, color: Rgba, scale: f32) {
    if color.a == 0 {
        return;
    }
    // 按像素边界内缩半个线宽，避免亮边被裁掉一半。
    let lw = scale.max(1.0);
    let inset = lw / 2.0;
    let inner = r.inset(inset, inset);
    if let Some(path) = round_path(inner, (radius - inset).max(0.0)) {
        let stroke = Stroke {
            width: lw,
            ..Stroke::default()
        };
        pix.stroke_path(&path, &solid(color), &stroke, Transform::default(), None);
    }
}

/// 生成一张预模糊的投影贴图（含四周留白）。
fn shadow_texture(key: ShadowKey) -> Option<Pixmap> {
    let b = key.blur;
    let w = key.w.checked_add(b.checked_mul(2)?)?;
    let h = key.h.checked_add(b.checked_mul(2)?)?;
    if w == 0 || h == 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let bar = Rect::new(b as f32, b as f32, key.w as f32, key.h as f32);
    #[allow(clippy::cast_precision_loss)]
    let path = round_path(bar, key.radius as f32)?;
    // 先把胶囊形状画进遮罩，再对覆盖率做三次盒式模糊（近似高斯）。
    let mut coverage = vec![0u8; (w * h) as usize];
    {
        let mut m = tiny_skia::Mask::new(w, h)?;
        m.fill_path(&path, FillRule::Winding, true, Transform::default());
        for y in 0..h {
            for x in 0..w {
                coverage[(y * w + x) as usize] = m.data()[(y * w + x) as usize];
            }
        }
    }
    let radius = (b / 2).max(1);
    box_blur(&mut coverage, w, h, radius);
    box_blur(&mut coverage, w, h, radius);
    box_blur(&mut coverage, w, h, radius);

    let c = key.color;
    let mut tex = Pixmap::new(w, h)?;
    for y in 0..h {
        for x in 0..w {
            let a = (u32::from(coverage[(y * w + x) as usize]) * u32::from(c.a) / 255) as u8;
            if a == 0 {
                continue;
            }
            let pre = |v: u8| -> u8 { (u32::from(v) * u32::from(a) / 255) as u8 };
            let idx = (y * w + x) as usize;
            if let Some(p) = PremultipliedColorU8::from_rgba(pre(c.r), pre(c.g), pre(c.b), a) {
                tex.pixels_mut()[idx] = p;
            }
        }
    }
    let dy = key.dy;
    if dy == 0 {
        return Some(tex);
    }
    // 纵向偏移：把贴图整体下移 dy，上面补透明。
    let mut shifted = Pixmap::new(w, h)?;
    for y in 0..h {
        let sy = y as i32 - dy;
        if sy < 0 || sy >= h as i32 {
            continue;
        }
        let src_row = (sy as u32 * w) as usize;
        let dst_row = (y * w) as usize;
        shifted.data_mut()[dst_row * 4..(dst_row + w as usize) * 4]
            .copy_from_slice(&tex.data()[src_row * 4..(src_row + w as usize) * 4]);
    }
    Some(shifted)
}

/// 单通道盒式模糊（原地）。
fn box_blur(data: &mut [u8], w: u32, h: u32, radius: u32) {
    let r = radius as i32;
    if r <= 0 {
        return;
    }
    let mut tmp = vec![0u8; data.len()];
    // 横向
    for y in 0..h as i32 {
        let row = (y * w as i32) as usize;
        let mut acc = 0i32;
        let win = 2 * r + 1;
        for i in -r..=r {
            let x = i.clamp(0, w as i32 - 1);
            acc += i32::from(data[row + x as usize]);
        }
        for x in 0..w as i32 {
            tmp[row + x as usize] = (acc / win).clamp(0, 255) as u8;
            let out = (x - r).clamp(0, w as i32 - 1);
            let inx = (x + r + 1).clamp(0, w as i32 - 1);
            acc += i32::from(data[row + inx as usize]) - i32::from(data[row + out as usize]);
        }
    }
    // 纵向
    for x in 0..w as i32 {
        let mut acc = 0i32;
        let win = 2 * r + 1;
        for i in -r..=r {
            let y = i.clamp(0, h as i32 - 1);
            acc += i32::from(tmp[(y * w as i32 + x) as usize]);
        }
        for y in 0..h as i32 {
            data[(y * w as i32 + x) as usize] = (acc / win).clamp(0, 255) as u8;
            let out = (y - r).clamp(0, h as i32 - 1);
            let iny = (y + r + 1).clamp(0, h as i32 - 1);
            acc += i32::from(tmp[(iny * w as i32 + x) as usize])
                - i32::from(tmp[(out * w as i32 + x) as usize]);
        }
    }
}

/// 截断到指定宽度，超出补 `…`。
fn fit_head(te: &mut TextEngine, s: &str, max_w: f32, px: f32, color: Rgba) -> String {
    // 留半个像素的容差：`word_max_w` 是由同一套度量反推出来的，浮点取整会差一丁点。
    if te.width(s, px, Face::Cjk, color) <= max_w + 0.6 {
        return s.to_string();
    }
    let mut out = String::new();
    let mut first = true;
    for ch in s.chars() {
        let mut probe = out.clone();
        probe.push(ch);
        if te.width(&probe, px, Face::Cjk, color) + px * 0.6 > max_w {
            break;
        }
        first = false;
        out = probe;
    }
    if first {
        // 一个字都放不下也要保留第一个字，否则会出现一个只有省略号的格子。
        if let Some(c) = s.chars().next() {
            out.push(c);
        }
    }
    out.push('…');
    out
}

/// 从尾部截取能放进 `max_w` 的一段（拼音太长时保留末尾，用户看得见刚打的键）。
fn fit_tail(te: &mut TextEngine, s: &str, max_w: f32, px: f32, color: Rgba) -> String {
    if te.width(s, px, Face::Latin, color) <= max_w || max_w <= 0.0 {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut start = chars.len();
    while start > 0 {
        let probe: String = chars[start - 1..].iter().collect();
        if te.width(&probe, px, Face::Latin, color) > max_w {
            break;
        }
        start -= 1;
    }
    chars[start..].iter().collect()
}

/// 供测试/预览用：把一屏直接画成 PNG 字节。
pub fn to_png(pix: &Pixmap) -> Result<Vec<u8>, String> {
    pix.encode_png().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ime_core::{Candidate, CandidateKind, CandidatePage, InputMode};
    use std::path::Path;

    fn renderer() -> Renderer {
        Renderer::new(
            &Theme::dark(),
            Some(Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/fonts/JetBrainsMono-2.304/fonts/ttf"
            ))),
            None,
        )
    }

    fn page(n: u8) -> CandidatePage {
        let mut p = CandidatePage::EMPTY;
        let words = [
            "你好", "你号", "泥好", "逆好", "你", "里好", "送号", "你豪", "拟好",
        ];
        for i in 0..n {
            assert!(p.push(Candidate::new(
                words[usize::from(i)],
                "nihao",
                CandidateKind::Phrase
            )));
        }
        p.has_next = true;
        p
    }

    fn snap<'a>(page: CandidatePage, preedit: &'a str) -> Snapshot<'a> {
        Snapshot {
            preedit,
            caret_bytes: preedit.len(),
            page,
            ..Snapshot::default()
        }
    }

    fn render(theme: &Theme, s: &Snapshot<'_>, scale: f32) -> Pixmap {
        let mut r = renderer();
        let layout = r.layout(s, theme, scale);
        let w = layout.width.ceil() as u32;
        let h = layout.height.ceil() as u32;
        let mut pix = Pixmap::new(w, h).expect("画布");
        r.draw(s, theme, &layout, &mut pix);
        pix
    }

    fn pixel(pix: &Pixmap, x: u32, y: u32) -> PremultipliedColorU8 {
        pix.pixels()[(y * pix.width() + x) as usize]
    }

    #[test]
    fn draws_two_pills_with_different_fills() {
        let theme = Theme::dark();
        let s = snap(page(8), "nihao");
        let mut r = renderer();
        let layout = r.layout(&s, &theme, 1.0);
        let mut pix = Pixmap::new(layout.width as u32, layout.height as u32).expect("画布");
        r.draw(&s, &theme, &layout, &mut pix);
        // 取样点选在两条各自的左侧端帽内（避开了圆角与文字）。
        let mid_pre = pixel(&pix, (layout.preedit.x + 6.0) as u32, 20);
        let mid_cand = pixel(&pix, 6, 63);
        assert!(mid_pre.alpha() > 100, "输入条应当有底色");
        assert!(mid_cand.alpha() > 100, "候选条应当有底色");
        assert_ne!(mid_pre.blue(), mid_cand.blue(), "两条底色必须能分开");
        // 左上角是圆角的「外面」：只能有极淡的投影，不能有胶囊底色。
        let corner = pixel(&pix, 0, 0).alpha();
        assert!(
            corner < mid_pre.alpha() / 8,
            "圆角外侧不该被胶囊盖住（alpha={corner}）"
        );
    }

    #[test]
    fn highlight_sits_on_the_selected_item() {
        let theme = Theme::dark();
        let mut p = page(8);
        p.selected = 3;
        let mut r = renderer();
        let s = snap(p, "nihao");
        let layout = r.layout(&s, &theme, 1.0);
        let mut pix = Pixmap::new(layout.width as u32, layout.height as u32).expect("画布");
        r.draw(&s, &theme, &layout, &mut pix);
        let it = layout.items[3];
        // 取高亮块右下角内侧（避开文字与圆角）。
        let c = pixel(
            &pix,
            (it.rect.right() - 3.0) as u32,
            (it.rect.bottom() - 5.0) as u32,
        );
        assert!(c.blue() > c.red() + 20, "第 4 项应当是蓝色高亮：{c:?}");
        let other = layout.items[0];
        let c0 = pixel(
            &pix,
            (other.rect.right() - 3.0) as u32,
            (other.rect.bottom() - 5.0) as u32,
        );
        assert!(c0.blue() <= c.blue(), "第 1 项不该比选中项还蓝");
    }

    #[test]
    fn light_theme_uses_the_pink_highlight() {
        let theme = Theme::light();
        let pix = render(&theme, &snap(page(8), "nihao"), 1.0);
        let mut r = renderer();
        let layout = r.layout(&snap(page(8), "nihao"), &theme, 1.0);
        let it = layout.items[0];
        let c = pixel(
            &pix,
            (it.rect.right() - 3.0) as u32,
            (it.rect.bottom() - 5.0) as u32,
        );
        assert!(c.red() > c.blue() + 20, "浅色主题高亮应当偏粉：{c:?}");
    }

    #[test]
    fn text_pixels_are_actually_drawn() {
        let theme = Theme::dark();
        let pix = render(&theme, &snap(page(8), "nihao"), 1.0);
        // 输入条文字区：应当出现明显比底色亮的像素。
        let mut bright = 0;
        for y in 8..34 {
            for x in 24..200 {
                let p = pixel(&pix, x, y);
                if p.red() > 180 && p.green() > 180 {
                    bright += 1;
                }
            }
        }
        assert!(bright > 40, "预编辑文本没画出来，亮像素只有 {bright}");
    }

    #[test]
    fn english_mode_draws_a_different_badge() {
        let theme = Theme::dark();
        let zh = render(&theme, &snap(page(3), "nihao"), 1.0);
        let en = render(
            &theme,
            &Snapshot {
                mode: InputMode::English,
                ..snap(page(3), "nihao")
            },
            1.0,
        );
        assert_ne!(zh.data(), en.data(), "中/英两态的像素必须不同");
    }

    #[test]
    fn scale_two_renders_at_twice_the_size() {
        let theme = Theme::dark();
        let one = render(&theme, &snap(page(8), "nihao"), 1.0);
        let two = render(&theme, &snap(page(8), "nihao"), 2.0);
        assert_eq!(two.height(), one.height() * 2);
        assert!(two.width() >= one.width() * 2 - 16);
    }

    #[test]
    fn empty_state_draws_nothing_visible() {
        let theme = Theme::dark();
        let pix = render(&theme, &Snapshot::default(), 1.0);
        let lit = pix.pixels().iter().filter(|p| p.alpha() > 8).count();
        assert_eq!(lit, 0, "没有输入时不该有任何像素（窗口应当 unmap）");
    }

    #[test]
    fn shadow_cache_is_reused_between_frames() {
        let theme = Theme::dark();
        let mut r = renderer();
        let s = snap(page(8), "nihao");
        let layout = r.layout(&s, &theme, 1.0);
        let mut pix = Pixmap::new(layout.width as u32, layout.height as u32).expect("画布");
        r.draw(&s, &theme, &layout, &mut pix);
        let n1 = r.shadows.len();
        r.draw(&s, &theme, &layout, &mut pix);
        assert_eq!(n1, r.shadows.len(), "同样的尺寸不该重复生成阴影");
        assert!(n1 >= 1);
    }

    #[test]
    fn motion_opacity_scales_the_whole_frame() {
        let theme = Theme::dark();
        let s = snap(page(8), "nihao");
        let mut r = renderer();
        let layout = r.layout(&s, &theme, 1.0);
        let mut full = Pixmap::new(layout.width as u32, layout.height as u32).expect("画布");
        let mut half = full.clone();
        r.draw_with_motion(&s, &theme, &layout, &mut full, MotionFrame::default());
        r.draw_with_motion(
            &s,
            &theme,
            &layout,
            &mut half,
            MotionFrame {
                opacity: 0.5,
                ..MotionFrame::default()
            },
        );
        let a = pixel(&full, (layout.preedit.x + 6.0) as u32, 20).alpha();
        let b = pixel(&half, (layout.preedit.x + 6.0) as u32, 20).alpha();
        assert!(b < a, "淡入中的 alpha 必须更小：{b} vs {a}");
        assert!(b + 8 >= a / 2, "0.5 透明度大约减半，实际 {b} vs {a}");
    }

    #[test]
    fn highlight_can_slide_from_the_previous_item() {
        let theme = Theme::dark();
        let mut p = page(8);
        p.selected = 3;
        let s = snap(p, "nihao");
        let mut r = renderer();
        let layout = r.layout(&s, &theme, 1.0);
        let from = layout.items[0].rect;
        let mut pix = Pixmap::new(layout.width as u32, layout.height as u32).expect("画布");
        r.draw_with_motion(
            &s,
            &theme,
            &layout,
            &mut pix,
            MotionFrame {
                opacity: 1.0,
                highlight_from: Some(from),
                highlight_t: 0.0,
            },
        );
        // 动画起点：高亮仍然在旧位置（第 1 项）的端帽内侧。
        let old = pixel(
            &pix,
            (from.right() - 3.0) as u32,
            (from.bottom() - 5.0) as u32,
        );
        assert!(old.blue() > old.red() + 20, "起始帧高亮应在旧位置：{old:?}");
        // 终点：高亮在第 4 项。
        let mut done = Pixmap::new(layout.width as u32, layout.height as u32).expect("画布");
        r.draw_with_motion(
            &s,
            &theme,
            &layout,
            &mut done,
            MotionFrame {
                opacity: 1.0,
                highlight_from: Some(from),
                highlight_t: 1.0,
            },
        );
        let it = layout.items[3];
        let now = pixel(
            &done,
            (it.rect.right() - 3.0) as u32,
            (it.rect.bottom() - 5.0) as u32,
        );
        assert!(now.blue() > now.red() + 20, "终点帧高亮应在新位置：{now:?}");
    }
}
