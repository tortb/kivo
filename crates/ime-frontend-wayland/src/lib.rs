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
/// 由仓库内 vendor 的协议 XML 现场生成的 client 绑定。
///
/// 结构照 `wayland-protocols` 自己的 `protocol_macro.rs`：生成代码按
/// `super::<INTERFACE>_CONST` 与 `super::wl_*` 取路径，所以必须有
/// `__interfaces` 子模块 + `use self::__interfaces::*` 这一层，少一层都编不过。
///
/// 三份放同一模块树并显式声明依赖：`input-method-unstable-v2.xml` 的
/// `text_change_cause`/`content_type` 参数引用的是 `zwp_text_input_v3` 的枚举
/// （`docs/phase-6.md` §9 风险 R1）。XML 出处与 sha256 记在 §8。
pub mod proto {
    /// `text-input-unstable-v3`：input-method v2 的枚举引用它，所以先生成它。
    pub mod text_input_v3 {
        pub mod client {
            // 生成代码里有大量"给别的模块用"的死常量与蛇形命名；这层 allow 只覆盖**生成物**，
            // 与本 crate 手写代码的告警无关（上游 wayland-protocols 对同一份生成代码同样处理）。
            #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
            #![allow(non_upper_case_globals, non_snake_case, unused_imports)]
            #![allow(missing_docs, clippy::all)]

            use wayland_client;
            use wayland_client::backend as wayland_backend;
            use wayland_client::protocol::*;

            pub mod __interfaces {
                use wayland_client::backend as wayland_backend;
                use wayland_client::protocol::__interfaces::*;
                wayland_scanner::generate_interfaces!("protocol/text-input-unstable-v3.xml");
            }
            use self::__interfaces::*;

            wayland_scanner::generate_client_code!("protocol/text-input-unstable-v3.xml");
        }
    }

    /// `input-method-unstable-v2`（wlroots vendor 版）：本前端的主体协议。
    pub mod input_method_v2 {
        pub mod client {
            #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
            #![allow(non_upper_case_globals, non_snake_case, unused_imports)]
            #![allow(missing_docs, clippy::all)]

            use wayland_client;
            use wayland_client::backend as wayland_backend;
            use wayland_client::protocol::*;
            // 跨协议枚举引用（`text_change_cause` / `content_type` 的 enum 来自 text-input v3）。
            use crate::proto::text_input_v3::client::*;

            pub mod __interfaces {
                use crate::proto::text_input_v3::client::__interfaces::*;
                use wayland_client::backend as wayland_backend;
                use wayland_client::protocol::__interfaces::*;
                wayland_scanner::generate_interfaces!("protocol/input-method-unstable-v2.xml");
            }
            use self::__interfaces::*;

            wayland_scanner::generate_client_code!("protocol/input-method-unstable-v2.xml");
        }
    }

    /// `virtual-keyboard-unstable-v1`：不接管、原样转发回应用的键走这里。
    pub mod virtual_keyboard {
        pub mod client {
            #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables)]
            #![allow(non_upper_case_globals, non_snake_case, unused_imports)]
            #![allow(missing_docs, clippy::all)]

            use wayland_client;
            use wayland_client::backend as wayland_backend;
            use wayland_client::protocol::*;

            pub mod __interfaces {
                use wayland_client::backend as wayland_backend;
                use wayland_client::protocol::__interfaces::*;
                wayland_scanner::generate_interfaces!("protocol/virtual-keyboard-unstable-v1.xml");
            }
            use self::__interfaces::*;

            wayland_scanner::generate_client_code!("protocol/virtual-keyboard-unstable-v1.xml");
        }
    }
}

/// 直通时交还给应用的 [`EngineOutput`] 占位大小（阶段 1 的接口契约检查用）。
///
/// 阶段 1 的验收要求"占位基准能验证机制"，这条常数就是那时钉下的契约：
/// 直通输出必须是一个真的 `EngineOutput`，不能退化成一个字节。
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

#[cfg(test)]
mod bindings_tests {
    //! S1 的判据：vendor 的三份 XML 真生成了我们要用的接口，而且**跨协议的枚举引用
    //! 能解析**（`input-method-v2` 的 `content_type` 参数用的是 `text-input-v3` 的枚举）。
    //! 这里只是把类型名写出来让编译器核对 —— 名字对不上就编不过，比口头保证"绑定没问题"硬。

    use crate::proto::{input_method_v2, text_input_v3, virtual_keyboard};

    #[allow(dead_code)]
    fn names_resolve(
        _: Option<input_method_v2::client::zwp_input_method_manager_v2::ZwpInputMethodManagerV2>,
        _: Option<input_method_v2::client::zwp_input_method_v2::ZwpInputMethodV2>,
        _: Option<input_method_v2::client::zwp_input_popup_surface_v2::ZwpInputPopupSurfaceV2>,
        _: Option<input_method_v2::client::zwp_input_method_keyboard_grab_v2::ZwpInputMethodKeyboardGrabV2>,
        _: Option<text_input_v3::client::zwp_text_input_v3::ZwpTextInputV3>,
        _: Option<
            virtual_keyboard::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
        >,
        _: Option<virtual_keyboard::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1>,
    ) {
    }

    /// 事件枚举存在且**跨协议参数类型可写**：`ContentType` 的 `hint`/`purpose`
    /// 必须解析到 text-input-v3 那边去，否则 §9 的 R1 就还没解决。
    #[allow(dead_code, unreachable_patterns)]
    fn events_resolve(ev: input_method_v2::client::zwp_input_method_v2::Event) {
        match ev {
            input_method_v2::client::zwp_input_method_v2::Event::Activate => {}
            input_method_v2::client::zwp_input_method_v2::Event::Deactivate => {}
            input_method_v2::client::zwp_input_method_v2::Event::Done => {}
            input_method_v2::client::zwp_input_method_v2::Event::Unavailable => {}
            input_method_v2::client::zwp_input_method_v2::Event::SurroundingText { .. } => {}
            input_method_v2::client::zwp_input_method_v2::Event::TextChangeCause { .. } => {}
            input_method_v2::client::zwp_input_method_v2::Event::ContentType { .. } => {}
            // 注：XML 里的 `error` 事件是 `type="error"`（协议错误），生成器不把它放进 Event 枚举。
            _ => {}
        }
    }

    /// 生成的接口名与 XML 里的 `interface name` 逐字对应，这条断言把"改名了/漏了"
    /// 变成编译期失败而不是运行时的"连不上"。
    #[test]
    fn interface_names_match_the_vendored_xml() {
        use wayland_client::Proxy;
        let names = [
            <input_method_v2::client::zwp_input_method_v2::ZwpInputMethodV2 as Proxy>::interface()
                .name,
            <input_method_v2::client::zwp_input_method_manager_v2::ZwpInputMethodManagerV2 as Proxy>::interface()
                .name,
            <input_method_v2::client::zwp_input_popup_surface_v2::ZwpInputPopupSurfaceV2 as Proxy>::interface()
                .name,
            <input_method_v2::client::zwp_input_method_keyboard_grab_v2::ZwpInputMethodKeyboardGrabV2 as Proxy>::interface()
                .name,
            <virtual_keyboard::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1 as Proxy>::interface()
                .name,
        ];
        assert_eq!(
            names,
            [
                "zwp_input_method_v2",
                "zwp_input_method_manager_v2",
                "zwp_input_popup_surface_v2",
                "zwp_input_method_keyboard_grab_v2",
                "zwp_virtual_keyboard_v1",
            ]
        );
    }
}
