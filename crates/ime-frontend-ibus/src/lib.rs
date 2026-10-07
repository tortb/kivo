//! # ime-frontend-ibus —— IBus 前端（骨架）
//!
//! 阶段 9 填充：IBus engine（D-Bus）、lookup table 与 preedit 对接、组件 XML 与安装文档。
//!
//! 硬约束：**不为 IBus fork 引擎逻辑**。本 crate 只做协议翻译，
//! 与 Wayland 前端共享同一个 [`ime_core::ImeEngine`]，
//! 并有一致性测试保证同一按键序列在两个前端下输出相同。

#![forbid(unsafe_code)]

use ime_core::EngineOutput;
use ime_core::ImeEngine;
use ime_core::KeyEvent;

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
