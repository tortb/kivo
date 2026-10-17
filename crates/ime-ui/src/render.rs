//! R1 spike：证明"cosmic-text 排字 → 混进 tiny-skia `Pixmap`"这条路能走通。
//!
//! 上一版渲染器在这里猜崩过七类 API（`docs/phase-6.md` §7 记着），所以这一版每个跨库
//! 接口都按 crate 源码与编译器核过：
//!
//! * 字号走 `Metrics::new(字号, 行高)`，`Attrs` 里**没有** `size()`
//!   （`cosmic-text-0.17.2/src/attrs.rs:228-242` 的字段表就是证据，`:305` 是 `metrics()`）；
//! * `Buffer::draw` 的回调是**每像素一次**的 `(x, y, 1, 1, Color)`：内部走
//!   `SwashCache::with_pixels`（`src/render.rs` 的 `LegacyRenderer::glyph`），
//!   传回的 `Color` 已经是"字色 × 覆盖度"，alpha 就是覆盖度；
//! * `cosmic_text::Color` 与 `tiny_skia::Color` 是两种类型，且 `tiny_skia::Color` 的通道是
//!   `f32`、`PremultipliedColorU8` 是**预乘 u8**；`premultiply_u8()` 虽是 pub fn 但**没有**
//!   从 crate 根导出 ⇒ 换算走导出了的 `ColorU8::premultiply()` 与 `as_rgba()`。
//!
//! 圆角、主题、布局都还不在这里 —— R1 只对一件事负责：**排出来的字形像素真的进了缓冲**。

use cosmic_text::{
    Attrs, Buffer, Color as CColor, Family, FontSystem, Metrics, Shaping, SwashCache,
};
use tiny_skia::{
    Color, ColorU8, FillRule, Paint, Path, PathBuilder, Pixmap, PremultipliedColorU8, Rect,
    Transform,
};

use crate::theme::Style;
use crate::LayoutRequest;

/// 参考图实测的 preedit 胶囊高度（`docs/phase-6.md` §3）。
pub const PREEDIT_H: u32 = 70;
/// spike 画布宽度。
pub const SPIKE_W: u32 = 260;
/// spike 字号（px），与参考图 preedit 的观感量级一致。
pub const SPIKE_FONT_PX: f32 = 28.0;
/// 中文字形走思源同源（本机 `Noto Sans CJK SC`）；拉丁在 R2 换成 JetBrains Mono。
pub const CJK_FAMILY: &str = "Noto Sans CJK SC";
/// 拉丁/数字/拼音注释用的字体（随包分发，`assets/fonts/JetBrainsMono-2.304`）。
pub const LATIN_FAMILY: &str = "JetBrains Mono";

/// 渲染要用的两份长期状态：字体系统与字形缓存（阶段 7 要求命中率进报告）。
pub struct RenderCtx {
    /// 字体系统：字体发现、字形度量与整形都在这里，构造一次复用。
    pub font: FontSystem,
    /// 字形位图缓存：`Buffer::draw` 靠它避免重复光栅化，命中率是阶段 7 的验收项。
    pub cache: SwashCache,
}

impl RenderCtx {
    /// 建渲染上下文（会读系统字体目录，所以只在进程启动时建一次）。
    #[must_use = "渲染上下文需要被使用"]
    pub fn new() -> Self {
        Self {
            font: FontSystem::new(),
            cache: SwashCache::new(),
        }
    }

    /// 额外挂上随包的 JetBrains Mono（中文仍走系统里的思源同源字形）。
    ///
    /// `db_mut()` 返回的就是 `&mut fontdb::Database`，所以**不需要**把 fontdb 列成
    /// 直接依赖（这是查过 `cosmic-text-0.17.2/src/font/system.rs:281` 之后的做法）。
    pub fn load_bundled_latin(&mut self, dir: &std::path::Path) {
        if dir.is_dir() {
            self.font.db_mut().load_fonts_dir(dir);
        }
    }
}

impl Default for RenderCtx {
    fn default() -> Self {
        Self::new()
    }
}

