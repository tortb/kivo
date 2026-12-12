#!/usr/bin/env bash
# IBus 通道 E2E：在**隔离的** ibus-daemon 上注册组件、拉起引擎、按键、断言信号。
#
# 覆盖链路：组件 XML → daemon 扫描 → 引擎进程自行发现总线（--address 在测试
# 组件里显式指定，因为隔离 daemon 不写地址文件）→ Factory.CreateEngine →
# ProcessKeyEvent → preedit/lookup/commit 信号 → 面板 CandidateClicked 点选。
#
# 依赖：ibus-daemon、python3-gi（PyGObject）。
# 用法：scripts/e2e-ibus.sh
#
# 绝不触碰桌面会话里真实运行的 ibus-daemon：全程用私有总线地址
# （-a unix:path=<临时目录>/bus），pgrep/pkill 都按该路径过滤。
set -uo pipefail
cd "$(dirname "$0")/.."

command -v ibus-daemon >/dev/null 2>&1 || { echo "缺少 ibus-daemon" >&2; exit 77; }
python3 -c 'import gi; gi.require_version("Gio", "2.0"); from gi.repository import Gio, GLib' \
  >/dev/null 2>&1 || { echo "缺少 python3-gi（PyGObject）" >&2; exit 77; }
DICT="${IME_BENCH_DICT:-build/zh-rime-ice.ridx}"
[[ -f "$DICT" ]] || { echo "缺少词库 $DICT" >&2; exit 77; }

NAME=kivo-ibus-$$
RT="/tmp/$NAME"
ADDR="unix:path=$RT/bus"
LOG="build/e2e/ibus"
rm -rf "$RT"; mkdir -p "$RT/component" "$RT/config" "$LOG"; chmod 700 "$RT"
export XDG_CONFIG_HOME="$RT/config"
export IBUS_COMPONENT_PATH="$RT/component"
unset IBUS_ADDRESS

cargo build -q -p ime-frontend-ibus || exit 1
EXE="$PWD/target/debug/ime-frontend-ibus"

cat > "$RT/component/kivo.xml" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<component>
    <name>org.freedesktop.IBus.Kivo</name>
    <description>Kivo 拼音输入法（e2e）</description>
    <exec>$EXE --ibus --dict $PWD/$DICT --address $ADDR</exec>
    <version>e2e</version>
    <author>Kivo</author>
    <license>GPL-3.0-only</license>
    <engines exec="$EXE --xml"/>
</component>
EOF

cleanup() {
  local pid
  pid="$(pgrep -f -- "ibus-daemon.*$RT/bus" | head -1)"
  [[ -n "$pid" ]] && kill "$pid" 2>/dev/null || true
  pkill -f -- "ime-frontend-ibus --ibus.*$RT/bus" 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$RT"
}
trap cleanup EXIT

# -d 让 daemon 脱离本脚本存活（非 -d 时它监测父进程，脚本一退就被带走）；
# -t none 跳过 registry 缓存，强制扫描 IBUS_COMPONENT_PATH；
# -n e2e 用非 gnome 名，避免与真实会话的全局引擎设置混淆。
ibus-daemon -s -v -d -t none -n e2e -a "$ADDR" > "$LOG/daemon.log" 2>&1 \
  || { echo "ibus-daemon 起不来"; cat "$LOG/daemon.log"; exit 1; }
for _ in $(seq 1 100); do [[ -S "$RT/bus" ]] && break; sleep 0.05; done
[[ -S "$RT/bus" ]] || { echo "总线 socket 没出现"; cat "$LOG/daemon.log"; exit 1; }

cat > "$RT/probe.py" <<'PY'
import sys
from gi.repository import Gio, GLib

addr = sys.argv[1]
conn = Gio.DBusConnection.new_for_address_sync(
    addr,
    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
    | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
    None,
    None,
)

BUS = "org.freedesktop.IBus"
ROOT = "/org/freedesktop/IBus"
CTX_IFACE = "org.freedesktop.IBus.InputContext"

failures = []

def ok(cond, what):
    print(("ok   " if cond else "FAIL ") + what)
    if not cond:
        failures.append(what)

def call(dest, path, iface, method, params):
    return conn.call_sync(dest, path, iface, method, params, None,
                          Gio.DBusCallFlags.NONE, 5000, None)

class Recorder:
    def __init__(self, path):
        self.signals = []
        conn.signal_subscribe(BUS, CTX_IFACE, None, path, None,
                              Gio.DBusSignalFlags.NONE, self._on)

    def _on(self, _c, _s, _path, _iface, signal, params):
        self.signals.append((signal, params.unpack()))

    def wait(self, ms=1200):
        loop = GLib.MainLoop()
        GLib.timeout_add(ms, loop.quit)
        loop.run()

    def commits(self):
        return [p[0][2] for (n, p) in self.signals if n == "CommitText"]

    def preedits(self):
        return [p[0][2] for (n, p) in self.signals if n == "UpdatePreeditText"]

    def lookups(self):
        return [([t[2] for t in p[0][7]], p[1]) for (n, p) in self.signals
                if n == "UpdateLookupTable"]

def open_context(name):
    return call(BUS, ROOT, BUS, "CreateInputContext",
                GLib.Variant("(s)", (name,))).unpack()[0]

def press(ctx, keyval):
    return call(BUS, ctx, CTX_IFACE, "ProcessKeyEvent",
                GLib.Variant("(uuu)", (keyval, 0, 0))).unpack()[0]

