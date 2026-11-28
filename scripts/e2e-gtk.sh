#!/usr/bin/env bash
# GTK3 原生应用 E2E：嵌套 sway 里跑一个最小 GTK entry，读 $OUT 验证上屏。
#
# 依赖：sway / gcc / pkg-config(gtk+-3.0) / jq / cargo。
# 用法：scripts/e2e-gtk.sh
set -uo pipefail
cd "$(dirname "$0")/.."

for tool in sway gcc pkg-config jq cargo; do
  command -v "$tool" >/dev/null 2>&1 || { echo "缺少 $tool" >&2; exit 77; }
done
pkg-config --exists gtk+-3.0 || { echo "缺少 gtk+-3.0 开发库" >&2; exit 77; }
DICT="${IME_BENCH_DICT:-build/zh-rime-ice.ridx}"
[[ -f "$DICT" ]] || { echo "缺少词库 $DICT" >&2; exit 77; }

NAME=rustime-gtk-$$
RT="/tmp/$NAME"
LOG="build/e2e/gtk"
rm -rf "$RT"; mkdir -p "$RT" "$LOG"; chmod 700 "$RT"
unset DISPLAY WAYLAND_DISPLAY
export XDG_RUNTIME_DIR="$RT"
export SWAYSOCK="$RT/sway.sock"
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman
export XDG_SESSION_TYPE=wayland
export GDK_BACKEND=wayland

SWAY_PID=""; GTK_PID=""; IME_PID=""; VKBD_PID=""
cleanup() {
  echo quit > "$RT/vkbd.fifo" 2>/dev/null || true
  kill $IME_PID $GTK_PID $SWAY_PID $VKBD_PID 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$RT"
}
trap cleanup EXIT

gcc -O0 -o "$RT/gtk-entry" scripts/e2e/gtk-entry.c $(pkg-config --cflags --libs gtk+-3.0) \
  || { echo "GTK 测试程序编译失败"; exit 1; }
cargo build -q --release -p ime-frontend-wayland || exit 1
cargo build -q -p ime-frontend-wayland --example vkbd || exit 1
cp assets/themes/theme.toml "$RT/theme.toml"

sway -c /dev/null > "$LOG/sway.log" 2>&1 & SWAY_PID=$!
for _ in $(seq 1 50); do swaymsg -t get_version >/dev/null 2>&1 && break; sleep 0.1; done
swaymsg -t get_version >/dev/null 2>&1 || { echo "sway 起不来"; exit 1; }
export WAYLAND_DISPLAY="$(basename "$(ls "$RT"/wayland-* | head -1)")"
swaymsg output HEADLESS-1 resolution 1280x800 scale 1.0 >/dev/null 2>&1 || true

mkfifo "$RT/vkbd.fifo"
./target/debug/examples/vkbd <>"$RT/vkbd.fifo" >"$LOG/vkbd.log" 2>&1 & VKBD_PID=$!
for _ in $(seq 1 50); do grep -q ready "$LOG/vkbd.log" 2>/dev/null && break; sleep 0.1; done
grep -q ready "$LOG/vkbd.log" || { echo "虚拟键盘没就绪"; exit 1; }

# 先起输入法，再起 GTK 应用，保证应用 enable text-input 时 IME 已经在。
RUST_IME_DICT="$PWD/$DICT" \
RUSTIME_CONFIG="$RT/theme.toml" \
RUSTIME_ICONS="$PWD/assets/icons" \
RUSTIME_CJK_FONTS="$PWD/assets/fonts/cjk" \
RUSTIME_LATIN_FONTS="$PWD/assets/fonts/JetBrainsMono-2.304/fonts/ttf" \
RUST_IME_TRACE=1 \
./target/release/ime-frontend-wayland --dict "$PWD/$DICT" > "$LOG/ime.log" 2>&1 & IME_PID=$!
sleep 1.5
kill -0 $IME_PID 2>/dev/null || { echo "输入法退出："; cat "$LOG/ime.log"; exit 1; }

OUT="$PWD/$LOG/gtk.out" "$RT/gtk-entry" > "$LOG/gtk.log" 2>&1 & GTK_PID=$!
for _ in $(seq 1 50); do
  swaymsg -t get_tree -r 2>/dev/null | jq -e '.. | objects | select(.app_id? == "e2e-gtk")' >/dev/null 2>&1 && break
  sleep 0.2
done
swaymsg '[app_id="e2e-gtk"] focus' >/dev/null 2>&1 || true
sleep 0.8

say() { printf '\n── %s ──\n' "$1"; }
fail() { echo "✗ $1" >&2; exit 1; }

say "1) GTK entry 里输入 nihao + 1"
echo "type nihao" > "$RT/vkbd.fifo"; sleep 0.8
grep -q 'preedit="nihao"' "$LOG/ime.log" || fail "GTK 没把按键送到输入法"
echo "key 2" > "$RT/vkbd.fifo"; sleep 1.0
TEXT=$(cat "$LOG/gtk.out" 2>/dev/null || true)
[[ "$TEXT" == *"你好"* ]] || fail "GTK entry 内容不对: $TEXT"
echo "✓ GTK 收到：$TEXT"

say "2) 翻页 + 部分上屏"
: > "$LOG/ime.log"
echo "type nihao" > "$RT/vkbd.fifo"; sleep 0.6
echo "key 13" > "$RT/vkbd.fifo"; sleep 0.3
echo "key 2" > "$RT/vkbd.fifo"; sleep 0.8
grep -q 'preedit="hao"' "$LOG/ime.log" || fail "GTK 下部分上屏 preedit 不是 hao"
TEXT=$(cat "$LOG/gtk.out" 2>/dev/null || true)
[[ "$TEXT" == *"倪"* ]] || fail "GTK 没收到第二页候选: $TEXT"
echo "✓ GTK 部分上屏"
echo "日志：$LOG/（ime.log / gtk.out）"
