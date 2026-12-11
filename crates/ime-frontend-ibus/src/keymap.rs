//! 键翻译层：IBus `ProcessKeyEvent(keyval, keycode, state)` 的 keyval/state
//! → [`ime_core::input::Key`] 的语义键。
//!
//! 与 Wayland 前端的键码翻译有个本质区别：IBus 客户端（GTK/Qt）交上来的
//! **keyval 是 shift 与布局已经应用过的 X11 keysym**（GTK 侧经
//! `gdk_keymap_translate_keyboard_state` 得到），而 `ime_core` 的约定是
//! `Shift+2` → `Digit(2)` + [`Modifiers::SHIFT`]（见 `ime-core/src/input.rs`
//! 里 `Key::Symbol` 的文档）。所以这里要先按 US 布局把 `@`、`_` 这类字符
//! 反查回 level 0 的基础键。
//!
//! US 布局不是假设：engine desc 的 `layout` 属性就声明了 `us`
//! （见 [`crate::variants::IbusEngineDesc::rustime`]），GNOME 激活该引擎时
//! 会切到这份布局。
//!
//! 修饰位定义取自 IBus 的 `ibustypes.h`（`IBUS_SHIFT_MASK = 1 << 0` 等），
//! keyval 常量取自 X11 `keysymdef.h`。

use ime_core::input::{Arrow, BareModifier, Key, Modifiers};

/// 松开事件标志（`IBUS_RELEASE_MASK`）。
const RELEASE_MASK: u32 = 1 << 30;

/// 修饰位：`IBUS_SHIFT_MASK`。
const SHIFT_MASK: u32 = 1 << 0;
/// 修饰位：`IBUS_LOCK_MASK`（Caps Lock 灯）。
const LOCK_MASK: u32 = 1 << 1;
/// 修饰位：`IBUS_CONTROL_MASK`。
const CONTROL_MASK: u32 = 1 << 2;
/// 修饰位：`IBUS_MOD1_MASK`（标准布局下是 Alt）。
const MOD1_MASK: u32 = 1 << 3;
/// 修饰位：`IBUS_MOD2_MASK`（标准布局下是 Num Lock）。
const MOD2_MASK: u32 = 1 << 4;
/// 修饰位：`IBUS_MOD4_MASK`（Super/Win）。
const MOD4_MASK: u32 = 1 << 6;

/// 一次按键的翻译结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Translation {
    /// 语义键；认不出来的是 [`Key::Other`] 或 [`Key::Unknown`]，引擎会直通。
    pub key: Key,
    /// 修饰键状态（不含 `RELEASE` 这类状态位之外的东西）。
    pub mods: Modifiers,
    /// `true` = 按下，`false` = 松开。
    pub pressed: bool,
}

/// 翻译一次 IBus 按键事件。
///
/// `keyval` 为 X11 keysym（shift 已应用），`state` 为 IBus 修饰位图。
pub fn translate(keyval: u32, state: u32) -> Translation {
    let mods = Modifiers::NONE
        .with(Modifiers::SHIFT, state & SHIFT_MASK != 0)
        .with(Modifiers::CAPS_LOCK, state & LOCK_MASK != 0)
        .with(Modifiers::CTRL, state & CONTROL_MASK != 0)
        .with(Modifiers::ALT, state & MOD1_MASK != 0)
        .with(Modifiers::NUM_LOCK, state & MOD2_MASK != 0)
        .with(Modifiers::SUPER, state & MOD4_MASK != 0);
    Translation {
        key: key_from_keyval(keyval),
        mods,
        pressed: state & RELEASE_MASK == 0,
    }
}

/// keysym → 语义键。常量码值取自 X11 `keysymdef.h`。
fn key_from_keyval(keyval: u32) -> Key {
    match keyval {
        0xff08 => Key::Backspace,
        0xff09 => Key::Tab,
        0xff0d => Key::Enter,
        0xff1b => Key::Escape,
        0xffff => Key::Delete,
        0xff50 => Key::Home,
        0xff57 => Key::End,
        0xff55 => Key::PageUp,
        0xff56 => Key::PageDown,
        0xff51 => Key::Arrow(Arrow::Left),
        0xff52 => Key::Arrow(Arrow::Up),
        0xff53 => Key::Arrow(Arrow::Right),
        0xff54 => Key::Arrow(Arrow::Down),
        // F1..F24 = 0xffbe..0xffd5，连续。
        0xffbe..=0xffd5 => Key::Function(u8::try_from(keyval - 0xffbe + 1).unwrap_or(1)),
        0xffe1 | 0xffe2 => Key::BareModifier(BareModifier::Shift),
        0xffe3 | 0xffe4 => Key::BareModifier(BareModifier::Control),
        0xffe5 => Key::BareModifier(BareModifier::CapsLock),
        // Meta 与 Super 在 ime_core 里是同一个位（"Super / Meta / Win"）。
        0xffe7 | 0xffe8 | 0xffeb | 0xffec => Key::BareModifier(BareModifier::Super),
        0xffe9 | 0xffea => Key::BareModifier(BareModifier::Alt),
        0x20 => Key::Space,
        0x21..=0x7e => {
            let Some(c) = char::from_u32(keyval) else {
                return Key::Unknown;
            };
            Key::from_char(base_char(c))
        }
        0 => Key::Unknown,
        other => Key::Other(other),
    }
}

