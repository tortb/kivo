# 安装与启用

## 1. 支持范围（先读这一节）

本版本有两个前端，按会话选用：

| 会话 | 前端 | 状态 |
|---|---|---|
| sway / Hyprland / niri / river 等 wlroots 系 | Wayland 自绘候选窗（`zwp_input_method_manager_v2`） | **支持**（主要验证环境：sway 1.11） |
| GNOME (Mutter) Wayland | IBus 引擎，候选由 GNOME 原生渲染 | **支持**（系统级安装；真机验收中） |
| KDE Plasma (KWin) Wayland | IBus 引擎 | 可用，未验证 |
| X11 | — | 本版本没有 X11 前端 |

IBus 前端（`ime-frontend-ibus`）随 deb / Arch / `install.sh --prefix /usr`
装到 `/usr/share/ibus/component/kivo.xml`，GNOME 设置里即可添加
「Kivo 拼音」。单击 Shift 切换中英。

## 2. 安装

### 2.1 通用 tarball

```sh
tar xzf kivo-0.5.2-linux-x86_64.tar.gz
cd kivo-0.5.2-linux-x86_64
./install.sh --enable            # 装到 ~/.local，并启用 systemd user unit
# 或：./install.sh --prefix /usr  # 系统级安装（需要 sudo，不自动启用）
```

卸载：`./uninstall.sh`（用户配置 `~/.config/kivo/theme.toml` 会保留）。

### 2.2 Debian / Ubuntu

```sh
sudo dpkg -i kivo_0.5.2_amd64.deb
sudo apt -f install              # 补依赖（libdbus-1-3 / libxkbcommon0 / wayland / libegl1 / libgl1）
```

从旧 RustIME 升级：首次启动（输入法前端或设置窗口）会自动把
`~/.config/rustime/theme.toml` 与 `~/.local/share/rustime/user.dict.tsv`
复制到对应的 Kivo 目录；已有 Kivo 文件不会被覆盖，旧文件保留。

装完后按会话二选一启用：

```sh
# sway/Hyprland 等支持 input-method-v2 的会话：
systemctl --user daemon-reload
systemctl --user enable --now kivo.service

# GNOME：不需要启用 unit（那是 Wayland 前端的），按 §3「GNOME（IBus 通道）」操作。
```

### 2.3 Arch

```sh
# 直接安装 scripts/package.sh 产出的包（内容与 tarball/deb 同一份）
sudo pacman -U kivo_0.5.2-1-x86_64.pkg.tar.zst

# 或用 PKGBUILD 自己构建
scripts/package.sh
cp dist/kivo-0.5.2-linux-x86_64.tar.gz packaging/
cd packaging && makepkg -si

systemctl --user daemon-reload
systemctl --user enable --now kivo.service
```

`.pkg.tar.zst` 由 `scripts/package.sh` 按 Arch 包格式直接组装（构建机没有 makepkg），
已完成 zstd 完整性、文件清单、`.PKGINFO` 与临时前缀启动校验；
**尚未在 Arch 真机执行 `pacman -U`**，遇到问题请优先改用上面的 `makepkg` 路径。

## 3. 启用

### sway

在 `~/.config/sway/config.d/kivo.conf`（或主配置）里：

```conf
exec ime-frontend-wayland --dict /usr/share/kivo/zh-rime-ice.ridx
```

`/usr` 安装时字体/图标/主题默认路径即可找到；装到 `~/.local` 时用
`install.sh --enable` 生成的 unit，或手动设置：

```sh
export KIVO_DICT=$HOME/.local/share/kivo/zh-rime-ice.ridx
export KIVO_CONFIG=$HOME/.local/share/kivo/theme.toml
export KIVO_ICONS=$HOME/.local/share/kivo/icons
export KIVO_CJK_FONTS=$HOME/.local/share/kivo/fonts/cjk
export KIVO_LATIN_FONTS=$HOME/.local/share/kivo/fonts/jetbrains
```

### Hyprland

`~/.config/hypr/hyprland.conf`：

```conf
exec-once = ime-frontend-wayland --dict /usr/share/kivo/zh-rime-ice.ridx
```

### systemd user unit

`packaging/systemd/kivo.service`（安装包会展开 `@PREFIX@`）。装好后：

```sh
systemctl --user daemon-reload
systemctl --user enable --now kivo.service
journalctl --user -u kivo -f
```

### 图形设置

```sh
ime-settings          # 独立进程；改完点「保存并应用」
```

设置窗口与输入主进程完全隔离：它只写 `theme.toml` 和用户词典文件，输入法靠
mtime 热重载（见 §4）。窗口本身用纯 Rust 的 egui，不依赖 GTK/Qt。

### GNOME（IBus 通道）

安装包（deb / Arch / `install.sh --prefix /usr`）会装好 IBus 组件
`/usr/share/ibus/component/kivo.xml`，**不需要**启用上面的 systemd unit
（那是 Wayland 前端的）。

1. 注销重新登录（或 `ibus restart`）：ibus-daemon 有组件缓存，必须让它重扫；
2. 「设置 → 键盘 → 输入源 → +」添加「Kivo 拼音」
   （`ibus list-engine | grep kivo` 可核对 daemon 是否看到组件）；
3. 单击 Shift 切中英。组合串与候选窗由 GNOME 原生渲染，外观与 Wayland
   前端的双胶囊不同——这是桌面渲染，不是缺陷。

用户级 tarball 安装（`~/.local`）不启用这条通道：libibus 只扫描系统组件目录。
需要时用 `sudo ./install.sh --prefix /usr`。

排障：

```sh
ime-frontend-ibus --check        # 词库与装配自检
ime-frontend-ibus --xml          # 组件 exec 取到的引擎片段
```

