# 阶段 6：Wayland 协议层 —— 开工声明（附录 B.1）

> 授权记录：2026-10-17 用户指示"完成前端开发，后续再完善"，并追加要求：候选窗**必须参考仓库根目录的三张 PNG，
> 尽量保持高度一致**。这是对 Spec"一次只执行一个阶段"的**明确破例**，破例范围 = 阶段 6 + 阶段 7 的前端与候选窗；
> 阶段 4 的未决项（D25 三区改造、≥80% 线、自适应数据结构）**不因破例而作废**，仍挂在 `docs/phase-4.md` §4/§11。

## 1. 本阶段理解

前端是**纯状态机**：协议事件 → `KeyEvent` → `EngineOutput` → 协议请求。协议代码里不许有业务逻辑，
引擎也不许知道协议存在（`ime-core` 不依赖任何显示/协议 crate，这条 0.3 的约束继续成立）。
接管方式是 keyboard grab：我们**自己**做 xkbcommon 键码→符号、自己按 `repeat_info` 定时重复、
不处理的键（Ctrl/Alt/Super 组合、功能键…）经 `zwp_virtual_keyboard_v1` **原样转发**回合成器。
`activate/deactivate/done` 严格按 serial；失焦清空 preedit；`content_purpose` 是密码/PIN 时直通；
一次按键最多一次 commit，且**先 preedit 后候选**。

## 2. 两条环境事实（决定"怎么验"，先摆出来）

1. **当前会话是 ubuntu:GNOME / Wayland（`wayland-0`）**。GNOME 的 Mutter **不实现**
   `zwp_input-method-v2` 的**输入法侧**接口（它自己用 IBus），所以在这个桌面里阶段 6 的前端**拿不到键盘**。
   要真打字只有两条路：(a) 装 sway 或 Hyprland 起一个 wlroots 会话；(b) 走阶段 9 的 IBus 前端。
2. 因此本阶段的**自动化验证不依赖合成器**：Spec 任务 7 本来就要求 Mock 前端
   （模拟 activate/键序列/失焦，断言协议请求序列）。候选窗另加一条离屏验证：
   `ime-ui` 用 tiny-skia 画到 CPU pixmap → 存 PNG → 与参考图逐项目比对（尺寸、配色、层级）。
   真机连打 ≥15 键/秒 1 分钟、跨应用上屏那几条验收，**在拿到 wlroots 会话之前只能标"未验证"**。

## 3. 视觉规格（从三张参考 PNG 实测，不是目测）

图尺寸 1536×1024。下表"逻辑像素"按 ÷2 折算（分数缩放由 `wp_fractional_scale_v1` 决定实际倍率）。

| 量 | 实测（图 px） | 逻辑 px | 说明 |
|---|---|---|---|
| preedit 条高 | 70（y 385→455） | 35 | 全圆角胶囊，radius = 高/2 |
| 候选条高 | 75（y 476→550） | ≈37 | 比上条略高 |
| 两条纵向间距 | 21（455→476） | ≈10 | 视觉接近相接但各自有阴影 |
| preedit 条横向 | x 163→1324（宽 1161） | 580 | 右端止于语言按钮 |
| 候选条横向 | x 154→1420（宽 1266） | 633 | **比上条左右各宽出一点**（左 9px、右 96px） |
| 条内左边距 | 18（154→172） | 9 | 高亮块起点 |
| 高亮块 | 宽 ≈133、色 #2B50B1/#244BB8 | 66 | 圆角矩形，序号+词反白 |
| 候选项间距 | ≈133 | 66 | 8 项一排 |
| 文字色（暗） | #D2D4DE | — | 序号弱化、词更亮 |

三套主题取到的实际颜色（同一布局，只换配色）：

| 主题 | preedit 底 | 候选条底 | 高亮 | 语言按钮底 |
|---|---|---|---|---|
| 深蓝（图 310016DF） | `#252D42` | `#1B2231` | `#244BB8` | `#262B3B` |
| 粉（图 3709C7DB） | `#F7E7EF` | `#F9EAF3` | `#F26695` | `#F2D9E4` |
| 蓝灰（图 FA9DF5AD） | `#E4E9F0` | `#EBEFF6` | `#7E97CF` | `#D7DADF` |

布局要素（三张图共有）：左端可选 logo/月牙图标 → preedit 文本 + 光标竖线 → 右端"中 ⌄"/"中文 ⌄"胶囊；
候选条 = 8 项「序号+词」，第 1 项实心高亮 → 竖向分隔线 → 翻页箭头 `< >`（暗色图只画了 `>`）→ 键盘图标 → 齿轮图标。
**这套要素直接决定 `ime-config` 的主题结构与 `ime-ui` 的布局代码**，Spec 阶段 7 任务 4/5 的
"一个配置结构描述全部样式"就按上面的字段建。

## 4. 准备创建/修改的文件

| 文件 | 内容 |
|---|---|
| `crates/ime-frontend-wayland/src/lib.rs` | 状态机 `ImState`：serial 跟踪、activate/deactivate、密码框直通、preedit/commit 编排（纯逻辑，可单测） |
| `crates/ime-frontend-wayland/src/keysyms.rs` | xkbcommon keysym → 我们的 `Key`；不认识的键判为"转发" |
| `crates/ime-frontend-wayland/src/loop_.rs`（或 `main.rs`） | calloop 事件循环 + 绑定注册 + 重连；只做胶水 |
| `crates/ime-frontend-wayland/tests/mock_seat.rs` | Spec 任务 7：不依赖合成器，模拟 activate/键序列/失焦，断言协议请求序列 |
| `crates/ime-ui/src/theme.rs` | 主题结构（上面三套配色 + 尺寸常量），默认亮/暗两套 |
| `crates/ime-ui/src/layout.rs` | 两条胶囊的布局求解（preedit 条、候选条、8 项、图标槽、翻页指示） |
| `crates/ime-ui/src/render.rs` | tiny-skia + cosmic-text 绘制；字形缓存；双缓冲；damage |
| `crates/ime-ui/tests/preview.rs` | 离屏渲染 → 存 PNG → 断言尺寸/关键像素颜色与参考表一致（"高度一致"的可复核口径） |
| `Cargo.toml` | 新增依赖（见 §5） |

## 5. 新依赖（Spec 0.3 要求写理由/许可证/维护状态，等你过一遍）

