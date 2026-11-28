//! `ime-settings`：打开配置文件。
//!
//! 阶段 8 的图形设置界面尚未实现；当前候选窗上的齿轮按钮会启动本进程，
//! 这里保证它**总能做点有用的事**：没有用户配置就生成一份默认的，然后交给
//! 桌面默认编辑器打开。配置保存后输入法会自动热重载。

use std::process::ExitCode;

fn main() -> ExitCode {
    let path = match ime_config::ensure_user_config() {
        Ok(path) => path,
        Err(e) => {
            eprintln!("ime-settings: {e}");
            return ExitCode::from(1);
        }
    };
    eprintln!(
        "ime-settings: 图形设置界面尚未实现；正在打开 {}",
        path.display()
    );
    eprintln!("  （保存后输入法会自动热重载；字段说明见 docs/install.md §4）");

    if std::env::var_os("RUSTIME_SETTINGS_PRINT").is_some() {
        return ExitCode::SUCCESS;
    }
    match std::process::Command::new("xdg-open").arg(&path).spawn() {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("没有找到 xdg-open（{e}）；请手动编辑 {}", path.display());
            ExitCode::from(1)
        }
    }
}
