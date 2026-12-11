//! # ime-frontend-ibus —— IBus 前端
//!
//! IBus engine（D-Bus）、lookup table 与 preedit 对接、组件 XML 与安装。
//!
//! 硬约束：**不为 IBus fork 引擎逻辑**。本 crate 只做协议翻译，
//! 与 Wayland 前端共享同一个 [`ime_core::ImeEngine`]，
//! 并有一致性测试保证同一按键序列在两个前端下输出相同。

#![forbid(unsafe_code)]

/// IBus 引擎名（engine desc 的 `name`、component 的 engines 列表、`SetEngine`）。
pub const ENGINE_NAME: &str = "rustime";

/// 组件名 / 引擎进程 `RequestName` 的 well-known name。
///
/// daemon 的 `bus_ibus_impl_component_name_owner_changed` 按**组件名**匹配
/// `NameOwnerChanged` 才给组件挂 factory（`bus/ibusimpl.c`），两者必须一字不差。
pub const COMPONENT_NAME: &str = "org.freedesktop.IBus.RustIME";

/// 引擎描述给用户看的元数据。
///
/// `--xml` 的 `<engines>` 片段与 `RegisterComponent` 的 `IBusEngineDesc`
/// 都从这里取值，防止两条注册路径悄悄漂移。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// 显示名。
pub const LONGNAME: &str = "RustIME 拼音";
/// 说明。
pub const DESCRIPTION: &str = "RustIME 拼音输入法";
/// 语言代码。
pub const LANGUAGE: &str = "zh_CN";
/// 许可证。
pub const LICENSE: &str = "GPL-3.0-only";
/// 作者。
pub const AUTHOR: &str = "RustIME";
/// 面板图标上的字符。
pub const SYMBOL: &str = "拼";
/// 排序权重。
pub const RANK: u32 = 50;
/// 声明的键盘布局。`keymap.rs` 的 US 反查表以此为前提（IBus 给的 keyval 已应用布局）。
pub const LAYOUT: &str = "us";

pub mod keymap;
pub mod service;
pub mod session;
pub mod setup;
pub mod variants;

use ime_core::EngineOutput;
use ime_core::ImeEngine;
use ime_core::KeyEvent;

/// 与可执行文件同目录的 `ime-settings`（存在才返回）。
///
/// 装好之后 GNOME/ibus 的「配置」按钮执行它；开发目录里通常没有，返回 `None`。
#[must_use]
pub fn setup_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join("ime-settings");
    candidate
        .is_file()
        .then(|| candidate.to_string_lossy().into_owned())
}

/// `--xml` 的输出：组件 XML 里 `<engines exec="… --xml"/>` 由 daemon 执行后解析。
#[must_use]
pub fn engines_xml() -> String {
    use std::fmt::Write as _;

    let mut xml = String::with_capacity(640);
    xml.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<engines>\n  <engine>\n");
    let _ = writeln!(xml, "    <name>{ENGINE_NAME}</name>");
    let _ = writeln!(xml, "    <longname>{LONGNAME}</longname>");
    let _ = writeln!(xml, "    <description>{DESCRIPTION}</description>");
    let _ = writeln!(xml, "    <language>{LANGUAGE}</language>");
    let _ = writeln!(xml, "    <license>{LICENSE}</license>");
    let _ = writeln!(xml, "    <author>{AUTHOR}</author>");
    let _ = writeln!(xml, "    <layout>{LAYOUT}</layout>");
    let _ = writeln!(xml, "    <symbol>{SYMBOL}</symbol>");
    let _ = writeln!(xml, "    <rank>{RANK}</rank>");
    let _ = writeln!(xml, "    <version>{VERSION}</version>");
    if let Some(setup) = setup_command() {
        let _ = writeln!(xml, "    <setup>{}</setup>", escape_xml(&setup));
    }
    xml.push_str("  </engine>\n</engines>\n");
    xml
}

fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// 直通引擎：阶段 1 用于确认前端只依赖 [`ime_core`]，不含任何拼音逻辑。
///
/// 阶段 9 会把它换成真引擎的包装。
pub struct PassthroughEngine;

impl ImeEngine for PassthroughEngine {
    fn process_key(&mut self, _ev: KeyEvent) -> EngineOutput {
        EngineOutput::passthrough()
    }

    fn reset(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use ime_core::{Key, Modifiers};

    #[test]
    fn frontend_only_needs_core_interface() {
        let mut engine = PassthroughEngine;
        let out = engine.process_key(KeyEvent {
            key: Key::Letter('n'),
            mods: Modifiers::NONE,
            pressed: true,
            time_us: 0,
        });
        assert!(!out.consumed, "骨架阶段任何按键都必须直通，绝不吞键");
    }
}
