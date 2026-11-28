//! 阶段 3 任务 5 + 任务 7：候选生成与引擎级按键行为。
//!
//! 词库是合成的（进 CI，不依赖 `third_party/`），这样候选条数、排序都能算准：
//! 键 `ni` 有 7 个单字，键 `ni hao` 有 2 个词组，所以 `nihao` 的候选池固定是
//! 「1 条整句 + 1 条词组 + 7 个单字 = 9 条」，正好跨两页（每页 7 条）。
//!
//! 每条断言只盯**外部可见的输出**（consumed / preedit / 候选页 / commit），
//! 不看引擎内部字段 —— 这样测的是行为，不是实现。

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use ime_core::candidate::CandidateKind;
use ime_core::dict::Dict;
use ime_core::engine::ImeEngine;
use ime_core::engine_impl::{EngineConfig, PinyinEngine, DEFAULT_PAGE_SIZE};
use ime_core::input::{Arrow, BareModifier, Key, KeyEvent, Modifiers};
use ime_core::lattice::MAX_INPUT_BYTES;
use ime_core::output::EngineOutput;
use ime_core::prefix::KeyPrefixes;

const CORPUS: &str = concat!(
    "你\tni\t500000\n",
    "尼\tni\t300000\n",
    "泥\tni\t250000\n",
    "呢\tni\t200000\n",
    "拟\tni\t150000\n",
    "逆\tni\t100000\n",
    "匿\tni\t50000\n",
    "好\thao\t400000\n",
    "你好\tni hao\t900000\n",
    "泥好\tni hao\t100\n",
    "中\tzhong\t800000\n",
    "国\tguo\t700000\n",
    "中国\tzhong guo\t600000\n",
    "人\tren\t200000\n",
    "民\tmin\t300000\n",
    "人民\tren min\t500000\n",
);

/// `nihao` 的候选池大小：整句 1 + 词组 1（另一条词组与整句同文本，被去重）+ 单字 7。
const NIHAO_POOL: u32 = 9;

static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Fix {
    path: PathBuf,
    dict: Dict,
    prefixes: KeyPrefixes,
}

fn fix() -> Fix {
    let src = ime_dict_tool::DictSource::from_text(
        "engine.dict.yaml".to_string(),
        format!("---\nname: engine\nversion: \"1.0\"\nsort: by_weight\n...\n{CORPUS}"),
    )
    .expect("合成词库可解析");
    let built = ime_dict_tool::assemble(vec![src], "engine-test").expect("合成词库可构建");
    let path = std::env::temp_dir().join(format!(
        "ime-engine-{}-{}.ridx",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, &built.bytes).expect("临时词库可写");
    let dict = Dict::open(&path).expect("词库可打开");
    let prefixes = KeyPrefixes::from_dict(&dict).expect("前缀集合可构建");
    Fix {
        path,
        dict,
        prefixes,
    }
}

/// 新引擎 + 新格子；每个测试各自持有，避免相互污染。
fn engine(fx: &Fix) -> PinyinEngine<'_> {
    PinyinEngine::new(&fx.dict, &fx.prefixes)
}

fn press(key: Key, mods: Modifiers, t: u64) -> KeyEvent {
    KeyEvent::press(key, mods, t)
}

/// 按下一个可打印字符（字母/数字/标点都走同一条路：`Key::from_char`）。
fn type_char(e: &mut PinyinEngine<'_>, c: char, t: u64) -> EngineOutput {
    e.process_key(press(Key::from_char(c), Modifiers::NONE, t))
}

/// 连续输入一串字符，返回最后一次按键的输出。
fn type_all(e: &mut PinyinEngine<'_>, s: &str) -> EngineOutput {
    let mut out = EngineOutput::passthrough();
    for (i, c) in s.chars().enumerate() {
        out = type_char(e, c, i as u64 + 1);
    }
    out
}

