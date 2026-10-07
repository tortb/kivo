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
# ime-core 的 [dependencies] 段必须为空。
CORE_DEPS=$(awk '/^\[dependencies\]/{f=1;next} /^\[/{f=0} f' crates/ime-core/Cargo.toml | grep -vE '^[[:space:]]*(#|$)' || true)
if [[ -n "$CORE_DEPS" ]]; then
  echo "✗ ime-core 引入了依赖，违反「不依赖任何显示/协议/GUI crate」:"
  echo "$CORE_DEPS"
  exit 1
fi
# ime-core 不得出现 unsafe 代码块。
if grep -rn --include='*.rs' -E '^\s*(pub )?unsafe ' crates/ime-core/src; then
  echo "✗ ime-core 出现 unsafe 代码（0.3 要求 forbid）"
  exit 1
fi
echo "✓ ime-core 保持零依赖、无 unsafe"

step "cargo fmt --check" cargo fmt --all -- --check
step "cargo clippy -D warnings" cargo clippy --workspace --all-targets -- -D warnings
step "cargo test" cargo test --workspace

if [[ "${1:-}" != "--quick" ]]; then
  step "criterion 微基准" cargo bench -p ime-bench --bench placeholder -- --sample-size 20 --measurement-time 1
fi

echo
echo "== 延迟分布采集与红线门禁 =="
for scenario in placeholder_engine_key latency_collector_overhead; do
  step "run $scenario" "${CPU_PIN[@]}" cargo run -q -p ime-bench -- run --scenario "$scenario"
done
step "gate 与基线对比" "${CPU_PIN[@]}" cargo run -q -p ime-bench -- gate

echo
if [[ "$FAIL" -eq 0 ]]; then
  echo "CI 全部通过。"
else
  echo "CI 存在失败项（见上方 ✗）。"
fi
exit "$FAIL"
