#!/usr/bin/env bash
# 无头 sway 端到端测试：真协议、真输入法、真词库，不需要桌面会话。
#
# 依赖：sway / foot / jq / cargo。会：
#   - 在独立 XDG_RUNTIME_DIR 里起 headless sway（不碰当前桌面）
#   - 用 examples/vkbd 建常驻虚拟键盘（headless 没有物理键盘，IME 需要它的 keymap）
#   - foot 里跑 `stty raw; cat > out` 接收上屏文本
#   - 断言：候选窗帧、共享内存池、数字选词、翻页、部分上屏、模式切换、
#     Enter/Backspace/Esc、1.25×/1.5×/2.0× 缩放、多输出混合缩放、
#     主题热重载、约 60 秒连续输入、失焦收窗与回焦恢复
#
# 用法：scripts/e2e-sway.sh
set -uo pipefail
cd "$(dirname "$0")/.."

for tool in sway foot jq cargo; do
  command -v "$tool" >/dev/null 2>&1 || { echo "缺少 $tool" >&2; exit 77; }
done
DICT="${IME_BENCH_DICT:-build/zh-rime-ice.ridx}"
[[ -f "$DICT" ]] || { echo "缺少词库 $DICT" >&2; exit 77; }

NAME=rustime-e2e-$$
RT="/tmp/$NAME"
LOG="build/e2e"
rm -rf "$RT"; mkdir -p "$RT" "$LOG"; chmod 700 "$RT"
mkdir -p "$LOG/latest"
unset DISPLAY WAYLAND_DISPLAY
export XDG_RUNTIME_DIR="$RT"
export SWAYSOCK="$RT/sway.sock"
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman
export XDG_SESSION_TYPE=wayland

SWAY_PID=""; FOOT_PID=""; FOOT2_PID=""; IME_PID=""; VKBD_PID=""
cleanup() {
  echo quit > "$RT/vkbd.fifo" 2>/dev/null || true
  kill $IME_PID $FOOT_PID $FOOT2_PID $SWAY_PID $VKBD_PID 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$RT"
}
trap cleanup EXIT

cargo build -q --release -p ime-frontend-wayland || exit 1
cargo build -q -p ime-frontend-wayland --example vkbd || exit 1
# 用临时配置，最后一步要改它验证热重载。
cp assets/themes/theme.toml "$RT/theme.toml"

sway -c /dev/null > "$LOG/latest/sway.log" 2>&1 & SWAY_PID=$!
for _ in $(seq 1 50); do swaymsg -t get_version >/dev/null 2>&1 && break; sleep 0.1; done
swaymsg -t get_version >/dev/null 2>&1 || { echo "sway 起不来"; exit 1; }
export WAYLAND_DISPLAY="$(basename "$(ls "$RT"/wayland-* | head -1)")"
swaymsg output HEADLESS-1 resolution 1280x800 scale 1.0 >/dev/null 2>&1 || true

mkfifo "$RT/vkbd.fifo"
./target/debug/examples/vkbd <>"$RT/vkbd.fifo" >"$LOG/latest/vkbd.log" 2>&1 & VKBD_PID=$!
for _ in $(seq 1 50); do grep -q ready "$LOG/latest/vkbd.log" 2>/dev/null && break; sleep 0.1; done
grep -q ready "$LOG/latest/vkbd.log" || { echo "虚拟键盘没就绪"; exit 1; }

: > "$LOG/latest/app.out"
foot -a e2e-foot sh -c 'stty raw -echo; cat > '"$PWD/$LOG/latest/app.out" \
  > "$LOG/latest/foot.log" 2>&1 & FOOT_PID=$!
sleep 1
swaymsg '[app_id=e2e-foot] focus' >/dev/null 2>&1 || true

RUST_IME_DICT="$PWD/$DICT" \
RUSTIME_CONFIG="$RT/theme.toml" \
RUSTIME_ICONS="$PWD/assets/icons" \
RUSTIME_CJK_FONTS="$PWD/assets/fonts/cjk" \
RUSTIME_LATIN_FONTS="$PWD/assets/fonts/JetBrainsMono-2.304/fonts/ttf" \
RUST_IME_TRACE=1 \
./target/release/ime-frontend-wayland --dict "$PWD/$DICT" > "$LOG/latest/ime.log" 2>&1 & IME_PID=$!
sleep 2
kill -0 $IME_PID 2>/dev/null || { echo "输入法退出："; cat "$LOG/latest/ime.log"; exit 1; }

say() { printf '\n── %s ──\n' "$1"; }
fail() { echo "✗ $1" >&2; exit 1; }

