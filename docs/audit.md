# 阶段 0 审计与基线（2026-11-28）

对应 Spec：`pinyin-ime-next-spec..md` §3。
本文只记录**当前代码与实测**；历史阶段的设计取舍见 `docs/phase-1..9.md`，前端验收数据见
`docs/test-report.md`。凡是没在本轮重跑的数字，都标了来源与日期。

环境：Intel i3-8100 / 4 核 / 7.3 GiB；Ubuntu GNOME Wayland 宿主；rustc 1.99.0；
嵌套 headless **sway 1.11**（pixman）+ foot 1.25 作为被输入应用。
本轮基准跑在 load average ≈ 2.7 的机器上，绝对值只证量级；P99 门禁仍以 `scripts/ci.sh` 的同机比值为准。

## 1. 模块图与接口边界

```text
键盘（zwp_input_method_v2 keyboard grab）
  │
  ▼
ime-frontend-wayland
  ├─ state.rs    协议状态机：activate/deactivate/surrounding/serial/done 双缓冲
  ├─ loop_.rs    事件循环、wl_shm 双缓冲、popup、缩放、指针、热重载、断线重连
  ├─ keysyms.rs  evdev+8 → xkb keysym → ime_core::Key
  └─ shm.rs      共享内存池（2 × plane）
  │  ImState::on_key(KeyInput) → Vec<Request>；Request::{SetPreedit, Commit, ForwardKey}
  ▼
ime-core（不依赖任何显示/协议/GUI crate，CI 有架构守卫）
  ├─ engine.rs       ImeEngine trait：process_key / reset / mode
  ├─ input.rs        KeyEvent、Key、Modifiers（前端唯一输入类型）
  ├─ output.rs       EngineOutput、Preedit
  ├─ candidate.rs    Candidate / CandidatePage（前端唯一候选类型）
  ├─ dict.rs         .ridx mmap 只读加载（冷加载 O(1)）
  ├─ prefix.rs       KeyPrefixes（整词/简拼前缀集合，启动时构建）
  ├─ segment.rs      拼音切分（含非法串）
  ├─ lattice.rs      音节格、增量构建、边/状态预算
  ├─ search.rs       Viterbi + beam
  ├─ score.rs        代价模型（词频、切分点、模糊惩罚）
  ├─ fuzzy.rs        模糊音表（8 组可分别开关）
  ├─ typo.rs         受限编辑距离容错（换位/邻键/漏打）
  ├─ bigram.rs       上下文模型（已实现，实测负收益，默认不装配）
  └─ engine_impl.rs  PinyinEngine：按键分派 + 候选生成
  │  EngineOutput { consumed, preedit, candidates, commit }
  ▼
ime-frontend-wayland::Redraw → ime-ui
  ├─ theme.rs   theme.toml token（深浅两套）
  ├─ layout.rs  纯几何、命中测试、宽度自适应
  ├─ render.rs  双胶囊、渐变高亮、投影、动效
  ├─ text.rs    cosmic-text 排版 + 字形缓存
  └─ svg/icons.rs
  → tiny-skia Pixmap → wl_shm → zwp_input_popup_surface_v2

旁路进程：
  ime-config     Config 解析/查找/热重载 watcher/portal 配色
  ime-settings   设置进程（当前仅打开 theme.toml，GUI 未实现）
  ime-preview    离线出 PNG + 渲染基准
  ime-bench      延迟采集、场景门禁
  ime-dict-tool  YAML → .ridx（构建期）
  ime-frontend-ibus  IBus 前端骨架（GNOME/KDE 回退通道未实现）
```

数据规模（`build/zh-rime-ice-report.txt`）：937,467 词条、788,491 拼音键、284,933 简拼键、
54,713 单字读音对；`.ridx` **38,209,658 B（38.2 MB）**。

前端与核心只有两处接缝：`ime_core::{KeyEvent, EngineOutput, CandidatePage, InputMode}`；
协议、渲染、配置都不进 `ime-core`。模糊音/容错/简拼/上下文模型都通过 `attach_*` 显式装配，
不装配时行为与阶段 3 逐比特一致（见 §6 装配契约）。

## 2. 测试现状（2026-11-28 全量跑）

命令：`cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`

结果：**fmt/clippy 全清；268 passed / 0 failed**（日志 `build/gate-2026-11-28.log`，RC=0）。

