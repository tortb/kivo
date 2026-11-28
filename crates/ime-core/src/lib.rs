//! # ime-core —— 引擎接口层与词库读取器
//!
//! 阶段 1 交付了前端与引擎共享的接口类型与 [`ImeEngine`] trait；
//! 阶段 2 追加了**音节表常量**（[`syllable`]）与**二进制词库只读加载器**（[`dict`]）；
//! 阶段 3 起追加拼音切分（[`segment`]）、键前缀集合（[`prefix`]）、音节格（[`lattice`]）、
//! 代价模型（[`score`]）、整句搜索（[`search`]）、拼音引擎状态机（[`engine_impl`]）
//! 与 bigram 语言模型（[`bigram`]，训练在 `ime-dict-tool`，这里只读）。
//!
//! 每个字段的含义、单位与生命周期都写在对应的文档注释里，并按阶段汇总在
//! `docs/phase-1.md`、`docs/phase-2.md`。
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

#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod bigram;
pub mod buffer;
pub mod candidate;
pub mod dict;
pub mod engine;
pub mod engine_impl;
pub mod fuzzy;
pub mod input;
pub mod lattice;
mod mmap;
pub mod output;
pub mod prefix;
pub mod score;
pub mod search;
pub mod segment;
pub mod syllable;
pub mod syllable_table;
pub mod typo;

pub use bigram::Bigram;
pub use buffer::InlineStr;
pub use candidate::{Candidate, CandidateKind, CandidatePage};
pub use dict::Dict;
pub use engine::{ImeEngine, InputMode};
pub use engine_impl::PinyinEngine;
pub use input::{Arrow, BareModifier, Key, KeyEvent, Modifiers};
pub use output::{EngineOutput, Preedit};
pub use syllable::SylId;
