//! 键码翻译层：Wayland `key` 事件的原始键码 → [`ime_core::input::Key`] 的语义键。
//!
//! 这一层单独存在的原因只有一个：**布局是合成器给的**（`keymap` 事件里的 XKB 文本），
//! 我们不能假设 `n` 在哪个键码上。所以"哪个键是字母键"必须由 libxkbcommon 回答，
//! 而我们只负责把它的答案翻译成引擎那套已经定好的语义（`Key`/`Modifiers`）。
//!
//! 键码偏移、格式常量、修饰键名都来自 `xkbcommon` 0.9.0 的实际接口与它自己的
//! evdev 示例，不是凭记忆写的（`docs/phase-6.md` §8 的纪律同样适用于第三方 crate）。

use std::fmt;
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;

use ime_core::input::{Arrow, BareModifier, Key, Modifiers};
use xkbcommon::xkb::{self, KeyDirection, Keycode};

use crate::state::KeyInput;

/// evdev 键码 → libxkbcommon keycode 的固定偏移。
///
/// 出处：`xkbcommon-0.9.0/examples/quick-evdev.rs` 的 `KEYCODE_OFFSET: u16 = 8`，
/// 以及 `src/xkb/mod.rs` 文档里的 `Keycode::new(KEY_A as u32 + 8)`。
/// Wayland 的 `key` 事件用的就是 evdev 键码，所以这里同样加 8。
const KEYCODE_OFFSET: u32 = 8;

/// XKB keymap 文本格式 v1：合成器 `keymap` 事件给的 `fd` 里就是这个格式
/// （`wl_keyboard.keymap_format` 只有 `no_mmap`/`xkbcommon_v1` 两档，v1 即文本）。
const KEYMAP_FORMAT: u32 = xkb::KEYMAP_FORMAT_TEXT_V1;

/// keymap 编译参数：本仓库不需要任何额外编译选项。
const COMPILE_FLAGS: u32 = xkb::KEYMAP_COMPILE_NO_FLAGS;

/// 编译失败或读 fd 失败。翻译层建不起来时前端必须**整体退回直通**（§9 的 R3）。
#[derive(Debug)]
pub enum KeymapError {
    /// 读 keymap fd 失败。
    Io(io::Error),
    /// libxkbcommon 没能把这份 keymap 编译出来。
    Compile,
}

impl fmt::Display for KeymapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "读取 keymap 失败: {e}"),
            Self::Compile => write!(f, "libxkbcommon 编译 keymap 失败"),
        }
    }
}

impl std::error::Error for KeymapError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Compile => None,
        }
    }
}

/// 一把翻译器：keymap（规则）+ 当前按键状态（shift/布局实时值）。
pub struct Keyboard {
    keymap: xkb::Keymap,
    state: xkb::State,
    /// 六个修饰键的**索引**，建好之后查状态就只比索引，不再按名字查。
    ///
    /// 为什么存这个：`state.mod_name_is_active("Shift", …)` 每次都要造一个 `CString`，
    /// 那是**每个按键 6 次堆分配**。`mod_get_index` 只在构造时按名字查一次，
    /// 之后 `mod_index_is_active` 无分配 —— 0.3 那条"热路径别 malloc"在前端也照着做。
    mods: [(xkb::ModIndex, Modifiers, xkb::StateComponent); 6],
}

impl Keyboard {
    /// 从合成器 `keymap` 事件给的 fd 建翻译器。
    ///
    /// 这里走"把 fd 当文件整个读成字符串"这条**安全**路，不用 crate 里那个
    /// `#[cfg(feature = "wayland")]` 的 mmap 版本 —— 后者标着 `# Safety`，
    /// 而本 crate 是 `#![forbid(unsafe_code)]`（0.3）。合成的 keymap 文本本来就是
    /// 一次性读取、量级几 KB，不在每键路径上。
    pub fn from_keymap_fd(fd: OwnedFd) -> Result<Self, KeymapError> {
        let mut file = File::from(fd);
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_file(&context, &mut file, KEYMAP_FORMAT, COMPILE_FLAGS)
            .ok_or(KeymapError::Compile)?;
        Self::new(keymap)
    }

