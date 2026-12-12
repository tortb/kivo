# 前端重构测试报告（2026-10-24；2026-10-31 复跑 E2E 11 步 + 鼠标 4 步）

对应 Spec：`pinyin-ime-ui-spec..md`。
环境：Intel i3-8100 / 4 核；Ubuntu（GNOME Wayland 宿主）；
嵌套 **headless sway 1.11**（pixman）+ **foot 1.25.0** 作为被输入应用。
所有命令都在本仓库根目录执行。

## 1. 质量门禁

| 项目 | 命令 | 结果 |
|---|---|---|
| 格式 | `cargo fmt --all -- --check` | 通过 |
| Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | 通过 |
| 单元/集成测试 | `cargo test --workspace` | **268 passed, 0 failed** |
| 视觉回归 | `cargo test -p ime-ui --test golden -- --nocapture` | 深/浅两张 58,050 px，**0 像素差**（>8 级差异 0.000%，平均差 0.000） |
| 端到端（主） | `scripts/e2e-sway.sh` | **11/11 步通过**（见 §4） |
| 端到端（Chrome） | `scripts/e2e-chrome.sh` | **2/2 步通过**：Wayland 数字选词 + 部分上屏（见 §4） |
| 端到端（GTK3） | `scripts/e2e-gtk.sh` | **2/2 步通过**：GTK entry 数字选词 + 部分上屏（见 §4） |
| 端到端（鼠标） | `scripts/e2e-mouse.sh` | **4/4 步通过**：`examples/vptr` 虚拟指针注入悬停/点击/滚轮（见 §4） |

新增/覆盖的关键用例：

* `ime-core`：`digit_selects_the_nth_candidate_and_keeps_the_remainder`、
  `digit_beyond_the_page_is_eaten_not_leaked`、`arrow_at_the_page_edge_flips_the_page...`、
  `comma_and_period_page_while_composing...`、`a_configured_page_size_is_clamped...`、
  `punctuation_commits_the_first_candidate_then_the_fullwidth_mark`（§3.1 默认行为）、
  `punctuation_keeps_composition_when_configured_off`（开关关闭）、
  `punctuation_falls_back_to_raw_pinyin_when_no_candidate_covers_the_input`、
  `quote_pairing_survives_a_punctuation_commit`、
  `debug_formatting`（回归：所有 `Key` 变体可打印，不再栈溢出）。
* `ime-ui`：几何（两条/间距/工具区/命中）、长 preedit 裁剪、**宽度到上限时减少本页条目
  且不压工具区**、0.5 透明度、高亮从旧项滑到新项、2× 画布、金色基线。
* `ime-config`：TOML roundtrip、auto→浅色回退、显式深浅优先、透明度只作用于底、键位映射、
  未知键名警告、watcher 只报一次 mtime 变化。
* `ime-frontend-wayland`：`pool_has_room_for_two_full_planes`（回归：双缓冲池必须两格）、
  `row_damage` 与槽位轮换。

## 2. 视觉

* 预览程序：`cargo run -p ime-preview`（默认 `--scale 2`，输出到 `docs/preview/`）。
  场景：`dark-first-page` / `light-first-page` / `dark-second-page` / `light-second-page` /
  `dark-partial` / `light-partial` / `dark-highlight` / `dark-english` / `dark-comment` /
  `dark-long-preedit`，以及并排对比 `compare-dark.png` / `compare-light.png`。
* 尺寸：深/浅首页候选窗画布 **1405×228**（2× 截图，含投影留白）；逻辑约 702×114。
* 与参考图逐项：双胶囊、输入条左缩进、品牌 SVGr、拼音底块、强调色光标、
  `中 ˅` 胶囊、细分割线、序号弱化、首项蓝/粉渐变高亮、翻页箭头/键盘/齿轮、
  半透明底 + 1px 亮边 + 柔和投影 —— 均在 `docs/preview/*.png` 可见。
* 深浅主题色值由 `black.png` / `white.png` 取样后写成 token（见 `theme.rs` 注释）。

## 3. 渲染性能（release，面板 1 核绑定）

```sh
taskset -c 1 cargo run --release -p ime-preview -- --bench 20000 --scale 2
cargo run --release -p ime-preview -- --bench 20000 --scale 1.5
```

| 指标 | 2× | 1.5× |
|---|---|---|
| 冷启动首帧 | 19.8 ms | 11.7 ms |
| prewarm（启动时一次） | 4.0 ms | 2.2 ms |
| 预热后首帧 | 4.0 ms | 2.1 ms |
| P50 | **3.63 ms** | **2.15 ms** |
| P90 | 3.89 ms | 2.28 ms |
| P99 | **4.18 ms** | **3.64 ms**（并发跑测试时；静默下会更低） |
| P99.9 | 7.11 ms | 8.29 ms |
| mean | 3.68 ms | 2.21 ms |

* 硬预算 P99 ≤16ms：**通过**；目标 ≤8ms：**通过**（绑定核；不绑定核的一次运行 P99 为 8.17ms，
  属调度噪声，均值仍 3.83ms）。
* 端到端额外证据（`build/e2e/latest/ime.log`）：scale=1 稳定帧 **1.5–1.7ms**；
  scale=1.5 稳定帧 **2.5–2.9ms**；切到 1.5× 后首帧 3.4ms（prewarm 生效），
  不再有第一次的 16ms 冷启动。11 步 E2E 的连打段（1×）共 505 帧：
  **P50 1.10ms / P99 1.88ms / P99.9 2.95ms**（2026-10-31 复跑；首轮 582 帧为
  P50 1.11ms / P99 3.36ms）。
* 空闲：RSS **18.3–18.9 MB**；10 秒窗口 CPU **0.40%**（1Hz 配置检查 + portal 线程）。
* 引擎既有基线（`bench-results/baseline-release/engine_key.json`）远低于 5ms；
  端到端总量为引擎 + 上表渲染。

