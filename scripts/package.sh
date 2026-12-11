#!/usr/bin/env bash
# 打 release 包：通用 tarball + Debian .deb + Arch .pkg.tar.zst。
#
#   scripts/package.sh            # 构建并打包
#   scripts/package.sh --skip-build
#
# 产物在 dist/：
#   rustime-<ver>-linux-x86_64.tar.gz
#   rustime_<ver>_amd64.deb
#   rustime-<ver>-1-x86_64.pkg.tar.zst
#
# Arch 包在没有 makepkg/pacman 的机器上按包格式直接组装（tar + zstd + .PKGINFO/.INSTALL），
# 内容与 deb 同一份；packaging/PKGBUILD 供 Arch 用户用 makepkg 复现。
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION="$(awk -F'"' '/^\[workspace.package\]/{f=1} f&&/^version =/{print $2; exit}' Cargo.toml)"
ARCH_DEB=amd64
ARCH_TAR=x86_64
DIST="$PWD/dist"
NAME="rustime-$VERSION-linux-$ARCH_TAR"
ROOT="$DIST/$NAME"
DICT="build/zh-rime-ice.ridx"

[[ -n "$VERSION" ]] || { echo "读不出版本号" >&2; exit 1; }
[[ -f "$DICT" ]] || {
  echo "缺少词库 $DICT；先 scripts/fetch-rime-ice.sh + ime-dict-tool build（见 README）" >&2
  exit 1
}
[[ -f third_party/rime-ice/LICENSE ]] || {
  echo "缺少 third_party/rime-ice/LICENSE（复核 rime-ice 的 GPL 许可声明）" >&2
  exit 1
}

if [[ "${1:-}" != "--skip-build" ]]; then
  cargo build --release -p ime-frontend-wayland -p ime-frontend-ibus -p ime-settings
fi
for bin in ime-frontend-wayland ime-frontend-ibus ime-settings; do
  [[ -x "target/release/$bin" ]] || { echo "缺少 target/release/$bin" >&2; exit 1; }
done

rm -rf "$ROOT" "$DIST/deb-root" "$DIST"/rustime_*.deb "$DIST"/rustime-*.tar.gz
mkdir -p "$ROOT"/{bin,lib/systemd/user,share/rustime/{icons,fonts/{jetbrains,cjk}},share/ibus/component,share/licenses/rustime,share/doc/rustime}

install -m755 target/release/ime-frontend-wayland target/release/ime-frontend-ibus target/release/ime-settings "$ROOT/bin/"
if command -v strip >/dev/null 2>&1; then
  strip --strip-unneeded "$ROOT/bin/"*
