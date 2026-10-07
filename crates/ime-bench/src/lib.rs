//! # ime-bench —— 延迟度量与红线门禁（总 Spec 附录 A）
//!
//! 三件事：
//!
//! 1. [`collector`]：环形缓冲的**延迟分布采集器**，产出 P50/P90/P99/P999/max；
//! 2. [`report`]：带机器与负载信息的 JSON 基准报告，落盘到 `bench-results/`；
//! 3. [`gate`]：与上次基线对比，P99 劣化超过 20% 或触碰绝对红线即失败。
//!
//! [`fixture`] 是阶段 1 的**占位工作负载**（直通 + 定长候选拷贝），
//! 用来验证上述机制本身，不含任何拼音逻辑；阶段 3 起换成真引擎。

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod collector;
pub mod dictbench;
pub mod enginebench;
pub mod fixture;
pub mod gate;
pub mod report;
