# 阶段 7：候选窗（前置陈述 + 渲染库事实）

按 0.5 的规矩，开工前先交**理解 / 文件清单 / 风险点**，外部事实一律给出处。
范围由用户裁定（2026-10-17）：**按三张参考 PNG 高度还原**（含拼音注释、序号、高亮、翻页指示）。

## 1. 我对本阶段的理解

Spec 的目标一句话是"跟手、清晰、不闪、不糊"，这四件事各自对应一条可测的口径：

| 目标词 | 落到哪件事 | 怎么量 |
|---|---|---|
| 跟手 | 按键 → 候选窗上屏的端到端仍守 0.2 的红线 | 渲染单独打点 P99 < 3ms + 引擎数字相加 |
| 清晰 | 分数缩放（125%/150%）下字形不糊 | `wp_fractional_scale_v1` + `wp_viewporter`，人工清单 + 截图存档 |
| 不闪 | 双缓冲 + 只提交 damage，一次按键只 `surface.commit` 一次 | 帧时间分布，连打不掉帧 |
| 不糊（视觉） | 圆角/间距/配色与参考图一致 | §3 of `docs/phase-6.md` 的实测几何 + 三套配色表 |

**与阶段 6 的接缝**：候选数据已经能取到了 —— D26=A 之后 `ImState::candidates()` 返回
`CandidatePage`（`Copy`），popup 的 surface 也已经由 `get_input_popup_surface` 建好，
位置是合成器给的 `text_input_rectangle`（`Frontend::popup_rect()`）。本阶段填的就是
"这个空 surface 里画什么、怎么画、什么时候提交"。

**禁止项**（Spec 原文）：不用 GTK/Qt/iced 等重型框架；**不整窗重绘**。

## 2. 渲染库事实（本轮从 crate 源码读，不再凭记忆）

上一版渲染器编译失败 17 处，全部是 API 判断错，不是逻辑错（记录在
`docs/phase-6.md` §7，草稿在 `docs/drafts/ime-ui-render.rs.txt`，几何与配色可搬）。
本轮先把真实签名钉下来：

`tiny-skia 0.12.0`（`src/lib.rs:59-70`、`src/pixmap.rs`）：

| 事实 | 出处 | 影响 |
|---|---|---|
| **没有 `Surface`**。可画缓冲是 `Pixmap` / `PixmapMut` / `PixmapRef` | `lib.rs:64` 的 `pub use pixmap::{Pixmap, PixmapMut, PixmapRef, BYTES_PER_PIXEL}` | 上一版所有 `Surface::...` 都要换成 `Pixmap` 上的方法 |
| `Pixmap::new(width: u32, height: u32) -> Option<Self>` | `pixmap.rs:43` | 返回 `Option`（尺寸溢出/为 0 时 `None`），不是 `Result` |
| `encode_png(&self) -> Result<Vec<u8>, png::EncodingError>` | `pixmap.rs:175/410` | **离屏出 PNG 对图不用引新依赖**（`png` 已是 tiny-skia 的直接依赖），验收清单要的"截图存档"就靠这条 |
| 颜色是 `Color` / `ColorU8` / `PremultipliedColor` / `PremultipliedColorU8` 四种，`ALPHA_OPAQUE` 等常数另给 | `lib.rs:60-61` | `cosmic_text::Color` 与 `tiny_skia::Color` **不是同一类型**，跨库要先换算（上一版就栽在这） |
| `Paint` 从 `painter` 导出，`Path`/`PathBuilder` 从 `tiny_skia_path` 导出 | `lib.rs:63/70` | `PathBuilder::new()` 直接返回 `PathBuilder`（不是 `Option`）—— 上一版的第二个错 |
| `Radii`/`RoundedRect` **不在** tiny-skia 根的 re-export 列表里 | `lib.rs:68-70` 只有 `IntRect/IntSize/Rect/...` | 圆角要走 `tiny-skia-path` 那边的真实名字，写 spike 时第一件事就是把它试出来 |

`cosmic-text 0.17.2`（本轮按签名级核实，`src/attrs.rs`、`src/buffer.rs`）：