#[test]
fn every_letter_appends_and_refreshes_the_first_page() {
    let fx = fix();
    let mut e = engine(&fx);
    for (i, c) in "nihao".char_indices() {
        let out = type_char(&mut e, c, i as u64 + 1);
        assert!(out.consumed, "字母必须被消费");
        assert_eq!(out.preedit.text.as_str(), &"nihao"[..=i]);
        assert_eq!(usize::from(out.preedit.caret_bytes), i + 1, "光标恒在末尾");
        assert!(out.commit.is_none(), "连打时不上屏");
    }
    let last = type_all(&mut PinyinEngine::new(&fx.dict, &fx.prefixes), "nihao");
    let page = last.candidates;
    assert_eq!(page.visible().len(), DEFAULT_PAGE_SIZE, "首页 7 条");
    assert_eq!(page.total_candidates, NIHAO_POOL);
    assert!(page.has_next, "9 条候选必须还有下一页");
    assert!(!page.has_prev);
    assert_eq!(page.page_index, 0);
    assert_eq!(
        page.visible()[0].kind,
        CandidateKind::Sentence,
        "第一条必须是整句最优"
    );
    assert_eq!(page.visible()[0].text.as_str(), "你好");
    assert_eq!(page.visible()[0].comment.as_str(), "", "整句候选不带注释");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn phrases_come_before_single_chars() {
    let fx = fix();
    let mut e = engine(&fx);
    let out = type_all(&mut e, "nihao");
    let page = out.candidates;
    let last_phrase = page
        .visible()
        .iter()
        .rposition(|c| c.kind == CandidateKind::Phrase);
    let first_single = page
        .visible()
        .iter()
        .position(|c| c.kind == CandidateKind::SingleChar);
    match (last_phrase, first_single) {
        (Some(p), Some(s)) => assert!(
            p < s,
            "Spec 要求词组优先于单字，实得 {}",
            page.visible()
                .iter()
                .map(|c| format!("{}:{:?}", c.text.as_str(), c.kind))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        _ => panic!("合成词库应同时给出词组与单字候选，实得 {page:?}"),
    }
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn singles_carry_the_pinyin_they_consumed_as_comment() {
    let fx = fix();
    let mut e = engine(&fx);
    let out = type_all(&mut e, "nihao");
    let single = out
        .candidates
        .visible()
        .iter()
        .find(|c| c.kind == CandidateKind::SingleChar)
        .expect("应有单字候选");
    assert_eq!(single.comment.as_str(), "ni", "单字注释 = 它吃掉的拼音");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn apostrophe_separates_syllables_while_composing() {
    let fx = fix();
    let mut e = engine(&fx);
    let out = type_all(&mut e, "ni'hao");
    assert!(out.consumed);
    assert_eq!(out.preedit.text.as_str(), "ni'hao");
    // 有引号时格子里不允许跨界边，所以候选只剩 7 个单字 + 靠 ε 转移接起来的整句。
    assert_eq!(
        out.candidates.total_candidates, 8,
        "实得 {:?}",
        out.candidates
    );
    assert_eq!(out.candidates.visible()[0].text.as_str(), "你好");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn repeated_apostrophe_is_idempotent() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "ni");
    let a = type_char(&mut e, '\'', 3);
    let b = type_char(&mut e, '\'', 4);
    assert_eq!(a.preedit.text.as_str(), "ni'");
    assert_eq!(b.preedit.text.as_str(), "ni'", "连续两个引号不该变成 ni''");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn apostrophe_with_no_composition_is_a_pairing_quote() {
    let fx = fix();
    let mut e = engine(&fx);
    let open = type_char(&mut e, '\'', 1);
    assert!(open.consumed);
    assert_eq!(open.commit.as_deref(), Some("‘"), "无组合时引号成对上屏");
    assert!(open.preedit.text.is_empty(), "引号不进组合串");
    let close = type_char(&mut e, '\'', 2);
    assert_eq!(close.commit.as_deref(), Some("’"));
    let _ = std::fs::remove_file(&fx.path);
}

/// D28=A 与阶段 9 的键位表：`↓`/`↑`/`Tab` 移高亮（循环），`←`/`→` 翻页。
#[test]
fn tab_and_vertical_arrows_move_the_highlight() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "nihao");
    assert_eq!(
        e.process_key(press(
            Key::Arrow(ime_core::input::Arrow::Down),
            Modifiers::NONE,
            10
        ))
        .candidates
        .selected,
        1,
        "下移一格"
    );
    let out = e.process_key(press(Key::Tab, Modifiers::NONE, 11));
    assert_eq!(out.candidates.selected, 2, "Tab 也是下移");
    let out = e.process_key(press(
        Key::Arrow(ime_core::input::Arrow::Up),
        Modifiers::NONE,
        12,
    ));
    assert_eq!(out.candidates.selected, 1, "上移回来");
    assert_eq!(out.preedit.text.as_str(), "nihao", "移动高亮不该动组合串");
}

/// 空格选的是**高亮那一项**：这是"看得见候选词"之后最基本的操作。
#[test]
fn space_commits_the_highlighted_candidate() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "nihao");
    for t in 10..12 {
        e.process_key(press(
            Key::Arrow(ime_core::input::Arrow::Right),
            Modifiers::NONE,
            t,
        ));
    }
    let want = e
        .process_key(press(
            Key::Arrow(ime_core::input::Arrow::Left),
            Modifiers::NONE,
            12,
        ))
        .candidates;
    let target = want.visible()[usize::try_from(want.selected).expect("页内序号在 usize 内")]
        .text
        .as_str()
        .to_string();
    let out = e.process_key(press(Key::Space, Modifiers::NONE, 13));
    assert_eq!(
        out.commit.as_deref(),
        Some(target.as_str()),
        "空格该上屏高亮项而不是第一项"
    );
    assert_eq!(out.preedit.text.as_str(), "", "上屏后组合串清空");
}

