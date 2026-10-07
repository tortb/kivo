//! # ime-frontend-wayland —— Wayland 前端（骨架）
//!
//! 阶段 6 填充：`zwp_input_method_v2` 连接、keyboard grab、xkbcommon 键码翻译、
//! 自管按键重复、virtual keyboard 转发、`zwp_input_popup_surface_v2` 候选窗接入。
//!
//! 设计约束：前端是**纯状态机**（协议事件 → [`ime_core::KeyEvent`] →
//! [`ime_core::EngineOutput`] → 协议请求），不含业务逻辑；
//! 协议回调里不做耗时计算（总 Spec 阶段 6 禁止项）。

#![forbid(unsafe_code)]

use ime_core::EngineOutput;
use std::mem::size_of;

/// 前端与引擎之间的边界：直通输出的固定开销参照。
///
/// 阶段 6 用它做「一次按键最多拷贝一个 `EngineOutput`」的量级核对。
pub const PASSTHROUGH_OUTPUT_BYTES: usize = size_of::<EngineOutput>();

// 直通输出必须真的存在（编译期锁定，避免退化成一个字节）。
const _: () = assert!(PASSTHROUGH_OUTPUT_BYTES > 0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_interface_is_reachable_from_frontend() {
        let out = EngineOutput::passthrough();
        assert!(
            !out.consumed && out.commit.is_none(),
            "直通是前端唯一的降级出口"
        );
    }
}