| crate | 用途 | 许可证 | 维护 |
|---|---|---|---|
| `wayland-client` | 协议连接/proxy | MIT 或 GPL-3.0（双许可，取 GPL-3.0 与本项目一致） | Wayland 官方组织 |
| `wayland-protocols`（`client` + `unstable`/`stable` feature） | input-method-v2、text-input-v3、virtual-keyboard、fractional-scale、viewporter 的生成绑定 | MIT 或 GPL-3.0（同上） | Wayland 官方 |
| `calloop` | 单线程事件循环（Spec 明写） | MIT 或 GPL-3.0 | Wayland 官方 |
| `xkbcommon` | 键码→keysym、布局与修饰键状态 | MIT 或 Apache-2.0 | sctlib/xkbcommon 社区 |
| `tiny-skia` | wl_shm 光栅化（Spec 明写） | BSD-3-Clause | Rasterize 社区 |
| `cosmic-text` | 文字排版（Spec 明写） | Apache-2.0 | System76 |

协议细节按 B.3 走官方 XML/文档，不凭记忆写：`wayland-protocols` 仓库的
`text-input/input-method-unstable-v2.xml` 与 `input-method-v2.xml`、`virtual-keyboard-unstable-v1.xml`、
`fractional-scale-v1.xml`。**如果生成绑定与 XML 有出入，以 XML 为准并在文档里记差异。**

## 6. 风险点（提前摆，别等踩到）

1. **拿不到真机验收**（§2）：sway/Hyprland 没装。要么授权我装 sway（动系统包），要么这一批验收项先记"未验证"。
2. `zwp_input_method_v2` 与 `zwp_text_input_v3` 的 **commit serial 纪律**最容易错：`done` 之前提交状态=竞态。
   Mock 测试要专门覆盖"乱序 done"和"deactivate 后仍有按键"。
3. **候选窗位置不能自己算屏幕坐标**（Spec 阶段 7 明写），必须由合成器按光标矩形放置 popup；
   但参考图是"两条分离的胶囊"，而 popup 只有一个 surface ⇒ 需要决定：单 surface 内画两条（默认倾向），
   还是两个 popup surface（Spec 未覆盖 ⇒ 到那一步会来问）。
4. 零堆分配热路径：候选窗渲染在协议回调里，Spec 禁止"在协议回调中做耗时计算" ⇒
   渲染要排到事件循环的**下一轮**（calloop 的 periodic/timer 通道），并且 buffer 尺寸按最大值预分配。
5. 三张参考图都有**图标**（月牙/心形 logo、键盘、齿轮、下拉箭头）。图标资源从哪来 Spec 没说：
   自绘（tiny-skia 路径）还是引一套图标字体/SVG？这是阶段 7 的决策点，到那一步会带着选项来问。

## 7. 渲染草稿与 API 事实（2026-10-17 本轮）

第一版 `ime-ui` 渲染器写完编译失败 17 处，已退回骨架，草稿存在
`docs/drafts/ime-ui-render.rs.txt`（**不参与编译**，几何与配色部分是可用的）。
失败原因不是逻辑，是我对两个库的当前 API 判断错了 —— 记下来，下次别再猜：

| 我以为 | 实际（本轮编译器给的） |
|---|---|
| `tiny_skia::Surface` | 0.12 里没有 `Surface`（连同 `Radii`/`RoundedRect` 一起 unresolved），要按 0.12 的真实导出名重写 |
| `PathBuilder::new()` 返回 `Option` | 0.12 直接返回 `PathBuilder` |
| `Attrs::new().size(f32)` | cosmic-text 0.17 的 `Attrs` **没有** `size()`，字号要走别的路径 |
| `SwashImage { plane, x, y }` | 这三个字段都不存在，位图访问要先读 `swash::Image` 的真实定义 |
| `PremultipliedColorU8::from_rgba_f32s` | 不存在 |
| `cosmic_text::Color` == `tiny_skia::Color` | 两个不同类型，`Attrs::color()` 收前者、`Paint::set_color()` 收后者，要显式换算 |
| `const fn rgb()` 里能调 `Color::from_rgba` | `from_rgba` 不是 const，主题表不能全走 `const`；要么 `static`+`LazyLock`，要么存 u32 现算 |

**下一步做法（不靠猜的那条）**：先 `cargo doc -p tiny-skia -p cosmic-text --no-deps` 或直接读
`~/.cargo/registry/.../tiny-skia-0.12/src/pixmap.rs`、`cosmic-text-0.17.2/src/swash.rs` 的真实签名，
把"取字形位图 → 混合进目标缓冲"这一段先写成一个 20 行的最小可编译 spike（只画一个"你"字），
确认 API 之后再套 §3 的实测几何。参考图对照用的离屏 PNG 输出走 `Surface`/`Pixmap` 的
`encode_png`（若 0.12 无该函数则手写 PPM，别引新依赖）。

**已确认能用的部分**：依赖都能编译（`cargo build -p ime-ui -p ime-frontend-wayland` 53s 通过），
`Theme`/`Geometry` 的实测数值与三套配色（§3）不依赖任何 API，草稿里可直接搬。

## 8. 协议事实与出处（读官方 XML 的结果，不是凭记忆）

**Spec 写的 `zwp_input_method_v2` 不在 `wayland-protocols` 主干里**（本机系统副本与
`wayland-protocols` 0.32.13 crate 都**只有 v1**：v1 的 `zwp_input_method_v1` 只有
`activate`/`deactivate` 两个事件，**没有 `done`、没有 serial** ⇒ Spec 任务 4 的
"严格按 serial 提交"在 v1 上根本不存在）。v2 的权威文本在 **wlroots** 仓库：
`protocol/input-method-unstable-v2.xml`（<https://gitlab.freedesktop.org/wlroots/wlroots>）。
所以本仓库把它 **vendor 进来**（连同 `virtual-keyboard-unstable-v1.xml` 与
`text-input-unstable-v3.xml`），用 `wayland-scanner` 在 build 期生成绑定，**不依赖第三方
绑定 crate**（`zwp-input-method` 这类 crate 的维护状态本轮没能核实）。

vendor 的三个文件与校验和（防"悄悄换了协议文本"）：

| 文件 | sha256 |
|---|---|
| `protocol/input-method-unstable-v2.xml` | `aaf68b2aec481f507a4b915ab7c624bf676495ebb2030eaf207a9c8bcac7630d` |
| `protocol/virtual-keyboard-unstable-v1.xml` | `b4898f92c27db08c75bb82e9eeec5b179b80a4d6aeb34c26da60b485fca9c450` |
| `protocol/text-input-unstable-v3.xml` | `2d08f2cddb463e169c23f1c34769de12ae255540e51ee8f515b54667d60b90ba` |