/// 跨过页边界时高亮带着翻页走，保证它**永远在看得见的那一屏上**。
#[test]
fn arrow_at_the_page_edge_flips_the_page_and_keeps_the_highlight_visible() {
    let fx = fix();
    let mut e = engine(&fx);
    let first = type_all(&mut e, "nihao");
    let total = usize::try_from(first.candidates.total_candidates).expect("总数在 usize 内");
    assert!(
        total > DEFAULT_PAGE_SIZE,
        "这条用例要有多于一页的候选，实测 {total} 条"
    );
    let mut out = first.candidates;
    for i in 0..DEFAULT_PAGE_SIZE as u32 {
        out = e
            .process_key(press(
                Key::Arrow(ime_core::input::Arrow::Right),
                Modifiers::NONE,
                20 + u64::from(i),
            ))
            .candidates;
    }
    assert_eq!(out.page_index, 1, "走完第一页最后一格该翻到第二页");
    assert_eq!(out.selected, 0, "翻页后高亮落在新页第一项，用户才找得到它");
    assert!(out.has_prev, "第二页必须有上一页");
}

/// `-`/`=` 主动翻页时高亮回第一项；两端的方向键吃掉但**不清组合串**。
#[test]
fn paging_resets_the_highlight_and_boundary_arrows_keep_the_preedit() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "nihao");
    e.process_key(press(
        Key::Arrow(ime_core::input::Arrow::Right),
        Modifiers::NONE,
        10,
    ));
    let out = e.process_key(press(Key::from_char('='), Modifiers::NONE, 11));
    assert_eq!(out.candidates.page_index, 1);
    assert_eq!(out.candidates.selected, 0, "主动翻页后高亮回第一项");
    // 回到第一页第一项后按左：越界，吃掉但不改状态。
    let mut f = engine(&fx);
    type_all(&mut f, "nihao");
    let out = f.process_key(press(
        Key::Arrow(ime_core::input::Arrow::Left),
        Modifiers::NONE,
        12,
    ));
    assert!(out.consumed, "组合中途的方向键不给应用，否则应用光标会乱跳");
    assert_eq!(
        out.preedit.text.as_str(),
        "nihao",
        "越界不移动，也不许把组合串擦了"
    );
    assert_eq!(out.candidates.selected, 0);
}

/// 串一变，旧高亮指向的就不是同一个词了 ⇒ 必须回第一项。
#[test]
fn retyping_resets_the_highlight() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "ni");
    e.process_key(press(
        Key::Arrow(ime_core::input::Arrow::Right),
        Modifiers::NONE,
        10,
    ));
    e.process_key(press(
        Key::Arrow(ime_core::input::Arrow::Right),
        Modifiers::NONE,
        11,
    ));
    let out = type_char(&mut e, 'h', 12);
    assert_eq!(
        out.candidates.selected, 0,
        "候选池重建后旧的高亮位置没有意义"
    );
}

