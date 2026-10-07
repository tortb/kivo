//! # ime-core —— 引擎接口层（阶段 1）
//!
//! 本 crate 只定义前端与引擎共享的接口类型与 [`ImeEngine`] trait。
//! **不含任何拼音、词库、切分或搜索实现**（阶段 1 禁止项），实现自阶段 3 起进入。
//!
//! 每个字段的含义、单位与生命周期都写在对应的文档注释里，并在
//! `docs/phase-1.md` 的「接口说明」一节汇总。
//!
//! ## 热路径契约
//!
//! [`ImeEngine::process_key`] 处于按键热路径，实现方必须满足：
//!
//! - 不做 IO、不加锁、不打日志；
//! - 不触发堆分配（`commit` 字段是唯一例外，见 [`EngineOutput::commit`]）；
//! - 时间复杂度受输入长度约束，总 Spec 0.2 要求 P50 < 0.5ms、P99 < 2ms；
//! - panic 不允许逸出（前端入口以 `catch_unwind` 兜底，阶段 3）。
//!
//! 类型本身设计成**内联固定容量**（[`InlineStr`]）正是为了满足上面的零分配要求。

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod buffer;
pub mod candidate;
pub mod engine;
pub mod input;
pub mod output;

pub use buffer::InlineStr;
pub use candidate::{Candidate, CandidateKind, CandidatePage};
pub use engine::ImeEngine;
pub use input::{Arrow, BareModifier, Key, KeyEvent, Modifiers};
pub use output::{EngineOutput, Preedit};
