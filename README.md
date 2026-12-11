# Rust IME —— Linux 中文拼音输入法（Rust，Wayland / IBus 双前端）

以**使用体验**为第一优先级的 Linux 中文拼音输入法：Rust 实现，原生 Wayland，
GNOME / KDE 经 IBus 接入，词库基于 [rime-ice](https://github.com/iDvel/rime-ice)，
针对汉语易错拼音（前后鼻音、平翘舌、边鼻音、唇齿音）做专门优化。

## 当前能力

| 模块 | 状态 |
|---|---|
| 核心引擎（整句转换、模糊音、纠错、简拼、bigram） | 完成（`docs/phase-3.md` / `phase-4.md`） |
| rime-ice → mmap 词库 | 完成（`docs/phase-2.md`） |
| Wayland 前端（`zwp_input_method_v2` + virtual keyboard） | 完成（`docs/phase-6.md` / `phase-7.md`） |
| 候选窗（双胶囊、深浅主题、动效、分数缩放） | 完成（`docs/phase-9.md`） |
| 配置 / 主题热重载 / portal 配色 | 完成（`ime-config` + `assets/themes/theme.toml`） |
| 图形设置（输入 / 模糊音 / 词库 / 外观 / 高级） | 完成（`ime-settings`，egui 独立进程） |
| 打包（tarball / Arch / Debian） | 完成（`packaging/`、`scripts/package.sh`） |
| IBus 前端（`ime-frontend-ibus`，GNOME / KDE 原生输入源） | 完成（`docs/phase-4b-ibus.md`） |
| 托盘、云输入、竖排、完备软键盘 | 未完成，见 `docs/test-report.md` §8 |

**当前可用的会话**：
* sway / Hyprland / niri / river 等提供 `zwp_input_method_manager_v2` 的
  wlroots 系合成器——Wayland 前端，自绘双胶囊候选窗。
* GNOME（以及 KDE）——IBus 引擎，候选由桌面原生渲染，GNOME 设置里
  添加「RustIME 拼音」即可；单击 Shift 切中英。
  X11 暂无前端。

## 快速开始（开发）

```sh
# 1) 词库（38 MB 离线产物）
scripts/fetch-rime-ice.sh
cargo run -q -p ime-dict-tool -- build --report build/zh-rime-ice-report.txt

# 2) 离线预览候选窗（出 PNG 到 docs/preview/）
cargo run -p ime-preview
cargo run -p ime-preview -- --bench 20000 --scale 2    # 渲染 P50/P99

# 2b) 图形设置（独立进程；保存后输入法热重载）
cargo run -p ime-settings
# 无显示环境可只验证窗口与截图：
# RUSTIME_SETTINGS_SCREENSHOT=/tmp/settings.png ...（需要合成器）

# 3) 真机：在 sway/Hyprland 会话里
cargo run -p ime-frontend-wayland -- --dict build/zh-rime-ice.ridx
# 或用 systemd unit / tarball 安装（见 docs/install.md）

# 4) 无头 sway 端到端（不需要桌面会话）
scripts/e2e-sway.sh
scripts/e2e-ibus.sh     # 隔离 ibus-daemon：组件注册 → 引擎拉起 → 按键/点选信号
scripts/e2e-chrome.sh   # Chromium/Wayland text-input-v3，需要 google-chrome + node
scripts/e2e-mouse.sh    # 虚拟指针注入：悬停/点击/滚轮翻页
scripts/e2e-launch-reliability.sh  # keymap 迟到竞态回归：反复冷启动全套件，默认 10 轮
```

## 主题与配置

默认 `assets/themes/theme.toml`，装到系统中后读
`/usr/share/rustime/theme.toml`；用户覆盖写
`~/.config/rustime/theme.toml`（或 `RUSTIME_CONFIG`）。
改完保存即热重载；`ui.color_scheme = "auto"` 跟随 xdg-desktop-portal。
完整字段与排障见 [`docs/install.md`](docs/install.md)。

## 目录结构

```
crates/
  ime-core/            引擎接口与实现（不依赖显示/协议/GUI crate）
  ime-dict-tool/       离线词库转换（YAML → mmap 二进制）
  ime-frontend-wayland/ Wayland 前端（input-method-v2 + virtual keyboard）
  ime-frontend-ibus/   IBus 前端（GNOME/KDE 原生输入源，D-Bus engine）
  ime-ui/              主题 token / 布局 / tiny-skia + cosmic-text 渲染
  ime-preview/         离线预览与渲染基准
  ime-config/          TOML 配置、portal 配色、热重载
  ime-settings/        图形设置进程（egui；配置/用户词典，保存即热重载）
  ime-bench/           延迟采集器、基准与红线门禁
assets/                字体、SVG 图标、默认主题
packaging/             systemd unit、安装/卸载、PKGBUILD、deb
docs/                  phase-1..9 决策记录、安装、测试报告、预览截图
scripts/ci.sh          本地 CI：架构守卫 + fmt + clippy + test + 基准 + 红线
scripts/package.sh     打 tarball / .deb / .pkg.tar.zst
scripts/e2e-sway.sh    无头 sway 端到端（foot）
scripts/e2e-ibus.sh    隔离 ibus-daemon 端到端（组件/引擎/按键/点选）
scripts/e2e-chrome.sh  Chromium/Wayland text-input-v3 端到端
scripts/e2e-mouse.sh   虚拟指针：悬停/点击/滚轮翻页
scripts/e2e-launch-reliability.sh  冷启动可靠性回归（keymap 竞态）
```

## 体验红线

任何阶段都不得违反（详见总 Spec 0.2）：

1. 绝不吞键 —— 引擎出错/panic/超时时按键原样交还应用。
2. 绝不卡输入 —— 配置、词库加载、磁盘写入、日志都不进热路径。
3. 延迟预算：引擎单次按键 P50 < 0.5ms、P99 < 2ms；收到按键 → 提交 preedit P99 < 5ms；
   连打 ≥ 15 键/秒 1 分钟不丢键不乱序。
4. 看 P99/P999，不看平均值。

前端重构后的实测数据（渲染、端到端、内存、E2E）见
[`docs/test-report.md`](docs/test-report.md)。

## 许可证与致谢

- 本项目整体以 **GPL-3.0-only** 发布，见 [`LICENSE`](LICENSE) 与
  [`LICENSE_DECISION.md`](LICENSE_DECISION.md)。
- 内置词库来自 [rime-ice](https://github.com/iDvel/rime-ice)（GPL-3.0），随软件一并打包。
  感谢 iDvel 及所有贡献者；感谢 RIME / 佛振 设计的词库格式与工程实践。
- 中文随包字体为 Noto Sans CJK（= Source Han Sans 同源字形），拉丁为 JetBrains Mono，
  均为 SIL OFL 1.1；许可全文随包放在 `assets/fonts/` 与安装目录
  `/usr/share/licenses/rustime/`。
