//! # ime-settings —— 设置界面与托盘（骨架）
//!
//! 阶段 8 填充：模糊音开关与强度、双拼方案、候选数、主题、快捷键、词库管理、清除/暂停学习，
//! 以及 StatusNotifierItem 托盘。
//!
//! 硬约束：本进程**不链接引擎热路径**，只读写配置并通知输入法进程。

#![forbid(unsafe_code)]

use ime_config::CONFIG_VERSION;

/// 设置进程写入的配置文件名（位于 `$XDG_CONFIG_HOME/rust-ime/`）。
pub const CONFIG_FILE_NAME: &str = "config.toml";

/// 内置词库的来源与致谢文本。
///
/// 随程序发布：阶段 8 的「关于」页与 `ime-cli doctor` 都打印它，
/// 不依赖任何外部文件是否被一起安装。
pub const ACKNOWLEDGEMENTS: &str = r#"词库
本输入法的拼音词库来自 rime-ice（https://github.com/iDvel/rime-ice，GPL-3.0），
感谢 iDvel 及全体贡献者维护这套开放、高质量的中文输入方案与词库。

本项目的词库格式与整句转换思路受益于 RIME（中州韵，佛振设计）及其
octagram / librime 生态，谨此致谢。

许可证
本项目整体以 GPL-3.0-only 发布；内置词库为 rime-ice 的衍生数据，同样以 GPL-3.0 分发。
详见仓库根目录 LICENSE 与 LICENSE_DECISION.md。
"#;

/// 供界面展示的配置格式版本。
pub fn displayed_config_version() -> u32 {
    CONFIG_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_file_name_is_toml() {
        assert!(CONFIG_FILE_NAME.ends_with(".toml"));
        assert_eq!(displayed_config_version(), CONFIG_VERSION);
    }

    #[test]
    fn acknowledgements_credit_rime_ice_and_license() {
        for needle in ["rime-ice", "iDvel", "GPL-3.0", "RIME"] {
            assert!(
                ACKNOWLEDGEMENTS.contains(needle),
                "致谢文本缺少 {needle}：\n{ACKNOWLEDGEMENTS}"
            );
        }
    }
}
