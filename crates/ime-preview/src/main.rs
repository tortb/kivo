//! 候选窗离线预览：不接输入法、不要合成器，直接把 mock 数据画成 PNG。
//!
//! 用途有三：
//!
//! 1. **对图**：`cargo run -p ime-preview` 生成 `docs/preview/*.png`，与 `black.png` /
//!    `white.png` 并排看，判定"像不像"；
//! 2. **视觉回归**：`ime-ui` 的测试可以把这里的场景当基线，改样式就重出图对比；
//! 3. **调 token**：`--scale 2` 模拟 HiDPI，`--theme` 换配色，不用真机反复试。
//!
//! 参数：
//!
//! ```text
//! ime-preview [--out DIR] [--scale N] [--latin-font DIR] [--config FILE] [--bench FRAMES]
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use ime_core::{Candidate, CandidateKind, CandidatePage, InputMode};
use ime_ui::{Renderer, Snapshot};

/// 参考图里那一排候选，逐字照抄，方便截图并排比对。
const WORDS: [&str; 9] = [
    "你好", "你号", "泥好", "逆好", "你", "里好", "送号", "你豪", "拟好",
];

/// 造一页候选。
fn page(n: usize, selected: u32, has_prev: bool, has_next: bool) -> CandidatePage {
    let mut p = CandidatePage::EMPTY;
    for w in WORDS.iter().take(n.min(9)) {
        assert!(p.push(Candidate::new(w, "nihao", CandidateKind::Phrase)));
    }
    p.selected = selected;
    p.has_prev = has_prev;
    p.has_next = has_next;
    p.page_index = if has_prev { 1 } else { 0 };
    p.set_paging(p.page_index, 24, has_next, has_prev);
    p
}

/// 一个待渲染的场景。
struct Scene {
    /// 文件名（不含扩展名）。
    name: &'static str,
    /// 用哪套主题（`true` = 深色）。
    dark: bool,
    /// 预编辑串。
    preedit: &'static str,
    /// 已上屏片段。
    committed: &'static str,
    /// 输入模式。
    mode: InputMode,
    /// 候选页。
    page: CandidatePage,
    /// 是否画拼音注释。
    comment: bool,
}

impl Scene {
    fn new(name: &'static str, dark: bool) -> Self {
        Self {
            name,
            dark,
            preedit: "nihao",
            committed: "",
            mode: InputMode::Chinese,
            page: page(8, 0, false, true),
            comment: false,
        }
    }
}

fn scenes() -> Vec<Scene> {
    vec![
        // 参考图 1：深色、首页、第一个高亮、只有下一页。
        Scene::new("dark-first-page", true),
        // 参考图 2：浅色、同一页。
        Scene::new("light-first-page", false),
        // 翻到第二页：上一页可用、下一页不可用（两个箭头都在）。
        Scene {
            page: page(6, 0, true, false),
            ..Scene::new("dark-second-page", true)
        },
        Scene {
            page: page(6, 0, true, false),
            ..Scene::new("light-second-page", false)
        },
        // 部分上屏：已经上屏「你好」，还剩 ma。
        Scene {
            preedit: "ma",
            committed: "你好",
            page: page(5, 0, false, false),
            ..Scene::new("dark-partial", true)
        },
        Scene {
            preedit: "ma",
            committed: "你好",
            page: page(5, 0, false, false),
            ..Scene::new("light-partial", false)
        },
        // 高亮停在第 5 项（方向键走过之后）。
        Scene {
            page: page(8, 4, false, true),
            ..Scene::new("dark-highlight", true)
        },
        // 英文模式。
        Scene {
            mode: InputMode::English,
            page: page(0, 0, false, false),
            preedit: "hello",
            ..Scene::new("dark-english", true)
        },
        // 拼音注释打开（可选样式）。
        Scene {
            comment: true,
            ..Scene::new("dark-comment", true)
        },
        // 长拼音：验证不越界、不被裁歪。
        Scene {
            preedit: "zhuangkuangzhuangkuang",
            page: page(8, 0, false, true),
            ..Scene::new("dark-long-preedit", true)
        },
    ]
}

fn latin_dir() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/JetBrainsMono-2.304/fonts/ttf"
    ))
}

