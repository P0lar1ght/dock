#!/usr/bin/env node
// 打包桌面 App，把 dock 一起装进去：拖进「应用程序」就能用，不用另装 dock。
//
//   npm run bundle            # release：cargo build --release -p cordis-app，再 tauri build
//   npm run bundle -- --debug # 快速自测：用 debug 版 dock，tauri build --debug
//
// dock 放进 src-tauri/binaries/dock-cli-<目标三元组>（Tauri sidecar 的命名要求），
// tauri.bundle.conf.json 的 externalBin 把它装到 Dock.app/Contents/MacOS/dock-cli。
// 不叫 dock：macOS 默认不分大小写，会和主程序 Dock 撞成同一个文件。
// 图标 icons/Dock.icon 经 actool 编成 Assets.car 一起放进去（要 Xcode 26+），白天 / 夜间自动换。
// 打了 dmg 的话往里补 scripts/dmg/ 下的文件（去掉隔离标记的脚本 + 安装说明）：还没签名，
// 用户第一次打开会被 Gatekeeper 拦。Tauri 打 dmg 不能加文件，所以转成可写镜像补进去再压回去。
// 其余参数原样交给 tauri build（如 --bundles app、--target）。

import { execFileSync } from "node:child_process";
import { copyFileSync, chmodSync, existsSync, mkdirSync, readdirSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const gui = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repo = resolve(gui, "..");
const args = process.argv.slice(2);
const debug = args.includes("--debug");
const targetIdx = args.indexOf("--target");
const target =
  targetIdx >= 0
    ? args[targetIdx + 1]
    : /host: (\S+)/.exec(execFileSync("rustc", ["-vV"], { encoding: "utf8" }))[1];

const run = (cmd, argv, cwd) => {
  console.log(`$ ${cmd} ${argv.join(" ")}`);
  execFileSync(cmd, argv, { cwd, stdio: "inherit" });
};

const cargoArgs = ["build", "-p", "cordis-app"];
if (!debug) cargoArgs.push("--release");
if (targetIdx >= 0) cargoArgs.push("--target", target);
run("cargo", cargoArgs, repo);

const targetDir = process.env.CARGO_TARGET_DIR ? resolve(process.env.CARGO_TARGET_DIR) : join(repo, "target");
const built = join(targetDir, ...(targetIdx >= 0 ? [target] : []), debug ? "debug" : "release", "dock");
const sidecar = join(gui, "src-tauri", "binaries", `dock-cli-${target}`);
mkdirSync(dirname(sidecar), { recursive: true });
copyFileSync(built, sidecar);
chmodSync(sidecar, 0o755);
console.log(`内置 dock：${built} → ${sidecar}`);

// 图标：icons/Dock.icon（Icon Composer 格式，浅色 / 深色两套）编成 Assets.car，
// tauri.bundle.conf.json 放进 Resources，Info.plist 的 CFBundleIconName 指向它。
const icons = join(gui, "src-tauri", "binaries", "icon-build");
mkdirSync(icons, { recursive: true });
run(
  "xcrun",
  [
    "actool",
    join(gui, "src-tauri", "icons", "Dock.icon"),
    "--compile",
    icons,
    "--platform",
    "macosx",
    "--minimum-deployment-target",
    "11.0",
    "--app-icon",
    "Dock",
    "--output-partial-info-plist",
    join(icons, "partial.plist"),
  ],
  gui,
);
copyFileSync(join(icons, "Assets.car"), join(gui, "src-tauri", "binaries", "Assets.car"));

run("npx", ["tauri", "build", "--config", "src-tauri/tauri.bundle.conf.json", ...args], gui);

// ---- dmg 补文件 ----
const dmgDir = join(gui, "src-tauri", "target", ...(targetIdx >= 0 ? [target] : []), debug ? "debug" : "release", "bundle", "dmg");
const extras = join(gui, "scripts", "dmg");
if (existsSync(dmgDir)) {
  for (const name of readdirSync(dmgDir).filter((n) => n.endsWith(".dmg"))) addToDmg(join(dmgDir, name), extras);
}

function addToDmg(dmg, dir) {
  const rw = `${dmg}.rw.dmg`;
  const mount = `${dmg}.mnt`;
  rmSync(rw, { force: true });
  run("hdiutil", ["convert", dmg, "-format", "UDRW", "-o", rw], gui);
  run("hdiutil", ["attach", rw, "-nobrowse", "-noautoopen", "-mountpoint", mount], gui);
  try {
    for (const name of readdirSync(dir)) run("cp", ["-p", join(dir, name), join(mount, name)], gui);
  } finally {
    run("hdiutil", ["detach", mount], gui);
  }
  rmSync(dmg);
  run("hdiutil", ["convert", rw, "-format", "UDZO", "-imagekey", "zlib-level=9", "-o", dmg], gui);
  rmSync(rw);
  console.log(`dmg 里补了：${readdirSync(dir).join("、")}`);
}