call(BUS, ROOT, BUS, "SetGlobalEngine", GLib.Variant("(s)", ("kivo",)))

# 第一段：键盘输入 n i 空格 → 候选表 + 上屏「你」。
ctx = open_context("e2e-typing")
rec = Recorder(ctx)
call(BUS, ctx, CTX_IFACE, "SetCapabilities", GLib.Variant("(u)", (13,)))
call(BUS, ctx, CTX_IFACE, "FocusIn", None)
handled = [press(ctx, k) for k in (0x6E, 0x69, 0x20)]
rec.wait()
ok(all(handled), f"三个键都返回 handled（实际 {handled}）")
ok(rec.commits() == ["\u4f60"], f"空格整串上屏 == 你（实际 {rec.commits()}）")
preedits = rec.preedits()
ok("n" in preedits and "ni" in preedits, f"preedit 经过 n / ni（实际 {preedits}）")
ok(preedits[-1:] == [""], f"上屏后 preedit 清空（实际 {preedits}）")
pages = rec.lookups()
shown = [items for (items, visible) in pages if visible]
# shown 的最后一项是敲完 n i 的候选表（0.4.1 起单字母 n 也有候选，
# 第一项是 "n" 的页，不能拿来断言 "ni" 的首选）。
ok(bool(shown) and shown[-1][:1] == ["\u4f60"] and len(shown[-1]) == 8,
   f"候选表首条 == 你 且一页 8 条（实际 {shown[-1:]}）")
ok([visible for (_items, visible) in pages][-1:] == [False],
   "上屏后候选表隐藏")

# 第二段：模拟面板点选第 5 条候选（index=4，0 基）→ 上屏「拟」。
# daemon 的 panelproxy 按 well-known name 匹配信号，所以先占住这个名
# （隔离总线上没有真实面板，reply 1 = 拿到 PrimaryOwner）。
reply = call("org.freedesktop.DBus", "/org/freedesktop/DBus",
             "org.freedesktop.DBus", "RequestName",
             GLib.Variant("(su)", ("org.freedesktop.IBus.Panel", 0))).unpack()[0]
ok(reply == 1, f"占用面板总线名（reply={reply}）")
ctx2 = open_context("e2e-click")
rec2 = Recorder(ctx2)
call(BUS, ctx2, CTX_IFACE, "SetCapabilities", GLib.Variant("(u)", (13,)))
call(BUS, ctx2, CTX_IFACE, "FocusIn", None)
press(ctx2, 0x6E)
press(ctx2, 0x69)
conn.emit_signal(None, "/org/freedesktop/IBus/Panel",
                 "org.freedesktop.IBus.Panel", "CandidateClicked",
                 GLib.Variant("(uuu)", (4, 0, 0)))
rec2.wait()
ok(rec2.commits() == ["\u62df"], f"面板点选上屏 == 拟（实际 {rec2.commits()}）")

# 第三段：Shift 单击切英文后，按住 Shift 打大写字母（Shift+A），
# 松开 Shift 不得误切回中文；之后再单击 Shift 仍能正常切回。
ctx3 = open_context("e2e-shift-chord")
rec3 = Recorder(ctx3)
# 15 = PREEDIT_TEXT | AUXILIARY_TEXT | LOOKUP_TABLE | FOCUS；
# 客户端不声明 AUXILIARY_TEXT（1<<1）时 daemon 不会转发 aux 信号。
call(BUS, ctx3, CTX_IFACE, "SetCapabilities", GLib.Variant("(u)", (15,)))
call(BUS, ctx3, CTX_IFACE, "FocusIn", None)

RELEASE = 1 << 30
SHIFT = 1 << 0

def key_event(keyval, state=0):
    return call(BUS, ctx3, CTX_IFACE, "ProcessKeyEvent",
                GLib.Variant("(uuu)", (keyval, 0, state))).unpack()[0]

def aux_texts(start=0):
    return [p[0][2] for (n, p) in rec3.signals[start:]
            if n == "UpdateAuxiliaryText"]

key_event(0xffe1)                 # Shift 按下
key_event(0xffe1, RELEASE)        # Shift 松开 → 切英文
rec3.wait()
ok(aux_texts()[-1:] == ["\u82f1\u6587"],
   f"单击 Shift 切到英文（实际 {aux_texts()}）")

mark = len(rec3.signals)
key_event(0xffe1)                 # 按住 Shift
passed = key_event(0x41, SHIFT)   # Shift+A（大写 A）
ok(not passed, "英文模式下 Shift+A 必须交还应用")
key_event(0x41, RELEASE | SHIFT)
key_event(0xffe1, RELEASE)        # 松开 Shift
rec3.wait()
ok("\u4e2d\u6587" not in aux_texts(mark),
   f"Shift+字母后松开不得切回中文（实际 {aux_texts(mark)}）")

key_event(0xffe1)
key_event(0xffe1, RELEASE)
rec3.wait()
ok(aux_texts()[-1:] == ["\u4e2d\u6587"],
   f"组合之后单击 Shift 仍能切回中文（实际 {aux_texts()}）")

sys.exit(1 if failures else 0)
PY

if python3 "$RT/probe.py" "$ADDR"; then
  echo "E2E IBus 通过"
else
  echo "E2E IBus 失败（daemon 日志见 $LOG/daemon.log）" >&2
  exit 1
fi