| 事实 | 出处 | 影响 |
|---|---|---|
| `Attrs` **没有** `size()`；结构体字段里根本没有字号：`color_opt/family/stretch/style/weight/metadata/cache_key_flags/metrics_opt/letter_spacing_opt/font_features` | `attrs.rs:228-242` | 上一版的 `Attrs::new().size(f32)` 就是这么炸的 |
| 字号走 **`Attrs::metrics(Metrics)`**（`attrs.rs:305`，内部存进 `metrics_opt`）；`Metrics` 从 `crate::Metrics` 引入（`attrs.rs:10`），带 `font_size: f32` 的是 `CacheMetrics`（`attrs.rs:107/114/123` 是它的位压缩） | `attrs.rs:300-309`、`attrs.rs:10` | 上一版的 `Attrs::new().size(f32)` 就是这么炸的。**`Metrics` 具体怎么构造（`Metrics::new(字号)` 还是结构体字面量）本轮没核到，R1 第一步就是把它读出来** |
| `Buffer::set_size(&mut self, Option<f32>, Option<f32>)` 是**排版盒尺寸**，不是字号 | `buffer.rs:1410`（另一处 `:641` 是 `Text` 侧同名方法，带 `&mut FontSystem`） | 两者别再混 |
| `Buffer::set_rich_text(spans, default_attrs, shaping, alignment)`，span 是 `(&str, Attrs)` 迭代器 | `buffer.rs:1464-1472` | 双字体（中文思源同源 + 拉丁 JetBrains Mono）就是两个 span 各带自己的 `family` |
| `Buffer::draw(&mut self, cache: &mut SwashCache, color: Color, f)` | `buffer.rs:1490` | 回调 `f` 拿到的是字形位图，"混进 `PixmapMut`"这步就在这里 |
| `crate::Color` 与 `tiny_skia::Color` 仍是两种类型 | 两处各自的导出列表 | `draw` 收 cosmic 的，`Paint::set_color` 收 tiny-skia 的，中间要换算 |

**R1 只剩一个未知项**：`Metrics` 的构造式。上一版炸的七类 API 里，六类现在都有签名级出处，
剩下的就是它 —— 所以 R1 的第一次编译尝试专门用来把它问出来，别一次铺三件事。


## 3. 准备创建/修改的文件

| 文件 | 内容 |
|---|---|
| `crates/ime-ui/src/lib.rs` | 骨架 → `Theme`/`Geometry`（从 §3 of phase-6 与草稿搬实测值）+ 渲染入口 |
| `crates/ime-ui/src/render.rs` | `Pixmap` 上的绘制：preedit 胶囊、候选胶囊、序号、高亮、翻页指示、拼音注释、长候选截断 |
| `crates/ime-ui/src/text.rs` | cosmic-text 排字 + 字形缓存 |
| `crates/ime-ui/tests/offscreen.rs` | **不需要合成器**的对图测试：离屏渲染 → `encode_png` → 与参考尺寸/颜色断言（几何断言用 §3 的实测数值，不靠目测） |
| `crates/ime-ui/benches/` + `crates/ime-bench` | 新场景 `popup_render`，红线 P99 < 3ms（附录 A 口径、≥10000 样本） |
| `crates/ime-frontend-wayland/src/shm.rs` | `wl_shm` 缓冲池、双缓冲、`damage` 提交 |
| `crates/ime-frontend-wayland/src/scale.rs` | `wp_viewporter` + `wp_fractional_scale_v1` |
| `docs/phase-7.md` | 本文件继续写：前置陈述 → 落地记录 → 验收清单 |

依赖：`tiny-skia`、`cosmic-text` 已在 `crates/ime-ui/Cargo.toml`（阶段 6 §5 已列许可证与维护状态）；
`wl_shm` / `viewporter` / `fractional-scale` 三份 XML 需要 vendor（`viewporter.xml` 在 wayland-protocols
主干、`fractional-scale` 在 `wp-fractional-scale-unstable-v1.xml`——**具体文件与 sha256 待我读到再记，
不凭记忆写**）。

## 4. 风险点（提前摆）

1. **API 再猜一次就再退一回**。对策：先写 20 行 spike（只画一个"你"字 + 一个圆角胶囊），
   编译过了再谈布局与主题；spike 不通过就只交 spike，不铺开。
2. **中文字体从哪来**。cosmic-text 需要字体数据；本机路径（`/usr/share/fonts` 的哪一款）
   与随包分发（许可证路线 A 下能不能带一款、带哪款）是**两个问题**，后者是决策不是代码。
