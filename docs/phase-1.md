# 阶段 1：工程骨架与性能基线

交付时间：2026-10-07。仓库：`main` 分支，8 个 crate 骨架 + 度量与门禁体系。
**本阶段不含任何拼音逻辑，也不含任何 GUI/Wayland 依赖**（总 Spec 阶段 1 禁止项）。

---

## 1. 做了什么

| 项 | 交付物 |
| --- | --- |
| workspace 与 8 个 crate 骨架 | 根 `Cargo.toml`（`[workspace.lints]` 统一 `unsafe_code = forbid`、`missing_docs = warn`、`clippy::all = warn`）+ `crates/*` |
| 核心接口（只有类型与 trait，无引擎实现） | `crates/ime-core/src/{buffer,input,candidate,output,engine}.rs` |
| 自定义延迟分布采集器 | `crates/ime-bench/src/collector.rs`（定容环形缓冲 + 最近秩分位数：P50/P90/P99/P999/max） |
| 基准报告与红线门禁 | `crates/ime-bench/src/{report,gate}.rs`、`src/main.rs`（`run` / `gate` / `promote` / `list`） |
| criterion 微基准 | `crates/ime-bench/benches/placeholder.rs`（`harness = false`） |
| CI | `scripts/ci.sh`（本地，含绑核）+ `.github/workflows/ci.yml`（预留，推到 GitHub 即生效） |
| 许可证决定 | `LICENSE_DECISION.md`（路线 A：整体 GPL-3.0-only）+ `LICENSE`（GNU 官方全文 674 行） |
| 程序内致谢 | `crates/ime-settings/src/lib.rs::ACKNOWLEDGEMENTS` |

`cargo test --workspace` 共 **45 个测试**；`bench-results/baseline/*.json` 为提交进仓库的初始基线。

---

## 2. 接口说明：字段含义与生命周期

命名与总 Spec 阶段 1 给出的接口草图一致；草图未指定的内部表示在本节确定。

### 2.1 `KeyEvent`（`crates/ime-core/src/input.rs`）

| 字段 | 类型 | 含义 | 生命周期 / 约束 |
| --- | --- | --- | --- |
| `key` | `Key` | 按键**语义**，已消除布局与协议差异 | 仅在 `process_key` 调用内被读取。前端负责把 XKB keysym / IBus keysym 映射进来 |
| `mods` | `Modifiers` | 事件发生**时刻**的修饰键位图，**含本次按键自身的修饰键**（`Ctrl+A` 时 `CTRL` 已置位） | 同上。depressed 与 latched 的差异由前端折叠或拆成两次事件表达，引擎不区分 |
| `pressed` | `bool` | `true` 按下，`false` 松开 | 引擎只在 `true` 时消费按键；`false` 只用于 `Key::BareModifier` 的单击判定 |
| `time_us` | `u64` | 微秒时间戳，前端进程的单调时钟（Linux 为 `CLOCK_MONOTONIC`），会话内非递减 | **不参与正确性判定**，仅供时间启发式（如 Shift 单击窗口）；`0` 表示前端未提供，引擎必须在 `0` 下正常工作 |

`Key` 变体的取值范围（文档约束，不是运行时检查）：

- `Letter(char)` —— 一定是小写 ASCII `a..=z`；大写与否看 `Modifiers::SHIFT`。
- `Digit(u8)` —— 数值 `0..=9`（不是 ASCII 码点）。
- `Symbol(char)` —— 其他可打印 ASCII 的**未加 shift 基础字符**；故 `Shift+2` 是 `Digit(2)+shift` 而非 `'@'`，`'`、`-`、`=` 都走这里。
- `Other(u32)` —— 引擎不认识的前端原始键标识（例如 XKB keysym 值）；引擎**不保存它**，前端若要转发必须自己留原始事件。
- `Unknown` —— 无法归类，语义等同 `Other`。
- 其余为具名功能键与裸修饰键 `BareModifier`（Shift/Ctrl/Alt/Super/CapsLock）。

`Modifiers` 是 `u8` 位图：`SHIFT CTRL ALT SUPER CAPS_LOCK NUM_LOCK`；`from_bits` 丢弃未知位保证前向兼容；
`has_action_modifier()` 为真时引擎必须直通（阶段 6 第 3 条）；`is_shift_only()` 供阶段 3 的单击判定。

### 2.2 `EngineOutput`（`crates/ime-core/src/output.rs`）