| crate | 用例数 | 覆盖的关键点 |
|---|---:|---|
| ime-core（单测） | 68 | 音节表、InlineStr、切分、格/边预算、搜索、代价、模糊、容错、状态机 |
| ime-core（集成） | 64 | `engine` 33、`golden` 7、`fuzzy_golden` 6、`lattice` 7、`search` 7、`no_alloc` 2、`prefixes` 2、`roundtrip` 1、`fuzz_keys` 1 |
| ime-dict-tool | 21 | 8 单测 + 13 个真实词库 bigram 往返/拒绝错配 |
| ime-frontend-wayland | 43 | 37 状态机（serial/done/成对转发/失焦收窗/选词索引）+ 6 个 Mock 前端整链 |
| ime-ui | 37 | 36 布局/命中/裁剪/透明度/缩放 + 1 像素基线（深/浅 0 像素差） |
| ime-config | 9 | TOML roundtrip、auto 回退、显式深浅、透明度、键位、watcher |
| ime-bench | 21 | 采集器、场景、门禁、报告 |
| ime-settings | 2 | 配置文件名与致谢文本 |
| ime-frontend-ibus | 1 | 骨架可构造 |
| ime-preview | 0 | 由 `--bench` 手跑，无断言 |

Spec 点名的三类关键测试**已有**：拼音切分（`segment`/`lattice`/`fuzz_keys`）、
模糊音（`fuzzy` + 110 条 `fuzzy_golden` + 标准侧 223 条回归）、候选排序
（`golden` 首选正确率红线 ≥85%，实测 96.0%）。前端协议序列有 Mock 集成测试，
候选窗几何与像素有断言，不靠肉眼。

缺失/薄弱（与后续阶段对应）：

- 配置 GUI 无任何测试（GUI 尚未实现）。
- 用户词典、用户词频学习无代码、无测试（阶段 5）。
- 24 小时稳定性、锁屏/休眠、XWayland、`delete_surrounding_text` 无验证。
- 第二个 Wayland 合成器未跑（只有 sway；Hyprland/labwc 未安装）。
- 真实鼠标硬件、双物理显示器、portal 信号切换未验。

## 3. 基准数据

### 3.1 一键复现（本轮新增）

```sh
cargo bench -p ime-core
```

代码：`crates/ime-core/benches/baseline.rs`（`harness = false`，不依赖历史基线）。
负载：19 句 1–20 音节、20 万次按键里的 67,800 个字母键 + 4,000 次空格上屏；
`attach_initials(true)`，模糊音关闭（当前产品默认）。

| 指标 | 实测（load ≈ 2.7） |
|---|---|
| 词库冷加载（mmap + 头校验） | **17 µs** |
| 前缀集合构建（启动一次性） | **82.7 ms** |
| 冷页首键 | **12.5 µs** |
| 按键 P50 / P99 / P99.9 | **22.8 / 68.6 / 86.8 µs** |
| 按键 max | 866.6 µs（单根调度毛刺，n=67,800） |
| 空格上屏 P50 / P99 | **0.4 / 2.4 µs** |
| 进程 RSS（映射词库后） | **36.5 MB** |
| 吞吐 | 42,002 keys/s |

结论：核心 P99 为 5ms 红线的 **1.4%**；`EngineOutput` 稳态无堆分配（`no_alloc` 用例守着）。

### 3.2 已入库的回归基线（历史，别混档）

| 场景 | 档位 | P50 | P99 | 样本 |
|---|---|---:|---:|---:|
| `engine_key`（`bench-results/baseline/`） | debug | 90.7 µs | 343.0 µs | 20,274 |
| `engine_key`（`bench-results/baseline-release/`） | release | 18.5 µs | 84.2 µs | 20,274 |
| `dict_query_cold` | release | 0.4 µs | 3.3 µs | 10,000 |
| `dict_query_warm` | release | 0.5 µs | 2.1 µs | 20,000 |

调试档与发布档**不能相加比较**；`scripts/ci.sh` 用 debug 档，`cargo bench` 用 bench 档。

### 3.3 前端渲染与端到端（2026-10-31 报告值，本轮未重跑）

- 渲染（release，绑 1 核，20,000 帧）：2× P50 3.63ms / **P99 4.18ms**；
  1.5× P50 2.15ms / **P99 3.64ms**。冷启动首帧 19.8ms，启动 `prewarm` 后首帧约 4ms。
- E2E 连打 505 帧：P50 1.10ms / **P99 1.88ms** / P99.9 2.95ms（1×）。
- 空闲 RSS 18.3–18.9 MB，10 秒窗口 CPU 0.40%。
- 11 步 sway E2E、Chrome 2/2、GTK3 2/2、鼠标 4/4 均通过；证据与命令见
  `docs/test-report.md` §4。

**端到端 P99 ≤ 5ms 的组合账**：引擎 P99 0.07ms + 渲染 P99 1.9–4.2ms（取决于缩放），
余量取决于合成器与帧调度；目前只有 1× 连打 P99 1.88ms 这一组直接证据，
2× 下用渲染基准近似，**还没有按键→可见的 2× 端到端分布**。