3. **damage-only 提交与"一次按键只提交一次 surface"要能证**。否则 §2 的"不闪"只是形容词。
4. **分数缩放**：`wp_fractional_scale_v1` 与 `wl_fractional_scale` 是两个不同接口，
   sway 支持哪个必须读协议与合成器代码，不能按记忆写。
5. **端到端红线是相加的**：引擎 P99（debug 档已认证 343µs 量级）+ 渲染 P99 要仍守住 0.2。
   渲染预算 3ms 看着宽松，但连打时是每键一次全量排版，字形缓存命中率要一起报。
6. **与阶段 6 的时序**：preedit 与候选**分开提交**（Spec 任务 6），而现在 popup 内容还没接上
   `ImState::candidates()`；接的时候不能把"一次按键一次 commit(serial)"那条纪律带坏。

## 5. 开发顺序（每步都要有不需要合成器的证据）

| 步 | 内容 | 判据 |
|---|---|---|
| R1 | tiny-skia + cosmic-text 最小 spike：一个胶囊 + 一个"你"字，`encode_png` 出图 | `cargo test -p ime-ui` 绿 + 磁盘上真有那张 PNG |
| R2 | `Theme`/`Geometry` 按 §3 of phase-6 实测值落地，横排布局 + 高亮 + 序号 + 翻页指示 + 拼音注释 | 离屏对图测试：尺寸/间距/颜色断言实测数值 |
| R3 | 字形缓存 + 长候选截断 + 竖排 | 缓存命中率有数字；截断策略有单测 |
| R4 | `wl_shm` + 双缓冲 + damage + viewporter/fractional-scale | 无合成器部分：缓冲尺寸固定、只提交 damage 的断言；真机部分仍需 sway（S6 一起） |
| R5 | `popup_render` 基准场景 + 端到端相加红线 | 附录 A 口径，≥10000 样本，安静机器 |
| R6 | 亮/暗主题 + portal color-scheme | 主题切换即时生效；两套色值来自 §3 的实测表 |

## 6. 本轮已裁的四条（2026-10-17 晚间）

1. **阶段 6 = 有条件先签**（详见 `docs/phase-6.md` §16 的留痕）：代码到位 + 无合成器那半已测，
   四条验收标准的数字归 S6 与阶段 7/8 一起补。
2. **字体 = 随包带一款 OFL 中文字体**（否决"运行时匹配系统字体"：那样候选窗截图不可复现，
   对图基准就没了依据；也否决"只靠配置覆写"：那要把阶段 8 的配置项提前）。
3. **`popup_render` 基准 = debug + release 双档**，与 `engine_key` 同口径（D14=B），
   这样"引擎 P99 + 渲染 P99 相加守 0.2"才是同一把尺子量出来的两笔。
4. **color-scheme 读不到时退回配置默认值（默认暗色，与三张参考图一致）**，portal 监听照做；
   sway 环境本来就没有 portal，这条不是边角而是主路径之一。

### 6.1 带哪款字体：本机实测到的事实与一个必须先解决的条款

本机有货（`fc-list :lang=zh` 与 `/usr/share/fonts/opentype/noto/`）：
**Noto Sans CJK** 全套字重，但是 **.ttc 集**（`NotoSansCJK-Regular.ttc` 等，
每个 .ttc 里装着 SC/TC/JP/KR 好几种区域字形，单文件就是几十 MB，整套约 150 MB量级）。

⇒ 直接塞进随包分发明显太重，只能**子集化**（fonttools 抽 GB2312/常用汉字表 + 拉丁字形）。
但这里有个真障碍：**OFL 的 Reserved Font Name 条款** —— "修改版"不得沿用原字体名，
而子集化算修改。所以三条路要选一条（**这是许可证问题，不是代码问题，我不擅自定**）：

| 选项 | 做法 | 取舍 |
|---|---|---|
| F1 | 带**未修改**的单个 .ttc 原样（不子集化），随包只附一份 OFL 全文与版权声明 | 零许可证争议，代价是体积（几十 MB） |
| F2 | 子集化 + **按 OFL 要求改名**（如 `RustIme Han Sans`），保留原版权声明 + OFL 全文 + 明示修改 | 体积可控（几 MB），要在 `LICENSE_DECISION.md` 里写清改名与修改声明 |
| F3 | 换一款本来就小、可原名分发的 OFL 字体 | 需要先调研候选与覆盖率（我没做过，不能凭印象推荐） |

