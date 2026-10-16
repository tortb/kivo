# Rust IME —— Linux 中文拼音输入法（Rust / Wayland 原生）

以**使用体验**为第一优先级的 Linux 中文拼音输入法：Rust 实现，原生 Wayland，
词库基于 [rime-ice](https://github.com/iDvel/rime-ice)，
针对汉语易错拼音（前后鼻音、平翘舌、边鼻音、唇齿音）做专门优化。

## 当前进度

按总 Spec 分阶段验收开发，**一次只推进一个阶段**。

| 阶段 | 内容 | 状态 |
| --- | --- | --- |
| 1 | 工程骨架 + 延迟度量 + CI 红线门禁 | ✅ 完成（见 `docs/phase-1.md`） |
| 2 | rime-ice → mmap 二进制词库 | ⏳ 未开始 |
| 3 | 核心引擎（整句转换） | ⏳ 未开始 |
| 4 | 模糊音、纠错、简拼 | ⏳ 未开始 |
| 5 | 用户学习与后台线程 | ⏳ 未开始 |
| 6 | Wayland 协议层 | ⏳ 未开始 |
| 7 | 候选窗 | ⏳ 未开始 |
| 8 | 配置、设置界面与托盘 | ⏳ 未开始 |
| 9 | IBus 前端 | ⏳ 未开始 |
| 10 | 兼容性打磨与发布 | ⏳ 未开始 |

**现在还不能输入中文**：阶段 1 只建立度量体系与接口，`ime-core` 尚无任何拼音逻辑。

## 体验红线

任何阶段都不得违反（详见总 Spec 0.2）：

1. 绝不吞键 —— 引擎出错/panic/超时时按键原样交还应用。
2. 绝不卡输入 —— 配置、词库加载、磁盘写入、日志都不进热路径。
3. 延迟预算（输入法自身处理时间）：引擎单次按键 P50 < 0.5ms、P99 < 2ms；
   收到按键 → 提交 preedit P99 < 5ms；连打 ≥ 15 键/秒 1 分钟不丢键不乱序。
4. 看 P99/P999，不看平均值。

## 目录结构

```
crates/
  ime-core/            引擎接口与实现（不依赖显示/协议/GUI crate）
  ime-dict-tool/       离线词库转换（YAML → mmap 二进制）
  ime-frontend-wayland/ Wayland 前端
  ime-frontend-ibus/   IBus 前端
  ime-ui/              候选窗渲染
  ime-config/          配置结构与热重载
  ime-settings/        设置 GUI + 托盘（独立进程）
  ime-bench/           延迟采集器、基准与红线门禁
docs/phase-N.md        每阶段的决策与已知问题
bench-results/         基准基线与历史报告（debug 档在 baseline/，release 档在 baseline-release/）
scripts/ci.sh          本地 CI：架构守卫 + fmt + clippy + test + 基准 + 红线
```

## 开发

```sh
rustup component add rustfmt clippy   # 一次即可
bash scripts/ci.sh                    # 全部门禁（含 criterion 微基准）
bash scripts/ci.sh --quick            # 跳过 criterion，只跑延迟红线
```

单独使用基准工具：

```sh
cargo run -p ime-bench -- list
cargo run -p ime-bench -- run --scenario placeholder_engine_key
cargo run -p ime-bench -- gate                  # 与 bench-results/baseline 比对（debug 档）
cargo run --release -p ime-bench -- gate \
  --current bench-results/current-release --baseline bench-results/baseline-release
                                               # release 档；两档基线分开存，跨档比大小没有意义
cargo run -p ime-bench -- promote               # 认可当前结果为新基线
# 人为注入 3ms 延迟，验证红线会真的让 CI 失败：
cargo run -p ime-bench -- run --inject-sleep-us 3000 --out bench-results/verification/injected
cargo run -p ime-bench -- gate --current bench-results/verification/injected
```

## 许可证与致谢

- 本项目整体以 **GPL-3.0-only** 发布，见 [`LICENSE`](LICENSE) 与
  [`LICENSE_DECISION.md`](LICENSE_DECISION.md)。
- 内置词库来自 [rime-ice](https://github.com/iDvel/rime-ice)（GPL-3.0），
  随软件一并打包。感谢 rime-ice 项目及其所有贡献者；
  感谢 RIME / 佛振 设计的 rime 词库格式与工程实践。
  致谢文本也编进了程序里：`crates/ime-settings/src/lib.rs` 的 `ACKNOWLEDGEMENTS`，
  阶段 8 的设置界面「关于」页会显示它。