| 字段 | 类型 | 含义 | 生命周期 / 约束 |
| --- | --- | --- | --- |
| `consumed` | `bool` | 引擎是否吃掉本次按键。`false` = **直通**，前端必须把按键原样交还应用 | 调用内有效。任何错误、超时、不认识键都必须走 `false`（红线 1） |
| `preedit` | `Preedit` | 当前组合的拼音串与光标 | `consumed == false` 时必须为 `Preedit::EMPTY`。下一次按键后内容可能整体改变；前端要跨帧保留须自行克隆 |
| `candidates` | `CandidatePage` | **首页**候选与分页元数据 | `consumed == false` 时必须为空页。翻页时才计算后续页（阶段 3 第 5 条） |
| `commit` | `Option<String>` | 需要上屏的文本；`Some` 时前端**恰好提交一次** | 提交后即失效。见下方「堆分配例外」 |

`Preedit`：

- `text: InlineStr<128>` —— 定长内联 UTF-8；容量上限 128 字节（详见 2.4）。
- `caret_bytes: u16` —— 光标位置，**单位是字节**（`0..=text.len()`）。选字节而非码点是因为引擎编辑按字节推进，避免热路径上 `chars().count()`；前端绘制需要码点下标时调用 `caret_chars()`。

`CandidatePage`：

- `items: [Candidate; 9]` + `len: u8` —— 定长 9 个槽位。9 的依据：数字键 `1..9` 选词，一页全部键盘直达。
  实际显示条数由配置决定（默认 7，阶段 8），`MAX_CANDIDATES_PER_PAGE = 9` 只是零分配上界。
- `page_index: u32`、`total_candidates: u32`、`has_next`/`has_prev` —— 供候选窗画翻页指示。
- 本类型是 `Copy`：一次按键返回它只做一次栈拷贝。

`Candidate`：`text`（≤96 字节，约 32 个汉字）、`comment`（≤24 字节，拼音/多音提示）、`kind`
（`Sentence` / `Phrase` / `SingleChar` / `User`）。超长内容按**整字截断**而非丢弃（测试
`long_candidate_is_truncated_not_dropped` 保证截断点落在码点边界）。

`EngineOutput::passthrough()` 是所有降级路径的**唯一**合法返回值（`consumed = false` + 空 preedit + 空候选 + 无 commit），`Default` 即它。

### 2.3 `ImeEngine`（`crates/ime-core/src/engine.rs`）

```rust
pub trait ImeEngine {          // 保持 dyn-compatible，前端可持有 Box<dyn ImeEngine>
    fn process_key(&mut self, ev: KeyEvent) -> EngineOutput;
    fn reset(&mut self);       // 失焦、切窗口、密码框直通时前端必须调用
}
```

实现方契约（写进 rustdoc，阶段 3 以此为验收依据）：不吞键、热路径不 IO/不加锁不打日志、
panic 不逸出、P50 < 0.5ms 且 P99 < 2ms、`reset` 后状态与新建一致。

### 2.4 `InlineStr<const N>`（`crates/ime-core/src/buffer.rs`）

不变量（写在类型文档里）：`0..len` 永远是合法 UTF-8；`len..N` 内容无意义；
所有写入路径先查容量，容量不足时**保持原样**返回 `false`（`push_truncated` 例外，按整字截断）。

因 `#![forbid(unsafe_code)]`，`as_str()` 每次读都重做 UTF-8 校验；N ≤ 128 时该代价是纳秒级。
`EngineOutput` 实测 **1488 字节**（由 `ime-frontend-wayland` 启动打印并可由 `ime-core` 测试
`passthrough_never_consumes` 的 `< 4096` 断言约束），一次按键的返回只是一次 ~1.5 KB 栈拷贝。

---

## 3. 度量与门禁机制

### 3.1 采集器（附录 A）

`Timer::start()` 用 `Instant`（单调时钟，纳秒），`LatencyCollector::measure` 包裹被测调用。
定容环形缓冲：超出容量覆盖最旧样本并计入 `dropped_samples`，所以长时间压测内存有上界。
分位数按**最近秩**（`ceil(p·n)`）计算，与 `hdrhistogram` 口径一致。
单测 `p99_is_dominated_by_a_single_spike` 证明：一个 5µs 尖峰不影响平均值（< 110ns）却把
max 抬到 5µs —— 这正是 Spec 要求看 P99/P999 而非均值的原因。

