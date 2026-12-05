#!/usr/bin/env bash
# keymap 竞态回归：反复冷启动整个 headless 套件，验证 IME 每次启动都能拿到 keymap。
#
# 背景：阶段 4 在 headless sway 观察到启动竞态——合成器把虚拟键盘 keymap 落进
# seat 与 input-method grab 的建立之间有时间差。早期实现同步等两轮 roundtrip，
# 偶发落空后按 NoKeymap 整轮重连（连续 12 次失败进程退出，约 4/11 概率）。
# 修复见 crates/ime-frontend-wayland/src/loop_.rs：启动期给 keymap 2 秒宽限。
# 本脚本逐轮"起全套件 → 送 nihao → 断言上屏『你好』"，任何一轮失败即留日志。
#
# 用法：scripts/e2e-launch-reliability.sh [轮数，默认 10]
#       LR_LOG=<目录> 可覆盖日志目录（并行多实例压测用）
set -uo pipefail
cd "$(dirname "$0")/.."

N=${1:-10}
for tool in sway foot cargo; do
  command -v "$tool" >/dev/null 2>&1 || { echo "缺少 $tool" >&2; exit 77; }
done
DICT="${IME_BENCH_DICT:-build/zh-rime-ice.ridx}"
[[ -f "$DICT" ]] || { echo "缺少词库 $DICT" >&2; exit 77; }

cargo build -q --release -p ime-frontend-wayland || exit 1
cargo build -q -p ime-frontend-wayland --example vkbd || exit 1

LOG="${LR_LOG:-build/e2e/launch-reliability}"
rm -rf "$LOG"; mkdir -p "$LOG"
: > "$LOG/rounds.log"

PASS=0; FAILED=0
for round in $(seq 1 "$N"); do
  RT="$(mktemp -d /tmp/rustime-lr-XXXXXX)"
  SWAY_PID=""; FOOT_PID=""; IME_PID=""; VKBD_PID=""
  unset DISPLAY WAYLAND_DISPLAY
  export XDG_RUNTIME_DIR="$RT" SWAYSOCK="$RT/sway.sock"
  export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman
  export XDG_SESSION_TYPE=wayland

  sway -c /dev/null > "$RT/sway.log" 2>&1 & SWAY_PID=$!
  for _ in $(seq 1 50); do swaymsg -t get_version >/dev/null 2>&1 && break; sleep 0.1; done
  if ! swaymsg -t get_version >/dev/null 2>&1; then
    echo "round $round: FAIL（sway 起不来）" >> "$LOG/rounds.log"
    FAILED=$((FAILED + 1))
    kill $SWAY_PID 2>/dev/null; wait 2>/dev/null
    rm -rf "$RT"
    continue
  fi
  export WAYLAND_DISPLAY="$(basename "$(ls "$RT"/wayland-* | head -1)")"

  mkfifo "$RT/vkbd.fifo"
  ./target/debug/examples/vkbd <>"$RT/vkbd.fifo" >"$RT/vkbd.log" 2>&1 & VKBD_PID=$!
  for _ in $(seq 1 50); do grep -q ready "$RT/vkbd.log" 2>/dev/null && break; sleep 0.1; done

  : > "$RT/app.out"
  foot -a e2e-foot sh -c 'stty raw -echo; cat > '"$RT/app.out" > "$RT/foot.log" 2>&1 & FOOT_PID=$!
  sleep 1
  swaymsg '[app_id=e2e-foot] focus' >/dev/null 2>&1 || true

  cp assets/themes/theme.toml "$RT/theme.toml"
  RUST_IME_DICT="$PWD/$DICT" RUSTIME_CONFIG="$RT/theme.toml" \
  RUSTIME_ICONS="$PWD/assets/icons" RUSTIME_CJK_FONTS="$PWD/assets/fonts/cjk" \
  RUSTIME_LATIN_FONTS="$PWD/assets/fonts/JetBrainsMono-2.304/fonts/ttf" RUST_IME_TRACE=1 \
  ./target/release/ime-frontend-wayland --dict "$PWD/$DICT" > "$RT/ime.log" 2>&1 & IME_PID=$!
  sleep 2

  OK=0
  if kill -0 $IME_PID 2>/dev/null; then
    echo "type nihao" > "$RT/vkbd.fifo"; sleep 1
    echo "key 2" > "$RT/vkbd.fifo"; sleep 0.8
    grep -q '你好' "$RT/app.out" && OK=1
  fi
  if [[ $OK -eq 1 ]]; then
    echo "round $round: PASS" >> "$LOG/rounds.log"
    PASS=$((PASS + 1))
  else
    echo "round $round: FAIL" >> "$LOG/rounds.log"
    cp "$RT/ime.log" "$LOG/fail-$round-ime.log" 2>/dev/null || true
    tail -5 "$RT/ime.log" >> "$LOG/rounds.log" 2>/dev/null || true
    FAILED=$((FAILED + 1))
  fi

  kill $IME_PID $FOOT_PID $SWAY_PID $VKBD_PID 2>/dev/null
  wait 2>/dev/null
  rm -rf "$RT"
done

echo "启动可靠性：$PASS/$N 通过"
[[ $FAILED -eq 0 ]]