XML 里读到的、与直觉不同的几条（**代码必须按这些写，不按记忆写**）：

1. 键盘 grab 接口是 **`zwp_input_method_keyboard_grab_v2`**（不是 v3）。它给 IME
   `keymap`/`key`/`modifiers`/`repeat_info` 四个事件，只有一个 `release` 请求。
2. `zwp_input_method_v2` 的**请求侧**只有：`commit_string`、`set_preedit_string(text,
   cursor_begin, cursor_end)`、`delete_surrounding_text(before, after)`、`commit(serial)`、
   `get_input_popup_surface`、`grab_keyboard`、`destroy`。
   ⇒ preedit 光标是 **begin/end 一对**，不是我们 `Preedit` 里那个单光标偏移；映射时
   `caret_bytes` 取 `cursor_end`（引擎的 caret 恒在末尾，见 `engine_impl` 模块头）。
3. `commit(serial)` 的 serial **必须等于累计 `done` 事件的条数**；对不上时合成器
   **静默忽略**这次提交（XML 明写）。⇒ 状态机里必须自己数 `done`，并把"数错了"写成可测的
   断言，而不是等真机上看不到字。
4. `activate`/`deactivate`/`surrounding_text`/`text_change_cause`/`content_type`/`done`/
   `unavailable` 是**事件侧**；状态变更在 `done` 之前都是**挂起**的（`done` 原子生效）。
5. `zwp_input_popup_surface_v2` 只有一个 `destroy` 请求，位置由合成器用
   `text_input_rectangle(x, y, width, height)` **告诉我们** ⇒ Spec"不自行计算屏幕坐标"
   在这条协议上是天然成立的，我们只需按矩形摆放 popup（子面板映射在锚点下方）。
6. 该协议**标注 experimental、version=1**，官方文档明说"可能做不兼容改动" ⇒
   绑定与 XML 一起钉死在仓库里，升级时改文件即改校验和，不会被动漂移。
7. **支持矩阵**：Cage、COSMIC、Hyprland、Jay、Labwc、Mir、niri、phoc、**river**、**Sway**、
   Treeland（全是 wlroots 系）。**GNOME/Mutter 与 KWin 不在表内** ⇒ 本机当前
   ubuntu:GNOME 会话拿不到 `zwp_input_method_manager_v2` global，真机验收必须换 sway
   （或 Hyprland/niri/river，装哪个由用户定，见 §13）。
8. `zwp_input_method_keyboard_grab_v2` 的 `key` 事件参数是
   `(serial, time, key, state)`，其中 **`time` 的粒度是毫秒**（XML 原话
   "timestamp with millisecond granularity"，`virtual-keyboard` 的 `key` 请求同措辞）。
   引擎那边的 `KeyEvent::time_us` 是**微秒**且契约是"会话内非递减"
   （`crates/ime-core/src/engine.rs:26`）⇒ 前端负责换算，并对 `u32` 毫秒约 49 天一次的
   回绕做夹取（`state.rs::engine_time`）。
9. `repeat_info` 在 grab 建好后**立即下发**，且 XML 保证它**先于任何 `key` 事件**；
   `rate`/`delay` 负值非法，`rate == 0` 表示关掉一切重复
   ⇒ 状态机默认 `RepeatInfo::default()`（rate=0）是安全的：没收到就绝不自动重复。
10. grab 的 `key`/`modifiers` 事件各带自己的 **serial**（这点跟 `commit(serial)` 无关，
    别混用）；`commit` 的 serial 只数 `done`。

### 8.1 xkbcommon 侧的事实（同样从 crate 源码/示例读，不凭记忆）

本机 `xkbcommon-0.9.0`（crate）+ `libxkbcommon.so.0`（系统库）：

1. **键码偏移是 +8**：Wayland 的 `key` 参数是 evdev 码，libxkbcommon 的 keycode 要加 8。
   出处是该 crate 自己的 `examples/quick-evdev.rs`（`KEYCODE_OFFSET: u16 = 8`）与
   `src/xkb/mod.rs` 文档示例 `Keycode::new(KEY_A as u32 + 8)`。
2. **`keycodes/evdev` 留了旧 X11 位置的别名**：实测 `<CAPS>` 在 58+8（名字 `CAPS`），
   而 66+8 处是同键的**旧别名 `FK08`，不带 LockMods 动作**。第一次写 Caps 用例时用了
   X11 的 66，`update_key` 返回 `changed = 0x0`、锁位不动 —— 这就是"凭 X11 记忆写
   evdev 码"的代价。所有测试键码都改成从
   `/usr/include/linux/input-event-codes.h` 现取（`KEY_CAPSLOCK 58`、`KEY_A 30`…）。
3. **修饰键名**：`MOD_NAME_SHIFT="Shift"`、`MOD_NAME_CTRL="Control"`、
   `MOD_NAME_ALT="Mod1"`、`MOD_NAME_LOGO="Mod4"`（Super）、`MOD_NAME_CAPS="Lock"`、
   `MOD_NAME_NUM="Mod2"`。本机这份 keymap 有 **16 个 mod**（8 之后是 `NumLock`/`Super`
   这类 vmod），所以**按名字查索引、按索引查状态**，别猜位值。
4. **Caps/Num 只能在 `STATE_MODS_LOCKED` 下查到**：实测 press+release 之后
   `DEPRESSED=false / LOCKED=true / EFFECTIVE=true`。`ime_core::Modifiers::CAPS_LOCK`
   的文档写的就是"指示灯状态"，所以取 LOCKED 档是对的。
5. **`mod_name_is_active` 每次调用要造一个 `CString`**（crate 源码如此）⇒ 每键查 6 次
   就是 6 次堆分配。改成构造时 `mod_get_index` 存下 6 个索引，每键只调
   `mod_index_is_active`，翻译层自身**零分配**。
6. **crate 的文档示例有一处过时**：`xkb::COMPILE_NO_FLAGS` 实际不存在，真实的常量是
   `KEYMAP_COMPILE_NO_FLAGS`（`src/xkb/mod.rs:203`）。代码里以 crate 源码为准。
7. **构建需要 libxkbcommon**：`ffi.rs` 用 `#[link(name = "xkbcommon")]`，是**链接期**依赖
   ⇒ 新机器要装 `libxkbcommon-dev`（本机 `/usr/lib/x86_64-linux-gnu/libxkbcommon.so` 已在）。
   这一条得写进构建说明，否则 CI 换机器就是"ld: cannot find -lxkbcommon"。
