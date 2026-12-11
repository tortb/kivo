//! 前端一致性：同一个按键序列，Wayland 前端与 IBus 前端必须给出**逐字节相同**的
//! 上屏文本、preedit 与候选页（`ime-frontend-ibus/src/lib.rs` 的契约）。
//!
//! 输入按**语义键**（Key + Modifiers + 按下/松开）描述。IBus 侧在测试里再把它编码回
//! X11 keysym + IBus 状态位——GTK/Qt 交上来的正是这种「shift 已应用」的形态，
//! 于是 `keymap.rs` 的反查表在这里也真正走了，而不是只靠单元测试。
//!
//! 两侧各走各的装配路径（各自的 `Dicts` + `engine` + 模糊表），共享同一份配置与词库；
//! 任何输出分歧都说明两个前端的装配漂移了。词库缺失时打印原因并跳过，
//! 不伪造结论（与黄金集、Mock 前端同一个口径）。

use std::path::PathBuf;

use ime_config::Config;
use ime_core::candidate::CandidatePage;
use ime_core::input::{Arrow, BareModifier, Key, Modifiers};

use ime_frontend_ibus::session::{Session, SignalOut};
use ime_frontend_wayland::state::{CompositorEvent, ImState, KeyInput, Request};

/// 与 `scripts/ci.sh`、黄金集、Mock 前端用的是同一个产物。
fn real_dict() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/zh-rime-ice.ridx");
    p.exists().then_some(p)
}

/// `IBUS_RELEASE_MASK`。
const RELEASE: u32 = 1 << 30;

/// 一次语义按键。
#[derive(Clone, Copy, Debug)]
struct Ev {
    key: Key,
    mods: Modifiers,
    pressed: bool,
}

fn tap_mods(script: &mut Vec<Ev>, key: Key, mods: Modifiers) {
    script.push(Ev {
        key,
        mods,
        pressed: true,
    });
    // 与真实键盘一致：抬起时修饰键状态已经变化（Mock 前端的 tap_mods 同理）。
    script.push(Ev {
        key,
        mods: Modifiers::NONE,
        pressed: false,
    });
}

fn tap(script: &mut Vec<Ev>, key: Key) {
    tap_mods(script, key, Modifiers::NONE);
}

fn letters(script: &mut Vec<Ev>, text: &str) {
    for c in text.chars() {
        tap(script, Key::from_char(c));
    }
}

/// 修饰位 → IBus `state` 位图（与 keymap.rs 的常量一一对应）。
fn state_of(mods: Modifiers) -> u32 {
    let mut state = 0u32;
    if mods.contains(Modifiers::SHIFT) {
        state |= 1 << 0;
    }
    if mods.contains(Modifiers::CAPS_LOCK) {
        state |= 1 << 1;
    }
    if mods.contains(Modifiers::CTRL) {
        state |= 1 << 2;
    }
    if mods.contains(Modifiers::ALT) {
        state |= 1 << 3;
    }
    if mods.contains(Modifiers::NUM_LOCK) {
        state |= 1 << 4;
    }
    if mods.contains(Modifiers::SUPER) {
        state |= 1 << 6;
    }
    state
}

fn shifted_digit(c: char) -> char {
    match c {
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        other => other,
    }
}

fn shifted_symbol(c: char) -> char {
    match c {
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        '`' => '~',
        other => other,
    }
}

/// 语义键 → GTK 会交给 IBus 的 keysym：shift/caps 已经应用在字符上。
fn keyval_of(key: Key, mods: Modifiers) -> u32 {
    let shifted = mods.contains(Modifiers::SHIFT);
    match key {
        Key::Letter(c) => {
            let c = if shifted || mods.contains(Modifiers::CAPS_LOCK) {
                c.to_ascii_uppercase()
            } else {
                c
            };
            c as u32
        }
        Key::Digit(d) => {
            let c = char::from(b'0' + d);
            if shifted {
                shifted_digit(c) as u32
            } else {
                c as u32
            }
        }
        Key::Symbol(c) => {
            let c = if shifted { shifted_symbol(c) } else { c };
            c as u32
        }
        Key::Space => 0x20,
        Key::Backspace => 0xff08,
        Key::Tab => 0xff09,
        Key::Enter => 0xff0d,
        Key::Escape => 0xff1b,
        Key::Delete => 0xffff,
        Key::Home => 0xff50,
        Key::End => 0xff57,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::Arrow(Arrow::Left) => 0xff51,
        Key::Arrow(Arrow::Up) => 0xff52,
        Key::Arrow(Arrow::Right) => 0xff53,
        Key::Arrow(Arrow::Down) => 0xff54,
        Key::Function(n) => 0xffbe + u32::from(n.saturating_sub(1)),
        Key::BareModifier(BareModifier::Shift) => 0xffe1,
        Key::BareModifier(BareModifier::Control) => 0xffe3,
        Key::BareModifier(BareModifier::Alt) => 0xffe9,
        Key::BareModifier(BareModifier::Super) => 0xffe7,
        Key::BareModifier(BareModifier::CapsLock) => 0xffe5,
        Key::Other(code) => code,
        Key::Unknown => 0,
    }
}

