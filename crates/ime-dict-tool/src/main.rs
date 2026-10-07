//! `ime-dict-tool` CLI 骨架：阶段 2 实现 `build` / `inspect` 子命令。

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("ime-dict-tool: 尚未实现（阶段 2）。计划子命令：build <dict.yaml...> -o <out.bin> / inspect <out.bin> <拼音>");
    ExitCode::from(2)
}
