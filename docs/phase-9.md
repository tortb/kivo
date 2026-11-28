# 阶段 9：候选窗前端重构（勘察 / 选型 / 落地）

> 对应 Spec：`pinyin-ime-ui-spec..md`（双胶囊候选窗 + 深浅主题 + 交互/性能 + 打包）。
> 本文先给出**动手前的现状与选型**（§1–§4），再记录落地与验收（§5 起）。
> 约束：不改词库与解码算法；不换协议层；不引入 GTK/Qt/iced 等完整 GUI 框架。

## 1. 现状勘察（动手前）

### 1.1 进程与分层

```text
按键（keyboard grab）
  → ime-frontend-wayland::state::ImState（协议状态机）
  → ime-core::PinyinEngine（词库/解码，本次不改）
  → Request::{SetPreedit, CommitString, Commit} → input-method-v2
  → 候选页留在 ImState::candidates()（协议不传候选）
  → Frontend::redraw() / paint()
  → ime-ui（布局 + 绘制）→ tiny-skia Pixmap → wl_shm → popup surface
```

* 候选窗 surface 由 `zwp_input_method_manager_v2` 的
  `get_input_popup_surface` 创建；位置由合成器按 `text_input_rectangle` 决定。
* 状态机与引擎同进程直调，没有 IPC；一次按键只走一遍 `process_key`。
* `ime-core` 不依赖任何显示/协议/GUI crate（CI 有架构守卫）。

### 1.2 旧渲染层的问题清单

| 现象 | 根因 |
|---|---|
| 候选窗“又大又丑” | 旧 `layout`/`Style` 只有一条大圆角矩形，尺寸按固定值估，没有按参考图量 |
| 只有一个主题 | `Style::DARK` 写死，没有主题 token 文件 |
| 候选/高亮不同步 | 高亮在渲染层另存一份 `LayoutRequest.selected`，引擎也有 `selected`（D28 才归并） |
| 数字选词在第二页后错项 | 页内索引与全局索引曾有混用；现已由引擎单测钉住 |
| 快速输入闪烁/残影 | 旧实现每个按键同步重绘；没有“批末只画最新状态” |
| 切换应用不收起 | popup 只在 `activate` 时建/收，失焦路径没有统一 unmap |
| 中英状态不同步 | 引擎没有 `mode()` 查询，UI 只能猜 |
| 首帧卡顿 | 字体/字形/阴影冷启动发生在第一次按键 |
| 分数缩放糊 | 只有 1× 路径，没有 `wp_fractional_scale_v1` + `wp_viewporter` |
| 主题不能改 | 没有 `theme.toml`，也没有热重载 |

### 1.3 与引擎的接缝（本次只加了两个只读接口）

* `ImeEngine::mode() -> InputMode`：候选窗画「中 / 英」。默认实现返回中文，不破坏现有实现。
* `ImState::committed()`：部分上屏后把“已上屏片段”交给输入条。
* 方向键/数字/翻页键的语义调整在 `engine_impl` 的**按键分派层**，不涉及词库、模糊音、解码/打分。

## 2. 渲染方案选型

| 方案 | 首帧/内存 | 子 surface 适配 | 文字 | 结论 |
|---|---|---|---|---|
| **tiny-skia + cosmic-text** | 单一 CPU 光栅库，无 GPU 上下文；依赖已在仓库 | 直接产出预乘 RGBA `Pixmap`，可原样送 `wl_shm` | cosmic-text 自带 shaping/fallback/位图缓存，中日韩可用 | **选它** |
| vello + parley | GPU 管线，需要 wgpu 设备/交换链；内存与启动更重 | popup 子 surface 与 GPU 交换链的绑定复杂 | parley 更强，但本项目用不到复杂排版 | 否决（收益不抵复杂度） |
| Cairo + Pango | 系统依赖多、绑定层 unsafe；打包面变大 | 可写 shm，但要额外处理像素格式 | 成熟 | 否决（新增 C 依赖） |
| 完整 GUI 框架（GTK/Qt/iced） | 启动/内存/事件循环都更重，且会抢焦点模型 | 不适用 | 现成 | Spec 明令避免 |

实测（release，scale=2，8 候选、preedit 长度循环）：