/// `out = src over dst`，在**预乘 u8** 空间里算，避开浮点与二次换算。
///
/// `src` 是非预乘 RGBA，其中 alpha 就是字形覆盖度；`dst` 已经是预乘值。
fn blend(dst: PremultipliedColorU8, src: ColorU8) -> PremultipliedColorU8 {
    let a = u32::from(src.alpha());
    if a == 0 {
        return dst;
    }
    let inv = 255 - a;
    let sp = src.premultiply();
    let lane = |s: u8, d: u8| -> u8 {
        u8::try_from((u32::from(s) * 255 + u32::from(d) * inv + 127) / 255).unwrap_or(255)
    };
    let alpha_out =
        u8::try_from((a * 255 + u32::from(dst.alpha()) * inv + 127) / 255).unwrap_or(255);
    match PremultipliedColorU8::from_rgba(
        lane(sp.red(), dst.red()),
        lane(sp.green(), dst.green()),
        lane(sp.blue(), dst.blue()),
        alpha_out,
    ) {
        Some(c) => c,
        None => dst,
    }
}

/// 一次排版要的三样风格参数（收成一个结构，免得 `draw_text` 参数越加越多）。
#[derive(Clone, Copy)]
pub struct TextStyle<'a> {
    /// 字号（逻辑 px，已乘缩放）。
    pub size_px: f32,
    /// 字色（非预乘，alpha 恒为 255）。
    pub ink: ColorU8,
    /// 字体族名（中文用 [`CJK_FAMILY`]，拉丁用 [`LATIN_FAMILY`]）。
    pub family: &'a str,
}

/// 把一段文本排进 `pix`（排版原点落在 `x`/`y`），返回落下来的字形像素数。
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn draw_text(
    ctx: &mut RenderCtx,
    pix: &mut Pixmap,
    text: &str,
    x: f32,
    y: f32,
    style: TextStyle<'_>,
) -> u32 {
    let size_px = style.size_px;
    let ink = style.ink;
    let metrics = Metrics::new(size_px, size_px * 1.4);
    let mut buf = Buffer::new(&mut ctx.font, metrics);
    // set_size 收 &mut FontSystem（Buffer 侧的那个重载），排版盒要大于原点偏移。
    buf.set_size(
        &mut ctx.font,
        Some((pix.width() as f32).max(x + 1.0) - x),
        Some((pix.height() as f32).max(y + 1.0) - y),
    );
    let attrs = Attrs::new().family(Family::Name(style.family));
    buf.set_text(&mut ctx.font, text, &attrs, Shaping::Advanced, None);
    buf.shape_until_scroll(&mut ctx.font, false);

    let (w, h) = (pix.width(), pix.height());
    let (ox, oy) = (x as i32, y as i32);
    let mut painted = 0u32;
    buf.draw(
        &mut ctx.font,
        &mut ctx.cache,
        CColor::rgba(ink.red(), ink.green(), ink.blue(), 255),
        |gx, gy, _gw, _gh, pc: CColor| {
            // 平移由这里加：回调给的是 buffer 自己的排版坐标。
            let px = gx + ox;
            let py = gy + oy;
            if px < 0 || py < 0 {
                return;
            }
            let (ix, iy) = (px as u32, py as u32);
            if ix >= w || iy >= h {
                return;
            }
            let idx = (iy * w + ix) as usize;
            let Some(pixel) = pix.pixels_mut().get_mut(idx) else {
                return;
            };
            let [r, g, b, a] = pc.as_rgba();
            *pixel = blend(*pixel, ColorU8::from_rgba(r, g, b, a));
            painted += 1;
        },
    );
    painted
}

