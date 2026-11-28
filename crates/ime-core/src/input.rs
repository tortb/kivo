//! 按键输入模型：与窗口系统/协议无关的按键语义。

use core::fmt;

/// 方向键。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arrow {
    /// 左。
    Left,
    /// 右。
    Right,
    /// 上（阶段 3 起用于高亮候选）。
    Up,
    /// 下。
    Down,
}

/// 裸修饰键（按下/松开自身，不带其他键）。
///
/// 阶段 3 的「单击 Shift 切中英」依赖本变体的 press/release 配对。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BareModifier {
    /// Shift。
    Shift,
    /// Ctrl。
    Control,
    /// Alt。
    Alt,
    /// Super（Meta/Win）。
    Super,
    /// Caps Lock。
    CapsLock,
}

/// 一个按键的**语义**（已消除布局与协议差异）。
///
/// 前端负责把 XKB keysym、IBus keysym 或 Windows 虚拟键码映射到本枚举；
/// 无法识别的键使用 [`Key::Other`] 携带原始标识，引擎一律返回 `consumed = false`，
/// 从而保证「绝不吞键」（总 Spec 0.2 第 1 条）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// ASCII 字母键，`char` 为**小写**形式（大写与否由 [`Modifiers::SHIFT`] 判定）。
    Letter(char),
    /// ASCII 数字键 `0`..=`9`。
    Digit(u8),
    /// 空格。
    Space,
    /// 回车/Enter。
    Enter,
    /// Esc。
    Escape,
    /// 退格（Backspace）。
    Backspace,
    /// Delete。
    Delete,
    /// Tab。
    Tab,
    /// Page Up。
    PageUp,
    /// Page Down。
    PageDown,
    /// Home。
    Home,
    /// End。
    End,
    /// 方向键。
    Arrow(Arrow),
    /// 其他可打印 ASCII 符号键（`'`、`-`、`=`、`,`、`.`、`/` 等）。
    ///
    /// 与 [`Key::Letter`]、[`Key::Digit`] 互斥；`char` 为**未按 shift 的基础字符**，
    /// 例如 `Shift+2` 产生的是 [`Key::Digit`](2) 配合 `mods.shift`，而不是 `'@'`。
    Symbol(char),
    /// 裸修饰键本身。
    BareModifier(BareModifier),
    /// 功能键 F1..=F24。
    Function(u8),
    /// 引擎不识别的键：`u32` 为前端协议层的原始键标识（例如 XKB keysym 值）。
    ///
    /// 生命周期：仅在**本次调用**内有效，引擎不会保存它，前端若要转发必须自行保留原始事件。
    Other(u32),
    /// 完全无法归类的键（例如空 keysym）。语义等同于 [`Key::Other`]。
    Unknown,
}

impl Key {
    /// 由**已应用布局与 shift 之后**的字符构造按键（前端便捷入口）。
    ///
    /// 字母/数字归入对应变体，其余可打印 ASCII 归入 [`Key::Symbol`]；
    /// 非 ASCII（如中文、组合字符）返回 [`Key::Unknown`]，由前端自行转发。
    pub fn from_char(c: char) -> Self {
        if c.is_ascii_alphabetic() {
            Self::Letter(c.to_ascii_lowercase())
        } else if c.is_ascii_digit() {
            // ASCII '0' 的码值是 48，这里存数值 0..=9。
            Self::Digit((c as u8) - b'0')
        } else if c.is_ascii_graphic() {
            Self::Symbol(c)
        } else {
            Self::Unknown
        }
    }

