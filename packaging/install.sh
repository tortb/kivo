#!/usr/bin/env bash
# Kivo 通用 tarball 安装脚本。
#
#   ./install.sh                 # 装到 ~/.local（推荐）
#   ./install.sh --prefix /usr   # 装到系统（需要 sudo）
#   ./install.sh --enable        # 安装后顺手 systemctl --user enable --now
#
# 不会修改任何桌面配置文件；sway/Hyprland 的启用片段见 share/doc/kivo/install.md。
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

install -d "$PREFIX/bin" "$PREFIX/share/kivo/icons" \
  "$PREFIX/share/kivo/fonts/jetbrains" "$PREFIX/share/kivo/fonts/cjk" \
  "$PREFIX/share/licenses/kivo" "$PREFIX/share/doc/kivo"
install -m755 "$HERE/bin/ime-frontend-wayland" "$HERE/bin/ime-frontend-ibus" "$HERE/bin/ime-settings" "$PREFIX/bin/"
install -m644 "$HERE/share/kivo/theme.toml" "$PREFIX/share/kivo/"
install -m644 "$HERE/share/kivo/zh-rime-ice.ridx" "$PREFIX/share/kivo/"
install -m644 "$HERE/share/kivo/icons/"*.svg "$PREFIX/share/kivo/icons/"
install -m644 "$HERE/share/kivo/fonts/jetbrains/"* "$PREFIX/share/kivo/fonts/jetbrains/"
install -m644 "$HERE/share/kivo/fonts/cjk/"* "$PREFIX/share/kivo/fonts/cjk/"
install -m644 "$HERE/share/licenses/kivo/"* "$PREFIX/share/licenses/kivo/"
install -m644 "$HERE/share/doc/kivo/install.md" "$PREFIX/share/doc/kivo/"

# IBus 组件（GNOME/KDE 的输入源入口）。libibus 只扫描编译期固定的
# /usr/share/ibus/component（用户级目录在其源码里被禁用），所以只有
# --prefix /usr 的安装才能启用这条通道；~/.local 安装只给提示。
IBUS_XML=/usr/share/ibus/component/kivo.xml
if [[ "$PREFIX" == "/usr" ]]; then
  install -d /usr/share/ibus/component
  sed -e "s|@EXEC@|$PREFIX/bin/ime-frontend-ibus|g" \
      -e "s|@DICT@|$PREFIX/share/kivo/zh-rime-ice.ridx|g" \
      "$HERE/share/ibus/component/kivo.xml" > "$IBUS_XML"
  echo "已安装 IBus 组件: $IBUS_XML"
fi

# systemd user unit：tarball 默认装到用户目录，单位放 ~/.config/systemd/user。
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
install -d "$UNIT_DIR"
sed "s|@PREFIX@|$PREFIX|g" "$HERE/lib/systemd/user/kivo.service" \
  > "$UNIT_DIR/kivo.service"
echo "已安装 systemd user unit: $UNIT_DIR/kivo.service"

if [[ "$ENABLE" == "1" ]]; then
  if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload
    systemctl --user enable --now kivo.service
    echo "已启用 kivo.service（仅 sway/Hyprland 等支持 input-method-v2 的会话可用）"
  else
    echo "没有 systemctl：请把 $PREFIX/bin/ime-frontend-wayland 加到会话自启" >&2
  fi
else
  cat <<EOF

下一步（二选一）：
  systemd 会话：systemctl --user daemon-reload && systemctl --user enable --now kivo.service
  sway/Hyprland：把下面一行放进 sway config / Hyprland exec-once：
    exec $PREFIX/bin/ime-frontend-wayland --dict $PREFIX/share/kivo/zh-rime-ice.ridx
  并设置环境变量（或写进 systemd unit）：
    KIVO_CONFIG=$PREFIX/share/kivo/theme.toml
    KIVO_ICONS=$PREFIX/share/kivo/icons
    KIVO_CJK_FONTS=$PREFIX/share/kivo/fonts/cjk
    KIVO_LATIN_FONTS=$PREFIX/share/kivo/fonts/jetbrains
EOF
fi

if [[ "$PREFIX" == "/usr" ]]; then
  cat <<EOF

GNOME / KDE（IBus 通道）：
  注销重新登录（或重启 ibus-daemon），再到「设置 → 键盘 → 输入源」添加
  「Kivo 拼音」。单击 Shift 切换中英。候选窗由桌面原生渲染。
EOF
else
  cat <<EOF

GNOME / KDE（IBus 通道）：当前是用户级安装，libibus 不扫描用户组件目录。
  要启用请改用系统级安装：sudo ./install.sh --prefix /usr
  或使用发行版安装包（deb / Arch）。
EOF
fi
