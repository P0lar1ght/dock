// 插件状态项摆在哪：报警进输入框，别的跟着右侧面板里那个插件。
import assert from "node:assert/strict";
import { test } from "node:test";
import type { StatusItem, SurfaceSummary, Tone } from "dock-core";
import { alertsOf, faultyPlugin, looseStatus, statusOfPanel } from "../src/features/plugins/place.ts";

const item = (id: string, text: string, tone: Tone = "default", surface: string | null = null): StatusItem => ({ id, text, tone, tooltip: null, surface });
const panel = (id: string, title: string) => ({ id, title, hud: true, web: false }) as SurfaceSummary;

test("输入框里只有警告和出错，出错在前", () => {
  const items = [item("a", "未查询", "muted"), item("b", "缓存 40%", "warning"), item("c", "FOFA 3 条", "accent"), item("d", "密钥失效", "danger")];
  assert.deepEqual(alertsOf(items).map((i) => i.id), ["d", "b"]);
});

test("面板那一行：插件自己登记的优先于面板正文第一行", () => {
  const items = [item("cs", "Cyberspace Search 面板", "default", "cs"), item("cs-last", "FOFA 3 条", "accent", "cs")];
  assert.deepEqual(statusOfPanel(panel("cs", "Cyberspace Search"), items), { text: "FOFA 3 条", tone: "accent" });
});

test("和标题重复的那段不写两遍", () => {
  const ip = panel("exit-ip", "出口 IP");
  const say = (text: string) => statusOfPanel(ip, [item("exit-ip", text, "default", "exit-ip")])?.text;
  assert.equal(say("出口 IP：未检测"), "未检测");
  assert.equal(say("出口 IP"), undefined);
  assert.equal(say("出口 IP 列表 3 条"), "出口 IP 列表 3 条");
});

test("Dock 挂的「某插件出错」认得出是哪个插件", () => {
  assert.equal(faultyPlugin(item("plugin-fault:guard", "守门 出错", "danger")), "guard");
  assert.equal(faultyPlugin(item("cache", "缓存 12%", "warning")), null);
});

test("没有面板、或面板不在了的状态单独列", () => {
  const items = [item("cache", "缓存 82%", "success"), item("x", "有", "default", "gone"), item("y", "有", "default", "here")];
  assert.deepEqual(looseStatus([panel("here", "在")], items).map((i) => i.id), ["cache", "x"]);
});
