//! 排版与文字位图缓存。
//!
//! 一帧里同一串文字只排一次版：结果按 `(文本, 字号, 字体族, 颜色)` 存成一张小
//! `Pixmap`，之后每帧只是把这几个小块 blit 上去。这是"按键到像素"能压进个位数毫秒的
//! 关键 —— 上一版每帧都会为每个候选项新建 `Buffer` 并逐像素调闭包。

use std::collections::HashMap;

use cosmic_text::{
    Attrs, Buffer, Color as CColor, Family, FontSystem, Metrics, Shaping, SwashCache,
};
use tiny_skia::{Color, ColorU8, Pixmap, PremultipliedColorU8};

use crate::theme::Rgba;

/// 一张已排好版的文字位图。高度是行高（同字号的文本共享同一条基线）。
pub struct TextRun {
    /// 排版宽度（逻辑 px，未乘缩放；乘了缩放的位图按像素尺寸存放）。
    pub width: f32,
    /// 位图高度（= 行高）。
    pub height: f32,
    /// 已按颜色画好的位图（预乘 RGBA）。
    pub pixmap: Pixmap,
}

impl TextRun {
    /// 位图像素高度。
    #[must_use]
    pub fn px_h(&self) -> u32 {
        self.pixmap.height()
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct RunKey {
    text: String,
    /// 字号 ×10 取整：避免 f32 做 Hash 键。
    size_x10: u32,
    family_idx: u8,
    color: Rgba,
}

/// 字体系统 + 字形缓存 + 排版结果缓存。
pub struct TextEngine {
    font: FontSystem,
    cache: SwashCache,
    runs: HashMap<RunKey, TextRun>,
    /// 当前字体族候选链（`cjk` 与 `latin` 各一组）。
    cjk: Vec<String>,
    latin: Vec<String>,
    /// 统计：命中/未命中，日志与基准里要报。
    hits: u64,
    misses: u64,
}

/// 用哪条字体链。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    /// 中文（候选词）。
    Cjk,
    /// 拉丁/数字/箭头（拼音、序号、注释）。
    Latin,
}

/// 行高相对字号的倍数：固定下来，同一字号的文本才有同一条基线。
const LINE_RATIO: f32 = 1.30;

impl TextEngine {
    /// 建一套字体系统（只在进程启动时建一次：要扫系统字体目录）。
    #[must_use]
    pub fn new(cjk: Vec<String>, latin: Vec<String>) -> Self {
        Self {
            font: FontSystem::new(),
            cache: SwashCache::new(),
            runs: HashMap::new(),
            cjk,
            latin,
            hits: 0,
            misses: 0,
        }
    }

    /// 额外挂上一个字体目录（随包的 JetBrains Mono 就这么进来）。
    pub fn load_font_dir(&mut self, dir: &std::path::Path) {
        if dir.is_dir() {
            self.font.db_mut().load_fonts_dir(dir);
        }
    }

    /// 命中/未命中统计。
    #[must_use]
    pub fn stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }

    /// 清空排版缓存（主题/缩放变化后强制重排）。
    pub fn clear(&mut self) {
        self.runs.clear();
    }

    /// 换字体链（配置热重载时）。
    pub fn set_families(&mut self, cjk: Vec<String>, latin: Vec<String>) {
        if self.cjk != cjk || self.latin != latin {
            self.cjk = cjk;
            self.latin = latin;
            self.runs.clear();
        }
    }

    /// 量一段文字有多宽（逻辑 px）。
    pub fn width(&mut self, text: &str, px: f32, face: Face, color: Rgba) -> f32 {
        self.run(text, px, face, color).width
    }

    /// 取（必要时排版并光栅化）一段文字。
    ///
    /// `px` 是**已乘过缩放的物理像素字号**：这样同一份缓存在 1x/2x 下各自独立，
    /// 拿到的位图直接就能 blit，不用再做一次缩放（缩放会糊）。
    pub fn run(&mut self, text: &str, px: f32, face: Face, color: Rgba) -> &TextRun {
        let key = RunKey {
            text: text.to_string(),
            size_x10: (px * 10.0).round().max(1.0) as u32,
            family_idx: match face {
                Face::Cjk => 0,
                Face::Latin => 1,
            },
            color,
        };
        if !self.runs.contains_key(&key) {
            self.misses += 1;
            let families = match face {
                Face::Cjk => self.cjk.clone(),
                Face::Latin => self.latin.clone(),
            };
            let run = self.shape(text, px, &families, color);
            self.runs.insert(key.clone(), run);
        } else {
            self.hits += 1;
        }
        self.runs.get(&key).expect("刚刚插入过")
    }