```text
冷启动首帧 21827µs；P50 3792µs  P90 4087µs  P99 4506µs  P99.9 8583µs
```

结论：P99 4.5ms 在 8ms 目标内；冷启动 21.8ms 通过**启动时 `Renderer::prewarm`**
挪出热路径（预热后首帧约 1ms 量级）。

## 3. 改造方案（落地前计划）

1. `ime-ui` 拆成四层：`theme`（token）→ `layout`（纯几何 + 命中）→ `render`（绘制）→ `text/icons/svg`（资源）。
2. `ime-ui::Snapshot` 作为唯一输入：`{preedit, committed, caret, mode, page, show_comment, hovered}`；
   **引擎排序原样展示**，前端不重排。
3. 主题：`theme.toml` 两段（`[dark]`/`[light]`）+ `[ui]`；颜色/尺寸/字体/动效/投影全部是 token。
4. 前端：事件批末只画最新一帧；相同像素不提交；`wl_shm` 双缓冲 + damage；出现/高亮动效由定时器驱动。
5. 缩放：`wp_fractional_scale_v1` 给建议倍率，`wp_viewporter` 把物理缓冲缩回逻辑尺寸。
6. 交互：候选/翻页/语言/键盘/设置按钮全部做命中测试；鼠标点击合成语义按键，不碰键盘焦点。
7. 配置：XDG 路径 + `RUSTIME_CONFIG`；portal `color-scheme` 订阅；mtime 轮询热重载。
8. 打包：tarball + Arch PKGBUILD + Debian `.deb`；字体/图标/SVG/词库/许可全部随包。

## 4. 交付文件

| 文件 | 职责 |
|---|---|
| `crates/ime-ui/src/theme.rs` | 主题 token、`theme.toml` schema、深浅两套实测色值 |
| `crates/ime-ui/src/layout.rs` | 纯几何（物理像素）、宽度自适应/减项、命中测试 |
| `crates/ime-ui/src/render.rs` | 双胶囊、渐变高亮、投影、图标、动效帧 |
| `crates/ime-ui/src/text.rs` | cosmic-text 排版/字形缓存、预乘混色、blit |
| `crates/ime-ui/src/svg.rs` / `icons.rs` | SVG 解析、随主题着色、自定义图标覆盖 |
| `crates/ime-preview/` | 离线预览：mock 数据出 PNG、`--bench` P50/P99 |
| `crates/ime-config/` | TOML 读写、portal 配色订阅、热重载 watcher、键位 |
| `crates/ime-frontend-wayland/` | 接线：批末绘制、双缓冲、缩放、指针、动效、配置热重载 |
| `assets/themes/theme.toml` | 随包默认主题（深/浅 + UI + 键位） |
| `assets/icons/*.svg` | 品牌（深/浅）、箭头、键盘、设置 |
| `assets/fonts/` | JetBrains Mono（拉丁）+ Noto Sans CJK（中文）+ 两份 OFL |
| `packaging/` / `scripts/package.sh` | systemd unit、安装/卸载、PKGBUILD、deb、Arch `.pkg.tar.zst`、许可证 |
| `docs/preview/*.png` | 深/浅主题、翻页、部分上屏、长拼音等截图 |
| `docs/install.md` / `docs/test-report.md` | 安装启用与验收数据 |

## 5. 落地结果

### 5.1 视觉

* 双胶囊：输入条 41px / 候选条 41px / 间距 4px；圆角 token 默认 20.5（= 高/2），
  左缩进 6px；品牌标记 26px；语言胶囊 26px；条目高 30px、内边距 11px。
* 深色：底 `#1E263C C7` / 候选条 `#1A2133 CC`，高亮 `#2B4FC8 → #3B63E0`；
  浅色：底 `#FFFFFF B8` / 候选条 `#FFFCFF B0`，高亮 `#F0648F → #F47AA0`。
* 投影为预模糊九宫格缓存（blur 12 逻辑 px、dy 4）。
* 品牌/箭头/键盘/齿轮全部是 SVG，在 `assets/icons/` 可替换（`RUSTIME_ICONS` 覆盖）。
* 预览程序输出到 `docs/preview/`；与参考图并排的对比图：
  `compare-dark.png` / `compare-light.png`。

### 5.2 交互