fn main() -> ExitCode {
    let mut out = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/preview"));
    let mut scale = 2.0f32;
    let mut latin = latin_dir();
    let mut config_path = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/themes/theme.toml"
    ));
    let mut bench = 0usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => match args.next() {
                Some(v) => out = PathBuf::from(v),
                None => return usage("--out 后面要跟目录"),
            },
            "--scale" => match args.next().and_then(|v| v.parse::<f32>().ok()) {
                Some(v) if v > 0.0 => scale = v,
                _ => return usage("--scale 需要正数"),
            },
            "--latin-font" => match args.next() {
                Some(v) => latin = PathBuf::from(v),
                None => return usage("--latin-font 后面要跟目录"),
            },
            "--config" => match args.next() {
                Some(v) => config_path = PathBuf::from(v),
                None => return usage("--config 后面要跟 theme.toml"),
            },
            "--bench" => match args.next().and_then(|v| v.parse::<usize>().ok()) {
                Some(v) if v > 0 => bench = v,
                _ => return usage("--bench 需要正整数（帧数）"),
            },
            "--help" | "-h" => return usage(""),
            other => return usage(&format!("不认识的参数: {other}")),
        }
    }

    if let Err(e) = std::fs::create_dir_all(&out) {
        eprintln!("输出目录建不出来 {}: {e}", out.display());
        return ExitCode::from(1);
    }

    let loaded = match ime_config::load_path(&config_path) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    for warning in &loaded.warnings {
        eprintln!("配置: {warning}");
    }
    let config = loaded.config;
    let dark = config.theme_for(true);
    let mut renderer = Renderer::new(&dark, Some(&latin), None);
    let cjk = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/cjk"
    ));
    if cjk.is_dir() {
        renderer.text.load_font_dir(&cjk);
    }
    for err in renderer.icon_errors() {
        eprintln!("图标: {err}");
    }

    if bench > 0 {
        return run_bench(&config, &latin, scale, bench);
    }

    for scene in scenes() {
        let theme = &config.theme_for(scene.dark);
        renderer.reconfigure(theme, None);
        let snap = Snapshot {
            preedit: scene.preedit,
            committed: scene.committed,
            caret_bytes: scene.preedit.len(),
            mode: scene.mode,
            page: scene.page,
            show_comment: scene.comment,
            hovered: None,
        };
        let layout = renderer.layout(&snap, theme, scale);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (w, h) = (layout.width.ceil() as u32, layout.height.ceil() as u32);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let pad = (theme.shadow.blur * scale) as u32 + 4;
        let Some(mut pix) = tiny_skia::Pixmap::new(w, h) else {
            eprintln!("{}: 画布 {}×{} 建不出来", scene.name, w, h);
            return ExitCode::from(1);
        };
        renderer.draw(&snap, theme, &layout, &mut pix);
        // 贴到一个仿参考图的壁纸上：半透明底色与投影只有在背景上才看得出来。
        let Some(mut canvas) = tiny_skia::Pixmap::new(w + pad * 2, h + pad * 2) else {
            eprintln!("{}: 底图建不出来", scene.name);
            return ExitCode::from(1);
        };
        paint_wallpaper(&mut canvas, scene.dark);
        ime_ui::text::blit(&mut canvas, &pix, pad as i32, pad as i32);
        let (w, h) = (canvas.width(), canvas.height());
        let path = out.join(format!("{}.png", scene.name));
        match canvas.encode_png() {
            Ok(bytes) => {
                if let Err(e) = std::fs::write(&path, bytes) {
                    eprintln!("{} 写不出去: {e}", path.display());
                    return ExitCode::from(1);
                }
                println!("{}  {}×{}  {}", path.display(), w, h, theme.name);
            }
            Err(e) => {
                eprintln!("PNG 编码失败 {}: {e}", scene.name);
                return ExitCode::from(1);
            }
        }
    }
    ExitCode::SUCCESS
}

