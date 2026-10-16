//! # ime-dict-tool —— rime-ice YAML → `RIDX` 二进制词库（离线工具）
//!
//! 阶段 2 交付。三个子命令（见 [`crate::main`]）：
//!
//! * `build`：解析 YAML 词库 → 二进制，并打印清洗统计报告；阶段 3 起**顺手产出同名的
//!   `.bgram`**（词库自训的 bigram，见 [`bigram`]），`--bigram` 可改路径、`--no-bigram` 可跳过；
//! * `verify`：离线全量校验（body CRC + 音节表 + 逐条记录扫描）；
//! * `inspect`：按拼音 / 简拼 / 单字查询，打印命中词条，用于人工抽查。
//!
//! 本 crate **只在离线构建与人工抽查时运行**，输入法进程不链接它。
//! 运行时解析 YAML 是总 Spec 阶段 2 的禁止项，因此 YAML 相关代码全部留在这里。
//! bigram 的**格式定义与读**在 `ime-core/src/bigram.rs`（运行时要链），
//! 这里只留**训练**：只有构建期才同时握有全部词条和它们的最终坐标。

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod bigram;
pub mod build;
pub mod parse;
pub mod report;

pub use build::{assemble, build, verify, write_out, BuildFail, Built, Discard};
pub use parse::{DictSource, Head, ParseError};
pub use report::render;

/// rime-ice 词库来源（许可证见 `LICENSE_DECISION.md`，致谢见 `ime-settings`）。
pub const RIME_ICE_REPO: &str = "https://github.com/iDvel/rime-ice";

/// 默认输入文件（不含 `tencent.dict.yaml`，理由见清洗规则 C1）。
pub const DEFAULT_SOURCES: [&str; 5] = [
    "base.dict.yaml",
    "ext.dict.yaml",
    "41448.dict.yaml",
    "8105.dict.yaml",
    "others.dict.yaml",
];

/// 默认输入目录（相对仓库根）。
pub const DEFAULT_DICT_DIR: &str = "third_party/rime-ice/cn_dicts";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_sources_exclude_the_pinyinless_dict() {
        assert!(!DEFAULT_SOURCES.contains(&"tencent.dict.yaml"));
        assert_eq!(DEFAULT_SOURCES.len(), 5);
    }
}