| 行为 | 实现位置 | 验证 |
|---|---|---|
| 字母追加、Backspace、Esc、Enter 原拼音 | engine（已有，测试覆盖） | 单测 + E2E |
| 数字选本页第 n 个 | engine + 前端数字合成 | 单测 + E2E（`key 2` → 你好） |
| 空格选高亮 | engine | 单测 |
| 标点先上屏候选再跟标点（§3.1） | engine `on_punctuation` → `commit_candidate_then`；`[ui].punctuation_commits_candidate` 可关 | 单测（默认开 / 关 / 无覆盖候选回退原始拼音 / 引号配对） |
| `-`/`,`/`=`/`.`/PgUp/PgDn/←/→ 翻页 | engine；组合外仍是标点 | 单测 |
| Tab/↑/↓ 循环移动高亮 | engine | 单测 |
| Shift 单击中英切换 | engine + `mode()` 到 UI | 单测 + 状态机测试 + E2E 第 5 步（英文 `abc` 原样上屏） |
| 部分上屏 | engine `consume_prefix` + `ImState::committed` | 单测 + E2E（`你好` + 剩余 `hao`） |
| 鼠标悬停/点击/滚轮 | `layout.hit` + `wl_pointer` → 合成按键 | E2E 4/4：`examples/vptr` 虚拟指针悬停第 2 项、点击上屏 `拟好` 且焦点仍在 foot、滚轮翻页后数字 1 上屏 `倪`（部分上屏） |
| 软键盘按钮 | hook（`RUSTIME_KEYBOARD`） | 仅触发日志/启动命令 |
| 设置按钮 | 启动 `ime-settings`（生成/打开 theme.toml） | 已实现 fallback，GUI 未做 |

### 5.3 防抖 / 防闪 / 动效

* `Frontend::paint()` 在事件批末调用一次；同一轮多个按键只渲染最终状态。
* `row_damage` 相同帧返回 `None` → 不提交；`wl_shm` 两格轮换，合成器未 release 时跳过。
* 出现淡入 ≤100ms、高亮滑移 ≤120ms，ease-out；输入过程中不重播出现动画。
* 连续 3 帧 >16ms 自动关闭动效；`[dark.motion] animations=false` 亦可关。
* E2E 日志可见 opacity 从 0.00 逐帧到 1.00，且后续按键不再从 0 开始。

### 5.4 缩放

* `wp_fractional_scale_v1` 给 120 分之一单位；`wp_viewporter.set_destination(logical)`；
  `wl_surface.buffer_scale = 1`。
* headless sway 把 output 设为 1.5 后，候选窗缓冲从 `602×86` 变为 `911×130`，
  逻辑尺寸保持约 `602×86`（日志实证）。
* 无 viewporter 时取整到整数倍；两者都没有时按 1× 画（合成器放大，可能糊）。

### 5.5 主题 / 配置

* 顺序：`RUSTIME_CONFIG` → `$XDG_CONFIG_HOME/rustime/theme.toml` → `/etc/rustime/theme.toml`
  → `/usr/share/rustime/theme.toml` → 开发树。
* `color_scheme = auto` 读 xdg-desktop-portal（本机实测返回 `1` = 深色）；
  后台线程订阅 `SettingChanged`，运行时切换。
* 文件 mtime 每秒最多检查一次；改完保存后下一次 tick 换主题，不重启进程。
* 每页候选数改动需要重启（引擎页容量在启动时固定），日志会明确提示。
* 标点行为开关 `[ui].punctuation_commits_candidate`（默认 `true`）在启动时装配进引擎，
  改动同样提示重启。组合中按标点时，标点接在**同一条 commit** 里上屏，
  仍然满足阶段 6 §5「一次按键最多一次 commit」。

## 6. Spec 第 6 节问题逐条

