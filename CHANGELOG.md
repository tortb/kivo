# Changelog

## [0.5.2] - 2026-12-12

- 修复：英文模式下按住 Shift 打大写字母，松开 Shift 会误切回中文。
  现在 Shift 按住期间只要按下或松开过任何其他键（含 Ctrl/Alt 组合），
  就按组合键处理；只有真正的单独单击 Shift 才切换中英。

## [0.5.1] - 2026-12-11

- 一次性迁移旧 RustIME 用户数据：首次启动（前端或设置进程）时，如果 Kivo
  的配置/用户词典还不存在而旧文件存在，自动把
  `~/.config/rustime/theme.toml` 与 `~/.local/share/rustime/user.dict.tsv`
  复制到对应 Kivo 目录；已有 Kivo 文件绝不覆盖，旧文件原样保留。
  显式指定 `KIVO_CONFIG` 时不做配置迁移。

## [0.5.0] - 2026-12-11

项目更名为 **Kivo**（`kivo`）：

- 包名、IBus 组件名（`org.freedesktop.IBus.Kivo`）、引擎名（`kivo`）、
  安装路径（`/usr/share/kivo`）、配置与数据目录（`~/.config/kivo`、
  `~/.local/share/kivo`）、环境变量（`KIVO_*`）与 systemd unit
  （`kivo.service`）全部随产品更名；旧 RustIME 的配置目录不自动迁移。
- deb 声明 `Conflicts/Replaces: rustime`，Arch 包 `provides/conflicts=rustime`，
  安装 Kivo 会替换旧的 RustIME 包。
- 0.4.2 的 Shift 切换与中英气泡修复包含在本版本中。

## [0.4.2] - 2026-12-11

现场反馈修复（真机 GNOME/IBus 0.4.1 上观察到）：

- 组合中单击 Shift 不再把拼音卡在输入框：切换时把已输入的原始拼音串原样
  上屏（`ni` → `ni`）并清空组合与候选，再进入英文模式（与 Rime 的
  "切换即上屏"一致，不吞键）。空组合时仍只切模式。
- 中英切换现在有明确提示：切换瞬间通过 IBus `UpdateAuxiliaryText` 在候选窗
  位置弹出「中文」/「英文」气泡，下一次按键自动消失；候选窗与输入框不再
  出现"切了英文但拼音还挂着"的歧义状态。
- 新增 `tests/shift_switch.rs` 真实词库回归：组合中 Shift 提交原串并清空、
  空组合只切模式、来回切换后组合状态干净。
- `tests/consistency.rs` 增加组合中 Shift 脚本，两前端逐字节比对继续保持。

## [0.4.1] - 2026-12-11

现场反馈修复（真机 GNOME/IBus 0.4.0 上观察到）：

- 单字母输入（`d`、`y`…）现在直接列出该首字母的高频单字：构建期为单字
  生成 1 字母简拼键，候选层按权重补池（不进 lattice，`ni→你` 等已验收路径
  逐字节不变）。
- 单音节整串（`yi`、`shi`…）候选不再止步于 8 条：候选层按音节块补同音词条，
  `-`/`=`、PageUp/PageDown 与面板翻页箭头现在真正有页可翻。
- 面板符号 `鑫` → `拼`（GNOME 顶栏输入源指示器显示的是引擎 symbol 字段）。
- 顺带修复候选池满后 `Ranked::insert` 在"新词条权重不超过末位"时越界写
  （旧池子从未满过，补池后首次暴露）。

## [0.4.0] - 2026-12-11

IBus 前端（`ime-frontend-ibus`，阶段 4b）：

- 新增 IBus 引擎：GNOME/KDE 里作为原生输入源出现（组件 XML + D-Bus
  Factory/Engine），候选由桌面渲染，单击 Shift 切中英；与 Wayland 前端共用
  同一个 `ime-core`，`tests/consistency.rs` 对同一按键序列逐字节比对两前端输出。
- 打包三格式新增 `ime-frontend-ibus` 与 `/usr/share/ibus/component/kivo.xml`；
  `install.sh --prefix /usr` 安装组件；deb 增加 `Recommends: ibus` 与安装提示。
- 新增 `scripts/e2e-ibus.sh`：隔离 ibus-daemon 的端到端（组件注册 → 引擎拉起 →
  按键 preedit/lookup/commit → 面板点选候选）。
- 文档：新增 `docs/phase-4b-ibus.md`；install.md 增加 GNOME（IBus 通道）章节。