### 3.2 重复测量取中位数（本阶段的一个必要工程决定）

初版单次跑 2 万样本，相同代码两次测量的 P99 比值达 **1.16x**，逼近 1.20x 上限 —— 门禁会随机误报。
改为 `--reps`（默认 5）独立重复，各分位数取**中位数**、`max` 取各次**最大值**（`report::median_stats`），
P99 比值降到 **1.01x**。理由：抖动是本项目最忌讳的东西，度量工具自己不能贡献抖动。
聚合语义由单测 `median_stats_damps_a_single_noisy_rep_but_keeps_the_worst_max` 锁定。

### 3.3 门禁规则（`gate.rs`）

按可信度 → 绝对红线 → 相对劣化的顺序检查，任一不满足即 `exit 1`：

1. 基线/本次报告文件存在，`scenario` 字段与场景一致；
2. `samples ≥ 10000`（附录 A）；
3. `P50 < 500µs`、`P99 < 2000µs` 级别的绝对红线（引擎场景 = 总 Spec 0.2；`RedLines::FRONTEND_PREEDIT` 已登记，阶段 6 使用）；
4. `P99_current > P99_baseline × 1.20` 即失败（阶段 1 第 4 条）。

已登记场景：`placeholder_engine_key`、`latency_collector_overhead`（度量工具自身的打点开销也要有预算）。
新场景必须在 `gate::SCENARIOS` 登记，否则门禁不会检查它。

### 3.4 占位工作负载（`fixture.rs`）

**不是拼音引擎**：定长字节追加 + 定长候选拷贝 + 直通分支，合成候选词刻意用 `alpha/bravo/...`
而非中文，以免被误读为拼音逻辑。它的作用是（a）让度量与门禁跑在真实的 `ImeEngine` 调用路径上，
（b）给阶段 3 的真引擎一个量级参照。`with_sleep()` 是故障注入开关。

### 3.5 测量环境控制

`scripts/ci.sh` 在 `taskset` 可用时把基准绑到单核（`IME_BENCH_CPU`，默认核 1）以降低调度噪声；
报告内嵌 `host`（CPU 型号、绑核后可用并行度、平台、rustc、1/5/15 分钟负载、commit），
因此 JSON 里 `cores = 1` 是绑核的结果而非机器真实核数（本机 4 核 i3-8100）。

---

## 4. 阶段 1 基准结果（提交进仓库的初始基线）

机器：Intel Core i3-8100 @ 3.60GHz（4 物理核），Linux x86_64，rustc 1.99.0；
测量时 1/5/15 分钟负载 `1.22 1.68 1.71`；基准用 `taskset -c 1` 绑单核运行
（所以 JSON 里 `cores = 1` 是绑核结果，不是机器核数）。
每场景 20000 样本 × 5 次独立重复，分位数取中位数、max 取各次最大值。

| 场景 | P50 | P90 | P99 | P999 | max | n | reps |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `placeholder_engine_key` | 4.047µs | 4.284µs | 5.253µs | 21.879µs | 255.884µs | 20000 | 5 |
| `latency_collector_overhead` | 0.021µs | 0.022µs | 0.023µs | 0.035µs | 47.704µs | 20000 | 5 |

红线余量：占位负载 P99 5.253µs 对 2000µs 上限约 **380 倍**余量；
采集器自身开销 0.023µs，说明打点不吃预算。
复跑门禁（`bench-results/verification/04-ci-green.log`）测得 P99 比值 **0.96x**，
即相同代码两次测量已不再触发 20% 阈值。
注：基线 JSON 的 `host.commit` 是 `unknown-commit`，因为基线生成于本阶段首个提交之前；
阶段 2 起重跑的基线会带上真实 commit。

criterion 微基准（`cargo bench -p ime-bench --bench placeholder`，`scripts/ci.sh` 非 `--quick` 模式会跑）：
按 page_size 1/7/9 与采集器 record 各测一轮，`target/criterion/` 有 HTML 报告。

---

## 5. 已知问题与偏离

1. **`commit: Option<String>` 的堆分配（需你在阶段 3 前定口径）。**
   接口按 Spec 原样保留 `Option<String>`，因此**选词/上屏那一次**调用会有一次堆分配。
   稳态连打（不选词）时 `commit` 恒为 `None`，不产生分配。阶段 3 验收要求「稳态分配计数为 0」，
   我按「稳态 = 不触发上屏的按键序列」理解并以此为测量口径。若要求上屏路径也零分配，
   需把 `commit` 改成定长内联缓冲（整句 20 音节约需 120 字节），那是对 Spec 接口的改动 —— **等你确认再动**。

