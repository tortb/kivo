//! 引擎 trait：前端唯一需要依赖的接口。

use crate::input::KeyEvent;
use crate::output::EngineOutput;

/// 当前的输入模式。前端用它画「中 / 英」状态。
///
/// 为什么不由 [`EngineOutput`] 带出来：那个结构在引擎里有十几处字面量，多一个字段就要
/// 改十几处；模式变化频率低（用户按 Shift 才变），走 trait 方法查一次更省。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InputMode {
    /// 中文（拼音组合）。
    #[default]
    Chinese,
    /// 英文（按键直通）。
    English,
}

impl InputMode {
    /// 是否中文模式。
    #[must_use]
    pub fn is_chinese(self) -> bool {
        matches!(self, Self::Chinese)
    }
}

/// 拼音引擎。
///
/// # 对象安全
///
/// 本 trait 保持 dyn-compatible，前端可持有 `Box<dyn ImeEngine>`，
/// 从而在不依赖 `ime-core` 具体实现类型的前提下完成装配。
///
/// # 实现方必须遵守的契约
///
/// * **绝不吞键**：任何不处理、出错或超时的情况都返回 `consumed == false` 的
///   [`EngineOutput::passthrough`]（总 Spec 0.2 第 1 条）。
/// * **热路径无副作用**：不做 IO、不加锁、不打日志、不阻塞（总 Spec 0.3）。
/// * **不 panic**：实现内部不得让 panic 逸出本方法；调用方仍应以
///   `catch_unwind` 兜底（阶段 3 第 8 条）。
/// * **有界时间**：P50 < 0.5ms、P99 < 2ms（总 Spec 0.2 第 3 条）。
/// * **状态自洽**：[`ImeEngine::reset`] 之后引擎必须回到与新建一致的空闲状态。
pub trait ImeEngine {
    /// 处理一个按键事件并返回本次需要呈现的结果。
    ///
    /// 事件顺序由前端保证：同一组合内的 `press`/`release` 成对出现，
    /// 且 `KeyEvent::time_us` 在会话内非递减。
    fn process_key(&mut self, ev: KeyEvent) -> EngineOutput;

    /// 丢弃当前组合与内部状态（失焦、切窗口、密码框直通时前端必须调用）。
    fn reset(&mut self);

    /// 当前输入模式。默认实现固定返回中文，便于只关心组合逻辑的实现。
    fn mode(&self) -> InputMode {
        InputMode::Chinese
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Key, Modifiers};

    /// 最小直通实现：只为验证 trait 可被实现且对象安全，不含任何拼音逻辑。
    struct Passthrough;

    impl ImeEngine for Passthrough {
        fn process_key(&mut self, _ev: KeyEvent) -> EngineOutput {
            EngineOutput::passthrough()
        }

        fn reset(&mut self) {}
    }

    #[test]
    fn trait_is_object_safe() {
        let engine: Box<dyn ImeEngine> = Box::new(Passthrough);
        let mut engine = engine;
        let out = engine.process_key(KeyEvent {
            key: Key::Letter('n'),
            mods: Modifiers::NONE,
            pressed: true,
            time_us: 0,
        });
        assert!(!out.consumed);
        engine.reset();
    }
}
