#!/usr/bin/env python3
"""清 cargo target 里不再用的第一方产物（docs/DEVELOPMENT.md「构建速度」）。

换分支、换 worktree、换 `-p` 组合都会编出一套新哈希的产物，cargo 从不删旧的。
这里删「超过 N 天没重编过」的：

- 根 workspace 与 dock-gui/src-tauri 的第一方 crate / 测试 / 示例产物（deps、examples）
- incremental 目录

第三方依赖不动（重编贵、占得少），target/debug/dock 这类最终产物也不动。
删掉的都能重新编译出来。有 cargo / rustc 在跑就不清，下次再说。

用法：scripts/clean-target.py [--days 3] [--dry-run]
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MANIFESTS = [ROOT / "Cargo.toml", ROOT / "dock-gui/src-tauri/Cargo.toml"]
UNIT = re.compile(r"^(.+)-([0-9a-f]{16})(?:\..*)?$")


def building():
    """有没有正在跑的 cargo / rustc（按进程名，rust-analyzer 不算）。"""
    names = subprocess.check_output(["ps", "-Ao", "comm="], text=True).split("\n")
    return any(os.path.basename(n.strip()) in ("cargo", "rustc", "cargo-nextest", "clippy-driver") for n in names)


def first_party(manifest):
    """这个工程自己的产物名（cargo 把 `-` 换成 `_`），以及它的 target 目录。"""
    meta = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--no-deps", "--offline", "--manifest-path", str(manifest)],
            cwd=manifest.parent,
        )
    )
    names = {t["name"].replace("-", "_") for p in meta["packages"] for t in p["targets"]}
    return names, Path(meta["target_directory"])


def unit_of(filename, names):
    """产物文件属于哪个第一方编译单元；不是第一方的返回 None。"""
    m = UNIT.match(filename)
    if not m:
        return None
    name = m[1].replace("-", "_")
    if name in names or (name.startswith("lib") and name[3:] in names):
        return name.removeprefix("lib") if name not in names else name, m[2]
    return None


def disk_size(path):
    """占的磁盘字节；目录（incremental、.dSYM）算里面的文件。"""
    if path.is_dir() and not path.is_symlink():
        return sum(f.lstat().st_blocks * 512 for f in path.rglob("*") if f.is_file())
    return path.lstat().st_blocks * 512


def stale_units(folder, names, cutoff):
    """整个单元（同名同哈希的全部文件）都早于 cutoff 才算旧，避免只删掉一半。"""
    units = {}
    if not folder.is_dir():
        return []
    with os.scandir(folder) as entries:
        for e in entries:
            unit = unit_of(e.name, names)
            if unit:
                st = e.stat(follow_symlinks=False)
                files, newest = units.setdefault(unit, ([], [0.0]))
                files.append((e.path, disk_size(Path(e.path))))
                newest[0] = max(newest[0], st.st_mtime)
    return [f for files, newest in units.values() if newest[0] < cutoff for f in files]


def stale_incremental(folder, cutoff):
    """incremental 下每个目录是一个单元；重编会在里面换新会话目录，所以看目录自己的 mtime。"""
    if not folder.is_dir():
        return []
    return [
        (str(d), disk_size(d))
        for d in folder.iterdir()
        if d.is_dir() and d.stat().st_mtime < cutoff
    ]


def main():
    ap = argparse.ArgumentParser(description="清 cargo target 里超过 N 天没重编的第一方产物")
    ap.add_argument("--days", type=float, default=3, help="保留最近几天编过的（默认 3）")
    ap.add_argument("--dry-run", action="store_true", help="只报告，不删")
    args = ap.parse_args()
    if args.days < 0:
        ap.error("--days 不能是负数")
    if not args.dry_run and building():
        print("有 cargo / rustc 在跑，这次不清")
        return
    cutoff = time.time() - args.days * 86400
    before = shutil.disk_usage(ROOT).free
    for manifest in MANIFESTS:
        if not manifest.is_file():
            continue
        names, target = first_party(manifest)
        found = []
        for debug in (target / "debug", target / "clippy" / "debug"):
            found += stale_units(debug / "deps", names, cutoff)
            found += stale_units(debug / "examples", names, cutoff)
            found += stale_incremental(debug / "incremental", cutoff)
        if not args.dry_run:
            for path, _ in found:
                if os.path.isdir(path) and not os.path.islink(path):
                    shutil.rmtree(path, ignore_errors=True)
                else:
                    Path(path).unlink(missing_ok=True)
        # incremental 与 deps 之间有硬链接，按项相加会重复计；实际腾出多少看最后一行。
        size = sum(s for _, s in found) / 1e9
        print(f"{target}：{'可清' if args.dry_run else '已清'} {len(found)} 项，约 {size:.1f} GB（硬链接会重复计）")
    if not args.dry_run:
        print(f"磁盘可用 {before / 1e9:.1f} → {shutil.disk_usage(ROOT).free / 1e9:.1f} GB")


if __name__ == "__main__":
    sys.exit(main())
