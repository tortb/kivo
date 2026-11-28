//! 视觉回归：同一条 mock 状态渲染出的像素，必须和仓库里的基线 PNG 一致。
//!
//! 基线不是"我觉得像"：它由本程序的渲染器生成并由 git 锁定。改主题/布局后
//! 跑 `RUSTIME_BLESS=1 cargo test -p ime-ui --test golden` 重新出图，再在 diff 里
//! 审查每一处像素变化。比较用宽容差（字体在不同系统上会有 1~2 级抗锯齿差异），
//! 但**尺寸、配色、几何**的变化必然超过容差。

use std::path::{Path, PathBuf};

use ime_core::{Candidate, CandidateKind, CandidatePage, InputMode};
use ime_ui::{Renderer, Snapshot, Theme};
use tiny_skia::Pixmap;

fn latin_dir() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/JetBrainsMono-2.304/fonts/ttf"
    ))
}

fn page() -> CandidatePage {
    let mut p = CandidatePage::EMPTY;
    for word in ["你好", "你号", "泥好", "逆好", "你", "里好", "送号", "你豪"] {
        assert!(p.push(Candidate::new(word, "nihao", CandidateKind::Phrase)));
    }
    p.has_next = true;
    p
}

fn render(dark: bool) -> Pixmap {
    let theme = if dark { Theme::dark() } else { Theme::light() };
    let mut renderer = Renderer::new(&theme, Some(&latin_dir()), None);
    let cjk = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/cjk"
    ));
    if cjk.is_dir() {
        renderer.text.load_font_dir(&cjk);
    }
    let snap = Snapshot {
        preedit: "nihao",
        caret_bytes: 5,
        mode: InputMode::Chinese,
        page: page(),
        ..Snapshot::default()
    };
    let layout = renderer.layout(&snap, &theme, 1.0);
    let mut pix =
        Pixmap::new(layout.width.ceil() as u32, layout.height.ceil() as u32).expect("画布尺寸合法");
    renderer.draw(&snap, &theme, &layout, &mut pix);
    pix
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn compare(name: &str, actual: &Pixmap) {
    let path = fixture(name);
    if std::env::var_os("RUSTIME_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual.encode_png().expect("编码 PNG")).unwrap();
        eprintln!("已更新基线 {}", path.display());
        return;
    }
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "缺少基线 {}：{e}\n先跑 RUSTIME_BLESS=1 cargo test -p ime-ui --test golden",
            path.display()
        )
    });
    let base = Pixmap::decode_png(&bytes).expect("基线 PNG 可解码");
    assert_eq!(
        (base.width(), base.height()),
        (actual.width(), actual.height()),
        "{name}: 画布尺寸变了"
    );
    let mut different = 0usize;
    let mut worst = 0u8;
    let mut total_delta = 0u64;
    for (a, b) in base.pixels().iter().zip(actual.pixels()) {
        let (ar, ag, ab, aa) = (a.red(), a.green(), a.blue(), a.alpha());
        let (br, bg, bb, ba) = (b.red(), b.green(), b.blue(), b.alpha());
        let delta = [
            ar.abs_diff(br),
            ag.abs_diff(bg),
            ab.abs_diff(bb),
            aa.abs_diff(ba),
        ]
        .into_iter()
        .max()
        .unwrap_or(0);
        worst = worst.max(delta);
        total_delta += u64::from(delta);
        if delta > 8 {
            different += 1;
        }
    }
    let total = base.pixels().len();
    let mean = total_delta as f64 / total as f64;
    eprintln!(
        "{name}: {total} px, >8 的像素 {different} ({:.3}%), 平均差 {mean:.3}, 最大 {worst}",
        100.0 * different as f64 / total as f64
    );
    assert!(
        different * 100 <= total * 2,
        "{name}: 超过 2% 的像素差异大于 8 级 —— 视觉回归失败"
    );
    assert!(mean < 1.5, "{name}: 平均差 {mean:.3} 过大");
}

#[test]
fn dark_and_light_match_the_checked_in_baselines() {
    compare("dark-nihao.png", &render(true));
    compare("light-nihao.png", &render(false));
}