say "1) 输入 nihao，候选窗应画帧并建共享内存池"
echo "type nihao" > "$RT/vkbd.fifo"
sleep 1
grep -q '^frame ' "$LOG/latest/ime.log" || fail "没有渲染帧"
ls -l "/proc/$IME_PID/fd" 2>/dev/null | grep -q 'rust-ime-popup.*(deleted)' \
  || fail "没有共享内存池 fd"
grep -q 'preedit="nihao"' "$LOG/latest/ime.log" || fail "引擎没收到完整拼音"
echo "✓ frame + shm + nihao"

say "2) 数字 1 应上屏『你好』"
echo "key 2" > "$RT/vkbd.fifo"
sleep 0.8
grep -q '你好' "$LOG/latest/app.out" || fail "应用没收到 你好：$(xxd -p "$LOG/latest/app.out")"
echo "✓ 你好"

say "3) 翻页 + 选词 + 部分上屏（应剩 hao）"
echo "type nihao" > "$RT/vkbd.fifo"; sleep 0.6
echo "key 13" > "$RT/vkbd.fifo"; sleep 0.3   # '='
echo "key 2" > "$RT/vkbd.fifo"; sleep 0.8
grep -q 'key Some(PageDown)' "$LOG/latest/ime.log" || fail "没收到下一页键"
grep -q 'preedit="hao"' "$LOG/latest/ime.log" || fail "部分上屏后 preedit 不是 hao"
python3 - <<'PY' || fail "第二页候选没有上屏"
from pathlib import Path
data = Path("build/e2e/latest/app.out").read_bytes().decode()
assert data.startswith("你好"), data
assert len(data) > 2, data
print("应用收到：", data)
PY
echo "✓ 翻页 + 部分上屏"

say "4) 1.5× / 2.0× / 1.25× 缩放：物理缓冲随倍率变化，80% 屏宽上限生效"
scale_case() {
  local scale="$1" want_scale="$2" want_max="$3" min_w="$4" max_w="$5"
  local mark
  mark=$(wc -l < "$LOG/latest/ime.log")
  swaymsg output HEADLESS-1 scale "$scale" >/dev/null 2>&1 || fail "设不了 $scale scale"
  sleep 0.5
  echo "type ni" > "$RT/vkbd.fifo"; sleep 0.8
  python3 - "$mark" "$want_scale" "$want_max" "$min_w" "$max_w" <<'PY' || fail "$scale 缩放没有生效"
import re, sys
from pathlib import Path
mark, want_scale, want_max, min_w, max_w = int(sys.argv[1]), sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
lines = Path("build/e2e/latest/ime.log").read_text().splitlines()[mark:]
frames = [int(m.group(1)) for line in lines if (m := re.match(r"^frame (\d+)[x×](\d+)", line))]
assert frames, "该倍率下没有帧"
w = max(frames)
assert min_w <= w <= max_w, f"帧宽 {w} 不在 {min_w}..{max_w}"
assert any(f"scale {want_scale}" in line and f"max_w {want_max}" in line for line in lines), \
    [line for line in lines if "输出几何" in line]
print(f"  {want_scale}: 最大帧宽 {w}, max_w {want_max}")
PY
}
scale_case 1.5 1.500 683 850 1100
scale_case 2.0 2.000 512 950 1100
scale_case 1.25 1.250 819 700 1030
echo "key 1" > "$RT/vkbd.fifo"; sleep 0.4   # Esc 清掉 preedit
echo "✓ fractional scale + 80% cap"

say "5) Shift 切换英文：字母应原样进应用"
echo "key 42" > "$RT/vkbd.fifo"; sleep 0.4
echo "type abc" > "$RT/vkbd.fifo"; sleep 0.8
grep -q 'abc' "$LOG/latest/app.out" || fail "英文模式没有原样输出 abc：$(xxd -p "$LOG/latest/app.out")"
grep -q 'key Some(BareModifier(Shift))' "$LOG/latest/ime.log" || fail "没收到 Shift"
echo "✓ Shift 中英切换"
# 切回中文，避免影响后面的步骤
echo "key 42" > "$RT/vkbd.fifo"; sleep 0.4

say "6) Enter 上屏原始拼音"
: > "$LOG/latest/app.out"
echo "type nihao" > "$RT/vkbd.fifo"; sleep 0.5
echo "key 28" > "$RT/vkbd.fifo"; sleep 0.6
grep -q 'nihao' "$LOG/latest/app.out" || fail "Enter 没有上屏原始拼音"
echo "✓ Enter → nihao"

