#!/usr/bin/env bash
# Chromium 系真实应用 E2E：嵌套 sway 里跑 Chrome，通过 CDP 读取 contenteditable 的上屏文本。
#
# 依赖：sway / google-chrome / node（带 WebSocket，脚本用 --experimental-websocket）/ curl / jq / cargo。
# 用法：scripts/e2e-chrome.sh
set -uo pipefail
cd "$(dirname "$0")/.."

CHROME=$(command -v google-chrome || command -v google-chrome-stable)
for tool in sway jq cargo curl node; do
  command -v "$tool" >/dev/null 2>&1 || { echo "缺少 $tool" >&2; exit 77; }
done
[[ -n "$CHROME" ]] || { echo "缺少 google-chrome" >&2; exit 77; }
DICT="${IME_BENCH_DICT:-build/zh-rime-ice.ridx}"
[[ -f "$DICT" ]] || { echo "缺少词库 $DICT" >&2; exit 77; }

NAME=rustime-chrome-$$
RT="/tmp/$NAME"
LOG="build/e2e/chrome"
rm -rf "$RT"; mkdir -p "$RT" "$LOG"; chmod 700 "$RT"
unset DISPLAY WAYLAND_DISPLAY
export XDG_RUNTIME_DIR="$RT"
export SWAYSOCK="$RT/sway.sock"
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman
export XDG_SESSION_TYPE=wayland

SWAY_PID=""; CHROME_PID=""; IME_PID=""; VKBD_PID=""
cleanup() {
  echo quit > "$RT/vkbd.fifo" 2>/dev/null || true
  kill $IME_PID $CHROME_PID $SWAY_PID $VKBD_PID 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$RT"
}
trap cleanup EXIT

cargo build -q --release -p ime-frontend-wayland || exit 1
cargo build -q -p ime-frontend-wayland --example vkbd || exit 1
cp assets/themes/theme.toml "$RT/theme.toml"
cat > "$RT/page.html" <<'HTML'
<!doctype html><meta charset="utf-8">
<body style="margin:0;background:#fff">
<div id="t" contenteditable="true"
 style="font-size:32px;width:800px;height:400px;padding:16px;outline:none"></div>
<script>document.getElementById('t').focus()</script>
</body>
HTML

sway -c /dev/null > "$LOG/sway.log" 2>&1 & SWAY_PID=$!
for _ in $(seq 1 50); do swaymsg -t get_version >/dev/null 2>&1 && break; sleep 0.1; done
swaymsg -t get_version >/dev/null 2>&1 || { echo "sway 起不来"; exit 1; }
export WAYLAND_DISPLAY="$(basename "$(ls "$RT"/wayland-* | head -1)")"
swaymsg output HEADLESS-1 resolution 1280x800 scale 1.0 >/dev/null 2>&1 || true

mkfifo "$RT/vkbd.fifo"
./target/debug/examples/vkbd <>"$RT/vkbd.fifo" >"$LOG/vkbd.log" 2>&1 & VKBD_PID=$!
for _ in $(seq 1 50); do grep -q ready "$LOG/vkbd.log" 2>/dev/null && break; sleep 0.1; done
grep -q ready "$LOG/vkbd.log" || { echo "虚拟键盘没就绪"; exit 1; }

"$CHROME" --no-sandbox --disable-gpu --disable-dev-shm-usage \
  --ozone-platform=wayland --ozone-platform-hint=auto \
  --enable-features=UseOzonePlatform --enable-wayland-ime --wayland-text-input-version=3 \
  --user-data-dir="$RT/chrome" --remote-debugging-port=9222 \
  --no-first-run --no-default-browser-check --disable-extensions \
  --disable-sync --disable-background-networking \
  --new-window "file://$RT/page.html" > "$LOG/chrome.log" 2>&1 & CHROME_PID=$!
for _ in $(seq 1 100); do curl -sf http://127.0.0.1:9222/json/version >/dev/null 2>&1 && break; sleep 0.2; done
curl -sf http://127.0.0.1:9222/json/version >/dev/null 2>&1 || { echo "Chrome 没起来："; tail -30 "$LOG/chrome.log"; exit 1; }
# 等 Chrome 真正把 toplevel map 出来（CDP 先于窗口就绪）。
for _ in $(seq 1 100); do
  swaymsg -t get_tree -r > "$LOG/tree.json" 2>/dev/null || true
  if jq -e '.. | objects | select(.app_id? != null) | .app_id' "$LOG/tree.json" >/dev/null 2>&1; then break; fi
  sleep 0.2
done
jq -r '.. | objects | select(.app_id? != null or .window_properties? != null) | [(.app_id // "-"), (.name // "-"), (.type // "-")] | @tsv' \
  "$LOG/tree.json" > "$LOG/tree.txt" 2>/dev/null || true
cat "$LOG/tree.txt"
swaymsg '[app_id="google-chrome"] focus' >/dev/null 2>&1 || true
sleep 1.5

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

eval_page() {
  node --experimental-websocket - "$1" <<'JS'
const expr = process.argv[2];
(async () => {
  const targets = await (await fetch('http://127.0.0.1:9222/json')).json();
  const page = targets.find(t => t.type === 'page');
  if (!page) { console.error('no page target'); process.exit(2); }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });
  let id = 0;
  const pending = new Map();
  ws.onmessage = ev => {
    const msg = JSON.parse(ev.data);
    const p = pending.get(msg.id);
    if (p) { pending.delete(msg.id); p(msg); }
  };
  const call = (method, params) => new Promise(res => {
    const my = ++id; pending.set(my, res);
    ws.send(JSON.stringify({id: my, method, params}));
  });
  const r = await call('Runtime.evaluate', {expression: expr, returnByValue: true});
  console.log(r.result?.result?.value ?? '');
  ws.close();
})();
JS
}

say "1) Chrome 里输入 nihao + 1，应上屏『你好』"
# Chrome 在 IME 出现前就启用了 text-input；先失焦再聚焦，让 sway 重发 activate。
eval_page "document.activeElement && document.activeElement.blur()" >/dev/null || fail "CDP 连不上"
sleep 0.3
eval_page "document.getElementById('t').focus()" >/dev/null || fail "CDP 聚焦失败"
sleep 0.8
echo "type nihao" > "$RT/vkbd.fifo"; sleep 0.8
grep -q 'preedit="nihao"' "$LOG/ime.log" || fail "Chrome 没把按键送到输入法"
echo "key 2" > "$RT/vkbd.fifo"; sleep 1.2
TEXT=$(eval_page "document.getElementById('t').innerText") || fail "CDP 读取失败"
[[ "$TEXT" == *"你好"* ]] || fail "Chrome 上屏文本不对: $TEXT"
echo "✓ Chrome 收到：$TEXT"

say "2) 翻页 + 部分上屏：应上屏『你好倪』，preedit 剩 hao"
: > "$LOG/ime.log"
echo "type nihao" > "$RT/vkbd.fifo"; sleep 0.6
echo "key 13" > "$RT/vkbd.fifo"; sleep 0.3
echo "key 2" > "$RT/vkbd.fifo"; sleep 1.0
grep -q 'preedit="hao"' "$LOG/ime.log" || fail "Chrome 下部分上屏 preedit 不是 hao"
TEXT=$(eval_page "document.getElementById('t').innerText") || fail "CDP 读取失败"
[[ "$TEXT" == *"倪"* ]] || fail "Chrome 没收到第二页候选: $TEXT"
echo "key 1" > "$RT/vkbd.fifo"; sleep 0.4
echo "✓ Chrome 部分上屏"
echo "日志：$LOG/（ime.log / chrome.log）"
