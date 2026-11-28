//! 打印一份带注释的完整默认配置，用于生成随包分发的 `assets/themes/theme.toml`。
fn main() {
    let config = ime_config::Config::default();
    print!(
        "# RustIME 主题与配置\n\
         # 改完保存即可热重载；`ui.color_scheme = \"auto\"` 跟随 xdg-desktop-portal。\n\n{}",
        toml::to_string_pretty(&config).expect("默认配置可序列化")
    );
}
