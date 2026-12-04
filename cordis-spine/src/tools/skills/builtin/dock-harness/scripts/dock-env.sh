#!/bin/sh
# Dock 环境快照（只读）：当前工作区、$DOCK_HOME、各层已有的预设 / 工作流 / 插件 / 技能、
# 配置里的模型 id 与 MCP 服务名。不打印任何密钥的值。
# 用法：sh dock-env.sh [项目目录]（默认当前目录）
set -u

PROJECT="${1:-$(pwd)}"
HOME_DIR="${DOCK_HOME:-$HOME/.dock}"
BIN="${DOCK_BIN:-$(command -v dock 2>/dev/null || true)}"

say() { printf '%s\n' "$*"; }

# 列一层目录下的条目（只要名字），没有就写「无」。
list_dirs() {
    dir="$1"
    if [ -d "$dir" ]; then
        found=""
        for entry in "$dir"/*/; do
            [ -d "$entry" ] || continue
            name=$(basename "$entry")
            found="$found $name"
        done
        [ -n "$found" ] && say "    $dir:$found" || say "    $dir: 无"
    else
        say "    $dir: 不存在"
    fi
}

list_files() {
    dir="$1"
    ext="$2"
    if [ -d "$dir" ]; then
        found=""
        for f in "$dir"/*."$ext"; do
            [ -f "$f" ] || continue
            found="$found $(basename "$f" ".$ext")"
        done
        [ -n "$found" ] && say "    $dir:$found" || say "    $dir: 无"
    else
        say "    $dir: 不存在"
    fi
}

# 插件：名字 + plugin.toml 里写了 enabled = false 的标出来。
list_plugins() {
    dir="$1"
    if [ -d "$dir" ]; then
        found=""
        for entry in "$dir"/*/; do
            [ -d "$entry" ] || continue
            name=$(basename "$entry")
            if [ -f "$entry/plugin.toml" ] && grep -Eq '^[[:space:]]*enabled[[:space:]]*=[[:space:]]*false' "$entry/plugin.toml"; then
                name="$name(停用)"
            fi
            found="$found $name"
        done
        [ -n "$found" ] && say "    $dir:$found" || say "    $dir: 无"
    else
        say "    $dir: 不存在"
    fi
}

# 配置：只取表头和少数几个非密钥的键。
config_summary() {
    file="$1"
    [ -f "$file" ] || { say "    $file: 不存在"; return; }
    say "    $file:"
    default=$(sed -n '/^\[models\]/,/^\[/{s/^[[:space:]]*default[[:space:]]*=[[:space:]]*"\(.*\)".*/\1/p;}' "$file" | head -1)
    [ -n "$default" ] && say "      默认模型：$default"
    models=$(sed -n 's/^\[model\."\([^"]*\)"\][[:space:]]*$/\1/p' "$file" | tr '\n' ' ')
    [ -n "$models" ] && say "      模型：$models"
    providers=$(sed -n 's/^\[provider\.\([A-Za-z0-9_-]*\)\][[:space:]]*$/\1/p' "$file" | tr '\n' ' ')
    [ -n "$providers" ] && say "      供应商：$providers"
    mcps=$(sed -n 's/^\[mcp_servers\.\([A-Za-z0-9_-]*\)\][[:space:]]*$/\1/p' "$file" | tr '\n' ' ')
    [ -n "$mcps" ] && say "      MCP 服务：$mcps"
    sections=$(sed -n 's/^\[\([a-z_]*\)\][[:space:]]*$/\1/p' "$file" | grep -Ev '^(models|model|provider|mcp_servers)$' | tr '\n' ' ')
    [ -n "$sections" ] && say "      其它节：$sections"
    if grep -Eq '^[[:space:]]*api_key[[:space:]]*=' "$file"; then
        say "      （这份配置里有明文 api_key——值不显示；别提交、别回显）"
    fi
}

say "# Dock 环境快照（只读）"
say "工作区：$PROJECT"
if command -v git >/dev/null 2>&1 && git -C "$PROJECT" rev-parse --show-toplevel >/dev/null 2>&1; then
    say "  git 仓库根：$(git -C "$PROJECT" rev-parse --show-toplevel)（项目级扩展推荐放这里）"
else
    say "  不在 git 仓库里"
fi
say "DOCK_HOME：$HOME_DIR"
if [ -n "$BIN" ]; then
    say "Dock 二进制：$BIN（$("$BIN" --version 2>/dev/null || echo 版本未知)）"
else
    say "Dock 二进制：找不到（没有 \$DOCK_BIN，PATH 上也没有 dock）——check.sh 用不了"
fi

say ""
say "## Agent 预设（同 id 后者覆盖前者：内置 < 用户 < 项目）"
say "    内置：code（编码） minimal（极简） cordis（创造） warden（守望）"
list_dirs "$HOME_DIR/presets"
list_dirs "$PROJECT/.dock/presets"

say ""
say "## 工作流（/<名字> 运行）"
say "    内置：deep-research code-review"
list_files "$HOME_DIR/workflows" rhai
list_files "$PROJECT/.dock/workflows" rhai

say ""
say "## 插件（项目级覆盖同名用户级）"
list_plugins "$HOME_DIR/plugins"
list_plugins "$PROJECT/.dock/plugins"

say ""
say "## 技能（同名后者覆盖前者）"
list_dirs "$PROJECT/skills"
list_dirs "$HOME_DIR/skills"
list_dirs "$PROJECT/.agents/skills"
list_dirs "$PROJECT/.dock/skills"

say ""
say "## 配置（用户级 < 项目级）"
config_summary "$HOME_DIR/config.toml"
config_summary "$PROJECT/.dock/config.toml"
if [ -f "$HOME_DIR/secrets.json" ]; then
    say "    $HOME_DIR/secrets.json 存在（桌面端填的密钥；内容不显示）"
fi

say ""
say "## 记忆"
if [ -d "$HOME_DIR/memory" ]; then
    say "    $HOME_DIR/memory 存在；是否开启看配置的 [memory] enabled 或环境变量 DOCK_MEMORY（现在：${DOCK_MEMORY:-未设}）"
else
    say "    还没有记忆目录（记忆默认关）"
fi
