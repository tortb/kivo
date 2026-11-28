#!/usr/bin/env bash
# 鼠标 E2E：嵌套 headless sway 里用 wlr 虚拟指针（examples/vptr）注入指针事件，
# 验证悬停高亮、点击选词、滚轮翻页，以及点击后焦点仍留在目标应用。
#
# 为什么不用 `swaymsg seat - cursor`：它只移动合成器光标，不会让 seat 向客户端
# 宣告 Pointer 能力；输入法绑不上 wl_pointer，事件根本到不了产品代码。
#
# 依赖：sway / foot / jq / cargo。
# 用法：scripts/e2e-mouse.sh
set -uo pipefail
cd "$(dirname "$0")/.."

for tool in sway foot jq cargo; do
  command -v "$tool" >/dev/null 2>&1 || { echo "缺少 $tool" >&2; exit 77; }
done
DICT="${IME_BENCH_DICT:-build/zh-rime-ice.ridx}"
[[ -f "$DICT" ]] || { echo "缺少词库 $DICT" >&2; exit 77; }

NAME=rustime-mouse-$$
RT="/tmp/$NAME"
LOG="build/e2e/mouse"
rm -rf "$RT"; mkdir -p "$RT" "$LOG"; chmod 700 "$RT"
unset DISPLAY WAYLAND_DISPLAY
export XDG_RUNTIME_DIR="$RT"
export SWAYSOCK="$RT/sway.sock"
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman
export XDG_SESSION_TYPE=wayland

SWAY_PID=""; FOOT_PID=""; IME_PID=""; VKBD_PID=""; VPTR_PID=""
cleanup() {
  echo quit > "$RT/vkbd.fifo" 2>/dev/null || true
  echo quit > "$RT/vptr.fifo" 2>/dev/null || true
  kill $IME_PID $FOOT_PID $SWAY_PID $VKBD_PID $VPTR_PID 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$RT"
}
trap cleanup EXIT

cargo build -q --release -p ime-frontend-wayland || exit 1
cargo build -q -p ime-frontend-wayland --example vkbd || exit 1
cargo build -q -p ime-frontend-wayland --example vptr || exit 1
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

# 虚拟指针挂在同一个 seat 上；它在输入法启动前就绪，输入法 bind seat 时
# 就会收到带 Pointer 的 capabilities（不必等一次设备热插拔）。
mkfifo "$RT/vptr.fifo"
./target/debug/examples/vptr 1280 800 <>"$RT/vptr.fifo" >"$LOG/vptr.log" 2>&1 & VPTR_PID=$!
for _ in $(seq 1 50); do grep -q ready "$LOG/vptr.log" 2>/dev/null && break; sleep 0.1; done
grep -q ready "$LOG/vptr.log" || { echo "虚拟指针没就绪："; cat "$LOG/vptr.log"; exit 1; }

: > "$LOG/app.out"
foot -a e2e-foot sh -c 'stty raw -echo; cat > '"$PWD/$LOG/app.out" \
  > "$LOG/foot.log" 2>&1 & FOOT_PID=$!
sleep 1
swaymsg '[app_id=e2e-foot] focus' >/dev/null 2>&1 || true

RUST_IME_DICT="$PWD/$DICT" \
RUSTIME_CONFIG="$RT/theme.toml" \
RUSTIME_ICONS="$PWD/assets/icons" \
RUSTIME_CJK_FONTS="$PWD/assets/fonts/cjk" \
RUSTIME_LATIN_FONTS="$PWD/assets/fonts/JetBrainsMono-2.304/fonts/ttf" \
RUST_IME_TRACE=1 \
./target/release/ime-frontend-wayland --dict "$PWD/$DICT" > "$LOG/ime.log" 2>&1 & IME_PID=$!
sleep 2
kill -0 $IME_PID 2>/dev/null || { echo "输入法退出："; cat "$LOG/ime.log"; exit 1; }

say() { printf '\n── %s ──\n' "$1"; }
fail() { echo "✗ $1" >&2; exit 1; }
vp() { echo "$*" > "$RT/vptr.fifo"; }
focused_foot() {
  swaymsg -t get_tree -r > "$LOG/tree.json" 2>/dev/null || true
  jq -e '.. | objects | select(.app_id? == "e2e-foot" and .focused == true)' \
    "$LOG/tree.json" >/dev/null 2>&1
}

