//! Shift 单击切换中英的行为回归。
//!
//! 组合中单击 Shift：已敲的拼音必须**原样上屏**并清空组合/候选（rime 惯例，
//! 不吞键）。此前只翻转 `chinese_mode` 而保留组合，切到英文后字母全部直通，
//! preedit 再没有清理时机，拼音会一直卡在屏幕上。
//!
//! 依赖 `build/zh-rime-ice.ridx`；缺该产物时打印「未验证」并跳过。

use std::path::PathBuf;

use ime_core::dict::Dict;
use ime_core::engine::ImeEngine;
use ime_core::engine_impl::PinyinEngine;
use ime_core::input::{BareModifier, Key, KeyEvent, Modifiers};
use ime_core::prefix::KeyPrefixes;
use ime_core::InputMode;

fn real_dict() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx");
    path.is_file().then_some(path)
}

fn engine<'d>(dict: &'d Dict, prefixes: &'d KeyPrefixes) -> PinyinEngine<'d> {
    let mut engine = PinyinEngine::new(dict, prefixes);
    engine.attach_initials(true);
    engine
}

fn press(engine: &mut PinyinEngine<'_>, key: Key, time_us: u64) -> ime_core::EngineOutput {
    engine.process_key(KeyEvent::press(key, Modifiers::NONE, time_us))
}

fn type_letters(engine: &mut PinyinEngine<'_>, text: &str, base_us: u64) {
    for (i, c) in text.chars().enumerate() {
        press(engine, Key::Letter(c), base_us + i as u64);
    }
}

/// 与真实键盘一致：按下带 SHIFT，抬起时修饰位已复位。
fn shift_tap(engine: &mut PinyinEngine<'_>, time_us: u64) -> ime_core::EngineOutput {
    engine.process_key(KeyEvent::press(
        Key::BareModifier(BareModifier::Shift),
        Modifiers::SHIFT,
        time_us,
    ));
    engine.process_key(KeyEvent::release(
        Key::BareModifier(BareModifier::Shift),
        Modifiers::NONE,
        time_us + 1,
    ))
}

#[test]
fn shift_tap_mid_composition_commits_raw_pinyin_and_clears() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过 Shift 切换用例");
        return;
    };
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = engine(&dict, &prefixes);

    // 先确认输入的确实是拼音：有 preedit、有候选。
    type_letters(&mut engine, "nih", 0);
    let composing = press(&mut engine, Key::PageDown, 5);
    assert_eq!(composing.preedit.text.as_str(), "nih");

    let out = shift_tap(&mut engine, 10);
    assert!(out.consumed, "切换中英不能把键漏给应用");
    assert_eq!(
        out.commit.as_deref(),
        Some("nih"),
        "组合中切英文必须把已敲的拼音原样上屏"
    );
    assert!(out.preedit.text.is_empty(), "上屏后 preedit 必须清空");
    assert!(out.candidates.visible().is_empty(), "上屏后候选必须收起");
    assert_eq!(engine.mode(), InputMode::English, "单击 Shift 切到英文");
    assert!(engine.composition().is_empty(), "组合状态必须复位");
}

#[test]
fn shift_tap_with_empty_composition_only_switches_mode() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过 Shift 切换用例");
        return;
    };
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = engine(&dict, &prefixes);

    let out = shift_tap(&mut engine, 0);
    assert!(out.commit.is_none(), "没有组合时切换不带任何提交");
    assert!(out.preedit.text.is_empty());
    assert_eq!(engine.mode(), InputMode::English);

    // 英文模式下字母直通（应用自己处理），再切回来。
    let passed = press(&mut engine, Key::Letter('a'), 10);
    assert!(!passed.consumed, "英文模式下字母必须交还应用");
    let back = shift_tap(&mut engine, 20);
    assert!(back.commit.is_none());
    assert_eq!(engine.mode(), InputMode::Chinese);
}

/// 按住 Shift 打大写英文：Shift 属于组合路径，松开后必须留在英文模式；
/// 之后单独单击 Shift 仍要能正常切换（标志位要复位干净）。
#[test]
fn shift_letter_chord_does_not_toggle_mode() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过 Shift 切换用例");
        return;
    };
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = engine(&dict, &prefixes);

    shift_tap(&mut engine, 0);
    assert_eq!(engine.mode(), InputMode::English);

    engine.process_key(KeyEvent::press(
        Key::BareModifier(BareModifier::Shift),
        Modifiers::SHIFT,
        10,
    ));
    let passed = engine.process_key(KeyEvent::press(Key::Letter('k'), Modifiers::SHIFT, 11));
    assert!(!passed.consumed, "英文模式下大写字母必须交还应用");
    engine.process_key(KeyEvent::release(Key::Letter('k'), Modifiers::SHIFT, 12));
    engine.process_key(KeyEvent::release(
        Key::BareModifier(BareModifier::Shift),
        Modifiers::NONE,
        13,
    ));
    assert_eq!(
        engine.mode(),
        InputMode::English,
        "Shift+字母是组合，松开 Shift 不得触发单击切换"
    );

    shift_tap(&mut engine, 20);
    assert_eq!(
        engine.mode(),
        InputMode::Chinese,
        "组合结束后单击 Shift 仍要能切回中文"
    );
}

/// 组合中 Shift 后英文模式不残留：切回中文再输入，组合从零开始。
#[test]
fn composing_state_is_clean_after_switch_back() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过 Shift 切换用例");
        return;
    };
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    let mut engine = engine(&dict, &prefixes);

    type_letters(&mut engine, "ni", 0);
    let switched = shift_tap(&mut engine, 10);
    assert_eq!(switched.commit.as_deref(), Some("ni"));

    shift_tap(&mut engine, 20); // 回到中文
    let out = press(&mut engine, Key::Letter('n'), 30);
    assert!(out.consumed);
    assert_eq!(
        out.preedit.text.as_str(),
        "n",
        "新组合必须从刚敲的字母开始，不能带出切换前的残留"
    );
}