#[test]
fn digit_selects_the_nth_candidate_and_keeps_the_remainder() {
    let fx = fix();
    let mut e = engine(&fx);
    let out = type_all(&mut e, "nihao");
    let want = out.candidates.visible()[2];
    assert_eq!(want.kind, CandidateKind::SingleChar);
    let picked = e.process_key(press(Key::Digit(3), Modifiers::NONE, 6));
    assert!(picked.consumed);
    assert_eq!(
        picked.commit.as_deref(),
        Some(want.text.as_str()),
        "数字 3 应选第 3 条候选"
    );
    assert_eq!(
        picked.preedit.text.as_str(),
        "hao",
        "只吃掉所选候选覆盖的那段拼音，剩下的继续组合"
    );
    assert_eq!(picked.candidates.visible()[0].text.as_str(), "好");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn digit_beyond_the_page_is_eaten_not_leaked() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "nihao");
    // 一页 7 条，所以 8 和 9 没有对应候选：必须**消费掉**，绝不能漏成应用里的数字。
    for d in [8, 9] {
        let out = e.process_key(press(Key::Digit(d), Modifiers::NONE, 7));
        assert!(out.consumed, "组合中越界数字键 {d} 必须被吃掉");
        assert!(out.commit.is_none(), "没有候选可选，不该上屏");
        assert_eq!(out.preedit.text.as_str(), "nihao", "组合串不受影响");
    }
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn space_selects_the_first_candidate_and_clears_the_composition() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "nihao");
    let out = e.process_key(press(Key::Space, Modifiers::NONE, 6));
    assert!(out.consumed);
    assert_eq!(out.commit.as_deref(), Some("你好"));
    assert!(!out.preedit.is_active(), "整句候选吃满组合串");
    assert!(out.candidates.visible().is_empty());
    // 没有候选时空格不吞键。
    let idle = e.process_key(press(Key::Space, Modifiers::NONE, 7));
    assert!(!idle.consumed);
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn enter_commits_the_raw_pinyin() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "nihao");
    let out = e.process_key(press(Key::Enter, Modifiers::NONE, 6));
    assert!(out.consumed);
    assert_eq!(out.commit.as_deref(), Some("nihao"), "Enter 上屏原拼音");
    assert!(!out.preedit.is_active());
    // 无组合时 Enter 属于应用。
    assert!(
        !e.process_key(press(Key::Enter, Modifiers::NONE, 7))
            .consumed
    );
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn escape_cancels_the_composition_and_never_commits() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "nihao");
    let out = e.process_key(press(Key::Escape, Modifiers::NONE, 6));
    assert!(out.consumed);
    assert!(out.commit.is_none(), "取消不能上屏任何东西");
    assert!(!out.preedit.is_active());
    assert!(out.candidates.visible().is_empty());
    assert!(
        !e.process_key(press(Key::Escape, Modifiers::NONE, 7))
            .consumed,
        "无组合时 Esc 交还应用"
    );
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn backspace_pops_one_char_and_passes_through_when_empty() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "nih");
    let out = e.process_key(press(Key::Backspace, Modifiers::NONE, 4));
    assert!(out.consumed);
    assert_eq!(out.preedit.text.as_str(), "ni");
    // 继续退到空：ni → n → ""，第三次退格之后组合才空。
    e.process_key(press(Key::Backspace, Modifiers::NONE, 5));
    e.process_key(press(Key::Backspace, Modifiers::NONE, 6));
    assert!(e.composition().is_empty(), "退三格应清空「nih」");
    let empty = e.process_key(press(Key::Backspace, Modifiers::NONE, 7));
    assert!(!empty.consumed, "组合已空时退格是应用的事");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn paging_moves_within_bounds_and_keeps_the_composition() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "nihao");
    for (key, expect_page) in [
        (Key::Symbol('='), 1u32),
        (Key::PageDown, 1),
        (Key::Symbol('-'), 0),
        (Key::PageUp, 0),
    ] {
        let out = e.process_key(press(key, Modifiers::NONE, 7));
        assert!(out.consumed, "{key:?} 被消费");
        assert_eq!(out.preedit.text.as_str(), "nihao", "翻页不改组合串");
        assert_eq!(out.candidates.page_index, expect_page, "{key:?} 后页码不对");
    }
    // 末页再向下、首页再向上都是原地不动。
    e.process_key(press(Key::Symbol('='), Modifiers::NONE, 8));
    let over = e.process_key(press(Key::Symbol('='), Modifiers::NONE, 9));
    assert_eq!(over.candidates.page_index, 1);
    assert_eq!(over.candidates.visible().len(), 2, "末页剩 2 条");
    assert!(!over.candidates.has_next && over.candidates.has_prev);
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn shift_single_click_toggles_mode_and_english_mode_passes_through() {
    let fx = fix();
    let mut e = engine(&fx);
    assert!(e.chinese_mode());
    let shift = Key::BareModifier(BareModifier::Shift);
    e.process_key(press(shift, Modifiers::SHIFT, 1));
    let up = e.process_key(KeyEvent::release(shift, Modifiers::NONE, 2));
    assert!(up.consumed);
    assert!(!e.chinese_mode(), "Shift 单击切到英文");
    let out = type_char(&mut e, 'n', 3);
    assert!(!out.consumed, "英文模式的字母必须交还应用");
    assert!(!out.preedit.is_active(), "英文模式不组拼音");
    e.process_key(press(shift, Modifiers::SHIFT, 4));
    e.process_key(KeyEvent::release(shift, Modifiers::NONE, 5));
    assert!(e.chinese_mode(), "再单击切回中文");
    assert!(type_char(&mut e, 'n', 6).consumed);
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn shift_held_while_typing_is_not_a_single_click() {
    let fx = fix();
    let mut e = engine(&fx);
    let shift = Key::BareModifier(BareModifier::Shift);
    e.process_key(press(shift, Modifiers::SHIFT, 1));
    // Shift+字母：期间有别的键，不算"单击"。
    let out = e.process_key(press(Key::Letter('n'), Modifiers::SHIFT, 2));
    assert!(out.consumed);
    e.process_key(KeyEvent::release(shift, Modifiers::NONE, 3));
    assert!(e.chinese_mode(), "Shift 期间打过键就不该切中英");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn bare_caps_lock_is_not_eaten() {
    let fx = fix();
    let mut e = engine(&fx);
    let out = e.process_key(press(
        Key::BareModifier(BareModifier::CapsLock),
        Modifiers::CAPS_LOCK,
        1,
    ));
    assert!(
        !out.consumed,
        "CapsLock 由 xkb 处理，引擎吞它会破坏大小写指示灯"
    );
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn action_modifiers_arrows_and_function_keys_pass_through() {
    let fx = fix();
    let mut e = engine(&fx);
    for (key, mods) in [
        (Key::Letter('a'), Modifiers::CTRL),
        (Key::Letter('a'), Modifiers::ALT),
        (Key::Letter('a'), Modifiers::SUPER),
        (Key::Space, Modifiers::CTRL),
        (Key::Arrow(Arrow::Left), Modifiers::NONE),
        (Key::Function(5), Modifiers::NONE),
        (Key::Unknown, Modifiers::NONE),
        (Key::Delete, Modifiers::NONE),
        (Key::Home, Modifiers::NONE),
    ] {
        let out = e.process_key(press(key, mods, 1));
        assert!(!out.consumed, "{key:?}+{mods:?} 不该被引擎吃掉");
        assert!(out.preedit.text.is_empty(), "直通时 preedit 必须为空");
        assert!(out.candidates.visible().is_empty());
    }
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn punctuation_commits_the_first_candidate_then_the_fullwidth_mark() {
    let fx = fix();
    let mut e = engine(&fx);
    // `,` 与 `.` 在组合中是翻页键（阶段 9 键位表），所以这里只测其余标点。
    for (c, want) in [
        ('?', "你？"),
        ('!', "你！"),
        (';', "你；"),
        (':', "你："),
        ('(', "你（"),
        (')', "你）"),
    ] {
        type_all(&mut e, "ni");
        let out = type_char(&mut e, c, 3);
        assert!(out.consumed, "{c} 应被转成全角");
        assert_eq!(
            out.commit.as_deref(),
            Some(want),
            "Spec §3.1：有候选先上屏首选，标点接在同一条 commit 里"
        );
        assert!(out.preedit.text.is_empty(), "上屏后组合必须清空");
        assert!(out.candidates.visible().is_empty(), "上屏后候选条必须清空");
    }
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn punctuation_keeps_composition_when_configured_off() {
    let fx = fix();
    let cfg = EngineConfig {
        punctuation_commits_candidate: false,
        ..EngineConfig::default()
    };
    let mut e = PinyinEngine::with_config(&fx.dict, &fx.prefixes, cfg);
    type_all(&mut e, "ni");
    let out = type_char(&mut e, '?', 3);
    assert!(out.consumed);
    assert_eq!(out.commit.as_deref(), Some("？"));
    assert_eq!(out.preedit.text.as_str(), "ni", "关掉开关后组合原样保留");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn punctuation_falls_back_to_raw_pinyin_when_no_candidate_covers_the_input() {
    let fx = fix();
    let mut e = engine(&fx);
    let typed = type_all(&mut e, "qqqq");
    assert!(typed.candidates.visible().is_empty(), "接不出词就没有候选");
    let out = type_char(&mut e, '?', 5);
    assert_eq!(
        out.commit.as_deref(),
        Some("qqqq？"),
        "没有候选可用时退回原始拼音，不能吞字母"
    );
    assert!(out.preedit.text.is_empty());
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn quote_pairing_survives_a_punctuation_commit() {
    let fx = fix();
    let mut e = engine(&fx);
    type_all(&mut e, "ni");
    let a = type_char(&mut e, '"', 3);
    assert_eq!(a.commit.as_deref(), Some("你“"));
    type_all(&mut e, "ni");
    let b = type_char(&mut e, '"', 6);
    assert_eq!(
        b.commit.as_deref(),
        Some("你”"),
        "开/闭引号状态不随组合清空"
    );
    let _ = std::fs::remove_file(&fx.path);
}

/// `,` `.` `-` `=` 在组合中是翻页键，没有组合时仍是标点。
#[test]
fn comma_and_period_page_while_composing_and_stay_punctuation_otherwise() {
    let fx = fix();
    let mut e = engine(&fx);
    let idle = type_char(&mut e, ',', 1);
    assert_eq!(idle.commit.as_deref(), Some("，"), "无组合时逗号就是逗号");
    type_all(&mut e, "nihao");
    let out = type_char(&mut e, ',', 2);
    assert!(out.consumed);
    assert!(out.commit.is_none(), "组合中逗号是翻页键，不上屏");
    assert_eq!(out.preedit.text.as_str(), "nihao");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn double_quotes_are_paired() {
    let fx = fix();
    let mut e = engine(&fx);
    let a = type_char(&mut e, '"', 1);
    let b = type_char(&mut e, '"', 2);
    assert_eq!(a.commit.as_deref(), Some("“"));
    assert_eq!(b.commit.as_deref(), Some("”"));
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn unmapped_symbols_pass_through() {
    let fx = fix();
    let mut e = engine(&fx);
    for c in ['@', '#', '$', '%', '&', '*'] {
        let out = type_char(&mut e, c, 1);
        assert!(
            !out.consumed,
            "未映射符号 {c} 必须交还应用：宁可漏转换也不能吞键"
        );
        assert!(out.commit.is_none());
    }
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn unsegmentable_letters_are_still_composed() {
    let fx = fix();
    let mut e = engine(&fx);
    let out = type_all(&mut e, "qqqq");
    assert!(out.consumed, "字母本身合法，只是接不出词，仍在组合中");
    assert_eq!(out.preedit.text.as_str(), "qqqq");
    assert_eq!(out.candidates.total_candidates, 0);
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn a_full_composition_refuses_the_next_letter_instead_of_eating_it() {
    let fx = fix();
    let mut e = engine(&fx);
    let mut out = EngineOutput::passthrough();
    for i in 0..MAX_INPUT_BYTES {
        out = type_char(&mut e, 'q', i as u64 + 1);
        assert!(out.consumed);
    }
    assert_eq!(out.preedit.text.len(), MAX_INPUT_BYTES);
    let overflow = type_char(&mut e, 'q', 999);
    assert!(!overflow.consumed, "组合串已满时把键交还应用");
    assert_eq!(e.composition().len(), MAX_INPUT_BYTES, "容量满不改状态");
    let _ = std::fs::remove_file(&fx.path);
}

/// 验收标准第 3 条（引擎侧版本）：退格回退后的可见状态与重新输入同串完全一致。
/// 格子内部的逐边一致性在 `tests/lattice.rs` 里已经钉死，这里查的是候选层面。
#[test]
fn backspace_then_retype_matches_a_fresh_typed_prefix() {
    let fx = fix();
    let full = "nihaozhongguorenmin";
    let mut fresh = engine(&fx);
    for (i, c) in full.char_indices() {
        let expect = type_char(&mut fresh, c, i as u64 + 1);
        if i >= 4 {
            // 另一台引擎：先打满前缀，退格 k 次，再原样打回来。
            let k = 3usize;
            let mut rewind = engine(&fx);
            let head = &full[..=i];
            type_all(&mut rewind, head);
            for _ in 0..k {
                rewind.process_key(press(Key::Backspace, Modifiers::NONE, 0));
            }
            let back = type_all(&mut rewind, &head[head.len() - k..]);
            assert_eq!(
                snapshot(&back),
                snapshot(&expect),
                "打「{head}」退 {k} 格再打回来，应与直接打「{head}」同状态"
            );
        }
    }
    let _ = std::fs::remove_file(&fx.path);
}

/// 外部可见状态的快照（测试里允许分配）。
fn snapshot(out: &EngineOutput) -> (bool, String, Vec<String>, u32, bool, bool) {
    (
        out.consumed,
        out.preedit.text.as_str().to_string(),
        out.candidates
            .visible()
            .iter()
            .map(|c| c.text.as_str().to_string())
            .collect(),
        out.candidates.total_candidates,
        out.candidates.has_next,
        out.candidates.has_prev,
    )
}

#[test]
fn a_configured_page_size_is_clamped_into_range() {
    let fx = fix();
    let mut e = PinyinEngine::with_config(
        &fx.dict,
        &fx.prefixes,
        EngineConfig {
            page_size: 99,
            ..EngineConfig::default()
        },
    );
    let out = type_all(&mut e, "nihao");
    assert_eq!(
        out.candidates.visible().len(),
        9,
        "一页最多 9 条（数字键 1..9 直达）"
    );
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn english_start_mode_passes_letters_until_shift_is_clicked() {
    let fx = fix();
    let mut e = PinyinEngine::with_config(
        &fx.dict,
        &fx.prefixes,
        EngineConfig {
            start_english: true,
            ..EngineConfig::default()
        },
    );
    assert_eq!(e.mode(), ime_core::InputMode::English);
    let out = type_char(&mut e, 'n', 1);
    assert!(!out.consumed, "英文模式下字母必须原样交给应用");
    assert!(out.preedit.text.is_empty());

    e.process_key(press(
        Key::BareModifier(BareModifier::Shift),
        Modifiers::SHIFT,
        2,
    ));
    let out = e.process_key(KeyEvent::release(
        Key::BareModifier(BareModifier::Shift),
        Modifiers::NONE,
        3,
    ));
    assert!(out.consumed);
    assert_eq!(
        e.mode(),
        ime_core::InputMode::Chinese,
        "单击 Shift 应切回中文"
    );
    let out = type_char(&mut e, 'n', 4);
    assert!(out.consumed, "切回中文后字母应进入组合");
    let _ = std::fs::remove_file(&fx.path);
}

#[test]
fn halfwidth_punctuation_keeps_ascii_but_still_commits_the_candidate() {
    let fx = fix();
    let mut e = PinyinEngine::with_config(
        &fx.dict,
        &fx.prefixes,
        EngineConfig {
            halfwidth_punctuation: true,
            ..EngineConfig::default()
        },
    );
    let out = type_char(&mut e, ',', 1);
    assert_eq!(out.commit.as_deref(), Some(","), "半角模式不转全角");
    type_all(&mut e, "ni");
    let out = type_char(&mut e, '?', 3);
    assert_eq!(
        out.commit.as_deref(),
        Some("你?"),
        "先上屏候选，标点保持半角"
    );
    assert!(out.preedit.text.is_empty());
    let _ = std::fs::remove_file(&fx.path);
}
