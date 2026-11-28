#!/bin/sh
# 岛仔一键打包入口（Git Bash / MSYS 用）
# 自动定位 bun：优先系统 PATH，其次 WorkBuddy 托管运行时（取版本号最大的）。
# 用法与 bun run package 完全一致，例如：
#   ./package.sh
#   ./package.sh --skip-build
#   ./package.sh --out D:/tmp/out

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd) || exit 1
cd "$SCRIPT_DIR" || exit 1

# 1) 系统 PATH 里已有的 bun
if command -v bun >/dev/null 2>&1; then
  exec bun run package "$@"
fi

# 2) WorkBuddy 托管的 bun.exe
BUN_BASE="$HOME/.workbuddy/binaries/node/versions"
if [ -d "$BUN_BASE" ]; then
  BUN_EXE=$(find "$BUN_BASE" -path '*/node_modules/bun/bin/bun.exe' -type f 2>/dev/null | sort | tail -1)
  if [ -n "$BUN_EXE" ]; then
    exec "$BUN_EXE" run package "$@"
  fi
fi

echo "未找到 bun。请安装 bun 到 PATH，或确认 WorkBuddy 运行时存在：" >&2
echo "  $BUN_BASE" >&2
exit 1