2. **占位基准的绝对红线必然通过。** 直通级工作量离 500µs/2ms 还差两个数量级，
   所以绝对红线在阶段 1 的保护力主要来自**相对 20% 检查**与注入验证；真引擎进来后绝对红线才真正吃重。

3. **本地机器有背景负载。** 测量时 1 分钟平均负载 2.87（我自己的编译/测试任务），
   尾部（max 177µs）受调度影响。绑核 + reps 中位数已把 P99 摆动压到 1%，
   但 max 列仍不可信；因此门禁只看 P50/P99 与相对 P99，不看 max。

4. **仓库当前不含 rime-ice 数据**（`LICENSE_DECISION.md` 的约定：阶段 2 才引入）。
   阶段 2 需要额外核实 rime-ice 自身携带的第三方来源与致谢清单。

5. **`ime-cli` 不在 crate 列表里。** 阶段 1 只建 Spec 0.3 列出的 8 个 crate。
   阶段 3 验收要求 `ime-cli`，届时决定它落在 `ime-core` 的 `examples/` 还是新增 crate —— 不擅自扩骨架。

6. **CI 的真实执行记录是本地的。** 已写好 `.github/workflows/ci.yml`（与 `scripts/ci.sh --quick` 同一套门禁），
   但本阶段**没有推送远端**（按你的选择：git init + 本地 CI + 预留 Actions）。
   GitHub Actions 上的绿勾属于「未验证」，需要你自己建远端后确认。

---

## 6. 验收清单

| Spec 验收项 | 结论 | 证据 |
| --- | --- | --- |
| `cargo fmt --check` 绿 | ✅ 通过 | `bench-results/verification/04-ci-green.log`：`✓ cargo fmt --check` |
| `cargo clippy -- -D warnings` 绿（`--all-targets`） | ✅ 通过 | `bench-results/verification/00-clippy.log`（exit 0）；`04-ci-green.log`：`✓ cargo clippy -D warnings` |
| `cargo test` 绿 | ✅ 通过 | `bench-results/verification/02-cargo-test.log`：45 个测试 ok，exit 0 |
| 基准机制能跑通 | ✅ 通过 | `04-ci-green.log`：`✓ run placeholder_engine_key`、`✓ run latency_collector_overhead`、`✓ criterion 微基准`、gate `PASS`，脚本 exit 0 |
| 人为注入 `sleep` 后 CI 红线失败（提交验证记录） | ✅ 通过 | `bench-results/verification/05-red-line-failure.log`：`--inject-sleep-us 3000` → P50 3101.508µs / P99 4754.318µs，gate **exit 1**，三条违规（P50 超绝对红线、P99 超绝对红线、P99 相对基线劣化 90406.7%）。另加 `01-first-run-missing-baseline.log`（缺基线也 FAIL，脚本 exit 1）与 `06-promote.log` |
| 接口文档说明每个字段含义与生命周期 | ✅ 通过 | 本文 §2 + 各类型的 rustdoc（workspace 开启 `missing_docs`，clippy 强制无遗漏） |
| 0.5 通用交付：代码 + 测试 + 基准结果 + `docs/phase-N.md` | ✅ 通过 | 本文件、`bench-results/baseline/*.json`、`bench-results/verification/*` |
| 禁止项：不实现拼音逻辑 | ✅ 遵守 | `ime-core` 只有类型与 trait；占位负载在 `ime-bench::fixture`，候选词为 `alpha/bravo/...` |
| 禁止项：不引入 GUI/Wayland 依赖 | ✅ 遵守 | `scripts/ci.sh` 架构守卫：`ime-core` 的 `[dependencies]` 必须为空且无 `unsafe`（`✓ ime-core 保持零依赖、无 unsafe`） |
| GitHub Actions 实际跑绿 | ⚠️ 未验证 | workflow 文件已就位，但未建远端、未 push（见 §5.6） |

### 需要你签字/回答的点

1. §5.1 `commit` 的分配口径（维持 `Option<String>` 还是改内联缓冲）。
2. §5.5 `ime-cli` 的落位（阶段 3 前定即可）。
3. 阶段 1 是否验收通过 —— 通过后我才进入阶段 2（词库工具链）。
