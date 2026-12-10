#!/bin/bash
#
# apt-gui 特权 helper 安装脚本（M5 / FR-09 / DEC-03）
#
# 作用：
#   1. 把编译好的 apt-gui-helper 复制到 /usr/libexec/（root 可执行位置）
#   2. 安装 polkit action 定义 org.aptgui.manage-packages
#   3. 设置正确权限（helper 需可被普通用户经 pkexec 拉起）
#
# 用法：
#   sudo bash deploy/install-helper.sh [HELPER_BIN]
#
#   HELPER_BIN 默认取 target/release/apt-gui-helper（release 构建）。
#   开发期可用 debug 构建：
#     cargo build -p apt-gui --bin apt-gui-helper
#     sudo bash deploy/install-helper.sh target/debug/apt-gui-helper
#
# 安全说明：
#   - helper 以 root 运行，仅接受结构化参数（--op / --pkg），内部白名单拼装 apt 命令。
#   - polkit action 对活跃会话为 auth_admin_keep：授权由 polkit 最多保持 5 分钟，
#     应用按用户设置提前撤销（F4）；helper 自身不缓存 root（OI-04）。

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

# 目标安装路径
HELPER_DEST="/usr/libexec/apt-gui-helper"
POLICY_SRC="$(dirname "$0")/org.aptgui.policy"
POLICY_DEST="/usr/share/polkit-1/actions/org.aptgui.policy"

# 源 helper 二进制（可覆盖）
HELPER_SRC="${1:-$ROOT/target/release/apt-gui-helper}"

if [[ ! -f "$HELPER_SRC" ]]; then
  echo "错误：找不到 helper 二进制: $HELPER_SRC"
  echo "请先构建：cargo build --bin apt-gui-helper（或传 debug 路径）"
  exit 1
fi

echo "==> 安装 helper 到 $HELPER_DEST"
install -D -m 0755 -o root -g root "$HELPER_SRC" "$HELPER_DEST"

echo "==> 安装 polkit action 到 $POLICY_DEST"
install -D -m 0644 -o root -g root "$POLICY_SRC" "$POLICY_DEST"

echo "==> 校验 polkit policy 是否已注册并生效"
if command -v pkaction >/dev/null 2>&1; then
  # 旧版 policy 曾因 XML 注释里的 `--` 被 polkit 整份忽略；只看「文件已复制」
  # 不够，必须确认 action 真的被 polkit 读到，否则 F4 的保持授权会静默失效。
  if ! ACTION_INFO="$(pkaction --verbose --action-id org.aptgui.manage-packages 2>&1)"; then
    echo "错误：polkit 未注册 org.aptgui.manage-packages" >&2
    echo "$ACTION_INFO" >&2
    exit 1
  fi
  if ! grep -Eq '^[[:space:]]*implicit active:[[:space:]]+auth_admin_keep$' <<<"$ACTION_INFO"; then
    echo "错误：policy 已安装，但 allow_active 不是 auth_admin_keep" >&2
    echo "$ACTION_INFO" >&2
    exit 1
  fi
  echo "    polkit action 已注册: org.aptgui.manage-packages（allow_active=auth_admin_keep）"
else
  echo "警告：系统没有 pkaction，跳过 polkit 注册校验" >&2
fi

echo ""
echo "安装完成。"
echo "helper: $HELPER_DEST"
echo "policy: $POLICY_DEST"
echo "现在可从普通用户调用: pkexec $HELPER_DEST --op autoremove"