### KDE / X11

KDE Plasma 的 IBus 集成同样可用但未验证；X11 没有前端。

## 4. 配置

配置文件按以下顺序查找（第一个存在的生效）：

1. `$KIVO_CONFIG`
2. `$XDG_CONFIG_HOME/kivo/theme.toml`（默认 `~/.config/kivo/theme.toml`）
3. `/etc/kivo/theme.toml`
4. `/usr/share/kivo/theme.toml`
5. 开发树 `assets/themes/theme.toml`

**改完保存即热重载**（每秒最多检查一次 mtime），无需重启进程。

主要配置项：

```toml
[ui]
color_scheme = "auto"    # auto / dark / light；auto 读 xdg-desktop-portal
show_comment = false     # 候选词上方的拼音注释
show_committed = true    # 部分上屏后显示已上屏片段
direction = "horizontal" # horizontal；vertical 尚未实现（会警告并按横排）
opacity = 1.0            # 窗口底不透明度 0.2..1.0
# 组合中按标点：先把高亮候选上屏，再跟全角标点（Spec §3.1）。
# 关掉则只上屏标点、组合保留。改了需重启进程。
punctuation_commits_candidate = true

[dark.geometry]
preedit_h = 41.0
candidate_h = 41.0
bar_radius = 20.5        # 胶囊圆角；上限是条高的一半
items_per_page = 8       # 每页候选数（引擎页容量，改了需重启进程）

[dark.font]
preedit_px = 16.0
item_px = 14.5
cjk = ["Noto Sans CJK SC", "Source Han Sans SC", "sans-serif"]
latin = ["JetBrains Mono", "monospace"]

[dark.motion]
animations = true        # 低性能机器连续 3 帧 >16ms 会自动关闭
highlight_ms = 120
appear_ms = 100

[keys]
next_page = ["equal", "period", "PageDown", "Right"]
prev_page = ["minus", "comma", "PageUp", "Left"]
# select_second = "semicolon"   # 可选
# select_third = "'"            # 可选
toggle_mode = ["Shift"]          # 目前引擎只认 Shift

[input]
# page_size = 5                  # 1..=9；不写则用 [dark.geometry].items_per_page
default_mode = "chinese"         # chinese / english（下次启动生效）
punctuation = "fullwidth"        # fullwidth / halfwidth

[fuzzy]
n_ng = true                      # 前后鼻音总开关；关掉后下面三项才细分
an_ang = true
en_eng = true
in_ing = true
l_n = false
z_zh = true
c_ch = true
s_sh = true
f_h = false
penalty = 1.5

[advanced]
log_level = "info"               # error / warn / info / debug
perf_stats = false               # 等价于 KIVO_TRACE=1

[dark.colors]
# 全部颜色都是 #RRGGBB / #RRGGBBAA；深浅两套各自一段。
```

`input`、`fuzzy` 与 `advanced` 保存后**热重建引擎**（无需重启）；
`dark/light` 只换渲染层。坏配置回退上一份并在日志里说明。

### 用户词典

`ime-settings` 的「词库」页管理 `~/.local/share/kivo/user.dict.tsv`：

```text
词<TAB>拼音<TAB>权重
你好	ni hao	100
```

支持查看、增删、导入、导出；本阶段只做文件管理，排序学习在阶段 5 接入。

`theme.toml` 里同时有 `[dark]` 与 `[light]` 两段完整主题，可各自微调。

## 5. 验证

```sh
# 1) 进程是否连上合成器（没有报错并常驻）
journalctl --user -u kivo -f

# 2) 在 foot/终端里用虚拟键盘打一行
wtype nihao

# 3) 帧耗时（每帧一行，单位 µs）
KIVO_TRACE=1 ime-frontend-wayland --dict /usr/share/kivo/zh-rime-ice.ridx
# frame 1405×86 1234µs damage=... opacity=1.00

# 4) 配置热重载：改 theme.toml 的 color_scheme，保存后看日志
```

## 6. 排查

| 现象 | 先看 |
|---|---|
| 进程立即退出，提示没有 `zwp_input_method_manager_v2` | 当前会话是 GNOME/KDE，或合成器版本太老；换 sway/Hyprland |
| 进程立即退出，提示“当前会话只有 DISPLAY（X11）” | 当前是 X11 会话；本版本没有 X11/XIM 前端，换 Wayland 会话或等 IBus 前端 |
| 能输入中文但看不到候选窗 | 看日志里的 popup 创建；`ls -l /proc/<pid>/fd | grep /dev/shm` 应有已删除的共享内存池 |
| 候选窗文字是方块 | 随包字体路径不对：设 `KIVO_CJK_FONTS` 指向含 Noto Sans CJK 的目录 |
| 主题不跟随系统 | 会话里没有 xdg-desktop-portal；在 `[ui]` 里显式写 `color_scheme = "dark"` / `"light"` |
| 点击候选窗没有反应 | 合成器是否把指针事件送给 popup surface；用键盘数字选词可绕过 |
| 改了每页候选数不生效 | 引擎页容量在启动时固定，重启进程 |

## 7. 已知限制

- GNOME / KDE / X11 尚未接入（IBus 前端为骨架）。
- 竖排候选只留了配置接口，布局未实现。
- 毛玻璃依赖合成器能力；sway 不提供背景模糊，当前降级为半透明纯色 + 1px 亮边 + 投影。
- 软键盘按钮只触发 hook（`KIVO_KEYBOARD`），完整软键盘不在本次范围。
- 设置按钮启动 `ime-settings`；托盘图标尚未实现。
- 弹出位置由合成器按光标矩形决定；屏幕边缘翻转由合成器处理，客户端不越权摆放。