say "7) Backspace 删拼音；Esc 关闭候选窗"
: > "$LOG/latest/app.out"
echo "type nihao" > "$RT/vkbd.fifo"; sleep 0.5
echo "key 14" > "$RT/vkbd.fifo"; sleep 0.4
grep -q 'preedit="niha"' "$LOG/latest/ime.log" || fail "Backspace 后 preedit 不是 niha"
echo "key 1" > "$RT/vkbd.fifo"; sleep 0.6
grep -q 'preedit=""' "$LOG/latest/ime.log" || fail "Esc 后 preedit 不为空"
echo "✓ Backspace + Esc"

say "8) 主题热重载：light → dark → light，不重启进程"
sed -i 's/color_scheme = "auto"/color_scheme = "dark"/' "$RT/theme.toml"
sleep 1.5
grep -q '主题切换: light → dark' "$LOG/latest/ime.log" || fail "没有切到深色主题"
grep -q '配置已重载' "$LOG/latest/ime.log" || fail "配置文件改动没有被热重载"
echo "type nihao" > "$RT/vkbd.fifo"; sleep 0.8
grep -q 'preedit="nihao"' "$LOG/latest/ime.log" || fail "换主题后输入不工作"
echo "key 1" > "$RT/vkbd.fifo"; sleep 0.4
sed -i 's/color_scheme = "dark"/color_scheme = "light"/' "$RT/theme.toml"
sleep 1.5
grep -q '主题切换: dark → light' "$LOG/latest/ime.log" || fail "没有切回浅色主题"
echo "✓ 热重载 dark/light"

say "9) 切换应用失焦：候选窗收起，回焦后还能继续输入"
# sway 切空工作区/空输出不会给 IME 发 deactivate，第二个文本窗口获得焦点才会发
#（探针结论见 docs/test-report.md 的 §6 第 8 条）。因此放在双输出/洪峰之前测，
# 保持只有一块输出、1× 的干净状态。
swaymsg output HEADLESS-1 scale 1.0 >/dev/null 2>&1 || true
swaymsg '[app_id=e2e-foot] focus' >/dev/null 2>&1 || true
sleep 0.8
MARK=$(wc -l < "$LOG/latest/ime.log")
echo "type nihao" > "$RT/vkbd.fifo"; sleep 0.8
tail -n +"$((MARK + 1))" "$LOG/latest/ime.log" | grep -q 'preedit="nihao"' \
  || fail "失焦前没进入组合"
MARK=$(wc -l < "$LOG/latest/ime.log")
foot -a e2e-second sh -c 'stty raw -echo; cat > /dev/null' \
  > "$LOG/latest/foot2.log" 2>&1 & FOOT2_PID=$!
FOCUSED=0
for _ in $(seq 1 60); do
  swaymsg -t get_tree \
    | jq -e '.. | objects | select(.focused == true and .app_id? == "e2e-second")' >/dev/null 2>&1 \
    && { FOCUSED=1; break; }
  sleep 0.1
done
if [[ "$FOCUSED" -eq 0 ]]; then
  swaymsg '[app_id=e2e-second] focus' >/dev/null 2>&1 || fail "聚不到第二窗口"
  sleep 0.3
fi
SEEN=0
for _ in $(seq 1 60); do
  NEW=$(tail -n +"$((MARK + 1))" "$LOG/latest/ime.log")
  if grep -q 'compositor deactivate' <<<"$NEW" && grep -q 'popup unmap' <<<"$NEW"; then
    SEEN=1; break
  fi
  sleep 0.05
done
[[ "$SEEN" -eq 1 ]] || fail "失焦后没有收到 deactivate 或候选窗没收起"
kill "$FOOT2_PID" 2>/dev/null || true
swaymsg '[app_id=e2e-foot] focus' >/dev/null 2>&1 || fail "回不到第一个窗口"
sleep 0.5
MARK=$(wc -l < "$LOG/latest/ime.log")
echo "type ni" > "$RT/vkbd.fifo"; sleep 0.8
tail -n +"$((MARK + 1))" "$LOG/latest/ime.log" | grep -q 'preedit="ni"' \
  || fail "回焦后输入不工作"
echo "key 1" > "$RT/vkbd.fifo"; sleep 0.4
echo "✓ 失焦收窗 + 回焦可用"

say "10) 多输出 + 混合缩放：候选窗跟随应用所在输出"
swaymsg create_output >/dev/null 2>&1 || fail "建不了第二输出"
swaymsg output HEADLESS-2 resolution 1024x768 scale 2.0 >/dev/null 2>&1 || fail "配不了第二输出"
sleep 0.5
swaymsg '[app_id=e2e-foot] move container to output HEADLESS-2' >/dev/null 2>&1 \
  || fail "移不动应用窗口"
