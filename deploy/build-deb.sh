#!/usr/bin/env bash
# 构建 GPUI 原生界面的本地 deb 包。
#
# 先构建：
#   cargo build --release --manifest-path gpui-app/Cargo.toml --bin apt-gui-gpui
#   cargo build --release --manifest-path src-tauri/Cargo.toml --bin apt-gui-helper
#
# 然后：
#   bash deploy/build-deb.sh
#
# 产物：gpui-app/target/deb/apt-gui-gpui_<version>_<arch>.deb

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="${VERSION:-0.1.1}"
ARCH="${ARCH:-$(dpkg --print-architecture)}"
OUT="${OUT:-$ROOT/gpui-app/target/deb}"
BIN="$ROOT/gpui-app/target/release/apt-gui-gpui"
HELPER="$ROOT/src-tauri/target/release/apt-gui-helper"
POLICY="$ROOT/deploy/org.aptgui.policy"
DESKTOP="$ROOT/deploy/apt-gui-gpui.desktop"
ICON="$ROOT/src-tauri/icons/128x128.png"

if [[ ! -x "$BIN" ]]; then
  echo "错误：缺少 $BIN，先构建 release 主程序" >&2
  exit 1
fi
if [[ ! -x "$HELPER" ]]; then
  echo "错误：缺少 $HELPER，先构建 release helper" >&2
  exit 1
fi

STAGE="$OUT/apt-gui-gpui_${VERSION}_${ARCH}"
DEB="$OUT/apt-gui-gpui_${VERSION}_${ARCH}.deb"
rm -rf "$STAGE" "$DEB"
mkdir -p "$STAGE/DEBIAN"

install -Dm755 "$BIN" "$STAGE/usr/bin/apt-gui-gpui"
install -Dm755 "$HELPER" "$STAGE/usr/libexec/apt-gui-helper"
install -Dm644 "$POLICY" "$STAGE/usr/share/polkit-1/actions/org.aptgui.policy"
install -Dm644 "$DESKTOP" "$STAGE/usr/share/applications/apt-gui-gpui.desktop"
install -Dm644 "$ICON" "$STAGE/usr/share/icons/hicolor/128x128/apps/apt-gui-gpui.png"

# 从实际链接库推导依赖；GPUI 运行时还会动态加载字体/Wayland/GL 库，补充常见包。
LINKED="$(for lib in $(ldd "$BIN" | awk '/=> \// {print $3}'); do
  owner="$(dpkg -S "$(readlink -f "$lib")" 2>/dev/null | cut -d: -f1 || true)"
  if [ -n "$owner" ]; then echo "$owner"; fi
done | sort -u | paste -sd, -)"
DEPS="${LINKED:+$LINKED, }libfontconfig1, libfreetype6, libwayland-client0, libwayland-cursor0, libwayland-egl1, libgl1, libegl1, libvulkan1, pkexec | policykit-1, apt, dpkg"

cat >"$STAGE/DEBIAN/control" <<EOF
Package: apt-gui-gpui
Version: $VERSION
Section: admin
Priority: optional
Architecture: $ARCH
Maintainer: apt-gui contributors <noreply@example.invalid>
Depends: $DEPS
Description: APT package manager with a native GPUI interface
 A graphical APT package manager built with GPUI and Ely.
 It previews transactions, streams apt output, supports cancellation,
 history, file ownership queries, hold/unhold and a persisted theme.
EOF

cat >"$STAGE/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
chmod 0755 /usr/libexec/apt-gui-helper
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database /usr/share/applications >/dev/null 2>&1 || true
fi
exit 0
EOF
chmod 0755 "$STAGE/DEBIAN/postinst"

chmod 0755 "$STAGE/usr/bin/apt-gui-gpui" "$STAGE/usr/libexec/apt-gui-helper"
dpkg-deb --build --root-owner-group "$STAGE" "$DEB"
echo
dpkg-deb --info "$DEB"
echo
dpkg-deb --contents "$DEB"
echo
echo "产物：$DEB"