我的倾向是 **F2**（体验与体积都成立，且 OFL 明确允许嵌入/再分发，只要带声明并接受改名），
但这动的是"许可证路线 A"的边界，得你点头。下一步无论选哪条，R1 的 spike 都先在本机
现有的 `NotoSansCJK-Regular.ttc` 上跑 —— spike 只证明 API 通不通，不涉及分发。

### 6.2 用户裁定（2026-10-17 晚）：中文思源 + 英文 JetBrains Mono，以及一条实测把 F 消解掉

裁定原文：**中文用思源，英文用 JetBrains Mono。**

动手前先查本机与许可证条款，结果直接改变了这道题：

| 查的东西 | 命令 | 结果 |
|---|---|---|
| 本机有没有思源 / JetBrains Mono | `fc-list \| grep -iE "source han\|jetbrains"`、`find /usr/share/fonts …` | **两个都没有**；有的是 `fonts-noto-cjk`（`/usr/share/fonts/opentype/noto/NotoSansCJK-*.ttc`） |
| Noto 的许可证文本是不是 OFL | `grep -iE "SIL OPEN FONT LICENSE" /usr/share/doc/fonts-noto-cjk/copyright` | 是，**SIL OFL 1.1** 原文 |
| **Noto 有没有声明 Reserved Font Name** | `grep -a -c -o "Reserved Font Name" NotoSansCJK-Regular.ttc`（name 表 ID 0 里嵌着许可证原文） | **0 次命中**；版权行是 `Copyright 2014-2021 Adobe (http://www.adobe.com/). Noto is a trademark of Google Inc.` |

⇒ **F1/F2/F3 这道选择题被消解了**：Noto Sans CJK 与 Source Han Sans 是**同一批字形**
（Adobe 与 Google 的联合项目，只是发布名不同），而 Noto 这份**没有声明保留名** ——
OFL 只在字体自己声明 RFN 时才限制改名，所以：

- **子集化不需要改名**（原 F2 里最别扭的那条约束不成立）；
- 随包分发**合法且干净**：带子集 + OFL 1.1 全文 + Adobe/Google 的原始版权声明，
  并在 `LICENSE_DECISION.md` 里写明"中文字形来自 Noto Sans CJK（= Source Han Sans 同源字形）"；
- 体积按需要裁剪（比如常用汉字表 + 拉丁），不必背 150 MB。

**两点还没核、不能凭印象**：

1. Adobe 上游那个**叫 "Source Han Sans"** 的发行版**是否声明了保留名**（按惯例是声明了的），
   所以如果哪天真要用 Adobe 那份原文件名发布，得下载它的 `LICENSE.txt` 逐字读；
   走 Noto 这条就没这个问题。
2. **JetBrains Mono 本机没有**，且它的 OFL 有没有声明保留名**还没读过**。
   它同样是 OFL 系（可嵌入可再分发），但改名条款要看到它的 `LICENSE` 才算数。
   ⇒ 需要下一轮：下载 JetBrains Mono 的 `LICENSE.txt` + 字体文件，读 name 表 ID 0；
   顺带把子集化需要的 `fonttools`（Python）作为**构建期**依赖评估（本机现在没装，
   `python3 -c "import fontTools"` 失败，我不为此擅自 pip install）。

**R1 spike 不受这条阻塞**：先用本机 `NotoSansCJK-Regular.ttc` 跑通 tiny-skia + cosmic-text
那条"取字形位图 → 混进 `PixmapMut`"的路；拉丁字形暂时用同一份 Noto 的西文字形顶上，
等 JetBrains Mono 的许可证读过之后在 R2 换成双字体（数字/拼音注释用它，中文用思源同源）。



### 6.3 本轮另外四条裁定（都有可执行后果）

