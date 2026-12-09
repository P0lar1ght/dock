#!/usr/bin/env python3
"""检查 workspace 的依赖方向（docs/ARCHITECTURE.md「分层」）。

目录分组（dock-bus / dock-infra / dock-harness / dock-orchestration / dock-surfaces）
表达 crate 在架构里属于哪一块；这里守的是插件边界：

1. 库 crate（下面 PLUGIN 以外的全部，内核 cordis 除外）不含插件：不依赖内核 `cordis`，
   也不依赖任何插件 crate。能力由 dock-spine 接成插件。
2. 插件 crate 只有 PLUGIN 里这几个。新增插件 crate 要改这张表，不会悄悄混进来。
3. dock-spine 不依赖接入层，也不依赖 Orchestration 的插件 crate（方向只能 Orchestration → Harness）；
   dock-gateway 与 dock-tui 互不依赖；谁都不依赖 dock-cli。

只看普通依赖和 build 依赖；dev 依赖（测试）不算。
"""
import json
import subprocess
import sys

PLUGIN = {"dock-spine", "dock-orchestrator", "dock-gateway", "dock-tui", "dock-cli"}
ORCHESTRATION = {"dock-orchestrator"}
SURFACES = {"dock-gateway", "dock-tui", "dock-cli"}
KERNEL = "cordis"

meta = json.loads(
    subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps", "--offline"])
)
members = {p["name"]: p for p in meta["packages"]}
missing = PLUGIN - members.keys()
if missing:
    sys.exit(f"check-layers: PLUGIN 里的 crate 不在 workspace 里：{sorted(missing)}（改名了要同步这张表）")

errors = []
for name, pkg in sorted(members.items()):
    deps = {d["name"] for d in pkg["dependencies"] if d["name"] in members and d.get("kind") in (None, "build")}
    if name != KERNEL and name not in PLUGIN:
        for bad in sorted(deps & (PLUGIN | {KERNEL})):
            errors.append(f"{name} 是库 crate，不能依赖 {bad}（插件只挂在 {', '.join(sorted(PLUGIN))}）")
    if name == "dock-spine":
        for bad in sorted(deps & SURFACES):
            errors.append(f"dock-spine 不能依赖接入层 {bad}")
        for bad in sorted(deps & ORCHESTRATION):
            errors.append(f"dock-spine 不能依赖 {bad}（Orchestration 依赖 Harness，反过来不行）")
    if name in ORCHESTRATION:
        for bad in sorted(deps & SURFACES):
            errors.append(f"{name} 不能依赖接入层 {bad}")
    if name in ("dock-gateway", "dock-tui"):
        other = "dock-tui" if name == "dock-gateway" else "dock-gateway"
        if other in deps:
            errors.append(f"{name} 不能依赖 {other}（接入层互不依赖，由 dock-cli 组装）")
    if "dock-cli" in deps:
        errors.append(f"{name} 不能依赖 dock-cli（它是最上面的入口）")

if errors:
    print("依赖方向不对：", file=sys.stderr)
    for e in errors:
        print(f"  - {e}", file=sys.stderr)
    sys.exit(1)
print(f"check-layers: {len(members)} 个 crate，依赖方向正确")
