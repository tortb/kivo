//! # ime-dict-tool —— 词库工具链（骨架）
//!
//! 阶段 2 填充：`build`（YAML → 二进制）、`inspect`（按拼音查询做人工抽查）、
//! 以及音节表常量模块。
//!
//! 本 crate 是**离线**工具，运行时不加载它，因此它可以使用任何解析类依赖；
//! 但运行时侧（`ime-core`）绝不允许解析 YAML（总 Spec 阶段 2 禁止项）。

#![forbid(unsafe_code)]

/// 尚未实现，阶段 2 返回 `NotImplemented` 而不是假装成功。
pub fn build(_input_dir: &str) -> BuildError {
    BuildError::NotImplemented("阶段 2")
}

/// 词库构建错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    /// 功能尚未实现，附带计划实现的阶段。
    NotImplemented(&'static str),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotImplemented(phase) => write!(f, "词库构建尚未实现（{phase}）"),
        }
    }
}

impl std::error::Error for BuildError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skeleton_reports_not_implemented() {
        assert_eq!(build("/tmp/none"), BuildError::NotImplemented("阶段 2"));
    }
}
