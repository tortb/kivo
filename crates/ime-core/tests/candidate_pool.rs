//! 候选池行为的真实词库回归：单字母简拼、单音节整串翻页、`ni → 你` 不受污染。
//!
//! 依赖 `build/zh-rime-ice.ridx`；缺该产物时打印「未验证」并跳过，
//! **不把 SKIP 报成 PASS**（与 golden / consistency 测试同一口径）。
//!
//! 背景：格子每个音节跨度只收 `MAX_EDGES_PER_SPAN`（8）条词条，单音节输入
//! 曾因此只剩一页候选、翻页无效；单字母（`d`）则因简拼索引不含 1 字母键
//! 而整个没有候选。这两个缺陷都由候选层的补池修复（`engine_impl::refresh`），
//! 本文件钉住修复后的行为。

use std::path::PathBuf;

use ime_core::candidate::CandidateKind;
use ime_core::dict::Dict;
use ime_core::engine::ImeEngine;
use ime_core::engine_impl::PinyinEngine;
use ime_core::input::{Key, KeyEvent, Modifiers};
use ime_core::prefix::KeyPrefixes;

fn real_dict() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx");
    path.is_file().then_some(path)
}

fn press(engine: &mut PinyinEngine<'_>, key: Key, time_us: u64) -> ime_core::EngineOutput {
    engine.process_key(KeyEvent::press(key, Modifiers::NONE, time_us))
}

fn type_letters(engine: &mut PinyinEngine<'_>, text: &str) {
    for (i, c) in text.chars().enumerate() {
        press(engine, Key::Letter(c), i as u64);
    }
}

#[test]
fn single_letter_lists_high_frequency_singles_and_pages() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过单字母用例");
        return;
    };
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = PinyinEngine::new(&dict, &prefixes);
    engine.attach_initials(true);

    let out = press(&mut engine, Key::Letter('d'), 0);
    assert!(out.consumed, "单字母必须由引擎消费（否则会被打进输入框）");
    assert!(
        out.candidates.total_candidates > 8,
        "单字母要有不止一页候选（实际 {} 条）",
        out.candidates.total_candidates
    );
    let visible = out.candidates.visible();
    assert_eq!(visible[0].text.as_str(), "的", "d 的首选应是最高频单字");
    assert!(
        visible
            .iter()
            .all(|c| matches!(c.kind, CandidateKind::SingleChar)),
        "单字母只收单字"
    );
    assert!(out.candidates.has_next, "多页时必须能翻页");

    let paged = press(&mut engine, Key::PageDown, 1);
    assert_eq!(paged.candidates.page_index, 1, "PageDown 要真正翻页");
    assert!(!paged.candidates.visible().is_empty(), "第二页不能是空页");
    assert_ne!(
        paged.candidates.visible()[0].text.as_str(),
        visible[0].text.as_str(),
        "第二页首条必须与首页不同"
    );
}

#[test]
fn whole_syllable_input_pages_beyond_one_screen() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过整音节用例");
        return;
    };
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = PinyinEngine::new(&dict, &prefixes);
    engine.attach_initials(true);

    engine.reset();
    let mut last = None;
    for (i, c) in "yi".chars().enumerate() {
        last = Some(press(&mut engine, Key::Letter(c), 100 + i as u64));
    }
    let page = last.expect("输入了字母").candidates;
    assert!(
        page.total_candidates > 8,
        "整音节 yi 的候选必须超过一页（实际 {} 条）",
        page.total_candidates
    );
    assert_eq!(page.visible()[0].text.as_str(), "一", "首选仍是整句");
    assert!(page.has_next);

    let paged = press(&mut engine, Key::PageDown, 200).candidates;
    assert_eq!(paged.page_index, 1);
    assert!(!paged.visible().is_empty());
    assert_ne!(
        paged.visible()[0].text.as_str(),
        page.visible()[0].text.as_str()
    );
}

/// `ni` 的「你」必须整串覆盖（span=2），不能被 1 字母简拼的 `n` 边抢到 span=1：
/// 空格之后 preedit 必须清空、上屏只有「你」。
#[test]
fn prefix_path_is_not_hijacked_by_single_letter_initials() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过简拼回归");
        return;
    };
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = PinyinEngine::new(&dict, &prefixes);
    engine.attach_initials(true);

    type_letters(&mut engine, "ni");
    let out = press(&mut engine, Key::Space, 10);
    assert_eq!(out.commit.as_deref(), Some("你"));
    assert!(
        out.preedit.text.is_empty(),
        "上屏后组合必须清空（卡住 'i' 就是简拼边污染）"
    );
    assert!(out.candidates.visible().is_empty());
}