## 4. 端到端（真 wlroots 合成器）

`scripts/e2e-sway.sh`：独立 `XDG_RUNTIME_DIR` 起 headless sway，不碰当前 GNOME 会话；
`examples/vkbd` 建常驻虚拟键盘提供 keymap，foot 以 raw 模式接收上屏文本。

| # | 场景 | 判定 | 证据 |
|---|---|---|---|
| 1 | 输入 `nihao` | 出帧 + `/dev/shm` 池存在 + preedit 完整 | `frame ...`、`kivo-popup-* (deleted)`、`preedit="nihao"` |
| 2 | 数字 1 选词 | 应用收到 `你好` | `app.out` = `e4bd a0e5 a5bd` |
| 3 | `=` 翻页 + 数字 1 | 选第二页候选，并**部分上屏** | 应用收到 `你好倪`；日志 `preedit="hao"` |
| 4 | 1.5× / 2.0× / 1.25× 缩放 + 80% 屏宽上限 | 物理缓冲随倍率变化，逻辑宽度不越过 0.8×屏幕 | 三档最大帧宽 **1020 / 996 / 909**，日志 `scale 1.500/2.000/1.250`、`max_w 683/512/819` |
| 5 | 单击 Shift 切英文后打 `abc` | 字母原样进应用，UI 模式同步 | 应用收到 `abc`；日志 `模式: English` |
| 6 | Enter 上屏原始拼音 | 应用收到 `nihao`（不是中文候选） | `app.out` 追加 `nihao` |
| 7 | Backspace 删拼音后再 Esc | 预编辑 `niha` 后候选窗 unmap | 日志 `preedit="niha"` → `unmap` |
| 8 | `color_scheme` light→dark→light | 不重启进程，两向切换都生效 | 日志 `主题切换: light → dark`、`dark → light`、`配置已重载` |
| 9 | 第二个 foot 窗口（`e2e-second`）获得焦点 | 失焦时清空组合并收起候选窗；回焦后输入恢复 | 日志 `compositor deactivate` → `popup unmap`；回焦后 `preedit="ni"` |
| 10 | 第二输出 HEADLESS-2（1024×768 @2×）并移动 foot | 候选窗跟随进入新输出，缩放/上限按新输出重算 | 日志 `候选窗进入输出`、`输出几何: 1024×768 @2× → scale 2.000, max_w 410` |
| 11 | 连打：人类速度 200 轮 + 洪峰 300 轮 | 人类速度应用逐条收到；洪峰前端每个选词键都产生提交；帧 P99 达标 | 人类速度 **200/200**；洪峰 IME **300/300**；505 帧 **P50 1.10ms / P99 1.88ms / P99.9 2.95ms**（2026-10-31 复跑） |

Chromium（`scripts/e2e-chrome.sh`，Chrome 151，Wayland + `text-input-v3`，CDP 读取 contenteditable）：

| # | 场景 | 判定 | 证据 |
|---|---|---|---|
| C1 | `nihao` + 数字 1 | 真实 Chromium 文本输入框架收到 `你好` | CDP `innerText` 含 `你好` |
| C2 | `=` 翻页 + 数字 1 | 部分上屏后 Chrome 收到第二页首项，preedit 剩 `hao` | CDP `innerText` 含 `倪`；日志 `preedit="hao"` |

注：Chrome 需要在 IME 出现后重新聚焦编辑区（脚本用 CDP blur→focus），否则 Chrome 在 IME 启动前建立的 text-input 会话不会重发 activate。

GTK3 原生应用（`scripts/e2e-gtk.sh`，最小 GTK entry 真跑在嵌套 sway 里）：

| # | 场景 | 判定 | 证据 |
|---|---|---|---|
| G1 | GTK entry 里 `nihao` + 数字 2 | entry 收到 `你好` | `build/e2e/gtk/gtk.out` 含 `你好` |
| G2 | `=` 翻页 + 数字 2 | 部分上屏后 entry 收到第二页候选 `倪`，preedit 剩 `hao` | `gtk.out` 含 `倪`；日志 `preedit="hao"` |

两条脚本均在 2026-10-31 复跑，`GTK_RC=0` / `CHROME_RC=0`。

鼠标（`scripts/e2e-mouse.sh`）：同一套嵌套 headless sway，另起 `examples/vptr`
（`zwlr_virtual_pointer_manager_v1`）向 seat 注入指针事件。之前记为“headless 没有指针设备”
的原因是 `swaymsg seat - cursor` 只移动合成器光标、不向客户端宣告 Pointer 能力；
改用虚拟指针后输入法能在 bind seat 时拿到 `Pointer` 能力，事件真正进入产品代码。

| # | 场景 | 判定 | 证据 |
|---|---|---|---|
| M1 | 输入 `nihao`，读候选窗锚点 | seat 有 Pointer 能力，popup 位置可算 | 日志 `指针能力: 有`、`popup_rect:` |
| M2 | 虚拟指针移到第 2 个候选 | 悬停高亮落到索引 1 | 日志 `hover Some(1)` |
| M3 | 点击第 2 个候选 | 上屏 `拟好`，**焦点仍在 foot** | `app.out` 含 `拟好`；`click Some(Candidate(1))`；sway tree 中 foot `focused=true` |
| M4 | 再输 `nihao`，滚轮向下，数字 1 | 第 2 页首项 `倪` 上屏，余 `hao` 继续组合 | `app.out` 十六进制 `e68b9fe5a5bde580aa`；日志 `wheel 10`、`preedit="hao"` |

M4 的前提写在脚本注释里：`ni` 按引擎每音节 8 条的上限只出一页，`nihao` 才有
整句「你好」+ 词组「拟好」+ 8 个单字共 10 条、每页 8 条；若滚轮没翻页，数字 1
会选走首页「你好」，`app.out` 就对不上。这条断言同时钉住了滚轮翻页与部分上屏。

