//! # ime-config —— 配置与热重载（骨架）
//!
//! 阶段 8 填充：TOML 结构与默认值、版本迁移、非法配置回滚、
//! 以及设置进程 → 输入法进程的热重载通知协议。
//!
//! 约束：本 crate 不得出现在按键热路径上（配置读取发生在启动与重载时，不在 `process_key` 内）。

#![forbid(unsafe_code)]

/// 配置文件的当前版本号，阶段 8 的迁移逻辑以此为起点。
pub const CONFIG_VERSION: u32 = 1;

// 迁移逻辑假设版本号非零，编译期锁死。
const _: () = assert!(CONFIG_VERSION >= 1);