    /// 是否为引擎可能消费的字母键。
    pub fn is_letter(&self) -> bool {
        matches!(self, Self::Letter(_))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Letter(c) => write!(f, "Letter({c})"),
            Self::Digit(d) => write!(f, "Digit({d})"),
            Self::Space => f.write_str("Space"),
            Self::Enter => f.write_str("Enter"),
            Self::Escape => f.write_str("Escape"),
            Self::Backspace => f.write_str("Backspace"),
            Self::Delete => f.write_str("Delete"),
            Self::Tab => f.write_str("Tab"),
            Self::PageUp => f.write_str("PageUp"),
            Self::PageDown => f.write_str("PageDown"),
            Self::Home => f.write_str("Home"),
            Self::End => f.write_str("End"),
            Self::Arrow(a) => write!(f, "Arrow({a:?})"),
            Self::Symbol(c) => write!(f, "Symbol({c:?})"),
            Self::BareModifier(m) => write!(f, "BareModifier({m:?})"),
            Self::Function(n) => write!(f, "Function({n})"),
            Self::Other(raw) => write!(f, "Other({raw:#x})"),
            Self::Unknown => f.write_str("Unknown"),
        }
    }
}

/// 修饰键集合（按下状态位图）。
///
/// 位定义与 XKB 的 a11y/locking 语义无关，只表达「这几个修饰键当前是否生效」。
/// 前端负责把 `depressed`（物理按下）与 `latched`（粘滞）折叠成本状态；若二者需要区分，
/// 应在前端层展开成两次独立的事件，而不是扩展本类型。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers(u8);

impl Modifiers {
    /// 无修饰键。
    pub const NONE: Self = Self(0);
    /// Shift。
    pub const SHIFT: Self = Self(1 << 0);
    /// Ctrl。
    pub const CTRL: Self = Self(1 << 1);
    /// Alt。
    pub const ALT: Self = Self(1 << 2);
    /// Super / Meta / Win。
    pub const SUPER: Self = Self(1 << 3);
    /// Caps Lock 指示灯状态。
    pub const CAPS_LOCK: Self = Self(1 << 4);
    /// Num Lock 指示灯状态。
    pub const NUM_LOCK: Self = Self(1 << 5);

    /// 已知位的掩码。
    const KNOWN: u8 = Self::SHIFT.0
        | Self::CTRL.0
        | Self::ALT.0
        | Self::SUPER.0
        | Self::CAPS_LOCK.0
        | Self::NUM_LOCK.0;

    /// 原始位图。
    pub const fn bits(&self) -> u8 {
        self.0
    }

    /// 由位图构造，未知位被丢弃（保证前向兼容）。
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & Self::KNOWN)
    }

    /// 是否包含 `other` 的**全部**位。
    pub const fn contains(&self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// 并集。
    pub const fn union(&self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// 置位或清位。
    pub const fn with(&self, other: Self, on: bool) -> Self {
        if on {
            Self(self.0 | other.0)
        } else {
            Self(self.0 & !other.0)
        }
    }

    /// 是否没有任何修饰键（Caps/Num Lock 也算修饰键）。
    pub const fn is_empty(&self) -> bool {
        self.0 == 0
    }

    /// 是否只有 Shift（阶段 3 单击判定中英切换用）。
    pub const fn is_shift_only(&self) -> bool {
        self.0 == Self::SHIFT.0
    }

    /// 是否存在 Ctrl/Alt/Super 之一：为真时引擎必须直通（总 Spec 阶段 6 第 3 条）。
    pub const fn has_action_modifier(&self) -> bool {
        self.0 & (Self::CTRL.0 | Self::ALT.0 | Self::SUPER.0) != 0
    }
}

impl fmt::Debug for Modifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        write!(f, "Modifiers(")?;
        for bit in 0..8 {
            let m = Self(1 << bit);
            if self.contains(m) {
                if !first {
                    write!(f, "|")?;
                }
                first = false;
                write!(f, "{}", name_of(m))?;
            }
        }
        if first {
            write!(f, "NONE")?;
        }
        write!(f, ")")
    }
}

fn name_of(m: Modifiers) -> &'static str {
    if m == Modifiers::SHIFT {
        "SHIFT"
    } else if m == Modifiers::CTRL {
        "CTRL"
    } else if m == Modifiers::ALT {
        "ALT"
    } else if m == Modifiers::SUPER {
        "SUPER"
    } else if m == Modifiers::CAPS_LOCK {
        "CAPS_LOCK"
    } else if m == Modifiers::NUM_LOCK {
        "NUM_LOCK"
    } else {
        "UNKNOWN_BIT"
    }
}