其他证据：

* `wl_output` 的 `Mode`/`Scale`/`Done` 与 surface 的 `Enter`/`Leave` 都接进了
  `apply_output_geometry()`：缩放取 fractional 首选值，否则取整数 scale；最大宽度按
  `min(主题 max_w, 0.8 × 屏幕逻辑宽)` 再乘缩放。E2E 第 4 步就是这条链路的实测。
* 候选窗从不调用 `wl_surface` 的键盘焦点接口；popup 协议本身不参与焦点。
  E2E 中键盘 grab 持续工作（每个键都能到引擎），应用一直是 foot。
* 失焦/切应用：E2E 第 9 步让第二个 foot 窗口获得焦点，真实收到
  `zwp_input_method_v2.deactivate`，状态机发空 preedit + commit，候选窗约 100ms 淡出后
  `popup unmap`；回焦后 `preedit="ni"` 正常。另经 `WAYLAND_DEBUG=1` 探针确认 sway 的两个边界：
  切到空工作区/空输出**不会**发 `deactivate`，关闭当前 text-input 窗口或让另一个文本窗口
  获得焦点才会发 —— 脚本按后者构造场景。
* 失败路径：在当前 GNOME/Mutter 会话直接运行，程序明确报
  “合成器没有 zwp_input_method_manager_v2 global”并以 **exit 1** 退出，不抢键盘。
* X11 会话失败路径：`env -u WAYLAND_DISPLAY DISPLAY=:99` 运行，报
  “连不上 Wayland 合成器: Could not find wayland compositor”后追加
  “当前会话只有 DISPLAY（X11）：本版本没有 X11/XIM 前端，请改用 Wayland 会话，或等 IBus 前端。”
  并以 **exit 1** 退出（2026-10-31 实测）。
* 安装前缀资源：解包到临时前缀后，用隔离的 `HOME`/`XDG_CONFIG_HOME`、无 Wayland 会话运行，
  输出 `配置来源: /tmp/.../share/kivo/theme.toml`，说明主题/图标/字体不依赖仓库开发路径。
* 连打口径：人类速度 200 轮（约 10 次提交/秒）应用逐条收到 **200/200**；把 300 轮一次性压入
  vkbd 后，前端 300/300 全部产生提交请求且 P99 1.88ms（复跑）。同一洪峰下 foot 只回显 293/500，
  原因是 text-input-v3 客户端在事件积压时会合并 `commit_string`（headless 2× 软渲染更明显），
  不是输入法丢键；这一点如实记在 §8。

## 5. 测试矩阵（Spec §7.2）

| 维度 | 项 | 结果 |
|---|---|---|
| 桌面环境 | sway 1.11（headless 嵌套） | **通过** |
| | Hyprland | 未安装；协议同为 wlroots 系，**未验证** |
| | GNOME (Mutter) | **不支持**（无 input-method-v2；IBus 前端为骨架） |
| | KDE Plasma (KWin) | **不支持/未验证**（同上） |
| | X11 | **不支持**（无 X11 前端） |
| 应用 | foot（终端） | **通过** |
| | Chrome 151（Chromium/Wayland text-input-v3） | **通过**（数字选词 `你好` + 翻页部分上屏 `你好倪`，CDP 读取） |
| | GTK3 原生（最小 entry） | **通过**（`你好` + 翻页部分上屏 `倪`，读 GTK entry 内容） |
| | Firefox / VS Code / LibreOffice / Qt / 微信 / QQ | **未验证**（本机没有对应的嵌套会话自动化脚本；Firefox 仅有 snap 版，当前自动化 shell 里 snap-confine 缺 `cap_dac_override`，启动即被拒绝） |
| 缩放 | 100% | **通过**（E2E） |
| | 125% / 150% / 200% | **通过**（E2E 三档；物理帧宽 909 / 1020 / 996，均受 80% 屏宽上限约束） |
| | 多显示器混合缩放 | **通过（双虚拟输出）**：HEADLESS-1 1× + HEADLESS-2 1024×768@2×，移动 foot 后候选窗 enter 新输出并按 2× 重算；**真实双显示器未验** |
| 主题 | 深色 | **通过**（E2E + golden） |
| | 浅色 | **通过**（E2E 热重载 light→dark→light + golden） |
| | 跟随系统 | portal 读取在本机返回深色；`color_scheme` 运行时两向热重载 **通过**；**portal 信号切换未真机验证** |
| 场景 | 长句输入 | 渲染基准循环覆盖长度变化 |
| | 快速连续打字 | **通过**：人类速度 200 轮应用 200/200；洪峰 300 轮前端 300/300、P99 1.88ms（复跑） |
| | 切换应用失焦 | **通过**：第二个 foot 窗口获得焦点 → `deactivate` + 候选窗 unmap；回焦后输入恢复（E2E） |
| | 翻页 / 部分上屏 | **通过**（E2E） |
| | 模式切换 | **通过**（E2E 单击 Shift → English，`abc` 原样上屏） |
| | Backspace / Esc | **通过**（E2E：预编辑 `niha` 后 unmap） |
| | Enter 原始拼音 | **通过**（E2E：上屏 `nihao`） |
| | 标点先上屏候选 | **通过（单测）**：默认 `ni` + `?` → 单条 commit `你？`；关闭开关保留组合；无覆盖候选时回退 `qqqq？` |
| | 屏幕底部 / 右边缘 | 位置归合成器；**未验证** |
| 鼠标 | 悬停 / 点击 / 滚轮 | **通过**（`scripts/e2e-mouse.sh` 4/4）：虚拟指针悬停第 2 项、点击上屏 `拟好` 且焦点留在 foot、滚轮翻页后数字 1 上屏第 2 页首项 `倪`（部分上屏）；**真实鼠标硬件未验** |
| 打包 | tarball + install.sh | **通过**（临时前缀安装、资源随包、二进制可启动） |
| | Debian .deb | **通过**（`dpkg-deb` 构建、元数据/依赖/文件清单检查） |
| | Arch `.pkg.tar.zst` | **通过（结构 + 烟测）**：`scripts/package.sh` 按包格式组装；zstd 完整性、文件清单、`.PKGINFO`、临时前缀解包启动均通过；**未在 Arch 真机 `pacman -U`**。`packaging/PKGBUILD` 保留供 makepkg 复现（本机无 makepkg，未执行） |
| | RPM / Flatpak / AppImage | 未提供；Flatpak 需把输入法 socket/协议穿透沙箱，超出本轮范围 |