    fn shape(&mut self, text: &str, px: f32, families: &[String], color: Rgba) -> TextRun {
        let line_h = (px * LINE_RATIO).ceil().max(1.0);
        let mut buf = Buffer::new(&mut self.font, Metrics::new(px, line_h));
        // 不定宽：让 cosmic-text 自己决定行宽，我们只关心它排出来多宽。
        buf.set_size(&mut self.font, None, None);
        let family = families.first().map_or("sans-serif", String::as_str);
        let attrs = Attrs::new().family(Family::Name(family));
        buf.set_text(&mut self.font, text, &attrs, Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.font, false);

        let mut width = 0.0f32;
        for run in buf.layout_runs() {
            width = width.max(run.line_w);
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let w = (width.ceil() as u32).max(1);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let h = (line_h as u32).max(1);
        let Some(mut pix) = Pixmap::new(w, h) else {
            // 尺寸不合法（极端字号）时给一张 1×1 的空图，绝不让调用方拿到 None。
            let empty = Pixmap::new(1, 1).expect("1×1 一定合法");
            return TextRun {
                width: 0.0,
                height: 0.0,
                pixmap: empty,
            };
        };
        let ink = CColor::rgba(color.r, color.g, color.b, color.a);
        let (pw, ph) = (pix.width(), pix.height());
        buf.draw(
            &mut self.font,
            &mut self.cache,
            ink,
            |gx, gy, _gw, _gh, pc: CColor| {
                if gx < 0 || gy < 0 {
                    return;
                }
                #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
                let (ix, iy) = (gx as u32, gy as u32);
                if ix >= pw || iy >= ph {
                    return;
                }
                let idx = (iy * pw + ix) as usize;
                let Some(dst) = pix.pixels_mut().get_mut(idx) else {
                    return;
                };
                let [r, g, b, a] = pc.as_rgba();
                *dst = blend(*dst, ColorU8::from_rgba(r, g, b, a));
            },
        );
        TextRun {
            width,
            height: line_h,
            pixmap: pix,
        }
    }
}

/// `src over dst`，在**预乘 u8** 空间里算。
pub fn blend(dst: PremultipliedColorU8, src: ColorU8) -> PremultipliedColorU8 {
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

/// 把一张预乘位图贴到目标缓冲的 `(x, y)`（像素坐标，可为负）。
///
/// 只扫可见像素；全透明的像素直接跳过 —— 文字块里大部分面积是空的。
pub fn blit(dst: &mut Pixmap, src: &Pixmap, x: i32, y: i32) {
    let (dw, dh) = (dst.width() as i32, dst.height() as i32);
    let (sw, sh) = (src.width() as i32, src.height() as i32);
    for sy in 0..sh {
        let dy = y + sy;
        if dy < 0 || dy >= dh {
            continue;
        }
        for sx in 0..sw {
            let dx = x + sx;
            if dx < 0 || dx >= dw {
                continue;
            }
            let s = src.pixels()[(sy * sw + sx) as usize];
            if s.alpha() == 0 {
                continue;
            }
            let idx = (dy * dw + dx) as usize;
            let Some(d) = dst.pixels_mut().get_mut(idx) else {
                continue;
            };
            *d = over_premul(*d, s);
        }
    }
}

/// 预乘空间里的 `src over dst`：`out = src + dst·(1 − src.a)`。
#[must_use]
pub fn over_premul(dst: PremultipliedColorU8, src: PremultipliedColorU8) -> PremultipliedColorU8 {
    if src.alpha() == 255 {
        return src;
    }
    if src.alpha() == 0 {
        return dst;
    }
    let inv = u32::from(255 - src.alpha());
    let mix = |s: u8, d: u8| -> u8 {
        u8::try_from(u32::from(s) + u32::from(d) * inv / 255).unwrap_or(255)
    };
    PremultipliedColorU8::from_rgba(
        mix(src.red(), dst.red()),
        mix(src.green(), dst.green()),
        mix(src.blue(), dst.blue()),
        mix(src.alpha(), dst.alpha()),
    )
    .unwrap_or(src)
}

/// 用纯色填满整张画布（`a = 0` 即清成透明）。
pub fn clear(pix: &mut Pixmap, color: Rgba) {
    pix.fill(Color::from_rgba8(color.r, color.g, color.b, color.a));
}