/// 键码原值：两个前端共用同一套（转发记账只要求同键同码）。
fn raw_of(key: Key) -> u32 {
    match key {
        Key::Letter(c) | Key::Symbol(c) => 55 + u32::from(c),
        Key::Digit(d) => 10 + u32::from(d),
        Key::Space => 57,
        Key::Backspace => 22,
        Key::Escape => 9,
        Key::PageUp => 112,
        Key::PageDown => 117,
        Key::BareModifier(_) => 50,
        _ => 300,
    }
}

/// 候选页的全部可观察内容（`CandidatePage` 无 `PartialEq`，这里逐字段比）。
#[derive(Debug, PartialEq, Eq)]
struct PageFingerprint {
    page_index: u32,
    total: u32,
    has_next: bool,
    has_prev: bool,
    selected: u32,
    items: Vec<(String, String)>,
}

fn fingerprint(page: &CandidatePage) -> PageFingerprint {
    PageFingerprint {
        page_index: page.page_index,
        total: page.total_candidates,
        has_next: page.has_next,
        has_prev: page.has_prev,
        selected: page.selected,
        items: page
            .visible()
            .iter()
            .map(|c| (c.text.as_str().to_string(), c.comment.as_str().to_string()))
            .collect(),
    }
}

/// 覆盖度：整句、简拼、数字选词、取消、翻页、Shift 切中英、退格、Caps Lock、
/// 标点（半/全角由同一份配置决定，两侧都必须一致）。
fn script() -> Vec<Ev> {
    let mut script = Vec::new();
    letters(&mut script, "nihao");
    tap(&mut script, Key::Space);
    // 组合中单击 Shift：切英文的同时把已敲拼音原样上屏（rime 惯例），
    // 再切回中文——两侧的上屏序列必须一致。
    letters(&mut script, "nih");
    tap_mods(
        &mut script,
        Key::BareModifier(BareModifier::Shift),
        Modifiers::SHIFT,
    );
    tap_mods(
        &mut script,
        Key::BareModifier(BareModifier::Shift),
        Modifiers::SHIFT,
    );
    letters(&mut script, "wd");
    tap(&mut script, Key::Space);
    letters(&mut script, "ni");
    tap(&mut script, Key::Digit(2));
    letters(&mut script, "zhong");
    tap(&mut script, Key::Escape);
    letters(&mut script, "yi");
    tap(&mut script, Key::PageDown);
    tap(&mut script, Key::PageDown);
    tap(&mut script, Key::Space);
    tap_mods(
        &mut script,
        Key::BareModifier(BareModifier::Shift),
        Modifiers::SHIFT,
    );
    letters(&mut script, "abc");
    tap_mods(
        &mut script,
        Key::BareModifier(BareModifier::Shift),
        Modifiers::SHIFT,
    );
    letters(&mut script, "da");
    tap(&mut script, Key::Space);
    // 单字母简拼（候选层补池）两前端也必须逐步一致。
    letters(&mut script, "d");
    tap(&mut script, Key::Space);
    letters(&mut script, "nih");
    tap(&mut script, Key::Backspace);
    letters(&mut script, "ao");
    tap(&mut script, Key::Space);
    tap_mods(&mut script, Key::Digit(1), Modifiers::SHIFT);
    tap(&mut script, Key::Symbol(','));
    tap_mods(&mut script, Key::Letter('m'), Modifiers::CAPS_LOCK);
    script
}