### 3.4 启动与常驻成本

- `.ridx` 冷加载 17 µs；真正的启动开销是 `KeyPrefixes::from_dict` 的 **82.7 ms**
  （一次性，日志在 `Dicts::open` 之后）。首次按键无冷页尖刺（首键 12.5 µs）。
- 候选窗渲染器启动 `prewarm` 一次性约 4ms（2×）。
- 空闲 CPU 0.4%，主要来自 1Hz 配置 mtime 检查与 portal 线程。

## 4. 已知缺陷与 TODO（分级）

### 4.1 影响输入（必须先修）

| # | 问题 | 证据 | 影响 |
|---|---|---|---|
| I1 | 模糊音没有接进产品前端 | `loop_.rs::Dicts::engine` 只 `attach_initials(true)`，没有 `attach_fuzzy` | 用户打开输入法拿不到 Spec 主打的 n/ng、平翘舌能力；GUI 也无处可开 |
| I2 | 用户词典/学习完全缺失 | 全仓库无 user dict 代码 | Spec 阶段 2/5 的「用户词典管理、自动记录、导入导出」全部未兑现 |
| I3 | GNOME/KDE/X11 不支持 | `ime-frontend-ibus` 仅骨架；`docs/install.md` §1 | 「两个以上 Wayland 合成器」与目标环境矩阵的 GNOME/KDE 行拿不到 |
| I4 | `surrounding_text` 存而不用 | `state.rs` 只保存 `Surrounding` | 无法做 `delete_surrounding_text`、选区替换、粘贴时组合的保护 |
| I5 | 候选窗边缘翻转交给合成器 | popup 协议 | 屏幕底部/右边缘「不越界」只能标未验证 |

### 4.2 影响体验（本阶段应做）

| # | 问题 | 证据 | 影响 |
|---|---|---|---|
| E1 | 设置 GUI 未实现 | `ime-settings/src/main.rs` 只 `xdg-open` | Spec 阶段 2 整体未交付 |
| E2 | 每页候选数改动要重启 | `loop_.rs` 引擎页容量启动时固定 | 与「改完热加载」冲突；GUI 必须能改这一项 |
| E3 | 默认每页 8 条（Spec 默认 5，可配置） | `theme.toml` `items_per_page = 8` | 属可配置项，但默认值偏离 Spec |
| E4 | 标点全/半角、默认中/英不可配 | 配置 schema 无对应字段 | 阶段 2 设置项缺失 |
| E5 | 中英切换只认 Shift | `Keys::warnings` 明说 | 「切换键可配置」只兑现了 Shift |
| E6 | 无诊断包/日志级别配置 | 只有 `RUST_IME_TRACE` 与 eprintln | 阶段 4 的「一键导出诊断包（脱敏）」未做 |
| E7 | 24h/30min 压测未跑 | 只有 300 轮洪峰与 10 秒 CPU 采样 | 内存增长无 24h 数据 |
| E8 | 2× 下按键→可见无端到端分布 | §3.3 | 5ms 验收还缺一档直接证据 |

### 4.3 可延后

- 竖排（接口在、布局未实现）、完整软键盘、模式菜单。
- bigram：已实现并实测 **−1.4pp**，默认关闭；接外部语料另立项。
- D25：容错与模糊/简拼共用 32 槽非标准边预算，三者同开会互相挤占；容错默认不开。
- 分组模糊惩罚标定、110 条模糊集 ≥80% 红线（当前 61.4%，标准侧已守住 ≤1pp）。
- IBus 路径下自绘候选窗不可用（lookup table 由 IBus panel 画）。

## 5. 核心对外接口（前端只需依赖这一节）

### 5.1 类型与生命周期

```rust
// 启动时一次：
let dict = ime_core::Dict::open(path)?;                  // mmap，O(1)，38MB 文件不读进堆
let prefixes = ime_core::prefix::KeyPrefixes::from_dict(&dict).unwrap(); // 82.7ms 一次性
// 每个连接/重连：
let mut engine = ime_core::PinyinEngine::with_config(&dict, &prefixes, EngineConfig {
    page_size, punctuation_commits_candidate, ..Default::default()
});
engine.attach_initials(true);   // 产品默认；不调用 = 阶段 3 行为
// 可选装配（都借用外部表，表必须比 engine 活得久）：
engine.attach_fuzzy(Some(&fuzzy_table));
engine.attach_typo(Some(&typo_table));
engine.attach_bigram(Some(&bigram));
```