8. **keymap fd 走安全路径**：crate 里 `#[cfg(feature = "wayland")]` 的 mmap 版构造函数标了
   `# Safety`，本 crate 是 `#![forbid(unsafe_code)]`，所以用
   `Keymap::new_from_file(&ctx, &mut File::from(fd), …)`（整个读成字符串）。keymap 是
   一次性几 KB 的文本，不在每键路径上。

## 9. 开发顺序（每一步都要有能跑的证据）

| 步 | 内容 | 完成的判据（不依赖合成器） |
|---|---|---|
| S1 | `build.rs` 用 `wayland-scanner` 生成三份 XML 的 client 绑定 | `cargo build -p ime-frontend-wayland` 过；生成的模块名与 XML 里的 `interface name` 逐一对得上 |
| S2 | 纯状态机 `state.rs`：`done` 计数、serial 校验、挂起状态原子生效、preedit/commit 编排、密码框（`content_type`）直通、`repeat_info` 自定时 | 单元测试直接喂事件序列，断言请求序列；**含"serial 数错"的反证用例** |
| S3 | Mock 前端（Spec 任务 7）：模拟 activate/键序列/失焦/unavailable | `tests/mock_frontend.rs` 绿；覆盖乱序 `done` 与 `deactivate` 后仍有按键 |
| S4 | `loop_.rs` 接线：calloop 事件循环 + registry 找 global + `keymap` fd → xkbcommon + `key` → `KeyEvent` + 不处理的键经 `zwp_virtual_keyboard_v1` **原样转发** | `cargo run` 在无合成器环境下**明确报"缺 global"并退出码非 0**（绝不吞键：拿不到 grab 就不接管） |
| S5 | 重连与启动方式（systemd user unit + 合成器 exec 示例） | 配置文件在仓库里，文档写清启用步骤 |
| S6 | 真机验收（sway 会话）：foot/GTK/Qt 整句上屏、≥15 键/秒 1 分钟无丢键无乱序、按键→preedit P99 < 5ms | **需要用户授权装 sway**；未做之前这几条在验收清单里标"未验证" |

**风险与对策（本轮读 XML 之后新增的）**

- **R1 跨协议枚举引用**：v2 XML 的 `text_change_cause`/`content_type` 参数引用
  `zwp_text_input_v3` 的枚举 ⇒ 生成器会按接口名找模块。对策：**三份 XML 在同一个 `build.rs`
  里一起生成**，让模块路径天然对齐；若仍不匹配，就自己写一个薄的 `zwp_text_input_v3`
  别名模块，而不是改 XML。
- **R2 热路径**：`key` 事件回调里只做"translate → 引擎 → 挂起状态"，渲染与 IO 排到
  事件循环下一轮（Spec 阶段 6 禁止"在协议回调中做耗时计算"）。
- **R3 绝不吞键**：`unavailable` 事件、拿不到 `grab_keyboard`、xkb keymap 解析失败
  三条路都必须**立刻退回直通**（引擎侧已有 `catch_unwind` 兜底，见阶段 3）。

### S1 / S2 落地记录（2026-10-17）

**S1（绑定）**：三份 XML 由 `wayland_scanner::generate_interfaces!` /
`generate_client_code!` **在库内 `proto` 模块现场生成**（没有 `build.rs`：0.31 的
scanner 是过程宏，路径相对 `CARGO_MANIFEST_DIR`，比 build 脚本少一层）。
模块形状照上游 `wayland-protocols/src/protocol_macro.rs` 抄：`__interfaces` 子模块 +
`use self::__interfaces::*`，少一层就解析不到 `super::wl_*`。R1 的解法是把
`text_input_v3` 生成在**同一模块树**里，`input_method_v2` 直接
`use crate::proto::text_input_v3::client::*` —— 跨协议枚举编译通过即证据。
判据命令与结果：`cargo test -p ime-frontend-wayland` → `interface_names_match_the_vendored_xml`
**通过**（5 个 runtime 接口名逐字核对）。

**S2（纯状态机 `state.rs`）**：不需要合成器，喂 `CompositorEvent`/`KeyInput` 断言
`Request` 序列。18 项测试（含 1 项 S1、1 项接口可达）全绿，覆盖：

| 判据 | 用例 |
|---|---|
| 激活只在 `done` 后生效 | `keys_are_forwarded_until_done_applies_activation` |
| `commit` serial == 累计 `done` 条数 | `commit_serial_is_the_done_count` |
| **serial 数错的反证** | `only_done_bumps_the_serial`（activate/unavailable 进计数就会翻车） |
| 密码/PIN/hidden/sensitive 直通，且按下与抬起**成对**转发 | `password_and_pin_fields_pass_everything_through`、`sensitive_hints_also_pass_through` |
| 一次按键**至多一次** commit | `one_key_produces_exactly_one_commit` |
| 引擎没吃的键退回转发、抬起补发 | `unconsumed_key_is_forwarded_and_release_is_paired` |
| 失焦/unavailable 清 preedit | `deactivate_clears_the_preedit`、`unavailable_takes_effect_immediately_and_clears_preedit` |
| `activate` 重置上一轮 surrounding | `activate_resets_previous_surrounding` |
| 自管自动重复（`rate>0` 才重复、`rate=0` 关掉） | `held_key_repeats_after_the_reported_delay`、`rate_zero_disables_auto_repeat` |
| 毫秒→微秒换算 + `u32` 回绕不倒退（§8 第 8 条） | `engine_time_is_microseconds_and_never_goes_backwards` |
| 翻译不出来的键不吞 | `unknown_key_is_forwarded_not_eaten` |

三道门禁本轮实测：`cargo fmt --all --check` 无输出、`cargo clippy --workspace
--all-targets -- -D warnings` 无告警、`cargo test --workspace` **0 failed**。

**仍未做**：S4（`loop_.rs` + `keysyms.rs` 真接线）、S5、S6。候选窗渲染属于阶段 7，
本轮没动 `ime-ui`（草稿与 API 事实见 §7）。

### S3 落地记录（2026-10-17）

`tests/mock_frontend.rs` **5 项全绿**，全部不需要合成器：