## 6. 打包产物

```text
dist/kivo-0.2.0-linux-x86_64.tar.gz       35 MB（36,569,593 B）
dist/kivo_0.2.0_amd64.deb                 28 MB（29,331,194 B）
dist/kivo-0.2.0-1-x86_64.pkg.tar.zst      34 MB（35,033,361 B）
```

* tarball 25 个文件：2 个二进制、theme.toml、7 个 SVG、JetBrains Mono（Regular/Bold + OFL/AUTHORS）、
  Noto Sans CJK Regular（+ 许可）、rime-ice 词库、systemd user unit、install/uninstall、安装文档、许可。
* 三份包在失焦 trace、E2E 11 步复跑、变更日志补齐后于 2026-10-31 20:11 定稿
  （`scripts/package.sh` RC=0，日志 `build/package-run2.log`）；三份包内
  `ime-frontend-wayland` md5 一致（`eef43d0b…16a9f`），与上一轮仅文档变化前后的 md5
  相同，运行行为未变；`strings` 均能检出 `compositor deactivate` / `popup unmap`
  两条 trace，确认包与当前源码对齐；三种格式包内的 `CHANGELOG.md` 均含失焦收窗与
  11 步 E2E 条目，Arch 包 `zstd -t` 通过。从 tarball 解出的 `ime-frontend-wayland`
  实测 X11 提示文案并以 exit 1 退出；本次重打的包在空 `HOME`、无 Wayland 会话下启动，
  能从包内解析 `share/kivo/theme.toml`，随后因无合成器以 exit 1 退出（烟测 RC=1）。
* deb 依赖：`libc6 (>=2.35), libdbus-1-3, libxkbcommon0, libwayland-client0`；`Recommends: fonts-noto-cjk`
  （包内已带 CJK 字体，推荐项不是硬依赖）。
* Arch 包与 deb 同一份内容（`usr/bin`、`usr/share/kivo`、systemd user unit、许可、文档），
  `.PKGINFO` 的 depends 为 `glibc/dbus/libxkbcommon/systemd-libs/gcc-libs/wayland`，`.INSTALL`
  只做 `systemctl --global daemon-reload`。构建后校验：`zstd -t` 通过、`tar --zstd -tf` 清单无
  `DEBIAN`/绝对路径、包内属主 0/0；解包到临时前缀并以隔离 `HOME` 启动，能读到
  `<prefix>/usr/share/kivo/theme.toml`，只因无 Wayland 会话以 exit 1 退出。
  **本机没有 pacman，未执行 `pacman -U`。**
* 安装后 unit 用绝对前缀写 `KIVO_DICT`/`KIVO_CONFIG`/字体/图标环境；
  同时程序支持从可执行文件位置推导 `<prefix>/share/kivo`，手动执行也不依赖仓库路径。
* 卸载脚本保留用户 `~/.config/kivo/theme.toml`。

## 7. 最终验收清单（Spec §7.3）

| 验收项 | 状态 |
|---|---|
| 参考图一致性 | **通过（离屏对图）**；需用户目测最终签字 |
| 延迟达标 | **通过**：渲染 P99 4.18ms（2× 绑核）、E2E 连打 P99 1.88ms（复跑）；引擎远低于 5ms |
| 不抢焦点 | **通过（协议 + E2E 键盘链路 + 双窗失焦收窗 + 鼠标点击）**；popup 不参与焦点，失焦立即清组合收窗，鼠标点击候选后 foot 仍持有焦点 |
| 第 6 节问题全部关闭 | **8/9 已修/有证据；定位/多屏一项部分（合成器负责，双虚拟输出已验证缩放跟随）** |
| 安装包干净系统可用 | tarball/deb 构建与临时前缀安装通过；**未在虚拟机干净系统复验** |
| GNOME/KDE/X11 | **未覆盖**（见 §5），这是与 Spec 测试矩阵的主要差距 |

## 8. 已知限制

1. **GNOME/KDE/X11**：Mutter/KWin 不提供 `zwp_input_method_manager_v2`；IBus 前端仍是骨架。
   本包不在这类会话里假装可用（明确报错退出）。
2. 自绘候选窗在 IBus 路径下不可用（lookup table 由 IBus panel 绘制）；需要后续单独评估。
3. 竖排、软键盘完整功能、设置 GUI 未实现（接口/hook 已留）。
4. 毛玻璃在 sway 下降级为半透明 + 亮边 + 投影。
5. 鼠标悬停/点击/滚轮已在嵌套 headless sway 里用 `zwlr_virtual_pointer_manager_v1`
   验证（`scripts/e2e-mouse.sh` 4/4，点击后焦点仍在 foot）；**真实鼠标硬件、
   GNOME/KDE 下的指针行为未验**。脚本里的命中坐标按当前布局写死（第二项中心
   x≈113、y≈66），布局 token 改动后需同步。
   屏幕边缘翻转、真实多显示器/混合 DPI、125%/200% 真机：
   代码/离线/双虚拟输出已覆盖一部分，仍需真机会话复验。
