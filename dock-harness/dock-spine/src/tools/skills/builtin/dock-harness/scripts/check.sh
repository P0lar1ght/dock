#!/bin/sh
# 用 Dock 自己的规则检查扩展：调 Dock 这个二进制的 `dock check`。
#   sh check.sh plugin <插件目录> [--call <工具名> [<JSON 参数>]] [--pre-execute <工具名> <JSON 参数>]...
#   sh check.sh workflow <脚本.rhai> [--args <JSON>] [--budget <N>]
#   sh check.sh preset <预设目录>
# 退出码：0 通过，1 有问题，2 用法错，3 找不到 Dock。
set -u

BIN="${DOCK_BIN:-}"
if [ -z "$BIN" ] || [ ! -x "$BIN" ]; then
    BIN="$(command -v dock 2>/dev/null || true)"
fi
if [ -z "$BIN" ]; then
    echo "找不到 Dock 二进制：没有 \$DOCK_BIN（Dock 给模型跑的命令会带它），PATH 上也没有 dock。" >&2
    echo "插件改用 cordis_plugin reload 看回执，工作流改用 workflow 工具的 validate_only。" >&2
    exit 3
fi
if [ "$#" -eq 0 ]; then
    exec "$BIN" check
fi
exec "$BIN" check "$@"