| 判据 | 用例 | 证据强度 |
|---|---|---|
| 整句转中文 + serial 收尾正确 | `whole_sentence_commits_through_the_protocol_sequence` | **真引擎 + 真词库**（937,467 条）：`nihao`→空格→「你好」，再 `wd`→空格→「我的」（简拼档），累计上屏「你好我的」 |
| 多余/乱序 `done` 只动计数 | `extra_done_events_only_move_the_serial` | 空 `done` 不改变激活态 |
| 失焦后仍有按键 → 全量成对转发、不进引擎 | `keys_after_deactivate_are_forwarded_with_pairs` | 引擎调用次数用 `Rc<Cell<_>>` 观察，不是"看输出猜" |
| `unavailable` 立刻直通 | `unavailable_switches_to_passthrough_at_once` | 同上 |
| 密码框根本不碰引擎 | `password_field_never_reaches_the_engine` | purpose=8（text-input-v3 枚举实测值） |

词库缺失时打印"未验证"并跳过，其余 4 项与词库无关，照常跑。

### S4a 落地记录（`keysyms.rs` 键码翻译层，2026-10-17）

`cargo test -p ime-frontend-wayland` → **25 项 lib 测试 + 5 项 Mock 前端全绿**，
其中 keysyms 7 项。测试用的 keymap 是**真**的：`Keymap::new_from_names("pc105"/"us")`
序列化 (`get_as_string`) 成文本之后再喂 `from_keymap_string`，跟合成器 `keymap` 事件
下发的东西同一条路；本机没有 xkeyboard-config 时打印"未验证"跳过（不硬编一份假 keymap
去测我自己编的规则）。

| 判据 | 用例 |
|---|---|
| 字母/数字/符号 → `Letter`/`Digit`/`Symbol` | `letters_and_digits_become_engine_keys` |
| **Shift 只改修饰位、不改语义键**（取 level 0 keysym） | `shift_moves_the_modifier_not_the_key` |
| Caps Lock 走 `STATE_MODS_LOCKED` | `caps_lock_uses_the_locked_component` |
| 编辑/导航/功能键命名（含四个方向键、F1/F12） | `editing_navigation_and_function_keys_are_named` |
| 裸修饰键作为键本身交给引擎（阶段 3 单击 Shift 依赖它） | `bare_modifiers_report_themselves` |
| 翻译不出来 → `None` → 状态机原样转发（不吞键） | `untranslatable_key_is_none` |
| 坏 keymap 是错误不是 panic | `a_broken_keymap_is_an_error_not_a_panic` |

**S4 剩下的部分**（`loop_.rs`）本轮之后补上了，见下面的 S4b 记录。另外 §10 的
**D26（候选页怎么走到渲染）**是阶段 7 开工前必须定的，我没擅自选。

### S4b 落地记录（`loop_.rs` 事件循环接线，2026-10-17）

**先摆一条 API 事实**：`wayland-client` 0.31.15 **没有** calloop 集成（0.31.0 就删掉了，
CHANGELOG 建议改用 `calloop-wayland-source`），所以 `WaylandSource`/`DataInit`/`PostLoop`
都不存在。本轮**没有为此新增依赖**（0.3 要求新依赖有理由），而是用 crate 里确实存在的
原语自己搭：`Connection::AsFd` + `EventQueue::prepare_read/dispatch_pending` +
`EventLoop::dispatch(timeout)`。

循环形状（三条决定的出处写在 `loop_.rs` 模块头）：

1. `Dispatch` 回调里**直接**发协议请求（proxy 可廉价克隆，请求由 backend 缓冲，循环再
   `flush`）——这样"回调里不做耗时计算"就是字面成立的：回调里只有状态机 + 发请求。
2. socket 注册成 `calloop::generic::Generic`，**回调什么都不干**，只负责让 poll 醒来；
   真正的读用 `prepare_read()` 守卫，且守**在 poll 之前**创建（`ReadEventsGuard` 文档
   原话），超时后直接 drop 即取消这次预备读。
3. 自管重复不注册 timer 源，而是把"还有多久该重复"当作 `dispatch` 的 timeout；
   没有按住键时 timeout = `None`，进程睡在 socket 上，不空转。
   为此给状态机加了一个访问器 `ImState::next_repeat_at_ms()`（合成器时钟是绝对毫秒，
   循环那边才有 `Instant`，换算留在 `Clock` 里做）。

降级路径按 R3 写死：`keymap` 读不动/编译不出来 ⇒ `grab.release()` **放开键盘**；
`zwp_virtual_keyboard_manager_v1` 不在 ⇒ 干脆不 `grab_keyboard`（转不出去的键就是会被吞的键）。

**实测的判据**（`docs/phase-6.md` §9 的 S4 那一行）：

```
$ cargo run -q -p ime-frontend-wayland          # 本机 XDG_SESSION_TYPE=wayland, WAYLAND_DISPLAY=wayland-0
合成器没有 zwp_input_method_manager_v2 global：input-method-v2 是 wlroots 系的协议，
GNOME/Mutter 与 KWin 不提供（支持矩阵见 docs/phase-6.md §8 第 7 条）。
请在 sway / Hyprland / niri / river 会话里启动本程序；它不会退化成"抢了键盘又不干活"。
$ echo $?
1
```

词库在这条路径之前已经加载成功（`open_engine` 用 `Box::leak` 把 `Dict`/`KeyPrefixes`
提到 `'static`，进程生命周期内常驻），退出前**没有**创建过 grab。

**必须说清的证据边界**：`loop_.rs` 里"global 在"之后的那半（IM 对象、grab、vkbd、popup
的创建与事件分发）本轮**只过了编译与 clippy，没有真实跑过** —— 本机合成器不支持这个
协议，跑不到那条分支。所以 §9 的 S6（真机验收）与下面 D27 没解决之前，这几条在验收
清单里只能是**未验证**：整句上屏、≥15 键/秒 1 分钟无丢键、按键→preedit P99 < 5ms、
`virtual-keyboard` 的 keymap 复述是否被合成器接受、合成器会不会自己发 `Repeated`
（若发，自管重复会与之叠加，这是我在代码注释里点名的未决项）。

三道门禁本轮实测：`cargo fmt --all --check` 通过、`cargo clippy --workspace
--all-targets -- -D warnings` 无告警、`cargo test --workspace` **201 passed / 0 failed**。

## 11. 客户端库事实（读 crate 源码，不凭记忆）

