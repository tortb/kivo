//! `ime-frontend-wayland` 进程入口：打开词库 → 装配引擎 → 进 Wayland 事件循环。
//!
//! 这里刻意只做三件事：**解析参数、加载词库、把错误打清楚**。任何一条起不来都要
//! 以非 0 退出码结束（总 Spec 阶段 6 的判据：拿不到键盘就明确退出，绝不静默空转）。

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use ime_frontend_wayland::loop_;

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
    // 词库整个进程只开一次：`run` 每次重连只需新建引擎，不需要重新映射 38 MB。
    let dicts = match loop_::Dicts::open(&path) {
        Ok(dicts) => dicts,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(1);
        }
    };
    // 配置读坏了不阻断输入：打清楚原因，退回内置默认（热重载时同理，保留上一份）。
    let loaded = match ime_config::load() {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("配置不可用，使用内置默认: {e}");
            ime_config::Loaded {
                config: ime_config::Config::default(),
                source: ime_config::Source::Builtin,
                warnings: Vec::new(),
            }
        }
    };
    eprintln!("配置来源: {}", loaded.source.describe());
    for warning in &loaded.warnings {
        eprintln!("配置: {warning}");
    }
    let scheme = ime_config::SystemScheme::start();
    eprintln!(
        "系统配色: {:?}",
        scheme
            .prefers_dark()
            .map(|dark| if dark { "深色" } else { "浅色" })
    );
    // 任务 6：断线重连。合成器重启（或从 headless 换到真会话）时进程不该跟着没，
    // 但也不许无限转 —— 退避与放弃条件都在 `loop_::retry_delay` 里。
    let mut failures = 0u32;
    loop {
        let started = Instant::now();
        let Err(err) = loop_::run(&dicts, loaded.config.clone(), scheme.clone()) else {
            return ExitCode::SUCCESS;
        };
        eprintln!("{err}");
        // "这个会话不支持"不是靠重试能解决的：直接退出，把 §9 的 S4 判据保持成
        // "一句明确的话 + 非 0 退出码"，而不是变成一分钟的重连噪声。
        if !loop_::is_transient(&err) {
            return ExitCode::from(1);
        }
        // 撑过半分钟才算"真连上过又断了"，退避归零（合成器重启属于这类）。
        if started.elapsed() >= Duration::from_secs(30) {
            failures = 0;
        }
        failures += 1;
        let Some(delay) = loop_::retry_delay(failures) else {
            eprintln!("连续 {failures} 次起不来，退出；要自动拉起请交给 systemd user unit（见 docs/phase-6.md §12）");
            return ExitCode::from(1);
        };
        eprintln!("{delay:?} 后第 {} 次尝试", failures + 1);
        std::thread::sleep(delay);
    }
}
