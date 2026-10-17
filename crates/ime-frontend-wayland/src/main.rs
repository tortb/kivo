//! `ime-frontend-wayland` 进程入口：打开词库 → 装配引擎 → 进 Wayland 事件循环。
//!
//! 这里刻意只做三件事：**解析参数、加载词库、把错误打清楚**。任何一条起不来都要
//! 以非 0 退出码结束（总 Spec 阶段 6 的判据：拿不到键盘就明确退出，绝不静默空转）。

use std::path::PathBuf;
use std::process::ExitCode;

/// 开发期默认词库（跟 `scripts/ci.sh`、黄金集同一个产物），装到系统里之后由
/// `--dict` 或 `RUST_IME_DICT` 指定。
const DEV_DEFAULT_DICT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/zh-rime-ice.ridx");

fn dict_path_from_args() -> Result<PathBuf, String> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--dict") => {
            let path = args
                .next()
                .ok_or_else(|| "--dict 后面要跟路径".to_string())?;
            if args.next().is_some() {
                return Err("--dict 只接一个路径，后面的参数看不懂".to_string());
            }
            Ok(PathBuf::from(path))
        }
        Some("--help") | Some("-h") => Err(String::new()),
        Some(other) => Err(format!("不认识的参数: {other}")),
        None => {
            if let Ok(from_env) = std::env::var("RUST_IME_DICT") {
                return Ok(PathBuf::from(from_env));
            }
            Ok(PathBuf::from(DEV_DEFAULT_DICT))
        }
    }
}

fn main() -> ExitCode {
    let path = match dict_path_from_args() {
        Ok(path) => path,
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("{msg}");
            }
            eprintln!(
                "用法: ime-frontend-wayland [--dict <词库.ridx>]\n\
                 不设时用 RUST_IME_DICT，再退回开发默认 {DEV_DEFAULT_DICT}"
            );
            return ExitCode::from(2);
        }
    };
    let engine = match ime_frontend_wayland::loop_::open_engine(&path) {
        Ok(engine) => engine,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    match ime_frontend_wayland::loop_::run(engine) {
        // 正常情况下 `run` 不返回；返回就说明连接断了。
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}