| # | 事实 | 出处 | 对代码的影响 |
|---|---|---|---|
| 1 | `wayland-client` 0.31.15 **没有** `Display` 类型，连接对象是 `Connection` | `wayland-client-0.31.15/src/conn.rs:38` | 全部按 `Connection` 写 |
| 2 | 0.31 **删掉了 calloop 集成**（无 `WaylandSource`/`DataInit`/`PostLoop`，features 只有 `dlopen/libwayland_1_23/system`） | `wayland-client-0.31.15/CHANGELOG.md:56-57`、`Cargo.toml:38-41` | 不为此新增 `calloop-wayland-source` 依赖（0.3 要求新依赖有理由），用 `AsFd` + `prepare_read` + `dispatch_pending` + `EventLoop::dispatch(timeout)` 自己搭 |
| 3 | `new_id` 请求**直接返回 proxy**，不是 `Result<T, BindError>` | `wayland-scanner-0.31.11/src/client_gen.rs:267-273` | `get_input_method`/`grab_keyboard`/`create_virtual_keyboard` 都不做 `?` |
| 4 | `EventQueue::new` 是 `pub(crate)`；队列只能由 `Connection::new_event_queue()` 造 | `wayland-client-0.31.15/src/event_queue.rs:365`、`conn.rs:106` | 循环结构照此写 |
| 5 | `Dispatch<I, UserData, State = Self>`：`UserData` 是 per-object 的 `&U`，事件参数是 `I::Event`（不是 `WEnum` 包的） | `event_queue.rs:95-135` | 每个绑定的接口都要有一个 `Dispatch` 实现（哪怕空的）；我们统一用 `()` 当 udata |
| 6 | `ReadEventsGuard` **必须在 poll 之前创建**；drop 它 = 取消这次预备读；无事件可读时 `read()` 返回 WouldBlock | `wayland-backend-0.3.17/src/client_api.rs:320-352` | 主循环里守建在 `el.dispatch()` 之前，超时那轮忽略 `read()` 的结果 |
| 7 | calloop 0.14.5 的循环类型是 `EventLoop`（没有 `Loop`），定时器是 `Timer`（**没有** `TimerSource`/`TimerHandle`，重排只能靠回调返回 `TimeoutAction`） | `calloop-0.14.5/src/loop_logic.rs:378-440`、`sources/timer.rs:51-106` | 自管重复不注册 timer 源，改用 `dispatch` 的 timeout（见 `loop_.rs` 模块头第 3 条） |
| 8 | calloop 的错误类型叫 `calloop::Error`（不是 `LoopError`），注册源失败是 `InsertError` | `calloop-0.14.5/src/lib.rs:156` | `StartError::Loop`/`StartError::Io` 分别接 |
| 9 | `keymap` **事件**的 fd 是 `OwnedFd`，`keymap` **请求**要的是 `BorrowedFd`，两边 `size` 都还是独立的 `u32` | `wayland-scanner-0.31.11/src/common.rs:202-207`、`client_gen.rs:56/171/215` | 我们 `File::from(fd)` 读文本（安全），再 `file.as_fd()` 复述给 virtual-keyboard，复述前 `rewind()` |
| 10 | `virtual-keyboard-unstable-v1.xml` **不定义** `key_state` 枚举（`state` 是裸 `uint`），值只能取它所镜像的 `wl_keyboard.key_state`：`released=0`/`pressed=1` | 本仓库 vendor 的 XML `:66` + `wayland.xml:2652-2666` | `VK_RELEASED`/`VK_PRESSED` 两个常数写明出处 |
| 11 | `create_virtual_keyboard` 与 `get_input_method` 的参数是 **`seat`**（不是 surface）；只有 `get_input_popup_surface` 要 `wl_surface` | vendor XML `:100-110`、`:477-484`、`:312-323` | popup 需要额外绑 `wl_compositor` 造 surface |

## 12. S5 启动方式与重连（本轮落地）

**进程内重连**（`main.rs` + `loop_::retry_delay`）：`run()` 返回即"这一轮连接断了"，
`main` 打错误、退避、再进 `run()`。规则：

- **先分"起不来"与"断了"**（`loop_::is_transient`）：只有 `Backend`/`Dispatch`/`Loop`/`Io`
  这类"连上过之后断掉"才重连；`NoInputMethodManager`/`NoSeat`/`NoKeymap`/`Connect`/`Dict`
  这类**重试到明天也不会变成支持**，直接非 0 退出。不加这条的话 §9 的 S4 判据会被
  一分钟的重连噪声淹掉 —— 实测加上之后仍然是"三行明确信息 + 退出码 1 + 零条重连日志"。
- 退避 0.5s 起、每次翻倍、封顶 5s；
- **连续** 12 次失败 ⇒ 退出码 1 并打印"交给 systemd 决定"，不变成无限转的僵尸循环；
- 撑过 30 秒的那一轮算"真连上过又断了"，计数归零（合成器重启属于这类）；
- 重连**只新建引擎**（`Dicts::engine()`），词库不重新 `open` —— `EventLoop<'static, Data>`
  要求状态 `'static`，所以词库是启动时一次 `Box::leak`，每次重连再 leak 一份就是
  每轮多漏 38 MB 量级的映射。

两个纯函数都有单测（`backoff_doubles_then_caps_and_eventually_gives_up`、
`only_a_dropped_connection_is_worth_retrying`）：重连"跑不跑得到"取决于有没有合成器，
但"什么时候放弃、什么情况该放弃"没有理由留在未验证状态。

**两种启用方式**（文件在仓库里，二选一，别同开）：

| 方式 | 文件 | 装法 | 取舍 |
|---|---|---|---|
| systemd user unit | `deploy/systemd/user/rust-ime.service` | `install -Dm644 deploy/systemd/user/rust-ime.service ~/.config/systemd/user/` 然后 `systemctl --user enable --now rust-ime.service` | 挂了会重启（`Restart=on-failure`，等进程自己的 12 次退避走完）；`BindsTo=graphical-session.target` 保证只在图形会话里活 |
| 合成器 exec | `deploy/sway/config.d/rust-ime.conf` | 拷到 `~/.config/sway/config.d/`，下次进 sway 生效 | 跟着 sway 起，简单直接；sway 退出/崩溃时不会拉回来 |

两条都只设 `RUST_IME_DICT` 指到随包分发的词库（许可证路线 A），二进制默认路径
`~/.local/bin/ime-frontend-wayland`；`cargo build --release` 之后 `cp target/release/ime-frontend-wayland ~/.local/bin/`。

**已知缺口（写清楚，不含糊）**：`GlobalRemove`（拔键盘/合成器热撤 global）现在**故意不处理** ——
半吊子的局部失效最容易留下一个握着不放的 grab；连接断开会走上面的重连路径，
但"global 撤了而连接没断"这一种目前没有专门用例，真机 S6 时一起看。