say "1) 输入 nihao，读取候选窗锚点"
echo "type nihao" > "$RT/vkbd.fifo"; sleep 1.0
grep -q 'preedit="nihao"' "$LOG/ime.log" || fail "没有输入 nihao"
grep -q '指针能力: 有' "$LOG/ime.log" \
  || fail "seat 没有 Pointer 能力（虚拟指针没接上？）"
RECT=$(grep '^popup_rect:' "$LOG/ime.log" | tail -1 | awk '{print $2, $3, $4, $5}')
[[ -n "$RECT" ]] || fail "没有 text_input_rectangle"
read -r CX CY CW CH <<<"$RECT"
echo "  光标矩形：$CX $CY $CW $CH"

swaymsg -t get_tree -r > "$LOG/tree.json" 2>/dev/null || true
W=$(jq -r '.. | objects | select(.app_id? == "e2e-foot") | [(.rect.x + .window_rect.x), (.rect.y + .window_rect.y)] | @tsv' \
  "$LOG/tree.json" | head -1)
[[ -n "$W" ]] || fail "没找到 foot 窗口"
read -r WX WY <<<"$W"
# sway 把 popup 放在光标矩形左下：x=parent+cursor.x, y=parent+cursor.y+height。
PX=$((WX + CX))
PY=$((WY + CY + CH))
echo "  popup 左上角：$PX $PY"

say "2) 悬停第 2 个候选，应产生 hover"
# 布局：preedit 41 + gap 4 + item_y 5.5，第二项中心约 x=113, y=66。
HX=$((PX + 113))
HY=$((PY + 66))
vp move "$HX" "$HY"
sleep 0.6
grep -q '^hover Some(1)' "$LOG/ime.log" || fail "没有悬停到第 2 个候选（日志：$(grep '^hover ' "$LOG/ime.log" | tail -3)）"
echo "✓ hover Some(1)"

say "3) 点击第 2 个候选，应上屏『拟好』且焦点仍在 foot"
vp press
sleep 0.15
vp release
sleep 0.8
grep -q '^click Some(Candidate(1))' "$LOG/ime.log" || fail "点击没有命中第 2 个候选（日志：$(grep '^click ' "$LOG/ime.log" | tail -3)）"
focused_foot || fail "点击后 foot 失去焦点"
grep -q '拟好' "$LOG/app.out" || fail "应用没收到 拟好：$(xxd -p "$LOG/app.out")"
echo "✓ click → 拟好，焦点仍在 foot"

say "4) 滚轮翻页：输入 nihao（候选池 10 条，每页 8），滚轮向下后数字 1 应上屏第 2 页首项『倪』"
echo "type nihao" > "$RT/vkbd.fifo"; sleep 1.0
grep -q 'preedit="nihao"' "$LOG/ime.log" || fail "没有输入 nihao"
vp move "$HX" "$HY"
sleep 0.3
vp wheel 10
sleep 0.6
# vkbd 的 `key N` 发的是 evdev keycode：keycode 2 = 数字 1。
echo "key 2" > "$RT/vkbd.fifo"; sleep 1.0
# 候选池 = 整句「你好」+ 词组「拟好」+ ni 的前 8 个单字（你 尼 泥 逆 拟 腻 倪 霓）。
# 第 2 页首项是池内第 9 条「倪」；若滚轮没翻页，数字 1 会选走首页的「你好」，
# 上屏结果就变成「拟好你好」而不是「拟好倪」。
OUT=$(xxd -p "$LOG/app.out" | tr -d '\n')
[[ "$OUT" == "e68b9fe5a5bde580aa" ]] || fail "滚轮后数字 1 没有上屏 倪（app.out=$OUT）"
# 「倪」只是 ni 的单字候选：只上屏它、剩下的 hao 继续组合（Spec §3.2 部分上屏）。
grep -q 'preedit="hao"' "$LOG/ime.log" || fail "上屏 倪 后预编辑应只剩 hao"
echo "✓ wheel → 第 2 页，数字 1 上屏 倪（部分上屏，余 hao）"
echo "日志：$LOG/（ime.log / app.out / vptr.log / sway.log）"