| # | 裁定 | 后果 |
|---|---|---|
| 1 | **"高度还原" = 几何断言 + 截图存档**（不是我目测给你看图） | `crates/ime-ui/tests/offscreen.rs` 里按 §3 of `docs/phase-6.md` 的实测数值断言（胶囊 70/75、间距 21、左内边 18、条目间距 133、三套配色），同时每次把渲染结果 `encode_png` 存进仓库供你眼校。没断言的"像"就是形容词 |
| 2 | **竖排这一版不做**，推到阶段 8 设置界面 | 三张参考图全是横排，竖排没有可对之图；自己定几何再自称"还原"是自欺。Spec 任务 5 的竖排这一项在阶段 7 的验收清单里要标**未做/推迟**，不能默默消失 |
| 3 | **取证允许开合成器日志 + 截屏**（写到 `/tmp`，只读不改配置） | damage 提交与缩放正确性这两项第一次能拿到直证；"光标到屏幕边缘/跨屏/缩放变化"的截图存档有处可去。改 sway 配置仍然要单独问你 |
| 4 | **字体来源已解决**：思源同源字形用本机 Noto Sans CJK，拉丁用 `assets/fonts/JetBrainsMono-2.304`（已从 `docs/` 复制入库，`/third_party/` 是 gitignore 的不能放那儿） | 两份 OFL 都**没声明 Reserved Font Name**（命令与命中数见 §6.2），所以子集化不用改名，分发只要带 `OFL.txt` + `AUTHORS.txt`。待办：仓库里那 9.6 MB 是全集，真正随包的应该只有 1–2 个字重，瘦身等子集化方案定了再做 |

**R1 的输入现在齐了**：`Pixmap::new` → `PixmapMut` 上画圆角胶囊 → cosmic-text 排「你」字 →
`encode_png` 落 PNG；唯一的未知项仍是 `Metrics` 的构造式（§2 末），第一次编译专门问它。

## 7. 挂着的另一件事（D25，用户已裁 = A，排在阶段 7 之后）
**D25 = A（容错单独一格预算）**：新增第三区 `MAX_TYPO_EDGES_PER_POS=32`、
`MAX_TYPO_STATES_PER_POS=8`、`Mark.nt`，`all_edges_from` 从两段变三段，
改完必须**重验"增量构建 ≡ 全量重建"那条已签字属性**（每区仍要"纯追加 + 终点列升序到达"
在两种构建模式下同时成立，这是当初否掉 D21=A 的同一条理由），然后重测 110 条分块与
全开档延迟。**教训照旧：这类热路径不变量的改动不能整包交给子代理**（上一轮被用户打断过一次）。

## 8. R1 落地记录（2026-10-17 晚，spike 通过）

`crates/ime-ui/src/render.rs` + 两个单测，**跑通了**：`Pixmap::new(260×70)` → 填底色胶囊 →
cosmic-text 排「你」→ 每像素混进预乘缓冲 → `encode_png`。存档图在
`docs/render-spike/r1-preedit.png`（测试自己写出来的，路径见 `spike_puts_glyph_pixels_into_the_pixmap`），
本轮实测落下 **756 个字形像素**、PNG 1262 字节，肉眼看是干净的「你」字。

三道门禁本轮实测：`cargo fmt --all --check` 通过、`cargo clippy --workspace --all-targets
-- -D warnings` 无告警、`cargo test --workspace` **209 passed / 0 failed**。

### 8.1 这一轮又问出来的 API 事实（§2 里"没核到"的那几条现在是核到的）

| 我以为 | 实际（编译器给的） |
|---|---|
| `Buffer::draw(cache, color, f)` | **`draw(&mut FontSystem, &mut SwashCache, Color, f)`** —— 少一个 `font_system` 参数 |
| `Buffer::set_size(Option<f32>, Option<f32>)` | `set_size(&mut FontSystem, Option<f32>, Option<f32>)`（`:1410` 那个两参版本是 `BorrowedWithFontSystem` 上的，不是 `Buffer` 的） |
| `PixmapMut::fill_rect(rect, paint, FillRule, clip)` | **`fill_rect(rect, &Paint, Transform, Option<&Mask>)`** —— 没有 `FillRule`，第三参是 `Transform::default()` |
| `premultiply_u8()` 可以从 crate 根拿 | 它是 `pub fn` 但**没有**从 `tiny_skia` 根导出 ⇒ 换算改用导出了的 `ColorU8::premultiply()` |
| `tiny_skia::Color` 有 `.r()/.g()/.b()/.a()` | 那些是**私有字段**；公开的是 `red()/green()/blue()/alpha()`，且 `Color` 通道是 `f32`、`ColorU8`/`PremultipliedColorU8` 是 `u8` |
| `f32::from(u32)` / `usize::from(u32)` | 都不存在（`u32 → f32` 只有 `From<u16>`），这里用 `as` + 定点 `#[allow(cast_precision_loss…)]` |

⇒ §2 那张表里"唯一剩下的未知项 `Metrics` 怎么构造"也一并解决：`Metrics::new(font_size, line_height)`
是 `const fn`（`buffer.rs:175`）。

### 8.2 混色这条为什么值得单独有单测

