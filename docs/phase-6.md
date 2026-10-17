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
