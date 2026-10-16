#!/usr/bin/env bash
# 本地 CI：与 .github/workflows/ci.yml 执行同一套门禁。
# 用法：
#   scripts/ci.sh              # 全部质量门禁 + 基准 + 红线对比
#   scripts/ci.sh --quick      # 跳过 criterion 微基准（只跑 fmt/clippy/test/延迟门禁）
set -euo pipefail

cd "$(dirname "$0")/.."
FAIL=0

step() {
  local name="$1"
  shift
  echo
  echo "── $name ──────────────────────────────────────────────"
  if "$@"; then
    echo "✓ $name"
  else
    echo "✗ $name"
    FAIL=1
  fi
}

# 绑核 + 尽量降低调度噪声（附录 A：结果必须可复现）。
CPU_PIN=()
if command -v taskset >/dev/null 2>&1; then
  # 用一个不太拥挤的核；不可用时自动退回全核。
  PIN_CPU="${IME_BENCH_CPU:-1}"
  if taskset -c "$PIN_CPU" true >/dev/null 2>&1; then
    CPU_PIN=(taskset -c "$PIN_CPU")
  fi
fi

echo "== 架构守卫（总 Spec 0.3：ime-core 不得依赖显示/协议/GUI crate）=="
# 0.3 的原话是「不依赖任何显示/协议/GUI crate」，而不是「零依赖」——
# 阶段 2 起 ime-core 需要 mmap 读取词库二进制（0.3 明确预期到 mmap 场景）。
# 因此这里用黑名单精确执行 Spec 的约束，而不是禁止一切依赖。
CORE_DEPS=$(awk '/^\[dependencies\]/{f=1;next} /^\[/{f=0} f' crates/ime-core/Cargo.toml | grep -vE '^[[:space:]]*(#|$)')
BANNED='wayland|gtk|qt|iced|slint|cosmic|tiny-skia|cairo|skia|x11|xlib|xkb|smithay|surfman|wgpu|winit|orbital|tauri|dirs|font'
if printf '%s\n' "$CORE_DEPS" | grep -qiE "$BANNED"; then
  echo "✗ ime-core 依赖了显示/协议/GUI crate，违反总 Spec 0.3:"
  printf '%s\n' "$CORE_DEPS" | grep -iE "$BANNED"
  exit 1
fi
# unsafe 策略（总 Spec 0.3 + docs/phase-2.md §4）：全仓禁 unsafe，
# 唯一例外是 mmap 的封装点 crates/ime-core/src/mmap.rs。
UNSAFE_HITS=$(grep -rln --include='*.rs' -E '^\s*(pub )?unsafe |[^f]unsafe \{' crates/ime-core/src || true)
if [[ -n "$UNSAFE_HITS" && "$UNSAFE_HITS" != "crates/ime-core/src/mmap.rs" ]]; then
  echo "✗ ime-core 的 unsafe 出现在 mmap 封装点之外:"
  printf '%s\n' "$UNSAFE_HITS"
  exit 1
fi
echo "✓ ime-core 无显示/协议/GUI 依赖；unsafe 只在 mmap.rs 一个文件内"

step "cargo fmt --check" cargo fmt --all -- --check
step "cargo clippy -D warnings" cargo clippy --workspace --all-targets -- -D warnings
step "cargo test" cargo test --workspace

if [[ "${1:-}" != "--quick" ]]; then
  step "criterion 微基准" cargo bench -p ime-bench --bench placeholder -- --sample-size 20 --measurement-time 1
fi

echo
echo "== 延迟分布采集与红线门禁（debug + release 两档）=="
# 词库场景需要离线构建产物；缺文件时明确标为「未验证」，不伪造通过。
DICT="${IME_BENCH_DICT:-build/zh-rime-ice.ridx}"
SCENARIOS=(placeholder_engine_key latency_collector_overhead)
if [[ -f "$DICT" ]]; then
  SCENARIOS+=(dict_mmap_open dict_query_cold dict_query_warm engine_key)
else
  echo "! 未验证：$DICT 不存在，跳过 dict_* 三个场景与 engine_key（真引擎按键需要词库）"
  echo "  （先 scripts/fetch-rime-ice.sh && cargo run -q -p ime-dict-tool -- build --report build/zh-rime-ice-report.txt）"
fi
# D14 于 2026-10-16 定为 C 案：两档都跑、各留一份基线。
# debug 沿用 bench-results/baseline/（阶段 1/2 已签字口径的来源），release 用 bench-results/baseline-release/。
# 分目录是因为门禁比的是"P99 相对劣化"，跨优化档比大小得到的数字没有任何意义。
for profile in debug release; do
  if [[ "$profile" == "release" ]]; then
    BENCH=(cargo run -q --release -p ime-bench)
    CUR=bench-results/current-release
    BASE=bench-results/baseline-release
  else
    BENCH=(cargo run -q -p ime-bench)
    CUR=bench-results/current
    BASE=bench-results/baseline
  fi
  for scenario in "${SCENARIOS[@]}"; do
    step "run[$profile] $scenario" "${CPU_PIN[@]}" "${BENCH[@]}" -- run --scenario "$scenario" --out "$CUR"
  done
  for scenario in "${SCENARIOS[@]}"; do
    step "gate[$profile] $scenario" "${CPU_PIN[@]}" "${BENCH[@]}" -- gate --scenario "$scenario" --current "$CUR" --baseline "$BASE"
  done
done

echo
if [[ "$FAIL" -eq 0 ]]; then
  echo "CI 全部通过。"
else
  echo "CI 存在失败项（见上方 ✗）。"
fi
exit "$FAIL"