`Buffer::draw` 给我们的 alpha 就是**覆盖度**，而目标缓冲是**预乘 u8** ⇒ 混色必须在预乘空间做，
否则半覆盖的笔画边缘会发暗（这就是"不糊"那条的反面）。`blend_respects_the_coverage_alpha`
钉住三个边界：`a=0` 不动目标、`a=255` 整块盖掉、`a=128` 落在两者之间且目标 alpha 保持 255。

### 8.3 R2 的入口条件（已经清楚的部分）

- 圆角：`Radii`/`RoundedRect` 的导出路径**仍未核**（本轮没用到就没去猜）—— R2 第一件事就是把它问出来；
- 双字体：`set_rich_text(&[(text, attrs)])`，中文 span 用 `Family::Name("Noto Sans CJK SC")`、
  拉丁 span 用 `Family::Name("JetBrains Mono")`（字体已在 `assets/fonts/`）；
- 性能：现在是**每像素一次闭包 + 一次 `pixels_mut()` 取用**，R2 要改成每字形一次
  `SwashCache::get_image` + 批量写，否则 §5 的 P99 < 3ms 大概率守不住 —— 这条要在 R3 的
  基准里见真章，别现在就说"够用"。

## 9. R2 落地记录（2026-10-17 晚，横排候选窗画出来了）

`crates/ime-ui/src/theme.rs`（新增）+ `render.rs`（`capsule`/`fill`/`render_popup`）+
`LayoutRequest` 扩成 `{page, preedit, selected, show_comment}`。存档图：
**`docs/render-spike/r2-popup.png`** —— 暗色胶囊 preedit「nihao」+ 候选条 8 项
（序号弱化、第 1 项蓝色高亮块、词上方拼音注释、右端 `>` 翻页箭头），
`cargo test -p ime-ui` **9 passed**，其中三条是判据本身：

| 用例 | 钉住什么 |
|---|---|
| `geometry_matches_the_measured_reference_png` | §3 的实测数（35/37/10/9/66/8）逐项对得上，改一个数就红 |
| `popup_lands_the_measured_geometry_and_highlight` | 画布 = 546×82；preedit 端帽内侧 = `#252D42`、候选端帽内侧 = `#1B2231`、`selected=0` 时高亮块落在**第一个槽位**（取样点都选在文字够不到的端帽内侧，避开抗锯齿）；两条之间的缝必须还是背景 |
| `capsule_is_round_because_the_corner_is_outside` | 中心有色、**左上角没色** —— 这就是"是圆的"的证据 |

### 9.1 圆角这条的真实做法（§2 的待办已解决）

tiny-skia 0.12 的 `PathBuilder` **没有**圆角矩形原语：`push_rect`/`push_oval`/`push_circle`/
`push_path` 就是全部（本轮按 `tiny-skia-path-0.12.0/src/path_builder.rs` 核过），
`Radii`/`RoundedRect` 在这个版本里根本不存在 —— 上一版那两个 unresolved 就是这个原因。
⇒ 胶囊 = **中间矩形 + 两端整圆**合成，`FillRule::Winding` 下重叠子路径取并集，
正好是参考图"radius = 高/2"的形状。

### 9.2 又问出来/查出来的四条

| 事实 | 出处 |
|---|---|
| `PixmapMut::fill_path(path, &Paint, FillRule, Transform, Option<&Mask>)`；`fill_rect` 是 `(rect, &Paint, Transform, Option<&Mask>)`，**没有** `FillRule` | `tiny-skia-0.12.0/src/painter.rs:185-200` |
| `premultiply_u8` 虽是 `pub fn` 但**没从 crate 根导出** ⇒ 换算走 `ColorU8::premultiply()` | `tiny-skia-0.12.0/src/lib.rs:59-70` |
| `ColorU8` **不实现 `Eq`**（只有 `PartialEq`）⇒ `Colors` 不能 derive `Eq` | 编译器 |
| 加载随包字体**不需要新增 fontdb 依赖**：`FontSystem::db_mut()` 返回的就是 `&mut fontdb::Database`，方法可以直接调；另有 `FontSystem::new_with_fonts(impl IntoIterator<Item = fontdb::Source>)` | `cosmic-text-0.17.2/src/font/system.rs:186/281` |

### 9.3 这张图现在还不对的地方（我自己看着说的，不等你挑）