## 13. 决策记录（本轮已裁的两条）

- **D26 = A（用户裁，已落地 `3660a0f`）**：候选不走协议请求（v2 没有"把候选发给合成器"
  这回事，popup 由客户端自己画，见 §8 第 5 条），而是留在状态机里由事件循环取去重绘：
  `ImState::candidates()` 返回 `CandidatePage`（`Copy`，零额外分配）。
  呈现规则只写一条 —— **没有组合串就没有候选**，跟着 `last_preedit` 走；不在每条直通路径
  各清一次，那种写法漏一条就是旧候选挂在屏上。
  被否掉的 B（`Request::ShowCandidates`）是层级错位：它不是发给合成器的请求，
  会让 Mock 的断言序列掺进非协议项；C（循环自己持引擎）破坏"协议回调里不做决策"，
  且引擎已 move 进 `ImState`，要动所有权形状。
- **D27 = A（用户裁：装 sway 跑真连接）**。**当前卡在这里**：本机 `sudo` 需要交互密码，
  我不能替你输入，所以三个包都还没装上（仓库里有货：`sway 1.11-3`、`foot 1.25.0-1`、
  `wtype 0.4-3build1`）。需要你在终端里跑一次：

  ```sh
  sudo apt install --no-install-recommends sway foot wtype
  ```

  装完之后 S6 的验证计划（**不需要你退出当前 GNOME 会话**：wlroots 支持在已有 Wayland
  会话里嵌套跑，也可以用 `WLR_BACKENDS=headless` 完全无窗口地跑）：

  1. 起一个 sway（嵌套或 headless）；
  2. 在里面起 `ime-frontend-wayland` —— 这一步就把 `loop_.rs` 里"global 存在之后"
     那半从"只过了编译"变成"真连上、真收到 keymap、真建了 grab/vkbd"；
  3. 用 `wtype`（走 `virtual-keyboard-unstable-v1`，正是我们转发用的那个接口）注入
     `nihao` + 空格，在 `foot` 里看是否落字；
  4. §9 S6 那三条（整句上屏、≥15 键/秒 1 分钟无丢键无乱序、按键→preedit P99 < 5ms）
     才第一次有真数字；顺带验掉 §12 末尾那条已知缺口之外的两个未决项：
     `virtual-keyboard` 是否接受我们复述的 keymap、合成器会不会自己发 `Repeated`
     （若发，自管重复与之叠加 —— 这是唯一会让"按住不放"出双倍字的坑）。
  5. 候选窗**画面**这一层不在 S6 里（那是阶段 7 的渲染），S6 只验"文本上屏对不对、
     时序丢不丢键"。

  备选方案 B（`wayland-client` 的进程内 `Testing` 后端造假合成器）仍然留着：如果你不想
  动系统包，那条路能在不装任何东西的前提下覆盖上面第 2 步的大部分。A 的好处是第 3–5 步
  只有真合成器能给。


## 14. 阶段 6 验收清单（逐条 通过 / 未通过 / 未验证 + 证据）

对照 Spec「阶段 6」的 7 项任务与 4 条验收标准原文。

| Spec 项 | 结论 | 证据 |
|---|---|---|
| 1 `wayland-client` + `calloop` 单线程循环，四份协议 | **通过（代码层）** | `loop_.rs` 编译 + clippy 干净；§11 记下 0.31 已无 calloop 集成、故用 `AsFd`+`prepare_read`+`EventLoop::dispatch` 手搭（未新增依赖）。`text_input_v3` 的角色是**枚举来源**（v2 的 `content_type`/`change_cause` 引用它），应用侧使用它不是输入法的事 |
| 2 前端是纯状态机，协议代码只翻译 | **通过** | `state.rs` 里**没有任何 wayland 类型**；27 项单测全部不需要合成器 |
| 3a xkb 键码→符号 + 布局/修饰键 | **代码到位，真机未验证** | `keysyms.rs` 7 项测试用**真 keymap**（`new_from_names`→序列化→`from_keymap_string`） |
| 3b 读 `repeat_info` 自己定时重复 | **通过（状态机）/未验证（真机）** | `held_key_repeats_after_the_reported_delay`、`rate_zero_disables_auto_repeat`；合成器侧是否还会自己发 `Repeated`（会就叠加）只有真机能答，见 §13 S6 步骤 4 |
| 3c 不处理的键经 virtual keyboard 原样转发 | **通过（状态机）/未验证（真机）** | 成对转发的账 + `unconsumed_key_is_forwarded_and_release_is_paired`；vkbd 的 keymap 复述能否被接受未验 |
| 4 serial 严格提交 / 失焦清空 / 密码-PIN 直通 / surrounding 与 hint | **通过**，其中 `surrounding_text` **存而不用** | `only_done_bumps_the_serial`（反证）、`password_and_pin_fields_pass_everything_through`、`activate_resets_previous_surrounding`。surrounding 留给阶段 5 的学习/删除逻辑用，本阶段没有消费它 —— 这条按"基本支持"记账，不算已兑现 |
| 5 先 preedit 再候选；一次按键最多一次 commit | **通过（commit 上限）/未验证（呈现顺序）** | `one_key_produces_exactly_one_commit`；候选页已能取到（D26=A，Mock 前端断言 `items[0]==「你好」`），但**画面**是阶段 7，"先 preedit 后候选"的视觉顺序现在无从验 |
| 6 重连 + 启动示例配置 | **通过（策略与文件）/未验证（真机恢复）** | `retry_delay`+`is_transient` 两个纯函数有单测；`deploy/systemd/user/rust-ime.service`、`deploy/sway/config.d/rust-ime.conf` 在仓库里。"kill 掉输入法后按键不丢、重启恢复"要 sway |
| 7 Mock 前端自动化测试 | **通过** | `tests/mock_frontend.rs` 5 项，含真引擎+真词库的整句序列 |
| 禁止：自行绘制候选窗 | **遵守** | popup 只建 surface 并记 `text_input_rectangle`，没有任何绘制代码（`ime-ui` 本轮未动） |
| 禁止：协议回调中做耗时计算 | **遵守（走查）** | 回调体只有"翻译 → 状态机 → 发请求"，无 IO、无日志、无锁 |
| 验收：sway/Hyprland 上 foot、GTK、Qt 整句上屏 | **未验证** | 本机 GNOME 无此协议；sway 还没装上 |
| 验收：≥15 键/秒 1 分钟无丢键无乱序（`wtype` 注入） | **未验证** | 同上 |
| 验收：按键→提交 preedit P99 < 5ms（前端打点） | **未验证** | 打点方案没做 —— 需要真会话，否则数字是空的 |
| 验收：失焦/切窗/密码框场景；kill 后恢复 | **未验证** | 状态机侧三个场景有用例，真实应用侧没有 |