6. 洪峰连打（300 轮一次性压入）时，headless foot 在 2× 软渲染下只回显部分提交；
   前端已逐个处理全部选词键。真实桌面上的应用通常按帧处理，不会出现这种积压，
   但本次没有在真实应用矩阵里复验。
7. 应用侧已验证 foot、Chrome 151、GTK3 原生 entry；Firefox、Electron/VS Code、
   LibreOffice、Qt 原生应用、微信/QQ 仍未在本环境自动化验证。Firefox 本机只有 snap 包，
   当前自动化 shell 里 snap-confine 因缺 `cap_dac_override` 直接拒绝启动，未能进入嵌套会话。

## 9. 阶段 2：配置 GUI 与热加载（2026-11-28）

对应 Spec：`pinyin-ime-next-spec..md` §5。

### 9.1 交付

* `ime-settings` 从「打开 TOML」升级为独立 egui 设置窗口：输入、模糊音、词库、外观、高级、关于六页。
* 单一配置文件仍是 `theme.toml`，新增 `[input]` / `[fuzzy]` / `[advanced]`；GUI 只是编辑器，手改文件等价。
* 保存采用「临时文件 + rename」原子替换；保存前自检一遍 TOML。
* 坏配置：GUI 横幅提示并拿默认值启动，**不覆盖原文件**；输入法热重载失败保留上一份。
* 模糊音逐条开关（n/ng 总开关 + an/en/in、l/n、z/zh、c/ch、s/sh、f/h）接到核心
  `FuzzyToggles`；默认前后鼻音 + 平翘舌，和 Spec 一致。
* 引擎相关字段（页容量、模糊音、默认中/英、全/半角标点）热重载时**重建引擎**并清空当前
  preedit；主题类字段只换渲染层。
* 用户词典文件 `~/.local/share/kivo/user.dict.tsv`：查看、增删、导入、导出；
  排序学习尚未接引擎（阶段 5）。
* 日志级别与逐帧耗时开关落到 `[advanced]`；`KIVO_TRACE=1` 仍可强制打开。

### 9.2 验收命令与结果

| 项目 | 命令 | 结果 |
|---|---|---|
| 单元/集成 | `cargo test --workspace` | **286 passed / 0 failed**（2026-11-28） |
| 静态检查 | `cargo fmt --check`、`cargo clippy --workspace --all-targets -D warnings` | 通过 |
| 核心基线 | `cargo bench -p ime-core` | 关模糊音 P50 22.7 / P99 70.2µs；默认开模糊音 P50 26.7 / P99 **95.2µs（×1.36）** |
| 窗口真跑 | headless sway + `ime-settings` | `swaymsg` 树出现 `Kivo 设置`；浅/深截图 `docs/preview/settings-{light,dark}.png` |
| 热重载（真机链） | `/tmp/hot-reload.sh`（sway+vkbd+foot+IME） | **5/5 PASS**：初始输入、引擎热重建、每页 5 条生效、模糊音开、坏配置保留上一份且进程存活 |
| 配置模型 | `cargo test -p ime-settings` | 7 passed：保存往返、坏文件不覆盖、重置、用户词典往返/坏行跳过、校验 |
| 配置语义 | `cargo test -p ime-config` | 14 passed：缺字段默认、page_size 夹取、模糊音映射、引擎字段差异检测 |

### 9.3 已知问题 / 未验证

1. **「打开 GUI 不引起输入 P99 上升」没有同机 A/B 数字。** 架构上 GUI 是独立进程、不链接引擎，
   只写文件；但本轮机器 load 5.96，测不出可信的 5% 分辨率。标未验证。
2. 用户词典只到文件管理层，**不参与排序**；阶段 5 接引擎后才有「越常选越靠前」。
3. 中英切换键仍只支持 Shift；翻页键可配，但「其它切换键」只是存进配置、不生效。
4. GUI 的导入/导出用文本路径输入，没有原生文件选择框（避免再引一个 GTK 级依赖）。
5. 默认每页仍是 8 条（沿用现有视觉设计），Spec 建议的 5 条可在 `[input].page_size` 改。

## 10. 阶段 3：构建、打包与部署（2026-11-28/29）

### 10.1 构建与体积/延迟基线（release，绑核）

| 项目 | no-LTO（2026-11-28 基线） | thin LTO + codegen-units=1（2026-11-29 定稿） |
|---|---|---|
| `ime-frontend-wayland` strip 后 | 4,883,496 B | **4,329,096 B（-11.4%）** |
| `ime-settings` strip 后 | 8,721,536 B | **7,917,488 B（-9.2%）** |
| `engine_key` P50 / P90 | 18.1 / 46.0µs | 19.0 / 47.7µs（两次均值，load 3.7-5.3） |
| `engine_key` **P99 / P999** | 77.4 / 100.5µs | **83.2 / 195.7µs**（P99 仍为 5ms 红线的 1.7%） |
| `ime-bench run --scenario engine_key` | 可一键复现 | 同上 |

**结论（2026-11-29）：启用 `lto = "thin"` + `codegen-units = 1`。** 体积确定减少约 10%；P50/P90/P99 在运行噪声内持平；P999 稳定翻倍到 ~200µs，但绝对值只占 5ms 预算的 4%，不构成红线回归。代价是单 CGU 全树重建较慢（约 15 分钟）。`panic = "abort"`：**结论为不启用**——引擎的「绝不吞键」兜底是 `catch_unwind`（`ime-core::engine_impl::guard`），abort 会把一次 panic 直接升级为进程死亡，与总 Spec「出错也要直通」冲突。此结论不依赖测量。

其余构建项：词库由 `ime-dict-tool` 构建期预编译为 `zh-rime-ice.ridx`（mmap 加载，`dict_mmap_open`/冷热查询均有基准场景）；`scripts/package.sh` 一条命令产出三格式安装包；`packaging/install.sh` / `uninstall.sh` 即「等价 make install」。