| # | 问题 | 状态 | 证据 |
|---|---|---|---|
| 1 | 尺寸过大/样式粗糙 | **已修** | 双胶囊 + token；golden PNG；预览截图 |
| 2 | 翻页/页码/高亮不同步 | **已修** | 页码与高亮都来自 `CandidatePage`；E2E 翻页后选词正确 |
| 3 | 数字选词错项 | **已修** | `on_digit` 全局索引 + 页内夹取；单测 `digit_*`；E2E `key 2` → 你好 |
| 4 | 部分上屏后 preedit/候选未更新 | **已修** | `consume_prefix`；E2E 翻页选“倪”后 preedit=`hao` |
| 5 | 定位错误/多屏 | **部分** | 位置归合成器（popup 协议）；宽度自适应已做；多屏边缘翻转**未真机验证** |
| 6 | 抢焦点/遮挡输入 | **协议上不抢** | `zwp_input_popup_surface_v2` 不参与键盘焦点；键盘 E2E grab 持续工作；鼠标 E2E 点击候选后 sway tree 中 foot 仍 `focused=true` |
| 7 | 快速输入闪烁/旧候选 | **已修** | 批末合并渲染 + damage + 不提交相同帧 |
| 8 | 切换应用失焦不收起 | **已修** | E2E 第 9 步：第二个 foot 窗口获得焦点 → `deactivate` → 空 preedit + commit → 约 100ms 淡出后 `unmap`；回焦后输入恢复。GNOME/Mutter 无此协议，不能在该会话复验 |
| 9 | 中英模式不同步 | **已修** | `ImeEngine::mode()`；英文态 UI 显示“英”；单测 |

## 7. 本次 E2E 抓到的三个真 bug（都已修 + 加了回归）

1. **`wl_shm` 池文件用 `File::create` 打开（O_WRONLY）**：合成器 mmap 失败，
   报 `Failed to create memory mapping`。改为 read+write。
2. **双缓冲池只按一格分配、第二格偏移 `plane/2`**：第二格越界，合成器报
   `Invalid width, height or stride`。改为 `2 × plane`，偏移 `i × plane`；
   `pool_layout` 单测钉住。
3. **`Key` 的 `Debug` fallback 递归调用自己**：打印 `PageDown` 等键会栈溢出。
   改为逐变体实现，`debug_formatting` 回归覆盖所有变体。

这三条都不是“靠读代码能保证”的：前两条只有在真合成器上创建 buffer 时才暴露，
第三条由 E2E 的按键 tracing 触发。

## 8. 与 Spec 的偏差 / 已知限制

* **GNOME / KDE / X11**：本前端使用 `zwp_input_method_v2`，Mutter/KWin 不提供；
  IBus 前端仍是骨架（总 Spec 阶段 9）。安装文档明确不在这类会话启用，
  避免“进程在跑但打不出字”。这是本次最大的未覆盖面。
  X11 会话下连接失败时会在同一条报错里明确写出“本版本没有 X11/XIM 前端”并以
  exit 1 退出（2026-10-31 实测）；这只是把限制说清楚，不等于 X11 兼容。
* **自绘候选窗在 GNOME/KDE 下不可用**：即使后续做 IBus，lookup table 由 IBus panel 画，
  与参考图视觉不同；总 Spec 也把“自绘窗口可行性”留作评估。
* 竖排只保留 `ui.direction` 接口，布局未实现（会警告并按横排）。
* 中/英模式按钮：点击当前**直接切换**（等价单击 Shift），没有弹出 Spec §1.2 描述的
  模式菜单；全半角/标点等菜单项未实现。需要菜单 UI 的验收场景应按此现状检查。
* 阶段 3 的 D13（组合中打标点只上屏标点、组合保留）被 Spec §3.1 取代：
  默认改为「候选 + 标点」一条 commit；旧行为保留为
  `[ui].punctuation_commits_candidate = false`。改动在按键分派层，未动解码/打分。
  真实前端里 `,`/`.` 仍是组合中的翻页键，标点先上屏主要作用于 `? ! ; : ( ) < > "`。
* 毛玻璃在 sway 下降级为半透明纯色 + 1px 亮边 + 投影（合成器不提供背景模糊）。
* 鼠标：悬停/点击/滚轮已在嵌套 headless sway 里用 `zwlr_virtual_pointer_manager_v1`
  注入验证（`scripts/e2e-mouse.sh` 4/4，点击后焦点仍在目标应用）；
  **真实鼠标硬件、GNOME/KDE 下的指针行为未验**。脚本命中坐标按当前布局写死，
  布局 token 改动后需同步调整。
* 设置 GUI：仍是阶段 8 的范围；当前 `ime-settings` 生成并打开 `theme.toml`。
* 软键盘：只有按钮与 `RUSTIME_KEYBOARD` hook。
