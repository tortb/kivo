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
use tiny_skia::{Color, ColorU8, Paint, Pixmap, PremultipliedColorU8, Rect, Transform};

/// 参考图实测的 preedit 胶囊高度（`docs/phase-6.md` §3）。
pub const PREEDIT_H: u32 = 70;
/// spike 画布宽度。
pub const SPIKE_W: u32 = 260;
/// spike 字号（px），与参考图 preedit 的观感量级一致。
pub const SPIKE_FONT_PX: f32 = 28.0;
/// 中文字形走思源同源（本机 `Noto Sans CJK SC`）；拉丁在 R2 换成 JetBrains Mono。
pub const CJK_FAMILY: &str = "Noto Sans CJK SC";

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
    size_px: f32,
    ink: ColorU8,
) -> u32 {
    let metrics = Metrics::new(size_px, size_px * 1.4);
    let mut buf = Buffer::new(&mut ctx.font, metrics);
    // set_size 收 &mut FontSystem（Buffer 侧的那个重载），排版盒要大于原点偏移。
    buf.set_size(
        &mut ctx.font,
        Some((pix.width() as f32).max(x + 1.0) - x),
        Some((pix.height() as f32).max(y + 1.0) - y),
    );
    let attrs = Attrs::new().family(Family::Name(CJK_FAMILY));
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
///
/// 圆角**故意还没做**：`Radii`/`RoundedRect` 的导出路径本轮没核到（`docs/phase-7.md` §2），
/// spike 用直角矩形顶上 —— 它只回答"字形像素进没进缓冲"这一个问题。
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
        SPIKE_FONT_PX,
        ink,
    );
    (pix.encode_png().expect("PNG 编码不该失败"), painted)
}

#[cfg(test)]
mod tests {
    use super::*;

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