    /// 从 keymap 文本建翻译器（测试与"合成器没发 fd"的兜底路径用）。
    pub fn from_keymap_string(text: &str) -> Result<Self, KeymapError> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap =
            xkb::Keymap::new_from_string(&context, text.to_string(), KEYMAP_FORMAT, COMPILE_FLAGS)
                .ok_or(KeymapError::Compile)?;
        Self::new(keymap)
    }

    fn new(keymap: xkb::Keymap) -> Result<Self, KeymapError> {
        let state = xkb::State::new(&keymap);
        // depressed/latched 算"按下"，caps/num 这类锁只看 locked（ ime_core 的位定义
        // 就是"当前是否生效"，见 `Modifiers` 的文档）。
        let mods = [
            index(&keymap, xkb::MOD_NAME_SHIFT, Modifiers::SHIFT),
            index(&keymap, xkb::MOD_NAME_CTRL, Modifiers::CTRL),
            index(&keymap, xkb::MOD_NAME_ALT, Modifiers::ALT),
            index(&keymap, xkb::MOD_NAME_LOGO, Modifiers::SUPER),
            index_caps(&keymap, xkb::MOD_NAME_CAPS, Modifiers::CAPS_LOCK),
            index_caps(&keymap, xkb::MOD_NAME_NUM, Modifiers::NUM_LOCK),
        ];
        Ok(Self {
            keymap,
            state,
            mods,
        })
    }

    /// 处理一次 `key` 事件：更新状态并翻译。返回的东西直接就是状态机吃的 [`KeyInput`]。
    pub fn apply_key(&mut self, raw: u32, pressed: bool, time: u32) -> KeyInput {
        let key = Keycode::new(raw.saturating_add(KEYCODE_OFFSET));
        let dir = if pressed {
            KeyDirection::Down
        } else {
            KeyDirection::Up
        };
        self.state.update_key(key, dir);
        KeyInput {
            time,
            raw,
            pressed,
            key: self.translate(key),
            mods: self.modifiers(),
        }
    }

    /// 当前修饰键状态（不用来自主动查询：`apply_key` 每次也会带上）。
    #[must_use = "查询结果需要被使用"]
    pub fn modifiers(&self) -> Modifiers {
        let mut out = Modifiers::NONE;
        for (idx, bit, kind) in self.mods {
            out = out.with(bit, self.state.mod_index_is_active(idx, kind));
        }
        out
    }

    /// 键码 → 语义键。翻译不出来的一律 `None`，由状态机原样转发（**不吞键**）。
    fn translate(&self, key: Keycode) -> Option<Key> {
        if !xkb::keycode_is_legal_ext(key.raw()) {
            return None;
        }
        // 取**未按 shift 的 level 0** 键符号：ime_core 的约定是
        // `Shift+2` → `Digit(2)` + `Modifiers::SHIFT`，而不是 `Symbol('@')`
        // （见 `input.rs` 里 `Key::Symbol` 的文档）。用 `key_get_one_sym` 就错了，
        // 那个返回的是 shift 应用之后的值。
        let layout = self.state.serialize_layout(xkb::STATE_LAYOUT_EFFECTIVE);
        let syms = self.keymap.key_get_syms_by_level(key, layout, 0);
        let keysym = syms.first().copied()?.raw();
        keysym_to_key(keysym)
    }
}

fn index(
    keymap: &xkb::Keymap,
    name: &str,
    bit: Modifiers,
) -> (xkb::ModIndex, Modifiers, xkb::StateComponent) {
    (
        keymap.mod_get_index(name),
        bit,
        xkb::STATE_MODS_DEPRESSED | xkb::STATE_MODS_LATCHED,
    )
}