`PinyinEngine` 不持有词库所有权；词库与表在进程启动时装配一次，重连只重建引擎
（`loop_.rs` 的 `Dicts` 注释写明原因：避免每次重连多漏 38MB 映射）。

### 5.2 按键路径

```rust
pub trait ImeEngine {
    fn process_key(&mut self, ev: KeyEvent) -> EngineOutput;
    fn reset(&mut self);
    fn mode(&self) -> InputMode; // 默认 Chinese
}
```

`KeyEvent`：

| 字段 | 约定 |
|---|---|
| `key: Key` | 语义键：`Letter`/`Digit`/`Space`/`Enter`/`Backspace`/`Escape`/`Symbol`/`Arrow`/`PageUp`/`PageDown`/`Tab`/`BareModifier`/`Other`/`Unknown` |
| `mods: Modifiers` | 含本次按键自身的修饰键；`has_action_modifier()` = Ctrl/Alt/Super 任一 |
| `pressed: bool` | **按下与抬起都要进来**；Shift 单击切换靠成对事件 |
| `time_us: u64` | 单调微秒；`0` 合法，只参与 Shift 单击窗口等启发式 |

前端义务（已在 `state.rs` 实现并有测试）：

1. 按下与抬起成对送入引擎；转发给应用的键也必须成对。
2. `mods.has_action_modifier() || key.is_none() || !active` ⇒ 原样 `ForwardKey`，不进引擎。
3. 失焦（`deactivate` 生效）必须 `engine.reset()`，并提交空 preedit；
   新一轮 `activate` 也 reset，绝不把上一窗口的组合串带进来。
4. 一次按键最多一次 commit；引擎返回的 `commit: Some` 必须恰好提交一次。

### 5.3 输出

```rust
pub struct EngineOutput {
    pub consumed: bool,        // false ⇒ 必须原样转发按键；此时其余字段为空
    pub preedit: Preedit,      // text + caret_bytes；caret_bytes 是字节偏移
    pub candidates: CandidatePage,
    pub commit: Option<String>,// 本次要上屏的文本；稳态连打恒为 None（零分配）
}
```

`CandidatePage` 提供 `visible()`（当前页）、页码、`has_next/has_prev`、`selected`
（高亮项，D28 起归引擎所有，渲染层不再另存一份）。前端展示顺序**照抄引擎**，不重排。

按键语义（引擎内）：数字选当前页第 n 个；空格选高亮；回车提交原始拼音；Esc 取消；
`-`/`=`/PgUp/PgDn/方向键翻页或移动高亮；组合中按标点默认「先上屏高亮候选，再跟全角标点」，
可用 `EngineConfig::punctuation_commits_candidate = false` 关掉。配置层还能把
`[keys]` 里的按键名翻译成翻页/选词动作（`ime_config::Keys::action`），未命中时仍进引擎。

### 5.4 契约（实现方必须守住）

- **绝不吞键**：任何不处理/出错/超时都返回 `EngineOutput::passthrough()`（`consumed=false`）。
- **热路径无副作用**：无 IO、无锁、无日志、无堆分配（`commit` 是唯一例外）。
- **不 panic**：前端仍有 `catch_unwind` 兜底。
- **有界时间**：P50 < 0.5ms、P99 < 2ms；当前实测 P50 22.8µs / P99 68.6µs。
- **状态自洽**：`reset()` 后等价于新建引擎。
- **装配门控**：不 `attach_*` 时与阶段 3 逐比特一致；新能力一律显式 attach。

## 6. 复现命令

```sh
# 门禁（fmt/clippy/test）
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 核心基线（本文 §3.1）
cargo bench -p ime-core

# 渲染基准（2× / 1.5×）
cargo run --release -p ime-preview -- --bench 20000 --scale 2
cargo run --release -p ime-preview -- --bench 20000 --scale 1.5

# 无头 sway 端到端（11 步）
scripts/e2e-sway.sh

# 历史门禁（debug 档、同机比值）
scripts/ci.sh
```

## 7. 阶段 0 验收对照

| 验收项 | 状态 |
|---|---|
| `docs/audit.md`：模块图、测试现状、基准、缺陷清单 | **本文** |
| `cargo bench` 一键复现基线 | **通过**：`cargo bench -p ime-core`（§3.1） |
| 核心接口文档，前端可只依赖它开发 | **通过**：§5（源码契约在 `engine.rs` 文档注释） |

已知边界：本文的基准在 load ≈2.7 的机器上采；绝对数用于量级与前后对比，
门禁仍以同机连跑比值（`scripts/ci.sh`）为准。前端渲染/E2E 数字来自 2026-10-31 报告，
本轮没有重跑，已逐项标注。
