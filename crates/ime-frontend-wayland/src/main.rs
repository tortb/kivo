//! `ime-frontend-wayland` 进程骨架（阶段 6 实现事件循环）。

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!(
        "ime-frontend-wayland: 协议层尚未实现（阶段 6）。当前仅链接引擎接口，直通输出 {} 字节。",
        ime_frontend_wayland::PASSTHROUGH_OUTPUT_BYTES
    );
    ExitCode::from(2)
}