/// R1 的成品：一个底色胶囊 + 一个「你」字；返回 PNG 字节与落下的字形像素数。
#[must_use = "spike 产物需要被检查"]
pub fn spike_png() -> (Vec<u8>, u32) {
    let mut pix = Pixmap::new(SPIKE_W, PREEDIT_H).expect("spike 尺寸必然合法");
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(0x2b, 0x2b, 0x2b, 255));
    let rect = Rect::from_xywh(0.0, 0.0, SPIKE_W as f32, PREEDIT_H as f32).expect("非零矩形");
    pix.fill_rect(rect, &paint, Transform::default(), None);

    let ink = ColorU8::from_rgba(0xff, 0xff, 0xff, 255);
    let painted = draw_text(
        &mut RenderCtx::new(),
        &mut pix,
        "你",
        18.0,
        8.0,
        TextStyle {
            size_px: SPIKE_FONT_PX,
            ink,
            family: CJK_FAMILY,
        },
    );
    (pix.encode_png().expect("PNG 编码不该失败"), painted)
}

/// 全圆角胶囊路径。
///
/// tiny-skia 0.12 的 `PathBuilder` **没有**圆角矩形原语（`push_rect`/`push_oval`/
/// `push_circle`/`push_path` 就是全部，本轮按源码核过），所以"中间矩形 + 两端整圆"合成；
/// `FillRule::Winding` 下三个重叠子路径取并集，正好是参考图那种 radius = 高/2 的胶囊。
#[must_use = "路径要拿去绘制"]
pub fn capsule(x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
    let r = h / 2.0;
    let mut pb = PathBuilder::new();
    pb.push_rect(Rect::from_xywh(x + r, y, (w - h).max(0.0), h)?);
    pb.push_circle(x + r, y + r, r);
    pb.push_circle(x + w - r, y + r, r);
    pb.finish()
}

/// 用主题色填一块区域（路径为空/越界就不画，绝不 panic）。
fn fill(pix: &mut Pixmap, path: Option<Path>, color: ColorU8) {
    let Some(path) = path else { return };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(
        color.red(),
        color.green(),
        color.blue(),
        color.alpha(),
    ));
    pix.fill_path(&path, &paint, FillRule::Winding, Transform::default(), None);
}