swaymsg '[app_id=e2e-foot] focus' >/dev/null 2>&1 || true
MARK=$(wc -l < "$LOG/latest/ime.log")
echo "type nihao" > "$RT/vkbd.fifo"; sleep 1
grep -q '候选窗进入输出' "$LOG/latest/ime.log" || fail "没有收到新输出的 enter"
tail -n +"$((MARK + 1))" "$LOG/latest/ime.log" \
  | grep -q '输出几何: 1024×768 @2× → scale 2.000, max_w 410' \
  || fail "第二输出的缩放/80% 上限没有生效"
echo "key 1" > "$RT/vkbd.fifo"; sleep 0.4   # Esc 清空 preedit，连打从干净状态开始
echo "✓ 双输出混合缩放"
# 连打放回 1× 输出：2× 软渲染下 foot 的文本输入本身会合并洪峰提交，测不出前端丢键。
swaymsg output HEADLESS-1 scale 1.0 >/dev/null 2>&1 || true
swaymsg '[app_id=e2e-foot] move container to output HEADLESS-1' >/dev/null 2>&1 || true
swaymsg '[app_id=e2e-foot] focus' >/dev/null 2>&1 || true
sleep 0.8

say "11) 连打：200 轮人类速度逐条校验 + 300 轮洪峰前端处理"
: > "$LOG/latest/rapid.log"
OFF=$(stat -c%s "$LOG/latest/app.out")
PACE=200
for _ in $(seq 1 "$PACE"); do
  printf 'type nihao\n' > "$RT/vkbd.fifo"
  sleep 0.07
  printf 'key 2\n' > "$RT/vkbd.fifo"
  sleep 0.03
done
COUNT=0
for _ in $(seq 1 120); do
  COUNT=$(tail -c +"$((OFF + 1))" "$LOG/latest/app.out" \
    | python3 -c 'import sys; print(sys.stdin.buffer.read().decode("utf-8","ignore").count("你好"))')
  [[ "$COUNT" -ge "$PACE" ]] && break
  sleep 0.25
done
[[ "$COUNT" -eq "$PACE" ]] || fail "人类速度连打丢了键：只收到 $COUNT / $PACE"
echo "✓ 人类速度 200 轮 200/200"

# 洪峰只校验前端：文本输入在合成器/应用侧会合并提交（headless foot 尤其明显），
# 所以这里断言 IME 收到并处理了每一个选词键，应用回显只作记录。
DIGIT_MARK=$(grep -c 'key Some(Digit(1)) pressed=true' "$LOG/latest/ime.log")
FRAME_MARK=$(wc -l < "$LOG/latest/ime.log")
FLOOD=300
for _ in $(seq 1 "$FLOOD"); do
  printf 'type nihao\nkey 2\n' > "$RT/vkbd.fifo"
done
SEEN=0
for _ in $(seq 1 240); do
  SEEN=$(tail -n +"$((DIGIT_MARK + 1))" "$LOG/latest/ime.log" \
    | grep -c 'key Some(Digit(1)) pressed=true' || true)
  [[ "$SEEN" -ge "$FLOOD" ]] && break
  sleep 0.5
done
[[ "$SEEN" -ge "$FLOOD" ]] || fail "洪峰丢了选词键：前端只处理 $SEEN / $FLOOD"
BAD=$(tail -n +"$((DIGIT_MARK + 1))" "$LOG/latest/ime.log" \
  | grep 'key Some(Digit(1)) pressed=true' | grep -vc 'reqs=3' || true)
[[ "$BAD" -eq 0 ]] || fail "有 $BAD 次选词没有产生提交请求"
python3 - "$FRAME_MARK" <<'PY' || fail "连打期间的帧统计异常"
import re, sys
from pathlib import Path
lines = Path("build/e2e/latest/ime.log").read_text().splitlines()[int(sys.argv[1]):]
us = sorted(int(m.group(1)) for line in lines if (m := re.match(r"^frame \d+[x×]\d+ (\d+)µs", line)))
assert len(us) > 500, f"帧数只有 {len(us)}"
def pct(p):
    return us[min(len(us) - 1, int(len(us) * p / 100))]
print(f"  {len(us)} 帧: P50 {pct(50)/1000:.2f}ms, P99 {pct(99)/1000:.2f}ms, "
      f"P99.9 {pct(99.9)/1000:.2f}ms, max {us[-1]/1000:.2f}ms")
assert pct(99) <= 16000, f"P99 {pct(99)}µs 超过 16ms"
PY
ECHO=$(tail -c +"$((OFF + 1))" "$LOG/latest/app.out" \
  | python3 -c 'import sys; print(sys.stdin.buffer.read().decode("utf-8","ignore").count("你好"))')
echo "  洪峰前端 300/300 已处理；应用累计回显 $ECHO / $((PACE + FLOOD))（洪峰下 foot 会合并提交）"
echo "✓ 连打"

say "全部通过"
echo "日志：$LOG/latest/（ime.log / app.out / sway.log）"