fn index_caps(
    keymap: &xkb::Keymap,
    name: &str,
    bit: Modifiers,
) -> (xkb::ModIndex, Modifiers, xkb::StateComponent) {
    (keymap.mod_get_index(name), bit, xkb::STATE_MODS_LOCKED)
}

/// X11 keysym → 语义键。ASCII 可打印段按码值直接判定，控制键/功能键按常量表判定。
///
/// 常量名与码值全部取自 `xkbcommon::xkb::keysyms`（`KEY_space = 0x20`、
/// `KEY_F1 = 0xffbe`…`KEY_F24 = 0xffd5` 连续），不是记忆里的值。
fn keysym_to_key(keysym: u32) -> Option<Key> {
    use xkb::keysyms as k;
    let out = match keysym {
        ks if ks == k::KEY_space => Key::Space,
        ks if ks == k::KEY_Return => Key::Enter,
        ks if ks == k::KEY_Tab => Key::Tab,
        ks if ks == k::KEY_Escape => Key::Escape,
        ks if ks == k::KEY_BackSpace => Key::Backspace,
        ks if ks == k::KEY_Delete => Key::Delete,
        ks if ks == k::KEY_Home => Key::Home,
        ks if ks == k::KEY_End => Key::End,
        ks if ks == k::KEY_Page_Up => Key::PageUp,
        ks if ks == k::KEY_Page_Down => Key::PageDown,
        ks if ks == k::KEY_Left => Key::Arrow(Arrow::Left),
        ks if ks == k::KEY_Right => Key::Arrow(Arrow::Right),
        ks if ks == k::KEY_Up => Key::Arrow(Arrow::Up),
        ks if ks == k::KEY_Down => Key::Arrow(Arrow::Down),
        // F1..F24 码值连续：0xffbe + (n-1)。
        ks if (k::KEY_F1..=(k::KEY_F1 + 23)).contains(&ks) => {
            Key::Function(u8::try_from(ks - k::KEY_F1 + 1).unwrap_or(1))
        }
        ks if ks == k::KEY_Shift_L || ks == k::KEY_Shift_R => {
            Key::BareModifier(BareModifier::Shift)
        }
        ks if ks == k::KEY_Control_L || ks == k::KEY_Control_R => {
            Key::BareModifier(BareModifier::Control)
        }
        ks if ks == k::KEY_Alt_L || ks == k::KEY_Alt_R => Key::BareModifier(BareModifier::Alt),
        // Meta 与 Super 在 ime_core 里是同一个位（"Super / Meta / Win"）。
        ks if ks == k::KEY_Super_L
            || ks == k::KEY_Super_R
            || ks == k::KEY_Meta_L
            || ks == k::KEY_Meta_R =>
        {
            Key::BareModifier(BareModifier::Super)
        }
        ks if ks == k::KEY_Caps_Lock => Key::BareModifier(BareModifier::CapsLock),
        // Latin-1 段：keysym 码值就是字符本身（X11 约定）。space 已在上面截走。
        ks @ (0x21..=0x7e) => {
            let c = char::from_u32(ks)?;
            Key::from_char(c)
        }
        _ => return None,
    };
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// evdev 键码，逐条取自本机的 `/usr/include/linux/input-event-codes.h`
    /// （KEY_ESC=1、KEY_1=2、KEY_2=3、KEY_0=11、KEY_BACKSPACE=14、KEY_TAB=15、
    /// KEY_ENTER=28、KEY_A=30、KEY_LEFTSHIFT=42、KEY_N=49、KEY_DOT=52、KEY_SLASH=53、
    /// KEY_LEFTALT=56、KEY_SPACE=57、KEY_F1=59、KEY_F12=88、KEY_RIGHTCTRL=97、
    /// KEY_UP=103、KEY_LEFT=105、KEY_DOWN=108、KEY_LEFTMETA=125）。
    mod evdev {
        pub const ESC: u32 = 1;
        pub const NUM_1: u32 = 2;
        pub const NUM_2: u32 = 3;
        pub const NUM_0: u32 = 11;
        pub const BACKSPACE: u32 = 14;
        pub const TAB: u32 = 15;
        pub const ENTER: u32 = 28;
        pub const A: u32 = 30;
        pub const LEFTSHIFT: u32 = 42;
        pub const N: u32 = 49;
        pub const DOT: u32 = 52;
        pub const SLASH: u32 = 53;
        pub const CAPSLOCK: u32 = 58;
        pub const LEFTALT: u32 = 56;
        pub const SPACE: u32 = 57;
        pub const F1: u32 = 59;
        pub const F12: u32 = 88;
        pub const RIGHTCTRL: u32 = 97;
        pub const UP: u32 = 103;
        pub const LEFT: u32 = 105;
        pub const RIGHT: u32 = 106;
        pub const DOWN: u32 = 108;
        pub const LEFTMETA: u32 = 125;
    }

    /// 用系统的 xkeyboard-config 造一份 us 布局，**序列化成文本**再交给
    /// [`Keyboard::from_keymap_string`] —— 与合成器通过 `keymap` 事件下发的东西同一条路。
    ///
    /// 拿不到 xkb 数据（没装 xkeyboard-config）时打印原因并跳过：这几个用例验的是
    /// "给定 keymap，翻译对不对"，没有 keymap 就没有可断言的事实，硬编一个假 keymap
    /// 只会测到我自己编的那份规则。
    fn keyboard() -> Option<Keyboard> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap =
            xkb::Keymap::new_from_names(&context, "", "pc105", "us", "", None, COMPILE_FLAGS)?;
        Keyboard::from_keymap_string(&keymap.get_as_string(KEYMAP_FORMAT)).ok()
    }

    macro_rules! keyed {
        ($kb:expr, $raw:expr, $pressed:expr, $t:expr) => {{
            let input = $kb.apply_key($raw, $pressed, $t);
            input.key
        }};
    }

    #[test]
    fn letters_and_digits_become_engine_keys() {
        let Some(mut kb) = keyboard() else {
            println!("未验证：本机没有可用的 xkeyboard-config，跳过键码翻译");
            return;
        };
        assert_eq!(keyed!(kb, evdev::A, true, 1), Some(Key::Letter('a')));
        assert_eq!(keyed!(kb, evdev::N, true, 2), Some(Key::Letter('n')));
        assert_eq!(keyed!(kb, evdev::NUM_1, true, 3), Some(Key::Digit(1)));
        assert_eq!(keyed!(kb, evdev::NUM_0, true, 4), Some(Key::Digit(0)));
        assert_eq!(keyed!(kb, evdev::DOT, true, 5), Some(Key::Symbol('.')));
        assert_eq!(keyed!(kb, evdev::SLASH, true, 6), Some(Key::Symbol('/')));
        assert_eq!(keyed!(kb, evdev::A, false, 7), Some(Key::Letter('a')));
    }

    /// 关键的一条：**按住 Shift 不许改变语义键**，只改 `Modifiers`。
    /// ime_core 的约定是 `Shift+2` → `Digit(2)` + SHIFT，而不是 `Symbol('@')`
    /// （`input.rs` 里 `Key::Symbol` 的文档），而要做到就必须取 level 0 的 keysym。
    #[test]
    fn shift_moves_the_modifier_not_the_key() {
        let Some(mut kb) = keyboard() else {
            println!("未验证：本机没有可用的 xkeyboard-config，跳过键码翻译");
            return;
        };
        kb.apply_key(evdev::LEFTSHIFT, true, 1);
        let a = kb.apply_key(evdev::A, true, 2);
        assert_eq!(a.key, Some(Key::Letter('a')), "Shift 之后仍是小写字母键");
        assert_eq!(a.mods, Modifiers::SHIFT);
        let two = kb.apply_key(evdev::NUM_2, true, 3);
        assert_eq!(two.key, Some(Key::Digit(2)), "取的是未加 shift 的基础键符");
        kb.apply_key(evdev::LEFTSHIFT, false, 4);
        assert_eq!(kb.modifiers(), Modifiers::NONE, "松开之后修饰位要清掉");
    }

    #[test]
    fn caps_lock_uses_the_locked_component() {
        let Some(mut kb) = keyboard() else {
            println!("未验证：本机没有可用的 xkeyboard-config，跳过键码翻译");
            return;
        };
        // Caps Lock 是"灯"，物理松开后仍然生效，所以它只能看 STATE_MODS_LOCKED。
        // 这里必须用 evdev 的 58：keycodes/evdev 同时留了旧 X11 位置的别名
        // （`<CAPS> = 58+8` 与 `<FK08> = 66+8`），拿 66 探到的是那个没带 LockMods 动作的别名键。
        kb.apply_key(evdev::CAPSLOCK, true, 1);
        kb.apply_key(evdev::CAPSLOCK, false, 2);
        let a = kb.apply_key(evdev::A, true, 3);
        assert!(
            a.mods.contains(Modifiers::CAPS_LOCK),
            "Caps Lock 按下松开之后要带上这一位：{:?}",
            a.mods
        );
        assert_eq!(a.key, Some(Key::Letter('a')));
    }

    #[test]
    fn editing_navigation_and_function_keys_are_named() {
        let Some(mut kb) = keyboard() else {
            println!("未验证：本机没有可用的 xkeyboard-config，跳过键码翻译");
            return;
        };
        for (raw, expect) in [
            (evdev::SPACE, Key::Space),
            (evdev::ENTER, Key::Enter),
            (evdev::BACKSPACE, Key::Backspace),
            (evdev::TAB, Key::Tab),
            (evdev::ESC, Key::Escape),
            (evdev::LEFT, Key::Arrow(Arrow::Left)),
            (evdev::RIGHT, Key::Arrow(Arrow::Right)),
            (evdev::UP, Key::Arrow(Arrow::Up)),
            (evdev::DOWN, Key::Arrow(Arrow::Down)),
            (evdev::F1, Key::Function(1)),
            (evdev::F12, Key::Function(12)),
        ] {
            assert_eq!(keyed!(kb, raw, true, 1), Some(expect), "raw={raw}");
        }
    }

    #[test]
    fn bare_modifiers_report_themselves() {
        let Some(mut kb) = keyboard() else {
            println!("未验证：本机没有可用的 xkeyboard-config，跳过键码翻译");
            return;
        };
        for (raw, m) in [
            (evdev::LEFTSHIFT, BareModifier::Shift),
            (evdev::RIGHTCTRL, BareModifier::Control),
            (evdev::LEFTALT, BareModifier::Alt),
            (evdev::LEFTMETA, BareModifier::Super),
        ] {
            assert_eq!(
                keyed!(kb, raw, true, 1),
                Some(Key::BareModifier(m)),
                "裸修饰键要交给引擎（阶段 3 的单击 Shift 切中英靠的就是它）"
            );
        }
    }

    /// 翻译不出来的键必须是 `None`：状态机对 `None` 的处理是原样转发，
    /// 这样"我们没见过这个键"永远不会变成"用户按了没反应"（0.2 第一条）。
    #[test]
    fn untranslatable_key_is_none() {
        let Some(mut kb) = keyboard() else {
            println!("未验证：本机没有可用的 xkeyboard-config，跳过键码翻译");
            return;
        };
        assert_eq!(keyed!(kb, 700, true, 1), None, "超出 keymap 范围的键码");
    }

    /// keymap 建不出来时是明确错误，不是 panic —— 前端据此整体退回直通。
    #[test]
    fn a_broken_keymap_is_an_error_not_a_panic() {
        match Keyboard::from_keymap_string("这不是一份 XKB 文本") {
            Ok(_) => panic!("坏 keymap 应该返回错误，而不是被当成可用"),
            Err(err) => {
                assert!(matches!(err, KeymapError::Compile), "实际是: {err}");
                assert!(
                    err.to_string().contains("keymap"),
                    "错误要能直接打给用户: {err}"
                );
            }
        }
    }
}