fi
# tarball 里的组件 XML 保留 @EXEC@/@DICT@ 占位，install.sh 按用户前缀展开
# （系统前缀 /usr 时才会真正装进 ibus 的组件目录，见 install.sh 里的说明）。
sed "s|@VERSION@|$VERSION|g" packaging/ibus/rustime.xml.in > "$ROOT/share/ibus/component/rustime.xml"
install -m644 assets/themes/theme.toml "$ROOT/share/rustime/"
install -m644 "$DICT" "$ROOT/share/rustime/"
install -m644 assets/icons/*.svg "$ROOT/share/rustime/icons/"
install -m644 assets/fonts/JetBrainsMono-2.304/fonts/ttf/JetBrainsMono-Regular.ttf \
  assets/fonts/JetBrainsMono-2.304/fonts/ttf/JetBrainsMono-Bold.ttf \
  assets/fonts/JetBrainsMono-2.304/OFL.txt \
  assets/fonts/JetBrainsMono-2.304/AUTHORS.txt \
  "$ROOT/share/rustime/fonts/jetbrains/"
install -m644 assets/fonts/cjk/NotoSansCJK-Regular.ttc assets/fonts/cjk/LICENSE-NotoSansCJK.txt \
  "$ROOT/share/rustime/fonts/cjk/"
install -m644 LICENSE LICENSE_DECISION.md CHANGELOG.md "$ROOT/share/licenses/rustime/"
install -m644 third_party/rime-ice/LICENSE "$ROOT/share/licenses/rustime/LICENSE-rime-ice"
install -m644 packaging/systemd/rust-ime.service "$ROOT/lib/systemd/user/"
install -m644 docs/install.md "$ROOT/share/doc/rustime/"
install -m755 packaging/install.sh packaging/uninstall.sh "$ROOT/"

# 通用 tarball（单位里的 @PREFIX@ 由 install.sh 展开）。
tar -C "$DIST" -czf "$DIST/$NAME.tar.gz" "$NAME"

# ---- Debian ----
DEB="$DIST/deb-root"
mkdir -p "$DEB/DEBIAN" "$DEB/usr/bin" "$DEB/usr/lib/systemd/user" \
  "$DEB/usr/share/doc/rustime" "$DEB/usr/share/licenses/rustime"
cp -a "$ROOT/bin/"* "$DEB/usr/bin/"
mkdir -p "$DEB/usr/share/rustime"
cp -a "$ROOT/share/rustime/"* "$DEB/usr/share/rustime/"
sed 's|@PREFIX@|/usr|g' packaging/systemd/rust-ime.service > "$DEB/usr/lib/systemd/user/rust-ime.service"
# IBus 组件：deb/Arch 里所有路径都在 /usr 下，直接展开成最终文件。
install -d "$DEB/usr/share/ibus/component"
sed -e "s|@EXEC@|/usr/bin/ime-frontend-ibus|g" \
    -e "s|@DICT@|/usr/share/rustime/zh-rime-ice.ridx|g" \
    -e "s|@VERSION@|$VERSION|g" packaging/ibus/rustime.xml.in \
  > "$DEB/usr/share/ibus/component/rustime.xml"
cp -a "$ROOT/share/licenses/rustime/"* "$DEB/usr/share/licenses/rustime/"
cp docs/install.md "$DEB/usr/share/doc/rustime/"
gzip -9 -c CHANGELOG.md > "$DEB/usr/share/doc/rustime/changelog.gz"
cp packaging/debian/copyright "$DEB/usr/share/doc/rustime/copyright"

SIZE_KB="$(du -sk --exclude=DEBIAN "$DEB" | cut -f1)"
sed -e "s/@VERSION@/$VERSION/" -e "s/@ARCH@/$ARCH_DEB/" -e "s/@SIZE@/$SIZE_KB/" \
  packaging/debian/control > "$DEB/DEBIAN/control"
cat > "$DEB/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
# 只刷新 user manager 的 unit 缓存；不擅自启用（只有支持 input-method-v2 的会话用它）。
if command -v systemctl >/dev/null 2>&1; then
  systemctl --global daemon-reload 2>/dev/null || true
fi
if [ -f /usr/share/ibus/component/rustime.xml ]; then
  echo "IBus 组件已安装：GNOME/KDE 重新登录后，在「设置 → 键盘 → 输入源」添加「RustIME 拼音」。"
fi
echo "RustIME 已安装。启用步骤见 /usr/share/doc/rustime/install.md"
exit 0
EOF
cat > "$DEB/DEBIAN/prerm" <<'EOF'
#!/bin/sh
set -e
exit 0
EOF
chmod 755 "$DEB/DEBIAN/postinst" "$DEB/DEBIAN/prerm"
dpkg-deb --build --root-owner-group "$DEB" "$DIST/rustime_${VERSION}_${ARCH_DEB}.deb" >/dev/null

# ---- Arch（无 makepkg 时按包格式手工组装；pacman 只强制要求 .PKGINFO）----
ARCH_PKG="$DIST/rustime-${VERSION}-1-x86_64.pkg.tar.zst"
if command -v zstd >/dev/null 2>&1; then
  ARCH_ROOT="$DIST/arch-root"
  rm -rf "$ARCH_ROOT"
  cp -a "$DEB" "$ARCH_ROOT"
  rm -rf "$ARCH_ROOT/DEBIAN"
  install -m644 packaging/arch/.INSTALL "$ARCH_ROOT/.INSTALL"
  SIZE_BYTES="$(du -sb --exclude=DEBIAN "$DEB" | cut -f1)"
  cat > "$ARCH_ROOT/.PKGINFO" <<EOF
pkgname = rustime
pkgbase = rustime
pkgver = $VERSION-1
pkgdesc = Pinyin input method for Wayland (input-method-v2)
builddate = $(date +%s)
packager = RustIME contributors
size = $SIZE_BYTES
arch = x86_64
license = GPL-3.0-only
depend = glibc
depend = dbus
depend = libxkbcommon
depend = systemd-libs
depend = gcc-libs
depend = wayland
depend = libglvnd
optdepend = noto-fonts-cjk: system-wide CJK font (package bundles Noto Sans CJK already)
provides = rustime
conflicts = rustime-git
EOF
  tar --zstd --owner=0 --group=0 --numeric-owner -C "$ARCH_ROOT" \
    -cf "$ARCH_PKG" .PKGINFO .INSTALL usr
else
  echo "缺少 zstd，跳过 Arch 包" >&2
  ARCH_PKG=
fi

echo
echo "产物："
ls -lh "$DIST/$NAME.tar.gz" "$DIST/rustime_${VERSION}_${ARCH_DEB}.deb"
[[ -n "$ARCH_PKG" ]] && ls -lh "$ARCH_PKG"
echo
echo "tarball 内容："
tar -tzf "$DIST/$NAME.tar.gz" | sed 's|^[^/]*/||' | grep -v '/$' | sort | head -40
echo
echo "deb 元数据："
dpkg-deb --info "$DIST/rustime_${VERSION}_${ARCH_DEB}.deb" | sed -n '1,20p'
if [[ -n "$ARCH_PKG" ]]; then
  echo
  echo "Arch 包元数据："
  tar --zstd -xOf "$ARCH_PKG" .PKGINFO
fi