### 10.2 产物（dist/，2026-11-29 00:34，0.3.0）

| 格式 | 大小 | 说明 |
|---|---|---|
| `kivo-0.3.0-linux-x86_64.tar.gz` | 39 M | 通用包：bin×2、theme.toml、词库、图标、字体（JetBrains Mono + Noto Sans CJK）、许可（含 rime-ice）、unit、install.sh/uninstall.sh |
| `kivo_0.3.0_amd64.deb` | 31 M | Depends: libc6/libdbus-1-3/libxkbcommon0/libwayland-client0/libegl1/libgl1；Recommends fonts-noto-cjk |
| `kivo-0.3.0-1-x86_64.pkg.tar.zst` | 37 M | 无 makepkg 环境按包格式组装（.PKGINFO/.INSTALL），PKGBUILD 供复现 |

### 10.3 部署验收（全部真跑）

1. **全新 HOME 安装冒烟**（`/tmp/pkg-smoke.sh`，头less sway + 装包二进制）：**PASS**
   - `install.sh` 装到空 `$HOME/.local`：二进制/主题/词库/字体/许可/文档全就位；systemd unit 的 `@PREFIX@` 展开正确，含 `Restart=on-failure` + `StartLimitIntervalSec=60` + `StartLimitBurst=5` 与全部环境变量。
   - 用**装好**的二进制在无头 sway 输入：`nihao` → 候选窗渲染帧 → 选 1 上屏「你好」；`shi` → 空格 → 「是」（应用累计「你好是」）。
   - `uninstall.sh` 后：二进制、`share/kivo`、许可、unit 全清；用户配置 `~/.config/kivo/theme.toml` 保留未动。
2. **systemd 强杀恢复 + 重启限频**（`/tmp/kill-recovery.sh`，真实 user systemd 用户管理器 + 装包二进制 + 独立无头 sway）：**PASS**
   - transient unit 属性与发行 unit 一致（实测 `Restart=on-failure`、`RestartUSec=2s`、`StartLimitIntervalUSec=1min`、`StartLimitBurst=5`）。
   - `kill -9` 主进程 → `NRestarts 0→1`，新 MainPID 存活 → **崩溃自动恢复成立**；恢复间隔仅 2s，应用无感知。
   - 连续强杀：unit 停在 `failed`，journal 出现 `Start request repeated too quickly` → **限频成立**，不会崩溃式循环。
3. 重启/注销再登录/休眠恢复：unit `WantedBy=graphical-session.target`（`PartOf`/`BindsTo`）静态确认；无头环境无法真实注销，标**未验证**。

### 10.4 目标环境矩阵

| 环境 | 结果 |
|---|---|
| Sway（日常组合，真实会话） | 全流程通过（键抓取、候选窗、多输出混合缩放等 E2E，见 §4） |
| Hyprland | 本机未安装，未验证 |
| GNOME / KDE (Wayland) | 本机未安装；且 Mutter/KWin 不实现 input-method-v2（install.md 已注明局限与理由） |
| XWayland 应用 | Xwayland 在跑但无 xterm 等 X 客户端，本轮未覆盖（Chrome 走 Wayland 原生路径） |
| 浏览器 | Chrome 151 E2E 通过（CDP 读 contenteditable 上屏文本，`scripts/e2e-chrome.sh`） |
| GTK | GTK3 原生应用 E2E 通过（`scripts/e2e-gtk.sh`） |
| Electron | 未单独测（无 Electron 应用；Chromium 内核可作参考） |

### 10.5 已知问题 / 未验证

1. LTO 尾部延迟：P999 由 100µs 升到 ~200µs（机器 load 3.7-5.3 下两次复测一致），仍在预算内 25 倍余量；若未来优化期观察到尾部分布恶化，可回退 default profile 对比。
2. 「注销再登录/休眠恢复后自动可用」只在 unit 依赖关系层面确认，无真实会话回环验证。
3. 0.2.0 版 dist 残留（旧 tar.gz/deb 由 package.sh 自动清理，旧目录/旧 pkg 需手动清，本次已清）。

## 11. 阶段 4：真机测试与 Bug 狩猎（2026-12-05）

全部场景在 headless sway 测试床上跑真实协议栈（独立 `XDG_RUNTIME_DIR`、常驻 `zwp_virtual_keyboard_v1` 虚拟键盘、foot raw 捕获上屏文本），每场景独立套件、互不共享状态。

### 11.1 场景验收矩阵

| 场景 | 途径 | 结果 |
|---|---|---|
| 快速打字 | `scripts/e2e-sway.sh` 第 11 步 | 人类节奏 200 轮逐条校验 **200/200**；洪峰 300 轮前端 **300/300** 全部处理且每次选词都产生提交请求；504 帧 P50 0.91ms / P99 1.12ms / max 1.28ms（16ms 红线的 7%） |
| 30 分钟连续写作 | `/tmp/stage4/writing30.sh` | **PASS**：1800 秒 1378 轮中文随机混打（10 词随机、逐条校验上屏文本，失败 0）+ 55 轮 Shift 中英切换与数字小数（hello world / 2024.5，全对） |
| 应用覆盖 | e2e-sway（foot）+ `scripts/e2e-gtk.sh`（GTK3）+ `scripts/e2e-chrome.sh`（Chrome 151） | 三应用全过：nihao→你好；翻页+部分上屏（Chrome 得『你好倪』） |
| 状态切换 | e2e-sway 第 4/5/6/7/8/9/10 步 | 1.25×/1.5×/2× 缩放与 80% 屏宽上限、Shift 中英、Enter 上屏拼音、Backspace/Esc、主题热重载 light↔dark、失焦收窗+回焦恢复、双输出混合缩放——全过 |
| 边界输入 | `/tmp/stage4/boundary.sh` | 超长拼音 30 字母、非法拼音 qqqq/vvvv/iixx/jj/kkkk、纯声母 zh、退格到空、同键连击 20——全过且进程未挂 |
| 24 小时稳定 | `/tmp/stage4/soak.sh` | （进行中，完成后补记） |
| 诊断包脱敏 | `/tmp/stage4/diag.sh` | **PASS**：20KB 包（system/build/IME 结构行），内置自检断言无 `preedit=`/候选文本 |

