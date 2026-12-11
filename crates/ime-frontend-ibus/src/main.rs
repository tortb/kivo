//! `ime-frontend-ibus` 进程入口：`--ibus` 常驻服务、`--check` 装配自检、
//! `--xml` 输出组件 XML 片段（daemon 对 `<engines exec="… --xml"/>` 的取法）。
//!
//! 与 Wayland 前端的入口一样只做三件事：解析参数、打开词库、把错误打清楚。
//! 区别在于生命周期：本进程由 ibus-daemon 拉起并常驻，daemon 退出后自行退出。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ime_config::Config;
use ime_frontend_ibus::setup::{self, Dicts};
use ime_frontend_ibus::{engines_xml, service};

/// 开发期默认词库（与 Wayland 前端、`scripts/ci.sh` 同一个产物）；
/// 装到系统里之后由组件 XML 的 `exec`（打包时注入 `--dict`）指定。
const DEV_DEFAULT_DICT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/zh-rime-ice.ridx");

const USAGE: &str = "用法:\n  \
     ime-frontend-ibus --ibus [--dict <词库.ridx>] [--address <ibus 地址>]\n  \
     ime-frontend-ibus --check [--dict <词库.ridx>]\n  \
     ime-frontend-ibus --xml\n\
     词库不设时用 RUST_IME_DICT，再退回开发默认（GNOME 里由组件 XML 传入）。\n\
     --address 不设时按 IBUS_ADDRESS → 地址文件 的顺序自动发现。";

/// 一次运行要做的动作。
enum Mode {
    /// 连 daemon 常驻（组件 `exec` 用的就是它）。
    Ibus,
    /// 装配自检：开词库、建引擎，打印摘要后退出（CI/装机排障用）。
    Check,
    /// 打印 `<engines>` 片段；daemon 解析组件 `<exec --xml>` 的输出。
    Xml,
}

struct Args {
    mode: Mode,
    dict: Option<PathBuf>,
    address: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut mode = None;
    let mut dict = None;
    let mut address = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ibus" => set_mode(&mut mode, Mode::Ibus)?,
            "--check" => set_mode(&mut mode, Mode::Check)?,
            "--xml" => set_mode(&mut mode, Mode::Xml)?,
            "--dict" => {
                dict = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| "--dict 后面要跟词库路径".to_string())?,
                ));
            }
            "--address" => {
                address = Some(
                    args.next()
                        .ok_or_else(|| "--address 后面要跟 ibus 的 bus 地址".to_string())?,
                );
            }
            other => return Err(format!("不认识的参数: {other}")),
        }
    }
    let mode = mode.ok_or_else(|| "要指定一个动作：--ibus、--check 或 --xml".to_string())?;
    Ok(Args {
        mode,
        dict,
        address,
    })
}

fn set_mode(slot: &mut Option<Mode>, mode: Mode) -> Result<(), String> {
    if slot.is_some() {
        return Err("--ibus / --check / --xml 只能选一个".to_string());
    }
    *slot = Some(mode);
    Ok(())
}

fn dict_path(args: &Args) -> PathBuf {
    args.dict
        .clone()
        .or_else(|| std::env::var_os("RUST_IME_DICT").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(DEV_DEFAULT_DICT))
}

fn open_dicts(path: &Path) -> Result<Dicts, ExitCode> {
    Dicts::open(path).map_err(|e| {
        eprintln!("词库不可用（{}）: {e}", path.display());
        ExitCode::from(1)
    })
}

/// 配置读坏了不阻断输入：打清楚原因，退回内置默认（热重载时同理，保留上一份）。
fn load_config() -> Config {
    match ime_config::load() {
        Ok(loaded) => {
            eprintln!("配置来源: {}", loaded.source.describe());
            for warning in &loaded.warnings {
                eprintln!("配置: {warning}");
            }
            loaded.config
        }
        Err(e) => {
            eprintln!("配置不可用，使用内置默认: {e}");
            Config::default()
        }
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(msg) => {
            eprintln!("{msg}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    if matches!(args.mode, Mode::Xml) {
        print!("{}", engines_xml());
        return ExitCode::SUCCESS;
    }

    let path = dict_path(&args);
    let dicts = match open_dicts(&path) {
        Ok(dicts) => dicts,
        Err(code) => return code,
    };

    match args.mode {
        Mode::Check => {
            let config = load_config();
            let mut engine = setup::build_engine(&dicts, &config, config.start_english());
            engine.reset();
            eprintln!(
                "装配自检通过：词库 {}，每页 {} 条，模糊音{}，标点{}",
                path.display(),
                config.page_size(),
                if config.fuzzy.any_enabled() {
                    "开"
                } else {
                    "关"
                },
                if config.halfwidth_punctuation() {
                    "半角"
                } else {
                    "全角"
                },
            );
            ExitCode::SUCCESS
        }
        Mode::Ibus => {
            let config = load_config();
            match async_io::block_on(service::run(dicts, config, args.address)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::from(1)
                }
            }
        }
        Mode::Xml => unreachable!("上面已经提前返回"),
    }
}