**阶段 6 现在能说的话**：任务 2、4、7 与两条禁止项是**有证据的通过**；任务 1、3、5、6 是
"代码到位 + 无合成器的那部分已测，真机那部分未验证"。**四条验收标准一条都没有数字**，
全都卡在同一个外部条件上：需要一个 wlroots 系合成器。要推进就一句命令：

```sh
sudo apt install --no-install-recommends sway foot wtype
```

## 15. 真机第一次插上去就抓到的 bug：抬起事件根本没进引擎（2026-10-17）

用户在嵌套 sway 里试打字，反馈两条：**看不到候选词**、**没有中英切换（习惯用 Shift 切）**。

- 候选词那条是**阶段 6 的既定范围**：Spec 原文写"暂无候选窗，用终端或日志验证候选"，
  `ime-ui` 的绘制是阶段 7，所以 popup 表面建了、上面是空的 —— 不是回归，是还没做。
- 中英切换那条**是我的 bug**，而且比"功能没生效"更严重：`state.rs::on_key` 的抬起分支
  只管转发账就 `return`，**从没调用过引擎**。而 `ime-core/src/engine.rs` 的契约写的正是
  "同一组合内的 `press`/`release` 成对出现"，阶段 3 的单击 Shift 判定（`on_bare_modifier`
  置 `shift_alone`、`on_release` 里翻转 `chinese_mode`）必须看到这一对才能成立。
  后果链：按下 Shift 被引擎吃掉（`consumed=true`）⇒ 不转发；抬起被前端拦掉 ⇒ 引擎收不到 ⇒
  `shift_alone` 永远停在 true ⇒ **切换一次都不会发生**，而且 Shift 的按下/抬起一个都没回到应用。
  顺带还有一个吞键面：中文模式下方向键的按下是直通转发的，而它的抬起会被引擎"重发当前组合"
  吃掉 ⇒ 按下转发了、抬起没转发 ⇒ 应用侧一根**永久卡住的键**。

修法（`state.rs`）：抬起也走引擎；`apply_engine_output` 里加两条口径 ——
① 引擎重发同一份 preedit 且没有 commit（典型就是抬起）⇒ 不再发一遍 `set_preedit_string`
也不凭空多一次 `commit` 生效周期；② 抬起的转发只在"这根键的按下确实转发过"时补，
平空多出来的第二个抬起不产生第二次转发。抬起不重新装自动重复（否则一次松开会变成再一次按下）。

证据（都在本轮跑出）：
- `state::tests::releases_reach_the_engine_in_pairs` —— 断言引擎看到的
  `[(BareModifier(Shift), true), (BareModifier(Shift), false)]`，改之前就失败。
- `mock_frontend::single_shift_tap_switches_between_chinese_and_english` —— **真引擎 + 真词库**：
  中文模式字母被吃掉（0 次转发）⇒ 单击 Shift ⇒ 字母原样转发（按下+抬起 2 次）⇒ 再单击切回。
- 回归：`unconsumed_key_is_forwarded_and_release_is_paired` 仍然守住"平空多出的抬起不产生第二次转发"。
- 门禁：fmt 清、`cargo clippy --workspace --all-targets -- -D warnings` 清、
  `cargo test --workspace` **207 passed / 0 failed**。

真机侧的诚实记账：sway 1.11 里我们**第一次跑通了**"manager global 在 ⇒ 建 IM ⇒ `grab_keyboard`
⇒ 收到 keymap ⇒ 建 virtual keyboard ⇒ 进事件循环"这条整链（进程常驻、日志为空）。
同一晚还免费验到 `NoKeymap` 那条降级：headless sway 没有键盘设备时，进程明确报
"等不到 keymap 事件，无法翻译键码，已放弃接管键盘"并以非 0 退出，**没有握着 grab**。
但 `wtype → sway → IME → foot → 文件` 这条**自动化**采集链还没跑通（foot 子进程/重定向问题），
所以 §14 那四条验收标准仍然是未验证，目前只有人在窗口里的手感作为线索。

## 16. 阶段 6 签字留痕（2026-10-17，用户裁定）

**结论：有条件通过。** 用户于本轮裁定"代码到位 + 无合成器那半已测"即可先签，
阶段 7 候选窗直接开工；四条验收标准的数字**不撤销"未验证"标记**，由 S6 与阶段 7/8 一起补。

签字时明确带着的记录（不是"已完成"）：

1. §14 表里那四条验收标准（sway/Hyprland 整句上屏、≥15 键/秒 1 分钟无丢键无乱序、
   按键→preedit P99 < 5ms、失焦/切窗/密码框与 kill 恢复）**全部未验证**，
   卡点是 `wtype → 输入法 → foot → 文件` 这条自动化采集链还没跑通，不是协议层已证否。
2. `loop_.rs` 里"global 存在之后"那半**在真合成器上跑通了一次**（sway 1.11：建 IM、
   `grab_keyboard`、收到 keymap、建 virtual keyboard、进循环、进程常驻），
   但**时序类行为**（合成器是否自己发 `Repeated`、vkbd 复述的 keymap 是否被接受）仍未验。
3. `surrounding_text` 是**存而不用**（留给阶段 5），不记成已兑现。
4. registry 的 `GlobalRemove` 故意没处理，靠 S5 的断线重连兜住；"global 撤了但连接没断"
   这一种没有专门用例。
5. 真机第一次插上去就抓到并修掉的吞键级 bug：**抬起事件从没进过引擎**
   （⇒ 单击 Shift 切中英永远不生效；⇒ 中文模式下方向键会让应用侧一根键永久卡住）。
   见 §15，修复带真引擎用例。

同轮附带裁定的三项：阶段 7 按三张参考 PNG **高度还原**；`popup_render` 基准跑
**debug + release 双档**（与 `engine_key` 同口径，相加才可比）；portal 的 color-scheme
读不到时**退回配置默认值（默认暗色）**。字体的**分发方式**（OFL 子集化撞上 Reserved Font
Name 条款）还开着，见 `docs/phase-7.md` §6.1 的 F1/F2/F3。