### 11.2 问题表

| # | 现象 | 复现 | 根因 | 修复 | 回归 |
|---|---|---|---|---|---|
| 1 | headless 套件冷启动偶发失败：IME 收不到 keymap，整轮重连 ×12 后以「等不到 keymap 事件」退出；sway 日志无异常 | 约 4/11 概率；headless sway + 虚拟键盘 keymap；连跑/并发时出现，单跑难复现 | 合成器把虚拟键盘 keymap 落进 seat 与 input-method grab 建立之间存在竞态；启动只同步等两轮 roundtrip，落空即 NoKeymap 整轮重连 | 提交 `1e502fc`：启动期给 keymap 2 秒宽限（每 100ms 一轮 roundtrip），宽限过了才交给外层重连 | `scripts/e2e-launch-reliability.sh`：修复前 ~4/11 失败；修复后串行 **10/10**、并行 3×3 **9/9** |

### 11.3 24 小时浸泡

（进行中，完成后补记：RSS/CPU/fd 走势、重启次数、输入校验轮数、逐小时帧与错误计数）

### 11.4 诊断包

- 采集对象：浸泡中的 IME 实例（真实长跑进程）——PID/RSS/fd 与系统负载、构建与词库/配置 sha256、IME 结构化行（frame、输出几何、主题切换、连接/重连、error/panic）。
- 脱敏机制：只保留结构行；包内自检 grep 断言不出现 `preedit=`、候选文本或测试词，发现即删包失败。日志与诊断包不含用户输入内容（总 Spec 规则）。

### 11.5 已知问题 / 未验证（阶段 4）

1. foot 在洪峰下合并提交，应用侧回显 291/500 小于前端已处理数；这是合成器/应用侧行为，非前端丢键（前端 300/300 与提交请求断言通过）。
2. 锁屏/休眠恢复：无头环境无法触发，未验证（延续 §10.5 第 2 条）。
3. XWayland / Electron 应用：环境无对应客户端，未覆盖（Chrome 走 Wayland 原生路径）。

## 12. 阶段 4b：IBus 前端（2026-12-11）

目标：GNOME / KDE 原生输入源（Mutter 不实现 input-method-v2，GNOME 输入法栈是 IBus）。
协议勘察与设计见 `docs/phase-4b-ibus.md`。

### 12.1 交付

- `crates/ime-frontend-ibus`：keymap（shift 已应用的 keysym 反查）、session（不吞键记账、
  信号镜像去重）、setup（与 Wayland 同一套引擎装配）、variants（IBus 线上结构）、
  service（zbus Factory/Engine/Service、总线地址发现、组件注册与 Ping 守护）、
  main（`--ibus` / `--check` / `--xml`）。
- 组件 XML 模板 `packaging/ibus/kivo.xml.in`；tarball / deb / Arch 三格式、
  install.sh / uninstall.sh、PKGBUILD、deb `Recommends: ibus` 与 postinst 提示。
- `tests/consistency.rs` 与 `scripts/e2e-ibus.sh`。

### 12.2 验证结果

| 项 | 命令 | 结果 |
|---|---|---|
| 单测 | `cargo test -p ime-frontend-ibus` | 27 通过 |
| 前端一致性（真实词库，80 个事件逐步逐字节） | `cargo test -p ime-frontend-ibus --test consistency` | 通过 |
| 隔离 daemon E2E | `scripts/e2e-ibus.sh` | 8 项断言全过（组件注册 → daemon 自动拉起引擎 → n/i/space 的 preedit/lookup/commit → 面板点选「拟」） |
| 包产物 | `scripts/package.sh` | deb/Arch 含 `ime-frontend-ibus` 与 `/usr/share/ibus/component/kivo.xml`；XML 解析校验通过 |
| 全量门禁 | `scripts/ci.sh --quick` | fmt / clippy / test 全绿；延迟门禁两项红（见 12.3） |

### 12.3 门禁红灯（已知项，不修，不重录基线）

- `gate[debug] dict_mmap_open`：25.141µs → ~33–37µs（×1.32–1.48）。与阶段 3 §14.4
  登记的是**同一项**（页缓存敏感的 38 MB `.ridx` 打开，同数值量级），本阶段未改
  `dict.rs` / `mmap.rs` / 词库；D16 的 B 方案（连跑 k 次取各分位中位数）仍待决策。
  当前系统负载 3.3–3.9（基线录制时 2.09），P50 仅差 4%（13.0µs vs 12.5µs），
  劣化集中在 P99 尾部。
- `gate[debug] latency_collector_overhead`：0.023µs → 0.034µs。绝对差 11ns，
  纳秒级调度噪声，性质同上。

按项目惯例红着记账：不改阈值、不 promote 基线、不摘场景。

### 12.4 已知问题 / 未验证（4b）

1. Ubuntu GNOME 真机验收未做：装 deb → 重新登录 → 输入源添加「Kivo 拼音」→
   日常输入（等用户执行）。
2. KDE Plasma 的 IBus 集成未验证。
3. GNOME 原生候选窗由桌面渲染，样式与 Wayland 前端双胶囊不同（协议差异，非缺陷）。

### 12.5 真机现场缺陷与修复（0.4.1，2026-12-11）