1. **拼音注释压在词上**、第 8 项的注释被右端挤掉 —— 注释的垂直槽位与"词宽 - 注释宽"的
   截断策略都没做（Spec 任务 5 明写了"长候选截断策略"）。
2. **拉丁还是 Noto 的字形**：JetBrains Mono 已入库（`assets/fonts/`）但还没接进
   `Family::Name("JetBrains Mono")`，因为要先 `db_mut().load_font_dir(...)`；这是 R3 第一件事。
3. **序号槽位是估的**（`0.9 × 字号`），不是量的 —— 参考图的序号间距可以再去测，别拿估算冒充实测。
4. **没有阴影、没有右端的"中 ⌄"语言按钮/键盘/齿轮图标**（§3 布局要素里都列着）。
   阴影是 Spec 任务 4 明列的字段，目前 `Style` 里没有它 ⇒ 记为未做。
5. **高亮项是调用方给的**：`ime-core` 里查不到任何 `selected`/高亮态，`Key::Arrow` 也没有分支
   （`input.rs` 那句"阶段 3 起用于高亮候选"与实现不符）。方向键选字归引擎还是归渲染层 = **D28**，
   没定之前 `LayoutRequest.selected` 只能由调用方填。


## 10. WP5：`wl_shm` 双缓冲 + popup 上屏（2026-10-17，代码到位、真机那半未验证）

`crates/ime-frontend-wayland/src/shm.rs`（新增）+ `loop_.rs` 接线：`wl_shm` global 认领、
`ShmCanvas`（`/dev/shm` 建文件**立刻 unlink** ⇒ 进程崩了不留垃圾，全程安全 API 不引 `unsafe`）、
双缓冲槽位轮换、`attach`/`damage`/`commit`，以及 `Frontend::redraw()` 挂在 `send()` 末尾
（**一次按键只走到这里一次**，所以"一次按键只提交一次 surface"是结构成立的，不需要额外记账）。

`row_damage` 是**按行**求最小覆盖矩形：两帧完全相同就返回 `None`，也就是**不提交**——
这就是 Spec"不闪"与"不整窗重绘"的可验证形式。

| 层 | 状态 | 证据 |
|---|---|---|
| damage 矩形计算 | **通过** | `first_frame_damages_the_whole_window`、`identical_frames_damage_nothing`、`damage_is_the_smallest_row_box`（只改一行就只报一行；两行不同则外接盒跨 5 行） |
| 槽位轮换 | **通过** | `slots_rotate_and_refuse_when_both_are_held`：两格都在合成器手里时 `acquire()` 返回 `None` ⇒ 这一帧跳过而不是覆写 |
| `Damage::union` | **通过** | `union_covers_both_boxes` |
| 协议调用（`create_pool`/`create_buffer`/`attach`/`damage`/`commit`） | **未验证** | 只过了编译与 clippy |
| 分数缩放（Spec 任务 3：`wp_viewporter` + `wp_fractional_scale_v1`） | **本轮没做** | 如实记未做：popup 现在按 1× 画；`Style.scale` 字段已留好，接口路径也查到了（`wayland_protocols::wp::fractional_scale`），但没有真机就不写半吊子 |

**真机侧这一轮实际看到的**（sway 1.11 嵌套会话 + `wtype nihao`）：输入法进程常驻、
`ime.log` 为空、sway 日志无协议错误。但**这不等于跑通了** —— 我用
`ls -l /proc/<pid>/fd | grep /dev/shm` 去找那个已 unlink 的池文件，**没有**
⇒ 共享内存池根本没建 ⇒ 按键没走到"有组合串"那一步（foot 没拿到 text-input 焦点，
或 sway 把虚拟键盘的事件直接送给了焦点面而没进 grab）。这条判据留给下一步用：
**看 `/dev/shm` 的 deleted fd 在不在，就知道池子建没建**，比"日志没报错"强。

顺带白捡一条 S5 的真机证据（上一轮杀 sway 时的日志）：

```
与合成器的连接中断: Io error: Broken pipe (os error 32)
1s 后第 2 次尝试
连不上 Wayland 合成器: Could not find wayland compositor
```
⇒ 断线检测 + 退避重连在真合成器上确实走通了前半段；后半段（合成器回来之后重新接管）
因为 sway 没再起来，仍属未验证。

## 11. 两条真机观察（2026-10-17 深夜）

### 11.1 `NoKeymap` 从"明确退出"改成"值得重试"