fn percentile(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// 连续按键的渲染基准：只打渲染层，不含引擎。
///
/// 每帧都重新建 Pixmap（真机也是一帧一张），并把 layout 算进去；输入串长度循环变化，
/// 覆盖"每按一个键都要重新排版"的最坏路径。
fn run_bench(
    config: &ime_config::Config,
    latin: &std::path::Path,
    scale: f32,
    frames: usize,
) -> ExitCode {
    let theme = config.theme_for(true);
    let mut renderer = Renderer::new(&theme, Some(latin), None);
    let page = page(8, 0, false, true);
    let pres = ["n", "ni", "nih", "niha", "nihao", "nihaoa", "nihao"];
    let make = |preedit: &'static str| Snapshot {
        preedit,
        caret_bytes: preedit.len(),
        mode: InputMode::Chinese,
        page,
        show_comment: false,
        ..Snapshot::default()
    };
    // 冷启动首帧（前端会在 startup 调 prewarm，这里量的是没有预热时的最坏值）。
    let first = Instant::now();
    {
        let snap = make("nihao");
        let layout = renderer.layout(&snap, &theme, scale);
        let (w, h) = (layout.width.ceil() as u32, layout.height.ceil() as u32);
        let mut pix = tiny_skia::Pixmap::new(w, h).expect("画布");
        renderer.draw(&snap, &theme, &layout, &mut pix);
    }
    let first_us = first.elapsed().as_micros();
    let warm_start = Instant::now();
    renderer.prewarm(&theme, scale);
    let prewarm_us = warm_start.elapsed().as_micros();
    let first_warm = Instant::now();
    {
        let snap = make("nihao");
        let layout = renderer.layout(&snap, &theme, scale);
        let (w, h) = (layout.width.ceil() as u32, layout.height.ceil() as u32);
        let mut pix = tiny_skia::Pixmap::new(w, h).expect("画布");
        renderer.draw(&snap, &theme, &layout, &mut pix);
    }
    let first_warm_us = first_warm.elapsed().as_micros();
    for i in 0..200 {
        let snap = make(pres[i % pres.len()]);
        let layout = renderer.layout(&snap, &theme, scale);
        let (w, h) = (layout.width.ceil() as u32, layout.height.ceil() as u32);
        let mut pix = tiny_skia::Pixmap::new(w, h).expect("画布");
        renderer.draw(&snap, &theme, &layout, &mut pix);
    }
    let mut samples = Vec::with_capacity(frames);
    for i in 0..frames {
        let snap = make(pres[i % pres.len()]);
        let started = Instant::now();
        let layout = renderer.layout(&snap, &theme, scale);
        let (w, h) = (layout.width.ceil() as u32, layout.height.ceil() as u32);
        let mut pix = tiny_skia::Pixmap::new(w, h).expect("画布");
        renderer.draw(&snap, &theme, &layout, &mut pix);
        samples.push(started.elapsed().as_micros());
    }
    samples.sort_unstable();
    let p50 = percentile(&samples, 0.50);
    let p90 = percentile(&samples, 0.90);
    let p99 = percentile(&samples, 0.99);
    let p999 = percentile(&samples, 0.999);
    let max = samples.last().copied().unwrap_or(0);
    let mean = samples.iter().sum::<u128>() / samples.len() as u128;
    println!("popup_render scale={scale} frames={frames}");
    println!("  冷启动首帧 {first_us}µs；prewarm {prewarm_us}µs；预热后首帧 {first_warm_us}µs");
    println!("  P50 {p50}µs  P90 {p90}µs  P99 {p99}µs  P99.9 {p999}µs  max {max}µs  mean {mean}µs");
    let budget = if scale >= 1.5 { 16_000 } else { 8_000 };
    if p99 > budget {
        eprintln!("P99 {p99}µs 超过预算 {budget}µs");
        return ExitCode::from(1);
    }
    println!("  预算：P99 ≤ {budget}µs（scale={scale}）通过");
    ExitCode::SUCCESS
}

/// 仿参考图的壁纸：垂直渐变 + 一点点斜向光影。
fn paint_wallpaper(canvas: &mut tiny_skia::Pixmap, dark: bool) {
    let (top, bottom) = if dark {
        ([0x28u8, 0x33, 0x4E], [0x14u8, 0x1B, 0x2C])
    } else {
        ([0xF7u8, 0xDD, 0xE8], [0xDEu8, 0xD6, 0xF2])
    };
    let h = canvas.height();
    for y in 0..h {
        #[allow(clippy::cast_precision_loss)]
        let t = y as f32 / (h.max(1) - 1) as f32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let mix = |a: u8, b: u8| -> u8 {
            (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8
        };
        let color = tiny_skia::Color::from_rgba8(
            mix(top[0], bottom[0]),
            mix(top[1], bottom[1]),
            mix(top[2], bottom[2]),
            255,
        );
        let w = canvas.width();
        let row = tiny_skia::Rect::from_xywh(0.0, y as f32, w as f32, 1.0);
        if let Some(rect) = row {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color(color);
            canvas.fill_rect(rect, &paint, tiny_skia::Transform::default(), None);
        }
    }
}

fn usage(msg: &str) -> ExitCode {
    if !msg.is_empty() {
        eprintln!("{msg}");
    }
    eprintln!(
        "用法: ime-preview [--out DIR] [--scale N] [--latin-font DIR] [--config FILE] [--bench FRAMES]\n\
         默认输出到 docs/preview/，缩放 2 倍（与参考图同尺度）"
    );
    ExitCode::from(2)
}