/// 画一屏：preedit 胶囊 + 语言按钮 + 候选条（阴影、高亮块、序号、两行式条目、翻页指示）。
///
/// 几何全部来自 [`crate::theme::Geometry`]（§3 的实测值）。字号与阴影参数是暂定值，
/// 在 `theme.rs` 里已经标明"不是实测"，这里不重复声称。
pub fn render_popup(ctx: &mut RenderCtx, req: &LayoutRequest<'_>, style: &Style, pix: &mut Pixmap) {
    let s = f32::from(style.scale.max(1) as u8);
    let geo = style.geometry;
    let w = pix.width();
    let wf = w as f32;
    let colors = style.colors;

    let preedit_h = geo.preedit_h as f32 * s;
    let cand_y = preedit_h + geo.gap as f32 * s;
    let cand_h = geo.candidate_h as f32 * s;

    // 阴影先画、本影压在上面：参考图两条各自有一圈柔和暗边（偏移量是暂定值）。
    let dy = style.shadow.dy as f32 * s;
    let shadow = ColorU8::from_rgba(0, 0, 0, style.shadow.alpha);
    fill(pix, capsule(0.0, dy, wf, preedit_h), shadow);
    fill(pix, capsule(0.0, cand_y + dy, wf, cand_h), shadow);

    fill(pix, capsule(0.0, 0.0, wf, preedit_h), colors.preedit_bg);
    draw_text(
        ctx,
        pix,
        req.preedit,
        geo.pad_left as f32 * s,
        (preedit_h - style.preedit_px as f32 * 1.4) / 2.0,
        TextStyle {
            size_px: style.preedit_px as f32,
            ink: colors.text,
            family: CJK_FAMILY,
        },
    );

    // 右端语言按钮：参考图是「中文 ⌄」胶囊，这里先画「中 ⌄」的紧凑版。
    let button_w = geo.button_w as f32 * s;
    let button_x = wf - button_w - geo.pad_left as f32 * s;
    let button_y = preedit_h * 0.18;
    let button_h = preedit_h * 0.64;
    fill(
        pix,
        capsule(button_x, button_y, button_w, button_h),
        colors.text_dim,
    );
    draw_text(
        ctx,
        pix,
        "中 ⌄",
        button_x + 8.0 * s,
        button_y + (button_h - style.comment_px as f32 * 1.6) / 2.0,
        TextStyle {
            size_px: style.comment_px as f32,
            ink: colors.preedit_bg,
            family: CJK_FAMILY,
        },
    );

    fill(pix, capsule(0.0, cand_y, wf, cand_h), colors.candidate_bg);

    // 条目区右边界：给翻页箭头留出位置，超出的词按近似宽度截断。
    let list_right = wf - (geo.pad_left + style.item_px) as f32 * s;
    let items = usize::from(req.page.len).min(geo.items_per_row as usize);
    for i in 0..items {
        let x = (geo.pad_left + geo.item_pitch * i as u32) as f32 * s;
        if u32::try_from(i).unwrap_or(u32::MAX) == req.page.selected {
            fill(
                pix,
                capsule(x, cand_y, geo.highlight_w as f32 * s, cand_h),
                colors.highlight,
            );
        }
        // 两行式：拼音注释在上（小、弱），词在下（大、亮）——参考图就是这个排法，
        // 上一版把注释压在词上是错的。
        let slot = style.item_px as f32 * 0.9;
        let text_x = x + 4.0 * s + slot;
        let number = format!("{}", i + 1);
        let line_top = cand_y + 4.0 * s;
        draw_text(
            ctx,
            pix,
            &number,
            x + 4.0 * s,
            line_top + style.comment_px as f32 * 1.2,
            TextStyle {
                size_px: style.item_px as f32,
                ink: colors.text_dim,
                family: LATIN_FAMILY,
            },
        );
        if req.show_comment {
            let comment = req.page.items[i].comment.as_str();
            if !comment.is_empty() {
                draw_text(
                    ctx,
                    pix,
                    comment,
                    text_x,
                    line_top,
                    TextStyle {
                        size_px: style.comment_px as f32,
                        ink: colors.text_dim,
                        family: LATIN_FAMILY,
                    },
                );
            }
        }
        let word = truncate_to_width(
            req.page.items[i].text.as_str(),
            (list_right - text_x).max(0.0),
            style.item_px as f32,
        );
        draw_text(
            ctx,
            pix,
            &word,
            text_x,
            line_top + style.comment_px as f32 * 1.2,
            TextStyle {
                size_px: style.item_px as f32,
                ink: colors.text,
                family: CJK_FAMILY,
            },
        );
    }

    // 翻页指示画在右端：`<` 只有上一页时出现，`>` 同理（参考图暗色那张就只有 `>`）。
    let arrow_x = wf - (geo.pad_left + style.comment_px) as f32 * s;
    let arrow_top = cand_y + (cand_h - style.item_px as f32 * 1.4) / 2.0;
    if req.page.has_prev {
        draw_text(
            ctx,
            pix,
            "<",
            arrow_x - 8.0 * s,
            arrow_top,
            TextStyle {
                size_px: style.item_px as f32,
                ink: colors.text_dim,
                family: LATIN_FAMILY,
            },
        );
    }
    if req.page.has_next {
        draw_text(
            ctx,
            pix,
            ">",
            arrow_x,
            arrow_top,
            TextStyle {
                size_px: style.item_px as f32,
                ink: colors.text_dim,
                family: LATIN_FAMILY,
            },
        );
    }
}

