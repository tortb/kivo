//! `ime-frontend-ibus` 进程骨架（阶段 9 注册为 IBus engine）。

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("ime-frontend-ibus: IBus 引擎尚未实现（阶段 9）。");
    ExitCode::from(2)
}
