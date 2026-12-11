#!/usr/bin/env bash
# 卸载 RustIME（tarball 安装）。
set -euo pipefail

PREFIX="${HOME}/.local"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix) PREFIX="$2"; shift 2 ;;
    -h|--help) sed -n '2,4p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "不认识的参数: $1" >&2; exit 2 ;;
  esac
done

if command -v systemctl >/dev/null 2>&1; then
  systemctl --user disable --now rust-ime.service 2>/dev/null || true
  rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/rust-ime.service"
  systemctl --user daemon-reload 2>/dev/null || true
fi

rm -f "$PREFIX/bin/ime-frontend-wayland" "$PREFIX/bin/ime-frontend-ibus" "$PREFIX/bin/ime-settings"
rm -rf "$PREFIX/share/rustime" "$PREFIX/share/licenses/rustime" "$PREFIX/share/doc/rustime"
if [[ "$PREFIX" == "/usr" ]]; then
  rm -f /usr/share/ibus/component/rustime.xml
  echo "IBus 组件已移除：注销重新登录（或重启 ibus-daemon）后输入源列表里不再出现 RustIME。"
fi
echo "已卸载（前缀 $PREFIX）。用户配置 ~/.config/rustime/theme.toml 保留未动。"