## [0.3.0] - 2026-11-28

配置 GUI 与前端体验：

- 新增独立设置进程 `ime-settings`（egui，纯 Rust，不依赖 GTK/Qt）：输入、模糊音、词库、外观、高级、关于六页；保存即热重载。
- 配置新增 `[input]`（每页候选数 / 默认中英 / 全半角标点）、`[fuzzy]`（逐条开关 + 惩罚分）、`[advanced]`（日志级别 / 逐帧耗时）。
- 模糊音首次接进产品前端：前后鼻音与平翘舌默认开；支持按韵母对和声母对逐条关闭。核心 P99 70.2 → 95.2µs（×1.36），远低于 5ms。
- 引擎相关设置热重载时重建引擎并清空组合；主题类设置只换渲染层；坏配置保留上一份并继续输入。
- 用户词典 `user.dict.tsv`：查看、增删、导入、导出（排序学习在后续版本接入）。
- 修复缺 `[light]` 配置段时误用深色主题的 serde 默认问题。
- 修复前端启动竞态：合成器的 keymap 事件可能晚于 input-method grab 建立，此前同步等两轮 roundtrip 会偶发落空，按 NoKeymap 整轮重连直至退出；现启动期给 keymap 2 秒宽限（`scripts/e2e-launch-reliability.sh` 回归：修复前 ~4/11 失败，修复后串行 10/10 + 并行 9/9）。
- 设置窗口截图存档：`docs/preview/settings-{light,dark}.png`。
- systemd user 服务加崩溃重启限频（60 秒内最多 5 次）；发布 0.3.0 三格式安装包（tar.gz / deb / pkg.tar.zst）。

## [0.2.0] - 2026-10-31

候选窗重构（Spec：拼音输入法前端重构）：

- 新的双胶囊候选窗：输入条 + 候选条，按参考图（深蓝 / 粉紫）重绘；品牌图标、键盘、设置、箭头全部为可替换 SVG。
- 深色 / 浅色两套主题；`theme.toml` 集中管理颜色、尺寸、字体、动效；支持 `auto` 跟随
  xdg-desktop-portal 的 `color-scheme`，并在运行时切换。
- 选词交互：数字选词、空格/回车/Esc、`-`/`=`/`,`/`.`/PgUp/PgDn/方向键、Tab/上下移动高亮、
  鼠标悬停/点击/滚轮、部分上屏（`你好` + `ma`）、中英 Shift 切换。
- 组合中按标点：有候选时先把高亮候选与全角标点合成一条 commit 上屏（Spec §3.1），
  可用 `[ui].punctuation_commits_candidate = false` 恢复旧行为。
- 切换应用/失焦：收到 `zwp_input_method_v2.deactivate` 后清空组合并向应用提交空预编辑，
  候选窗淡出后 `unmap`；回焦后可继续输入（无头 sway 双窗口 E2E 验证）。
- 防闪烁：事件批末只画最新一帧；内容不变不提交；wl_shm 双缓冲 + damage；出现淡入 100ms、
  高亮滑移 120ms（可配置，连续慢帧自动关闭）；输入过程中不重播出现动画。
- HiDPI：`wp_fractional_scale_v1` + `wp_viewporter`，按合成器建议的倍率渲染物理像素。
- 配置热重载：每秒最多一次 mtime 检查；主题/字体/圆角/透明度/键位改完保存即生效。
- 随包字体：JetBrains Mono（拉丁）+ Noto Sans CJK（中文，思源同源字形），干净系统不依赖系统字体。
- 打包：通用 tarball + 安装/卸载脚本、Debian `.deb`、Arch `.pkg.tar.zst`（另附 PKGBUILD 供 makepkg 复现）。
- 测试：按键/翻页/部分上屏/索引换算单测、深浅主题像素基线回归、渲染 P50/P99 基准、
  sway 嵌套会话 11 步端到端脚本（含双窗口失焦收窗、双输出混合缩放、连打压测）、
  鼠标 4 步 E2E（`examples/vptr` 虚拟指针：悬停高亮、点击选词且焦点留在目标应用、滚轮翻页）；
  foot / Chrome 151 / GTK3 原生应用真跑通过。
- X11 会话启动时明确提示“本版本没有 X11/XIM 前端”，以非 0 退出，不再只给一条
  含糊的 Wayland 连接错误。

## [0.1.0] - 2026-10-17

- 引擎、词库、Wayland input-method-v2 前端、离线候选窗渲染的基础版本。

