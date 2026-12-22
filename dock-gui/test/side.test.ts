// Spatial 右侧那一栏（side.ts）、一层层退的 Esc（escape.ts）、快捷键表。
// 原缺陷：Spatial 里点回复里的文件，面板开在盖住的经典界面里，叉点不到；关个菜单 1D 也一起退了。

import assert from "node:assert/strict";
import { test } from "node:test";
import type { Side } from "../src/features/spatial-workspace/side.ts";
import type { WorkspaceOpen } from "../src/features/registry.ts";

// 偏好（prefs.ts）一加载就往 window 上挂监听、问系统深浅色：给个空的，再动态 import。
(globalThis as { window?: unknown }).window ??= { addEventListener() {}, matchMedia: () => ({ matches: false, addEventListener() {} }) };
const { popEscape, pushEscape } = await import("../src/components/escape.ts");
const { comboOf, SHORTCUTS } = await import("../src/dock/shortcuts.ts");
const { chromeFit, closeSide, hideSide, openSide, sideWidth } = await import("../src/features/spatial-workspace/side.ts");

const A = { host: "local", id: "a" };
const B = { host: "vps", id: "a" };
const panel = (kind: string, more: { toggle?: boolean; find?: boolean } = {}): WorkspaceOpen => ({ host: "local", threadId: null, open: "panel", kind, ...more });
const file = (path: string): WorkspaceOpen => ({ host: "local", threadId: "a", open: "file", target: { path } as never });
const open = (...what: WorkspaceOpen[]) => what.reduce<Side | null>((cur, w) => openSide(cur, A, w), null)!;

test("右侧栏：点文件开出来，叉掉就没了", () => {
  const s = open(file("/p/a.ts"));
  assert.equal(s.shown, true);
  assert.deepEqual(s.panes, { kinds: ["files"], active: "files" });
  assert.deepEqual([s.file?.path, s.file?.threadId], ["/p/a.ts", "a"]);
  assert.equal(closeSide(s, "files"), null);
});

test("右侧栏：收起不丢页，再点文件翻回文件页", () => {
  const s = hideSide(open(file("/p/a.ts"), { host: "local", threadId: "a", open: "subagent", agentId: "k" }))!;
  assert.equal(s.shown, false);
  assert.deepEqual(s.panes.kinds, ["files", "subagents"]);
  const again = openSide(s, A, file("/p/b.ts"))!;
  assert.equal(again.shown, true);
  assert.equal(again.panes.active, "files");
  assert.deepEqual(again.panes.kinds, ["files", "subagents"], "标签不挪位");
  assert.equal(closeSide(again, "files")!.panes.active, "subagents");
});

test("右侧栏：只跟一个会话——同 id 的另一台主机也算别的会话", () => {
  const s = openSide(open(file("/p/a.ts")), B, panel("browser"))!;
  assert.deepEqual([s.host, s.panes.kinds, s.file], ["vps", ["browser"], null]);
});

test("右侧栏：快捷键一开一合，藏着的时候是叫出来", () => {
  const t = panel("browser", { toggle: true });
  assert.equal(openSide(open(t), A, t), null, "只有这一页：再按就整栏收掉");
  const two = open(panel("files"), t);
  assert.deepEqual(openSide(two, A, t)!.panes.kinds, ["files"]);
  const back = openSide(hideSide(two), A, t)!;
  assert.deepEqual([back.shown, back.panes.active], [true, "browser"]);
  assert.equal(open(panel("files", { find: true })).finding, true);
});

test("右侧栏多宽：两边都留够", () => {
  assert.equal(sideWidth(1440, null), 540);
  assert.equal(sideWidth(1176, null), 420);
  assert.equal(sideWidth(2400, null), 640);
  for (const total of [960, 1176, 1440, 2400])
    for (const ratio of [null, 0, 0.3, 0.7, 1]) {
      const w = sideWidth(total, ratio);
      assert.ok(w >= 380 && total - w >= 480, `${total} / ${ratio} → ${w}`);
    }
});

test("画布的岛：谁也不盖住谁", () => {
  // 左下角两座岛的右沿：16 + 滑杆 + 按钮；输入框从 hudLeft 开始。
  for (let w = 480; w <= 2400; w += 20) {
    const f = chromeFit(w);
    if (f.corner) assert.ok(f.hudLeft >= (f.slider ? 350 : 200), `${w}`);
    assert.ok(w - f.hudLeft - 24 >= 400, `${w}：输入框还剩 ${w - f.hudLeft - 24}`);
  }
  assert.equal(chromeFit(1440).low, false);
  assert.equal(chromeFit(1440 - sideWidth(1440, null)).low, true, "开着右侧栏：看画布剩多宽，不看窗口");
});

test("Esc 一次只退最上面一层", () => {
  const did: string[] = [];
  const offMenu = pushEscape(() => did.push("菜单"));
  const offDialog = pushEscape(() => did.push("对话框"));
  assert.equal(popEscape(), true);
  assert.deepEqual(did, ["对话框"]);
  offDialog();
  popEscape();
  offMenu();
  assert.deepEqual(did, ["对话框", "菜单"]);
  assert.equal(popEscape(), false, "一层都没有：留给底下的画布");
});

test("快捷键：默认键位都按得出来", () => {
  // 原缺陷：画布、桌面写成 Meta+Shift+C / D，按键拼出来是 Shift+Meta+C，永远对不上。
  for (const s of SHORTCUTS) {
    const parts = s.default.split("+");
    const key = parts[parts.length - 1];
    const has = (m: string) => parts.slice(0, -1).includes(m);
    const e = { key, code: /^[A-Z]$/.test(key) ? `Key${key}` : "", ctrlKey: has("Control"), altKey: has("Alt"), shiftKey: has("Shift"), metaKey: has("Meta") };
    assert.equal(comboOf(e as KeyboardEvent), s.default, s.label);
  }
});