/// 一次按键事件。
#[derive(Clone, Copy, Debug)]
pub struct KeyEvent {
    /// 按键语义。
    pub key: Key,
    /// 事件发生时刻的修饰键状态（**包含本次按键自身的修饰键**，即按下 `Ctrl+A` 时 `CTRL` 已置位）。
    pub mods: Modifiers,
    /// `true` = 按下，`false` = 松开。
    ///
    /// 引擎只在 `pressed == true` 时消费按键；松开事件用于 [`Key::BareModifier`] 的单击判定。
    pub pressed: bool,
    /// 事件时间戳，单位**微秒**。
    ///
    /// 时钟域：前端进程的单调时钟（Linux 上为 `CLOCK_MONOTONIC`），同一会话内必须非递减。
    /// 语义：仅用于时间相关的启发式（如 Shift 单击窗口），**不参与正确性判定**；
    /// `0` 表示前端未能提供时间戳，引擎必须能在 `0` 下正常工作。
    /// 生命周期：本次调用内有效。
    pub time_us: u64,
}

impl KeyEvent {
    /// 构造一个按下事件。
    pub fn press(key: Key, mods: Modifiers, time_us: u64) -> Self {
        Self {
            key,
            mods,
            pressed: true,
            time_us,
        }
    }

    /// 构造一个松开事件。
    pub fn release(key: Key, mods: Modifiers, time_us: u64) -> Self {
        Self {
            key,
            mods,
            pressed: false,
            time_us,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_from_char() {
        assert_eq!(Key::from_char('A'), Key::Letter('a'));
        assert_eq!(Key::from_char('z'), Key::Letter('z'));
        assert_eq!(Key::from_char('7'), Key::Digit(7));
        assert_eq!(Key::from_char('\''), Key::Symbol('\''));
        assert_eq!(Key::from_char('中'), Key::Unknown);
        assert!(Key::Letter('n').is_letter());
    }

    #[test]
    fn modifiers_bitops() {
        let m = Modifiers::NONE.with(Modifiers::CTRL, true);
        assert!(m.contains(Modifiers::CTRL));
        assert!(!m.contains(Modifiers::SHIFT));
        assert!(m.has_action_modifier());
        assert!(!Modifiers::CAPS_LOCK.has_action_modifier());
        assert_eq!(m.with(Modifiers::CTRL, false), Modifiers::NONE);
        assert_eq!(
            m.union(Modifiers::SHIFT).bits(),
            Modifiers::CTRL.bits() | Modifiers::SHIFT.bits()
        );
    }

    #[test]
    fn unknown_modifier_bits_are_dropped() {
        let m = Modifiers::from_bits(0xFF);
        assert_eq!(m.bits(), Modifiers::KNOWN);
    }

    #[test]
    fn shift_only_detection() {
        assert!(Modifiers::SHIFT.is_shift_only());
        assert!(!Modifiers::NONE.is_shift_only());
        assert!(!Modifiers::SHIFT.union(Modifiers::CAPS_LOCK).is_shift_only());
    }

    #[test]
    fn debug_formatting() {
        assert_eq!(format!("{:?}", Modifiers::NONE), "Modifiers(NONE)");
        assert_eq!(
            format!("{:?}", Modifiers::CTRL.union(Modifiers::SHIFT)),
            "Modifiers(SHIFT|CTRL)"
        );
        assert_eq!(format!("{:?}", Key::Letter('n')), "Letter(n)");
        assert_eq!(format!("{:?}", Key::Other(0xff00)), "Other(0xff00)");
        // 回归：旧实现的 fallback 分支 `{other:?}` 会递归调用自己，打印 PageDown 就栈溢出。
        for key in [
            Key::PageDown,
            Key::PageUp,
            Key::Space,
            Key::Enter,
            Key::Escape,
            Key::Backspace,
            Key::Tab,
            Key::Arrow(Arrow::Left),
            Key::BareModifier(BareModifier::Shift),
            Key::Function(5),
            Key::Unknown,
        ] {
            let text = format!("{key:?}");
            assert!(!text.is_empty(), "每个变体都必须能打印");
        }
    }
}