#[test]
fn same_key_sequence_produces_identical_output_on_both_frontends() {
    let Some(path) = real_dict() else {
        println!("未验证：build/zh-rime-ice.ridx 不存在，跳过前端一致性用例");
        return;
    };

    let config = Config::default();
    let fuzzy = ime_frontend_ibus::setup::make_fuzzy_table(&config);

    let wl_dicts = ime_frontend_wayland::loop_::Dicts::open(&path).expect("Wayland 侧词库可打开");
    let mut wl = ImState::new(wl_dicts.engine(&config, false, fuzzy));
    wl.on_compositor(CompositorEvent::Activate);
    wl.on_compositor(CompositorEvent::Done);

    let ibus_dicts = ime_frontend_ibus::setup::Dicts::open(&path).expect("IBus 侧词库可打开");
    let mut ibus = Session::new(Box::new(ibus_dicts.engine(&config, false, fuzzy)));

    let script = script();
    let mut wl_commits: Vec<String> = Vec::new();
    let mut ibus_commits: Vec<String> = Vec::new();
    let mut wl_preedit: Option<String> = None;
    let mut ibus_preedit: Option<String> = None;
    let mut ibus_page = CandidatePage::EMPTY;

    for (i, ev) in script.iter().enumerate() {
        let time_ms = u32::try_from(i).expect("步骤数远小于 u32") * 10;
        let reqs = wl.on_key(KeyInput {
            time: time_ms,
            raw: raw_of(ev.key),
            pressed: ev.pressed,
            key: Some(ev.key),
            mods: ev.mods,
        });
        for req in &reqs {
            match req {
                Request::CommitString { text } => wl_commits.push(text.clone()),
                Request::SetPreedit { text, .. } => wl_preedit = Some(text.clone()),
                _ => {}
            }
        }
        let wl_page = wl.candidates();

        let mut state = state_of(ev.mods);
        if !ev.pressed {
            state |= RELEASE;
        }
        let reply = ibus.process_at(
            keyval_of(ev.key, ev.mods),
            raw_of(ev.key),
            state,
            u64::try_from(i).expect("步骤数远小于 u64") * 10_000,
        );
        for signal in &reply.signals {
            match signal {
                SignalOut::CommitText(text) => ibus_commits.push(text.clone()),
                SignalOut::UpdatePreeditText { text, .. } => ibus_preedit = Some(text.clone()),
                SignalOut::UpdateLookupTable { page, visible } => {
                    ibus_page = if *visible {
                        *page
                    } else {
                        CandidatePage::EMPTY
                    };
                }
                // 中英气泡只存在于 IBus 侧（Wayland 前端自绘状态，不走信号），
                // 不参与两前端等价性比较。
                SignalOut::UpdateAuxiliaryText { .. } => {}
            }
        }

        let at = format!(
            "第 {i} 步（{:?} {}）",
            ev.key,
            if ev.pressed { "按下" } else { "松开" }
        );
        assert_eq!(wl_commits, ibus_commits, "{at}：上屏序列分歧");
        assert_eq!(wl_preedit, ibus_preedit, "{at}：preedit 分歧");
        assert_eq!(
            fingerprint(&wl_page),
            fingerprint(&ibus_page),
            "{at}：候选页分歧"
        );
        // 按下事件是否交给应用：两条协议用不同机制表达（返回 false / 主动转发），
        // 语义必须一致。松开侧不比：IBus 对「按下被引擎消费」的松开返回 false 也合法。
        if ev.pressed {
            let forwarded = reqs.iter().any(|r| matches!(r, Request::ForwardKey { .. }));
            assert_eq!(forwarded, !reply.handled, "{at}：是否转发给应用分歧");
        }
    }

    // 绝对断言：确保不是「两边一起错」。
    assert_eq!(
        ibus_commits.first().map(String::as_str),
        Some("你好"),
        "整句第一候选应上屏「你好」"
    );
    assert!(
        ibus_commits.iter().any(|c| c == "我的"),
        "简拼「wd」应上屏「我的」：{ibus_commits:?}"
    );
    assert!(
        ibus_commits.iter().any(|c| c == "nih"),
        "组合中 Shift 应把已敲拼音原样上屏：{ibus_commits:?}"
    );
    assert!(
        ibus_commits.iter().any(|c| c == "尼"),
        "数字选词应上屏「尼」：{ibus_commits:?}"
    );
}