/// 按**估算宽度**截断（CJK ≈ 1 个字号宽，ASCII ≈ 0.6 个字号宽）。
///
/// 这是近似的：精确宽度要问 cosmic-text 排完的结果（`LayoutRun`），
/// 那要做两遍排版；Spec 任务 5 只要求"有截断策略"，所以先给一条
/// **可预测、零分配**的近似线，等 R3 的基准里看有没有必要换成精确测量。
fn truncate_to_width(text: &str, max_w: f32, size_px: f32) -> String {
    let mut width = 0.0f32;
    let mut out = String::new();
    for ch in text.chars() {
        let adv = if ch.is_ascii() {
            size_px * 0.6
        } else {
            size_px
        };
        if width + adv > max_w && !out.is_empty() {
            out.push('…');
            break;
        }
        width += adv;
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ime_core::{Candidate, CandidateKind};

    /// R1 的判据就一条：**排出来的字形像素进了缓冲**，且 PNG 编得出来。
    ///
    /// 顺带把结果存成 `docs/render-spike/r1-preedit.png`（用户裁定的"截图存档"）：
    /// 你不用跑代码就能直接看，回归时它也是肉眼比对的基准图。
    #[test]
    fn spike_puts_glyph_pixels_into_the_pixmap() {
        let (png, painted) = spike_png();
        assert!(
            painted > 200,
            "「你」字在 {SPIKE_FONT_PX}px 下不该只落 {painted} 个像素 —— 要么没找到中文字体，要么混色路径没走通"
        );
        assert!(
            png.len() > 100 && &png[1..4] == b"PNG",
            "encode_png 出来的必须是真 PNG，got {} bytes",
            png.len()
        );
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/render-spike");
        std::fs::create_dir_all(dir).expect("存档目录要建得出来");
        let path = format!("{dir}/r1-preedit.png");
        std::fs::write(&path, &png).expect("存档要写得出去");
        println!("截图存档：{path}（字形像素 {painted}）");
    }

    /// 造一页候选：8 条，带拼音注释，有下一页。
    fn page8() -> ime_core::CandidatePage {
        let mut page = ime_core::CandidatePage::EMPTY;
        for (text, comment) in [
            ("你好", "nihao"),
            ("拟好", "nihao"),
            ("逆号", "nihao"),
            ("年高", "nian"),
            ("泥蒿", "nihao"),
            ("你号", "ni"),
            ("尼好", "ni"),
            ("拟号", "ni"),
        ] {
            assert!(page.push(Candidate::new(text, comment, CandidateKind::Phrase)));
        }
        page.has_next = true;
        page.total_candidates = 12;
        page
    }

    fn pixel(pix: &Pixmap, x: u32, y: u32) -> PremultipliedColorU8 {
        #[allow(clippy::cast_possible_truncation)]
        let idx = (y as usize) * (pix.width() as usize) + (x as usize);
        pix.pixels()[idx]
    }

    /// R2 的判据：**几何落位**与**高亮位置**必须等于 §3 的实测值。
    ///
    /// 取样点都刻意选在"胶囊端帽的内侧、文字够不到"的位置，避免被抗锯齿与字形干扰。
    #[test]
    fn popup_lands_the_measured_geometry_and_highlight() {
        let style = Style::DARK;
        let req = LayoutRequest {
            page: page8(),
            preedit: "nihao",
            show_comment: true,
        };
        let (w, h) = style.canvas(8);
        assert_eq!((w, h), (546, 82), "画布尺寸就是 §3 的实测值");
        let mut pix = Pixmap::new(w, h).expect("画布建得出来");
        pix.fill(Color::from_rgba8(0, 0, 0, 255));
        render_popup(&mut RenderCtx::new(), &req, &style, &mut pix);

        let geo = style.geometry;
        let preedit_mid = geo.preedit_h / 2;
        assert_eq!(
            pixel(&pix, 2, preedit_mid),
            style.colors.preedit_bg.premultiply(),
            "preedit 端帽内侧必须是它的底色"
        );
        let cand_y = geo.preedit_h + geo.gap;
        let cand_mid = cand_y + geo.candidate_h / 2;
        assert_eq!(
            pixel(&pix, 2, cand_mid),
            style.colors.candidate_bg.premultiply(),
            "候选条端帽内侧必须是候选底色"
        );
        assert_eq!(
            pixel(&pix, geo.pad_left + geo.highlight_w - 2, cand_mid),
            style.colors.highlight.premultiply(),
            "selected=0 ⇒ 高亮块必须落在第一个条目槽位上"
        );
        // 端帽之外（两条之间的缝）不该被任何胶囊盖住。
        assert_eq!(
            pixel(&pix, w / 2, cand_y - geo.gap / 2),
            PremultipliedColorU8::from_rgba(0, 0, 0, 255).unwrap(),
            "两条之间必须是透过去的背景"
        );

        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/render-spike");
        std::fs::create_dir_all(dir).expect("存档目录要建得出来");
        let path = format!("{dir}/r2-popup.png");
        std::fs::write(&path, pix.encode_png().expect("PNG 编码")).expect("存档写得出去");
        println!("截图存档：{path}");
    }

    /// D28=A 的渲染侧：高亮跟着**页上的** `selected` 走，不是永远亮第一格。
    #[test]
    fn highlight_follows_the_page_selection() {
        let style = Style::DARK;
        let mut page = page8();
        page.selected = 2;
        let req = LayoutRequest {
            page,
            preedit: "nihao",
            show_comment: false,
        };
        let (w, h) = style.canvas(8);
        let mut pix = Pixmap::new(w, h).expect("画布");
        pix.fill(Color::from_rgba8(0, 0, 0, 255));
        render_popup(&mut RenderCtx::new(), &req, &style, &mut pix);
        let geo = style.geometry;
        let cand_mid = geo.preedit_h + geo.gap + geo.candidate_h / 2;
        let slot_right = |i: u32| geo.pad_left + geo.item_pitch * i + geo.highlight_w - 2;
        assert_eq!(
            pixel(&pix, slot_right(2), cand_mid),
            style.colors.highlight.premultiply(),
            "selected=2 ⇒ 第三个槽位该亮"
        );
        assert_eq!(
            pixel(&pix, slot_right(0), cand_mid),
            style.colors.candidate_bg.premultiply(),
            "第一格不该还带着高亮"
        );
    }

    /// 缩放倍率要真的乘进去（分数缩放那一版的入口；这里先钉整数倍）。
    #[test]
    fn scale_multiplies_the_canvas() {
        let mut style = Style::DARK;
        assert_eq!(style.canvas(8), (546, 82));
        style.scale = 2;
        assert_eq!(style.canvas(8), (1092, 164));
    }

    /// 圆角这条：0.12 没有圆角矩形原语，胶囊靠"矩形 + 两端整圆"合成。
    /// 断言端帽内侧有色、而端帽外侧（同一行的 x=0）没有 —— 这就是"是圆的"的证据。
    #[test]
    fn capsule_is_round_because_the_corner_is_outside() {
        let mut pix = Pixmap::new(60, 30).expect("画布");
        pix.fill(Color::from_rgba8(0, 0, 0, 255));
        fill(
            &mut pix,
            capsule(0.0, 0.0, 60.0, 30.0),
            ColorU8::from_rgba(255, 0, 0, 255),
        );
        assert_eq!(
            pixel(&pix, 15, 15),
            ColorU8::from_rgba(255, 0, 0, 255).premultiply(),
            "中心该被盖上"
        );
        assert_eq!(
            pixel(&pix, 0, 0),
            PremultipliedColorU8::from_rgba(0, 0, 0, 255).unwrap(),
            "左上角是圆的 ⇒ 角上不该有色"
        );
    }

    /// 混色也得单独证：alpha=0 不许动目标，alpha=255 该整个盖掉，半覆盖落在中间。
    #[test]
    fn blend_respects_the_coverage_alpha() {
        let dst = PremultipliedColorU8::from_rgba(10, 20, 30, 255).unwrap();
        assert_eq!(blend(dst, ColorU8::from_rgba(255, 255, 255, 0)), dst);
        let full = blend(dst, ColorU8::from_rgba(200, 100, 50, 255));
        assert_eq!(
            (full.red(), full.green(), full.blue(), full.alpha()),
            (200, 100, 50, 255)
        );
        let half = blend(dst, ColorU8::from_rgba(255, 0, 0, 128));
        assert!(
            half.red() > 10 && half.red() < 255 && half.alpha() == 255,
            "半覆盖要落在两者之间：{}",
            half.red()
        );
    }
}