/// shift 应用后的字符 → US 布局 level 0 的基础字符。
///
/// 其余字符原样返回（字母由 `Key::from_char` 统一转小写）。
fn base_char(c: char) -> char {
    match c {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        '~' => '`',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(keyval: u32, state: u32) -> (Key, Modifiers) {
        let t = translate(keyval, state);
        assert!(t.pressed, "没带 RELEASE 位就必须是按下");
        (t.key, t.mods)
    }

    #[test]
    fn letters_and_digits_map_to_engine_keys() {
        assert_eq!(pressed(0x6e, 0), (Key::Letter('n'), Modifiers::NONE));
        assert_eq!(pressed(0x31, 0), (Key::Digit(1), Modifiers::NONE));
        assert_eq!(pressed(0x30, 0), (Key::Digit(0), Modifiers::NONE));
        assert_eq!(pressed(0x2e, 0), (Key::Symbol('.'), Modifiers::NONE));
        assert_eq!(pressed(0x27, 0), (Key::Symbol('\''), Modifiers::NONE));
        assert_eq!(pressed(0x20, 0), (Key::Space, Modifiers::NONE));
    }

    /// IBus 给的 keyval 已经应用了 shift：`N`（0x4e）和 `@`（0x40）
    /// 必须还原成 `n`/`2`，shift 只体现在修饰位上。
    #[test]
    fn shift_applied_symbols_are_reversed_to_base_keys() {
        assert_eq!(
            pressed(0x4e, SHIFT_MASK),
            (Key::Letter('n'), Modifiers::SHIFT)
        );
        assert_eq!(
            pressed(0x40, SHIFT_MASK),
            (Key::Digit(2), Modifiers::SHIFT),
            "Shift+2 交上来的是 '@'"
        );
        assert_eq!(
            pressed(0x5f, SHIFT_MASK),
            (Key::Symbol('-'), Modifiers::SHIFT)
        );
        assert_eq!(
            pressed(0x22, SHIFT_MASK),
            (Key::Symbol('\''), Modifiers::SHIFT)
        );
        assert_eq!(
            pressed(0x3f, SHIFT_MASK),
            (Key::Symbol('/'), Modifiers::SHIFT)
        );
        // Caps Lock 也把字母变成大写（状态里是 LOCK 位），同样要还原。
        assert_eq!(
            pressed(0x41, LOCK_MASK),
            (Key::Letter('a'), Modifiers::CAPS_LOCK)
        );
    }

    #[test]
    fn named_keys_and_function_keys() {
        for (keyval, expect) in [
            (0xff08, Key::Backspace),
            (0xff09, Key::Tab),
            (0xff0d, Key::Enter),
            (0xff1b, Key::Escape),
            (0xffff, Key::Delete),
            (0xff50, Key::Home),
            (0xff57, Key::End),
            (0xff55, Key::PageUp),
            (0xff56, Key::PageDown),
            (0xff51, Key::Arrow(Arrow::Left)),
            (0xff52, Key::Arrow(Arrow::Up)),
            (0xff53, Key::Arrow(Arrow::Right)),
            (0xff54, Key::Arrow(Arrow::Down)),
            (0xffbe, Key::Function(1)),
            (0xffc9, Key::Function(12)),
            (0xffd5, Key::Function(24)),
        ] {
            assert_eq!(pressed(keyval, 0).0, expect, "keyval={keyval:#x}");
        }
    }

    #[test]
    fn bare_modifiers_report_themselves() {
        for (keyval, m) in [
            (0xffe1, BareModifier::Shift),
            (0xffe2, BareModifier::Shift),
            (0xffe3, BareModifier::Control),
            (0xffe4, BareModifier::Control),
            (0xffe9, BareModifier::Alt),
            (0xffea, BareModifier::Alt),
            (0xffe7, BareModifier::Super),
            (0xffeb, BareModifier::Super),
            (0xffe5, BareModifier::CapsLock),
        ] {
            assert_eq!(
                pressed(keyval, 0).0,
                Key::BareModifier(m),
                "keyval={keyval:#x}"
            );
        }
    }

    #[test]
    fn release_bit_flips_pressed() {
        let t = translate(0x6e, RELEASE_MASK);
        assert!(!t.pressed);
        assert_eq!(t.key, Key::Letter('n'));
    }

    #[test]
    fn state_bits_map_to_modifiers_and_nothing_else() {
        let (_, mods) = pressed(
            0x6e,
            SHIFT_MASK | LOCK_MASK | CONTROL_MASK | MOD1_MASK | MOD2_MASK | MOD4_MASK,
        );
        for bit in [
            Modifiers::SHIFT,
            Modifiers::CAPS_LOCK,
            Modifiers::CTRL,
            Modifiers::ALT,
            Modifiers::NUM_LOCK,
            Modifiers::SUPER,
        ] {
            assert!(mods.contains(bit), "缺 {bit:?}: {mods:?}");
        }
        assert!(mods.has_action_modifier());
        // RELEASE/HANDLED 之类的位不属于修饰键，不能漏进引擎（0xffff_ffff 会带上
        // RELEASE 位本身，这里只造低位干扰）。
        let t = translate(0x6e, 0x00ff_ffff);
        assert!(t.pressed);
        assert_eq!(t.mods.bits() & !0x3f, 0, "未知位必须被丢弃: {:?}", t.mods);
    }

    #[test]
    fn unknown_keyvals_become_other_or_unknown() {
        assert_eq!(pressed(0xfffe, 0).0, Key::Other(0xfffe));
        assert_eq!(pressed(0, 0).0, Key::Unknown);
        // 中文输入法不该解释的键（如 KP_Enter）走 Other ⇒ 引擎直通，绝不吞键。
        assert_eq!(pressed(0xff8d, 0).0, Key::Other(0xff8d));
    }
}