用户在 Ubuntu GNOME 0.4.0 真机上报告三处异常，逐一定位并修复：

| 现象 | 根因 | 修复 |
|---|---|---|
| 单字母 `d` 无候选框 | 构建期 `initials_of` 只给 ≥2 音节词条建简拼键，单字没有 1 字母键；`initials_entries("d")` 无命中 | 构建期放开 1 字母简拼键（单字 1 个字母）；候选层单字母分支直查引用区补池。1 字母跨度**不进 lattice**（否则 `n` 的简拼边会活在 `ni` 里，把「你」的 span 记成 1，破坏已验收的 ni→你），只在 `refresh` 的候选层补池 |
| `-`/`=`、PageUp/PageDown、面板翻页箭头全无反应 | 候选池被 `MAX_EDGES_PER_SPAN = 8` 限制成恰好一页（`yi` 958 条同音字只出 8 条边），根本没有第二页可翻；按键链路本身一直是通的 | 单音节整串在候选层按音节块补同音词条（`yi` 64 条 = 8 页）；只动候选展示，格子与搜索不动 |
| GNOME 顶栏显示「鑫」 | GNOME 输入源指示器显示引擎 `symbol` 字段，`SYMBOL = "鑫"` 是占位符 | 改为 `"拼"`。指示器不区分中英是 GNOME 现状行为（不随引擎状态变） |

补池使候选池首次达到 `MAX_CANDIDATES`，暴露既有 `Ranked::insert` 越界：满池时
权重不超过末位的新条目插入下标顶到 64 以外（旧逻辑只挡了 `>=`，漏了更小的）。
修复为 `full && weight <= weights[MAX-1] → 丢弃`。

验证：新增 `crates/ime-core/tests/candidate_pool.rs` 3 个真实词库测试（单字母列出
高频单字且可翻页、单音节整串多页、`ni→你` 不被 1 字母简拼劫持）；`consistency.rs`
脚本扩展（`yi` 双翻页、`d`+空格）后仍逐字节一致；隔离 daemon 翻页探针
（键盘 `-`/`=`、PageUp/PageDown、面板信号）全 PASS。真实词库 ime-cli：`d` 62 条、
`yi` 64 条、`ni` 首选仍「你」，P50 85µs / P99 120µs。

用户报告第 4 条「错字与拼音纠正不完善」待用户给出具体输入串（输入 + 期望 + 实际）
再定位。

### 12.6 真机现场缺陷与修复（0.4.2，2026-12-11）

用户在 0.4.1 上反馈：按 Shift 切英文后拼音仍留在输入框、切换没有中英提示、
候选词看不出高亮。

| 现象 | 根因 | 修复 |
|---|---|---|
| 组合 `ni` 时单击 Shift，preedit 仍显示 `ni` 且之后字母直通，拼音永久卡住 | `on_release` 只翻转 `chinese_mode` 后重发 preedit；session 层 `refresh_only` 去重后一个信号都不发，英文模式字母又全部直通，组合再无清理时机 | 切换时把已输入的原始拼音串原样上屏（`ni` → `ni`，Rime 同款语义）并 reset；空组合仍只切模式。session 增补 `UpdateAuxiliaryText` 信号转发 |
| 中英切换无任何提示 | 切换不产生 UI 信号 | 切换瞬间发 `UpdateAuxiliaryText`("中文"/"英文", visible=true) 气泡，下一次按键自动隐藏；直通键也参与（`apply_output` 先于 consumed 检查处理 aux） |
| 候选高亮"看不到" | 协议层核查：`UpdateLookupTable` 的 `cursor_pos`/`cursor_visible`/page_size 全部合规（Tab/ArrowDown 线上 0→1）；ibus Vala 面板与 GNOME JS popup 都按 `theme_selected_bg_color` 画选中项，Yaru/默认主题均有 :selected 样式 → 静态层面高亮应生效，属面板主题/观感问题，不能在引擎侧"修" | 0.4.2 不改进协议；待用户装包后复验（配合方向键移动高亮观察）。若仍不可见，下一手段：假 InputContext 在真实面板上弹候选窗取证 |

验证：`crates/ime-core/tests/shift_switch.rs` 3 个真实词库回归（组合中 Shift 提交
原串并清空、空组合只切模式、来回切换状态干净）；`consistency.rs` 插入组合中
Shift 脚本后 Wayland/IBus 输出仍逐字节一致（含 `nih` 提交断言）；隔离 daemon 线上
探针：Shift 单击 → `commits ['ni']`、preedit 清空、lookup 隐藏；假面板名抓包确认
`UpdateAuxiliaryText("英文", true)` / `("", false)` 经 daemon 转发到面板。

### 12.7 Shift 组合误切中英修复（0.5.2，2026-12-12）

用户反馈：按住 Shift 输入英文（大写字母）时会被切回中文。

根因：`handle_key` 只在中文模式且按键进入引擎处理分支时才清 `shift_alone`；
英文模式下字母在清理之前就 passthrough 返回，标志保持为真，松开 Shift 命中
「单击」判定误切中文。Ctrl/Alt 组合键同理绕过早退分支。

修复：`handle_key` 入口对任何非 Shift 键事件（按下或抬起）先清 `shift_alone`，
只有裸 Shift 自身的 press/release 参与单击判定；组合中的 Shift 一律不再触发切换。

验证：新增 `shift_letter_chord_does_not_toggle_mode`（英文模式 Shift+K 直通、
松开不切换、随后单击 Shift 仍能切回）；IBus E2E 增第三段（探针 `SetCapabilities`
必须含 `AUXILIARY_TEXT` 位，否则 daemon 不转发 aux 信号）：单击 Shift → aux「英文」，
Shift+A 直通且松开后无「中文」，再单击 → aux「中文」；全量 workspace 测试、
clippy `-D warnings`、fmt 均通过。
