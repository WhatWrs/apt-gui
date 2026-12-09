#!/usr/bin/env bash
# 安装 GPUI 原生界面（第一阶段/第二阶段/第三阶段已落码，尚未移除 Tauri 应用）。
#
# 用法：
#   sudo bash deploy/install-gpui.sh              # 安装到 /usr
#   bash deploy/install-gpui.sh --user            # 安装到 ~/.local
#   DESTDIR=/tmp/pkg bash deploy/install-gpui.sh  # 打包/测试用
#
# 本脚本只安装主程序、desktop 入口和图标；helper/polkit 仍由
# deploy/install-helper.sh 安装（需要 root）。

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="${PREFIX:-/usr}"
DESTDIR="${DESTDIR:-}"
BIN="${BIN:-$ROOT/gpui-app/target/release/apt-gui-gpui}"
DESKTOP="$ROOT/deploy/apt-gui-gpui.desktop"
ICON="$ROOT/src-tauri/icons/128x128.png"

if [[ "${1:-}" == "--user" ]]; then
  PREFIX="$HOME/.local"
  shift
fi

if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
  sed -n '1,18p' "${BASH_SOURCE[0]}"
  exit 0
fi

if [[ ! -x "$BIN" ]]; then
  echo "错误：找不到可执行文件 $BIN" >&2
  echo "先运行：cargo build --release --manifest-path gpui-app/Cargo.toml --bin apt-gui-gpui" >&2
  exit 1
fi

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$DESKTOP"
fi

APP_DIR="${DESTDIR}${PREFIX}/share/applications"
ICON_DIR="${DESTDIR}${PREFIX}/share/icons/hicolor/128x128/apps"
BIN_DIR="${DESTDIR}${PREFIX}/bin"

install -Dm755 "$BIN" "$BIN_DIR/apt-gui-gpui"
install -Dm644 "$DESKTOP" "$APP_DIR/apt-gui-gpui.desktop"
install -Dm644 "$ICON" "$ICON_DIR/apt-gui-gpui.png"

if command -v update-desktop-database >/dev/null 2>&1 && [[ -z "$DESTDIR" ]]; then
  update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
fi

echo "已安装："
echo "  $BIN_DIR/apt-gui-gpui"
echo "  $APP_DIR/apt-gui-gpui.desktop"
echo "  $ICON_DIR/apt-gui-gpui.png"
echo
echo "helper/polkit 仍需单独安装（root）："
echo "  sudo bash deploy/install-helper.sh src-tauri/target/release/apt-gui-helper"