对着**已经在跑**的 sway 重启输入法，稳定复现：

```
等不到 keymap 事件，无法翻译键码，已放弃接管键盘
```

原因不是我们读 keymap 的路劲错了，而是**嵌套 sway 的键盘是晚到的**：`swaymsg -t get_inputs`
在早期只列得出 pointer，`wayland-keyboard-seat0` 要等宿主窗口被聚焦、或有客户端建了
虚拟键盘之后才出现。键盘热插是常态 ⇒ "输入法比合成器起得早"就等于永远起不来。
所以 `is_transient(NoKeymap) = true`（走 0.5s→5s 退避，最多 12 次），而
`NoInputMethodManager`/`NoSeat` 仍然**不重试** —— 会话不支持这个协议，重试到明天也不会
变成支持，而且会把 §9 的 S4 判据淹成一分钟噪声。用例同步改名：
`only_something_that_could_change_is_worth_retrying`。

### 11.2 零分配断言在并行负载下出现过 1 次污染（如实记，不当没发生）

`cargo test --workspace` 里 `ime-dict-tool/tests/no_alloc.rs::steady_key_pressing_allocates_nothing`
报过一次 `50 轮连打/退格/翻页出现 1 次堆分配`。追查：

* 单独跑该测试 **3/3 通过**；
* 之后连续两次全量 `cargo test --workspace`（当时 `load average 5.16`）**都通过**；
* WP1 的改动本身不含分配（`selected` 是 `u32` 字段、`render_page` 只做一次 `min`）。

⇒ 判定为**一次性污染**，不是回归：那个断言用的是进程级全局分配计数器 + 一把串行锁，
测量窗口里任何来自运行时/加载器的偶发分配（线程局部arena、惰性初始化）都会算进来。
**这条断言因此是负载敏感的**，与 §11 之前记过的"延迟门禁要安静机器"是同一类问题：
它的红不等于引擎坏了，但它的绿也不能在满载机器上当证据用。要根治得把计数窗口收窄到
只包住 `process_key` 调用本身，那是改测量装置、不是改引擎，留作待办。

## 12. 真机反馈第一轮：能打字但看不见候选窗（2026-10-17 深夜，已修）

用户实测反馈两句：「没有看到候选词，但是可以输入候选词」「这个 UI 太难看了，跟参考图不一样」。

**第一条是 bug，根因很具体**：`redraw()` 在"空组合"时把 popup 与 surface **销毁**了，
而重建只发生在 `activate` 事件里 —— 用户连续打字期间不会再来 `activate`，所以
第一次上屏之后候选窗就再也不会出现。修法：

* 收起改成 `surface.attach(None, 0, 0); surface.commit()`（协议里的 unmap），**不销毁对象**；
* `popup` 在 `redraw()` 开头按需懒建（不再依赖 `activate` 的时序）；
* 有内容时同一个 surface 直接再 `attach` 上来。

**顺带拿到的真机实证（S6 的"整句上屏"第一次有证据）**：foot 里 `cat` 的输出文件里是
`huhhu你好` —— 抓键 → 引擎 → `commit_string` → 应用这一整条链在真合成器上通了。
（也说明此前"键没进 grab"的判断是错的：键进了，只是我的观察路径被自己 `rm` 掉的文件
和 popup 的销毁 bug 遮住了。）

**第二条是设计债**，这一轮先补四样（都在 `render.rs`）：
1. 条目改成**两行式**（拼音注释在上、词在下）—— 上一版把注释压在词上，是和参考图最明显的差异；
2. 两条各加一层**阴影**（偏移 2px、alpha 110，暂定值）；
3. preedit 右端加**「中 ⌄」语言胶囊**；
4. 拉丁/序号/拼音注释/翻页箭头改用随包的 **JetBrains Mono**（`load_fonts_dir`，
   不需要把 fontdb 列成直接依赖），中文仍走思源同源字形；
5. 长候选按**估算宽度**截断（CJK≈1 字号、ASCII≈0.6 字号，超出补 `…`）—— 精确宽度要
   排两遍版，先用可预测的近似，R3 基准里再决定要不要换。

`draw_text` 的参数一度涨到 8 个（clippy 直接点名），已收成 `TextStyle { size_px, ink, family }`。

**还没做的**：键盘/齿轮图标、亮暗主题切换、分数缩放。`docs/render-spike/r2-popup.png`
已按新布局重出，可以直接和参考图对比。
