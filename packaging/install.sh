#!/usr/bin/env bash
# RustIME 通用 tarball 安装脚本。
#
#   ./install.sh                 # 装到 ~/.local（推荐）
#   ./install.sh --prefix /usr   # 装到系统（需要 sudo）
#   ./install.sh --enable        # 安装后顺手 systemctl --user enable --now
#
# 不会修改任何桌面配置文件；sway/Hyprland 的启用片段见 share/doc/rustime/install.md。
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
PREFIX="${HOME}/.local"
ENABLE=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      [[ $# -ge 2 ]] || { echo "--prefix 后面要跟路径" >&2; exit 2; }
      PREFIX="$2"; shift 2 ;;
    --enable) ENABLE=1; shift ;;
    -h|--help)
      sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "不认识的参数: $1" >&2; exit 2 ;;
  esac
done

PREFIX="$(mkdir -p "$PREFIX" && cd "$PREFIX" && pwd)"
echo "安装前缀: $PREFIX"

install -d "$PREFIX/bin" "$PREFIX/share/rustime/icons" \
  "$PREFIX/share/rustime/fonts/jetbrains" "$PREFIX/share/rustime/fonts/cjk" \
  "$PREFIX/share/licenses/rustime" "$PREFIX/share/doc/rustime"
install -m755 "$HERE/bin/ime-frontend-wayland" "$PREFIX/bin/"
install -m755 "$HERE/bin/ime-settings" "$PREFIX/bin/"
install -m644 "$HERE/share/rustime/theme.toml" "$PREFIX/share/rustime/"
install -m644 "$HERE/share/rustime/zh-rime-ice.ridx" "$PREFIX/share/rustime/"
install -m644 "$HERE/share/rustime/icons/"*.svg "$PREFIX/share/rustime/icons/"
install -m644 "$HERE/share/rustime/fonts/jetbrains/"* "$PREFIX/share/rustime/fonts/jetbrains/"
install -m644 "$HERE/share/rustime/fonts/cjk/"* "$PREFIX/share/rustime/fonts/cjk/"
install -m644 "$HERE/share/licenses/rustime/"* "$PREFIX/share/licenses/rustime/"
install -m644 "$HERE/share/doc/rustime/install.md" "$PREFIX/share/doc/rustime/"

# systemd user unit：tarball 默认装到用户目录，单位放 ~/.config/systemd/user。
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
install -d "$UNIT_DIR"
sed "s|@PREFIX@|$PREFIX|g" "$HERE/lib/systemd/user/rust-ime.service" \
  > "$UNIT_DIR/rust-ime.service"
echo "已安装 systemd user unit: $UNIT_DIR/rust-ime.service"

if [[ "$ENABLE" == "1" ]]; then
  if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload
    systemctl --user enable --now rust-ime.service
    echo "已启用 rust-ime.service（仅 sway/Hyprland 等支持 input-method-v2 的会话可用）"
  else
    echo "没有 systemctl：请把 $PREFIX/bin/ime-frontend-wayland 加到会话自启" >&2
  fi
else
  cat <<EOF

下一步（二选一）：
  systemd 会话：systemctl --user daemon-reload && systemctl --user enable --now rust-ime.service
  sway/Hyprland：把下面一行放进 sway config / Hyprland exec-once：
    exec $PREFIX/bin/ime-frontend-wayland --dict $PREFIX/share/rustime/zh-rime-ice.ridx
  并设置环境变量（或写进 systemd unit）：
    RUSTIME_CONFIG=$PREFIX/share/rustime/theme.toml
    RUSTIME_ICONS=$PREFIX/share/rustime/icons
    RUSTIME_CJK_FONTS=$PREFIX/share/rustime/fonts/cjk
    RUSTIME_LATIN_FONTS=$PREFIX/share/rustime/fonts/jetbrains

限制：当前前端使用 wlroots 系的 input-method-v2；GNOME/Mutter 与 KWin 不提供该协议，
详见 $PREFIX/share/doc/rustime/install.md。
EOF
fi
